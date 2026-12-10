//! Synthetic road graphs for the scenarios: lanes with neighbours and successors, conflict zones at
//! junctions, signal programs. The game hook later builds the same `Road` from the map's lane graph.
//!
//! Conventions: a lane is a centre line from s = 0 to s = `length`. `left`/`right` are the adjacent
//! same-direction lanes (US: right-hand traffic, lane 0 is the rightmost). A lane that ends into
//! another (on-ramp acceleration lane, lane drop) sets `merge_into` and `merge_offset` = the s on the
//! target lane level with this lane's s = 0. Junction movements are short connector lanes inside a
//! [`ConflictZone`]; an approach lane's `zone` names the zone at its end.

use crate::core::{LaneId, NONE};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LaneKind {
    #[default]
    Through,
    /// On-ramp lane that becomes an acceleration lane and ends into `merge_into`.
    OnRamp,
    /// Through lane that ends (lane drop); zipper merge at its end into `merge_into`.
    Drop,
    /// Approach to a junction: ends at a stop/yield/signal line.
    Approach,
    /// Connector inside a junction box (one turning movement).
    Connector,
    /// Circulating lane of a roundabout.
    Ring,
    /// Opposite-direction lane of a two-lane road (passing uses it).
    Oncoming,
}

/// Control at the end of an approach lane.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum StopControl {
    #[default]
    None,
    Stop,
    Yield,
    /// Index into `Road::signals`.
    Signal(u16),
}

/// HCM movement classes (two-way stop control), used for critical gaps.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Movement {
    #[default]
    MajorThrough,
    MajorRight,
    MajorLeft,
    MinorRight,
    MinorThrough,
    MinorLeft,
    /// Entry to a roundabout (yield to circulating traffic).
    RoundaboutEntry,
}

impl Movement {
    pub fn is_major(self) -> bool {
        matches!(self, Movement::MajorThrough | Movement::MajorRight | Movement::MajorLeft)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Lane {
    pub kind: LaneKind,
    pub length: f32,
    /// m/s.
    pub speed_limit: f32,
    /// Rise over run (0.03 = 3 % up in the direction of travel).
    pub grade: f32,
    pub left: LaneId,
    pub right: LaneId,
    /// Default successor at the end (NONE = road ends; vehicles leave the network).
    pub next: LaneId,
    /// Up to three alternative successors (turning connectors); NONE-padded. `next` is also a choice.
    pub next_alt: [LaneId; 3],
    pub merge_into: LaneId,
    pub merge_offset: f32,
    /// For a two-lane road: the opposite lane covering the same stretch, and the s on it level with
    /// this lane's s = 0 (the opposite lane runs the other way: its s decreases as ours grows).
    pub oncoming: LaneId,
    pub oncoming_offset: f32,
    /// Passing allowed on this stretch (two-lane roads: dashed centre line).
    pub passing_allowed: bool,
    pub stop: StopControl,
    /// Conflict zone at this lane's end (approach) or that this lane is inside (connector); NONE if none.
    pub zone: u32,
    /// For a connector: its movement class and its index inside the zone's `connectors`.
    pub movement: Movement,
}

impl Lane {
    pub fn new(kind: LaneKind, length: f32, speed_limit: f32) -> Self {
        Self {
            kind,
            length,
            speed_limit,
            grade: 0.0,
            left: NONE,
            right: NONE,
            next: NONE,
            next_alt: [NONE; 3],
            merge_into: NONE,
            merge_offset: 0.0,
            oncoming: NONE,
            oncoming_offset: 0.0,
            passing_allowed: false,
            stop: StopControl::None,
            zone: NONE,
            movement: Movement::MajorThrough,
        }
    }
}

/// Max connectors in one zone (bitmask width).
pub const ZONE_MAX: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ZoneControl {
    /// Two-way stop or yield: major movements have priority, minor ones use gap acceptance.
    #[default]
    Priority,
    /// All-way stop: first come, first served.
    AllWayStop,
    /// Signalised: the approach's signal decides; permissive lefts use gap acceptance.
    Signal,
    /// Roundabout: entries yield to circulating traffic.
    Roundabout,
}

/// A junction box: the connector lanes inside it and which pairs of them cross or merge.
#[derive(Clone, Copy, Debug)]
pub struct ConflictZone {
    pub control: ZoneControl,
    pub n: u8,
    pub connectors: [LaneId; ZONE_MAX],
    /// conflicts[i] bit j: connector i and j cannot be occupied together near their crossing.
    pub conflicts: [u32; ZONE_MAX],
    /// s on connector i where its crossing with connector j lies (for gap timing); 0 if no conflict.
    pub cross_s: [[f32; ZONE_MAX]; ZONE_MAX],
}

impl Default for ConflictZone {
    fn default() -> Self {
        Self {
            control: ZoneControl::Priority,
            n: 0,
            connectors: [NONE; ZONE_MAX],
            conflicts: [0; ZONE_MAX],
            cross_s: [[0.0; ZONE_MAX]; ZONE_MAX],
        }
    }
}

/// Fixed-time signal: green, yellow, then red for the rest of the cycle, starting at `offset`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SignalProgram {
    pub cycle: f32,
    pub offset: f32,
    pub green: f32,
    pub yellow: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Aspect {
    Green,
    Yellow,
    Red,
}

impl SignalProgram {
    pub fn aspect(&self, t: f32) -> Aspect {
        let x = (t - self.offset).rem_euclid(self.cycle);
        if x < self.green {
            Aspect::Green
        } else if x < self.green + self.yellow {
            Aspect::Yellow
        } else {
            Aspect::Red
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Road {
    pub lanes: Vec<Lane>,
    pub zones: Vec<ConflictZone>,
    pub signals: Vec<SignalProgram>,
    /// Lanes where vehicles enter the network (scenario sources).
    pub sources: Vec<LaneId>,
    /// Two-lane roads: (from, to) s ranges of lane 0 where passing is allowed.
    pub passing_zones: Vec<(f32, f32)>,
}

impl Road {
    pub fn lane(&self, l: LaneId) -> &Lane {
        &self.lanes[l as usize]
    }
    /// Passing allowed at s on `l` (lane 1 of a two-lane road is mirrored onto lane 0).
    pub fn passing_at(&self, l: LaneId, s: f32) -> bool {
        let lane = self.lane(l);
        if !lane.passing_allowed {
            return false;
        }
        let s0 = if lane.kind == LaneKind::Oncoming { lane.oncoming_offset - s } else { s };
        self.passing_zones.iter().any(|&(a, b)| s0 >= a && s0 <= b)
    }
    pub fn push(&mut self, lane: Lane) -> LaneId {
        self.lanes.push(lane);
        (self.lanes.len() - 1) as LaneId
    }
    /// Link two lanes as left/right neighbours (`right` is the lane to the right of `left`).
    pub fn pair(&mut self, right: LaneId, left: LaneId) {
        self.lanes[right as usize].left = left;
        self.lanes[left as usize].right = right;
    }
}

pub const MPH: f32 = 0.447_04;

/// Straight freeway: `n` lanes (0 = rightmost), `length` m, limit in m/s. Sources: every lane.
pub fn freeway(n: usize, length: f32, limit: f32) -> Road {
    let mut r = Road::default();
    for _ in 0..n {
        let l = r.push(Lane::new(LaneKind::Through, length, limit));
        r.sources.push(l);
    }
    for k in 1..n {
        r.pair((k - 1) as LaneId, k as LaneId);
    }
    r
}

/// Freeway with an on-ramp: `n` through lanes (ids 0..n, 0 rightmost); the ramp lane (id `n`) joins lane 0.
/// The ramp lane has length `ramp_len + accel_len`: s in 0..ramp_len is the ramp proper, then the
/// acceleration lane runs alongside lane 0 from lane-0 s = `ramp_at` to `ramp_at + accel_len` and ends
/// into it (`merge_into` 0, `merge_offset` = `ramp_at - ramp_len`). Lane-0 s is `ramp s + merge_offset`.
/// While parallel the ramp's `left` is lane 0; lane 0's `right` stays NONE (through traffic sees the
/// ramp only via the merge logic). A per-lane limit cannot vary along a lane, so the ramp uses the
/// through limit. Sources: the through lanes, then the ramp last.
pub fn onramp(n: usize, length: f32, limit: f32, ramp_at: f32, ramp_len: f32, accel_len: f32) -> Road {
    let mut r = freeway(n.max(1), length, limit);
    let mut ramp = Lane::new(LaneKind::OnRamp, ramp_len + accel_len, limit);
    ramp.left = 0;
    ramp.merge_into = 0;
    ramp.merge_offset = ramp_at - ramp_len;
    let id = r.push(ramp);
    r.sources.push(id);
    r
}

/// Freeway lane drop: `n` (>= 2) lanes of `length` m; lane 0 (rightmost) is a `Drop` lane of length
/// `drop_at` that ends into lane 1 (`merge_into` 1, `merge_offset` 0: same s on both). Lanes 1.. continue.
/// `taper` is the stretch before `drop_at` over which the lane is marked as tapering; it is clamped to
/// `0..=drop_at` and not stored (the merge logic works from the lane end). Sources: every lane.
pub fn lane_drop(n: usize, length: f32, limit: f32, drop_at: f32, taper: f32) -> Road {
    let _ = taper.clamp(0.0, drop_at.max(0.0));
    let mut r = freeway(n.max(2), length, limit);
    r.lanes[0].kind = LaneKind::Drop;
    r.lanes[0].length = drop_at.min(length);
    r.lanes[0].merge_into = 1;
    r.lanes[0].merge_offset = 0.0;
    r
}

type P2 = (f32, f32);

fn dist(a: P2, b: P2) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// First crossing of two polylines: (s along `a`, s along `b`).
fn polyline_cross(a: &[P2], b: &[P2]) -> Option<(f32, f32)> {
    let mut sa = 0.0;
    for wa in a.windows(2) {
        let la = dist(wa[0], wa[1]);
        let mut sb = 0.0;
        for wb in b.windows(2) {
            let lb = dist(wb[0], wb[1]);
            let (d1, d2) = ((wa[1].0 - wa[0].0, wa[1].1 - wa[0].1), (wb[1].0 - wb[0].0, wb[1].1 - wb[0].1));
            let den = d1.0 * d2.1 - d1.1 * d2.0;
            if den.abs() > 1e-6 {
                let w = (wb[0].0 - wa[0].0, wb[0].1 - wa[0].1);
                let t = (w.0 * d2.1 - w.1 * d2.0) / den;
                let u = (w.0 * d1.1 - w.1 * d1.0) / den;
                if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
                    return Some((sa + t * la, sb + u * lb));
                }
            }
            sb += lb;
        }
        sa += la;
    }
    None
}

fn poly_len(p: &[P2]) -> f32 {
    p.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// Four-way junction of two two-lane roads (one lane each way per arm), arms `arm_len` m, with
/// `control`. Arms are N, E, S, W (index 0..4). Lane ids: inbound approaches 0..4, outbound 4..8,
/// connectors 8..20 (`8 + 3*arm + k`, k = 0 right, 1 through, 2 left). Zone 0 holds the 12 connectors in
/// the same order (connector index `3*arm + k`). `approach.next` is the through connector, `next_alt`
/// = [right, left, NONE]; each connector's `next` is the outbound lane of the arm it exits.
///
/// Geometry (for connector lengths and crossings): box 14 m wide centred on the origin, US right-hand
/// traffic with lane centres 3.5 m right of the road axis; each connector is a straight line (through)
/// or a quadratic Bezier with its control point at the corner (turns), sampled at 8 segments. Pairs
/// from different approaches conflict if their polylines cross (`cross_s` = distance along each) or if
/// they exit into the same outbound lane (merge; `cross_s` = connector length). Connectors from the
/// same approach diverge and never conflict. Note a right turn merges with the opposing left turn.
///
/// Control: E/W (arms 1, 3) is the major road, N/S the minor. `Priority`: Stop on N/S, none on E/W.
/// `AllWayStop`: Stop everywhere. `Signal`: program 0 for E/W, 1 for N/S (cycle 70 s: 30 green,
/// 4 yellow, 1 all-red, then the other road; N/S offset 35 s). Movement classes are Major*/Minor* by
/// that road assignment for every control type.
pub fn four_way(control: ZoneControl, arm_len: f32, limit: f32) -> Road {
    const HALF: f32 = 7.0; // half of the 14 m box
    const OFF: f32 = 3.5; // lane centre offset from the road axis
    const N_SEG: usize = 8;
    let u: [P2; 4] = [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)];
    let right_of = |h: P2| (h.1, -h.0);
    let idx = |d: P2| u.iter().position(|&x| x == d).unwrap();
    let mut r = Road::default();
    if control == ZoneControl::Signal {
        for off in [0.0, 35.0] {
            r.signals.push(SignalProgram { cycle: 70.0, offset: off, green: 30.0, yellow: 4.0 });
        }
    }
    let mut ids_in = [0 as LaneId; 4];
    let mut ids_out = [0 as LaneId; 4];
    for a in 0..4 {
        let mut l = Lane::new(LaneKind::Approach, arm_len, limit);
        let major = a == 1 || a == 3;
        l.stop = match control {
            ZoneControl::AllWayStop => StopControl::Stop,
            ZoneControl::Signal => StopControl::Signal(if major { 0 } else { 1 }),
            _ => {
                if major {
                    StopControl::None
                } else {
                    StopControl::Stop
                }
            }
        };
        l.zone = 0;
        ids_in[a] = r.push(l);
    }
    for o in ids_out.iter_mut() {
        *o = r.push(Lane::new(LaneKind::Through, arm_len, limit));
    }
    let mut zone = ConflictZone { control, ..ConflictZone::default() };
    let mut paths: Vec<Vec<P2>> = Vec::new();
    let mut dest = Vec::new();
    for a in 0..4 {
        let h = (-u[a].0, -u[a].1);
        let rt = right_of(h);
        let pin = (u[a].0 * HALF + rt.0 * OFF, u[a].1 * HALF + rt.1 * OFF);
        let dirs = [rt, h, (-rt.0, -rt.1)]; // right, through, left
        for (k, &d) in dirs.iter().enumerate() {
            let b = idx(d);
            let rb = right_of(d);
            let pout = (u[b].0 * HALF + rb.0 * OFF, u[b].1 * HALF + rb.1 * OFF);
            let ctl = {
                let t = (pout.0 - pin.0) * h.0 + (pout.1 - pin.1) * h.1;
                (pin.0 + h.0 * t, pin.1 + h.1 * t)
            };
            let pts: Vec<P2> = (0..=N_SEG)
                .map(|i| {
                    let t = i as f32 / N_SEG as f32;
                    if k == 1 {
                        (pin.0 + (pout.0 - pin.0) * t, pin.1 + (pout.1 - pin.1) * t)
                    } else {
                        let (m, q) = ((1.0 - t) * (1.0 - t), t * t);
                        let c = 2.0 * t * (1.0 - t);
                        (m * pin.0 + c * ctl.0 + q * pout.0, m * pin.1 + c * ctl.1 + q * pout.1)
                    }
                })
                .collect();
            let major = a == 1 || a == 3;
            let v = if k == 1 { limit.min(25.0 * MPH) } else { limit.min(15.0 * MPH) };
            let mut l = Lane::new(LaneKind::Connector, poly_len(&pts), v);
            l.movement = match (major, k) {
                (true, 0) => Movement::MajorRight,
                (true, 1) => Movement::MajorThrough,
                (true, _) => Movement::MajorLeft,
                (false, 0) => Movement::MinorRight,
                (false, 1) => Movement::MinorThrough,
                (false, _) => Movement::MinorLeft,
            };
            l.zone = 0;
            l.next = ids_out[b];
            let id = r.push(l);
            zone.connectors[zone.n as usize] = id;
            zone.n += 1;
            paths.push(pts);
            dest.push(b);
        }
    }
    for a in 0..4 {
        let base = 8 + 3 * a as LaneId;
        let l = &mut r.lanes[ids_in[a] as usize];
        l.next = base + 1;
        l.next_alt = [base, base + 2, NONE];
    }
    for i in 0..12 {
        for j in 0..12 {
            if i / 3 == j / 3 {
                continue;
            }
            // Opposing left turns pass in front of each other and are not a conflicting pair in the
            // HCM two-way-stop rank model (HCM 6th ed., ch. 20, movement ranks). The corner-control
            // Bezier paths overlap near the box centre, so the pair is excluded by rule, not geometry.
            if i % 3 == 2 && j % 3 == 2 && (i / 3 + 2) % 4 == j / 3 {
                continue;
            }
            if dest[i] == dest[j] {
                zone.conflicts[i] |= 1 << j;
                zone.cross_s[i][j] = poly_len(&paths[i]);
            } else if let Some((si, _)) = polyline_cross(&paths[i], &paths[j]) {
                zone.conflicts[i] |= 1 << j;
                zone.cross_s[i][j] = si;
            }
        }
    }
    r.zones.push(zone);
    r.sources.extend_from_slice(&ids_in);
    r
}

/// Single-lane roundabout, ring radius `radius` m, `arms` (>= 3) evenly spaced arms of `arm_len` m.
///
/// Lane ids: ring pieces 0..arms (counter-clockwise, US), inbound approaches `arms..2*arms`, outbound
/// `2*arms..3*arms`, entry connectors `3*arms..4*arms`. Ring piece i runs from arm i to arm i+1 (arc
/// `2*pi*radius/arms`); at its end vehicles exit into outbound lane i+1 (`next_alt[0]`) or continue to
/// ring piece i+1 (`next`). Arm i's approach (stop `Yield`, zone i) leads to a 10 m entry connector
/// (`RoundaboutEntry`, zone i) that joins ring piece i at s = 0. Zone i (control `Roundabout`) holds
/// [entry i, ring piece i-1] marked as conflicting: circulating traffic arriving on piece i-1 has
/// priority (`cross_s` = the end of each lane, where the paths merge). Ring limit is
/// min(limit, 25 mph) (FHWA Roundabouts: An Informational Guide, single-lane design speed 20-25 mph).
/// A ring piece's own `zone` is the zone of the arm at its end. Sources: the inbound arms.
pub fn roundabout(radius: f32, arms: usize, arm_len: f32, limit: f32) -> Road {
    let arms = arms.max(3);
    let ring_limit = limit.min(25.0 * MPH);
    let arc = 2.0 * std::f32::consts::PI * radius / arms as f32;
    let a = arms as LaneId;
    let mut r = Road::default();
    for _ in 0..arms {
        r.push(Lane::new(LaneKind::Ring, arc, ring_limit));
    }
    for i in 0..arms {
        let mut l = Lane::new(LaneKind::Approach, arm_len, limit);
        l.stop = StopControl::Yield;
        l.zone = i as u32;
        l.next = 3 * a + i as LaneId;
        r.push(l);
    }
    for _ in 0..arms {
        r.push(Lane::new(LaneKind::Through, arm_len, limit));
    }
    for i in 0..arms {
        let mut l = Lane::new(LaneKind::Connector, 10.0, ring_limit);
        l.movement = Movement::RoundaboutEntry;
        l.zone = i as u32;
        l.next = i as LaneId;
        r.push(l);
    }
    for i in 0..arms {
        let nx = (i + 1) % arms;
        r.lanes[i].next = nx as LaneId;
        r.lanes[i].next_alt[0] = 2 * a + nx as LaneId;
        r.lanes[i].zone = nx as u32;
        let mut z = ConflictZone { control: ZoneControl::Roundabout, ..ConflictZone::default() };
        let prev = (i + arms - 1) % arms;
        z.n = 2;
        z.connectors[0] = 3 * a + i as LaneId;
        z.connectors[1] = prev as LaneId;
        z.conflicts[0] = 1 << 1;
        z.conflicts[1] = 1;
        z.cross_s[0][1] = 10.0;
        z.cross_s[1][0] = arc;
        r.zones.push(z);
        r.sources.push(a + i as LaneId);
    }
    r
}

/// Two-lane rural road, one lane each way, `length` m, passing allowed on stretches given as (from, to)
/// s ranges of the eastbound lane (kept in `Road::passing_zones`). Lane 0 eastbound (`Through`), lane 1
/// westbound (`Oncoming`); they are each other's `oncoming` with `oncoming_offset` = `length` (lane 1's
/// s = `length` - lane 0's s). Both lanes get `passing_allowed` if any zone is given; use
/// [`Road::passing_at`] for the per-stretch answer. Sources: both lanes.
pub fn two_lane(length: f32, limit: f32, passing: &[(f32, f32)]) -> Road {
    let mut r = Road::default();
    let a = r.push(Lane::new(LaneKind::Through, length, limit));
    let b = r.push(Lane::new(LaneKind::Oncoming, length, limit));
    for (x, y) in [(a, b), (b, a)] {
        let l = &mut r.lanes[x as usize];
        l.oncoming = y;
        l.oncoming_offset = length;
        l.passing_allowed = !passing.is_empty();
    }
    r.passing_zones = passing.to_vec();
    r.sources = vec![a, b];
    r
}

/// Check a road graph: ids in range, `left`/`right` symmetric, zone connectors in range, conflict
/// matrix symmetric, merge targets valid, signal indices valid.
pub fn validate(r: &Road) -> Result<(), String> {
    let nl = r.lanes.len();
    let ok = |id: LaneId| id == NONE || (id as usize) < nl;
    for (i, l) in r.lanes.iter().enumerate() {
        let ids = [l.left, l.right, l.next, l.next_alt[0], l.next_alt[1], l.next_alt[2], l.merge_into, l.oncoming];
        if ids.iter().any(|&x| !ok(x)) {
            return Err(format!("lane {i}: id out of range"));
        }
        if l.length <= 0.0 || l.speed_limit <= 0.0 {
            return Err(format!("lane {i}: non-positive length or limit"));
        }
        // An acceleration lane that ends into its left neighbour sees that lane, but the through lane
        // does not list it (see `onramp`), so that one pointer is not mirrored.
        let one_way = l.merge_into != NONE && l.merge_into == l.left;
        if l.left != NONE && !one_way && r.lanes[l.left as usize].right != i as LaneId {
            return Err(format!("lane {i}: left neighbour does not point back"));
        }
        if l.right != NONE && r.lanes[l.right as usize].left != i as LaneId {
            return Err(format!("lane {i}: right neighbour does not point back"));
        }
        if l.merge_into != NONE {
            let t = &r.lanes[l.merge_into as usize];
            let end = l.length + l.merge_offset;
            if end < 0.0 || end > t.length + 1e-3 {
                return Err(format!("lane {i}: merge end {end} outside target"));
            }
        }
        if l.oncoming != NONE && r.lanes[l.oncoming as usize].oncoming != i as LaneId {
            return Err(format!("lane {i}: oncoming not mutual"));
        }
        if l.zone != NONE && l.zone as usize >= r.zones.len() {
            return Err(format!("lane {i}: zone out of range"));
        }
        if let StopControl::Signal(k) = l.stop {
            if k as usize >= r.signals.len() {
                return Err(format!("lane {i}: signal out of range"));
            }
        }
    }
    for (zi, z) in r.zones.iter().enumerate() {
        let n = z.n as usize;
        if n > ZONE_MAX {
            return Err(format!("zone {zi}: too many connectors"));
        }
        if z.connectors[..n].iter().any(|&c| c == NONE || c as usize >= nl) {
            return Err(format!("zone {zi}: connector out of range"));
        }
        for i in 0..ZONE_MAX {
            for j in 0..ZONE_MAX {
                let (a, b) = ((z.conflicts[i] >> j) & 1, (z.conflicts[j] >> i) & 1);
                if a != b {
                    return Err(format!("zone {zi}: conflicts not symmetric at {i},{j}"));
                }
                if a == 1 && (i >= n || j >= n || i == j) {
                    return Err(format!("zone {zi}: conflict outside connectors at {i},{j}"));
                }
            }
        }
    }
    if r.sources.iter().any(|&s| s == NONE || s as usize >= nl) {
        return Err("source out of range".into());
    }
    Ok(())
}

/// Ring of `n` same-direction lanes of `length` m forming a closed loop (soak and stop-and-go waves).
pub fn ring(n: usize, length: f32, limit: f32) -> Road {
    let mut r = freeway(n, length, limit);
    for l in 0..n {
        r.lanes[l].next = l as LaneId;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(a: usize, k: usize) -> usize {
        3 * a + k
    }
    fn dest(r: &Road, c: usize) -> LaneId {
        r.lane(r.zones[0].connectors[c]).next
    }

    #[test]
    fn all_builders_validate() {
        let m = 65.0 * MPH;
        assert_eq!(validate(&freeway(3, 1000.0, m)), Ok(()));
        assert_eq!(validate(&ring(2, 500.0, m)), Ok(()));
        assert_eq!(validate(&onramp(3, 2000.0, m, 500.0, 200.0, 250.0)), Ok(()));
        assert_eq!(validate(&lane_drop(3, 2000.0, m, 1000.0, 150.0)), Ok(()));
        for c in [ZoneControl::Priority, ZoneControl::AllWayStop, ZoneControl::Signal] {
            assert_eq!(validate(&four_way(c, 200.0, 35.0 * MPH)), Ok(()));
        }
        assert_eq!(validate(&roundabout(20.0, 4, 100.0, 35.0 * MPH)), Ok(()));
        assert_eq!(validate(&two_lane(3000.0, 55.0 * MPH, &[(500.0, 900.0)])), Ok(()));
    }

    #[test]
    fn validate_rejects_bad() {
        let mut r = freeway(2, 100.0, 20.0);
        r.lanes[0].left = 7;
        assert!(validate(&r).is_err());
        let mut r = freeway(3, 100.0, 20.0);
        r.lanes[0].left = 2; // lane 2's right is 1, not 0: not mirrored
        assert!(validate(&r).is_err());
        let mut r = four_way(ZoneControl::Priority, 100.0, 15.0);
        r.zones[0].conflicts[0] |= 1; // a connector conflicting with itself
        assert!(validate(&r).is_err());
    }

    #[test]
    fn onramp_offsets() {
        let r = onramp(3, 2000.0, 29.0, 500.0, 200.0, 250.0);
        assert_eq!(r.lanes.len(), 4);
        let ramp = r.lane(3);
        assert_eq!(ramp.kind, LaneKind::OnRamp);
        assert_eq!(ramp.length, 450.0);
        assert_eq!(ramp.merge_into, 0);
        assert_eq!(ramp.merge_offset, 300.0);
        assert_eq!(ramp.left, 0);
        assert_eq!(r.lane(0).right, NONE);
        // acceleration lane runs on lane 0 from s = ramp_at to ramp_at + accel_len
        assert_eq!(200.0 + ramp.merge_offset, 500.0);
        assert_eq!(ramp.length + ramp.merge_offset, 750.0);
        assert_eq!(*r.sources.last().unwrap(), 3);
    }

    #[test]
    fn lane_drop_ends_into_lane1() {
        let r = lane_drop(3, 2000.0, 29.0, 1000.0, 150.0);
        assert_eq!(r.lane(0).kind, LaneKind::Drop);
        assert_eq!(r.lane(0).length, 1000.0);
        assert_eq!((r.lane(0).merge_into, r.lane(0).merge_offset), (1, 0.0));
        assert_eq!(r.lane(1).length, 2000.0);
        assert_eq!(r.sources.len(), 3);
    }

    #[test]
    fn four_way_conflicts() {
        let r = four_way(ZoneControl::Priority, 200.0, 15.0);
        let z = &r.zones[0];
        assert_eq!(z.n, 12);
        let has = |i: usize, j: usize| (z.conflicts[i] >> j) & 1 == 1;
        // N through crosses E through and W through; opposing throughs do not conflict
        assert!(has(conn(0, 1), conn(1, 1)) && has(conn(1, 1), conn(0, 1)));
        assert!(has(conn(0, 1), conn(3, 1)));
        assert!(!has(conn(0, 1), conn(2, 1)));
        assert!(!has(conn(1, 1), conn(3, 1)));
        // opposing lefts pass each other
        assert!(!has(conn(0, 2), conn(2, 2)));
        assert!(!has(conn(1, 2), conn(3, 2)));
        // left crosses the opposing through
        assert!(has(conn(0, 2), conn(2, 1)));
        // every right turn conflicts only with movements that exit into the same outbound lane
        for a in 0..4 {
            let i = conn(a, 0);
            for j in 0..12 {
                assert_eq!(has(i, j), j / 3 != a && dest(&r, i) == dest(&r, j), "right {a} vs {j}");
            }
            // the opposing left merges with it
            assert!(has(i, conn((a + 2) % 4, 2)));
        }
        // crossing positions lie inside the connectors
        for i in 0..12 {
            for j in 0..12 {
                if has(i, j) {
                    let len = r.lane(z.connectors[i]).length;
                    assert!(z.cross_s[i][j] > 0.0 && z.cross_s[i][j] <= len + 1e-3);
                }
            }
        }
    }

    #[test]
    fn four_way_controls_and_wiring() {
        let r = four_way(ZoneControl::Priority, 200.0, 15.0);
        assert_eq!(r.lane(0).stop, StopControl::Stop);
        assert_eq!(r.lane(1).stop, StopControl::None);
        assert_eq!(r.sources, vec![0, 1, 2, 3]);
        assert_eq!(r.lane(0).next, 9);
        assert_eq!(r.lane(0).next_alt, [8, 10, NONE]);
        assert_eq!(r.lane(8 + 3).movement, Movement::MajorRight); // arm 1, right
        assert_eq!(r.lane(8 + 1).movement, Movement::MinorThrough);
        // through connector is 14 m, left longer than right
        assert!((r.lane(9).length - 14.0).abs() < 1e-3);
        assert!(r.lane(10).length > r.lane(8).length);
        let s = four_way(ZoneControl::Signal, 200.0, 15.0);
        assert_eq!(s.signals.len(), 2);
        assert_eq!(s.lane(1).stop, StopControl::Signal(0));
        assert_eq!(s.lane(0).stop, StopControl::Signal(1));
        for t in 0..70 {
            let t = t as f32;
            let both = s.signals[0].aspect(t) != Aspect::Red && s.signals[1].aspect(t) != Aspect::Red;
            assert!(!both, "both open at {t}");
        }
        assert_eq!(four_way(ZoneControl::AllWayStop, 200.0, 15.0).lane(1).stop, StopControl::Stop);
    }

    #[test]
    fn roundabout_circumference() {
        let r = roundabout(20.0, 4, 100.0, 35.0 * MPH);
        let ring_sum: f32 = (0..4).map(|i| r.lane(i).length).sum();
        assert!((ring_sum - 2.0 * std::f32::consts::PI * 20.0).abs() < 1e-3);
        assert!((r.lane(0).speed_limit - 25.0 * MPH).abs() < 1e-6);
        assert_eq!(r.zones.len(), 4);
        assert_eq!(r.sources, vec![4, 5, 6, 7]);
        // walking `next` around the ring returns to the start after `arms` steps
        let mut l = 0;
        for _ in 0..4 {
            l = r.lane(l).next;
        }
        assert_eq!(l, 0);
        assert_eq!(r.lane(4).stop, StopControl::Yield);
        assert_eq!(r.lane(r.lane(4).next).movement, Movement::RoundaboutEntry);
        assert_eq!(r.lane(r.lane(4).next).next, 0);
        assert_eq!(r.lane(0).next_alt[0], 9); // exit to arm 1's outbound lane
        // entry 0 conflicts with the ring piece before it
        let z = &r.zones[0];
        assert_eq!(z.connectors[1], 3);
        assert_eq!(z.conflicts[0], 2);
    }

    #[test]
    fn two_lane_layout() {
        let r = two_lane(3000.0, 25.0, &[(500.0, 900.0)]);
        assert_eq!(r.lane(1).kind, LaneKind::Oncoming);
        assert_eq!((r.lane(0).oncoming, r.lane(1).oncoming), (1, 0));
        assert_eq!(r.lane(0).oncoming_offset, 3000.0);
        assert!(r.lane(0).passing_allowed);
        assert!(r.passing_at(0, 600.0) && !r.passing_at(0, 1000.0));
        assert!(r.passing_at(1, 3000.0 - 600.0));
        assert!(!two_lane(1000.0, 25.0, &[]).lane(0).passing_allowed);
    }
}
