//! Hyperlog data scale: Bagwell, "Hyperlog - a flexible log-like transform for negative, zero, and positive valued
//! data", Cytometry A 64(1):34-42 (2005), in the parameterisation of the Gating-ML 2.0 standard (ISAC, 2013;
//! section "Hyperlog", `hyperlog(x, T, W, M, A) = root(EH(y, T, W, M, A) - x)`).
//!
//! Like Logicle the scale is defined by its **inverse**, here Bagwell's EH function, which is linear near zero and
//! exponential at the top (a log scale there):
//!
//! ```text
//! EH(y) = a e^{b y} + c y - f                      for y >= x1  (x1 is where EH = 0)
//! EH(y) = -EH(2 x1 - y)                            for y <  x1  (Bagwell's negative branch, mirrored)
//! w = W / (M + A),  x2 = A / (M + A),  x1 = x2 + w,  x0 = x2 + 2w,  b = (M + A) ln 10,
//! e0 = e^{b x0},  ca = e0 / w,  fa = e^{b x1} + ca x1,  a = T / (e^b + ca - fa),  c = ca a,  f = fa a
//! ```
//!
//! Gating-ML writes only the first line; Bagwell's EH (eq. 1 of the paper) is antisymmetric, negative values being
//! the mirror image of positive ones, and the reference implementation every Gating-ML consumer uses (flowutils,
//! through FlowKit) mirrors in the same way, so this does too. `rust/tools/gen_hyperlog_reference.py` writes the
//! flowutils values the tests compare against. The constants above make `EH(1) = T` (top of scale at 1) and
//! `EH(x1) = 0`; the slope at the zero point is set by `W` exactly as Logicle's linear width.
//!
//! The forward map (data -> scale) is solved by bracketed Newton on the strictly increasing EH, to ~1e-15 relative.

use crate::transforms::Transform;

const LN10: f64 = std::f64::consts::LN_10;
/// Beyond this scale coordinate EH overflows `f64` anyway.
const Y_MAX: f64 = 50.0;

#[derive(Debug, Clone)]
pub struct Hyperlog {
    a: f64,
    b: f64,
    c: f64,
    f: f64,
    x1: f64,
}

impl Hyperlog {
    /// `t` top of scale (> 0), `w` decades in the near-linear region (0 < W <= M/2), `m` decades of the log part
    /// (> 0), `a` extra negative decades (-W <= A <= M - 2W). The Gating-ML 2.0 constraints, checked.
    pub fn new(t: f64, w: f64, m: f64, a: f64) -> Result<Hyperlog, String> {
        if ![t, w, m, a].iter().all(|v| v.is_finite()) || !(t > 0.0 && m > 0.0 && w > 0.0) {
            return Err(format!("invalid hyperlog parameters T={t} W={w} M={m} A={a} (T, M and W must be positive)"));
        }
        if 2.0 * w > m {
            return Err(format!("hyperlog width W={w} too large: needs W <= M/2 ({})", m / 2.0));
        }
        if a < -w || a > m - 2.0 * w {
            return Err(format!("hyperlog A={a} out of range: needs -W <= A <= M - 2W ({} .. {})", -w, m - 2.0 * w));
        }
        let w_ = w / (m + a);
        let x2 = a / (m + a);
        let x1 = x2 + w_;
        let x0 = x2 + 2.0 * w_;
        let b = (m + a) * LN10;
        let e0 = (b * x0).exp();
        let ca = e0 / w_;
        let fa = (b * x1).exp() + ca * x1;
        let aa = t / (b.exp() + ca - fa);
        Ok(Hyperlog { a: aa, b, c: ca * aa, f: fa * aa, x1 })
    }

    /// EH for `y >= x1`.
    #[inline]
    fn eh_pos(&self, y: f64) -> f64 {
        self.a * (self.b * y).exp() + self.c * y - self.f
    }

    /// Scale coordinate -> raw data (closed form).
    pub fn inverse(&self, y: f64) -> f64 {
        if y < self.x1 {
            -self.eh_pos(2.0 * self.x1 - y)
        } else {
            self.eh_pos(y)
        }
    }

    /// Raw data -> scale coordinate. NaN stays NaN; infinities pass through.
    pub fn scale(&self, value: f64) -> f64 {
        if !value.is_finite() {
            return value;
        }
        if value < 0.0 {
            2.0 * self.x1 - self.scale_pos(-value)
        } else {
            self.scale_pos(value)
        }
    }

    /// The scale coordinate of data value 0.
    pub fn zero_point(&self) -> f64 {
        self.x1
    }

    /// Solve `eh_pos(y) = v` for `y >= x1`, `v >= 0`.
    fn scale_pos(&self, v: f64) -> f64 {
        if v == 0.0 {
            return self.x1;
        }
        let (mut lo, mut hi) = (self.x1, self.x1 + 1.0);
        while self.eh_pos(hi) < v {
            lo = hi;
            hi += 1.0;
            if hi >= Y_MAX {
                return Y_MAX;
            }
        }
        let mut y = 0.5 * (lo + hi);
        for _ in 0..200 {
            let fy = self.eh_pos(y) - v;
            if fy > 0.0 {
                hi = y;
            } else {
                lo = y;
            }
            let df = self.a * self.b * (self.b * y).exp() + self.c;
            let mut next = y - fy / df;
            if !(next > lo && next < hi) {
                next = 0.5 * (lo + hi); // Newton left the bracket: bisect
            }
            if (next - y).abs() <= 1e-15 * y.abs().max(1.0) {
                return next;
            }
            y = next;
        }
        y
    }
}

impl Transform for Hyperlog {
    fn forward(&self, x: f64) -> f64 {
        self.scale(x)
    }
    fn inverse(&self, y: f64) -> f64 {
        Hyperlog::inverse(self, y)
    }
    fn name(&self) -> &'static str {
        "hyperlog"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defining_points_top_of_scale_at_one_and_zero_at_x1() {
        for (t, w, m, a) in [(262144.0, 0.5, 4.5, 0.0), (10000.0, 1.0, 4.0, 0.5), (1000.0, 0.25, 3.0, -0.2), (262144.0, 0.5, 4.5, 1.0)] {
            let h = Hyperlog::new(t, w, m, a).unwrap();
            assert!((h.inverse(1.0) - t).abs() <= 1e-9 * t, "EH(1) = T for {t},{w},{m},{a}");
            assert!(h.inverse(h.zero_point()).abs() < 1e-9, "EH(x1) = 0");
            assert!((h.scale(t) - 1.0).abs() < 1e-12);
            assert_eq!(h.scale(0.0), h.zero_point());
            // x1 = (A + W) / (M + A)
            assert!((h.zero_point() - (a + w) / (m + a)).abs() < 1e-15);
        }
    }

    #[test]
    fn round_trips_both_ways_and_is_antisymmetric_about_zero() {
        let h = Hyperlog::new(262144.0, 0.5, 4.5, 0.0).unwrap();
        for x in [-1e5, -5000.0, -37.5, -1.0, -1e-3, 0.0, 1e-3, 1.0, 12.0, 999.0, 5e4, 262144.0, 1e6] {
            let y = h.scale(x);
            assert!((h.inverse(y) - x).abs() <= 1e-9 * x.abs().max(1.0), "x {x}: {}", h.inverse(y));
            assert!((h.scale(-x) - (2.0 * h.zero_point() - y)).abs() < 1e-12, "mirror at {x}");
        }
        for y in [-0.5, -0.1, 0.0, 0.05, 0.3, 0.8, 1.0, 1.3] {
            assert!((h.scale(h.inverse(y)) - y).abs() < 1e-12, "y {y}");
        }
        assert!(h.scale(f64::NAN).is_nan());
    }

    #[test]
    fn strictly_increasing_and_nearly_linear_near_zero() {
        let h = Hyperlog::new(262144.0, 0.5, 4.5, 0.0).unwrap();
        let mut last = f64::NEG_INFINITY;
        for k in -400..=400 {
            let x = (k as f64 / 40.0).sinh() * 100.0;
            let y = h.scale(x);
            assert!(y > last, "not increasing at {x}");
            last = y;
        }
        // near zero the step per unit of data is constant (linear region): compare the slope at 0 and at +/-1
        let s = |x: f64| (h.scale(x + 0.01) - h.scale(x - 0.01)) / 0.02;
        assert!((s(1.0) / s(0.0) - 1.0).abs() < 1e-2 && (s(-1.0) / s(0.0) - 1.0).abs() < 1e-2);
        // while a decade higher up the slope has fallen by orders of magnitude
        assert!(s(10_000.0) / s(0.0) < 0.05);
        // at the top it is a log scale: one decade takes 1/M of the axis
        assert!(((h.scale(262144.0) - h.scale(26214.4)) - 1.0 / 4.5).abs() < 5e-3);
    }

    #[test]
    fn gating_ml_parameter_limits_are_enforced() {
        assert!(Hyperlog::new(0.0, 0.5, 4.5, 0.0).is_err());
        assert!(Hyperlog::new(262144.0, 0.0, 4.5, 0.0).is_err(), "W must be positive");
        assert!(Hyperlog::new(262144.0, 3.0, 4.5, 0.0).is_err(), "W <= M/2");
        assert!(Hyperlog::new(262144.0, 0.5, 4.5, -0.6).is_err(), "A >= -W");
        assert!(Hyperlog::new(262144.0, 0.5, 4.5, 3.6).is_err(), "A <= M - 2W");
        assert!(Hyperlog::new(262144.0, 0.5, 4.5, 3.5).is_ok());
        assert!(Hyperlog::new(f64::NAN, 0.5, 4.5, 0.0).is_err());
    }
}
