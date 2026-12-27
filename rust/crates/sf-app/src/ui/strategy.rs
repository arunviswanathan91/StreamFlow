//! The gating strategy figure, made automatically from a sample's tree: one panel per gating step, in the order the
//! gates were drawn (parents before children), each showing the parent population on the axes its gates were drawn
//! on, with those gates, their names and percentages. The figure a methods section or a supplement needs.

use super::App;
use crate::density::{PlotKind, PlotStyle};
use crate::figure::{Align, Figure, Item, Text, VAlign};
use crate::layout::{collect, BatchRequest, View};
use crate::plot_figure::{plot_figure, PlotSpec};
use sf_gating::{GateKind, GateTree, NodeId, NodeKind};

/// One panel: the parent population and the axes (channels and scales) of the gates drawn under it.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub parent: Vec<String>,
    pub x: (String, sf_core::scale::ScaleSpec),
    pub y: Option<(String, sf_core::scale::ScaleSpec)>,
    pub gates: Vec<String>,
}

impl App {
    /// Write every sample's gating as a FlowJo workspace (.wsp).
    pub fn export_flowjo_workspace(&mut self, path: &std::path::Path) -> Result<String, String> {
        if self.session.samples().is_empty() {
            return Err("No samples are loaded.".into());
        }
        let (xml, notes) = self.session.to_wsp();
        std::fs::write(path, xml).map_err(|e| format!("could not save {}: {e}", path.display()))?;
        Ok(format!("Wrote a FlowJo workspace for {} sample(s) to {}{}", self.session.samples().len(), path.display(), if notes.is_empty() { ".".to_string() } else { format!(". Not written ({}): {}", notes.len(), notes.join("; ")) }))
    }

    /// Save a sample's gating tree as a template file.
    pub fn save_gating_template(&self, si: usize, path: &std::path::Path) -> Result<String, String> {
        let doc = crate::session::template::template_json(&self.session, si);
        std::fs::write(path, doc.write()).map_err(|e| format!("could not save {}: {e}", path.display()))?;
        Ok(format!("Saved the gating of {} as a template: {}", self.session.sample(si).name, path.display()))
    }

    /// Apply a template file to samples: first the compensation it was gated on (when it carries one and
    /// `with_comp`), then the populations each sample does not have yet (one undo step per sample).
    pub fn apply_gating_template(&mut self, path: &std::path::Path, samples: &[usize], with_comp: bool) -> Result<String, String> {
        self.apply_gating_template_mapped(path, samples, with_comp, &std::collections::HashMap::new())
    }

    /// [`App::apply_gating_template`] with `channel_map` (template channel to sample channel) for channels that cannot
    /// be matched by their marker.
    pub fn apply_gating_template_mapped(&mut self, path: &std::path::Path, samples: &[usize], with_comp: bool, channel_map: &std::collections::HashMap<String, String>) -> Result<String, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        // a GatingML 2.0 strategy (FlowKit, Cytobank, FCS Express): its gates and transformations, matched by channel
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")) {
            let imp = sf_gating::gatingml_import::from_gatingml(&text, crate::sample::COMP_PREFIX)?;
            let o = self.session.apply_template_matched(&imp.tree, samples, None, &std::collections::HashMap::new(), channel_map);
            let mut out = format!("GatingML strategy applied to {} sample(s): {} population(s) added", samples.len(), o.added);
            if !o.notes.is_empty() {
                out.push_str(&format!("; {} skipped: {}", o.notes.len(), o.notes.join("; ")));
            }
            if !imp.notes.is_empty() {
                out.push_str(&format!(". Not read from the file: {}", imp.notes.join("; ")));
            }
            return Ok(out);
        }
        let doc = sf_core::json::Json::parse(&text).map_err(|e| e.to_string())?;
        let tpl = crate::session::template::template_tree(&doc)?;
        let mut out = String::new();
        let comp = if with_comp { crate::session::template::template_comp(&doc) } else { None };
        // the compensation goes on in the same step as the gates (one undo step per sample); where it cannot, the
        // template's Comp- gates are skipped rather than counted under another matrix
        let markers = crate::session::template::template_markers(&doc);
        let o = if crate::session::template::template_undivided(&doc) {
            self.session.apply_undivided_template(&tpl, samples, comp.as_ref(), &markers, channel_map)
        } else {
            self.session.apply_template_matched(&tpl, samples, comp.as_ref(), &markers, channel_map)
        };
        if let Some(m) = &comp {
            out.push_str(&format!("The template's {0}×{0} compensation was applied to {1} sample(s){2}. ", m.detectors.len(), o.comp_applied, if o.comp_failed.is_empty() { String::new() } else { format!(" (not to {}: their gates on Comp- channels were skipped)", o.comp_failed.join("; ")) }));
        }
        self.session.add_expected(&doc);
        let (n, notes) = (o.added, o.notes);
        out.push_str(&format!("Template applied to {} sample(s): {n} population(s) added{}{}", samples.len(), if notes.is_empty() { String::new() } else { format!("; {} skipped: ", notes.len()) }, notes.join("; ")));
        if !o.remapped.is_empty() {
            out.push_str(&format!(". Matched by marker onto other detectors: {}", o.remapped.join("; ")));
        }
        Ok(out)
    }

    /// The gating steps of a sample, depth first: one per (parent, axes) that has gates.
    pub fn strategy_steps(&self, si: usize) -> Vec<Step> {
        let t = self.session.tree(si);
        let mut out: Vec<Step> = Vec::new();
        let mut stack: Vec<NodeId> = vec![GateTree::ROOT];
        while let Some(n) = stack.pop() {
            let kids = t.children(n).map(|c| c.to_vec()).unwrap_or_default();
            stack.extend(kids.iter().rev());
            let parent = t.path(n).unwrap_or_default();
            for k in kids {
                let Ok(NodeKind::Gate(g)) = t.kind(k) else { continue };
                if matches!(g.kind, GateKind::Indexed(_)) {
                    continue;
                }
                let x = (g.x_chan.clone(), g.x_scale.clone());
                let y = g.y_chan.clone().map(|c| (c, g.y_scale.clone()));
                let name = t.name(k).unwrap_or("?").to_string();
                match out.iter_mut().find(|s| s.parent == parent && s.x == x && s.y == y) {
                    Some(s) => s.gates.push(name),
                    None => out.push(Step { parent: parent.clone(), x, y, gates: vec![name] }),
                }
            }
        }
        out
    }

    /// The figure: panels of `panel` points square, `cols` to a row, numbered in gating order.
    pub fn strategy_figure(&mut self, si: usize, cols: usize, panel: f32) -> Result<Figure, String> {
        let steps = self.strategy_steps(si);
        if steps.is_empty() {
            return Err(format!("sample {si} has no gates yet"));
        }
        let cols = cols.clamp(1, 6).min(steps.len());
        let rows = steps.len().div_ceil(cols);
        let (gap, head) = (10.0_f32, 30.0_f32);
        let name = self.session.sample(si).name.trim_end_matches(".fcs").to_string();
        // a one-panel strategy is narrower than its title and subtitle: the canvas grows to them
        let title_w = crate::figure::text_width(&format!("Gating strategy · {name}"), 11.0, true).max(crate::figure::text_width(&format!("{} step(s); each panel shows the parent population on the axes of the gates drawn on it", steps.len()), 7.0, false));
        let mut fig = Figure::new((gap + cols as f32 * (panel + gap)).max(gap + title_w + 12.0), head + rows as f32 * (panel + gap));
        fig.push(Item::Text(Text::new(gap, 14.0, format!("Gating strategy · {name}"), 11.0).align(Align::Left, VAlign::Middle).bold().color([30, 30, 30, 255])));
        fig.push(Item::Text(Text::new(gap, 25.0, format!("{} step(s); each panel shows the parent population on the axes of the gates drawn on it", steps.len()), 7.0).align(Align::Left, VAlign::Middle).color([110, 110, 110, 255])));
        for (i, st) in steps.iter().enumerate() {
            let hist = st.y.is_none();
            let (yc, ys) = st.y.clone().unwrap_or_else(|| st.x.clone());
            let req = BatchRequest {
                population: st.parent.clone(),
                x_chan: st.x.0.clone(),
                y_chan: yc,
                x_scale: st.x.1.clone(),
                y_scale: ys,
                kind: if hist { PlotKind::Histogram } else { PlotKind::Pseudocolor },
                style: PlotStyle::default(),
                samples: vec![si],
                view: View::FitAll,
                show_gates: true,
                show_fmo: false,
            };
            let (common, cells) = collect(&mut self.session, &req)?;
            let cell = &cells[0];
            let Some(pts) = cell.points.as_ref() else { continue };
            let parent = if st.parent.is_empty() { "All Events".to_string() } else { st.parent.last().unwrap().clone() };
            let sub = plot_figure(&PlotSpec {
                width: panel,
                height: panel,
                captions: vec![format!("{}. {parent}", i + 1), format!("→ {}", st.gates.join(", "))],
                points: pts,
                layers: vec![],
                legend: false,
                style: common.style.clone(),
                range: common.range,
                kind: common.kind,
                x_chan: common.x_title.clone(),
                y_chan: common.y_title.clone(),
                x_scale: common.x_scale.clone(),
                y_scale: common.y_scale.clone(),
                gates: cell.gates.clone(),
                fmo: vec![],
                footer: Some(format!("{} events", cell.events)),
                text_scale: 1.0,
            });
            fig.place(sub, gap + (i % cols) as f32 * (panel + gap), head + (i / cols) as f32 * (panel + gap));
        }
        Ok(fig)
    }

    /// Save the figure as PDF, SVG or PNG (by the extension).
    pub fn save_strategy(&mut self, si: usize, path: &std::path::Path) -> Result<String, String> {
        self.save_strategy_at(si, path, 300.0)
    }

    /// For an agent: a PNG of a long strategy gets a lower resolution so it stays within the agent pixel limit.
    pub fn save_strategy_for_agent(&mut self, si: usize, path: &std::path::Path) -> Result<String, String> {
        let fig = self.strategy_figure(si, 4, 200.0)?;
        let dpi = super::assistant_export::max_dpi(fig.width, fig.height).min(300.0).floor().max(10.0);
        let mut out = self.save_strategy_at(si, path, dpi)?;
        if dpi < 300.0 && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
            out.push_str(&format!(" (at {dpi:.0} dpi, to stay under {} megapixels)", super::assistant_export::MAX_AGENT_PIXELS / 1e6));
        }
        Ok(out)
    }

    fn save_strategy_at(&mut self, si: usize, path: &std::path::Path, dpi: f32) -> Result<String, String> {
        let fig = self.strategy_figure(si, 4, 200.0)?;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let bytes = match ext.as_str() {
            "svg" => crate::figure::to_svg(&fig).into_bytes(),
            "png" => crate::raster::to_png(&crate::raster::rasterize(&fig, dpi, false)?, dpi)?,
            _ => crate::figure::to_pdf(&[fig], "StreamFLOW gating strategy"),
        };
        std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(format!("Saved the gating strategy to {}", path.display()))
    }
}
