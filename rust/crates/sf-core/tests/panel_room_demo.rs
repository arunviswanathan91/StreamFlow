//! Writes the data of the Panel Builder v3 demo (`.taste/demo-panel-builder-v3/data.js`): two markers in one colour,
//! room for one more, FMO tubes in order, brightness from measured tubes. Everything the demo shows comes from here.
//!
//!     SF_BENCH_DYES, SF_BENCH_PRODUCTS, SF_BENCH_TUBES ([[dye, stain index], ...]), SF_DEMO_OUT
//!     cargo test --release -p sf-core --test panel_room_demo -- --ignored --nocapture

use sf_core::antibodies::Products;
use sf_core::antigens;
use sf_core::dyelib::DyeLibrary;
use sf_core::json::Json;
use sf_core::panel::hotspots;
use sf_core::panelbuild::*;
use sf_core::panelroom::*;
use std::path::PathBuf;

const ROWS: [&str; 18] = ["CD45", "CD3", "CD4", "CD8", "CD45RA", "CCR7", "CD25", "CD127", "PD-1", "CD19", "IgD", "CD38", "CD14", "CD16", "CD56", "HLA-DR", "CD11c", "CD123"];
const SMALL: [&str; 13] = ["CD45", "CD3", "CD4", "CD8", "CD45RA", "CCR7", "CD27", "CD28", "CD95", "CD127", "CD25", "PD-1", "HLA-DR"];
/// Pairs on different cells, with the marker of the panel that is on one side only.
const PAIRS: [(&str, &str, &str); 3] = [("CD8", "IgD", "CD19"), ("PD-1", "CD123", "CD3"), ("CD127", "CD11c", "CD3")];

fn s(v: &str) -> Json {
    Json::Str(v.to_string())
}
fn n(v: f64) -> Json {
    Json::num(if v.is_finite() { (v * 1e3).round() / 1e3 } else { 99.0 })
}
fn arr<T>(v: impl IntoIterator<Item = T>, f: impl Fn(T) -> Json) -> Json {
    Json::Arr(v.into_iter().map(f).collect())
}
fn rgb(nm: Option<f64>) -> Json {
    nm.map_or(Json::Null, |nm| arr(nm_colour(nm), |c| n(f64::from(c))))
}
fn det(d: DetRef) -> Json {
    arr([d.0, d.1], |x| n(x as f64))
}

#[test]
#[ignore]
fn write_the_panel_room_demo_data() {
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let (Some(dyes), Some(prods), Some(tubes), Some(out)) = (var("SF_BENCH_DYES"), var("SF_BENCH_PRODUCTS"), var("SF_BENCH_TUBES"), var("SF_DEMO_OUT")) else { return };
    let lib = DyeLibrary::load_dir(&dyes);
    let products = Products::parse(&std::fs::read_to_string(&prods).unwrap()).unwrap();
    let cyt = example_cytometers().remove(0);
    let sold = products.availability(|p| p.reacts_with("human"));
    let common: Vec<String> = sold.iter().filter(|x| *x.1 >= 0.15).map(|x| x.0.clone()).collect();
    let tubes: Vec<(String, f64)> = Json::parse(&std::fs::read_to_string(&tubes).unwrap()).unwrap().as_arr().unwrap().iter().map(|t| (t.as_arr().unwrap()[0].as_str().unwrap().to_string(), t.as_arr().unwrap()[1].as_f64().unwrap())).collect();
    let mine = my_brightness(&tubes, &lib).unwrap();
    let mylib = with_my_brightness(&lib, &mine);
    eprintln!("tubes: {} rated, {} shared; changed: {:?}", mine.dyes.len(), mine.shared, mine.dyes.iter().filter(|d| d.3 != Some(d.2)).collect::<Vec<_>>());

    let panel = |title: &str, names: &[&str], pairs: &[(&str, &str, &str)]| {
    let mut markers: Vec<Marker> = names.iter().map(|x| { let a = antigens::find(x).unwrap(); Marker { name: x.to_string(), density: a.density, priority: a.priority, intracellular: a.intracellular, ..Marker::default() } }).collect();
    markers.push(Marker { name: "Viability".into(), density: Density::Bright, priority: Priority::Must, kind: Kind::Viability { fixable: true, in_dump: false }, ..Marker::default() });
    let viability = special_dyes(&cyt, &lib, Special::FixableViability);
    let offers: Vec<Vec<String>> = markers
        .iter()
        .map(|m| {
            if m.kind != Kind::Antigen {
                return viability.clone();
            }
            let mut v: Vec<String> = Vec::new();
            for name in antigens::names(&m.name) {
                for p in products.for_antigen(&name).iter().filter(|p| !p.discontinued && p.reacts_with("human")) {
                    if !v.contains(&p.dye) && lib.get(&p.dye).is_some_and(|d| d.excitation.len() > 1 && d.emission.len() > 1) {
                        v.push(p.dye.clone());
                    }
                }
            }
            if v.is_empty() { fallback_offers(&cyt, &lib, &sold, 3) } else { v }
        })
        .collect();
    let mut same: Vec<(String, String)> = Vec::new();
    for (i, a) in names.iter().enumerate() {
        for b in &names[i + 1..] {
            if antigens::co_expressed(a, b) {
                same.push((a.to_string(), b.to_string()));
            }
        }
    }
    let at = |x: &str| names.iter().position(|r| *r == x).unwrap();
    let shares: Vec<Share> = pairs.iter().map(|(a, b, by)| Share { a: at(a), b: at(b), by: at(by) }).collect();

    let state = |lib: &DyeLibrary, on: &[Share]| {
        let t = std::time::Instant::now();
        let r = suggest_shared(&markers, &offers, &same, on, lib, &cyt, Options::default(), &sold).unwrap();
        assert!(r.check.is_empty(), "{:?}", r.check);
        let sp = spread(&markers, &r.assign, &same, lib, &cyt);
        let (rows, m, d) = signature_matrix(&r.assign, lib, &cyt);
        let h = hotspots(&m, d, rows.len()).unwrap();
        let mut sif = vec![0.0; markers.len()];
        rows.iter().zip(&h.sif).for_each(|(i, v)| sif[*i] = *v);
        on.iter().for_each(|x| sif[x.b] = sif[x.a]);
        let rm = room(&r.assign, &markers, &common, lib, &cyt);
        let fmo = fmo_order(&markers, &r.assign, &sp);
        eprintln!("shared {} | placed {} of {} | score {:.2} | worst {:.2} | {} ms | not placed {:?}\n   {:?}\n   room {:?}\n   fmo {:?}", on.len(), r.placed(), markers.len(), r.score, h.sif.iter().copied().fold(1.0, f64::max), t.elapsed().as_millis(),
            r.unplaced.iter().map(|u| markers[u.0].name.as_str()).collect::<Vec<_>>(), r.assign.iter().zip(&markers).map(|(a, m)| format!("{} {}", m.name, a.as_deref().unwrap_or("-"))).collect::<Vec<_>>(),
            rm.iter().map(|x| (&cyt.detector(x.detector).name, &x.dye, (x.own * 100.0).round() / 100.0, (x.worst * 100.0).round() / 100.0)).collect::<Vec<_>>(), fmo.iter().map(|f| (&markers[f.row].name, (f.received * 100.0).round() / 100.0, f.from.iter().map(|(k, _)| markers[*k].name.as_str()).collect::<Vec<_>>())).collect::<Vec<_>>());
        Json::obj()
            .with("placed", n(r.placed() as f64)).with("score", n(r.score)).with("notes", arr(&r.notes, |x| s(x)))
            .with("sif", arr(&sif, |v| n(*v)))
            .with("unplaced", arr(&r.unplaced, |u| Json::Arr(vec![n(u.0 as f64), s(&u.1)])))
            .with("assign", arr(0..markers.len(), |i| match (&r.assign[i], &r.why[i]) {
                (Some(x), Some(w)) => Json::obj().with("dye", s(x)).with("det", det(w.detector)).with("signal", n(w.signal)).with("bright", w.brightness.map_or(Json::Null, |b| n(f64::from(b)))).with("rgb", rgb(lib.get(x).and_then(|d| d.em_max_nm))).with("options", n(w.options as f64)),
                _ => Json::Null,
            }))
            .with("room", arr(&rm, |x| Json::obj().with("det", det(x.detector)).with("dye", s(&x.dye)).with("own", n(x.own)).with("worst", n(x.worst)).with("row", n(x.hurts.0 as f64)).with("then", n(x.hurts.1)).with("rgb", rgb(lib.get(&x.dye).and_then(|d| d.em_max_nm)))))
            .with("fmo", arr(&fmo, |f| Json::obj().with("row", n(f.row as f64)).with("dim", Json::Bool(f.dim)).with("got", n(f.received)).with("from", arr(&f.from, |k| n(k.0 as f64)))))
            .with("fc", arr([(false, false), (false, true), (true, false), (true, true)], |(mouse, blocked)| {
                let f = fc_advice(&markers, &r.assign, mouse, blocked);
                Json::obj().with("block", s(&f.block)).with("iso", arr(&f.isotype, |i| n(*i as f64))).with("notes", arr(&f.notes, |x| s(x)))
            }))
            .with("cost", arr(&sp.cost, |r| arr(r, |v| n(*v))))
    };
    let all = |lib: &DyeLibrary| arr(0..1usize << shares.len(), |k| state(lib, &shares.iter().enumerate().filter(|(i, _)| k >> i & 1 == 1).map(|(_, x)| *x).collect::<Vec<_>>()));
    Json::obj().with("title", s(title))
        .with("rows", arr(&markers, |m| Json::obj().with("name", s(&m.name)).with("kind", s(m.kind.label())).with("density", s(m.density.label())).with("priority", s(m.priority.label())).with("cells", s(antigens::find(&m.name).map_or("", |a| a.cells)))))
        .with("same", arr(&same, |(a, b)| arr([a, b], |x| s(x))))
        .with("shares", arr(&shares, |x| arr([x.a, x.b, x.by], |v| n(v as f64))))
        .with("base", all(&lib))
        .with("own", all(&mylib))
    };
    let data = Json::obj()
        .with("cyt", Json::obj().with("name", s(&cyt.name)).with("lasers", arr(&cyt.lasers, |l| Json::obj().with("name", s(&l.name)).with("nm", n(l.nm)).with("rgb", rgb(Some(l.nm))).with("dets", arr(&l.detectors, |d| Json::obj().with("name", s(&d.name)).with("filter", s(&d.filter.label())))))))
        .with("mine", Json::obj().with("shared", n(mine.shared as f64)).with("dyes", arr(&mine.dyes, |d| Json::Arr(vec![s(&d.0), n(d.1), n(f64::from(d.2)), d.3.map_or(Json::Null, |b| n(f64::from(b)))]))))
        .with("panels", Json::Arr(vec![panel("Broad blood, 19 rows", &ROWS, &PAIRS), panel("T cell memory, 14 rows", &SMALL, &[])]));
    std::fs::write(&out, format!("/* Written by sf-core tests/panel_room_demo.rs from the engine: do not edit. */\nwindow.PB3 = {};\n", data.write())).unwrap();
}
