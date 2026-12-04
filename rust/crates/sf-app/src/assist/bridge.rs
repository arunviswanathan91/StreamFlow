//! The localhost link between `streamflow --mcp` (started by Claude Desktop / Claude Code) and the open app.
//!
//! The app listens on 127.0.0.1 only, on a port the system picks, and writes `{port, token, pid}` to
//! `assistant-bridge.json` in the user folder. One connection carries one command, signed in both ways with HMAC-SHA-256
//! over fresh nonces (`super::crypto`): the app proves it holds the token first, then the request carries the agent's
//! proof. The token never crosses the link, so only a process that can read the user's own folder can drive the app,
//! and an agent never sends anything to a program that merely took the port of a closed StreamFLOW. Each answer is one
//! line `{text, is_error, png?}` (png in base64).

use super::crypto::{proof, same};
use super::{base64, user_dir, Hub, ToolOutput};
use sf_core::json::Json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const FILE: &str = "assistant-bridge.json";
/// No request line is longer than this (tool inputs are small); a longer one is refused, not buffered.
const MAX_LINE: u64 = 1 << 20;

/// A 128-bit token from the operating system's randomness (std's hasher keys are seeded from it).
pub fn new_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(i ^ std::process::id() as u64);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

pub struct Server {
    pub port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    dir: Option<std::path::PathBuf>,
    /// What another open StreamFLOW had published before this one replaced it; put back on stop,
    /// so closing a second window does not cut the first one off from its agents.
    previous: Option<String>,
}

impl Server {
    /// Listen on 127.0.0.1 and publish the port and token in the user folder.
    pub fn start(hub: Hub) -> Result<Server, String> {
        Server::start_in(hub, user_dir())
    }

    pub fn start_in(hub: Hub, dir: Option<std::path::PathBuf>) -> Result<Server, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("cannot open the assistant link: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = new_token();
        let previous = dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(FILE)).ok());
        if let Some(dir) = &dir {
            let _ = std::fs::create_dir_all(dir);
            let doc = Json::obj().with("port", Json::num(port as f64)).with("token", Json::Str(token.clone())).with("pid", Json::num(std::process::id() as f64));
            std::fs::write(dir.join(FILE), doc.write()).map_err(|e| format!("cannot write {}: {e}", dir.join(FILE).display()))?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (st, tok) = (stop.clone(), token.clone());
        std::thread::Builder::new()
            .name("assistant-link".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    if st.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(conn) = conn else { continue };
                    let (hub, tok) = (hub.clone(), tok.clone());
                    let _ = std::thread::Builder::new().name("assistant-conn".into()).spawn(move || serve(conn, &hub, &tok));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Server { port, token, stop, dir, previous })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Stop listening and withdraw the published file (only if it is still ours).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_millis(200)); // wake accept()
        if let Some(p) = self.dir.as_ref().map(|d| d.join(FILE)) {
            let mine = std::fs::read_to_string(&p).ok().and_then(|t| Json::parse(&t).ok()).and_then(|d| d.get("pid").and_then(Json::as_f64)) == Some(std::process::id() as f64);
            if mine {
                match &self.previous {
                    Some(prev) => {
                        let _ = std::fs::write(&p, prev);
                    }
                    None => {
                        let _ = std::fs::remove_file(p);
                    }
                }
            }
        }
    }
}

fn answer(out: &ToolOutput) -> String {
    let mut doc = Json::obj().with("text", Json::Str(out.text.clone())).with("is_error", Json::Bool(out.is_error));
    if let Some(png) = &out.png {
        doc = doc.with("png", Json::Str(base64(png)));
    }
    doc.write()
}

/// One line, at most `MAX_LINE` long.
fn read_line(r: &mut BufReader<TcpStream>) -> Option<String> {
    let mut line = String::new();
    match r.take(MAX_LINE).read_line(&mut line) {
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
/// request carries its proof. The token itself never crosses the link.
fn serve(conn: TcpStream, hub: &Hub, token: &str) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(30)));
    let Ok(mut w) = conn.try_clone() else { return };
    let mut r = BufReader::new(conn);
    let Some(hello) = read_line(&mut r) else { return };
    let Some(cn) = Json::parse(hello.trim()).ok().and_then(|h| h.get("nonce").and_then(Json::as_str).map(str::to_string)).filter(|n| is_nonce(n)) else {
        let _ = writeln!(w, "{}", answer(&ToolOutput::err("bad hello")));
        return;
    };
    let sn = new_token();
    let hello = Json::obj().with("nonce", Json::Str(sn.clone())).with("proof", Json::Str(proof(token, "app", &cn, &sn)));
    if writeln!(w, "{}", hello.write()).is_err() {
        return;
    }
    let _ = r.get_ref().set_read_timeout(None); // the agent may take its time; the command itself can be long
    let Some(line) = read_line(&mut r) else { return };
    let out = match Json::parse(line.trim()) {
        Err(e) => ToolOutput::err(format!("bad request: {e}")),
        Ok(req) if !same(req.get("proof").and_then(Json::as_str).unwrap_or(""), &proof(token, "agent", &sn, &cn)) => ToolOutput::err("refused: the request was not signed with this StreamFLOW's key"),
        Ok(req) => match req.get("tool").and_then(Json::as_str) {
            None => ToolOutput::err("bad request: no tool"),
            Some(tool) => hub.call(tool, req.get("input").cloned().unwrap_or_else(Json::obj)),
        },
    };
    let _ = writeln!(w, "{}", answer(&out));
}

/// An answer as it arrives at the client: the PNG stays base64 (MCP wants it that way).
#[derive(Debug, Clone)]
pub struct Reply {
    pub text: String,
    pub png_b64: Option<String>,
    pub is_error: bool,
}

/// Why a command did not come back.
#[derive(Debug, Clone, PartialEq)]
pub enum LinkError {
    /// The command was never delivered (no app, link off, or not the real app): safe to start the app and send it.
    NotReached(String),
    /// The command was delivered but its answer was lost: it may have run. Never sent again automatically.
    Lost(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::NotReached(e) => write!(f, "{e}"),
            LinkError::Lost(e) => write!(f, "{e}. The command reached StreamFLOW and may have run: look (get_gating_tree, job_status, get_overview) before trying it again."),
        }
    }
}

/// The `streamflow mcp` side of the link. It holds no connection: every command reads `assistant-bridge.json` again
/// and connects afresh, so the app can be closed, reopened or moved to another port between commands.
pub struct Client {
    dir: std::path::PathBuf,
    /// Tests: sign with this instead of the published token.
    pub token_override: Option<String>,
}

const NOT_OPEN: &str = "StreamFLOW is not open (or its assistant link is switched off)";

impl Client {
    /// A client for the app that publishes `assistant-bridge.json` in `dir` (default: the user folder). Fails when no
    /// app is reachable right now.
    pub fn connect(dir: Option<std::path::PathBuf>) -> Result<Client, String> {
        let dir = dir.or_else(user_dir).ok_or("no user folder")?;
        let c = Client { dir, token_override: None };
        c.published().map_err(|e| e.to_string())?;
        Ok(c)
    }

    fn published(&self) -> Result<(u16, String), LinkError> {
        let text = std::fs::read_to_string(self.dir.join(FILE)).map_err(|_| LinkError::NotReached(NOT_OPEN.into()))?;
        let doc = Json::parse(&text).map_err(|e| LinkError::NotReached(format!("bad {FILE}: {e}")))?;
        let port = doc.get("port").and_then(Json::as_f64).ok_or(LinkError::NotReached(format!("bad {FILE}")))? as u16;
        let token = doc.get("token").and_then(Json::as_str).ok_or(LinkError::NotReached(format!("bad {FILE}")))?.to_string();
        Ok((port, token))
    }

    pub fn call(&mut self, tool: &str, input: &Json) -> Result<Reply, LinkError> {
        let (port, token) = self.published()?;
        let token = self.token_override.clone().unwrap_or(token);
        let s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).map_err(|_| LinkError::NotReached(NOT_OPEN.into()))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        let mut w = s.try_clone().map_err(|e| LinkError::NotReached(e.to_string()))?;
        let mut r = BufReader::new(s);
        let cn = new_token();
        writeln!(w, "{}", Json::obj().with("nonce", Json::Str(cn.clone())).write()).map_err(|e| LinkError::NotReached(e.to_string()))?;
        let hello = read_line(&mut r).and_then(|l| Json::parse(l.trim()).ok()).ok_or(LinkError::NotReached("StreamFLOW did not answer the sign-in".into()))?;
        let sn = hello.get("nonce").and_then(Json::as_str).filter(|n| is_nonce(n)).ok_or(LinkError::NotReached("StreamFLOW did not answer the sign-in".into()))?.to_string();
        if !same(hello.get("proof").and_then(Json::as_str).unwrap_or(""), &proof(&token, "app", &cn, &sn)) {
            return Err(LinkError::NotReached(format!("the program on port {port} could not prove it is the StreamFLOW that wrote {FILE}; nothing was sent")));
        }
        let req = Json::obj().with("proof", Json::Str(proof(&token, "agent", &sn, &cn))).with("tool", Json::Str(tool.to_string())).with("input", input.clone());
        writeln!(w, "{}", req.write()).map_err(|e| LinkError::NotReached(format!("lost the link before sending: {e}")))?;
        let _ = r.get_ref().set_read_timeout(None); // a command may take minutes (a large map)
        let line = read_line(&mut r).ok_or(LinkError::Lost("StreamFLOW closed the link before answering".into()))?;
        let doc = Json::parse(line.trim()).map_err(|e| LinkError::Lost(format!("unreadable answer: {e}")))?;
        Ok(Reply {
            text: doc.get("text").and_then(Json::as_str).unwrap_or("").to_string(),
            png_b64: doc.get("png").and_then(Json::as_str).map(str::to_string),
            is_error: doc.get("is_error").and_then(Json::as_bool).unwrap_or(true),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_a_second_window_hands_the_link_back_to_the_first() {
        let dir = std::env::temp_dir().join(format!("sf-bridge2-{}-{}", std::process::id(), new_token()));
        let (hub, _inbox) = super::super::channel();
        let first = Server::start_in(hub.clone(), Some(dir.clone())).unwrap();
        let published = |d: &std::path::Path| std::fs::read_to_string(d.join(FILE)).ok().and_then(|t| Json::parse(&t).ok()).and_then(|j| j.get("port").and_then(Json::as_f64)).map(|p| p as u16);
        assert_eq!(published(&dir), Some(first.port));
        let second = Server::start_in(hub, Some(dir.clone())).unwrap();
        assert_eq!(published(&dir), Some(second.port), "the newest window takes the link");
        second.stop();
        assert_eq!(published(&dir), Some(first.port), "and gives it back when it closes");
        first.stop();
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
        // and a request without the right proof is refused before anything runs
        let port = server.port;
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        writeln!(w, "{{\"nonce\":\"{}\"}}", new_token()).unwrap();
        let hello = read_line(&mut r).unwrap();
        assert!(hello.contains("proof") && !hello.contains(server.token()), "the token itself is never sent: {hello}");
        writeln!(w, "{{\"proof\":\"{}\",\"tool\":\"delete_population\"}}", "f".repeat(64)).unwrap();
        let ans = read_line(&mut r).unwrap();
        assert!(ans.contains("refused") && ans.contains("is_error\":true"), "{ans}");
        // an old-style request with the token in it is refused too
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        writeln!(w, "{{\"token\":\"{}\",\"tool\":\"undo\"}}", server.token()).unwrap();
        assert!(read_line(&mut r).unwrap().contains("bad hello"));
        server.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tokens_differ_and_are_128_bits() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
