//! The residual spread model against the authors' R package USERM 1.1.1 (its own functions, R 4.4.2 with MASS), on a
//! small made-up tube kept here and on real single-stain tubes when RESIDSPREAD_REF names the folder that
//! `test-scores-2026-12-29/userm/ref.R` wrote.
use sf_core::residspread::{Bins, Options, fit, panel_spread, separation, spreading_error};

fn doubles(b: &[u8]) -> Vec<f64> {
    b.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect()
}

fn worst(ours: &[f64], theirs: &[f64]) -> f64 {
    assert_eq!(ours.len(), theirs.len());
    let top = theirs.iter().fold(0.0f64, |a, v| a.max(v.abs()));
    ours.iter().zip(theirs).fold(0.0f64, |a, (x, y)| a.max((x - y).abs())) / top
}

#[test]
fn a_small_tube_gives_usermrs_numbers() {
    let v: Vec<f64> = include_str!("reference_residspread.txt").split_whitespace().map(|x| x.parse().unwrap()).collect();
    let mut at = 0;
    let mut take = |n: usize| {
        at += n;
        v[at - n..at].to_vec()
    };
    let head = take(4);
    let (n, d, f, bins) = (head[0] as usize, head[1] as usize, head[2] as usize, head[3] as usize);
    let sigs = take(f * d);
    let ev = take(n * d);
    let mut models = Vec::new();
    for how in [Bins::Percentile, Bins::Absolute] {
        let (mids, counts, icpt, slope) = (take(bins), take(bins), take(d * d), take(d * d));
        let m = fit(&ev, n, d, &sigs, f, Options { bins, how, ..Options::default() }).unwrap();
        assert_eq!(m.counts.iter().map(|&c| c as f64).collect::<Vec<_>>(), counts);
        for (a, b) in m.mids.iter().zip(&mids) {
            assert!(a.map_or(*b == -1.0, |a| (a - b).abs() < 1e-9 * b.abs().max(1.0)), "{a:?} {b}");
        }
        assert!(worst(&m.intercept, &icpt) < 1e-8 && worst(&m.slope, &slope) < 1e-8);
        models.push(m);
    }
    // the two models stand in for two dyes of a panel
    let s = panel_spread(&[&models[0], &models[1]], &sigs, f, d).unwrap();
    let (coef, amounts, var) = (take(f * f), take(f), take(f));
    assert!(worst(&s.coefficients(), &coef) < 1e-8, "{:?} {coef:?}", s.coefficients());
    assert!(worst(&s.variance(&amounts), &var) < 1e-8);
    let g = take(9);
    assert!((separation([g[0], g[1]], [g[2], g[3]], [g[4], g[5]], [g[6], g[7]]) - g[8]).abs() < 1e-10);
    let m = take(1)[0] as usize;
    let pairs = |x: Vec<f64>| x.as_chunks::<2>().0.iter().map(|c| (c[0], c[1])).collect::<Vec<_>>();
    let (pos, neg) = (pairs(take(2 * m)), pairs(take(2 * m)));
    assert!((spreading_error(&pos, &neg).unwrap() - take(1)[0]).abs() < 1e-9);
}

#[test]
fn real_tubes_when_given() {
    let Ok(dir) = std::env::var("RESIDSPREAD_REF") else { return };
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "bin")).collect();
    files.sort();
    for p in files {
        let v = doubles(&std::fs::read(&p).unwrap());
        let (n, d, f, b) = (v[0] as usize, v[1] as usize, v[2] as usize, v[3] as usize);
        let mut at = 4;
        let mut take = |n: usize| {
            at += n;
            &v[at - n..at]
        };
        let (sigs, ev, mids, counts, cov, icpt, slope) = (take(f * d), take(n * d), take(b), take(b), take(d * d * b), take(d * d), take(d * d));
        let t = std::time::Instant::now();
        let m = fit(ev, n, d, sigs, f, Options::default()).unwrap();
        let secs = t.elapsed().as_secs_f64();
        let off = m.counts.iter().zip(counts).map(|(a, b)| (*a as f64 - b).abs()).sum::<f64>();
        let ours: Vec<f64> = m.mids.iter().map(|x| x.unwrap_or(0.0)).collect();
        println!(
            "{:<32} {n} x {d}, {secs:.2} s: events in another bin {off}, middles {:.1e}, covariances {:.1e}, intercepts {:.1e}, slopes {:.1e}",
            p.file_stem().unwrap().to_string_lossy(),
            worst(&ours, mids), worst(&m.cov.concat(), cov), worst(&m.intercept, icpt), worst(&m.slope, slope)
        );
        if take(1)[0] == 1.0 {
            let (counts, icpt, slope) = (take(b), take(d * d), take(d * d));
            for (k, name) in [(2, "with"), (1, "without")] {
                let m = fit(ev, n, d, &sigs[..k * d], k, Options::default()).unwrap();
                let off = m.counts.iter().zip(counts).map(|(a, b)| (*a as f64 - b).abs()).sum::<f64>();
                println!("   the authors' published file, {name} autofluorescence: bins {off}, intercepts {:.1e}, slopes {:.1e}", worst(&m.intercept, icpt), worst(&m.slope, slope));
            }
        }
    }
}
