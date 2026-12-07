//! `assign_panel` for AI agents: which marker should go on which dye. Bright dyes go to dim, important markers;
//! co-expressed markers are kept off similar dyes and off dyes that spread into each other (`sf_core::panel`:
//! Hungarian assignment on brightness, then simulated annealing with the pairwise penalties, seeded). The dye
//! signatures come from the single-stain controls of this workspace (as spectral_unmix builds them) or are given.
//! Read-only: it changes nothing.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::panel::{assign_panel, AssignConfig, DyeOption, MarkerSpec};

type R<T> = Result<T, String>;

fn level(v: Option<&Json>) -> R<f64> {
    match v {
        None => Ok(1.0),
        Some(j) => match (j.as_f64(), j.as_str()) {
            (Some(x), _) if x.is_finite() && x > 0.0 => Ok(x),
            (_, Some("dim")) | (_, Some("low")) => Ok(0.1),
            (_, Some("medium")) | (_, Some("intermediate")) => Ok(1.0),
            (_, Some("bright")) | (_, Some("high")) => Ok(10.0),
            _ => Err("expression is dim, medium, bright or a positive number (relative antigen density, 1 = typical)".into()),
        },
    }
}

impl App {
    pub(super) fn run_panel_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "assign_panel" => self.p_assign(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn p_assign(&mut self, input: &Json) -> R<String> {
        // dye signatures, detectors x dyes
        let (dye_names, d, m_det_dye, source) = match input.get("signatures").and_then(Json::as_arr) {
            Some(list) if !list.is_empty() => {
                let mut names = Vec::new();
                let mut sigs: Vec<Vec<f64>> = Vec::new();
                for s in list {
                    names.push(s.get("dye").and_then(Json::as_str).ok_or("every signature needs its dye")?.to_string());
                    let v: Vec<f64> = s.get("signature").and_then(Json::as_arr).ok_or("every signature needs 'signature', its value in each detector")?.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect();
                    if v.iter().any(|x| !x.is_finite() || *x < 0.0) {
                        return Err(format!("the signature of {} must be non-negative numbers", names.last().unwrap()));
                    }
                    sigs.push(v);
                }
                let d = sigs[0].len();
                if d == 0 || sigs.iter().any(|s| s.len() != d) {
                    return Err("every signature needs the same number of detectors".into());
                }
                let m: Vec<f64> = (0..d).flat_map(|j| sigs.iter().map(move |s| s[j])).collect();
                (names, d, m, "the signatures given".to_string())
            }
            _ => {
                if self.spec.model.is_none() {
                    // the control table the user filled is kept; it is guessed from file names only when empty
                    if self.spec.roles.len() != self.session.samples().len() {
                        self.spectral_guess_roles();
                    }
                    self.spectral_build().map_err(|e| format!("no dye signatures: run spectral_unmix with the single-stain controls first, or give 'signatures' ({e})"))?;
                }
                let m = self.spec.model.as_ref().unwrap();
                let (f, d) = (m.f(), m.d());
                let mt: Vec<f64> = (0..d).flat_map(|j| (0..f).map(move |k| (j, k))).map(|(j, k)| m.m[k * d + j]).collect();
                (m.fluors.clone(), d, mt, format!("the {} single-stain controls of this workspace", f))
            }
        };
        let f = dye_names.len();
        let dye_ix = |n: &str| dye_names.iter().position(|x| x.eq_ignore_ascii_case(n)).ok_or(format!("no dye '{n}' (dyes: {})", dye_names.join(", ")));
        let bright = input.get("dye_brightness");
        let mut given_brightness = false;
        let dyes: Vec<DyeOption> = dye_names
            .iter()
            .map(|n| {
                let b = bright.and_then(|o| o.get(n)).and_then(Json::as_f64);
                given_brightness |= b.is_some();
                DyeOption { name: n.clone(), brightness: b.filter(|x| x.is_finite() && *x > 0.0).unwrap_or(1.0) }
            })
            .collect();
        let list = input.get("markers").and_then(Json::as_arr).filter(|a| !a.is_empty()).ok_or("give 'markers': each with its name, and optionally expression, importance and the dyes it is available on")?;
        let mut markers = Vec::new();
        for mk in list {
            let name = mk.get("name").and_then(Json::as_str).ok_or("every marker needs its name")?.to_string();
            let allowed = match mk.get("dyes").and_then(Json::as_arr) {
                Some(a) if !a.is_empty() => Some(a.iter().map(|x| dye_ix(x.as_str().unwrap_or(""))).collect::<R<Vec<_>>>()?),
                _ => None,
            };
            let importance = mk.get("importance").and_then(Json::as_f64).unwrap_or(1.0);
            markers.push(MarkerSpec { expression: level(mk.get("expression")).map_err(|e| format!("{name}: {e}"))?, importance, allowed_dyes: allowed, name });
        }
        let k = markers.len();
        let mk_ix = |n: &str| markers.iter().position(|m| m.name.eq_ignore_ascii_case(n)).ok_or(format!("no marker '{n}' among the markers given"));
        let mut coexp = vec![0.0; k * k];
        for pair in input.get("co_expressed").and_then(Json::as_arr).unwrap_or(&[]) {
            let p = pair.as_arr().ok_or("co_expressed is a list of marker pairs, e.g. [[\"CD4\",\"CD25\"]]")?;
            if p.len() < 2 {
                return Err("each co_expressed pair names two markers".into());
            }
            let (a, b) = (mk_ix(p[0].as_str().unwrap_or(""))?, mk_ix(p[1].as_str().unwrap_or(""))?);
            let w = p.get(2).and_then(Json::as_f64).unwrap_or(1.0).max(0.0);
            coexp[a * k + b] = w;
            coexp[b * k + a] = w;
        }
        let cfg = AssignConfig { seed: input.get("seed").and_then(Json::as_f64).map(|s| s as u64).unwrap_or(1), ..Default::default() };
        let r = assign_panel(&markers, &dyes, &m_det_dye, d, &coexp, &cfg).map_err(|e| e.0)?;
        let mut t = format!("Panel assignment of {k} markers to {f} dyes, signatures from {source} ({d} detectors), method {}:\n", r.method);
        for (i, mk) in markers.iter().enumerate() {
            let j = r.dye_of_marker[i];
            t.push_str(&format!("  {} -> {} (expression {}, importance {}, dye brightness {})\n", mk.name, dyes[j].name, mk.expression, mk.importance, dyes[j].brightness));
        }
        let unused: Vec<&str> = (0..f).filter(|j| !r.dye_of_marker.contains(j)).map(|j| dye_names[j].as_str()).collect();
        if !unused.is_empty() {
            t.push_str(&format!("Dyes left free: {}.\n", unused.join(", ")));
        }
        let s = &r.score;
        t.push_str(&format!(
            "Score {:.3} = brightness benefit {:.3} - similarity penalty {:.3} - spreading penalty {:.3}; assigning by brightness alone would score {:.3} (its penalties {:.3} and {:.3}). The score ranks options; it is not a measured quantity.\n",
            s.total, s.benefit, s.similarity_penalty, s.spreading_penalty, r.brightness_only.total, r.brightness_only.similarity_penalty, r.brightness_only.spreading_penalty
        ));
        let mut notes: Vec<String> = Vec::new();
        if !given_brightness {
            notes.push("No dye brightness was given, so every dye counted as equally bright and only the pairwise penalties separated them: give dye_brightness (e.g. each dye's stain index on this instrument) for a real recommendation.".into());
        }
        if !coexp.iter().any(|&c| c > 0.0) {
            notes.push("No co-expressed pairs were given, so similar dyes were not kept apart: name markers found on the same cells in co_expressed.".into());
        }
        notes.extend(r.notes.iter().map(|n| format!("Note: {n}")));
        for n in &notes {
            t.push_str(n);
            t.push('\n');
        }
        // the Panel Designer screen reads this report, so its numbers are this tool's
        self.pd.report = Some(super::panel_view::PanelReport {
            source: source.clone(),
            detectors: d,
            method: r.method.to_string(),
            rows: markers.iter().enumerate().map(|(i, mk)| (mk.name.clone(), mk.expression, dyes[r.dye_of_marker[i]].name.clone())).collect(),
            brightness: dyes.iter().map(|x| (x.name.clone(), x.brightness)).collect(),
            given_brightness,
            unused: unused.iter().map(|x| x.to_string()).collect(),
            score: s.total,
            brightness_only: r.brightness_only.total,
            notes,
        });
        t.push_str("Nothing was changed. Check the chosen dyes with spectral_unmix on single-stain controls before ordering reagents.");
        Ok(t)
    }
}
