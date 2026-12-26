//! `streamflow mcp`: a Model Context Protocol server on stdin/stdout (newline-delimited JSON-RPC 2.0) for any MCP
//! client: Claude Desktop, Claude Code, and other agent apps.
//!
//! * Bridged (default): each command goes to the open StreamFLOW window through [`super::bridge`]; if none is open,
//!   one is started and awaited. The user sees every change and can undo it.
//! * Headless (`--headless`): the commands run on an app with no window, in this process (`crate::cli`).
//!
//! Claude Desktop (`claude_desktop_config.json`):
//! `{"mcpServers": {"streamflow": {"command": "C:\\...\\streamflow.exe", "args": ["mcp"]}}}`
//! Claude Code: `claude mcp add streamflow -- "C:\...\streamflow.exe" mcp`
//!
//! Besides answering, the server speaks the protocol's utilities: a call that carries `_meta.progressToken` gets
//! `notifications/progress` while it waits (for a map or clustering job, for the user to accept a proposal, for the
//! steps of a replayed analysis), `notifications/cancelled` stops such a wait (and drops a request not yet started,
//! with no answer, as the protocol asks), and an answer that is a table or a list also comes as `structuredContent`
//! once the client has negotiated protocol 2025-06-18. The client's `clientInfo` is passed to the app, which writes it
//! in the Analysis Log beside every step.

use super::bridge::{Client, LinkError, Reply};
use super::WhenClosed;
pub use super::modes::Mode;
use super::tools::{mcp_tools_for, GUIDE};
use sf_core::json::Json;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Protocol versions this server speaks, newest first; a client asking for another gets the newest.
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// The first protocol version with `structuredContent` in tool results.
const STRUCTURED_FROM: &str = "2025-06-18";

fn result(id: &Json, r: Json) -> Json {
    Json::obj().with("jsonrpc", Json::Str("2.0".into())).with("id", id.clone()).with("result", r)
}

fn error(id: &Json, code: f64, message: &str) -> Json {
    Json::obj().with("jsonrpc", Json::Str("2.0".into())).with("id", id.clone()).with("error", Json::obj().with("code", Json::num(code)).with("message", Json::Str(message.into())))
}

/// One MCP session: how it was started and what the client said in `initialize`.
#[derive(Debug, Clone)]
pub struct Session {
    pub headless: bool,
    pub mode: Mode,
    /// The protocol version agreed in `initialize` (the newest we speak until then).
    pub protocol: &'static str,
    /// The client as it named itself (`clientInfo` name and version).
    pub client: Option<String>,
}

impl Session {
    pub fn new(headless: bool, mode: Mode) -> Session {
        Session { headless, mode, protocol: PROTOCOLS[0], client: None }
    }
}

/// `clientInfo` as one short line: "claude-code 2.1.3". Control characters are dropped and the length capped, since
/// the name is shown in the window and written into the Analysis Log.
pub fn client_line(info: &Json) -> Option<String> {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(60).collect::<String>().trim().to_string();
    let name = clean(info.get("title").or_else(|| info.get("name")).and_then(Json::as_str)?);
    if name.is_empty() {
        return None;
    }
    Some(match info.get("version").and_then(Json::as_str).map(clean).filter(|v| !v.is_empty()) {
        Some(v) => format!("{name} {v}"),
        None => name,
    })
}

/// What a running command can do besides answer: tell the client how far it got, and learn whether the client
/// cancelled it.
pub struct Ctx<'a> {
    /// The client of this session ([`client_line`]), passed on to the app.
    pub client: Option<String>,
    pub mode: Mode,
    pub headless: bool,
    token: Option<Json>,
    last: f64,
    notify: &'a mut dyn FnMut(&Json),
    cancelled: &'a mut dyn FnMut() -> bool,
}

impl<'a> Ctx<'a> {
    /// Send `notifications/progress` when the client asked for it (a `progressToken`). Progress must grow from one
    /// notification to the next; a value that does not is not sent.
    pub fn progress(&mut self, progress: f64, total: Option<f64>, message: &str) {
        let Some(token) = &self.token else { return };
        if !(progress > self.last) || !progress.is_finite() {
            return;
        }
        self.last = progress;
        let mut p = Json::obj().with("progressToken", token.clone()).with("progress", Json::num(progress));
        if let Some(t) = total {
            p = p.with("total", Json::num(t));
        }
        if !message.is_empty() {
            p = p.with("message", Json::Str(message.chars().take(300).collect()));
        }
        (self.notify)(&Json::obj().with("jsonrpc", Json::Str("2.0".into())).with("method", Json::Str("notifications/progress".into())).with("params", p));
    }

    /// The client sent `notifications/cancelled` for this request.
    pub fn cancelled(&mut self) -> bool {
        (self.cancelled)()
    }

    /// Wait `d`, looking for a cancellation every tenth of a second; true when cancelled.
    pub fn sleep(&mut self, d: Duration) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < d {
            if self.cancelled() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100).min(d));
        }
        self.cancelled()
    }

    /// A context that reports nowhere and is never cancelled (tests, scripts).
    pub fn quiet<R>(client: Option<String>, f: impl FnOnce(&mut Ctx) -> R) -> R {
        let (mut n, mut c) = (|_: &Json| {}, || false);
        f(&mut Ctx { client, mode: Mode::Exploratory, headless: true, token: None, last: f64::NEG_INFINITY, notify: &mut n, cancelled: &mut c })
    }
}

/// How the server runs a command: by name, with its arguments, in a context.
pub type CallFn<'a> = dyn FnMut(&str, &Json, &mut Ctx) -> Result<Reply, String> + 'a;

/// The words an agent gets when the client cancelled its wait (the client does not show them; the log does).
pub const CANCELLED: &str = "cancelled by the client";

/// Answer one JSON-RPC message; `None` for notifications. `call` runs a command.
pub fn handle(msg: &Json, headless: bool, call: &mut CallFn) -> Option<Json> {
    handle_in(msg, headless, Mode::Exploratory, call)
}

/// [`handle`] for a session in an autonomy `mode`: commands outside it are neither listed nor run.
pub fn handle_in(msg: &Json, headless: bool, session_mode: Mode, call: &mut CallFn) -> Option<Json> {
    handle_session(msg, &mut Session::new(headless, session_mode), call, &mut |_| {}, &mut || false)
}

/// Answer one JSON-RPC message of `session`; `notify` sends notifications (progress) while a command runs and
/// `cancelled` says whether the client has cancelled this request meanwhile.
pub fn handle_session(msg: &Json, session: &mut Session, call: &mut CallFn, notify: &mut dyn FnMut(&Json), cancelled: &mut dyn FnMut() -> bool) -> Option<Json> {
    let id = msg.get("id")?.clone(); // no id: a notification (initialized, cancelled, ...), nothing to answer
    let method = msg.get("method").and_then(Json::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(Json::obj);
    let (headless, session_mode) = (session.headless, session.mode);
    Some(match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Json::as_str).unwrap_or(PROTOCOLS[0]);
            let version = PROTOCOLS.iter().find(|v| **v == asked).copied().unwrap_or(PROTOCOLS[0]);
            session.protocol = version;
            session.client = params.get("clientInfo").and_then(client_line);
            let mode = if headless {
                "This is a headless session: there is no window; load data with open_files or open_workspace and save with save_workspace."
            } else {
                "You are driving the StreamFLOW window the user has open; they see each change and can undo it."
            };
            result(
                &id,
                Json::obj()
                    .with("protocolVersion", Json::Str(version.into()))
                    .with("capabilities", Json::obj().with("tools", Json::obj().with("listChanged", Json::Bool(false))))
                    .with("serverInfo", Json::obj().with("name", Json::Str("streamflow".into())).with("title", Json::Str("StreamFLOW".into())).with("version", Json::Str(env!("CARGO_PKG_VERSION").into())))
                    .with("instructions", Json::Str(format!("{GUIDE}\n{mode}{}{}", if session_mode == Mode::Exploratory { "" } else { "\n" }, session_mode.instructions()))),
            )
        }
        "ping" => result(&id, Json::obj()),
        "tools/list" => result(&id, Json::obj().with("tools", Json::Arr(mcp_tools_for(headless, session_mode)))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Json::as_str) else { return Some(error(&id, -32602.0, "tools/call needs a name")) };
            let args = params.get("arguments").cloned().unwrap_or_else(Json::obj);
            let text_result = |t: String| result(&id, Json::obj().with("content", Json::Arr(vec![Json::obj().with("type", Json::Str("text".into())).with("text", Json::Str(t))])).with("isError", Json::Bool(true)));
            let schema = super::tools::schema(name);
            if schema.is_none() {
                return Some(text_result(format!("unknown command '{name}'; tools/list lists the commands")));
            }
            if !session_mode.allows(name) {
                return Some(text_result(format!("{name} is not available in this {} session. {}", session_mode.label(), session_mode.instructions())));
            }
            if let Some(problem) = super::modes::check_arguments(name, schema.as_ref(), &args) {
                return Some(text_result(problem));
            }
            let unknown = super::modes::unknown_arguments(schema.as_ref(), &args);
            let token = params.get("_meta").and_then(|m| m.get("progressToken")).filter(|t| matches!(t, Json::Str(_) | Json::Num(_))).cloned();
            let mut ctx = Ctx { client: session.client.clone(), mode: session_mode, headless, token, last: f64::NEG_INFINITY, notify, cancelled };
            let answer = match name {
                // waiting happens here, in the server, so the window keeps drawing and the client hears progress
                "wait_for_job" => wait_for_job(&args, call, &mut ctx),
                // a replay waits for each step's job and reports each step as progress
                "replay_analysis" => super::replay::replay_tool(&args, call, &mut ctx),
                _ => call(name, &args, &mut ctx),
            };
            let (content, is_error, data) = match answer {
                Ok(r) => {
                    let mut text = r.text;
                    if !unknown.is_empty() {
                        text = format!("(Ignored argument{} {}: {name} does not take {}.)\n{text}", if unknown.len() == 1 { "" } else { "s" }, unknown.iter().map(|u| format!("'{u}'")).collect::<Vec<_>>().join(", "), if unknown.len() == 1 { "it" } else { "them" });
                    }
                    let mut c = vec![Json::obj().with("type", Json::Str("text".into())).with("text", Json::Str(text))];
                    if let Some(png) = r.png_b64 {
                        c.push(Json::obj().with("type", Json::Str("image".into())).with("data", Json::Str(png)).with("mimeType", Json::Str("image/png".into())));
                    }
                    (c, r.is_error, r.data)
                }
                Err(e) => (vec![Json::obj().with("type", Json::Str("text".into())).with("text", Json::Str(e))], true, None),
            };
            let mut res = Json::obj().with("content", Json::Arr(content)).with("isError", Json::Bool(is_error));
            if let Some(d) = data.filter(|d| matches!(d, Json::Obj(_))) {
                if session.protocol >= STRUCTURED_FROM {
                    res = res.with("structuredContent", d);
                }
            }
            result(&id, res)
        }
        _ => error(&id, -32601.0, &format!("unknown method '{method}'")),
    })
}

/// `wait_for_job`: ask `job_status` until the job is done or `max_seconds` pass, telling the client how long it has
/// run (a map job has no fraction done, so progress is seconds, with no total).
fn wait_for_job(args: &Json, call: &mut CallFn, ctx: &mut Ctx) -> Result<Reply, String> {
    let max = args.get("max_seconds").and_then(Json::as_f64).unwrap_or(crate::ui::MAX_WAIT_S).clamp(0.0, crate::ui::MAX_WAIT_S);
    // without a window the job runs in this process: look often; with one, once a second is enough
    let every = Duration::from_millis(if ctx.headless { 200 } else { 1000 });
    let t0 = Instant::now();
    loop {
        let r = call("job_status", &Json::obj(), ctx)?;
        let secs = t0.elapsed().as_secs_f64();
        if r.is_error || !r.text.starts_with("running") || secs >= max {
            return Ok(r);
        }
        ctx.progress(secs.max(0.001), None, r.text.lines().next().unwrap_or(""));
        if ctx.sleep(every) {
            return Err(format!("wait_for_job {CANCELLED}; the job itself was left running (job_status, cancel_job)"));
        }
    }
}

/// Is this message `notifications/cancelled`? Its request id, if so.
fn cancelled_id(msg: &Json) -> Option<Json> {
    (msg.get("method").and_then(Json::as_str) == Some("notifications/cancelled") && msg.get("id").is_none()).then(|| msg.get("params").and_then(|p| p.get("requestId")).cloned()).flatten()
}

/// Serve the messages arriving on `lines` (one JSON-RPC message each) until it closes; `send` writes one message.
/// Requests are answered one at a time, in order. While one runs, the next lines are read so that a cancellation
/// reaches it; a request cancelled before it started is dropped, and a cancelled one gets no answer.
pub fn serve_on(lines: &mpsc::Receiver<String>, send: &mut dyn FnMut(&Json), session: &mut Session, call: &mut CallFn) {
    let queue: RefCell<VecDeque<Result<Json, String>>> = RefCell::new(VecDeque::new());
    let gone: RefCell<Vec<Json>> = RefCell::new(Vec::new()); // ids cancelled while running or before their turn
    let take = |line: String| {
        if line.trim().is_empty() {
            return;
        }
        match Json::parse(line.trim()) {
            Ok(m) => match cancelled_id(&m) {
                Some(id) => {
                    let mut q = queue.borrow_mut();
                    let before = q.len();
                    q.retain(|x| !matches!(x, Ok(r) if r.get("id") == Some(&id)));
                    if q.len() == before {
                        let mut g = gone.borrow_mut();
                        if g.len() >= 1000 {
                            g.remove(0); // cancelled after it was answered: nothing will ask for it
                        }
                        g.push(id);
                    }
                }
                None => queue.borrow_mut().push_back(Ok(m)),
            },
            Err(e) => queue.borrow_mut().push_back(Err(format!("parse error: {e}"))),
        }
    };
    loop {
        let next = queue.borrow_mut().pop_front();
        let msg = match next {
            Some(Ok(m)) => m,
            Some(Err(e)) => {
                send(&error(&Json::Null, -32700.0, &e));
                continue;
            }
            None => match lines.recv() {
                Ok(l) => {
                    take(l);
                    continue;
                }
                Err(_) => break,
            },
        };
        let id = msg.get("id").cloned();
        let mut poll = || {
            while let Ok(l) = lines.try_recv() {
                take(l);
            }
            id.as_ref().is_some_and(|i| gone.borrow().contains(i))
        };
        let reply = handle_session(&msg, session, call, send, &mut poll);
        if let Some(r) = reply {
            let was_cancelled = {
                let mut g = gone.borrow_mut();
                let n = g.len();
                g.retain(|x| Some(x) != id.as_ref());
                g.len() != n
            };
            // the protocol: no answer to a cancelled request (the client has stopped waiting for it)
            if !was_cancelled {
                send(&r);
            }
        }
    }
}

/// Serve MCP on stdin/stdout until stdin closes.
pub fn serve(headless: bool, mode: Mode, call: &mut CallFn) {
    let (tx, rx) = mpsc::channel();
    // stdin is read on its own thread so a cancellation can arrive while a command runs
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut out = std::io::stdout();
    let mut broken = false;
    let mut send = |m: &Json| {
        if !broken && writeln!(out, "{}", m.write()).and_then(|_| out.flush()).is_err() {
            broken = true;
        }
    };
    serve_on(&rx, &mut send, &mut Session::new(headless, mode), call);
}


/// The `StreamFLOW.app` a Mac program runs from, if it does.
fn mac_bundle(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let app = exe.parent()?.parent()?.parent()?;
    (cfg!(target_os = "macos") && app.extension().is_some_and(|e| e == "app")).then(|| app.to_path_buf())
}

/// Start StreamFLOW the way Explorer would (on Windows, Explorer itself starts it): it is not a child of the MCP
/// client, so a client that closes and kills its process tree (Claude Code does on Windows) leaves the window open, and
/// a Microsoft Store client does not redirect the app's settings into its own package folder.
fn launch_app() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // a test with its own user folder (STREAMFLOW_USER_DIR) starts the app directly: Explorer would not pass the
    // variable on, and the app would publish its link somewhere else
    let mut cmd = if cfg!(windows) && std::env::var_os("STREAMFLOW_USER_DIR").is_none() {
        let mut c = std::process::Command::new("explorer.exe");
        c.arg(&exe);
        c
    } else if let Some(bundle) = mac_bundle(&exe).filter(|_| std::env::var_os("STREAMFLOW_USER_DIR").is_none()) {
        let mut c = std::process::Command::new("/usr/bin/open");
        c.arg(bundle);
        c
    } else {
        std::process::Command::new(&exe)
    };
    // the app must not hold the MCP client's pipes
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    cmd.spawn().map(|_| ()).map_err(|e| format!("could not start StreamFLOW: {e}"))
}

/// Wait up to 45 s for a started app to publish its link.
fn wait_for_app() -> Result<(), String> {
    let t0 = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        if Client::connect(None).is_ok() {
            return Ok(());
        }
        if t0.elapsed() > Duration::from_secs(45) {
            return Err("started StreamFLOW but its assistant link did not appear within 45 s (is \"Let AI apps use this window\" switched off?)".into());
        }
    }
}

/// `streamflow mcp`: serve, forwarding every command to the open window. When none is open, `when` decides: start
/// one, run `headless` (a windowless app in this process, for the rest of the session), or refuse.
pub fn run_bridged(when: WhenClosed, mode: Mode, headless: &mut dyn FnMut(&str, &Json, Option<&str>) -> Reply) {
    let mut windowless = false;
    // the window this session works in (MR07-4)
    let mut pin: Option<super::bridge::Pin> = None;
    let mut call = |name: &str, args: &Json, ctx: &mut Ctx| -> Result<Reply, String> {
        // a proposal needs someone to decide it: without a window nobody can
        let no_window = |n: &str| (mode == Mode::Propose && super::modes::held(n)).then(|| format!("{n} was not run: this session asks the user before each change, and there is no StreamFLOW window to ask in. Open StreamFLOW, or tell the user in your chat what you would change."));
        if windowless {
            if let Some(e) = no_window(name) {
                return Err(e);
            }
            return Ok(headless(name, args, ctx.client.as_deref()));
        }
        let mut launched = false;
        loop {
            let mut client = match Client::connect(None) {
                Ok(c) => c,
                Err(e) => {
                    if launched {
                        return Err(e);
                    }
                    match when {
                        WhenClosed::Launch => {
                            launch_app()?;
                            wait_for_app()?;
                            launched = true;
                            continue;
                        }
                        WhenClosed::Headless => {
                            windowless = true;
                            if let Some(e) = no_window(name) {
                                return Err(e);
                            }
                            let mut r = headless(name, args, ctx.client.as_deref());
                            r.text = format!("(No StreamFLOW window is open, so this session works without one: load data with open_files or open_workspace and save with save_workspace.)\n{}", r.text);
                            return Ok(r);
                        }
                        WhenClosed::Refuse => return Err(format!("{e}. Open StreamFLOW, or change \"When StreamFLOW is closed\" in its AI agent panel (F2).")),
                    }
                }
            };
            client.mode = Some(mode);
            client.client_info = ctx.client.clone();
            client.pin = pin.take();
            let result = client.call(name, args);
            pin = client.pin.take();
            return match result {
                // a window this call started is a NEW, empty session: say so, or the agent is surprised that nothing
                // it did before is loaded (the user had closed StreamFLOW between messages)
                Ok(mut r) if launched => {
                    r.text = format!("(StreamFLOW was not open, so a new window was started: it is empty — nothing from before is loaded. To continue earlier work, open_workspace the last saved .sfw.)\n{}", r.text);
                    Ok(r)
                }
                Ok(r) => Ok(r),
                // never sent: the app went away between reading its file and connecting; start it once
                Err(LinkError::NotReached(e)) if !launched && when == WhenClosed::Launch && !e.contains("could not prove") => {
                    launch_app()?;
                    wait_for_app()?;
                    launched = true;
                    continue;
                }
                Err(e) => Err(e.to_string()),
            };
        }
    };
    // a change held as a proposal (by this session's mode or by the user's switch in the window): wait here for the
    // user's decision, asking the window, so the agent's call returns with the outcome
    let mut call = |name: &str, args: &Json, ctx: &mut Ctx| -> Result<Reply, String> {
        let first = call(name, args, ctx)?;
        if pending_proposal(&first).is_none() {
            return Ok(first);
        }
        let who = ctx.client.clone();
        let mut poll = |a: &Json| Ctx::quiet(who.clone(), |q| call(super::PROPOSAL_REQUEST, a, q));
        await_proposal(first, &mut poll, ctx, PROPOSAL_WAIT, Duration::from_millis(500))
    };
    serve(false, mode, &mut call);
}

/// How long an agent's call waits for the user to decide on a proposal before it is withdrawn.
pub const PROPOSAL_WAIT: Duration = Duration::from_secs(15 * 60);

/// The number of a proposal still waiting for the user, when `r` is the window's answer that a change was held.
pub fn pending_proposal(r: &Reply) -> Option<f64> {
    let d = r.data.as_ref()?;
    (d.get("state").and_then(Json::as_str) == Some("pending")).then(|| d.get("proposal").and_then(Json::as_f64)).flatten()
}

/// Wait for the user's decision on the proposal `first` announces, asking `poll` (the window's `__proposal`) every
/// `every` and telling the client it waits; a cancelled call or one that waited `limit` withdraws the proposal.
pub fn await_proposal(first: Reply, poll: &mut dyn FnMut(&Json) -> Result<Reply, String>, ctx: &mut Ctx, limit: Duration, every: Duration) -> Result<Reply, String> {
    let Some(id) = pending_proposal(&first) else { return Ok(first) };
    let ask = |withdraw: bool| Json::obj().with("proposal", Json::num(id)).with("withdraw", Json::Bool(withdraw));
    let t0 = Instant::now();
    loop {
        ctx.progress(t0.elapsed().as_secs_f64().max(0.001), None, &format!("waiting for the user to accept or reject proposal {id} in the StreamFLOW window"));
        let cancelled = ctx.sleep(every);
        let out_of_time = t0.elapsed() >= limit;
        let r = poll(&ask(cancelled || out_of_time))?;
        let state = r.data.as_ref().and_then(|d| d.get("state")).and_then(Json::as_str).unwrap_or("").to_string();
        if cancelled {
            return Err(format!("{CANCELLED}: proposal {id} was withdrawn{}", if state == "accepted" { " too late: the user had already accepted it" } else { "" }));
        }
        match state.as_str() {
            "pending" => continue,
            "withdrawn" if out_of_time => {
                return Err(format!("The user did not decide on proposal {id} within {} minutes, so it was withdrawn; nothing was changed. Ask the user in your chat.", limit.as_secs() / 60));
            }
            _ => return Ok(r),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(t: &str) -> Json {
        Json::parse(t).unwrap()
    }

    #[test]
    fn it_speaks_the_mcp_handshake_lists_tools_and_forwards_calls() {
        let mut calls = Vec::new();
        let mut call = |n: &str, a: &Json, _: &mut Ctx| {
            calls.push((n.to_string(), a.write()));
            Ok(Reply { text: "12 events".into(), png_b64: Some("AQID".into()), is_error: false, data: None })
        };
        let init = handle(&msg(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#), false, &mut call).unwrap();
        let r = init.get("result").unwrap();
        assert_eq!(r.get("protocolVersion").and_then(Json::as_str), Some("2025-06-18"));
        assert!(r.get("capabilities").and_then(|c| c.get("tools")).is_some());
        assert!(handle(&msg(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), false, &mut call).is_none(), "notifications get no answer");
        let list = handle(&msg(r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#), false, &mut call).unwrap();
        let tools = list.get("result").unwrap().get("tools").and_then(Json::as_arr).unwrap();
        let has = |n: &str| tools.iter().any(|t| t.get("name").and_then(Json::as_str) == Some(n));
        assert!(has("create_gate") && has("screenshot"));
        let res = handle(&msg(r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"get_gating_tree","arguments":{"sample":0}}}"#), false, &mut call).unwrap();
        assert_eq!(res.get("id"), Some(&Json::num(7.0)));
        let content = res.get("result").unwrap().get("content").and_then(Json::as_arr).unwrap();
        assert_eq!(content[0].get("text").and_then(Json::as_str), Some("12 events"));
        assert_eq!(content[1].get("mimeType").and_then(Json::as_str), Some("image/png"));
        let unknown = handle(&msg(r#"{"jsonrpc":"2.0","id":9,"method":"resources/list"}"#), false, &mut call).unwrap();
        assert_eq!(unknown.get("error").and_then(|e| e.get("code")).and_then(Json::as_f64), Some(-32601.0));
        // headless: no window, so no screenshot; the instructions say how to load data
        let list = handle(&msg(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#), true, &mut call).unwrap();
        assert!(!list.get("result").unwrap().get("tools").and_then(Json::as_arr).unwrap().iter().any(|t| t.get("name").and_then(Json::as_str) == Some("screenshot")));
        drop(call);
        assert_eq!(calls, vec![("get_gating_tree".to_string(), "{\"sample\":0}".to_string())], "only tools/call reaches the app");
    }

    #[test]
    fn an_audit_session_lists_and_runs_only_what_changes_nothing() {
        let mut calls = Vec::new();
        let mut call = |name: &str, _a: &Json, _: &mut Ctx| -> Result<Reply, String> {
            calls.push(name.to_string());
            Ok(Reply { text: "ok".into(), png_b64: None, is_error: false, data: None })
        };
        let init = handle_in(&msg(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#), false, Mode::Audit, &mut call).unwrap();
        let r = init.get("result").unwrap();
        assert_eq!(r.get("protocolVersion").and_then(Json::as_str), Some(PROTOCOLS[0]), "an unknown version gets the newest we speak");
        assert!(r.get("instructions").and_then(Json::as_str).unwrap().contains("AUDIT mode"));
        let list = handle_in(&msg(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#), false, Mode::Audit, &mut call).unwrap();
        let tools = list.get("result").and_then(|r| r.get("tools")).and_then(Json::as_arr).unwrap().to_vec();
        let names: Vec<&str> = tools.iter().filter_map(|t| t.get("name").and_then(Json::as_str)).collect();
        assert!(names.contains(&"view_plot") && !names.contains(&"create_gate") && !names.contains(&"delete_population"));
        assert!(tools.iter().all(|t| t.get("annotations").and_then(|a| a.get("readOnlyHint")).is_some() && t.get("title").is_some()));
        let refused = handle_in(&msg(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"create_gate","arguments":{}}}"#), false, Mode::Audit, &mut call).unwrap();
        assert_eq!(refused.get("result").and_then(|r| r.get("isError")), Some(&Json::Bool(true)));
        // a required argument missing is named before the app is asked; a misspelt one is pointed out
        let missing = handle_in(&msg(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"run_kinetics","arguments":{}}}"#), false, Mode::Exploratory, &mut call).unwrap();
        assert!(format!("{missing:?}").contains("needs 'channel'"));
        let typo = handle_in(&msg(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_overview","arguments":{"sampel":1}}}"#), false, Mode::Audit, &mut call).unwrap();
        assert!(format!("{typo:?}").contains("Ignored argument 'sampel'"));
        assert_eq!(calls, vec!["get_overview".to_string()], "refused and malformed calls never reach the app");
    }

    #[test]
    fn a_failed_link_is_a_tool_error_not_a_protocol_error() {
        let mut call = |_: &str, _: &Json, _: &mut Ctx| Err::<Reply, String>("StreamFLOW is not open".into());
        let res = handle(&msg(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"undo","arguments":{}}}"#), false, &mut call).unwrap();
        assert_eq!(res.get("result").unwrap().get("isError").and_then(Json::as_bool), Some(true));
        // a name that is not a command never reaches the app (nor any internal command of the window)
        let res = handle(&msg(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"__proposal","arguments":{}}}"#), false, &mut call).unwrap();
        assert!(format!("{res:?}").contains("unknown command '__proposal'"));
    }

    fn reply(text: &str, data: &str) -> Reply {
        Reply { text: text.into(), png_b64: None, is_error: false, data: Json::parse(data).ok() }
    }

    #[test]
    fn a_held_change_waits_for_the_user_and_a_cancelled_or_late_one_is_withdrawn() {
        let held = reply("Held for the user: proposal 3", r#"{"proposal":3,"state":"pending"}"#);
        // the user accepts on the third look
        let mut asked = Vec::new();
        let mut poll = |a: &Json| {
            asked.push(a.write());
            Ok(if asked.len() < 3 { reply("waiting", r#"{"proposal":3,"state":"pending"}"#) } else { reply("The user accepted proposal 3; it ran:\nCells: 812 events", r#"{"proposal":3,"state":"accepted"}"#) })
        };
        let r = Ctx::quiet(None, |c| await_proposal(held.clone(), &mut poll, c, Duration::from_secs(60), Duration::from_millis(1))).unwrap();
        assert!(r.text.contains("812 events"));
        assert!(asked.iter().all(|a| a.contains("\"withdraw\":false")), "{asked:?}");
        // no decision within the limit: withdrawn, and the agent is told nothing changed
        let mut poll = |a: &Json| Ok(if a.write().contains("\"withdraw\":true") { reply("withdrawn", r#"{"proposal":3,"state":"withdrawn"}"#) } else { reply("waiting", r#"{"proposal":3,"state":"pending"}"#) });
        let e = Ctx::quiet(None, |c| await_proposal(held.clone(), &mut poll, c, Duration::from_millis(30), Duration::from_millis(5))).unwrap_err();
        assert!(e.contains("did not decide") && e.contains("nothing was changed"), "{e}");
        // an answer that is not a proposal passes through untouched
        let plain = reply("Cells: 812 events", r#"{"populations":[]}"#);
        assert_eq!(Ctx::quiet(None, |c| await_proposal(plain, &mut |_: &Json| unreachable!(), c, Duration::from_secs(1), Duration::from_millis(1))).unwrap().text, "Cells: 812 events");
        // a cancelled call withdraws its proposal
        let mut withdrew = false;
        let mut poll = |a: &Json| {
            withdrew |= a.write().contains("\"withdraw\":true");
            Ok(reply("withdrawn", r#"{"proposal":3,"state":"withdrawn"}"#))
        };
        let (mut n, mut c) = (|_: &Json| {}, || true);
        let mut ctx = Ctx { client: None, mode: Mode::Propose, headless: false, token: None, last: f64::NEG_INFINITY, notify: &mut n, cancelled: &mut c };
        assert!(await_proposal(held, &mut poll, &mut ctx, Duration::from_secs(60), Duration::from_millis(1)).unwrap_err().contains(CANCELLED));
        assert!(withdrew);
        // propose mode: every command is listed (the changes wait), and only changes are held
        assert!(Mode::Propose.allows("create_gate") && Mode::parse("ask") == Some(Mode::Propose));
        assert!(super::super::modes::held("create_gate") && super::super::modes::held("delete_population") && !super::super::modes::held("view_plot") && !super::super::modes::held("run_clustering"));
    }

    /// Feed `lines` to a session and collect what it sends.
    fn run_session(lines: &[&str], protocol_session: &mut Session, call: &mut CallFn) -> Vec<Json> {
        let (tx, rx) = mpsc::channel();
        for l in lines {
            tx.send(l.to_string()).unwrap();
        }
        drop(tx);
        let mut sent = Vec::new();
        serve_on(&rx, &mut |m| sent.push(m.clone()), protocol_session, call);
        sent
    }

    #[test]
    fn tables_come_as_structured_content_from_protocol_2025_06_18_and_the_client_is_passed_on() {
        let mut clients = Vec::new();
        let mut call = |_: &str, _: &Json, ctx: &mut Ctx| {
            clients.push(ctx.client.clone());
            Ok(Reply { text: "2 samples".into(), png_b64: None, is_error: false, data: Some(Json::parse(r#"{"samples":[{"index":0},{"index":1}]}"#).unwrap()) })
        };
        let mut s = Session::new(false, Mode::Exploratory);
        let sent = run_session(
            &[
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"claude-code","version":"2.1.3\u0007"}}}"#,
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_overview","arguments":{}}}"#,
            ],
            &mut s,
            &mut call,
        );
        let r = sent[1].get("result").unwrap();
        assert_eq!(r.get("structuredContent").and_then(|d| d.get("samples")).and_then(Json::as_arr).map(|a| a.len()), Some(2));
        assert_eq!(r.get("content").and_then(Json::as_arr).unwrap()[0].get("text").and_then(Json::as_str), Some("2 samples"), "the text stays the answer");
        assert_eq!(s.client.as_deref(), Some("claude-code 2.1.3"), "control characters dropped");
        // an older protocol has no structuredContent
        let mut old = Session::new(false, Mode::Exploratory);
        let sent = run_session(
            &[r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"cursor"}}}"#, r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_overview","arguments":{}}}"#],
            &mut old,
            &mut call,
        );
        assert!(sent[1].get("result").unwrap().get("structuredContent").is_none());
        drop(call);
        assert_eq!(clients, vec![Some("claude-code 2.1.3".to_string()), Some("cursor".to_string())]);
    }

    #[test]
    fn waiting_for_a_job_reports_progress_and_a_cancelled_wait_gets_no_answer() {
        let polls = std::cell::Cell::new(0);
        let called = RefCell::new(Vec::<String>::new());
        let mut call = |name: &str, _: &Json, _: &mut Ctx| {
            called.borrow_mut().push(name.to_string());
            if name == "job_status" {
                polls.set(polls.get() + 1);
                let running = polls.get() <= 3;
                return Ok(Reply { text: if running { "running: UMAP 2s".into() } else { "done. Map: UMAP".into() }, png_b64: None, is_error: false, data: None });
            }
            Ok(Reply { text: "ok".into(), png_b64: None, is_error: false, data: None })
        };
        let mut s = Session::new(true, Mode::Exploratory);
        let sent = run_session(&[r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"wait_for_job","arguments":{},"_meta":{"progressToken":"tok"}}}"#], &mut s, &mut call);
        let progress: Vec<&Json> = sent.iter().filter(|m| m.get("method").and_then(Json::as_str) == Some("notifications/progress")).collect();
        assert_eq!(progress.len(), 3, "one notification per running poll: {sent:?}");
        assert!(progress.iter().all(|p| p.get("params").and_then(|q| q.get("progressToken")).and_then(Json::as_str) == Some("tok")));
        let values: Vec<f64> = progress.iter().filter_map(|p| p.get("params").and_then(|q| q.get("progress")).and_then(Json::as_f64)).collect();
        assert!(values.windows(2).all(|w| w[1] > w[0]), "progress grows: {values:?}");
        let last = sent.last().unwrap();
        assert_eq!(last.get("id"), Some(&Json::num(4.0)));
        assert!(format!("{last:?}").contains("done. Map: UMAP"));
        // never done: the client cancels the wait; a request queued behind it and cancelled is never run
        polls.set(-1000);
        called.borrow_mut().clear();
        let sent = run_session(
            &[
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"wait_for_job","arguments":{}}}"#,
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"get_overview","arguments":{}}}"#,
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":6,"reason":"user stopped"}}"#,
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":5,"reason":"user stopped"}}"#,
                r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#,
            ],
            &mut s,
            &mut call,
        );
        let ids: Vec<Option<&Json>> = sent.iter().map(|m| m.get("id")).collect();
        assert_eq!(ids, vec![Some(&Json::num(7.0))], "only the ping is answered: {sent:?}");
        assert!(called.borrow().iter().all(|c| c == "job_status"), "the cancelled get_overview never ran: {called:?}");
    }
}
