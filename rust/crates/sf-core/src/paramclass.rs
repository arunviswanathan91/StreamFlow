//! What kind of parameter a channel is, from its name and the instrument (`$CYT`) alone (plan I5).
//!
//! A spectral or imaging cytometer writes many kinds of parameter side by side: scatter and time; the raw detectors
//! (`UV1-A` .. `R8-A`, dozens of them); dye channels unmixed by the instrument's software (SpectroFlo on a Cytek
//! Aurora) or, on the BD FACSDiscover S8, unmixed in hardware at acquisition and written as `Fluor-A :: Antigen-A`;
//! imaging parameters (`ImgB*`, and the S8's `-T` parameters) that are measurements of the cell image, not of a
//! fluorescence detector; and the app's own derived channels (`Comp-`, `Unmix-`, `Map-`, `Fx-`, `Norm-`, `Img-`).
//!
//! The rules are on names only, so the same file always gets the same classes. BD's hardware unmixing (SpectralFX)
//! is proprietary: a hardware-unmixed parameter is shown as BD wrote it and labelled so; nothing here claims to
//! reproduce it.

/// One parameter's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ParamClass {
    Scatter,
    Time,
    /// Unmixed by software: the app's own `Unmix-` channels, or a vendor's (an Aurora file written unmixed).
    SwUnmixed,
    /// Unmixed by the instrument at acquisition (BD FACSDiscover S8 `Fluor-A :: Antigen-A`), as BD wrote it.
    HwUnmixed,
    /// One detector of a spectral array (`V7-A`, `YG3-A`), before any unmixing.
    RawDetector,
    /// A conventional fluorescence channel (one detector per dye, compensated or not).
    Fluorescence,
    /// A measurement of the cell image (`ImgB*`, S8 `-T` parameters, the app's `Img-` features).
    Imaging,
    /// The app's other derived channels: compensated, map, formula, normalised.
    Derived,
}

impl ParamClass {
    pub fn label(self) -> &'static str {
        match self {
            ParamClass::Scatter => "Scatter",
            ParamClass::Time => "Time",
            ParamClass::SwUnmixed => "Unmixed (software)",
            ParamClass::HwUnmixed => "Unmixed by the instrument (BD, as written)",
            ParamClass::RawDetector => "Raw detector",
            ParamClass::Fluorescence => "Fluorescence",
            ParamClass::Imaging => "Imaging",
            ParamClass::Derived => "Derived",
        }
    }

    /// The word used in rules and agent answers.
    pub fn key(self) -> &'static str {
        match self {
            ParamClass::Scatter => "scatter",
            ParamClass::Time => "time",
            ParamClass::SwUnmixed => "sw_unmixed",
            ParamClass::HwUnmixed => "hw_unmixed",
            ParamClass::RawDetector => "raw_detector",
            ParamClass::Fluorescence => "fluorescence",
            ParamClass::Imaging => "imaging",
            ParamClass::Derived => "derived",
        }
    }

    pub fn from_key(s: &str) -> Option<ParamClass> {
        ALL.iter().copied().find(|c| c.key().eq_ignore_ascii_case(s.trim()))
    }

    /// A fluorescence value of one dye (or detector): what a logicle axis and an unmixing are for.
    pub fn is_fluorescent(self) -> bool {
        matches!(self, ParamClass::SwUnmixed | ParamClass::HwUnmixed | ParamClass::RawDetector | ParamClass::Fluorescence)
    }
}

pub const ALL: [ParamClass; 8] = [ParamClass::Scatter, ParamClass::Time, ParamClass::SwUnmixed, ParamClass::HwUnmixed, ParamClass::RawDetector, ParamClass::Fluorescence, ParamClass::Imaging, ParamClass::Derived];

/// The instrument named in `$CYT` unmixes in hardware (writes dye channels at acquisition): the BD FACSDiscover S8
/// (and its A8 sibling).
pub fn hardware_unmixing(cyt: &str) -> bool {
    let c = cyt.to_ascii_lowercase();
    c.contains("discover s8") || c.contains("facsdiscover") || c.contains("discover a8")
}

/// The instrument named in `$CYT` is a full-spectrum cytometer.
pub fn spectral_instrument(cyt: &str) -> bool {
    let c = cyt.to_ascii_lowercase();
    ["aurora", "northern lights", "id7000", "sp6800", "cytek", "symphony a5 se", "discover s8", "facsdiscover", "discover a8"].iter().any(|k| c.contains(k))
}

/// A detector of a spectral array named laser letter(s) + number: `UV1-A`, `V16-H`, `B3-A`, `YG10-A`, `R8-A`, `IR2-A`
/// (Cytek), and the same with a filter in brackets (`V1 (428/15)-A`).
pub fn is_raw_detector_name(name: &str) -> bool {
    let n = name.trim();
    let Some(stem) = n.strip_suffix("-A").or_else(|| n.strip_suffix("-H")).or_else(|| n.strip_suffix("-W")) else { return false };
    // a filter in brackets after the detector: "V1 (428/15)"
    let stem = match stem.find(" (") {
        Some(i) if stem.ends_with(')') && stem[i + 2..stem.len() - 1].contains('/') => &stem[..i],
        _ => stem,
    };
    let letters: String = stem.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    let digits = &stem[letters.len()..];
    let lasers = ["UV", "V", "B", "YG", "Y", "G", "R", "IR", "NUV"];
    lasers.iter().any(|l| letters.eq_ignore_ascii_case(l)) && !digits.is_empty() && digits.len() <= 2 && digits.chars().all(|c| c.is_ascii_digit())
}

/// The FSC / SSC spelling of a scatter channel that Beckman Coulter software calls FS or SS: `FS INT LIN` is `FSC-A`
/// (the integral), `FS PEAK LIN` is `FSC-H`, `FS TOF LIN` is `FSC-W`; `FS`, `FS Lin` and `SS Log` say nothing of the
/// pulse and count as the area. `None` for every other name.
pub fn coulter_scatter(name: &str) -> Option<String> {
    let up = name.to_ascii_uppercase();
    let mut words = up.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    let base = match words.next()? {
        "FS" => "FSC",
        "SS" => "SSC",
        _ => return None,
    };
    let rest: Vec<&str> = words.collect();
    let pulse = |w: &&str| match *w {
        "INT" | "A" | "AREA" => Some('A'),
        "PEAK" | "H" | "HEIGHT" => Some('H'),
        "TOF" | "W" | "WIDTH" => Some('W'),
        _ => None,
    };
    let kind = rest.iter().find_map(pulse).or_else(|| rest.iter().all(|w| matches!(*w, "LIN" | "LOG")).then_some('A'))?;
    Some(format!("{base}-{kind}"))
}

/// A channel's name in capitals, a Beckman Coulter scatter channel under its usual FSC / SSC name: what every test
/// for "is this scatter" looks at.
pub fn upper_name(name: &str) -> String {
    coulter_scatter(name).unwrap_or_else(|| name.to_ascii_uppercase())
}

/// Forward or side scatter, by its name.
pub fn is_scatter(name: &str) -> bool {
    let u = upper_name(name);
    u.starts_with("FSC") || u.starts_with("SSC")
}

/// Whether a file's channel `name` is the one usually called `want` (`FSC-A`).
pub fn is_channel(name: &str, want: &str) -> bool {
    upper_name(name) == want.to_ascii_uppercase()
}

/// The class of a parameter named `name` in a file from instrument `cyt` (`$CYT`, may be empty). `file_unmixed` is
/// true when the whole file was written unmixed by the vendor's software (a Cytek file whose embedded matrix is the
/// identity over its dye channels).
pub fn classify(name: &str, cyt: &str, file_unmixed: bool) -> ParamClass {
    let n = name.trim();
    let up = upper_name(n);
    if up.starts_with("IMGB") || up.starts_with("IMG-") {
        return ParamClass::Imaging;
    }
    if up.starts_with("UNMIX-") {
        return ParamClass::SwUnmixed;
    }
    if ["COMP-", "MAP-", "FX-", "NORM-"].iter().any(|p| up.starts_with(p)) {
        return ParamClass::Derived;
    }
    if up.contains("TIME") {
        return ParamClass::Time;
    }
    if up.contains("FSC") || up.contains("SSC") {
        return ParamClass::Scatter;
    }
    // the S8's "-T" parameters are measured from the image (not a fluorescence area/height/width)
    if up.ends_with("-T") {
        return ParamClass::Imaging;
    }
    if n.contains("::") {
        return ParamClass::HwUnmixed;
    }
    if is_raw_detector_name(n) {
        return ParamClass::RawDetector;
    }
    if hardware_unmixing(cyt) {
        // on the S8 a dye-named fluorescence parameter (not a raw detector) was unmixed by the instrument
        return ParamClass::HwUnmixed;
    }
    if file_unmixed || up.starts_with("FJCOMP-") || cytek_naming(cyt) {
        return ParamClass::SwUnmixed;
    }
    ParamClass::Fluorescence
}

/// A Cytek instrument (Aurora, Northern Lights): its raw detectors are always named laser + number (`V1-A`), so any
/// other fluorescence parameter in its file is a dye written by SpectroFlo's unmixing, whether or not a residual
/// compensation was applied after it (the file's embedded spillover matrix is then not the identity, as in real
/// Aurora exports).
fn cytek_naming(cyt: &str) -> bool {
    let c = cyt.to_ascii_lowercase();
    c.contains("aurora") || c.contains("northern lights") || c.contains("cytek")
}

/// Hide the raw detectors from parameter lists by default: only when the file also has unmixed parameters (else the
/// detectors ARE the data).
pub fn hide_raw_by_default(classes: &[ParamClass]) -> bool {
    classes.contains(&ParamClass::RawDetector) && classes.iter().any(|c| matches!(c, ParamClass::SwUnmixed | ParamClass::HwUnmixed))
}

/// May this parameter be a detector of a spectral unmixing? Fluorescence areas only: never scatter, time, imaging
/// (`ImgB*`, `-T`), already unmixed or derived channels.
pub fn is_unmixing_detector(name: &str, cyt: &str) -> bool {
    let up = name.trim().to_ascii_uppercase();
    if !up.ends_with("-A") {
        return false;
    }
    match classify(name, cyt, false) {
        ParamClass::RawDetector | ParamClass::Fluorescence => true,
        // on an S8 the raw detectors are the unmixing detectors; its dye channels are already unmixed
        ParamClass::HwUnmixed => false,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beckman_scatter_goes_by_its_usual_name() {
        for (n, want) in [("FS INT LIN", "FSC-A"), ("SS INT LIN", "SSC-A"), ("FS PEAK LIN", "FSC-H"), ("FS TOF LIN", "FSC-W"), ("FS", "FSC-A"), ("SS Log", "SSC-A"), ("fs-h", "FSC-H"), ("FS Lin", "FSC-A")] {
            assert_eq!(coulter_scatter(n).as_deref(), Some(want), "{n}");
            assert!(is_scatter(n) && is_channel(n, want) && classify(n, "Navios", false) == ParamClass::Scatter, "{n}");
        }
        for n in ["FSC-A", "SSC-B-H", "FSX-A", "SSEA-4-A", "SS-dye", "FITC-A", "Comp-PE-A", "", "FL1 INT LOG"] {
            assert_eq!(coulter_scatter(n), None, "{n}");
        }
        assert!(is_scatter("ssc-b-h") && !is_scatter("FL1 INT LOG") && !is_scatter("SSEA-4-A"));
    }

    #[test]
    fn an_s8_files_parameters_fall_into_their_classes() {
        let cyt = "BD FACSDiscover S8 Cell Sorter";
        let want = [
            ("FSC-A", ParamClass::Scatter),
            ("SSC-H", ParamClass::Scatter),
            ("Time", ParamClass::Time),
            ("BV421-A :: CD3-A", ParamClass::HwUnmixed),
            ("PE-A", ParamClass::HwUnmixed),
            ("UV7-A", ParamClass::RawDetector),
            ("V1 (428/15)-A", ParamClass::RawDetector),
            ("YG10-A", ParamClass::RawDetector),
            ("ImgB-Area-FSC", ParamClass::Imaging),
            ("ImgBDiffusivity-SSC", ParamClass::Imaging),
            ("Eccentricity-T", ParamClass::Imaging),
            ("Img-FITC-size", ParamClass::Imaging),
            ("Comp-PE-A", ParamClass::Derived),
            ("Unmix-PE", ParamClass::SwUnmixed),
        ];
        for (n, c) in want {
            assert_eq!(classify(n, cyt, false), c, "{n}");
        }
        let classes: Vec<ParamClass> = want.iter().map(|(n, _)| classify(n, cyt, false)).collect();
        assert!(hide_raw_by_default(&classes));
        assert!(hardware_unmixing(cyt) && spectral_instrument(cyt) && !hardware_unmixing("Aurora"));
    }

    #[test]
    fn conventional_and_aurora_files_keep_their_detectors_visible() {
        // a Fortessa: fluorescence channels are the data
        for n in ["FITC-A", "PE-Cy7-A", "BV421-A"] {
            assert_eq!(classify(n, "LSRFortessa", false), ParamClass::Fluorescence, "{n}");
        }
        // an Aurora file written unmixed: dye channels are software-unmixed; the Aurora's AF-A too
        assert_eq!(classify("BUV395-A", "Aurora", true), ParamClass::SwUnmixed);
        assert_eq!(classify("AF-A", "Aurora", true), ParamClass::SwUnmixed);
        // ... also when SpectroFlo applied a residual compensation (the embedded matrix is then not the identity)
        assert_eq!(classify("Super Bright 600-A", "Aurora", false), ParamClass::SwUnmixed);
        assert_eq!(classify("V3-A", "Aurora", false), ParamClass::RawDetector);
        // a raw Aurora file: only detectors, so they are not hidden
        let raw: Vec<ParamClass> = ["V1-A", "V2-A", "B1-A", "FSC-A"].iter().map(|n| classify(n, "Aurora", false)).collect();
        assert!(!hide_raw_by_default(&raw));
        // names that only look like detectors are not
        for n in ["BV421-A", "B-A", "V123-A", "PE-A", "X1-A", "R1"] {
            assert!(!is_raw_detector_name(n), "{n}");
        }
    }

    #[test]
    fn imaging_and_unmixed_parameters_are_never_unmixing_detectors() {
        let cyt = "FACSDiscover S8";
        for n in ["ImgB-Area-FSC-A", "Size-T", "BV421-A :: CD3-A", "PE-A", "FSC-A", "Time", "UV3-H"] {
            assert!(!is_unmixing_detector(n, cyt), "{n}");
        }
        for n in ["UV3-A", "V12-A"] {
            assert!(is_unmixing_detector(n, cyt), "{n}");
        }
        assert!(is_unmixing_detector("FITC-A", "LSRFortessa"));
        assert_eq!(ParamClass::from_key("raw_detector"), Some(ParamClass::RawDetector));
    }
}
