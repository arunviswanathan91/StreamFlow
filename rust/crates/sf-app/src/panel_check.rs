//! Panel spectral check (the old app's differentiator #19): match each channel to a fluorochrome by its name or
//! marker label, flag dye pairs likely to spill into each other, and, when the sample carries a spillover matrix,
//! list the pairs that actually spill most and the coefficients the dyes' physics rules out.
//!
//! Two sources of dye facts:
//! * the user's **dye library** ([`crate::dye_library`]), when it has the dye: its spectra give a predicted
//!   similarity on a generic five-laser instrument ([`sf_core::dyelib::similarity`]); a pair at 0.70 or more is
//!   flagged, 0.90 or more is "nearly identical";
//! * otherwise the **built-in table** below (manufacturers' published peaks and the lasers that excite each dye):
//!   a pair is flagged when the emission peaks are within 30 nm AND the two share an exciting laser. Peak distance
//!   alone flagged PE-Cy7 against APC-Cy7, which any cytometer separates by laser (ALTRA-3).
//!
//! A label matches the LONGEST known name it contains ("PE-Cy7-A" is PE-Cy7, not PE), and each detector counts once.

use crate::sample::CompInfo;
use sf_core::dyelib::{self, Dye, DyeLibrary};

/// A fluorochrome of the built-in table: published excitation and emission maxima (nm) and the laser lines
/// (355, 405, 488, 561, 640) that excite it usefully.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fluor {
    pub name: &'static str,
    pub ex: u32,
    pub em: u32,
    pub lasers: &'static [u32],
}

const fn f(name: &'static str, ex: u32, em: u32, lasers: &'static [u32]) -> Fluor {
    Fluor { name, ex, em, lasers }
}

const UV: &[u32] = &[355];
const V: &[u32] = &[405];
const B: &[u32] = &[488];
const YG: &[u32] = &[488, 561];
const YGO: &[u32] = &[561];
const R: &[u32] = &[640];

/// The built-in table: common reagents of BD, BioLegend, Thermo Fisher and Cytek panels.
pub const FLUORS: &[Fluor] = &[
    f("FITC", 494, 519, B),
    f("AlexaFluor488", 495, 519, B),
    f("BB515", 490, 515, B),
    f("CFSE", 492, 517, B),
    f("GFP", 488, 509, B),
    f("PE", 565, 578, YG),
    f("PE-CF594", 565, 612, YG),
    f("PE-Dazzle594", 566, 610, YG),
    f("PE-TexasRed", 565, 615, YG),
    f("PE-Cy5", 565, 667, YG),
    f("PE-Cy5.5", 565, 695, YG),
    f("PE-Cy7", 565, 778, YG),
    f("PerCP", 482, 678, B),
    f("PerCP-Cy5.5", 482, 695, B),
    f("PerCP-eFluor710", 482, 710, B),
    f("BB700", 485, 694, B),
    f("APC", 650, 660, R),
    f("AlexaFluor647", 650, 668, R),
    f("AlexaFluor700", 696, 719, R),
    f("APC-R700", 652, 704, R),
    f("APC-Cy7", 650, 785, R),
    f("APC-H7", 650, 785, R),
    f("APC-Fire750", 650, 787, R),
    f("APC-Fire810", 650, 810, R),
    f("eFluor780", 633, 780, R),
    f("BV421", 407, 421, V),
    f("PacificBlue", 401, 452, V),
    f("eFluor450", 405, 450, V),
    f("BV480", 436, 478, V),
    f("BV510", 405, 510, V),
    f("FVS510", 405, 510, V),
    f("ZombieAqua", 405, 516, V),
    f("PacificOrange", 400, 551, V),
    f("BV570", 407, 570, V),
    f("BV605", 407, 603, V),
    f("BV650", 407, 645, V),
    f("BV711", 407, 711, V),
    f("BV750", 407, 750, V),
    f("BV785", 407, 785, V),
    f("AmCyan", 458, 489, &[405, 488]),
    f("BUV395", 348, 395, UV),
    f("BUV496", 348, 496, UV),
    f("BUV563", 348, 563, UV),
    f("BUV615", 348, 615, UV),
    f("BUV661", 348, 661, UV),
    f("BUV737", 348, 737, UV),
    f("BUV805", 348, 805, UV),
    f("DAPI", 358, 461, &[355, 405]),
    f("PI", 535, 617, YG),
    f("7-AAD", 546, 647, YG),
    f("AlexaFluor532", 532, 554, YG),
    f("AlexaFluor594", 590, 617, YGO),
    f("mCherry", 587, 610, YGO),
    f("tdTomato", 554, 581, YG),
    f("Qdot605", 350, 605, &[355, 405]),
    f("Qdot655", 350, 655, &[355, 405]),
    f("Qdot705", 350, 705, &[355, 405]),
];

/// The built-in dye a label names (the longest match).
pub fn match_builtin(label: &str) -> Option<&'static Fluor> {
    let l = dyelib::squash(&base(label));
    FLUORS.iter().filter(|x| l.contains(&dyelib::squash(x.name))).max_by_key(|x| dyelib::squash(x.name).len())
}

/// The built-in dye a label names, with its emission maximum.
pub fn match_fluor(label: &str) -> Option<(&'static str, u32)> {
    match_builtin(label).map(|x| (x.name, x.em))
}

/// The marker written into a channel's own name, as FlowJo/FlowKit exports do when `$PnS` is empty:
/// "CD8 PerCP-Cy55 FLR-A" -> "CD8". The marker is the words before the first word that is a dye, and only when those
/// words are not a dye themselves ("Aqua Amine FLR-A", "FITC-A" and "PE-Cy7-A" carry no marker).
pub fn marker_in_name(name: &str) -> Option<String> {
    if is_scatter_or_time(name) {
        return None;
    }
    let words: Vec<&str> = name.split_whitespace().collect();
    let i = (1..words.len()).find(|&i| match_fluor(words[i]).is_some())?;
    let head = words[..i].join(" ");
    (match_fluor(&head).is_none()).then_some(head)
}

fn is_scatter_or_time(c: &str) -> bool {
    let u = sf_core::paramclass::upper_name(c);
    ["FSC", "SSC", "TIME", "EVENT", "WIDTH"].iter().any(|p| u.starts_with(p))
}

/// A channel matched to a dye.
#[derive(Debug, Clone, PartialEq)]
pub struct Matched {
    pub channel: String,
    pub dye: String,
    pub ex: Option<u32>,
    pub em: u32,
    /// The laser lines that excite it (the built-in table's, or from the library's curve: its own laser and any
    /// generic laser giving 20 % or more of its excitation).
    pub lasers: Vec<u32>,
    /// The library record, when the dye came from the library.
    pub record: Option<Dye>,
}

impl Matched {
    pub fn from_library(&self) -> bool {
        self.record.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub a: String,
    pub b: String,
    pub fluor_a: String,
    pub fluor_b: String,
    pub em_a: u32,
    pub em_b: u32,
    /// Predicted spectral similarity when both dyes have library spectra.
    pub similarity: Option<f64>,
    /// The lasers both are excited by (the reason for a peak-distance conflict).
    pub shared_lasers: Vec<u32>,
}

impl Conflict {
    /// One line saying why the pair is flagged.
    pub fn why(&self) -> String {
        match self.similarity {
            Some(s) => format!("similarity {s:.2}{} (predicted from the dyes' spectra), peaks {} nm apart", if s >= NEAR_IDENTICAL { ", nearly identical" } else { "" }, self.em_a.abs_diff(self.em_b)),
            None => format!(
                "{} nm apart, both excited by the {} nm laser{}",
                self.em_a.abs_diff(self.em_b),
                self.shared_lasers.iter().map(u32::to_string).collect::<Vec<_>>().join(" and "),
                if self.shared_lasers.len() > 1 { "s" } else { "" }
            ),
        }
    }
}

/// Library similarity at or above which a pair is flagged.
pub const SIMILAR: f64 = 0.70;
/// ... and called nearly identical.
pub const NEAR_IDENTICAL: f64 = 0.90;

fn library_match(lib: &DyeLibrary, channel: &str, marker: Option<&str>) -> Option<Dye> {
    lib.match_label(channel).or_else(|| marker.and_then(|m| lib.match_label(m))).filter(|d| d.em_max_nm.is_some()).cloned()
}

fn lasers_of(d: &Dye) -> Vec<u32> {
    let mut v: Vec<u32> = dyelib::GENERIC_LASERS.iter().filter(|&&l| d.relative_excitation(l).map_or(false, |r| r >= 0.2)).map(|&l| l as u32).collect();
    if let Some(l) = d.laser_nm {
        let l = l.round() as u32;
        if !v.iter().any(|x| x.abs_diff(l) <= 10) {
            v.push(l);
        }
    }
    v.sort_unstable();
    v
}

/// Lasers within 10 nm count as the same line (488 and 490 do; a 532 nm laser and 561 do not).
fn shared(a: &[u32], b: &[u32]) -> Vec<u32> {
    a.iter().copied().filter(|x| b.iter().any(|y| x.abs_diff(*y) <= 10)).collect()
}

fn base(c: &str) -> String {
    let c = c.strip_prefix("FJComp-").or_else(|| c.strip_prefix(crate::sample::COMP_PREFIX)).unwrap_or(c);
    c.strip_suffix("-A").or_else(|| c.strip_suffix("-H")).or_else(|| c.strip_suffix("-W")).unwrap_or(c).to_string()
}

/// Each channel's dye (from its name, else its marker label; the library first when given) and the pairs likely
/// to spill into each other, most alike first.
pub fn conflicts(channels: &[(String, Option<String>)], nm: u32, lib: Option<&DyeLibrary>) -> (Vec<Matched>, Vec<Conflict>) {
    // one entry per DETECTOR: its -A, -H and -W channels (and the compensated copy) are one dye, and comparing them
    // reported "12 pairs within 30 nm, 0 nm apart" on a single-colour panel
    let compd = |c: &str| c.starts_with(crate::sample::COMP_PREFIX) || c.starts_with("FJComp-");
    let mut seen = std::collections::HashSet::new();
    let mut chosen: Vec<&(String, Option<String>)> = channels.iter().filter(|(c, _)| compd(c)).collect();
    chosen.extend(channels.iter().filter(|(c, _)| c.ends_with("-A") && !compd(c)));
    chosen.extend(channels.iter().filter(|(c, _)| !c.ends_with("-A") && !compd(c)));
    let lib = lib.filter(|l| !l.is_empty());
    let matched: Vec<Matched> = chosen
        .into_iter()
        .filter(|(c, _)| !is_scatter_or_time(&base(c)))
        .filter(|(c, _)| seen.insert(base(c)))
        .filter_map(|(c, marker)| {
            if let Some(d) = lib.and_then(|l| library_match(l, c, marker.as_deref())) {
                return Some(Matched { channel: c.clone(), dye: d.name.clone(), ex: d.ex_max_nm.map(|x| x.round() as u32), em: d.em_max_nm.unwrap().round() as u32, lasers: lasers_of(&d), record: Some(d) });
            }
            match_builtin(c).or_else(|| marker.as_deref().and_then(match_builtin)).map(|x| Matched { channel: c.clone(), dye: x.name.to_string(), ex: Some(x.ex), em: x.em, lasers: x.lasers.to_vec(), record: None })
        })
        .collect();
    let sigs: Vec<Option<Vec<f64>>> = matched.iter().map(|m| m.record.as_ref().and_then(dyelib::generic_signature)).collect();
    let mut out = Vec::new();
    for i in 0..matched.len() {
        for j in i + 1..matched.len() {
            let (a, b) = (&matched[i], &matched[j]);
            let sim = match (&sigs[i], &sigs[j]) {
                (Some(x), Some(y)) => Some(x.iter().zip(y).map(|(p, q)| p * q).sum::<f64>().clamp(0.0, 1.0)),
                _ => None,
            };
            let lasers = shared(&a.lasers, &b.lasers);
            let flag = match sim {
                Some(s) => s >= SIMILAR,
                None => a.em.abs_diff(b.em) <= nm && !lasers.is_empty(),
            };
            if flag {
                out.push(Conflict { a: a.channel.clone(), b: b.channel.clone(), fluor_a: a.dye.clone(), fluor_b: b.dye.clone(), em_a: a.em, em_b: b.em, similarity: sim, shared_lasers: lasers });
            }
        }
    }
    // most alike first: library similarity, then peak distance
    out.sort_by(|x, y| y.similarity.unwrap_or(-1.0).total_cmp(&x.similarity.unwrap_or(-1.0)).then(x.em_a.abs_diff(x.em_b).cmp(&y.em_a.abs_diff(y.em_b))));
    (matched, out)
}

/// The largest measured spillovers of a matrix: `(from, into, fraction)`, above `min`, largest first.
pub fn measured(m: &CompInfo, min: f64) -> Vec<(String, String, f64)> {
    let n = m.detectors.len();
    let mut v: Vec<(String, String, f64)> = (0..n).flat_map(|i| (0..n).filter(move |&j| j != i).map(move |j| (i, j))).filter(|&(i, j)| m.spill[i * n + j] >= min).map(|(i, j)| (m.detectors[i].clone(), m.detectors[j].clone(), m.spill[i * n + j])).collect();
    v.sort_by(|a, b| b.2.total_cmp(&a.2));
    v
}

/// A spillover coefficient the dyes' physics rules out.
#[derive(Debug, Clone, PartialEq)]
pub struct Implausible {
    pub from: String,
    pub into: String,
    pub value: f64,
    pub reason: String,
}

/// Coefficients of at least `min` (e.g. 0.05) that the two detectors' dyes cannot produce (ALTRA-8):
/// * the receiving detector's dye emits well BELOW the spilling dye's excitation peak: a dye cannot emit at a
///   shorter wavelength than it absorbs (no anti-Stokes emission in practice);
/// * with library spectra, the spilling dye's predicted share at that detector (its emission at the receiving dye's
///   peak times its excitation by the receiving detector's laser) is under 0.5 %.
///
/// Such a number usually means a control assigned to the wrong detector, an autofluorescent or mislabelled
/// control, or a matrix written for another panel.
pub fn implausible(m: &CompInfo, matched: &[Matched], min: f64) -> Vec<Implausible> {
    let dye_of = |det: &str| matched.iter().find(|x| base(&x.channel) == base(det));
    let n = m.detectors.len();
    let mut out = Vec::new();
    for i in 0..n {
        for j in (0..n).filter(|&j| j != i) {
            let v = m.spill[i * n + j];
            if !(v >= min) {
                continue;
            }
            let (Some(a), Some(b)) = (dye_of(&m.detectors[i]), dye_of(&m.detectors[j])) else { continue };
            if a.dye == b.dye {
                continue;
            }
            let reason = if let Some(ex) = a.ex.filter(|ex| b.em + 20 < *ex) {
                Some(format!("{} ({}) emits at {} nm, below {}'s excitation peak at {ex} nm: a dye cannot emit at a shorter wavelength than it absorbs", m.detectors[j], b.dye, b.em, a.dye))
            } else if let (Some(ra), Some(&laser)) = (&a.record, b.lasers.first().filter(|_| b.lasers.len() == 1)) {
                dyelib::predicted_share(ra, b.em as f64, laser as f64)
                    .filter(|s| *s < 0.005)
                    .map(|s| format!("{}'s spectra predict {:.2} % in {} ({} nm on the {laser} nm laser)", a.dye, 100.0 * s, m.detectors[j], b.em))
            } else {
                None
            };
            if let Some(reason) = reason {
                out.push(Implausible { from: m.detectors[i].clone(), into: m.detectors[j].clone(), value: v, reason });
            }
        }
    }
    out.sort_by(|a, b| b.value.total_cmp(&a.value));
    out
}

/// The whole check as text (the dialog and the agents' `check_panel` command).
pub fn report(channels: &[(String, Option<String>)], matrix: Option<&CompInfo>, lib: Option<&DyeLibrary>) -> String {
    let lib = lib.filter(|l| !l.is_empty());
    let (matched, conf) = conflicts(channels, 30, lib);
    let mut out = format!("{} channel(s) matched to known fluorochromes", matched.len());
    if !matched.is_empty() {
        out.push_str(&format!(": {}", matched.iter().map(|x| format!("{} = {} ({} nm)", x.channel, x.dye, x.em)).collect::<Vec<_>>().join(", ")));
    }
    out.push_str(".\n");
    match lib {
        Some(l) => out.push_str(&format!("{}; {} of the {} matched from it, the rest from the built-in table.\n", l.summary(), matched.iter().filter(|x| x.from_library()).count(), matched.len())),
        None => out.push_str("Dye facts from the built-in table (no dye library loaded).\n"),
    }
    if conf.is_empty() {
        out.push_str("No two dyes are likely to spill into each other (judged by spectral similarity where the library has both dyes' spectra, else by emission within 30 nm on a shared laser).\n");
    } else {
        out.push_str(&format!("{} pair(s) likely to spill into each other:\n", conf.len()));
        for c in &conf {
            out.push_str(&format!("  {} ({}, {} nm) and {} ({}, {} nm): {}\n", c.a, c.fluor_a, c.em_a, c.b, c.fluor_b, c.em_b, c.why()));
        }
    }
    match matrix {
        Some(m) if m.is_identity() => out.push_str(&format!("The matrix ({}) is the identity: it records no spillover, so nothing can be measured from it. Compute one from single-stain controls.\n", m.source)),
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
            let bad = implausible(m, &matched, 0.05);
            if !bad.is_empty() {
                out.push_str(&format!("{} coefficient(s) of 5 % or more that the dyes cannot produce (check the control assignment and the matrix):\n", bad.len()));
                for x in bad.iter().take(12) {
                    out.push_str(&format!("  {} into {}: {:.1} % ({})\n", x.from, x.into, 100.0 * x.value, x.reason));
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
    fn a_marker_written_into_the_channel_name_is_read() {
        // the FlowKit 8-colour file's $PnN (no $PnS)
        for (n, want) in [("CD8 PerCP-Cy55 FLR-A", Some("CD8")), ("TNFa FITC FLR-A", Some("TNFa")), ("CD3 APC-H7 FLR-A", Some("CD3")), ("CD107a PE FLR-A", Some("CD107a")), ("IL2 BV421 FLR-A", Some("IL2")), ("Aqua Amine FLR-A", None), ("FITC-A", None), ("PE-Cy7-A", None), ("FSC-A", None), ("Time", None)] {
            assert_eq!(marker_in_name(n).as_deref(), want, "{n}");
        }
    }

    fn ch(c: &str, m: Option<&str>) -> (String, Option<String>) {
        (c.to_string(), m.map(str::to_string))
    }

    #[test]
    fn tandems_are_not_read_as_their_donor_and_a_channel_counts_once() {
        assert_eq!(match_fluor("PE-Cy7-A").map(|f| f.0), Some("PE-Cy7"));
        assert_eq!(match_fluor("APC-Cy7-A").map(|f| f.0), Some("APC-Cy7"));
        assert_eq!(match_fluor("PE-A").map(|f| f.0), Some("PE"));
        assert_eq!(match_fluor("PerCP-Cy5.5-A").map(|f| f.0), Some("PerCP-Cy5.5"));
        assert_eq!(match_fluor("Alexa Fluor 700-A").map(|f| f.0).map(|f| f.ends_with("700")), Some(true));
        assert_eq!(match_fluor("FSC-A"), None);
        let (matched, conf) = conflicts(&[ch("FITC-A", Some("FITC")), ch("FL2-A", Some("PE")), ch("PE-Cy7-A", None), ch("APC-Cy7-A", None), ch("FSC-A", None)], 30, None);
        assert_eq!(matched.len(), 4, "the marker label names a dye when the channel does not");
        // ALTRA-3: PE-Cy7 (blue / yellow-green laser) and APC-Cy7 (red laser) both emit near 780 nm but are separated by laser
        assert!(conf.is_empty(), "{conf:?}");
    }

    #[test]
    fn the_eight_dyes_altra3_missed_are_known() {
        for d in ["BUV496", "BUV563", "BUV661", "BUV805", "BV480", "BV750", "BV786", "FVS510"] {
            assert!(match_builtin(&format!("FJComp-{d}-A")).is_some(), "{d}");
        }
        assert_eq!(match_builtin("BV786-A").map(|x| x.name), Some("BV785"), "BD's BV786 is BioLegend's BV785");
    }

    #[test]
    fn the_report_lists_measured_spillover_when_a_matrix_is_there() {
        let m = CompInfo { detectors: vec!["FITC-A".into(), "PE-A".into()], spill: vec![1.0, 0.18, 0.02, 1.0], source: "embedded $SPILLOVER".into() };
        let r = report(&[("FITC-A".into(), None), ("PE-A".into(), None)], Some(&m), None);
        assert!(r.contains("FITC-A into PE-A: 18.0 %") && !r.contains("PE-A into FITC-A"), "{r}");
        assert!(r.contains("built-in table"), "{r}");
        assert!(report(&[], None, None).contains("No spillover matrix"));
        let id = CompInfo::identity(vec!["FITC-A".into(), "PE-A".into()]);
        assert!(report(&[], Some(&id), None).contains("is the identity"), "an identity matrix is not evidence of a clean panel");
    }

    #[test]
    fn a_detector_counts_once_whatever_it_records() {
        // FITC-A / -H / -W, a compensated copy, Qdot 655 and AmCyan: one entry per detector (was 12 pairs at 0 nm);
        // the one conflict left is real: FITC spilled 260 % into AmCyan on the WGA blood data (AmCyan is excited by
        // 488 nm too, so they share a laser)
        let ch: Vec<(String, Option<String>)> = ["FITC-A", "FITC-H", "FITC-W", "Comp-FITC-A", "Qdot 655-A", "Qdot 655-H", "AmCyan-A"].iter().map(|c| (c.to_string(), None)).collect();
        let (matched, conf) = conflicts(&ch, 30, None);
        assert_eq!(matched.len(), 3, "{matched:?}");
        assert_eq!(conf.len(), 1, "{conf:?}");
        assert_eq!((conf[0].fluor_a.as_str(), conf[0].fluor_b.as_str()), ("FITC", "AmCyan"));
        assert!(conf[0].why().contains("488 nm laser"), "{}", conf[0].why());
    }

    #[test]
    fn an_impossible_coefficient_is_flagged() {
        // ALTRA-8: a red dye "spilling" 154 % into a violet detector
        let m = CompInfo {
            detectors: vec!["BV421-A".into(), "APC-A".into(), "FITC-A".into(), "PE-A".into()],
            spill: vec![1.0, 0.0, 0.0, 0.0, 1.54, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.20, 0.0, 0.0, 0.03, 1.0],
            source: "test".into(),
        };
        let chans: Vec<(String, Option<String>)> = m.detectors.iter().map(|d| (d.clone(), None)).collect();
        let (matched, _) = conflicts(&chans, 30, None);
        let bad = implausible(&m, &matched, 0.05);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert_eq!((bad[0].from.as_str(), bad[0].into.as_str()), ("APC-A", "BV421-A"));
        assert!(bad[0].reason.contains("shorter wavelength"), "{}", bad[0].reason);
        let r = report(&chans, Some(&m), None);
        assert!(r.contains("cannot produce") && r.contains("APC-A into BV421-A: 154.0 % ("), "{r}");
        // FITC into PE (20 %) is ordinary spillover and is not flagged
        assert!(!r.contains("FITC-A into PE-A: 20.0 % ("), "{r}");
    }

    fn gauss(c: f64, sd: f64) -> Vec<(f64, f64)> {
        (300..=850).map(|x| (x as f64, (-((x as f64) - c).powi(2) / (2.0 * sd * sd)).exp())).collect()
    }

    fn lib_dye(name: &str, ex: f64, em: f64, laser: f64) -> Dye {
        Dye {
            name: name.into(),
            aliases: vec![],
            ex_max_nm: Some(ex),
            em_max_nm: Some(em),
            laser_nm: Some(laser),
            filter: None,
            brightness: Some(3),
            stain_index: None,
            tandem: None,
            excitation: gauss(ex, 25.0),
            emission: gauss(em, 20.0),
            excitation_is_absorption: false,
            source: "test.json".into(),
            note: None,
        }
    }

    #[test]
    fn the_library_judges_pairs_by_similarity() {
        let lib = DyeLibrary::from_dyes(vec![lib_dye("FITC", 495.0, 519.0, 488.0), lib_dye("BB515", 490.0, 515.0, 488.0), lib_dye("APC", 650.0, 660.0, 640.0), lib_dye("Super Dye 777", 400.0, 777.0, 405.0)]);
        let chans = vec![ch("FITC-A", None), ch("BB515-A", None), ch("APC-A", None), ch("V780-A", Some("CD4 Super Dye 777")), ch("PE-A", None)];
        let (matched, conf) = conflicts(&chans, 30, Some(&lib));
        assert_eq!(matched.len(), 5);
        assert_eq!(matched.iter().filter(|m| m.from_library()).count(), 4, "PE is not in the library: built-in");
        assert!(matched.iter().any(|m| m.dye == "Super Dye 777"), "a dye only the library knows, from the marker label");
        assert_eq!(conf.len(), 1, "{conf:?}");
        assert!(conf[0].similarity.unwrap() > NEAR_IDENTICAL && conf[0].why().contains("nearly identical"), "{}", conf[0].why());
        let r = report(&chans, None, Some(&lib));
        assert!(r.contains("4 of the 5 matched from it"), "{r}");
    }
}

