//! "Ask before each change" (plan E9): an agent's changes wait as proposals for the user to accept or reject.
//!
//! A change is held when the agent's MCP session runs in `--mode=propose`, or when the user has switched "Agent
//! changes" to "Ask me first" in the window (the switch is the user's: an agent cannot turn it off). Only commands that
//! change the analysis or remove work are held ([`crate::assist::modes::held`]); looking, computing maps and writing
//! reports go ahead.
//!
//! A held command is answered at once with the proposal's number, and the agent's MCP server then asks the window for
//! its state (the internal `__proposal` request, which can only read a proposal or withdraw it) until the user
//! decides, so the agent's call returns with the command's own answer when accepted, or with the user's reason when
//! rejected. Nothing is run before the user accepts; an accepted change is one undo step like any other, and both
//! decisions go in the Analysis Log with the agent's name.

use super::{theme, App};
use crate::assist::modes::Mode;
use crate::assist::ToolOutput;
use eframe::egui::{self, RichText};
use sf_core::json::Json;

/// What became of a proposal.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Pending,
    /// Accepted and run: the command's own answer.
    Accepted(ToolOutputSnapshot),
    /// Rejected, with the user's reason (may be empty).
    Rejected(String),
    /// Taken back by the agent (its call was cancelled or timed out) before the user decided.
    Withdrawn,
}

/// A command's answer kept for the agent's next status request.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutputSnapshot {
    pub text: String,
    pub png: Option<Vec<u8>>,
    pub is_error: bool,
    pub data: Option<Json>,
}

impl From<&ToolOutput> for ToolOutputSnapshot {
    fn from(o: &ToolOutput) -> Self {
        ToolOutputSnapshot { text: o.text.clone(), png: o.png.clone(), is_error: o.is_error, data: o.data.clone() }
    }
}

/// One change an agent asks for.
#[derive(Debug, Clone)]
pub struct Proposal {
    pub id: usize,
    pub tool: String,
    pub input: Json,
    /// The agent's MCP client, as it named itself.
    pub client: Option<String>,
    pub mode: Option<Mode>,
    /// Local time it arrived, "HH:MM:SS".
    pub time: String,
    pub decision: Decision,
    /// The reason the user is typing before rejecting.
    pub reason: String,
}

#[derive(Default)]
pub struct State {
    pub list: Vec<Proposal>,
    next: usize,
    /// The user's switch: hold every agent change for review, whatever mode the agent's session runs in.
    pub ask_first: Option<bool>,
    /// The user moved the proposals into the Activity panel ("Review in the Activity panel"): no floating window.
    pub docked: bool,
    /// The floating window was closed with its x: it stays closed until a newer proposal than this one arrives.
    pub closed_at: Option<usize>,
}

/// The user's switch as saved in the agent settings (off unless switched on).
pub fn saved_ask_first() -> bool {
    !cfg!(test) && crate::assist::settings().get("ask_first").and_then(Json::as_bool).unwrap_or(false)
}

/// A proposal's arguments as short lines a person reads: `name: "CD3+"`, `x_min: 2000`.
pub fn argument_lines(input: &Json) -> Vec<String> {
    match input {
        Json::Obj(m) => m
            .iter()
            .map(|(k, v)| {
                let t = v.write();
                let t = if t.chars().count() > 90 { format!("{}…", t.chars().take(90).collect::<String>()) } else { t };
                format!("{k}: {t}")
            })
            .collect(),
        Json::Null => vec![],
        other => vec![other.write()],
    }
}

impl App {
    /// Whether the user's "Ask me first" switch is on.
    pub fn ask_first(&mut self) -> bool {
        *self.proposals.ask_first.get_or_insert_with(saved_ask_first)
    }

    pub fn set_ask_first(&mut self, on: bool) {
        self.proposals.ask_first = Some(on);
        if !cfg!(test) {
            let _ = crate::assist::set_ask_first(on);
        }
        self.status = if on { "Agent changes now wait for you to accept or reject them.".into() } else { "Agent changes are applied at once again (each one can be undone).".into() };
    }

    /// Hold `tool` as a proposal when the session or the user asks for that; the answer to send at once, if held.
    pub(crate) fn maybe_hold(&mut self, tool: &str, input: &Json, mode: Option<Mode>, client: Option<String>) -> Option<ToolOutput> {
        if !crate::assist::modes::held(tool) || !(mode == Some(Mode::Propose) || self.ask_first()) {
            return None;
        }
        self.proposals.next += 1;
        let id = self.proposals.next;
        self.proposals.list.push(Proposal { id, tool: tool.to_string(), input: input.clone(), client: client.clone(), mode, time: super::agent_dock::clock(), decision: Decision::Pending, reason: String::new() });
        self.status = format!("An AI agent asks to {} (proposal {id}): accept or reject it.", crate::assist::modes::title(tool).to_lowercase());
        Some(
            ToolOutput::ok(format!(
                "Held for the user: proposal {id} ({tool}) waits in the StreamFLOW window for the user to accept or reject it. Nothing has changed yet."
            ))
            .with_data(Json::obj().with("proposal", Json::num(id as f64)).with("state", Json::Str("pending".into()))),
        )
    }

    /// The internal `__proposal` request of an agent's MCP server: a proposal's state, or `withdraw: true` to take it
    /// back while it is still pending. It can never accept anything.
    pub(crate) fn proposal_request(&mut self, input: &Json) -> ToolOutput {
        let Some(id) = input.get("proposal").and_then(Json::as_f64).map(|v| v as usize) else { return ToolOutput::err("__proposal needs 'proposal'") };
        let withdraw = input.get("withdraw").and_then(Json::as_bool).unwrap_or(false);
        let Some(i) = self.proposals.list.iter().position(|p| p.id == id) else {
            return ToolOutput::err(format!("there is no proposal {id} in this window")).with_data(Json::obj().with("proposal", Json::num(id as f64)).with("state", Json::Str("unknown".into())));
        };
        if withdraw && self.proposals.list[i].decision == Decision::Pending {
            self.proposals.list[i].decision = Decision::Withdrawn;
            let p = &self.proposals.list[i];
            let line = format!("Agent withdrew proposal {id} ({}) before it was decided", p.tool);
            self.journal.push((super::agent_dock::clock(), line));
        }
        let p = &self.proposals.list[i];
        let state = |s: &str| Json::obj().with("proposal", Json::num(id as f64)).with("state", Json::Str(s.into()));
        match &p.decision {
            Decision::Pending => ToolOutput::ok(format!("proposal {id} is waiting for the user")).with_data(state("pending")),
            Decision::Accepted(o) => {
                let mut data = state("accepted");
                if let Some(d) = &o.data {
                    data = data.with("result", d.clone());
                }
                ToolOutput { text: format!("The user accepted proposal {id} ({}); it ran:\n{}", p.tool, o.text), png: o.png.clone(), is_error: o.is_error, data: Some(data) }
            }
            Decision::Rejected(why) => ToolOutput::err(format!(
                "The user rejected proposal {id} ({}){}. Nothing was changed. Ask the user in your chat what they want instead.",
                p.tool,
                if why.trim().is_empty() { String::new() } else { format!(", saying: \"{}\"", why.trim()) }
            ))
            .with_data(state("rejected").with("reason", Json::Str(why.clone()))),
            Decision::Withdrawn => ToolOutput::err(format!("proposal {id} was withdrawn; nothing was changed")).with_data(state("withdrawn")),
        }
    }

    /// The user accepts (runs the command now, one undo step like any agent change) or rejects a pending proposal.
    pub fn decide_proposal(&mut self, id: usize, accept: bool) -> bool {
        let Some(i) = self.proposals.list.iter().position(|p| p.id == id && p.decision == Decision::Pending) else { return false };
        let p = self.proposals.list[i].clone();
        let who = p.client.clone().map_or("an AI agent".to_string(), |c| format!("the AI agent ({c})"));
        if accept {
            self.journal.push((super::agent_dock::clock(), format!("User accepted proposal {id} from {who}: {}", p.tool)));
            let saved_client = std::mem::replace(&mut self.ai.client, p.client.clone());
            let seq = self.session.undo_seq();
            let step = Some(self.agent.next_step());
            let out = crate::jobs::with_origin(step, || self.run_tool(&p.tool, &p.input));
            self.log_agent(&p.tool, &p.input.write(), &out, seq);
            self.ai.client = saved_client;
            self.proposals.list[i].decision = Decision::Accepted((&out).into());
            self.status = format!("Proposal {id} accepted: {}", out.text.lines().next().unwrap_or(""));
        } else {
            let why = p.reason.trim().to_string();
            self.journal.push((super::agent_dock::clock(), format!("User rejected proposal {id} from {who}: {} {}{}", p.tool, short_args(&p.input), if why.is_empty() { String::new() } else { format!(" (\"{why}\")") })));
            let seq = self.session.undo_seq();
            self.log_agent(&p.tool, &p.input.write(), &ToolOutput::err(format!("rejected by the user{}", if why.is_empty() { String::new() } else { format!(": {why}") })), seq);
            self.proposals.list[i].decision = Decision::Rejected(why);
            self.status = format!("Proposal {id} rejected; nothing was changed.");
        }
        // decided proposals are kept a while for the agent's server to collect, then dropped
        let decided = self.proposals.list.iter().filter(|p| p.decision != Decision::Pending).count();
        if decided > 50 {
            if let Some(k) = self.proposals.list.iter().position(|p| p.decision != Decision::Pending) {
                self.proposals.list.remove(k);
            }
        }
        true
    }

    pub fn pending_proposals(&self) -> usize {
        self.proposals.list.iter().filter(|p| p.decision == Decision::Pending).count()
    }

    /// The window that asks the user, over every screen, while any proposal waits.
    pub(crate) fn proposals_window(&mut self, ctx: &egui::Context) {
        let Some(newest) = self.proposals.list.iter().filter(|p| p.decision == Decision::Pending).map(|p| p.id).max() else {
            return;
        };
        if self.proposals.docked || self.proposals.closed_at.is_some_and(|c| c >= newest) {
            return;
        }
        let mut open = true;
        let screen = ctx.screen_rect();
        // movable: it starts at the top right of the plot area, and the user drags it wherever it covers nothing
        egui::Window::new(RichText::new("An AI agent asks to make a change").strong())
            .id(egui::Id::new("agent_proposals"))
            .default_pos([screen.right() - 396.0, screen.top() + 64.0])
            .movable(true)
            .constrain(true)
            .collapsible(false)
            .resizable(false)
            .default_width(380.0)
            .open(&mut open)
            .show(ctx, |ui| self.proposal_cards(ui, true));
        if !open {
            self.proposals.closed_at = Some(newest);
            self.status = "The agent's change still waits: it is in the Activity panel (the badge shows how many).".into();
        }
    }

    /// The waiting proposals with Accept, Reject and a reason, in the floating window (`floating`) or at the top of
    /// the Activity panel.
    pub(crate) fn proposal_cards(&mut self, ui: &mut egui::Ui, floating: bool) {
        let mut decide: Option<(usize, bool)> = None;
        let mut switch_off = false;
        let mut dock = None;
        let ask = self.proposals.ask_first == Some(true);
        let links = |ui: &mut egui::Ui, dock: &mut Option<bool>, switch_off: &mut bool, ask: bool| {
            ui.horizontal_wrapped(|ui| {
                if floating {
                    if ui.link("Review in the Activity panel").on_hover_text("Close this window and show the waiting changes in the Activity panel").clicked() {
                        *dock = Some(true);
                    }
                } else if ui.link("Show as a window").on_hover_text("Show waiting changes in a window you can move").clicked() {
                    *dock = Some(false);
                }
                if ask && ui.small_button("Stop asking: apply agent changes at once").clicked() {
                    *switch_off = true;
                }
            });
        };
        if !floating {
            links(ui, &mut dock, &mut switch_off, ask);
        }
        ui.label(RichText::new("Nothing has changed yet. Accept runs the change (one undo step); Reject tells the agent no, with your reason if you give one.").size(11.0).color(theme::muted()));
        ui.add_space(4.0);
        egui::ScrollArea::vertical().id_salt(("proposal_cards", floating)).max_height(360.0).show(ui, |ui| {
            for p in self.proposals.list.iter_mut().filter(|p| p.decision == Decision::Pending) {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("{} · {}", p.id, crate::assist::modes::title(&p.tool))).strong());
                    theme::pill(ui, if crate::assist::modes::kind(&p.tool) == crate::assist::modes::Kind::Destructive { theme::Pill::Warn } else { theme::Pill::Neutral }, super::agent_dock::kind_label(crate::assist::modes::kind(&p.tool)));
                    ui.label(RichText::new(format!("{} · {}", p.client.as_deref().unwrap_or("AI agent"), p.time)).size(11.0).color(theme::muted()));
                });
                ui.horizontal(|ui| {
                    if ui.button("Accept").on_hover_text("Run this change now").clicked() {
                        decide = Some((p.id, true));
                    }
                    if ui.button("Reject").on_hover_text("Tell the agent no; nothing changes").clicked() {
                        decide = Some((p.id, false));
                    }
                    ui.add(egui::TextEdit::singleline(&mut p.reason).hint_text("reason (optional)").desired_width(170.0));
                });
                for l in argument_lines(&p.input) {
                    ui.add(egui::Label::new(RichText::new(l).monospace().size(11.0)).wrap());
                }
            }
        });
        if floating {
            ui.separator();
            links(ui, &mut dock, &mut switch_off, ask);
        }
        if let Some((id, accept)) = decide {
            self.decide_proposal(id, accept);
        }
        if switch_off {
            self.set_ask_first(false);
        }
        match dock {
            Some(true) => {
                self.proposals.docked = true;
                self.open_activity(None);
            }
            Some(false) => {
                self.proposals.docked = false;
                self.proposals.closed_at = None;
            }
            None => {}
        }
    }

    /// The "Agent changes" switch (Activity tab, F2 panel).
    pub(crate) fn ask_first_switch(&mut self, ui: &mut egui::Ui) {
        let on = self.ask_first();
        let label = if on { "Ask me first" } else { "Apply at once" };
        let mut pick = None;
        ui.label(RichText::new("Agent changes").size(11.5));
        theme::combo("ask_first").selected_text(label).width(120.0).show_ui(ui, |ui| {
            if ui.selectable_label(!on, "Apply at once").on_hover_text("An agent's gates and edits happen at once; you can undo each one").clicked() {
                pick = Some(false);
            }
            if ui.selectable_label(on, "Ask me first").on_hover_text("Every change an agent asks for waits for you to accept or reject it").clicked() {
                pick = Some(true);
            }
        });
        if let Some(p) = pick.filter(|&p| p != on) {
            self.set_ask_first(p);
        }
    }
}

fn short_args(input: &Json) -> String {
    let t = input.write();
    if t.chars().count() > 160 {
        format!("{}…", t.chars().take(160).collect::<String>())
    } else {
        t
    }
}
