//! `suggest_transform` (differentiator #10): the display transform and its parameters for each channel, chosen from
//! the data (`sf_core::suggest`: Logicle width from the negative tail as in Parks 2006, log for strictly positive
//! log-amplified data, arcsinh(x/5) for mass cytometry, linear for scatter, time and map coordinates), and the same
//! on a graph's right-click menu (Axes > Suggest scales from the data). Applying changes only how plots are shown:
//! gates keep the scale they were drawn on.

use super::assistant_tools::{path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;
use sf_core::scale::ScaleSpec;
use sf_core::suggest::{suggest, ChannelRole, Suggestion};

type R<T> = Result<T, String>;

/// Whether a sample comes from a mass cytometer ($CYT names a CyTOF / Helios / XT).
fn is_mass_cytometry(keywords: &std::collections::HashMap<String, String>) -> bool {
    keywords.iter().any(|(k, v)| k.eq_ignore_ascii_case("$CYT") && ["cytof", "helios", "fluidigm", "standard biotools", "xt"].iter().any(|n| v.to_ascii_lowercase().contains(n)))
}

/// How a channel is treated when choosing its transform.
pub(crate) fn channel_role(channel: &str, mass: bool) -> ChannelRole {
    let u = channel.to_ascii_uppercase();
    if u.starts_with(crate::sample::MAP_PREFIX.to_ascii_uppercase().as_str()) || super::assistant_beadqc::is_scatter_or_time(channel) || u.contains("WIDTH") || u.ends_with("-W") {
        ChannelRole::Linear
    } else if crate::session::is_mass_channel(channel) {
        ChannelRole::MassCytometry
    } else if matches!(u.as_str(), "EVENT_LENGTH" | "CENTER" | "OFFSET") {
        ChannelRole::Linear
    } else if mass {
        ChannelRole::MassCytometry
    } else {
        ChannelRole::Fluorescence
    }
}

/// A scale in a few words for a reply.
pub(crate) fn scale_words(s: &ScaleSpec) -> String {
    let f = |v: f64| crate::ui::assistant_tools::fmt_val(v);
    match s {
        ScaleSpec::Identity | ScaleSpec::Linear { .. } => "linear".into(),
        ScaleSpec::Arcsinh { cofactor } => format!("arcsinh (cofactor {})", f(*cofactor)),
        ScaleSpec::Log { offset, decades } => format!("log ({} decades from {})", f(*decades), f(*offset)),
        ScaleSpec::Biex { neg, width, pos, max } => format!("biex (width {}, {} decades, extra negative {}, top {})", f(*width), f(*pos), f(*neg), f(*max)),
        ScaleSpec::Logicle { t, w, m, a } => format!("logicle (T {}, W {}, M {}, A {})", f(*t), f(*w), f(*m), f(*a)),
        ScaleSpec::Hyperlog { t, w, m, a } => format!("hyperlog (T {}, W {}, M {}, A {})", f(*t), f(*w), f(*m), f(*a)),
    }
}

impl App {
    pub(super) fn run_transform_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "suggest_transform" => self.t_suggest_transform(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// The suggestion for one channel of a population.
    pub(crate) fn suggest_for(&mut self, si: usize, node: sf_gating::NodeId, chan: &str) -> R<Suggestion> {
        let s = self.session.sample(si);
        let range = s.channels.iter().position(|c| c == chan).map_or(262_144.0, |i| s.ranges[i]);
        let mass = is_mass_cytometry(&s.keywords);
        let values: Vec<f32> = self.session.population_values(si, node, chan)?.into_iter().map(|v| v as f32).collect();
        Ok(suggest(&values, range, channel_role(chan, mass)))
    }

    fn t_suggest_transform(&mut self, input: &Json) -> R<String> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let chans: Vec<String> = match input.get("channels").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().filter_map(Json::as_str).map(|c| self.channel_arg(si, c)).collect::<R<_>>()?,
            _ => self.session.sample(si).channels.clone(),
        };
        let apply = input.get("apply").and_then(Json::as_bool).unwrap_or(false);
        let mut out = format!("Suggested display transforms for {} on sample {si} (from {} events):\n", path_text(&path), crate::ui::assistant_tools::fmt_count(self.session.count(si, node)));
        let mut changed = 0;
        for c in &chans {
            let sg = self.suggest_for(si, node, c)?;
            let label = self.session.channel_label(c);
            out.push_str(&format!("  {label}: {} — {}", scale_words(&sg.spec), sg.reason));
            if let Some(h) = &sg.hyperlog {
                out.push_str(&format!("; as Hyperlog: {}", scale_words(h)));
            }
            out.push('\n');
            if apply {
                for w in self.session.windows.iter_mut().filter(|w| w.sample == si) {
                    if &w.x_chan == c && w.x_scale != sg.spec {
                        w.x_scale = sg.spec.clone();
                        changed += 1;
                    }
                    if &w.y_chan == c && w.y_scale != sg.spec {
                        w.y_scale = sg.spec.clone();
                        changed += 1;
                    }
                }
            }
        }
        if apply {
            out.push_str(&format!("Applied to {changed} axis/axes of the open graphs of sample {si}. Only the display changes; gates keep the scale they were drawn on, and agent coordinates stay data values."));
            self.status = format!("AI agent set suggested scales on {changed} axis/axes of sample {si}.");
        } else {
            out.push_str("Nothing was changed (pass apply true to show the open graphs on these scales).");
        }
        Ok(out.trim_end().to_string())
    }

    /// Graph menu: both axes of a graph on the scales the data suggest. Returns the status line.
    pub(crate) fn suggest_axes(&mut self, id: u64) -> String {
        let Some(w) = self.session.window(id).cloned() else { return String::new() };
        let hist = w.kind == crate::density::PlotKind::Histogram;
        let mut parts = Vec::new();
        for (x_axis, chan) in [(true, w.x_chan.clone()), (false, w.y_chan.clone())] {
            if !x_axis && hist {
                continue;
            }
            match self.suggest_for(w.sample, w.node, &chan) {
                Ok(sg) => {
                    parts.push(format!("{}: {}", self.session.channel_label(&chan), scale_words(&sg.spec)));
                    if let Some(win) = self.session.window_mut(id) {
                        if x_axis {
                            win.x_scale = sg.spec;
                        } else {
                            win.y_scale = sg.spec;
                        }
                    }
                }
                Err(e) => parts.push(format!("{chan}: {e}")),
            }
        }
        self.refit_window(id);
        format!("Scales from the data — {}. Gates keep the scale they were drawn on.", parts.join("; "))
    }
}
