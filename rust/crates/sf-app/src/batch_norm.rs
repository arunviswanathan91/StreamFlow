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

/// A trained normalisation and what it applies to.
#[derive(Debug, Clone)]
pub struct NormSetup {
    pub model: NormModel,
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
        Json::obj()
            .with("model", self.model.to_json())
            .with("channels", Json::Arr(self.channels.iter().map(|c| Json::Str(c.clone())).collect()))
            .with("cofactor", Json::num(self.cofactor))
            .with("batches", batches)
            .with("description", Json::Str(self.description.clone()))
    }

    pub fn from_json(j: &Json) -> Result<NormSetup, String> {
        let model = NormModel::from_json(j.get("model").ok_or("the saved normalisation has no model")?)?;
        let channels: Vec<String> = j.get("channels").and_then(Json::as_arr).ok_or("the saved normalisation lists no channels")?.iter().filter_map(|c| c.as_str().map(str::to_string)).collect();
        if channels.len() != model.n_channels {
            return Err("the saved normalisation's channels do not match its model".into());
        }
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
        Ok(NormSetup { model, channels, cofactor, batch_of, description })
    }

    /// The `Norm-` columns for one sample (all its events), or `None` when the sample is in no batch of the model.
    pub fn columns_for(&self, s: &LoadedSample) -> Result<Option<(Vec<String>, Vec<Vec<f32>>, Vec<String>)>, String> {
        let Some(batch) = self.batch_of.get(&s.name) else { return Ok(None) };
        let d = s.channels.len();
        let mut names = Vec::new();
        let mut cols = Vec::new();
        let mut notes = Vec::new();
        for (k, ch) in self.channels.iter().enumerate() {
            let c = s.channel_index(ch).ok_or_else(|| format!("{}: has no channel {ch} (normalised on it)", s.name))?;
            let t: Vec<f64> = (0..s.n_events).map(|r| forward(s.events[r * d + c] as f64, self.cofactor)).collect();
            let a = self.model.apply_events(batch, k, None, &t)?;
            if a.unchanged_events > 0 {
                notes.push(format!("{}: {} events of {ch} left unchanged ({})", s.name, a.unchanged_events, a.notes.join("; ")));
            }
            names.push(format!("{NORM_PREFIX}{ch}"));
            cols.push(a.values.iter().map(|&v| if v.is_finite() { back(v, self.cofactor) as f32 } else { f32::NAN }).collect());
        }
        Ok(Some((names, cols, notes)))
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
        let setup = NormSetup { model, channels: vec!["PE-A".into()], cofactor: 150.0, batch_of, description: "test".into() };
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
