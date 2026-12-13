//! Terrain cross-section: heights from `terrain_profile` definitions and the
//! per-vertex position overrides stored in a side's quad grid.
//!
//! # Sources
//!
//! - Public: TruckLib (`TruckLib/ScsMap/TerrainQuadData.cs`, `EdgeTerrain.cs`,
//!   `RoadTerrain.cs`, MIT): the quad grid holds `Rows` x `Cols` quads, the
//!   row widths run 1, 1, 1, 2, 6, 6, 10, 10, 10, ... metres away from the
//!   road, `Coefficient` is the "vertical scale coefficient of the terrain
//!   profile", and the vertex offsets are `(x: u16, y: u16, Vector3)` records
//!   "relative to the position of the backward node" (a TODO in TruckLib says
//!   the encoding is hard to work with).
//! - Public: the SCS modding wiki "Definition files" / "Unit (sii) format".
//! - Roadwright (own code, `rw-scsmap` item layout, `rw-edit` `editor/defs.rs`
//!   reading the `step` list, `docs/format-notes.md` column counts per terrain
//!   size).
//! - Measured on the local ATS 1.62 install by reading its own files at test
//!   time (nothing from it is copied here): see "Format facts".
//!
//! # Format facts
//!
//! `def/world/terrain_profile.sii` (ATS 1.62: 130 units named
//! `terrain.profileN`, plus a few `profileNNuk`-style names) holds one unit
//! per profile, keyed by the map token (`profile0`, `profile15`, ...):
//!
//! ```text
//! terrain_profile : terrain.profile12 {
//!     name: "hills2"
//!     height[]: 0      step[]: 1
//!     height[]: -0.2   step[]: 1
//!     ...
//! }
//! ```
//!
//! `height[]` and `step[]` are paired lists (usually 16 entries, 6..38 seen).
//! Terrain-edges TE-P1 and TE-R1 [code, oracle]: column 0 is the row's start point itself and `height[0]` is never
//! used; column j >= 1 sits at the sum of `step[0..j-1]` from the road edge with height `coef x height[j]`. The last
//! column is clamped to the terrain size, its height interpolated linearly between the two columns it falls between
//! (a profile that does not start at 0 does not lift column 0). Heights reach -680..395 m.
//! The profile heights are
//! multiplied by the road's per-side `*_profile_coef` / `TerrainSide.profile_coef`.
//!
//! The number of columns is the count of steps needed to reach the terrain
//! size (`terrain_size`, metres): the last vertex is clamped to the size, its
//! height is that column's height. So 6 and 10 m give 5 columns, 20 m gives 7,
//! 50 m gives 10 with profile0. A `QuadInfo` has `size_x` = columns across and
//! `size_y` = segments along the item. Vertices are therefore
//! `(size_x + 1)` across by `(size_y + 1)` along.
//!
//! Vertex offsets (`QuadInfo.offsets`, only for vertices the author moved):
//! `x` is the vertex index ALONG the item (0..=size_y), `y` the vertex index
//! ACROSS it (0..=size_x, 0 = road edge). Measured: with `size_x = 6`,
//! `size_y = 1` the y values reach 6 and x only 0 and 1. `value` is an
//! absolute position, not a delta from the profile vertex: relative to the
//! backward node (node0), in world axes (not node-local), and its Y replaces
//! the profile height entirely (it includes road elevation). Checked: a
//! vertex at along 0, across 2 sits at about 8.7 m right of node0 (world -x for
//! a road running +z), at height equal to the node's, and the left side of a
//! road running +z has +x values.
//!
//! # Approximated
//!
//! - Heights between vertices are linear; the game's row interpolation is
//!   not known.
//! - A missing profile gives height 0 (flat), as the game's default `profile0`
//!   is flat.

use wts_formats::sii::Unit;
use wts_formats::map::common::QuadInfo;

/// One terrain cross-section: column widths and the height at the inner edge
/// of each column, before the per-item coefficient.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profile {
    pub name: String,
    /// Width of each column, metres, from the road edge outward.
    pub steps: Vec<f32>,
    /// Height above the road edge at the inner end of each column, metres: `heights[0]` is the
    /// road-edge vertex, `heights[k]` the vertex `steps[..k]` summed away from it.
    pub heights: Vec<f32>,
}

impl Profile {
    /// Reads a `terrain_profile` unit. `None` when it has no steps.
    pub fn parse(unit: &Unit) -> Option<Profile> {
        let steps: Vec<f32> = unit.all("step").filter_map(|v| v.trim().parse().ok()).collect();
        if steps.is_empty() {
            return None;
        }
        let mut heights: Vec<f32> = unit.all("height").filter_map(|v| v.trim().parse().ok()).collect();
        // Unpaired lists: hold the last height (or flat) for the missing ones.
        let last = heights.last().copied().unwrap_or(0.0);
        heights.resize(steps.len(), last);
        Some(Profile { name: unit.get("name").unwrap_or_default().to_string(), steps, heights })
    }

    /// Cross-section vertices for a strip of `size_m`: `(distance from the road edge, unscaled height)`. Column 0 is the
    /// row's start point (distance 0, height 0; `heights[0]` is never used, TE-R1). Column j sits at the sum of
    /// `steps[..j]` with `heights[j]`; the column that passes `size_m` is clamped to it with a height interpolated
    /// linearly between the two heights it falls between. The vertex count is the quad grid's `size_x + 1`.
    pub fn vertices(&self, size_m: f32) -> Vec<(f32, f32)> {
        let mut out = vec![(0.0, 0.0)];
        if size_m <= 0.0 || self.steps.is_empty() {
            return out;
        }
        let n = self.steps.len();
        let mut reach = 0.0f32;
        // The game's grid is capped at 63 columns (see rw-edit); no stock profile gets near it.
        for j in 0..64 {
            let step = self.steps[j.min(n - 1)];
            let (h0, h1) = (self.heights[j.min(n - 1)], self.heights[(j + 1).min(n - 1)]);
            let next = reach + step;
            if next > size_m + 1e-4 {
                out.push((size_m, h0 + (h1 - h0) * (1.0 - (next - size_m) / step)));
                break;
            }
            out.push((next.min(size_m), h1));
            reach = next;
            if reach >= size_m - 1e-4 {
                break;
            }
        }
        out
    }

    /// Quad columns across a strip of `size_m`.
    pub fn columns(&self, size_m: f32) -> usize {
        self.vertices(size_m).len() - 1
    }
}

/// Height above the road edge at `across_m` metres from it, on a strip of
/// `size_m`, with the item's profile coefficient `coef`. No profile (or an
/// empty strip) is flat. Distances past the strip hold the outer height.
/// Linear between the profile's vertices.
pub fn height(profile: Option<&Profile>, coef: f32, across_m: f32, size_m: f32) -> f32 {
    let Some(p) = profile else { return 0.0 };
    let v = p.vertices(size_m);
    let d = across_m.max(0.0);
    let Some(i) = v.iter().position(|&(dist, _)| dist >= d) else {
        return v.last().map_or(0.0, |l| l.1 * coef);
    };
    if i == 0 {
        return v[0].1 * coef;
    }
    let ((d0, h0), (d1, h1)) = (v[i - 1], v[i]);
    let t = if d1 > d0 { (d - d0) / (d1 - d0) } else { 1.0 };
    (h0 + (h1 - h0) * t) * coef
}

/// The author-moved position of one terrain vertex, if there is one:
/// `[x, y, z]` relative to the item's backward node (node0), in world axes,
/// y absolute (it replaces profile height and road height).
/// `along_idx` runs 0..=`size_y`, `across_idx` 0..=`size_x` (0 = road edge).
pub fn quad_offset(quads: &QuadInfo, along_idx: u16, across_idx: u16) -> Option<[f32; 3]> {
    quads
        .offsets
        .iter()
        .rev() // the later record wins if one is stored twice
        .find(|o| o.x == along_idx && o.y == across_idx)
        .map(|o| [o.value.x, o.value.y, o.value.z])
}

/// The def `color` of a terrain material as linear rgb plus lane 4 = 0 (terrain-complete.md 6.3a, 6.3c TC-R3c.2): the
/// file value is sRGB 0..255, converted once at load with the palette transfer of 6.3 (value / 255, then
/// sRGB to linear: 190 -> 0.5149). No material, or a def without `color`: (1, 1, 1, 0) (6.3a sentinel; 6.3c TC-R3c.3
/// gives the same for a missing key, whether the conversion runs on it is open, RUN TC-R3d).
pub fn def_color_linear(color: Option<&str>) -> [f32; 4] {
    let lin = |v: f64| {
        let x = (v / 255.0).clamp(0.0, 1.0);
        (if x > 0.04045 { ((x + 0.055) / 1.055).powf(2.4) } else { x / 12.92 }) as f32
    };
    let Some(v) = color.map(|c| c.split(|ch: char| !(ch.is_ascii_digit() || ch == '.' || ch == '-')).filter(|t| !t.is_empty()).filter_map(|t| t.parse::<f64>().ok()).collect::<Vec<_>>()) else { return [1.0, 1.0, 1.0, 0.0] };
    if v.len() < 3 {
        return [1.0, 1.0, 1.0, 0.0];
    }
    [lin(v[0]), lin(v[1]), lin(v[2]), 0.0]
}

/// Appends a linear colour factor to a material key as the renderer's `#rrggbb` (it decodes a byte with `^ 2.2`), or
/// multiplies it into a suffix the key already has. White leaves the key alone. The per-slot tint (which field each slot
/// reads) is open: terrain-complete.md 6.3 RUN TC-R3d; callers pass the first material's colour for the whole item (6.3a).
pub fn tint_key(name: &str, lin: [f32; 3]) -> String {
    if lin.iter().all(|&c| c >= 0.999) {
        return name.to_string();
    }
    let (path, old) = split_tint(name);
    let dec = |b: u8| (f32::from(b) / 255.0).powf(2.2);
    let enc = |l: f32| (l.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0 + 0.5).floor() as u8;
    let o = old.map_or([1.0; 3], |c| [dec(c[0]), dec(c[1]), dec(c[2])]);
    format!("{path}#{:02x}{:02x}{:02x}", enc(o[0] * lin[0]), enc(o[1] * lin[1]), enc(o[2] * lin[2]))
}

/// Material and colour of one painted vertex value, packed as
/// `material | colour << 4` (an index into [`keyed`]'s list).
///
/// Bit layout read off the stock map data (Barstow, 2026-12): bits 0-3 first
/// material, 4-7 second material, 8-11 the second material's weight in
/// sixteenths, 12-15 index into the quad grid's colour list. A vertex shows
/// its second material once that weight passes half; the two are not blended.
pub fn vertex_key(q: u32) -> usize {
    let (m0, m1, weight, color) = (q & 0xf, (q >> 4) & 0xf, (q >> 8) & 0xf, (q >> 12) & 0xf);
    ((if weight >= 8 { m1 } else { m0 }) | color << 4) as usize
}

/// One cell's quad word, per spec format-unknowns ("Answers to the renderer lane, 2026-12-07";
/// three readers agree): bits 0-3 material A, 4-7 material B, 8-11 the corners that take B
/// (V0 bit 9, V1 bit 11, V2 bit 8, V3 bit 10), 12-27 one colour index per corner (V0 12-15,
/// V2 16-19, V1 20-23, V3 24-27), bit 28 no detail vegetation, 29-30 hi-poly override.
/// Corners: V0 = (row r, column c), V1 = (r + 1, c), V2 = (r, c + 1), V3 = (r + 1, c + 1);
/// rows run along the item, columns across. [`QuadWord::corner`] maps a row/column step to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuadWord(pub u32);

impl QuadWord {
    pub fn a(self) -> usize {
        (self.0 & 0xf) as usize
    }

    pub fn b(self) -> usize {
        (self.0 >> 4 & 0xf) as usize
    }

    /// Which corners (V0..V3) take material B: each corner reads its own flag in every item kind (terrain-complete.md 6.3,
    /// rule 20: the emit pass writes alpha 255 when the flag is set, 0 when clear; no mode switch). `_per_corner` stays for
    /// the callers and is ignored: the old "mode off: any flag gives all four B" reading (format-unknowns A.1 (a)) is overruled.
    pub fn takes_b(self, _per_corner: bool) -> [bool; 4] {
        [9, 11, 8, 10].map(|bit| self.0 >> bit & 1 != 0)
    }

    /// Colour index (into the grid's colour list) of corners V0..V3.
    pub fn colors(self) -> [usize; 4] {
        [12, 20, 16, 24].map(|shift| (self.0 >> shift & 0xf) as usize)
    }

    /// Corner number (V0..V3) of the vertex `dr` rows and `dc` columns from the cell's first.
    pub fn corner(dr: usize, dc: usize) -> usize {
        dr + 2 * dc
    }
}

/// What one stored cell draws with: the material key and the vertex colour of its corners V0..V3.
///
/// Key: A's `.mat` when no corner takes B or A = B, B's when all four do, else the generated two-layer pair
/// `A+B` (`wts_render::scene::ground_pair`), per format-unknowns answers (b). Vertex colour: rgb = palette entry 0 (the same for all four corners),
/// linear, at half scale (the shader doubles it: a stored 0.5 is no tint, as for every mesh
/// colour); alpha 255 where the corner takes B, else 0 (terrain-complete 6.3 [code]; the forced 255 of alpha-opacity and decal-over slots is not built yet).
/// Palette entries are red-low (see [`keyed`]); a missing entry is white. `mats` are plain `.mat` paths.
pub fn cell_paint(q: u32, per_corner: bool, mats: &[String], colors: &[u32]) -> (String, [[u8; 4]; 4]) {
    let w = QuadWord(q);
    // Each material key carries its own def colour as a `#rrggbb` suffix (build.rs `terrain_mats`, linear, no def: white).
    // terrain-complete.md 6.3, 6.3d TC-R3d.1: a corner's rgb is grey x slot tint x palette tint; the slot tint is material A's
    // colour at a flag-clear corner and B's at a flag-set corner. A == B reuses the single slot (6.3e).
    let def_dec = |c: u8| (f32::from(c) / 255.0).powf(2.2);
    let def_of = |i: usize| mats.get(i).or(mats.first()).and_then(|m| split_tint(m).1).map_or([1.0f32; 3], |c| [def_dec(c[0]), def_dec(c[1]), def_dec(c[2])]);
    let mat = |i: usize| mats.get(i).or(mats.first()).map(|m| split_tint(m).0.to_string()).unwrap_or_default();
    let b = w.takes_b(per_corner);
    let key = if w.a() == w.b() || b.iter().all(|&x| !x) {
        mat(w.a())
    } else if b.iter().all(|&x| x) {
        mat(w.b())
    } else {
        format!("{}+{}", mat(w.a()), mat(w.b()))
    };
    let lin = |v: u32| {
        let x = f64::from(v & 0xff) / 255.0;
        (if x < 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }) as f32
    };
    let cols = w.colors();
    // 6.3e TC-R3e.2: a non-white palette entry 0 replaces slot 0's tint (the single slot of material 0, A == B == 0), not multiplied
    // with its def colour; pair slots keep their def colours (TC-R3e.3). The per-corner palette factor below still applies (TC-R3e.4).
    let slot0 = colors.first().filter(|&&c| c & 0x00ff_ffff != 0x00ff_ffff).map(|&c| [lin(c), lin(c >> 8), lin(c >> 16)]);
    let (def_a, def_b) = if w.a() == w.b() { let s = if w.a() == 0 { slot0.unwrap_or_else(|| def_of(0)) } else { def_of(w.a()) }; (s, s) } else { (def_of(w.a()), def_of(w.b())) };
    let col = std::array::from_fn(|k| {
        // Each corner reads its own palette nibble (terrain-complete.md 6.3, which overrules terrain-vertex-colour.md 7.1); a missing entry is white.
        let c = colors.get(cols[k]).copied().unwrap_or(0x00ff_ffff);
        let slot = if b[k] && w.a() != w.b() { def_b } else { def_a };
        let half = |l: f32| (l * 128.0 + 0.5).floor() as u8;
        let a = if b[k] { 255 } else { 0 };
        let pal = if c & 0x00ff_ffff == 0x00ff_ffff { [1.0; 3] } else { [lin(c), lin(c >> 8), lin(c >> 16)] };
        [half(slot[0] * pal[0]), half(slot[1] * pal[1]), half(slot[2] * pal[2]), a]
    });
    (key, col)
}

/// [`cell_paint`] for cell (`r`, `c`) of a drawn `along` x `across` grid laid over a stored `qy` x `qx` grid of quad
/// words (`words`, one per stored cell, row-major). The drawn cell takes its stored cell's key (the cell its first
/// corner falls in, as before); each drawn corner's colour is the stored cell's four corners interpolated at its
/// place in that cell, so the alpha ramps exactly as over the stored cell when the two grids match.
/// Corners come back in the strip builders' order: `[(0, 0), (0, 1), (1, 0), (1, 1)]` as (row, column) steps.
/// `None` when the stored grid has no size or too few words.
#[allow(clippy::too_many_arguments)]
pub fn drawn_cell_paint(words: &[u32], qx: usize, qy: usize, along: usize, across: usize, r: usize, c: usize, per_corner: bool, mats: &[String], colors: &[u32]) -> Option<(String, [[u8; 4]; 4])> {
    if qx == 0 || qy == 0 || along == 0 || across == 0 || words.len() < qx * qy {
        return None;
    }
    let (qr, qc) = ((r * qy / along).min(qy - 1), (c * qx / across).min(qx - 1));
    let (key, col) = cell_paint(words[qr * qx + qc], per_corner, mats, colors);
    let out = [(0, 0), (0, 1), (1, 0), (1, 1)].map(|(dr, dc): (usize, usize)| {
        let fv = (((r + dr) * qy) as f64 / along as f64 - qr as f64).clamp(0.0, 1.0);
        let fu = (((c + dc) * qx) as f64 / across as f64 - qc as f64).clamp(0.0, 1.0);
        let at = |vr: usize, vc: usize| col[QuadWord::corner(vr, vc)].map(f64::from);
        let (v0, v1, v2, v3) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
        std::array::from_fn(|k| {
            let near = v0[k] + (v2[k] - v0[k]) * fu;
            let far = v1[k] + (v3[k] - v1[k]) * fu;
            (near + (far - near) * fv).round() as u8
        })
    });
    Some((key, out))
}

/// Ground noise height (spec terrain-noise.md 1, before the side's factor) at world `x`, `z` metres: a 256 x 256
/// table looked up at the nearest whole metre, no interpolation, no seed. Built once on first use.
pub fn noise(x: f64, z: f64) -> f32 {
    static TABLE: std::sync::OnceLock<Box<[f32]>> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(noise_table);
    // Section 1.1: in f32 like the builder; both coordinates far negative shift the lattice by (43402, 28089).
    let (x, z) = (x as f32, z as f32);
    let (cx, cz) = if x >= -31100.0 || z >= -5450.0 { ((x + 0.5).floor(), (z + 0.5).floor()) } else { ((x + 43402.5).floor(), (z + 28089.5).floor()) };
    t[((cx as i32 & 255) as usize) << 8 | (cz as i32 & 255) as usize]
}

/// Noise height factor of a side's 2-bit level (spec terrain-noise.md 2): 0 is 1.5, 1 is 0.85, 2 and 3 are 0.
pub fn noise_factor(level: u32) -> f32 {
    match level & 3 {
        0 => 1.5,
        1 => 0.85,
        _ => 0.0,
    }
}

/// Rows over which a join blends the previous profile into this one (spec terrain-noise.md 3), from the side's
/// 2-bit setting: 0 is 16, 1 is 8, 2 is 4, 3 is 32; three times that when `triple`.
pub fn join_rows(setting: u32, triple: bool) -> usize {
    [16, 8, 4, 32][(setting & 3) as usize] * if triple { 3 } else { 1 }
}

/// The join blend weight of row `row` of `k` (spec terrain-noise.md 3): smoothstep of row / k.
pub fn join_weight(row: usize, k: usize) -> f32 {
    let t = (row as f32 / k.max(1) as f32).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Whether vertex (`row`, `col`) of a side grid with `rows` + 1 rows gets noise (spec terrain-noise.md 2): never
/// columns 0 and 1 or the end rows; rows inside the first `k` (the join blend) always; others unless `quiet`.
pub fn noisy(row: usize, col: usize, rows: usize, k: usize, quiet: bool) -> bool {
    col >= 2 && row > 0 && row < rows && (!quiet || row < k)
}

/// Terrain item flags that set noise and joins (spec terrain-noise.md 2, 3): side levels (right bits 0-1, left
/// 24-25), join rows (right bits 2-3, left 26-27), bit 12 triples the join rows, bit 15 keeps noise to the join rows.
pub mod terrain_flags {
    pub fn noise_level(flags: u32, left: bool) -> u32 {
        (flags >> if left { 24 } else { 0 }) & 3
    }
    pub fn join_setting(flags: u32, left: bool) -> u32 {
        (flags >> if left { 26 } else { 2 }) & 3
    }
    pub const JOIN_TRIPLE: u32 = 1 << 12;
    pub const QUIET: u32 = 1 << 15;
}

/// Road item flags (spec terrain-noise.md 2, 3): side noise levels (right bits 2-3, left 0-1). The join rows (bits
/// 4-7, which pair is which side not verified) and the no-noise bit (road record byte +0x70, not in our parser) are
/// left out.
pub fn road_noise_level(flags: u32, left: bool) -> u32 {
    (flags >> if left { 0 } else { 2 }) & 3
}

/// Noise and join settings of one side grid (spec terrain-noise.md 2, 3). `Default`: no noise, the old linear join.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SideNoise {
    /// [`noise_factor`] of the side's level.
    pub factor: f32,
    /// Stored-grid rows of the join blend ([`join_rows`]); 0 keeps the strip-long linear blend (road sides, whose
    /// join row setting is not mapped to a side yet).
    pub join_rows: usize,
    /// Noise only inside the join rows (terrain flag bit 15).
    pub quiet: bool,
}

impl SideNoise {
    /// A terrain item side from the item's flags.
    pub fn terrain(flags: u32, left: bool) -> Self {
        SideNoise {
            factor: noise_factor(terrain_flags::noise_level(flags, left)),
            join_rows: join_rows(terrain_flags::join_setting(flags, left), flags & terrain_flags::JOIN_TRIPLE != 0),
            quiet: flags & terrain_flags::QUIET != 0,
        }
    }

    /// A road's side terrain from the road item's flags: the noise level only.
    pub fn road(flags: u32, left: bool) -> Self {
        SideNoise { factor: noise_factor(road_noise_level(flags, left)), join_rows: 0, quiet: false }
    }
}

/// The ground's noise grey at world `x`, `z` as a multiplier on the stored vertex colour (spec terrain-vertex-colour.md 2):
/// the game stores `b = min(1, 0.5 + 0.2 * Tc)` and the shader draws twice the stored colour, so the stored colour of a
/// vertex with no palette tint (0.5) becomes `b`, that is, the factor on our half-scale colour is `2b`. Tc is read at the
/// nearest whole metre, wrapped at 256, row from x.
pub fn grey_factor(x: f64, z: f64) -> f32 {
    static TABLE: std::sync::OnceLock<Box<[f32]>> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(colour_table);
    let (ix, iz) = (((x as f32 + 0.5).floor() as i32 & 255) as usize, ((z as f32 + 0.5).floor() as i32 & 255) as usize);
    // The stored byte is rounded to 1/255 (`floor(b * 255 + 0.5)`).
    let b = (0.5 + 0.2 * t[ix << 8 | iz]).min(1.0);
    2.0 * ((b * 255.0 + 0.5).floor().clamp(0.0, 255.0) / 255.0)
}

/// `colour` (stored half-scale rgb, alpha) with the noise grey of the world point applied to rgb; alpha unchanged.
pub fn with_grey(colour: [u8; 4], x: f64, z: f64) -> [u8; 4] {
    let f = grey_factor(x, z);
    let m = |c: u8| (f32::from(c) * f + 0.5).floor().clamp(0.0, 255.0) as u8;
    [m(colour[0]), m(colour[1]), m(colour[2]), colour[3]]
}

/// Cell (`i` from x, `j` from z, both 0..256) of the height table T (terrain-complete.md 4.3).
pub fn height_table_cell(i: usize, j: usize) -> f32 {
    static TABLE: std::sync::OnceLock<Box<[f32]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(noise_table)[(i & 255) << 8 | (j & 255)]
}

/// Cell of the colour table Tc (terrain-complete.md 4.3), real halves.
pub fn colour_table_cell(i: usize, j: usize) -> f32 {
    static TABLE: std::sync::OnceLock<Box<[f32]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(colour_table)[(i & 255) << 8 | (j & 255)]
}

/// The table of [`noise`] (spec terrain-noise.md 1.2), row i (from x) high byte, column j (from z) low byte.
fn noise_table() -> Box<[f32]> {
    build_table(false)
}

/// The colour table (spec terrain-vertex-colour.md 2): the same base noise on the index maps (i, j), (i x 0.5, j x 0.5) real halves, (2i, 2j) with weights 0.25, 1, 0.0625.
fn colour_table() -> Box<[f32]> {
    build_table(true)
}

fn build_table(colour: bool) -> Box<[f32]> {
    // Hashed lattice value, -1..1, wrapping i32.
    fn r(x: i32, y: i32) -> f32 {
        let n = x.wrapping_add(57i32.wrapping_mul(y));
        let n = (n << 13) ^ n;
        let m = n.wrapping_mul(n.wrapping_mul(n).wrapping_mul(15731).wrapping_add(789_221)).wrapping_add(1_376_312_589) & 0x7fff_ffff;
        1.0 - m as f32 / 1_073_741_824.0
    }
    fn s(x: i32, y: i32) -> f32 {
        let (x1, x0, y1, y0) = (x.wrapping_add(1), x.wrapping_sub(1), y.wrapping_add(1), y.wrapping_sub(1));
        // terrain-noise.md 1.2 (TN-1 pass): each term divided on its own, summed in pairs, in exactly this grouping (1 ulp in 16% of cells otherwise).
        ((r(x, y1) / 8.0 + r(x, y0) / 8.0) + (r(x1, y) / 8.0 + r(x0, y) / 8.0)) + ((r(x1, y1) / 16.0 + r(x0, y1) / 16.0) + (r(x1, y0) / 16.0 + r(x0, y0) / 16.0)) + r(x, y) / 4.0
    }
    fn n(a: f32, b: f32) -> f32 {
        let (ia, ib) = (a.trunc(), b.trunc());
        let w = |f: f32| (1.0 - (f * std::f32::consts::PI).cos()) * 0.5;
        let (wa, wb) = (w(a - ia), w(b - ib));
        let (ia, ib) = (ia as i32, ib as i32);
        (s(ia, ib) * (1.0 - wa) + s(ia + 1, ib) * wa) * (1.0 - wb) + (s(ia + 1, ib + 1) * wa + s(ia, ib + 1) * (1.0 - wa)) * wb
    }
    let mut t = vec![0.0f32; 256 * 256].into_boxed_slice();
    for i in 0..256 {
        let fi = i as f32;
        for j in 0..256 {
            let fj = j as f32;
            t[i << 8 | j] = if colour {
                // Real halves of the index, not integer halving (terrain-complete.md 4.3; terrain-vertex-colour.md correction 2026-12-10).
                n(fi, fj) * 0.25 + n(fi * 0.5, fj * 0.5) + n(2.0 * fi, 2.0 * fj) * 0.0625
            } else {
                n(2.0 * fi, fj) * 0.25 + n(fi, fj * 0.5) + n(4.0 * fi, 2.0 * fj) * 0.0625
            };
        }
    }
    t
}

/// Terrain item flag bit 18: the item's quads use per-corner mode ([`QuadWord::takes_b`]). Prefab
/// ground always does; roads use [`ROAD_PER_CORNER_MODE`] (road item bit 18 is the left railing invert).
pub const PER_CORNER_MODE: u32 = 1 << 18;

/// Road `road_flags` (the second flags word) bit 17, wiki "smooth detail vegetation": the road's side
/// quads use per-corner mode (spec format-unknowns A.1).
pub const ROAD_PER_CORNER_MODE: u32 = 1 << 17;

/// Row step of a terrain item's quad grid from item flag bits 4-5: 4, 16, 12, 2 m for codes 0-3 (spec
/// format-unknowns A.9). Adaptive mode (bit 19) is not decoded: `None`.
pub fn terrain_row_step(flags: u32) -> Option<f64> {
    (flags & 1 << 19 == 0).then(|| [4.0, 16.0, 12.0, 2.0][((flags >> 4) & 3) as usize])
}

/// Quad rows along a terrain item: ceil(length / step) (spec format-unknowns A.9), at least 1.
pub fn terrain_rows(flags: u32, length: f64) -> Option<usize> {
    terrain_row_step(flags).map(|s| ((length / s).ceil() as usize).max(1))
}

/// Material keys for every value [`vertex_key`] can give: `mats` once per
/// colour of the grid, each with a `#rrggbb` suffix when the colour is not
/// white. The renderer multiplies the material by that colour. Colours are
/// stored red-low (`0x00bbggrr`): the Barstow verge reads `0x00cacaec` and is
/// pink in the game.
pub fn keyed(mats: &[String], colors: &[u32]) -> Vec<String> {
    if mats.is_empty() {
        return Vec::new();
    }
    let white = [0x00ff_ffff];
    let colors = if colors.is_empty() { &white[..] } else { &colors[..colors.len().min(16)] };
    let mut out = Vec::with_capacity(colors.len() * 16);
    for c in colors {
        let (r, g, b) = (c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff);
        for m in 0..16 {
            let name = mats.get(m).unwrap_or(&mats[0]);
            let dec = |v: u32| (v as f32 / 255.0).powf(2.2);
            out.push(if (r, g, b) == (255, 255, 255) { name.clone() } else { tint_key(name, [dec(r), dec(g), dec(b)]) });
        }
    }
    out
}

/// Splits a package material name into its `.mat` path and the terrain
/// colour [`keyed`] appended, as sRGB `[r, g, b]`. Every reader that looks a
/// package material up by path (cook store, archives) must use the path
/// part: the store holds `/a/b.mat`, never `/a/b.mat#rrggbb`. A name whose
/// tail is not `#` plus six hex digits is returned whole.
pub fn split_tint(name: &str) -> (&str, Option<[u8; 3]>) {
    match name.rsplit_once('#') {
        Some((path, hex)) if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            let c = u32::from_str_radix(hex, 16).unwrap_or(0xff_ffff);
            (path, Some([(c >> 16) as u8, (c >> 8) as u8, c as u8]))
        }
        _ => (name, None),
    }
}

/// The six indices (0..=3 into `quad`) of the two up-facing triangles of one ground cell.
/// `quad` is `[near-left, near-right, far-left, far-right]` as the strip builders lay it.
///
/// A cell whose vertices the author moved can be concave seen from above (a fan pulled to
/// a point): split along the 1-2 diagonal, one triangle then lies outside the cell, so a
/// sliver of the cell stays open and its neighbour is covered twice. Such a cell is split
/// along 0-3 instead. Our own rule; the game's split is not in the public sources.
pub fn quad_indices(quad: [glam::DVec3; 4]) -> [u32; 6] {
    let up = |a: usize, b: usize, c: usize| (quad[b] - quad[a]).cross(quad[c] - quad[a]).y;
    let (a, b) = (up(0, 1, 2), up(2, 1, 3));
    if a * b >= 0.0 {
        if a + b >= 0.0 { [0, 1, 2, 2, 1, 3] } else { [0, 2, 1, 1, 2, 3] }
    } else if up(0, 1, 3) + up(0, 3, 2) >= 0.0 {
        [0, 1, 3, 0, 3, 2]
    } else {
        [0, 3, 1, 0, 2, 3]
    }
}

/// Key ([`vertex_key`]) of each cell of a stored quad grid, row-major, `size_x` cells a row:
/// from one value per vertex ([`cell_materials`]) or one value per cell, whichever the grid
/// holds. Empty when the grid has no size or too few values.
pub fn grid_cells(quads: &QuadInfo) -> Vec<usize> {
    let (qx, qy) = (usize::from(quads.size_x), usize::from(quads.size_y));
    if qx == 0 || qy == 0 {
        Vec::new()
    } else if quads.quads.len() >= (qx + 1) * (qy + 1) {
        cell_materials(&quads.quads, qx, qy)
    } else if quads.quads.len() >= qx * qy {
        quads.quads[..qx * qy].iter().map(|q| vertex_key(*q)).collect()
    } else {
        Vec::new()
    }
}

/// Key ([`vertex_key`]) of each cell of a `cols` x `rows` grid whose vertex
/// grid (`(cols + 1) * (rows + 1)` values, row-major) is painted: the key
/// most of the cell's four corners carry, the
/// first corner on a tie. Matches Roadwright's painted patch, which matched
/// game screenshots. Fewer values than vertices gives material 0 everywhere.
pub fn cell_materials(quads: &[u32], cols: usize, rows: usize) -> Vec<usize> {
    if quads.len() < (cols + 1) * (rows + 1) {
        return vec![0; cols * rows];
    }
    (0..cols * rows)
        .map(|k| {
            let at = k / cols * (cols + 1) + k % cols;
            let corners = [at, at + 1, at + cols + 1, at + cols + 2].map(|i| vertex_key(quads[i]));
            corners.into_iter().rev().max_by_key(|&m| corners.iter().filter(|&&o| o == m).count()).unwrap_or(0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grey_factor_stays_near_one_and_applies_to_rgb_only() {
        let (lo, hi) = (0..256).flat_map(|x| (0..256).map(move |z| grey_factor(f64::from(x), f64::from(z)))).fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
        // Real-halves table: bytes 91 to 166 (terrain-complete.md 6.1), factor 2 x byte / 255.
        assert!((lo - 2.0 * 91.0 / 255.0).abs() < 1e-6 && (hi - 2.0 * 166.0 / 255.0).abs() < 1e-6, "{lo} {hi}");
        let c = with_grey([100, 50, 200, 77], 12.0, 34.0);
        assert_eq!(c[3], 77);
    }

    #[test]
    fn colour_table_range() {
        let t = colour_table();
        let (lo, hi) = t.iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
        let mean = t.iter().sum::<f32>() / t.len() as f32;
        let below = t.iter().filter(|&&v| v < 0.0).count();
        println!("Tc range {lo} .. {hi} mean {mean} negative {below} brightness {} .. {}", 0.5 + 0.2 * lo, (0.5 + 0.2 * hi).min(1.0));
    }

    #[test]
    fn a_concave_cell_is_split_along_the_other_diagonal() {
        use glam::DVec3;
        let v = |x: f64, z: f64| DVec3::new(x, 0.0, z);
        // Sum of the two triangles' areas, and whether both face up.
        let cover = |q: [DVec3; 4]| {
            let i = quad_indices(q);
            let tri = |k: usize| (q[i[k + 1] as usize] - q[i[k] as usize]).cross(q[i[k + 2] as usize] - q[i[k] as usize]).y * 0.5;
            (tri(0) + tri(3), tri(0) > 0.0 && tri(3) > 0.0)
        };
        let square = [v(0.0, 0.0), v(0.0, 1.0), v(1.0, 0.0), v(1.0, 1.0)];
        assert_eq!(cover(square), (1.0, true));
        // Corner 3 pulled inside triangle 0-1-2: the usual split would fold over itself.
        let dart = [v(0.0, 0.0), v(0.0, 1.0), v(1.0, 0.0), v(0.25, 0.25)];
        assert_eq!(cover(dart), (0.25, true));
        // The same cell stored the other way round still faces up.
        let flipped = [dart[1], dart[0], dart[3], dart[2]];
        assert_eq!(cover(flipped), (0.25, true));
    }

    #[test]
    fn terrain_rows_follow_the_step_bits() {
        assert_eq!(terrain_rows(0, 40.0), Some(10));
        assert_eq!(terrain_rows(1 << 4, 40.0), Some(3));
        assert_eq!(terrain_rows(2 << 4, 24.0), Some(2));
        assert_eq!(terrain_rows(3 << 4, 5.0), Some(3));
        assert_eq!(terrain_rows(0, 0.0), Some(1));
        assert_eq!(terrain_rows(1 << 19, 40.0), None);
    }

    #[test]
    fn noise_matches_the_spec_table() {
        // spec terrain-noise.md 1.3; tolerance 1e-6 (f32 addition order).
        let pairs: [((f64, f64), f32); 11] = [
            ((0.0, 0.0), 0.009_751_6),
            ((1.0, 0.0), -0.104_546_9),
            ((128.0, 64.0), 0.348_071_7),
            ((0.49, 0.51), 0.113_726_3),
            ((-1.0, -1.0), -0.208_040_5),
            ((12.3, -45.6), 0.143_369_6),
            ((-94690.0, 12135.0), 0.020_033_9),
            ((-98676.0, 10185.0), 0.244_213_6),
            ((-40000.0, -6000.0), -0.138_525_6),
            ((-31100.4, -5450.6), -0.487_961_1),
            ((256.0, 512.0), 0.009_751_6),
        ];
        for ((x, z), want) in pairs {
            let got = noise(x, z);
            assert!((got - want).abs() < 1e-6, "noise({x}, {z}) = {got}, spec {want}");
        }
        assert_eq!((noise_factor(0), noise_factor(1), noise_factor(2), noise_factor(3)), (1.5, 0.85, 0.0, 0.0));
        assert_eq!((join_rows(0, false), join_rows(1, false), join_rows(2, false), join_rows(3, true)), (16, 8, 4, 96));
        assert_eq!((join_weight(0, 16), join_weight(8, 16), join_weight(16, 16)), (0.0, 0.5, 1.0));
        // Columns 0-1 and the end rows never; a quiet side only inside the join rows.
        assert!(!noisy(3, 1, 10, 0, false) && !noisy(0, 5, 10, 0, false) && !noisy(10, 5, 10, 0, false));
        assert!(noisy(3, 2, 10, 0, false) && noisy(3, 2, 10, 4, true) && !noisy(5, 2, 10, 4, true));
        assert_eq!((terrain_flags::noise_level(0x0100_0001, false), terrain_flags::noise_level(0x0200_0001, true)), (1, 2));
        assert_eq!((terrain_flags::join_setting(0x0c00_0004, false), terrain_flags::join_setting(0x0c00_0004, true)), (1, 3));
        assert_eq!((road_noise_level(0b1001, false), road_noise_level(0b1001, true)), (2, 1));
        // Right side level 1, join setting 2 tripled, quiet.
        assert_eq!(SideNoise::terrain(0b1001 | 1 << 12 | 1 << 15, false), SideNoise { factor: 0.85, join_rows: 12, quiet: true });
        assert_eq!(SideNoise::terrain(0x0200_0000, true).factor, 0.0);
    }

    // terrain-complete.md 6.3a
    // terrain-complete.md 6.3b
    // terrain-complete.md 6.3c
    #[test]
    fn def_color_is_linear_and_defaults_to_white() {
        let c = def_color_linear(Some("(190, 186, 171)"));
        assert!((c[0] - 0.5149).abs() < 1e-3 && (c[1] - 0.4910).abs() < 1e-3 && (c[2] - 0.4072).abs() < 1e-3 && c[3] == 0.0);
        assert_eq!(def_color_linear(None), [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(def_color_linear(Some("(255, 255, 255)"))[..3], [1.0, 1.0, 1.0]);
    }

    #[test]
    fn tint_key_composes() {
        assert_eq!(tint_key("/a.mat", [1.0; 3]), "/a.mat");
        let k = tint_key("/a.mat", [0.5149, 0.4910, 0.4072]);
        assert_eq!(split_tint(&k).0, "/a.mat");
        assert!(split_tint(&k).1.is_some());
        assert_eq!(split_tint(&tint_key(&k, [1.0, 0.5, 1.0])).0, "/a.mat");
    }

    #[test]
    fn split_tint_undoes_keyed() {
        let mats = vec!["/umatlib/a.mat".to_string(), "/umatlib/b.mat".to_string()];
        // Colours are stored red-low: 0x00cacaec is r ec, g ca, b ca.
        let keys = keyed(&mats, &[0x00ff_ffff, 0x00ca_caec]);
        assert_eq!(split_tint(&keys[0]), ("/umatlib/a.mat", None));
        assert_eq!(split_tint(&keys[17]), ("/umatlib/b.mat", Some([0xec, 0xca, 0xca])));
        // Not a colour: left whole.
        assert_eq!(split_tint("/m/odd#name.mat"), ("/m/odd#name.mat", None));
        assert_eq!(split_tint("/m/a.mat#12345"), ("/m/a.mat#12345", None));
    }

    #[test]
    fn cell_majority_rule() {
        // 2x1 cells, 3x2 vertices.
        let q = [1, 1, 2, 1, 2, 3u32];
        // cell 0 corners (0,1,3,4) = 1,1,1,2 -> 1; cell 1 corners (1,2,4,5) = 1,2,2,3 -> 2
        assert_eq!(cell_materials(&q, 2, 1), vec![1, 2]);
        // Tie goes to the first corner: cell 0 corners 3,4,5,6.
        assert_eq!(cell_materials(&[3, 4, 9, 5, 6, 9], 2, 1)[0], 3);
        // Only the low four bits count.
        assert_eq!(cell_materials(&[0x10, 0x20, 0x31, 0x41, 0x50, 0x61], 2, 1), vec![0, 0]);
        // Clear majority with high bits set: 0x13,0x23,0x33,0x42 -> 3.
        assert_eq!(cell_materials(&[0x13, 0x23, 0, 0x33, 0x42, 0], 2, 1)[0], 3);
        // Too few values: material 0.
        assert_eq!(cell_materials(&[1, 1], 2, 1), vec![0, 0]);
        // Second material past half weight wins; the colour index sits above the material.
        assert_eq!(vertex_key(0xa21), 2);
        assert_eq!(vertex_key(0x321), 1);
        assert_eq!(vertex_key(0x1111033), 3 | 1 << 4);
        let k = keyed(&["a".to_string(), "b".to_string()], &[0x00ff_ffff, 0x00ca_caec]);
        assert_eq!((k[1].as_str(), k[16 + 1].as_str(), k[16 + 5].as_str()), ("b", "b#eccaca", "a#eccaca"));
    }

    // terrain-complete.md 2.1
    #[test]
    fn quad_word_corners_and_colours() {
        // A = 1, B = 2, flags V0 (bit 9) and V3 (bit 10), colours V0 3, V2 4, V1 5, V3 6, bit 28 set.
        let q = QuadWord(0x1654_3621);
        assert_eq!((q.a(), q.b()), (1, 2));
        assert_eq!(q.takes_b(true), [true, false, false, true]);
        assert_eq!(q.takes_b(false), [true, false, false, true]);
        assert_eq!(QuadWord(0x21).takes_b(false), [false; 4]);
        assert_eq!(q.colors(), [3, 5, 4, 6]);
        // V1 is one row on, V2 one column on.
        assert_eq!([(0, 0), (1, 0), (0, 1), (1, 1)].map(|(r, c)| QuadWord::corner(r, c)), [0, 1, 2, 3]);
        // V1 bit 11 and V2 bit 8.
        assert_eq!(QuadWord(0x900).takes_b(true), [false, true, true, false]);
    }

    // terrain-complete.md 6.3a
    // terrain-complete.md 6.3c
    #[test]
    fn def_colour_is_slot_tint_per_material_times_palette() {
        // terrain-complete.md 6.3d TC-R3d.1: A's colour at flag-clear corners, B's at flag-set; palette multiplies (6.3).
        let a = tint_key("/m/a.mat", [0.5149, 0.4910, 0.4072]);
        let mats = vec![a, "/m/b.mat".to_string()];
        let pal = [0x00ff_ffff, 0x00ca_caec];
        // A = 0, B = 1, V0 flagged (bit 9), palette nibble 1 at V0.
        let (k, col) = cell_paint(0x1000 | 0x200 | 0x10, true, &mats, &pal);
        assert_eq!(k, "/m/a.mat+/m/b.mat");
        assert_eq!(col[0][..3], [107, 76, 76]); // B (no def colour) x palette (6.3 example)
        assert_eq!(col[1][..3], [66, 63, 52]); // A's def colour at half scale
        // A == B == 0, white entry 0: its def colour (6.3e).
        let (_, col) = cell_paint(0x0, true, &mats, &pal);
        assert_eq!(col[1][..3], [66, 63, 52]);
    }

    #[test]
    fn palette_entry_zero_replaces_slot_zero_tint() {
        // terrain-complete.md 6.3e TC-R3e.2/.3: entry 0 non-white replaces the def colour of slot 0 only (single slot).
        let mats = vec![tint_key("/m/a.mat", [0.5149, 0.4910, 0.4072]), tint_key("/m/b.mat", [0.5149, 0.4910, 0.4072])];
        let pal = [0x00ca_caec, 0x00ff_ffff];
        // A == B == 0, corner palette nibble 1 (white): rgb = entry-0 linear (0.8388, 0.5906, 0.5906) -> 107, 76, 76.
        let (_, col) = cell_paint(0x1000, true, &mats, &pal);
        assert_eq!(col[0][..3], [107, 76, 76]);
        // A == B == 1: def colour of material 1, entry 0 does not touch it.
        let (_, col) = cell_paint(0x11 | 0x1000, true, &mats, &pal);
        assert_eq!(col[0][..3], [66, 63, 52]);
        // Pair slot: A's def colour at a flag-clear corner.
        let (_, col) = cell_paint(0x10 | 0x10_0000 | 0x200, true, &mats, &pal);
        assert_eq!(col[1][..3], [66, 63, 52]);
    }

    // terrain-complete.md 6.2
    // terrain-complete.md 6.4
    // terrain-complete.md 7
    // terrain-complete.md 6
    #[test]
    fn cell_paint_keys_and_corner_colours() {
        let mats = vec!["/m/a.mat".to_string(), "/m/b.mat".to_string()];
        // Palette: 0 white, 1 the Barstow pink (red-low 0x00cacaec).
        let pal = [0x00ff_ffff, 0x00ca_caec];
        // A = 0, B = 1, V0 and V3 flagged, V1's colour 1.
        let q = 0x0010_0000 | 0x600 | 0x10;
        let (key, col) = cell_paint(q, true, &mats, &pal);
        assert_eq!(key, "/m/a.mat+/m/b.mat");
        assert_eq!(col.map(|c| c[3]), [255, 0, 0, 255]);
        // Each corner takes its own palette nibble (terrain-complete.md 6.3): only V1 (nibble 1) is pink, the others white.
        assert!(col[0][..3] == [128, 128, 128] && col[2][..3] == [128, 128, 128] && col[3][..3] == [128, 128, 128], "{col:?}");
        assert!(col[1][0] > col[1][1] && col[1][1] == col[1][2] && col[1][1] < 128, "{col:?}");
        // Mode off reads the same flags: bit 9 is V0 only, so the cell is the pair with alpha 255 at V0 (terrain-complete.md 6.3).
        let (key, col) = cell_paint(0x210, false, &mats, &pal);
        assert_eq!((key.as_str(), col.map(|c| c[3])), ("/m/a.mat+/m/b.mat", [255, 0, 0, 0]));
        // Palette tint example (6.3): 0x00cacaec -> red 0.8388, green and blue 0.5906 at half scale: 107 and 76.
        let (_, tint) = cell_paint(0x1000, true, &mats, &pal);
        assert_eq!(tint[0][..3], [107, 76, 76]);
        // No flags, or A = B: plain A.
        assert_eq!(cell_paint(0x10, true, &mats, &pal).0, "/m/a.mat");
        assert_eq!(cell_paint(0xf00, true, &mats, &pal).0, "/m/a.mat");
    }

    #[test]
    fn a_finer_drawn_grid_ramps_the_alpha_across_its_stored_cell() {
        let mats = vec!["/m/a.mat".to_string(), "/m/b.mat".to_string()];
        // One stored cell, A = 0, B = 1, the far row (V1 bit 11, V3 bit 10) takes B.
        let words = [0xc10];
        // Same grid: the corners as stored, in strip order (0,0), (0,1), (1,0), (1,1).
        let (key, col) = drawn_cell_paint(&words, 1, 1, 1, 1, 0, 0, true, &mats, &[]).unwrap();
        assert_eq!((key.as_str(), col.map(|c| c[3])), ("/m/a.mat+/m/b.mat", [0, 0, 255, 255]));
        // Drawn twice as fine along: the second drawn row runs from half to full B.
        let (_, col) = drawn_cell_paint(&words, 1, 1, 2, 1, 1, 0, true, &mats, &[]).unwrap();
        assert_eq!(col.map(|c| c[3]), [128, 128, 255, 255]);
        assert!(drawn_cell_paint(&words, 2, 1, 1, 1, 0, 0, true, &mats, &[]).is_none());
    }

    use wts_formats::sii;

    fn unit(text: &str) -> Unit {
        sii::parse(text, &mut |_| None).remove(0)
    }

    const HILLS: &str = r#"SiiNunit
{
terrain_profile : terrain.profile12
{
	name: "hills2"
	height[]: 0
	step[]: 1
	height[]: -0.2
	step[]: 1
	height[]: 2
	step[]: 2
	height[]: 8
	step[]: 6
	height[]: 20
	step[]: 100
}
}
"#;

    #[test]
    fn parses_pairs() {
        let p = Profile::parse(&unit(HILLS)).unwrap();
        assert_eq!(p.name, "hills2");
        assert_eq!(p.steps, [1.0, 1.0, 2.0, 6.0, 100.0]);
        assert_eq!(p.heights, [0.0, -0.2, 2.0, 8.0, 20.0]);
    }

    #[test]
    fn columns_match_the_stock_counts() {
        let flat = unit("SiiNunit\n{\nterrain_profile : terrain.profile0\n{\n height[]: 0\n step[]: 1\n height[]: 0\n step[]: 1\n height[]: 0\n step[]: 1\n height[]: 0\n step[]: 2\n height[]: 0\n step[]: 6\n height[]: 0\n step[]: 6\n height[]: 0\n step[]: 10\n height[]: 0\n step[]: 10\n height[]: 0\n step[]: 10\n height[]: 0\n step[]: 27\n height[]: 0\n step[]: 40\n}\n}\n");
        let p = Profile::parse(&flat).unwrap();
        assert_eq!(p.columns(6.0), 5);
        assert_eq!(p.columns(10.0), 5);
        assert_eq!(p.columns(20.0), 7);
        assert_eq!(p.columns(25.0), 7);
        assert_eq!(p.columns(50.0), 10);
        assert_eq!(p.columns(0.0), 0);
    }

    /// TE-R1 vectors, `scarp small hill near` at coef 1 (unscaled heights 0, 0.05, -0.3, 0.1, 1.0; steps 1, 1, 1, 2, 6).
    #[test]
    fn te_r1_columns_clamp_with_a_linear_height() {
        let p = Profile { name: "scarp".into(), steps: vec![1.0, 1.0, 1.0, 2.0, 6.0], heights: vec![0.0, 0.05, -0.3, 0.1, 1.0] };
        let close = |v: Vec<(f32, f32)>, want: &[(f32, f32)]| {
            assert_eq!(v.len(), want.len(), "{v:?}");
            for (a, b) in v.iter().zip(want) {
                assert!((a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5, "{v:?} vs {want:?}");
            }
        };
        close(p.vertices(4.2), &[(0.0, 0.0), (1.0, 0.05), (2.0, -0.3), (3.0, 0.1), (4.2, 0.64)]);
        // T = 2.5: the third column is clamped, height -0.3 + 0.4 x 0.5 = -0.1.
        close(p.vertices(2.5), &[(0.0, 0.0), (1.0, 0.05), (2.0, -0.3), (2.5, -0.1)]);
        // A profile starting above 0 still starts its row at 0.
        let up = Profile { name: "up".into(), steps: vec![1.0, 1.0], heights: vec![3.0, 4.0] };
        assert_eq!(up.vertices(2.0)[0], (0.0, 0.0));
        assert_eq!(up.vertices(0.0), vec![(0.0, 0.0)]);
    }

    #[test]
    fn height_edges_and_scale() {
        let p = Profile::parse(&unit(HILLS)).unwrap();
        assert_eq!(height(None, 1.0, 5.0, 20.0), 0.0);
        assert_eq!(height(Some(&p), 1.0, 0.0, 20.0), 0.0);
        // Inner end of column 1 (1 m out).
        assert!((height(Some(&p), 1.0, 1.0, 20.0) - -0.2).abs() < 1e-6);
        // Halfway through column 1 (1..2 m): -0.2 -> 2.0.
        assert!((height(Some(&p), 1.0, 1.5, 20.0) - 0.9).abs() < 1e-6);
        // Coefficient scales; far past the strip holds the last vertex.
        assert!((height(Some(&p), 0.5, 1.5, 20.0) - 0.45).abs() < 1e-6);
        let end = height(Some(&p), 1.0, 500.0, 20.0);
        assert_eq!(end, 20.0);
        assert_eq!(height(Some(&p), 1.0, 5.0, 0.0), 0.0);
    }

    #[test]
    fn rising_profile_is_monotonic() {
        let text = "SiiNunit\n{\nterrain_profile : terrain.profile63\n{\n height[]: 15\n step[]: 15\n height[]: 30\n step[]: 15\n height[]: 45\n step[]: 20\n height[]: 60\n step[]: 15\n}\n}\n";
        let p = Profile::parse(&unit(text)).unwrap();
        let mut last = -1.0;
        for i in 0..=100 {
            let h = height(Some(&p), 1.0, i as f32 * 0.5, 50.0);
            assert!(h >= last, "{i}: {h} < {last}");
            last = h;
        }
        // The last column is clamped to the size: 50 m holds the height of its outer vertex.
        assert_eq!(height(Some(&p), 1.0, 50.0, 50.0), 60.0);
        // Column 0 is the row's start point: a profile that does not start at 0 does not lift it (TE-R1 rule 2).
        assert_eq!(height(Some(&p), 1.0, 0.0, 50.0), 0.0);
        assert_eq!(p.columns(50.0), 3);
    }


    #[test]
    fn down_straight_is_straight() {
        // The shape of stock `profile80` ("down straight"), written out here: a steady fall of
        // 0.2 m per metre from 3 m out, which only holds with each height at its column's inner edge.
        let pairs = [(0.0, 1), (0.0, 1), (0.0, 1), (-0.2, 2), (-0.6, 6), (-1.8, 6), (-3.0, 10), (-5.0, 10), (-7.0, 10), (-9.0, 20), (-13.0, 40)];
        let body: String = pairs.iter().map(|(h, s)| format!(" height[]: {h}\n step[]: {s}\n")).collect();
        let p = Profile::parse(&unit(&format!("SiiNunit\n{{\nterrain_profile : terrain.profile80\n{{\n name: \"down straight\"\n{body}}}\n}}\n"))).unwrap();
        for d in [5.0f32, 11.0, 20.0, 37.0, 60.0] {
            let want = -0.2 * (d - 2.0);
            assert!((height(Some(&p), 1.0, d, 100.0) - want).abs() < 1e-4, "{d} m out: {} against {want}", height(Some(&p), 1.0, d, 100.0));
        }
    }
    #[test]
    fn offsets_index_along_then_across() {
        use wts_formats::map::common::{Float3, QuadVector};
        let q = QuadInfo {
            size_x: 6,
            size_y: 1,
            offsets: vec![QuadVector { x: 1, y: 6, value: Float3 { x: 1.0, y: 2.0, z: 3.0 } }],
            ..Default::default()
        };
        assert_eq!(quad_offset(&q, 1, 6), Some([1.0, 2.0, 3.0]));
        assert_eq!(quad_offset(&q, 6, 1), None);
        assert_eq!(quad_offset(&q, 0, 0), None);
    }
}

/// Road join rows and the road no-noise bit (terrain-complete.md 4.1, 4.4, fourth-pass names). `flags` is the item header
/// word, `road_flags` the road's own flag word. Join setting: bits 4-5 left, 6-7 right (public TruckLib names for
/// `Terrain.Transition`; which pair is which side stays RUN TC-R5), the 2-bit value 0/1/2/3 = 16/8/4/32 rows; x3 with
/// header bit 30, x15 instead when `road_flags` bit 1 is set.
pub fn road_join_rows_of(flags: u32, road_flags: u32, left: bool) -> usize {
    let setting = (flags >> if left { 4 } else { 6 }) & 3;
    let base = join_rows(setting, false);
    if road_flags & 2 != 0 {
        base * 15
    } else if flags & (1 << 30) != 0 {
        base * 3
    } else {
        base
    }
}

/// Road no-noise bit: `road_flags` bit 3 (the road's own flag word, not the header `flags`).
pub fn road_no_noise(road_flags: u32) -> bool {
    road_flags & 8 != 0
}

/// Terrain item header `flags` bit 24: fine terrain (name only; effect not specified here).
pub const TERRAIN_FINE: u32 = 1 << 24;

#[cfg(test)]
mod flag_tests {
    use super::*;

    #[test]
    fn s4_4_road_join_rows_and_no_noise_bits() {
        assert_eq!([0u32, 1, 2, 3].map(|s| road_join_rows_of(s << 4, 0, true)), [16, 8, 4, 32]);
        assert_eq!([0u32, 1, 2, 3].map(|s| road_join_rows_of(s << 6, 0, false)), [16, 8, 4, 32]);
        assert_eq!(road_join_rows_of(1 << 30, 0, true), 48);
        assert_eq!(road_join_rows_of(1 << 30 | 1 << 4, 2, true), 120, "bit 1 gives x15 instead of x3");
        assert!(road_no_noise(8) && !road_no_noise(!8));
        assert_eq!(terrain_flags::QUIET, 1 << 15);
        assert_eq!(TERRAIN_FINE, 0x100_0000);
    }
}
