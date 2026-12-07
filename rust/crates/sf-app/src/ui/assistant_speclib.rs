//! A spectral library per instrument for AI agents: `save_spectral_library` writes the current unmixing model's
//! dye spectra (with the instrument from the controls' $CYT / $CYTSN keywords) to a `.sfl` file, and
//! `check_spectral_library` compares the current model with one: a dye whose peak-scaled spectrum moved by more than
//! 0.03 in any detector has changed (a new tandem lot, a laser or filter change), and the library's dyes without a
//! control this time are listed.

use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;

type R<T> = Result<T, String>;

impl App {
    pub(super) fn run_speclib_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "save_spectral_library" => self.sl_save(input),
            "check_spectral_library" => self.sl_check(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    /// $CYT and $CYTSN of the sample the first control came from ("" when the files do not say).
    fn sl_instrument(&self) -> String {
        let Some(m) = self.spec.model.as_ref() else { return String::new() };
        let Some(s) = m.infos.first().and_then(|i| self.session.samples().iter().find(|s| s.name == i.sample)) else { return String::new() };
        let kw = |k: &str| s.keywords.get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        [kw("$CYT"), kw("$CYTSN").map(|v| format!("SN {v}"))].into_iter().flatten().collect::<Vec<_>>().join(" ")
    }

    fn sl_model(&self) -> R<&crate::spectral_app::SpectralModel> {
        self.spec.model.as_ref().ok_or_else(|| "there is no unmixing model yet: run spectral_unmix with the single-stain controls first".to_string())
    }

    fn sl_save(&mut self, input: &Json) -> R<String> {
        let path = input.get("path").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("'path' is required (a .sfl file)")?;
        let model = self.sl_model()?;
        let inst = self.sl_instrument();
        let doc = crate::spectral_app::library_json(model, &inst);
        std::fs::write(path, doc.write()).map_err(|e| format!("could not save {path}: {e}"))?;
        Ok(format!(
            "Saved {} dye spectra ({}) over {} detectors as a spectral library: {path}{}. Check later runs against it with check_spectral_library.",
            model.f(),
            model.fluors.join(", "),
            model.d(),
            if inst.is_empty() { " (the controls name no instrument)".to_string() } else { format!(", instrument {inst}") }
        ))
    }

    fn sl_check(&mut self, input: &Json) -> R<String> {
        let path = input.get("path").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("'path' is required (a .sfl file)")?;
        let tol = input.get("tolerance").and_then(Json::as_f64).filter(|t| *t > 0.0 && *t < 1.0).unwrap_or(0.03);
        let rep = self.library_report(path, tol)?;
        let (diffs, only_lib, lib_inst, inst) = (&rep.diffs, &rep.only_lib, &rep.lib_inst, &rep.inst);
        let mut out = format!("Spectra now vs the library {path} (peak-scaled; changed = more than {tol} in any detector):\n");
        if !lib_inst.is_empty() && !inst.is_empty() && lib_inst != inst {
            out.push_str(&format!("Note: the library was made on {lib_inst}, these controls on {inst}: differences may be the instrument, not the dyes.\n"));
        }
        for x in diffs {
            out.push_str(&format!("  {:<10} largest difference {:.3} in {}: {}\n", x.dye, x.max_diff, x.at, if x.changed { "CHANGED (new lot of a tandem, a laser or filter change, or a different control: check before reusing old settings)" } else { "same" }));
        }
        let changed = diffs.iter().filter(|x| x.changed).count();
        out.push_str(&format!("{} dye(s) compared, {changed} changed.", diffs.len()));
        let not_in = &rep.not_in;
        if !not_in.is_empty() {
            out.push_str(&format!(" Not in the library: {}.", not_in.join(", ")));
        }
        if !only_lib.is_empty() {
            out.push_str(&format!(" In the library but without a control this time: {}.", only_lib.join(", ")));
        }
        Ok(out)
    }

    /// `check_spectral_library`'s numbers: each dye's largest peak-scaled difference from the library at `path`,
    /// the library's dyes without a control now, this model's dyes not in the library, and both instruments.
    pub(crate) fn library_report(&self, path: &str, tol: f64) -> R<LibraryReport> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {path}: {e}"))?;
        let lib = Json::parse(&text).map_err(|e| format!("{path}: {e}"))?;
        let model = self.sl_model()?;
        let (diffs, only_lib, lib_inst) = crate::spectral_app::compare_library(model, &lib, tol)?;
        let not_in = model.fluors.iter().filter(|f| !diffs.iter().any(|x| &x.dye == *f)).cloned().collect();
        Ok(LibraryReport { diffs, only_lib, lib_inst, inst: self.sl_instrument(), not_in })
    }
}

/// `check_spectral_library`.
#[derive(Debug, Clone)]
pub(crate) struct LibraryReport {
    pub diffs: Vec<crate::spectral_app::LibraryDiff>,
    pub only_lib: Vec<String>,
    pub lib_inst: String,
    pub inst: String,
    pub not_in: Vec<String>,
}
