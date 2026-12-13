//! Scenery items beyond plain models: Buildings (a scheme's models repeated
//! along a curve), Curve (a model bent along a curve: fences, rails, walls,
//! wires), Sign (a sign model on a post) and FarModel (a distant backdrop).
//!
//! Formats (public): the SCS modding wiki "Map format" item pages and TruckLib's
//! `Building`, `Curve`, `Sign` and `FarModel` items; the definitions come from
//! `def/world/building_scheme`, `building_model`, `curve_model`, `sign` and
//! `far_model` (unit fields as listed in the game's own def files).
//!
//! What is built (Buildings items and `fixed_step` curve pieces are off until their rules are read, see the flags below):
//! - Buildings: the scheme's model (first of `models[]`, picked per copy by the
//!   item's random seed when several) is set on the Hermite curve between the two
//!   nodes, upright, its `-Z` axis along the curve, as many copies as fit (the
//!   spacing is stretched to fill the length). The model's origin sits on the curve.
//! - Curve: each subcurve bends its model along the curve (spec world-content-2
//!   21.1-21.2): the map's `first_part` and `last_part` at the ends the curve does
//!   not run on from, between them centre groups picked by weight with the item's
//!   seed, each part as long as it is in the model, stretched to fill the item.
//!   With a `fixed_step` the parts stand one step apart. `scale` scales width
//!   and height; `start_offset`/`end_offset` slide the model sideways and up.
//! - Sign: the sign model at its node, turned by the node's rotation. No boards,
//!   no text.
//! - FarModel: model `i` at the item's node `i + 1` (node 0 is the item's own centre).
//!

use std::collections::{BTreeMap, HashMap, HashSet};

/// Off until the rule is read from the game (owner 2026-12-13: an unread value leaves the feature off).
/// Buildings items and their railing layout have no spec (roads-complete A3-6, RUN A3-BLD).
const BUILDINGS_ITEMS: bool = false;
/// Curve pieces with a `fixed_step`: the scale by the layout factor is unread (world-content-2 21.4 item 7, WC2-LAYOUT).
const FIXED_STEP_PIECES: bool = false;
/// The height offsets blended inside one bent piece (roads-complete A3-5, RUN A3-HOFS).
const PIECE_HEIGHT_OFFSETS: bool = false;

use glam::{DQuat, DVec3, Vec3};
use wts_formats::defs::WorldDefs;
use wts_formats::map::items::{CurveMulti, Subcurve};
use wts_formats::map::kdop::node_position;
use wts_formats::map::{ItemData, Node};
use wts_formats::model::Model;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use std::sync::Arc;

use crate::bent::{BendParams, CurveRec, KIND_CURVE, PieceMemo, SourcePiece};
use crate::build::{Body, Built, Instance, ModelWant, ONLY_PARTS, SIGN_DEFAULT_MASS, Region, Sizes, basis, dpos, dquat, hermite};
use crate::map::Loaded;
use crate::veg_pool::Mt19937;

/// What the item pass found.
#[derive(Default)]
pub(crate) struct Items {
    pub wants: Vec<ModelWant>,
    pub builds: Vec<Built>,
    /// Counts by item kind that produced something drawable.
    pub counts: BTreeMap<&'static str, usize>,
    pub missing: HashSet<String>,
    /// Collision of the curve items (see `curve_coll.rs`).
    pub coll: crate::curve_coll::CurveColl,
}

/// Sign item header flag "no collision" (spec world-content-2 22.4 item 6).
#[cfg(test)]
const SIGN_NO_COLLISION: u32 = 1 << 30;

/// The body of a Sign item from its header flags and its `sign_model` unit's `dynamic` and `mass` (spec world-content-2
/// 22.4 items 1 and 6; world-items-complete.md C12, prop collision, cross-reference): bit 30 means none; `dynamic: true` a free body; anything else static.
fn sign_body(flags: u32, dynamic: Option<&str>, mass: Option<&str>) -> Body {
    if !crate::curve_coll::builds_collision(crate::curve_coll::Kind::Sign, flags) {
        Body::None
    } else if dynamic == Some("true") {
        Body::Free(mass.and_then(|m| m.trim().parse::<f32>().ok()).filter(|m| *m > 0.0).unwrap_or(SIGN_DEFAULT_MASS))
    } else {
        Body::Static
    }
}

/// Cell size for merging bent curve meshes (metres).
const CELL: f64 = 256.0;

fn rng(seed: u32, k: u32) -> f32 {
    let mut x = u64::from(seed).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(k).wrapping_mul(0xD1B5_4A32_D192_ED03);
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 32;
    (x & 0xFF_FFFF) as f32 / 16_777_216.0
}

fn arc_length(a: &Node, b: &Node) -> f64 {
    let mut prev = hermite(a, b, 0.0).0;
    let mut len = 0.0;
    for i in 1..=24 {
        let p = hermite(a, b, f64::from(i) / 24.0).0;
        len += p.distance(prev);
        prev = p;
    }
    len
}

/// Splits `"name | a,b : 1.0 | c : 2.0"` into the name and (parts, weight) groups.
fn parse_variation(s: &str) -> (String, Vec<(Vec<u64>, f32)>) {
    let mut it = s.split('|').map(str::trim);
    let name = it.next().unwrap_or("").to_string();
    let groups = it
        .map(|g| {
            let (parts, w) = g.rsplit_once(':').unwrap_or((g, "1"));
            (parts.split(',').map(|p| wts_formats::token(p.trim())).collect(), w.trim().parse().unwrap_or(1.0))
        })
        .collect();
    (name, groups)
}

/// The entries of an array key without the count line some definitions carry
/// (`variation: 15` before `variation[0]`), so the lists stay index for index.
fn entries<'a>(u: &'a wts_formats::sii::Unit, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    u.all(key).filter(|s| !s.trim().bytes().all(|b| b.is_ascii_digit()))
}

/// Splits `"start1 | start2"` into its part names.
fn parse_parts(s: &str) -> Vec<u64> {
    s.split('|').map(|p| wts_formats::token(p.trim())).filter(|t| *t != 0).collect()
}

struct CurveDef {
    model: Model,
    /// The definition's `model_desc`.
    pmd: String,
    variations: Vec<(String, Vec<(Vec<u64>, f32)>)>,
    /// Per variation, `fixed_inner_start[k]` and `fixed_inner_end[k]` (0: empty): the end pieces a `fixed_step`
    /// sub-curve draws where it runs on into the same model (spec world-content-2 21.4 item 5, see [`fixed_ends`]).
    inner: Vec<(u64, u64)>,
    /// Definition flag `no_geometry_stretch` (spec world-content-2 21.2).
    no_stretch: bool,
    /// `no_stretch_start` / `no_stretch_end`: end pieces that keep their length (spec world-content-2 21.6).
    keep_start: HashSet<u64>,
    keep_end: HashSet<u64>,
    /// The model ships a `.pmc` collision file.
    has_pmc: bool,
    /// Collision part of each part that has one (see `curve_coll.rs`).
    twins: HashMap<u64, u64>,
    /// Per look, per material: substance `invis` (spec item-collision-and-curves 11.2). Only materials of
    /// collision parts are read; the rest are false.
    invis: Vec<Vec<bool>>,
}

impl CurveDef {
    /// Index of the variation an item's centre token names. None when it names none: an empty name or one
    /// no `variation[]` has (spec world-content-2 21.5: the group list stays empty).
    fn variation(&self, center: u64) -> Option<usize> {
        (center != 0).then(|| self.variations.iter().position(|v| wts_formats::token(&v.0) == center)).flatten()
    }
}

/// The end pieces of a `fixed_step` sub-curve (spec world-content-2 21.4 items 2 and 5). Where the sub-curve runs
/// on into the same model (the 21.1 joined test) the map's name is replaced by the variation's
/// `fixed_inner_start[k]` / `fixed_inner_end[k]`; an empty one is no piece. Otherwise the start is `first_part`
/// (none when empty) and the end `last_part`, or when that is empty the first part of a fresh group draw.
fn fixed_ends(first: u64, last: u64, joined_back: bool, joined_fwd: bool, inner: Option<(u64, u64)>) -> (Option<u64>, End) {
    let (inner_start, inner_end) = inner.unwrap_or((0, 0));
    let start = if joined_back { inner_start } else { first };
    let end = match (joined_fwd, last) {
        (true, _) if inner_end != 0 => End::Named(inner_end),
        (true, _) => End::None,
        (false, 0) => End::Draw,
        (false, l) => End::Named(l),
    };
    ((start != 0).then_some(start), end)
}

/// The end piece of a `fixed_step` layout.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Named(u64),
    None,
    /// The first part of the group one more draw picks.
    Draw,
}

/// The weighted centre groups of one sub-curve: one MT19937 stream seeded with `random_seed`, one draw per
/// group, the first group whose running share of the weights is above the draw (spec world-content-2 21.2).
struct Picker<'a> {
    groups: &'a [(Vec<u64>, f32)],
    total: f32,
    mt: Mt19937,
}

impl<'a> Picker<'a> {
    fn new(groups: &'a [(Vec<u64>, f32)], seed: u32) -> Self {
        Picker { groups, total: groups.iter().map(|g| g.1.max(0.0)).sum(), mt: Mt19937::new(seed) }
    }

    fn group(&mut self) -> &'a [u64] {
        let groups = self.groups;
        let x = self.mt.unit() * f64::from(self.total);
        let mut sum = 0.0;
        for g in groups {
            sum += f64::from(g.1.max(0.0));
            if x < sum {
                return &g.0;
            }
        }
        groups.first().map_or(&[], |g| &g.0)
    }
}

/// Whether sub-curve slot `k` of curve `p` runs on into curve `q`, so no end piece is drawn between them:
/// both use the slot with the same model, and `p`'s sub-curve does not carry flag bit 31 (spec
/// world-content-2 21.1).
fn joined(p: Option<&CurveMulti>, q: Option<&CurveMulti>, k: u32) -> bool {
    match (p.and_then(|p| slot(p, k)), q.and_then(|q| slot(q, k))) {
        (Some(p), Some(q)) => p.model == q.model && p.flags & (1 << 31) == 0,
        _ => false,
    }
}

/// The sub-curve in slot `k` (0 to 3): one is stored per set bit of the mask, lowest slot first.
fn slot(c: &CurveMulti, k: u32) -> Option<&Subcurve> {
    (c.subcurve_mask & (1 << k) != 0).then(|| c.subcurves.get((c.subcurve_mask & ((1 << k) - 1)).count_ones() as usize)).flatten()
}

/// One piece laid on a sub-curve, from `from` to `to` metres along the item.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    part: u64,
    from: f64,
    to: f64,
}

/// Lays one sub-curve whose `fixed_step` is 0 (spec world-content-2 21.2, 21.5, 21.6): the start piece, whole
/// centre groups until the length is used up, the end piece; then every piece but the ones `no_stretch_*` exempts
/// is stretched by one factor so all of them fill the item.
///
/// `start` and `end` are the map's `first_part` and `last_part` where an end piece belongs (not empty, not
/// joined). `part_len` is a part's extent along the curve, `None` when the model has no such part (no piece).
/// `fallback` is the part a pass that adds no length lays: the first model part longer than 0.01 m (21.5).
/// `keep` says whether the start and the end piece keep their length (`no_stretch_start` / `no_stretch_end`).
/// A part's length for the layout: its extent along Z times the sub-curve's `stretch_coef` (item-collision-and-curves 2.1 item 1 [code]).
fn part_length(extent: Option<(f32, f32)>, stretch: f64) -> f64 {
    extent.map_or(0.0, |(lo, hi)| f64::from(hi - lo) * stretch)
}

#[allow(clippy::too_many_arguments)]
fn lay(len: f64, start: Option<u64>, end: Option<u64>, groups: &[(Vec<u64>, f32)], seed: u32, part_len: &dyn Fn(u64) -> Option<f64>, fallback: Option<u64>, no_stretch: bool, keep: (bool, bool)) -> Vec<Piece> {
    let named = |p: Option<u64>| p.and_then(|p| part_len(p).map(|l| (p, l)));
    let start = named(start);
    let mut left = len - start.map_or(0.0, |s| s.1);
    let end = named(end).filter(|_| left > 0.0);
    left -= end.map_or(0.0, |e| e.1);
    let fallback = named(fallback).filter(|f| f.1 > 0.01);
    let mut centre: Vec<(u64, f64)> = Vec::new();
    let mut picker = Picker::new(groups, seed);
    'fill: while left > 0.0 && centre.len() < MAX_PIECES {
        let group = if groups.is_empty() { &[][..] } else { picker.group() };
        let mut added = 0.0;
        for &part in group {
            let Some(l) = part_len(part) else { continue };
            if no_stretch && l > 1.05 * left {
                left = 0.0;
                break 'fill;
            }
            centre.push((part, l));
            added += l;
            left -= l;
            if left <= 0.0 {
                break 'fill;
            }
        }
        if added <= 0.0 {
            // No progress (an empty or unmatched group list, or parts without length): the fallback part (21.2
            // step 6, 21.5). None: nothing more between the ends.
            let Some((p, l)) = fallback else { break };
            if no_stretch && l > 1.05 * left {
                left = 0.0;
                break;
            }
            centre.push((p, l));
            left -= l;
        }
    }
    // Stretch over the pieces that are not exempt (21.6 correction to 21.2 step 3).
    let r = left.min(0.0);
    let kept = start.filter(|_| keep.0).map_or(0.0, |s| s.1) + end.filter(|_| keep.1).map_or(0.0, |e| e.1);
    let lc = len - kept;
    let mut f = if lc - r > 0.0 { lc / (lc - r) } else { 1.0 };
    if no_stretch {
        f = f.clamp(0.95, 1.05);
    }
    let mut out = Vec::with_capacity(centre.len() + 2);
    let mut at = 0.0;
    let mut put = |part: u64, l: f64| {
        let to = (at + l).min(len);
        if to > at {
            out.push(Piece { part, from: at, to });
        }
        at = to;
    };
    if let Some((p, l)) = start {
        put(p, if keep.0 { l } else { l * f });
    }
    for (p, l) in centre {
        put(p, l * f);
    }
    if let Some((p, l)) = end {
        put(p, if keep.1 { l } else { l * f });
    }
    out
}

/// Lays one sub-curve whose `fixed_step` is above 0 (spec world-content-2 21.4): every piece is `step` long; the
/// start piece, centre groups until the length is used up (also mid-group), then the end piece. All pieces are
/// scaled by `len / (len - R)` so the start and centre pieces fill the item. Returns each start or centre piece's
/// part and its start parameter `t0`, and the end piece, which starts at t = 1.0 (21.4 item 7: at the item end).
fn lay_fixed(len: f64, step: f64, start: Option<u64>, end: End, groups: &[(Vec<u64>, f32)], seed: u32, fallback: Option<u64>) -> (Vec<(u64, f64)>, Option<u64>) {
    let mut list: Vec<u64> = Vec::new();
    let mut left = len;
    if let Some(s) = start {
        list.push(s);
        left -= step;
    }
    let mut picker = Picker::new(groups, seed);
    'fill: while left > 0.0 && list.len() < MAX_PIECES {
        let group = if groups.is_empty() { &[][..] } else { picker.group() };
        if group.is_empty() {
            // No progress: the fallback part, charged one step (21.4 item 6).
            let Some(p) = fallback else { break };
            list.push(p);
            left -= step;
            continue;
        }
        for &part in group {
            list.push(part);
            left -= step;
            if left <= 0.0 {
                break 'fill;
            }
        }
    }
    let r = left.min(0.0);
    let f = if len - r > 0.0 { len / (len - r) } else { 1.0 };
    let end = match end {
        End::Named(p) => Some(p),
        End::None => None,
        End::Draw => (!groups.is_empty()).then(|| picker.group().first().copied()).flatten(),
    };
    let mut out = Vec::with_capacity(list.len());
    let mut at = 0.0;
    for p in list {
        out.push((p, at / len));
        at += step * f;
    }
    (out, end)
}

const MAX_PIECES: usize = 4000;

/// How [`BendParams`] shows the stretch `s0..s1` of a curve: `copies`, the copy number `k`, the part of the
/// curve one copy covers, and the Z values to bend with in place of the piece's `lo..hi`.
///
/// A copy starts at `k / copies` and the GPU's culling spheres expect it to end by `(k + 1) / copies`, so the
/// stretch is placed inside one such cell. Pieces of one length that start on the grid share their numbers.
fn cell(s0: f64, s1: f64, lo: f32, hi: f32) -> (u32, u32, f64, f32, f32) {
    let w = (s1 - s0).max(1e-9);
    let n = ((1.0 / w + 1e-6).floor() as u32).clamp(1, MAX_PIECES as u32);
    let k = (s0 * f64::from(n)).round();
    if (w * f64::from(n) - 1.0).abs() < 1e-6 && (s0 * f64::from(n) - k).abs() < 1e-4 {
        return (n, (k as u32).min(n - 1), 1.0 / f64::from(n), hi, hi - lo);
    }
    let (n, k) = (1..=n)
        .rev()
        .map(|n| (n, (s0 * f64::from(n)).floor()))
        .find(|&(n, k)| s1 * f64::from(n) <= k + 1.0 + 1e-9)
        .unwrap_or((1, 0.0));
    let t0 = k / f64::from(n);
    let cover = s1 - t0;
    let d = f64::from(hi - lo);
    (n, k as u32, cover, hi + ((s0 - t0) / w * d) as f32, (d * cover / w) as f32)
}

/// Where a sub-curve meets its neighbours, and what it adds besides drawing.
struct Ends<'a> {
    /// The 21.1 joined test against the item before the start node and after the end node.
    joined_back: bool,
    joined_fwd: bool,
    /// Rigid pieces (a `fixed_step` end piece past the curve's end).
    wants: &'a mut Vec<ModelWant>,
    /// The item's collision shapes (solid, `invis`) when this sub-curve builds them (`curve_coll.rs`).
    coll: Option<&'a mut [crate::curve_coll::Shape; 2]>,
}

#[allow(clippy::too_many_arguments)]
fn bend_curve(
    a: &Node,
    b: &Node,
    curve: CurveRec,
    _len: f64,
    def: &CurveDef,
    look: u64,
    sub: &Subcurve,
    // The length the map stores for the item.
    layout_len: f64,
    ends: Ends<'_>,
    memo: &PieceMemo,
    cells: &mut HashMap<(i32, i32, bool), Built>,
) {
    let Ends { joined_back, joined_fwd, wants, mut coll } = ends;
    let model = &def.model;
    let look_index = model.look_index(look);
    let Some(mats) = model.desc.materials.get(look_index) else { return };
    let invis = def.invis.get(look_index);
    // The centre groups of the variation the sub-curve names; none when it names none (spec world-content-2 21.5).
    let variation = def.variation(sub.center_part_variation.0);
    let groups: &[(Vec<u64>, f32)] = variation.map_or(&[][..], |vi| &def.variations[vi].1);
    let part_extent = |part: u64| {
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for p in model.pieces.iter().filter(|p| model.part_names[p.part] == part).flat_map(|p| &p.positions) {
            lo = lo.min(p[2]);
            hi = hi.max(p[2]);
        }
        (lo <= hi).then_some((lo, hi))
    };
    // A part's length is its extent along Z (spec world-content-2 21.2 step 5); None when the model has no
    // part of that name.
    // The stored length is multiplied by the sub-curve's `stretch_coef` before the layout (item-collision-and-curves 2.1 item 1 [code]).
    let stretch = f64::from(sub.stretch_coef);
    let part_len = |part: u64| model.part_names.contains(&part).then(|| part_length(part_extent(part), stretch));
    // The part a pass that adds no length lays: the first model part, in part order, longer than 0.01 m (21.5).
    let fallback = model.part_names.iter().copied().find(|p| part_len(*p).is_some_and(|l| l > 0.01));
    let scale = if sub.scale > 0.01 { sub.scale } else { 1.0 };
    let fixed = f64::from(sub.fixed_step);
    let mid = (dpos(a) + dpos(b)) * 0.5;
    // Bridge bottoms (`/bridge/*_bottom_*` models) dress the deck from below and are no obstacle: their pier
    // caps are laid at the scale of the item and can hang over a ramp that the map routes under the bridge
    // (Stockholm 24551, -48462; docs/ets2.md "Drivability pass 3"). Own class, so the obstacle build skips them.
    // Only the generic deck dressing and shallow slabs: curve definitions of both games (2026-12-06) hold six
    // such models. ETS2 has `un_generic_bridge_bottom_01` and `_02` with their `_one_sided` forms (their cap
    // part reaches 15.7 m down, the rest 1.7 m). ATS has `ca_train_bridge_1_bottom` (a slab 0.75 m deep) and
    // `ks_topeka_arcade_bridge_bottom_curve` (21.3 m of arches on piers), which stays an obstacle.
    let shallow = || model.pieces.iter().flat_map(|p| &p.positions).all(|p| p[1] > -3.0);
    // Tunnel tubes that ship no collision file: the game has no shape to stop a truck with, and maps lay them
    // with their legs inside driving lanes. Berlin to Dresden at 9649, -9136: `hw2_round_oneway_tunnel_it_blkw`
    // scaled 1.28 over four 4.5 m lanes, legs 0.9 m into the outer ones. Of the 85 models in ETS2's
    // `/model2/tunnel` three ship a `.pmc` (2026-12-06); those keep their obstacle.
    let open_tunnel = model.path.contains("/tunnel/") && !def.has_pmc;
    let decor = open_tunnel || model.path.contains("/bridge/") && model.path.contains("_bottom") && (model.path.contains("generic_bridge_bottom") || shallow());
    let key = ((mid.x / CELL).floor() as i32, (mid.z / CELL).floor() as i32, decor);
    let class = if decor { crate::build::MeshClass::Decor } else { crate::build::MeshClass::Item };
    let out = cells.entry(key).or_insert_with(|| Built::new(class, DVec3::new((f64::from(key.0) + 0.5) * CELL, 0.0, (f64::from(key.1) + 0.5) * CELL)));
    // Kept as a recipe (see `bent.rs`): the vertices are bent when the mesh is decoded.
    // Height offsets of the item (`height_offsets`, `initial_height_offset` in the map's curve item): the
    // mapper's heights along the curve, on top of the curve's own. Read as a line through evenly spaced
    // points, the first value one step in and the last at the curve's end (ours: at Duisburg -13541, -6076
    // a 10 m wall's 21 values are the curve's own rise of up to 0.87 m with the sign turned, the last one 0,
    // so the wall top lies level under the road it holds; without them it stood 0.8 m over the lanes). The
    // lists do not follow our copy count (a list can be older than the item's length), so they are not
    // tied to copies.
    let heights = &sub.height_offsets;
    let profiled = PIECE_HEIGHT_OFFSETS && heights.iter().chain([&sub.initial_height_offset]).any(|h| h.abs() > 1e-4);
    let height_at = |t: f64| -> f64 {
        let x = t.clamp(0.0, 1.0) * heights.len() as f64;
        let i = (x.floor() as usize).min(heights.len().saturating_sub(1));
        let before = if i == 0 { sub.initial_height_offset } else { heights[i - 1] };
        let after = heights.get(i).copied().unwrap_or(before);
        f64::from(before) + f64::from(after - before) * (x - i as f64)
    };
    // The model's `+Z` runs along the curve from the first node to the last, so its `+X` lies to the
    // left of travel. The bend lays `-Z` forward and `+X` right, so the copies are bent on the curve
    // run backward: copy `k` from the start is copy `copies - 1 - k` there. Read from the map data, not
    // from a public text: at Barstow (-96180, 12113) a one-sided sidewalk (`us_sidewalk_driveway_curve`,
    // curb at x 0 to 0.5 m, slab to 2.3 m) lay on the road side of its line with the curb away from the
    // road, and the road's ground strip is painted with the "none" material for exactly the 2.3 m on
    // the other side of that line. Start parts sit at the low Z end of the files (see `lay_railing`).
    let mut params_of: HashMap<[u32; 5], (u32, BendParams)> = HashMap::new();
    // Sub-curve flag bit 0 puts the model on the other side of the curve (spec item-collision-and-curves 2.1: the side
    // vector times minus one, offsets included). Done on a mirrored copy of the model, so the bend and the GPU path
    // stay as they are: x and the normals' x negated, winding turned back, own key in the piece memo.
    let mirrored: Model;
    let mirror = sub.flags & 1 != 0;
    let src: &Model = if mirror {
        let mut m = model.clone();
        m.path = format!("{}#mirror", m.path);
        for p in &mut m.pieces {
            p.positions.iter_mut().for_each(|v| v[0] = -v[0]);
            p.normals.iter_mut().for_each(|v| v[0] = -v[0]);
            p.indices.chunks_exact_mut(3).for_each(|t| t.swap(1, 2));
        }
        mirrored = m;
        &mirrored
    } else {
        model
    };
    let (start_off_x, end_off_x) = if mirror { (-sub.start_offset[0], -sub.end_offset[0]) } else { (sub.start_offset[0], sub.end_offset[0]) };
    // The straight path (item flag bit 21) takes the start and end offsets into its end points before the lerp (item-collision-and-curves
    // 14.1 item 2); the curved path applies them per point in the bend.
    let straight = curve.is_straight();
    let curve = if straight { curve.with_end_offsets([f64::from(start_off_x), f64::from(sub.start_offset[1])], [f64::from(end_off_x), f64::from(sub.end_offset[1])]) } else { curve };
    let back = curve.reversed();
    let pieces: Vec<Arc<SourcePiece>> = (0..src.pieces.len()).map(|i| memo.get(src, i)).collect();
    // The collision part's pieces of `part` (spec item-collision-and-curves 11.4), each vertex placed by `place`.
    let add_coll = |coll: &mut Option<&mut [crate::curve_coll::Shape; 2]>, part: u64, place: &dyn Fn([f32; 3], [f32; 3]) -> DVec3| {
        let (Some(shapes), Some(twin)) = (coll.as_deref_mut(), def.twins.get(&part)) else { return };
        for piece in src.pieces.iter().filter(|p| model.part_names[p.part] == *twin) {
            let is_invis = invis.and_then(|v| v.get(piece.material)).copied().unwrap_or(false);
            let normal = |i: usize| piece.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
            shapes[usize::from(is_invis)].add(piece.positions.iter().enumerate().map(|(i, v)| place(*v, normal(i))), &piece.indices);
        }
    };
    // Lays part `part` over the stretch `f0..f1` of the item (0 at the start node), its Z range `lo..hi`
    // filling it; its collision part goes the same way.
    let mut put = |part: u64, (f0, f1): (f64, f64), (lo, hi): (f32, f32)| {
        // A flat card has no length of its own.
        let lo = lo.min(hi - 1e-3);
        let (copies, k, cover, z_hi, div) = cell(1.0 - f1, 1.0 - f0, lo, hi);
        let at = if profiled { (f0 * 1e6) as u32 } else { 0 };
        let (index, params) = *params_of.entry([copies, (cover as f32).to_bits(), z_hi.to_bits(), div.to_bits(), at]).or_insert_with(|| {
            // The up offset is linear along the whole curve, so a copy with its own heights gets its own
            // line: through the profile at the copy's two ends, carried out to the curve's ends.
            let (mut start_off, mut end_off) = if straight { ([0.0; 2], [0.0; 2]) } else { ([start_off_x, sub.start_offset[1]], [end_off_x, sub.end_offset[1]]) };
            if profiled {
                let (y0, y1) = (height_at(f0), height_at(f1));
                let slope = if f1 > f0 { (y1 - y0) / (f1 - f0) } else { 0.0 };
                start_off[1] += (y0 - slope * f0) as f32;
                end_off[1] += (y0 + slope * (1.0 - f0)) as f32;
            }
            let params = BendParams { kind: KIND_CURVE, copies, z_hi, div, scale, start_off: end_off, end_off: start_off, cover, curve: back, ..Default::default() };
            (out.bent.add_params(params), params)
        });
        for (i, piece) in model.pieces.iter().enumerate() {
            if model.part_names[piece.part] == part {
                let Some(mat) = mats.get(piece.material) else { continue };
                out.bent.add(mat, index, &pieces[i], k);
            }
        }
        add_coll(&mut coll, part, &|v, n| params.bend(k, v, n).0);
    };
    if fixed <= 0.0 {
        let start = Some(sub.first_part.0).filter(|p| *p != 0 && !joined_back);
        let end = Some(sub.last_part.0).filter(|p| *p != 0 && !joined_fwd);
        let keep = (start.is_some_and(|p| def.keep_start.contains(&p)), end.is_some_and(|p| def.keep_end.contains(&p)));
        for p in lay(layout_len, start, end, groups, sub.random_seed, &part_len, fallback, def.no_stretch, keep) {
            // Only the parts the layout appends are drawn (spec world-content-2 21.5).
            let Some(own) = part_extent(p.part) else { continue };
            put(p.part, (p.from / layout_len, p.to / layout_len), own);
        }
        return;
    }
    if !FIXED_STEP_PIECES {
        return;
    }
    // `fixed_step` above 0 (spec world-content-2 21.4): one piece per step, each standing at its start parameter
    // with its own length (not stretched by the layout's scale: [inferred] in 21.4 item 7).
    let inner = variation.and_then(|vi| def.inner.get(vi).copied());
    let (start, end) = fixed_ends(sub.first_part.0, sub.last_part.0, joined_back, joined_fwd, inner);
    let (laid, end_part) = lay_fixed(layout_len, fixed, start, end, groups, sub.random_seed, fallback);
    for &(part, t0) in &laid {
        let Some(own) = part_extent(part) else { continue };
        let f1 = (t0 + f64::from(own.1 - own.0) / layout_len).min(1.0);
        put(part, (t0.min(f1 - 1e-6), f1), own);
    }
    if let Some((part, own)) = end_part.and_then(|p| part_extent(p).map(|own| (p, own))) {
        // The end piece starts at the item end (21.4 item 7) and reaches past it, where the bend cannot go: a
        // rigid copy in the curve's frame at t = 1, its low Z on the end node. Mirroring (sub-curve flag bit 0)
        // only moves its offset here; the piece itself is not mirrored.
        let (p, right, up, fwd) = curve.frame(1.0);
        let y = f64::from(sub.end_offset[1]) + if profiled { height_at(1.0) } else { 0.0 };
        let (x_axis, y_axis, z_axis) = (-right, up, fwd);
        let origin = p + x_axis * f64::from(end_off_x) + y_axis * y - z_axis * f64::from(own.0);
        let s = f64::from(scale);
        let cols = [(x_axis * s).as_vec3().to_array(), (y_axis * s).as_vec3().to_array(), z_axis.as_vec3().to_array()];
        wants.push(ModelWant { grey: 0, item: 0, pmd: def.pmd.clone(), look, variant: ONLY_PARTS, parts: vec![part], tints: Vec::new(), hide: Vec::new(), body: Body::None, instance: Instance { position: origin.to_array(), basis: cols } });
        add_coll(&mut coll, part, &|v, _| origin + x_axis * (f64::from(v[0]) * s) + y_axis * (f64::from(v[1]) * s) + z_axis * f64::from(v[2]));
    }
}

/// A railing building model (`railing_model: true` in `def/world/building_model*.sii`).
///
/// Read from the game's model files (`railing_survey` example: ETS2 has 940
/// building models, 909 of them railings; ATS 505 and 433): the parts are named
/// `start`, `center` and `end`, each with a twin whose name carries `col`
/// (`startcol`, `center_coll`, `colend`). The twins are plain boxes with a
/// placeholder material: stand-ins for collision, not for drawing. In 491 of
/// the ETS2 models (142 in ATS) the three parts follow one another along Z (a 45 m file holding three 15 m
/// pieces); drawn whole, such a model overshoots a short row by two pieces.
/// Our own rule for those, since no public page describes it: a row is as many
/// pieces as fit its length, `start` first, `end` last, `center` between, each
/// stretched along the row to fill its share.
struct Railing {
    /// Parts drawn when the model is set down whole: all but the collision stand-ins.
    drawn: Vec<u64>,
    /// `start`, `center`, `end` with their Z ranges, when they follow one another.
    apart: Option<[(u64, f32, f32); 3]>,
}

impl Railing {
    fn of(m: &Model) -> Railing {
        let text: Vec<String> = m.part_names.iter().map(|t| wts_formats::token_text(*t)).collect();
        let drawn = (0..text.len()).filter(|&i| !text[i].contains("col") && m.shows(0, i)).map(|i| m.part_names[i]).collect();
        let range = |name: &str| {
            let i = text.iter().position(|t| t == name)?;
            let (lo, hi) = m.pieces.iter().filter(|p| p.part == i).flat_map(|p| &p.positions).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[2]), hi.max(v[2])));
            (hi - lo > 0.05).then_some((m.part_names[i], lo, hi))
        };
        let apart = (|| {
            let three = [range("start")?, range("center")?, range("end")?];
            let short = three.iter().map(|r| r.2 - r.1).fold(f32::MAX, f32::min);
            let over = |a: (u64, f32, f32), b: (u64, f32, f32)| a.2.min(b.2) - a.1.max(b.1);
            (over(three[0], three[1]) < 0.1 * short && over(three[1], three[2]) < 0.1 * short && over(three[0], three[2]) < 0.1 * short).then_some(three)
        })();
        Railing { drawn, apart }
    }
}

/// Lays a railing model whose parts follow one another along the row from `a`
/// to `b` (see [`Railing`]). Each piece is rigid, upright, the model's X origin
/// on the row, and its `+Z` along the row at the middle of its share. `+Z`,
/// unlike the whole models above, on two findings: `start` lies at the low Z
/// end in 456 of the 491 ETS2 models with parts apart, and with `-Z` the 12 m
/// deep end piece of a Stockholm retaining wall (25909, -48498) stood across
/// the carriageway it runs beside.
fn lay_railing(a: &Node, b: &Node, len: f64, pmd: &str, look: u64, parts: &[(u64, f32, f32); 3], wants: &mut Vec<ModelWant>) {
    let piece = f64::from(parts[1].2 - parts[1].1);
    let n = ((len / piece).round() as usize).clamp(1, 2000);
    let share = len / n as f64;
    for k in 0..n {
        let (name, lo, hi) = match k {
            _ if n == 1 => parts[1],
            0 => parts[0],
            k if k + 1 == n => parts[2],
            _ => parts[1],
        };
        let (p, d) = hermite(a, b, ((k as f64 + 0.5) * share / len).clamp(0.0, 1.0));
        let rot = DQuat::from_rotation_y(d.x.atan2(d.z));
        let stretch = (share / f64::from(hi - lo)).clamp(0.25, 4.0);
        let pos = p - rot * DVec3::new(0.0, 0.0, f64::from(lo + hi) * 0.5 * stretch);
        wants.push(ModelWant { grey: 0, item: 0,
            pmd: pmd.to_string(),
            look,
            variant: ONLY_PARTS,
            parts: vec![name],
            tints: Vec::new(),
            hide: Vec::new(), body: Body::Static,
            instance: Instance { position: pos.to_array(), basis: basis(rot.as_quat(), Vec3::new(1.0, 1.0, stretch as f32)) },
        });
    }
}

/// Collects every building, curve, sign and far model of `area`.
pub(crate) fn collect(vfs: &Vfs, jobs: &Jobs, sizes: Sizes<'_>, defs: &WorldDefs, map: &Loaded, area: Region, memo: &PieceMemo) -> Items {
    wts_trace::zone!("world items");
    let debug = std::env::var_os("WTS_ITEMS_DEBUG").is_some();
    let mut out = Items::default();
    // Pass 1: what each item wants.
    struct Bld<'a> {
        b: &'a wts_formats::map::items::Buildings,
        a: &'a Node,
        c: &'a Node,
    }
    struct Crv<'a> {
        c: &'a wts_formats::map::items::CurveMulti,
        a: &'a Node,
        d: &'a Node,
        /// Item header flags (the collision gate, `curve_coll::solid`).
        flags: u32,
    }
    let mut buildings: Vec<Bld<'_>> = Vec::new();
    let mut curves: Vec<Crv<'_>> = Vec::new();
    let mut single_curves = Vec::new();
    let mut sign_builds: Vec<Built> = Vec::new();
    for item in &map.items {
        match &item.data {
            ItemData::Buildings(b) => {
                let (Some(a), Some(c)) = (map.node(b.node_uids[0]), map.node(b.node_uids[1])) else { continue };
                if BUILDINGS_ITEMS && area.holds_curve(node_position(a), node_position(c)) {
                    buildings.push(Bld { b, a, c });
                }
            }
            ItemData::Curve(c) => match &**c {
                wts_formats::map::items::Curve::Multi(m) => {
                    let (Some(a), Some(d)) = (map.node(m.node_uids[0]), map.node(m.node_uids[1])) else { continue };
                    if debug && curves.len() < 5 {
                        eprintln!("curve nodes {:?} mask {:#x} subs {}", m.node_uids, m.subcurve_mask, m.subcurves.len());
                    }
                    if area.holds_curve(node_position(a), node_position(d)) {
                        curves.push(Crv { c: m, a, d, flags: item.header.flags });
                    }
                }
                wts_formats::map::items::Curve::Single(s) => single_curves.push(s),
            },
            ItemData::Sign(s) => {
                let Some(node) = map.node(s.node_uid) else { continue };
                if !area.holds(node_position(node)) {
                    continue;
                }
                let token = s.model.to_string();
                let Some(u) = defs.signs.get(&token) else {
                    out.missing.insert(format!("sign def {token}"));
                    continue;
                };
                let Some(pmd) = u.get("model_desc") else { continue };
                if debug {
                    eprintln!("SIGN {pmd} at {:.0} {:.0}", node_position(node)[0], node_position(node)[2]);
                }
                let look = if s.look.0 != 0 { s.look.0 } else { u.get("look_name").map_or(0, wts_formats::token) };
                // The boards of a templated sign: shields, arrows, frames and text (signs.rs).
                let r = crate::signs::resolve(vfs, s, pmd);
                // One body for the sign, its stand and board panels: their masses add (spec world-content-2 22.4 item 2.1).
                let body = match sign_body(item.header.flags, u.get("dynamic"), u.get("mass")) {
                    Body::Free(kg) => Body::Free(kg + r.models.iter().map(|m| m.mass).sum::<f32>()),
                    b => b,
                };
                out.wants.push(ModelWant { grey: 0, item: 0,
                    pmd: pmd.to_string(),
                    look,
                    variant: s.variant.0,
                    parts: Vec::new(),
                    tints: Vec::new(),
                    hide: Vec::new(),
                    body,
                    instance: Instance { position: node_position(node), basis: basis(dquat(node.rotation).as_quat(), Vec3::ONE) },
                });
                *out.counts.entry("Sign").or_default() += 1;
                if debug {
                    for p in &r.problems {
                        eprintln!("SIGN {pmd}: {p}");
                    }
                }
                // The template's posts and board panels, set in the sign model's frame. The stand is part of the
                // sign's body and the sign's flag wins (spec world-content-2 22.4 item 5).
                let rot = dquat(node.rotation).as_quat();
                let part_body = if matches!(body, Body::Free(_)) { Body::FreePart } else { body };
                for m in &r.models {
                    let at = DVec3::from(node_position(node)) + (rot * m.position).as_dvec3();
                    out.wants.push(ModelWant { grey: 0, item: 0,
                        pmd: m.pmd.clone(),
                        look: wts_formats::token(&m.look),
                        variant: wts_formats::token(&m.variant),
                        parts: Vec::new(),
                        tints: Vec::new(),
                        hide: Vec::new(),
                        body: part_body,
                        instance: Instance { position: at.to_array(), basis: basis(rot * m.rotation, Vec3::ONE) },
                    });
                }
                if !r.quads.is_empty() {
                    let mut b = Built::new(crate::build::MeshClass::Item, DVec3::from(node_position(node)));
                    for q in &r.quads {
                        let batch = b.batches.entry(q.material.clone()).or_default();
                        let base = batch.pos.len() as u32;
                        let n = (rot * q.normal).to_array();
                        for (c, uv) in q.corners.iter().zip(q.uvs) {
                            batch.pos.push((rot * *c).to_array());
                            batch.nrm.push(n);
                            batch.uv.push(uv);
                        }
                        batch.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                    }
                    sign_builds.push(b);
                    *out.counts.entry("SignBoard").or_default() += 1;
                }
            }
            ItemData::FarModel(f) => {
                let anchor = f.node_uids.first().and_then(|u| map.node(*u));
                let Some(anchor) = anchor else { continue };
                if !area.holds(node_position(anchor)) {
                    continue;
                }
                // Node 0 is the item's own node, the centre of the rectangle the models are meant
                // to be seen from (`half_size`); model `i` stands at node `i + 1`. Every far-model
                // item of the stock map has one node more than models. Read as node `i`, the first
                // model stood on the centre, over the road, and the last one was never placed.
                let own = usize::from(f.node_uids.len() > f.models.len());
                for (i, e) in f.models.iter().enumerate() {
                    let Some(node) = f.node_uids.get(i + own).and_then(|u| map.node(*u)) else { continue };
                    let token = e.model.to_string();
                    let Some(pmd) = defs.far_models.get(&token).and_then(|u| u.get("model_desc")) else {
                        out.missing.insert(format!("far model {token}"));
                        continue;
                    };
                    let s = Vec3::new(e.scale.x, e.scale.y, e.scale.z);
                    let s = if s.length_squared() < 1e-6 { Vec3::ONE } else { s };
                    out.wants.push(ModelWant { grey: 0, item: 0,
                        pmd: pmd.to_string(),
                        look: 0,
                        variant: 0,
                        parts: Vec::new(),
                        tints: Vec::new(),
                        hide: Vec::new(), body: Body::Static,
                        instance: Instance { position: node_position(node), basis: basis(dquat(node.rotation).as_quat(), s) },
                    });
                    *out.counts.entry("FarModel").or_default() += 1;
                }
            }
            _ => {}
        }
    }
    let _ = single_curves;
    // Road-side models (delineator posts): `road_posts.rs`.
    if std::env::var_os("WTS_NO_ROAD_POSTS").is_none() {
        let posts = crate::road_posts::collect(vfs, defs, map, &area, &mut out.wants);
        if posts > 0 {
            *out.counts.entry("RoadPost").or_default() += posts;
        }
    }
    // Buildings: models need their size, so cook them (the cache serves the world pass again).
    let bld_models: Vec<Vec<(String, u64)>> = buildings
        .iter()
        .map(|x| {
            let Some(s) = defs.building_schemes.get(&x.b.scheme.to_string()) else { return Vec::new() };
            // `player_limiter` schemes (invisible wall, dead end, direction
            // blocker) only stop the player; their models are editor markers.
            if s.get("player_limiter") == Some("true") {
                return Vec::new();
            }
            s.all("models")
                .filter_map(|m| defs.building_models.get(m.split_once('.').map_or(m, |p| p.1)))
                .filter_map(|u| u.get("model_desc").map(|p| (p.to_string(), u.get("look_name").map_or(0, wts_formats::token))))
                .collect()
        })
        .collect();
    // Railing models: which parts are drawn and whether they are laid one after another.
    let railing_paths: Vec<String> = buildings
        .iter()
        .filter_map(|x| defs.building_schemes.get(&x.b.scheme.to_string()))
        .flat_map(|s| s.all("models"))
        .filter_map(|m| defs.building_models.get(m.split_once('.').map_or(m, |p| p.1)))
        .filter(|u| u.get("railing_model") == Some("true"))
        .filter_map(|u| u.get("model_desc").map(str::to_string))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let railings: HashMap<&str, Railing> = railing_paths.iter().map(String::as_str).zip(jobs.map(&railing_paths, 4, &|p| Model::load(vfs, p).ok().map(|m| Railing::of(&m)))).filter_map(|(p, r)| Some((p, r?))).collect();
    let paths: Vec<String> = bld_models.iter().flatten().map(|m| m.0.clone()).collect::<HashSet<_>>().into_iter().collect();
    let sizes: HashMap<String, Option<([f32; 3], [f32; 3])>> =
        paths.iter().cloned().zip(jobs.map(&paths, 1, &|p| sizes(p))).collect();
    for (x, models) in buildings.iter().zip(&bld_models) {
        if models.is_empty() {
            if defs.building_schemes.contains_key(&x.b.scheme.to_string()) {
                continue; // invisible wall, dead end and the like
            }
            out.missing.insert(format!("building scheme {}", x.b.scheme));
            continue;
        }
        if debug {
            eprintln!("building scheme {} models {:?} len {:.1}", x.b.scheme, models, arc_length(x.a, x.c));
        }
        let len = arc_length(x.a, x.c);
        // Smallest model decides the grid; a mix of models alternates by seed.
        let mut at = 0.0;
        let mut k = 0u32;
        let mut guard = 0;
        let mut placed = false;
        while at < len - 0.05 && guard < 2000 {
            guard += 1;
            let (pmd, look) = &models[(rng(x.b.random_seed, k) * models.len() as f32) as usize % models.len()];
            k += 1;
            let Some(Some((min, max))) = sizes.get(pmd) else {
                out.missing.insert(format!("model {pmd}"));
                break;
            };
            let railing = railings.get(pmd.as_str());
            if let Some(parts) = railing.and_then(|r| r.apart.as_ref()) {
                lay_railing(x.a, x.c, len, pmd, *look, parts, &mut out.wants);
                placed = true;
                break;
            }
            let m_len = f64::from(max[2] - min[2]).max(0.5);
            let remaining = len - at;
            if remaining < m_len * 0.5 && placed {
                break;
            }
            let c = at + m_len * 0.5;
            let (p, d) = hermite(x.a, x.c, (c / len).clamp(0.0, 1.0));
            let yaw = (-d.x).atan2(-d.z);
            let rot = DQuat::from_rotation_y(yaw);
            let centre = DVec3::new(f64::from(min[0] + max[0]) * 0.5, 0.0, f64::from(min[2] + max[2]) * 0.5);
            let pos = p - rot * centre;
            out.wants.push(ModelWant { grey: 0, item: 0,
                pmd: pmd.clone(),
                look: *look,
                // A railing model is drawn without its collision stand-ins.
                variant: if railing.is_some() { ONLY_PARTS } else { 0 },
                parts: railing.map_or(Vec::new(), |r| r.drawn.clone()),
                tints: Vec::new(),
                hide: Vec::new(), body: Body::Static,
                instance: Instance { position: pos.to_array(), basis: basis(rot.as_quat(), Vec3::ONE) },
            });
            placed = true;
            at += m_len;
        }
        if placed {
            *out.counts.entry("Buildings").or_default() += 1;
        }
    }
    // Curves: load each distinct curve model once, then bend per subcurve.
    let curve_tokens: Vec<String> = curves
        .iter()
        .flat_map(|c| c.c.subcurves.iter().map(|s| s.model.to_string()))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let loaded: Vec<Option<CurveDef>> = jobs.map(&curve_tokens, 1, &|t| {
        let u = defs.curve_models.get(t)?;
        let pmd = u.get("model_desc")?.to_string();
        let model = Model::load(vfs, &pmd).ok()?;
        let has_pmc = vfs.contains(&format!("{}.pmc", model.path.trim_start_matches('/').trim_end_matches(".pmd")));
        let variations: Vec<(String, Vec<(Vec<u64>, f32)>)> = entries(u, "variation").map(parse_variation).collect();
        let one = |s: &str| parse_parts(s).first().copied().unwrap_or(0);
        let inner = entries(u, "fixed_inner_start").zip(entries(u, "fixed_inner_end")).map(|(s, e)| (one(s), one(e))).collect();
        let keep = |key: &str| u.all(key).flat_map(parse_parts).collect::<HashSet<u64>>();
        let twins = crate::curve_coll::twins(&model);
        // Substance of the collision parts' materials, per look (spec item-collision-and-curves 11.2).
        let coll_mats: HashSet<usize> = model.pieces.iter().filter(|p| twins.values().any(|t| *t == model.part_names[p.part])).map(|p| p.material).collect();
        let invis = model.desc.materials.iter().map(|look| look.iter().enumerate().map(|(i, m)| coll_mats.contains(&i) && wts_formats::material::Material::load(vfs, m).is_ok_and(|m| m.substance.as_deref() == Some("invis"))).collect()).collect();
        let no_stretch = u.get("no_geometry_stretch").is_some_and(|v| v.trim() == "true");
        Some(CurveDef { model, pmd, variations, inner, no_stretch, keep_start: keep("no_stretch_start"), keep_end: keep("no_stretch_end"), has_pmc, twins, invis })
    });
    // Cook every piece of the curve models on the jobs; the bends below then only look them up.
    let all_pieces: Vec<(&Model, usize)> = loaded.iter().flatten().flat_map(|d| (0..d.model.pieces.len()).map(move |i| (&d.model, i))).collect();
    let _held: Vec<Arc<SourcePiece>> = jobs.map(&all_pieces, 4, &|(m, i)| memo.get(m, *i));
    let defs_by_token: HashMap<&String, &CurveDef> = curve_tokens.iter().zip(&loaded).filter_map(|(t, d)| d.as_ref().map(|d| (t, d))).collect();
    let mut cells: HashMap<(i32, i32, bool), Built> = HashMap::new();
    // Every curve item read, for the end-piece test against the items that meet at a node.
    let neighbours: HashMap<u64, &CurveMulti> = map
        .items
        .iter()
        .filter_map(|i| match &i.data {
            ItemData::Curve(c) => match &**c {
                wts_formats::map::items::Curve::Multi(m) => Some((i.header.uid, m)),
                wts_formats::map::items::Curve::Single(_) => None,
            },
            _ => None,
        })
        .collect();
    for c in &curves {
        let before = neighbours.get(&c.a.backward_item_uid).copied();
        let after = neighbours.get(&c.d.forward_item_uid).copied();
        // Node roll (spec item-collision-and-curves 6): the cross-section follows the nodes' up vectors.
        // roads-complete R7.2 (O9 settled): the layout length is the stored item length, never recomputed; a straight-flag
        // item takes the whole-unit node distance (item-collision-and-curves 13.5). R2.2/R7.6: the control offsets use
        // tangent factor 1/3, or 1.0 with item flag bit 21 [code].
        let pos = |n: &Node| [n.position[0].0, n.position[1].0, n.position[2].0];
        let len_f32 = crate::item_curve::item_length(c.flags, c.c.length, pos(c.a), pos(c.d));
        let len = f64::from(len_f32);
        // item-collision-and-curves 14.1: bit 21 is the straight lerp between the nodes, and its evaluator takes no roll.
        let curve = if c.flags & crate::item_curve::STRAIGHT != 0 {
            CurveRec::from_nodes_straight(c.a, c.d, len_f32)
        } else {
            CurveRec::from_nodes_len(c.a, c.d, len_f32, crate::item_curve::tangent_factor(c.flags)).with_node_roll(c.a, c.d)
        };
        if !crate::item_curve::draws(len_f32) {
            continue;
        }
        let mut any = false;
        // Collision for the first sub-curve in use only (spec item-collision-and-curves 11.4 gate).
        let mut coll = crate::curve_coll::solid(c.flags).then(|| [crate::curve_coll::Shape::default(), crate::curve_coll::Shape { invis: true, ..Default::default() }]);
        let mut first = true;
        let slots = (0..4u32).filter(|k| c.c.subcurve_mask & (1 << k) != 0);
        for (k, s) in slots.zip(&c.c.subcurves) {
            let token = s.model.to_string();
            let (joined_back, joined_fwd) = (joined(before, Some(c.c), k), joined(Some(c.c), after, k));
            let Some(def) = defs_by_token.get(&token) else {
                if defs.curve_models.get(&token).is_some_and(|u| u.get("model_desc").is_none()) {
                    continue; // vegetation-only curve
                }
                out.missing.insert(format!("curve model {token}"));
                continue;
            };
            if std::env::var("WTS_ITEMS_SKIP").is_ok_and(|k| def.model.path.contains(&k)) {
                continue;
            }
            if debug {
                eprintln!("CURVE {token} {} at {:.0} {:.0} len {:.1} look {} fixed {} scale {} flags {:#x} stretch {} first {} last {} centre {} start_off {:?} end_off {:?} h0 {} heights {:?} end {:.1} {:.1} {:.1}", def.model.path, dpos(c.a).x, dpos(c.a).z, len, s.look, s.fixed_step, s.scale, s.flags, s.stretch_coef, s.first_part, s.last_part, s.center_part_variation, s.start_offset, s.end_offset, s.initial_height_offset, s.height_offsets, dpos(c.d).x, dpos(c.d).y, dpos(c.d).z);
            }
            bend_curve(c.a, c.d, curve, len, def, s.look.0, s, len, Ends { joined_back, joined_fwd, wants: &mut out.wants, coll: coll.as_mut().filter(|_| first) }, memo, &mut cells);
            first = false;
            any = true;
        }
        if let Some(shapes) = coll {
            out.coll.shapes.extend(shapes.into_iter().filter(|s| !s.tris.is_empty()));
        }
        if any {
            *out.counts.entry("Curve").or_default() += 1;
        }
    }
    let mut cells: Vec<_> = cells.into_iter().collect();
    cells.sort_by_key(|c| c.0);
    out.builds = cells.into_iter().map(|c| c.1).collect();
    out.builds.extend(sign_builds);
    out
}

/// Further pure rules of `world-items-complete.md`: guards, LOD lists, flags, vegetation detail, people, signals, road
/// events and train lane sources. No map access; callers supply the data.
pub mod item_rules_more {
    /// world-items-complete.md V1, a guard id of 0 passes; otherwise it passes when any one set of DLC bits is
    /// fully owned. A failing item stays loaded but is hidden (no draw, no collision).
    pub fn guard_passes(guard_id: u32, sets: &[u64], owned: u64) -> bool {
        guard_id == 0 || sets.iter().any(|s| s & owned == *s)
    }

    /// world-items-complete.md V4, an item owned by a Far Model item is drawn only through that far model.
    pub fn far_owned_drawn(owned_by_far_model: bool, through_far_model: bool) -> bool {
        !owned_by_far_model || through_far_model
    }

    /// world-items-complete.md V6, more than 3 dynamic LOD distances are cut to 3; if the description count then
    /// differs from the distance count, both lists are emptied (no dynamic LOD). Returns the distances kept.
    pub fn dynamic_lod_dists(desc_count: usize, dists: &[f32]) -> Vec<f32> {
        let kept = &dists[..dists.len().min(3)];
        if kept.len() == desc_count { kept.to_vec() } else { Vec::new() }
    }

    /// Which instances a model item builds (world-items-complete.md V8).
    #[derive(Debug, PartialEq, Eq)]
    pub enum LodVariant {
        /// Main model plus one instance per dynamic LOD entry.
        MainWithDynamic,
        /// Main model only.
        MainOnly,
        /// One instance from `static_lod_path[i]`.
        Static(usize),
    }

    /// world-items-complete.md V8, `v` is item flag bits 4-7; `flags2_bit10` is flag word 2 bit 10.
    pub fn lod_variant(item_flags: u32, flags2_bit10: bool, static_len: usize) -> LodVariant {
        let v = ((item_flags >> 4) & 0xf) as usize;
        if v == 0 {
            if flags2_bit10 { LodVariant::MainOnly } else { LodVariant::MainWithDynamic }
        } else if v - 1 < static_len {
            LodVariant::Static(v - 1)
        } else {
            LodVariant::MainOnly
        }
    }

    /// world-items-complete.md V9, dither fade `sat(d x scale + bias)`; pixels with alpha below 0.05 are dropped.
    pub fn lod_fade(d: f32, scale: f32, bias: f32) -> f32 {
        (d * scale + bias).clamp(0.0, 1.0)
    }
    /// V9: a fade starts at 0.8 x its end distance.
    pub fn lod_fade_start(end: f32) -> f32 {
        0.8 * end
    }
    /// V9: the dither drops a pixel whose alpha after the dither is below this.
    pub const LOD_ALPHA_DROP: f32 = 0.05;

    /// world-items-complete.md V10, curve item flag bit 20 is "Low detail"; curve collision is not built when set.
    /// No rule drops the curve at a graphics setting.
    pub fn curve_collision_built(item_flags: u32) -> bool {
        item_flags & (1 << 20) == 0
    }

    /// world-items-complete.md V11, Options entries for `r_mirror_view_distance`, meters; default 80.
    pub const MIRROR_VIEW_DISTANCES: [u32; 4] = [80, 120, 200, 400];
    /// V11: the default entry.
    pub const MIRROR_VIEW_DEFAULT: u32 = 80;

    /// world-items-complete.md V12, a vegetation point is hi-detail when `dist^2 < high_poly_distance^2`, unless
    /// its side flag disables it; sprite-only models never go hi; a sphere of kind 2 (low) or 3 (hi) overrides.
    /// `dist` is to the grid row's edge midpoint fixed at build time, not the camera.
    pub fn vegetation_hi(dist: f32, high_poly_distance: u8, side_disabled: bool, sprite_only: bool, sphere_kind: Option<u8>) -> bool {
        match sphere_kind {
            Some(2) => return false,
            Some(3) => return !sprite_only,
            _ => {}
        }
        if sprite_only || side_disabled {
            return false;
        }
        let h = f32::from(high_poly_distance);
        dist * dist < h * h
    }

    /// world-items-complete.md V13, `draw_distance` of every `tr_semaphore_model` unit, meters.
    pub const SEMAPHORE_DRAW_DISTANCE: f32 = 500.0;

    /// world-items-complete.md C5, one node and speed 0 stands; several nodes and speed above 0 walk the polyline.
    #[derive(Debug, PartialEq, Eq)]
    pub enum MoverKind {
        Standing,
        Walking,
    }
    /// C5: classify a mover item; other combinations are not in stock data.
    pub fn mover_kind(nodes: usize, speed: f32) -> Option<MoverKind> {
        if nodes == 1 && speed == 0.0 {
            Some(MoverKind::Standing)
        } else if nodes > 1 && speed > 0.0 {
            Some(MoverKind::Walking)
        } else {
            None
        }
    }

    /// world-items-complete.md C6, the (body, variant) pairs whose body tags include every group `desc_tag`.
    /// Returns indices; empty means "Cannot find mover desc" and nothing stands.
    pub fn mover_candidates(pair_tags: &[Vec<&str>], desc_tags: &[&str]) -> Vec<usize> {
        (0..pair_tags.len()).filter(|&i| desc_tags.iter().all(|t| pair_tags[i].contains(t))).collect()
    }
    /// C6: one candidate drawn uniformly, `u` in [0, 1).
    pub fn mover_pick(candidates: &[usize], u: f32) -> Option<usize> {
        if candidates.is_empty() {
            return None;
        }
        Some(candidates[((u * candidates.len() as f32) as usize).min(candidates.len() - 1)])
    }

    /// world-items-complete.md C8, a signal is created red with 0 s left, then advanced by `offset` s, so it sits
    /// `offset` s past the start of green; returns the position in the cycle `(offset mod cycle)`.
    pub fn signal_start_phase(offset: f32, cycle: f32) -> f32 {
        offset.rem_euclid(cycle)
    }

    /// world-items-complete.md C10, road event set 0 and set 1: (max events, min spacing m, probability).
    pub const ROAD_EVENT_SETS: [(u32, f32, f32); 2] = [(100, 1500.0, 0.017), (100, 30.0, 0.5)];

    /// world-items-complete.md T13: a type with limit `limit` admits a new train only while fewer than `limit` of that type
    /// are alive, standing depot trains included, so one standing train at limit 1 blocks every moving train of the type.
    pub fn train_may_spawn(limit: u32, alive_of_type: u32) -> bool {
        alive_of_type < limit
    }

    /// world-items-complete.md C1, the three sources of parked vehicles, all read at sector load.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ParkedSource {
        /// A Hookup map item whose unit name is `traffic.parked.*`.
        HookupItem,
        /// A model locator naming a `parked_vehicle` or `parked_trailer` unit.
        ModelLocator,
        /// A prefab spawn point.
        PrefabSpawn,
    }

    /// world-items-complete.md C1, a hookup unit name such as `traffic.parked.car.common` is a parked-vehicle source;
    /// parking lanes and traffic AI are not.
    pub fn hookup_is_parked(unit: &str) -> bool {
        unit.starts_with("traffic.parked.")
    }

    /// world-items-complete.md V2 item 1, the view-distance byte `b` means `10 x b` meters.
    pub fn view_distance_m(b: u8) -> f64 {
        10.0 * f64::from(b)
    }

    /// world-items-complete.md V2 item 3, the horizontal range radius `R = 1.1 x (10 x b) + 0.125` m.
    pub fn active_radius(b: u8) -> f64 {
        1.1 * view_distance_m(b) + 0.125
    }

    /// world-items-complete.md V2 item 3, vertical half span of the range shape: height is ignored.
    pub const ACTIVE_HALF_HEIGHT: f64 = 10_000.0;

    /// Bounding octagon of an item: min and max along x, y, z, (x+z)/2 and (x-z)/2 (world-items-complete.md V2 item 2).
    #[derive(Clone, Copy, Debug)]
    pub struct Octagon {
        pub x: [f64; 2],
        pub y: [f64; 2],
        pub z: [f64; 2],
        pub xpz: [f64; 2],
        pub xmz: [f64; 2],
    }

    impl Octagon {
        /// The octagon of an axis box.
        pub fn from_box(min: [f64; 3], max: [f64; 3]) -> Self {
            Octagon {
                x: [min[0], max[0]],
                y: [min[1], max[1]],
                z: [min[2], max[2]],
                xpz: [(min[0] + min[2]) / 2.0, (max[0] + max[2]) / 2.0],
                xmz: [(min[0] - max[2]) / 2.0, (max[0] - min[2]) / 2.0],
            }
        }
    }

    /// world-items-complete.md V2 items 3 and 4, an item is in range when its octagon overlaps the range shape around
    /// the camera on all five axes: radius `R` on x and z, `R x 0.70711 + 0.0884` on the two diagonals (centered on the
    /// camera's own diagonal coordinates), plus or minus 10,000 m vertically.
    pub fn in_active_range(o: &Octagon, camera: [f64; 3], b: u8) -> bool {
        let r = active_radius(b);
        let d = r * 0.70711 + 0.0884;
        let hit = |a: [f64; 2], c: f64, h: f64| a[1] >= c - h && a[0] <= c + h;
        hit(o.x, camera[0], r)
            && hit(o.z, camera[2], r)
            && hit(o.y, camera[1], ACTIVE_HALF_HEIGHT + 0.125)
            && hit(o.xpz, (camera[0] + camera[2]) / 2.0, d)
            && hit(o.xmz, (camera[0] - camera[2]) / 2.0, d)
    }

    /// world-items-complete.md C7, the cycle of a signal program is the sum of its four phase durations (seconds,
    /// read from `def/world/semaphore_profile*.sii`); phase `p` then runs modulo this value.
    pub fn signal_cycle(durations: [f64; 4]) -> f64 {
        durations.iter().sum()
    }

    /// world-items-complete.md T1 and T14, the depot rule `s_train_dp` needs a covering `company_area` Traffic Area; no
    /// Trajectory item at the Bakersfield or Rail Export depots gives a train rule, so this is the only gate.
    pub fn depot_rule_reachable(covering_area_tags: &[&str]) -> bool {
        covering_area_tags.contains(&"company_area")
    }

    /// world-items-complete.md T1, density rules a rail lane type reaches, before `additional_rules[]` expansion.
    pub fn train_lane_rules(lane: &str) -> &'static [&'static str] {
        match lane {
            "rail.train" => &["s_train_crg", "s_train_p"],
            "rail.train.cargo" => &["s_train_crg"],
            "rail.train.cargo_low" => &["s_train_crgl"],
            "rail.train.passenger" => &["s_train_p"],
            "rail.train_wire.passenger" => &["s_train_w"],
            "rail.train.metro" => &["s_train_m"],
            _ => &[],
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // world-items-complete.md V1
        // world-items-complete.md 1
        #[test]
        fn v1_guard() {
            assert!(guard_passes(0, &[], 0));
            assert!(guard_passes(5, &[0b011, 0b100], 0b100));
            assert!(!guard_passes(5, &[0b011], 0b001), "set must be fully owned");
            assert!(guard_passes(5, &[0b011, 0b100], u64::MAX));
        }

        // world-items-complete.md V4
        #[test]
        fn v4_far_model_parent() {
            assert!(!far_owned_drawn(true, false));
            assert!(far_owned_drawn(true, true));
            assert!(far_owned_drawn(false, false));
        }

        // world-items-complete.md V6
        #[test]
        fn v6_lod_lists() {
            assert_eq!(dynamic_lod_dists(2, &[50.0, 100.0]), vec![50.0, 100.0]);
            assert!(dynamic_lod_dists(4, &[1.0, 2.0, 3.0, 4.0]).is_empty(), "cut to 3, counts differ, both emptied");
            assert!(dynamic_lod_dists(2, &[50.0]).is_empty());
            assert_eq!(dynamic_lod_dists(3, &[1.0, 2.0, 3.0]).len(), 3);
        }

        // world-items-complete.md V8
        #[test]
        fn v8_static_variant() {
            assert_eq!(lod_variant(0, false, 2), LodVariant::MainWithDynamic);
            assert_eq!(lod_variant(0, true, 2), LodVariant::MainOnly);
            assert_eq!(lod_variant(2 << 4, false, 2), LodVariant::Static(1));
            assert_eq!(lod_variant(3 << 4, false, 2), LodVariant::MainOnly, "index past the list uses the main model");
            assert_eq!(lod_variant(0x1 << 4 | 0x1, true, 1), LodVariant::Static(0), "v >= 1 ignores flag 2 bit 10");
        }

        // world-items-complete.md V9
        #[test]
        fn v9_fade() {
            assert_eq!(lod_fade_start(100.0), 80.0);
            assert_eq!(lod_fade(10.0, 0.1, -1.0), 0.0);
            assert_eq!(lod_fade(15.0, 0.1, -1.0), 0.5);
            assert_eq!(lod_fade(99.0, 0.1, 0.0), 1.0);
            assert!(0.04 < LOD_ALPHA_DROP && LOD_ALPHA_DROP < 0.06);
        }

        // world-items-complete.md V10
        #[test]
        fn v10_low_detail() {
            assert!(curve_collision_built(0));
            assert!(!curve_collision_built(1 << 20));
            assert!(curve_collision_built(!(1u32 << 20)));
        }

        // world-items-complete.md V11
        #[test]
        fn v11_mirror() {
            assert_eq!(MIRROR_VIEW_DISTANCES[0], MIRROR_VIEW_DEFAULT);
            assert_eq!(MIRROR_VIEW_DISTANCES, [80, 120, 200, 400]);
        }

        // world-items-complete.md V12
        #[test]
        fn v12_vegetation() {
            assert!(vegetation_hi(49.0, 50, false, false, None));
            assert!(!vegetation_hi(50.0, 50, false, false, None), "strictly below");
            assert!(!vegetation_hi(10.0, 50, true, false, None));
            assert!(!vegetation_hi(10.0, 50, false, true, None));
            assert!(!vegetation_hi(10.0, 50, false, false, Some(2)));
            assert!(vegetation_hi(500.0, 50, true, false, Some(3)));
        }

        // world-items-complete.md V13
        #[test]
        fn v13_semaphore() {
            assert_eq!(SEMAPHORE_DRAW_DISTANCE, 500.0);
        }

        // world-items-complete.md C5, C6
        // world-items-complete.md 2
        #[test]
        fn c5_c6_people() {
            assert_eq!(mover_kind(1, 0.0), Some(MoverKind::Standing));
            assert_eq!(mover_kind(3, 1.4), Some(MoverKind::Walking));
            assert_eq!(mover_kind(1, 1.4), None);
            let pairs = vec![vec!["man", "city"], vec!["woman", "city", "rural"], vec!["man"]];
            let c = mover_candidates(&pairs, &["man", "city"]);
            assert_eq!(c, vec![0]);
            let c2 = mover_candidates(&pairs, &["city"]);
            assert_eq!(c2, vec![0, 1]);
            assert_eq!(mover_pick(&c2, 0.0), Some(0));
            assert_eq!(mover_pick(&c2, 0.99), Some(1));
            assert_eq!(mover_pick(&mover_candidates(&pairs, &["dog"]), 0.5), None, "no match: nothing stands");
        }

        // world-items-complete.md C8
        #[test]
        fn c8_signal_start() {
            assert_eq!(signal_start_phase(26.0, 68.0), 26.0);
            assert_eq!(signal_start_phase(70.0, 68.0), 2.0);
        }

        // world-items-complete.md C10
        #[test]
        fn c10_road_event_sets() {
            assert_eq!(ROAD_EVENT_SETS[0], (100, 1500.0, 0.017));
            assert_eq!(ROAD_EVENT_SETS[1], (100, 30.0, 0.5));
        }

        // world-items-complete.md T13
        // world-items-complete.md 3
        #[test]
        fn t13_count_sharing() {
            assert!(train_may_spawn(1, 0));
            assert!(!train_may_spawn(1, 1), "one standing depot train blocks the type");
            assert!(train_may_spawn(2, 1));
        }

        // world-items-complete.md V2
        #[test]
        fn v2_range_shape() {
            assert_eq!(view_distance_m(40), 400.0);
            assert!((active_radius(40) - 440.125).abs() < 1e-9);
            let o = Octagon::from_box([430.0, 0.0, -5.0], [450.0, 9.0, 5.0]);
            assert!(in_active_range(&o, [0.0, 0.0, 0.0], 40), "bounds edge at 430 m is inside 440.125");
            let far = Octagon::from_box([441.0, 0.0, -5.0], [450.0, 9.0, 5.0]);
            assert!(!in_active_range(&far, [0.0, 0.0, 0.0], 40));
            let high = Octagon::from_box([0.0, 5000.0, 0.0], [1.0, 5001.0, 1.0]);
            assert!(in_active_range(&high, [0.0, 0.0, 0.0], 40), "height is ignored");
            // The diagonal cuts a corner: a box at (400, 400) is inside on x and z but beyond the diagonal.
            let corner = Octagon::from_box([400.0, 0.0, 400.0], [401.0, 1.0, 401.0]);
            assert!(!in_active_range(&corner, [0.0, 0.0, 0.0], 40));
        }

        // world-items-complete.md C1
        #[test]
        fn c1_parked_hookups() {
            assert!(hookup_is_parked("traffic.parked.car.common"));
            assert!(hookup_is_parked("traffic.parked.truck"));
            assert!(!hookup_is_parked("traffic.car"));
            assert_ne!(ParkedSource::HookupItem, ParkedSource::ModelLocator);
            assert_ne!(ParkedSource::ModelLocator, ParkedSource::PrefabSpawn);
        }

        // world-items-complete.md C7
        #[test]
        fn c7_signal_cycle_sums_durations() {
            assert_eq!(signal_cycle([20.0, 4.0, 44.0, 0.0]), 68.0);
        }

        // world-items-complete.md T14
        #[test]
        fn t14_depot_needs_company_area() {
            assert!(depot_rule_reachable(&["container", "company_area"]));
            assert!(!depot_rule_reachable(&["container"]));
        }

        // world-items-complete.md T1
        #[test]
        fn t1_lane_sources() {
            assert_eq!(train_lane_rules("rail.train"), &["s_train_crg", "s_train_p"]);
            assert_eq!(train_lane_rules("rail.train.metro"), &["s_train_m"]);
            assert!(train_lane_rules("road").is_empty());
        }
    }
}

/// Partial build of `world-items-complete.md`: the visibility-area sets (V3) and the near-state hysteresis (V5).
/// Pure rules, no map access; the caller supplies the geometry.
pub mod item_rules {
    use glam::{DQuat, DVec3};

    /// world-items-complete.md V3 step 3: each of the hide and show sets holds at most 512 uids.
    pub const AREA_SET_CAP: usize = 512;

    /// world-items-complete.md V3 step 2: the camera is inside when `|local x| <= half_size_x` and
    /// `|local z| <= half_size_y` in the area node's frame; edges count as inside; height is not tested.
    pub fn area_active(center: DVec3, rotation: DQuat, half_size: [f32; 2], camera: DVec3) -> bool {
        let local = rotation.inverse() * (camera - center);
        local.x.abs() <= f64::from(half_size[0]) && local.z.abs() <= f64::from(half_size[1])
    }

    /// The child sets of the active areas for one update (world-items-complete.md V3 steps 3 and 4).
    #[derive(Default)]
    pub struct AreaSets {
        hide: Vec<u64>,
        show: Vec<u64>,
    }

    impl AreaSets {
        /// Adds one active area's children: flag bit 0 = 1 -> hide set, 0 -> show set (V3 step 3). An area whose
        /// children do not fit in the set adds none and returns false (the game logs "Visibility area children
        /// count overflow").
        pub fn add_area(&mut self, flags: u32, children: &[u64]) -> bool {
            let set = if flags & 1 == 1 { &mut self.hide } else { &mut self.show };
            if set.len() + children.len() > AREA_SET_CAP {
                return false;
            }
            set.extend_from_slice(children);
            true
        }

        /// V3 step 4: an ordinary item is drawn unless its uid is in the hide set; a show-area child is drawn only
        /// when its uid is in the show set. (Cut-plane hiding is a different rule.)
        pub fn drawn(&self, uid: u64, show_area_child: bool) -> bool {
            if show_area_child && !self.show.contains(&uid) {
                return false;
            }
            !self.hide.contains(&uid)
        }
    }

    /// world-items-complete.md V5, the near-state radius `N` in meters.
    pub const NEAR_RADIUS: f64 = 460.0;
    /// V5: the state goes off only beyond `1.2 N`.
    pub const NEAR_OFF_FACTOR: f64 = 1.2;

    /// V5: limits of the range shape for radius `r`: plus or minus `r + 0.125` along x and z, and
    /// `r x 0.70711 + 0.0884` along the two diagonal axes (V2 recipe without the 1.1 factor and the view byte).
    pub fn range_limits(r: f64) -> (f64, f64) {
        (r + 0.125, r * 0.70711 + 0.0884)
    }

    /// V5: the near state after one update, from whether the item's bounds meet the `N` shape and the `1.2 N`
    /// shape. Between the two shapes the state is kept.
    pub fn near_update(on: bool, meets_near: bool, meets_off: bool) -> bool {
        if on && !meets_off {
            false
        } else if !on && meets_near {
            true
        } else {
            on
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn v3_worked_example_area_edges() {
            let c = DVec3::new(100.0, 0.0, 200.0);
            assert!(area_active(c, DQuat::IDENTITY, [20.0, 10.0], DVec3::new(119.0, 5.0, 209.0)));
            assert!(!area_active(c, DQuat::IDENTITY, [20.0, 10.0], DVec3::new(121.0, 5.0, 209.0)));
            assert!(area_active(c, DQuat::IDENTITY, [20.0, 10.0], DVec3::new(120.0, 900.0, 210.0)), "edges inside, height ignored");
        }

        #[test]
        fn v3_hide_show_sets_and_overflow() {
            let mut s = AreaSets::default();
            assert!(s.add_area(1, &[7]));
            assert!(s.add_area(0, &[8]));
            assert!(!s.drawn(7, false), "hide set hides an ordinary item");
            assert!(s.drawn(9, false));
            assert!(s.drawn(8, true) && !s.drawn(9, true), "show-area child needs the show set");
            let many: Vec<u64> = (100..100 + AREA_SET_CAP as u64).collect();
            assert!(!s.add_area(1, &many), "513 uids do not fit");
            assert!(s.drawn(100, false), "an overflowing area adds none of its children");
        }

        #[test]
        fn v5_limits_and_hysteresis() {
            let (a, d) = range_limits(NEAR_RADIUS);
            assert_eq!(a, 460.125);
            assert!((d - 325.4).abs() < 0.1);
            assert_eq!(range_limits(NEAR_RADIUS * NEAR_OFF_FACTOR).0, 552.125);
            assert_eq!(range_limits(0.0).0, 0.125);
            assert!(near_update(false, true, true));
            assert!(near_update(true, false, true), "kept between N and 1.2 N");
            assert!(!near_update(false, false, true), "stays off between the shapes");
            assert!(!near_update(true, false, false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_curve_and_building_rules_stay_off() {
        // Owner 2026-12-13: unread rules leave the feature off (roads-complete A3-5, A3-6, WC2-LAYOUT).
        assert!(!BUILDINGS_ITEMS && !FIXED_STEP_PIECES && !PIECE_HEIGHT_OFFSETS);
    }

    #[test]
    fn part_length_is_the_extent_times_stretch_coef() {
        assert_eq!(part_length(Some((-2.0, 6.0)), 1.0), 8.0);
        assert_eq!(part_length(Some((-2.0, 6.0)), 1.5), 12.0);
        assert_eq!(part_length(None, 1.5), 0.0);
    }

    #[test]
    fn sign_body_follows_spec_22_4() {
        assert_eq!(sign_body(0, Some("true"), Some("50")), Body::Free(50.0));
        assert_eq!(sign_body(0, Some("true"), None), Body::Free(SIGN_DEFAULT_MASS));
        assert_eq!(sign_body(0, Some("false"), Some("50")), Body::Static);
        assert_eq!(sign_body(0, None, None), Body::Static);
        assert_eq!(sign_body(SIGN_NO_COLLISION, Some("true"), Some("50")), Body::None);
        assert_eq!(sign_body(SIGN_NO_COLLISION, Some("false"), None), Body::None);
    }

    const START: u64 = 1;
    const MID: u64 = 2;
    const END: u64 = 3;

    fn curve(mask: u32, subs: &[(&str, u32)]) -> CurveMulti {
        let subcurves = subs.iter().map(|&(model, flags)| Subcurve { model: model.parse().unwrap(), flags, ..Default::default() }).collect();
        CurveMulti { subcurve_mask: mask, subcurves, ..Default::default() }
    }

    fn len_of(p: u64) -> Option<f64> {
        match p {
            START => Some(2.0),
            MID => Some(3.0),
            END => Some(1.0),
            _ => None,
        }
    }

    fn laid(len: f64, start: Option<u64>, end: Option<u64>, no_stretch: bool) -> Vec<(u64, f64, f64)> {
        let groups = [(vec![MID], 1.0)];
        let r = |x: f64| (x * 1e6).round() / 1e6;
        lay(len, start, end, &groups, 7, &len_of, None, no_stretch, (false, false)).iter().map(|p| (p.part, r(p.from), r(p.to))).collect()
    }

    #[test]
    fn curves_join_on_the_same_model_in_the_same_slot() {
        let a = curve(0b01, &[("rail", 0)]);
        let b = curve(0b11, &[("rail", 0), ("fence", 0)]);
        assert!(joined(Some(&a), Some(&b), 0));
        // Slot 1 is not in use in `a`; a missing neighbour never joins.
        assert!(!joined(Some(&a), Some(&b), 1));
        assert!(!joined(None, Some(&b), 0));
        assert!(!joined(Some(&a), None, 0));
        // Slots, not list places: slot 1 of `b` is the fence.
        let c = curve(0b10, &[("fence", 0)]);
        assert!(joined(Some(&b), Some(&c), 1));
        assert!(!joined(Some(&a), Some(&c), 0));
        // Flag bit 31 of the first of the two breaks the join, of the second does not.
        let cut = curve(0b01, &[("rail", 1 << 31)]);
        assert!(!joined(Some(&cut), Some(&a), 0));
        assert!(joined(Some(&a), Some(&cut), 0));
    }

    #[test]
    fn every_piece_scales_unless_no_stretch_lists_it() {
        // 11 m: start 2, end 1, 8 m for centres of 3 m: three of them, 12 m in all; every piece times 11/12
        // (spec world-content-2 21.6 correction to 21.2 step 3).
        let got = laid(11.0, Some(START), Some(END), false);
        assert_eq!(got.iter().map(|p| p.0).collect::<Vec<_>>(), [START, MID, MID, MID, END]);
        assert!((got[0].2 - 2.0 * 11.0 / 12.0).abs() < 1e-5);
        assert!((got[1].2 - got[1].1 - 3.0 * 11.0 / 12.0).abs() < 1e-5);
        assert!((got[4].1 - (11.0 - 11.0 / 12.0)).abs() < 1e-5 && got[4].2 == 11.0);
        // `no_stretch_start` and `no_stretch_end` list both: they keep their length, the centres fill 8 m.
        let groups = [(vec![MID], 1.0)];
        let kept = lay(11.0, Some(START), Some(END), &groups, 7, &len_of, None, false, (true, true));
        assert!((kept[0].to - 2.0).abs() < 1e-9 && (kept[4].to - kept[4].from - 1.0).abs() < 1e-9);
        assert!((kept[1].to - kept[1].from - 8.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn an_unmatched_variation_lays_the_fallback_part_and_nothing_else() {
        // No groups (the item names no variation of the def): the fallback part, repeated (21.5).
        let got = lay(7.0, None, None, &[], 7, &len_of, Some(MID), false, (false, false));
        assert_eq!(got.iter().map(|p| p.part).collect::<Vec<_>>(), [MID, MID, MID]);
        assert!((got[2].to - 7.0).abs() < 1e-9);
        // No fallback either: only the ends.
        assert_eq!(lay(7.0, Some(START), None, &[], 7, &len_of, None, false, (false, false)).len(), 1);
    }

    #[test]
    fn fixed_step_pieces_are_one_step_long_and_the_end_stands_at_the_item_end() {
        let groups = [(vec![MID], 1.0)];
        // 160 m, step 75: start + 2 centres = 225 m, R = -65, f = 160 / 225; the end is extra, at t = 1.
        let (got, end) = lay_fixed(160.0, 75.0, Some(START), End::Named(END), &groups, 7, None);
        assert_eq!(got.iter().map(|p| p.0).collect::<Vec<_>>(), [START, MID, MID]);
        let step = 75.0 * 160.0 / 225.0 / 160.0;
        for (i, p) in got.iter().enumerate() {
            assert!((p.1 - i as f64 * step).abs() < 1e-9);
        }
        assert_eq!(end, Some(END));
        // An empty `last_part`: the first part of one more group draw.
        assert_eq!(lay_fixed(160.0, 75.0, None, End::Draw, &groups, 7, None).1, Some(MID));
        assert_eq!(lay_fixed(160.0, 75.0, None, End::None, &groups, 7, None).1, None);
        // Joined at both ends: the variation's fixed_inner names; an empty one is no piece.
        assert_eq!(fixed_ends(START, END, true, true, Some((0, 9))), (None, End::Named(9)));
        assert_eq!(fixed_ends(START, END, true, true, None), (None, End::None));
        assert_eq!(fixed_ends(START, 0, false, false, Some((8, 9))), (Some(START), End::Draw));
        assert_eq!(fixed_ends(0, END, false, false, None), (None, End::Named(END)));
    }

    #[test]
    fn an_end_without_a_part_gets_centre_pieces() {
        // Empty or joined (`None`) and a name the model does not have: no end piece.
        assert_eq!(laid(9.0, None, None, false), [(MID, 0.0, 3.0), (MID, 3.0, 6.0), (MID, 6.0, 9.0)]);
        assert_eq!(laid(9.0, Some(99), Some(99), false), laid(9.0, None, None, false));
        // Nothing is left after the start piece: no end piece.
        assert_eq!(laid(2.0, Some(START), Some(END), false), [(START, 0.0, 2.0)]);
    }

    #[test]
    fn no_geometry_stretch_stops_before_a_piece_that_does_not_fit() {
        // 8 m: two centres of 3 m, the third is longer than 1.05 x the 2 m left.
        assert_eq!(laid(8.0, None, None, true), [(MID, 0.0, 3.0), (MID, 3.0, 6.0)]);
        // 8.9 m: the third fits within 5% and all three shrink.
        let got = laid(8.9, None, None, true);
        assert_eq!(got.len(), 3);
        assert!((got[2].2 - 8.9).abs() < 1e-5);
    }

    #[test]
    fn centre_groups_come_from_the_items_own_mt19937_stream() {
        let groups = [(vec![MID], 1.0), (vec![END], 3.0)];
        let mut mt = Mt19937::new(1234);
        let mut picker = Picker::new(&groups, 1234);
        for _ in 0..64 {
            assert_eq!(picker.group(), if mt.unit() < 0.25 { [MID] } else { [END] });
        }
        // A group is laid in its written order and cut as soon as the length is used up.
        let both = [(vec![MID, END], 1.0)];
        let got = lay(7.0, None, None, &both, 0, &len_of, None, false, (false, false));
        assert_eq!(got.iter().map(|p| p.part).collect::<Vec<_>>(), [MID, END, MID]);
    }

    #[test]
    fn a_bent_copy_covers_the_stretch_it_was_given() {
        for (s0, s1) in [(0.0, 0.25), (0.25, 0.5), (0.0, 0.18), (0.18, 0.41), (0.45, 0.55), (0.9, 1.0), (0.0, 1.0)] {
            let (n, k, cover, z_hi, div) = cell(s0, s1, -2.0, 1.0);
            // The same sum as `BendParams::bend`, at the piece's two Z ends.
            let t = |z: f32| f64::from(k) / f64::from(n) + f64::from(((z_hi - z) / div).clamp(0.0, 1.0)) * cover;
            assert!((t(1.0) - s0).abs() < 1e-5 && (t(-2.0) - s1).abs() < 1e-5, "{s0} {s1}: {} {}", t(1.0), t(-2.0));
            assert!(cover * f64::from(n) <= 1.0 + 1e-6, "{s0} {s1}: outside its culling cell");
        }
        // Equal pieces that fill the curve share one record, as before.
        let a = cell(0.0, 0.25, -2.0, 1.0);
        let b = cell(0.5, 0.75, -2.0, 1.0);
        assert_eq!((a.0, a.2, a.3, a.4), (b.0, b.2, b.3, b.4));
        assert_eq!((a.1, b.1), (0, 2));
    }
}

/// Acceptance rows of `world-items-complete.md` that the content and train rule modules must reproduce. The values come
/// from the spec's section 0 and the rule text, not from the code under test.
#[cfg(test)]
mod world_items_parity {
    use crate::content::slot_rules::{fill_chance, light_at, pick_line, probability_passes, time_passes, Light, Stream};
    use crate::rail::train_rules::{
        attempt_interval, car_pitch, chain_order, count_limit, crossing_shortfall, first_car_offset, group_count, pattern_matches, rule_at, Step,
        AI_LIMIT, KEEP_ZONES, RANGED_RADIUS, RETRY_SECONDS, SPAWN_AHEAD, SPAWN_BEHIND, SPAWN_UNSEEN, STOP_SECONDS,
    };

    // world-items-complete.md 0
    // world-items-complete.md 4
    // world-items-complete.md 5
    #[test]
    fn section_0_acceptance_rows() {
        // Metro rule at 18:00: frequency 0.7, live limit trunc(1 x 1.86) = 1 (T2, T3).
        let (f, l) = rule_at(&[(0.0, 0.1, 1.0), (7.0, 0.8, 2.0), (17.0, 0.8, 2.0)], 18 * 60);
        assert!((f - 0.7).abs() < 1e-4 && (l - 1.857).abs() < 1e-3, "{f} {l}");
        assert_eq!(count_limit(2, 1.0, 1.0, l), 1);
        // One rule, M = D' = K = 1: (0.5 + 1.5) / 2 / 0.015 = 66.7 s (T4).
        assert!((attempt_interval(0.5, 0.015, 1.0, 1.0, 1.0) - 66.7).abs() < 0.05);
        // Signal offset 26, durations (20, 4, 44, 0): red with 41.9 s left 0.1 s after creation (C9).
        let (light, left) = light_at(26.0, 0.1, 20.0, 4.0, 68.0);
        assert!(light == Light::Red && (left - 41.9).abs() < 1e-9);
        // Two passing lines p1 = 0.9, p2 = 0.1: fill chance 0.91 (C2).
        assert!((fill_chance(&[0.9, 0.1]) - 0.91).abs() < 1e-12);
        // Cargo chain 5: 7 to 16 cars (T6).
        assert_eq!((group_count(7, 16, 0), group_count(7, 16, u32::MAX)), (7, 16));
    }

    // world-items-complete.md C2
    #[test]
    fn c2_slot_stream_and_line_pick() {
        // s0 = seed, s1 = seed + (seed >> 3), s2 = seed + (seed >> 5), s3 = seed x 0x81; seed 0 becomes 0x2e35d5ff.
        assert_eq!(Stream::seeded(64).words(), [64, 72, 66, 64 * 0x81]);
        assert_eq!(Stream::seeded(0).words()[0], 0x2e35_d5ff);
        // xorshift128 with shifts 11, 19, 8: the first draw from seed 1 (s = [1, 1, 1, 0x81]).
        let mut s = Stream::seeded(1);
        let t: u32 = 1 ^ (1 << 11);
        assert_eq!(s.next_u32(), 0x81 ^ (0x81 >> 19) ^ t ^ (t >> 8));
        // Pick among passing lines: (count x draw) >> 32; none = empty.
        assert_eq!((pick_line(0, 9), pick_line(5, 0), pick_line(5, u32::MAX)), (None, Some(0), Some(4)));
    }

    // world-items-complete.md C3
    #[test]
    fn c3_probability_and_time_units() {
        let mut s = Stream::seeded(3);
        let mut r = Stream::seeded(3);
        // The stream advances in every case, so a p <= 0 call consumes one draw like any other.
        assert!(!probability_passes(&mut s, 0.0));
        r.next_u32();
        assert_eq!(s.words(), r.words());
        let v = r.next_u32();
        let roll = (v & 0x00ff_ffff) as f32 * 100.0 / 16_777_216.0;
        assert_eq!(probability_passes(&mut s, 50.0), roll < 50.0);
        assert!(probability_passes(&mut s, 100.0));
        // Time unit: inclusive pairs on minute mod 1440; an empty list fails.
        assert!(time_passes(300, &[(300, 300)]) && time_passes(1440 + 5, &[(0, 10)]) && !time_passes(11, &[(0, 10)]) && !time_passes(0, &[]));
    }

    // world-items-complete.md C9
    #[test]
    fn c9_signal_clock_phases() {
        // Cycle 68 s: green [0, 20), yellow [20, 24), red [24, 68); the phase wraps at the cycle.
        assert_eq!(light_at(0.0, 19.9, 20.0, 4.0, 68.0).0, Light::Green);
        assert_eq!(light_at(0.0, 24.0, 20.0, 4.0, 68.0).0, Light::Red);
        let (l, left) = light_at(60.0, 10.0, 20.0, 4.0, 68.0);
        assert!(l == Light::Green && (left - 18.0).abs() < 1e-9, "{l:?} {left}");
    }

    // world-items-complete.md T2
    #[test]
    fn t2_rule_table_interpolates_around_the_day() {
        let tri = [(0.0, 0.1, 1.0), (12.0, 0.5, 3.0)];
        let (f, l) = rule_at(&tri, 6 * 60);
        assert!((f - 0.3).abs() < 1e-5 && (l - 2.0).abs() < 1e-5);
        // After the last triple the line runs on to the first one plus 24 h.
        let (f, _) = rule_at(&tri, 18 * 60);
        assert!((f - 0.3).abs() < 1e-5);
        assert_eq!(rule_at(&[(0.0, 0.015, 1.0)], 700), (0.015, 1.0));
    }

    // world-items-complete.md T3
    #[test]
    fn t3_live_count_limit() {
        assert_eq!(count_limit(5, 1.0, 1.0, 1.86), 1);
        assert_eq!(count_limit(5, 3.0, 2.0, 1.5), 3, "density capped at 2, then trunc(2 x 1.5)");
        assert_eq!(count_limit(2, 9.0, 9.0, 4.0), 2, "never above the group cap G'");
        assert_eq!(count_limit(5, 0.2, 9.0, 1.5), 1, "density below 1 counts as 1");
    }

    // world-items-complete.md T4
    #[test]
    fn t4_attempt_timer() {
        // lerp(0.5, 1.5, u) / (f x M x D' x K).
        assert!((attempt_interval(0.0, 0.5, 2.0, 1.0, 1.0) - 0.5).abs() < 1e-6);
        assert!((attempt_interval(1.0, 0.5, 2.0, 1.0, 1.0) - 1.5).abs() < 1e-6);
        assert_eq!(attempt_interval(0.3, 0.0, 1.0, 1.0, 1.0), 0.0);
        assert_eq!(RETRY_SECONDS, 1.0);
    }

    // world-items-complete.md T5
    #[test]
    fn t5_chain_is_tried_from_a_random_start_with_wrap() {
        assert_eq!(chain_order(4, 1 << 31), [2, 3, 0, 1]);
        assert_eq!(chain_order(1, 12345), [0]);
        assert!(chain_order(0, 7).is_empty());
    }

    // world-items-complete.md T6
    #[test]
    fn t6_group_counts() {
        assert_eq!(group_count(2, 3, 1 << 31), 3, "2 + floor(0.5 x 2)");
        assert_eq!(group_count(2, 3, (1 << 31) - 1), 2);
        assert_eq!(group_count(6, 6, 99), 6);
    }

    // world-items-complete.md T7
    #[test]
    fn t7_pattern_and_ranged_radius() {
        assert!(pattern_matches("a*c", "abbbc") && pattern_matches("a?c", "abc") && !pattern_matches("a?c", "ac"));
        assert!(pattern_matches("*", "") && !pattern_matches("a", "A"));
        assert_eq!(RANGED_RADIUS, 250.0);
    }

    // world-items-complete.md T8
    #[test]
    fn t8_crossing_shortfall_ignores_the_start_lane() {
        let walk = [Step { length: 50.0, crossing: true }];
        assert_eq!(crossing_shortfall(100.0, &walk, 300.0), Some(200.0));
        assert_eq!(crossing_shortfall(100.0, &[], 300.0), None);
        let far = [Step { length: 50.0, crossing: false }, Step { length: 50.0, crossing: true }];
        assert_eq!(crossing_shortfall(400.0, &far, 300.0), None, "past c before the crossing lane");
    }

    // world-items-complete.md T9
    #[test]
    fn t9_spawn_and_keep_distances() {
        assert_eq!((SPAWN_AHEAD, SPAWN_BEHIND, SPAWN_UNSEEN), (600.0, 200.0, 80.0));
        assert_eq!(KEEP_ZONES, (800.0, 250.0, 150.0));
        assert_eq!(AI_LIMIT, 50);
        assert!(KEEP_ZONES.0 > SPAWN_AHEAD && KEEP_ZONES.1 > SPAWN_BEHIND && KEEP_ZONES.2 > SPAWN_UNSEEN, "despawn lies outside the spawn ring");
    }

    // world-items-complete.md T10
    #[test]
    fn t10_consist_layout() {
        // Pitch = |hook_f z| + s_hook z; first car = locomotive center + 9.945 + |hook_f z|.
        assert!((car_pitch(-8.0, 9.33) - 17.33).abs() < 1e-12);
        assert!((first_car_offset(2.0) - 11.945).abs() < 1e-12);
    }

    // world-items-complete.md T11
    #[test]
    fn t11_stop_durations() {
        assert_eq!(STOP_SECONDS.map(|(_, s)| s), [4.0, 10.0, 60.0, 1_000_000.0]);
        assert_eq!(STOP_SECONDS.map(|(n, _)| n), ["train_stop_v", "train_stop_s", "train_stop_l", "train_stop_f"]);
    }
}

// Spec stubs, no code (open rules keep their RUN ids, no numbers invented):
// world-items-complete.md V7: the dynamic LOD distance compare is not located, RUN WI-3.
// world-items-complete.md V14: whether g_lod_factor_pedestrian scales the four mover `lod_distances`, RUN WI-6.
// world-items-complete.md V15: the parked LOD distance and g_lod_factor_parked consumer, RUN WI-7.
// world-items-complete.md C4: re-roll of a parked slot after a time change while loaded, RUN WI-7.
// world-items-complete.md C11: when a road event is rolled, RUN WI-9.
// world-items-complete.md T12: effect of a depot consist's `context` flag on motion, RUN WI-8.
