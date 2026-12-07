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

use super::bridge::{Client, LinkError, Reply};
use super::WhenClosed;
pub use super::modes::Mode;
use super::tools::{mcp_tools_for, GUIDE};
use sf_core::json::Json;
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

/// Protocol versions this server speaks, newest first; a client asking for another gets the newest.
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

fn result(id: &Json, r: Json) -> Json {
    Json::obj().with("jsonrpc", Json::Str("2.0".into())).with("id", id.clone()).with("result", r)
}

fn error(id: &Json, code: f64, message: &str) -> Json {
    Json::obj().with("jsonrpc", Json::Str("2.0".into())).with("id", id.clone()).with("error", Json::obj().with("code", Json::num(code)).with("message", Json::Str(message.into())))
}

/// Answer one JSON-RPC message; `None` for notifications. `call` runs a command.
pub fn handle(msg: &Json, headless: bool, call: &mut dyn FnMut(&str, &Json) -> Result<Reply, String>) -> Option<Json> {
    handle_in(msg, headless, Mode::Exploratory, call)
}

/// [`handle`] for a session in an autonomy `mode`: commands outside it are neither listed nor run.
pub fn handle_in(msg: &Json, headless: bool, session_mode: Mode, call: &mut dyn FnMut(&str, &Json) -> Result<Reply, String>) -> Option<Json> {
    let id = msg.get("id")?.clone(); // no id: a notification (initialized, cancelled, ...), nothing to answer
    let method = msg.get("method").and_then(Json::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(Json::obj);
    Some(match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Json::as_str).unwrap_or(PROTOCOLS[0]);
            let version = PROTOCOLS.iter().find(|v| **v == asked).copied().unwrap_or(PROTOCOLS[0]);
            let mode = if headless {
                "This is a headless session: there is no window; load data with open_files or open_workspace and save with save_workspace."
            } else {
                "You are driving the StreamFLOW window the user has open; they see each change and can undo it."
            };
            result(
                &id,
                Json::obj()
                    .with("protocolVersion", Json::Str(version.into()))
                    .with("capabilities", Json::obj().with("tools", Json::obj()))
                    .with("serverInfo", Json::obj().with("name", Json::Str("streamflow".into())).with("version", Json::Str(env!("CARGO_PKG_VERSION").into())))
                    .with("instructions", Json::Str(format!("{GUIDE}\n{mode}{}{}", if session_mode == Mode::Exploratory { "" } else { "\n" }, session_mode.instructions()))),
            )
        }
        "ping" => result(&id, Json::obj()),
        "tools/list" => result(&id, Json::obj().with("tools", Json::Arr(mcp_tools_for(headless, session_mode)))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Json::as_str) else { return Some(error(&id, -32602.0, "tools/call needs a name")) };
            let args = params.get("arguments").cloned().unwrap_or_else(Json::obj);
            let text_result = |t: String| result(&id, Json::obj().with("content", Json::Arr(vec![Json::obj().with("type", Json::Str("text".into())).with("text", Json::Str(t))])).with("isError", Json::Bool(true)));
            if !session_mode.allows(name) {
                return Some(text_result(format!("{name} is not available in this {} session. {}", session_mode.label(), session_mode.instructions())));
            }
            let schema = super::tools::schema(name);
            if let Some(problem) = super::modes::check_arguments(name, schema.as_ref(), &args) {
                return Some(text_result(problem));
            }
            let unknown = super::modes::unknown_arguments(schema.as_ref(), &args);
            let (content, is_error) = match call(name, &args) {
                Ok(r) => {
                    let mut text = r.text;
                    if !unknown.is_empty() {
                        text = format!("(Ignored argument{} {}: {name} does not take {}.)\n{text}", if unknown.len() == 1 { "" } else { "s" }, unknown.iter().map(|u| format!("'{u}'")).collect::<Vec<_>>().join(", "), if unknown.len() == 1 { "it" } else { "them" });
                    }
                    let mut c = vec![Json::obj().with("type", Json::Str("text".into())).with("text", Json::Str(text))];
                    if let Some(png) = r.png_b64 {
                        c.push(Json::obj().with("type", Json::Str("image".into())).with("data", Json::Str(png)).with("mimeType", Json::Str("image/png".into())));
                    }
                    (c, r.is_error)
                }
                Err(e) => (vec![Json::obj().with("type", Json::Str("text".into())).with("text", Json::Str(e))], true),
            };
            result(&id, Json::obj().with("content", Json::Arr(content)).with("isError", Json::Bool(is_error)))
        }
        _ => error(&id, -32601.0, &format!("unknown method '{method}'")),
    })
}

/// Serve MCP on stdin/stdout until stdin closes.
pub fn serve(headless: bool, mode: Mode, call: &mut dyn FnMut(&str, &Json) -> Result<Reply, String>) {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match Json::parse(line.trim()) {
            Ok(msg) => handle_in(&msg, headless, mode, call),
            Err(e) => Some(error(&Json::Null, -32700.0, &format!("parse error: {e}"))),
        };
        if let Some(r) = reply {
            if writeln!(out, "{}", r.write()).and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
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
pub fn run_bridged(when: WhenClosed, mode: Mode, headless: &mut dyn FnMut(&str, &Json) -> Reply) {
    let mut windowless = false;
    // the window this session works in (MR07-4)
    let mut pin: Option<super::bridge::Pin> = None;
    let mut call = |name: &str, args: &Json| -> Result<Reply, String> {
        if windowless {
            return Ok(headless(name, args));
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
                            let mut r = headless(name, args);
                            r.text = format!("(No StreamFLOW window is open, so this session works without one: load data with open_files or open_workspace and save with save_workspace.)\n{}", r.text);
                            return Ok(r);
                        }
                        WhenClosed::Refuse => return Err(format!("{e}. Open StreamFLOW, or change \"When StreamFLOW is closed\" in its AI agent panel (F2).")),
                    }
                }
            };
            client.mode = Some(mode);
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
    // wait_for_job waits HERE, asking the window every second, so the window keeps drawing meanwhile
    let mut call = |name: &str, args: &Json| -> Result<Reply, String> {
        if name != "wait_for_job" {
            return call(name, args);
        }
        let max = args.get("max_seconds").and_then(Json::as_f64).unwrap_or(crate::ui::MAX_WAIT_S).clamp(0.0, crate::ui::MAX_WAIT_S);
        let t0 = Instant::now();
        loop {
            let r = call("job_status", &Json::obj())?;
            if r.is_error || !r.text.starts_with("running") || t0.elapsed().as_secs_f64() >= max {
                return Ok(r);
            }
            std::thread::sleep(Duration::from_millis(1000));
        }
    };
    serve(false, mode, &mut call);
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
        let mut call = |n: &str, a: &Json| {
            calls.push((n.to_string(), a.write()));
            Ok(Reply { text: "12 events".into(), png_b64: Some("AQID".into()), is_error: false })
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
        let mut call = |name: &str, _a: &Json| -> Result<Reply, String> {
            calls.push(name.to_string());
            Ok(Reply { text: "ok".into(), png_b64: None, is_error: false })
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
        let mut call = |_: &str, _: &Json| Err::<Reply, String>("StreamFLOW is not open".into());
        let res = handle(&msg(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"undo","arguments":{}}}"#), false, &mut call).unwrap();
        assert_eq!(res.get("result").unwrap().get("isError").and_then(Json::as_bool), Some(true));
    }
}
