//! Graphics-effect CPU rules from specs/graphics-effects.md (bloom, DOF data, DRR, TAA, display, window mode).
//! Pure functions, not yet wired into the renderer or settings. Open rules are stubs citing their spec id.
#![allow(dead_code)]

// ---- 1. Bloom ----

/// B1: pass intensity = g_bloom x sky-mixed bloom_intensity. No other clamp.
pub fn bloom_intensity(g_bloom: f32, sky_intensity: f32) -> f32 {
    g_bloom * sky_intensity
}

/// B2: with `g_bloom_override` nonzero the std dev is `g_bloom_standard_deviation` clamped 0.1..6;
/// else the sky-mixed value is used unchanged.
pub fn bloom_std_dev(g_bloom_override: i32, g_bloom_standard_deviation: f32, sky_std_dev: f32) -> f32 {
    if g_bloom_override != 0 {
        g_bloom_standard_deviation.clamp(0.1, 6.0)
    } else {
        sky_std_dev
    }
}

/// B3: threshold and limit pass through unchanged.
pub fn bloom_threshold_limit(threshold: f32, limit: f32) -> (f32, f32) {
    (threshold, limit)
}

pub const G_BLOOM_DEFAULT: f32 = 1.0;
pub const G_BLOOM_STD_DEV_DEFAULT: f32 = 0.5;

// B4 (std dev to kernel weights) and B6 (pass count 8 vs 6, per-pixel math): open, not implemented.

// ---- 2. Depth of field ----

/// D1: r_dof copied as a boolean.
pub fn dof_enabled(r_dof: i32) -> bool {
    r_dof != 0
}

/// One DOF keyframe group (D5, data): start m, transition m, filter size px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DofKey {
    pub start_m: f32,
    pub transition_m: f32,
    pub filter_px: f32,
}

/// D5: all clear-weather entries.
pub const DOF_CLEAR: DofKey = DofKey { start_m: 250.909, transition_m: 820.0, filter_px: 1.182 };
/// D5: bad-weather group, 204 entries.
pub const DOF_BAD_A: DofKey = DofKey { start_m: 36.107, transition_m: 330.534, filter_px: 1.103 };
/// D5: bad-weather group, 34 entries.
pub const DOF_BAD_B: DofKey = DofKey { start_m: 60.84, transition_m: 380.0, filter_px: 1.103 };
/// D5: bad-weather dof_filter_size values seen over the 238 entries (per-entry assignment is in the data).
pub const DOF_BAD_FILTER_SIZES: [f32; 4] = [1.103, 1.305, 1.332, 2.349];

/// D3: `deferred_param_dof_range` = (start m, 1/transition m, drr strength, unused).
pub fn dof_range_uniform(start_m: f32, transition_m: f32, drr_strength: f32) -> [f32; 4] {
    [start_m, 1.0 / transition_m, drr_strength, 0.0]
}

/// D4: 9 taps of weight 1/9: center, 4 axis and 4 diagonal offsets of +-filter px. Offsets in pixels.
pub fn dof_tap_offsets_px(filter_px: f32) -> [(f32, f32); 9] {
    let f = filter_px;
    [(0.0, 0.0), (f, 0.0), (-f, 0.0), (0.0, f), (0.0, -f), (f, f), (f, -f), (-f, f), (-f, -f)]
}
pub const DOF_TAP_WEIGHT: f32 = 1.0 / 9.0;

// D3 per-pixel blur mix (linear ramp is [inferred] only) and D7 r_dof_start/transition/filter_size
// override of the sky values: open, not implemented.

// ---- 3. DRR ----

/// R2: effective strength = drr + (min(drr, modulated) - drr) x f when the view has a valid f in 0..=1;
/// otherwise plain drr. R3 (pixel effect) and the source of f: open.
pub fn drr_effective(drr: f32, modulated: f32, factor: Option<f32>) -> f32 {
    match factor {
        Some(f) if (0.0..=1.0).contains(&f) => drr + (drr.min(modulated) - drr) * f,
        _ => drr,
    }
}

/// D3 [code]: t = clamp((d - start) / transition, 0, 1); d = straight-line eye-to-pixel distance (m).
pub fn dof_blend_t(d: f32, start_m: f32, transition_m: f32) -> f32 {
    ((d - start_m) / transition_m).clamp(0.0, 1.0)
}

/// D3 [code]: the blur is skipped when t == 0.
pub fn dof_skipped(t: f32) -> bool {
    t == 0.0
}

/// D3 [code]: out = scene + t x (blurred - scene), linear in t.
pub fn dof_mix(scene: [f32; 3], blurred: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| scene[i] + t * (blurred[i] - scene[i]))
}

fn max3(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2])
}

/// D3/R3 [code]: highlight compression c / (1 + k x max(r,g,b)). k = 4 x L for DOF, L x drr for DRR.
pub fn compress(c: [f32; 3], k: f32) -> [f32; 3] {
    let d = 1.0 + k * max3(c);
    c.map(|v| v / d)
}

/// D3/R3 [code]: inverse applied to the weighted sum, s / (1 - k x max(s)).
pub fn decompress(s: [f32; 3], k: f32) -> [f32; 3] {
    let d = 1.0 - k * max3(s);
    s.map(|v| v / d)
}

/// D3 [code]: compression constant k = 4 x L (L = tone-curve row 0 x 0.2645 by day x per-pixel scale).
pub fn dof_k(l: f32) -> f32 {
    4.0 * l
}

/// D3/D4: DOF blur of 9 compressed taps (weight 1/9 each), decompressed.
pub fn dof_blur(taps: &[[f32; 3]; 9], k: f32) -> [f32; 3] {
    let mut s = [0.0f32; 3];
    for t in taps {
        let c = compress(*t, k);
        for i in 0..3 {
            s[i] += c[i] * DOF_TAP_WEIGHT;
        }
    }
    decompress(s, k)
}

/// R3 [code]: DRR 5-tap weights: centre 0.5, four diagonals 0.125.
pub const DRR_CENTER_WEIGHT: f32 = 0.5;
pub const DRR_TAP_WEIGHT: f32 = 0.125;
/// R3 [code]: diagonal offsets in texels for the per-pixel pair (x, y): (+-x, +-y/2) and (+-x/2, -+y).
pub fn drr_tap_offsets(x: f32, y: f32) -> [(f32, f32); 4] {
    [(x, y * 0.5), (-x, -y * 0.5), (x * 0.5, -y), (-x * 0.5, y)]
}

/// R3 [code]: applies only where view-space z < -5.
pub fn drr_applies(view_z: f32) -> bool {
    view_z < -5.0
}

/// R3 [code]: f = clamp(max(rgb) x L / 0.5, 0, 1) x clamp(-z/15 - 1/3, 0, 1): 0 at 5 units, 1 from 20 units.
pub fn drr_mix_factor(rgb: [f32; 3], l: f32, view_z: f32) -> f32 {
    (max3(rgb) * l / 0.5).clamp(0.0, 1.0) * (-view_z / 15.0 - 1.0 / 3.0).clamp(0.0, 1.0)
}

/// R3 [code]: 5-tap average in compressed space, k = L x drr.
pub fn drr_reduced(center: [f32; 3], diag: &[[f32; 3]; 4], k: f32) -> [f32; 3] {
    let mut s = compress(center, k).map(|v| v * DRR_CENTER_WEIGHT);
    for t in diag {
        let c = compress(*t, k);
        for i in 0..3 {
            s[i] += c[i] * DRR_TAP_WEIGHT;
        }
    }
    decompress(s, k)
}

// ---- 4. TAA ----

/// T1: AA mode used is min(r_aa, 6).
pub fn aa_mode(r_aa: i32) -> i32 {
    r_aa.min(6)
}
/// T1: TAA runs for modes 5 and 6 only (the view must also own TAA resources; caller checks).
pub fn taa_enabled(r_aa: i32) -> bool {
    matches!(aa_mode(r_aa), 5 | 6)
}
/// T1: modes 1..=4 are SMAA, 6 is SMAA plus TAA.
pub fn smaa_enabled(r_aa: i32) -> bool {
    matches!(aa_mode(r_aa), 1..=4 | 6)
}
/// T2: luma sharpen strength = max(x, 0), no upper clamp.
pub fn taa_luma_sharpen(x: f32) -> f32 {
    x.max(0.0)
}
/// T2: tuning clamped 0..2.
pub fn taa_tuning(x: f32) -> f32 {
    x.clamp(0.0, 2.0)
}

fn radical_inverse(mut n: u32, base: u32) -> f32 {
    let (mut inv, mut f) = (0.0f64, 1.0f64 / base as f64);
    while n > 0 {
        inv += (n % base) as f64 * f;
        n /= base;
        f /= base as f64;
    }
    inv as f32
}

fn frac(x: f64) -> f64 {
    x - x.floor()
}

/// T7: Halton(2,3), samples n = 1..=count, stored as 2x - 1.
pub fn jitter_halton(count: u32) -> Vec<(f32, f32)> {
    (1..=count)
        .map(|n| (2.0 * radical_inverse(n, 2) - 1.0, 2.0 * radical_inverse(n, 3) - 1.0))
        .collect()
}
/// T7: R2, x = frac(n*0.7548777+0.5), y = frac(n*0.5698403+0.5), stored as 2x - 1.
pub fn jitter_r2(count: u32) -> Vec<(f32, f32)> {
    (1..=count)
        .map(|n| {
            let n = n as f64;
            (
                (2.0 * frac(n * 0.7548777 + 0.5) - 1.0) as f32,
                (2.0 * frac(n * 0.5698403 + 0.5) - 1.0) as f32,
            )
        })
        .collect()
}
// T8 jitter table index per r_aa and scale s, T4 feedback/density numbers: open (GAP6-GFX-2); no stub value invented.
/// T8 stub: which jitter table (0 Halton8, 1 Halton16, 2 R2 8, 3 R2 16) a view uses per r_aa. Open: GAP6-GFX-2.
pub fn taa_jitter_table_index(_r_aa: i32) -> Option<usize> {
    None
}
/// B4/B6 stub: std dev to 13-tap weights and the 8 versus 6 pass count. Open: GAP6-GFX-1.
pub fn bloom_blur_weights(_std_dev: f32) -> Option<[f32; 13]> {
    None
}
/// B5/B6 stub: bloom pass count (8 day, 6 night measured; CPU rule open). Open: GAP6-GFX-1.
pub fn bloom_pass_count(_night: bool) -> Option<u32> {
    None
}
/// H7 stub: HDR PQ and gamut math. Open: GAP6-GFX (compiled shader).
pub fn hdr_pq_encode(_nits: f32) -> Option<f32> {
    None
}

// ---- 4b. TAA resolve math (T3, T6, T9; gap6-gfx) ----

/// T9: RGB to YCoCg (Y = .25r+.5g+.25b, Co = .5r-.5b, Cg = -.25r+.5g-.25b).
pub fn rgb_to_ycocg(c: [f32; 3]) -> [f32; 3] {
    [
        0.25 * c[0] + 0.5 * c[1] + 0.25 * c[2],
        0.5 * c[0] - 0.5 * c[2],
        -0.25 * c[0] + 0.5 * c[1] - 0.25 * c[2],
    ]
}
/// T9: YCoCg to RGB (r = Y+Co-Cg, g = Y+Cg, b = Y-Co-Cg).
pub fn ycocg_to_rgb(c: [f32; 3]) -> [f32; 3] {
    [c[0] + c[1] - c[2], c[0] + c[2], c[0] - c[1] - c[2]]
}

/// T6: forward Reinhard c = xS / (1 + xS), x clamped >= 0; s = tonemap_params[0].x x exposure scale.
pub fn taa_tonemap(x: [f32; 3], s: f32) -> [f32; 3] {
    x.map(|v| {
        let v = v.max(0.0) * s;
        v / (1.0 + v)
    })
}
/// T6: inverse x = c / (S (1 - c)).
pub fn taa_tonemap_invert(c: [f32; 3], s: f32) -> [f32; 3] {
    c.map(|v| v / (s * (1.0 - v)))
}

/// T3: shader variant per tuning row. Mapping inferred from row labels (spec marks it open for a code proof).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaaVariant {
    Compute,
    Soft,
    Sharp,
}
/// T3: 0 Adaptive clarity = compute, 1 Always soft = compute_soft, 2 Always sharp = compute_sharp.
/// The debug variant has no menu path. Tuning clamps to 0..2 first (T2).
pub fn taa_variant(tuning: i32) -> TaaVariant {
    match tuning.clamp(0, 2) {
        0 => TaaVariant::Compute,
        1 => TaaVariant::Soft,
        _ => TaaVariant::Sharp,
    }
}
/// T3: shader name of a variant, with the `.invert_tonemap` twin when the resolve also un-tonemaps (T6).
pub fn taa_variant_name(v: TaaVariant, invert_tonemap: bool) -> &'static str {
    match (v, invert_tonemap) {
        (TaaVariant::Compute, false) => "def.taa.compute",
        (TaaVariant::Compute, true) => "def.taa.compute.invert_tonemap",
        (TaaVariant::Soft, false) => "def.taa.compute_soft",
        (TaaVariant::Soft, true) => "def.taa.compute_soft.invert_tonemap",
        (TaaVariant::Sharp, false) => "def.taa.compute_sharp",
        (TaaVariant::Sharp, true) => "def.taa.compute_sharp.invert_tonemap",
    }
}

/// T9 step 4: Catmull-Rom corner weights for fractional offset f: w0 = f(-.5 + f(1 - .5f)),
/// w1 = 1 + f^2(-2.5 + 1.5f), w2 = f(.5 + f(2 - 1.5f)), w3 = f^2(-.5 + .5f). Sum is 1.
pub fn catmull_rom_weights(f: f32) -> [f32; 4] {
    [
        f * (-0.5 + f * (1.0 - 0.5 * f)),
        1.0 + f * f * (-2.5 + 1.5 * f),
        f * (0.5 + f * (2.0 - 1.5 * f)),
        f * f * (-0.5 + 0.5 * f),
    ]
}
/// T9 step 4: the 5-tap form merges the middle two taps: (w0, w1 + w2, w3).
pub fn catmull_rom_weights_5tap(f: f32) -> [f32; 3] {
    let w = catmull_rom_weights(f);
    [w[0], w[1] + w[2], w[3]]
}
/// T9 step 4: raw history = fallback + wR (reprojected - fallback); fallback = current + wN (non-reprojected - current).
pub fn taa_raw_history(current: [f32; 3], reprojected: [f32; 3], non_reprojected: [f32; 3], w_r: f32, w_n: f32) -> [f32; 3] {
    let mut out = [0.0; 3];
    for i in 0..3 {
        let fb = current[i] + w_n * (non_reprojected[i] - current[i]);
        out[i] = fb + w_r * (reprojected[i] - fb);
    }
    out
}

/// T9 step 5: clip sigma = 1 + R.
pub fn taa_sigma(r: f32) -> f32 {
    1.0 + r
}
/// T9 step 5 neighborhood: samples[0] = center, [1..5] plus taps, [5..9] diagonals (YCoCg).
/// Returns (min, max) = average of the plus-shape (center + 4 plus) and full-box min/max.
pub fn taa_box_minmax(s: &[[f32; 3]; 9]) -> ([f32; 3], [f32; 3]) {
    let (mut pmin, mut pmax, mut fmin, mut fmax) = ([f32::MAX; 3], [f32::MIN; 3], [f32::MAX; 3], [f32::MIN; 3]);
    for (i, c) in s.iter().enumerate() {
        for k in 0..3 {
            if i < 5 {
                pmin[k] = pmin[k].min(c[k]);
                pmax[k] = pmax[k].max(c[k]);
            }
            fmin[k] = fmin[k].min(c[k]);
            fmax[k] = fmax[k].max(c[k]);
        }
    }
    (
        [0, 1, 2].map(|k| 0.5 * (pmin[k] + fmin[k])),
        [0, 1, 2].map(|k| 0.5 * (pmax[k] + fmax[k])),
    )
}
/// T9 step 5 (confirmed): scale the clip box about the center sample c: min' = c + post (min - c), max' likewise.
pub fn taa_scale_box(lo: [f32; 3], hi: [f32; 3], c: [f32; 3], post: f32) -> ([f32; 3], [f32; 3]) {
    ([0, 1, 2].map(|k| c[k] + post * (lo[k] - c[k])), [0, 1, 2].map(|k| c[k] + post * (hi[k] - c[k])))
}
/// T9 step 5: variance clip box = (mean +/- sigma x stddev of the 9 samples) intersected with the min/max box,
/// then scaled toward the center sample by `post`. Returns (lo, hi).
pub fn taa_variance_clip(s: &[[f32; 3]; 9], sigma: f32, post: f32) -> ([f32; 3], [f32; 3]) {
    let (bmin, bmax) = taa_box_minmax(s);
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    for k in 0..3 {
        let mean = s.iter().map(|c| c[k]).sum::<f32>() / 9.0;
        let var = s.iter().map(|c| c[k] * c[k]).sum::<f32>() / 9.0 - mean * mean;
        let sd = var.max(0.0).sqrt();
        let l = (mean - sigma * sd).max(bmin[k]);
        let h = (mean + sigma * sd).min(bmax[k]);
        lo[k] = l;
        hi[k] = h;
    }
    taa_scale_box(lo, hi, s[0], post)
}
/// T9 step 6: R = max(clamp(min(dens_cur, dens_hist)/0.25, 0, 1), flag) x wR x (history not sky)
/// x clamp((16 - dmax)/8, 0, 1); flag = attribute bit 3 set or history alpha 1; dmax in texels.
pub fn taa_rectification(dens_cur: f32, dens_hist: f32, flag: bool, w_r: f32, history_sky: bool, dmax: f32) -> f32 {
    let d = (dens_cur.min(dens_hist) / 0.25).clamp(0.0, 1.0).max(if flag { 1.0 } else { 0.0 });
    let not_sky = if history_sky { 0.0 } else { 1.0 };
    d * w_r * not_sky * ((16.0 - dmax) / 8.0).clamp(0.0, 1.0)
}
/// T9 `compute` (0) post (reader-confirmed): 1 - 0.5 (1 - clamp(1.5 - dmax, 0, 1) wR), then post + R (1 - post).
/// `compute_soft` and `compute_sharp` use post = 1.
pub fn taa_post(v: TaaVariant, dmax: f32, w_r: f32, r: f32) -> f32 {
    match v {
        TaaVariant::Compute => {
            let p = 1.0 - 0.5 * (1.0 - (1.5 - dmax).clamp(0.0, 1.0) * w_r);
            p + r * (1.0 - p)
        }
        TaaVariant::Soft | TaaVariant::Sharp => 1.0,
    }
}
/// T9 `compute_sharp`: sample offsets scaled by 0.5 + 0.5 R; other variants 1.
pub fn taa_offset_scale(v: TaaVariant, r: f32) -> f32 {
    match v {
        TaaVariant::Sharp => 0.5 + 0.5 * r,
        _ => 1.0,
    }
}
/// T9 step 7: clamp raw history (YCoCg) into [lo, hi]: center + dir / max(1, max |dir/half|), then
/// history = raw + (1 - 0.5 R)(clamped - raw). The center is the box middle (`dir` = raw - center).
pub fn taa_clamp_history(raw: [f32; 3], lo: [f32; 3], hi: [f32; 3], r: f32) -> [f32; 3] {
    let center = [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
    let half = [0, 1, 2].map(|k| 0.5 * (hi[k] - lo[k]));
    let mut m = 1.0f32;
    for k in 0..3 {
        let d = raw[k] - center[k];
        m = m.max(if half[k] > 1e-12 { (d / half[k]).abs() } else if d.abs() > 1e-12 { f32::MAX } else { 0.0 });
    }
    let w = 1.0 - 0.5 * r;
    [0, 1, 2].map(|k| {
        let clamped = center[k] + (raw[k] - center[k]) / m;
        raw[k] + w * (clamped - raw[k])
    })
}
/// T9 step 8: F = fb.y + wR (fb.x - fb.y); fb = taa_history_feedback_factor (x valid reprojection, y none).
/// The numbers in fb are open (GAP6-GFX-2): the caller supplies them.
pub fn taa_feedback(fb: (f32, f32), w_r: f32) -> f32 {
    fb.1 + w_r * (fb.0 - fb.1)
}
/// T9 step 8: output = history + F (current - history).
pub fn taa_resolve_lerp(history: [f32; 3], current: [f32; 3], f: f32) -> [f32; 3] {
    [0, 1, 2].map(|k| history[k] + f * (current[k] - history[k]))
}

/// T9 luma sharpen, Y only (unclamped): cross kernel center 1 + 0.8003 s, four neighbors -0.19995 s each.
/// s = max(strength, 0). Chroma is untouched; clamp per RGB channel with `taa_sharpen_output`.
pub fn taa_luma_sharpen_y(center_y: f32, neighbors_y: [f32; 4], s: f32) -> f32 {
    center_y * (1.0 + 0.8003 * s) - 0.19995 * s * neighbors_y.iter().sum::<f32>()
}
/// T9 luma sharpen output: sharpened Y with the original Co, Cg, back to RGB, each channel clamped to
/// [0, 0.999] before the inverse tonemap (T6).
pub fn taa_sharpen_output(center_ycocg: [f32; 3], sharpened_y: f32) -> [f32; 3] {
    ycocg_to_rgb([sharpened_y, center_ycocg[1], center_ycocg[2]]).map(|v| v.clamp(0.0, 0.999))
}

/// B6 bloom init per pixel: Ls = max(scene alpha, 0), Ln = Ls x sn, zero if Ln < threshold;
/// color = max(rgb, 0) x Ln / max(luma709, 0.05) x sn x intensity (luma 0.2127, 0.7152, 0.0722).
/// `bloom_limit` is not used here. sn = tonemap_params[0].x x per-pixel exposure scale.
pub fn bloom_init(rgb: [f32; 3], scene_alpha: f32, sn: f32, threshold: f32, intensity: f32) -> [f32; 3] {
    let mut ln = scene_alpha.max(0.0) * sn;
    if ln < threshold {
        ln = 0.0;
    }
    let c = rgb.map(|v| v.max(0.0));
    let luma = 0.2127 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let k = ln / luma.max(0.05) * sn * intensity;
    c.map(|v| v * k)
}

// ---- 5. Display ----

/// H3: tone curve white point.
pub const TONE_WHITE_POINT: f32 = 11.52;
/// H3: 1/80, HDR units of 80 nits.
pub const HDR_NIT_SCALE: f32 = 0.0125;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplaySet {
    pub black: f32,
    pub white: f32,
    pub gray_offset: f32,
}

/// H5: valid when black >= 0 and white > black.
pub fn display_set_valid(s: DisplaySet) -> bool {
    s.black >= 0.0 && s.white > s.black
}

/// H5 fill for an invalid set: gray 0; HDR black/white = display min/max luminance; SDR 0 and 1.0.
pub fn display_set_fill(hdr: bool, min_lum: f32, max_lum: f32) -> DisplaySet {
    if hdr {
        DisplaySet { black: min_lum, white: max_lum, gray_offset: 0.0 }
    } else {
        DisplaySet { black: 0.0, white: 1.0, gray_offset: 0.0 }
    }
}

/// H3/H4: returns (white_point, gray, black, white). HDR: gray + 2, black and white x 0.0125, then the
/// peak step on white. SDR: values as set, no peak step.
pub fn display_constants(hdr: bool, s: DisplaySet, r_peak_brightness: f32) -> (f32, f32, f32, f32) {
    if hdr {
        let white = peak_adjusted_white(s.white * HDR_NIT_SCALE, s.gray_offset, r_peak_brightness);
        (TONE_WHITE_POINT, s.gray_offset + 2.0, s.black * HDR_NIT_SCALE, white)
    } else {
        (TONE_WHITE_POINT, s.gray_offset, s.black, s.white)
    }
}

/// H4: p = clamp(peak, 0, 1); min(white, max(0.72 x 2^(gray+2), 2^(4p-4) x white)).
/// `white` is already scaled by H3; `gray_offset` is the unshifted offset.
pub fn peak_adjusted_white(white: f32, gray_offset: f32, r_peak_brightness: f32) -> f32 {
    let p = r_peak_brightness.clamp(0.0, 1.0);
    let lo = 0.72 * (gray_offset + 2.0).exp2();
    white.min(lo.max((4.0 * p - 4.0).exp2() * white))
}
/// H6 [code]: the setter writes the cvar gray offset = clamp(s/100, 0, 1) x 8 - 4 (range -4..4).
/// The HDR +2 of H3 is added only to the shader constant (`display_constants`), never to the cvar.
pub fn gray_offset_cvar(s: f32) -> f32 {
    (s / 100.0).clamp(0.0, 1.0) * 8.0 - 4.0
}

/// H6 [inferred, not verified]: the Brightness Setup screen sends s = 25 + v/2 for its 0..100 slider value v,
/// so the screen spans -2..2. Fit to measured OC-4b values only; the slider ends were not clicked.
pub fn setup_slider_to_s(v: f32) -> f32 {
    25.0 + v / 2.0
}
// H1 mode table, H2 pass order, H7 PQ math: open.

// ---- 6. Window mode ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowMode {
    Framed = 0,
    BorderlessWindow = 1,
    ExclusiveFullscreen = 2,
    BorderlessFullscreen = 3,
}

/// W1/W2: mode resolution. `win10_or_newer` decides r_fullscreen_borderless < 0.
pub fn window_mode(
    r_fullscreen: i32,
    r_windowed_borderless: i32,
    r_fullscreen_borderless: i32,
    win10_or_newer: bool,
) -> WindowMode {
    if r_fullscreen == 0 {
        if r_windowed_borderless > 0 { WindowMode::BorderlessWindow } else { WindowMode::Framed }
    } else if r_fullscreen_borderless > 0 || (r_fullscreen_borderless < 0 && win10_or_newer) {
        WindowMode::BorderlessFullscreen
    } else {
        WindowMode::ExclusiveFullscreen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn b1_bloom_intensity() {
        assert_eq!(bloom_intensity(1.0, 0.7), 0.7);
        assert_eq!(bloom_intensity(0.0, 0.7), 0.0);
        assert_eq!(bloom_intensity(2.5, 2.0), 5.0);
    }

    #[test]
    fn b2_bloom_std_dev() {
        assert_eq!(bloom_std_dev(0, 0.5, 3.2), 3.2);
        assert_eq!(bloom_std_dev(1, 0.5, 3.2), 0.5);
        assert_eq!(bloom_std_dev(1, 0.0, 3.2), 0.1);
        assert_eq!(bloom_std_dev(-1, 99.0, 3.2), 6.0);
        assert_eq!(bloom_std_dev(0, 99.0, 3.2), 3.2);
    }

    #[test]
    fn b3_threshold_limit_unchanged() {
        assert_eq!(bloom_threshold_limit(1.5, 4.0), (1.5, 4.0));
    }

    #[test]
    fn d1_dof_bool() {
        assert!(dof_enabled(1));
        assert!(!dof_enabled(0));
    }

    #[test]
    fn d3_range_uniform() {
        let u = dof_range_uniform(250.909, 820.0, 8.0);
        assert_eq!(u[0], 250.909);
        assert!((u[1] - 0.0012195).abs() < 1e-7);
        assert_eq!(u[2], 8.0);
    }

    #[test]
    fn d4_taps() {
        let t = dof_tap_offsets_px(1.182);
        assert_eq!(t.len(), 9);
        assert!(t.iter().all(|&(x, _)| x == 0.0 || close(x.abs(), 1.182)));
        assert!(t.iter().all(|&(_, y)| y == 0.0 || close(y.abs(), 1.182)));
        assert!(close(DOF_TAP_WEIGHT * 9.0, 1.0));
    }

    #[test]
    fn d5_stock_keys() {
        assert_eq!((DOF_CLEAR.start_m, DOF_CLEAR.transition_m, DOF_CLEAR.filter_px), (250.909, 820.0, 1.182));
        assert_eq!((DOF_BAD_A.start_m, DOF_BAD_A.transition_m), (36.107, 330.534));
        assert_eq!((DOF_BAD_B.start_m, DOF_BAD_B.transition_m), (60.84, 380.0));
        assert!(DOF_BAD_A.start_m < DOF_CLEAR.start_m && DOF_BAD_B.start_m < DOF_CLEAR.start_m);
    }

    #[test]
    fn r2_drr_effective() {
        assert_eq!(drr_effective(8.0, 2.0, None), 8.0);
        assert_eq!(drr_effective(8.0, 2.0, Some(1.5)), 8.0);
        assert_eq!(drr_effective(8.0, 2.0, Some(-0.1)), 8.0);
        assert_eq!(drr_effective(8.0, 2.0, Some(1.0)), 2.0);
        assert_eq!(drr_effective(8.0, 2.0, Some(0.5)), 5.0);
        // the modulated value can only lower the strength
        assert_eq!(drr_effective(8.0, 20.0, Some(1.0)), 8.0);
    }

    #[test]
    fn t1_taa_modes() {
        for m in 0..=9 {
            assert_eq!(taa_enabled(m), m >= 5, "mode {m}");
        }
        assert_eq!(aa_mode(9), 6);
        assert!(smaa_enabled(1) && smaa_enabled(4) && smaa_enabled(6));
        assert!(!smaa_enabled(0) && !smaa_enabled(5));
    }

    #[test]
    fn t2_sharpen_and_tuning() {
        assert_eq!(taa_luma_sharpen(-1.0), 0.0);
        assert_eq!(taa_luma_sharpen(3.5), 3.5);
        assert_eq!(taa_tuning(-1.0), 0.0);
        assert_eq!(taa_tuning(1.0), 1.0);
        assert_eq!(taa_tuning(5.0), 2.0);
    }

    #[test]
    fn t7_halton_tables() {
        let h = jitter_halton(8);
        assert_eq!(h.len(), 8);
        let xs = [0.5f32, 0.25, 0.75, 0.125, 0.625, 0.375, 0.875, 0.0625];
        let ys = [1.0 / 3.0, 2.0 / 3.0, 1.0 / 9.0, 4.0 / 9.0, 7.0 / 9.0, 2.0 / 9.0, 5.0 / 9.0, 8.0 / 9.0];
        for i in 0..8 {
            assert!(close(h[i].0, 2.0 * xs[i] - 1.0), "x{i}");
            assert!(close(h[i].1, 2.0 * ys[i] - 1.0), "y{i}");
        }
        let h16 = jitter_halton(16);
        assert_eq!(h16.len(), 16);
        assert_eq!(&h16[..8], &h[..]);
        // n=16: base-2 inverse is 1/32
        assert!(close(h16[15].0, 2.0 / 32.0 - 1.0));
    }

    #[test]
    fn t7_r2_tables() {
        let r = jitter_r2(16);
        assert_eq!(r.len(), 16);
        assert_eq!(jitter_r2(8).len(), 8);
        // n=1: frac(1.2548777)=0.2548777, frac(1.0698403)=0.0698403
        assert!(close(r[0].0, 2.0 * 0.2548777 - 1.0));
        assert!(close(r[0].1, 2.0 * 0.0698403 - 1.0));
        // n=2: frac(2.0097554)=0.0097554, frac(1.6396806)=0.6396806
        assert!((r[1].0 - (2.0 * 0.0097554 - 1.0)).abs() < 1e-5);
        assert!((r[1].1 - (2.0 * 0.6396806 - 1.0)).abs() < 1e-5);
        for &(x, y) in &r {
            assert!((-1.0..1.0).contains(&x) && (-1.0..1.0).contains(&y));
        }
    }

    #[test]
    fn h3_display_constants() {
        let s = DisplaySet { black: 0.2, white: 1000.0, gray_offset: 0.5 };
        let (wp, g, b, w) = display_constants(true, s, 1.0);
        assert_eq!(wp, 11.52);
        assert_eq!(g, 2.5);
        assert!(close(b, 0.2 * 0.0125));
        assert!(close(w, 12.5));
        let sdr = DisplaySet { black: 0.1, white: 0.9, gray_offset: 0.5 };
        assert_eq!(display_constants(false, sdr, 0.0), (11.52, 0.5, 0.1, 0.9));
    }

    #[test]
    fn h4_peak() {
        assert!(close(peak_adjusted_white(12.5, 0.0, 1.0), 12.5));
        // p = 0: white/16 = 0.78125, floor 0.72*4 = 2.88
        assert!(close(peak_adjusted_white(12.5, 0.0, 0.0), 2.88));
        // white/16 above the floor
        assert!(close(peak_adjusted_white(160.0, 0.0, 0.0), 10.0));
        // p = 0.5: 2^-2
        assert!(close(peak_adjusted_white(40.0, 0.0, 0.5), 10.0));
        assert!(close(peak_adjusted_white(12.5, 0.0, 7.0), 12.5));
        assert!(close(peak_adjusted_white(1.0, 0.0, 0.0), 1.0));
        // gray offset 1 raises the floor to 0.72 * 2^3 = 5.76
        assert!(close(peak_adjusted_white(12.5, 1.0, 0.0), 5.76));
    }

    #[test]
    fn h6_oracle_rows() {
        let tsv = include_str!("../tests/data/ocv-newgame-brightness.tsv");
        let mut n = 0;
        for line in tsv.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            let s: f32 = f[0].parse().unwrap();
            let want: f32 = f[2].parse().unwrap();
            let got = gray_offset_cvar(s);
            assert!((got - want).abs() < 1e-5, "s={s} got {got} want {want}");
            n += 1;
        }
        assert_eq!(n, 342);
    }

    #[test]
    fn h6_gray_offset_cvar() {
        assert_eq!(gray_offset_cvar(0.0), -4.0);
        assert_eq!(gray_offset_cvar(50.0), 0.0);
        assert_eq!(gray_offset_cvar(100.0), 4.0);
        assert_eq!(gray_offset_cvar(-20.0), -4.0);
        assert_eq!(gray_offset_cvar(150.0), 4.0);
        // setup screen (inferred): v 38 -> s 44 -> -0.48; v 40 -> -0.40
        assert!(close(gray_offset_cvar(setup_slider_to_s(38.0)), -0.48));
        assert!((gray_offset_cvar(setup_slider_to_s(40.0)) + 0.40).abs() < 1e-5);
        assert_eq!(gray_offset_cvar(setup_slider_to_s(0.0)), -2.0);
        assert_eq!(gray_offset_cvar(setup_slider_to_s(100.0)), 2.0);
    }

    #[test]
    fn d3_blend_weight_and_mix() {
        assert_eq!(dof_blend_t(100.0, 250.909, 820.0), 0.0);
        assert!(dof_skipped(dof_blend_t(250.909, 250.909, 820.0)));
        assert!(close(dof_blend_t(660.909, 250.909, 820.0), 0.5));
        assert_eq!(dof_blend_t(5000.0, 250.909, 820.0), 1.0);
        let o = dof_mix([1.0, 2.0, 3.0], [3.0, 2.0, 1.0], 0.25);
        assert_eq!(o, [1.5, 2.0, 2.5]);
        assert_eq!(dof_mix([1.0, 2.0, 3.0], [9.0, 9.0, 9.0], 0.0), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn d3_compress_pair() {
        let k = dof_k(0.25);
        assert_eq!(k, 1.0);
        let c = compress([2.0, 1.0, 0.5], k);
        assert!(close(c[0], 2.0 / 3.0) && close(c[1], 1.0 / 3.0) && close(c[2], 0.5 / 3.0));
        let back = decompress(c, k);
        for (a, b) in back.iter().zip([2.0f32, 1.0, 0.5]) {
            assert!((a - b).abs() < 1e-5);
        }
        // k = 0 is the identity
        assert_eq!(compress([2.0, 1.0, 0.5], 0.0), [2.0, 1.0, 0.5]);
        // uniform taps blur to themselves
        let taps = [[0.8, 0.4, 0.2]; 9];
        let b = dof_blur(&taps, 1.0);
        assert!((b[0] - 0.8).abs() < 1e-5 && (b[1] - 0.4).abs() < 1e-5);
    }

    #[test]
    fn r3_drr_weights_and_fade() {
        assert!(close(DRR_CENTER_WEIGHT + 4.0 * DRR_TAP_WEIGHT, 1.0));
        assert!(!drr_applies(-5.0) && drr_applies(-5.1) && !drr_applies(3.0));
        let bright = [1.0, 1.0, 1.0];
        assert!(drr_mix_factor(bright, 1.0, -5.0).abs() < 1e-6);
        assert!(close(drr_mix_factor(bright, 1.0, -20.0), 1.0));
        assert!(close(drr_mix_factor(bright, 1.0, -50.0), 1.0));
        assert!(close(drr_mix_factor(bright, 1.0, -12.5), 0.5));
        // dim pixel: max x L = 0.25 -> half
        assert!(close(drr_mix_factor([0.25, 0.0, 0.0], 1.0, -20.0), 0.5));
        let o = drr_tap_offsets(2.0, 4.0);
        assert_eq!(o[0], (2.0, 2.0));
        assert_eq!(o[1], (-2.0, -2.0));
        assert_eq!(o[2], (1.0, -4.0));
        assert_eq!(o[3], (-1.0, 4.0));
        // uniform field and drr 0: plain average
        let d = [[0.4, 0.4, 0.4]; 4];
        let r = drr_reduced([0.4, 0.4, 0.4], &d, 0.0);
        assert!(close(r[0], 0.4));
        let r8 = drr_reduced([0.4, 0.4, 0.4], &d, 8.0 * 0.2645);
        assert!((r8[0] - 0.4).abs() < 1e-5);
    }

    #[test]
    fn h5_calibration_validity() {
        assert!(!display_set_valid(DisplaySet { black: -1.0, white: -1.0, gray_offset: 0.0 }));
        assert!(!display_set_valid(DisplaySet { black: 1.0, white: 1.0, gray_offset: 0.0 }));
        assert!(display_set_valid(DisplaySet { black: 0.0, white: 0.1, gray_offset: 0.0 }));
        let f = display_set_fill(true, 0.1, 600.0);
        assert_eq!((f.black, f.white, f.gray_offset), (0.1, 600.0, 0.0));
        let f = display_set_fill(false, 0.1, 600.0);
        assert_eq!((f.black, f.white, f.gray_offset), (0.0, 1.0, 0.0));
    }

    #[test]
    fn w1_w2_window_mode() {
        use WindowMode::*;
        assert_eq!(window_mode(0, 0, -1, true), Framed);
        assert_eq!(window_mode(0, -1, -1, true), Framed);
        assert_eq!(window_mode(0, 1, -1, true), BorderlessWindow);
        assert_eq!(window_mode(1, 0, 1, false), BorderlessFullscreen);
        assert_eq!(window_mode(1, 0, 0, true), ExclusiveFullscreen);
        assert_eq!(window_mode(1, 0, -1, true), BorderlessFullscreen);
        assert_eq!(window_mode(1, 0, -1, false), ExclusiveFullscreen);
        assert_eq!(Framed as i32, 0);
        assert_eq!(BorderlessWindow as i32, 1);
        assert_eq!(ExclusiveFullscreen as i32, 2);
        assert_eq!(BorderlessFullscreen as i32, 3);
    }

    fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-5)
    }

    #[test]
    fn t9_ycocg_roundtrip_and_values() {
        assert!(close3(rgb_to_ycocg([1.0, 0.0, 0.0]), [0.25, 0.5, -0.25]));
        assert!(close3(rgb_to_ycocg([0.0, 1.0, 0.0]), [0.5, 0.0, 0.5]));
        let c = [0.3, 0.7, 0.1];
        assert!(close3(ycocg_to_rgb(rgb_to_ycocg(c)), c));
    }

    #[test]
    fn t6_tonemap_inverse() {
        assert!(close3(taa_tonemap([1.0, 3.0, -2.0], 1.0), [0.5, 0.75, 0.0]));
        assert!(close3(taa_tonemap([1.0, 0.0, 0.0], 2.0), [2.0 / 3.0, 0.0, 0.0]));
        assert!(close3(taa_tonemap_invert([0.5, 0.75, 0.0], 1.0), [1.0, 3.0, 0.0]));
        let x = [0.4, 2.5, 9.0];
        assert!(close3(taa_tonemap_invert(taa_tonemap(x, 0.7), 0.7).map(|v| (v * 1e4).round() / 1e4), x));
    }

    #[test]
    fn t3_variants() {
        assert_eq!(taa_variant(0), TaaVariant::Compute);
        assert_eq!(taa_variant(1), TaaVariant::Soft);
        assert_eq!(taa_variant(2), TaaVariant::Sharp);
        assert_eq!(taa_variant(9), TaaVariant::Sharp);
        assert_eq!(taa_variant(-1), TaaVariant::Compute);
        assert_eq!(taa_variant_name(TaaVariant::Soft, false), "def.taa.compute_soft");
        assert_eq!(taa_variant_name(TaaVariant::Sharp, true), "def.taa.compute_sharp.invert_tonemap");
        assert_eq!(taa_post(TaaVariant::Soft, 0.0, 1.0, 0.3), 1.0);
        assert_eq!(taa_offset_scale(TaaVariant::Sharp, 0.5), 0.75);
        assert_eq!(taa_offset_scale(TaaVariant::Compute, 0.5), 1.0);
        // compute formula as written in T9: p = 1 - 0.5 (1 - clamp(1.5 - dmax) wR): dmax 0, wR 1 -> 1; dmax >= 1.5 -> 0.5.
        assert!(close(taa_post(TaaVariant::Compute, 0.0, 1.0, 0.0), 1.0));
        assert!(close(taa_post(TaaVariant::Compute, 2.0, 1.0, 0.0), 0.5));
        assert!(close(taa_post(TaaVariant::Compute, 2.0, 1.0, 0.5), 0.75));
    }

    #[test]
    fn t9_catmull_rom() {
        let w = catmull_rom_weights(0.0);
        assert!(w.iter().zip([0.0, 1.0, 0.0, 0.0]).all(|(a, b)| close(*a, b)));
        let w = catmull_rom_weights(0.5);
        assert!(w.iter().zip([-0.0625, 0.5625, 0.5625, -0.0625]).all(|(a, b)| close(*a, b)));
        assert!(close(w.iter().sum::<f32>(), 1.0));
        let m = catmull_rom_weights_5tap(0.5);
        assert!(close(m[1], 1.125));
    }

    #[test]
    fn t9_raw_history_and_feedback() {
        let r = taa_raw_history([0.0; 3], [1.0; 3], [0.5; 3], 0.5, 1.0);
        assert!(close3(r, [0.75; 3]));
        let r = taa_raw_history([0.2; 3], [1.0; 3], [0.5; 3], 0.0, 0.0);
        assert!(close3(r, [0.2; 3]));
        assert!(close(taa_feedback((0.9, 0.5), 1.0), 0.9));
        assert!(close(taa_feedback((0.9, 0.5), 0.0), 0.5));
        assert!(close(taa_feedback((0.9, 0.5), 0.5), 0.7));
        assert!(close3(taa_resolve_lerp([0.0; 3], [1.0; 3], 0.1), [0.1; 3]));
    }

    #[test]
    fn t9_variance_clip_and_clamp() {
        assert_eq!(taa_sigma(0.0), 1.0);
        assert_eq!(taa_sigma(1.0), 2.0);
        // Flat neighborhood: zero stddev, box collapses to the value.
        let flat = [[0.5, 0.1, -0.1]; 9];
        let (lo, hi) = taa_variance_clip(&flat, 1.0, 1.0);
        assert!(close3(lo, [0.5, 0.1, -0.1]) && close3(hi, [0.5, 0.1, -0.1]));
        // Channel 0: center 1, other eight 0 -> mean 1/9, sd = sqrt(1/9 - 1/81) = 0.31427; box 0..1 (plus min 0, full min 0).
        let mut s = [[0.0f32; 3]; 9];
        s[0][0] = 1.0;
        let (bmin, bmax) = taa_box_minmax(&s);
        assert!(close3(bmin, [0.0; 3]) && close3(bmax, [1.0, 0.0, 0.0]));
        let (lo, hi) = taa_variance_clip(&s, 1.0, 1.0);
        let sd = (1.0f32 / 9.0 - 1.0 / 81.0).sqrt();
        assert!(close(lo[0], (1.0 / 9.0 - sd).max(0.0)));
        assert!(close(hi[0], 1.0 / 9.0 + sd));
        // post 0 collapses the box to the center sample.
        let (lo0, hi0) = taa_variance_clip(&s, 1.0, 0.0);
        assert!(close(lo0[0], 1.0) && close(hi0[0], 1.0));
        // Box average of plus and full: diagonal 2 raises full max only.
        s[5][0] = 2.0;
        assert!(close(taa_box_minmax(&s).1[0], 1.5));
        // History clamp: box [0,1], raw 3 -> center .5 + 2.5/5 = 1 ... (3-.5)/(2.5/.5=5) -> 1.0; R 0 -> full clamp.
        let h = taa_clamp_history([3.0, 0.5, 0.5], [0.0; 3], [1.0; 3], 0.0);
        assert!(close3(h, [1.0, 0.5, 0.5]));
        // R 1: halfway between raw and clamped.
        let h = taa_clamp_history([3.0, 0.5, 0.5], [0.0; 3], [1.0; 3], 1.0);
        assert!(close(h[0], 2.0));
        // Inside the box: unchanged.
        assert!(close3(taa_clamp_history([0.2, 0.9, 0.5], [0.0; 3], [1.0; 3], 0.0), [0.2, 0.9, 0.5]));
    }

    #[test]
    fn t9_rectification() {
        // density 0.125 -> 0.5; wR 1; dmax 8 -> 1.0.
        assert!(close(taa_rectification(0.125, 1.0, false, 1.0, false, 8.0), 0.5));
        assert!(close(taa_rectification(0.0, 0.0, true, 1.0, false, 0.0), 1.0));
        assert!(close(taa_rectification(0.5, 0.5, false, 1.0, true, 0.0), 0.0));
        assert!(close(taa_rectification(1.0, 1.0, false, 1.0, false, 16.0), 0.0));
        assert!(close(taa_rectification(1.0, 1.0, false, 0.5, false, 12.0), 0.25));
    }

    #[test]
    fn t9_scale_box() {
        let (lo, hi) = taa_scale_box([0.0, 0.0, 0.0], [1.0, 2.0, 3.0], [0.5, 1.0, 1.0], 0.5);
        assert!(close3(lo, [0.25, 0.5, 0.5]) && close3(hi, [0.75, 1.5, 2.0]));
        let (lo, hi) = taa_scale_box([0.0; 3], [1.0; 3], [0.5; 3], 1.0);
        assert!(close3(lo, [0.0; 3]) && close3(hi, [1.0; 3]));
    }

    #[test]
    fn t9_luma_sharpen() {
        assert!(close(taa_luma_sharpen_y(0.5, [0.5; 4], 0.0), 0.5));
        // Flat input: kernel sums to 1 + 0.8003 s - 4 x 0.19995 s = 1 + 0.0005 s.
        assert!(close(taa_luma_sharpen_y(0.5, [0.5; 4], 1.0), 0.5 * 1.0005));
        assert!(close(taa_luma_sharpen_y(0.9, [0.0; 4], 1.0), 0.9 * 1.8003)); // not clamped
        assert!(close3(taa_sharpen_output(rgb_to_ycocg([0.9, 0.5, 0.1]), 2.0), [0.999, 0.999, 0.999]));
        let c = rgb_to_ycocg([0.4, 0.2, 0.1]);
        assert!(close3(taa_sharpen_output(c, c[0]), [0.4, 0.2, 0.1]));
        assert!(close3(taa_sharpen_output(c, -1.0), [0.0, 0.0, 0.0]));
        assert!(taa_luma_sharpen_y(0.0, [1.0; 4], 1.0) < 0.0);
    }

    #[test]
    fn b6_bloom_init() {
        // Ln = 2 x 1 = 2 >= 0.5; luma 1 -> k = 2 x 1 x 0.5 = 1.
        assert!(bloom_init([1.0, 1.0, 1.0], 2.0, 1.0, 0.5, 0.5).iter().all(|v| (v - 1.0).abs() < 2e-4)); // luma sums to 1.0001
        // Below threshold -> zero.
        assert!(close3(bloom_init([1.0; 3], 0.4, 1.0, 0.5, 1.0), [0.0; 3]));
        // Dark pixel: luma floor 0.05; rgb 0.02 -> k = 1 / 0.05 = 20 -> 0.4.
        assert!(close3(bloom_init([0.02; 3], 1.0, 1.0, 0.0, 1.0), [0.4; 3]));
        // sn scales Ln and the output: Ln = 1 x 2 = 2, k = 2 / 1 x 2 = 4.
        assert!(bloom_init([1.0, 1.0, 1.0], 1.0, 2.0, 0.0, 1.0).iter().all(|v| (v - 4.0).abs() < 1e-3));
        // Negative rgb clamps to 0; negative alpha clamps to 0.
        assert!(close3(bloom_init([-1.0, 0.0, 0.0], 1.0, 1.0, 0.0, 1.0), [0.0; 3]));
    }

    #[test]
    fn open_rules_are_stubs() {
        assert!(taa_jitter_table_index(5).is_none());
        assert!(bloom_blur_weights(1.0).is_none());
        assert!(bloom_pass_count(false).is_none());
        assert!(hdr_pq_encode(100.0).is_none());
    }
}
