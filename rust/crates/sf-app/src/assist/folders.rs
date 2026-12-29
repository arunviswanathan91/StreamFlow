//! Where AI agents may read files from and write files to. Every command that takes a file or folder is checked here
//! before it runs ([`check_command`]). By default agents read from the user's own folder (C:\Users\<name>) and write
//! only to Documents\StreamFLOW; the F2 panel can change both to chosen folders, or allow anywhere. The agent cannot
//! change these settings: no command does, they live in the user's settings file and are set in the app's own panel.
//!
//! Whatever the settings say, a path must be a full local path (no relative, network or device paths, no `:` after the
//! drive), each command reads and writes only its own kinds of file (export_statistics .csv/.xlsx, save_workspace
//! .sfw …), and some places are never written: AppData (where programs keep settings and the Startup folder lives),
//! StreamFLOW's own settings folder, hidden folders such as .ssh or .claude, the Start Menu, and program or script
//! files. A file that exists and was not written by an agent in this session is replaced only when the command says
//! `"overwrite": true`.

use sf_core::json::Json;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// A file larger than this is not opened for an agent.
pub const MAX_OPEN_BYTES: u64 = 4 << 30;

#[derive(Debug, Clone, PartialEq)]
pub struct Folders {
    /// `None`: anywhere.
    pub read: Option<Vec<PathBuf>>,
    pub write: Option<Vec<PathBuf>>,
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

/// The user's Documents folder (where Windows really keeps it, e.g. moved into OneDrive), else `<home>\Documents`.
pub fn documents() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(d) = known_documents() {
        return Some(d);
    }
    home().map(|h| h.join("Documents"))
}

#[cfg(windows)]
fn known_documents() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[repr(C)]
    struct Guid {
        a: u32,
        b: u16,
        c: u16,
        d: [u8; 8],
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: *mut std::ffi::c_void, out: *mut *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(p: *mut std::ffi::c_void);
    }
    // FOLDERID_Documents
    const DOCUMENTS: Guid = Guid { a: 0xFDD3_9AD0, b: 0x238F, c: 0x46AF, d: [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7] };
    let mut p: *mut u16 = std::ptr::null_mut();
    // SAFETY: documented call; the returned string is NUL-terminated and freed with CoTaskMemFree (also on failure)
    let hr = unsafe { SHGetKnownFolderPath(&DOCUMENTS, 0, std::ptr::null_mut(), &mut p) };
    let out = if hr >= 0 && !p.is_null() {
        let len = (0..32_768).take_while(|&i| unsafe { *p.add(i) } != 0).count();
        Some(PathBuf::from(std::ffi::OsString::from_wide(unsafe { std::slice::from_raw_parts(p, len) })))
    } else {
        None
    };
    if !p.is_null() {
        unsafe { CoTaskMemFree(p.cast()) };
    }
    out.filter(|d| d.is_absolute())
}

/// Where agents write by default: Documents\StreamFLOW (made on first use).
pub fn default_write_dir() -> Option<PathBuf> {
    documents().map(|d| d.join("StreamFLOW"))
}

/// Where agents read by default: the user's own folder (and the default write folder, if Documents is elsewhere).
pub fn default_read_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = home().into_iter().collect();
    if let Some(w) = default_write_dir() {
        if !v.iter().any(|h| inside(&resolve(&w), &resolve(h))) {
            v.push(w);
        }
    }
    v
}

impl Folders {
    /// Anywhere (tests, and when the user chose it). The places that are never written stay refused.
    pub fn anywhere() -> Folders {
        Folders { read: None, write: None }
    }

    /// The defaults: read the user's own folder, write Documents\StreamFLOW.
    pub fn defaults() -> Folders {
        Folders { read: Some(default_read_dirs()), write: Some(default_write_dir().into_iter().collect()) }
    }

    /// From the settings (`read_folders` / `write_folders`: a list, or "anywhere"); default [`Folders::defaults`].
    pub fn from_settings(s: &Json) -> Folders {
        let d = Folders::defaults();
        let list = |key: &str, default: Option<Vec<PathBuf>>| -> Option<Vec<PathBuf>> {
            match s.get(key) {
                Some(Json::Str(a)) if a == "anywhere" => None,
                Some(Json::Arr(a)) => Some(a.iter().filter_map(|v| v.as_str().map(PathBuf::from)).collect()),
                _ => default,
            }
        };
        Folders { read: list("read_folders", d.read), write: list("write_folders", d.write) }
    }

    pub fn to_settings(&self, s: Json) -> Json {
        let v = |l: &Option<Vec<PathBuf>>| match l {
            None => Json::Str("anywhere".into()),
            Some(v) => Json::Arr(v.iter().map(|p| Json::Str(p.display().to_string())).collect()),
        };
        s.with("read_folders", v(&self.read)).with("write_folders", v(&self.write))
    }

    /// Fine, or why not, in words the agent can act on.
    pub fn check(&self, path: &Path, write: bool) -> Result<(), String> {
        let Some(roots) = (if write { &self.write } else { &self.read }) else { return Ok(()) };
        let p = resolve(path);
        if roots.iter().any(|r| inside(&p, &resolve(r))) {
            return Ok(());
        }
        Err(format!(
            "refused: AI agents may {} files only in {} ({} is outside). The user can change this in StreamFLOW's AI agent panel (F2); ask them, or use one of those folders.",
            if write { "write" } else { "read" },
            if roots.is_empty() { "no folder".to_string() } else { roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ") },
            path.display()
        ))
    }

    pub fn describe(&self) -> String {
        let l = |v: &Option<Vec<PathBuf>>| match v {
            None => "anywhere".to_string(),
            Some(v) if v.is_empty() => "nowhere".to_string(),
            Some(v) => v.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("; "),
        };
        format!(
            "You may read files from: {}.\nYou may write files to: {}.\n(Set by the user in StreamFLOW's AI agent panel; paths elsewhere are refused.)\n{}",
            l(&self.read),
            l(&self.write),
            rules()
        )
    }
}

/// Every command that takes a file, for [`rules`] (ALTRA-1: a hand-written list went out of date).
const FILE_COMMANDS: [&str; 27] = [
    "open_files", "open_workspace", "apply_gating_template", "create_sample_group", "verify_certificate", "check_spectral_library", "save_workspace", "export_statistics", "gating_strategy",
    "save_gating_template", "export_flowjo_workspace", "export_map", "export_plot", "summary_plot", "save_analysis_log", "save_certificate", "save_spectral_library", "export_events", "read_analysis_steps",
    "link_images", "image_wall", "replay_analysis", "qc_report", "annotate_cells", "open_images", "save_image_classifier", "load_image_classifier",
];

/// The rules that hold whatever the folder settings say (told to agents and shown in the F2 panel): which kinds of
/// file each command takes, from [`file_arg`] itself.
pub fn rules() -> String {
    let mut kinds = Vec::new();
    for t in FILE_COMMANDS {
        let Some(a) = file_arg(t) else { continue };
        kinds.push(match a.access {
            Access::Folder => format!("{t} writes into a folder"),
            Access::ReadFolder => format!("{t} reads a folder of image files or a {} file", a.exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join("/")),
            _ => format!("{t} {} {}", if a.access == Access::Read { "reads" } else { "writes" }, a.exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join("/")),
        });
    }
    if !cfg!(windows) {
        return format!(
            "Always: give full paths (/.../file.ext); relative paths are refused. Each command takes only its own kinds of file: {}. Never written: the Library folder on a Mac, StreamFLOW's settings folder, hidden folders (.ssh, .claude, .cursor ...), and program or script files (.sh, .command, .app, .py ...). An existing file you did not write in this session is replaced only with \"overwrite\": true (ask the user first). Files larger than 4 GB are not opened.",
            kinds.join(", ")
        );
    }
    format!(
        "Always: give full paths (C:\\...\\file.ext); relative, network (\\\\server) and device paths are refused. Each command takes only its own kinds of file: {}. Never written: AppData, StreamFLOW's settings folder, hidden folders (.ssh, .claude, .cursor ...), the Start Menu and Startup folders, and program or script files (.exe, .cmd, .ps1, .js, .lnk ...). An existing file you did not write in this session is replaced only with \"overwrite\": true (ask the user first). Files larger than 4 GB are not opened.",
        kinds.join(", ")
    )
}

/// The real, absolute path: `..` and `.` removed, links and 8.3 short names resolved through the deepest part that
/// exists (a file being written does not exist yet).
pub fn resolve(p: &Path) -> PathBuf {
    let clean = lexical(p);
    let mut existing = clean.clone();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.file_name().map(|f| f.to_os_string()), existing.parent().map(Path::to_path_buf)) {
            (Some(f), Some(parent)) => {
                rest.push(f);
                existing = parent;
            }
            _ => return clean,
        }
    }
    let mut out = std::fs::canonicalize(&existing).unwrap_or(existing);
    for f in rest.into_iter().rev() {
        out.push(f);
    }
    out
}

/// Absolute, with `..` and `.` taken out by their text (as Windows itself does).
fn lexical(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(p) };
    let mut clean = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other.as_os_str()),
        }
    }
    clean
}

fn norm(x: &Path) -> String {
    let s = x.display().to_string();
    if cfg!(windows) {
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).replace('/', "\\");
        s.trim_end_matches('\\').to_lowercase()
    } else {
        // here a backslash is a letter like any other: "data\secret" is a file beside the folder "data", not in it
        s.trim_end_matches('/').to_string()
    }
}

fn inside(p: &Path, root: &Path) -> bool {
    let (p, r) = (norm(p), norm(root));
    !r.is_empty() && (p == r || p.starts_with(&format!("{r}{}", std::path::MAIN_SEPARATOR)))
}

/// The identity of a file, for the files agents have written in this session.
pub fn key(p: &Path) -> String {
    norm(&resolve(p))
}

/// A path as an agent gave it, made ready to check and use: trimmed, and refused unless it is a full local path.
pub fn agent_path(raw: &str) -> Result<PathBuf, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("refused: an empty path".into());
    }
    if s.chars().any(|c| c.is_control()) {
        return Err("refused: the path contains control characters".into());
    }
    if cfg!(windows) {
        let b = s.as_bytes();
        if s.starts_with("\\\\") || s.starts_with("//") || s.starts_with("\\/") || s.starts_with("/\\") {
            return Err(format!("refused: {s} is a network or device path (\\\\server\\share, \\\\?\\, \\\\.\\); use a folder on this computer, e.g. C:\\Users\\you\\Documents\\StreamFLOW"));
        }
        if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')) {
            return Err(format!("refused: '{s}' is not a full path; give one that starts with a drive, e.g. C:\\Users\\you\\Documents\\StreamFLOW\\results.csv"));
        }
        if s[2..].contains(':') {
            return Err(format!("refused: '{s}' has ':' after the drive (an alternate data stream)"));
        }
        if s.contains(['*', '?', '"', '<', '>', '|']) {
            return Err(format!("refused: '{s}' contains a character Windows does not allow in file names"));
        }
        for part in s[3..].split(['\\', '/']).filter(|p| !p.is_empty() && *p != "." && *p != "..") {
            if part.ends_with('.') || part.ends_with(' ') {
                return Err(format!("refused: '{part}' ends in a dot or a space, which Windows silently drops"));
            }
            let stem = part.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
            let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
            if device {
                return Err(format!("refused: '{part}' is the name of a Windows device"));
            }
        }
    } else if !s.starts_with('/') {
        return Err(format!("refused: '{s}' is not a full path; give one that starts with /"));
    }
    Ok(PathBuf::from(s))
}

/// Program and script files: never written by an agent.
const EXECUTABLE: [&str; 52] = [
    "exe", "dll", "bat", "cmd", "com", "scr", "pif", "cpl", "msi", "msp", "mst", "msc", "ps1", "psm1", "psd1", "ps1xml", "vbs", "vbe", "js", "jse", "wsf", "wsh", "ws", "hta", "lnk", "url", "reg", "inf", "sys", "drv", "ocx",
    "jar", "py", "pyw", "sh", "scf", "appref-ms", "settingcontent-ms", "library-ms", "application",
    // macOS and Linux
    "app", "command", "workflow", "scpt", "applescript", "plist", "dylib", "so", "pkg", "dmg", "desktop", "service",
];

/// The file begins "FCS" followed by a version digit ("FCS2.0", "FCS3.1"): an FCS file whatever its name.
fn has_fcs_magic(p: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 6];
    // (opening a pipe would wait for a writer that never comes)
    std::fs::metadata(p).is_ok_and(|m| m.is_file()) && std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head.starts_with(b"FCS") && head[3].is_ascii_digit() && head[4] == b'.'
}

fn extension(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Why `p` may never be written by an agent, whatever the folder settings say.
pub fn write_refusal(p: &Path) -> Option<String> {
    let ext = extension(p);
    if EXECUTABLE.contains(&ext.as_str()) {
        return Some(format!("refused: AI agents never write program or script files (.{ext})"));
    }
    let temp = resolve(&std::env::temp_dir());
    let user = super::user_dir();
    let appdata: Vec<PathBuf> = [std::env::var_os("APPDATA").map(PathBuf::from), std::env::var_os("LOCALAPPDATA").map(PathBuf::from), home().map(|h| h.join(if cfg!(target_os = "macos") { "Library" } else { "AppData" }))].into_iter().flatten().collect();
    for q in [lexical(p), resolve(p)] {
        if user.as_ref().is_some_and(|u| inside(&q, &resolve(u)) || inside(&q, &lexical(u))) {
            return Some("refused: AI agents never write into StreamFLOW's own settings folder".into());
        }
        // AppData holds other programs' settings and the Startup folder; the temporary folder inside it is harmless
        if appdata.iter().any(|a| inside(&q, &resolve(a)) || inside(&q, &lexical(a))) && !inside(&q, &temp) {
            return Some(format!("refused: AI agents never write into {} ({})", if cfg!(target_os = "macos") { "the Library folder" } else { "AppData" }, p.display()));
        }
        for c in q.components() {
            if let Component::Normal(n) = c {
                let n = n.to_string_lossy();
                if n.starts_with('.') {
                    return Some(format!("refused: AI agents never write into hidden folders such as {n} (they hold settings and keys)"));
                }
                if n.eq_ignore_ascii_case("start menu") || n.eq_ignore_ascii_case("startup") {
                    return Some(format!("refused: AI agents never write into the {n} folder"));
                }
            }
        }
    }
    None
}

/// How a command uses files.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Access {
    Read,
    Write,
    /// A folder the command writes files into (it names them itself).
    Folder,
    /// A folder the command reads files from (link_images), or one file of the listed kinds.
    ReadFolder,
}

/// A command's file argument: its key, how it is used, and the kinds of file (extensions) it takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileArg {
    pub key: &'static str,
    pub access: Access,
    pub exts: &'static [&'static str],
}

/// Every command that takes a file or a folder. A command not listed takes none.
pub fn file_arg(tool: &str) -> Option<FileArg> {
    use Access::*;
    let (key, access, exts): (&'static str, Access, &'static [&'static str]) = match tool {
        "open_files" => ("paths", Read, &["fcs", "lmd", "wsp", "csv", "tsv"]),
        "create_sample_group" | "annotate_cells" => ("path", Read, &["csv", "tsv", "txt"]),
        "open_workspace" => ("path", Read, &["sfw", "wsp"]),
        "apply_gating_template" => ("path", Read, &["sfg", "xml"]),
        "save_workspace" => ("path", Write, &["sfw"]),
        "export_statistics" => ("path", Write, &["csv", "xlsx"]),
        "gating_strategy" => ("path", Write, &["png", "tiff", "tif", "webp", "svg", "pdf"]),
        "save_gating_template" => ("path", Write, &["sfg"]),
        "export_flowjo_workspace" => ("path", Write, &["wsp"]),
        "export_map" => ("path", Write, &["csv", "png", "tiff", "tif", "webp", "svg", "pdf"]),
        "export_plot" => ("path", Write, &["png", "tiff", "tif", "webp", "svg", "pdf"]),
        "qc_report" => ("path", Write, &["png", "tiff", "tif", "webp", "svg", "pdf"]),
        "summary_plot" => ("path", Write, &["png", "tiff", "tif", "webp", "svg", "pdf", "csv", "pzfx"]),
        "save_analysis_log" => ("path", Write, &["md", "txt", "html"]),
        "save_certificate" => ("path", Write, &["json"]),
        "verify_certificate" => ("path", Read, &["json"]),
        "save_spectral_library" => ("path", Write, &["sfl"]),
        "check_spectral_library" => ("path", Read, &["sfl"]),
        "read_analysis_steps" | "replay_analysis" => ("path", Read, &["md", "txt", "sfw"]),
        "export_events" => ("folder", Folder, &[]),
        // a folder of images (read, never written), or an Amnis .cif file
        "link_images" | "open_images" => ("path", ReadFolder, &["cif", "rif"]),
        "save_image_classifier" => ("path", Write, &["sfdeep"]),
        "load_image_classifier" => ("path", Read, &["sfdeep"]),
        "image_wall" => ("path", Write, &["png"]),
        _ => return None,
    };
    Some(FileArg { key, access, exts })
}

/// Input keys that name files or folders.
pub const PATH_KEYS: [&str; 5] = ["path", "paths", "folder", "out", "output"];

/// A command's input after its files were checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    /// The input with every path in exactly the form that was checked (the command must use this one).
    pub input: Json,
    /// Files the command will write.
    pub writes: Vec<PathBuf>,
    /// The folder it writes into (export_events).
    pub folder: Option<PathBuf>,
}

/// May an agent write the file `p` with this command? (folders, places never written, the command's own kinds of
/// file, and no replacing a file it did not write unless `overwrite`).
pub fn check_write(tool: &str, p: &Path, exts: &[&str], folders: &Folders, created: &HashSet<String>, overwrite: bool, own_file: bool) -> Result<(), String> {
    folders.check(p, true)?;
    if let Some(why) = write_refusal(p) {
        return Err(why);
    }
    let ext = extension(p);
    if !exts.is_empty() && !exts.contains(&ext.as_str()) {
        return Err(format!("refused: {tool} writes only {} files, not '{}'", exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", "), p.display()));
    }
    if let Ok(m) = std::fs::symlink_metadata(p) {
        if m.file_type().is_symlink() {
            return Err(format!("refused: {} is a link; give the real file's path", p.display()));
        }
        if m.is_dir() {
            return Err(format!("{} is a folder; give a file name inside it", p.display()));
        }
        if !own_file && !overwrite && !created.contains(&key(p)) {
            return Err(format!(
                "refused: {} already exists and was not written by an AI agent in this StreamFLOW session. Choose a new file name, or, if the user agrees to replace it, send the command again with \"overwrite\": true.",
                p.display()
            ));
        }
    }
    Ok(())
}

/// Make Documents\StreamFLOW when a file is about to be written into it for the first time.
fn make_default_dir(p: &Path) {
    if let Some(d) = default_write_dir() {
        if !d.exists() && inside(&resolve(p), &resolve(&d)) {
            let _ = std::fs::create_dir_all(&d);
        }
    }
}

/// Check every file and folder a command names, before it runs. `created`: files agents wrote in this session;
/// `current_workspace`: the open workspace's file (save_workspace without a path writes it, and may replace it).
pub fn check_command(tool: &str, input: &Json, folders: &Folders, created: &HashSet<String>, current_workspace: Option<&Path>) -> Result<Checked, String> {
    let rule = file_arg(tool);
    for k in PATH_KEYS {
        if input.get(k).is_some_and(|v| *v != Json::Null) && rule.map_or(true, |r| r.key != k) {
            return Err(format!("{tool} takes no '{k}'"));
        }
    }
    let mut out = Checked { input: input.clone(), writes: Vec::new(), folder: None };
    let Some(rule) = rule else { return Ok(out) };
    let overwrite = input.get("overwrite").and_then(Json::as_bool) == Some(true);
    let mut paths: Vec<PathBuf> = Vec::new();
    let new_value = match input.get(rule.key) {
        None | Some(Json::Null) => None,
        Some(Json::Str(s)) if s.trim().is_empty() => None,
        Some(Json::Str(s)) if rule.key != "paths" => {
            let p = agent_path(s)?;
            paths.push(p.clone());
            Some(Json::Str(p.display().to_string()))
        }
        Some(Json::Arr(a)) if rule.key == "paths" => {
            let mut v = Vec::new();
            for x in a {
                let p = agent_path(x.as_str().ok_or("'paths' must be a list of file paths")?)?;
                v.push(Json::Str(p.display().to_string()));
                paths.push(p);
            }
            Some(Json::Arr(v))
        }
        Some(_) => return Err(format!("'{}' must be {}", rule.key, if rule.key == "paths" { "a list of file paths" } else { "a file path" })),
    };
    if let Json::Obj(m) = &mut out.input {
        match new_value {
            Some(v) => {
                m.insert(rule.key.to_string(), v);
            }
            None => {
                m.remove(rule.key);
            }
        }
    }
    let own = |p: &Path| current_workspace.is_some_and(|c| key(c) == key(p));
    match rule.access {
        Access::Read => {
            for p in &paths {
                folders.check(p, false)?;
                let ext = extension(p);
                // CellQuest-era FCS 2.0 files carry no .fcs ("!TNF2598.002"): one that opens with the FCS magic is
                // still an FCS file (S08-2). Read only after the folder check above has passed.
                if !rule.exts.contains(&ext.as_str()) && !(rule.exts.contains(&"fcs") && has_fcs_magic(p)) {
                    return Err(format!("refused: {tool} reads only {} files, not '{}'", rule.exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", "), p.display()));
                }
                if let Ok(m) = std::fs::metadata(p) {
                    if m.len() > MAX_OPEN_BYTES {
                        return Err(format!("refused: {} is {:.1} GB; files over 4 GB are not opened for an agent (the user can open it with File > Open)", p.display(), m.len() as f64 / 1e9));
                    }
                }
            }
        }
        Access::Write => {
            if paths.is_empty() && tool == "save_workspace" {
                // no path: the open workspace's own file
                if let Some(c) = current_workspace {
                    check_write(tool, c, rule.exts, folders, created, overwrite, true)?;
                    out.writes.push(c.to_path_buf());
                }
            }
            for p in &paths {
                check_write(tool, p, rule.exts, folders, created, overwrite, tool == "save_workspace" && own(p))?;
                make_default_dir(p);
                out.writes.push(p.clone());
            }
        }
        Access::Folder => {
            for p in &paths {
                folders.check(p, true)?;
                if let Some(why) = write_refusal(p) {
                    return Err(why);
                }
                if std::fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir()) {
                    return Err(format!("{} is a file, not a folder", p.display()));
                }
                make_default_dir(p);
                out.folder = Some(p.clone());
            }
        }
        Access::ReadFolder => {
            for p in &paths {
                folders.check(p, false)?;
                if !p.is_dir() && !rule.exts.contains(&extension(p).as_str()) {
                    return Err(format!("refused: {tool} reads a folder of images or a {} file, not '{}'", rule.exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", "), p.display()));
                }
            }
        }
    }
    Ok(out)
}

/// A file name a command made up (export_events): one plain name inside `folder`, never written where agents may
/// not write, and not replacing a file agents did not write unless `overwrite`.
pub fn check_generated(folder: &Path, name: &str, created: &HashSet<String>, overwrite: bool) -> Result<PathBuf, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['\\', '/', ':']) {
        return Err(format!("refused: '{name}' is not a plain file name"));
    }
    // names Windows gives to devices, or quietly changes
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = |d: &str| stem.strip_prefix(d).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    if name.contains(|c: char| c.is_control() || "<>\"|?*".contains(c)) || name.ends_with(['.', ' ']) || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        return Err(format!("refused: '{}' cannot be a file name on every system", name.escape_debug()));
    }
    let p = folder.join(name);
    if let Some(why) = write_refusal(&p) {
        return Err(why);
    }
    if let Ok(m) = std::fs::symlink_metadata(&p) {
        if m.file_type().is_symlink() || m.is_dir() {
            return Err(format!("refused: {} is a link or a folder", p.display()));
        }
        if !overwrite && !created.contains(&key(&p)) {
            return Err(format!(
                "refused: {} already exists and was not written by an AI agent in this StreamFLOW session. Choose another folder, or, if the user agrees to replace the files, send the command again with \"overwrite\": true.",
                p.display()
            ));
        }
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backslash_is_a_letter_outside_windows_and_device_names_are_refused() {
        let made = HashSet::new();
        for n in ["CON", "nul.fcs", "com1.csv", "a.", "a ", "a\nb.fcs", "a?.fcs"] {
            assert!(check_generated(&std::env::temp_dir(), n, &made, false).is_err(), "{n:?}");
        }
        if !cfg!(windows) {
            assert!(!inside(Path::new("/home/u/data\\secret.fcs"), Path::new("/home/u/data")));
            assert!(inside(Path::new("/home/u/data/a.fcs"), Path::new("/home/u/data")));
        }
    }

    fn s(p: &Path) -> Json {
        Json::Str(p.display().to_string())
    }

    #[test]
    fn paths_outside_the_allowed_folders_are_refused() {
        let base = std::env::temp_dir().join(format!("sf-folders-{}", std::process::id()));
        let (ok, other) = (base.join("data"), base.join("elsewhere"));
        std::fs::create_dir_all(&ok).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let f = Folders { read: Some(vec![ok.clone()]), write: Some(vec![ok.join("out")]) };
        assert!(f.check(&ok.join("a.fcs"), false).is_ok());
        assert!(f.check(&ok.join("out").join("new").join("x.csv"), true).is_ok(), "a file to be written need not exist");
        let e = f.check(&ok.join("a.csv"), true).unwrap_err();
        assert!(e.contains("refused") && e.contains("write"), "{e}");
        assert!(f.check(&other.join("a.fcs"), false).is_err());
        // .. cannot climb out, and a name that merely starts like the folder is not inside it
        assert!(f.check(&ok.join("..").join("elsewhere").join("a.fcs"), false).is_err());
        assert!(f.check(&base.join("data2").join("a.fcs"), false).is_err());
        assert!(Folders::anywhere().check(Path::new(r"C:\Windows\System32\x.csv"), true).is_ok());
        let none = Folders { read: Some(vec![]), write: Some(vec![]) };
        assert!(none.check(&ok.join("a.fcs"), false).is_err());
        // settings round trip; the default reads the user's own folder and writes Documents\StreamFLOW
        let s = f.to_settings(Json::obj());
        assert_eq!(Folders::from_settings(&s), f);
        assert_eq!(Folders::from_settings(&Folders::anywhere().to_settings(Json::obj())), Folders::anywhere());
        let d = Folders::from_settings(&Json::obj());
        assert_eq!(d, Folders::defaults());
        assert!(d.read.as_ref().is_some_and(|v| !v.is_empty()));
        assert!(d.write.as_ref().is_some_and(|v| v.len() == 1 && v[0].ends_with("StreamFLOW") && v[0].parent().is_some_and(|p| p.file_name().is_some())), "{d:?}");
        assert!(d.describe().contains("overwrite") && d.describe().contains(".csv"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn agent_paths_must_be_full_local_paths() {
        #[cfg(windows)]
        {
            assert_eq!(agent_path("  C:\\Users\\x\\a.csv \n").unwrap(), PathBuf::from(r"C:\Users\x\a.csv"), "trimmed");
            assert!(agent_path("C:/Users/x/a.csv").is_ok());
            for bad in [
                " ",
                "a.csv",
                r"Documents\a.csv",
                r"\Windows\x.csv",
                "C:a.csv",
                r"\\server\share\a.csv",
                r"\\?\C:\Windows\a.csv",
                r"\\.\PhysicalDrive0",
                "//server/share/a.csv",
                r"C:\x\a.csv:evil",
                r"C:\x\a.csv::$DATA",
                r"C:\x\a.cmd.",
                r"C:\x\dir \a.csv",
                r"C:\x\dir.\a.csv",
                r"C:\x\CON.csv",
                r"C:\x\com1.csv",
                r"C:\x\a?.csv",
                "C:\\x\\a\u{0}.csv",
            ] {
                assert!(agent_path(bad).is_err(), "{bad:?}");
            }
        }
    }

    #[test]
    fn some_places_and_kinds_of_file_are_never_written() {
        let home = home().unwrap();
        #[cfg(windows)]
        for p in [
            home.join(r"AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\x.csv"),
            home.join(r"AppData\Local\x.csv"),
            home.join(r".ssh\authorized_keys.csv"),
            home.join(r".claude\settings.csv"),
            home.join(r"Documents\StreamFLOW\.hidden\x.csv"),
            home.join(r"Documents\x.cmd"),
            home.join(r"Documents\x.PS1"),
            home.join(r"Documents\x.lnk"),
            PathBuf::from(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\StartUp\x.csv"),
        ] {
            assert!(write_refusal(&p).is_some(), "{}", p.display());
        }
        if let Some(u) = super::super::user_dir() {
            assert!(write_refusal(&u.join("agents.csv")).is_some());
        }
        assert_eq!(write_refusal(&home.join("Documents").join("StreamFLOW").join("x.csv")), None);
        // the temporary folder (inside AppData) is not a place programs start from
        assert_eq!(write_refusal(&std::env::temp_dir().join("sf-x").join("a.csv")), None);
    }

    #[test]
    fn commands_take_only_their_own_kinds_of_file_and_never_replace_a_strangers_file() {
        let base = std::env::temp_dir().join(format!("sf-guard-{}", super::super::bridge::new_token()));
        std::fs::create_dir_all(&base).unwrap();
        let any = Folders::anywhere();
        let mut created = HashSet::new();
        let stats = |p: &Path, extra: Option<(&str, Json)>| {
            let mut i = Json::obj().with("path", s(p)).with("populations", Json::Arr(vec![]));
            if let Some((k, v)) = extra {
                i = i.with(k, v);
            }
            i
        };
        // the attack: a "CSV" with a script's extension
        let e = check_command("export_statistics", &stats(&base.join("x.cmd"), None), &any, &created, None).unwrap_err();
        assert!(e.contains("refused"), "{e}");
        assert!(check_command("export_statistics", &stats(&base.join("x.txt"), None), &any, &created, None).unwrap_err().contains(".csv, .xlsx"));
        assert!(check_command("save_gating_template", &Json::obj().with("path", s(&base.join("t.json"))), &any, &created, None).is_err());
        assert!(check_command("export_plot", &Json::obj().with("path", s(&base.join("p.jpg"))), &any, &created, None).is_err());
        assert!(check_command("open_files", &Json::obj().with("paths", Json::Arr(vec![s(&base.join("id_rsa"))])), &any, &created, None).is_err());
        // S08-2: a CellQuest FCS 2.0 file without .fcs opens when it starts with the FCS magic; other files do not
        std::fs::write(base.join("!TNF2598.002"), b"FCS2.0    000058").unwrap();
        std::fs::write(base.join("notes.002"), b"FCSx is not a header").unwrap();
        assert!(check_command("open_files", &Json::obj().with("paths", Json::Arr(vec![s(&base.join("!TNF2598.002"))])), &any, &created, None).is_ok());
        assert!(check_command("open_files", &Json::obj().with("paths", Json::Arr(vec![s(&base.join("notes.002"))])), &any, &created, None).is_err());
        assert!(check_command("create_sample_group", &Json::obj().with("path", s(&base.join("!TNF2598.002"))), &any, &created, None).is_err(), "only commands that read .fcs take it");
        // a path with spaces around it is checked and used trimmed
        let padded = Json::Str(format!("  {}  ", base.join("s.csv").display()));
        let c = check_command("export_statistics", &Json::obj().with("path", padded).with("populations", Json::Arr(vec![])), &any, &created, None).unwrap();
        assert_eq!(c.input.get("path").and_then(Json::as_str), Some(base.join("s.csv").display().to_string().as_str()));
        assert_eq!(c.writes, vec![base.join("s.csv")]);
        assert!(c.input.get("populations").is_some(), "the rest of the input is kept");
        // a leading space no longer turns an absolute path into a relative one
        assert!(check_command("export_statistics", &Json::obj().with("path", Json::Str(" relative.csv".into())), &any, &created, None).is_err());
        // a path key the command does not take is refused
        assert!(check_command("view_plot", &Json::obj().with("path", s(&base.join("v.png"))), &any, &created, None).unwrap_err().contains("takes no"));
        // an existing file the agent did not write is replaced only with overwrite
        let theirs = base.join("theirs.csv");
        std::fs::write(&theirs, "x").unwrap();
        let e = check_command("export_statistics", &stats(&theirs, None), &any, &created, None).unwrap_err();
        assert!(e.contains("already exists") && e.contains("overwrite"), "{e}");
        assert!(check_command("export_statistics", &stats(&theirs, Some(("overwrite", Json::Bool(true)))), &any, &created, None).is_ok());
        // one it wrote itself in this session it may replace
        created.insert(key(&theirs));
        assert!(check_command("export_statistics", &stats(&theirs, None), &any, &created, None).is_ok());
        // save_workspace: its own open file may be saved again; without a path that file is checked too
        let ws = base.join("w.sfw");
        std::fs::write(&ws, "{}").unwrap();
        let c = check_command("save_workspace", &Json::obj(), &any, &HashSet::new(), Some(&ws)).unwrap();
        assert_eq!(c.writes, vec![ws.clone()]);
        assert!(check_command("save_workspace", &Json::obj().with("path", s(&ws)), &any, &HashSet::new(), Some(&ws)).is_ok());
        assert!(check_command("save_workspace", &Json::obj().with("path", s(&ws)), &any, &HashSet::new(), None).is_err());
        let only = Folders { read: None, write: Some(vec![base.join("out")]) };
        assert!(check_command("save_workspace", &Json::obj(), &only, &HashSet::new(), Some(&ws)).unwrap_err().contains("refused"), "the open workspace's file is checked against the write folders too");
        // export_events: a folder, and the names it makes up
        assert!(check_command("export_events", &Json::obj().with("folder", s(&base.join("ev"))), &any, &created, None).is_ok());
        assert!(check_command("export_events", &Json::obj().with("folder", s(&theirs)), &any, &created, None).is_err());
        assert!(check_generated(&base, "..\\x.fcs", &created, false).is_err());
        assert!(check_generated(&base, "a.fcs", &created, false).is_ok());
        std::fs::write(base.join("b.fcs"), "x").unwrap();
        assert!(check_generated(&base, "b.fcs", &created, false).is_err());
        assert!(check_generated(&base, "b.fcs", &created, true).is_ok());
        // reading: the command's own kinds only
        std::fs::write(base.join("a.fcs"), "x").unwrap();
        assert!(check_command("open_files", &Json::obj().with("paths", Json::Arr(vec![s(&base.join("a.fcs"))])), &any, &created, None).is_ok());
        assert!(check_command("apply_gating_template", &Json::obj().with("path", s(&base.join("a.fcs"))), &any, &created, None).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn every_command_that_names_a_file_is_listed() {
        for t in super::super::tools::all() {
            let name = t.get("name").and_then(Json::as_str).unwrap();
            let props = t.get("input_schema").and_then(|s| s.get("properties")).and_then(Json::as_obj).unwrap();
            for k in PATH_KEYS {
                if props.contains_key(k) {
                    assert_eq!(file_arg(name).map(|r| r.key), Some(k), "{name} takes '{k}' but has no file rule");
                }
            }
            if let Some(r) = file_arg(name) {
                assert!(props.contains_key(r.key), "{name}");
                if !matches!(r.access, Access::Read | Access::ReadFolder) {
                    assert!(props.contains_key("overwrite"), "{name} writes files: its schema should offer overwrite");
                }
            }
        }
    }

    #[test]
    fn the_file_rules_name_every_command_that_takes_a_file() {
        let r = rules();
        for t in super::super::tools::names() {
            if file_arg(&t).is_some() {
                assert!(r.contains(&format!("{t} ")), "{t} missing from the rules agents are told: {r}");
            }
        }
        assert!(r.contains("summary_plot writes .png/.tiff/.tif/.webp/.svg/.pdf/.csv/.pzfx") && r.contains("create_sample_group reads .csv/.tsv/.txt"), "{r}");
    }
}
