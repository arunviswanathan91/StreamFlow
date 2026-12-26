//! Per-event images for imaging flow cytometry (plan I1, I2 display, I8 extras).
//!
//! An FCS file from an imaging cytometer has one image per event kept beside it. This module links a sample to its
//! images without loading them: linking only lists the files and reads the first one (its channels and size);
//! each image is decoded when it is first shown and kept in a small least-recently-used cache (bounded by bytes);
//! passes over many images (training, classifying, features) read past the cache.
//!
//! Layouts read:
//! * **BD FACSDiscover S8 extracted TIFFs**: folders named by 8 digits (`00000000\`, `00010000\`, ... 10,000 events
//!   each) under the chosen folder, one multi-page TIFF per event (a page per image channel). BD's own `.cvw` is
//!   proprietary: extract it with BD's tool first (FlowJo 11 asks the same).
//! * **A folder of per-event files** (TIFF or PNG): one file per event (pages or colour planes are channels), or one
//!   file per event and channel named with a `Ch<k>` token (`Sample_123_Ch1.ome.tif`, as IDEAS exports them). The
//!   event's image number is the last number in the file name once the channel token is taken out.
//! * **Amnis CIF / RIF** (ImageStream, FlowSight): read directly by [`crate::cif`], one object per event, matched by
//!   the `Object Number` parameter IDEAS writes into its FCS exports (or by position).
//! * JPEG images are read too (public image sets are often published that way); they are lossy, 8-bit.
//!
//! A folder of images (or a `.cif`) can also be opened as a sample of its own ([`open_image_sample`]), with one
//! population per class sub-folder.
//!
//! An event is matched to its image by its position in the file (event `row` has image number `row + first`) or by
//! the value of an image-ID parameter. Display settings never change the data: they are applied to a copy for the
//! screen and for exported pictures only.

use sf_core::imgfeat::Plane;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Prefix of the derived image-feature channels (`Img-<channel>-<feature>`).
pub const IMG_PREFIX: &str = "Img-";

/// How the image files are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// BD S8: 8-digit folders of 10,000 events.
    S8Folders,
    /// One file (or one file per channel) per event in one folder.
    PerEventFiles,
    /// An Amnis ImageStream / FlowSight `.cif` file (all objects in one file).
    AmnisCif,
}

impl Layout {
    pub fn label(self) -> &'static str {
        match self {
            Layout::S8Folders => "BD S8 extracted TIFF folders",
            Layout::PerEventFiles => "per-event image files",
            Layout::AmnisCif => "Amnis CIF file",
        }
    }
}

/// How an event finds its image number.
#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    /// Event `row` (0-based position in the file) has image number `row + first`.
    EventIndex { first: i64 },
    /// The value of this parameter is the image number.
    Parameter(String),
}

impl Key {
    pub fn label(&self) -> String {
        match self {
            Key::EventIndex { first } => format!("event position (event 0 = image {first})"),
            Key::Parameter(p) => format!("the value of parameter {p}"),
        }
    }
}

/// Where one event's image lives.
#[derive(Debug, Clone, PartialEq)]
enum Entry {
    /// One file: pages (or colour planes) are the channels.
    File(PathBuf),
    /// One file per channel: `(channel number from the name, file)`, sorted by channel number.
    Channels(Vec<(u32, PathBuf)>),
    /// One object of an Amnis `.cif` file.
    Cif(CifEntry),
}

/// One object of an open `.cif` file.
#[derive(Debug, Clone)]
pub struct CifEntry {
    pub file: Arc<crate::cif::CifFile>,
    /// Index into the file's object list.
    pub object: usize,
}

impl PartialEq for CifEntry {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.file, &o.file) && self.object == o.object
    }
}

/// One event's image: a plane per channel, all the same size.
#[derive(Debug, Clone, PartialEq)]
pub struct EventImage {
    pub planes: Vec<Plane>,
}

/// A sample's link to its images.
#[derive(Debug, Clone)]
pub struct ImageLink {
    pub source: PathBuf,
    pub layout: Layout,
    pub key: Key,
    /// Names of the image channels (from the files' page names, the `Ch<k>` tokens, or `Ch1`, `Ch2`, ...; renamable).
    pub channel_names: Vec<String>,
    /// Width and height of the first image read.
    pub size: (usize, usize),
    entries: HashMap<u64, Entry>,
    /// Image files whose name holds no number.
    pub unnamed_files: usize,
}

impl ImageLink {
    pub fn n_images(&self) -> usize {
        self.entries.len()
    }

    /// The image number of event `row` of `s`, if it has one.
    pub fn image_id(&self, s: &crate::sample::LoadedSample, row: usize) -> Option<u64> {
        if row >= s.n_events {
            return None;
        }
        match &self.key {
            Key::EventIndex { first } => u64::try_from(row as i64 + first).ok(),
            Key::Parameter(p) => {
                let c = s.channel_index(p)?;
                let v = s.events[row * s.channels.len() + c];
                (v.is_finite() && v >= 0.0 && v.fract() == 0.0).then_some(v as u64)
            }
        }
    }

    pub fn has_image(&self, s: &crate::sample::LoadedSample, row: usize) -> bool {
        self.image_id(s, row).is_some_and(|id| self.entries.contains_key(&id))
    }

    /// Decode event `row`'s image from disk (no cache).
    pub fn load(&self, s: &crate::sample::LoadedSample, row: usize) -> Result<EventImage, String> {
        let id = self.image_id(s, row).ok_or_else(|| format!("No image data: event {row} has no image number ({})", self.key.label()))?;
        let e = self.entries.get(&id).ok_or_else(|| format!("No image data: there is no file for image {id} (event {row}) in {}", self.source.display()))?;
        let planes = match e {
            Entry::File(p) => decode_file(p)?.into_iter().map(|(_, pl)| pl).collect::<Vec<_>>(),
            Entry::Channels(list) => {
                let mut out = Vec::new();
                for (_, p) in list {
                    let pages = decode_file(p)?;
                    out.push(pages.into_iter().next().ok_or_else(|| format!("{} holds no image", p.display()))?.1);
                }
                out
            }
            Entry::Cif(c) => c.file.read_object(c.object)?,
        };
        if planes.is_empty() {
            return Err(format!("image {id} holds no channel"));
        }
        if let Some(p) = planes.iter().find(|p| (p.w, p.h) != (planes[0].w, planes[0].h)) {
            return Err(format!("the channels of image {id} differ in size ({} x {} and {} x {})", planes[0].w, planes[0].h, p.w, p.h));
        }
        Ok(EventImage { planes })
    }

    /// For the workspace file.
    pub fn to_json(&self) -> sf_core::json::Json {
        use sf_core::json::Json;
        let key = match &self.key {
            Key::EventIndex { first } => Json::obj().with("by", Json::Str("index".into())).with("first", Json::num(*first as f64)),
            Key::Parameter(p) => Json::obj().with("by", Json::Str("parameter".into())).with("parameter", Json::Str(p.clone())),
        };
        Json::obj().with("path", Json::Str(self.source.display().to_string())).with("key", key).with("channels", Json::Arr(self.channel_names.iter().map(|c| Json::Str(c.clone())).collect()))
    }
}

/// Everything imaging a session holds: the links, the image cache, image sets, classifiers and the last wall settings.
#[derive(Default)]
pub struct Images {
    /// By sample name.
    pub links: BTreeMap<String, ImageLink>,
    cache: Lru,
    /// The last Image Wall settings per sample name (order, page, display), so the next call continues from them.
    /// Session only: display settings are not data.
    pub walls: BTreeMap<String, WallSpec>,
    /// Image sets (curated favourites): name -> `(sample name, event row)`.
    pub sets: BTreeMap<String, Vec<(String, usize)>>,
    /// How the `Img-` channels were last made, for the methods text and the report.
    pub features_info: Option<String>,
    /// Trained image classifiers, by name (kept for this session only).
    pub models: BTreeMap<String, ImageModel>,
    /// Trained or loaded deep image classifiers, by name (session; save_image_classifier writes one to a file).
    pub deep_models: BTreeMap<String, DeepImageModel>,
    /// A deep classifier being trained (one at a time).
    pub deep_job: Option<DeepJob>,
}

/// A deep image classifier and the image channels it reads.
#[derive(Debug, Clone)]
pub struct DeepImageModel {
    pub model: sf_deep::Model,
    /// The image channels it reads, by name, in order (a subset of the sample's image channels).
    pub channels: Vec<String>,
    pub summary: String,
}

/// A deep classifier being trained on a worker thread.
pub struct DeepJob {
    pub name: String,
    pub job: crate::jobs::Job<sf_deep::Trained>,
    /// Epochs finished so far (the worker appends).
    pub progress: Arc<std::sync::Mutex<Vec<sf_deep::Epoch>>>,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
    pub channels: Vec<String>,
    pub epochs: usize,
    /// Text about the training data, put before the result.
    pub preface: String,
    /// The requested and the actual backend.
    pub requested: String,
    /// The validation split asked for: auto, samples or cells.
    pub validation: String,
    /// True when some label's images come from two or more samples.
    pub multi_sample: bool,
}

/// A trained classical image classifier (features + random forest).
#[derive(Debug, Clone)]
pub struct ImageModel {
    pub classes: Vec<String>,
    pub channels: Vec<String>,
    pub spec: sf_core::imgfeat::FeatureSpec,
    pub feature_names: Vec<String>,
    pub forest: sf_core::classify::Forest,
    /// Means and SDs the features were standardised with.
    pub means: Vec<f64>,
    pub sds: Vec<f64>,
    /// Image channels that had an object (a non-empty mask) in at least 95% of the training events: an event
    /// without one there is unlike anything the forest saw and is left unassigned instead of forced into a class.
    pub required: Vec<bool>,
    pub summary: String,
}

impl Images {
    pub fn link(&self, sample_name: &str) -> Option<&ImageLink> {
        self.links.get(sample_name)
    }

    /// Event `row` of `s`, from the cache or the disk.
    pub fn image(&mut self, s: &crate::sample::LoadedSample, row: usize) -> Result<Arc<EventImage>, String> {
        let link = self.links.get(&s.name).ok_or_else(|| format!("No image data: no images are linked to {} (link_images)", s.name))?;
        let key = (s.name.clone(), row);
        if let Some(img) = self.cache.get(&key) {
            return Ok(img);
        }
        let img = Arc::new(link.load(s, row)?);
        self.cache.put(key, img.clone());
        Ok(img)
    }

    /// Event `row` of `s` for a pass over many events (training, classifying): taken from the cache when it is
    /// there, otherwise read from the disk without being kept, so a pass over thousands of images does not fill the
    /// cache with images it reads once (the cache is for what is on screen).
    pub fn image_once(&self, s: &crate::sample::LoadedSample, row: usize) -> Result<Arc<EventImage>, String> {
        let link = self.links.get(&s.name).ok_or_else(|| format!("No image data: no images are linked to {} (link_images)", s.name))?;
        if let Some(img) = self.cache.peek(&(s.name.clone(), row)) {
            return Ok(img);
        }
        Ok(Arc::new(link.load(s, row)?))
    }

    pub fn forget(&mut self, sample_name: &str) {
        self.links.remove(sample_name);
        self.walls.remove(sample_name);
        self.cache.clear();
    }

    pub fn to_json(&self) -> sf_core::json::Json {
        use sf_core::json::Json;
        let mut links = Json::obj();
        for (k, l) in &self.links {
            links = links.with(k, l.to_json());
        }
        let mut sets = Json::obj();
        for (k, v) in &self.sets {
            sets = sets.with(k, Json::Arr(v.iter().map(|(s, r)| Json::obj().with("sample", Json::Str(s.clone())).with("event", Json::num(*r as f64))).collect()));
        }
        Json::obj().with("links", links).with("sets", sets).with("features_info", self.features_info.clone().map_or(Json::Null, Json::Str))
    }

    /// Re-link from a workspace file; returns notes for links that could not be made again.
    pub fn read_json(&mut self, doc: &sf_core::json::Json, samples: &[crate::sample::LoadedSample]) -> Vec<String> {
        use sf_core::json::Json;
        let mut notes = Vec::new();
        self.links.clear();
        self.sets.clear();
        self.cache.clear();
        self.features_info = doc.get("features_info").and_then(Json::as_str).map(str::to_string);
        if let Some(Json::Obj(links)) = doc.get("links") {
            for (name, l) in links {
                let Some(s) = samples.iter().find(|s| &s.name == name) else { continue };
                let path = l.get("path").and_then(Json::as_str).unwrap_or("");
                let key = match l.get("key").and_then(|k| k.get("by")).and_then(Json::as_str) {
                    Some("parameter") => Some(Key::Parameter(l.get("key").and_then(|k| k.get("parameter")).and_then(Json::as_str).unwrap_or("").to_string())),
                    Some("index") => Some(Key::EventIndex { first: l.get("key").and_then(|k| k.get("first")).and_then(Json::as_f64).unwrap_or(0.0) as i64 }),
                    _ => None,
                };
                let names: Vec<String> = l.get("channels").and_then(Json::as_arr).map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default();
                // a sample made from images alone is linked to them again the way it was opened
                let relinked = if s.keywords.contains_key(IMAGE_SOURCE_KEY) { open_image_sample(Path::new(path), &names).map(|is| is.link) } else { link_images(Path::new(path), s, key, &names) };
                match relinked {
                    Ok(link) => {
                        self.links.insert(name.clone(), link);
                    }
                    Err(e) => notes.push(format!("{name}: its images could not be linked again from {path}: {e}")),
                }
            }
        }
        if let Some(Json::Obj(sets)) = doc.get("sets") {
            for (name, v) in sets {
                let list = v.as_arr().unwrap_or(&[]).iter().filter_map(|e| Some((e.get("sample")?.as_str()?.to_string(), e.get("event")?.as_f64()? as usize))).collect();
                self.sets.insert(name.clone(), list);
            }
        }
        notes
    }
}

/// A small least-recently-used cache of decoded images, bounded by the bytes of its pixels (an image's size depends
/// on its pixels and channels, so a count alone does not bound it) and by a count.
struct Lru {
    map: HashMap<(String, usize), (u64, Arc<EventImage>)>,
    tick: u64,
    /// Bytes of pixels held.
    bytes: usize,
    budget: usize,
}

/// At most this many images...
const CACHE_IMAGES: usize = 800;
/// ...and this many bytes of pixels (a page or two of the Image Wall and the images looked at around it).
const CACHE_BYTES: usize = 96 << 20;

impl Default for Lru {
    fn default() -> Lru {
        Lru { map: HashMap::new(), tick: 0, bytes: 0, budget: CACHE_BYTES }
    }
}

fn image_bytes(img: &EventImage) -> usize {
    img.planes.iter().map(|p| p.px.len() * std::mem::size_of::<f32>()).sum()
}

impl Lru {
    fn get(&mut self, k: &(String, usize)) -> Option<Arc<EventImage>> {
        self.tick += 1;
        let t = self.tick;
        self.map.get_mut(k).map(|e| {
            e.0 = t;
            e.1.clone()
        })
    }

    /// Like `get`, without marking the image as recently used.
    fn peek(&self, k: &(String, usize)) -> Option<Arc<EventImage>> {
        self.map.get(k).map(|e| e.1.clone())
    }

    /// Keep `v`, first dropping the least recently used images until it fits (the newest image is always kept, even
    /// one larger than the budget).
    fn put(&mut self, k: (String, usize), v: Arc<EventImage>) {
        self.tick += 1;
        if let Some((_, old)) = self.map.remove(&k) {
            self.bytes -= image_bytes(&old);
        }
        let add = image_bytes(&v);
        while !self.map.is_empty() && (self.map.len() >= CACHE_IMAGES || self.bytes + add > self.budget) {
            let Some(old) = self.map.iter().min_by_key(|e| e.1 .0).map(|e| e.0.clone()) else { break };
            if let Some((_, img)) = self.map.remove(&old) {
                self.bytes -= image_bytes(&img);
            }
        }
        self.bytes += add;
        self.map.insert(k, (self.tick, v));
    }

    fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

// ---- file names ------------------------------------------------------------------------------------------------

const IMAGE_EXTS: [&str; 5] = ["tif", "tiff", "png", "jpg", "jpeg"];

fn is_image_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// `(image number, channel number)` from a file name: the channel is a `Ch<k>` token standing on its own
/// (`_Ch3.`, `Ch3_`), the image number the last run of digits once that token is removed.
pub fn parse_name(file_name: &str) -> (Option<u64>, Option<u32>) {
    let mut stem = file_name.to_string();
    for ext in [".ome.tiff", ".ome.tif", ".ome.jpg", ".ome.jpeg", ".tiff", ".tif", ".png", ".jpg", ".jpeg"] {
        if stem.to_ascii_lowercase().ends_with(ext) {
            stem.truncate(stem.len() - ext.len());
            break;
        }
    }
    let b: Vec<char> = stem.chars().collect();
    let mut channel = None;
    let mut cut: Option<(usize, usize)> = None;
    let mut i = 0;
    while i + 2 < b.len() + 1 {
        if i + 2 <= b.len() && b[i].eq_ignore_ascii_case(&'c') && b.get(i + 1).is_some_and(|c| c.eq_ignore_ascii_case(&'h')) && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 2 && (j == b.len() || !b[j].is_ascii_alphanumeric()) {
                channel = b[i + 2..j].iter().collect::<String>().parse().ok();
                cut = Some((i, j));
            }
        }
        i += 1;
    }
    let rest: Vec<char> = match cut {
        Some((a, z)) => b[..a].iter().chain(&b[z..]).copied().collect(),
        None => b,
    };
    let mut end = None;
    for k in (0..rest.len()).rev() {
        if rest[k].is_ascii_digit() {
            end = Some(k + 1);
            break;
        }
    }
    let id = end.and_then(|e| {
        let mut s = e;
        while s > 0 && rest[s - 1].is_ascii_digit() {
            s -= 1;
        }
        rest[s..e].iter().collect::<String>().parse().ok()
    });
    (id, channel)
}

fn is_s8_folder(p: &Path) -> bool {
    p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.len() == 8 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Link `s` to the images at `path` (a folder, or an Amnis `.cif` file). `key = None`: an image-ID parameter when
/// the sample has one (ImageID, Image ID, Object Number, ...), else the event position, starting at 0 or 1 as the
/// file numbers do. `names` renames the channels in order.
pub fn link_images(path: &Path, s: &crate::sample::LoadedSample, key: Option<Key>, names: &[String]) -> Result<ImageLink, String> {
    let (layout, entries, unnamed) = if path.is_file() {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext != "cif" && ext != "rif" {
            return Err(format!("{} is a file: link the folder that holds the image files (or an Amnis .cif / .rif file)", path.display()));
        }
        let cif = Arc::new(crate::cif::CifFile::open(path)?);
        let entries: HashMap<u64, Entry> = (0..cif.objects().len()).map(|k| (cif.objects()[k].number, Entry::Cif(CifEntry { file: cif.clone(), object: k }))).collect();
        (Layout::AmnisCif, entries, 0)
    } else {
        if !path.is_dir() {
            return Err(format!("{} does not exist", path.display()));
        }
        let list = |dir: &Path| -> Result<Vec<PathBuf>, String> {
            let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
            v.sort();
            Ok(v)
        };
        let top = list(path)?;
        let s8: Vec<&PathBuf> = top.iter().filter(|p| is_s8_folder(p)).collect();
        let (layout, files) = if !s8.is_empty() {
            let mut f = Vec::new();
            for d in &s8 {
                f.extend(list(d)?.into_iter().filter(|p| p.is_file() && is_image_file(p)));
            }
            (Layout::S8Folders, f)
        } else {
            (Layout::PerEventFiles, top.into_iter().filter(|p| p.is_file() && is_image_file(p)).collect::<Vec<_>>())
        };
        if files.is_empty() {
            return Err(format!("{} holds no TIFF, PNG or JPEG image files{}", path.display(), if layout == Layout::S8Folders { " in its 8-digit folders" } else { " (nor 8-digit folders of them, as BD S8 extracts make)" }));
        }
        let (entries, unnamed) = group_files(files);
        (layout, entries, unnamed)
    };
    if entries.is_empty() {
        return Err(format!("none of the images in {} has a number to match it to an event", path.display()));
    }
    let key = match key {
        Some(Key::Parameter(p)) => {
            let real = s.channels.iter().find(|c| c.eq_ignore_ascii_case(&p)).cloned().ok_or_else(|| format!("{} has no parameter {p}; its parameters: {}", s.name, s.channels.join(", ")))?;
            Key::Parameter(real)
        }
        Some(k) => k,
        None => match id_parameter(s) {
            Some(p) => Key::Parameter(p),
            None => Key::EventIndex { first: if entries.contains_key(&0) || !entries.contains_key(&1) { 0 } else { 1 } },
        },
    };
    // read the first image (lowest number) for its channels and size
    let first_id = *entries.keys().min().unwrap();
    let (size, channel_names) = entry_info(&entries[&first_id], names)?;
    Ok(ImageLink { source: path.to_path_buf(), layout, key, channel_names, size, entries, unnamed_files: unnamed })
}

/// The FCS-style keyword that marks a sample made from images alone; its value is the folder or `.cif` file the
/// images came from, so a saved workspace can open it again.
pub const IMAGE_SOURCE_KEY: &str = "SF-IMAGE-SOURCE";

/// A sample made from images alone (no FCS file): one event per image, with its link and, when the images sit in
/// one sub-folder per class, the class populations.
pub struct ImageSample {
    pub sample: crate::sample::LoadedSample,
    pub link: ImageLink,
    /// `(class name, event rows)`: one per sub-folder, in name order (empty for a flat folder).
    pub classes: Vec<(String, Vec<u32>)>,
}

/// Group image files into per-event entries by the number (and `Ch<k>` token) in their names; also the number of
/// files without a number.
fn group_files(files: Vec<PathBuf>) -> (HashMap<u64, Entry>, usize) {
    let mut singles: HashMap<u64, PathBuf> = HashMap::new();
    let mut per_ch: HashMap<u64, Vec<(u32, PathBuf)>> = HashMap::new();
    let mut unnamed = 0;
    for f in files {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        match parse_name(&name) {
            (Some(id), Some(ch)) => per_ch.entry(id).or_default().push((ch, f)),
            (Some(id), None) => {
                singles.insert(id, f);
            }
            (None, _) => unnamed += 1,
        }
    }
    let mut entries: HashMap<u64, Entry> = singles.into_iter().map(|(k, v)| (k, Entry::File(v))).collect();
    for (id, mut v) in per_ch {
        v.sort();
        entries.insert(id, Entry::Channels(v));
    }
    (entries, unnamed)
}

/// The size and channel names of an entry, read from its first file; `names` renames the channels in order.
fn entry_info(e: &Entry, names: &[String]) -> Result<((usize, usize), Vec<String>), String> {
    let (size, auto) = match e {
        Entry::File(p) => {
            let pages = decode_file(p)?;
            let size = pages.first().map(|(_, pl)| (pl.w, pl.h)).ok_or_else(|| format!("{} holds no image", p.display()))?;
            (size, pages.iter().enumerate().map(|(k, (n, _))| n.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Ch{}", k + 1))).collect::<Vec<_>>())
        }
        Entry::Channels(list) => {
            let pages = decode_file(&list[0].1)?;
            let size = pages.first().map(|(_, pl)| (pl.w, pl.h)).ok_or_else(|| format!("{} holds no image", list[0].1.display()))?;
            (size, list.iter().map(|(c, _)| format!("Ch{c}")).collect())
        }
        Entry::Cif(c) => (c.file.size_of(c.object), c.file.channel_names()),
    };
    let mut channel_names = auto;
    for (k, n) in names.iter().enumerate() {
        if let Some(slot) = channel_names.get_mut(k) {
            if !n.trim().is_empty() {
                *slot = n.trim().to_string();
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    for n in &channel_names {
        if !seen.insert(n.to_ascii_lowercase()) {
            return Err(format!("two image channels are named {n}; give channel_names"));
        }
    }
    Ok((size, channel_names))
}

/// Open a folder of per-event images, or an Amnis `.cif` file, as a sample of its own: one event per image, with
/// the parameter `Image Number` (the number in the file name, or the CIF object number) and, when the folder holds
/// one sub-folder of images per class (as IDEAS exports and public image sets are laid out), a `Class` parameter
/// (0, 1, ... in sub-folder name order) and one population per class. `Img-` features, the Image Wall and the
/// classifiers then work on it like on any linked sample.
pub fn open_image_sample(path: &Path, names: &[String]) -> Result<ImageSample, String> {
    let stem = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let list = |dir: &Path| -> Result<Vec<PathBuf>, String> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        v.sort();
        Ok(v)
    };
    // (class index, image number, entry), in event order
    let mut events: Vec<(Option<usize>, u64, Entry)> = Vec::new();
    let mut class_names: Vec<String> = Vec::new();
    let mut unnamed = 0;
    let layout;
    if path.is_file() {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext != "cif" && ext != "rif" {
            return Err(format!("{} is a file: open a folder of image files or an Amnis .cif / .rif file", path.display()));
        }
        let cif = Arc::new(crate::cif::CifFile::open(path)?);
        for (k, obj) in cif.objects().iter().enumerate() {
            events.push((None, obj.number, Entry::Cif(CifEntry { file: cif.clone(), object: k })));
        }
        layout = Layout::AmnisCif;
    } else if path.is_dir() {
        let top = list(path)?;
        let mut files: Vec<PathBuf> = top.iter().filter(|p| p.is_file() && is_image_file(p)).cloned().collect();
        for d in top.iter().filter(|p| is_s8_folder(p)) {
            files.extend(list(d)?.into_iter().filter(|p| p.is_file() && is_image_file(p)));
        }
        if !files.is_empty() {
            let (entries, u) = group_files(files);
            unnamed = u;
            let mut ids: Vec<u64> = entries.keys().copied().collect();
            ids.sort_unstable();
            let mut entries = entries;
            for id in ids {
                events.push((None, id, entries.remove(&id).unwrap()));
            }
        } else {
            // one sub-folder of images per class
            for d in top.iter().filter(|p| p.is_dir()) {
                let f: Vec<PathBuf> = list(d)?.into_iter().filter(|p| p.is_file() && is_image_file(p)).collect();
                if f.is_empty() {
                    continue;
                }
                let (entries, u) = group_files(f);
                unnamed += u;
                if entries.is_empty() {
                    continue;
                }
                let c = class_names.len();
                class_names.push(d.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()));
                let mut ids: Vec<u64> = entries.keys().copied().collect();
                ids.sort_unstable();
                let mut entries = entries;
                for id in ids {
                    events.push((Some(c), id, entries.remove(&id).unwrap()));
                }
            }
        }
        layout = Layout::PerEventFiles;
    } else {
        return Err(format!("{} does not exist", path.display()));
    }
    if events.is_empty() {
        return Err(format!("{} holds no TIFF, PNG or JPEG image file with a number in its name, nor sub-folders of them (one per class)", path.display()));
    }
    let (size, channel_names) = entry_info(&events[0].2, names)?;
    let with_class = !class_names.is_empty();
    let chans: Vec<&str> = if with_class { vec!["Image Number", "Class"] } else { vec!["Image Number"] };
    let mut data = Vec::with_capacity(events.len() * chans.len());
    let mut classes: Vec<(String, Vec<u32>)> = class_names.iter().map(|n| (n.clone(), Vec::new())).collect();
    let mut entries = HashMap::new();
    let mut max_id = 0u64;
    for (row, (c, id, e)) in events.into_iter().enumerate() {
        data.push(id as f32);
        max_id = max_id.max(id);
        if let Some(c) = c {
            data.push(c as f32);
            classes[c].1.push(row as u32);
        }
        entries.insert(row as u64, e);
    }
    let mut ranges = vec![(max_id + 1) as f64];
    if with_class {
        ranges.push(class_names.len() as f64);
    }
    let mut sample = crate::sample::LoadedSample::synthetic(&stem, &chans, ranges, data);
    sample.path = Some(path.to_path_buf());
    sample.keywords.insert(IMAGE_SOURCE_KEY.into(), path.display().to_string());
    sample.keywords.insert("$FIL".into(), stem.clone());
    if layout == Layout::AmnisCif {
        sample.keywords.insert("$CYT".into(), "Amnis (CIF)".into());
    }
    let link = ImageLink { source: path.to_path_buf(), layout, key: Key::EventIndex { first: 0 }, channel_names, size, entries, unnamed_files: unnamed };
    Ok(ImageSample { sample, link, classes })
}

/// A parameter that holds each event's image number, if the sample has one.
pub fn id_parameter(s: &crate::sample::LoadedSample) -> Option<String> {
    const NAMES: [&str; 7] = ["imageid", "imgid", "imagenumber", "objectnumber", "object", "imageindex", "cellid"];
    s.channels.iter().find(|c| {
        let k: String = c.chars().filter(|ch| ch.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        NAMES.contains(&k.as_str())
    }).cloned()
}

/// What linking found, in words: the "image files" check.
pub fn link_report(link: &ImageLink, s: &crate::sample::LoadedSample) -> String {
    let with = (0..s.n_events).filter(|&r| link.has_image(s, r)).count();
    let without = s.n_events - with;
    let used: std::collections::HashSet<u64> = (0..s.n_events).filter_map(|r| link.image_id(s, r)).collect();
    let orphans = link.entries.keys().filter(|k| !used.contains(k)).count();
    let mut t = format!(
        "{}: {} images in {} ({}), matched by {}. {} of {} events have an image ({:.1}%){}. Channels ({}): {}. Image size {} x {} pixels.",
        s.name,
        link.n_images(),
        link.source.display(),
        link.layout.label(),
        link.key.label(),
        with,
        s.n_events,
        100.0 * with as f64 / s.n_events.max(1) as f64,
        if without > 0 { format!("; {without} show \"No image data\"") } else { String::new() },
        link.channel_names.len(),
        link.channel_names.join(", "),
        link.size.0,
        link.size.1
    );
    if orphans > 0 {
        t.push_str(&format!(" {orphans} image file(s) match no event of this sample."));
    }
    if link.unnamed_files > 0 {
        t.push_str(&format!(" {} file(s) have no number in their name and were left out.", link.unnamed_files));
    }
    t
}

// ---- decoding --------------------------------------------------------------------------------------------------

/// Every page of a TIFF (or the planes of a PNG) as `(page name, plane)`; colour or multi-sample pages give one
/// plane per sample.
pub fn decode_file(path: &Path) -> Result<Vec<(Option<String>, Plane)>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if ext == "png" {
        return decode_png(&bytes).map_err(|e| format!("{}: {e}", path.display()));
    }
    if ext == "jpg" || ext == "jpeg" {
        return decode_jpeg(&bytes).map_err(|e| format!("{}: {e}", path.display()));
    }
    decode_tiff(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn decode_tiff(bytes: &[u8]) -> Result<Vec<(Option<String>, Plane)>, String> {
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::tags::Tag;
    use tiff::ColorType;
    let mut d = Decoder::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    loop {
        let (w, h) = d.dimensions().map_err(|e| e.to_string())?;
        let (w, h) = (w as usize, h as usize);
        let spp = match d.colortype().map_err(|e| e.to_string())? {
            ColorType::Gray(_) => 1,
            ColorType::GrayA(_) => 2,
            ColorType::RGB(_) => 3,
            ColorType::RGBA(_) => 4,
            ColorType::Multiband { num_samples, .. } => num_samples as usize,
            other => return Err(format!("TIFF colour type {other:?} is not an image channel layout StreamFLOW reads")),
        };
        let planar = d.find_tag(Tag::PlanarConfiguration).ok().flatten().and_then(|v| v.into_u16().ok()) == Some(2);
        let name = d.find_tag(Tag::Unknown(285)).ok().flatten().and_then(|v| v.into_string().ok()).map(|s| s.trim_end_matches('\0').trim().to_string());
        let vals: Vec<f32> = match d.read_image().map_err(|e| e.to_string())? {
            DecodingResult::U8(v) => v.into_iter().map(f32::from).collect(),
            DecodingResult::U16(v) => v.into_iter().map(f32::from).collect(),
            DecodingResult::U32(v) => v.into_iter().map(|x| x as f32).collect(),
            DecodingResult::U64(v) => v.into_iter().map(|x| x as f32).collect(),
            DecodingResult::I8(v) => v.into_iter().map(f32::from).collect(),
            DecodingResult::I16(v) => v.into_iter().map(f32::from).collect(),
            DecodingResult::I32(v) => v.into_iter().map(|x| x as f32).collect(),
            DecodingResult::I64(v) => v.into_iter().map(|x| x as f32).collect(),
            DecodingResult::F16(v) => v.into_iter().map(f32::from).collect(),
            DecodingResult::F32(v) => v,
            DecodingResult::F64(v) => v.into_iter().map(|x| x as f32).collect(),
        };
        if w.checked_mul(h).and_then(|n| n.checked_mul(spp)).is_none_or(|n| vals.len() < n) {
            return Err(format!("a page of {w} x {h} pixels with {spp} sample(s) holds only {} values", vals.len()));
        }
        for k in 0..spp {
            let px: Vec<f32> = if planar { vals[k * w * h..(k + 1) * w * h].to_vec() } else { (0..w * h).map(|i| vals[i * spp + k]).collect() };
            let nm = if spp == 1 { name.clone() } else { name.as_ref().map(|n| format!("{n} {}", k + 1)) };
            out.push((nm, Plane::new(w, h, px)?));
        }
        if !d.more_images() {
            break;
        }
        d.next_image().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// A JPEG (8-bit; lossy, so only for display, features and classifiers on image sets published that way):
/// greyscale gives one plane, colour three.
fn decode_jpeg(bytes: &[u8]) -> Result<Vec<(Option<String>, Plane)>, String> {
    let mut d = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(bytes));
    let px = d.decode().map_err(|e| format!("{e:?}"))?;
    let info = d.info().ok_or("a JPEG without a size")?;
    let (w, h) = (info.width as usize, info.height as usize);
    if w == 0 || h == 0 {
        return Err("an empty JPEG".into());
    }
    let spp = px.len() / (w * h);
    if spp == 0 || spp * w * h != px.len() {
        return Err(format!("a {w} x {h} JPEG decoded to {} values", px.len()));
    }
    (0..spp).map(|k| Ok((None, Plane::new(w, h, (0..w * h).map(|p| px[p * spp + k] as f32).collect())?))).collect()
}

/// A PNG as straight RGBA pixels, to show on screen.
pub fn picture(bytes: &[u8]) -> Result<([usize; 2], Vec<u8>), String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; r.output_buffer_size().ok_or("PNG too large")?];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let n = info.color_type.samples();
    let rgba = buf[..info.buffer_size()]
        .chunks_exact(n)
        .flat_map(|p| match n {
            1 => [p[0], p[0], p[0], 255],
            2 => [p[0], p[0], p[0], p[1]],
            3 => [p[0], p[1], p[2], 255],
            _ => [p[0], p[1], p[2], p[3]],
        })
        .collect();
    Ok(([info.width as usize, info.height as usize], rgba))
}

fn decode_png(bytes: &[u8]) -> Result<Vec<(Option<String>, Plane)>, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; r.output_buffer_size().ok_or("PNG too large")?];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width as usize, info.height as usize);
    let spp = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err("indexed-colour PNG images are not image channels".into()),
    };
    let sixteen = info.bit_depth == png::BitDepth::Sixteen;
    let at = |i: usize| -> f32 { if sixteen { u16::from_be_bytes([buf[2 * i], buf[2 * i + 1]]) as f32 } else { buf[i] as f32 } };
    // alpha is not a channel
    let chans = if spp == 2 || spp == 4 { spp - 1 } else { spp };
    (0..chans).map(|k| Ok((None, Plane::new(w, h, (0..w * h).map(|p| at(p * spp + k)).collect())?))).collect()
}

// ---- display ---------------------------------------------------------------------------------------------------

/// How one image channel is shown (display only).
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelDisplay {
    pub show: bool,
    pub colour: [u8; 3],
    /// Gain on the automatic range (1 = the range fills the screen).
    pub exposure: f32,
    /// Output = input^(1/gamma): above 1 brightens dim detail.
    pub gamma: f32,
    /// A 3 x 3 box blur on the screen copy.
    pub smooth: bool,
}

/// The default colours of channels 1, 2, 3, ...: grey, green, magenta, cyan, yellow, red, blue, orange.
pub const PALETTE: [[u8; 3]; 8] = [[220, 220, 220], [60, 220, 60], [230, 60, 230], [60, 220, 230], [235, 220, 60], [240, 70, 60], [80, 120, 255], [255, 150, 40]];

impl ChannelDisplay {
    pub fn defaults(n: usize) -> Vec<ChannelDisplay> {
        (0..n).map(|k| ChannelDisplay { show: true, colour: PALETTE[k % PALETTE.len()], exposure: 1.0, gamma: 1.0, smooth: false }).collect()
    }
}

/// A channel's display range, shared by every picture on the page so that they stay comparable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub lo: f32,
    pub hi: f32,
    /// Full brightness above a picture's own background (its rim: the cell sits in the middle).
    pub above: f32,
}

/// The background of one picture: the median of its rim.
fn ground(p: &Plane) -> f32 {
    let last = p.px.len().saturating_sub(p.w);
    let mut rim: Vec<f32> = (0..p.px.len()).filter(|&i| i % p.w == 0 || i % p.w == p.w - 1 || i < p.w || i >= last).map(|i| p.px[i]).filter(|v| v.is_finite()).collect();
    rim.sort_by(f32::total_cmp);
    rim.get(rim.len() / 2).copied().unwrap_or(0.0)
}

/// The display range of each channel over a set of images: from the 0.5th to the 99.5th percentile of their
/// pixels (one hot pixel cannot darken the rest), and the same above each picture's own background, which can differ
/// from picture to picture. A channel that holds only the camera's noise is not stretched to full brightness.
pub fn auto_ranges(imgs: &[&EventImage], n_channels: usize) -> Vec<Range> {
    (0..n_channels)
        .map(|c| {
            let planes: Vec<(&Plane, f32)> = imgs.iter().filter_map(|i| i.planes.get(c)).filter(|p| p.w > 0 && !p.px.is_empty()).map(|p| (p, ground(p))).collect();
            // a cap on the work for large pages: every k-th pixel
            let step = planes.iter().map(|p| p.0.px.len()).sum::<usize>() / 400_000 + 1;
            let sorted = |own: bool| {
                let mut v: Vec<f32> = planes.iter().flat_map(|&(p, g)| p.px.iter().map(move |v| if own { v - g } else { *v })).filter(|x| x.is_finite()).step_by(step).collect();
                v.sort_by(f32::total_cmp);
                v
            };
            let q = |v: &[f32], p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
            let v = sorted(false);
            if v.is_empty() {
                return Range { lo: 0.0, hi: 1.0, above: 1.0 };
            }
            let (lo, hi, bright) = (q(&v, 0.005), q(&v, 0.995), q(&sorted(true), 0.995));
            let mut off: Vec<f32> = planes.iter().flat_map(|&(p, g)| (0..p.px.len()).filter(|&i| i % p.w == 0 || i % p.w == p.w - 1).map(move |i| (p.px[i] - g).abs())).filter(|x| x.is_finite()).collect();
            off.sort_by(f32::total_cmp);
            let noise = 1.4826 * off.get(off.len() / 2).copied().unwrap_or(0.0);
            let above = bright.max(10.0 * noise);
            Range { lo, hi: if hi > lo { hi } else { lo + 1.0 }, above: if above > 0.0 { above } else { 1.0 } }
        })
        .collect()
}

fn smooth3(p: &Plane) -> Vec<f32> {
    let (w, h) = (p.w as i64, p.h as i64);
    (0..p.px.len())
        .map(|i| {
            let (x, y) = ((i % p.w) as i64, (i / p.w) as i64);
            let (mut s, mut n) = (0.0, 0.0);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (a, b) = (x + dx, y + dy);
                    if a >= 0 && b >= 0 && a < w && b < h {
                        s += p.px[(b * w + a) as usize];
                        n += 1.0;
                    }
                }
            }
            s / n
        })
        .collect()
}

/// One channel's display level in 0..1 at every pixel. In an overlay a coloured channel is light from the cell, so
/// black is this picture's own background; a white or grey one, and any channel shown alone, keeps its whole range
/// (brightfield is darker than its background in places).
fn levels(p: &Plane, d: &ChannelDisplay, range: Range, overlay: bool) -> Vec<f32> {
    let src = if d.smooth { smooth3(p) } else { p.px.clone() };
    let [r, g, b] = d.colour;
    let (lo, hi) = if overlay && !(r == g && g == b) { let z = ground(p); (z, z + range.above) } else { (range.lo, range.hi) };
    let g = if d.gamma > 0.0 { 1.0 / d.gamma } else { 1.0 };
    src.iter().map(|&v| (((v - lo) / (hi - lo)) * d.exposure).clamp(0.0, 1.0).powf(g)).collect()
}

/// One event as a picture: all channels overlaid, then each channel alone, in one row: `(w, h, rgba)`.
pub fn event_strip(img: &EventImage, disp: &[ChannelDisplay], ranges: &[Range], tile: usize) -> (usize, usize, Vec<u8>) {
    let n = img.planes.len();
    let gap = 2;
    let w = (n + 1) * tile + (n + 2) * gap;
    let h = tile + 2 * gap;
    let mut out = vec![0u8; w * h * 4];
    for px in out.chunks_exact_mut(4) {
        px.copy_from_slice(&[38, 40, 44, 255]);
    }
    for k in 0..=n {
        let x = gap + k * (tile + gap);
        for yy in gap..gap + tile {
            for xx in x..x + tile {
                let o = (yy * w + xx) * 4;
                out[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
        draw_image(&mut out, w, x, gap, tile, img, disp, ranges, if k == 0 { None } else { Some(k - 1) });
    }
    (w, h, out)
}

/// Draw `planes` (composite of the shown channels, or one channel when `only` is set) into an RGBA `size x size`
/// square of `out` (`stride` pixels per row) at `(ox, oy)`, scaled to fit with its aspect kept, on black.
#[allow(clippy::too_many_arguments)]
pub fn draw_image(out: &mut [u8], stride: usize, ox: usize, oy: usize, size: usize, img: &EventImage, disp: &[ChannelDisplay], ranges: &[Range], only: Option<usize>) {
    let Some(p0) = img.planes.first() else { return };
    let (w, h) = (p0.w, p0.h);
    if w == 0 || h == 0 {
        return;
    }
    let scale = size as f32 / w.max(h) as f32;
    let (dw, dh) = (((w as f32 * scale) as usize).max(1).min(size), ((h as f32 * scale) as usize).max(1).min(size));
    let (x0, y0) = (ox + (size - dw) / 2, oy + (size - dh) / 2);
    let chans: Vec<usize> = match only {
        Some(c) => vec![c],
        None => (0..img.planes.len()).filter(|&c| disp.get(c).map_or(true, |d| d.show)).collect(),
    };
    let lv: Vec<(usize, Vec<f32>)> = chans
        .iter()
        .filter_map(|&c| {
            let d = disp.get(c).cloned().unwrap_or(ChannelDisplay { show: true, colour: PALETTE[c % 8], exposure: 1.0, gamma: 1.0, smooth: false });
            Some((c, levels(img.planes.get(c)?, &d, ranges.get(c).copied().unwrap_or(Range { lo: 0.0, hi: 1.0, above: 1.0 }), only.is_none())))
        })
        .collect();
    for ty in 0..dh {
        for tx in 0..dw {
            let (sx, sy) = (((tx as f32 + 0.5) / scale) as usize, ((ty as f32 + 0.5) / scale) as usize);
            let si = sy.min(h - 1) * w + sx.min(w - 1);
            let mut rgb = [0f32; 3];
            for (c, l) in &lv {
                // a single channel shown alone is drawn in grey, the way the channel strip shows it
                let col = if only.is_some() { [255, 255, 255] } else { disp.get(*c).map_or(PALETTE[c % 8], |d| d.colour) };
                for k in 0..3 {
                    rgb[k] += l[si] * col[k] as f32;
                }
            }
            let o = ((y0 + ty) * stride + x0 + tx) * 4;
            if o + 3 < out.len() {
                for k in 0..3 {
                    out[o + k] = rgb[k].min(255.0) as u8;
                }
                out[o + 3] = 255;
            }
        }
    }
}

/// A 3 x 5 pixel font for event numbers burnt into exported walls (digits and `#`).
fn glyph(c: char) -> Option<[u8; 5]> {
    Some(match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 1, 1],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        '#' => [5, 7, 5, 7, 5],
        _ => return None,
    })
}

/// Burn `text` (digits) into `out` at `(x, y)` with pixel scale `k`, white on a dark box.
pub fn draw_label(out: &mut [u8], stride: usize, x: usize, y: usize, text: &str, k: usize) {
    let n = text.chars().count();
    let (bw, bh) = (n * 4 * k + k, 7 * k);
    let rows = out.len() / 4 / stride.max(1);
    for yy in y..(y + bh).min(rows) {
        for xx in x..(x + bw).min(stride) {
            let o = (yy * stride + xx) * 4;
            out[o] /= 3;
            out[o + 1] /= 3;
            out[o + 2] /= 3;
        }
    }
    for (i, c) in text.chars().enumerate() {
        let Some(g) = glyph(c) else { continue };
        for (gy, row) in g.iter().enumerate() {
            for gx in 0..3 {
                if row & (4 >> gx) == 0 {
                    continue;
                }
                for dy in 0..k {
                    for dx in 0..k {
                        let (px, py) = (x + k + (i * 4 + gx) * k + dx, y + k + gy * k + dy);
                        if px < stride && py < rows {
                            let o = (py * stride + px) * 4;
                            out[o..o + 3].copy_from_slice(&[255, 255, 255]);
                        }
                    }
                }
            }
        }
    }
}

/// How the wall lays its events out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallMode {
    /// One square per event: the shown channels overlaid in their colours.
    Composite,
    /// One row of squares per event: each shown channel apart, in grey.
    Channels,
}

/// A page of the wall as an RGBA picture: `(width, height, pixels)`. `cells` are the page's events in order
/// (`None` = an event with no image, drawn as an empty square); `labels` are burnt into each cell when given.
pub fn render_page(cells: &[(usize, Option<Arc<EventImage>>)], cols: usize, tile: usize, mode: WallMode, disp: &[ChannelDisplay], ranges: &[Range], labels: bool) -> (usize, usize, Vec<u8>) {
    let gap = 2;
    let shown: Vec<usize> = (0..disp.len()).filter(|&c| disp[c].show).collect();
    let per = if mode == WallMode::Channels { shown.len().max(1) } else { 1 };
    let cols = cols.max(1);
    let rows = cells.len().div_ceil(cols).max(1);
    let cell_w = per * tile + (per - 1) * gap;
    let (w, h) = (cols * cell_w + (cols + 1) * gap, rows * tile + (rows + 1) * gap);
    let mut out = vec![0u8; w * h * 4];
    for px in out.chunks_exact_mut(4) {
        px.copy_from_slice(&[38, 40, 44, 255]);
    }
    for (k, (row, img)) in cells.iter().enumerate() {
        let (cx, cy) = (gap + (k % cols) * (cell_w + gap), gap + (k / cols) * (tile + gap));
        for j in 0..per {
            let x = cx + j * (tile + gap);
            for yy in cy..cy + tile {
                for xx in x..x + tile {
                    let o = (yy * w + xx) * 4;
                    out[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
                }
            }
            if let Some(img) = img {
                let only = (mode == WallMode::Channels).then(|| shown.get(j).copied()).flatten();
                draw_image(&mut out, w, x, cy, tile, img, disp, ranges, only);
            }
        }
        if labels {
            draw_label(&mut out, w, cx, cy, &format!("{row}"), if tile >= 96 { 2 } else { 1 });
        }
    }
    (w, h, out)
}

/// The order of a wall's events: by the value of a channel (missing values last), or a seeded random draw, or the
/// file's own order.
#[derive(Debug, Clone, PartialEq)]
pub enum WallSort {
    File,
    Param { channel: String, descending: bool },
    Random { seed: u64 },
}

pub fn sort_rows(rows: &mut Vec<usize>, sort: &WallSort, s: &crate::sample::LoadedSample) {
    match sort {
        WallSort::File => rows.sort_unstable(),
        WallSort::Random { seed } => {
            rows.sort_unstable();
            let mut rng = sf_core::rng::Rng::new(*seed);
            for i in (1..rows.len()).rev() {
                rows.swap(i, rng.below(i + 1));
            }
        }
        WallSort::Param { channel, descending } => {
            let Some(c) = s.channel_index(channel) else { return };
            let d = s.channels.len();
            let val = |r: usize| s.events[r * d + c];
            rows.sort_by(|&a, &b| {
                let (x, y) = (val(a), val(b));
                match (x.is_finite(), y.is_finite()) {
                    (true, true) => if *descending { y.total_cmp(&x) } else { x.total_cmp(&y) }.then(a.cmp(&b)),
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    _ => a.cmp(&b),
                }
            });
        }
    }
}

/// Everything that decides what a wall shows (display only: the data never change).
#[derive(Debug, Clone, PartialEq)]
pub struct WallSpec {
    pub rows: usize,
    pub cols: usize,
    /// 0-based.
    pub page: usize,
    pub sort: WallSort,
    pub mode: WallMode,
    pub disp: Vec<ChannelDisplay>,
    /// Pixels per image square in an exported picture.
    pub tile: usize,
    /// Leave out events that have no image (default: they show as an empty square, "No image data").
    pub only_with_images: bool,
}

impl WallSpec {
    pub fn new(n_channels: usize) -> WallSpec {
        WallSpec { rows: 4, cols: 6, page: 0, sort: WallSort::File, mode: WallMode::Composite, disp: ChannelDisplay::defaults(n_channels), tile: 96, only_with_images: false }
    }

    pub fn per_page(&self) -> usize {
        (self.rows * self.cols).max(1)
    }

    /// In words, for the screen and the methods text.
    pub fn describe(&self, names: &[String]) -> String {
        let sort = match &self.sort {
            WallSort::File => "in file order".to_string(),
            WallSort::Param { channel, descending } => format!("sorted by {channel} ({})", if *descending { "highest first" } else { "lowest first" }),
            WallSort::Random { seed } => format!("in a random order (seed {seed})"),
        };
        let chans: Vec<String> = self
            .disp
            .iter()
            .zip(names)
            .filter(|(d, _)| d.show)
            .map(|(d, n)| format!("{n} (rgb {},{},{}{}{}{})", d.colour[0], d.colour[1], d.colour[2], if d.exposure != 1.0 { format!(", exposure x{}", d.exposure) } else { String::new() }, if d.gamma != 1.0 { format!(", gamma {}", d.gamma) } else { String::new() }, if d.smooth { ", smoothed" } else { "" }))
            .collect();
        format!("{} x {} images per page, {sort}, {}; channels shown: {}. Display settings change the picture only, never the data.", self.cols, self.rows, if self.mode == WallMode::Composite { "channels overlaid" } else { "channels side by side" }, if chans.is_empty() { "none".into() } else { chans.join(", ") })
    }
}

/// RGBA to PNG bytes.
pub fn png_bytes(w: usize, h: usize, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, w as u32, h as u32);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let mut wr = e.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

// ---- saved columns ---------------------------------------------------------------------------------------------

/// A column of numbers as base64 of little-endian f32 (exact, and a third the size of decimal text).
pub fn encode_f32(v: impl Iterator<Item = f32>) -> String {
    let bytes: Vec<u8> = v.flat_map(f32::to_le_bytes).collect();
    crate::assist::base64(&bytes)
}

pub fn decode_f32(t: &str) -> Option<Vec<f32>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let s = t.trim().as_bytes();
    if s.len() % 4 != 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(s.len() / 4 * 3);
    for q in s.chunks(4) {
        let pad = q.iter().rev().take_while(|&&c| c == b'=').count();
        let mut n = 0u32;
        for (k, &c) in q.iter().enumerate() {
            n |= if k >= 4 - pad { 0 } else { val(c)? } << (18 - 6 * k);
        }
        let b = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        bytes.extend_from_slice(&b[..3 - pad]);
    }
    if bytes.len() % 4 != 0 {
        return None;
    }
    Some(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

// ---- features over many events ---------------------------------------------------------------------------------

/// Image features of `rows` of `s` (in that order), decoded straight from disk on all cores. Returns one row of
/// [`sf_core::imgfeat::feature_names`] values per event (NaN for an event with no image or an unreadable one), and
/// the number of events whose image could not be read with the first such error.
pub fn features_for(link: &ImageLink, s: &crate::sample::LoadedSample, rows: &[usize], spec: &sf_core::imgfeat::FeatureSpec) -> (Vec<Vec<f64>>, usize, Option<String>) {
    let width = sf_core::imgfeat::feature_names(&link.channel_names, spec).len();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16);
    let chunk = rows.len().div_ceil(threads).max(1);
    let results: Vec<(Vec<Vec<f64>>, usize, Option<String>)> = std::thread::scope(|sc| {
        let handles: Vec<_> = rows
            .chunks(chunk)
            .map(|part| {
                sc.spawn(move || {
                    let mut out = Vec::with_capacity(part.len());
                    let (mut bad, mut first) = (0usize, None);
                    for &r in part {
                        let f = link.load(s, r).and_then(|img| {
                            if img.planes.len() != link.channel_names.len() {
                                return Err(format!("event {r}'s image has {} channels, not {}", img.planes.len(), link.channel_names.len()));
                            }
                            sf_core::imgfeat::event_features(&img.planes, spec)
                        });
                        match f {
                            Ok(v) => out.push(v),
                            Err(e) => {
                                if link.has_image(s, r) {
                                    bad += 1;
                                    first.get_or_insert(e);
                                }
                                out.push(vec![f64::NAN; width]);
                            }
                        }
                    }
                    (out, bad, first)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| (vec![], 0, Some("a feature thread failed".into())))).collect()
    });
    let mut all = Vec::with_capacity(rows.len());
    let (mut bad, mut first) = (0, None);
    for (v, b, f) in results {
        all.extend(v);
        bad += b;
        if first.is_none() {
            first = f;
        }
    }
    (all, bad, first)
}

#[cfg(test)]
pub(crate) mod fixture {
    //! A synthetic S8-like experiment with known truth: an FCS file and a TIFF per event in 8-digit folders.
    use super::*;

    /// Event `i`'s image: channel 1 a disc whose radius is `6 + (i % 5)` (so its area is known), channel 2 the same
    /// disc at twice the brightness shifted 3 pixels right (delta centre of mass 3), channel 3 an ellipse 12 x 6
    /// for even events (eccentricity 0.866) and a disc of 9 for odd ones. 48 x 48 pixels, background 100, 16-bit.
    pub fn event_planes(i: usize) -> Vec<Vec<u16>> {
        let r = 6.0 + (i % 5) as f64;
        let disc = |cx: f64, cy: f64, a: f64, b: f64, v: u16| -> Vec<u16> {
            (0..48 * 48).map(|k| {
                let (x, y) = ((k % 48) as f64 - cx, (k / 48) as f64 - cy);
                if (x / a).powi(2) + (y / b).powi(2) <= 1.0 { 100 + v } else { 100 }
            }).collect()
        };
        let (a, b) = if i % 2 == 0 { (12.0, 6.0) } else { (9.0, 9.0) };
        vec![disc(22.0, 24.0, r, r, 1000), disc(25.0, 24.0, r, r, 2000), disc(24.0, 24.0, a, b, 500)]
    }

    pub fn write_tiff(path: &Path, planes: &[Vec<u16>], w: u32, h: u32) {
        use tiff::encoder::{colortype::Gray16, TiffEncoder};
        let f = std::fs::File::create(path).unwrap();
        let mut e = TiffEncoder::new(std::io::BufWriter::new(f)).unwrap();
        for p in planes {
            e.write_image::<Gray16>(w, h, p).unwrap();
        }
    }

    /// `n` events: `FSC-A` = event number, `ImageID` = event number + 1 (so it differs from the position); images in
    /// `00000000\` (and `00010000\` when n > 10,000 is not needed: `split` puts events from `split` on in the second
    /// folder to exercise it). Events listed in `missing` get no file.
    pub fn make(dir: &Path, n: usize, split: usize, missing: &[usize]) -> PathBuf {
        let img = dir.join("images");
        for k in 0..n {
            if missing.contains(&k) {
                continue;
            }
            let folder = img.join(if k < split { "00000000" } else { "00010000" });
            std::fs::create_dir_all(&folder).unwrap();
            write_tiff(&folder.join(format!("{:08}.tiff", k + 1)), &event_planes(k), 48, 48);
        }
        let mut ev = Vec::new();
        for k in 0..n {
            ev.extend([k as f32 * 10.0, (k + 1) as f32]);
        }
        let fcs = dir.join("s8.fcs");
        write_fcs(&fcs, &["FSC-A", "ImageID"], &ev);
        fcs
    }

    /// A float FCS file with these channels (`events` row-major).
    pub fn write_fcs(path: &Path, names: &[&str], events: &[f32]) {
        let params: Vec<sf_fcs::Param> = names.iter().map(|n| sf_fcs::Param { name: n.to_string(), stain: String::new(), range: 262_144.0, bits: 32, exponent: "0,0".into() }).collect();
        std::fs::write(path, sf_fcs::write_fcs(&params, events, &[]).unwrap()).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sf-img-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const TEN: Range = Range { lo: 0.0, hi: 10.0, above: 10.0 };

    #[test]
    fn file_names_give_the_image_number_and_the_channel() {
        assert_eq!(parse_name("00000123.tiff"), (Some(123), None));
        assert_eq!(parse_name("Sample_12_Ch3.ome.tif"), (Some(12), Some(3)));
        assert_eq!(parse_name("ch2_45.png"), (Some(45), Some(2)));
        assert_eq!(parse_name("Batch2_Event77.tif"), (Some(77), None));
        assert_eq!(parse_name("CH11_Cell_9.TIF"), (Some(9), Some(11)));
        assert_eq!(parse_name("Chart5.tif"), (Some(5), None), "a word starting with ch is not a channel token");
        assert_eq!(parse_name("image.tif"), (None, None));
    }

    #[test]
    fn s8_folders_are_linked_by_the_id_parameter_and_images_decode_with_their_exact_pixels() {
        let d = tmp("s8");
        let fcs = fixture::make(&d, 30, 20, &[7]);
        let s = LoadedSample::from_fcs(&fcs).unwrap();
        let link = link_images(&d.join("images"), &s, None, &[]).unwrap();
        assert_eq!(link.layout, Layout::S8Folders);
        assert_eq!(link.key, Key::Parameter("ImageID".into()), "the ImageID parameter is found by itself");
        assert_eq!(link.n_images(), 29);
        assert_eq!(link.channel_names, vec!["Ch1", "Ch2", "Ch3"]);
        assert_eq!(link.size, (48, 48));
        let rep = link_report(&link, &s);
        assert!(rep.contains("29 of 30 events have an image") && rep.contains("1 show \"No image data\""), "{rep}");
        // event 7 has no file; event 25 is in the second folder
        assert!(link.load(&s, 7).unwrap_err().starts_with("No image data"));
        let img = link.load(&s, 25).unwrap();
        let want = fixture::event_planes(25);
        assert_eq!(img.planes.len(), 3);
        for (p, w) in img.planes.iter().zip(&want) {
            assert_eq!(p.px, w.iter().map(|&v| v as f32).collect::<Vec<_>>());
        }
        // by position instead: event k is image k+1, so "first" must be 1
        let by_pos = link_images(&d.join("images"), &s, Some(Key::EventIndex { first: 1 }), &["BF".into(), "DNA".into()]).unwrap();
        assert_eq!(by_pos.load(&s, 25).unwrap(), img);
        assert_eq!(by_pos.channel_names, vec!["BF", "DNA", "Ch3"]);
        // the cache keeps the least recently used out
        let mut imgs = Images::default();
        imgs.links.insert(s.name.clone(), link);
        assert!(Arc::ptr_eq(&imgs.image(&s, 3).unwrap(), &imgs.image(&s, 3).unwrap()));
        assert_eq!(imgs.cache.len(), 1);
        // a pass over many images reads past the cache: a cached image is shared, an uncached one is not kept
        assert!(Arc::ptr_eq(&imgs.image_once(&s, 3).unwrap(), &imgs.image(&s, 3).unwrap()));
        assert_eq!(*imgs.image_once(&s, 4).unwrap(), by_pos.load(&s, 4).unwrap(), "image_once reads the same pixels");
        assert_eq!(imgs.cache.len(), 1, "image_once keeps nothing");
        // the cache is bounded by bytes: each image is 48 x 48 x 3 f32, so a budget of three holds three
        let one = 48 * 48 * 3 * 4;
        imgs.cache.budget = 3 * one;
        for r in [1, 2, 3, 4, 5] {
            imgs.image(&s, r).unwrap();
        }
        assert_eq!((imgs.cache.len(), imgs.cache.bytes), (3, 3 * one));
        assert!(imgs.cache.peek(&(s.name.clone(), 5)).is_some() && imgs.cache.peek(&(s.name.clone(), 1)).is_none(), "the oldest went first");
        imgs.cache.budget = one / 2;
        imgs.image(&s, 6).unwrap();
        assert_eq!((imgs.cache.len(), imgs.cache.bytes), (1, one), "an image larger than the budget is still kept, alone");
        imgs.cache.clear();
        assert_eq!(imgs.cache.bytes, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn per_channel_files_are_grouped_by_event_and_the_workspace_relinks_them() {
        let d = tmp("perch");
        let n = 6;
        let mut ev = Vec::new();
        for k in 0..n {
            ev.push(k as f32);
            for (c, plane) in fixture::event_planes(k).iter().enumerate() {
                fixture::write_tiff(&d.join(format!("Exp_{k}_Ch{}.ome.tif", c + 1)), &[plane.clone()], 48, 48);
            }
        }
        let fcs = d.join("x.fcs");
        fixture::write_fcs(&fcs, &["FSC-A"], &ev);
        let s = LoadedSample::from_fcs(&fcs).unwrap();
        let link = link_images(&d, &s, None, &[]).unwrap();
        assert_eq!((link.layout, link.key.clone()), (Layout::PerEventFiles, Key::EventIndex { first: 0 }));
        assert_eq!(link.channel_names, vec!["Ch1", "Ch2", "Ch3"]);
        assert_eq!(link.load(&s, 4).unwrap().planes[1].px, fixture::event_planes(4)[1].iter().map(|&v| v as f32).collect::<Vec<_>>());
        let mut imgs = Images::default();
        imgs.links.insert(s.name.clone(), link);
        imgs.sets.insert("favourites".into(), vec![(s.name.clone(), 2)]);
        let json = imgs.to_json();
        let mut back = Images::default();
        assert!(back.read_json(&json, std::slice::from_ref(&s)).is_empty());
        assert_eq!(back.links[&s.name].n_images(), 6);
        assert_eq!(back.sets["favourites"], vec![(s.name.clone(), 2)]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_amnis_cif_links_by_object_number_and_opens_as_a_sample() {
        let d = tmp("cif");
        let objs: Vec<(u64, usize, usize, Vec<u16>)> = (0..4u64).map(|k| (k, 6, 2, (0..12).map(|i| (k * 100 + i) as u16).collect())).collect();
        let p = d.join("run.cif");
        crate::cif::tests::write_cif(&p, 2, &objs);
        // an IDEAS FCS export: Object Number in reverse order, one object without an event
        let s = LoadedSample::synthetic("run.fcs", &["Object Number", "Intensity_MC_Ch02"], vec![4.0, 1e5], vec![3.0, 1.0, 2.0, 1.0, 1.0, 1.0]);
        let link = link_images(&p, &s, None, &[]).unwrap();
        assert_eq!(link.layout, Layout::AmnisCif);
        assert_eq!(link.key, Key::Parameter("Object Number".into()));
        assert_eq!((link.channel_names.clone(), link.size), (vec!["Ch1".to_string(), "Ch2".into()], (3, 2)));
        let img = link.load(&s, 0).unwrap();
        assert_eq!(img.planes.len(), 2);
        assert_eq!(img.planes[1].px[0], 303.0, "event 0 is object 3, channel 2 starts at x = 3");
        assert!(link_report(&link, &s).contains("1 image file(s) match no event"));
        let is = open_image_sample(&p, &[]).unwrap();
        assert_eq!((is.sample.n_events, is.sample.channels.clone()), (4, vec!["Image Number".to_string()]));
        assert_eq!(is.sample.keywords.get(IMAGE_SOURCE_KEY).map(String::as_str), Some(p.display().to_string().as_str()));
        assert_eq!(is.link.load(&is.sample, 2).unwrap().planes[0].px[1], 201.0);
        // the raw .rif opens and links the same way (2026-12-20: both were refused as "a file")
        let r = d.join("run.rif");
        std::fs::copy(&p, &r).unwrap();
        assert_eq!(open_image_sample(&r, &[]).unwrap().sample.n_events, 4);
        assert_eq!(link_images(&r, &s, None, &[]).unwrap().layout, Layout::AmnisCif);
        std::fs::write(d.join("run.txt"), "x").unwrap();
        assert!(open_image_sample(&d.join("run.txt"), &[]).err().unwrap().contains(".cif / .rif"));
        assert!(link_images(&d.join("nothing"), &s, None, &[]).unwrap_err().contains("does not exist"));
        assert!(link_images(&d, &s, None, &[]).unwrap_err().contains("no TIFF, PNG or JPEG"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_of_class_folders_opens_as_a_sample_with_one_population_per_class() {
        let d = tmp("classes");
        for (c, n) in [("G1", 3), ("Mitosis", 2)] {
            std::fs::create_dir_all(d.join(c)).unwrap();
            for k in 0..n {
                for ch in [1, 2] {
                    fixture::write_tiff(&d.join(c).join(format!("{}_Ch{ch}.ome.tif", 10 + k)), &[vec![(ch * 10 + k) as u16; 16]], 4, 4);
                }
            }
        }
        let is = open_image_sample(&d, &["BF".into()]).unwrap();
        assert_eq!(is.sample.n_events, 5);
        assert_eq!(is.sample.channels, vec!["Image Number".to_string(), "Class".into()]);
        assert_eq!(is.classes, vec![("G1".to_string(), vec![0, 1, 2]), ("Mitosis".to_string(), vec![3, 4])]);
        assert_eq!(is.link.channel_names, vec!["BF".to_string(), "Ch2".into()]);
        // event 4 is Mitosis image 11, its second channel
        assert_eq!(is.link.load(&is.sample, 4).unwrap().planes[1].px[0], 21.0);
        assert_eq!(is.sample.events[4 * 2..4 * 2 + 2], [11.0, 1.0]);
        // a saved workspace links it again the way it was opened (by row), not by searching for an image number
        let mut imgs = Images::default();
        imgs.links.insert(is.sample.name.clone(), is.link.clone());
        let mut back = Images::default();
        assert!(back.read_json(&imgs.to_json(), std::slice::from_ref(&is.sample)).is_empty());
        assert_eq!(back.links[&is.sample.name].key, Key::EventIndex { first: 0 });
        assert_eq!(back.links[&is.sample.name].load(&is.sample, 4).unwrap().planes[1].px[0], 21.0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn png_and_multisample_tiff_pages_split_into_channels() {
        let d = tmp("png");
        // an RGB PNG: red = 10, green = 200, blue = 30
        let rgb: Vec<u8> = (0..4 * 3).flat_map(|_| [10u8, 200, 30]).collect();
        let mut bytes = Vec::new();
        {
            let mut e = png::Encoder::new(&mut bytes, 4, 3);
            e.set_color(png::ColorType::Rgb);
            e.set_depth(png::BitDepth::Eight);
            e.write_header().unwrap().write_image_data(&rgb).unwrap();
        }
        let planes = decode_png(&bytes).unwrap();
        assert_eq!(planes.len(), 3);
        assert_eq!((planes[1].1.w, planes[1].1.h), (4, 3));
        assert!(planes[1].1.px.iter().all(|&v| v == 200.0));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sorting_is_by_value_or_a_seeded_draw_and_the_wall_picture_has_its_cells() {
        let s = LoadedSample::synthetic("x", &["A"], vec![10.0], vec![3.0, 1.0, f32::NAN, 2.0]);
        let mut r = vec![0, 1, 2, 3];
        sort_rows(&mut r, &WallSort::Param { channel: "A".into(), descending: false }, &s);
        assert_eq!(r, vec![1, 3, 0, 2], "missing values last");
        sort_rows(&mut r, &WallSort::Param { channel: "A".into(), descending: true }, &s);
        assert_eq!(r, vec![0, 3, 1, 2]);
        let (mut a, mut b) = ((0..50).collect::<Vec<_>>(), (0..50).collect::<Vec<_>>());
        sort_rows(&mut a, &WallSort::Random { seed: 9 }, &s);
        sort_rows(&mut b, &WallSort::Random { seed: 9 }, &s);
        assert_eq!(a, b, "the same seed gives the same order");
        assert_ne!(a, (0..50).collect::<Vec<_>>());
        // a 2-channel image: channel 0 a bright cell on a dark background, channel 1 dark: composite in channel 0's colour only
        let cell = (0..16).map(|i| if [5, 6, 9, 10].contains(&i) { 10.0 } else { 0.0 }).collect();
        let img = Arc::new(EventImage { planes: vec![Plane::new(4, 4, cell).unwrap(), Plane::new(4, 4, vec![0.0; 16]).unwrap()] });
        let mut disp = ChannelDisplay::defaults(2);
        disp[0].colour = [255, 0, 0];
        let (w, h, px) = render_page(&[(5, Some(img.clone())), (6, None)], 2, 8, WallMode::Composite, &disp, &[TEN; 2], false);
        assert_eq!((w, h), (2 * 8 + 3 * 2, 8 + 2 * 2));
        let at = |x: usize, y: usize| &px[(y * w + x) * 4..(y * w + x) * 4 + 4];
        assert_eq!(at(2 + 4, 2 + 4), &[255, 0, 0, 255], "red composite");
        assert_eq!(at(2 + 8 + 2 + 4, 2 + 4), &[0, 0, 0, 255], "no image: an empty square");
        // channel mode: two squares per event
        let (w2, _, _) = render_page(&[(5, Some(img))], 1, 8, WallMode::Channels, &disp, &[TEN; 2], true);
        assert_eq!(w2, 2 * 8 + 2 + 2 * 2);
        // exposure and gamma act on the display only
        let p = Plane::new(1, 1, vec![2.5]).unwrap();
        let d = ChannelDisplay { show: true, colour: [255; 3], exposure: 2.0, gamma: 2.0, smooth: false };
        assert!((levels(&p, &d, TEN, false)[0] - 0.5f32.powf(0.5)).abs() < 1e-6);
    }

    #[test]
    fn saved_feature_columns_come_back_bit_for_bit() {
        for n in 0..7 {
            let v: Vec<f32> = (0..n).map(|k| if k == 2 { f32::NAN } else { k as f32 * 1.37 - 2.0 }).collect();
            let back = decode_f32(&encode_f32(v.iter().copied())).unwrap();
            assert_eq!(back.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), v.iter().map(|x| x.to_bits()).collect::<Vec<_>>());
        }
        assert!(decode_f32("abc").is_none());
    }

    /// Writes the synthetic S8-like run (300 events, event 7 without an image) to `STREAMFLOW_IMG_DEMO_DIR`, for a
    /// headless check: `streamflow run <dir>\s8.fcs --cmd link_images --params {"path":"<dir>\images"} --cmd
    /// image_wall --params {...} --plots <out>`.
    #[test]
    #[ignore]
    fn write_the_demo_imaging_run() {
        let Some(dir) = std::env::var_os("STREAMFLOW_IMG_DEMO_DIR") else { return };
        let d = PathBuf::from(dir);
        std::fs::create_dir_all(&d).unwrap();
        let fcs = fixture::make(&d, 300, 200, &[7]);
        eprintln!("wrote {}", fcs.display());
    }

    /// Reads the Hennig example TIFFs if they are on this machine (local check only: they are not licensed for the
    /// repository and are never copied into it).
    /// In an overlay each picture's own background is black for a coloured channel, noise alone stays dark, and a
    /// white channel (brightfield) keeps its dark parts.
    #[test]
    fn a_background_or_noise_is_not_stretched_to_full_brightness() {
        let mut rng = sf_core::rng::Rng::new(4);
        let side = 40;
        let mut plane = |ground: f32, cell: f32| Plane { w: side, h: side, px: (0..side * side).map(|i| {
            let (x, y) = ((i % side) as f32 - 19.5, (i / side) as f32 - 19.5);
            let noise = (0..12).map(|_| rng.next_f64()).sum::<f64>() as f32 - 6.0;
            ground + 3.0 * noise + if x * x + y * y < 100.0 { cell } else { 0.0 }
        }).collect() };
        // the second picture's camera offset is half as high as the first one's cell
        let a = EventImage { planes: vec![plane(100.0, 0.0), plane(100.0, 400.0), plane(100.0, -60.0)] };
        let b = EventImage { planes: vec![plane(100.0, 0.0), plane(300.0, 400.0), plane(100.0, -60.0)] };
        let r = auto_ranges(&[&a, &b], 3);
        let look = |colour| ChannelDisplay { show: true, colour, exposure: 1.0, gamma: 1.0, smooth: false };
        let level = |img: &EventImage, c: usize, colour| {
            let l = levels(&img.planes[c], &look(colour), r[c], true);
            (l[5 * side + 5], l[20 * side + 20])
        };
        let (green, white) = ([0, 255, 0], [255, 255, 255]);
        assert!(levels(&a.planes[0], &look(green), r[0], true).iter().sum::<f32>() / 1600.0 < 0.1, "noise alone stays dark");
        for img in [&a, &b] {
            let (out, cell) = level(img, 1, green);
            assert!(out < 0.05 && cell > 0.9, "{out} {cell}");
            let (out, cell) = level(img, 2, white);
            assert!(out > 0.6 && cell < 0.4, "the cell is darker than its background: {out} {cell}");
        }
    }

    #[test]
    #[ignore]
    fn the_local_hennig_example_tiffs_decode() {
        let dir = PathBuf::from(std::env::var_os("STREAMFLOW_IFC_EXAMPLES").unwrap_or_default()).join(r"cell_cycle\Step2_output_tiled_tifs\G1");
        if !dir.exists() {
            eprintln!("SKIPPED: example folder missing");
            return;
        }
        for f in std::fs::read_dir(&dir).unwrap().flatten() {
            let pages = decode_file(&f.path()).unwrap();
            let p = &pages[0].1;
            let (lo, hi) = p.px.iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            eprintln!("{}: {} page(s), {} x {}, values {lo}..{hi}", f.path().display(), pages.len(), p.w, p.h);
            assert!(p.w > 0 && hi > lo);
        }
    }
}
