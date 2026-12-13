//! Road-side models of a Road item: delineator posts and the like (spec `world-content-2.md` section 23, which
//! supersedes 20.2.1 and the placeholders of sections 9 and 14).
//!
//! Each Road item stores, per side (right first, then left), two `RoadModel` slots: a `sign.sii` unit token, a lateral
//! `offset` and a `distance` `d`, both in hundredths of a meter (`docs/formats/map-sectors.md`, side struct). The four
//! slots run in the order right 0, right 1, left 0, left 1; a slot with no token or `d <= 0` is skipped.
//!
//! Along the item (spec 23.1), with `L` the item's stored length and `S` the shift flag (item header bit 0x100000 or
//! 0x200000, or road flag 0x20 or 0x40): the start marker is `M = L/2 - (S ? d/2 : 0)`; posts stand at `M, M-d, ...`
//! while `s > 0` and at `M+d, M+2d, ...` while `s < L`. Both bounds are strict. No join, prefab or chain test.
//! A post at `s` stands at the item spline's parameter `t = s / L`.
//!
//! Across (spec 23.2): `offset` is measured from the item's centre line, `+offset` on the right, `-offset` on the
//! left, along the road's rolled right vector; the post's height is the spline height plus the side's
//! `right_road_height` / `left_road_height`.
//!
//! Yaw (spec 23.3): the heading of the spline's horizontal tangent (heading 0 is `-Z`), turned round when the lateral
//! offset is `<= 0` and turned round again when ANY of road flags 0x40000, 0x80000, 0x100000, 0x200000 is set
//! ([`FLIP_BITS`]; world-content-2 23.3 [code], no per-slot bit). "Negate" in the spec is read as turning the heading round
//! (the spec's net effect: without the flip bits left and right posts face opposite ways).
//!
//! Body (spec 23.4, 22.4 item 1.4): none.

use glam::{DQuat, DVec3, Vec3};
use wts_formats::defs::WorldDefs;
use wts_formats::map::files::DataPayload;
use wts_formats::map::kdop::node_position;
use wts_formats::map::{ItemData, Node};

use crate::bent::CurveRec;
use crate::build::{Body, Instance, ModelWant, Region, basis};
use crate::map::Loaded;

/// Most posts one slot may set down on one item (a corrupt spacing must not flood a sector).
const MAX_POSTS: usize = 4000;
/// Item header flags that shift the lattice by half a spacing (spec 23.1, the right and left "lane end" bits).
const SHIFT_HEADER: u32 = 0x10_0000 | 0x20_0000;
/// Road flags that shift the lattice by half a spacing (spec 23.1).
const SHIFT_ROAD: u32 = 0x20 | 0x40;
/// Road flags that turn the posts round: any one of the four set flips every slot (world-content-2 23.3 [code]).
const FLIP_BITS: u32 = 0x4_0000 | 0x8_0000 | 0x10_0000 | 0x20_0000;

/// Times the heading is turned round: once for a slot at or left of the centre line, once more for any flip bit.
fn flip_count(lateral: f64, road_flags: u32) -> u32 {
    u32::from(lateral <= 0.0) + u32::from(road_flags & FLIP_BITS != 0)
}

/// Distances along an item of length `len` at which the posts of one slot stand (spec 23.1).
fn lattice(len: f64, d: f64, shift: bool) -> Vec<f64> {
    let mut out = Vec::new();
    if d <= 0.0 || len <= 0.0 {
        return out;
    }
    let m = len / 2.0 - if shift { d / 2.0 } else { 0.0 };
    let mut s = m;
    while s > 0.0 && out.len() < MAX_POSTS {
        out.push(s);
        s -= d;
    }
    out.reverse();
    let mut s = m + d;
    while s < len && out.len() < MAX_POSTS {
        out.push(s);
        s += d;
    }
    out
}

/// Turn about `+Y` that sets a model's `-Z` along the horizontal direction `dir`, turned round `flips` times
/// (spec 23.3: heading 0 is `-Z`).
fn heading(dir: DVec3, flips: u32) -> DQuat {
    let d = if flips % 2 == 1 { -dir } else { dir };
    DQuat::from_rotation_y((-d.x).atan2(-d.z))
}

/// Posts of every Road item of `map` whose posts fall inside `area`; how many were placed is `wants.len()` growth.
pub(crate) fn collect(_vfs: &wts_formats::vfs::Vfs, defs: &WorldDefs, map: &Loaded, area: &Region, wants: &mut Vec<ModelWant>) -> usize {
    let before = wants.len();
    for item in &map.items {
        let ItemData::Road(r) = &item.data else { continue };
        let Some(DataPayload::Road(d)) = map.data.get(&item.header.uid) else { continue };
        let (Some(a), Some(b)) = (map.node(r.node0_uid), map.node(r.node1_uid)) else { continue };
        if !area.near_curve(node_position(a), node_position(b)) && !area.holds_curve(node_position(a), node_position(b)) {
            continue;
        }
        let shift = item.header.flags & SHIFT_HEADER != 0 || r.road_flags & SHIFT_ROAD != 0;
        let slots = [(1.0, &d.right.models[0], r.right_road_height), (1.0, &d.right.models[1], r.right_road_height), (-1.0, &d.left.models[0], r.left_road_height), (-1.0, &d.left.models[1], r.left_road_height)];
        for (sign, m, height) in slots {
            let spacing = m.distance.to_f64();
            if m.model.0 == 0 || spacing <= 0.0 {
                continue;
            }
            let Some(unit) = defs.signs.get(&m.model.to_string()) else { continue };
            let Some(pmd) = unit.get("model_desc") else { continue };
            let look = unit.get("look_name").map_or(0, wts_formats::token);
            let lateral = sign * m.offset.to_f64();
            let flips = flip_count(lateral, r.road_flags);
            let post = Post { length: f64::from(r.length), spacing, lateral, height: height.to_f64(), flips, shift };
            lay(a, b, &post, pmd, look, area, wants);
        }
    }
    wants.len() - before
}

/// One slot's posts on one item.
struct Post {
    length: f64,
    spacing: f64,
    /// Right positive, from the centre line.
    lateral: f64,
    /// The side's road height, metres.
    height: f64,
    /// How many times the heading is turned round.
    flips: u32,
    shift: bool,
}

/// Where each post of `post` stands, and its turn.
fn places(curve: &CurveRec, post: &Post) -> Vec<(DVec3, DQuat)> {
    lattice(post.length, post.spacing, post.shift)
        .into_iter()
        .map(|s| {
            let (p, right, _up, fwd) = curve.frame_road(s / post.length); // t is not clamped (road-node-roll 6.3)
            let pos = p + right * post.lateral + DVec3::Y * post.height;
            let flat = DVec3::new(fwd.x, 0.0, fwd.z).try_normalize().unwrap_or(DVec3::NEG_Z);
            (pos, heading(flat, post.flips))
        })
        .collect()
}

fn lay(a: &Node, b: &Node, post: &Post, pmd: &str, look: u64, area: &Region, wants: &mut Vec<ModelWant>) {
    let curve = CurveRec::from_nodes(a, b).with_node_roll(a, b);
    for (pos, rot) in places(&curve, post) {
        if !area.holds(pos.to_array()) {
            continue;
        }
        wants.push(ModelWant { grey: 0, item: 0, pmd: pmd.to_string(), look, variant: 0, parts: Vec::new(), tints: Vec::new(), hide: Vec::new(), body: Body::None, instance: Instance { position: pos.to_array(), basis: basis(rot.as_quat(), Vec3::ONE) } });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(v: Vec<f64>) -> Vec<f64> {
        v.into_iter().map(|x| (x * 1e6).round() / 1e6).collect()
    }

    #[test]
    fn posts_stand_on_the_midpoint_lattice() {
        // 100 m, every 30 m: 50 +- 30k inside (0, 100).
        assert_eq!(r(lattice(100.0, 30.0, false)), [20.0, 50.0, 80.0]);
        // Shifted by half a spacing: 35 +- 30k.
        assert_eq!(r(lattice(100.0, 30.0, true)), [5.0, 35.0, 65.0, 95.0]);
    }

    #[test]
    fn bounds_are_strict_and_short_items_follow_the_spec() {
        // 60 m every 30 m: 30 and the ends 0 and 60 are never used.
        assert_eq!(r(lattice(60.0, 30.0, false)), [30.0]);
        // L < d/2, no shift: one post at the midpoint (spec 23.1 answer 2).
        assert_eq!(r(lattice(10.0, 30.0, false)), [5.0]);
        // Shifted and L < d: none.
        assert_eq!(lattice(20.0, 30.0, true), Vec::<f64>::new());
        // Shifted, L = d: M = 0 is not > 0, M + d = L is not < L.
        assert_eq!(lattice(30.0, 30.0, true), Vec::<f64>::new());
        assert!(lattice(30.0, 0.0, false).is_empty());
    }

    #[test]
    fn heading_puts_minus_z_along_the_road_and_flips_turn_it_round() {
        let east = DVec3::X;
        let q = heading(east, 0);
        assert!((q * DVec3::NEG_Z - east).length() < 1e-9);
        assert!((heading(east, 1) * DVec3::NEG_Z + east).length() < 1e-9);
        assert!((heading(east, 2) * DVec3::NEG_Z - east).length() < 1e-9);
    }

    #[test]
    fn any_one_of_the_four_flip_bits_flips_every_slot() {
        // world-content-2 23.3: no per-slot bit.
        for bit in [0x4_0000, 0x8_0000, 0x10_0000, 0x20_0000] {
            assert_eq!(flip_count(4.0, bit), 1);
            assert_eq!(flip_count(-4.0, bit), 2);
        }
        assert_eq!(flip_count(4.0, 0), 0);
        assert_eq!(flip_count(-4.0, 0), 1);
        assert_eq!(flip_count(4.0, 0x4_0000 | 0x20_0000), 1);
    }

    #[test]
    fn offset_is_from_the_centre_line_with_height() {
        let curve = CurveRec::line([0.0, 10.0, 0.0], [0.0, 10.0, -100.0]);
        let post = Post { length: 100.0, spacing: 30.0, lateral: -4.0, height: 0.5, flips: 1, shift: false };
        let got = places(&curve, &post);
        assert_eq!(got.len(), 3);
        // Heading north (-Z); right is +X; left side at x = -4, 10.5 m up, 20 m in.
        assert!((got[0].0 - DVec3::new(-4.0, 10.5, -20.0)).length() < 1e-9);
        // Turned round once: -Z of the model points back south.
        assert!((got[0].1 * DVec3::NEG_Z - DVec3::Z).length() < 1e-9);
    }
}
