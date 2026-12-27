//! Imaging flow cytometry for AI agents (plan I1, I2, I3, I7 classical, I8): link per-event images to a sample, look
//! at one event's image or a page of the Image Wall, turn the images into `Img-` feature channels, train a classical
//! image classifier (shape, Haralick texture and Zernike features into the random forest, after Blasi et al. 2016 and
//! Hennig et al. 2017), classify a population with it, find the events whose images look like a picked one, and keep
//! image sets. The images are never changed: display settings change pictures only.

use super::assistant_tools::path_arg;
use super::App;
use crate::assist::ToolOutput;
use crate::imaging::{self, ImageModel, Key, WallMode, WallSort, WallSpec, IMG_PREFIX};
use sf_core::imgfeat::{self, FeatureSpec, MaskRule};
use sf_core::json::Json;
use sf_gating::{GateTree, NodeId};

type R<T> = Result<T, String>;

/// Events whose image features `classify_images` computes at once (each chunk on all cores).
const CLASSIFY_CHUNK: usize = 8192;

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

/// `#rrggbb` to RGB.
fn colour(t: &str) -> Option<[u8; 3]> {
    let h = t.trim().trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([p(0)?, p(2)?, p(4)?])
}

fn png_out(text: String, w: usize, h: usize, rgba: &[u8]) -> R<ToolOutput> {
    Ok(ToolOutput { text, png: Some(imaging::png_bytes(w, h, rgba)?), is_error: false, data: None })
}

fn fmt(v: f64) -> String {
    if !v.is_finite() {
        "-".into()
    } else if v.abs() >= 1000.0 {
        format!("{v:.0}")
    } else if v.abs() >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.3}")
    }
}

impl App {
    pub(super) fn run_imaging_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "link_images" => self.im_link(input).map(ToolOutput::ok),
            "get_event_image" => self.im_event(input),
            "image_wall" => self.im_wall(input),
            "compute_image_features" => self.im_features(input).map(ToolOutput::ok),
            "train_image_classifier" => self.im_train(input).map(ToolOutput::ok),
            "classify_images" => self.im_classify(input).map(ToolOutput::ok),
            "find_similar_images" => self.im_similar(input),
            "image_set" => self.im_set(input),
            _ => return None,
        };
        Some(r.unwrap_or_else(ToolOutput::err))
    }

    fn im_link_of(&self, si: usize) -> R<&imaging::ImageLink> {
        let s = self.session.sample(si);
        self.session.images.link(&s.name).ok_or_else(|| format!("No image data: no images are linked to sample {si} ({}). Use link_images first.", s.name))
    }

    fn im_node(&self, si: usize, input: &Json) -> R<NodeId> {
        self.node_at(si, &path_arg(input, "population")?)
    }

    /// The rows of a population that have an image.
    fn im_rows(&mut self, si: usize, node: NodeId) -> R<Vec<usize>> {
        let rows = self.session.population_rows(si, node)?;
        let s = self.session.sample(si);
        let link = self.im_link_of(si)?;
        Ok(rows.into_iter().filter(|&r| link.has_image(s, r)).collect())
    }

    /// What to compute, from `mask`, `texture` and `dark_channels`.
    fn im_spec(&self, si: usize, input: &Json, texture: bool) -> R<FeatureSpec> {
        let link = self.im_link_of(si)?;
        let rule = match input.get("mask") {
            None | Some(Json::Null) => MaskRule::Otsu,
            Some(Json::Num(t)) if t.is_finite() => MaskRule::Fixed(*t),
            Some(Json::Str(s)) if s.trim().eq_ignore_ascii_case("otsu") => MaskRule::Otsu,
            Some(Json::Str(s)) => MaskRule::Fixed(s.trim().parse().map_err(|_| format!("'mask' is \"otsu\" or a number (a fixed pixel level), not {s:?}"))?),
            _ => return Err("'mask' is \"otsu\" or a number (a fixed pixel level)".into()),
        };
        let mut dark = vec![false; link.channel_names.len()];
        for d in strings(input, "dark_channels") {
            let k = link.channel_names.iter().position(|c| c.eq_ignore_ascii_case(&d)).ok_or_else(|| format!("no image channel {d}; the image channels are {}", link.channel_names.join(", ")))?;
            dark[k] = true;
        }
        Ok(FeatureSpec { rule, texture: flag(input, "texture", texture), levels: 8, dark })
    }

    // ---- I1 --------------------------------------------------------------------------------------------------

    pub(super) fn im_link(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = text(input, "path").ok_or("'path' is required: the folder holding the images (BD S8: the folder with 00000000, 00010000, ...), or an Amnis .cif file")?;
        let key = match text(input, "match").map(str::to_ascii_lowercase).as_deref() {
            None | Some("auto") => num(input, "first").map(|f| Key::EventIndex { first: f as i64 }),
            Some("index") | Some("position") => Some(Key::EventIndex { first: num(input, "first").unwrap_or(0.0) as i64 }),
            Some("parameter") => Some(Key::Parameter(text(input, "parameter").ok_or("'parameter' names the image-ID parameter when match is \"parameter\"")?.to_string())),
            Some(o) => return Err(format!("'match' is auto, index or parameter, not {o}")),
        };
        let names = strings(input, "channel_names");
        let link = imaging::link_images(std::path::Path::new(path), self.session.sample(si), key, &names)?;
        let s = self.session.sample(si);
        let mut out = imaging::link_report(&link, s);
        let with: Vec<u32> = (0..s.n_events).filter(|&r| link.has_image(s, r)).map(|r| r as u32).collect();
        let name = s.name.clone();
        self.session.images.forget(&name);
        self.session.images.links.insert(name.clone(), link);
        if flag(input, "has_image_gate", false) {
            self.session.add_index_populations(si, GateTree::ROOT, vec![("Has image".into(), with.clone())])?;
            out.push_str(&format!("\nMade the population \"Has image\" ({} events) under All Events.", with.len()));
        }
        if with.is_empty() {
            out.push_str("\nNo event found its image: check 'match' (index or parameter) and 'first'.");
        }
        out.push_str("\nNext: get_event_image to look at one event, image_wall for a page of images, compute_image_features for Img- parameters.");
        self.status = format!("Images linked to {name}: {} of {} events have one.", with.len(), self.session.sample(si).n_events);
        Ok(out)
    }

    fn im_event(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let row = num(input, "event").filter(|v| *v >= 0.0 && v.fract() == 0.0).ok_or("'event' is required: the event number (0-based position in the file)")? as usize;
        let n = self.session.sample(si).n_events;
        if row >= n {
            return Err(format!("sample {si} has events 0 to {}", n - 1));
        }
        let names = self.im_link_of(si)?.channel_names.clone();
        let img = self.session.event_image(si, row)?;
        let tile = num(input, "size").map_or(128, |v| v.clamp(32.0, 512.0) as usize);
        let disp = imaging::ChannelDisplay::defaults(img.planes.len());
        let ranges = imaging::auto_ranges(&[&img], img.planes.len());
        let (w, h, rgba) = imaging::event_strip(&img, &disp, &ranges, tile);
        let mut t = format!("Event {row} of {} ({} x {} pixels). Left to right: all channels overlaid, then {} alone.\n", self.session.sample(si).name, img.planes[0].w, img.planes[0].h, names.join(", "));
        for (k, p) in img.planes.iter().enumerate() {
            let (m, lvl) = imgfeat::mask(p, MaskRule::Otsu)?;
            let bg = imgfeat::background(p, &m);
            let sh = imgfeat::shape(p, &m, bg);
            let (lo, hi) = p.px.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), &v| (a.min(v), b.max(v)));
            let nm = names.get(k).cloned().unwrap_or_default();
            if sh.area > 0.0 {
                t.push_str(&format!("  {nm}: pixels {} to {}; Otsu mask {} px (above {}), background {}, intensity {}\n", fmt(lo as f64), fmt(hi as f64), sh.area, fmt(lvl), fmt(bg), fmt(sh.total)));
            } else {
                t.push_str(&format!(
                    "  {nm}: pixels {} to {}; no object: no contrast above the noise (Otsu's two sides only {:.1} noise SDs apart, under {}; noise SD {}), so no mask and no features\n",
                    fmt(lo as f64),
                    fmt(hi as f64),
                    imgfeat::separation(p, lvl),
                    imgfeat::MIN_SEPARATION,
                    fmt(imgfeat::noise_sd(p))
                ));
            }
        }
        png_out(t.trim_end().to_string(), w, h, &rgba)
    }

    // ---- I2 --------------------------------------------------------------------------------------------------

    /// The rows of a population in the wall's order (only those with an image when asked).
    pub(super) fn wall_rows(&mut self, sample: usize, node: NodeId, spec: &WallSpec) -> R<Vec<usize>> {
        let mut rows = self.session.population_rows(sample, node)?;
        let s = self.session.sample(sample);
        let link = self.im_link_of(sample)?;
        if spec.only_with_images {
            rows.retain(|&r| link.has_image(s, r));
        }
        imaging::sort_rows(&mut rows, &spec.sort, s);
        Ok(rows)
    }

    /// A page of a population's wall as a picture with event numbers: `(w, h, rgba, events on the page)`. The
    /// display range of each channel is taken over the page's images.
    #[allow(clippy::type_complexity)]
    pub(super) fn wall_picture(&mut self, sample: usize, rows: &[usize], spec: &WallSpec) -> (usize, usize, Vec<u8>, Vec<usize>) {
        let start = spec.page * spec.per_page();
        let cells: Vec<(usize, Option<std::sync::Arc<imaging::EventImage>>)> = rows.iter().skip(start).take(spec.per_page()).map(|&r| (r, self.session.event_image(sample, r).ok())).collect();
        let imgs: Vec<&imaging::EventImage> = cells.iter().filter_map(|c| c.1.as_deref()).collect();
        let ranges = imaging::auto_ranges(&imgs, spec.disp.len());
        let shown: Vec<usize> = cells.iter().map(|c| c.0).collect();
        let (w, h, rgba) = imaging::render_page(&cells, spec.cols, spec.tile, spec.mode, &spec.disp, &ranges, true);
        (w, h, rgba, shown)
    }

    pub(super) fn im_wall(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let node = self.im_node(si, input)?;
        let names = self.im_link_of(si)?.channel_names.clone();
        let sname = self.session.sample(si).name.clone();
        // the settings of the last call carry over (order, display); a new population starts on page 1
        let mut spec = self.session.images.walls.get(&sname).cloned().filter(|s| s.disp.len() == names.len()).unwrap_or_else(|| WallSpec::new(names.len()));
        if let Some(v) = num(input, "rows") {
            spec.rows = (v as usize).clamp(1, 20);
        }
        if let Some(v) = num(input, "cols") {
            spec.cols = (v as usize).clamp(1, 20);
        }
        if let Some(v) = num(input, "tile") {
            spec.tile = (v as usize).clamp(24, 400);
        }
        if let Some(m) = text(input, "mode") {
            spec.mode = match m.to_ascii_lowercase().as_str() {
                "composite" | "overlay" => WallMode::Composite,
                "channels" => WallMode::Channels,
                o => return Err(format!("'mode' is composite or channels, not {o}")),
            };
        }
        if let Some(b) = input.get("only_with_images").and_then(Json::as_bool) {
            spec.only_with_images = b;
        }
        if let Some(s) = text(input, "sort_by") {
            spec.sort = match s.to_ascii_lowercase().as_str() {
                "file" | "none" => WallSort::File,
                "random" => WallSort::Random { seed: num(input, "seed").unwrap_or(1.0) as u64 },
                _ => WallSort::Param { channel: self.channel_arg(si, s)?, descending: flag(input, "descending", true) },
            };
        }
        for c in input.get("channels").and_then(Json::as_arr).unwrap_or(&[]) {
            let nm = c.get("name").and_then(Json::as_str).ok_or("each of 'channels' needs a 'name'")?;
            let k = names.iter().position(|x| x.eq_ignore_ascii_case(nm)).ok_or_else(|| format!("no image channel {nm}; the image channels are {}", names.join(", ")))?;
            let d = &mut spec.disp[k];
            if let Some(b) = c.get("show").and_then(Json::as_bool) {
                d.show = b;
            }
            if let Some(col) = c.get("colour").or_else(|| c.get("color")).and_then(Json::as_str) {
                d.colour = colour(col).ok_or_else(|| format!("colour {col:?} is not #rrggbb"))?;
            }
            if let Some(v) = c.get("exposure").and_then(Json::as_f64) {
                d.exposure = (v as f32).clamp(0.05, 20.0);
            }
            if let Some(v) = c.get("gamma").and_then(Json::as_f64) {
                d.gamma = (v as f32).clamp(0.1, 10.0);
            }
            if let Some(b) = c.get("smooth").and_then(Json::as_bool) {
                d.smooth = b;
            }
        }
        spec.page = num(input, "page").map_or(0, |p| (p as usize).saturating_sub(1));
        let rows_all = self.wall_rows(si, node, &spec)?;
        let total = rows_all.len();
        let pages = total.div_ceil(spec.per_page()).max(1);
        spec.page = spec.page.min(pages - 1);
        self.session.images.walls.insert(sname, spec.clone());
        let (w, h, rgba, shown) = self.wall_picture(si, &rows_all, &spec);
        let mut t = format!(
            "Image Wall of sample {si} {}: page {} of {pages}, {total} events. {}\nEvents on this page, in order: {}",
            self.session.tree(si).path(node).map(|p| if p.is_empty() { "All Events".to_string() } else { p.join(" > ") }).unwrap_or_default(),
            spec.page + 1,
            spec.describe(&names),
            shown.iter().map(|r| r.to_string()).collect::<Vec<_>>().join(", ")
        );
        if let Some(p) = text(input, "path") {
            std::fs::write(p, imaging::png_bytes(w, h, &rgba)?).map_err(|e| format!("{p}: {e}"))?;
            t.push_str(&format!("\nSaved as {p} with these display settings and the event numbers."));
        }
        png_out(t, w, h, &rgba)
    }

    // ---- I3 --------------------------------------------------------------------------------------------------

    pub(super) fn im_features(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let n = self.session.samples().len();
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().map(|v| v.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n).map(|x| x as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?,
            _ => (0..n).filter(|&i| self.session.images.link(&self.session.sample(i).name).is_some()).collect(),
        };
        if samples.is_empty() {
            return Err("No image data: no sample has images linked (link_images first)".into());
        }
        let path = path_arg(input, "population")?;
        let started = std::time::Instant::now();
        let mut out = String::new();
        let mut info = None;
        for &si in &samples {
            let node = self.node_at(si, &path)?;
            let spec = self.im_spec(si, input, false)?;
            let rows = self.im_rows(si, node)?;
            let link = self.im_link_of(si)?.clone();
            let s = self.session.sample(si);
            let names = imgfeat::feature_names(&link.channel_names, &spec);
            let (feats, bad, first) = imaging::features_for(&link, s, &rows, &spec);
            let ne = s.n_events;
            let mut cols = vec![vec![f32::NAN; ne]; names.len()];
            for (&r, f) in rows.iter().zip(&feats) {
                for (c, v) in f.iter().enumerate() {
                    cols[c][r] = *v as f32;
                }
            }
            let sname = s.name.clone();
            let full: Vec<String> = names.iter().map(|f| format!("{IMG_PREFIX}{f}")).collect();
            self.session.set_image_features(si, full.clone(), cols.clone())?;
            out.push_str(&format!("Sample {si} {sname}: {} feature channels on {} events with an image{}.\n", full.len(), rows.len(), if bad > 0 { format!("; {bad} image(s) could not be read (first: {})", first.unwrap_or_default()) } else { String::new() }));
            let objs: Vec<Vec<bool>> = feats.iter().map(|f| imgfeat::objects(f, link.channel_names.len(), &spec)).collect();
            out.push_str(&format!(
                "  Events with an object per channel (a mask; frames with no contrast above the noise have none, and their features are empty): {}; no object in any channel: {}.\n",
                link.channel_names.iter().enumerate().map(|(c, nm)| format!("{nm} {}", objs.iter().filter(|o| o[c]).count())).collect::<Vec<_>>().join(", "),
                objs.iter().filter(|o| !o.iter().any(|&x| x)).count()
            ));
            if out.lines().count() < 3 {
                for (k, nm) in full.iter().enumerate().take(40) {
                    let v: Vec<f64> = cols[k].iter().filter(|x| x.is_finite()).map(|&x| x as f64).collect();
                    if v.is_empty() {
                        out.push_str(&format!("  {nm}: no defined value (no pixel above the mask level)\n"));
                    } else {
                        out.push_str(&format!("  {nm}: median {}, 5th-95th percentile {} to {} ({} events)\n", fmt(sf_core::stats::median(&v)), fmt(sf_core::stats::percentile(&v, 5.0)), fmt(sf_core::stats::percentile(&v, 95.0)), v.len()));
                    }
                }
                if full.len() > 40 {
                    out.push_str(&format!("  ... and {} more\n", full.len() - 40));
                }
            }
            info = Some(format!("Image features (StreamFLOW imgfeat): mask by {}{}; background = median outside the mask; shape from image moments (Hu 1962){}; between-channel Pearson correlation inside the union of the masks and delta centre of mass.", spec.rule.label(), if spec.dark.iter().any(|&d| d) { ", dark channels inverted" } else { "" }, if spec.texture { ", Haralick GLCM texture (8 grey levels, distance 1, 4 directions; Haralick 1973) and Zernike moment magnitudes up to order 4 (Teague 1980)" } else { "" }));
        }
        self.session.images.features_info = info.clone();
        out.push_str(&format!(
            "Took {:.1} s. Events without an image have no value (empty, in no gate). Use the Img- channels like any parameter (view_plot, create_gate, population_stats, image_wall sort_by). Definitions: {}",
            started.elapsed().as_secs_f64(),
            info.unwrap_or_default()
        ));
        self.status = format!("Image features computed on {} sample(s).", samples.len());
        Ok(out)
    }

    // ---- I7 (classical) --------------------------------------------------------------------------------------

    /// Features of up to `max` seeded-random rows (with images) of a population: `(rows, features, left out)`. An
    /// image that could not be read, or with no object in any channel (every mask empty), is left out and counted.
    #[allow(clippy::type_complexity)]
    fn im_class_rows(&mut self, si: usize, node: NodeId, max: usize, seed: u64, spec: &FeatureSpec) -> R<(Vec<usize>, Vec<Vec<f64>>, usize)> {
        let mut rows = self.im_rows(si, node)?;
        if rows.len() > max {
            let pick = sf_core::rng::Rng::new(seed).choose_sorted(rows.len(), max);
            rows = pick.into_iter().map(|k| rows[k]).collect();
        }
        let link = self.im_link_of(si)?.clone();
        let nch = link.channel_names.len();
        let (f, _, first) = imaging::features_for(&link, self.session.sample(si), &rows, spec);
        let keep: Vec<usize> = (0..rows.len()).filter(|&k| imgfeat::objects(&f[k], nch, spec).iter().any(|&o| o)).collect();
        if keep.is_empty() && !rows.is_empty() {
            return Err(format!("no image of sample {si}'s population has an object to measure{}", first.map(|e| format!(" ({e})")).unwrap_or_default()));
        }
        let left = rows.len() - keep.len();
        Ok((keep.iter().map(|&k| rows[k]).collect(), keep.iter().map(|&k| f[k].clone()).collect(), left))
    }

    fn im_train(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        match text(input, "method").map(str::to_ascii_lowercase).as_deref() {
            None | Some("classical") | Some("forest") => {}
            Some("deep") | Some("cnn") | Some("resnet") => return self.im_train_deep(input),
            Some(o) => return Err(format!("'method' is classical or deep, not {o}")),
        }
        let name = text(input, "name").ok_or("'name' is required: the classifier's name (used by classify_images)")?.to_string();
        let classes = input.get("classes").and_then(Json::as_arr).filter(|a| a.len() >= 2).ok_or("'classes' is required: at least two {\"label\", \"sample\", \"population\"} entries (the same label may appear for several samples)")?;
        let trees = num(input, "trees").map_or(200, |v| v.clamp(10.0, 2000.0) as usize);
        let seed = num(input, "seed").map_or(1, |v| v as u64);
        let max = num(input, "max_per_class").map_or(1000, |v| v.clamp(10.0, 100_000.0) as usize);
        let balance = flag(input, "balance", true);
        let mut labels: Vec<String> = Vec::new();
        let mut channels: Option<Vec<String>> = None;
        let mut spec0: Option<FeatureSpec> = None;
        let mut x: Vec<Vec<f64>> = Vec::new();
        let mut y: Vec<usize> = Vec::new();
        let mut left_out = 0usize;
        let mut label_samples: Vec<(String, usize)> = Vec::new();
        for (k, c) in classes.iter().enumerate() {
            let label = c.get("label").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("each class needs a 'label'")?.to_string();
            let si = self.sample_arg(c)?;
            let node = self.im_node(si, c)?;
            let ch = self.im_link_of(si)?.channel_names.clone();
            match &channels {
                None => channels = Some(ch.clone()),
                Some(prev) if *prev != ch => return Err(format!("sample {si}'s image channels ({}) differ from the first class's ({}): one classifier reads one set of channels", ch.join(", "), prev.join(", "))),
                _ => {}
            }
            let spec = self.im_spec(si, input, true)?;
            spec0.get_or_insert(spec.clone());
            if !label_samples.contains(&(label.clone(), si)) {
                label_samples.push((label.clone(), si));
            }
            let (_, f, left) = self.im_class_rows(si, node, max, seed.wrapping_add(k as u64), &spec)?;
            left_out += left;
            let li = labels.iter().position(|l| *l == label).unwrap_or_else(|| {
                labels.push(label.clone());
                labels.len() - 1
            });
            y.extend(std::iter::repeat(li).take(f.len()));
            x.extend(f);
        }
        if labels.len() < 2 {
            return Err("two different labels are needed".into());
        }
        let counts: Vec<usize> = (0..labels.len()).map(|l| y.iter().filter(|&&v| v == l).count()).collect();
        if let Some(l) = counts.iter().position(|&c| c < 5) {
            return Err(format!("class {} has only {} events with a measurable image; at least 5 are needed", labels[l], counts[l]));
        }
        let (x, y) = if balance {
            // every class down to the smallest one (seeded), so the forest is not won by the larger class
            let m = *counts.iter().min().unwrap();
            let mut rng = sf_core::rng::Rng::new(seed ^ 0x5EED);
            let mut keep = Vec::new();
            for l in 0..labels.len() {
                let idx: Vec<usize> = (0..y.len()).filter(|&i| y[i] == l).collect();
                keep.extend(rng.choose_sorted(idx.len(), m).into_iter().map(|k| idx[k]));
            }
            keep.sort_unstable();
            (keep.iter().map(|&i| x[i].clone()).collect::<Vec<_>>(), keep.iter().map(|&i| y[i]).collect::<Vec<_>>())
        } else {
            (x, y)
        };
        let channels = channels.unwrap();
        let spec = spec0.unwrap();
        // the channels the training events (nearly) always had an object in
        let with_obj: Vec<usize> = (0..channels.len()).map(|c| x.iter().filter(|f| imgfeat::objects(f, channels.len(), &spec)[c]).count()).collect();
        let required: Vec<bool> = with_obj.iter().map(|&k| k as f64 >= 0.95 * x.len() as f64).collect();
        let fnames = imgfeat::feature_names(&channels, &spec);
        let (n, p) = (y.len(), fnames.len());
        let flat: Vec<f64> = x.into_iter().flatten().collect();
        let (mut z, means, mut sds) = imgfeat::standardize(&flat, n, p);
        // position in the frame is not a property of the cell: a constant 0 here and in classify_images (sd = inf)
        let position: Vec<usize> = (0..p).filter(|&c| imgfeat::is_position_feature(&fnames[c])).collect();
        for &c in &position {
            sds[c] = f64::INFINITY;
            for r in 0..n {
                z[r * p + c] = 0.0;
            }
        }
        let forest = sf_core::classify::Forest::fit(&z, n, p, &y, labels.len(), trees, seed);
        let oob = forest.oob_predictions(&z, n);
        let mut conf = vec![vec![0usize; labels.len()]; labels.len()];
        for (t, pr) in y.iter().zip(&oob) {
            if let Some(pr) = pr {
                conf[*t][*pr] += 1;
            }
        }
        let acc = forest.oob_accuracy(&z, &y);
        let imp = forest.oob_permutation_importance(&z, &y, seed.wrapping_add(0x1A9));
        let mut order: Vec<usize> = (0..p).collect();
        order.sort_by(|&a, &b| imp[b].total_cmp(&imp[a]));
        let mut t = format!(
            "Classifier \"{name}\": classical route (per-event image features, then a random forest of {trees} trees, seed {seed}): {} features per event from the channels {} (mask by {}{}; where the object sits in the frame, CenterX and CenterY, is not used).\nTraining events per class{}: {}.\n",
            p - position.len(),
            channels.join(", "),
            spec.rule.label(),
            if spec.texture { ", with Haralick texture and Zernike moments" } else { "" },
            if balance { " (balanced to the smallest class, seeded)" } else { "" },
            labels.iter().enumerate().map(|(l, nm)| format!("{nm} {}", y.iter().filter(|&&v| v == l).count())).collect::<Vec<_>>().join(", ")
        );
        let multi_sample = labels.iter().any(|l| label_samples.iter().filter(|(m, _)| m == l).count() >= 2);
        match acc {
            Some((a, k)) => {
                t.push_str(&format!("Out-of-bag accuracy {:.1}% over {k} events (each event judged only by trees that never saw it).\n", 100.0 * a));
                if multi_sample {
                    t.push_str("Caution: the trees that judge an event were trained on other cells of the same samples. Cells of one sample (donor, tube, run) resemble each other, so expect lower accuracy on new samples: leave a whole sample out of training and check it with classify_images (or train the deep route, whose validation holds out whole samples).\n");
                }
            }
            None => t.push_str("Out-of-bag accuracy: not available (every tree saw every event).\n"),
        }
        t.push_str("Out-of-bag confusion matrix (rows = true class, columns = predicted):\n");
        t.push_str(&format!("  {:<16}{}\n", "", labels.iter().map(|l| format!("{l:>12}")).collect::<String>()));
        for (l, row) in conf.iter().enumerate() {
            t.push_str(&format!("  {:<16}{}\n", labels[l], row.iter().map(|c| format!("{c:>12}")).collect::<String>()));
        }
        t.push_str("Most useful features (mean drop in each tree's out-of-bag accuracy when the feature is shuffled; Breiman 2001):\n");
        for &k in order.iter().take(8) {
            t.push_str(&format!("  {}: {:.3}\n", fnames[k], imp[k]));
        }
        if left_out > 0 {
            t.push_str(&format!("Left out of training: {left_out} event(s) whose image could not be read or has no object in any channel (every mask empty).\n"));
        }
        let req: Vec<&str> = channels.iter().zip(&required).filter(|&(_, &r)| r).map(|(c, _)| c.as_str()).collect();
        t.push_str(&format!(
            "Objects per channel in the training events: {}. classify_images leaves unassigned any event without an object in {}.\n",
            channels.iter().zip(&with_obj).map(|(c, k)| format!("{c} {k} of {n}")).collect::<Vec<_>>().join(", "),
            if req.is_empty() { "any channel".to_string() } else { req.join(" and ") }
        ));
        t.push_str("The classifier is kept for this session only (not saved with the workspace). Use classify_images to apply it.");
        self.session.images.models.insert(name.clone(), ImageModel { classes: labels, channels, spec, feature_names: fnames, forest, means, sds, required, summary: t.clone() });
        self.status = format!("Image classifier {name} trained.");
        Ok(t)
    }

    fn im_classify(&mut self, input: &Json) -> R<String> {
        let mname = text(input, "model").ok_or("'model' is required: a classifier made with train_image_classifier")?.to_string();
        if let Some(note) = self.deep_poll() {
            self.ai.job_note = Some(note);
        }
        if self.session.images.deep_models.contains_key(&mname) {
            return self.im_classify_deep(&mname, input);
        }
        if self.session.images.deep_job.as_ref().is_some_and(|j| j.name == mname) {
            return Err(format!("{mname} is still training: wait_for_job first"));
        }
        let model = self.session.images.models.get(&mname).cloned().ok_or_else(|| {
            format!("no image classifier {mname}; trained: {}", self.session.images.models.keys().chain(self.session.images.deep_models.keys()).cloned().collect::<Vec<_>>().join(", "))
        })?;
        let si = self.sample_arg(input)?;
        let node = self.im_node(si, input)?;
        if self.im_link_of(si)?.channel_names != model.channels {
            return Err(format!("sample {si}'s image channels ({}) are not the classifier's ({})", self.im_link_of(si)?.channel_names.join(", "), model.channels.join(", ")));
        }
        let min_p = num(input, "min_probability").unwrap_or(0.0).clamp(0.0, 1.0);
        let all = self.session.population_rows(si, node)?;
        let rows = self.im_rows(si, node)?;
        let link = self.im_link_of(si)?;
        let nch = link.channel_names.len();
        let k = model.classes.len();
        let mut groups: Vec<Vec<u32>> = vec![Vec::new(); k + 1];
        let mut prob_sum = vec![0.0; k];
        // why an event is left unassigned: no image, image unreadable, no object where the classifier needs one,
        // below min_probability
        let mut why = [0usize; 4];
        let with: std::collections::HashSet<usize> = rows.iter().copied().collect();
        for &r in all.iter().filter(|r| !with.contains(r)) {
            groups[k].push(r as u32);
            why[0] += 1;
        }
        let needed = |obj: &[bool]| if model.required.iter().any(|&q| q) { model.required.iter().zip(obj).all(|(q, o)| !q || *o) } else { obj.iter().any(|&o| o) };
        // in chunks, so the features held at once do not grow with the population (about 1.4 KB an event)
        for part in rows.chunks(CLASSIFY_CHUNK) {
            let (feats, _, _) = imaging::features_for(link, self.session.sample(si), part, &model.spec);
            for (&r, f) in part.iter().zip(&feats) {
                if !f.iter().any(|v| v.is_finite()) {
                    groups[k].push(r as u32);
                    why[1] += 1;
                    continue;
                }
                if !needed(&imgfeat::objects(f, nch, &model.spec)) {
                    groups[k].push(r as u32);
                    why[2] += 1;
                    continue;
                }
                let z: Vec<f64> = f.iter().enumerate().map(|(c, v)| if v.is_finite() { (v - model.means[c]) / model.sds[c] } else { 0.0 }).collect();
                let pr = model.forest.proba(&z);
                let best = (0..k).max_by(|&a, &b| pr[a].total_cmp(&pr[b]).then(b.cmp(&a))).unwrap_or(0);
                if pr[best] >= min_p {
                    groups[best].push(r as u32);
                    prob_sum[best] += pr[best];
                } else {
                    groups[k].push(r as u32);
                    why[3] += 1;
                }
            }
        }
        groups[k].sort_unstable();
        let mut named: Vec<(String, Vec<u32>)> = model.classes.iter().enumerate().map(|(c, l)| (format!("{mname}: {l}"), groups[c].clone())).collect();
        if !groups[k].is_empty() {
            named.push((format!("{mname}: unassigned"), groups[k].clone()));
        }
        let classified: usize = groups[..k].iter().map(Vec::len).sum();
        self.session.add_index_populations(si, node, named.clone())?;
        let mut t = format!("Classified {classified} of the population's {} events in sample {si} with \"{mname}\"{}; populations made under the population (one undo step):\n", all.len(), if min_p > 0.0 { format!(" (a class only when its probability is at least {min_p})") } else { String::new() });
        for (c, (nm, g)) in named.iter().enumerate() {
            t.push_str(&format!("  {nm}: {} events ({:.1}%){}\n", g.len(), 100.0 * g.len() as f64 / all.len().max(1) as f64, if c < k && !g.is_empty() { format!(", mean probability {:.2}", prob_sum[c] / g.len() as f64) } else { String::new() }));
        }
        if !groups[k].is_empty() {
            let req: Vec<&str> = model.channels.iter().zip(&model.required).filter(|&(_, &q)| q).map(|(c, _)| c.as_str()).collect();
            let parts: Vec<String> = [
                (why[0], "no image".to_string()),
                (why[1], "image could not be read".to_string()),
                (why[2], format!("no object (empty mask) in {}", if req.is_empty() { "any channel".to_string() } else { req.join(" or ") })),
                (why[3], format!("no class reached probability {min_p}")),
            ]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, w)| format!("{n} {w}"))
            .collect();
            t.push_str(&format!("Unassigned, never forced into a class: {}.\n", parts.join("; ")));
        }
        t.push_str("Check some of each class with image_wall before trusting the counts.");
        self.status = format!("{classified} events classified by {mname}.");
        Ok(t)
    }

    fn im_similar(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let row = num(input, "event").filter(|v| *v >= 0.0 && v.fract() == 0.0).ok_or("'event' is required: the event whose image to match")? as usize;
        let node = self.im_node(si, input)?;
        let k = num(input, "k").map_or(24, |v| v.clamp(1.0, 500.0) as usize);
        let max_pool = num(input, "max_pool").map_or(20_000, |v| v.clamp(100.0, 1_000_000.0) as usize);
        let seed = num(input, "seed").map_or(1, |v| v as u64);
        let s = self.session.sample(si);
        if !self.im_link_of(si)?.has_image(s, row) {
            return Err(format!("No image data: event {row} of sample {si} has no image"));
        }
        let img_cols: Vec<usize> = (0..s.channels.len()).filter(|&c| s.channels[c].starts_with(IMG_PREFIX)).collect();
        let chans = self.im_link_of(si)?.channel_names.clone();
        let mut pool = self.im_rows(si, node)?;
        let (how, mut feats): (String, Vec<Vec<f64>>);
        // which image channels have an object (a non-empty mask), per pool event
        let objs: Vec<Vec<bool>>;
        let mut capped = None;
        if let Some(mname) = text(input, "model").map(str::to_string) {
            // the deep classifier's embedding: what the network learned to tell the classes apart by
            if pool.len() > max_pool {
                let pick = sf_core::rng::Rng::new(seed).choose_sorted(pool.len(), max_pool);
                capped = Some(pool.len());
                pool = pick.into_iter().map(|q| pool[q]).collect();
            }
            if !pool.contains(&row) {
                pool.push(row);
            }
            let (kept, e) = self.deep_embeddings(&mname, si, &pool)?;
            pool = kept;
            if !pool.contains(&row) {
                return Err(format!("event {row}'s image could not be read"));
            }
            objs = pool.iter().map(|_| vec![true; chans.len()]).collect();
            feats = e;
            how = format!("the deep classifier {mname}'s embedding ({} values per image)", feats.first().map_or(0, Vec::len));
        } else if !img_cols.is_empty() && !flag(input, "recompute", false) {
            // the Img- channels already computed: every event of the population, fast
            let s = self.session.sample(si);
            let d = s.channels.len();
            if !pool.contains(&row) {
                pool.push(row);
            }
            feats = pool.iter().map(|&r| img_cols.iter().map(|&c| s.events[r * d + c] as f64).collect()).collect();
            let area: Vec<Option<usize>> = chans.iter().map(|ch| s.channel_index(&format!("{IMG_PREFIX}{ch}-Area"))).collect();
            objs = pool.iter().map(|&r| area.iter().map(|a| a.is_some_and(|c| s.events[r * d + c].is_finite() && s.events[r * d + c] > 0.0)).collect()).collect();
            how = format!("the {} Img- feature channels already computed", img_cols.len());
        } else {
            if pool.len() > max_pool {
                let pick = sf_core::rng::Rng::new(seed).choose_sorted(pool.len(), max_pool);
                capped = Some(pool.len());
                pool = pick.into_iter().map(|q| pool[q]).collect();
            }
            if !pool.contains(&row) {
                pool.push(row);
            }
            let spec = self.im_spec(si, input, true)?;
            let link = self.im_link_of(si)?.clone();
            let (f, _, _) = imaging::features_for(&link, self.session.sample(si), &pool, &spec);
            objs = f.iter().map(|x| imgfeat::objects(x, chans.len(), &spec)).collect();
            feats = f;
            how = format!("shape, texture and Zernike features computed now (mask by {})", spec.rule.label());
        }
        // only events whose objects are in the same channels as the picked one's: elsewhere their features are
        // undefined (NaN) and would be compared as if they sat at the average
        let qi0 = pool.iter().position(|&r| r == row).unwrap();
        let want = objs[qi0].clone();
        if !want.iter().any(|&o| o) {
            return Err(format!("event {row} of sample {si} has no object in any image channel (every mask empty: no contrast above the noise), so there is nothing to match"));
        }
        let keep: Vec<usize> = (0..pool.len()).filter(|&q| objs[q] == want).collect();
        let excluded = pool.len() - keep.len();
        pool = keep.iter().map(|&q| pool[q]).collect();
        feats = keep.iter().map(|&q| std::mem::take(&mut feats[q])).collect();
        let p = feats.first().map_or(0, |f| f.len());
        let n = pool.len();
        let flat: Vec<f64> = feats.iter().flatten().copied().collect();
        let (z, _, _) = imgfeat::standardize(&flat, n, p);
        let qi = pool.iter().position(|&r| r == row).unwrap();
        let near = imgfeat::nearest(&z, n, p, &z[qi * p..(qi + 1) * p], k, Some(qi));
        let mut t = format!(
            "The {} events most like event {row} (sample {si}) among {n} events of the population{}, by distance over {how} (each feature standardised):\n",
            near.len(),
            capped.map(|c| format!(" (a seeded random {n} of its {c} events with an image; raise max_pool or compute_image_features for all)")).unwrap_or_default()
        );
        t.push_str(&near.iter().map(|(q, d)| format!("{} ({d:.2})", pool[*q])).collect::<Vec<_>>().join(", "));
        if excluded > 0 {
            let has: Vec<&str> = chans.iter().zip(&want).filter(|&(_, &o)| o).map(|(c, _)| c.as_str()).collect();
            t.push_str(&format!("\nNot compared: {excluded} event(s) whose objects are not in the same channels as event {row}'s ({}): no object where it has one, or one where it has none (empty masks have no features).", has.join(", ")));
        }
        if let Some(pn) = text(input, "population_name") {
            let mut rows: Vec<u32> = std::iter::once(row as u32).chain(near.iter().map(|(q, _)| pool[*q] as u32)).collect();
            rows.sort_unstable();
            self.session.add_index_populations(si, node, vec![(pn.to_string(), rows.clone())])?;
            t.push_str(&format!("\nMade the population \"{pn}\" ({} events: the picked one and its neighbours) under the population.", rows.len()));
        }
        // the picture: the query first, then its neighbours
        let cells: Vec<(usize, Option<std::sync::Arc<imaging::EventImage>>)> = std::iter::once(row).chain(near.iter().map(|(q, _)| pool[*q])).map(|r| (r, self.session.event_image(si, r).ok())).collect();
        let nch = self.im_link_of(si)?.channel_names.len();
        let imgs: Vec<&imaging::EventImage> = cells.iter().filter_map(|c| c.1.as_deref()).collect();
        let ranges = imaging::auto_ranges(&imgs, nch);
        let (w, h, rgba) = imaging::render_page(&cells, 8, 80, WallMode::Composite, &imaging::ChannelDisplay::defaults(nch), &ranges, true);
        t.push_str("\nPicture: the picked event first, then the others nearest first.");
        png_out(t, w, h, &rgba)
    }

    // ---- I8 --------------------------------------------------------------------------------------------------

    fn im_set(&mut self, input: &Json) -> R<ToolOutput> {
        let name = text(input, "name").ok_or("'name' is required: the image set's name")?.to_string();
        let si = self.sample_arg(input)?;
        let sname = self.session.sample(si).name.clone();
        let n = self.session.sample(si).n_events;
        let events = |key: &str| -> R<Vec<usize>> {
            input.get(key).and_then(Json::as_arr).unwrap_or(&[]).iter().map(|v| v.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n && x.fract() == 0.0).map(|x| x as usize).ok_or(format!("'{key}': events of sample {si} are numbered 0 to {}", n.saturating_sub(1)))).collect()
        };
        let (add, remove) = (events("add")?, events("remove")?);
        let set = self.session.images.sets.entry(name.clone()).or_default();
        for r in add {
            if !set.contains(&(sname.clone(), r)) {
                set.push((sname.clone(), r));
            }
        }
        set.retain(|(s, r)| !(s == &sname && remove.contains(r)));
        let list = set.clone();
        if list.is_empty() {
            self.session.images.sets.remove(&name);
        }
        let mut t = format!("Image set \"{name}\": {} event(s): {}", list.len(), list.iter().map(|(s, r)| format!("{s} #{r}")).collect::<Vec<_>>().join(", "));
        if flag(input, "make_population", false) {
            let rows: Vec<u32> = list.iter().filter(|(s, _)| *s == sname).map(|(_, r)| *r as u32).collect();
            self.session.add_index_populations(si, GateTree::ROOT, vec![(format!("Set: {name}"), rows.clone())])?;
            t.push_str(&format!("\nMade the population \"Set: {name}\" ({} events of sample {si}) under All Events.", rows.len()));
        }
        if !flag(input, "show", false) || list.is_empty() {
            return Ok(ToolOutput::ok(t));
        }
        let mut cells = Vec::new();
        let mut nch = 0;
        for (s, r) in &list {
            let Some(i) = self.session.samples().iter().position(|x| &x.name == s) else { continue };
            let img = self.session.event_image(i, *r).ok();
            nch = nch.max(img.as_ref().map_or(0, |m| m.planes.len()));
            cells.push((*r, img));
        }
        let imgs: Vec<&imaging::EventImage> = cells.iter().filter_map(|c| c.1.as_deref()).collect();
        let ranges = imaging::auto_ranges(&imgs, nch);
        let (w, h, rgba) = imaging::render_page(&cells, 8, 80, WallMode::Composite, &imaging::ChannelDisplay::defaults(nch), &ranges, true);
        png_out(t, w, h, &rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imaging::fixture;
    use crate::sample::LoadedSample;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    fn column(app: &App, name: &str) -> Vec<f32> {
        let s = app.session.sample(0);
        let c = s.channel_index(name).unwrap_or_else(|| panic!("no channel {name}: {:?}", s.channels));
        s.events.chunks_exact(s.channels.len()).map(|r| r[c]).collect()
    }

    /// The synthetic S8-like run: 40 events, images in two 8-digit folders, event 7 without an image.
    fn app_with_images(tag: &str) -> (App, std::path::PathBuf) {
        let d = std::env::temp_dir().join(format!("sf-imgtool-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let fcs = fixture::make(&d, 40, 25, &[7]);
        let mut app = App::new();
        app.session.add_sample(LoadedSample::from_fcs(&fcs).unwrap());
        let input = Json::obj().with("path", Json::Str(d.join("images").display().to_string())).with("has_image_gate", Json::Bool(true));
        let r = app.run_tool("link_images", &input);
        assert!(!r.is_error, "{}", r.text);
        assert!(r.text.contains("39 of 40 events have an image") && r.text.contains("ImageID") && r.text.contains("BD S8"), "{}", r.text);
        assert_eq!(app.session.count(0, app.session.tree(0).find(&["Has image"]).unwrap()), 39);
        (app, d)
    }

    #[test]
    fn an_agent_links_s8_images_measures_them_and_the_features_have_their_known_values() {
        let (mut app, d) = app_with_images("feat");
        // one event's picture
        let e = app.run_tool("get_event_image", &j(r#"{"event":3}"#));
        assert!(!e.is_error && e.png.is_some() && e.text.contains("Ch3"), "{}", e.text);
        assert!(app.run_tool("get_event_image", &j(r#"{"event":7}"#)).text.starts_with("No image data"));
        // features as channels
        let r = app.run_tool("compute_image_features", &j("{}"));
        assert!(!r.is_error && r.text.contains("on 39 events with an image"), "{}", r.text);
        let area = column(&app, "Img-Ch1-Area");
        let dcom = column(&app, "Img-dCOM-Ch1-Ch2");
        let ecc = column(&app, "Img-Ch3-Eccentricity");
        let total = column(&app, "Img-Ch2-Intensity");
        for k in 0..40 {
            if k == 7 {
                assert!(area[k].is_nan() && ecc[k].is_nan(), "no image: no value");
                continue;
            }
            let planes = fixture::event_planes(k);
            let n1 = planes[0].iter().filter(|&&v| v > 100).count() as f32;
            assert_eq!(area[k], n1, "event {k}: the Otsu mask is the disc");
            assert!((total[k] - 2000.0 * n1).abs() < 1e-3 * total[k], "event {k}: background-corrected intensity {}", total[k]);
            assert!((dcom[k] - 3.0).abs() < 1e-4, "event {k}: the two discs are 3 pixels apart: {}", dcom[k]);
            if k % 2 == 0 {
                // sqrt(1 - 6²/12²) = 0.866; drawn in pixels this small ellipse reads 0.876
                assert!((ecc[k] - 0.866).abs() < 0.02, "event {k}: ellipse 12 x 6: {}", ecc[k]);
            } else {
                assert!(ecc[k] < 0.2, "event {k}: a disc: {}", ecc[k]);
            }
        }
        // a gate on an image feature: the elongated events
        let g = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Elongated","type":"interval","x_channel":"Img-Ch3-Eccentricity","x_min":0.6,"x_max":1.0}"#));
        assert!(!g.is_error, "{}", g.text);
        assert_eq!(app.session.count(0, app.session.tree(0).find(&["Elongated"]).unwrap()), 20);
        let g = app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Round","type":"interval","x_channel":"Img-Ch3-Eccentricity","x_min":0.0,"x_max":0.6}"#));
        assert!(!g.is_error, "{}", g.text);
        // saved and restored with the workspace: the link, the feature columns and the gate on them
        let doc = app.session.to_workspace_json();
        let mut back = App::new();
        back.session.add_sample(LoadedSample::from_fcs(&d.join("s8.fcs")).unwrap());
        let notes = back.session.apply_workspace_json(&doc).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(column(&back, "Img-Ch1-Area").iter().map(|v| v.to_bits()).collect::<Vec<_>>(), area.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
        assert_eq!(back.session.count(0, back.session.tree(0).find(&["Elongated"]).unwrap()), 20);
        assert!(back.session.event_image(0, 12).is_ok(), "the images are linked again");
        // classical classifier: elongated against round, from the images themselves
        let t = app.run_tool("train_image_classifier", &j(r#"{"name":"shape","classes":[{"label":"elongated","population":["Elongated"]},{"label":"round","population":["Round"]}],"trees":60,"seed":3}"#));
        assert!(!t.is_error, "{}", t.text);
        let acc: f64 = t.text.split("Out-of-bag accuracy ").nth(1).and_then(|s| s.split('%').next()).and_then(|s| s.parse().ok()).unwrap_or(0.0);
        assert!(acc >= 95.0, "{}", t.text);
        let c = app.run_tool("classify_images", &j(r#"{"model":"shape"}"#));
        assert!(!c.is_error, "{}", c.text);
        assert_eq!(app.session.count(0, app.session.tree(0).find(&["shape: elongated"]).unwrap()), 20, "{}", c.text);
        assert_eq!(app.session.count(0, app.session.tree(0).find(&["shape: round"]).unwrap()), 19);
        // the same seed trains the same forest: the same answer
        let t2 = app.run_tool("train_image_classifier", &j(r#"{"name":"shape2","classes":[{"label":"elongated","population":["Elongated"]},{"label":"round","population":["Round"]}],"trees":60,"seed":3}"#));
        assert_eq!(t.text.replace("shape", ""), t2.text.replace("shape2", "").replace("shape", ""));
        // find similar: event 0 (radius 6, ellipse) has exact twins at 10, 20 and 30
        let f = app.run_tool("find_similar_images", &j(r#"{"event":0,"k":5,"population_name":"Like 0"}"#));
        assert!(!f.is_error && f.png.is_some(), "{}", f.text);
        let list = f.text.lines().nth(1).unwrap().to_string();
        let first3: Vec<&str> = list.split(", ").take(3).map(|x| x.split(' ').next().unwrap()).collect();
        let mut sorted = first3.clone();
        sorted.sort();
        assert_eq!(sorted, vec!["10", "20", "30"], "{}", f.text);
        assert_eq!(app.session.count(0, app.session.tree(0).find(&["Like 0"]).unwrap()), 6);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_agent_pages_the_image_wall_sorted_or_seeded_and_keeps_an_image_set() {
        let (mut app, d) = app_with_images("wall");
        assert!(!app.run_tool("compute_image_features", &j("{}")).is_error);
        let w = app.run_tool("image_wall", &j(r#"{"rows":2,"cols":5,"sort_by":"Img-Ch1-Area","descending":true,"only_with_images":true}"#));
        assert!(!w.is_error && w.png.is_some(), "{}", w.text);
        assert!(w.text.contains("page 1 of 4") && w.text.contains("39 events"), "{}", w.text);
        let order = |t: &str| -> Vec<usize> { t.split("in order: ").nth(1).unwrap().lines().next().unwrap().split(", ").map(|x| x.trim().parse().unwrap()).collect() };
        let first = order(&w.text);
        assert_eq!(first.len(), 10);
        assert!(first.iter().take(7).all(|&k| k % 5 == 4), "largest discs first: {first:?}");
        // the order carries over: page 2 continues the same sort
        let next = order(&app.run_tool("image_wall", &j(r#"{"page":2}"#)).text);
        assert!(next.iter().all(|k| !first.contains(k)) && next.len() == 10, "{next:?}");
        // a seeded random order is the same every time
        let a = order(&app.run_tool("image_wall", &j(r#"{"sort_by":"random","seed":5,"page":1}"#)).text);
        let b = order(&app.run_tool("image_wall", &j(r#"{"sort_by":"random","seed":5,"page":1}"#)).text);
        assert_eq!(a, b);
        // display settings: channel 3 hidden, channels side by side; an unknown channel is named
        let c = app.run_tool("image_wall", &j(r#"{"mode":"channels","channels":[{"name":"Ch3","show":false},{"name":"Ch1","colour":"ff0000","gamma":2}]}"#));
        assert!(!c.is_error && c.text.contains("Ch1 (rgb 255,0,0, gamma 2)") && !c.text.contains("Ch3 ("), "{}", c.text);
        assert!(app.run_tool("image_wall", &j(r#"{"channels":[{"name":"DNA"}]}"#)).text.contains("no image channel DNA"));
        // export
        let p = d.join("wall.png");
        let e = app.run_tool("image_wall", &Json::obj().with("path", Json::Str(p.display().to_string())));
        assert!(!e.is_error && p.exists(), "{}", e.text);
        // image sets
        let s = app.run_tool("image_set", &j(r#"{"name":"fav","add":[1,2,2],"show":true,"make_population":true}"#));
        assert!(!s.is_error && s.png.is_some() && s.text.contains("2 event(s)"), "{}", s.text);
        assert_eq!(app.session.count(0, app.session.tree(0).find(&["Set: fav"]).unwrap()), 2);
        assert!(app.session.to_workspace_json().get("images").and_then(|i| i.get("sets")).and_then(|s| s.get("fav")).is_some());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn blank_frames_have_no_mask_are_never_forced_into_a_class_and_are_not_compared() {
        let (mut app, d) = app_with_images("blank");
        // events 3 and 9: frames of background and camera noise only (100 +- 6), every channel
        let mut r = sf_core::rng::Rng::new(4);
        let mut noise = || -> Vec<u16> {
            (0..48 * 48)
                .map(|_| {
                    let (u1, u2) = (r.next_f64().max(1e-12), r.next_f64());
                    (100.0 + 6.0 * (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()).round() as u16
                })
                .collect()
        };
        for k in [3usize, 9] {
            let planes = vec![noise(), noise(), noise()];
            fixture::write_tiff(&d.join("images").join("00000000").join(format!("{:08}.tiff", k + 1)), &planes, 48, 48);
        }
        let e = app.run_tool("get_event_image", &j(r#"{"event":3}"#));
        assert!(!e.is_error && e.text.matches("no object: no contrast above the noise").count() == 3, "{}", e.text);
        let f = app.run_tool("compute_image_features", &j(r#"{"texture":true}"#));
        assert!(f.text.contains("Ch1 37, Ch2 37, Ch3 37; no object in any channel: 2"), "{}", f.text);
        let area = column(&app, "Img-Ch1-Area");
        let ecc = column(&app, "Img-Ch3-Eccentricity");
        for k in [3, 9] {
            assert_eq!(area[k], 0.0, "event {k}: a blank frame has an empty mask, not half the frame");
            assert!(ecc[k].is_nan());
        }
        assert!(!app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Elongated","type":"interval","x_channel":"Img-Ch3-Eccentricity","x_min":0.6,"x_max":1.0}"#)).is_error);
        assert!(!app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Round","type":"interval","x_channel":"Img-Ch3-Eccentricity","x_min":0.0,"x_max":0.6}"#)).is_error);
        let t = app.run_tool("train_image_classifier", &j(r#"{"name":"shape","classes":[{"label":"elongated","population":["Elongated"]},{"label":"round","population":["Round"]}],"trees":60,"seed":3}"#));
        assert!(!t.is_error && t.text.contains("Breiman 2001") && t.text.contains("leaves unassigned any event without an object in Ch1 and Ch2 and Ch3"), "{}", t.text);
        // the most useful feature is credited (out of bag), not 0.000 as the drop in training accuracy gave
        let top: f64 = t.text.split("Breiman 2001):\n").nth(1).and_then(|s| s.lines().next()).and_then(|l| l.rsplit(": ").next()).and_then(|v| v.trim().parse().ok()).unwrap();
        assert!(top > 0.0, "{}", t.text);
        let c = app.run_tool("classify_images", &j(r#"{"model":"shape"}"#));
        assert!(!c.is_error, "{}", c.text);
        let node = |app: &App, n: &str| app.session.tree(0).find(&[n]).unwrap();
        let un = node(&app, "shape: unassigned");
        assert_eq!(app.session.population_rows(0, un).unwrap(), vec![3, 7, 9], "{}", c.text);
        assert!(c.text.contains("1 no image; 2 no object (empty mask) in Ch1 or Ch2 or Ch3"), "{}", c.text);
        let (el, ro) = (node(&app, "shape: elongated"), node(&app, "shape: round"));
        assert_eq!(app.session.count(0, el) + app.session.count(0, ro), 37);
        // find similar: blank frames are never candidates, and a blank frame cannot be matched
        let s = app.run_tool("find_similar_images", &j(r#"{"event":0,"k":40}"#));
        let list: Vec<usize> = s.text.lines().nth(1).unwrap().split(", ").map(|x| x.split(' ').next().unwrap().parse().unwrap()).collect();
        assert!(!list.contains(&3) && !list.contains(&9) && list.len() == 36, "{}", s.text);
        assert!(s.text.contains("Not compared: 2 event(s)"), "{}", s.text);
        let q = app.run_tool("find_similar_images", &j(r#"{"event":3}"#));
        assert!(q.is_error && q.text.contains("no object in any image channel"), "{}", q.text);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn without_linked_images_every_image_command_says_so() {
        let mut app = App::new();
        app.session.add_sample(LoadedSample::synthetic("x.fcs", &["FSC-A"], vec![1.0], vec![0.0, 1.0]));
        for (t, a) in [("get_event_image", r#"{"event":0}"#), ("image_wall", "{}"), ("compute_image_features", "{}"), ("find_similar_images", r#"{"event":0}"#)] {
            let r = app.run_tool(t, &j(a));
            assert!(r.is_error && r.text.contains("No image data"), "{t}: {}", r.text);
        }
        let r = app.run_tool("classify_images", &j(r#"{"model":"none"}"#));
        assert!(r.is_error && r.text.contains("no image classifier"), "{}", r.text);
    }
}
