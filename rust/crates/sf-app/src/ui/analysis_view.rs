//! Cell Cycle, Proliferation and Apoptosis screens. Each one fits a population of one sample on one (or two)
//! channels with the ports in `sf_core::analysis`, shows the fit, and reports the numbers.

use super::{theme, App};
use super::plot_panel::{self, Along, Frame, INK, INK_SOFT};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText};
use sf_core::analysis::{apoptosis, apoptosis_with_control, cell_cycle, proliferation, ApoptosisResult, CycleModel, CycleOptions, CycleResult, ProliferationResult};
use sf_gating::GateTree;

// the fitted curves, on the white field
const G1: Color32 = Color32::from_rgb(0x2E, 0x7D, 0x32);
const S_PHASE: Color32 = Color32::from_rgb(0xC7, 0x7A, 0x00);
const G2: Color32 = Color32::from_rgb(0xC6, 0x28, 0x28);
const FIT: Color32 = Color32::from_rgb(0x20, 0x20, 0x20);
pub(super) const GEN: [Color32; 8] = [
    Color32::from_rgb(0x1F, 0x77, 0xB4),
    Color32::from_rgb(0xFF, 0x7F, 0x0E),
    Color32::from_rgb(0x2C, 0xA0, 0x2C),
    Color32::from_rgb(0xD6, 0x27, 0x28),
    Color32::from_rgb(0x94, 0x67, 0xBD),
    Color32::from_rgb(0x8C, 0x56, 0x4B),
    Color32::from_rgb(0xE3, 0x77, 0xC2),
    Color32::from_rgb(0xBC, 0xBD, 0x22),
];

/// Which analysis a screen runs; each keeps its own channel choices.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Cycle,
    Prolif,
    Apoptosis,
}

pub struct State {
    pub sample: usize,
    pub restrict: Vec<String>,
    pub cycle_channel: String,
    pub prolif_channel: String,
    pub annexin_channel: String,
    pub pi_channel: String,
    pub dj_fox: bool,
    /// The optional parts of the cell-cycle model (plan D6): free G2/G1 ratio, Poisson weights, quadratic S, debris.
    pub cycle_model: sf_core::analysis::CycleOptions,
    pub use_hint: bool,
    pub mu_hint: f64,
    /// Cell cycle: start the fit from a G2/M peak position instead (G0/G1 is then half of it).
    pub use_g2_hint: bool,
    pub g2_hint: f64,
    /// Cell cycle: histogram bins of the fit (64–1024).
    pub cycle_bins: usize,
    pub generations: usize,
    pub cofactor: f64,
    /// Apoptosis: the negative control (sample name) the thresholds are taken from; `None` = automatic guess.
    pub control: Option<String>,
    /// Apoptosis: the percentile of the control used as the threshold on each axis.
    pub control_percentile: f64,
    pub cycle: Option<(String, CycleResult)>,
    pub prolif: Option<(String, ProliferationResult)>,
    pub apop: Option<(String, ApoptosisResult, std::sync::Arc<Vec<(f64, f64)>>)>,
    /// What the cell-cycle result was computed on (sample, population, DNA channel). The panel's choices can change
    /// after a run; anything that reuses the result (gates) must use these, not the current choices.
    pub cycle_src: Option<Source>,
    /// What the apoptosis result was computed on (sample, population, [Annexin, viability] channels).
    pub apop_src: Option<Source>,
    /// The sample whose gates the screen shows in its live gating graph (`None`: the analysed sample).
    pub shown: Option<usize>,
    /// Per screen (by [`Kind`]), the graph window the screen opened for its live graph, closed again when it shows
    /// another sample. A window the user already had open is borrowed, never recorded here, so never closed.
    pub live_win: [Option<u64>; 3],
    /// Results by screen and by the settings and cells they were worked out from, newest last.
    pub(super) kept: Vec<((usize, u64), Kept)>,
    /// Per screen: the settings the result shown was worked out with, and the settings as of the last frame.
    ran: [Option<u64>; 3],
    seen: [Option<u64>; 3],
    /// The population's cells in one number, for the state they were last read in.
    cells: Option<((usize, u64, Vec<String>), u64)>,
}

/// One kept result.
#[derive(Clone)]
pub(super) enum Kept {
    Cycle((String, CycleResult), Option<Source>),
    Prolif((String, ProliferationResult)),
    Apop((String, ApoptosisResult, std::sync::Arc<Vec<(f64, f64)>>), Option<Source>),
}

/// The sample, population path and channels a result was computed on.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub sample: usize,
    pub restrict: Vec<String>,
    pub channels: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            sample: 0,
            restrict: vec![],
            cycle_channel: String::new(),
            prolif_channel: String::new(),
            annexin_channel: String::new(),
            pi_channel: String::new(),
            dj_fox: true,
            cycle_model: Default::default(),
            use_hint: false,
            mu_hint: 0.0,
            use_g2_hint: false,
            g2_hint: 0.0,
            cycle_bins: 256,
            generations: 8,
            cofactor: 150.0,
            control: None,
            control_percentile: 99.0,
            cycle: None,
            prolif: None,
            apop: None,
            cycle_src: None,
            apop_src: None,
            shown: None,
            live_win: [None; 3],
            kept: vec![],
            ran: [None; 3],
            seen: [None; 3],
            cells: None,
        }
    }
}

/// First channel whose name contains one of the hints (case-insensitive), preferring area (`-A`) channels.
pub fn guess_channel(channels: &[String], hints: &[&str]) -> Option<String> {
    let lower: Vec<String> = channels.iter().map(|c| c.to_lowercase()).collect();
    for h in hints {
        let h = h.to_lowercase();
        let hits: Vec<usize> = (0..channels.len()).filter(|&i| lower[i].contains(&h)).collect();
        if let Some(&i) = hits.iter().find(|&&i| lower[i].ends_with("-a")).or(hits.first()) {
            return Some(channels[i].clone());
        }
    }
    None
}

impl App {
    /// A peak's place on the DNA channel, on its picture: the cells, with a line where the number falls.
    fn peak_told(&mut self, ui: &mut egui::Ui, si: usize, v: f64) -> f64 {
        let (path, chan) = (self.ana.restrict.clone(), self.ana.cycle_channel.clone());
        let Some(mut t) = self.tell_cut(&ui.ctx().clone(), si, &path, &chan, Some(v), false) else { return v };
        t.say = vec![("Put the line on the peak.".into(), false)];
        super::tells::show(ui, &t, 0.0).unwrap_or(v)
    }

    fn ana_sync(&mut self) {
        let n = self.session.samples().len();
        if self.ana.sample >= n {
            self.ana.sample = 0;
            self.ana.restrict.clear();
        }
        if n == 0 {
            return;
        }
        let chans = self.session.sample(self.ana.sample).channels.clone();
        let fluor: Vec<String> = chans.iter().filter(|c| !sf_core::paramclass::is_scatter(c) && c.as_str() != "Time" && !c.ends_with("-W") && !c.ends_with("-H")).cloned().collect();
        let fix = |cur: &mut String, hints: &[&str], fallback: Option<&String>| {
            if cur.is_empty() || !chans.contains(cur) {
                *cur = guess_channel(&chans, hints).or_else(|| fallback.cloned()).unwrap_or_default();
            }
        };
        fix(&mut self.ana.cycle_channel, &["PI", "DAPI", "7-AAD", "7AAD", "Hoechst", "DNA", "FxCycle", "DRAQ"], fluor.first());
        fix(&mut self.ana.prolif_channel, &["CFSE", "CTV", "CellTrace", "Violet", "eFluor 670", "FITC"], fluor.first());
        fix(&mut self.ana.annexin_channel, &["Annexin", "FITC", "FL1"], fluor.first());
        fix(&mut self.ana.pi_channel, &["PI", "7-AAD", "7AAD", "FL2", "PE"], fluor.get(1).or(fluor.first()));
    }

    /// Raw values of `channel` for the chosen population of the chosen sample.
    fn ana_values(&mut self, channel: &str) -> Result<Vec<f64>, String> {
        self.ana_values_of(self.ana.sample, channel)
    }

    /// The same for any sample: the population with the same path there.
    fn ana_values_of(&mut self, si: usize, channel: &str) -> Result<Vec<f64>, String> {
        let path: Vec<String> = self.ana.restrict.clone();
        self.ana_values_at(si, &path, channel)
    }

    /// Raw values of `channel` for the population `path` of sample `si`.
    fn ana_values_at(&mut self, si: usize, path: &[String], channel: &str) -> Result<Vec<f64>, String> {
        if si >= self.session.samples().len() {
            return Err(format!("sample {si} is no longer loaded"));
        }
        let node = if path.is_empty() {
            GateTree::ROOT
        } else {
            let refs: Vec<&str> = path.iter().map(|s| s.as_str()).collect();
            self.session.tree(si).find(&refs).ok_or_else(|| format!("population '{}' does not exist in this sample", path.join(" ▸ ")))?
        };
        self.session.population_values(si, node, channel)
    }

    fn ana_label(&self) -> String {
        let name = self.session.samples()[self.ana.sample].name.clone();
        if self.ana.restrict.is_empty() {
            name
        } else {
            format!("{name} · {}", self.ana.restrict.join(" ▸ "))
        }
    }

    /// The current choice of sample and population, with `channels`.
    fn ana_source<S: AsRef<str>>(&self, channels: &[S]) -> Source {
        Source { sample: self.ana.sample, restrict: self.ana.restrict.clone(), channels: channels.iter().map(|c| c.as_ref().to_string()).collect() }
    }

    /// The settings and the cells a run of this screen would use now.
    fn ana_key(&mut self, kind: Kind) -> u64 {
        use std::hash::{Hash, Hasher};
        let hash = |f: &dyn Fn(&mut std::collections::hash_map::DefaultHasher)| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            f(&mut h);
            h.finish()
        };
        let si = self.ana.sample.min(self.session.samples().len().saturating_sub(1));
        let at = (si, self.session.version(si), self.ana.restrict.clone());
        let cells = match &self.ana.cells {
            Some((k, v)) if *k == at => *v,
            _ => {
                let rows = self.node_at(si, &at.2).ok().and_then(|n| self.session.population_rows(si, n).ok());
                let v = hash(&|h| rows.iter().for_each(|r| r.iter().for_each(|x| x.hash(h))));
                self.ana.cells = Some((at, v));
                v
            }
        };
        let a = &self.ana;
        let set = match kind {
            Kind::Cycle => format!("{:?}", (&a.cycle_channel, a.dj_fox, &a.cycle_model, a.use_hint, a.mu_hint, a.use_g2_hint, a.g2_hint, a.cycle_bins)),
            Kind::Prolif => format!("{:?}", (&a.prolif_channel, a.generations)),
            Kind::Apoptosis => format!("{:?}", (&a.annexin_channel, &a.pi_channel, a.cofactor, &a.control, a.control_percentile)),
        };
        let run = super::qc_run::run_id(self.session.sample(si));
        hash(&|h| (si, run, cells, &a.restrict, &set).hash(h))
    }

    /// Put the result shown aside under the settings it was worked out with.
    fn ana_put_aside(&mut self, kind: Kind) {
        let k = kind as usize;
        let Some(key) = self.ana.ran[k] else { return };
        let a = &self.ana;
        let it = match kind {
            Kind::Cycle => a.cycle.clone().map(|r| Kept::Cycle(r, a.cycle_src.clone())),
            Kind::Prolif => a.prolif.clone().map(Kept::Prolif),
            Kind::Apoptosis => a.apop.clone().map(|r| Kept::Apop(r, a.apop_src.clone())),
        };
        let Some(it) = it else { return };
        self.ana.kept.retain(|x| x.0 != (k, key));
        self.ana.kept.push(((k, key), it));
        if self.ana.kept.len() > 60 {
            self.ana.kept.remove(0);
        }
    }

    /// Settings, sample or population changed: a result worked out for them earlier comes back.
    fn ana_follow(&mut self, kind: Kind) {
        let (k, key) = (kind as usize, self.ana_key(kind));
        if self.ana.seen[k] == Some(key) {
            return;
        }
        self.ana.seen[k] = Some(key);
        if self.ana.ran[k] == Some(key) {
            return;
        }
        self.ana_put_aside(kind);
        let Some(it) = self.ana.kept.iter().find(|x| x.0 == (k, key)).map(|x| x.1.clone()) else { return };
        match it {
            Kept::Cycle(r, src) => (self.ana.cycle, self.ana.cycle_src) = (Some(r), src),
            Kept::Prolif(r) => self.ana.prolif = Some(r),
            Kept::Apop(r, src) => (self.ana.apop, self.ana.apop_src) = (Some(r), src),
        }
        self.ana.ran[k] = Some(key);
    }

    pub fn run_cell_cycle(&mut self) {
        self.ana_put_aside(Kind::Cycle);
        self.ana.ran[Kind::Cycle as usize] = None;
        // a run that fails must never leave the previous run's numbers looking like this run's
        self.ana.cycle = None;
        self.ana.cycle_src = None;
        if self.session.samples().is_empty() {
            self.status = "Load a sample first.".into();
            return;
        }
        self.ana_sync();
        let ch = self.ana.cycle_channel.clone();
        let result = self.ana_values(&ch).and_then(|v| {
            let opt = CycleOptions {
                bins: Some(self.ana.cycle_bins.clamp(64, 1024)),
                mu_g1_hint: if self.ana.use_hint && self.ana.mu_hint > 0.0 { Some(self.ana.mu_hint) } else { None },
                mu_g2_hint: if self.ana.use_g2_hint && self.ana.g2_hint > 0.0 { Some(self.ana.g2_hint) } else { None },
                ..self.ana.cycle_model.clone()
            };
            cell_cycle(&v, if self.ana.dj_fox { CycleModel::DeanJettFox } else { CycleModel::Watson }, &opt)
        });
        match result {
            Ok(r) => {
                self.status = format!("Cell cycle: G0/G1 {:.1}%, S {:.1}%, G2/M {:.1}% (R² {:.3}).", r.g1_pct, r.s_pct, r.g2_pct, r.r2);
                self.ana.cycle = Some((self.ana_label(), r));
                self.ana.cycle_src = Some(self.ana_source(&[&ch]));
                self.ana.ran[Kind::Cycle as usize] = Some(self.ana_key(Kind::Cycle));
            }
            Err(e) => {
                self.fail(e);
                self.ana.cycle = None;
            }
        }
    }

    pub fn run_proliferation(&mut self) {
        self.ana_put_aside(Kind::Prolif);
        self.ana.ran[Kind::Prolif as usize] = None;
        self.ana.prolif = None;
        if self.session.samples().is_empty() {
            self.status = "Load a sample first.".into();
            return;
        }
        self.ana_sync();
        let ch = self.ana.prolif_channel.clone();
        let g = self.ana.generations;
        match self.ana_values(&ch).and_then(|v| proliferation(&v, g, None)) {
            Ok(r) => {
                self.status = format!("Proliferation: {} generations, PI {:.2}, DI {:.2}, {:.1}% divided.", r.generations.len(), r.pi, r.di, r.pct_divided);
                self.ana.prolif = Some((self.ana_label(), r));
                self.ana.ran[Kind::Prolif as usize] = Some(self.ana_key(Kind::Prolif));
            }
            Err(e) => {
                self.fail(e);
                self.ana.prolif = None;
            }
        }
    }

    pub fn run_apoptosis(&mut self) {
        self.ana_put_aside(Kind::Apoptosis);
        self.ana.ran[Kind::Apoptosis as usize] = None;
        // cleared first: every early return below leaves no result rather than the previous sample's numbers
        self.ana.apop = None;
        self.ana.apop_src = None;
        if self.session.samples().is_empty() {
            self.status = "Load a sample first.".into();
            return;
        }
        self.ana_sync();
        let (a_ch, p_ch) = (self.ana.annexin_channel.clone(), self.ana.pi_channel.clone());
        if a_ch == p_ch {
            self.status = "Choose two different channels for Annexin V and the viability dye.".into();
            return;
        }
        // the negative control, when one is chosen: the same population and channels of that sample
        let control: Option<Result<(Vec<f64>, Vec<f64>), String>> = self.ana.control.clone().map(|name| {
            let ci = self.session.samples().iter().position(|s| s.name == name).ok_or_else(|| format!("the control '{name}' is no longer loaded"))?;
            if ci == self.ana.sample {
                return Err("the control is the sample itself: choose an unstained or untreated tube".to_string());
            }
            let ca = self.ana_values_of(ci, &a_ch).map_err(|e| format!("control '{name}': {e}"))?;
            let cp = self.ana_values_of(ci, &p_ch).map_err(|e| format!("control '{name}': {e}"))?;
            Ok((ca, cp))
        });
        let pct = self.ana.control_percentile;
        let res = self.ana_values(&a_ch).and_then(|a| self.ana_values(&p_ch).map(|p| (a, p))).and_then(|(a, p)| {
            let r = match control {
                Some(c) => {
                    let (ca, cp) = c?;
                    apoptosis_with_control(&a, &p, &ca, &cp, pct)?
                }
                None => apoptosis(&a, &p, self.ana.cofactor)?,
            };
            // every event with both values, as the graphs draw every event
            let pts: Vec<(f64, f64)> = a.iter().zip(&p).filter(|(x, y)| x.is_finite() && y.is_finite()).map(|(x, y)| (*x, *y)).collect();
            Ok((r, std::sync::Arc::new(pts)))
        });
        match res {
            Ok((r, pts)) => {
                let q = r.quadrants;
                self.status = format!("Apoptosis: live {:.1}%, early {:.1}%, late {:.1}%, necrotic {:.1}%.{}", q.live, q.early, q.late, q.necrotic, if r.annexin_basis.is_doubtful() || r.pi_basis.is_doubtful() { " The thresholds are an automatic guess with weak support: check them against a control." } else { "" });
                self.ana.apop = Some((self.ana_label(), r, pts));
                self.ana.apop_src = Some(self.ana_source(&[&a_ch, &p_ch]));
                self.ana.ran[Kind::Apoptosis as usize] = Some(self.ana_key(Kind::Apoptosis));
            }
            Err(e) => {
                self.fail(e);
                self.ana.apop = None;
            }
        }
    }

    /// Recompute the apoptosis quadrants at thresholds placed by hand (raw units), on all events.
    /// The result's own sample, population and channels are used, never the panel's current choices (which may
    /// have been changed since the run).
    pub fn apoptosis_set_thresholds(&mut self, annexin: f64, viability: f64) {
        let Some((label, _, pts)) = self.ana.apop.clone() else { return };
        let src = self.ana.apop_src.clone().unwrap_or_else(|| self.ana_source(&[&self.ana.annexin_channel, &self.ana.pi_channel]));
        let (a_ch, p_ch) = (src.channels[0].clone(), src.channels[1].clone());
        let res = self.ana_values_at(src.sample, &src.restrict, &a_ch).and_then(|a| self.ana_values_at(src.sample, &src.restrict, &p_ch).map(|p| (a, p))).and_then(|(a, p)| sf_core::analysis::apoptosis_at(&a, &p, (annexin, viability), (sf_core::analysis::ThresholdBasis::Manual, sf_core::analysis::ThresholdBasis::Manual)));
        match res {
            Ok(r) => {
                let q = r.quadrants;
                self.status = format!("Apoptosis at thresholds set by hand ({a_ch} {annexin:.0}, {p_ch} {viability:.0}): live {:.1}%, early {:.1}%, late {:.1}%, necrotic {:.1}%.", q.live, q.early, q.late, q.necrotic);
                self.ana.apop = Some((label, r, pts));
            }
            Err(e) => self.fail(e),
        }
    }

    /// A threshold was dragged on the apoptosis plot: count every event again.
    pub(super) fn apoptosis_dragged(&mut self, ctx: &egui::Context) {
        if let Some((a, v)) = ctx.data_mut(|d| d.remove_temp::<(f64, f64)>(egui::Id::new(DRAGGED))) {
            self.apoptosis_set_thresholds(a, v);
        }
    }

    /// The population the analysis runs on, in sample `si` (`None` when that sample has no such population).
    fn ana_node_at(&self, si: usize, restrict: &[String]) -> Option<sf_gating::NodeId> {
        if si >= self.session.samples().len() {
            return None;
        }
        if restrict.is_empty() {
            return Some(GateTree::ROOT);
        }
        let refs: Vec<&str> = restrict.iter().map(|s| s.as_str()).collect();
        self.session.tree(si).find(&refs)
    }

    /// What the last result of `kind` was computed on (the current choices when there is no record of it).
    fn ana_result_source(&self, kind: Kind) -> Source {
        let src = match kind {
            Kind::Apoptosis => self.ana.apop_src.clone(),
            Kind::Cycle => self.ana.cycle_src.clone(),
            Kind::Prolif => None,
        };
        src.unwrap_or_else(|| match kind {
            Kind::Apoptosis => self.ana_source(&[&self.ana.annexin_channel, &self.ana.pi_channel]),
            Kind::Cycle => self.ana_source(&[&self.ana.cycle_channel]),
            Kind::Prolif => self.ana_source(&[&self.ana.prolif_channel]),
        })
    }

    /// The population the analysis' gates sit under in sample `si`: the analysed population of the last result.
    fn ana_gate_parent(&self, kind: Kind, si: usize) -> Option<sf_gating::NodeId> {
        self.ana_node_at(si, &self.ana_result_source(kind).restrict)
    }

    /// The names of the gates an analysis makes, in the order they are shown.
    pub fn ana_gate_names(kind: Kind) -> &'static [&'static str] {
        match kind {
            Kind::Apoptosis => &["Live", "Early apoptotic", "Late apoptotic", "Necrotic"],
            Kind::Cycle => &["G0/G1", "S", "G2/M"],
            Kind::Prolif => &[],
        }
    }

    /// Turn the last result into ORDINARY gates under the analysed population and give them to All Samples: a
    /// quadrant gate at the two thresholds (apoptosis) or three interval gates at the phase boundaries (cell
    /// cycle). From then on they are gates like any other: dragged on the plot, compared across samples, counted
    /// in Statistics, exported. Running again moves the existing gates instead of adding new ones.
    pub fn ana_make_gates(&mut self, kind: Kind) -> Result<String, String> {
        // all of its gates, in every sample, are one step to undo
        self.session.begin_step();
        let done = self.ana_gates_made(kind);
        self.session.close_step();
        done
    }

    fn ana_gates_made(&mut self, kind: Kind) -> Result<String, String> {
        use crate::density::PlotKind;
        use crate::drawing::{Shape as Drawn, Tool};
        use sf_core::scale::ScaleSpec;
        // the sample, population and channels of the RESULT (the panel may show other choices since the run)
        let src = self.ana_result_source(kind);
        let si = src.sample;
        let node = self.ana_node_at(si, &src.restrict).ok_or("the analysed population does not exist in this sample")?;
        let id = self.session.open_population(si, node)?;
        let existing = |app: &Self, name: &str| app.session.tree(si).children(node).ok().and_then(|c| c.iter().copied().find(|&k| app.session.tree(si).name(k).ok() == Some(name)));
        let mut made: Vec<sf_gating::NodeId> = Vec::new();
        let updated;
        match kind {
            Kind::Apoptosis => {
                let (ta, tp) = self.ana.apop.as_ref().map(|(_, r, _)| (r.annexin_threshold, r.pi_threshold)).ok_or("Run the analysis first")?;
                let scale = if self.ana.cofactor > 0.0 { ScaleSpec::Arcsinh { cofactor: self.ana.cofactor } } else { ScaleSpec::Identity };
                let t = scale.build()?;
                let (cx, cy) = (t.forward(ta), t.forward(tp));
                let (xc, yc) = (src.channels[0].clone(), src.channels[1].clone());
                {
                    let w = self.session.window_mut(id).ok_or("no window")?;
                    (w.x_chan, w.y_chan, w.x_scale, w.y_scale, w.kind, w.tool) = (xc, yc, scale.clone(), scale, PlotKind::Pseudocolor, Tool::Pointer);
                    w.drawing.cancel();
                }
                match existing(self, "Live") {
                    Some(live) if !self.session.quadrant_set(si, live).is_empty() => {
                        self.session.move_quadrants(si, live, cx, cy)?;
                        made = self.session.quadrant_set(si, live);
                        updated = true;
                    }
                    Some(_) => return Err("A population called 'Live' already exists here and is not a quadrant gate; rename or delete it first".into()),
                    None => {
                        // the quadrant tool's order: x+y+, x-y+, x-y-, x+y-
                        let ids = self.session.commit_quadrants(id, cx, cy)?;
                        for (n, name) in ids.iter().zip(["Late apoptotic", "Necrotic", "Live", "Early apoptotic"]) {
                            self.session.rename(si, *n, name)?;
                        }
                        made = ids;
                        updated = false;
                    }
                }
            }
            Kind::Cycle => {
                let b = self.ana.cycle.as_ref().map(|(_, r)| r.boundaries).ok_or("Run the analysis first")?;
                let ch = src.channels[0].clone();
                {
                    let w = self.session.window_mut(id).ok_or("no window")?;
                    (w.x_chan, w.x_scale, w.kind, w.tool) = (ch.clone(), ScaleSpec::Identity, PlotKind::Histogram, Tool::Pointer);
                    w.drawing.cancel();
                }
                let mut any_old = false;
                for (name, lo, hi) in [("G0/G1", b[0], b[1]), ("S", b[1], b[2]), ("G2/M", b[2], b[3])] {
                    if !(hi > lo) {
                        return Err(format!("the fit gave no room for {name}; the phase boundaries are {b:?}"));
                    }
                    match existing(self, name) {
                        Some(k) => {
                            let mut g = self.session.gate_of(si, k).filter(|g| matches!(g.kind, sf_gating::GateKind::Interval) && g.x_chan == ch).ok_or_else(|| format!("A population called '{name}' already exists here and is not an interval on {ch}; rename or delete it first"))?;
                            g.xs = vec![lo, hi];
                            self.session.edit_gate(si, k, g)?;
                            made.push(k);
                            any_old = true;
                        }
                        None => made.push(self.session.commit_shape(id, &Drawn::Interval { x0: lo, x1: hi }, name)?),
                    }
                }
                updated = any_old;
            }
            Kind::Prolif => return Err("Generation gates are not made yet".into()),
        }
        // every sample gets the same gates (a sample without the parent population is named in the Analysis Log)
        for &n in &made {
            self.session.apply_to_group(si, n, crate::session::ALL_SAMPLES)?;
        }
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.refit = true;
        }
        // the samples that have them all, counted
        let paths: Vec<Vec<String>> = made.iter().filter_map(|&n| self.session.tree(si).path(n).ok()).collect();
        let all = self.session.samples().len();
        let n = (0..all).filter(|&s| paths.iter().all(|p| self.session.tree(s).find(&p.iter().map(String::as_str).collect::<Vec<_>>()).is_some())).count();
        let left = if n < all { format!(" {} sample(s) lack the population above them (named in the Analysis Log).", all - n) } else { String::new() };
        Ok(format!("{} {} gate(s) on {n} sample(s): {}.{left} They are ordinary gates now: drag them on the plot (Workstation), or compare the samples in the table.", if updated { "Updated" } else { "Made" }, made.len(), Self::ana_gate_names(kind).join(", ")))
    }

    /// Percent of the analysed population inside each of the analysis' gates, for every sample (`None` where a
    /// sample lacks the population or the gate).
    pub fn ana_gate_table(&mut self, kind: Kind) -> Vec<(usize, Vec<Option<f64>>)> {
        let names = Self::ana_gate_names(kind);
        (0..self.session.samples().len())
            .map(|i| {
                let Some(parent) = self.ana_gate_parent(kind, i) else { return (i, vec![None; names.len()]) };
                // a percentage of an empty population is undefined: blank, never 0
                let total = self.session.count(i, parent) as f64;
                if total <= 0.0 {
                    return (i, vec![None; names.len()]);
                }
                let row = names
                    .iter()
                    .map(|name| {
                        let k = self.session.tree(i).children(parent).ok()?.iter().copied().find(|&k| self.session.tree(i).name(k).ok() == Some(*name))?;
                        Some(100.0 * self.session.count(i, k) as f64 / total)
                    })
                    .collect();
                (i, row)
            })
            .collect()
    }

    /// Under a result: make the gates, and the table of every sample read from those gates.
    fn ana_gates_ui(&mut self, ui: &mut egui::Ui, kind: Kind) {
        ui.add_space(10.0);
        ui.separator();
        theme::section(ui, "Gates on all samples");
        theme::caption(ui, match kind {
            Kind::Apoptosis => "Puts a quadrant gate at the two thresholds on every sample. It is an ordinary gate: open a sample and drag the crosshair, and the numbers below follow.",
            _ => "Puts three interval gates at the phase boundaries on every sample. They are ordinary gates: open a sample and drag their edges, and the numbers below follow. A gate counts the events between its edges; the fitted percentages above also split the overlap between phases, so the two can differ.",
        });
        let table = self.ana_gate_table(kind);
        let have = table.iter().any(|(_, r)| r.iter().any(|v| v.is_some()));
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new(if have { "Update the gates from this result" } else { "Make gates on all samples" }).strong()).fill(theme::accent_dim())).clicked() {
                self.status = match self.ana_make_gates(kind) {
                    Ok(m) => m,
                    Err(e) => format!("Could not make the gates: {e}"),
                };
            }
            if self.session.all_synced {
                theme::caption(ui, "Moving a gate moves it in every sample; Alt+drag moves it in one.");
            } else {
                self.together_box(ui, crate::session::ALL_SAMPLES);
            }
        });
        if !have {
            return;
        }
        ui.add_space(6.0);
        self.ana_live_graph(ui, kind, &table);
        ui.add_space(10.0);
        let names = Self::ana_gate_names(kind);
        let mut open: Option<usize> = None;
        let mut show: Option<usize> = None;
        egui::Grid::new(("ana_gate_table", kind as u8)).striped(true).spacing([16.0, 3.0]).show(ui, |ui| {
            ui.label(RichText::new("Sample").size(11.0).color(theme::muted()));
            for n in names {
                ui.label(RichText::new(format!("{n} %")).size(11.0).color(theme::muted()));
            }
            ui.label("");
            ui.end_row();
            for (i, row) in &table {
                ui.label(self.session.samples()[*i].name.trim_end_matches(".fcs"));
                for v in row {
                    ui.label(RichText::new(v.map_or("—".to_string(), |v| format!("{v:.1}"))).monospace());
                }
                if ui.small_button("Show").on_hover_text("Show this sample in the gating graph above").clicked() {
                    show = Some(*i);
                }
                if ui.small_button("Workstation").on_hover_text("Show this sample's plot with the gates, in the Workstation").clicked() {
                    open = Some(*i);
                }
                ui.end_row();
            }
        });
        if ui.button("Copy table").clicked() {
            let mut t = format!("sample\t{}\n", names.join(" %\t") + " %");
            for (i, row) in &table {
                t += &format!("{}\t{}\n", self.session.samples()[*i].name, row.iter().map(|v| v.map_or(String::new(), |v| format!("{v:.2}"))).collect::<Vec<_>>().join("\t"));
            }
            ui.ctx().copy_text(t);
        }
        if show.is_some() {
            self.ana.shown = show;
        }
        if let Some(i) = open {
            self.status = match self.ana_open_gates(kind, i) {
                Ok(()) => format!("{}: drag the gates on the plot; the analysis table follows.", self.session.samples()[i].name),
                Err(e) => e,
            };
        }
    }

    /// The sample the live gating graph shows.
    pub fn ana_shown(&self, kind: Kind) -> usize {
        let n = self.session.samples().len();
        self.ana.shown.filter(|&i| i < n).unwrap_or_else(|| self.ana_result_source(kind).sample.min(n.saturating_sub(1)))
    }

    /// The graph window of the live gating graph: sample `si`'s analysed population on the axes of the analysis'
    /// gates. An ordinary graph window (it is listed in the Workstation too), so its gates are edited exactly as
    /// there.
    pub fn ana_live_window(&mut self, kind: Kind, si: usize) -> Result<u64, String> {
        let parent = self.ana_gate_parent(kind, si).ok_or("this sample does not have the analysed population")?;
        let first = Self::ana_gate_names(kind).first().copied().unwrap_or("");
        let gate = self.session.tree(si).children(parent).ok().and_then(|c| c.iter().copied().find(|&k| self.session.tree(si).name(k).ok() == Some(first))).and_then(|k| self.session.gate_of(si, k)).ok_or("this sample does not have the gates yet")?;
        let k = kind as usize;
        let id = match self.ana.live_win[k].filter(|&p| self.session.window(p).is_some_and(|w| w.sample == si && w.node == parent)) {
            Some(id) => id,
            None => {
                // the window shown before (another sample) goes, if this screen opened it
                if let Some(old) = self.ana.live_win[k].take() {
                    self.session.close_window(old);
                    self.ws.graphs.remove(&old);
                }
                let existed = self.session.windows.iter().any(|w| w.sample == si && w.node == parent);
                let id = self.session.open_population(si, parent)?;
                if !existed {
                    self.ana.live_win[k] = Some(id);
                    if let Some(w) = self.session.window_mut(id) {
                        w.tool = crate::drawing::Tool::Pointer;
                    }
                }
                id
            }
        };
        // always on the gates' own axes, so the gates are drawn and can be grabbed
        let want_kind = if gate.y_chan.is_some() { crate::density::PlotKind::Pseudocolor } else { crate::density::PlotKind::Histogram };
        let mut moved = false;
        if let Some(w) = self.session.window_mut(id) {
            let off_axes = w.x_chan != gate.x_chan || w.x_scale != gate.x_scale || (w.kind == crate::density::PlotKind::Histogram) != gate.y_chan.is_none() || gate.y_chan.as_ref().is_some_and(|y| *y != w.y_chan || gate.y_scale != w.y_scale);
            if off_axes {
                w.x_chan = gate.x_chan.clone();
                w.x_scale = gate.x_scale.clone();
                if let Some(y) = &gate.y_chan {
                    (w.y_chan, w.y_scale) = (y.clone(), gate.y_scale.clone());
                }
                w.kind = want_kind;
                moved = true;
            }
        }
        if moved {
            if let Some(g) = self.ws.graphs.get_mut(&id) {
                g.refit = true;
            }
        }
        Ok(id)
    }

    /// The live gating graph under a result: one sample's plot with the analysis' gates, dragged like in the
    /// Workstation; the percentages and the table follow at once.
    fn ana_live_graph(&mut self, ui: &mut egui::Ui, kind: Kind, table: &[(usize, Vec<Option<f64>>)]) {
        let with_gates: Vec<usize> = table.iter().filter(|(_, r)| r.iter().any(|v| v.is_some())).map(|(i, _)| *i).collect();
        let mut si = self.ana_shown(kind);
        if !with_gates.contains(&si) {
            if let Some(&first) = with_gates.first() {
                si = first;
            }
        }
        let mut out = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Gating").strong());
            super::theme::combo(("ana_live_sample", kind as u8)).width(320.0).selected_text(self.session.samples()[si].name.clone()).show_ui(ui, |ui| {
                for &i in &with_gates {
                    if ui.selectable_label(i == si, self.session.samples()[i].name.clone()).clicked() {
                        si = i;
                    }
                }
            });
            ui.label(RichText::new("drag the gates; the numbers follow").size(11.0).color(theme::muted()));
            out = super::icons::button(ui, super::icons::Icon::Detach, 22.0, false, "Open this graph in a window of its own").clicked();
        });
        self.ana.shown = Some(si);
        let id = match self.ana_live_window(kind, si) {
            Ok(id) => id,
            Err(e) => {
                theme::caption(ui, &e);
                return;
            }
        };
        if out {
            self.ws.detached.insert(id);
        }
        if self.ws.detached.contains(&id) {
            ui.horizontal(|ui| {
                theme::caption(ui, "This graph is in a window of its own.");
                if ui.small_button("Put it back").clicked() {
                    self.ws.detached.remove(&id);
                }
            });
            return;
        }
        let key = ["live cycle", "live proliferation", "live apoptosis"][kind as usize];
        let rect = plot_panel::room(ui, key, egui::vec2(480.0, 470.0));
        // a press on the graph makes it the active graph, so Delete, Ctrl+Z and the arrow keys act on it
        if ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| rect.contains(p))) {
            self.ws.tab = super::workstation::Tab::Graph(id);
        }
        let mut gui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(1.0)).id_salt(("ana_live", kind as u8)));
        gui.set_clip_rect(rect.intersect(ui.clip_rect()));
        let ctx = ui.ctx().clone();
        self.graph_view(&mut gui, &ctx, id, false);
        plot_panel::grips(ui, key, rect);
    }

    /// Show sample `i` in the Workstation on the axes the analysis' gates were made on.
    pub fn ana_open_gates(&mut self, kind: Kind, i: usize) -> Result<(), String> {
        let parent = self.ana_gate_parent(kind, i).ok_or("this sample does not have that population")?;
        let first = Self::ana_gate_names(kind).first().copied().unwrap_or("");
        let gate = self.session.tree(i).children(parent).ok().and_then(|c| c.iter().copied().find(|&k| self.session.tree(i).name(k).ok() == Some(first))).and_then(|k| self.session.gate_of(i, k)).ok_or("this sample does not have the gates yet")?;
        let id = self.open_tab(i, parent)?;
        if let Some(w) = self.session.window_mut(id) {
            w.x_chan = gate.x_chan.clone();
            w.x_scale = gate.x_scale.clone();
            match &gate.y_chan {
                Some(y) => (w.y_chan, w.y_scale, w.kind) = (y.clone(), gate.y_scale.clone(), crate::density::PlotKind::Pseudocolor),
                None => w.kind = crate::density::PlotKind::Histogram,
            }
            w.tool = crate::drawing::Tool::Pointer;
        }
        if let Some(g) = self.ws.graphs.get_mut(&id) {
            g.refit = true;
        }
        self.module = super::Module::Workstation;
        Ok(())
    }

    /// Left panel shared by the three screens: sample, population, channels, options, run button.
    fn ana_panel(&mut self, ui: &mut egui::Ui, kind: Kind) {
        let n = self.session.samples().len();
        let (title, blurb) = match kind {
            Kind::Cycle => ("Cell cycle", "Fits the DNA-content histogram of a population with G0/G1 and G2/M peaks (G2/M at twice the G1 position) and an S-phase plateau between them."),
            Kind::Prolif => ("Proliferation", "Fits a dye-dilution histogram with one peak per generation, spaced one halving apart, and reports the division and proliferation indices."),
            Kind::Apoptosis => ("Apoptosis", "Splits Annexin V against a viability dye at the density valley of each axis into live, early apoptotic, late apoptotic and necrotic fractions."),
        };
        ui.label(RichText::new(title).strong().size(16.0));
        theme::caption(ui, blurb);
        theme::section(ui, "Data");
        let cur = self.session.samples()[self.ana.sample].name.clone();
        let mut chosen = self.ana.sample;
        super::theme::combo("ana_sample").width(260.0).selected_text(cur).show_ui(ui, |ui| {
            for i in 0..n {
                if ui.selectable_label(i == chosen, self.session.samples()[i].name.clone()).clicked() {
                    chosen = i;
                }
            }
        });
        if chosen != self.ana.sample {
            self.ana.sample = chosen;
            self.ana.restrict.clear();
        }
        let si = self.ana.sample;
        let paths: Vec<Vec<String>> = self.session.tree(si).self_and_descendants(GateTree::ROOT).unwrap_or_default().into_iter().skip(1).filter_map(|id| self.session.tree(si).path(id).ok()).collect();
        let cur = if self.ana.restrict.is_empty() { "All events".to_string() } else { self.ana.restrict.join(" ▸ ") };
        super::theme::combo("ana_pop").width(260.0).selected_text(format!("Population: {cur}")).show_ui(ui, |ui| {
            if ui.selectable_label(self.ana.restrict.is_empty(), "All events").clicked() {
                self.ana.restrict.clear();
            }
            for p in paths {
                if ui.selectable_label(self.ana.restrict == p, p.join(" ▸ ")).clicked() {
                    self.ana.restrict = p;
                }
            }
        });
        let chans = self.session.sample(si).channels.clone();
        let pick = |ui: &mut egui::Ui, id: &str, label: &str, cur: &mut String| {
            ui.horizontal(|ui| {
                ui.label(label);
                super::theme::combo(id.to_string()).width(170.0).selected_text(cur.clone()).show_ui(ui, |ui| {
                    let q = super::theme::param_search(ui, id, chans.len(), true);
                    for c in chans.iter().filter(|c| super::theme::param_matches(&q, &[c.as_str()])) {
                        if ui.selectable_label(c == cur, c.as_str()).clicked() {
                            *cur = c.clone();
                        }
                    }
                });
            });
        };
        match kind {
            Kind::Cycle => {
                pick(ui, "cc_chan", "DNA channel", &mut self.ana.cycle_channel);
                theme::section(ui, "Model");
                ui.radio_value(&mut self.ana.dj_fox, true, "Dean–Jett–Fox (G2/M width free)");
                ui.radio_value(&mut self.ana.dj_fox, false, "Watson pragmatic (G2/M width = 2 × G1)");
                ui.checkbox(&mut self.ana.cycle_model.free_ratio, "Fit the G2/G1 ratio (1.6–2.4)").on_hover_text("Otherwise G2/M sits at exactly twice G0/G1; dye binding and instrument linearity often make it 1.9–2.1");
                ui.checkbox(&mut self.ana.cycle_model.poisson_weights, "Poisson weights").on_hover_text("Weight each bin by its counting error, so the tall G0/G1 peak does not drown the S phase");
                let mut quad = self.ana.cycle_model.s_shape == sf_core::analysis::SShape::Quadratic;
                if ui.checkbox(&mut quad, "Curved S phase (quadratic)").on_hover_text("S phase as a non-negative second-degree polynomial between the peaks (Dean, Jett & Fox), not a flat plateau").changed() {
                    self.ana.cycle_model.s_shape = if quad { sf_core::analysis::SShape::Quadratic } else { sf_core::analysis::SShape::Flat };
                }
                ui.checkbox(&mut self.ana.cycle_model.debris, "Fit debris").on_hover_text("An exponential debris component falling from zero; it is left out of the phase percentages and reported on its own");
                ui.checkbox(&mut self.ana.use_hint, "Start from a G0/G1 peak position");
                if self.ana.use_hint {
                    ui.add(egui::DragValue::new(&mut self.ana.mu_hint).speed(100.0).range(0.0..=1e9));
                    self.ana.mu_hint = self.peak_told(ui, si, self.ana.mu_hint);
                }
                if ui.checkbox(&mut self.ana.use_g2_hint, "Start from a G2/M peak position").on_hover_text("When the G0/G1 peak is small (G2/M arrest), give where G2/M sits; G0/G1 is taken as half of it").changed() && self.ana.use_g2_hint {
                    self.ana.use_hint = false;
                }
                if self.ana.use_g2_hint {
                    self.ana.use_hint = false;
                    ui.add(egui::DragValue::new(&mut self.ana.g2_hint).speed(100.0).range(0.0..=1e9));
                    self.ana.g2_hint = self.peak_told(ui, si, self.ana.g2_hint);
                }
                ui.horizontal(|ui| {
                    ui.label("Histogram bins");
                    ui.add(egui::DragValue::new(&mut self.ana.cycle_bins).range(64..=1024).speed(4.0)).on_hover_text("Fewer bins for small samples or broad peaks, more for sharp peaks (default 256)");
                });
            }
            Kind::Prolif => {
                pick(ui, "pf_chan", "Dye channel", &mut self.ana.prolif_channel);
                ui.horizontal(|ui| {
                    ui.label("Most generations");
                    ui.add(egui::DragValue::new(&mut self.ana.generations).range(2..=12));
                });
            }
            Kind::Apoptosis => {
                pick(ui, "ap_ann", "Annexin V", &mut self.ana.annexin_channel);
                pick(ui, "ap_pi", "Viability dye", &mut self.ana.pi_channel);
                ui.horizontal(|ui| {
                    ui.label("arcsinh cofactor");
                    ui.add(egui::DragValue::new(&mut self.ana.cofactor).range(0.0..=100_000.0).speed(1.0));
                });
                theme::caption(ui, "Automatic thresholds are found on the arcsinh scale and counted on the raw values. 0 = raw.");
                theme::section(ui, "Thresholds from");
                let names: Vec<String> = self.session.samples().iter().enumerate().filter(|(i, _)| *i != self.ana.sample).map(|(_, s)| s.name.clone()).collect();
                let shown = self.ana.control.clone().unwrap_or_else(|| "Automatic (a guess)".to_string());
                super::theme::combo("ap_control").width(250.0).selected_text(shown).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.ana.control, None, "Automatic (a guess)");
                    for n in &names {
                        ui.selectable_value(&mut self.ana.control, Some(n.clone()), format!("Negative control: {n}"));
                    }
                });
                if self.ana.control.is_some() {
                    ui.horizontal(|ui| {
                        ui.label("Control percentile");
                        ui.add(egui::DragValue::new(&mut self.ana.control_percentile).range(90.0..=99.9).speed(0.1));
                    });
                    let ctl = self.session.samples().iter().position(|x| Some(&x.name) == self.ana.control.as_ref());
                    let (path, chan, v) = (self.ana.restrict.clone(), self.ana.annexin_channel.clone(), self.ana.control_percentile);
                    if let Some(c) = ctl {
                        if let Some(t) = self.tell_percentile(&ui.ctx().clone(), &[c], &path, Some(si), &path, &chan, v, 1) {
                            theme::caption(ui, "On Annexin V:");
                            super::tells::show(ui, &t, 0.0);
                        }
                    }
                    theme::caption(ui, "The threshold on each axis is this percentile of the control (an unstained or untreated tube, same population). At 99, 1 % of the control is positive by construction.");
                } else {
                    theme::caption(ui, "Without a control the thresholds are a guess from this sample's own shape. No automatic rule is reliable on real data: an unstained tube can be split at 90 % \"positive\". Use a control for numbers you will report.");
                }
            }
        }
        ui.add_space(10.0);
        if ui.add(egui::Button::new(RichText::new("Run").strong()).fill(theme::accent_dim()).min_size(egui::vec2(260.0, 32.0))).clicked() {
            match kind {
                Kind::Cycle => self.run_cell_cycle(),
                Kind::Prolif => self.run_proliferation(),
                Kind::Apoptosis => self.run_apoptosis(),
            }
        }
    }

    fn ana_frame(&mut self, ui: &mut egui::Ui, kind: Kind, body: impl FnOnce(&mut Self, &mut egui::Ui)) {
        if self.session.samples().is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Load a sample first.").color(theme::muted())));
            return;
        }
        self.ana_sync();
        self.ana_follow(kind);
        self.dock(ui, super::docks::Side::Left, 300.0, |app, ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| app.ana_panel(ui, kind));
        });
        });
        egui::CentralPanel::default().frame(egui::Frame::none().inner_margin(egui::Margin::same(14.0))).show_inside(ui, |ui| {
            super::theme::panel_scroll(ui, |ui| body(self, ui));
        });
    }

    pub(super) fn cell_cycle_screen(&mut self, ui: &mut egui::Ui) {
        self.ana_frame(ui, Kind::Cycle, |app, ui| {
            let channel = app.ana_result_source(Kind::Cycle).channels.first().map(|c| app.session.channel_label(c)).unwrap_or_default();
            let Some((label, r)) = app.ana.cycle.clone() else {
                ui.label(RichText::new("Pick the DNA channel and press Run.").color(theme::muted()));
                return;
            };
            let shown = r.clone();
            plot_panel::show(ui, "cell cycle", &format!("{label} · {} events fitted", r.n), [520.0, 400.0], move |ui, rect| draw_cycle(ui, rect, &shown, &channel));
            ui.add_space(8.0);
            egui::Grid::new("cycle_tbl").num_columns(4).spacing([24.0, 4.0]).show(ui, |ui| {
                for h in ["Phase", "% of cells", "Peak", "CV %"] {
                    ui.label(RichText::new(h).color(theme::muted()));
                }
                ui.end_row();
                for (name, pct, peak) in [("G0/G1", r.g1_pct, Some((r.mu_g1, r.cv_g1))), ("S", r.s_pct, None), ("G2/M", r.g2_pct, Some((r.mu_g2, r.cv_g2)))] {
                    ui.label(name);
                    ui.label(format!("{pct:.1}"));
                    ui.label(peak.map(|p| format!("{:.0}", p.0)).unwrap_or_default());
                    ui.label(peak.map(|p| format!("{:.1}", p.1)).unwrap_or_default());
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            ui.label(format!("G2/G1 ratio {:.2} · R² {:.4} · RMSE {:.2}{}", r.ratio, r.r2, r.rmse, r.debris_pct.map(|d| format!(" · debris {d:.1} % of events, left out")).unwrap_or_default()));
            if r.r2 < 0.8 {
                ui.label(RichText::new(format!("Poor fit (R² {:.2}). This histogram does not look like a DNA-content distribution with a G0/G1 and a G2/M peak, so the phase percentages are not reliable. Check the channel, gate single cells first, or place the G0/G1 peak by hand.", r.r2)).color(theme::warn()));
            }
            if ui.button("Copy results").clicked() {
                let t = format!("sample\t{label}\nG0/G1 %\t{:.2}\nS %\t{:.2}\nG2/M %\t{:.2}\nCV G0/G1 %\t{:.2}\nCV G2/M %\t{:.2}\nR2\t{:.4}\nevents\t{}\n", r.g1_pct, r.s_pct, r.g2_pct, r.cv_g1, r.cv_g2, r.r2, r.n);
                ui.ctx().copy_text(t);
            }
            app.ana_gates_ui(ui, Kind::Cycle);
        });
    }

    pub(super) fn proliferation_screen(&mut self, ui: &mut egui::Ui) {
        self.ana_frame(ui, Kind::Prolif, |app, ui| {
            let channel = app.ana_result_source(Kind::Prolif).channels.first().map(|c| app.session.channel_label(c)).unwrap_or_default();
            let Some((label, r)) = app.ana.prolif.clone() else {
                ui.label(RichText::new("Pick the dye channel and press Run.").color(theme::muted()));
                return;
            };
            let shown = r.clone();
            plot_panel::show(ui, "proliferation", &format!("{label} · {} events fitted", r.n), [520.0, 400.0], move |ui, rect| draw_generations(ui, rect, &shown, &channel));
            theme::caption(ui, "Generation 0 (undivided) is the brightest peak, on the right.");
            ui.add_space(8.0);
            egui::Grid::new("index_tbl").num_columns(5).spacing([24.0, 4.0]).show(ui, |ui| {
                for h in ["Division index", "Proliferation index", "% divided", "Expansion index", "Replication index"] {
                    ui.label(RichText::new(h).color(theme::muted()));
                }
                ui.end_row();
                for v in [format!("{:.2}", r.di), format!("{:.2}", r.pi), format!("{:.1}", r.pct_divided), format!("{:.2}", r.ei), format!("{:.2}", r.ri)] {
                    ui.label(v);
                }
                ui.end_row();
            });
            ui.add_space(8.0);
            egui::Grid::new("gen_tbl").num_columns(3).spacing([24.0, 4.0]).show(ui, |ui| {
                for h in ["Generation", "Cells", "% of cells"] {
                    ui.label(RichText::new(h).color(theme::muted()));
                }
                ui.end_row();
                for g in &r.generations {
                    ui.label(RichText::new(format!("● {}", g.number)).color(GEN[g.number % GEN.len()]));
                    ui.label(format!("{:.0}", g.count));
                    ui.label(format!("{:.2}", g.pct));
                    ui.end_row();
                }
            });
            theme::caption(ui, "Indices use the precursor cohort of each generation (cells ÷ 2^generation), so they are not biased by the doubling in cell number.");
            if ui.button("Copy results").clicked() {
                let mut t = format!("sample\t{label}\nDI\t{:.3}\nPI\t{:.3}\n% divided\t{:.2}\nEI\t{:.3}\nRI\t{:.3}\n", r.di, r.pi, r.pct_divided, r.ei, r.ri);
                for g in &r.generations {
                    t += &format!("generation {}\t{:.0}\t{:.2}\n", g.number, g.count, g.pct);
                }
                ui.ctx().copy_text(t);
            }
        });
    }

    pub(super) fn apoptosis_screen(&mut self, ui: &mut egui::Ui) {
        self.ana_frame(ui, Kind::Apoptosis, |app, ui| {
            // once the gates are made, the screen shows them live instead of the fitted picture
            let have_gates = app.ana_gate_table(Kind::Apoptosis).iter().any(|(_, r)| r.iter().any(|v| v.is_some()));
            let cof = app.ana.cofactor;
            let src = app.ana_result_source(Kind::Apoptosis);
            let (a_ch, p_ch) = (src.channels[0].clone(), src.channels[1].clone());
            let Some((label, r, pts)) = app.ana.apop.clone() else {
                ui.label(RichText::new("Pick the two channels and press Run.").color(theme::muted()));
                return;
            };
            if have_gates {
                ui.label(RichText::new(format!("{label} · {} events", r.n)).strong());
                ui.label(RichText::new(format!("The fit put the thresholds at {a_ch} {:.1} and {p_ch} {:.1} ({} · {}). The gates started there; the graph and the numbers show them as they are now.", r.annexin_threshold, r.pi_threshold, r.annexin_basis.label(), r.pi_basis.label())).size(11.0).color(theme::muted()));
                app.ana_gates_ui(ui, Kind::Apoptosis);
                return;
            }
            let q = r.quadrants;
            let shown = Quadrants { pts, thresholds: (r.annexin_threshold, r.pi_threshold), shares: [q.live, q.early, q.late, q.necrotic], cofactor: cof.max(0.0), titles: (app.session.channel_label(&a_ch), app.session.channel_label(&p_ch)) };
            plot_panel::show(ui, "apoptosis", &format!("{label} · {} events", r.n), [480.0, 470.0], move |ui, rect| draw_quadrants(ui, rect, &shown));
            theme::caption(ui, "Drag the two lines to move the thresholds.");
            ui.add_space(6.0);
            ui.label(format!("Thresholds (raw units): {a_ch} {:.1} · {p_ch} {:.1}", r.annexin_threshold, r.pi_threshold));
            ui.label(RichText::new(format!("{a_ch}: {} · {p_ch}: {}", r.annexin_basis.label(), r.pi_basis.label())).size(11.0).color(theme::muted()));
            if r.annexin_basis.is_doubtful() || r.pi_basis.is_doubtful() {
                ui.label(RichText::new("At least one threshold is an automatic guess with weak support (the populations overlap, or there is only one). The percentages on that axis are not reliable: choose a negative control under 'Thresholds from', or move the gates by hand after making them.").color(theme::warn()));
            }
            if ui.button("Copy results").clicked() {
                let t = format!("sample\t{label}\nlive %\t{:.2}\nearly apoptotic %\t{:.2}\nlate apoptotic %\t{:.2}\nnecrotic %\t{:.2}\nannexin threshold\t{:.4}\t{}\nviability threshold\t{:.4}\t{}\nevents\t{}\n", q.live, q.early, q.late, q.necrotic, r.annexin_threshold, r.annexin_basis.label(), r.pi_threshold, r.pi_basis.label(), r.n);
                ui.ctx().copy_text(t);
            }
            app.ana_gates_ui(ui, Kind::Apoptosis);
        });
    }
}

/// The DNA histogram, the fitted phases and their sum, with the phases named as gates are.
fn draw_cycle(ui: &mut egui::Ui, rect: Rect, r: &CycleResult, channel: &str) {
    let top = r.hist.iter().chain(&r.total).cloned().fold(1.0, f64::max) * 1.22;
    let half = r.x.get(1).map_or(0.0, |b| (b - r.x[0]) / 2.0);
    let f = Frame::new(rect, (r.x.first().copied().unwrap_or(0.0) - half).min(0.0), r.x.last().copied().unwrap_or(1.0) + half, 0.0, top).titled(channel, "Count");
    f.draw_axes(ui);
    f.histogram(ui, &r.x, &r.hist);
    f.line(ui, &r.x, &r.g1, G1, 1.4);
    f.line(ui, &r.x, &r.s, S_PHASE, 1.4);
    f.line(ui, &r.x, &r.g2, G2, 1.4);
    if r.debris_pct.is_some() {
        f.line(ui, &r.x, &r.debris, INK_SOFT, 1.2);
    }
    f.line(ui, &r.x, &r.total, FIT, 1.4);
    let [_, a, b, _] = r.boundaries;
    f.vline(ui, a, INK_SOFT, "");
    f.vline(ui, b, INK_SOFT, "");
    // a phase is as wide as its peak on the far side, so its name stands over it and not over the empty end
    let (g1_from, g2_to) = ((2.0 * r.mu_g1 - a).max(f.x0), (2.0 * r.mu_g2 - b).min(f.x1));
    let (wide, px) = (f.x1 - f.x0, f.rect.width().max(1.0) as f64);
    let least = 56.0 * wide / px;
    f.part(ui, g1_from.min(a - least), a, "G0/G1", r.g1_pct);
    f.part(ui, a, b, "S", r.s_pct);
    f.part(ui, b, g2_to.max(b + least), "G2/M", r.g2_pct);
}

/// The dye histogram with one curve per generation, numbered at its peak.
fn draw_generations(ui: &mut egui::Ui, rect: Rect, r: &ProliferationResult, channel: &str) {
    let top = r.hist.iter().chain(&r.total).cloned().fold(1.0, f64::max) * 1.12;
    let mut f = Frame::new(rect, r.x.first().copied().unwrap_or(0.0), r.x.last().copied().unwrap_or(1.0), 0.0, top).titled(channel, "Count");
    f.x = Along::Log10;
    f.draw_axes(ui);
    f.histogram(ui, &r.x, &r.hist);
    f.line(ui, &r.x, &r.total, FIT, 1.4);
    for (k, c) in r.curves.iter().enumerate() {
        f.line(ui, &r.x, c, GEN[k % GEN.len()], 1.4);
    }
    let p = ui.painter_at(f.rect);
    for (k, c) in r.curves.iter().enumerate() {
        let Some((i, h)) = c.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)) else { continue };
        if h > top * 0.02 {
            // above the bars as well as the curve
            let near = i.saturating_sub(4)..(i + 5).min(r.hist.len());
            let h = r.hist[near].iter().cloned().fold(h, f64::max);
            p.text(f.to_screen(r.x[i], h) - egui::vec2(0.0, 2.0), Align2::CENTER_BOTTOM, k.to_string(), FontId::proportional(12.0), INK);
        }
    }
}

struct Quadrants {
    pts: std::sync::Arc<Vec<(f64, f64)>>,
    thresholds: (f64, f64),
    /// Live, early apoptotic, late apoptotic, necrotic, in percent.
    shares: [f64; 4],
    cofactor: f64,
    titles: (String, String),
}

/// Where the apoptosis plot leaves the thresholds a drag ended at, in data values (the plot may be in another window).
const DRAGGED: &str = "apoptosis thresholds dragged";

/// The cells in the graphs' pseudocolour, and the two thresholds, which can be dragged.
fn draw_quadrants(ui: &mut egui::Ui, rect: Rect, q: &Quadrants) {
    use crate::density::{bin, render_kind, PlotKind, PlotStyle, Range};
    let cof = q.cofactor;
    let tf = |v: f64| if cof > 0.0 { (v / cof).asinh() } else { v };
    let inv = |t: f64| if cof > 0.0 { cof * t.sinh() } else { t };
    let ends = |v: &mut dyn Iterator<Item = f64>| v.filter(|v| v.is_finite()).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    let (mut tx, mut ty) = (tf(q.thresholds.0), tf(q.thresholds.1));
    let (x0, x1) = ends(&mut q.pts.iter().map(|p| tf(p.0)).chain([tx]));
    let (y0, y1) = ends(&mut q.pts.iter().map(|p| tf(p.1)).chain([ty]));
    let (px, py) = (((x1 - x0) * 0.04).max(1e-6), ((y1 - y0) * 0.04).max(1e-6));
    let mut f = Frame::new(rect, x0 - px, x1 + px, y0 - py, y1 + py).titled(q.titles.0.clone(), q.titles.1.clone());
    (f.x, f.y) = (Along::Arcsinh(cof), Along::Arcsinh(cof));
    f.draw_axes(ui);

    // the picture is made once for each result and size
    let grid = (((f.rect.width() / 2.0) as usize / 16 * 16).clamp(128, 512), ((f.rect.height() / 2.0) as usize / 16 * 16).clamp(128, 512));
    let bits = |v: f64| v.to_bits();
    let key = super::graph::hash_of((q.pts.len(), q.pts.first().map(|p| (bits(p.0), bits(p.1))), q.pts.last().map(|p| (bits(p.0), bits(p.1))), [f.x0, f.x1, f.y0, f.y1].map(bits), grid));
    let slot = egui::Id::new("apoptosis picture");
    let have: Option<(u64, egui::TextureHandle)> = ui.data(|d| d.get_temp(slot));
    let tex = match have.filter(|h| h.0 == key) {
        Some((_, t)) => t,
        None => {
            let g = bin(q.pts.iter().map(|p| (tf(p.0), tf(p.1))), Range { x0: f.x0, x1: f.x1, y0: f.y0, y1: f.y1 }, grid.0, grid.1);
            let pixels = render_kind(&g, PlotKind::Pseudocolor, &PlotStyle::default()).into_iter().map(|p| Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])).collect();
            let t = super::picture::texture(ui.ctx(), "apoptosis", egui::ColorImage { size: [grid.0, grid.1], pixels }, egui::TextureOptions::NEAREST);
            ui.data_mut(|d| d.insert_temp(slot, (key, t.clone())));
            t
        }
    };
    ui.painter_at(f.rect).image(tex.id(), f.rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);

    let resp = ui.interact(f.rect, egui::Id::new("apoptosis thresholds"), egui::Sense::drag());
    let (which_id, at) = (egui::Id::new("apoptosis threshold held"), f.to_screen(tx, ty));
    let near = |p: Pos2| if (p.x - at.x).abs() <= 7.0 { Some(true) } else if (p.y - at.y).abs() <= 7.0 { Some(false) } else { None };
    if resp.drag_started() {
        // where the button went down, not where the pointer is once it counts as a drag
        let from = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
        ui.data_mut(|d| d.insert_temp::<Option<bool>>(which_id, from.and_then(near)));
    }
    let held: Option<bool> = ui.data(|d| d.get_temp::<Option<bool>>(which_id)).flatten();
    if let (Some(on_x), Some(p)) = (held, resp.interact_pointer_pos()) {
        let (dx, dy) = f.to_data(p.clamp(f.rect.min, f.rect.max));
        *(if on_x { &mut tx } else { &mut ty }) = if on_x { dx } else { dy };
        if resp.drag_stopped() {
            ui.data_mut(|d| {
                d.insert_temp(egui::Id::new(DRAGGED), (inv(tx), inv(ty)));
                d.insert_temp::<Option<bool>>(which_id, None);
            });
        }
    }
    match held.or_else(|| resp.hover_pos().and_then(near)) {
        Some(true) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal),
        Some(false) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical),
        None => {}
    }
    f.vline(ui, tx, INK, "");
    f.hline(ui, ty, INK);
    let p = ui.painter_at(f.rect);
    let r = f.rect.shrink(6.0);
    for (name, pct, at, align) in [
        ("Live", q.shares[0], r.left_bottom(), Align2::LEFT_BOTTOM),
        ("Early apoptotic", q.shares[1], r.right_bottom(), Align2::RIGHT_BOTTOM),
        ("Late apoptotic", q.shares[2], r.right_top(), Align2::RIGHT_TOP),
        ("Necrotic", q.shares[3], r.left_top() + egui::vec2(0.0, 14.0), Align2::LEFT_TOP),
    ] {
        let g = p.layout_no_wrap(format!("{name}\n{pct:.1}%"), FontId::proportional(12.0), INK);
        let at = align.anchor_size(at, g.size());
        p.rect_filled(at.expand(2.0), 2.0, Color32::from_rgba_unmultiplied(255, 255, 255, 200));
        p.galley(at.min, g, INK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_guess_prefers_area_channels_and_known_dyes() {
        let c: Vec<String> = ["FSC-A", "PI-W", "PI-A", "FITC-A"].iter().map(|s| s.to_string()).collect();
        assert_eq!(guess_channel(&c, &["PI", "DAPI"]).as_deref(), Some("PI-A"));
        assert_eq!(guess_channel(&c, &["Hoechst", "FITC"]).as_deref(), Some("FITC-A"), "later hints are tried in order");
        assert_eq!(guess_channel(&c, &["CFSE"]), None);
    }
}
