//! The StreamFLOW data pack: the dye database and the antibody product list, downloaded on request instead of being
//! built into the executable (which stays small). "Download data" fetches `streamflow-data.json` from the GitHub
//! release tagged `data`, then each file it lists; a file is installed only when its SHA-256 and unpacked size
//! match the list, and only into the dye library or antibody products folder, as the loaders
//! ([`crate::dye_library`], [`crate::antibody_products`]) name them (`Documents\StreamFLOW\...`, or the folder an
//! environment variable gives): what is installed is what they read again by themselves. Every file is checked
//! before any is written; they are then written beside their places and renamed in. Files an earlier pack
//! installed that this one no longer lists are removed, so an old dye file is never read beside the new ones.
//!
//! The download runs on its own thread through Windows' own `curl.exe` (in Windows 10 and 11), so the app carries
//! no web or TLS library. Nothing is sent but the requests for these files.
//!
//! The pack's spectra are from FPbase (CC BY-SA 4.0) and its product records from The Antibody Registry (CC BY 4.0):
//! see NOTICE, and CREDITS.txt beside the pack.

use sf_core::json::Json;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Where the pack lives: the assets of the GitHub release tagged `data`.
pub const BASE_URL: &str = "https://github.com/arunviswanathan91/StreamFlow/releases/download/data/";
pub const MANIFEST: &str = "streamflow-data.json";
/// What the installed pack's own record is called (in `Documents\StreamFLOW`).
const INSTALLED: &str = "data pack.json";
/// No file of a pack is larger than this, packed or unpacked.
const MAX_BYTES: usize = 200 << 20;
/// A whole pack is no larger than this unpacked (every file is held in memory until all have passed), and has at
/// most this many files.
const MAX_TOTAL: usize = 400 << 20;
const MAX_FILES: usize = 64;
/// The folders a pack may write into: the first part of each `install` path.
const ALLOWED: [&str; 2] = ["dye library", "antibody products"];

/// Where each of the [`ALLOWED`] folders is on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Roots {
    pub dyes: PathBuf,
    pub products: PathBuf,
}

impl Roots {
    /// Both folders below `base` (tests, and the fallback).
    pub fn under(base: &Path) -> Roots {
        Roots { dyes: base.join(ALLOWED[0]), products: base.join(ALLOWED[1]) }
    }

    /// The folders the loaders read, each falling back to `base`.
    pub fn current(base: &Path) -> Roots {
        let fallback = Roots::under(base);
        Roots { dyes: crate::dye_library::folder().unwrap_or(fallback.dyes), products: crate::antibody_products::folder().unwrap_or(fallback.products) }
    }

    /// The file an `install` path names (already checked by [`safe_install_path`]).
    fn place(&self, rel: &Path) -> PathBuf {
        let mut parts = rel.components();
        let root = match parts.next().and_then(|c| c.as_os_str().to_str()) {
            Some(r) if r == ALLOWED[1] => &self.products,
            _ => &self.dyes,
        };
        root.join(parts.as_path())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub file: String,
    /// Relative to `Documents\StreamFLOW`, with `/`.
    pub install: String,
    pub bytes: usize,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub version: String,
    pub files: Vec<Entry>,
}

pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let j = Json::parse(text).map_err(|e| format!("the data list is not JSON ({e:?})"))?;
    if j.get("format").and_then(Json::as_f64) != Some(1.0) {
        return Err("this data pack needs a newer StreamFLOW".into());
    }
    let version = j.get("version").and_then(Json::as_str).filter(|v| !v.trim().is_empty()).ok_or("the data list has no version")?.to_string();
    let mut files = Vec::new();
    for f in j.get("files").and_then(Json::as_arr).ok_or("the data list has no files")? {
        let s = |k: &str| f.get(k).and_then(Json::as_str).map(str::to_string).ok_or(format!("a file in the data list has no {k}"));
        let e = Entry { file: s("file")?, install: s("install")?, bytes: f.get("bytes").and_then(Json::as_f64).ok_or("a file in the data list has no size")? as usize, sha256: s("sha256")?.to_ascii_lowercase() };
        safe_install_path(&e.install)?;
        if e.sha256.len() != 64 || !e.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{} has no usable checksum in the data list", e.file));
        }
        if e.file.contains(['/', '\\']) || e.file.contains("..") || e.file.is_empty() {
            return Err(format!("the data list names an unsafe file: {}", e.file));
        }
        if e.bytes > MAX_BYTES {
            return Err(format!("{} is larger than a data file can be", e.file));
        }
        if files.iter().any(|x: &Entry| x.install.eq_ignore_ascii_case(&e.install)) {
            return Err(format!("the data list installs {} twice", e.install));
        }
        files.push(e);
    }
    if files.is_empty() {
        return Err("the data list has no files".into());
    }
    if files.len() > MAX_FILES || files.iter().map(|e| e.bytes).sum::<usize>() > MAX_TOTAL {
        return Err("the data list is larger than a data pack can be".into());
    }
    Ok(Manifest { version, files })
}

/// `install` as a relative path inside one of [`ALLOWED`], ending in `.json`: never absolute, never `..`.
fn safe_install_path(install: &str) -> Result<PathBuf, String> {
    let p = Path::new(install);
    let bad = || format!("the data list would write outside the StreamFLOW data folders: {install}");
    if !p.components().all(|c| matches!(c, Component::Normal(_))) || !install.to_ascii_lowercase().ends_with(".json") {
        return Err(bad());
    }
    let first = p.components().next().and_then(|c| c.as_os_str().to_str()).unwrap_or("");
    if !ALLOWED.contains(&first) {
        return Err(bad());
    }
    Ok(p.to_path_buf())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The version of the pack installed in `base`, if any.
pub fn installed_version(base: &Path) -> Option<String> {
    let t = std::fs::read_to_string(base.join(INSTALLED)).ok()?;
    Json::parse(&t).ok()?.get("version").and_then(Json::as_str).map(str::to_string)
}

/// The `install` paths the pack installed in `base` recorded (none without a record).
fn installed_files(base: &Path) -> Vec<String> {
    let Some(j) = std::fs::read_to_string(base.join(INSTALLED)).ok().and_then(|t| Json::parse(&t).ok()) else { return Vec::new() };
    j.get("files").and_then(Json::as_arr).unwrap_or_default().iter().filter_map(|f| f.as_str().map(str::to_string)).collect()
}

/// Downloads every file of `m` with `fetch`, checks each (SHA-256 of what was downloaded, then the unpacked size,
/// then that it is JSON), and only when all pass writes them: each beside its place (`.part`), then all renamed in,
/// then the files an earlier pack recorded in `base` and this one does not list are removed, and the version is
/// recorded in `base`. A failure while writing removes what this install wrote beside the places; one while
/// renaming says which files were already replaced. `step` hears what is happening.
pub fn install(m: &Manifest, base: &Path, roots: &Roots, fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>, step: &dyn Fn(String)) -> Result<(), String> {
    let mut ready = Vec::new();
    for (k, e) in m.files.iter().enumerate() {
        step(format!("Downloading {} of {}: {}", k + 1, m.files.len(), e.file));
        let packed = fetch(&e.file)?;
        if hex(&crate::assist::crypto::sha256(&packed)) != e.sha256 {
            return Err(format!("{} did not arrive intact (its checksum does not match): nothing was installed", e.file));
        }
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, MAX_BYTES).map_err(|_| format!("{} could not be unpacked: nothing was installed", e.file))?;
        drop(packed);
        if raw.len() != e.bytes {
            return Err(format!("{} unpacked to the wrong size: nothing was installed", e.file));
        }
        let text = String::from_utf8(raw).map_err(|_| format!("{} is not text: nothing was installed", e.file))?;
        Json::parse(&text).map_err(|_| format!("{} is not JSON: nothing was installed", e.file))?;
        ready.push((roots.place(&safe_install_path(&e.install)?), text));
    }
    step("Installing".into());
    let part = |dest: &Path| dest.with_extension("json.part");
    let mut written: Vec<PathBuf> = Vec::new();
    for (dest, text) in &ready {
        let r = dest.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(part(dest), text));
        if let Err(e) = r {
            for p in &written {
                let _ = std::fs::remove_file(p);
            }
            let _ = std::fs::remove_file(part(dest));
            return Err(format!("cannot write {}: {e}: nothing was installed", dest.display()));
        }
        written.push(part(dest));
    }
    // the texts are on disk now: free them before renaming
    let dests: Vec<PathBuf> = ready.into_iter().map(|(d, _)| d).collect();
    let mut renamed: Vec<String> = Vec::new();
    for dest in &dests {
        if let Err(e) = std::fs::rename(part(dest), dest) {
            for d in &dests {
                let _ = std::fs::remove_file(part(d));
            }
            let done = if renamed.is_empty() { "nothing was installed".to_string() } else { format!("already replaced: {}; run Download data again", renamed.join(", ")) };
            return Err(format!("cannot put {} in place: {e}: {done}", dest.display()));
        }
        renamed.push(dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    }
    // what an earlier pack installed and this one no longer lists: removed, never read beside the new files
    for old in installed_files(base) {
        if m.files.iter().any(|e| e.install.eq_ignore_ascii_case(&old)) {
            continue;
        }
        if let Ok(rel) = safe_install_path(&old) {
            let _ = std::fs::remove_file(roots.place(&rel));
        }
    }
    let rec = Json::obj().with("version", Json::Str(m.version.clone())).with("files", Json::Arr(m.files.iter().map(|e| Json::Str(e.install.clone())).collect()));
    crate::assist::bridge::write_atomic(&base.join(INSTALLED), &rec.write()).map_err(|e| format!("cannot write {}: {e}", base.join(INSTALLED).display()))?;
    Ok(())
}

/// One file from the pack's release, through the system's own `curl`.
fn curl(name: &str) -> Result<Vec<u8>, String> {
    let tmp = std::env::temp_dir().join(format!("sf-data-{}", crate::assist::bridge::new_token()));
    let mut cmd = std::process::Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    // https only, also where the release sends us on; and the name is taken as it is, not as a pattern
    cmd.args(["--proto", "=https", "--proto-redir", "=https", "--globoff", "--fail", "--silent", "--show-error", "--location", "--max-time", "600", "--max-filesize"]).arg(MAX_BYTES.to_string()).arg("--output").arg(&tmp).arg(format!("{BASE_URL}{name}"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let out = cmd.output().map_err(|e| format!("could not start the download ({e}); it needs the program curl, which Windows 10, Windows 11 and macOS include"))?;
    let data = std::fs::read(&tmp);
    let _ = std::fs::remove_file(&tmp);
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if why.is_empty() { "the download failed: check the internet connection".into() } else { format!("the download failed: {why}") });
    }
    data.map_err(|e| e.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    Running(String),
    Done(String),
    Failed(String),
}

static STATUS: Mutex<Status> = Mutex::new(Status::Idle);

pub fn status() -> Status {
    STATUS.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

fn set(s: Status) {
    *STATUS.lock().unwrap_or_else(|p| p.into_inner()) = s;
}

/// Starts the download on its own thread (nothing happens while one is running). A pack already installed at the
/// listed version is left alone.
pub fn start() {
    {
        let mut s = STATUS.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(*s, Status::Running(_)) {
            return;
        }
        *s = Status::Running("Looking for the data pack".into());
    }
    std::thread::spawn(|| {
        let r = (|| -> Result<String, String> {
            let base = crate::assist::folders::default_write_dir().ok_or("there is no Documents folder to put the data in")?;
            let m = parse_manifest(&String::from_utf8_lossy(&curl(MANIFEST)?))?;
            let roots = Roots::current(&base);
            let all_there = m.files.iter().all(|e| safe_install_path(&e.install).is_ok_and(|rel| roots.place(&rel).exists()));
            if installed_version(&base).as_deref() == Some(m.version.as_str()) && all_there {
                return Ok(format!("The data pack ({}) is up to date.", m.version));
            }
            install(&m, &base, &roots, &curl, &|t| set(Status::Running(t)))?;
            Ok(format!("Data pack {} installed: dyes in {}, antibody products in {}.", m.version, roots.dyes.display(), roots.products.display()))
        })();
        set(match r {
            Ok(t) => Status::Done(t),
            Err(e) => Status::Failed(e),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(files: &[(&str, &str, &str)]) -> (Manifest, std::collections::HashMap<String, Vec<u8>>) {
        let mut blobs = std::collections::HashMap::new();
        let mut entries = Vec::new();
        for (file, install, text) in files {
            let z = miniz_oxide::deflate::compress_to_vec_zlib(text.as_bytes(), 6);
            entries.push(Entry { file: file.to_string(), install: install.to_string(), bytes: text.len(), sha256: hex(&crate::assist::crypto::sha256(&z)) });
            blobs.insert(file.to_string(), z);
        }
        (Manifest { version: "t1".into(), files: entries }, blobs)
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sf-pack-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A pack installs into the two data folders, records its version, and the files read back as written.
    #[test]
    fn a_checked_pack_installs_into_the_data_folders() {
        let (m, blobs) = pack(&[("d.json.z", "dye library/StreamFLOW dye database/dyes-1.json", "[{\"name\":\"X\"}]"), ("p.json.z", "antibody products/antibody-products.json", "{\"products\":{}}")]);
        let base = temp("ok");
        install(&m, &base, &Roots::under(&base), &|n| blobs.get(n).cloned().ok_or("missing".into()), &|_| {}).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("dye library/StreamFLOW dye database/dyes-1.json")).unwrap(), "[{\"name\":\"X\"}]");
        assert!(base.join("antibody products/antibody-products.json").exists());
        assert_eq!(installed_version(&base).as_deref(), Some("t1"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A file that does not match its checksum stops the whole install: nothing is written.
    #[test]
    fn a_damaged_file_installs_nothing() {
        let (m, mut blobs) = pack(&[("a.json.z", "dye library/a.json", "[]"), ("b.json.z", "dye library/b.json", "[1]")]);
        blobs.get_mut("b.json.z").unwrap()[3] ^= 1;
        let base = temp("bad");
        let e = install(&m, &base, &Roots::under(&base), &|n| blobs.get(n).cloned().ok_or("missing".into()), &|_| {}).unwrap_err();
        assert!(e.contains("checksum"), "{e}");
        assert!(!base.join("dye library/a.json").exists());
        assert_eq!(installed_version(&base), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A newer pack that no longer lists a file removes it (an old dye file is never read beside the new ones);
    /// files the user put there themselves are left alone.
    #[test]
    fn a_newer_pack_removes_the_files_it_no_longer_lists() {
        let base = temp("orphans");
        let roots = Roots::under(&base);
        let (m1, b1) = pack(&[("1.z", "dye library/db/dyes-1.json", "[1]"), ("2.z", "dye library/db/dyes-2.json", "[2]")]);
        install(&m1, &base, &roots, &|n| b1.get(n).cloned().ok_or("missing".into()), &|_| {}).unwrap();
        std::fs::write(base.join("dye library/mine.json"), "[]").unwrap();
        let (mut m2, b2) = pack(&[("1.z", "dye library/db/dyes-1.json", "[10]")]);
        m2.version = "t2".into();
        install(&m2, &base, &roots, &|n| b2.get(n).cloned().ok_or("missing".into()), &|_| {}).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("dye library/db/dyes-1.json")).unwrap(), "[10]");
        assert!(!base.join("dye library/db/dyes-2.json").exists(), "the file the new pack dropped is gone");
        assert!(base.join("dye library/mine.json").exists(), "the user's own file stays");
        assert_eq!(installed_version(&base).as_deref(), Some("t2"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The files go where the loaders read (an environment variable may name another folder), not below `base`.
    #[test]
    fn a_pack_installs_where_the_loaders_read() {
        let base = temp("roots");
        let elsewhere = temp("roots-elsewhere");
        let roots = Roots { dyes: elsewhere.join("my dyes"), products: base.join("antibody products") };
        let (m, b) = pack(&[("d.z", "dye library/db/dyes-1.json", "[1]"), ("p.z", "antibody products/antibody-products.json", "{}")]);
        install(&m, &base, &roots, &|n| b.get(n).cloned().ok_or("missing".into()), &|_| {}).unwrap();
        assert!(elsewhere.join("my dyes/db/dyes-1.json").exists());
        assert!(!base.join("dye library").exists());
        assert!(base.join("antibody products/antibody-products.json").exists());
        assert_eq!(installed_version(&base).as_deref(), Some("t1"), "the record stays in base");
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    /// A file that cannot be written stops the install with nothing installed: the files already written beside
    /// their places are removed, none is renamed in.
    #[test]
    fn a_write_failure_installs_nothing() {
        let base = temp("writefail");
        let (m, b) = pack(&[("a.z", "dye library/a.json", "[]"), ("b.z", "dye library/b.json", "[1]")]);
        std::fs::create_dir_all(base.join("dye library/b.json.part")).unwrap(); // b's staging place is taken by a folder
        let e = install(&m, &base, &Roots::under(&base), &|n| b.get(n).cloned().ok_or("missing".into()), &|_| {}).unwrap_err();
        assert!(e.contains("nothing was installed"), "{e}");
        assert!(!base.join("dye library/a.json").exists() && !base.join("dye library/a.json.part").exists());
        assert_eq!(installed_version(&base), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The data list cannot write outside the two data folders, nor name a file with a path.
    #[test]
    fn the_data_list_cannot_write_elsewhere() {
        let sum = "0".repeat(64);
        let list = |install: &str, file: &str| format!("{{\"format\":1,\"version\":\"v\",\"files\":[{{\"file\":\"{file}\",\"install\":\"{install}\",\"bytes\":2,\"sha256\":\"{sum}\"}}]}}");
        assert!(parse_manifest(&list("dye library/x.json", "x.json.z").replace(&sum, "00")).unwrap_err().contains("checksum"));
        assert!(parse_manifest(&list("dye library/x.json", "x.json.z")).is_ok());
        for bad in ["../x.json", "dye library/../../x.json", "C:/x.json", "/x.json", "settings/x.json", "dye library/x.exe"] {
            assert!(parse_manifest(&list(bad, "x.json.z")).is_err(), "{bad}");
        }
        assert!(parse_manifest(&list("dye library/x.json", "../x.z")).is_err());
        assert!(parse_manifest("{\"format\":2,\"version\":\"v\",\"files\":[]}").unwrap_err().contains("newer"));
        // the same place twice, too many files
        let two = |a: &str, b: &str| format!("{{\"format\":1,\"version\":\"v\",\"files\":[{{\"file\":\"a.z\",\"install\":\"{a}\",\"bytes\":2,\"sha256\":\"{sum}\"}},{{\"file\":\"b.z\",\"install\":\"{b}\",\"bytes\":2,\"sha256\":\"{sum}\"}}]}}");
        assert!(parse_manifest(&two("dye library/x.json", "dye library/X.json")).unwrap_err().contains("twice"));
        assert!(parse_manifest(&two("dye library/x.json", "dye library/y.json")).is_ok());
        let many: Vec<String> = (0..=MAX_FILES).map(|k| format!("{{\"file\":\"{k}.z\",\"install\":\"dye library/{k}.json\",\"bytes\":2,\"sha256\":\"{sum}\"}}")).collect();
        assert!(parse_manifest(&format!("{{\"format\":1,\"version\":\"v\",\"files\":[{}]}}", many.join(","))).unwrap_err().contains("larger"));
    }

    /// The real pack (when `STREAMFLOW_DATA_PACK` names a built one): it installs and the dye database reads back
    /// with every fluorochrome that has spectra.
    #[test]
    #[ignore]
    fn the_built_pack_installs_and_reads() {
        let Some(dir) = std::env::var_os("STREAMFLOW_DATA_PACK").map(PathBuf::from) else { return };
        let m = parse_manifest(&std::fs::read_to_string(dir.join(MANIFEST)).unwrap()).unwrap();
        let base = temp("real");
        install(&m, &base, &Roots::under(&base), &|n| std::fs::read(dir.join(n)).map_err(|e| e.to_string()), &|_| {}).unwrap();
        let lib = sf_core::dyelib::DyeLibrary::load_dir(&base.join("dye library"));
        let spectra = lib.dyes.iter().filter(|d| d.has_spectra()).count();
        eprintln!("{} dyes, {spectra} with spectra; files {:?}", lib.dyes.len(), lib.files);
        assert!(spectra > 50, "{spectra}");
        let p = sf_core::antibodies::Products::parse(&std::fs::read_to_string(base.join("antibody products/antibody-products.json")).unwrap()).unwrap();
        assert!(!p.for_antigen("CD3").is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
