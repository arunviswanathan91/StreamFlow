//! Imaging for AI agents, part two: images opened as a sample of their own (`open_images`, also an Amnis `.cif`),
//! and the deep image classifier (plan I7, deep route): `train_image_classifier` with `method: "deep"` trains a
//! small ResNet on the images themselves as a background job (`wait_for_job`), `classify_images` and
//! `find_similar_images` use it like the classical one, and `save_image_classifier` / `load_image_classifier`
//! keep it in a `.sfdeep` file.

use super::assistant_tools::path_arg;
use super::App;
use crate::assist::ToolOutput;
use crate::imaging::{self, DeepImageModel, DeepJob};
use sf_core::json::Json;
use sf_gating::{GateTree, NodeId};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type R<T> = Result<T, String>;

fn text<'a>(input: &'a Json, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn num(input: &Json, key: &str) -> Option<f64> {
    input.get(key).and_then(Json::as_f64).filter(|v| v.is_finite())
}

fn flag(input: &Json, key: &str, default: bool) -> bool {
    input.get(key).and_then(Json::as_bool).unwrap_or(default)
}

fn strings(input: &Json, key: &str) -> Vec<String> {
    input.get(key).and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_string())).collect()).unwrap_or_default()
}

/// The confusion matrix as text, with per-class recall and the balanced accuracy (mean recall).
pub fn confusion_text(labels: &[String], conf: &[Vec<usize>]) -> String {
    let mut t = format!("  {:<16}{}{:>10}\n", "", labels.iter().map(|l| format!("{:>12}", l.chars().take(11).collect::<String>())).collect::<String>(), "recall");
    let mut recalls = Vec::new();
    for (l, row) in conf.iter().enumerate() {
        let n: usize = row.iter().sum();
        let r = if n > 0 { row[l] as f64 / n as f64 } else { f64::NAN };
        if n > 0 {
            recalls.push(r);
        }
        t.push_str(&format!("  {:<16}{}{:>9.1}%\n", labels[l], row.iter().map(|c| format!("{c:>12}")).collect::<String>(), 100.0 * r));
    }
    let total: usize = conf.iter().flatten().sum();
    let right: usize = (0..conf.len()).map(|i| conf[i][i]).sum();
    t.push_str(&format!(
        "  accuracy {:.1}% ({right} of {total}); balanced accuracy (mean recall over classes) {:.1}%\n",
        100.0 * right as f64 / total.max(1) as f64,
        100.0 * recalls.iter().sum::<f64>() / recalls.len().max(1) as f64
    ));
    t
}

impl App {
    pub(super) fn run_deep_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "open_images" => self.im_open_images(input).map(ToolOutput::ok),
            "save_image_classifier" => self.im_save_model(input).map(ToolOutput::ok),
            "load_image_classifier" => self.im_load_model(input).map(ToolOutput::ok),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    // ---- images as a sample ------------------------------------------------------------------------------------

    pub(super) fn im_open_images(&mut self, input: &Json) -> R<String> {
        let path = text(input, "path").ok_or("'path' is required: a folder of per-event images (or one sub-folder of them per class), or an Amnis .cif / .rif file")?;
        let p = std::path::Path::new(path);
        self.session.guard_load(p)?;
        let names = strings(input, "channel_names");
        let is = imaging::open_image_sample(p, &names)?;
        if self.session.samples().iter().any(|s| s.name == is.sample.name) {
            return Err(format!("a sample named {} is already loaded", is.sample.name));
        }
        let name = is.sample.name.clone();
        let si = self.session.add_sample(is.sample);
        let s = self.session.sample(si);
        let mut out = format!("Opened {} as sample {si} \"{name}\": {} events, one per image. ", p.display(), s.n_events);
        out.push_str(&imaging::link_report(&is.link, s));
        self.session.images.forget(&name);
        self.session.images.links.insert(name.clone(), is.link);
        if !is.classes.is_empty() && flag(input, "class_populations", true) {
            let groups: Vec<(String, Vec<u32>)> = is.classes.clone();
            self.session.add_index_populations(si, GateTree::ROOT, groups)?;
            out.push_str(&format!(
                "\nOne population per class sub-folder under All Events (the Class parameter holds 0 to {} in this order): {}.",
                is.classes.len() - 1,
                is.classes.iter().map(|(n, r)| format!("{n} {}", r.len())).collect::<Vec<_>>().join(", ")
            ));
        }
        out.push_str("\nNext: image_wall to look, compute_image_features for Img- parameters, train_image_classifier (classical or deep).");
        self.status = format!("Opened {name}: {} images.", self.session.sample(si).n_events);
        Ok(out)
    }

    // ---- deep classifier -----------------------------------------------------------------------------------------

    /// Indices of the image channels named in `channels` (all when empty).
    fn deep_channels(&self, si: usize, wanted: &[String]) -> R<(Vec<usize>, Vec<String>)> {
        let names = self.session.images.link(&self.session.sample(si).name).ok_or_else(|| format!("No image data: no images are linked to sample {si} (link_images or open_images first)"))?.channel_names.clone();
        if wanted.is_empty() {
            return Ok(((0..names.len()).collect(), names));
        }
        let mut idx = Vec::new();
        for w in wanted {
            idx.push(names.iter().position(|n| n.eq_ignore_ascii_case(w)).ok_or_else(|| format!("no image channel {w}; the image channels are {}", names.join(", ")))?);
        }
        Ok((idx.clone(), idx.iter().map(|&k| names[k].clone()).collect()))
    }

    /// Prepare `rows`' images for the network into `pr` (`pr.c` channels: `use_idx`): `(rows kept, unreadable count,
    /// first error)`. Images are read past the cache: a pass reads each once.
    fn deep_prepare(&self, pr: &mut sf_deep::prep::Prepared, si: usize, rows: &[usize], use_idx: &[usize], seed: u64) -> (Vec<usize>, usize, Option<String>) {
        let (mut kept, mut bad, mut first) = (Vec::with_capacity(rows.len()), 0, None);
        for &r in rows {
            match self.session.event_image_once(si, r) {
                Ok(img) => {
                    let planes: Vec<&sf_core::imgfeat::Plane> = use_idx.iter().filter_map(|&k| img.planes.get(k)).collect();
                    match pr.push(&planes, seed, r as u64) {
                        Ok(()) => kept.push(r),
                        Err(e) => {
                            bad += 1;
                            first.get_or_insert(e);
                        }
                    }
                }
                Err(e) => {
                    bad += 1;
                    first.get_or_insert(e);
                }
            }
        }
        (kept, bad, first)
    }

    /// A chunk of `rows` prepared on its own: `(prepared, rows kept)`.
    fn deep_prepare_chunk(&self, si: usize, rows: &[usize], use_idx: &[usize], size: usize, seed: u64) -> (sf_deep::prep::Prepared, Vec<usize>) {
        let mut pr = sf_deep::prep::Prepared::new(use_idx.len(), size);
        pr.reserve_exact(rows.len());
        let (kept, _, _) = self.deep_prepare(&mut pr, si, rows, use_idx, seed);
        (pr, kept)
    }

    /// `train_image_classifier` with `method: "deep"`: gather and prepare the images now, train on a worker.
    pub(super) fn im_train_deep(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        if let Some(j) = &self.session.images.deep_job {
            return Err(format!("the deep classifier {} is still training: wait_for_job (or cancel_job) first", j.name));
        }
        let name = text(input, "name").ok_or("'name' is required: the classifier's name (used by classify_images)")?.to_string();
        let classes = input.get("classes").and_then(Json::as_arr).filter(|a| a.len() >= 2).ok_or("'classes' is required: at least two {\"label\", \"sample\", \"population\"} entries")?;
        let seed = num(input, "seed").map_or(1, |v| v as u64);
        let max = num(input, "max_per_class").map_or(5000, |v| v.clamp(10.0, 200_000.0) as usize);
        let def = sf_deep::TrainSpec::default();
        let spec = sf_deep::TrainSpec {
            size: num(input, "image_size").map_or(def.size, |v| v.clamp(16.0, 256.0) as usize),
            width: num(input, "width").map_or(def.width, |v| v.clamp(4.0, 128.0) as usize),
            blocks: num(input, "blocks").map_or(def.blocks, |v| v.clamp(1.0, 4.0) as usize),
            epochs: num(input, "epochs").map_or(def.epochs, |v| v.clamp(1.0, 500.0) as usize),
            batch: num(input, "batch").map_or(def.batch, |v| v.clamp(2.0, 512.0) as usize),
            learning_rate: num(input, "learning_rate").map_or(def.learning_rate, |v| v.clamp(1e-6, 1.0)),
            weight_decay: def.weight_decay,
            seed,
            val_share: num(input, "validation_share").map_or(def.val_share, |v| v.clamp(0.0, 0.5)),
            augment: flag(input, "augment", true),
            balance: flag(input, "balance", true),
        };
        let requested = text(input, "device").unwrap_or("cpu").to_ascii_lowercase();
        let validation = text(input, "validation").unwrap_or("auto").to_ascii_lowercase();
        if !["auto", "samples", "cells"].contains(&validation.as_str()) {
            return Err(format!("'validation' is auto, samples or cells, not {validation}"));
        }
        let mut groups: Vec<usize> = Vec::new();
        let wanted = strings(input, "channels");
        let mut labels: Vec<String> = Vec::new();
        let mut chans: Option<Vec<String>> = None;
        let mut y: Vec<usize> = Vec::new();
        let (mut unread, mut first_err) = (0usize, None);
        // first every class's rows, then one buffer of their total size, filled once
        let mut plan: Vec<(String, usize, Vec<usize>, Vec<usize>)> = Vec::new();
        for (k, c) in classes.iter().enumerate() {
            let label = c.get("label").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("each class needs a 'label'")?.to_string();
            let si = self.sample_arg(c)?;
            let node: NodeId = self.node_at(si, &path_arg(c, "population")?)?;
            let (use_idx, use_names) = self.deep_channels(si, &wanted)?;
            match &chans {
                None => chans = Some(use_names.clone()),
                Some(prev) if *prev != use_names => return Err(format!("sample {si}'s image channels ({}) differ from the first class's ({}): one classifier reads one set of channels", use_names.join(", "), prev.join(", "))),
                _ => {}
            }
            let all = self.session.population_rows(si, node)?;
            let link = self.session.images.link(&self.session.sample(si).name).unwrap();
            let mut rows: Vec<usize> = all.into_iter().filter(|&r| link.has_image(self.session.sample(si), r)).collect();
            if rows.len() > max {
                let pick = sf_core::rng::Rng::new(seed.wrapping_add(k as u64)).choose_sorted(rows.len(), max);
                rows = pick.into_iter().map(|q| rows[q]).collect();
            }
            plan.push((label, si, use_idx, rows));
        }
        let n_channels = chans.as_ref().map_or(0, Vec::len);
        let mut data = sf_deep::prep::Prepared::new(n_channels, spec.size);
        data.reserve_exact(plan.iter().map(|p| p.3.len()).sum());
        for (label, si, use_idx, rows) in &plan {
            let (kept, bad, first) = self.deep_prepare(&mut data, *si, rows, use_idx, seed);
            unread += bad;
            if first_err.is_none() {
                first_err = first;
            }
            let li = labels.iter().position(|l| l == label).unwrap_or_else(|| {
                labels.push(label.clone());
                labels.len() - 1
            });
            y.extend(std::iter::repeat(li).take(kept.len()));
            groups.extend(std::iter::repeat(*si).take(kept.len()));
        }
        drop(plan);
        let channels = chans.unwrap();
        if labels.len() < 2 {
            return Err("two different labels are needed".into());
        }
        let counts: Vec<usize> = (0..labels.len()).map(|l| y.iter().filter(|&&v| v == l).count()).collect();
        if let Some(l) = counts.iter().position(|&c| c < 4) {
            return Err(format!("class {} has only {} readable images; at least 4 are needed (training and validation)", labels[l], counts[l]));
        }
        let shape = sf_deep::net::NetShape { channels: channels.len(), classes: labels.len(), width: spec.width, blocks: spec.blocks };
        // samples per label: cells of one sample resemble each other, so with several samples per label the honest
        // validation holds out whole samples (auto); a label from one sample can only be split by image
        let samples_of = |l: usize| {
            let mut v: Vec<usize> = (0..y.len()).filter(|&i| y[i] == l).map(|i| groups[i]).collect();
            v.sort_unstable();
            v.dedup();
            v.len()
        };
        let per_label: Vec<usize> = (0..labels.len()).map(samples_of).collect();
        let multi_sample = per_label.iter().any(|&n| n >= 2);
        let by_sample = match validation.as_str() {
            "cells" => false,
            "samples" => true,
            _ => per_label.iter().all(|&n| n >= 2),
        };
        let val_text = if spec.val_share <= 0.0 {
            "no validation images".to_string()
        } else if by_sample {
            format!("validation holds out whole samples, about {:.0}% of each class's images (seeded)", 100.0 * spec.val_share)
        } else {
            format!("{:.0}% of each class held out for validation (stratified by image, seeded)", 100.0 * spec.val_share)
        };
        let mut preface = format!(
            "Deep image classifier \"{name}\": {} on the images themselves (channels {}), {} x {} px each, prepared after deepometry's method (each channel clipped at its own 0.5th-99.5th percentiles and scaled to 0..1, cropped about the centre or padded with seeded noise like its border).\nImages per class: {}{}.\nTraining: Adam, learning rate {} falling along a cosine to 0, weight decay {}, {} epochs, batches of {}, {}{}; seed {seed}; {}; the epoch with the best {} is kept.\n",
            shape.label(),
            channels.join(", "),
            spec.size,
            spec.size,
            labels.iter().zip(&counts).map(|(l, c)| format!("{l} {c}")).collect::<Vec<_>>().join(", "),
            if counts.iter().any(|&c| c >= max) { format!(" (at most {max} per class entry, a seeded random draw)") } else { String::new() },
            spec.learning_rate,
            spec.weight_decay,
            spec.epochs,
            spec.batch,
            if spec.augment { "random flips and quarter turns" } else { "no augmentation" },
            if spec.balance { ", loss weighted by the square root of the inverse class share (a rare class is not ignored, nor does a class of a dozen images outweigh thousands)" } else { "" },
            val_text,
            if spec.balance { "balanced validation accuracy (mean recall over the classes)" } else { "validation accuracy" }
        );
        if unread > 0 {
            preface.push_str(&format!("Left out: {unread} image(s) that could not be read (first: {}).\n", first_err.unwrap_or_default()));
        }
        let actual = sf_deep::BACKEND.to_string();
        let req_note = if requested == "cpu" { "cpu".to_string() } else { format!("{requested} (not in this build: the CPU ran)") };
        let progress = Arc::new(Mutex::new(Vec::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let epochs = spec.epochs;
        let (pg, cc, lab) = (progress.clone(), cancel.clone(), labels.clone());
        let grp = by_sample.then_some(groups);
        let job = crate::jobs::spawn(format!("training the deep image classifier {name}"), move || {
            sf_deep::train_grouped(&data, &y, grp.as_deref(), &lab, &spec, &|e| pg.lock().unwrap().push(*e), &cc)
        });
        self.session.images.deep_job = Some(DeepJob { name: name.clone(), job, progress, cancel, channels, epochs, preface: preface.clone(), requested: req_note.clone(), validation: validation.clone(), multi_sample });
        self.status = format!("Training the deep image classifier {name}…");
        Ok(format!("{preface}Backend: requested {req_note}, actual {actual}.\nTraining started in the background: wait_for_job, then classify_images with model \"{name}\"."))
    }

    /// `running: ...` while a deep classifier trains.
    pub(super) fn deep_job_label(&self) -> Option<String> {
        self.session.images.deep_job.as_ref().map(|j| {
            let p = j.progress.lock().map(|p| p.last().copied()).ok().flatten();
            match p {
                Some(e) => format!("{} (epoch {} of {} done, training loss {:.3}, validation accuracy {:.1}%)", j.job.label, e.epoch, j.epochs, e.train_loss, 100.0 * e.val_acc),
                None => format!("{} (first epoch running)", j.job.label),
            }
        })
    }

    /// Collect a finished deep training job: the model is kept and the report becomes the job note.
    pub(super) fn deep_poll(&mut self) -> Option<String> {
        let j = self.session.images.deep_job.as_mut()?;
        let r = j.job.poll()?;
        let j = self.session.images.deep_job.take().unwrap();
        let t = match r {
            Ok(tr) => {
                let mut t = j.preface.clone();
                t.push_str(&format!("Backend: requested {}, actual {}. Took {:.0} s{}.\n", j.requested, tr.backend, tr.secs, if tr.cancelled { " (stopped early by cancel_job; the best epoch so far is kept)" } else { "" }));
                t.push_str("Epoch: training loss, training accuracy, validation accuracy, balanced validation accuracy (mean recall over the classes):\n");
                for e in &tr.curve {
                    t.push_str(&format!("  {:>3}: {:.4}  {:.1}%  {:.1}%  {:.1}%{}\n", e.epoch, e.train_loss, 100.0 * e.train_acc, 100.0 * e.val_acc, 100.0 * e.val_balanced, if e.epoch == tr.best_epoch { "  <- kept" } else { "" }));
                }
                if tr.n_val > 0 {
                    let k = tr.model.classes.len();
                    let by: Vec<&str> = tr.val_by_group.iter().map(|&c| tr.model.classes[c].as_str()).collect();
                    let cells: Vec<&str> = (0..k).filter(|c| !tr.val_by_group.contains(c)).map(|c| tr.model.classes[c].as_str()).collect();
                    t.push_str(&format!("Validation split: requested {}; actual {}.\n", j.validation, match (by.is_empty(), cells.is_empty()) {
                        (false, true) => "whole samples held out for every class".to_string(),
                        (true, _) => "by image".to_string(),
                        (false, false) => format!("whole samples held out for {}; by image for {} (all their images come from one sample)", by.join(", "), cells.join(", ")),
                    }));
                    if by.is_empty() && j.multi_sample {
                        t.push_str("Caution: the validation images come from the same samples as the training images. Cells of one sample (donor, tube, run) resemble each other, so expect lower accuracy on new samples; validation \"samples\" measures that.\n");
                    }
                    t.push_str(&format!("Validation confusion matrix ({} held-out images never trained on; rows = true class, columns = predicted):\n", tr.n_val));
                    t.push_str(&confusion_text(&tr.model.classes, &tr.val_confusion));
                    if let Some(w) = near_chance(&tr.val_confusion) {
                        t.push_str(&w);
                    }
                } else {
                    t.push_str("No validation images (validation_share 0): the accuracies above are on the training images and say little about new cells.\n");
                }
                t.push_str(&format!("Kept for this session as \"{}\"; save_image_classifier writes it to a .sfdeep file.", j.name));
                self.session.images.deep_models.insert(j.name.clone(), DeepImageModel { model: tr.model, channels: j.channels, summary: t.clone() });
                self.status = format!("Deep image classifier {} trained.", j.name);
                t
            }
            Err(e) => {
                self.status = format!("Training {} failed: {e}", j.name);
                format!("Training the deep image classifier {} failed: {e}", j.name)
            }
        };
        Some(t)
    }

    /// Stop the deep training (the best epoch so far is kept); its label, if one was running.
    pub(super) fn deep_cancel(&mut self) -> Option<String> {
        let j = self.session.images.deep_job.as_ref()?;
        j.cancel.store(true, Ordering::Relaxed);
        Some(j.job.label.clone())
    }

    /// `classify_images` with a deep model.
    pub(super) fn im_classify_deep(&mut self, mname: &str, input: &Json) -> R<String> {
        let dm = self.session.images.deep_models.get(mname).cloned().unwrap();
        let si = self.sample_arg(input)?;
        let node = self.node_at(si, &path_arg(input, "population")?)?;
        let (use_idx, _) = self.deep_channels(si, &dm.channels)?;
        let min_p = num(input, "min_probability").unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        let all = self.session.population_rows(si, node)?;
        let link = self.session.images.link(&self.session.sample(si).name).unwrap();
        let with: Vec<usize> = all.iter().copied().filter(|&r| link.has_image(self.session.sample(si), r)).collect();
        let k = dm.model.classes.len();
        let mut groups: Vec<Vec<u32>> = vec![Vec::new(); k + 1];
        let mut prob_sum = vec![0.0f64; k];
        let mut why = [0usize; 3]; // no image, unreadable, below min_probability
        let has: std::collections::HashSet<usize> = with.iter().copied().collect();
        for &r in all.iter().filter(|r| !has.contains(r)) {
            groups[k].push(r as u32);
            why[0] += 1;
        }
        let t0 = std::time::Instant::now();
        for chunk in with.chunks(2048) {
            let (pr, kept) = self.deep_prepare_chunk(si, chunk, &use_idx, dm.model.size, dm.model.seed);
            let ks: std::collections::HashSet<usize> = kept.iter().copied().collect();
            for &r in chunk.iter().filter(|r| !ks.contains(r)) {
                groups[k].push(r as u32);
                why[1] += 1;
            }
            let probs = dm.model.predict(&pr)?;
            for (&r, p) in kept.iter().zip(&probs) {
                let best = (0..k).max_by(|&a, &b| p[a].total_cmp(&p[b]).then(b.cmp(&a))).unwrap_or(0);
                if p[best] >= min_p {
                    groups[best].push(r as u32);
                    prob_sum[best] += p[best] as f64;
                } else {
                    groups[k].push(r as u32);
                    why[2] += 1;
                }
            }
        }
        groups[k].sort_unstable();
        let mut named: Vec<(String, Vec<u32>)> = dm.model.classes.iter().enumerate().map(|(c, l)| (format!("{mname}: {l}"), groups[c].clone())).collect();
        if !groups[k].is_empty() {
            named.push((format!("{mname}: unassigned"), groups[k].clone()));
        }
        let classified: usize = groups[..k].iter().map(Vec::len).sum();
        self.session.add_index_populations(si, node, named.clone())?;
        let mut t = format!("Classified {classified} of the population's {} events in sample {si} with the deep classifier \"{mname}\" ({}; {:.1} s){}; populations made under the population (one undo step):\n", all.len(), sf_deep::BACKEND, t0.elapsed().as_secs_f64(), if min_p > 0.0 { format!(", a class only when its probability is at least {min_p}") } else { String::new() });
        for (c, (nm, g)) in named.iter().enumerate() {
            t.push_str(&format!("  {nm}: {} events ({:.1}%){}\n", g.len(), 100.0 * g.len() as f64 / all.len().max(1) as f64, if c < k && !g.is_empty() { format!(", mean probability {:.2}", prob_sum[c] / g.len() as f64) } else { String::new() }));
        }
        if !groups[k].is_empty() {
            let parts: Vec<String> = [(why[0], "no image".to_string()), (why[1], "image could not be read".to_string()), (why[2], format!("no class reached probability {min_p}"))].into_iter().filter(|(n, _)| *n > 0).map(|(n, w)| format!("{n} {w}")).collect();
            t.push_str(&format!("Unassigned, never forced into a class: {}.\n", parts.join("; ")));
        }
        t.push_str("Check some of each class with image_wall before trusting the counts.");
        self.status = format!("{classified} events classified by {mname}.");
        Ok(t)
    }

    /// The deep embeddings of `rows`, for look-alikes: `(rows kept, embeddings)`.
    pub(super) fn deep_embeddings(&mut self, mname: &str, si: usize, rows: &[usize]) -> R<(Vec<usize>, Vec<Vec<f64>>)> {
        let dm = self.session.images.deep_models.get(mname).cloned().ok_or_else(|| format!("no deep image classifier {mname}"))?;
        let (use_idx, _) = self.deep_channels(si, &dm.channels)?;
        let (mut keep, mut out) = (Vec::new(), Vec::new());
        for chunk in rows.chunks(2048) {
            let (pr, kept) = self.deep_prepare_chunk(si, chunk, &use_idx, dm.model.size, dm.model.seed);
            let e = dm.model.embed(&pr)?;
            keep.extend(kept);
            out.extend(e.into_iter().map(|v| v.into_iter().map(f64::from).collect::<Vec<_>>()));
        }
        Ok((keep, out))
    }

    fn im_save_model(&mut self, input: &Json) -> R<String> {
        let mname = text(input, "model").ok_or("'model' is required: the name of a deep image classifier")?;
        let path = text(input, "path").ok_or("'path' is required: the .sfdeep file to write")?;
        let dm = match self.session.images.deep_models.get(mname) {
            Some(d) => d.clone(),
            None if self.session.images.models.contains_key(mname) => return Err(format!("{mname} is a classical classifier, which is kept for this session only; only deep classifiers are saved to a file")),
            None => return Err(format!("no deep image classifier {mname}")),
        };
        let p = std::path::Path::new(path);
        if p.exists() && !flag(input, "overwrite", false) {
            return Err(format!("{path} exists; pass overwrite to replace it"));
        }
        let bytes = dm.model.to_file_bytes(&dm.channels, &dm.summary);
        std::fs::write(p, &bytes).map_err(|e| format!("{path}: {e}"))?;
        Ok(format!("Saved the deep image classifier {mname} ({} classes: {}; channels {}; {} KB) to {path}. load_image_classifier reads it back.", dm.model.classes.len(), dm.model.classes.join(", "), dm.channels.join(", "), bytes.len() / 1024))
    }

    fn im_load_model(&mut self, input: &Json) -> R<String> {
        let path = text(input, "path").ok_or("'path' is required: a .sfdeep file")?;
        let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let (model, channels, summary) = sf_deep::Model::from_file_bytes(&bytes)?;
        let name = text(input, "name").map(str::to_string).unwrap_or_else(|| std::path::Path::new(path).file_stem().map_or_else(|| "model".into(), |s| s.to_string_lossy().into_owned()));
        let t = format!("Loaded the deep image classifier \"{name}\" from {path}: {} classes ({}), reads image channels {} at {} px. Use it with classify_images (model \"{name}\").", model.classes.len(), model.classes.join(", "), channels.join(", "), model.size);
        self.session.images.deep_models.insert(name, DeepImageModel { model, channels, summary });
        Ok(t)
    }
}

/// A warning when a classifier's balanced accuracy on held-out images is within 10 points of chance (1 / classes):
/// high plain accuracy then only means the commonest class is guessed for every cell.
pub fn near_chance(conf: &[Vec<usize>]) -> Option<String> {
    let k = conf.iter().filter(|r| r.iter().sum::<usize>() > 0).count();
    if k < 2 {
        return None;
    }
    let bal = sf_deep::balanced_accuracy(conf);
    let chance = 1.0 / k as f64;
    (bal < chance + 0.10).then(|| {
        format!(
            "WARNING: balanced validation accuracy {:.1}% is close to chance ({:.1}% for {k} classes): the network mostly gives every cell the commonest class, whatever its plain accuracy. Train longer (more epochs), give the rare classes more images, or use method classical; do not use this model's classes as results.\n",
            100.0 * bal,
            100.0 * chance
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imaging::fixture;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    /// Two class folders of single-channel 20 x 20 TIFFs: bright discs or bright bars at random places, on noise.
    fn class_folders(tag: &str, n: usize) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("sf-deep-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut rng = sf_core::rng::Rng::new(4);
        for (c, class) in ["disc", "bar"].iter().enumerate() {
            std::fs::create_dir_all(d.join(class)).unwrap();
            for k in 0..n {
                let (cx, cy) = (6.0 + 8.0 * rng.next_f64(), 6.0 + 8.0 * rng.next_f64());
                let r = 2.5 + 2.0 * rng.next_f64();
                let px: Vec<u16> = (0..400)
                    .map(|i| {
                        let (dx, dy) = ((i % 20) as f64 - cx, (i / 20) as f64 - cy);
                        let inside = if c == 0 { dx * dx + dy * dy <= r * r } else { dx.abs() <= r + 3.0 && dy.abs() <= 1.0 };
                        (if inside { 3000.0 } else { 200.0 } + 300.0 * rng.next_f64()) as u16
                    })
                    .collect();
                fixture::write_tiff(&d.join(class).join(format!("{k}_Ch1.ome.tif")), &[px], 20, 20);
            }
        }
        d
    }

    #[test]
    fn a_model_that_guesses_the_commonest_class_is_flagged_and_a_useful_one_is_not() {
        // 5 classes, every cell called the first: 97.8% plain accuracy, 20% balanced
        let lazy = vec![vec![6310, 0, 0, 0, 0], vec![121, 0, 0, 0, 0], vec![14, 0, 0, 0, 0], vec![3, 0, 0, 0, 0], vec![5, 0, 0, 0, 0]];
        assert!(near_chance(&lazy).unwrap().contains("20.0%"));
        let fair = vec![vec![80, 20], vec![30, 70]];
        assert!(near_chance(&fair).is_none());
    }

    fn wait_done(app: &mut App) -> String {
        for _ in 0..40 {
            let w = app.run_tool("wait_for_job", &j(r#"{"max_seconds":50}"#));
            if !w.text.starts_with("running") {
                return w.text;
            }
        }
        panic!("training did not finish");
    }

    #[test]
    fn with_each_class_from_two_samples_validation_holds_out_whole_samples() {
        // 2026-12-20, VCU epithelial cells: validation by image said 88%; donors never trained on gave 67%
        let (a, b) = (class_folders("donorA", 12), class_folders("donorB", 12));
        let mut app = App::new();
        app.ai.headless = true;
        for d in [&a, &b] {
            assert!(!app.run_tool("open_images", &Json::obj().with("path", Json::Str(d.display().to_string()))).is_error);
        }
        let classes = r#"[{"label":"disc","sample":0,"population":["disc"]},{"label":"disc","sample":1,"population":["disc"]},{"label":"bar","sample":0,"population":["bar"]},{"label":"bar","sample":1,"population":["bar"]}]"#;
        let train = |app: &mut App, extra: &str| {
            let t = app.run_tool("train_image_classifier", &j(&format!(r#"{{"name":"g","method":"deep","classes":{classes},"epochs":1,"image_size":20,"width":4,"blocks":1,"batch":8,"seed":2{extra}}}"#)));
            assert!(!t.is_error, "{}", t.text);
            t.text
        };
        let start = train(&mut app, "");
        assert!(start.contains("validation holds out whole samples"), "{start}");
        let done = wait_done(&mut app);
        assert!(done.contains("Validation split: requested auto; actual whole samples held out for every class.") && !done.contains("Caution"), "{done}");
        assert!(done.contains("(24 held-out images"), "one whole sample of 12 images per class held out: {done}");
        let _ = train(&mut app, r#","validation":"cells""#);
        let cells = wait_done(&mut app);
        assert!(cells.contains("requested cells; actual by image.") && cells.contains("Caution: the validation images come from the same samples"), "{cells}");
        assert!(app.run_tool("train_image_classifier", &j(&format!(r#"{{"name":"x","method":"deep","classes":{classes},"validation":"donors"}}"#))).text.contains("auto, samples or cells"));
        // the classical route cannot hold out samples in its out-of-bag score, so it says so
        let c = app.run_tool("train_image_classifier", &j(&format!(r#"{{"name":"c","classes":{classes}}}"#)));
        assert!(!c.is_error && c.text.contains("Caution: the trees that judge an event were trained on other cells of the same samples"), "{}", c.text);
        assert!(!c.text.contains("CenterX features") && c.text.contains("CenterX and CenterY, is not used"), "{}", c.text);
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn an_agent_opens_class_folders_trains_a_deep_classifier_classifies_and_saves_it() {
        let d = class_folders("e2e", 60);
        let mut app = App::new();
        app.ai.headless = true;
        let r = app.run_tool("open_images", &Json::obj().with("path", Json::Str(d.display().to_string())));
        assert!(!r.is_error, "{}", r.text);
        assert!(r.text.contains("120 events") && r.text.contains("bar 60, disc 60"), "{}", r.text);
        // images alone have no fluorescence: nothing to compensate
        let ov = app.run_tool("get_overview", &Json::obj());
        assert!(!ov.text.contains("NOT COMPENSATED"), "{}", ov.text);
        let t = app.run_tool(
            "train_image_classifier",
            &j(r#"{"name":"shape","method":"deep","classes":[{"label":"disc","population":["disc"]},{"label":"bar","population":["bar"]}],"epochs":10,"image_size":20,"width":8,"blocks":1,"batch":16,"learning_rate":0.003,"seed":2,"device":"gpu"}"#),
        );
        assert!(!t.is_error, "{}", t.text);
        assert!(t.text.contains("requested gpu (not in this build: the CPU ran)") && t.text.contains("wait_for_job"), "{}", t.text);
        // only one training at a time
        assert!(app.run_tool("train_image_classifier", &j(r#"{"name":"again","method":"deep","classes":[{"label":"a","population":["disc"]},{"label":"b","population":["bar"]}]}"#)).text.contains("still training"));
        let mut done = String::new();
        for _ in 0..40 {
            let w = app.run_tool("wait_for_job", &j(r#"{"max_seconds":50}"#));
            if !w.text.starts_with("running") {
                done = w.text;
                break;
            }
        }
        assert!(done.contains("Validation confusion matrix") && done.contains("balanced accuracy") && done.contains("<- kept"), "{done}");
        // one sample: validation can only be by image, and that is no cause for caution
        assert!(done.contains("Validation split: requested auto; actual by image.") && !done.contains("Caution"), "{done}");
        assert!(app.session.images.deep_models.contains_key("shape"));
        let c = app.run_tool("classify_images", &j(r#"{"model":"shape"}"#));
        assert!(!c.is_error, "{}", c.text);
        // the populations hold most of their own class
        fn rows(app: &mut App, p: &[&str]) -> std::collections::HashSet<usize> {
            let n = app.session.tree(0).find(p).unwrap();
            app.session.population_rows(0, n).unwrap().into_iter().collect()
        }
        let (dr, br, truth_disc) = (rows(&mut app, &["shape: disc"]), rows(&mut app, &["shape: bar"]), rows(&mut app, &["disc"]));
        let right = dr.intersection(&truth_disc).count() + br.difference(&truth_disc).count();
        assert!(right >= 108, "{right} of 120 right: disc {} bar {}", dr.len(), br.len());
        // look-alikes by the learned embedding
        let s = app.run_tool("find_similar_images", &j(r#"{"event":0,"model":"shape","k":10}"#));
        assert!(!s.is_error && s.text.contains("embedding"), "{}", s.text);
        // file round trip
        let f = d.join("shape.sfdeep");
        let sv = app.run_tool("save_image_classifier", &Json::obj().with("model", Json::Str("shape".into())).with("path", Json::Str(f.display().to_string())));
        assert!(!sv.is_error, "{}", sv.text);
        assert!(app.run_tool("save_image_classifier", &Json::obj().with("model", Json::Str("shape".into())).with("path", Json::Str(f.display().to_string()))).text.contains("overwrite"));
        let ld = app.run_tool("load_image_classifier", &Json::obj().with("path", Json::Str(f.display().to_string())).with("name", Json::Str("again".into())));
        assert!(!ld.is_error && ld.text.contains("disc, bar"), "{}", ld.text);
        let a = app.session.images.deep_models["shape"].model.weights.clone();
        assert_eq!(app.session.images.deep_models["again"].model.weights, a);
        let _ = std::fs::remove_dir_all(&d);
    }
}
