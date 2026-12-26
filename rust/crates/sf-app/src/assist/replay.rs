//! Replay a saved analysis on other data (plan E4): `replay_analysis` over MCP and `streamflow run --steps`.
//!
//! Every agent command the app runs is kept as a step with its full arguments (`App::record_step`). The steps go into
//! the saved Analysis Log (`save_analysis_log`, a fenced block marked `streamflow-steps` at its end) and into the
//! workspace file. Replaying runs them again, in order, on the data that is open now: the gates, markers,
//! compensation, maps and clusters of the earlier analysis, made again on these samples. Each step's first line of
//! answer then and now is listed side by side, so a gate that now holds a very different share stands out.
//!
//! What is not replayed, and why (each is named in the report): steps that failed the first time; steps that write
//! files (they would write over the earlier analysis's results); steps that open or close data (the data to replay
//! on is the data open now); and, unless asked for, steps that only look. Sample numbers refer to the samples in the
//! order they were opened, so the new data must be opened in the same order. A background job a step starts (a map,
//! a clustering) is waited for before the next step.

use super::bridge::Reply;
use super::modes::{kind, Kind, Mode};
use sf_core::json::Json;
use std::time::{Duration, Instant};

/// The marker of the steps block in a saved Analysis Log.
pub const FENCE: &str = "```json streamflow-steps";

/// One agent command of an earlier analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub tool: String,
    pub args: Json,
    /// It succeeded when it was first run.
    pub ok: bool,
    /// The first line of its answer then.
    pub first: String,
    pub time: String,
}

impl Step {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("time", Json::Str(self.time.clone()))
            .with("tool", Json::Str(self.tool.clone()))
            .with("args", self.args.clone())
            .with("ok", Json::Bool(self.ok))
            .with("first", Json::Str(self.first.clone()))
    }

    pub fn from_json(j: &Json) -> Option<Step> {
        Some(Step {
            tool: j.get("tool")?.as_str()?.to_string(),
            args: j.get("args").cloned().unwrap_or_else(Json::obj),
            ok: j.get("ok").and_then(Json::as_bool).unwrap_or(true),
            first: j.get("first").and_then(Json::as_str).unwrap_or("").to_string(),
            time: j.get("time").and_then(Json::as_str).unwrap_or("").to_string(),
        })
    }
}

/// Commands that are never kept as steps: waiting, asking for a job's state, the log itself, the folder list, the
/// window picture, and the replay commands (their own steps are kept one by one as they run).
pub fn recorded(tool: &str) -> bool {
    !matches!(tool, "job_status" | "wait_for_job" | "save_analysis_log" | "agent_folders" | "screenshot" | "read_analysis_steps" | "replay_analysis")
}

/// The steps block written at the end of a saved Analysis Log.
pub fn steps_block(steps: &[Step]) -> String {
    let mut s = format!("\nAgent steps, for replay_analysis or `streamflow run --steps` ({} steps; sample numbers are in the order the files were opened):\n{FENCE}\n[\n", steps.len());
    for (i, st) in steps.iter().enumerate() {
        s.push_str(&st.to_json().write());
        s.push_str(if i + 1 < steps.len() { ",\n" } else { "\n" });
    }
    s.push_str("]\n```\n");
    s
}

/// The steps in a saved Analysis Log (its `streamflow-steps` block) or a workspace file (`agent_steps`).
pub fn steps_from_text(text: &str) -> Result<Vec<Step>, String> {
    let list = if let Some(at) = text.find(FENCE) {
        let body = &text[at + FENCE.len()..];
        let end = body.find("```").ok_or("the steps block of this log has no end (```)")?;
        Json::parse(body[..end].trim()).map_err(|e| format!("the steps block of this log is not valid JSON: {e}"))?
    } else if let Ok(doc) = Json::parse(text.trim()) {
        doc.get("agent_steps").cloned().ok_or("this workspace has no agent steps (it was saved before steps were kept, or no agent worked on it)")?
    } else {
        return Err("no agent steps found: give an Analysis Log saved by save_analysis_log (.md or .txt) or a workspace (.sfw)".into());
    };
    let arr = list.as_arr().ok_or("the agent steps are not a list")?;
    arr.iter().enumerate().map(|(i, j)| Step::from_json(j).ok_or_else(|| format!("step {} has no command name", i + 1))).collect()
}

/// What to replay.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Also run the steps that only looked (their answers are compared too).
    pub include_reads: bool,
    /// Go on after a step fails (default: stop there, so later steps are not built on a missing gate).
    pub keep_going: bool,
    /// The session's mode: a step it does not allow is skipped and named.
    pub mode: Mode,
}

/// Why a step was not run, or `None` to run it.
pub fn skip_reason(st: &Step, o: &Options) -> Option<String> {
    if !st.ok {
        return Some("it failed when it was first run".into());
    }
    if matches!(st.tool.as_str(), "open_files" | "open_workspace" | "new_workspace") {
        return Some("it opened or closed data; the replay runs on the data open now".into());
    }
    if st.tool == "replay_analysis" {
        return Some("it replayed another log; replay that log itself (one that named itself would never end)".into());
    }
    if !super::tools::names().contains(&st.tool) {
        return Some(format!("'{}' is not a command of this StreamFLOW", st.tool));
    }
    match kind(&st.tool) {
        Kind::Files => return Some("it wrote a file; replaying it would write over the earlier analysis's results".into()),
        Kind::Read if !o.include_reads => return Some("it only looked (include_reads runs these too)".into()),
        _ => {}
    }
    // the session's mode still holds inside a replay; reproducible sessions exist to replay approved work
    if o.mode != Mode::Reproducible && !o.mode.allows(&st.tool) {
        return Some(format!("this {} session does not allow it", o.mode.label()));
    }
    None
}

/// One step's outcome.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub n: usize,
    pub tool: String,
    /// "ran", "error", "skipped" or "not reached".
    pub status: &'static str,
    pub before: String,
    pub now: String,
}

/// The replay's report.
#[derive(Debug, Clone)]
pub struct Report {
    pub source: String,
    pub outcomes: Vec<Outcome>,
    pub cancelled: bool,
}

impl Report {
    pub fn count(&self, status: &str) -> usize {
        self.outcomes.iter().filter(|o| o.status == status).count()
    }

    pub fn failed(&self) -> bool {
        self.count("error") > 0 || self.cancelled
    }

    pub fn text(&self) -> String {
        let mut t = format!(
            "Replayed {} of {} steps from {}{}: {} ran, {} failed, {} skipped{}.\n",
            self.count("ran") + self.count("error"),
            self.outcomes.len(),
            self.source,
            if self.cancelled { " (cancelled)" } else { "" },
            self.count("ran"),
            self.count("error"),
            self.count("skipped"),
            match self.count("not reached") {
                0 => String::new(),
                k => format!(", {k} not reached (stopped at the failure; keep_going runs on)"),
            }
        );
        for o in &self.outcomes {
            match o.status {
                "skipped" => t.push_str(&format!("  {:>3}. {} — skipped: {}\n", o.n, o.tool, o.now)),
                "not reached" => t.push_str(&format!("  {:>3}. {} — not reached\n", o.n, o.tool)),
                s => {
                    t.push_str(&format!("  {:>3}. {}{}\n", o.n, o.tool, if s == "error" { " — FAILED" } else { "" }));
                    if !o.before.is_empty() {
                        t.push_str(&format!("       then: {}\n", o.before));
                    }
                    t.push_str(&format!("       now:  {}\n", o.now));
                }
            }
        }
        t
    }

    pub fn data(&self) -> Json {
        let steps = self
            .outcomes
            .iter()
            .map(|o| Json::obj().with("n", Json::num(o.n as f64)).with("tool", Json::Str(o.tool.clone())).with("status", Json::Str(o.status.into())).with("then", Json::Str(o.before.clone())).with("now", Json::Str(o.now.clone())))
            .collect();
        Json::obj()
            .with("source", Json::Str(self.source.clone()))
            .with("ran", Json::num(self.count("ran") as f64))
            .with("failed", Json::num(self.count("error") as f64))
            .with("skipped", Json::num(self.count("skipped") as f64))
            .with("cancelled", Json::Bool(self.cancelled))
            .with("steps", Json::Arr(steps))
    }
}

fn first_line(s: &str) -> String {
    let l = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if l.chars().count() > 200 {
        format!("{}…", l.chars().take(200).collect::<String>())
    } else {
        l.to_string()
    }
}

/// Run `steps` through `call`, waiting for background jobs after each step that starts one. `tick(i, n, tool)` is
/// told before each step and returns false to stop (a cancelled call). `pause` waits between job polls.
pub fn run(source: &str, steps: &[Step], o: &Options, call: &mut dyn FnMut(&str, &Json) -> Result<Reply, String>, tick: &mut dyn FnMut(usize, usize, &str) -> bool, pause: &mut dyn FnMut() -> bool) -> Report {
    let mut rep = Report { source: source.to_string(), outcomes: Vec::new(), cancelled: false };
    let mut stopped = false;
    for (i, st) in steps.iter().enumerate() {
        let n = i + 1;
        let mut out = Outcome { n, tool: st.tool.clone(), status: "skipped", before: st.first.clone(), now: String::new() };
        if stopped {
            out.status = "not reached";
            rep.outcomes.push(out);
            continue;
        }
        if let Some(why) = skip_reason(st, o) {
            out.now = why;
            rep.outcomes.push(out);
            continue;
        }
        if !tick(n, steps.len(), &st.tool) {
            rep.cancelled = true;
            stopped = true;
            out.status = "not reached";
            rep.outcomes.push(out);
            continue;
        }
        let r = call(&st.tool, &st.args);
        let (ok, text) = match r {
            Ok(r) => (!r.is_error, r.text),
            Err(e) => (false, e),
        };
        out.status = if ok { "ran" } else { "error" };
        out.now = first_line(&text);
        // a map or clustering runs in the background: the next step may need it
        if ok && kind(&st.tool) == Kind::Compute {
            let t0 = Instant::now();
            loop {
                match call("job_status", &Json::obj()) {
                    Ok(s) if !s.is_error && s.text.starts_with("running") && t0.elapsed() < Duration::from_secs(3600) => {
                        if !pause() {
                            rep.cancelled = true;
                            break;
                        }
                    }
                    Ok(s) => {
                        if !s.text.starts_with("running") && s.text.len() > 6 {
                            out.now = format!("{} | job: {}", out.now, first_line(&s.text));
                        }
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        if !ok && !o.keep_going {
            stopped = true;
        }
        if rep.cancelled {
            stopped = true;
        }
        rep.outcomes.push(out);
    }
    rep
}

/// `replay_analysis` in the MCP server: read the steps through the app (`read_analysis_steps`, which checks the
/// folders), then replay them, telling the client which step runs and stopping when it cancels.
pub fn replay_tool(args: &Json, call: &mut super::mcp::CallFn, ctx: &mut super::mcp::Ctx) -> Result<Reply, String> {
    let path = args.get("path").and_then(Json::as_str).ok_or("replay_analysis needs 'path': a saved Analysis Log (.md/.txt) or workspace (.sfw)")?;
    let read = call("read_analysis_steps", &Json::obj().with("path", Json::Str(path.to_string())), ctx)?;
    if read.is_error {
        return Ok(read);
    }
    let steps: Vec<Step> = read.data.as_ref().and_then(|d| d.get("steps")).and_then(Json::as_arr).map(|a| a.iter().filter_map(Step::from_json).collect()).ok_or("read_analysis_steps gave no steps")?;
    if let Some(files) = args.get("files").filter(|f| !matches!(f, Json::Null)) {
        // sample numbers in the steps count from the first file: the new files must be the only ones open
        let open = call("get_overview", &Json::obj(), ctx)?;
        if !open.is_error {
            return Err("replay_analysis with 'files' needs an empty workspace (the steps' sample numbers count from the first file): save_workspace, new_workspace, then replay; or open the files yourself and replay without 'files'".into());
        }
        let opened = call("open_files", &Json::obj().with("paths", files.clone()), ctx)?;
        if opened.is_error {
            return Ok(Reply { text: format!("replay_analysis could not open the files to replay on: {}", opened.text), ..opened });
        }
    }
    let o = Options { include_reads: args.get("include_reads").and_then(Json::as_bool).unwrap_or(false), keep_going: args.get("keep_going").and_then(Json::as_bool).unwrap_or(false), mode: ctx.mode };
    let headless = ctx.headless;
    let cell = std::cell::RefCell::new(ctx);
    let rep = run(
        path,
        &steps,
        &o,
        &mut |t, a| {
            let mut c = cell.borrow_mut();
            call(t, a, &mut c)
        },
        &mut |i, n, tool| {
            let mut c = cell.borrow_mut();
            c.progress(i as f64, Some(n as f64), &format!("step {i} of {n}: {tool}"));
            !c.cancelled()
        },
        &mut || !cell.borrow_mut().sleep(Duration::from_millis(if headless { 200 } else { 1000 })),
    );
    Ok(Reply { text: rep.text(), png_b64: None, is_error: rep.failed(), data: Some(rep.data()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replay_never_starts_another_one() {
        for mode in [Mode::Exploratory, Mode::Reproducible] {
            let o = Options { include_reads: true, mode, keep_going: false };
            assert!(skip_reason(&step("replay_analysis", r#"{"path":"C:/log.md"}"#, true), &o).unwrap().contains("never end"));
        }
    }

    fn step(tool: &str, args: &str, ok: bool) -> Step {
        Step { tool: tool.into(), args: Json::parse(args).unwrap(), ok, first: format!("{tool} then"), time: "10:00:00".into() }
    }

    #[test]
    fn steps_survive_the_log_and_the_replay_skips_what_it_must() {
        let steps = vec![
            step("open_files", r#"{"paths":["C:/a.fcs"]}"#, true),
            step("create_gate", r#"{"parent":[],"name":"Cells"}"#, true),
            step("view_plot", r#"{"population":["Cells"]}"#, true),
            step("create_gate", r#"{"parent":["Cells"],"name":"Bad"}"#, false),
            step("run_clustering", r#"{"method":"kmeans","k":4}"#, true),
            step("export_statistics", r#"{"path":"C:/s.csv"}"#, true),
            step("delete_population", r#"{"population":["Cells","X"]}"#, true),
        ];
        let log = format!("StreamFLOW analysis log\n...methods...\n{}", steps_block(&steps));
        assert_eq!(steps_from_text(&log).unwrap(), steps, "the log carries every step with its full arguments");
        let ws = Json::obj().with("agent_steps", Json::Arr(steps.iter().map(Step::to_json).collect())).write();
        assert_eq!(steps_from_text(&ws).unwrap(), steps);
        assert!(steps_from_text("just text").is_err());
        let mut ran = Vec::new();
        let mut polls = 0;
        let o = Options { include_reads: false, keep_going: false, mode: Mode::Targeted };
        let rep = run(
            "log.md",
            &steps,
            &o,
            &mut |t, a| {
                ran.push((t.to_string(), a.write()));
                if t == "job_status" {
                    polls += 1;
                    return Ok(Reply { text: if polls < 3 { "running: k-means 1s".into() } else { "done. 4 clusters from k-means".into() }, png_b64: None, is_error: false, data: None });
                }
                Ok(Reply { text: format!("{t} now\nmore"), png_b64: None, is_error: false, data: None })
            },
            &mut |_, _, _| true,
            &mut || true,
        );
        let tools: Vec<&str> = ran.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(tools, vec!["create_gate", "run_clustering", "job_status", "job_status", "job_status"], "opening, looking, failed, file and (targeted) removal steps are skipped; the job is waited for");
        assert_eq!(ran[0].1, r#"{"name":"Cells","parent":[]}"#);
        let status: Vec<&str> = rep.outcomes.iter().map(|o| o.status).collect();
        assert_eq!(status, vec!["skipped", "ran", "skipped", "skipped", "ran", "skipped", "skipped"]);
        let t = rep.text();
        assert!(t.contains("then: create_gate then") && t.contains("now:  create_gate now") && t.contains("job: done. 4 clusters"), "{t}");
        assert!(t.contains("this targeted session does not allow it") && t.contains("it wrote a file"), "{t}");
        // a failure stops the replay (later steps would build on what is missing) unless keep_going
        let mut fail = |t: &str, _: &Json| Ok(Reply { text: "no".into(), png_b64: None, is_error: t == "create_gate", data: None });
        let o = Options { include_reads: true, keep_going: false, mode: Mode::Exploratory };
        let rep = run("log.md", &steps, &o, &mut fail, &mut |_, _, _| true, &mut || true);
        assert_eq!(rep.count("error"), 1);
        assert_eq!(rep.count("not reached"), 5);
        assert!(rep.failed());
        // cancelled before a step: nothing more runs
        let rep = run("log.md", &steps, &o, &mut fail, &mut |i, _, _| i < 2, &mut || true);
        assert!(rep.cancelled && rep.count("ran") + rep.count("error") == 0);
    }
}
