//! Dye library: fluorochrome spectra and panel-design facts read from the user's own JSON files.
//!
//! Nothing is shipped: the library is whatever files the user puts in a folder (see `sf-app`'s dye library
//! folder), so no third party's data or licence travels with StreamFLOW. Three layouts are read, record by record:
//!
//! * **Simple** (the documented one): `{"name", "aliases", "ex_max_nm", "em_max_nm", "laser_nm", "filter",
//!   "brightness" (1-5), "tandem", "excitation": [[nm, value], ...], "emission": [[nm, value], ...]}`.
//! * **Gridded**: the same facts with `"spectra": {"wavelength_start_nm", "wavelength_step_nm", "excitation": [...],
//!   "emission": [...]}` (one value per grid step), plus `optimal_laser_nm`, `optimal_filter`,
//!   `relative_brightness_1to5`, `full_name`.
//! * **Measured**: `"spectra": [ {"solvent", "absorption_spectrum": {"nm": [...], "value": [...]},
//!   "emission_spectrum": {...}}, ... ]` (one entry per measurement); the entry with both curves, measured in an
//!   aqueous solvent when there is one, is used. Its excitation is an ABSORPTION curve, and the dye says so.
//!
//! A file is a list of records, or an object with a `"dyes"` list (and optionally `"source"`). Curves are
//! normalised to a maximum of 1; negative values (baseline noise) are read as 0.
//!
//! Pair similarity is the cosine of two dyes' predicted full-spectrum signatures on a generic five-laser
//! instrument (355, 405, 488, 561, 640 nm; 10 nm emission bins above each laser): the measure a spectral
//! cytometer's similarity index uses, computed here from published spectra rather than measured, and labelled so.

use crate::json::Json;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Dye {
    pub name: String,
    pub aliases: Vec<String>,
    pub ex_max_nm: Option<f64>,
    pub em_max_nm: Option<f64>,
    /// The laser line the dye is read on (the record's optimal laser).
    pub laser_nm: Option<f64>,
    pub filter: Option<String>,
    /// Relative brightness 1 (dim) to 5 (brightest), as the source rates it.
    pub brightness: Option<u8>,
    /// Measured stain index on CD4 cells, relative to PE = 100 (the median over the instruments it was measured on).
    pub stain_index: Option<f64>,
    pub tandem: Option<bool>,
    /// `(nm, value)`, ascending, maximum 1, never negative. Empty when the record has no curve.
    pub excitation: Vec<(f64, f64)>,
    pub emission: Vec<(f64, f64)>,
    /// The excitation curve is an absorption spectrum (close to, but not the same as, excitation).
    pub excitation_is_absorption: bool,
    /// The file (relative to the library folder) the record came from.
    pub source: String,
    /// e.g. the solvent a measured spectrum was taken in.
    pub note: Option<String>,
}

impl Dye {
    pub fn has_spectra(&self) -> bool {
        !self.emission.is_empty()
    }

    /// Excitation (or absorption) at `nm`, 0..1; 0 outside the curve.
    pub fn excitation_at(&self, nm: f64) -> f64 {
        interp(&self.excitation, nm)
    }

    /// Emission at `nm`, 0..1; 0 outside the curve.
    pub fn emission_at(&self, nm: f64) -> f64 {
        interp(&self.emission, nm)
    }

    /// How well a laser excites the dye relative to its own laser (or its excitation peak), from the curve.
    /// `None` without an excitation curve.
    pub fn relative_excitation(&self, laser_nm: f64) -> Option<f64> {
        if self.excitation.is_empty() {
            return None;
        }
        let own = self.laser_nm.map(|l| self.excitation_at(l)).filter(|v| *v > 1e-3).unwrap_or(1.0);
        Some(self.excitation_at(laser_nm) / own)
    }
}

/// Linear interpolation of an ascending `(x, y)` curve; 0 outside it.
pub fn interp(c: &[(f64, f64)], x: f64) -> f64 {
    if c.is_empty() || !x.is_finite() || x < c[0].0 || x > c[c.len() - 1].0 {
        return 0.0;
    }
    let i = c.partition_point(|p| p.0 < x);
    if i < c.len() && c[i].0 == x {
        return c[i].1;
    }
    if i == 0 {
        return c[0].1;
    }
    let (a, b) = (c[i - 1], c[i]);
    if b.0 <= a.0 {
        return a.1;
    }
    a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0)
}

/// Sort, drop non-finite points, clip negatives to 0 and scale to a maximum of 1. All-zero curves become empty.
pub fn normalise(mut c: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    c.retain(|p| p.0.is_finite() && p.1.is_finite());
    c.sort_by(|a, b| a.0.total_cmp(&b.0));
    c.dedup_by(|b, a| a.0 == b.0);
    for p in &mut c {
        p.1 = p.1.max(0.0);
    }
    let m = c.iter().map(|p| p.1).fold(0.0, f64::max);
    if m <= 0.0 {
        return Vec::new();
    }
    c.into_iter().map(|(x, y)| (x, y / m)).collect()
}

fn peak(c: &[(f64, f64)]) -> Option<f64> {
    c.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).map(|p| p.0)
}

/// The key names are compared by: lower case, letters and digits only, common long forms shortened
/// ("Alexa Fluor 488" = "AF488", "Brilliant Violet 421" = "BV421").
pub fn squash(s: &str) -> String {
    let t: String = s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    let mut t = t
        .replace("alexafluor", "af")
        .replace("alexa", "af")
        .replace("brilliantultraviolet", "buv")
        .replace("brilliantviolet", "bv")
        .replace("brilliantblue", "bb")
        .replace("superbright", "sb")
        .replace("efluor", "ef")
        .replace("phycoerythrin", "pe")
        .replace("allophycocyanin", "apc");
    // "BV786" and "BV785" are the same dye sold under two numbers
    if t == "bv786" {
        t = "bv785".into();
    }
    t
}

fn num(j: Option<&Json>) -> Option<f64> {
    match j {
        Some(Json::Num(x)) if x.is_finite() => Some(*x),
        Some(Json::Str(s)) => s.trim().trim_end_matches("nm").trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

fn text(j: Option<&Json>) -> Option<String> {
    j.and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn pairs(j: Option<&Json>) -> Vec<(f64, f64)> {
    let Some(a) = j.and_then(Json::as_arr) else { return Vec::new() };
    a.iter().filter_map(|p| p.as_arr()).filter(|p| p.len() >= 2).filter_map(|p| Some((p[0].as_f64()?, p[1].as_f64()?))).collect()
}

fn nm_value(j: Option<&Json>) -> Vec<(f64, f64)> {
    let Some(o) = j else { return Vec::new() };
    let (Some(x), Some(y)) = (o.get("nm").and_then(Json::as_arr), o.get("value").and_then(Json::as_arr)) else { return Vec::new() };
    x.iter().zip(y).filter_map(|(a, b)| Some((a.as_f64()?, b.as_f64()?))).collect()
}

fn gridded(sp: &Json, key: &str) -> Vec<(f64, f64)> {
    let (Some(start), Some(step)) = (num(sp.get("wavelength_start_nm")), num(sp.get("wavelength_step_nm"))) else { return Vec::new() };
    let Some(v) = sp.get(key).and_then(Json::as_arr) else { return Vec::new() };
    v.iter().enumerate().filter_map(|(i, y)| Some((start + step * i as f64, y.as_f64()?))).collect()
}

fn aqueous(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    ["pbs", "buffer", "water", "h2o", "saline", "tris", "hepes"].iter().any(|w| s.contains(w))
}

/// One record of any of the three layouts; `None` when it has no name.
pub fn parse_record(r: &Json, source: &str) -> Option<Dye> {
    let name = text(r.get("name"))?;
    let mut aliases: Vec<String> = r.get("aliases").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|a| text(Some(a))).collect();
    let mut d = Dye {
        name,
        aliases: Vec::new(),
        ex_max_nm: num(r.get("ex_max_nm")),
        em_max_nm: num(r.get("em_max_nm")),
        laser_nm: num(r.get("laser_nm")).or_else(|| num(r.get("optimal_laser_nm"))),
        filter: text(r.get("filter")).or_else(|| text(r.get("optimal_filter"))),
        brightness: num(r.get("brightness")).or_else(|| num(r.get("relative_brightness_1to5"))).filter(|b| (1.0..=5.0).contains(b)).map(|b| b.round() as u8),
        stain_index: num(r.get("stain_index_vs_pe")),
        tandem: r.get("tandem").and_then(Json::as_bool),
        excitation: Vec::new(),
        emission: Vec::new(),
        excitation_is_absorption: false,
        source: source.to_string(),
        note: None,
    };
    match r.get("spectra") {
        Some(sp @ Json::Obj(_)) => {
            d.excitation = normalise(gridded(sp, "excitation"));
            d.emission = normalise(gridded(sp, "emission"));
        }
        Some(Json::Arr(entries)) => {
            // measured spectra: prefer an entry with both curves, then an aqueous solvent
            let score = |e: &Json| {
                let both = !nm_value(e.get("absorption_spectrum")).is_empty() as u8 + !nm_value(e.get("emission_spectrum")).is_empty() as u8;
                let aq = text(e.get("solvent")).map_or(false, |s| aqueous(&s)) as u8;
                both * 2 + aq
            };
            if let Some(e) = entries.iter().enumerate().max_by_key(|(i, e)| (score(e), usize::MAX - i)).map(|(_, e)| e) {
                d.excitation = normalise(nm_value(e.get("absorption_spectrum")));
                d.emission = normalise(nm_value(e.get("emission_spectrum")));
                d.excitation_is_absorption = !d.excitation.is_empty();
                d.note = text(e.get("solvent")).map(|s| format!("measured in {s}"));
                // the peaks of the curve, not the listed maxima (some listed maxima are 0 or swapped)
                d.ex_max_nm = peak(&d.excitation).or_else(|| e.get("absorption_max_nm").and_then(Json::as_arr).and_then(|a| a.first()).and_then(Json::as_f64));
                d.em_max_nm = peak(&d.emission).or_else(|| e.get("emission_max_nm").and_then(Json::as_arr).and_then(|a| a.first()).and_then(Json::as_f64));
            }
        }
        _ => {
            d.excitation = normalise(pairs(r.get("excitation")));
            d.emission = normalise(pairs(r.get("emission")));
        }
    }
    if d.ex_max_nm.map_or(true, |x| x <= 0.0) {
        d.ex_max_nm = peak(&d.excitation);
    }
    if d.em_max_nm.map_or(true, |x| x <= 0.0) {
        d.em_max_nm = peak(&d.emission);
    }
    if let Some(full) = text(r.get("full_name")) {
        aliases.push(full);
    }
    let key = squash(&d.name);
    let mut seen = vec![key];
    for a in aliases {
        let k = squash(&a);
        // a purely numeric alias ("27") would match any channel number
        if k.len() >= 2 && !k.chars().all(|c| c.is_ascii_digit()) && !seen.contains(&k) {
            seen.push(k);
            d.aliases.push(a);
        }
    }
    Some(d)
}

/// The records of one file's text.
pub fn parse_file(text: &str, source: &str) -> Result<Vec<Dye>, String> {
    let j = Json::parse(text).map_err(|e| format!("{source}: not JSON ({e:?})"))?;
    let (list, src) = match &j {
        Json::Arr(a) => (a.as_slice(), source.to_string()),
        Json::Obj(_) => match j.get("dyes").and_then(Json::as_arr) {
            Some(a) => (a, j.get("source").and_then(Json::as_str).map(|s| format!("{source} ({s})")).unwrap_or_else(|| source.to_string())),
            None => return Err(format!("{source}: a dye file is a list of dyes or an object with a \"dyes\" list")),
        },
        _ => return Err(format!("{source}: a dye file is a list of dyes or an object with a \"dyes\" list")),
    };
    Ok(list.iter().filter_map(|r| parse_record(r, &src)).collect())
}

#[derive(Debug, Clone, Default)]
pub struct DyeLibrary {
    pub dyes: Vec<Dye>,
    /// (file, dyes read) for each file read.
    pub files: Vec<(String, usize)>,
    /// Files that could not be read, with the reason.
    pub problems: Vec<String>,
    pub folder: Option<PathBuf>,
    /// (squashed name or alias, dye index), built once so matching does not re-squash every name.
    keys: Vec<(String, usize)>,
    /// Positions in `keys`, sorted by (key, dye index): [`DyeLibrary::get`] finds a name by binary search instead
    /// of reading every key (it runs many times a frame on the Panel Builder).
    order: Vec<u32>,
}

/// How complete a record is: a record with a laser, a filter and curves wins over a bare name.
fn richness(d: &Dye) -> u32 {
    (d.laser_nm.is_some() as u32) * 4 + (d.has_spectra() as u32) * 3 + (!d.excitation_is_absorption && !d.excitation.is_empty()) as u32 * 2 + d.brightness.is_some() as u32 + d.filter.is_some() as u32
}

impl DyeLibrary {
    /// Every `.json` in `folder` and its subfolders (two levels), files in name order.
    pub fn load_dir(folder: &Path) -> DyeLibrary {
        let mut lib = DyeLibrary { folder: Some(folder.to_path_buf()), ..Default::default() };
        let mut files = Vec::new();
        collect_json(folder, 0, &mut files);
        files.sort();
        for f in files {
            let rel = f.strip_prefix(folder).unwrap_or(&f).to_string_lossy().replace('\\', "/");
            match std::fs::read_to_string(&f).map_err(|e| format!("{rel}: {e}")).and_then(|t| parse_file(&t, &rel)) {
                Ok(v) => {
                    lib.files.push((rel, v.len()));
                    lib.dyes.extend(v);
                }
                Err(e) => lib.problems.push(e),
            }
        }
        lib.index();
        lib
    }

    pub fn from_dyes(dyes: Vec<Dye>) -> DyeLibrary {
        let mut lib = DyeLibrary { dyes, ..Default::default() };
        lib.index();
        lib
    }

    fn index(&mut self) {
        self.keys = self.dyes.iter().enumerate().flat_map(|(i, d)| std::iter::once(&d.name).chain(d.aliases.iter()).map(move |n| (squash(n), i))).filter(|(k, _)| !k.is_empty()).collect();
        let mut order: Vec<u32> = (0..self.keys.len() as u32).collect();
        order.sort_by(|&a, &b| self.keys[a as usize].cmp(&self.keys[b as usize]));
        self.order = order;
    }

    pub fn is_empty(&self) -> bool {
        self.dyes.is_empty()
    }

    /// One line saying what is loaded.
    pub fn summary(&self) -> String {
        if self.dyes.is_empty() {
            return match &self.folder {
                Some(f) => format!("Dye library: empty (no dye files in {})", f.display()),
                None => "Dye library: none".into(),
            };
        }
        let spectra = self.dyes.iter().filter(|d| d.has_spectra()).count();
        format!(
            "Dye library: {} dyes ({} with spectra) from {}",
            self.dyes.len(),
            spectra,
            self.files.iter().map(|(f, n)| format!("{f} ({n})")).collect::<Vec<_>>().join(", ")
        )
    }

    /// The dye a name stands for: equal to its name or an alias (after [`squash`]); the most complete record wins.
    pub fn get(&self, name: &str) -> Option<&Dye> {
        let k = squash(name);
        if k.is_empty() {
            return None;
        }
        // the keys equal to `k`, in dye order as a scan of `keys` would meet them, so ties resolve as before (the
        // last of the most complete records)
        let lo = self.order.partition_point(|&o| self.keys[o as usize].0.as_str() < k.as_str());
        let hi = lo + self.order[lo..].partition_point(|&o| self.keys[o as usize].0 == k);
        self.order[lo..hi].iter().map(|&o| &self.dyes[self.keys[o as usize].1]).max_by_key(|d| richness(d))
    }

    /// The dye a channel name or marker label carries ("Comp-BV421-A", "CD3 BV421", "FJComp-PE-Cy7-A"): the label
    /// without its prefix and suffix, then each word, then the longest dye name (3+ characters) inside it.
    pub fn match_label(&self, label: &str) -> Option<&Dye> {
        let mut l = label.trim();
        for p in ["FJComp-", "Comp-", "Unmix-", "comp-"] {
            l = l.strip_prefix(p).unwrap_or(l);
        }
        for s in ["-A", "-H", "-W"] {
            l = l.strip_suffix(s).unwrap_or(l);
        }
        if let Some(d) = self.get(l) {
            return Some(d);
        }
        // words side by side, most words first: "PE Cy5 (Cells)" is PE-Cy5, not PE
        let words: Vec<&str> = l.split(|c: char| c.is_whitespace() || matches!(c, '_' | ':' | '/' | '(' | ')' | ',' | ';')).filter(|w| !w.is_empty()).collect();
        for n in (1..=words.len().min(5)).rev() {
            if let Some(d) = words.windows(n).find_map(|w| self.get(&w.concat())) {
                return Some(d);
            }
        }
        let k = squash(l);
        let mut best: Option<(&Dye, usize, u32)> = None;
        for (s, i) in &self.keys {
            if s.len() >= 3 && k.contains(s.as_str()) {
                let d = &self.dyes[*i];
                let cand = (d, s.len(), richness(d));
                if best.map_or(true, |b| (cand.1, cand.2) > (b.1, b.2)) {
                    best = Some(cand);
                }
            }
        }
        best.map(|b| b.0)
    }

    /// Dyes whose name or alias contains `query` (empty: all), with optional ranges; most complete records first,
    /// one record per name.
    pub fn search(&self, query: &str, ex: Option<(f64, f64)>, em: Option<(f64, f64)>, laser: Option<f64>) -> Vec<&Dye> {
        let q = squash(query);
        let inr = |v: Option<f64>, r: Option<(f64, f64)>| r.map_or(true, |(a, b)| v.map_or(false, |v| v >= a && v <= b));
        let mut out: Vec<&Dye> = self
            .dyes
            .iter()
            .filter(|d| q.is_empty() || squash(&d.name).contains(&q) || d.aliases.iter().any(|a| squash(a).contains(&q)))
            .filter(|d| inr(d.ex_max_nm, ex) && inr(d.em_max_nm, em))
            .filter(|d| laser.map_or(true, |l| d.laser_nm.map_or(false, |x| (x - l).abs() <= 10.0) || d.relative_excitation(l).map_or(false, |r| r >= 0.2)))
            .collect();
        out.sort_by(|a, b| {
            let exact = |d: &Dye| (squash(&d.name) == q) as u8;
            exact(b).cmp(&exact(a)).then(richness(b).cmp(&richness(a))).then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let mut seen = std::collections::HashSet::new();
        out.retain(|d| seen.insert(squash(&d.name)));
        out
    }
}

fn collect_json(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 2 {
                collect_json(&p, depth + 1, out);
            }
        } else if p.extension().and_then(|x| x.to_str()).map_or(false, |x| x.eq_ignore_ascii_case("json")) {
            out.push(p);
        }
    }
}

// ---- similarity on a generic five-laser instrument ----------------------------------------------------------

/// The lasers of the generic instrument signatures are predicted on.
pub const GENERIC_LASERS: [f64; 5] = [355.0, 405.0, 488.0, 561.0, 640.0];

/// A dye's predicted signature on the generic instrument: for each laser, the mean emission in each 10 nm bin from
/// 10 nm above the laser to 850 nm, times the excitation at that laser. Without an excitation curve the dye is
/// excited only by its own laser (or the generic laser nearest its excitation peak). `None` without emission.
pub fn generic_signature(d: &Dye) -> Option<Vec<f64>> {
    if d.emission.is_empty() {
        return None;
    }
    let own = d.laser_nm.or(d.ex_max_nm).map(|l| GENERIC_LASERS.iter().copied().min_by(|a, b| (a - l).abs().total_cmp(&(b - l).abs())).unwrap());
    let mut v = Vec::new();
    for &l in &GENERIC_LASERS {
        let ex = if d.excitation.is_empty() { (Some(l) == own) as u8 as f64 } else { d.excitation_at(l) };
        let mut lo = l + 10.0;
        while lo < 850.0 {
            let hi = (lo + 10.0).min(850.0);
            let em = (0..=4).map(|k| d.emission_at(lo + (hi - lo) * k as f64 / 4.0)).sum::<f64>() / 5.0;
            v.push(ex * em);
            lo = hi;
        }
    }
    let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    if n <= 0.0 {
        return None;
    }
    Some(v.into_iter().map(|x| x / n).collect())
}

/// Cosine similarity of two dyes' generic signatures (0 = separable, 1 = identical); `None` when either has no
/// emission curve.
pub fn similarity(a: &Dye, b: &Dye) -> Option<f64> {
    let (x, y) = (generic_signature(a)?, generic_signature(b)?);
    Some(x.iter().zip(&y).map(|(p, q)| p * q).sum::<f64>().clamp(0.0, 1.0))
}

/// The share of dye `a`'s signal, relative to its own peak on its own laser, that a detector centred at
/// `centre_nm` on `laser_nm` would collect: emission at the centre times excitation by that laser. `None` without
/// curves. Used to tell a physically possible spillover coefficient from an impossible one.
pub fn predicted_share(a: &Dye, centre_nm: f64, laser_nm: f64) -> Option<f64> {
    if a.emission.is_empty() {
        return None;
    }
    let ex = a.relative_excitation(laser_nm).or_else(|| a.laser_nm.map(|l| ((l - laser_nm).abs() <= 10.0) as u8 as f64))?;
    Some(a.emission_at(centre_nm) * ex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauss(centre: f64, sd: f64, lo: f64, hi: f64) -> Vec<(f64, f64)> {
        let mut v = Vec::new();
        let mut x = lo;
        while x <= hi {
            v.push((x, (-(x - centre).powi(2) / (2.0 * sd * sd)).exp()));
            x += 1.0;
        }
        v
    }

    fn dye(name: &str, ex: f64, em: f64, laser: f64) -> Dye {
        Dye {
            name: name.into(),
            aliases: vec![],
            ex_max_nm: Some(ex),
            em_max_nm: Some(em),
            laser_nm: Some(laser),
            filter: None,
            brightness: None,
            stain_index: None,
            tandem: None,
            excitation: gauss(ex, 25.0, 300.0, 850.0),
            emission: gauss(em, 20.0, 300.0, 850.0),
            excitation_is_absorption: false,
            source: "test".into(),
            note: None,
        }
    }

    /// The indexed lookup finds what a scan of every name and alias finds, ties included (the last of the most
    /// complete records), for names, aliases, other spellings and names it does not have.
    #[test]
    fn indexed_lookup_matches_a_scan_of_every_name() {
        let mut dyes = Vec::new();
        for (k, n) in ["FITC", "PE", "PE-Cy7", "APC", "BV421", "PE", "fitc", "Alexa Fluor 488"].iter().enumerate() {
            let mut d = dye(n, 400.0 + 20.0 * k as f64, 450.0 + 20.0 * k as f64, 405.0);
            d.brightness = (k % 2 == 0).then_some(3);
            if *n == "Alexa Fluor 488" {
                d.aliases = vec!["AF488".into(), "FITC".into()];
            }
            dyes.push(d);
        }
        let lib = DyeLibrary::from_dyes(dyes);
        let scan = |name: &str| {
            let k = squash(name);
            lib.keys.iter().filter(|(key, _)| !k.is_empty() && *key == k).map(|&(_, i)| &lib.dyes[i]).max_by_key(|d| richness(d)).map(|d| (d.name.clone(), d.ex_max_nm))
        };
        for q in ["FITC", "fitc", "F I T C", "PE", "pe-cy7", "PECy7", "AF488", "Alexa Fluor 488", "APC", "BV 421", "nothing", "", "-"] {
            assert_eq!(lib.get(q).map(|d| (d.name.clone(), d.ex_max_nm)), scan(q), "{q:?}");
        }
        assert!(lib.get("FITC").is_some() && lib.get("nothing").is_none());
    }

    #[test]
    fn interpolation_and_normalisation() {
        let c = normalise(vec![(500.0, 2.0), (400.0, -1.0), (450.0, 4.0), (f64::NAN, 1.0)]);
        assert_eq!(c, vec![(400.0, 0.0), (450.0, 1.0), (500.0, 0.5)]);
        assert_eq!(interp(&c, 425.0), 0.5);
        assert_eq!(interp(&c, 475.0), 0.75);
        assert_eq!(interp(&c, 399.0), 0.0);
        assert_eq!(interp(&c, 501.0), 0.0);
        assert!(normalise(vec![(1.0, 0.0), (2.0, -3.0)]).is_empty());
    }

    #[test]
    fn squash_reads_long_and_short_forms_as_one_name() {
        assert_eq!(squash("Alexa Fluor™ 488"), squash("AF488"));
        assert_eq!(squash("Brilliant Violet 421"), "bv421");
        assert_eq!(squash("BV786"), squash("BV785"));
        assert_eq!(squash("PE-Cy7"), "pecy7");
    }

    #[test]
    fn three_layouts_parse() {
        let simple = r#"[{"name":"MyDye","aliases":["MD1","27"],"ex_max_nm":490,"em_max_nm":520,"laser_nm":488,"brightness":3,
            "excitation":[[480,1],[490,2],[500,1]],"emission":[[510,1],[520,4],[530,-1]]}]"#;
        let d = &parse_file(simple, "s.json").unwrap()[0];
        assert_eq!(d.aliases, vec!["MD1".to_string()], "a numeric alias is dropped");
        assert_eq!(d.excitation, vec![(480.0, 0.5), (490.0, 1.0), (500.0, 0.5)]);
        assert_eq!(d.emission, vec![(510.0, 0.25), (520.0, 1.0), (530.0, 0.0)]);
        assert_eq!((d.brightness, d.laser_nm), (Some(3), Some(488.0)));

        let grid = r#"{"dyes":[{"name":"Alexa Fluor 488","full_name":"Alexa Fluor™ 488 (Ex-Max 490 nm/Em-Max 525 nm)","ex_max_nm":496,"em_max_nm":519,
            "optimal_laser_nm":488,"optimal_filter":"530/43","relative_brightness_1to5":2,"tandem":false,
            "spectra":{"wavelength_start_nm":300,"wavelength_step_nm":5,"excitation":[0,50,100],"emission":[10,20,0]}}],"source":"mine"}"#;
        let d = &parse_file(grid, "g.json").unwrap()[0];
        assert_eq!(d.excitation, vec![(300.0, 0.0), (305.0, 0.5), (310.0, 1.0)]);
        assert_eq!(d.emission, vec![(300.0, 0.5), (305.0, 1.0), (310.0, 0.0)]);
        assert_eq!((d.filter.as_deref(), d.brightness, d.tandem), (Some("530/43"), Some(2), Some(false)));
        assert_eq!(d.source, "g.json (mine)");
        assert_eq!(d.aliases.len(), 1);

        let measured = r#"[{"name":"Dye X","aliases":["DX"],"spectra":[
            {"solvent":"ethanol","absorption_spectrum":{"nm":[400,410],"value":[1,2]},"emission_spectrum":{"nm":[500,510],"value":[1,2]},"absorption_max_nm":[0],"emission_max_nm":[0]},
            {"solvent":"PBS","absorption_spectrum":{"nm":[420,430,440],"value":[1,3,1]},"emission_spectrum":{"nm":[520,530],"value":[3,1]},"absorption_max_nm":[999],"emission_max_nm":[0]},
            {"solvent":"water","absorption_spectrum":null,"emission_spectrum":{"nm":[1,2],"value":[1,1]}}]}]"#;
        let d = &parse_file(measured, "m.json").unwrap()[0];
        assert_eq!(d.note.as_deref(), Some("measured in PBS"), "both curves, aqueous");
        assert!(d.excitation_is_absorption);
        assert_eq!((d.ex_max_nm, d.em_max_nm), (Some(430.0), Some(520.0)), "peaks from the curves, not the listed 999 / 0");

        assert!(parse_file("{\"x\":1}", "bad.json").is_err());
        assert!(parse_file("not json", "bad.json").is_err());
    }

    #[test]
    fn labels_match_the_right_dye() {
        let mut pe = dye("PE", 565.0, 578.0, 561.0);
        pe.aliases = vec!["R-Phycoerythrin".into()];
        let lib = DyeLibrary::from_dyes(vec![pe, dye("PE-Cy7", 565.0, 778.0, 561.0), dye("PerCP-Cy5.5", 482.0, 695.0, 488.0), dye("BV421", 407.0, 421.0, 405.0), dye("APC-Cy7", 650.0, 785.0, 640.0)]);
        let m = |l: &str| lib.match_label(l).map(|d| d.name.clone());
        assert_eq!(m("FJComp-PE-Cy7-A").as_deref(), Some("PE-Cy7"));
        assert_eq!(m("Comp-PE-A").as_deref(), Some("PE"));
        assert_eq!(m("PerCP-Cy5.5-A").as_deref(), Some("PerCP-Cy5.5"));
        assert_eq!(m("CD3 BV421").as_deref(), Some("BV421"));
        assert_eq!(m("PE Cy7 (Cells)").as_deref(), Some("PE-Cy7"), "words side by side before one alone");
        assert_eq!(m("CD19 APC Cy7").as_deref(), Some("APC-Cy7"));
        assert_eq!(m("CD8 PE").as_deref(), Some("PE"), "a short name matches as a whole word");
        assert_eq!(m("Brilliant Violet 421-A").as_deref(), Some("BV421"));
        assert_eq!(m("FSC-A"), None);
        assert_eq!(m("PerCP-A"), None, "PE is never read inside PerCP");
        assert_eq!(lib.get("r-phycoerythrin").map(|d| d.name.as_str()), Some("PE"));
    }

    #[test]
    fn the_most_complete_record_wins() {
        let mut bare = dye("FITC", 495.0, 519.0, 488.0);
        bare.laser_nm = None;
        bare.excitation.clear();
        bare.source = "a.json".into();
        let full = dye("FITC", 495.0, 519.0, 488.0);
        let lib = DyeLibrary::from_dyes(vec![bare, full]);
        assert_eq!(lib.get("fitc").unwrap().source, "test");
        assert_eq!(lib.search("fitc", None, None, None).len(), 1, "one record per name");
    }

    #[test]
    fn similarity_sees_the_laser_not_only_the_peak() {
        // same emission peak, different lasers (the ALTRA-3 case): separable
        let pecy7 = dye("PE-Cy7", 565.0, 780.0, 561.0);
        let apccy7 = dye("APC-Cy7", 650.0, 785.0, 640.0);
        let fitc = dye("FITC", 495.0, 519.0, 488.0);
        let af488 = dye("AF488", 496.0, 520.0, 488.0);
        let s_same = similarity(&fitc, &af488).unwrap();
        let s_cross = similarity(&pecy7, &apccy7).unwrap();
        assert!(s_same > 0.98, "{s_same}");
        assert!(s_cross < s_same, "{s_cross} vs {s_same}");
        assert!(similarity(&fitc, &dye("APC", 650.0, 660.0, 640.0)).unwrap() < 0.05);
        // a dye without curves has no similarity
        let mut bare = fitc.clone();
        bare.emission.clear();
        assert_eq!(similarity(&bare, &fitc), None);
    }

    #[test]
    fn predicted_share_rules_out_anti_stokes_spill() {
        let apc = dye("APC", 650.0, 660.0, 640.0);
        // APC into a BV421 detector (421 nm on the violet laser): physically nothing
        assert!(predicted_share(&apc, 421.0, 405.0).unwrap() < 0.001);
        // into its own detector: everything
        assert!(predicted_share(&apc, 660.0, 640.0).unwrap() > 0.9);
        // FITC into the PE detector on the same laser: some
        let fitc = dye("FITC", 495.0, 519.0, 488.0);
        let s = predicted_share(&fitc, 578.0, 488.0).unwrap();
        assert!(s > 0.01 && s < 0.5, "{s}");
    }

    #[test]
    fn search_filters_by_range_and_laser() {
        let lib = DyeLibrary::from_dyes(vec![dye("BV421", 407.0, 421.0, 405.0), dye("FITC", 495.0, 519.0, 488.0), dye("BV510", 405.0, 510.0, 405.0)]);
        let names = |v: Vec<&Dye>| v.into_iter().map(|d| d.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(lib.search("", None, Some((500.0, 530.0)), None)), vec!["BV510", "FITC"]);
        assert_eq!(names(lib.search("", None, Some((500.0, 530.0)), Some(405.0))), vec!["BV510"]);
        assert_eq!(names(lib.search("bv", None, None, None)), vec!["BV421", "BV510"]);
    }

    /// A real library folder, when `STREAMFLOW_DYE_LIBRARY` names one (skipped otherwise): every common flow dye
    /// is found, and the cross-laser pair of ALTRA-3 is less similar than a true same-laser pair.
    #[test]
    fn real_library_when_present() {
        let Some(dir) = std::env::var_os("STREAMFLOW_DYE_LIBRARY") else { return };
        let t = std::time::Instant::now();
        let lib = DyeLibrary::load_dir(Path::new(&dir));
        eprintln!("{} in {:?}; problems {:?}", lib.summary(), t.elapsed(), lib.problems);
        assert!(lib.problems.is_empty());
        for n in ["FITC", "PE", "APC", "PE-Cy7", "APC-Cy7", "BV421", "BV510", "BUV395", "BUV496", "BUV563", "BUV661", "BUV805", "BV480", "BV750", "BV786", "PerCP-Cy5.5", "Alexa Fluor 647", "7-AAD", "DAPI"] {
            let d = lib.get(n).unwrap_or_else(|| panic!("{n} not in the library"));
            eprintln!("{n:>14} -> {} ex {:?} em {:?} laser {:?} bright {:?} spectra {} ({})", d.name, d.ex_max_nm, d.em_max_nm, d.laser_nm, d.brightness, d.has_spectra(), d.source);
        }
        let s = |a: &str, b: &str| similarity(lib.get(a).unwrap(), lib.get(b).unwrap()).unwrap();
        eprintln!("FITC~AF488 {:.3}  PE-Cy7~APC-Cy7 {:.3}  PE~PE-CF594 {:.3}  BV421~PacBlue {:.3}", s("FITC", "AF488"), s("PE-Cy7", "APC-Cy7"), s("PE", "PE-CF594"), s("BV421", "Pacific Blue"));
        for (a, b) in [("FITC", "AmCyan"), ("PE", "PE-CF594"), ("PE-CF594", "PE-Dazzle 594"), ("PE-Cy5", "APC"), ("PE-Cy5", "PerCP-Cy5.5"), ("PerCP-Cy5.5", "PE-Cy5.5"), ("APC", "Alexa Fluor 647"), ("BV605", "PE-CF594"), ("BV421", "BV510"), ("APC-Cy7", "APC-H7"), ("BUV395", "BV421"), ("PE", "FITC"), ("BV711", "PerCP-Cy5.5"), ("BB515", "FITC"), ("BV650", "APC")] {
            if let (Some(x), Some(y)) = (lib.get(a), lib.get(b)) {
                eprintln!("  {a} ~ {b}: {:?}", similarity(x, y).map(|v| (v * 1000.0).round() / 1000.0));
            } else {
                eprintln!("  {a} ~ {b}: missing");
            }
        }
        assert!(s("FITC", "AF488") > 0.95);
        assert!(s("PE-Cy7", "APC-Cy7") < s("FITC", "AF488"));
    }

    #[test]
    fn folder_load_reports_bad_files_and_counts() {
        let dir = std::env::temp_dir().join(format!("sf-dyelib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.json"), r#"[{"name":"A1","em_max_nm":500,"emission":[[490,1],[500,2]]}]"#).unwrap();
        std::fs::write(dir.join("sub").join("b.json"), r#"{"dyes":[{"name":"B1"},{"nope":1}]}"#).unwrap();
        std::fs::write(dir.join("c.json"), "oops").unwrap();
        std::fs::write(dir.join("readme.txt"), "x").unwrap();
        let lib = DyeLibrary::load_dir(&dir);
        assert_eq!(lib.dyes.len(), 2);
        assert_eq!(lib.files, vec![("a.json".to_string(), 1), ("sub/b.json".to_string(), 1)]);
        assert_eq!(lib.problems.len(), 1);
        assert!(lib.summary().contains("2 dyes (1 with spectra)"), "{}", lib.summary());
        let _ = std::fs::remove_dir_all(&dir);
        let empty = DyeLibrary::load_dir(&dir);
        assert!(empty.summary().contains("empty"));
    }
}
