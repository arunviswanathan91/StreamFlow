//! A synthetic BD FACSDiscover S8-like FCS file for tests (plan I5): no real S8 file was available. It carries what
//! the S8 writes side by side: scatter and time, six raw spectral detectors, three dye parameters unmixed by the
//! instrument and named `Fluor-A :: Antigen-A`, two imaging parameters (`ImgB*`, `-T`), `$CYT` naming the
//! instrument, and the dye signatures in an `UNMIXING_MATRIX` keyword. Seeded.

use sf_core::rng::Rng;
use sf_fcs::Param;
use std::path::{Path, PathBuf};

pub const DETECTORS: [&str; 6] = ["UV1-A", "UV2-A", "V1-A", "V2-A", "B1-A", "B2-A"];
pub const UNMIXED: [&str; 3] = ["BUV395-A :: CD3-A", "BV421-A :: CD4-A", "FITC-A :: CD8-A"];
pub const DYES: [&str; 3] = ["BUV395", "BV421", "FITC"];

/// The three dyes' signatures over the six detectors (peak 1 each).
pub fn signatures() -> [[f64; 6]; 3] {
    [[1.0, 0.45, 0.2, 0.05, 0.0, 0.0], [0.05, 0.2, 1.0, 0.5, 0.1, 0.02], [0.0, 0.0, 0.05, 0.15, 1.0, 0.4]]
}

/// Every parameter's name, in file order.
pub fn names() -> Vec<String> {
    let mut v: Vec<String> = ["FSC-A", "SSC-A", "Time"].iter().map(|s| s.to_string()).collect();
    v.extend(DETECTORS.iter().map(|s| s.to_string()));
    v.extend(UNMIXED.iter().map(|s| s.to_string()));
    v.extend(["ImgBArea-FSC", "Eccentricity-T"].iter().map(|s| s.to_string()));
    v
}

/// The file's bytes: `n` events; the dye amounts of event `i` are `amounts(i)`.
pub fn bytes(n: usize, seed: u64) -> (Vec<u8>, Vec<[f64; 3]>) {
    let names = names();
    let params: Vec<Param> = names.iter().map(|nm| Param { name: nm.clone(), stain: String::new(), range: 4_194_304.0, bits: 32, exponent: "0,0".into() }).collect();
    let sig = signatures();
    let mut r = Rng::new(seed);
    let mut g = move || {
        // a rough normal from 4 uniforms
        (0..4).map(|_| r.next_f64()).sum::<f64>() - 2.0
    };
    let mut ev = Vec::with_capacity(n * names.len());
    let mut truth = Vec::with_capacity(n);
    for i in 0..n {
        let a = [if i % 2 == 0 { 20_000.0 } else { 0.0 }, if i % 3 == 0 { 50_000.0 } else { 0.0 }, if i % 5 == 0 { 8_000.0 } else { 0.0 }];
        truth.push(a);
        ev.push((60_000.0 + 8_000.0 * g()) as f32);
        ev.push((30_000.0 + 6_000.0 * g()) as f32);
        ev.push(i as f32 * 0.01);
        for j in 0..6 {
            let v: f64 = (0..3).map(|k| a[k] * sig[k][j]).sum::<f64>() + 300.0 * g();
            ev.push(v as f32);
        }
        for k in 0..3 {
            ev.push((a[k] + 200.0 * g()) as f32);
        }
        ev.push((400.0 + 50.0 * g()) as f32);
        ev.push((0.5 + 0.1 * g()) as f32);
    }
    let mut m = format!("3,{},6,{}", DYES.join(","), DETECTORS.join(","));
    for row in sig {
        for v in row {
            m.push_str(&format!(",{v}"));
        }
    }
    let extra = vec![("$CYT".to_string(), "BD FACSDiscover S8 Cell Sorter".to_string()), ("UNMIXING_MATRIX".to_string(), m)];
    (sf_fcs::write_fcs(&params, &ev, &extra).unwrap(), truth)
}

/// Write the file under the system temp folder (a unique name per `tag`) and return its path.
pub fn write(tag: &str, n: usize, seed: u64) -> (PathBuf, Vec<[f64; 3]>) {
    let dir = std::env::temp_dir().join("streamflow-s8-fixture");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{tag}-{}.fcs", std::process::id()));
    let (b, t) = bytes(n, seed);
    std::fs::write(&p, b).unwrap();
    (p, t)
}

pub fn remove(p: &Path) {
    let _ = std::fs::remove_file(p);
}
