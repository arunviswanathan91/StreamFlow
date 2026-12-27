//! Benchmark for the Panel Builder on real data (performance and memory audits, measurements 1 and 2).
//!
//!     set SF_BENCH_DYES=<dye library folder>
//!     set SF_BENCH_PRODUCTS=<antibody product list .json>
//!     cargo test --release -p sf-core --test bench_panel -- --ignored --nocapture
//!
//! Without both variables the test does nothing. One test only, run step by step: the counting allocator below
//! counts every allocation of this test binary, so nothing may run beside it.
//!
//! 1. `suggest()` time for 12, 14, 20 and 30 antigens (offers from the product list as the app makes them, topped
//!    up from `database_offers` like the app's "any dye" option), several runs each: min / median / max, and the
//!    search method used.
//! 2. `DyeLibrary::load_dir`: time (first and second read) and heap: peak live bytes while loading, live bytes
//!    kept after; the same with the previous library still held (a reload); and `Products::parse`.

use sf_core::antibodies::Products;
use sf_core::dyelib::DyeLibrary;
use sf_core::panelbuild::{database_offers, predict, suggest_sold, Curves, Cytometer, Density, Detector, Filter, Laser, Marker, Options, MIN_SIGNAL};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        unsafe {
            let p = System.alloc(l);
            if !p.is_null() {
                let now = LIVE.fetch_add(l.size(), Ordering::Relaxed) + l.size();
                PEAK.fetch_max(now, Ordering::Relaxed);
            }
            p
        }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe {
            System.dealloc(p, l);
            LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        unsafe {
            let q = System.realloc(p, l, new);
            if !q.is_null() {
                if new >= l.size() {
                    let now = LIVE.fetch_add(new - l.size(), Ordering::Relaxed) + (new - l.size());
                    PEAK.fetch_max(now, Ordering::Relaxed);
                } else {
                    LIVE.fetch_sub(l.size() - new, Ordering::Relaxed);
                }
            }
            q
        }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn mb(b: usize) -> String {
    format!("{:.1} MB", b as f64 / 1e6)
}

/// Peak live bytes above the starting level while `f` runs, and what it leaves live.
fn heap<T>(f: impl FnOnce() -> T) -> (T, usize, isize) {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let r = f();
    let peak = PEAK.load(Ordering::Relaxed) - base;
    let kept = LIVE.load(Ordering::Relaxed) as isize - base as isize;
    (r, peak, kept)
}

/// A 5-laser, 29-detector conventional layout (UV, violet, blue, yellow-green, red), so 30 antigens can be
/// placed. An example for the benchmark, not a real instrument's filter sheet.
fn big_cytometer() -> Cytometer {
    let bp = |c: f64, w: f64| Filter::BandPass { centre: c, width: w };
    let d = |name: &str, f: Filter| Detector { name: name.into(), filter: f, dichroic: None };
    let laser = |name: &str, nm: f64, p: f64, dets: Vec<Detector>| Laser { name: name.into(), nm, power_mw: Some(p), detectors: dets };
    Cytometer {
        name: "Bench 5-laser 29 colour".into(),
        note: "benchmark".into(),
        lasers: vec![
            laser("UV", 355.0, 60.0, vec![d("U1", bp(379.0, 28.0)), d("U2", bp(450.0, 50.0)), d("U3", bp(515.0, 30.0)), d("U4", bp(586.0, 15.0)), d("U5", bp(670.0, 25.0)), d("U6", bp(740.0, 35.0)), d("U7", bp(820.0, 60.0))]),
            laser("Violet", 405.0, 100.0, vec![d("V1", bp(431.0, 28.0)), d("V2", bp(470.0, 15.0)), d("V3", bp(525.0, 50.0)), d("V4", bp(586.0, 15.0)), d("V5", bp(610.0, 20.0)), d("V6", bp(670.0, 30.0)), d("V7", bp(710.0, 50.0)), d("V8", bp(780.0, 60.0))]),
            laser("Blue", 488.0, 50.0, vec![d("B1", bp(530.0, 30.0)), d("B2", bp(610.0, 20.0)), d("B3", bp(695.0, 40.0)), d("B4", bp(780.0, 60.0))]),
            laser("Yellow-green", 561.0, 50.0, vec![d("YG1", bp(586.0, 15.0)), d("YG2", bp(610.0, 20.0)), d("YG3", bp(670.0, 30.0)), d("YG4", bp(710.0, 50.0)), d("YG5", bp(780.0, 60.0))]),
            laser("Red", 640.0, 40.0, vec![d("R1", bp(670.0, 30.0)), d("R2", bp(710.0, 50.0)), d("R3", bp(730.0, 45.0)), d("R4", bp(780.0, 60.0)), d("R5", bp(820.0, 60.0))]),
        ],
    }
}

/// Kuhn's augmenting paths over antigen -> primary detector of each candidate dye.
fn max_placeable(offers: &[Vec<String>], lib: &DyeLibrary, cyt: &Cytometer) -> usize {
    let mut names: Vec<&str> = Vec::new();
    let mut curves: Vec<Curves> = Vec::new();
    for o in offers.iter().flatten() {
        if names.contains(&o.as_str()) {
            continue;
        }
        if let Some(c) = lib.get(o).and_then(Curves::of) {
            names.push(o);
            curves.push(c);
        }
    }
    let pred = predict(cyt, &curves.iter().collect::<Vec<_>>());
    let ok: Vec<bool> = (0..names.len()).map(|j| pred.signal[j] >= MIN_SIGNAL).collect();
    let adj: Vec<Vec<usize>> = offers
        .iter()
        .map(|o| {
            let mut d: Vec<usize> = o.iter().filter_map(|n| names.iter().position(|x| x == n)).filter(|&j| ok[j]).map(|j| pred.primary[j]).collect();
            d.sort_unstable();
            d.dedup();
            d
        })
        .collect();
    fn augment(u: usize, adj: &[Vec<usize>], seen: &mut [bool], owner: &mut [Option<usize>]) -> bool {
        for &d in &adj[u] {
            if !seen[d] {
                seen[d] = true;
                if owner[d].is_none_or(|v| augment(v, adj, seen, owner)) {
                    owner[d] = Some(u);
                    return true;
                }
            }
        }
        false
    }
    let mut owner = vec![None; pred.detectors.len()];
    let most = (0..adj.len()).filter(|&u| augment(u, &adj, &mut vec![false; pred.detectors.len()], &mut owner)).count();
    let reach: Vec<usize> = adj.iter().flatten().copied().collect();
    let none: Vec<String> = (0..pred.detectors.len()).filter(|d| !reach.contains(d)).map(|d| format!("{:?}", pred.detectors[d])).collect();
    if !none.is_empty() {
        eprintln!("      detectors no offered dye reads best in: {}", none.join(", "));
    }
    most
}

const ANTIGENS: [&str; 30] = [
    "CD45", "CD3", "CD4", "CD8", "HLA-DR", "CD45RA", "CD27", "CD38", "CD44", "CD25", "CD62L", "CCR7", "CD127", "PD-1", "CD19", "CD56", "CD14", "CD16", "CD20", "CD57", "CD28", "CD95", "CXCR5", "CCR6",
    "CXCR3", "CD161", "TCRgd", "CD11c", "CD123", "IgD",
];

#[test]
#[ignore]
fn panel_builder_on_real_data() {
    let (Some(dyes), Some(prods)) = (std::env::var_os("SF_BENCH_DYES").map(PathBuf::from), std::env::var_os("SF_BENCH_PRODUCTS").map(PathBuf::from)) else {
        eprintln!("SF_BENCH_DYES and SF_BENCH_PRODUCTS not set: nothing measured");
        return;
    };

    // ---- 2. loading ---------------------------------------------------------------------------------------
    eprintln!("== loading the dye library: {}", dyes.display());
    let t = Instant::now();
    let (lib, peak, kept) = heap(|| DyeLibrary::load_dir(&dyes));
    let first = t.elapsed();
    eprintln!("first read : {:>7.0} ms, peak live {} above start, kept {}", first.as_secs_f64() * 1e3, mb(peak), mb(kept.max(0) as usize));
    eprintln!("            {} dyes, {} with spectra, files {:?}, problems {}", lib.dyes.len(), lib.dyes.iter().filter(|d| d.has_spectra()).count(), lib.files, lib.problems.len());
    // a reload: the new library is built while the old one is still held
    let t = Instant::now();
    let (lib2, peak2, kept2) = heap(|| DyeLibrary::load_dir(&dyes));
    eprintln!("reload    : {:>7.0} ms, peak live {} above the held library, kept {} more (old one still held)", t.elapsed().as_secs_f64() * 1e3, mb(peak2), mb(kept2.max(0) as usize));
    drop(lib2);
    let total_live = LIVE.load(Ordering::Relaxed);
    eprintln!("            process live heap with one library: {}", mb(total_live));

    let text = std::fs::read_to_string(&prods).expect("product list");
    let t = Instant::now();
    let (products, ppeak, pkept) = heap(|| Products::parse(&text).expect("products parse"));
    eprintln!("products  : {:>7.0} ms, {} of JSON, peak live {}, kept {}", t.elapsed().as_secs_f64() * 1e3, mb(text.len()), mb(ppeak), mb(pkept.max(0) as usize));
    drop(text);

    // ---- 1. suggest -----------------------------------------------------------------------------------------
    let cyt = match std::env::var("SF_BENCH_CYT").as_deref() {
        Ok("example16") => sf_core::panelbuild::example_cytometers().remove(0),
        Ok("example10") => sf_core::panelbuild::example_cytometers().remove(1),
        _ => big_cytometer(),
    };
    let known = |d: &str| lib.get(d).is_some_and(|r| r.excitation.len() > 1 && r.emission.len() > 1);
    let t = Instant::now();
    let fallback = database_offers(&cyt, &lib, 3);
    eprintln!("== database_offers (the 'any dye' list): {} dyes in {:.0} ms", fallback.len(), t.elapsed().as_secs_f64() * 1e3);
    let offer_for = |name: &str| -> (Vec<String>, bool) {
        let mut v: Vec<String> = Vec::new();
        for p in products.for_antigen(name).iter().filter(|p| !p.discontinued && p.reacts_with("human")) {
            if !v.contains(&p.dye) && known(&p.dye) {
                v.push(p.dye.clone());
            }
        }
        if v.is_empty() {
            (fallback.clone(), true)
        } else {
            (v, false)
        }
    };
    let dens = [Density::Bright, Density::Bright, Density::Bright, Density::Bright, Density::Medium, Density::Medium, Density::Medium, Density::Medium, Density::Dim, Density::Dim];
    let pairs: Vec<(String, String)> = [("CD3", "CD4"), ("CD3", "CD8"), ("CD45RA", "CCR7"), ("CCR7", "CD27"), ("CD4", "CD25"), ("CD25", "CD127"), ("HLA-DR", "CD38"), ("PD-1", "HLA-DR"), ("CD19", "CD20"), ("CD19", "IgD"), ("CD56", "CD16"), ("CXCR5", "PD-1"), ("CCR6", "CXCR3")]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    // SF_BENCH_SOLD: how strongly widely sold fluorochromes are preferred, as a multiple of the engine's SOLD_W
    // (0 = off, 1 = as the app runs it)
    let sold_x: f64 = std::env::var("SF_BENCH_SOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let avail = products.availability(|p| p.reacts_with("human"));
    let sold: sf_core::panelbuild::Sold = avail.iter().map(|(d, a)| (d.clone(), a * sold_x)).collect();
    eprintln!("== suggest() on {} ({} detectors), release build, widely-sold preference x{sold_x}", cyt.name, cyt.detector_count());
    eprintln!("{:>3} {:>9} {:>11} {:>10} {:>8} {:>8} {:>8} {:>8}  {:>16}  {}", "n", "from list", "options", "method", "placed", "min ms", "med ms", "max ms", "panel fingerprint", "check");
    for n in [8usize, 10, 12, 13, 14, 20, 30].into_iter().filter(|&n| n <= cyt.detector_count() + 14) {
        let markers: Vec<Marker> = ANTIGENS[..n].iter().enumerate().map(|(k, a)| Marker { name: a.to_string(), density: dens[k % dens.len()], key: *a == "CD25", lock: None, ..Default::default() }).collect();
        let made: Vec<(Vec<String>, bool)> = ANTIGENS[..n].iter().map(|a| offer_for(a)).collect();
        let offers: Vec<Vec<String>> = made.iter().map(|m| m.0.clone()).collect();
        let from_list = made.iter().filter(|m| !m.1).count();
        let opts: Vec<usize> = offers.iter().map(Vec::len).collect();
        let runs = if n >= 20 { 5 } else { 10 };
        let mut ms = Vec::new();
        let mut last = None;
        for _ in 0..runs {
            let t = Instant::now();
            let s = suggest_sold(&markers, &offers, &pairs, &lib, &cyt, Options::default(), &sold);
            ms.push(t.elapsed().as_secs_f64() * 1e3);
            last = Some(s);
        }
        let s = last.unwrap();
        ms.sort_by(f64::total_cmp);
        let opt_text = format!("{}-{}", opts.iter().min().unwrap(), opts.iter().max().unwrap());
        // FNV-1a of the assignment and the score: the same fingerprint means the same panel, whatever the code
        let mut h: u64 = 0xcbf29ce484222325;
        for b in format!("{:?}|{:.6}", s.assign, s.score).bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
        eprintln!("{:>3} {:>9} {:>11} {:>10} {:>8} {:>8.0} {:>8.0} {:>8.0}  {:>16x}  {}", n, from_list, opt_text, s.method.label(), s.placed(), ms[0], ms[ms.len() / 2], ms[ms.len() - 1], h, if s.check.is_empty() { "ok".to_string() } else { format!("{:?}", s.check) });
        let classic = ["PE", "APC", "Brilliant Violet 421", "FITC", "PE-Cy7", "APC-Cy7", "Alexa Fluor 700"];
        let used: Vec<&str> = classic.iter().copied().filter(|c| s.assign.iter().flatten().any(|a| a == c)).collect();
        eprintln!("      classic dyes used: {}", if used.is_empty() { "none".to_string() } else { used.join(", ") });
        // how common the chosen fluorochromes are, and the score without the preference (the physics alone)
        let av: Vec<f64> = s.assign.iter().flatten().map(|d| avail.get(d).copied().unwrap_or(0.0)).collect();
        let bonus: f64 = s.assign.iter().flatten().map(|d| sf_core::panelbuild::SOLD_W * sold.get(d).copied().unwrap_or(0.0)).sum();
        let rare = av.iter().filter(|a| **a < 0.4).count();
        eprintln!("      availability: mean {:.2}, {rare} of {} below 0.4; score without the preference {:.3}", av.iter().sum::<f64>() / av.len().max(1) as f64, av.len(), s.score - bonus);
        {
            // the worst spread of the whole panel, which the pairwise score does not see, and what one change does
            use sf_core::panelbuild::{calming_swaps, signature_matrix};
            let (rows, m, d) = signature_matrix(&s.assign, &lib, &cyt);
            let h = sf_core::panel::hotspots(&m, d, rows.len()).unwrap();
            let mut v: Vec<(f64, &str)> = rows.iter().enumerate().map(|(j, &i)| (h.sif[j], s.assign[i].as_deref().unwrap())).collect();
            v.sort_by(|a, b| b.0.total_cmp(&a.0));
            let t = Instant::now();
            let sw = calming_swaps(&s, &lib, &cyt);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            eprintln!("      spread factors: {}", v.iter().take(4).map(|(x, n)| format!("{n} {x:.1}")).collect::<Vec<_>>().join(", "));
            eprintln!("      one change ({ms:.0} ms): {}", sw.iter().take(4).map(|w| format!("{} {} -> {}: worst {:.1}, score {:+.2}", markers[w.row].name, s.assign[w.row].as_deref().unwrap(), w.dye, w.worst, w.delta)).collect::<Vec<_>>().join("; "));
        }
        if n == 12 || n == 13 {
            let line: Vec<String> = markers.iter().zip(&s.assign).map(|(m, a)| format!("{}={}", m.name, a.as_deref().unwrap_or("-"))).collect();
            eprintln!("      panel: {}", line.join(", "));
        }
        for (i, why) in &s.unplaced {
            eprintln!("      not placed: {} - {why}", markers[*i].name);
        }
        // the most antigens any panel can place: a maximum matching of antigens to primary detectors, from the
        // same candidates the suggester uses (on offer, known with both curves, signal >= MIN_SIGNAL)
        let most = max_placeable(&offers, &lib, &cyt);
        eprintln!("      most placeable (maximum matching): {most}");
        assert!(s.check.is_empty(), "{:?}", s.check);
    }
}
