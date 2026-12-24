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

fn range(v: Option<&Json>, what: &str) -> R<Option<(f64, f64)>> {
    match v.and_then(Json::as_arr) {
        None => Ok(None),
        Some([a, b]) => match (a.as_f64(), b.as_f64()) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() => Ok(Some((a.min(b), a.max(b)))),
            _ => Err(format!("{what} is [min, max] in nm")),
        },
        Some(_) => Err(format!("{what} is [min, max] in nm")),
    }
}

fn opt_nm(x: Option<f64>) -> String {
    x.map(|v| format!("{v:.0} nm")).unwrap_or_else(|| "?".into())
}

/// One dye as find_dyes prints it.
pub fn dye_line(d: &sf_core::dyelib::Dye) -> String {
    let mut t = format!("{}: ex {}, em {}", d.name, opt_nm(d.ex_max_nm), opt_nm(d.em_max_nm));
    if let Some(l) = d.laser_nm {
        t.push_str(&format!(", {l:.0} nm laser"));
    }
    if let Some(f) = &d.filter {
        t.push_str(&format!(", filter {f}"));
    }
    if let Some(b) = d.brightness {
        t.push_str(&format!(", brightness {b}/5"));
    }
    if d.tandem == Some(true) {
        t.push_str(", tandem");
    }
    t.push_str(&match (d.has_spectra(), d.excitation_is_absorption) {
        (false, _) => ", no spectra".to_string(),
        (true, true) => format!(", spectra (absorption, {})", d.note.as_deref().unwrap_or("measured")),
        (true, false) => ", spectra".to_string(),
    });
    t.push_str(&format!(" [{}]", d.source));
    t
}

/// `find_dyes`: search the dye library, or compare named dyes pairwise.
pub fn find_dyes(lib: &sf_core::dyelib::DyeLibrary, input: &Json) -> ToolOutput {
    let r = (|| -> R<String> {
        if lib.is_empty() {
            return Err(format!("the dye library is empty: {}", crate::dye_library::where_text()));
        }
        let mut t = format!("{}.\n", lib.summary());
        if let Some(list) = input.get("compare").and_then(Json::as_arr) {
            let names: Vec<&str> = list.iter().filter_map(Json::as_str).collect();
            if names.len() < 2 || names.len() > 30 {
                return Err("compare names 2 to 30 dyes".into());
            }
            let mut dyes = Vec::new();
            let mut missing = Vec::new();
            for n in &names {
                match lib.get(n).or_else(|| lib.match_label(n)) {
                    Some(d) => dyes.push(d),
                    None => missing.push(*n),
                }
            }
            if !missing.is_empty() {
                t.push_str(&format!("Not in the library: {}.\n", missing.join(", ")));
            }
            for d in &dyes {
                t.push_str(&format!("  {}\n", dye_line(d)));
            }
            let mut pairs = Vec::new();
            for i in 0..dyes.len() {
                for j in i + 1..dyes.len() {
                    match sf_core::dyelib::similarity(dyes[i], dyes[j]) {
                        Some(s) => pairs.push((s, format!("{} ~ {}: {s:.2}", dyes[i].name, dyes[j].name))),
                        None => pairs.push((-1.0, format!("{} ~ {}: no similarity (a dye has no emission spectrum)", dyes[i].name, dyes[j].name))),
                    }
                }
            }
            pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
            t.push_str("Predicted similarity (published spectra on a generic 355/405/488/561/640 nm instrument; 0.70 or more: expect spillover and spread, 0.90 or more: nearly identical), most alike first:\n");
            for (_, l) in pairs {
                t.push_str(&format!("  {l}\n"));
            }
            return Ok(t.trim_end().to_string());
        }
        let q = input.get("query").and_then(Json::as_str).unwrap_or("");
        let ex = range(input.get("excitation_nm"), "excitation_nm")?;
        let em = range(input.get("emission_nm"), "emission_nm")?;
        let laser = input.get("laser_nm").and_then(Json::as_f64);
        let limit = input.get("limit").and_then(Json::as_f64).map(|x| x.clamp(1.0, 500.0) as usize).unwrap_or(25);
        let hits = lib.search(q, ex, em, laser);
        if hits.is_empty() {
            t.push_str("No dye matches.");
            return Ok(t);
        }
        t.push_str(&format!("{} dye(s) match{}:\n", hits.len(), if hits.len() > limit { format!(", the first {limit}") } else { String::new() }));
        for d in hits.iter().take(limit) {
            t.push_str(&format!("  {}\n", dye_line(d)));
        }
        Ok(t.trim_end().to_string())
    })();
    r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err)
}

impl App {
    pub(super) fn run_panel_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "assign_panel" => self.p_assign(input),
            "find_dyes" => return Some(find_dyes(&crate::dye_library::get(), input)),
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
            signatures: {
                let mut used = r.dye_of_marker.clone();
                used.sort_unstable();
                used.dedup();
                (used.iter().map(|&j| dye_names[j].clone()).collect(), (0..d).flat_map(|i| used.iter().map(move |&j| (i, j))).map(|(i, j)| m_det_dye[i * f + j]).collect())
            },
        });
        t.push_str("Nothing was changed. Check the chosen dyes with spectral_unmix on single-stain controls before ordering reagents.");
        Ok(t)
    }
}

#[cfg(test)]
mod dye_tests {
    use super::*;
    use sf_core::dyelib::{Dye, DyeLibrary};

    fn d(name: &str, ex: f64, em: f64, laser: f64) -> Dye {
        let g = |c: f64| (300..=850).map(|x| (x as f64, (-((x as f64) - c).powi(2) / 800.0).exp())).collect::<Vec<_>>();
        Dye { name: name.into(), aliases: vec![], ex_max_nm: Some(ex), em_max_nm: Some(em), laser_nm: Some(laser), filter: Some("530/30".into()), brightness: Some(4), stain_index: None, tandem: Some(false), excitation: g(ex), emission: g(em), excitation_is_absorption: false, source: "t.json".into(), note: None }
    }

    #[test]
    fn find_dyes_searches_and_compares() {
        let lib = DyeLibrary::from_dyes(vec![d("FITC", 495.0, 519.0, 488.0), d("BB515", 490.0, 515.0, 488.0), d("BV421", 405.0, 421.0, 405.0)]);
        let j = |s: &str| Json::parse(s).unwrap();
        let r = find_dyes(&lib, &j(r#"{"emission_nm":[500,530]}"#));
        assert!(!r.is_error && r.text.contains("2 dye(s) match") && r.text.contains("FITC: ex 495 nm, em 519 nm, 488 nm laser, filter 530/30, brightness 4/5"), "{}", r.text);
        let r = find_dyes(&lib, &j(r#"{"laser_nm":405}"#));
        assert!(r.text.contains("1 dye(s) match") && r.text.contains("BV421"), "{}", r.text);
        let r = find_dyes(&lib, &j(r#"{"compare":["FITC","BB515","BV421","Nope"]}"#));
        assert!(r.text.contains("Not in the library: Nope") && r.text.contains("FITC ~ BB515: 0.9"), "{}", r.text);
        assert!(find_dyes(&lib, &j(r#"{"emission_nm":[500]}"#)).is_error);
        let empty = find_dyes(&DyeLibrary::default(), &j("{}"));
        assert!(empty.is_error && empty.text.contains("dye library is empty"), "{}", empty.text);
    }
}
