//! The autopilot: follows the lane ahead (pure pursuit on the lane centre line). Moved out of play.rs
//! unchanged (split-hot).

use glam::{DVec3, Quat, Vec3};
use wts_drive::TruckState;
use wts_input::Controls;
use wts_nav::Graph;
use wts_nav::query::LanePoint;

/// Lane points the autopilot looks ahead over.
pub(super) const SIGHT: usize = 256;

/// Follows the lane ahead (pure pursuit on the lane centre line).
pub(super) struct Autopilot {
    pub(super) points: [LanePoint; SIGHT],
    pub(super) wheelbase: f32,
    pub(super) max_steer: f32,
    /// Distance from the lane centre at the last call, metres.
    pub(super) off: f32,
    /// The lane being followed (`wts_nav::NONE` before the first call).
    pub(super) edge: u32,
    /// The planned route, lanes in driving order. Empty: each lane's first continuation is followed.
    pub(super) route: Vec<u32>,
    /// Where `edge` is in `route`, or where it was last on it.
    pub(super) at: usize,
    /// Top speed, m/s.
    pub(super) cruise: f32,
    /// The long drive: speed comes from how tightly the lane ahead bends
    /// (sideways acceleration held under `LATERAL`), not from the fixed
    /// steps of the short script, so a highway is driven at highway speed.
    pub(super) by_curve: bool,
    /// Times the truck was more than 10 m from its lane and took the nearest one instead.
    pub(super) relocated: u32,
    /// The lane a lane change of the route is leaving (`wts_nav::NONE` when none is under way).
    /// Until the truck is within a metre of the new lane, `off` is the distance to the nearer
    /// of the two: a truck between two lanes 4.5 m apart is not 4.5 m off the road.
    pub(super) left: u32,
}

/// Distance along `edge` of the point of its centre line nearest to `p`, and how far `p` is from it.
fn project(graph: &Graph, edge: u32, p: [f64; 3]) -> (f32, f32) {
    let o = graph.origin(graph.edges[edge as usize].sector);
    let q = Vec3::new((p[0] - o[0]) as f32, p[1] as f32, (p[2] - o[1]) as f32);
    let (mut best, mut along) = ((0.0, f32::MAX), 0.0);
    for w in graph.local_points(edge).windows(2) {
        let (a, b) = (Vec3::from(w[0]), Vec3::from(w[1]));
        let (ab, len) = (b - a, (b - a).length());
        let t = if len > 0.0 { ((q - a).dot(ab) / (len * len)).clamp(0.0, 1.0) } else { 0.0 };
        let d = (a + ab * t - q).length();
        if d < best.1 {
            best = (along + len * t, d);
        }
        along += len;
    }
    best
}

/// True when lane `b` is driven straight on from the end of lane `a` (not reached by a lane change).
fn continues(graph: &Graph, a: u32, b: u32) -> bool {
    graph.successors(a).iter().any(|&v| wts_nav::link::edge(v) == b && wts_nav::link::kind(v) == wts_nav::link::CONTINUE)
}

/// The lane driven after `edge`: the route's next one when `edge` is on the
/// route at or shortly after `cursor` (which moves along), else the lane's
/// first continuation. A lane change of the route is passed over: the lane
/// returned then continues the lane beside `edge`. None where the route or
/// the lane ends.
fn following(graph: &Graph, route: &[u32], cursor: &mut usize, edge: u32) -> Option<u32> {
    if let Some(i) = (*cursor..route.len().min(*cursor + 8)).find(|&i| route[i] == edge) {
        for j in i..route.len() - 1 {
            if continues(graph, route[j], route[j + 1]) {
                *cursor = j + 1;
                return Some(route[j + 1]);
            }
        }
        return None;
    }
    graph.first_continuation(edge)
}

impl Autopilot {
    /// Controls for this frame; `stop` brakes to a standstill.
    pub(super) fn drive(&mut self, graph: &Graph, s: &TruckState, stop: bool) -> Controls {
        /// Braking the speed plan counts on, m/s2.
        const BRAKE: f32 = 1.6;
        /// Sideways acceleration the speed plan allows in a bend, m/s2.
        const LATERAL: f32 = 1.8;
        let rot = Quat::from_array(s.orientation);
        let (fwd, right) = (rot * Vec3::NEG_Z, rot * Vec3::X);
        let speed = s.speed.max(0.0);
        let mut c = Controls::default();
        // The lane being followed: stay on it and what follows it; look for
        // the nearest lane only at the start or when far from it.
        let mut at = None;
        if self.edge != wts_nav::NONE {
            // A lane change of the route is made as soon as the truck is on the lane it starts from.
            while self.route.get(self.at) == Some(&self.edge) && self.at + 1 < self.route.len() && !continues(graph, self.edge, self.route[self.at + 1]) {
                self.left = self.edge;
                self.at += 1;
                self.edge = self.route[self.at];
            }
            let here = project(graph, self.edge, s.position);
            at = Some(here);
            let mut cursor = self.at;
            if let Some(next) = following(graph, &self.route, &mut cursor, self.edge) {
                let there = project(graph, next, s.position);
                if there.1 < here.1 || (there.0 > 0.0 && there.1 <= here.1 + 0.05) {
                    (self.edge, self.at, at) = (next, cursor, Some(there));
                }
            }
        }
        if at.is_none_or(|a| a.1 > 10.0) {
            self.relocated += u32::from(at.is_some());
            // First the route's own lanes around where the truck was on it, then any lane of the network.
            let near = (self.at..self.route.len().min(self.at + 8)).map(|i| (i, project(graph, self.route[i], s.position))).filter(|(_, p)| p.1 <= 10.0).min_by(|a, b| a.1.1.total_cmp(&b.1.1));
            at = match near {
                Some((i, p)) => {
                    (self.edge, self.at) = (self.route[i], i);
                    Some(p)
                }
                None => graph.nearest_with(s.position, 1.0, wts_nav::eflag::MAIN).map(|h| {
                    self.edge = h.edge;
                    (h.s, h.distance)
                }),
            };
        }
        let mut target_speed = 0.0;
        if let Some((along, off)) = at {
            self.off = off;
            if self.left != wts_nav::NONE {
                // The lane being left, and what follows it once the truck has passed its end.
                let old = std::iter::successors(Some(self.left), |&e| graph.first_continuation(e)).take(3).map(|e| project(graph, e, s.position).1).fold(f32::MAX, f32::min);
                (self.off, self.left) = if off < 1.0 || old > 10.0 { (off, wts_nav::NONE) } else { (off.min(old), self.left) };
            }
            let look = if self.by_curve { (speed * 1.5).clamp(6.0, 45.0) } else { (speed * 1.0).clamp(6.0, 30.0) };
            let reach = if self.by_curve { speed * speed / (2.0 * BRAKE) + 40.0 } else { 15.0 + speed * 3.5 }.max(look + 1.0);
            let (route, mut cursor) = (&self.route, self.at);
            let n = graph.ahead(self.edge, along, reach, &mut |g, e| following(g, route, &mut cursor, e), &mut self.points);
            if n >= 2 {
                let pts = &self.points[..n];
                // Steering: pure pursuit of the point `look` metres ahead on the lane.
                let mut aim = DVec3::from(pts[n - 1].position);
                for w in pts.windows(2) {
                    if w[1].distance >= look {
                        let t = f64::from((look - w[0].distance) / (w[1].distance - w[0].distance).max(1e-3));
                        aim = DVec3::from(w[0].position).lerp(DVec3::from(w[1].position), t.clamp(0.0, 1.0));
                        break;
                    }
                }
                let to = (aim - DVec3::from(s.position)).as_vec3();
                let (x, z) = (to.dot(right), to.dot(fwd));
                let d2 = (x * x + z * z).max(1.0);
                let mut angle = (self.wheelbase * 2.0 * x / d2).atan();
                if self.by_curve {
                    // No harder than 2.5 m/s2 sideways: a lane change at speed is eased into.
                    let most = (self.wheelbase * 2.5 / (speed * speed).max(1.0)).atan();
                    angle = angle.clamp(-most, most);
                }
                c.steer = (angle / self.max_steer).clamp(-1.0, 1.0);
                if self.by_curve {
                    // Speed: under the sideways limit in every bend ahead, reached by braking at BRAKE.
                    // A bend is the turn of the lane's direction over 12 m of it.
                    let mut dirs = [(0.0f32, 0.0f32, 0.0f32); SIGHT];
                    let mut m = 0;
                    for w in pts.windows(2) {
                        // The step sideways of a lane change is not a bend.
                        if w[0].edge != w[1].edge && !continues(graph, w[0].edge, w[1].edge) {
                            continue;
                        }
                        let (dx, dz) = ((w[1].position[0] - w[0].position[0]) as f32, (w[1].position[2] - w[0].position[2]) as f32);
                        let len = dx.hypot(dz);
                        if len > 0.05 {
                            dirs[m] = (dx / len, dz / len, w[0].distance);
                            m += 1;
                        }
                    }
                    target_speed = self.cruise;
                    let mut j = 0;
                    for i in 0..m {
                        while j + 1 < m && dirs[j].2 - dirs[i].2 < 12.0 {
                            j += 1;
                        }
                        if j <= i {
                            continue;
                        }
                        let turn = (dirs[i].0 * dirs[j].0 + dirs[i].1 * dirs[j].1).clamp(-1.0, 1.0).acos();
                        let bend = turn / (dirs[j].2 - dirs[i].2).max(12.0);
                        if bend > 1e-4 {
                            let v = (LATERAL / bend).sqrt().max(3.2);
                            target_speed = target_speed.min((v * v + 2.0 * BRAKE * (dirs[i].2 - 6.0).max(0.0)).sqrt());
                        }
                    }
                } else {
                    // Speed: slow before the lane turns, and to a stop where it ends.
                    let heading = |w: &[LanePoint]| {
                        let d = DVec3::from(w[1].position) - DVec3::from(w[0].position);
                        DVec3::new(d.x, 0.0, d.z).try_normalize()
                    };
                    let mut turn = 0.0f64;
                    if let Some(first) = pts.windows(2).find_map(heading) {
                        for d in pts.windows(2).filter_map(heading) {
                            turn = turn.max(first.dot(d).clamp(-1.0, 1.0).acos());
                        }
                    }
                    target_speed = match turn {
                        t if t > 0.6 => 3.2,
                        t if t > 0.3 => 5.5,
                        t if t > 0.12 => 9.0,
                        _ => self.cruise,
                    };
                }
                let left = pts[n - 1].distance;
                if n < self.points.len() && left < reach - 0.5 {
                    target_speed = target_speed.min((2.0 * 1.2 * (left - 8.0).max(0.0)).sqrt());
                }
            }
        }
        if stop || target_speed < 0.2 {
            c.brake = if speed > 0.3 { 0.6 } else { 1.0 };
        } else if speed > target_speed + 1.0 {
            c.brake = ((speed - target_speed) * 0.25).clamp(0.2, 0.8);
        } else {
            c.throttle = ((target_speed - speed) * 0.4).clamp(0.0, 1.0);
        }
        c
    }
}
