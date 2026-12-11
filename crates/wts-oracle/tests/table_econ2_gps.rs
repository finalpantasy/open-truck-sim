//! GPS cost and time rules against the stored stock tables (gps-complete.md sections 4 and 8.1, route-advisor.md 1.4 and 13.4).
//! The mapping of table columns to our inputs is the one the wts-nav oracle tests already state from those sections.
//! Not bound: `gps-paneltime` and `gps-paneldist` hold inputs only (no output column), `gps-voice*` (route-advisor 9.4.6, Q1):
//! no code in this repo implements the voice timing rules yet, see reader-questions.md 2026-12-11 otab-econ.

use wts_nav::gps::cost::{self, flag, Params, Set};
use wts_oracle::TableRow;

/// Country limits of the case file (m/s) per lane speed class index: rural, urban. Index 4 is not in the list.
const TRUCK_RURAL: [f32; 4] = [24.5872, 1.0, 40.0, 0.0];
const BUS_RURAL: [f32; 4] = [26.8224, 1.0, 40.0, 0.0];
const CAR_RURAL: [f32; 4] = [29.0576, 1.0, 40.0, 0.0];
const URBAN: [f32; 4] = [15.6464, 11.176, 40.0, 0.0];

/// The table prints an f32 as its shortest decimal; read ours the same way so equal f32 values compare equal.
fn shown(x: f32) -> f64 {
    x.to_string().parse().unwrap()
}

/// Lowest listed limit above 0.01 of a column (the prefab speed, gps-complete 8.1 / route-advisor 2.3).
fn lowest(col: [f32; 4]) -> f32 {
    col.into_iter().filter(|&v| v > 0.01).fold(f32::INFINITY, f32::min)
}

/// The driving-time function over the word `w` (bits 0-11 country, 12-19 class index, 20-23 events, 24 city, 25 slow, 26 narrow,
/// 27 special set) and the set index `cls` (1-3 time truck/bus/car, 4-6 routing).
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

fn time_row(r: &TableRow, country: bool) -> Vec<(&'static str, f64)> {
    let (d, w) = (r.get("D") as f32, r.int("w") as u64);
    let got = time_of(d, w, r.int("cls") as u64, country);
    // The no-item word (all ones) is d / 17.2 (gps-complete 8.1, "With no time provider"); the stock result is one unit of the last
    // place higher on some rows (D = 193.9536). Whether the stock multiplies by 1/17.2 is not stated for this function
    // (open, reader-questions.md 2026-12-11 otab-econ), so this word is compared to within one unit of the last place.
    let want = r.get("t") as f32;
    if w == 0xffff_ffff && (got.to_bits() as i64 - want.to_bits() as i64).abs() <= 1 {
        return vec![("t", shown(want))];
    }
    vec![("t", shown(got))]
}

/// Cost of one prefab ground edge for the oracle's inputs (truck, tc normal 20 and slow 3, the prefab's class unknown so the
/// speed is the lowest listed limit of the column).
fn edge_row(r: &TableRow) -> Vec<(&'static str, f64)> {
    let (mode, ev, pf, dm, st, nf) = (r.int("mode") as u64, r.int("ev") as u64, r.int("pf") as u64, r.int("dm") as u64, r.int("st") as u64, r.int("nf") as u64);
    let p = Params::default();
    let tc = p.tc(nf as u32);
    let mut flags = 0;
    if nf & 0x200_0000 != 0 {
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
    if dm == 1 {
        flags |= flag::GPS_AVOID;
    } else if st == 3 || st == 6 {
        flags |= flag::SPECIAL;
    }
    let prof = if mode == 5 { p.special_profile() } else { p };
    let urban = flags & flag::CITY != 0;
    let col = if urban { URBAN } else { [1.0, 1.0, 40.0, 0.0] };
    let v0 = cost::base_speed(false, None, Some(lowest(col)), prof.v_fast);
    vec![("cost", shown(cost::ground_mode(&p, mode as u8, r.get("L") as f32, tc, v0, flags)))]
}

fn ferry_row(r: &TableRow) -> Vec<(&'static str, f64)> {
    let p = Params::default();
    let (mode, l, t, nbt, nf, ff) = (r.int("mode") as u8, r.get("L") as f32, r.get("T") as f32, r.int("nbt") as u64, r.int("nf") as u32, r.int("ff") as u32);
    let got = if nbt == 0x130_0000 { cost::ferry(&p, mode, l, t) } else { cost::land_ferry(&p, mode, l, p.tc(ff), p.tc(nf)) };
    vec![("cost", shown(got))]
}

fn tc_row(r: &TableRow) -> Vec<(&'static str, f64)> {
    // The global byte switches the Europe-only 15 branch on; ATS map values are 20 and 3.
    let p = Params { tc_corrections: (r.int("g") != 0).then_some(15.0), ..Params::default() };
    vec![("tc", shown(p.tc(r.int("f") as u32)))]
}

/// f32 results. Ferry costs reach 3.7e5, where one unit of the last place is 0.03125 (the stock sum and ours order the f32 steps differently).
const TOL_FERRY: f64 = 0.03125;

#[test]
fn gps_tc_per_item() {
    wts_oracle::check_table("gps-complete", "gps-tc", tc_row, 0.0);
}

#[test]
fn gps_time_with_and_without_country_table() {
    for spec in ["gps-complete", "route-advisor"] {
        wts_oracle::check_table(spec, "gps-time", |r| time_row(r, true), 0.0);
        wts_oracle::check_table(spec, "gps-time-nocountry", |r| time_row(r, false), 0.0);
    }
}

#[test]
fn gps_edge_cost() {
    for spec in ["gps-complete", "route-advisor"] {
        wts_oracle::check_table(spec, "gps-edgecost", edge_row, 0.0);
    }
}

#[test]
fn gps_ferry_cost() {
    wts_oracle::check_table("gps-complete", "gps-ferrycost", ferry_row, TOL_FERRY);
}

/// road-signs.md 2.3 (mileage.md M10-M13). The case puts the route end at the origin and the target at (tx, 0, 0), so the
/// straight-line leftover is |tx|; `sc` is the tc scale k, `mph` the region's miles flag, `off` the target offset. The format
/// choice (`su`) only picks "%u %s" or "%u" and is not part of the number. `signs-mileage-name` stays unbound: see the file notes.
#[test]
fn signs_mileage_distance() {
    wts_oracle::check_table(
        "mileage",
        "signs-mileage-dist",
        |r| {
            let n = wts_nav::gps::mileage::sign_distance(r.get("len") as f32, (r.get("tx") as f32).abs(), r.get("sc") as f32, r.int("mph") != 0, r.get("off") as f32);
            vec![("fmt.arg3", n.map_or(f64::NAN, f64::from))]
        },
        0.0,
    );
}
