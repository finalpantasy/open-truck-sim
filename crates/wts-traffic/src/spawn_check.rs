//! The spawn attempt's settled rules (spec `traffic-complete.md` sections 6.3, 6.4, 6.6, 6.8, 8 step 3 and 10.2 step 6;
//! all [code] unless a line says [measured]). Pure functions and small state; `sim.rs` calls them.
//!
//! Open and not built here: the lane-end test of the border rule (C-P2-8), danger rule kinds (C-P2-10), convoy tags
//! (C-P2-22), the standstill-margin field choice (C-P2-4; the car 0.6 and truck 0.8 values are data and used).

/// ai_spacing_time (low, high) seconds (6.6 [measured, T 1]).
pub const SPACING: [f32; 2] = [0.6, 2.0];
/// Follower time gap: 1.5 x ai_spacing_time high = 3.0 s (6.6 step 2).
pub const FOLLOWER_GAP: f32 = 3.0;
/// Extra search range beyond the two extents (6.6 queries).
pub const QUERY_EXTRA: f32 = 150.0;
/// vehicle_cache_refresh, seconds (6.3 [measured]).
pub const CACHE_LIFE: f32 = 5.0;
/// Pending records match within this many meters, inclusive (6.1 step 7).
pub const PENDING_MATCH: f32 = 1.0;
/// ai_item_cache_distance_min, ai_item_cache_time and the rural extra (6.8 [measured]).
pub const ITEM_CACHE_MIN: f32 = 100.0;
pub const ITEM_CACHE_TIME: f32 = 3.0;
pub const RURAL_EXTRA: f32 = 500.0;

/// An occupant of the lane: along-lane position of its origin, extents, speed and standstill margin (6.6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Occupant {
    pub pos: f32,
    pub front: f32,
    pub back: f32,
    pub speed: f32,
    pub margin: f32,
}

/// 6.6 queries: the nearest occupant ahead of `p` (0 < d <= range, d = pos - p; accepted when d minus its rear extent
/// is below the range), the nearest behind (d = p - pos, minus its front extent).
pub fn nearest_ahead(occ: &[Occupant], p: f32, range: f32) -> Option<Occupant> {
    let mut best: Option<(f32, Occupant)> = None;
    for o in occ {
        let d = o.pos - p;
        if d > 0.0 && d <= range && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, *o));
        }
    }
    best.filter(|(d, o)| d - o.back < range).map(|(_, o)| o)
}

pub fn nearest_behind(occ: &[Occupant], p: f32, range: f32) -> Option<Occupant> {
    let mut best: Option<(f32, Occupant)> = None;
    for o in occ {
        let d = p - o.pos;
        if d > 0.0 && d <= range && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, *o));
        }
    }
    best.filter(|(d, o)| d - o.front < range).map(|(_, o)| o)
}

/// 6.6 queries "nothing on this lane": the search goes on into the lane's only next lane, its occupants shifted by this lane's `length`.
/// Added only when no occupant is ahead on the lane itself.
pub fn add_next_lane(occ: &mut Vec<Occupant>, next: &[Occupant], length: f32, s: f32, a: f32, b: f32) {
    if nearest_ahead(occ, (s - b).max(0.0), a + b + QUERY_EXTRA).is_none() {
        occ.extend(next.iter().map(|o| Occupant { pos: o.pos + length, ..*o }));
    }
}

/// 6.6 follow flag (27.59 item 2): vehicles waiting in the group rules ahead join the occupants at (ln - s) + max(key, 0) from the
/// point; `queue` positions are the keys (distance before the rule minus the waiting vehicle's front). Kept when the key is inside
/// the range left past the lane end, R' = R - (ln - s); the nearest occupant still wins in the queries.
pub fn add_waiting(occ: &mut Vec<Occupant>, queue: &[Occupant], ln: f32, s: f32, a: f32, b: f32) {
    let left = a + b + QUERY_EXTRA - (ln - s);
    occ.extend(queue.iter().filter(|o| o.pos.max(0.0) < left).map(|o| Occupant { pos: ln + o.pos.max(0.0), ..*o }));
}

/// 6.6 queries "nothing on this lane": behind, the search goes on into the lane's only previous lane (and on, while nothing is
/// found and range is left), its occupants shifted back by `shift` (the summed length of the lanes between). Added only when no
/// occupant is behind yet, so a stopped vehicle whose body still overhangs from the previous lane limits the spawn (22.12).
pub fn add_prev_lane(occ: &mut Vec<Occupant>, prev: &[Occupant], shift: f32, ln: f32, s: f32, a: f32, b: f32) {
    if nearest_behind(occ, ln.min(s + a), a + b + QUERY_EXTRA).is_none() {
        occ.extend(prev.iter().map(|o| Occupant { pos: o.pos - shift, ..*o }));
    }
}

/// 6.6: the free-space origin on a lane of length `ln` for a vehicle with front extent `a`, rear extent `b`, safety
/// draw `k` and standstill margin `m_new`, requested at `s`. `has_prev`: the lane has previous lanes. `None` is "no
/// free space" (retry class).
pub fn free_space(ln: f32, s: f32, a: f32, b: f32, k: f32, m_new: f32, has_prev: bool, occ: &[Occupant]) -> Option<f32> {
    let mut lower = if has_prev { 0.0 } else { -b };
    let mut upper = ln;
    let range = a + b + QUERY_EXTRA;
    if let Some(f) = nearest_behind(occ, ln.min(s + a), range) {
        lower = lower.max(f.pos + f.front + (FOLLOWER_GAP * f.speed).max(m_new));
    }
    if let Some(l) = nearest_ahead(occ, (s - b).max(0.0), range) {
        let gap = SPACING[0] + (SPACING[1] - SPACING[0]) * k.clamp(0.0, 1.0);
        upper = upper.min(l.pos - l.back - (gap * l.speed).max(l.margin));
    }
    if upper - lower < a + b {
        return None;
    }
    // Clamp into [lower + b, upper - a] (lower bound last when they cross), then into [0, ln].
    let o = s.min(upper - a).max(lower + b);
    Some(o.clamp(0.0, ln))
}

/// 6.8: the path length the route planner must reach, from the start speed `v0` and the lane's urban bit.
pub fn path_distance(v0: f32, urban: bool) -> f32 {
    ITEM_CACHE_MIN + ITEM_CACHE_TIME * v0 + if urban { 0.0 } else { RURAL_EXTRA }
}

/// 6.8 border rule, its length half: a planned path shorter than min(4 v0, D) is "too short"; the caller also needs
/// the last lane to lack next lanes and (open, C-P2-8) fail the lane-end test, so this is only a necessary condition.
pub fn path_too_short(path_len: f32, v0: f32, d: f32) -> bool {
    path_len < (4.0 * v0).min(d)
}

/// 8 step 3, after the planner rounds: the leader gap below 0.5 stops the vehicle; every tracked obstacle caps it at
/// 0.9 x max(0, its speed) (skipped ones are not passed in); above max_speed it becomes max_speed and `a` is cut to
/// at most 0. Returns (v, a); the mover starts at v with min(a, 0).
pub fn start_state(mut v: f32, mut a: f32, max_speed: f32, leader_gap: Option<f32>, obstacle_speeds: &[f32]) -> (f32, f32) {
    if leader_gap.is_some_and(|g| g < 0.5) {
        v = 0.0;
    }
    for &s in obstacle_speeds {
        v = v.min(0.9 * s.max(0.0));
    }
    if v > max_speed {
        v = max_speed;
        a = a.min(0.0);
    }
    (v, a.min(0.0))
}

/// traffic-complete 10.2 step 6: a vehicle with a trailer has its far end tested too when it is more than 30 m from the tractor's origin.
pub fn far_end_tested(trailer_far_end_distance: f32) -> bool {
    trailer_far_end_distance * trailer_far_end_distance > 900.0
}

/// One pending record (6.4): the lane, the position, the rule and how many spawns it owes.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub lane: u32,
    pub pos: f32,
    pub rule: usize,
    pub n: u32,
    /// A prefab lane of chained curves (27.56): the retry rebuilds the whole lane from it (27.66 item 5); `lane` is its first
    /// curve and `pos` runs along the whole lane.
    pub chain: Option<LaneChain>,
}

/// A lane of chained curves: (curve, start distance) in order, and the lane length (27.56).
pub type LaneChain = (Vec<(u32, f32)>, f32);

/// The pending list (6.4): no time limit; a record dies when its count reaches 0 or its lane is gone.
#[derive(Clone, Debug, Default)]
pub struct PendingList {
    pub records: Vec<Pending>,
}

impl PendingList {
    /// 6.1 step 7: the first record in list order with the same lane, |pos difference| <= 1.0 and the same rule.
    pub fn find(&self, lane: u32, pos: f32, rule: usize) -> Option<usize> {
        self.records.iter().position(|r| crate::attempt::pending_matches((r.lane, r.pos, r.rule as u32), lane, pos, Some(rule as u32)))
    }

    /// A retry-class result from a spawn point: open a record, or add 1 to the matching one's counter.
    pub fn retry(&mut self, lane: u32, pos: f32, rule: usize, chain: Option<LaneChain>) {
        match self.find(lane, pos, rule) {
            Some(i) => self.records[i].n += 1,
            None => self.records.push(Pending { lane, pos, rule, n: 1, chain }),
        }
    }

    /// 6.4 after a record's own attempt: a retry-class result changes nothing, any other result is n - 1 and 0 deletes.
    pub fn settle(&mut self, i: usize, retry_class: bool) {
        if retry_class {
            return;
        }
        self.records[i].n -= 1;
        if self.records[i].n == 0 {
            self.records.remove(i);
        }
    }

    /// 6.1 step 5: a pending record exists for this spot and rule.
    pub fn pending_at(&self, lane: u32, pos: f32, rule: usize) -> bool {
        self.find(lane, pos, rule).is_some()
    }

    /// 6.4 on the 10 Hz tick: delete records whose lane is gone.
    pub fn retain_lanes(&mut self, alive: impl Fn(u32) -> bool) {
        self.records.retain(|r| alive(r.lane));
    }

    /// 10.4: empty (teleport, save load).
    pub fn clear(&mut self) {
        self.records.clear();
    }
}

/// A prepared vehicle (6.3): rule, model readiness and the age timer, which runs only while the model is ready.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prepared {
    pub rule: usize,
    /// The region of the first spot it was prepared for (6.1 step 3: later spots must match it).
    pub region: u32,
    pub ready: bool,
    pub age: f32,
    /// Frame polls so far while not ready (6.2).
    pub polls: u8,
}

#[derive(Clone, Debug, Default)]
pub struct PreparedCache {
    pub entries: Vec<Prepared>,
}

impl PreparedCache {
    /// 6.1 step 4: a new entry, not ready, age timer 5 s.
    pub fn prepare(&mut self, rule: usize) -> usize {
        self.prepare_in(rule, 0)
    }

    /// [`Self::prepare`] with the region of the first spot (6.1 step 3).
    pub fn prepare_in(&mut self, rule: usize, region: u32) -> usize {
        self.entries.push(Prepared { rule, region, ready: false, age: CACHE_LIFE, polls: 0 });
        self.entries.len() - 1
    }

    /// 6.3 every frame: ready entries age and are destroyed at <= 0; a failed poll destroys the entry; loading waits.
    /// `poll(i)` is Some(ready) or None when the poll failed.
    pub fn frame(&mut self, dt: f32, mut poll: impl FnMut(usize) -> Option<bool>) {
        let mut i = 0;
        while i < self.entries.len() {
            let e = &mut self.entries[i];
            if !e.ready {
                match poll(i) {
                    None => {
                        self.entries.remove(i);
                        continue;
                    }
                    Some(r) => e.ready = r,
                }
            } else {
                e.age -= dt;
                if e.age <= 0.0 {
                    self.entries.remove(i);
                    continue;
                }
            }
            i += 1;
        }
    }

    /// 6.1 step 3: the first ready entry of this rule that `matches`.
    pub fn find_ready(&self, rule: usize, mut matches: impl FnMut(&Prepared) -> bool) -> Option<usize> {
        self.entries.iter().position(|e| e.ready && e.rule == rule && matches(e))
    }

    /// The vehicle leaves the cache when it is created (6.1 step 6).
    /// The frame poll when every model resource is already resident (ours: the pool's models are loaded): the first poll
    /// submits the background job and reports still loading, the next finishes every later stage inside that poll, so an
    /// entry is ready on its second frame and never inside the attempt that prepared it. traffic-complete 6.2, 6.3.
    pub fn frame_resident(&mut self, dt: f32) {
        self.frame(dt, |_| Some(false));
        // `frame` left every not-ready entry loading; advance the poll count and complete the stages after the job.
        for e in &mut self.entries {
            if !e.ready {
                e.polls = e.polls.saturating_add(1);
                e.ready = e.polls >= 2;
            }
        }
    }

    pub fn take(&mut self, i: usize) -> Prepared {
        self.entries.remove(i)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn occ(pos: f32, speed: f32) -> Occupant {
        Occupant { pos, front: 2.0, back: 2.0, speed, margin: 0.6 }
    }

    #[test]
    fn free_space_empty_lane_keeps_the_request() {
        // traffic-complete 6.6 step 5
        assert_eq!(free_space(200.0, 50.0, 2.0, 2.0, 0.5, 0.6, true, &[]), Some(50.0));
    }


    #[test]
    fn a_vehicle_just_over_the_lane_end_is_a_leader_for_a_spawn_on_the_lane_6_6() {
        // The app overlap: spawn requested 4.4 m before the end of a 45.2 m lane, a vehicle 0.3 m into the next lane at 8.2 m/s.
        let (ln, s, a, b) = (45.2, 40.8, 3.5, 3.5);
        let leader_rear = ln + 0.3 - occ(0.0, 0.0).back;
        let mut here: Vec<Occupant> = Vec::new();
        let before = free_space(ln, s, a, b, 0.5, 3.0, true, &here).expect("empty lane: any spot");
        assert!(before + a > leader_rear, "without the next lane the front ({}) reaches into the leader (rear {leader_rear})", before + a);
        add_next_lane(&mut here, &[occ(0.3, 8.2)], ln, s, a, b);
        if let Some(o) = free_space(ln, s, a, b, 0.5, 3.0, true, &here) {
            assert!(o + a < leader_rear, "origin {o}: the front {} is not behind the leader's rear {leader_rear}", o + a);
        }
    }
    #[test]
    fn a_stopped_vehicle_overhanging_from_the_previous_lane_blocks_the_spawn_6_6() {
        // The app overlap (-1.60 m): a stopped car's origin 3.4 m before the end of a 20 m previous lane (front 3.5 m past it),
        // a spawn requested 2.9 m into the lane.
        let (ln, s, a, b, plen) = (45.0, 2.9, 3.5, 3.5, 20.0);
        let mut here: Vec<Occupant> = Vec::new();
        let before = free_space(ln, s, a, b, 0.5, 0.6, true, &here).expect("empty lane");
        let stopped = Occupant { pos: plen - 3.4, front: 3.5, back: 3.5, speed: 0.0, margin: 0.6 };
        let front_in_lane = stopped.front - 3.4;
        assert!(before - b < front_in_lane, "without the previous lane the rear ({}) is inside the stopped front", before - b);
        add_prev_lane(&mut here, &[stopped], plen, ln, s, a, b);
        let o = free_space(ln, s, a, b, 0.5, 0.6, true, &here).expect("room further in");
        assert!(o - b >= front_in_lane + 0.6 - 1e-4, "origin {o}: the rear {} is clear of the overhanging front", o - b);
        // Out of range behind: no occupant added.
        let far = Occupant { pos: 0.0, ..stopped };
        let mut here = Vec::new();
        add_prev_lane(&mut here, &[far], plen + 300.0, ln, s, a, b);
        assert_eq!(free_space(ln, 40.0, a, b, 0.5, 0.6, true, &here), Some(40.0));
    }

    #[test]
    fn free_space_follower_pushes_origin_forward() {
        // traffic-complete 6.6 step 2: follower at 40 (front 42) at 10 m/s: lower = 42 + 30 = 72; origin clamped up to lower + B = 74
        let o = free_space(200.0, 50.0, 2.0, 2.0, 0.5, 0.6, true, &[occ(40.0, 10.0)]);
        assert_eq!(o, Some(74.0));
    }

    #[test]
    fn free_space_leader_pulls_origin_back_and_refuses_when_full() {
        // traffic-complete 6.6 step 3: leader at 60 (rear 58) at 10 m/s, k = 0: gap 0.6 x 10 = 6 -> upper = 52; origin <= 52 - A = 50
        assert_eq!(free_space(200.0, 55.0, 2.0, 2.0, 0.0, 0.6, true, &[occ(60.0, 10.0)]), Some(50.0));
        // traffic-complete 6.6 step 4: follower and leader 20 m apart at speed leave no room
        assert_eq!(free_space(200.0, 50.0, 2.0, 2.0, 1.0, 0.6, true, &[occ(40.0, 10.0), occ(60.0, 10.0)]), None);
    }

    #[test]
    fn free_space_no_previous_lane_lowers_the_bound() {
        // traffic-complete 6.6 step 1: lower = -B without previous lanes; a lane just long enough for the body accepts
        assert_eq!(free_space(4.0, 0.0, 2.0, 2.0, 0.5, 0.6, false, &[]), Some(0.0));
        assert_eq!(free_space(3.0, 0.0, 2.0, 2.0, 0.5, 0.6, true, &[]), None);
    }

    #[test]
    fn queries_respect_range_and_nearest() {
        // traffic-complete 6.6 queries: 0 < d <= R, nearest wins, standing on the point is not ahead
        let o = [occ(10.0, 0.0), occ(30.0, 0.0), occ(500.0, 0.0)];
        assert_eq!(nearest_ahead(&o, 5.0, 154.0).unwrap().pos, 10.0);
        assert_eq!(nearest_ahead(&o, 10.0, 154.0).unwrap().pos, 30.0);
        assert!(nearest_ahead(&o, 400.0, 100.0).is_none() || nearest_ahead(&o, 400.0, 100.0).unwrap().pos == 500.0);
        assert_eq!(nearest_behind(&o, 35.0, 154.0).unwrap().pos, 30.0);
    }

    #[test]
    fn path_distance_adds_rural_extra() {
        // traffic-complete 6.8: 100 + 3 v0, plus 500 when not urban
        assert_eq!(path_distance(10.0, true), 130.0);
        assert_eq!(path_distance(10.0, false), 630.0);
        assert!(path_too_short(30.0, 10.0, 130.0));
        assert!(!path_too_short(40.0, 10.0, 130.0));
    }

    #[test]
    fn start_state_clamps() {
        // traffic-complete 8 step 3
        assert_eq!(start_state(20.0, -2.7, 30.0, Some(0.4), &[]), (0.0, -2.7));
        assert_eq!(start_state(20.0, -2.7, 30.0, Some(0.5), &[]), (20.0, -2.7));
        assert_eq!(start_state(20.0, -2.7, 30.0, None, &[10.0, -5.0]), (0.0, -2.7));
        assert_eq!(start_state(40.0, 1.0, 30.0, None, &[]), (30.0, 0.0));
    }

    #[test]
    fn far_end_threshold_is_900_m2() {
        // traffic-complete 10.2 step 6
        assert!(!far_end_tested(30.0));
        assert!(far_end_tested(30.1));
    }

    #[test]
    fn pending_records_match_count_and_settle() {
        // traffic-complete 6.1 step 7, traffic-complete 6.4
        let mut p = PendingList::default();
        p.retry(7, 100.0, 2, None);
        p.retry(7, 101.0, 2, None); // inclusive 1.0
        assert_eq!(p.records.len(), 1);
        assert_eq!(p.records[0].n, 2);
        p.retry(7, 101.5, 2, None);
        p.retry(7, 100.0, 3, None);
        assert_eq!(p.records.len(), 3);
        p.settle(0, true);
        assert_eq!(p.records[0].n, 2);
        p.settle(0, false);
        assert_eq!(p.records[0].n, 1);
        p.settle(0, false);
        assert_eq!(p.records.len(), 2);
        p.retain_lanes(|l| l != 7);
        assert!(p.records.is_empty());
    }

    #[test]
    fn cache_ages_only_when_ready_and_drops_failed_polls() {
        // traffic-complete 6.3
        let mut c = PreparedCache::default();
        c.prepare(1);
        c.prepare(1);
        c.frame(10.0, |i| if i == 0 { Some(false) } else { None });
        assert_eq!(c.entries.len(), 1); // the failed poll is gone, the loading one waits
        c.frame(10.0, |_| Some(true)); // becomes ready, does not age this frame
        assert_eq!(c.entries[0].age, CACHE_LIFE);
        assert_eq!(c.find_ready(1, |_| true), Some(0));
        c.frame(4.9, |_| Some(true));
        assert_eq!(c.entries.len(), 1);
        c.frame(0.1, |_| Some(true));
        assert!(c.entries.is_empty());
    }

    #[test]
    fn a_resident_model_is_ready_on_the_second_frame_poll() {
        // traffic-complete 6.2: never ready inside the attempt that prepared it; the first poll submits the job, the next
        // finishes every stage; the 5 s life starts once ready (6.3).
        let mut c = PreparedCache::default();
        c.prepare(0);
        assert_eq!(c.find_ready(0, |_| true), None);
        c.frame_resident(0.1);
        assert_eq!(c.find_ready(0, |_| true), None);
        c.frame_resident(0.1);
        assert_eq!(c.find_ready(0, |_| true), Some(0));
        assert_eq!(c.entries[0].age, CACHE_LIFE);
        for _ in 0..51 {
            c.frame_resident(0.1);
        }
        assert!(c.entries.is_empty());
    }
}
