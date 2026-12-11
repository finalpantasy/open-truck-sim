//! Oracle tables of `gps-complete.md` 16 as tests. Each table in `tests/oracle/` is the stock function run in the
//! CPU oracle over a grid (numbers only); every row must match. No game install needed.
//! Rules covered: 4 (tc per item, ground edge cost, ferry costs), 8.1 (driving time), 8.3 (map panel time and
//! distance), and the corrections O1-O5 of 16.3.

use wts_nav::gps::cost::{self, Params, Set, flag};
use wts_nav::gps::shown::{PanelUnit, minutes, panel_distance};

const TC: &str = include_str!("oracle/gps-tc.tsv");
const TIME: &str = include_str!("oracle/gps-time.tsv");
const TIME_NOCOUNTRY: &str = include_str!("oracle/gps-time-nocountry.tsv");
const EDGE: &str = include_str!("oracle/gps-edgecost.tsv");
const FERRY: &str = include_str!("oracle/gps-ferrycost.tsv");
const PANEL_TIME: &str = include_str!("oracle/gps-paneltime.tsv");
const PANEL_DIST: &str = include_str!("oracle/gps-paneldist.tsv");

/// Data rows of a table, split on tabs (the header line is dropped).
fn rows(t: &str) -> Vec<Vec<&str>> {
    t.lines().skip(1).filter(|l| !l.trim().is_empty()).map(|l| l.split('\t').collect()).collect()
}

fn num(s: &str) -> f64 {
    s.trim().parse::<f64>().unwrap_or_else(|_| panic!("number {s:?}"))
}

fn int(s: &str) -> u64 {
    let s = s.trim();
    match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).unwrap(),
        None => s.parse().unwrap_or_else(|_| panic!("integer {s:?}")),
    }
}

/// f32 results agree to a few ulps (the stock code and ours may order the same f32 operations differently).
fn same(got: f32, want: f32) -> bool {
    (got - want).abs() <= want.abs() * 4e-7 + 1e-6
}

// ---- 4 tc per item -------------------------------------------------------------------------------------------

#[test]
fn s4_tc_oracle() {
    // gps-complete 16.7 (the oracle tables rerun byte for byte under the fixed oracle; this reads them)
    let r = rows(TC);
    assert_eq!(r.len(), 24);
    for c in &r {
        let (f, g, want) = (int(c[0]) as u32, int(c[1]), num(c[2]) as f32);
        // The global byte switches the Europe-only 15 branch on; ATS map values are 20 and 3.
        let p = Params { tc_corrections: (g != 0).then_some(15.0), ..Params::default() };
        assert_eq!(p.tc(f), want, "flags {f:#x} global {g}");
    }
}

// ---- 8.1 driving time ----------------------------------------------------------------------------------------

/// Country limits of the case file (m/s) per lane speed class index: rural, urban. Index 4 is not in the list.
const TRUCK_RURAL: [f32; 4] = [24.5872, 1.0, 40.0, 0.0];
const BUS_RURAL: [f32; 4] = [26.8224, 1.0, 40.0, 0.0];
const CAR_RURAL: [f32; 4] = [29.0576, 1.0, 40.0, 0.0];
const URBAN: [f32; 4] = [15.6464, 11.176, 40.0, 0.0];

/// Lowest listed limit above 0.01 of a column (the prefab speed, spec 8.1 / route-advisor 2.3).
fn lowest(col: [f32; 4]) -> f32 {
    col.into_iter().filter(|&v| v > 0.01).fold(f32::INFINITY, f32::min)
}

/// The stock driving-time function over the word `w` (bits 0-11 country, 12-19 class index, 20-23 events,
/// 24 city, 25 slow, 26 narrow, 27 special set) and the set index `cls` (1-3 time truck/bus/car, 4-6 routing).
fn time_of(d: f32, w: u64, cls: u64, country: bool) -> f32 {
    if w == 0xffff_ffff {
        return d / cost::V_NO_ITEM;
    }
    let (rural, mut vmax) = match (cls - 1) % 3 {
        0 => (TRUCK_RURAL, 30.6f32),
        1 => (BUS_RURAL, 27.7),
        _ => (CAR_RURAL, 36.1),
    };
    let mut set: Set = if cls <= 3 { cost::TIME } else { cost::ROUTING };
    if w & (1 << 27) != 0 {
        vmax = 25.0;
        set.city_or_slow = 3.0;
    }
    let mut flags = 0;
    for (bit, f) in [(20, flag::SEMAPHORE), (21, flag::STOP), (22, flag::OWN_TURN), (23, flag::OPP_TURN), (24, flag::CITY), (25, flag::SLOW), (26, flag::NARROW)] {
        if w & (1 << bit) != 0 {
            flags |= f;
        }
    }
    let city = flags & flag::CITY != 0;
    let col = if city { URBAN } else { rural };
    let idx = ((w >> 12) & 0xff) as usize;
    let v0 = if idx == 0xff {
        cost::base_speed(false, None, country.then(|| lowest(col)), vmax)
    } else {
        cost::base_speed(true, country.then(|| col.get(idx).copied()).flatten(), None, vmax)
    };
    cost::drive_time(d, v0, flags, &set)
}

fn check_time(table: &str, country: bool, count: usize) {
    let r = rows(table);
    assert_eq!(r.len(), count);
    let mut bad = Vec::new();
    for c in &r {
        let (d, w, cls, want) = (num(c[0]) as f32, int(c[1]), int(c[2]), num(c[3]) as f32);
        let got = time_of(d, w, cls, country);
        if !same(got, want) {
            bad.push(format!("D {d} w {w:#x} cls {cls}: got {got} want {want}"));
        }
    }
    assert!(bad.is_empty(), "{} of {} rows differ, first: {:#?}", bad.len(), r.len(), &bad[..bad.len().min(8)]);
}

#[test]
fn s8_1_time_oracle_country_with_table() {
    check_time(TIME, true, 948);
}

#[test]
fn s8_1_time_oracle_country_without_table() {
    check_time(TIME_NOCOUNTRY, false, 948);
}

// ---- 4 ground edge cost --------------------------------------------------------------------------------------

/// Cost of one prefab ground edge for the oracle's inputs (truck, tc normal 20 and slow 3, the prefab's class
/// unknown so the speed is the lowest listed limit of the column).
fn prefab_cost(mode: u64, l: f32, ev: u64, pf: u64, dm: u64, st: u64, nf: u64) -> f32 {
    let p = Params::default();
    let slow = nf & 0x200_0000 != 0;
    let tc = p.tc(nf as u32);
    // Spec 4 / route-advisor 1.5: the in-city flag only exists on a slow-time item.
    let mut flags = 0;
    if slow {
        flags |= flag::SLOW;
        if pf & 0x10_0000 != 0 {
            flags |= flag::CITY;
        }
    }
    for (bit, f) in [(1, flag::SEMAPHORE), (2, flag::STOP), (4, flag::OWN_TURN), (8, flag::OPP_TURN)] {
        if ev & bit != 0 {
            flags |= f;
        }
    }
    if pf & 8 != 0 {
        flags |= flag::ROUNDABOUT;
    }
    // Route-advisor 2.2 step 5: avoid beats the special spawn point (gas 3, weigh 6).
    if dm == 1 {
        flags |= flag::GPS_AVOID;
    } else if st == 3 || st == 6 {
        flags |= flag::SPECIAL;
    }
    let prof = if mode == 5 { p.special_profile() } else { p };
    let col = if flags & flag::CITY != 0 { URBAN } else { TRUCK_RURAL };
    let v0 = cost::base_speed(false, None, Some(lowest(if col == URBAN { URBAN } else { [1.0, 1.0, 40.0, 0.0] })), prof.v_fast);
    cost::ground_mode(&p, mode as u8, l, tc, v0, flags)
}

#[test]
fn s4_edge_cost_oracle() {
    // gps-complete 16.7
    let r = rows(EDGE);
    assert_eq!(r.len(), 576);
    let mut bad = Vec::new();
    for c in &r {
        let v: Vec<u64> = [0, 2, 3, 4, 5, 6].iter().map(|&i| int(c[i])).collect();
        let (l, want) = (num(c[1]) as f32, num(c[7]) as f32);
        let got = prefab_cost(v[0], l, v[1], v[2], v[3], v[4], v[5]);
        if !same(got, want) {
            bad.push(format!("mode {} ev {} pf {:#x} dm {} st {} nf {:#x}: got {got} want {want}", v[0], v[1], v[2], v[3], v[4], v[5]));
        }
    }
    assert!(bad.is_empty(), "{} of {} rows differ, first: {:#?}", bad.len(), r.len(), &bad[..bad.len().min(8)]);
}

#[test]
fn o5_avoid_prefab_skips_roundabout_and_special() {
    // 16.1: roundabout alone x2; with nav mode avoid the same cost as avoid alone.
    assert!(same(prefab_cost(0, 100.0, 0, 8, 0, 0, 0), 16_320.001));
    assert!(same(prefab_cost(0, 100.0, 0, 0, 1, 0, 0), 14_826.667));
    assert!(same(prefab_cost(0, 100.0, 0, 8, 1, 0, 0), 14_826.667));
    assert!(same(prefab_cost(0, 100.0, 0, 0, 1, 3, 0), 14_826.667));
}

// ---- 4 ferry costs -------------------------------------------------------------------------------------------

#[test]
fn s4_ferry_cost_oracle() {
    let r = rows(FERRY);
    assert_eq!(r.len(), 192);
    let p = Params::default();
    let mut bad = Vec::new();
    for c in &r {
        let (mode, l, t, nbt, nf, ff) = (int(c[0]) as u8, num(c[1]) as f32, num(c[2]) as f32, int(c[3]), int(c[4]) as u32, int(c[5]) as u32);
        let want = num(c[6]) as f32;
        let got = if nbt == 0x130_0000 { cost::ferry(&p, mode, l, t) } else { cost::land_ferry(&p, mode, l, p.tc(ff), p.tc(nf)) };
        if !same(got, want) {
            bad.push(format!("mode {mode} L {l} T {t} nbt {nbt:#x} nf {nf:#x} ff {ff:#x}: got {got} want {want}"));
        }
    }
    assert!(bad.is_empty(), "{} of {} rows differ, first: {:#?}", bad.len(), r.len(), &bad[..bad.len().min(8)]);
}

#[test]
fn o2_o3_ferry_examples() {
    let p = Params::default();
    // O2: 612 T only while it exceeds 20 L / 3.
    assert!(same(cost::ferry(&p, 0, 1000.0, 10.0), 6_666.6665));
    assert!(same(cost::ferry(&p, 0, 5000.0, 35.0), 33_333.332));
    // O3: the larger tc of the two sides, at least 3.
    assert!(same(cost::land_ferry(&p, 0, 81.503_654, 3.0, 3.0), 897.84424));
    assert!(same(cost::land_ferry(&p, 0, 81.503_654, 20.0, 3.0), 5_985.6284));
    assert!(same(cost::land_ferry(&p, 0, 81.503_654, 3.0, 20.0), 5_985.6284));
    assert!(same(cost::land_ferry(&p, 0, 81.503_654, 1.0, 1.0), 897.84424), "an absent item counts 1, then the floor 3");
}

// ---- 8.3 map panel -------------------------------------------------------------------------------------------

#[test]
fn s8_3_panel_time_oracle() {
    let r = rows(PANEL_TIME);
    assert_eq!(r.len(), 18);
    for c in &r {
        let (s, hours, mins) = (num(c[0]), int(c[1]), int(c[2]));
        let m = minutes(s);
        assert_eq!((m / 60, m % 60), (hours, mins), "seconds {s}");
    }
}

#[test]
fn s8_3_panel_distance_oracle() {
    let r = rows(PANEL_DIST);
    assert_eq!(r.len(), 76);
    let mut checked = 0;
    for c in &r {
        let (m, imp, k) = (num(c[0]), int(c[1]) != 0, num(c[2]));
        // Real configurations: metric with scale 1, imperial with scale 0.621371 (the flag and the scale move
        // together); a negative input prints garbage and the caller hides it (8.2).
        if m < 0.0 || imp != (k < 0.9) {
            continue;
        }
        let (n, unit) = panel_distance(m, imp);
        let small = c[3] == "small";
        assert_eq!(matches!(unit, PanelUnit::Yards | PanelUnit::Metres), small, "metres {m} imperial {imp}");
        assert_eq!(n, int(c[4]), "metres {m} imperial {imp}");
        checked += 1;
    }
    assert_eq!(checked, 36);
}
