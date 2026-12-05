//! Every symbol the interface writes must exist in the fonts the app loads (egui's own plus the OS symbol font).
//! A missing glyph is drawn as an empty box, which reads as a broken button. This scans the string literals of
//! every source file and asks the real font set.

use super::theme;
use eframe::egui::{self, FontId};
use std::path::Path;

fn rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Characters inside "…" literals on one line (comments skipped; good enough for this code base).
fn literal_chars(line: &str) -> Vec<char> {
    let code = line.trim_start();
    if code.starts_with("//") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut inside = false;
    let mut prev = ' ';
    for c in code.chars() {
        if c == '"' && prev != '\\' {
            inside = !inside;
        } else if inside && !c.is_ascii() {
            out.push(c);
        }
        prev = c;
    }
    out
}

#[test]
fn every_symbol_in_the_interface_has_a_glyph() {
    if !Path::new(r"C:\Windows\Fonts\seguisym.ttf").exists() {
        eprintln!("skipped: the Windows symbol font is not on this machine");
        return;
    }
    let ctx = egui::Context::default();
    theme::apply(&ctx, true);
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rs_files(&src, &mut files);
    let mut missing = Vec::new();
    for f in files {
        if f.ends_with("glyph_tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for (i, line) in text.lines().enumerate() {
            for c in literal_chars(line) {
                let ok = ctx.fonts(|fo| fo.has_glyph(&FontId::proportional(13.0), c) && fo.has_glyph(&FontId::monospace(13.0), c));
                if !ok {
                    missing.push(format!("{}:{} U+{:04X} '{c}'", f.strip_prefix(&src).unwrap().display(), i + 1, c as u32));
                }
            }
        }
    }
    assert!(missing.is_empty(), "symbols with no glyph (drawn as boxes):\n{}", missing.join("\n"));
}
