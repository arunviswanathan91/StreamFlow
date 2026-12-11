//! The StreamFLOW data pack: the dye database and the antibody product list, downloaded on request instead of being
//! built into the executable (which stays small). "Download data" fetches `streamflow-data.json` from the GitHub
//! release tagged `data`, then each file it lists; a file is installed only when its SHA-256 and unpacked size
//! match the list, and only into `Documents\StreamFLOW\dye library` or `...\antibody products`, which the
//! loaders ([`crate::dye_library`], [`crate::antibody_products`]) watch and read again by themselves.
//!
//! The download runs on its own thread through Windows' own `curl.exe` (in Windows 10 and 11), so the app carries
//! no web or TLS library. Nothing is sent but the requests for these files.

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
/// The folders a pack may write into, below `Documents\StreamFLOW`.
const ALLOWED: [&str; 2] = ["dye library", "antibody products"];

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
        if e.file.contains(['/', '\\']) || e.file.contains("..") || e.file.is_empty() {
            return Err(format!("the data list names an unsafe file: {}", e.file));
        }
        if e.bytes > MAX_BYTES {
            return Err(format!("{} is larger than a data file can be", e.file));
        }
        files.push(e);
    }
    if files.is_empty() {
        return Err("the data list has no files".into());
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

/// Downloads every file of `m` with `fetch`, checks each (SHA-256 of what was downloaded, then the unpacked size,
/// then that it is JSON), and only when all pass writes them into `base` (each through a temporary file, then
/// renamed) and records the version. `step` hears what is happening.
pub fn install(m: &Manifest, base: &Path, fetch: &dyn Fn(&str) -> Result<Vec<u8>, String>, step: &dyn Fn(String)) -> Result<(), String> {
    let mut ready = Vec::new();
    for (k, e) in m.files.iter().enumerate() {
        step(format!("Downloading {} of {}: {}", k + 1, m.files.len(), e.file));
        let packed = fetch(&e.file)?;
        if hex(&crate::assist::crypto::sha256(&packed)) != e.sha256 {
            return Err(format!("{} did not arrive intact (its checksum does not match): nothing was installed", e.file));
        }
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, MAX_BYTES).map_err(|_| format!("{} could not be unpacked: nothing was installed", e.file))?;
        if raw.len() != e.bytes {
            return Err(format!("{} unpacked to the wrong size: nothing was installed", e.file));
        }
        let text = String::from_utf8(raw).map_err(|_| format!("{} is not text: nothing was installed", e.file))?;
        Json::parse(&text).map_err(|_| format!("{} is not JSON: nothing was installed", e.file))?;
        ready.push((safe_install_path(&e.install)?, text));
    }
    step("Installing".into());
    for (rel, text) in &ready {
        let dest = base.join(rel);
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
        }
        let tmp = dest.with_extension("json.part");
        std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
        std::fs::rename(&tmp, &dest).map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
    }
    let rec = Json::obj().with("version", Json::Str(m.version.clone())).with("files", Json::Arr(m.files.iter().map(|e| Json::Str(e.install.clone())).collect()));
    std::fs::write(base.join(INSTALLED), rec.write()).map_err(|e| format!("cannot write {}: {e}", base.join(INSTALLED).display()))?;
    Ok(())
}

/// One file from the pack's release, through Windows' `curl.exe`.
fn curl(name: &str) -> Result<Vec<u8>, String> {
    let tmp = std::env::temp_dir().join(format!("sf-data-{}-{name}", std::process::id()));
    let mut cmd = std::process::Command::new("curl.exe");
    cmd.args(["--fail", "--silent", "--show-error", "--location", "--max-time", "600", "--output"]).arg(&tmp).arg(format!("{BASE_URL}{name}"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let out = cmd.output().map_err(|e| format!("could not start the download ({e}); Windows 10 or 11 includes curl.exe"))?;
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
            let all_there = m.files.iter().all(|e| base.join(&e.install).exists());
            if installed_version(&base).as_deref() == Some(m.version.as_str()) && all_there {
                return Ok(format!("The data pack ({}) is up to date.", m.version));
            }
            install(&m, &base, &curl, &|t| set(Status::Running(t)))?;
            Ok(format!("Data pack {} installed in {}.", m.version, base.display()))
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
        install(&m, &base, &|n| blobs.get(n).cloned().ok_or("missing".into()), &|_| {}).unwrap();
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
        let e = install(&m, &base, &|n| blobs.get(n).cloned().ok_or("missing".into()), &|_| {}).unwrap_err();
        assert!(e.contains("checksum"), "{e}");
        assert!(!base.join("dye library/a.json").exists());
        assert_eq!(installed_version(&base), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The data list cannot write outside the two data folders, nor name a file with a path.
    #[test]
    fn the_data_list_cannot_write_elsewhere() {
        let list = |install: &str, file: &str| format!("{{\"format\":1,\"version\":\"v\",\"files\":[{{\"file\":\"{file}\",\"install\":\"{install}\",\"bytes\":2,\"sha256\":\"00\"}}]}}");
        assert!(parse_manifest(&list("dye library/x.json", "x.json.z")).is_ok());
        for bad in ["../x.json", "dye library/../../x.json", "C:/x.json", "/x.json", "settings/x.json", "dye library/x.exe"] {
            assert!(parse_manifest(&list(bad, "x.json.z")).is_err(), "{bad}");
        }
        assert!(parse_manifest(&list("dye library/x.json", "../x.z")).is_err());
        assert!(parse_manifest("{\"format\":2,\"version\":\"v\",\"files\":[]}").unwrap_err().contains("newer"));
    }

    /// The real pack (when `STREAMFLOW_DATA_PACK` names a built one): it installs and the dye database reads back
    /// with every fluorochrome that has spectra.
    #[test]
    #[ignore]
    fn the_built_pack_installs_and_reads() {
        let Some(dir) = std::env::var_os("STREAMFLOW_DATA_PACK").map(PathBuf::from) else { return };
        let m = parse_manifest(&std::fs::read_to_string(dir.join(MANIFEST)).unwrap()).unwrap();
        let base = temp("real");
        install(&m, &base, &|n| std::fs::read(dir.join(n)).map_err(|e| e.to_string()), &|_| {}).unwrap();
        let lib = sf_core::dyelib::DyeLibrary::load_dir(&base.join("dye library"));
        let spectra = lib.dyes.iter().filter(|d| d.has_spectra()).count();
        eprintln!("{} dyes, {spectra} with spectra; files {:?}", lib.dyes.len(), lib.files);
        assert!(spectra > 2000, "{spectra}");
        let p = sf_core::antibodies::Products::parse(&std::fs::read_to_string(base.join("antibody products/antibody-products.json")).unwrap()).unwrap();
        assert!(!p.for_antigen("CD3").is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
