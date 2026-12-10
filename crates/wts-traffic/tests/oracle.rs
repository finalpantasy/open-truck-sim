//! Rows of the stock oracle tables `aidrive-*.tsv` (traffic-complete 21 and 22), read at test time from
//! `A:/dev/wts-re/oracle/proof` (or `$WTS_ORACLE_PROOF`). A missing table skips its test. Nothing is copied here.

use std::collections::HashMap;
use wts_traffic::character::Character;
use wts_traffic::conflict::{Motion, Unit, combination_extents, Participant, Verdict, arbitrate_13, arbitrate_45, reach_time};
use wts_traffic::follow::{Lead, follow_leader, Closest};
use wts_traffic::speed::{Drive, Mover, Plan};

struct Table {
    cols: HashMap<String, Vec<usize>>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn load(name: &str) -> Option<Table> {
        let dir = std::env::var("WTS_ORACLE_PROOF").unwrap_or_else(|_| "A:/dev/wts-re/oracle/proof".into());
        let text = std::fs::read_to_string(format!("{dir}/{name}.tsv")).ok()?;
        let mut lines = text.lines();
        let mut cols: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, h) in lines.next()?.split('\t').enumerate() {
            cols.entry(h.to_string()).or_default().push(i);
        }
        let rows = lines.map(|l| l.split('\t').map(str::to_string).collect()).collect();
        Some(Table { cols, rows })
    }
    fn f(&self, r: &[String], c: &str) -> f32 {
        r[self.cols[c][0]].parse().unwrap()
    }
    /// The nth column of that name (the follow tables repeat `flags`).
    fn nth(&self, r: &[String], c: &str, n: usize) -> u64 {
        let s = &r[self.cols[c][n]];
        s.strip_prefix("0x").map_or_else(|| s.parse().unwrap(), |h| u64::from_str_radix(h, 16).unwrap())
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-3 + 1e-4 * b.abs()
}

fn report(name: &str, bad: &[String], n: usize) {
    eprintln!("{name}: {} rows, {} mismatches", n, bad.len());
    for b in bad.iter().take(5) {
        eprintln!("  {b}");
    }
    assert!(bad.is_empty(), "{name}: {} of {n} rows differ", bad.len());
}

#[test]
fn aeng_and_mover_rows_22_2() {
    let Some(t) = Table::load("aidrive-mover2") else { return };
    let mut bad = Vec::new();
    for r in &t.rows {
        let (v, prev, dt, acc, ts) = (t.f(r, "v"), t.f(r, "prev"), t.f(r, "dt"), t.f(r, "acc"), t.f(r, "ts"));
        let h = -2.0 * t.f(r, "qw") * t.f(r, "qz");
        let drive = Drive { engine_power: t.f(r, "pw"), mass: t.f(r, "m"), deceleration_limit: t.f(r, "dl") };
        let mut plan = Plan::new(ts, v, &Character { s: 0.5, p: 0.5 }, drive.deceleration_limit);
        (plan.ts, plan.acc) = (ts, acc);
        // 21.2 step 1: opposite sign, or either zero: the stored acceleration resets first.
        let a0 = if prev * acc <= 0.0 { 0.0 } else { prev };
        let mut m = Mover { v, a: a0 };
        m.step(&plan, &drive, h, dt);
        if !near(m.v, t.f(r, "v2")) || !near(m.a, t.f(r, "a2")) {
            bad.push(format!("{r:?} -> v {} a {}", m.v, m.a));
        }
    }
    report("mover2", &bad, t.rows.len());
}

#[test]
fn reach_rows_21_5() {
    let Some(t) = Table::load("aidrive-reach") else { return };
    let mut bad = Vec::new();
    for r in &t.rows {
        let (tt, ve) = reach_time(t.f(r, "dist"), t.f(r, "v0"), t.f(r, "v1"), t.f(r, "ae"), t.f(r, "s"), t.f(r, "dl"));
        let (et, ev) = (t.f(r, "t"), t.f(r, "vend"));
        let ok_t = if et > 1e30 { tt > 1e30 } else { near(tt, et) };
        if !ok_t || !near(ve, ev) {
            bad.push(format!("{r:?} -> {tt} {ve}"));
        }
    }
    report("reach", &bad, t.rows.len());
}

#[test]
fn follow_rows_21_4_with_22_1() {
    let Some(t) = Table::load("aidrive-follow") else { return };
    let mut bad = Vec::new();
    for r in &t.rows {
        // Safety s 0 or 1; patience is not used here.
        let c = Character { s: t.f(r, "s"), p: 0.5 };
        let (v, ts0, acc0) = (t.f(r, "v"), t.f(r, "ts0"), t.f(r, "acc0"));
        let mut plan = Plan::new(ts0, v, &c, t.f(r, "dl"));
        (plan.ts, plan.acc) = (ts0, acc0);
        let lead = Lead { gap: t.f(r, "d") - t.f(r, "ext"), v: t.f(r, "vl"), a: t.f(r, "al") };
        let side = t.f(r, "side") as i32;
        // Own mode nibble 0, e 0 (own state bit 0 set).
        let out = follow_leader(&mut plan, &c, t.f(r, "ao"), &lead, side, false, t.f(r, "lat"), 0.0, &mut Closest::default());
        let flags = u64::from(out.tight) << 29 | u64::from(out.held_up) << 30 | u64::from(out.lowered) << 31;
        let want = t.nth(r, "flags", 1) & 0xe000_0000;
        // Tie rows (d = 1.0 with s 0) are not part of the rule (21.4 boundary note).
        let tie = (t.f(r, "d") - 1.0).abs() < 1e-6 && t.f(r, "s") == 0.0;
        if !tie && (!near(plan.ts, t.f(r, "ts")) || !near(plan.acc, t.f(r, "acc")) || flags != want) {
            bad.push(format!("{r:?} -> ts {} acc {} flags {flags:#x}", plan.ts, plan.acc));
        }
    }
    report("follow", &bad, t.rows.len());
}

fn part13(t: &Table, r: &[String], x: &str) -> Participant {
    let g = |n: &str| t.f(r, &format!("{n}{x}"));
    Participant { prio: t.f(r, &format!("p{x}")) as u32, e: g("d"), r: 0.0, w: g("z"), span: g("sp"), t_in: g("t"), t_out: g("u"), kind: 1, speed: g("s"), front: 0.0, rear_ext: 0.0, len: 4.0, hold: t.f(r, &format!("f{x}4")), motion: Motion::Fixed { time: g("tc"), reach: g("v") } }
}

fn waits(s: &str) -> bool {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap() != 0
}

#[test]
fn arbitration_rows_22_5_modes_1_and_3() {
    let Some(t) = Table::load("aidrive-arb13") else { return };
    let mut bad = Vec::new();
    for r in &t.rows {
        let (a, b) = (part13(&t, r, "a"), part13(&t, r, "b"));
        // The prio words are read as unsigned 32-bit (2147483648 has bit 31 set).
        let mode = t.f(r, "mode") as u32;
        let v = arbitrate_13(mode, &a, &b);
        let want = match (waits(&r[t.cols["wA"][0]]), waits(&r[t.cols["wB"][0]])) {
            (true, false) => Verdict::BGoes,
            (false, true) => Verdict::AGoes,
            _ => Verdict::Nobody,
        };
        if v != want {
            bad.push(format!("{r:?} -> {v:?}"));
        }
    }
    report("arb13", &bad, t.rows.len());
}

#[test]
fn arbitration_rows_22_4_modes_4_and_5() {
    let Some(t) = Table::load("aidrive-arb45") else { return };
    let mut bad = Vec::new();
    for r in &t.rows {
        let mk = |x: &str| Participant { prio: t.f(r, &format!("p{x}")) as u32, e: t.f(r, &format!("d{x}")), r: 0.0, w: 0.0, span: 0.0, t_in: t.f(r, &format!("t{x}")), t_out: 0.0, kind: t.f(r, &format!("k{x}")) as u8, speed: 0.0, front: t.f(r, &format!("e{x}")), rear_ext: t.f(r, &format!("f{x}")), len: 0.0, hold: 0.0, motion: Motion::Fixed { time: 0.0, reach: 0.0 } };
        let (a, b) = (mk("a"), mk("b"));
        let v = arbitrate_45(&a, &b);
        let want = match (waits(&r[t.cols["wA"][0]]), waits(&r[t.cols["wB"][0]])) {
            (true, false) => Verdict::BGoes,
            (false, true) => Verdict::AGoes,
            _ => Verdict::Nobody,
        };
        if v != want {
            bad.push(format!("{r:?} -> {v:?}"));
        }
    }
    report("arb45", &bad, t.rows.len());
}

/// 22.10 item 2: the chained AI vehicle's whole length (unit ahead, its hitch, the trailer) against the player's object.
fn chain_case(name: &str) {
    let Some(t) = Table::load(name) else { return };
    let mut bad = Vec::new();
    for r in &t.rows {
        let (ka, kb) = (t.f(r, "ka") as u8, t.f(r, "kb") as u8);
        // The player's object (kind 2) is the other participant; the AI vehicle carries the chain.
        let ai_is_b = ka == 2;
        let own_hitch = if ai_is_b { t.f(r, "hb") } else { t.f(r, "ha") };
        let (eu, hu, ft) = (t.f(r, "eu"), t.f(r, "hu"), t.f(r, "ft"));
        let chain = [Unit { front: eu, rear: 0.0, hitch: hu }, Unit { front: 0.0, rear: 0.0, hitch: own_hitch }, Unit { front: 0.0, rear: ft, hitch: 0.0 }];
        let (f, rr) = combination_extents(&chain, 1);
        let side = |x: &str, k: u8, ai: bool| {
            let (front, rear_ext) = if ai { (-f, rr) } else { (t.f(r, &format!("e{x}")), t.f(r, &format!("f{x}"))) };
            Participant { prio: t.f(r, &format!("p{x}")) as u32, e: t.f(r, &format!("d{x}")), r: 0.0, w: 0.0, span: 0.0, t_in: t.f(r, &format!("t{x}")), t_out: 0.0, kind: k, speed: 0.0, front, rear_ext, len: 0.0, hold: 0.0, motion: Motion::Fixed { time: 0.0, reach: 0.0 } }
        };
        let (a, b) = (side("a", ka, !ai_is_b), side("b", kb, ai_is_b));
        let v = arbitrate_45(&a, &b);
        let want = match (waits(&r[t.cols["wA"][0]]), waits(&r[t.cols["wB"][0]])) {
            (true, false) => Verdict::BGoes,
            (false, true) => Verdict::AGoes,
            _ => Verdict::Nobody,
        };
        if v != want {
            bad.push(format!("{r:?} -> {v:?}"));
        }
    }
    report(name, &bad, t.rows.len());
}

#[test]
fn slot_extent_rows_22_10_chain_a() {
    chain_case("ocv-row-chainA");
}

#[test]
fn slot_extent_rows_22_10_chain_b() {
    chain_case("ocv-row-chainB");
}

#[test]
fn speed_request_rows_20_2
() {
    let Some(t) = Table::load("trafficdrive-req") else { return };
    let mut bad = Vec::new();
    for r in &t.rows {
        let c = Character { s: t.f(r, "s"), p: 0.5 };
        let mut plan = Plan::new(t.f(r, "ts0"), t.f(r, "v"), &c, t.f(r, "dl"));
        (plan.ts, plan.acc) = (t.f(r, "ts0"), t.f(r, "acc0"));
        plan.req_with(t.f(r, "vt"), t.f(r, "d"), t.nth(r, "flags", 0) != 0);
        if !near(plan.ts, t.f(r, "ts")) || !near(plan.acc, t.f(r, "acc")) {
            bad.push(format!("{r:?} -> ts {} acc {}", plan.ts, plan.acc));
        }
    }
    report("req", &bad, t.rows.len());
}
