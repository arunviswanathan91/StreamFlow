//! FCS 2.0 / 3.0 / 3.1 reader (list mode only).
//!
//! Events are returned as stored, with one exception: the `Time` parameter is multiplied by `$TIMESTEP`, so
//! it is in seconds. FlowJo does this (in a real workspace its Time axis range equals stored Time x
//! `$TIMESTEP` for all 39 samples) and so does FlowKit; without it Time gates imported from FlowJo are off by
//! the factor 1 / `$TIMESTEP`, typically 100. Integer data are masked to the parameter's `$PnR` range (the next
//! power of two), as the specification requires.
//!
//! Log-amplified integer channels (`$PnE` = "decades,log0" with decades > 0, e.g. a FACSCalibur's 4-decade 0..1023
//! channels) are decoded to linear values, 10^(decades * x / $PnR) * log0 (log0 = 0 read as 1, as the FCS standard
//! says), the way FlowIO / FlowKit do; the parameter then reports the decoded range and `$PnE` 0,0, so a file
//! written back is not decoded twice (the original keyword stays in `text`). Float data are never decoded: FCS 3.1
//! requires `$PnE` 0,0 for them. `$PnG` gain is not applied: FlowKit divides by it, but BD files carry gain 0.01 on
//! Time only, and dividing would undo the `$TIMESTEP` seconds that FlowJo shows; every other channel of every file
//! seen (100 files) has gain 1. Errors carry a real message; nothing falls back silently.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::Path;

mod write;
pub use write::to_bytes as write_fcs;

#[derive(Debug)]
pub enum FcsError {
    Io(std::io::Error),
    Format(String),
}

impl fmt::Display for FcsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FcsError::Io(e) => write!(f, "I/O error: {e}"),
            FcsError::Format(m) => write!(f, "invalid FCS file: {m}"),
        }
    }
}

impl std::error::Error for FcsError {}

impl From<std::io::Error> for FcsError {
    fn from(e: std::io::Error) -> Self {
        FcsError::Io(e)
    }
}

fn bad<T>(m: impl Into<String>) -> Result<T, FcsError> {
    Err(FcsError::Format(m.into()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    /// `$PnN` short name (the channel name, e.g. `FITC-A`).
    pub name: String,
    /// `$PnS` stain / marker label; empty when absent.
    pub stain: String,
    /// `$PnR` range.
    pub range: f64,
    /// `$PnB` bits.
    pub bits: u32,
    /// `$PnE` as written (`"0,0"` = linear).
    pub exponent: String,
}

/// A defect the reader worked around (plan E3), with a stable code so a report or an agent can name it.
#[derive(Debug, Clone, PartialEq)]
pub struct Repair {
    /// `FCS-R1` .. `FCS-R6`; see [`Fcs::parse`].
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct Fcs {
    pub version: String,
    /// TEXT keywords, keys upper-cased (`$TOT`, `$P1N`, ...).
    pub text: HashMap<String, String>,
    pub params: Vec<Param>,
    pub n_events: usize,
    /// Row-major `n_events x params.len()`.
    pub events: Vec<f32>,
    /// What was repaired to read the file; empty for a file that follows the standard.
    pub repairs: Vec<Repair>,
    /// How far after this dataset's first byte the next one begins (`$NEXTDATA`), when the file holds another.
    pub next: Option<usize>,
}

impl Fcs {
    pub fn read(path: impl AsRef<Path>) -> Result<Fcs, FcsError> {
        Fcs::parse(&fs::read(path)?)
    }

    /// Every dataset of a file, in order. A later one that cannot be read ends the list with its reason: the ones
    /// before it stand.
    pub fn parse_all(b: &[u8]) -> Result<(Vec<Fcs>, Option<FcsError>), FcsError> {
        let mut all = vec![Fcs::parse(b)?];
        let mut at = 0;
        // each step goes forward by at least a HEADER, so the walk ends
        while let Some(next) = all[all.len() - 1].next {
            at += next;
            match Fcs::parse(&b[at..]) {
                Ok(f) => all.push(f),
                Err(e) => return Ok((all, Some(e))),
            }
        }
        Ok((all, None))
    }

    pub fn n_params(&self) -> usize {
        self.params.len()
    }

    pub fn channel_index(&self, name: &str) -> Option<usize> {
        self.params.iter().position(|p| p.name == name)
    }

    /// One channel as `f64`, or `None` for an unknown name.
    pub fn column(&self, name: &str) -> Option<Vec<f64>> {
        let c = self.channel_index(name)?;
        let p = self.params.len();
        Some((0..self.n_events).map(|r| self.events[r * p + c] as f64).collect())
    }

    /// Read an FCS 2.0/3.0/3.1 file. Defects common in real files are repaired rather than refused, each recorded
    /// in `repairs` with its code; anything else that does not add up is an error:
    ///
    /// - `FCS-R1` `$ENDDATA` (or the HEADER's end offset) lies past the end of the file, but every event is there.
    /// - `FCS-R2` the HEADER's DATA offsets are unusable and `$BEGINDATA`/`$ENDDATA` in TEXT are used instead.
    /// - `FCS-R3` the file ends inside the DATA segment (an interrupted write): the complete events are kept.
    /// - `FCS-R4` two parameters share a `$PnN` name: the later ones get `_2`, `_3`.
    /// - `FCS-R5` `$TOT` is missing or not a number: the event count is the DATA length over the bytes per event.
    /// - `FCS-R6` a `$PnR` is missing, 0 or not a number: an integer channel gets the range of its bits, any other 262144.
    ///
    /// - `FCS-R7` `$TOT` is smaller than what the DATA segment holds: `$TOT` events are read, all of them when it is 0.
    /// - `FCS-R8` HEADER and TEXT put the DATA segment in different places: the one whose length fits the events is
    ///   used, the HEADER's when both do.
    ///
    /// A `$TOT` larger than a DATA segment lying wholly inside the file is never repaired: nothing says which of the
    /// two is right. Only the first dataset of the file is read; `next` tells of another (see [`Fcs::parse_all`]).
    pub fn parse(b: &[u8]) -> Result<Fcs, FcsError> {
        let mut repairs: Vec<Repair> = Vec::new();
        if b.len() < 58 || &b[0..3] != b"FCS" {
            return bad("missing FCS header");
        }
        let version = String::from_utf8_lossy(&b[0..6]).trim().to_string();
        let field = |i: usize| -> usize {
            // 8-character, space-padded ASCII integers
            let s = String::from_utf8_lossy(&b[10 + i * 8..18 + i * 8]);
            s.trim().parse::<usize>().unwrap_or(0)
        };
        let (t0, t1, mut d0, mut d1) = (field(0), field(1), field(2), field(3));
        if t0 == 0 || t1 < t0 || t1 >= b.len() {
            return bad(format!("bad TEXT offsets {t0}..{t1} for a {}-byte file", b.len()));
        }

        let mut text = parse_text(&b[t0..=t1])?;
        // keywords that did not fit the primary TEXT segment; what the primary one says stands
        if let (Some(a), Some(z)) = (kw_usize(&text, "$BEGINSTEXT"), kw_usize(&text, "$ENDSTEXT")) {
            if a >= 58 && z > a && z < b.len() && (z < t0 || a > t1) && b[a] == b[t0] {
                for (k, v) in parse_text(&b[a..=z])? {
                    text.entry(k).or_insert(v);
                }
            }
        }
        let text = text;
        // Large files: the header offsets are 0 and the real ones live in TEXT.
        if d0 == 0 && d1 == 0 {
            d0 = kw_usize(&text, "$BEGINDATA").unwrap_or(0);
            d1 = kw_usize(&text, "$ENDDATA").unwrap_or(0);
        }

        let mode = text.get("$MODE").map(|s| s.trim().to_uppercase()).unwrap_or_else(|| "L".into());
        if mode != "L" {
            return bad(format!("unsupported $MODE '{mode}' (only list mode)"));
        }
        let n_params = kw_usize(&text, "$PAR").ok_or_else(|| FcsError::Format("missing $PAR".into()))?;
        if n_params == 0 {
            return bad("$PAR is 0: the file describes no channel".to_string());
        }
        let tot = kw_usize(&text, "$TOT");
        let dtype = text.get("$DATATYPE").map(|s| s.trim().to_uppercase()).unwrap_or_default();

        // $PAR and $TOT come from the file: check them against what the file can actually hold before
        // sizing anything by them. Every parameter has at least one TEXT keyword of its own.
        if n_params > text.len() {
            return bad(format!("$PAR is {n_params} but TEXT holds only {} keywords", text.len()));
        }
        let mut params: Vec<Param> = Vec::with_capacity(n_params);
        for i in 1..=n_params {
            let key = |s: &str| format!("$P{i}{s}");
            let bits = kw_usize(&text, &key("B")).unwrap_or(0) as u32;
            let range = match text.get(&key("R")).and_then(|s| s.trim().parse::<f64>().ok()) {
                // (0 or less is no range either: it is as good as missing)
                Some(r) if r > 0.0 || !r.is_finite() => r,
                given => {
                    // FCS-R6: an axis needs an end; integers can only fill their own bits
                    let kind = text.get(&key("DATATYPE")).map_or(dtype.clone(), |s| s.trim().to_uppercase());
                    let r = if kind == "I" && (1..=32).contains(&bits) { 2f64.powi(bits as i32) } else { 262_144.0 };
                    repairs.push(Repair { code: "FCS-R6", message: format!("$P{i}R is {}: {r} is used as the channel's range", text.get(&key("R")).map_or("missing".to_string(), |s| format!("'{}', {}", s.trim(), if given.is_some() { "no range" } else { "not a number" }))) });
                    r
                }
            };
            // "inf", "NaN" or 1e400 would become an infinite axis, mask and scale downstream
            if !range.is_finite() {
                return bad(format!("$P{i}R is '{}', not a finite range", text.get(&key("R")).map_or("", |s| s.trim())));
            }
            params.push(Param {
                name: text.get(&key("N")).cloned().unwrap_or_else(|| format!("P{i}")),
                stain: text.get(&key("S")).cloned().unwrap_or_default(),
                range,
                bits,
                exponent: text.get(&key("E")).cloned().unwrap_or_else(|| "0,0".into()),
            });
        }

        // 1,2,3,4 (or 1,2, or 1 to 8) is little-endian, the same backwards big-endian
        let big = match text.get("$BYTEORD").map(|s| s.split(',').map(|v| v.trim().parse::<usize>().unwrap_or(0)).collect::<Vec<_>>()) {
            None => false,
            Some(o) if o.iter().copied().eq(1..=o.len()) => false,
            Some(o) if o.iter().copied().eq((1..=o.len()).rev()) => true,
            Some(_) => return bad(format!("unsupported $BYTEORD '{}'", text["$BYTEORD"].trim())),
        };
        // FCS-R4: a name used twice would make every lookup by name find the first
        // (the new name is one no parameter of the file has and no earlier rename took: A, A, A_2 reads as A, A_3, A_2)
        {
            let originals: std::collections::HashSet<String> = params.iter().map(|p| p.name.clone()).collect();
            let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
            for p in params.iter_mut() {
                if used.insert(p.name.clone()) {
                    continue;
                }
                let new = (2..).map(|k| format!("{}_{k}", p.name)).find(|c| !used.contains(c) && !originals.contains(c)).expect("an unused name");
                repairs.push(Repair { code: "FCS-R4", message: format!("two parameters are named '{}': this one is read as '{new}'", p.name) });
                used.insert(new.clone());
                p.name = new;
            }
        }
        // FCS 3.2's $PnDATATYPE keyword: a parameter may store its values as I, F or D whatever $DATATYPE
        // says, so one file can hold integer detector channels beside a float Time or a double index
        let kinds: Vec<String> = (1..=n_params).map(|i| text.get(&format!("$P{i}DATATYPE")).map(|s| s.trim().to_uppercase()).unwrap_or_else(|| dtype.clone())).collect();
        let mixed = kinds.iter().any(|k| *k != dtype);
        let mixed_widths: Option<Vec<usize>> = mixed.then(|| kinds.iter().zip(&params).map(|(k, p)| match k.as_str() {
            "F" => 4,
            "D" => 8,
            "I" => (p.bits as usize).div_ceil(8),
            _ => 0,
        }).collect());
        if let Some(w) = &mixed_widths {
            if let Some(j) = kinds.iter().zip(w).position(|(k, &x)| !(1..=8).contains(&x) || !["I", "F", "D"].contains(&k.as_str())) {
                return bad(format!("$P{}DATATYPE '{}' with $P{}B {} is not a width that can be read", j + 1, kinds[j], j + 1, params[j].bits));
            }
        }
        // bytes per event, where the data type fixes it
        let row: Option<usize> = match (&mixed_widths, dtype.as_str()) {
            (Some(w), _) => Some(w.iter().sum()),
            (None, d) => match d {
            "F" => n_params.checked_mul(4),
            "D" => n_params.checked_mul(8),
            "I" => {
                let w: Vec<usize> = params.iter().map(|p| (p.bits as usize).div_ceil(8)).collect();
                w.iter().all(|x| (1..=8).contains(x)).then(|| w.iter().sum())
            }
            _ => None,
            },
        }
        .filter(|&r| r > 0);
        let flen = b.len();
        // (nothing starts inside the 58-byte HEADER)
        let inside = |a: usize, z: usize| a >= 58 && z >= a && z < flen;
        // FCS-R2: the HEADER's offsets point nowhere usable; TEXT's own pair does
        if !inside(d0, d1) && (d0, d1) != (0, 0) {
            if let (Some(a), Some(z)) = (kw_usize(&text, "$BEGINDATA"), kw_usize(&text, "$ENDDATA")) {
                if inside(a, z) {
                    repairs.push(Repair { code: "FCS-R2", message: format!("the HEADER's DATA offsets {d0}..{d1} do not fit the {flen}-byte file; $BEGINDATA/$ENDDATA {a}..{z} were used") });
                    (d0, d1) = (a, z);
                }
            }
        }
        // FCS-R8: two places for the DATA segment, both inside the file
        if let (Some(a), Some(z)) = (kw_usize(&text, "$BEGINDATA"), kw_usize(&text, "$ENDDATA")) {
            if a != d0 && inside(a, z) && inside(d0, d1) {
                let need = row.zip(tot).and_then(|(r, n)| r.checked_mul(n)).filter(|n| *n > 0);
                let of_text = need.is_some_and(|n| z - a + 1 == n && d1 - d0 + 1 != n);
                repairs.push(Repair { code: "FCS-R8", message: format!("the HEADER puts the DATA segment at {d0}..{d1} and $BEGINDATA/$ENDDATA at {a}..{z}: {} was used", if of_text { "the second" } else { "the first" }) });
                if of_text {
                    (d0, d1) = (a, z);
                }
            }
        }
        // FCS-R5: no $TOT, counted from the DATA segment
        let mut n_events = match tot {
            Some(n) => n,
            None => match row {
                Some(r) if inside(d0, d1) && (d1 - d0 + 1) % r == 0 => {
                    let n = (d1 - d0 + 1) / r;
                    repairs.push(Repair { code: "FCS-R5", message: format!("$TOT is {}: {n} events, from the DATA segment's {} bytes at {r} bytes per event", if text.contains_key("$TOT") { "not a number" } else { "missing" }, d1 - d0 + 1) });
                    n
                }
                _ => return bad("missing $TOT"),
            },
        };
        // FCS-R7: more events than $TOT says
        if let (Some(r), Some(n), true) = (row, tot, inside(d0, d1)) {
            let have = (d1 - d0 + 1) / r;
            if have > n {
                let whole = n == 0 && (d1 - d0 + 1) % r == 0;
                if whole {
                    n_events = have;
                }
                repairs.push(Repair { code: "FCS-R7", message: format!("$TOT says {n} events, the DATA segment holds {have}: {} were read", if whole { "all of them" } else { "the first ones, as many as $TOT says," }) });
            }
        }
        // FCS-R1 / FCS-R3: the DATA segment runs past the end of the file
        if n_events > 0 && n_params > 0 && d0 > 0 && d0 < flen && d1 >= flen {
            if let Some(r) = row {
                let have = flen - d0;
                match n_events.checked_mul(r) {
                    Some(need) if need <= have => {
                        repairs.push(Repair { code: "FCS-R1", message: format!("the DATA segment is said to end at byte {d1}, past the end of the {flen}-byte file; all {n_events} events are there") });
                        d1 = d0 + need - 1;
                    }
                    // (a $TOT too large to multiply is damage, not an interrupted write)
                    Some(_) if have >= r => {
                        let kept = have / r;
                        repairs.push(Repair { code: "FCS-R3", message: format!("the file ends inside the DATA segment (an interrupted write?): {kept} of the {n_events} events in $TOT are complete and were read") });
                        n_events = kept;
                        d1 = d0 + kept * r - 1;
                    }
                    _ => {}
                }
            }
        }

        // a file with no events has no DATA segment: its offsets (commonly 0, 0) point at nothing
        let empty = n_events == 0 || n_params == 0;
        if !empty && (d0 < 58 || d1 < d0 || d1 >= b.len()) {
            return bad(format!("bad DATA offsets {d0}..{d1} for a {}-byte file", b.len()));
        }
        let data: &[u8] = if empty { &[] } else { &b[d0..=d1] };
        // every value occupies at least one byte, so a count the segment cannot hold is a lie
        let total = match n_events.checked_mul(n_params) {
            Some(t) if t <= data.len() => t,
            _ => return bad(format!("DATA segment holds {} bytes, too few for $TOT {n_events} x $PAR {n_params}", data.len())),
        };
        let mut events = Vec::with_capacity(total);

        if let Some(w) = &mixed_widths {
            read_mixed(data, &params, &kinds, w, n_events, big, &mut events)?;
        } else {
        match dtype.as_str() {
            "F" => read_floats::<4>(data, total, big, &mut events, |a| f32::from_le_bytes(a))?,
            "D" => read_floats::<8>(data, total, big, &mut events, |a| f64::from_le_bytes(a) as f32)?,
            "I" => read_ints(data, &params, n_events, big, &mut events)?,
            other => return bad(format!("unsupported $DATATYPE '{other}'")),
        }
        }
        // Time in seconds: stored ticks x $TIMESTEP, for the parameter named "Time" (any case), as FlowKit finds it
        if let Some(step) = text.get("$TIMESTEP").and_then(|s| s.trim().parse::<f64>().ok()).filter(|s| s.is_finite() && *s > 0.0 && *s != 1.0) {
            if let Some(t) = params.iter().position(|p| p.name.trim().eq_ignore_ascii_case("time")) {
                let np = params.len();
                // multiplied in double precision, then stored: the same value FlowKit has, rounded once
                events.iter_mut().skip(t).step_by(np).for_each(|v| *v = (*v as f64 * step) as f32);
                params[t].range *= step; // the range is in the same unit as the values
                // some instruments write a range of 1 or so for Time in float files; the last event says how far it goes
                if kinds[t] != "I" {
                    let last = events.iter().skip(t).step_by(np).copied().filter(|v| v.is_finite()).fold(0.0f32, f32::max) as f64;
                    params[t].range = params[t].range.max(last);
                }
            }
        }
        // log-amplified integer channels back to linear values
        if kinds.iter().any(|k| k == "I") {
            let np = params.len();
            for (j, p) in params.iter_mut().enumerate() {
                // only integer channels are log-encoded; a float or double channel is already linear
                if kinds[j] != "I" {
                    continue;
                }
                let mut f = p.exponent.split(',').map(|v| v.trim().parse::<f64>().ok());
                if let (Some(Some(decades)), Some(Some(log0))) = (f.next(), f.next()) {
                    if decades > 0.0 && p.range > 0.0 && decades.is_finite() {
                        let log0 = if log0 > 0.0 { log0 } else { 1.0 };
                        // the decoded values are f32: a range they cannot hold is a broken file, not data
                        let decoded = 10f64.powf(decades) * log0;
                        if !decoded.is_finite() || !(decoded as f32).is_finite() {
                            return bad(format!("$P{}E '{}' decodes to a range too large to hold ({decoded:e})", j + 1, p.exponent.trim()));
                        }
                        let r = p.range;
                        events.iter_mut().skip(j).step_by(np).for_each(|v| *v = (10f64.powf(decades * *v as f64 / r) * log0).min(f32::MAX as f64) as f32);
                        p.range = 10f64.powf(decades) * log0;
                        p.exponent = "0,0".into();
                    }
                }
            }
        }
        // the amplifier gain: the FCS standard's scale value of a linear channel is the stored one / $PnG
        for j in 0..params.len() {
            let g = linear_gain(&text, j);
            let range = params[j].range / g;
            if g != 1.0 && range.is_finite() && (range as f32).is_finite() {
                let np = params.len();
                events.iter_mut().skip(j).step_by(np).for_each(|v| *v = (*v as f64 / g) as f32);
                params[j].range = range;
            }
        }
        // (a value that points at no further HEADER is no other dataset)
        let next = kw_usize(&text, "$NEXTDATA").filter(|&n| n >= 58 && n.checked_add(58).is_some_and(|z| z <= b.len()) && &b[n..n + 3] == b"FCS");
        Ok(Fcs { version, text, params, n_events, events, repairs, next })
    }
}

/// The gain the reader divides parameter `j` (from 0) by: its `$PnG`, 1 when there is none. Only a linear channel has one
/// (FCS 3.1: `$PnG` is not to be used with logarithmic amplification; Guava's "HLog" channels carry one and hold
/// logarithms). Time has none either: BD writes the time step there, and the values are already in seconds.
pub fn linear_gain(text: &HashMap<String, String>, j: usize) -> f64 {
    let kw = |s: &str| text.get(&format!("$P{}{s}", j + 1)).map_or("", |v| v.trim());
    let log = kw("E").split(',').next().and_then(|d| d.trim().parse::<f64>().ok()).is_some_and(|d| d > 0.0);
    if log || kw("N").eq_ignore_ascii_case("time") {
        return 1.0;
    }
    kw("G").parse().ok().filter(|g: &f64| g.is_finite() && *g > 0.0).unwrap_or(1.0)
}

/// Fixed-width floats; each N-byte chunk is put in little-endian order before `conv` decodes it.
fn read_floats<const N: usize>(
    data: &[u8],
    count: usize,
    big: bool,
    out: &mut Vec<f32>,
    conv: impl Fn([u8; N]) -> f32,
) -> Result<(), FcsError> {
    if data.len() < count * N {
        return bad(format!("DATA segment holds {} bytes, need {}", data.len(), count * N));
    }
    for c in data[..count * N].chunks_exact(N) {
        let mut a = [0u8; N];
        a.copy_from_slice(c);
        if big {
            a.reverse();
        }
        out.push(conv(a));
    }
    Ok(())
}

/// FCS 3.2 mixed data types: each parameter read by its own `$PnDATATYPE` (I with its `$PnB` width and `$PnR` mask,
/// F as float32, D as float64), all in the file's byte order.
fn read_mixed(data: &[u8], params: &[Param], kinds: &[String], widths: &[usize], n_events: usize, big: bool, out: &mut Vec<f32>) -> Result<(), FcsError> {
    let row: usize = widths.iter().sum();
    if data.len() < row * n_events {
        return bad(format!("DATA segment holds {} bytes, need {}", data.len(), row * n_events));
    }
    let masks: Vec<u64> = params.iter().map(|p| if p.range as u64 > 1 { (p.range as u64).checked_next_power_of_two().map_or(u64::MAX, |p2| p2 - 1) } else { u64::MAX }).collect();
    let packed = packed(params);
    let mut pos = 0;
    for _ in 0..n_events {
        for j in 0..params.len() {
            let w = widths[j];
            // the field as a little-endian byte array
            let mut le = [0u8; 8];
            for k in 0..w {
                le[k] = data[pos + if big { w - 1 - k } else { k }];
            }
            pos += w;
            out.push(match kinds[j].as_str() {
                "F" => f32::from_le_bytes([le[0], le[1], le[2], le[3]]),
                "D" => f64::from_le_bytes(le) as f32,
                _ => as_f32(u64::from_le_bytes(le) & masks[j], packed[j]),
            });
        }
    }
    Ok(())
}

/// A whole number as `f32`. A MoFlo Astrios packs the plate column and row into the top bits of its 32-bit "Sort
/// Classifier": rounded to the nearest, the bits below them can carry over into the column, so there it is rounded down.
fn as_f32(v: u64, packed: bool) -> f32 {
    let bits = 64 - v.leading_zeros();
    if packed && bits > 24 { (v >> (bits - 24) << (bits - 24)) as f32 } else { v as f32 }
}

/// Per parameter, whether it is such a packed plate position.
fn packed(params: &[Param]) -> Vec<bool> {
    params.iter().map(|p| p.name.to_ascii_lowercase().contains("classifier")).collect()
}

fn read_ints(data: &[u8], params: &[Param], n_events: usize, big: bool, out: &mut Vec<f32>) -> Result<(), FcsError> {
    let widths: Vec<usize> = params.iter().map(|p| (p.bits as usize).div_ceil(8)).collect();
    if widths.iter().any(|w| !(1..=8).contains(w)) {
        return bad("integer data needs $PnB of 1 to 64 bits for every parameter");
    }
    let row: usize = widths.iter().sum();
    if data.len() < row * n_events {
        return bad(format!("DATA segment holds {} bytes, need {}", data.len(), row * n_events));
    }
    // FCS 3.1 section 3.2.20 ($PnR): bits above the range are not data, and for a range that is not a
    // power of two the mask is the next power of two minus one (so $PnR 1000 keeps 10 bits)
    let masks: Vec<u64> = params
        .iter()
        .map(|p| {
            let r = p.range as u64;
            if r > 1 {
                r.checked_next_power_of_two().map_or(u64::MAX, |p2| p2 - 1)
            } else {
                u64::MAX
            }
        })
        .collect();
    let packed = packed(params);
    let mut pos = 0;
    for _ in 0..n_events {
        for ((w, m), p) in widths.iter().zip(&masks).zip(&packed) {
            let mut v: u64 = 0;
            for k in 0..*w {
                let byte = data[pos + if big { k } else { w - 1 - k }] as u64;
                v = (v << 8) | byte;
            }
            pos += w;
            out.push(as_f32(v & m, *p));
        }
    }
    Ok(())
}

fn kw_usize(text: &HashMap<String, String>, key: &str) -> Option<usize> {
    text.get(key).and_then(|s| s.trim().parse::<usize>().ok())
}

/// Where the real FCS files used by the tests live. They are not part of the repository: set the environment
/// variable `STREAMFLOW_TEST_ASSETS` to their folder (the one holding `fcs/` and `workspace files/`); without it
/// the old place, `test-assests/` beside `rust/`, is used. Tests that need a file skip when it is absent, so run
/// the suite with the variable set to exercise them.
pub fn test_assets() -> std::path::PathBuf {
    match std::env::var_os("STREAMFLOW_TEST_ASSETS") {
        Some(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../test-assests")),
    }
}

/// TEXT bytes as a string: UTF-8 (FCS 3.1) when valid, else ISO-8859-1, which is what older writers
/// used for characters such as the micro sign.
fn text_of(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

/// TEXT is `D key D value D key D value D`. A delimiter inside a value is written twice, and many instruments also write
/// two of them for a value that is empty, which the standard forbids. The two are told apart by where they stand, since a
/// key is never empty: right after a key it is an empty value, after the start of a value it belongs to the value
/// (Bras and van der Velden 2020, doi 10.1002/cyto.a.24187). A keyword without a value is left out.
fn parse_text(seg: &[u8]) -> Result<HashMap<String, String>, FcsError> {
    let Some((&delim, rest)) = seg.split_first() else {
        return bad("empty TEXT segment");
    };
    let pieces: Vec<&[u8]> = rest.split(|c| *c == delim).collect();
    let mut map = HashMap::new();
    let mut i = 0;
    while i + 1 < pieces.len() {
        let key = text_of(pieces[i]).trim().to_uppercase();
        if key.is_empty() {
            i += 1; // a doubled closing delimiter, or padding
            continue;
        }
        let mut value = pieces[i + 1].to_vec();
        i += 2;
        if value.is_empty() {
            continue;
        }
        while i + 1 < pieces.len() && pieces[i].is_empty() && !pieces[i..].iter().all(|p| p.iter().all(|c| c.is_ascii_whitespace())) {
            value.push(delim);
            value.extend(pieces[i + 1]);
            i += 2;
        }
        map.insert(key, text_of(&value));
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_plate_position_never_rounds_up_into_the_next_column() {
        let p = |n: &str| Param { name: n.into(), stain: String::new(), range: 4294967296.0, bits: 32, exponent: "0,0".into() };
        assert_eq!(packed(&[p("Sort Classifier"), p("FITC-A")]), [true, false]);
        for v in [1u64 << 26 | 5 << 20 | 0xFFFFF, 16 << 26 | 24 << 20 | 0xFFFFF, 12345] {
            let got = as_f32(v, true) as u64;
            assert_eq!(got >> 20, v >> 20);
            assert_eq!(as_f32(v, false), v as f32);
        }
        assert_eq!(as_f32(12345, true), 12345.0);
    }

    /// A minimal valid FCS 3.1 file in memory.
    fn make(dtype: &str, byteord: &str, bits: u32, range: u64, data: Vec<u8>, par: usize, tot: usize) -> Vec<u8> {
        make_declaring(dtype, byteord, bits, range, data, par, par, tot)
    }

    /// Like `make`, but `$PAR` says `par_declared` while only `par` parameters are described.
    #[allow(clippy::too_many_arguments)]
    fn make_declaring(dtype: &str, byteord: &str, bits: u32, range: u64, data: Vec<u8>, par: usize, par_declared: usize, tot: usize) -> Vec<u8> {
        let d = b'/';
        let mut t: Vec<u8> = vec![d];
        let mut kv = |k: &str, v: &str| {
            t.extend(k.as_bytes());
            t.push(d);
            t.extend(v.as_bytes());
            t.push(d);
        };
        kv("$BYTEORD", byteord);
        kv("$DATATYPE", dtype);
        kv("$MODE", "L");
        kv("$PAR", &par_declared.to_string());
        kv("$TOT", &tot.to_string());
        for p in 1..=par {
            kv(&format!("$P{p}N"), &format!("CH{p}"));
            kv(&format!("$P{p}S"), &format!("marker{p}"));
            kv(&format!("$P{p}B"), &bits.to_string());
            kv(&format!("$P{p}R"), &range.to_string());
            kv(&format!("$P{p}E"), "0,0");
        }
        let t0 = 256usize;
        let t1 = t0 + t.len() - 1;
        let d0 = t1 + 1;
        let d1 = d0 + data.len() - 1;
        let mut out = format!("FCS3.1    {t0:8}{t1:8}{d0:8}{d1:8}{:8}{:8}", 0, 0).into_bytes();
        out.resize(t0, b' ');
        out.extend(t);
        out.extend(data);
        out
    }

    /// `f` with one piece of its TEXT replaced; the segments after it move, so the HEADER is written again.
    fn retext(f: &[u8], from: &str, to: &str) -> Vec<u8> {
        let n = |a: usize| std::str::from_utf8(&f[a..a + 8]).unwrap().trim().parse::<usize>().unwrap();
        let (t0, t1, d0, d1) = (n(10), n(18), n(26), n(34));
        let text = String::from_utf8(f[t0..=t1].to_vec()).unwrap();
        assert_eq!(text.matches(from).count(), 1, "{from}");
        let text = text.replace(from, to);
        let a = t0 + text.len();
        let mut out = format!("FCS3.1    {t0:8}{:8}{a:8}{:8}{:8}{:8}", a - 1, a + d1 - d0, 0, 0).into_bytes();
        out.resize(t0, b' ');
        out.extend(text.bytes());
        out.extend(&f[d0..=d1]);
        out
    }

    fn shorts(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn an_empty_value_does_not_swallow_the_keyword_after_it() {
        let map = |s: &str| {
            let mut v: Vec<(String, String)> = parse_text(s.as_bytes()).unwrap().into_iter().collect();
            v.sort();
            v.into_iter().map(|(k, x)| format!("{k}={x}")).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(map("/A/1/$INST//$EXP/me/B/2/"), "$EXP=me A=1 B=2");
        assert_eq!(map("/A//B//C/3/"), "C=3", "several in a row");
        assert_eq!(map("/A/1//2/B/x////y/"), "A=1/2 B=x//y", "doubled inside a value it is still an escape");
        assert_eq!(map("/A/1/B/2//"), "A=1 B=2", "a doubled closing delimiter ends the segment");
        assert_eq!(map("/A/1/B/2/  "), "A=1 B=2", "padding is not a keyword");
        // in a file: an empty label costs neither its own channel's name nor the next one's
        let f = retext(&make("I", "1,2", 16, 1024, shorts(&[1, 2, 3, 4]), 2, 2), "/$P1S/marker1/", "/$P1S//");
        let f = Fcs::parse(&f).unwrap();
        assert_eq!((f.params[0].name.as_str(), f.params[0].stain.as_str(), f.params[1].name.as_str()), ("CH1", "", "CH2"));
        assert_eq!(f.events, vec![1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn integers_of_any_whole_byte_width_and_long_byte_orders_are_read() {
        // 24-bit big-endian, as Cytek writes them; the top bits above the range are masked off
        let f = Fcs::parse(&make("I", "3,2,1", 24, 262_144, vec![0, 1, 2, 0xFC, 0, 5], 1, 2)).unwrap();
        assert_eq!(f.events, vec![258.0, 5.0]);
        let v: Vec<u8> = [7u64, 70_000].iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_eq!(Fcs::parse(&make("I", "1,2,3,4,5,6,7,8", 64, 1 << 32, v, 1, 2)).unwrap().events, vec![7.0, 70_000.0]);
        let e = Fcs::parse(&make("I", "3,4,1,2", 32, 1024, vec![0; 4], 1, 1)).unwrap_err().to_string();
        assert!(e.contains("$BYTEORD"), "{e}");
    }

    #[test]
    fn a_linear_channel_is_divided_by_its_gain_and_no_other() {
        let base = make("I", "1,2", 16, 1024, shorts(&[640, 512, 5, 0]), 2, 2);
        let read = |to: &str| Fcs::parse(&retext(&base, "/$P2E/0,0/", to)).unwrap();
        let g = read("/$P2E/0,0/$P1G/5.0/$P2G/0.5/");
        assert_eq!(g.events, vec![128.0, 1024.0, 1.0, 0.0]);
        assert_eq!((g.params[0].range, g.params[1].range), (204.8, 2048.0));
        // a gain on a logarithmic channel is not used: 512 of 1024 over 4 decades is 100
        let l = read("/$P2E/4,1/$P2G/48/").column("CH2").unwrap();
        assert!((l[0] - 100.0).abs() < 1e-3, "{l:?}");
        // no gain at all: missing, 1, 0 or not a number
        for v in ["1", "0", "-2", "NaN", "x"] {
            assert_eq!(read(&format!("/$P2E/0,0/$P1G/{v}/")).events, vec![640.0, 512.0, 5.0, 0.0], "{v}");
        }
        let time = retext(&base, "/$P1N/CH1/", "/$P1N/Time/$P1G/0.01/");
        assert_eq!(Fcs::parse(&time).unwrap().column("Time").unwrap(), vec![640.0, 5.0]);
    }

    #[test]
    fn every_dataset_of_a_file_is_reached() {
        let one = retext(&make("I", "1,2", 16, 1024, shorts(&[1, 2]), 1, 2), "/$TOT/2/", "/$TOT/2/$NEXTDATA/00000400/");
        let mut two = one.clone();
        assert!(two.len() <= 400, "{}", two.len());
        two.resize(400, b' ');
        two.extend(make("I", "1,2", 16, 1024, shorts(&[7, 8, 9]), 1, 3));
        let first = Fcs::parse(&two).unwrap();
        assert_eq!((first.events.clone(), first.next), (vec![1.0, 2.0], Some(400)));
        let (all, e) = Fcs::parse_all(&two).unwrap();
        assert!(e.is_none());
        assert_eq!(all.iter().map(|f| f.n_events).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(all[1].events, vec![7.0, 8.0, 9.0]);
        // pointing at no dataset is not one; a broken one ends the list with its reason
        assert_eq!(Fcs::parse(&one).unwrap().next, None);
        two.truncate(480);
        let (all, e) = Fcs::parse_all(&two).unwrap();
        assert!(all.len() == 1 && e.is_some());
    }

    #[test]
    fn a_count_or_a_place_that_disagrees_is_said() {
        let codes = |f: &Fcs| f.repairs.iter().map(|r| r.code).collect::<Vec<_>>();
        let good = make("I", "1,2", 16, 1024, shorts(&[1, 2, 3, 4]), 1, 4);
        let few = Fcs::parse(&retext(&good, "/$TOT/4/", "/$TOT/3/")).unwrap();
        assert_eq!((few.events.clone(), codes(&few)), (vec![1.0, 2.0, 3.0], vec!["FCS-R7"]));
        let none = Fcs::parse(&retext(&good, "/$TOT/4/", "/$TOT/0/")).unwrap();
        assert_eq!((none.n_events, codes(&none)), (4, vec!["FCS-R7"]));
        // the HEADER is one byte long at each end, TEXT is right
        let mut f = retext(&good, "/$TOT/4/", "/$TOT/4/$BEGINDATA/AAAAAAAA/$ENDDATA/BBBBBBBB/");
        let d0: usize = std::str::from_utf8(&f[26..34]).unwrap().trim().parse().unwrap();
        for (tag, v) in [("AAAAAAAA", d0), ("BBBBBBBB", d0 + 7)] {
            let at = f.windows(8).position(|w| w == tag.as_bytes()).unwrap();
            f[at..at + 8].copy_from_slice(format!("{v:08}").as_bytes());
        }
        assert!(Fcs::parse(&f).unwrap().repairs.is_empty());
        f[26..34].copy_from_slice(format!("{:8}", d0 - 1).as_bytes());
        let g = Fcs::parse(&f).unwrap();
        assert_eq!((g.events.clone(), codes(&g)), (vec![1.0, 2.0, 3.0, 4.0], vec!["FCS-R8"]));
    }

    #[test]
    fn log_amplified_integer_channels_are_decoded_to_linear_values() {
        // 16-bit integers, $PnR 1024; channel 2 is 4-decade log ("4,1"): 0 -> 1, 512 -> 100, 1023 -> ~9910
        let vals: [u16; 6] = [7, 0, 8, 512, 9, 1023];
        let data: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        let plain = make("I", "1,2", 16, 1024, data, 2, 3);
        let (from, to) = (b"$P2E/0,0/".as_slice(), b"$P2E/4,1/".as_slice());
        let at = plain.windows(from.len()).position(|w| w == from).expect("the keyword is in TEXT");
        let mut logged = plain.clone();
        logged[at..at + to.len()].copy_from_slice(to);
        let f = Fcs::parse(&logged).unwrap();
        let c2 = f.column("CH2").unwrap();
        assert!((c2[0] - 1.0).abs() < 1e-6 && (c2[1] - 100.0).abs() < 1e-3 && (c2[2] - 10f64.powf(4.0 * 1023.0 / 1024.0)).abs() < 0.01, "{c2:?}");
        assert_eq!(f.column("CH1").unwrap(), vec![7.0, 8.0, 9.0], "a linear channel is untouched");
        assert_eq!((f.params[1].range, f.params[1].exponent.as_str()), (10_000.0, "0,0"), "the decoded range, and no second decoding");
        assert_eq!(f.text.get("$P2E").map(String::as_str), Some("4,1"), "the file's own keyword is kept");
        // float data are never decoded, whatever $PnE says
        let fv: [f32; 2] = [512.0, 3.0];
        let fdata: Vec<u8> = fv.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut ffile = make("F", "1,2,3,4", 32, 1024, fdata, 2, 1);
        let at = ffile.windows(from.len()).position(|w| w == from).unwrap();
        ffile[at..at + to.len()].copy_from_slice(to);
        assert_eq!(Fcs::parse(&ffile).unwrap().column("CH2").unwrap(), vec![3.0]);
    }

    #[test]
    fn the_time_parameter_is_in_seconds_and_nothing_else_is_scaled() {
        let vals: [f32; 6] = [10.0, 100.0, 20.0, 250.0, 30.0, 400.0];
        let data: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        let plain = make("F", "1,2,3,4", 32, 262144, data, 2, 3);
        // the same file with parameter 2 named "Time" and $TIMESTEP 2 (a same-length edit of the TEXT segment)
        let (from, to) = (b"$P2N/CH2/$P2S/marker2/".as_slice(), b"$P2N/Time/$TIMESTEP/2/".as_slice());
        assert_eq!(from.len(), to.len());
        let at = plain.windows(from.len()).position(|w| w == from).expect("the keywords are in TEXT");
        let mut timed = plain.clone();
        timed[at..at + to.len()].copy_from_slice(to);
        let f = Fcs::parse(&timed).unwrap();
        assert_eq!(f.column("Time").unwrap(), vec![200.0, 500.0, 800.0], "stored ticks x $TIMESTEP");
        assert_eq!(f.column("CH1").unwrap(), vec![10.0, 20.0, 30.0], "other parameters are untouched");
        // no $TIMESTEP, or no parameter called Time: values are as stored
        assert_eq!(Fcs::parse(&plain).unwrap().events, vals);
        // what the writer makes from those values reads back the same: it must not ask for a second scaling
        let again = Fcs::parse(&crate::write::to_bytes(&f.params, &f.events, &[("$TIMESTEP".to_string(), "2".to_string())]).unwrap()).unwrap();
        assert_eq!(again.column("Time").unwrap(), vec![200.0, 500.0, 800.0]);
        assert!(!again.text.contains_key("$TIMESTEP"));
    }

    /// An FCS 3.2 file whose parameters each have `(bits, $PnDATATYPE or None, $PnE)`.
    fn make_32(dtype: &str, byteord: &str, params: &[(u32, Option<&str>, &str)], data: Vec<u8>, tot: usize) -> Vec<u8> {
        let d = b'/';
        let mut t: Vec<u8> = vec![d];
        let mut kv = |k: &str, v: &str| {
            t.extend(k.as_bytes());
            t.push(d);
            t.extend(v.as_bytes());
            t.push(d);
        };
        kv("$BYTEORD", byteord);
        kv("$DATATYPE", dtype);
        kv("$MODE", "L");
        kv("$PAR", &params.len().to_string());
        kv("$TOT", &tot.to_string());
        for (i, (bits, kind, e)) in params.iter().enumerate() {
            let p = i + 1;
            kv(&format!("$P{p}N"), &format!("CH{p}"));
            kv(&format!("$P{p}B"), &bits.to_string());
            kv(&format!("$P{p}R"), "1024");
            kv(&format!("$P{p}E"), e);
            if let Some(k) = kind {
                kv(&format!("$P{p}DATATYPE"), k);
            }
        }
        let t0 = 256usize;
        let t1 = t0 + t.len() - 1;
        let (d0, d1) = (t1 + 1, t1 + data.len());
        let mut out = format!("FCS3.2    {t0:8}{t1:8}{d0:8}{d1:8}{:8}{:8}", 0, 0).into_bytes();
        out.resize(t0, b' ');
        out.extend(t);
        out.extend(data);
        out
    }

    #[test]
    fn fcs_3_2_mixed_data_types_read_each_parameter_by_its_own_type() {
        // CH1: 16-bit integer ($DATATYPE I), CH2: float ($P2DATATYPE F), CH3: double ($P3DATATYPE D), CH4: a 4-decade
        // log integer; two events, little endian
        let params = [(16, None, "0,0"), (32, Some("F"), "0,0"), (64, Some("d"), "0,0"), (16, None, "4,1")];
        let mut data = Vec::new();
        for (a, b, c, l) in [(7u16, 1.5f32, -2.25f64, 0u16), (1023, 1e6, 123456.75, 512)] {
            data.extend(a.to_le_bytes());
            data.extend(b.to_le_bytes());
            data.extend(c.to_le_bytes());
            data.extend(l.to_le_bytes());
        }
        let f = Fcs::parse(&make_32("I", "1,2,3,4", &params, data.clone(), 2)).unwrap();
        assert_eq!(f.column("CH1").unwrap(), vec![7.0, 1023.0]);
        assert_eq!(f.column("CH2").unwrap(), vec![1.5, 1e6]);
        assert_eq!(f.column("CH3").unwrap(), vec![-2.25, 123456.75]);
        let c4 = f.column("CH4").unwrap();
        assert!((c4[0] - 1.0).abs() < 1e-6 && (c4[1] - 100.0).abs() < 1e-3, "the integer log channel is decoded: {c4:?}");
        // the same values big endian
        let mut be = Vec::new();
        for (a, b, c, l) in [(7u16, 1.5f32, -2.25f64, 0u16), (1023, 1e6, 123456.75, 512)] {
            be.extend(a.to_be_bytes());
            be.extend(b.to_be_bytes());
            be.extend(c.to_be_bytes());
            be.extend(l.to_be_bytes());
        }
        let g = Fcs::parse(&make_32("I", "4,3,2,1", &params, be, 2)).unwrap();
        assert_eq!(g.events, f.events);
        // a float channel's $PnE is never decoded, and an unreadable type is refused, not guessed
        let flt = [(32, Some("F"), "4,1"), (16, Some("I"), "0,0")];
        let d2: Vec<u8> = 100.0f32.to_le_bytes().into_iter().chain(5u16.to_le_bytes()).collect();
        let h = Fcs::parse(&make_32("F", "1,2,3,4", &flt, d2.clone(), 1)).unwrap();
        assert_eq!(h.events, vec![100.0, 5.0]);
        let e = Fcs::parse(&make_32("F", "1,2,3,4", &[(32, Some("F"), "0,0"), (16, Some("A"), "0,0")], d2, 1)).unwrap_err();
        assert!(e.to_string().contains("$P2DATATYPE 'A'"), "{e}");
        // without $PnDATATYPE a file reads exactly as before
        assert_eq!(Fcs::parse(&make("F", "1,2,3,4", 32, 1024, 2.5f32.to_le_bytes().to_vec(), 1, 1)).unwrap().events, vec![2.5]);
    }

    #[test]
    fn reads_float32_little_endian() {
        let vals: [f32; 6] = [1.0, 2.5, -3.0, 4.0, 5.0, 6.25];
        let data: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        let f = Fcs::parse(&make("F", "1,2,3,4", 32, 262144, data, 2, 3)).unwrap();
        assert_eq!((f.n_events, f.n_params()), (3, 2));
        assert_eq!(f.events, vals);
        assert_eq!(f.params[1].name, "CH2");
        assert_eq!(f.params[1].stain, "marker2");
        assert_eq!(f.column("CH1").unwrap(), vec![1.0, -3.0, 5.0]);
        assert!(f.column("nope").is_none());
    }

    #[test]
    fn reads_float32_big_endian() {
        let vals: [f32; 2] = [7.5, -0.125];
        let data: Vec<u8> = vals.iter().flat_map(|v| v.to_be_bytes()).collect();
        let f = Fcs::parse(&make("F", "4,3,2,1", 32, 1024, data, 1, 2)).unwrap();
        assert_eq!(f.events, vals);
    }

    #[test]
    fn reads_float64() {
        let data: Vec<u8> = [1.5f64, 2.5].iter().flat_map(|v| v.to_le_bytes()).collect();
        let f = Fcs::parse(&make("D", "1,2,3,4", 64, 1024, data, 1, 2)).unwrap();
        assert_eq!(f.events, vec![1.5, 2.5]);
    }

    #[test]
    fn integer_data_is_masked_to_the_power_of_two_range() {
        // range 1024 -> 10 data bits; 0xFC05 & 0x3FF = 5
        let data: Vec<u8> = vec![0x05, 0xFC, 0x10, 0x00];
        let f = Fcs::parse(&make("I", "1,2", 16, 1024, data, 1, 2)).unwrap();
        assert_eq!(f.events, vec![5.0, 16.0]);
    }

    #[test]
    fn a_range_that_is_not_a_power_of_two_masks_to_the_next_power_and_latin1_text_is_kept() {
        // $PnR 1000 keeps 10 bits (FCS 3.1; FlowIO does the same): 27561 & 1023 = 937, 65013 & 1023 = 501,
        // 53431 & 1023 = 183
        let data: Vec<u8> = [27561u16, 65013, 53431].iter().flat_map(|v| v.to_le_bytes()).collect();
        let f = Fcs::parse(&make("I", "1,2", 16, 1000, data, 1, 3)).unwrap();
        assert_eq!(f.events, vec![937.0, 501.0, 183.0]);
        // a micro sign written as one ISO-8859-1 byte is not valid UTF-8; it must not become U+FFFD
        assert_eq!(text_of(&[0xB5, b'm']), "\u{b5}m");
        assert_eq!(text_of("\u{b5}m".as_bytes()), "\u{b5}m");
    }

    #[test]
    fn rejects_garbage_and_truncation_with_a_message() {
        assert!(matches!(Fcs::parse(b"nope"), Err(FcsError::Format(m)) if m.contains("header")));
        // a file cut inside its DATA segment keeps its complete events, and says so (FCS-R3)
        let mut f = make("F", "1,2,3,4", 32, 1024, vec![0u8; 8], 1, 2);
        f.truncate(f.len() - 4);
        let cut = Fcs::parse(&f).unwrap();
        assert_eq!((cut.n_events, cut.repairs.len(), cut.repairs[0].code), (1, 1, "FCS-R3"));
        f.truncate(f.len() - 2); // not one whole event left
        assert!(Fcs::parse(&f).is_err());
        let lying = make("F", "1,2,3,4", 32, 1024, vec![0u8; 4], 1, 5); // $TOT lies
        assert!(Fcs::parse(&lying).unwrap_err().to_string().contains("DATA"));
    }

    /// A float file with the given names, `$TOT` (None leaves it out), extra keywords and, with `text_offsets`,
    /// `$BEGINDATA`/`$ENDDATA` in TEXT; `header` replaces the HEADER's DATA offsets.
    fn make_with(names: &[&str], data: &[f32], tot: Option<usize>, text_offsets: bool, header: Option<(&str, &str)>) -> Vec<u8> {
        let mut t = String::from("/");
        let mut kv = |k: &str, v: &str| t.push_str(&format!("{k}/{v}/"));
        kv("$BYTEORD", "1,2,3,4");
        kv("$DATATYPE", "F");
        kv("$MODE", "L");
        kv("$PAR", &names.len().to_string());
        if let Some(n) = tot {
            kv("$TOT", &n.to_string());
        }
        for (i, n) in names.iter().enumerate() {
            kv(&format!("$P{}N", i + 1), n);
            kv(&format!("$P{}B", i + 1), "32");
            kv(&format!("$P{}R", i + 1), "1024");
        }
        if text_offsets {
            kv("$BEGINDATA", "@@@@@@@@@@");
            kv("$ENDDATA", "##########");
        }
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        let t0 = 256usize;
        let t1 = t0 + t.len() - 1;
        let (d0, d1) = (t1 + 1, t1 + bytes.len());
        let t = t.replace("@@@@@@@@@@", &format!("{d0:010}")).replace("##########", &format!("{d1:010}"));
        let (h0, h1) = header.map(|(a, z)| (a.to_string(), z.to_string())).unwrap_or((d0.to_string(), d1.to_string()));
        let mut out = format!("FCS3.1    {t0:8}{t1:8}{h0:>8}{h1:>8}{:8}{:8}", 0, 0).into_bytes();
        out.resize(t0, b' ');
        out.extend(t.bytes());
        out.extend(bytes);
        out
    }

    #[test]
    fn common_defects_are_repaired_with_a_code_and_the_data_read_exactly() {
        let data: Vec<f32> = (0..12).map(|i| i as f32).collect();
        let good = Fcs::parse(&make_with(&["A", "B", "C"], &data, Some(4), false, None)).unwrap();
        assert!(good.repairs.is_empty());
        let codes = |f: &Fcs| f.repairs.iter().map(|r| r.code).collect::<Vec<_>>();
        // R1: the end offset one past the end of the file, every event present
        let mut past = make_with(&["A", "B", "C"], &data, Some(4), false, None);
        let end = format!("{:8}", past.len()); // the HEADER's DATA end, bytes 34..42: one past the last byte
        past[34..42].copy_from_slice(end.as_bytes());
        let r1 = Fcs::parse(&past).unwrap();
        assert_eq!((codes(&r1), r1.events.clone()), (vec!["FCS-R1"], data.clone()));
        // R2: the HEADER's offsets are nonsense, TEXT's are right
        let r2 = Fcs::parse(&make_with(&["A", "B", "C"], &data, Some(4), true, Some(("99999990", "99999999")))).unwrap();
        assert_eq!((codes(&r2), r2.events.clone()), (vec!["FCS-R2"], data.clone()));
        // R4: a name used twice
        let r4 = Fcs::parse(&make_with(&["A", "B", "A"], &data, Some(4), false, None)).unwrap();
        assert_eq!(codes(&r4), vec!["FCS-R4"]);
        assert_eq!(r4.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["A", "B", "A_2"]);
        // the new name never takes one the file already uses: A, A, A_2 reads as A, A_3, A_2 (all different)
        let data4: Vec<f32> = (0..16).map(|i| i as f32).collect();
        let taken = Fcs::parse(&make_with(&["A", "A", "A_2", "A"], &data4, Some(4), false, None)).unwrap();
        let names: Vec<&str> = taken.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["A", "A_3", "A_2", "A_4"]);
        assert_eq!(codes(&taken), vec!["FCS-R4", "FCS-R4"]);
        // R5: no $TOT
        let r5 = Fcs::parse(&make_with(&["A", "B", "C"], &data, None, false, None)).unwrap();
        assert_eq!((codes(&r5), r5.n_events, r5.events.clone()), (vec!["FCS-R5"], 4, data.clone()));
        // no $TOT and a DATA length that is not whole events: refused
        assert!(Fcs::parse(&make_with(&["A", "B", "C"], &data[..11], None, false, None)).is_err());
        // a $TOT contradicting a DATA segment inside the file: still refused
        assert!(Fcs::parse(&make_with(&["A", "B", "C"], &data, Some(5), false, None)).is_err());
    }

    #[test]
    fn absurd_counts_are_an_error_not_a_crash() {
        let huge_tot = make("F", "1,2,3,4", 32, 1024, vec![0u8; 8], 1, usize::MAX / 2);
        assert!(Fcs::parse(&huge_tot).unwrap_err().to_string().contains("DATA"));
        let overflow = make("F", "1,2,3,4", 32, 1024, vec![0u8; 8], 2, usize::MAX);
        assert!(Fcs::parse(&overflow).unwrap_err().to_string().contains("DATA"));
        let huge_par = make_declaring("I", "1,2", 16, 1024, vec![0u8; 8], 1, usize::MAX / 4, 0);
        assert!(Fcs::parse(&huge_par).unwrap_err().to_string().contains("$PAR"));
    }

    /// Replace TEXT keywords in place; the replacements together must keep TEXT's length.
    fn swap(file: &[u8], pairs: &[(&str, &str)]) -> Vec<u8> {
        let mut out = file.to_vec();
        for (from, to) in pairs {
            let at = out.windows(from.len()).position(|w| w == from.as_bytes()).expect("keyword present");
            out.splice(at..at + from.len(), to.bytes());
        }
        assert_eq!(out.len(), file.len());
        out
    }

    #[test]
    fn a_missing_range_is_filled_and_said_and_a_file_without_channels_is_refused() {
        let ints = make("I", "1,2,3,4", 16, 1024, vec![0u8; 4], 2, 1);
        let f = Fcs::parse(&swap(&ints, &[("$P1R/1024/", "$P1R/what/")])).unwrap();
        assert_eq!(f.params[0].range, 65_536.0);
        assert!(f.repairs.iter().any(|r| r.code == "FCS-R6" && r.message.contains("'what'")), "{:?}", f.repairs);
        let floats = make("F", "1,2,3,4", 32, 1024, vec![0u8; 8], 2, 1);
        assert_eq!(Fcs::parse(&swap(&floats, &[("$P2R/1024/", "$P2Q/1024/")])).unwrap().params[1].range, 262_144.0);
        let e = Fcs::parse(&swap(&floats, &[("$PAR/2/", "$PAR/0/")])).unwrap_err().to_string();
        assert!(e.contains("describes no channel"), "{e}");
    }

    #[test]
    fn a_range_that_is_not_finite_is_refused() {
        let ok = make("F", "1,2,3,4", 32, 1024, vec![0u8; 8], 2, 1);
        assert!(Fcs::parse(&ok).is_ok());
        for bad_range in ["inf ", "NaN ", "-inf"] {
            let f = swap(&ok, &[("$P1R/1024/", &format!("$P1R/{bad_range}/"))]);
            let e = Fcs::parse(&f).unwrap_err().to_string();
            assert!(e.contains("$P1R") && e.contains("finite"), "{bad_range}: {e}");
        }
        let f = swap(&ok, &[("$P2S/marker2/", "$P2S/marker/"), ("$P2R/1024/", "$P2R/1e400/")]);
        assert!(Fcs::parse(&f).unwrap_err().to_string().contains("$P2R"));
        // a log decoding whose range overflows the f32 values
        let ints = make("I", "1,2", 16, 1024, vec![0u8; 4], 2, 1);
        let f = swap(&ints, &[("$P2S/marker2/", "$P2S/marker/"), ("$P2E/0,0/", "$P2E/39,1/")]);
        let e = Fcs::parse(&f).unwrap_err().to_string();
        assert!(e.contains("$P2E") && e.contains("too large"), "{e}");
    }

    #[test]
    fn doubled_delimiter_is_a_literal() {
        let m = parse_text(b"/$A/x//y/$B/z/").unwrap();
        assert_eq!(m["$A"], "x/y");
        assert_eq!(m["$B"], "z");
    }

    /// Damaged files never crash the reader (plan E3): thousands of seeded mutations of valid files (bytes flipped,
    /// cut short, inserted or deleted, offsets and counts in the TEXT rewritten to large, negative or garbled numbers)
    /// each give either an error or a file whose matrix is exactly events x parameters.
    #[test]
    fn damaged_files_give_an_error_or_a_consistent_file_never_a_panic() {
        let mut seeds: Vec<Vec<u8>> = Vec::new();
        let params: Vec<Param> = ["FSC-A", "SSC-A", "FITC-A"].iter().map(|n| Param { name: n.to_string(), stain: String::new(), range: 262144.0, bits: 32, exponent: "0,0".into() }).collect();
        let ev: Vec<f32> = (0..300).map(|i| i as f32 * 1.5).collect();
        seeds.push(crate::write::to_bytes(&params, &ev, &[("$CYT".into(), "test".into())]).unwrap());
        let ints: Vec<u8> = (0..200u16).flat_map(|v| v.to_le_bytes()).collect();
        seeds.push(make("I", "1,2", 16, 1024, ints, 2, 100));
        // xorshift64*, seeded: the same mutants every run
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545_F491_4F6C_DD1D)
        };
        let keys = ["$BEGINDATA", "$ENDDATA", "$TOT", "$PAR", "$P1B", "$P2B", "$BYTEORD", "$DATATYPE", "$P1R", "$P1E", "$NEXTDATA"];
        let values = ["0", "-5", "99999999999999999999", "18446744073709551615", "4294967295", "x", "", "1.5e300", "3,2,1", "64", "0,0", "4,4", "D"];
        let mut ok = 0;
        for k in 0..20000 {
            let mut m = seeds[k % seeds.len()].clone();
            match next() % 6 {
                0 => {
                    for _ in 0..(1 + next() % 8) {
                        let i = (next() as usize) % m.len();
                        m[i] = next() as u8;
                    }
                }
                1 => m.truncate((next() as usize) % m.len()),
                2 => {
                    let i = (next() as usize) % m.len();
                    m.insert(i, next() as u8);
                }
                3 => {
                    let i = (next() as usize) % m.len();
                    m.remove(i);
                }
                4 => {
                    // rewrite one keyword's value in the TEXT segment
                    let key = keys[(next() as usize) % keys.len()];
                    let val = values[(next() as usize) % values.len()];
                    if let Some(at) = m.windows(key.len()).position(|w| w == key.as_bytes()) {
                        let d = m[at - 1];
                        let vs = at + key.len() + 1;
                        if let Some(len) = m[vs..].iter().position(|&b| b == d) {
                            m.splice(vs..vs + len, val.bytes());
                        }
                    }
                }
                _ => {
                    // the HEADER's offsets
                    let i = 10 + (next() as usize) % 48;
                    if i < m.len() {
                        m[i] = b"0123456789 -x"[(next() as usize) % 13];
                    }
                }
            }
            let r = std::panic::catch_unwind(|| Fcs::parse(&m));
            let r = r.unwrap_or_else(|_| panic!("mutant {k} made the reader panic"));
            if let Ok(f) = r {
                assert_eq!(f.events.len(), f.n_events * f.params.len(), "mutant {k}: matrix shape");
                ok += 1;
            }
        }
        // most mutations hit the DATA segment (values change, the file still reads), so some files must still read
        assert!(ok > 500, "{ok} mutants read");
    }

    /// Plan E3 fuzz test: thousands of seeded mutations of valid files (bytes changed in HEADER and TEXT, numbers
    /// made huge, negative or zero, delimiters doubled, files cut anywhere) never panic and never hand back an
    /// inconsistent result: the reader answers Ok with events = n_events x parameters, or Err.
    #[test]
    fn mutated_and_cut_files_never_panic_or_read_inconsistently() {
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let fdata: Vec<f32> = (0..60).map(|i| i as f32 * 1.5).collect();
        let idata: Vec<u8> = (0..60u16).flat_map(|v| v.to_le_bytes()).collect();
        let mut bases = vec![
            make_with(&["FSC-A", "SSC-A", "FL1-A"], &fdata, Some(20), true, None),
            make("I", "1,2", 16, 1024, idata, 2, 30),
            make("F", "1,2,3,4", 32, 262144, fdata.iter().flat_map(|v| v.to_le_bytes()).collect(), 3, 20),
        ];
        if let Ok(dir) = std::env::var("STREAMFLOW_TEST_ASSETS") {
            if let Ok(b) = std::fs::read(std::path::Path::new(&dir).join("fcs/multi stain/AF700 alone.fcs")) {
                bases.push(b);
            }
        }
        let huge = [&b"99999999999999999999"[..], b"-1", b"0", b"18446744073709551615", b"4294967296", b"NaN", b""];
        let mut checked = 0;
        for base in &bases {
            let text_end = base.len().min(4096);
            for _ in 0..1500 {
                let mut b = base.clone();
                match next() % 5 {
                    0 => {
                        // change 1-4 bytes in HEADER / TEXT
                        for _ in 0..1 + next() % 4 {
                            let at = (next() as usize) % text_end;
                            b[at] = match next() % 4 {
                                0 => b'0' + (next() % 10) as u8,
                                1 => b'/',
                                2 => b' ',
                                _ => (next() % 256) as u8,
                            };
                        }
                    }
                    1 => {
                        // a number in the TEXT replaced by a hostile one
                        let digits: Vec<usize> = (0..text_end).filter(|&i| b[i].is_ascii_digit() && (i == 0 || !b[i - 1].is_ascii_digit())).collect();
                        if let Some(&at) = digits.get((next() as usize) % digits.len().max(1)) {
                            let mut end = at;
                            while end < b.len() && b[end].is_ascii_digit() {
                                end += 1;
                            }
                            let h = huge[(next() as usize) % huge.len()];
                            b.splice(at..end, h.iter().copied());
                        }
                    }
                    2 => {
                        // cut anywhere
                        let at = (next() as usize) % b.len();
                        b.truncate(at);
                    }
                    3 => {
                        // a delimiter doubled or removed
                        let slashes: Vec<usize> = (0..text_end).filter(|&i| b[i] == b'/').collect();
                        if let Some(&at) = slashes.get((next() as usize) % slashes.len().max(1)) {
                            if next() % 2 == 0 { b.insert(at, b'/') } else { b.remove(at); }
                        }
                    }
                    _ => {
                        // bytes appended or the DATA segment scrambled
                        if next() % 2 == 0 {
                            b.extend((0..(next() % 64)).map(|_| (next() % 256) as u8));
                        } else {
                            let n = b.len();
                            for _ in 0..8 {
                                let at = n - 1 - (next() as usize) % n.min(512);
                                b[at] = (next() % 256) as u8;
                            }
                        }
                    }
                }
                let r = std::panic::catch_unwind(|| Fcs::parse(&b));
                let r = r.unwrap_or_else(|_| panic!("the reader panicked on a mutation of a {}-byte file", base.len()));
                if let Ok(f) = r {
                    assert_eq!(f.events.len(), f.n_events * f.params.len(), "inconsistent read");
                }
                checked += 1;
            }
        }
        assert!(checked >= 4500);
    }
}
