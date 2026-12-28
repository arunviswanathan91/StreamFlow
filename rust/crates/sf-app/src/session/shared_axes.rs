//! One axis range for a population across many samples, quickly: the gates of the samples are worked out side by side,
//! and only the few values that set the range are put on the plot's scale, not every cell.

use super::{axis_span, Evaluation, EventView, Range, Session};
use crate::sample::LoadedSample;
use sf_core::scale::ScaleSpec;
use sf_core::transforms::Transform;
use sf_gating::{GateTree, Mask};

/// Samples worked on at once: each holds a copy of its cells' values for a moment, so not one per core.
const AT_ONCE: usize = 6;

/// `f` on every item, several at a time; the answers in the order of the items.
fn side_by_side<T: Sync, U: Send>(items: &[T], f: impl Fn(&T) -> U + Sync) -> Vec<U> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(AT_ONCE).min(items.len());
    if threads < 2 {
        return items.iter().map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<(usize, U)> = std::thread::scope(|s| {
        let work: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(x) = items.get(i) else { return mine };
                        mine.push((i, f(x)));
                    }
                })
            })
            .collect();
        work.into_iter().flat_map(|h| h.join().expect("a worker stopped")).collect()
    });
    out.sort_by_key(|o| o.0);
    out.into_iter().map(|o| o.1).collect()
}

/// Whether every finite value has a finite place on the scale and a larger value never a lower one: then the value
/// that sets the axis is the same before and after the scale.
fn keeps_order(s: &ScaleSpec) -> bool {
    match s {
        ScaleSpec::Identity | ScaleSpec::Arcsinh { .. } | ScaleSpec::Logicle { .. } => true,
        ScaleSpec::Linear { min, max } => max > min,
        _ => false,
    }
}

/// [`axis_span`] of the values once they are on the scale.
fn span_of(mut v: Vec<f32>, robust: bool, t: &dyn Transform) -> (f64, f64) {
    let last = v.len() - 1;
    let k = last / 1000;
    let mut nth = |i: usize| t.forward(*v.select_nth_unstable_by(i, f32::total_cmp).1 as f64);
    let (min, max) = (nth(0), nth(last));
    if !robust {
        return (min, max);
    }
    let (q0, q1) = (nth(k), nth(last - k));
    let span = (q1 - q0).max(f64::MIN_POSITIVE);
    ((q0 - 0.5 * span).max(min), (q1 + 0.5 * span).min(max))
}

type Spans = ((f64, f64), (f64, f64));

fn spans(s: &LoadedSample, mask: &Mask, x: (&str, &ScaleSpec), y: (&str, &ScaleSpec), robust: bool) -> Option<Spans> {
    let (xi, yi, d) = (s.channel_index(x.0)?, s.channel_index(y.0)?, s.channels.len());
    let (tx, ty) = (x.1.build().ok()?, y.1.build().ok()?);
    let rows = (0..mask.len()).filter(|&r| mask.get(r)).map(|r| (s.events[r * d + xi], s.events[r * d + yi]));
    if keeps_order(x.1) && keeps_order(y.1) {
        let (a, b): (Vec<f32>, Vec<f32>) = rows.filter(|p| p.0.is_finite() && p.1.is_finite()).unzip();
        return (!a.is_empty()).then(|| (span_of(a, robust, tx.as_ref()), span_of(b, robust, ty.as_ref())));
    }
    let (a, b): (Vec<f64>, Vec<f64>) = rows.map(|p| (tx.forward(p.0 as f64), ty.forward(p.1 as f64))).filter(|p| p.0.is_finite() && p.1.is_finite()).unzip();
    (!a.is_empty()).then(|| (axis_span(a, robust), axis_span(b, robust)))
}

impl Session {
    /// Work out the gates of these samples where that is still to do, several samples at a time.
    pub fn evaluate_all(&mut self, samples: &[usize]) {
        let mut todo: Vec<usize> = samples.iter().copied().filter(|&i| self.states[i].cache.as_ref().is_none_or(|(v, _)| *v != self.states[i].version)).collect();
        todo.sort_unstable();
        todo.dedup();
        if todo.len() < 2 {
            return; // one is worked out when it is asked for
        }
        let (all, states) = (&self.samples, &self.states);
        let done: Vec<Option<Evaluation>> = side_by_side(&todo, |&i| {
            let s = &all[i];
            EventView::new(&s.events, s.channels.len(), &s.channels).ok().and_then(|v| states[i].tree.evaluate(&v).ok())
        });
        for (i, ev) in todo.into_iter().zip(done) {
            if let Some(ev) = ev {
                self.keep_evaluation(i, ev); // a failure is worked out again, and told, where the sample is used
            }
        }
    }

    /// The range that shows the population at `path` in every one of `samples` that has it (1 % padding): the range
    /// [`crate::layout::collect`] finds for them with `View::FitAll`.
    pub fn shared_range(&mut self, samples: &[usize], path: &[&str], x: (&str, &ScaleSpec), y: (&str, &ScaleSpec)) -> Option<Range> {
        let mut with: Vec<(usize, usize)> = Vec::new();
        for &i in samples {
            let node = if path.is_empty() { Some(GateTree::ROOT) } else { self.states[i].tree.find(path) };
            with.extend(node.map(|n| (i, n)));
        }
        self.evaluate_all(&with.iter().map(|w| w.0).collect::<Vec<_>>());
        for w in &with {
            let _ = self.evaluation(w.0);
        }
        let (all, states, robust) = (&self.samples, &self.states, self.robust_range);
        let found = side_by_side(&with, |&(i, n)| {
            let mask = states[i].cache.as_ref()?.1.masks.get(n)?.as_ref()?;
            spans(&all[i], mask, x, y, robust)
        });
        let (mut a, mut b) = ((f64::INFINITY, f64::NEG_INFINITY), (f64::INFINITY, f64::NEG_INFINITY));
        for (u, v) in found.into_iter().flatten() {
            a = (a.0.min(u.0), a.1.max(u.1));
            b = (b.0.min(v.0), b.1.max(v.1));
        }
        if !(a.1 > a.0) || !(b.1 > b.0) {
            return None;
        }
        let (px, py) = (0.01 * (a.1 - a.0), 0.01 * (b.1 - b.0));
        Some(Range { x0: a.0 - px, x1: a.1 + px, y0: b.0 - py, y1: b.1 + py })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{collect, BatchRequest, View};
    use sf_gating::Gate;

    #[test]
    fn the_shared_range_is_the_one_every_cell_would_give() {
        let mut s = Session::new();
        let mut seed = 7u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f32 / (1u64 << 31) as f32
        };
        for k in 0..9 {
            let mut ev: Vec<f32> = (0..5000).flat_map(|_| [rnd() * 200_000.0, (rnd() - 0.2) * 10f32.powf(1.0 + 4.0 * rnd())]).collect();
            ev[1] = -5.5e6; // one event far beyond the rest
            ev[40] = f32::NAN;
            if k == 4 {
                ev[61] = f32::INFINITY;
            }
            s.add_sample(LoadedSample::synthetic(&format!("{k}.fcs"), &["FSC-A", "PE-A"], vec![262_144.0; 2], ev));
            if k != 2 {
                s.states[k].tree.add_gate(GateTree::ROOT, "Cells", Gate::interval("FSC-A", 20_000.0 + 900.0 * k as f64, 150_000.0).unwrap()).unwrap();
                s.touch(k);
            }
        }
        let logicle = ScaleSpec::Logicle { t: 262_144.0, w: 0.5, m: 4.5, a: 0.0 };
        let log = ScaleSpec::Log { offset: 1.0, decades: 4.0 };
        let all: Vec<usize> = (0..9).collect();
        for robust in [true, false] {
            s.robust_range = robust;
            for ys in [&ScaleSpec::Identity, &logicle, &ScaleSpec::Arcsinh { cofactor: 150.0 }, &log] {
                for path in [vec![], vec!["Cells"]] {
                    let req = BatchRequest { population: path.iter().map(|p: &&str| p.to_string()).collect(), x_chan: "FSC-A".into(), y_chan: "PE-A".into(), x_scale: ScaleSpec::Identity, y_scale: ys.clone(), kind: crate::density::PlotKind::Pseudocolor, style: Default::default(), samples: all.clone(), view: View::FitAll, show_gates: false, show_fmo: false };
                    let want = collect(&mut s, &req).unwrap().0.range;
                    for i in 0..9 {
                        s.touch(i); // the gates are to be worked out anew
                    }
                    let got = s.shared_range(&all, &path, ("FSC-A", &ScaleSpec::Identity), ("PE-A", ys)).unwrap();
                    assert_eq!((got.x0, got.x1, got.y0, got.y1), (want.x0, want.x1, want.y0, want.y1), "{robust} {ys:?} {path:?}");
                }
            }
        }
        assert!(s.shared_range(&all, &["Nowhere"], ("FSC-A", &ScaleSpec::Identity), ("PE-A", &logicle)).is_none());
    }

    #[test]
    fn a_channel_keeps_the_axis_its_saved_gates_were_drawn_on() {
        let old = ScaleSpec::Logicle { t: 1_000_000.0, w: 0.5, m: 4.5, a: 0.0 };
        let mut s = Session::new();
        s.add_sample(LoadedSample::synthetic("a.lmd", &["FS-A", "SS-A", "FSC-A"], vec![1_000_000.0; 3], (0..300).map(|i| i as f32 * 3000.0).collect()));
        assert!(s.default_scale_of(0, "FS-A").is_identity());
        s.keep_drawn_scales();
        assert!(s.default_scale_of(0, "FS-A").is_identity(), "no gates, nothing to keep");
        s.states[0].tree.add_gate(GateTree::ROOT, "Cells", Gate::interval("FS-A", 0.3, 0.9).unwrap().with_scales(old.clone(), ScaleSpec::Identity)).unwrap();
        s.states[0].tree.add_gate(GateTree::ROOT, "Other", Gate::interval("FSC-A", 0.3, 0.9).unwrap().with_scales(old.clone(), ScaleSpec::Identity)).unwrap();
        s.keep_drawn_scales();
        assert_eq!(s.default_scale_of(0, "FS-A"), old);
        assert!(s.default_scale_of(0, "SS-A").is_identity() && s.default_scale_of(0, "FSC-A").is_identity(), "only the renamed scatter that carries a gate");
    }
}
