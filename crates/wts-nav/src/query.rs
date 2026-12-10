//! The queries traffic runs: nearest lane, a route, and the lane ahead.
//!
//! [`Graph::nearest`] and [`Graph::ahead`] allocate nothing. [`Graph::route`]
//! works in a caller-owned [`RouteScratch`] and allocates only while that
//! scratch grows to the graph's size on its first use.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::alt::{WIDTH, bound};
use crate::build::cell_slot;
use crate::{CELL_SIZE, CELLS, Edge, Graph, NONE, SECTOR_SIZE, kind, link};

/// Cost of moving to the neighbor lane, in meters of route. At least the lane
/// width, so the straight-line estimate never overstates what is left.
pub const LANE_CHANGE_COST: f32 = 5.0;
/// Rings of grid cells searched around a position (2 km).
const MAX_RING: i32 = 32;
/// Lanes beside the start a route search tracks (reached by lane changes alone).
const BESIDE: usize = 16;
/// A parent entry with this bit names lane `parent & !BESIDE_TAG` beside the start.
const BESIDE_TAG: u32 = 1 << 31;

/// A position on a lane.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub edge: u32,
    /// Distance along the edge.
    pub s: f32,
    /// Distance from the queried position (y scaled by the query's weight).
    pub distance: f32,
    pub position: [f64; 3],
}

/// A point of the lane ahead.
#[derive(Clone, Copy, Debug, Default)]
pub struct LanePoint {
    pub position: [f64; 3],
    pub edge: u32,
    /// Distance from where the look-ahead started.
    pub distance: f32,
}

/// Search state of one edge, kept together so a visit touches one cache line.
#[derive(Clone, Copy, Default)]
struct Visit {
    cost: f32,
    estimate: f32,
    parent: u32,
    /// `run << 1 | closed`.
    state: u32,
}

/// Working memory of [`Graph::route`], reused between calls.
#[derive(Default)]
pub struct RouteScratch {
    visits: Vec<Visit>,
    run: u32,
    heap: BinaryHeap<Reverse<u64>>,
    /// Plan through hidden and secret items too (job offers need a road distance, not the GPS rule).
    allow_hidden: bool,
}

impl RouteScratch {
    /// Working memory for a search that may also use hidden and secret items.
    pub fn allowing_hidden() -> Self {
        Self { allow_hidden: true, ..Self::default() }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RouteInfo {
    /// Meters driven, lane change costs and ferry crossings included.
    pub length: f64,
    /// Edges taken out of the queue.
    pub expanded: u32,
}

impl Graph {
    #[inline]
    fn cell(&self, gx: i32, gz: i32) -> Option<(u32, u32)> {
        let key = u64::from(gx as u32) << 32 | u64::from(gz as u32);
        let mask = self.cells.len() - 1;
        let mut slot = cell_slot(key, self.cells.len().trailing_zeros());
        loop {
            let c = &self.cells[slot];
            if c.count == 0 {
                return None;
            }
            if c.key == key {
                return Some((c.start, c.count));
            }
            slot = (slot + 1) & mask;
        }
    }

    /// The lane nearest a world position. `y_weight` scales height
    /// differences: 1 picks the right level of a stacked interchange, 0
    /// ignores height (for a position known only on the ground plane).
    pub fn nearest(&self, p: [f64; 3], y_weight: f32) -> Option<Hit> {
        self.nearest_with(p, y_weight, 0)
    }

    /// [`Graph::nearest`] among the lanes that have every flag of `need` set
    /// (`eflag::MAIN` for a lane a route can start or end on).
    pub fn nearest_with(&self, p: [f64; 3], y_weight: f32, need: u16) -> Option<Hit> {
        self.nearest_by(p, y_weight, |e| e.flags & need == need)
    }

    /// [`Graph::nearest_with`] leaving out the lanes in `skip` (edge numbers): the next nearest lane after those already tried.
    pub fn nearest_excluding(&self, p: [f64; 3], y_weight: f32, need: u16, skip: &[u32]) -> Option<Hit> {
        let base = self.edges.as_ptr();
        self.nearest_by(p, y_weight, |e| {
            // SAFETY: `keep` is only handed edges of `self.edges`.
            let id = unsafe { (e as *const Edge).offset_from(base) } as u32;
            e.flags & need == need && !skip.contains(&id)
        })
    }

    /// [`Graph::nearest`] among the lanes `keep` accepts.
    pub fn nearest_by(&self, p: [f64; 3], y_weight: f32, keep: impl Fn(&Edge) -> bool) -> Option<Hit> {
        if self.cells.is_empty() {
            return None;
        }
        let gx = (p[0] / CELL_SIZE).floor() as i32;
        let gz = (p[2] / CELL_SIZE).floor() as i32;
        let (fx, fz) = (p[0] - f64::from(gx) * CELL_SIZE, p[2] - f64::from(gz) * CELL_SIZE);
        let border = fx.min(CELL_SIZE - fx).min(fz).min(CELL_SIZE - fz) as f32;
        let mut best = f32::INFINITY;
        let mut found: Option<(usize, f32, i32, i32)> = None;
        for ring in 0..=MAX_RING {
            if ring > 0 {
                let reach = border + (ring - 1) as f32 * CELL_SIZE as f32;
                if best <= reach * reach {
                    break;
                }
            }
            for dz in -ring..=ring {
                let step = if dz.abs() == ring { 1 } else { (2 * ring).max(1) };
                let mut dx = -ring;
                while dx <= ring {
                    let (cx, cz) = (gx + dx, gz + dz);
                    if let Some((start, count)) = self.cell(cx, cz) {
                        let (sx, sz) = (cx.div_euclid(CELLS), cz.div_euclid(CELLS));
                        let q = [(p[0] - f64::from(sx) * SECTOR_SIZE) as f32, p[1] as f32, (p[2] - f64::from(sz) * SECTOR_SIZE) as f32];
                        for i in start as usize..(start + count) as usize {
                            let s = &self.segs[i];
                            let d = [s.b[0] - s.a[0], (s.b[1] - s.a[1]) * y_weight, s.b[2] - s.a[2]];
                            let w = [q[0] - s.a[0], (q[1] - s.a[1]) * y_weight, q[2] - s.a[2]];
                            let dd = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
                            let t = if dd > 0.0 { ((w[0] * d[0] + w[1] * d[1] + w[2] * d[2]) / dd).clamp(0.0, 1.0) } else { 0.0 };
                            let r = [w[0] - d[0] * t, w[1] - d[1] * t, w[2] - d[2] * t];
                            let d2 = r[0] * r[0] + r[1] * r[1] + r[2] * r[2];
                            if d2 < best && keep(&self.edges[s.edge as usize]) {
                                best = d2;
                                found = Some((i, t, sx, sz));
                            }
                        }
                    }
                    dx += step;
                }
            }
        }
        let (i, t, sx, sz) = found?;
        let s = &self.segs[i];
        let at = [0, 1, 2].map(|k| s.a[k] + (s.b[k] - s.a[k]) * t);
        let len = ((s.b[0] - s.a[0]).powi(2) + (s.b[1] - s.a[1]).powi(2) + (s.b[2] - s.a[2]).powi(2)).sqrt();
        Some(Hit {
            edge: s.edge,
            s: s.s0 + len * t,
            distance: best.sqrt(),
            position: [f64::from(sx) * SECTOR_SIZE + f64::from(at[0]), f64::from(at[1]), f64::from(sz) * SECTOR_SIZE + f64::from(at[2])],
        })
    }

    /// The lanes one lane width to the left and right of a hit, whatever way
    /// they run. A position on a road's middle line is as near to the lane
    /// that leaves as to the one that arrives; a caller that needs a route can
    /// try these when the nearest lane gives none.
    pub fn beside(&self, hit: Hit, y_weight: f32) -> [Option<Hit>; 2] {
        let pts = self.local_points(hit.edge);
        let mut along = [0.0f32, 0.0];
        let mut left = hit.s;
        for w in pts.windows(2) {
            let d = [w[1][0] - w[0][0], w[1][2] - w[0][2]];
            let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
            if len > 0.0 {
                along = [d[0] / len, d[1] / len];
            }
            if left <= len {
                break;
            }
            left -= len;
        }
        [-1.0f64, 1.0].map(|side| {
            let p = [hit.position[0] - f64::from(along[1]) * 4.5 * side, hit.position[1], hit.position[2] + f64::from(along[0]) * 4.5 * side];
            self.nearest(p, y_weight).filter(|h| h.edge != hit.edge && h.distance < 2.5)
        })
    }

    /// The first lane continuation of an edge, if any.
    pub fn first_continuation(&self, edge: u32) -> Option<u32> {
        self.successors(edge).iter().find(|&&v| link::kind(v) == link::CONTINUE).map(|&v| link::edge(v))
    }

    /// Writes the centerline for the next `meters` from distance `s` along
    /// `edge` into `out` and returns how many points were written. `next`
    /// picks the edge that follows each one (a route, a turn decision);
    /// returning `None` ends the look-ahead there. The first point is the
    /// start position; the last one lies exactly `meters` ahead unless the
    /// lane ended or `out` filled up first.
    pub fn ahead(&self, edge: u32, s: f32, meters: f32, next: &mut dyn FnMut(&Graph, u32) -> Option<u32>, out: &mut [LanePoint]) -> usize {
        let mut n = 0;
        let mut edge = edge;
        let mut skip = s.max(0.0);
        let mut done = 0.0f32;
        loop {
            let e = &self.edges[edge as usize];
            if e.kind >= kind::FERRY {
                return n;
            }
            let o = self.origin(e.sector);
            let pts = self.local_points(edge);
            let world = |p: [f32; 3]| [o[0] + f64::from(p[0]), f64::from(p[1]), o[1] + f64::from(p[2])];
            for w in pts.windows(2) {
                let len = ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2) + (w[1][2] - w[0][2]).powi(2)).sqrt();
                if skip >= len && len > 0.0 {
                    skip -= len;
                    continue;
                }
                let lerp = |t: f32| [0, 1, 2].map(|k| w[0][k] + (w[1][k] - w[0][k]) * t);
                if n == 0 {
                    if out.is_empty() {
                        return 0;
                    }
                    out[0] = LanePoint { position: world(lerp(if len > 0.0 { skip / len } else { 0.0 })), edge, distance: 0.0 };
                    n = 1;
                }
                let left = len - skip;
                if done + left >= meters {
                    if n < out.len() {
                        out[n] = LanePoint { position: world(lerp(if len > 0.0 { (skip + meters - done) / len } else { 1.0 })), edge, distance: meters };
                        n += 1;
                    }
                    return n;
                }
                done += left;
                skip = 0.0;
                if n >= out.len() {
                    return n;
                }
                out[n] = LanePoint { position: world(w[1]), edge, distance: done };
                n += 1;
            }
            match next(self, edge) {
                Some(following) => edge = following,
                None => return n,
            }
        }
    }

    #[inline]
    fn start_distance(&self, edge: u32, goal: [f64; 3]) -> f32 {
        let p = self.point(edge, 0);
        ((p[0] - goal[0]).powi(2) + (p[1] - goal[1]).powi(2) + (p[2] - goal[2]).powi(2)).sqrt() as f32
    }

    /// Shortest route between two lane positions (A* over lane edges; the
    /// estimate is the landmark bound of [`crate::alt`], or the straight-line
    /// distance for a graph without landmark tables). `path` receives the edges in
    /// driving order, both ends included.
    ///
    /// A lane change keeps the distance along the lane, so a lane reached from
    /// the start by lane changes alone is entered at `from.s` or later. A target
    /// on such a lane but behind `from.s` (the start lane included) is reached by
    /// driving on and coming back, never by changing lanes backward.
    pub fn route(&self, from: Hit, to: Hit, scratch: &mut RouteScratch, path: &mut Vec<u32>) -> Option<RouteInfo> {
        wts_trace::zone!("nav route");
        path.clear();
        if from.edge == to.edge && to.s >= from.s {
            path.push(from.edge);
            return Some(RouteInfo { length: f64::from(to.s - from.s), expanded: 0 });
        }
        let n = self.edges.len();
        if scratch.visits.len() != n {
            scratch.visits = vec![Visit::default(); n];
            scratch.run = 0;
        }
        scratch.run += 1;
        if scratch.run >= 1 << 30 {
            scratch.visits.fill(Visit::default());
            scratch.run = 1;
        }
        let run = scratch.run;
        let allow_hidden = scratch.allow_hidden;
        let visits = &mut scratch.visits;
        let heap = &mut scratch.heap;
        heap.clear();
        // Spec world-content-2.md section 22.1: the planner never enters a hidden or secret item (offers set allow_hidden).
        let hidden = |t: u32| self.edges[t as usize].flags & crate::eflag::HIDDEN != 0 && t != to.edge && !allow_hidden;
        // The lanes the start reaches by lane changes alone: (edge, cost at its start, index of the lane changed from).
        let mut beside = [(NONE, 0.0f32, NONE); BESIDE];
        beside[0] = (from.edge, -from.s, NONE);
        let mut beside_len = 1;
        let mut i = 0;
        while i < beside_len {
            let (e, cost, _) = beside[i];
            for &v in self.successors(e) {
                let t = link::edge(v);
                if link::kind(v) != link::CONTINUE && beside_len < BESIDE && !hidden(t) && !beside[..beside_len].iter().any(|b| b.0 == t) {
                    beside[beside_len] = (t, cost + LANE_CHANGE_COST, i as u32);
                    beside_len += 1;
                }
            }
            i += 1;
        }
        let behind = to.s < from.s && beside[..beside_len].iter().any(|b| b.0 == to.edge);
        let goal = self.point(to.edge, 0);
        // Every cost is at least `-from.s`; the shift keeps the queue keys non-negative, so their bits sort like the floats.
        let shift = from.s.max(0.0);
        let pack = |f: f32, e: u32| u64::from((f + shift).max(0.0).to_bits()) << 32 | u64::from(e);
        // Landmark bounds when the graph carries them, else the straight line.
        let landmarks = self.alt.len() == n * WIDTH;
        let mut goal_row = [0.0f32; WIDTH];
        if landmarks {
            goal_row.copy_from_slice(&self.alt[to.edge as usize * WIDTH..to.edge as usize * WIDTH + WIDTH]);
        }
        let estimate = |e: u32| if landmarks { bound(&self.alt, e as usize, &goal_row) } else { self.start_distance(e, goal) };
        let relax = |visits: &mut [Visit], heap: &mut BinaryHeap<Reverse<u64>>, t: u32, ng: f32, parent: u32| {
            let ti = t as usize;
            if hidden(t) {
                return;
            }
            let seen = visits[ti].state >> 1 == run;
            if seen && (visits[ti].state & 1 == 1 || visits[ti].cost <= ng) {
                return;
            }
            if !seen {
                let h = estimate(t);
                if h == f32::INFINITY {
                    // No route from there to the goal.
                    return;
                }
                visits[ti].estimate = h;
            }
            visits[ti].state = run << 1;
            visits[ti].cost = ng;
            visits[ti].parent = parent;
            heap.push(Reverse(pack(ng + visits[ti].estimate, t)));
        };
        if behind {
            // Leave the start's lanes forward; the lanes themselves stay open to be entered again.
            for (k, &(e, cost, _)) in beside[..beside_len].iter().enumerate() {
                let length = self.edges[e as usize].length;
                for &v in self.successors(e) {
                    if link::kind(v) == link::CONTINUE {
                        relax(visits, heap, link::edge(v), cost + length, BESIDE_TAG | k as u32);
                    }
                }
            }
        } else {
            relax(visits, heap, from.edge, -from.s, NONE);
        }
        let mut expanded = 0;
        while let Some(Reverse(top)) = heap.pop() {
            let e = top as u32;
            let ei = e as usize;
            if visits[ei].state == (run << 1 | 1) {
                continue;
            }
            if e == to.edge {
                path.push(e);
                let mut at = visits[ei].parent;
                while at != NONE && path.len() <= n + BESIDE {
                    if at & BESIDE_TAG != 0 {
                        // Back through the lane changes to the start.
                        let mut k = (at & !BESIDE_TAG) as usize;
                        loop {
                            path.push(beside[k].0);
                            if beside[k].2 == NONE {
                                break;
                            }
                            k = beside[k].2 as usize;
                        }
                        break;
                    }
                    path.push(at);
                    at = visits[at as usize].parent;
                }
                path.reverse();
                return Some(RouteInfo { length: f64::from(visits[ei].cost) + f64::from(to.s), expanded });
            }
            visits[ei].state = run << 1 | 1;
            expanded += 1;
            let g = visits[ei].cost;
            let edge = &self.edges[ei];
            for &v in &self.succ[edge.succ_start as usize..edge.succ_start as usize + edge.succ_count as usize] {
                let step = if link::kind(v) == link::CONTINUE { edge.length } else { LANE_CHANGE_COST };
                relax(visits, heap, link::edge(v), g + step, e);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edge, SectorInfo};

    /// Two parallel lanes A (z 0) and B (z 4), 100 m along +x, joined by lane
    /// changes both ways; a loop lane L runs from the end of A back to the start of B.
    fn two_lanes() -> Graph {
        let lane = |first_point: u32, succ_start: u32, succ_count: u8, length: f32| Edge { first_point, succ_start, succ_count, length, point_count: 2, ..bytemuck::Zeroable::zeroed() };
        let loop_len = (100.0f32 * 100.0 + 16.0).sqrt();
        Graph {
            sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 3, point_start: 0, point_count: 6 }].into(),
            points: vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [0.0, 0.0, 4.0], [100.0, 0.0, 4.0], [100.0, 0.0, 0.0], [0.0, 0.0, 4.0]].into(),
            edges: vec![lane(0, 0, 2, 100.0), lane(2, 2, 1, 100.0), lane(4, 3, 1, loop_len)].into(),
            succ: vec![2, link::CHANGE_LEFT << link::SHIFT | 1, link::CHANGE_RIGHT << link::SHIFT, 1].into(),
            ..Graph::default()
        }
    }

    fn hit(edge: u32, s: f32) -> Hit {
        Hit { edge, s, distance: 0.0, position: [0.0; 3] }
    }

    #[test]
    fn route_never_drives_backward_through_a_lane_change() {
        let g = two_lanes();
        let loop_len = f64::from((100.0f32 * 100.0 + 16.0).sqrt());
        let (mut scratch, mut path) = (RouteScratch::default(), Vec::new());
        // Changing lanes ahead of the start is fine.
        let r = g.route(hit(0, 10.0), hit(1, 80.0), &mut scratch, &mut path).expect("route");
        assert_eq!(path, [0, 1]);
        assert!((r.length - 75.0).abs() < 1e-3, "{}", r.length);
        // The target lies beside and behind the start: around the loop, not 70 m backward.
        let r = g.route(hit(0, 80.0), hit(1, 10.0), &mut scratch, &mut path).expect("route");
        assert_eq!(path, [0, 2, 1]);
        assert!((r.length - (20.0 + loop_len + 10.0)).abs() < 1e-3, "{}", r.length);
        // Behind on the start lane itself: around the loop and back over, not A -> B -> A in place.
        let r = g.route(hit(0, 80.0), hit(0, 10.0), &mut scratch, &mut path).expect("route");
        assert_eq!(path, [0, 2, 1, 0]);
        assert!((r.length - (20.0 + loop_len + 5.0 + 10.0)).abs() < 1e-3, "{}", r.length);
    }
}
