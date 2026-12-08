//! The stock tone curve (wts-re spec render-frame.md 2.7, the curve builder): three segments in
//! log2 units, built from the climate keyframe's `contrast` and `shoulder_length`.
//!
//! Inputs fixed by the spec: anchor 0.18 (not `target_gray`, which only scales the exposure),
//! white input 11.52, display black floor 6.25e-6 (the stock display-black setting is -1, so the
//! floor applies), white output 1.0 (W = 0), no SDR gray offset. The middle is a line of slope
//! `2^contrast` through the anchor; the toe and the shoulder are power curves whose exponents
//! make their slope equal the middle's where they join.

/// Anchor (gray input), white input and display black floor of the stock builder.
const ANCHOR: f32 = 0.18;
const WHITE_IN: f32 = 11.52;
const BLACK_FLOOR: f32 = 6.25e-6;
/// Output white level, log2 (display white 1.0).
const W: f32 = 0.0;

/// One built curve. `x` is log2 of the exposed luminance, `y` log2 of the shown one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneCurve {
    /// Toe start, toe/middle break, middle/shoulder break, shoulder end (input).
    pub xt: f32,
    pub xb: f32,
    pub xs: f32,
    pub xe: f32,
    /// Black level and the outputs at the two breaks.
    pub b: f32,
    pub yb: f32,
    pub ys: f32,
    /// Middle slope, toe exponent, shoulder exponent (0: that segment is the middle line).
    pub s: f32,
    pub et: f32,
    pub es: f32,
}

impl ToneCurve {
    /// The curve of the stock day capture (contrast 0.3076, shoulder_length 1.2834): the fixed
    /// 1:00 pm frame without a clock.
    pub fn day() -> Self {
        Self::build(1.2376f32.log2(), 1.2834)
    }

    /// The builder (spec 2.7): `contrast` c and `shoulder_length` S, already mixed by sun elevation.
    pub fn build(contrast: f32, shoulder: f32) -> Self {
        let s = contrast.exp2();
        let b = BLACK_FLOOR.log2();
        let xg = ANCHOR.log2();
        let yg = xg.min(W);
        let yb = (b + 5.0).min(yg);
        let ys = (W - shoulder).max(yg);
        let xb = xg + (yb - yg) / s;
        let xs = xg + (ys - yg) / s;
        let xt = (xg + (b - yg) / s).min(b);
        let xe = (xg + (W - yg) / s).max(WHITE_IN.log2());
        // Equal slopes at the joins; a segment that cannot be built becomes the middle line (exponent 0).
        let et = if xb > xt && yb > b { s * (xb - xt) / (yb - b) } else { 0.0 };
        let es = if xe > xs && W > ys { s * (xe - xs) / (W - ys) } else { 0.0 };
        ToneCurve { xt, xb, xs, xe, b, yb, ys, s, et, es }
    }

    /// Shown log2 luminance of exposed log2 luminance `x` (the shader's `tone_y`).
    pub fn y(&self, x: f32) -> f32 {
        let mid = self.yb + self.s * (x - self.xb);
        if x < self.xb && self.et > 0.0 {
            self.b + (self.yb - self.b) * ((x - self.xt).max(0.0) / (self.xb - self.xt)).powf(self.et)
        } else if x > self.xs && self.es > 0.0 {
            W - (W - self.ys) * ((self.xe - x).max(0.0) / (self.xe - self.xs)).powf(self.es)
        } else {
            mid.min(W)
        }
    }

    /// Exposed log2 luminance that shows as `y` (inverse of [`Self::y`] inside black..white).
    pub fn x(&self, y: f32) -> f32 {
        let y = y.min(W);
        if y < self.yb && self.et > 0.0 {
            self.xt + (self.xb - self.xt) * ((y - self.b).max(0.0) / (self.yb - self.b)).powf(1.0 / self.et)
        } else if y > self.ys && self.es > 0.0 {
            self.xe - (self.xe - self.xs) * ((W - y).max(0.0) / (W - self.ys)).powf(1.0 / self.es)
        } else {
            self.xb + (y - self.yb) / self.s
        }
    }

    /// The three rows the shader reads (`Frame::tone`): (xt, xb, xs, xe), (b, yb, ys, W), (s, et, es, -).
    pub fn rows(&self) -> [[f32; 4]; 3] {
        [[self.xt, self.xb, self.xs, self.xe], [self.b, self.yb, self.ys, W], [self.s, self.et, self.es, 0.0]]
    }
}

#[cfg(test)]
mod tests {
    use super::ToneCurve;

    fn near(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    /// Worked checks of the spec (2.7): the day capture and the night keyframe.
    #[test]
    fn spec_worked_checks() {
        let d = ToneCurve::build(1.2376f32.log2(), 1.2834);
        assert!(near(d.xb, -10.404, 0.002) && near(d.xs, -1.512, 0.002) && near(d.et, 1.704, 0.002) && near(d.es, 4.858, 0.003), "{d:?}");
        assert!(near(d.xt, -17.288, 0.002) && near(d.xe, 3.526, 0.002) && near(d.yb, -12.288, 0.002));
        // Toe and shoulder scales of the uploaded rows: 2^-2.419 and 2^-10.973.
        let toe = (d.yb - d.b).log2() - d.et * (d.xb - d.xt).log2();
        let sh = (0.0 - d.ys).log2() - d.es * (d.xe - d.xs).log2();
        assert!(near(toe, -2.419, 0.003) && near(sh, -10.973, 0.01), "{toe} {sh}");
        let n = ToneCurve::build(0.295, 1.1368);
        assert!(near(n.s, 1.2269, 0.0005) && near(n.xb, -10.47, 0.01) && near(n.xs, -1.384, 0.01) && near(n.et, 1.672, 0.002), "{n:?}");
        // Night capture: shoulder exponent 5.298, scale 2^-11.979.
        let sh = (0.0 - n.ys).log2() - n.es * (n.xe - n.xs).log2();
        assert!(near(n.es, 5.298, 0.005) && near(sh, -11.979, 0.02), "{} {sh}", n.es);
    }

    /// The old fixed shader curve (day capture numbers) and the built one agree.
    #[test]
    fn day_matches_the_fixed_curve() {
        let d = ToneCurve::day();
        for x in [-16.0f32, -12.0, -10.5, -6.0, -2.0, -1.0, 0.0, 2.0, 3.4] {
            let old = if x < -10.404 {
                (x + 17.288).max(0.0).powf(1.704) * (-2.420f32).exp2() - 17.288
            } else if x <= -1.512 {
                1.2376 * (x + 10.404) - 12.288
            } else {
                -(3.526 - x).max(0.0).powf(4.858) * (-10.973f32).exp2()
            };
            assert!(near(d.y(x), old, 0.01), "{x}: {} against {old}", d.y(x));
        }
    }

    #[test]
    fn x_undoes_y() {
        for c in [ToneCurve::day(), ToneCurve::build(0.295, 1.1368)] {
            for x in [-15.0f32, -11.0, -8.0, -3.0, -1.0, 0.5, 2.5] {
                assert!(near(c.x(c.y(x)), x, 0.01), "{x}");
            }
        }
    }
}
