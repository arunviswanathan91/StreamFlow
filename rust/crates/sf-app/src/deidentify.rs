//! FCS keywords that may leave the lab: what a de-identified export keeps.
//!
//! The list says what stays, not what goes. Cytometers and lab systems write names, dates, serial numbers and free
//! text under keywords of their own, and a list of keywords to remove would miss the next one.

/// Keywords kept: how the data were measured, nothing about who, when or on which instrument unit. The channel names,
/// markers and ranges are written from the sample itself.
const KEEP: [&str; 12] = ["$CYT", "$VOL", "$ABRT", "$LOST", "$TR", "$UNICODE", "$SPILLOVER", "$SPILL", "SPILL", "SPILLOVER", "$COMP", "$WELLID"];

/// Split a file's keywords into those a de-identified copy keeps and the names of those it leaves out (sorted).
/// Per-channel keywords ($P1N, $P1V, ...) are in neither: the writer makes its own.
pub fn keywords<'a>(all: impl Iterator<Item = (&'a String, &'a String)>) -> (Vec<(String, String)>, Vec<String>) {
    let (mut kept, mut dropped) = (Vec::new(), Vec::new());
    for (k, v) in all {
        let up = k.trim().to_ascii_uppercase();
        let per_channel = up.strip_prefix("$P").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
        let structure = ["$BEGIN", "$END", "$PAR", "$TOT", "$MODE", "$BYTEORD", "$DATATYPE", "$NEXTDATA", "$TIMESTEP"].iter().any(|s| up.starts_with(s));
        if KEEP.contains(&up.as_str()) {
            kept.push((k.clone(), v.clone()));
        } else if !per_channel && !structure {
            dropped.push(k.clone());
        }
    }
    kept.sort();
    dropped.sort();
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_keywords_stay() {
        let all: Vec<(String, String)> = [("$CYT", "Aurora"), ("$SPILLOVER", "2,A,B,1,0,0,1"), ("$OP", "Jane"), ("$DATE", "01-JAN-2026"), ("$SRC", "patient 7"), ("$CYTSN", "V0123"), ("PATIENT ID", "7"), ("$FIL", "7.fcs"), ("$PROJ", "x"), ("$P1N", "A"), ("$TOT", "3"), ("$PLATEID", "p7")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let (kept, dropped) = keywords(all.iter().map(|(a, b)| (a, b)));
        assert_eq!(kept.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(), ["$CYT", "$SPILLOVER"]);
        // $PROJ and $PLATEID start like per-channel keywords but are not
        assert_eq!(dropped, ["$CYTSN", "$DATE", "$FIL", "$OP", "$PLATEID", "$PROJ", "$SRC", "PATIENT ID"]);
    }
}
