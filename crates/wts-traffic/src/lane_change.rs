//! Stock AI lane changes (spec A:/dev/wts-re/specs/traffic-complete.md sections 23 and 24).
//!
//! Pure functions and small state machines; nothing here touches the sim's cars. `lane_wire.rs` feeds them from the sim
//! (per tick, 24.3) and `Sim::lane_changes` is the switch.
//!
//! Direction convention (24 correction to 23.1): `dir > 0` is the lane on the RIGHT, `dir < 0` the left.
//! Settled 12-12 (24.2): the leader is the nearest vehicle AHEAD (method A), the follower the nearest BEHIND (method B); the
//! restriction bits are the plan-word bits of 25.3. Open items, kept as stubs or parameters: flag-word bit 24 (the lookup treats
//! it as clear, [`neighbor`]); the oncoming view lane (found, never entered: no overtake task); the multiplayer test on
//! follower/leader (LC-MP, [`Neighbor::mp_owned`] defaults to false); callers of the abort entry other than the two in 24.7.

use crate::params::lerp;

/// `ai_change_lane_time` [data], seconds.
pub const CHANGE_TIME: f32 = 2.5;
/// Bit 21 of a lane flag word: oncoming lane.
pub const ONCOMING: u32 = 1 << 21;
const FLT_MAX: f32 = f32::MAX;

/// The lane's count/index nibble: bits 4 to 7 of the flag word.
pub fn nibble(flags: u32) -> u32 {
    (flags >> 4) & 0xF
}

/// Result of [`reach`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reach {
    pub t: f32,
    pub v_end: f32,
}

/// Reach helper (21.5): time and end speed to cover `x` from `v0` toward goal speed `v1`.
/// `a_eng` is the engine acceleration function (22.2); `brake` is `lerp(0.25, 0.10, s) x deceleration_limit`.
/// traffic-complete 21.5
pub fn reach(x: f32, v0: f32, v1: f32, a_eng: impl Fn(f32) -> f32, brake: f32) -> Reach {
    if x <= 0.0 {
        return Reach { t: 0.0, v_end: v0 };
    }
    if v0 == v1 {
        return Reach { t: if v1 <= 0.0 { FLT_MAX } else { x / v1 }, v_end: v1 };
    }
    let a = if v0 < v1 { a_eng((v0 + v1) / 2.0) } else { -brake };
    let t1 = (v1 - v0) / a;
    let d1 = 0.5 * a * t1 * t1 + v0 * t1;
    if d1 <= x {
        let t = if v1 <= 0.0 { FLT_MAX } else { t1 + (x - d1) / v1 };
        Reach { t, v_end: v1 }
    } else {
        let t = ((2.0 * a * x + v0 * v0).sqrt() - v0) / a;
        Reach { t, v_end: (v0 + a * t).min(v1) }
    }
}

/// `a_eng(v) = engine_power x 700 / (max(v, 0.1) x total_mass)` (22.2).
/// traffic-complete 22.2
/// Runs the stock function translated from the player's executable when built with one (`translated`), else this rule.
pub fn a_eng(engine_power: f32, mass: f32, v: f32) -> f32 {
    crate::translated::a_eng(engine_power, mass, v)
}

/// Our rule for [`a_eng`] (the fallback and the reference).
pub fn a_eng_clean(engine_power: f32, mass: f32, v: f32) -> f32 {
    engine_power * 700.0 / (v.max(0.1) * mass)
}

/// The vehicle (23.1).
#[derive(Clone, Copy, Debug)]
/// traffic-complete 23.1
pub struct Own {
    pub v: f32,
    pub a: f32,
    /// Position on its lane, m.
    pub x: f32,
    /// Rear extent R (negative: minus the rear value) and front extent F.
    pub rear: f32,
    pub front: f32,
    pub length: f32,
    /// Field w48 (0 in stock data).
    pub w48: f32,
    pub safe_distance: f32,
    pub deceleration_limit: f32,
    pub vmax: f32,
    /// Safety s in 0..1.
    pub safety: f32,
    pub engine_power: f32,
    pub mass: f32,
    /// Flag word of the vehicle's own lane.
    /// The vehicle's own state word read by the follower sign test (bit 21 and nibble). STUB: 0 until spec 21.8 says what sets it.
    pub state_word: u32,
    pub lane_flags: u32,
    /// Length of the current lane piece.
    pub piece_len: f32,
}

/// The target lane (23.1).
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub flags: u32,
    /// Its speed limit through the lane-speed rule (5.2) for this vehicle.
    pub speed: f32,
}

/// Follower or leader found by the target-lane search (24.2).
#[derive(Clone, Copy, Debug, Default)]
pub struct Neighbor {
    pub v: f32,
    pub a: f32,
    /// Raw gap out of the search.
    pub gap: f32,
    /// Its own lane's flag word.
    pub lane_flags: u32,
    /// The multiplayer/player-owner test of 23.3 (LC-MP): true returns -1. Open whether true in single player; false here.
    pub mp_owned: bool,
}

/// Gates that are not arithmetic: the vehicle state word test, the lane existence, the rule checks
/// (24.8, 24.9 give them as [`own_rules_ok`] and [`target_rules_ok`]), the entry test, trains and trams (step 8).
#[derive(Clone, Copy, Debug)]
pub struct Checks {
    pub state_forbids: bool,
    pub lane_exists: bool,
    pub own_rules_ok: bool,
    pub target_rules_ok: bool,
    pub entry_ok: bool,
    /// A train or tram within 5 m ahead on the path.
    pub train_ahead: bool,
}

impl Default for Checks {
    fn default() -> Self {
        Checks { state_forbids: false, lane_exists: true, own_rules_ok: true, target_rules_ok: true, entry_ok: true, train_ahead: false }
    }
}

/// Score request.
#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub dir: i32,
    pub forced: bool,
    /// Extra lane-change length, m.
    pub p5: f32,
    /// Extra leader clearance, m.
    pub p6: f32,
}

/// D = 0.5 c^2 max(a, 0) + c v + (L - w48) / 2 + sd (23.2 step 1).
/// traffic-complete 23.2
pub fn d_margin(o: &Own) -> f32 {
    0.5 * CHANGE_TIME * CHANGE_TIME * o.a.max(0.0) + CHANGE_TIME * o.v + (o.length - o.w48) / 2.0 + o.safe_distance
}

/// The stretch handed to the rule checks (23.2 step 3): (start, end) on the lane.
/// traffic-complete 23.2
pub fn rule_stretch(o: &Own, r: &Request) -> (f32, f32) {
    let d = d_margin(o) + r.p5;
    let start = o.x - o.front - if r.forced { 0.0 } else { 10.0 };
    let end = o.rear + o.x + d + 10.0 + if r.forced { 0.0 } else { 2.0 * o.v };
    (start, end)
}

/// The lane-change score (23.2): -1.0 no, 0.0 blocked now, else a value in (0, 1].
/// traffic-complete 23.2
pub fn score(o: &Own, t: &Target, r: &Request, follower: Option<&Neighbor>, leader: Option<&Neighbor>, c: &Checks) -> f32 {
    let d = d_margin(o);
    let dp = d + r.p5;
    if c.state_forbids || r.p5 + o.rear + d + o.x >= o.piece_len || !c.lane_exists || !c.target_rules_ok || !c.own_rules_ok || !c.entry_ok {
        return -1.0;
    }
    let k = if r.dir > 0 { 1.1 } else { 1.0 };
    let vt = o.vmax.min(t.speed * k);
    let eng = |v: f32| a_eng(o.engine_power, o.mass, v);
    let brake = lerp(0.25, 0.10, o.safety) * o.deceleration_limit;
    let r1 = reach(d, o.v, vt, eng, brake);
    if r1.t <= 0.0 {
        return -1.0;
    }
    let r2 = reach(r.p5, r1.v_end, vt, eng, brake);
    let tt = r1.t + r2.t;
    let need_k = lerp(0.6, 2.0, o.safety);
    let mut s9 = 1.0f32;
    if let Some(f) = follower {
        if f.mp_owned {
            return -1.0;
        }
        let gf = f.gap - (o.front + o.rear);
        if gf < 0.0 {
            return 0.0;
        }
        let own_onc = o.lane_flags & ONCOMING != 0;
        let f_onc = f.lane_flags & ONCOMING != 0;
        if !own_onc && f_onc {
            return -1.0;
        }
        // traffic-complete 23.2 step 6, "Correction 12-10 (ocv-lc4)": the own side of the test is the vehicle's state word (bit 21 and nibble),
        // not the own lane's flags; those feed only the oncoming rule above. Proof rows: aidrive-lc-f, ocv-lc4-f.
        let w_onc = o.state_word & ONCOMING != 0;
        let bf = if f_onc == w_onc { nibble(f.lane_flags) == nibble(o.state_word) } else { nibble(f.lane_flags) != nibble(o.state_word) };
        let vf = if bf { -f.v } else { f.v };
        let af = if bf { -f.a.max(0.0) } else { f.a };
        let margin = 0.5 * af * tt * tt + vf * tt + gf - dp;
        if margin < 0.0 {
            return 0.0;
        }
        let need = need_k * r2.v_end;
        if need > 0.0 {
            s9 = (margin.min(gf) / need).clamp(0.0, 1.0);
        }
    }
    if let Some(l) = leader {
        if l.mp_owned {
            return -1.0;
        }
        let gl = l.gap - (o.front + o.rear + r.p6);
        if gl < 0.0 {
            return 0.0;
        }
        if o.lane_flags & ONCOMING == 0 && l.lane_flags & ONCOMING != 0 {
            return -1.0;
        }
        let tgt_onc = t.flags & ONCOMING != 0;
        let vl = if tgt_onc { -l.v } else { l.v };
        let al = if tgt_onc { -l.a.max(0.0) } else { l.a };
        let margin = dp - ((0.5 * al * tt * tt + vl * tt) - gl);
        if margin < 0.0 {
            return 0.0;
        }
        let need = need_k * vl.max(0.0);
        if r.forced {
            if need > 0.0 {
                s9 *= (margin / need).clamp(0.0, 1.0);
            }
        } else {
            if margin < need {
                return 0.0;
            }
            if need > 0.0 {
                s9 *= (gl / need).clamp(0.0, 1.0);
            }
        }
    }
    if c.train_ahead {
        return 0.0;
    }
    s9
}

/// The bar a score must reach to go: `s`, or `0.7 s` for a forced change (23.2 step 9, 24.5).
/// traffic-complete 24.5
pub fn bar(safety: f32, forced: bool) -> f32 {
    if forced { 0.7 * safety } else { safety }
}

// ---- rule checks (24.8, 24.9; oracle ocv-lc2 r88*, r89*) ----

/// One rule item on a lane.
#[derive(Clone, Copy, Debug)]
pub enum RuleItem {
    /// Property item, value 0 to 3 (24.8; the target-lane check ignores them).
    Property(u8),
    /// Junction occupancy: the object count, the sum of the counts on its second list, and whether this vehicle is in the participant list.
    Junction { objects: u32, second: u32, self_listed: bool },
    /// Gate item whose semaphore is a gate.
    Gate,
    /// Road block (24.9): the block query for this vehicle is nonzero.
    RoadBlock { blocks: bool },
}

/// A rule item with its span on the checked lane, in that lane's own coordinates.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    pub item: RuleItem,
    pub start: f32,
    pub end: f32,
}

impl Placed {
    /// Span of an item at `pos` with `extent` on a lane of length `lane_len`; `same_orientation` false flips it (24.8).
    pub fn new(item: RuleItem, pos: f32, extent: f32, lane_len: f32, same_orientation: bool) -> Placed {
        if same_orientation {
            Placed { item, start: pos, end: pos + extent }
        } else {
            Placed { item, start: lane_len - pos - extent, end: lane_len - pos }
        }
    }
    /// Overlaps the stretch (both ends inclusive).
    pub fn overlaps(&self, stretch: (f32, f32)) -> bool {
        self.start <= stretch.1 && stretch.0 <= self.end
    }
}

fn junction_ok(objects: u32, second: u32, self_listed: bool) -> bool {
    objects + second == 0 || (objects == 1 && self_listed)
}

/// Own-lane rule check (24.8). `lane_flags` is the own lane's flag word (index nibble = bits 4 to 7).
/// traffic-complete 24.8
pub fn own_rules_ok(items: &[Placed], stretch: (f32, f32), dir: i32, state_bit4: bool, state_bit9: bool, lane_flags: u32) -> bool {
    let mut allowed = false;
    for p in items.iter().filter(|p| p.overlaps(stretch)) {
        match p.item {
            RuleItem::Property(0) if !state_bit4 && dir < 0 => return false,
            RuleItem::Property(1) if !state_bit4 && dir > 0 => return false,
            RuleItem::Property(2) => allowed = true,
            RuleItem::Property(3) if dir < 0 => return false,
            RuleItem::Property(_) | RuleItem::RoadBlock { .. } => {}
            RuleItem::Junction { objects, second, self_listed } => {
                if !junction_ok(objects, second, self_listed) {
                    return false;
                }
            }
            RuleItem::Gate => return false,
        }
    }
    // leftmost lane of the road direction (lane INDEX nibble == 1), not oncoming, going left
    !(!allowed && !state_bit4 && !state_bit9 && nibble(lane_flags) == 1 && lane_flags & ONCOMING == 0 && dir < 0)
}

/// Target-lane rule check (24.9): no property or lane-index rules.
/// traffic-complete 24.9
pub fn target_rules_ok(items: &[Placed], stretch: (f32, f32)) -> bool {
    items.iter().filter(|p| p.overlaps(stretch)).all(|p| match p.item {
        RuleItem::RoadBlock { blocks } => !blocks,
        RuleItem::Junction { objects, second, self_listed } => junction_ok(objects, second, self_listed),
        RuleItem::Gate => false,
        RuleItem::Property(_) => true,
    })
}

// ---- target-lane search (24.2; sides settled 12-10, oracle ocv-lc2 srchA/srchB) ----

/// The two search methods. p is the distance from the lane start in the lane's own direction, so a larger p is AHEAD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Nearest vehicle AHEAD of `s`: candidate when `0 < p - s <= W`; an earlier list entry wins a tie.
    A,
    /// Nearest vehicle BEHIND `s`: candidate when `0 < s - p <= W`; a later list entry wins a tie.
    B,
}

/// Which method serves which role: the score's leader is A (ahead), its follower is B (behind) (24.2, 12-10 correction).
#[derive(Clone, Copy, Debug)]
pub struct SearchSides {
    pub follower: Method,
    pub leader: Method,
}

impl Default for SearchSides {
    fn default() -> Self {
        SearchSides { follower: Method::B, leader: Method::A }
    }
}

/// A vehicle on the searched lane.
#[derive(Clone, Copy, Debug)]
pub struct LaneVehicle {
    /// Stored position on the lane.
    pub pos: f32,
    /// The vehicle's own lane flag word has bit 21 set.
    pub oncoming: bool,
    /// Its stored rear-side and front-side extents.
    pub rear_ext: f32,
    pub front_ext: f32,
}

/// A lane for the search.
pub struct SearchLane<'a> {
    pub len: f32,
    pub vehicles: &'a [LaneVehicle],
}

/// One lane search (24.2). `mask` low 12 bits all zero returns None. The nearest candidate is chosen by smallest gap, then the
/// vehicle's extent `e` is taken and it is returned only when `gap - e < W` (strict); the result is `gap - e`.
/// `cont` is the continuation flag: `next(rem)` searches the next lane (A) or previous lane (B) with the remaining window `rem` and returns
/// (gap already reduced by the found vehicle's extent, that extent e); the extent is subtracted twice (24.2, ocv-lc3).
/// traffic-complete 24.2
pub fn search(lane: &SearchLane, method: Method, mask: u32, s: f32, w: f32, cont: bool, next: &mut dyn FnMut(f32) -> Option<(f32, f32)>) -> Option<f32> {
    if mask & 0xFFF == 0 {
        return None;
    }
    let mut best: Option<(f32, f32)> = None; // (gap, e)
    for v in lane.vehicles {
        let p = if v.oncoming { lane.len - v.pos } else { v.pos };
        let g = match method {
            Method::A => p - s,
            Method::B => s - p,
        };
        if g > 0.0 && g <= w {
            let e = match (method, v.oncoming) {
                (Method::A, false) => v.rear_ext,
                (Method::B, false) => -v.front_ext,
                (Method::A, true) => -v.front_ext,
                (Method::B, true) => v.rear_ext,
            };
            let take = match best {
                None => true,
                Some((b, _)) => if method == Method::A { g < b } else { g <= b },
            };
            if take {
                best = Some((g, e));
            }
        }
    }
    if let Some((g, e)) = best {
        return (g - e < w).then_some(g - e);
    }
    // Continue branch (ocv-lc3 contA/contB): only when this lane had NO vehicle in the window.
    // TODO LC-JUNC: junction occupants on the route path suppress the next-lane step (not tabled, no live path); not modeled.
    // TODO LC-NEXTLANE: the start value s' of the next-lane query is the closure's business (stubbed in the oracle).
    if !cont {
        return None;
    }
    let (rem, passed) = match method {
        Method::A => (w - (lane.len - s), lane.len - s),
        Method::B => (w - s, s),
    };
    if rem <= 0.0 {
        return None;
    }
    let (g2, e2) = next(rem)?;
    let total = passed + g2;
    // the winner's extent is taken a second time
    (total - e2 < w).then_some(total - e2)
}

/// Leader search (method A): start `x - F`, window `lane length - x - R + 150` (R negative, so the rear value is added back as written in 24.2).
/// traffic-complete 24.2
pub fn leader_window(o: &Own, target_len: f32) -> (f32, f32) {
    (o.x - o.front, target_len - o.x + o.rear + 150.0)
}

/// Follower search (method B): start `x + R`, window `x + 100`.
/// traffic-complete 24.2
pub fn follower_window(o: &Own) -> (f32, f32) {
    (o.x + o.rear, o.x + 100.0)
}

// ---- direction function and gate (24.4, 24.5) ----

/// traffic-complete 25 (the vehicle restriction word).
/// The vehicle's plan-flag word (25.2). Bits 38 to 45 are the restriction bits; the stock code clears them at the start of every
/// tick (see [`CLEAR_MASK`]) and the plan-event handler sets them again, so they live for one tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// traffic-complete 25.2, 25.3
pub struct Restrict(pub u64);

/// Bits cleared at the start of every vehicle tick (25.2).
pub const CLEAR_MASK: u64 = (1 << 20) | (1 << 21) | (1 << 25) | (1 << 27) | (1 << 29) | (1 << 30) | (1 << 31) | (1 << 34) | (1 << 37)
    | (1 << 38) | (1 << 39) | (1 << 40) | (1 << 41) | (1 << 43) | (1 << 44) | (1 << 45) | (1 << 46) | (1 << 47) | (1 << 48) | (1 << 49);

impl Restrict {
    /// Is bit `n` set.
    pub fn bit(&self, n: u32) -> bool {
        self.0 >> n & 1 != 0
    }
    /// The word after the per-tick clear (25.2).
    pub fn cleared(self) -> Restrict {
        Restrict(self.0 & !CLEAR_MASK)
    }
    /// A route task is created forced when bit 38 with 39 or 40, or bits 45 and 43 (25.5 rule 4).
    pub fn forced_route_task(&self) -> bool {
        (self.bit(38) && (self.bit(39) || self.bit(40))) || (self.bit(45) && self.bit(43))
    }
    /// Bit 44 forbids dir < 0 (left), bit 45 forbids dir > 0 (right) at the start gate.
    pub fn no_left(&self) -> bool {
        self.bit(44)
    }
    pub fn no_right(&self) -> bool {
        self.bit(45)
    }
}

/// Lane-change score entry (25.5 rule 1, 23.2 step 2): "no" when state bit 0 is set or exactly bit 38 of {state bit 4, 38, 39, 40} is set.
/// State bit 4 is never set in stock 1.62 (25.6 item 3).
/// traffic-complete 25.5, 25.6
pub fn state_forbids(state_bit0: bool, state_bit4: bool, plan: Restrict) -> bool {
    state_bit0 || (plan.bit(38) && !state_bit4 && !plan.bit(39) && !plan.bit(40))
}

/// One `property` rule event's effect on the plan word (25.4 items 1 to 7 for ids 0, 2, 3, 14, 16, 17, 25). `d` is the signed
/// distance to the event start, (p, q) the own lane's index and count nibbles, `oncoming` its bit 21.
/// Bit 20 (overtake) is carried in the same word.
/// traffic-complete 25.4
pub fn property_event(mut w: Restrict, id: u32, d: f32, p: u32, q: u32, oncoming: bool) -> Restrict {
    match id {
        0 if d < 0.0 => w.0 &= !(1 << 20),
        2 if p == 1 && !oncoming && d < 0.0 => w.0 |= 1 << 20,
        3 => w.0 |= 1 << 21,
        14 => w.0 |= 1 << 27,
        16 => w.0 |= 1 << 38,
        17 if p == q => w.0 |= 1 << 40,
        17 if p == 1 => w.0 |= 1 << 39,
        25 => w.0 |= 1 << 49,
        _ => {}
    }
    w
}

/// Junction-slot steps J5 and J6 (25.4) for the bits they set. `straight`: turn bits 1 and 2 clear; `other_bit0`: bit 0 of the turn word
/// (J5 stops when clear: returns None); `other_flag`: O's flag field nonzero; (po, qo) O's lane nibbles; (p, q) own; `m` the object mode;
/// `speed` own speed. Returns the new word, or None when the rule says "stop".
#[allow(clippy::too_many_arguments)]
/// traffic-complete 25.4
pub fn junction_event(mut w: Restrict, straight: bool, bit0: bool, other_flag: bool, po: u32, qo: u32, p: u32, q: u32, m: u32, speed: f32) -> Option<Restrict> {
    if straight {
        if !bit0 {
            return None;
        }
        if other_flag {
            w.0 |= 1 << 43;
        }
        if po == qo {
            w.0 |= 1 << 45;
        } else if po == 1 {
            w.0 |= 1 << 44;
        }
    } else if p == q {
        if speed > 0.0 {
            w.0 &= !(1 << 20);
            w.0 |= 1 << 30;
        }
        if m == 5 {
            w.0 |= 1 << 30;
            if w.bit(46) {
                // 25.4 J6: bit 46 already set: clear bits 20 and 40 and stop (bit 40 is not set again).
                w.0 &= !((1 << 20) | (1 << 40));
                return Some(w);
            }
        }
        w.0 |= 1 << 40;
    } else if p == 1 {
        w.0 |= 1 << 39;
    }
    Some(w)
}

/// A lane of a road item for the neighbor lookup (24.11 step 1): `index` 0 based, `side` the road's side bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneNo {
    pub index: u32,
    pub side: bool,
}

impl LaneNo {
    /// n = index + 1 on side 1, -(index + 1) on side 0.
    pub fn number(&self) -> i32 {
        let n = self.index as i32 + 1;
        if self.side { n } else { -n }
    }
}

/// What the neighbor lookup found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// A lane of the same travel direction: its position in the list.
    Same(usize),
    /// A lane of the other direction: stock hands out the road's "oncoming view" of it (flag bit 21 added).
    Oncoming(usize),
}

/// Neighbor-lane lookup by dir (24.11 steps 2 to 4). `lanes` is the road item's lane list in order, `own` the vehicle's lane in it,
/// `bit24` the lane flag word's bit 24 (reverses the outward step; its writer is unread, clear on every Barstow lane).
/// dir +1 moves one lane away from the center line, dir -1 one toward it; from the innermost lane dir -1 reaches the innermost lane
/// of the other direction. None when no lane carries the target number (a one-way road, a step past the outermost lane).
/// traffic-complete 24.11
pub fn neighbor(lanes: &[LaneNo], own: usize, dir: i32, bit24: bool) -> Option<Found> {
    let n = lanes.get(own)?.number();
    let mut u = n.signum();
    if bit24 {
        u = -u;
    }
    let mut t = n + u * dir;
    if t == 0 {
        t = u * dir;
    }
    let i = lanes.iter().position(|l| l.number() == t)?;
    Some(if lanes[i].side == lanes[own].side { Found::Same(i) } else { Found::Oncoming(i) })
}

/// Lane-usable test of the start gate (24.12). `p` and `q` are the lane's index and count nibbles, `bit20` its flag bit 20,
/// `plan` the vehicle's plan word, `patience` in [0, 1], `max_speed` in m/s. All comparisons strict.
/// traffic-complete 24.12
pub fn lane_usable(p: u32, q: u32, bit20: bool, plan: Restrict, patience: f32, trailer: bool, max_speed: f32) -> bool {
    if p == q {
        return true;
    }
    if p == 1 && (plan.bit(39) || plan.bit(44)) {
        return true;
    }
    let mut f = 1.0 - patience;
    if plan.bit(40) {
        f += 0.7;
    } else if plan.bit(45) {
        f += 0.7;
        if plan.bit(43) {
            f += 0.3;
        }
    }
    if bit20 {
        return !(trailer && p == 1) || f > 0.7;
    }
    if trailer {
        f > 1.0
    } else if p == 1 {
        if max_speed > 34.7222 {
            if q <= 2 { f > 0.75 } else { f > 0.95 }
        } else {
            f > 1.0
        }
    } else if max_speed > 34.7222 {
        true
    } else if p + 1 == q {
        f > 0.85
    } else {
        f > 1.0
    }
}

/// Class test of the target lane (24.13, same function as the next-lane test of 6.11a, no position): the lane's access mask must hold
/// the vehicle's class bit, and an attached trailer's class bit first; a player-kind object passes unless access bit 62 is set.
/// The result feeds `Checks::lane_exists` (false scores -1).
/// traffic-complete 24.13
pub fn class_ok(access: u64, class: u32, trailer_class: Option<u32>, player_kind: bool) -> bool {
    if player_kind {
        return access >> 62 & 1 == 0;
    }
    if let Some(t) = trailer_class
        && access >> t & 1 == 0
    {
        return false;
    }
    access >> class & 1 != 0
}

/// What the start gate needs after the score (24.5, order tabled 12-10 ocv-lc2 r5g, r5gl).
pub struct GateIn {
    pub dir: i32,
    pub score: f32,
    pub state_bit29: bool,
    pub speed: f32,
    /// The lane lookup found a lane on that side (checked for dir < 0; the lookup beyond the leftmost lane is untabled).
    pub lane_found: bool,
    pub target_usable: bool,
    pub own_usable: bool,
    /// Own lane has less than 400 m left (`lane length - x < 400`, strict).
    pub near_end: bool,
    /// The route test for the target lane, and (asked only when that fails) for the own lane: true = the route can use it.
    pub route_target: bool,
    pub route_own: bool,
    /// The vehicle has a route-next lane on the same road: the gate then needs only the score and the restriction bit (oracle ocv-lc2 dirRN).
    pub route_next: bool,
    /// The vehicle holds a route-next lane on the same road and it is NOT the target lane: the gate fails (oracle rows of 27.31, lc12_rule1_rows:
    /// a record on the own road item pointing at another lane blocks the plan-bit move, toward the oncoming view too).
    pub route_next_other: bool,
}

/// Gate(dir) (24.5). The caller computes `score` with forced = 0, p5 = 2.0, p6 = 2.0.
/// traffic-complete 24.5
pub fn gate(rs: &Restrict, g: &GateIn) -> bool {
    if g.dir == 0 {
        return true;
    }
    if (rs.no_right() && g.dir > 0) || (rs.no_left() && g.dir < 0) {
        return false;
    }
    // 24.5: the neighbor lane on that side must exist, for both directions.
    if !g.lane_found {
        return false;
    }
    if g.score < 0.0 {
        return false;
    }
    if !(g.score > 0.1 || (!g.state_bit29 && g.speed >= 2.0)) {
        return false;
    }
    if g.route_next_other {
        return false;
    }
    if g.route_next {
        return true;
    }
    if g.target_usable {
        // the route tests are only asked within 400 m of the lane end; the own lane only when the target lane fails
        !g.near_end || g.route_target || !g.route_own
    } else if g.own_usable {
        false
    } else {
        g.dir > 0
    }
}

/// Inputs of the direction function (24.4). `gate` answers Gate(dir) for -1 or +1.
pub struct DirIn {
    pub state_low5: bool,
    pub state_bit8: bool,
    pub lane_flags: u32,
    pub restrict: Restrict,
    /// Route lane rule applies (route flag bit 20 clear, or lane >= 500 m long with >= 100 m left).
    pub route_lane_applies: bool,
    /// Route next lane on the same road: (lane length - x, target lane index - own lane index).
    pub route_next: Option<(f32, i32)>,
    /// A route record lane is held on any road item (27.12 rule 2): keep right needs the record empty.
    pub record_any: bool,
    pub speed: f32,
    pub age: f32,
    pub pref_nibbles_differ: bool,
    pub route_no_obstruction: bool,
    /// State bits 0 to 4 and 8 clear (for the oncoming-lane return).
    pub state_free: bool,
}

/// Diagnostic reason tags: which rule of 24.4 (or which task) started a lane change; trace output only.
pub const WHY_OTHER: u8 = 0;
pub const WHY_KEEP_RIGHT: u8 = 1;
pub const WHY_ROUTE: u8 = 2;
pub const WHY_JOIN: u8 = 3;
pub const WHY_PAIR: u8 = 4;
pub const WHY_ONCOMING: u8 = 5;

/// traffic-complete 24.4
pub fn direction(d: &DirIn, gate: &mut dyn FnMut(i32) -> bool) -> i32 {
    direction_why(d, gate).0
}

/// [`direction`] and the rule that answered (`WHY_*`).
pub fn direction_why(d: &DirIn, gate: &mut dyn FnMut(i32) -> bool) -> (i32, u8) {
    if d.state_low5 || d.state_bit8 {
        return (0, WHY_OTHER);
    }
    let rs = &d.restrict;
    if d.lane_flags & ONCOMING == 0 {
        // 25.5 rule 2 a to c. When a holds but its gate fails, b and c are skipped (the "else if" chain) and the route rules run: stated reading.
        // Oracle rows (27.31, lc12_plan_rows): a rule whose gate fails does NOT end the chain; the next rule is tried (bits 38 + 39 + 40 with
        // bit 44 set: a's gate(-1) fails on bit 44 and b still returns +1).
        if rs.bit(40) && (rs.bit(38) || rs.bit(41)) && gate(-1) {
            return (-1, WHY_JOIN);
        }
        if rs.bit(39) && (rs.bit(38) || rs.bit(41)) && gate(1) {
            return (1, WHY_JOIN);
        }
        if rs.bit(43) && rs.bit(45) && gate(-1) {
            return (-1, WHY_PAIR);
        }
        if d.route_lane_applies {
            if let Some((remaining, delta)) = d.route_next {
                if remaining >= 400.0 || delta == 0 {
                    return (0, WHY_OTHER);
                }
                let step = delta.signum();
                return (if gate(step) { step } else { 0 }, WHY_ROUTE);
            }
            // 27.12 rules 1-2: keep right sits inside the applicability test and needs the record empty.
            if !d.record_any && d.route_next.is_none() && d.speed >= 5.5556 && d.age >= 2.5 && d.pref_nibbles_differ && d.route_no_obstruction && gate(1) {
                return (1, WHY_KEEP_RIGHT);
            }
        }
        (0, WHY_OTHER)
    } else if d.state_free {
        (1, WHY_ONCOMING)
    } else {
        (0, WHY_OTHER)
    }
}

// ---- tasks (24.5 to 24.7) ----

/// Task states of the child lane-change task (type 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Waiting for the gap (state 2).
    Wait,
    /// Start: curve built (state 4).
    Start,
    /// Moving over (state 5).
    Moving,
    /// On the target lane, finishing (state 6).
    Finishing,
    /// Return entry (102), driving back (103), on the original lane (104).
    Return,
    Back,
    OnOriginal,
    Done,
    Failed,
    Aborted,
}

impl State {
    /// The stock state number.
    pub fn number(self) -> u32 {
        match self {
            State::Wait => 2,
            State::Start => 4,
            State::Moving => 5,
            State::Finishing => 6,
            State::Return => 102,
            State::Back => 103,
            State::OnOriginal => 104,
            State::Done => 100,
            State::Failed => 101,
            State::Aborted => 106,
        }
    }
    pub fn terminal(self) -> bool {
        matches!(self, State::Done | State::Failed | State::Aborted)
    }
}

/// Curve and reservation lengths (24.6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Execution {
    pub x0: f32,
    pub length: f32,
    pub curve_end: f32,
    pub reservation: f32,
}

/// `front_vehicle` is (rear extent, length) of a vehicle in front in the own lane.
/// traffic-complete 24.6
pub fn execution(x: f32, v: f32, front_vehicle: Option<(f32, f32)>) -> Execution {
    let x0 = x + 0.3;
    let length = (v * CHANGE_TIME).max(10.0);
    let mut reservation = (0.8 * length).max(10.0);
    if let Some((rear, len)) = front_vehicle {
        reservation += rear + len;
    }
    Execution { x0, length, curve_end: x0 + length, reservation }
}

/// Return curve length (24.7): half the width margin plus extra plus `v x 2.5`.
/// traffic-complete 24.7
pub fn return_curve_length(width_margin: f32, extra: f32, v: f32) -> f32 {
    width_margin / 2.0 + extra + v * CHANGE_TIME
}

/// Per-tick inputs of the child task.
#[derive(Clone, Copy, Debug, Default)]
pub struct ChildIn {
    pub dt: f32,
    /// Score with forced = task flag, p5 = 2, p6 = 2 (state Wait); also used for the return check (forced 1, p5 = p6 = 0) in `Return`.
    pub score: f32,
    pub safety: f32,
    /// Building the curve and reservations succeeded (state Start).
    pub curve_built: bool,
    /// Reference point is on the target lane (state Moving).
    pub on_target: bool,
    /// Left the target-lane membership and not in the reservation list (state Finishing).
    pub left_target: bool,
    /// The return curve reached the original lane (states Back, OnOriginal).
    pub back_on_original: bool,
    /// The vehicle's age in seconds: the "manoeuvre timer" of 24.5 (25.6 item 2: never reset).
    pub age: f32,
}

/// Child lane-change task (type 1).
#[derive(Clone, Copy, Debug)]
/// traffic-complete 24.7
pub struct ChangeTask {
    pub state: State,
    pub dir: i32,
    pub forced: bool,
}

impl ChangeTask {
    pub fn new(dir: i32, forced: bool) -> Self {
        ChangeTask { state: State::Wait, dir, forced }
    }

    /// Abort entry (24.7).
    pub fn abort(&mut self) {
        if !self.state.terminal() {
            self.state = State::Return;
        }
    }

    pub fn tick(&mut self, i: &ChildIn) {
        match self.state {
            State::Wait => {
                if i.age < 1.0 {
                    return;
                }
                if i.score < 0.0 {
                    self.abort();
                } else if i.score >= bar(i.safety, self.forced) {
                    self.state = State::Start;
                }
            }
            State::Start => {
                self.state = if i.curve_built { State::Moving } else { State::Failed };
            }
            State::Moving => {
                if i.on_target {
                    self.state = State::Finishing;
                }
            }
            State::Finishing => {
                if i.left_target {
                    self.state = State::Done;
                }
            }
            State::Return => {
                // Return check: score (forced 1, p5 = p6 = 0) > 0 builds the return curve; <= 0 ends the task at once.
                self.state = if i.score > 0.0 { State::Back } else { State::Aborted };
            }
            State::Back => {
                if i.back_on_original {
                    self.state = State::OnOriginal;
                }
            }
            State::OnOriginal => self.state = State::Aborted,
            State::Done | State::Failed | State::Aborted => {}
        }
    }
}

/// Route lane-change task (type 5, state 2).
#[derive(Clone, Copy, Debug, PartialEq)]
/// traffic-complete 24.3
pub struct RouteTask {
    pub dir: i32,
    pub patience: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteOut {
    /// Keep waiting.
    Wait,
    /// Task ends (direction changed, or score < 0).
    Ended,
    /// Patience ran out: ends with failure state.
    Failed,
    /// Start the child task (type 1, dir, not forced).
    StartChild,
}

/// Per-tick inputs of the route task.
#[derive(Clone, Copy, Debug)]
pub struct RouteIn {
    pub dt: f32,
    /// Direction function's current answer.
    pub dir_now: i32,
    /// Score with forced = 0, p5 = 0, p6 = 0.
    pub score: f32,
    pub safety: f32,
    /// Time-to-close to the target-lane LEADER found by search A (21.3 helper) computed with [`ttc_own`] values; None when none (ocv-lc3 ttc).
    pub leader_close: Option<f32>,
    /// The own lane is oncoming: never waits.
    pub own_oncoming: bool,
    pub towing: bool,
}

pub const PATIENCE: f32 = 5.0;

/// Own speed and acceleration as the time-to-close helper takes them: acceleration >= 0, speed >= 5 (leader values stay unclamped).
pub fn ttc_own(v: f32, a: f32) -> (f32, f32) {
    (v.max(5.0), a.max(0.0))
}

impl RouteTask {
    pub fn new(dir: i32) -> Self {
        RouteTask { dir, patience: PATIENCE }
    }

    pub fn tick(&mut self, i: &RouteIn) -> RouteOut {
        self.patience -= i.dt;
        if i.dir_now != self.dir || i.score < 0.0 {
            return RouteOut::Ended;
        }
        if i.score > i.safety {
            let limit = if i.towing { 4.0 } else { 10.0 };
            let closing = !i.own_oncoming && i.leader_close.is_some_and(|t| (0.0..=limit).contains(&t));
            if !closing {
                self.patience = PATIENCE - i.dt;
                return RouteOut::StartChild;
            }
        }
        if self.patience <= 0.0 { RouteOut::Failed } else { RouteOut::Wait }
    }
}

/// Plan-word bits of a `lane_join` event and a merge object (25.4 id 17, J2; traffic-complete 27.8): `join` = a `lane_join`
/// event is in the active list, `merge` = (mode, slots of the object that have a participant) of a slot ahead (d > 0).
/// traffic-complete 27.8
pub fn join_bits(p: u8, q: u8, join: bool, merge: Option<(u32, u32)>) -> Restrict {
    let mut w = 0u64;
    if join {
        if p == q {
            w |= 1 << 40;
        } else if p == 1 {
            w |= 1 << 39;
        }
    }
    if merge.is_some_and(|(mode, occupied)| matches!(mode, 4 | 5) && occupied >= 2) {
        w |= 1 << 41;
    }
    Restrict(w)
}

/// Registration horizon of a STOP-LINE item, 2p + 3 m (27.34 item 2, re-assigned by 27.67 item 3: the helper belongs to the stop-line
/// class, not to slot items; kept for the oracle rows).
/// traffic-complete 27.34
pub fn slot_register_horizon(p: f32) -> f32 {
    2.0 * p + 3.0
}

/// Longest slot horizon: the constant of modes 4 and 5 (27.67 item 3). Look-ahead of every slot scan.
pub const SLOT_HORIZON_MAX: f32 = 500.0;

/// Horizon H of a slot item (27.67 item 3): the conflict object's mode 4 or 5 gives 500 m, every other mode 0.25 v^2 + 50 m (v = the vehicle's
/// speed, m/s).
/// traffic-complete 27.67
pub fn slot_horizon(mode: u32, v: f32) -> f32 {
    if matches!(mode, 4 | 5) { SLOT_HORIZON_MAX } else { 0.25 * v * v + 50.0 }
}

/// A vehicle at path distance `d` from a slot item's start is registered (the slot event is active, flag 27) while d is below the horizon;
/// a vehicle inside the item (d <= 0) stays until the caller drops the passed item (27.67 items 2 and 8).
/// traffic-complete 27.67
pub fn slot_registered(d: f32, mode: u32, v: f32) -> bool {
    d < slot_horizon(mode, v)
}

/// The registration method accepts every call; the entry state is "approaching" when d > 0, else "inside" (27.34 item 3).
/// traffic-complete 27.34
pub fn slot_entry_approaching(d: f32) -> bool {
    d > 0.0
}

/// One conflict-slot plan event as the plan-word handler sees it (25.4 J1 to J7, corrected by 27.31 item 2).
#[derive(Clone, Copy, Debug, Default)]
pub struct SlotEvent {
    /// Participants registered on the event's conflict object.
    pub participants: u32,
    /// The event is the first contested slot event on the plan list (no earlier contested slot event).
    pub first_contested: bool,
    /// Object mode (0 to 6).
    pub mode: u32,
    /// Signed distance to the event start (> 0 ahead).
    pub d: f32,
    /// The participants that answer yes to "contested": own, other.
    pub own_yes: bool,
    pub other_yes: bool,
    /// Lane nibbles (P, Q) of the own lane and of the other participant's lane.
    pub own: (u32, u32),
    pub other: (u32, u32),
    /// Turn word of the plan entry: bit 0 straight, bits 1 and 2 the turn kinds.
    pub turn_word: u32,
    /// Vehicles registered on the other participant's slot that still approach its start (RT-JOIN-FLAG).
    pub other_count: u32,
    /// The other participant's slot item answers "active".
    pub other_active: bool,
    pub speed: f32,
}

/// J4 to J6 of one conflict-slot event: bits 43 to 45 (straight), 39, 40, 30, 20, 46 (turning). Runs only when the own lane has Q >= 2, the
/// object has exactly two participants, this is the first contested slot event of the plan list, the other participant is active, the
/// mode is 4 or 5 and d > 0 (27.31 item 2).
/// traffic-complete 25.4, 27.31
pub fn slot_junction(w: Restrict, e: &SlotEvent) -> Restrict {
    let (p, q) = e.own;
    if q >= 2 && e.participants == 2 && e.own_yes && e.other_yes && e.first_contested && e.other_active && matches!(e.mode, 4 | 5) && e.d > 0.0 {
        let straight = e.turn_word & 6 == 0;
        if let Some(n) = junction_event(w, straight, e.turn_word & 1 != 0, e.other_count > 0, e.other.0, e.other.1, p, q, e.mode, e.speed) {
            return n;
        }
    }
    w
}

/// The plan-word effect of one conflict-slot event: J2 (bit 41), J4/J5 (bits 43 to 45), J6 (bits 39, 40, 30, 20, 46) and J7.
/// 27.31 item 2: J5 sets bits only when this is the first contested slot event and the object has exactly two participants.
/// traffic-complete 25.4, 27.31
pub fn slot_event(w: Restrict, e: &SlotEvent) -> Restrict {
    let mut w = w;
    let yes = if e.participants >= 2 { u32::from(e.own_yes) + u32::from(e.other_yes) + (e.participants - 2) } else { u32::from(e.own_yes) };
    if e.d > 0.0 && matches!(e.mode, 4 | 5) && yes >= 2 {
        w.0 |= 1 << 41;
    }
    w = slot_junction(w, e);
    if e.d < 0.0 {
        w.0 &= !(1 << 20);
        if w.bit(39) || w.bit(40) {
            w.0 &= !((1 << 39) | (1 << 40));
        }
    }
    w
}

// ---- overtake start and the same-direction overtake task (traffic-complete 27.5, traffic.md 9, 12.2, 18.14.1) ----

/// Full held-up timer, lerp(1, 4, patience) seconds (12.2).
pub fn held_full(patience: f32) -> f32 {
    1.0 + 3.0 * patience
}

/// One update of the held-up timer (12.2, 27.5). `leader_f` is the leader's drain rate f (18.14.1) when the vehicle has a held-up
/// leader record, `ts` the speed target after following, `v_free` the target with no leader. Returns the new timer and whether an
/// overtake task (type 3) opens; the timer refills to full when it does.
/// traffic-complete 27.5
pub fn held_timer(t: f32, leader_f: Option<f32>, ts: f32, v_free: f32, patience: f32, dt: f32) -> (f32, bool) {
    let full = held_full(patience);
    let k = 1.0 - 0.4 * patience;
    match leader_f {
        Some(f) if ts < k * v_free => {
            let t = t - f * dt;
            if t <= 0.0 { (full, true) } else { (t, false) }
        }
        _ => ((t + dt).min(full), false),
    }
}

/// Speed factor of the overtake score (traffic.md 9): clamp(0.2 (v_desired - v_lead), 0, 1).
pub fn overtake_speed_factor(v_desired: f32, v_lead: f32) -> f32 {
    (0.2 * (v_desired - v_lead)).clamp(0.0, 1.0)
}

/// Inputs of the held-up task's pull-out gate (task state 2, 27.31 item 3).
#[derive(Clone, Copy, Debug)]
pub struct PullOutIn {
    /// The leader is the vehicle's own route-record object (second branch, child type 2).
    pub same_object: bool,
    /// Drain rate of the leader record (18.14.1); the gate needs > 0.
    pub lead_rate: f32,
    pub plan_bit0: bool,
    pub plan_bit29: bool,
    /// Leader side word: the direction the child lane change takes; 0 = none.
    pub lead_side: i32,
    /// Vehicle type scalar; the gate needs < 0.
    pub type_scalar: f32,
    /// Own lane number P (1 = leftmost); the other-object branch needs P >= 2.
    pub lane_p: u32,
    /// Lane-change score (forced 0) toward the leader side, and the own score of the same-object branch.
    pub score: f32,
    pub same_object_score: f32,
}

/// The child lane-change task the pull-out gate creates: (type, direction), or None. There is no test of leader speed, distance,
/// lane flag bit 20 or lane count (27.31 item 3).
/// traffic-complete 27.31
pub fn pullout_child(i: &PullOutIn) -> Option<(u8, i32)> {
    if !(i.lead_rate > 0.0 && !i.plan_bit0 && !i.plan_bit29 && i.lead_side != 0 && i.type_scalar < 0.0) {
        return None;
    }
    if i.same_object {
        return (i.same_object_score >= 0.0).then_some((2, 0));
    }
    (i.lane_p >= 2 && i.score >= 0.0).then_some((1, i.lead_side))
}

/// States of the overtake task on a same-direction left lane (traffic.md 9); the timers are seconds left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Overtake {
    Wait,
    Signal(f32),
    PullOut(f32),
    Pass(f32),
    Return,
}

/// Per-tick inputs of the overtake task.
#[derive(Clone, Copy, Debug, Default)]
pub struct OvertakeIn {
    pub dt: f32,
    /// check(left) x speed factor.
    pub score: f32,
    pub safety: f32,
    /// The stock pull-out gate (`pullout_child`, 27.31 item 3) lets the lane-change child start. It replaces the old "score >= safety"
    /// test of the Signal state: stock has no test of leader speed or distance there, only the gate's own conditions.
    pub pull_gate: bool,
    pub speed: f32,
    /// Time to close the gap to the leader, when it closes.
    pub close: Option<f32>,
    /// The pull-out has put the vehicle on the left lane.
    pub on_left: bool,
    /// A lane-change child task is still running.
    pub child_running: bool,
    /// The own rear is 2 m past the leader's front.
    pub passed: bool,
    /// Leader speed minus own speed.
    pub leader_gain: f32,
    /// The vehicle is no longer held up (the 12.2 refill condition). Declared stub: the stock exit of Wait is unread (traffic.md 9
    /// gives only "the score stays >= 0 and the leader keeps moving"), so Wait ends once the held-up condition clears.
    pub held_cleared: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OvertakeOut {
    Keep,
    /// Start the lane change left (not forced).
    PullOut,
    /// Start the forced lane change back right.
    Return,
    End,
}

/// ai_overtake_time: wait until the gap closes within this many seconds.
pub const OVERTAKE_TIME: f32 = 3.0;

impl Overtake {
    /// traffic.md 9
    pub fn tick(&mut self, i: &OvertakeIn) -> OvertakeOut {
        match *self {
            Overtake::Wait => {
                if i.score < 0.0 || i.held_cleared {
                    return OvertakeOut::End;
                }
                if i.close.is_some_and(|t| (0.0..=OVERTAKE_TIME).contains(&t)) {
                    *self = Overtake::Signal(if i.speed <= 3.0 { 10.0 } else { 5.0 });
                }
                OvertakeOut::Keep
            }
            Overtake::Signal(t) => {
                let t = t - i.dt;
                if t <= 0.0 {
                    return OvertakeOut::End;
                }
                if i.pull_gate {
                    *self = Overtake::PullOut(6.0);
                    return OvertakeOut::PullOut;
                }
                *self = Overtake::Signal(t);
                OvertakeOut::Keep
            }
            Overtake::PullOut(t) => {
                let t = t - i.dt;
                if i.on_left && !i.child_running {
                    *self = Overtake::Pass(10.0);
                    return OvertakeOut::Keep;
                }
                if t <= 0.0 || !i.child_running {
                    return OvertakeOut::End;
                }
                *self = Overtake::PullOut(t);
                OvertakeOut::Keep
            }
            Overtake::Pass(t) => {
                let t = t - i.dt;
                if i.leader_gain > 2.5 {
                    return OvertakeOut::End;
                }
                if i.passed || t <= 0.0 {
                    *self = Overtake::Return;
                    return OvertakeOut::Return;
                }
                *self = Overtake::Pass(t);
                OvertakeOut::Keep
            }
            Overtake::Return => {
                if i.child_running { OvertakeOut::Keep } else { OvertakeOut::End }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lane_join_and_merge_bits_and_the_move_left_27_8() {
        // Item 1: lane_join sets 40 on the rightmost lane, 39 on the leftmost of several, nothing in the middle.
        for (p, q, want) in [(1, 1, 40), (2, 2, 40), (3, 3, 40), (1, 2, 39), (1, 3, 39)] {
            assert!(join_bits(p, q, true, None).bit(want), "P {p} Q {q}");
        }
        assert_eq!(join_bits(2, 3, true, None).0, 0);
        assert_eq!(join_bits(3, 3, false, None).0, 0);
        // Item 2: bit 41 needs mode 4 or 5 and two occupied slots.
        assert!(join_bits(3, 3, false, Some((4, 2))).bit(41));
        assert!(join_bits(3, 3, false, Some((5, 3))).bit(41));
        assert!(!join_bits(3, 3, false, Some((4, 1))).bit(41), "one occupied merge curve is not enough");
        assert!(!join_bits(3, 3, false, Some((3, 2))).bit(41));
        // Item 3: 40 with 41 returns -1 when the gate passes for -1; 40 alone does not.
        let d = |rs: Restrict| DirIn {
            state_low5: false, state_bit8: false, lane_flags: 0, restrict: rs, route_lane_applies: true, route_next: None, record_any: false, speed: 20.0, age: 20.0,
            pref_nibbles_differ: false, route_no_obstruction: true, state_free: false,
        };
        assert_eq!(direction(&d(join_bits(3, 3, true, Some((4, 2)))), &mut |_| true), -1);
        assert_eq!(direction(&d(join_bits(3, 3, true, Some((4, 2)))), &mut |dir| dir > 0), 0, "gate fails for -1");
        assert_eq!(direction(&d(join_bits(3, 3, true, Some((4, 1)))), &mut |_| true), 0);
        // Not forced: no bit 38 (25.5 rule 4).
        assert!(!join_bits(3, 3, true, Some((4, 2))).forced_route_task());
    }

    #[test]
    fn held_timer_drains_by_the_leader_rate_and_refills_to_lerp_1_4_27_5() {
        // p 0.5: full 2.5 s, k 0.8. Held (ts 5 < 0.8 x 10): drains by f dt.
        assert_eq!(held_timer(2.5, Some(1.0), 5.0, 10.0, 0.5, 0.1), (2.4, false));
        assert!((held_timer(2.5, Some(0.3), 5.0, 10.0, 0.5, 0.1).0 - 2.47).abs() < 1e-6);
        assert_eq!(held_timer(2.5, Some(0.0), 5.0, 10.0, 0.5, 0.1), (2.5, false), "leader itself held up: f 0");
        assert_eq!(held_timer(0.05, Some(1.0), 5.0, 10.0, 0.5, 0.1), (2.5, true), "runs out: opens and refills");
        // Not held: target at or above k x v_free, or no leader record: refill by dt up to full.
        assert_eq!(held_timer(1.0, Some(1.0), 8.0, 10.0, 0.5, 0.1), (1.1, false));
        assert_eq!(held_timer(2.45, None, 5.0, 10.0, 0.5, 0.1), (2.5, false));
    }

    #[test]
    fn overtake_task_waits_signals_pulls_out_passes_and_returns_9() {
        let base = OvertakeIn { dt: 0.1, score: 1.0, safety: 0.5, pull_gate: true, speed: 10.0, close: Some(5.0), ..OvertakeIn::default() };
        let mut t = Overtake::Wait;
        assert_eq!(t.tick(&base), OvertakeOut::Keep);
        assert_eq!(t, Overtake::Wait, "gap closes in more than 3 s");
        assert_eq!(t.tick(&OvertakeIn { close: Some(2.0), ..base }), OvertakeOut::Keep);
        assert_eq!(t, Overtake::Signal(5.0));
        assert_eq!(t.tick(&OvertakeIn { pull_gate: false, ..base }), OvertakeOut::Keep, "pull-out gate closed");
        assert_eq!(t.tick(&base), OvertakeOut::PullOut);
        assert_eq!(t.tick(&OvertakeIn { child_running: true, ..base }), OvertakeOut::Keep);
        assert_eq!(t.tick(&OvertakeIn { on_left: true, ..base }), OvertakeOut::Keep);
        assert_eq!(t, Overtake::Pass(10.0));
        assert_eq!(t.tick(&OvertakeIn { passed: true, ..base }), OvertakeOut::Return);
        assert_eq!(t.tick(&OvertakeIn { child_running: true, ..base }), OvertakeOut::Keep);
        assert_eq!(t.tick(&base), OvertakeOut::End);
        // Signal gives up on its timer (10 s at 3 m/s or less), not on a stopped leader.
        let mut s = Overtake::Signal(1.0);
        // 27.29: a stopped leader (speed 0) does not end the signal state; only the timer does.
        let sig = OvertakeIn { safety: 0.5, speed: 2.0, dt: 0.1, ..base };
        assert_eq!(s.tick(&OvertakeIn { pull_gate: false, ..sig }), OvertakeOut::Keep, "stopped leader, gate closed: still signalling");
        let mut s = Overtake::Signal(0.05);
        assert_eq!(s.tick(&OvertakeIn { pull_gate: false, ..sig }), OvertakeOut::End, "signal timer expired");
        let mut w = Overtake::Wait;
        w.tick(&OvertakeIn { close: Some(1.0), speed: 3.0, ..base });
        assert_eq!(w, Overtake::Signal(10.0));
        // Wait ends when the held-up condition clears (declared stub, traffic-c11); it goes on while held.
        let mut w = Overtake::Wait;
        assert_eq!(w.tick(&base), OvertakeOut::Keep);
        assert_eq!(w.tick(&OvertakeIn { held_cleared: true, ..base }), OvertakeOut::End);
        // Pass aborts when the leader speeds up by more than 2.5 m/s relative.
        let mut p = Overtake::Pass(5.0);
        assert_eq!(p.tick(&OvertakeIn { leader_gain: 3.0, ..base }), OvertakeOut::End);
    }

    /// Oracle rows (numbers only; every 400th of the 49152-row tables, every 8th of the 256-row ones).
    const ROWS: &str = include_str!("lane_change_rows.tsv");
    /// Class split of 21.7: car 9.0 (the tables' engine seed carries no separate value).
    const DECEL: f32 = 9.0;

    fn run_row(tab: &str, c: &[f32], ow: u32) -> f32 {
        // columns (after the tab name): v a x rr ff dir forced p5 p6 s ls vmax plen llen len w48 sd vf af gf fl vl al gl ll lf of pw mass score
        let own = Own {
            v: c[0], a: c[1], x: c[2], rear: -c[3], front: c[4], length: c[14], w48: c[15], safe_distance: c[16], deceleration_limit: DECEL,
            vmax: c[11], safety: c[9], engine_power: c[27], mass: c[28], lane_flags: c[26] as u32, state_word: ow, piece_len: c[12],
        };
        let tgt = Target { flags: c[25] as u32, speed: c[10] };
        let req = Request { dir: c[5] as i32, forced: c[6] != 0.0, p5: c[7], p6: c[8] };
        let f = Neighbor { v: c[17], a: c[18], gap: c[19], lane_flags: c[20] as u32, mp_owned: false };
        let l = Neighbor { v: c[21], a: c[22], gap: c[23], lane_flags: c[24] as u32, mp_owned: false };
        let has_f = matches!(tab, "f" | "l" | "nol" | "lc4");
        let has_l = matches!(tab, "f" | "l" | "nof" | "lc4");
        score(&own, &tgt, &req, has_f.then_some(&f), has_l.then_some(&l), &Checks::default())
    }

    fn check(text: &str) -> (usize, Vec<String>) {
        let mut n = 0;
        let mut bad = Vec::new();
        for line in text.lines().skip(1) {
            let mut it = line.split('\t');
            let tab = it.next().unwrap();
            let mut c: Vec<f32> = it.map(|s| s.parse().unwrap_or(f32::NAN)).collect();
            // ocv-lc4-f carries the own state word as a column after `of`
            let ow = if tab == "lc4" { c.remove(27) as u32 } else { 0 };
            let want = c[29];
            let got = run_row(tab, &c, ow);
            n += 1;
            if (got - want).abs() > 2e-4 {
                bad.push(format!("{tab} {line}: got {got}"));
            }
        }
        (n, bad)
    }

    #[test]
    fn oracle_sample_rows_match() {
        let (n, bad) = check(ROWS);
        assert!(n > 300);
        assert!(bad.is_empty(), "{} of {n} differ, first: {:?}", bad.len(), bad.first());
    }

    #[test]
    fn oracle_branches_all_reached_in_the_sample() {
        let mut seen = [false; 3];
        for line in ROWS.lines().skip(1) {
            let s: f32 = line.split('\t').nth(30).unwrap().parse().unwrap();
            seen[if s < 0.0 { 0 } else if s == 0.0 { 1 } else { 2 }] = true;
        }
        assert_eq!(seen, [true; 3]);
    }

    /// Full proof tables when `OTS_LC_PROOF` names the oracle proof directory (not in the repo); skipped otherwise.
    #[test]
    fn oracle_full_tables_when_available() {
        let Ok(dir) = std::env::var("OTS_LC_PROOF") else { return };
        for tab in ["f", "l", "nof", "nol", "non", "lc4"] {
            let name = if tab == "lc4" { "ocv-lc4-f".to_string() } else { format!("aidrive-lc-{tab}") };
            let text = std::fs::read_to_string(format!("{dir}/{name}.tsv")).unwrap();
            let fixed: String = text.lines().map(|l| format!("{tab}\t{l}\n")).collect();
            let (n, bad) = check(&fixed);
            assert!(bad.is_empty(), "{tab}: {} of {n} differ, first: {:?}", bad.len(), bad.first());
        }
    }

    fn own() -> Own {
        Own { v: 10.0, a: 0.0, x: 100.0, rear: 0.0, front: 0.0, length: 4.6, w48: 0.0, safe_distance: 0.6, deceleration_limit: 9.0, vmax: 40.0, safety: 0.5, engine_power: 330.0, mass: 10500.0, lane_flags: 0, state_word: 0, piece_len: 500.0 }
    }

    #[test]
    fn reach_cases_of_21_5() {
        // traffic-complete 21.5
        let e = |_| 2.5;
        assert_eq!(reach(-1.0, 3.0, 10.0, e, 1.0), Reach { t: 0.0, v_end: 3.0 });
        assert_eq!(reach(20.0, 10.0, 10.0, e, 1.0), Reach { t: 2.0, v_end: 10.0 });
        assert_eq!(reach(20.0, 0.0, 0.0, e, 1.0).t, f32::MAX);
        // goal reached: t1 = 4 s, d1 = 20 m; 60 m: 4 + 40/10
        let r = reach(60.0, 0.0, 10.0, e, 1.0);
        assert!((r.t - 8.0).abs() < 1e-4 && r.v_end == 10.0);
        // goal not reached
        let r = reach(5.0, 0.0, 10.0, e, 1.0);
        assert!((r.t - (2.0f32 * 2.5 * 5.0).sqrt() / 2.5).abs() < 1e-4);
        assert!(r.v_end < 10.0);
        // braking uses -brake
        let r = reach(400.0, 20.0, 10.0, e, 2.0);
        assert!((r.t - (5.0 + (400.0 - 75.0) / 10.0)).abs() < 1e-3);
    }

    #[test]
    fn a_eng_example() {
        // traffic-complete 22.2
        assert!((a_eng(330.0, 10500.0, 10.0) - 2.2).abs() < 1e-6);
    }

    #[test]
    fn score_minus_one_causes() {
        // traffic-complete 23.1, 23.2
        let t = Target { flags: 0, speed: 25.0 };
        let r = Request { dir: 1, forced: false, p5: 0.0, p6: 0.0 };
        assert_eq!(score(&own(), &t, &r, None, None, &Checks::default()), 1.0);
        for c in [
            Checks { state_forbids: true, ..Checks::default() },
            Checks { lane_exists: false, ..Checks::default() },
            Checks { own_rules_ok: false, ..Checks::default() },
            Checks { target_rules_ok: false, ..Checks::default() },
            Checks { entry_ok: false, ..Checks::default() },
        ] {
            assert_eq!(score(&own(), &t, &r, None, None, &c), -1.0);
        }
        let short = Own { piece_len: 110.0, ..own() };
        assert_eq!(score(&short, &t, &r, None, None, &Checks::default()), -1.0);
        assert_eq!(score(&own(), &t, &r, None, None, &Checks { train_ahead: true, ..Checks::default() }), 0.0);
        let n = Neighbor { v: 10.0, a: 0.0, gap: 100.0, lane_flags: 0, mp_owned: true };
        assert_eq!(score(&own(), &t, &r, Some(&n), None, &Checks::default()), -1.0);
    }

    #[test]
    fn forced_changes_only_leader_term_and_stretch() {
        // traffic-complete 23.2
        let t = Target { flags: 0, speed: 25.0 };
        let l = Neighbor { v: 10.0, a: 0.0, gap: 5.0, lane_flags: 0, mp_owned: false };
        let nf = Request { dir: 1, forced: false, p5: 0.0, p6: 0.0 };
        let fo = Request { forced: true, ..nf };
        assert_eq!(score(&own(), &t, &nf, None, Some(&l), &Checks::default()), 0.0);
        assert!(score(&own(), &t, &fo, None, Some(&l), &Checks::default()) > 0.0);
        let (s0, e0) = rule_stretch(&own(), &nf);
        let (s1, e1) = rule_stretch(&own(), &fo);
        assert_eq!((s0, s1), (90.0, 100.0));
        assert!((e0 - (100.0 + d_margin(&own()) + 10.0 + 20.0)).abs() < 1e-4);
        assert!((e1 - (100.0 + d_margin(&own()) + 10.0)).abs() < 1e-4);
    }

    #[test]
    fn bars() {
        // traffic-complete 24.5
        assert_eq!(bar(0.5, false), 0.5);
        assert!((bar(0.5, true) - 0.35).abs() < 1e-6);
    }

    const RULE_ROWS: &str = include_str!("lane_change_rule_rows.tsv");

    /// Oracle rows of ocv-lc2 r88/r89 (property and junction items); ret 1 = pass.
    #[test]
    fn oracle_rule_check_rows() {
        // traffic-complete 24.8, 24.9
        let mut n = 0;
        for line in RULE_ROWS.lines() {
            let c: Vec<&str> = line.split('\t').collect();
            let num = |i: usize| c[i].parse::<f64>().unwrap();
            let tag = c[0];
            let (got, want) = if tag == "r88p" || tag == "r89p" {
                // ty val sty w dir lf ipos iext s0 s1 bl ret
                let (sty, dir, lf) = (num(4) as u64, num(5) as u32 as i32, num(6) as u32);
                let kind = match (num(1) as u32, num(3) as u32) {
                    (36864, _) => RuleItem::Property(num(2) as u8),
                    (81920, 12288) => RuleItem::Gate, // gate item whose semaphore type is a gate
                    _ => RuleItem::Property(99), // other item kinds: no effect
                };
                let item = Placed::new(kind, num(7) as f32, num(8) as f32, 1000.0, true);
                let stretch = (num(9) as f32, num(10) as f32);
                let ok = if tag == "r88p" {
                    own_rules_ok(&[item], stretch, dir, sty >> 4 & 1 != 0, sty >> 9 & 1 != 0, lf)
                } else {
                    target_rules_ok(&[item], stretch)
                };
                (ok, num(12) != 0.0)
            } else {
                // ty sty w dir lf jc nk s0 s1 ret; shape k: 0 empty, 1 vehicle first, 2 second, 3 absent
                let k: u32 = tag[4..].parse().unwrap();
                let (dir, lf) = (num(4) as u32 as i32, num(5) as u32);
                let item = RuleItem::Junction { objects: num(6) as u32, second: num(7) as u32, self_listed: k == 1 || k == 2 };
                let placed = Placed { item, start: f32::MIN, end: f32::MAX };
                let stretch = (num(8) as f32, num(9) as f32);
                let ok = if tag.starts_with("r88") { own_rules_ok(&[placed], stretch, dir, num(3) as u64 >> 4 & 1 != 0, num(3) as u64 >> 9 & 1 != 0, lf) } else { target_rules_ok(&[placed], stretch) };
                (ok, num(10) != 0.0)
            };
            assert_eq!(got, want, "{line}");
            n += 1;
        }
        assert!(n > 600);
    }

    #[test]
    fn own_and_target_rules() {
        // traffic-complete 24.8, 24.9
        use RuleItem::*;
        let at = |i| Placed { item: i, start: 0.0, end: 100.0 };
        let st = (10.0, 20.0);
        assert!(!own_rules_ok(&[at(Property(0))], st, -1, false, false, 0x20));
        assert!(own_rules_ok(&[at(Property(0))], st, -1, true, false, 0x20));
        // value 3 fails for dir < 0 whatever bit 4 says
        assert!(!own_rules_ok(&[at(Property(3))], st, -1, true, false, 0x20));
        assert!(!own_rules_ok(&[at(Property(1))], st, 1, false, false, 0x20));
        assert!(!own_rules_ok(&[at(Gate)], st, 1, false, false, 0x20));
        // junction: objects exactly 1 with this vehicle listed passes; second-list sum does not matter then
        assert!(own_rules_ok(&[at(Junction { objects: 1, second: 5, self_listed: true })], st, 1, false, false, 0x20));
        assert!(!own_rules_ok(&[at(Junction { objects: 2, second: 0, self_listed: true })], st, 1, false, false, 0x20));
        // outside the stretch: ignored; ends inclusive
        let far = Placed { item: Gate, start: 30.0, end: 40.0 };
        assert!(own_rules_ok(&[far], st, 1, false, false, 0x20));
        assert!(!own_rules_ok(&[Placed { item: Gate, start: 20.0, end: 40.0 }], st, 1, false, false, 0x20));
        // leftmost lane (index nibble 1), going left, nothing allowing it
        assert!(!own_rules_ok(&[], st, -1, false, false, 0x10));
        assert!(own_rules_ok(&[at(Property(2))], st, -1, false, false, 0x10));
        assert!(own_rules_ok(&[], st, -1, false, false, 0x20));
        assert!(target_rules_ok(&[at(Property(0))], st));
        assert!(!target_rules_ok(&[at(RoadBlock { blocks: true })], st));
        assert!(!target_rules_ok(&[at(Gate)], st));
    }

    fn v(pos: f32, oncoming: bool) -> LaneVehicle {
        LaneVehicle { pos, oncoming, rear_ext: 2.0, front_ext: 3.0 }
    }

    #[test]
    fn search_window_nearest_wins_and_continues() {
        // traffic-complete 24.2
        let vs = [v(50.0, false), v(30.0, false), v(300.0, false)];
        let lane = SearchLane { len: 400.0, vehicles: &vs };
        let mut none = |_w: f32| None::<(f32, f32)>;
        // A: nearest ahead of s = 10: p 30, gap 20, extent = rear 2: 18
        assert_eq!(search(&lane, Method::A, 0x1, 10.0, 100.0, false, &mut none), Some(18.0));
        // B: nearest behind s = 60: p 50, gap 10, extent = -front = -3: 13
        assert_eq!(search(&lane, Method::B, 0x1, 60.0, 100.0, false, &mut none), Some(13.0));
        assert_eq!(search(&lane, Method::A, 0x0, 10.0, 100.0, false, &mut none), None);
        // strict window rule: gap - e < W after the candidate test gap <= W; B gap 10 with e = -3: 13 is rejected at W 12.9, kept at 13.5
        assert_eq!(search(&lane, Method::B, 1, 60.0, 12.9, false, &mut none), None);
        assert_eq!(search(&lane, Method::B, 1, 60.0, 13.5, false, &mut none), Some(13.0));
        // oncoming: p = len - pos, extents swap
        let o = [v(390.0, true)];
        let lane2 = SearchLane { len: 400.0, vehicles: &o };
        assert_eq!(search(&lane2, Method::A, 1, 0.0, 50.0, false, &mut none), Some(13.0)); // p 10, e = -front
        assert_eq!(search(&lane2, Method::B, 1, 20.0, 50.0, false, &mut none), Some(8.0)); // gap 10, e = rear 2
        // ties: earlier wins in A, later in B (extents tell them apart)
        let tie = [LaneVehicle { rear_ext: 1.0, ..v(30.0, false) }, LaneVehicle { rear_ext: 5.0, front_ext: -4.0, ..v(30.0, false) }];
        let lt = SearchLane { len: 400.0, vehicles: &tie };
        assert_eq!(search(&lt, Method::A, 1, 10.0, 100.0, false, &mut none), Some(19.0));
        assert_eq!(search(&lt, Method::B, 1, 50.0, 100.0, false, &mut none), Some(16.0));
        // continuation (ocv-lc3): L - s = 20, next-lane vehicle 3 in with extent 2: g' = 1 reported by the next lane, total 21, minus 2 again = 19
        let empty = SearchLane { len: 100.0, vehicles: &[] };
        let got = std::cell::Cell::new(0.0f32);
        let mut next = |w: f32| { got.set(w); Some((1.0, 2.0)) };
        assert_eq!(search(&empty, Method::A, 1, 80.0, 100.0, true, &mut next), Some(19.0));
        assert_eq!(got.get(), 80.0);
        // B: rem = W - s; total = s + g'
        assert_eq!(search(&empty, Method::B, 1, 30.0, 100.0, true, &mut next), Some(29.0));
        assert_eq!(got.get(), 70.0);
        // rem <= 0, flag off, a vehicle found in the lane (even one rejected by the strict test), mask zero: no continuation
        assert_eq!(search(&empty, Method::A, 1, 80.0, 15.0, true, &mut next), None);
        assert_eq!(search(&empty, Method::B, 1, 30.0, 30.0, true, &mut next), None);
        assert_eq!(search(&empty, Method::A, 1, 80.0, 100.0, false, &mut next), None);
        assert_eq!(search(&empty, Method::A, 0, 80.0, 100.0, true, &mut next), None);
        let rej = [v(30.0, false)];
        let lr = SearchLane { len: 400.0, vehicles: &rej };
        assert_eq!(search(&lr, Method::A, 1, 10.0, 18.0, true, &mut |_| Some((1.0, 0.0))), None);
        // the next lane's answer is not found: none
        assert_eq!(search(&empty, Method::A, 1, 80.0, 100.0, true, &mut |_| None), None);
    }

    #[test]
    fn windows() {
        // traffic-complete 24.2
        let o = Own { front: 3.0, rear: -1.0, ..own() };
        assert_eq!(leader_window(&o, 500.0), (97.0, 500.0 - 100.0 - 1.0 + 150.0));
        assert_eq!(follower_window(&o), (99.0, 200.0));
        let s = SearchSides::default();
        assert_eq!((s.leader, s.follower), (Method::A, Method::B));
    }

    fn rs() -> Restrict {
        Restrict::default()
    }

    fn bits(list: &[u32]) -> Restrict {
        Restrict(list.iter().fold(0u64, |a, b| a | 1 << b))
    }

    fn dirin() -> DirIn {
        DirIn { state_low5: false, state_bit8: false, lane_flags: 0, restrict: rs(), route_lane_applies: true, route_next: None, record_any: false, speed: 10.0, age: 3.0, pref_nibbles_differ: true, route_no_obstruction: true, state_free: true }
    }

    #[test]
    fn direction_function() {
        // traffic-complete 24.4
        let mut yes = |_d: i32| true;
        let mut no = |_d: i32| false;
        assert_eq!(direction(&dirin(), &mut yes), 1); // keep right
        assert_eq!(direction(&dirin(), &mut no), 0);
        assert_eq!(direction(&DirIn { speed: 5.0, ..dirin() }, &mut yes), 0);
        assert_eq!(direction(&DirIn { age: 2.0, ..dirin() }, &mut yes), 0);
        assert_eq!(direction(&DirIn { state_bit8: true, ..dirin() }, &mut yes), 0);
        // route lane
        assert_eq!(direction(&DirIn { route_next: Some((300.0, -2)), ..dirin() }, &mut yes), -1);
        assert_eq!(direction(&DirIn { route_next: Some((400.0, -2)), ..dirin() }, &mut yes), 0);
        assert_eq!(direction(&DirIn { route_next: Some((300.0, 0)), ..dirin() }, &mut yes), 0);
        assert_eq!(direction(&DirIn { route_next: Some((300.0, 3)), ..dirin() }, &mut no), 0);
        // diagnostic reason of the rule that answered
        assert_eq!(direction_why(&dirin(), &mut yes), (1, WHY_KEEP_RIGHT));
        assert_eq!(direction_why(&DirIn { route_next: Some((300.0, -2)), ..dirin() }, &mut yes), (-1, WHY_ROUTE));
        assert_eq!(direction_why(&DirIn { restrict: bits(&[40, 41]), ..dirin() }, &mut yes), (-1, WHY_JOIN));
        // restriction A with B: left if the gate passes
        let a = bits(&[40, 38]);
        assert_eq!(direction(&DirIn { restrict: a, ..dirin() }, &mut yes), -1);
        assert_eq!(direction(&DirIn { restrict: a, ..dirin() }, &mut no), 0);
        // oncoming lane returns +1 without a gate
        assert_eq!(direction(&DirIn { lane_flags: ONCOMING, ..dirin() }, &mut no), 1);
        assert_eq!(direction(&DirIn { lane_flags: ONCOMING, state_free: false, ..dirin() }, &mut no), 0);
    }

    #[test]
    fn gate_rules() {
        // traffic-complete 24.5
        let g = GateIn { dir: 1, score: 0.5, state_bit29: false, speed: 10.0, lane_found: true, target_usable: true, own_usable: true, near_end: false, route_target: false, route_own: true, route_next: false, route_next_other: false };
        assert!(gate(&rs(), &g));
        assert!(!gate(&bits(&[45]), &g));
        assert!(gate(&bits(&[44]), &g));
        assert!(!gate(&rs(), &GateIn { score: -1.0, ..g }));
        assert!(gate(&rs(), &GateIn { score: 0.0, ..g })); // not bit 29 and speed >= 2
        assert!(!gate(&rs(), &GateIn { score: 0.0, speed: 1.0, ..g }));
        assert!(!gate(&rs(), &GateIn { score: 0.0, state_bit29: true, ..g }));
        assert!(gate(&rs(), &GateIn { near_end: true, route_target: true, ..g }));
        assert!(!gate(&rs(), &GateIn { near_end: true, ..g }));
        assert!(gate(&rs(), &GateIn { near_end: true, route_own: false, ..g }));
        assert!(!gate(&rs(), &GateIn { target_usable: false, ..g }));
        assert!(gate(&rs(), &GateIn { target_usable: false, own_usable: false, ..g }));
        assert!(!gate(&rs(), &GateIn { dir: -1, target_usable: false, own_usable: false, ..g }));
        assert!(!gate(&rs(), &GateIn { dir: -1, lane_found: false, ..g }));
        assert!(gate(&rs(), &GateIn { dir: 0, score: -1.0, ..g }));
        // With a route-next lane (dirRN) the usable and route tests are not asked: the score and the restriction bit decide.
        assert!(gate(&rs(), &GateIn { route_next: true, target_usable: false, own_usable: true, ..g }));
        assert!(!gate(&rs(), &GateIn { route_next: true, score: -1.0, ..g }));
        assert!(!gate(&bits(&[45]), &GateIn { route_next: true, ..g }));
        assert!(bits(&[38, 39]).forced_route_task());
        assert!(bits(&[38, 40]).forced_route_task());
        assert!(bits(&[45, 43]).forced_route_task());
        assert!(!bits(&[38]).forced_route_task());
        assert!(!bits(&[45, 44]).forced_route_task());
    }

    #[test]
    fn execution_lengths() {
        // traffic-complete 24.6
        let e = execution(100.0, 20.0, None);
        assert!((e.x0 - 100.3).abs() < 1e-4 && e.length == 50.0 && (e.curve_end - 150.3).abs() < 1e-4 && e.reservation == 40.0);
        let e = execution(0.0, 2.0, Some((1.0, 5.0)));
        assert_eq!((e.length, e.reservation), (10.0, 16.0));
        assert!((return_curve_length(2.0, 1.0, 10.0) - 27.0).abs() < 1e-5);
    }

    fn ci(score: f32) -> ChildIn {
        ChildIn { dt: 0.5, score, safety: 0.5, age: 5.0, ..ChildIn::default() }
    }

    #[test]
    fn child_task_state_machine() {
        // traffic-complete 24.5
        // needs the manoeuvre timer >= 1 s
        let mut t = ChangeTask::new(1, false);
        t.tick(&ChildIn { age: 0.9, ..ci(1.0) }); // younger than 1 s
        assert_eq!(t.state, State::Wait);
        t.tick(&ci(0.4)); // below bar: retry
        assert_eq!(t.state, State::Wait);
        t.tick(&ci(0.5));
        assert_eq!(t.state, State::Start);
        assert_eq!(t.state.number(), 4);
        t.tick(&ChildIn { curve_built: true, ..ci(0.0) });
        assert_eq!(t.state, State::Moving);
        t.tick(&ci(0.0));
        assert_eq!(t.state, State::Moving);
        t.tick(&ChildIn { on_target: true, ..ci(0.0) });
        assert_eq!(t.state.number(), 6);
        t.tick(&ci(0.0));
        assert_eq!(t.state, State::Finishing);
        t.tick(&ChildIn { left_target: true, ..ci(0.0) });
        assert_eq!(t.state.number(), 100);
        assert!(t.state.terminal());
    }

    #[test]
    fn child_task_forced_bar_failure_abort_return() {
        // traffic-complete 24.5, 24.7
        let mut t = ChangeTask::new(-1, true);
        t.tick(&ci(0.36)); // 0.7 x 0.5 = 0.35
        assert_eq!(t.state, State::Start);
        t.tick(&ci(0.0)); // build fails
        assert_eq!(t.state.number(), 101);

        // negative score aborts, return check passes -> back -> original -> aborted
        let mut t = ChangeTask::new(1, false);
        t.tick(&ci(-1.0));
        assert_eq!(t.state.number(), 102);
        t.tick(&ci(0.2));
        assert_eq!(t.state.number(), 103);
        t.tick(&ci(0.0));
        assert_eq!(t.state, State::Back);
        t.tick(&ChildIn { back_on_original: true, ..ci(0.0) });
        assert_eq!(t.state.number(), 104);
        t.tick(&ci(0.0));
        assert_eq!(t.state.number(), 106);

        // return check <= 0 ends at once
        let mut t = ChangeTask::new(1, false);
        t.abort();
        t.tick(&ci(0.0));
        assert_eq!(t.state, State::Aborted);
        t.abort();
        assert_eq!(t.state, State::Aborted);
    }

    fn ri(score: f32) -> RouteIn {
        RouteIn { dt: 1.0, dir_now: 1, score, safety: 0.5, leader_close: None, own_oncoming: false, towing: false }
    }

    #[test]
    fn route_task_patience_and_start() {
        // traffic-complete 24.3
        let mut t = RouteTask::new(1);
        assert_eq!(t.tick(&ri(0.3)), RouteOut::Wait);
        assert_eq!(t.patience, 4.0);
        assert_eq!(t.tick(&ri(0.9)), RouteOut::StartChild);
        assert_eq!(t.patience, 4.0);
        // closing follower within 10 s keeps waiting; 4 s when towing; slow own speed ignores it
        let close = |t: f32| RouteIn { leader_close: Some(t), ..ri(0.9) };
        assert_eq!(t.tick(&close(8.0)), RouteOut::Wait);
        assert_eq!(t.tick(&RouteIn { towing: true, ..close(8.0) }), RouteOut::StartChild);
        assert_eq!(t.tick(&RouteIn { own_oncoming: true, ..close(8.0) }), RouteOut::StartChild);
        assert_eq!(t.tick(&close(10.0)), RouteOut::Wait);
        assert_eq!(t.tick(&close(-1.0)), RouteOut::StartChild);
        assert_eq!(ttc_own(2.0, -1.0), (5.0, 0.0));
        assert_eq!(t.tick(&close(11.0)), RouteOut::StartChild);
        // ends on direction change or negative score
        assert_eq!(t.tick(&RouteIn { dir_now: 0, ..ri(0.9) }), RouteOut::Ended);
        assert_eq!(t.tick(&ri(-1.0)), RouteOut::Ended);
        // patience runs out
        let mut t = RouteTask::new(1);
        for _ in 0..4 {
            assert_eq!(t.tick(&ri(0.2)), RouteOut::Wait);
        }
        assert_eq!(t.tick(&ri(0.2)), RouteOut::Failed);
    }
}

#[cfg(test)]
mod plan_bit_tests {
    use super::*;

    fn bits(list: &[u32]) -> Restrict {
        Restrict(list.iter().fold(0u64, |a, b| a | 1 << b))
    }

    #[test]
    fn clear_mask_of_25_2() {
        // traffic-complete 25.2, 25.3
        let cleared = [20, 21, 25, 27, 29, 30, 31, 34, 37, 38, 39, 40, 41, 43, 44, 45, 46, 47, 48, 49];
        for b in 0..64u32 {
            let w = Restrict(1 << b).cleared();
            assert_eq!(w.bit(b), !cleared.contains(&b), "bit {b}");
        }
        assert_eq!(CLEAR_MASK.count_ones(), 20);
    }

    /// 25.5 rule 1 over all 2^4 combinations of state bit 4 and plan bits 38 to 40 (state bit 0 clear).
    #[test]
    fn score_entry_rule_over_all_combinations() {
        // traffic-complete 25.5
        for m in 0..16u32 {
            let (s4, b38, b39, b40) = (m & 1 != 0, m & 2 != 0, m & 4 != 0, m & 8 != 0);
            let mut w = Restrict(0);
            for (on, n) in [(b38, 38), (b39, 39), (b40, 40)] {
                if on {
                    w.0 |= 1 << n;
                }
            }
            let exactly_38 = [s4, b38, b39, b40].iter().filter(|x| **x).count() == 1 && b38;
            assert_eq!(state_forbids(false, s4, w), exactly_38, "mask {m}");
            assert!(state_forbids(true, s4, w));
        }
    }

    /// 25.5 rules 2 and 4 over all 2^7 combinations of bits 38 to 45 except 42 (the unused one stays clear), both gate answers.
    #[test]
    fn direction_rules_over_all_bit_combinations() {
        // traffic-complete 24.4, 25.5
        let nums = [38u32, 39, 40, 41, 43, 44, 45];
        for m in 0..128u32 {
            let list: Vec<u32> = nums.iter().enumerate().filter(|(i, _)| m >> i & 1 != 0).map(|(_, n)| *n).collect();
            let w = bits(&list);
            let has = |n: u32| list.contains(&n);
            for (gm, gp) in [(false, false), (false, true), (true, false), (true, true)] {
                // (gate for -1, gate for +1); route rules disabled so the fall-through answer is 0
                let d = DirIn { state_low5: false, state_bit8: false, lane_flags: 0, restrict: w, route_lane_applies: false, route_next: None, record_any: false, speed: 0.0, age: 0.0, pref_nibbles_differ: false, route_no_obstruction: false, state_free: true };
                let got = direction(&d, &mut |dir| if dir < 0 { gm } else { gp });
                // Oracle rows (27.31): each rule is tried in turn; a failed gate does not end the chain.
                let a = has(40) && (has(38) || has(41)) && gm;
                let b = has(39) && (has(38) || has(41)) && gp;
                let c = has(43) && has(45) && gm;
                let want = if a { -1 } else if b { 1 } else if c { -1 } else { 0 };
                assert_eq!(got, want, "bits {list:?} gate -1 {gm} gate +1 {gp}");
            }
            assert_eq!(w.forced_route_task(), (has(38) && (has(39) || has(40))) || (has(43) && has(45)));
        }
    }

    #[test]
    fn property_events_with_lane_nibbles() {
        // traffic-complete 25.4
        let pq = [(1, 1), (1, 2), (2, 2), (1, 3), (2, 3), (3, 3)];
        for (p, q) in pq {
            let w = property_event(Restrict(0), 16, 5.0, p, q, false);
            assert!(w.bit(38) && !w.bit(39) && !w.bit(40));
            let w = property_event(Restrict(0), 17, 5.0, p, q, false);
            assert_eq!((w.bit(39), w.bit(40)), (p != q && p == 1, p == q), "join ({p},{q})");
            let w = property_event(Restrict(1 << 20), 0, -1.0, p, q, false);
            assert!(!w.bit(20));
            assert!(property_event(Restrict(1 << 20), 0, 1.0, p, q, false).bit(20));
            assert_eq!(property_event(Restrict(0), 2, -1.0, p, q, false).bit(20), p == 1);
            assert!(!property_event(Restrict(0), 2, -1.0, p, q, true).bit(20));
            assert!(!property_event(Restrict(0), 2, 1.0, p, q, false).bit(20));
        }
        assert!(property_event(Restrict(0), 3, 0.0, 1, 1, false).bit(21));
        assert!(property_event(Restrict(0), 14, 0.0, 1, 1, false).bit(27));
        assert!(property_event(Restrict(0), 25, 0.0, 1, 1, false).bit(49));
        assert_eq!(property_event(Restrict(0), 7, 0.0, 1, 1, false), Restrict(0));
    }

    #[test]
    fn junction_steps_j5_j6() {
        // traffic-complete 25.4
        let pq = [(1, 1), (1, 2), (2, 2), (1, 3), (2, 3), (3, 3)];
        for (po, qo) in pq {
            // J5: straight, bit 0 set, other flag set
            let w = junction_event(Restrict(0), true, true, true, po, qo, 2, 3, 4, 0.0).unwrap();
            assert!(w.bit(43));
            assert_eq!((w.bit(44), w.bit(45)), (po != qo && po == 1, po == qo), "other ({po},{qo})");
            let w = junction_event(Restrict(0), true, true, false, po, qo, 2, 3, 4, 0.0).unwrap();
            assert!(!w.bit(43));
        }
        assert_eq!(junction_event(Restrict(0), true, false, true, 1, 1, 1, 1, 4, 0.0), None);
        for (p, q) in pq {
            // J6: turning
            let w = junction_event(Restrict(1 << 20), false, true, false, 1, 1, p, q, 4, 3.0).unwrap();
            if p == q {
                assert!(w.bit(40) && w.bit(30) && !w.bit(20));
            } else {
                assert_eq!(w.bit(39), p == 1);
                assert!(!w.bit(40) && w.bit(20));
            }
        }
        // m = 5 with bit 46 already set: clears 20 and 40 and stops
        let w = junction_event(Restrict(1 << 46 | 1 << 20 | 1 << 40), false, true, false, 1, 1, 2, 2, 5, 0.0).unwrap();
        assert!(!w.bit(20) && !w.bit(40) && w.bit(46) && w.bit(30), "{:#x}", w.0);
        let w = junction_event(Restrict(0), false, true, false, 1, 1, 2, 2, 5, 0.0).unwrap();
        assert!(w.bit(30) && w.bit(40));
    }

    #[test]
    fn a_missing_lane_fails_the_gate_in_both_directions_24_5() {
        let g = GateIn { dir: 1, score: 0.5, state_bit29: false, speed: 10.0, lane_found: false, target_usable: true, own_usable: true, near_end: false, route_target: true, route_own: true, route_next: false, route_next_other: false };
        assert!(!gate(&Restrict(0), &g));
        assert!(!gate(&Restrict(0), &GateIn { dir: -1, ..g }));
        assert!(gate(&Restrict(0), &GateIn { lane_found: true, ..g }));
    }

    fn road(n_side1: u32, n_side0: u32) -> Vec<LaneNo> {
        let mut v: Vec<LaneNo> = (0..n_side1).map(|index| LaneNo { index, side: true }).collect();
        v.extend((0..n_side0).map(|index| LaneNo { index, side: false }));
        v
    }

    #[test]
    fn neighbor_lookup_steps_away_from_the_center_line_with_dir_plus_one_24_11() {
        // 3 lanes one way (side 1), 2 the other (side 0): list order side 1 index 0..3, side 0 index 0..2.
        let r = road(3, 2);
        assert_eq!(neighbor(&r, 0, 1, false), Some(Found::Same(1)));
        assert_eq!(neighbor(&r, 1, 1, false), Some(Found::Same(2)));
        assert_eq!(neighbor(&r, 2, 1, false), None, "past the outermost lane");
        assert_eq!(neighbor(&r, 2, -1, false), Some(Found::Same(1)));
        assert_eq!(neighbor(&r, 1, -1, false), Some(Found::Same(0)));
        // the other direction is numbered with the negative sign and steps the same way in its own travel direction
        assert_eq!(neighbor(&r, 3, 1, false), Some(Found::Same(4)));
        assert_eq!(neighbor(&r, 4, -1, false), Some(Found::Same(3)));
        assert_eq!(neighbor(&r, 4, 1, false), None);
        // from the innermost lane dir -1 reaches the innermost lane of the other direction, as an oncoming view
        assert_eq!(neighbor(&r, 0, -1, false), Some(Found::Oncoming(3)));
        assert_eq!(neighbor(&r, 3, -1, false), Some(Found::Oncoming(0)));
        // a one-way road has nothing there; bit 24 reverses the step
        assert_eq!(neighbor(&road(2, 0), 0, -1, false), None);
        assert_eq!(neighbor(&r, 1, 1, true), Some(Found::Same(0)));
        assert_eq!(neighbor(&road(1, 0), 0, 1, false), None);
    }

    #[test]
    fn lane_usable_follows_24_12() {
        let none = Restrict(0);
        // rightmost lane, including a one-lane road
        assert!(lane_usable(3, 3, false, none, 0.9, true, 10.0));
        assert!(lane_usable(1, 1, false, none, 0.9, true, 10.0));
        // leftmost of several with plan bit 39 or 44
        assert!(lane_usable(1, 3, false, bits(&[39]), 0.9, true, 10.0));
        assert!(lane_usable(1, 3, false, bits(&[44]), 0.9, false, 10.0));
        // a slow car with no plan bit counts only the rightmost lane; with p < 0.15 also the one left of it on 3 lanes
        assert!(!lane_usable(2, 3, false, none, 0.5, false, 30.0));
        assert!(!lane_usable(2, 3, false, none, 0.16, false, 30.0));
        assert!(lane_usable(2, 3, false, none, 0.1, false, 30.0));
        assert!(!lane_usable(1, 3, false, none, 0.0, false, 30.0), "f = 1.0 is not above 1.0");
        // a fast car counts every middle lane, and the leftmost when p < 0.25 (two lanes) or p < 0.05 (three or more)
        assert!(lane_usable(2, 4, false, none, 0.9, false, 35.0));
        assert!(lane_usable(1, 2, false, none, 0.2, false, 35.0));
        assert!(!lane_usable(1, 2, false, none, 0.3, false, 35.0));
        assert!(lane_usable(1, 3, false, none, 0.04, false, 35.0));
        assert!(!lane_usable(1, 3, false, none, 0.06, false, 35.0));
        // a trailer never counts a non-rightmost lane without a plan bit; plan bit 40 adds 0.7
        assert!(!lane_usable(2, 3, false, none, 0.0, true, 35.0));
        assert!(lane_usable(2, 3, false, bits(&[40]), 0.2, true, 35.0));
        assert!(lane_usable(2, 3, false, bits(&[45, 43]), 0.5, true, 35.0));
        // lane flag bit 20 set: usable except a trailer on the leftmost lane below f 0.7
        assert!(lane_usable(2, 3, true, none, 0.9, true, 10.0));
        assert!(!lane_usable(1, 3, true, none, 0.5, true, 10.0));
        assert!(lane_usable(1, 3, true, none, 0.2, true, 10.0));
    }

    #[test]
    fn class_test_needs_the_class_bit_trailer_first_player_by_bit_62_24_13() {
        assert!(class_ok(1 << 3, 3, None, false));
        assert!(!class_ok(1 << 4, 3, None, false));
        assert!(!class_ok(1 << 3, 3, Some(5), false), "the trailer must pass first");
        assert!(class_ok(1 << 3 | 1 << 5, 3, Some(5), false));
        assert!(class_ok(0, 3, None, true));
        assert!(!class_ok(1 << 62, 3, None, true));
    }
}

#[cfg(test)]
mod start_decision_rows {
    use super::*;

    fn din(applies: bool, record_any: bool, route_next: Option<(f32, i32)>) -> DirIn {
        DirIn {
            state_low5: false, state_bit8: false, lane_flags: 0, restrict: Restrict::default(), route_lane_applies: applies, route_next, record_any,
            speed: 10.0, age: 3.0, pref_nibbles_differ: true, route_no_obstruction: true, state_free: false,
        }
    }

    /// Behavior rows of the 27.12 oracle diff (inputs and stock outputs only): the gate answers yes, speed 10, age 3.
    #[test]
    fn stock_rows_of_the_start_decision() {
        let mut yes = |_d: i32| true;
        // not rightmost, record on another road item: stock 0 (ours was +1)
        assert_eq!(direction(&din(true, true, None), &mut yes), 0);
        // not rightmost, bit 20 set, short lane or < 100 m left (rule does not apply), record empty: stock 0 (ours was +1)
        assert_eq!(direction(&din(false, false, None), &mut yes), 0);
        // bit 20 set, lane < 500 m, record on own road item, route asks +1 / -1 with < 400 m left: stock 0 (ours was +-1)
        assert_eq!(direction(&din(false, true, Some((70.0, 1))), &mut yes), 0);
        assert_eq!(direction(&din(false, true, Some((70.0, -1))), &mut yes), 0);
        // control rows: bit 20 clear, record empty: keep right +1; record on own item: route rule
        assert_eq!(direction(&din(true, false, None), &mut yes), 1);
        assert_eq!(direction(&din(true, true, Some((70.0, 1))), &mut yes), 1);
        assert_eq!(direction(&din(true, true, Some((70.0, -1))), &mut yes), -1);
    }
}
