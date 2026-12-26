//! FCS 3.1 writer (list mode, 32-bit float, little-endian): enough to save a population as a new file that this
//! reader and other cytometry software open.

use crate::Param;

/// Keywords the writer sets itself; any of these in `extra` are ignored.
/// `$TIMESTEP` is one of them: the reader hands out Time already in seconds, so a file written from those
/// values must not ask the next reader to scale them again.
const OWN: &[&str] = &["$TIMESTEP", "$BEGINDATA", "$ENDDATA", "$BEGINANALYSIS", "$ENDANALYSIS", "$BEGINSTEXT", "$ENDSTEXT", "$NEXTDATA", "$BYTEORD", "$DATATYPE", "$MODE", "$PAR", "$TOT"];

/// Delimiters tried in order. A value may not start (or end) with the delimiter even when doubled,
/// because `D D` there reads as an empty value, so the writer uses one that occurs in no key or value.
const DELIMITERS: &[char] = &['/', '|', '!', '~', '^', 30u8 as char, 12u8 as char];

fn escape(v: &str, delim: char) -> String {
    v.replace(delim, &format!("{delim}{delim}"))
}

/// `events` is row-major `n x params.len()`. `extra` keywords (instrument, date, ...) are kept; per-parameter
/// keywords are rebuilt from `params`.
pub fn to_bytes(params: &[Param], events: &[f32], extra: &[(String, String)]) -> Result<Vec<u8>, String> {
    let p = params.len();
    if p == 0 || events.len() % p != 0 {
        return Err("The event matrix does not match the number of parameters".into());
    }
    let n = events.len() / p;
    let data_len = events.len() * 4;
    // no events: an empty DATA segment is `start .. start - 1` (zero bytes), which is the form FlowIO and
    // FlowKit accept; `start .. start` would claim one byte that is not in the file
    let offsets = |data_start: usize| (data_start, (data_start + data_len).saturating_sub(1));
    // TEXT first with placeholder offsets of fixed width, so its length is known before the offsets are
    let mk_text = |data_start: usize| -> Result<String, String> {
        let mut kv: Vec<(String, String)> = vec![
            ("$BEGINANALYSIS".into(), "0".into()),
            ("$ENDANALYSIS".into(), "0".into()),
            ("$BEGINSTEXT".into(), "0".into()),
            ("$ENDSTEXT".into(), "0".into()),
            ("$BEGINDATA".into(), format!("{:010}", offsets(data_start).0)),
            ("$ENDDATA".into(), format!("{:010}", offsets(data_start).1)),
            ("$BYTEORD".into(), "1,2,3,4".into()),
            ("$DATATYPE".into(), "F".into()),
            ("$MODE".into(), "L".into()),
            ("$NEXTDATA".into(), "0".into()),
            ("$PAR".into(), p.to_string()),
            ("$TOT".into(), n.to_string()),
        ];
        for (i, pa) in params.iter().enumerate() {
            let i = i + 1;
            kv.push((format!("$P{i}B"), "32".into()));
            kv.push((format!("$P{i}E"), "0,0".into()));
            // an empty value does not survive in TEXT (two delimiters read as one), and would take the next keyword along
            kv.push((format!("$P{i}N"), if pa.name.trim().is_empty() { format!("P{i}") } else { pa.name.clone() }));
            kv.push((format!("$P{i}R"), format!("{}", if pa.range.is_finite() { pa.range.clamp(1.0, 1e15).round() as u64 } else { 262_144 })));
            if !pa.stain.is_empty() {
                kv.push((format!("$P{i}S"), pa.stain.clone()));
            }
        }
        let mut taken = std::collections::HashSet::new();
        for (k, v) in extra {
            let k = k.trim().to_uppercase();
            let per_param = k.starts_with("$P") && k[2..].chars().next().map_or(false, |c| c.is_ascii_digit());
            if !k.is_empty() && !OWN.contains(&k.as_str()) && !per_param && !v.is_empty() && taken.insert(k.clone()) {
                kv.push((k, v.clone()));
            }
        }
        // Best: a delimiter found nowhere. Else one that is only inside tokens, where FCS 3.1 lets it be
        // doubled; a token that starts or ends with it cannot be written unambiguously, so then refuse.
        let anywhere = |d: char| kv.iter().any(|(k, v)| k.contains(d) || v.contains(d));
        let at_edge = |d: char| kv.iter().any(|(k, v)| [k, v].iter().any(|s| s.starts_with(d) || s.ends_with(d)));
        let delim = DELIMITERS
            .iter()
            .copied()
            .find(|&d| !anywhere(d))
            .or_else(|| DELIMITERS.iter().copied().find(|&d| !at_edge(d)))
            .ok_or_else(|| "The keywords use every FCS delimiter character at the start or end of a value; the file cannot be written".to_string())?;
        let mut t = String::from(delim);
        for (k, v) in kv {
            t.push_str(&escape(&k, delim));
            t.push(delim);
            t.push_str(&escape(&v, delim));
            t.push(delim);
        }
        Ok(t)
    };
    let text_start = 58;
    let len = mk_text(0)?.len();
    let text_end = text_start + len - 1;
    let data_start = text_end + 1;
    let text = mk_text(data_start)?;
    let (data_start_kw, data_end) = offsets(data_start);
    if text_end > 99_999_999 || data_end > 9_999_999_999 {
        return Err("The file is too large for the FCS format".into());
    }
    let header_data = if data_end > 99_999_999 { (0, 0) } else { (data_start_kw, data_end) };
    debug_assert_eq!(text.len(), len);
    let mut out = format!("FCS3.1    {text_start:>8}{text_end:>8}{:>8}{:>8}{:>8}{:>8}", header_data.0, header_data.1, 0, 0).into_bytes();
    out.resize(text_start, b' ');
    out.extend_from_slice(text.as_bytes());
    for v in events {
        out.extend_from_slice(&v.to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fcs;

    fn params() -> Vec<Param> {
        ["FSC-A", "FITC/A", "SSC-A"].iter().map(|n| Param { name: n.to_string(), stain: if *n == "FITC/A" { "CD3".into() } else { String::new() }, range: 262144.0, bits: 32, exponent: "0,0".into() }).collect()
    }

    #[test]
    fn an_empty_file_and_a_value_starting_with_the_delimiter_read_back() {
        let f = Fcs::parse(&to_bytes(&params(), &[], &[]).unwrap()).unwrap();
        assert_eq!((f.n_events, f.n_params(), f.events.len()), (0, 3, 0));
        let (begin, end): (usize, usize) = (f.text["$BEGINDATA"].parse().unwrap(), f.text["$ENDDATA"].parse().unwrap());
        assert_eq!(end + 1, begin, "an empty DATA segment spans zero bytes");

        let ev = vec![1.0f32, 2.0, 3.0];
        let extra = [("$FIL".to_string(), "/home/user/run 1.fcs".to_string()), ("$CYT".to_string(), "Aurora|5L!".to_string()), ("$DATE".to_string(), "29-NOV-2026".to_string())];
        let f = Fcs::parse(&to_bytes(&params(), &ev, &extra).unwrap()).unwrap();
        assert_eq!(f.text["$FIL"], "/home/user/run 1.fcs");
        assert_eq!(f.text["$CYT"], "Aurora|5L!");
        assert_eq!(f.text["$DATE"], "29-NOV-2026");
        assert_eq!(f.params[1].name, "FITC/A");
        assert_eq!(f.events, ev);
    }

    #[test]
    fn what_is_written_reads_back_exactly() {
        let ev: Vec<f32> = (0..30).map(|i| i as f32 * 1.5 - 7.0).collect();
        let bytes = to_bytes(&params(), &ev, &[("$CYT".into(), "Test/Instrument".into()), ("$P1N".into(), "ignored".into()), ("$TOT".into(), "99".into())]).unwrap();
        let f = Fcs::parse(&bytes).unwrap();
        assert_eq!((f.n_events, f.n_params()), (10, 3));
        assert_eq!(f.events, ev);
        assert_eq!(f.params[1].name, "FITC/A", "a slash in a name survives escaping");
        assert_eq!(f.params[1].stain, "CD3");
        assert_eq!(f.params[0].range, 262144.0);
        assert_eq!(f.text.get("$CYT").map(String::as_str), Some("Test/Instrument"));
        assert_eq!(f.text.get("$TOT").map(String::as_str), Some("10"), "the writer's own count wins");
        assert_eq!(f.params[0].name, "FSC-A");
    }

    #[test]
    fn every_delimiter_in_the_keywords_is_doubled_or_refused_never_corrupted() {
        let all: String = DELIMITERS.iter().collect();
        // every candidate inside a value: doubled, and it reads back exactly
        let inside = format!("a{all}z");
        let f = Fcs::parse(&to_bytes(&params(), &[1.0, 2.0, 3.0], &[("$CYT".into(), inside.clone())]).unwrap()).unwrap();
        assert_eq!(f.text["$CYT"], inside);
        // every candidate at the start or end of some value: no delimiter can be written unambiguously
        let extra: Vec<(String, String)> = DELIMITERS.iter().enumerate().map(|(i, d)| (format!("K{i}"), format!("{d}x"))).collect();
        assert!(to_bytes(&params(), &[1.0, 2.0, 3.0], &extra).unwrap_err().contains("delimiter"));
    }

    #[test]
    fn an_empty_population_and_a_bad_matrix_are_handled() {
        let f = Fcs::parse(&to_bytes(&params(), &[], &[]).unwrap());
        assert!(f.map_or(true, |f| f.n_events == 0));
        assert!(to_bytes(&params(), &[1.0, 2.0], &[]).is_err());
        assert!(to_bytes(&[], &[], &[]).is_err());
    }

    #[test]
    fn a_channel_without_a_name_keeps_its_place_and_the_next_keywords() {
        let mut ps = params();
        ps[1].name = String::new();
        ps[1].range = 1024.0;
        let extra = vec![("$CYT".to_string(), "A".to_string()), ("$cyt".to_string(), "B".to_string())];
        let f = Fcs::parse(&to_bytes(&ps, &[1.0, 2.0, 3.0], &extra).unwrap()).unwrap();
        assert_eq!(f.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["FSC-A", "P2", "SSC-A"]);
        assert_eq!((f.params[1].range, f.params[2].range, f.text["$CYT"].as_str()), (1024.0, 262144.0, "A"));
    }

    #[test]
    fn a_range_without_an_end_is_written_as_the_usual_one() {
        for (range, want) in [(f64::INFINITY, 262_144.0), (f64::NAN, 262_144.0), (1e30, 1e15), (1024.0, 1024.0)] {
            let p = [Param { name: "A".into(), stain: String::new(), range, bits: 32, exponent: "0,0".into() }];
            assert_eq!(crate::Fcs::parse(&to_bytes(&p, &[1.0, 2.0], &[]).unwrap()).unwrap().params[0].range, want);
        }
    }
}
