//! What the Panel Builder knows about common cytometry antigens: other names (CD numbers, gene and common names),
//! the cells they mark, and starting values for a new row: how much antigen the cells carry, the row's priority,
//! and whether it is stained inside the cell.
//!
//! Used to suggest antigens as the user types, to match a typed name to the product list whatever name the vendor
//! used (`CD279` finds the products listed as `PD-1`), and to fill a new row's starting values. Those values are
//! starting points the user changes, not measurements: density follows the usual classes of panel design (primary:
//! clear on/off and bright; secondary: several levels; tertiary: dim or critical, after Mahnke & Roederer, Clin Lab
//! Med 2007), on the cells the marker is usually used for. Lineage markers start as *must have*.

use crate::panelbuild::{Density, Priority};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Antigen {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    /// The cells it marks, in a few words.
    pub cells: &'static str,
    pub density: Density,
    pub priority: Priority,
    pub intracellular: bool,
}

const fn a(name: &'static str, aliases: &'static [&'static str], cells: &'static str, density: Density, priority: Priority, intracellular: bool) -> Antigen {
    Antigen { name, aliases, cells, density, priority, intracellular }
}

use Density::{Bright as B, Dim as D, Medium as M};
use Priority::{Must as MUST, Optional as OPT, Wanted as WANT};

/// The table. Human names first; markers used mainly in mouse say so.
// A static, not a const: `same` compares entries by address, and every use of a const may be its own copy (the
// address test failed in one build and passed in another, 2026-12-20).
pub static ANTIGENS: &[Antigen] = &[
    // leukocytes, T cells
    a("CD45", &["PTPRC", "LCA", "leukocyte common antigen"], "all leukocytes", B, MUST, false),
    a("CD3", &["CD3e", "CD3ε", "CD3 epsilon"], "T cells", B, MUST, false),
    a("CD4", &[], "helper T cells; monocytes (dim)", B, MUST, false),
    a("CD8", &["CD8a", "CD8α", "CD8 alpha"], "cytotoxic T cells; some NK cells", B, MUST, false),
    a("CD8b", &["CD8β", "CD8 beta"], "conventional CD8 T cells", M, WANT, false),
    a("TCRgd", &["TCR γδ", "TCRγδ", "γδ TCR", "gdTCR", "TCR gamma delta", "gamma delta TCR"], "γδ T cells", B, MUST, false),
    a("TCRab", &["TCR αβ", "TCRαβ", "αβ TCR", "TCR alpha beta"], "αβ T cells", B, WANT, false),
    a("TCR Vd2", &["Vδ2", "TRDV2", "Vdelta2"], "Vδ2 γδ T cells", B, WANT, false),
    a("TCR Va7.2", &["Vα7.2", "TRAV1-2", "Valpha7.2"], "MAIT cells", M, WANT, false),
    a("MR1 tetramer", &["MR1-5-OP-RU", "MR1 5-OP-RU tetramer"], "MAIT cells", M, WANT, false),
    a("CD1d tetramer", &["PBS-57 CD1d tetramer", "CD1d-PBS57"], "iNKT cells", M, WANT, false),
    a("CD2", &["LFA-2"], "T and NK cells", B, WANT, false),
    a("CD5", &[], "T cells; B1 cells", M, WANT, false),
    a("CD7", &[], "T and NK cells", M, WANT, false),
    a("CD45RA", &[], "naive and TEMRA T cells; B cells", B, WANT, false),
    a("CD45RO", &[], "memory T cells", M, WANT, false),
    a("CCR7", &["CD197"], "naive and central memory T cells", D, WANT, false),
    a("CD62L", &["L-selectin", "SELL"], "naive and central memory T cells", M, WANT, false),
    a("CD27", &["TNFRSF7"], "naive and memory T cells; memory B cells", M, WANT, false),
    a("CD28", &[], "T cells (lost on late effectors)", M, WANT, false),
    a("CD95", &["Fas", "APO-1"], "memory T cells (stem-cell memory)", D, WANT, false),
    a("CD57", &["HNK-1", "B3GAT1"], "terminally differentiated T and NK cells", M, WANT, false),
    a("KLRG1", &[], "effector T and NK cells", M, WANT, false),
    a("CD127", &["IL-7Rα", "IL7R", "IL-7R alpha"], "T cells (low on Treg); ILCs", M, WANT, false),
    a("CD25", &["IL-2Rα", "IL2RA", "IL-2R alpha"], "Treg; activated T cells", D, WANT, false),
    a("FOXP3", &["FoxP3", "scurfin"], "regulatory T cells (Treg)", D, WANT, true),
    a("Helios", &["IKZF2"], "thymic Treg", D, OPT, true),
    a("CD39", &["ENTPD1"], "Treg; exhausted T cells; B cells", M, WANT, false),
    a("CD73", &["NT5E"], "naive T cells; B cells", M, OPT, false),
    a("CD31", &["PECAM-1"], "recent thymic emigrants; endothelium", M, OPT, false),
    a("CD38", &[], "activated T cells; plasmablasts; NK cells", M, WANT, false),
    a("HLA-DR", &["MHC class II (human)"], "B cells, monocytes, DCs; activated T cells", B, MUST, false),
    a("CD69", &[], "early activation", D, WANT, false),
    a("CD137", &["4-1BB", "TNFRSF9"], "antigen-specific activated T cells", D, WANT, false),
    a("CD154", &["CD40L", "CD40 ligand"], "activated helper T cells", D, WANT, false),
    a("OX40", &["CD134", "TNFRSF4"], "activated T cells", D, OPT, false),
    a("ICOS", &["CD278"], "activated and follicular helper T cells", D, WANT, false),
    a("PD-1", &["CD279", "PDCD1"], "activated, exhausted and follicular helper T cells", D, WANT, false),
    a("CTLA-4", &["CD152"], "Treg; activated T cells", D, WANT, true),
    a("TIGIT", &[], "exhausted T cells; Treg; NK cells", D, WANT, false),
    a("LAG-3", &["CD223"], "exhausted T cells", D, WANT, false),
    a("TIM-3", &["CD366", "HAVCR2"], "exhausted T cells; monocytes", D, WANT, false),
    a("CD160", &[], "NK and exhausted T cells", D, OPT, false),
    a("2B4", &["CD244"], "NK and exhausted T cells", M, OPT, false),
    a("TOX", &[], "exhausted T cells", D, WANT, true),
    a("TCF-1", &["TCF7", "TCF1"], "naive and stem-like T cells", M, WANT, true),
    a("CXCR5", &["CD185"], "follicular helper T cells; B cells", D, WANT, false),
    a("CXCR3", &["CD183"], "Th1 and Tc1 cells", D, WANT, false),
    a("CCR4", &["CD194"], "Th2 cells; Treg", D, WANT, false),
    a("CCR6", &["CD196"], "Th17 cells; B cells", D, WANT, false),
    a("CCR10", &[], "skin-homing T cells", D, OPT, false),
    a("CRTH2", &["CD294", "PTGDR2"], "Th2 cells; ILC2; basophils", D, WANT, false),
    a("CD161", &["KLRB1"], "MAIT, Th17 and NK cells", M, WANT, false),
    a("CD103", &["ITGAE", "αE integrin"], "tissue-resident T cells", D, WANT, false),
    a("CD49d", &["ITGA4", "α4 integrin"], "T cells (low on Treg)", M, OPT, false),
    a("Integrin β7", &["beta7", "β7 integrin", "ITGB7"], "gut-homing lymphocytes", D, OPT, false),
    a("CLA", &["cutaneous lymphocyte antigen"], "skin-homing T cells", D, OPT, false),
    a("CD122", &["IL-2Rβ", "IL2RB"], "memory CD8 T and NK cells", D, OPT, false),
    a("Ki-67", &["Ki67", "MKI67"], "dividing cells", M, WANT, true),
    a("T-bet", &["TBX21", "Tbet"], "Th1 and effector cells; NK cells", D, WANT, true),
    a("Eomes", &["EOMES", "eomesodermin"], "effector and memory CD8 T cells; NK cells", D, WANT, true),
    a("GATA3", &["GATA-3"], "Th2 cells; ILC2", D, WANT, true),
    a("RORγt", &["RORgt", "RORC", "ROR gamma t"], "Th17 cells; ILC3", D, WANT, true),
    a("BCL-6", &["BCL6", "Bcl-6"], "follicular helper T and germinal-centre B cells", D, WANT, true),
    a("Granzyme B", &["GzmB", "GZMB"], "cytotoxic T and NK cells", M, WANT, true),
    a("Granzyme K", &["GzmK", "GZMK"], "CD8 memory T cells", M, OPT, true),
    a("Perforin", &["PRF1"], "cytotoxic T and NK cells", M, WANT, true),
    a("CD107a", &["LAMP-1", "LAMP1"], "degranulating cytotoxic cells", D, WANT, false),
    a("IFN-γ", &["IFNg", "IFN-gamma", "IFNG", "interferon gamma"], "Th1 and cytotoxic cells (cytokine)", D, WANT, true),
    a("TNF", &["TNF-α", "TNFa", "TNF-alpha"], "activated T cells; monocytes (cytokine)", D, WANT, true),
    a("IL-2", &["IL2", "interleukin 2"], "activated T cells (cytokine)", D, WANT, true),
    a("IL-4", &["IL4"], "Th2 cells (cytokine)", D, WANT, true),
    a("IL-5", &["IL5"], "Th2 cells (cytokine)", D, OPT, true),
    a("IL-10", &["IL10"], "regulatory cells (cytokine)", D, WANT, true),
    a("IL-13", &["IL13"], "Th2 cells (cytokine)", D, OPT, true),
    a("IL-17A", &["IL17A", "IL-17"], "Th17 cells (cytokine)", D, WANT, true),
    a("IL-21", &["IL21"], "follicular helper T cells (cytokine)", D, OPT, true),
    a("IL-22", &["IL22"], "Th22 cells; ILC3 (cytokine)", D, OPT, true),
    a("MIP-1β", &["CCL4", "MIP-1b", "MIP1b"], "cytotoxic cells (chemokine)", D, OPT, true),
    // B cells
    a("CD19", &[], "B cells", B, MUST, false),
    a("CD20", &["MS4A1"], "B cells", B, MUST, false),
    a("CD22", &[], "B cells", M, OPT, false),
    a("CD21", &["CR2"], "mature B cells", M, WANT, false),
    a("CD24", &[], "B cells; neutrophils", M, WANT, false),
    a("CD10", &["CALLA", "MME"], "transitional and germinal-centre B cells; neutrophils", M, WANT, false),
    a("IgD", &[], "naive B cells", B, WANT, false),
    a("IgM", &[], "naive and IgM memory B cells", B, WANT, false),
    a("IgG", &[], "switched memory B cells", M, WANT, false),
    a("IgA", &[], "switched memory B cells", M, OPT, false),
    a("IgE", &[], "basophils; mast cells; some B cells", D, OPT, false),
    a("CD138", &["Syndecan-1", "SDC1"], "plasma cells", M, WANT, false),
    a("Kappa", &["Igκ", "Ig kappa", "kappa light chain"], "B cells (clonality)", B, WANT, false),
    a("Lambda", &["Igλ", "Ig lambda", "lambda light chain"], "B cells (clonality)", B, WANT, false),
    // NK and innate lymphoid cells
    a("CD56", &["NCAM", "NCAM1"], "NK cells; some T cells", M, MUST, false),
    a("CD16", &["FcγRIII", "FcgRIII", "FCGR3A"], "NK cells; non-classical monocytes; neutrophils", B, MUST, false),
    a("NKG2A", &["CD159a", "KLRC1"], "NK cells; some CD8 T cells", M, WANT, false),
    a("NKG2C", &["CD159c", "KLRC2"], "adaptive NK cells", D, WANT, false),
    a("NKG2D", &["CD314", "KLRK1"], "NK cells; CD8 T cells", D, WANT, false),
    a("NKp46", &["CD335", "NCR1"], "NK cells; ILC1/ILC3", M, WANT, false),
    a("NKp30", &["CD337", "NCR3"], "NK cells", D, OPT, false),
    a("NKp44", &["CD336", "NCR2"], "activated NK cells; ILC3", D, OPT, false),
    a("CD94", &["KLRD1"], "NK cells", M, OPT, false),
    a("KIR2DL1", &["CD158a"], "NK cell subsets", M, OPT, false),
    a("KIR2DL2/3", &["CD158b", "KIR2DL2", "KIR2DL3"], "NK cell subsets", M, OPT, false),
    a("KIR3DL1", &["CD158e1"], "NK cell subsets", M, OPT, false),
    a("CD117", &["c-Kit", "KIT", "SCF receptor"], "progenitors; mast cells; ILC2/ILC3", D, WANT, false),
    // monocytes, dendritic cells, granulocytes
    a("CD14", &[], "classical monocytes", B, MUST, false),
    a("CD11b", &["ITGAM", "Mac-1", "CR3"], "monocytes, granulocytes, NK cells", B, WANT, false),
    a("CD11c", &["ITGAX"], "myeloid dendritic cells; monocytes", M, MUST, false),
    a("CD33", &["Siglec-3"], "myeloid cells", M, WANT, false),
    a("CD64", &["FcγRI", "FcgRI", "FCGR1A"], "monocytes; macrophages", M, WANT, false),
    a("CD32", &["FcγRII", "FcgRII"], "monocytes; B cells; neutrophils", M, OPT, false),
    a("CD163", &[], "monocytes; macrophages", M, WANT, false),
    a("CD206", &["MRC1", "mannose receptor"], "macrophages", M, WANT, false),
    a("CD86", &["B7-2"], "monocytes; DCs; activated B cells", M, WANT, false),
    a("CD80", &["B7-1"], "activated antigen-presenting cells", D, OPT, false),
    a("CD40", &[], "B cells; DCs; monocytes", D, OPT, false),
    a("CD83", &[], "mature dendritic cells", D, OPT, false),
    a("CD1c", &["BDCA-1"], "cDC2 dendritic cells", M, WANT, false),
    a("CD141", &["BDCA-3", "thrombomodulin"], "cDC1 dendritic cells", D, WANT, false),
    a("CLEC9A", &["CD370", "DNGR-1"], "cDC1 dendritic cells", D, OPT, false),
    a("CD123", &["IL-3Rα", "IL3RA"], "plasmacytoid DCs; basophils", M, MUST, false),
    a("CD303", &["BDCA-2", "CLEC4C"], "plasmacytoid DCs", M, WANT, false),
    a("CD304", &["BDCA-4", "Neuropilin-1", "NRP1"], "plasmacytoid DCs; Treg", M, OPT, false),
    a("CX3CR1", &["fractalkine receptor"], "non-classical monocytes; effector T cells", M, OPT, false),
    a("CD15", &["SSEA-1", "Lewis X"], "neutrophils; eosinophils", B, MUST, false),
    a("CD66b", &["CEACAM8"], "granulocytes", B, MUST, false),
    a("CD62P", &["P-selectin"], "activated platelets", M, OPT, false),
    a("Siglec-8", &["SIGLEC8"], "eosinophils", M, WANT, false),
    a("FcεRIα", &["FceRI", "FcERI", "FcεRI"], "basophils; mast cells; DCs", M, WANT, false),
    a("CD203c", &["ENPP3"], "basophils; mast cells", M, OPT, false),
    // progenitors, other lineages
    a("CD34", &[], "haematopoietic stem and progenitor cells", D, MUST, false),
    a("CD90", &["Thy-1", "Thy1"], "stem cells; mouse T cells", M, WANT, false),
    a("CD133", &["Prominin-1", "PROM1"], "stem and progenitor cells", D, OPT, false),
    a("CD71", &["transferrin receptor", "TFRC"], "proliferating and erythroid cells", M, OPT, false),
    a("CD235a", &["Glycophorin A", "GYPA"], "red blood cells", B, OPT, false),
    a("CD41", &["ITGA2B", "GPIIb"], "platelets; megakaryocytes", B, OPT, false),
    a("CD61", &["ITGB3", "GPIIIa"], "platelets", B, OPT, false),
    a("CD44", &["Pgp-1", "H-CAM"], "memory and activated T cells; most leukocytes", B, WANT, false),
    a("CD43", &["Leukosialin", "SPN"], "T cells; B1 cells; myeloid cells", M, OPT, false),
    a("CD48", &["SLAMF2"], "most leukocytes", M, OPT, false),
    a("CD326", &["EpCAM"], "epithelial cells", B, WANT, false),
    a("Cytokeratin", &["pan-cytokeratin", "pan-CK"], "epithelial and tumour cells", M, WANT, true),
    a("p-STAT5", &["pSTAT5", "phospho-STAT5"], "IL-2 signalling", D, OPT, true),
    a("p-ERK", &["pERK", "phospho-ERK1/2"], "activation signalling", D, OPT, true),
    // mouse
    a("B220", &["CD45R", "CD45R/B220"], "(mouse) B cells", B, MUST, false),
    a("MHC II", &["I-A/I-E", "IA/IE", "MHC class II (mouse)"], "(mouse) B cells, DCs, macrophages", B, MUST, false),
    a("TCRb", &["TCRβ", "TCR beta"], "(mouse) αβ T cells", B, MUST, false),
    a("NK1.1", &["CD161c", "Klrb1c"], "(mouse, B6) NK and NKT cells", M, MUST, false),
    a("Ly6C", &["Ly-6C"], "(mouse) inflammatory monocytes; memory T cells", B, WANT, false),
    a("Ly6G", &["Ly-6G", "1A8"], "(mouse) neutrophils", B, MUST, false),
    a("Gr-1", &["Ly6C/Ly6G", "Ly-6G/Ly-6C"], "(mouse) neutrophils; monocytes", B, WANT, false),
    a("F4/80", &["Adgre1", "EMR1"], "(mouse) macrophages", M, MUST, false),
    a("Sca-1", &["Ly6A/E", "Ly-6A/E"], "(mouse) stem cells", M, WANT, false),
    a("Ter119", &["TER-119", "Ly76"], "(mouse) erythroid cells", B, OPT, false),
    a("CD49b", &["DX5", "ITGA2"], "(mouse) NK cells", M, WANT, false),
    a("Siglec-F", &["SiglecF"], "(mouse) eosinophils; alveolar macrophages", M, WANT, false),
    a("XCR1", &[], "cDC1 dendritic cells", D, WANT, false),
];

/// Pairs usually found on the same cells: added to the panel's co-expression list when both are in it.
pub const CO_EXPRESSED: &[(&str, &str)] = &[
    ("CD3", "CD4"),
    ("CD3", "CD8"),
    ("CD4", "CD25"),
    ("CD25", "CD127"),
    ("CD25", "FOXP3"),
    ("FOXP3", "Helios"),
    ("CD45RA", "CCR7"),
    ("CCR7", "CD27"),
    ("CD27", "CD28"),
    ("CCR7", "CD62L"),
    ("CD45RA", "CD45RO"),
    ("HLA-DR", "CD38"),
    ("PD-1", "CXCR5"),
    ("PD-1", "TIGIT"),
    ("PD-1", "TIM-3"),
    ("PD-1", "LAG-3"),
    ("PD-1", "TOX"),
    ("ICOS", "CXCR5"),
    ("CXCR3", "CCR6"),
    ("CCR4", "CCR6"),
    ("CD161", "TCR Va7.2"),
    ("CD57", "KLRG1"),
    ("Granzyme B", "Perforin"),
    ("IFN-γ", "TNF"),
    ("IFN-γ", "IL-2"),
    ("TNF", "IL-2"),
    ("CD69", "CD137"),
    ("CD19", "CD20"),
    ("CD19", "IgD"),
    ("CD27", "IgD"),
    ("IgD", "IgM"),
    ("CD24", "CD38"),
    ("CD38", "CD27"),
    ("CD56", "CD16"),
    ("NKG2A", "NKG2C"),
    ("CD56", "NKG2A"),
    ("CD14", "CD16"),
    ("CD11c", "HLA-DR"),
    ("CD123", "HLA-DR"),
    ("CD123", "CD303"),
    ("CD1c", "CD11c"),
    ("CD141", "CLEC9A"),
    ("CD15", "CD66b"),
    ("CD11b", "CD16"),
    ("CD34", "CD117"),
    ("CD34", "CD38"),
    ("Ly6C", "CD11b"),
    ("Ly6G", "CD11b"),
    ("F4/80", "CD11b"),
];

/// A name compared without letter case, spaces, hyphens, slashes, dots or underscores, Greek letters spelt out
/// (`IFN-γ`, `IFNg` and `IFN gamma` are one name).
pub fn key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'α' | 'Α' => out.push('a'),
            'β' | 'Β' => out.push('b'),
            'γ' | 'Γ' => out.push('g'),
            'δ' | 'Δ' => out.push('d'),
            'ε' | 'Ε' => out.push('e'),
            'κ' => out.push('k'),
            'λ' => out.push('l'),
            ' ' | '-' | '/' | '.' | '_' | '\u{2013}' => {}
            c => out.extend(c.to_lowercase()),
        }
    }
    for (w, r) in [("alpha", "a"), ("beta", "b"), ("gamma", "g"), ("delta", "d"), ("epsilon", "e"), ("kappa", "k"), ("lambda", "l")] {
        if out.contains(w) && out != w {
            out = out.replace(w, r);
        }
    }
    out
}

/// The table's entry for a name or any of its other names.
pub fn find(name: &str) -> Option<&'static Antigen> {
    let k = key(name);
    if k.is_empty() {
        return None;
    }
    ANTIGENS.iter().find(|a| key(a.name) == k).or_else(|| ANTIGENS.iter().find(|a| a.aliases.iter().any(|x| key(x) == k)))
}

/// Everyday starting lists for a new panel: (id, title, antigens). Ordinary textbook choices written for StreamFLOW,
/// not published panels; every antigen is in [`ANTIGENS`], which gives its class, priority and partners.
pub const STARTING_LISTS: [(&str, &str, [&str; 13]); 5] = [
    ("treg", "Regulatory T cell", ["CD45", "CD3", "CD4", "CD8", "CD25", "CD127", "FOXP3", "Helios", "CD45RA", "CD39", "CTLA-4", "Ki-67", "HLA-DR"]),
    ("tcell", "T cell memory", ["CD45", "CD3", "CD4", "CD8", "CD45RA", "CCR7", "CD27", "CD28", "CD95", "CD127", "CD25", "PD-1", "HLA-DR"]),
    ("bcell", "B cell", ["CD45", "CD3", "CD19", "CD20", "CD27", "IgD", "IgM", "IgG", "CD38", "CD24", "CD21", "CD10", "CD138"]),
    ("nk", "NK cell", ["CD45", "CD3", "CD14", "CD56", "CD16", "NKG2A", "NKG2C", "NKG2D", "NKp46", "CD57", "CD94", "KIR2DL1", "CD69"]),
    ("myeloid", "Myeloid", ["CD45", "CD3", "CD19", "CD14", "CD16", "HLA-DR", "CD11c", "CD123", "CD1c", "CD141", "CD11b", "CD33", "CD64"]),
];

/// Every name an antigen goes by: the name given first, then the table's name and other names (when it knows it).
pub fn names(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    if let Some(a) = find(name) {
        for n in std::iter::once(a.name).chain(a.aliases.iter().copied()) {
            if !out.iter().any(|o| key(o) == key(n)) {
                out.push(n.to_string());
            }
        }
    }
    out
}

/// Whether two names are the same antigen (the same name, or names of one table entry).
pub fn same(a: &str, b: &str) -> bool {
    if key(a) == key(b) {
        return true;
    }
    matches!((find(a), find(b)), (Some(x), Some(y)) if std::ptr::eq(x, y))
}

/// Whether the two antigens are usually on the same cells.
pub fn co_expressed(a: &str, b: &str) -> bool {
    CO_EXPRESSED.iter().any(|(x, y)| (same(x, a) && same(y, b)) || (same(x, b) && same(y, a)))
}

/// Table entries for what the user is typing, best first: the name, then another name, starting with it; then
/// either containing it; then the cells it marks containing it (typing `Treg` finds FOXP3 and CD25).
pub fn search(query: &str, limit: usize) -> Vec<&'static Antigen> {
    let q = key(query);
    let words = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let rank = |a: &Antigen| -> Option<u8> {
        let n = key(a.name);
        let al: Vec<String> = a.aliases.iter().map(|x| key(x)).collect();
        if n == q || al.iter().any(|x| *x == q) {
            Some(0)
        } else if n.starts_with(&q) {
            Some(1)
        } else if al.iter().any(|x| x.starts_with(&q)) {
            Some(2)
        } else if n.contains(&q) || al.iter().any(|x| x.contains(&q)) {
            Some(3)
        } else if words.len() >= 3 && a.cells.to_lowercase().contains(&words) {
            Some(4)
        } else {
            None
        }
    };
    let mut hits: Vec<(u8, usize, &'static Antigen)> = ANTIGENS.iter().enumerate().filter_map(|(i, a)| rank(a).map(|r| (r, i, a))).collect();
    // shorter names first within a rank (CD4 before CD45 before CD45RA), then table order
    hits.sort_by_key(|&(r, i, a)| (r, key(a.name).len(), i));
    hits.into_iter().take(limit).map(|(_, _, a)| a).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_names_find_the_same_antigen() {
        assert_eq!(find("CD279").map(|a| a.name), Some("PD-1"));
        assert_eq!(find("cd197").map(|a| a.name), Some("CCR7"));
        assert_eq!(find("HLA DR").map(|a| a.name), Some("HLA-DR"));
        assert_eq!(find("IFN gamma").map(|a| a.name), Some("IFN-γ"));
        assert_eq!(find("IFNg").map(|a| a.name), Some("IFN-γ"));
        assert_eq!(find("TCR γδ").map(|a| a.name), Some("TCRgd"));
        assert_eq!(find("Foxp3").map(|a| a.name), Some("FOXP3"));
        assert_eq!(find("CD45R").map(|a| a.name), Some("B220"));
        assert!(find("").is_none());
        assert!(find("not an antigen").is_none());
        assert!(same("PD-1", "CD279") && same("CD25", "IL-2Rα") && !same("CD4", "CD8"));
        assert_eq!(names("CD279"), ["CD279", "PD-1", "PDCD1"]);
        assert_eq!(names("Unknown-9"), ["Unknown-9"]);
    }

    #[test]
    fn typing_suggests_the_closest_names_first() {
        let s: Vec<&str> = search("CD4", 4).iter().map(|a| a.name).collect();
        assert_eq!(s[0], "CD4");
        assert!(s.contains(&"CD45"), "{s:?}");
        assert_eq!(search("CD279", 3)[0].name, "PD-1");
        assert_eq!(search("pd", 3)[0].name, "PD-1");
        let treg: Vec<&str> = search("Treg", 10).iter().map(|a| a.name).collect();
        assert!(treg.contains(&"FOXP3") && treg.contains(&"CD25"), "{treg:?}");
        assert!(search("  ", 5).is_empty());
        assert!(search("CD", 5).len() == 5);
    }

    #[test]
    fn the_table_is_consistent() {
        // no name or other name belongs to two entries, and every co-expression pair names known antigens
        let mut seen = std::collections::HashMap::new();
        for a in ANTIGENS {
            for n in std::iter::once(a.name).chain(a.aliases.iter().copied()) {
                if let Some(prev) = seen.insert(key(n), a.name) {
                    assert_eq!(prev, a.name, "{n} names both {prev} and {}", a.name);
                }
            }
        }
        for (x, y) in CO_EXPRESSED {
            assert!(find(x).is_some() && find(y).is_some(), "{x} / {y}");
        }
        assert!(co_expressed("CD279", "CXCR5") && co_expressed("CD25", "CD4") && !co_expressed("CD4", "CD8"));
        assert!(ANTIGENS.len() >= 150, "{}", ANTIGENS.len());
    }
}
