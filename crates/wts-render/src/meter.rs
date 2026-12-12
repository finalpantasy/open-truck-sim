//! Exposure that follows the picture, as the stock game's does.
//!
//! What the game's files say (`def/climate/<climate>/nice.sii`, every `sun_profile`): the
//! exposure scale stays between `min_scale` and `max_scale`, the scale is multiplied by
//! `target_gray`, and it follows the picture at `bright_adaptation_speed` (0.902) when the
//! picture gets brighter and `dark_adaptation_speed` (0.376) when it gets darker. At 1:00 pm
//! that is an exposure between 0.110 and 0.218; one fixed value in the middle (0.165) left the
//! bright desert and concrete spots of the parity set a third to two thirds of a stop too
//! bright (docs/parity-set.md, "Exposure pass").
//!
//! What the files do not say is how the game measures the picture. Ours: a grid of 64 by 36
//! pixels of the finished frame is copied to the CPU with the frame's own commands (no extra
//! pass, no wait: it is read after the frame's fence), the tone curve is undone on each
//! pixel's luminance, and the level is the mean of the logarithms (a geometric mean, which a
//! few white pixels do not pull up). The exposure aims at `KEY * level^-STRENGTH` inside the
//! file's bounds; both numbers are fitted once, to the ten parity spots whose stock picture is
//! a clear day.
//! The speeds are taken as shares per second.

use ash::vk;

use crate::ctx::Buf;

/// Sample grid.
pub const GRID: (u32, u32) = (64, 32);
/// Metered rows of the frame: the histogram rectangle is the top 160 rows of the quarter-size 320x180 frame
/// (spec render-frame.md 9.8c G6, measured in 15 frames); the bottom 20 rows are never read.
pub const RECT_ROWS: (u32, u32) = (160, 180);
/// The exposure at a scene level of 1 and how strongly it follows the level (1 would hold
/// the shown level still, 0 is a fixed exposure): exposure = KEY * level^-STRENGTH. Both are
/// a least-squares fit in log space to the ten clear-day parity spots: the exposure each spot
/// needed to measure as bright as its stock picture, against the level the meter read there
/// (docs/parity-set.md, "Exposure pass"). A full-strength meter (0.60 / level, the first try)
/// ran into the upper bound at ten spots and scored worse than the fixed 0.165.
pub const KEY: f32 = 0.175;
pub const STRENGTH: f32 = 0.46;

pub struct Meter {
    pub buf: Buf,
    pub regions: Vec<vk::BufferImageCopy>,
    to_lin: [f32; 256],
    /// Natural logarithm of the level the exposure follows (adapted), and of the last frame's.
    ln_level: Option<f32>,
    ln_seen: f32,
    last: std::time::Instant,
    /// Jump to each frame's level (stills).
    pub snap: bool,
    /// The stock metering of the exposure spec (`Spec`): last target scale and adapted scale.
    spec_target: f32,
    spec_adapted: Option<f32>,
    /// Weight of each grid cell for `centre_c` = 0 and 1 (`spec::weight`); a cell's weight is their blend.
    w_flat: Vec<f32>,
    w_cube: Vec<f32>,
    /// The centre-weight input `c` of G6 (see `spec::weight`); 0 until the reader question RD3-E2 is answered.
    pub centre_c: f32,
}

/// Stock metering from the exposure behaviour spec (exposure.md section 3, runtime-measured.md
/// section 3): a 32-bin histogram one stop per bin, bin `i` standing for 65504 * 2^(i + 0.5 - 32);
/// the darkest and brightest 2% of the samples by count dropped; target stops
/// S = log2(1 / mean), with no stop clamp (the old 2^-11..2^3 pair were histogram bin outputs, 9.8c G2); the adapted scale approaches the target with a time constant of about 23 s (measured,
/// brightening direction only; taken for both). The tone curve is fed adapted * SPEC_SCALE.
pub mod spec {
    /// Measured approach time constant, seconds.
    pub const TAU: f32 = 23.0;
    /// The tone-map constant `tonemap_params[0].x` of the day capture: E = adapted * 0.2645.
    pub const SCALE: f32 = 0.2645;

    /// Metering weight of a texel (spec 9.8c G6): `w0 = clamp(1 - r2, 0, 1)` with `r2` the squared distance from the
    /// rectangle centre scaled so the ellipse just fits the rectangle (`fx`, `fy` in 0..1 across it), then
    /// `w0 + c (w0^3 - w0)`.
    // OPEN (reader question RD3-E2): what selects `c` is not read. Measured 1 in the night cab, 0 in day cab, day chase
    // and night chase. The renderer takes it as an input that defaults to 0; nothing switches it on by camera or hour.
    pub fn weight(fx: f32, fy: f32, c: f32) -> f32 {
        let r2 = (2.0 * fx - 1.0).powi(2) + (2.0 * fy - 1.0).powi(2);
        let w0 = (1.0 - r2).clamp(0.0, 1.0);
        w0 + c * (w0 * w0 * w0 - w0)
    }

    /// Target exposure scale (2^S) for (scene-linear luminance, weight) pairs; the weights are the histogram
    /// increments, so the 2% / 98% trim and the mean run on weighted sums (G6).
    // OPEN (spec 9.8c G2): the cab panel adaptation term is not read; no value is chosen here.
    pub fn target(lums: impl Iterator<Item = (f32, f32)>) -> f32 {
        let mut bins = [0f32; 32];
        let top = 65504f32.log2();
        let mut total = 0f32;
        for (l, w) in lums {
            let i = (l.max(1e-30).log2() - top + 32.0).floor().clamp(0.0, 31.0) as usize;
            bins[i] += w;
            total += w;
        }
        let (lower, upper) = (0.02 * total, 0.98 * total);
        let (mut below, mut sum, mut kept) = (0.0f32, 0.0f32, 0.0f32);
        for (i, &c) in bins.iter().enumerate() {
            let (a, b) = (below, below + c);
            below = b;
            let part = (b.min(upper) - a.max(lower)).max(0.0);
            sum += part * 65504.0 * (i as f32 + 0.5 - 32.0).exp2();
            kept += part;
        }
        let l = sum / kept.max(1.0);
        let l2 = 65504.0 * ((31.99 + (l / 65504.0).clamp((-32f32).exp2(), 1.0).log2()).max(0.0) - 32.0).exp2();
        // No stop clamp (spec render-frame.md 9.8c G2): only the soft min_scale / max_scale limits of the keyframe bound the target.
        1.0 / l2.max(1e-4)
    }
}

impl Meter {
    /// `w`, `h`: size of the color image the grid is taken from.
    pub fn new(buf: Buf, w: u32, h: u32) -> Meter {
        let rows = (h * RECT_ROWS.0 / RECT_ROWS.1).max(1);
        let cx = |i: u32| ((i % GRID.0) as f32 + 0.5) / GRID.0 as f32;
        let cy = |i: u32| ((i / GRID.0) as f32 + 0.5) / GRID.1 as f32;
        let w_flat = (0..GRID.0 * GRID.1).map(|i| spec::weight(cx(i), cy(i), 0.0)).collect();
        let w_cube = (0..GRID.0 * GRID.1).map(|i| spec::weight(cx(i), cy(i), 1.0)).collect();
        let regions = (0..GRID.0 * GRID.1)
            .map(|i| {
                let (gx, gy) = (i % GRID.0, i / GRID.0);
                let (x, y) = (((gx * 2 + 1) * w / (GRID.0 * 2)).min(w - 1), ((gy * 2 + 1) * rows / (GRID.1 * 2)).min(h - 1));
                vk::BufferImageCopy::default()
                    .buffer_offset(u64::from(i) * 4)
                    .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
                    .image_offset(vk::Offset3D { x: x as i32, y: y as i32, z: 0 })
                    .image_extent(vk::Extent3D { width: 1, height: 1, depth: 1 })
            })
            .collect();
        let to_lin = std::array::from_fn(|i| crate::srgb_to_linear(i as f32 / 255.0));
        Meter { buf, regions, to_lin, ln_level: None, ln_seen: 0.0, last: std::time::Instant::now(), snap: false, spec_target: 1.0, spec_adapted: None, w_flat, w_cube, centre_c: 0.0 }
    }

    /// Reads the grid of the frame that was drawn with `exposure` and moves the adapted level.
    /// `speeds`: shares per second when the picture gets brighter and darker.
    pub fn read(&mut self, exposure: f32, speeds: [f32; 2], curve: &crate::tone::ToneCurve) {
        let n = (GRID.0 * GRID.1) as usize;
        let c = self.centre_c;
        let (mut sum, mut wsum) = (0.0f32, 0.0f32);
        for i in 0..n {
            let px = &self.buf.mapped()[i * 4..i * 4 + 3];
            let (r, g, b) = (px[0] as usize, px[1] as usize, px[2] as usize);
            let shown = 0.2126 * self.to_lin[r] + 0.7152 * self.to_lin[g] + 0.0722 * self.to_lin[b];
            let w = self.w_flat[i] + c * (self.w_cube[i] - self.w_flat[i]);
            sum += w * (untone(shown, curve) / exposure.max(1e-6)).max(1e-5).ln();
            wsum += w;
        }
        let seen = sum / wsum.max(1e-6);
        self.ln_seen = seen;
        let dt = self.last.elapsed().as_secs_f32().min(0.25);
        self.last = std::time::Instant::now();
        let mapped = self.buf.mapped();
        let to_lin = &self.to_lin;
        let (w_flat, w_cube) = (&self.w_flat, &self.w_cube);
        self.spec_target = spec::target((0..n).map(|i| {
            let px = &mapped[i * 4..i * 4 + 3];
            let shown = 0.2126 * to_lin[px[0] as usize] + 0.7152 * to_lin[px[1] as usize] + 0.0722 * to_lin[px[2] as usize];
            (untone(shown, curve) / exposure.max(1e-6), w_flat[i] + c * (w_cube[i] - w_flat[i]))
        }));
        self.spec_adapted = Some(match self.spec_adapted {
            Some(a) if !self.snap => {
                let w = (-dt / spec::TAU).exp();
                (self.spec_target.ln() + w * (a.ln() - self.spec_target.ln())).exp()
            }
            _ => self.spec_target,
        });
        self.ln_level = Some(match self.ln_level {
            Some(l) if !self.snap => {
                let speed = if seen > l { speeds[0] } else { speeds[1] };
                l + (seen - l) * (1.0 - (-speed.max(0.0) * dt).exp())
            }
            _ => seen,
        });
    }

    /// The scene-linear level of the last frame (geometric mean of the grid's luminance).
    pub fn seen(&self) -> f32 {
        self.ln_seen.exp()
    }

    /// Stock metering: the adapted scale (before `target_gray`); `None` before the first reading.
    pub fn spec_adapted(&self) -> Option<f32> {
        self.spec_adapted
    }

    /// Stock metering (module `spec`): last target scale, and the exposure it gives (adapted * SCALE).
    pub fn spec(&self) -> (f32, Option<f32>) {
        (self.spec_target, self.spec_adapted.map(|a| a * spec::SCALE))
    }

    /// The exposure for the next frame inside `lo`..`hi`; `None` before the first reading.
    pub fn exposure(&self, lo: f32, hi: f32) -> Option<f32> {
        self.ln_level.map(|l| (KEY * (-STRENGTH * l).exp()).clamp(lo, hi))
    }
}

/// The tone curve of `common.glsl` (`tonemap`) undone: shown luminance (display-linear) to
/// exposed scene luminance. White comes back as the curve's white point.
pub fn untone(shown: f32, curve: &crate::tone::ToneCurve) -> f32 {
    if shown <= 1e-7 {
        return 0.0;
    }
    curve.x(shown.min(1.0).log2()).exp2()
}

/// CPU side of the stock adaptation parameters (exposure.md X1-X3, X6-X8; the GPU pass of
/// section 3 reads the rows). Nothing here reaches a shader yet: `Frame` still carries the
/// measured limits of `spec` (gap: wiring the rows needs the render owner's `lib.rs`).
pub mod adapt {
    /// One keyframe's exposure fields, in file order (X6).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Keyframe {
        pub min_scale: f32,
        pub max_scale: f32,
        pub scale_override: f32,
        pub dark_speed: f32,
        pub bright_speed: f32,
        pub target_gray: f32,
        pub contrast: f32,
        pub shoulder: f32,
    }

    fn lerp(a: f32, b: f32, t: f32) -> f32 {
        a + (b - a) * t
    }

    /// Log-space mix (X7): `2^lerp(log2(max(a, 2^-126)), log2(max(b, 2^-126)), t)`.
    fn mix_log(a: f32, b: f32, t: f32) -> f32 {
        let floor = (-126f32).exp2();
        lerp(a.max(floor).log2(), b.max(floor).log2(), t).exp2()
    }

    /// Mix of two bracketing keyframes at factor `t` (X7): min_scale, max_scale and target_gray
    /// in log2 space, the rest linear; then `max_scale = max(max_scale, min_scale)`.
    pub fn mix(a: &Keyframe, b: &Keyframe, t: f32) -> Keyframe {
        let min_scale = mix_log(a.min_scale, b.min_scale, t);
        let max_scale = mix_log(a.max_scale, b.max_scale, t).max(min_scale);
        Keyframe {
            min_scale,
            max_scale,
            scale_override: lerp(a.scale_override, b.scale_override, t),
            dark_speed: lerp(a.dark_speed, b.dark_speed, t),
            bright_speed: lerp(a.bright_speed, b.bright_speed, t),
            target_gray: mix_log(a.target_gray, b.target_gray, t),
            contrast: lerp(a.contrast, b.contrast, t),
            shoulder: lerp(a.shoulder, b.shoulder, t),
        }
    }

    /// The two uploaded rows (X1-X3). `None` (no environment state bound) gives all zeros (X3).
    /// Row 0 = (lo, hi, k, k), row 1 = (wd, wb, 0, 0); `dt` in seconds.
    pub fn upload(state: Option<&Keyframe>, dt: f32) -> [[f32; 4]; 2] {
        let Some(k) = state else { return [[0.0; 4]; 2] };
        let lo = k.min_scale.max(1e-10).log2();
        let hi = k.max_scale.max(1e-10).log2();
        let wd = (1.0 - k.dark_speed).clamp(0.0, 1.0).powf(dt);
        let wb = (1.0 - k.bright_speed).clamp(0.0, 1.0).powf(dt);
        [[lo, hi, k.scale_override, k.scale_override], [wd, wb, 0.0, 0.0]]
    }

    /// Step 8 of the adapt pass (G6a): last frame's applied stops `s0` blend toward the target `s` by `wd` when the
    /// target is higher (darker scene, exposure rising) and `wb` otherwise; `None` for the previous value (first frame,
    /// cleared target) jumps to `s`. OPEN: whether a teleport or camera cut clears the previous value is not read, so
    /// callers only clear it on the first frame (and for stills).
    pub fn blend(s: f32, s0: Option<f32>, wd: f32, wb: f32) -> f32 {
        let s0 = s0.unwrap_or(s);
        s + (if s > s0 { wd } else { wb }) * (s0 - s)
    }

    /// X8 game-mode overrides. Modes 2 and 12 nudge both speeds toward 0.95 by factor `f`
    /// (`speed + f * max(0.95 - speed, 0)`, no clamp); the power-of-two factors on min/max are
    /// 2^0, so those fields pass through; mode 5 is unchanged. `switch` forces both speeds to
    /// exactly 0.95 in every mode, after the nudge. Which game states give `f != 0` is open
    /// (spec X8: kinds and angles not identified), so callers pass 0 until it is.
    pub fn x8(k: &Keyframe, mode: u32, f: f32, switch: bool) -> Keyframe {
        let mut o = *k;
        if mode == 2 || mode == 12 {
            let nudge = |s: f32| s + f * (0.95 - s).max(0.0);
            o.dark_speed = nudge(o.dark_speed);
            o.bright_speed = nudge(o.bright_speed);
        }
        if switch {
            o.dark_speed = 0.95;
            o.bright_speed = 0.95;
        }
        o
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn rows(src: &str) -> Vec<Vec<f32>> {
            src.lines().skip(1).map(|l| l.split('\t').map(|v| v.parse().unwrap()).collect()).collect()
        }

        fn close(a: f32, b: f32, rel: f32) -> bool {
            (a - b).abs() <= rel * b.abs()
        }

        #[test]
        fn adaptation_rates_per_second() {
            let [_, [wd, wb, _, _]] = upload(Some(&kf(0.372, 0.657, 0.36, 0.376, 0.902)), 1.0);
            assert!((wd - 0.624).abs() < 1e-6 && (wb - 0.098).abs() < 1e-6, "{wd} {wb}");
            // Darker scene (target 4 stops above): 62% of the gap is left after 1 s; brighter: 10%.
            assert!((blend(4.0, Some(0.0), wd, wb) - 4.0 * (1.0 - 0.624)).abs() < 1e-5);
            assert!((blend(-4.0, Some(0.0), wd, wb) - -4.0 * (1.0 - 0.098)).abs() < 1e-5);
            // Only a missing previous value jumps to the target.
            assert_eq!(blend(3.0, None, wd, wb), 3.0);
        }

        fn kf(min: f32, max: f32, k: f32, d: f32, b: f32) -> Keyframe {
            Keyframe { min_scale: min, max_scale: max, scale_override: k, dark_speed: d, bright_speed: b, target_gray: 0.2, contrast: 0.3, shoulder: 1.2 }
        }

        #[test]
        fn x7_keyframe_mix_oracle() {
            let data = rows(include_str!("../tests/data/exposure-mix.tsv"));
            assert_eq!(data.len(), 900);
            for (i, r) in data.iter().enumerate() {
                let a = Keyframe { min_scale: r[1], max_scale: r[3], scale_override: r[5], dark_speed: r[7], bright_speed: r[9], target_gray: r[11], contrast: r[13], shoulder: r[15] };
                let b = Keyframe { min_scale: r[2], max_scale: r[4], scale_override: r[6], dark_speed: r[8], bright_speed: r[10], target_gray: r[12], contrast: r[14], shoulder: r[16] };
                let m = mix(&a, &b, r[0]);
                let got = [m.min_scale, m.max_scale, m.scale_override, m.dark_speed, m.bright_speed, m.target_gray, m.contrast, m.shoulder];
                for (j, g) in got.iter().enumerate() {
                    assert!(close(*g, r[17 + j], 2e-5), "row {i} col {j}: {g} vs {}", r[17 + j]);
                }
            }
        }

        #[test]
        fn x7_log_mix_worked_example() {
            let a = kf(52.9, 158.5, 0.2, 0.3, 0.9);
            let b = kf(13.8, 32.5, 0.2, 0.3, 0.9);
            assert!(close(mix(&a, &b, 0.5).min_scale, 27.02, 1e-3));
        }

        #[test]
        fn x7_max_scale_not_below_min_scale() {
            let a = kf(10.0, 1.0, 0.2, 0.3, 0.9);
            let m = mix(&a, &a, 0.3);
            assert_eq!(m.max_scale, m.min_scale);
        }

        fn check_upload(src: &str, n: usize) {
            let data = rows(src);
            assert_eq!(data.len(), n);
            for (i, r) in data.iter().enumerate() {
                // columns: a b k sd sb dt flags, then the two rows
                let k = kf(r[0], r[1], r[2], r[3], r[4]);
                let bound = r[6] != 0.0;
                let out = upload(bound.then_some(&k), r[5]);
                let want = [[r[7], r[8], r[9], r[10]], [r[11], r[12], r[13], r[14]]];
                for x in 0..2 {
                    for y in 0..4 {
                        assert!(close(out[x][y], want[x][y], 1e-6) || (out[x][y] - want[x][y]).abs() < 1e-6, "row {i} [{x}][{y}]: {} vs {}", out[x][y], want[x][y]);
                    }
                }
            }
        }

        #[test]
        fn x1_upload_limits_oracle() {
            check_upload(include_str!("../tests/data/exposure-upload-limits.tsv"), 490);
        }

        #[test]
        fn x2_upload_speeds_oracle() {
            check_upload(include_str!("../tests/data/exposure-upload-speeds.tsv"), 280);
        }

        #[test]
        fn x3_upload_off_oracle() {
            check_upload(include_str!("../tests/data/exposure-upload-off.tsv"), 2);
        }

        #[test]
        fn x8_speed_nudge_and_switch_oracle() {
            let data = rows(include_str!("../tests/data/snapui-sky-x8.tsv"));
            assert_eq!(data.len(), 36);
            // Input per mode: the f = 0, switch 0 row.
            for r in &data {
                let base = data.iter().find(|b| b[1] == r[1] && b[2] == 0.0 && b[3] == 0.0).unwrap();
                let k = kf(base[4], base[5], base[6], base[7], base[8]);
                let o = x8(&k, r[1] as u32, r[2], r[3] != 0.0);
                assert!(close(o.min_scale, r[4], 1e-6) && close(o.max_scale, r[5], 1e-6) && close(o.scale_override, r[6], 1e-6), "{r:?}");
                assert!(close(o.dark_speed, r[7], 2e-6) && close(o.bright_speed, r[8], 2e-6), "{r:?}: {} {}", o.dark_speed, o.bright_speed);
            }
        }
    }
}

/// G12: the centre-weight input `c` of the metering, once a frame. `sun_elevation` in radians (the value that picks
/// the sky keyframes); `cab` is the seat camera; `e` is the second-environment weight (G12b: open, callers pass 0).
/// Cab: `c = 1 - (1 - e) * s`, `s` = 0 at -7 deg and below, 1 at -3 deg and above; every other camera 0.
pub fn centre_c(sun_elevation: f32, cab: bool, e: f32) -> f32 {
    if !cab {
        return 0.0;
    }
    let s = ((sun_elevation + 0.122_173_05) * 14.323_945).clamp(0.0, 1.0);
    1.0 - (1.0 - e.clamp(0.0, 1.0)) * s
}

#[cfg(test)]
mod tests {
    use super::untone;
    use super::centre_c;

    #[test]
    fn g12_metering_c_cab_night_is_1() {
        assert_eq!(centre_c((-8.0f32).to_radians(), true, 0.0), 1.0);
        assert_eq!(centre_c((-30.0f32).to_radians(), true, 0.0), 1.0);
    }

    #[test]
    fn g12_metering_c_ramp_minus_5_deg_is_half() {
        assert!((centre_c((-5.0f32).to_radians(), true, 0.0) - 0.5).abs() < 1e-4);
        assert!(centre_c((-2.0f32).to_radians(), true, 0.0).abs() < 1e-6);
        assert!(centre_c(2.1f32.to_radians(), true, 0.0).abs() < 1e-6);
    }

    #[test]
    fn g12_metering_c_chase_is_0() {
        for el in [-30.0f32, -8.0, -5.0, -2.0, 40.0] {
            assert_eq!(centre_c(el.to_radians(), false, 0.0), 0.0);
        }
    }
    use super::spec;

    #[test]
    fn metering_weight_is_an_ellipse_in_the_rectangle() {
        assert_eq!(spec::weight(0.5, 0.5, 0.0), 1.0);
        assert_eq!(spec::weight(0.0, 0.0, 0.0), 0.0); // corner
        assert_eq!(spec::weight(0.0, 0.5, 0.0), 0.0); // left edge middle: r2 = 1
        assert!((spec::weight(0.75, 0.5, 0.0) - 0.75).abs() < 1e-6); // r2 = 0.25
        // c = 1: cubed (w0 = 0.75 -> 0.421875); c = 0.5 half way.
        assert!((spec::weight(0.75, 0.5, 1.0) - 0.421875).abs() < 1e-6);
        assert!((spec::weight(0.75, 0.5, 0.5) - 0.5859375).abs() < 1e-6);
    }

    #[test]
    fn weighted_target_ignores_zero_weight_texels() {
        let bright = spec::target([(1.0f32, 1.0f32); 50].into_iter());
        let mixed = spec::target([(1.0f32, 1.0f32); 50].into_iter().chain([(0.001f32, 0.0f32); 50]));
        assert!((bright / mixed - 1.0).abs() < 1e-6);
    }

    /// `tonemap` of common.glsl on a luminance.
    fn tone(lum: f32) -> f32 {
        let x = lum.log2();
        let y = if x < -10.404 {
            (x + 17.288).max(0.0).powf(1.704) * (-2.420f32).exp2() - 17.288
        } else if x <= -1.512 {
            1.2376 * (x + 10.404) - 12.288
        } else {
            -(3.526 - x).max(0.0).powf(4.858) * (-10.973f32).exp2()
        };
        y.exp2().min(1.0)
    }

    #[test]
    fn untone_undoes_the_tone_curve() {
        for lum in [0.0005f32, 0.004, 0.03, 0.18, 0.35, 0.8, 2.0, 6.0] {
            let back = untone(tone(lum), &crate::tone::ToneCurve::day());
            assert!((back / lum - 1.0).abs() < 0.02, "{lum} came back as {back}");
        }
    }
}
