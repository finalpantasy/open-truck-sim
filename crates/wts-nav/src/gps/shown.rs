//! The route's entries and the numbers shown for them: the shown pair (distance, time), the checkpoint pair, the HUD
//! strip and map panel rounding, telemetry, and the per-frame match and drop rules.
//! Spec `gps-complete.md` sections 6, 7, 8 (section 12 items 14, 15, 19, 20).
//!
//! Pure functions over [`Entry`] lists; the search that makes the path is in [`super`].

/// Seconds per metre for the offset to a route entry and for edges without an item: 1 / 17.2 (8.1, 8.2).
pub const NO_PROVIDER_SPEED: f64 = 17.2;
/// One mile in kilometres for the strip and panel: 1 km = 0.621371 mi (8.3).
pub const MILES_PER_KM: f64 = 0.621_371;
/// Yards per metre on the map panel below one mile (8.3).
pub const YARDS_PER_M: f64 = 1.093_613_3;
/// The panel shows yards (miles) or metres (km) while the floored metres are at most these (8.3, oracle gps-paneldist).
pub const PANEL_MILE_M: f64 = 1609.0;
pub const PANEL_KM_M: f64 = 999.0;
/// Per-frame match window: entries looked at ahead of and behind the last match (7.3).
pub const MATCH_AHEAD: usize = 10;
pub const MATCH_BEHIND: usize = 5;
/// The route is dropped when no entry matches and the truck is more than this from the first entry (7.3).
pub const DROP_M: f64 = 50.0;
/// A checkpoint counts as reached within this distance on the same node state (7.4).
pub const CHECKPOINT_M: f64 = 50.0;
/// Truck speed (m/s) above which its state faces forward, below minus which it faces backward (7.6).
pub const DIRECTION_SPEED: f64 = 5.0;

/// One route entry (6): the state the path reaches, the item of the edge that reaches it, its entry distance and
/// time, and the suffix sums of the entries after it. Entry 0 is the start state with zero distance and time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entry {
    /// Search state (node, direction) of the entry.
    pub state: u32,
    /// Map item the entry's edge runs over (index into the graph's items), `u32::MAX` for none.
    pub item: u32,
    /// World position of the entry's node.
    pub pos: [f64; 3],
    /// Time compression of the entry's item (section 4); used for the offset to the entry.
    pub tc: f64,
    /// Entry distance (m, scaled) and entry time (s), 8.1.
    pub own: [f64; 2],
    /// The entry is a ferry crossing (out of the no-ferry pair).
    pub ferry: bool,
    /// Sum of `own` over the entries after this one: all of them, and without ferry entries.
    pub suffix: [f64; 2],
    pub suffix_no_ferry: [f64; 2],
}

/// The entries of a found path (gps-complete 6, route state): entry 0 the start state (own values 0, the first edge's item and tc), then one
/// entry per path edge at the state it reaches. Suffix sums filled.
pub fn entries(graph: &super::GpsGraph, path: &[super::GEdge]) -> Vec<Entry> {
    let Some(first) = path.first() else { return Vec::new() };
    let at = |state: u32| graph.node_pos(super::GpsGraph::node_of(state));
    let mut out = Vec::with_capacity(path.len() + 1);
    out.push(Entry { state: first.from, item: first.item, pos: at(first.from), tc: f64::from(first.tc), ..Entry::default() });
    out.extend(path.iter().map(|e| Entry { state: e.to, item: e.item, pos: at(e.to), tc: f64::from(e.tc), own: [e.dist, e.time], ferry: e.ferry, ..Entry::default() }));
    fill_suffix(&mut out);
    out
}

/// Fills the suffix sums of `entries` (6): each entry's sums are over the entries after it, in path order.
pub fn fill_suffix(entries: &mut [Entry]) {
    let (mut all, mut nf) = ([0.0f64; 2], [0.0f64; 2]);
    for e in entries.iter_mut().rev() {
        e.suffix = all;
        e.suffix_no_ferry = nf;
        for k in 0..2 {
            all[k] += e.own[k];
            if !e.ferry {
                nf[k] += e.own[k];
            }
        }
    }
}

/// Where the truck is against the entry list this frame (8.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arm {
    /// No previous entry (route just set, or the truck before the first entry): `d` is the straight 3D distance from
    /// the truck to entry `next`'s node.
    A { next: usize, d: f64 },
    /// Between entries `prev` and `prev + 1`: `f` is the fraction of the edge still ahead of the truck ([`fraction`]).
    B { prev: usize, f: f64 },
    /// Previous entry only (no next one): `d` from the truck to entry `prev`'s node.
    C { prev: usize, d: f64 },
    /// The route is invalid.
    Invalid,
    /// No current entry and no route.
    Empty,
}

/// The fraction of an edge still ahead of the truck on a non-road item: dNext / (dPrev + dNext), each distance
/// clamped to at least 1e-5 (8.2 arm B).
pub fn fraction(d_prev: f64, d_next: f64) -> f64 {
    let (p, n) = (d_prev.max(1e-5), d_next.max(1e-5));
    n / (p + n)
}

/// The fraction of a road edge still ahead: the curve parameter `t` of the truck's point on the road's curve, or
/// `1 - t` when the edge runs against the curve (8.2 arm B).
pub fn road_fraction(t: f64, along_curve: bool) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if along_curve { 1.0 - t } else { t }
}

/// The value of entry `i`: what is left from its node, the suffix pair (full or no-ferry).
fn value(entries: &[Entry], i: usize, no_ferry: bool) -> [f64; 2] {
    let e = &entries[i];
    if no_ferry { e.suffix_no_ferry } else { e.suffix }
}

/// Entry `i`'s value plus the offset of `d` metres to its node: tc x d for distance, tc x d / 17.2 for time.
fn with_offset(entries: &[Entry], i: usize, d: f64, no_ferry: bool) -> [f64; 2] {
    let v = value(entries, i, no_ferry);
    let off = entries[i].tc * d.max(0.0);
    [v[0] + off, v[1] + off / NO_PROVIDER_SPEED]
}

/// The shown pair (distance m, time s) for one frame (gps-complete 8.2; the arms and numbers of 8.4). `no_ferry` is the multiplayer session state 5 case.
///
/// Arm A and C: the entry's suffix pair plus the offset tc x d to its node; the entry's own values are not added (8.2).
pub fn shown(entries: &[Entry], arm: Arm, no_ferry: bool) -> [f64; 2] {
    match arm {
        Arm::Invalid => [-1.0, -1.0],
        Arm::Empty => [0.0, 0.0],
        _ if entries.is_empty() => [0.0, 0.0],
        Arm::A { next, d } => with_offset(entries, next.min(entries.len() - 1), d, no_ferry),
        Arm::C { prev, d } => with_offset(entries, prev.min(entries.len() - 1), d, no_ferry),
        Arm::B { prev, f } => {
            let prev = prev.min(entries.len() - 1);
            let next = (prev + 1).min(entries.len() - 1);
            let (p, n) = (value(entries, prev, no_ferry), value(entries, next, no_ferry));
            let f = f.clamp(0.0, 1.0);
            [n[0] + (p[0] - n[0]) * f, n[1] + (p[1] - n[1]) * f]
        }
    }
}

/// [`shown`] with the truck's own item tc (gps-complete 16.9 correction): in arms A and C the tc of the offset term is
/// section 4's tc of the item the truck is on (`truck_tc`), not the entry's; with no truck item (`None`) the entry's is used.
/// Arm B has no tc term.
pub fn shown_truck_tc(entries: &[Entry], arm: Arm, no_ferry: bool, truck_tc: Option<f64>) -> [f64; 2] {
    let Some(tc) = truck_tc else { return shown(entries, arm, no_ferry) };
    let i = match arm {
        Arm::A { next, .. } => next,
        Arm::C { prev, .. } => prev,
        _ => return shown(entries, arm, no_ferry),
    };
    let Some(last) = entries.len().checked_sub(1) else { return [0.0, 0.0] };
    let mut e = entries.to_vec();
    e[i.min(last)].tc = tc;
    shown(&e, arm, no_ferry)
}

/// The checkpoint pair: max(0, shown - the suffix pair at the checkpoint entry) (8.2).
pub fn checkpoint(entries: &[Entry], shown: [f64; 2], checkpoint: usize, no_ferry: bool) -> [f64; 2] {
    if shown[0] < 0.0 || entries.is_empty() {
        return shown;
    }
    let v = value(entries, checkpoint.min(entries.len() - 1), no_ferry);
    [(shown[0] - v[0]).max(0.0), (shown[1] - v[1]).max(0.0)]
}

/// Telemetry `truck.navigation.distance` and `.time`: the shown pair, each clamped at 0 (gps-complete 8.5).
pub fn telemetry(shown: [f64; 2]) -> [f32; 2] {
    [shown[0].max(0.0) as f32, shown[1].max(0.0) as f32]
}

/// Whole minutes, half up (8.3, both places).
pub fn minutes(seconds: f64) -> u64 {
    (seconds.max(0.0) / 60.0 + 0.5) as u64
}

/// The HUD strip's distance number: km half up first, then times the unit scale, then truncated (8.3).
pub fn strip_distance(metres: f64, miles: bool) -> u64 {
    let km = (metres.max(0.0) * 0.001 + 0.5).floor();
    if miles { (km * MILES_PER_KM) as u64 } else { km as u64 }
}

/// Unit of a map panel distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelUnit {
    Miles,
    Yards,
    Km,
    Metres,
}

/// The map panel's distance: metres floored, then truncated in the unit; up to 1,609 m yards (trunc(m x
/// 1.0936133)), up to 999 m metres in km units (8.3).
pub fn panel_distance(metres: f64, miles: bool) -> (u64, PanelUnit) {
    let m = metres.max(0.0).floor();
    match miles {
        true if m <= PANEL_MILE_M => ((m * YARDS_PER_M) as u64, PanelUnit::Yards),
        true => ((m * 0.001 * MILES_PER_KM) as u64, PanelUnit::Miles),
        false if m <= PANEL_KM_M => (m as u64, PanelUnit::Metres),
        false => ((m * 0.001) as u64, PanelUnit::Km),
    }
}

/// The per-frame match (gps-complete 7, re-plan trigger 3): the entry whose item is under the truck, looked for from `last - 5` to `last + 10`
/// (inclusive, clipped to the list) in list order. `None`: no match in the window.
pub fn rematch<T: PartialEq>(items: impl Fn(usize) -> T, len: usize, last: usize, truck_item: T) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let lo = last.saturating_sub(MATCH_BEHIND);
    let hi = (last + MATCH_AHEAD).min(len - 1);
    (lo..=hi).find(|&i| items(i) == truck_item)
}

/// With no match, the route is dropped when the truck is more than 50 m from the first entry (7.3).
pub fn drop_route(matched: bool, to_first_entry_m: f64) -> bool {
    !matched && to_first_entry_m > DROP_M
}

/// Route kinds (6): player GPS 0, job 1, offer path 6, special transport 7 (5 is the one-entry checkpoint kind).
pub mod route_kind {
    pub const PLAYER: u8 = 0;
    pub const JOB: u8 = 1;
    pub const FIVE: u8 = 5;
    pub const OFFER: u8 = 6;
    pub const SPECIAL: u8 = 7;
}

/// A checkpoint is reached within 50 m on the same node state with 2 or more entries ahead (1 for kind 5, never for
/// kind 7) (7.4).
pub fn checkpoint_reached(kind: u8, same_state: bool, distance_m: f64, ahead: usize) -> bool {
    let need = match kind {
        route_kind::SPECIAL => return false,
        route_kind::FIVE => 1,
        _ => 2,
    };
    same_state && distance_m <= CHECKPOINT_M && ahead >= need
}

/// The truck's direction for its start state (7.6): `Some(true)` forward above +5 m/s, `Some(false)` backward below
/// -5, `None` stopped (both directions used).
pub fn truck_direction(speed: f64) -> Option<bool> {
    if speed > DIRECTION_SPEED {
        Some(true)
    } else if speed < -DIRECTION_SPEED {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(own: [f64; 2], tc: f64) -> Entry {
        Entry { own, tc, ..Entry::default() }
    }

    /// Spec gps-complete 11.1 / 8.4 numbers: the first two entries of the Barstow route (entries.tsv) and the rest as one entry.
    fn barstow() -> Vec<Entry> {
        let mut v = vec![entry([0.0, 0.0], 20.0), entry([3383.436, 152.8996], 20.0), entry([330_243.875, 15_684.8389], 20.0)];
        fill_suffix(&mut v);
        v
    }

    // gps-complete 6.
    #[test]
    fn s6_suffix_is_the_sum_after_each_entry() {
        let v = barstow();
        assert!((v[0].suffix[0] - 333_627.311).abs() < 1e-3 && (v[0].suffix[1] - 15_837.7385).abs() < 1e-3);
        assert!((v[1].suffix[1] - 15_684.8389).abs() < 1e-6);
        assert_eq!(v[2].suffix, [0.0, 0.0]);
    }

    // gps-complete 6.
    #[test]
    fn s6_no_ferry_pair_skips_ferry_entries() {
        let mut v = vec![entry([0.0, 0.0], 20.0), Entry { ferry: true, ..entry([20_000.0, 2100.0], 20.0) }, entry([500.0, 30.0], 20.0)];
        fill_suffix(&mut v);
        assert_eq!(v[0].suffix, [20_500.0, 2130.0]);
        assert_eq!(v[0].suffix_no_ferry, [500.0, 30.0]);
        assert_eq!(shown(&v, Arm::A { next: 0, d: 0.0 }, true), [500.0, 30.0]);
    }

    // gps-complete 8.2.
    #[test]
    fn s8_2_arm_a_at_the_start_is_the_sum_of_entries() {
        // gps-complete 16.8 (arm A: suffix(current) + tc x d, no own entry values)
        // 8.4 row 1: truck on the start node, 333,627.0 m / 15,837.7 s.
        let p = shown(&barstow(), Arm::A { next: 0, d: 0.0 }, false);
        assert!((p[0] - 333_627.3).abs() < 0.5 && (p[1] - 15_837.7).abs() < 0.05, "{p:?}");
    }

    // gps-complete 6.
    #[test]
    fn s6_entry_0_is_the_start_state() {
        // 6 / 8.2: entry 0 has own values 0 and suffix 333,627.31 / 15,837.74; the start shows suffix(0).
        let v = barstow();
        assert_eq!(v[0].own, [0.0, 0.0]);
        assert!((v[0].suffix[0] - 333_627.31).abs() < 0.01 && (v[0].suffix[1] - 15_837.74).abs() < 0.01, "{:?}", v[0].suffix);
        assert_eq!(shown(&v, Arm::A { next: 0, d: 0.0 }, false), v[0].suffix);
    }

    // gps-complete 8.2.
    #[test]
    fn s8_2_arm_a_from_entry_1_after_a_teleport() {
        // 8.2 arm A = suffix(entry) + tc x d, own values not added; 8.4: 15,684.84 + 3,383.2 / 17.2 = 15,881.54 s.
        let p = shown(&barstow(), Arm::A { next: 1, d: 169.16 }, false);
        assert!((p[1] - 15_881.54).abs() < 0.01, "{p:?}");
    }

    #[test]
    fn s16_9_arms_a_and_c_take_tc_from_the_trucks_item() {
        // gps-complete 16.9: shown distance / d is 20 on a normal truck item and 3 on a slow one (entry items tc 20).
        let v = barstow();
        let base = shown(&v, Arm::A { next: 0, d: 0.0 }, false);
        for (tc, arm) in [(3.0, Arm::A { next: 0, d: 88.5 }), (20.0, Arm::A { next: 0, d: 88.5 }), (3.0, Arm::C { prev: 0, d: 88.5 })] {
            let s = shown_truck_tc(&v, arm, false, Some(tc));
            assert!((s[0] - base[0] - tc * 88.5).abs() < 1e-9 && (s[1] - base[1] - tc * 88.5 / 17.2).abs() < 1e-9, "tc {tc}");
        }
        // 16.8: no truck item keeps the entry's tc.
        assert_eq!(shown_truck_tc(&v, Arm::A { next: 0, d: 5.0 }, false, None), shown(&v, Arm::A { next: 0, d: 5.0 }, false));
        // 16.9: arm B has no tc term.
        assert_eq!(shown_truck_tc(&v, Arm::B { prev: 0, f: 0.5 }, false, Some(3.0)), shown(&v, Arm::B { prev: 0, f: 0.5 }, false));
    }

    // gps-complete 8.2.
    #[test]
    fn s8_2_arm_a_rises_by_tc_per_metre_driving_away() {
        // gps-complete 16.8, 13 (G1: arm A when driving away)
        // gps-complete 8.4: distance rises about 20 x the distance driven away from the first entry, time by that / 17.2.
        let v = barstow();
        let (a, b) = (shown(&v, Arm::A { next: 0, d: 0.0 }, false), shown(&v, Arm::A { next: 0, d: 10.0 }, false));
        assert!((b[0] - a[0] - 200.0).abs() < 1e-9 && (b[1] - a[1] - 200.0 / 17.2).abs() < 1e-9);
    }

    // gps-complete 8.2.
    #[test]
    fn s8_2_arm_b_interpolates_both_with_one_fraction() {
        // gps-complete 13 (G1: arm B along edge 1), 16.9
        // gps-complete 8.4: along edge 1 (D 3,383.44, time 152.90) distance fell 185.75 and time 8.40 at f = 0.0549 travelled.
        let v = barstow();
        let start = shown(&v, Arm::B { prev: 0, f: 1.0 }, false);
        let moved = shown(&v, Arm::B { prev: 0, f: 1.0 - 0.0549 }, false);
        assert!((start[0] - moved[0] - 185.75).abs() < 0.1 && (start[1] - moved[1] - 8.39).abs() < 0.02, "{start:?} {moved:?}");
        // No offset term: at f = 0 the pair is the next entry's value.
        assert_eq!(shown(&v, Arm::B { prev: 0, f: 0.0 }, false), v[1].suffix);
    }

    // gps-complete 8.2.
    #[test]
    fn s8_2_arm_c_previous_only() {
        let v = barstow();
        assert_eq!(shown(&v, Arm::C { prev: 2, d: 3.0 }, false), [60.0, 60.0 / 17.2]);
    }

    // gps-complete 8.2.
    #[test]
    fn s8_2_invalid_and_empty() {
        assert_eq!(shown(&barstow(), Arm::Invalid, false), [-1.0, -1.0]);
        assert_eq!(shown(&barstow(), Arm::Empty, false), [0.0, 0.0]);
        assert_eq!(shown(&[], Arm::A { next: 0, d: 5.0 }, false), [0.0, 0.0]);
    }

    // gps-complete 8.2.
    #[test]
    fn s8_2_fractions() {
        assert!((fraction(3.0, 1.0) - 0.25).abs() < 1e-12);
        assert!((fraction(0.0, 0.0) - 0.5).abs() < 1e-12); // both clamped to 1e-5
        assert!((road_fraction(0.25, true) - 0.75).abs() < 1e-12 && (road_fraction(0.25, false) - 0.25).abs() < 1e-12);
    }

    // gps-complete 8.2.
    #[test]
    fn s8_2_checkpoint_pair() {
        // 8.4: one waypoint; checkpoint 8,037.7 m = the shown trip 336,701.7 minus the suffix at the checkpoint.
        let mut v = vec![entry([0.0, 0.0], 20.0), entry([7251.5, 400.0], 20.0), entry([328_664.0, 15_585.1], 20.0)];
        fill_suffix(&mut v);
        let trip = shown(&v, Arm::A { next: 0, d: 786.2 / 20.0 }, false);
        let c = checkpoint(&v, trip, 1, false);
        assert!((c[0] - 8037.7).abs() < 0.01, "{c:?}");
        assert_eq!(checkpoint(&v, [5.0, 5.0], 1, false), [0.0, 0.0]);
        assert_eq!(checkpoint(&v, [-1.0, -1.0], 1, false), [-1.0, -1.0]);
    }

    // gps-complete 8.3.
    #[test]
    fn s8_3_strip_rounding() {
        // gps-complete 0, 8, 16.2, 16.6 (strip: km half-up then unit scale; corrections table row hud-driving 2.4)
        // gps-complete 8.4: 333,627 m -> 334 km -> 207.54 -> 207 mi; 15,837.7 s -> 264 min.
        assert_eq!(strip_distance(333_627.0, true), 207);
        assert_eq!(strip_distance(333_627.0, false), 334);
        assert_eq!(minutes(15_837.7), 264);
        // One waypoint: 336,701.7 -> 337 km -> 209.40 -> 209; 15,986.9 s -> 266.45 -> 266 min.
        assert_eq!((strip_distance(336_701.7, true), minutes(15_986.9)), (209, 266));
        // a_pickup: 256.21 m -> 0 km -> 0 mi; 14.9 s -> 0 min.
        assert_eq!((strip_distance(256.21, true), minutes(14.9)), (0, 0));
        assert_eq!(minutes(30.0), 1);
    }

    // gps-complete 8.3.
    #[test]
    fn s8_3_panel_rounding() {
        // gps-complete 8.4, 16.1: floor 333,627 -> 207.30 -> 207 mi; with a waypoint 335,702 -> 208.6 -> 208.
        assert_eq!(panel_distance(333_627.0, true), (207, PanelUnit::Miles));
        assert_eq!(panel_distance(335_702.4, true), (208, PanelUnit::Miles));
        // 11.3: 256.21 m -> floor 256 x 1.0936133 = 279.97 -> 279 yd.
        assert_eq!(panel_distance(256.21, true), (279, PanelUnit::Yards));
        assert_eq!(panel_distance(1609.9, true), (1759, PanelUnit::Yards), "cut-off on whole metres, oracle gps-paneldist");
        assert_eq!(panel_distance(1610.0, true), (1, PanelUnit::Miles));
        assert_eq!(panel_distance(999.9, false), (999, PanelUnit::Metres));
        assert_eq!(panel_distance(1000.0, false), (1, PanelUnit::Km));
        assert_eq!(panel_distance(998.9, false), (998, PanelUnit::Metres));
        assert_eq!(panel_distance(1500.0, false), (1, PanelUnit::Km));
    }

    // gps-complete 8.5.
    #[test]
    fn s8_5_telemetry_clamps_at_zero() {
        // gps-complete 13 (G2 telemetry), 16.2
        assert_eq!(telemetry([333_627.0, 15_837.7]), [333_627.0, 15_837.7]);
        assert_eq!(telemetry([-1.0, -1.0]), [0.0, 0.0]);
    }

    // gps-complete 7.
    #[test]
    fn s7_3_rematch_window_is_5_back_10_ahead() {
        let items = |i: usize| i as u32 * 10;
        assert_eq!(rematch(items, 40, 20, 300), Some(30)); // 10 ahead
        assert_eq!(rematch(items, 40, 20, 310), None); // 11 ahead
        assert_eq!(rematch(items, 40, 20, 150), Some(15)); // 5 back
        assert_eq!(rematch(items, 40, 20, 140), None); // 6 back
        assert_eq!(rematch(items, 0, 0, 0), None);
    }

    // gps-complete 7.
    #[test]
    fn s7_3_drop_beyond_50_m_without_a_match() {
        // 12 item 19: 60 m from the first entry with no match drops the route; at 40 m it stays.
        assert!(drop_route(false, 60.0));
        assert!(!drop_route(false, 40.0));
        assert!(!drop_route(true, 60.0));
    }

    #[test]
    fn s7_4_checkpoint_needs_50_m_same_state_and_entries_ahead() {
        assert!(checkpoint_reached(route_kind::PLAYER, true, 49.0, 2));
        assert!(!checkpoint_reached(route_kind::PLAYER, true, 49.0, 1));
        assert!(checkpoint_reached(route_kind::FIVE, true, 49.0, 1));
        assert!(!checkpoint_reached(route_kind::SPECIAL, true, 1.0, 9));
        assert!(!checkpoint_reached(route_kind::PLAYER, false, 1.0, 9));
        assert!(!checkpoint_reached(route_kind::PLAYER, true, 51.0, 9));
    }

    #[test]
    fn s7_6_direction_gate() {
        assert_eq!([truck_direction(6.0), truck_direction(-6.0), truck_direction(4.9)], [Some(true), Some(false), None]);
    }
}
