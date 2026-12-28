//! DeCAFS: abrupt changes in a series that also wanders (Romano, Rigaill, Runge and Fearnhead, J Am Stat Assoc
//! 2022;117:2147; arXiv:2005.01379), written from the paper.
//!
//! The model: y_t = mu_t + e_t. The level mu_t walks at random, with steps of variance `sd_eta`^2, and now and then jumps;
//! the noise is autocorrelated, e_t = phi e_(t-1) + v_t with v_t of variance `sd_nu`^2. With lambda = 1 / sd_eta^2,
//! gamma = 1 / sd_nu^2 and a penalty beta for a jump, the changes minimise (paper, eq. 4)
//!
//! (1 - phi^2) gamma (y_1 - mu_1)^2 + sum over t of min(lambda (mu_t - mu_(t-1))^2, beta)
//!     + gamma ((y_t - mu_t) - phi (y_(t-1) - mu_(t-1)))^2
//!
//! The minimum is exact. The cost of the best past that ends at level mu is the lowest of a few parabolas; a step of
//! the recursion (eq. 5) turns every parabola into two, one going on and one after a jump (the infimal convolutions of
//! Proposition 2), and those that are nowhere the lowest are dropped.
//!
//! The grid of phi and the 15 lags are those of the authors' R package DeCAFS 3.3.5, and so are the results
//! (`tests/decafs_reference.rs`), but for a noise estimated as exactly 0, by which the package divides: here it is at
//! least a thousandth of the drift's.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub sd_eta: f64,
    pub sd_nu: f64,
    pub phi: f64,
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) }
}

/// The three settings from the series itself (paper, section 4): the variance of y_(t+k) - y_t is
/// k sd_eta^2 + 2 (1 - phi^k) / (1 - phi^2) sd_nu^2; it is measured by the median absolute deviation, which a few jumps
/// do not move, for k = 1 ..= `lags`, and fitted by least squares for every phi of 0, 0.01 .. 0.99.
pub fn estimate(y: &[f64], lags: usize) -> Option<Params> {
    let n = y.len();
    let lags = lags.min(n.saturating_sub(2));
    if lags < 3 || y.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let v: Vec<f64> = (1..=lags)
        .map(|k| {
            let mut z: Vec<f64> = (0..n - k).map(|t| y[t + k] - y[t]).collect();
            let m = median(&mut z);
            z.iter_mut().for_each(|a| *a = (*a - m).abs());
            (1.4826 * median(&mut z)).powi(2)
        })
        .collect();
    let mut best: Option<(f64, Params)> = None;
    for step in 0..100 {
        let phi = step as f64 / 100.0;
        let nu: Vec<f64> = (1..=lags).map(|k| 2.0 * (1.0 - phi.powi(k as i32)) / (1.0 - phi * phi)).collect();
        let (mut kk, mut kn, mut nn, mut kv, mut nv) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, (&a, &v)) in nu.iter().zip(&v).enumerate() {
            let k = (i + 1) as f64;
            kk += k * k;
            kn += k * a;
            nn += a * a;
            kv += k * v;
            nv += a * v;
        }
        let det = kk * nn - kn * kn;
        let (mut eta, mut noise) = ((nn * kv - kn * nv) / det, (kk * nv - kn * kv) / det);
        if !(det > 0.0) || eta < 0.0 {
            (eta, noise) = (0.0, nv / nn);
        } else if noise < 0.0 {
            (eta, noise) = (kv / kk, 0.0);
        }
        let cost: f64 = nu.iter().zip(&v).enumerate().map(|(i, (a, v))| ((i + 1) as f64 * eta + a * noise - v).powi(2)).sum();
        if cost.is_finite() && best.is_none_or(|b| cost < b.0) {
            best = Some((cost, Params { sd_eta: eta.sqrt(), sd_nu: noise.sqrt(), phi }));
        }
    }
    best.map(|b| b.1).filter(|p| p.sd_eta + p.sd_nu > 0.0)
}

/// a m^2 + b m + c
type Parabola = [f64; 3];

fn at(q: &Parabola, m: f64) -> f64 {
    (q[0] * m + q[1]) * m + q[2]
}

fn plus(q: &Parabola, r: &Parabola) -> Parabola {
    [q[0] + r[0], q[1] + r[1], q[2] + r[2]]
}

/// w (m - centre)^2
fn bowl(w: f64, centre: f64) -> Parabola {
    [w, -2.0 * w * centre, w * centre * centre]
}

/// min over u of q(u) + w (u - m)^2, as a parabola in m; an endless w keeps q.
fn carried(q: &Parabola, w: f64) -> Parabola {
    if w.is_infinite() {
        return *q;
    }
    let s = q[0] + w;
    [q[0] * w / s, q[1] * w / s, q[2] - q[1] * q[1] / (4.0 * s)]
}

/// Those that are the lowest somewhere, from left to right.
fn lowest(qs: &[Parabola]) -> Vec<Parabola> {
    // far to the left the smallest a wins, then the largest b, then the smallest c
    let Some(mut now) = qs.iter().copied().reduce(|p, q| if (q[0], -q[1], q[2]) < (p[0], -p[1], p[2]) { q } else { p }) else { return Vec::new() };
    let mut out = vec![now];
    let mut from = f64::NEG_INFINITY;
    while out.len() <= 2 * qs.len() {
        // the first place to the right of `from` where another goes below this one
        let mut next: Option<(f64, Parabola)> = None;
        for q in qs {
            let (a, b, c) = (q[0] - now[0], q[1] - now[1], q[2] - now[2]);
            // q - now turns negative where its slope is negative
            let x = if a == 0.0 {
                if b < 0.0 { -c / b } else { continue }
            } else {
                let disc = b * b - 4.0 * a * c;
                if disc <= 0.0 {
                    continue;
                }
                // the root with slope 2 a x + b = -sqrt(disc)
                let r = disc.sqrt();
                if b > 0.0 && a > 0.0 || b > 0.0 && a < 0.0 { (-b - r) / (2.0 * a) } else { 2.0 * c / (-b + r) }
            };
            if x > from && next.is_none_or(|n| x < n.0 || (x == n.0 && (q[0], q[1]) < (n.1[0], n.1[1]))) {
                next = Some((x, *q));
            }
        }
        let Some((x, q)) = next else { break };
        out.push(q);
        (now, from) = (q, x);
    }
    out
}

/// The positions of the changes: `t` means that `y[t]` is the first value after one.
pub fn changes(y: &[f64], p: &Params, beta: f64) -> Vec<usize> {
    let n = y.len();
    if n < 2 {
        return Vec::new();
    }
    // noise of nearly nothing: a level that follows every value
    let nu = p.sd_nu.max(1e-3 * p.sd_eta).max(f64::MIN_POSITIVE.sqrt());
    let (lambda, gamma, phi) = (1.0 / (p.sd_eta * p.sd_eta), 1.0 / (nu * nu), p.phi);
    // costs up to y[t], as parabolas of the level there
    let mut q: Vec<Vec<Parabola>> = vec![vec![bowl((1.0 - phi * phi) * gamma, y[0])]];
    for t in 1..n {
        let z = y[t] - phi * y[t - 1];
        let less = bowl(-gamma * phi * (1.0 - phi), z / (1.0 - phi));
        let fit = bowl(gamma * (1.0 - phi), z / (1.0 - phi));
        let mut new = Vec::with_capacity(2 * q[t - 1].len());
        for a in &q[t - 1] {
            let a = plus(a, &less);
            new.push(plus(&carried(&a, gamma * phi + lambda), &fit));
            let mut jump = plus(&carried(&a, gamma * phi), &fit);
            jump[2] += beta;
            new.push(jump);
        }
        q.push(lowest(&new));
    }
    let least = |qs: &[Parabola]| qs.iter().filter(|q| q[0] > 0.0).map(|q| (-q[1] / (2.0 * q[0]), at(q, -q[1] / (2.0 * q[0])))).min_by(|a, b| a.1.total_cmp(&b.1));
    let Some((mut level, _)) = least(&q[n - 1]) else { return Vec::new() };
    let mut out = Vec::new();
    for t in (0..n - 1).rev() {
        // the level before, given the one after: gone on from, or left by a jump
        let noise: Parabola = {
            let z = y[t + 1] - level - phi * y[t];
            [gamma * phi * phi, 2.0 * gamma * phi * z, gamma * z * z]
        };
        let with: Vec<Parabola> = q[t].iter().map(|a| plus(a, &noise)).collect();
        let jumped = least(&with).map(|(m, c)| (m, c + beta));
        let on = if lambda.is_infinite() {
            Some((level, with.iter().map(|a| at(a, level)).fold(f64::INFINITY, f64::min)))
        } else {
            least(&with.iter().map(|a| plus(a, &bowl(lambda, level))).collect::<Vec<_>>())
        };
        level = match (on, jumped) {
            (Some(on), Some(jumped)) if jumped.1 < on.1 => {
                out.push(t + 1);
                jumped.0
            }
            (Some(on), _) => on.0,
            (None, Some(jumped)) => jumped.0,
            (None, None) => level,
        };
    }
    out.reverse();
    out
}

/// The changes of a series with its own settings and the penalty 2 ln n, the authors' default.
pub fn decafs(y: &[f64]) -> Option<Vec<usize>> {
    let p = estimate(y, 15)?;
    Some(changes(y, &p, 2.0 * (y.len() as f64).ln()))
}
