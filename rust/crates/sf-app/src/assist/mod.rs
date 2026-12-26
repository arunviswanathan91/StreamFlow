//! StreamFLOW for AI agents. The app does not talk to any AI itself; it offers its commands so that an agent (Claude
//! Desktop, Claude Code, or any other client of the Model Context Protocol) can use it, like a person using the menus.
//!
//! One command registry ([`tools`], run by `ui::assistant_tools` against the real `App`), reached three ways:
//!
//! * **MCP, bridged to the open window**: `streamflow mcp` is started by the AI client and forwards each call to the
//!   running app over a loopback socket guarded by a random token ([`bridge`]). The user watches the agent work and
//!   can undo anything it does.
//! * **MCP, headless**: `streamflow mcp --headless [files]` runs the same commands on an app with no window.
//! * **Command line**: `streamflow run files.fcs --cmd create_gate --params '{...}' --out workspace.sfw` (`crate::cli`).
//!
//! The agent never computes a number itself: every count and statistic it reports comes from a command.

pub mod bridge;
pub mod clients;
pub mod crypto;
pub mod folders;
pub mod mcp;
pub mod modes;
pub mod replay;
pub mod tools;

use sf_core::json::Json;
use std::sync::{mpsc, Arc, Mutex};

/// What a command hands back: text, and optionally a PNG the agent can look at.
#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub text: String,
    pub png: Option<Vec<u8>>,
    pub is_error: bool,
    /// The same answer as numbers a program can read (a JSON object): MCP's `structuredContent` (protocol
    /// 2025-06-18). Only commands whose answer is a table or a list fill it; the text stays the full answer.
    pub data: Option<Json>,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> ToolOutput {
        ToolOutput { text: text.into(), png: None, is_error: false, data: None }
    }
    pub fn err(text: impl Into<String>) -> ToolOutput {
        ToolOutput { text: text.into(), png: None, is_error: true, data: None }
    }
    pub fn with_data(mut self, data: Json) -> ToolOutput {
        self.data = Some(data);
        self
    }
}

/// The internal request an agent's MCP server sends to learn what became of a proposal (or to withdraw it). Not a
/// command: agents cannot call it (the MCP server refuses names that are not commands), and it cannot accept anything.
pub const PROPOSAL_REQUEST: &str = "__proposal";

/// One command waiting for the UI thread.
pub struct Request {
    pub tool: String,
    pub input: Json,
    pub reply: mpsc::Sender<ToolOutput>,
    /// The session mode the agent's MCP server enforces, when it said. The window shows it, and holds the changes of
    /// a [`modes::Mode::Propose`] session for the user to accept or reject.
    pub mode: Option<modes::Mode>,
    /// The agent's MCP client as it named itself (`clientInfo`, e.g. "claude-code 2.1.3"), when it said.
    pub client: Option<String>,
}

/// The sending side, held by the bridge's connection threads. A call blocks its thread until the UI thread has run
/// the command.
#[derive(Clone)]
pub struct Hub {
    tx: mpsc::Sender<Request>,
    wake: Arc<Mutex<Option<eframe::egui::Context>>>,
}

impl Hub {
    pub fn call(&self, tool: &str, input: Json) -> ToolOutput {
        self.call_in(tool, input, None)
    }

    /// [`Hub::call`] from an agent whose MCP server runs in session mode `mode`.
    pub fn call_in(&self, tool: &str, input: Json, mode: Option<modes::Mode>) -> ToolOutput {
        self.call_from(tool, input, mode, None)
    }

    /// [`Hub::call_in`] naming the agent's MCP client.
    pub fn call_from(&self, tool: &str, input: Json, mode: Option<modes::Mode>, client: Option<String>) -> ToolOutput {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Request { tool: tool.to_string(), input, reply: tx, mode, client }).is_err() {
            return ToolOutput::err("StreamFLOW is closing");
        }
        if let Some(ctx) = self.wake.lock().ok().and_then(|g| g.clone()) {
            ctx.request_repaint();
        }
        rx.recv().unwrap_or_else(|_| ToolOutput::err("StreamFLOW closed before the command finished"))
    }
}

/// The receiving side, owned by the app.
pub struct Inbox {
    rx: mpsc::Receiver<Request>,
    wake: Arc<Mutex<Option<eframe::egui::Context>>>,
}

impl Inbox {
    /// Remember the UI context so connection threads can wake an idle window.
    pub fn set_context(&self, ctx: &eframe::egui::Context) {
        if let Ok(mut g) = self.wake.lock() {
            if g.is_none() {
                *g = Some(ctx.clone());
            }
        }
    }
    pub fn try_next(&self) -> Option<Request> {
        self.rx.try_recv().ok()
    }
}

pub fn channel() -> (Hub, Inbox) {
    let (tx, rx) = mpsc::channel();
    let wake = Arc::new(Mutex::new(None));
    (Hub { tx, wake: wake.clone() }, Inbox { rx, wake })
}

/// Standard base64 (RFC 4648, with padding), for PNGs in MCP messages.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Where the link file and the setting live: `%APPDATA%/StreamFLOW`, `~/Library/Application Support/StreamFLOW` on a
/// Mac, `~/.config/streamflow` on Linux. Never a workspace.
pub fn user_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("STREAMFLOW_USER_DIR") {
        return Some(d.into());
    }
    if let Some(a) = std::env::var_os("APPDATA") {
        return Some(std::path::PathBuf::from(a).join("StreamFLOW"));
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    Some(if cfg!(target_os = "macos") { home.join("Library").join("Application Support").join("StreamFLOW") } else { home.join(".config").join("streamflow") })
}

/// The agent settings (`agents.json` in [`user_dir`]); `{}` when there are none yet.
pub(crate) fn settings() -> Json {
    user_dir().and_then(|d| std::fs::read_to_string(d.join("agents.json")).ok()).and_then(|t| Json::parse(&t).ok()).unwrap_or_else(Json::obj)
}

fn set_setting(key: &str, v: Json) -> Result<(), String> {
    let dir = user_dir().ok_or("no user folder (APPDATA) to keep the setting in")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // whole or not at all: a half-written file would read as no settings
    bridge::write_atomic(&dir.join("agents.json"), &settings().with(key, v).write()).map_err(|e| e.to_string())
}

/// Whether AI clients may drive the open window (on unless switched off).
pub fn link_enabled() -> bool {
    settings().get("link").and_then(Json::as_bool).unwrap_or(true)
}

pub fn set_link_enabled(on: bool) -> Result<(), String> {
    set_setting("link", Json::Bool(on))
}

/// What `streamflow mcp` does when an agent sends a command and no StreamFLOW window is open.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WhenClosed {
    /// Start the app (the default) and drive its window.
    Launch,
    /// Work on a copy of the data with no window, for the rest of that agent session.
    Headless,
    /// Answer that StreamFLOW is not open.
    Refuse,
}

impl WhenClosed {
    pub const ALL: [WhenClosed; 3] = [WhenClosed::Launch, WhenClosed::Headless, WhenClosed::Refuse];
    pub fn key(self) -> &'static str {
        match self {
            WhenClosed::Launch => "launch",
            WhenClosed::Headless => "headless",
            WhenClosed::Refuse => "refuse",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            WhenClosed::Launch => "Open StreamFLOW",
            WhenClosed::Headless => "Work without a window",
            WhenClosed::Refuse => "Do nothing (say it is closed)",
        }
    }
    pub fn parse(s: &str) -> Option<WhenClosed> {
        WhenClosed::ALL.into_iter().find(|w| w.key() == s.trim())
    }
}

pub fn when_closed() -> WhenClosed {
    settings().get("when_closed").and_then(Json::as_str).and_then(WhenClosed::parse).unwrap_or(WhenClosed::Launch)
}

pub fn set_when_closed(w: WhenClosed) -> Result<(), String> {
    set_setting("when_closed", Json::Str(w.key().into()))
}

/// The user's "Agent changes: Ask me first" switch (held as proposals in the window). Only the window sets it.
pub fn set_ask_first(on: bool) -> Result<(), String> {
    set_setting("ask_first", Json::Bool(on))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_examples() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o);
        }
        assert_eq!(base64(&[0xff, 0xfe, 0x00]), "//4A");
    }

    #[test]
    fn a_call_waits_for_the_ui_thread_and_gets_its_answer() {
        let (hub, inbox) = channel();
        let h = std::thread::spawn(move || hub.call("echo", Json::Str("hi".into())));
        let req = loop {
            if let Some(r) = inbox.try_next() {
                break r;
            }
            std::thread::yield_now();
        };
        assert_eq!(req.tool, "echo");
        req.reply.send(ToolOutput::ok("done")).unwrap();
        assert_eq!(h.join().unwrap().text, "done");
    }
}

/// Where agents may read and write (see [`folders`]).
pub fn agent_folders() -> folders::Folders {
    folders::Folders::from_settings(&settings())
}

pub fn set_agent_folders(f: &folders::Folders) -> Result<(), String> {
    let dir = user_dir().ok_or("no user folder (APPDATA) to keep the setting in")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    bridge::write_atomic(&dir.join("agents.json"), &f.to_settings(settings()).write()).map_err(|e| e.to_string())
}
