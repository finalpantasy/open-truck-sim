//! Edge cost (spec `gps-complete.md` 4, `route-advisor.md` 2.1-2.3 and 13.1) and entry time (8.1).
//!
//! Everything is `f32`, the precision of the stored edge values.

/// One set of the seven `map_data` speed and wait values (route-advisor 2.1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Set {
    pub narrow_usage: f32,
    pub road_usage: f32,
    /// `city_or_slowtime_speed_penalty`, a speed factor.
    pub city_or_slow: f32,
    pub semaphore: f32,
    pub stop: f32,
    pub own_turn: f32,
    pub opposite_turn: f32,
}

/// The routing set (`navigation_*`) defaults; stock does not override them.
pub const ROUTING: Set = Set { narrow_usage: 0.8, road_usage: 0.9, city_or_slow: 0.25, semaphore: 90.0, stop: 60.0, own_turn: 15.0, opposite_turn: 45.0 };
/// The time set (`navigation_time_*`) defaults.
pub const TIME: Set = Set { narrow_usage: 0.8, road_usage: 0.9, city_or_slow: 0.85, semaphore: 60.0, stop: 30.0, own_turn: 10.0, opposite_turn: 30.0 };

/// Speed floor 10 km/h and the no-limit speed 30 km/h (route-advisor 2.3, 13.1).
pub const V_MIN: f32 = 2.777_778;
pub const V_UNKNOWN: f32 = 8.333_334;
/// Time of an edge without item information: distance / 17.2 (2.3, 8.1).
pub const V_NO_ITEM: f32 = 17.2;
/// The cost divisor (the city time compression constant, 13.1 step 7).
pub const DIVISOR: f32 = 3.0;

/// Mode-0 parameters (truck), from `def/map_data.sii` and the map header.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    /// `time_compression_normal` from `<map>.mbd` (20 in ATS).
    pub tc_normal: f32,
    /// `time_compresion_city` from `<map>.mbd` (3 in ATS).
    pub tc_slow: f32,
    /// The Europe-only third branch (section 4): node type bits 0xa00 with the switch on.
    pub tc_corrections: Option<f32>,
    /// `navigation_maximum_speed` (truck): 30.6 in stock.
    pub v_fast: f32,
    pub routing: Set,
    pub time: Set,
    pub roundabout: f32,
    pub gps_avoid: f32,
    pub special: f32,
    pub special_city: f32,
    pub turn_back: f32,
    pub prohibited: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            tc_normal: 20.0,
            tc_slow: 3.0,
            tc_corrections: None,
            v_fast: 30.6,
            routing: ROUTING,
            time: TIME,
            roundabout: 2.0,
            gps_avoid: 20000.0,
            special: 0.0,
            special_city: 0.0,
            turn_back: 400_000.0,
            prohibited: 2.0,
        }
    }
}

/// Node flag bit 25: slow time (section 4, route-advisor 1.5).
pub const NODE_SLOW: u32 = 1 << 25;
/// Node flag bit 24: in city (route-advisor 1.5).
pub const NODE_CITY: u32 = 1 << 24;

impl Params {
    /// tc of an item from the flags of its first node (section 4): bit 25 → the slow value; else, with
    /// the corrections switch on and node type bits (mask 0xff00) equal 0xa00 → 15; else the normal value. Floored at 3.
    pub fn tc(&self, node0_flags: u32) -> f32 {
        let tc = if node0_flags & NODE_SLOW != 0 {
            self.tc_slow
        } else if let Some(v) = self.tc_corrections.filter(|_| node0_flags & 0xff00 == 0xa00) {
            v
        } else {
            self.tc_normal
        };
        tc.max(3.0)
    }
}

/// [`Edge`] flag bits (the flag words of section 2.4).
pub mod flag {
    pub const SLOW: u32 = 1;
    pub const CITY: u32 = 2;
    pub const NARROW: u32 = 4;
    pub const SEMAPHORE: u32 = 8;
    pub const STOP: u32 = 16;
    pub const OWN_TURN: u32 = 32;
    pub const OPP_TURN: u32 = 64;
    pub const ROUNDABOUT: u32 = 128;
    pub const GPS_AVOID: u32 = 256;
    pub const SPECIAL: u32 = 512;
    pub const UTURN: u32 = 1024;
    /// The edge's speed class is known (roads with a listed class).
    pub const KNOWN_CLASS: u32 = 2048;
}

/// Base speed v0 (route-advisor 2.3 step 2, 13.1 step 4).
/// `limit`: the country's limit for the road's class (column already chosen), `None` when not listed.
/// `lowest`: for a prefab (unknown class), the lowest limit of the column over the truck lane classes.
pub fn base_speed(known_class: bool, limit: Option<f32>, lowest: Option<f32>, v_max: f32) -> f32 {
    let vmax = v_max.max(V_MIN);
    if known_class {
        // Spec gps-complete 16.3, 16.5 (O4; oracle gps-time.tsv): a class the country lists with a limit <= 0.01 runs at vmax;
        // only a class absent from the country's list gets the 30 km/h no-limit speed.
        match limit {
            Some(v) if v > 0.01 => v.clamp(V_MIN, vmax),
            Some(_) => vmax,
            None => vmax.min(V_UNKNOWN),
        }
    } else {
        match lowest {
            Some(v) => vmax.min(v).max(V_MIN),
            None => vmax.min(V_UNKNOWN),
        }
    }
}

/// Speed after the usage and city/slow factors (2.3 steps 3-4; 13.1 step 5: x city factor once when
/// slow-time or in city).
pub fn speed(v0: f32, flags: u32, set: &Set) -> f32 {
    let mut v = v0 * if flags & flag::NARROW != 0 { set.narrow_usage } else { set.road_usage };
    if flags & (flag::SLOW | flag::CITY) != 0 {
        v *= set.city_or_slow;
    }
    v
}

/// Event waits W of a set (2.3 step 1).
pub fn waits(flags: u32, set: &Set) -> f32 {
    let mut w = 0.0f32;
    if flags & flag::SEMAPHORE != 0 {
        w += set.semaphore.max(0.0);
    }
    if flags & flag::STOP != 0 {
        w += set.stop.max(0.0);
    }
    if flags & flag::OWN_TURN != 0 {
        w += set.own_turn.max(0.0);
    }
    if flags & flag::OPP_TURN != 0 {
        w += set.opposite_turn.max(0.0);
    }
    w
}

/// Driving time t = D / v + W (2.3 step 5).
pub fn drive_time(d: f32, v0: f32, flags: u32, set: &Set) -> f32 {
    d / speed(v0, flags, set) + waits(flags, set)
}

/// The parts of one ground-edge cost, as stock logs them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ground {
    /// Driving time with the routing set ("heuristic driving time").
    pub t: f32,
    /// D / v_fast ("heuristic fastest time").
    pub t_fast: f32,
    pub cost: f32,
}

/// Ground-edge cost (13.1): D = tc x L; r = max(1, t / t_fast); m = r x (roundabout factor);
/// A = GPS-avoid or special additive; cost = max(L, (D x m + A) / 3).
pub fn ground(p: &Params, l: f32, tc: f32, v0: f32, flags: u32) -> Ground {
    let d = tc * l;
    let t = drive_time(d, v0, flags, &p.routing);
    let t_fast = d / p.v_fast;
    let r = if t_fast > 0.0 { (t / t_fast).max(1.0) } else { 1.0 };
    let mut m = r;
    // Spec 16.3 O5: a GPS-avoid item (prefab with nav mode avoid) skips the roundabout multiplier.
    if flags & flag::ROUNDABOUT != 0 && flags & flag::GPS_AVOID == 0 {
        m *= p.roundabout.max(1.0);
    }
    let a = if flags & flag::GPS_AVOID != 0 {
        p.gps_avoid.max(0.0)
    } else if flags & flag::SPECIAL != 0 {
        if flags & flag::CITY != 0 { p.special_city } else { p.special }
    } else {
        0.0
    };
    let cost = l.max((d * m + a) / DIVISOR);
    Ground { t, t_fast, cost }
}

/// Mode-3 multiplier on slow-time items and the city multiplier (stock `map_data`: 5 and 1; route-advisor 2.1).
pub const MODE3_SLOW: f32 = 5.0;
pub const MODE3_CITY: f32 = 1.0;

impl Params {
    /// The special profile of mode 5 (route-advisor 2.1, 2.4): the defaults with maximum speed 25 and the
    /// city/slow-time speed factor 3.0 in both sets.
    pub fn special_profile(&self) -> Params {
        Params {
            v_fast: 25.0,
            routing: Set { city_or_slow: 3.0, ..ROUTING },
            time: Set { city_or_slow: 3.0, ..TIME },
            ..*self
        }
    }
}

/// Ground-edge cost in any routing mode (route-advisor 2.2 step 7, oracle gps-edgecost.tsv): modes 0-2 are
/// the time model of [`ground`] (bus and car: pass their `v_fast` in `p`), mode 5 the same with
/// [`Params::special_profile`], mode 3 distance with slow x5 (city x1), mode 4 plain distance.
pub fn ground_mode(p: &Params, mode: u8, l: f32, tc: f32, v0: f32, flags: u32) -> f32 {
    match mode {
        3 | 4 => {
            let d = tc * l;
            let mut m = 1.0f32;
            if mode == 3 {
                if flags & flag::CITY != 0 {
                    m *= MODE3_CITY.max(1.0);
                }
                if flags & flag::SLOW != 0 {
                    m *= MODE3_SLOW.max(1.0);
                }
            }
            if flags & flag::ROUNDABOUT != 0 && flags & flag::GPS_AVOID == 0 {
                m *= p.roundabout.max(1.0);
            }
            let a = if flags & flag::GPS_AVOID != 0 {
                p.gps_avoid.max(0.0)
            } else if flags & flag::SPECIAL != 0 {
                if flags & flag::CITY != 0 { p.special_city } else { p.special }
            } else {
                0.0
            };
            l.max((d * m + a) / DIVISOR)
        }
        5 => ground(&p.special_profile(), l, tc, v0, flags).cost,
        _ => ground(p, l, tc, v0, flags).cost,
    }
}

/// Land ↔ ferry cost (gps-complete 4, 16.3, 16.5; O3): tc' = max(tc of the ferry item, tc of the land item, 3); modes 0-2
/// and 5: max(L, 0.36 x v_fast x tc' x L / 3); modes 3 and 4: max(L, tc' x L / 3).
pub fn land_ferry(p: &Params, mode: u8, l: f32, tc_ferry: f32, tc_land: f32) -> f32 {
    let tc = tc_ferry.max(tc_land).max(3.0);
    if matches!(mode, 3 | 4) { l.max(tc * l / DIVISOR) } else { l.max(0.36 * p.v_fast * tc * l / DIVISOR) }
}

/// Ferry ↔ ferry cost (gps-complete 4, 16.3, 16.5; O2): modes 0-2 and 5 max(612 T, tc_normal x L / 3, L) where
/// 612 = 60 x v_fast / 3; modes 3 and 4 max(L, tc_normal x L / 3) (T unused).
pub fn ferry(p: &Params, mode: u8, l: f32, minutes: f32) -> f32 {
    let far = p.tc_normal * l / DIVISOR;
    if matches!(mode, 3 | 4) { l.max(far) } else { (60.0 * minutes * p.v_fast / DIVISOR).max(far).max(l) }
}

/// Entry time (gps-complete 8.1; 16.3 O1: one 0.85 factor on a slow-time edge): the time set on the entry distance.
pub fn entry_time(p: &Params, entry_distance: f32, v0: f32, flags: u32) -> f32 {
    drive_time(entry_distance, v0, flags, &p.time)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MPH: f32 = 0.447_04;

    #[test]
    fn s4_tc_from_first_node() {
        let p = Params::default();
        assert_eq!(p.tc(0), 20.0);
        assert_eq!(p.tc(NODE_SLOW), 3.0);
        assert_eq!(p.tc(NODE_SLOW | NODE_CITY | 0xa00), 3.0);
        assert_eq!(p.tc(0xa00), 20.0, "the 15 branch is off in ATS");
    }

    #[test]
    fn s4_tc_fifteen_branch_behind_its_switch() {
        let p = Params { tc_corrections: Some(15.0), ..Params::default() };
        assert_eq!(p.tc(0xa00), 15.0);
        assert_eq!(p.tc(0x800), 20.0);
        assert_eq!(p.tc(0xa00 | NODE_SLOW), 3.0, "slow wins");
    }

    #[test]
    fn s4_tc_floored_at_three() {
        // gps-complete 13 (G6 tc values)
        let p = Params { tc_slow: 1.0, ..Params::default() };
        assert_eq!(p.tc(NODE_SLOW), 3.0);
    }

    #[test]
    fn s4_base_speed_known_class_clamped() {
        assert_eq!(base_speed(true, Some(55.0 * MPH), None, 30.6), 55.0 * MPH);
        assert_eq!(base_speed(true, Some(75.0 * MPH), None, 30.6), 30.6, "clamped to v_max");
        assert_eq!(base_speed(true, Some(1.0), None, 30.6), V_MIN, "floored");
    }

    #[test]
    fn s4_base_speed_class_without_limit_is_30_kmh() {
        // gps-complete 16.3, 16.5 (O4: class limits)
        assert_eq!(base_speed(true, None, None, 30.6), V_UNKNOWN);
        assert_eq!(base_speed(true, Some(0.0), None, 30.6), 30.6, "listed with limit 0: vmax (16.3 O4)");
    }

    #[test]
    fn s4_base_speed_prefab_lowest_limit() {
        assert_eq!(base_speed(false, None, Some(30.0 * MPH), 30.6), 30.0 * MPH);
        assert_eq!(base_speed(false, None, Some(1.0), 30.6), V_MIN);
        assert_eq!(base_speed(false, None, None, 30.6), V_UNKNOWN, "no country");
    }

    #[test]
    fn s4_speed_usage_and_city_factor_once() {
        let v = speed(20.0, 0, &ROUTING);
        assert!((v - 18.0).abs() < 1e-5);
        let v = speed(20.0, flag::NARROW, &ROUTING);
        assert!((v - 16.0).abs() < 1e-5);
        let one = speed(20.0, flag::SLOW, &ROUTING);
        let both = speed(20.0, flag::SLOW | flag::CITY, &ROUTING);
        assert_eq!(one, both, "x 0.25 once for slow or city");
        assert!((one - 4.5).abs() < 1e-5);
    }

    #[test]
    fn s4_waits_routing_and_time_sets() {
        let all = flag::SEMAPHORE | flag::STOP | flag::OWN_TURN | flag::OPP_TURN;
        assert_eq!(waits(all, &ROUTING), 90.0 + 60.0 + 15.0 + 45.0);
        assert_eq!(waits(all, &TIME), 60.0 + 30.0 + 10.0 + 30.0);
        assert_eq!(waits(0, &ROUTING), 0.0);
    }

    /// The first edge of the stock navgen log: L 39.730469, slow + city + narrow, local road, 30 mph
    /// urban: driving time 44.437263, fastest 3.895144, result 453.260101.
    #[test]
    fn s4_ground_cost_slow_city_narrow_road() {
        let p = Params::default();
        let g = ground(&p, 39.730_47, 3.0, 30.0 * MPH, flag::SLOW | flag::CITY | flag::NARROW);
        assert!((g.t - 44.437_263).abs() < 2e-4, "{g:?}");
        assert!((g.t_fast - 3.895_144).abs() < 1e-5, "{g:?}");
        assert!((g.cost - 453.260_1).abs() < 0.008, "{g:?}");
    }

    /// Rural CA freeway (55 mph), tc 20: cost per metre 20 x 30.6 / (24.587 x 0.9) / 3 = 9.22.
    #[test]
    fn s4_ground_cost_rural_freeway() {
        let p = Params::default();
        let g = ground(&p, 100.0, 20.0, 55.0 * MPH, 0);
        assert!((g.cost / 100.0 - 20.0 * 30.6 / (55.0 * MPH * 0.9) / 3.0).abs() < 1e-3);
    }

    #[test]
    fn s4_ground_cost_floored_at_l() {
        let p = Params { v_fast: 1.0, ..Params::default() };
        // D = 3 L, v huge → r = 1 → (3 L) / 3 = L; never below L.
        let g = ground(&p, 10.0, 3.0, 1.0, 0);
        assert!(g.cost >= 10.0);
    }

    #[test]
    fn s4_roundabout_doubles() {
        let p = Params::default();
        let a = ground(&p, 50.0, 20.0, 13.0, 0).cost;
        let b = ground(&p, 50.0, 20.0, 13.0, flag::ROUNDABOUT).cost;
        assert!((b / a - 2.0).abs() < 1e-5);
    }

    #[test]
    fn s4_gps_avoid_adds_20000_over_3() {
        // gps-complete 16.3, 16.5 (O5), 0 (avoid +20000/3 is about 20 km of rural road)
        let p = Params::default();
        let a = ground(&p, 50.0, 20.0, 13.0, 0).cost;
        let b = ground(&p, 50.0, 20.0, 13.0, flag::GPS_AVOID).cost;
        assert!((b - a - 20000.0 / 3.0).abs() < 0.01);
    }

    #[test]
    fn s4_special_prefab_adds_zero_in_stock() {
        let p = Params::default();
        let a = ground(&p, 50.0, 20.0, 13.0, 0).cost;
        let b = ground(&p, 50.0, 20.0, 13.0, flag::SPECIAL).cost;
        assert_eq!(a, b);
    }

    #[test]
    fn s4_events_add_waits_times_v_fast_over_3() {
        // route-advisor 13.2: semaphore +918, stop +612, left +459, right +153 (when r > 1 both ways).
        let p = Params::default();
        let base = ground(&p, 50.0, 3.0, 13.0, flag::SLOW).cost;
        for (f, add) in [(flag::SEMAPHORE, 918.0), (flag::STOP, 612.0), (flag::OPP_TURN, 459.0), (flag::OWN_TURN, 153.0)] {
            let c = ground(&p, 50.0, 3.0, 13.0, flag::SLOW | f).cost;
            assert!((c - base - add).abs() < 0.01, "{f}: {}", c - base);
        }
    }

    #[test]
    fn s4_land_ferry_cost() {
        // gps-complete 16.3, 16.5 (O3: land to ferry tc)
        // stock log: L 38.313316 → 2813.729980.
        let p = Params::default();
        assert!((land_ferry(&p, 0, 38.313_316, 20.0, 20.0) - 2_813.73).abs() < 0.008);
    }

    #[test]
    fn s12_11_ferry_cost_612_t() {
        // gps-complete 16.3, 16.5 (O2: ferry to ferry 612 T)
        let p = Params::default();
        assert!((ferry(&p, 0, 157.75, 35.0) - 21_420.0).abs() < 0.01);
        assert!((ferry(&p, 0, 157.75, 15.0) - 9_180.0).abs() < 0.01);
        assert_eq!(ferry(&p, 0, 0.0, 0.0), 0.0, "self edge");
    }

    /// Barstow edge 1 (e232.tsv): 3,383.436 m at 55 mph rural freeway → 152.8996 s.
    #[test]
    fn s8_1_entry_time_rural_freeway() {
        let p = Params::default();
        let t = entry_time(&p, 3_383.436, 55.0 * MPH, 0);
        assert!((t - 152.8996).abs() < 0.002, "{t}");
    }

    /// Barstow entry 3: slow + city, freeway class 55 mph urban: 242.5845 m → 12.8971 s (x 0.85, not 0.25).
    #[test]
    fn s8_1_entry_time_slow_time_uses_085() {
        // gps-complete 16.3, 16.5 (O1: one 0.85 factor on a slow-time edge)
        let p = Params::default();
        let t = entry_time(&p, 242.5845, 55.0 * MPH, flag::SLOW | flag::CITY);
        assert!((t - 12.8971).abs() < 0.002, "{t}");
    }

    #[test]
    fn s8_1_entry_time_waits_60_30_10_30() {
        let p = Params::default();
        let base = entry_time(&p, 100.0, 10.0, 0);
        let all = entry_time(&p, 100.0, 10.0, flag::SEMAPHORE | flag::STOP | flag::OWN_TURN | flag::OPP_TURN);
        assert!((all - base - 130.0).abs() < 1e-3);
    }
}
