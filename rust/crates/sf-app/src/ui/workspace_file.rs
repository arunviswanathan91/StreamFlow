//! The workspace file: Save (to the file it came from) / Save As / Open / New, a "save changes?" question before
//! anything that would discard unsaved work (closing the window, opening another workspace, starting a new one),
//! and a recovery copy written every few minutes while there are unsaved changes.
//!
//! "Unsaved" is decided by comparing the workspace document with the one last saved or opened (a hash), so every
//! kind of change counts without each feature having to report itself.

use super::{theme, App};
use eframe::egui::{self, RichText};
use sf_core::json::Json;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// Minutes between recovery copies.
pub const AUTOSAVE_MINUTES: f64 = 5.0;

/// What was asked for while there were unsaved changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pending {
    Close,
    Open,
    New,
}

pub struct FileState {
    /// The workspace file this session was opened from or last saved to.
    pub path: Option<PathBuf>,
    saved_hash: u64,
    /// Waiting for an answer to "save changes?".
    pub pending: Option<Pending>,
    /// The user answered; the window may now close.
    pub(super) allow_close: bool,
    /// Write a recovery copy every [`AUTOSAVE_MINUTES`] while there are unsaved changes.
    pub autosave: bool,
    last_autosave: f64,
    /// Where the last recovery copy went.
    pub recovery: Option<PathBuf>,
    /// The workspace to open next, when it was dropped on the window or named at the start (else a dialog asks).
    pub(super) opening: Option<PathBuf>,
}

impl Default for FileState {
    fn default() -> Self {
        FileState { path: None, saved_hash: hash_doc(&Json::obj()), pending: None, allow_close: false, autosave: true, last_autosave: 0.0, recovery: None, opening: None }
    }
}

fn hash_doc(doc: &Json) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    doc.write().hash(&mut h);
    h.finish()
}

/// The recovery copy for a workspace: `name.autosave.sfw` beside it, or `%APPDATA%/StreamFLOW/unsaved.autosave.sfw`
/// for a workspace that has never been saved.
pub fn recovery_path(path: Option<&Path>) -> PathBuf {
    match path {
        Some(p) => p.with_extension("autosave.sfw"),
        None => crate::assist::user_dir().unwrap_or_else(|| std::env::temp_dir().join("StreamFLOW")).join("unsaved.autosave.sfw"),
    }
}

impl App {
    /// True when the workspace differs from the one last saved or opened. An empty session is never unsaved.
    pub fn has_unsaved_changes(&mut self) -> bool {
        if self.session.samples().is_empty() {
            return false;
        }
        // the analysis log is left out: it records the saving itself
        let doc = self.workspace_content();
        hash_doc(&doc) != self.file.saved_hash
    }

    fn mark_saved(&mut self) {
        let doc = self.workspace_content();
        self.file.saved_hash = hash_doc(&doc);
    }

    /// Write the workspace to `path`; on success it becomes the workspace's file and the recovery copy is removed.
    pub fn write_workspace(&mut self, path: &Path) -> Result<(), String> {
        let doc = self.workspace_document();
        std::fs::write(path, doc.write()).map_err(|e| format!("could not save {}: {e}", path.display()))?;
        self.mark_saved();
        if let Some(r) = self.file.recovery.take() {
            let _ = std::fs::remove_file(r);
        }
        self.file.path = Some(path.to_path_buf());
        self.status = format!("Saved {}", path.display());
        Ok(())
    }

    /// Save to the workspace's own file, or ask where when it has none. Returns false when nothing was saved.
    pub(crate) fn save_workspace(&mut self) -> bool {
        match self.file.path.clone() {
            Some(p) => self.write_or_report(&p),
            None => self.save_workspace_as(),
        }
    }

    pub(crate) fn save_workspace_as(&mut self) -> bool {
        let name = self.file.path.as_ref().and_then(|p| p.file_name()).map_or("experiment.sfw".to_string(), |n| n.to_string_lossy().into_owned());
        let Some(path) = rfd::FileDialog::new().add_filter("StreamFLOW workspace", &["sfw"]).set_file_name(name).save_file() else { return false };
        self.write_or_report(&path)
    }

    fn write_or_report(&mut self, path: &Path) -> bool {
        match self.write_workspace(path) {
            Ok(()) => true,
            Err(e) => {
                self.fail(e);
                false
            }
        }
    }

    /// Open a workspace file: its FCS files are loaded first, then its gates, compensation, FMO levels and layout.
    pub fn open_workspace_path(&mut self, path: &Path) -> Result<Vec<String>, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let j = Json::parse(&text).map_err(|e| e.to_string())?;
        let mut notes = self.load_workspace_samples(&j, path.parent());
        notes.extend(self.apply_workspace_document(&j)?);
        self.ws.reset();
        self.file.path = Some(path.to_path_buf());
        self.mark_saved();
        Ok(notes)
    }

    fn open_workspace_now(&mut self) {
        let named = self.file.opening.take();
        let Some(path) = named.or_else(|| rfd::FileDialog::new().add_filter("StreamFLOW workspace", &["sfw"]).pick_file()) else { return };
        self.open_workspace_fresh(&path);
    }

    /// A workspace in place of what is open now.
    pub fn open_workspace_fresh(&mut self, path: &Path) {
        // a workspace replaces the session: start from a clean one so samples of the old workspace do not linger
        self.new_workspace_now();
        self.status = match self.open_workspace_path(path) {
            Ok(w) if w.is_empty() => format!("Opened {}", path.display()),
            Ok(w) => format!("Opened {} with {} note(s): {}", path.display(), w.len(), w.join(" | ")),
            Err(e) => format!("Could not open {}: {e}", path.display()),
        };
    }

    /// An empty session (all samples, gates and screens cleared); the interface settings and the AI agent link
    /// (its connection, folder limits and headless mode) are kept.
    pub fn new_workspace_now(&mut self) {
        let nav = self.nav_expanded;
        let autosave = self.file.autosave;
        let ai = std::mem::take(&mut self.ai);
        *self = App::new();
        self.ai = ai;
        self.nav_expanded = nav;
        self.file.autosave = autosave;
    }

    /// Ask for an action that would discard unsaved work: done at once when nothing is unsaved, otherwise after the
    /// user answers "save changes?".
    pub fn request(&mut self, what: Pending, ctx: &egui::Context) {
        if self.has_unsaved_changes() {
            self.file.pending = Some(what);
        } else {
            self.run_pending(what, ctx);
        }
    }

    fn run_pending(&mut self, what: Pending, ctx: &egui::Context) {
        self.file.pending = None;
        match what {
            Pending::Close => {
                self.file.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Pending::Open => self.open_workspace_now(),
            Pending::New => {
                self.new_workspace_now();
                self.status = "New workspace.".into();
            }
        }
    }

    /// Files dropped on the window: a workspace takes the place of the open one (after asking about unsaved work), a
    /// FlowJo workspace is imported, a folder gives its FCS files, and everything else is opened as a sample.
    pub fn open_dropped(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let ext = |p: &Path| p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if let Some(w) = paths.iter().find(|p| ext(p) == "sfw") {
            self.file.opening = Some(w.clone());
            self.request(Pending::Open, ctx);
            return;
        }
        let (wsp, rest): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| ext(p) == "wsp");
        let mut files = Vec::new();
        for p in rest {
            let inside = if p.is_dir() { App::fcs_in_folder(&p, true) } else { Vec::new() };
            if inside.is_empty() {
                files.push(p);
            } else {
                files.extend(inside);
            }
        }
        if files.is_empty() && wsp.is_empty() {
            return;
        }
        self.run_busy(format!("Loading {} file(s)…", files.len() + wsp.len()), move |app| {
            if !files.is_empty() {
                app.load_files(&files);
            }
            for w in &wsp {
                app.import_flowjo_path(w);
            }
        });
    }

    /// Called every frame: stop a window close that would lose work, ask the question, write recovery copies.
    pub(super) fn workspace_file_frame(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.file.allow_close && self.has_unsaved_changes() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.file.pending = Some(Pending::Close);
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() && self.file.pending.is_none() {
            self.open_dropped(dropped, ctx);
        }
        self.save_changes_dialog(ctx);
        self.autosave_tick(ctx.input(|i| i.time));
    }

    /// Write a recovery copy when it is due and there is something unsaved. `now` is seconds (egui's clock).
    pub fn autosave_tick(&mut self, now: f64) {
        if !self.file.autosave || now - self.file.last_autosave < AUTOSAVE_MINUTES * 60.0 {
            return;
        }
        self.file.last_autosave = now;
        if !self.has_unsaved_changes() {
            return;
        }
        let path = recovery_path(self.file.path.as_deref());
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let doc = self.workspace_document();
        match std::fs::write(&path, doc.write()) {
            Ok(()) => {
                self.session.log.push(format!("Recovery copy of the unsaved workspace written to {}", path.display()));
                self.file.recovery = Some(path);
            }
            Err(e) => self.session.log.push(format!("Could not write the recovery copy {}: {e}", path.display())),
        }
    }

    fn save_changes_dialog(&mut self, ctx: &egui::Context) {
        let Some(what) = self.file.pending else { return };
        let name = self.file.path.as_ref().and_then(|p| p.file_name()).map_or("this workspace".to_string(), |n| n.to_string_lossy().into_owned());
        let verb = match what {
            Pending::Close => "closing",
            Pending::Open => "opening another workspace",
            Pending::New => "starting a new workspace",
        };
        let mut choice = None;
        egui::Window::new("Save changes?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
            ui.label(format!("{name} has unsaved changes. Save them before {verb}?"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Save").strong()).fill(theme::accent_dim())).clicked() {
                    choice = Some(0);
                }
                if ui.button("Don't save").clicked() {
                    choice = Some(1);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(2);
                }
            });
        });
        match choice {
            Some(0) => {
                // a cancelled Save dialog cancels the whole action: nothing is lost
                if self.save_workspace() {
                    self.run_pending(what, ctx);
                } else {
                    self.file.pending = None;
                }
            }
            Some(1) => self.run_pending(what, ctx),
            Some(2) => self.file.pending = None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod agent_open_tests {
    use super::*;
    use crate::assist::folders::Folders;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    fn q(p: &Path) -> String {
        Json::Str(p.display().to_string()).write()
    }

    fn scratch() -> PathBuf {
        let d = std::env::temp_dir().join(format!("sf-wsopen-{}", crate::assist::bridge::new_token()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_fcs(path: &Path, seed: usize) {
        let params: Vec<sf_fcs::Param> = ["FSC-A", "SSC-A"].iter().map(|n| sf_fcs::Param { name: n.to_string(), stain: String::new(), range: 262_144.0, bits: 32, exponent: "0,0".into() }).collect();
        let ev: Vec<f32> = (0..400).map(|i| ((i * 37 + seed * 11) % 1000) as f32 * 100.0).collect();
        std::fs::write(path, sf_fcs::write_fcs(&params, &ev, &[]).unwrap()).unwrap();
    }

    fn open(app: &mut App, path: &Path) -> crate::assist::ToolOutput {
        app.run_tool("open_workspace", &j(&format!(r#"{{"path":{}}}"#, q(path))))
    }

    #[test]
    fn an_agent_opening_a_workspace_replaces_what_is_open_and_keeps_its_folder_limits() {
        let dir = scratch();
        write_fcs(&dir.join("a.fcs"), 1);
        write_fcs(&dir.join("b.fcs"), 2);
        let mut src = App::new();
        src.load_files(&[dir.join("a.fcs")]);
        let g = src.run_tool("create_gate", &j(r#"{"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":50000}"#));
        assert!(!g.is_error, "{}", g.text);
        src.write_workspace(&dir.join("w.sfw")).unwrap();

        let mut app = App::new();
        app.load_files(&[dir.join("b.fcs")]);
        app.write_workspace(&dir.join("b.sfw")).unwrap(); // nothing unsaved
        let folders = Folders { read: Some(vec![dir.clone()]), write: Some(vec![dir.clone()]) };
        app.ai.folders = Some(folders.clone());
        let r = open(&mut app, &dir.join("w.sfw"));
        assert!(!r.is_error, "{}", r.text);
        let names: Vec<String> = app.session.samples().iter().map(|s| s.name.clone()).collect();
        assert_eq!(names, vec!["a.fcs".to_string()], "the workspace replaces the open one, as File > Open does");
        assert!(app.session.tree(0).find(&["Cells"]).is_some());
        assert_eq!(app.ai.folders, Some(folders), "the agent link and its folder limits survive");
        assert!(app.session.load_guard.is_none(), "the guard is only set while the workspace loads");
        // a file that is not a workspace leaves the open one untouched
        std::fs::write(dir.join("junk.sfw"), "not json").unwrap();
        assert!(open(&mut app, &dir.join("junk.sfw")).is_error);
        assert_eq!(app.session.samples().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_files_outside_the_agent_folders_or_on_a_share_are_not_touched() {
        let base = scratch();
        let (inbox, other) = (base.join("in"), base.join("other"));
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        write_fcs(&other.join("x.fcs"), 3);
        let mut src = App::new();
        src.load_files(&[other.join("x.fcs")]);
        src.write_workspace(&inbox.join("w.sfw")).unwrap();

        // the saved path points outside the folders agents may read: refused, reported, not loaded
        let mut app = App::new();
        app.ai.folders = Some(Folders { read: Some(vec![inbox.clone()]), write: Some(vec![inbox.clone()]) });
        let r = open(&mut app, &inbox.join("w.sfw"));
        assert!(!r.is_error && r.text.contains("not opened") && r.text.contains("refused"), "{}", r.text);
        assert!(app.session.samples().is_empty());
        // a copy beside the workspace is looked for first, and is inside the folder
        std::fs::copy(other.join("x.fcs"), inbox.join("x.fcs")).unwrap();
        let r = open(&mut app, &inbox.join("w.sfw"));
        assert!(!r.is_error, "{}", r.text);
        assert_eq!(app.session.sample(0).path.as_deref(), Some(inbox.join("x.fcs").as_path()));

        // a network share in the file is never opened, whoever opens the workspace
        std::fs::remove_file(inbox.join("x.fcs")).unwrap();
        let text = std::fs::read_to_string(inbox.join("w.sfw")).unwrap().replace(&q(&other.join("x.fcs")), &q(Path::new(r"\\127.0.0.1\share\x.fcs")));
        assert!(text.contains("127.0.0.1"), "the saved path was replaced");
        std::fs::write(inbox.join("unc.sfw"), text).unwrap();
        let mut menu = App::new();
        let notes = menu.open_workspace_path(&inbox.join("unc.sfw")).unwrap();
        assert!(notes.iter().any(|n| n.contains("not a local file path")), "{notes:?}");
        assert!(menu.session.samples().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn only_plain_local_paths_count_as_local() {
        use crate::session::is_plain_local_path as local;
        for bad in [r"\\server\share\a.fcs", "//server/share/a.fcs", r"\\?\C:\a.fcs", r"\\.\PhysicalDrive0", r"C:\a.fcs:stream", "a.fcs", r"\a.fcs", "C:a.fcs"] {
            assert!(!local(Path::new(bad)), "{bad}");
        }
        if cfg!(windows) {
            assert!(local(Path::new(r"C:\data\a.fcs")) && local(Path::new("D:/x/a.fcs")));
        }
    }
}
