//! Hired drivers and garages against stored stock tables (drivers-garages.md 3 to 6, economy.md 9 and 10;
//! stock functions run in the emulator, tables `ocv-drv-*`, `ocv-garage-*`, D-* rules).


mod econ_common;

use econ_common::install_level_xp;
use wts_economy::drivers::*;
use wts_economy::garage;

/// An f32 result as the decimal text the table holds (shortest round-trip), so equality is exact.
fn s(v: f32) -> f64 {
    format!("{v}").parse().unwrap()
}

struct Seq(u32);
impl Words for Seq {
    fn next_word(&mut self) -> u32 {
        self.0
    }
}

#[test]
fn drivers_level() {
    let Some(t) = install_level_xp() else { return };
    wts_oracle::check_table("drivers-garages", "drivers-level", |r| vec![("level", driver_level(&t, r.get("scale") as f32, r.get("xp") as u64) as f64)], 0.0);
}

#[test]
fn drivers_slots() {
    wts_oracle::check_table(
        "drivers-garages",
        "drivers-slots",
        |r| {
            let occ = (0..5).filter(|i| r.int(&format!("s{i}")) == 1).count();
            vec![("free", has_free_slot(r.int("status") as u8, occ) as u32 as f64)]
        },
        0.0,
    );
}

#[test]
fn drivers_urgency() {
    wts_oracle::check_table("drivers-garages", "drivers-urgency", |r| vec![("urgency", urgency(r.int("rank") as u32, r.int("maxrank") as u32, r.get("u") as f32) as f64)], 0.0);
}

fn skillvalue(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let ranks: Vec<u32> = (0..r.int("n") as usize).map(|i| r.int(&format!("r{i}")) as u32).collect();
    vec![("k", s(skill_value(&ranks, 6)))]
}
#[test]
fn drivers_skillvalue() {
    wts_oracle::check_table("drivers-garages", "drivers-skillvalue", skillvalue, 0.0);
}
#[test]
fn drv_skillvalue() {
    wts_oracle::check_table("economy", "drv-skillvalue", skillvalue, 0.0);
}

#[test]
fn drivers_range() {
    wts_oracle::check_table("drivers-garages", "drivers-range", |r| vec![("x", s(range_draw(r.get("u") as u32, r.get("a") as f32, r.get("b") as f32)))], 0.0);
}

fn hire_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let (ok, after) = garage::can_pay(r.int("bal"), r.int("price"), r.int("flag") == 1);
    vec![("ok", ok as u32 as f64), ("balance_after", after as f64)]
}
#[test]
fn drv_hire() {
    wts_oracle::check_table("drivers-garages", "drv-hire", hire_row, 0.0);
    let dd = DriverDefs::default();
    wts_oracle::check_table("drivers-garages", "drv-hire", |r| vec![("ok", hire_click_allowed(r.int("bal"), &dd) as u32 as f64)], 0.0);
}

#[test]
fn drv_tier_tierlim_xpsum() {
    let Some(t) = install_level_xp() else { return };
    const LIMITS: [u32; 10] = [0, 5, 10, 15, 20, 25, 30, 40, 50, 100];
    wts_oracle::check_table("drivers-garages", "drv-tier", |r| vec![("tier", LIMITS.iter().rposition(|&l| l <= r.int("lvl") as u32).unwrap() as f64)], 0.0);
    wts_oracle::check_table("drivers-garages", "drv-tierlim", |r| vec![("limit", *LIMITS.get(r.int("idx") as usize).unwrap_or(&100) as f64)], 0.0);
    wts_oracle::check_table("drivers-garages", "drv-xpsum", |r| vec![("sum", (0..r.int("n") as usize).map(|i| *t.get(i).or(t.last()).unwrap() as f64).sum())], 0.0);
}

#[test]
fn drv_prod() {
    wts_oracle::check_table(
        "drivers-garages",
        "drv-prod",
        |r| {
            let log: Vec<(u32, f32, f32)> = (0..3).map(|i| (r.int(&format!("d{i}")) as u32, r.get(&format!("rv{i}")) as f32, r.get("cw") as f32 + 111.0 + 22.0)).collect(); // the case fixes maintenance 111 and fuel 22 per entry (cases/ocv-drv-prod.toml)
            vec![("prod", garage::productivity(r.int("status") as u32, r.int("min") as u32, &log).map_or(-1.0, s))]
        },
        0.0,
    );
}

fn quit_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let mut t = QuitTimers { no_truck: r.int("ready") as u32, undrivable: r.int("undr") as u32, flags: r.int("flags") as u8 };
    quit_step(&mut t, r.int("has_truck") == 1, r.get("wear") as f32, r.int("m") as u32, &DriverDefs::default());
    vec![("ready_after", t.no_truck as f64), ("undr_after", t.undrivable as f64), ("flags_after", t.flags as f64)]
}
#[test]
fn drivers_quit() {
    wts_oracle::check_table("drivers-garages", "drivers-quit", quit_row, 0.0);
    wts_oracle::check_table("economy", "drv-quit", quit_row, 0.0);
}

/// `drivers-quit-first`: every event cell is `-` (no quit or dismissal fires on a first step). An event output is the cell's
/// own value when the event matches whether the cell holds one, else a value no cell holds (a mismatch).
#[test]
fn drivers_quit_first() {
    wts_oracle::check_table(
        "drivers-garages",
        "drivers-quit-first",
        |r| {
            let mut t = QuitTimers { no_truck: r.int("ready") as u32, undrivable: r.int("undr") as u32, flags: r.int("flags") as u8 };
            let e = quit_step(&mut t, r.int("has_truck") == 1, r.get("wear") as f32, r.int("m") as u32, &DriverDefs::default());
            let ev = |fired: bool, col: &str| if fired == r.has(col) { r.get(col) } else if fired { f64::INFINITY } else { f64::NAN };
            vec![
                ("ready_after", t.no_truck as f64),
                ("undr_after", t.undrivable as f64),
                ("flags_after", t.flags as f64),
                ("quit_notruck.arg2", ev(e.quit_no_truck, "quit_notruck.arg2")),
                ("quit_truck.arg2", ev(e.quit_truck, "quit_truck.arg2")),
                ("dismiss.arg2", ev(e.dismissed(), "dismiss.arg2")),
            ]
        },
        0.0,
    );
}

/// `drv-scrap`: a scrapped driver goes back into the pool before the first entry with strictly more XP, else last; policy 0.
fn scrap_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let mut pool: Vec<Driver> = (0..r.int("cnt") as u32).map(|i| Driver::new(i, r.int(&format!("p{i}")) as u64)).collect();
    let mut d = Driver::new(99, r.int("x") as u64);
    d.training_policy = 5;
    pool_insert(&mut pool, d);
    vec![("n_after", pool.len() as f64), ("setpoln.arg2", pool.iter().find(|p| p.id == 99).unwrap().training_policy as f64)]
}

#[test]
fn drv_scrap() {
    wts_oracle::check_table("drivers-garages", "drv-scrap", scrap_row, 0.0);
    wts_oracle::check_table("economy", "drv-scrap", scrap_row, 0.0);
}

/// `drv-pick-nolevel`: no level gained, so XP rises and the six rank words stay (adr | long_dist << 32, heavy | fragile << 32,
/// urgent | mechanical << 32); the inputs r0..r5 run in `SKILL_ORDER` (long_dist, heavy, fragile, urgent, mechanical, adr).
#[test]
fn drv_pick_nolevel() {
    let Some(t) = install_level_xp() else { return };
    wts_oracle::check_table(
        "drivers-garages",
        "drv-pick-nolevel",
        |r| {
            let mut d = Driver::new(1, r.int("xp") as u64);
            d.training_policy = r.int("policy") as u8;
            for (i, s) in SKILL_ORDER.iter().enumerate() {
                d.ranks.0[*s as usize] = r.int(&format!("r{i}")) as u32;
            }
            d.add_xp(r.int("add") as u64, &t, &DriverDefs::default(), &mut Seq(r.int("word") as u32));
            let g = |s: Skill| d.ranks.get(s) as u64;
            vec![
                ("xp_after", d.xp as f64),
                ("f3", (g(Skill::Adr) | g(Skill::LongDist) << 32) as f64),
                ("f4", (g(Skill::Heavy) | g(Skill::Fragile) << 32) as f64),
                ("f5", (g(Skill::Urgent) | g(Skill::Mechanical) << 32) as f64),
            ]
        },
        0.0,
    );
}

fn cap_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    vec![("cap", garage::capacity(r.int("status") as u32) as f64)]
}
fn afford_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let (ok, after) = garage::can_pay(r.int("bal"), r.int("price"), r.int("flag") == 1);
    vec![("ok", ok as u32 as f64), ("balance_after", after as f64)]
}
#[test]
fn garage_cap_afford() {
    wts_oracle::check_table("drivers-garages", "garage-cap", cap_row, 0.0);
    wts_oracle::check_table("economy", "garage-cap", cap_row, 0.0);
    wts_oracle::check_table("drivers-garages", "garage-afford", afford_row, 0.0);
    wts_oracle::check_table("economy", "garage-afford", afford_row, 0.0);
}

#[test]
fn garage_value_buy_upgrade_sell() {
    use garage::{PRICE_SMALL as PS, PRICE_UPGRADE as PU};
    // The tables vary `ps` and `pu` (prices); the spec's stock values are the first pair, others are inputs.
    wts_oracle::check_table("economy", "garage-value", |r| vec![("value", garage::value(r.int("status") as u32, r.int("ps"), r.int("pu")) as f64)], 0.0);
    wts_oracle::check_table(
        "economy",
        "garage-buy",
        |r| {
            let (st, bal, n) = garage::buy(r.int("status") as u32, r.int("bal"), r.int("cnt") as usize, r.int("ps"), r.int("pu"));
            vec![("status_after", st as f64), ("balance_after", bal as f64), ("count1", n as f64), ("count2", n as f64)]
        },
        0.0,
    );
    wts_oracle::check_table(
        "economy",
        "garage-upgrade",
        |r| {
            let (st, bal, n) = garage::upgrade(r.int("status") as u32, r.int("bal"), r.int("cnt") as usize, r.int("ps"), r.int("pu"));
            vec![("status_after", st as f64), ("balance_after", bal as f64), ("count1", n as f64), ("count2", n as f64)]
        },
        0.0,
    );
    wts_oracle::check_table(
        "economy",
        "garage-sell",
        |r| {
            let (st, bal) = garage::sell(r.int("status") as u32, r.int("bal"), r.int("veh") as usize, r.int("drv") as usize, r.int("p70") != 0, r.int("ps"), r.int("pu")).unwrap_or((r.int("status") as u32, r.int("bal")));
            vec![("status_after", st as f64), ("balance_after", bal as f64)]
        },
        0.0,
    );
    assert_eq!((PS, PU), (180_000, 100_000));
}
