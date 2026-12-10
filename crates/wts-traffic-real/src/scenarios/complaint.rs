//! Scenario `complaint`: AI cuts in, rear-ends or fails to yield to the player; fault goes to the AI and the
//! player pays nothing under the Realistic preset (owner rule 2026-12-10, crash fault; plan sec. 1 #4 and
//! sec. 4). Stock assigns no fault: the player pays for every contact.
//!
//! How each contact is made, and what is real:
//! 1. Cut-in: the AI car is placed 4 m ahead of the player truck at 14 m/s (a lane change into an unsafe gap
//!    made at t = 0) and the truck drives on at 25 m/s without braking. The contact is the sim's own
//!    (same-lane overlap). Public sim state cannot set the AI's lane-change record, so that record (changed
//!    `contact time` ago, from lane 1, rear gap = the initial gap) is added to the logged Contact before
//!    `fault::decide`. The verdict is therefore the fault module's, not a sim-driven lane change.
//! 2. AI rear-ends the player: the truck brakes hard in front of a tailgating car; the sim's own contact
//!    and fault record are used unchanged (Stock-preset geometry when Realistic avoidance prevents the contact).
//! 3. Failed yield: the sim detects no crossing contact between junction connectors (only same-lane overlap),
//!    so the contact is built from the sim's state: truck on the major road (priority, no stop control), the AI
//!    inside the box having entered from the minor stop without an accepted gap. Flags are set the way the sim
//!    sets them on zone entry (`failed_yield` for the AI, `had_priority` for the truck).
//! 4. Player at fault: an AI brakes normally for a stopped car and the truck, following without braking,
//!    runs into it. Fully the sim's own contact and verdict.
//!
//! Charges use a nominal stock fine of 500 and damage of 1000 (game currency; the real amounts come from
//! the stock rules and are passed through unchanged by `fault::charge`).

use crate::core::{flag, LaneId, Rng, VehClass, VehId, NONE, TRUCK_LENGTH};
use crate::fault::{self, AtFault, Contact, FaultRule, Party, Verdict};
use crate::models::Registry;
use crate::params::{Params, Preset};
use crate::road::{self, ZoneControl};
use crate::sim::{Config, World};
use crate::stats::{Metric, Target};

const STOCK_FINE: f32 = 500.0;
const STOCK_DAMAGE: f32 = 1000.0;

fn world(prm: &Params, road: road::Road, seed: u64) -> World {
    World::with_params(road, 16, seed, Config::default(), prm.clone(), &Registry::research()).expect("research models")
}

fn party_of(w: &World, id: VehId) -> Party {
    let (f, i) = (&w.fleet, id as usize);
    Party {
        id,
        player: f.flags[i] & flag::PLAYER != 0,
        class: f.class[i],
        lane: f.lane[i],
        s: f.s[i],
        v: f.v[i],
        a: f.a[i],
        length: f.length[i],
        signal: f.signal[i],
        since_lc: f.since_lc[i],
        lc_from: NONE,
        lc_rear_gap: f32::INFINITY,
        ..Party::default()
    }
}

/// Place a vehicle on lane 1 and move it to lane 0 (a lane change already done), so a close gap is allowed.
fn drop_into_lane0(w: &mut World, s: f32, v: f32, class: VehClass) -> VehId {
    let id = w.spawn(1, s, v, class).expect("spawn on the free lane");
    w.fleet.lane[id as usize] = 0;
    id
}

/// A tailgating car behind the braking truck. Returns the first contact (with the world clock).
fn rear_trial(prm: &Params, seed: u64, gap: f32, brake: f32) -> Option<Contact> {
    let mut w = world(prm, road::freeway(2, 3000.0, 30.0), seed);
    let pl = w.spawn_player(0, 300.0, 25.0)?;
    drop_into_lane0(&mut w, 300.0 - TRUCK_LENGTH - gap + 4.8, 25.0, VehClass::Car);
    for _ in 0..150 {
        let a = if w.fleet.v[pl as usize] > 3.0 { -brake } else { 0.0 };
        w.drive_player(pl, a, None, false);
        w.step();
        if w.faults.len > 0 {
            return Some(w.faults.entries()[0].0);
        }
    }
    None
}

/// Who pays: (AI at fault, charge) for a contact under `prm`.
fn score(prm: &Params, c: &Contact) -> (Verdict, bool, fault::Charge) {
    let v = fault::decide(&prm.fault, c);
    let ai_at_fault = match v.at_fault {
        AtFault::A => !c.a.player,
        AtFault::B => !c.b.player,
        AtFault::Unknown => false,
    };
    (v, ai_at_fault, fault::charge(&prm.fault, &v, c.a.player, STOCK_FINE, STOCK_DAMAGE))
}

struct Case {
    verdict: Option<Verdict>,
    ai_at_fault: bool,
    charge: fault::Charge,
    /// Where the contact came from, for the report.
    note: &'static str,
}

fn none_case() -> Case {
    Case { verdict: None, ai_at_fault: false, charge: fault::Charge { fine: STOCK_FINE, damage: STOCK_DAMAGE }, note: "no contact" }
}

fn from_contact(prm: &Params, c: &Contact, note: &'static str) -> Case {
    let (v, ai, ch) = score(prm, c);
    Case { verdict: Some(v), ai_at_fault: ai, charge: ch, note }
}

/// Case 1: the player truck rear-ends an AI car that just cut in.
fn cut_in(prm: &Params, seed: u64) -> Case {
    let mut w = world(prm, road::freeway(2, 3000.0, 30.0), seed);
    let Some(pl) = w.spawn_player(0, 100.0, 25.0) else { return none_case() };
    let gap0 = 4.0;
    let ai = drop_into_lane0(&mut w, 100.0 + 4.8 + gap0, 14.0, VehClass::Car);
    for _ in 0..80 {
        w.drive_player(pl, 0.0, None, false);
        w.step();
        if w.faults.len > 0 {
            let mut c = w.faults.entries()[0].0;
            let t = c.t;
            for p in [&mut c.a, &mut c.b] {
                if p.id == ai {
                    p.since_lc = t;
                    p.lc_from = 1;
                    p.lc_rear_gap = gap0;
                }
            }
            return from_contact(prm, &c, "sim contact plus the cut-in record");
        }
    }
    none_case()
}

/// Case 2: an AI car rear-ends the braking player. Tries Realistic first, then Stock geometry.
fn ai_rear_ends_player(prm: &Params, seed: u64) -> Case {
    for (k, gap) in [10.0f32, 8.0, 6.0, 4.0].iter().enumerate() {
        if let Some(c) = rear_trial(prm, seed + k as u64, *gap, 7.0) {
            return from_contact(prm, &c, "Realistic run");
        }
    }
    let stock = Preset::Stock.params([]).expect("stock preset");
    for (k, gap) in [10.0f32, 8.0, 6.0, 4.0].iter().enumerate() {
        if let Some(c) = rear_trial(&stock, seed + k as u64, *gap, 7.0) {
            return from_contact(prm, &c, "Stock geometry, scored with the Realistic fault rules");
        }
    }
    none_case()
}

/// Case 3: AI fails to yield to the player at a priority junction (built contact, see module doc).
fn failed_yield(prm: &Params, seed: u64) -> Case {
    let mut w = world(prm, road::four_way(ZoneControl::Priority, 150.0, 15.0), seed);
    // Player: east approach (major road), AI: north approach through connector (minor road).
    let Some(pl) = w.spawn_player(1, 140.0, 12.0) else { return none_case() };
    let Some(ai) = w.spawn(8 + 1 as LaneId, 3.0, 6.0, VehClass::Car) else { return none_case() };
    for _ in 0..5 {
        w.drive_player(pl, 0.0, None, false);
        w.step();
    }
    let mut p_ai = party_of(&w, ai);
    let mut p_pl = party_of(&w, pl);
    p_ai.failed_yield = true;
    p_ai.had_priority = false;
    p_pl.had_priority = true;
    p_pl.failed_yield = false;
    let c = Contact { t: w.t, a: p_pl, b: p_ai, zone: 0, closing_v: (p_pl.v * p_pl.v + p_ai.v * p_ai.v).sqrt() };
    from_contact(prm, &c, "built from sim state (no crossing detection in sim)")
}

/// Case 4: the player rear-ends an AI that braked normally for a stopped car.
fn player_at_fault(prm: &Params, seed: u64) -> Case {
    let mut w = world(prm, road::freeway(1, 3000.0, 30.0), seed);
    let Some(pl) = w.spawn_player(0, 250.0, 20.0) else { return none_case() };
    // A slow car (9 m/s) ahead of the AI; the AI slows normally behind it, the truck does not. Marked seen so
    // the stuck-vehicle recovery never removes them.
    for (s, v, v0) in [(500.0, 9.0, 0.3), (300.0, 20.0, 1.0)] {
        if let Some(id) = w.spawn(0, s, v, VehClass::Car) {
            w.fleet.flags[id as usize] |= flag::SEEN;
            if v0 < 1.0 {
                w.fleet.driver[id as usize].v0_factor = v0;
            }
        }
    }
    for _ in 0..600 {
        w.drive_player(pl, 0.0, None, false);
        w.step();
        if w.faults.len > 0 {
            let c = w.faults.entries()[0].0;
            return from_contact(prm, &c, "sim contact");
        }
    }
    none_case()
}

/// Share of trials where the car behind a braking truck did not touch it.
fn avoid_rate(prm: &Params, seed: u64, n: usize) -> f32 {
    let mut rng = Rng::new(seed ^ 0xA701D);
    let mut ok = 0;
    for k in 0..n {
        let gap = rng.range(3.0, 14.0);
        let brake = rng.range(5.0, 8.0);
        if rear_trial(prm, seed + 100 + k as u64, gap, brake).is_none() {
            ok += 1;
        }
    }
    ok as f32 / n as f32
}

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let prm = Preset::Realistic.params([]).expect("realistic preset");
    let stock = Preset::Stock.params([]).expect("stock preset");
    let mut out = Vec::new();
    let mut add = |name: String, value: f32, unit: &'static str, target: Target, source: &'static str| {
        out.push(Metric { name, value, unit, target, source });
    };
    const OWNER: &str = "owner rule 2026-12-10 (crash fault), plan sec. 1 #4";
    let ai_cases: [(&str, Case, FaultRule); 3] = [
        ("cut-in", cut_in(&prm, seed), FaultRule::UnsafeLaneChange),
        ("AI rear-ends player", ai_rear_ends_player(&prm, seed), FaultRule::RearEnd),
        ("AI fails to yield", failed_yield(&prm, seed), FaultRule::FailedToYield),
    ];
    for (name, c, rule) in ai_cases {
        let got = c.verdict.map_or(FaultRule::Unknown, |v| v.rule);
        add(format!("{name}: AI at fault ({})", c.note), c.ai_at_fault as u8 as f32, "bool", Target::AtLeast(1.0), OWNER);
        add(format!("{name}: deciding rule is {rule:?} (got {got:?})"), (got == rule) as u8 as f32, "bool", Target::AtLeast(1.0), OWNER);
        add(format!("{name}: fine charged to player"), c.charge.fine, "currency", Target::AtMost(0.0), OWNER);
        add(format!("{name}: damage charged to player (Full insurance)"), c.charge.damage, "currency", Target::AtMost(0.0), OWNER);
    }
    let c = player_at_fault(&prm, seed);
    let got = c.verdict.map_or(FaultRule::Unknown, |v| v.rule);
    let player_at = c.verdict.is_some_and(|v| v.at_fault != AtFault::Unknown) && !c.ai_at_fault;
    add(format!("player rear-ends braking AI: player at fault ({})", c.note), player_at as u8 as f32, "bool", Target::AtLeast(1.0), OWNER);
    add(format!("player rear-ends braking AI: rule is RearEnd (got {got:?})"), (got == FaultRule::RearEnd) as u8 as f32, "bool", Target::AtLeast(1.0), OWNER);
    add("player at fault: fine equals stock".into(), (c.charge.fine == STOCK_FINE) as u8 as f32, "bool", Target::AtLeast(1.0), OWNER);
    add("player at fault: damage equals stock".into(), (c.charge.damage == STOCK_DAMAGE) as u8 as f32, "bool", Target::AtLeast(1.0), OWNER);

    let n = if quick { 8 } else { 80 };
    let real = avoid_rate(&prm, seed, n);
    let base = avoid_rate(&stock, seed, n);
    const AV: &str = "plan sec. 1 #4: realistic AI avoids by TTC brake or abort; Stock does not";
    add(format!("AI avoids contact, Realistic avoidance on ({n} braking-truck trials)"), real, "share", Target::Info, AV);
    add(format!("AI avoids contact, Stock preset avoidance off ({n} trials)"), base, "share", Target::Info, AV);
    add("avoidance gain (Realistic minus Stock)".into(), real - base, "share", Target::AtLeast(0.0), AV);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prm() -> Params {
        Preset::Realistic.params([]).unwrap()
    }

    #[test]
    fn cut_in_is_ai_fault_and_free() {
        let c = cut_in(&prm(), 1);
        assert_eq!(c.verdict.map(|v| v.rule), Some(FaultRule::UnsafeLaneChange), "{}", c.note);
        assert!(c.ai_at_fault);
        assert_eq!((c.charge.fine, c.charge.damage), (0.0, 0.0));
    }

    #[test]
    fn ai_rear_end_is_ai_fault_and_free() {
        let c = ai_rear_ends_player(&prm(), 1);
        assert_eq!(c.verdict.map(|v| v.rule), Some(FaultRule::RearEnd), "{}", c.note);
        assert!(c.ai_at_fault);
        assert_eq!((c.charge.fine, c.charge.damage), (0.0, 0.0));
    }

    #[test]
    fn failed_yield_is_ai_fault_and_free() {
        let c = failed_yield(&prm(), 1);
        assert_eq!(c.verdict.map(|v| v.rule), Some(FaultRule::FailedToYield));
        assert!(c.ai_at_fault);
        assert_eq!((c.charge.fine, c.charge.damage), (0.0, 0.0));
    }

    #[test]
    fn player_at_fault_pays_stock() {
        let c = player_at_fault(&prm(), 1);
        assert_eq!(c.verdict.map(|v| v.rule), Some(FaultRule::RearEnd), "{}", c.note);
        assert!(!c.ai_at_fault);
        assert_eq!((c.charge.fine, c.charge.damage), (STOCK_FINE, STOCK_DAMAGE));
    }

    #[test]
    fn run_reports_the_metrics() {
        let m = run(1, true);
        assert_eq!(m.len(), 3 * 4 + 4 + 3);
    }
}
