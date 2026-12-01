//! Do the per-cell spectral methods beat the plain ones? Measured on a simulated experiment with a known answer:
//! 30 detectors, 10 dyes, two cell types whose autofluorescence differs in brightness AND shape and follows cell
//! size, photon plus electronic noise, single-stain controls whose positives are one cell type only (as real
//! lineage markers are), and a stained sample whose true amounts are known.
//!
//! Run with `--nocapture` to see the table.

use sf_core::rng::Rng;
use sf_core::spectral::{self as sp, Method};
use sf_core::spectral_cell as sc;

const D: usize = 30;
const F: usize = 10;

struct Sim {
    rng: Rng,
    m: Vec<f64>,
    af: [Vec<f64>; 3],
}

struct Tube {
    events: Vec<f64>,
    scatter: Vec<f64>,
    /// True dye amounts, `n x F`.
    truth: Vec<f64>,
    n: usize,
}

fn peak1(v: Vec<f64>) -> Vec<f64> {
    let top = v.iter().cloned().fold(0.0, f64::max);
    v.into_iter().map(|x| x / top).collect()
}

fn bump(centre: f64, width: f64, height: f64) -> impl Fn(usize) -> f64 {
    move |j| height * (-0.5 * ((j as f64 - centre) / width).powi(2)).exp()
}

impl Sim {
    fn new(seed: u64) -> Sim {
        let mut m = Vec::new();
        for k in 0..F {
            let c = 2.0 + 2.7 * k as f64;
            let (a, b, x) = (bump(c, 1.6, 1.0), bump(c + 8.0, 2.2, 0.25), bump(c - 10.0, 1.6, 0.15));
            m.extend(peak1((0..D).map(|j| a(j) + b(j) + x(j)).collect()));
        }
        let af = [
            peak1((0..D).map(|j| bump(5.0, 5.0, 1.0)(j) + 0.05).collect()),
            peak1((0..D).map(|j| bump(13.0, 6.0, 1.0)(j) + 0.08).collect()),
            peak1((0..D).map(|j| (-(j as f64) / 12.0).exp() + bump(22.0, 4.0, 0.5)(j)).collect()),
        ];
        Sim { rng: Rng::new(seed), m, af }
    }

    fn gauss(&mut self) -> f64 {
        let (u1, u2) = (self.rng.next_f64().max(1e-300), self.rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// One cell of `kind` (0 = small, dim autofluorescence; 1 = large, bright, differently shaped) carrying the
    /// given dye amounts: detector values and (FSC, SSC).
    fn cell(&mut self, kind: usize, amounts: &[f64]) -> (Vec<f64>, [f64; 2]) {
        let size = (if kind == 0 { 1.0 } else { 1.9 }) * (0.18 * self.gauss()).exp();
        let gran = (if kind == 0 { 0.6 } else { 1.8 }) * (0.25 * self.gauss()).exp();
        let level = 180.0 * size.powf(1.5) * (0.2 * self.gauss()).exp();
        // shape: a per-cell mix of the three base spectra, centred differently for the two kinds
        let centre = if kind == 0 { [0.75, 0.15, 0.10] } else { [0.15, 0.45, 0.40] };
        let mut mix: Vec<f64> = centre.iter().map(|c| (c + 0.12 * self.gauss()).max(0.01)).collect();
        let total: f64 = mix.iter().sum();
        mix.iter_mut().for_each(|x| *x /= total);
        let mut y = vec![0.0; D];
        for j in 0..D {
            let af: f64 = (0..3).map(|a| mix[a] * self.af[a][j]).sum::<f64>() * level;
            let dye: f64 = (0..F).map(|k| amounts[k] * self.m[k * D + j]).sum();
            let signal = af + dye;
            // photon noise (variance = signal) and electronic noise (SD 25)
            y[j] = signal + signal.max(0.0).sqrt() * self.gauss() + 25.0 * self.gauss();
        }
        let scatter = [50_000.0 * size * (1.0 + 0.03 * self.gauss()), 30_000.0 * gran * (1.0 + 0.05 * self.gauss())];
        (y, scatter)
    }

    fn tube(&mut self, n: usize, mut amounts: impl FnMut(&mut Sim, usize) -> Vec<f64>) -> Tube {
        let mut t = Tube { events: Vec::with_capacity(n * D), scatter: Vec::with_capacity(n * 2), truth: Vec::with_capacity(n * F), n };
        for i in 0..n {
            let kind = usize::from(self.rng.next_f64() < 0.4);
            let a = amounts(self, kind + 2 * i);
            let (y, s) = self.cell(kind, &a);
            t.events.extend(y);
            t.scatter.extend(s);
            t.truth.extend(a);
        }
        t
    }
}

/// `1 - cosine` to the true spectrum, worst and mean over the dyes.
fn signature_error(est: &[f64], truth: &[f64]) -> (f64, f64) {
    let e: Vec<f64> = (0..F).map(|k| 1.0 - sc::cosine(&est[k * D..(k + 1) * D], &truth[k * D..(k + 1) * D])).collect();
    (e.iter().cloned().fold(0.0, f64::max), e.iter().sum::<f64>() / F as f64)
}

/// On the cells that truly carry none of a dye: the median (bias) and robust SD (spread) of what was unmixed,
/// averaged over the dyes; and the relative RMS error on the cells that do carry it.
fn unmix_quality(ab: &[f64], stride: usize, t: &Tube) -> (f64, f64, f64) {
    let (mut bias, mut spread, mut rel) = (0.0, 0.0, 0.0);
    for k in 0..F {
        let neg: Vec<f64> = (0..t.n).filter(|&i| t.truth[i * F + k] == 0.0).map(|i| ab[i * stride + k]).collect();
        bias += sf_core::stats::median(&neg).abs();
        spread += sf_core::stats::rsd(&neg);
        let pos: Vec<f64> = (0..t.n).filter(|&i| t.truth[i * F + k] > 0.0).map(|i| ((ab[i * stride + k] - t.truth[i * F + k]) / t.truth[i * F + k]).powi(2)).collect();
        rel += (pos.iter().sum::<f64>() / pos.len().max(1) as f64).sqrt();
    }
    (bias / F as f64, spread / F as f64, rel / F as f64)
}

struct Experiment {
    truth_m: Vec<f64>,
    unstained: Tube,
    controls: Vec<Tube>,
    sample: Tube,
}

fn experiment(seed: u64) -> Experiment {
    let mut sim = Sim::new(seed);
    let unstained = sim.tube(5000, |_, _| vec![0.0; F]);
    let controls = (0..F)
        .map(|k| {
            // a lineage marker: only one cell type carries it. Dye 3 is dim.
            let median = if k == 3 { 700.0 } else { 9000.0 };
            sim.tube(5000, move |s, tag| {
                let kind = tag % 2;
                let mut a = vec![0.0; F];
                if kind == k % 2 && s.rng.next_f64() < 0.8 {
                    a[k] = median * (0.5 * s.gauss()).exp();
                }
                a
            })
        })
        .collect();
    let sample = sim.tube(6000, |s, _| (0..F).map(|_| if s.rng.next_f64() < 0.3 { 3000.0 * (0.7 * s.gauss()).exp() } else { 0.0 }).collect());
    Experiment { truth_m: sim.m.clone(), unstained, controls, sample }
}

fn median_spectrum(t: &Tube) -> Vec<f64> {
    (0..D).map(|j| sf_core::stats::median(&(0..t.n).map(|i| t.events[i * D + j]).collect::<Vec<_>>())).collect()
}

fn signatures_plain(e: &Experiment) -> Vec<f64> {
    let base = median_spectrum(&e.unstained);
    e.controls.iter().flat_map(|c| sp::build_signature(&c.events, c.n, D, Some(&base), 50, None).signature.expect("plain signature")).collect()
}

fn signatures_brightest(e: &Experiment) -> Vec<f64> {
    let u = &e.unstained;
    e.controls.iter().flat_map(|c| sc::build_signature_brightest(&c.events, c.n, D, &c.scatter, 2, &u.events, u.n, &u.scatter, None).signature.expect("brightest signature")).collect()
}

fn signatures_slope(e: &Experiment) -> Vec<f64> {
    e.controls.iter().flat_map(|c| sc::build_signature_slope(&c.events, c.n, D, 50, None).signature.expect("slope signature")).collect()
}

#[test]
fn per_cell_methods_measured_against_a_known_answer() {
    let seeds = [11u64, 12, 13];
    let mut rows: Vec<(String, Vec<f64>)> = Vec::new();
    let mut add = |name: &str, v: [f64; 3]| match rows.iter_mut().find(|r| r.0 == name) {
        Some(r) => r.1.iter_mut().zip(v).for_each(|(a, b)| *a += b / 3.0),
        None => rows.push((name.to_string(), v.iter().map(|x| x / 3.0).collect())),
    };
    let (mut sig_plain, mut sig_bright) = ((0.0, 0.0), (0.0, 0.0));
    let mut sig_slope = (0.0, 0.0);
    for &seed in &seeds {
        let e = experiment(seed);
        let (u, s) = (&e.unstained, &e.sample);
        let (mp, mb) = (signatures_plain(&e), signatures_brightest(&e));
        let ms = signatures_slope(&e);
        let es = signature_error(&ms, &e.truth_m);
        sig_slope = (sig_slope.0 + es.0 / 3.0, sig_slope.1 + es.1 / 3.0);
        let (a, b) = (signature_error(&mp, &e.truth_m), signature_error(&mb, &e.truth_m));
        sig_plain = (sig_plain.0 + a.0 / 3.0, sig_plain.1 + a.1 / 3.0);
        sig_bright = (sig_bright.0 + b.0 / 3.0, sig_bright.1 + b.1 / 3.0);

        // --- unmixing with the TRUE signatures, to isolate the autofluorescence handling ---
        let m = &e.truth_m;
        let q = |ab: &[f64], stride: usize| {
            let (b, sd, r) = unmix_quality(ab, stride, s);
            [b, sd, r]
        };
        let (ols, _) = sp::unmix(&s.events, s.n, D, m, F, Method::Ols, None).unwrap();
        add("no AF, OLS", q(&ols, F));
        let (wls, _) = sp::unmix(&s.events, s.n, D, m, F, Method::Wls, None).unwrap();
        add("no AF, WLS", q(&wls, F));
        let w125 = sp::poisson_weights(&s.events, s.n, D, 125.0);
        let (wls125, _) = sp::unmix(&s.events, s.n, D, m, F, Method::Wls, Some(&w125)).unwrap();
        add("no AF, WLS floor 125", q(&wls125, F));
        // one AF spectrum (the unstained median), in the model for every cell
        let af1 = median_spectrum(u);
        let top = af1.iter().cloned().fold(0.0, f64::max);
        let af1: Vec<f64> = af1.iter().map(|x| x / top).collect();
        let one = sp::unmix_with_af(&s.events, s.n, D, m, F, &af1, 1, Method::Ols, None).unwrap();
        add("1 AF spectrum, OLS", q(&one.abundances, F + 1));
        // current: k-means library of 4, lowest residual
        let (lib4, counts) = sp::extract_af_library(&u.events, u.n, D, 4, seed, 200).unwrap();
        let cur = sp::unmix_with_af(&s.events, s.n, D, m, F, &lib4, counts.len(), Method::Wls, None).unwrap();
        add("CURRENT: k-means 4, residual, WLS", q(&cur.abundances, F + 1));
        let cur_ols = sp::unmix_with_af(&s.events, s.n, D, m, F, &lib4, counts.len(), Method::Ols, None).unwrap();
        add("k-means 4, residual, OLS", q(&cur_ols.abundances, F + 1));
        let j4 = sc::unmix_af_joint(&s.events, s.n, D, m, F, &lib4, counts.len(), None).unwrap();
        add("k-means 4, joint, OLS", q(&j4.abundances, F + 1));
        for kk in [2usize, 8, 16] {
            let (l, c) = sp::extract_af_library(&u.events, u.n, D, kk, seed, 200).unwrap();
            let a = sp::unmix_with_af(&s.events, s.n, D, m, F, &l, c.len(), Method::Ols, None).unwrap();
            add(&format!("k-means {kk}, residual, OLS"), q(&a.abundances, F + 1));
            let b = sc::unmix_af_joint(&s.events, s.n, D, m, F, &l, c.len(), None).unwrap();
            add(&format!("k-means {kk}, joint, OLS"), q(&b.abundances, F + 1));
        }
        // end to end with the better signatures and each assignment
        let (l4, c4) = sp::extract_af_library(&u.events, u.n, D, 4, seed, 200).unwrap();
        let a = sp::unmix_with_af(&s.events, s.n, D, &mb, F, &l4, c4.len(), Method::Wls, None).unwrap();
        add("E2E brightest sig + k-means 4 residual WLS", q(&a.abundances, F + 1));
        let b = sc::unmix_af_joint(&s.events, s.n, D, &mb, F, &l4, c4.len(), None).unwrap();
        add("E2E brightest sig + k-means 4 joint OLS", q(&b.abundances, F + 1));
        let c = sp::unmix_with_af(&s.events, s.n, D, &ms, F, &l4, c4.len(), Method::Wls, None).unwrap();
        add("E2E slope sig + k-means 4 residual WLS", q(&c.abundances, F + 1));
        // SOM library
        let lib = sc::af_library_som(&u.events, u.n, D, m, F, 10, seed).unwrap();
        let res = sp::unmix_with_af(&s.events, s.n, D, m, F, &lib.spectra, lib.k, Method::Ols, None).unwrap();
        add("SOM library, residual, OLS", q(&res.abundances, F + 1));
        let joint = sc::unmix_af_joint(&s.events, s.n, D, m, F, &lib.spectra, lib.k, None).unwrap();
        add("NEW: SOM library, joint, OLS", q(&joint.abundances, F + 1));
        let jw = sc::unmix_af_joint(&s.events, s.n, D, m, F, &lib.spectra, lib.k, Some(&w125)).unwrap();
        add("SOM library, joint, WLS floor 125", q(&jw.abundances, F + 1));

        // --- end to end: estimated signatures + autofluorescence handling ---
        let (lib_p, c_p) = sp::extract_af_library(&u.events, u.n, D, 4, seed, 200).unwrap();
        let old = sp::unmix_with_af(&s.events, s.n, D, &mp, F, &lib_p, c_p.len(), Method::Wls, None).unwrap();
        add("END TO END current", q(&old.abundances, F + 1));
        let lib_b = sc::af_library_som(&u.events, u.n, D, &mb, F, 10, seed).unwrap();
        let new = sc::unmix_af_joint(&s.events, s.n, D, &mb, F, &lib_b.spectra, lib_b.k, None).unwrap();
        add("END TO END new", q(&new.abundances, F + 1));
        if seed == seeds[0] {
            println!("SOM library: {} spectra ({} near-duplicates dropped, {} dye-like, {} contaminated events)", lib.k, lib.duplicates, lib.like_a_fluorochrome, lib.contaminated_events);
        }
    }
    println!("signatures, 1 - cosine to truth (worst dye, mean):  plain {:.5} {:.5}   brightest {:.5} {:.5}", sig_plain.0, sig_plain.1, sig_bright.0, sig_bright.1);
    println!("                                                     slope {:.5} {:.5}", sig_slope.0, sig_slope.1);
    println!("{:38} {:>10} {:>10} {:>10}", "unmixing (mean of 3 simulations)", "neg bias", "neg spread", "pos rel RMS");
    for (name, v) in &rows {
        println!("{name:44} {:10.1} {:10.1} {:10.4}", v[0], v[1], v[2]);
    }
    let get = |name: &str| rows.iter().find(|r| r.0 == name).map(|r| r.1.clone()).unwrap();
    // What the measurement showed, held as assertions (10 dyes, 30 detectors, mean of 3 simulations).
    //
    // READ THIS BEFORE CHANGING A DEFAULT: this simulation has no debris, dead cells or aggregates. On the real
    // 6-colour controls (sf-app `the_real_single_stain_controls_unmix_to_their_own_fluorochromes`) the ranking
    // of the signature methods is DIFFERENT: brightest-events gave 55-97 % crosstalk on four of six dyes, the
    // plain median method 3-15 %, the slope method 1-24 %. A clean simulation flatters methods that pick
    // individual bright events. The application's default is therefore the median method.
    // 1. Signatures from the brightest events against scatter-matched unstained cells are far closer to the
    //    truth than median(positive) - unstained median, whose worst dye is the one carried by the cell type
    //    whose autofluorescence differs from the tube's average.
    assert!(sig_bright.0 < 0.005 && sig_bright.0 * 10.0 < sig_plain.0, "worst-dye signature error: plain {} brightest {}", sig_plain.0, sig_bright.0);
    // 2. That alone carries through to the unmixed data: with the SAME autofluorescence handling as before,
    //    the false signal on negative cells and the error on positive cells both fall by more than half.
    let (cur, better) = (get("END TO END current"), get("E2E brightest sig + k-means 4 residual WLS"));
    assert!(better[0] < 0.5 * cur[0] && better[1] < 0.75 * cur[1] && better[2] < 0.6 * cur[2], "current {cur:?} with better signatures {better:?}");
    // 3. Choosing the autofluorescence spectrum by the joint score narrows the spread of negative cells a
    //    little compared with the lowest-residual choice on the same library, at a slightly larger bias: not a
    //    clear win, which is why the application still uses the residual choice.
    let (res, joint) = (get("k-means 4, residual, OLS"), get("k-means 4, joint, OLS"));
    assert!(joint[1] < res[1] && joint[2] <= res[2] * 1.02, "residual {res:?} joint {joint:?}");
    // 4. A larger library did NOT help here (more candidates fit more noise). Recorded, not asserted as a law:
    //    this simulation has two cell types; real tissue may differ.
    let (small, big) = (get("k-means 2, residual, OLS"), get("k-means 16, residual, OLS"));
    println!("library size: k=2 bias {:.1}, k=16 bias {:.1}; SOM joint {:?}", small[0], big[0], get("NEW: SOM library, joint, OLS"));
}
