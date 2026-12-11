//! Sidewalks, kerbs and sholders along roads, and the corner pieces (with the
//! ground beyond them) around prefab nodes.
//!
//! Where the data comes from:
//! - **Road edges.** A road item names up to four edge tokens
//!   (`right_edge_right`, `right_edge_left`, `left_edge_right`,
//!   `left_edge_left`). Each resolves through `def/world/road_edge*.sii` to a
//!   template model (`model`), a `look` and a variant for 5 m and 15 m copies
//!   (`variant_5`, `variant_15`). The template's geometry starts at x = 0 and
//!   runs outward (+X), so it is bent along the road from the outer edge of the
//!   road template, the same way the road template itself is bent.
//! - **Prefab corners.** A prefab's `.data` payload holds one corner per
//!   prefab node (`corners[i]`: model, variant, look tokens). The model token
//!   resolves through `def/world/prefab_corner*.sii` to a `.pmd` and a `.ppd`
//!   with two nodes. The corner starts at the right-hand road edge of prefab
//!   node `i` facing into the prefab and runs to the left-hand edge of the arm
//!   its second node faces along (a straight strip for a fork, a kerb arc for
//!   a crossing).
//! - **Prefab node terrain.** `node_terrain[i].terrain_size` and `quads[i]`
//!   of the same payload give a terrain grid that starts at the corner's
//!   outer edge and goes outward, rows following the corner. Its moved
//!   vertices (`quads[i].offsets`) pull the outer row of a kerb corner into the
//!   arc's centre, so it fills the corner, or far out to meet the ground of
//!   the roads around.
//! - **Node numbering.** `i` in these lists is the node's number in the prefab
//!   descriptor, not its place in the item's node list (the two differ when the
//!   item's `origin_index` is not 0), and moved vertices are relative to the
//!   item's first node. Measured 2026-12-05 on 21 Barstow prefabs: read this
//!   way 1,168 of 1,642 moved vertices lie within 5 m of the strip we compute
//!   and 1,586 within the strip's size plus 15 m; read per map node, whole
//!   strips sat on the far side of the road. Grid rows agree: a node's
//!   `size_y` is its descriptor outline's point count minus one.
//!
//! Sources (public): the SCS modding wiki "Map format" pages for the item
//! and payload fields (as parsed by Roadwright's `rw_scsmap`), and the game's
//! own text definitions (`road_edge.sii`, `prefab_corner.sii`) read at run
//! time. The placement rules (edge at the template's outer x, corner slid along
//! its arm until its far node meets the neighbouring arm's edge) are our own,
//! checked against in-game screenshots of Barstow.
//!
//! An edge definition with no `look` takes the model look named like the road side's template look
//! (checked 2026-12-06 against the game on a `sh` shoulder beside `asp_gr_drk`: the shoulder is
//! dark asphalt, not the model's first look).
//!
//! Edge overrides (roads-complete R5.6) replace the outer edge on their copies; variant overrides are in build.rs.
//! Approximated:
//! a road side's `sidewalk` material token is not applied to the edge model;
//! prefab node terrain has no terrain profile (unmoved vertices are flat) and
//! is only built where the node has a corner model. A corner with a variant
//! but no model token takes its model from the prefab definition (`listed_corner`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;

use glam::{DQuat, DVec3, Vec3};
use wts_formats::defs::{WorldDefs, definitions};
use wts_formats::map::common::QuadInfo;
use wts_formats::map::files::DataPayload;
use wts_formats::map::kdop::node_position;
use wts_formats::map::{ItemData, Node, Token};
use wts_formats::model::Model;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use crate::build::{Body, COPY_LENGTH, Built, Instance, ModelWant, Region, Section, Side, basis, dpos, dquat, ground_uv, terrain_mat, terrain_profile};
use crate::map::Loaded;

/// A moved terrain vertex further than this from where the strip would put it is
/// taken as a broken record and left where it was. Metres.
pub(crate) const MOVED_LIMIT: f64 = 400.0;

/// What this module adds to a scene.
#[derive(Default)]
pub(crate) struct Ground {
    pub wants: Vec<ModelWant>,
    pub builds: Vec<Built>,
    /// Where detail plants may grow on a prefab node ground: the number of its mesh in `builds` and its strip (detail.rs).
    pub strips: Vec<(usize, crate::detail::Strip)>,
    pub missing: HashSet<String>,
    /// Edge copies bent along roads, corner models placed, corner terrain strips.
    pub edges: usize,
    pub corners: usize,
    pub corner_strips: usize,
    /// Node grounds built from the descriptor outline (nodes without a corner model).
    pub outline_strips: usize,
}

fn token(s: &str) -> u64 {
    Token::from_str(s).map(|t| t.0).unwrap_or(0)
}

/// The x range the shown parts of a template cover, plus `offset`.
fn x_range(vfs: &Vfs, m: &Model, look: u64, variant: u64, offset: f32) -> Option<(f32, f32)> {
    let (li, v) = (m.look_index(look), m.variant_index(variant));
    let mats = m.desc.materials.get(li);
    // The edge model starts where the template's own surface ends: decal strips (`decal.over`, 0.5 to 0.6 m
    // past it) are left out, as for the terrain start (`build::template_solid_reach`). With the edge laid past
    // the strips, the strips hung over nothing and the sky showed through them (slice row 4, b12). A template
    // of decals only keeps its full range.
    let solid = |skip: bool| {
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for p in m.pieces.iter().filter(|p| m.shows(v, p.part)) {
            if skip && mats.and_then(|ms| ms.get(p.material)).is_some_and(|mt| crate::build::is_decal(vfs, mt)) {
                continue;
            }
            for q in &p.positions {
                lo = lo.min(q[0] + offset);
                hi = hi.max(q[0] + offset);
            }
        }
        (lo <= hi).then_some((lo, hi))
    };
    solid(true).or_else(|| solid(false))
}

/// The `road_edge` and `prefab_corner` definitions, read once per run.
pub(crate) struct GroundDefs {
    pub(crate) edges: BTreeMap<String, wts_formats::sii::Unit>,
    pub(crate) corners: BTreeMap<String, wts_formats::sii::Unit>,
}

impl GroundDefs {
    pub(crate) fn load(vfs: &Vfs) -> Self {
        GroundDefs { edges: definitions(vfs, "def/world", "road_edge"), corners: definitions(vfs, "def/world", "prefab_corner") }
    }
}

/// Everything sidewalk-like around `area`: road edges and prefab corners.
pub(crate) fn collect(vfs: &Vfs, jobs: &Jobs, defs: &WorldDefs, ground: &GroundDefs, map: &Loaded, area: Region) -> Ground {
    wts_trace::zone!("world sidewalks");
    let mut out = Ground::default();
    road_edges(vfs, jobs, defs, &ground.edges, map, area, &mut out);
    prefab_corners(vfs, jobs, defs, &ground.corners, map, area, &mut out);
    out
}

fn load_models(vfs: &Vfs, jobs: &Jobs, paths: HashSet<String>) -> HashMap<String, Option<Model>> {
    let paths: Vec<String> = paths.into_iter().collect();
    paths.iter().cloned().zip(jobs.map(&paths, 1, &|p| Model::load(vfs, p).ok())).collect()
}

#[allow(clippy::too_many_arguments)]
fn road_edges(vfs: &Vfs, jobs: &Jobs, defs: &WorldDefs, edge_defs: &BTreeMap<String, wts_formats::sii::Unit>, map: &Loaded, area: Region, out: &mut Ground) {
    wts_trace::zone!("world road edges");
    let mut roads = Vec::new();
    let roads_by_uid: HashMap<u64, [Token; 4]> = map.items.iter().filter_map(|i| if let ItemData::Road(r) = &i.data { Some((i.header.uid, [r.right_edge_right, r.right_edge_left, r.left_edge_right, r.left_edge_left])) } else { None }).collect();
    for item in &map.items {
        let ItemData::Road(r) = &item.data else { continue };
        let (Some(a), Some(b)) = (map.node(r.node0_uid), map.node(r.node1_uid)) else { continue };
        if !area.holds_curve(node_position(a), node_position(b)) {
            continue;
        }
        let tokens = [r.right_edge_right, r.right_edge_left, r.left_edge_right, r.left_edge_left];
        // Edge overrides (roads-complete R5.6): (position, count, edge, look) per list, right then left.
        let over: [Vec<(i16, u16, Token, Token)>; 2] = match map.data.get(&item.header.uid) {
            Some(DataPayload::Road(d)) => [&d.right_edge_overrides, &d.left_edge_overrides].map(|v| v.iter().map(|o| (o.position, o.count, o.edge, o.look.0.unwrap_or(Token(0)))).collect()),
            _ => Default::default(),
        };
        if tokens.iter().all(|t| t.0 == 0) && over.iter().all(Vec::is_empty) {
            continue;
        }
        let Some(look) = defs.road_looks.get(&r.road_look.to_string()) else { continue };
        // Ground of each side, for the edges' ground stand-in pieces (see `build::StandIn`).
        let ground = match map.data.get(&item.header.uid) {
            Some(DataPayload::Road(d)) => [crate::build::inner_ground(defs, &d.right.terrain), crate::build::inner_ground(defs, &d.left.terrain)],
            _ => [None, None],
        };
        // R4.8a: per slot w0 = this item's edge def width, w1 = the same slot of the next road item (node 1 forward link).
        let widths = edge_widths(edge_defs, &roads_by_uid, b.forward_item_uid, item.header.uid, tokens);
        roads.push((r, a, b, look, tokens, ground, item.header.uid, over, widths, item.header.flags));
    }
    let mut paths = HashSet::new();
    for (_, _, _, look, tokens, _, _, over, _, _) in &roads {
        paths.extend(look.get("template_right").into_iter().chain(look.get("template_left")).map(str::to_string));
        for t in tokens.iter().copied().chain(over.iter().flatten().map(|o| o.2)) {
            if let Some(m) = edge_defs.get(&t.to_string()).and_then(|u| u.get("model")) {
                paths.insert(m.to_string());
            }
        }
    }
    let models = load_models(vfs, jobs, paths);
    let get = |p: Option<&str>| p.and_then(|p| models.get(p)).and_then(Option::as_ref);
    let built: Vec<(Built, usize, Vec<String>)> = jobs.map(&roads, 4, &|(r, a, b, look, tokens, ground, uid, over, widths, iflags)| {
        let is = |m: &str| crate::build::is_stand_in(vfs, m);
        let mut built = Built::new(crate::build::MeshClass::Sidewalk, dpos(a));
        built.item = *uid; // 15.1: a road edge is the road item's ground
        let mut missing = Vec::new();
        let mut count = 0;
        let length = f64::from(r.length).max(dpos(a).distance(dpos(b)));
        let offset = look.get("road_offset").and_then(|o| o.trim().parse::<f32>().ok()).unwrap_or(0.0);
        // (edge token, side the edge grows to, distance of its inner line from the centre line).
        // The last field names the edge-override list that replaces this part (R5.6): the right list the right
        // template's outer edge; the left list the left template's outer edge, or with no left template the right
        // template's inner edge.
        let mut places: Vec<(Token, Side, f32, Option<usize>, (f64, f64))> = Vec::new();
        let has_left = get(look.get("template_left")).and_then(|t| x_range(vfs, t, r.left_template_look.0, r.left_template_variant.0, offset));
        if let Some((lo, hi)) = get(look.get("template_right")).and_then(|t| x_range(vfs, t, r.right_template_look.0, r.right_template_variant.0, offset)) {
            places.push((tokens[0], Side::Right, hi, Some(0), widths[0]));
            places.push((tokens[1], Side::Left, -lo, if has_left.is_none() { Some(1) } else { None }, widths[1]));
        }
        // The left template is laid turned half round: its +x is the world's -x.
        if let Some((lo, hi)) = has_left {
            places.push((tokens[2], Side::Left, hi, Some(1), widths[2]));
            places.push((tokens[3], Side::Right, -lo, None, widths[3]));
        }
        // Edges copy with the template (R4.4: one placer, N copies of the template's unit).
        let unit = COPY_LENGTH * look.get("template_repeat").and_then(|s| s.trim().parse::<f32>().ok()).filter(|r| *r >= 1.0).unwrap_or(1.0);
        let copies = crate::build::copy_count(length, unit) as u32;
        let mut passes: Vec<(Token, Side, f32, crate::build::Pass, Option<Token>, (f64, f64))> = Vec::new();
        for (t, side, at, list, w) in places {
            let entries: Vec<(i16, u16)> = list.map_or_else(Vec::new, |l| over[l].iter().map(|o| (o.0, o.1)).collect());
            for (pass, which) in crate::build::edge_passes(&entries, copies) {
                match (which, list) {
                    (None, _) => passes.push((t, side, at, pass, None, w)),
                    (Some(i), Some(l)) => passes.push((over[l][i].2, side, at, pass, Some(over[l][i].3), (0.0, 0.0))), // ROAD-R48b: override copies get no morph yet
                    _ => {}
                }
            }
        }
        for (t, side, at, pass, entry_look, w) in passes {
            if t.0 == 0 {
                continue;
            }
            let Some(u) = edge_defs.get(&t.to_string()) else {
                missing.push(format!("road edge {t}"));
                continue;
            };
            // R4.8c item 1: anchor flag A; with A on the table needs E (ROAD-R48d, open), so the part builds unmorphed.
            let w = if u.get("trans_type").and_then(|v| v.trim().parse::<i64>().ok()) == Some(1) { (0.0, 0.0) } else { w };
            let Some(m) = get(u.get("model")) else {
                missing.push(format!("road edge model {}", u.get("model").unwrap_or("?")));
                continue;
            };
            // roads-complete R4.8d item 1: road flag bit 24 (per-5 m mode) picks `variant_5`, every other road `variant_15`.
            let variant = u.get(crate::road_rules::edge_variant_key(*iflags));
            // R4.8d items 2, 3 (open, RUN ROAD-R48e): the per-piece flag p and the slot value E have no known writer; no slide rule is built.
            // An edge with no look of its own takes the look named like the road side's surface:
            // edge models such as the shoulder carry one look per road template look (`asphalt`,
            // `asp_gr_drk`, ...), and the game shows the shoulder in the road's own asphalt.
            let i = usize::from(side == Side::Left);
            let surface = if i == 1 && r.left_template_look.0 != 0 { r.left_template_look.0 } else { r.right_template_look.0 };
            // An override entry's own look applies when the def names none (R5.6).
            let own = u.get("look").map(token).or(entry_look.filter(|l| l.0 != 0).map(|l| l.0));
            let look = own.unwrap_or_else(|| if m.desc.looks.contains(&surface) { surface } else { 0 });
            let stand_in = crate::build::StandIn { is: &is, ground: ground[i].as_deref().or(ground[1 - i].as_deref()), only: false };
            bend_edge(a, b, length, m, look, variant.map_or(0, token), side, at, stand_in, unit, pass.as_sel(), w, &mut built);
            count += 1;
        }
        (built, count, missing)
    });
    for (b, n, missing) in built {
        out.edges += n;
        out.missing.extend(missing);
        if !b.batches.is_empty() {
            out.builds.push(b);
        }
    }
}

/// R4.8a items 1-3 (roads-complete.md): the four edge slots' (w0, w1), in the order of the item's edge tokens
/// (right_edge_right, right_edge_left, left_edge_right, left_edge_left). w0 = the `width` of this item's own
/// `road_edge` def in the slot, w1 = the `width` of the def in the same slot of the road item linked forward at this
/// item's end node. No such item or no def there: w1 = 0 and no morph. ROAD-R48b (open): the item runtime "skip"
/// flag (bit 25) has no source yet and is taken as clear; the second gate flag of item 5 is not applied.
fn edge_widths(edge_defs: &BTreeMap<String, wts_formats::sii::Unit>, roads: &HashMap<u64, [Token; 4]>, forward: u64, uid: u64, tokens: [Token; 4]) -> [(f64, f64); 4] {
    let width = |t: Token| {
        if t.0 == 0 {
            return 0.0;
        }
        edge_defs.get(&t.to_string()).and_then(|u| u.get("width")).and_then(|w| w.trim().parse::<f64>().ok()).unwrap_or(0.0)
    };
    let next = Some(forward).filter(|n| *n != uid).and_then(|n| roads.get(&n));
    let next_tokens = next.copied();
    std::array::from_fn(|i| (width(tokens[i]), next_tokens.map_or(0.0, |n| width(n[i]))))
}

/// roads-complete.md R4.8b item 4: x after the morph for a vertex whose model piece has gate flag `p`, in a part with anchor flag `a`
/// (R4.8c item 1: `road_edge.trans_type == 1`), `w` = w(t) and `e` the per-slot width value E. Rows: A off, p 0: x * w; A off, p set: x;
/// A on, p 0: 0 when x <= 0.0001, else w * E - (E - x); A on, p set: x + (w - 1) * E. Height is not morphed.
/// ROAD-R48d (open): the source of E and the per-piece flag p of the model; the caller passes p = false and no anchor part is built
/// until E is read. Override copies never morph (item 1: w0 = the override def width, w1 = 0) and slots 6 and 7 never take def
/// widths (R4.8c item 3: they build with w = 1).
pub(crate) fn morph_x(x: f64, w: f64, a: bool, p: bool, e: f64) -> f64 {
    match (a, p) {
        (false, false) => x * w,
        (false, true) => x,
        (true, false) => if x <= 0.0001 { 0.0 } else { w * e - (e - x) },
        (true, true) => x + (w - 1.0) * e,
    }
}

/// [`crate::build::bend_template_sel`] for a road edge, with the R4.8a width morph: x is scaled by
/// w(t) = (w1/w0 - 1) x (3t^2 - 2t^3) + 1 on the item-wide t of each vertex (R4.3 lateral, R4.8 morph).
/// `width` = (w0, w1); (0, 0) or equal widths give w = 1 and the same vertices as the plain bend.
#[allow(clippy::too_many_arguments)]
fn bend_edge(a: &Node, b: &Node, length: f64, template: &Model, look: u64, variant: u64, side: Side, offset: f32, stand_in: crate::build::StandIn<'_>, unit: f32, sel: crate::build::CopySel<'_>, width: (f64, f64), out: &mut Built) {
    use crate::legacy_road::build_order::{Slot, copy_t, lateral, mirror_dir, width_morph};
    if !(width.0 > 0.0 && width.1 > 0.0 && width.0 != width.1) {
        return crate::build::bend_template_sel(a, b, length, template, look, variant, &[], side, offset, stand_in, unit, sel, out);
    }
    let look = template.look_index(look);
    let variant = template.variant_index(variant);
    let Some(mats) = template.desc.materials.get(look) else { return };
    let shown: Vec<&wts_formats::model::Piece> = template.pieces.iter().filter(|p| template.shows(variant, p.part)).collect();
    if shown.iter().all(|p| p.positions.is_empty()) {
        return;
    }
    let copies = crate::build::copy_count(length, unit);
    let slot = if side == Side::Left { Slot::LeftTemplate } else { Slot::RightTemplate };
    for piece in shown {
        let Some(mat) = mats.get(piece.material) else { continue };
        let ground = stand_in.ground.filter(|_| (stand_in.is)(mat));
        if stand_in.only && ground.is_none() {
            continue;
        }
        let batch = out.batches.entry(ground.map_or_else(|| mat.clone(), str::to_string)).or_default();
        for k in (0..copies).filter(|k| sel.has(*k as u32)) {
            let base = batch.pos.len() as u32;
            for (i, v) in piece.positions.iter().enumerate() {
                let n = piece.normals[i];
                let t = copy_t(k as u32, copies as u32, f64::from(v[2]), f64::from(unit), slot.mirror() < 0.0);
                let x = lateral(morph_x(f64::from(v[0]), width_morph(width.0, width.1, t), false, false, 0.0), slot, 1.0, f64::from(offset), 0.0);
                let [nx, _, nz] = mirror_dir([f64::from(n[0]), 0.0, f64::from(n[2])], slot);
                let (p, right, up, fwd) = crate::build::frame(a, b, t);
                let world = p + right * x + up * f64::from(v[1]);
                let nn = right * nx + up * f64::from(n[1]) - fwd * nz;
                batch.pos.push((world - out.anchor).as_vec3().to_array());
                batch.nrm.push(nn.as_vec3().to_array());
                batch.uv.push(if ground.is_some() { ground_uv(out.anchor, world) } else { piece.uvs[i] });
            }
            batch.idx.extend(piece.indices.iter().map(|i| base + i));
        }
    }
}

/// A prefab node in the prefab's own frame: position, inward direction, and
/// how far the road surface reaches to its right (positive) and left (negative).
struct Arm {
    pos: DVec3,
    dir: DVec3,
    right: f64,
    left: f64,
}

fn right_of(d: DVec3) -> DVec3 {
    DVec3::new(-d.z, 0.0, d.x).try_normalize().unwrap_or(DVec3::X)
}

fn arms(desc: &wts_formats::ppd::Descriptor, model: Option<&Model>, variant: u64, parts: &[u64]) -> Vec<Arm> {
    desc.nodes
        .iter()
        .map(|n| {
            let pos = Vec3::from(n.position).as_dvec3();
            let dir = DVec3::new(f64::from(n.direction[0]), 0.0, f64::from(n.direction[2])).try_normalize().unwrap_or(DVec3::NEG_Z);
            let r = right_of(dir);
            let (mut lo, mut hi) = (f64::MAX, f64::MIN);
            if let Some(m) = model {
                let v = m.variant_index(variant);
                let extra: HashSet<usize> = parts.iter().filter_map(|t| m.part_names.iter().position(|p| p == t)).collect();
                for p in m.pieces.iter().filter(|p| m.shows(v, p.part) || extra.contains(&p.part)).flat_map(|p| &p.positions) {
                    let d = Vec3::from(*p).as_dvec3() - pos;
                    if d.dot(dir).abs() < 1.5 {
                        let x = d.dot(r);
                        lo = lo.min(x);
                        hi = hi.max(x);
                    }
                }
            }
            if lo > hi {
                (lo, hi) = (-6.0, 6.0);
            }
            Arm { pos, dir, right: hi, left: lo }
        })
        .collect()
}

/// `n + 1` points and travel directions along the circular arc from `p0`
/// (heading `f0`) to `p1` (heading `f1`); a straight line when the headings
/// agree. The arc is a cubic Bezier with the standard circle handle length
/// (4/3) tan(theta/4) R.
fn arc_points(p0: DVec3, f0: DVec3, p1: DVec3, f1: DVec3, n: usize) -> Vec<(DVec3, DVec3)> {
    let flat = |v: DVec3| DVec3::new(v.x, 0.0, v.z).try_normalize().unwrap_or(DVec3::NEG_Z);
    let (h0, h1) = (flat(f0), flat(f1));
    let theta = h0.dot(h1).clamp(-1.0, 1.0).acos();
    let chord = p0.distance(p1);
    let h = if theta < 0.05 { chord / 3.0 } else { (4.0 / 3.0) * (theta / 4.0).tan() * chord / (2.0 * (theta / 2.0).sin()) };
    let (c1, c2) = (p0 + h0 * h, p1 - h1 * h);
    let n = n.max(1);
    (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            let u = 1.0 - t;
            let p = p0 * (u * u * u) + c1 * (3.0 * u * u * t) + c2 * (3.0 * u * t * t) + p1 * (t * t * t);
            let d = (c1 - p0) * (3.0 * u * u) + (c2 - c1) * (6.0 * u * t) + (p1 - c2) * (3.0 * t * t);
            (p, d.try_normalize().unwrap_or(h0))
        })
        .collect()
}

/// Smoothed vertex normals of a node's ground grid (spec terrain-edges 2 and its section 3 answer): central
/// differences over the node's own grid, one-sided at the edges, the previous vertex's normal (or up) where a
/// difference is degenerate, then the stored `normals` of the item over the listed vertices. Stock gives the
/// first column a per-row border normal when the node has a corner model; its source is not known, so the first
/// column stays one-sided here.
fn grid_normals(pts: &[DVec3], along: usize, across: usize, quads: &QuadInfo, stored: bool) -> Vec<DVec3> {
    let w1 = across + 1;
    let mut nrm: Vec<DVec3> = Vec::with_capacity(pts.len());
    for r in 0..=along {
        for c in 0..=across {
            let (r0, r1) = (r.saturating_sub(1), (r + 1).min(along));
            let (c0, c1) = (c.saturating_sub(1), (c + 1).min(across));
            let dr = pts[r1 * w1 + c] - pts[r0 * w1 + c];
            let dc = pts[r * w1 + c1] - pts[r * w1 + c0];
            let n = dr.cross(dc);
            let mut v = if n.length() <= 0.02 || dr.length_squared() <= 0.0004 || dc.length_squared() <= 0.0004 {
                if c > 0 { nrm[nrm.len() - 1] } else { DVec3::Y }
            } else {
                n.normalize()
            };
            if v.y < 0.0 {
                v = -v;
            }
            nrm.push(v);
        }
    }
    if stored {
        for o in &quads.normals {
            let (r, c) = (usize::from(o.x), usize::from(o.y));
            if r <= along && c <= across {
                nrm[r * w1 + c] = DVec3::new(f64::from(o.value.x), f64::from(o.value.y), f64::from(o.value.z));
            }
        }
    }
    nrm
}

/// The ground right of a corner: a grid whose rows follow `arc` and whose
/// columns run `width .. width + size` to the right of it, flat. Vertices the
/// author moved (`quads.offsets`, world axes relative to the item's first node,
/// `node`) replace the computed ones; in stock data they pull the outer row of
/// a kerb corner into its centre, so the strip becomes a fan that fills the
/// whole corner. Material per cell as for road terrain.
fn corner_ground(arc: &[(DVec3, DVec3)], width: f64, size: f64, sec: Section, quads: &QuadInfo, node: DVec3, mats: &[String], out: &mut Built) {
    let (Some(first), true) = (mats.first(), arc.len() >= 2) else { return };
    let (qx, qy) = (usize::from(quads.size_x), usize::from(quads.size_y));
    let along = arc.len() - 1;
    // Columns step out by the node's terrain profile, as on road strips and outline ground, so
    // this grid's end rows meet the neighbouring strip's vertices. Until 2026-12-06 the columns
    // were spaced evenly, which left sliver holes along those rows (Barstow `2o01a`).
    let cross: Vec<(f64, f64)> = match sec.profile.map(|p| p.vertices(size as f32)) {
        Some(v) if qx == 0 || v.len() == qx + 1 => v.into_iter().map(|(d, _)| (f64::from(d), f64::from(crate::terrain::height(sec.profile, sec.coef, d, size as f32)))).collect(),
        _ => {
            let n = if qx > 0 { qx } else { ((size / 4.0).ceil() as usize).clamp(1, 64) };
            (0..=n).map(|c| (size * c as f64 / n as f64, 0.0)).collect()
        }
    };
    let across = cross.len() - 1;
    let mut pts = Vec::with_capacity((along + 1) * (across + 1));
    for (r, (p, d)) in arc.iter().enumerate() {
        let right = right_of(*d);
        for c in 0..=across {
            let mut w = *p + right * (width + cross[c].0) + DVec3::Y * cross[c].1;
            if along == qy
                && let Some(o) = crate::terrain::quad_offset(quads, r as u16, c as u16)
            {
                let moved = node + DVec3::new(f64::from(o[0]), f64::from(o[1]), f64::from(o[2]));
                // A fan's far point can lie well over 50 m out; only a broken record lands further.
                if moved.distance(w) < MOVED_LIMIT {
                    w = moved;
                }
            }
            if c > 0 {
                w.y -= crate::build::GROUND_DROP;
            }
            pts.push(w);
        }
    }
    // One value per vertex on some grids, one per cell on others (Barstow `2o01a`: 6x6 with 36
    // values). Until 2026-12-06 only the first kind was read here, so every per-cell grid
    // drew its first material: yellow dirt where the map paints sand with scrub.
    let nrm = grid_normals(&pts, along, across, quads, along == qy);
    paint_cells(&pts, &nrm, along, across, quads, along == qy, mats, first, out);
}

/// Lays the cells of a prefab ground grid into `out`, each with its stored quad word's material key and corner
/// colours (`terrain::drawn_cell_paint`; prefab ground always reads the corner flags per corner, spec format-unknowns
/// answers 2026-12-07 (a)). Without a stored grid every cell is `first`, untinted.
#[allow(clippy::too_many_arguments)]
fn paint_cells(pts: &[DVec3], nrm: &[DVec3], along: usize, across: usize, quads: &QuadInfo, stored: bool, mats: &[String], first: &str, out: &mut Built) {
    let (qx, qy) = (usize::from(quads.size_x), usize::from(quads.size_y));
    let plain = [[128, 128, 128, 0]; 4];
    for r in 0..along {
        for c in 0..across {
            let paint = if stored { crate::terrain::drawn_cell_paint(&quads.quads, qx, qy, along, across, r, c, true, mats, &quads.colors) } else { None };
            let (key, col) = paint.unwrap_or_else(|| (first.to_string(), plain));
            let batch = out.batches.entry(key).or_default();
            batch.col.resize(batch.pos.len(), [128; 4]);
            let base = batch.pos.len() as u32;
            let quad = [(0, 0), (0, 1), (1, 0), (1, 1)].map(|(dr, dc)| pts[(r + dr) * (across + 1) + c + dc]);
            let qn = [(0, 0), (0, 1), (1, 0), (1, 1)].map(|(dr, dc)| nrm[(r + dr) * (across + 1) + c + dc]);
            for ((w, n), k) in quad.into_iter().zip(qn).zip(col) {
                batch.pos.push((w - out.anchor).as_vec3().to_array());
                batch.nrm.push(n.as_vec3().to_array());
                batch.uv.push(ground_uv(out.anchor, w));
                batch.col.push(crate::terrain::with_grey(k, w.x, w.z));
            }
            batch.idx.extend(crate::terrain::quad_indices(quad).map(|i| base + i));
        }
    }
}

/// The level direction a prefab node's ground runs in at outline point `j`: the
/// outline's tangent crossed with the point's stored normal, which is the
/// surface's up vector (SCS Blender Tools writes it as the terrain point's
/// normal in the PIP "TerrainPoints" section). Measured on stock descriptors:
/// that side always faces away from the prefab's own road.
pub(crate) fn outline_away(points: &[DVec3], j: usize, up: DVec3) -> DVec3 {
    let tangent = points[(j + 1).min(points.len() - 1)] - points[j.saturating_sub(1)];
    let away = tangent.cross(up);
    DVec3::new(away.x, 0.0, away.z).try_normalize().unwrap_or(DVec3::X)
}

/// The ground of a prefab node that has no corner model: a grid whose rows are
/// the points of the node's outline in the prefab descriptor
/// (`ppd::TerrainPoint`, already in world space here as position and level
/// outward normal) and whose columns step outward along each point's normal by
/// the terrain profile's column widths, `size` metres in all, at the profile's
/// heights. Vertices the author moved (`quads.offsets`, world axes relative to
/// the item's first node `node`) replace the computed ones.
///
/// Sources: the outline is the descriptor's terrain point list (see
/// `ppd::TerrainPoint` for the public layout sources); size, profile and grid
/// are the prefab item's node terrain fields of the SCS modding wiki's map
/// format pages. That the grid's rows are the outline points was measured on
/// the stock maps: every stored grid has `size_y` = points - 1 and `size_x` =
/// the profile's column count for the size (Roma: 10 points and 130 m give
/// 12x9, 11 points and 3 m give 3x10).
pub(crate) fn outline_ground(outline: &[(DVec3, DVec3)], size: f64, sec: Section, quads: &QuadInfo, node: DVec3, mats: &[String], out: &mut Built) {
    let (Some(first), true) = (mats.first(), outline.len() >= 2 && size > 0.1) else { return };
    let (qx, qy) = (usize::from(quads.size_x), usize::from(quads.size_y));
    let cross: Vec<(f32, f32)> = match sec.profile {
        Some(p) => p.vertices(size as f32).into_iter().map(|(d, _)| (d, crate::terrain::height(Some(p), sec.coef, d, size as f32))).collect(),
        None => {
            let n = if qx > 0 { qx } else { ((size / 4.0).ceil() as usize).clamp(1, 64) };
            (0..=n).map(|c| (size as f32 * c as f32 / n as f32, 0.0)).collect()
        }
    };
    let (along, across) = (outline.len() - 1, cross.len() - 1);
    let stored = qx == across && qy == along;
    let mut pts = Vec::with_capacity((along + 1) * (across + 1));
    for (r, (p, n)) in outline.iter().enumerate() {
        for (c, &(d, h)) in cross.iter().enumerate() {
            let mut w = *p + *n * f64::from(d) + DVec3::Y * f64::from(h);
            if stored && let Some(o) = crate::terrain::quad_offset(quads, r as u16, c as u16) {
                let moved = node + DVec3::new(f64::from(o[0]), f64::from(o[1]), f64::from(o[2]));
                // A fan's far point can lie well over 50 m out; only a broken record lands further.
                if moved.distance(w) < MOVED_LIMIT {
                    w = moved;
                }
            }
            if c > 0 {
                w.y -= crate::build::GROUND_DROP;
            }
            pts.push(w);
        }
    }
    let nrm = grid_normals(&pts, along, across, quads, stored);
    // One value per vertex on painted grids, one per cell otherwise.
    paint_cells(&pts, &nrm, along, across, quads, stored, mats, first, out);
}

/// Width of a corner model at its first node: how far its shown pieces reach
/// to the right within half a metre of the node.
fn corner_width(m: &Model, variant: u64, at: DVec3) -> f64 {
    let v = m.variant_index(variant);
    let w = m
        .pieces
        .iter()
        .filter(|p| m.shows(v, p.part))
        .flat_map(|p| &p.positions)
        .filter(|p| (f64::from(p[2]) - at.z).abs() < 0.5)
        .map(|p| f64::from(p[0]) - at.x)
        .fold(0.0, f64::max);
    if w > 0.1 { w } else { 2.3 }
}

/// Row-end slide of a corner node's ground (spec terrain-edges.md section 6): the largest model x over the
/// shown parts whose name starts with `_`, `vis` or `tran`; 0 when no part matches.
fn corner_extension(m: &Model, variant: u64) -> f64 {
    let v = m.variant_index(variant);
    m.pieces
        .iter()
        .filter(|p| m.shows(v, p.part))
        .filter(|p| {
            let name = Token(m.part_names.get(p.part).copied().unwrap_or(0)).to_string();
            name.starts_with('_') || name.starts_with("vis") || name.starts_with("tran")
        })
        .flat_map(|p| &p.positions)
        .map(|p| f64::from(p[0]))
        .fold(0.0, f64::max)
}

/// `corner0`, `corner1`, ...: a prefab definition's lists of the corner models
/// each of its nodes may take.
fn is_corner_list(key: &str) -> bool {
    key.strip_prefix("corner").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The corner model of a corner whose item names a variant (and a look) but no
/// model: the first entry of the prefab definition's `corner<node>` list whose
/// model has that variant and look. Our own rule, checked against the in-game
/// picture of the Barstow T-junction (prefab `2k00q`: its third corner has no
/// model token, variant `2m`, look `fire`, and the game shows the 2 m sidewalk
/// with the red kerb of the list's sidewalk entry there).
fn listed_corner<'a>(def: &wts_formats::sii::Unit, node: usize, variant: u64, look: u64, corner_defs: &'a BTreeMap<String, wts_formats::sii::Unit>, models: &HashMap<String, Option<Model>>) -> Option<&'a wts_formats::sii::Unit> {
    let key = format!("corner{node}");
    def.all(&key).filter_map(|name| corner_defs.get(name)).find(|u| {
        u.get("model_desc").and_then(|p| models.get(p)).and_then(Option::as_ref).is_some_and(|m| m.desc.variants.contains(&variant) && (look == 0 || m.desc.looks.contains(&look)))
    })
}

#[allow(clippy::too_many_arguments)]
fn prefab_corners(vfs: &Vfs, jobs: &Jobs, defs: &WorldDefs, corner_defs: &BTreeMap<String, wts_formats::sii::Unit>, map: &Loaded, area: Region, out: &mut Ground) {
    wts_trace::zone!("world prefab corners");
    struct Want<'a> {
        p: &'a wts_formats::map::items::Prefab,
        node: &'a Node,
        data: &'a wts_formats::map::items::PrefabData,
        def: &'a wts_formats::sii::Unit,
        pmd: String,
        ppd: String,
        flags: u32,
        uid: u64,
    }
    let mut want = Vec::new();
    for item in &map.items {
        let ItemData::Prefab(p) = &item.data else { continue };
        let Some(node) = p.head.node_uids.first().and_then(|u| map.node(*u)) else { continue };
        if !area.holds(node_position(node)) {
            continue;
        }
        let Some(DataPayload::Prefab(data)) = map.data.get(&item.header.uid) else { continue };
        if data.corners.iter().all(|c| c.model.0 == 0 && c.variant.0 == 0) && data.node_terrain.iter().all(|t| t.terrain_size.to_f64() <= 0.1) {
            continue;
        }
        let Some(u) = defs.prefabs.get(&p.head.model.to_string()) else { continue };
        let (Some(pmd), Some(ppd)) = (u.get("model_desc"), u.get("prefab_desc")) else { continue };
        want.push(Want { p, node, data, def: u, pmd: pmd.to_string(), ppd: ppd.to_string(), flags: item.header.flags, uid: item.header.uid });
    }
    // Descriptors and models: the prefabs' and their corners'.
    let mut ppds: HashSet<String> = want.iter().map(|w| w.ppd.clone()).collect();
    let mut pmds: HashSet<String> = want.iter().map(|w| w.pmd.clone()).collect();
    for w in &want {
        for c in w.data.corners.iter().filter(|c| c.model.0 != 0) {
            match corner_defs.get(&c.model.to_string()) {
                Some(u) => {
                    ppds.extend(u.get("prefab_desc").map(str::to_string));
                    pmds.extend(u.get("model_desc").map(str::to_string));
                }
                None => {
                    out.missing.insert(format!("prefab corner {}", c.model));
                }
            }
        }
        // A corner with a variant but no model takes one from the prefab's own lists
        // (see `listed_corner`), so every listed model has to be at hand.
        if w.data.corners.iter().any(|c| c.model.0 == 0 && c.variant.0 != 0) {
            for u in w.def.attributes.iter().filter(|(k, _)| is_corner_list(k)).filter_map(|(_, name)| corner_defs.get(name)) {
                ppds.extend(u.get("prefab_desc").map(str::to_string));
                pmds.extend(u.get("model_desc").map(str::to_string));
            }
        }
    }
    let ppds: Vec<String> = ppds.into_iter().collect();
    let descs: HashMap<String, Option<wts_formats::ppd::Descriptor>> =
        ppds.iter().cloned().zip(jobs.map(&ppds, 4, &|p| vfs.read(p).ok().and_then(|b| wts_formats::ppd::parse(&b).ok()))).collect();
    let models = load_models(vfs, jobs, pmds);
    // 15.1: what a prefab adds here is that prefab item's ground; tagged when the next prefab starts.
    let mut since = (out.builds.len(), out.wants.len(), 0u64);
    for w in &want {
        tag_since(out, &mut since, w.uid);
        let Some(Some(desc)) = descs.get(&w.ppd) else { continue };
        let Some(origin) = desc.nodes.get(usize::from(w.p.head.origin_index)) else { continue };
        // Same placement as the prefab itself (build.rs).
        let dir = Vec3::from(origin.direction);
        let ppd_yaw = f64::from((-dir.x).atan2(-dir.z));
        let rot = dquat(w.node.rotation) * DQuat::from_rotation_y(-ppd_yaw);
        let at = dpos(w.node) - rot * Vec3::from(origin.position).as_dvec3();
        let parts = wts_formats::optional_parts(&w.p.head.additional_parts.iter().map(|t| t.0).collect::<Vec<u64>>(), w.flags & wts_formats::PREFAB_REDUCE_PARTS != 0);
        let arms = arms(desc, models.get(&w.pmd).and_then(Option::as_ref), w.p.head.variant.0, &parts);
        // The item's per-node lists (corners, node terrain, quads, profiles) are in the
        // descriptor's node order, and moved vertices are relative to the item's first node
        // (see the module doc). Until 2026-12-05 list entry i was built at map node i, which
        // is another node whenever `origin_index` is not 0: the strip then sat on the wrong
        // side and its moved vertices were thrown away as too far off.
        let first_node = dpos(w.node);
        // Ground of a node without a corner model, from the descriptor's outline (see `outline_ground`).
        let variant = models.get(&w.pmd).and_then(Option::as_ref).map_or(0, |m| m.variant_index(w.p.head.variant.0));
        let outline = |i: usize, k: usize, out: &mut Ground| {
            let (Some(t), Some(quads), Some(n)) = (w.data.node_terrain.get(i), w.data.quads.get(i), desc.nodes.get(k)) else { return };
            let size = t.terrain_size.to_f64();
            let Some(points) = n.terrain_points.get(variant).or(n.terrain_points.first()) else { return };
            if size <= 0.1 || points.len() < 2 {
                return;
            }
            // The stored normal is the surface's up vector. The ground runs away from the prefab
            // along the outline's tangent crossed with it (measured: on every descriptor looked at
            // that side faces away from the prefab's own road).
            let world: Vec<DVec3> = points.iter().map(|p| at + rot * Vec3::from(p.position).as_dvec3()).collect();
            let line: Vec<(DVec3, DVec3)> = (0..world.len()).map(|j| (world[j], outline_away(&world, j, rot * Vec3::from(points[j].normal).as_dvec3()))).collect();
            let mats: Vec<String> = quads.materials.iter().map(|m| terrain_mat(defs, &m.material.to_string())).collect();
            // Plain paths: the corner tints go into the vertex colour (`terrain::drawn_cell_paint`).
            let (profile, coef) = w.p.nodes.get(i).map_or((None, 1.0), |n| (terrain_profile(defs, &n.terrain_profile.to_string()), n.terrain_profile_coef));
            let mut built = Built::new(crate::build::MeshClass::Sidewalk, line[0].0);
            outline_ground(&line, size, Section { profile: profile.as_ref(), coef, from: None }, quads, first_node, &mats, &mut built);
            if !built.is_empty() {
                out.strips.push((out.builds.len(), crate::detail::Strip::along(&line, 0.0, [t.detail_vegetation_min, t.detail_vegetation_max])));
                out.builds.push(built);
                out.outline_strips += 1;
            }
        };
        // A corner that cannot be placed still gets its node's ground, from the outline.
        let skipped = |k: usize, why: &str| {
            if std::env::var_os("WTS_PROBE_CORNERS").is_some() {
                eprintln!("corner {} node {k} model {}: not placed, {why}", w.p.head.model, w.data.corners[k].model);
            }
        };
        for (k, c) in w.data.corners.iter().enumerate().take(arms.len()) {
            let i = k;
            if c.model.0 == 0 && c.variant.0 == 0 {
                outline(i, k, out);
                continue;
            }
            let u = if c.model.0 != 0 { corner_defs.get(&c.model.to_string()) } else { listed_corner(w.def, k, c.variant.0, c.look.0, corner_defs, &models) };
            let Some(u) = u else {
                outline(i, k, out);
                continue;
            };
            let (Some(cpmd), Some(cppd)) = (u.get("model_desc"), u.get("prefab_desc")) else {
                skipped(k, "its definition names no model or descriptor");
                outline(i, k, out);
                continue;
            };
            let Some(Some(cdesc)) = descs.get(cppd) else {
                out.missing.insert(format!("ppd {cppd}"));
                skipped(k, "its descriptor does not load");
                outline(i, k, out);
                continue;
            };
            let (Some(c0), Some(c1)) = (cdesc.nodes.first(), cdesc.nodes.get(1)) else {
                skipped(k, "its descriptor has fewer than two nodes");
                outline(i, k, out);
                continue;
            };
            let (cp0, cp1) = (Vec3::from(c0.position).as_dvec3(), Vec3::from(c1.position).as_dvec3());
            let (cd0, cd1) = (Vec3::from(c0.direction).as_dvec3(), Vec3::from(c1.direction).as_dvec3());
            let arm = &arms[k];
            // Turn the corner so its first node faces along the arm.
            let mut qy = DQuat::from_rotation_arc(DVec3::new(cd0.x, 0.0, cd0.z).try_normalize().unwrap_or(DVec3::NEG_Z), arm.dir);
            let mut start = arm.pos + right_of(arm.dir) * arm.right;
            // Where the game puts it (spec item-collision-and-curves 4): the model's origin on the first point of this
            // node's outline, and its second node on the last point. Used when the corner's own chord is as long as the
            // outline's (Barstow gore at -95937, 12855: `sh120crnrl` 4.29 m, outline 4.29 m); else the road-edge rule above.
            // Spec item-collision-and-curves, job 35:3 answer (overnight 2026-12-08): the corner model's origin (0, 0, 0) goes on
            // the first outline point and its local -z runs along the outline's chord, turned about up only, no lift. Which of
            // the corner's own nodes sits at the origin differs per model (the bridge corners have node 1 there), so the corner's
            // nodes are not used and no chord-length test gates it.
            let from_outline = desc.nodes.get(k).and_then(|n| n.terrain_points.get(variant).or(n.terrain_points.first())).filter(|pts| pts.len() >= 2).and_then(|pts| {
                let (a, b) = (Vec3::from(pts[0].position).as_dvec3(), Vec3::from(pts[pts.len() - 1].position).as_dvec3());
                let oc = DVec3::new(b.x - a.x, 0.0, b.z - a.z);
                // The corner's chord runs from the node at its origin to the other node (node 0 for most models, node 1 for the
                // bridge corners); the origin goes on the outline's first point and that chord onto the outline's chord, turned
                // about up only. Taken when the two chords are as long as each other (spec); else the road-edge rule below.
                let (o, t) = if cp0.length() <= cp1.length() { (cp0, cp1) } else { (cp1, cp0) };
                let cc = DVec3::new(t.x - o.x, 0.0, t.z - o.z);
                ((oc.length() - cc.length()).abs() < 0.25 && cc.length() > 0.5).then(|| (a, DQuat::from_rotation_y(oc.x.atan2(oc.z) - cc.x.atan2(cc.z))))
            });
            if let Some((a, q)) = from_outline {
                qy = q;
                start = a;
            }
            // The corner's model origin sits on the outline's first point (its node 0 lies on it only when it is the origin).
            let origin0 = if from_outline.is_some() { start } else { start - qy * cp0 };
            let end_dir = qy * cd1;
            // Slide along the arm until the far node sits on the facing arm's left edge.
            let far = arms
                .iter()
                .enumerate()
                .filter(|(j, a)| *j != k && a.dir.dot(end_dir) > 0.7)
                .max_by(|x, y| x.1.dir.dot(end_dir).total_cmp(&y.1.dir.dot(end_dir)));
            let mut s = 0.0;
            if let Some((_, a)) = far.filter(|_| from_outline.is_none()) {
                let n = right_of(a.dir);
                let edge = a.pos + n * a.left;
                let x1 = origin0 + qy * cp1;
                let denom = n.dot(arm.dir);
                if denom.abs() > 0.2 {
                    s = (-n.dot(x1 - edge) / denom).clamp(0.0, 200.0);
                }
            }
            let origin_l = origin0 + arm.dir * s;
            let q = rot * qy;
            let pos = at + rot * origin_l;
            // The corner model's ground stand-in pieces take this node's ground, or any painted
            // node's of the prefab (an unpainted grid lists one material that is not its ground).
            let painted = |q: &wts_formats::map::common::QuadInfo| if q.size_x > 0 && q.size_y > 0 { crate::build::inner_ground(defs, q) } else { None };
            let swap_ground = w.data.quads.get(i).and_then(painted).or_else(|| w.data.quads.iter().find_map(painted))
                // None painted: the prefab's own stand-in pieces take a listed material the same way (standin.rs).
                .or_else(|| w.data.quads.iter().filter(|q| !q.materials.is_empty()).find_map(|q| crate::build::inner_ground(defs, q)));
            let hide = match swap_ground.and_then(|g| crate::standin::corner_model_ground(vfs, cpmd, c.look.0, c.variant.0, &g, pos, q)) {
                Some((ground, hide)) => {
                    out.builds.push(ground);
                    hide
                }
                None => Vec::new(),
            };
            out.wants.push(ModelWant { item: 0,
                pmd: cpmd.to_string(),
                look: c.look.0,
                variant: c.variant.0,
                parts: Vec::new(),
                tints: Vec::new(),
                hide,
                body: Body::Static,
                instance: Instance { position: pos.to_array(), basis: basis(q.as_quat(), Vec3::ONE) },
            });
            out.corners += 1;
            // Ground beyond the corner.
            let size = w.data.node_terrain.get(i).map_or(0.0, |t| t.terrain_size.to_f64());
            let Some(quads) = w.data.quads.get(i) else { continue };
            if size <= 0.1 {
                continue;
            }
            let width = models.get(cpmd).and_then(Option::as_ref).map_or(2.3, |m| corner_width(m, c.variant.0, cp0));
            let (p0, p1) = (at + rot * (origin_l + qy * cp0), at + rot * (origin_l + qy * cp1));
            let (f0, f1) = (rot * (qy * cd0), -(rot * end_dir));
            let mats: Vec<String> = quads.materials.iter().map(|m| terrain_mat(defs, &m.material.to_string())).collect();
            // Plain paths: the corner tints go into the vertex colour (`terrain::drawn_cell_paint`).
            // Rows: the stored grid's when it has one (moved vertices index it),
            // else about one per 4 m of arc.
            let rows = if quads.size_y > 0 { usize::from(quads.size_y) } else { ((p0.distance(p1) * 1.11 / 4.0).ceil() as usize).clamp(1, 64) };
            if std::env::var_os("WTS_PROBE_CORNERS").is_some() {
                eprintln!(
                    "corner {} node {k} model {} | arc {:.1} {:.1} -> {:.1} {:.1} headings {:.2} {:.2} -> {:.2} {:.2} | width {width:.1} size {size:.1} slide {s:.1} far {} | grid {}x{} values {} moved {}",
                    w.p.head.model, c.model, p0.x, p0.z, p1.x, p1.z, f0.x, f0.z, f1.x, f1.z, far.is_some(), quads.size_x, quads.size_y, quads.quads.len(), quads.offsets.len()
                );
            }
            let (profile, coef) = w.p.nodes.get(i).map_or((None, 1.0), |n| (terrain_profile(defs, &n.terrain_profile.to_string()), n.terrain_profile_coef));
            // Spec item-collision-and-curves 8 (overnight answer): a node with a corner model starts its ground's first
            // column on the corner descriptor's own node-0 terrain outline for the shown variant, placed with the corner's
            // transform, row k on point k; the prefab's outline is not used. Taken when the stored grid has one row per
            // point; else the arc below stays.
            let model_variant = models.get(cpmd).and_then(Option::as_ref).map_or(0, |m| m.variant_index(c.variant.0));
            let corner_outline = cdesc.nodes.first().and_then(|n0| n0.terrain_points.get(model_variant).or(n0.terrain_points.first())).filter(|pts| pts.len() >= 2 && usize::from(quads.size_y) + 1 == pts.len());
            if let Some(pts) = corner_outline {
                let world: Vec<DVec3> = pts.iter().map(|p| pos + q * Vec3::from(p.position).as_dvec3()).collect();
                let line: Vec<(DVec3, DVec3)> = (0..world.len()).map(|j| (world[j], outline_away(&world, j, q * Vec3::from(pts[j].normal).as_dvec3()))).collect();
                let mut built = Built::new(crate::build::MeshClass::Sidewalk, line[0].0);
                outline_ground(&line, size, Section { profile: profile.as_ref(), coef, from: None }, quads, first_node, &mats, &mut built);
                if !built.is_empty() {
                    if let Some(t) = w.data.node_terrain.get(i) {
                        out.strips.push((out.builds.len(), crate::detail::Strip::along(&line, 0.0, [t.detail_vegetation_min, t.detail_vegetation_max])));
                    }
                    out.builds.push(built);
                    out.corner_strips += 1;
                }
                continue;
            }
            let mut built = Built::new(crate::build::MeshClass::Sidewalk, p0);
            // The grid starts on the arc itself, under the corner model: the road strip next to it
            // starts its columns at the same point and both store the same fan vertex. Starting
            // past the model (as until 2026-12-06) left a sliver hole along the shared row.
            let mut arc = arc_points(p0, f0, p1, f1, rows);
            // End rows slide by (0, 0, -E) in the row's frame; E is one value per corner (spec terrain-edges.md 6).
            // The height offset H is not applied: no corner model carries the `maxx_h` locator, so a missing locator is
            // treated as no offset (inferred, the spec's default of -1000 m is not what stock shows).
            let e = models.get(cpmd).and_then(Option::as_ref).map_or(0.0, |m| corner_extension(m, c.variant.0));
            if e > 0.0 && arc.len() >= 2 {
                // Direction (spec leaves it open for the last row; no stock still shows the 2o056 patch, so this is the
                // reading that fits the spec's purpose, "the quad overlaps into the neighbouring item"): the first row
                // slides back out of the corner (the head-on neighbour's frame is flipped, -z of it points back along
                // `-f0`), the last row slides on past the corner's end (its own frame, along `end_dir = -f1`).
                let n = arc.len();
                arc[0].0 -= f0 * e;
                arc[n - 1].0 -= f1 * e;
            }
            corner_ground(&arc, 0.0, size, Section { profile: profile.as_ref(), coef, from: None }, quads, first_node, &mats, &mut built);
            if !built.is_empty() {
                // Counted from the arc, as a road counts from its edge: the corner model lies on the first metres.
                if let Some(t) = w.data.node_terrain.get(i) {
                    out.strips.push((out.builds.len(), crate::detail::Strip::along(&arc.iter().map(|(p, d)| (*p, right_of(*d))).collect::<Vec<_>>(), 0.0, [t.detail_vegetation_min, t.detail_vegetation_max])));
                }
                out.builds.push(built);
                out.corner_strips += 1;
            }
        }
    }
    tag_since(out, &mut since, 0);
}

/// Gives the builds and models added since `since` its item uid, then starts a run for `next`.
fn tag_since(out: &mut Ground, since: &mut (usize, usize, u64), next: u64) {
    out.builds[since.0..].iter_mut().for_each(|b| b.item = since.2);
    out.wants[since.1..].iter_mut().for_each(|w| w.item = since.2);
    *since = (out.builds.len(), out.wants.len(), next);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge_def(width: &str) -> wts_formats::sii::Unit {
        let text = format!("road_edge : e\n{{\n width: {width}\n}}\n");
        wts_formats::sii::parse(&text, &mut |_| None).remove(0)
    }

    #[test]
    fn r48a_widths_are_per_slot_from_own_def_to_the_next_item() {
        let (a, b, c) = (Token::from_str("sh_a").unwrap(), Token::from_str("sh_b").unwrap(), Token::from_str("sh_c").unwrap());
        let defs: BTreeMap<String, wts_formats::sii::Unit> = [(a, "2.0"), (b, "3.0"), (c, "1.5")].into_iter().map(|(t, w)| (t.to_string(), edge_def(w))).collect();
        let none = Token(0);
        let roads: HashMap<u64, [Token; 4]> = [(7, [b, none, c, none])].into();
        // Slot 0 has a def on both items, slot 1 only on this one, slot 2 only on the next, slot 3 on neither.
        let w = edge_widths(&defs, &roads, 7, 1, [a, a, none, none]);
        assert_eq!(w, [(2.0, 3.0), (2.0, 0.0), (0.0, 1.5), (0.0, 0.0)]);
        // No forward item, or the item itself: w1 unset, no morph (R4.8a 1).
        assert_eq!(edge_widths(&defs, &roads, 0, 1, [a; 4]), [(2.0, 0.0); 4]);
        assert_eq!(edge_widths(&defs, &roads, 7, 7, [a; 4]), [(2.0, 0.0); 4]);
    }

    #[test]
    fn r48b_four_row_widen_table() {
        // roads-complete.md R4.8b item 4 rows, E = 4, w = 1.5.
        assert_eq!(morph_x(2.0, 1.5, false, false, 4.0), 3.0);
        assert_eq!(morph_x(2.0, 1.5, false, true, 4.0), 2.0);
        assert_eq!(morph_x(0.0001, 1.5, true, false, 4.0), 0.0);
        assert_eq!(morph_x(3.0, 1.5, true, false, 4.0), 1.5 * 4.0 - (4.0 - 3.0));
        assert_eq!(morph_x(3.0, 1.5, true, true, 4.0), 3.0 + 0.5 * 4.0);
        assert_eq!(morph_x(3.0, 1.0, true, false, 4.0), 3.0);
    }

    #[test]
    fn r48b_override_copies_and_hand_over_slots_do_not_morph() {
        // R4.8b item 1: override w1 = 0 gives no morph; R4.8c item 3: only slots 1, 2, 4, 5 take def widths (edge_widths has four slots).
        use crate::legacy_road::build_order::width_morph;
        assert_eq!(width_morph(2.0, 0.0, 0.7), 1.0);
        assert_eq!(edge_widths(&BTreeMap::new(), &HashMap::new(), 0, 1, [Token(0); 4]).len(), 4);
    }

    #[test]
    fn r48a_morph_is_a_smooth_step_over_the_whole_item() {
        use crate::legacy_road::build_order::width_morph;
        // q = 3 / 2: w(0) = 1, w(1) = q, w(0.5) = 1 + (q - 1) / 2 (R4.8a 2); N pieces share one t (R4.8a 3).
        assert_eq!(width_morph(2.0, 3.0, 0.0), 1.0);
        assert!((width_morph(2.0, 3.0, 1.0) - 1.5).abs() < 1e-12);
        assert!((width_morph(2.0, 3.0, 0.5) - 1.25).abs() < 1e-12);
        assert_eq!(width_morph(2.0, 2.0, 0.7), 1.0);
        assert_eq!(width_morph(0.0, 3.0, 0.7), 1.0);
    }

    #[test]
    fn outline_ground_runs_away_from_the_prefab() {
        // Measured on an ETS2 fuel station: the road runs along x at z = -13.75. One outline
        // runs towards +x at z = -2.2 and its ground lies on +z; the other runs towards -x at
        // z = -112 and its ground lies on -z.
        let near = [DVec3::new(-5.0, 0.0, -2.2), DVec3::new(5.0, 0.0, -2.2)];
        assert!(outline_away(&near, 0, DVec3::Y).distance(DVec3::Z) < 1e-9);
        let far = [DVec3::new(20.4, 0.0, -112.1), DVec3::new(-19.1, 0.0, -112.1), DVec3::new(-22.7, 0.0, -111.9)];
        assert!(outline_away(&far, 1, DVec3::Y).z < -0.99);
    }

    #[test]
    fn quarter_arc_stays_on_its_circle() {
        // Heading north from the origin, turning right onto east, radius 16.8 about (16.8, 0, 0).
        let r = 16.8;
        let pts = arc_points(DVec3::ZERO, DVec3::NEG_Z, DVec3::new(r, 0.0, -r), DVec3::X, 8);
        assert!(pts.len() >= 7);
        let centre = DVec3::new(r, 0.0, 0.0);
        for (p, d) in &pts {
            assert!((p.distance(centre) - r).abs() < 0.01, "{p:?}");
            // The heading is perpendicular to the radius (within a few tenths of a degree).
            assert!(d.dot(*p - centre).abs() < 0.05 * r);
        }
        // Straight case: evenly spaced along the line.
        let line = arc_points(DVec3::ZERO, DVec3::NEG_Z, DVec3::new(0.0, 0.0, -30.0), DVec3::NEG_Z, 3);
        assert_eq!(line.len(), 4);
        assert!(line[1].0.distance(DVec3::new(0.0, 0.0, -10.0)) < 1e-9);
    }

    #[test]
    fn moved_outer_row_makes_a_fan() {
        use wts_formats::map::common::{Float3, QuadVector};
        // Two cells along a straight 8 m arc, one across; every outer vertex
        // moved to one point 3 m right of the node, as stock kerb corners do.
        let arc = arc_points(DVec3::ZERO, DVec3::NEG_Z, DVec3::new(0.0, 0.0, -8.0), DVec3::NEG_Z, 2);
        let offsets = (0..=2).map(|r| QuadVector { x: r, y: 1, value: Float3 { x: 3.0, y: 0.0, z: -4.0 } }).collect();
        let quads = QuadInfo { size_x: 1, size_y: 2, offsets, ..Default::default() };
        let mut out = Built::new(crate::build::MeshClass::Sidewalk, DVec3::ZERO);
        corner_ground(&arc, 1.0, 5.0, Section { profile: None, coef: 1.0, from: None }, &quads, DVec3::ZERO, &["m".to_string()], &mut out);
        let b = &out.batches["m"];
        assert_eq!(b.idx.len(), 12);
        // Inner vertices 1 m right of the arc, outer ones all on the moved point.
        assert!(b.pos.iter().any(|p| (p[0] - 1.0).abs() < 1e-5 && p[2].abs() < 1e-5));
        assert!(b.pos.iter().filter(|p| (p[0] - 3.0).abs() < 1e-5 && (p[2] + 4.0).abs() < 1e-5).count() >= 4);
        // Every triangle faces up.
        for t in b.idx.chunks_exact(3) {
            let [a, b2, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(b.pos[i as usize]));
            assert!((b2 - a).cross(c - a).y >= -1e-6, "{t:?}");
        }
    }

    #[test]
    fn right_is_clockwise_from_above() {
        // Facing north (-Z), right is east (+X).
        assert!(right_of(DVec3::NEG_Z).distance(DVec3::X) < 1e-9);
        // Facing east, right is south (+Z).
        assert!(right_of(DVec3::X).distance(DVec3::Z) < 1e-9);
    }
}
