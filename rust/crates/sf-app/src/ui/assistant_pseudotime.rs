//! `run_pseudotime` for AI agents (plan G4): diffusion pseudotime (Haghverdi et al. 2016; `sf_core::dpt`) of one
//! population of one sample, on the markers given, from a root (a population, or the low or high end of a marker).
//! The pseudotime is computed on a seeded subsample and carried to every event of the population by its nearest
//! subsampled cells; the answer gives each marker's course over pseudotime stages and its rank correlation with
//! pseudotime, and on request the stages become populations under the population (one undo step).

use super::assistant_tools::path_arg;
use super::App;
use crate::assist::ToolOutput;
use sf_core::json::Json;

type R<T> = Result<T, String>;

fn ranks(v: &[f64]) -> Vec<f64> {
    let mut o: Vec<usize> = (0..v.len()).collect();
    o.sort_by(|&i, &j| v[i].total_cmp(&v[j]));
    let mut r = vec![0.0; v.len()];
    let mut i = 0;
    while i < o.len() {
        let mut j = i;
        while j + 1 < o.len() && v[o[j + 1]] == v[o[i]] {
            j += 1;
        }
        for &k in &o[i..=j] {
            r[k] = 0.5 * (i + j) as f64;
        }
        i = j + 1;
    }
    r
}

/// Spearman's rank correlation (ties averaged).
fn spearman(a: &[f64], b: &[f64]) -> f64 {
    let (ra, rb) = (ranks(a), ranks(b));
    let n = ra.len() as f64;
    let (ma, mb) = (ra.iter().sum::<f64>() / n, rb.iter().sum::<f64>() / n);
    let cov: f64 = ra.iter().zip(&rb).map(|(x, y)| (x - ma) * (y - mb)).sum();
    let va: f64 = ra.iter().map(|x| (x - ma).powi(2)).sum();
    let vb: f64 = rb.iter().map(|x| (x - mb).powi(2)).sum();
    if va > 0.0 && vb > 0.0 { cov / (va * vb).sqrt() } else { 0.0 }
}

impl App {
    pub(super) fn run_pseudotime_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        let r = match name {
            "run_pseudotime" => self.pt_run(input),
            _ => return None,
        };
        Some(r.map(ToolOutput::ok).unwrap_or_else(ToolOutput::err))
    }

    fn pt_run(&mut self, input: &Json) -> R<String> {
        self.need_samples()?;
        let n_s = self.session.samples().len();
        let si = input.get("sample").and_then(Json::as_f64).map_or(Ok(0), |v| if v >= 0.0 && v.fract() == 0.0 && (v as usize) < n_s { Ok(v as usize) } else { Err(format!("sample: 0 to {}", n_s - 1)) })?;
        let path = path_arg(input, "population")?;
        let node = self.node_at(si, &path)?;
        let markers_in: Vec<String> = input.get("markers").and_then(Json::as_arr).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        if markers_in.len() < 2 {
            return Err("'markers': give at least two markers (the ones that change along the trajectory)".into());
        }
        let chans: Vec<String> = markers_in.iter().map(|m| self.find_channel(si, m)).collect::<R<_>>()?;
        let cells = input.get("cells").and_then(Json::as_f64).filter(|c| (200.0..=5000.0).contains(c)).map_or(2000, |c| c as usize);
        let k = input.get("k").and_then(Json::as_f64).filter(|c| (5.0..=50.0).contains(c)).map_or(15, |c| c as usize);
        let stages = input.get("stages").and_then(Json::as_f64).filter(|c| (2.0..=10.0).contains(c)).map_or(5, |c| c as usize);
        let rows = self.session.population_rows(si, node)?;
        if rows.len() < 2 * k + 10 {
            return Err(format!("the population has {} events: too few for a trajectory", rows.len()));
        }
        // values: scatter as recorded, fluorescence arcsinh(x / 150)
        let d = chans.len();
        let (nc, cidx) = {
            let s = self.session.sample(si);
            (s.channels.len(), chans.iter().map(|c| s.channel_index(c).unwrap()).collect::<Vec<usize>>())
        };
        let all: Vec<f64> = {
            let s = self.session.sample(si);
            let scatter: Vec<bool> = chans.iter().map(|c| ["FSC", "SSC"].iter().any(|p| c.to_ascii_uppercase().starts_with(p))).collect();
            rows.iter()
                .flat_map(|&r| (0..d).map(move |j| (r, j)))
                .map(|(r, j)| {
                    let x = s.events[r * nc + cidx[j]] as f64;
                    if scatter[j] { x } else { (x / 150.0).asinh() }
                })
                .collect()
        };
        // scatter on its own scale would swamp arcsinh units: every column scaled by its robust spread
        let scale: Vec<f64> = (0..d)
            .map(|j| {
                let col: Vec<f64> = (0..rows.len()).map(|i| all[i * d + j]).collect();
                let s = sf_core::stats::percentile(&col, 84.13) - sf_core::stats::percentile(&col, 15.87);
                if s > 0.0 { 0.5 * s } else { 1.0 }
            })
            .collect();
        let x: Vec<f64> = all.iter().enumerate().map(|(i, v)| v / scale[i % d]).collect();
        // seeded subsample
        let mut order: Vec<usize> = (0..rows.len()).collect();
        let mut rng = sf_core::rng::Rng::new(1);
        for i in (1..order.len()).rev() {
            let j = (rng.next_f64() * (i + 1) as f64) as usize;
            order.swap(i, j.min(i));
        }
        order.truncate(cells.min(rows.len()));
        let m = order.len();
        let sub: Vec<f64> = order.iter().flat_map(|&i| x[i * d..(i + 1) * d].to_vec()).collect();
        // the root
        let root_path = path_arg(input, "root_population")?;
        let root_marker = input.get("root_marker").and_then(Json::as_str).map(str::to_string);
        let root = if !root_path.is_empty() {
            let rn = self.node_at(si, &root_path)?;
            let rr: std::collections::HashSet<usize> = self.session.population_rows(si, rn)?.into_iter().collect();
            let inside: Vec<usize> = (0..m).filter(|&p| rr.contains(&rows[order[p]])).collect();
            if inside.is_empty() {
                return Err(format!("none of the subsampled cells is in the root population {}: give a population inside this one, or root_marker", root_path.join(" > ")));
            }
            // the medoid of the root cells: nearest their per-marker median
            let med: Vec<f64> = (0..d).map(|j| sf_core::stats::median(&inside.iter().map(|&p| sub[p * d + j]).collect::<Vec<_>>())).collect();
            *inside.iter().min_by(|&&a, &&b| (0..d).map(|j| (sub[a * d + j] - med[j]).powi(2)).sum::<f64>().total_cmp(&(0..d).map(|j| (sub[b * d + j] - med[j]).powi(2)).sum::<f64>())).unwrap()
        } else if let Some(rm) = &root_marker {
            let ch = self.find_channel(si, rm)?;
            let j = chans.iter().position(|c| *c == ch).ok_or(format!("root_marker {rm} must be one of the markers"))?;
            let high = matches!(input.get("root_end").and_then(Json::as_str), Some("high"));
            let col: Vec<f64> = (0..m).map(|p| sub[p * d + j]).collect();
            let target = sf_core::stats::percentile(&col, if high { 99.0 } else { 1.0 });
            (0..m).min_by(|&a, &b| (col[a] - target).abs().total_cmp(&(col[b] - target).abs())).unwrap()
        } else {
            return Err("give the root: 'root_population' (where the trajectory starts) or 'root_marker' with 'root_end' low/high".into());
        };
        let dpt = sf_core::dpt::diffusion_pseudotime(&sub, m, d, k, 10, root)?;
        // every event of the population: mean pseudotime of its 5 nearest subsampled cells that have one
        let reached: Vec<usize> = (0..m).filter(|&p| dpt.pseudotime[p].is_finite()).collect();
        let pt_all: Vec<f64> = (0..rows.len())
            .map(|i| {
                let xi = &x[i * d..(i + 1) * d];
                let mut best: Vec<(f64, f64)> = Vec::with_capacity(6);
                for &p in &reached {
                    let dd: f64 = (0..d).map(|j| (xi[j] - sub[p * d + j]).powi(2)).sum();
                    if best.len() < 5 || dd < best[best.len() - 1].0 {
                        let at = best.partition_point(|e| e.0 < dd);
                        best.insert(at, (dd, dpt.pseudotime[p]));
                        best.truncate(5);
                    }
                }
                best.iter().map(|e| e.1).sum::<f64>() / best.len().max(1) as f64
            })
            .collect();
        let s = self.session.sample(si);
        // stages: equal shares of the population along pseudotime
        let mut ord: Vec<usize> = (0..rows.len()).collect();
        ord.sort_by(|&a, &b| pt_all[a].total_cmp(&pt_all[b]));
        let stage_of: Vec<usize> = {
            let mut v = vec![0; rows.len()];
            for (rank, &i) in ord.iter().enumerate() {
                v[i] = rank * stages / rows.len();
            }
            v
        };
        let names: Vec<String> = chans.iter().map(|c| {
            let i = s.channel_index(c).unwrap();
            let base = c.strip_prefix(crate::sample::COMP_PREFIX).unwrap_or(c);
            let bi = s.channel_index(base).unwrap_or(i);
            let l = s.labels.get(bi).map(|l| l.trim()).unwrap_or("");
            if l.is_empty() { c.clone() } else { l.to_string() }
        }).collect();
        let mut out = format!(
            "Diffusion pseudotime (Haghverdi et al. 2016) of {} in sample {si} ({}), {} events, on {} with fluorescence arcsinh(x/150) and each marker scaled by its robust SD: {m} cells drawn (seeded), {k} neighbours ({}), {} diffusion components (eigenvalues {}), root {}. Every event takes the mean pseudotime of its 5 nearest drawn cells.{}\n",
            if path.is_empty() { "All Events".to_string() } else { path.join(" > ") },
            s.name,
            rows.len(),
            names.join(", "),
            sf_core::nndescent::knn_method(m),
            dpt.eigenvalues.len(),
            dpt.eigenvalues.iter().take(4).map(|l| format!("{l:.4}")).collect::<Vec<_>>().join(", "),
            if !root_path.is_empty() { format!("the medoid of {}", root_path.join(" > ")) } else { format!("the cell at the {} end of {}", if matches!(input.get("root_end").and_then(Json::as_str), Some("high")) { "high (99th percentile)" } else { "low (1st percentile)" }, root_marker.clone().unwrap_or_default()) },
            if dpt.unreached > 0 { format!(" {} drawn cells are not connected to the root's part of the neighbour graph (another lineage or an island) and were left out.", dpt.unreached) } else { String::new() }
        );
        out.push_str(&format!("Median per stage (equal shares along pseudotime, stage 1 nearest the root), and Spearman rho of the marker with pseudotime:\n  {:<14}", "marker"));
        for st in 0..stages {
            out.push_str(&format!("{:>9}", format!("stage {}", st + 1)));
        }
        out.push_str("      rho\n");
        for j in 0..d {
            out.push_str(&format!("  {:<14}", names[j]));
            for st in 0..stages {
                let v: Vec<f64> = (0..rows.len()).filter(|&i| stage_of[i] == st).map(|i| s.events[rows[i] * nc + cidx[j]] as f64).collect();
                let med = sf_core::stats::median(&v);
                out.push_str(&format!("{:>9}", if med.abs() >= 1e5 { format!("{med:.2e}") } else { format!("{med:.0}") }));
            }
            let raw: Vec<f64> = (0..rows.len()).map(|i| s.events[rows[i] * nc + cidx[j]] as f64).collect();
            out.push_str(&format!("  {:>7.3}\n", spearman(&raw, &pt_all)));
        }
        let _ = s;
        if input.get("create_populations").and_then(Json::as_bool).unwrap_or(false) {
            let groups: Vec<(String, Vec<u32>)> = (0..stages).map(|st| (format!("Pseudotime {}", st + 1), (0..rows.len()).filter(|&i| stage_of[i] == st).map(|i| rows[i] as u32).collect())).collect();
            self.session.add_index_populations(si, node, groups)?;
            out.push_str(&format!("Populations 'Pseudotime 1' to 'Pseudotime {stages}' were made under {} (one undo step); population_stats and compare_groups work on them.\n", if path.is_empty() { "All Events".to_string() } else { path.join(" > ") }));
        }
        out.push_str("Pseudotime orders cells by similarity from the root; it is not clock time, and a branch point shows as markers that split within a stage. Check the trajectory on a map (run_dim_reduction, view_map coloured by marker).");
        Ok(out)
    }
}
