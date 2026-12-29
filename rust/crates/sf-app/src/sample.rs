//! A loaded FCS sample, including FlowJo-style compensation: compensated detectors appear as extra
//! channels named `Comp-<detector>` appended after the file's own channels, so axes, gates and statistics
//! treat them like any other channel and nothing downstream needs a special case.

use crate::stats_table::{csv_field, csv_split_line};
use sf_core::compensation::{Compensation, Mode};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const COMP_PREFIX: &str = "Comp-";
pub const UNMIX_PREFIX: &str = "Unmix-";

/// Name prefixes of channels whose values were ALREADY compensated or unmixed by the software that wrote the file
/// (FlowJo exports `FJComp-`; StreamFLOW's own derived channels use `Comp-` / `Unmix-`). Compensating them again would
/// compensate twice (ALTRA-2).
pub const PRECOMPENSATED_PREFIXES: [&str; 3] = ["FJComp-", COMP_PREFIX, UNMIX_PREFIX];

/// The channel name says its values are already compensated or unmixed.
pub fn is_precompensated_name(c: &str) -> bool {
    PRECOMPENSATED_PREFIXES.iter().any(|p| c.len() > p.len() && c.as_bytes()[..p.len()].eq_ignore_ascii_case(p.as_bytes()))
}
/// Prefix of the two channels holding an event's position on a pooled map (t-SNE / UMAP).
pub const MAP_PREFIX: &str = "Map-";

/// The spillover matrix applied to a sample.
#[derive(Debug, Clone, PartialEq)]
pub struct CompInfo {
    pub detectors: Vec<String>,
    /// Row `i` is the spillover of detector `i` into every detector (row-major `n x n`).
    pub spill: Vec<f64>,
    /// Where it came from ("embedded $SPILLOVER", "edited", ...), for display.
    pub source: String,
}

impl CompInfo {
    pub fn identity(detectors: Vec<String>) -> CompInfo {
        let n = detectors.len();
        let mut spill = vec![0.0; n * n];
        for i in 0..n {
            spill[i * n + i] = 1.0;
        }
        CompInfo { detectors, spill, source: "identity".into() }
    }

    /// No spillover recorded: every coefficient within 1e-4 of the identity's. SpectroFlo writes 1e-6 off the diagonal
    /// of an unmixed file's matrix, which is an identity for every purpose (0.0001 %).
    pub fn is_identity(&self) -> bool {
        let n = self.detectors.len();
        (0..n * n).all(|q| (self.spill[q] - if q / n == q % n { 1.0 } else { 0.0 }).abs() <= 1e-4)
    }
}

/// Parse an FCS `$SPILLOVER` / `$SPILL` value: `n,name1,...,namen,v11,...,vnn` (row-major).
pub fn parse_spillover(text: &str) -> Result<(Vec<String>, Vec<f64>), String> {
    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
    let n: usize = parts.first().and_then(|p| p.parse().ok()).ok_or("spillover does not start with a channel count")?;
    // Checked: a declared count near usize::MAX would wrap `1 + n + n*n` to a small number that
    // matches the field count, and the slices below would then panic.
    let expected = n.checked_mul(n).and_then(|nn| nn.checked_add(n)).and_then(|v| v.checked_add(1));
    if n == 0 || expected != Some(parts.len()) {
        let want = expected.map_or_else(|| "an impossible number".to_string(), |e| e.to_string());
        return Err(format!("spillover declares {n} channels but has {} fields (expected {want})", parts.len()));
    }
    let names: Vec<String> = parts[1..=n].iter().map(|s| s.to_string()).collect();
    let vals: Vec<f64> = parts[n + 1..].iter().map(|v| v.parse::<f64>().map_err(|_| format!("bad spillover value '{v}'"))).collect::<Result<_, _>>()?;
    if vals.iter().any(|v| !v.is_finite()) {
        return Err("spillover contains a non-finite value".into());
    }
    Ok((names, vals))
}

/// A dye-by-detector unmixing (signature) matrix stored in a file.
#[derive(Debug, Clone, PartialEq)]
pub struct AcqMatrix {
    pub fluors: Vec<String>,
    pub detectors: Vec<String>,
    /// `f x d`, row `k` the signature of `fluors[k]`.
    pub m: Vec<f64>,
    /// The keyword it was read from.
    pub keyword: String,
}

/// Parse `f,dye1..dyef,d,det1..detd,v11..vfd` (row-major, one dye per row).
pub fn parse_signature_matrix(text: &str) -> Result<(Vec<String>, Vec<String>, Vec<f64>), String> {
    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
    let f: usize = parts.first().and_then(|p| p.parse().ok()).filter(|&f| f > 0 && f <= 1000).ok_or("the matrix does not start with a dye count")?;
    let d: usize = parts.get(f + 1).and_then(|p| p.parse().ok()).filter(|&d| d > 0 && d <= 1000).ok_or("no detector count after the dye names")?;
    if parts.len() != 2 + f + d + f * d {
        return Err(format!("{f} dyes x {d} detectors need {} fields, the keyword has {}", 2 + f + d + f * d, parts.len()));
    }
    let fluors: Vec<String> = parts[1..=f].iter().map(|s| s.to_string()).collect();
    let detectors: Vec<String> = parts[f + 2..f + 2 + d].iter().map(|s| s.to_string()).collect();
    let m: Vec<f64> = parts[f + 2 + d..].iter().map(|v| v.parse::<f64>().map_err(|_| format!("bad matrix value '{v}'"))).collect::<Result<_, _>>()?;
    if m.iter().any(|v| !v.is_finite()) {
        return Err("the matrix holds a value that is not a finite number".into());
    }
    Ok((fluors, detectors, m))
}

/// Which run of the file a sample name stands for, counted from 1.
fn dataset_of(path: &Path, name: &str) -> usize {
    let file = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
    name.strip_prefix(&file).and_then(|r| r.strip_prefix(" (dataset ")?.strip_suffix(')')?.parse().ok()).unwrap_or(1)
}

#[derive(Debug, Clone)]
pub struct LoadedSample {
    pub name: String,
    pub path: Option<PathBuf>,
    pub channels: Vec<String>,
    /// `$PnS` marker labels (may be empty strings).
    pub labels: Vec<String>,
    pub ranges: Vec<f64>,
    pub events: Vec<f32>,
    pub n_events: usize,
    /// FCS TEXT keywords (upper-cased keys).
    pub keywords: HashMap<String, String>,
    /// Number of channels that came from the file; anything after is a derived `Comp-` channel.
    pub n_base: usize,
    pub comp: Option<CompInfo>,
    /// How `comp` was applied (standard, or with negative values set to zero); `Standard` when not compensated.
    pub comp_mode: Mode,
    /// True while `Unmix-` channels from spectral unmixing are present.
    pub unmixed: bool,
    /// What those channels were worked out from, kept in the workspace file so they are there again on opening.
    pub unmix_recipe: Option<std::sync::Arc<sf_core::json::Json>>,
    /// Defects the FCS reader repaired to read the file, as "FCS-Rn: what" (plan E3); empty for a sound file.
    pub repairs: Vec<String>,
}

impl LoadedSample {
    /// A sample from a file: FCS, or a CSV / TSV table of events.
    pub fn from_fcs(path: &Path) -> Result<LoadedSample, String> {
        if crate::csv_events::is_table(path) {
            return crate::csv_events::read(path);
        }
        let f = sf_fcs::Fcs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(LoadedSample::of_dataset(path, 1, f))
    }

    /// The sample called `name` of a file: a run after the first is named "file.fcs (dataset 3)".
    pub fn from_fcs_named(path: &Path, name: &str) -> Result<LoadedSample, String> {
        let k = dataset_of(path, name);
        if k == 1 {
            return LoadedSample::from_fcs(path);
        }
        let (mut all, _) = LoadedSample::datasets(path)?;
        all.iter().position(|s| s.name == name).map(|i| all.swap_remove(i)).ok_or_else(|| format!("{}: it holds no dataset {k}", path.display()))
    }

    /// Every run a file holds, one sample each, and what to say about it. Beckman Coulter writes one run twice, as FCS2.0
    /// in 1024 steps and again as FCS3.0 in 1048576: two samples of the same cells would count them twice, so the finer
    /// copy is taken, with the marker names only the first one has.
    pub fn datasets(path: &Path) -> Result<(Vec<LoadedSample>, Vec<String>), String> {
        if crate::csv_events::is_table(path) {
            return Ok((vec![crate::csv_events::read(path)?], vec![]));
        }
        let of = |e: String| format!("{}: {e}", path.display());
        let bytes = std::fs::read(path).map_err(|e| of(e.to_string()))?;
        let (mut all, stopped) = sf_fcs::Fcs::parse_all(&bytes).map_err(|e| of(e.to_string()))?;
        drop(bytes);
        let mut notes = Vec::new();
        if let [a, b] = &mut all[..] {
            let steps = |f: &sf_fcs::Fcs| (0..f.params.len()).filter_map(|j| f.text.get(&format!("$P{}R", j + 1))?.trim().parse::<f64>().ok()).fold(0.0, f64::max);
            if a.version != b.version && a.n_events == b.n_events && steps(b) > steps(a) {
                // "FL1 INT LOG" and "FL1-A" are the same detector
                let detector = |n: &str| n.split([' ', '-']).next().unwrap_or("").to_string();
                for p in b.params.iter_mut().filter(|p| p.stain.trim().is_empty()) {
                    if let Some(q) = a.params.iter().find(|q| detector(&q.name) == detector(&p.name) && !q.stain.trim().is_empty() && q.stain.trim() != q.name.trim()) {
                        p.stain = q.stain.clone();
                    }
                }
                notes.push(format!("the file holds the same run twice, as {} and as {}: the finer {} copy was opened, with the marker names of the other", a.version, b.version, b.version));
                let fine = all.pop().into_iter().map(|f| LoadedSample::of_dataset(path, 2, f)).collect();
                return Ok((fine, notes));
            }
        }
        if all.len() > 1 {
            notes.push(format!("the file holds {} datasets: each was opened as a sample of its own", all.len()));
        }
        if let Some(e) = stopped {
            notes.push(format!("dataset {} of the file could not be read: {e}", all.len() + 1));
        }
        Ok((all.into_iter().enumerate().map(|(i, f)| LoadedSample::of_dataset(path, i + 1, f)).collect(), notes))
    }

    fn of_dataset(path: &Path, k: usize, f: sf_fcs::Fcs) -> LoadedSample {
        let n_base = f.params.len();
        let repairs = f.repairs.iter().map(|r| format!("{}: {}", r.code, r.message)).collect();
        let file = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        LoadedSample {
            name: if k == 1 { file } else { format!("{file} (dataset {k})") },
            path: Some(path.to_path_buf()),
            channels: f.params.iter().map(|p| p.name.clone()).collect(),
            labels: f.params.iter().map(|p| p.stain.clone()).collect(),
            ranges: f.params.iter().map(|p| p.range).collect(),
            n_events: f.n_events,
            events: f.events,
            keywords: f.text,
            n_base,
            comp: None,
            comp_mode: Mode::Standard,
            unmixed: false,
            unmix_recipe: None,
            repairs,
        }
    }

    /// A sample built from in-memory data (tests, synthetic data).
    pub fn synthetic(name: &str, channels: &[&str], ranges: Vec<f64>, events: Vec<f32>) -> LoadedSample {
        let n = channels.len();
        LoadedSample {
            name: name.into(),
            path: None,
            labels: vec![String::new(); n],
            channels: channels.iter().map(|s| s.to_string()).collect(),
            ranges,
            n_events: if n == 0 { 0 } else { events.len() / n },
            events,
            keywords: HashMap::new(),
            n_base: n,
            comp: None,
            comp_mode: Mode::Standard,
            unmixed: false,
            unmix_recipe: None,
            repairs: Vec::new(),
        }
    }

    pub fn channel_index(&self, name: &str) -> Option<usize> {
        self.channels.iter().position(|c| c == name)
    }

    pub fn range_of(&self, name: &str) -> f64 {
        self.channel_index(name).map_or(262_144.0, |i| self.ranges[i])
    }

    /// The value from which an event of channel `c` counts as piled at the top of the channel's range (saturated).
    /// Float data: `frac` of `$PnR`. Integer data: the top storable channel, `$PnR` − 1, and for a log-amplified
    /// channel (`$PnE` decades > 0, decoded to linear values on reading) that channel's DECODED value: a 4-decade
    /// 0..1023 channel reports a range of 10,000 but its top event decodes to ~9,910, which a fraction of the
    /// range never reaches.
    pub fn saturation_level(&self, c: usize, frac: f64) -> f64 {
        let float = self.ranges.get(c).map_or(f64::INFINITY, |r| r * frac);
        if c >= self.n_base {
            return float;
        }
        let kw = |k: String| self.keywords.get(&k).map(|v| v.trim().to_string());
        // only when the file's own parameter table describes this channel (same name at the same position)
        if kw("$DATATYPE".into()).map_or(true, |t| !t.eq_ignore_ascii_case("I")) || kw(format!("$P{}N", c + 1)).as_deref() != Some(self.channels[c].trim()) {
            return float;
        }
        let Some(r) = kw(format!("$P{}R", c + 1)).and_then(|v| v.parse::<f64>().ok()).filter(|r| r.is_finite() && *r > 0.0) else { return float };
        // the top channel, never above the fraction (a range of 1024 tops out at 1023)
        let x = (r - 1.0).min(frac * r).max(0.0);
        let level = match self.log_decoding(c) {
            Some((dec, log0, _)) => 10f64.powf(dec * x / r) * log0,
            None => x,
        };
        // the events are stored as f32: allow their rounding
        level / self.gain(c) * (1.0 - 1e-6)
    }

    /// The lowest and highest value the detector behind `name` can give: 0 to `$PnR`, or for a log-amplified channel
    /// the decoded value of its first and last step.
    pub fn ends_of(&self, name: &str) -> (f64, f64) {
        let Some(c) = self.channel_index(name) else { return (0.0, 262_144.0) };
        match self.log_decoding(c) {
            Some((dec, log0, r)) => (log0 / self.gain(c), 10f64.powf(dec * (r - 1.0) / r) * log0 / self.gain(c)),
            None => (0.0, self.ranges[c]),
        }
    }

    /// The amplifier gain (`$PnG`) the reader divided channel `c` by; 1 when it has none.
    pub fn gain(&self, c: usize) -> f64 {
        // only when the file's own parameter table describes this channel (same name at the same position)
        if c >= self.n_base || self.keywords.get(&format!("$P{}N", c + 1)).map(|v| v.trim()) != Some(self.channels[c].trim()) {
            return 1.0;
        }
        sf_fcs::linear_gain(&self.keywords, c)
    }

    /// `(decades, log0, $PnR)` when channel `c` is a log-amplified integer channel of the file (`$PnE` decades > 0 on
    /// integer data), which the reader decodes to linear values 10^(decades × x / `$PnR`) × log0 (log0 0 read as 1).
    pub fn log_decoding(&self, c: usize) -> Option<(f64, f64, f64)> {
        if c >= self.n_base {
            return None;
        }
        let kw = |k: String| self.keywords.get(&k).map(|v| v.trim().to_string());
        if !kw("$DATATYPE".into()).is_some_and(|t| t.eq_ignore_ascii_case("I")) || kw(format!("$P{}N", c + 1)).as_deref() != Some(self.channels[c].trim()) {
            return None;
        }
        let r = kw(format!("$P{}R", c + 1)).and_then(|v| v.parse::<f64>().ok()).filter(|r| r.is_finite() && *r > 0.0)?;
        let e = kw(format!("$P{}E", c + 1))?;
        let mut e = e.split(',').map(|v| v.trim().parse::<f64>().ok());
        match (e.next().flatten(), e.next().flatten()) {
            (Some(dec), Some(log0)) if dec > 0.0 && dec.is_finite() => Some((dec, if log0 > 0.0 { log0 } else { 1.0 }, r)),
            _ => None,
        }
    }

    /// The matrix embedded in the file, if any.
    pub fn embedded_spillover(&self) -> Option<Result<CompInfo, String>> {
        // keys differ between writers (`$SPILLOVER`, `$SPILL`, `SPILL`, ...); match on the bare name
        // a file with both: the FCS standard's $SPILLOVER, and always the same one
        let bare = |k: &str| k.trim().trim_start_matches('$').to_string();
        let v = self.keywords.iter().filter(|(k, _)| matches!(bare(k).as_str(), "SPILLOVER" | "SPILL")).min_by_key(|(k, _)| (bare(k) != "SPILLOVER", k.as_str())).map(|(_, v)| v)?;
        Some(parse_spillover(v).map(|(detectors, spill)| CompInfo { detectors, spill, source: "embedded $SPILLOVER".into() }))
    }

    /// The file's OWN channels holding already compensated or unmixed values (e.g. FlowJo's `FJComp-` export of an
    /// unmixed Aurora file); empty for raw data.
    pub fn precompensated(&self) -> Vec<String> {
        let fl = |c: &str| {
            let u = sf_core::paramclass::upper_name(c);
            !u.contains("FSC") && !u.contains("SSC") && !u.contains("TIME")
        };
        // a spectral cytometer's unmixed file names its channels by dye, with no prefix: all of them are unmixed
        let whole = self.unmixed_in_file();
        self.base_channels().iter().filter(|c| (whole || is_precompensated_name(c)) && fl(c)).cloned().collect()
    }

    /// The file was written already unmixed by a spectral cytometer: its embedded matrix is the identity (Cytek's
    /// SpectroFlo writes one over the unmixed dye channels) and $CYT names a spectral instrument. Compensating such a
    /// file with its identity matrix changes nothing, and its checks must be those for unmixed data.
    pub fn unmixed_in_file(&self) -> bool {
        let cyt = self.keywords.iter().find(|(k, _)| k.trim().trim_start_matches('$').eq_ignore_ascii_case("CYT")).map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_default();
        let spectral = ["aurora", "northern lights", "id7000", "sp6800", "discover s8", "facsdiscover"].iter().any(|k| cyt.contains(k));
        spectral && self.embedded_spillover().and_then(Result::ok).is_some_and(|m| m.is_identity())
    }

    /// The instrument (`$CYT`), empty when the file does not say.
    pub fn cytometer(&self) -> String {
        self.keywords.iter().find(|(k, _)| k.trim().trim_start_matches('$').eq_ignore_ascii_case("CYT")).map(|(_, v)| v.trim().to_string()).unwrap_or_default()
    }

    /// Every channel's kind (plan I5): scatter, time, unmixed by software or by the instrument, raw detector, plain
    /// fluorescence, imaging, derived. See `sf_core::paramclass`.
    pub fn param_classes(&self) -> Vec<sf_core::paramclass::ParamClass> {
        let cyt = self.cytometer();
        let whole = self.unmixed_in_file();
        self.channels.iter().enumerate().map(|(c, name)| sf_core::paramclass::classify(name, &cyt, whole && c < self.n_base)).collect()
    }

    /// The raw detectors are hidden from parameter lists by default: the file also has unmixed parameters.
    pub fn hides_raw_detectors(&self) -> bool {
        sf_core::paramclass::hide_raw_by_default(&self.param_classes())
    }

    /// The unmixing matrix the instrument recorded at acquisition, when the file carries one: dye signatures over the
    /// raw detectors, so the raw detectors can be unmixed again by OLS (plan I5). Read from a keyword whose name holds
    /// UNMIX, or SPECTR with MATRIX/SIGNATURE (any `$` prefix, any case), written `f,dye1..dyef,d,det1..detd,` then
    /// the `f x d` values row by row (one dye's signature per row). This layout is our reading of how such a matrix
    /// would be stored and must be confirmed with a real FACSDiscover S8 file: none was available when it was written.
    pub fn acquisition_matrix(&self) -> Option<Result<AcqMatrix, String>> {
        let (key, v) = self.keywords.iter().filter(|(k, _)| {
            let u = k.trim().trim_start_matches('$').to_ascii_uppercase();
            u.contains("UNMIX") || (u.contains("SPECTR") && (u.contains("MATRIX") || u.contains("SIGNATURE")))
        }).min_by(|a, b| a.0.cmp(b.0))?;
        Some(parse_signature_matrix(v).map(|(fluors, detectors, m)| AcqMatrix { fluors, detectors, m, keyword: key.clone() }).map_err(|e| format!("keyword {key}: {e}")))
    }

    /// Fluorescence detectors that are not already derived `Comp-` channels.
    pub fn base_channels(&self) -> &[String] {
        &self.channels[..self.n_base]
    }

    /// Remove derived columns (index >= `n_base`) whose name starts with `prefix`; the file's own columns and
    /// derived columns of other kinds are untouched.
    fn drop_derived(&mut self, prefix: &str) {
        let keep: Vec<usize> = (0..self.channels.len()).filter(|&c| c < self.n_base || !self.channels[c].starts_with(prefix)).collect();
        if keep.len() == self.channels.len() {
            return;
        }
        let d = self.channels.len();
        let mut out = Vec::with_capacity(self.n_events * keep.len());
        for row in self.events.chunks_exact(d) {
            out.extend(keep.iter().map(|&c| row[c]));
        }
        self.events = out;
        self.channels = keep.iter().map(|&c| self.channels[c].clone()).collect();
        self.labels = keep.iter().map(|&c| self.labels[c].clone()).collect();
        self.ranges = keep.iter().map(|&c| self.ranges[c]).collect();
    }

    /// Append derived channels; `cols[c][event]` holds channel `c`'s values.
    fn append_derived(&mut self, names: Vec<String>, labels: Vec<String>, ranges: Vec<f64>, cols: &[Vec<f32>]) {
        let (d_old, k) = (self.channels.len(), names.len());
        let mut out = Vec::with_capacity(self.n_events * (d_old + k));
        for (r, row) in self.events.chunks_exact(d_old).enumerate() {
            out.extend_from_slice(row);
            out.extend(cols.iter().map(|c| c[r]));
        }
        self.events = out;
        self.channels.extend(names);
        self.labels.extend(labels);
        self.ranges.extend(ranges);
    }

    /// Remove the compensated (`Comp-`) channels only.
    pub fn clear_compensation(&mut self) {
        self.drop_derived(COMP_PREFIX);
        self.comp = None;
        self.comp_mode = Mode::Standard;
    }

    /// Compensate with `info` and append the results as `Comp-<detector>` channels (replacing any earlier
    /// compensation). Every detector must exist in the file; the original columns are never modified, and a
    /// failure changes nothing.
    pub fn set_compensation(&mut self, info: &CompInfo, mode: Mode) -> Result<(), String> {
        let cols: Vec<usize> = info
            .detectors
            .iter()
            .map(|d| self.channels[..self.n_base].iter().position(|c| c == d).ok_or_else(|| format!("detector '{d}' of the matrix is not a channel of {}", self.name)))
            .collect::<Result<_, _>>()?;
        let comp = Compensation::new(info.detectors.clone(), info.spill.clone()).map_err(|e| e.to_string())?;
        let d = self.channels.len();
        // only the detectors are copied, not every channel of the file, and the copy goes before the new table is made
        let k = cols.len();
        let mut work: Vec<f32> = Vec::with_capacity(self.n_events * k);
        for row in self.events.chunks_exact(d) {
            work.extend(cols.iter().map(|&c| row[c]));
        }
        comp.apply(&mut work, k, &(0..k).collect::<Vec<_>>(), mode).map_err(|e| e.to_string())?;
        let data: Vec<Vec<f32>> = (0..k).map(|c| work.iter().skip(c).step_by(k).copied().collect()).collect();
        drop(work);
        let names: Vec<String> = info.detectors.iter().map(|det| format!("{COMP_PREFIX}{det}")).collect();
        let labels: Vec<String> = cols.iter().map(|&c| self.labels[c].clone()).collect();
        let ranges: Vec<f64> = cols.iter().map(|&c| self.ranges[c]).collect();
        self.clear_compensation();
        self.append_derived(names, labels, ranges, &data);
        self.comp = Some(info.clone());
        self.comp_mode = mode;
        Ok(())
    }

    /// Replace the unmixed (`Unmix-`) channels with these columns (`data[c][event]`).
    pub fn set_unmixed(&mut self, names: Vec<String>, data: Vec<Vec<f32>>, range: f64) -> Result<(), String> {
        if names.len() != data.len() || data.iter().any(|c| c.len() != self.n_events) {
            return Err("unmixed columns do not match the sample's event count".into());
        }
        let names: Vec<String> = names.into_iter().map(|n| format!("{UNMIX_PREFIX}{n}")).collect();
        self.drop_derived(UNMIX_PREFIX);
        let k = names.len();
        self.append_derived(names, vec![String::new(); k], vec![range; k], &data);
        self.unmixed = true;
        self.unmix_recipe = None;
        Ok(())
    }

    /// Attach the positions of this sample's events on a pooled map (t-SNE / UMAP) as the channels `Map-1` and
    /// `Map-2`, replacing an earlier map. Events that were not pooled carry NaN: they are on no plot of the map and
    /// inside no gate drawn on it.
    pub fn set_map(&mut self, x: Vec<f32>, y: Vec<f32>, range: f64) -> Result<(), String> {
        if x.len() != self.n_events || y.len() != self.n_events {
            return Err("map coordinates do not match the sample's event count".into());
        }
        self.drop_derived(MAP_PREFIX);
        self.append_derived(vec![format!("{MAP_PREFIX}1"), format!("{MAP_PREFIX}2")], vec![String::new(); 2], vec![range; 2], &[x, y]);
        Ok(())
    }

    pub fn clear_map(&mut self) {
        self.drop_derived(MAP_PREFIX);
    }

    /// Attach batch-normalised channels (names already carry the `Norm-` prefix), replacing earlier ones. They are
    /// computed from the channels as they were at that moment: re-run the normalisation after changing compensation.
    pub fn set_normalized(&mut self, names: Vec<String>, data: Vec<Vec<f32>>, ranges: Vec<f64>) -> Result<(), String> {
        if names.len() != data.len() || names.len() != ranges.len() || data.iter().any(|c| c.len() != self.n_events) {
            return Err("normalised columns do not match the sample's event count".into());
        }
        self.drop_derived(crate::batch_norm::NORM_PREFIX);
        let k = names.len();
        self.append_derived(names, vec![String::new(); k], ranges, &data);
        Ok(())
    }

    pub fn clear_normalized(&mut self) {
        self.drop_derived(crate::batch_norm::NORM_PREFIX);
    }

    /// Replace the image-feature channels (`Img-...`; `names` carry the prefix) with these columns (`cols[c][event]`).
    /// Each channel's range is its largest magnitude plus 5%.
    pub fn set_image_features(&mut self, names: Vec<String>, cols: Vec<Vec<f32>>) -> Result<(), String> {
        if names.len() != cols.len() || cols.iter().any(|c| c.len() != self.n_events) {
            return Err("image-feature columns do not match the sample's event count".into());
        }
        if let Some(n) = names.iter().find(|n| !n.starts_with(crate::imaging::IMG_PREFIX)) {
            return Err(format!("{n} is not an image-feature channel name"));
        }
        self.drop_derived(crate::imaging::IMG_PREFIX);
        let ranges = cols
            .iter()
            .map(|c| {
                let top = c.iter().filter(|v| v.is_finite()).fold(0f32, |m, v| m.max(v.abs())) as f64;
                if top > 0.0 {
                    top * 1.05
                } else {
                    1.0
                }
            })
            .collect();
        let k = names.len();
        self.append_derived(names, vec![String::new(); k], ranges, &cols);
        Ok(())
    }

    pub fn clear_image_features(&mut self) {
        self.drop_derived(crate::imaging::IMG_PREFIX);
    }

    /// Remove every formula channel (`Fx-`).
    pub fn clear_formulas(&mut self) {
        self.drop_derived(crate::formula::FX_PREFIX);
    }

    /// Append one formula channel (computed by the session, which removes the old ones first).
    pub fn push_formula(&mut self, name: String, label: String, data: Vec<f32>) -> Result<(), String> {
        if data.len() != self.n_events {
            return Err("the formula column does not match the sample's event count".into());
        }
        let top = data.iter().filter(|v| v.is_finite()).fold(0f32, |m, v| m.max(v.abs())) as f64;
        let range = if top > 0.0 { top * 1.05 } else { 1.0 };
        self.append_derived(vec![name], vec![label], vec![range], &[data]);
        Ok(())
    }

    pub fn has_map(&self) -> bool {
        self.channels.iter().any(|c| c.starts_with(MAP_PREFIX))
    }

    pub fn clear_unmixed(&mut self) {
        self.drop_derived(UNMIX_PREFIX);
        self.unmix_recipe = None;
        self.unmixed = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A non-ASCII character where a prefix would end (IFN-γ: γ is bytes 4-5, "Comp-" is 5 bytes) must not panic.
    #[test]
    fn precompensated_names_with_non_ascii_characters_do_not_panic() {
        for name in ["IFN-γ", "CD45ε", "γδ TCR", "Unmix", "FJCo€"] {
            assert!(!is_precompensated_name(name), "{name}");
        }
        assert!(is_precompensated_name("comp-IFN-γ") && is_precompensated_name("FJComp-PE-A") && is_precompensated_name("Unmix-γδ"));
        assert!(!is_precompensated_name("Comp-"), "the prefix alone is not a channel");
    }

    fn two_color() -> LoadedSample {
        // FITC and PE with 30% of FITC spilling into PE: PE_measured = PE_true + 0.3 * FITC_true
        let fitc = [1000.0f32, 0.0, 500.0];
        let pe = [300.0f32, 2000.0, 150.0];
        let events: Vec<f32> = (0..3).flat_map(|i| [fitc[i], pe[i], 7.0]).collect();
        LoadedSample::synthetic("s", &["FITC-A", "PE-A", "FSC-A"], vec![262144.0; 3], events)
    }

    fn matrix() -> CompInfo {
        CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, 0.3, 0.0, 1.0], source: "test".into() }
    }

    #[test]
    fn spillover_text_parses_and_bad_text_is_rejected() {
        let (n, v) = parse_spillover("2,FITC-A,PE-A,1,0.3,0,1").unwrap();
        assert_eq!((n, v), (vec!["FITC-A".to_string(), "PE-A".to_string()], vec![1.0, 0.3, 0.0, 1.0]));
        // 18446744073709551615 = usize::MAX: `1 + n + n*n` wraps to 1, the field count of the text
        // itself, so an unchecked length test passed and slicing panicked.
        for bad in ["", "x,a,b", "2,a,b,1,0,0", "2,a,b,1,0,0,1,9", "0", "1,a,nan", "18446744073709551615", "4294967296,a", "-1,a"] {
            assert!(parse_spillover(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn compensation_appends_comp_channels_with_the_correct_numbers_and_leaves_the_originals() {
        let mut s = two_color();
        let before = s.events.clone();
        s.set_compensation(&matrix(), Mode::Standard).unwrap();
        assert_eq!(s.channels, vec!["FITC-A", "PE-A", "FSC-A", "Comp-FITC-A", "Comp-PE-A"]);
        assert_eq!((s.ranges.len(), s.labels.len()), (5, 5));
        let d = 5;
        for (i, (fitc, pe)) in [(1000.0f32, 300.0f32), (0.0, 2000.0), (500.0, 150.0)].iter().enumerate() {
            let row = &s.events[i * d..(i + 1) * d];
            assert_eq!((row[0], row[1], row[2]), (*fitc, *pe, 7.0), "original columns untouched");
            // true values: FITC unchanged, PE = measured - 0.3 * FITC
            assert!((row[3] - fitc).abs() < 1e-3, "{} vs {fitc}", row[3]);
            assert!((row[4] - (pe - 0.3 * fitc)).abs() < 1e-3, "{} vs {}", row[4], pe - 0.3 * fitc);
        }
        // the first event was pure spillover: all of its PE signal is FITC
        assert!(s.events[4].abs() < 1e-3);
        // removing restores the original matrix exactly
        s.clear_compensation();
        assert_eq!(s.events, before);
        assert!(s.comp.is_none() && s.channels.len() == 3);
    }

    #[test]
    fn recompensating_replaces_rather_than_stacks_and_bad_matrices_change_nothing() {
        let mut s = two_color();
        s.set_compensation(&matrix(), Mode::Standard).unwrap();
        s.set_compensation(&CompInfo::identity(vec!["FITC-A".into(), "PE-A".into()]), Mode::Standard).unwrap();
        assert_eq!(s.channels.len(), 5, "no duplicate Comp- channels");
        assert!(s.events[4] - s.events[1] == 0.0, "identity leaves values unchanged");
        let snapshot = (s.channels.clone(), s.events.clone());
        let missing = CompInfo { detectors: vec!["FITC-A".into(), "BV421-A".into()], spill: vec![1.0, 0.0, 0.0, 1.0], source: "x".into() };
        assert!(s.set_compensation(&missing, Mode::Standard).unwrap_err().contains("BV421-A"));
        let singular = CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, 1.0, 1.0, 1.0], source: "x".into() };
        assert!(s.set_compensation(&singular, Mode::Standard).is_err());
        assert_eq!((s.channels, s.events), snapshot, "a failed compensation must leave the sample as it was");
        assert!(CompInfo::identity(vec!["a".into(), "b".into()]).is_identity() && !matrix().is_identity());
    }

    #[test]
    fn the_real_fixtures_carry_an_embedded_matrix() {
        let p = sf_fcs::test_assets().join("fcs/multi stain/AF700 alone.fcs");
        let p = p.as_path();
        if !p.exists() {
            eprintln!("SKIPPED: fixture missing");
            return;
        }
        let mut s = LoadedSample::from_fcs(p).unwrap();
        let info = s.embedded_spillover().expect("AF700 alone.fcs has $SPILLOVER").unwrap();
        assert_eq!(info.detectors.len(), 6);
        assert!(info.is_identity(), "this file ships an identity matrix");
        s.set_compensation(&info, Mode::Standard).unwrap();
        assert_eq!(s.channels.len(), s.n_base + 6);
        let k = s.channel_index("Comp-FITC-A").unwrap();
        let o = s.channel_index("FITC-A").unwrap();
        let d = s.channels.len();
        assert!(s.events.chunks(d).take(1000).all(|r| (r[k] - r[o]).abs() < 1e-3), "identity matrix changes nothing");
    }
}

/// Parse a spillover matrix from CSV/TSV text: a header row of detector names (an empty first cell is
/// allowed) then one row per detector, optionally starting with its name. Values may be fractions
/// (diagonal 1) or percentages (diagonal 100); the diagonal decides.
pub fn parse_matrix_csv(text: &str) -> Result<CompInfo, String> {
    let sep = if text.contains('\t') { '\t' } else { ',' };
    let rows: Vec<Vec<String>> = text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| csv_split_line(l, sep)).collect();
    if rows.len() < 2 {
        return Err("a matrix file needs a header row and at least one data row".into());
    }
    // (spreadsheets leave empty cells at the end of a line)
    let named = rows[0].iter().rposition(|c| !c.is_empty()).map_or(0, |k| k + 1);
    if let Some(k) = (1..named).find(|&k| rows[0][k].is_empty()) {
        return Err(format!("column {} of the header row has no detector name", k + 1));
    }
    let header: Vec<String> = rows[0].iter().filter(|c| !c.is_empty()).cloned().collect();
    let n = header.len();
    if n == 0 || rows.len() - 1 != n {
        return Err(format!("expected {n} data rows for {n} detectors, found {}", rows.len() - 1));
    }
    let mut vals = Vec::with_capacity(n * n);
    for (i, r) in rows[1..].iter().enumerate() {
        let cells: &[String] = if r.len() == n + 1 { &r[1..] } else { &r[..] };
        if cells.len() != n {
            return Err(format!("row {} has {} values, expected {n}", i + 1, cells.len()));
        }
        if r.len() == n + 1 && r[0] != header[i] {
            return Err(format!("row {} is labelled '{}' but the header says '{}'", i + 1, r[0], header[i]));
        }
        for c in cells {
            let v: f64 = c.trim_matches('"').trim_end_matches('%').parse().map_err(|_| format!("'{c}' is not a number"))?;
            if !v.is_finite() {
                return Err(format!("'{c}' is not finite"));
            }
            vals.push(v);
        }
    }
    let percent = (0..n).map(|i| vals[i * n + i]).all(|d| d > 50.0);
    if percent {
        vals.iter_mut().for_each(|v| *v /= 100.0);
    }
    if (0..n).any(|i| (vals[i * n + i] - 1.0).abs() > 1e-6) {
        return Err("the diagonal of a spillover matrix must be 1 (or 100%)".into());
    }
    Ok(CompInfo { detectors: header, spill: vals, source: "imported matrix".into() })
}

/// CSV with a header row and a name column, values as fractions.
pub fn matrix_to_csv(m: &CompInfo) -> String {
    let n = m.detectors.len();
    let names: Vec<String> = m.detectors.iter().map(|d| csv_field(d)).collect();
    let mut out = format!(",{}\n", names.join(","));
    for i in 0..n {
        out.push_str(&names[i]);
        for j in 0..n {
            out.push_str(&format!(",{}", m.spill[i * n + j]));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod csv_tests {
    use super::*;

    #[test]
    fn matrices_round_trip_through_csv_and_percent_files_are_normalised() {
        let m = CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into(), "APC-A".into()], spill: vec![1.0, 0.12, 0.0, 0.03, 1.0, 0.2, 0.0, 0.05, 1.0], source: "x".into() };
        let back = parse_matrix_csv(&matrix_to_csv(&m)).unwrap();
        assert_eq!((back.detectors.clone(), back.spill.clone()), (m.detectors.clone(), m.spill.clone()));
        let pct = "FITC-A\tPE-A\n100\t12\n3\t100\n";
        let p = parse_matrix_csv(pct).unwrap();
        assert_eq!(p.spill, vec![1.0, 0.12, 0.03, 1.0]);
        // quoted names and a % suffix are tolerated
        let q = parse_matrix_csv("\"A\",\"B\"\n100%,5%\n0%,100%\n").unwrap();
        assert_eq!(q.spill, vec![1.0, 0.05, 0.0, 1.0]);
    }

    #[test]
    fn detector_names_are_escaped_and_still_round_trip() {
        let m = CompInfo { detectors: vec!["=1+1".into(), "B,C".into()], spill: vec![1.0, 0.1, 0.0, 1.0], source: "x".into() };
        let csv = matrix_to_csv(&m);
        assert!(!csv.lines().any(|l| l.starts_with('=') || l.contains(",=")), "{csv}");
        let back = parse_matrix_csv(&csv).unwrap();
        assert_eq!((back.detectors, back.spill), (m.detectors, m.spill));
    }

    #[test]
    fn malformed_matrices_are_refused_with_a_reason() {
        for (bad, why) in [
            ("A,B\n1,0\n", "data rows"),
            ("A,B\n1,0\n0\n", "values"),
            ("A,B\nA,1,0\nC,0,1\n", "labelled"),
            ("A,B\n2,0\n0,1\n", "diagonal"),
            ("A,B\n1,x\n0,1\n", "not a number"),
            ("", "header"),
        ] {
            let e = parse_matrix_csv(bad).unwrap_err();
            assert!(e.contains(why), "{bad:?}: {e}");
        }
    }

    /// A 16- or 32-bit integer FCS file, with another right after it when `after` holds one.
    fn whole_numbers(version: &str, range: u32, chans: &[(&str, &str)], rows: &[u32], after: &[u8]) -> Vec<u8> {
        let wide = range > 65_536;
        let data: Vec<u8> = rows.iter().flat_map(|v| if wide { v.to_le_bytes().to_vec() } else { (*v as u16).to_le_bytes().to_vec() }).collect();
        let text = |next: usize| {
            let mut t = format!("/$BYTEORD/1,2,3,4/$DATATYPE/I/$MODE/L/$PAR/{}/$TOT/{}/$NEXTDATA/{next:08}/", chans.len(), rows.len() / chans.len());
            for (i, (n, s)) in chans.iter().enumerate() {
                t += &format!("$P{0}N/{n}/$P{0}S/{s}/$P{0}B/{1}/$P{0}R/{range}/$P{0}E/0,0/", i + 1, if wide { 32 } else { 16 });
            }
            t
        };
        let d0 = 58 + text(0).len();
        let end = d0 + data.len();
        let mut out = format!("{version}    {:8}{:8}{d0:8}{:8}{:8}{:8}{}", 58, d0 - 1, end - 1, 0, 0, text(if after.is_empty() { 0 } else { end })).into_bytes();
        out.extend(data);
        out.extend(after);
        out
    }

    #[test]
    fn a_file_with_several_datasets_opens_as_that_many_samples_and_a_workspace_finds_each_again() {
        let dir = std::env::temp_dir().join(format!("sf-datasets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ch = [("FSC", ""), ("FL1", "CD3")];
        let b = whole_numbers("FCS3.0", 1024, &ch, &[7, 8, 9, 10, 11, 12], &[]);
        let runs = dir.join("runs.fcs");
        std::fs::write(&runs, whole_numbers("FCS3.0", 1024, &ch, &[1, 2, 3, 4], &b)).unwrap();
        let mut s = crate::session::Session::new();
        assert_eq!(s.load_fcs(&runs).unwrap(), 0);
        let names: Vec<&str> = s.samples().iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["runs.fcs", "runs.fcs (dataset 2)"]);
        assert_eq!((s.sample(0).events.clone(), s.sample(1).n_events), (vec![1.0, 2.0, 3.0, 4.0], 3));
        assert!(s.log.iter().any(|l| l.contains("2 datasets")), "{:?}", s.log);
        assert!(s.load_fcs(&runs).is_err(), "nothing new in it");
        // a workspace that holds only the second opens only the second
        let mut one = crate::session::Session::new();
        one.load_any(&runs, "runs.fcs (dataset 2)").unwrap();
        assert_eq!((one.samples().len(), one.sample(0).events[0]), (1, 7.0));
        assert!(LoadedSample::from_fcs_named(&runs, "runs.fcs (dataset 3)").is_err());

        // one run written twice: the finer copy, named by the coarse one's markers
        let fine = whole_numbers("FCS3.0", 1_048_576, &[("FS-A", ""), ("FL1-A", ""), ("FL2-A", "")], &[5000, 70_000, 3, 6000, 80_000, 4], &[]);
        let lmd = dir.join("run.lmd");
        std::fs::write(&lmd, whole_numbers("FCS2.0", 1024, &[("FS INT LIN", "FS INT LIN"), ("FL1 INT LOG", "CD3-FITC")], &[5, 70, 6, 80], &fine)).unwrap();
        let (v, notes) = LoadedSample::datasets(&lmd).unwrap();
        assert_eq!((v.len(), v[0].name.as_str(), v[0].labels.join("|").as_str(), v[0].events[1]), (1, "run.lmd (dataset 2)", "|CD3-FITC|", 70_000.0));
        assert!(notes[0].contains("same run twice"), "{notes:?}");
        // what an earlier version opened is still there under its name
        assert_eq!(LoadedSample::from_fcs_named(&lmd, "run.lmd").unwrap().events[1], 70.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
