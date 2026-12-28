//! The analysis log as one web page (`.html`): everything a reader needs to check the work without the program -
//! how each population was gated, its counts in every file, the methods and every step. One file, no script and
//! nothing fetched, so it can be mailed or kept with the data.

use super::App;
use crate::figure::{to_svg, xml_escape as esc};
use sf_gating::GateTree;

/// Files whose gating is drawn; the tables always hold all of them.
const DRAWN: usize = 24;

const STYLE: &str = "body{font:15px/1.5 'Segoe UI',system-ui,sans-serif;color:#1d1d1f;background:#fff;max-width:1100px;margin:32px auto;padding:0 20px}h1{font-size:24px;margin:0 0 4px}h2{font-size:18px;margin:36px 0 8px}p{max-width:75ch}.wide{overflow-x:auto}table{border-collapse:collapse;font-size:13px;font-variant-numeric:tabular-nums}th,td{padding:4px 10px;border-bottom:1px solid #ddd;text-align:right;white-space:nowrap}th:first-child,td:first-child{text-align:left}td small{color:#5c5c61;margin-left:6px}pre{white-space:pre-wrap;overflow-wrap:anywhere;font:12.5px/1.5 Consolas,monospace}svg{max-width:100%;height:auto}figure{margin:12px 0 28px}details{margin:8px 0}summary{cursor:pointer}@media print{body{margin:0;max-width:none}figure,tr{break-inside:avoid}}";

impl App {
    /// `log`: the text of the analysis log, put at the end as it is (the .md form is the one whose steps can be run again).
    pub(super) fn report_page(&mut self, methods: &str, log: &str) -> Result<String, String> {
        let n = self.session.samples().len();
        // every population of any file, in tree order, with its count and share per file
        let mut paths: Vec<Vec<String>> = Vec::new();
        let mut cells: Vec<std::collections::HashMap<Vec<String>, (usize, f64)>> = Vec::new();
        for si in 0..n {
            let nodes = self.session.tree(si).self_and_descendants(GateTree::ROOT).map_err(|e| e.to_string())?;
            let mut of = std::collections::HashMap::new();
            for node in nodes.into_iter().skip(1) {
                let path = self.session.tree(si).path(node).map_err(|e| e.to_string())?;
                if !paths.contains(&path) {
                    // behind the last one already listed under the same parent, so a branch stays together
                    let parent = &path[..path.len() - 1];
                    let at = paths.iter().rposition(|p| p.starts_with(parent)).map_or(paths.len(), |i| i + 1);
                    paths.insert(at, path.clone());
                }
                of.insert(path, self.pct_of_parent(si, node));
            }
            cells.push(of);
        }
        let title = self.file.path.as_ref().and_then(|p| p.file_stem()).map_or("Flow cytometry analysis".to_string(), |s| s.to_string_lossy().into_owned());
        let mut out = format!("<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{t}</title><style>{STYLE}</style></head><body>\n<h1>{t}</h1>\n<p>{n} file(s), {} population(s). Written by StreamFLOW {}.</p>\n", paths.len(), env!("CARGO_PKG_VERSION"), t = esc(&title));
        if !paths.is_empty() {
            out += "<h2>Cells in each population</h2>\n<p>Count, and share of the population above it in percent.</p>\n<div class=\"wide\"><table><thead><tr><th>File</th>";
            for p in &paths {
                out += &format!("<th title=\"{}\">{}</th>", esc(&p.join(" > ")), p.iter().map(|s| esc(s)).collect::<Vec<_>>().join("<br>"));
            }
            out += "</tr></thead><tbody>\n";
            for (si, of) in cells.iter().enumerate() {
                out += &format!("<tr><td>{}</td>", esc(&self.session.sample(si).name));
                for p in &paths {
                    out += &match of.get(p) {
                        Some((c, pct)) if pct.is_finite() => format!("<td>{c}<small>{pct:.2}</small></td>"),
                        Some((c, _)) => format!("<td>{c}</td>"),
                        None => "<td>not gated</td>".to_string(),
                    };
                }
                out += "</tr>\n";
            }
            out += "</tbody></table></div>\n<h2>How the cells were gated</h2>\n";
            let gated: Vec<usize> = (0..n).filter(|&s| !self.strategy_steps(s).is_empty()).collect();
            for (k, &si) in gated.iter().take(DRAWN).enumerate() {
                let fig = self.strategy_figure(si, 4, 200.0)?;
                let svg = to_svg(&fig);
                // the XML declaration belongs to a file of its own; clip names are per document
                let svg = svg[svg.find("<svg").unwrap_or(0)..].replace("id=\"c", &format!("id=\"f{k}c")).replace("url(#c", &format!("url(#f{k}c"));
                out += &format!("<details{}><summary>{}</summary><figure>{svg}</figure></details>\n", if k == 0 { " open" } else { "" }, esc(&self.session.sample(si).name));
            }
            if gated.len() > DRAWN {
                out += &format!("<p>The first {DRAWN} of {} gated files are drawn; the table has all of them.</p>\n", gated.len());
            }
        }
        out += &format!("<h2>Methods</h2>\n<pre>{}</pre>\n<h2>Every step</h2>\n<details><summary>The whole log</summary><pre>{}</pre></details>\n</body></html>\n", esc(methods), esc(log));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sf_core::json::Json;

    #[test]
    fn the_log_saved_as_a_page_holds_the_counts_the_gates_and_the_steps() {
        let mut app = App::new();
        for (k, name) in ["a<b>.fcs", "c.fcs"].iter().enumerate() {
            let ev = (0..400).flat_map(|i| [(i * 100) as f32, (i * 50 + k * 10) as f32]).collect();
            app.session.add_sample(crate::session::LoadedSample::synthetic(name, &["FSC-A", "SSC-A"], vec![262_144.0; 2], ev));
        }
        let j = |s: &str| Json::parse(s).unwrap();
        for (s, parent, name, hi) in [(0, "[]", "Cells", 20_000), (0, r#"["Cells"]"#, "Small", 10_000), (1, "[]", "Cells", 20_000)] {
            let g = app.run_tool("create_gate", &j(&format!(r#"{{"sample":{s},"parent":{parent},"name":"{name}","type":"interval","x_channel":"FSC-A","x_min":-1,"x_max":{hi}}}"#)));
            assert!(!g.is_error, "{}", g.text);
        }
        let path = std::env::temp_dir().join(format!("sf-page-{}.html", crate::assist::bridge::new_token()));
        let r = app.run_tool("save_analysis_log", &Json::obj().with("path", Json::Str(path.display().to_string())));
        assert!(!r.is_error, "{}", r.text);
        let t = std::fs::read_to_string(&path).unwrap();
        let small = app.session.tree(0).find(&["Cells", "Small"]).unwrap();
        let (c, pct) = app.pct_of_parent(0, small);
        assert!(t.contains(&format!("<td>{c}<small>{pct:.2}</small></td>")), "{c} {pct}");
        assert!(t.contains("a&lt;b&gt;.fcs") && !t.contains("a<b>") && t.contains("<td>not gated</td>"));
        assert_eq!(t.matches("<svg").count(), 2);
        assert!(!t.contains("<script") && !t.contains("src=\"http") && !t.contains("<?xml") && t.contains("MIFlowCyt"));
        // each figure's clip shapes are its own
        let ids: Vec<&str> = t.split("clipPath id=\"").skip(1).map(|s| s.split('"').next().unwrap()).collect();
        let mut one = ids.clone();
        one.sort_unstable();
        one.dedup();
        assert_eq!(one.len(), ids.len());
        let _ = std::fs::remove_file(&path);
    }
}
