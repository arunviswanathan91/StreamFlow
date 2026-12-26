//! Statistical comparison on a pooled map: the cross entropy test (Roca et al., Cell Reports Methods 2023; see
//! `sf_core::crossentropy`) between groups, samples, clusters or populations gated on the map, and the "changed
//! regions" colouring between two groups. Pure functions over the pooled events; the heavy step
//! ([`point_cross_entropy`]) takes plain data so it can run on a worker thread.

use crate::embed::{ClusterResult, EmbedInput, Embedding, Method, MAP_POPULATION};
use crate::session::Session;
use sf_core::crossentropy::{self as ce, CeComparison, GroupShare, Permanova};
use sf_gating::GateTree;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Partition {
    Group,
    Sample,
    Cluster,
    /// Populations gated directly on the map (the children of "Map events").
    MapGate,
}

impl Partition {
    pub const ALL: [Partition; 4] = [Partition::Group, Partition::Sample, Partition::Cluster, Partition::MapGate];
    pub fn label(self) -> &'static str {
        match self {
            Partition::Group => "Sample groups",
            Partition::Sample => "Samples",
            Partition::Cluster => "Clusters",
            Partition::MapGate => "Populations gated on the map",
        }
    }
}

/// Which partition every pooled event belongs to (`None` = none of them).
#[derive(Debug, Clone, PartialEq)]
pub struct Labels {
    pub names: Vec<String>,
    pub label: Vec<Option<usize>>,
    /// Things the reader must know about how the events were assigned.
    pub notes: Vec<String>,
}

fn sample_title(session: &Session, s: usize) -> String {
    session.sample(s).name.trim_end_matches(".fcs").to_string()
}

/// Assign every pooled event to a partition. Partitions that hold no pooled event are left out; fewer than two
/// remaining is an error that says what to do.
/// `groups`: the sample groups to compare (by group), as the user or agent named them; `None` takes every group that
/// shares no pooled sample with a group before it (a sample counted in two groups makes the tests invalid, ALTRA-30).
pub fn labels(session: &mut Session, input: &EmbedInput, by: Partition, clusters: Option<(&ClusterResult, &[String])>, groups: Option<&[String]>) -> Result<Labels, String> {
    let n = input.n();
    let mut notes = Vec::new();
    let (mut names, mut label): (Vec<String>, Vec<Option<usize>>) = match by {
        Partition::Sample => {
            let order = &input.request.samples;
            (order.iter().map(|&s| sample_title(session, s)).collect(), input.rows.iter().map(|r| order.iter().position(|s| *s == r.0)).collect())
        }
        Partition::Group => {
            let all: Vec<(String, Vec<usize>)> = session.groups.iter().map(|g| (g.name.clone(), session.member_indices(&g.name))).collect();
            let pooled = &input.request.samples;
            let shared = |a: &[usize], b: &[usize]| a.iter().copied().find(|s| pooled.contains(s) && b.contains(s));
            let groups: Vec<(String, Vec<usize>)> = match groups {
                Some(want) => {
                    let mut v: Vec<(String, Vec<usize>)> = Vec::new();
                    for w in want {
                        let g = all.iter().find(|g| &g.0 == w).ok_or_else(|| format!("no sample group '{w}'; groups: {}", all.iter().map(|g| g.0.clone()).collect::<Vec<_>>().join(", ")))?;
                        if let Some((o, s)) = v.iter().find_map(|o| shared(&o.1, &g.1).map(|s| (o.0.clone(), s))) {
                            return Err(format!("sample {} is in both '{o}' and '{w}': a sample counted in two groups makes the test invalid; name groups that share no pooled sample", sample_title(session, s)));
                        }
                        if !v.iter().any(|x| x.0 == g.0) {
                            v.push(g.clone());
                        }
                    }
                    v
                }
                None => {
                    let mut v: Vec<(String, Vec<usize>)> = Vec::new();
                    let mut left = Vec::new();
                    for g in all {
                        match v.iter().find(|o| shared(&o.1, &g.1).is_some()) {
                            Some(o) => left.push(format!("{} (shares samples with {})", g.0, o.0)),
                            None => v.push(g),
                        }
                    }
                    if !left.is_empty() {
                        notes.push(format!("Groups compared: {}. Left out, because a sample counted in two groups makes the test invalid: {}. Name the groups to compare (groups) to choose others.", v.iter().map(|g| g.0.clone()).collect::<Vec<_>>().join(", "), left.join(", ")));
                    }
                    v
                }
            };
            let group_of = |s: usize| groups.iter().position(|g| g.1.contains(&s));
            let loose = input.request.samples.iter().filter(|s| group_of(**s).is_none()).count();
            if loose > 0 {
                notes.push(format!("{loose} pooled sample(s) belong to no group and are left out."));
            }
            (groups.iter().map(|g| g.0.clone()).collect(), input.rows.iter().map(|r| group_of(r.0)).collect())
        }
        Partition::Cluster => {
            let (res, cluster_names) = clusters.ok_or("cluster the pooled events first")?;
            if res.labels.len() != n {
                return Err("the clusters belong to an earlier map; cluster again".into());
            }
            let names = (0..res.n_clusters).map(|c| cluster_names.get(c).cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Cluster {}", c + 1))).collect();
            (names, res.labels.to_vec())
        }
        Partition::MapGate => {
            let mut pooled = input.request.restrict.clone();
            pooled.push(MAP_POPULATION.to_string());
            let refs: Vec<&str> = pooled.iter().map(String::as_str).collect();
            let mut names: Vec<String> = Vec::new();
            let mut label = vec![None; n];
            let mut overlap = 0usize;
            for &s in &input.request.samples {
                let Some(map_node) = (if pooled.is_empty() { Some(GateTree::ROOT) } else { session.tree(s).find(&refs) }) else { continue };
                let kids: Vec<(usize, String)> = session.tree(s).children(map_node).map_err(|e| e.to_string())?.iter().map(|&k| (k, session.tree(s).name(k).unwrap_or("").to_string())).collect();
                if kids.is_empty() {
                    continue;
                }
                let ev = session.evaluation(s)?;
                for (k, name) in kids {
                    let Some(mask) = ev.masks.get(k).and_then(|m| m.as_ref()) else { continue };
                    let p = names.iter().position(|x| *x == name).unwrap_or_else(|| {
                        names.push(name.clone());
                        names.len() - 1
                    });
                    for (i, r) in input.rows.iter().enumerate() {
                        if r.0 == s && mask.get(r.1 as usize) {
                            match label[i] {
                                None => label[i] = Some(p),
                                Some(q) if q != p => overlap += 1,
                                _ => {}
                            }
                        }
                    }
                }
            }
            if overlap > 0 {
                notes.push(format!("{overlap} event(s) lie in more than one map population and are counted in the first."));
            }
            if names.is_empty() {
                return Err(format!("no population is gated on the map yet: open the map and draw gates under '{MAP_POPULATION}'"));
            }
            (names, label)
        }
    };
    // drop partitions without events, renumbering the rest
    let mut used = vec![0usize; names.len()];
    label.iter().flatten().for_each(|&l| used[l] += 1);
    let empty: Vec<String> = names.iter().zip(&used).filter(|(_, u)| **u == 0).map(|(n, _)| n.clone()).collect();
    if !empty.is_empty() {
        notes.push(format!("No pooled events, left out: {}.", empty.join(", ")));
        let remap: Vec<Option<usize>> = used.iter().scan(0usize, |next, &u| Some(if u > 0 { *next += 1; Some(*next - 1) } else { None })).collect();
        label.iter_mut().for_each(|l| *l = l.and_then(|v| remap[v]));
        names = names.into_iter().zip(&used).filter(|(_, u)| **u > 0).map(|(n, _)| n).collect();
    }
    if names.len() < 2 {
        return Err(match by {
            Partition::Group => "this needs at least two sample groups that contain pooled samples (Workstation ▸ Populations ▸ Groups)".to_string(),
            Partition::Sample => "this needs at least two pooled samples".to_string(),
            Partition::Cluster => "this needs at least two clusters".to_string(),
            Partition::MapGate => "this needs at least two populations gated on the map".to_string(),
        });
    }
    Ok(Labels { names, label, notes })
}

/// Point cross entropies of a pooled map and how they were obtained.
#[derive(Debug, Clone, PartialEq)]
pub struct PointCe {
    pub ce: Vec<f64>,
    /// In words, for the methods text.
    pub method: String,
}

/// The cross entropy of every pooled event (CPU-heavy: it rebuilds the neighbour graph the map was fitted to).
/// The affinities are recomputed with the SAME settings the map was made with, so the values describe that map.
pub fn point_cross_entropy(emb: &Embedding) -> Result<PointCe, String> {
    let (input, n, d) = (&emb.input, emb.input.n(), emb.input.d());
    if emb.xy.len() != n * 2 {
        return Err("the map does not match its events; run the map again".into());
    }
    match &input.request.method {
        Method::Tsne { perplexity, .. } => {
            let p = sf_core::tsne::affinities(&input.feats, n, d, *perplexity)?;
            let (z, exact) = ce::tsne_normaliser(&emb.xy, n, input.request.seed)?;
            let method = format!(
                "t-SNE point cross entropy (Roca et al. 2023, eq. 11), perplexity {perplexity}, {} nearest neighbours; map normaliser {}",
                (3.0 * perplexity).floor() as usize,
                if exact { "summed over all pairs".to_string() } else { "estimated from 20 million random pairs".to_string() }
            );
            Ok(PointCe { ce: ce::tsne_point_cross_entropy(&p, &emb.xy, z)?, method })
        }
        Method::Umap { n_neighbors, min_dist } | Method::Densmap { n_neighbors, min_dist } => {
            let g = sf_core::umap::fuzzy_graph(&input.feats, n, d, *n_neighbors)?;
            let (a, b) = sf_core::umap::find_ab(*min_dist, 1.0)?;
            let dens = if matches!(input.request.method, Method::Densmap { .. }) { " (of the densMAP map's UMAP graph; the density term is not part of it)" } else { "" };
            let method = format!("UMAP fuzzy point cross entropy (Roca et al. 2023){dens}, {n_neighbors} neighbours, min_dist {min_dist}");
            Ok(PointCe { ce: ce::umap_point_cross_entropy(&g, &emb.xy, 2, a, b)?, method })
        }
        Method::Pacmap { .. } | Method::Trimap | Method::EmbedSom | Method::Phate => Err(format!(
            "point cross entropy is defined for the affinities of t-SNE and UMAP maps; this map is {}, which has none: make a UMAP or t-SNE map to compare groups by cross entropy (inside_clusters and changed_regions work on any map)",
            input.request.method.label()
        )),
    }
}

/// The comparison of one partition, plus the sample-level test when the partition is the sample groups.
#[derive(Debug, Clone)]
pub struct MapComparison {
    pub by: Partition,
    pub cells: CeComparison,
    /// Groups only: PERMANOVA on the between-sample KS distances, where the replicates are samples, not cells.
    pub samples: Option<SampleLevel>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SampleLevel {
    pub test: Permanova,
    pub n_samples: usize,
    pub n_groups: usize,
}

/// Why no sample-level test was possible, or the test.
fn sample_level(input: &EmbedInput, values: &[f64], group_of_event: &[Option<usize>], n_groups: usize, seed: u64) -> Result<SampleLevel, String> {
    // every pooled sample that is in a group, with its events' values
    let mut samples: Vec<(usize, usize, Vec<f64>)> = Vec::new(); // (sample, group, values)
    for (i, r) in input.rows.iter().enumerate() {
        let Some(g) = group_of_event[i] else { continue };
        match samples.iter_mut().find(|s| s.0 == r.0) {
            Some(s) => s.2.push(values[i]),
            None => samples.push((r.0, g, vec![values[i]])),
        }
    }
    let n = samples.len();
    if (0..n_groups).any(|g| samples.iter().filter(|s| s.1 == g).count() < 2) {
        return Err("every group needs at least two pooled samples for a test between groups of samples".into());
    }
    let mut dist = vec![0.0; n * n];
    for a in 0..n {
        for b in (a + 1)..n {
            let d = ce::ks_two_sample(&samples[a].2, &samples[b].2)?.d;
            dist[a * n + b] = d;
            dist[b * n + a] = d;
        }
    }
    let groups: Vec<usize> = samples.iter().map(|s| s.1).collect();
    Ok(SampleLevel { test: ce::permanova(&dist, n, &groups, 9999, seed)?, n_samples: n, n_groups })
}

/// Compare the partitions' point cross entropies.
pub fn compare(input: &EmbedInput, values: &PointCe, labels: &Labels, by: Partition) -> Result<MapComparison, String> {
    if values.ce.len() != input.n() {
        return Err("the cross entropies belong to an earlier map; run the test again".into());
    }
    let cells = ce::compare_partitions(&values.ce, &labels.label, &labels.names)?;
    let mut notes = labels.notes.clone();
    let samples = if by == Partition::Group {
        match sample_level(input, &values.ce, &labels.label, labels.names.len(), input.request.seed) {
            Ok(s) => Some(s),
            Err(e) => {
                notes.push(format!("No test between groups of samples: {e}."));
                None
            }
        }
    } else {
        None
    };
    Ok(MapComparison { by, cells, samples, notes })
}

fn fmt_p(p: f64) -> String {
    if p < 1e-4 { format!("{p:.2e}") } else { format!("{p:.4}") }
}

/// A cluster needs at least this many pooled events (in grouped samples) before it is mapped on its own.
pub const MIN_CLUSTER_EVENTS: usize = 200;

/// The test between sample groups inside one cluster, on a map made of that cluster's events alone.
#[derive(Debug, Clone)]
pub struct ClusterTest {
    pub cluster: usize,
    pub name: String,
    /// Pooled events of the cluster that belong to a group.
    pub n: usize,
    pub result: Result<MapComparison, String>,
}

impl ClusterTest {
    /// The largest D between two groups, with its Holm-adjusted cell-level p.
    pub fn largest_d(&self) -> Option<(f64, f64)> {
        let c = self.result.as_ref().ok()?;
        c.cells.pairs.iter().map(|p| (p.d, p.p_holm)).max_by(|a, b| a.0.total_cmp(&b.0))
    }
    /// The sample-level (PERMANOVA) p, when there was one.
    pub fn sample_p(&self) -> Option<f64> {
        self.result.as_ref().ok()?.samples.as_ref().map(|s| s.test.p)
    }
}

/// Test the sample groups inside every cluster the way Roca et al. (2023, Fig. 4C-D) test them inside each cell
/// type: the cluster's pooled events are mapped AGAIN on their own (same method, settings and seed), each event's
/// cross entropy is taken on that map, and the groups are compared there (cells: KS; samples: PERMANOVA). Runs one
/// map per cluster, so it belongs on a worker thread. `groups` assigns the pooled events of `input` to groups.
pub fn test_inside_clusters(input: &EmbedInput, cluster_of: &[Option<usize>], names: &[String], groups: &Labels) -> Result<Vec<ClusterTest>, String> {
    let (n, d) = (input.n(), input.d());
    if cluster_of.len() != n || groups.label.len() != n {
        return Err("the clusters belong to an earlier map; cluster again".into());
    }
    let k = names.len();
    let mut out = Vec::with_capacity(k);
    for c in 0..k {
        let idx: Vec<usize> = (0..n).filter(|&i| cluster_of[i] == Some(c) && groups.label[i].is_some()).collect();
        let name = names[c].clone();
        if idx.len() < MIN_CLUSTER_EVENTS {
            out.push(ClusterTest { cluster: c, name, n: idx.len(), result: Err(format!("fewer than {MIN_CLUSTER_EVENTS} pooled events in grouped samples")) });
            continue;
        }
        let sub = EmbedInput {
            rows: idx.iter().map(|&i| input.rows[i]).collect::<Vec<_>>().into(),
            feats: idx.iter().flat_map(|&i| input.feats[i * d..(i + 1) * d].iter().copied()).collect::<Vec<_>>().into(),
            request: input.request.clone(),
            notes: Vec::new(),
        };
        let sub_labels = Labels { names: groups.names.clone(), label: idx.iter().map(|&i| groups.label[i]).collect(), notes: Vec::new() };
        let result = (|| {
            let present = {
                let mut seen = vec![false; sub_labels.names.len()];
                sub_labels.label.iter().flatten().for_each(|&g| seen[g] = true);
                seen.iter().filter(|s| **s).count()
            };
            if present < 2 {
                return Err("only one group has events in this cluster".to_string());
            }
            let xy = crate::embed::run_embedding(&sub)?;
            let emb = Embedding { input: sub.clone(), xy: xy.into(), quality: None };
            let values = point_cross_entropy(&emb)?;
            compare(&sub, &values, &sub_labels, Partition::Group)
        })();
        out.push(ClusterTest { cluster: c, name, n: idx.len(), result });
    }
    Ok(out)
}

/// The per-cluster tests as tab-separated text.
pub fn cluster_tests_text(tests: &[ClusterTest]) -> String {
    let tested = tests.iter().filter(|t| t.sample_p().is_some()).count();
    let mut t = "Cross entropy test between sample groups inside each cluster (each cluster mapped again on its own)\ncluster\tevents\tlargest D\tp cells (Holm)\tp samples (PERMANOVA)\tp samples x clusters\tnote\n".to_string();
    for c in tests {
        let (d, pc) = c.largest_d().map_or((String::new(), String::new()), |(d, p)| (format!("{d:.4}"), fmt_p(p)));
        let ps = c.sample_p();
        let note = match &c.result {
            Err(e) => e.clone(),
            Ok(r) => r.notes.join(" "),
        };
        t += &format!("{}\t{}\t{d}\t{pc}\t{}\t{}\t{note}\n", c.name, c.n, ps.map_or(String::new(), fmt_p), ps.map_or(String::new(), |p| fmt_p((p * tested as f64).min(1.0))));
    }
    t += "\nD: 0 = same distribution, 1 = no overlap. The cell-level p treats cells as replicates; the sample-level p counts each sample once.\n";
    t
}

/// The comparison as tab-separated text (what "Copy" puts on the clipboard), with the method and the cautions.
pub fn comparison_text(c: &MapComparison, method: &str) -> String {
    let mut t = format!("Cross entropy test between {}\n{method}\n\n", c.by.label().to_lowercase());
    t += "partition\tevents\tmedian cross entropy\n";
    for ((name, n), m) in c.cells.names.iter().zip(&c.cells.n).zip(&c.cells.median) {
        t += &format!("{name}\t{n}\t{m:.5}\n");
    }
    t += "\nA\tB\tKS D\tp\tp (Holm)\n";
    for p in &c.cells.pairs {
        t += &format!("{}\t{}\t{:.4}\t{}\t{}\n", c.cells.names[p.a], c.cells.names[p.b], p.d, fmt_p(p.p), fmt_p(p.p_holm));
    }
    t += "\nKolmogorov-Smirnov test on the cells' cross entropies; p-values Holm-adjusted over the pairs. The cells are the replicates of this test, so with thousands of cells almost any difference gives a small p: read D (0 = same distribution, 1 = no overlap).\n";
    if let Some(s) = &c.samples {
        t += &format!("\nBetween groups of samples (PERMANOVA on the between-sample D, {} samples in {} groups, {} permutations): pseudo-F {:.3}, R2 {:.3}, p {}\n", s.n_samples, s.n_groups, s.test.permutations, s.test.pseudo_f, s.test.r2, fmt_p(s.test.p));
    }
    for n in &c.notes {
        t += &format!("{n}\n");
    }
    t
}

/// "Changed regions" between two sample groups: every pooled event of either group gets the share of its
/// `k` nearest neighbours in MARKER space that come from group `b` (see `sf_core::crossentropy::neighbour_group_share`).
pub fn changed_regions(labels: &Labels, input: &EmbedInput, a: usize, b: usize, k: usize) -> Result<GroupShare, String> {
    let (n, d) = (input.n(), input.d());
    let k = k.min(n.saturating_sub(1));
    if k == 0 {
        return Err("too few pooled events".into());
    }
    let nb = sf_core::graphcluster::knn(&input.feats, n, d, k)?;
    ce::neighbour_group_share(&nb, n, k, &labels.label, a, b)
}

/// Colour of a changed-regions share: grey near the even-mix expectation, blue towards group A, red towards B.
/// The five bands are the share's distance from `expected`, scaled so that 0 and 1 are the ends.
pub fn share_colour(share: f64, expected: f64) -> [u8; 3] {
    // position in -1..1: -1 = all A, 0 = as expected, 1 = all B
    let t = if share >= expected { (share - expected) / (1.0 - expected).max(1e-9) } else { (share - expected) / expected.max(1e-9) };
    match t {
        t if t >= 0.9 => [0xB2, 0x18, 0x2B],
        t if t >= 0.7 => [0xEF, 0x8A, 0x62],
        t if t <= -0.9 => [0x21, 0x66, 0xAC],
        t if t <= -0.7 => [0x67, 0xA9, 0xCF],
        _ => [0xC8, 0xC8, 0xC8],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::{EmbedRequest, FeatureTransform};
    use sf_core::rng::Rng;

    fn gauss(rng: &mut Rng) -> f64 {
        let (u1, u2) = (rng.next_f64().max(1e-300), rng.next_f64());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// Four "samples" of 200 events in 5 markers: a flat sheet and a ball. Samples 0,1 are half and half;
    /// samples 2,3 are 90 % sheet.
    fn pooled(method: Method) -> EmbedInput {
        let mut rng = Rng::new(9);
        let (mut rows, mut feats) = (Vec::new(), Vec::new());
        for s in 0..4usize {
            let sheet = if s < 2 { 100 } else { 180 };
            for r in 0..200u32 {
                rows.push((s, r));
                if (r as usize) < sheet {
                    feats.extend([gauss(&mut rng), gauss(&mut rng), 0.0, 0.0, 0.0]);
                } else {
                    feats.extend([14.0 + gauss(&mut rng), gauss(&mut rng), gauss(&mut rng), gauss(&mut rng), gauss(&mut rng)]);
                }
            }
        }
        let request = EmbedRequest { samples: vec![0, 1, 2, 3], restrict: vec![], per_sample: 200, features: (0..5).map(|j| format!("M{j}")).collect(), transform: FeatureTransform::None, method, seed: 4, clean: Default::default() };
        EmbedInput { rows: rows.into(), feats: feats.into(), request, notes: vec![] }
    }

    fn by_pairs_of_samples(input: &EmbedInput) -> Labels {
        Labels { names: vec!["Control".into(), "Treated".into()], label: input.rows.iter().map(|r| Some(r.0 / 2)).collect(), notes: vec![] }
    }

    #[test]
    fn tsne_and_umap_maps_both_give_a_comparison_and_replicate_samples_look_alike() {
        for method in [Method::Tsne { perplexity: 20.0, opt_sne: false }, Method::Umap { n_neighbors: 15, min_dist: 0.1 }] {
            let input = pooled(method.clone());
            let xy = crate::embed::run_embedding(&input).unwrap();
            let emb = Embedding { input: input.clone(), xy: xy.into(), quality: None };
            let values = point_cross_entropy(&emb).unwrap();
            assert_eq!(values.ce.len(), 800);
            assert!(values.ce.iter().all(|v| v.is_finite()), "{method:?}");
            // by sample: the two control samples are closer to each other than to a treated one
            let by_sample = Labels { names: (0..4).map(|s| format!("S{s}")).collect(), label: input.rows.iter().map(|r| Some(r.0)).collect(), notes: vec![] };
            let c = compare(&input, &values, &by_sample, Partition::Sample).unwrap();
            let d = |a: usize, b: usize| c.cells.distance[a * 4 + b];
            assert!(d(0, 1) < d(0, 2) && d(0, 1) < d(1, 3) && d(2, 3) < d(1, 2), "{method:?}: {:?}", c.cells.distance);
            assert!(c.samples.is_none(), "the sample-level test belongs to the group comparison");
            assert_eq!(c.cells.pairs.len(), 6);
            // by group: a cell-level D and a sample-level test with samples as replicates
            let g = compare(&input, &values, &by_pairs_of_samples(&input), Partition::Group).unwrap();
            let s = g.samples.clone().expect("two groups of two samples can be tested");
            assert_eq!((s.n_samples, s.n_groups), (4, 2));
            // 4 samples in 2+2 have only 3 distinct splits: the smallest possible p is about 1/3, and the
            // test must say so rather than borrow significance from the number of cells
            assert!(s.test.p > 0.2, "{:?}", s.test);
            assert!(g.cells.pairs[0].p < 0.05, "the cell-level test does see the composition change: {:?}", g.cells.pairs[0]);
            let text = comparison_text(&g, &values.method);
            assert!(text.contains("Control\tTreated") && text.contains("PERMANOVA") && text.contains("read D"), "{text}");
        }
    }

    #[test]
    fn stale_values_missing_groups_and_single_samples_are_reported_not_guessed() {
        let input = pooled(Method::Tsne { perplexity: 20.0, opt_sne: false });
        let values = PointCe { ce: vec![1.0; 10], method: String::new() };
        assert!(compare(&input, &values, &by_pairs_of_samples(&input), Partition::Group).unwrap_err().contains("earlier map"));
        // one sample per group: the cell-level comparison still runs, the sample-level one explains itself
        let values = PointCe { ce: (0..800).map(|i| (i % 37) as f64).collect(), method: String::new() };
        let one_each = Labels { names: vec!["A".into(), "B".into()], label: input.rows.iter().map(|r| (r.0 < 2).then_some(r.0)).collect(), notes: vec![] };
        let c = compare(&input, &values, &one_each, Partition::Group).unwrap();
        assert!(c.samples.is_none() && c.notes.iter().any(|n| n.contains("at least two pooled samples")), "{:?}", c.notes);
    }

    #[test]
    fn changed_regions_follow_the_group_that_owns_a_region_and_colours_are_centred_on_the_expectation() {
        let input = pooled(Method::Tsne { perplexity: 20.0, opt_sne: false });
        let labels = by_pairs_of_samples(&input);
        let r = changed_regions(&labels, &input, 0, 1, 30).unwrap();
        assert!((r.expected - 0.5).abs() < 1e-12);
        // ball events (rows >= sheet) come mostly from Control (100 + 100 of 240)
        let mean = |pick: &dyn Fn(usize) -> bool| {
            let v: Vec<f64> = (0..800).filter(|&i| pick(i)).filter_map(|i| r.share[i]).collect();
            v.iter().sum::<f64>() / v.len() as f64
        };
        let ball = mean(&|i| (i % 200) >= if i < 400 { 100 } else { 180 });
        let sheet = mean(&|i| (i % 200) < if i < 400 { 100 } else { 180 });
        assert!(ball < 0.3 && sheet > 0.55, "ball {ball} sheet {sheet}");
        assert_eq!(share_colour(0.5, 0.5), [0xC8, 0xC8, 0xC8]);
        assert_eq!(share_colour(1.0, 0.5), [0xB2, 0x18, 0x2B]);
        assert_eq!(share_colour(0.0, 0.5), [0x21, 0x66, 0xAC]);
        // with unequal groups the neutral point moves: 0.8 is "as expected" when B is 80 % of the cells
        assert_eq!(share_colour(0.8, 0.8), [0xC8, 0xC8, 0xC8]);
        assert_eq!(share_colour(0.5, 0.8), [0xC8, 0xC8, 0xC8]);
        assert_eq!(share_colour(0.05, 0.8), [0x21, 0x66, 0xAC]);
    }
}
