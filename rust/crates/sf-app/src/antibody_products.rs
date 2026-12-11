//! The user's antibody product list for the Panel Builder: the JSON files in `Documents\StreamFLOW\antibody
//! products` (or the folder named by `STREAMFLOW_ANTIBODY_PRODUCTS`), read by [`sf_core::antibodies`]. The list
//! arrives with the data pack ([`crate::data_pack`], "Download data"). Several files are merged antigen by antigen.
//!
//! Read once and kept; read again when a file in the folder changes (checked at most every few seconds, so screens
//! may call [`get`] every frame).

use sf_core::antibodies::Products;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// `STREAMFLOW_ANTIBODY_PRODUCTS`, else `Documents\StreamFLOW\antibody products`.
pub fn folder() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("STREAMFLOW_ANTIBODY_PRODUCTS").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    if cfg!(test) {
        // tests never read the user's own files
        return None;
    }
    crate::assist::folders::default_write_dir().map(|d| d.join("antibody products"))
}

fn fingerprint(dir: &Path) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
    let mut v: Vec<(PathBuf, u64, Option<SystemTime>)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("json")))
        .filter_map(|e| e.metadata().ok().map(|m| (e.path(), m.len(), m.modified().ok())))
        .collect();
    v.sort();
    v
}

/// Every file in the folder, merged; the problems of files that could not be read.
fn load(files: &[(PathBuf, u64, Option<SystemTime>)]) -> (Products, Vec<String>) {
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
    (all, problems)
}

pub struct Loaded {
    pub products: Products,
    pub problems: Vec<String>,
}

struct Cache {
    folder: Option<PathBuf>,
    print: Vec<(PathBuf, u64, Option<SystemTime>)>,
    checked: Instant,
    data: Arc<Loaded>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

thread_local! {
    static OVERRIDE: std::cell::RefCell<Option<Arc<Loaded>>> = const { std::cell::RefCell::new(None) };
}

/// Use this list on the current thread (tests); `None` goes back to the folder.
pub fn set_override(p: Option<Products>) {
    OVERRIDE.with(|o| *o.borrow_mut() = p.map(|products| Arc::new(Loaded { products, problems: Vec::new() })));
}

/// The product list as it is now (empty when there is no folder or no files).
pub fn get() -> Arc<Loaded> {
    if let Some(l) = OVERRIDE.with(|o| o.borrow().clone()) {
        return l;
    }
    let dir = folder();
    let mut c = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if matches!(&*c, Some(k) if k.folder == dir && k.checked.elapsed() < Duration::from_secs(3)) {
        return c.as_ref().unwrap().data.clone();
    }
    let print = dir.as_deref().map(fingerprint).unwrap_or_default();
    if let Some(k) = c.as_mut().filter(|k| k.folder == dir && k.print == print) {
        k.checked = Instant::now();
        return k.data.clone();
    }
    let (products, problems) = load(&print);
    let data = Arc::new(Loaded { products, problems });
    *c = Some(Cache { folder: dir, print, checked: Instant::now(), data: data.clone() });
    data
}

/// Where the list is read from, for the screen.
pub fn where_text() -> String {
    match folder() {
        Some(f) => format!("{} (JSON product lists; or set STREAMFLOW_ANTIBODY_PRODUCTS to another folder)", f.display()),
        None => "no product folder (set STREAMFLOW_ANTIBODY_PRODUCTS to a folder of product lists)".into(),
    }
}
