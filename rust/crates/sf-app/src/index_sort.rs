//! Index sorting: a cell sorter deposits single cells into the wells of a plate and records, for each sorted event,
//! the well it went to, so each well's later result (a clone, a sequence) can be matched to the cell's measured
//! parameters. This module turns those records into a (row, column) well per event, with the plate size and device.
//!
//! Layouts read:
//!
//! * **BD FACSDiva** (checked on four files of a FACSAria III, Diva 8.0.2): TEXT keywords. `INDEX SORTING LOCATIONS_1`,
//!   `_2`, ... list one location per sorted event, in event order, as `row,column;row,column;...` counted from 0;
//!   `INDEX SORTING DEVICE_DIMENSION` gives the plate as `rows:columns` ("8:12"); `INDEX SORTING DEVICE TYPE` is a code
//!   ("3"), not a plate size; `INDEX SORTING SORTED LOCATION COUNT` says how many locations were sorted. A list that
//!   cannot be read that way (a number beyond the plate) is tried column first, then counting from 1, with a note.
//! * **`Sort Classifier`** of a Beckman Coulter MoFlo Astrios (checked on a 96- and a 384-well plate against their
//!   published well tables): a 32-bit number; bits 21-26 hold the column and bits 27-32 the row, both counted from 1,
//!   0 = not sorted into a well. `MAXSORTINDEXX` / `MAXSORTINDEXY` give the plate's columns and rows. Other makers'
//!   Sort Classifier is reported and not decoded.
//! * **Row / column parameters** (from documentation): a pair such as `Row` / `Column`, `IdxRow` / `IdxCol`, `YLoc` /
//!   `XLoc`, `Tray Y` / `Tray X`. Counting from 1 unless a 0 is seen with a non-zero partner; (0, 0) = not sorted.
//! * **One well-number parameter** (from documentation): `Well`, `Well ID`, `Sort Well`, `Index`, ...: counted row by
//!   row from 1; 0 or below = not sorted. A parameter that only counts the events is not read as wells.

use std::collections::HashMap;

/// Where the locations came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layout {
    /// BD FACSDiva `INDEX SORTING LOCATIONS` keywords.
    DivaKeywords,
    /// A row and a column parameter (their names).
    RowColumn(String, String),
    /// One well-number parameter (its name).
    WellNumber(String),
    /// The Sort Classifier of a MoFlo Astrios (its name).
    Classifier(String),
}

impl Layout {
    pub fn label(&self) -> String {
        match self {
            Layout::DivaKeywords => "BD FACSDiva INDEX SORTING LOCATIONS keywords".into(),
            Layout::RowColumn(r, c) => format!("row / column parameters {r} / {c}"),
            Layout::WellNumber(w) => format!("well-number parameter {w}"),
            Layout::Classifier(w) => format!("the MoFlo Astrios {w}"),
        }
    }
}

/// How the location pair of the Diva keywords is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Auto,
    RowColumn,
    ColumnRow,
}

/// What the caller may fix by hand when the file does not settle it.
#[derive(Debug, Clone, Default)]
pub struct Hints {
    pub order: Option<Order>,
    /// 0 or 1.
    pub base: Option<usize>,
    /// (rows, columns).
    pub plate: Option<(usize, usize)>,
    pub well_parameter: Option<String>,
    pub row_parameter: Option<String>,
    pub column_parameter: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IndexSort {
    pub layout: Layout,
    /// This way of writing the wells was checked on real files.
    pub verified: bool,
    pub rows: usize,
    pub cols: usize,
    pub device: Option<String>,
    /// Per event (in file order): its well, `None` when the event was not sorted.
    pub wells: Vec<Option<(usize, usize)>>,
    /// What was inferred, and anything odd.
    pub notes: Vec<String>,
}

impl IndexSort {
    /// What to say about a layout known from documentation only.
    pub fn caution(&self) -> &'static str {
        if self.verified { "" } else { " Compare a few wells with the sort report: this way of writing the wells is known from documentation only." }
    }
    pub fn sorted(&self) -> usize {
        self.wells.iter().flatten().count()
    }
    /// The events of each well, wells in plate order (row by row).
    pub fn by_well(&self) -> Vec<((usize, usize), Vec<usize>)> {
        let mut m: std::collections::BTreeMap<(usize, usize), Vec<usize>> = Default::default();
        for (e, w) in self.wells.iter().enumerate() {
            if let Some(w) = w {
                m.entry(*w).or_default().push(e);
            }
        }
        m.into_iter().collect()
    }
}

/// `A`, `B`, ... `Z`, `AA`, `AB`, ... (1536-well plates have 32 rows).
pub fn row_label(r: usize) -> String {
    if r < 26 {
        ((b'A' + r as u8) as char).to_string()
    } else {
        format!("{}{}", (b'A' + (r / 26 - 1) as u8) as char, (b'A' + (r % 26) as u8) as char)
    }
}

pub fn well_name(w: (usize, usize)) -> String {
    format!("{}{}", row_label(w.0), w.1 + 1)
}

/// Rows x columns of a standard plate of `wells` wells.
pub fn plate_of(wells: usize) -> Option<(usize, usize)> {
    Some(match wells {
        6 => (2, 3),
        12 => (3, 4),
        24 => (4, 6),
        48 => (6, 8),
        96 => (8, 12),
        384 => (16, 24),
        1536 => (32, 48),
        _ => return None,
    })
}

/// The plate a device text names ("96 Well - U bottom" -> 8 x 12). A bare small number is a device code, not a size.
pub fn plate_from_text(s: &str) -> Option<(usize, usize)> {
    let words = s.chars().any(|c| c.is_ascii_alphabetic());
    s.split(|c: char| !c.is_ascii_digit()).filter_map(|t| t.parse::<usize>().ok()).filter(|&n| words || n >= 96).find_map(plate_of)
}

/// "8:12" -> 8 rows, 12 columns.
fn dimension(s: &str) -> Option<(usize, usize)> {
    let n: Vec<usize> = s.split([':', 'x', 'X', ',']).map(|t| t.trim().parse().ok()).collect::<Option<_>>()?;
    match n[..] {
        [r, c] if (1..=64).contains(&r) && (1..=64).contains(&c) => Some((r, c)),
        _ => None,
    }
}

/// The smallest standard plate holding a well (r, c) counted from 0.
fn plate_holding(max_r: usize, max_c: usize) -> (usize, usize) {
    for w in [96, 384, 1536] {
        let (r, c) = plate_of(w).unwrap();
        if max_r < r && max_c < c {
            return (r, c);
        }
    }
    (max_r + 1, max_c + 1)
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

const ROW_NAMES: [&str; 10] = ["row", "wellrow", "platerow", "idxrow", "indexrow", "sortrow", "yloc", "trayy", "sortlocationy", "indexsortrow"];
const COL_NAMES: [&str; 13] = ["column", "col", "wellcolumn", "wellcol", "platecolumn", "platecol", "idxcol", "indexcol", "sortcol", "sortcolumn", "xloc", "trayx", "sortlocationx"];
const WELL_NAMES: [&str; 9] = ["well", "wellid", "wellindex", "wellnumber", "sortwell", "sortlocation", "location", "index", "sortindex"];

fn keyword<'a>(kw: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    kw.iter().find(|(k, _)| k.trim().eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
}

/// The Diva location list: every `INDEX SORTING LOCATIONS[_n]` keyword in order, joined.
fn diva_locations(kw: &HashMap<String, String>) -> Option<String> {
    const KEY: &str = "INDEX SORTING LOCATIONS";
    let mut parts: Vec<(usize, &str)> = kw
        .iter()
        .filter_map(|(k, v)| {
            let k = k.trim().to_ascii_uppercase();
            let rest = k.strip_prefix(KEY)?;
            let n = if rest.is_empty() { 1 } else { rest.trim_start_matches(['_', ' ', '-']).parse().ok()? };
            Some((n, v.as_str()))
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    parts.sort_by_key(|p| p.0);
    Some(parts.iter().map(|p| p.1.trim().trim_end_matches(';')).collect::<Vec<_>>().join(";"))
}

/// Read a sample's index-sort locations. `Ok(None)` when the file carries none (in any layout read here);
/// `channels` and `events` are the file's parameters (`events` row-major, `n_events` rows).
pub fn parse(kw: &HashMap<String, String>, channels: &[String], events: &[f32], n_events: usize, hints: &Hints) -> Result<Option<IndexSort>, String> {
    let device = keyword(kw, "INDEX SORTING DEVICE TYPE").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let mut notes = Vec::new();
    let number = |k: &str| keyword(kw, k).and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| (1..=64).contains(n));
    let astrios = number("MAXSORTINDEXY").zip(number("MAXSORTINDEXX"));
    let plate_kw = keyword(kw, "INDEX SORTING DEVICE_DIMENSION").or_else(|| keyword(kw, "INDEX SORTING DEVICE DIMENSION")).and_then(dimension).or(astrios).or_else(|| device.as_deref().and_then(plate_from_text));
    let is_astrios = astrios.is_some() || keyword(kw, "$CYT").is_some_and(|c| c.to_ascii_lowercase().contains("astrios"));
    let d = channels.len().max(1);
    let col_of = |name: &str| channels.iter().position(|c| c.eq_ignore_ascii_case(name.trim()) || norm(c) == norm(name));
    let column = |i: usize| -> Vec<f64> { (0..n_events).map(|r| events[r * d + i] as f64).collect() };

    // explicit parameters first
    if let Some(w) = &hints.well_parameter {
        let i = col_of(w).ok_or_else(|| format!("no parameter '{w}'"))?;
        if is_astrios && norm(&channels[i]) == "sortclassifier" {
            return from_classifier(&channels[i], &column(i), hints, plate_kw, device, notes).map(Some);
        }
        return Ok(Some(from_well_numbers(&channels[i], &column(i), hints, plate_kw, device, notes)));
    }
    if hints.row_parameter.is_some() || hints.column_parameter.is_some() {
        let (Some(r), Some(c)) = (&hints.row_parameter, &hints.column_parameter) else { return Err("give both row_parameter and column_parameter".into()) };
        let ri = col_of(r).ok_or_else(|| format!("no parameter '{r}'"))?;
        let ci = col_of(c).ok_or_else(|| format!("no parameter '{c}'"))?;
        return Ok(Some(from_row_column(&channels[ri], &channels[ci], &column(ri), &column(ci), hints, plate_kw, device, notes)));
    }
    // BD FACSDiva keywords
    if let Some(list) = diva_locations(kw) {
        return from_diva(&list, n_events, kw, hints, plate_kw, device, notes).map(Some);
    }
    // row / column parameters
    let find = |names: &[&str]| channels.iter().position(|c| names.contains(&norm(c).as_str()));
    if let (Some(ri), Some(ci)) = (find(&ROW_NAMES), find(&COL_NAMES)) {
        return Ok(Some(from_row_column(&channels[ri], &channels[ci], &column(ri), &column(ci), hints, plate_kw, device, notes)));
    }
    // one well-number parameter (not an event counter)
    for (i, c) in channels.iter().enumerate() {
        if !WELL_NAMES.contains(&norm(c).as_str()) {
            continue;
        }
        let v = column(i);
        if is_event_counter(&v) {
            notes.push(format!("parameter {c} only counts the events (0, 1, 2, ...): it is not a well"));
            continue;
        }
        return Ok(Some(from_well_numbers(c, &v, hints, plate_kw, device, notes)));
    }
    if let Some(i) = channels.iter().position(|c| norm(c) == "sortclassifier") {
        if is_astrios {
            return from_classifier(&channels[i], &column(i), hints, plate_kw, device, notes).map(Some);
        }
        let v: Vec<f64> = column(i).into_iter().filter(|x| x.is_finite()).collect();
        let (lo, hi) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| (a.min(x), b.max(x)));
        let mut distinct: Vec<i64> = v.iter().map(|&x| x.round() as i64).collect();
        distinct.sort_unstable();
        distinct.dedup();
        return Err(format!(
            "this file has a '{}' parameter (values {lo} to {hi}, {} distinct) but no well or index-sort keyword. Only the Sort Classifier of a MoFlo Astrios can be decoded; if you know it is a well number counted row by row from 1, pass well_parameter \"{}\"",
            channels[i],
            distinct.len(),
            channels[i]
        ));
    }
    Ok(None)
}

fn is_event_counter(v: &[f64]) -> bool {
    v.len() >= 3 && v.windows(2).filter(|w| (w[1] - w[0] - 1.0).abs() < 1e-6).count() * 10 >= (v.len() - 1) * 9
}

fn finish(layout: Layout, mut wells: Vec<Option<(usize, usize)>>, hints: &Hints, plate_kw: Option<(usize, usize)>, device: Option<String>, mut notes: Vec<String>) -> IndexSort {
    let max_r = wells.iter().flatten().map(|w| w.0).max().unwrap_or(0);
    let max_c = wells.iter().flatten().map(|w| w.1).max().unwrap_or(0);
    let (rows, cols) = match hints.plate.or(plate_kw) {
        Some(p) => p,
        None => {
            let p = plate_holding(max_r, max_c);
            notes.push(format!("plate size not given in the file: {} x {} ({} wells) is the smallest standard plate holding every location", p.0, p.1, p.0 * p.1));
            p
        }
    };
    let outside = wells.iter().flatten().filter(|w| w.0 >= rows || w.1 >= cols).count();
    if outside > 0 {
        notes.push(format!("{outside} location(s) fall outside the {rows} x {cols} plate and are left out"));
        for w in wells.iter_mut() {
            if w.is_some_and(|w| w.0 >= rows || w.1 >= cols) {
                *w = None;
            }
        }
    }
    let verified = matches!(layout, Layout::DivaKeywords | Layout::Classifier(_));
    IndexSort { layout, verified, rows, cols, device, wells, notes }
}

fn from_diva(list: &str, n_events: usize, kw: &HashMap<String, String>, hints: &Hints, plate_kw: Option<(usize, usize)>, device: Option<String>, mut notes: Vec<String>) -> Result<IndexSort, String> {
    let toks: Vec<&str> = list.split(';').map(str::trim).filter(|t| !t.is_empty()).collect();
    // each location is "a,b" (numbers) or a well name such as A1
    let mut pairs: Vec<Option<(i64, i64)>> = Vec::with_capacity(toks.len());
    let mut named: Vec<Option<(usize, usize)>> = Vec::new();
    for t in &toks {
        if let Some(w) = crate::plate::parse_well(t).or_else(|| parse_long_well(t)) {
            named.push(Some(w));
            pairs.push(None);
            continue;
        }
        let nums: Vec<i64> = t.split([',', ' ', '\t']).filter(|s| !s.is_empty()).map(|s| s.trim().parse::<f64>().map(|v| v.round() as i64)).collect::<Result<_, _>>().map_err(|_| format!("INDEX SORTING LOCATIONS: cannot read the location '{t}'"))?;
        match nums.as_slice() {
            [a, b] => pairs.push(Some((*a, *b))),
            _ => return Err(format!("INDEX SORTING LOCATIONS: the location '{t}' is not two numbers")),
        }
        named.push(None);
    }
    if toks.len() != n_events {
        notes.push(format!("the file lists {} location(s) for {} event(s): they are matched in order, and the {} left over are {}", toks.len(), n_events, toks.len().abs_diff(n_events), if toks.len() < n_events { "events without a location (not sorted)" } else { "locations without an event (ignored)" }));
    }
    if let Some(c) = keyword(kw, "INDEX SORTING SORTED LOCATION COUNT").and_then(|v| v.trim().parse::<usize>().ok()) {
        if c != toks.len() {
            notes.push(format!("INDEX SORTING SORTED LOCATION COUNT says {c}, the list holds {}", toks.len()));
        }
    }
    let nums: Vec<(i64, i64)> = pairs.iter().flatten().copied().collect();
    let plate = hints.plate.or(plate_kw);
    let max = |f: fn(&(i64, i64)) -> i64| nums.iter().map(f).max().unwrap_or(0);
    let (ma, mb) = (max(|p| p.0), max(|p| p.1));
    let zero = nums.iter().any(|p| p.0 == 0 || p.1 == 0);
    // FACSDiva writes row,column counted from 0; anything else must be forced by a number beyond the plate
    let (rows, cols) = plate.map_or((8, 12), |p| (p.0 as i64, p.1 as i64));
    let fits = |order: Order, base: i64| {
        let (r, c) = if order == Order::ColumnRow { (mb, ma) } else { (ma, mb) };
        r - base < rows && c - base < cols && !(base == 1 && zero)
    };
    let orders = match hints.order.unwrap_or(Order::Auto) {
        Order::Auto => vec![Order::RowColumn, Order::ColumnRow],
        o => vec![o],
    };
    let bases = hints.base.map_or(vec![0, 1], |b| vec![b as i64]);
    let ways: Vec<(Order, i64)> = bases.iter().flat_map(|&b| orders.iter().map(move |&o| (o, b))).collect();
    // counting from 1 is a smaller departure than turning the plate
    let pick = [(Order::RowColumn, 0), (Order::RowColumn, 1), (Order::ColumnRow, 0), (Order::ColumnRow, 1)].into_iter().find(|w| ways.contains(w) && (plate.is_some() || w.1 == 0 || hints.base.is_some()) && fits(w.0, w.1));
    let (order, base) = pick.unwrap_or(ways[0]);
    if hints.order.is_none() && order == Order::ColumnRow {
        notes.push("read as column, row: the numbers do not fit the plate the other way round".into());
    }
    if hints.base.is_none() && base == 1 {
        notes.push("counted from 1: a number reaches the plate's size and none is 0".into());
    }
    let mut wells: Vec<Option<(usize, usize)>> = vec![None; n_events];
    let mut bad = 0;
    for (e, (p, w)) in pairs.iter().zip(&named).enumerate().take(n_events) {
        wells[e] = match (p, w) {
            (_, Some(w)) => Some(*w),
            (Some((a, b)), None) => {
                let (r, c) = if order == Order::ColumnRow { (*b, *a) } else { (*a, *b) };
                if r - base < 0 || c - base < 0 {
                    bad += 1;
                    None
                } else {
                    Some(((r - base) as usize, (c - base) as usize))
                }
            }
            _ => None,
        };
    }
    if bad > 0 {
        notes.push(format!("{bad} location(s) below the first well (negative after counting from {base}) are taken as not sorted"));
    }
    Ok(finish(Layout::DivaKeywords, wells, hints, plate_kw, device, notes))
}

/// The Sort Classifier of a MoFlo Astrios: column in bits 21-26, row in bits 27-32 (the lowest bit is bit 1), from 1.
fn from_classifier(name: &str, v: &[f64], hints: &Hints, plate_kw: Option<(usize, usize)>, device: Option<String>, notes: Vec<String>) -> Result<IndexSort, String> {
    let wells: Vec<Option<(usize, usize)>> = v
        .iter()
        .map(|&x| {
            let k = if x.is_finite() && x >= 0.0 { x as u64 } else { 0 };
            let (c, r) = ((k >> 20 & 63) as usize, (k >> 26 & 63) as usize);
            (c > 0 && r > 0).then(|| (r - 1, c - 1))
        })
        .collect();
    if wells.iter().all(Option::is_none) {
        return Err(format!("no cell of this file was sorted into a well ({name} holds no plate position)"));
    }
    Ok(finish(Layout::Classifier(name.to_string()), wells, hints, plate_kw, device, notes))
}

/// "AA12" (rows beyond Z on a 1536-well plate).
fn parse_long_well(t: &str) -> Option<(usize, usize)> {
    let t = t.trim().to_ascii_uppercase();
    let letters: String = t.chars().take_while(|c| c.is_ascii_uppercase()).collect();
    let digits = &t[letters.len()..];
    if letters.len() != 2 || digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let b = letters.as_bytes();
    let r = 26 * (b[0] - b'A' + 1) as usize + (b[1] - b'A') as usize;
    let c: usize = digits.parse().ok()?;
    (c >= 1 && c <= 48).then_some((r, c - 1))
}

fn from_row_column(rn: &str, cn: &str, r: &[f64], c: &[f64], hints: &Hints, plate_kw: Option<(usize, usize)>, device: Option<String>, mut notes: Vec<String>) -> IndexSort {
    let rr: Vec<i64> = r.iter().map(|v| if v.is_finite() { v.round() as i64 } else { -1 }).collect();
    let cc: Vec<i64> = c.iter().map(|v| if v.is_finite() { v.round() as i64 } else { -1 }).collect();
    let base = hints.base.map(|b| b as i64).unwrap_or_else(|| {
        let half_zero = rr.iter().zip(&cc).any(|(&a, &b)| (a == 0) != (b == 0) && a >= 0 && b >= 0);
        notes.push(if half_zero { format!("{rn} / {cn} count from 0 (a 0 is paired with a non-zero value)") } else { format!("{rn} / {cn} count from 1; events at 0 / 0 (or negative) were not sorted") });
        if half_zero { 0 } else { 1 }
    });
    let wells = rr.iter().zip(&cc).map(|(&a, &b)| {
        let unsorted = a < base || b < base || (base == 1 && a == 0 && b == 0);
        (!unsorted).then(|| ((a - base) as usize, (b - base) as usize))
    }).collect();
    finish(Layout::RowColumn(rn.to_string(), cn.to_string()), wells, hints, plate_kw, device, notes)
}

fn from_well_numbers(name: &str, v: &[f64], hints: &Hints, plate_kw: Option<(usize, usize)>, device: Option<String>, mut notes: Vec<String>) -> IndexSort {
    let k: Vec<i64> = v.iter().map(|x| if x.is_finite() { x.round() as i64 } else { 0 }).collect();
    let base = hints.base.unwrap_or(1) as i64;
    let max = k.iter().copied().max().unwrap_or(0) - base;
    let (rows, cols) = hints.plate.or(plate_kw).unwrap_or_else(|| {
        let p = if max < 96 { (8, 12) } else if max < 384 { (16, 24) } else { (32, 48) };
        p
    });
    notes.push(format!("{name}: well numbers counted row by row from {base} on a {rows} x {cols} plate (A1 = {base}, A2 = {}, B1 = {}); {} not sorted", base + 1, base + cols as i64, if base == 1 { "0 or below =" } else { "below 0 =" }));
    let wells = k.iter().map(|&x| (x >= base).then(|| { let i = (x - base) as usize; (i / cols, i % cols) })).collect();
    finish(Layout::WellNumber(name.to_string()), wells, &Hints { plate: Some((rows, cols)), ..hints.clone() }, plate_kw, device, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kw(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn diva_keywords_give_a_well_per_event_with_the_plate_from_the_device() {
        // 14 sorted events: A1..A12 then B1, B2 (0-based row,col), split over two keywords
        let first: Vec<String> = (0..12).map(|c| format!("0,{c}")).collect();
        let k = kw(&[("INDEX SORTING LOCATIONS", &format!("{};", first.join(";"))), ("INDEX SORTING LOCATIONS_2", "1,0;1,1;"), ("INDEX SORTING DEVICE TYPE", "96 Well - U bottom"), ("INDEX SORTING SORTED LOCATION COUNT", "14")]);
        let ix = parse(&k, &["FSC-A".into()], &[0.0; 14], 14, &Hints::default()).unwrap().unwrap();
        assert_eq!(ix.layout, Layout::DivaKeywords);
        assert!(ix.verified);
        assert_eq!((ix.rows, ix.cols), (8, 12));
        assert_eq!(ix.wells[0], Some((0, 0)));
        assert_eq!(ix.wells[11], Some((0, 11)));
        assert_eq!(ix.wells[13], Some((1, 1)));
        assert_eq!(ix.sorted(), 14);
        assert!(ix.notes.is_empty(), "{:?}", ix.notes);
        // the same plate written column first is recognised by its range
        let swapped: Vec<String> = (0..12).map(|c| format!("{c},0")).collect();
        let k2 = kw(&[("INDEX SORTING LOCATIONS", &swapped.join(";")), ("INDEX SORTING DEVICE TYPE", "96 well plate")]);
        let ix2 = parse(&k2, &["FSC-A".into()], &[0.0; 12], 12, &Hints::default()).unwrap().unwrap();
        assert_eq!(ix2.wells[11], Some((0, 11)));
        // fewer locations than events: the rest are not sorted; a given order wins
        let k3 = kw(&[("INDEX SORTING LOCATIONS", "2,3;4,5")]);
        let ix3 = parse(&k3, &["FSC-A".into()], &[0.0; 3], 3, &Hints { order: Some(Order::ColumnRow), ..Default::default() }).unwrap().unwrap();
        assert_eq!(ix3.wells, vec![Some((3, 2)), Some((5, 4)), None]);
        assert!(ix3.notes.iter().any(|n| n.contains("2 location(s) for 3 event(s)")), "{:?}", ix3.notes);
        assert!(parse(&kw(&[("INDEX SORTING LOCATIONS", "1;2")]), &["X".into()], &[0.0; 2], 2, &Hints::default()).is_err());
        assert_eq!(plate_from_text("384 Well Plate"), Some((16, 24)));
        assert_eq!(well_name((31, 47)), "AF48");
    }

    #[test]
    fn row_column_and_well_number_parameters_are_read_and_an_event_counter_is_not_a_well() {
        let ch: Vec<String> = ["FSC-A", "IdxRow", "IdxCol"].iter().map(|s| s.to_string()).collect();
        // 1-based; the third event was not sorted (0, 0)
        let ev = [5.0, 1.0, 1.0, 6.0, 8.0, 12.0, 7.0, 0.0, 0.0];
        let ix = parse(&HashMap::new(), &ch, &ev, 3, &Hints::default()).unwrap().unwrap();
        assert_eq!(ix.layout, Layout::RowColumn("IdxRow".into(), "IdxCol".into()));
        assert_eq!(ix.wells, vec![Some((0, 0)), Some((7, 11)), None]);
        // 0-based XLoc / YLoc (a 0 beside a non-zero value)
        let ch2: Vec<String> = ["XLoc", "YLoc"].iter().map(|s| s.to_string()).collect();
        let ix2 = parse(&HashMap::new(), &ch2, &[3.0, 0.0, 0.0, 2.0], 2, &Hints::default()).unwrap().unwrap();
        assert_eq!(ix2.wells, vec![Some((0, 3)), Some((2, 0))]);
        // one well number, row by row from 1, on a 384-well plate named by the device keyword
        let ch3: Vec<String> = ["FSC-A", "Well"].iter().map(|s| s.to_string()).collect();
        let k = kw(&[("INDEX SORTING DEVICE TYPE", "384")]);
        let ix3 = parse(&k, &ch3, &[1.0, 1.0, 1.0, 25.0, 1.0, 0.0], 3, &Hints::default()).unwrap().unwrap();
        assert_eq!((ix3.rows, ix3.cols), (16, 24));
        assert_eq!(ix3.wells, vec![Some((0, 0)), Some((1, 0)), None]);
        // an "Index" that only counts events is not a well; no layout -> None
        let ch4: Vec<String> = ["FSC-A", "Index"].iter().map(|s| s.to_string()).collect();
        let ev4: Vec<f32> = (0..10).flat_map(|i| [1.0, i as f32]).collect();
        assert!(parse(&HashMap::new(), &ch4, &ev4, 10, &Hints::default()).unwrap().is_none());
        // a Sort Classifier is reported, not decoded, unless named as the well number
        let ch5: Vec<String> = ["FSC-A", "Sort Classifier"].iter().map(|s| s.to_string()).collect();
        let ev5 = [1.0, 3.0, 1.0, 14.0];
        let e = parse(&HashMap::new(), &ch5, &ev5, 2, &Hints::default()).unwrap_err();
        assert!(e.contains("Only the Sort Classifier of a MoFlo Astrios") && e.contains("2 distinct"), "{e}");
        let ix5 = parse(&HashMap::new(), &ch5, &ev5, 2, &Hints { well_parameter: Some("Sort Classifier".into()), ..Default::default() }).unwrap().unwrap();
        assert_eq!(ix5.wells, vec![Some((0, 2)), Some((1, 1))]);
        assert_eq!(ix5.by_well().len(), 2);
    }
    #[test]
    fn a_plate_with_an_empty_first_row_and_column_is_not_shifted() {
        // as a FACSAria III writes it: from 0, the plate as rows:columns, a device code that is not a plate size
        let f = |list: &str, dim: &str, h: Hints| parse(&kw(&[("INDEX SORTING LOCATIONS_1", list), ("INDEX SORTING DEVICE TYPE", "6"), ("INDEX SORTING DEVICE_DIMENSION", dim)]), &["X".into()], &[0.0; 2], 2, &h).unwrap().unwrap();
        let ix = f("1,1;2,3;", "8:12", Hints::default());
        assert_eq!((ix.rows, ix.cols, ix.wells.clone()), (8, 12, vec![Some((1, 1)), Some((2, 3))]));
        assert!(ix.notes.is_empty(), "{:?}", ix.notes);
        assert_eq!(f("1,1;2,3;", "16:24", Hints::default()).cols, 24);
        // numbers that cannot be row,column from 0 are read the way that fits, with a note
        let one = f("8,12;1,1;", "8:12", Hints::default());
        assert_eq!(one.wells, vec![Some((7, 11)), Some((0, 0))]);
        assert!(one.notes[0].contains("counted from 1"), "{:?}", one.notes);
        let turned = f("11,7;0,1;", "8:12", Hints::default());
        assert_eq!(turned.wells, vec![Some((7, 11)), Some((1, 0))]);
        assert!(turned.notes[0].contains("column, row"), "{:?}", turned.notes);
        // what the user sets wins
        assert_eq!(f("1,1;2,3;", "8:12", Hints { base: Some(1), order: Some(Order::ColumnRow), ..Default::default() }).wells, vec![Some((0, 0)), Some((2, 1))]);
    }

    #[test]
    fn an_astrios_sort_classifier_gives_column_and_row() {
        let ch = ["FSC".to_string(), "Sort Classifier".to_string()];
        let k = kw(&[("$CYT", "MoFlo Astrios"), ("MAXSORTINDEXX", "12"), ("MAXSORTINDEXY", "8")]);
        // outside the gate, aborted, well A5
        let ix = parse(&k, &ch, &[1.0, 65536.0, 1.0, 196863.0, 1.0, 72482815.0], 3, &Hints::default()).unwrap().unwrap();
        assert_eq!((ix.rows, ix.cols, ix.verified), (8, 12, true));
        assert_eq!(ix.wells, vec![None, None, Some((0, 4))]);
        assert!(parse(&k, &ch, &[1.0, 65536.0], 1, &Hints::default()).unwrap_err().contains("sorted into a well"));
    }
}
