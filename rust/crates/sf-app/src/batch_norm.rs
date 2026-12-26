//! Batch effects across a study: detecting them (CytoBatchFlagR-style flags) and removing them (CytoNorm-style
//! quantile splines, `sf_core::batchnorm`), as channels the gating system can use.
//!
//! Normalisation never changes a file's own values: each normalised channel is added next to its source as
//! `Norm-<channel>` (e.g. `Norm-Comp-PE-A`), so gates drawn before stay where they were and the effect can be seen
//! by plotting one against the other. The model is saved with the workspace and re-applied when it is opened.
//!
//! Both work on the arcsinh scale (cofactor 150 for fluorescence, 5 for mass cytometry), where the quantile maps and
//! the EMD bins of the published methods are defined.

use crate::sample::LoadedSample;
use sf_core::batchnorm::NormModel;
use sf_core::json::Json;
use std::collections::BTreeMap;

pub const NORM_PREFIX: &str = "Norm-";

/// ComBat needs every event of every file at once, as f64: above this many it is refused.
pub const COMBAT_MAX_EVENTS: usize = 1_000_000;

/// How the batches are brought together.
#[derive(Debug, Clone)]
pub enum How {
    /// Per-channel quantile splines learned per batch (CytoNorm).
    Quantile(NormModel),
    /// ComBat on the events themselves: worked out again, from the same seed, when a workspace is opened.
    Combat {
        /// Inside groups of similar cells (the cyCombine approach) instead of on all cells of a batch.
        by_cluster: bool,
        /// Sample name -> the condition whose effect is protected.
        condition: BTreeMap<String, String>,
        seed: u64,
    },
}

/// A trained normalisation and what it applies to.
#[derive(Debug, Clone)]
pub struct NormSetup {
    pub how: How,
    /// The source channels, in the model's channel order.
    pub channels: Vec<String>,
    pub cofactor: f64,
    /// Sample name -> batch.
    pub batch_of: BTreeMap<String, String>,
    /// How it was trained, in words (for the methods text).
    pub description: String,
}

pub fn forward(v: f64, cofactor: f64) -> f64 {
    (v / cofactor).asinh()
}

pub fn back(t: f64, cofactor: f64) -> f64 {
    t.sinh() * cofactor
}

impl NormSetup {
    pub fn to_json(&self) -> Json {
        let mut batches = Json::obj();
        for (s, b) in &self.batch_of {
            batches = batches.with(s, Json::Str(b.clone()));
        }
        let how = match &self.how {
            How::Quantile(m) => m.to_json(),
            How::Combat { by_cluster, condition, seed } => {
                let of = condition.iter().fold(Json::obj(), |o, (s, c)| o.with(s, Json::Str(c.clone())));
                Json::obj().with("by_cluster", Json::Bool(*by_cluster)).with("condition", of).with("seed", Json::num(*seed as f64))
            }
        };
        Json::obj()
            .with(if matches!(self.how, How::Quantile(_)) { "model" } else { "combat" }, how)
            .with("channels", Json::Arr(self.channels.iter().map(|c| Json::Str(c.clone())).collect()))
            .with("cofactor", Json::num(self.cofactor))
            .with("batches", batches)
            .with("description", Json::Str(self.description.clone()))
    }

    pub fn from_json(j: &Json) -> Result<NormSetup, String> {
        let channels: Vec<String> = j.get("channels").and_then(Json::as_arr).ok_or("the saved normalisation lists no channels")?.iter().filter_map(|c| c.as_str().map(str::to_string)).collect();
        let how = match j.get("combat") {
            Some(c) => How::Combat {
                by_cluster: c.get("by_cluster").and_then(Json::as_bool).unwrap_or(true),
                condition: match c.get("condition") {
                    Some(Json::Obj(m)) => m.iter().filter_map(|(s, v)| Some((s.clone(), v.as_str()?.to_string()))).collect(),
                    _ => BTreeMap::new(),
                },
                seed: c.get("seed").and_then(Json::as_f64).unwrap_or(1.0) as u64,
            },
            None => {
                let model = NormModel::from_json(j.get("model").ok_or("the saved normalisation has no model")?)?;
                if channels.len() != model.n_channels {
                    return Err("the saved normalisation's channels do not match its model".into());
                }
                How::Quantile(model)
            }
        };
        let cofactor = j.get("cofactor").and_then(Json::as_f64).filter(|c| *c > 0.0).unwrap_or(150.0);
        let mut batch_of = BTreeMap::new();
        if let Some(Json::Obj(m)) = j.get("batches") {
            for (s, b) in m {
                if let Some(b) = b.as_str() {
                    batch_of.insert(s.clone(), b.to_string());
                }
            }
        }
        let description = j.get("description").and_then(Json::as_str).unwrap_or("").to_string();
        Ok(NormSetup { how, channels, cofactor, batch_of, description })
    }

    /// The `Norm-` columns for one sample (all its events), or `None` when the sample is in no batch of the model.
    pub fn columns_for(&self, s: &LoadedSample) -> Result<Option<(Vec<String>, Vec<Vec<f32>>, Vec<String>)>, String> {
        let How::Quantile(model) = &self.how else { return Err("ComBat corrects all files together".into()) };
        let Some(batch) = self.batch_of.get(&s.name) else { return Ok(None) };
        let d = s.channels.len();
        let mut names = Vec::new();
        let mut cols = Vec::new();
        let mut notes = Vec::new();
        for (k, ch) in self.channels.iter().enumerate() {
            let c = s.channel_index(ch).ok_or_else(|| format!("{}: has no channel {ch} (normalised on it)", s.name))?;
            let t: Vec<f64> = (0..s.n_events).map(|r| forward(s.events[r * d + c] as f64, self.cofactor)).collect();
            let a = model.apply_events(batch, k, None, &t)?;
            if a.unchanged_events > 0 {
                notes.push(format!("{}: {} events of {ch} left unchanged ({})", s.name, a.unchanged_events, a.notes.join("; ")));
            }
            names.push(format!("{NORM_PREFIX}{ch}"));
            cols.push(a.values.iter().map(|&v| if v.is_finite() { back(v, self.cofactor).clamp(f32::MIN as f64, f32::MAX as f64) as f32 } else { f32::NAN }).collect());
        }
        Ok(Some((names, cols, notes)))
    }

    /// ComBat's `Norm-` columns of every sample in a batch, by sample index, and what to know about the result.
    pub fn combat_columns(&self, samples: &[LoadedSample]) -> Result<(Vec<(usize, Vec<Vec<f32>>)>, Vec<String>), String> {
        let How::Combat { by_cluster, condition, seed } = &self.how else { return Err("not a ComBat normalisation".into()) };
        let names: Vec<&String> = self.batch_of.values().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let conditions: Vec<&String> = condition.values().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let used: Vec<usize> = (0..samples.len()).filter(|&i| self.batch_of.contains_key(&samples[i].name)).collect();
        let (p, total) = (self.channels.len(), used.iter().map(|&i| samples[i].n_events).sum::<usize>());
        let mut notes = Vec::new();
        if total > COMBAT_MAX_EVENTS {
            return Err(format!("ComBat corrects all events together, up to {COMBAT_MAX_EVENTS}; these files hold {total}. Use the quantile splines."));
        }
        if used.len() < self.batch_of.len() {
            notes.push(format!("{} of the {} normalised files are not loaded: the correction was worked out again without them and is not quite the same", self.batch_of.len() - used.len(), self.batch_of.len()));
        }
        if let Some(&i) = used.iter().find(|&&i| !conditions.is_empty() && !condition.contains_key(&samples[i].name)) {
            return Err(format!("{} has no condition: give every file one, or none", samples[i].name));
        }
        // events with a value that is not a number stay empty
        let (mut data, mut batch, mut cond, mut rows) = (Vec::with_capacity(total * p), Vec::with_capacity(total), Vec::with_capacity(total), Vec::with_capacity(total));
        for &i in &used {
            let (s, d) = (&samples[i], samples[i].channels.len());
            let at: Vec<usize> = self.channels.iter().map(|ch| s.channel_index(ch).ok_or_else(|| format!("{}: has no channel {ch} (normalised on it)", s.name))).collect::<Result<_, _>>()?;
            let b = names.iter().position(|n| **n == self.batch_of[&s.name]).unwrap();
            let c = condition.get(&s.name).and_then(|c| conditions.iter().position(|x| *x == c)).unwrap_or(0);
            for r in 0..s.n_events {
                let start = data.len();
                data.extend(at.iter().map(|&c| forward(s.events[r * d + c] as f64, self.cofactor)));
                if data[start..].iter().any(|v| !v.is_finite()) {
                    data.truncate(start);
                    continue;
                }
                batch.push(b);
                cond.push(c);
                rows.push((i, r));
            }
        }
        let n = rows.len();
        let fixed = if *by_cluster {
            let o = sf_core::cluster_combat::ClusterCombatOptions { seed: *seed, ..Default::default() };
            let r = sf_core::cluster_combat::cluster_combat(&data, n, p, &batch, (conditions.len() > 1).then_some(&cond[..]), &o)?;
            let m = &r.composition;
            let pct = |v: f64| format!("{:.0} %", 100.0 * v);
            // 10 points above chance is our own line, not a published one
            if m.overall_difference > m.overall_by_chance + 0.1 {
                notes.push(format!("Caution: the batches differ in their mix of cells by {} (chance alone gives about {}). ComBat then also moves cell types that never shifted; compare a population you know before trusting the Norm- channels.", pct(m.overall_difference), pct(m.overall_by_chance)));
            } else {
                notes.push(format!("The batches hold about the same mix of cells (they differ by {}, chance alone gives about {}).", pct(m.overall_difference), pct(m.overall_by_chance)));
            }
            if r.unchanged_cells > 0 {
                let why: Vec<String> = r.left_unchanged.iter().map(|l| format!("{} in groups {}", l.cells, match l.reason {
                    sf_core::cluster_combat::UnchangedReason::OneBatch => "found in one batch only",
                    sf_core::cluster_combat::UnchangedReason::TooFewCells => "with too few cells of a batch",
                    sf_core::cluster_combat::UnchangedReason::Refused => "ComBat could not fit",
                })).collect();
                notes.push(format!("{} of {n} events were left as they were: {}.", r.unchanged_cells, why.join(", ")));
            }
            r.corrected
        } else {
            let q = conditions.len().saturating_sub(1);
            let cov: Vec<f64> = cond.iter().flat_map(|&c| (1..=q).map(move |k| (c == k) as u8 as f64)).collect();
            notes.push("Caution: ComBat on all cells at once assumes that every batch holds the same mix of cell types.".into());
            sf_core::combat::combat(&data, n, p, &batch, (q > 0).then_some((&cov[..], q)), &Default::default())?.adjusted
        };
        if conditions.len() < 2 {
            notes.push("Caution: no condition was given, so a real difference between the batches is taken away with the rest.".into());
        }
        let mut out: Vec<(usize, Vec<Vec<f32>>)> = used.iter().map(|&i| (i, vec![vec![f32::NAN; samples[i].n_events]; p])).collect();
        let place: BTreeMap<usize, usize> = used.iter().enumerate().map(|(k, &i)| (i, k)).collect();
        for (e, &(i, r)) in rows.iter().enumerate() {
            for c in 0..p {
                out[place[&i]].1[c][r] = back(fixed[e * p + c], self.cofactor).clamp(f32::MIN as f64, f32::MAX as f64) as f32;
            }
        }
        Ok((out, notes))
    }
}

/// Values of `channels` on the arcsinh scale for some rows of a sample (`rows` = None: all events).
pub fn transformed(s: &LoadedSample, channels: &[String], rows: Option<&[usize]>, cofactor: f64) -> Result<Vec<Vec<f64>>, String> {
    let d = s.channels.len();
    let all: Vec<usize>;
    let rows = match rows {
        Some(r) => r,
        None => {
            all = (0..s.n_events).collect();
            &all
        }
    };
    channels
        .iter()
        .map(|ch| {
            let c = s.channel_index(ch).ok_or_else(|| format!("{}: has no channel {ch}", s.name))?;
            Ok(rows.iter().map(|&r| forward(s.events[r * d + c] as f64, cofactor)).filter(|v| v.is_finite()).collect())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::batchnorm::{BatchData, NormOptions};

    #[test]
    fn a_setup_round_trips_and_shifts_a_batch_onto_the_goal() {
        // batch B is batch A shifted up by 1 on the arcsinh scale
        let a: Vec<f64> = (0..2000).map(|i| (i as f64 / 2000.0) * 4.0).collect();
        let b: Vec<f64> = a.iter().map(|v| v + 1.0).collect();
        let model = NormModel::train(
            &[BatchData { batch_id: "A".into(), values: vec![a.clone()], cluster_labels: None }, BatchData { batch_id: "B".into(), values: vec![b.clone()], cluster_labels: None }],
            &NormOptions { goal: sf_core::batchnorm::Goal::Batch("A".into()), ..Default::default() },
        )
        .unwrap();
        let mut batch_of = BTreeMap::new();
        batch_of.insert("b.fcs".to_string(), "B".to_string());
        let setup = NormSetup { how: How::Quantile(model), channels: vec!["PE-A".into()], cofactor: 150.0, batch_of, description: "test".into() };
        let back_again = NormSetup::from_json(&setup.to_json()).unwrap();
        let ev: Vec<f32> = b.iter().map(|&t| super::back(t, 150.0) as f32).collect();
        let s = LoadedSample::synthetic("b.fcs", &["PE-A"], vec![262_144.0], ev);
        let (names, cols, _) = back_again.columns_for(&s).unwrap().unwrap();
        assert_eq!(names, vec!["Norm-PE-A".to_string()]);
        // the median of B lands on the median of A
        let med = |v: Vec<f64>| sf_core::stats::median(&v);
        let got = med(cols[0].iter().map(|&v| forward(v as f64, 150.0)).collect());
        assert!((got - med(a.clone())).abs() < 0.01, "{got}");
        let other = LoadedSample::synthetic("c.fcs", &["PE-A"], vec![262_144.0], vec![1.0; 10]);
        assert!(back_again.columns_for(&other).unwrap().is_none(), "a sample in no batch gets no Norm- channels");
    }
}
