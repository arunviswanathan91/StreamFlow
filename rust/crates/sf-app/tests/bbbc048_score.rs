//! Score StreamFLOW's image classifiers on BBBC048 (Jurkat cells imaged on an ImageStream, labelled by cell-cycle
//! phase; Eulenberg et al. 2017, Nat Commun 8:463; Blasi et al. 2016, Nat Commun 7:10256). The data set is
//! CC BY-NC-SA and is never shipped or committed: point SF_BBBC048 at the extracted `CellCycle` folder, and
//! SF_SCORE_OUT at a file for the report, then run
//! `cargo test --release -p sf-app --test bbbc048_score -- --ignored --nocapture`.
//!
//! Protocol (fixed, seeded): one stratified held-out test set of 20% of every class at its natural share; training
//! on the rest (the three interphase classes capped at a seeded draw of SF_BBBC_CAP each for the deep network, to
//! keep CPU time sane; the forest uses every training cell). Label-free, as in both papers: brightfield (Ch3) and
//! darkfield (Ch6) only, never the DNA stain (Ch4). Tasks: 7 classes (G1, S, G2, prophase, metaphase, anaphase,
//! telophase) and 5 classes (interphase = G1 + S + G2). Reported: accuracy on the test set and the balanced
//! accuracy (mean recall over classes), with the confusion matrix. The papers used 5- or 10-fold cross-validation,
//! so their numbers are a reference, not the same protocol.

use sf_app::imaging;
use sf_core::imgfeat::{self, FeatureSpec, MaskRule};
use std::io::Write;
use std::sync::atomic::AtomicBool;

fn conf_text(labels: &[&str], truth: &[usize], pred: &[usize]) -> (f64, f64, String) {
    let k = labels.len();
    let mut c = vec![vec![0usize; k]; k];
    for (&t, &p) in truth.iter().zip(pred) {
        c[t][p] += 1;
    }
    let right: usize = (0..k).map(|i| c[i][i]).sum();
    let acc = right as f64 / truth.len().max(1) as f64;
    let rec: Vec<f64> = (0..k).filter(|&i| c[i].iter().sum::<usize>() > 0).map(|i| c[i][i] as f64 / c[i].iter().sum::<usize>() as f64).collect();
    let bal = rec.iter().sum::<f64>() / rec.len().max(1) as f64;
    let mut t = format!("    {:<11}{}  recall\n", "", labels.iter().map(|l| format!("{:>10}", l)).collect::<String>());
    for i in 0..k {
        let n: usize = c[i].iter().sum();
        t.push_str(&format!("    {:<11}{}  {:.1}%\n", labels[i], c[i].iter().map(|v| format!("{v:>10}")).collect::<String>(), 100.0 * c[i][i] as f64 / n.max(1) as f64));
    }
    (acc, bal, t)
}

#[test]
#[ignore]
fn bbbc048_cell_cycle_scores() {
    let Some(dir) = std::env::var_os("SF_BBBC048") else { return };
    let out_path = std::env::var_os("SF_SCORE_OUT");
    let cap: usize = std::env::var("SF_BBBC_CAP").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    let epochs: usize = std::env::var("SF_BBBC_EPOCHS").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
    let width: usize = std::env::var("SF_BBBC_WIDTH").ok().and_then(|v| v.parse().ok()).unwrap_or(16);
    let mut report = String::new();
    let mut say = |s: String| {
        println!("{s}");
        report.push_str(&s);
        report.push('\n');
    };
    let t0 = std::time::Instant::now();
    let is = imaging::open_image_sample(std::path::Path::new(&dir), &[]).unwrap();
    let names = is.link.channel_names.clone();
    let bf = names.iter().position(|c| c == "Ch3").expect("Ch3 brightfield");
    let df = names.iter().position(|c| c == "Ch6").expect("Ch6 darkfield");
    say(format!("BBBC048 CellCycle: {} cells, image channels {:?}, using {} (brightfield) and {} (darkfield). Classes: {}", is.sample.n_events, names, names[bf], names[df], is.classes.iter().map(|(n, r)| format!("{n} {}", r.len())).collect::<Vec<_>>().join(", ")));
    // labels in the papers' order
    let order7 = ["G1", "S", "G2", "Prophase", "Metaphase", "Anaphase", "Telophase"];
    let n = is.sample.n_events;
    let mut y7 = vec![usize::MAX; n];
    for (cname, rows) in &is.classes {
        let k = order7.iter().position(|o| o.eq_ignore_ascii_case(cname)).unwrap_or_else(|| panic!("unknown class folder {cname}"));
        for &r in rows {
            y7[r as usize] = k;
        }
    }
    assert!(y7.iter().all(|&v| v < 7));
    let y5: Vec<usize> = y7.iter().map(|&v| if v < 3 { 0 } else { v - 2 }).collect();
    let order5 = ["Interphase", "Prophase", "Metaphase", "Anaphase", "Telophase"];
    let (train, test) = sf_deep::split(&y7, 7, 0.2, 1);
    say(format!("Split (stratified by the 7 classes, seed 1): {} training cells, {} test cells.", train.len(), test.len()));
    // one pass over every image: features (classical) and prepared images (deep)
    let spec = FeatureSpec { rule: MaskRule::Otsu, texture: true, levels: 8, dark: vec![false, false] };
    let size = 64;
    let mut feats: Vec<Vec<f64>> = Vec::with_capacity(n);
    let mut prep = sf_deep::prep::Prepared::new(2, size);
    for r in 0..n {
        let img = is.link.load(&is.sample, r).unwrap();
        let planes = [img.planes[bf].clone(), img.planes[df].clone()];
        feats.push(imgfeat::event_features(&planes, &spec).unwrap());
        prep.push(&[&planes[0], &planes[1]], 1, r as u64).unwrap();
    }
    let p = feats[0].len();
    say(format!("Read and measured every image in {:.0} s: {p} features per cell (shape, Haralick texture, Zernike moments, correlation and centre-of-mass distance of the two channels).", t0.elapsed().as_secs_f64()));
    let pick = |rows: &[usize]| -> Vec<f64> { rows.iter().flat_map(|&r| feats[r].iter().map(|v| if v.is_finite() { *v } else { 0.0 })).collect() };
    for (task, y, labels) in [("7 classes", &y7, &order7[..]), ("5 classes (interphase merged)", &y5, &order5[..])] {
        let k = labels.len();
        say(format!("\n== {task} =="));
        // classical: random forest on all training cells
        let tc = std::time::Instant::now();
        let xtr = pick(&train);
        let (z, means, sds) = imgfeat::standardize(&xtr, train.len(), p);
        let ytr: Vec<usize> = train.iter().map(|&r| y[r]).collect();
        let forest = sf_core::classify::Forest::fit(&z, train.len(), p, &ytr, k, 300, 7);
        let pred: Vec<usize> = test
            .iter()
            .map(|&r| {
                let zr: Vec<f64> = feats[r].iter().enumerate().map(|(c, v)| if v.is_finite() { (v - means[c]) / sds[c] } else { 0.0 }).collect();
                forest.predict(&zr)
            })
            .collect();
        let truth: Vec<usize> = test.iter().map(|&r| y[r]).collect();
        let (acc, bal, ct) = conf_text(labels, &truth, &pred);
        say(format!("Classical (StreamFLOW features + random forest, 300 trees, seed 7; {:.0} s): accuracy {:.2}%, balanced accuracy {:.2}%\n{ct}", tc.elapsed().as_secs_f64(), 100.0 * acc, 100.0 * bal));
        // deep: capped interphase classes, internal validation from the training cells only
        let td = std::time::Instant::now();
        let mut rng = sf_core::rng::Rng::new(11);
        let mut rows: Vec<usize> = Vec::new();
        for c7 in 0..7 {
            let of: Vec<usize> = train.iter().copied().filter(|&r| y7[r] == c7).collect();
            if of.len() > cap {
                rows.extend(rng.choose_sorted(of.len(), cap).into_iter().map(|q| of[q]));
            } else {
                rows.extend(of);
            }
        }
        rows.sort_unstable();
        let mut sub = sf_deep::prep::Prepared::new(2, size);
        for &r in &rows {
            sub.px.extend_from_slice(&prep.px[r * 2 * size * size..(r + 1) * 2 * size * size]);
            sub.n += 1;
        }
        let ysub: Vec<usize> = rows.iter().map(|&r| y[r]).collect();
        let ts = sf_deep::TrainSpec { size, width, blocks: 1, epochs, batch: 64, learning_rate: 1e-3, seed: 3, val_share: 0.1, ..sf_deep::TrainSpec::default() };
        let names: Vec<String> = labels.iter().map(|s| s.to_string()).collect();
        let tr = sf_deep::train(&sub, &ysub, &names, &ts, &|e| println!("    epoch {} loss {:.4} train {:.1}% val {:.1}% val balanced {:.1}% ({:.0} s)", e.epoch, e.train_loss, 100.0 * e.train_acc, 100.0 * e.val_acc, 100.0 * e.val_balanced, e.secs), &AtomicBool::new(false)).unwrap();
        let mut tp = sf_deep::prep::Prepared::new(2, size);
        for &r in &test {
            tp.px.extend_from_slice(&prep.px[r * 2 * size * size..(r + 1) * 2 * size * size]);
            tp.n += 1;
        }
        let probs = tr.model.predict(&tp).unwrap();
        let pred: Vec<usize> = probs.iter().map(|p| (0..k).max_by(|&a, &b| p[a].total_cmp(&p[b])).unwrap()).collect();
        let (acc, bal, ct) = conf_text(labels, &truth, &pred);
        say(format!(
            "Deep ({}, {size} px, {} epochs, kept epoch {}, {} training cells with interphase classes capped at {cap} each, square-root class weights, kept by balanced validation accuracy, flips and quarter turns, seed 3; {}; {:.0} s): accuracy {:.2}%, balanced accuracy {:.2}%\n{ct}",
            tr.model.shape.label(),
            epochs,
            tr.best_epoch,
            rows.len(),
            tr.backend,
            td.elapsed().as_secs_f64(),
            100.0 * acc,
            100.0 * bal
        ));
    }
    say("\nPublished, for reference (different protocol: cross-validation over all cells): Eulenberg et al. 2017, 5 classes: deep 98.73% +- 0.16%, boosting on CellProfiler features (Blasi 2016) 92.35%; 7 classes: deep 79.40% +- 0.77%.".into());
    if let Some(p) = out_path {
        std::fs::File::create(p).unwrap().write_all(report.as_bytes()).unwrap();
    }
}
