//! Right of way at junctions: conflict objects, slots and the pair arbitration
//! (traffic-complete 22.3 to 22.5, traffic.md 10).
//!
//! - [`parse_intersections`]: the prefab descriptor's 16-byte intersection records (format-unknowns B.3);
//! - [`ConflictMap`]: objects and one slot per curve through each, built once from the lane graph;
//! - [`arbitrate`]: one pair, modes 4 and 5 ([`arbitrate_45`]) or 0, 1 and 3 ([`arbitrate_13`]);
//! - [`wait_room`]: the per-vehicle query the step calls: how far ahead must this vehicle hold.
//!
//! Nothing here allocates once the map is built. A map is optional: without one the step is unchanged.
//!
//! Open (stubs, see the coverage table in the commit message and `run/done/claude-traffic-row.md`):
//! the record flags to mode mapping beyond the bit names of traffic.md 10, the slot extents from a record
//! (offset and length), the grouping of records into one object, the participant hold term (22.7) and the
//! exact arguments of the two motion queries. Each is marked `INFERRED` below.

use wts_nav::{Graph, kind};

/// Rank by class 0 to 6 (traffic.md 10, traffic-complete 22.3).
pub const RANK: [i32; 7] = [10, 9, 11, 12, 15, 7, 6];
/// Bit 31 of the priority word: no priority.
pub const NO_PRIORITY: u32 = 1 << 31;

pub fn class_of(prio: u32) -> u32 {
    (prio >> 16) & 0xf
}
pub fn level_of(prio: u32) -> u32 {
    prio & 0xffff
}
fn rank(class: u32) -> i32 {
    // Unreached for arbitration: a class above 6 is `neg` (27.91 item 1).
    RANK.get(class as usize).copied().unwrap_or(0)
}

/// Rank of the classes, then the level: > 0 when `a` outranks `b`.
pub fn cmp(a: u32, b: u32) -> i32 {
    let r = rank(class_of(a)) - rank(class_of(b));
    if r != 0 {
        return r.signum();
    }
    (level_of(a) as i32 - level_of(b) as i32).signum()
}

/// Time to cover a distance and the speed after it (traffic-complete 21.5). `ae` is the engine acceleration at the
/// mean of `v0` and `v1`, `s` the safety, `dl` the deceleration limit. `f32::MAX` seconds when it never gets there.
pub fn reach_time(x: f32, v0: f32, v1: f32, ae: f32, s: f32, dl: f32) -> (f32, f32) {
    if x <= 0.0 {
        return (0.0, v0);
    }
    if v0 == v1 {
        return (if v1 <= 0.0 { f32::MAX } else { x / v1 }, v1);
    }
    let a = if v0 < v1 { ae } else { -(0.25 + (0.10 - 0.25) * s) * dl };
    let t1 = (v1 - v0) / a;
    let d1 = 0.5 * a * t1 * t1 + v0 * t1;
    if d1 <= x {
        return (if v1 <= 0.0 { f32::MAX } else { t1 + (x - d1) / v1 }, v1);
    }
    let t = ((2.0 * a * x + v0 * v0).sqrt() - v0) / a;
    (t, (v0 + a * t).min(v1))
}

/// How a participant answers the two motion queries of the arbitration.
#[derive(Clone, Copy, Debug)]
pub enum Motion {
    /// Fixed answers (the oracle tables stub the queries this way).
    Fixed { time: f32, reach: f32 },
    /// A vehicle driving toward `goal` m/s: `ae` the engine acceleration at the mean speed, `s` safety, `dl` limit.
    Kin { v: f32, goal: f32, ae: f32, s: f32, dl: f32 },
}

impl Motion {
    /// Seconds to cover `x` meters.
    pub fn time_to(&self, x: f32) -> f32 {
        match *self {
            Motion::Fixed { time, .. } => time,
            Motion::Kin { v, goal, ae, s, dl } => reach_time(x, v, goal, ae, s, dl).0,
        }
    }
    /// Meters covered in `secs` seconds. INFERRED: constant acceleration toward the goal speed, then the goal speed.
    pub fn reach(&self, secs: f32) -> f32 {
        match *self {
            Motion::Fixed { reach, .. } => reach,
            Motion::Kin { v, goal, ae, s, dl } => {
                let a = if v < goal { ae } else { -(0.25 + (0.10 - 0.25) * s) * dl };
                if a == 0.0 || v == goal {
                    return v * secs;
                }
                let t1 = (goal - v) / a;
                if secs <= t1 { v * secs + 0.5 * a * secs * secs } else { v * t1 + 0.5 * a * t1 * t1 + goal * (secs - t1) }
            }
        }
    }
}

/// One vehicle crossing a shared slot (22.3). Coordinates are meters along the vehicle's path from its front.
#[derive(Clone, Copy, Debug)]
pub struct Participant {
    pub prio: u32,
    /// Entry coordinate E.
    pub e: f32,
    /// Base coordinate R (0 in the oracle tables).
    pub r: f32,
    /// Wait offset W of the slot (0 in the tables).
    pub w: f32,
    /// Slot span: the object's slot field minus the base.
    pub span: f32,
    pub t_in: f32,
    pub t_out: f32,
    /// 1 an AI vehicle, 2 the player's object.
    pub kind: u8,
    pub speed: f32,
    /// The combination's front extent (stored negative: the front is forward of the origin) and rear extent
    /// (stored positive), meters (22.10 item 2). 22.4 len = rear_ext - front.
    pub front: f32,
    pub rear_ext: f32,
    /// The vehicle's length term.
    pub len: f32,
    /// The per-participant hold term (22.5 step 5; open, 0 in the tables).
    pub hold: f32,
    pub motion: Motion,
}

impl Participant {
    /// Distance to the slot: E - R - W.
    pub fn rel(&self) -> f32 {
        self.e - self.r - self.w
    }
    fn neg(&self) -> bool {
        // 27.91 item 1 (TF5, open RT-CONFLICT-QUERIES): the rank table has classes 0 to 6; a class above 6 takes no part (no decision, as for bit 31).
        self.prio & NO_PRIORITY != 0 || class_of(self.prio) as usize >= RANK.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A goes, B waits.
    AGoes,
    /// B goes, A waits.
    BGoes,
    Nobody,
}

/// Modes 4 and 5: equal class order, nearest first with a time bias (22.4).
pub fn arbitrate_45(a: &Participant, b: &Participant) -> Verdict {
    if a.neg() || b.neg() {
        return Verdict::Nobody;
    }
    if class_of(a.prio) == 6 || class_of(b.prio) == 6 {
        let c = cmp(a.prio, b.prio);
        if c > 0 {
            return Verdict::AGoes;
        }
        if c < 0 {
            return Verdict::BGoes;
        }
    }
    // 22.4 step 3 (Correction 12-10; 0 mismatches in all 86016 rows of aidrive-arb45): A kind 2: adj = -len(B);
    // else B kind 2: adj = +len(A); len = rear extent minus the (negative) front extent, both positive meters.
    let len = |p: &Participant| p.rear_ext - p.front;
    let adj = if a.kind == 2 {
        -len(b)
    } else if b.kind == 2 {
        len(a)
    } else {
        0.0
    };
    let b_first = adj + b.e < a.e;
    let (f, s) = if b_first { (b, a) } else { (a, b) };
    let bias = if s.kind == 2 {
        1.5
    } else if f.kind == 2 {
        -0.5
    } else {
        0.5
    };
    let flip = bias + f.t_in < s.t_in;
    // B first-listed: A goes; A first-listed: B goes; a flip reverses it.
    if b_first != flip { Verdict::AGoes } else { Verdict::BGoes }
}

/// Modes 0, 1 and 3 (and 3 / 5 tests where the text says so): rank, commitment, gap acceptance (22.5).
pub fn arbitrate_13(mode: u32, a: &Participant, b: &Participant) -> Verdict {
    let a_high = cmp(a.prio, b.prio) > 0;
    let (h, l) = if a_high { (a, b) } else { (b, a) };
    let (mut h_goes, mut l_goes) = (false, false);
    let (ch, cl) = (class_of(h.prio), class_of(l.prio));
    if ch == 6 || cl == 6 || (ch >= 5 && cl >= 5) {
        let c = cmp(h.prio, l.prio);
        if c > 0 {
            h_goes = true;
        } else if c < 0 {
            l_goes = true;
        }
    }
    if !h_goes && !l_goes {
        // Gap acceptance, 5 m / 2 s.
        if l.e >= 5.0 || h.t_in <= l.t_out + 2.0 {
            let (rel_h, rel_l) = (h.rel(), l.rel());
            let h_neg = h.neg();
            let dec = if h.speed == 0.0 || h_neg {
                rel_h <= 5.0
            } else if rel_h > 0.0 && l.motion.time_to(rel_l) < rel_h / h.speed {
                true
            } else if matches!(mode, 3..=5) {
                (l.e - (h.e + h.len)) < 5.0 || l.motion.time_to(rel_l) < (h.span + h.e) / h.speed + 0.5 || l.r < (h.len + h.e) - h.speed * l.t_in
            } else {
                l.t_in < (h.span + h.e + h.len) / h.speed
            };
            if dec {
                if rel_l <= 0.0 {
                    l_goes = true;
                } else if rel_h <= 0.0 {
                    h_goes = true;
                } else {
                    let s_h = h.motion.reach(1.0) < rel_h;
                    let s_l = l.motion.reach(1.0) < rel_l;
                    if s_h != s_l {
                        if s_l { h_goes = true } else { l_goes = true }
                    } else if !s_h {
                        if rel_h <= rel_l { h_goes = true } else { l_goes = true }
                    } else if h_neg {
                        if l.t_in <= h.t_in || h.hold > 0.0 { l_goes = true } else { h_goes = true }
                    } else if l.neg() {
                        h_goes = true;
                    } else if h.t_in <= l.t_out || rel_h < h.speed * (l.t_in + 2.0) {
                        h_goes = true;
                    } else {
                        l_goes = true;
                    }
                }
            }
        }
    }
    match (h_goes, l_goes) {
        (true, false) => {
            if a_high { Verdict::AGoes } else { Verdict::BGoes }
        }
        (false, true) => {
            if a_high { Verdict::BGoes } else { Verdict::AGoes }
        }
        _ => Verdict::Nobody,
    }
}

/// One pair in a conflict object of the given mode. Mode 2 (queue-only) is skipped entirely (22.7).
pub fn arbitrate(mode: u32, a: &Participant, b: &Participant) -> Verdict {
    wts_trace::zone!("traffic arbitrate");
    match mode {
        2 => Verdict::Nobody,
        4 | 5 => arbitrate_45(a, b),
        _ => arbitrate_13(mode, a, b),
    }
}

// ---- data: records and the map

/// A prefab descriptor intersection record (16 bytes; format-unknowns B.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntersectionRecord {
    /// Nav curve index in the descriptor.
    pub curve: u32,
    /// Position along the curve, meters.
    pub pos: f32,
    pub radius: f32,
    /// Bits 4 to 7 sibling count, 16 fork, 17 joint, 18 sharp cross split (format-unknowns names).
    pub flags: u32,
}

/// Reads the records of one `.ppd` (count at 0x28, table offset at 0x58). Empty on a short or odd file.
pub fn parse_intersections(ppd: &[u8]) -> Vec<IntersectionRecord> {
    let word = |at: usize| ppd.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(n), Some(off)) = (word(0x28), word(0x58)) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0..n as usize {
        let at = off as usize + i * 16;
        let (Some(c), Some(p), Some(r), Some(f)) = (word(at), word(at + 4), word(at + 8), word(at + 12)) else { break };
        out.push(IntersectionRecord { curve: c, pos: f32::from_bits(p), radius: f32::from_bits(r), flags: f });
    }
    out
}

/// Record flags and the entries' curve classes to the object's mode (22.10 item 1): bit 16 mode 2 (skipped);
/// else bit 17 mode 4 when every class equals the first entry's, else mode 3; else bit 18 mode 1; else mode 0.
/// open: OROW-1 (22.10): mode 5 (exactly 2 entries, shared second-flag bit, curve-end tests, turn-curve side test)
/// needs the curves' second flag words, lengths and direction vectors, which the map does not carry; it stays
/// mode 3 here until those are read.
pub fn mode_of(flags: u32, classes: &[u8]) -> u8 {
    if flags & (1 << 16) != 0 {
        2
    } else if flags & (1 << 17) != 0 {
        if classes.iter().any(|c| *c != classes[0]) { 3 } else { 4 }
    } else if flags & (1 << 18) != 0 {
        1
    } else {
        0
    }
}

/// One vehicle of a hitched chain, meters (22.10 item 2): `front` stored negative, `rear` stored positive, and the
/// hitch float it adds when chained. OROW-1 (open): the meaning of the hitch beyond its use here is inferred.
#[derive(Clone, Copy, Debug)]
pub struct Unit {
    pub front: f32,
    pub rear: f32,
    pub hitch: f32,
}

/// Distances `(F, Rr)` of the combination seen from unit `at` of `chain` (first unit ahead to last trailer):
/// F = -front(first) + the hitches of the units ahead of `at`; Rr = rear(last) + the hitches of `at` and the units
/// behind it, except the last unit's, which is never read. `len = F + Rr`.
pub fn combination_extents(chain: &[Unit], at: usize) -> (f32, f32) {
    let last = chain.len() - 1;
    let f = -chain[0].front + chain[..at].iter().map(|u| u.hitch).sum::<f32>();
    let rr = chain[last].rear + chain[at..last].iter().map(|u| u.hitch).sum::<f32>();
    (f, rr)
}

/// One curve's share of a conflict object.

#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub edge: u32,
    pub object: u32,
    /// Start along the edge and length, meters.
    pub start: f32,
    pub len: f32,
    /// Priority class of the curve.
    pub class: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Object {
    pub mode: u8,
    /// Slot items of the object (27.68 item 1: the J4/J5 shape test counts these, a static shape) and the lanes of its first two.
    pub items: u8,
    pub first_two: [u32; 2],
}

#[derive(Default)]
pub struct ConflictMap {
    slots: Vec<Slot>,
    /// `by_edge[e]..by_edge[e + 1]` indexes `slots` (sorted by edge).
    by_edge: Vec<u32>,
    objects: Vec<Object>,
}

impl ConflictMap {
    pub fn slots_on(&self, edge: u32) -> &[Slot] {
        match (self.by_edge.get(edge as usize), self.by_edge.get(edge as usize + 1)) {
            (Some(&a), Some(&b)) => &self.slots[a as usize..b as usize],
            _ => &[],
        }
    }
    /// Every slot of conflict object `object` (a scan of all slots; for the rare spawn-time question of 6.9).
    pub fn slots_of(&self, object: u32) -> impl Iterator<Item = &Slot> {
        self.slots.iter().filter(move |s| s.object == object)
    }
    pub fn mode(&self, object: u32) -> u32 {
        u32::from(self.objects[object as usize].mode)
    }
    /// Slot items of `object` (27.68 item 1: J4/J5 need exactly two, a static shape that does not change with traffic).
    pub fn items(&self, object: u32) -> u32 {
        u32::from(self.objects[object as usize].items)
    }
    /// The other slot item's lane of an object with exactly two items, seen from the item on lane `own` (27.68 item 1).
    pub fn other_item(&self, object: u32, own: u32) -> Option<u32> {
        let o = &self.objects[object as usize];
        if o.items != 2 {
            return None;
        }
        let [a, b] = o.first_two;
        if a == own { Some(b) } else if b == own { Some(a) } else { None }
    }
    pub fn objects(&self) -> usize {
        self.objects.len()
    }
    pub fn slots(&self) -> usize {
        self.slots.len()
    }

    /// Builds the objects from the records of each prefab (`records(def)`: records of the prefab whose model token is
    /// `def`) and the lane graph. `class_of_edge` gives a curve's priority class (0 when unknown).
    ///
    /// Records are grouped only by the file shape below (a record with sibling count n starts a group of n records, data); no distance
    /// grouping of same-sibling records (27.91 item 1, open RT-CONFLICT-QUERIES). A record's slot runs from
    /// `pos - radius` to `pos + radius` on its curve; the mode comes from the flag bits of traffic.md 10 (bit 16
    /// queue-only: mode 2, bit 17 crossing: 3 when the curves' classes differ else 4, bit 18: mode 1, none: 0).
    pub fn build<'a>(g: &Graph, records: &dyn Fn(u16) -> Option<&'a [IntersectionRecord]>, class_of_edge: &dyn Fn(u32) -> u8) -> ConflictMap {
        let all: Vec<u32> = (0..g.edges.len() as u32).filter(|&e| g.edges[e as usize].kind == kind::PREFAB).collect();
        Self::build_for(g, &all, records, class_of_edge)
    }

    /// [`build`](Self::build) over the given prefab edges only (whole items: every curve of a prefab must be present).
    pub fn build_for<'a>(g: &Graph, edges: &[u32], records: &dyn Fn(u16) -> Option<&'a [IntersectionRecord]>, class_of_edge: &dyn Fn(u32) -> u8) -> ConflictMap {
        let mut prefab: Vec<u32> = edges.to_vec();
        prefab.sort_by_key(|&e| (g.edges[e as usize].item, g.edges[e as usize].lane));
        let mut raw: Vec<Slot> = Vec::new();
        let mut objects: Vec<Object> = Vec::new();
        for group in prefab.chunk_by(|a, b| g.edges[*a as usize].item == g.edges[*b as usize].item) {
            let Some(recs) = records(g.edges[group[0] as usize].def) else { continue };
            let edge_of = |curve: u32| group.iter().copied().find(|&e| g.edges[e as usize].lane == curve as i16);
            // Records of one prefab are groups in file order: a record with a sibling count n (flag bits 4 to 7) starts a
            // group of n consecutive records (itself and the n - 1 after it); the group's flag word is the first record's
            // [data: every stock group has this shape, see the `conflicts` command]. Entry = the curve, slot start = the
            // record position, slot length = the record's third float [code, traffic-complete 22.10 and the earlier
            // junction notes: "curve, position, slot length, flags"; data: crossing records at a curve's end carry
            // position = curve length, which the mode-5 test of 22.10 reads as slot start].
            let mut i = 0;
            while i < recs.len() {
                let n = ((recs[i].flags >> 4) & 0xf) as usize;
                if n == 0 || i + n > recs.len() {
                    i += 1;
                    continue;
                }
                let members: Vec<usize> = (i..i + n).collect();
                i += n;
                let entries: Vec<(u32, IntersectionRecord)> = members.iter().filter_map(|&m| edge_of(recs[m].curve).map(|e| (e, recs[m]))).collect();
                if entries.len() < n {
                    continue; // a curve of the record is not in the graph: the object cannot be built whole
                }
                let object = objects.len() as u32;
                let mut classes = Vec::with_capacity(n);
                for &(edge, r) in &entries {
                    let class = class_of_edge(edge);
                    classes.push(class);
                    let start = r.pos.max(0.0);
                    raw.push(Slot { edge, object, start, len: r.radius.max(0.0), class });
                }
                let pair = [entries[0].0, entries.get(1).map_or(u32::MAX, |e| e.0)];
                objects.push(Object { mode: mode_of(recs[members[0]].flags, &classes), items: entries.len().min(255) as u8, first_two: pair });
            }
        }
        raw.sort_by_key(|s| s.edge);
        let mut by_edge = vec![0u32; g.edges.len() + 1];
        for s in &raw {
            by_edge[s.edge as usize + 1] += 1;
        }
        for i in 1..by_edge.len() {
            by_edge[i] += by_edge[i - 1];
        }
        ConflictMap { slots: raw, by_edge, objects }
    }

    /// A map of ready-made objects, for tests: `(mode, [(edge, start, len, class)])`.
    pub fn from_objects(edges: usize, objs: &[(u8, &[(u32, f32, f32, u8)])]) -> ConflictMap {
        let mut raw = Vec::new();
        let mut objects = Vec::new();
        for (o, (mode, slots)) in objs.iter().enumerate() {
            objects.push(Object { mode: *mode, items: slots.len().min(255) as u8, first_two: [slots.first().map_or(u32::MAX, |s| s.0), slots.get(1).map_or(u32::MAX, |s| s.0)] });
            for &(edge, start, len, class) in *slots {
                raw.push(Slot { edge, object: o as u32, start, len, class });
            }
        }
        raw.sort_by_key(|s| s.edge);
        let mut by_edge = vec![0u32; edges + 1];
        for s in &raw {
            by_edge[s.edge as usize + 1] += 1;
        }
        for i in 1..by_edge.len() {
            by_edge[i] += by_edge[i - 1];
        }
        ConflictMap { slots: raw, by_edge, objects }
    }
}

fn point_at(g: &Graph, edge: u32, s: f32) -> [f64; 2] {
    let o = g.origin(g.edges[edge as usize].sector);
    let pts = g.local_points(edge);
    let mut left = s.max(0.0);
    for w in pts.windows(2) {
        let (dx, dz) = (w[1][0] - w[0][0], w[1][2] - w[0][2]);
        let len = dx.hypot(dz);
        if left <= len && len > 0.0 {
            let t = left / len;
            return [o[0] + f64::from(w[0][0] + dx * t), o[1] + f64::from(w[0][2] + dz * t)];
        }
        left -= len;
    }
    let p = pts[pts.len() - 1];
    [o[0] + f64::from(p[0]), o[1] + f64::from(p[2])]
}

/// A vehicle driving toward `goal` m/s, its engine acceleration (traffic-complete 22.2) taken at the mean speed.
pub fn motion_of(v: f32, goal: f32, power: f32, mass: f32, s: f32, dl: f32) -> Motion {
    let mid = 0.5 * (v + goal);
    Motion::Kin { v, goal, ae: power * 700.0 / (mid.max(0.1) * mass.max(1.0)), s, dl }
}

// ---- the per-vehicle query

/// What the query needs of one vehicle (the step builds these on the stack).
#[derive(Clone, Copy)]
pub struct Rider<'a> {
    pub edge: u32,
    pub s: f32,
    /// The lane it came from (`u32::MAX` for none): a slot of it can still reach into the vehicle (the slot lies past that lane's end or the vehicle's rear is still in it).
    pub prev: u32,
    /// The planned lanes after `edge`.
    pub path: &'a [u32],
    pub speed: f32,
    pub front: f32,
    pub back: f32,
    pub prio: u32,
    pub kind: u8,
    pub motion: Motion,
    /// The edge lengths are read from the graph through this.
    pub id: usize,
}

/// The lanes a vehicle touches in driving order, the lane it came from first, and where the first one starts relative to the vehicle's own position.
fn lanes_of<'a>(g: &Graph, r: &Rider<'a>) -> (f32, impl Iterator<Item = u32> + 'a) {
    let prev = (r.prev != u32::MAX && (r.prev as usize) < g.edges.len()).then_some(r.prev);
    let start = -r.s - prev.map_or(0.0, |p| g.edges[p as usize].length);
    (start, prev.into_iter().chain(std::iter::once(r.edge)).chain(r.path.iter().copied()))
}

/// A vehicle's entries into the slots of `object` along its path, nearest first, within `reach` meters ahead of its
/// front: `(edge, E, slot)`. Returns the first (nearest) only: a vehicle crosses an object once.
fn entry(map: &ConflictMap, g: &Graph, r: &Rider, object: u32, reach: f32) -> Option<(Participant, Slot)> {
    let (mut start, chain) = lanes_of(g, r);
    for edge in chain {
        if start - r.front > reach {
            break;
        }
        for sl in map.slots_on(edge) {
            if sl.object == object {
                let e = start + sl.start - r.front;
                // Already clear of the slot: no longer a participant.
                if e + sl.len + r.front + r.back < 0.0 {
                    continue;
                }
                let len = r.front + r.back;
                let p = Participant {
                    prio: (r.prio & 0xffff_0000) | u32::from(sl.class), // vehicle class from its rules; level = the curve's priority nibble (traffic-complete 18.4: the .ppd rule sets the level)
                    e,
                    r: 0.0,
                    w: 0.0,
                    span: sl.len,
                    t_in: if e > 0.0 { r.motion.time_to(e) } else { 0.0 },
                    t_out: r.motion.time_to((e + sl.len + len).max(0.0)),
                    kind: r.kind,
                    speed: r.speed,
                    front: -r.front, // stored negative
                    rear_ext: r.back, // positive meters behind
                    len,
                    hold: 0.0,
                    motion: r.motion,
                };
                return Some((p, *sl));
            }
        }
        start += g.edges[edge as usize].length;
    }
    None
}

/// Where this vehicle must hold, if it must: meters from its front to the start of the slot it waits before.
/// `others` are the other vehicles; the first slot (nearest) whose pair arbitration this vehicle loses decides.
pub fn wait_room<'a, I>(map: &ConflictMap, g: &Graph, me: &Rider, others: I, reach: f32) -> Option<WaitFor>
where
    I: Iterator<Item = Rider<'a>> + Clone,
{
    let (mut start, chain) = lanes_of(g, me);
    for edge in chain {
        if start - me.front > reach {
            break;
        }
        for sl in map.slots_on(edge) {
            let e = start + sl.start - me.front;
            // Inside or past the slot: committed, it never waits here.
            if e <= 0.0 {
                continue;
            }
            let mode = map.mode(sl.object);
            let Some((mine, _)) = entry(map, g, me, sl.object, reach) else { continue };
            for o in others.clone() {
                if o.id == me.id {
                    continue;
                }
                let Some((theirs, their_slot)) = entry(map, g, &o, sl.object, reach) else { continue };
                if their_slot.edge == sl.edge {
                    continue;
                }
                // One verdict per pair (traffic-complete 22.13 item 1): the object's lane groups are walked in list order and the
                // participant of the earlier group is A. The group list order is not read; the curve (edge) order stands in for it, so the
                // outcome follows the geometry and not the pool id.
                let loses = if sl.edge < their_slot.edge { arbitrate(mode, &mine, &theirs) == Verdict::BGoes } else { arbitrate(mode, &theirs, &mine) == Verdict::AGoes };
                if loses {
                    return Some(WaitFor { room: e, other: o.id, mode: mode as u8 });
                }
            }
        }
        start += g.edges[edge as usize].length;
    }
    None
}

/// The result of [`wait_room`].
#[derive(Clone, Copy, Debug)]
pub struct WaitFor {
    /// Meters from the front bumper to the slot start.
    pub room: f32,
    /// The vehicle waited for.
    pub other: usize,
    pub mode: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(prio: u32, e: f32, t_in: f32) -> Participant {
        Participant { prio, e, r: 0.0, w: 0.0, span: 0.0, t_in, t_out: 2.0, kind: 1, speed: 0.0, front: 0.0, rear_ext: 0.0, len: 4.0, hold: 0.0, motion: Motion::Fixed { time: 0.5, reach: 1.0 } }
    }

    #[test]
    fn record_to_mode_order() {
        assert_eq!(mode_of(1 << 16 | 1 << 17, &[0, 1]), 2);
        assert_eq!(mode_of(1 << 17 | 1 << 18, &[2, 2]), 4);
        assert_eq!(mode_of(1 << 17, &[2, 0]), 3);
        assert_eq!(mode_of(1 << 18, &[2, 0]), 1);
        assert_eq!(mode_of(0, &[2, 0]), 0);
    }

    #[test]
    fn chain_extents_skip_the_last_hitch() {
        let u = |front, rear, hitch| Unit { front, rear, hitch };
        let chain = [u(-1.0, 3.0, 2.0), u(-1.0, 3.0, 5.0), u(-1.0, 4.0, 99.0)];
        assert_eq!(combination_extents(&chain, 1), (1.0 + 2.0, 4.0 + 5.0));
    }

    #[test]
    fn mode_45_worked_example_of_22_4() {
        // Both class 0, equal E 5, t_in 1, kinds 1: B goes, A waits. Kind(A) 2: bias -0.5, flip: A goes.
        let (a, b) = (p(0, 5.0, 1.0), p(0, 5.0, 1.0));
        assert_eq!(arbitrate_45(&a, &b), Verdict::BGoes);
        let mut a2 = a;
        a2.kind = 2;
        assert_eq!(arbitrate_45(&a2, &b), Verdict::AGoes);
    }

    #[test]
    fn no_priority_bit_means_no_decision_and_class_6_yields() {
        assert_eq!(arbitrate_45(&p(NO_PRIORITY, 5.0, 1.0), &p(0, 5.0, 1.0)), Verdict::Nobody);
        assert_eq!(arbitrate_45(&p(6 << 16, 5.0, 1.0), &p(0, 5.0, 1.0)), Verdict::BGoes);
        assert_eq!(arbitrate_45(&p(0, 5.0, 1.0), &p(6 << 16, 5.0, 1.0)), Verdict::AGoes);
    }

    #[test]
    fn rank_table() {
        let hi = |c: u32| Participant { prio: c << 16, ..p(0, 5.0, 1.0) };
        assert_eq!(arbitrate_45(&hi(7), &p(0, 5.0, 1.0)), Verdict::Nobody, "27.91 item 1: a class above 6 takes no part");
        // Class 2 (major) outranks 0, 1; class 3 (light) outranks 2; class 4 outranks all; 5 and 6 lowest.
        assert!(cmp(2 << 16, 0) > 0 && cmp(0, 1 << 16) > 0 && cmp(3 << 16, 2 << 16) > 0);
        assert!(cmp(4 << 16, 3 << 16) > 0 && cmp(0, 5 << 16) > 0 && cmp(5 << 16, 6 << 16) > 0);
        assert!(cmp(1, 0) > 0, "equal class: higher level");
    }

    #[test]
    fn gap_acceptance_5_m_2_s() {
        // H arrives 6 s after L clears and L is 3 m from its slot: nobody waits.
        let mut h = p(2 << 16, 20.0, 9.0);
        h.speed = 5.0;
        let l = p(0, 3.0, 1.0);
        assert_eq!(arbitrate_13(3, &h, &l), Verdict::Nobody);
        // H arrives soon: the low vehicle waits (H first, A = H goes).
        let mut h = p(2 << 16, 6.0, 1.0);
        h.speed = 5.0;
        let l = p(0, 3.0, 1.0);
        assert_eq!(arbitrate_13(3, &h, &l), Verdict::AGoes);
    }

    #[test]
    fn reach_helper_examples() {
        let (t, v) = reach_time(0.0, 3.0, 10.0, 2.0, 0.0, 9.0);
        assert_eq!((t, v), (0.0, 3.0));
        let (t, v) = reach_time(100.0, 10.0, 10.0, 2.0, 0.0, 9.0);
        assert_eq!((t, v), (10.0, 10.0));
        assert_eq!(reach_time(10.0, 0.0, 0.0, 2.0, 0.0, 9.0).0, f32::MAX);
    }

    #[test]
    fn parses_16_byte_records() {
        let mut f = vec![0u8; 0x80];
        f[0x28..0x2c].copy_from_slice(&2u32.to_le_bytes());
        f[0x58..0x5c].copy_from_slice(&0x60u32.to_le_bytes());
        let rec = |c: u32, p: f32, r: f32, fl: u32| [c.to_le_bytes(), p.to_le_bytes(), r.to_le_bytes(), fl.to_le_bytes()].concat();
        f[0x60..0x70].copy_from_slice(&rec(3, 12.5, 4.0, 0x20));
        f[0x70..0x80].copy_from_slice(&rec(5, 1.0, 2.0, 0x10020));
        let v = parse_intersections(&f);
        assert_eq!(v, vec![IntersectionRecord { curve: 3, pos: 12.5, radius: 4.0, flags: 0x20 }, IntersectionRecord { curve: 5, pos: 1.0, radius: 2.0, flags: 0x10020 }]);
        assert!(parse_intersections(&f[..0x30]).is_empty());
    }

    pub(super) fn edge(first_point: u32, item: u32, lane: i16) -> wts_nav::Edge {
        wts_nav::Edge { first_point, succ_start: 0, length: 20.0, item, curve_flags: 0, sector: 0, point_count: 2, flags: wts_nav::eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count: 0, kind: kind::PREFAB, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] }
    }

    pub(super) fn cross() -> Graph {
        let points = vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0], [10.0, 0.0, -10.0], [10.0, 0.0, 10.0]];
        let edges = vec![edge(0, 1, 0), edge(2, 1, 1)];
        Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 2, point_start: 0, point_count: 4 }].into(), points: points.into(), edges: edges.into(), ..Graph::default() }
    }

    fn rider(edge: u32, id: usize, s: f32) -> Rider<'static> {
        Rider { edge, s, prev: u32::MAX, path: &[], speed: 10.0, front: 2.0, back: 2.0, prio: 0, kind: 1, motion: motion_of(10.0, 13.9, 330.0, 10500.0, 0.5, 7.0), id }
    }

    #[test]
    fn minor_road_vehicle_waits_before_the_slot_and_the_major_one_does_not() {
        let g = cross();
        // One crossing object (mode 3); the curve of edge 0 is class 2 (major road), edge 1 class 0.
        let map = ConflictMap::from_objects(2, &[(3, &[(0, 8.0, 4.0, 2), (1, 8.0, 4.0, 0)])]);
        let (a, b) = (rider(0, 0, 0.0), rider(1, 1, 0.0));
        let for_a = wait_room(&map, &g, &a, [b].into_iter(), 100.0);
        let for_b = wait_room(&map, &g, &b, [a].into_iter(), 100.0);
        assert!(for_a.is_none(), "{for_a:?}");
        let w = for_b.expect("the minor vehicle holds");
        assert_eq!((w.other, w.mode), (0, 3));
        assert!((w.room - 6.0).abs() < 1e-4, "slot start 8 m minus the 2 m front: {}", w.room);
    }


    fn rec(curve: u32, pos: f32, radius: f32, flags: u32) -> IntersectionRecord {
        IntersectionRecord { curve, pos, radius, flags }
    }

    #[test]
    fn a_group_is_n_consecutive_records_with_the_flags_of_the_first_data_22_10() {
        let g = cross();
        // Stock shape: the first record has the sibling count in bits 4 to 7 and bit 17 (crossing); the rest have flags 0.
        let recs = [rec(0, 8.0, 4.0, 0x20020), rec(1, 9.0, 4.0, 0)];
        let m = ConflictMap::build(&g, &|_| Some(&recs[..]), &|e| [2u8, 0][e as usize]);
        assert_eq!((m.objects(), m.slots()), (1, 2));
        assert_eq!(m.mode(0), 3, "bit 17 with different classes");
        let s = m.slots_on(0)[0];
        assert_eq!((s.start, s.len, s.class), (8.0, 4.0, 2), "slot start = record position, length = record radius, class = curve nibble");
        // Equal classes: mode 4. Bit 16: mode 2. Bit 18: mode 1. No bit: mode 0.
        for (flags, class, mode) in [(0x20020, [2u8, 2], 4), (0x10020, [2, 0], 2), (0x40020, [2, 0], 1), (0x20, [2, 0], 0)] {
            let recs = [rec(0, 8.0, 4.0, flags), rec(1, 9.0, 4.0, 0)];
            let m = ConflictMap::build(&g, &|_| Some(&recs[..]), &|e| class[e as usize]);
            assert_eq!(m.mode(0), mode, "flags {flags:#x}");
        }
        // A record with count 0 that no group takes, and a group longer than the file, make no object.
        let recs = [rec(0, 8.0, 4.0, 0), rec(1, 9.0, 4.0, 0x20030)];
        assert_eq!(ConflictMap::build(&g, &|_| Some(&recs[..]), &|_| 0).objects(), 0);
    }

    #[test]
    fn level_is_the_curve_nibble_and_the_vehicle_class_ranks_first_18_4() {
        let g = cross();
        let map = ConflictMap::from_objects(2, &[(3, &[(0, 8.0, 4.0, 12), (1, 8.0, 4.0, 10)])]);
        let (a, mut b) = (rider(0, 0, 0.0), rider(1, 1, 0.0));
        // Same class 0: the level 12 curve goes first (level 10 waits).
        assert!(wait_room(&map, &g, &a, [b].into_iter(), 100.0).is_none());
        assert!(wait_room(&map, &g, &b, [a].into_iter(), 100.0).is_some());
        // Class 3 (past a light) outranks class 0 whatever the curve levels.
        b.prio = 3 << 16;
        assert!(wait_room(&map, &g, &b, [a].into_iter(), 100.0).is_none());
        assert!(wait_room(&map, &g, &a, [b].into_iter(), 100.0).is_some());
    }
    #[test]
    fn a_vehicle_already_in_the_slot_is_committed_and_mode_2_is_skipped() {
        let g = cross();
        let map = ConflictMap::from_objects(2, &[(3, &[(0, 8.0, 4.0, 2), (1, 8.0, 4.0, 0)])]);
        let (a, b) = (rider(0, 0, 0.0), rider(1, 1, 10.0));
        assert!(wait_room(&map, &g, &b, [a].into_iter(), 100.0).is_none());
        let queue_only = ConflictMap::from_objects(2, &[(2, &[(0, 8.0, 4.0, 2), (1, 8.0, 4.0, 0)])]);
        let (a, b) = (rider(0, 0, 0.0), rider(1, 1, 0.0));
        assert!(wait_room(&queue_only, &g, &b, [a].into_iter(), 100.0).is_none());
    }
}

#[cfg(test)]
mod pair_tests {
    use super::tests::{cross, edge};
    use super::*;

    fn map4() -> ConflictMap {
        // Mode 4 crossing, equal classes.
        ConflictMap::from_objects(2, &[(4, &[(0, 8.0, 4.0, 0), (1, 8.0, 4.0, 0)])])
    }

    fn at(edge: u32, id: usize) -> Rider<'static> {
        Rider { edge, s: 0.0, prev: u32::MAX, path: &[], speed: 5.0, front: 2.0, back: 2.0, prio: 0, kind: 1, motion: motion_of(5.0, 13.9, 330.0, 10500.0, 0.5, 7.0), id }
    }

    #[test]
    fn a_tied_pair_never_makes_both_wait() {
        let (g, map) = (cross(), map4());
        let (a, b) = (at(0, 0), at(1, 1));
        let wa = wait_room(&map, &g, &a, [b].into_iter(), 100.0).is_some();
        let wb = wait_room(&map, &g, &b, [a].into_iter(), 100.0).is_some();
        assert!(wa != wb, "exactly one waits: a {wa}, b {wb}");
    }

    #[test]
    fn a_vehicle_that_stepped_onto_the_next_lane_inside_the_slot_stays_a_participant() {
        // The slot of lane 0 starts 18 m along and is 6 m long on a 20 m lane: it reaches into the next lane.
        let mut g = cross();
        g.edges = vec![edge(0, 1, 0), edge(2, 1, 1), edge(0, 2, 0)].into();
        let map = ConflictMap::from_objects(3, &[(4, &[(0, 18.0, 6.0, 0), (1, 8.0, 4.0, 0)])]);
        let crossing = Rider { prev: 0, s: 1.0, ..at(2, 0) };
        assert!(entry(&map, &g, &crossing, 0, 100.0).is_some(), "left the participant list one metre into the next lane");
    }
}
