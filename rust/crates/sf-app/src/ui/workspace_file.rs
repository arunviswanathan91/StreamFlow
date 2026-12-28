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
    /// The recovery copy of a workspace that has no file yet, and the lock that says this window is still open.
    unsaved: Option<(PathBuf, std::fs::File)>,
    /// Recovery copies of work that was not saved, waiting for the user's answer.
    pub offers: Vec<Offer>,
    /// Size and checksum of each data file as the workspace was last saved with it, by the file's path.
    sums: std::collections::BTreeMap<String, (u64, Option<String>)>,
    /// Whether the files' checksums are still to be compared with `sums`.
    pub(super) compare_sums: bool,
    /// Data files that are no longer what the workspace was saved with.
    pub changed_files: Vec<String>,
    /// For how many samples the checksums were asked for.
    summed: usize,
    /// The workspace to open next, when it was dropped on the window or named at the start (else a dialog asks).
    pub(super) opening: Option<PathBuf>,
}

/// A recovery copy found when the program started or a workspace was opened.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub copy: PathBuf,
    /// The workspace file it is a copy of; `None` for a workspace that was never saved.
    pub of: Option<PathBuf>,
}

impl Offer {
    fn age(&self) -> String {
        let secs = std::fs::metadata(&self.copy).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map_or(0, |d| d.as_secs());
        let say = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
        match secs {
            0..=119 => "just now".into(),
            120..=7199 => say(secs / 60, "minute"),
            7200..=172_799 => say(secs / 3600, "hour"),
            _ => say(secs / 86_400, "day"),
        }
    }
}

const UNSAVED: &str = "unsaved-";
const COPY_EXT: &str = ".autosave.sfw";

/// Recovery copies in `dir` of never-saved workspaces whose window is gone (one still open holds its lock).
fn left_behind(dir: &Path) -> Vec<Offer> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| (n.starts_with(UNSAVED) || n == "unsaved.autosave.sfw") && n.ends_with(COPY_EXT)))
        .filter(|p| match std::fs::File::open(p.with_extension("lock")) {
            Ok(f) => f.try_lock().is_ok(),
            Err(_) => true,
        })
        .collect();
    out.sort();
    out.into_iter().map(|copy| Offer { copy, of: None }).collect()
}

impl Default for FileState {
    fn default() -> Self {
        FileState { path: None, saved_hash: hash_doc(&Json::obj()), pending: None, allow_close: false, autosave: true, last_autosave: 0.0, recovery: None, unsaved: None, offers: Vec::new(), sums: Default::default(), compare_sums: false, changed_files: Vec::new(), summed: 0, opening: None }
    }
}

pub(super) fn changed_text(files: &[String]) -> String {
    format!("Changed since this workspace was saved: {}. The gates are as they were; the data under them may not be.", files.join(", "))
}

fn hash_doc(doc: &Json) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    doc.write().hash(&mut h);
    h.finish()
}

/// The text of a workspace file, or why it is not one.
pub(crate) fn readable_workspace(text: &str) -> Result<Json, String> {
    let j = Json::parse(text).map_err(|e| format!("it is not a StreamFLOW workspace ({e})"))?;
    j.get("gates").and_then(Json::as_obj).ok_or("it is not a StreamFLOW workspace (no gates section)")?;
    Ok(j)
}

/// The recovery copy for a workspace that has a file: `name.autosave.sfw` beside it. One that was never saved has a
/// copy of its own in the user's folder (see [`FileState::copy_path`]).
pub fn recovery_path(path: &Path) -> PathBuf {
    path.with_extension("autosave.sfw")
}

impl FileState {
    fn copy_path(&mut self) -> PathBuf {
        if let Some(p) = &self.path {
            return recovery_path(p);
        }
        if self.unsaved.is_none() {
            let dir = crate::assist::user_dir().unwrap_or_else(|| std::env::temp_dir().join("StreamFLOW"));
            let _ = std::fs::create_dir_all(&dir);
            let copy = dir.join(format!("{UNSAVED}{}{COPY_EXT}", &crate::assist::bridge::new_token()[..12]));
            if let Ok(f) = std::fs::File::create(copy.with_extension("lock")) {
                let _ = f.try_lock();
                self.unsaved = Some((copy.clone(), f));
            }
            return copy;
        }
        self.unsaved.as_ref().map(|u| u.0.clone()).unwrap_or_default()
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
        let doc = self.workspace_document().with("checksums", self.checksums());
        // whole or not at all: a full disk or a crash half-way leaves the file as it was
        crate::assist::bridge::write_atomic(path, &doc.write()).map_err(|e| format!("could not save {}: {e}", path.display()))?;
        self.mark_saved();
        self.drop_recovery();
        self.file.path = Some(path.to_path_buf());
        self.status = format!("Saved {}", path.display());
        Ok(())
    }

    /// Size and SHA-256 of every data file, kept in the workspace file so that a file changed later is noticed. A
    /// checksum not worked out yet is taken now for small files; a big one is left out rather than hold up the save.
    fn checksums(&mut self) -> Json {
        let mut left: u64 = 100 << 20;
        let mut now = std::collections::BTreeMap::new();
        for p in self.session.samples().iter().filter_map(|s| s.path.clone()) {
            let Ok(size) = std::fs::metadata(&p).map(|m| m.len()) else { continue };
            let sum = crate::methods_refs::known_sha256(&p).or_else(|| {
                left = left.checked_sub(size)?;
                crate::methods_refs::file_sha256(&p)
            });
            now.insert(p.display().to_string(), (size, sum));
        }
        // files that are missing now keep what was known of them
        if !self.session.waiting_samples().is_empty() {
            for (p, v) in &self.file.sums {
                now.entry(p.clone()).or_insert_with(|| v.clone());
            }
        }
        self.file.sums = now;
        self.file.changed_files.clear();
        Json::Arr(self.file.sums.iter().map(|(p, (size, sum))| Json::obj().with("file", Json::Str(p.clone())).with("bytes", Json::num(*size as f64)).with("sha256", sum.clone().map_or(Json::Null, Json::Str))).collect())
    }

    /// Compare the data files with what the workspace was saved with. `wait`: work out what is not known yet; else
    /// only what is known now is compared and the rest is asked for again later. Returns the files found changed.
    pub(super) fn compare_checksums(&mut self, wait: bool) -> Vec<String> {
        let mut found = Vec::new();
        let mut open = false;
        for p in self.session.samples().iter().filter_map(|s| s.path.clone()) {
            let name = p.display().to_string();
            let Some((size, sum)) = self.file.sums.get(&name) else { continue };
            let is = std::fs::metadata(&p).map(|m| m.len());
            let differs = match (is, sum) {
                (Ok(n), _) if n != *size => true,
                (Ok(_), Some(want)) => match if wait { crate::methods_refs::file_sha256(&p) } else { crate::methods_refs::known_sha256(&p) } {
                    Some(h) => h != *want,
                    None => {
                        open = true;
                        false
                    }
                },
                _ => false,
            };
            if differs && !self.file.changed_files.contains(&name) {
                self.file.changed_files.push(name.clone());
                found.push(p.file_name().map_or(name, |f| f.to_string_lossy().into_owned()));
            }
        }
        self.file.compare_sums = open && !wait;
        found
    }

    /// Once a frame: learn the checksums of newly opened files in the background, and say when one is not the file the
    /// workspace was saved with.
    fn checksum_frame(&mut self) {
        let n = self.session.samples().len();
        if n > self.file.summed {
            crate::methods_refs::learn_sha256(self.session.samples()[self.file.summed..].iter().filter_map(|s| s.path.clone()).collect());
        }
        self.file.summed = n;
        if self.file.compare_sums {
            let found = self.compare_checksums(false);
            if !found.is_empty() {
                self.status = changed_text(&found);
                self.session.log.push(self.status.clone());
            }
        }
    }

    fn drop_recovery(&mut self) {
        if let Some(r) = self.file.recovery.take() {
            let _ = std::fs::remove_file(r);
        }
        if let Some((copy, lock)) = self.file.unsaved.take() {
            drop(lock);
            let _ = std::fs::remove_file(copy.with_extension("lock"));
        }
    }

    /// At the start: work of an earlier window that ended without saving is offered.
    pub fn offer_left_behind(&mut self) {
        if let Some(d) = crate::assist::user_dir() {
            self.file.offers = left_behind(&d);
        }
    }

    /// Bring back a recovery copy: its content, under the name of the workspace it is a copy of, and not yet saved.
    pub fn open_recovery(&mut self, o: &Offer) -> Result<(), String> {
        let text = std::fs::read_to_string(&o.copy).map_err(|e| e.to_string())?;
        readable_workspace(&text)?;
        self.new_workspace_now();
        let notes = self.open_workspace_path(&o.copy)?;
        self.file.path = o.of.clone();
        self.file.saved_hash = 0; // not in the workspace's own file until the user saves it
        self.file.recovery = Some(o.copy.clone());
        self.status = format!("The unsaved work is back. Save it to keep it.{}", if notes.is_empty() { String::new() } else { format!(" {} note(s): {}", notes.len(), notes.join(" | ")) });
        Ok(())
    }

    /// Put a recovery copy aside under a name of its own, so the next one does not write over it.
    fn keep_recovery(&mut self, o: &Offer) {
        let stem = o.copy.to_string_lossy().trim_end_matches(COPY_EXT).to_string();
        let to = (1..).map(|n| PathBuf::from(format!("{stem}.recovered-{n}.sfw"))).find(|p| !p.exists()).expect("a free name");
        self.status = match std::fs::rename(&o.copy, &to) {
            Ok(()) => format!("Kept as {}", to.display()),
            Err(e) => format!("Could not rename {}: {e}", o.copy.display()),
        };
        let _ = std::fs::remove_file(o.copy.with_extension("lock"));
    }

    fn offer_dialog(&mut self, ctx: &egui::Context) {
        let Some(o) = self.file.offers.first().cloned() else { return };
        let what = o.of.as_ref().and_then(|p| p.file_name()).map_or("a workspace that was never saved".to_string(), |n| n.to_string_lossy().into_owned());
        let mut choice = None;
        egui::Window::new("Unsaved work found").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
            ui.label(format!("StreamFLOW closed before the last changes to {what} were saved. A copy from {} has them.", o.age()));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Bring it back").strong()).fill(theme::accent_dim())).clicked() {
                    choice = Some(0);
                }
                if ui.button("Keep the copy for later").clicked() {
                    choice = Some(1);
                }
                if ui.button("Delete the copy").clicked() {
                    choice = Some(2);
                }
            });
        });
        let Some(c) = choice else { return };
        self.file.offers.remove(0);
        let rest = std::mem::take(&mut self.file.offers);
        match c {
            0 => {
                if let Err(e) = self.open_recovery(&o) {
                    self.fail(format!("Could not open {}: {e}", o.copy.display()));
                }
                let _ = std::fs::remove_file(o.copy.with_extension("lock"));
                // one can be open at a time: the others are offered again at the next start
                return;
            }
            1 => self.keep_recovery(&o),
            _ => {
                let _ = std::fs::remove_file(&o.copy);
                let _ = std::fs::remove_file(o.copy.with_extension("lock"));
            }
        }
        self.file.offers = rest;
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
        let j = readable_workspace(&text)?;
        let mut notes = self.load_workspace_samples(&j, path.parent());
        self.ws.reset();
        notes.extend(self.apply_workspace_document(&j)?);
        self.session.keep_drawn_scales();
        self.session.evaluate_all(&(0..self.session.samples().len()).collect::<Vec<_>>());
        self.reopen_graphs(&j);
        self.file.path = Some(path.to_path_buf());
        self.mark_saved();
        self.file.changed_files.clear();
        self.file.sums = j.get("checksums").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|c| Some((c.get("file")?.as_str()?.to_string(), (c.get("bytes")?.as_f64()? as u64, c.get("sha256").and_then(Json::as_str).map(str::to_string))))).collect();
        // a different size shows at once; the contents are compared as soon as they have been read
        let found = self.compare_checksums(false);
        if !found.is_empty() {
            notes.push(changed_text(&found));
        }
        Ok(notes)
    }

    fn open_workspace_now(&mut self) {
        let named = self.file.opening.take();
        let Some(path) = named.or_else(|| rfd::FileDialog::new().add_filter("StreamFLOW workspace", &["sfw"]).pick_file()) else { return };
        self.open_workspace_fresh(&path);
    }

    /// A workspace in place of what is open now.
    pub fn open_workspace_fresh(&mut self, path: &Path) {
        // read before anything is closed: a file that is not a workspace leaves the open one as it is
        if let Err(e) = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| readable_workspace(&t).map(|_| ())) {
            self.status = format!("Could not open {}: {e}", path.display());
            return;
        }
        // a workspace replaces the session: start from a clean one so samples of the old workspace do not linger
        self.new_workspace_now();
        self.status = match self.open_workspace_path(path) {
            Ok(w) if w.is_empty() => format!("Opened {}", path.display()),
            Ok(w) => format!("Opened {} with {} note(s): {}", path.display(), w.len(), w.join(" | ")),
            Err(e) => format!("Could not open {}: {e}", path.display()),
        };
        // changes made after the last save, when the program ended before they were saved
        let copy = recovery_path(path);
        let when = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        if copy != path && when(&copy).zip(when(path)).is_some_and(|(c, s)| c > s) {
            self.file.offers = vec![Offer { copy, of: Some(path.to_path_buf()) }];
        }
    }

    /// An empty session (all samples, gates and screens cleared); the interface settings and the AI agent link
    /// (its connection, folder limits and headless mode) are kept.
    pub fn new_workspace_now(&mut self) {
        let nav = self.nav_expanded;
        let autosave = self.file.autosave;
        let ai = std::mem::take(&mut self.ai);
        // the panel being designed is not part of the workspace: it stays, and goes on being kept as it changes
        let pb = std::mem::take(&mut self.pb);
        let (theme, look) = (self.theme_choice, self.look);
        let export = self.pexp.defaults.take();
        self.drop_recovery(); // the work it held was saved or given up
        *self = App::new();
        self.ai = ai;
        // the recorded steps and the last job's report belong to the experiment that was closed
        self.ai.steps.clear();
        self.ai.job_note = None;
        self.pb = pb;
        (self.theme_choice, self.look) = (theme, look);
        if let Some(p) = export {
            self.pexp.set = p.clone();
            self.pexp.defaults = Some(p);
        }
        self.nav_expanded = nav;
        self.file.autosave = autosave;
    }

    /// Take a sample out of the workspace: its events leave the memory, and its gates, compensation and notes go with
    /// it. The others keep all of theirs. Everything on the screens is numbered by sample, so the workspace is put
    /// back from its own document with the files already in memory, the same way as when it is opened.
    pub fn take_out(&mut self, si: usize) -> Result<String, String> {
        let name = self.session.samples().get(si).ok_or("there is no such sample")?.name.clone();
        if self.is_busy() || !self.qc_idle() || self.session.images.deep_job.is_some() {
            return Err("Wait until the running computation has finished, or stop it.".into());
        }
        let doc = self.workspace_document();
        let rest = self.session.take_samples_but(si);
        let mut images = std::mem::take(&mut self.session.images);
        images.links.remove(&name);
        images.walls.remove(&name);
        let (log, spread, guard) = (std::mem::take(&mut self.session.log), self.session.spread.take(), self.session.load_guard.take());
        let (path, module) = (self.file.path.take(), self.module);
        self.new_workspace_now();
        self.file.path = path;
        self.module = module;
        for s in rest {
            self.session.add_sample(s);
        }
        self.session.images = images;
        (self.session.log, self.session.spread, self.session.load_guard) = (log, spread, guard);
        let notes = self.apply_workspace_document(&doc)?;
        self.session.forget_waiting(&name);
        let notes: Vec<String> = notes.into_iter().filter(|n| !n.contains(&name)).collect();
        self.reopen_graphs(&doc);
        self.session.log.extend(notes.iter().cloned());
        let left = self.session.samples().len();
        Ok(format!("{name} is out of the workspace; {left} sample{} left.{}", if left == 1 { "" } else { "s" }, if notes.is_empty() { String::new() } else { format!(" {}", notes.join(" | ")) }))
    }

    pub(super) fn take_out_window(&mut self, ctx: &egui::Context) {
        let Some(si) = self.dlg.take_out.filter(|&s| s < self.session.samples().len()) else {
            self.dlg.take_out = None;
            return;
        };
        let mut choice = None;
        egui::Window::new("Take this sample out?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.label(RichText::new(&self.session.sample(si).name).strong());
            ui.label("Its gates, compensation and notes leave the workspace with it. The file on your disk stays as it is.");
            theme::caption(ui, "The other samples keep everything. Undo starts afresh from here.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Take it out").clicked() {
                    choice = Some(true);
                }
                if ui.button("Keep it").clicked() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    choice = Some(false);
                }
            });
        });
        if let Some(yes) = choice {
            self.dlg.take_out = None;
            if yes {
                match self.take_out(si) {
                    Ok(t) => self.status = t,
                    Err(e) => self.fail(e),
                }
            }
        }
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
                self.drop_recovery();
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
        if self.file.pending.is_none() {
            self.offer_dialog(ctx);
        }
        self.autosave_tick(ctx.input(|i| i.time));
        self.checksum_frame();
    }

    /// Write a recovery copy when it is due and there is something unsaved. `now` is seconds (egui's clock).
    pub fn autosave_tick(&mut self, now: f64) {
        if !self.file.autosave || !self.file.offers.is_empty() || now - self.file.last_autosave < AUTOSAVE_MINUTES * 60.0 {
            return;
        }
        self.file.last_autosave = now;
        if !self.has_unsaved_changes() {
            return;
        }
        let path = self.file.copy_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let doc = self.workspace_document();
        match crate::assist::bridge::write_atomic(&path, &doc.write()) {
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
                    self.file.opening = None;
                }
            }
            Some(1) => self.run_pending(what, ctx),
            Some(2) => {
                self.file.pending = None;
                self.file.opening = None;
            }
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

    #[test]
    fn saving_with_a_file_missing_keeps_its_gates_and_they_come_back_with_the_file() {
        let dir = scratch();
        write_fcs(&dir.join("a.fcs"), 1);
        write_fcs(&dir.join("b.fcs"), 2);
        let mut src = App::new();
        src.load_files(&[dir.join("a.fcs"), dir.join("b.fcs")]);
        for s in 0..2 {
            let g = src.run_tool("create_gate", &j(&format!(r#"{{"sample":{s},"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":50000}}"#)));
            assert!(!g.is_error, "{}", g.text);
        }
        let node = src.session.tree(1).find(&["Cells"]).unwrap();
        let want = src.session.count(1, node);
        let w = dir.join("w.sfw");
        src.write_workspace(&w).unwrap();
        std::fs::rename(dir.join("b.fcs"), dir.join("away.bin")).unwrap();
        let mut app = App::new();
        let notes = app.open_workspace_path(&w).unwrap();
        assert!(notes.iter().any(|n| n.contains("b.fcs")), "{notes:?}");
        assert!(!app.has_unsaved_changes());
        app.write_workspace(&w).unwrap(); // saved over: this used to erase b's gates
        std::fs::rename(dir.join("away.bin"), dir.join("b.fcs")).unwrap();
        // the file opened into the window that had missed it
        app.load_files(&[dir.join("b.fcs")]);
        let n = app.session.tree(1).find(&["Cells"]).expect("the gate is back");
        assert_eq!(app.session.count(1, n), want);
        assert!(app.session.waiting_samples().is_empty());
        // and the workspace opened again with every file there
        let mut again = App::new();
        assert!(again.open_workspace_path(&w).unwrap().is_empty());
        let n = again.session.tree(1).find(&["Cells"]).unwrap();
        assert_eq!(again.session.count(1, n), want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_data_file_changed_after_saving_is_noticed() {
        let dir = scratch();
        let (a, b, w) = (dir.join("a.fcs"), dir.join("b.fcs"), dir.join("w.sfw"));
        write_fcs(&a, 1);
        write_fcs(&b, 2);
        let mut app = App::new();
        app.load_files(&[a.clone(), b.clone()]);
        app.write_workspace(&w).unwrap();
        assert!(!app.has_unsaved_changes(), "the checksums are no change to the work");
        assert_eq!(std::fs::read_to_string(&w).unwrap().matches("sha256").count(), 2);
        let mut same = App::new();
        assert!(same.open_workspace_path(&w).unwrap().is_empty());
        assert!(same.compare_checksums(true).is_empty());
        // other values, the same size
        let mut bytes = std::fs::read(&b).unwrap();
        let n = bytes.len();
        bytes[n - 20] ^= 1;
        std::fs::write(&b, &bytes).unwrap();
        // checksums are remembered by path, size and time: a change within one tick of the clock would keep all three
        std::fs::File::options().write(true).open(&b).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2)).unwrap();
        let mut other = App::new();
        other.open_workspace_path(&w).unwrap();
        // known at once when the checksum was at hand, else once it is worked out; until then the overview says so
        let t = other.run_tool("get_overview", &j("{}")).text;
        assert!(t.contains("still being compared") != t.contains("Changed since"), "{t}");
        other.compare_checksums(true);
        assert_eq!(other.file.changed_files, vec![b.display().to_string()]);
        let t = other.run_tool("get_overview", &j("{}")).text;
        assert!(t.contains("Changed since this workspace was saved: b.fcs"), "{t}");
        // saved again, the file as it is now is the one meant
        other.write_workspace(&w).unwrap();
        assert!(App::new().open_workspace_path(&w).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recovery_copy_is_offered_and_brings_the_work_back_unsaved() {
        let dir = scratch();
        write_fcs(&dir.join("a.fcs"), 1);
        let w = dir.join("w.sfw");
        let mut app = App::new();
        app.load_files(&[dir.join("a.fcs")]);
        app.write_workspace(&w).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        app.run_tool("create_gate", &j(r#"{"parent":[],"name":"Late","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":50000}"#));
        app.autosave_tick(AUTOSAVE_MINUTES * 60.0 + 1.0);
        assert!(recovery_path(&w).is_file());
        drop(app); // the program ended here
        let mut next = App::new();
        next.open_workspace_fresh(&w);
        assert!(next.session.tree(0).find(&["Late"]).is_none());
        let o = next.file.offers[0].clone();
        assert_eq!(o.of.as_deref(), Some(w.as_path()));
        next.open_recovery(&o).unwrap();
        assert!(next.session.tree(0).find(&["Late"]).is_some() && next.has_unsaved_changes());
        assert_eq!(next.file.path.as_deref(), Some(w.as_path()));
        next.write_workspace(&w).unwrap();
        assert!(!recovery_path(&w).exists());
        // never-saved work: only of a window that is gone
        let copy = dir.join("unsaved-1.autosave.sfw");
        std::fs::write(&copy, "{}").unwrap();
        let lock = std::fs::File::create(copy.with_extension("lock")).unwrap();
        lock.try_lock().unwrap();
        assert!(left_behind(&dir).is_empty(), "its window is still open");
        drop(lock);
        assert_eq!(left_behind(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_no_workspace_and_a_cancelled_drop_change_nothing() {
        let dir = scratch();
        write_fcs(&dir.join("a.fcs"), 1);
        let mut app = App::new();
        app.load_files(&[dir.join("a.fcs")]);
        std::fs::write(dir.join("junk.sfw"), "{}").unwrap();
        app.open_workspace_fresh(&dir.join("junk.sfw"));
        assert!(app.status.contains("Could not open") && app.session.samples().len() == 1, "{}", app.status);
        assert!(app.write_workspace(&dir.join("no").join("such").join("w.sfw")).is_err());
        // the panel being designed is not part of the workspace
        app.pb.autosave = true;
        app.new_workspace_now();
        assert!(app.pb.autosave);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two clear populations on CD3 and CD4.
    fn write_two_kinds(path: &Path, seed: usize) {
        let params: Vec<sf_fcs::Param> = ["FSC-A", "SSC-A", "CD3-A", "CD4-A"].iter().map(|n| sf_fcs::Param { name: n.to_string(), stain: String::new(), range: 262_144.0, bits: 32, exponent: "0,0".into() }).collect();
        let ev: Vec<f32> = (0..900)
            .flat_map(|i| {
                let hi = i % 3 == 0;
                let w = |k: usize| ((i * 7919 + seed * 31 + k * 613) % 997) as f32 / 997.0;
                let (a, b) = if hi { (9000.0, 7000.0) } else { (300.0, 200.0) };
                [50_000.0 + 9000.0 * w(1), 20_000.0 + 5000.0 * w(2), a * (0.8 + 0.4 * w(3)), b * (0.8 + 0.4 * w(4))]
            })
            .collect();
        std::fs::write(path, sf_fcs::write_fcs(&params, &ev, &[]).unwrap()).unwrap();
    }

    #[test]
    fn a_saved_workspace_brings_back_the_map_the_clusters_the_colours_the_doses_and_the_open_graphs() {
        let dir = scratch();
        let files = [dir.join("a.fcs"), dir.join("b.fcs")];
        write_two_kinds(&files[0], 1);
        write_two_kinds(&files[1], 2);
        let mut app = App::new();
        app.set_headless();
        app.load_files(&files);
        let run = |app: &mut App, name: &str, input: &str| {
            let out = app.run_tool(name, &j(input));
            assert!(!out.is_error, "{name}: {}", out.text);
            out.text
        };
        run(&mut app, "create_gate", r#"{"sample":1,"parent":[],"name":"Cells","type":"interval","x_channel":"FSC-A","x_min":0,"x_max":55000}"#);
        run(&mut app, "run_dim_reduction", r#"{"markers":["CD3-A","CD4-A"],"events_per_sample":300,"method":"umap","n_neighbors":12,"seed":5}"#);
        run(&mut app, "wait_for_job", "{}");
        run(&mut app, "run_clustering", r#"{"method":"flowsom","k":2,"seed":3}"#);
        run(&mut app, "wait_for_job", "{}");
        app.put_names(&[0], "Bright ones");
        app.approve_now(&[0], crate::embed::Scope::FullFile);
        app.disc.thresholds.insert("CD3-A".into(), 2.5);
        let node = app.session.tree(1).find(&["Cells"]).unwrap();
        app.ws.gate_colors.insert((1, node), [10, 200, 30]);
        app.assays.doses = vec!["0.5".into(), String::new()];
        app.assays.neg = vec![false, true];
        app.assays.channel = "CD4-A".into();
        app.open_tab(1, node).unwrap();
        app.session.windows.last_mut().unwrap().kind = crate::density::PlotKind::Contour;
        assert!(app.has_unsaved_changes());
        let w = dir.join("w.sfw");
        app.write_workspace(&w).unwrap();
        assert!(!app.has_unsaved_changes());

        let mut back = App::new();
        back.set_headless();
        let notes = back.open_workspace_path(&w).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert!(!back.has_unsaved_changes(), "opening changes nothing");
        let (a, b) = (&app.disc, &back.disc);
        let (ia, ib) = (a.input.as_ref().unwrap(), b.input.as_ref().unwrap());
        assert_eq!(ia.rows, ib.rows);
        assert_eq!(ia.feats, ib.feats, "the marker values are read again from the files");
        assert_eq!(ia.request, ib.request);
        let (xa, xb) = (&a.emb.as_ref().unwrap().xy, &b.emb.as_ref().unwrap().xy);
        assert!(xa.len() == xb.len() && xa.iter().zip(xb.iter()).all(|(p, q)| (p - q).abs() < 1e-3));
        let (ca, cb) = (a.clus.as_ref().unwrap(), b.clus.as_ref().unwrap());
        assert_eq!((&ca.labels, &ca.counts, ca.actual, &ca.request.k), (&cb.labels, &cb.counts, cb.actual, &cb.request.k));
        assert_eq!(a.names, b.names);
        assert_eq!(b.look.given[&0], "Bright ones");
        assert_eq!(a.look.placed[0].as_ref().unwrap().nodes, b.look.placed[0].as_ref().unwrap().nodes);
        assert_eq!(a.thresholds, b.thresholds);
        assert_eq!((b.per_sample, b.n_neighbors, b.seed), (300, 12, a.seed));
        // the model that places every event is made again, and is the same
        assert!(cb.model.is_none() && b.remodel);
        back.remodel_now();
        let again = back.disc.clus.as_ref().unwrap();
        assert_eq!(again.model.as_ref().expect("the same clusters came out").predict(&ia.feats, ia.n()).unwrap(), ca.model.as_ref().unwrap().predict(&ia.feats, ia.n()).unwrap());

        let node = back.session.tree(1).find(&["Cells"]).unwrap();
        assert_eq!(back.ws.gate_colors.get(&(1, node)), Some(&[10, 200, 30]));
        assert_eq!((back.assays.doses.clone(), back.assays.neg.clone(), back.assays.channel.as_str()), (vec!["0.5".to_string(), String::new()], vec![false, true], "CD4-A"));
        let g = back.session.windows.last().unwrap();
        assert_eq!((g.sample, g.node, g.kind), (1, node, crate::density::PlotKind::Contour));

        // without one of the files the map cannot be shown; everything else opens, and it says so
        std::fs::remove_file(&files[1]).unwrap();
        let mut part = App::new();
        let notes = part.open_workspace_path(&w).unwrap();
        assert!(notes.iter().any(|n| n.contains("saved map and clusters")), "{notes:?}");
        assert!(part.disc.clus.is_none() && part.session.samples().len() == 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
