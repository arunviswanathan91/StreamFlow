//! A folder of the user's JSON files, read once and kept, and read again when a file in it changes: the dye library
//! ([`crate::dye_library`]) and the antibody product list ([`crate::antibody_products`]) are both one of these.
//!
//! The folder is the one named by an environment variable, else a folder below `Documents\StreamFLOW`; the data
//! pack ([`crate::data_pack`]) installs into [`FolderCache::folder`], so a download lands where the loader reads.
//! Changes are looked for at most every few seconds, so screens may call [`FolderCache::get`] every frame. Each
//! (re)load gets a new generation number: a screen that derives something from the data compares that number
//! instead of the data's address.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Each .json file's (path, size, modified), sorted: changes when a file is added, removed or rewritten.
pub type Fingerprint = Vec<(PathBuf, u64, Option<SystemTime>)>;

struct State<T> {
    folder: Option<PathBuf>,
    print: Fingerprint,
    checked: Instant,
    data: Arc<T>,
    generation: u64,
}

pub struct FolderCache<T> {
    env: &'static str,
    sub: &'static str,
    /// How many folder levels below the folder are watched (0: its own files only).
    depth: usize,
    /// Reads the data from the folder (`None`: there is none) and its .json files.
    load: fn(Option<&Path>, &Fingerprint) -> T,
    state: Mutex<Option<State<T>>>,
}

impl<T> FolderCache<T> {
    pub const fn new(env: &'static str, sub: &'static str, depth: usize, load: fn(Option<&Path>, &Fingerprint) -> T) -> Self {
        FolderCache { env, sub, depth, load, state: Mutex::new(None) }
    }

    /// The environment variable's folder, else `Documents\StreamFLOW\<sub>`; none in tests (they never read the
    /// user's own files) unless the variable names one.
    pub fn folder(&self) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os(self.env).filter(|p| !p.is_empty()) {
            return Some(PathBuf::from(p));
        }
        if cfg!(test) {
            return None;
        }
        crate::assist::folders::default_write_dir().map(|d| d.join(self.sub))
    }

    pub fn env(&self) -> &'static str {
        self.env
    }

    /// The data as it is now, and its generation.
    pub fn get(&self) -> (Arc<T>, u64) {
        let dir = self.folder();
        let mut c = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(k) = c.as_ref().filter(|k| k.folder == dir && k.checked.elapsed() < Duration::from_secs(3)) {
            return (k.data.clone(), k.generation);
        }
        let print = dir.as_deref().map(|d| fingerprint(d, self.depth)).unwrap_or_default();
        if let Some(k) = c.as_mut().filter(|k| k.folder == dir && k.print == print) {
            k.checked = Instant::now();
            return (k.data.clone(), k.generation);
        }
        let generation = c.as_ref().map_or(1, |k| k.generation + 1);
        let data = Arc::new((self.load)(dir.as_deref(), &print));
        *c = Some(State { folder: dir, print, checked: Instant::now(), data: data.clone(), generation });
        (data, generation)
    }
}

/// Every .json file under `dir`, down to `depth` folder levels below it.
pub fn fingerprint(dir: &Path, depth: usize) -> Fingerprint {
    fn walk(d: &Path, level: usize, depth: usize, out: &mut Fingerprint) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                if level < depth {
                    walk(&p, level + 1, depth, out);
                }
            } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("json")) {
                out.push((p, m.len(), m.modified().ok()));
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, 0, depth, &mut v);
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(dir: Option<&Path>, files: &Fingerprint) -> usize {
        assert!(dir.is_some());
        files.len()
    }

    /// Read once, kept while nothing changes, read again (with a new generation) when a file is added; subfolders
    /// deeper than `depth` are not watched.
    #[test]
    fn a_folder_is_read_again_only_when_a_file_changes() {
        let d = std::env::temp_dir().join(format!("sf-folder-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a").join("b")).unwrap();
        std::fs::write(d.join("one.json"), "[]").unwrap();
        std::fs::write(d.join("a").join("b").join("deep.json"), "[]").unwrap();
        // SAFETY: a test; the environment is read only through std, which locks it
        unsafe { std::env::set_var("SF_FOLDER_CACHE_TEST", &d) };
        static C: FolderCache<usize> = FolderCache::new("SF_FOLDER_CACHE_TEST", "unused", 1, count);
        let (n, g1) = C.get();
        assert_eq!(*n, 1, "a/b/deep.json is two levels down, below depth 1");
        assert_eq!(C.get().1, g1, "nothing changed: same generation");
        std::fs::write(d.join("a").join("two.json"), "[]").unwrap();
        // past the few seconds between checks
        C.state.lock().unwrap().as_mut().unwrap().checked = Instant::now() - Duration::from_secs(10);
        let (n, g2) = C.get();
        assert_eq!((*n, g2), (2, g1 + 1));
        assert_eq!(C.folder().as_deref(), Some(d.as_path()));
        let _ = std::fs::remove_dir_all(&d);
    }
}
