//! The user's antibody product list for the Panel Builder: the JSON files in `Documents\StreamFLOW\antibody
//! products` (or the folder named by `STREAMFLOW_ANTIBODY_PRODUCTS`), read by [`sf_core::antibodies`]. The list
//! arrives with the data pack ([`crate::data_pack`], "Download data"). Several files are merged antigen by antigen.
//!
//! Read once and kept; read again when a file in the folder changes (checked at most every few seconds, so screens
//! may call [`get`] every frame).

use crate::folder_cache::{Fingerprint, FolderCache};
use sf_core::antibodies::Products;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Every file in the folder, merged; the problems of files that could not be read.
fn load(_dir: Option<&Path>, files: &Fingerprint) -> Loaded {
    let mut all = Products::default();
    let mut problems = Vec::new();
    for (f, ..) in files {
        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match std::fs::read_to_string(f).map_err(|e| e.to_string()).and_then(|t| Products::parse(&t)) {
            Ok(p) => {
                if all.source.is_empty() {
                    all.source = p.source;
                    all.retrieved = p.retrieved;
                }
                for (a, rows) in p.by_antigen {
                    all.by_antigen.entry(a).or_default().extend(rows);
                }
            }
            Err(e) => problems.push(format!("{name}: {e}")),
        }
    }
    Loaded { products: all, problems }
}

pub struct Loaded {
    pub products: Products,
    pub problems: Vec<String>,
}

/// `STREAMFLOW_ANTIBODY_PRODUCTS`, else `Documents\StreamFLOW\antibody products`; the folder's own files only.
pub static CACHE: FolderCache<Loaded> = FolderCache::new("STREAMFLOW_ANTIBODY_PRODUCTS", "antibody products", 0, load);

/// `STREAMFLOW_ANTIBODY_PRODUCTS`, else `Documents\StreamFLOW\antibody products`.
pub fn folder() -> Option<PathBuf> {
    CACHE.folder()
}

thread_local! {
    static OVERRIDE: std::cell::RefCell<Option<(Arc<Loaded>, u64)>> = const { std::cell::RefCell::new(None) };
    static OVERRIDES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Use this list on the current thread (tests); `None` goes back to the folder.
pub fn set_override(p: Option<Products>) {
    let n = OVERRIDES.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    OVERRIDE.with(|o| *o.borrow_mut() = p.map(|products| (Arc::new(Loaded { products, problems: Vec::new() }), u64::MAX - n)));
}

/// The product list as it is now (empty when there is no folder or no files).
pub fn get() -> Arc<Loaded> {
    get_with_generation().0
}

/// The list and its generation: a new number whenever it was read again.
pub fn get_with_generation() -> (Arc<Loaded>, u64) {
    if let Some(l) = OVERRIDE.with(|o| o.borrow().clone()) {
        return l;
    }
    CACHE.get()
}

/// Where the list is read from, for the screen.
pub fn where_text() -> String {
    match folder() {
        Some(f) => format!("{} (JSON product lists; or set STREAMFLOW_ANTIBODY_PRODUCTS to another folder)", f.display()),
        None => "put product lists (JSON) in Documents\\StreamFLOW\\antibody products, or name another folder in STREAMFLOW_ANTIBODY_PRODUCTS".into(),
    }
}
