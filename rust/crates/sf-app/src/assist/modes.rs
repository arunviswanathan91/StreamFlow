//! What each command does to the user's analysis, the MCP annotations that follow from it, and the autonomy modes an
//! MCP session can be started in (`streamflow mcp --mode exploratory|targeted|reproducible|audit`).
//!
//! A mode is enforced here, at the server, not asked of the agent: a command outside the mode is neither listed nor
//! run. That is what makes an audit trustworthy — the auditing agent cannot change what it audits, whatever it decides.

use sf_core::json::Json;

/// What a command does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Looks only: answers from the analysis, changes nothing.
    Read,
    /// Computes views or background jobs (maps, clusters, module fits) without changing gates, markers,
    /// compensation or samples.
    Compute,
    /// Changes the analysis (gates, markers, groups, compensation, loaded files); one undo step each.
    Edit,
    /// Removes work: a population and its children, the whole workspace, a compensation.
    Destructive,
    /// Writes a file (inside the folders the user allowed).
    Files,
}

/// Every command's kind. A command missing here is treated as [`Kind::Edit`] (the cautious choice) and a test makes
/// sure none is missing.
pub fn kind(name: &str) -> Kind {
    match name {
        "get_overview" | "get_gating_tree" | "verify_certificate" | "voltage_walk" | "view_plot" | "channel_summary" | "population_stats" | "job_status" | "wait_for_job" | "describe_clusters" | "view_map" | "get_compensation"
        | "find_single_stain_controls" | "check_compensation" | "check_panel" | "fcs_diagnostics" | "gating_strategy" | "cross_sample_matrix" | "agent_folders" | "screenshot"
        | "compare_groups" | "screen_populations" | "summary_plot" | "estimate_spillover" | "review_gate" | "check_batches" | "compare_composition" | "compare_samples" | "assign_panel" | "find_dyes" | "check_cluster_stability" | "compare_to_control" | "differential_state" | "check_spectral_library" | "fit_dose_response" | "compare_hyperspheres" | "compare_clusters_mixed" | "analyze_titration" | "stain_index" | "plan_acquisition" | "absolute_counts" | "check_robustness" | "detection_limits" | "bead_qc" | "analyze_bead_array" | "levey_jennings" | "conditional_markers" | "get_event_image" | "plate_map" | "parameter_classes" | "read_analysis_steps" | "inspect_marker_coexpression" | "detect_rare_populations" | "compare_gate_candidates" | "measure_spread" | "check_compensation_references" | "edge_events" | "meta_cluster_samples" | "phenotype_tree" | "check_cluster_separation" | "correlate" | "population_tree" | "cluster_paths" => Kind::Read,
        "plan_panel" | "rehearse_double_stain" | "run_cell_cycle" | "run_proliferation" | "run_apoptosis" | "show_module" | "run_dim_reduction" | "run_clustering" | "cancel_job" | "compare_on_map" | "set_cluster_naming"
        | "classify_samples" | "run_kinetics" | "run_longitudinal" | "open_in_app" | "compare_unmixing" | "add_to_map" | "image_wall" | "train_image_classifier" | "load_image_classifier" | "suggest_transform" => Kind::Compute,
        "delete_population" | "new_workspace" | "remove_compensation" => Kind::Destructive,
        "save_workspace" | "export_statistics" | "save_analysis_log" | "save_certificate" | "save_gating_template" | "export_flowjo_workspace" | "export_map" | "export_plot" | "export_events" | "save_spectral_library" | "qc_report" | "save_image_classifier" => Kind::Files,
        _ => Kind::Edit,
    }
}

/// How much an MCP session may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Everything (the default).
    #[default]
    Exploratory,
    /// A specific question on the user's analysis: gate, compute and save, but never remove work or start over.
    Targeted,
    /// Apply an approved workflow: open data, apply saved gating templates, read results and export them. No new
    /// gates, no edits, no choices of method.
    Reproducible,
    /// Review an analysis independently: look, recompute and test, and write reports, but change nothing.
    Audit,
    /// Ask before each change: every command that changes the analysis waits in the window as a proposal until the
    /// user accepts it (it then runs) or rejects it (nothing happens). Needs the window.
    Propose,
}

/// Whether a command waits for the user's decision when changes are proposals: what changes the analysis or
/// removes work. Reading, computing maps and writing reports go ahead.
pub fn held(name: &str) -> bool {
    matches!(kind(name), Kind::Edit | Kind::Destructive)
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "exploratory" | "explore" => Some(Mode::Exploratory),
            "targeted" => Some(Mode::Targeted),
            "reproducible" | "replay" => Some(Mode::Reproducible),
            "audit" => Some(Mode::Audit),
            "propose" | "ask" => Some(Mode::Propose),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Exploratory => "exploratory",
            Mode::Targeted => "targeted",
            Mode::Reproducible => "reproducible",
            Mode::Audit => "audit",
            Mode::Propose => "propose",
        }
    }

    /// Whether this mode lets a session run `name`.
    pub fn allows(self, name: &str) -> bool {
        match self {
            // every command, but the changes wait for the user (see [`held`])
            Mode::Exploratory | Mode::Propose => true,
            Mode::Targeted => kind(name) != Kind::Destructive,
            Mode::Reproducible => {
                matches!(kind(name), Kind::Read | Kind::Files) || matches!(name, "open_files" | "open_images" | "open_workspace" | "apply_gating_template" | "new_workspace" | "replay_analysis")
            }
            // reports only: no workspace or template (they would carry the auditor's state as the analysis)
            Mode::Audit => {
                matches!(kind(name), Kind::Read) || matches!(name, "run_dim_reduction" | "run_clustering" | "compare_on_map" | "cancel_job" | "export_statistics" | "export_plot" | "save_analysis_log" | "qc_report")
            }
        }
    }

    /// The paragraph the server's instructions add for this mode.
    pub fn instructions(self) -> &'static str {
        match self {
            Mode::Exploratory => "",
            Mode::Targeted => "This session is in TARGETED mode: answer the user's specific question. You may gate, compute and save, but commands that remove work (delete_population, new_workspace, remove_compensation) are not available.",
            Mode::Reproducible => "This session is in REPRODUCIBLE mode: apply an approved workflow exactly. Open the data, apply the saved gating template (apply_gating_template), then read and export the results. Creating or editing gates, compensation and markers is not available: if the template does not fit the data, report that instead of adjusting anything.",
            Mode::Audit => "This session is in AUDIT mode: review the analysis independently. You can look at every plot, statistic and gate, recompute maps, clusters and tests, and write reports (export_statistics, export_plot, save_analysis_log), but nothing that changes the analysis is available. Report what you find: gates that sit on the wrong population or cut through a population, tests that treat events as replicates, unsupported claims, maps whose quality does not support their reading.",
            Mode::Propose => PROPOSE_WORDS,
        }
    }
}

/// What an agent is told when its changes are proposals (by its session's mode or by the user's switch in the window).
pub const PROPOSE_WORDS: &str = "This session is in PROPOSE mode (ask before each change): every command that changes the analysis (gates, markers, compensation, groups, deletions) waits in the StreamFLOW window as a proposal until the user accepts or rejects it, and your call returns when they decide: with the command's own answer if accepted, or as an error saying it was rejected (with the user's reason when they gave one). A rejection changes nothing; ask the user in your chat what they want instead of trying variations. Looking, computing maps and clusters, and saving reports are not held. Make one change per call and say in your chat what each proposal is for, so the user can judge it.";

/// "create_gate" -> "Create gate".
pub fn title(name: &str) -> String {
    let mut t = name.replace('_', " ");
    if let Some(f) = t.get(..1) {
        t.replace_range(..1, &f.to_ascii_uppercase());
    }
    t.replace("Fcs ", "FCS ").replace(" fmo ", " FMO ").replace("flowjo", "FlowJo")
}

/// The MCP tool annotations (protocol 2025-03-26 and later) for a command.
pub fn annotations(name: &str) -> Json {
    let k = kind(name);
    Json::obj()
        .with("title", Json::Str(title(name)))
        .with("readOnlyHint", Json::Bool(k == Kind::Read))
        // edits are one undo step each; a removal is undoable too but takes work out of the analysis
        .with("destructiveHint", Json::Bool(k == Kind::Destructive))
        .with("idempotentHint", Json::Bool(k == Kind::Read))
        .with("openWorldHint", Json::Bool(false))
}

/// A plain message when `args` lacks a required argument or is not an object; `None` when the call is well formed.
pub fn check_arguments(name: &str, schema: Option<&Json>, args: &Json) -> Option<String> {
    let schema = schema?;
    if !matches!(args, Json::Obj(_)) {
        return Some(format!("{name}: the arguments must be a JSON object"));
    }
    let props: Vec<String> = match schema.get("properties") {
        Some(Json::Obj(p)) => p.iter().map(|(k, _)| k.clone()).collect(),
        _ => vec![],
    };
    let missing: Vec<&str> = schema.get("required").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).filter(|r| args.get(r).is_none()).collect();
    if missing.is_empty() {
        return None;
    }
    Some(format!("{name} needs {} (it takes: {})", missing.iter().map(|m| format!("'{m}'")).collect::<Vec<_>>().join(", "), props.join(", ")))
}

/// Arguments the command does not take (a misspelt name would otherwise be ignored without a word).
pub fn unknown_arguments(schema: Option<&Json>, args: &Json) -> Vec<String> {
    let (Some(Json::Obj(props)), Json::Obj(given)) = (schema.and_then(|s| s.get("properties")), args) else { return vec![] };
    given.iter().map(|(k, _)| k).filter(|k| !props.iter().any(|(p, _)| p == *k)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_a_deliberate_kind_and_modes_nest() {
        let names = super::super::tools::names();
        // commands that fall through to Edit must be ones that really edit
        let edits = ["create_gate", "run_qc", "run_pseudotime", "edit_gate", "rename_population", "apply_to_samples", "open_files", "open_workspace", "set_panel", "set_fmo_threshold", "set_marker", "create_boolean", "create_sample_group", "edit_sample_group", "threshold_from_group", "apply_gating_template", "compute_compensation", "apply_compensation", "set_spillover", "approve_clusters", "approve_rules", "map_to_gating", "spectral_unmix", "normalize_batches", "adapt_gate", "create_formula_channel", "auto_gate", "gate_densest", "gate_from_cluster", "virtual_fmo", "gating_tree", "undo", "link_images", "compute_image_features", "classify_images", "find_similar_images", "image_set", "hyperfinder", "reunmix_from_file", "scale_rules", "replay_analysis", "index_sort", "annotate_cells", "dafi_refine_gate", "transfer_thresholds", "open_images", "gate_cell_cycle", "gate_singlets", "gate_by_value", "debarcode"];
        for n in &names {
            if kind(n) == Kind::Edit {
                assert!(edits.contains(&n.as_str()), "{n} has no kind: add it to modes::kind");
            }
        }
        for n in &names {
            // audit and reproducible never edit or remove anything; targeted never removes
            assert!(!Mode::Audit.allows(n) || !matches!(kind(n), Kind::Edit | Kind::Destructive), "{n}");
            assert!(!Mode::Reproducible.allows(n) || kind(n) != Kind::Edit || n == "open_files" || n == "open_images" || n == "open_workspace" || n == "apply_gating_template" || n == "replay_analysis", "{n}");
            assert!(!Mode::Targeted.allows(n) || kind(n) != Kind::Destructive, "{n}");
            assert!(Mode::Exploratory.allows(n));
        }
        assert!(Mode::Audit.allows("check_compensation") && !Mode::Audit.allows("create_gate") && !Mode::Audit.allows("save_workspace"));
        assert_eq!(Mode::parse("Audit"), Some(Mode::Audit));
        assert_eq!(title("fcs_diagnostics"), "FCS diagnostics");
    }

    #[test]
    fn required_and_unknown_arguments_are_named() {
        let schema = Json::parse(r#"{"type":"object","properties":{"channel":{"type":"string"},"bins":{"type":"integer"}},"required":["channel"]}"#).unwrap();
        assert_eq!(check_arguments("run_kinetics", Some(&schema), &Json::parse("{}").unwrap()).unwrap(), "run_kinetics needs 'channel' (it takes: bins, channel)");
        assert!(check_arguments("run_kinetics", Some(&schema), &Json::parse(r#"{"channel":"x"}"#).unwrap()).is_none());
        assert_eq!(unknown_arguments(Some(&schema), &Json::parse(r#"{"channel":"x","bin":3}"#).unwrap()), vec!["bin".to_string()]);
    }
}
