//! Connect an AI (View ▸ Connect an AI agent, F2): the switch that lets AI clients (Claude Desktop, Claude Code, or
//! any MCP client) use this open window, the lines to paste into them, and what agents have done so far. The app
//! itself never calls an AI. Commands arriving over the link run here, on the UI thread, once per frame.

use super::{theme, App};
use crate::assist::bridge::Server;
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
}

impl Default for State {
    fn default() -> Self {
        let (hub, inbox) = channel();
        State { open: false, hub, inbox, server: None, server_error: None, enabled: true, started: false, shot: None, activity: Vec::new() }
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

/// The Claude Desktop (and most MCP clients') config entry for this exe.
pub fn desktop_config() -> String {
    format!("{{\n  \"mcpServers\": {{\n    \"streamflow\": {{\n      \"command\": \"{}\",\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}", exe_path().replace('\\', "\\\\"))
}

fn short(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// A window screenshot as PNG, halved when it is very large (an agent does not need 4K).
fn screenshot_png(img: &egui::ColorImage) -> Result<Vec<u8>, String> {
    let (w, h) = (img.width(), img.height());
    let (rgba, ow, oh) = if w > 1800 {
        let (ow, oh) = (w / 2, h / 2);
        let mut out = Vec::with_capacity(ow * oh * 4);
        for y in 0..oh {
            for x in 0..ow {
                let mut acc = [0u32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let c = img.pixels[(2 * y + dy) * w + 2 * x + dx].to_array();
                    for k in 0..4 {
                        acc[k] += c[k] as u32;
                    }
                }
                out.extend(acc.iter().map(|v| (v / 4) as u8));
            }
        }
        (out, ow, oh)
    } else {
        (img.pixels.iter().flat_map(|c| c.to_array()).collect(), w, h)
    };
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, ow as u32, oh as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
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
                        Ok(png) => ToolOutput { text: format!("The StreamFLOW window, {}×{} pixels.", img.width(), img.height()), png: Some(png), is_error: false },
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
                    self.log_agent("screenshot", "{}", &ToolOutput::ok("taken"));
                }
                continue;
            }
            let out = self.run_tool(&req.tool, &req.input);
            self.log_agent(&req.tool, &req.input.write(), &out);
            let _ = req.reply.send(out);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2)) && !ctx.wants_keyboard_input() {
            self.ai.open = !self.ai.open;
        }
    }

    fn log_agent(&mut self, command: &str, input: &str, out: &ToolOutput) {
        self.ai.activity.push(Activity { command: command.to_string(), input: short(input, 200), result: short(&out.text, 400), is_error: out.is_error });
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
            ui.separator();
            egui::ScrollArea::vertical().id_salt("agents_scroll").auto_shrink([false, false]).show(ui, |ui| {
                egui::CollapsingHeader::new(RichText::new("Claude Desktop").strong()).default_open(true).show(ui, |ui| {
                    ui.label(RichText::new("Settings ▸ Developer ▸ Edit Config, add this, then restart Claude Desktop:").size(11.0));
                    let cfg = desktop_config();
                    ui.add(egui::Label::new(RichText::new(&cfg).monospace().size(10.5)).wrap());
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(cfg);
                    }
                });
                egui::CollapsingHeader::new(RichText::new("Claude Code").strong()).default_open(true).show(ui, |ui| {
                    let cc = format!("claude mcp add streamflow -- \"{}\" mcp", exe_path());
                    ui.add(egui::Label::new(RichText::new(&cc).monospace().size(10.5)).wrap());
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(cc);
                    }
                });
                egui::CollapsingHeader::new(RichText::new("Other AI apps (any MCP client)").strong()).default_open(false).show(ui, |ui| {
                    ui.label(RichText::new(format!("Add a \"stdio\" MCP server with the command\n{}\nand the argument  mcp\nIt works with any app that supports the Model Context Protocol, with whichever model that app uses.", exe_path())).size(11.0));
                });
                egui::CollapsingHeader::new(RichText::new("Without a window (scripts, batches)").strong()).default_open(false).show(ui, |ui| {
                    ui.label(RichText::new("streamflow mcp --headless [files]   an MCP server on its own copy of the data\nstreamflow run files.fcs --cmd NAME --params JSON ... --out result.sfw\nstreamflow commands   lists every command and its parameters").monospace().size(10.5));
                });
                ui.separator();
                ui.label(RichText::new("What agents did").strong());
                if self.ai.activity.is_empty() {
                    ui.label(RichText::new("Nothing yet.").size(11.0).color(theme::muted()));
                }
                for a in self.ai.activity.iter().rev().take(200) {
                    let head = RichText::new(format!("{} {}", if a.is_error { "⚠" } else { "▸" }, a.command)).size(11.0).color(if a.is_error { theme::warn() } else { theme::text() });
                    egui::CollapsingHeader::new(head).id_salt(ui.next_auto_id()).default_open(false).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(&a.input).monospace().size(10.0)).wrap());
                        ui.add(egui::Label::new(RichText::new(&a.result).size(10.5)).wrap());
                    });
                }
            });
        });
    }
}
