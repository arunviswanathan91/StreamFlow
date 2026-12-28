//! Agent input in the forms people write it, turned into the forms the commands take, before any command runs
//! (plan E7). Driven by each command's own input schema, so only fields that are samples or population paths change:
//! - a sample given by name ("donor3_stim.fcs", "donor3_stim", or a unique part of the name) where a sample number
//!   is expected, alone or in a list or in a group's list; a number written as text ("3") too;
//! - a population path written as one string, "Lymphocytes > CD3+", "Lymphocytes/CD3+" or "Lymphocytes ▸ CD3+",
//!   where a list of names is expected (a name that itself contains '/' is kept whole when it exists as written);
//! - a single string where a list of channels or markers is expected.
//!
//! Channels are already found by marker as well as by detector (`find_channel`).

use super::App;
use crate::assist::tools;
use sf_core::json::Json;
use std::collections::BTreeMap;

/// Integer fields that hold a sample number.
const SAMPLE_KEYS: [&str; 4] = ["sample", "unstained", "control_sample", "stained"];
/// List-of-integer fields that hold sample numbers.
const SAMPLE_LIST_KEYS: [&str; 3] = ["samples", "positive_controls", "negative_controls"];
/// List-of-name fields that hold one population path.
const PATH_KEYS: [&str; 8] = ["population", "y_population", "parent", "positive", "negative", "drift_population", "control_population", "beads"];

impl App {
    /// The sample a name stands for: the exact name, then ignoring case, then without the .fcs extension, then a
    /// unique part of the name. Several matches is an error naming them.
    pub(super) fn sample_by_name(&self, want: &str) -> Result<usize, String> {
        let want = want.trim();
        if let Ok(i) = want.parse::<usize>() {
            return Ok(i);
        }
        let names: Vec<String> = self.session.samples().iter().map(|s| s.name.clone()).collect();
        let stem = |s: &str| s.strip_suffix(".fcs").or_else(|| s.strip_suffix(".FCS")).unwrap_or(s).to_ascii_lowercase();
        let low = want.to_ascii_lowercase();
        let tries: [Box<dyn Fn(&str) -> bool>; 4] = [Box::new(|n: &str| n == want), Box::new(|n: &str| n.to_ascii_lowercase() == low), Box::new(|n: &str| stem(n) == stem(want)), Box::new(|n: &str| n.to_ascii_lowercase().contains(&low))];
        for t in &tries {
            let hits: Vec<usize> = (0..names.len()).filter(|&i| t(&names[i])).collect();
            match hits.len() {
                0 => continue,
                1 => return Ok(hits[0]),
                _ => return Err(format!("sample \"{want}\" matches {} samples: {}; give the number or the full name", hits.len(), hits.iter().map(|&i| format!("{i} {}", names[i])).collect::<Vec<_>>().join(", "))),
            }
        }
        Err(format!("no sample named \"{want}\"; samples: {}", names.iter().enumerate().map(|(i, n)| format!("{i} {n}")).collect::<Vec<_>>().join(", ")))
    }

    /// A population path written as one string, split at " > ", "▸" and '/' (a '/' inside an existing population
    /// name of `sample` is kept); a leading "All Events" is dropped.
    pub(super) fn path_from_text(&self, text: &str, sample: usize) -> Vec<String> {
        let t = text.trim();
        let split = |sep: &[&str]| -> Vec<String> {
            let mut parts = vec![t.to_string()];
            for s in sep {
                parts = parts.iter().flat_map(|p| p.split(s).map(|x| x.trim().to_string()).collect::<Vec<_>>()).collect();
            }
            parts.into_iter().filter(|p| !p.is_empty()).collect()
        };
        let strip = |mut v: Vec<String>| {
            if v.first().is_some_and(|f| f.eq_ignore_ascii_case("All Events")) {
                v.remove(0);
            }
            v
        };
        if t.is_empty() || t.eq_ignore_ascii_case("All Events") {
            return vec![];
        }
        let hard = strip(split(&[" > ", "▸", ">"]));
        // '/' may separate populations or sit inside a name ("CD3+/hi"): walk the tree, at each level taking the
        // longest run of '/'-pieces that names a child; where the tree has no such child, every '/' separates
        let pieces: Vec<Vec<String>> = hard.iter().map(|h| h.split('/').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).collect();
        let plain: Vec<String> = pieces.iter().flatten().cloned().collect();
        if sample >= self.session.samples().len() {
            return plain;
        }
        let tree = self.session.tree(sample);
        let mut out = Vec::new();
        for seg in &pieces {
            let mut i = 0;
            while i < seg.len() {
                let found = (1..=seg.len() - i).rev().find_map(|len| {
                    let name = seg[i..i + len].join("/");
                    let mut path: Vec<&str> = out.iter().map(String::as_str).collect();
                    path.push(&name);
                    tree.find(&path).map(|_| (len, name))
                });
                match found {
                    Some((len, name)) => {
                        out.push(name);
                        i += len;
                    }
                    None => return plain,
                }
            }
        }
        out
    }

    /// The agent's input with samples by name and paths as strings turned into what the command takes.
    pub(super) fn normalize_input(&self, name: &str, input: &Json) -> Result<Json, String> {
        let (Some(schema), Json::Obj(fields)) = (tools::schema(name), input) else {
            return Ok(input.clone());
        };
        let Some(props) = schema.get("properties").and_then(Json::as_obj).cloned() else {
            return Ok(input.clone());
        };
        let mut out: BTreeMap<String, Json> = fields.clone();
        let ty = |k: &str| props.get(k).and_then(|p| p.get("type")).and_then(Json::as_str).map(str::to_string);
        let item_ty = |k: &str| props.get(k).and_then(|p| p.get("items")).and_then(|i| i.get("type")).and_then(Json::as_str).map(str::to_string);
        // samples first: the sample a path is looked up in
        for k in SAMPLE_KEYS {
            if let Some(Json::Str(s)) = out.get(k).cloned() {
                if ty(k).as_deref() == Some("integer") {
                    out.insert(k.to_string(), Json::num(self.sample_by_name(&s).map_err(|e| format!("{k}: {e}"))? as f64));
                }
            }
        }
        for k in SAMPLE_LIST_KEYS {
            if item_ty(k).as_deref() != Some("integer") {
                continue;
            }
            match out.get(k).cloned() {
                // every sample, unless a file is really called "all"
                Some(Json::Str(s)) if ["all", "all_samples"].contains(&s.trim().to_ascii_lowercase().as_str()) && !self.session.samples().iter().any(|f| f.name.to_ascii_lowercase().trim_end_matches(".fcs") == s.trim().to_ascii_lowercase()) => {
                    out.insert(k.to_string(), Json::Arr((0..self.session.samples().len()).map(|i| Json::num(i as f64)).collect()));
                }
                Some(Json::Str(s)) => {
                    out.insert(k.to_string(), Json::Arr(vec![Json::num(self.sample_by_name(&s).map_err(|e| format!("{k}: {e}"))? as f64)]));
                }
                Some(Json::Arr(a)) if a.iter().any(|v| matches!(v, Json::Str(_))) => {
                    let v = a.iter().map(|v| match v {
                        Json::Str(s) => self.sample_by_name(s).map(|i| Json::num(i as f64)).map_err(|e| format!("{k}: {e}")),
                        o => Ok(o.clone()),
                    });
                    out.insert(k.to_string(), Json::Arr(v.collect::<Result<_, _>>()?));
                }
                _ => {}
            }
        }
        // groups {"A": [0, "donor2.fcs"], ...}
        if ty("groups").as_deref() == Some("object") {
            if let Some(Json::Obj(g)) = out.get("groups").cloned() {
                let mut ng = BTreeMap::new();
                for (gname, members) in g {
                    let m = match members {
                        Json::Arr(a) => Json::Arr(a.iter().map(|v| match v {
                            Json::Str(s) => self.sample_by_name(s).map(|i| Json::num(i as f64)).map_err(|e| format!("groups.{gname}: {e}")),
                            o => Ok(o.clone()),
                        }).collect::<Result<_, _>>()?),
                        Json::Str(s) => Json::Arr(vec![Json::num(self.sample_by_name(&s).map_err(|e| format!("groups.{gname}: {e}"))? as f64)]),
                        o => o,
                    };
                    ng.insert(gname, m);
                }
                out.insert("groups".into(), Json::Obj(ng));
            }
        }
        let sample = out.get("sample").and_then(Json::as_f64).map(|v| v as usize).or_else(|| out.get("samples").and_then(Json::as_arr).and_then(|a| a.first()).and_then(Json::as_f64).map(|v| v as usize)).unwrap_or(0);
        let path_json = |p: Vec<String>| Json::Arr(p.into_iter().map(Json::Str).collect());
        for k in PATH_KEYS {
            if ty(k).as_deref() == Some("array") && item_ty(k).as_deref() == Some("string") {
                if let Some(Json::Str(s)) = out.get(k).cloned() {
                    out.insert(k.to_string(), path_json(self.path_from_text(&s, sample)));
                }
            }
        }
        if let Some(Json::Arr(a)) = out.get("populations").cloned() {
            if ty("populations").as_deref() == Some("array") && item_ty("populations").as_deref() == Some("array") {
                out.insert("populations".into(), Json::Arr(a.into_iter().map(|v| if let Json::Str(s) = &v { path_json(self.path_from_text(s, sample)) } else { v }).collect()));
            }
        }
        // one name where a list of names is expected
        for k in ["channels", "markers", "dyes", "detectors", "metrics"] {
            if ty(k).as_deref() == Some("array") && item_ty(k).as_deref() == Some("string") {
                if let Some(Json::Str(s)) = out.get(k).cloned() {
                    out.insert(k.to_string(), Json::Arr(vec![Json::Str(s)]));
                }
            }
        }
        Ok(Json::Obj(out))
    }
}
