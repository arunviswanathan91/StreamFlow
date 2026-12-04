//! Where AI agents may read files from and write files to. Every command that takes a file or folder is checked here
//! before it runs. By default both are the user's own folder (C:\Users\<name>), so an agent cannot touch the system
//! or other users' files; the F2 panel can narrow that to chosen folders, or allow anywhere. The agent cannot change
//! these settings: no command does, they live in the user's settings file and are set in the app's own panel.

use sf_core::json::Json;
use std::path::{Component, Path, PathBuf};

/// Commands whose path arguments are files to READ; every other command's paths are written.
pub const READS: [&str; 3] = ["open_files", "open_workspace", "apply_gating_template"];

#[derive(Debug, Clone, PartialEq)]
pub struct Folders {
    /// `None`: anywhere.
    pub read: Option<Vec<PathBuf>>,
    pub write: Option<Vec<PathBuf>>,
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

impl Folders {
    /// Anywhere (tests, and when the user chose it).
    pub fn anywhere() -> Folders {
        Folders { read: None, write: None }
    }

    /// From the settings (`read_folders` / `write_folders`: a list, or "anywhere"); default the user's own folder.
    pub fn from_settings(s: &Json) -> Folders {
        let list = |key: &str| -> Option<Vec<PathBuf>> {
            match s.get(key) {
                Some(Json::Str(a)) if a == "anywhere" => None,
                Some(Json::Arr(a)) => Some(a.iter().filter_map(|v| v.as_str().map(PathBuf::from)).collect()),
                _ => Some(home().into_iter().collect()),
            }
        };
        Folders { read: list("read_folders"), write: list("write_folders") }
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
        format!("You may read files from: {}.\nYou may write files to: {}.\n(Set by the user in StreamFLOW's AI agent panel; paths elsewhere are refused.)", l(&self.read), l(&self.write))
    }
}

/// The real, absolute path: `..` and `.` removed, links and 8.3 short names resolved through the deepest part that
/// exists (a file being written does not exist yet).
pub fn resolve(p: &Path) -> PathBuf {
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

fn inside(p: &Path, root: &Path) -> bool {
    let norm = |x: &Path| x.display().to_string().trim_start_matches(r"\\?\").replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    let (p, r) = (norm(p), norm(root));
    p == r || p.starts_with(&format!("{r}\\"))
}

/// Every file or folder an agent command names, and whether it is written.
pub fn paths_of(tool: &str, input: &Json) -> Vec<(PathBuf, bool)> {
    let write = !READS.contains(&tool);
    let mut out = Vec::new();
    for key in ["path", "folder", "out", "output"] {
        if let Some(s) = input.get(key).and_then(Json::as_str) {
            out.push((PathBuf::from(s), write));
        }
    }
    if let Some(a) = input.get("paths").and_then(Json::as_arr) {
        out.extend(a.iter().filter_map(|v| v.as_str()).map(|s| (PathBuf::from(s), write)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(Folders::anywhere().check(Path::new(r"C:\Windows\System32\x.dll"), true).is_ok());
        let none = Folders { read: Some(vec![]), write: Some(vec![]) };
        assert!(none.check(&ok.join("a.fcs"), false).is_err());
        // settings round trip, and the default is the user's own folder
        let s = f.to_settings(Json::obj());
        assert_eq!(Folders::from_settings(&s), f);
        assert_eq!(Folders::from_settings(&Folders::anywhere().to_settings(Json::obj())), Folders::anywhere());
        let d = Folders::from_settings(&Json::obj());
        assert!(d.read.as_ref().is_some_and(|v| v.len() == 1) && d.write == d.read);
        assert_eq!(paths_of("open_files", &Json::parse(r#"{"paths":["a","b"]}"#).unwrap()), vec![(PathBuf::from("a"), false), (PathBuf::from("b"), false)]);
        assert_eq!(paths_of("export_events", &Json::parse(r#"{"folder":"c"}"#).unwrap()), vec![(PathBuf::from("c"), true)]);
        let _ = std::fs::remove_dir_all(&base);
    }
}
