//! The command line of the one `streamflow` executable, for agents and scripts:
//!
//! ```text
//! streamflow mcp                         MCP server driving the open window (started by Claude Desktop / Code)
//! streamflow mcp --headless [inputs]     MCP server on its own copy of the data, no window
//! streamflow run [inputs] --cmd NAME [--params JSON] ... [--out result.sfw] [--plots DIR]
//! streamflow commands [--json]           every command with its parameters
//! ```
//!
//! Inputs are `.fcs` files, FlowJo `.wsp` workspaces or StreamFLOW `.sfw` workspaces. Every command is the same one
//! the window runs (`ui::assistant_tools`), so a script gets the same gates and numbers as a click.

use crate::assist::bridge::Reply;
use crate::assist::{base64, mcp, tools};
use crate::ui::App;
use sf_core::json::Json;
use std::path::PathBuf;

const USAGE: &str = "StreamFLOW command line

  streamflow mcp                       MCP server for an AI app, driving the open StreamFLOW window
  streamflow mcp --headless [inputs]   MCP server with no window, on its own copy of the data
  streamflow mcp --when-closed=launch|headless|refuse   what to do when no window is open (default: the F2 setting)
  streamflow mcp --mode=exploratory|targeted|reproducible|audit|propose
                                       what the agent may do: everything (default); no removing work; only apply a
                                       saved template and export; look, recompute and report without changing;
                                       or (propose) hold each change for the user to accept in the window
  streamflow run [inputs] --cmd NAME [--params JSON] ... [--out result.sfw] [--plots DIR]
                                       run commands in order and print what each returns
  streamflow run [inputs] --steps LOG.md [--params JSON] [--out result.sfw]
                                       replay the agent steps of a saved Analysis Log (or .sfw) on these inputs
  streamflow commands [--json]         list every command and its parameters
  streamflow verify CERT.json [--data DIR]
                                       check a certificate (save_certificate): file hashes, then every count
                                       recomputed from the files and the recorded gates; exit 0 only if all match

inputs: .fcs files, FlowJo .wsp or StreamFLOW .sfw workspaces
example:
  streamflow run a.fcs b.fcs --cmd create_gate --params '{\"parent\":[],\"name\":\"Cells\",\"type\":\"rectangle\",\"x_channel\":\"FSC-A\",\"y_channel\":\"SSC-A\",\"x_min\":40000,\"x_max\":220000,\"y_min\":0,\"y_max\":150000,\"apply_to\":\"all_samples\"}' --cmd population_stats --params '{\"populations\":[[\"Cells\"]],\"metrics\":[\"count\",\"pct_parent\"]}' --out gated.sfw";

/// When the GUI build is started from a terminal, print to that terminal (Windows gives a windowed program none).
fn attach_console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process: u32) -> i32;
            fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        }
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        // only when nothing is connected: a pipe from an agent or a redirect to a file is kept as it is
        unsafe {
            if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}

/// Load `.fcs`, `.wsp` and `.sfw` inputs into an app with no window. Returns what went wrong, if anything.
pub fn load_inputs(app: &mut App, inputs: &[PathBuf]) -> Result<(), String> {
    for p in inputs {
        if !p.is_file() {
            return Err(format!("no such file: {}", p.display()));
        }
    }
    let ext = |p: &PathBuf| p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    for w in inputs.iter().filter(|p| ext(p) == "sfw") {
        let before = app.session.samples().len();
        let notes = app.open_workspace_path(w).map_err(|e| format!("{}: {e}", w.display()))?;
        if app.session.samples().len() == before && !notes.is_empty() {
            return Err(format!("{}: none of the workspace's FCS files could be opened ({})", w.display(), notes.join("; ")));
        }
    }
    let fcs: Vec<PathBuf> = inputs.iter().filter(|p| ext(p) != "sfw" && ext(p) != "wsp").cloned().collect();
    if !fcs.is_empty() {
        let before = app.session.samples().len();
        app.load_files(&fcs);
        // a file may hold several samples, so each file is looked for
        let new = &app.session.samples()[before..];
        if new.len() < fcs.len() || fcs.iter().any(|p| !new.iter().any(|s| s.path.as_ref() == Some(p))) {
            return Err(app.status_text().to_string());
        }
    }
    // a workspace that does not import must stop the run: commands on ungated data would give wrong numbers
    for w in inputs.iter().filter(|p| ext(p) == "wsp") {
        let r = app.try_import_flowjo_path(w)?;
        if r.imported.is_empty() {
            return Err(format!("{}: no sample of the workspace could be imported ({})", w.display(), r.summary()));
        }
    }
    Ok(())
}

fn reply_of(out: crate::assist::ToolOutput) -> Reply {
    Reply { text: out.text, png_b64: out.png.as_deref().map(base64), is_error: out.is_error, data: out.data }
}

/// Print; a reader that stops early (`streamflow commands | head`) ends the output, not the program with an error.
fn say(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|_| out.flush());
}

/// `streamflow commands`: the registry as text or JSON.
pub fn commands_text(json: bool) -> String {
    if json {
        return Json::Arr(tools::all()).write();
    }
    let mut out = String::new();
    for t in tools::all() {
        let name = t.get("name").and_then(Json::as_str).unwrap_or("");
        out.push_str(&format!("{name}\n  {}\n", t.get("description").and_then(Json::as_str).unwrap_or("")));
        let schema = t.get("input_schema");
        let required: Vec<&str> = schema.and_then(|s| s.get("required")).and_then(Json::as_arr).map(|a| a.iter().filter_map(Json::as_str).collect()).unwrap_or_default();
        if let Some(props) = schema.and_then(|s| s.get("properties")).and_then(Json::as_obj) {
            for (k, v) in props {
                let ty = v.get("type").and_then(Json::as_str).unwrap_or("");
                out.push_str(&format!("    {k}: {ty}{}{}\n", if required.contains(&k.as_str()) { " (required)" } else { "" }, v.get("description").and_then(Json::as_str).map(|d| format!(" - {d}")).unwrap_or_default()));
            }
        }
    }
    out
}

/// `streamflow run`: the commands in order. Stops at the first error. Returns (printed text, exit code).
pub fn run_commands(app: &mut App, cmds: &[(String, Json)], out: Option<&PathBuf>, plots: Option<&PathBuf>) -> (String, i32) {
    app.set_headless();
    let mut text = String::new();
    for (i, (name, params)) in cmds.iter().enumerate() {
        if tools::WINDOW_ONLY.contains(&name.as_str()) {
            text.push_str(&format!("== {name} ==\nerror: needs the window; not available on the command line\n"));
            return (text, 1);
        }
        let r = app.run_tool(name, params);
        text.push_str(&format!("== {name} ==\n{}{}\n", if r.is_error { "error: " } else { "" }, r.text));
        if let (Some(png), Some(dir)) = (&r.png, plots) {
            let _ = std::fs::create_dir_all(dir);
            let p = dir.join(format!("{:02}-{name}.png", i + 1));
            match std::fs::write(&p, png) {
                Ok(()) => text.push_str(&format!("(picture saved to {})\n", p.display())),
                Err(e) => text.push_str(&format!("(could not save the picture: {e})\n")),
            }
        }
        if r.is_error {
            return (text, 1);
        }
    }
    if let Some(o) = out {
        match app.write_workspace(o) {
            Ok(()) => text.push_str(&format!("Saved {}\n", o.display())),
            Err(e) => {
                text.push_str(&format!("error: {e}\n"));
                return (text, 1);
            }
        }
    }
    (text, 0)
}

/// Parse `run`'s arguments: inputs, then `--cmd NAME [--params JSON]` pairs, `--steps LOG [--params JSON]` (replay an
/// earlier analysis's agent steps: `replay_analysis` with that log), `--out`, `--plots`.
pub fn parse_run(args: &[String]) -> Result<(Vec<PathBuf>, Vec<(String, Json)>, Option<PathBuf>, Option<PathBuf>), String> {
    let (mut inputs, mut cmds, mut out, mut plots) = (Vec::new(), Vec::<(String, Json)>::new(), None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--cmd" => cmds.push((it.next().ok_or("--cmd needs a command name")?.clone(), Json::obj())),
            "--steps" => {
                let log = it.next().ok_or("--steps needs a saved Analysis Log (.md/.txt) or workspace (.sfw)")?;
                cmds.push(("replay_analysis".to_string(), Json::obj().with("path", Json::Str(log.clone()))));
            }
            "--params" => {
                let p = it.next().ok_or("--params needs JSON")?;
                let last = cmds.last_mut().ok_or("--params must follow a --cmd or --steps")?;
                let given = Json::parse(p).map_err(|e| format!("--params for {}: {e}", last.0))?;
                // added to what is already there (--steps' log path stays)
                last.1 = match (std::mem::replace(&mut last.1, Json::Null), given) {
                    (Json::Obj(mut have), Json::Obj(g)) => {
                        for (k, v) in g {
                            have.insert(k, v);
                        }
                        Json::Obj(have)
                    }
                    (_, g) => g,
                };
            }
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a path")?)),
            "--plots" => plots = Some(PathBuf::from(it.next().ok_or("--plots needs a folder")?)),
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            s => inputs.push(PathBuf::from(s)),
        }
    }
    if cmds.is_empty() && out.is_none() {
        return Err("nothing to do: give at least one --cmd".into());
    }
    let names = tools::names();
    if let Some((bad, _)) = cmds.iter().find(|(n, _)| !names.contains(n)) {
        return Err(format!("unknown command '{bad}'; see `streamflow commands`"));
    }
    Ok((inputs, cmds, out, plots))
}

/// Handle a command-line subcommand; `None` means start the window as usual.
pub fn dispatch(args: &[String]) -> Option<i32> {
    let sub = args.get(1).map(String::as_str)?;
    let rest = &args[2.min(args.len())..];
    match sub {
        // `--mcp` is the older spelling
        "mcp" | "--mcp" => {
            // --mode=exploratory|targeted|reproducible|audit (or "--mode audit"): what the session may do
            let mode_arg = rest.iter().enumerate().find_map(|(i, a)| a.strip_prefix("--mode=").map(str::to_string).or_else(|| (a == "--mode").then(|| rest.get(i + 1).cloned().unwrap_or_default())));
            let mode = match mode_arg.as_deref().map(mcp::Mode::parse) {
                None => mcp::Mode::default(),
                Some(Some(m)) => m,
                Some(None) => {
                    attach_console();
                    eprintln!("--mode must be exploratory, targeted, reproducible, audit or propose\n\n{USAGE}");
                    return Some(2);
                }
            };
            // the mode's own words are not input files
            let rest: Vec<String> = rest.iter().enumerate().filter(|&(i, a)| a != "--mode" && !a.starts_with("--mode=") && (i == 0 || rest[i - 1] != "--mode")).map(|(_, a)| a.clone()).collect();
            let rest = &rest[..];
            if rest.iter().any(|a| a == "--headless") {
                if mode == mcp::Mode::Propose {
                    attach_console();
                    eprintln!("--mode=propose holds each change for the user to accept in the StreamFLOW window; a headless session has no window. Use it without --headless.");
                    return Some(2);
                }
                let inputs: Vec<PathBuf> = rest.iter().filter(|a| !a.starts_with("--")).map(PathBuf::from).collect();
                let mut app = App::new();
                app.set_headless();
                if let Err(e) = load_inputs(&mut app, &inputs) {
                    eprintln!("{e}");
                    return Some(2);
                }
                mcp::serve(true, mode, &mut |name, input, ctx| {
                    app.ai.client = ctx.client.clone();
                    Ok(reply_of(app.run_tool(name, input)))
                });
            } else {
                // --when-closed=launch|headless|refuse overrides the setting in the F2 panel
                let when = rest.iter().find_map(|a| a.strip_prefix("--when-closed=")).and_then(crate::assist::WhenClosed::parse).unwrap_or_else(crate::assist::when_closed);
                let mut app: Option<App> = None;
                mcp::run_bridged(when, mode, &mut |name, input, client| {
                    let a = app.get_or_insert_with(|| {
                        let mut a = App::new();
                        a.set_headless();
                        a
                    });
                    a.ai.client = client.map(str::to_string);
                    reply_of(a.run_tool(name, input))
                });
            }
            Some(0)
        }
        "run" => {
            attach_console();
            match parse_run(rest) {
                Err(e) => {
                    eprintln!("{e}\n\n{USAGE}");
                    Some(2)
                }
                Ok((inputs, cmds, out, plots)) => {
                    let mut app = App::new();
                    app.set_headless();
                    // typed in the user's own terminal, not sent by an agent: the agent file rules do not apply
                    app.ai.script = true;
                    if let Err(e) = load_inputs(&mut app, &inputs) {
                        eprintln!("{e}");
                        return Some(2);
                    }
                    let (text, code) = run_commands(&mut app, &cmds, out.as_ref(), plots.as_ref());
                    say(&text);
                    Some(code)
                }
            }
        }
        "verify" => {
            attach_console();
            if rest.last().is_some_and(|a| a == "--data" || a == "--data=") {
                eprintln!("--data needs the folder that holds the FCS files\n\n{USAGE}");
                return Some(2);
            }
            let data = rest.iter().position(|a| a == "--data").and_then(|i| rest.get(i + 1)).map(PathBuf::from).or_else(|| rest.iter().find_map(|a| a.strip_prefix("--data=")).map(PathBuf::from));
            let cert = rest.iter().enumerate().find(|&(i, a)| !a.starts_with("--") && (i == 0 || rest[i - 1] != "--data")).map(|(_, a)| PathBuf::from(a));
            let Some(cert) = cert else {
                eprintln!("verify needs the certificate file

{USAGE}");
                return Some(2);
            };
            let mut app = App::new();
            app.set_headless();
            // typed in the user's own terminal: the agent folder limits do not apply
            app.ai.script = true;
            match app.verify_certificate(&cert, data.as_deref()) {
                Ok(v) => {
                    say(&v.report);
                    Some(if v.ok { 0 } else { 1 })
                }
                Err(e) => {
                    eprintln!("{e}");
                    Some(2)
                }
            }
        }
        "commands" => {
            attach_console();
            say(&commands_text(rest.iter().any(|a| a == "--json")));
            Some(0)
        }
        "help" | "--help" | "-h" => {
            attach_console();
            say(&format!("{USAGE}\n"));
            Some(0)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn run_arguments_pair_each_command_with_its_parameters() {
        let (inputs, cmds, out, plots) = parse_run(&s(&["a.fcs", "b.fcs", "--cmd", "get_overview", "--cmd", "get_gating_tree", "--params", "{\"sample\":1}", "--out", "x.sfw", "--plots", "p"])).unwrap();
        assert_eq!(inputs, vec![PathBuf::from("a.fcs"), PathBuf::from("b.fcs")]);
        assert_eq!(cmds[0], ("get_overview".to_string(), Json::obj()));
        assert_eq!(cmds[1].1.get("sample").and_then(Json::as_f64), Some(1.0));
        assert_eq!((out, plots), (Some(PathBuf::from("x.sfw")), Some(PathBuf::from("p"))));
        assert!(parse_run(&s(&["--params", "{}"])).is_err(), "params before a command");
        assert!(parse_run(&s(&["--cmd", "make_coffee"])).unwrap_err().contains("unknown command"));
        assert!(parse_run(&s(&["--cmd", "undo", "--params", "{bad"])).is_err());
        // --steps replays a saved log; its --params add to the log path
        let (_, cmds, _, _) = parse_run(&s(&["a.fcs", "--steps", "run1.md", "--params", "{\"keep_going\":true}"])).unwrap();
        assert_eq!(cmds[0].0, "replay_analysis");
        assert_eq!(cmds[0].1.write(), r#"{"keep_going":true,"path":"run1.md"}"#);
        assert!(dispatch(&s(&["streamflow", "data.fcs"])).is_none(), "a file argument still opens the window");
    }

    #[test]
    fn a_workspace_that_does_not_import_stops_the_run() {
        let dir = std::env::temp_dir().join(format!("sf-cli-in-{}", crate::assist::bridge::new_token()));
        std::fs::create_dir_all(&dir).unwrap();
        // not a workspace at all
        let junk = dir.join("junk.wsp");
        std::fs::write(&junk, "<NotAWorkspace/>").unwrap();
        let e = load_inputs(&mut App::new(), &[junk]).unwrap_err();
        assert!(e.contains("Could not import"), "{e}");
        // a FlowJo workspace whose FCS files are nowhere: no sample imported, so no gating either
        let empty = dir.join("missing.wsp");
        std::fs::write(&empty, r#"<Workspace><SampleList><Sample><DataSet uri="file:/C:/elsewhere/gone.fcs"/><SampleNode name="gone.fcs" count="1"/></Sample></SampleList></Workspace>"#).unwrap();
        let e = load_inputs(&mut App::new(), &[empty]).unwrap_err();
        assert!(e.contains("no sample") && e.contains("gone.fcs"), "{e}");
        // a StreamFLOW workspace none of whose files can be found
        let sfw = dir.join("w.sfw");
        std::fs::write(&sfw, r#"{"samples":[{"name":"gone.fcs","file":"C:/elsewhere/gone.fcs"}]}"#).unwrap();
        let e = load_inputs(&mut App::new(), &[sfw]).unwrap_err();
        assert!(e.contains("w.sfw"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commands_are_listed_with_their_parameters() {
        let t = commands_text(false);
        assert!(t.contains("create_gate\n") && t.contains("    x_channel: string (required)"), "{t}");
        assert!(Json::parse(&commands_text(true)).unwrap().as_arr().unwrap().len() >= 15);
    }
}
