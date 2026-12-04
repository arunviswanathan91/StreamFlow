//! Panel spectral check (the old app's differentiator #19): match each channel to a known fluorochrome by its name
//! or marker label, flag dye pairs whose emission peaks are close (likely spillover), and, when the sample carries a
//! spillover matrix, list the pairs that actually spill most. A panel-design sanity check FlowJo does not have.
//!
//! Ported from the project's own Java `SpectralReference`, with two fixes: a label now matches the LONGEST known
//! name it contains (the Java version took the first, so "PE-Cy7-A" was read as PE and "APC-Cy7-A" as APC), and each
//! channel counts once (the Java version tested a channel's name and its alias separately, so a channel could
//! conflict with itself at 0 nm). Emission maxima are the manufacturers' published values.

use crate::sample::CompInfo;

/// Emission maximum (nm) by fluorochrome, a compact set of common reagents.
pub const EMISSION: &[(&str, u32)] = &[
    ("FITC", 519),
    ("AlexaFluor488", 519),
    ("AF488", 519),
    ("CFSE", 517),
    ("GFP", 509),
    ("PE", 578),
    ("PE-CF594", 615),
    ("PE-Dazzle594", 615),
    ("PerCP", 677),
    ("PerCP-Cy5.5", 695),
    ("PE-Cy5", 667),
    ("PE-Cy7", 780),
    ("APC", 660),
    ("AlexaFluor647", 668),
    ("AF647", 668),
    ("AlexaFluor700", 723),
    ("AF700", 723),
    ("APC-Cy7", 780),
    ("APC-H7", 780),
    ("APC-Fire750", 787),
    ("BV421", 421),
    ("PacificBlue", 455),
    ("BV510", 510),
    ("BV570", 570),
    ("BV605", 605),
    ("BV650", 650),
    ("BV711", 711),
    ("BV785", 785),
    ("BUV395", 395),
    ("BUV737", 737),
    ("PI", 617),
    ("7-AAD", 647),
    ("DAPI", 461),
    ("Qdot605", 605),
    ("Qdot655", 655),
    ("Qdot705", 705),
    ("AmCyan", 491),
];

fn squash(s: &str) -> String {
    s.to_ascii_lowercase().chars().filter(|c| !matches!(c, ' ' | '-' | '_')).collect::<String>().replace("alexafluor", "af").replace("alexa", "af")
}

/// The known fluorochrome a label names (the longest match), with its emission maximum.
pub fn match_fluor(label: &str) -> Option<(&'static str, u32)> {
    let l = squash(label);
    EMISSION.iter().filter(|(f, _)| l.contains(&squash(f))).max_by_key(|(f, _)| squash(f).len()).copied()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub a: String,
    pub b: String,
    pub fluor_a: &'static str,
    pub fluor_b: &'static str,
    pub em_a: u32,
    pub em_b: u32,
}

/// Each channel's dye (from its name, else its marker label) and the pairs within `nm` of each other, closest first.
pub fn conflicts(channels: &[(String, Option<String>)], nm: u32) -> (Vec<(String, &'static str, u32)>, Vec<Conflict>) {
    // one entry per DETECTOR: its -A, -H and -W channels (and the compensated copy) are one dye, and comparing them
    // reported "12 pairs within 30 nm, 0 nm apart" on a single-colour panel
    let base = |c: &str| -> String {
        let c = c.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(c);
        c.strip_suffix("-A").or_else(|| c.strip_suffix("-H")).or_else(|| c.strip_suffix("-W")).unwrap_or(c).to_string()
    };
    let mut seen = std::collections::HashSet::new();
    let mut chosen: Vec<&(String, Option<String>)> = channels.iter().filter(|(c, _)| c.starts_with(crate::sample::COMP_PREFIX)).collect();
    chosen.extend(channels.iter().filter(|(c, _)| c.ends_with("-A") && !c.starts_with(crate::sample::COMP_PREFIX)));
    chosen.extend(channels.iter().filter(|(c, _)| !c.ends_with("-A") && !c.starts_with(crate::sample::COMP_PREFIX)));
    let matched: Vec<(String, &'static str, u32)> = chosen
        .into_iter()
        .filter(|(c, _)| seen.insert(base(c)))
        .filter_map(|(c, marker)| match_fluor(c).or_else(|| marker.as_deref().and_then(match_fluor)).map(|(f, e)| (c.clone(), f, e)))
        .collect();
    let mut out = Vec::new();
    for i in 0..matched.len() {
        for j in i + 1..matched.len() {
            let (a, b) = (&matched[i], &matched[j]);
            if a.2.abs_diff(b.2) <= nm {
                out.push(Conflict { a: a.0.clone(), b: b.0.clone(), fluor_a: a.1, fluor_b: b.1, em_a: a.2, em_b: b.2 });
            }
        }
    }
    out.sort_by_key(|c| c.em_a.abs_diff(c.em_b));
    (matched, out)
}

/// The largest measured spillovers of a matrix: `(from, into, fraction)`, above `min`, largest first.
pub fn measured(m: &CompInfo, min: f64) -> Vec<(String, String, f64)> {
    let n = m.detectors.len();
    let mut v: Vec<(String, String, f64)> = (0..n).flat_map(|i| (0..n).filter(move |&j| j != i).map(move |j| (i, j))).filter(|&(i, j)| m.spill[i * n + j] >= min).map(|(i, j)| (m.detectors[i].clone(), m.detectors[j].clone(), m.spill[i * n + j])).collect();
    v.sort_by(|a, b| b.2.total_cmp(&a.2));
    v
}

/// The whole check as text (the dialog and the agents' `check_panel` command).
pub fn report(channels: &[(String, Option<String>)], matrix: Option<&CompInfo>) -> String {
    let (matched, conf) = conflicts(channels, 30);
    let mut out = format!("{} channel(s) matched to known fluorochromes", matched.len());
    if !matched.is_empty() {
        out.push_str(&format!(": {}", matched.iter().map(|(c, f, e)| format!("{c} = {f} ({e} nm)")).collect::<Vec<_>>().join(", ")));
    }
    out.push_str(".\n");
    if conf.is_empty() {
        out.push_str("No two dyes emit within 30 nm of each other.\n");
    } else {
        out.push_str(&format!("{} pair(s) emit within 30 nm (likely spillover):\n", conf.len()));
        for c in &conf {
            out.push_str(&format!("  {} ({}, {} nm) and {} ({}, {} nm): {} nm apart\n", c.a, c.fluor_a, c.em_a, c.b, c.fluor_b, c.em_b, c.em_a.abs_diff(c.em_b)));
        }
    }
    match matrix {
        Some(m) if m.is_identity() => out.push_str(&format!("The matrix ({}) is the identity: it records no spillover, so nothing can be measured from it. Compute one from single-stain controls.
", m.source)),
        Some(m) => {
            let top = measured(m, 0.10);
            if top.is_empty() {
                out.push_str(&format!("Measured ({}): no dye spills more than 10 % into another detector.\n", m.source));
            } else {
                out.push_str(&format!("Measured ({}), spillover above 10 %:\n", m.source));
                for (a, b, v) in top.iter().take(12) {
                    out.push_str(&format!("  {a} into {b}: {:.1} %\n", 100.0 * v));
                }
            }
        }
        None => out.push_str("No spillover matrix to measure against (apply compensation, or use a file with $SPILLOVER).\n"),
    }
    if !conf.is_empty() {
        out.push_str("Run single-stain controls for these dyes, or put markers that are co-expressed on dyes further apart.");
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tandems_are_not_read_as_their_donor_and_a_channel_counts_once() {
        assert_eq!(match_fluor("PE-Cy7-A").map(|f| f.0), Some("PE-Cy7"));
        assert_eq!(match_fluor("APC-Cy7-A").map(|f| f.0), Some("APC-Cy7"));
        assert_eq!(match_fluor("PE-A").map(|f| f.0), Some("PE"));
        assert_eq!(match_fluor("Alexa Fluor 700-A").map(|f| f.0).map(|f| f.ends_with("700")), Some(true));
        assert_eq!(match_fluor("FSC-A"), None);
        let ch = |c: &str, m: Option<&str>| (c.to_string(), m.map(str::to_string));
        let (matched, conf) = conflicts(&[ch("FITC-A", Some("FITC")), ch("FL2-A", Some("PE")), ch("PE-Cy7-A", None), ch("APC-Cy7-A", None), ch("FSC-A", None)], 30);
        assert_eq!(matched.len(), 4, "the marker label names a dye when the channel does not");
        assert_eq!(conf.len(), 1, "only PE-Cy7 and APC-Cy7 (both 780 nm), never a channel with itself: {conf:?}");
        assert_eq!((conf[0].fluor_a, conf[0].fluor_b), ("PE-Cy7", "APC-Cy7"));
    }

    #[test]
    fn the_report_lists_measured_spillover_when_a_matrix_is_there() {
        let m = CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, 0.18, 0.02, 1.0], source: "embedded $SPILLOVER".into() };
        let r = report(&[("FITC-A".into(), None), ("PE-A".into(), None)], Some(&m));
        assert!(r.contains("FITC-A into PE-A: 18.0 %") && !r.contains("PE-A into FITC-A"), "{r}");
        assert!(report(&[], None).contains("No spillover matrix"));
        let id = CompInfo::identity(vec!["FITC-A".into(), "PE-A".into()]);
        assert!(report(&[], Some(&id)).contains("is the identity"), "an identity matrix is not evidence of a clean panel");
    }

    #[test]
    fn a_detector_counts_once_whatever_it_records() {
        // FITC-A / -H / -W, a compensated copy, Qdot 655 and AmCyan: one entry per detector (was 12 pairs at 0 nm);
        // the one conflict left is real — FITC spilled 260 % into AmCyan on the WGA blood data
        let ch: Vec<(String, Option<String>)> = ["FITC-A", "FITC-H", "FITC-W", "Comp-FITC-A", "Qdot 655-A", "Qdot 655-H", "AmCyan-A"].iter().map(|c| (c.to_string(), None)).collect();
        let (matched, conf) = conflicts(&ch, 30);
        assert_eq!(matched.len(), 3, "{matched:?}");
        assert_eq!(conf.len(), 1, "{conf:?}");
        assert_eq!((conf[0].fluor_a, conf[0].fluor_b), ("FITC", "AmCyan"));
    }
}
