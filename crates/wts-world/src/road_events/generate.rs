//! Generation: pieces, traffic objects, signs and map-sign removal ranges (spec section 5,
//! R43 to R52). A record regenerates identically from its seed.
//!
//! Corrections of spec 11c (ocv-rev3) are built in: the mirror half reruns the whole routine, piece
//! draw order and order indices follow R52, rule codes 28 and 29 carry the length of 24 and 26.

use super::data::{Cutscene, RoadEventDef, SequenceMode};
use super::filter::{index_from, sign_extent, uniform, Geometry, Placement};
use super::{seed_from, Rng32};

/// One placed token (R46, R47, R49).
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub kind: PieceKind,
    pub token: usize,
    /// Distance of the piece origin along the lane curve from the item start.
    pub at: f32,
    /// Sideways shift of the piece (R48); 0 when `lane_height` is unset.
    pub shift: f32,
    pub seed: u32,
    /// start 0, layer pieces 1..n, end = largest + 1 (R52).
    pub order: u32,
    pub align_buildings: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieceKind {
    Start,
    Layer,
    End,
}

/// One sign (R50).
#[derive(Clone, Debug, PartialEq)]
pub struct Sign {
    pub token: usize,
    pub at: f32,
    /// `true`: the outermost lane of the direction; `false`: lane 1.
    pub outer: bool,
}

/// Traffic objects of R44.
#[derive(Clone, Debug, PartialEq)]
pub enum TrafficObject {
    /// Lane block on `lane`; `side` is +1 when the event lane is lane 1, else -1.
    LaneBlock { lane: u32, at: f32, len: f32, side: i32 },
    /// Traffic rule section. `len` `None` = unlimited (a negative B). `opposing` marks the lane
    /// as the first opposing lane (rule 29 beside lane 1).
    Rule { code: u32, lane: u32, opposing: bool, at: f32, len: Option<f32> },
    /// Traffic light controller from a semaphore profile (R44; cycle and the 20.0 parameter:
    /// roadevt-J).
    Semaphore { profile: String, parameter: f32, at: f32, len: f32, opposing: bool },
}

/// Range handed to the map-sign removal routine (R51; what it hides: roadevt-G).
#[derive(Clone, Debug, PartialEq)]
pub struct SignRemoval {
    pub from: f32,
    pub to: f32,
    pub outer: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Generated {
    pub pieces: Vec<Piece>,
    pub signs: Vec<Sign>,
    pub traffic: Vec<TrafficObject>,
    pub removals: Vec<SignRemoval>,
}

/// Inputs from the road beside the definition.
pub struct GenInput {
    /// Lane length (R43).
    pub lane_length: f32,
    /// Lane count in the direction (outermost lane number).
    pub lane_count: u32,
    /// Lanes in the opposite direction (rule code 29 needs the first opposing lane).
    pub opposite_lanes: u32,
    /// Shoulder space where pieces sit (R48).
    pub shoulder_space: f32,
}

/// Generates one event from the record's seeded generator. `with_traffic` is the new-roll and
/// restore variant; `false` is the multiplayer-controlled and preview variant.
///
/// A mirror event first runs the whole routine again with the mirrored placement and
/// `mirror_cutscenes` in place of the layer list (start and end pieces, signs, traffic objects and
/// map-sign removal included; also when `mirror_cutscenes` is empty), then itself (spec 11c item 1).
pub fn generate(def: &RoadEventDef, p: Placement, input: &GenInput, rng: &mut dyn Rng32, with_traffic: bool) -> Generated {
    let mut out = Generated::default();
    if def.mirror_active {
        let mut half = def.clone();
        half.mirror_active = false;
        half.layer_cutscenes = def.mirror_cutscenes.clone();
        // How R39 indexes the curve limit arrays for this list was not read: the arrays carry over.
        let part = generate_one(&half, p.mirrored(), input, rng, with_traffic);
        out.append(part);
    }
    out.append(generate_one(def, p, input, rng, with_traffic));
    out
}

impl Generated {
    fn append(&mut self, o: Generated) {
        self.pieces.extend(o.pieces);
        self.signs.extend(o.signs);
        self.traffic.extend(o.traffic);
        self.removals.extend(o.removals);
    }
}

fn generate_one(def: &RoadEventDef, p: Placement, input: &GenInput, rng: &mut dyn Rng32, with_traffic: bool) -> Generated {
    let mut out = Generated::default();
    let l = input.lane_length;
    // R43: the geometry of R35.
    let Some(g) = Geometry::new(def, l).and_then(|g| g.with_step(def, l).ok()) else {
        return out;
    };
    let (start, end) = g.start_end(p.offset);
    let middle = g.middle(l);

    // R44
    if with_traffic {
        traffic_objects(def, p, input.opposite_lanes, &g, start, &mut out.traffic);
    }

    // R45: shared token index.
    let sc = def.start_cutscene.as_ref();
    let ec = def.end_cutscene.as_ref();
    let shared: Option<(usize, usize)> = match (sc, ec) {
        (Some(a), Some(b)) if a.token_count == b.token_count && a.token_count > 0 => {
            Some((a.token_count, index_from(rng.next_u32(), a.token_count)))
        }
        (Some(a), None) | (None, Some(a)) if a.token_count > 0 => Some((a.token_count, index_from(rng.next_u32(), a.token_count))),
        _ => None,
    };
    let uses_shared = |c: &Cutscene| matches!(shared, Some((n, _)) if n == c.token_count);
    let shared_idx = shared.map_or(0, |s| s.1);
    // R46: token (only without the shared index), then seed.
    if let Some(c) = sc {
        let token = if uses_shared(c) { shared_idx } else { index_from(rng.next_u32(), c.token_count.max(1)) };
        let seed = seed_from(rng.next_u32());
        out.pieces.push(Piece { kind: PieceKind::Start, token, at: start, shift: 0.0, seed, order: 0, align_buildings: c.align_buildings });
    }
    // R47
    let mut largest = 0u32;
    for c in def.layer_cutscenes.iter().filter(|c| c.is_layer()) {
        let piece = c.left_width + c.right_width;
        let n = (middle / piece).trunc() as i32;
        let base = (middle - n as f32 * piece) / 2.0 + g.s_l + g.half + p.offset;
        let count = c.token_count.max(1);
        let mut list: Vec<usize> = (0..count).collect();
        // One token draw before the piece loop in every sequence mode; only `fixed` uses it.
        let own = index_from(rng.next_u32(), count);
        let fixed = if uses_shared(c) { shared_idx } else { own };
        for i in 0..n {
            let token = match c.sequence_mode {
                SequenceMode::Random => index_from(rng.next_u32(), count),
                SequenceMode::Pseudo => {
                    if i as usize % count == 0 {
                        for _ in 0..(10).min(count / 2) {
                            let j = index_from(rng.next_u32(), count);
                            list.swap(0, j);
                        }
                    }
                    list[i as usize % count]
                }
                SequenceMode::Fixed => fixed,
            };
            // R48
            let mut shift = 0.0;
            if c.lane_height >= 0.0 {
                let w = 4.0 - c.lane_height;
                if w / 2.0 > 0.0 {
                    shift = (w + input.shoulder_space) * uniform(rng.next_u32()) - w / 2.0;
                }
            }
            let seed = seed_from(rng.next_u32());
            out.pieces.push(Piece {
                kind: PieceKind::Layer,
                token,
                at: base + c.left_width + i as f32 * piece,
                shift,
                seed,
                // The index inside this layer cutscene plus 1 (R52, 11c item 2).
                order: i as u32 + 1,
                align_buildings: c.align_buildings,
            });
        }
        largest = largest.max(n.max(0) as u32);
    }
    // R49: seed first, then the token (only without the shared index).
    if let Some(c) = ec {
        let seed = seed_from(rng.next_u32());
        let token = if uses_shared(c) { shared_idx } else { index_from(rng.next_u32(), c.token_count.max(1)) };
        out.pieces.push(Piece { kind: PieceKind::End, token, at: end, shift: 0.0, seed, order: largest + 1, align_buildings: c.align_buildings });
    }
    // R50: signs get no seed.
    for (list, outer) in [(&def.signs_outer, true), (&def.signs_inner, false)] {
        for s in list {
            let d = s.distance;
            let at = if d > 0.0 { start - d } else { end + d.abs() };
            let token = index_from(rng.next_u32(), s.cutscene.token_count.max(1));
            out.signs.push(Sign { token, at, outer });
        }
    }
    // R51
    if def.remove_map_sign && with_traffic {
        let e_l = g.e_l;
        let outer_max = def.signs_outer.iter().map(|s| s.distance).fold(0.0f32, f32::max);
        let outer_min = def.signs_outer.iter().map(|s| s.distance).fold(0.0f32, f32::min);
        let inner_max = def.signs_inner.iter().map(|s| s.distance).fold(0.0f32, f32::max);
        let inner_min = def.signs_inner.iter().map(|s| s.distance).fold(0.0f32, f32::min);
        out.removals.push(SignRemoval { from: start - g.s_r - outer_max, to: end + e_l - outer_min, outer: true });
        out.removals.push(SignRemoval { from: start - g.s_r - inner_max, to: end + e_l - inner_min, outer: false });
    }
    let _ = (sign_extent, input.lane_count);
    out
}

/// R44. Rule codes 28 and 29 carry the same length rule as 24 and 26 (11c item 3).
pub(super) fn traffic_objects(def: &RoadEventDef, p: Placement, opposite_lanes: u32, g: &Geometry, start: f32, out: &mut Vec<TrafficObject>) {
    let b = g.length + g.s_r + g.e_l - 2.0 * g.half;
    let at = start - g.s_r;
    let lane = p.lane;
    if let Some(profile) = &def.semaphore_profile_1x1 {
        // Replaces the three objects: two controllers, parameter 20.0, plus rule 2 on the second
        // section. Signal model placement from the profile's offsets: roadevt-J.
        out.push(TrafficObject::Semaphore { profile: profile.clone(), parameter: 20.0, at: at - 15.0, len: b + 20.0, opposing: false });
        let far_end = at + b;
        let second = far_end - 25.0;
        out.push(TrafficObject::Semaphore { profile: profile.clone(), parameter: 20.0, at: second, len: b + 40.0, opposing: true });
        out.push(TrafficObject::Rule { code: 2, lane: 1, opposing: true, at: second, len: Some(b + 40.0) });
        return;
    }
    if def.traffic_block {
        out.push(TrafficObject::LaneBlock { lane, at, len: b, side: if lane == 1 { 1 } else { -1 } });
    }
    let len = if b < 0.0 { None } else { Some(b) };
    // The passing lane = the neighbor lane on that side: lane 2 for lane 1, else toward the center.
    let passing = if lane == 1 { 2 } else { lane - 1 };
    let rule_lane = if def.traffic_block { passing } else { lane };
    if def.slow_down_passing {
        out.push(TrafficObject::Rule { code: 24, lane: rule_lane, opposing: false, at, len });
    }
    if def.centerline_displacement {
        out.push(TrafficObject::Rule { code: 26, lane: rule_lane, opposing: false, at, len });
        // Made only when the lane one step toward the center exists.
        if rule_lane == 1 {
            if opposite_lanes >= 1 {
                out.push(TrafficObject::Rule { code: 29, lane: 1, opposing: true, at: at + b, len });
            }
        } else {
            out.push(TrafficObject::Rule { code: 28, lane: rule_lane - 1, opposing: false, at, len });
        }
    }
}
