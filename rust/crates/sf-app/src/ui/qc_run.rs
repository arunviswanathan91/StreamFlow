//! The run as one instrument: every chart of the QC screen shares one time axis, one pointer line and one zoom, and
//! everything worked out for a file stays until that file's events change. The work runs beside the interface.

use super::assistant_qc::{clean_sample, qc_trace, QcTrace, CLEAN_METHODS};
use super::assistant_tools::{fmt_count, fmt_val};
use super::qc_rule::rule_name;
use super::qc_view::{removed_fill, QC_PASS};
use super::{theme, App};
use crate::density::{bin, render_kind, PlotKind, PlotStyle, Range};
use crate::jobs::{self, Job};
use crate::qc_compare::BeforeAfter;
use crate::sample::LoadedSample;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use sf_core::scale::ScaleSpec;

type R<T> = Result<T, String>;

/// The names' column left of every chart, and the values' column right of it: charts under one another line up.
pub(super) const LEFT: f32 = 118.0;
pub(super) const RIGHT: f32 = 78.0;
/// StreamFLOW QC first, then the published ones (indices into `CLEAN_METHODS`).
pub(super) const ORDER: [usize; 6] = [4, 0, 1, 2, 3, SCORE];
/// The score's own rule: events off scale and flagged flow-rate slices (`fcs_diag::qc_score`).
pub(crate) const SCORE: usize = 5;
/// Pictures kept for the before-and-after figure.
const FIGURES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Work {
    /// The run as acquired, with the flow-rate slices the ESD test flags.
    Look,
    Clean(usize),
    Figure(usize, String, String),
}

enum Done {
    Look(QcTrace),
    Clean(Cleaned),
    Figure(crate::raster::Raster, BeforeAfter),
}

#[derive(Debug, Clone)]
pub(crate) struct Cleaned {
    pub keep: Vec<bool>,
    pub detail: String,
    pub trace: QcTrace,
}

impl Cleaned {
    pub fn gone(&self) -> usize {
        self.keep.iter().filter(|k| !**k).count()
    }
}

/// What the charts share between them: the stretch of the run shown, and where the pointer is on it.
#[derive(Default, Clone)]
pub(super) struct View {
    pub span: Option<(f64, f64)>,
    /// The pointer's time as of the last frame, and as of this one.
    pub at: Option<f64>,
    next: Option<f64>,
    drag: Option<f64>,
}

#[derive(Default)]
pub(crate) struct Runs {
    looks: HashMap<u64, R<Rc<QcTrace>>>,
    cleaned: HashMap<(u64, usize), R<Rc<Cleaned>>>,
    figures: Vec<((u64, Work), R<(TextureHandle, Rc<BeforeAfter>)>)>,
    rates: HashMap<u64, Rc<Vec<f32>>>,
    rate_pass: u64,
    worst: HashMap<u64, Option<(String, f64)>>,
    queue: VecDeque<(u64, Work)>,
    job: Option<(u64, Work, Job<Done>)>,
    /// Make the QC pass population in every file once each is cleaned by its rule.
    pub make_all: bool,
    pub(super) view: View,
    /// The file the zoom belongs to.
    view_of: u64,
    /// The channel drawn against time (Score view).
    pub y_chan: Option<String>,
    points: Vec<(u64, Rc<Vec<(f64, f64, f64)>>)>,
    fields: HashMap<&'static str, (u64, TextureHandle)>,
}

impl Runs {
    /// The stretch of the run the charts show (None: all of it).
    #[cfg(test)]
    pub(crate) fn span(&self) -> Option<(f64, f64)> {
        self.view.span
    }

    pub(super) fn waits(&self, id: u64, m: usize) -> bool {
        self.queue.iter().any(|x| x.0 == id && x.1 == Work::Clean(m))
    }
}

/// One file's events as they are now: compensating, unmixing or editing them gives another number, gating does not.
pub(crate) fn run_id(s: &LoadedSample) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&s.name, s.n_events, &s.channels).hash(&mut h);
    let step = (s.events.len() / 499).max(1) | 1;
    s.events.iter().step_by(step).for_each(|v| v.to_bits().hash(&mut h));
    if let Some(c) = &s.comp {
        c.spill.iter().for_each(|v| v.to_bits().hash(&mut h));
    }
    h.finish()
}

fn look(s: &LoadedSample) -> QcTrace {
    let keep = match crate::fcs_diag::flow_rate_esd(s) {
        Some(r) => crate::fcs_diag::esd_flagged_events(s, &r).into_iter().map(|b| !b).collect(),
        None => vec![true; s.n_events],
    };
    qc_trace(s, &keep, 300)
}

fn clean(s: &LoadedSample, m: usize) -> R<Cleaned> {
    let (keep, detail) = if m == SCORE {
        let q = crate::fcs_diag::qc_score(s);
        (q.keep, format!("score {:.0}: {:.2}% off scale on a detector, {:.2}% in flagged flow-rate slices", q.score, 100.0 * q.margin, 100.0 * q.flow))
    } else {
        clean_sample(s, CLEAN_METHODS[m].0, false)?
    };
    let trace = qc_trace(s, &keep, 300);
    Ok(Cleaned { keep, detail, trace })
}

impl App {
    fn qc_index(&self, id: u64) -> Option<usize> {
        self.session.samples().iter().position(|s| run_id(s) == id)
    }

    pub(crate) fn qc_cleaned(&self, si: usize, m: usize) -> Option<&R<Rc<Cleaned>>> {
        self.qc.runs_kept.cleaned.get(&(run_id(self.session.samples().get(si)?), m))
    }

    /// Clean now, on this thread (the command line and tests).
    pub(crate) fn qc_clean_now(&mut self, si: usize, m: usize) {
        let s = self.session.sample(si);
        let (id, r) = (run_id(s), clean(s, m).map(Rc::new));
        self.qc.runs_kept.cleaned.insert((id, m), r);
    }

    pub(super) fn qc_has(&self, id: u64, w: &Work) -> bool {
        let q = &self.qc.runs_kept;
        match w {
            Work::Look => q.looks.contains_key(&id),
            Work::Clean(m) => q.cleaned.contains_key(&(id, *m)),
            Work::Figure(..) => q.figures.iter().any(|f| f.0 .0 == id && f.0 .1 == *w),
        }
    }

    pub(super) fn qc_doing(&self, id: u64, w: &Work) -> bool {
        self.qc.runs_kept.job.as_ref().is_some_and(|j| j.0 == id && j.1 == *w)
    }

    /// Ask for a piece of work: nothing happens when it is there already, or on its way.
    pub(super) fn qc_want(&mut self, id: u64, w: Work, first: bool) {
        if self.qc_has(id, &w) || self.qc_doing(id, &w) {
            return;
        }
        let q = &mut self.qc.runs_kept.queue;
        if first {
            q.retain(|x| !(x.0 == id && x.1 == w));
            q.push_front((id, w));
        } else if !q.iter().any(|x| x.0 == id && x.1 == w) {
            q.push_back((id, w));
        }
    }

    /// Take in what is finished and start the next piece; one at a time, so that the computer stays usable.
    pub(super) fn qc_step(&mut self, ctx: &egui::Context) {
        if let Some((id, w, mut job)) = self.qc.runs_kept.job.take() {
            match job.poll() {
                None => self.qc.runs_kept.job = Some((id, w, job)),
                Some(r) => {
                    let q = &mut self.qc.runs_kept;
                    match (w, r) {
                        (Work::Look, Ok(Done::Look(t))) => {
                            q.looks.insert(id, Ok(Rc::new(t)));
                        }
                        (Work::Clean(m), Ok(Done::Clean(c))) => {
                            q.cleaned.insert((id, m), Ok(Rc::new(c)));
                        }
                        (w @ Work::Figure(..), Ok(Done::Figure(pic, ba))) => {
                            let tex = super::picture::texture(ctx, "qc-ba", egui::ColorImage::from_rgba_unmultiplied([pic.width as usize, pic.height as usize], &pic.rgba), TextureOptions::LINEAR);
                            q.figures.push(((id, w), Ok((tex, Rc::new(ba)))));
                            if q.figures.len() > FIGURES {
                                let _old = q.figures.remove(0);
                            }
                        }
                        (Work::Look, Err(e)) => {
                            q.looks.insert(id, Err(e));
                        }
                        (Work::Clean(m), Err(e)) => {
                            q.cleaned.insert((id, m), Err(e));
                        }
                        (w, Err(e)) => q.figures.push(((id, w), Err(e))),
                        _ => {}
                    }
                }
            }
        }
        while self.qc.runs_kept.job.is_none() {
            let Some((id, w)) = self.qc.runs_kept.queue.pop_front() else { break };
            let Some(si) = self.qc_index(id).filter(|_| !self.qc_has(id, &w)) else { continue };
            let s = self.session.sample(si).clone();
            let job = match w.clone() {
                Work::Look => jobs::spawn("Reading the run", move || Ok(Done::Look(look(&s)))),
                Work::Clean(m) => jobs::spawn(rule_name(m), move || clean(&s, m).map(Done::Clean)),
                Work::Figure(m, x, y) => {
                    let Some(Ok(c)) = self.qc.runs_kept.cleaned.get(&(id, m)) else { continue };
                    let keep = c.keep.clone();
                    jobs::spawn("Before and after", move || {
                        let title = format!("{} · {} · before and after cleaning", s.name.trim_end_matches(".fcs"), rule_name(m));
                        let ba = crate::qc_compare::before_after(&s, &keep, Some((x.as_str(), y.as_str())), &title, 12)?;
                        let pic = crate::raster::rasterize(&ba.figure, 110.0, false)?;
                        Ok(Done::Figure(pic, ba))
                    })
                }
            };
            self.qc.runs_kept.job = Some((id, w, job));
        }
        if self.qc.runs_kept.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
        self.qc_make_all();
        // what belongs to files that are gone, or to events that changed
        let q = &mut self.qc.runs_kept;
        if q.cleaned.len() + q.looks.len() + q.rates.len() > 0 {
            let ids: Vec<u64> = self.session.samples().iter().map(run_id).collect();
            q.cleaned.retain(|k, _| ids.contains(&k.0));
            q.looks.retain(|k, _| ids.contains(k));
            q.rates.retain(|k, _| ids.contains(k));
            q.worst.retain(|k, _| ids.contains(k));
            q.figures.retain(|f| ids.contains(&f.0 .0));
        }
    }

    /// Nothing is running and nothing waits.
    pub(crate) fn qc_idle(&self) -> bool {
        self.qc.runs_kept.job.is_none() && self.qc.runs_kept.queue.is_empty()
    }

    /// Once every file is cleaned by its rule: its QC pass population in each of them.
    fn qc_make_all(&mut self) {
        if !self.qc.runs_kept.make_all {
            return;
        }
        let ids: Vec<u64> = self.session.samples().iter().map(run_id).collect();
        let rules: Vec<usize> = (0..ids.len()).map(|s| self.qc_rule_of(s)).collect();
        let missing: Vec<(u64, usize)> = ids.iter().copied().zip(rules.iter().copied()).filter(|k| !self.qc.runs_kept.cleaned.contains_key(k)).collect();
        if !missing.is_empty() {
            // also a file added, or compensated, meanwhile
            missing.into_iter().for_each(|(id, m)| self.qc_want(id, Work::Clean(m), false));
            return;
        }
        self.qc.runs_kept.make_all = false;
        let (mut made, mut not) = (0, Vec::new());
        self.session.begin_step();
        for (si, k) in ids.iter().copied().zip(rules.iter().copied()).enumerate() {
            let done = match self.qc.runs_kept.cleaned[&k].clone() {
                Ok(c) => self.put_qc_pass(si, &c.keep, QC_PASS, rule_name(k.1)),
                Err(e) => Err(e),
            };
            match done {
                Ok(()) => made += 1,
                Err(e) => not.push(format!("{}: {e}", self.short_sample(si))),
            }
        }
        self.session.close_step();
        let own = rules.iter().filter(|m| **m != self.qc.rule).count();
        self.status = format!("'{QC_PASS}' made in {made} of {} files by {}{}.{}", ids.len(), rule_name(self.qc.rule), if own > 0 { format!(", {own} by their own rule") } else { String::new() }, if not.is_empty() { String::new() } else { format!(" Not made: {}.", not.join("; ")) });
        self.qc.note = Some((None, self.status.clone()));
    }

    /// Forget what is waiting (what is running is finished and kept).
    pub(super) fn qc_stop(&mut self) {
        self.qc.runs_kept.make_all = false;
        self.qc.runs_kept.queue.clear();
    }

    /// Cleanings of files the user has already left are not started, except those the comparison of the rules needs.
    pub(super) fn qc_only(&mut self, id: u64) {
        let known = &self.qc.known;
        self.qc.runs_kept.queue.retain(|x| x.0 == id || (known.contains(&x.0) && matches!(x.1, Work::Clean(_))));
    }

    /// The run as acquired, once it is worked out.
    pub(super) fn qc_look(&mut self, id: u64) -> Option<R<Rc<QcTrace>>> {
        self.qc_want(id, Work::Look, true);
        self.qc.runs_kept.looks.get(&id).cloned()
    }

    pub(super) fn qc_figure(&mut self, id: u64, w: Work) -> Option<R<(TextureHandle, Rc<BeforeAfter>)>> {
        self.qc_want(id, w.clone(), false);
        self.qc.runs_kept.figures.iter().find(|f| f.0 .0 == id && f.0 .1 == w).map(|f| f.1.clone())
    }

    /// Events per slice over the run, for the small line in the Files list.
    pub(super) fn qc_rate_line(&mut self, ctx: &egui::Context, si: usize, id: u64) -> Option<Rc<Vec<f32>>> {
        if let Some(v) = self.qc.runs_kept.rates.get(&id) {
            return Some(v.clone());
        }
        // one file per frame, so that a long list does not hold the window up
        let pass = ctx.cumulative_pass_nr();
        if self.qc.runs_kept.rate_pass == pass {
            ctx.request_repaint();
            return None;
        }
        self.qc.runs_kept.rate_pass = pass;
        let v = crate::fcs_diag::flow_rate(self.session.sample(si), 60).map_or(Vec::new(), |r| {
            // the first and last slice are partial
            let inner = r.counts.get(1..r.counts.len().saturating_sub(1)).unwrap_or(&[]);
            let top = inner.iter().copied().max().unwrap_or(1).max(1) as f32;
            inner.iter().map(|&c| c as f32 / top).collect()
        });
        let v = Rc::new(v);
        self.qc.runs_kept.rates.insert(id, v.clone());
        Some(v)
    }

    /// The channel with the most events at its top, and their share.
    pub(super) fn qc_worst(&mut self, si: usize, id: u64) -> Option<(String, f64)> {
        if let Some(w) = self.qc.runs_kept.worst.get(&id) {
            return w.clone();
        }
        let s = self.session.sample(si);
        let w = (0..s.n_base)
            .filter(|&c| !s.channels[c].to_ascii_uppercase().contains("TIME"))
            .map(|c| (s.channels[c].clone(), crate::fcs_diag::saturated_fraction(s, c)))
            .filter(|x| x.1 > 0.0)
            .max_by(|a, b| a.1.total_cmp(&b.1));
        self.qc.runs_kept.worst.insert(id, w.clone());
        w
    }

    /// The view the charts of file `id` share, taken for this frame; give it back with [`Self::qc_put_view`].
    pub(super) fn qc_take_view(&mut self, id: u64) -> View {
        if self.qc.runs_kept.view_of != id {
            self.qc.runs_kept.view_of = id;
            self.qc.runs_kept.view = View::default();
        }
        std::mem::take(&mut self.qc.runs_kept.view)
    }

    pub(super) fn qc_put_view(&mut self, ctx: &egui::Context, mut v: View) {
        if v.next != v.at {
            ctx.request_repaint(); // the charts above the one pointed at follow in the next frame
        }
        v.at = v.next.take();
        if v.span.is_some() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            v.span = None;
        }
        if !ctx.input(|i| i.pointer.any_down()) {
            v.drag = None;
        }
        self.qc.runs_kept.view = v;
    }

    /// Every event of one file on two channels, on their usual scales, with its place in the run.
    fn qc_points(&mut self, si: usize, id: u64, x: &str, y: &str) -> R<(u64, Rc<Vec<(f64, f64, f64)>>)> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let (sx, sy) = (self.session.default_scale_of(si, x), self.session.default_scale_of(si, y));
        (id, x, y, sx.to_text(), sy.to_text()).hash(&mut h);
        let key = h.finish();
        if let Some(p) = self.qc.runs_kept.points.iter().find(|p| p.0 == key) {
            return Ok((key, p.1.clone()));
        }
        let s = self.session.sample(si);
        let at = |c: &str| s.channel_index(c).ok_or_else(|| format!("this file has no channel {c}"));
        let (cx, cy, d) = (at(x)?, at(y)?, s.channels.len());
        let (tx, ty) = (sx.build()?, sy.build()?);
        let (pos, _) = super::assistant_qc::qc_positions(s);
        let v: Vec<_> = (0..s.n_events).map(|i| (tx.forward(f64::from(s.events[i * d + cx])), ty.forward(f64::from(s.events[i * d + cy])), pos[i])).collect();
        let v = Rc::new(v);
        let kept = &mut self.qc.runs_kept.points;
        kept.push((key, v.clone()));
        if kept.len() > 2 {
            kept.remove(0);
        }
        Ok((key, v))
    }

    /// One plot of the app's usual kind (its field, colours and axes), drawn live at `rect`.
    #[allow(clippy::too_many_arguments)]
    fn qc_field(&mut self, ui: &egui::Ui, name: &'static str, key: u64, rect: Rect, range: Range, scales: (&ScaleSpec, &ScaleSpec), x_ticks: bool, pts: impl Iterator<Item = (f64, f64)>) {
        let p = ui.painter();
        p.rect_filled(rect, 0.0, Color32::WHITE); // as every graph, in both themes
        let (w, h) = (((rect.width() / 2.0) as usize / 8 * 8).clamp(64, 640), ((rect.height() / 2.0) as usize / 8 * 8).clamp(64, 512));
        let mut hs = std::collections::hash_map::DefaultHasher::new();
        (key, w, h, theme::is_dark(), [range.x0, range.x1, range.y0, range.y1].map(f64::to_bits)).hash(&mut hs);
        let k = hs.finish();
        if self.qc.runs_kept.fields.get(name).map(|f| f.0) != Some(k) {
            let g = bin(pts, range, w, h);
            let px: Vec<Color32> = render_kind(&g, PlotKind::Pseudocolor, &PlotStyle::default()).into_iter().map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])).collect();
            let tex = super::picture::texture(ui.ctx(), name, egui::ColorImage { size: [w, h], pixels: px }, TextureOptions::NEAREST);
            self.qc.runs_kept.fields.insert(name, (k, tex));
        }
        p.image(self.qc.runs_kept.fields[name].1.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        let axis = Stroke::new(1.0_f32, theme::plot_axis());
        p.rect_stroke(rect, 0.0, axis);
        let small = FontId::proportional(10.0);
        let mut last = f32::INFINITY;
        for t in crate::axis::ticks(scales.1, range.y0, range.y1).iter().filter(|t| t.major) {
            let y = rect.bottom() - ((t.pos - range.y0) / (range.y1 - range.y0)) as f32 * rect.height();
            if last - y > 12.0 {
                p.line_segment([Pos2::new(rect.left() - 3.0, y), Pos2::new(rect.left(), y)], axis);
                p.text(Pos2::new(rect.left() - 5.0, y), Align2::RIGHT_CENTER, &t.label, small.clone(), theme::muted());
                last = y;
            }
        }
        if x_ticks {
            let mut last = f32::NEG_INFINITY;
            for t in crate::axis::ticks(scales.0, range.x0, range.x1).iter().filter(|t| t.major) {
                let x = rect.left() + ((t.pos - range.x0) / (range.x1 - range.x0)) as f32 * rect.width();
                if x - last > 34.0 {
                    p.line_segment([Pos2::new(x, rect.bottom()), Pos2::new(x, rect.bottom() + 3.0)], axis);
                    p.text(Pos2::new(x, rect.bottom() + 4.0), Align2::CENTER_TOP, &t.label, small.clone(), theme::muted());
                    last = x;
                }
            }
        }
    }

    /// Every event of the run on one channel against time, on the time axis of the charts above it.
    pub(super) fn qc_over_time(&mut self, ui: &mut egui::Ui, si: usize, id: u64, chan: &str, t: &QcTrace, v: &mut View) {
        let (whole, plot) = room(ui, 220.0, 16.0);
        let (key, pts) = match self.qc_points(si, id, chan, chan) {
            Ok(p) => p,
            Err(e) => return theme::caption(ui, e),
        };
        let (lo, hi) = pts.iter().map(|q| q.1).filter(|y| y.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |a, y| (a.0.min(y), a.1.max(y)));
        // the few lowest events do not press all others into a corner
        let mut few: Vec<f64> = pts.iter().step_by((pts.len() / 4000).max(1)).map(|q| q.1).filter(|y| y.is_finite()).collect();
        few.sort_unstable_by(f64::total_cmp);
        let low = few.get(few.len() / 500).copied().unwrap_or(lo).max(lo);
        if !(hi > low) {
            return theme::caption(ui, "Every event has the same value on this channel.");
        }
        let (x0, x1) = domain(t, v);
        let pad = 0.02 * (hi - low);
        let range = Range { x0, x1, y0: low - pad, y1: hi + pad };
        let scale = self.session.default_scale_of(si, chan);
        let font = FontId::proportional(12.0);
        ui.painter().text(whole.left_top(), Align2::LEFT_TOP, theme::elide_middle(ui, chan, &font, LEFT - 44.0), font.clone(), theme::text());
        self.qc_field(ui, "qc-time", key, plot, range, (&scale, &scale), false, pts.iter().map(|q| (q.2, q.1)));
        time_axis(ui, plot, t, (x0, x1));
        pointing(ui, plot, "qc-time", t, v);
        marks(ui, plot, t, v, Color32::from_gray(30));
    }

    /// Everything, what is kept and what is removed on two channels; a zoom shows the cells of that stretch, and the
    /// cells of the moment pointed at light up.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn qc_cells(&mut self, ui: &mut egui::Ui, si: usize, id: u64, m: usize, c: &Cleaned, x: &str, y: &str, v: &View) {
        let (key, pts) = match self.qc_points(si, id, x, y) {
            Ok(p) => p,
            Err(e) => return theme::caption(ui, e),
        };
        let mut r = Range { x0: f64::INFINITY, x1: f64::NEG_INFINITY, y0: f64::INFINITY, y1: f64::NEG_INFINITY };
        for q in pts.iter().filter(|q| q.0.is_finite() && q.1.is_finite()) {
            r = Range { x0: r.x0.min(q.0), x1: r.x1.max(q.0), y0: r.y0.min(q.1), y1: r.y1.max(q.1) };
        }
        if !r.is_valid() {
            return theme::caption(ui, "These two channels hold no spread to draw.");
        }
        let (dx, dy) = (0.02 * (r.x1 - r.x0), 0.02 * (r.y1 - r.y0));
        let r = Range { x0: r.x0 - dx, x1: r.x1 + dx, y0: r.y0 - dy, y1: r.y1 + dy };
        let (sx, sy) = (self.session.default_scale_of(si, x), self.session.default_scale_of(si, y));
        let (x0, x1) = domain(&c.trace, v);
        let whole = v.span.is_none();
        let inside = |q: &(f64, f64, f64)| whole || (q.2 >= x0 && q.2 <= x1);
        let gap = 52.0;
        let side = ((ui.available_width() - 3.0 * gap) / 3.0).clamp(120.0, 300.0).floor();
        let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), side + 40.0), Sense::hover());
        super::picture::here(ui, "qc kept and removed", "Kept and removed events", area);
        // the moment pointed at: one stretch of the trace
        let half = 0.5 * step(&c.trace);
        let now: Vec<usize> = v.at.map_or(Vec::new(), |a| (0..pts.len()).filter(|&i| (pts[i].2 - a).abs() <= half).collect());
        let mut hs = std::collections::hash_map::DefaultHasher::new();
        (key, m, x0.to_bits(), x1.to_bits(), whole).hash(&mut hs);
        let key = hs.finish();
        for (k, (tex, title)) in [("qc-all", "Everything"), ("qc-kept", "Kept"), ("qc-gone", "Removed")].into_iter().enumerate() {
            let rect = Rect::from_min_size(Pos2::new(area.left() + gap + k as f32 * (side + gap), area.top() + 18.0), Vec2::splat(side));
            let mine = |i: usize| k == 0 || c.keep[i] == (k == 1);
            let n = (0..pts.len()).filter(|&i| mine(i) && inside(&pts[i])).count();
            let font = FontId::proportional(12.0);
            let p = ui.painter().clone();
            p.text(Pos2::new(rect.left(), area.top()), Align2::LEFT_TOP, title, font.clone(), theme::text());
            p.text(Pos2::new(rect.right(), area.top()), Align2::RIGHT_TOP, fmt_count(n), font.clone(), theme::muted());
            self.qc_field(ui, tex, key ^ k as u64, rect, r, (&sx, &sy), true, (0..pts.len()).filter(|&i| mine(i) && inside(&pts[i])).map(|i| (pts[i].0, pts[i].1)));
            let ink = Color32::from_rgb(0xD0, 0x10, 0x10);
            for &i in now.iter().filter(|&&i| mine(i)).step_by(now.len() / 1500 + 1) {
                let q = Pos2::new(rect.left() + ((pts[i].0 - r.x0) / (r.x1 - r.x0)) as f32 * side, rect.bottom() - ((pts[i].1 - r.y0) / (r.y1 - r.y0)) as f32 * side);
                if rect.contains(q) {
                    p.rect_filled(Rect::from_center_size(q, Vec2::splat(2.5)), 0.0, ink);
                }
            }
        }
        let run = if whole { "the whole run".to_string() } else { format!("{} to {}", moment(&c.trace, x0), moment(&c.trace, x1)) };
        let t = match v.at {
            Some(a) => format!("{run} · red: the {} events at {}", fmt_count(now.len()), moment(&c.trace, a)),
            None => format!("{run} · point at a moment in a chart above to see its cells here"),
        };
        ui.add(egui::Label::new(egui::RichText::new(format!("X {x}, Y {y} · {t}")).size(11.5).color(theme::muted())).truncate());
    }
}

/// A time (or an event's number) in words.
pub(super) fn moment(t: &QcTrace, x: f64) -> String {
    if t.seconds {
        format!("{x:.1} s")
    } else {
        format!("event {}", fmt_count(x.max(0.0) as usize))
    }
}

fn step(t: &QcTrace) -> f64 {
    if t.x.len() < 2 {
        1.0
    } else {
        (t.x[t.x.len() - 1] - t.x[0]) / (t.x.len() - 1) as f64
    }
}

/// The part of the run shown.
fn domain(t: &QcTrace, v: &View) -> (f64, f64) {
    let half = 0.5 * step(t);
    v.span.unwrap_or((t.x.first().copied().unwrap_or(0.0) - half, t.x.last().copied().unwrap_or(1.0) + half))
}

/// The room of one chart: all of it, and the plot between the two columns.
fn room(ui: &mut egui::Ui, h: f32, below: f32) -> (Rect, Rect) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h + below), Sense::hover());
    super::picture::here(ui, "qc row", "QC", r);
    (r, Rect::from_min_max(Pos2::new(r.left() + LEFT, r.top()), Pos2::new((r.right() - RIGHT).max(r.left() + LEFT + 40.0), r.top() + h)))
}

fn time_axis(ui: &egui::Ui, plot: Rect, t: &QcTrace, (x0, x1): (f64, f64)) {
    let p = ui.painter();
    let ticks = crate::summary_plot::nice_ticks(x0, x1);
    let small = FontId::proportional(10.0);
    for (k, x) in ticks.iter().filter(|x| **x >= x0 && **x <= x1).enumerate() {
        let sx = plot.left() + ((x - x0) / (x1 - x0)) as f32 * plot.width();
        p.line_segment([Pos2::new(sx, plot.bottom()), Pos2::new(sx, plot.bottom() + 3.0)], Stroke::new(1.0_f32, theme::plot_axis()));
        let unit = if k == 0 { if t.seconds { " s" } else { " events" } } else { "" };
        p.text(Pos2::new(sx, plot.bottom() + 4.0), Align2::CENTER_TOP, format!("{}{unit}", (x * 1000.0).round() / 1000.0), small.clone(), theme::muted());
    }
}

/// Pointing, dragging and double-clicking on a chart: the moment, the zoom, the whole run again.
fn pointing(ui: &mut egui::Ui, plot: Rect, id: &str, t: &QcTrace, v: &mut View) {
    let (x0, x1) = domain(t, v);
    let r = ui.interact(plot, ui.id().with(("run", id)), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Crosshair);
    let of = |p: Pos2| x0 + ((p.x - plot.left()) / plot.width()).clamp(0.0, 1.0) as f64 * (x1 - x0);
    if let Some(p) = r.interact_pointer_pos().or_else(|| r.hover_pos()) {
        v.next = Some(of(p));
        if r.drag_started() {
            v.drag = ui.input(|i| i.pointer.press_origin()).map(of);
        }
        if r.drag_stopped() {
            if let Some(a) = v.drag.take() {
                let b = of(p);
                if (b - a).abs() > 0.01 * (x1 - x0) {
                    v.span = Some((a.min(b), a.max(b)));
                    v.next = None;
                }
            }
        }
    }
    if r.double_clicked() {
        v.span = None;
        v.drag = None;
    }
}

/// The pointer's line, and the band while dragging, on every chart alike.
fn marks(ui: &egui::Ui, plot: Rect, t: &QcTrace, v: &View, ink: Color32) {
    let (x0, x1) = domain(t, v);
    let sx = |x: f64| plot.left() + ((x - x0) / (x1 - x0)) as f32 * plot.width();
    let Some(a) = v.at.filter(|a| *a >= x0 && *a <= x1) else { return };
    if let Some(d) = v.drag {
        let (l, r) = (sx(d.min(a).max(x0)), sx(d.max(a).min(x1)));
        ui.painter().rect_filled(Rect::from_min_max(Pos2::new(l, plot.top()), Pos2::new(r, plot.bottom())), 0.0, theme::accent().gamma_multiply(0.16));
    }
    ui.painter().line_segment([Pos2::new(sx(a), plot.top()), Pos2::new(sx(a), plot.bottom())], Stroke::new(1.0_f32, ink.gamma_multiply(0.7)));
}

/// The stretches that lost more than the rest of the run.
fn shade(ui: &egui::Ui, plot: Rect, t: &QcTrace, v: &View) {
    let (x0, x1) = domain(t, v);
    let half = 0.5 * step(t);
    let sx = |x: f64| plot.left() + ((x.clamp(x0, x1) - x0) / (x1 - x0)) as f32 * plot.width();
    // neighbours of one shade are one band: side by side they would show seams
    let mut i = 0;
    while i < t.removed.len() {
        let fill = removed_fill(t.removed[i] - t.evenly);
        let from = i;
        while i < t.removed.len() && removed_fill(t.removed[i] - t.evenly) == fill {
            i += 1;
        }
        let (a, b) = (t.x[from] - half, t.x[i - 1] + half);
        if let Some(fill) = fill.filter(|_| b >= x0 && a <= x1) {
            ui.painter().rect_filled(Rect::from_min_max(Pos2::new(sx(a), plot.top()), Pos2::new(sx(b).max(sx(a) + 1.0), plot.bottom())), 0.0, fill);
        }
    }
}

/// One value over the run: its name and range at the left, the value at the pointer's moment at the right.
#[allow(clippy::too_many_arguments)]
pub(super) fn chart(ui: &mut egui::Ui, name: &str, unit: &str, t: &QcTrace, y: &[f64], h: f32, axis: bool, v: &mut View) {
    let (whole, plot) = room(ui, h, if axis { 16.0 } else { 5.0 });
    if t.x.len() < 2 {
        return;
    }
    let (x0, x1) = domain(t, v);
    let seen: Vec<usize> = (0..t.x.len()).filter(|&i| t.x[i] >= x0 && t.x[i] <= x1 && y[i].is_finite()).collect();
    let font = FontId::proportional(12.0);
    let p = ui.painter().clone();
    p.text(whole.left_top(), Align2::LEFT_TOP, theme::elide_middle(ui, name, &font, LEFT - 44.0), font.clone(), theme::text());
    if !unit.is_empty() {
        p.text(whole.left_top() + Vec2::new(0.0, 15.0), Align2::LEFT_TOP, unit, FontId::proportional(10.5), theme::muted());
    }
    let line = Stroke::new(1.0_f32, theme::plot_axis());
    p.line_segment([plot.left_bottom(), plot.right_bottom()], line);
    p.line_segment([plot.left_top(), plot.left_bottom()], line);
    let (mut lo, mut hi) = seen.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &i| (a.0.min(y[i]), a.1.max(y[i])));
    if seen.is_empty() {
        return;
    }
    if hi - lo < 1e-9 {
        (lo, hi) = (lo - 1.0, hi + 1.0);
    }
    let pad = 0.06 * (hi - lo);
    let (lo, hi) = (lo - pad, hi + pad);
    let small = FontId::proportional(10.0);
    p.text(Pos2::new(plot.left() - 4.0, plot.top()), Align2::RIGHT_TOP, fmt_val(hi), small.clone(), theme::muted());
    p.text(Pos2::new(plot.left() - 4.0, plot.bottom()), Align2::RIGHT_BOTTOM, fmt_val(lo), small.clone(), theme::muted());
    shade(ui, plot, t, v);
    let sx = |x: f64| plot.left() + ((x - x0) / (x1 - x0)) as f32 * plot.width();
    let sy = |q: f64| plot.bottom() - ((q - lo) / (hi - lo)) as f32 * plot.height();
    // the line, broken where a stretch has no events
    let ink = Stroke::new(if h > 80.0 { 1.8_f32 } else { 1.4 }, theme::plot_ink());
    let mut run: Vec<Pos2> = Vec::new();
    for (k, &i) in seen.iter().enumerate() {
        if k > 0 && i != seen[k - 1] + 1 {
            p.add(egui::Shape::line(std::mem::take(&mut run), ink));
        }
        run.push(Pos2::new(sx(t.x[i]), sy(y[i])));
    }
    p.add(egui::Shape::line(run, ink));
    if axis {
        time_axis(ui, plot, t, (x0, x1));
    }
    pointing(ui, plot, name, t, v);
    marks(ui, plot, t, v, theme::plot_ink());
    if let Some(a) = v.at.filter(|a| *a >= x0 && *a <= x1) {
        let i = (((a - t.x[0]) / step(t)).round().max(0.0) as usize).min(t.x.len() - 1);
        if y[i].is_finite() {
            p.circle_filled(Pos2::new(sx(t.x[i]).clamp(plot.left(), plot.right()), sy(y[i]).clamp(plot.top(), plot.bottom())), 2.8, theme::accent());
        }
        let value = if y[i].is_finite() { fmt_val(y[i]) } else { "no events".into() };
        p.text(Pos2::new(plot.right() + 8.0, plot.top()), Align2::LEFT_TOP, value, font, theme::text());
        if h > 80.0 {
            p.text(Pos2::new(plot.right() + 8.0, plot.top() + 16.0), Align2::LEFT_TOP, moment(t, a), FontId::proportional(11.0), theme::muted());
        }
    }
}

/// What a method's row on the run says.
pub(super) enum Lane<'a> {
    Not,
    Waiting,
    Working,
    Done(&'a R<Rc<Cleaned>>),
}

/// One cleaning method as a row under the flow rate: what it removes, at the moments it removes it. Clicked: true.
pub(super) fn lane(ui: &mut egui::Ui, name: &str, tip: &str, on: bool, what: Lane, base: &QcTrace, v: &mut View) -> bool {
    let (whole, plot) = room(ui, 24.0, 2.0);
    let whole = Rect::from_min_max(whole.min, Pos2::new(whole.right(), plot.bottom()));
    let r = ui.interact(whole, ui.id().with(("lane", name)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter().clone();
    if on || r.hovered() || r.has_focus() {
        p.rect_filled(whole.expand2(Vec2::new(4.0, 0.0)), 4.0, if on { theme::accent_dim() } else { theme::hover() });
    }
    let font = FontId::proportional(12.5);
    p.text(Pos2::new(whole.left(), whole.center().y), Align2::LEFT_CENTER, name, font.clone(), theme::text());
    let head = Rect::from_min_max(whole.min, Pos2::new(plot.left() - 6.0, whole.bottom()));
    ui.interact(head, ui.id().with(("lane-tip", name)), Sense::hover()).on_hover_text(tip);
    let mid = whole.center().y;
    let track = Rect::from_min_max(Pos2::new(plot.left(), plot.top() + 5.0), Pos2::new(plot.right(), plot.bottom() - 5.0));
    let (value, ink) = match what {
        Lane::Not | Lane::Waiting | Lane::Working => {
            p.extend(egui::Shape::dashed_line(&[Pos2::new(plot.left(), mid), Pos2::new(plot.right(), mid)], Stroke::new(1.0_f32, theme::muted().gamma_multiply(0.5)), 3.0, 4.0));
            match what {
                Lane::Working => ("working…", theme::muted()),
                Lane::Waiting => ("waiting", theme::muted()),
                _ => ("not run", theme::muted()),
            }
        }
        Lane::Done(Err(e)) => {
            let small = FontId::proportional(11.5);
            p.text(Pos2::new(plot.left(), mid), Align2::LEFT_CENTER, theme::elide_middle(ui, e, &small, plot.width()), small, theme::muted());
            ("cannot", theme::warn())
        }
        Lane::Done(Ok(c)) => {
            p.rect_filled(track, 2.0, theme::raised());
            shade(ui, track, &c.trace, v);
            let share = 100.0 * c.gone() as f64 / c.keep.len().max(1) as f64;
            p.text(Pos2::new(plot.right() + 8.0, mid), Align2::LEFT_CENTER, format!("{share:.2} %"), font.clone(), if share > 20.0 { theme::warn() } else { theme::text() });
            ("", theme::text())
        }
    };
    p.text(Pos2::new(plot.right() + 8.0, mid), Align2::LEFT_CENTER, value, font, ink);
    // the moment, as on the charts; a click still picks the method
    if let Some(q) = r.hover_pos().filter(|q| q.x >= plot.left() && q.x <= plot.right()) {
        let (x0, x1) = domain(base, v);
        v.next = Some(x0 + ((q.x - plot.left()) / plot.width()) as f64 * (x1 - x0));
    }
    marks(ui, Rect::from_min_max(Pos2::new(plot.left(), whole.top()), Pos2::new(plot.right(), whole.bottom())), base, v, theme::plot_ink());
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, on, name));
    r.clicked()
}
