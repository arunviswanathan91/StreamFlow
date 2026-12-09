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

use super::App;
use crate::assist::modes::Mode;
use crate::assist::ToolOutput;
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
}

/// The user's switch as saved in the agent settings (off unless switched on).
pub fn saved_ask_first() -> bool {
    !cfg!(test) && crate::assist::settings().get("ask_first").and_then(Json::as_bool).unwrap_or(false)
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
}

fn short_args(input: &Json) -> String {
    let t = input.write();
    if t.chars().count() > 160 {
        format!("{}…", t.chars().take(160).collect::<String>())
    } else {
        t
    }
}
