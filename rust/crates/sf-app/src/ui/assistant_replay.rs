//! The app side of replaying an analysis (plan E4, [`crate::assist::replay`]): every agent command is kept as a step
//! with its full arguments; `read_analysis_steps` reads the steps of a saved log or workspace; `replay_analysis` runs
//! them here when there is no window (`streamflow run`, a headless session). With a window, the agent's MCP server
//! runs the replay itself, step by step through the window, so the window keeps drawing while maps are computed.

use super::App;
use crate::assist::replay::{self, Step};
use crate::assist::ToolOutput;
use sf_core::json::Json;

type R<T> = Result<T, String>;

impl App {
    /// Keep an agent command as a step for replay_analysis (the full arguments, as checked).
    pub(crate) fn record_step(&mut self, name: &str, input: &Json, out: &ToolOutput) {
        if !replay::recorded(name) {
            return;
        }
        let first = out.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(200).collect();
        self.ai.steps.push(Step { tool: name.to_string(), args: input.clone(), ok: !out.is_error, first, time: super::agent_dock::clock() });
        if self.ai.steps.len() > 5000 {
            self.ai.steps.drain(..1000);
        }
    }

    /// The steps as saved in a workspace file.
    pub(crate) fn steps_json(&self) -> Json {
        Json::Arr(self.ai.steps.iter().map(Step::to_json).collect())
    }

    /// Steps from a workspace file being opened.
    pub(crate) fn restore_steps(&mut self, doc: &Json) {
        self.ai.steps = doc.get("agent_steps").and_then(Json::as_arr).map(|a| a.iter().filter_map(Step::from_json).collect()).unwrap_or_default();
    }

    fn steps_at(&self, input: &Json) -> R<(String, Vec<Step>)> {
        let path = input.get("path").and_then(Json::as_str).ok_or("'path' is required: a saved Analysis Log (.md/.txt) or workspace (.sfw)")?;
        let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {path}: {e}"))?;
        Ok((path.to_string(), replay::steps_from_text(&text)?))
    }

    pub(super) fn t_read_steps(&mut self, input: &Json) -> R<ToolOutput> {
        let (path, steps) = self.steps_at(input)?;
        let mut t = format!("{} agent step(s) in {path}:\n", steps.len());
        for (i, s) in steps.iter().enumerate() {
            let args = s.args.write();
            let args = if args.chars().count() > 200 { format!("{}…", args.chars().take(200).collect::<String>()) } else { args };
            t.push_str(&format!("  {:>3}. {} {}{} {args}\n", i + 1, s.time, s.tool, if s.ok { "" } else { " (FAILED then)" }));
        }
        Ok(ToolOutput::ok(t.trim_end()).with_data(Json::obj().with("path", Json::Str(path)).with("steps", Json::Arr(steps.iter().map(Step::to_json).collect()))))
    }

    /// `replay_analysis` without a window: the steps run here, one after another, each job waited for in place.
    pub(super) fn t_replay(&mut self, input: &Json) -> R<ToolOutput> {
        if !self.ai.headless {
            return Err("replay_analysis runs through the agent's MCP server when the window is open (it waits for each map there); call it as an MCP tool".into());
        }
        let (path, steps) = self.steps_at(input)?;
        if let Some(files) = input.get("files").filter(|f| !matches!(f, Json::Null)) {
            if !self.session.samples().is_empty() {
                return Err("replay_analysis with 'files' needs an empty workspace (the steps' sample numbers count from the first file): save_workspace, new_workspace, then replay".into());
            }
            let opened = self.run_tool("open_files", &Json::obj().with("paths", files.clone()));
            if opened.is_error {
                return Err(format!("could not open the files to replay on: {}", opened.text));
            }
        }
        let o = replay::Options {
            include_reads: input.get("include_reads").and_then(Json::as_bool).unwrap_or(false),
            keep_going: input.get("keep_going").and_then(Json::as_bool).unwrap_or(false),
            mode: self.agent.mode.unwrap_or_default(),
        };
        let rep = replay::run(
            &path,
            &steps,
            &o,
            &mut |t, a| {
                let out = self.run_tool(t, a);
                Ok(crate::assist::bridge::Reply { text: out.text, png_b64: None, is_error: out.is_error, data: out.data })
            },
            &mut |_, _, _| true,
            &mut || {
                std::thread::sleep(std::time::Duration::from_millis(100));
                true
            },
        );
        let out = ToolOutput { text: rep.text(), png: None, is_error: rep.failed(), data: Some(rep.data()) };
        Ok(out)
    }

    /// The steps block for the end of a saved Analysis Log ("" when no agent worked).
    pub(super) fn steps_log_block(&self) -> String {
        if self.ai.steps.is_empty() {
            String::new()
        } else {
            replay::steps_block(&self.ai.steps)
        }
    }
}
