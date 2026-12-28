//! Before and after QC cleaning, as pictures and numbers: the same two-channel plot of all events, the kept events and
//! the removed ones on shared axes; the run over time with the removed events marked; each fluorescence channel's
//! histogram before and after; and how far each channel's median and spread moved. The Cleaning view and `qc_report`
//! draw the same figure, so what an agent saves is what the screen shows.
//!
//! Display only: nothing here changes the data or the cleaning. Values are drawn on each channel's default scale (as
//! a new graph window shows it); the numbers are on that same scale, so a shift reads in the units of the axis.

use crate::density::{PlotKind, Range};
use crate::figure::{Align, Figure, Item, Text, VAlign};
use crate::plot_figure::{plot_figure, PlotLayer, PlotSpec};
use crate::sample::LoadedSample;
use sf_core::scale::ScaleSpec;

/// One channel's centre and spread before (all events) and after (kept events), and the removed events' centre, on
/// the channel's display scale.
#[derive(Debug, Clone)]
pub struct ChannelChange {
    pub channel: String,
    pub median_before: f64,
    pub median_after: f64,
    pub median_removed: f64,
    pub sd_before: f64,
    pub sd_after: f64,
}

impl ChannelChange {
    /// The move of the median in robust SDs of the events before cleaning (0 when the spread is 0).
    pub fn shift_sd(&self) -> f64 {
        if self.sd_before > 0.0 && self.median_after.is_finite() {
            (self.median_after - self.median_before) / self.sd_before
        } else {
            0.0
        }
    }
}

pub struct BeforeAfter {
    pub figure: Figure,
    pub changes: Vec<ChannelChange>,
    pub kept: usize,
    pub removed: usize,
    /// The channels drawn in the two-channel plots, as (x, y).
    pub axes: (String, String),
}

/// Scatter, Time and pulse-width channels are not judged as fluorescence.
pub fn is_scatter_or_time(c: &str) -> bool {
    let u = sf_core::paramclass::upper_name(c);
    u.contains("FSC") || u.contains("SSC") || u.contains("TIME") || u.ends_with("-W") || u.starts_with("MAP-")
}

/// The default pair for the two-channel plots: forward against side scatter (area), else the first two channels that
/// are not Time.
pub fn default_axes(s: &LoadedSample) -> Option<(String, String)> {
    let find = |p: &dyn Fn(&str) -> bool| s.channels.iter().find(|c| p(&sf_core::paramclass::upper_name(c))).cloned();
    let x = find(&|u| u == "FSC-A").or_else(|| find(&|u| u.starts_with("FSC")));
    let y = find(&|u| u == "SSC-A").or_else(|| find(&|u| u.starts_with("SSC") && u.ends_with("-A"))).or_else(|| find(&|u| u.starts_with("SSC")));
    match (x, y) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => {
            let mut it = s.channels.iter().filter(|c| !c.to_ascii_uppercase().contains("TIME"));
            Some((it.next()?.clone(), it.next()?.clone()))
        }
    }
}

/// 12345 -> "12,345".
pub fn fmt(k: usize) -> String {
    let d = k.to_string();
    let mut out = String::new();
    for (i, ch) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn scale_of(s: &LoadedSample, c: &str) -> ScaleSpec {
    crate::session::default_scale(c, s.range_of(c))
}

fn column(s: &LoadedSample, c: usize, t: &dyn Fn(f64) -> f64) -> Vec<f64> {
    let d = s.channels.len();
    (0..s.n_events).map(|i| t(s.events[i * d + c] as f64)).collect()
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_unstable_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 1 { v[m] } else { 0.5 * (v[m - 1] + v[m]) }
}

/// Median and robust SD (1.4826 MAD) of the finite values picked by `pick`.
fn centre_spread(v: &[f64], pick: &dyn Fn(usize) -> bool) -> (f64, f64) {
    let mut x: Vec<f64> = v.iter().enumerate().filter(|(i, x)| pick(*i) && x.is_finite()).map(|(_, x)| *x).collect();
    let m = median(&mut x);
    let mut dev: Vec<f64> = x.iter().map(|a| (a - m).abs()).collect();
    (m, 1.4826 * median(&mut dev))
}

/// A display range holding all but the 0.05 % most extreme values at each end (a few stray events do not blow the
/// axes up), padded by 3 %.
fn span(v: &[f64]) -> Option<(f64, f64)> {
    let mut x: Vec<f64> = v.iter().copied().filter(|a| a.is_finite()).collect();
    if x.is_empty() {
        return None;
    }
    x.sort_unstable_by(f64::total_cmp);
    let q = |p: f64| x[((p * (x.len() - 1) as f64).round() as usize).min(x.len() - 1)];
    let (mut lo, mut hi) = (q(0.0005), q(0.9995));
    if !(hi > lo) {
        lo -= 1.0;
        hi += 1.0;
    }
    let pad = 0.03 * (hi - lo);
    Some((lo - pad, hi + pad))
}

struct Plot<'a> {
    w: f32,
    h: f32,
    caption: Vec<String>,
    points: &'a [(f64, f64)],
    layers: Vec<PlotLayer>,
    kind: PlotKind,
    range: Range,
    x: (&'a str, ScaleSpec),
    y: (&'a str, ScaleSpec),
    footer: Option<String>,
}

fn draw(p: Plot) -> Figure {
    let legend = p.layers.len() > 1;
    plot_figure(&PlotSpec {
        width: p.w,
        height: p.h,
        captions: p.caption,
        points: p.points,
        layers: p.layers,
        legend,
        style: Default::default(),
        range: p.range,
        kind: p.kind,
        x_chan: p.x.0.to_string(),
        y_chan: p.y.0.to_string(),
        x_scale: p.x.1,
        y_scale: p.y.1,
        gates: vec![],
        fmo: vec![],
        footer: p.footer,
        text_scale: 1.0,
    })
}

const KEPT: [u8; 4] = [110, 110, 110, 255];
const GONE: [u8; 4] = [214, 96, 30, 255];
const BEFORE: [u8; 4] = [60, 60, 60, 255];
const AFTER: [u8; 4] = [33, 113, 181, 255];

/// The figure and numbers for one cleaned file. `keep[i]` is true for an event the cleaning kept; `axes` the two
/// channels of the paired plots (default: forward and side scatter); at most `max_hist` fluorescence histograms.
pub fn before_after(s: &LoadedSample, keep: &[bool], axes: Option<(&str, &str)>, title: &str, max_hist: usize) -> Result<BeforeAfter, String> {
    let n = s.n_events;
    if keep.len() != n {
        return Err(format!("the cleaning's mask has {} events, the file {n}", keep.len()));
    }
    if n == 0 {
        return Err("the file has no events".into());
    }
    let (xn, yn) = match axes {
        Some((x, y)) => (x.to_string(), y.to_string()),
        None => default_axes(s).ok_or("the file has fewer than two channels")?,
    };
    let xi = s.channel_index(&xn).ok_or_else(|| format!("channel '{xn}' is not in this file"))?;
    let yi = s.channel_index(&yn).ok_or_else(|| format!("channel '{yn}' is not in this file"))?;
    let (xs, ys) = (scale_of(s, &xn), scale_of(s, &yn));
    let (tx, ty) = (xs.build()?, ys.build()?);
    let xv = column(s, xi, &|v| tx.forward(v));
    let yv = column(s, yi, &|v| ty.forward(v));
    let (x0, x1) = span(&xv).ok_or_else(|| format!("'{xn}' has no finite values"))?;
    let (y0, y1) = span(&yv).ok_or_else(|| format!("'{yn}' has no finite values"))?;
    let range = Range { x0, x1, y0, y1 };
    let kept = keep.iter().filter(|k| **k).count();
    let removed = n - kept;
    let pts = |pick: &dyn Fn(usize) -> bool| -> Vec<(f64, f64)> { (0..n).filter(|&i| pick(i)).map(|i| (xv[i], yv[i])).collect() };
    let all = pts(&|_| true);
    let kept_pts = pts(&|i| keep[i]);
    let gone_pts = pts(&|i| !keep[i]);

    let width = 900.0f32;
    let gap = 12.0f32;
    let pw = ((width - 4.0 * gap) / 3.0).floor();
    let mut fig_items: Vec<(Figure, f32, f32)> = Vec::new();
    let mut y = 34.0f32;
    let pct = |k: usize| 100.0 * k as f64 / n as f64;
    let trio = [
        ("Before: all events".to_string(), &all, format!("{} events", fmt(n))),
        ("After: kept events".to_string(), &kept_pts, format!("{} events ({:.1}%)", fmt(kept), pct(kept))),
        ("Removed events".to_string(), &gone_pts, format!("{} events ({:.1}%)", fmt(removed), pct(removed))),
    ];
    for (k, (cap, p, foot)) in trio.into_iter().enumerate() {
        let mut f = draw(Plot { w: pw, h: pw, caption: vec![cap], points: p, layers: vec![], kind: PlotKind::Pseudocolor, range, x: (&xn, xs.clone()), y: (&yn, ys.clone()), footer: Some(foot) });
        if p.is_empty() {
            f.push(Item::Text(Text::new(pw / 2.0 + 18.0, pw / 2.0, "nothing removed", 9.0).align(Align::Center, VAlign::Middle).color([120, 120, 120, 255])));
        }
        fig_items.push((f, gap + k as f32 * (pw + gap), y));
    }
    y += pw + gap;

    // the run over time: kept events grey, removed ones in the warning colour
    let time = s.channels.iter().position(|c| c.to_ascii_uppercase().contains("TIME"));
    let tvals: Vec<f64> = match time {
        Some(t) => column(s, t, &|v| v),
        None => (0..n).map(|i| i as f64).collect(),
    };
    let tname = time.map(|t| s.channels[t].clone()).unwrap_or_else(|| "Event number".to_string());
    if let Some((t0, t1)) = span(&tvals) {
        let tr = Range { x0: t0, x1: t1, y0, y1 };
        let layer = |pick: &dyn Fn(usize) -> bool, color, label: &str| PlotLayer { points: (0..n).filter(|&i| pick(i)).map(|i| (tvals[i], yv[i])).collect(), color, label: label.to_string(), control: false };
        // an empty base: a dot plot draws its base layer in the style's colour, and kept events are meant grey
        let mut layers = vec![PlotLayer { points: Vec::new(), color: KEPT, label: String::new(), control: false }, layer(&|i| keep[i], KEPT, "kept")];
        if removed > 0 {
            layers.push(layer(&|i| !keep[i], GONE, "removed"));
        }
        let f = draw(Plot { w: width - 2.0 * gap, h: 230.0, caption: vec!["Over the run: removed events marked".into()], points: &[], layers, kind: PlotKind::Dot, range: tr, x: (&tname, ScaleSpec::Identity), y: (&yn, ys.clone()), footer: None });
        fig_items.push((f, gap, y));
        y += 230.0 + gap;
    }

    // each fluorescence channel: histogram before and after (each curve scaled to its own peak) and the numbers
    let fl: Vec<usize> = (0..s.channels.len()).filter(|&c| !is_scatter_or_time(&s.channels[c])).collect();
    let mut changes = Vec::new();
    let cols = 4usize;
    let hw = ((width - (cols as f32 + 1.0) * gap) / cols as f32).floor();
    let hh = 150.0f32;
    let mut shown = 0usize;
    for &c in &fl {
        let name = &s.channels[c];
        let sc = scale_of(s, name);
        let Ok(t) = sc.build() else { continue };
        let v = column(s, c, &|x| t.forward(x));
        let (mb, sb) = centre_spread(&v, &|_| true);
        let (ma, sa) = centre_spread(&v, &|i| keep[i]);
        let (mr, _) = centre_spread(&v, &|i| !keep[i]);
        changes.push(ChannelChange { channel: name.clone(), median_before: mb, median_after: ma, median_removed: mr, sd_before: sb, sd_after: sa });
        if shown >= max_hist {
            continue;
        }
        let Some((h0, h1)) = span(&v) else { continue };
        let hr = Range { x0: h0, x1: h1, y0: 0.0, y1: 1.0 };
        let layers = vec![
            PlotLayer { points: v.iter().map(|&a| (a, 0.0)).collect(), color: BEFORE, label: "before".into(), control: true },
            PlotLayer { points: (0..n).filter(|&i| keep[i]).map(|i| (v[i], 0.0)).collect(), color: AFTER, label: "after".into(), control: false },
        ];
        let label = s.labels.get(c).filter(|l| !l.is_empty()).map(|l| format!("{name} ({l})")).unwrap_or_else(|| name.clone());
        let f = draw(Plot { w: hw, h: hh, caption: vec![label.clone()], points: &[], layers, kind: PlotKind::Histogram, range: hr, x: (&label, sc), y: ("", ScaleSpec::Identity), footer: None });
        let (col, row) = (shown % cols, shown / cols);
        fig_items.push((f, gap + col as f32 * (hw + gap), y + row as f32 * (hh + gap)));
        shown += 1;
    }
    if shown > 0 {
        y += shown.div_ceil(cols) as f32 * (hh + gap);
    }
    let mut fig = Figure::new(width, y + 8.0);
    fig.push(Item::Text(Text::new(gap, 12.0, title, 13.0).align(Align::Left, VAlign::Top).bold()));
    for (f, x, yy) in fig_items {
        fig.place(f, x, yy);
    }
    Ok(BeforeAfter { figure: fig, changes, kept, removed, axes: (xn, yn) })
}

/// The changes as text lines, largest move first: what an agent reads and the Cleaning view's table holds.
pub fn change_lines(changes: &[ChannelChange], max: usize) -> Vec<String> {
    let mut v: Vec<&ChannelChange> = changes.iter().collect();
    v.sort_by(|a, b| b.shift_sd().abs().total_cmp(&a.shift_sd().abs()));
    v.into_iter()
        .take(max)
        .map(|c| {
            let rm = if c.median_removed.is_finite() { format!(", removed events' median {:.3}", c.median_removed) } else { String::new() };
            format!("{}: median {:.3} -> {:.3} ({:+.2} SD), spread {:.3} -> {:.3}{rm}", c.channel, c.median_before, c.median_after, c.shift_sd(), c.sd_before, c.sd_after)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize) -> LoadedSample {
        // FSC, SSC, one fluorescence channel and Time; the last 10 % of the events are bright in FL1 (a fault)
        let mut ev = Vec::with_capacity(n * 4);
        for i in 0..n {
            let j = (i * 7919 % 1000) as f32;
            let fl = if i >= n * 9 / 10 { 5000.0 + j } else { 200.0 + j * 0.2 };
            ev.extend_from_slice(&[50_000.0 + 20.0 * j, 30_000.0 + 10.0 * j, fl, i as f32 * 0.01]);
        }
        LoadedSample::synthetic("t.fcs", &["FSC-A", "SSC-A", "FL1-A", "Time"], vec![262144.0; 4], ev)
    }

    #[test]
    fn removed_fault_shows_as_a_drop_in_the_median_and_the_figure_holds_every_part() {
        let s = sample(5000);
        let keep: Vec<bool> = (0..5000).map(|i| i < 4500).collect();
        let r = before_after(&s, &keep, None, "test", 8).unwrap();
        assert_eq!((r.kept, r.removed), (4500, 500));
        assert_eq!(r.axes, ("FSC-A".to_string(), "SSC-A".to_string()));
        assert_eq!(r.changes.len(), 1, "only FL1-A is fluorescence");
        let c = &r.changes[0];
        assert!(c.median_after < c.median_before, "removing the bright tail lowers the median: {c:?}");
        assert!(c.median_removed > c.median_before);
        let texts = r.figure.texts().join("|");
        for want in ["Before: all events", "After: kept events", "Removed events", "Over the run", "FL1-A"] {
            assert!(texts.contains(want), "missing {want} in {texts}");
        }
        assert!(crate::figure::validate_pdf(&crate::figure::to_pdf(&[r.figure], "qc")).is_ok());
    }

    #[test]
    fn nothing_removed_says_so_and_changes_are_zero() {
        let s = sample(2000);
        let keep = vec![true; 2000];
        let r = before_after(&s, &keep, Some(("FL1-A", "SSC-A")), "t", 4).unwrap();
        assert_eq!(r.removed, 0);
        assert!(r.figure.texts().iter().any(|t| t == "nothing removed"));
        assert!(r.changes[0].shift_sd().abs() < 1e-12);
        assert!(r.changes[0].median_removed.is_nan());
        assert!(change_lines(&r.changes, 5)[0].starts_with("FL1-A: median"));
    }

    #[test]
    fn a_mask_of_the_wrong_length_or_an_unknown_channel_is_refused() {
        let s = sample(100);
        assert!(before_after(&s, &[true; 99], None, "t", 4).is_err());
        assert!(before_after(&s, &[true; 100], Some(("nope", "SSC-A")), "t", 4).err().unwrap().contains("nope"));
    }
}
