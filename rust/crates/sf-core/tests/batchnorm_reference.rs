//! Parity of `sf_core::batchnorm` with an independent NumPy/SciPy oracle: the Fritsch–Carlson spline (Hermite
//! evaluation by SciPy's CubicHermiteSpline), CytoNorm quantile maps (np.quantile type 7), exact 1-D EMD
//! (scipy.stats.wasserstein_distance), binned EMD, testCV and Tukey fences. `reference_batchnorm.txt` is
//! written by `rust/tools/gen_batchnorm_reference.py`.

use sf_core::batchnorm::*;
use std::collections::BTreeMap;

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad number {t:?}"))).collect()
}

fn ints(s: &str) -> Vec<u32> {
    s.split_whitespace().map(|t| t.parse().unwrap_or_else(|_| panic!("bad label {t:?}"))).collect()
}

fn max_abs_diff(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max)
}

fn max_pairwise_w1(sets: &[Vec<f64>]) -> f64 {
    let mut m = 0.0f64;
    for i in 0..sets.len() {
        for k in i + 1..sets.len() {
            m = m.max(wasserstein_1d(&sets[i], &sets[k]).unwrap());
        }
    }
    m
}

type MapCase = (String, u32, usize, Vec<f64>, Vec<f64>);

#[derive(Default)]
struct Model {
    tag: String,
    head: Vec<String>,
    data: Vec<(String, usize, Vec<f64>)>,
    labels: BTreeMap<String, Vec<u32>>,
    skips: Vec<(String, u32)>,
    goals: Vec<(u32, usize, Vec<f64>)>,
    /// (batch, cluster, channel, points, oracle values)
    maps: Vec<MapCase>,
    emd: Vec<(usize, f64, f64)>,
}

struct Worst {
    spline: f64,
    slopes: f64,
    goal: f64,
    map: f64,
    knots_after: f64,
    emd: f64,
    w1: f64,
    emdbin: f64,
    cv: f64,
}

fn check_model(m: &Model, worst: &mut Worst) {
    let nq: usize = m.head[0].parse().unwrap();
    let ends = m.head[1] == "1";
    let min_cells: usize = m.head[2].parse().unwrap();
    let goal = match m.head[3].as_str() {
        "mean" => Goal::Mean,
        g => Goal::Batch(g.strip_prefix("batch:").expect("goal").to_string()),
    };
    let clustered = m.head[4] == "1";
    let nch: usize = m.head[5].parse().unwrap();
    let mut order: Vec<String> = Vec::new();
    for (b, _, _) in &m.data {
        if !order.contains(b) {
            order.push(b.clone());
        }
    }
    let channels = |b: &str| -> Vec<Vec<f64>> { (0..nch).map(|c| m.data.iter().find(|d| d.0 == b && d.1 == c).unwrap().2.clone()).collect() };
    let batches: Vec<BatchData> = order
        .iter()
        .map(|b| BatchData { batch_id: b.clone(), values: channels(b), cluster_labels: clustered.then(|| m.labels[b].clone()) })
        .collect();
    let opts = NormOptions { n_quantiles: nq, include_ends: ends, min_cells, goal, ..Default::default() };
    let model = NormModel::train(&batches, &opts).unwrap_or_else(|e| panic!("{}: {e}", m.tag));

    // skipped groups are exactly the oracle's, and reported as fallbacks
    let mut got_skips: Vec<(String, u32)> = model.fallbacks.iter().filter(|f| f.channel.is_none()).map(|f| (f.batch_id.clone(), f.cluster)).collect();
    got_skips.sort();
    let mut want_skips = m.skips.clone();
    want_skips.sort();
    assert_eq!(got_skips, want_skips, "{}: skipped groups", m.tag);

    // goal quantiles
    assert_eq!(model.goals.len(), m.goals.len(), "{}: number of goals", m.tag);
    for (cl, c, want) in &m.goals {
        let g = model.goals.iter().find(|g| g.cluster == *cl && g.channel == *c).unwrap();
        let d = max_abs_diff(&g.quantiles, want);
        assert!(d < 1e-12, "{}: goal cluster {cl} channel {c} differs by {d}", m.tag);
        worst.goal = worst.goal.max(d);
    }

    // maps on a grid, including far outside the data (linear tails)
    for (b, cl, c, pts, want) in &m.maps {
        let got = model.apply(b, *c, *cl, pts).unwrap();
        let d = max_abs_diff(&got, want);
        assert!(d < 1e-9, "{}: map {b} cluster {cl} channel {c} differs from the oracle by {d}", m.tag);
        worst.map = worst.map.max(d);
        let mut pairs: Vec<(f64, f64)> = pts.iter().copied().zip(got).collect();
        pairs.sort_by(|p, q| p.0.total_cmp(&q.0));
        assert!(pairs.windows(2).all(|w| w[1].1 >= w[0].1 - 1e-12), "{}: map {b}/{cl}/{c} is not monotone", m.tag);
    }

    // after normalisation each batch's quantiles sit on the goal quantiles (where its own knots are not tied)
    let mut normed: BTreeMap<String, Vec<Vec<f64>>> = BTreeMap::new();
    for bd in &batches {
        let mut per_ch = Vec::new();
        for c in 0..nch {
            let ap = model.apply_events(&bd.batch_id, c, bd.cluster_labels.as_deref(), &bd.values[c]).unwrap();
            per_ch.push(ap.values);
        }
        normed.insert(bd.batch_id.clone(), per_ch);
    }
    let mut knot_checks = 0;
    for bm in &model.maps {
        let ChannelMap::Spline(_) = &bm.map else { continue };
        let bd = batches.iter().find(|b| b.batch_id == bm.batch_id).unwrap();
        let idx: Vec<usize> = (0..bd.values[0].len()).filter(|&i| bd.cluster_labels.as_ref().map_or(0, |l| l[i]) == bm.cluster).collect();
        // exact order-statistic positions are needed for the identity quantile(f(x)) = f(quantile(x))
        if !(idx.len() - 1).is_multiple_of(if ends { nq - 1 } else { nq + 1 }) {
            continue;
        }
        let mut after: Vec<f64> = idx.iter().map(|&i| normed[&bm.batch_id][bm.channel][i]).collect();
        after.sort_by(|a, b| a.total_cmp(b));
        let qa = quantiles_sorted(&after, &model.probabilities);
        let goal = &model.goals.iter().find(|g| g.cluster == bm.cluster && g.channel == bm.channel).unwrap().quantiles;
        let x = &bm.quantiles;
        for k in 0..x.len() {
            let tied = (k > 0 && x[k - 1] == x[k]) || (k + 1 < x.len() && x[k + 1] == x[k]);
            if tied {
                continue;
            }
            let d = (qa[k] - goal[k]).abs();
            assert!(d < 1e-9, "{}: batch {} cluster {} channel {}: quantile {k} after = {} vs goal {}", m.tag, bm.batch_id, bm.cluster, bm.channel, qa[k], goal[k]);
            worst.knots_after = worst.knots_after.max(d);
            knot_checks += 1;
        }
    }
    assert!(knot_checks > 0, "{}: no knot was checked", m.tag);

    // EMD between batches drops, and matches the oracle's before/after values
    for (c, want_b, want_a) in &m.emd {
        let before: Vec<Vec<f64>> = order.iter().map(|b| batches.iter().find(|x| &x.batch_id == b).unwrap().values[*c].clone()).collect();
        let after: Vec<Vec<f64>> = order.iter().map(|b| normed[b][*c].clone()).collect();
        let (wb, wa) = (max_pairwise_w1(&before), max_pairwise_w1(&after));
        assert!((wb - want_b).abs() < 1e-10 && (wa - want_a).abs() < 1e-9, "{}: channel {c} W1 {wb} -> {wa} vs oracle {want_b} -> {want_a}", m.tag);
        worst.emd = worst.emd.max((wa - want_a).abs()).max((wb - want_b).abs());
        assert!(wa < 0.5 * wb, "{}: channel {c}: EMD did not drop enough ({wb} -> {wa})", m.tag);
        let rep = emd_before_after(
            &order.iter().zip(&before).map(|(b, v)| (b.clone(), vec![v.clone()])).collect::<Vec<_>>(),
            &order.iter().zip(&after).map(|(b, v)| (b.clone(), vec![v.clone()])).collect::<Vec<_>>(),
            &EmdOptions::default(),
        )
        .unwrap();
        assert!((rep.channels[0].max_before_w1 - wb).abs() < 1e-12 && rep.channels[0].max_after < rep.channels[0].max_before);
    }

    // the saved description restores the same model
    let back = NormModel::from_json(&sf_core::json::Json::parse(&model.to_json().write()).unwrap()).unwrap();
    assert_eq!(back, model, "{}: JSON round trip", m.tag);
}

#[test]
fn batchnorm_matches_the_numpy_scipy_oracle() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reference_batchnorm.txt"))
        .expect("reference_batchnorm.txt (run rust/tools/gen_batchnorm_reference.py)");
    let mut worst = Worst { spline: 0.0, slopes: 0.0, goal: 0.0, map: 0.0, knots_after: 0.0, emd: 0.0, w1: 0.0, emdbin: 0.0, cv: 0.0 };
    let (mut n_spline, mut n_model, mut n_w1, mut n_bin, mut n_cv, mut n_fence) = (0, 0, 0, 0, 0, 0);
    let mut cur: Option<Model> = None;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split(" ; ").collect();
        let head: Vec<&str> = parts[0].split_whitespace().collect();
        match head[0] {
            "spline" => {
                let (x, y, pts, want, want_m) = (nums(parts[1]), nums(parts[2]), nums(parts[3]), nums(parts[4]), nums(parts[5]));
                let s = MonoSpline::fit(&x, &y).unwrap();
                let d = max_abs_diff(s.slopes(), &want_m);
                assert!(d < 1e-10 * (1.0 + want_m.iter().fold(0.0f64, |a, v| a.max(v.abs()))), "{}: slopes differ by {d}", head[1]);
                worst.slopes = worst.slopes.max(d);
                let got: Vec<f64> = pts.iter().map(|&v| s.eval(v)).collect();
                let scale = 1.0 + want.iter().fold(0.0f64, |a, v| a.max(v.abs()));
                let d = max_abs_diff(&got, &want);
                assert!(d < 1e-9 * scale, "{}: spline values differ by {d}", head[1]);
                worst.spline = worst.spline.max(d / scale);
                // knots reproduce exactly (to rounding)
                for (kx, ky) in s.knots_x().iter().zip(s.knots_y()) {
                    assert!((s.eval(*kx) - ky).abs() <= 1e-12 * (1.0 + ky.abs()), "{}: knot {kx}", head[1]);
                }
                // monotone wherever the knot values are
                if s.knots_y().windows(2).all(|w| w[1] >= w[0]) {
                    let (lo, hi) = (s.knots_x()[0], *s.knots_x().last().unwrap());
                    let span = hi - lo;
                    let mut prev = f64::NEG_INFINITY;
                    for i in 0..=20_000 {
                        let e = s.eval(lo - span + 3.0 * span * i as f64 / 20_000.0);
                        assert!(e >= prev - 1e-12 * (1.0 + e.abs()), "{}: not monotone", head[1]);
                        prev = e;
                    }
                }
                // linear tails with the end slopes
                let (x0, xn) = (s.knots_x()[0], *s.knots_x().last().unwrap());
                let (m0, mn) = (s.slopes()[0], *s.slopes().last().unwrap());
                assert!((s.eval(x0 - 7.0) - (s.knots_y()[0] - 7.0 * m0)).abs() < 1e-9 * scale);
                assert!((s.eval(xn + 7.0) - (s.knots_y().last().unwrap() + 7.0 * mn)).abs() < 1e-9 * scale);
                n_spline += 1;
            }
            "model" => {
                assert!(cur.is_none(), "unterminated model");
                cur = Some(Model { tag: head[1].to_string(), head: head[2..].iter().map(|s| s.to_string()).collect(), ..Default::default() });
            }
            "data" => cur.as_mut().unwrap().data.push((head[1].to_string(), head[2].parse().unwrap(), nums(parts[1]))),
            "labels" => {
                cur.as_mut().unwrap().labels.insert(head[1].to_string(), ints(parts[1]));
            }
            "skip" => cur.as_mut().unwrap().skips.push((head[1].to_string(), head[2].parse().unwrap())),
            "goal" => cur.as_mut().unwrap().goals.push((head[1].parse().unwrap(), head[2].parse().unwrap(), nums(parts[1]))),
            "map" => cur.as_mut().unwrap().maps.push((head[1].to_string(), head[2].parse().unwrap(), head[3].parse().unwrap(), nums(parts[1]), nums(parts[2]))),
            "emd" => cur.as_mut().unwrap().emd.push((head[1].parse().unwrap(), head[2].parse().unwrap(), head[3].parse().unwrap())),
            "end" => {
                check_model(&cur.take().unwrap(), &mut worst);
                n_model += 1;
            }
            "w1" => {
                let want: f64 = head[2].parse().unwrap();
                let got = wasserstein_1d(&nums(parts[1]), &nums(parts[2])).unwrap();
                assert!((got - want).abs() < 1e-10, "{}: W1 {got} vs scipy {want}", head[1]);
                worst.w1 = worst.w1.max((got - want).abs());
                n_w1 += 1;
            }
            "emdbin" => {
                let v: Vec<f64> = head[2..6].iter().map(|t| t.parse().unwrap()).collect();
                let got = emd_bins(&nums(parts[1]), &nums(parts[2]), v[0], Some((v[1], v[2]))).unwrap();
                assert!((got - v[3]).abs() < 1e-10, "{}: binned EMD {got} vs {}", head[1], v[3]);
                worst.emdbin = worst.emdbin.max((got - v[3]).abs());
                n_bin += 1;
            }
            "cv" => {
                let want = nums(&head[2..].join(" "));
                let files: Vec<(String, Vec<u32>)> = parts[1..].iter().enumerate().map(|(i, s)| (format!("f{i}"), ints(s))).collect();
                let r = test_cv(&files, 1.5).unwrap();
                let got: Vec<f64> = r.clusters.iter().map(|c| c.cv.unwrap()).collect();
                let d = max_abs_diff(&got, &want);
                assert!(d < 1e-12, "{}: testCV differs by {d}", head[1]);
                worst.cv = worst.cv.max(d);
                if head[1] == "confounded" {
                    assert!(r.warning, "a cluster present in one file only must warn");
                }
                n_cv += 1;
            }
            "fences" => {
                let (lo, hi): (f64, f64) = (head[2].parse().unwrap(), head[3].parse().unwrap());
                let (glo, ghi) = iqr_fences(&nums(parts[1])).unwrap();
                assert!((glo - lo).abs() < 1e-12 && (ghi - hi).abs() < 1e-12, "{}: fences", head[1]);
                n_fence += 1;
            }
            other => panic!("unknown case kind {other}"),
        }
    }
    eprintln!(
        "checked {n_spline} splines, {n_model} models, {n_w1} W1, {n_bin} binned EMD, {n_cv} testCV, {n_fence} fences; worst: spline {:.2e} (relative), slopes {:.2e}, goal {:.2e}, map {:.2e}, quantile-after-vs-goal {:.2e}, model W1 {:.2e}, W1 {:.2e}, binned {:.2e}, cv {:.2e}",
        worst.spline, worst.slopes, worst.goal, worst.map, worst.knots_after, worst.emd, worst.w1, worst.emdbin, worst.cv
    );
    assert!(n_spline >= 18 && n_model == 6 && n_w1 == 6 && n_bin == 3 && n_cv == 2 && n_fence == 4);
}
