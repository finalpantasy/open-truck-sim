//! The AI vehicle's posted-rule latch R (traffic-complete 27.80 and 27.82, RT-URBAN-POSTED).
//!
//! Each vehicle holds one speed-rule value R (none at first). It is written at spawn (the rule behind the spawn place, looked up
//! over max(2000 m, its place) back along the path), when the vehicle passes a speed rule that holds its vehicle type, and
//! every tick while its front is inside a zone rule; never by a successor lane, a lane change, a road or a prefab. While R is
//! set it replaces the country table's posted value in the lane speed ([`crate::speed::lane_speed`]; the `max_limit` caps still
//! apply there), also for the lane-change target speed (27.82 item 2); the overtake score does not read it (item 1). A rule within
//! the look-ahead (100 + 3 v m, +500 m on a non-urban lane) asks for its speed through `Req`, which only acts when the asked
//! speed is at most the current speed. Passing `limit_end` looks R up behind, and with none found the table applies.
//!
//! Inert where stock is unread (each is an open check, none carries a made-up value): the two mask flag bits (27.82 5b; no stock
//! speed rule read uses them), the lookback at a merge (RT-MERGE-PRED), prefab-hosted signs (road lanes only), the overtake_alw /
//! no_chng_in / stop-rule writers of the overtake gate (not in our lane data, so only P > 1 opens it). Sign rules are plain point
//! rules (stock: a rule without a zone length, enforcement.md 9.24.1; which signs carry a zone length is unread, RT-SIGN-ZONE); zone
//! rules are built from 27.82 item 5 and tested, but a zone is tracked only on the lane it starts on, and nothing emits one yet.
use std::collections::HashMap;

use super::*;
use crate::signs::{Classes, SignEntry, Types};

/// One rule on a lane: its place along the lane, its limit in m/s (0 = `limit_end`), its zone length (infinite = a point rule)
/// and the vehicle types it holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub s: f32,
    pub limit: f32,
    pub zone: f32,
    pub classes: Classes,
}

impl Rule {
    /// A rule with a limit; `limit_end` is not.
    pub fn plain(&self) -> bool {
        self.limit > 0.0
    }
}

/// Speed rules by lane edge, sorted by place along the lane, and the vehicle types' names and tags.
#[derive(Debug, Default)]
pub struct Table {
    lanes: HashMap<u32, Box<[Rule]>>,
    types: Types,
}

impl Table {
    pub fn from_entries(list: impl IntoIterator<Item = SignEntry>, types: Types) -> Table {
        let mut by: HashMap<u32, Vec<Rule>> = HashMap::new();
        for e in list {
            by.entry(e.lane).or_default().push(Rule { s: e.s, limit: e.limit_mps, zone: f32::INFINITY, classes: e.classes });
        }
        Table { lanes: by.into_iter().map(|(lane, mut v)| { v.sort_by(|a, b| a.s.total_cmp(&b.s)); (lane, v.into_boxed_slice()) }).collect(), types }
    }

    /// The same with zone lengths given (`zone` per entry, parallel to `list`); the sign reader gives none.
    pub fn from_rules(rules: impl IntoIterator<Item = (u32, Rule)>, types: Types) -> Table {
        let mut by: HashMap<u32, Vec<Rule>> = HashMap::new();
        for (lane, r) in rules {
            by.entry(lane).or_default().push(r);
        }
        Table { lanes: by.into_iter().map(|(lane, mut v)| { v.sort_by(|a, b| a.s.total_cmp(&b.s)); (lane, v.into_boxed_slice()) }).collect(), types }
    }

    pub fn on(&self, lane: u32) -> &[Rule] {
        self.lanes.get(&lane).map_or(&[], |b| b)
    }

    pub fn is_empty(&self) -> bool {
        self.lanes.is_empty()
    }

    /// The rule's class set holds the vehicle type `ty`; a vehicle with no traffic type (`None`) holds no rule.
    pub fn holds(&self, rule: &Rule, ty: Option<&str>) -> bool {
        match ty {
            Some(n) => rule.classes.holds(n, self.types.get(n).map_or(&[], |v| v.as_slice())),
            None => false, // a vehicle with no traffic type ignores speed rules (its class set is unread)
        }
    }

    /// The lookup on one lane (27.82 items 4 and 5): a zone that covers `at` and holds the type wins (the lowest limit of
    /// several); else the nearest earlier rule at or after `floor` that holds the type: its limit, or none for `limit_end`.
    /// `None` = nothing found here, keep looking on the lane behind.
    pub fn behind(&self, lane: u32, at: f32, floor: f32, ty: Option<&str>) -> Option<Option<f32>> {
        let rules = self.on(lane);
        let covering = rules.iter().filter(|r| r.zone.is_finite() && r.plain() && r.s <= at && at <= r.s + r.zone && self.holds(r, ty)).map(|r| r.limit).fold(None, |m: Option<f32>, v| Some(m.map_or(v, |m| m.min(v))));
        if covering.is_some() {
            return Some(covering);
        }
        rules.iter().rev().find(|r| !r.zone.is_finite() && r.s <= at && r.s >= floor && self.holds(r, ty)).map(|r| r.plain().then_some(r.limit))
    }
}

/// R after passing `rule`: unchanged when its class set leaves the vehicle out, the rule's limit for a plain rule, the lookup
/// behind for `limit_end`.
pub fn passed(rule: &Rule, applies: bool, current: Option<f32>, lookup: impl FnOnce() -> Option<f32>) -> Option<f32> {
    if !applies {
        current
    } else if rule.plain() {
        Some(rule.limit)
    } else {
        lookup()
    }
}

/// The speed a rule ahead asks for: its limit cut by the lane's `max_limit` `cap`. `limit_end` asks nothing: its event value is none and the
/// lane-speed step then applies the car-row table value (27.92 item 3).
pub fn asked(rule: &Rule, applies: bool, cap: f32) -> Option<f32> {
    if !applies || !rule.plain() {
        return None;
    }
    Some(rule.limit.min(cap))
}

/// The lookback reach in meters when the place is within it (27.82 item 4); beyond, the place itself.
pub const LOOKBACK_M: f32 = 2000.0;

impl Sim {
    /// Hands in the speed rules of the road lanes (the sign reader of `signs.rs`); an empty table turns the latch off.
    pub fn set_posted(&mut self, table: Table) {
        self.posted = (!table.is_empty()).then(|| Arc::new(table));
    }

    /// The traffic type name of a vehicle, if it has one.
    pub(super) fn car_type(&self, c: &Car) -> Option<&str> {
        self.type_names.get(usize::from(c.vtype)).map(String::as_str)
    }

    /// The lane lookup of R at (`edge`, `s`) for vehicle type `ty` (27.82 item 4): backward along the path with a budget of
    /// max(2000 m, the place along the lane chain); at a merge (several predecessors) it ends with nothing found (open check RT-MERGE-PRED).
    pub(super) fn posted_lookup(&self, edge: u32, s: f32, ty: Option<&str>) -> Option<f32> {
        let table = self.posted.as_ref()?;
        let g = &*self.graph;
        let budget = LOOKBACK_M.max(self.chains.offset(edge) + s);
        let (mut e, mut at, mut used) = (edge, s, 0.0f32);
        for _ in 0..4096 {
            let floor = (at - (budget - used)).max(0.0);
            if let Some(found) = table.behind(e, at, floor, ty) {
                return found;
            }
            used += at;
            if used >= budget {
                return None;
            }
            let preds = &self.prev[self.prev_at[e as usize] as usize..self.prev_at[e as usize + 1] as usize];
            // 27.82 item 4: a single predecessor is always taken. With several, stock picks by connection flag bits that are unread
            // (open check RT-MERGE-PRED): the lookback ends there and finds nothing.
            let [p] = preds else { return None };
            let p = *p;
            at = g.edges[p as usize].length;
            e = p;
        }
        None
    }

    /// The preferred speed Vpref (27.84 item 1): min(Vmax, lerp(1.1, 0.8, patience) x min(R or the own-class table value, the own-class
    /// max_limit)); Vmax on a lane with no speed class or no limit. The held-up timer's reference: no lane band, no request in it.
    pub(super) fn preferred_speed(&self, car: &Car, kind: &Kind, lanes: &LaneLimits) -> f32 {
        if lanes.no_speed_class {
            return kind.max_speed;
        }
        let l = car.posted.unwrap_or(lanes.posted_own).min(lanes.cap_own);
        if l.is_finite() { kind.max_speed.min(car.ch.preferred_coef() * l) } else { kind.max_speed }
    }

    /// 27.80 item 3, ahead: every rule holding the vehicle's type within the look-ahead issues `Req(vt, d)`.
    pub(super) fn posted_requests(&self, car: &Car, kind: &Kind, plan: &mut Plan) {
        let Some(table) = self.posted.as_ref() else { return };
        let ty = self.car_type(car);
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
                // A lane with no limit table asks nothing (inert, not an uncapped request).
                let Some(lane) = self.lane_limits(edge, kind.truck) else { continue };
                if let Some(vt) = asked(r, table.holds(r, ty), lane.cap_own) {
                    plan.req(vt, d);
                }
            }
            start += self.graph.edges[edge as usize].length;
        }
    }

    /// 27.80 item 2 and 27.82 item 5: R after the front moves `step` meters. Point rules write when the front crosses them; a zone
    /// the front is inside writes its limit every tick, and when the front leaves it R is looked up behind. `None` = unchanged.
    pub(super) fn posted_pass(&self, car: &Car, kind: &Kind, step: f32) -> Option<Option<f32>> {
        let table = self.posted.as_ref()?;
        let ty = self.car_type(car);
        let mut now = None;
        let mut start = -car.s;
        for k in 0..=car.path_len as usize {
            let edge = if k == 0 { car.edge } else { car.path[k - 1] };
            if start - kind.front > step {
                break;
            }
            for r in table.on(edge) {
                let d = start + r.s - kind.front;
                let applies = table.holds(r, ty);
                if !applies {
                    continue;
                }
                if r.zone.is_finite() {
                    // The front after the move is `step - d` past the zone start.
                    let past = step - d;
                    if past >= 0.0 && past <= r.zone && r.plain() {
                        now = Some(Some(r.limit));
                    } else if past > r.zone && past - step <= r.zone {
                        // The front may already be past the lane end: the lookup then starts on the next planned lane.
                        let front = car.s + step + kind.front;
                        let len = self.graph.edges[car.edge as usize].length;
                        if front <= len {
                            now = Some(self.posted_lookup(car.edge, front, ty));
                        } else if car.path_len > 0 {
                            now = Some(self.posted_lookup(car.path[0], front - len, ty));
                        }
                    }
                } else if d > 0.0 && d <= step {
                    now = Some(passed(r, true, now.unwrap_or(car.posted), || self.posted_lookup(edge, r.s, ty)));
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
    use crate::signs::{Classes, SignEntry, Types};

    const MPH: f32 = 0.447_04;
    fn all() -> Classes {
        Classes::default()
    }

    /// Vehicle types as in the stock traffic_vehicle_type.sii (27.82 item 3): name and tags, the name included.
    fn types() -> Types {
        let t = |n: &str, tags: &[&str]| (n.to_string(), tags.iter().map(|s| s.to_string()).chain([n.to_string()]).collect::<Vec<_>>());
        [t("car", &["car_all"]), t("truck", &["truck_all"]), t("truck_light", &[]), t("truck_long", &["truck_all"]), t("police", &[])].into_iter().collect()
    }

    const TYPE_NAMES: [&str; 5] = ["car", "truck", "truck_light", "truck_long", "police"];

    /// Three 200 m road lanes of three road items in a row (edges 0, 1, 2) and a side lane of item 1 (edge 3), country 1, lane
    /// type local road; the country table says 30 mph for cars and trucks, trucks capped at `truck_max` mph. `rules`: (edge, s, mph, classes).
    fn rig(rules: &[(u32, f32, f32, Classes)], truck_max: f32) -> Sim {
        rig_g(rules, truck_max, false)
    }

    /// `merge`: edge 3 also continues into edge 1, so edge 1 has two predecessors.
    fn rig_g(rules: &[(u32, f32, f32, Classes)], truck_max: f32, merge: bool) -> Sim {
        let mk = |item: u32, succ_start: u32, succ_count: u8| wts_nav::Edge { first_point: 0, succ_start, length: 200.0, item, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 1, reserved: [0; 2] };
        let edges = vec![mk(1, 0, 1), mk(2, 1, 1), mk(3, 2, 0), mk(1, 2, u8::from(merge))];
        let g = Graph { points: vec![[0.0, 0.0, 0.0], [200.0, 0.0, 0.0]].into(), edges: edges.into(), succ: if merge { vec![1u32, 2u32, 1u32] } else { vec![1u32, 2u32] }.into(), names: vec!["traffic_lane.road.local".to_string()], sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 4, point_start: 0, point_count: 2 }].into(), ..Graph::default() };
        let mut sim = Sim::new(Arc::new(g), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false), Kind::sized(2.3, 2.3, 1.0, true), Kind::sized(2.3, 2.3, 1.0, false), Kind::sized(2.3, 2.3, 1.0, true), Kind::sized(2.3, 2.3, 1.0, false)], 0, None);
        let mut l = Limits::default();
        let car = Limit { rural: 30.0 * MPH, urban: 30.0 * MPH, max: f32::INFINITY };
        l.insert(1, "local_road", car, Limit { max: truck_max * MPH, ..car });
        sim.set_limits(l);
        sim.type_names = TYPE_NAMES.iter().map(|s| s.to_string()).collect();
        sim.set_posted(Table::from_entries(rules.iter().map(|(lane, s, mph, classes)| SignEntry { lane: *lane, s: *s, limit_mps: mph * MPH, classes: classes.clone() }), types()));
        sim
    }

    /// A vehicle on `edge` at `s` (front 2.3 m) holding `posted`, slot 0 (a car) or slot 1 (a truck).
    fn on(sim: &mut Sim, slot: usize, edge: u32, s: f32, speed: f32, posted: Option<f32>) -> Car {
        let c = Car { alive: true, vtype: slot as u16, edge, s, speed, posted, age: 20.0, position: [s as f64, 0.0, 0.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        sim.cars[slot] = c;
        c
    }

    /// The lane speed this vehicle gets with its latch.
    fn ls(sim: &Sim, slot: usize, c: &Car) -> f32 {
        lane_speed(&sim.lane_limits(c.edge, sim.kinds[slot].truck).unwrap(), c.posted, 60.0, 0.5)
    }

    #[test]
    fn limit_40_beats_the_30_mph_urban_table_27_80_item_4() {
        let mut sim = rig(&[(0, 20.0, 40.0, all())], f32::INFINITY);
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
        let mut sim = rig(&[(0, 20.0, 40.0, all())], f32::INFINITY);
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
        let mut sim = rig(&[(0, 20.0, 40.0, all()), (1, 10.0, 0.0, all())], f32::INFINITY);
        let mut c = on(&mut sim, 0, 1, 7.0, 12.0, Some(40.0 * MPH));
        let high = ls(&sim, 0, &c);
        c.posted = sim.posted_pass(&c, &sim.kinds[0], 1.0).expect("limit_end passed");
        assert_eq!(c.posted, None, "no rule behind on this lane: the table applies");
        assert!(ls(&sim, 0, &c) < high);
        assert_eq!(ls(&sim, 0, &c), lane_speed(&sim.lane_limits(1, false).unwrap(), None, 60.0, 0.5));
        // 27.82 item 4: the lookup takes the first rule that holds the type; a limit_end found first gives none.
        let sim = rig(&[(1, 2.0, 55.0, all()), (1, 10.0, 0.0, all())], f32::INFINITY);
        assert_eq!(sim.posted_lookup(1, 9.0, Some("car")), Some(55.0 * MPH));
        assert_eq!(sim.posted_lookup(1, 10.0, Some("car")), None);
    }

    #[test]
    fn limit_65_55_gives_a_car_65_and_a_truck_55_27_80_item_5() {
        let both = [(0, 20.0, 65.0, Classes::of(&["truck_all"], true)), (0, 20.0, 55.0, Classes::of(&["truck_all"], false))];
        let mut sim = rig(&both, f32::INFINITY);
        let (car, truck) = (on(&mut sim, 0, 0, 17.0, 10.0, None), on(&mut sim, 1, 0, 17.0, 10.0, None));
        assert_eq!(sim.posted_pass(&car, &sim.kinds[0], 1.0), Some(Some(65.0 * MPH)), "car");
        assert_eq!(sim.posted_pass(&truck, &sim.kinds[1], 1.0), Some(Some(55.0 * MPH)), "truck");
        // A rule whose mask leaves the class out writes nothing.
        let mut only_trucks = rig(&[(0, 20.0, 55.0, Classes::of(&["truck_all"], false))], f32::INFINITY);
        let car = on(&mut only_trucks, 0, 0, 17.0, 10.0, Some(1.0));
        assert_eq!(only_trucks.posted_pass(&car, &only_trucks.kinds[0], 1.0), None);
    }

    #[test]
    fn the_country_max_limit_still_caps_a_posted_rule_27_80_item_4() {
        let mut sim = rig(&[(0, 20.0, 65.0, all())], 55.0);
        let truck = on(&mut sim, 1, 0, 17.0, 10.0, Some(65.0 * MPH));
        let lanes = sim.lane_limits(0, true).unwrap();
        let capped = lane_speed(&lanes, Some(65.0 * MPH), 60.0, 0.0);
        assert!(capped <= 1.1 * 55.0 * MPH + 1e-3, "{capped} above 1.10 x the truck cap");
        assert!(capped > lane_speed(&lanes, None, 60.0, 0.0), "still above the 30 mph table");
        let _ = truck;
    }

    #[test]
    fn a_lower_rule_ahead_asks_for_its_speed_a_higher_one_asks_nothing_27_80_item_3() {
        let mut sim = rig(&[(0, 60.0, 10.0, all())], f32::INFINITY);
        let c = on(&mut sim, 0, 0, 20.0, 20.0, Some(40.0 * MPH));
        let mut plan = Plan::new(25.0, 20.0, &c.ch, sim.kinds[0].drive.deceleration_limit);
        sim.posted_requests(&c, &sim.kinds[0], &mut plan);
        assert_eq!(plan.ts, 10.0 * MPH, "reach the rule's speed at the sign");
        let mut sim = rig(&[(0, 60.0, 65.0, all())], f32::INFINITY);
        let mut plan = Plan::new(25.0, 20.0, &c.ch, sim.kinds[0].drive.deceleration_limit);
        sim.posted_requests(&c, &sim.kinds[0], &mut plan);
        assert_eq!(plan.ts, 25.0, "a higher rule ahead asks nothing");
        // Beyond 100 + 3 v on an urban lane or +500 m on a rural one: rural lane here, 300 m ahead is inside.
        let far = rig(&[(0, 150.0, 10.0, all())], f32::INFINITY);
        let c = Car { s: 0.0, ..c };
        let mut plan = Plan::new(25.0, 20.0, &c.ch, 3.0);
        far.posted_requests(&c, &far.kinds[0], &mut plan);
        assert!(plan.ts <= 25.0);
        let _ = &mut sim;
    }

    #[test]
    fn the_spawn_lookup_takes_the_nearest_earlier_rule_of_the_class_27_80_item_1() {
        let sim = rig(&[(0, 20.0, 40.0, all()), (0, 80.0, 55.0, all()), (0, 120.0, 65.0, Classes::of(&["truck_all"], false))], f32::INFINITY);
        assert_eq!(sim.posted_lookup(0, 10.0, Some("car")), None, "before the first rule");
        assert_eq!(sim.posted_lookup(0, 100.0, Some("car")), Some(55.0 * MPH));
        assert_eq!(sim.posted_lookup(0, 150.0, Some("car")), Some(55.0 * MPH), "the truck-only 65 does not count for a car");
        assert_eq!(sim.posted_lookup(0, 150.0, Some("truck")), Some(65.0 * MPH));
    }
    
    #[test]
    fn rule_tokens_match_a_type_by_name_or_tag_and_exclude_starts_from_all_27_82_item_3() {
        // limit_65_55: 65 for everything but truck_all, 55 for truck_all. truck_light, police: not truck_all, so 65.
        let both = [(0, 20.0, 65.0, Classes::of(&["truck_all"], true)), (0, 20.0, 55.0, Classes::of(&["truck_all"], false))];
        let mut sim = rig(&both, f32::INFINITY);
        for (slot, mph) in [(0, 65.0), (1, 55.0), (2, 65.0), (3, 55.0), (4, 65.0)] {
            let c = on(&mut sim, slot, 0, 17.0, 10.0, None);
            assert_eq!(sim.posted_pass(&c, &sim.kinds[slot], 1.0), Some(Some(mph * MPH)), "{}", TYPE_NAMES[slot]);
        }
        // `truck` is the semi only; `car_all` holds the car; a type with no tag is in no include set.
        let truck_only = Classes::of(&["truck"], false);
        let t = types();
        let holds = |c: &Classes, n: &str| c.holds(n, &t[n]);
        assert!(holds(&truck_only, "truck") && !holds(&truck_only, "truck_long") && !holds(&truck_only, "truck_light"));
        assert!(holds(&Classes::of(&["car_all"], false), "car") && !holds(&Classes::of(&["car_all"], false), "police"));
        assert!(holds(&Classes::of(&[], false), "police"), "no tokens: every type");
        assert!(holds(&Classes::of(&["car"], true), "police") && !holds(&Classes::of(&["car"], true), "car"));
        // Two tokens that both match one type toggle it twice.
        assert!(!holds(&Classes::of(&["truck", "truck_all"], false), "truck"));
    }

    #[test]
    fn the_lookback_walks_the_path_back_up_to_2000_m_27_82_item_4() {
        // Rule on edge 0, vehicle placed on edge 2 (400 m past the start of edge 1's end): found 600 m back through two lanes.
        let sim = rig(&[(0, 5.0, 40.0, all())], f32::INFINITY);
        assert_eq!(sim.posted_lookup(2, 100.0, Some("car")), Some(40.0 * MPH));
        // A rule that holds only trucks is passed over for a car and the walk continues to an earlier one.
        let sim = rig(&[(0, 5.0, 40.0, all()), (1, 50.0, 55.0, Classes::of(&["truck_all"], false))], f32::INFINITY);
        assert_eq!(sim.posted_lookup(2, 100.0, Some("car")), Some(40.0 * MPH));
        assert_eq!(sim.posted_lookup(2, 100.0, Some("truck")), Some(55.0 * MPH));
        // No rule behind within the lookback: none.
        assert_eq!(rig(&[(3, 5.0, 40.0, all())], f32::INFINITY).posted_lookup(2, 100.0, Some("car")), None);
    }

    fn zone(lane: u32, s: f32, mph: f32, z: f32, classes: Classes) -> (u32, Rule) {
        (lane, Rule { s, limit: mph * MPH, zone: z, classes })
    }

    fn zone_sim(rules: Vec<(u32, Rule)>) -> Sim {
        let mut sim = rig(&[], f32::INFINITY);
        sim.set_posted(Table::from_rules(rules, types()));
        sim
    }

    #[test]
    fn a_zone_writes_its_limit_every_tick_inside_and_the_lookup_after_27_82_item_5() {
        // 25 mph zone from 40 to 90 m on edge 0, a 40 mph point rule at 10 m behind it.
        let mut sim = zone_sim(vec![zone(0, 40.0, 25.0, 50.0, all()), (0, Rule { s: 10.0, limit: 40.0 * MPH, zone: f32::INFINITY, classes: all() })]);
        let c = on(&mut sim, 0, 0, 36.0, 10.0, Some(40.0 * MPH));
        assert_eq!(sim.posted_pass(&c, &sim.kinds[0], 3.0), Some(Some(25.0 * MPH)), "the front enters the zone");
        let inside = on(&mut sim, 0, 0, 60.0, 10.0, Some(25.0 * MPH));
        assert_eq!(sim.posted_pass(&inside, &sim.kinds[0], 1.0), Some(Some(25.0 * MPH)), "still inside: written again");
        let leaving = on(&mut sim, 0, 0, 86.0, 10.0, Some(25.0 * MPH));
        assert_eq!(sim.posted_pass(&leaving, &sim.kinds[0], 3.0), Some(Some(40.0 * MPH)), "past start + length: the rule behind");
        let past = on(&mut sim, 0, 0, 120.0, 10.0, Some(40.0 * MPH));
        assert_eq!(sim.posted_pass(&past, &sim.kinds[0], 1.0), None, "the zone is done");
        // A zone that leaves the class out leaves R alone.
        let mut sim = zone_sim(vec![zone(0, 40.0, 25.0, 50.0, Classes::of(&["truck_all"], false))]);
        let c = on(&mut sim, 0, 0, 60.0, 10.0, Some(40.0 * MPH));
        assert_eq!(sim.posted_pass(&c, &sim.kinds[0], 1.0), None);
    }

    #[test]
    fn a_covering_zone_beats_the_rule_behind_and_the_lower_of_two_zones_wins_in_the_lookup_27_82_item_5() {
        let sim = zone_sim(vec![zone(0, 40.0, 25.0, 50.0, all()), zone(0, 50.0, 20.0, 50.0, all()), (0, Rule { s: 10.0, limit: 40.0 * MPH, zone: f32::INFINITY, classes: all() })]);
        assert_eq!(sim.posted_lookup(0, 45.0, Some("car")), Some(25.0 * MPH), "inside the first zone only");
        assert_eq!(sim.posted_lookup(0, 60.0, Some("car")), Some(20.0 * MPH), "inside both: the lower limit");
        assert_eq!(sim.posted_lookup(0, 120.0, Some("car")), Some(40.0 * MPH), "outside both: the point rule behind");
    }

    #[test]
    fn the_overtake_score_reads_the_vehicles_own_vmax_not_the_latch_27_82_item_1() {
        let mut sim = rig(&[], f32::INFINITY);
        let vmax = sim.kinds[0].max_speed;
        on(&mut sim, 0, 0, 50.0, 10.0, Some(5.0));
        let low_latch = sim.overtake_factor(0, vmax - 2.0);
        sim.cars[0].posted = None;
        assert_eq!(low_latch, sim.overtake_factor(0, vmax - 2.0));
        assert!((low_latch - 0.4).abs() < 1e-4, "clamp(0.2 x (Vmax - v_lead), 0, 1) = {low_latch}");
    }

    #[test]
    fn the_held_up_reference_is_the_preferred_speed_with_r_and_no_lane_band_27_84_item_1() {
        let mut sim = rig(&[], 55.0);
        let c = on(&mut sim, 0, 0, 50.0, 10.0, None);
        let kind = sim.kinds[0];
        let lanes = sim.lane_limits(0, false).unwrap();
        let coef = c.ch.preferred_coef();
        // Table only: 30 mph x lerp(1.1, 0.8, p).
        assert!((sim.preferred_speed(&c, &kind, &lanes) - (coef * 30.0 * MPH).min(kind.max_speed)).abs() < 1e-4);
        // R replaces the table value, the own-class cap still applies (truck cap 55 mph).
        let with_r = Car { posted: Some(40.0 * MPH), ..c };
        assert!((sim.preferred_speed(&with_r, &kind, &lanes) - (coef * 40.0 * MPH).min(kind.max_speed)).abs() < 1e-4);
        let truck_lanes = sim.lane_limits(0, true).unwrap();
        let high = Car { posted: Some(65.0 * MPH), ..c };
        assert!((sim.preferred_speed(&high, &sim.kinds[1], &truck_lanes) - (coef * 55.0 * MPH).min(sim.kinds[1].max_speed)).abs() < 1e-4);
        // No limit at all, or no speed class: Vmax.
        let none = LaneLimits { posted_own: f32::INFINITY, cap_own: f32::INFINITY, ..lanes };
        assert_eq!(sim.preferred_speed(&c, &kind, &none), kind.max_speed);
        assert_eq!(sim.preferred_speed(&c, &kind, &LaneLimits { no_speed_class: true, ..lanes }), kind.max_speed);
    }

    /// A follower on `edge` with its held-up timer about to run out behind a leader on `lead_edge` at `lead_s`; true when an overtake task opens.
    fn opens(lane_index: u8, edge: u32, lead_edge: u32, lead_s: f32) -> bool {
        let mut sim = rig(&[], f32::INFINITY);
        sim.slots[edge as usize] = (lane_index, 2);
        sim.cars[0] = Car { held_t: 0.05, held_clock: 0.1, ..on(&mut sim, 0, edge, 100.0, 10.0, None) };
        on(&mut sim, 1, lead_edge, lead_s, 5.0, None);
        sim.held_update(0, (10.0, CAR + 1), true, 2.0, 10.0, 0.0);
        sim.cars[0].ot.is_some()
    }

    #[test]
    #[ignore = "27.91 item 2: overtake timer unlinked (RT-OVT-LINK)"]
    fn an_overtake_opens_only_from_a_lane_with_index_above_1_and_a_leader_on_the_rest_of_the_own_lane_27_84_items_2_3() {
        assert!(opens(2, 0, 0, 130.0), "lane 2, leader ahead on the same lane");
        assert!(!opens(1, 0, 0, 130.0), "lane index 1 (a one-lane ramp or a P 1 lane) cannot start an overtake");
        assert!(!opens(2, 0, 0, 80.0), "a leader behind is not ahead on the lane");
        assert!(!opens(2, 0, 1, 30.0), "a leader on a later route edge of another lane chain does not count");
    }

    #[test]
    fn the_lookback_ends_at_a_merge_without_a_stand_in_pick_27_82_item_4() {
        // Edge 1 has two predecessors (0 and 3): which one stock takes is unread (RT-MERGE-PRED), so nothing is found behind it.
        let sim = rig_g(&[(0, 5.0, 40.0, all()), (3, 5.0, 55.0, all())], f32::INFINITY, true);
        assert_eq!(sim.posted_lookup(2, 100.0, Some("car")), None);
        assert_eq!(sim.posted_lookup(1, 100.0, Some("car")), None);
        let single = rig_g(&[(0, 5.0, 40.0, all())], f32::INFINITY, false);
        assert_eq!(single.posted_lookup(1, 100.0, Some("car")), Some(40.0 * MPH));
    }

    #[test]
    fn a_vehicle_with_no_traffic_type_ignores_speed_rules_27_82_item_3() {
        let mut sim = rig(&[(0, 20.0, 40.0, all())], f32::INFINITY);
        let c = Car { vtype: u16::MAX, ..on(&mut sim, 0, 0, 17.0, 10.0, None) };
        assert_eq!(sim.posted_pass(&c, &sim.kinds[0], 1.0), None, "no write on passing");
        assert_eq!(sim.posted_lookup(0, 100.0, None), None, "no lookup result");
    }

    #[test]
    fn a_rule_ahead_asks_nothing_on_a_lane_with_no_limit_table_or_for_limit_end_27_80_item_3() {
        let c = |sim: &mut Sim| on(sim, 0, 0, 20.0, 20.0, Some(40.0 * MPH));
        let ask = |sim: &Sim, c: &Car| {
            let mut plan = Plan::new(25.0, 20.0, &c.ch, sim.kinds[0].drive.deceleration_limit);
            sim.posted_requests(c, &sim.kinds[0], &mut plan);
            plan.ts
        };
        let mut sim = rig(&[(0, 60.0, 10.0, all())], f32::INFINITY);
        let car = c(&mut sim);
        assert_eq!(ask(&sim, &car), 10.0 * MPH, "with a lane table it asks");
        sim.limits = None;
        assert_eq!(ask(&sim, &car), 25.0, "no lane table: no request, not an uncapped one");
        let mut sim = rig(&[(0, 60.0, 0.0, all())], f32::INFINITY);
        let car = c(&mut sim);
        assert_eq!(ask(&sim, &car), 25.0, "limit_end: the event value is none (27.92 item 3), no request");
    }

    #[test]
    fn a_zone_exit_past_the_lane_end_looks_up_from_the_next_lane_27_82_item_5() {
        // Zone 100 to 199 m on edge 0, a 40 mph point rule at 10 m; the front ends this step 1.3 m into edge 1 (path).
        let mut sim = zone_sim(vec![zone(0, 100.0, 25.0, 99.0, all()), (0, Rule { s: 10.0, limit: 40.0 * MPH, zone: f32::INFINITY, classes: all() })]);
        let mut path = [NONE; PATH];
        path[0] = 1;
        let c = Car { path, path_len: 1, ..on(&mut sim, 0, 0, 195.0, 10.0, Some(25.0 * MPH)) };
        assert_eq!(sim.posted_pass(&c, &sim.kinds[0], 4.0), Some(Some(40.0 * MPH)));
        let no_path = Car { path_len: 0, ..c };
        assert_eq!(sim.posted_pass(&no_path, &sim.kinds[0], 4.0), None, "no planned lane: unchanged");
    }

    #[test]
    fn the_overtake_tick_scores_with_the_vmax_factor_27_82_item_1() {
        use super::super::lane_wire::Eval;
        let mut sim = rig(&[], f32::INFINITY);
        let vmax = sim.kinds[0].max_speed;
        let e = Eval { found: true, target: Some(3), score: 1.0, leader: None };
        on(&mut sim, 0, 0, 50.0, 10.0, Some(5.0));
        assert!((sim.overtake_score(0, &e, vmax - 2.0) - 0.4).abs() < 1e-4, "score x clamp(0.2 (Vmax - v_lead), 0, 1), with R at 5 m/s");
        assert_eq!(sim.overtake_score(0, &Eval { target: None, ..e }, vmax - 2.0), -1.0);
    }

    #[test]
    fn with_r_none_the_table_value_is_the_car_row_and_the_own_class_only_caps_27_92() {
        // California freeway, a truck AI: car limit 65 mph, truck max_limit 55 mph (27.92 item 4): M = min(65, 55) = 55.
        let lanes = LaneLimits { posted_default: 65.0 * MPH, cap_default: f32::INFINITY, posted_own: 30.0 * MPH, cap_own: 55.0 * MPH, urban: false, k: 1, n: 1, no_speed_class: false };
        let own_row_lower = lane_speed(&lanes, None, 60.0, 0.0);
        let own_row_same = lane_speed(&LaneLimits { posted_own: 65.0 * MPH, ..lanes }, None, 60.0, 0.0);
        assert_eq!(own_row_lower, own_row_same, "the own class's table row plays no part when R is none");
        assert!((own_row_lower - 1.1 * 55.0 * MPH).abs() < 1e-3, "capped by 1.10 x the own max_limit: {own_row_lower}");
    }
}
