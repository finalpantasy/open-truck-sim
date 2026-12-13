//! The sim side of AI lane changes (traffic-complete 24.3): every vehicle tick asks the direction function, runs the route task
//! and the child task of `lane_change.rs`, and moves the vehicle to the neighbor lane edge with a lateral blend.
//!
//! Wired triggers: the route record within 400 m (24.4 c: a lane of the own road item with another index) and keep right (27.4:
//! P != Q, no route record, 20 km/h, age 2.5 s, gate +1). Not wired,
//! because the data is not in our lane graph: the plan-word bits of lane join, junction pairs, overtake, blocked, road block and
//! yield (25.4 events), the 24.8/24.9 rule checks (always true), the oncoming
//! view lane (found by [`neighbor`], never entered: no overtake task), trains. A lane that ends with no next lane is not a trigger.
//! Class test: our lanes carry no access mask (reader question in docs/traffic.md, traffic-c7); the proxy is "a density rule of the vehicle's type names the lane's type". The forced change toward a sibling lane (6.11) is `route_sib`, set by `Sim::plan`.
//! Curve shape: a cosine blend over `max(v x 2.5 s, 10 m)` (24.6); the edge switches at the start of the blend (stock: when the
//! reference point crosses), the blend only carries the lateral offset.

use super::*;

use crate::lane_change::{self as lc, ChangeTask, ChildIn, Checks, Found, LaneNo, Neighbor, Own, Request, Restrict, RouteIn, RouteOut, RouteTask, State, Target};

/// `OTS_TRAFFIC_LC_TRACE` set: one line per lane change (where, lane P/Q before and after), read once.
static LC_TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static REC_BOX: std::sync::OnceLock<Option<[f32; 4]>> = std::sync::OnceLock::new();

/// Diagnostic reason tags past `lc::WHY_*`: the route rule by the record it read, and the two overtake moves.
const WHY_ROUTE_FORCED: u8 = 10;
const WHY_ROUTE_RECORD: u8 = 11;
const WHY_ROUTE_PATH: u8 = 12;
const WHY_OVERTAKE_PULL: u8 = 13;
const WHY_OVERTAKE_RETURN: u8 = 14;

fn why_name(w: u8) -> &'static str {
    match w {
        lc::WHY_KEEP_RIGHT => "keep_right",
        lc::WHY_JOIN => "lane_join",
        lc::WHY_PAIR => "junction_pair",
        lc::WHY_ONCOMING => "oncoming_return",
        WHY_ROUTE_FORCED => "route_forced",
        WHY_ROUTE_RECORD => "route_record",
        WHY_ROUTE_PATH => "route_path_next",
        WHY_OVERTAKE_PULL => "overtake_pull",
        WHY_OVERTAKE_RETURN => "overtake_return",
        _ => "other",
    }
}

/// The held-up timer's manager cycle, seconds (traffic-complete 27.11 item 2).
const HELD_CYCLE: f32 = 0.1;

/// 27.91 item 2 (TF6, open RT-JOIN-FIELD): the plan-word field a `lane_join` rule writes is unread, so no join lane is marked and no bit 41 stand-in is set.
pub(super) const JOIN_FIELD_READ: bool = false;
/// 27.91 item 2 (TF6, open RT-OVT-LINK): the held-up timer's link to the overtake attribute is inferred; unlinked, the timer never runs and no overtake opens.
pub(super) const OVERTAKE_TIMER_LINKED: bool = false;

/// The lanes of every road item, in graph order, with their side bit (24.11 step 1).
#[derive(Default)]
pub struct Roads {
    lists: Vec<Vec<(u32, LaneNo)>>,
    /// Per edge: the list and the position in it; `u32::MAX` for anything that is not a road lane.
    at: Vec<(u32, u32)>,
    /// Per edge: the road lane pieces after a prefab lane carrying the `lane_join` rule, along CONTINUE links up to the next prefab lane
    /// (27.22 item 2 entry, 27.23 item 3 births anywhere on the stretch).
    join_lane: Vec<bool>,
}

impl Roads {
    pub fn build(g: &Graph) -> Roads {
        let mut at = vec![(u32::MAX, 0u32); g.edges.len()];
        let road = |i: usize| {
            let e = &g.edges[i];
            e.kind == kind::ROAD && e.flags & eflag::NOT_ROAD_LANE == 0 && e.point_count >= 2
        };
        let dir = |e: u32| {
            let p = g.local_points(e);
            let (a, b) = (p[0], p[p.len() - 1]);
            let d = [b[0] - a[0], b[2] - a[2]];
            let l = d[0].hypot(d[1]).max(1e-6);
            [d[0] / l, d[1] / l]
        };
        let mut order: Vec<u32> = (0..g.edges.len() as u32).filter(|&i| road(i as usize)).collect();
        order.sort_by_key(|&i| g.edges[i as usize].item);
        let mut lists = Vec::new();
        for group in order.chunk_by(|a, b| g.edges[*a as usize].item == g.edges[*b as usize].item) {
            let r = dir(group[0]);
            let mut list = Vec::with_capacity(group.len());
            for &e in group {
                let d = dir(e);
                let side = d[0] * r[0] + d[1] * r[1] >= 0.0;
                at[e as usize] = (lists.len() as u32, list.len() as u32);
                list.push((e, LaneNo { index: g.edges[e as usize].lane.max(0) as u32, side }));
            }
            lists.push(list);
        }
        // The road pieces after each `lane_join` prefab lane, along CONTINUE links (a lateral link does not count), up to the next prefab lane
        // (any non-road edge ends the chain; the visited flag bounds a loop). Measured (27.22 item 2, 27.23 item 3): stock entrants have bit 40 from
        // s 0.1 to 0.9 m of the lane, and vehicles born anywhere on the stretch (5 of 5 at s 4 to 85 m) are armed on their first tick.
        let mut join_lane = vec![false; g.edges.len()];
        let mut todo: Vec<usize> = Vec::new();
        for e in 0..g.edges.len() as u32 {
            let r = g.edges[e as usize].traffic_rule;
            if r == u16::MAX || g.name(u32::from(r)) != "lane_join" {
                continue;
            }
            todo.push(e as usize);
            while let Some(f) = todo.pop() {
                for &v in g.successors(f as u32) {
                    let t = wts_nav::link::edge(v) as usize;
                    if wts_nav::link::kind(v) == wts_nav::link::CONTINUE && t < join_lane.len() && road(t) && !join_lane[t] {
                        join_lane[t] = true;
                        todo.push(t);
                    }
                }
            }
        }
        Roads { lists, at, join_lane }
    }

    /// See [`Roads::join_lane`]: the lane is on the stretch after a `lane_join` prefab (up to the next prefab) and armed for the rule from its first metre.
    pub fn on_join_lane(&self, edge: u32) -> bool {
        JOIN_FIELD_READ && self.join_lane.get(edge as usize).copied().unwrap_or(false)
    }

    /// The neighbor lane of `edge` by dir (24.11): the lookup result and the edge, or None.
    pub fn neighbor(&self, edge: u32, dir: i32) -> Option<(Found, u32)> {
        let (l, p) = *self.at.get(edge as usize)?;
        if l == u32::MAX {
            return None;
        }
        let list = &self.lists[l as usize];
        let nos: Vec<LaneNo> = list.iter().map(|x| x.1).collect();
        let f = lc::neighbor(&nos, p as usize, dir, false)?;
        let i = match f {
            Found::Same(i) | Found::Oncoming(i) => i,
        };
        Some((f, list[i].0))
    }
}

/// What one evaluation of a lane change found.
pub struct Eval {
    /// The lookup found a lane on that side (any direction).
    pub found: bool,
    /// The same-direction lane edge, when it is one.
    pub target: Option<u32>,
    pub score: f32,
    /// Gap and speeds of the leader on the target lane (for the time-to-close wait): (gap, a, v).
    pub leader: Option<(f32, f32, f32)>,
}

impl Sim {
    fn lc_own(&self, i: usize, edge: u32) -> Own {
        let c = &self.cars[i];
        let k = &self.kinds[i];
        Own {
            v: c.speed, a: c.a, x: c.s, rear: k.back, front: k.front, length: k.front + k.back, w48: 0.0, safe_distance: k.safe_distance,
            deceleration_limit: k.drive.deceleration_limit, vmax: k.max_speed, safety: c.ch.s, engine_power: k.drive.engine_power, mass: k.drive.mass,
            state_word: 0, lane_flags: 0,
            // 24.2 "current lane piece length" is the stock lane object: the chain from this piece on (x stays the position on the piece), 27.22 item 1.
            piece_len: if self.chains.total(edge) > 0.0 { self.chains.total(edge) - self.chains.offset(edge) } else { self.graph.edges[edge as usize].length },
        }
    }

    /// Nearest vehicle on lane `e` ahead of the point `from` (method A) or behind it (method B), as (origin position, slot).
    fn lc_pick(&self, i: usize, e: u32, from: f32, ahead: bool) -> Option<(f32, usize)> {
        let mut best: Option<(f32, usize)> = None;
        for (j, o) in self.cars.iter().enumerate() {
            if !o.alive || j == i || o.edge != e {
                continue;
            }
            let ok = if ahead { o.s > from } else { o.s < from };
            if ok && best.is_none_or(|b| if ahead { o.s < b.0 } else { o.s > b.0 }) {
                best = Some((o.s, j));
            }
        }
        best
    }

    /// The target-lane leader (24.2 method A, window `leader_window`, continued into the lane after it when none is on the lane)
    /// and follower (method B, continued into the lane before it): neighbors with the gap the score expects, which is the bumper
    /// gap plus the own length, and the speeds. Returns (follower, leader).
    fn lc_neighbors(&self, i: usize, t: u32, o: &Own) -> (Option<Neighbor>, Option<Neighbor>) {
        let g = &*self.graph;
        let (sa, wa) = lc::leader_window(o, g.edges[t as usize].length);
        let (sb, _wb) = lc::follower_window(o);
        let mk = |j: usize, gap: f32| Neighbor { v: self.cars[j].speed, a: self.cars[j].a, gap: gap + o.front + o.rear, lane_flags: u32::from(self.slots[t as usize].0) << 4, mp_owned: false };
        // Leader: rear of the candidate to the own front. When the target piece holds none, the search continues along the lane (the chain of
        // pieces is one stock lane, 27.22 item 1) until the window ends; stock looks "into the lane after it".
        let leader = if let Some((p, j)) = self.lc_pick(i, t, sa, true) {
            Some(mk(j, p - self.kinds[j].back - (o.x + o.front)))
        } else {
            let (mut cur, mut base, mut rem) = (t, g.edges[t as usize].length, wa - (g.edges[t as usize].length - sa));
            let mut found = None;
            for _ in 0..8 {
                let Some(n) = g.successors(cur).iter().find(|&&v| link::kind(v) == link::CONTINUE && drivable(g, link::edge(v))).map(|&v| link::edge(v)) else { break };
                if let Some((p, j)) = self.lc_pick(i, n, -1.0, true).filter(|&(p, j)| p - self.kinds[j].back < rem) {
                    found = Some(mk(j, base - (o.x + o.front) + p - self.kinds[j].back));
                    break;
                }
                base += g.edges[n as usize].length;
                rem -= g.edges[n as usize].length;
                if rem <= 0.0 {
                    break;
                }
                cur = n;
            }
            found
        };
        let follower = if let Some((p, j)) = self.lc_pick(i, t, sb, false) {
            Some(mk(j, (o.x - o.rear) - (p + self.kinds[j].front)))
        } else {
            // Every vehicle on a lane before is behind its end (the bound was -1.0, which found none). Stock steps to "the" previous
            // lane; where our graph has several (lanes merging), the nearest follower over all of them. The walk goes back piece by piece
            // while the 100 m window is not used up, so a vehicle two or three pieces behind is seen too.
            let mut best: Option<Neighbor> = None;
            let mut frontier: Vec<(u32, f32)> = vec![(t, 0.0)];
            for _ in 0..8 {
                let mut next = Vec::new();
                for (e, dist) in frontier {
                    for &pe in &self.prev[self.prev_at[e as usize] as usize..self.prev_at[e as usize + 1] as usize] {
                        if !drivable(g, pe) {
                            continue;
                        }
                        let len = g.edges[pe as usize].length;
                        let hit = self.lc_pick(i, pe, f32::INFINITY, false).filter(|&(p, j)| (o.x - o.rear) + dist + (len - p - self.kinds[j].front) < 100.0 + o.x);
                        if let Some((p, j)) = hit {
                            let n = mk(j, (o.x - o.rear) + dist + (len - p) - self.kinds[j].front);
                            if best.as_ref().is_none_or(|b| n.gap < b.gap) {
                                best = Some(n);
                            }
                        } else if (o.x - o.rear) + dist + len < 100.0 + o.x {
                            next.push((pe, dist + len));
                        }
                    }
                }
                if next.is_empty() {
                    break;
                }
                frontier = next;
            }
            best
        };
        (follower, leader)
    }

    /// The lane-change score toward `dir` (23.2) with its inputs from the sim, plus what the gate needs.
    pub(super) fn lc_eval(&self, i: usize, dir: i32, forced: bool, p5: f32, p6: f32) -> Eval {
        let c = &self.cars[i];
        let nb = self.roads.neighbor(c.edge, dir);
        let Some((found, t)) = nb else { return Eval { found: false, target: None, score: -1.0, leader: None } };
        let own = self.lc_own(i, c.edge);
        // 24.13: the class test of the target lane; our proxy for the access mask (see the module note).
        let allowed = self.edge_rules.is_empty() || c.vtype == u16::MAX || self.edge_rules.get(t as usize).is_some_and(|r| self.type_masks.get(usize::from(c.vtype)).is_some_and(|m| r & m != 0));
        let same = matches!(found, Found::Same(_));
        let checks = Checks { lane_exists: lc::class_ok(u64::from(allowed), 0, None, false), own_rules_ok: same, ..Checks::default() };
        if !same {
            return Eval { found: true, target: None, score: lc::score(&own, &Target { flags: 1 << 21, speed: 0.0 }, &Request { dir, forced, p5, p6 }, None, None, &checks), leader: None };
        }
        let lanes = self.lane_limits(t, self.kinds[i].truck).unwrap_or(c.lanes);
        let target = Target { flags: 0, speed: lane_speed(&lanes, c.posted, self.kinds[i].max_speed, c.ch.p) };
        let (f, l) = self.lc_neighbors(i, t, &own);
        let score = lc::score(&own, &target, &Request { dir, forced, p5, p6 }, f.as_ref(), l.as_ref(), &checks);
        Eval { found: true, target: Some(t), score, leader: l.map(|n| (n.gap - (own.front + own.rear), n.a, n.v)) }
    }

    /// Start gate (24.5) for dir -1 or +1.
    pub(super) fn lc_gate(&self, i: usize, dir: i32, rs: Restrict) -> bool {
        let c = &self.cars[i];
        let g = &*self.graph;
        let e = self.lc_eval(i, dir, false, 2.0, 2.0);
        let Some(t) = e.target else {
            // not a same-direction lane: the gate still sees the lookup result and the score (-1 or worse)
            return lc::gate(&rs, &lc::GateIn { dir, score: e.score, state_bit29: false, speed: c.speed, lane_found: e.found, target_usable: false, own_usable: false, near_end: false, route_target: false, route_own: false, route_next: false, route_next_other: self.lc_route_next(i).is_some() });
        };
        let k = &self.kinds[i];
        let (pt, qt) = self.slots[t as usize];
        let (po, qo) = self.slots[c.edge as usize];
        // Oracle rows (27.31): a route record on the own road item that is not the target lane (lane number compared) blocks the move.
        let rn = self.lc_route_next(i);
        let route_next_other = rn.is_some_and(|n| self.slots[n as usize].0 != pt);
        let usable = |p: u8, q: u8, urban: bool| lc::lane_usable(u32::from(p), u32::from(q), urban, rs, c.ch.p, k.trailer, k.max_speed);
        let remaining = g.edges[c.edge as usize].length - c.s;
        // A forced change (6.11): the route continues through the sibling, not the own lane. Otherwise (27.12) the route step test does
        // not read the plan: the lane must list an allowed next lane (6.11a items 1 to 4). Class access is not modeled on edges, so any
        // continuing successor counts.
        // Declared divergence from 27.12 (the step test does not read the plan): the forced change keeps its sibling-only step.
        let forced = c.route_sib != NONE && c.route_forced;
        let reaches = |e: u32| if forced { e != c.edge } else { g.successors(e).iter().any(|&v| link::kind(v) == link::CONTINUE) };
        lc::gate(&rs, &lc::GateIn {
            dir, score: e.score, state_bit29: false, speed: c.speed, lane_found: true, target_usable: usable(pt, qt, self.lane_urban(t)), own_usable: usable(po, qo, self.lane_urban(c.edge)),
            near_end: remaining < 400.0, route_target: reaches(t), route_own: reaches(c.edge), route_next: rn.is_some() && !route_next_other, route_next_other,
        })
    }

    /// A route record is held (27.12 rule 2): a lane on any road item. 27.3 writes the record only for a sibling (`route_sib`, read even when the
    /// edge has no road slot), and a planned next lane on the own item counts; the planned lane of a following piece is not a record.
    pub(super) fn lc_record_any(&self, i: usize) -> bool {
        self.cars[i].route_sib != NONE || self.lc_route_next(i).is_some()
    }

    /// Index step the planned next road lane asks for (target index minus own index), when there is a route-next lane on the same road.
    fn lc_route_delta(&self, i: usize) -> Option<i32> {
        let c = &self.cars[i];
        self.lc_route_next(i).map(|n| i32::from(self.slots[n as usize].0) - i32::from(self.slots[c.edge as usize].0))
    }

    /// The route-next lane on the same road (24.4 c): the sibling a forced change aims for (6.11), else the planned next lane when it is a
    /// road lane.
    pub(super) fn lc_route_next(&self, i: usize) -> Option<u32> {
        let c = &self.cars[i];
        if self.roads.at.get(c.edge as usize).is_none_or(|a| a.0 == u32::MAX) {
            return None;
        }
        if c.route_sib != NONE {
            // A record lane on another road item is held (see `lc_record_any`) but is no step for the route rule.
            return (self.graph.edges[c.route_sib as usize].item == self.graph.edges[c.edge as usize].item).then_some(c.route_sib);
        }
        if c.path_len == 0 {
            return None;
        }
        // 24.4 c, 27.3 item 6: the record lane lies on the own road item; the next lane of the following piece is not a record.
        let ne = &self.graph.edges[c.path[0] as usize];
        (ne.kind == kind::ROAD && ne.flags & eflag::NOT_ROAD_LANE == 0 && ne.item == self.graph.edges[c.edge as usize].item).then_some(c.path[0])
    }

    /// 27.12 rule 1 for a vehicle at `s` on `edge`: the lane is the whole road chain (27.19 item 6), so the 500 m / 100 m test uses the chain's length
    /// and the distance left along the chain, not the road piece's.
    pub(super) fn rule1_applies(&self, edge: u32, s: f32) -> bool {
        let total = self.chains.total(edge);
        route_lane_applies(self.lane_urban(edge), total, total - self.chains.offset(edge) - s)
    }

    /// Direction function (24.4): the route rule and keep right (27.4); the plan-word rules have no data here.
    pub(super) fn lc_direction(&self, i: usize) -> i32 {
        self.lc_direction_why(i).0
    }

    /// [`Sim::lc_direction`] and the diagnostic reason: `lc::WHY_*`, with the route rule split by the record it read (`WHY_ROUTE_*`).
    fn lc_direction_why(&self, i: usize) -> (i32, u8) {
        let c = &self.cars[i];
        let g = &*self.graph;
        let remaining = g.edges[c.edge as usize].length - c.s;
        // 27.4: the lane's flag word copied this tick; P != Q = not the rightmost lane. The route object's context test is false
        // (base class), so "no obstruction" always holds.
        let (p, q) = self.slots[c.edge as usize];
        let rs = self.lc_restrict(i);
        // 27.12 rule 1: the applicability test of 24.4 c guards the route rule and keep right.
        let route_lane_applies = self.rule1_applies(c.edge, c.s);
        let din = lc::DirIn {
            state_low5: false, state_bit8: false, lane_flags: 0, restrict: rs, route_lane_applies,
            record_any: self.lc_record_any(i),
            route_next: self.lc_route_delta(i).map(|d| (remaining, d)), speed: c.speed, age: c.age, pref_nibbles_differ: p != q,
            route_no_obstruction: true, state_free: false,
        };
        let (dir, why) = lc::direction_why(&din, &mut |d| self.lc_gate(i, d, rs));
        let why = match why {
            lc::WHY_ROUTE if c.route_sib != NONE && c.route_forced => WHY_ROUTE_FORCED,
            lc::WHY_ROUTE if c.route_sib != NONE => WHY_ROUTE_RECORD,
            lc::WHY_ROUTE => WHY_ROUTE_PATH,
            w => w,
        };
        (dir, why)
    }

    /// Plan-word bits 39 to 41 of this tick (25.4 id 17, J2; 27.8): a `lane_join` rule on the own lane or the planned lanes, and the
    /// first conflict-object slot ahead (d > 0) with how many of its object's slots have a participant. The event window
    /// (RT-JOIN-WIN, open) is the step's look-ahead, max(8 v, 60) m past the front; "a slot has a participant" (RT-JOIN-ACT, open)
    /// = a vehicle whose lane chain reaches the slot within that window and has not cleared it.
    pub(super) fn lc_restrict(&self, i: usize) -> Restrict {
        let c = &self.cars[i];
        let g = &*self.graph;
        let k = &self.kinds[i];
        let reach = (c.speed * 8.0).max(60.0);
        let map = if self.row { self.conflicts.as_deref() } else { None };
        // The participant scan is O(vehicles); bit 41 only acts together with bit 39 or 40. Those come from a lane_join ahead (25.4 id 17)
        // or from a turning vehicle at the slot (J6, 27.8), so the scan is made only for one of the two (C9-FIX 2, C11-FIX).
        // RT-OURS-LC (27.22 item 2, measured at spot c): the road lane stretch after a prefab lane carrying the `lane_join` rule is armed from
        // its first metre (stock: bit 40 at s 0.1 to 0.9 m of the 182.2 m lane), not only within the look-ahead of the rule at its far end.
        let entered_by_join = self.roads.on_join_lane(c.edge);
        let (mut join, mut merge_at) = (entered_by_join, None);
        let mut start = -c.s;
        for n in 0..=c.path_len as usize {
            let e = if n == 0 { c.edge } else { c.path[n - 1] };
            // 27.67 items 2 and 8: the slot event is active while d < H (500 m at modes 4 and 5), so the slot scan looks that far; the
            // lane_join rule keeps its own look-ahead.
            if start - k.front > reach.max(lc::SLOT_HORIZON_MAX) {
                break;
            }
            let r = g.edges[e as usize].traffic_rule;
            join |= start - k.front <= reach && r != u16::MAX && g.name(u32::from(r)) == "lane_join";
            if let Some(map) = map.filter(|_| merge_at.is_none())
                && let Some(sl) = map.slots_on(e).iter().find(|sl| {
                    let d = start + sl.start - k.front;
                    d > 0.0 && lc::slot_registered(d, map.mode(sl.object), c.speed)
                })
            {
                // Turning state (J6): the slot lane piece bends. Stub for the plan entry turn word (edges carry no turn data), judged
                // with the same straight test as the stop-line check.
                let turning = !super::straight_end(g, &[sl.edge], g.edges[sl.edge as usize].length);
                merge_at = Some((map, sl.object, turning, sl.edge));
            }
            start += g.edges[e as usize].length;
        }
        let (p, q) = self.slots[c.edge as usize];
        // The participant scan runs for a turning slot (J6, any mode) and for a lane_join ahead at modes 4 and 5 (bit 41 reads nothing else).
        let merge = merge_at.filter(|m| m.2 || (join && matches!(m.0.mode(m.1), 4 | 5))).map(|(map, object, ..)| (map.mode(object), self.slot_participants(map, object)));
        // J6: own lane Q >= 2 and another participant. Declared divergence from 27.8 J4, which needs only a non-empty participant list:
        // the count here is slots with a participant, so "another participant" is n >= 2.
        let turning = q >= 2 && merge_at.is_some_and(|m| m.2) && merge.is_some_and(|(_, n)| n >= 2);
        // J6's bit 46 test (clear bits 20 and 40 at mode 5): this word is built fresh each call and nothing here sets bit 46, so it never fires.
        // J6 sets bit 40 (P = Q) or 39 (P = 1) for a turning vehicle: the same nibble split as the join rule.
        let bits = lc::join_bits(p, q, join || turning, merge);
        // Bit 41 was set 0.1 to 0.2 s after bit 40 on every entrant of that lane, occupied merge or not (27.22 item 2); its writer is not read
        // (27.22 item 7), so the lane entered from a `lane_join` prefab lane carries it as a stand-in.
        let mut bits = if entered_by_join { Restrict(bits.0 | 1 << 41) } else { bits };
        // J4/J5 (27.24 items 7 to 10, 27.68): a straight vehicle on a lane with Q >= 2 and a mode 4 or 5 object ahead takes bits 43, 44 and 45
        // from the other participant item O. The gate is static (27.68 item 1 and 3): the object holds exactly two slot ITEMS, O is the other
        // one, contested and active hold. Only bit 43 is dynamic (27.68 item 6): another vehicle holds an approaching entry on O.
        if q >= 2
            && let Some((map, object, false, own_slot)) = merge_at
            && matches!(map.mode(object), 4 | 5)
            && map.items(object) == 2
            && let Some(o_slot) = map.other_item(object, own_slot)
            && let Some((po, qo)) = self.item_lane_nibbles(o_slot)
        {
            let other_count = self.slot_entries_approaching(map, object, o_slot, i);
            bits = lc::slot_junction(bits, &lc::SlotEvent {
                participants: map.items(object), first_contested: true, mode: map.mode(object), d: 1.0, own_yes: true, other_yes: true,
                own: (u32::from(p), u32::from(q)), other: (u32::from(po), u32::from(qo)), turn_word: 1, other_count, other_active: true, speed: c.speed,
            });
        }
        bits
    }

    /// Lane nibbles (P, Q) of a slot item's lane O (27.68 item 3: bit 45 = P == Q, bit 44 = P == 1). A road lane has them measured; a prefab
    /// curve takes those of the road lane that feeds it (the first previous lane, up to 4 steps back; declared stub, prefab curve nibbles are
    /// unread). None when no road lane is found: J5 is skipped then (the placeholder (1, 1) would read as rightmost).
    fn item_lane_nibbles(&self, edge: u32) -> Option<(u8, u8)> {
        let g = &*self.graph;
        let mut e = edge;
        for _ in 0..4 {
            let oe = &g.edges[e as usize];
            if oe.kind == kind::ROAD && oe.flags & eflag::NOT_ROAD_LANE == 0 && oe.point_count >= 2 {
                return Some(self.slots[e as usize]);
            }
            e = *self.prev[self.prev_at[e as usize] as usize..self.prev_at[e as usize + 1] as usize].first()?;
        }
        None
    }

    /// J5 bit 43 count (27.68 item 6, 27.67 item 7): vehicles other than `me` that hold an APPROACHING entry on the slot item of lane `o_item`.
    /// One entry per vehicle per object, on the first slot item of the object its chain reaches inside the horizon H (27.28 item 4a: the
    /// registration refuses a vehicle already registered on a sibling item); the entry is approaching while the distance to that item's start
    /// is above 0. Counted up to 3.
    fn slot_entries_approaching(&self, map: &crate::conflict::ConflictMap, object: u32, o_item: u32, me: usize) -> u32 {
        let g = &*self.graph;
        let mut n = 0;
        for (j, o) in self.cars.iter().enumerate() {
            if !o.alive || j == me {
                continue;
            }
            let kj = &self.kinds[j];
            let reach = (o.speed * 8.0).max(60.0).max(lc::SLOT_HORIZON_MAX);
            let prev = (o.prev_edge != NONE).then_some(o.prev_edge);
            let mut start = -o.s - prev.map_or(0.0, |p| g.edges[p as usize].length);
            let chain = prev.into_iter().chain(std::iter::once(o.edge)).chain(o.path[..o.path_len as usize].iter().copied());
            'chain: for e in chain {
                if start - kj.front > reach {
                    break;
                }
                for sl in map.slots_on(e).iter().filter(|sl| sl.object == object) {
                    let d = start + sl.start - kj.front;
                    if d + sl.len + kj.front + kj.back < 0.0 {
                        continue;
                    }
                    // The first item reached holds the entry (sibling-exclusive); it counts only on O, registered (d < H) and approaching.
                    n += u32::from(sl.edge == o_item && lc::slot_registered(d, map.mode(object), o.speed) && lc::slot_entry_approaching(d));
                    break 'chain;
                }
                start += g.edges[e as usize].length;
            }
            if n >= 3 {
                return 3;
            }
        }
        n
    }

    /// Shared pass: for each live vehicle, the first slot on its chain (from the previous piece, within its look-ahead) that `pick`s, not yet
    /// cleared; counts the vehicles for which `count(d, slot)` holds, d = path distance from the vehicle front to the slot start.
    pub(super) fn slot_walk(&self, map: &crate::conflict::ConflictMap, pick: impl Fn(&crate::conflict::Slot) -> bool, count: impl Fn(f32, &crate::conflict::Slot) -> bool) -> u32 {
        let g = &*self.graph;
        let mut n = 0;
        for (j, o) in self.cars.iter().enumerate() {
            if !o.alive {
                continue;
            }
            let kj = &self.kinds[j];
            let reach = (o.speed * 8.0).max(60.0).max(lc::SLOT_HORIZON_MAX);
            let prev = (o.prev_edge != NONE).then_some(o.prev_edge);
            let mut start = -o.s - prev.map_or(0.0, |p| g.edges[p as usize].length);
            let chain = prev.into_iter().chain(std::iter::once(o.edge)).chain(o.path[..o.path_len as usize].iter().copied());
            'chain: for e in chain {
                if start - kj.front > reach {
                    break;
                }
                for sl in map.slots_on(e).iter().filter(|sl| pick(sl)) {
                    let d = start + sl.start - kj.front;
                    if d + sl.len + kj.front + kj.back < 0.0 {
                        continue;
                    }
                    // 27.67: only a registered entry (d < H) is a participant.
                    n += u32::from(lc::slot_registered(d, map.mode(sl.object), o.speed) && count(d, sl));
                    break 'chain;
                }
                start += g.edges[e as usize].length;
            }
            if n >= 3 {
                return 3;
            }
        }
        n
    }

    /// Slots of conflict object `object` that have a participant vehicle (counted up to 2), by the stub of [`Sim::lc_restrict`].
    fn slot_participants(&self, map: &crate::conflict::ConflictMap, object: u32) -> u32 {
        #[cfg(test)]
        self.merge_scans.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let g = &*self.graph;
        let mut first = NONE;
        for (j, o) in self.cars.iter().enumerate() {
            if !o.alive {
                continue;
            }
            let kj = &self.kinds[j];
            let reach = (o.speed * 8.0).max(60.0).max(lc::SLOT_HORIZON_MAX);
            let prev = (o.prev_edge != NONE).then_some(o.prev_edge);
            let mut start = -o.s - prev.map_or(0.0, |p| g.edges[p as usize].length);
            let chain = prev.into_iter().chain(std::iter::once(o.edge)).chain(o.path[..o.path_len as usize].iter().copied());
            'chain: for e in chain {
                if start - kj.front > reach {
                    break;
                }
                for sl in map.slots_on(e).iter().filter(|sl| sl.object == object) {
                    let d = start + sl.start - kj.front;
                    if d + sl.len + kj.front + kj.back < 0.0 {
                        continue;
                    }
                    if !lc::slot_registered(d, map.mode(object), o.speed) {
                        break 'chain;
                    }
                    if first == NONE {
                        first = sl.edge;
                    } else if sl.edge != first {
                        return 2;
                    }
                    break 'chain;
                }
                start += g.edges[e as usize].length;
            }
        }
        u32::from(first != NONE)
    }

    /// Held-up timer after following (12.2, 27.5): `nearest` is the nearest obstacle (gap, kind), `held` its held-up result. The
    /// drain rate f by leader kind (18.14.1): another vehicle 1, or 0 while it is itself held up; the player 1 (its held-up mark and
    /// turn signals are not in `Player`: stub); a junction slot hold 0.3; lights, stop rules and lane ends are no leader record.
    /// The timer moves once per 0.1 s cycle (27.11); it starts at T0 = 1 + 3p at spawn. Declared inference: T0 is lerp(ai_patience_time,
    /// p), a link the spec marks as inferred from the attribute order (traffic-complete 27.11 item 1). When the timer runs out an overtake task opens if the leader is a vehicle on
    /// the own lane chain.
    pub(super) fn held_update(&mut self, i: usize, nearest: (f32, u8), held: bool, ts: f32, v_free: f32, dt: f32) {
        if !OVERTAKE_TIMER_LINKED {
            return;
        }
        let c = self.cars[i];
        let lead = (nearest.1 >= CAR).then(|| usize::from(nearest.1 - CAR)).filter(|&j| j < self.cars.len());
        // The leader mark is read every step; the timer moves once per 0.1 s manager cycle with dt 0.1 (27.11 item 2).
        self.cars[i].held_mark = held;
        let clock = c.held_clock + dt;
        if clock < HELD_CYCLE {
            self.cars[i].held_clock = clock;
            return;
        }
        self.cars[i].held_clock = (clock - HELD_CYCLE).min(HELD_CYCLE);
        let dt = HELD_CYCLE;
        let f = if !held {
            None
        } else if let Some(j) = lead {
            Some(if self.cars[j].held_mark { 0.0 } else { 1.0 })
        } else {
            match nearest.1 {
                5 => Some(1.0),
                6 => Some(0.3),
                _ => None,
            }
        };
        let t0 = c.held_t;
        let (t, fire) = lc::held_timer(t0, f, ts, v_free, c.ch.p, dt);
        // 27.84 item 3a: the gate (bit 20) is the own lane's index P > 1 from the lane data (overtake_alw zones, no_chng_in and stop rules: stub,
        // not in our lane data). Item 3b: the leader is the first vehicle ahead on the rest of the own stock lane, the chain (27.76).
        let may_pass_left = self.slots[c.edge as usize].0 > 1;
        let on_lane_ahead = |j: usize| {
            let l = &self.cars[j];
            self.chains.last(l.edge) == self.chains.last(c.edge) && self.chains.offset(l.edge) + l.s >= self.chains.offset(c.edge) + c.s
        };
        let open = fire && may_pass_left && self.lane_changes && c.ot.is_none() && c.lc_task.is_none() && c.lc_child.is_none() && lead.is_some_and(on_lane_ahead);
        let car = &mut self.cars[i];
        car.held_t = t;
        if open {
            car.ot = Some(lc::Overtake::Wait);
            car.ot_lead = lead.map_or(NONE, |j| j as u32);
            self.stats.overtakes += 1;
        }
    }

    /// 27.82 item 1: the overtake score's speed factor reads the vehicle's own Vmax (`max_speed`), never a lane speed or the latch R.
    /// The score the overtake task reads: the lane-change score times the Vmax speed factor (27.82 item 1), -1 with no same-direction lane.
    pub(super) fn overtake_score(&self, i: usize, e: &Eval, v_lead: f32) -> f32 {
        if e.target.is_some() { e.score * self.overtake_factor(i, v_lead) } else { -1.0 }
    }

    pub(super) fn overtake_factor(&self, i: usize, v_lead: f32) -> f32 {
        lc::overtake_speed_factor(self.kinds[i].max_speed, v_lead)
    }

    /// The overtake task (traffic.md 9) on a same-direction left lane; the return to the right is a forced change.
    fn overtake_tick(&mut self, i: usize, dt: f32) {
        let c = self.cars[i];
        let Some(mut ot) = c.ot else { return };
        let j = c.ot_lead as usize;
        let Some(l) = self.cars.get(j).copied().filter(|l| l.alive && j != i) else {
            self.cars[i].ot = None;
            return;
        };
        let (k, kl) = (self.kinds[i], self.kinds[j]);
        // Same-direction left lane only: the oncoming overtake needs overtake_alw zones (not in our lane data).
        let e = self.lc_eval(i, -1, false, 2.0, 2.0);
        let score = self.overtake_score(i, &e, l.speed);
        let d = ((l.position[0] - c.position[0]) as f32) * c.forward[0] + ((l.position[2] - c.position[2]) as f32) * c.forward[2];
        let gap = d - kl.back - k.front;
        let (a_o, v_o) = lc::ttc_own(c.speed, c.a);
        let close = Some(crate::aidrive::collision_time(a_o, v_o, l.a, l.speed, gap)).filter(|t| *t >= 0.0);
        let on_left = c.edge != l.edge && self.slots[c.edge as usize].0 < self.slots[l.edge as usize].0;
        // 27.31 item 3: the pull-out gate. Leader record rate by leader kind (18.14.1: a vehicle 1, 0 while it is itself held up); plan bits 0
        // and 29 are never set on our plan word; the side word is the left lane (this task only passes on the same-direction left lane); the
        // vehicle type scalar is the stock value -1.0 for every type (per-type signs unread, 27.31 item 3).
        let pull_gate = lc::pullout_child(&lc::PullOutIn {
            same_object: false, lead_rate: if l.held_mark { 0.0 } else { 1.0 }, plan_bit0: false, plan_bit29: false, lead_side: -1, type_scalar: -1.0,
            lane_p: u32::from(self.slots[c.edge as usize].0), score, same_object_score: score,
        })
        .is_some();
        let input = lc::OvertakeIn {
            dt, score, safety: c.ch.s, pull_gate, speed: c.speed, close, on_left, child_running: c.lc_child.is_some(),
            passed: d <= -(k.back + kl.front + 2.0), leader_gain: l.speed - c.speed, held_cleared: !c.held_mark,
        };
        let out = ot.tick(&input);
        let car = &mut self.cars[i];
        match out {
            lc::OvertakeOut::Keep => car.ot = Some(ot),
            lc::OvertakeOut::PullOut => {
                car.ot = Some(ot);
                car.lc_child = Some(ChangeTask::new(-1, false));
                car.lc_why = WHY_OVERTAKE_PULL;
                self.stats.overtake_pulls += 1;
            }
            lc::OvertakeOut::Return => {
                car.ot = Some(ot);
                car.lc_child = Some(ChangeTask::new(1, true));
                car.lc_why = WHY_OVERTAKE_RETURN;
            }
            lc::OvertakeOut::End => car.ot = None,
        }
    }

    /// One vehicle tick of 24.3, before the vehicle moves.
    pub(super) fn lane_change_tick(&mut self, i: usize, dt: f32) {
        let c = self.cars[i];
        if *LC_TRACE.get_or_init(|| std::env::var_os("OTS_TRAFFIC_LC_TRACE").is_some()) {
            self.stats.rec_samples += 1;
            self.stats.rec_held += u64::from(self.lc_record_any(i));
            if let Some(b) = *REC_BOX.get_or_init(|| std::env::var("OTS_TRAFFIC_REC_BOX").ok().and_then(|v| { let n: Vec<f32> = v.split(',').filter_map(|x| x.parse().ok()).collect(); (n.len() == 4).then(|| [n[0], n[1], n[2], n[3]]) })) {
                let p = c.position;
                self.stats.rec_in_box += u64::from(self.lc_record_any(i) && p[0] >= f64::from(b[0]) && p[0] <= f64::from(b[1]) && p[2] >= f64::from(b[2]) && p[2] <= f64::from(b[3]));
            }
        }
        if c.lc_left > 0.0 || c.kill {
            return;
        }
        if c.ot.is_some() && c.lc_child.is_none() {
            self.overtake_tick(i, dt);
            return;
        }
        if c.lc_task.is_none() && c.lc_child.is_none() {
            let (dir, why) = self.lc_direction_why(i);
            if self.lc_route_delta(i).is_some_and(|d| d != 0) {
                self.stats.lc_delta_ticks += 1;
            }
            if dir != 0 {
                self.cars[i].lc_task = Some(RouteTask::new(dir));
                self.cars[i].lc_why = why;
                self.stats.lc_tasks += 1;
            }
            return;
        }
        if let Some(mut child) = c.lc_child {
            let e = self.lc_eval(i, child.dir, child.forced, 2.0, 2.0);
            child.tick(&ChildIn { dt, score: e.score, safety: c.ch.s, curve_built: e.target.is_some(), age: c.age, ..ChildIn::default() });
            match child.state {
                State::Start | State::Moving => {
                    // curve_built was checked by the tick: switch lanes now.
                    if let Some(t) = e.target {
                        self.lc_switch(i, t);
                    }
                    self.cars[i].lc_child = None;
                    self.cars[i].lc_task = None;
                }
                s if s.terminal() => {
                    self.cars[i].lc_child = None;
                    self.cars[i].lc_task = None;
                }
                State::Return => {
                    // Aborted before any movement: nothing to drive back (24.7 return check with the vehicle still on its lane).
                    self.cars[i].lc_child = None;
                    self.cars[i].lc_task = None;
                }
                _ => self.cars[i].lc_child = Some(child),
            }
            return;
        }
        let Some(mut task) = c.lc_task else { return };
        let dir_now = self.lc_direction(i);
        let e = self.lc_eval(i, task.dir, false, 0.0, 0.0);
        let (a_o, v_o) = lc::ttc_own(c.speed, c.a);
        let leader_close = e.leader.map(|(gap, a, v)| crate::aidrive::collision_time(a_o, v_o, a, v, gap));
        let leader_close = leader_close.filter(|t| *t >= 0.0);
        let out = task.tick(&RouteIn { dt, dir_now, score: e.score, safety: c.ch.s, leader_close, own_oncoming: false, towing: self.kinds[i].trailer });
        match out {
            RouteOut::Wait => self.cars[i].lc_task = Some(task),
            RouteOut::StartChild => {
                self.cars[i].lc_task = Some(task);
                self.cars[i].lc_child = Some(ChangeTask::new(task.dir, false));
            }
            RouteOut::Ended => self.cars[i].lc_task = None,
            RouteOut::Failed => {
                self.cars[i].lc_task = None;
                self.stats.lc_failed += 1;
            }
        }
    }

    /// Moves vehicle `i` onto lane edge `t` and starts the lateral blend (24.6).
    pub(super) fn lc_switch(&mut self, i: usize, t: u32) {
        let g = self.graph.clone();
        let g = &*g;
        let c = self.cars[i];
        let (old_at, _) = at(g, c.edge, c.s);
        let s_new = (c.s * g.edges[t as usize].length / g.edges[c.edge as usize].length.max(1e-3)).min(g.edges[t as usize].length - 0.01);
        let (new_at, f) = at(g, t, s_new);
        let h = f[0].hypot(f[2]).max(1e-6);
        let off = ((old_at[0] - new_at[0]) as f32) * (-f[2] / h) + ((old_at[2] - new_at[2]) as f32) * (f[0] / h);
        let ex = lc::execution(c.s, c.speed, None);
        let succ_has = c.path_len > 0 && g.successors(t).iter().any(|&v| link::kind(v) == link::CONTINUE && link::edge(v) == c.path[0]);
        let car = &mut self.cars[i];
        car.edge = t;
        car.s = s_new;
        if !succ_has {
            car.path = [NONE; PATH];
            car.path_len = 0;
            car.dead_end = false;
            car.sib_for = NONE;
            car.route_sib = NONE;
            car.route_forced = false;
        }
        car.lc_off0 = off;
        car.lc_off = off;
        car.lc_len = ex.length;
        car.lc_left = ex.length;
        self.stats.lane_changes += 1;
        if let Some((w, r)) = self.window {
            if (old_at[0] - w[0]).hypot(old_at[2] - w[1]) <= r {
                self.stats.win_lane_changes += 1;
            }
        }
        if *LC_TRACE.get_or_init(|| std::env::var_os("OTS_TRAFFIC_LC_TRACE").is_some()) {
            let ((po, qo), (pt, qt)) = (self.slots[c.edge as usize], self.slots[t as usize]);
            println!("lc trace t {:.1}: slot {i} at {:.1},{:.1} v {:.1} age {:.1} P{po}/Q{qo} -> P{pt}/Q{qt} edge {} -> {} item {} why {} fx {:.2} left {:.0}", self.time, old_at[0], old_at[2], c.speed, c.age, c.edge, t, g.edges[t as usize].item, why_name(c.lc_why), c.forward[0], g.edges[c.edge as usize].length - c.s);
        }
        self.plan(i);
    }

    /// Advances the blend by the distance travelled this step.
    pub(super) fn lc_blend(c: &mut Car, step: f32) {
        if c.lc_left <= 0.0 {
            return;
        }
        c.lc_left -= step;
        if c.lc_left <= 0.0 {
            c.lc_left = 0.0;
            c.lc_off = 0.0;
        } else {
            let progress = 1.0 - c.lc_left / c.lc_len;
            c.lc_off = c.lc_off0 * 0.5 * (1.0 + (std::f32::consts::PI * progress).cos());
        }
    }
}

/// 27.12 rule 1: the applicability test of 24.4 c for the route rule and keep right: the lane-flag bit 20 clear, or a lane of at least 500 m
/// with at least 100 m left.
pub(crate) fn route_lane_applies(bit20: bool, length: f32, remaining: f32) -> bool {
    !bit20 || (length >= 500.0 && remaining >= 100.0)
}

#[cfg(test)]
mod c12_tests {
    use super::route_lane_applies;

    #[test]
    fn the_route_rule_applicability_test_27_12_rule_1() {
        assert!(route_lane_applies(false, 70.0, 10.0), "bit 20 clear: always");
        assert!(route_lane_applies(true, 500.0, 100.0));
        assert!(!route_lane_applies(true, 499.0, 300.0), "lane under 500 m");
        assert!(!route_lane_applies(true, 750.0, 99.9), "under 100 m left");
    }
}
