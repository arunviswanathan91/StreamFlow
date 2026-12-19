//! Batch normalisation and batch-effect checks, written clean-room from the published methods:
//!
//! * CytoNorm (Van Gassen et al., Cytometry A 97:268, 2020) and CytoNorm 2.0 (Quintelier et al., 2025):
//!   per channel (and optionally per cluster) quantiles of each batch are mapped onto goal quantiles with a
//!   monotone spline. CytoNorm and CytoNormPy are GPL; nothing here comes from their code.
//! * The spline is Fritsch & Carlson's monotone piecewise-cubic Hermite interpolant (SIAM J Numer Anal
//!   17:238, 1980), with linear extrapolation past the end knots.
//! * Evaluation: exact 1-D Earth mover's distance (Wasserstein-1), a binned EMD in bin units, the testCV
//!   of cluster percentages across files, and CytoBatchFlagR-style flags (Cytometry A, 2025; detects only).
//!
//! Every identity fallback is recorded with its reason: a group that was left unchanged is never reported
//! as normalised.

use crate::json::Json;
use crate::rng::Rng;
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------------------------------------
// Monotone cubic spline
// ---------------------------------------------------------------------------------------------------------

/// Fritsch–Carlson monotone piecewise-cubic Hermite interpolant with linear tails.
///
/// Knots are strictly increasing in `x`; `m` are the Hermite slopes after the monotonicity restriction.
/// When the knot `y` values are non-decreasing the whole function (tails included) is non-decreasing.
#[derive(Debug, Clone, PartialEq)]
pub struct MonoSpline {
    x: Vec<f64>,
    y: Vec<f64>,
    m: Vec<f64>,
}

impl MonoSpline {
    /// Fits through `(x[i], y[i])`. Points need not be sorted; points sharing an `x` are collapsed to one
    /// knot at the mean of their `y` (tied quantiles are common in discrete or saturated data and would
    /// otherwise give a zero-width interval).
    pub fn fit(x: &[f64], y: &[f64]) -> Result<MonoSpline, String> {
        if x.len() != y.len() {
            return Err(format!("the spline needs as many x as y values ({} x, {} y)", x.len(), y.len()));
        }
        if x.iter().chain(y).any(|v| !v.is_finite()) {
            return Err("the spline knots must be finite numbers".into());
        }
        let mut pts: Vec<(f64, f64)> = x.iter().copied().zip(y.iter().copied()).collect();
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut kx, mut ky) = (Vec::with_capacity(pts.len()), Vec::with_capacity(pts.len()));
        let mut i = 0;
        while i < pts.len() {
            let mut j = i;
            let mut sum = 0.0;
            while j < pts.len() && pts[j].0 == pts[i].0 {
                sum += pts[j].1;
                j += 1;
            }
            kx.push(pts[i].0);
            ky.push(sum / (j - i) as f64);
            i = j;
        }
        let n = kx.len();
        if n < 2 {
            return Err("the spline needs at least two distinct x values".into());
        }
        // Secants, then the initial slopes: one-sided at the ends, the average of the neighbouring secants inside.
        let d: Vec<f64> = (0..n - 1).map(|k| (ky[k + 1] - ky[k]) / (kx[k + 1] - kx[k])).collect();
        let mut m = vec![0.0; n];
        m[0] = d[0];
        m[n - 1] = d[n - 2];
        for k in 1..n - 1 {
            // Fritsch–Carlson step 3: at a local extremum or next to a flat interval the slope must be zero,
            // otherwise the curve overshoots. With non-decreasing data only the flat case can occur.
            m[k] = if d[k - 1] * d[k] <= 0.0 { 0.0 } else { (d[k - 1] + d[k]) / 2.0 };
        }
        for k in 0..n - 1 {
            if d[k] == 0.0 {
                m[k] = 0.0;
                m[k + 1] = 0.0;
                continue;
            }
            let (a, b) = (m[k] / d[k], m[k + 1] / d[k]);
            // alpha^2 + beta^2 <= 9 is the circle inside the Fritsch–Carlson monotonicity region. Scaling only
            // shrinks slopes, so an interval already fixed stays inside the circle when its right slope is
            // shrunk again by the next interval. hypot avoids overflow when a secant is tiny.
            let r = a.hypot(b);
            if r > 3.0 {
                let tau = 3.0 / r;
                m[k] = tau * a * d[k];
                m[k + 1] = tau * b * d[k];
            }
        }
        Ok(MonoSpline { x: kx, y: ky, m })
    }

    /// Rebuilds a spline from saved knots and slopes (as written by [`MonoSpline::knots_x`] etc.).
    pub fn from_parts(x: Vec<f64>, y: Vec<f64>, m: Vec<f64>) -> Result<MonoSpline, String> {
        if x.len() != y.len() || x.len() != m.len() {
            return Err("a saved spline must have as many x, y and slope values".into());
        }
        if x.len() < 2 {
            return Err("a saved spline must have at least two knots".into());
        }
        if x.iter().chain(&y).chain(&m).any(|v| !v.is_finite()) {
            return Err("a saved spline has a missing or non-finite number".into());
        }
        if x.windows(2).any(|w| w[1] <= w[0]) {
            return Err("a saved spline's knots must be strictly increasing".into());
        }
        Ok(MonoSpline { x, y, m })
    }

    pub fn knots_x(&self) -> &[f64] {
        &self.x
    }
    pub fn knots_y(&self) -> &[f64] {
        &self.y
    }
    pub fn slopes(&self) -> &[f64] {
        &self.m
    }

    /// Value at `v`. Outside the knots the function continues as a straight line with the end slope, so
    /// the map stays continuous and monotone; NaN gives NaN.
    pub fn eval(&self, v: f64) -> f64 {
        let n = self.x.len();
        if v.is_nan() {
            return f64::NAN;
        }
        if v <= self.x[0] {
            return tail(self.x[0], self.y[0], self.m[0], v);
        }
        if v >= self.x[n - 1] {
            return tail(self.x[n - 1], self.y[n - 1], self.m[n - 1], v);
        }
        let k = self.x.partition_point(|&xi| xi <= v) - 1;
        let h = self.x[k + 1] - self.x[k];
        let t = (v - self.x[k]) / h;
        let (t2, t3) = (t * t, t * t * t);
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        h00 * self.y[k] + h10 * h * self.m[k] + h01 * self.y[k + 1] + h11 * h * self.m[k + 1]
    }
}

/// Linear tail; a flat tail at an infinite input stays at the end value instead of 0 * inf = NaN.
fn tail(x0: f64, y0: f64, m: f64, v: f64) -> f64 {
    if m == 0.0 {
        y0
    } else {
        y0 + m * (v - x0)
    }
}

// ---------------------------------------------------------------------------------------------------------
// Quantiles
// ---------------------------------------------------------------------------------------------------------

/// Probabilities of the quantile grid: `k/(n+1)` for `k = 1..n` (CytoNorm's default, 99 points), or with
/// `include_ends` `n` evenly spaced points over `0..1` including both ends (the original 101-point grid).
pub fn quantile_probabilities(n: usize, include_ends: bool) -> Vec<f64> {
    if include_ends {
        if n == 1 {
            return vec![0.5];
        }
        (0..n).map(|k| k as f64 / (n - 1) as f64).collect()
    } else {
        (1..=n).map(|k| k as f64 / (n + 1) as f64).collect()
    }
}

/// Type-7 quantiles (the rule of `stats::percentile` and NumPy's default) of sorted data at probabilities
/// in `0..1`. Kept here on pre-sorted data so 99 quantiles cost one sort, not 99.
pub fn quantiles_sorted(s: &[f64], probs: &[f64]) -> Vec<f64> {
    let n = s.len();
    if n == 0 {
        return vec![f64::NAN; probs.len()];
    }
    probs
        .iter()
        .map(|&p| {
            let h = (n - 1) as f64 * p.clamp(0.0, 1.0);
            let lo = (h.floor() as usize).min(n - 1);
            let hi = (lo + 1).min(n - 1);
            s[lo] + (h - lo as f64) * (s[hi] - s[lo])
        })
        .collect()
}

fn sorted_finite(v: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut s: Vec<f64> = v.filter(|x| x.is_finite()).collect();
    s.sort_by(|a, b| a.total_cmp(b));
    s
}

// ---------------------------------------------------------------------------------------------------------
// Normalisation model
// ---------------------------------------------------------------------------------------------------------

/// Events of one file (or one pooled batch) used for training. Several entries may share a `batch_id`;
/// they are pooled into that batch.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchData {
    pub batch_id: String,
    /// One vector per channel, all the same length (events).
    pub values: Vec<Vec<f64>>,
    /// Per-event cluster (e.g. FlowSOM metacluster) labels from the caller, or `None` for one group.
    pub cluster_labels: Option<Vec<u32>>,
}

/// Goal quantiles for one cluster and channel.
#[derive(Debug, Clone, PartialEq)]
pub struct GoalQuantiles {
    pub cluster: u32,
    pub channel: usize,
    pub quantiles: Vec<f64>,
}

/// What every batch is mapped onto.
#[derive(Debug, Clone, PartialEq)]
pub enum Goal {
    /// Mean of the batches' quantiles (CytoNorm default). Batches skipped for too few cells are left out.
    Mean,
    /// The quantiles of one named batch.
    Batch(String),
    /// Fixed goal quantiles, e.g. [`NormModel::goals`] of an earlier model, so a later cohort is aligned to
    /// the same target. Must use the same probability grid.
    Fixed(Vec<GoalQuantiles>),
}

/// Which CytoNorm design the training data follows. It changes no arithmetic, only the notes, because the
/// two designs rest on different assumptions that the user must be told about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Design {
    /// CytoNorm 1: the same control aliquot is run in every batch; learn on the controls, apply to the batch.
    Controls,
    /// CytoNorm 2.0: no controls; all files of a batch are pooled (each downsampled) as the batch's sample.
    AllFiles,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormOptions {
    /// Number of quantiles per group (default 99).
    pub n_quantiles: usize,
    /// Use `n_quantiles` points over `0..1` including both ends (CytoNorm 1's 101-point grid) instead of `k/(n+1)`.
    pub include_ends: bool,
    /// A (batch, cluster) group needs MORE than this many events, else it is left unchanged (default 50).
    pub min_cells: usize,
    pub goal: Goal,
    /// Fixed points `(l, l)` added to every spline (e.g. 0 and 8 on an arcsinh scale) to pin the map at
    /// the extremes. Dropped for a map (with a note) if they would make it non-monotone.
    pub limits: Vec<f64>,
    /// Downsample each training entry to at most this many events before pooling (CytoNorm 2.0 uses 10 000).
    pub cells_per_file: Option<usize>,
    pub seed: u64,
    pub design: Design,
}

impl Default for NormOptions {
    fn default() -> Self {
        NormOptions {
            n_quantiles: 99,
            include_ends: false,
            min_cells: 50,
            goal: Goal::Mean,
            limits: Vec::new(),
            cells_per_file: None,
            seed: 1,
            design: Design::Controls,
        }
    }
}

/// How one (batch, cluster, channel) is transformed.
#[derive(Debug, Clone, PartialEq)]
pub enum ChannelMap {
    /// Left unchanged; the reason is shown to the user.
    Identity { reason: String },
    Spline(MonoSpline),
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatchMap {
    pub batch_id: String,
    pub cluster: u32,
    pub channel: usize,
    /// Training events of this batch in this cluster.
    pub n_cells: usize,
    /// The batch's quantiles (empty when the group was too small).
    pub quantiles: Vec<f64>,
    pub map: ChannelMap,
}

/// A group left unchanged, and why. `channel` is `None` when the whole (batch, cluster) was skipped.
#[derive(Debug, Clone, PartialEq)]
pub struct Fallback {
    pub batch_id: String,
    pub cluster: u32,
    pub channel: Option<usize>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormModel {
    pub probabilities: Vec<f64>,
    pub n_channels: usize,
    /// Whether the model was trained per cluster (then every apply needs cluster labels).
    pub clustered: bool,
    pub clusters: Vec<u32>,
    pub batches: Vec<String>,
    pub min_cells: usize,
    pub goal_description: String,
    pub goals: Vec<GoalQuantiles>,
    pub maps: Vec<BatchMap>,
    pub fallbacks: Vec<Fallback>,
    pub notes: Vec<String>,
}

/// Result of [`NormModel::apply_events`].
#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    pub values: Vec<f64>,
    /// Events left unchanged because their group fell back to identity or their cluster was never trained.
    pub unchanged_events: usize,
    pub notes: Vec<String>,
}

fn downsample(values: &[Vec<f64>], labels: Option<&[u32]>, keep: usize, rng: &mut Rng) -> (Vec<Vec<f64>>, Option<Vec<u32>>) {
    let n = values.first().map_or(0, |c| c.len());
    if n <= keep {
        return (values.to_vec(), labels.map(|l| l.to_vec()));
    }
    // The same events for every channel and the labels: a cell's channels must stay together.
    let idx = rng.choose_sorted(n, keep);
    let vals = values.iter().map(|c| idx.iter().map(|&i| c[i]).collect()).collect();
    (vals, labels.map(|l| idx.iter().map(|&i| l[i]).collect()))
}

impl NormModel {
    /// Learns the quantile maps. See [`NormOptions`] for the choices.
    pub fn train(batches: &[BatchData], opts: &NormOptions) -> Result<NormModel, String> {
        if batches.is_empty() {
            return Err("normalisation needs training data from at least one batch".into());
        }
        if opts.n_quantiles == 0 {
            return Err("the number of quantiles must be at least 1".into());
        }
        let n_channels = batches[0].values.len();
        if n_channels == 0 {
            return Err("the training data have no channels".into());
        }
        let clustered = batches[0].cluster_labels.is_some();
        for b in batches {
            if b.batch_id.trim().is_empty() {
                return Err("every training file needs a batch name".into());
            }
            if b.values.len() != n_channels {
                return Err(format!("batch '{}' has {} channels but the first file has {}", b.batch_id, b.values.len(), n_channels));
            }
            let n = b.values[0].len();
            if b.values.iter().any(|c| c.len() != n) {
                return Err(format!("batch '{}': every channel must have the same number of events", b.batch_id));
            }
            match (&b.cluster_labels, clustered) {
                (Some(l), true) if l.len() != n => {
                    return Err(format!("batch '{}' has {} events but {} cluster labels", b.batch_id, n, l.len()));
                }
                (Some(_), true) | (None, false) => {}
                _ => return Err("either every training file has cluster labels or none does".into()),
            }
        }
        let probs = quantile_probabilities(opts.n_quantiles, opts.include_ends);
        let mut notes = Vec::new();

        // Pool entries by batch (first-appearance order), downsampling each entry first if asked.
        let mut rng = Rng::new(opts.seed);
        let mut order: Vec<String> = Vec::new();
        // batch -> (values per channel, labels, number of files pooled)
        type Pooled = (Vec<Vec<f64>>, Vec<u32>, usize);
        let mut pooled: BTreeMap<String, Pooled> = BTreeMap::new();
        for b in batches {
            let (vals, labs) = match opts.cells_per_file {
                Some(k) => downsample(&b.values, b.cluster_labels.as_deref(), k, &mut rng),
                None => (b.values.clone(), b.cluster_labels.clone()),
            };
            let n = vals[0].len();
            let e = pooled.entry(b.batch_id.clone()).or_insert_with(|| {
                order.push(b.batch_id.clone());
                (vec![Vec::new(); n_channels], Vec::new(), 0)
            });
            for (c, v) in vals.into_iter().enumerate() {
                e.0[c].extend(v);
            }
            e.1.extend(labs.unwrap_or_else(|| vec![0; n]));
            e.2 += 1;
        }
        match opts.design {
            Design::AllFiles => notes.push(
                "CytoNorm 2.0 design: each batch is all of its files pooled. This assumes every batch has the same \
                 biological make-up; if a condition or patient group is concentrated in one batch, its real differences \
                 will be normalised away. Check the testCV of cluster percentages before trusting the result."
                    .into(),
            ),
            Design::Controls => {
                if order.iter().any(|id| pooled[id].2 > 1) {
                    notes.push("Some batches have more than one control file; their events were pooled per batch.".into());
                }
            }
        }
        if order.len() == 1 {
            notes.push("Only one batch: there is nothing to align, so the maps are (close to) identity.".into());
        }
        if let Goal::Batch(id) = &opts.goal {
            if !pooled.contains_key(id) {
                return Err(format!("the goal batch '{id}' is not among the training batches ({})", order.join(", ")));
            }
        }

        let clusters: Vec<u32> = {
            let mut c: Vec<u32> = pooled.values().flat_map(|p| p.1.iter().copied()).collect();
            c.sort_unstable();
            c.dedup();
            if c.is_empty() {
                vec![0]
            } else {
                c
            }
        };

        // Quantiles per (batch, cluster, channel); None when the group is too small.
        let mut fallbacks = Vec::new();
        // (batch, cluster, channel) -> (events, quantiles or None when too few)
        type GroupQ = (usize, Option<Vec<f64>>);
        let mut q: BTreeMap<(String, u32, usize), GroupQ> = BTreeMap::new();
        for id in &order {
            let (vals, labs, _) = &pooled[id];
            for &cl in &clusters {
                let members: Vec<usize> = (0..labs.len()).filter(|&i| labs[i] == cl).collect();
                let n_cells = members.len();
                if n_cells <= opts.min_cells {
                    fallbacks.push(Fallback {
                        batch_id: id.clone(),
                        cluster: cl,
                        channel: None,
                        reason: format!(
                            "{n_cells} training events (needs more than {}); left unchanged, not normalised",
                            opts.min_cells
                        ),
                    });
                    for c in 0..n_channels {
                        q.insert((id.clone(), cl, c), (n_cells, None));
                    }
                    continue;
                }
                for c in 0..n_channels {
                    let s = sorted_finite(members.iter().map(|&i| vals[c][i]));
                    if s.len() <= opts.min_cells {
                        fallbacks.push(Fallback {
                            batch_id: id.clone(),
                            cluster: cl,
                            channel: Some(c),
                            reason: format!("only {} finite values on this channel; left unchanged", s.len()),
                        });
                        q.insert((id.clone(), cl, c), (n_cells, None));
                    } else {
                        q.insert((id.clone(), cl, c), (n_cells, Some(quantiles_sorted(&s, &probs))));
                    }
                }
            }
        }

        // Goal quantiles per (cluster, channel).
        let mut goals = Vec::new();
        let mut goal_of: BTreeMap<(u32, usize), Vec<f64>> = BTreeMap::new();
        let goal_description = match &opts.goal {
            Goal::Mean => format!("mean of the batches' quantiles ({} batches)", order.len()),
            Goal::Batch(id) => format!("quantiles of batch '{id}'"),
            Goal::Fixed(_) => "fixed goal quantiles from an earlier model".to_string(),
        };
        if let Goal::Fixed(fixed) = &opts.goal {
            for g in fixed {
                if g.quantiles.len() != probs.len() {
                    return Err(format!(
                        "the fixed goal for cluster {} channel {} has {} quantiles but this model uses {}",
                        g.cluster,
                        g.channel,
                        g.quantiles.len(),
                        probs.len()
                    ));
                }
                if g.quantiles.iter().any(|v| !v.is_finite()) || g.quantiles.windows(2).any(|w| w[1] < w[0]) {
                    return Err(format!("the fixed goal for cluster {} channel {} must be finite and non-decreasing", g.cluster, g.channel));
                }
            }
        }
        for &cl in &clusters {
            for c in 0..n_channels {
                let goal = match &opts.goal {
                    Goal::Mean => {
                        let have: Vec<&Vec<f64>> = order.iter().filter_map(|id| q[&(id.clone(), cl, c)].1.as_ref()).collect();
                        if have.is_empty() {
                            None
                        } else {
                            Some((0..probs.len()).map(|k| have.iter().map(|v| v[k]).sum::<f64>() / have.len() as f64).collect())
                        }
                    }
                    Goal::Batch(id) => q[&(id.clone(), cl, c)].1.clone(),
                    Goal::Fixed(fixed) => fixed.iter().find(|g| g.cluster == cl && g.channel == c).map(|g| g.quantiles.clone()),
                };
                match goal {
                    Some(g) => {
                        goals.push(GoalQuantiles { cluster: cl, channel: c, quantiles: g.clone() });
                        goal_of.insert((cl, c), g);
                    }
                    None => notes.push(format!(
                        "Cluster {cl}, channel {c}: no goal could be formed (no batch had enough events{}); every batch is left unchanged there.",
                        if matches!(opts.goal, Goal::Fixed(_)) { " or the fixed goal has no entry" } else { "" }
                    )),
                }
            }
        }

        // One map per (batch, cluster, channel).
        let mut maps = Vec::new();
        let mut limits_dropped = 0usize;
        for id in &order {
            for &cl in &clusters {
                for c in 0..n_channels {
                    let (n_cells, bq) = q[&(id.clone(), cl, c)].clone();
                    let map = match (&bq, goal_of.get(&(cl, c))) {
                        (None, _) => ChannelMap::Identity { reason: format!("too few events ({n_cells}) in this batch and cluster") },
                        (Some(_), None) => {
                            fallbacks.push(Fallback {
                                batch_id: id.clone(),
                                cluster: cl,
                                channel: Some(c),
                                reason: "no goal quantiles for this cluster and channel; left unchanged".into(),
                            });
                            ChannelMap::Identity { reason: "no goal quantiles for this cluster and channel".into() }
                        }
                        (Some(x), Some(y)) => {
                            let fitted = if opts.limits.is_empty() {
                                MonoSpline::fit(x, y)
                            } else {
                                let mut xs = x.clone();
                                let mut ys = y.clone();
                                xs.extend(&opts.limits);
                                ys.extend(&opts.limits);
                                match MonoSpline::fit(&xs, &ys) {
                                    // Limits inside the data can bend the map backwards; a normalisation must keep
                                    // the order of cells, so such limits are dropped for this map.
                                    Ok(s) if s.knots_y().windows(2).all(|w| w[1] >= w[0]) => Ok(s),
                                    _ => {
                                        limits_dropped += 1;
                                        MonoSpline::fit(x, y)
                                    }
                                }
                            };
                            match fitted {
                                Ok(s) => ChannelMap::Spline(s),
                                Err(_) => {
                                    fallbacks.push(Fallback {
                                        batch_id: id.clone(),
                                        cluster: cl,
                                        channel: Some(c),
                                        reason: "all quantiles are equal (a constant channel); left unchanged".into(),
                                    });
                                    ChannelMap::Identity { reason: "all quantiles of this batch are equal".into() }
                                }
                            }
                        }
                    };
                    maps.push(BatchMap { batch_id: id.clone(), cluster: cl, channel: c, n_cells, quantiles: bq.unwrap_or_default(), map });
                }
            }
        }
        if limits_dropped > 0 {
            notes.push(format!(
                "The fixed limit points were dropped for {limits_dropped} map(s) because they lie inside the data and would have reversed the order of cells."
            ));
        }
        if !fallbacks.is_empty() {
            notes.push(format!("{} group(s) were left unchanged (identity); see the fallbacks list.", fallbacks.len()));
        }
        Ok(NormModel {
            probabilities: probs,
            n_channels,
            clustered,
            clusters,
            batches: order,
            min_cells: opts.min_cells,
            goal_description,
            goals,
            maps,
            fallbacks,
            notes,
        })
    }

    fn find(&self, batch_id: &str, channel: usize, cluster: u32) -> Result<Option<&BatchMap>, String> {
        if !self.batches.iter().any(|b| b == batch_id) {
            return Err(format!(
                "batch '{batch_id}' was not in the training data (trained: {}); a model can only normalise batches it has seen",
                self.batches.join(", ")
            ));
        }
        if channel >= self.n_channels {
            return Err(format!("channel {channel} is out of range: the model has {} channels", self.n_channels));
        }
        Ok(self.maps.iter().find(|m| m.batch_id == batch_id && m.channel == channel && m.cluster == cluster))
    }

    /// Normalises the values of one batch, channel and cluster (use cluster 0 for an unclustered model).
    /// Infinite inputs come out as plus or minus the largest finite magnitude of the result, as in CytoNorm;
    /// NaN stays NaN (there is no sign to give it).
    pub fn apply(&self, batch_id: &str, channel: usize, cluster: u32, values: &[f64]) -> Result<Vec<f64>, String> {
        let m = self.find(batch_id, channel, cluster)?.ok_or_else(|| {
            format!("cluster {cluster} was not in the training data (trained clusters: {:?})", self.clusters)
        })?;
        Ok(match &m.map {
            ChannelMap::Identity { .. } => values.to_vec(),
            ChannelMap::Spline(s) => clamp_infinite(values.iter().map(|&v| s.eval(v)).collect()),
        })
    }

    /// Normalises all events of one channel of a file, each through its own cluster's map. Events whose
    /// cluster was never trained, or whose group fell back to identity, are left unchanged and counted.
    pub fn apply_events(&self, batch_id: &str, channel: usize, labels: Option<&[u32]>, values: &[f64]) -> Result<Applied, String> {
        self.find(batch_id, channel, 0).map(|_| ())?;
        if self.clustered && labels.is_none() {
            return Err("this model was trained per cluster: give a cluster label for every event".into());
        }
        if let Some(l) = labels {
            if l.len() != values.len() {
                return Err(format!("{} values but {} cluster labels", values.len(), l.len()));
            }
        }
        let mut out = Vec::with_capacity(values.len());
        let mut unchanged = 0usize;
        let mut unknown: BTreeMap<u32, usize> = BTreeMap::new();
        let maps: BTreeMap<u32, &BatchMap> =
            self.maps.iter().filter(|m| m.batch_id == batch_id && m.channel == channel).map(|m| (m.cluster, m)).collect();
        for (i, &v) in values.iter().enumerate() {
            let cl = if self.clustered { labels.map_or(0, |l| l[i]) } else { 0 };
            match maps.get(&cl).map(|m| &m.map) {
                Some(ChannelMap::Spline(s)) => out.push(s.eval(v)),
                Some(ChannelMap::Identity { .. }) => {
                    unchanged += 1;
                    out.push(v);
                }
                None => {
                    *unknown.entry(cl).or_default() += 1;
                    unchanged += 1;
                    out.push(v);
                }
            }
        }
        let mut notes = Vec::new();
        for (cl, n) in &unknown {
            notes.push(format!("{n} event(s) in cluster {cl}, which had no training events, were left unchanged."));
        }
        if unchanged > 0 {
            notes.push(format!("{unchanged} of {} events were left unchanged (identity).", values.len()));
        }
        Ok(Applied { values: clamp_infinite(out), unchanged_events: unchanged, notes })
    }

    /// Plain description for saving with a workspace (knots and slopes per batch/cluster/channel).
    pub fn to_json(&self) -> Json {
        let nums = |v: &[f64]| Json::Arr(v.iter().map(|&x| Json::num(x)).collect());
        let strs = |v: &[String]| Json::Arr(v.iter().map(|s| Json::Str(s.clone())).collect());
        let maps = self
            .maps
            .iter()
            .map(|m| {
                let base = Json::obj()
                    .with("batch", Json::Str(m.batch_id.clone()))
                    .with("cluster", Json::Num(m.cluster as f64))
                    .with("channel", Json::Num(m.channel as f64))
                    .with("n_cells", Json::Num(m.n_cells as f64))
                    .with("quantiles", nums(&m.quantiles));
                match &m.map {
                    ChannelMap::Identity { reason } => base.with("identity", Json::Str(reason.clone())),
                    ChannelMap::Spline(s) => base.with("x", nums(&s.x)).with("y", nums(&s.y)).with("m", nums(&s.m)),
                }
            })
            .collect();
        let goals = self
            .goals
            .iter()
            .map(|g| {
                Json::obj()
                    .with("cluster", Json::Num(g.cluster as f64))
                    .with("channel", Json::Num(g.channel as f64))
                    .with("quantiles", nums(&g.quantiles))
            })
            .collect();
        let fallbacks = self
            .fallbacks
            .iter()
            .map(|f| {
                Json::obj()
                    .with("batch", Json::Str(f.batch_id.clone()))
                    .with("cluster", Json::Num(f.cluster as f64))
                    .with("channel", f.channel.map_or(Json::Null, |c| Json::Num(c as f64)))
                    .with("reason", Json::Str(f.reason.clone()))
            })
            .collect();
        Json::obj()
            .with("kind", Json::Str("streamflow-batch-normalisation".into()))
            .with("version", Json::Num(1.0))
            .with("probabilities", nums(&self.probabilities))
            .with("n_channels", Json::Num(self.n_channels as f64))
            .with("clustered", Json::Bool(self.clustered))
            .with("clusters", Json::Arr(self.clusters.iter().map(|&c| Json::Num(c as f64)).collect()))
            .with("batches", strs(&self.batches))
            .with("min_cells", Json::Num(self.min_cells as f64))
            .with("goal", Json::Str(self.goal_description.clone()))
            .with("goals", Json::Arr(goals))
            .with("maps", Json::Arr(maps))
            .with("fallbacks", Json::Arr(fallbacks))
            .with("notes", strs(&self.notes))
    }

    /// Reads a model written by [`NormModel::to_json`].
    pub fn from_json(j: &Json) -> Result<NormModel, String> {
        let bad = |what: &str| format!("the saved normalisation model is damaged: {what}");
        if j.get("kind").and_then(|k| k.as_str()) != Some("streamflow-batch-normalisation") {
            return Err("this is not a saved StreamFLOW batch-normalisation model".into());
        }
        let nums = |v: Option<&Json>, what: &str| -> Result<Vec<f64>, String> {
            v.and_then(|a| a.as_arr())
                .ok_or_else(|| bad(what))?
                .iter()
                .map(|x| x.as_f64().ok_or_else(|| bad(what)))
                .collect()
        };
        let count = |v: Option<&Json>, what: &str| -> Result<usize, String> {
            let x = v.and_then(|x| x.as_f64()).ok_or_else(|| bad(what))?;
            if x >= 0.0 && x.fract() == 0.0 && x < 4.0e9 {
                Ok(x as usize)
            } else {
                Err(bad(what))
            }
        };
        let strs = |v: Option<&Json>, what: &str| -> Result<Vec<String>, String> {
            v.and_then(|a| a.as_arr())
                .ok_or_else(|| bad(what))?
                .iter()
                .map(|x| x.as_str().map(str::to_string).ok_or_else(|| bad(what)))
                .collect()
        };
        let probabilities = nums(j.get("probabilities"), "probabilities")?;
        let n_channels = count(j.get("n_channels"), "n_channels")?;
        let clustered = j.get("clustered").and_then(|b| b.as_bool()).ok_or_else(|| bad("clustered"))?;
        let clusters = nums(j.get("clusters"), "clusters")?.into_iter().map(|c| c as u32).collect();
        let batches = strs(j.get("batches"), "batches")?;
        let min_cells = count(j.get("min_cells"), "min_cells")?;
        let goal_description = j.get("goal").and_then(|g| g.as_str()).ok_or_else(|| bad("goal"))?.to_string();
        let mut goals = Vec::new();
        for g in j.get("goals").and_then(|a| a.as_arr()).ok_or_else(|| bad("goals"))? {
            goals.push(GoalQuantiles {
                cluster: count(g.get("cluster"), "goal cluster")? as u32,
                channel: count(g.get("channel"), "goal channel")?,
                quantiles: nums(g.get("quantiles"), "goal quantiles")?,
            });
        }
        let mut maps = Vec::new();
        for m in j.get("maps").and_then(|a| a.as_arr()).ok_or_else(|| bad("maps"))? {
            let map = match m.get("identity").and_then(|r| r.as_str()) {
                Some(reason) => ChannelMap::Identity { reason: reason.to_string() },
                None => ChannelMap::Spline(MonoSpline::from_parts(
                    nums(m.get("x"), "spline x")?,
                    nums(m.get("y"), "spline y")?,
                    nums(m.get("m"), "spline slopes")?,
                )?),
            };
            let channel = count(m.get("channel"), "map channel")?;
            if channel >= n_channels {
                return Err(bad("a map refers to a channel the model does not have"));
            }
            maps.push(BatchMap {
                batch_id: m.get("batch").and_then(|b| b.as_str()).ok_or_else(|| bad("map batch"))?.to_string(),
                cluster: count(m.get("cluster"), "map cluster")? as u32,
                channel,
                n_cells: count(m.get("n_cells"), "map n_cells")?,
                quantiles: nums(m.get("quantiles"), "map quantiles")?,
                map,
            });
        }
        let mut fallbacks = Vec::new();
        for f in j.get("fallbacks").and_then(|a| a.as_arr()).ok_or_else(|| bad("fallbacks"))? {
            fallbacks.push(Fallback {
                batch_id: f.get("batch").and_then(|b| b.as_str()).ok_or_else(|| bad("fallback batch"))?.to_string(),
                cluster: count(f.get("cluster"), "fallback cluster")? as u32,
                channel: match f.get("channel") {
                    Some(Json::Null) | None => None,
                    c => Some(count(c, "fallback channel")?),
                },
                reason: f.get("reason").and_then(|r| r.as_str()).ok_or_else(|| bad("fallback reason"))?.to_string(),
            });
        }
        let notes = strs(j.get("notes"), "notes")?;
        Ok(NormModel { probabilities, n_channels, clustered, clusters, batches, min_cells, goal_description, goals, maps, fallbacks, notes })
    }
}

/// Infinite results become plus or minus the largest finite magnitude, so one saturated or broken event
/// cannot stretch an axis to infinity.
fn clamp_infinite(mut v: Vec<f64>) -> Vec<f64> {
    let big = v.iter().filter(|x| x.is_finite()).fold(0.0f64, |a, &x| a.max(x.abs()));
    for x in v.iter_mut() {
        if x.is_infinite() {
            *x = big.copysign(*x);
        }
    }
    v
}

// ---------------------------------------------------------------------------------------------------------
// Earth mover's distance
// ---------------------------------------------------------------------------------------------------------

/// Exact 1-D Earth mover's (Wasserstein-1) distance between two samples with equal weights per event:
/// the area between their empirical CDFs, in the data's units. Non-finite values are left out.
pub fn wasserstein_1d(a: &[f64], b: &[f64]) -> Result<f64, String> {
    let sa = sorted_finite(a.iter().copied());
    let sb = sorted_finite(b.iter().copied());
    if sa.is_empty() || sb.is_empty() {
        return Err("the Earth mover's distance needs finite values in both samples".into());
    }
    Ok(w1_sorted(&sa, &sb))
}

fn w1_sorted(sa: &[f64], sb: &[f64]) -> f64 {
    let (na, nb) = (sa.len() as f64, sb.len() as f64);
    let (mut i, mut j) = (0usize, 0usize);
    let mut w = 0.0;
    // Walk the merged support; between consecutive support points both CDFs are constant.
    let mut t = sa[0].min(sb[0]);
    loop {
        while i < sa.len() && sa[i] <= t {
            i += 1;
        }
        while j < sb.len() && sb[j] <= t {
            j += 1;
        }
        let next = match (sa.get(i), sb.get(j)) {
            (Some(&x), Some(&y)) => x.min(y),
            (Some(&x), None) => x,
            (None, Some(&y)) => y,
            (None, None) => break,
        };
        w += (i as f64 / na - j as f64 / nb).abs() * (next - t);
        t = next;
    }
    w
}

/// EMD between the binned distributions, in BIN units (a shift by one bin gives 1), as CytoNorm's and
/// CytoBatchFlagR's thresholds are stated. Bins are `width` wide starting at `range.0` (values outside
/// `range` go to the end bins), or at the pooled minimum when `range` is `None`.
pub fn emd_bins(a: &[f64], b: &[f64], width: f64, range: Option<(f64, f64)>) -> Result<f64, String> {
    if !(width > 0.0 && width.is_finite()) {
        return Err("the EMD bin width must be a positive number".into());
    }
    let sa = sorted_finite(a.iter().copied());
    let sb = sorted_finite(b.iter().copied());
    if sa.is_empty() || sb.is_empty() {
        return Err("the Earth mover's distance needs finite values in both samples".into());
    }
    let (lo, hi) = match range {
        Some((lo, hi)) if lo < hi => (lo, hi),
        Some(_) => return Err("the EMD range must have its low end below its high end".into()),
        None => (sa[0].min(sb[0]), sa[sa.len() - 1].max(sb[sb.len() - 1])),
    };
    let last = ((hi - lo) / width).floor();
    // The EMD of two histograms on equally spaced bins equals the W1 distance between the bin indices,
    // so no histogram array is needed (raw-scale data with tiny bins would need millions of them).
    let bin = |v: f64| ((v.clamp(lo, hi) - lo) / width).floor().min(last);
    let ba: Vec<f64> = sa.iter().map(|&v| bin(v)).collect();
    let bb: Vec<f64> = sb.iter().map(|&v| bin(v)).collect();
    Ok(w1_sorted(&ba, &bb))
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmdOptions {
    /// Bin width on the transformed scale (CytoNorm: 0.1).
    pub bin_width: f64,
    /// Fixed binning range (CytoNorm: -100..100), or `None` for the pooled range of each pair.
    pub range: Option<(f64, f64)>,
    /// Channels count towards the mean reduction only when the before or after EMD exceeds this (in bins).
    pub min_emd: f64,
}

impl Default for EmdOptions {
    fn default() -> Self {
        EmdOptions { bin_width: 0.1, range: Some((-100.0, 100.0)), min_emd: 2.0 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PairEmd {
    pub batch_a: String,
    pub batch_b: String,
    /// Binned EMD in bin units.
    pub before: f64,
    pub after: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelEmd {
    pub channel: usize,
    pub pairs: Vec<PairEmd>,
    /// Largest pairwise binned EMD (bin units).
    pub max_before: f64,
    pub max_after: f64,
    /// Largest pairwise exact W1 (data units), for a check independent of the binning.
    pub max_before_w1: f64,
    pub max_after_w1: f64,
    /// 100 * (before - after) / before, of the binned maxima.
    pub reduction_pct: Option<f64>,
    /// Whether this channel counts towards the mean reduction (either EMD above `min_emd`).
    pub counted: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmdReport {
    pub channels: Vec<ChannelEmd>,
    pub mean_reduction_pct: Option<f64>,
    pub notes: Vec<String>,
}

/// Per channel, the largest pairwise EMD between batches before and after normalisation. Each entry is
/// `(batch id, values per channel)`; call it once per population. `before` and `after` must list the same
/// batches in the same order.
pub fn emd_before_after(before: &[(String, Vec<Vec<f64>>)], after: &[(String, Vec<Vec<f64>>)], opts: &EmdOptions) -> Result<EmdReport, String> {
    if before.len() != after.len() || before.iter().zip(after).any(|(a, b)| a.0 != b.0) {
        return Err("before and after must list the same batches in the same order".into());
    }
    if before.len() < 2 {
        return Err("comparing batches needs at least two batches".into());
    }
    let nc = before[0].1.len();
    if before.iter().chain(after).any(|b| b.1.len() != nc) {
        return Err("every batch must have the same channels before and after".into());
    }
    let mut channels = Vec::new();
    let mut notes = Vec::new();
    for c in 0..nc {
        let mut pairs = Vec::new();
        let (mut mb, mut ma, mut wb, mut wa) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for i in 0..before.len() {
            for k in i + 1..before.len() {
                let eb = emd_bins(&before[i].1[c], &before[k].1[c], opts.bin_width, opts.range)
                    .map_err(|e| format!("channel {c}, batches '{}' and '{}': {e}", before[i].0, before[k].0))?;
                let ea = emd_bins(&after[i].1[c], &after[k].1[c], opts.bin_width, opts.range)
                    .map_err(|e| format!("channel {c}, batches '{}' and '{}': {e}", before[i].0, before[k].0))?;
                wb = wb.max(wasserstein_1d(&before[i].1[c], &before[k].1[c])?);
                wa = wa.max(wasserstein_1d(&after[i].1[c], &after[k].1[c])?);
                mb = mb.max(eb);
                ma = ma.max(ea);
                pairs.push(PairEmd { batch_a: before[i].0.clone(), batch_b: before[k].0.clone(), before: eb, after: ea });
            }
        }
        let reduction_pct = if mb > 0.0 { Some(100.0 * (mb - ma) / mb) } else { None };
        let counted = mb > opts.min_emd || ma > opts.min_emd;
        if ma > mb {
            notes.push(format!("Channel {c}: batches are further apart after normalisation ({mb:.2} -> {ma:.2} bins)."));
        }
        channels.push(ChannelEmd { channel: c, pairs, max_before: mb, max_after: ma, max_before_w1: wb, max_after_w1: wa, reduction_pct, counted });
    }
    let counted: Vec<f64> = channels.iter().filter(|c| c.counted).filter_map(|c| c.reduction_pct).collect();
    let mean_reduction_pct = if counted.is_empty() {
        notes.push(format!(
            "No channel differed between batches by more than {} bins before or after, so no mean reduction is reported.",
            opts.min_emd
        ));
        None
    } else {
        Some(counted.iter().sum::<f64>() / counted.len() as f64)
    };
    Ok(EmdReport { channels, mean_reduction_pct, notes })
}

// ---------------------------------------------------------------------------------------------------------
// testCV
// ---------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ClusterCv {
    pub cluster: u32,
    /// Percentage of each file's events in this cluster, in file order.
    pub percentages: Vec<f64>,
    pub mean: f64,
    /// Sample SD (n - 1), as the method's CV thresholds were set with it.
    pub sd: f64,
    pub cv: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CvReport {
    pub files: Vec<String>,
    pub clusters: Vec<ClusterCv>,
    pub max_cv: Option<f64>,
    pub warning: bool,
    pub notes: Vec<String>,
}

/// CytoNorm's testCV: the coefficient of variation of each cluster's percentage across the control files.
/// The controls are the same aliquot, so a cluster whose share varies a lot (CV above `warn_above`,
/// 1.5 to 2 in the paper) shows that the clustering itself is batch-affected. Run it for each number of
/// clusters you consider (the paper scans k = 3..50) and pick one where the CVs stay low.
pub fn test_cv(files: &[(String, Vec<u32>)], warn_above: f64) -> Result<CvReport, String> {
    if files.len() < 2 {
        return Err("testCV needs cluster labels from at least two control files".into());
    }
    if let Some(f) = files.iter().find(|f| f.1.is_empty()) {
        return Err(format!("file '{}' has no events", f.0));
    }
    let mut clusters: Vec<u32> = files.iter().flat_map(|f| f.1.iter().copied()).collect();
    clusters.sort_unstable();
    clusters.dedup();
    let nf = files.len() as f64;
    let mut out = Vec::new();
    for &cl in &clusters {
        let pct: Vec<f64> = files.iter().map(|f| 100.0 * f.1.iter().filter(|&&l| l == cl).count() as f64 / f.1.len() as f64).collect();
        let mean = pct.iter().sum::<f64>() / nf;
        let sd = (pct.iter().map(|p| (p - mean).powi(2)).sum::<f64>() / (nf - 1.0)).sqrt();
        out.push(ClusterCv { cluster: cl, percentages: pct, mean, sd, cv: if mean > 0.0 { Some(sd / mean) } else { None } });
    }
    let max_cv = out.iter().filter_map(|c| c.cv).fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))));
    let warning = max_cv.is_some_and(|m| m > warn_above);
    let mut notes = Vec::new();
    if warning {
        let worst: Vec<String> =
            out.iter().filter(|c| c.cv.is_some_and(|v| v > warn_above)).map(|c| format!("cluster {} (CV {:.2})", c.cluster, c.cv.unwrap_or(0.0))).collect();
        notes.push(format!(
            "The share of {} varies strongly between control files that should be identical: the clustering itself is \
             affected by batch. Use fewer clusters, or normalise without clustering.",
            worst.join(", ")
        ));
    } else {
        notes.push(format!("Every cluster's share is stable across the control files (largest CV {:.2}).", max_cv.unwrap_or(0.0)));
    }
    Ok(CvReport { files: files.iter().map(|f| f.0.clone()).collect(), clusters: out, max_cv, warning, notes })
}

// ---------------------------------------------------------------------------------------------------------
// CytoBatchFlagR-style flags (detect only, never correct)
// ---------------------------------------------------------------------------------------------------------

/// One control file: a batch, which control it is (the same control is run in every batch), and its
/// events per channel (live singlets on a transformed scale).
#[derive(Debug, Clone, PartialEq)]
pub struct ControlSample {
    pub batch_id: String,
    pub control_id: String,
    pub values: Vec<Vec<f64>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Flag {
    pub batch_id: String,
    pub control_id: Option<String>,
    pub channel: Option<usize>,
    pub cluster: Option<u32>,
    /// e.g. "median", "+MFI", "-MFI", "%pos", "EMD", "cluster share".
    pub metric: String,
    pub value: f64,
    /// The limit that was crossed.
    pub limit: f64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MetricValue {
    pub batch_id: String,
    pub control_id: String,
    pub channel: usize,
    pub metric: String,
    /// `None` when skipped (too few events).
    pub value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlagReport {
    pub flags: Vec<Flag>,
    pub metrics: Vec<MetricValue>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatchFlagOptions {
    /// MFI metrics are skipped below this many events in the part (default 100).
    pub min_cells_mfi: usize,
    /// EMD bin width on the transformed scale (default 0.1).
    pub emd_bin_width: f64,
    /// A batch whose median EMD to the other batches reaches this (bin units) is flagged (default 5).
    pub emd_flag: f64,
    /// Events per (batch, control) for the EMD, seeded downsample (default 20 000).
    pub emd_max_cells: usize,
    /// Flag 1: a batch's share of a cluster above this multiple of its expected share (default 2).
    pub share_factor: f64,
    /// Flag 2: the same within one control's samples (default 1.5).
    pub control_share_factor: f64,
    pub seed: u64,
}

impl Default for BatchFlagOptions {
    fn default() -> Self {
        BatchFlagOptions {
            min_cells_mfi: 100,
            emd_bin_width: 0.1,
            emd_flag: 5.0,
            emd_max_cells: 20_000,
            share_factor: 2.0,
            control_share_factor: 1.5,
            seed: 1,
        }
    }
}

/// Tukey fences `Q1 - 1.5 IQR .. Q3 + 1.5 IQR` (type-7 quartiles). `None` with fewer than 4 values: with
/// three, no value can ever fall outside its own fences, so a flag would be impossible, not absent.
pub fn iqr_fences(values: &[f64]) -> Option<(f64, f64)> {
    let s = sorted_finite(values.iter().copied());
    if s.len() < 4 {
        return None;
    }
    let q = quantiles_sorted(&s, &[0.25, 0.75]);
    let iqr = q[1] - q[0];
    Some((q[0] - 1.5 * iqr, q[1] + 1.5 * iqr))
}

fn median_sorted(s: &[f64]) -> f64 {
    quantiles_sorted(s, &[0.5])[0]
}

/// Marker-level flags: per control and channel, the median of each batch's events (and, when a positivity
/// threshold is given for the channel, the median of the negative part (-MFI), of the positive part (+MFI)
/// and the % positive) is compared across batches; a batch outside the Tukey fences is flagged.
/// `thresholds[c]` is the channel's positive/negative split (e.g. a valley from `threshold.rs`), or `None`
/// to compare medians only. The unimodal/bimodal dip test of CytoBatchFlagR is left to the caller, who
/// chooses the threshold.
pub fn marker_flags(samples: &[ControlSample], thresholds: &[Option<f64>], opts: &BatchFlagOptions) -> Result<FlagReport, String> {
    let nc = check_controls(samples)?;
    if thresholds.len() != nc {
        return Err(format!("give one threshold (or none) per channel: {} channels, {} thresholds", nc, thresholds.len()));
    }
    let mut metrics = Vec::new();
    let mut flags = Vec::new();
    let mut notes = Vec::new();
    for control in controls_of(samples) {
        let group: Vec<&ControlSample> = samples.iter().filter(|s| s.control_id == control).collect();
        for c in 0..nc {
            let mut names = vec!["median"];
            if thresholds[c].is_some() {
                names.extend(["-MFI", "+MFI", "%pos"]);
            }
            for name in names {
                let vals: Vec<(String, Option<f64>)> = group
                    .iter()
                    .map(|s| {
                        let v = sorted_finite(s.values[c].iter().copied());
                        let value = match (name, thresholds[c]) {
                            ("median", _) => (!v.is_empty()).then(|| median_sorted(&v)),
                            ("%pos", Some(t)) => (!v.is_empty()).then(|| 100.0 * v.iter().filter(|&&x| x >= t).count() as f64 / v.len() as f64),
                            ("-MFI", Some(t)) | ("+MFI", Some(t)) => {
                                let part: Vec<f64> = v.iter().copied().filter(|&x| (x >= t) == (name == "+MFI")).collect();
                                (part.len() >= opts.min_cells_mfi).then(|| median_sorted(&part))
                            }
                            _ => None,
                        };
                        (s.batch_id.clone(), value)
                    })
                    .collect();
                for (b, v) in &vals {
                    metrics.push(MetricValue { batch_id: b.clone(), control_id: control.clone(), channel: c, metric: name.into(), value: *v });
                }
                let present: Vec<f64> = vals.iter().filter_map(|v| v.1).collect();
                let Some((lo, hi)) = iqr_fences(&present) else {
                    notes.push(format!(
                        "Control '{control}', channel {c}, {name}: only {} batch(es) have a value; at least 4 are needed to call one an outlier.",
                        present.len()
                    ));
                    continue;
                };
                for (b, v) in &vals {
                    if let Some(v) = *v {
                        if v < lo || v > hi {
                            let limit = if v < lo { lo } else { hi };
                            flags.push(Flag {
                                batch_id: b.clone(),
                                control_id: Some(control.clone()),
                                channel: Some(c),
                                cluster: None,
                                metric: name.into(),
                                value: v,
                                limit,
                                note: format!(
                                    "Batch '{b}', control '{control}', channel {c}: {name} {v:.3} is {} the other batches' range (limit {limit:.3}).",
                                    if v < lo { "below" } else { "above" }
                                ),
                            });
                        }
                    }
                }
            }
            if let Some(t) = thresholds[c] {
                let skipped = metrics.iter().filter(|m| m.control_id == control && m.channel == c && m.value.is_none()).count();
                if skipped > 0 {
                    notes.push(format!(
                        "Control '{control}', channel {c}: {skipped} MFI value(s) skipped (fewer than {} events on that side of {t}).",
                        opts.min_cells_mfi
                    ));
                }
            }
        }
    }
    if flags.is_empty() {
        notes.push("No batch stands out on any marker.".into());
    }
    Ok(FlagReport { flags, metrics, notes })
}

/// EMD flags: per control and channel, each batch's events (seeded downsample) are compared with every
/// other batch's by binned EMD over the pooled range; a batch's score is its median EMD to the others and
/// a score at or above `emd_flag` bins is flagged.
pub fn emd_flags(samples: &[ControlSample], opts: &BatchFlagOptions) -> Result<FlagReport, String> {
    let nc = check_controls(samples)?;
    let mut rng = Rng::new(opts.seed);
    let mut flags = Vec::new();
    let mut metrics = Vec::new();
    let mut notes = Vec::new();
    for control in controls_of(samples) {
        let group: Vec<(String, Vec<Vec<f64>>)> = samples
            .iter()
            .filter(|s| s.control_id == control)
            .map(|s| (s.batch_id.clone(), downsample(&s.values, None, opts.emd_max_cells, &mut rng).0))
            .collect();
        if group.len() < 3 {
            notes.push(format!("Control '{control}': {} batch(es); a median distance to the others needs at least 3.", group.len()));
            continue;
        }
        for c in 0..nc {
            let n = group.len();
            let mut d = vec![vec![0.0; n]; n];
            for i in 0..n {
                for k in i + 1..n {
                    let e = emd_bins(&group[i].1[c], &group[k].1[c], opts.emd_bin_width, None)
                        .map_err(|e| format!("control '{control}', channel {c}: {e}"))?;
                    d[i][k] = e;
                    d[k][i] = e;
                }
            }
            for i in 0..n {
                let mut others: Vec<f64> = (0..n).filter(|&k| k != i).map(|k| d[i][k]).collect();
                others.sort_by(|a, b| a.total_cmp(b));
                let score = median_sorted(&others);
                metrics.push(MetricValue { batch_id: group[i].0.clone(), control_id: control.clone(), channel: c, metric: "EMD".into(), value: Some(score) });
                if score >= opts.emd_flag {
                    flags.push(Flag {
                        batch_id: group[i].0.clone(),
                        control_id: Some(control.clone()),
                        channel: Some(c),
                        cluster: None,
                        metric: "EMD".into(),
                        value: score,
                        limit: opts.emd_flag,
                        note: format!(
                            "Batch '{}', control '{control}', channel {c}: median distance to the other batches is {score:.2} bins (flag at {}).",
                            group[i].0, opts.emd_flag
                        ),
                    });
                }
            }
        }
    }
    if flags.is_empty() {
        notes.push("No batch's distribution is far from the others.".into());
    }
    Ok(FlagReport { flags, metrics, notes })
}

/// One clustered sample for the population-level flags.
#[derive(Debug, Clone, PartialEq)]
pub struct LabeledSample {
    pub batch_id: String,
    pub control_id: String,
    pub labels: Vec<u32>,
}

/// Population-level flags. Flag 1: of all events in a cluster, the share coming from one batch exceeds
/// `share_factor` times that batch's share of all events. Flag 2: the same within one control's samples,
/// with `control_share_factor`. The expected share is the batch's share of all events, which equals
/// 1 / number of batches under the method's equal downsampling and avoids false flags when it was not done.
pub fn cluster_share_flags(samples: &[LabeledSample], opts: &BatchFlagOptions) -> Result<FlagReport, String> {
    if samples.is_empty() {
        return Err("no clustered samples given".into());
    }
    let mut flags = Vec::new();
    let mut notes = Vec::new();
    let mut scopes: Vec<(Option<String>, f64)> = vec![(None, opts.share_factor)];
    let mut ctrls: Vec<String> = samples.iter().map(|s| s.control_id.clone()).collect();
    ctrls.sort();
    ctrls.dedup();
    scopes.extend(ctrls.into_iter().map(|c| (Some(c), opts.control_share_factor)));
    for (scope, factor) in scopes {
        let group: Vec<&LabeledSample> = samples.iter().filter(|s| scope.as_ref().is_none_or(|c| &s.control_id == c)).collect();
        let mut per_batch: BTreeMap<&str, BTreeMap<u32, usize>> = BTreeMap::new();
        let mut cluster_tot: BTreeMap<u32, usize> = BTreeMap::new();
        let mut batch_tot: BTreeMap<&str, usize> = BTreeMap::new();
        for s in &group {
            for &l in &s.labels {
                *per_batch.entry(&s.batch_id).or_default().entry(l).or_default() += 1;
                *cluster_tot.entry(l).or_default() += 1;
                *batch_tot.entry(&s.batch_id).or_default() += 1;
            }
        }
        let total: usize = batch_tot.values().sum();
        let where_ = scope.as_ref().map_or("all samples".to_string(), |c| format!("control '{c}'"));
        if batch_tot.len() < 2 || total == 0 {
            notes.push(format!("{where_}: fewer than two batches with events; no share can be compared."));
            continue;
        }
        let max_expected = batch_tot.values().map(|&n| n as f64 / total as f64).fold(0.0, f64::max);
        if max_expected * factor >= 1.0 {
            notes.push(format!(
                "{where_}: with {} batches a share above {factor} times the expected one is impossible for the largest batch; that flag cannot fire there.",
                batch_tot.len()
            ));
        }
        for (b, counts) in &per_batch {
            let expected = batch_tot[b] as f64 / total as f64;
            for (&cl, &n_cl) in &cluster_tot {
                let share = counts.get(&cl).copied().unwrap_or(0) as f64 / n_cl as f64;
                if share > factor * expected {
                    flags.push(Flag {
                        batch_id: b.to_string(),
                        control_id: scope.clone(),
                        channel: None,
                        cluster: Some(cl),
                        metric: "cluster share".into(),
                        value: share,
                        limit: factor * expected,
                        note: format!(
                            "{where_}: {:.0}% of cluster {cl} comes from batch '{b}', which holds {:.0}% of the events (flag above {:.0}%).",
                            100.0 * share,
                            100.0 * expected,
                            100.0 * factor * expected
                        ),
                    });
                }
            }
        }
    }
    if flags.is_empty() {
        notes.push("No cluster is dominated by one batch.".into());
    }
    Ok(FlagReport { flags, metrics: Vec::new(), notes })
}

fn check_controls(samples: &[ControlSample]) -> Result<usize, String> {
    let Some(first) = samples.first() else {
        return Err("no control samples given".into());
    };
    let nc = first.values.len();
    if nc == 0 {
        return Err("the control samples have no channels".into());
    }
    if let Some(s) = samples.iter().find(|s| s.values.len() != nc) {
        return Err(format!("control '{}' in batch '{}' has {} channels, expected {nc}", s.control_id, s.batch_id, s.values.len()));
    }
    Ok(nc)
}

fn controls_of(samples: &[ControlSample]) -> Vec<String> {
    let mut c: Vec<String> = Vec::new();
    for s in samples {
        if !c.contains(&s.control_id) {
            c.push(s.control_id.clone());
        }
    }
    c
}

// ---------------------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(rng: &mut Rng) -> f64 {
        // Box–Muller; 1 - u keeps the log argument in (0, 1].
        let (u, v) = (1.0 - rng.next_f64(), rng.next_f64());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }

    fn sample(rng: &mut Rng, n: usize, f: impl Fn(f64) -> f64) -> Vec<f64> {
        (0..n).map(|_| f(2.0 + 0.8 * normal(rng))).collect()
    }

    #[test]
    fn spline_passes_through_knots_and_is_monotone() {
        let x = [0.0, 1.0, 2.0, 2.5, 4.0, 7.0];
        let y = [0.0, 0.1, 3.0, 3.0, 3.2, 10.0];
        let s = MonoSpline::fit(&x, &y).unwrap();
        for (a, b) in x.iter().zip(&y) {
            assert!((s.eval(*a) - b).abs() < 1e-12);
        }
        let mut prev = f64::NEG_INFINITY;
        for i in 0..=10_000 {
            let v = -2.0 + 11.0 * i as f64 / 10_000.0;
            let e = s.eval(v);
            assert!(e >= prev - 1e-12, "not monotone at {v}");
            prev = e;
        }
        // flat interval stays flat (no overshoot)
        for i in 0..=100 {
            let v = 2.0 + 0.5 * i as f64 / 100.0;
            assert!((s.eval(v) - 3.0).abs() < 1e-12);
        }
    }

    #[test]
    fn spline_extrapolates_linearly_with_end_slopes() {
        let s = MonoSpline::fit(&[1.0, 2.0, 4.0], &[1.0, 3.0, 4.0]).unwrap();
        let (m0, m2) = (s.slopes()[0], s.slopes()[2]);
        assert!((s.eval(-9.0) - (1.0 + m0 * -10.0)).abs() < 1e-12);
        assert!((s.eval(14.0) - (4.0 + m2 * 10.0)).abs() < 1e-12);
        // derivative is continuous at the end knots
        let h = 1e-6;
        assert!(((s.eval(4.0 + h) - s.eval(4.0)) / h - (s.eval(4.0) - s.eval(4.0 - h)) / h).abs() < 1e-4);
        assert_eq!(s.eval(f64::INFINITY), f64::INFINITY);
        assert!(s.eval(f64::NAN).is_nan());
        let flat = MonoSpline::fit(&[0.0, 1.0, 2.0], &[5.0, 5.0, 5.0]).unwrap();
        assert_eq!(flat.eval(f64::NEG_INFINITY), 5.0);
    }

    #[test]
    fn spline_collapses_tied_knots_and_rejects_degenerate_input() {
        let s = MonoSpline::fit(&[0.0, 1.0, 1.0, 2.0], &[0.0, 1.0, 3.0, 4.0]).unwrap();
        assert_eq!(s.knots_x(), &[0.0, 1.0, 2.0]);
        assert_eq!(s.knots_y(), &[0.0, 2.0, 4.0]);
        assert!(MonoSpline::fit(&[1.0, 1.0], &[0.0, 5.0]).is_err());
        assert!(MonoSpline::fit(&[0.0, f64::NAN], &[0.0, 1.0]).is_err());
        assert!(MonoSpline::fit(&[0.0, 1.0], &[0.0]).is_err());
        assert!(MonoSpline::from_parts(vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, 1.0]).is_err());
    }

    #[test]
    fn steep_data_is_restricted_to_the_monotone_circle() {
        let s = MonoSpline::fit(&[0.0, 1.0, 1.01, 2.0], &[0.0, 0.0, 5.0, 5.0]).unwrap();
        let d = 5.0 / 0.01;
        let (a, b) = (s.slopes()[1] / d, s.slopes()[2] / d);
        assert!(a * a + b * b <= 9.0 + 1e-9);
        let mut prev = f64::NEG_INFINITY;
        for i in 0..=20_000 {
            let e = s.eval(-0.5 + 3.0 * i as f64 / 20_000.0);
            assert!(e >= prev - 1e-12 && (-1e-12..=5.0 + 1e-12).contains(&e));
            prev = e;
        }
    }

    #[test]
    fn identity_when_min_cells_not_met_and_it_is_reported() {
        let mut rng = Rng::new(3);
        let mut big_a = sample(&mut rng, 500, |x| x);
        let mut big_b = sample(&mut rng, 500, |x| 0.8 * x + 0.3);
        let mut labels_a = vec![0u32; 500];
        let mut labels_b = vec![0u32; 500];
        // cluster 1: 30 events in batch b only
        big_a.extend(sample(&mut rng, 200, |x| x + 3.0));
        labels_a.extend(vec![1u32; 200]);
        big_b.extend(sample(&mut rng, 30, |x| x + 3.5));
        labels_b.extend(vec![1u32; 30]);
        let data = vec![
            BatchData { batch_id: "A".into(), values: vec![big_a], cluster_labels: Some(labels_a) },
            BatchData { batch_id: "B".into(), values: vec![big_b.clone()], cluster_labels: Some(labels_b) },
        ];
        let m = NormModel::train(&data, &NormOptions::default()).unwrap();
        assert!(m.fallbacks.iter().any(|f| f.batch_id == "B" && f.cluster == 1 && f.channel.is_none() && f.reason.contains("30 training events")));
        let v = [1.0, 4.0, 5.5];
        assert_eq!(m.apply("B", 0, 1, &v).unwrap(), v.to_vec());
        assert_ne!(m.apply("B", 0, 0, &v).unwrap(), v.to_vec());
        // goal for cluster 1 came from batch A alone (B excluded from the mean), so A maps onto itself
        let a1 = m.apply("A", 0, 1, &[5.0]).unwrap()[0];
        assert!((a1 - 5.0).abs() < 0.05, "{a1}");
        assert!(m.apply("C", 0, 0, &v).is_err());
        assert!(m.apply("A", 3, 0, &v).is_err());
        assert!(m.apply("A", 0, 9, &v).is_err());
        let ap = m.apply_events("B", 0, Some(&[0, 1, 9]), &v).unwrap();
        assert_eq!(ap.unchanged_events, 2);
        assert!(ap.notes.iter().any(|n| n.contains("cluster 9")));
    }

    #[test]
    fn tied_quantiles_keep_a_valid_monotone_map() {
        // 70% of events sit on exactly 0 (a common floor in transformed data)
        let mut rng = Rng::new(5);
        let mk = |rng: &mut Rng, shift: f64| -> Vec<f64> {
            (0..2000).map(|i| if i % 10 < 7 { 0.0 } else { (shift + 3.0 + normal(rng)).max(0.0) }).collect()
        };
        let a = mk(&mut rng, 0.0);
        let b = mk(&mut rng, 0.7);
        let data = vec![
            BatchData { batch_id: "a".into(), values: vec![a], cluster_labels: None },
            BatchData { batch_id: "b".into(), values: vec![b.clone()], cluster_labels: None },
        ];
        let m = NormModel::train(&data, &NormOptions::default()).unwrap();
        let ChannelMap::Spline(s) = &m.maps.iter().find(|x| x.batch_id == "b").unwrap().map else { panic!("expected a spline") };
        assert!(s.knots_x().len() < 99, "tied quantiles should collapse");
        assert!(s.knots_x().windows(2).all(|w| w[1] > w[0]));
        let out = m.apply("b", 0, 0, &b).unwrap();
        let mut pairs: Vec<(f64, f64)> = b.iter().copied().zip(out).collect();
        pairs.sort_by(|p, q| p.0.total_cmp(&q.0));
        assert!(pairs.windows(2).all(|w| w[1].1 >= w[0].1 - 1e-12), "order of events changed");
    }

    #[test]
    fn two_clusters_with_different_warps_are_aligned_on_an_independent_replicate() {
        let mut rng = Rng::new(11);
        let f1 = |x: f64| 0.8 * x + 0.3;
        let f2 = |x: f64| x + 0.1 * x * x;
        let build = |rng: &mut Rng, batch: usize, n: usize| -> (Vec<f64>, Vec<u32>) {
            let mut v = Vec::new();
            let mut l = Vec::new();
            for i in 0..n {
                let cl = (i % 2) as u32;
                let base = if cl == 0 { 1.5 + 0.5 * normal(rng) } else { 4.0 + 0.6 * normal(rng) };
                let warped = match (batch, cl) {
                    (0, _) => base,
                    (1, 0) => f1(base),
                    (1, _) => f2(base),
                    _ => base + 0.4,
                };
                v.push(warped);
                l.push(cl);
            }
            (v, l)
        };
        let mut train = Vec::new();
        let mut test = Vec::new();
        for b in 0..3 {
            let (v, l) = build(&mut rng, b, 60_000);
            train.push(BatchData { batch_id: format!("b{b}"), values: vec![v], cluster_labels: Some(l) });
            test.push(build(&mut rng, b, 60_000));
        }
        let m = NormModel::train(&train, &NormOptions::default()).unwrap();
        assert!(m.fallbacks.is_empty());
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut q_after: Vec<Vec<f64>> = Vec::new();
        for (b, (v, l)) in test.iter().enumerate() {
            let id = format!("b{b}");
            let out = m.apply_events(&id, 0, Some(l), v).unwrap();
            assert_eq!(out.unchanged_events, 0);
            for cl in 0..2u32 {
                let s = sorted_finite(out.values.iter().zip(l).filter(|p| *p.1 == cl).map(|p| *p.0));
                q_after.push(quantiles_sorted(&s, &[0.05, 0.25, 0.5, 0.75, 0.95]));
            }
            before.push((id.clone(), vec![v.clone()]));
            after.push((id, vec![out.values]));
        }
        for cl in 0..2 {
            for k in 0..5 {
                let vals: Vec<f64> = (0..3).map(|b| q_after[b * 2 + cl][k]).collect();
                let spread = vals.iter().cloned().fold(f64::MIN, f64::max) - vals.iter().cloned().fold(f64::MAX, f64::min);
                assert!(spread < 0.05, "cluster {cl} quantile {k}: {vals:?}");
            }
        }
        let r = emd_before_after(&before, &after, &EmdOptions::default()).unwrap();
        let red = r.mean_reduction_pct.unwrap();
        assert!(red > 80.0, "EMD reduction {red}%: {:?}", r.channels);
    }

    #[test]
    fn identical_batches_give_identity_maps() {
        let mut rng = Rng::new(2);
        let v = sample(&mut rng, 1000, |x| x);
        let data: Vec<BatchData> =
            (0..3).map(|b| BatchData { batch_id: format!("{b}"), values: vec![v.clone()], cluster_labels: None }).collect();
        let m = NormModel::train(&data, &NormOptions::default()).unwrap();
        let out = m.apply("1", 0, 0, &v).unwrap();
        for (a, b) in v.iter().zip(&out) {
            assert!((a - b).abs() < 1e-12);
        }
    }

    #[test]
    fn goal_batch_fixed_goal_limits_and_json_round_trip() {
        let mut rng = Rng::new(9);
        let a = sample(&mut rng, 1000, |x| x);
        let b = sample(&mut rng, 1000, |x| 1.2 * x + 0.5);
        let data = vec![
            BatchData { batch_id: "ref".into(), values: vec![a.clone()], cluster_labels: None },
            BatchData { batch_id: "other".into(), values: vec![b.clone()], cluster_labels: None },
        ];
        let opts = NormOptions { goal: Goal::Batch("ref".into()), limits: vec![-10.0, 20.0], ..Default::default() };
        let m = NormModel::train(&data, &opts).unwrap();
        // the reference batch maps onto itself at its quantile knots
        let ma = m.maps.iter().find(|x| x.batch_id == "ref").unwrap();
        let back = m.apply("ref", 0, 0, &ma.quantiles).unwrap();
        for (p, q) in back.iter().zip(&ma.quantiles) {
            assert!((p - q).abs() < 1e-9);
        }
        // limits are fixed points
        assert!((m.apply("other", 0, 0, &[-10.0, 20.0]).unwrap()[0] + 10.0).abs() < 1e-12);
        let j = m.to_json();
        let m2 = NormModel::from_json(&Json::parse(&j.write()).unwrap()).unwrap();
        assert_eq!(m, m2);
        // a later cohort aligned to the same goal
        let fixed = NormOptions { goal: Goal::Fixed(m.goals.clone()), ..Default::default() };
        let later = vec![BatchData { batch_id: "new".into(), values: vec![sample(&mut rng, 1000, |x| x - 0.7)], cluster_labels: None }];
        let m3 = NormModel::train(&later, &fixed).unwrap();
        let q_new = &m3.maps[0].quantiles;
        let mapped = m3.apply("new", 0, 0, q_new).unwrap();
        for (p, g) in mapped.iter().zip(&m.goals[0].quantiles) {
            assert!((p - g).abs() < 1e-9);
        }
        assert!(NormModel::train(&data, &NormOptions { goal: Goal::Batch("missing".into()), ..Default::default() }).is_err());
        // limits inside the data would reverse it: dropped with a note
        let inside = NormOptions { limits: vec![2.5], goal: Goal::Batch("ref".into()), ..Default::default() };
        let m4 = NormModel::train(&data, &inside).unwrap();
        assert!(m4.notes.iter().any(|n| n.contains("limit points were dropped for 1 map")), "{:?}", m4.notes);
    }

    #[test]
    fn infinite_inputs_are_clamped_and_bad_input_is_an_error() {
        let mut rng = Rng::new(4);
        let data = vec![
            BatchData { batch_id: "a".into(), values: vec![sample(&mut rng, 300, |x| x)], cluster_labels: None },
            BatchData { batch_id: "b".into(), values: vec![sample(&mut rng, 300, |x| x + 1.0)], cluster_labels: None },
        ];
        let m = NormModel::train(&data, &NormOptions::default()).unwrap();
        let out = m.apply("b", 0, 0, &[1.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 3.0]).unwrap();
        let big = out[0].abs().max(out[4].abs());
        assert_eq!(out[1], big);
        assert_eq!(out[2], -big);
        assert!(out[3].is_nan());
        assert!(NormModel::train(&[], &NormOptions::default()).is_err());
        let ragged = vec![BatchData { batch_id: "a".into(), values: vec![vec![1.0, 2.0], vec![1.0]], cluster_labels: None }];
        assert!(NormModel::train(&ragged, &NormOptions::default()).is_err());
        let mixed = vec![
            BatchData { batch_id: "a".into(), values: vec![vec![1.0]], cluster_labels: Some(vec![0]) },
            BatchData { batch_id: "b".into(), values: vec![vec![1.0]], cluster_labels: None },
        ];
        assert!(NormModel::train(&mixed, &NormOptions::default()).is_err());
    }

    #[test]
    fn all_files_design_pools_downsampled_files_and_warns() {
        let mut rng = Rng::new(8);
        let mut data = Vec::new();
        for b in 0..2 {
            for _f in 0..3 {
                data.push(BatchData { batch_id: format!("B{b}"), values: vec![sample(&mut rng, 5000, |x| x + b as f64)], cluster_labels: None });
            }
        }
        let opts = NormOptions { design: Design::AllFiles, cells_per_file: Some(1000), ..Default::default() };
        let m = NormModel::train(&data, &opts).unwrap();
        assert_eq!(m.maps[0].n_cells, 3000);
        assert!(m.notes.iter().any(|n| n.contains("same biological make-up")));
        let again = NormModel::train(&data, &opts).unwrap();
        assert_eq!(m, again, "seeded downsampling must be reproducible");
    }

    #[test]
    fn emd_self_zero_one_bin_shift_one() {
        // values at bin centres, so float rounding cannot move one across an edge
        let a: Vec<f64> = (0..100).map(|i| i as f64 * 0.1 + 0.05).collect();
        let b: Vec<f64> = (1..101).map(|i| i as f64 * 0.1 + 0.05).collect();
        assert_eq!(emd_bins(&a, &a, 0.1, None).unwrap(), 0.0);
        assert!((emd_bins(&a, &b, 0.1, Some((0.0, 20.0))).unwrap() - 1.0).abs() < 1e-12);
        assert!((emd_bins(&a, &b, 0.1, Some((-100.0, 100.0))).unwrap() - 1.0).abs() < 1e-12);
        assert!((wasserstein_1d(&a, &b).unwrap() - 0.1).abs() < 1e-12);
        assert!(wasserstein_1d(&[], &a).is_err());
        assert!(emd_bins(&a, &b, 0.0, None).is_err());
    }

    #[test]
    fn test_cv_warns_when_cluster_shares_vary() {
        let stable: Vec<(String, Vec<u32>)> = (0..4).map(|f| (format!("f{f}"), (0..1000).map(|i| (i % 3) as u32).collect())).collect();
        let r = test_cv(&stable, 1.5).unwrap();
        assert!(!r.warning && r.max_cv.unwrap() < 1e-12);
        // cluster 2 exists in one file only: confounded with batch
        let mut conf = stable.clone();
        for f in conf.iter_mut().skip(1) {
            for l in f.1.iter_mut() {
                if *l == 2 {
                    *l = 0;
                }
            }
        }
        let r = test_cv(&conf, 1.5).unwrap();
        assert!(r.warning, "{:?}", r.clusters);
        assert!((r.clusters[2].cv.unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn marker_flags_only_the_shifted_batch() {
        // The same control in every batch (identical events), with the positive peak of batch 6 shifted:
        // Tukey fences on independent noise would flag chance batches, which is the method, not a bug.
        let mut rng = Rng::new(21);
        let base: Vec<f64> = (0..4000).map(|i| if i % 20 < 11 { 0.5 + 0.3 * normal(&mut rng) } else { 3.0 + 0.3 * normal(&mut rng) }).collect();
        let samples: Vec<ControlSample> = (0..10)
            .map(|b| {
                let shift = if b == 6 { 1.0 } else { 0.0 };
                let v: Vec<f64> = base.iter().map(|&x| if x >= 1.8 { x + shift } else { x }).collect();
                ControlSample { batch_id: format!("b{b}"), control_id: "ctl".into(), values: vec![v] }
            })
            .collect();
        let r = marker_flags(&samples, &[Some(1.8)], &BatchFlagOptions::default()).unwrap();
        assert!(!r.flags.is_empty());
        assert!(r.flags.iter().all(|f| f.batch_id == "b6"), "{:?}", r.flags);
        assert!(r.flags.iter().any(|f| f.metric == "+MFI"));
        let same: Vec<ControlSample> = (0..6).map(|b| ControlSample { batch_id: format!("b{b}"), control_id: "c".into(), values: vec![vec![1.0; 200]] }).collect();
        let r = marker_flags(&same, &[None], &BatchFlagOptions::default()).unwrap();
        assert!(r.flags.is_empty());
        let e = emd_flags(&same, &BatchFlagOptions::default()).unwrap();
        assert!(e.flags.is_empty());
    }

    #[test]
    fn emd_flag_marks_the_far_batch() {
        let mut rng = Rng::new(31);
        let samples: Vec<ControlSample> = (0..5)
            .map(|b| {
                let shift = if b == 2 { 1.0 } else { 0.0 };
                ControlSample { batch_id: format!("b{b}"), control_id: "c".into(), values: vec![sample(&mut rng, 3000, |x| x + shift)] }
            })
            .collect();
        let r = emd_flags(&samples, &BatchFlagOptions::default()).unwrap();
        assert_eq!(r.flags.len(), 1, "{:?}", r.flags);
        assert_eq!(r.flags[0].batch_id, "b2");
    }

    #[test]
    fn doubled_cluster_share_is_flagged() {
        // four batches; batch b3 contributes twice its share of cluster 1 events... and more
        let mk = |b: usize| -> LabeledSample {
            let labels: Vec<u32> = (0..1000).map(|i| if b == 3 { if i < 600 { 1 } else { 0 } } else if i < 100 { 1 } else { 0 }).collect();
            LabeledSample { batch_id: format!("b{b}"), control_id: "c".into(), labels }
        };
        let r = cluster_share_flags(&(0..4).map(mk).collect::<Vec<_>>(), &BatchFlagOptions::default()).unwrap();
        assert!(r.flags.iter().any(|f| f.batch_id == "b3" && f.cluster == Some(1) && f.control_id.is_none()), "{:?}", r.flags);
        assert!(r.flags.iter().all(|f| f.batch_id == "b3"));
        let even: Vec<LabeledSample> =
            (0..4).map(|b| LabeledSample { batch_id: format!("b{b}"), control_id: "c".into(), labels: (0..1000).map(|i| (i % 4) as u32).collect() }).collect();
        assert!(cluster_share_flags(&even, &BatchFlagOptions::default()).unwrap().flags.is_empty());
    }
}
