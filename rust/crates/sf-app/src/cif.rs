//! Amnis ImageStream / FlowSight image files: `.cif` (compensated) and `.rif` (raw), written for StreamFLOW.
//!
//! Format, as read here (learned from the BSD-2 Bio-Formats `FlowSightReader` description and checked byte by byte
//! on a real ImageStream MkII file; no code was copied):
//! * a classic little- or big-endian TIFF whose first directory (IFD) holds the file's metadata, with the
//!   acquisition XML in private tag 33027; then one image IFD and one mask IFD per object (cell), in that order;
//! * an image IFD has compression 30817 and its object number in tag 33003; its channels sit side by side, each
//!   `width / channels` pixels wide; a mask IFD has compression 30818 and belongs to the image before it;
//! * the channel count is the number of `1`s in the XML's `ChannelInUseIndicators...` element (else the names in
//!   tag 33007, else tag 33000); the channel numbers are the positions of those `1`s (Ch1, Ch2, ...). On a
//!   two-camera ImageStream (12 channels, 6 per camera) the indicators can mark all 12 while the second camera was
//!   off (`Camera2Stages...` all 0) and recorded nothing: its channels are dropped. Each image directory's tag 33052
//!   (background mean) holds one value per recorded channel; when it disagrees with that count it wins, taking
//!   the first channels in use (seen 2026-12-20 on the VCU epithelial-cell files, figshare 5847933);
//! * 30817 (greyscale): a stream of 4-bit nibbles, low nibble of each byte first. A number is built 3 bits per
//!   nibble, least significant first, while bit 3 is set; bit 2 of the last nibble is its sign (two's complement
//!   over the bits read). The numbers are residuals in raster order over the whole width: pixel =
//!   residual + up + left - up-left, with neighbours outside the image 0, modulo 2^16. Compensated `.cif` pixels
//!   are signed 16-bit (compensation can take them below 0);
//! * 30818 (mask): byte pairs (value, run length - 1), filled row by row.
//!
//! The file is not read into memory: listing it reads only its directories, and each object is read when shown.

use sf_core::imgfeat::Plane;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const COMPRESSION: u16 = 259;
const WIDTH: u16 = 256;
const HEIGHT: u16 = 257;
const STRIP_OFFSETS: u16 = 273;
const STRIP_COUNTS: u16 = 279;
const OBJECT_NUMBER: u16 = 33003;
const CHANNEL_COUNT: u16 = 33000;
const CHANNEL_NAMES: u16 = 33007;
const ACQ_XML: u16 = 33027;
const BKGD_MEAN: u16 = 33052;
const GREY: u16 = 30817;
const MASK: u16 = 30818;

/// One object (cell) of the file.
#[derive(Debug, Clone, PartialEq)]
pub struct CifObject {
    /// The object number IDEAS uses (0-based), the `Object Number` of its FCS / feature exports.
    pub number: u64,
    pub width: usize,
    pub height: usize,
    image: Vec<(u64, u64)>,
    mask: Option<(usize, usize, Vec<(u64, u64)>)>,
}

/// An open `.cif` or `.rif` file.
#[derive(Debug)]
pub struct CifFile {
    pub path: PathBuf,
    /// Number of image channels.
    pub n_channels: usize,
    /// The instrument's channel numbers (1-based), in order.
    pub channel_numbers: Vec<u32>,
    names: Vec<String>,
    /// True for a `.rif` (raw: not compensated, values never below 0).
    pub raw: bool,
    objects: Vec<CifObject>,
    file: Mutex<std::fs::File>,
}

struct Tiff<'a> {
    f: &'a mut std::fs::File,
    le: bool,
}

#[derive(Debug, Clone)]
struct Entry {
    tag: u16,
    typ: u16,
    count: u32,
    raw: [u8; 4],
}

fn type_size(t: u16) -> u64 {
    match t {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    }
}

impl Tiff<'_> {
    fn read_at(&mut self, at: u64, n: usize) -> Result<Vec<u8>, String> {
        let mut b = vec![0u8; n];
        self.f.seek(SeekFrom::Start(at)).and_then(|_| self.f.read_exact(&mut b)).map_err(|e| format!("reading at byte {at}: {e}"))?;
        Ok(b)
    }

    fn u16(&self, b: &[u8]) -> u16 {
        if self.le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        }
    }

    fn u32(&self, b: &[u8]) -> u32 {
        if self.le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        }
    }

    /// The entries of the IFD at `off` and the next IFD's offset.
    fn ifd(&mut self, off: u64) -> Result<(Vec<Entry>, u64), String> {
        let head = self.read_at(off, 2)?;
        let n = self.u16(&head) as usize;
        let b = self.read_at(off + 2, n * 12 + 4)?;
        let mut out = Vec::with_capacity(n);
        for k in 0..n {
            let e = &b[k * 12..k * 12 + 12];
            out.push(Entry { tag: self.u16(&e[0..2]), typ: self.u16(&e[2..4]), count: self.u32(&e[4..8]), raw: [e[8], e[9], e[10], e[11]] });
        }
        Ok((out, self.u32(&b[n * 12..n * 12 + 4]) as u64))
    }

    /// The bytes of an entry's value (inline when they fit in 4 bytes).
    fn bytes(&mut self, e: &Entry) -> Result<Vec<u8>, String> {
        let len = type_size(e.typ) * e.count as u64;
        if len <= 4 {
            Ok(e.raw[..len as usize].to_vec())
        } else if len > 64 << 20 {
            Err(format!("tag {} claims {len} bytes", e.tag))
        } else {
            let at = self.u32(&e.raw) as u64;
            self.read_at(at, len as usize)
        }
    }

    /// An entry's values as integers (BYTE, SHORT or LONG; anything else gives nothing).
    fn ints(&mut self, e: &Entry) -> Result<Vec<u64>, String> {
        let b = self.bytes(e)?;
        Ok(match e.typ {
            1 | 7 => b.iter().map(|&v| v as u64).collect(),
            3 => b.chunks(2).map(|c| self.u16(c) as u64).collect(),
            4 | 13 => b.chunks(4).map(|c| self.u32(c) as u64).collect(),
            _ => Vec::new(),
        })
    }

    fn int(&mut self, ents: &[Entry], tag: u16) -> Result<Option<u64>, String> {
        match ents.iter().find(|e| e.tag == tag) {
            Some(e) => Ok(self.ints(e)?.first().copied()),
            None => Ok(None),
        }
    }

    fn text(&mut self, ents: &[Entry], tag: u16) -> Result<Option<String>, String> {
        match ents.iter().find(|e| e.tag == tag) {
            Some(e) => Ok(Some(String::from_utf8_lossy(&self.bytes(e)?).trim_end_matches('\0').to_string())),
            None => Ok(None),
        }
    }

    fn strips(&mut self, ents: &[Entry]) -> Result<Vec<(u64, u64)>, String> {
        let get = |t: &mut Self, tag| -> Result<Vec<u64>, String> { ents.iter().find(|e| e.tag == tag).map_or(Ok(Vec::new()), |e| t.ints(e)) };
        let offs = get(self, STRIP_OFFSETS)?;
        let counts = get(self, STRIP_COUNTS)?;
        if offs.is_empty() || offs.len() != counts.len() {
            return Err("an image directory without matching strip offsets and byte counts".into());
        }
        Ok(offs.into_iter().zip(counts).collect())
    }
}

/// Channel numbers from the acquisition XML: the positions (1-based) of the `1`s in the first element whose name
/// starts with `ChannelInUseIndicators`.
fn channels_in_use(xml: &str) -> Option<Vec<u32>> {
    let at = xml.find("<ChannelInUseIndicators")?;
    let open_end = at + xml[at..].find('>')?;
    let close = open_end + xml[open_end..].find('<')?;
    let v: Vec<u32> = xml[open_end + 1..close].split_whitespace().enumerate().filter(|(_, t)| *t == "1").map(|(k, _)| k as u32 + 1).collect();
    (!v.is_empty()).then_some(v)
}

/// True when the XML says camera `n` (2 = channels 7 to 12) recorded nothing: its `Camera{n}Stages...` element
/// exists and holds only zeros (no TDI stages, so no image).
fn camera_off(xml: &str, n: u32) -> bool {
    let key = format!("<Camera{n}Stages");
    let Some(at) = xml.find(&key) else { return false };
    let Some(open_end) = xml[at..].find('>').map(|k| at + k) else { return false };
    let Some(close) = xml[open_end..].find('<').map(|k| open_end + k) else { return false };
    let v: Vec<&str> = xml[open_end + 1..close].split_whitespace().collect();
    !v.is_empty() && v.iter().all(|t| t.parse::<f64>().is_ok_and(|x| x == 0.0))
}

/// Decode a 30817 greyscale stream into `w x h` values (wrapping 16-bit), raster order.
pub fn decode_grey(data: &[u8], w: usize, h: usize) -> Result<Vec<u16>, String> {
    let total = data.len() * 2;
    // a pixel takes at least half a byte: a larger size is a damaged file, and must not be given memory
    if w.checked_mul(h).is_none_or(|n| n > total) {
        return Err(format!("the image data ends after {total} of {} pixels", w.saturating_mul(h)));
    }
    let mut out = vec![0u16; w * h];
    let mut i = 0usize; // nibble index
    let nib = |i: usize| -> u8 { let b = data[i >> 1]; if i & 1 == 0 { b & 15 } else { b >> 4 } };
    for y in 0..h {
        for x in 0..w {
            let mut v: i64 = 0;
            let mut s = 0u32;
            loop {
                if i >= total {
                    return Err(format!("the image data ends after {} of {} pixels", y * w + x, w * h));
                }
                let n = nib(i);
                i += 1;
                v |= ((n & 7) as i64) << s;
                s += 3;
                if n & 8 == 0 {
                    if n & 4 != 0 {
                        v -= 1i64 << s;
                    }
                    break;
                }
                if s > 30 {
                    return Err("an over-long number in the image data".into());
                }
            }
            let up = if y > 0 { out[(y - 1) * w + x] } else { 0 };
            let left = if x > 0 { out[y * w + x - 1] } else { 0 };
            let ul = if x > 0 && y > 0 { out[(y - 1) * w + x - 1] } else { 0 };
            let pred = up.wrapping_add(left).wrapping_sub(ul);
            out[y * w + x] = pred.wrapping_add(v as u16);
        }
    }
    Ok(out)
}

/// Decode a 30818 run-length mask into `w x h` bytes.
pub fn decode_mask(data: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    // two bytes give at most 256 pixels: a larger size is a damaged file, and must not be given memory
    let want = w.checked_mul(h).filter(|n| *n <= (data.len() / 2).saturating_mul(256)).ok_or_else(|| format!("the mask data are too short for a {w} x {h} image"))?;
    let mut out = Vec::with_capacity(want);
    for p in data.chunks_exact(2) {
        if out.len() + p[1] as usize + 1 > want {
            return Err(format!("a mask of more pixels than a {w} x {h} image has"));
        }
        out.extend(std::iter::repeat(p[0]).take(p[1] as usize + 1));
    }
    if out.len() != want {
        return Err(format!("a mask of {} pixels for a {w} x {h} image", out.len()));
    }
    Ok(out)
}

impl CifFile {
    /// List a file's objects (reads only the directories).
    pub fn open(path: &Path) -> Result<CifFile, String> {
        let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut head = [0u8; 8];
        f.read_exact(&mut head).map_err(|e| format!("{}: {e}", path.display()))?;
        let le = match &head[0..2] {
            b"II" => true,
            b"MM" => false,
            _ => return Err(format!("{} is not an Amnis image file (no TIFF header)", path.display())),
        };
        let mut t = Tiff { f: &mut f, le };
        if t.u16(&head[2..4]) != 42 {
            return Err(format!("{} is not a classic TIFF; BigTIFF image files are not read", path.display()));
        }
        let mut off = t.u32(&head[4..8]) as u64;
        let (first, mut next) = t.ifd(off)?;
        let xml = t.text(&first, ACQ_XML)?.ok_or_else(|| format!("{} has no Amnis acquisition record (TIFF tag 33027): not an ImageStream or FlowSight file", path.display()))?;
        let names_tag: Vec<String> = t.text(&first, CHANNEL_NAMES)?.map(|s| s.split('|').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
        let count_tag = t.int(&first, CHANNEL_COUNT)?;
        let numbers = channels_in_use(&xml).map(|v| if camera_off(&xml, 2) { v.into_iter().filter(|&c| c <= 6).collect::<Vec<_>>() } else { v }).filter(|v| !v.is_empty());
        let mut n_channels = numbers.as_ref().map(Vec::len).or((!names_tag.is_empty()).then_some(names_tag.len())).or(count_tag.map(|c| c as usize)).filter(|&c| c > 0).unwrap_or(1);
        let mut channel_numbers = numbers.unwrap_or_else(|| (1..=n_channels as u32).collect());
        let mut per_object: Option<usize> = None;
        let mut objects: Vec<CifObject> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        seen.insert(off);
        let mut unknown = 0usize;
        while next != 0 && seen.insert(next) {
            off = next;
            let (ents, nx) = t.ifd(off)?;
            next = nx;
            let comp = t.int(&ents, COMPRESSION)?.unwrap_or(1) as u16;
            let w = t.int(&ents, WIDTH)?.unwrap_or(0) as usize;
            let h = t.int(&ents, HEIGHT)?.unwrap_or(0) as usize;
            match comp {
                GREY => {
                    if per_object.is_none() {
                        per_object = Some(ents.iter().find(|e| e.tag == BKGD_MEAN).map_or(0, |e| e.count as usize));
                    }
                    let number = t.int(&ents, OBJECT_NUMBER)?.unwrap_or(objects.len() as u64);
                    objects.push(CifObject { number, width: w, height: h, image: t.strips(&ents)?, mask: None });
                }
                MASK => {
                    let s = t.strips(&ents)?;
                    if let Some(o) = objects.last_mut().filter(|o| o.mask.is_none()) {
                        o.mask = Some((w, h, s));
                    }
                }
                _ => unknown += 1,
            }
        }
        if objects.is_empty() {
            return Err(format!(
                "{} holds no Amnis images (compression 30817){}",
                path.display(),
                if unknown > 0 { format!("; {unknown} image directories use another compression, which StreamFLOW has not seen in an Amnis file") } else { String::new() }
            ));
        }
        if let Some(k) = per_object.filter(|&k| k > 0 && k < n_channels) {
            n_channels = k;
            channel_numbers.truncate(k);
        }
        let names = if names_tag.len() == n_channels { names_tag } else { channel_numbers.iter().map(|c| format!("Ch{c}")).collect() };
        let raw = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("rif"));
        Ok(CifFile { path: path.to_path_buf(), n_channels, channel_numbers, names, raw, objects, file: Mutex::new(f) })
    }

    pub fn objects(&self) -> &[CifObject] {
        &self.objects
    }

    pub fn channel_names(&self) -> Vec<String> {
        self.names.clone()
    }

    /// The size of one channel of object `k`.
    pub fn size_of(&self, k: usize) -> (usize, usize) {
        self.objects.get(k).map_or((0, 0), |o| (o.width / self.n_channels.max(1), o.height))
    }

    fn strip_bytes(&self, strips: &[(u64, u64)]) -> Result<Vec<u8>, String> {
        let mut f = self.file.lock().map_err(|_| "the image file is unavailable after an earlier failure")?;
        let (mut out, mut total) = (Vec::new(), 0u64);
        for &(at, n) in strips {
            total = total.saturating_add(n);
            if total > 256 << 20 {
                return Err(format!("an image of {total} bytes or more"));
            }
            let mut b = vec![0u8; n as usize];
            f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut b)).map_err(|e| format!("{}: reading at byte {at}: {e}", self.path.display()))?;
            out.extend(b);
        }
        Ok(out)
    }

    /// Object `k`'s image, one plane per channel. `.cif` values are signed 16-bit (compensation can make them
    /// negative); `.rif` values are unsigned.
    pub fn read_object(&self, k: usize) -> Result<Vec<Plane>, String> {
        let o = self.objects.get(k).ok_or_else(|| format!("{} has no object at position {k}", self.path.display()))?;
        let nc = self.n_channels.max(1);
        if o.width == 0 || o.height == 0 || o.width % nc != 0 {
            return Err(format!("object {} is {} x {} pixels, which does not split into {nc} channels", o.number, o.width, o.height));
        }
        let px = decode_grey(&self.strip_bytes(&o.image)?, o.width, o.height).map_err(|e| format!("object {}: {e}", o.number))?;
        let cw = o.width / nc;
        let val = |v: u16| -> f32 { if self.raw { v as f32 } else { v as i16 as f32 } };
        (0..nc).map(|c| Plane::new(cw, o.height, (0..o.height).flat_map(|y| (0..cw).map(move |x| (y, x))).map(|(y, x)| val(px[y * o.width + c * cw + x])).collect())).collect()
    }

    /// Object `k`'s Amnis mask, one plane per channel (the file's mask values, usually 0 outside and 1 inside;
    /// other values occur and are kept as they are). `None` when the file has no mask for it.
    pub fn read_mask(&self, k: usize) -> Result<Option<Vec<Vec<u8>>>, String> {
        let o = self.objects.get(k).ok_or_else(|| format!("{} has no object at position {k}", self.path.display()))?;
        let Some((w, h, strips)) = &o.mask else { return Ok(None) };
        let nc = self.n_channels.max(1);
        if w % nc != 0 {
            return Err(format!("object {}: its mask is {w} pixels wide, which does not split into {nc} channels", o.number));
        }
        let m = decode_mask(&self.strip_bytes(strips)?, *w, *h)?;
        let cw = w / nc;
        Ok(Some((0..nc).map(|c| (0..*h).flat_map(|y| m[y * w + c * cw..y * w + (c + 1) * cw].to_vec()).collect()).collect()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_mask_that_unpacks_to_more_than_its_image_is_refused_before_it_grows() {
        assert_eq!(decode_mask(&[1, 3, 0, 1], 3, 2).unwrap(), [1, 1, 1, 1, 0, 0]);
        assert!(decode_mask(&[1, 255].repeat(1 << 20), 4, 4).is_err());
        assert!(decode_mask(&[1, 1], usize::MAX, 2).is_err() && decode_mask(&[1, 1], 1 << 20, 1 << 20).is_err());
    }

    /// Encode `px` (`w x h`, wrapping 16-bit) the way 30817 stores it (the inverse of [`decode_grey`]).
    pub(crate) fn encode_grey(px: &[u16], w: usize, h: usize) -> Vec<u8> {
        let mut nibs: Vec<u8> = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let up = if y > 0 { px[(y - 1) * w + x] } else { 0 };
                let left = if x > 0 { px[y * w + x - 1] } else { 0 };
                let ul = if x > 0 && y > 0 { px[(y - 1) * w + x - 1] } else { 0 };
                let mut v = px[y * w + x].wrapping_sub(up.wrapping_add(left).wrapping_sub(ul)) as i16 as i64;
                loop {
                    let g = (v & 7) as u8;
                    v >>= 3;
                    if (v == 0 && g & 4 == 0) || (v == -1 && g & 4 != 0) {
                        nibs.push(g);
                        break;
                    }
                    nibs.push(g | 8);
                }
            }
        }
        nibs.chunks(2).map(|c| c[0] | (c.get(1).copied().unwrap_or(0) << 4)).collect()
    }

    /// A small little-endian `.cif`: IFD0 with the acquisition XML, then an image and a mask IFD per object.
    pub(crate) fn write_cif(path: &Path, channels: usize, objects: &[(u64, usize, usize, Vec<u16>)]) {
        let xml = format!("<rifAssayDB><Imaging><ChannelInUseIndicators_0_11>{}</ChannelInUseIndicators_0_11></Imaging></rifAssayDB>", (0..12).map(|k| if k < channels { "1" } else { "0" }).collect::<Vec<_>>().join(" "));
        write_cif_xml(path, &xml, objects);
    }

    /// `write_cif` with the acquisition XML given.
    pub(crate) fn write_cif_xml(path: &Path, xml: &str, objects: &[(u64, usize, usize, Vec<u16>)]) {
        let mut b: Vec<u8> = b"II".to_vec();
        b.extend(42u16.to_le_bytes());
        b.extend(0u32.to_le_bytes()); // first IFD offset, patched below
        let xml_at = b.len() as u32;
        b.extend(xml.as_bytes());
        b.push(0);
        // payloads first
        let mut payloads = Vec::new();
        for (_, w, h, px) in objects {
            let img = encode_grey(px, *w, *h);
            let ia = b.len() as u32;
            b.extend(&img);
            // mask: everything 1 except the first row 0
            let mut m = Vec::new();
            let mut left = w * h;
            let first = (*w).min(256);
            m.extend([0u8, (first - 1) as u8]);
            left -= first;
            while left > 0 {
                let r = left.min(256);
                m.extend([1u8, (r - 1) as u8]);
                left -= r;
            }
            let ma = b.len() as u32;
            b.extend(&m);
            payloads.push((ia, img.len() as u32, ma, m.len() as u32));
        }
        let entry = |b: &mut Vec<u8>, tag: u16, typ: u16, count: u32, val: u32| {
            b.extend(tag.to_le_bytes());
            b.extend(typ.to_le_bytes());
            b.extend(count.to_le_bytes());
            b.extend(val.to_le_bytes());
        };
        // IFD0
        if b.len() % 2 == 1 {
            b.push(0);
        }
        let ifd0 = b.len() as u32;
        b[4..8].copy_from_slice(&ifd0.to_le_bytes());
        b.extend(2u16.to_le_bytes());
        entry(&mut b, 256, 4, 1, 1);
        entry(&mut b, ACQ_XML, 2, xml.len() as u32 + 1, xml_at);
        let mut patch = b.len();
        b.extend(0u32.to_le_bytes());
        for ((num, w, h, _), (ia, il, ma, ml)) in objects.iter().zip(&payloads) {
            let at = b.len() as u32;
            b[patch..patch + 4].copy_from_slice(&at.to_le_bytes());
            b.extend(6u16.to_le_bytes());
            entry(&mut b, WIDTH, 4, 1, *w as u32);
            entry(&mut b, HEIGHT, 4, 1, *h as u32);
            entry(&mut b, COMPRESSION, 3, 1, GREY as u32);
            entry(&mut b, STRIP_OFFSETS, 4, 1, *ia);
            entry(&mut b, STRIP_COUNTS, 4, 1, *il);
            entry(&mut b, OBJECT_NUMBER, 4, 1, *num as u32);
            patch = b.len();
            b.extend(0u32.to_le_bytes());
            let at = b.len() as u32;
            b[patch..patch + 4].copy_from_slice(&at.to_le_bytes());
            b.extend(5u16.to_le_bytes());
            entry(&mut b, WIDTH, 4, 1, *w as u32);
            entry(&mut b, HEIGHT, 4, 1, *h as u32);
            entry(&mut b, COMPRESSION, 3, 1, MASK as u32);
            entry(&mut b, STRIP_OFFSETS, 4, 1, *ma);
            entry(&mut b, STRIP_COUNTS, 4, 1, *ml);
            patch = b.len();
            b.extend(0u32.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn grey_coding_round_trips_including_negative_and_large_steps() {
        let (w, h) = (7, 5);
        let px: Vec<u16> = (0..w * h).map(|i| match i % 5 { 0 => 0, 1 => 65522, 2 => 4095, 3 => 3, _ => (i * 37) as u16 }).collect();
        let enc = encode_grey(&px, w, h);
        assert_eq!(decode_grey(&enc, w, h).unwrap(), px);
        // one nibble: 3 is 3; 7 is -1 (two's complement over 3 bits); D,0 is 5
        assert_eq!(decode_grey(&[0x03], 1, 1).unwrap(), vec![3]);
        assert_eq!(decode_grey(&[0x07], 1, 1).unwrap(), vec![u16::MAX]);
        assert_eq!(decode_grey(&[0x0D], 1, 1).unwrap(), vec![5]);
        // a byte holds two numbers (3, then 0: the same as its left neighbour); a third is missing
        assert_eq!(decode_grey(&[0x03], 2, 1).unwrap(), vec![3, 3]);
        assert!(decode_grey(&[0x03], 3, 1).unwrap_err().contains("ends after 2 of 3"));
        // a damaged size is refused before memory is taken for it
        assert!(decode_grey(&[0x03], 1 << 31, 1 << 31).unwrap_err().contains("ends after 2 of"));
        assert_eq!(decode_mask(&[0, 2, 1, 0], 2, 2).unwrap(), vec![0, 0, 0, 1]);
        assert!(decode_mask(&[0, 0], 2, 2).is_err());
    }

    #[test]
    fn a_second_camera_that_was_off_adds_no_channels() {
        // 2026-12-20, VCU epithelial cells (figshare 5847933): all 12 channels marked in use, camera 2 off, the images
        // 6 channels wide; reading them as 12 failed with "does not split into 12 channels"
        let d = std::env::temp_dir().join(format!("sf-cif-cam2-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("two-cameras.cif");
        let xml = "<rifAssayDB><Imaging><CameraStages_0_5>3 3 3 3 3 3</CameraStages_0_5><Camera2Stages_0_5>0 0 0 0 0 0</Camera2Stages_0_5>\
                   <ChannelInUseIndicators_0_11>1 1 1 1 1 1 1 1 1 1 1 1</ChannelInUseIndicators_0_11></Imaging></rifAssayDB>";
        // 6 channels of 3 x 2: 18 wide (not a multiple of 12)
        let objs: Vec<(u64, usize, usize, Vec<u16>)> = (0..2u64).map(|k| (k, 18, 2, (0..36).map(|i| (k * 100 + i) as u16).collect())).collect();
        write_cif_xml(&p, xml, &objs);
        let c = CifFile::open(&p).unwrap();
        assert_eq!((c.n_channels, c.channel_numbers.clone()), (6, vec![1, 2, 3, 4, 5, 6]));
        assert_eq!(c.read_object(1).unwrap().len(), 6);
        assert_eq!(c.size_of(0), (3, 2));
        // a camera 2 that recorded keeps its channels
        assert!(!camera_off("<Camera2Stages_0_5>0 3 0 0 0 0</Camera2Stages_0_5>", 2));
        assert!(camera_off("<Camera2Stages_0_5>0 0 0 0 0 0 </Camera2Stages_0_5>", 2));
        assert!(!camera_off("<Imaging></Imaging>", 2), "no element: not known to be off");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_written_cif_lists_its_objects_and_reads_signed_channels_side_by_side() {
        let d = std::env::temp_dir().join(format!("sf-cif-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("run.cif");
        // two objects, 3 channels of 4 x 3; channel c of object k holds c*100 + k*10 + x, channel 1 has a -5 pixel
        let objs: Vec<(u64, usize, usize, Vec<u16>)> = (0..2u64)
            .map(|k| {
                let (cw, h) = (4, 3);
                let px = (0..h).flat_map(|y| (0..3 * cw).map(move |xx| (y, xx))).map(|(y, xx)| if xx == cw && y == 1 { (-5i16) as u16 } else { ((xx / cw) * 100 + k as usize * 10 + xx % cw) as u16 }).collect();
                (k + 7, 3 * cw, h, px)
            })
            .collect();
        write_cif(&p, 3, &objs);
        let c = CifFile::open(&p).unwrap();
        assert_eq!((c.n_channels, c.channel_names(), c.objects().len()), (3, vec!["Ch1".to_string(), "Ch2".into(), "Ch3".into()], 2));
        assert_eq!(c.objects()[1].number, 8);
        assert_eq!(c.size_of(0), (4, 3));
        let planes = c.read_object(1).unwrap();
        assert_eq!(planes.len(), 3);
        assert_eq!(planes[2].px[0..4], [210.0, 211.0, 212.0, 213.0]);
        assert_eq!(planes[1].px[4], -5.0, "compensated pixels below 0 stay below 0");
        let m = c.read_mask(0).unwrap().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[0][..4], [0, 0, 0, 0]);
        assert_eq!(m[0][4], 1);
        std::fs::write(d.join("plain.cif"), b"II*\0\x08\0\0\0\0\0\0\0\0\0").unwrap();
        assert!(CifFile::open(&d.join("plain.cif")).unwrap_err().contains("33027"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The real ImageStream MkII example (IFCdata, GPL-3 data, kept outside the repo).
    #[test]
    fn the_real_imagestream_example_reads_420_objects_of_6_channels() {
        let Some(root) = std::env::var_os("STREAMFLOW_TEST_ASSETS") else { return };
        let p = Path::new(&root).join("imaging/ifcdata/example.cif");
        if !p.is_file() {
            return;
        }
        let c = CifFile::open(&p).unwrap();
        assert_eq!((c.objects().len(), c.n_channels), (420, 6));
        assert_eq!(c.objects()[0].number, 0);
        assert!(c.objects().windows(2).all(|w| w[1].number > w[0].number));
        assert_eq!(c.size_of(0), (63, 75));
        let mut min = f32::INFINITY;
        for k in 0..420 {
            let pl = c.read_object(k).unwrap();
            assert_eq!(pl.len(), 6);
            min = pl.iter().flat_map(|p| p.px.iter().copied()).fold(min, f32::min);
            let m = c.read_mask(k).unwrap().expect("every object has a mask");
            assert_eq!(m[0].len(), pl[0].px.len());
        }
        assert!(min < 0.0, "compensated values go below 0 ({min})");
        // the raw file holds the same objects, unsigned
        let r = CifFile::open(&p.with_extension("rif")).unwrap();
        assert_eq!(r.objects().len(), 420);
        assert!(r.raw);
        assert!(r.read_object(0).unwrap().iter().all(|p| p.px.iter().all(|&v| v >= 0.0)));
    }
}
