//! One gate, shared by many samples: what a change of it reaches, which samples keep their own position, and undo
//! that takes a change back in every sample it touched.
//!
//! A change made in one go is an ACTION: every undo step it leaves, on whatever sample, carries its number, and what
//! it did to the shared versions (`Session::applied`) is kept beside it. So one Undo takes the whole of it back, and
//! a sample does not look "changed on its own" only because the shared version stayed behind.

use super::*;
use sf_gating::Gate;

/// Which samples an edit of a shared gate reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Reach {
    /// As the group is set: every sample that shares it when the group moves together, else this one.
    #[default]
    AsSet,
    Here,
    /// Every sample that shares it, whatever the group is set to.
    Shared,
}

/// What an action did to the shared versions: (before, after) for each one it added, changed or removed.
pub(super) struct SharedStep {
    pub(super) changes: Vec<(Option<Applied>, Option<Applied>)>,
    /// What it did to the ranges the user expects: (path, before, after).
    expected: Vec<(Vec<String>, Option<(f64, f64)>, Option<(f64, f64)>)>,
    done: bool,
}

#[derive(Default)]
pub(super) struct Actions {
    /// The number of the current action (or of the last one, when `depth` is 0).
    now: u64,
    depth: u32,
    before: Vec<Applied>,
    hoped: BTreeMap<Vec<String>, (f64, f64)>,
    pub(super) shared: BTreeMap<u64, SharedStep>,
    pub(super) reach: Reach,
}

impl Actions {
    /// The action an undo step made now belongs to.
    pub(super) fn step(&mut self) -> u64 {
        if self.depth == 0 {
            self.now += 1;
        }
        self.now
    }
}

/// What one Undo or Redo reached.
#[derive(Debug, Clone, PartialEq)]
pub struct Reached {
    pub samples: Vec<usize>,
    /// Samples it could not reach: they were changed again since, so they keep what they have.
    pub kept: Vec<usize>,
}

/// Where a gate is shared.
#[derive(Debug, Clone, PartialEq)]
pub struct Sharing {
    pub group: String,
    /// The samples of the group that have the gate.
    pub samples: Vec<usize>,
    /// Those of them with their own position.
    pub own: Vec<usize>,
}

/// The same gate, as far as the user set it (the bounds a percentile or tethered gate found differ in every sample).
pub(super) fn same_gate(a: &Gate, b: &Gate) -> bool {
    if a.is_dynamic() && b.is_dynamic() {
        return a.kind == b.kind && a.x_chan == b.x_chan && a.x_scale == b.x_scale && a.invert == b.invert;
    }
    a == b
}

impl Session {
    // ---- actions ---------------------------------------------------------------------------------

    /// Everything `f` changes is one step: one Undo takes it back in every sample.
    pub fn as_one_step<T>(&mut self, f: impl FnOnce(&mut Session) -> T) -> T {
        self.begin_step();
        // the step is closed even when `f` fails badly, or every later change would belong to it
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.close_step();
        out.unwrap_or_else(|e| std::panic::resume_unwind(e))
    }

    /// The two halves of `as_one_step`, for work that also needs the rest of the app. Every begin needs its close.
    pub fn begin_step(&mut self) {
        if self.actions.depth == 0 {
            self.actions.now += 1;
            self.actions.before = self.applied.clone();
            self.actions.hoped = self.expected.clone();
        }
        self.actions.depth += 1;
    }

    pub fn close_step(&mut self) {
        self.actions.depth -= 1;
        if self.actions.depth == 0 {
            self.end_step();
        }
    }

    /// Whether moving a gate of this group moves it in every sample of the group. Workspaces saved before this was the
    /// rule keep the setting they were saved with.
    pub fn moves_together(&self, group: &str) -> bool {
        if group == super::ALL_SAMPLES { self.all_synced } else { self.group(group).is_some_and(|g| g.synced) }
    }

    fn end_step(&mut self) {
        let act = self.actions.now;
        let mut any = false;
        for s in 0..self.states.len() {
            let k = self.states[s].undo.iter().rev().take_while(|u| u.acts.contains(&act)).count();
            any |= k > 0;
            self.squash_undo(s, k);
        }
        let before = std::mem::take(&mut self.actions.before);
        let hoped = std::mem::take(&mut self.actions.hoped);
        if !any || before == self.applied && hoped == self.expected {
            return;
        }
        let paths: std::collections::BTreeSet<&Vec<String>> = hoped.keys().chain(self.expected.keys()).collect();
        let expected = paths.into_iter().map(|p| (p.clone(), hoped.get(p).copied(), self.expected.get(p).copied())).filter(|e| e.1 != e.2).collect();
        let same = |a: &Applied, b: &Applied| a.path == b.path && a.group == b.group;
        let mut changes: Vec<_> = before.iter().filter_map(|b| match self.applied.iter().find(|a| same(a, b)) {
            Some(a) if a == b => None,
            a => Some((Some(b.clone()), a.cloned())),
        }).collect();
        changes.extend(self.applied.iter().filter(|a| !before.iter().any(|b| same(a, b))).map(|a| (None, Some(a.clone()))));
        self.actions.shared.insert(act, SharedStep { changes, expected, done: true });
        if self.actions.shared.len() > 500 {
            let held: std::collections::HashSet<u64> = self.states.iter().flat_map(|s| s.undo.iter().chain(&s.redo)).flat_map(|u| u.acts.iter().copied()).collect();
            self.actions.shared.retain(|k, _| held.contains(k));
        }
    }

    /// Put the shared versions as they were before (`back`) or after action `act`. A version changed since is left.
    fn turn_shared(&mut self, act: u64, back: bool) {
        let Some(step) = self.actions.shared.get_mut(&act).filter(|s| s.done == back) else { return };
        step.done = !back;
        for (path, was, is) in step.expected.clone() {
            let (from, to) = if back { (is, was) } else { (was, is) };
            if self.expected.get(&path).copied() == from {
                match to {
                    Some(r) => self.expected.insert(path, r),
                    None => self.expected.remove(&path),
                };
            }
        }
        let Some(step) = self.actions.shared.get(&act) else { return };
        for (was, is) in step.changes.clone() {
            let (from, to) = if back { (is, was) } else { (was, is) };
            match from {
                Some(f) => {
                    let Some(i) = self.applied.iter().position(|a| *a == f) else { continue };
                    match to {
                        Some(t) => self.applied[i] = t,
                        None => {
                            self.applied.remove(i);
                        }
                    }
                }
                None => {
                    let Some(t) = to else { continue };
                    if !self.applied.iter().any(|a| a.path == t.path && a.group == t.group) {
                        self.applied.push(t);
                    }
                }
            }
        }
    }

    /// After a sample went back over the steps of `acts`: the shared versions follow once no sample holds them.
    pub(super) fn shared_undone(&mut self, acts: &[u64]) {
        for &act in acts.iter().rev() {
            if !self.states.iter().any(|s| s.undo.iter().any(|u| u.acts.contains(&act))) {
                self.turn_shared(act, true);
            }
        }
    }

    pub(super) fn shared_redone(&mut self, acts: &[u64]) {
        for &act in acts {
            self.turn_shared(act, false);
        }
    }

    /// Take back the last change of `sample`, in every sample that change touched. `None` when there is none.
    pub fn undo_linked(&mut self, sample: usize) -> Option<Reached> {
        let acts = self.states.get(sample)?.undo.last()?.acts.clone();
        let shares = |u: &Snap| u.acts.iter().any(|a| acts.contains(a));
        let mut out = Reached { samples: vec![], kept: vec![] };
        for s in 0..self.states.len() {
            let mut hit = false;
            while self.states[s].undo.last().is_some_and(shares) && self.undo(s) {
                hit = true;
            }
            if hit {
                out.samples.push(s);
            } else if self.states[s].undo.iter().any(shares) {
                out.kept.push(s);
            }
        }
        for &act in acts.iter().rev() {
            self.turn_shared(act, true);
        }
        Some(out)
    }

    /// Do the last undone change of `sample` again, in every sample it touched.
    pub fn redo_linked(&mut self, sample: usize) -> Option<Reached> {
        let acts = self.states.get(sample)?.redo.last()?.acts.clone();
        let shares = |u: &Snap| u.acts.iter().any(|a| acts.contains(a));
        let mut out = Reached { samples: vec![], kept: vec![] };
        for s in 0..self.states.len() {
            let mut hit = false;
            while self.states[s].redo.last().is_some_and(shares) && self.redo(s) {
                hit = true;
            }
            if hit {
                out.samples.push(s);
            }
        }
        Some(out)
    }

    /// Keep what was changed after undo step `seq` in `sample` alone: every other sample, and the shared version, go
    /// back to how they were. Returns how many samples went back.
    pub fn keep_only_in(&mut self, sample: usize, seq: u64) -> usize {
        let acts: Vec<u64> = self.states[sample].undo.iter().filter(|u| u.seq > seq).flat_map(|u| u.acts.iter().copied()).collect();
        let mut n = 0;
        for s in (0..self.states.len()).filter(|&s| s != sample) {
            let mut hit = false;
            while self.states[s].undo.last().is_some_and(|u| u.seq > seq) && self.undo(s) {
                self.states[s].redo.pop();
                hit = true;
            }
            n += hit as usize;
        }
        for act in acts.iter().rev() {
            self.turn_shared(*act, true);
            self.actions.shared.remove(act);
        }
        n
    }

    // ---- one graph on every sample --------------------------------------------------------------------

    /// Show `like`'s axes on these populations in place of the open windows, which are returned to be put back.
    pub fn spread_window(&mut self, like: &GraphWindow, at: &[(usize, NodeId)]) -> Vec<GraphWindow> {
        let was = std::mem::take(&mut self.windows);
        for &(sample, node) in at {
            self.open_window_like(&GraphWindow { sample, node, tool: Tool::Pointer, ..like.clone() });
        }
        was
    }

    /// The windows put aside by [`Session::spread_window`], except those whose population is gone.
    pub fn put_back_windows(&mut self, windows: Vec<GraphWindow>) {
        self.windows = windows.into_iter().filter(|w| self.states.get(w.sample).is_some_and(|s| s.tree.is_alive(w.node))).collect();
    }

    // ---- what an edit reaches ----------------------------------------------------------------------

    fn reaching<T>(&mut self, reach: Reach, f: impl FnOnce(&mut Session) -> T) -> T {
        let was = std::mem::replace(&mut self.actions.reach, reach);
        let out = self.as_one_step(f);
        self.actions.reach = was;
        out
    }

    /// Edits inside `f` change the sample they are made on and no other: it gets its own position.
    pub fn only_here<T>(&mut self, f: impl FnOnce(&mut Session) -> T) -> T {
        self.reaching(Reach::Here, f)
    }

    /// Edits inside `f` reach every sample that shares the gate, also in a group that is not set to move together.
    pub fn wherever_shared<T>(&mut self, f: impl FnOnce(&mut Session) -> T) -> T {
        self.reaching(Reach::Shared, f)
    }

    // ---- shared and own positions --------------------------------------------------------------------

    /// The gates that move with this one: the parts of its quadrant, or itself.
    pub fn gate_family(&self, sample: usize, node: NodeId) -> Vec<NodeId> {
        for set in [self.quadrant_set(sample, node), self.curly_set(sample, node)] {
            if set.len() > 1 {
                return set;
            }
        }
        vec![node]
    }

    /// Where this gate is shared; `None` for a gate of this sample alone.
    pub fn sharing(&self, sample: usize, node: NodeId) -> Option<Sharing> {
        let path = self.states.get(sample)?.tree.path(node).ok().filter(|p| !p.is_empty())?;
        let a = &self.applied[self.applied_index(sample, &path)?];
        let has: Vec<(usize, NodeId)> = self.member_indices(&a.group).into_iter().filter_map(|s| Some((s, self.find_path(s, &path)?))).collect();
        let own = has.iter().filter(|(s, n)| self.is_own(a, *s, *n)).map(|h| h.0).collect();
        Some(Sharing { group: a.group.clone(), samples: has.into_iter().map(|h| h.0).collect(), own })
    }

    /// Whether this sample's copy of a shared gate has its own position.
    pub(super) fn is_own(&self, a: &Applied, sample: usize, node: NodeId) -> bool {
        a.own.contains(&self.samples[sample].name) || self.gate_of(sample, node).map_or(true, |g| !same_gate(&g, &a.gate))
    }

    /// Give this sample its own position of a shared gate, where it is now: moving it then changes no other sample.
    pub fn give_own(&mut self, sample: usize, node: NodeId) -> Result<(), String> {
        self.gate_owner(sample, node).ok_or("This gate is not shared")?;
        let name = self.samples[sample].name.clone();
        self.as_one_step(|s| {
            s.snapshot(sample);
            for k in s.gate_family(sample, node) {
                let path = s.states[sample].tree.path(k).unwrap_or_default();
                if let Some(i) = s.applied_index(sample, &path) {
                    if !s.applied[i].own.contains(&name) {
                        s.applied[i].own.push(name.clone());
                    }
                }
            }
        });
        Ok(())
    }

    /// Make this sample's position of a shared gate (all parts of a quadrant) the shared one, in every sample. Returns
    /// how many other samples have it now.
    pub fn share_position(&mut self, sample: usize, node: NodeId) -> Result<usize, String> {
        let paths: Vec<Vec<String>> = self.gate_family(sample, node).into_iter().filter_map(|k| self.states[sample].tree.path(k).ok()).collect();
        self.as_one_step(|s| {
            let mut n = 0;
            for p in paths {
                if let Some(k) = s.find_path(sample, &p) {
                    n = n.max(s.update_group_from(sample, k)?);
                }
            }
            // nothing moves here, but Undo pressed in this sample must find the step
            s.snapshot(sample);
            Ok(n)
        })
    }

    /// Put these samples (all of them that have their own position, for `None`) back to the shared one. Returns how
    /// many went back.
    pub fn back_to_shared(&mut self, sample: usize, node: NodeId, which: Option<usize>) -> Result<usize, String> {
        let paths: Vec<Vec<String>> = self.gate_family(sample, node).into_iter().filter_map(|k| self.states[sample].tree.path(k).ok()).collect();
        self.sharing(sample, node).ok_or("This gate is not shared")?;
        self.as_one_step(|s| {
            let mut back = std::collections::BTreeSet::new();
            for path in &paths {
                let Some(from) = s.find_path(sample, path) else { continue };
                let own = s.sharing(sample, from).map(|h| h.own).unwrap_or_default();
                for o in own.into_iter().filter(|o| which.map_or(true, |w| w == *o)) {
                    if let Some(n) = s.find_path(o, path) {
                        s.revert_to_group(o, n)?;
                        back.insert(o);
                    }
                }
            }
            if !back.is_empty() && !back.contains(&sample) {
                s.snapshot(sample);
            }
            Ok(back.len())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f64, x1: f64) -> Gate {
        Gate::new(GateKind::Rectangle, "FSC-A", Some("SSC-A"), vec![x0, x1], vec![0.0, 300.0]).unwrap()
    }

    /// Four samples sharing the gate "A" (100 to 600), moving together.
    fn four() -> (Session, Vec<NodeId>) {
        let mut s = Session::new();
        for i in 0..4 {
            let data: Vec<f32> = (0..2000).flat_map(|k| [((k * 37 + i * 11) % 1000) as f32, ((k * 11 + i * 7) % 500) as f32]).collect();
            s.add_sample(LoadedSample::synthetic(&format!("s{i}.fcs"), &["FSC-A", "SSC-A"], vec![1000.0, 1000.0], data));
        }
        s.all_synced = true;
        let a = s.add_gate_set(0, GateTree::ROOT, vec![("A".into(), rect(100.0, 600.0))]).unwrap()[0];
        s.apply_to_all(0, a).unwrap();
        let ids = (0..4).map(|i| s.find_path(i, &["A".into()]).unwrap()).collect();
        (s, ids)
    }

    fn lows(s: &Session, n: &[NodeId]) -> Vec<f64> {
        n.iter().enumerate().map(|(i, &k)| s.gate_of(i, k).unwrap().xs[0]).collect()
    }

    fn own(s: &Session, n: NodeId) -> Vec<usize> {
        s.sharing(0, n).unwrap().own
    }

    #[test]
    fn one_undo_takes_a_shared_move_back_in_every_sample_and_none_looks_changed() {
        let (mut s, n) = four();
        s.edit_gate(1, n[1], rect(200.0, 600.0)).unwrap();
        assert_eq!(lows(&s, &n), [200.0; 4]);
        assert_eq!(s.undo_linked(1).unwrap().samples, [0, 1, 2, 3]);
        assert_eq!(lows(&s, &n), [100.0; 4]);
        assert!(own(&s, n[0]).is_empty(), "the shared version went back too");
        assert_eq!(s.redo_linked(3).unwrap().samples, [0, 1, 2, 3], "redo from any of them");
        assert_eq!(lows(&s, &n), [200.0; 4]);
        assert!(own(&s, n[0]).is_empty());
        // step by step, as the agent's undo does it: the shared version follows with the last sample
        for i in 0..4 {
            s.undo(i);
        }
        assert!(lows(&s, &n) == [100.0; 4] && own(&s, n[0]).is_empty());
    }

    #[test]
    fn a_sample_with_its_own_position_keeps_to_itself_both_ways() {
        let (mut s, n) = four();
        s.only_here(|s| s.edit_gate(2, n[2], rect(300.0, 600.0))).unwrap();
        assert_eq!((lows(&s, &n), own(&s, n[0])), (vec![100.0, 100.0, 300.0, 100.0], vec![2]));
        s.edit_gate(0, n[0], rect(150.0, 600.0)).unwrap();
        assert_eq!(lows(&s, &n), [150.0, 150.0, 300.0, 150.0], "a shared move leaves it");
        s.edit_gate(2, n[2], rect(310.0, 600.0)).unwrap();
        assert_eq!(lows(&s, &n), [150.0, 150.0, 310.0, 150.0], "and a plain move there leaves the others");
        // the shared move is undone from sample 0; sample 2's own steps stay
        s.undo_linked(0).unwrap();
        assert_eq!((lows(&s, &n), own(&s, n[0])), (vec![100.0, 100.0, 310.0, 100.0], vec![2]));
        assert_eq!(s.back_to_shared(0, n[0], None).unwrap(), 1);
        assert!(lows(&s, &n) == [100.0; 4] && own(&s, n[0]).is_empty());
        s.undo_linked(2).unwrap();
        assert_eq!(lows(&s, &n)[2], 310.0);
        s.update_group_from(2, n[2]).unwrap();
        assert!(lows(&s, &n) == [310.0; 4] && own(&s, n[0]).is_empty(), "its position given to all");
        s.undo_linked(0).unwrap();
        assert_eq!((lows(&s, &n), own(&s, n[0])), (vec![100.0, 100.0, 310.0, 100.0], vec![2]));
    }

    #[test]
    fn a_move_can_be_kept_in_one_sample_after_the_fact_and_undone_there() {
        let (mut s, n) = four();
        let seq = s.undo_seq();
        s.edit_gate(1, n[1], rect(200.0, 600.0)).unwrap();
        assert_eq!(s.keep_only_in(1, seq), 3);
        assert_eq!((lows(&s, &n), own(&s, n[0])), (vec![100.0, 200.0, 100.0, 100.0], vec![1]));
        assert!(!s.can_redo(0), "the others have nothing to do again");
        s.undo_linked(1).unwrap();
        assert!(lows(&s, &n) == [100.0; 4] && own(&s, n[0]).is_empty());
        s.redo_linked(1).unwrap();
        assert_eq!((lows(&s, &n), own(&s, n[0])), (vec![100.0, 200.0, 100.0, 100.0], vec![1]));
    }

    #[test]
    fn a_sample_changed_since_is_named_when_a_shared_move_is_undone() {
        let (mut s, n) = four();
        s.edit_gate(0, n[0], rect(200.0, 600.0)).unwrap();
        s.only_here(|s| s.edit_gate(3, n[3], rect(250.0, 600.0))).unwrap();
        assert_eq!(s.undo_linked(0).unwrap(), Reached { samples: vec![0, 1, 2], kept: vec![3] });
        assert_eq!((lows(&s, &n), own(&s, n[0])), (vec![100.0, 100.0, 100.0, 250.0], vec![3]));
    }

    #[test]
    fn an_own_position_can_be_given_before_it_differs_and_is_saved() {
        let (mut s, n) = four();
        s.give_own(1, n[1]).unwrap();
        assert_eq!(own(&s, n[0]), [1]);
        s.edit_gate(1, n[1], rect(222.0, 600.0)).unwrap();
        s.edit_gate(1, n[1], rect(100.0, 600.0)).unwrap();
        assert_eq!((lows(&s, &n), own(&s, n[0])), (vec![100.0; 4], vec![1]), "back on the shared place it is still its own");
        let doc = s.groups_to_json();
        s.groups_from_json(&doc);
        assert_eq!(own(&s, n[0]), [1]);
        s.back_to_shared(1, n[1], Some(1)).unwrap();
        assert!(own(&s, n[0]).is_empty());
        s.undo_linked(1).unwrap();
        assert_eq!(own(&s, n[0]), [1]);
    }

    #[test]
    fn a_shared_quadrant_moves_as_one_step_and_a_new_gate_is_taken_back_everywhere() {
        let (mut s, _) = four();
        s.draw_target = DrawTarget::app_default();
        let q = s.add_quadrants(0, GateTree::ROOT, ("FSC-A", &ScaleSpec::Identity), ("SSC-A", &ScaleSpec::Identity), 500.0, 250.0).unwrap();
        s.move_quadrants(0, q[0], 400.0, 250.0).unwrap();
        assert!((0..4).all(|i| s.undo_steps_after(i, 0) == 3), "one step per action in every sample");
        s.undo_linked(3).unwrap();
        let path = s.tree(0).path(q[0]).unwrap();
        assert!((0..4).all(|i| s.gate_of(i, s.find_path(i, &path).unwrap()).unwrap().xs[0] == 500.0));
        s.undo_linked(2).unwrap();
        assert!((0..4).all(|i| s.find_path(i, &path).is_none()));
        assert_eq!(s.applied.len(), 1, "only A is still shared");
    }
}
