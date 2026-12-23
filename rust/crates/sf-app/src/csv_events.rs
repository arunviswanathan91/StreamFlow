//! Events from a text table: a CSV or TSV file with one row per event and the channel names in its first line, as
//! FlowJo, FCS Express, Cytobank, R and pandas write them. It becomes a sample like any other.
//!
//! Strict on purpose: a cell that is not a number stops the reading with its line and column, because a value
//! guessed or skipped would move every percentage. The separator is the one the first line uses (tab, semicolon or
//! comma); with a semicolon, a comma inside a number is the decimal mark.

use crate::sample::LoadedSample;
use std::io::BufRead;
use std::path::Path;

/// A file is opened as an event table when its extension says so.
pub fn is_table(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("csv") || e.eq_ignore_ascii_case("tsv"))
}

/// Split one line at `sep`, honouring double quotes (`""` inside quotes is one quote).
fn fields(line: &str, sep: char) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                it.next();
                cur.push('"');
            }
            '"' => quoted = !quoted,
            c if c == sep && !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn number(cell: &str, comma_decimal: bool) -> Option<f32> {
    let t = cell.trim().trim_matches('"').trim();
    let v: f32 = if comma_decimal && t.contains(',') { t.replace(',', ".").parse().ok()? } else { t.parse().ok()? };
    v.is_finite().then_some(v)
}

/// The next line that is not blank, without its line end; `line_no` counts every line.
fn next_line(r: &mut impl BufRead, buf: &mut Vec<u8>, line_no: &mut usize) -> std::io::Result<Option<String>> {
    loop {
        buf.clear();
        if r.read_until(b'\n', buf)? == 0 {
            return Ok(None);
        }
        *line_no += 1;
        let s = String::from_utf8_lossy(buf);
        let s = s.trim_end_matches(['\n', '\r']);
        if !s.trim().is_empty() {
            return Ok(Some(s.to_string()));
        }
    }
}

/// Read an event table into a sample.
pub fn read(path: &Path) -> Result<LoadedSample, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let mut s = parse(std::io::BufReader::with_capacity(1 << 20, f), &name).map_err(|e| format!("{}: {e}", path.display()))?;
    s.path = Some(path.to_path_buf());
    Ok(s)
}

pub fn parse(mut r: impl BufRead, name: &str) -> Result<LoadedSample, String> {
    let (mut buf, mut at) = (Vec::new(), 0usize);
    let io = |e: std::io::Error| e.to_string();
    let head = next_line(&mut r, &mut buf, &mut at).map_err(io)?.ok_or("the file is empty")?;
    let head = head.trim_start_matches('\u{feff}');
    let sep = ['\t', ';', ','].into_iter().find(|&c| fields(head, c).len() > 1).unwrap_or(',');
    let comma_decimal = sep == ';';
    let titles: Vec<String> = fields(head, sep).iter().map(|t| t.trim().to_string()).collect();
    if titles.iter().all(|t| number(t, comma_decimal).is_some()) {
        return Err("the first line holds numbers; it must name the channels".into());
    }
    let mut notes = Vec::new();
    // R and pandas write the row number as a first column without a name: not a measurement
    let row_names = titles.len() > 1 && titles[0].is_empty();
    if row_names {
        notes.push("CSV: the first column has no name (row numbers) and was left out".to_string());
    }
    let skip = row_names as usize;
    let (mut channels, mut labels): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for (i, t) in titles.iter().enumerate().skip(skip) {
        // FlowJo's "FITC-A :: CD3" is a detector and its marker
        let (c, l) = t.split_once(" :: ").map_or((t.as_str(), ""), |(c, l)| (c.trim(), l.trim()));
        if c.is_empty() {
            return Err(format!("column {} has no name in the first line", i + 1));
        }
        let mut unique = c.to_string();
        let mut k = 2;
        while channels.contains(&unique) {
            unique = format!("{c}_{k}");
            k += 1;
        }
        if unique != c {
            notes.push(format!("CSV: a second column named {c} is now {unique}"));
        }
        channels.push(unique);
        labels.push(l.to_string());
    }
    let d = channels.len();
    let mut events: Vec<f32> = Vec::new();
    let mut top = vec![f32::NEG_INFINITY; d];
    while let Some(line) = next_line(&mut r, &mut buf, &mut at).map_err(io)? {
        let mut n = 0;
        let mut put = |cell: &str| -> Result<(), String> {
            if n >= skip {
                let c = n - skip;
                if c >= d {
                    return Err(format!("line {at} has more than the {} columns of the first line", titles.len()));
                }
                let v = number(cell, comma_decimal).ok_or_else(|| format!("line {at}, column {}: '{}' is not a number", channels[c], cell.trim().chars().take(40).collect::<String>()))?;
                events.push(v);
                top[c] = top[c].max(v);
            }
            n += 1;
            Ok(())
        };
        if line.contains('"') {
            fields(&line, sep).iter().try_for_each(|c| put(c))?;
        } else {
            line.split(sep).try_for_each(&mut put)?;
        }
        if n != titles.len() {
            return Err(format!("line {at} has {n} columns, the first line {}", titles.len()));
        }
    }
    if events.is_empty() {
        return Err("there are no events under the first line".into());
    }
    // a table carries no $PnR: the usual 18-bit range, or the next power of two that holds the data
    let ranges: Vec<f64> = top.iter().map(|&t| if t as f64 <= 262_144.0 { 262_144.0 } else { 2f64.powi((t as f64).log2().ceil() as i32) }).collect();
    let fluor: Vec<usize> = (0..d).filter(|&c| !matches!(crate::session::default_scale(&channels[c], ranges[c]), sf_core::scale::ScaleSpec::Identity)).collect();
    if !fluor.is_empty() && fluor.iter().all(|&c| top[c] < 20.0) {
        notes.push("CSV: every fluorescence value is under 20, so the table probably holds values already transformed (arcsinh or a display scale). Show them on a linear axis, and do not compensate or transform them again".to_string());
    }
    let names: Vec<&str> = channels.iter().map(String::as_str).collect();
    let mut s = LoadedSample::synthetic(name, &names, ranges, events);
    s.labels = labels;
    s.repairs = notes;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(t: &str) -> Result<LoadedSample, String> {
        parse(t.as_bytes(), "t.csv")
    }

    #[test]
    fn flowjo_r_and_european_tables_read_to_the_same_events() {
        let want = vec![1000.0f32, -12.5, 2000.0, 30_000.0];
        let a = p("\u{feff}FSC-A,FITC-A :: CD3\r\n1000,-12.5\r\n2000,3e4\r\n\r\n").unwrap();
        assert_eq!((a.n_events, &a.events, &a.channels, &a.labels), (2, &want, &vec!["FSC-A".to_string(), "FITC-A".into()], &vec![String::new(), "CD3".into()]));
        assert!(a.repairs.is_empty() && a.ranges == vec![262_144.0; 2]);
        let r = p("\"\",\"FSC-A\",\"FITC-A\"\n\"1\",1000,-12.5\n\"2\",2000,30000\n").unwrap();
        assert!(r.events == want && r.n_base == 2 && r.repairs[0].contains("row numbers"), "{:?}", r.repairs);
        let e = p("FSC-A;FITC-A\n1000;-12,5\n2000;30000\n").unwrap();
        assert_eq!(e.events, want);
        assert_eq!(p("FSC-A\tFITC-A\n1000\t-12.5\n2000\t30000").unwrap().events, want);
    }

    #[test]
    fn a_cell_that_is_not_a_number_is_refused_with_its_place() {
        assert!(p("A,B\n1,2\n3,x\n").unwrap_err().contains("line 3, column B: 'x'"));
        for bad in ["A,B\n1,\n", "A,B\n1,NaN\n", "A,B\n1,inf\n", "A,B\n1\n", "A,B\n1,2,3\n", "1,2\n3,4\n", "A,B\n", "", "A,,B\n1,2,3\n"] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn repeated_names_large_values_and_transformed_tables_are_handled_and_said() {
        let s = p("PE-A,PE-A\n1,5000000\n2,3\n").unwrap();
        assert_eq!(s.channels, vec!["PE-A", "PE-A_2"]);
        assert_eq!(s.ranges, vec![262_144.0, 8_388_608.0]);
        assert!(s.repairs[0].contains("PE-A_2"));
        let t = p("FSC-A,CD3\n90000,4.1\n80000,-0.3\n").unwrap();
        assert!(t.repairs.iter().any(|n| n.contains("already transformed")), "{:?}", t.repairs);
    }
}
