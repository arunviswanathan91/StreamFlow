//! Analysis certificates (plan E5): a file that says which data an analysis was run on and what it found, and that
//! anyone can check with `streamflow verify`.
//!
//! A certificate holds the SHA-256 of every input FCS file, the whole gating workspace (gates, compensation, scales,
//! markers) and every population's event count in every sample. `verify` finds the files again, checks their hashes,
//! reapplies the recorded gating to them in a fresh session and requires every count to come out the same, event
//! for event. A digest over the certificate's own text shows whether it was edited after it was written. It is a
//! checksum, not a signature: it proves the numbers follow from the files and the gates, not who made them.

use super::App;
use sf_core::json::Json;
use sf_gating::GateTree;
use std::path::{Path, PathBuf};

pub const FORMAT: &str = "streamflow-certificate";

fn digest_of(body: &Json) -> String {
    crate::assist::crypto::hex(&crate::assist::crypto::sha256(body.write().as_bytes()))
}

/// Every population of every sample with its count, in tree order.
fn counts(app: &mut App) -> Vec<(String, Vec<(Vec<String>, usize)>)> {
    let mut out = Vec::new();
    for si in 0..app.session.samples().len() {
        let tree = app.session.tree(si).clone();
        let mut pops = Vec::new();
        for k in tree.self_and_descendants(GateTree::ROOT).unwrap_or_default() {
            if k == GateTree::ROOT {
                continue;
            }
            let path = tree.path(k).unwrap_or_default();
            pops.push((path, app.session.count(si, k)));
        }
        out.push((app.session.sample(si).name.clone(), pops));
    }
    out
}

/// The result of checking a certificate: what was checked, and whether everything held.
pub struct Verdict {
    pub report: String,
    pub ok: bool,
}

impl App {
    /// The certificate of the open analysis. Every sample must come from a file that can still be read (its hash is
    /// the point of the certificate).
    pub fn certificate(&mut self) -> Result<Json, String> {
        if self.session.samples().is_empty() {
            return Err("no samples are loaded: there is nothing to certify".into());
        }
        let mut inputs = Vec::new();
        for s in self.session.samples() {
            let p = s.path.as_ref().ok_or_else(|| format!("{} was not read from a file, so it cannot be certified", s.name))?;
            let h = crate::methods_refs::file_sha256(p).ok_or_else(|| format!("{} cannot be read now ({}), so its hash cannot be taken", s.name, p.display()))?;
            // the hash is of the file as it is now; the counts are of what was read when it was opened
            let same = crate::sample::LoadedSample::from_fcs_named(p, &s.name).is_ok_and(|now| {
                let (a, b) = (now.channels.len(), s.channels.len());
                now.n_events == s.n_events && now.n_base == s.n_base && now.events.chunks_exact(a.max(1)).zip(s.events.chunks_exact(b.max(1))).all(|(x, y)| x[..now.n_base].iter().zip(&y[..s.n_base]).all(|(u, v)| u.to_bits() == v.to_bits()))
            });
            if !same {
                return Err(format!("{} no longer holds the events that were opened from it ({}): open it again before certifying", s.name, p.display()));
            }
            inputs.push(Json::obj().with("name", Json::Str(s.name.clone())).with("file", Json::Str(p.display().to_string())).with("sha256", Json::Str(h)).with("events", Json::Num(s.n_events as f64)));
        }
        let results = counts(self)
            .into_iter()
            .map(|(name, pops)| {
                let list = pops.into_iter().map(|(path, c)| Json::obj().with("population", Json::Arr(path.into_iter().map(Json::Str).collect())).with("count", Json::Num(c as f64))).collect();
                Json::obj().with("sample", Json::Str(name)).with("populations", Json::Arr(list))
            })
            .collect();
        let created = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let body = Json::obj()
            .with("format", Json::Str(FORMAT.into()))
            .with("version", Json::Num(1.0))
            .with("app", Json::Str(format!("StreamFLOW {}", env!("CARGO_PKG_VERSION"))))
            .with("created_unix", Json::Num(created as f64))
            .with("inputs", Json::Arr(inputs))
            .with("workspace", self.workspace_content())
            .with("results", Json::Arr(results));
        let digest = digest_of(&body);
        Ok(body.with("digest", Json::Str(digest)))
    }

    /// Write the certificate; returns what it holds, in one line.
    pub fn write_certificate(&mut self, path: &Path) -> Result<String, String> {
        let cert = self.certificate()?;
        crate::assist::bridge::write_atomic(path, &cert.write()).map_err(|e| format!("could not write {}: {e}", path.display()))?;
        let n_pops: usize = cert.get("results").and_then(Json::as_arr).map_or(0, |r| r.iter().map(|s| s.get("populations").and_then(Json::as_arr).map_or(0, |p| p.len())).sum());
        Ok(format!(
            "Saved a certificate of {} sample(s) and {n_pops} population count(s) to {}. Anyone with the same FCS files can check it: streamflow verify \"{}\".",
            self.session.samples().len(),
            path.display(),
            path.display()
        ))
    }

    /// Check a certificate on this app, which must be empty (a fresh headless app): the files are found (in
    /// `data`, else next to the certificate, else at the recorded path), their hashes compared, the recorded
    /// workspace applied and every count compared. `guard` may refuse a file before it is read.
    pub fn verify_certificate(&mut self, cert_path: &Path, data: Option<&Path>) -> Result<Verdict, String> {
        if !self.session.samples().is_empty() {
            return Err("verify runs on an empty session".into());
        }
        let text = std::fs::read_to_string(cert_path).map_err(|e| format!("could not read {}: {e}", cert_path.display()))?;
        let cert = Json::parse(&text).map_err(|e| format!("{} is not a certificate: {e}", cert_path.display()))?;
        if cert.get("format").and_then(Json::as_str) != Some(FORMAT) {
            return Err(format!("{} is not a StreamFLOW certificate", cert_path.display()));
        }
        let mut ok = true;
        let mut r = String::new();
        r.push_str(&format!("Certificate {}\n  written by {}\n", cert_path.display(), cert.get("app").and_then(Json::as_str).unwrap_or("?")));
        // 1. the certificate itself
        let recorded = cert.get("digest").and_then(Json::as_str).unwrap_or("").to_string();
        let body = match &cert {
            Json::Obj(fields) => {
                let mut m = fields.clone();
                m.remove("digest");
                Json::Obj(m)
            }
            _ => return Err("a certificate is a JSON object".into()),
        };
        if digest_of(&body) == recorded {
            r.push_str("  PASS  the certificate is as it was written (digest matches)\n");
        } else {
            ok = false;
            r.push_str("  FAIL  the certificate was changed after it was written (digest does not match)\n");
        }
        // 2. the input files
        let inputs = cert.get("inputs").and_then(Json::as_arr).map(<[Json]>::to_vec).unwrap_or_default();
        let here = cert_path.parent().map(Path::to_path_buf);
        let mut inputs_ok = !inputs.is_empty();
        if inputs.is_empty() {
            r.push_str("  FAIL  the certificate names no input file\n");
        }
        for i in &inputs {
            let name = i.get("name").and_then(Json::as_str).unwrap_or("?");
            let want = i.get("sha256").and_then(Json::as_str).unwrap_or("");
            let bare = sf_gating::wsp::bare_file_name(name);
            let mut candidates: Vec<PathBuf> = Vec::new();
            for dir in [data.map(Path::to_path_buf), here.clone()].into_iter().flatten() {
                if let Some(b) = &bare {
                    candidates.push(dir.join(b));
                }
            }
            if let Some(f) = i.get("file").and_then(Json::as_str) {
                let p = PathBuf::from(f);
                if crate::session::is_plain_local_path(&p) {
                    candidates.push(p);
                }
            }
            let mut found = None;
            let mut refused = Vec::new();
            for c in candidates {
                if let Err(e) = self.session.guard_load(&c) {
                    refused.push(e);
                    continue;
                }
                if c.is_file() {
                    found = Some(c);
                    break;
                }
            }
            let Some(p) = found else {
                inputs_ok = false;
                let why = if refused.is_empty() { "not found".to_string() } else { format!("not opened: {}", refused.join("; ")) };
                r.push_str(&format!("  FAIL  {name}: {why}; give the folder that holds it with --data\n"));
                continue;
            };
            match crate::methods_refs::file_sha256(&p) {
                Some(h) if h == want => {
                    if let Err(e) = self.session.load_fcs_named(&p, name) {
                        inputs_ok = false;
                        r.push_str(&format!("  FAIL  {name}: the file matches but could not be read ({e})\n"));
                    } else if crate::methods_refs::file_sha256(&p).as_deref() != Some(want) {
                        inputs_ok = false;
                        r.push_str(&format!("  FAIL  {name}: {} changed while it was read\n", p.display()));
                    } else {
                        r.push_str(&format!("  PASS  {name}: SHA-256 matches ({})\n", p.display()));
                    }
                }
                Some(h) => {
                    inputs_ok = false;
                    r.push_str(&format!("  FAIL  {name}: {} is a different file (SHA-256 {}…, certificate {}…)\n", p.display(), &h[..12.min(h.len())], &want[..12.min(want.len())]));
                }
                None => {
                    inputs_ok = false;
                    r.push_str(&format!("  FAIL  {name}: {} could not be read\n", p.display()));
                }
            }
        }
        if !inputs_ok {
            r.push_str("NOT VERIFIED: the counts were not recomputed, because the input files above do not match.\n");
            return Ok(Verdict { report: r, ok: false });
        }
        // 3. the gating, reapplied, and every count
        let ws = cert.get("workspace").ok_or("the certificate holds no workspace")?;
        let notes = self.apply_workspace_document(ws)?;
        for n in &notes {
            r.push_str(&format!("  note  {n}\n"));
        }
        let now = counts(self);
        let (mut same, mut diff) = (0usize, Vec::new());
        let mut listed = std::collections::HashSet::new();
        for s in cert.get("results").and_then(Json::as_arr).map(<[Json]>::to_vec).unwrap_or_default() {
            let sname = s.get("sample").and_then(Json::as_str).unwrap_or("?").to_string();
            let mine = now.iter().find(|(n, _)| *n == sname).map(|(_, p)| p.clone());
            for p in s.get("populations").and_then(Json::as_arr).map(<[Json]>::to_vec).unwrap_or_default() {
                let path: Vec<String> = p.get("population").and_then(Json::as_arr).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                // a count is a whole number; anything else matches nothing
                let want = p.get("count").and_then(Json::as_f64).filter(|c| *c >= 0.0 && c.fract() == 0.0).unwrap_or(-1.0) as i64;
                listed.insert((sname.clone(), path.clone()));
                let got = mine.as_ref().and_then(|m| m.iter().find(|(q, _)| *q == path)).map(|(_, c)| *c as i64);
                match got {
                    Some(g) if g == want => same += 1,
                    Some(g) => diff.push(format!("{sname} {}: {g} now, {want} certified", path.join("/"))),
                    None => diff.push(format!("{sname} {}: missing now ({want} certified)", path.join("/"))),
                }
            }
        }
        for (sname, pops) in &now {
            for (path, g) in pops {
                if !listed.contains(&(sname.clone(), path.clone())) {
                    diff.push(format!("{sname} {}: {g} now, not among the certified results", path.join("/")));
                }
            }
        }
        if same + diff.len() == 0 {
            diff.push("the certificate holds no result to compare".into());
        }
        if diff.is_empty() {
            r.push_str(&format!("  PASS  all {same} population counts reproduce exactly\n"));
        } else {
            ok = false;
            r.push_str(&format!("  FAIL  {} of {} population counts differ:\n", diff.len(), same + diff.len()));
            for d in diff.iter().take(30) {
                r.push_str(&format!("        {d}\n"));
            }
            if diff.len() > 30 {
                r.push_str(&format!("        and {} more\n", diff.len() - 30));
            }
        }
        r.push_str(if ok { "VERIFIED\n" } else { "NOT VERIFIED\n" });
        Ok(Verdict { report: r, ok })
    }
}
