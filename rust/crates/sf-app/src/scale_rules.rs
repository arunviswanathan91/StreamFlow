//! The user's per-cytometer scaling rules (plan I4): kept in the user folder (`scale-rules.json` beside the agent
//! settings, never in a workspace), applied when files are opened into a workspace. The rules themselves and how a
//! rule turns into a scale are `sf_core::scalerules`.
//!
//! The rules are process-wide: the app loads them at start ([`load_user_file`]). Tests never load the file, so the
//! list stays empty there and every default scale is the built-in one.

use sf_core::json::Json;
use sf_core::scalerules::{rules_from_json, rules_to_json, ScaleRule};
use std::sync::RwLock;

static RULES: RwLock<Vec<ScaleRule>> = RwLock::new(Vec::new());
/// Whether `set` also writes the user file (only after `load_user_file`, i.e. in the real app).
static PERSIST: RwLock<bool> = RwLock::new(false);

const FILE: &str = "scale-rules.json";

/// The rules in force (empty when there are none).
pub fn current() -> Vec<ScaleRule> {
    RULES.read().map(|r| r.clone()).unwrap_or_default()
}

/// Read the user's rules (at app start). A broken file is reported and leaves no rules (never half of them).
pub fn load_user_file() -> Result<usize, String> {
    if let Ok(mut p) = PERSIST.write() {
        *p = true;
    }
    let Some(dir) = crate::assist::user_dir() else { return Ok(0) };
    let path = dir.join(FILE);
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(0) };
    let rules = Json::parse(&text).map_err(|e| format!("{}: {e}", path.display())).and_then(|j| rules_from_json(j.get("rules").unwrap_or(&j)).map_err(|e| format!("{}: {e}", path.display())))?;
    let n = rules.len();
    if let Ok(mut r) = RULES.write() {
        *r = rules;
    }
    Ok(n)
}

/// Replace the rules; in the real app they are written to the user file at once (whole or not at all).
pub fn set(rules: Vec<ScaleRule>) -> Result<(), String> {
    for (i, r) in rules.iter().enumerate() {
        r.check().map_err(|e| format!("rule {}: {e}", i + 1))?;
    }
    if PERSIST.read().map(|p| *p).unwrap_or(false) {
        let dir = crate::assist::user_dir().ok_or("no user folder (APPDATA) to keep the rules in")?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let doc = Json::obj().with("format", Json::Str("streamflow-scale-rules-1".into())).with("rules", rules_to_json(&rules));
        crate::assist::bridge::write_atomic(&dir.join(FILE), &doc.write()).map_err(|e| e.to_string())?;
    }
    if let Ok(mut r) = RULES.write() {
        *r = rules;
    }
    Ok(())
}
