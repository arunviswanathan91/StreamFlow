//! A marker's positive/negative threshold set against CONTROLS rather than against the pooled data: the logic
//! behind the "From controls…" window of the Discovery screens (the old app's PositivityDialog).
//!
//! Every control is read in the same population and the same transform as the pooled map, so a threshold set
//! here means the same thing as the map's marker values. A negative control (unstained or FMO) is required:
//! it is what says where "negative" ends. A single stain is optional; it shows where the positives sit and is
//! what the split methods (Otsu, Yen, ...) are run on. An Otsu split of the stained samples themselves is NOT
//! a control-derived threshold, so the pooled samples are only drawn for comparison, never thresholded.

use crate::embed::FeatureTransform;
use crate::session::Session;
use sf_core::threshold::{self, ThresholdMethod};
use sf_gating::GateTree;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Ignore,
    SingleStain,
    Unstained,
    Fmo,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Ignore, Role::SingleStain, Role::Unstained, Role::Fmo];
    pub fn label(self) -> &'static str {
        match self {
            Role::Ignore => "—",
            Role::SingleStain => "Single stain",
            Role::Unstained => "Unstained",
            Role::Fmo => "FMO",
        }
    }
    pub fn is_negative(self) -> bool {
        matches!(self, Role::Unstained | Role::Fmo)
    }
}

fn tokens(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_string).collect()
}

/// The fully stained tube made as the FMOs' reference: "PBMC multicolor for FMOs", "Full stain for FMO", and
/// "activated PBMC multi for FMOCD69 and CD83" (the full stain for two FMO tubes, the FMO word run into a marker).
pub fn is_fmo_reference_name(name: &str) -> bool {
    let t = tokens(name.trim_end_matches(".fcs"));
    t.iter().any(|x| x == "fmos") || t.windows(2).any(|w| w[0] == "for" && w[1].starts_with("fmo"))
}

/// An FMO tube by its name: "FMO CD25", "CD4 FMO", "CD197FMO", "FMOCD25". A full stain named for the FMOs ("PBMC
/// multicolor for FMOs") is the stained reference the FMOs are compared with, not an FMO (validation B-1).
pub fn is_fmo_name(name: &str) -> bool {
    if is_fmo_reference_name(name) {
        return false;
    }
    tokens(name.trim_end_matches(".fcs")).iter().any(|x| x == "fmo" || (x.len() > 3 && (x.ends_with("fmo") || (x.starts_with("fmo") && x != "fmos"))))
}

/// Words in a file name that say how it was exported, not what it holds.
fn export_word(w: &str) -> bool {
    let l = w.to_ascii_lowercase();
    let well = l.len() <= 3 && l.starts_with(|c: char| ('a'..='p').contains(&c)) && l.len() > 1 && l[1..].chars().all(|c| c.is_ascii_digit());
    well || l.chars().all(|c| c.is_ascii_digit())
        || [
            "unmixed", "raw", "ref", "reference", "comp", "compensated", "uncompensated", "spill", "spillover", "export", "exported", "concat", "concatenated", "clean", "cleaned", "sample", "tube", "control", "ctrl", "stain", "stained", "fcs",
            "fmo", "fmos", "minus", "one", "for",
        ]
        .contains(&l.as_str())
}

/// The marker an FMO tube leaves out, as its name says (validation B-2: "FMO CD25_Unmixed" is CD25, not
/// "Unmixed"). The word next to "FMO" (after it, else before it), skipping nothing but never taking an export
/// word, a number or a well; a phrase of up to three words there that names one of the panel's markers (`panel`,
/// the files' $PnS labels) wins and is given as the panel spells it: "FMO live dead_Unmixed" -> "live dead".
pub fn fmo_marker(name: &str, panel: &[String]) -> Option<String> {
    if !is_fmo_name(name) {
        return None;
    }
    let norm = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    let words: Vec<&str> = name.trim_end_matches(".fcs").split(|c: char| c == '_' || c == ' ').filter(|w| !w.is_empty()).collect();
    let f = words.iter().position(|w| is_fmo_name(w))?;
    let w = words[f];
    let l = w.to_ascii_lowercase();
    // the marker written onto the word: "CD197FMO", "FMOCD25", "CD4-FMO", "CD25-FMO-stain" (text after FMO first,
    // else before it, either side without export words). `l` is `w` with ASCII letters lowered, byte for byte, so
    // the place of the ASCII "fmo" in `l` is a character boundary in `w`.
    if l != "fmo" {
        if let Some(i) = l.find("fmo") {
            let sep = |c: char| !c.is_ascii_alphanumeric();
            let after: Vec<&str> = w[i + 3..].split(sep).filter(|t| !t.is_empty()).take_while(|t| !export_word(t)).collect();
            let mut before: Vec<&str> = w[..i].split(sep).filter(|t| !t.is_empty()).rev().take_while(|t| !export_word(t)).collect();
            before.reverse();
            let rest = if !after.is_empty() { after.join("-") } else { before.join("-") };
            if !rest.is_empty() {
                return Some(panel.iter().find(|m| norm(m) == norm(&rest)).cloned().unwrap_or(rest));
            }
        }
    }
    let after: Vec<&str> = words[f + 1..].iter().copied().take_while(|w| !export_word(w)).take(3).collect();
    let before: Vec<&str> = words[..f].iter().rev().copied().take_while(|w| !export_word(w)).take(3).collect();
    for (side, forward) in [(&after, true), (&before, false)] {
        for k in (1..=side.len()).rev() {
            let mut phrase: Vec<&str> = side[..k].to_vec();
            if !forward {
                phrase.reverse();
            }
            let p = norm(&phrase.join(""));
            if let Some(m) = panel.iter().find(|m| !p.is_empty() && norm(m) == p) {
                return Some(m.clone());
            }
        }
    }
    after.first().or(before.first()).map(|w| w.to_string())
}

/// Guess each sample's role from its file name, for one marker. Unstained tubes are recognised by name. An FMO
/// tube is only taken for THIS marker when its name mentions the marker (`FMO CD25`), or when it is the only FMO
/// tube; other FMO tubes leave out a different colour and stay unassigned. Single stains are not guessed (their
/// names rarely say which marker they carry); the user marks them.
pub fn guess_roles(names: &[String], marker: Option<&str>) -> Vec<Role> {
    let toks: Vec<Vec<String>> = names.iter().map(|n| tokens(n.trim_end_matches(".fcs"))).collect();
    let fmo: Vec<bool> = names.iter().map(|n| is_fmo_name(n)).collect();
    let n_fmo = fmo.iter().filter(|&&f| f).count();
    let marker_toks = marker.map(tokens).unwrap_or_default();
    let mentions = |i: usize, t: &[String]| {
        !marker_toks.is_empty() && (t.windows(marker_toks.len()).any(|w| w == marker_toks.as_slice()) || fmo_marker(&names[i], &[]).is_some_and(|m| tokens(&m) == marker_toks))
    };
    toks.iter()
        .enumerate()
        .map(|(i, t)| {
            if fmo[i] {
                if mentions(i, t) || n_fmo == 1 {
                    Role::Fmo
                } else {
                    Role::Ignore
                }
            } else if t.iter().any(|x| x.starts_with("unstain") || x == "blank" || x == "negative" || x == "nostain" || x == "unst") {
                Role::Unstained
            } else {
                Role::Ignore
            }
        })
        .collect()
}

/// A file name that says it is a CONTROL TUBE (unstained, blank, FMO, isotype, compensation beads, a single stain):
/// such tubes are left out of a pooled map by default, where they would form islands of their own. The word
/// "control" alone does NOT count: "Control_001" is usually a biological control group, which belongs in the map.
pub fn looks_like_control_tube(name: &str) -> bool {
    let t = tokens(name.trim_end_matches(".fcs"));
    let has = |w: &str| t.iter().any(|x| x == w);
    // "CD197FMO" and "CD48FMO" (no space before FMO) are FMO tubes too; "for FMOs" names the full stain, not a control
    is_fmo_name(name)
        || t.iter().any(|x| x.starts_with("unstain") || x == "blank" || x.starts_with("isotype") || x == "iso" || x == "beads" || x == "bead" || x == "alone" || x == "comp" || x == "compensation")
        || (has("single") && (has("stain") || has("stained") || has("color") || has("colour")))
        || t.windows(2).any(|w| w[0] == "single" && w[1].starts_with("stain"))
        || has("singlestain")
}

/// A control tube: by its name (unstained, FMO, isotype, beads, compensation, "single stain"), or a single-stain
/// tube named after its one dye ("CD45 FITC", "ZOMBIE AL700", "FOX P3 BV421": exactly one of the sample's detectors
/// or a dye read in it is named). The one test every part of the app uses to keep control tubes out of maps, PCA and
/// QC comparisons. A biological "Control" group is not a control tube.
pub fn is_control_sample(s: &crate::sample::LoadedSample) -> bool {
    if looks_like_control_tube(&s.name) {
        return true;
    }
    let dets: Vec<String> = s
        .base_channels()
        .iter()
        .filter(|c| {
            let u = sf_core::paramclass::upper_name(c);
            u.ends_with("-A") && !u.contains("FSC") && !u.contains("SSC") && !u.contains("TIME") && !c.starts_with(crate::sample::COMP_PREFIX)
        })
        .cloned()
        .collect();
    crate::comp_auto::detector_from_name(&s.name, &dets).is_some()
}

/// One control's values on the marker, transformed like the map.
#[derive(Debug, Clone, PartialEq)]
pub struct Trace {
    pub sample: usize,
    pub role: Role,
    pub values: Vec<f64>,
    /// `file · population` the values come from.
    pub source: String,
    /// Said to the user when the control could not be read exactly like the pooled samples.
    pub note: Option<String>,
}

/// Read a control: the events of the population `restrict` (the map's population) in that tube, or all of its events
/// with a note when the tube has no such population; transformed with the map's transform; non-finite dropped.
pub fn control_trace(session: &mut Session, sample: usize, role: Role, channel: &str, restrict: &[String], transform: FeatureTransform) -> Result<Trace, String> {
    let name = session.sample(sample).name.clone();
    if session.sample(sample).channel_index(channel).is_none() {
        return Err(format!("{name} has no channel {channel}"));
    }
    let refs: Vec<&str> = restrict.iter().map(String::as_str).collect();
    let (node, note) = if restrict.is_empty() {
        (GateTree::ROOT, None)
    } else {
        match session.tree(sample).find(&refs) {
            Some(n) => (n, None),
            None => (GateTree::ROOT, Some(format!("{name} has no population '{}': all of its events are used", restrict.join(" ▸ ")))),
        }
    };
    let where_ = if node == GateTree::ROOT { "All Events".to_string() } else { restrict.join(" ▸ ") };
    let values: Vec<f64> = session.population_values(sample, node, channel)?.into_iter().map(|v| transform.apply(v)).filter(|v| v.is_finite()).collect();
    if values.is_empty() {
        return Err(format!("{name} has no events in {where_}"));
    }
    Ok(Trace { sample, role, values, source: format!("{} · {where_}", name.trim_end_matches(".fcs")), note })
}

/// How the Auto button sets the line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Auto {
    /// A split method run on the single stain.
    Split(ThresholdMethod),
    /// This percentile of the negative control (the FMO when there is one, else the unstained tube).
    Percentile(f64),
}

impl Default for Auto {
    fn default() -> Self {
        Auto::Percentile(99.0)
    }
}

/// The negative control the percentile is taken from: an FMO is preferred to an unstained tube, because it carries
/// the spread of every other colour into this channel.
pub fn negative_reference(traces: &[Trace]) -> Option<&Trace> {
    traces.iter().find(|t| t.role == Role::Fmo).or_else(|| traces.iter().find(|t| t.role == Role::Unstained))
}

/// The automatic threshold and a sentence saying what it rests on.
pub fn auto_threshold(traces: &[Trace], how: Auto) -> Result<(f64, String), String> {
    match how {
        Auto::Split(m) => {
            let s = traces.iter().find(|t| t.role == Role::SingleStain).ok_or("mark a single-stain control to split it")?;
            Ok((threshold::threshold(&s.values, m)?, format!("{} split of {}", m.label(), s.source)))
        }
        Auto::Percentile(p) => {
            if !(0.0..=100.0).contains(&p) {
                return Err("the percentile must be between 0 and 100".into());
            }
            let n = negative_reference(traces).ok_or("mark an unstained or FMO control")?;
            let what = if n.role == Role::Fmo { "FMO" } else { "unstained" };
            Ok((sf_core::stats::percentile(&n.values, p), format!("{} percentile of the {what} control {}", ordinal(p), n.source)))
        }
    }
}

fn ordinal(p: f64) -> String {
    if p.fract() != 0.0 {
        return format!("{p}th");
    }
    let n = p as i64;
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// Peak-normalised histogram curves over one shared range (0.2nd to 99.8th percentile of everything drawn, padded
/// 5 %), so the shapes can be compared whatever the event counts. Returns `(lo, hi, curves)`; a curve is the bin
/// centres and heights (0..=1).
pub fn curves(sets: &[&[f64]], bins: usize) -> Option<(f64, f64, Vec<(Vec<f64>, Vec<f64>)>)> {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for s in sets.iter().filter(|s| !s.is_empty()) {
        lo = lo.min(sf_core::stats::percentile(s, 0.2));
        hi = hi.max(sf_core::stats::percentile(s, 99.8));
    }
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    if hi <= lo {
        hi = lo + 1.0;
    }
    let pad = (hi - lo) * 0.05;
    let (lo, hi) = (lo - pad, hi + pad);
    let out = sets
        .iter()
        .map(|s| {
            let (counts, edges) = sf_core::signal::histogram(s, bins, Some((lo, hi)));
            let peak = counts.iter().copied().fold(0.0, f64::max);
            let x = edges.windows(2).map(|e| (e[0] + e[1]) / 2.0).collect();
            let y = counts.iter().map(|c| if peak > 0.0 { c / peak } else { 0.0 }).collect();
            (x, y)
        })
        .collect();
    Some((lo, hi, out))
}

/// Percentage of each trace strictly above the threshold (the Discovery rules call a marker positive when it is
/// greater than the threshold).
pub fn percent_above(values: &[f64], t: f64) -> f64 {
    100.0 * threshold::fraction_above(values, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn roles_are_guessed_from_names_and_an_fmo_must_name_this_marker() {
        let n = names(&["Unstained_001.fcs", "FMO CD25.fcs", "FMO FoxP3.fcs", "Sample 1.fcs", "blank.fcs", "CD25 single.fcs"]);
        assert_eq!(guess_roles(&n, Some("CD25")), vec![Role::Unstained, Role::Fmo, Role::Ignore, Role::Ignore, Role::Unstained, Role::Ignore]);
        // a different marker takes the other FMO; with no marker name neither FMO is guessed (two FMO tubes)
        assert_eq!(guess_roles(&n, Some("FoxP3"))[1..3], [Role::Ignore, Role::Fmo]);
        assert_eq!(guess_roles(&n, None)[1..3], [Role::Ignore, Role::Ignore]);
        // the only FMO tube is taken even when its name does not say which marker
        assert_eq!(guess_roles(&names(&["fmo.fcs", "x.fcs"]), Some("CD4")), vec![Role::Fmo, Role::Ignore]);
        // "CD25" must be a whole token: an FMO for CD250 is not one for CD25
        assert_eq!(guess_roles(&names(&["FMO CD250.fcs", "FMO CD3.fcs"]), Some("CD25")), vec![Role::Ignore, Role::Ignore]);
    }

    #[test]
    fn an_fmo_tube_names_the_marker_it_leaves_out_and_the_full_stain_for_the_fmos_is_not_one() {
        // validation B-1: the full stain of an FMO series is named for the FMOs, and is a stained sample
        for n in ["PBMC multicolor for FMOs_Unmixed.fcs", "Full stain for FMO.fcs", "FMOs reference.fcs", "activated PBMC multi for FMOCD69 and CD83_Unmixed.fcs"] {
            assert!(!is_fmo_name(n) && is_fmo_reference_name(n) && !looks_like_control_tube(n), "{n}");
        }
        for n in ["FMO CD25_Unmixed.fcs", "TREG_CD4 FMO_012.fcs", "TREG_CD197FMO_011.fcs", "FMOCD25.fcs", "fmo.fcs"] {
            assert!(is_fmo_name(n) && looks_like_control_tube(n), "{n}");
        }
        // validation B-2: export suffixes are not the marker; the panel's own spelling wins for multi-word markers
        let panel: Vec<String> = ["CD45", "live dead", "CD3", "HLA-DR", "CD25", "FoxP3"].iter().map(|s| s.to_string()).collect();
        let m = |n: &str| fmo_marker(n, &panel);
        assert_eq!(m("FMO CD25_Unmixed.fcs").as_deref(), Some("CD25"));
        assert_eq!(m("FMO live dead_Unmixed.fcs").as_deref(), Some("live dead"));
        assert_eq!(m("FMO HLA-DR_Unmixed.fcs").as_deref(), Some("HLA-DR"));
        assert_eq!(m("FMO_foxp3_raw_A01.fcs").as_deref(), Some("FoxP3"), "the panel's spelling");
        assert_eq!(m("TREG_CD4 FMO_012.fcs").as_deref(), Some("CD4"), "before FMO when only a number follows");
        assert_eq!(m("TREG_CD197FMO_011.fcs").as_deref(), Some("CD197"));
        assert_eq!(m("FMOCD25.fcs").as_deref(), Some("CD25"));
        // FMO inside a word: the marker beside it, never a slice of it ("5-FMO-stain"); no panic on non-ASCII text
        assert_eq!(m("CD25-FMO-stain.fcs").as_deref(), Some("CD25"));
        assert_eq!(m("HLA-DR-FMO.fcs").as_deref(), Some("HLA-DR"));
        assert_eq!(m("FMO-CD3-raw.fcs").as_deref(), Some("CD3"));
        for n in ["xxé-fmo1.fcs", "éé-FMO-γ.fcs", "βFMO.fcs"] {
            let _ = fmo_marker(n, &panel);
        }
        assert_eq!(m("FMO_Unmixed.fcs"), None, "no marker named");
        assert_eq!(m("PBMC multicolor for FMOs_Unmixed.fcs"), None);
        assert_eq!(m("activated PBMC multi for FMOCD69 and CD83_Unmixed.fcs"), None, "the activated full stain of the same set");
        // the role guess uses the same reading
        let n = names(&["FMO CD25_Unmixed.fcs", "FMO FoxP3_Unmixed.fcs", "PBMC multicolor for FMOs_Unmixed.fcs"]);
        assert_eq!(guess_roles(&n, Some("CD25")), vec![Role::Fmo, Role::Ignore, Role::Ignore]);
    }

    #[test]
    fn control_tubes_are_recognised_but_a_biological_control_group_is_not() {
        for n in ["Unstained_001.fcs", "unstained.fcs", "FMO CD25.fcs", "TREG_CD197FMO_011.fcs", "TREG_CD48FMO_013.fcs", "blank.fcs", "Isotype IgG1.fcs", "comp beads PE.fcs", "AF700 alone.fcs", "CD4 single stain.fcs", "single-stained FITC.fcs", "Compensation Controls_FITC Stained Control.fcs"] {
            assert!(looks_like_control_tube(n), "{n}");
        }
        // the user's own biological controls and ordinary samples stay in the map
        for n in ["KPC FC_CONTROL_001.fcs", "Control_002.fcs", "Treated 1.fcs", "multistain-bv421-pe-fitc-apc-bv711-AF700.fcs", "PBMC donor 3.fcs", "Singlets.fcs"] {
            assert!(!looks_like_control_tube(n), "{n}");
        }
    }

    fn trace(role: Role, values: Vec<f64>) -> Trace {
        Trace { sample: 0, role, values, source: format!("{role:?}"), note: None }
    }

    #[test]
    fn auto_uses_the_right_control_and_says_so() {
        let neg: Vec<f64> = (0..1000).map(|i| i as f64 / 1000.0).collect(); // 0 .. 0.999
        let fmo: Vec<f64> = (0..1000).map(|i| 0.5 + i as f64 / 1000.0).collect();
        let mut single: Vec<f64> = (0..800).map(|i| i as f64 / 800.0).collect();
        single.extend((0..200).map(|i| 4.0 + i as f64 / 200.0));
        let traces = vec![trace(Role::Unstained, neg.clone()), trace(Role::SingleStain, single.clone())];
        // the unstained tube when there is no FMO
        let (t, basis) = auto_threshold(&traces, Auto::Percentile(99.0)).unwrap();
        assert!((t - sf_core::stats::percentile(&neg, 99.0)).abs() < 1e-12);
        assert!(basis.starts_with("99th percentile of the unstained control"), "{basis}");
        // an FMO wins over the unstained tube
        let mut with_fmo = traces.clone();
        with_fmo.push(trace(Role::Fmo, fmo.clone()));
        let (t, basis) = auto_threshold(&with_fmo, Auto::Percentile(99.5)).unwrap();
        assert!((t - sf_core::stats::percentile(&fmo, 99.5)).abs() < 1e-12);
        assert!(basis.contains("FMO"), "{basis}");
        // a split runs on the single stain and lands between its two populations
        let (t, basis) = auto_threshold(&traces, Auto::Split(ThresholdMethod::Otsu)).unwrap();
        assert!(t > 1.0 && t < 4.0 && basis.starts_with("Otsu split of"), "{t} {basis}");
        assert!((percent_above(&single, t) - 20.0).abs() < 1e-9);
        // and each refuses without its control
        assert!(auto_threshold(&traces[..1], Auto::Split(ThresholdMethod::Otsu)).unwrap_err().contains("single-stain"));
        assert!(auto_threshold(&traces[1..], Auto::Percentile(99.0)).unwrap_err().contains("unstained or FMO"));
        assert!(auto_threshold(&traces, Auto::Percentile(101.0)).is_err());
    }

    #[test]
    fn curves_share_one_range_and_are_scaled_to_their_own_peak() {
        let a: Vec<f64> = (0..10_000).map(|i| (i % 100) as f64 / 100.0).collect();
        let b: Vec<f64> = (0..50).map(|i| 3.0 + i as f64 / 50.0).collect();
        let (lo, hi, c) = curves(&[&a, &b], 64).unwrap();
        assert!(lo < 0.0 && hi > 4.0);
        assert_eq!(c.len(), 2);
        for (x, y) in &c {
            assert_eq!((x.len(), y.len()), (64, 64));
            assert!((y.iter().copied().fold(0.0, f64::max) - 1.0).abs() < 1e-12, "each curve peaks at 1 whatever its size");
        }
        assert_eq!(c[0].0, c[1].0, "same bins for every curve");
        assert!(curves(&[&[]], 10).is_none());
    }

    #[test]
    fn ordinals_read_naturally() {
        assert_eq!([ordinal(99.0), ordinal(1.0), ordinal(2.0), ordinal(3.0), ordinal(11.0), ordinal(99.5)], ["99th", "1st", "2nd", "3rd", "11th", "99.5th"]);
    }
}
