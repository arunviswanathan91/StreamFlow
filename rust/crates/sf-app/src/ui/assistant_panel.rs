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
            "plan_panel" => self.p_plan(input),
            "rehearse_double_stain" => self.rh_tool(input),
            "find_dyes" => return Some(find_dyes(&crate::dye_library::get(), input)),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// `plan_panel`: the Panel Builder screen, filled in and fitted; the answer is what the screen then shows.
    fn p_plan(&mut self, input: &Json) -> R<String> {
        use super::panel_builder::{row_for, Act};
        use sf_core::antigens;
        use sf_core::panelbuild::{self as pb, Density, Kind, Marker, Priority};
        let txt = |j: &Json, k: &str| j.get(k).and_then(Json::as_str).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        // everything is read before anything changes, so a wrong word leaves the screen as it was
        let mut doc = self.pb_doc();
        if let Some(s) = txt(input, "species") {
            doc.species = match s.to_ascii_lowercase().as_str() {
                "human" => "human".into(),
                "mouse" => "mouse".into(),
                _ => return Err("species is human or mouse".into()),
            };
        }
        if let Some(c) = txt(input, "cytometer") {
            let ex = pb::example_cytometers();
            let k = ex.iter().position(|x| x.name.eq_ignore_ascii_case(&c)).or_else(|| ex.iter().position(|x| x.name.to_lowercase().contains(&c.to_lowercase()))).ok_or(format!("no cytometer '{c}'; the examples are: {}", ex.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join("; ")))?;
            doc.cytometer = ex[k].clone();
            doc.cytometer_example = k;
            for m in &mut doc.markers {
                if let Kind::Reserved(d) = &mut m.kind {
                    *d = None;
                }
            }
        }
        if let Some(b) = input.get("any_fluorochrome").and_then(Json::as_bool) {
            doc.any_dye = b;
        }
        if let Some(b) = input.get("fc_block").and_then(Json::as_bool) {
            doc.fc_block = b;
        }
        if let Some(b) = input.get("isotype_check").and_then(Json::as_bool) {
            doc.isotype_check = b;
        }
        if let Some(rows) = input.get("markers").and_then(Json::as_arr).filter(|r| !r.is_empty()) {
            let mut ms: Vec<Marker> = Vec::new();
            for r in rows {
                let name = r.as_str().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).or_else(|| txt(r, "name")).ok_or("every marker needs its name")?;
                if ms.iter().any(|m| antigens::same(&m.name, &name)) {
                    return Err(format!("{name} is in the list twice"));
                }
                let mut m = row_for(&name);
                if let Some(d) = txt(r, "density") {
                    m.density = Density::parse(&d).ok_or(format!("{name}: density is dim, medium or bright"))?;
                }
                if let Some(p) = txt(r, "priority") {
                    m.priority = Priority::parse(&p).ok_or(format!("{name}: priority is must, wanted or optional"))?;
                }
                if let Some(v) = r.get("intracellular").and_then(Json::as_bool) {
                    m.intracellular = v;
                }
                m.lock = txt(r, "dye");
                ms.push(m);
            }
            doc.pairs = (0..ms.len()).flat_map(|i| (i + 1..ms.len()).map(move |k| (i, k))).filter(|&(i, k)| antigens::co_expressed(&ms[i].name, &ms[k].name)).map(|(i, k)| (ms[i].name.clone(), ms[k].name.clone())).collect();
            if input.get("viability").and_then(Json::as_bool).unwrap_or(true) {
                let fixable = true;
                ms.push(Marker { name: "Viability".into(), density: Density::Bright, priority: Priority::Must, kind: Kind::Viability { fixable, in_dump: false }, ..Marker::default() });
            }
            doc.markers = ms;
            doc.shared.clear();
            doc.fmo = None;
        }
        let row = |doc: &sf_core::panelfile::PanelDoc, n: &str| doc.markers.iter().find(|m| m.kind == Kind::Antigen && antigens::same(&m.name, n)).map(|m| m.name.clone()).ok_or(format!("no antigen '{n}' in the panel"));
        for p in input.get("same_cells").and_then(Json::as_arr).unwrap_or(&[]) {
            let Some([a, b]) = p.as_arr() else { return Err("same_cells is a list of marker pairs, e.g. [[\"CD4\",\"CD25\"]]".into()) };
            let (a, b) = (row(&doc, a.as_str().unwrap_or(""))?, row(&doc, b.as_str().unwrap_or(""))?);
            if !doc.pairs.iter().any(|(x, y)| (*x == a && *y == b) || (*x == b && *y == a)) {
                doc.pairs.push((a, b));
            }
        }
        if let Some(list) = input.get("shared_colours").and_then(Json::as_arr) {
            doc.shared.clear();
            for x in list {
                let Some([a, b, by]) = x.as_arr() else { return Err("shared_colours is a list of [marker, marker, marker that tells them apart]".into()) };
                doc.shared.push([row(&doc, a.as_str().unwrap_or(""))?, row(&doc, b.as_str().unwrap_or(""))?, row(&doc, by.as_str().unwrap_or(""))?]);
            }
            let at = |n: &str| doc.markers.iter().position(|m| m.name == n).unwrap_or(0);
            let all: Vec<sf_core::panelroom::Share> = doc.shared.iter().map(|[a, b, by]| sf_core::panelroom::Share { a: at(a), b: at(b), by: at(by) }).collect();
            for (s, x) in all.iter().zip(&doc.shared) {
                if let Some(p) = sf_core::panelroom::share_problem(&doc.markers, &doc.pairs, &all, *s) {
                    return Err(format!("{} and {} cannot share a colour: {p}", x[0], x[1]));
                }
            }
        }
        if doc.markers.is_empty() {
            return Err("give 'markers': the antigens of the panel".into());
        }
        let before = self.pb_doc();
        if before != doc {
            self.pb_set_doc(doc);
            self.pb.previous = Some(before);
        }
        self.pb_apply(vec![Act::Suggest]);
        let Some(r) = self.pb_current().cloned() else { return Err(self.status.clone()) };
        let cyt = &self.pb.cyt;
        let mut t = format!("Panel for {} {} on {}: {} of {} rows have a fluorochrome. Predicted from spectra, not measured.\n", self.pb.species, if self.pb.full.fc_block { "(Fc receptors blocked)" } else { "(no Fc block)" }, cyt.name, r.placed(), self.pb.markers.iter().filter(|m| m.kind.takes_dye()).count());
        for (i, m) in self.pb.markers.iter().enumerate() {
            match (&r.assign[i], &r.why[i]) {
                (Some(d), Some(w)) => {
                    let det = cyt.detector(w.detector);
                    let share = self.pb_share_of(i).map_or(String::new(), |s| format!(", shared with {} and told apart by {}", self.pb.markers[if s.a == i { s.b } else { s.a }].name, self.pb.markers[s.by].name));
                    t.push_str(&format!("  {} ({}): {d} in {} {}, brightness {}, negatives {} as wide as alone{share}\n", m.name, m.density.word(), det.name, det.filter.label(), w.brightness.map_or("not rated".into(), |b| format!("{b} of 5")), super::panel_room::times(self.pb.full.sif.get(i).copied().unwrap_or(1.0))));
                }
                _ if m.kind.takes_dye() => t.push_str(&format!("  {} ({}): not placed, {}\n", m.name, m.density.word(), r.unplaced.iter().find(|u| u.0 == i).map_or("no reason given", |u| u.1.as_str()))),
                _ => {}
            }
        }
        for n in &r.notes {
            t.push_str(&format!("Note: {n}\n"));
        }
        if !self.pb.full.room.is_empty() {
            t.push_str(&format!("Room for one more (widest negatives of the panel now {}): {}.\n", super::panel_room::times(self.pb_widest()), self.pb.full.room.iter().map(|x| format!("{} in {} would make it {}", x.dye, cyt.detector(x.detector).name, super::panel_room::times(x.worst))).collect::<Vec<_>>().join("; ")));
        }
        let fc = self.pb_fc();
        t.push_str(&format!("Fc receptors: {}{}\n", if self.pb.full.fc_block { "" } else { "not blocked; block them: " }, fc.block));
        fc.notes.iter().for_each(|n| t.push_str(&format!("  {n}\n")));
        if !self.pb_isotypes().is_empty() {
            t.push_str(&format!("  {}\n", sf_core::panelroom::ISOTYPE_NOTE));
        }
        if self.pb.species == "human" {
            self.pb_shares().iter().filter_map(|s| sf_core::panelroom::share_stray(&self.pb.markers, &self.pb.pairs, *s)).for_each(|n| t.push_str(&format!("Shared colour: {n}\n")));
        }
        let tubes = self.pb_tube_list();
        t.push_str(&format!("Control tubes ({}):\n  {}\n", tubes.len(), tubes.join("\n  ")));
        t.push_str("The dim markers' FMO tubes are listed. Add one for every other marker whose cutoff decides the result; which can be skipped is not known before staining.");
        Ok(t)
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
