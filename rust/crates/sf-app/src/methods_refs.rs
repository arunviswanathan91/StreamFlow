//! References for the methods text and a MIFlowCyt checklist for the analysis log (plan E6).
//!
//! A reference is listed only when the session shows the method was used (its name appears in the methods text:
//! the gating hierarchy with its scales, the map description, the steps performed). Every DOI below was checked
//! against PubMed on 2026-12-06; papers PubMed does not index (computer science) are cited without a DOI rather
//! than with one that was not checked.

use crate::session::Session;

/// One reference: the words that show it was used (any, case-insensitive), the citation, and its DOI if checked.
pub struct Ref {
    pub triggers: &'static [&'static str],
    pub citation: &'static str,
    pub doi: Option<&'static str>,
}

pub const REFS: &[Ref] = &[
    Ref { triggers: &["logicle"], citation: "Parks DR, Roederer M, Moore WA. A new \"Logicle\" display method avoids deceptive effects of logarithmic scaling for low signals and compensated data. Cytometry A 2006;69(6):541-51.", doi: Some("10.1002/cyto.a.20258") },
    Ref { triggers: &["unmix", "spectral"], citation: "Novo D, Grégori G, Rajwa B. Generalized unmixing model for multispectral flow cytometry utilizing nonsquare compensation matrices. Cytometry A 2013;83(5):508-20.", doi: Some("10.1002/cyto.a.22272") },
    Ref { triggers: &["umap", "densmap"], citation: "McInnes L, Healy J, Melville J. UMAP: Uniform Manifold Approximation and Projection for dimension reduction. arXiv:1802.03426 (2018).", doi: None },
    Ref { triggers: &["densmap"], citation: "Narayan A, Berger B, Cho H. Assessing single-cell transcriptomic variability through density-preserving data visualization. Nat Biotechnol 2021;39(6):765-774.", doi: Some("10.1038/s41587-020-00801-7") },
    Ref { triggers: &["t-sne"], citation: "van der Maaten L, Hinton G. Visualizing data using t-SNE. J Mach Learn Res 2008;9:2579-2605.", doi: None },
    Ref { triggers: &["opt-sne"], citation: "Belkina AC, Ciccolella CO, Anno R, Halpert R, Spidlen J, Snyder-Cappione JE. Automated optimized parameters for T-distributed stochastic neighbor embedding improve visualization and analysis of large datasets. Nat Commun 2019;10(1):5415.", doi: Some("10.1038/s41467-019-13055-y") },
    Ref { triggers: &["nn-descent"], citation: "Dong W, Moses C, Li K. Efficient k-nearest neighbor graph construction for generic similarity measures. Proceedings of the 20th International Conference on World Wide Web (WWW '11), 2011:577-586.", doi: None },
    Ref { triggers: &["flowsom"], citation: "Van Gassen S, Callebaut B, Van Helden MJ, Lambrecht BN, Demeester P, Dhaene T, Saeys Y. FlowSOM: Using self-organizing maps for visualization and interpretation of cytometry data. Cytometry A 2015;87(7):636-45.", doi: Some("10.1002/cyto.a.22625") },
    Ref { triggers: &["phenograph"], citation: "Levine JH, Simonds EF, Bendall SC, et al. Data-driven phenotypic dissection of AML reveals progenitor-like cells that correlate with prognosis. Cell 2015;162(1):184-97.", doi: Some("10.1016/j.cell.2015.05.047") },
    Ref { triggers: &["leiden"], citation: "Traag VA, Waltman L, van Eck NJ. From Louvain to Leiden: guaranteeing well-connected communities. Sci Rep 2019;9(1):5233.", doi: Some("10.1038/s41598-019-41695-z") },
    Ref { triggers: &["marker enrichment", "mem score", "mem label"], citation: "Diggins KE, Greenplate AR, Leelatian N, Wogsland CE, Irish JM. Characterizing cell subsets using marker enrichment modeling. Nat Methods 2017;14(3):275-278.", doi: Some("10.1038/nmeth.4149") },
    Ref { triggers: &["gatemeclass", "annotate_cells"], citation: "Caligola S, Giacobazzi L, Canè S, Vella A, Adamo A, Ugel S, Giugno R, Bronte V. GateMeClass: Gate Mining and Classification of cytometry data. Bioinformatics 2024;40(5):btae322.", doi: Some("10.1093/bioinformatics/btae322") },
    Ref { triggers: &["dafi"], citation: "Lee AJ, Chang I, Burel JG, Lindestam Arlehamn CS, Mandava A, Weiskopf D, Peters B, Sette A, Scheuermann RH, Qian Y. DAFi: A directed recursive data filtering and clustering approach for improving and interpreting data clustering identification of cell populations from polychromatic flow cytometry data. Cytometry A 2018;93(6):597-610.", doi: Some("10.1002/cyto.a.23371") },
    Ref { triggers: &["multiverse", "robustness"], citation: "Steegen S, Tuerlinckx F, Gelman A, Vanpaemel W. Increasing transparency through a multiverse analysis. Perspect Psychol Sci 2016;11(5):702-712.", doi: Some("10.1177/1745691616658637") },
];

/// The SHA-256 of a file as hex (plan E4), cached by path, size and modification time so a methods text for a big
/// experiment reads each file once. `None` when the file cannot be read.
pub fn file_sha256(path: &std::path::Path) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Key = (std::path::PathBuf, u64, Option<std::time::SystemTime>);
    static CACHE: OnceLock<Mutex<HashMap<Key, String>>> = OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    let key = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let cache = CACHE.get_or_init(Default::default);
    if let Some(h) = cache.lock().ok()?.get(&key) {
        return Some(h.clone());
    }
    let h = crate::assist::crypto::hex(&crate::assist::crypto::sha256(&std::fs::read(path).ok()?));
    cache.lock().ok()?.insert(key, h.clone());
    Some(h)
}

/// MIFlowCyt, always cited with the checklist.
pub const MIFLOWCYT: Ref = Ref { triggers: &[], citation: "Lee JA, Spidlen J, Boyce K, et al. MIFlowCyt: the minimum information about a Flow Cytometry Experiment. Cytometry A 2008;73(10):926-30.", doi: Some("10.1002/cyto.a.20623") };

/// The references whose methods appear in `text`, in the order of [`REFS`].
pub fn used(text: &str) -> Vec<&'static Ref> {
    let t = text.to_lowercase();
    REFS.iter().filter(|r| r.triggers.iter().any(|w| t.contains(w))).collect()
}

/// A numbered reference list ("" when none applies).
pub fn reference_list(refs: &[&Ref]) -> String {
    if refs.is_empty() {
        return String::new();
    }
    let mut out = String::from("\nReferences:\n");
    for (i, r) in refs.iter().enumerate() {
        out.push_str(&format!("  [{}] {}{}\n", i + 1, r.citation, r.doi.map(|d| format!(" doi:{d}")).unwrap_or_default()));
    }
    out
}

/// The MIFlowCyt items (Lee et al. 2008) with what the session already records and what the author must add.
pub fn miflowcyt_checklist(session: &Session, methods: &str) -> String {
    let n = session.samples().len();
    let mut out = String::from("\nMIFlowCyt checklist (Lee et al. 2008, doi:10.1002/cyto.a.20623). [x] = recorded by StreamFLOW, [ ] = to be completed by the author.\n");
    let mut item = |done: bool, text: String| out.push_str(&format!("  [{}] {text}\n", if done { "x" } else { " " }));
    // 1. experiment overview
    item(false, "1. Experiment overview: purpose, keywords, experiment variables, organisation, primary contact, dates.".into());
    // 2. samples
    let groups: Vec<String> = session.groups.iter().map(|g| g.name.clone()).filter(|g| g != crate::session::ALL_SAMPLES).collect();
    item(n > 0, format!("2. Samples: {n} FCS file(s){}.", if groups.is_empty() { String::new() } else { format!(", grouped as {}", groups.join(", ")) }));
    item(false, "2. Sample source (species, tissue, donor details), treatment and preparation.".into());
    // 3. instrument
    let kw = |k: &str| (0..n).find_map(|s| session.sample(s).keywords.get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()));
    let cyt = kw("$CYT");
    item(cyt.is_some(), format!("3. Instrument: {}{}.", cyt.clone().unwrap_or_else(|| "not named in the FCS files ($CYT)".into()), kw("$CYTSN").map(|s| format!(", serial {s}")).unwrap_or_default()));
    let optics = n > 0 && session.sample(0).keywords.keys().any(|k| k.starts_with("$P") && (k.ends_with('L') || k.ends_with('F')) && k[2..k.len() - 1].chars().all(|c| c.is_ascii_digit()));
    item(optics, if optics { "3. Lasers and filters: per-channel $PnL / $PnF keywords are in the FCS files.".to_string() } else { "3. Lasers (wavelength, power) and optical filters per detector: not in the FCS files.".to_string() });
    // 4. reagents
    let fluor: Vec<&String> = if n > 0 { session.sample(0).channels.iter().filter(|c| !c.starts_with(crate::sample::COMP_PREFIX) && !["FSC", "SSC", "TIME"].iter().any(|p| c.to_uppercase().starts_with(p))).collect() } else { vec![] };
    let named = fluor.iter().filter(|c| session.marker(c).is_some()).count();
    item(named > 0 && named == fluor.len(), format!("4. Reagents: {named} of {} fluorescence channel(s) carry a marker name.", fluor.len()));
    item(false, "4. For each reagent: clone, fluorochrome, manufacturer, catalogue number, amount; viability dye.".into());
    // 5. data analysis
    item(n > 0, format!("5. Data files: listed above with each file's SHA-256 (also in the statistics workbook's Samples sheet). Software: StreamFLOW {}.", env!("CARGO_PKG_VERSION")));
    let comp = (0..n).any(|s| session.sample(s).comp.is_some());
    item(comp, if comp { "5. Compensation: the matrix and its source are given above.".to_string() } else { "5. Compensation: none applied; say why (e.g. a single colour, or spectral unmixing elsewhere).".to_string() });
    item(methods.contains("Gating hierarchy"), "5. Gating: the hierarchy with each gate's type, channels and axis scales is given above.".into());
    item(methods.to_lowercase().contains("logicle") || methods.contains("linear"), "5. Data transformation: the axis scale of every gate is given with it.".into());
    // 6. quality control
    let qc = methods.contains("QC") || methods.to_lowercase().contains("quality");
    item(qc, if qc { "6. Quality control: steps recorded above.".to_string() } else { "6. Quality control (instrument QC beads, acquisition QC): none recorded in this session.".to_string() });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_methods_that_were_used_are_cited() {
        let r = used("Map: UMAP of 3 samples. FlowSOM made 8 clusters. Gate on CD3 (logicle).");
        let c: Vec<&str> = r.iter().map(|r| r.citation).collect();
        assert_eq!(r.len(), 3, "{c:?}");
        assert!(c[0].starts_with("Parks") && c[1].starts_with("McInnes") && c[2].starts_with("Van Gassen"));
        assert!(used("t-SNE (perplexity 30, opt-SNE stopping)").iter().any(|r| r.citation.starts_with("Belkina")));
        assert!(used("densMAP").len() == 2, "densMAP cites UMAP too");
        assert!(used("nothing special").is_empty() && reference_list(&[]).is_empty());
        let list = reference_list(&used("PhenoGraph (Leiden)"));
        assert!(list.contains("[1] Levine") && list.contains("[2] Traag") && list.contains("doi:10.1038/s41598-019-41695-z"), "{list}");
    }

    #[test]
    fn input_files_are_fingerprinted_and_a_changed_file_is_hashed_again() {
        let dir = std::env::temp_dir().join(format!("sf-sha-{}", crate::assist::bridge::new_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("abc.fcs");
        std::fs::write(&f, b"abc").unwrap();
        // the FIPS 180-4 example for "abc"
        assert_eq!(file_sha256(&f).as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        std::fs::write(&f, b"abcd").unwrap();
        assert_ne!(file_sha256(&f).as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"), "a new size is a new key");
        assert!(file_sha256(&dir.join("missing.fcs")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
