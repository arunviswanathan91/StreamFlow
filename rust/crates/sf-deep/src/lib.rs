//! StreamFLOW's deep image classifier for imaging flow cytometry (plan I7, deep route): per-event images are
//! prepared after deepometry's method ([`prep`]), a small ResNet ([`net`]) is trained on them with Adam on burn's
//! pure-Rust CPU backend, and the trained model predicts class probabilities and embeddings for look-alikes.
//!
//! Everything that decides a result is seeded: the validation split, the batch order, the augmentation and the
//! initial weights. The backend that ran is always reported (requested and actual), and nothing falls back
//! silently: there is one backend in this build, the CPU.

pub mod net;
pub mod prep;

use burn::module::Module;
use burn::nn::loss::CrossEntropyLossConfig;
use burn::optim::{AdamConfig, GradientsParams};
use burn::tensor::{Device, Int, Tensor, TensorData};
use net::{Net, NetShape};
use prep::Prepared;
use sf_core::rng::Rng;
use std::sync::atomic::{AtomicBool, Ordering};

/// The one backend in this build.
pub const BACKEND: &str = "burn 0.22 flex (CPU, pure Rust)";

/// How to train.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainSpec {
    /// Images are cropped or padded to `size` x `size`.
    pub size: usize,
    pub width: usize,
    pub blocks: usize,
    pub epochs: usize,
    pub batch: usize,
    pub learning_rate: f64,
    pub weight_decay: f32,
    pub seed: u64,
    /// Share of each class held out for validation (stratified, seeded).
    pub val_share: f64,
    /// Random flips and quarter turns while training.
    pub augment: bool,
    /// Weight each class's loss by the square root of the inverse of its share of the training images, so a rare
    /// class (a mitotic phase among thousands of interphase cells) is not ignored without letting a class of a dozen
    /// images outweigh thousands (full inverse weights did, on BBBC048); every image is still used, and the kept
    /// epoch is the one with the best balanced validation accuracy.
    pub balance: bool,
}

impl Default for TrainSpec {
    fn default() -> Self {
        TrainSpec { size: 64, width: 16, blocks: 2, epochs: 12, batch: 64, learning_rate: 1e-3, weight_decay: 1e-4, seed: 1, val_share: 0.2, augment: true, balance: true }
    }
}

/// One finished epoch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Epoch {
    pub epoch: usize,
    pub train_loss: f64,
    pub train_acc: f64,
    pub val_acc: f64,
    /// Mean recall over the classes on the validation images.
    pub val_balanced: f64,
    pub secs: f64,
}

/// A trained network with what it needs to run again.
#[derive(Debug, Clone)]
pub struct Model {
    pub shape: NetShape,
    pub size: usize,
    pub seed: u64,
    pub classes: Vec<String>,
    /// The network's parameters (burnpack bytes).
    pub weights: Vec<u8>,
}

/// What training produced.
#[derive(Debug, Clone)]
pub struct Trained {
    pub model: Model,
    pub curve: Vec<Epoch>,
    /// The epoch whose weights were kept: the best validation accuracy (balanced accuracy with `balance`), the
    /// earliest on a tie.
    pub best_epoch: usize,
    /// Validation confusion matrix of the kept weights: rows = true class, columns = predicted.
    pub val_confusion: Vec<Vec<usize>>,
    pub n_train: usize,
    pub n_val: usize,
    /// Indices (into the training data) of the validation images.
    pub val_index: Vec<usize>,
    pub backend: String,
    pub secs: f64,
    /// True when stopped early by the cancel flag (the best weights so far are kept).
    pub cancelled: bool,
    /// The classes whose validation images are whole held-out groups (samples); the others were split by image.
    pub val_by_group: Vec<usize>,
}

fn device() -> Device {
    Device::default()
}

/// Share right of a confusion matrix (rows = true class).
pub fn accuracy(c: &[Vec<usize>]) -> f64 {
    let n: usize = c.iter().flatten().sum();
    (0..c.len()).map(|i| c[i][i]).sum::<usize>() as f64 / n.max(1) as f64
}

/// Mean recall over the classes that have images (rows = true class).
pub fn balanced_accuracy(c: &[Vec<usize>]) -> f64 {
    let rec: Vec<f64> = (0..c.len()).filter(|&i| c[i].iter().sum::<usize>() > 0).map(|i| c[i][i] as f64 / c[i].iter().sum::<usize>() as f64).collect();
    rec.iter().sum::<f64>() / rec.len().max(1) as f64
}

/// A stratified, seeded split: `(train, validation)` indices.
pub fn split(y: &[usize], k: usize, share: f64, seed: u64) -> (Vec<usize>, Vec<usize>) {
    let mut rng = Rng::new(seed ^ 0x5A17);
    let (mut tr, mut va) = (Vec::new(), Vec::new());
    for c in 0..k {
        let mut idx: Vec<usize> = (0..y.len()).filter(|&i| y[i] == c).collect();
        shuffle(&mut idx, &mut rng);
        let nv = if share > 0.0 && idx.len() >= 2 { ((idx.len() as f64 * share).round() as usize).clamp(1, idx.len() - 1) } else { 0 };
        va.extend_from_slice(&idx[..nv]);
        tr.extend_from_slice(&idx[nv..]);
    }
    tr.sort_unstable();
    va.sort_unstable();
    (tr, va)
}

/// A seeded split that holds out whole groups (samples, donors): `(train, validation, classes split by group)`.
/// For each class with images from two or more groups, whole groups are held out, in a seeded order, until at
/// least `share` of the class's images are; a held-out group is held out for every class, and every class keeps at
/// least one group to train on. A class for which that leaves no group to hold out, such as one whose
/// images all come from one group cannot be split this way: it is split by image as [`split`] does, and its index
/// is left out of the third value. Cells of one sample or donor resemble each other more than cells of another, so a
/// validation set drawn from the training samples overstates accuracy on new ones (2026-12-20, VCU epithelial
/// cells: 88% by image, 67% on donors never trained on).
pub fn split_groups(y: &[usize], groups: &[usize], k: usize, share: f64, seed: u64) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let mut rng = Rng::new(seed ^ 0x6B0F);
    let (mut tr, mut va, mut by_group) = (Vec::new(), Vec::new(), Vec::new());
    let of_class: Vec<Vec<usize>> = (0..k).map(|c| (0..y.len()).filter(|&i| y[i] == c).collect()).collect();
    let groups_of: Vec<Vec<usize>> = of_class
        .iter()
        .map(|idx| {
            let mut gs: Vec<usize> = idx.iter().map(|&i| groups[i]).collect();
            gs.sort_unstable();
            gs.dedup();
            gs
        })
        .collect();
    let mut held: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for (idx, gs) in of_class.iter().zip(&groups_of) {
        if share <= 0.0 || gs.len() < 2 {
            continue;
        }
        let mut gs = gs.clone();
        shuffle(&mut gs, &mut rng);
        let want = (idx.len() as f64 * share).round().max(1.0) as usize;
        let mut n = idx.iter().filter(|&&i| held.contains(&groups[i])).count();
        for g in gs {
            if n >= want {
                break;
            }
            // holding it out must leave every class a group to train on
            let spare = groups_of.iter().all(|o| !o.contains(&g) || o.iter().any(|x| *x != g && !held.contains(x)));
            if spare && held.insert(g) {
                n += idx.iter().filter(|&&i| groups[i] == g).count();
            }
        }
    }
    for (c, idx) in of_class.iter().enumerate() {
        if idx.iter().any(|&i| held.contains(&groups[i])) {
            for &i in idx {
                if held.contains(&groups[i]) { va.push(i) } else { tr.push(i) }
            }
            by_group.push(c);
        } else {
            let one = vec![0; idx.len()];
            let (t, v) = split(&one, 1, share, seed.wrapping_add(c as u64));
            tr.extend(t.into_iter().map(|q| idx[q]));
            va.extend(v.into_iter().map(|q| idx[q]));
        }
    }
    tr.sort_unstable();
    va.sort_unstable();
    (tr, va, by_group)
}

fn shuffle(v: &mut [usize], rng: &mut Rng) {
    for i in (1..v.len()).rev() {
        let j = rng.below(i + 1);
        v.swap(i, j);
    }
}

fn input(data: &Prepared, idx: &[usize], aug: Option<&[u8]>, device: &Device) -> Tensor<4> {
    let s = data.size;
    Tensor::<4>::from_data(TensorData::new(data.batch(idx, aug), [idx.len(), data.c, s, s]), device)
}

fn floats(t: Tensor<2>) -> Result<Vec<f32>, String> {
    let d = t.into_data();
    d.as_slice::<f32>().map(|s| s.to_vec()).map_err(|e| format!("reading the network's output: {e:?}"))
}

fn argmax(row: &[f32]) -> usize {
    let mut b = 0;
    for (i, v) in row.iter().enumerate() {
        if *v > row[b] {
            b = i;
        }
    }
    b
}

/// Train a network on `data` with labels `y` (0..classes.len()). `progress` is called after every epoch; set
/// `cancel` to stop after the current batch (the best weights so far are kept).
pub fn train(data: &Prepared, y: &[usize], classes: &[String], spec: &TrainSpec, progress: &dyn Fn(&Epoch), cancel: &AtomicBool) -> Result<Trained, String> {
    train_grouped(data, y, None, classes, spec, progress, cancel)
}

/// [`train`] with each image's group (sample, donor): with `groups`, validation holds out whole groups
/// ([`split_groups`]); [`Trained::val_by_group`] lists the classes split that way.
pub fn train_grouped(data: &Prepared, y: &[usize], groups: Option<&[usize]>, classes: &[String], spec: &TrainSpec, progress: &dyn Fn(&Epoch), cancel: &AtomicBool) -> Result<Trained, String> {
    let k = classes.len();
    if k < 2 {
        return Err("two classes at least are needed".into());
    }
    if data.n != y.len() {
        return Err(format!("{} images but {} labels", data.n, y.len()));
    }
    if data.size != spec.size {
        return Err(format!("the images were prepared at {} px, the network is set for {} px", data.size, spec.size));
    }
    if let Some(v) = y.iter().find(|v| **v >= k) {
        return Err(format!("label {v} for {k} classes"));
    }
    if !(spec.learning_rate > 0.0 && spec.learning_rate.is_finite()) {
        return Err(format!("the learning rate must be above 0 (got {})", spec.learning_rate));
    }
    if let Some(c) = (0..k).find(|&c| y.iter().filter(|&&v| v == c).count() < 2) {
        return Err(format!("class {} has fewer than 2 images", classes[c]));
    }
    let t0 = std::time::Instant::now();
    if let Some(g) = groups.filter(|g| g.len() != y.len()) {
        return Err(format!("{} groups for {} images", g.len(), y.len()));
    }
    let (tr, va, val_by_group) = match groups {
        Some(g) => split_groups(y, g, k, spec.val_share, spec.seed),
        None => {
            let (t, v) = split(y, k, spec.val_share, spec.seed);
            (t, v, Vec::new())
        }
    };
    if tr.len() < 2 {
        return Err("too few training images".into());
    }
    let shape = NetShape { channels: data.c, classes: k, width: spec.width.max(4), blocks: spec.blocks.max(1) };
    let plain = device();
    let ad = plain.clone().autodiff();
    ad.seed(spec.seed);
    plain.seed(spec.seed);
    let mut net = Net::new(&shape, &ad);
    let mut opt = AdamConfig::new().with_weight_decay(Some(burn::optim::decay::WeightDecayConfig::new(spec.weight_decay))).init();
    let weights = spec.balance.then(|| {
        let counts: Vec<usize> = (0..k).map(|c| tr.iter().filter(|&&i| y[i] == c).count()).collect();
        counts.iter().map(|&c| (tr.len() as f32 / (k as f32 * c.max(1) as f32)).sqrt()).collect::<Vec<f32>>()
    });
    let loss_fn = CrossEntropyLossConfig::new().with_weights(weights).init(&ad);
    let mut rng = Rng::new(spec.seed ^ 0xBA7C);
    let batch = spec.batch.clamp(2, 512);
    let mut curve = Vec::new();
    let mut best: Option<(f64, usize, Vec<u8>)> = None;
    let mut cancelled = false;
    // the learning rate falls from `learning_rate` to nothing along half a cosine over every step of training
    // (Loshchilov and Hutter 2017, without restarts), which settles the late epochs instead of letting them jump
    let epochs = spec.epochs.max(1);
    let steps = epochs * tr.len().div_ceil(batch);
    let mut step = 0usize;
    'epochs: for epoch in 1..=epochs {
        let te = std::time::Instant::now();
        let mut order = tr.clone();
        shuffle(&mut order, &mut rng);
        let (mut loss_sum, mut seen, mut right) = (0.0f64, 0usize, 0usize);
        for chunk in order.chunks(batch) {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break 'epochs;
            }
            let aug: Vec<u8> = chunk.iter().map(|_| if spec.augment { rng.below(8) as u8 } else { 0 }).collect();
            let x = input(data, chunk, Some(&aug), &ad);
            let yt = Tensor::<1, Int>::from_data(TensorData::new(chunk.iter().map(|&i| y[i] as i64).collect::<Vec<_>>(), [chunk.len()]), &ad);
            let logits = net.forward(x);
            let loss = loss_fn.forward(logits.clone(), yt);
            let lv: f32 = loss.clone().into_scalar::<f32>();
            if !lv.is_finite() {
                return Err(format!("the training loss became {lv} in epoch {epoch}: lower the learning rate"));
            }
            let out = floats(logits.detach())?;
            for (b, &i) in chunk.iter().enumerate() {
                if argmax(&out[b * k..(b + 1) * k]) == y[i] {
                    right += 1;
                }
            }
            loss_sum += lv as f64 * chunk.len() as f64;
            seen += chunk.len();
            let grads = GradientsParams::from_grads(loss.backward(), &net);
            let lr = spec.learning_rate * 0.5 * (1.0 + (std::f64::consts::PI * step as f64 / steps as f64).cos());
            step += 1;
            net = opt.step(lr, net, grads);
        }
        let snapshot = net.valid();
        let (val_acc, val_balanced) = if va.is_empty() {
            (right as f64 / seen as f64, f64::NAN)
        } else {
            let pr = run(&snapshot, data, &va, &plain, k)?;
            let mut c = vec![vec![0usize; k]; k];
            for (&i, p) in va.iter().zip(&pr) {
                c[y[i]][argmax(p)] += 1;
            }
            (accuracy(&c), balanced_accuracy(&c))
        };
        let e = Epoch { epoch, train_loss: loss_sum / seen as f64, train_acc: right as f64 / seen as f64, val_acc, val_balanced, secs: te.elapsed().as_secs_f64() };
        progress(&e);
        curve.push(e);
        let score = if spec.balance && val_balanced.is_finite() { val_balanced } else { val_acc };
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, epoch, record(snapshot)?));
        }
    }
    let (_, best_epoch, weights) = best.ok_or("training stopped before the first epoch finished")?;
    let model = Model { shape, size: spec.size, seed: spec.seed, classes: classes.to_vec(), weights };
    let mut conf = vec![vec![0usize; k]; k];
    if !va.is_empty() {
        let pr = model.predict_rows(data, &va)?;
        for (&i, p) in va.iter().zip(&pr) {
            conf[y[i]][argmax(p)] += 1;
        }
    }
    Ok(Trained { model, curve, best_epoch, val_confusion: conf, n_train: tr.len(), n_val: va.len(), val_index: va, backend: BACKEND.into(), secs: t0.elapsed().as_secs_f64(), cancelled, val_by_group })
}

fn record(net: Net) -> Result<Vec<u8>, String> {
    let b = net.into_record().into_bytes().map_err(|e| format!("saving the network: {e}"))?;
    Ok(b.to_vec())
}

/// Class probabilities of `rows` (softmax of the logits), in batches.
fn run(net: &Net, data: &Prepared, rows: &[usize], device: &Device, k: usize) -> Result<Vec<Vec<f32>>, String> {
    let mut out = Vec::with_capacity(rows.len());
    for chunk in rows.chunks(128) {
        let p = burn::tensor::activation::softmax(net.forward(input(data, chunk, None, device)), 1);
        let v = floats(p)?;
        out.extend(v.chunks(k).map(<[f32]>::to_vec));
    }
    Ok(out)
}

impl Model {
    fn net(&self, device: &Device) -> Result<Net, String> {
        let rec = burn::store::ModuleRecord::from_bytes(burn::tensor::Bytes::from_bytes_vec(self.weights.clone())).map_err(|e| format!("reading the network: {e}"))?;
        Net::new(&self.shape, device).try_load_record(rec).map(|n| n.valid()).map_err(|e| format!("loading the network: {e}"))
    }

    /// Class probabilities for every image of `data`.
    pub fn predict(&self, data: &Prepared) -> Result<Vec<Vec<f32>>, String> {
        self.predict_rows(data, &(0..data.n).collect::<Vec<_>>())
    }

    fn check(&self, data: &Prepared) -> Result<(), String> {
        if data.c != self.shape.channels || data.size != self.size {
            return Err(format!("the images are {} channel(s) at {} px; the network reads {} channel(s) at {} px", data.c, data.size, self.shape.channels, self.size));
        }
        Ok(())
    }

    pub fn predict_rows(&self, data: &Prepared, rows: &[usize]) -> Result<Vec<Vec<f32>>, String> {
        self.check(data)?;
        let d = device();
        run(&self.net(&d)?, data, rows, &d, self.classes.len())
    }

    /// The pooled embedding of every image (for look-alikes): `n` rows of `4 x width` values.
    pub fn embed(&self, data: &Prepared) -> Result<Vec<Vec<f32>>, String> {
        self.check(data)?;
        let d = device();
        let net = self.net(&d)?;
        let m = self.shape.embedding_len();
        let rows: Vec<usize> = (0..data.n).collect();
        let mut out = Vec::with_capacity(data.n);
        for chunk in rows.chunks(128) {
            let v = floats(net.embed(input(data, chunk, None, &d)))?;
            out.extend(v.chunks(m).map(<[f32]>::to_vec));
        }
        Ok(out)
    }

    /// The model as a file: `SFDEEP1\n`, a little-endian u32 header length, a JSON header, then the weights.
    pub fn to_file_bytes(&self, channels: &[String], summary: &str) -> Vec<u8> {
        use sf_core::json::Json;
        let head = Json::obj()
            .with("format", Json::Str("StreamFLOW deep image classifier".into()))
            .with("version", Json::num(1.0))
            .with("backend", Json::Str(BACKEND.into()))
            .with("classes", Json::Arr(self.classes.iter().map(|c| Json::Str(c.clone())).collect()))
            .with("channels", Json::Arr(channels.iter().map(|c| Json::Str(c.clone())).collect()))
            .with("image_channels", Json::num(self.shape.channels as f64))
            .with("width", Json::num(self.shape.width as f64))
            .with("blocks", Json::num(self.shape.blocks as f64))
            .with("size", Json::num(self.size as f64))
            .with("seed", Json::num(self.seed as f64))
            .with("summary", Json::Str(summary.into()))
            .write();
        let mut out = b"SFDEEP1\n".to_vec();
        out.extend_from_slice(&(head.len() as u32).to_le_bytes());
        out.extend_from_slice(head.as_bytes());
        out.extend_from_slice(&self.weights);
        out
    }

    /// Read a model file: `(model, channel names, summary)`. The weights are checked by building the network.
    pub fn from_file_bytes(b: &[u8]) -> Result<(Model, Vec<String>, String), String> {
        use sf_core::json::Json;
        let rest = b.strip_prefix(b"SFDEEP1\n").ok_or("not a StreamFLOW deep image classifier file")?;
        let n = u32::from_le_bytes(rest.get(..4).ok_or("the file is cut short")?.try_into().unwrap()) as usize;
        let head = std::str::from_utf8(rest.get(4..4 + n).ok_or("the file is cut short")?).map_err(|_| "the header is not text")?;
        let j = Json::parse(head).map_err(|e| format!("the header: {e}"))?;
        let us = |k: &str| j.get(k).and_then(Json::as_f64).map(|v| v as usize).ok_or(format!("the header has no {k}"));
        if j.get("version").and_then(Json::as_f64).is_some_and(|v| v > 1.0) {
            return Err("this classifier was saved by a newer StreamFLOW".into());
        }
        let strs = |k: &str| j.get(k).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>()).unwrap_or_default();
        let classes = strs("classes");
        let shape = NetShape { channels: us("image_channels")?, classes: classes.len(), width: us("width")?, blocks: us("blocks")? };
        let size = us("size")?;
        // what a damaged header could ask for would not fit in memory
        if shape.classes < 2 || !(1..=64).contains(&shape.channels) || !(1..=1024).contains(&shape.width) || !(1..=64).contains(&shape.blocks) || !(8..=4096).contains(&size) {
            return Err("the header describes a network this file cannot hold".into());
        }
        let model = Model { shape, size, seed: us("seed")? as u64, classes, weights: rest[4 + n..].to_vec() };
        model.net(&device())?;
        Ok((model, strs("channels"), j.get("summary").and_then(Json::as_str).unwrap_or("").to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::imgfeat::Plane;

    /// Two classes a network can tell apart only by shape: a bright disc or a bright bar, each at a random place,
    /// size and turn, on noise.
    fn shapes(n: usize, seed: u64) -> (Prepared, Vec<usize>) {
        let mut rng = Rng::new(seed);
        let mut pr = Prepared::new(1, 24);
        let mut y = Vec::new();
        for i in 0..n {
            let class = i % 2;
            let (cx, cy) = (8.0 + 8.0 * rng.next_f64(), 8.0 + 8.0 * rng.next_f64());
            let r = 3.0 + 3.0 * rng.next_f64();
            let horizontal = rng.next_f64() < 0.5;
            let mut px = vec![0f32; 24 * 24];
            for yy in 0..24 {
                for xx in 0..24 {
                    let (dx, dy) = (xx as f64 - cx, yy as f64 - cy);
                    let inside = if class == 0 { dx * dx + dy * dy <= r * r } else if horizontal { dx.abs() <= r + 3.0 && dy.abs() <= 1.0 } else { dy.abs() <= r + 3.0 && dx.abs() <= 1.0 };
                    px[yy * 24 + xx] = if inside { 1.0 } else { 0.0 } + 0.15 * rng.next_f64() as f32;
                }
            }
            pr.push(&[&Plane::new(24, 24, px).unwrap()], seed, i as u64).unwrap();
            y.push(class);
        }
        (pr, y)
    }

    #[test]
    fn split_is_stratified_and_seeded() {
        let y: Vec<usize> = (0..50).map(|i| if i < 40 { 0 } else { 1 }).collect();
        let (tr, va) = split(&y, 2, 0.2, 3);
        assert_eq!(va.iter().filter(|&&i| y[i] == 0).count(), 8);
        assert_eq!(va.iter().filter(|&&i| y[i] == 1).count(), 2);
        assert_eq!(tr.len() + va.len(), 50);
        assert_eq!(split(&y, 2, 0.2, 3), (tr.clone(), va.clone()));
        assert_ne!(split(&y, 2, 0.2, 4).1, va);
    }

    #[test]
    fn a_group_split_holds_out_whole_groups_and_falls_back_for_a_class_of_one_group() {
        // class 0: groups 0..5 of 10 images each; class 1: all 30 images in group 9
        let mut y = vec![0usize; 50];
        let mut g: Vec<usize> = (0..50).map(|i| i / 10).collect();
        y.extend(vec![1usize; 30]);
        g.extend(vec![9usize; 30]);
        let (tr, va, by) = split_groups(&y, &g, 2, 0.2, 3);
        assert_eq!(by, vec![0]);
        assert_eq!(tr.len() + va.len(), 80);
        let held: std::collections::BTreeSet<usize> = va.iter().filter(|&&i| y[i] == 0).map(|&i| g[i]).collect();
        assert_eq!(held.len(), 1, "20% of 50 = 10 images = one whole group");
        assert!(tr.iter().all(|&i| y[i] == 1 || !held.contains(&g[i])), "no held-out group is trained on");
        assert_eq!(va.iter().filter(|&&i| y[i] == 1).count(), 6, "the one-group class is split by image");
        assert_eq!(split_groups(&y, &g, 2, 0.2, 3), (tr, va, by));
        // never every group: two groups and a share of 0.9 still keep one
        let (tr2, va2, _) = split_groups(&[0, 0, 0, 0, 1, 1], &[0, 0, 1, 1, 2, 2], 2, 0.9, 1);
        assert!(tr2.iter().any(|&i| i < 4) && va2.iter().any(|&i| i < 4));
        // classes that share their donors: a donor held out for one class is not trained on for another
        let y3: Vec<usize> = (0..120).map(|i| i % 3).collect();
        let g3: Vec<usize> = (0..120).map(|i| i / 20).collect();
        for seed in 0..20 {
            let (tr, va, by) = split_groups(&y3, &g3, 3, 0.2, seed);
            let held: std::collections::BTreeSet<usize> = va.iter().map(|&i| g3[i]).collect();
            assert!(by.len() == 3 && !held.is_empty() && tr.iter().all(|&i| !held.contains(&g3[i])));
        }
    }

    #[test]
    fn a_small_resnet_learns_discs_from_bars_and_round_trips_through_its_file() {
        let (data, y) = shapes(240, 11);
        let spec = TrainSpec { size: 24, width: 8, blocks: 1, epochs: 8, batch: 32, learning_rate: 3e-3, seed: 5, val_share: 0.25, ..TrainSpec::default() };
        let classes = vec!["disc".to_string(), "bar".to_string()];
        let seen = std::cell::Cell::new(0);
        let t = train(&data, &y, &classes, &spec, &|_| seen.set(seen.get() + 1), &AtomicBool::new(false)).unwrap();
        assert_eq!(seen.get(), 8);
        assert_eq!(t.n_val, 60);
        let best = t.curve.iter().map(|e| e.val_acc).fold(0.0, f64::max);
        assert!(best >= 0.9, "validation accuracy {best}: {:?}", t.curve);
        assert_eq!(t.val_confusion.iter().flatten().sum::<usize>(), 60);
        // the kept weights reproduce the best epoch's validation accuracy
        let right: usize = (0..2).map(|c| t.val_confusion[c][c]).sum();
        assert!((right as f64 / 60.0 - best).abs() < 1e-9, "{right} vs {best}");
        // new images of the same kind
        let (fresh, fy) = shapes(80, 99);
        let p = t.model.predict(&fresh).unwrap();
        let acc = p.iter().zip(&fy).filter(|&(ref p, &c)| argmax(p) == c).count() as f64 / 80.0;
        assert!(acc >= 0.85, "accuracy on new images {acc}");
        assert!(p.iter().all(|r| (r.iter().sum::<f32>() - 1.0).abs() < 1e-4));
        let e = t.model.embed(&fresh).unwrap();
        assert_eq!((e.len(), e[0].len()), (80, 32));
        // file round trip: same predictions
        let bytes = t.model.to_file_bytes(&["Ch1".into()], "test");
        let (m2, ch, sum) = Model::from_file_bytes(&bytes).unwrap();
        assert_eq!((ch, sum.as_str()), (vec!["Ch1".to_string()], "test"));
        assert_eq!(m2.predict(&fresh).unwrap(), p);
        assert!(Model::from_file_bytes(b"nope").is_err());
        // seeded: the same run gives the same curve
        let t2 = train(&data, &y, &classes, &spec, &|_| {}, &AtomicBool::new(false)).unwrap();
        let a: Vec<f64> = t.curve.iter().map(|e| e.train_loss).collect();
        let b: Vec<f64> = t2.curve.iter().map(|e| e.train_loss).collect();
        assert_eq!(a, b, "same seed, same losses");
    }

    #[test]
    fn cancelling_before_the_first_epoch_is_an_error_not_a_model() {
        let (data, y) = shapes(20, 1);
        let spec = TrainSpec { size: 24, width: 4, blocks: 1, epochs: 2, ..TrainSpec::default() };
        let r = train(&data, &y, &["a".into(), "b".into()], &spec, &|_| {}, &AtomicBool::new(true));
        assert!(r.is_err());
    }
}
