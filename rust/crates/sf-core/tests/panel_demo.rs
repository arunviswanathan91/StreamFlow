//! Writes the data of the Panel Builder v2 screen demo (`.taste/demo-panel-builder-v2/data.js`) from the engine, so
//! every panel, number and reason the demo shows is what the app computes: nothing in the demo is typed in.
//!
//!     set SF_BENCH_DYES=<dye library folder>
//!     set SF_BENCH_PRODUCTS=<antibody product list .json>
//!     set SF_DEMO_OUT=<path of data.js to write>
//!     cargo test --release -p sf-core --test panel_demo -- --ignored --nocapture
//!
//! Without the three variables the test does nothing. Five everyday starting lists (ordinary textbook choices, not
//! a published panel) on the first example cytometer, each fitted twice: with only the fluorochromes the product
//! list sells for each antigen, and with any fluorochrome of the database where the list has none. Rows are made as
//! the app makes them (antigen table, product list under any name, co-expressed pairs, widely-sold preference).

use sf_core::antibodies::{Product, Products};
use sf_core::antigens;
use sf_core::dyelib::DyeLibrary;
use sf_core::json::Json;
use sf_core::panelbuild::{example_cytometers, fallback_offers, nm_colour, special_dyes, spread, suggest_sold, Cytometer, Density, Kind, Marker, Options, Sold, Special};
use std::path::PathBuf;

const LISTS: [(&str, &str, [&str; 13]); 5] = [
    ("treg", "Regulatory T cell", ["CD45", "CD3", "CD4", "CD8", "CD25", "CD127", "FOXP3", "Helios", "CD45RA", "CD39", "CTLA-4", "Ki-67", "HLA-DR"]),
    ("tcell", "T cell memory", ["CD45", "CD3", "CD4", "CD8", "CD45RA", "CCR7", "CD27", "CD28", "CD95", "CD127", "CD25", "PD-1", "HLA-DR"]),
    ("bcell", "B cell", ["CD45", "CD3", "CD19", "CD20", "CD27", "IgD", "IgM", "IgG", "CD38", "CD24", "CD21", "CD10", "CD138"]),
    ("nk", "NK cell", ["CD45", "CD3", "CD14", "CD56", "CD16", "NKG2A", "NKG2C", "NKG2D", "NKp46", "CD57", "CD94", "KIR2DL1", "CD69"]),
    ("myeloid", "Myeloid", ["CD45", "CD3", "CD19", "CD14", "CD16", "HLA-DR", "CD11c", "CD123", "CD1c", "CD141", "CD11b", "CD33", "CD64"]),
];

fn s(v: &str) -> Json {
    Json::Str(v.to_string())
}
fn arr<T>(v: impl IntoIterator<Item = T>, f: impl Fn(T) -> Json) -> Json {
    Json::Arr(v.into_iter().map(f).collect())
}
fn rgb(nm: Option<f64>) -> Json {
    match nm {
        Some(nm) => arr(nm_colour(nm), |c| Json::num(f64::from(c))),
        None => Json::Null,
    }
}
fn round(v: f64) -> Json {
    Json::num((v * 1e4).round() / 1e4)
}

struct Ctx<'a> {
    lib: &'a DyeLibrary,
    products: &'a Products,
    cyt: &'a Cytometer,
    sold: &'a Sold,
    any_dye: Vec<String>,
    viability: Vec<String>,
}

impl Ctx<'_> {
    fn products_for(&self, name: &str) -> Vec<&Product> {
        let mut out: Vec<&Product> = Vec::new();
        for n in antigens::names(name) {
            for p in self.products.for_antigen(&n).iter().filter(|p| !p.discontinued && p.reacts_with("human")) {
                if !out.iter().any(|q| std::ptr::eq(*q, p)) {
                    out.push(p);
                }
            }
        }
        out
    }

    fn sold_for(&self, name: &str) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for p in self.products_for(name) {
            if !v.contains(&p.dye) && self.lib.get(&p.dye).is_some_and(|r| r.excitation.len() > 1 && r.emission.len() > 1) {
                v.push(p.dye.clone());
            }
        }
        v
    }

    /// The offers of one row, as the app derives them; the flag says they came from the product list.
    fn offers(&self, m: &Marker, any: bool) -> (Vec<String>, bool) {
        let fallback = || if any { self.any_dye.clone() } else { Vec::new() };
        match &m.kind {
            Kind::Antigen => {
                let v = self.sold_for(&m.name);
                if v.is_empty() {
                    (fallback(), false)
                } else {
                    (v, true)
                }
            }
            Kind::Dump(members) => {
                let with: Vec<&String> = members.iter().filter(|a| !self.products_for(a).is_empty()).collect();
                if with.is_empty() {
                    (fallback(), false)
                } else {
                    let mut v = self.sold_for(with[0]);
                    for a in &with[1..] {
                        let o = self.sold_for(a);
                        v.retain(|d| o.contains(d));
                    }
                    (v, true)
                }
            }
            Kind::Viability { .. } => (self.viability.clone(), false),
            Kind::Reporter | Kind::Reserved(_) => (Vec::new(), false),
        }
    }

    fn fit(&self, markers: &[Marker], pairs: &[(String, String)], any: bool) -> Json {
        let made: Vec<(Vec<String>, bool)> = markers.iter().map(|m| self.offers(m, any)).collect();
        let offers: Vec<Vec<String>> = made.iter().map(|m| m.0.clone()).collect();
        // the time of one run, the median of five
        let mut ms = Vec::new();
        let mut res = None;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            res = Some(suggest_sold(markers, &offers, pairs, self.lib, self.cyt, Options::default(), self.sold));
            ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
        ms.sort_by(f64::total_cmp);
        let r = res.unwrap();
        assert!(r.check.is_empty(), "{:?}", r.check);
        let sp = spread(markers, &r.assign, pairs, self.lib, self.cyt);
        let em = |d: &str| self.lib.get(d).and_then(|x| x.em_max_nm);
        let avail = |d: &str| self.sold.get(d).copied().unwrap_or(0.0);
        let assign = arr(0..markers.len(), |i| {
            let (Some(d), Some(w)) = (&r.assign[i], &r.why[i]) else { return Json::Null };
            let prods: Vec<&Product> = if markers[i].kind == Kind::Antigen { self.products_for(&markers[i].name).into_iter().filter(|p| &p.dye == d).collect() } else { Vec::new() };
            let mut vendors: Vec<&str> = prods.iter().map(|p| p.vendor.as_str()).collect();
            vendors.sort_unstable();
            vendors.dedup();
            let mut first = prods.clone();
            first.sort_by(|a, b| a.vendor.cmp(&b.vendor).then(a.catalogue.cmp(&b.catalogue)));
            Json::obj()
                .with("dye", s(d))
                .with("li", Json::num(w.detector.0 as f64))
                .with("di", Json::num(w.detector.1 as f64))
                .with("signal", round(w.signal))
                .with("brightness", w.brightness.map_or(Json::Null, |b| Json::num(f64::from(b))))
                .with("avail", round(avail(d)))
                .with("options", Json::num(w.options as f64))
                .with("rgb", rgb(em(d)))
                .with("fromList", Json::Bool(made[i].1 && !prods.is_empty()))
                .with("vendors", Json::num(vendors.len() as f64))
                .with("products", Json::num(prods.len() as f64))
                .with("product", first.first().map_or(Json::Null, |p| Json::obj().with("vendor", s(&p.vendor)).with("cat", s(&p.catalogue)).with("clone", s(&p.clone)).with("rrid", s(&p.rrid))))
                .with("alike", w.most_alike.map_or(Json::Null, |(c, k)| Json::Arr(vec![round(c), Json::num(k as f64)])))
                .with("spillIn", w.spill_in.map_or(Json::Null, |(v, k)| Json::Arr(vec![round(v), Json::num(k as f64)])))
        });
        let alts = arr(&r.alternatives, |list| {
            arr(list.iter(), |a| {
                Json::obj()
                    .with("dye", s(&a.dye))
                    .with("li", Json::num(a.detector.0 as f64))
                    .with("di", Json::num(a.detector.1 as f64))
                    .with("delta", a.delta.map_or(Json::Null, round))
                    .with("signal", round(a.signal))
                    .with("brightness", a.brightness.map_or(Json::Null, |b| Json::num(f64::from(b))))
                    .with("clash", a.clash.map_or(Json::Null, |k| Json::num(k as f64)))
                    .with("weak", Json::Bool(a.weak))
                    .with("avail", round(avail(&a.dye)))
                    .with("rgb", rgb(em(&a.dye)))
            })
        });
        let matrix = |m: &Vec<Vec<f64>>| arr(m, |row| arr(row, |v| round(*v)));
        eprintln!(
            "    {:<5} placed {:>2} of {:>2} | {:>3.0} ms | {} | score {:>7.3} | complexity {:.1} | notes {} | not placed: {}",
            if any { "any" } else { "sold" },
            r.placed(),
            markers.iter().filter(|m| m.kind.takes_dye()).count(),
            ms[2],
            r.method.label(),
            r.score,
            sp.complexity,
            r.notes.len(),
            r.unplaced.iter().map(|(i, _)| markers[*i].name.as_str()).collect::<Vec<_>>().join(", ")
        );
        Json::obj()
            .with("placed", Json::num(r.placed() as f64))
            .with("ms", round(ms[2]))
            .with("method", s(r.method.label()))
            .with("score", round(r.score))
            .with("complexity", round(sp.complexity))
            .with("notes", arr(&r.notes, |n| s(n)))
            .with("unplaced", arr(&r.unplaced, |(i, why)| Json::Arr(vec![Json::num(*i as f64), s(why)])))
            .with("check", arr(&r.check, |c| s(c)))
            .with("assign", assign)
            .with("alts", alts)
            .with("spill", matrix(&sp.spill))
            .with("cost", matrix(&sp.cost))
    }
}

#[test]
#[ignore]
fn write_the_panel_builder_demo_data() {
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let (Some(dyes), Some(prods), Some(out)) = (var("SF_BENCH_DYES"), var("SF_BENCH_PRODUCTS"), var("SF_DEMO_OUT")) else {
        eprintln!("SF_BENCH_DYES, SF_BENCH_PRODUCTS and SF_DEMO_OUT not set: nothing written");
        return;
    };
    let lib = DyeLibrary::load_dir(&dyes);
    let products = Products::parse(&std::fs::read_to_string(&prods).expect("product list")).expect("products parse");
    let cyt = example_cytometers().remove(0);
    let sold = products.availability(|p| p.reacts_with("human"));
    let ctx = Ctx { lib: &lib, products: &products, cyt: &cyt, sold: &sold, any_dye: fallback_offers(&cyt, &lib, &sold, 3), viability: special_dyes(&cyt, &lib, Special::FixableViability) };

    let mut panels = Vec::new();
    for (k, (id, title, names)) in LISTS.iter().enumerate() {
        let mut markers: Vec<Marker> = names
            .iter()
            .map(|n| {
                let a = antigens::find(n).unwrap_or_else(|| panic!("{n} is not in the antigen table"));
                Marker { name: n.to_string(), density: a.density, priority: a.priority, intracellular: a.intracellular, ..Marker::default() }
            })
            .collect();
        // the first list also shows the other kinds of row: a dump channel the viability dye shares, and a detector
        // kept free for a reporter
        let full = k == 0;
        markers.push(Marker { name: "Viability".into(), density: Density::Bright, kind: Kind::Viability { fixable: true, in_dump: full }, ..Marker::default() });
        if full {
            markers.push(Marker { name: "Dump".into(), density: Density::Bright, kind: Kind::Dump(vec!["CD14".into(), "CD19".into(), "CD56".into()]), ..Marker::default() });
            markers.push(Marker { name: "Kept free for GFP".into(), kind: Kind::Reserved(Some((1, 0))), ..Marker::default() });
        }
        let mut pairs: Vec<(String, String)> = Vec::new();
        for (i, a) in names.iter().enumerate() {
            for b in &names[i + 1..] {
                if antigens::co_expressed(a, b) {
                    pairs.push((a.to_string(), b.to_string()));
                }
            }
        }
        eprintln!("{title}: {} rows, {} pairs on the same cells", markers.len(), pairs.len());
        let rows = arr(&markers, |m| {
            let mut o = Json::obj()
                .with("name", s(&m.name))
                .with("kind", s(m.kind.label()))
                .with("density", s(m.density.label()))
                .with("priority", s(m.priority.label()))
                .with("inside", Json::Bool(m.intracellular))
                .with("cells", s(antigens::find(&m.name).map_or("", |a| a.cells)));
            match &m.kind {
                Kind::Dump(members) => o = o.with("members", arr(members, |x| s(x))),
                Kind::Viability { fixable, in_dump } => o = o.with("fixable", Json::Bool(*fixable)).with("inDump", Json::Bool(*in_dump)),
                Kind::Reserved(Some(d)) => o = o.with("free", Json::Arr(vec![Json::num(d.0 as f64), Json::num(d.1 as f64)])),
                _ => {}
            }
            o
        });
        panels.push(
            Json::obj()
                .with("id", s(id))
                .with("title", s(title))
                .with("rows", rows)
                .with("pairs", arr(&pairs, |(a, b)| Json::Arr(vec![s(a), s(b)])))
                .with("modes", Json::obj().with("sold", ctx.fit(&markers, &pairs, false)).with("any", ctx.fit(&markers, &pairs, true))),
        );
    }

    let mut count: std::collections::BTreeMap<&str, usize> = Default::default();
    for p in products.by_antigen.values().flatten().filter(|p| !p.discontinued && p.reacts_with("human")) {
        *count.entry(p.vendor.as_str()).or_default() += 1;
    }
    let mut vendors: Vec<(&str, usize)> = count.into_iter().collect();
    vendors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let lasers = arr(&cyt.lasers, |l| {
        Json::obj()
            .with("name", s(&l.name))
            .with("nm", Json::num(l.nm))
            .with("power", l.power_mw.map_or(Json::Null, Json::num))
            .with("rgb", rgb(Some(l.nm)))
            .with("dets", arr(&l.detectors, |d| Json::obj().with("name", s(&d.name)).with("filter", s(&d.filter.label()))))
    });
    let data = Json::obj()
        .with("species", s("human"))
        .with("dyes", Json::num(lib.dyes.len() as f64))
        .with("antigenTable", Json::num(antigens::ANTIGENS.len() as f64))
        .with("cyt", Json::obj().with("name", s(&cyt.name)).with("note", s(&cyt.note)).with("lasers", lasers))
        .with(
            "productList",
            Json::obj()
                .with("source", s(products.source.split(':').next().unwrap_or("").split(',').next().unwrap_or("").trim()))
                .with("retrieved", s(&products.retrieved))
                .with("records", Json::num(products.by_antigen.values().map(Vec::len).sum::<usize>() as f64))
                .with("antigens", Json::num(products.by_antigen.len() as f64))
                .with("vendors", arr(&vendors, |(v, n)| Json::Arr(vec![s(v), Json::num(*n as f64)]))),
        )
        .with("panels", Json::Arr(panels));
    let text = format!("/* Written by sf-core tests/panel_demo.rs from the engine: do not edit. */\nwindow.PB2 = {};\n", data.write());
    std::fs::write(&out, text).expect("write data.js");
    eprintln!("wrote {}", out.display());
}
