//! `check_compensation_references` for AI agents: are the single-stain controls themselves right? After CompensAID
//! (see `sf_core::refcheck`): each control's positives in segments along its own detector, each other detector's
//! spillover and Secondary Stain Index per segment, a verdict (ok / suspect / bad) with the reason in words, the worst
//! detector pairs, and CompensAID's own check of the stained samples under the matrix.

use super::assistant_tools::{fmt_count, fmt_val};
use super::App;
use crate::assist::ToolOutput;
use crate::comp_auto::detector_from_name;
use crate::comp_refcheck::{check_control, check_sample, matrix_notes, sample_top, unstained_cut, ControlCheck};
use crate::sample::{CompInfo, LoadedSample};
use sf_core::json::Json;
use sf_core::refcheck::{Fault, Opts, Verdict, MIN_EVENTS, SEGMENTS};

type R<T> = Result<T, String>;

fn short(d: &str) -> String {
    d.trim_end_matches("-A").to_string()
}

fn num(x: f64) -> Json {
    if x.is_finite() { Json::num(x) } else { Json::Null }
}

impl App {
    pub(super) fn run_refcheck_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        match name {
            "check_compensation_references" => Some(self.t_refcheck(input).unwrap_or_else(ToolOutput::err)),
            _ => None,
        }
    }

    /// The controls to check: given, else every sample named for one detector (FMO tubes left out).
    fn refcheck_controls(&self, input: &Json) -> R<Vec<(usize, String)>> {
        let n = self.session.samples().len();
        let dets_of = |i: usize| super::comp_view::fluor_detectors(self.session.sample(i).base_channels());
        match input.get("controls").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a
                .iter()
                .map(|c| {
                    let s = c.get("sample").and_then(Json::as_f64).filter(|&v| v >= 0.0 && (v as usize) < n && v.fract() == 0.0).ok_or(format!("each control needs a 'sample' from 0 to {}", n.saturating_sub(1)))? as usize;
                    let dets = dets_of(s);
                    let d = match c.get("detector").and_then(Json::as_str) {
                        Some(d) => dets.iter().find(|x| x.eq_ignore_ascii_case(d) || short(x).eq_ignore_ascii_case(d)).cloned().ok_or_else(|| format!("'{d}' is not a detector of sample {s}; its detectors: {}", dets.join(", ")))?,
                        None => detector_from_name(&self.session.sample(s).name, &dets).ok_or_else(|| format!("sample {s}: give its 'detector' (the file name does not say)"))?,
                    };
                    Ok((s, d))
                })
                .collect(),
            _ => Ok((0..n).filter(|&i| !crate::positivity::is_fmo_name(&self.session.sample(i).name)).filter_map(|i| detector_from_name(&self.session.sample(i).name, &dets_of(i)).map(|d| (i, d))).collect()),
        }
    }

    fn t_refcheck(&mut self, input: &Json) -> R<ToolOutput> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let n = self.session.samples().len();
        let controls = self.refcheck_controls(input)?;
        if controls.is_empty() {
            return Err("no single-stain controls given or recognised by file name; use find_single_stain_controls and pass 'controls' ([{\"sample\": 3, \"detector\": \"PE-A\"}, ...])".into());
        }
        let seg_req = input.get("segments").and_then(Json::as_f64).map_or(SEGMENTS, |v| v.round().clamp(2.0, 10.0) as usize);
        let min_req = input.get("min_events").and_then(Json::as_f64).map_or(MIN_EVENTS, |v| v.round().clamp(10.0, 10_000.0) as usize);
        let opts = Opts { segments: seg_req, min_events: min_req, ..Opts::default() };
        // the matrix the segments are also judged with: requested vs used
        let first = controls[0].0;
        let requested = input.get("matrix").and_then(Json::as_str).unwrap_or("auto").to_string();
        let (matrix, used): (Option<CompInfo>, String) = match requested.as_str() {
            "none" => (None, "none".into()),
            "editor" => (Some(self.comp.matrix.clone().ok_or("the Compensation editor holds no matrix")?), "editor".into()),
            "applied" => (Some(self.session.sample(first).comp.clone().ok_or(format!("sample {first} has no applied matrix"))?), "applied".into()),
            "embedded" => (Some(self.session.sample(first).embedded_spillover().ok_or(format!("sample {first}'s file has no matrix"))??), "embedded".into()),
            "auto" => match (self.comp.matrix.clone(), self.session.sample(first).comp.clone(), self.session.sample(first).embedded_spillover().and_then(Result::ok).filter(|m| !m.is_identity())) {
                (Some(m), _, _) => (Some(m), "editor".into()),
                (None, Some(m), _) => (Some(m), "applied".into()),
                (None, None, Some(m)) => (Some(m), "embedded".into()),
                _ => (None, "none (no matrix in the editor, applied or in the file)".into()),
            },
            o => return Err(format!("matrix must be auto, editor, applied, embedded or none, not '{o}'")),
        };
        // the stained samples the controls are compared with (brightness) and CompensAID is run on
        let is_control = |i: usize| controls.iter().any(|c| c.0 == i);
        let samples: Vec<usize> = match input.get("samples").and_then(Json::as_arr) {
            Some(a) => a.iter().map(|v| v.as_f64().filter(|&x| x >= 0.0 && (x as usize) < n && x.fract() == 0.0).map(|x| x as usize).ok_or(format!("samples are numbered 0 to {}", n - 1))).collect::<R<_>>()?,
            None => {
                let cands: Vec<usize> = (0..n)
                    .filter(|&i| {
                        let nm = self.session.sample(i).name.to_ascii_lowercase();
                        !is_control(i) && !crate::positivity::is_fmo_name(&self.session.sample(i).name) && !nm.contains("unstain") && !nm.contains("blank") && detector_from_name(&self.session.sample(i).name, &super::comp_view::fluor_detectors(self.session.sample(i).base_channels())).is_none()
                    })
                    .collect();
                let step = cands.len().div_ceil(6).max(1);
                cands.into_iter().step_by(step).collect()
            }
        };
        // only a gated sample is a copy; a whole one is read where it is
        let gated_samples: Vec<(usize, Option<LoadedSample>)> = samples.iter().map(|&i| Ok((i, self.gated_copy(i, input)?))).collect::<R<_>>()?;
        let unst = self.unstained_for(input, first)?;
        let mut checks: Vec<ControlCheck> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        for (si, det) in &controls {
            let gated = self.gated_copy(*si, input)?;
            let s = gated.as_ref().unwrap_or(self.session.sample(*si));
            let dets: Vec<String> = match &matrix {
                Some(m) if m.detectors.contains(det) && m.detectors.iter().all(|d| s.channel_index(d).is_some()) => m.detectors.clone(),
                _ => super::comp_view::fluor_detectors(s.base_channels()),
            };
            let m_here = matrix.as_ref().filter(|m| m.detectors == dets);
            let cut = unst.as_ref().and_then(|(_, u)| unstained_cut(u, det));
            let refs: Vec<&LoadedSample> = gated_samples.iter().map(|(i, g)| g.as_ref().unwrap_or(self.session.sample(*i))).filter(|g| g.channel_index(det).is_some()).collect();
            let top = sample_top(&refs, det);
            match check_control(*si, s, det, &dets, m_here, cut, top, &opts) {
                Ok(mut c) => {
                    if let Some(m) = m_here {
                        c.notes = matrix_notes(&c, &m.source);
                    }
                    checks.push(c)
                }
                Err(e) => failed.push(format!("sample {si} ({}) for {det}: not checked: {e}", self.session.sample(*si).name)),
            }
        }
        if checks.is_empty() {
            return Err(format!("no control could be checked: {}", failed.join("; ")));
        }
        // CompensAID's own check of the stained samples under the matrix: the controls' detectors into every other
        let mut sample_lines = Vec::new();
        let mut sample_data = Vec::new();
        if let Some(m) = &matrix {
            let pairs: Vec<(String, String)> = checks.iter().flat_map(|c| m.detectors.iter().filter(|d| **d != c.detector).map(|d| (c.detector.clone(), d.clone())).collect::<Vec<_>>()).filter(|(a, _)| m.detectors.contains(a)).collect();
            for (k, &si) in samples.iter().enumerate() {
                let g = gated_samples[k].1.as_ref().unwrap_or(self.session.sample(si));
                if !m.detectors.iter().all(|d| g.channel_index(d).is_some()) {
                    sample_lines.push(format!("  sample {si} ({}): not checked (it lacks some of the matrix's detectors)", g.name));
                    continue;
                }
                let res = check_sample(g, m, &pairs, &opts)?;
                let flagged: Vec<&(String, String, Vec<(usize, f64, f64)>)> = res.iter().filter(|r| r.2.last().is_some_and(|l| l.2 < -sf_core::refcheck::SSI_LIMIT)).collect();
                let mut fl = flagged.clone();
                fl.sort_by(|a, b| a.2.last().unwrap().2.total_cmp(&b.2.last().unwrap().2));
                sample_lines.push(if fl.is_empty() {
                    format!("  sample {si} ({}): no pair flagged ({} pairs with a clear positive population judged)", g.name, res.len())
                } else {
                    format!(
                        "  sample {si} ({}): {} pair(s) flagged: {}",
                        g.name,
                        fl.len(),
                        fl.iter().take(6).map(|(a, b, s)| format!("{} into {} (brightest segment SSI {:+.1})", short(a), short(b), s.last().unwrap().2)).collect::<Vec<_>>().join(", ")
                    )
                });
                for (a, b, s) in &res {
                    sample_data.push(
                        Json::obj()
                            .with("sample", Json::num(si as f64))
                            .with("primary", Json::Str(a.clone()))
                            .with("secondary", Json::Str(b.clone()))
                            .with("flagged", Json::Bool(s.last().is_some_and(|l| l.2 < -sf_core::refcheck::SSI_LIMIT)))
                            .with("segments", Json::Arr(s.iter().map(|(e, p, x)| Json::obj().with("events", Json::num(*e as f64)).with("primary", num(*p)).with("ssi", num(*x))).collect())),
                    );
                }
            }
        }

        // the reply
        let count = |v: Verdict| checks.iter().filter(|c| c.verdict == v).count();
        let mut t = format!(
            "Reference check of {} single-stain control(s), after CompensAID (Olsman et al., Cytometry A 2026, doi:10.1002/cyto.a.70016): each control's positives in equal-width segments along its own detector (requested {seg_req}, at least {min_req} events each; sparse segments merged), each other detector's spillover per segment, and the Secondary Stain Index of the brightest segment (SSI = (segment median - negatives' median) / (2 x the negatives' robust SD); |SSI| >= 1 = the brightest cells sit more than 2 negative SDs off).\n",
            checks.len()
        );
        t.push_str(&format!(
            "Matrix: requested {requested}, used {used}. Population: {}. Negatives: {}.\n",
            match input.get("population").and_then(Json::as_arr) {
                Some(a) if !a.is_empty() => a.iter().filter_map(Json::as_str).collect::<Vec<_>>().join(" > "),
                _ => "all events (pass 'population' with the cells for a cleaner check)".into(),
            },
            match &unst {
                Some((u, _)) => format!("events below unstained sample {u}'s 99.5th percentile ({})", self.session.sample(*u).name),
                None => "each control's own split".into(),
            }
        ));
        t.push_str(&format!("Verdicts: {} ok, {} suspect, {} bad.\n", count(Verdict::Ok), count(Verdict::Suspect), count(Verdict::Bad)));
        let mut cdata = Vec::new();
        let mut order: Vec<&ControlCheck> = checks.iter().collect();
        order.sort_by(|a, b| b.verdict.cmp(&a.verdict));
        for c in &order {
            t.push_str(&format!("  sample {} ({}) for {}: {}\n", c.sample, c.name, c.detector, c.verdict.label().to_uppercase()));
            for r in &c.reasons {
                t.push_str(&format!("    - {r}.\n"));
            }
            if c.verdict == Verdict::Ok {
                t.push_str("    - consistent: each detector's spillover is the same in every segment, and the negatives match the positives' background.\n");
            }
            t.push_str(&format!(
                "    segments ({} used): {} events at {} median {}; {} positive, {} negative{}; stain index {:.1}\n",
                c.segments.len(),
                c.segments.iter().map(|s| fmt_count(s.0)).collect::<Vec<_>>().join(" / "),
                short(&c.detector),
                c.segments.iter().map(|s| fmt_val(s.1)).collect::<Vec<_>>().join(" / "),
                fmt_count(c.n_pos),
                fmt_count(c.n_neg),
                if c.saturated > 0 { format!(", {} saturated left out", fmt_count(c.saturated)) } else { String::new() },
                c.brightness.stain_index
            ));
            let worst: Vec<String> = c
                .pairs
                .iter()
                .take(3)
                .map(|(sec, p)| {
                    format!(
                        "{} ({}per segment {}; medians {:.2} %, slope {:.2} %; brightest SSI {:+.1}{})",
                        short(sec),
                        match p.fault {
                            Fault::Curved => "BENDS: ",
                            Fault::NegativeMismatch => "NEGATIVE OFF: ",
                            Fault::None => "",
                        },
                        p.segments.iter().map(|s| format!("{:.2} %", 100.0 * s.coefficient)).collect::<Vec<_>>().join(" -> "),
                        100.0 * p.coefficient,
                        100.0 * p.slope,
                        p.last_ssi_self,
                        p.last_ssi_matrix.map(|m| format!(", {m:+.1} with the matrix")).unwrap_or_default()
                    )
                })
                .collect();
            t.push_str(&format!("    worst pairs: {}\n", worst.join("; ")));
            for note in &c.notes {
                t.push_str(&format!("    note: {note}.\n"));
            }
            cdata.push(control_json(c));
        }
        for f in &failed {
            t.push_str(&format!("  {f}\n"));
        }
        if !sample_lines.is_empty() {
            t.push_str("Stained samples (CompensAID's own check: the compensated primary-positive, secondary-negative cells in segments; flagged when the brightest segment's SSI is below -1, a skew pulled under the negatives. A pair flagged on a sample whose control is consistent means the control does not represent the sample's dye: another tandem lot, a tandem degraded in the sample, or a fixation difference):\n");
            sample_lines.iter().for_each(|l| {
                t.push_str(l);
                t.push('\n');
            });
        } else if matrix.is_none() {
            t.push_str("Stained samples: not checked (no matrix to compensate them with).\n");
        } else if samples.is_empty() {
            t.push_str("Stained samples: none to check (pass 'samples').\n");
        }
        if count(Verdict::Bad) + count(Verdict::Suspect) > 0 {
            t.push_str("Next: replace or re-gate a bad control before computing the matrix from it; for a negative that does not match, give compute_compensation the control's own negatives (unstained: -1) or use method refined; then check_compensation on each control.\n");
        }
        let data = Json::obj()
            .with("method", Json::Str("CompensAID-style segment SSI (Olsman et al. 2026)".into()))
            .with("segments_requested", Json::num(seg_req as f64))
            .with("min_events", Json::num(min_req as f64))
            .with("matrix_requested", Json::Str(requested.clone()))
            .with("matrix_used", Json::Str(used.clone()))
            .with("controls", Json::Arr(cdata))
            .with("not_checked", Json::Arr(failed.iter().cloned().map(Json::Str).collect()))
            .with("samples", Json::Arr(sample_data));
        let png = if input.get("picture").and_then(Json::as_bool).unwrap_or(true) {
            let fig = crate::comp_refcheck::figure(&checks);
            Some(crate::raster::to_png(&crate::raster::rasterize(&fig, 110.0, false)?, 110.0)?)
        } else {
            None
        };
        if png.is_some() {
            t.push_str("Picture: per control, the spillover into its worst detectors per segment (dim to bright; dashed: the medians value). A flat line is a good reference; a line that climbs or falls is the fault named above.");
        }
        self.status = format!("AI agent checked {} compensation control(s): {} ok, {} suspect, {} bad.", checks.len(), count(Verdict::Ok), count(Verdict::Suspect), count(Verdict::Bad));
        Ok(ToolOutput { text: t.trim_end().to_string(), png, is_error: false, data: Some(data) })
    }

    /// One line per control that is not ok, for compute_compensation and check_compensation to add to their reply.
    pub(super) fn refcheck_summary(&mut self, input: &Json, controls: &[(usize, String)], matrix: Option<&CompInfo>) -> Vec<String> {
        let unst = self.unstained_for(input, controls.first().map_or(0, |c| c.0)).ok().flatten();
        let mut out = Vec::new();
        for (si, det) in controls {
            let Ok(gated) = self.gated_copy(*si, input) else { continue };
            let s = gated.as_ref().unwrap_or(self.session.sample(*si));
            let dets: Vec<String> = match matrix {
                Some(m) if m.detectors.contains(det) && m.detectors.iter().all(|d| s.channel_index(d).is_some()) => m.detectors.clone(),
                _ => super::comp_view::fluor_detectors(s.base_channels()),
            };
            let cut = unst.as_ref().and_then(|(_, u)| unstained_cut(u, det));
            if let Ok(c) = check_control(*si, s, det, &dets, None, cut, None, &Opts::default()) {
                if c.verdict != Verdict::Ok {
                    out.push(format!("sample {si} ({}) for {}: {} - {}", c.name, short(det), c.verdict.label(), c.reasons.first().map(|r| r.split(". ").next().unwrap_or(r).to_string()).unwrap_or_default()));
                }
            }
        }
        out
    }
}

fn control_json(c: &ControlCheck) -> Json {
    let pairs = c
        .pairs
        .iter()
        .map(|(sec, p)| {
            Json::obj()
                .with("detector", Json::Str(sec.clone()))
                .with("fault", Json::Str(match p.fault { Fault::Curved => "spillover_changes_with_brightness", Fault::NegativeMismatch => "negative_mismatch", Fault::None => "none" }.into()))
                .with("coefficient_medians", num(p.coefficient))
                .with("coefficient_se", num(p.coefficient_se))
                .with("slope", num(p.slope))
                .with("slope_dim_half", num(p.slope_dim))
                .with("slope_bright_half", num(p.slope_bright))
                .with("drift_z", num(p.drift_z))
                .with("negative_offset", num(p.offset))
                .with("negative_offset_sd", num(p.offset / p.neg_sd))
                .with("brightest_ssi", num(p.last_ssi_self))
                .with("brightest_ssi_matrix", p.last_ssi_matrix.map_or(Json::Null, num))
                .with("segments", Json::Arr(p.segments.iter().map(|s| Json::obj().with("events", Json::num(s.n as f64)).with("primary_median", num(s.primary)).with("secondary_median", num(s.secondary)).with("spillover", num(s.coefficient)).with("ssi", num(s.ssi_self)).with("ssi_matrix", s.ssi_matrix.map_or(Json::Null, num))).collect()))
        })
        .collect();
    Json::obj()
        .with("sample", Json::num(c.sample as f64))
        .with("name", Json::Str(c.name.clone()))
        .with("detector", Json::Str(c.detector.clone()))
        .with("verdict", Json::Str(c.verdict.label().into()))
        .with("reasons", Json::Arr(c.reasons.iter().cloned().map(Json::Str).collect()))
        .with("notes", Json::Arr(c.notes.iter().cloned().map(Json::Str).collect()))
        .with("events_used", Json::num(c.n_used as f64))
        .with("positive", Json::num(c.n_pos as f64))
        .with("negative", Json::num(c.n_neg as f64))
        .with("positive_cut", num(c.cut))
        .with("cut_from_unstained", Json::Bool(c.cut_from_unstained))
        .with("stain_index", num(c.brightness.stain_index))
        .with("positive_p99_5", num(c.brightness.top))
        .with("samples_p99_5", c.brightness.sample_top.map_or(Json::Null, num))
        .with("segments", Json::Arr(c.segments.iter().map(|(e, m)| Json::obj().with("events", Json::num(*e as f64)).with("median", num(*m))).collect()))
        .with("pairs", Json::Arr(pairs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    /// A good FITC control, a PE control whose spillover into APC bends with brightness (a degrading tandem-like
    /// fault), a dim APC control, an unstained tube and a bright stained sample.
    fn app() -> App {
        use sf_core::rng::Rng;
        let mut app = App::new();
        let mut rng = Rng::new(9);
        let mut g = move || {
            let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
            (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
        };
        // true rows: FITC -> PE 15 %, PE -> APC 10 % (bending in the PE control), APC -> PE 2 %
        let mut make = |name: &str, fitc: f64, pe: f64, apc: f64, pos_share: usize, bend: bool| {
            let ev: Vec<f32> = (0..16_000)
                .flat_map(|i| {
                    let pos = i % 100 < pos_share;
                    let (mut f, mut p, mut a) = (0.0, 0.0, 0.0);
                    if pos {
                        f = fitc * (0.7 * g()).exp() * (fitc > 0.0) as u8 as f64;
                        p = pe * (0.7 * g()).exp() * (pe > 0.0) as u8 as f64;
                        a = apc * (0.7 * g()).exp() * (apc > 0.0) as u8 as f64;
                    }
                    let pe_apc = if bend { 0.03 + 0.17 * (p / 60_000.0).min(1.0) } else { 0.10 };
                    [
                        50_000.0 + 400.0 * g() as f32,
                        (200.0 + f + 50.0 * g()) as f32,
                        (200.0 + p + 0.15 * f + 0.02 * a + 50.0 * g()) as f32,
                        (200.0 + a + pe_apc * p + 50.0 * g()) as f32,
                    ]
                })
                .collect();
            LoadedSample::synthetic(name, &["FSC-A", "FITC-A", "PE-A", "APC-A"], vec![262_144.0; 4], ev)
        };
        let s = [
            make("fitc alone.fcs", 20_000.0, 0.0, 0.0, 25, false),
            make("pe alone.fcs", 0.0, 20_000.0, 0.0, 25, true),
            make("apc alone.fcs", 0.0, 0.0, 700.0, 25, false),
            make("unstained.fcs", 0.0, 0.0, 0.0, 0, false),
            make("sample 1.fcs", 15_000.0, 15_000.0, 120_000.0, 30, false),
        ];
        for x in s {
            app.session.add_sample(x);
        }
        app
    }

    #[test]
    fn a_user_checks_the_controls_from_the_compensation_screen() {
        use crate::ui::sheet::Work;
        let mut a = app();
        a.ai.headless = false;
        a.open_sheet(Work::References, 0, vec![]);
        a.run_sheet(Work::References, &[]);
        let ctx = eframe::egui::Context::default();
        while a.sheets.kept[&Work::References].answer.is_none() {
            let _ = ctx.run(Default::default(), |c| a.show(c));
        }
        let o = &a.sheets.kept[&Work::References].answer.as_ref().unwrap().out;
        assert!(!o.is_error && o.text.contains("pe alone") && !o.text.contains("sample 1 (") && o.png.is_some(), "{}", o.text);
    }

    #[test]
    fn an_agent_sees_which_control_is_wrong_and_why() {
        let mut a = app();
        let r = a.run_tool("check_compensation_references", &j(r#"{"matrix":"none"}"#));
        assert!(!r.is_error, "{}", r.text);
        assert!(r.text.contains("sample 1 (pe alone.fcs) for PE-A: BAD") && r.text.contains("changes with brightness"), "{}", r.text);
        assert!(r.text.contains("sample 0 (fitc alone.fcs) for FITC-A: OK"), "{}", r.text);
        assert!(r.text.contains("sample 2 (apc alone.fcs) for APC-A: BAD") && r.text.contains("dim positive: the stained samples reach"), "{}", r.text);
        assert!(r.text.contains("requested none, used none") && r.png.is_some(), "{}", r.text);
        let d = r.data.unwrap();
        let cs = d.get("controls").and_then(Json::as_arr).unwrap();
        assert_eq!(cs.len(), 3);
        let pe = cs.iter().find(|c| c.get("detector").and_then(Json::as_str) == Some("PE-A")).unwrap();
        let first = &pe.get("pairs").and_then(Json::as_arr).unwrap()[0];
        assert_eq!(first.get("detector").and_then(Json::as_str), Some("APC-A"));
        assert_eq!(first.get("fault").and_then(Json::as_str), Some("spillover_changes_with_brightness"));
        // compute_compensation mentions the bad references, and a matrix makes the samples checkable
        let c = a.run_tool("compute_compensation", &j(r#"{"method":"refined","unstained":3}"#));
        assert!(!c.is_error && c.text.contains("Reference check") && c.text.contains("pe alone.fcs"), "{}", c.text);
        let r2 = a.run_tool("check_compensation_references", &j(r#"{"controls":[{"sample":0,"detector":"FITC"}],"picture":false}"#));
        assert!(!r2.is_error && r2.png.is_none(), "{}", r2.text);
        assert!(r2.text.contains("requested auto, used editor") && r2.text.contains("sample 4 (sample 1.fcs)"), "{}", r2.text);
        assert!(a.run_tool("check_compensation_references", &j(r#"{"controls":[{"sample":0,"detector":"BV421"}]}"#)).is_error);
    }
}
