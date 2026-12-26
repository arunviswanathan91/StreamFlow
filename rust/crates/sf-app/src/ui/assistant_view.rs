//! Connect an AI (View ▸ Connect an AI agent, F2): the switch that lets AI clients (Claude Desktop, Claude Code, or
//! any MCP client) use this open window, the lines to paste into them, and what agents have done so far. The app
//! itself never calls an AI. Commands arriving over the link run here, on the UI thread, once per frame.

use super::{theme, App};
use crate::assist::bridge::Server;
use crate::assist::clients::{self, Client, Dirs, Entry};
use crate::assist::{channel, Hub, Inbox, ToolOutput};
use eframe::egui::{self, RichText};
use std::sync::mpsc;

/// One command an agent ran, for the panel's activity list.
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub command: String,
    pub input: String,
    pub result: String,
    pub is_error: bool,
    /// Step number, counted from 1 over the session (stays when old steps are dropped from the list).
    pub n: usize,
    /// Local time it ran, "HH:MM:SS".
    pub time: String,
    pub kind: crate::assist::modes::Kind,
    /// The session's undo step number just before it ran: undo steps newer than this are its own.
    pub seq_before: u64,
    /// `(sample, undo steps)` it made on each sample it changed.
    pub touched: Vec<(usize, usize)>,
    /// Taken back from the Activity tab (Restore puts it back).
    pub undone: bool,
}

pub struct State {
    pub open: bool,
    hub: Hub,
    inbox: Inbox,
    server: Option<Server>,
    server_error: Option<String>,
    pub enabled: bool,
    started: bool,
    /// A screenshot command waiting for the frame to be captured.
    shot: Option<(mpsc::Sender<ToolOutput>, u32)>,
    pub activity: Vec<Activity>,
    /// The AI apps on this computer and whether each has StreamFLOW, read when the panel opens.
    apps: Option<Vec<AppRow>>,
    /// What the last Add / Remove did.
    app_msg: Option<(String, bool)>,
    /// No window: `streamflow mcp --headless` and `streamflow run`. Waits for jobs happen in place.
    pub headless: bool,
    /// What the last background job (map, clustering) reported when it finished.
    pub job_note: Option<String>,
    /// Where agents may read and write; read from the settings on first use (tests: anywhere unless set).
    pub folders: Option<crate::assist::folders::Folders>,
    /// Files agent commands wrote in this session ([`crate::assist::folders::key`]): an agent may replace these
    /// without `"overwrite": true`, and no other existing file.
    pub created: std::collections::HashSet<String>,
    /// The default folders, worked out once for the panel.
    default_folders: Option<crate::assist::folders::Folders>,
    /// The commands come from `streamflow run`, typed by the user in a terminal, not from an agent: its file paths are
    /// the user's own (relative paths, any folder, replacing results of an earlier run).
    pub script: bool,
    /// The MCP client of the command being run, as it named itself ("claude-code 2.1.3"), when it said.
    pub client: Option<String>,
    /// Every MCP client that ran a command in this session, in order of first use (for the Analysis Log).
    pub clients: Vec<String>,
    /// Every agent command with its full arguments, for replay_analysis (saved in the log and the workspace).
    pub steps: Vec<crate::assist::replay::Step>,
}

struct AppRow {
    client: Client,
    found: bool,
    files: Vec<(std::path::PathBuf, Entry)>,
}

fn scan_apps() -> Vec<AppRow> {
    if cfg!(test) {
        return Vec::new(); // tests never look at this computer's AI apps
    }
    let Some(d) = Dirs::from_env() else { return Vec::new() };
    let exe = exe_path();
    Client::ALL.iter().map(|&c| AppRow { client: c, found: c.files(&d).1, files: clients::status(c, &d, &exe) }).collect()
}

impl Default for State {
    fn default() -> Self {
        let (hub, inbox) = channel();
        State { open: false, hub, inbox, server: None, server_error: None, enabled: true, started: false, shot: None, activity: Vec::new(), apps: None, app_msg: None, headless: false, job_note: None, folders: None, created: Default::default(), default_folders: None, script: false, client: None, clients: Vec::new(), steps: Vec::new() }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(s) = &self.server {
            s.stop();
        }
    }
}

impl State {
    /// The sending side, for the link and for tests that call commands as an agent would.
    pub fn hub(&self) -> Hub {
        self.hub.clone()
    }
}

fn exe_path() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "streamflow.exe".into())
}

fn short(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// RGBA pixels at half the size (each 2×2 block averaged).
fn halve(rgba: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let (ow, oh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = Vec::with_capacity(ow * oh * 4);
    for y in 0..oh {
        for x in 0..ow {
            let mut acc = [0u32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (sx, sy) = ((2 * x + dx).min(w - 1), (2 * y + dy).min(h - 1));
                for k in 0..4 {
                    acc[k] += rgba[(sy * w + sx) * 4 + k] as u32;
                }
            }
            out.extend(acc.iter().map(|v| (v / 4) as u8));
        }
    }
    (out, ow, oh)
}

fn encode_png(rgba: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// A window screenshot as PNG, halved when it is very large (an agent does not need 4K), and halved again until it is
/// small enough to send back.
fn screenshot_png(img: &egui::ColorImage) -> Result<Vec<u8>, String> {
    let (mut w, mut h) = (img.width(), img.height());
    let mut rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
    if w > 1800 {
        (rgba, w, h) = halve(&rgba, w, h);
    }
    let mut png = encode_png(&rgba, w, h)?;
    while png.len() > super::assistant_export::MAX_PREVIEW_PNG && w > 200 {
        (rgba, w, h) = halve(&rgba, w, h);
        png = encode_png(&rgba, w, h)?;
    }
    Ok(png)
}

impl App {
    /// Once per frame: open the link on the first frame, then run every command that is waiting.
    pub(crate) fn assistant_frame(&mut self, ctx: &egui::Context) {
        self.ai.inbox.set_context(ctx);
        if !self.ai.started {
            self.ai.started = true;
            if !cfg!(test) {
                self.ai.enabled = crate::assist::link_enabled();
                if self.ai.enabled {
                    self.start_link();
                }
            }
        }
        // a screenshot asked for in an earlier frame
        if let Some((reply, wait)) = self.ai.shot.take() {
            let image = ctx.input(|i| i.events.iter().find_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None }));
            match image {
                Some(img) => {
                    let _ = reply.send(match screenshot_png(&img) {
                        Ok(png) => ToolOutput { text: format!("The StreamFLOW window, {}×{} pixels.", img.width(), img.height()), png: Some(png), is_error: false, data: None },
                        Err(e) => ToolOutput::err(e),
                    });
                }
                None if wait > 120 => {
                    let _ = reply.send(ToolOutput::err("the window did not deliver a screenshot (is it minimised?)"));
                }
                None => {
                    self.ai.shot = Some((reply, wait + 1));
                    ctx.request_repaint();
                }
            }
        }
        while let Some(req) = self.ai.inbox.try_next() {
            if req.tool == "screenshot" {
                if self.ai.shot.is_some() {
                    let _ = req.reply.send(ToolOutput::err("a screenshot is already being taken"));
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
                    ctx.request_repaint();
                    self.ai.shot = Some((req.reply, 0));
                    let seq = self.session.undo_seq();
                    self.log_agent("screenshot", "{}", &ToolOutput::ok("taken"), seq);
                }
                continue;
            }
            if req.mode.is_some() {
                self.agent.mode = req.mode;
            }
            // the agent's MCP server asking what became of a proposal (it can read or withdraw one, never accept)
            if req.tool == crate::assist::PROPOSAL_REQUEST {
                let _ = req.reply.send(self.proposal_request(&req.input));
                continue;
            }
            // ask before each change: held for the user, answered at once with the proposal's number
            if let Some(held) = self.maybe_hold(&req.tool, &req.input, req.mode, req.client.clone()) {
                let _ = req.reply.send(held);
                continue;
            }
            self.ai.client = req.client.clone();
            let seq = self.session.undo_seq();
            let step = Some(self.agent.next_step());
            let out = crate::jobs::with_origin(step, || self.run_tool(&req.tool, &req.input));
            self.log_agent(&req.tool, &req.input.write(), &out, seq);
            let _ = req.reply.send(out);
        }
        // in the Classic look F2 on a row of its table renames, as people expect there
        if !self.table_takes_f2() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2)) && !ctx.wants_keyboard_input() {
            self.ai.open = !self.ai.open;
        }
    }

    /// Opens the F2 panel (`--agents` on the command line, for pictures of it).
    pub fn open_agents_panel(&mut self) {
        self.ai.open = true;
    }

    /// This app has no window (scripts and headless agents): commands that wait for a job wait in place.
    pub fn set_headless(&mut self) {
        self.ai.headless = true;
    }

    /// Add a step to the activity list; `seq_before` is the session's undo step number before it ran.
    pub(crate) fn log_agent(&mut self, command: &str, input: &str, out: &ToolOutput, seq_before: u64) {
        // wait_for_job asks job_status every second: one row for a run of them, not one per second
        if command == "job_status" {
            if let Some(last) = self.ai.activity.last_mut().filter(|a| a.command == "job_status" && a.input == short(input, 200)) {
                last.result = short(&out.text, 400);
                last.is_error = out.is_error;
                last.time = super::agent_dock::clock();
                return;
            }
        }
        let n = self.agent.take_step();
        let touched: Vec<(usize, usize)> = (0..self.session.samples().len()).map(|s| (s, self.session.undo_steps_after(s, seq_before))).filter(|&(_, k)| k > 0).collect();
        let time = super::agent_dock::clock();
        let kind = crate::assist::modes::kind(command);
        self.ai.activity.push(Activity { command: command.to_string(), input: short(input, 200), result: short(&out.text, 400), is_error: out.is_error, n, time, kind, seq_before, touched, undone: false });
        if self.ai.activity.len() > 500 {
            self.ai.activity.remove(0);
        }
    }

    fn start_link(&mut self) {
        match Server::start(self.ai.hub.clone()) {
            Ok(s) => {
                self.ai.server = Some(s);
                self.ai.server_error = None;
            }
            Err(e) => self.ai.server_error = Some(e),
        }
    }

    fn stop_link(&mut self) {
        if let Some(s) = self.ai.server.take() {
            s.stop();
        }
    }

    pub(crate) fn assistant_panel(&mut self, ctx: &egui::Context) {
        if !self.ai.open {
            return;
        }
        egui::SidePanel::right("agents").resizable(true).default_width(380.0).width_range(300.0..=640.0).frame(egui::Frame::none().fill(theme::panel()).inner_margin(egui::Margin::same(10.0))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Connect an AI agent").size(15.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("✕").on_hover_text("Close (F2)").clicked() {
                        self.ai.open = false;
                    }
                });
            });
            ui.label(RichText::new("An AI app on this computer can use StreamFLOW the way you do: look at plots, read the gating tree and statistics, draw and adjust gates, apply them to other samples. Every change it makes shows here and in the tree, and Ctrl+Z undoes it.").size(11.5).color(theme::muted()));
            ui.add_space(6.0);
            let mut on = self.ai.enabled;
            if ui.checkbox(&mut on, "Let AI apps use this window").changed() {
                self.ai.enabled = on;
                let _ = crate::assist::set_link_enabled(on);
                if on {
                    self.start_link();
                } else {
                    self.stop_link();
                }
            }
            match (&self.ai.server, &self.ai.server_error) {
                (Some(s), _) => ui.label(RichText::new(format!("On: only programs on this computer, with the private key in your user folder (port {}).", s.port)).size(11.0).color(theme::good())),
                (None, Some(e)) => ui.label(RichText::new(e).size(11.0).color(theme::warn())),
                _ => ui.label(RichText::new("Off.").size(11.0).color(theme::muted())),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new("When StreamFLOW is closed").size(11.0));
                let cur = crate::assist::when_closed();
                super::theme::combo("when_closed").selected_text(cur.label()).show_ui(ui, |ui| {
                    for w in crate::assist::WhenClosed::ALL {
                        if ui.selectable_label(w == cur, w.label()).clicked() && w != cur {
                            let _ = crate::assist::set_when_closed(w);
                        }
                    }
                });
            })
            .response
            .on_hover_text("What happens when an AI app sends a command and no StreamFLOW window is open: open one, work on a copy of the data with no window, or answer that StreamFLOW is closed.");
            ui.horizontal(|ui| self.ask_first_switch(ui));
            ui.separator();
            super::theme::keep_scroll(ui, egui::ScrollArea::vertical().id_salt("agents_scroll").auto_shrink([false, false]), |ui| {
                self.ai_apps_section(ui);
                ui.separator();
                self.ai_folders_section(ui);
                egui::CollapsingHeader::new(RichText::new("Without a window (scripts, batches)").strong()).default_open(false).show(ui, |ui| {
                    ui.label(RichText::new("streamflow mcp --headless [files]   an MCP server on its own copy of the data\nstreamflow run files.fcs --cmd NAME --params JSON ... --out result.sfw\nstreamflow commands   lists every command and its parameters").monospace().size(11.0));
                });
                ui.separator();
                ui.label(RichText::new("What agents did").strong());
                if self.ai.activity.is_empty() {
                    ui.label(RichText::new("Nothing yet.").size(11.0).color(theme::muted()));
                }
                for a in self.ai.activity.iter().rev().take(200) {
                    let head = RichText::new(format!("{} {}", if a.is_error { "⚠" } else { "▸" }, a.command)).size(11.0).color(if a.is_error { theme::warn() } else { theme::text() });
                    egui::CollapsingHeader::new(head).id_salt(ui.next_auto_id()).default_open(false).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(&a.input).monospace().size(11.0)).wrap());
                        ui.add(egui::Label::new(RichText::new(&a.result).size(11.0)).wrap());
                    });
                }
            });
        });
    }
}

fn copy_block(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).monospace().size(11.0)).wrap());
    if ui.small_button("Copy").clicked() {
        ui.ctx().copy_text(text.to_string());
    }
}

impl App {
    /// "Add StreamFLOW to your AI apps": a button per app that can start a program on this computer,
    /// lines to paste for the rest, and a word on the ones that cannot (website-only chats).
    fn ai_apps_section(&mut self, ui: &mut egui::Ui) {
        if self.ai.apps.is_none() {
            self.ai.apps = Some(scan_apps());
        }
        let exe = exe_path();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Add StreamFLOW to your AI apps").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("⟳").on_hover_text("Look again for AI apps").clicked() {
                    self.ai.apps = Some(scan_apps());
                    self.ai.app_msg = None;
                }
            });
        });
        ui.label(RichText::new("Works with any model the app uses: Claude, GPT, Gemini, Qwen, DeepSeek, Kimi, or a local one in LM Studio. Each button adds one entry to that app's settings (the rest of the file is left as it was) and takes it out again.").size(11.0).color(theme::muted()));
        if let Some((msg, err)) = &self.ai.app_msg {
            ui.label(RichText::new(msg).size(11.0).color(if *err { theme::warn() } else { theme::good() }));
        }
        let mut action: Option<(Client, bool)> = None;
        let rows = self.ai.apps.as_ref().map(|v| v.iter().map(|r| (r.client, r.found, r.files.clone())).collect::<Vec<_>>()).unwrap_or_default();
        let row = |ui: &mut egui::Ui, c: Client, files: &[(std::path::PathBuf, Entry)], action: &mut Option<(Client, bool)>| {
            let has = files.iter().any(|(_, e)| *e == Entry::Current);
            let moved = files.iter().any(|(_, e)| matches!(e, Entry::Elsewhere(_)));
            let problem = files.iter().find_map(|(p, e)| match e {
                Entry::Foreign => Some(format!("{} has a \"streamflow\" entry StreamFLOW did not write; left alone.", p.display())),
                Entry::Unreadable(why) => Some(format!("{} could not be read ({why}); it will not be changed.", p.display())),
                _ => None,
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new(c.name()).size(11.5));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if has && !moved {
                        if ui.small_button("Remove").clicked() {
                            *action = Some((c, false));
                        }
                        ui.label(RichText::new("✔ added").size(11.0).color(theme::good()));
                    } else if moved {
                        if ui.small_button("Update").on_hover_text("It points at another copy of StreamFLOW; point it at this one").clicked() {
                            *action = Some((c, true));
                        }
                    } else if ui.add_enabled(problem.is_none() || files.iter().any(|(_, e)| *e == Entry::Absent), egui::Button::new("Add").small()).clicked() {
                        *action = Some((c, true));
                    }
                });
            });
            ui.label(RichText::new(c.note()).size(11.0).color(theme::muted()));
            if let Some(p) = problem {
                ui.label(RichText::new(p).size(11.0).color(theme::warn()));
            }
            ui.add_space(3.0);
        };
        for (c, found, files) in rows.iter().filter(|r| r.1) {
            let _ = found;
            row(ui, *c, files, &mut action);
        }
        let missing: Vec<_> = rows.iter().filter(|r| !r.1).collect();
        if !missing.is_empty() {
            egui::CollapsingHeader::new(RichText::new(format!("Not found on this computer ({})", missing.len())).size(11.0)).id_salt("ai_missing").default_open(false).show(ui, |ui| {
                for (c, _, files) in &missing {
                    row(ui, *c, files, &mut action);
                }
            });
        }
        if let Some((c, add)) = action {
            let res = Dirs::from_env().ok_or_else(|| "no user folder".to_string()).and_then(|d| if add { clients::add(c, &d, &exe) } else { clients::remove(c, &d) });
            self.ai.app_msg = Some(match res {
                Ok(m) => (if add { format!("{m} {}", c.note().rsplit(". ").next().unwrap_or("")) } else { m }, false),
                Err(e) => (e, true),
            });
            self.ai.apps = Some(scan_apps());
        }
        egui::CollapsingHeader::new(RichText::new("Set up by hand (copy and paste)").strong()).id_salt("ai_manual").default_open(false).show(ui, |ui| {
            ui.label(RichText::new("If a button above does not suit you, or the app is not listed: open the app, find its MCP settings, and paste these lines yourself.").size(11.0).color(theme::muted()));
            for c in Client::ALL {
                egui::CollapsingHeader::new(RichText::new(c.name()).size(11.5)).id_salt(("ai_manual", c.name())).default_open(false).show(ui, |ui| {
                    for s in clients::manual(c, &exe) {
                        ui.label(RichText::new(&s.what).size(11.0));
                        if !s.text.is_empty() {
                            copy_block(ui, &s.text);
                        }
                        ui.add_space(3.0);
                    }
                });
            }
        });
        egui::CollapsingHeader::new(RichText::new("Any other MCP app: lines to paste").strong()).id_salt("ai_paste").default_open(false).show(ui, |ui| {
            ui.label(RichText::new("Cline, Roo Code, Cherry Studio (DeepSeek, Kimi, Qwen …), Windsurf / Devin, Kimi, Antigravity and most others take this (Cherry Studio: MCP ▸ Add ▸ Import from JSON):").size(11.0));
            copy_block(ui, &clients::mcp_servers_json(&exe));
            ui.label(RichText::new("Jan, AnythingLLM and apps with a form: type  stdio, command:").size(11.0));
            copy_block(ui, &exe);
            ui.label(RichText::new("and the argument  mcp").size(11.0));
            ui.label(RichText::new("Zed (settings.json):").size(11.0));
            copy_block(ui, &clients::zed_json(&exe));
            ui.label(RichText::new("Continue (~/.continue/config.yaml):").size(11.0));
            copy_block(ui, &clients::continue_yaml(&exe));
            ui.label(RichText::new("Goose: open this link").size(11.0));
            copy_block(ui, &clients::goose_link(&exe));
            ui.label(RichText::new("Claude Code by hand:").size(11.0));
            copy_block(ui, &format!("claude mcp add -s user streamflow -- \"{exe}\" mcp"));
        });
        egui::CollapsingHeader::new(RichText::new("ChatGPT, DeepSeek or Kimi websites?").strong()).id_salt("ai_web").default_open(false).show(ui, |ui| {
            ui.label(RichText::new("Chat websites run in the provider's cloud and cannot start a program on your computer, so they cannot use StreamFLOW. Use a desktop app instead: the ChatGPT desktop app (via Codex above), or Cherry Studio, Qwen Code, Cline or LM Studio with a DeepSeek, Kimi or Qwen model.").size(11.0));
        });
        ui.label(RichText::new(format!("The entry starts {exe}. If you move StreamFLOW, press Update.")).size(11.0).color(theme::muted()));
    }
}

impl App {
    /// "Folders AI apps may use": where agents may read files from and write files to. Only the user sets this.
    fn ai_folders_section(&mut self, ui: &mut egui::Ui) {
        let mut f = self.ai.folders.get_or_insert_with(|| if cfg!(test) { crate::assist::folders::Folders::anywhere() } else { crate::assist::agent_folders() }).clone();
        let before = f.clone();
        let defaults = self.ai.default_folders.get_or_insert_with(crate::assist::folders::Folders::defaults).clone();
        ui.label(RichText::new("Folders AI apps may use").strong());
        ui.label(RichText::new("Every command that opens or saves a file is checked against these. AI apps cannot change them. By default they read from your user folder and write only to Documents\\StreamFLOW.").size(11.0).color(theme::muted()));
        for (title, write) in [("Read files from", false), ("Write files to", true)] {
            let list = if write { &mut f.write } else { &mut f.read };
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).size(11.5));
                let mut any = list.is_none();
                let default = if write { defaults.write.clone() } else { defaults.read.clone() };
                if ui.checkbox(&mut any, "anywhere").changed() {
                    *list = if any { None } else { default.clone() };
                }
                if *list != default && ui.small_button("Default").on_hover_text(if write { "Documents\\StreamFLOW only" } else { "Your user folder" }).clicked() {
                    *list = default;
                }
            });
            if let Some(v) = list {
                let mut gone = None;
                for (i, p) in v.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.small_button("✕").on_hover_text("Remove").clicked() {
                            gone = Some(i);
                        }
                        ui.label(RichText::new(p.display().to_string()).size(11.0).monospace());
                    });
                }
                if let Some(i) = gone {
                    v.remove(i);
                }
                if v.is_empty() {
                    ui.label(RichText::new("No folder: AI apps cannot read or write any file.").size(11.0).color(theme::warn()));
                }
                if ui.small_button("Add folder…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        if !v.contains(&p) {
                            v.push(p);
                        }
                    }
                }
            }
            ui.add_space(4.0);
        }
        ui.label(
            RichText::new("Whatever is chosen here, AI apps never write into AppData, StreamFLOW's settings folder, hidden folders (.ssh, .claude …), the Start Menu or Startup folders, nor program or script files (.exe, .cmd, .ps1 …); each command saves only its own kinds of file (statistics .csv/.xlsx, workspaces .sfw …), and a file they did not write is replaced only when they ask to overwrite it.")
                .size(10.0)
                .color(theme::muted()),
        );
        if f != before {
            if let Err(e) = crate::assist::set_agent_folders(&f) {
                self.fail(format!("Could not save the folder setting: {e}"));
            }
            self.ai.folders = Some(f);
        }
    }
}
