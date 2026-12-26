//! A number shows what it will do before it is used: under the field stands a small picture of the user's own data with
//! a line where the number falls, and one sentence. Drag the line, or type. Every sentence is counted from the data or
//! comes from the engine the button runs; what is not worked out yet is left out, never guessed.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Instant;

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use sf_core::stats;
use sf_gating::{GateTree, NodeId};

use super::glance::{count_of, draw_shapes};
use super::sheet::Sheet;
use super::shell::thousands;
use super::{theme, App};

/// Where a number lies on its picture.
pub(super) enum Axis {
    Log(f64, f64),
    Root(f64, f64),
    /// Percentiles: 90, 99 and 99.9 are equally far apart.
    Tail,
    /// A channel's own display scale, between two ends on it.
    Scale(ScaleSpec, f64, f64),
}

const TAIL: (f64, f64) = (0.3, 4.0); // 50 to 99.99

impl Axis {
    fn at(&self, v: f64) -> Option<f64> {
        let x = match self {
            Axis::Log(a, b) => (v.max(*a) / a).ln() / (b / a).ln(),
            Axis::Root(a, b) => (v.max(*a).sqrt() - a.sqrt()) / (b.sqrt() - a.sqrt()),
            Axis::Tail => (-(1.0 - v.min(99.9999) / 100.0).log10() - TAIL.0) / (TAIL.1 - TAIL.0),
            Axis::Scale(s, a, b) => (s.build().ok()?.forward(v) - a) / (b - a),
        };
        x.is_finite().then(|| x.clamp(0.0, 1.0))
    }

    fn value(&self, x: f64) -> Option<f64> {
        let v = match self {
            Axis::Log(a, b) => a * (b / a).powf(x),
            Axis::Root(a, b) => (a.sqrt() + x * (b.sqrt() - a.sqrt())).powi(2),
            Axis::Tail => 100.0 * (1.0 - 10f64.powf(-(TAIL.0 + x * (TAIL.1 - TAIL.0)))),
            Axis::Scale(s, a, b) => s.build().ok()?.inverse(a + x * (b - a)),
        };
        v.is_finite().then(|| tidy(v, matches!(self, Axis::Tail)))
    }
}

/// A dragged value without digits nobody chose.
fn tidy(v: f64, tail: bool) -> f64 {
    if v == 0.0 {
        return 0.0;
    }
    if tail {
        return (v * 100.0).round() / 100.0;
    }
    let p = 10f64.powf(v.abs().log10().floor() - 2.0);
    (v / p).round() * p
}

/// Which cells a cut counts: from it up (gates), over it only (titration, percentiles of a control), or below it.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    From,
    Over,
    Below,
}

type Paint = Box<dyn Fn(&egui::Painter, Rect)>;

/// What stands under a number: a picture (or none), the number's place on it, and the sentence. `true` = look here.
#[derive(Default)]
pub(super) struct Tell {
    draw: Option<Paint>,
    high: f32,
    axis: Option<Axis>,
    line: Option<f64>,
    pub(super) say: Vec<(String, bool)>,
}

struct Column {
    of: (u64, usize, usize),
    raw: Rc<Vec<f64>>,
    sorted: Rc<Vec<f64>>,
}

/// One cleaning of one sample: events in each stretch of the run, those removed, and the share removed.
struct Cleaned {
    all: Vec<usize>,
    gone: Vec<usize>,
    pct: f64,
    per_bin: usize,
}

impl State {
    /// The window is closed: the copies of its cells go with it.
    pub(super) fn forget(&mut self) {
        self.columns.clear();
        self.counts.clear();
        self.known.clear();
        self.picture = None;
        self.cleaned = None;
    }
}

/// Copies of columns kept at once.
const MOST_BYTES: usize = 256 << 20;

#[derive(Default)]
pub struct State {
    columns: HashMap<(usize, Vec<String>, String), Column>,
    counts: HashMap<(usize, Vec<String>), ((u64, usize, usize), Option<usize>)>,
    /// What was worked out from the columns, by what it was worked out from: a frame that asks the same again gets it
    /// without another pass over the cells.
    known: HashMap<String, Rc<dyn std::any::Any>>,
    /// The picture asked for last; `None` in it: it could not be made, and is not tried again until something changes.
    picture: Option<(String, Option<(egui::TextureHandle, Vec<(String, bool)>)>)>,
    /// The cleaning asked for and since when, the one being worked out, and the last one.
    asked: Option<(String, Instant)>,
    working: Option<(String, mpsc::Receiver<Result<Cleaned, String>>)>,
    cleaned: Option<(String, Result<Cleaned, String>)>,
    /// The command whose window is drawn now, and the population it is about.
    pub(super) tool: &'static str,
    pub(super) pop: Vec<String>,
}

fn red() -> Color32 {
    if theme::is_dark() { Color32::from_rgb(0xff, 0x6b, 0x60) } else { Color32::from_rgb(0xc6, 0x28, 0x28) }
}

pub(super) fn pct(v: f64) -> String {
    match v {
        v if v > 0.0 && v < 0.01 => "<0.01".into(),
        v if v < 10.0 => format!("{v:.2}"),
        v => format!("{v:.1}"),
    }
}

fn num(v: f64) -> String {
    if v.abs() >= 100.0 {
        let t = thousands(v.abs().round() as usize);
        if v < 0.0 { format!("-{t}") } else { t }
    } else {
        let t = format!("{v:.2}");
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Values at or above `t` in a sorted list.
fn above(sorted: &[f64], t: f64) -> usize {
    sorted.len() - sorted.partition_point(|x| *x < t)
}

/// `n` choose `k`, as far as a number of ways is worth telling.
fn ways(n: usize, k: usize) -> f64 {
    (1..=k.min(n - k)).fold(1.0, |r, i| r * (n - k.min(n - k) + i) as f64 / i as f64).round()
}

/// The smallest p an exact Mann-Whitney test of two groups can give.
fn least_p(a: usize, b: usize) -> f64 {
    (2.0 / ways(a + b, a)).min(1.0)
}

/// Whether a file name says that it is about this marker ("FMO CD25" is about CD25, not about CD2).
fn names(file: &str, marker: &str) -> bool {
    let (f, m) = (file.to_lowercase(), marker.to_lowercase());
    !m.is_empty() && f.match_indices(&m).any(|(i, _)| {
        let edge = |c: Option<char>| c.map_or(true, |c| !c.is_alphanumeric());
        edge(f[..i].chars().next_back()) && edge(f[i + m.len()..].chars().next())
    })
}

/// The picture and the sentence. Returns the value a drag on the picture asks for.
pub(super) fn show(ui: &mut egui::Ui, t: &Tell, indent: f32) -> Option<f64> {
    let mut new = None;
    if t.draw.is_none() && t.say.is_empty() {
        return None;
    }
    ui.horizontal(|ui| {
        ui.add_space(indent);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let wide = ui.available_width().clamp(120.0, 300.0);
            if let Some(draw) = &t.draw {
                let drags = t.axis.is_some();
                let (r, resp) = ui.allocate_exact_size(Vec2::new(wide, t.high), if drags { Sense::click_and_drag() } else { Sense::hover() });
                if ui.is_rect_visible(r) {
                    let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
                    draw(&p, r);
                    if let Some(x) = t.line {
                        let x = (r.left() + x as f32 * r.width()).clamp(r.left() + 1.0, r.right() - 1.0);
                        p.line_segment([Pos2::new(x, r.top()), Pos2::new(x, r.bottom())], Stroke::new(1.5_f32, red()));
                    }
                }
                if let (Some(a), Some(at)) = (&t.axis, resp.interact_pointer_pos()) {
                    if resp.dragged() || resp.clicked() {
                        new = a.value((((at.x - r.left()) / r.width()) as f64).clamp(0.0, 1.0));
                    }
                }
                if drags {
                    resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                }
            }
            if !t.say.is_empty() {
                let mut job = egui::text::LayoutJob::default();
                for (words, look) in &t.say {
                    let lead = if job.is_empty() { "" } else { " " };
                    let f = egui::TextFormat { font_id: egui::FontId::proportional(12.0), color: if *look { theme::warn() } else { theme::muted() }, ..Default::default() };
                    job.append(&format!("{lead}{words}"), 0.0, f);
                }
                job.wrap.max_width = ui.available_width().min(360.0);
                ui.label(job);
            }
            ui.add_space(4.0);
        });
    });
    new
}

impl App {
    fn told_node(&self, s: usize, path: &[String]) -> Option<NodeId> {
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        if refs.is_empty() { Some(GateTree::ROOT) } else { self.session.tree(s).find(&refs) }
    }

    /// A sample's name as the Samples list shows it.
    fn told_name(&self, s: usize) -> String {
        theme::distinct_names(&self.session.samples().iter().map(|s| s.name.clone()).collect::<Vec<_>>()).swap_remove(s)
    }

    /// Every value of a channel in a population: in the order of the file, and sorted.
    fn told_column(&mut self, ctx: &egui::Context, s: usize, path: &[String], chan: &str) -> Option<(Rc<Vec<f64>>, Rc<Vec<f64>>)> {
        if s >= self.session.samples().len() || self.session.sample(s).channel_index(chan).is_none() {
            return None;
        }
        let (of, key) = (self.sample_stamp(s), (s, path.to_vec(), chan.to_string()));
        if let Some(c) = self.tells.columns.get(&key).filter(|c| c.of == of) {
            return Some((c.raw.clone(), c.sorted.clone()));
        }
        if !self.may_look(ctx) {
            return None;
        }
        let started = Instant::now();
        let node = self.told_node(s, path)?;
        let raw = self.session.population_values(s, node, chan).ok()?;
        let mut sorted: Vec<f64> = raw.iter().copied().filter(|x| x.is_finite()).collect();
        sorted.sort_unstable_by(f64::total_cmp);
        let (raw, sorted) = (Rc::new(raw), Rc::new(sorted));
        let bytes = |c: &Column| (c.raw.len() + c.sorted.len()) * 8;
        if self.tells.columns.values().map(bytes).sum::<usize>() + (raw.len() + sorted.len()) * 8 > MOST_BYTES {
            self.tells.columns.clear();
        }
        self.tells.columns.insert(key, Column { of, raw: raw.clone(), sorted: sorted.clone() });
        self.looked(started);
        Some((raw, sorted))
    }

    /// What `make` gives, worked out once for the same `key` on the same samples.
    fn once<T: Clone + 'static>(&mut self, key: String, samples: &[usize], make: impl FnOnce(&mut App) -> Option<T>) -> Option<T> {
        let key = format!("{key} {:?}", samples.iter().map(|&s| (s, self.sample_stamp(s))).collect::<Vec<_>>());
        if let Some(k) = self.tells.known.get(&key).and_then(|k| k.downcast_ref::<T>()) {
            return Some(k.clone());
        }
        let v = make(self)?;
        if self.tells.known.len() > 60 {
            self.tells.known.clear();
        }
        self.tells.known.insert(key, Rc::new(v.clone()));
        Some(v)
    }

    /// Events of a population in a sample; the outer `None`: not counted yet, the inner: the sample has none by that name.
    pub(super) fn known_count(&mut self, ctx: &egui::Context, s: usize, path: &[String]) -> Option<Option<usize>> {
        let (of, key) = (self.sample_stamp(s), (s, path.to_vec()));
        if let Some(c) = self.tells.counts.get(&key).filter(|c| c.0 == of) {
            return Some(c.1);
        }
        if !self.may_look(ctx) {
            return None;
        }
        let started = Instant::now();
        let n = self.told_node(s, path).map(|k| self.session.count(s, k));
        self.tells.counts.insert(key, (of, n));
        self.looked(started);
        Some(n)
    }

    /// A cut on a channel: the cells there, where the cut falls and how many lie on either side. A cell exactly on the
    /// cut counts as above it, as gates count.
    pub(super) fn tell_cut(&mut self, ctx: &egui::Context, s: usize, path: &[String], chan: &str, v: Option<f64>, below: bool) -> Option<Tell> {
        self.tell_cut_as(ctx, s, path, chan, v, if below { Side::Below } else { Side::From })
    }

    fn tell_cut_as(&mut self, ctx: &egui::Context, s: usize, path: &[String], chan: &str, v: Option<f64>, side: Side) -> Option<Tell> {
        let below = side == Side::Below;
        let (_, sorted) = self.told_column(ctx, s, path, chan)?;
        let shape = self.shapes(ctx, &[s], path, chan);
        let (lo, hi) = shape.first()?.ends();
        let scale = self.session.default_scale_of(s, chan);
        let axis = Axis::Scale(scale, lo, hi);
        let line = v.and_then(|v| axis.at(v));
        let ctl = self.session.fmo(chan).map(|f| f.level);
        let at = ctl.and_then(|c| axis.at(c));
        let mut say = Vec::new();
        if let Some(v) = v {
            let k = if side == Side::Over { sorted.len() - sorted.partition_point(|x| *x <= v) } else { above(&sorted, v) };
            let k = if below { sorted.len() - k } else { k };
            say.push((format!("{} of {} cells {} ({}%).", thousands(k), thousands(sorted.len()), if below { "below" } else { "above" }, pct(100.0 * k as f64 / sorted.len().max(1) as f64)), false));
        }
        if let Some(c) = ctl {
            say.push((format!("Dashed: the control's level, {}.", num(c)), false));
        }
        let draw: Paint = Box::new(move |p, r| {
            draw_shapes(p, r.shrink2(Vec2::new(0.0, 1.0)), &shape, theme::text());
            if let Some(x) = at {
                let x = r.left() + x as f32 * r.width();
                p.extend(egui::Shape::dashed_line(&[Pos2::new(x, r.top()), Pos2::new(x, r.bottom())], Stroke::new(1.0_f32, theme::accent()), 3.0, 3.0));
            }
        });
        Some(Tell { draw: Some(draw), high: 30.0, axis: Some(axis), line, say })
    }

    /// The gate the numbers make so far, counted here and in the control tubes named after its markers.
    fn tell_edges(&mut self, ctx: &egui::Context, s: usize, path: &[String], x: &str, y: &str, edges: [Option<f64>; 4]) -> Option<Tell> {
        if edges.iter().all(Option::is_none) || (y.is_empty() && edges[2..].iter().any(Option::is_some)) {
            return None;
        }
        // a rectangle takes its edges either way round; a range does not
        let mut edges = edges;
        if !y.is_empty() {
            for k in [0, 2] {
                if matches!((edges[k], edges[k + 1]), (Some(a), Some(b)) if a > b) {
                    edges.swap(k, k + 1);
                }
            }
        }
        if matches!((edges[0], edges[1]), (Some(a), Some(b)) if a >= b) {
            return Some(Tell { say: vec![("The first edge is not below the second: the gate would hold nothing.".into(), true)], ..Default::default() });
        }
        let inside = |v: f64, lo: Option<f64>, hi: Option<f64>| lo.map_or(true, |l| v >= l) && hi.map_or(true, |h| v < h);
        let count = |app: &mut App, s: usize| app.once(format!("edges {path:?} {x} {y} {edges:?}"), &[s], |app| {
            let xs = app.told_column(ctx, s, path, x)?.0;
            let ys = if y.is_empty() { None } else { Some(app.told_column(ctx, s, path, y)?.0) };
            let k = (0..xs.len()).filter(|&i| inside(xs[i], edges[0], edges[1]) && ys.as_ref().map_or(true, |y| inside(y[i], edges[2], edges[3]))).count();
            Some((k, xs.len()))
        });
        let (k, n) = count(self, s)?;
        let mut say = vec![(format!("The gate so far: {} cells, {}% of {}.", thousands(k), pct(100.0 * k as f64 / n.max(1) as f64), path.last().map_or("all events", |p| p)), false)];
        let marks: Vec<String> = [x, y].iter().filter(|c| !c.is_empty()).filter_map(|c| self.session.marker(c)).collect();
        let tubes: Vec<usize> = (0..self.session.samples().len()).filter(|&i| i != s && crate::positivity::is_control_sample(&self.session.samples()[i]) && marks.iter().any(|m| names(&self.session.sample(i).name, m))).take(3).collect();
        let found: Vec<String> = tubes.into_iter().filter_map(|i| count(self, i).map(|c| format!("{} in {}", thousands(c.0), self.told_name(i)))).collect();
        if !found.is_empty() {
            say.push((format!("In its control tubes: {}.", found.join(", ")), false));
        }
        Some(Tell { say, ..Default::default() })
    }

    /// Cells drawn from each sample: which samples have fewer.
    pub(super) fn tell_cells(&mut self, ctx: &egui::Context, samples: &[usize], path: &[String], v: Option<f64>) -> Option<Tell> {
        let mut have = Vec::new();
        for &s in samples {
            have.push((s, self.known_count(ctx, s, path)?.unwrap_or(0)));
        }
        have.sort_by(|a, b| b.1.cmp(&a.1));
        let top = have.first().filter(|h| h.1 > 0)?.1 as f64;
        let axis = Axis::Root(0.0, top * 1.04);
        let mut say = Vec::new();
        if let Some(v) = v {
            let few: Vec<&(usize, usize)> = have.iter().filter(|h| (h.1 as f64) < v).collect();
            let sum: f64 = have.iter().map(|h| (h.1 as f64).min(v)).sum();
            let clean = self.disc.clean.any() && (self.tells.tool.is_empty() || matches!(self.tells.tool, "run_dim_reduction" | "run_clustering"));
            say.push((format!("{} cells in all{}.", thousands(sum as usize), if clean { ", less what the clean-up takes out" } else { "" }), false));
            if !few.is_empty() {
                let who: Vec<String> = few.iter().rev().take(2).map(|h| format!("{} ({})", self.told_name(h.0), thousands(h.1))).collect();
                let rest = if few.len() > 2 { format!(" and {} more", few.len() - 2) } else { String::new() };
                say.push((format!("{} of {} have fewer: {}{rest}.", few.len(), count_of(have.len(), "sample", "samples"), who.join(", ")), true));
            }
        }
        let high = (8.0 * have.len() as f32).clamp(12.0, 40.0);
        let line = v.and_then(|v| axis.at(v));
        let ends: Vec<(f32, f32, bool)> = have.iter().map(|h| (axis.at(h.1 as f64).unwrap_or(0.0) as f32, v.map_or(1.0, |v| axis.at(v.min(h.1 as f64)).unwrap_or(0.0) as f32), v.is_some_and(|v| (h.1 as f64) < v))).collect();
        let draw: Paint = Box::new(move |p, r| {
            let h = (r.height() - 2.0) / ends.len() as f32;
            for (i, (all, taken, few)) in ends.iter().enumerate() {
                let y = r.top() + 1.0 + i as f32 * h;
                let bar = |to: f32| Rect::from_min_max(Pos2::new(r.left(), y), Pos2::new(r.left() + to * r.width(), y + (h - 1.0).max(0.8 * h)));
                p.rect_filled(bar(*all), 0.0, theme::line());
                p.rect_filled(bar(taken.min(*all)), 0.0, if *few { theme::warn() } else { theme::muted() });
            }
        });
        Some(Tell { draw: Some(draw), high, axis: Some(axis), line, say })
    }

    /// How many neighbours each cell looks for, against the smallest population it looks among.
    pub(super) fn tell_near(&mut self, ctx: &egui::Context, samples: &[usize], path: &[String], per: f64, v: f64) -> Option<Tell> {
        let &first = samples.first()?;
        let top = self.told_node(first, path)?;
        let kids: Vec<Vec<String>> = self.session.tree(first).self_and_descendants(top).ok()?.into_iter().skip(1).filter_map(|n| self.session.tree(first).path(n).ok()).collect();
        let mut least: Option<(f64, String)> = None;
        for k in kids {
            let mut drawn = 0.0;
            for &s in samples {
                let (all, some) = (self.known_count(ctx, s, path)?.unwrap_or(0) as f64, self.known_count(ctx, s, &k)?.unwrap_or(0) as f64);
                drawn += if all > 0.0 { some * (per / all).min(1.0) } else { 0.0 };
            }
            if drawn >= 1.0 && least.as_ref().map_or(true, |l| drawn < l.0) {
                least = Some((drawn, k.last().cloned().unwrap_or_default()));
            }
        }
        let (n, who) = least?;
        let mut say = vec![(format!("The smallest population here, {who}, gives about {} cells.", thousands(n.round() as usize)), false)];
        if n <= v {
            say.push(("That is no more than the neighbours asked for: its cells will be tied to other cells too.".into(), true));
        }
        Some(Tell { say, ..Default::default() })
    }

    /// The smallest p a rank test of these groups can give, when that is too large to be of use.
    pub(super) fn tell_ranks(&self, sizes: &[usize], pairs: bool, below: f64) -> Option<Tell> {
        let &[a, b] = sizes else { return None };
        if a == 0 || b == 0 || (pairs && a != b) {
            return None;
        }
        let least = if pairs { 2.0 * 0.5f64.powi(a as i32) } else { least_p(a, b) };
        let what = if pairs { count_of(a, "pair", "pairs") } else { format!("{a} against {b} samples") };
        (least > below).then(|| Tell { say: vec![(format!("With {what} a test by ranks cannot go below p = {} (unless values are equal): too few samples for {}.", num3(least), num3(below)), true)], ..Default::default() })
    }

    /// How many cells a share that counts as rare is, against the smallest group reported.
    pub(super) fn tell_rare(&mut self, ctx: &egui::Context, s: usize, path: &[String], most: f64, below: f64, least: f64) -> Option<Tell> {
        let n = (self.known_count(ctx, s, path)?? as f64).min(most);
        // the search takes groups strictly below the share
        let k = ((n * below / 100.0).ceil() - 1.0).max(0.0);
        let mut say = vec![(format!("Of {} cells looked at, that is up to {}.", thousands(n as usize), thousands(k as usize)), false)];
        if k < least {
            say.push((format!("Nothing can be found: a group needs at least {}.", num(least)), true));
        }
        Some(Tell { say, ..Default::default() })
    }

    /// What a number of shuffles can say.
    fn tell_shuffles(&self, sizes: &[usize], v: f64) -> Option<Tell> {
        let &[a, b] = sizes else { return None };
        if a == 0 || b == 0 {
            return None;
        }
        // a statistic that does not know which group is which sees every split twice when the groups are of one size
        let all = ways(a + b, a) / if a == b { 2.0 } else { 1.0 };
        let say = if all <= v {
            (format!("{a} against {b} samples can be split in only {} different ways: p stays near {} or above, whatever the number.", thousands(all as usize), num3(1.0 / all)), all < 20.0)
        } else {
            (format!("The smallest possible p is {}.", num3(1.0 / (v + 1.0))), false)
        };
        Some(Tell { say: vec![say], ..Default::default() })
    }

    /// A marker as the cofactor will show it.
    pub(super) fn tell_cofactor(&mut self, ctx: &egui::Context, s: usize, path: &[String], chan: &str, v: f64) -> Option<Tell> {
        if v <= 0.0 {
            return None;
        }
        let (raw, _) = self.told_column(ctx, s, path, chan)?;
        let (shape, peaks) = self.once(format!("cofactor {path:?} {chan} {v}"), &[s], |_| {
            let step = raw.len().div_ceil(20_000).max(1);
            let x: Vec<f64> = raw.iter().step_by(step).filter(|x| x.is_finite()).map(|x| (x / v).asinh()).collect();
            Some((Rc::new(super::glance::shape_of(&mut x.iter().copied())?), sf_core::shape::shape(&x, 1.0, 0.01, 0.1).ok()?.peaks.len()))
        })?;
        let (lo, hi) = shape.ends();
        let say = vec![(format!("{} in {}: {} with this number. A small one can split the negative cells in two, a large one flattens dim cells into them.", self.session.channel_label(chan), self.told_name(s), count_of(peaks, "peak", "peaks")), false)];
        // below the line the axis is close to linear
        let line = (1f64.asinh() - lo) / (hi - lo);
        let draw: Paint = Box::new(move |p, r| draw_shapes(p, r.shrink2(Vec2::new(0.0, 1.0)), std::slice::from_ref(&shape), theme::text()));
        Some(Tell { draw: Some(draw), high: 36.0, axis: None, line: (0.0..=1.0).contains(&line).then_some(line), say })
    }

    /// The peaks a smallest share keeps, from the engine that will look for them.
    fn tell_peaks(&mut self, ctx: &egui::Context, s: usize, path: &[String], chan: &str, v: f64) -> Option<Tell> {
        let (raw, _) = self.told_column(ctx, s, path, chan)?;
        let t = self.session.default_scale_of(s, chan).build().ok()?;
        // every cell, as the command takes them
        let found = self.once(format!("peaks {path:?} {chan} {v}"), &[s], |_| {
            let x: Vec<f64> = raw.iter().map(|x| t.forward(*x)).filter(|x| x.is_finite()).collect();
            sf_core::shape::shape(&x, 1.0, v / 100.0, 0.1).ok().map(Rc::new)
        })?;
        let shape = self.shapes(ctx, &[s], path, chan);
        let (lo, hi) = shape.first()?.ends();
        let dots: Vec<f64> = found.peaks.iter().map(|p| (p.at - lo) / (hi - lo)).collect();
        let mut words = format!("{}: {}", self.session.channel_label(chan), count_of(found.peaks.len(), "peak", "peaks"));
        if let Some(d) = found.valleys.iter().max_by(|a, b| a.depth.total_cmp(&b.depth)) {
            words.push_str(&format!(", the deepest valley at {}", num(t.inverse(d.at))));
        }
        let draw: Paint = Box::new(move |p, r| {
            draw_shapes(p, r.shrink2(Vec2::new(0.0, 4.0)), &shape, theme::text());
            for d in dots.iter().filter(|d| (0.0..=1.0).contains(*d)) {
                p.circle_filled(Pos2::new(r.left() + *d as f32 * r.width(), r.bottom() - 4.0), 3.0, theme::accent());
            }
        });
        Some(Tell { draw: Some(draw), high: 40.0, say: vec![(format!("{words}."), false)], ..Default::default() })
    }

    /// A percentile of control cells: the cut it gives, and how much of a stained sample is above it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tell_percentile(&mut self, ctx: &egui::Context, controls: &[usize], ctl_path: &[String], stained: Option<usize>, path: &[String], chan: &str, v: f64, least: usize) -> Option<Tell> {
        // tubes without the marker or the population are left out, as the command leaves them out
        let controls: Vec<usize> = controls.iter().copied().filter(|&s| self.session.sample(s).channel_index(chan).is_some() && self.told_node(s, ctl_path).is_some()).collect();
        let (cut, decide, n) = self.once(format!("percentile {ctl_path:?} {chan} {v}"), &controls, |app| {
            let mut c = Vec::new();
            for &s in &controls {
                c.extend_from_slice(&app.told_column(ctx, s, ctl_path, chan)?.1);
            }
            if controls.len() > 1 {
                c.sort_unstable_by(f64::total_cmp);
            }
            let cut = if c.is_empty() { f64::NAN } else { stats::percentile_sorted(&c, v) };
            Some((cut, c.len() - c.partition_point(|x| *x <= cut), c.len()))
        })?;
        if n < least {
            return Some(Tell { say: vec![(format!("{} in the control: at least {least} are needed.", count_of(n, "cell", "cells")), true)], ..Default::default() });
        }
        let mut t = match stained {
            Some(s) => self.tell_cut_as(ctx, s, path, chan, Some(cut), Side::Over)?,
            None => self.tell_cut_as(ctx, controls[0], ctl_path, chan, Some(cut), Side::Over)?,
        };
        t.axis = None;
        let of = stained.map(|s| format!("In {}: ", self.told_name(s))).unwrap_or_default();
        if let Some(f) = t.say.first_mut() {
            f.0 = format!("{of}{}", f.0);
        }
        t.say.insert(0, (format!("The cut falls at {}.", num(cut)), false));
        if decide < 20 {
            t.say.push((format!("Only {} decide it.", count_of(decide, "control cell", "control cells")), true));
        }
        Some(t)
    }

    /// The doses on one line, with a gap a curve could turn in.
    fn tell_doses(&self, doses: &[f64]) -> Option<Tell> {
        let zero = doses.iter().filter(|d| **d == 0.0).count();
        let mut d: Vec<f64> = doses.iter().copied().filter(|d| *d > 0.0).collect();
        d.sort_by(f64::total_cmp);
        d.dedup();
        if d.len() < 2 {
            return Some(Tell { say: vec![("A curve needs several doses above 0.".into(), true)], ..Default::default() });
        }
        let gap = d.windows(2).map(|w| (w[1] / w[0], w[0], w[1])).max_by(|a, b| a.0.total_cmp(&b.0))?;
        let mut say = vec![(format!("{}{}, {} to {}.", count_of(d.len(), "dose", "doses"), if zero > 0 { " and untreated samples" } else { "" }, num3(d[0]), num3(d[d.len() - 1])), false)];
        let wide = gap.0 > 12.0;
        if wide {
            say.push((format!("Nothing between {} and {}: if the curve turns there, its middle cannot be placed.", num3(gap.1), num3(gap.2)), true));
        }
        let axis = Axis::Log(d[0], d[d.len() - 1]);
        let at: Vec<f32> = d.iter().filter_map(|x| axis.at(*x)).map(|x| x as f32).collect();
        let hole = wide.then(|| (axis.at(gap.1).unwrap_or(0.0) as f32, axis.at(gap.2).unwrap_or(0.0) as f32));
        let draw: Paint = Box::new(move |p, r| {
            let x = |f: f32| r.left() + 6.0 + f * (r.width() - 12.0);
            if let Some((a, b)) = hole {
                p.rect_filled(Rect::from_min_max(Pos2::new(x(a) + 6.0, r.top() + 2.0), Pos2::new(x(b) - 6.0, r.bottom() - 2.0)), 0.0, theme::warn_bg());
            }
            p.line_segment([Pos2::new(r.left(), r.center().y), Pos2::new(r.right(), r.center().y)], Stroke::new(1.0_f32, theme::line()));
            for f in &at {
                p.circle_filled(Pos2::new(x(*f), r.center().y), 3.5, theme::text());
            }
        });
        Some(Tell { draw: Some(draw), high: 18.0, say, ..Default::default() })
    }

    /// What PeacoQC, as set, removes from one sample. Worked out beside the window once the numbers rest.
    fn tell_cleaning(&mut self, ctx: &egui::Context, s: usize, opt: sf_core::peacoqc::Options) -> Option<Tell> {
        let x = self.session.sample(s);
        if x.n_events < 1000 || x.n_events * x.channels.len() > 20_000_000 {
            return None; // too few to clean; or so many that the button is the place for it
        }
        let key = format!("{:?} {opt:?}", (s, self.sample_stamp(s)));
        let got = self.tells.working.as_ref().and_then(|(k, rx)| match rx.try_recv() {
            Ok(r) => Some((k.clone(), Some(r))),
            Err(mpsc::TryRecvError::Disconnected) => Some((k.clone(), None)),
            Err(mpsc::TryRecvError::Empty) => None,
        });
        if let Some((k, r)) = got {
            self.tells.working = None;
            self.tells.cleaned = Some((k, r.unwrap_or_else(|| Err("PeacoQC stopped.".into()))));
        }
        if self.tells.cleaned.as_ref().map_or(true, |c| c.0 != key) {
            let since = match &self.tells.asked {
                Some((k, t)) if *k == key => *t,
                _ => {
                    self.tells.asked = Some((key.clone(), Instant::now()));
                    Instant::now()
                }
            };
            if self.tells.working.is_none() && since.elapsed().as_millis() >= 300 {
                let vals: Vec<Vec<f64>> = super::assistant_qc::peacoqc_channels(self.session.sample(s)).into_iter().map(|c| c.1).collect();
                let x = self.session.sample(s);
                let (n, d) = (x.n_events, x.channels.len());
                let time: Option<Vec<f32>> = x.channels.iter().position(|c| c.to_uppercase().contains("TIME")).map(|c| (0..n).map(|i| x.events[i * d + c]).collect());
                let (tx, rx) = mpsc::channel();
                let again = ctx.clone();
                std::thread::spawn(move || {
                    let r = sf_core::peacoqc::clean(&vals, &opt).map(|c| stretches(&c, time.as_deref()));
                    tx.send(r).ok();
                    again.request_repaint();
                });
                self.tells.working = Some((key.clone(), rx));
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
        let Some((k, r)) = self.tells.cleaned.as_ref() else {
            return Some(Tell { say: vec![("Working out what would go…".into(), false)], ..Default::default() });
        };
        let now = *k == key;
        let who = self.told_name(s);
        match r {
            Err(e) => Some(Tell { say: vec![(format!("{who}: {e}"), true)], ..Default::default() }),
            Ok(c) => {
                let mut say = vec![(if c.pct > 0.0 { format!("{who}: {}% of the events would go (red), in bins of {}.", pct(c.pct), thousands(c.per_bin)) } else { format!("{who}: nothing would go, in bins of {}.", thousands(c.per_bin)) }, false)];
                if !now {
                    say = vec![("Working out what would go…".into(), false)];
                }
                let top = c.all.iter().copied().max().unwrap_or(1).max(1) as f32;
                let bars: Vec<(f32, f32)> = c.all.iter().zip(&c.gone).map(|(a, g)| (*a as f32 / top, *g as f32 / (*a).max(1) as f32)).collect();
                let draw: Paint = Box::new(move |p, r| {
                    let w = r.width() / bars.len() as f32;
                    for (i, (h, gone)) in bars.iter().enumerate() {
                        let (x, y) = (r.left() + i as f32 * w, r.bottom() - h * (r.height() - 2.0));
                        let bar = Rect::from_min_max(Pos2::new(x, y), Pos2::new(x + w * 0.85, r.bottom()));
                        p.rect_filled(bar, 0.0, theme::muted().gamma_multiply(0.55));
                        if *gone > 0.0 {
                            p.rect_filled(Rect::from_min_max(Pos2::new(x, r.bottom() - gone * bar.height()), bar.max), 0.0, red());
                        }
                    }
                });
                Some(Tell { draw: Some(draw), high: 40.0, say, ..Default::default() })
            }
        }
    }

    fn picture(&mut self, ctx: &egui::Context, key: String, make: impl FnOnce(&mut App) -> Option<(usize, usize, Vec<u8>, Vec<(String, bool)>)>) -> Option<Tell> {
        if self.tells.picture.as_ref().map_or(true, |p| p.0 != key) {
            let made = make(self).map(|(w, h, rgba, say)| (ctx.load_texture("tell", egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba), egui::TextureOptions::LINEAR), say));
            self.tells.picture = Some((key, made));
        }
        let (tex, say) = self.tells.picture.as_ref()?.1.as_ref()?;
        let (tex, size, say) = (tex.clone(), tex.size_vec2(), say.clone());
        let high = (300.0 * size.y / size.x).min(76.0);
        let draw: Paint = Box::new(move |p, r| {
            let k = (r.width() / size.x).min(r.height() / size.y);
            p.image(tex.id(), Rect::from_min_size(r.min, size * k), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        });
        Some(Tell { draw: Some(draw), high, say, ..Default::default() })
    }

    /// The cell behind an event number.
    fn tell_event(&mut self, ctx: &egui::Context, s: usize, v: f64) -> Option<Tell> {
        let n = self.session.sample(s).n_events;
        if v < 0.0 || v.fract() != 0.0 || v as usize >= n {
            return Some(Tell { say: vec![(format!("The events of this file are numbered from 0 to {}.", thousands(n.saturating_sub(1))), true)], ..Default::default() });
        }
        let row = v as usize;
        let none = || Some(Tell { say: vec![("This event has no picture.".into(), true)], ..Default::default() });
        let mut names: Vec<String> = vec!["all channels".into()];
        names.extend(self.session.images.link(&self.session.sample(s).name).map(|l| l.channel_names.clone()).unwrap_or_default());
        self.picture(ctx, format!("event {:?} {row}", (s, self.sample_stamp(s))), |app| {
            let img = app.session.event_image(s, row).ok()?;
            let k = img.planes.len();
            let (w, h, px) = crate::imaging::event_strip(&img, &crate::imaging::ChannelDisplay::defaults(k), &crate::imaging::auto_ranges(&[&img], k), 96);
            Some((w, h, px, vec![(format!("Left to right: {}.", names.join(", ")), false)]))
        })
        .or_else(none)
    }

    /// What a pixel level takes as cell, outlined on six cells of the sample.
    fn tell_mask(&mut self, ctx: &egui::Context, s: usize, path: &[String], dark: &[String], v: Option<f64>) -> Option<Tell> {
        use sf_core::imgfeat::{mask, separation, MaskRule};
        let name = self.session.sample(s).name.clone();
        self.session.images.link(&name)?;
        self.picture(ctx, format!("mask {:?} {v:?} {path:?} {dark:?}", (s, self.sample_stamp(s))), |app| {
            let node = app.told_node(s, path)?;
            let cells = app.session.population_rows(s, node).ok()?;
            let n = cells.len();
            let x = app.session.sample(s);
            let link = app.session.images.link(&name)?;
            let rows: Vec<usize> = (0..60.min(n)).map(|k| cells[k * n / 60.min(n)]).filter(|&r| link.has_image(x, r)).collect();
            let rows: Vec<usize> = rows.iter().copied().step_by(rows.len().div_ceil(6).max(1)).collect();
            let turned: Vec<bool> = link.channel_names.iter().map(|c| dark.iter().any(|d| d.eq_ignore_ascii_case(c))).collect();
            // a channel in which cells are darker than their background is turned round first, as the command does
            let imgs: Vec<(Vec<sf_core::imgfeat::Plane>, _)> = rows.into_iter().filter_map(|r| app.session.event_image(s, r).ok()).map(|i| (i.planes.iter().enumerate().map(|(k, p)| if turned.get(k) == Some(&true) { p.inverted() } else { p.clone() }).collect(), i)).collect();
            // the channel in which cells stand out most from their background
            let by = |c: usize| imgs.iter().filter_map(|i| i.0.get(c)).filter_map(|p| mask(p, MaskRule::Otsu).ok().map(|m| separation(p, m.1))).filter(|x| x.is_finite()).sum::<f64>();
            let c = (0..imgs.first()?.0.len()).max_by(|a, b| by(*a).total_cmp(&by(*b)))?;
            let label = app.session.images.link(&name)?.channel_names.get(c).cloned().unwrap_or_else(|| format!("Ch{}", c + 1));
            const T: usize = 96;
            let (w, h) = (imgs.len() * (T + 4), T);
            let mut px = vec![0u8; w * h * 4];
            let mut part = Vec::new();
            for (k, img) in imgs.iter().enumerate() {
                let p = &img.1.planes[c];
                let (m, _) = mask(&img.0[c], v.map_or(MaskRule::Otsu, MaskRule::Fixed)).ok()?;
                part.push(100.0 * m.iter().filter(|x| **x).count() as f64 / m.len().max(1) as f64);
                let (lo, hi) = p.px.iter().filter(|x| x.is_finite()).fold((f32::MAX, f32::MIN), |a, x| (a.0.min(*x), a.1.max(*x)));
                let side = p.w.max(p.h).max(1);
                for y in 0..T {
                    for xx in 0..T {
                        let (a, b) = (xx * side / T, y * side / T);
                        if a >= p.w || b >= p.h {
                            continue;
                        }
                        let on = |a: i64, b: i64| a >= 0 && b >= 0 && (a as usize) < p.w && (b as usize) < p.h && m[b as usize * p.w + a as usize];
                        let (i, j) = (a as i64, b as i64);
                        let edge = on(i, j) && !(on(i - 1, j) && on(i + 1, j) && on(i, j - 1) && on(i, j + 1));
                        let g = (255.0 * (p.px[b * p.w + a] - lo) / (hi - lo).max(f32::MIN_POSITIVE)) as u8;
                        let o = (y * w + k * (T + 4) + xx) * 4;
                        px[o..o + 4].copy_from_slice(&if edge { [255, 70, 70, 255] } else { [g, g, g, 255] });
                    }
                }
            }
            let (lo, hi) = part.iter().fold((f64::MAX, 0.0f64), |a, x| (a.0.min(*x), a.1.max(*x)));
            let say = if hi == 0.0 { (format!("{label}: nothing here counts as cell."), true) } else { (format!("{label} in {}: {} to {}% of each picture counts as cell (outlined).", count_of(part.len(), "cell", "cells"), pct(lo), pct(hi)), hi > 60.0) };
            Some((w, h, px, vec![say]))
        })
    }

    /// The samples a window's command will take.
    fn asked_samples(&self, s: &Sheet) -> Vec<usize> {
        let n = self.session.samples().len();
        if self.tells.tool.is_empty() {
            return (0..n.min(s.samples.len())).filter(|&i| s.samples[i]).collect(); // the form's own list
        }
        match s.extra.get("samples").and_then(Json::as_arr) {
            Some(v) if !v.is_empty() => v.iter().filter_map(Json::as_f64).map(|x| x as usize).filter(|x| *x < n).collect(),
            _ => match self.tells.tool {
                // a map takes the samples ticked on its screen
                "run_dim_reduction" | "run_clustering" => {
                    let on: Vec<usize> = (0..n).filter(|&i| self.disc.sel.get(i).copied().unwrap_or(true)).collect();
                    if on.is_empty() { (0..n).collect() } else { on }
                }
                "conditional_markers" => self.asked_members(s, "groups").concat(),
                "normalize_batches" => self.asked_members(s, if s.extra.contains_key("train_on") { "train_on" } else { "batches" }).concat(),
                "add_to_map" => vec![],
                _ => (0..n).collect(),
            },
        }
    }

    /// What stands under one setting of the window that is open.
    pub(super) fn tell(&mut self, ctx: &egui::Context, key: &str, usual: Option<f64>, s: &Sheet) -> Option<Tell> {
        if self.session.samples().is_empty() || s.sample >= self.session.samples().len() {
            return None;
        }
        let tool = self.tells.tool;
        if matches!(tool, "run_dim_reduction" | "run_clustering") && self.disc.sel.len() != self.session.samples().len() {
            self.poll_jobs(); // which samples the map's screen has ticked
        }
        let field = |k: &str| s.extra.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(super::sheet_more::number)));
        let word = |k: &str| s.extra.get(k).and_then(Json::as_str).unwrap_or_default().to_string();
        let v = field(key).or(usual);
        let (si, path) = (s.sample, s.pop.clone());
        let first = |k: &str| s.extra.get(k).and_then(Json::as_arr).and_then(|a| a.first()).and_then(Json::as_str).map(str::to_string);
        match key {
            "x_min" | "x_max" | "x" | "y_min" | "y_max" | "y" | "low_percentile" | "high_percentile" | "percentile" if matches!(tool, "create_gate" | "edit_gate") => {
                let up = key.starts_with('y');
                let (chan, inside) = if tool == "create_gate" {
                    (word(if up { "y_channel" } else { "x_channel" }), path)
                } else {
                    let g = self.told_node(si, &path).and_then(|n| self.session.gate_of(si, n))?;
                    (if up { g.y_chan? } else { g.x_chan }, path[..path.len().saturating_sub(1)].to_vec())
                };
                if key.ends_with("percentile") {
                    let v = v.filter(|v| (0.0..=100.0).contains(v))?;
                    let sorted = self.told_column(ctx, si, &inside, &chan)?.1;
                    if sorted.is_empty() {
                        return None;
                    }
                    let at = stats::percentile_sorted(&sorted, v);
                    let mut t = self.tell_cut(ctx, si, &inside, &chan, Some(at), key == "high_percentile")?;
                    (t.axis, t.say) = (None, vec![(format!("Falls at {}.", num(at)), false)]);
                    return Some(t);
                }
                self.tell_cut(ctx, si, &inside, &chan, v, key.ends_with("max"))
            }
            // the last of the edges: what they make together
            "apply_to" if tool == "create_gate" => {
                let kind = word("type");
                if !(kind.is_empty() || kind == "rectangle" || kind == "interval") {
                    return None;
                }
                let y = if kind == "interval" { String::new() } else { word("y_channel") };
                self.tell_edges(ctx, si, &path, &word("x_channel"), &y, ["x_min", "x_max", "y_min", "y_max"].map(field))
            }
            "threshold" if tool == "analyze_titration" => self.tell_cut_as(ctx, si, &path, &word("channel"), v, Side::Over),
            "events_per_sample" | "cells_per_sample" | "cells_per_file" => {
                let samples = self.asked_samples(s);
                // more samples go on the map with the population it was made of
                let path = match (tool, &self.disc.emb) {
                    ("add_to_map", Some(e)) => e.input.request.restrict.clone(),
                    _ => path,
                };
                let v = if tool == "add_to_map" { v.or(self.disc.emb.as_ref().map(|e| e.input.request.per_sample as f64)) } else if matches!(tool, "run_dim_reduction" | "run_clustering") { v.or(Some(self.disc.per_sample as f64)) } else { v };
                self.tell_cells(ctx, &samples, &path, v)
            }
            "n_neighbors" | "perplexity" if tool == "run_dim_reduction" => {
                let samples = self.asked_samples(s);
                let per = field("events_per_sample").unwrap_or(self.disc.per_sample as f64);
                self.tell_near(ctx, &samples, &path, per, v?)
            }
            "test" if tool == "compare_groups" && word("test") != "parametric" && !["subjects", "subject_keyword", "strata"].iter().any(|k| s.extra.contains_key(k)) => {
                self.tell_ranks(&self.asked_groups(s), s.extra.get("paired").and_then(Json::as_bool).unwrap_or(false), 0.05)
            }
            "permutations" if !["covariates", "strata"].iter().any(|k| s.extra.contains_key(k)) => self.tell_shuffles(&self.asked_groups(s), v?),
            "cofactor" => {
                let chan = first("markers").or_else(|| first("channels")).or_else(|| self.disc.features.iter().find(|f| f.1).map(|f| f.0.clone())).or_else(|| self.session.sample(si).channels.iter().find(|c| self.session.marker(c).is_some()).cloned())?;
                self.tell_cofactor(ctx, si, &path, &chan, v?)
            }
            "min_peak_share" => self.tell_peaks(ctx, si, &path, &first("channels")?, v?),
            "mad" if tool == "run_qc" => {
                let of = self.asked_samples(s).first().copied()?;
                let usual = sf_core::peacoqc::Options::default();
                let opt = sf_core::peacoqc::Options {
                    mad: v?,
                    consecutive_bins: field("consecutive_bins").map_or(usual.consecutive_bins, |c| c as usize),
                    events_per_bin: field("events_per_bin").map(|e| e as usize),
                    isolation_tree: s.extra.get("isolation_tree").and_then(Json::as_bool).unwrap_or(true),
                    it_limit: field("it_limit").unwrap_or(usual.it_limit),
                    ..usual
                };
                self.tell_cleaning(ctx, of, opt)
            }
            "event" => self.tell_event(ctx, si, v?),
            "mask" => {
                let dark: Vec<String> = s.extra.get("dark_channels").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(str::to_string).collect();
                self.tell_mask(ctx, si, &path, &dark, v)
            }
            "doses" => {
                let c = s.extra.get("doses")?.get("column").and_then(Json::as_str)?.to_string();
                // the samples chosen for the curve, without the two kinds of controls
                let list = |k: &str| -> Vec<usize> { s.extra.get(k).and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_f64).map(|x| x as usize).collect() };
                let (on, off) = (list("samples"), [list("positive_controls"), list("negative_controls")].concat());
                let d: Vec<f64> = (0..self.session.samples().len()).filter(|i| (on.is_empty() || on.contains(i)) && !off.contains(i)).filter_map(|i| self.fact(i, &c)).filter_map(|t| super::sheet_more::number(&t)).collect();
                self.tell_doses(&d)
            }
            _ => None,
        }
    }

    fn asked_groups(&self, s: &Sheet) -> Vec<usize> {
        self.asked_members(s, "groups").iter().map(Vec::len).collect()
    }

    /// The samples of each group chosen in a setting.
    fn asked_members(&self, s: &Sheet, key: &str) -> Vec<Vec<usize>> {
        let Some(g) = s.extra.get(key) else { return vec![] };
        let sets = self.split_by(g.get("by").and_then(Json::as_str).unwrap_or_default());
        g.get("on").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).filter_map(|n| sets.iter().find(|x| x.0 == n)).map(|x| x.1.clone()).collect()
    }

    /// The share of the window's population in a sample, as a bar beside the sample's name; the odd ones in the
    /// warning colour. `None` when there is no such share.
    pub(super) fn sample_shares(&mut self, ctx: &egui::Context) -> Vec<(Option<f64>, bool)> {
        let path = self.tells.pop.clone();
        let n = self.session.samples().len();
        if path.is_empty() || n < 2 {
            return vec![(None, false); n];
        }
        let v: Vec<Option<f64>> = (0..n).map(|s| self.share_in(ctx, s, &path).map(|x| x.0)).collect();
        let known: Vec<(usize, f64)> = v.iter().enumerate().filter_map(|(i, x)| x.map(|x| (i, x))).collect();
        let odd = if known.len() == n { super::linked::odd_samples(&known) } else { vec![] };
        v.into_iter().enumerate().map(|(i, x)| (x, odd.contains(&i))).collect()
    }
}

/// p-values and doses: two digits are enough.
fn num3(v: f64) -> String {
    if v >= 100.0 {
        return num(v);
    }
    let places = if v <= 0.0 { 0 } else { (1 - v.log10().floor() as i32).clamp(0, 9) as usize };
    let t = format!("{v:.places$}");
    if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t }
}

/// 150 stretches of the run (of its time, where the file has one): events, and events removed.
fn stretches(c: &sf_core::peacoqc::Cleaned, time: Option<&[f32]>) -> Cleaned {
    const N: usize = 150;
    let n = c.keep.len();
    let ends = time.map(|t| t.iter().filter(|x| x.is_finite()).fold((f32::MAX, f32::MIN), |a, x| (a.0.min(*x), a.1.max(*x)))).filter(|e| e.1 > e.0);
    let (mut all, mut gone) = (vec![0; N], vec![0; N]);
    for (i, keep) in c.keep.iter().enumerate() {
        let f = match (ends, time) {
            (Some((a, b)), Some(t)) => ((t[i] - a) / (b - a)) as f64,
            _ => i as f64 / n as f64,
        };
        let k = ((f * N as f64) as usize).min(N - 1);
        all[k] += 1;
        gone[k] += !keep as usize;
    }
    Cleaned { all, gone, pct: c.removed_pct(), per_bin: c.events_per_bin }
}

/// A bar beside a sample's name.
pub(super) fn share_bar(ui: &mut egui::Ui, share: Option<f64>, odd: bool, most: f64) {
    let Some(v) = share else { return };
    let (r, _) = ui.allocate_exact_size(Vec2::new(60.0, 14.0), Sense::hover());
    let w = if most > 0.0 { (v / most) as f32 * r.width() } else { 0.0 };
    ui.painter().rect_filled(Rect::from_min_size(Pos2::new(r.left(), r.center().y - 3.5), Vec2::new(w.max(1.0), 7.0)), 1.0, if odd { theme::warn() } else { theme::muted().gamma_multiply(0.6) });
    ui.label(RichText::new(format!("{}%", pct(v))).size(11.0).color(if odd { theme::warn() } else { theme::muted() }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_and_its_value_say_the_same_on_every_axis() {
        for (a, v) in [(Axis::Log(5.0, 400.0), 30.0), (Axis::Root(0.0, 36000.0), 5000.0), (Axis::Tail, 99.5), (Axis::Scale(ScaleSpec::Linear { min: 0.0, max: 1000.0 }, 0.0, 1.0), 250.0)] {
            let back = a.value(a.at(v).unwrap()).unwrap();
            assert!((back - v).abs() <= v * 0.01, "{v} came back as {back}");
        }
        assert!(Axis::Tail.at(100.0).is_some_and(|x| x == 1.0));
    }

    #[test]
    fn a_press_on_the_picture_puts_the_number_there() {
        let t = Tell { draw: Some(Box::new(|_, _| {})), high: 40.0, axis: Some(Axis::Root(0.0, 10_000.0)), line: Some(0.2), say: vec![] };
        let ctx = egui::Context::default();
        let (mut got, mut left) = (None, 0.0);
        for (k, down) in [(0, None), (1, Some(true)), (2, Some(false))] {
            let at = Pos2::new(left + 150.0, 20.0);
            let mut events = vec![egui::Event::PointerMoved(at)];
            if let Some(pressed) = down {
                events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            }
            let _ = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 200.0))), time: Some(k as f64 * 0.05), events, ..Default::default() }, |c| {
                egui::CentralPanel::default().show(c, |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    left = ui.min_rect().left();
                    got = show(ui, &t, 0.0).or(got);
                });
            });
        }
        // halfway along a square-root axis lies a quarter of the most
        assert!((got.unwrap() - 2500.0_f64).abs() < 60.0, "{got:?}");
    }

    #[test]
    fn the_smallest_p_is_the_exact_tests_own() {
        assert_eq!(least_p(3, 3), 0.1);
        for (a, b) in [(3usize, 3usize), (4, 4), (3, 5)] {
            let (x, y): (Vec<f64>, Vec<f64>) = ((0..a).map(|i| i as f64).collect(), (0..b).map(|i| 100.0 + i as f64).collect());
            let p = sf_core::htest::mann_whitney_u(&x, &y).unwrap().p;
            assert!((p - least_p(a, b)).abs() < 1e-9, "{a} against {b}: {p}");
        }
        assert_eq!((ways(6, 3), ways(24, 12)), (20.0, 2_704_156.0));
        assert_eq!((num3(0.1), num3(0.000999), num3(3.0), num3(0.05)), ("0.1".into(), "0.001".into(), "3".into(), "0.05".into()));
    }

    #[test]
    fn a_control_tube_is_found_by_its_own_marker_only() {
        assert!(names("FMO CD25_Unmixed.fcs", "CD25") && names("fmo-hla-dr.fcs", "HLA-DR"));
        assert!(!names("FMO CD25_Unmixed.fcs", "CD2") && !names("FMO CD25", ""));
    }
}
