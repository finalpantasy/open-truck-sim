//! Settled terrain rules as pure functions (specs terrain-complete.md, terrain-edges.md, terrain-noise.md,
//! terrain-vertex-colour.md; all INCOMPLETE, open rules stay out): profile expand, one grid row, grid normals,
//! stored normals, the noise lookup cell, the ground brightness, the byte packer, corner alpha and palette
//! tint, and the start of a road side's terrain strip.
//!
//! Test data under `tests/data/*.tsv` are the proof tables of the stock functions run over a grid (values
//! only). Each test is named after the spec section it checks.

/// One profile expanded to 64 rows: `h[i] = coef x height[i]`, `s[i] = step[i]`, padded with the last row
/// (terrain-complete.md 2.2).
#[derive(Debug, Clone, PartialEq)]
pub struct ExpandedProfile {
    pub h: [f32; 64],
    pub s: [f32; 64],
}

/// Profile expand (terrain-complete.md 2.2). `None` for no rows (the game aborts there). Rows past 64 are dropped.
pub fn expand_profile(heights: &[f32], steps: &[f32], coef: f32) -> Option<ExpandedProfile> {
    let n = heights.len().min(steps.len()).min(64);
    if n == 0 {
        return None;
    }
    let mut p = ExpandedProfile { h: [0.0; 64], s: [0.0; 64] };
    for i in 0..64 {
        let k = i.min(n - 1);
        p.h[i] = coef * heights[k];
        p.s[i] = steps[k];
    }
    Some(p)
}

/// Inputs of one grid row of a road side (terrain-complete.md 3.1, 4.1, 4.4).
pub struct RowSpec<'a> {
    /// Start point and unit outward direction.
    pub p: [f32; 3],
    pub d: [f32; 3],
    /// `terrain_size` as stored (decimetres).
    pub size_dm: u32,
    /// Quad columns N (vertices 0..=N).
    pub cols: usize,
    pub row: usize,
    /// Last row R.
    pub last_row: usize,
    /// Start transition length (0: none) and the row an end transition starts at.
    pub start_rows: usize,
    pub end_row: usize,
    pub cur: &'a ExpandedProfile,
    pub prev: Option<&'a ExpandedProfile>,
    pub next: Option<&'a ExpandedProfile>,
    /// Jitter factor (1.5, 0.85 or 0) and the no-noise flag.
    pub factor: f32,
    pub no_noise: bool,
}

fn blend(a: &ExpandedProfile, b: &ExpandedProfile, t: f32) -> ExpandedProfile {
    // Heights by smoothstep s = 3t^2 - 2t^3, steps linearly by t (terrain-complete.md 4.4).
    let sm = 3.0 * t * t - 2.0 * t * t * t;
    let mut o = a.clone();
    for i in 0..64 {
        o.h[i] = a.h[i] + (b.h[i] - a.h[i]) * sm;
        o.s[i] = a.s[i] + (b.s[i] - a.s[i]) * t;
    }
    o
}

/// The profile of the row: blended from `prev` over the first `start_rows`, toward `next` from `end_row`, exactly
/// `next` at and past the last row (terrain-complete.md 4.4). A missing neighbour keeps the current profile. The flag
/// says whether the row is a transition row.
fn row_profile(spec: &RowSpec) -> (ExpandedProfile, bool) {
    let (r, big_r) = (spec.row, spec.last_row);
    if let Some(prev) = spec.prev {
        if r < spec.start_rows {
            return (if r == 0 { prev.clone() } else { blend(prev, spec.cur, r as f32 / spec.start_rows as f32) }, true);
        }
    }
    if let Some(next) = spec.next {
        if r >= spec.end_row {
            if r >= big_r || big_r <= spec.end_row {
                return (next.clone(), true);
            }
            return (blend(spec.cur, next, (r - spec.end_row) as f32 / (big_r - spec.end_row) as f32), true);
        }
    }
    (spec.cur.clone(), false)
}

/// One grid row (terrain-complete.md 3.1, 4.1): the positions of vertices 0..=N. `noise(x, z)` is the height table
/// at the vertex's world position; it is read only where the jitter applies (columns 2 and up, never row 0 or the
/// last row, middle rows only when the no-noise flag is clear, transition rows always).
pub fn grid_row(spec: &RowSpec, noise: &dyn Fn(f32, f32) -> f32) -> Vec<[f32; 3]> {
    let (prof, in_transition) = row_profile(spec);
    let t = spec.size_dm as f32 * 0.1;
    let jitter_row = spec.factor != 0.0 && spec.row != 0 && spec.row != spec.last_row && (in_transition || !spec.no_noise);
    let mut out: Vec<[f32; 3]> = Vec::with_capacity(spec.cols + 1);
    out.push(spec.p);
    let (mut dist, mut clamped) = (0.0f32, false);
    for j in 0..spec.cols {
        let col = j + 1;
        if clamped {
            let last = *out.last().expect("column 0 exists");
            out.push(last);
            continue;
        }
        let next = dist + prof.s[j];
        let (d, h) = if next > t {
            clamped = true;
            (t, prof.h[j] + (prof.h[j + 1] - prof.h[j]) * (1.0 - (next - t) / prof.s[j]))
        } else {
            (next, prof.h[j + 1])
        };
        dist = d;
        let mut v = [spec.p[0] + spec.d[0] * d, spec.p[1] + spec.d[1] * d + h, spec.p[2] + spec.d[2] * d];
        if jitter_row && col >= 2 {
            v[1] += spec.factor * noise(v[0], v[2]);
        }
        out.push(v);
    }
    if t == 0.0 {
        // T = 0 puts every column on P with no height.
        out.iter_mut().for_each(|v| *v = spec.p);
    }
    out
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

/// Normals of the interior rows 1..R-1 of a grid of `rows + 1` rows x `cols + 1` columns (row-major `v`), spec
/// terrain-complete.md 5.1: central differences, side flag 0 gives `dc x dr`, flag 1 gives `dr x dc`. Rows 0 and R are
/// left at zero here (see [`edge_row_normals`]). The 50/50 average with road edge normals does not exist.
pub fn interior_normals(v: &[[f32; 3]], rows: usize, cols: usize, flag: u8) -> Vec<[f32; 3]> {
    let w = cols + 1;
    let mut out = vec![[0.0f32; 3]; v.len()];
    for r in 1..rows {
        for c in 0..=cols {
            let dr = sub(v[(r + 1) * w + c], v[(r - 1) * w + c]);
            let dc = if c == 0 {
                sub(v[r * w + 1], v[r * w])
            } else if c == cols {
                sub(v[r * w + cols], v[r * w + cols - 1])
            } else {
                sub(v[r * w + c + 1], v[r * w + c - 1])
            };
            let n = if flag == 0 { cross(dc, dr) } else { cross(dr, dc) };
            out[r * w + c] = if dot(n, n).sqrt() <= 0.02 || dot(dr, dr) <= 0.0004 || dot(dc, dc) <= 0.0004 {
                if c == 0 { [0.0, 1.0, 0.0] } else { out[r * w + c - 1] }
            } else {
                normalize(n)
            };
        }
    }
    out
}

/// Rotates the up vector (0, 1, 0) by the frame quaternion `q` = (w, x, y, z).
pub fn rotate_up(q: [f32; 4]) -> [f32; 3] {
    let (w, qv) = (q[0], [q[1], q[2], q[3]]);
    let u = [0.0, 1.0, 0.0];
    let t = cross(qv, u);
    let t2 = cross(qv, t);
    [u[0] + 2.0 * (w * t[0] + t2[0]), u[1] + 2.0 * (w * t[1] + t2[1]), u[2] + 2.0 * (w * t[2] + t2[2])]
}

/// Normals of one edge row (the first row with the item's start frame, the last with its end frame), spec
/// terrain-complete.md 5.2: the frame's up vector minus its part along the row, normalized. `row` is the row's
/// `cols + 1` vertices. No side flag. All components under 1e-5 (or a zero-length step, not stated by the spec):
/// the previous column's normal; column 0 takes the up vector.
pub fn edge_row_normals(row: &[[f32; 3]], frame: [f32; 4]) -> Vec<[f32; 3]> {
    let u = rotate_up(frame);
    let n = row.len();
    let mut out: Vec<[f32; 3]> = Vec::with_capacity(n);
    for j in 0..n {
        let d = if j + 1 < n { sub(row[j + 1], row[j]) } else { sub(row[j - 1], row[j]) };
        let k = dot(u, d) / dot(d, d);
        let m = [u[0] - k * d[0], u[1] - k * d[1], u[2] - k * d[2]];
        let tiny = m.iter().all(|c| c.abs() < 1e-5) || !m.iter().all(|c| c.is_finite());
        out.push(if tiny { if j == 0 { u } else { out[j - 1] } } else { normalize(m) });
    }
    out
}

/// Writes the item's stored normals over the computed ones (terrain-complete.md 5.4). Key: low 16 bits row, high
/// 16 bits column; vertex = column + (cols + 1) x row; column > cols or row > rows are skipped.
pub fn apply_stored_normals(normals: &mut [[f32; 3]], rows: usize, cols: usize, stored: &[(u32, [f32; 3])]) {
    for &(key, n) in stored {
        let (row, col) = ((key & 0xffff) as usize, (key >> 16) as usize);
        if col > cols || row > rows {
            continue;
        }
        if let Some(slot) = normals.get_mut(col + (cols + 1) * row) {
            *slot = n;
        }
    }
}

/// The noise lookup cell at a vertex (terrain-complete.md 4.2): `(branch, i, j)` with branch 1 the plain lookup, 2 the
/// shifted one (both far negative). `ox`, `oz` are the item origin in the map's 1/256 m integers; `x`, `z` the vertex's
/// local metres. All f32, in the spec's order. The cell is the low 8 bits of the two's-complement integers.
pub fn noise_cell(ox: i32, oz: i32, x: f32, z: f32) -> (u8, usize, usize) {
    let (fx, fz) = (ox as f32 * 0.003_906_25, oz as f32 * 0.003_906_25);
    let (wx, wz) = (fx + x, fz + z);
    let (branch, cx, cz) = if wx >= -31100.0 || wz >= -5450.0 {
        (1, (wx + 0.5).floor(), (wz + 0.5).floor())
    } else {
        (2, ((fx + 43402.5) + x).floor(), ((fz + 28089.5) + z).floor())
    };
    (branch, (cx as i32 & 255) as usize, (cz as i32 & 255) as usize)
}

/// Ground brightness from a colour-table noise value (terrain-complete.md 6.1): `b = n x 0.2 + 0.5`, upper clamp only.
pub fn brightness_of(n: f32) -> f32 {
    (n * 0.2 + 0.5).min(1.0)
}

/// Ground brightness at a vertex: the colour table at the cell of `(origin x 1/256 + x + 0.5, ...)` with a plain mask
/// and no shifted branch (terrain-complete.md 6.1).
pub fn brightness(ox: i32, oz: i32, x: f32, z: f32) -> f32 {
    let (wx, wz) = (ox as f32 * 0.003_906_25 + x + 0.5, oz as f32 * 0.003_906_25 + z + 0.5);
    let (i, j) = ((wx.floor() as i32 & 255) as usize, (wz.floor() as i32 & 255) as usize);
    brightness_of(crate::terrain::colour_table_cell(i, j))
}

/// One colour channel to a byte: `floor(x x 255 + 0.5)` clamped to 0..255 (terrain-complete.md 6.1).
pub fn channel_byte(x: f32) -> u8 {
    (x * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8
}

/// The byte packer: red in the low byte, then green, blue (terrain-complete.md 6.1).
pub fn pack_rgb(r: f32, g: f32, b: f32) -> u32 {
    u32::from(channel_byte(r)) | u32::from(channel_byte(g)) << 8 | u32::from(channel_byte(b)) << 16
}

/// Palette entry to a linear tint (terrain-complete.md 6.3). `None` for the sentinel (low 24 bits 0xffffff): no palette
/// factor.
pub fn palette_tint(entry: u32) -> Option<[f32; 3]> {
    if entry & 0x00ff_ffff == 0x00ff_ffff {
        return None;
    }
    let ch = |shift: u32| {
        let c = ((entry >> shift & 0xff) as f32 * 0.003_921_569).clamp(0.0, 1.0);
        if c > 0.04045 { (c * 0.947_867_33 + 0.052_132_703).powf(2.4) } else { c * 0.077_399_38 }
    };
    Some([ch(0), ch(8), ch(16)])
}

/// Corner flag bit of the quad word for corners k0..k3 = (r, c), (r+1, c), (r, c+1), (r+1, c+1)
/// (terrain-complete.md 6.3).
pub fn corner_flag(word: u32, k: usize) -> bool {
    word >> [9, 11, 8, 10][k] & 1 != 0
}

/// Vertex alpha of corner `k`: 255 when the use-B flag is set, else 0; forced 255 for alpha-opacity or decal-over
/// slots (terrain-complete.md 6.3).
pub fn corner_alpha(word: u32, k: usize, forced: bool) -> u8 {
    if forced || corner_flag(word, k) { 255 } else { 0 }
}

/// Palette index (4-bit nibble) of corner `k` (terrain-complete.md 6.3).
pub fn corner_palette_index(word: u32, k: usize) -> usize {
    (word >> [12, 20, 16, 24][k] & 0xf) as usize
}

/// Vertex rgb bytes of a corner: grid grey x slot tint x palette tint, repacked (terrain-complete.md 6.3). The slot
/// tint source is open (RUN TC-R3): the caller passes it (1.0 when unknown).
pub fn corner_rgb(grey_byte: u8, slot_tint: [f32; 3], palette: Option<[f32; 3]>) -> [u8; 3] {
    let g = f32::from(grey_byte) * 0.003_921_569;
    let p = palette.unwrap_or([1.0; 3]);
    [0, 1, 2].map(|k| channel_byte(g * slot_tint[k] * p[k]))
}

/// A piece of a road edge model: its x range in model space and whether it is a decal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgePiece {
    pub min_x: f32,
    pub max_x: f32,
    pub decal: bool,
}

/// x extent of an edge model over its shown, non-decal pieces (terrain-edges.md round 5): `max - min`, 0 with none.
pub fn edge_model_extent(pieces: &[EdgePiece]) -> f32 {
    let shown: Vec<&EdgePiece> = pieces.iter().filter(|p| !p.decal).collect();
    if shown.is_empty() {
        return 0.0;
    }
    let lo = shown.iter().map(|p| p.min_x).fold(f32::INFINITY, f32::min);
    let hi = shown.iter().map(|p| p.max_x).fold(f32::NEG_INFINITY, f32::max);
    hi - lo
}

/// Whether a model part name is a shown non-decal piece of an edge model: `tran*`, `vis*` or `_*`
/// (terrain-edges.md round 5).
pub fn is_shown_edge_part(name: &str) -> bool {
    !name.starts_with("decal") && (name.starts_with("tran") || name.starts_with("vis") || name.starts_with('_'))
}

/// Distance of a road side's terrain strip from the centre line (terrain-edges.md section 1, round 5): the edge model's
/// origin (the template's outer edge, `outer_edge`) plus the edge model's extent over its non-decal shown pieces; the
/// road_edge `width` field is not read. No edge model: extent 0.
pub fn terrain_strip_start(outer_edge: f32, edge: Option<&[EdgePiece]>) -> f32 {
    outer_edge + edge.map_or(0.0, edge_model_extent)
}

/// Largest and smallest x of a template model over its shown pieces (model space).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TemplateRange {
    pub min_x: f32,
    pub max_x: f32,
}

/// The three terms of the strip start that stock data shows as 0 to 0.01 m (terrain-complete.md 3.2; RUN TC-R2b): two
/// additive terms never assigned in the read and the random width jitter. Named so the build can feed them later.
pub const TC_R2B_ADDITIVE_TERMS: f32 = 0.0;

/// Distance of the road's RIGHT terrain strip from the centre line (terrain-complete.md 3.2): half the median width (the
/// look's centre offset, applied to both sides) + the right template's largest x + the `right_edge_right` extent.
pub fn right_strip_start(half_median: f32, right_template: TemplateRange, right_edge_right: Option<&[EdgePiece]>) -> f32 {
    half_median + terrain_strip_start(right_template.max_x, right_edge_right) + TC_R2B_ADDITIVE_TERMS
}

/// Distance of the road's LEFT terrain strip from the centre line (terrain-complete.md 3.2, measured on 838 stock
/// sectors): with a left template, half the median width + its largest x + the `left_edge_left` extent; without one,
/// |smallest x of the right template| + the `right_edge_left` extent (us_tmpl12: 5.5 + 1.0 = 6.5 m; `half_median` is 0
/// there). The TC-R2b terms and the jitter are 0 in stock data ([`TC_R2B_ADDITIVE_TERMS`]).
pub fn left_strip_start(half_median: f32, left_template: Option<TemplateRange>, right_template: TemplateRange, left_edge_left: Option<&[EdgePiece]>, right_edge_left: Option<&[EdgePiece]>) -> f32 {
    let base = match left_template {
        Some(t) => half_median + terrain_strip_start(t.max_x, left_edge_left),
        None => terrain_strip_start(right_template.min_x.abs(), right_edge_left),
    };
    base + TC_R2B_ADDITIVE_TERMS
}

// Spec stubs, no code here (no numbers invented):
// terrain-complete.md 5.3: prefab node column-0 normals from the border array, source open, RUN TC-R6.
// terrain-complete.md 8: UVs are world-space texgen in the shader (ground vertices carry none); whether the QuadMaterial
// rotation turns the texture is open, RUN TC-R4.
// terrain-complete.md 9: prefab node ground builds in the item builder, not this file; bent-corner height H open, RUN TC-R6.
// terrain-complete.md 10: road-template transition pieces build in the item builder, not this file.
// terrain-complete.md 12: the open list; every entry there is a RUN id (TN-1, TC-R2 .. TC-R10) and stays unbuilt.

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Parses a proof table: header names to column positions, rows as f64 (hex and non-numbers become NaN).
    fn table(text: &'static str) -> (HashMap<&'static str, usize>, Vec<Vec<f64>>) {
        let mut lines = text.lines();
        let head: HashMap<&str, usize> = lines.next().expect("header").split('\t').enumerate().map(|(i, h)| (h, i)).collect();
        let rows = lines.filter(|l| !l.trim().is_empty()).map(|l| l.split('\t').map(|c| c.trim().parse::<f64>().unwrap_or(f64::NAN)).collect()).collect();
        (head, rows)
    }

    /// Column index by a built name.
    fn col(h: &HashMap<&str, usize>, name: &str) -> usize {
        *h.get(name).unwrap_or_else(|| panic!("no column {name}"))
    }

    const ROW: &str = include_str!("../tests/data/terrainedge-row.tsv");
    const ROWSTEPS: &str = include_str!("../tests/data/terrainedge-rowsteps.tsv");
    const ROWTRUE: &str = include_str!("../tests/data/terrainedge-rowtrue.tsv");
    const PROFILE: &str = include_str!("../tests/data/terrainedge-profile.tsv");
    const NINT: &str = include_str!("../tests/data/terrainedge-nint.tsv");
    const NEDGE: &str = include_str!("../tests/data/terrainedge-nedge.tsv");
    const PACK: &str = include_str!("../tests/data/terrainedge-pack.tsv");
    const BRIGHT: &str = include_str!("../tests/data/terrainedge-bright.tsv");
    const BRIGHT_N: &str = include_str!("../tests/data/terrainedge-bright-n.tsv");
    const BRIGHT_TRUE: &str = include_str!("../tests/data/terrainedge-brighttrue.tsv");
    const TABLES_IJ: &str = include_str!("../tests/data/terrainedge-tables-ij.tsv");
    const LOOKUP: &str = include_str!("../tests/data/terrainnoise-lookup-check.tsv");

    /// The raw 16 rows of the table row `r`, expanded.
    fn expand_row(r: &[f64], h: &HashMap<&str, usize>, n: usize, coef: f64) -> Option<ExpandedProfile> {
        let heights: Vec<f32> = (0..n.min(16)).map(|i| r[col(h, &format!("h{i}"))] as f32).collect();
        let steps: Vec<f32> = (0..n.min(16)).map(|i| r[col(h, &format!("s{i}"))] as f32).collect();
        expand_profile(&heights, &steps, coef as f32)
    }

    /// Profile `prof` (the table's profile index) at `coef`, from the profile proof table.
    fn profile_of(prof: f64, coef: f64) -> ExpandedProfile {
        let (h, rows) = table(PROFILE);
        let r = rows.iter().find(|r| r[col(&h, "prof")] == prof && r[col(&h, "n")] == 16.0 && r[col(&h, "coef")] == 1.0).expect("profile row");
        expand_row(r, &h, 16, coef).expect("rows")
    }

    fn close(a: f32, b: f64, tol: f64, what: &str) {
        assert!((f64::from(a) - b).abs() <= tol * (1.0 + b.abs()), "{what}: got {a}, want {b}");
    }

    // terrain-complete.md 2.2
    // terrain-complete.md 2
    #[test]
    fn te_p1_profile_expand() {
        let (h, rows) = table(PROFILE);
        let mut checked = 0;
        for r in &rows {
            let n = r[col(&h, "n")] as usize;
            let got = expand_row(r, &h, n, r[col(&h, "coef")]);
            if n == 0 {
                assert!(got.is_none(), "n = 0 aborts");
                continue;
            }
            let p = got.expect("rows");
            for i in [0usize, 1, 2, 3, 4, 15, 16, 63] {
                if let (Some(&hc), Some(&sc)) = (h.get(format!("H{i}").as_str()), h.get(format!("S{i}").as_str())) {
                    close(p.h[i], r[hc], 1e-5, &format!("n {n} H{i}"));
                    close(p.s[i], r[sc], 1e-5, &format!("n {n} S{i}"));
                    checked += 1;
                }
            }
        }
        assert!(checked >= 100, "only {checked} values checked");
        assert!(expand_profile(&[], &[], 1.0).is_none());
    }

    fn row_spec<'a>(r: &[f64], h: &HashMap<&str, usize>, cur: &'a ExpandedProfile, prev: Option<&'a ExpandedProfile>, next: Option<&'a ExpandedProfile>) -> RowSpec<'a> {
        RowSpec {
            p: [100.0, 5.0, 200.0],
            d: [0.8, 0.0, 0.6],
            size_dm: r[col(h, "size")] as u32,
            cols: r[col(h, "cols")] as usize,
            row: r[col(h, "row")] as usize,
            last_row: r[col(h, "lastrow")] as usize,
            start_rows: r[col(h, "startrows")] as usize,
            end_row: r[col(h, "endrow")] as usize,
            cur,
            prev,
            next,
            factor: r[col(h, "noise")] as f32,
            no_noise: r[col(h, "flag")] != 0.0,
        }
    }

    fn check_row(got: &[[f32; 3]], r: &[f64], h: &HashMap<&str, usize>, tol: f64, what: &str) {
        for (c, v) in got.iter().enumerate() {
            for (a, ax) in ["x", "y", "z"].iter().enumerate() {
                close(v[a], r[col(h, &format!("c{c}{ax}"))], tol, &format!("{what} c{c}{ax}"));
            }
        }
    }

    // terrain-complete.md 3
    // terrain-complete.md 3.1
    #[test]
    fn te_r1_row_generator_no_transition_rows() {
        // Every oracle row outside a transition (the neighbour profiles are not in the proof table), noise value 1.
        let cur = profile_of(1.0, 1.0);
        let (h, rows) = table(ROW);
        let mut checked = 0;
        for r in &rows {
            let (row, ls, le) = (r[col(&h, "row")], r[col(&h, "startrows")], r[col(&h, "endrow")]);
            if row < ls || row >= le {
                continue;
            }
            let got = grid_row(&row_spec(r, &h, &cur, None, None), &|_, _| 1.0);
            check_row(&got, r, &h, 2e-6, &format!("row {r:?}"));
            checked += 1;
        }
        assert!(checked >= 200, "only {checked} rows checked");
    }

    #[test]
    fn te_r1b_row_steps_blend() {
        // Start transition from profile 38 (steps 20) into profile 1: heights by smoothstep, steps linear.
        let (cur, prev) = (profile_of(1.0, 1.0), profile_of(38.0, 1.0));
        let (h, rows) = table(ROWSTEPS);
        for r in &rows {
            let got = grid_row(&row_spec(r, &h, &cur, Some(&prev), None), &|_, _| 0.0);
            check_row(&got, r, &h, 2e-6, &format!("rowsteps row {}", r[col(&h, "row")]));
        }
        assert_eq!(rows.len(), 5);
    }

    // terrain-complete.md 1
    #[test]
    fn te_r1_row_spec_vectors() {
        let cur = profile_of(1.0, 1.0);
        let mk = |size_dm: u32, cols: usize| RowSpec { p: [100.0, 5.0, 200.0], d: [0.8, 0.0, 0.6], size_dm, cols, row: 4, last_row: 16, start_rows: 0, end_row: 12, cur: &cur, prev: None, next: None, factor: 0.0, no_noise: false };
        let g = grid_row(&mk(42, 4), &|_, _| 0.0);
        let want = [[100.0, 5.0, 200.0], [100.8, 5.05, 200.6], [101.6, 4.7, 201.2], [102.4, 5.1, 201.8], [103.36, 5.64, 202.52]];
        for (a, b) in g.iter().zip(want) {
            for k in 0..3 {
                close(a[k], f64::from(b[k]), 1e-5, "T 4.2");
            }
        }
        let g = grid_row(&mk(25, 4), &|_, _| 0.0);
        assert_eq!(g[3], g[4], "clamped copies are exact");
        close(g[3][0], 102.0, 1e-5, "T 2.5 x");
        // T = 0: every column on P.
        assert!(grid_row(&mk(0, 4), &|_, _| 0.0).iter().all(|v| *v == [100.0, 5.0, 200.0]));
    }

    // terrain-complete.md 4
    #[test]
    fn te_r2_jitter_with_real_noise() {
        // Real table noise at the world position (terrain-complete.md 4.1 values), rows outside transitions.
        let (h, rows) = table(ROWTRUE);
        let cur = profile_of(1.0, 1.0);
        let mut n = 0;
        for r in &rows {
            if r[col(&h, "startrows")] > r[col(&h, "row")] || r[col(&h, "row")] >= r[col(&h, "endrow")] {
                continue;
            }
            let mut spec = row_spec(r, &h, &cur, None, None);
            spec.p = [r[col(&h, "px")] as f32, 5.0, r[col(&h, "pz")] as f32];
            let got = grid_row(&spec, &|x, z| {
                let (_, i, j) = noise_cell(0, 0, x, z);
                crate::terrain::height_table_cell(i, j)
            });
            check_row(&got, r, &h, 1e-4, &format!("rowtrue {r:?}"));
            n += 1;
        }
        assert!(n >= 10, "only {n} rows");
    }

    fn grid4(r: &[f64], h: &HashMap<&str, usize>) -> Vec<[f32; 3]> {
        let mut v = Vec::new();
        for i in 0..4 {
            for j in 0..4 {
                v.push([0, 1, 2].map(|a| r[col(h, &format!("{}{i}{j}", ["x", "y", "z"][a]))] as f32));
            }
        }
        v
    }

    // terrain-complete.md 5
    // terrain-complete.md 5.1
    #[test]
    fn te_n1_interior_normals() {
        let (h, rows) = table(NINT);
        for r in &rows {
            let v = grid4(r, &h);
            let n = interior_normals(&v, 3, 3, r[col(&h, "flag")] as u8);
            for i in 1..3 {
                for j in 0..4 {
                    for a in 0..3 {
                        let want = r[col(&h, &format!("n{i}{j}{}", ["x", "y", "z"][a]))];
                        close(n[i * 4 + j][a], want, 1e-5, &format!("flag {} grid {} n{i}{j}", r[col(&h, "flag")], r[col(&h, "grid")]));
                    }
                }
            }
        }
        assert_eq!(rows.len(), 18);
    }

    // terrain-complete.md 5.2
    // terrain-complete.md 12b
    #[test]
    fn te_n2_edge_row_normals() {
        let (h, rows) = table(NEDGE);
        for r in &rows {
            let v = grid4(r, &h);
            let q = |s: &str| [0, 1, 2, 3].map(|k| r[col(&h, &format!("{}{}", ["a", "b", "c", "d"][k], s))] as f32);
            for (row, frame) in [(0usize, q("0")), (3, q("1"))] {
                let n = edge_row_normals(&v[row * 4..row * 4 + 4], frame);
                for j in 0..4 {
                    for a in 0..3 {
                        let want = r[col(&h, &format!("n{row}{j}{}", ["x", "y", "z"][a]))];
                        close(n[j][a], want, 1e-5, &format!("nedge grid {} row {row} col {j}", r[col(&h, "grid")]));
                    }
                }
            }
        }
        assert_eq!(rows.len(), 34);
    }

    // terrain-complete.md 5.4
    #[test]
    fn s5_4_stored_normals_key() {
        let mut n = vec![[0.0, 1.0, 0.0]; 3 * 4];
        let stored = [(1u32 << 16 | 2, [0.5, 0.5, 0.0]), (5 << 16, [9.0; 3]), (9, [9.0; 3])];
        apply_stored_normals(&mut n, 2, 2, &stored);
        assert_eq!(n[1 + 3 * 2], [0.5, 0.5, 0.0]);
        assert_eq!(n.iter().filter(|v| **v != [0.0, 1.0, 0.0]).count(), 1);
    }

    #[test]
    fn tc_c1_brightness_formula() {
        let (h, rows) = table(BRIGHT);
        // Rows at another cell read a synthetic table not in the proof file: only the formula rows (cell 0, 0) are checked here.
        let rows: Vec<_> = rows.into_iter().filter(|r| r[col(&h, "ox")] == 0.0 && r[col(&h, "oz")] == 0.0 && r[col(&h, "vx")] == 0.0 && r[col(&h, "vz")] == 0.0).collect();
        for r in &rows {
            close(brightness_of(r[col(&h, "n0")] as f32), r[col(&h, "b")], 1e-6, &format!("bright {r:?}"));
        }
        assert!(rows.len() >= 8);
    }

    #[test]
    fn tc_c1_brightness_real_cells() {
        let (h, rows) = table(BRIGHT_TRUE);
        for r in &rows {
            close(brightness(0, 0, r[col(&h, "vx")] as f32, r[col(&h, "vz")] as f32), r[col(&h, "b")], 1e-6, &format!("brighttrue {r:?}"));
        }
        assert!(rows.len() >= 50);
    }

    #[test]
    fn tc_c2_byte_packer() {
        let head: HashMap<&str, usize> = PACK.lines().next().expect("header").split('\t').enumerate().map(|(i, h)| (h, i)).collect();
        for line in PACK.lines().skip(1) {
            let f: Vec<&str> = line.split('\t').collect();
            let want = u32::from_str_radix(f[head["rgb"]].trim_start_matches("0x"), 16).expect("hex");
            let p = |k: &str| f[head[k]].parse::<f32>().expect("number");
            assert_eq!(pack_rgb(p("r"), p("g"), p("b")), want, "{line}");
        }
    }

    // terrain-complete.md 11
    // terrain-complete.md 13
    #[test]
    fn tn_1_tables_bit_exact_over_all_cells() {
        // Both 256 x 256 tables, bit for bit (terrain-noise.md 1.2; terrain-complete.md 4.3: pairwise S, real halves).
        let (h, rows) = table(TABLES_IJ);
        assert_eq!(rows.len(), 65_536);
        let (mut bad_t, mut bad_tc) = (0, 0);
        for r in &rows {
            let (i, j) = (r[col(&h, "i")] as usize, r[col(&h, "j")] as usize);
            if crate::terrain::height_table_cell(i, j).to_bits() != r[col(&h, "T_bits")] as u32 {
                bad_t += 1;
            }
            if crate::terrain::colour_table_cell(i, j).to_bits() != r[col(&h, "Tc_bits")] as u32 {
                bad_tc += 1;
            }
        }
        assert_eq!((bad_t, bad_tc), (0, 0), "cells differing from the oracle: T {bad_t}, Tc {bad_tc}");
    }

    // terrain-complete.md 4.2
    #[test]
    fn tn_1_lookup_cells() {
        let (h, rows) = table(LOOKUP);
        for r in &rows {
            let (b, i, j) = noise_cell(r[col(&h, "ox_256")] as i32, r[col(&h, "oz_256")] as i32, r[col(&h, "x")] as f32, r[col(&h, "z")] as f32);
            assert_eq!((f64::from(b), i as f64, j as f64), (r[col(&h, "branch")], r[col(&h, "cell_i")], r[col(&h, "cell_j")]), "lookup {r:?}");
        }
        assert!(rows.len() > 10_000);
    }

    // terrain-complete.md 2.1
    #[test]
    fn s6_3_corner_flags_alpha_and_palette() {
        // k0 bit 9, k1 bit 11, k2 bit 8, k3 bit 10; nibbles k0 12-15, k1 20-23, k2 16-19, k3 24-27.
        for k in 0..4 {
            let w = 1u32 << [9, 11, 8, 10][k];
            assert_eq!((0..4).filter(|&c| corner_alpha(w, c, false) == 255).count(), 1);
            assert_eq!(corner_alpha(w, k, false), 255);
            assert_eq!(corner_alpha(0, k, false), 0);
            assert_eq!(corner_alpha(0, k, true), 255, "forced for alpha-opacity or decal-over slots");
        }
        let w = 0x1 << 12 | 0x2 << 20 | 0x3 << 16 | 0x4 << 24;
        assert_eq!([0, 1, 2, 3].map(|k| corner_palette_index(w, k)), [1, 2, 3, 4]);
    }

    #[test]
    fn s6_3_palette_tint() {
        let t = palette_tint(0x00ca_caec).expect("tint");
        close(t[0], 0.8388, 1e-3, "red 0xec");
        close(t[1], 0.5906, 1e-3, "green 0xca");
        close(t[2], 0.5906, 1e-3, "blue 0xca");
        assert_eq!(palette_tint(0x00ff_ffff), None, "sentinel: no palette factor");
        assert_eq!(palette_tint(0xff00_0000 | 0x00ff_ffff), None, "bits 24-31 unused");
        assert_eq!(palette_tint(0), Some([0.0; 3]));
        close(palette_tint(10).expect("tint")[0], 10.0 * 0.003_921_569 * 0.077_399_38, 1e-6, "linear part");
        assert_eq!(corner_rgb(128, [1.0; 3], None), [128; 3]);
        assert_eq!(corner_rgb(255, [1.0; 3], Some([0.5, 0.25, 1.0])), [128, 64, 255]);
    }


    // terrain-complete.md 3.2
    #[test]
    fn s3_2_left_and_right_strip_start_stock_cases() {
        // Template x ranges and edge extents from the spec text (3.2), edges as one shown piece of the stated extent.
        let edge = |w: f32| [EdgePiece { min_x: 0.0, max_x: w, decal: false }];
        let (sh, kb_dirt) = (edge(1.0), edge(0.5));
        let r12 = TemplateRange { min_x: -5.5, max_x: 8.0 };
        // us_tmpl12 + sh, no left template: L 6.50 / R 9.00.
        assert!((left_strip_start(0.0, None, r12, None, Some(&sh)) - 6.5f32).abs() < 1e-4);
        assert!((right_strip_start(0.0, r12, Some(&sh)) - 9.0f32).abs() < 1e-4);
        // us_tmpl11 (x -5.5 to 3.5): L 6.50 / R 4.50.
        let r11 = TemplateRange { min_x: -5.5, max_x: 3.5 };
        assert_eq!((left_strip_start(0.0, None, r11, None, Some(&sh)), right_strip_start(0.0, r11, Some(&sh))), (6.5, 4.5));
        // us_tmpl13 (x -10.0 to 8.0): L 11.00 / R 9.00.
        let r13 = TemplateRange { min_x: -10.0, max_x: 8.0 };
        assert_eq!((left_strip_start(0.0, None, r13, None, Some(&sh)), right_strip_start(0.0, r13, Some(&sh))), (11.0, 9.0));
        // us_tmpl2343: median 4.5 (half 2.25), right template max x 16.7, left template max x 12.2.
        let right = TemplateRange { min_x: -5.5, max_x: 16.7 };
        let left = TemplateRange { min_x: -5.5, max_x: 12.2 };
        assert!((right_strip_start(2.25, right, Some(&sh)) - 19.95f32).abs() < 1e-4);
        assert!((left_strip_start(2.25, Some(left), right, Some(&sh), Some(&sh)) - 15.45f32).abs() < 1e-4);
        assert!((left_strip_start(2.25, Some(left), right, Some(&kb_dirt), Some(&sh)) - 14.95f32).abs() < 1e-4);
        // The left edge slot is unused without a left template; no edge model: the template term only.
        assert!((left_strip_start(0.0, None, r12, Some(&kb_dirt), Some(&sh)) - 6.5f32).abs() < 1e-4);
        assert!((left_strip_start(0.0, None, r12, None, None) - 5.5f32).abs() < 1e-4);
    }

    // terrain-complete.md 12b
    #[test]
    fn tc_c1_brightness_marker_cells() {
        // 12b: 98 rows with the cell the 4.2 rule picks (cx, cz), the value n there, and b = 0.5 + 0.2 n, upper clamp only.
        let (h, rows) = table(BRIGHT_N);
        assert_eq!(rows.len(), 98);
        for r in &rows {
            let (ox, oz) = (r[col(&h, "ox")] as i32, r[col(&h, "oz")] as i32);
            let (wx, wz) = (ox as f32 * 0.003_906_25 + r[col(&h, "vx")] as f32 + 0.5, oz as f32 * 0.003_906_25 + r[col(&h, "vz")] as f32 + 0.5);
            let cell = ((wx.floor() as i32 & 255) as f64, (wz.floor() as i32 & 255) as f64);
            assert_eq!(cell, (r[col(&h, "cx")], r[col(&h, "cz")]), "cell of {r:?}");
            close(brightness_of(r[col(&h, "n")] as f32), r[col(&h, "b_expect")], 1e-6, &format!("marker {r:?}"));
            close(brightness_of(r[col(&h, "n")] as f32), r[col(&h, "b")], 1e-6, &format!("marker b {r:?}"));
        }
    }
    #[test]
    fn s1_terrain_strip_start() {
        // us_tmpl12 + shoulder: origin 8.0, shown non-decal pieces 0..1, decals -0.82..0.67 excluded: 9.0 m.
        let sh = [EdgePiece { min_x: 0.0, max_x: 1.0, decal: false }, EdgePiece { min_x: 0.0, max_x: 1.0, decal: false }, EdgePiece { min_x: -0.8212, max_x: 0.6707, decal: true }];
        assert_eq!(edge_model_extent(&sh), 1.0);
        assert_eq!(terrain_strip_start(8.0, Some(&sh)), 9.0);
        assert_eq!(terrain_strip_start(8.0, None), 8.0);
        assert!(is_shown_edge_part("tran_a_5") && is_shown_edge_part("vis") && is_shown_edge_part("_x") && !is_shown_edge_part("decal_5m"));
    }
}
