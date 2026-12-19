//! Regression panels for the Panel Builder on real data: five everyday panels of 13 antigens and a viability dye
//! each (T cell, B cell, NK cell, myeloid, regulatory T cell) must be placed whole on both example cytometers that
//! have room for them (14 detectors or more), with every rule kept.
//!
//!     set SF_BENCH_DYES=<dye library folder>
//!     set SF_BENCH_PRODUCTS=<antibody product list .json>
//!     cargo test --release -p sf-core --test panel_regression -- --ignored --nocapture
//!
//! Without both variables the test does nothing. The rows are made as the app makes them: density, priority and
//! the inside-the-cell flag from the antigen table; offers from the product list under any of the antigen's names,
//! or the database's best per detector when the list has none ("any dye"); co-expressed pairs from the table; the
//! widely-sold preference on. The marker lists are ordinary textbook choices, not a published panel.

use sf_core::antibodies::Products;
use sf_core::antigens;
use sf_core::dyelib::DyeLibrary;
use sf_core::panelbuild::{example_cytometers, fallback_offers, special_dyes, suggest_sold, Density, Kind, Marker, Options, Special};
use std::path::PathBuf;

const PANELS: [(&str, [&str; 13]); 5] = [
    ("T cell", ["CD45", "CD3", "CD4", "CD8", "CD45RA", "CCR7", "CD27", "CD28", "CD95", "CD127", "CD25", "PD-1", "HLA-DR"]),
    ("B cell", ["CD45", "CD3", "CD19", "CD20", "CD27", "IgD", "IgM", "IgG", "CD38", "CD24", "CD21", "CD10", "CD138"]),
    ("NK cell", ["CD45", "CD3", "CD14", "CD56", "CD16", "NKG2A", "NKG2C", "NKG2D", "NKp46", "CD57", "CD94", "KIR2DL1", "CD69"]),
    ("Myeloid", ["CD45", "CD3", "CD19", "CD14", "CD16", "HLA-DR", "CD11c", "CD123", "CD1c", "CD141", "CD11b", "CD33", "CD64"]),
    ("Regulatory T cell", ["CD45", "CD3", "CD4", "CD8", "CD25", "CD127", "FOXP3", "Helios", "CD45RA", "CD39", "CTLA-4", "Ki-67", "HLA-DR"]),
];

#[test]
#[ignore]
fn everyday_panels_are_placed_whole_on_the_example_cytometers() {
    let (Some(dyes), Some(prods)) = (std::env::var_os("SF_BENCH_DYES").map(PathBuf::from), std::env::var_os("SF_BENCH_PRODUCTS").map(PathBuf::from)) else {
        eprintln!("SF_BENCH_DYES and SF_BENCH_PRODUCTS not set: nothing checked");
        return;
    };
    let lib = DyeLibrary::load_dir(&dyes);
    let products = Products::parse(&std::fs::read_to_string(&prods).expect("product list")).expect("products parse");
    let known = |d: &str| lib.get(d).is_some_and(|r| r.excitation.len() > 1 && r.emission.len() > 1);
    let sold = products.availability(|p| p.reacts_with("human"));
    let mut failures: Vec<String> = Vec::new();
    for cyt in example_cytometers().into_iter().filter(|c| c.detector_count() >= 14) {
        let any_dye = fallback_offers(&cyt, &lib, &sold, 3);
        let viability = special_dyes(&cyt, &lib, Special::FixableViability);
        eprintln!("== {} ({} detectors); any-dye list {} dyes, fixable viability dyes {}", cyt.name, cyt.detector_count(), any_dye.len(), viability.len());
        for (title, names) in PANELS {
            let mut markers: Vec<Marker> = names
                .iter()
                .map(|n| {
                    let a = antigens::find(n).unwrap_or_else(|| panic!("{n} is not in the antigen table"));
                    Marker { name: n.to_string(), density: a.density, priority: a.priority, intracellular: a.intracellular, ..Marker::default() }
                })
                .collect();
            markers.push(Marker { name: "Viability".into(), density: Density::Bright, kind: Kind::Viability { fixable: true, in_dump: false }, ..Marker::default() });
            let mut from_list = 0;
            let mut offers: Vec<Vec<String>> = names
                .iter()
                .map(|n| {
                    let mut v: Vec<String> = Vec::new();
                    for name in antigens::names(n) {
                        for p in products.for_antigen(&name).iter().filter(|p| !p.discontinued && p.reacts_with("human")) {
                            if !v.contains(&p.dye) && known(&p.dye) {
                                v.push(p.dye.clone());
                            }
                        }
                    }
                    if v.is_empty() {
                        any_dye.clone()
                    } else {
                        from_list += 1;
                        v
                    }
                })
                .collect();
            offers.push(viability.clone());
            let mut pairs: Vec<(String, String)> = Vec::new();
            for (i, a) in names.iter().enumerate() {
                for b in &names[i + 1..] {
                    if antigens::co_expressed(a, b) {
                        pairs.push((a.to_string(), b.to_string()));
                    }
                }
            }
            let t = std::time::Instant::now();
            let s = suggest_sold(&markers, &offers, &pairs, &lib, &cyt, Options::default(), &sold);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            let av: Vec<f64> = (0..names.len()).filter_map(|i| s.assign[i].as_ref()).map(|d| sold.get(d).copied().unwrap_or(0.0)).collect();
            eprintln!(
                "{title:<18} placed {:>2} of {:>2} | {from_list:>2} antigens from the product list, {} pairs | {} | {ms:>4.0} ms | score {:>7.3} | mean availability {:.2} | notes {}",
                s.placed(),
                markers.len(),
                pairs.len(),
                s.method.label(),
                s.score,
                av.iter().sum::<f64>() / av.len().max(1) as f64,
                s.notes.len()
            );
            let line: Vec<String> = markers.iter().zip(&s.assign).map(|(m, a)| format!("{}={}", m.name, a.as_deref().unwrap_or("-"))).collect();
            eprintln!("    {}", line.join(", "));
            for (i, why) in &s.unplaced {
                eprintln!("    not placed: {} - {why}", markers[*i].name);
            }
            if !s.check.is_empty() {
                failures.push(format!("{}, {title}: a rule is broken: {:?}", cyt.name, s.check));
            }
            if s.placed() != markers.len() {
                failures.push(format!("{}, {title}: {} of {} placed", cyt.name, s.placed(), markers.len()));
            }
            // the same inputs give the same panel
            let again = suggest_sold(&markers, &offers, &pairs, &lib, &cyt, Options::default(), &sold);
            if again.assign != s.assign {
                failures.push(format!("{}, {title}: a second run gave another panel", cyt.name));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
