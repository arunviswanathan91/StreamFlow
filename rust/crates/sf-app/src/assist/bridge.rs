//! The localhost link between `streamflow --mcp` (started by Claude Desktop / Claude Code) and the open app.
//!
//! The app listens on 127.0.0.1 only, on a port the system picks, and writes `{port, token, pid}` to
//! `assistant-bridge.json` in the user folder. One connection carries one command, signed in both ways with HMAC-SHA-256
//! over fresh nonces (`super::crypto`): the app proves it holds the token first, then the request carries the agent's
//! proof, which also covers the command and its input (so a request cannot be swapped for another). The token never
//! crosses the link, so only a process that can read the user's own folder can drive the app, and an agent never sends
//! anything to a program that merely took the port of a closed StreamFLOW. Each answer is one line
//! `{text, is_error, png?}` (png in base64).
//!
//! Limits, so a local program without the key cannot tie the app up: at most [`MAX_CONNECTIONS`] connections at once
//! (more are told so and closed), a request line of at most 1 MiB, and [`SIGN_IN_TIMEOUT`] to say hello and send the
//! signed request.

use super::crypto::{hex, proof, request_proof, same};
use super::{base64, user_dir, Hub, ToolOutput};
use sf_core::json::Json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const FILE: &str = "assistant-bridge.json";
/// No request line is longer than this (tool inputs are small); a longer one is refused, not buffered.
const MAX_LINE: u64 = 1 << 20;
/// The client takes answers up to this long (an answer may carry a picture).
const MAX_REPLY: u64 = 64 << 20;
/// A picture larger than this (in base64) is left out of an answer, with a note, so answers stay far below `MAX_REPLY`.
pub const MAX_PNG_B64: usize = 8 << 20;
/// Connections served at once; more are refused.
pub const MAX_CONNECTIONS: usize = 8;
/// Time a connection has to say hello and send its signed request.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(30);

/// 128 bits from the operating system's random number generator, as 32 hex digits.
fn random_hex() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| format!("the operating system gave no random numbers: {e}"))?;
    Ok(hex(&b))
}

/// A 128-bit token (or nonce) from the operating system's random number generator.
pub fn new_token() -> String {
    random_hex().expect("the operating system's random number generator failed")
}

/// Write the file whole or not at all: a temporary file beside it, renamed over it.
pub(crate) fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    write_by_rename(path, text, false)
}

/// [`write_atomic`] for a file that holds a key: only this user may read it (Mac and Linux; on Windows the user folder
/// already sees to that).
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    write_by_rename(path, text, true)
}

fn write_by_rename(path: &std::path::Path, text: &str, private: bool) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    std::io::Write::write_all(&mut o.open(&tmp)?, text.as_bytes()).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Whether a published link (the text of a link file) points at a program that still listens.
fn still_listening(published: &str) -> bool {
    let Some(port) = Json::parse(published).ok().and_then(|d| d.get("port").and_then(Json::as_f64)).filter(|p| (1.0..=65535.0).contains(p)) else { return false };
    TcpStream::connect_timeout(&([127, 0, 0, 1], port as u16).into(), Duration::from_millis(200)).is_ok()
}

pub struct Server {
    pub port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    dir: Option<std::path::PathBuf>,
    /// What another open StreamFLOW had published before this one replaced it; put back on stop (if that one still
    /// listens), so closing a second window does not cut the first one off from its agents.
    previous: Option<String>,
}

/// One connection slot; given back when the connection ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Server {
    /// Listen on 127.0.0.1 and publish the port and token in the user folder.
    pub fn start(hub: Hub) -> Result<Server, String> {
        Server::start_in(hub, user_dir())
    }

    pub fn start_in(hub: Hub, dir: Option<std::path::PathBuf>) -> Result<Server, String> {
        let token = random_hex()?;
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("cannot open the assistant link: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let previous = dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(FILE)).ok());
        if let Some(dir) = &dir {
            let _ = std::fs::create_dir_all(dir);
            let doc = Json::obj().with("port", Json::num(port as f64)).with("token", Json::Str(token.clone())).with("pid", Json::num(std::process::id() as f64));
            write_private(&dir.join(FILE), &doc.write()).map_err(|e| format!("cannot write {}: {e}", dir.join(FILE).display()))?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (st, tok) = (stop.clone(), token.clone());
        let active = Arc::new(AtomicUsize::new(0));
        std::thread::Builder::new()
            .name("assistant-link".into())
            .spawn(move || loop {
                let conn = match listener.accept() {
                    Ok((c, _)) => c,
                    Err(_) if st.load(Ordering::Relaxed) => break,
                    Err(_) => {
                        // e.g. out of handles: wait a moment instead of spinning
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                };
                if st.load(Ordering::Relaxed) {
                    break;
                }
                if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    active.fetch_sub(1, Ordering::SeqCst);
                    let mut c = conn;
                    let _ = c.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = writeln!(c, "{}", answer(&ToolOutput::err(format!("refused: StreamFLOW is already serving {MAX_CONNECTIONS} connections; try again in a moment"))));
                    // let the refusal arrive: closing with the hello unread would reset the connection (briefly
                    // read what came, never long, so the accept loop is not held up)
                    let _ = c.shutdown(std::net::Shutdown::Write);
                    let _ = c.set_read_timeout(Some(Duration::from_millis(100)));
                    let _ = Read::read(&mut c, &mut [0u8; 4096]);
                    continue;
                }
                let slot = Slot(active.clone());
                let (hub, tok) = (hub.clone(), tok.clone());
                // if the thread cannot start, the closure (and its slot) is dropped and the slot given back
                let _ = std::thread::Builder::new().name("assistant-conn".into()).spawn(move || {
                    let _slot = slot;
                    serve(conn, &hub, &tok);
                });
            })
            .map_err(|e| e.to_string())?;
        Ok(Server { port, token, stop, dir, previous })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Stop listening and withdraw the published file (only if it is still ours). The link of another StreamFLOW that
    /// was published before ours is put back only if that one still listens; otherwise the file is removed.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_millis(200)); // wake accept()
        if let Some(p) = self.dir.as_ref().map(|d| d.join(FILE)) {
            let doc = std::fs::read_to_string(&p).ok().and_then(|t| Json::parse(&t).ok());
            let field = |k: &str| doc.as_ref().and_then(|d| d.get(k).and_then(Json::as_f64));
            let mine = field("pid") == Some(std::process::id() as f64) && field("port") == Some(self.port as f64);
            if mine {
                match &self.previous {
                    Some(prev) if still_listening(prev) => {
                        let _ = write_private(&p, prev);
                    }
                    _ => {
                        let _ = std::fs::remove_file(p);
                    }
                }
            }
        }
    }
}

fn answer(out: &ToolOutput) -> String {
    let mut text = out.text.clone();
    let mut png = None;
    if let Some(p) = &out.png {
        let b = base64(p);
        if b.len() <= MAX_PNG_B64 {
            png = Some(b);
        } else {
            text.push_str(&format!("\n(The picture, {:.1} MB, was too large to send and was left out.)", p.len() as f64 / 1e6));
        }
    }
    let mut doc = Json::obj().with("text", Json::Str(text)).with("is_error", Json::Bool(out.is_error));
    if let Some(b) = png {
        doc = doc.with("png", Json::Str(b));
    }
    if let Some(d) = &out.data {
        doc = doc.with("data", d.clone());
    }
    doc.write()
}

/// One line, at most `max` bytes long.
fn read_line(r: &mut BufReader<TcpStream>, max: u64) -> Option<String> {
    let mut line = String::new();
    match r.take(max).read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) if !line.ends_with('\n') => None,
        Ok(_) => Some(line),
    }
}

fn is_nonce(s: &str) -> bool {
    s.len() >= 32 && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// One connection = one command. The agent says hello with a fresh nonce; the app answers with its own nonce and a
/// proof that it holds the token (so an agent never talks to a program that merely took the port); the agent's
/// request carries its proof over both nonces, the command and its input. The token itself never crosses the link.
fn serve(conn: TcpStream, hub: &Hub, token: &str) {
    // the hello and the signed request must both arrive within the sign-in time; the command itself may then be long
    let _ = conn.set_read_timeout(Some(SIGN_IN_TIMEOUT));
    let Ok(mut w) = conn.try_clone() else { return };
    let mut r = BufReader::new(conn);
    let Some(hello) = read_line(&mut r, MAX_LINE) else { return };
    let Some(cn) = Json::parse(hello.trim()).ok().and_then(|h| h.get("nonce").and_then(Json::as_str).map(str::to_string)).filter(|n| is_nonce(n)) else {
        // the usual cause: the agent's MCP process is an older StreamFLOW than the window (updated while it ran)
        let _ = writeln!(w, "{}", answer(&ToolOutput::err("bad hello: the agent's connection speaks an older protocol than this StreamFLOW window. The MCP server process is probably an older streamflow.exe than the window (StreamFLOW was updated while the agent ran): restart the agent's StreamFLOW MCP server (in Claude Code: /mcp, reconnect streamflow).")));
        return;
    };
    let Ok(sn) = random_hex() else { return };
    let hello = Json::obj().with("nonce", Json::Str(sn.clone())).with("proof", Json::Str(proof(token, "app", &cn, &sn)));
    if writeln!(w, "{}", hello.write()).is_err() {
        return;
    }
    let Some(line) = read_line(&mut r, MAX_LINE) else { return };
    let out = match Json::parse(line.trim()) {
        Err(e) => ToolOutput::err(format!("bad request: {e}")),
        Ok(req) => {
            let input = req.get("input").cloned().unwrap_or_else(Json::obj);
            let given = req.get("proof").and_then(Json::as_str).unwrap_or("");
            match req.get("tool").and_then(Json::as_str) {
                // the mode is enforced in the agent's MCP process (the window shows it, and holds a propose session's
                // changes for the user); the client name goes in the Analysis Log
                Some(tool) if same(given, &request_proof(token, &sn, &cn, tool, &input.write())) => {
                    let client = req.get("client").and_then(Json::as_str).map(|c| c.chars().take(120).collect::<String>());
                    hub.call_from(tool, input, req.get("mode").and_then(Json::as_str).and_then(super::modes::Mode::parse), client)
                }
                Some(_) => ToolOutput::err("refused: the request was not signed with this StreamFLOW's key (or was changed on the way)"),
                None => ToolOutput::err("bad request: no tool"),
            }
        }
    };
    // a client that stops reading must not hold this thread for ever
    let _ = w.set_write_timeout(Some(Duration::from_secs(120)));
    let _ = writeln!(w, "{}", answer(&out));
}

/// An answer as it arrives at the client: the PNG stays base64 (MCP wants it that way).
#[derive(Debug, Clone)]
pub struct Reply {
    pub text: String,
    pub png_b64: Option<String>,
    pub is_error: bool,
    /// The answer as numbers ([`super::ToolOutput::data`]), for MCP's `structuredContent`.
    pub data: Option<Json>,
}

/// Why a command did not come back.
#[derive(Debug, Clone, PartialEq)]
pub enum LinkError {
    /// The command was never delivered (no app, link off, or not the real app): safe to start the app and send it.
    NotReached(String),
    /// The command was delivered but its answer was lost: it may have run. Never sent again automatically.
    Lost(String),
    /// Not sent: the session's window closed and another is open (MR07-4). Never a reason to start a window.
    Switched(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::NotReached(e) | LinkError::Switched(e) => write!(f, "{e}"),
            LinkError::Lost(e) => write!(f, "{e}. The command reached StreamFLOW and may have run: look (get_gating_tree, job_status, get_overview) before trying it again."),
        }
    }
}

/// The `streamflow mcp` side of the link. It holds no connection: every command reads `assistant-bridge.json` again
/// and connects afresh, so the app can be closed, reopened or moved to another port between commands.
pub struct Client {
    dir: std::path::PathBuf,
    /// The window this MCP session works in, kept from call to call by the caller (MR07-4: a second window opened
    /// mid-session used to receive the rest of the session's commands).
    pub pin: Option<Pin>,
    /// Tests: sign with this instead of the published token.
    pub token_override: Option<String>,
    /// The session mode this MCP server enforces, told to the window so its Activity tab can show it.
    pub mode: Option<super::modes::Mode>,
    /// The agent's MCP client as it named itself, for the window's Analysis Log.
    pub client_info: Option<String>,
}

const NOT_OPEN: &str = "StreamFLOW is not open (or its assistant link is switched off)";

/// One published window link.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub port: u16,
    pub token: String,
    pub pid: u32,
}

/// The window an MCP session is pinned to.
#[derive(Debug, Clone)]
pub struct Pin {
    pub link: Link,
    /// The session was told another window opened (said once).
    told_other: bool,
}

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(200)).is_ok()
}

impl Client {
    /// A client for the app that publishes `assistant-bridge.json` in `dir` (default: the user folder). Fails when no
    /// app is reachable right now.
    pub fn connect(dir: Option<std::path::PathBuf>) -> Result<Client, String> {
        let dir = dir.or_else(user_dir).ok_or("no user folder")?;
        let c = Client { dir, pin: None, token_override: None, mode: None, client_info: None };
        c.published().map_err(|e| e.to_string())?;
        Ok(c)
    }

    fn published(&self) -> Result<Link, LinkError> {
        let text = std::fs::read_to_string(self.dir.join(FILE)).map_err(|_| LinkError::NotReached(NOT_OPEN.into()))?;
        let doc = Json::parse(&text).map_err(|e| LinkError::NotReached(format!("bad {FILE}: {e}")))?;
        let port = doc.get("port").and_then(Json::as_f64).filter(|p| (1.0..=65535.0).contains(p)).ok_or(LinkError::NotReached(format!("bad {FILE}")))? as u16;
        let token = doc.get("token").and_then(Json::as_str).ok_or(LinkError::NotReached(format!("bad {FILE}")))?.to_string();
        let pid = doc.get("pid").and_then(Json::as_f64).unwrap_or(0.0) as u32;
        Ok(Link { port, token, pid })
    }

    /// The window this call goes to: the pinned one while it is open; the published one for the first call. When the
    /// pinned window has closed and another is open, nothing is sent: the session is told, once, and pinned to it.
    fn target(&mut self) -> Result<(Link, Option<String>), LinkError> {
        let published = self.published();
        let Some(pin) = self.pin.clone() else {
            let l = published?;
            self.pin = Some(Pin { link: l.clone(), told_other: false });
            return Ok((l, None));
        };
        match published {
            Ok(l) if l == pin.link => Ok((l, None)),
            published if listening(pin.link.port) => {
                let note = match &published {
                    Ok(l) if !pin.told_other => Some(format!("(Another StreamFLOW window, process {}, was opened; this session keeps working in its own window, process {}.)", l.pid, pin.link.pid)),
                    _ => None,
                };
                if note.is_some() {
                    self.pin = Some(Pin { told_other: true, ..pin.clone() });
                }
                Ok((pin.link, note))
            }
            Ok(l) => {
                self.pin = Some(Pin { link: l.clone(), told_other: false });
                Err(LinkError::Switched(format!(
                    "The StreamFLOW window this session was working in (process {}) has closed. Another window (process {}) is open, with its own samples and gates; nothing was sent to it. The next command goes to that window: check it with get_overview first.",
                    pin.link.pid, l.pid
                )))
            }
            Err(e) => {
                self.pin = None;
                Err(e)
            }
        }
    }

    pub fn call(&mut self, tool: &str, input: &Json) -> Result<Reply, LinkError> {
        let (link, note) = self.target()?;
        let mut r = self.call_link(&link, tool, input)?;
        if let Some(n) = note {
            r.text = format!("{n}\n{}", r.text);
        }
        Ok(r)
    }

    fn call_link(&mut self, link: &Link, tool: &str, input: &Json) -> Result<Reply, LinkError> {
        let port = link.port;
        let token = self.token_override.clone().unwrap_or_else(|| link.token.clone());
        let s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).map_err(|_| LinkError::NotReached(NOT_OPEN.into()))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        let mut w = s.try_clone().map_err(|e| LinkError::NotReached(e.to_string()))?;
        let mut r = BufReader::new(s);
        let cn = random_hex().map_err(LinkError::NotReached)?;
        writeln!(w, "{}", Json::obj().with("nonce", Json::Str(cn.clone())).write()).map_err(|e| LinkError::NotReached(e.to_string()))?;
        let hello = read_line(&mut r, MAX_LINE).and_then(|l| Json::parse(l.trim()).ok()).ok_or(LinkError::NotReached("StreamFLOW did not answer the sign-in".into()))?;
        if let (Some(t), Some(true)) = (hello.get("text").and_then(Json::as_str), hello.get("is_error").and_then(Json::as_bool)) {
            return Err(LinkError::NotReached(t.to_string())); // e.g. too many connections: nothing was sent
        }
        let sn = hello.get("nonce").and_then(Json::as_str).filter(|n| is_nonce(n)).ok_or(LinkError::NotReached("StreamFLOW did not answer the sign-in".into()))?.to_string();
        if !same(hello.get("proof").and_then(Json::as_str).unwrap_or(""), &proof(&token, "app", &cn, &sn)) {
            return Err(LinkError::NotReached(format!("the program on port {port} could not prove it is the StreamFLOW that wrote {FILE}; nothing was sent")));
        }
        let req = Json::obj().with("proof", Json::Str(request_proof(&token, &sn, &cn, tool, &input.write()))).with("tool", Json::Str(tool.to_string())).with("input", input.clone());
        let req = match self.mode {
            Some(m) => req.with("mode", Json::Str(m.label().to_string())),
            None => req,
        };
        let req = match &self.client_info {
            Some(c) => req.with("client", Json::Str(c.clone())),
            None => req,
        };
        writeln!(w, "{}", req.write()).map_err(|e| LinkError::NotReached(format!("lost the link before sending: {e}")))?;
        let _ = r.get_ref().set_read_timeout(None); // a command may take minutes (a large map)
        let line = read_line(&mut r, MAX_REPLY).ok_or(LinkError::Lost("StreamFLOW closed the link before answering (or the answer was too long)".into()))?;
        let doc = Json::parse(line.trim()).map_err(|e| LinkError::Lost(format!("unreadable answer: {e}")))?;
        Ok(Reply {
            text: doc.get("text").and_then(Json::as_str).unwrap_or("").to_string(),
            png_b64: doc.get("png").and_then(Json::as_str).map(str::to_string),
            is_error: doc.get("is_error").and_then(Json::as_bool).unwrap_or(true),
            data: doc.get("data").filter(|d| matches!(d, Json::Obj(_))).cloned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn published(d: &std::path::Path) -> Option<u16> {
        std::fs::read_to_string(d.join(FILE)).ok().and_then(|t| Json::parse(&t).ok()).and_then(|j| j.get("port").and_then(Json::as_f64)).map(|p| p as u16)
    }

    #[test]
    fn closing_a_second_window_hands_the_link_back_to_the_first() {
        let dir = std::env::temp_dir().join(format!("sf-bridge2-{}-{}", std::process::id(), new_token()));
        let (hub, _inbox) = super::super::channel();
        let first = Server::start_in(hub.clone(), Some(dir.clone())).unwrap();
        assert_eq!(published(&dir), Some(first.port));
        let second = Server::start_in(hub.clone(), Some(dir.clone())).unwrap();
        assert_eq!(published(&dir), Some(second.port), "the newest window takes the link");
        second.stop();
        assert_eq!(published(&dir), Some(first.port), "and gives it back when it closes");
        first.stop();
        assert_eq!(published(&dir), None, "the last one out removes the file");
        // a previous link whose app is gone is not put back
        let a = Server::start_in(hub.clone(), Some(dir.clone())).unwrap();
        let b = Server::start_in(hub, Some(dir.clone())).unwrap();
        a.stop(); // a is gone (its file entry was already replaced by b's)
        std::thread::sleep(Duration::from_millis(200));
        b.stop();
        assert_eq!(published(&dir), None, "a dead link is never restored");
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().contains(".tmp-")), "no temporary file is left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stand-in UI thread answering every command with `who`.
    fn answer_as(inbox: super::super::Inbox, who: &'static str, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Some(r) = inbox.try_next() {
                    let _ = r.reply.send(ToolOutput::ok(who));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        })
    }

    #[test]
    fn a_session_stays_with_its_window_when_another_opens() {
        let dir = std::env::temp_dir().join(format!("sf-bridge3-{}-{}", std::process::id(), new_token()));
        let stop = Arc::new(AtomicBool::new(false));
        let (hub_a, inbox_a) = super::super::channel();
        let (hub_b, inbox_b) = super::super::channel();
        let (ta, tb) = (answer_as(inbox_a, "window A", stop.clone()), answer_as(inbox_b, "window B", stop.clone()));
        let a = Server::start_in(hub_a, Some(dir.clone())).unwrap();
        let mut pin = None;
        let call = |pin: &mut Option<Pin>| {
            let mut c = Client::connect(Some(dir.clone())).unwrap();
            c.pin = pin.take();
            let r = c.call("get_overview", &Json::obj());
            *pin = c.pin.take();
            r
        };
        assert_eq!(call(&mut pin).unwrap().text, "window A");
        let b = Server::start_in(hub_b, Some(dir.clone())).unwrap();
        let r = call(&mut pin).unwrap();
        assert!(r.text.ends_with("window A") && r.text.contains("Another StreamFLOW window"), "{}", r.text);
        assert_eq!(call(&mut pin).unwrap().text, "window A", "told once");
        // A closes: one refusal naming the change, then B
        a.stop();
        std::thread::sleep(Duration::from_millis(100));
        let e = call(&mut pin).unwrap_err().to_string();
        assert!(e.contains("has closed") && e.contains("nothing was sent"), "{e}");
        assert_eq!(call(&mut pin).unwrap().text, "window B");
        b.stop();
        stop.store(true, Ordering::Relaxed);
        let _ = (ta.join(), tb.join());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_link_runs_tools_for_the_right_token_only() {
        let dir = std::env::temp_dir().join(format!("sf-bridge-{}-{}", std::process::id(), new_token()));
        let (hub, inbox) = super::super::channel();
        let server = Server::start_in(hub, Some(dir.clone())).unwrap();
        // a stand-in UI thread
        let ui = std::thread::spawn(move || {
            let mut served = 0;
            while served < 1 {
                if let Some(r) = inbox.try_next() {
                    let mut out = ToolOutput::ok(format!("ran {} with {}", r.tool, r.input.write()));
                    out.png = Some(vec![1, 2, 3]);
                    r.reply.send(out).unwrap();
                    served += 1;
                }
                std::thread::yield_now();
            }
        });
        let mut c = Client::connect(Some(dir.clone())).unwrap();
        let r = c.call("get_overview", &Json::obj().with("sample", Json::num(1.0))).unwrap();
        assert!(!r.is_error);
        assert_eq!(r.text, "ran get_overview with {\"sample\":1}");
        assert_eq!(r.png_b64.as_deref(), Some("AQID"));
        ui.join().unwrap();
        // a client with the wrong key does not trust the app and sends nothing
        c.token_override = Some("0".repeat(32));
        assert!(matches!(c.call("delete_population", &Json::obj()), Err(LinkError::NotReached(e)) if e.contains("could not prove")));
        let port = server.port;
        let sign_in = || {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            let cn = new_token();
            let mut w2 = w.try_clone().unwrap();
            writeln!(w2, "{{\"nonce\":\"{cn}\"}}").unwrap();
            let hello = read_line(&mut r, MAX_LINE).unwrap();
            let sn = Json::parse(hello.trim()).unwrap().get("nonce").and_then(Json::as_str).unwrap().to_string();
            (w, r, cn, sn, hello)
        };
        // a request without the right proof is refused before anything runs
        let (mut w, mut r, _, _, hello) = sign_in();
        assert!(hello.contains("proof") && !hello.contains(server.token()), "the token itself is never sent: {hello}");
        writeln!(w, "{{\"proof\":\"{}\",\"tool\":\"delete_population\"}}", "f".repeat(64)).unwrap();
        let ans = read_line(&mut r, MAX_REPLY).unwrap();
        assert!(ans.contains("refused") && ans.contains("is_error\":true"), "{ans}");
        // a proof made for one command does not carry another one (nor other input)
        let (mut w, mut r, cn, sn, _) = sign_in();
        let p = request_proof(server.token(), &sn, &cn, "get_overview", "{}");
        writeln!(w, "{}", Json::obj().with("proof", Json::Str(p)).with("tool", Json::Str("delete_population".into())).with("input", Json::obj()).write()).unwrap();
        assert!(read_line(&mut r, MAX_REPLY).unwrap().contains("refused"));
        let (mut w, mut r, cn, sn, _) = sign_in();
        let p = request_proof(server.token(), &sn, &cn, "undo", "{}");
        writeln!(w, "{}", Json::obj().with("proof", Json::Str(p)).with("tool", Json::Str("undo".into())).with("input", Json::obj().with("sample", Json::num(3.0))).write()).unwrap();
        assert!(read_line(&mut r, MAX_REPLY).unwrap().contains("refused"));
        // an old-style request with the token in it is refused too
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        writeln!(w, "{{\"token\":\"{}\",\"tool\":\"undo\"}}", server.token()).unwrap();
        assert!(read_line(&mut r, MAX_LINE).unwrap().contains("bad hello"));
        server.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn idle_connections_cannot_take_every_slot_for_ever() {
        let dir = std::env::temp_dir().join(format!("sf-bridge3-{}-{}", std::process::id(), new_token()));
        let (hub, _inbox) = super::super::channel();
        let server = Server::start_in(hub, Some(dir.clone())).unwrap();
        let idle: Vec<TcpStream> = (0..MAX_CONNECTIONS).map(|_| TcpStream::connect(("127.0.0.1", server.port)).unwrap()).collect();
        std::thread::sleep(Duration::from_millis(200));
        let extra = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
        let _ = extra.set_read_timeout(Some(Duration::from_secs(5)));
        let line = read_line(&mut BufReader::new(extra), MAX_LINE).unwrap_or_default();
        assert!(line.contains("refused") && line.contains("connections"), "{line}");
        // the client reports it as not reached (nothing was sent)
        let mut c = Client::connect(Some(dir.clone())).unwrap();
        let r = c.call("undo", &Json::obj());
        assert!(matches!(&r, Err(LinkError::NotReached(_))), "nothing was sent: {r:?}");
        // closing the idle ones frees their slots
        drop(idle);
        let mut freed = false;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(40));
            let s = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
            let mut w = s.try_clone().unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            writeln!(w, "{{\"nonce\":\"{}\"}}", new_token()).unwrap();
            if read_line(&mut BufReader::new(s), MAX_LINE).is_some_and(|l| l.contains("proof")) {
                freed = true;
                break;
            }
        }
        assert!(freed, "slots come back when connections close");
        server.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oversized_picture_is_left_out_of_the_answer() {
        let mut out = ToolOutput::ok("big");
        out.png = Some(vec![0; MAX_PNG_B64]); // base64 makes it 4/3 as long
        let a = answer(&out);
        assert!(a.len() < MAX_PNG_B64 && a.contains("too large"), "{}", &a[..a.len().min(200)]);
        out.png = Some(vec![0; 30]);
        assert!(answer(&out).contains("\"png\""));
    }

    #[test]
    fn tokens_differ_and_are_128_bits() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 32);
        assert!(is_nonce(&a));
        assert_ne!(a, b);
    }
}
