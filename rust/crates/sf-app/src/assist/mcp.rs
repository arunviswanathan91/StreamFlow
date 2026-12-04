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

use super::bridge::{Client, Reply};
use super::tools::{mcp_tools, GUIDE};
use sf_core::json::Json;
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

const DEFAULT_PROTOCOL: &str = "2025-06-18";

fn result(id: &Json, r: Json) -> Json {
    Json::obj().with("jsonrpc", Json::Str("2.0".into())).with("id", id.clone()).with("result", r)
}

fn error(id: &Json, code: f64, message: &str) -> Json {
    Json::obj().with("jsonrpc", Json::Str("2.0".into())).with("id", id.clone()).with("error", Json::obj().with("code", Json::num(code)).with("message", Json::Str(message.into())))
}

/// Answer one JSON-RPC message; `None` for notifications. `call` runs a command.
pub fn handle(msg: &Json, headless: bool, call: &mut dyn FnMut(&str, &Json) -> Result<Reply, String>) -> Option<Json> {
    let id = msg.get("id")?.clone(); // no id: a notification (initialized, cancelled, ...), nothing to answer
    let method = msg.get("method").and_then(Json::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(Json::obj);
    Some(match method {
        "initialize" => {
            let version = params.get("protocolVersion").and_then(Json::as_str).unwrap_or(DEFAULT_PROTOCOL);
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
                    .with("instructions", Json::Str(format!("{GUIDE}\n{mode}"))),
            )
        }
        "ping" => result(&id, Json::obj()),
        "tools/list" => result(&id, Json::obj().with("tools", Json::Arr(mcp_tools(headless)))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Json::as_str) else { return Some(error(&id, -32602.0, "tools/call needs a name")) };
            let args = params.get("arguments").cloned().unwrap_or_else(Json::obj);
            let (content, is_error) = match call(name, &args) {
                Ok(r) => {
                    let mut c = vec![Json::obj().with("type", Json::Str("text".into())).with("text", Json::Str(r.text))];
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
pub fn serve(headless: bool, call: &mut dyn FnMut(&str, &Json) -> Result<Reply, String>) {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match Json::parse(line.trim()) {
            Ok(msg) => handle(&msg, headless, call),
            Err(e) => Some(error(&Json::Null, -32700.0, &format!("parse error: {e}"))),
        };
        if let Some(r) = reply {
            if writeln!(out, "{}", r.write()).and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
}

/// Connect to the open app, or start one (no files) and wait up to 45 s for its link.
fn connect_or_start() -> Result<Client, String> {
    if let Ok(c) = Client::connect(None) {
        return Ok(c);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    // the app must not hold the MCP client's pipes
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    cmd.spawn().map_err(|e| format!("could not start StreamFLOW: {e}"))?;
    let t0 = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        match Client::connect(None) {
            Ok(c) => return Ok(c),
            Err(e) if t0.elapsed() > Duration::from_secs(45) => return Err(format!("started StreamFLOW but could not reach it: {e}")),
            Err(_) => {}
        }
    }
}

/// `streamflow mcp`: serve, forwarding every command to the open window.
pub fn run_bridged() {
    let mut link: Option<Client> = None;
    let mut call = |name: &str, args: &Json| -> Result<Reply, String> {
        // one retry: the app may have been closed and reopened since the last call
        for attempt in 0..2 {
            if link.is_none() {
                link = Some(connect_or_start()?);
            }
            match link.as_mut().unwrap().call(name, args) {
                Ok(r) => return Ok(r),
                Err(e) if attempt == 1 => return Err(e),
                Err(_) => link = None,
            }
        }
        unreachable!()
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
    serve(false, &mut call);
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
    fn a_failed_link_is_a_tool_error_not_a_protocol_error() {
        let mut call = |_: &str, _: &Json| Err::<Reply, String>("StreamFLOW is not open".into());
        let res = handle(&msg(r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"undo","arguments":{}}}"#), false, &mut call).unwrap();
        assert_eq!(res.get("result").unwrap().get("isError").and_then(Json::as_bool), Some(true));
    }
}
