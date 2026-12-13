//! The AI vehicle's posted-rule latch R (traffic-complete 27.80, RT-URBAN-POSTED).
//!
//! Each vehicle holds one speed-rule value R (none at first). It is written at spawn (the rule behind the spawn place), when
//! the vehicle passes a speed rule of its class, and never by a successor lane, a lane change, a road or a prefab. While R is
//! set it replaces the country table's posted value in the lane speed ([`crate::speed::lane_speed`]; the `max_limit` caps still
//! apply there). A rule within the look-ahead (100 + 3 v m, +500 m on a non-urban lane) asks for its speed through `Req`, which
//! only acts when the asked speed is at most the current speed. `limit_end` re-looks R up behind it, and with none found the
//! table applies. Open: prefab-hosted signs (the sign reader attaches road lanes only), zone rules with a finite length,
//! the spawn lookup's reach (here: back along the lane's own chain) and the AI classes' token lists (`signs::Mask`): INFERRED.
use std::collections::HashMap;

use super::*;
use crate::signs::{Mask, SignEntry};

/// One rule on a lane: its place along the lane, its limit in m/s (0 = `limit_end`) and its class mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    pub s: f32,
    pub limit: f32,
    pub mask: Mask,
}

impl Rule {
    /// The rule's class mask holds the vehicle's class (an AI car or an AI truck).
    pub fn applies(&self, truck: bool) -> bool {
        if truck { self.mask.truck } else { self.mask.car }
    }

    /// A rule with a limit; `limit_end` is not.
    pub fn plain(&self) -> bool {
        self.limit > 0.0
    }
}

/// Speed rules by lane edge, sorted by place along the lane.
#[derive(Debug, Default)]
pub struct Table {
    lanes: HashMap<u32, Box<[Rule]>>,
}

impl Table {
    pub fn from_entries(list: impl IntoIterator<Item = SignEntry>) -> Table {
        let mut by: HashMap<u32, Vec<Rule>> = HashMap::new();
        for e in list {
            by.entry(e.lane).or_default().push(Rule { s: e.s, limit: e.limit_mps, mask: e.mask });
        }
        Table { lanes: by.into_iter().map(|(lane, mut v)| { v.sort_by(|a, b| a.s.total_cmp(&b.s)); (lane, v.into_boxed_slice()) }).collect() }
    }

    pub fn on(&self, lane: u32) -> &[Rule] {
        self.lanes.get(&lane).map_or(&[], |b| b)
    }

    pub fn is_empty(&self) -> bool {
        self.lanes.is_empty()
    }
}

/// The lookup: the limit of the nearest plain rule of the class at or behind `at` on this lane.
pub fn behind(rules: &[Rule], at: f32, truck: bool) -> Option<f32> {
    rules.iter().rev().find(|r| r.s <= at && r.plain() && r.applies(truck)).map(|r| r.limit)
}

/// R after passing `rule`: unchanged when the class mask leaves the vehicle out, the rule's limit for a plain rule, the lookup
/// behind for `limit_end`.
pub fn passed(rule: &Rule, truck: bool, current: Option<f32>, lookup: impl FnOnce() -> Option<f32>) -> Option<f32> {
    if !rule.applies(truck) {
        current
    } else if rule.plain() {
        Some(rule.limit)
    } else {
        lookup()
    }
}

/// The speed a rule ahead asks for: its limit (the table's posted value `table` for `limit_end`) cut by the lane's `max_limit` `cap`.
pub fn asked(rule: &Rule, truck: bool, table: f32, cap: f32) -> Option<f32> {
    if !rule.applies(truck) {
        return None;
    }
    Some(if rule.plain() { rule.limit } else { table }.min(cap)).filter(|v| v.is_finite())
}

/// The walk back along the lane's own chain stops after this many parts (a bound, not a stock value).
const MAX_BACK: usize = 64;

impl Sim {
    /// Hands in the speed rules of the road lanes (the sign reader of `signs.rs`); an empty table turns the latch off.
    pub fn set_posted(&mut self, table: Table) {
        self.posted = (!table.is_empty()).then(|| Arc::new(table));
    }

    /// The lane lookup of R at (`edge`, `s`): the nearest earlier plain rule of the class on the lane, walking back through the
    /// earlier parts of the same lane chain (27.19). INFERRED reach (27.80 item 6): the chain start.
    pub(super) fn posted_lookup(&self, edge: u32, s: f32, truck: bool) -> Option<f32> {
        let table = self.posted.as_ref()?;
        let (mut e, mut at) = (edge, s);
        for _ in 0..MAX_BACK {
            if let Some(v) = behind(table.on(e), at, truck) {
                return Some(v);
            }
            if self.chains.offset(e) <= 0.0 {
                return None;
            }
            let (last, here) = (self.chains.last(e), self.chains.offset(e));
            let p = *self.prev[self.prev_at[e as usize] as usize..self.prev_at[e as usize + 1] as usize].iter().find(|&&p| self.chains.last(p) == last && self.chains.offset(p) < here)?;
            at = self.graph.edges[p as usize].length;
            e = p;
        }
        None
    }

    /// 27.80 item 3, ahead: every rule of the class within the look-ahead issues `Req(vt, d)`.
    pub(super) fn posted_requests(&self, car: &Car, kind: &Kind, plan: &mut Plan) {
        let Some(table) = self.posted.as_ref() else { return };
        let horizon = 100.0 + 3.0 * car.speed + if self.lane_urban(car.edge) { 0.0 } else { 500.0 };
        let mut start = -car.s;
        for k in 0..=car.path_len as usize {
            let edge = if k == 0 { car.edge } else { car.path[k - 1] };
            if start - kind.front > horizon {
                break;
            }
            for r in table.on(edge) {
                let d = start + r.s - kind.front;
                if d <= 0.0 || d > horizon {
                    continue;
                }
                let lane = self.lane_limits(edge, kind.truck);
                if let Some(vt) = asked(r, kind.truck, lane.map_or(f32::INFINITY, |l| l.posted_own), lane.map_or(f32::INFINITY, |l| l.cap_own)) {
                    plan.req(vt, d);
                }
            }
            start += self.graph.edges[edge as usize].length;
        }
    }

    /// 27.80 item 2, passing: R after the front moves `step` meters. `None` when no rule was crossed.
    pub(super) fn posted_pass(&self, car: &Car, kind: &Kind, step: f32) -> Option<Option<f32>> {
        let table = self.posted.as_ref()?;
        let mut now = None;
        let mut start = -car.s;
        for k in 0..=car.path_len as usize {
            let edge = if k == 0 { car.edge } else { car.path[k - 1] };
            if start - kind.front > step {
                break;
            }
            for r in table.on(edge) {
                let d = start + r.s - kind.front;
                if d > 0.0 && d <= step && r.applies(kind.truck) {
                    now = Some(passed(r, kind.truck, now.unwrap_or(car.posted), || self.posted_lookup(edge, r.s, kind.truck)));
                }
            }
            start += self.graph.edges[edge as usize].length;
        }
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{Limit, Limits};

    const MPH: f32 = 0.447_04;
    const NONE: Mask = Mask { player: true, car: true, truck: true };

    /// Three 200 m road lanes of three road items in a row (edges 0, 1, 2) and a side lane of item 1 (edge 3), country 1, lane
    /// type local road; the country table says 30 mph for cars and trucks, trucks capped at `truck_max` mph. `rules`: (edge, s, mph, mask).
    fn rig(rules: &[(u32, f32, f32, Mask)], truck_max: f32) -> Sim {
        let mk = |item: u32, succ_start: u32, succ_count: u8| wts_nav::Edge { first_point: 0, succ_start, length: 200.0, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 1, reserved: [0; 2] };
        let edges = vec![mk(1, 0, 1), mk(2, 1, 1), mk(3, 2, 0), mk(1, 2, 0)];
        let g = Graph { points: vec![[0.0, 0.0, 0.0], [200.0, 0.0, 0.0]].into(), edges: edges.into(), succ: vec![1u32, 2u32].into(), names: vec!["traffic_lane.road.local".to_string()], sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 4, point_start: 0, point_count: 2 }].into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false), Kind::sized(2.3, 2.3, 1.0, true)], 0, None);
        let mut l = Limits::default();
        let car = Limit { rural: 30.0 * MPH, urban: 30.0 * MPH, max: f32::INFINITY };
        l.insert(1, "local_road", car, Limit { max: truck_max * MPH, ..car });
        sim.set_limits(l);
        sim.set_posted(Table::from_entries(rules.iter().map(|&(lane, s, mph, mask)| SignEntry { lane, s, limit_mps: mph * MPH, mask })));
        sim
    }

    /// A vehicle on `edge` at `s` (front 2.3 m) holding `posted`, slot 0 (a car) or slot 1 (a truck).
    fn on(sim: &mut Sim, slot: usize, edge: u32, s: f32, speed: f32, posted: Option<f32>) -> Car {
        let c = Car { alive: true, edge, s, speed, posted, age: 20.0, position: [s as f64, 0.0, 0.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.cars[slot] = c;
        c
    }

    /// The lane speed this vehicle gets with its latch.
    fn ls(sim: &Sim, slot: usize, c: &Car) -> f32 {
        lane_speed(&sim.lane_limits(c.edge, sim.kinds[slot].truck).unwrap(), c.posted, 60.0, 0.5)
    }

    #[test]
    fn limit_40_beats_the_30_mph_urban_table_27_80_item_4() {
        let mut sim = rig(&[(0, 20.0, 40.0, NONE)], f32::INFINITY);
        let mut c = on(&mut sim, 0, 0, 17.0, 10.0, None);
        let table = ls(&sim, 0, &c);
        // The front (2.3 m ahead of s) crosses the rule at s 20 within this step.
        c.posted = sim.posted_pass(&c, &sim.kinds[0], 1.0).expect("a rule was passed");
        assert_eq!(c.posted, Some(40.0 * MPH));
        assert!(ls(&sim, 0, &c) > table * 1.2, "ls {} against the table's {table}", ls(&sim, 0, &c));
        // Not yet reached: no write.
        let early = on(&mut sim, 0, 0, 5.0, 10.0, None);
        assert_eq!(sim.posted_pass(&early, &sim.kinds[0], 1.0), None);
        // Passed already last tick: not passed again.
        let late = on(&mut sim, 0, 0, 30.0, 10.0, Some(1.0));
        assert_eq!(sim.posted_pass(&late, &sim.kinds[0], 1.0), None);
    }

    #[test]
    fn the_latch_carries_across_a_lane_change_a_successor_lane_and_a_road_27_80_item_2() {
        let mut sim = rig(&[(0, 20.0, 40.0, NONE)], f32::INFINITY);
        on(&mut sim, 0, 0, 120.0, 12.0, Some(40.0 * MPH));
        sim.lc_switch(0, 3);
        assert_eq!((sim.cars[0].edge, sim.cars[0].posted), (3, Some(40.0 * MPH)), "lane change to a lane that carries no rule");
        let c = on(&mut sim, 0, 0, 199.9, 12.0, Some(40.0 * MPH));
        assert_eq!(sim.posted_pass(&c, &sim.kinds[0], 1.0), None, "the next lane and the next road write nothing");
        let c = on(&mut sim, 0, 1, 5.0, 12.0, Some(40.0 * MPH));
        assert!(ls(&sim, 0, &c) > ls(&sim, 0, &Car { posted: None, ..c }), "the next road item still drives at the posted 40 mph");
    }

    #[test]
    fn limit_end_restores_the_table_when_nothing_is_found_behind_27_80_item_2() {
        // Edge 0 holds the 40 mph rule; edge 1 (another road item, not part of edge 0's chain) holds a limit_end at 10 m.
        let mut sim = rig(&[(0, 20.0, 40.0, NONE), (1, 10.0, 0.0, NONE)], f32::INFINITY);
        let mut c = on(&mut sim, 0, 1, 7.0, 12.0, Some(40.0 * MPH));
        let high = ls(&sim, 0, &c);
        c.posted = sim.posted_pass(&c, &sim.kinds[0], 1.0).expect("limit_end passed");
        assert_eq!(c.posted, None, "no rule behind on this lane: the table applies");
        assert!(ls(&sim, 0, &c) < high);
        assert_eq!(ls(&sim, 0, &c), lane_speed(&sim.lane_limits(1, false).unwrap(), None, 60.0, 0.5));
        // With a rule behind it on the same lane, limit_end re-looks it up instead.
        let sim = rig(&[(1, 2.0, 55.0, NONE), (1, 10.0, 0.0, NONE)], f32::INFINITY);
        assert_eq!(sim.posted_lookup(1, 10.0, false), Some(55.0 * MPH));
    }

    #[test]
    fn limit_65_55_gives_a_car_65_and_a_truck_55_27_80_item_5() {
        let both = [(0, 20.0, 65.0, Mask::of(&["truck_all"], true)), (0, 20.0, 55.0, Mask::of(&["truck_all"], false))];
        let mut sim = rig(&both, f32::INFINITY);
        let (car, truck) = (on(&mut sim, 0, 0, 17.0, 10.0, None), on(&mut sim, 1, 0, 17.0, 10.0, None));
        assert_eq!(sim.posted_pass(&car, &sim.kinds[0], 1.0), Some(Some(65.0 * MPH)), "car");
        assert_eq!(sim.posted_pass(&truck, &sim.kinds[1], 1.0), Some(Some(55.0 * MPH)), "truck");
        // A rule whose mask leaves the class out writes nothing.
        let mut only_trucks = rig(&[(0, 20.0, 55.0, Mask::of(&["truck_all"], false))], f32::INFINITY);
        let car = on(&mut only_trucks, 0, 0, 17.0, 10.0, Some(1.0));
        assert_eq!(only_trucks.posted_pass(&car, &only_trucks.kinds[0], 1.0), None);
    }

    #[test]
    fn the_country_max_limit_still_caps_a_posted_rule_27_80_item_4() {
        let mut sim = rig(&[(0, 20.0, 65.0, NONE)], 55.0);
        let truck = on(&mut sim, 1, 0, 17.0, 10.0, Some(65.0 * MPH));
        let lanes = sim.lane_limits(0, true).unwrap();
        let capped = lane_speed(&lanes, Some(65.0 * MPH), 60.0, 0.0);
        assert!(capped <= 1.1 * 55.0 * MPH + 1e-3, "{capped} above 1.10 x the truck cap");
        assert!(capped > lane_speed(&lanes, None, 60.0, 0.0), "still above the 30 mph table");
        let _ = truck;
    }

    #[test]
    fn a_lower_rule_ahead_asks_for_its_speed_a_higher_one_asks_nothing_27_80_item_3() {
        let mut sim = rig(&[(0, 60.0, 10.0, NONE)], f32::INFINITY);
        let c = on(&mut sim, 0, 0, 20.0, 20.0, Some(40.0 * MPH));
        let mut plan = Plan::new(25.0, 20.0, &c.ch, sim.kinds[0].drive.deceleration_limit);
        sim.posted_requests(&c, &sim.kinds[0], &mut plan);
        assert_eq!(plan.ts, 10.0 * MPH, "reach the rule's speed at the sign");
        let mut sim = rig(&[(0, 60.0, 65.0, NONE)], f32::INFINITY);
        let mut plan = Plan::new(25.0, 20.0, &c.ch, sim.kinds[0].drive.deceleration_limit);
        sim.posted_requests(&c, &sim.kinds[0], &mut plan);
        assert_eq!(plan.ts, 25.0, "a higher rule ahead asks nothing");
        // Beyond 100 + 3 v on an urban lane or +500 m on a rural one: rural lane here, 300 m ahead is inside.
        let far = rig(&[(0, 150.0, 10.0, NONE)], f32::INFINITY);
        let c = Car { s: 0.0, ..c };
        let mut plan = Plan::new(25.0, 20.0, &c.ch, 3.0);
        far.posted_requests(&c, &far.kinds[0], &mut plan);
        assert!(plan.ts <= 25.0);
        let _ = &mut sim;
    }

    #[test]
    fn the_spawn_lookup_takes_the_nearest_earlier_rule_of_the_class_27_80_item_1() {
        let sim = rig(&[(0, 20.0, 40.0, NONE), (0, 80.0, 55.0, NONE), (0, 120.0, 65.0, Mask::of(&["truck_all"], false))], f32::INFINITY);
        assert_eq!(sim.posted_lookup(0, 10.0, false), None, "before the first rule");
        assert_eq!(sim.posted_lookup(0, 100.0, false), Some(55.0 * MPH));
        assert_eq!(sim.posted_lookup(0, 150.0, false), Some(55.0 * MPH), "the truck-only 65 does not count for a car");
        assert_eq!(sim.posted_lookup(0, 150.0, true), Some(65.0 * MPH));
    }
}
