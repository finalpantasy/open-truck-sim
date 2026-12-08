//! A job's route as a line for the map, and how far along it the truck is.
//!
//! The search is `wts_nav::Graph::route` (A* over lanes with landmark
//! bounds). [`search`] is what a worker job runs; the frame loop only reads
//! the finished [`Route`] and moves a [`Tracker`] along it, which looks at a
//! few segments around where it was and allocates nothing.

use wts_nav::query::{Hit, RouteScratch};
use wts_nav::{Graph, eflag, link};

/// A point this close to the line through its neighbours is dropped, metres.
const THIN: f32 = 0.3;

#[derive(Default)]
pub struct Line {
    /// Map position of each point: x (east) and z (south), metres.
    pub pts: Vec<[f32; 2]>,
    /// Metres from the first point to each point.
    pub along: Vec<f64>,
}

/// A bend sharper than this (degrees) is rounded.
const ROUND_ABOVE_DEG: f32 = 8.0;
/// The most of a bend's two sides that rounding takes, metres.
const ROUND_REACH_M: f32 = 9.0;

impl Line {
    pub fn length(&self) -> f64 {
        self.along.last().copied().unwrap_or(0.0)
    }

    /// A copy that runs on to `p` (when `p` is not already at its end): the
    /// part from the last lane to the unloading place, for the maps.
    pub fn with_end(&self, p: [f32; 2]) -> Line {
        let mut out = Line { pts: self.pts.clone(), along: self.along.clone() };
        if let Some(&last) = out.pts.last() {
            let step = f64::from((p[0] - last[0]).hypot(p[1] - last[1]));
            if step > 0.5 {
                out.along.push(self.length() + step);
                out.pts.push(p);
            }
        }
        out
    }

    /// Rounds the sharp bends where lanes meet (the lane points there are far
    /// apart, so the polyline cuts a junction corner square): each bend over
    /// [`ROUND_ABOVE_DEG`] becomes a quadratic curve through the corner as its
    /// control point, taking at most [`ROUND_REACH_M`] (and 45 percent of the
    /// side) from each side. Ends stay where they are.
    fn round_corners(&mut self) {
        let n = self.pts.len();
        if n < 3 {
            return;
        }
        let mut pts: Vec<[f32; 2]> = Vec::with_capacity(n + 24);
        pts.push(self.pts[0]);
        for i in 1..n - 1 {
            let (a, p, b) = (self.pts[i - 1], self.pts[i], self.pts[i + 1]);
            let (ux, uz, vx, vz) = (p[0] - a[0], p[1] - a[1], b[0] - p[0], b[1] - p[1]);
            let (lu, lv) = (ux.hypot(uz), vx.hypot(vz));
            if lu < 1e-3 || lv < 1e-3 {
                pts.push(p);
                continue;
            }
            let cos = ((ux * vx + uz * vz) / (lu * lv)).clamp(-1.0, 1.0);
            if cos.acos().to_degrees() <= ROUND_ABOVE_DEG {
                pts.push(p);
                continue;
            }
            let r = ROUND_REACH_M.min(0.45 * lu).min(0.45 * lv);
            let (s, e) = ([p[0] - ux / lu * r, p[1] - uz / lu * r], [p[0] + vx / lv * r, p[1] + vz / lv * r]);
            pts.push(s);
            for k in 1..6 {
                let t = k as f32 / 6.0;
                let (w0, w1, w2) = ((1.0 - t) * (1.0 - t), 2.0 * (1.0 - t) * t, t * t);
                pts.push([w0 * s[0] + w1 * p[0] + w2 * e[0], w0 * s[1] + w1 * p[1] + w2 * e[1]]);
            }
            pts.push(e);
        }
        pts.push(self.pts[n - 1]);
        self.along.clear();
        let mut m = 0.0f64;
        for (i, p) in pts.iter().enumerate() {
            if i > 0 {
                m += f64::from((p[0] - pts[i - 1][0]).hypot(p[1] - pts[i - 1][1]));
            }
            self.along.push(m);
        }
        self.pts = pts;
    }

    /// The point `m` metres from the start (clamped to the line).
    pub fn at(&self, m: f64) -> Option<[f64; 2]> {
        let last = self.pts.len().checked_sub(1)?;
        if last == 0 {
            return Some([f64::from(self.pts[0][0]), f64::from(self.pts[0][1])]);
        }
        let i = self.along.partition_point(|&a| a <= m).clamp(1, last);
        let (a, b) = (self.pts[i - 1], self.pts[i]);
        let span = (self.along[i] - self.along[i - 1]).max(1e-6);
        let t = ((m - self.along[i - 1]) / span).clamp(0.0, 1.0);
        Some([f64::from(a[0]) + f64::from(b[0] - a[0]) * t, f64::from(a[1]) + f64::from(b[1] - a[1]) * t])
    }
}

pub struct Route {
    /// Lanes in driving order.
    pub path: Vec<u32>,
    pub line: Line,
    /// Metres the search counted (lane changes and ferries included).
    pub length: f64,
    pub from: Hit,
    pub to: Hit,
    /// Lanes the search took out of its queue, and how long it ran.
    pub expanded: u32,
    pub search_ms: f64,
}

fn continues(graph: &Graph, a: u32, b: u32) -> bool {
    graph.successors(a).iter().any(|&v| link::edge(v) == b && link::kind(v) == link::CONTINUE)
}

/// The line of a lane path between two lane positions. A lane left by a lane
/// change is not drawn: the lane beside it covers the same stretch of road.
pub fn line(graph: &Graph, path: &[u32], from: &Hit, to: &Hit) -> Line {
    let mut raw: Vec<[f32; 2]> = Vec::new();
    let last = path.len().saturating_sub(1);
    for (k, &e) in path.iter().enumerate() {
        if k < last && !continues(graph, e, path[k + 1]) {
            if k == 0 {
                raw.push([from.position[0] as f32, from.position[2] as f32]);
            }
            continue;
        }
        let n = graph.edges[e as usize].point_count as usize;
        let (lo, hi) = (if k == 0 { f64::from(from.s) } else { f64::NEG_INFINITY }, if k == last { f64::from(to.s) } else { f64::INFINITY });
        let mut s = 0.0f64;
        let mut prev: Option<[f64; 3]> = None;
        if k == 0 {
            raw.push([from.position[0] as f32, from.position[2] as f32]);
        }
        for i in 0..n {
            let p = graph.point(e, i);
            if let Some(q) = prev {
                s += ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
            }
            prev = Some(p);
            if s > lo && s < hi {
                raw.push([p[0] as f32, p[2] as f32]);
            }
        }
        if k == last {
            raw.push([to.position[0] as f32, to.position[2] as f32]);
        }
    }
    // Thinned: the farthest point that keeps every point between within THIN of the chord.
    let mut out = Line::default();
    let mut anchor = 0;
    if let Some(&first) = raw.first() {
        out.pts.push(first);
        out.along.push(0.0);
    }
    while anchor + 1 < raw.len() {
        let mut end = anchor + 1;
        'grow: while end + 1 < raw.len() {
            let (a, b) = (raw[anchor], raw[end + 1]);
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let len = dx.hypot(dz).max(1e-6);
            for p in &raw[anchor + 1..=end] {
                if ((p[0] - a[0]) * dz - (p[1] - a[1]) * dx).abs() / len > THIN {
                    break 'grow;
                }
            }
            end += 1;
        }
        let (a, b) = (raw[anchor], raw[end]);
        let step = f64::from((b[0] - a[0]).hypot(b[1] - a[1]));
        if step > 0.0 {
            out.along.push(out.along.last().copied().unwrap_or(0.0) + step);
            out.pts.push(b);
        }
        anchor = end;
    }
    out.round_corners();
    out
}

/// The shortest route from `from` to `to`. Runs on a worker.
///
/// A start on a hidden or secret lane (a truck standing in a yard, whose own roads are hidden from the map)
/// searches like the offers do, through hidden items too: the planner's refusal (world-content-2.md 22.1) would
/// leave the truck no way out, and the offer it was made from was priced the same way.
pub fn search(graph: &Graph, from: Hit, to: Hit, scratch: &mut RouteScratch) -> Option<Route> {
    let t = std::time::Instant::now();
    let mut path = Vec::new();
    let in_yard = graph.edges.get(from.edge as usize).is_some_and(|e| e.flags & eflag::HIDDEN != 0);
    let info = if in_yard { graph.route(from, to, &mut RouteScratch::allowing_hidden(), &mut path)? } else { graph.route(from, to, scratch, &mut path)? };
    let line = line(graph, &path, &from, &to);
    Some(Route { path, line, length: info.length, from, to, expanded: info.expanded, search_ms: t.elapsed().as_secs_f64() * 1e3 })
}

/// The route from the lane of the drivable network nearest to `position`.
pub fn search_from(graph: &Graph, position: [f64; 3], to: Hit, scratch: &mut RouteScratch) -> Option<Route> {
    search(graph, graph.nearest_with(position, 1.0, eflag::MAIN)?, to, scratch)
}

/// Where the truck is on a [`Line`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Tracker {
    /// The segment the truck was last nearest to.
    pub segment: usize,
    /// Metres from the line's start to the nearest point on it.
    pub along: f64,
    /// Metres from the truck to that point.
    pub off: f32,
}

impl Tracker {
    /// Moves to the segment nearest to (`x`, `z`), looking a few segments
    /// back and some ahead of the last one; the whole line when the truck is
    /// far from all of those.
    pub fn update(&mut self, line: &Line, x: f64, z: f64) {
        let n = line.pts.len();
        if n < 2 {
            return;
        }
        let near = |range: std::ops::Range<usize>| {
            let mut best = (f64::MAX, 0usize, 0.0f64);
            for i in range {
                let (a, b) = (line.pts[i], line.pts[i + 1]);
                let (ax, az, dx, dz) = (f64::from(a[0]), f64::from(a[1]), f64::from(b[0] - a[0]), f64::from(b[1] - a[1]));
                let len2 = (dx * dx + dz * dz).max(1e-9);
                let t = (((x - ax) * dx + (z - az) * dz) / len2).clamp(0.0, 1.0);
                let d = (ax + dx * t - x).hypot(az + dz * t - z);
                if d < best.0 {
                    best = (d, i, t);
                }
            }
            best
        };
        let lo = self.segment.saturating_sub(4).min(n - 2);
        let mut best = near(lo..(self.segment + 48).min(n - 1));
        if best.0 > 60.0 {
            best = near(0..n - 1);
        }
        self.segment = best.1;
        self.along = line.along[best.1] + (line.along[best.1 + 1] - line.along[best.1]) * best.2;
        self.off = best.0 as f32;
    }

    pub fn remaining(&self, line: &Line) -> f64 {
        (line.length() - self.along).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bent() -> Line {
        // 100 m east, then 50 m south.
        Line { pts: vec![[0.0, 0.0], [100.0, 0.0], [100.0, 50.0]], along: vec![0.0, 100.0, 150.0] }
    }

    /// Three lanes in a row, the first two of a yard's hidden roads: the offer (hidden allowed) finds the way
    /// out, and so must the job's search from the same start (job 45 seed 34 of Barstow found none).
    #[test]
    fn a_start_inside_a_hidden_yard_still_routes_out() {
        use bytemuck::Zeroable;
        use wts_nav::{Edge, SectorInfo};
        let lane = |i: u32, flags: u16| Edge { first_point: 2 * i, succ_start: i, succ_count: u8::from(i < 2), length: 50.0, point_count: 2, flags, ..Edge::zeroed() };
        let points = (0..6).map(|i| [(i / 2 * 50 + i % 2 * 50) as f32, 0.0, 0.0]).collect();
        let graph = Graph {
            sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 3, point_start: 0, point_count: 6 }],
            points,
            edges: vec![lane(0, eflag::HIDDEN), lane(1, eflag::HIDDEN), lane(2, 0)],
            succ: vec![1, 2],
            ..Graph::default()
        };
        let hit = |edge, s| Hit { edge, s, distance: 0.0, position: [0.0; 3] };
        let offer = graph.route(hit(0, 10.0), hit(2, 30.0), &mut RouteScratch::allowing_hidden(), &mut Vec::new()).expect("offer route");
        let drive = search(&graph, hit(0, 10.0), hit(2, 30.0), &mut RouteScratch::default()).expect("a route out of the yard");
        assert!((drive.length - offer.length).abs() < 1e-6 && drive.path == [0, 1, 2]);
        // From a visible lane the planner still refuses hidden items.
        assert!(search(&graph, hit(2, 0.0), hit(0, 40.0), &mut RouteScratch::default()).is_none());
    }

    #[test]
    fn tracker_follows_and_counts_down() {
        let line = bent();
        let mut t = Tracker::default();
        t.update(&line, 40.0, 3.0);
        assert_eq!(t.segment, 0);
        assert!((t.remaining(&line) - 110.0).abs() < 1e-6 && (t.off - 3.0).abs() < 1e-5);
        t.update(&line, 102.0, 20.0);
        assert_eq!(t.segment, 1);
        assert!((t.remaining(&line) - 30.0).abs() < 1e-6);
        t.update(&line, 100.0, 80.0);
        assert!(t.remaining(&line).abs() < 1e-6 && (t.off - 30.0).abs() < 1e-5);
    }

    #[test]
    fn a_square_corner_is_rounded_and_the_ends_stay() {
        let mut line = bent();
        line.round_corners();
        assert_eq!(line.pts.first(), Some(&[0.0, 0.0]));
        assert_eq!(line.pts.last(), Some(&[100.0, 50.0]));
        assert!(line.pts.len() > 3 && line.along.len() == line.pts.len());
        // No point is left on the old corner, and the curve stays inside it.
        let near = line.pts.iter().map(|p| (p[0] - 100.0).hypot(p[1])).fold(f32::MAX, f32::min);
        assert!(near > 2.0 && near < 5.0, "{near}");
        // Rounding cuts the corner, so the line is shorter than the 150 m of the square corner, but only a little.
        assert!(line.length() < 150.0 && line.length() > 144.0, "{}", line.length());
        // A gentle bend is left alone.
        let mut gentle = Line { pts: vec![[0.0, 0.0], [50.0, 0.0], [100.0, 3.0]], along: vec![0.0, 50.0, 100.1] };
        gentle.round_corners();
        assert_eq!(gentle.pts.len(), 3);
    }

    #[test]
    fn the_maps_line_runs_on_to_the_place() {
        let line = bent();
        let longer = line.with_end([100.0, 80.0]);
        assert_eq!(longer.pts.len(), 4);
        assert!((longer.length() - 180.0).abs() < 1e-6);
        // Already there: unchanged.
        assert_eq!(line.with_end([100.0, 50.2]).pts.len(), 3);
    }

    #[test]
    fn point_along_the_line() {
        let line = bent();
        assert_eq!(line.at(0.0), Some([0.0, 0.0]));
        assert_eq!(line.at(125.0), Some([100.0, 25.0]));
        assert_eq!(line.at(900.0), Some([100.0, 50.0]));
    }
}
