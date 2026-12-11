//! The user's dye library: the JSON dye files in `Documents\StreamFLOW\dye library` (or the folder named by the
//! `STREAMFLOW_DYE_LIBRARY` environment variable), read by [`sf_core::dyelib`]. The executable carries no dye data:
//! the StreamFLOW dye database arrives with the data pack ([`crate::data_pack`], "Download data");
//! without files the panel tools fall back to the small built-in table of emission peaks in `panel_check`.
//!
//! The library is read once and kept; it is read again when a file in the folder changes (checked at most every
//! few seconds, so screens may call [`get`] every frame).

use sf_core::dyelib::DyeLibrary;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// The folder the library is read from: `STREAMFLOW_DYE_LIBRARY`, else `Documents\StreamFLOW\dye library`.
pub fn folder() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("STREAMFLOW_DYE_LIBRARY").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    if cfg!(test) {
        // tests never read the user's own files
        return None;
    }
    crate::assist::folders::default_write_dir().map(|d| d.join("dye library"))
}

/// Every .json file's (path, size, modified) under the folder, two levels deep: changes when a file changes.
fn fingerprint(dir: &Path) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<(PathBuf, u64, Option<SystemTime>)>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                if depth < 2 {
                    walk(&p, depth + 1, out);
                }
            } else if p.extension().and_then(|x| x.to_str()).map_or(false, |x| x.eq_ignore_ascii_case("json")) {
                out.push((p, m.len(), m.modified().ok()));
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, 0, &mut v);
    v.sort();
    v
}

struct Cache {
    folder: Option<PathBuf>,
    print: Vec<(PathBuf, u64, Option<SystemTime>)>,
    checked: Instant,
    lib: Arc<DyeLibrary>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

thread_local! {
    /// Tests put a library here instead of reading a folder.
    static OVERRIDE: std::cell::RefCell<Option<Arc<DyeLibrary>>> = const { std::cell::RefCell::new(None) };
}

/// Use this library on the current thread (tests); `None` goes back to the folder.
pub fn set_override(lib: Option<DyeLibrary>) {
    OVERRIDE.with(|o| *o.borrow_mut() = lib.map(Arc::new));
}

/// The library as it is now (empty when there is no folder or no files).
pub fn get() -> Arc<DyeLibrary> {
    if let Some(l) = OVERRIDE.with(|o| o.borrow().clone()) {
        return l;
    }
    let dir = folder();
    let mut c = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    let fresh = matches!(&*c, Some(k) if k.folder == dir && k.checked.elapsed() < Duration::from_secs(3));
    if fresh {
        return c.as_ref().unwrap().lib.clone();
    }
    let print = dir.as_deref().map(fingerprint).unwrap_or_default();
    if let Some(k) = c.as_mut().filter(|k| k.folder == dir && k.print == print) {
        k.checked = Instant::now();
        return k.lib.clone();
    }
    let lib = Arc::new(match &dir {
        Some(d) => DyeLibrary::load_dir(d),
        None => DyeLibrary::default(),
    });
    *c = Some(Cache { folder: dir, print, checked: Instant::now(), lib: lib.clone() });
    lib
}

/// `Some(library)` when it holds any dye.
pub fn loaded() -> Option<Arc<DyeLibrary>> {
    Some(get()).filter(|l| !l.is_empty())
}

/// What to tell a user or agent about where the library comes from.
pub fn where_text() -> String {
    match folder() {
        Some(f) => format!(
            "the dye library folder is {} (put dye files there: JSON lists of dyes with name, ex_max_nm, em_max_nm, laser_nm, brightness 1-5 and excitation/emission spectra as [[nm, value], ...]; or set STREAMFLOW_DYE_LIBRARY to another folder)",
            f.display()
        ),
        None => "no dye library folder (set STREAMFLOW_DYE_LIBRARY to a folder of dye files)".into(),
    }
}
