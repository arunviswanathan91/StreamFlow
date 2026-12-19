//! The user's dye library: the JSON dye files in `Documents\StreamFLOW\dye library` (or the folder named by the
//! `STREAMFLOW_DYE_LIBRARY` environment variable), read by [`sf_core::dyelib`]. The executable carries no dye data:
//! the StreamFLOW dye database arrives with the data pack ([`crate::data_pack`], "Download data");
//! without files the panel tools fall back to the small built-in table of emission peaks in `panel_check`.
//!
//! The library is read once and kept; it is read again when a file in the folder changes (checked at most every
//! few seconds, so screens may call [`get`] every frame).

use crate::folder_cache::{Fingerprint, FolderCache};
use sf_core::dyelib::DyeLibrary;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn load(dir: Option<&Path>, _files: &Fingerprint) -> DyeLibrary {
    match dir {
        Some(d) => DyeLibrary::load_dir(d),
        None => DyeLibrary::default(),
    }
}

/// `STREAMFLOW_DYE_LIBRARY`, else `Documents\StreamFLOW\dye library`; dye files up to two folder levels below it.
pub static CACHE: FolderCache<DyeLibrary> = FolderCache::new("STREAMFLOW_DYE_LIBRARY", "dye library", 2, load);

/// The folder the library is read from: `STREAMFLOW_DYE_LIBRARY`, else `Documents\StreamFLOW\dye library`.
pub fn folder() -> Option<PathBuf> {
    CACHE.folder()
}

thread_local! {
    /// Tests put a library here instead of reading a folder.
    static OVERRIDE: std::cell::RefCell<Option<(Arc<DyeLibrary>, u64)>> = const { std::cell::RefCell::new(None) };
    static OVERRIDES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Use this library on the current thread (tests); `None` goes back to the folder.
pub fn set_override(lib: Option<DyeLibrary>) {
    let n = OVERRIDES.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    // override generations count down from the top, never meeting the folder's
    OVERRIDE.with(|o| *o.borrow_mut() = lib.map(|l| (Arc::new(l), u64::MAX - n)));
}

/// The library as it is now (empty when there is no folder or no files).
pub fn get() -> Arc<DyeLibrary> {
    get_with_generation().0
}

/// The library and its generation: a new number whenever it was read again.
pub fn get_with_generation() -> (Arc<DyeLibrary>, u64) {
    if let Some(l) = OVERRIDE.with(|o| o.borrow().clone()) {
        return l;
    }
    CACHE.get()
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
