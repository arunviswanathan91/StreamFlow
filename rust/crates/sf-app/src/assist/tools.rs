//! StreamFLOW's command registry for agents, as JSON Schema: what MCP lists (`inputSchema`) and what
//! `streamflow commands` prints. Each command is run by `ui::assistant_tools` on the real app.

use sf_core::json::Json;

/// How to use the app well (the MCP server's `instructions`).
pub const GUIDE: &str = "You are working inside StreamFLOW, a flow cytometry analysis app, on the user's open workspace. \
You act only through the tools; every number (event counts, percentages, statistics) must come from a tool, never from your own estimate.\n\
How the app works: each loaded FCS file is a sample (numbered from 0). Each sample has a gating tree; a population is named by its path of \
population names below All Events, e.g. [\"Lymphocytes\", \"Single cells\", \"CD3+\"]; the empty path [] is All Events. \
Gate coordinates are always given in the channel's own data values (the numbers printed on the plot axes), whatever the axis scale. \
Scatter channels (FSC, SSC, Time) are shown on a linear axis, fluorescence on a logicle (biexponential) axis.\n\
Good practice: start with get_overview and get_gating_tree; look at a population with view_plot before you gate it; use channel_summary for \
exact percentiles and valley thresholds when placing a gate edge; after creating a gate, read back its count and percentage and view the plot \
again to check the gate sits where you meant. Standard order for immunophenotyping: cells (FSC-A vs SSC-A), single cells (FSC-A vs FSC-H), \
live cells (viability dye negative), then lineage markers. Use apply_to_samples to put the same gate on the other samples, then check a few of them.\n\
Compensation: find_single_stain_controls, then gate the cells (FSC-A vs SSC-A, excluding debris) on one control and apply_to all_samples, \
then compute_compensation with that population, then check_compensation on EACH control (with the population) and look at the \
pictures: the stained population must lie flat against every other detector; fix a tilt with set_spillover and check again. Only then \
apply it to the samples. Gates on compensated data use the Comp- channels.\n\
Every gating change is one undo step (the undo command, or Ctrl+Z in the app). When something is ambiguous (which marker is which, whether a dim \
population counts as positive, whether a gate should go on every sample) ask the user in your chat rather than guess, and tell them \
briefly what you did and what each population contains when you finish.";

const TOOLS: &str = r#"[
{"name":"get_overview","description":"The samples loaded (index, file name, event count, groups, compensation), the channels with their marker names and ranges, and what the app is showing. Call this first.","input_schema":{"type":"object","properties":{}}},
{"name":"get_gating_tree","description":"The gating tree of one sample: every population with its path, gate type and channels, event count and percentage of its parent.","input_schema":{"type":"object","properties":{"sample":{"type":"integer","description":"Sample index (default 0)."}}}},
{"name":"view_plot","description":"A picture of a population: a pseudocolour density plot of two channels, or a histogram of one channel when y_channel is left out, with the existing child gates drawn on it. Axis numbers are data values; use them for gate coordinates.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"},"description":"Path below All Events; [] is All Events."},"x_channel":{"type":"string"},"y_channel":{"type":"string"},"show_gates":{"type":"boolean","description":"Draw the gates already drawn on these axes (default true)."}},"required":["population","x_channel"]}},
{"name":"channel_summary","description":"Exact numbers for channels of a population: event count, percentiles (0.5, 5, 25, 50, 75, 95, 99.5), mean, and an Otsu valley threshold with the fraction of events above it. Use it to place gate edges precisely.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}},"channels":{"type":"array","items":{"type":"string"}}},"required":["population","channels"]}},
{"name":"create_gate","description":"Draw a gate on a population (one undo step). rectangle: x_min, x_max, y_min, y_max. interval (one channel): x_min, x_max. ellipse: the box it fills, x_min..x_max and y_min..y_max (on the plot's scale), optional angle_degrees. polygon: vertices [[x, y], ...] (3 or more). quadrant: x, y of the crosshair; makes four populations. All coordinates are data values as printed on the axes. Returns the new population's count and percentage of parent.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"parent":{"type":"array","items":{"type":"string"},"description":"Path of the population to gate; [] is All Events."},"name":{"type":"string","description":"Name of the new population (not used for a quadrant)."},"type":{"type":"string","enum":["rectangle","interval","ellipse","polygon","quadrant"]},"x_channel":{"type":"string"},"y_channel":{"type":"string"},"x_min":{"type":"number"},"x_max":{"type":"number"},"y_min":{"type":"number"},"y_max":{"type":"number"},"x":{"type":"number"},"y":{"type":"number"},"angle_degrees":{"type":"number"},"vertices":{"type":"array","items":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}},"apply_to":{"type":"string","description":"\"this_sample\" (default), \"all_samples\", or the name of a sample group."}},"required":["parent","type","x_channel"]}},
{"name":"edit_gate","description":"Move or reshape an existing gate (one undo step); the populations below it are kept. Give the same coordinates as create_gate for its type.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}},"x_min":{"type":"number"},"x_max":{"type":"number"},"y_min":{"type":"number"},"y_max":{"type":"number"},"angle_degrees":{"type":"number"},"vertices":{"type":"array","items":{"type":"array","items":{"type":"number"}}}},"required":["population"]}},
{"name":"rename_population","description":"Rename a population (the gates below it keep working; one undo step).","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}},"new_name":{"type":"string"}},"required":["population","new_name"]}},
{"name":"delete_population","description":"Delete a population and everything gated below it (one undo step).","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}}},"required":["population"]}},
{"name":"apply_to_samples","description":"Copy a gate (and, with include_children, every gate below it) from one sample to all samples or to a sample group. Returns how many samples received it.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}},"target":{"type":"string","description":"\"all_samples\" or a group name."},"include_children":{"type":"boolean"}},"required":["population","target"]}},
{"name":"population_stats","description":"A statistics table computed by the app. metrics: count, pct_parent, pct_total, median, mean, geomean, sd, cv, robust_cv, robust_sd, mad, min, max, or pNN for a percentile (e.g. p95). Channel metrics are computed for each listed channel.","input_schema":{"type":"object","properties":{"samples":{"type":"array","items":{"type":"integer"},"description":"Default: every sample."},"populations":{"type":"array","items":{"type":"array","items":{"type":"string"}}},"metrics":{"type":"array","items":{"type":"string"}},"channels":{"type":"array","items":{"type":"string"}}},"required":["populations","metrics"]}},
{"name":"open_in_app","description":"Open a population in a graph tab in the app so the user sees it, optionally on given axes.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}},"x_channel":{"type":"string"},"y_channel":{"type":"string"}},"required":["population"]}},
{"name":"undo","description":"Undo the last gating change on a sample (the same as Ctrl+Z).","input_schema":{"type":"object","properties":{"sample":{"type":"integer"}}}},
{"name":"open_files","description":"Load FCS files (full paths) as new samples, or a FlowJo .wsp workspace (its FCS files are found next to it).","input_schema":{"type":"object","properties":{"paths":{"type":"array","items":{"type":"string"}}},"required":["paths"]}},
{"name":"open_workspace","description":"Open a StreamFLOW workspace (.sfw) with its gates, groups and settings; its FCS files are loaded from where it says (or next to it). Replaces what is open.","input_schema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}},
{"name":"save_workspace","description":"Save the gating, groups and settings as a StreamFLOW workspace (.sfw). Without a path, saves to the workspace's current file.","input_schema":{"type":"object","properties":{"path":{"type":"string"}}}},
{"name":"export_statistics","description":"Write a statistics table to a CSV file: one row per sample and population, the given metrics (as population_stats) as columns.","input_schema":{"type":"object","properties":{"path":{"type":"string"},"samples":{"type":"array","items":{"type":"integer"}},"populations":{"type":"array","items":{"type":"array","items":{"type":"string"}}},"metrics":{"type":"array","items":{"type":"string"}},"channels":{"type":"array","items":{"type":"string"}}},"required":["path","populations","metrics"]}},
{"name":"set_marker","description":"Give a channel its marker name (e.g. FL1-A is CD3) for every sample, or clear it with an empty name. Plots, tables and channel lookups then use it.","input_schema":{"type":"object","properties":{"channel":{"type":"string"},"marker":{"type":"string"}},"required":["channel","marker"]}},
{"name":"create_boolean","description":"A Boolean population from existing ones: op \"and\" (in all), \"or\" (in any), \"not\" (outside one), or \"combinations\" (one population per +/- pattern, e.g. the 8 combinations of IFNg+, TNF+, IL2+ for polyfunctionality). Placed under 'parent' (default: the populations' common parent). Returns each new population's count and percentage.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"populations":{"type":"array","items":{"type":"array","items":{"type":"string"}}},"op":{"type":"string","enum":["and","or","not","combinations"]},"name":{"type":"string","description":"For and/or/not (default: built from the names)."},"parent":{"type":"array","items":{"type":"string"}},"include_all_negative":{"type":"boolean","description":"combinations only (default false)."},"all_samples":{"type":"boolean","description":"Make it on every sample that has these populations (default false)."}},"required":["populations","op"]}},
{"name":"run_cell_cycle","description":"Fit the DNA content histogram of a population (single cells, linear DNA dye channel) with the Dean-Jett-Fox (default) or Watson model: G0/G1, S and G2/M percentages, peak positions, CVs and fit quality. Opens the Cell Cycle screen.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}},"channel":{"type":"string"},"model":{"type":"string","enum":["dean_jett_fox","watson"]}},"required":["channel"]}},
{"name":"run_proliferation","description":"Fit dye-dilution generations (CFSE, CTV) of a population: proliferation index, division index, percent divided, and the share of each generation. Opens the Proliferation screen.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}},"channel":{"type":"string"},"generations":{"type":"integer","description":"Maximum generations to fit (default 8)."}},"required":["channel"]}},
{"name":"run_apoptosis","description":"Annexin V against a viability dye: live, early apoptotic, late apoptotic and necrotic percentages. Give an unstained or untreated tube as control_sample for thresholds you can trust; without one they are an automatic guess and the answer says so. Opens the Apoptosis screen.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"}},"annexin_channel":{"type":"string"},"viability_channel":{"type":"string"},"control_sample":{"type":"integer"}},"required":["annexin_channel","viability_channel"]}},
{"name":"compare_groups","description":"A statistical test of one statistic between groups of samples (the app chooses the test as its Stats Comparison module does: Mann-Whitney, Wilcoxon when paired, Kruskal-Wallis with Dunn post hoc for 3+ groups). groups: {\"Control\": [0, 1, 2], \"Treated\": [3, 4, 5]} or a list of sample group names. Returns every sample's value, the test, p and post hoc p.","input_schema":{"type":"object","properties":{"groups":{"description":"Object of name -> sample numbers, or a list of sample group names."},"population":{"type":"array","items":{"type":"string"}},"metric":{"type":"string","description":"As population_stats (default pct_parent)."},"channel":{"type":"string"},"paired":{"type":"boolean"}},"required":["groups"]}},
{"name":"create_sample_group","description":"Make a sample group from sample numbers (name + samples), or one group per value of an FCS keyword (keyword, e.g. a $SRC or plate-well keyword). Groups can receive gates (apply_to) and be compared (compare_groups).","input_schema":{"type":"object","properties":{"name":{"type":"string"},"samples":{"type":"array","items":{"type":"integer"}},"keyword":{"type":"string"}}}},
{"name":"show_module","description":"Switch the app to a module screen (e.g. Workstation, Compensation, Statistics, Cell Cycle, Proliferation, Apoptosis, Stats Comparison, Dim. Reduction, Clustering, Layout) so the user, or a screenshot, sees it.","input_schema":{"type":"object","properties":{"module":{"type":"string"}},"required":["module"]}},
{"name":"check_panel","description":"Panel spectral check of a sample: which dye each channel carries (from its name or marker label), dye pairs whose emission peaks are within 30 nm (likely spillover), and the largest measured spillovers from its compensation matrix.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"}}}},
{"name":"fcs_diagnostics","description":"Quality check and self-description of a sample's FCS file: a PASS / WARN / FAIL verdict (event count far from the other samples, very few events, events saturated at a channel's top value), the acquisition keywords (cytometer, date, operator, $TOT ...) and the parameter table ($PnN, $PnS, $PnR, $PnB, $PnE).","input_schema":{"type":"object","properties":{"sample":{"type":"integer"}}}},
{"name":"get_compensation","description":"The compensation of each sample: whether a matrix is applied and where it came from, whether the FCS file carries its own ($SPILLOVER) matrix, and the matrix itself as spillover percentages (row = the dye's own detector, column = the detector it spills into). Compensated values are the channels named Comp-<detector>; the raw detector channels stay as they were.","input_schema":{"type":"object","properties":{"sample":{"type":"integer","description":"Show this sample's matrix (default: the first compensated sample, else sample 0)."}}}},
{"name":"find_single_stain_controls","description":"For every sample, which detector it looks like a single-stain control for: guessed from the file name and from where its brightest signal is. Use it before compute_compensation and confirm unclear ones with the user.","input_schema":{"type":"object","properties":{}}},
{"name":"compute_compensation","description":"Calculate a spillover matrix from single-stain control samples. method \"medians\" (FlowJo's: positive minus negative population medians; needs a negative population in each control) or \"slope\" (robust slope; works without negatives). The matrix is put in the Compensation editor and returned; it is applied only with apply_to.","input_schema":{"type":"object","properties":{"controls":{"type":"array","items":{"type":"object","properties":{"sample":{"type":"integer"},"detector":{"type":"string"}},"required":["sample","detector"]},"description":"Default: the controls found by file name."},"population":{"type":"array","items":{"type":"string"},"description":"Compute on this population of each control (e.g. [\"Cells\"], a scatter gate drawn on every control): stained and unstained cells of the same kind give a cleaner estimate than all events with debris. Recommended."},"method":{"type":"string","enum":["medians","slope"]},"apply_to":{"type":"string","description":"\"none\" (default), \"all_samples\", or a group name."}}}},
{"name":"apply_compensation","description":"Apply a matrix to samples. matrix: \"editor\" (the one in the Compensation editor, e.g. from compute_compensation), \"embedded\" (each file's own $SPILLOVER), or \"custom\" with detectors and spillover (rows of fractions, row = from detector, e.g. 0.12 for 12 %). Gates on Comp- channels are re-evaluated.","input_schema":{"type":"object","properties":{"matrix":{"type":"string","enum":["editor","embedded","custom"]},"detectors":{"type":"array","items":{"type":"string"}},"spillover":{"type":"array","items":{"type":"array","items":{"type":"number"}}},"samples":{"type":"array","items":{"type":"integer"},"description":"Default: every sample."},"non_negative":{"type":"boolean","description":"Non-negative least squares instead of the standard inverse (default false)."}},"required":["matrix"]}},
{"name":"set_spillover","description":"Fine-tune one spillover value of the applied matrix and re-apply it (one value, e.g. FITC-A into PE-A = 12.5 %). Applies to every sample that has the same matrix as the given sample.","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"from":{"type":"string","description":"The dye's own detector."},"into":{"type":"string","description":"The detector it spills into."},"percent":{"type":"number"}},"required":["from","into","percent"]}},
{"name":"remove_compensation","description":"Remove the applied compensation from samples (the Comp- channels go away; gates drawn on them cannot be evaluated until it is applied again).","input_schema":{"type":"object","properties":{"samples":{"type":"array","items":{"type":"integer"},"description":"Default: every sample."}}}},
{"name":"check_compensation","description":"Check a matrix on a sample: the correlation left between every pair of compensated detectors (|r| > threshold is flagged: r > 0 under-compensated, r < 0 over-compensated; on a single-stain control only pairs with its own detector judge the matrix, on a stained sample co-expressed markers also correlate), with a before/after picture of the worst pair or of the pair you name (left uncompensated, right compensated, same logicle axes).","input_schema":{"type":"object","properties":{"sample":{"type":"integer"},"population":{"type":"array","items":{"type":"string"},"description":"Check on this population only (e.g. the cells)."},"control_detector":{"type":"string","description":"The detector this sample is a single-stain control for (default: guessed from its file name)."},"matrix":{"type":"string","enum":["applied","editor","embedded"],"description":"Default: applied, else editor, else embedded."},"x_channel":{"type":"string"},"y_channel":{"type":"string"},"threshold":{"type":"number","description":"Default 0.2."}}}},
{"name":"screenshot","description":"A picture of the StreamFLOW window as the user sees it right now (only with the app open, not headless).","input_schema":{"type":"object","properties":{}}}
]"#;

/// Commands that need the window (left out of headless sessions).
pub const WINDOW_ONLY: [&str; 2] = ["screenshot", "open_in_app"];

/// Every command as `name`, `description`, `input_schema`.
pub fn all() -> Vec<Json> {
    let Ok(Json::Arr(all)) = Json::parse(TOOLS) else { unreachable!("the command list is valid JSON (checked by a test)") };
    all
}

/// The list in MCP's shape (`inputSchema`); without the window-only commands when headless.
pub fn mcp_tools(headless: bool) -> Vec<Json> {
    all()
        .into_iter()
        .filter(|t| !headless || !WINDOW_ONLY.contains(&t.get("name").and_then(Json::as_str).unwrap_or("")))
        .map(|t| {
            Json::obj()
                .with("name", t.get("name").cloned().unwrap_or(Json::Null))
                .with("description", t.get("description").cloned().unwrap_or(Json::Null))
                .with("inputSchema", t.get("input_schema").cloned().unwrap_or(Json::Null))
        })
        .collect()
}

pub fn names() -> Vec<String> {
    all().iter().filter_map(|t| t.get("name").and_then(Json::as_str).map(str::to_string)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_name_a_description_and_an_object_schema() {
        let all = all();
        assert_eq!(all.len(), 34);
        for t in &all {
            let name = t.get("name").and_then(Json::as_str).unwrap();
            assert!(name.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "{name}");
            assert!(t.get("description").and_then(Json::as_str).map_or(false, |d| d.len() > 20), "{name}");
            let s = t.get("input_schema").unwrap();
            assert_eq!(s.get("type").and_then(Json::as_str), Some("object"), "{name}");
            for r in s.get("required").and_then(Json::as_arr).unwrap_or(&[]) {
                assert!(s.get("properties").and_then(|p| p.get(r.as_str().unwrap())).is_some(), "{name}: required {r:?} is not a property");
            }
        }
        assert!(mcp_tools(false).iter().all(|t| t.get("inputSchema").is_some()));
        assert_eq!(mcp_tools(true).len(), all.len() - WINDOW_ONLY.len());
    }
}
