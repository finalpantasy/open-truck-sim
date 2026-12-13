//! Offences and fines, after the behavior spec `rules.md` section 2 (lane C2). Amounts, delays,
//! probabilities and messages come from `police_data.sii`.
//!
//! Raised here (2.4): police speeding, wrong way, crash with a car, no lights, red light, skipped
//! break. Camera, weighing, inspection, border and shoulder offences come in as reports from map
//! triggers. Not raised: illegal trailer (the legality test is not specified) and damaged vehicle
//! (not found in stock).

use crate::defs::RulesDefs;
use crate::events::{MoneyReason, RulesEvent};
use crate::input::{CarContact, RulesInput};

/// Offence ids: the index into every `police_data.sii` array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OffenceKind {
    CarCrash = 0,
    AvoidMandatoryBreak = 1,
    WrongWay = 2,
    SpeedingCamera = 3,
    NoLights = 4,
    RedLight = 5,
    Speeding = 6,
    SkippedWeighing = 7,
    IllegalTrailer = 8,
    SkippedInspection = 9,
    IllegalBorder = 10,
    HardShoulder = 11,
    DamagedVehicle = 12,
    IllegalTrailerAtScale = 13,
}

pub const COUNT: usize = 14;

pub const KINDS: [OffenceKind; COUNT] = {
    use OffenceKind::*;
    [CarCrash, AvoidMandatoryBreak, WrongWay, SpeedingCamera, NoLights, RedLight, Speeding, SkippedWeighing, IllegalTrailer, SkippedInspection, IllegalBorder, HardShoulder, DamagedVehicle, IllegalTrailerAtScale]
};

impl OffenceKind {
    pub fn index(self) -> usize {
        self as usize
    }
    fn is_speeding(self) -> bool {
        matches!(self, OffenceKind::SpeedingCamera | OffenceKind::Speeding)
    }
    /// Events that happen once (spec 2.2): attempted when they start, not every frame they last.
    fn is_one_shot(self) -> bool {
        use OffenceKind::*;
        matches!(self, CarCrash | SpeedingCamera | RedLight | SkippedWeighing | SkippedInspection | IllegalBorder | HardShoulder | IllegalTrailerAtScale)
    }
}

/// The fine in whole dollars (tolls-enforcement-complete.md O4 amount).
/// Single precision end to end (tolls-enforcement-complete.md O4a, RUN RD-FINE-F32):
/// `k = min(f32(level) x step + base, limit)`, `a = (amount x k) x p`, the overspeed multiplier for ids 3 and 6,
/// then `ceil(a / d) x d` with `d = max(rounding, 1)`, all f32, left to right.
/// tolls-enforcement-complete.md A1 A2 A3 fine amounts by level, police near and stored overspeed.
pub fn fine_amount(d: &RulesDefs, kind: OffenceKind, level: u32, police_near: bool, overspeed_mps: f32) -> i64 {
    let p = &d.police;
    let Some(&base) = p.fine_amounts.get(kind.index()) else { return 0 };
    // O4a 1: f32 multiply, then f32 add; the cap field replaces k when k >= it.
    let mut k = level as f32 * p.fine_factor_step + p.fine_factor_base;
    if k >= p.fine_factor_limit {
        k = p.fine_factor_limit;
    }
    let police = if police_near { p.police_nearby_fine_rate } else { 1.0 };
    let mut a = (base * k) * police;
    // O4a 4: only ids 3 and 6 reach the multiplier, and only from the step upward.
    if kind.is_speeding() && overspeed_mps >= p.fine_overspeed_step {
        let r = overspeed_mps / p.fine_overspeed_step;
        let mut m = f64::from(p.fine_overspeed_step_multiplier).powf(f64::from(r)) as f32;
        if m >= p.fine_overspeed_multiplier_limit {
            m = p.fine_overspeed_multiplier_limit;
        }
        a *= m;
    }
    // O4a 5: ceil to the next whole step, stored unsigned 32-bit.
    let step = p.fine_amount_rounding.max(1.0);
    let q = a / step;
    let mut whole = q.trunc();
    if q > whole {
        whole += 1.0;
    }
    ((whole * step) as u32) as i64
}

/// Police speeding threshold (spec 2.4): 10 % or 5 mph over, whichever is more.
pub fn speeding_threshold(limit_mps: f32) -> f32 {
    (1.1 * limit_mps).max(limit_mps + 2.2352)
}

/// How long a crashed-into vehicle stays on the list.
const CRASH_MEMORY_S: f32 = 9.0;

/// Offence state: a timer per offence, report holds, the police cooldown, the crash list and the draw.
#[derive(Clone, Debug)]
pub struct Offences {
    timer_s: [f32; COUNT],
    hold_s: [f32; COUNT],
    police_cooldown_s: f32,
    seed: u64,
    crashed: Vec<(u64, f32)>,
    /// Offences fined: kind and amount.
    pub issued: Vec<(OffenceKind, i64)>,
    /// Last frame's condition, for the one-shot kinds.
    prev: [bool; COUNT],
    /// Set by the caller each frame from the fatigue state: the break check holds.
    pub break_overdue: bool,
    /// The overspeed the last speeding report stored (rules-complete.md b.8); read by an attempt of 3 or 6 only when L <= 0.
    stored_overspeed: f32,
}

impl Default for Offences {
    fn default() -> Self {
        Offences { timer_s: [0.0; COUNT], hold_s: [0.0; COUNT], police_cooldown_s: 0.0, seed: 0x9E37_79B9_7F4A_7C15, crashed: Vec::new(), issued: Vec::new(), prev: [false; COUNT], break_overdue: false, stored_overspeed: 0.0 }
    }
}

impl Offences {
    /// Uniform in [0, 1) (spec 2.3); the generator is ours.
    fn draw(&mut self) -> f32 {
        let mut x = self.seed;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed = x;
        (x >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Whether this contact with a traffic vehicle raises the crash offence (spec 2.4).
    fn crash(&mut self, c: CarContact, truck_speed: f32) -> bool {
        if let Some(e) = self.crashed.iter_mut().find(|e| e.0 == c.vehicle) {
            e.1 = CRASH_MEMORY_S;
            return false;
        }
        self.crashed.push((c.vehicle, CRASH_MEMORY_S));
        truck_speed >= 1.0 && (c.other_speed_mps <= 1.0 || c.truck_toward_mps >= c.other_toward_mps)
    }

    /// The overspeed a camera fired in this frame is fined with (b.9): |v| - L for L > 0, else the stored one. Call before `step`.
    pub fn resolved_overspeed(&self, speed_mps: f32, limit_mps: f32) -> f32 {
        if limit_mps > 0.0 { speed_mps.abs() - limit_mps } else { self.stored_overspeed }
    }

    /// tolls-enforcement-complete.md O2 timers, O3 probability gate, O7 crash (0), O11 no lights (4).
    pub fn step(&mut self, d: &RulesDefs, i: &RulesInput, events: &mut Vec<RulesEvent>) {
        if i.autopilot {
            return;
        }
        let speed = i.speed_mps.abs();
        let limit = i.speed_limit_mps;
        // rules-complete.md 6.2 CHK-FINE-02 reader 2026-12-12 and b.9 [code]: before an attempt of 3 or 6 the overspeed is
        // recomputed as |v| - L at this frame whenever the truck limit L > 0; the stored one is used only when L <= 0.
        // A camera's own N (km/h) decides only whether it fires (enforcement::trigger_speed_check), never the amount.
        if limit > 0.0 && speed >= speeding_threshold(limit) {
            self.stored_overspeed = speed - limit;
        }
        let over = if limit > 0.0 { speed - limit } else { self.stored_overspeed };
        self.crashed.retain_mut(|e| {
            e.1 -= i.dt;
            e.1 > 0.0
        });
        // FINE-47: a report sent after its enter frame carries the overspeed resolved at the entry; its amount reads that.
        let over_of = |r: &crate::input::Report| r.latched.unwrap_or(over);
        let mut now = [false; COUNT];
        if let Some(c) = i.car_contact {
            now[OffenceKind::CarCrash.index()] = self.crash(c, speed);
        }
        now[OffenceKind::AvoidMandatoryBreak.index()] = self.break_overdue;
        now[OffenceKind::WrongWay.index()] = i.wrong_way && speed >= 5.555_556;
        now[OffenceKind::NoLights.index()] = i.lights_required && speed >= 4.166_667 && !i.low_beams_on;
        now[OffenceKind::RedLight.index()] = i.crossed_red;
        now[OffenceKind::Speeding.index()] = limit > 0.0 && speed >= speeding_threshold(limit);
        for (n, hold) in self.hold_s.iter_mut().enumerate() {
            if *hold > 0.0 {
                *hold -= i.dt;
                now[n] |= *hold > 0.0;
            }
        }
        if let Some(r) = i.reported.as_slice().first() {
            let n = usize::from(r.offence);
            if n < COUNT {
                self.hold_s[n] = r.hold_s;
                now[n] = true;
            }
        }
        let mut ticked = [false; COUNT];
        for k in KINDS {
            let n = k.index();
            let was = std::mem::replace(&mut self.prev[n], now[n]);
            // A fresh report is its own event even when the last frame held one of the same id.
            let holds = now[n] && (!(k.is_one_shot() && was) || i.reported.as_slice().first().is_some_and(|r| usize::from(r.offence) == n && r.hold_s <= 0.0));
            if !holds {
                if self.timer_s[n] > 0.0 {
                    self.timer_s[n] = (self.timer_s[n] - i.dt * d.police.timer_decrease_rate).max(0.0);
                }
                continue;
            }
            ticked[n] = true;
            let over_k = i.reported.as_slice().first().filter(|r| usize::from(r.offence) == n).map_or(over, over_of);
            self.try_issue(d, i, k, over_k, true, events);
        }
        // FINE-47: a site entered in the same frame runs its own attempt; there is no per-frame limit.
        for r in i.reported.as_slice().iter().skip(1) {
            let n = usize::from(r.offence);
            if n < COUNT {
                self.hold_s[n] = r.hold_s;
                self.prev[n] = true;
                // The timer advances once per frame per offence, even with two reports of one id.
                let tick = !ticked[n];
                ticked[n] = true;
                self.try_issue(d, i, KINDS[n], over_of(r), tick, events);
            }
        }
        // FINE-46: after the loop, unclamped (may end slightly below 0); attempts never read it.
        if self.police_cooldown_s > 0.0 {
            self.police_cooldown_s -= i.dt;
        }
    }

    /// One held offence this frame: the timer, the due test, the probability draw and the fine (spec 2.3).
    fn try_issue(&mut self, d: &RulesDefs, i: &RulesInput, k: OffenceKind, over: f32, tick: bool, events: &mut Vec<RulesEvent>) {
        let n = k.index();
        if tick {
            self.timer_s[n] += i.dt;
        }
        let delay = d.police.offence_check_delay.get(n).copied().unwrap_or(0.0);
        let police_delay = d.police.offence_police_check_delay.get(n).copied().unwrap_or(0.0);
        let due = self.timer_s[n] >= delay || (i.police_listed && self.police_cooldown_s <= 0.0 && self.timer_s[n] >= police_delay);
        if !due {
            return;
        }
        // FINE-59: an attempt ends the report hold too; the timer stays 0 until the next report.
        self.hold_s[n] = 0.0;
        self.timer_s[n] = 0.0;
        let u = self.draw();
        let p = d.police.offence_probability.get(n).copied().unwrap_or(0.0);
        let police_p = d.police.offence_police_probability.get(n).copied().unwrap_or(0.0);
        if !(u < p || (i.police_near_attempt && u < police_p)) {
            return;
        }
        // The issue step refuses every fine when `g_police` is 0, and wrong way and red light during a
        // special transport job (enforcement.md 9.6).
        // rules-complete.md FINE-22 special transport job active: wrong way and red light are not fined.
        if i.fines_off || (i.special_transport && matches!(k, OffenceKind::WrongWay | OffenceKind::RedLight)) {
            return;
        }
        let amount = fine_amount(d, k, i.player_level, i.police_near_attempt, over);
        let message = d.police.offence_message.get(n).cloned().unwrap_or_default();
        self.police_cooldown_s = d.police.police_nearby_offence_timer;
        self.issued.push((k, amount));
        events.push(RulesEvent::Offence { kind: k, message, amount, overspeed_mps: over });
        events.push(RulesEvent::Money { reason: MoneyReason::Fine(k), amount });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::defs;
    use crate::input::{Report, Reports};

    /// The fixture with the stock numbers the spec quotes, so its worked and measured examples hold.
    fn spec_defs() -> RulesDefs {
        let mut d = defs();
        d.police.fine_overspeed_step = 2.777778;
        d.police.fine_overspeed_step_multiplier = 1.877;
        d.police.fine_overspeed_multiplier_limit = 12.5;
        d.police.fine_amounts = vec![900.0, 500.0, 250.0, 200.0, 250.0, 700.0, 200.0, 700.0, 1500.0, 3000.0];
        d.police.offence_probability = vec![0.7, 0.3, 0.4, 1.0, 0.3, 0.7, 0.0, 1.0, 0.0, 1.0];
        d
    }

    fn sure(d: &mut RulesDefs) {
        d.police.offence_probability = vec![1.0; COUNT];
    }

    fn run(o: &mut Offences, d: &RulesDefs, i: RulesInput, frames: u32) {
        let mut ev = Vec::new();
        for _ in 0..frames {
            o.step(d, &i, &mut ev);
        }
    }

    #[test]
    // tolls-enforcement-complete O4, A1
    fn amounts_match_the_specs_examples() {
        let d = spec_defs();
        assert_eq!(fine_amount(&d, OffenceKind::WrongWay, 0, false, 0.0), 60, "50 rounds up to the next 20");
        assert_eq!(fine_amount(&d, OffenceKind::SpeedingCamera, 0, false, 15.0 / 3.6), 120);
        assert_eq!(fine_amount(&d, OffenceKind::RedLight, 3, false, 0.0), 320);
        assert_eq!(fine_amount(&d, OffenceKind::RedLight, 10, false, 0.0), 700);
        assert_eq!(fine_amount(&d, OffenceKind::RedLight, 0, false, 0.0), 140, "an exact multiple stays");
        assert_eq!(fine_amount(&d, OffenceKind::RedLight, 0, true, 0.0), 280, "police near doubles");
    }

    /// Measured in stock at level 6, standing, no police, by console report.
    #[test]
    // FINE-POLICE-CAR / stock F-POLICE-NEAR-NEG: parked car in a state, level 6: 140, never 280
    fn parked_police_car_keeps_the_fine_at_140() {
        use crate::input::ListedPolice;
        let d = spec_defs();
        let amount = |near: bool| fine_amount(&d, OffenceKind::SpeedingCamera, 6, near, 0.0);
        let mut i = RulesInput::default();
        i.set_police(&[ListedPolice::parked()], Some(1));
        assert_eq!(amount(i.police_near_attempt), 140);
        i.set_police(&[ListedPolice { region_byte: 1, restriction_ok: true }], Some(1));
        assert_eq!(amount(i.police_near_attempt), 280, "a car whose byte matches is near: doubled");
    }

    #[test]
    // tolls-enforcement-complete A2, O1
    fn reported_offences_match_the_stock_measurement() {
        // rules-complete.md A1, A2, A3 (camera 140, skipped weighing 480, skipped inspection 2040 at level 6)
        let d = spec_defs();
        let mut o = Offences::default();
        let mut ev = Vec::new();
        for id in [3u8, 7, 9, 6] {
            o.step(&d, &RulesInput { dt: 0.016, player_level: 6, reported: Some(Report { offence: id, hold_s: 0.0, latched: None }).into(), ..Default::default() }, &mut ev);
        }
        assert_eq!(o.issued, vec![(OffenceKind::SpeedingCamera, 140), (OffenceKind::SkippedWeighing, 480), (OffenceKind::SkippedInspection, 2040)]);
    }

    // rules-complete FINE-56 b.3 (re-fit of the stock report frames): the offence timer is not cleared when a hold ends, it drains
    // 0.1 per second; a fine or an attempt sets it to 0. Offence 2, level 6, no police, normal delay 15 s, probability 0.4.
    const TIMER_DT: f32 = 0.01;

    /// An offence state whose next draw is near `u` (the generator is ours, so the test picks a seed).
    fn offences_drawing(u: f32) -> Offences {
        for k in 1u64.. {
            // Spread seeds over the whole range: counting up from 1 needs billions of tries to reach a draw near 0.3.
            let seed = k.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut o = Offences { seed, ..Offences::default() };
            if (o.draw() - u).abs() < 0.01 {
                return Offences { seed, ..Offences::default() };
            }
        }
        unreachable!()
    }

    fn timer_input(report: Option<f32>) -> RulesInput {
        let reported = report.map(|hold_s| Report { offence: 2, hold_s, latched: None }).into();
        RulesInput { dt: TIMER_DT, player_level: 6, reported, ..Default::default() }
    }

    /// Reports offence 2 with `hold` seconds and runs the hold; the seconds after the report at which a fine came.
    fn run_hold(o: &mut Offences, d: &RulesDefs, hold: f32) -> Option<f32> {
        let mut ev = Vec::new();
        let frames = (hold / TIMER_DT).round() as u32;
        let mut fined = None;
        for f in 0..frames {
            let before = o.issued.len();
            o.step(d, &timer_input((f == 0).then_some(hold)), &mut ev);
            if fined.is_none() && o.issued.len() > before {
                fined = Some((f + 1) as f32 * TIMER_DT);
            }
        }
        fined
    }

    fn idle(o: &mut Offences, d: &RulesDefs, seconds: f32) {
        run(o, d, RulesInput { dt: TIMER_DT, player_level: 6, ..Default::default() }, (seconds / TIMER_DT).round() as u32);
    }

    #[test]
    // FINE-56 b.3 rows (a) and (b): PATROL-k3 wrongway #1 predicted 6.3 s, #2 predicted 5.8 s
    fn a_second_hold_reaches_the_delay_after_the_residual_timer() {
        let d = spec_defs();
        for (inactive, expect) in [(33.0, 6.3), (28.3, 5.8)] {
            let mut o = offences_drawing(0.3);
            assert_eq!(run_hold(&mut o, &d, 12.0), None, "the first 12 s hold ends at t = 12, under 15");
            idle(&mut o, &d, inactive);
            let t = run_hold(&mut o, &d, 12.0).expect("fined within the second hold");
            assert!((t - expect).abs() <= 0.1, "{inactive} s inactive: fine at {t}, want {expect}");
            assert_eq!(o.issued, vec![(OffenceKind::WrongWay, 180)], "never doubled");
        }
    }

    #[test]
    // FINE-56 b.3 row (b) with a draw above the probability: the attempt runs and nothing is fined, the timer restarts at 0
    fn an_attempt_that_fails_the_draw_resets_the_timer() {
        let d = spec_defs();
        let mut o = offences_drawing(0.5);
        run_hold(&mut o, &d, 12.0);
        idle(&mut o, &d, 33.0);
        assert_eq!(run_hold(&mut o, &d, 12.0), None, "u 0.5 is not under 0.4");
        assert!(o.issued.is_empty());
        assert_eq!(run_hold(&mut o, &d, 12.0), None, "t = 0 after the attempt: none within the next 12 s hold");
        assert!(o.issued.is_empty());
    }

    #[test]
    // FINE-56 b.3 row (c): a fine sets t = 0, so a new 12 s hold from that frame makes no attempt
    fn after_a_fine_the_next_hold_makes_no_attempt() {
        let d = spec_defs();
        let mut o = offences_drawing(0.3);
        run_hold(&mut o, &d, 12.0);
        idle(&mut o, &d, 33.0);
        // Step the second hold to the frame of the fine: t is 0 there.
        let mut ev = Vec::new();
        let mut f = 0;
        while o.issued.is_empty() {
            o.step(&d, &timer_input((f == 0).then_some(12.0)), &mut ev);
            f += 1;
            assert!(f < 1300, "no fine");
        }
        assert_eq!(o.timer_s[2], 0.0);
        assert_eq!(run_hold(&mut o, &d, 12.0), None);
        assert_eq!(o.issued.len(), 1);
    }

    #[test]
    // FINE-59 rows (1), (2): a hold of 12 starting at t 11.7 attempts at 3.3 s and the timer is 0 at its end (not 8.7)
    fn an_attempt_ends_the_report_hold() {
        let d = spec_defs();
        let mut o = offences_drawing(0.3);
        assert_eq!(run_hold(&mut o, &d, 12.0), None);
        assert!((o.timer_s[2] - 12.0).abs() < 0.05);
        idle(&mut o, &d, 3.0);
        let t = run_hold(&mut o, &d, 12.0).expect("attempt in the second hold");
        assert!((t - 3.3).abs() <= 0.1, "attempt at {t}");
        assert!(o.timer_s[2].abs() < 1e-3, "timer {} at the end of the hold", o.timer_s[2]);
    }

    /// Reports offence 2 (hold 12) with `gaps` idle seconds between holds, from timer `t0`; per report the seconds after it
    /// at which an attempt ran (the timer fell to 0 inside the hold), or None.
    fn attempts_per_report(t0: f32, gaps: &[f32], reports: usize) -> Vec<Option<f32>> {
        let d = spec_defs();
        let mut o = offences_drawing(0.3);
        o.timer_s[2] = t0;
        let mut ev = Vec::new();
        let mut out = Vec::new();
        for r in 0..reports {
            let mut at = None;
            for f in 0..(12.0 / TIMER_DT).round() as u32 {
                let before = o.timer_s[2];
                o.step(&d, &timer_input((f == 0).then_some(12.0)), &mut ev);
                if at.is_none() && before > 0.0 && o.timer_s[2] == 0.0 {
                    at = Some((f + 1) as f32 * TIMER_DT);
                }
            }
            out.push(at);
            idle(&mut o, &d, gaps[r % gaps.len()]);
        }
        out
    }

    #[test]
    // FINE-59 row (3): start timer 14.45 (the spec t0 2.58 fixes the first attempt at 0.55 s, the fit start value of the capture), gaps 1, 2, 1, 3 s: attempts 0.55 s after report 1, 3.14 s after reports 3, 5, 7, 9, 11, none at 2, 4, 6, 8
    fn gap_pattern_one_two_one_three_attempts_on_every_second_report() {
        let a = attempts_per_report(14.45, &[1.0, 2.0, 1.0, 3.0], 11);
        for (r, got) in a.iter().enumerate() {
            let want = match r + 1 {
                1 => Some(0.55),
                n if n % 2 == 1 => Some(3.14),
                _ => None,
            };
            match (got, want) {
                (Some(g), Some(w)) => assert!((g - w).abs() <= 0.17, "report {}: attempt at {g}, want {w}", r + 1),
                (None, None) => {}
                _ => panic!("report {}: got {got:?}, want {want:?}", r + 1),
            }
        }
    }

    #[test]
    // FINE-59 row (4): fresh timer 0, a constant 3.0 s gap: an attempt 3.34 s after every second report
    fn a_three_second_gap_attempts_on_every_second_report() {
        let a = attempts_per_report(0.0, &[3.0], 10);
        for (r, got) in a.iter().enumerate() {
            if r % 2 == 1 {
                let g = got.unwrap_or_else(|| panic!("report {}: no attempt", r + 1));
                assert!((g - 3.34).abs() <= 0.17, "report {}: attempt at {g}", r + 1);
            }
        }
    }

    #[test]
    // FINE-56 b.3 row (d): 150 s inactive from t = 12 drains to 0 (never below), then no attempt within a 12 s hold
    fn a_long_pause_drains_the_timer_to_zero() {
        let d = spec_defs();
        let mut o = offences_drawing(0.3);
        run_hold(&mut o, &d, 12.0);
        idle(&mut o, &d, 150.0);
        assert!(o.timer_s[2].abs() < 1e-3, "t0 = {}", o.timer_s[2]);
        assert_eq!(run_hold(&mut o, &d, 12.0), None);
        assert!(o.issued.is_empty());
    }

    #[test]
    // FINE-56 b.3 row (e): a report held 12 s from t = 0 makes no attempt and ends with t = 12
    fn a_first_hold_ends_with_the_timer_at_twelve() {
        let d = spec_defs();
        let mut o = offences_drawing(0.3);
        assert_eq!(run_hold(&mut o, &d, 12.0), None);
        assert!(o.issued.is_empty());
        assert!((o.timer_s[2] - 12.0).abs() < 0.05, "t = {}", o.timer_s[2]);
        idle(&mut o, &d, 10.0);
        assert!((o.timer_s[2] - 11.0).abs() < 0.06, "drains 0.1 per second, not cleared: {}", o.timer_s[2]);
    }

    #[test]
    // tolls-enforcement-complete O4, A3
    fn no_overspeed_multiplier_under_one_step_and_a_cap_above() {
        let d = spec_defs();
        assert_eq!(fine_amount(&d, OffenceKind::Speeding, 0, false, 2.7), 40);
        assert_eq!(fine_amount(&d, OffenceKind::Speeding, 0, false, 60.0), 500, "40 * 12.5");
        assert_eq!(fine_amount(&d, OffenceKind::RedLight, 0, false, 60.0), 140);
    }

    #[test]
    fn a_one_shot_attempts_once_per_crossing() {
        let mut d = defs();
        sure(&mut d);
        let mut o = Offences::default();
        let red = RulesInput { dt: 0.016, crossed_red: true, ..Default::default() };
        run(&mut o, &d, red, 5);
        assert_eq!(o.issued.len(), 1);
        run(&mut o, &d, RulesInput { dt: 0.016, ..Default::default() }, 1);
        run(&mut o, &d, red, 1);
        assert_eq!(o.issued.len(), 2);
        run(&mut o, &d, RulesInput { dt: 0.016, ..Default::default() }, 1);
        run(&mut o, &d, RulesInput { autopilot: true, ..red }, 1);
        assert_eq!(o.issued.len(), 2);
    }

    #[test]
    // tolls-enforcement-complete O2, O11
    fn the_timer_fills_to_the_delay_and_drains_ten_times_slower() {
        let mut d = defs();
        sure(&mut d);
        let night = RulesInput { dt: 1.0, lights_required: true, speed_mps: 10.0, ..Default::default() };
        let day = RulesInput { lights_required: false, ..night };
        let mut o = Offences::default();
        run(&mut o, &d, night, 69);
        assert!(o.issued.is_empty());
        run(&mut o, &d, day, 1); // 69 s - 0.1 s
        run(&mut o, &d, night, 1);
        assert!(o.issued.is_empty(), "68.9 + 1 is still under 70");
        run(&mut o, &d, night, 1);
        assert_eq!(o.issued.len(), 1);
    }

    #[test]
    // tolls-enforcement-complete O9
    fn speed_thresholds_of_the_detections() {
        assert!((speeding_threshold(10.0) - 12.2352).abs() < 1e-4, "5 mph over at low limits");
        assert!((speeding_threshold(30.0) - 33.0).abs() < 1e-4, "10 % over at high limits");
        let mut d = defs();
        sure(&mut d);
        let slow = RulesInput { dt: 100.0, lights_required: true, wrong_way: true, speed_mps: 4.0, ..Default::default() };
        let mut o = Offences::default();
        run(&mut o, &d, slow, 3);
        assert!(o.issued.is_empty(), "under 15 km/h and 20 km/h");
    }

    #[test]
    // tolls-enforcement-complete O3, O2
    fn police_use_the_shorter_delay_and_then_cool_down() {
        let d = defs();
        let cop = RulesInput { dt: 1.0, speed_mps: 30.0, speed_limit_mps: 25.0, police_listed: true, police_near_attempt: true, ..Default::default() };
        let mut o = Offences::default();
        let mut ev = Vec::new();
        let mut first = None;
        for t in 1..=200 {
            let before = o.issued.len();
            o.step(&d, &cop, &mut ev);
            if o.issued.len() > before {
                if let Some(f) = first {
                    assert!(t - f >= 25, "second fine {} s after the first", t - f);
                    break;
                }
                first = Some(t);
                assert!(t % 3 == 0);
            }
        }
        assert!(first.is_some());
    }

    #[test]
    // tolls-enforcement-complete O1
    fn the_fines_setting_and_special_transport_refuse_fines() {
        let mut d = spec_defs();
        sure(&mut d);
        let red = RulesInput { dt: 0.016, crossed_red: true, ..Default::default() };
        let (mut a, mut b, mut c) = (Offences::default(), Offences::default(), Offences::default());
        run(&mut a, &d, RulesInput { fines_off: true, ..red }, 5);
        run(&mut b, &d, RulesInput { special_transport: true, ..red }, 5);
        run(&mut c, &d, red, 5);
        assert!(a.issued.is_empty() && b.issued.is_empty() && !c.issued.is_empty());
    }

    #[test]
    // tolls-enforcement-complete O3
    fn speeding_without_police_is_never_fined() {
        let d = defs();
        let mut o = Offences::default();
        run(&mut o, &d, RulesInput { dt: 1.0, speed_mps: 40.0, speed_limit_mps: 25.0, ..Default::default() }, 1000);
        assert!(o.issued.is_empty());
    }

    #[test]
    // tolls-enforcement-complete O7
    fn crash_faults_the_faster_side_and_remembers_the_vehicle() {
        let mut o = Offences::default();
        let c = |vehicle, other: f32, mine: f32, theirs: f32| CarContact { vehicle, other_speed_mps: other, truck_toward_mps: mine, other_toward_mps: theirs };
        assert!(o.crash(c(1, 0.0, 3.0, 0.0), 3.0), "a standing car");
        assert!(!o.crash(c(1, 0.0, 3.0, 0.0), 3.0), "same car again");
        assert!(!o.crash(c(2, 20.0, 1.0, 10.0), 3.0), "it drove into us");
        assert!(o.crash(c(3, 5.0, 8.0, 2.0), 8.0), "we drove into it");
        assert!(!o.crash(c(4, 0.0, 0.5, 0.0), 0.5), "truck under 1 m/s");
    }

    /// The 14 stock `fine_amounts` (tolls-enforcement-complete.md O4 [data]).
    fn stock_defs() -> RulesDefs {
        let mut d = spec_defs();
        d.police.fine_amounts = [900.0, 500.0, 250.0, 200.0, 250.0, 700.0, 200.0, 700.0, 1500.0, 3000.0, 0.0, 0.0, 500.0, 1500.0].to_vec();
        d
    }

    /// Vectors generated from the O4 formula in whole-number math (percent and ceil on integers), levels
    /// 0 to 15, police 0/1, every id; no oracle file is copied.
    #[test]
    // tolls-enforcement-complete O4, O18
    fn integer_cents_hold_on_the_whole_grid_without_overspeed() {
        let d = stock_defs();
        let amounts = [900i64, 500, 250, 200, 250, 700, 200, 700, 1500, 3000, 0, 0, 500, 1500];
        for (i, kind) in KINDS.iter().enumerate() {
            for level in 0..16u32 {
                for police in [false, true] {
                    let k = (20 + 8 * i64::from(level)).min(100);
                    let p = if police { 2 } else { 1 };
                    let cents = amounts[i] * k * p; // hundredths of a dollar
                    let want = (cents + 1999) / 2000 * 20;
                    assert_eq!(fine_amount(&d, *kind, level, police, 0.0), want, "id {i} level {level} police {police}");
                }
            }
        }
    }

    /// Stock table rows quoted in the spec (O4 base fines), and the row binary doubles got wrong.
    #[test]
    // tolls-enforcement-complete O4, O18
    fn spec_table_rows_and_the_float_trap() {
        let d = stock_defs();
        let row = |kind, no: [i64; 4], po: [i64; 4]| {
            for (n, level) in [0u32, 1, 8, 10].into_iter().enumerate() {
                assert_eq!(fine_amount(&d, kind, level, false, 0.0), no[n]);
                assert_eq!(fine_amount(&d, kind, level, true, 0.0), po[n]);
            }
        };
        row(OffenceKind::CarCrash, [180, 260, 760, 900], [360, 520, 1520, 1800]);
        row(OffenceKind::SpeedingCamera, [40, 60, 180, 200], [80, 120, 340, 400]);
        row(OffenceKind::IllegalTrailerAtScale, [300, 420, 1260, 1500], [600, 840, 2520, 3000]);
        row(OffenceKind::SkippedInspection, [600, 840, 2520, 3000], [1200, 1680, 5040, 6000]);
        assert_eq!(fine_amount(&d, OffenceKind::IllegalBorder, 5, true, 0.0), 0);
        // id 13, level 8, police near: doubles give 2540, stock 2520.
        let float = ((1500.0f64 * (0.2f64 + 0.08 * 8.0) * 2.0) / 20.0).ceil() * 20.0;
        assert_eq!(float, 2540.0, "the trap is real");
        assert_eq!(fine_amount(&d, OffenceKind::IllegalTrailerAtScale, 8, true, 0.0), 2520);
    }

    /// A3: level 6, no police, camera 3.0 m/s -> 280, 4.92 -> 420, 11.11 and above -> 1700 (cap).
    #[test]
    // tolls-enforcement-complete A3, O4
    fn overspeed_anchors_at_level_six() {
        let d = stock_defs();
        assert_eq!(fine_amount(&d, OffenceKind::SpeedingCamera, 6, false, 3.0), 280);
        assert_eq!(fine_amount(&d, OffenceKind::SpeedingCamera, 6, false, 4.92), 420);
        assert_eq!(fine_amount(&d, OffenceKind::SpeedingCamera, 6, false, 11.11), 1700);
        assert_eq!(fine_amount(&d, OffenceKind::SpeedingCamera, 6, false, 50.0), 1700);
    }

    /// O4a worked case: id 6, level 18, o = 8.888647: a = 1500.0019 rounds up to 1520, not 1500.
    #[test]
    // tolls-enforcement-complete O4a
    fn power_fine_case_rounds_up_to_the_next_step() {
        let d = stock_defs();
        assert_eq!(fine_amount(&d, OffenceKind::Speeding, 18, false, 8.888647), 1520);
        assert_eq!(crate::fines_rules::fine_amount(6, 18, false, 8.888647), 1520);
    }

    /// The oracle table of RUN RD-FINE-F32 (19,584 rows: inputs in the .tsv, the paid amount in the .log).
    /// It stays outside the public repo: the test skips when the files are absent. `OTS_RD_FINE_F32` names the .tsv.
    #[test]
    // tolls-enforcement-complete O4a
    fn oracle_table_f32_matches_every_row() {
        let tsv = std::env::var("OTS_RD_FINE_F32").unwrap_or_else(|_| "A:/dev/wts-re/oracle/proof/rd-fines-f32.tsv".into());
        let (Ok(rows), Ok(log)) = (std::fs::read_to_string(&tsv), std::fs::read_to_string(format!("{tsv}.log"))) else {
            eprintln!("skipped: {tsv} not present");
            return;
        };
        let amounts: std::collections::HashMap<usize, i64> = log
            .lines()
            .filter_map(|l| {
                let n: usize = l.strip_prefix("case ")?.split(':').next()?.parse().ok()?;
                let v: i64 = l.rsplit("r8=").next()?.trim().parse().ok()?;
                Some((n, v))
            })
            .collect();
        let d = stock_defs();
        let mut checked = 0;
        for (n, line) in rows.lines().skip(1).enumerate() {
            let f: Vec<&str> = line.split('\t').collect();
            let (id, level, near): (usize, u32, bool) = (f[0].parse().unwrap(), f[1].parse().unwrap(), f[2] == "1");
            let o: f32 = f[3].parse().unwrap();
            let want = amounts.get(&n).copied().unwrap_or_else(|| panic!("no log line for case {n}"));
            assert_eq!(fine_amount(&d, KINDS[id], level, near, o), want, "case {n}: id {id} level {level} near {near} o {o}");
            assert_eq!(crate::fines_rules::fine_amount(id, level, near, o), want, "rules case {n}");
            checked += 1;
        }
        assert_eq!(checked, 19584);
    }

    #[test]
    // rules-complete FINE-45: the timer early check follows the police list, the attempt follows the near value
    fn fine_45_timer_uses_list_attempt_uses_region() {
        let mut d = defs();
        d.police.offence_probability = vec![0.0; COUNT];
        d.police.offence_police_probability = vec![1.0; COUNT];
        // listed but not near at the attempt: the early timer opens the attempt, the police probability does not apply
        let mut o = Offences::default();
        let mut ev = Vec::new();
        let i = RulesInput { dt: 1.0, speed_mps: 30.0, speed_limit_mps: 25.0, police_listed: true, police_near_attempt: false, ..Default::default() };
        for _ in 0..200 {
            o.step(&d, &i, &mut ev);
        }
        assert!(o.issued.is_empty(), "attempt not near: no police probability");
        // near at the attempt but list empty: the timer takes the long delay, so no early attempt
        let mut o = Offences::default();
        let i = RulesInput { police_listed: false, police_near_attempt: true, ..i };
        o.step(&d, &RulesInput { dt: d.police.offence_police_check_delay[6].max(0.5) + 0.1, ..i }, &mut ev);
        assert!(o.issued.is_empty(), "list empty: the early delay does not apply");
        // both set (the stub): fined
        let mut o = Offences::default();
        let mut i = i;
        i.set_police_listed(true);
        for _ in 0..200 {
            o.step(&d, &i, &mut ev);
        }
        assert!(!o.issued.is_empty());
    }

    #[test]
    // rules-complete FINE-46: the cooldown drops after the loop, unclamped, and never gates an immediate attempt
    fn fine_46_cooldown_after_loop() {
        let mut d = defs();
        sure(&mut d);
        let mut o = Offences::default();
        let mut ev = Vec::new();
        o.police_cooldown_s = 0.3;
        o.step(&d, &RulesInput { dt: 1.0, ..Default::default() }, &mut ev);
        assert!((o.police_cooldown_s - -0.7).abs() < 1e-6, "unclamped, got {}", o.police_cooldown_s);
        // a camera report during the cooldown is still fined
        let mut o = Offences::default();
        o.police_cooldown_s = 20.0;
        let reported: Reports = Some(Report { offence: 3, hold_s: 0.0, latched: None }).into();
        o.step(&d, &RulesInput { dt: 0.016, speed_mps: 30.0, speed_limit_mps: 25.0, reported, ..Default::default() }, &mut ev);
        assert_eq!(o.issued.len(), 1);
    }

    #[test]
    // A10-NITS: two reports of one offence in one frame advance its timer once
    fn two_reports_one_frame_tick_the_timer_once() {
        let mut d = defs();
        d.police.offence_probability = vec![0.0; COUNT];
        d.police.offence_police_probability = vec![0.0; COUNT];
        d.police.offence_check_delay = vec![1000.0; COUNT];
        let mut o = Offences::default();
        let mut ev = Vec::new();
        let mut reported = Reports::default();
        reported.push(Report { offence: 1, hold_s: 5.0, latched: None });
        reported.push(Report { offence: 1, hold_s: 5.0, latched: None });
        o.step(&d, &RulesInput { dt: 1.0, reported, ..Default::default() }, &mut ev);
        assert!((o.timer_s[1] - 1.0).abs() < 1e-6, "got {}", o.timer_s[1]);
    }

    /// rules-complete.md 6.2 CHK-FINE-02 reader 2026-12-12 [code], 13c stock passes [measured]: level 6, truck limit 55 mph,
    /// camera N = 96 km/h. The camera's N only decides firing; the amount is `v - L` at that frame.
    fn camera_pass(v: f32, limit: f32) -> Vec<(OffenceKind, i64)> {
        let mut d = spec_defs();
        sure(&mut d);
        let mut o = Offences::default();
        let mut ev = Vec::new();
        let fires = crate::enforcement::speed_over(96.0, v);
        let report = fires.then_some(Report { offence: 3, hold_s: 0.0, latched: None });
        o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: v, speed_limit_mps: limit, reported: report.into(), ..Default::default() }, &mut ev);
        o.issued
    }

    #[test]
    // rules-complete 6.2 CHK-FINE-02 b.9
    fn camera_amount_uses_the_current_truck_limit_three_stock_passes() {
        let l = 24.5872;
        assert!(camera_pass(25.87, l).is_empty(), "93.1 km/h is under N = 96: no fire");
        assert_eq!(camera_pass(27.32, l), vec![(OffenceKind::SpeedingCamera, 140)]);
        assert_eq!(camera_pass(30.58, l), vec![(OffenceKind::SpeedingCamera, 540)]);
    }

    #[test]
    // CAM-N96-STOCK [measured] stock-refs C-N96-L0: level 0, L = 55 mph, 27.02 m/s at the N = 96 camera: fine 40 (bank 379,954 -> 379,914)
    fn cam_n96_level0_fine_40() {
        let mut d = spec_defs();
        sure(&mut d);
        let mut o = Offences::default();
        let mut ev = Vec::new();
        let l = 24.5872;
        assert!(crate::enforcement::speed_over(96.0, 27.02));
        let report = Some(Report { offence: 3, hold_s: 0.0, latched: None });
        o.step(&d, &RulesInput { dt: 0.016, player_level: 0, speed_mps: 27.02, speed_limit_mps: l, reported: report.into(), ..Default::default() }, &mut ev);
        assert_eq!(o.issued, vec![(OffenceKind::SpeedingCamera, 40)]);
        // The two level 6 rows of the same capture set.
        assert_eq!(camera_pass(27.32, l), vec![(OffenceKind::SpeedingCamera, 140)]);
        assert_eq!(camera_pass(30.58, l), vec![(OffenceKind::SpeedingCamera, 540)]);
    }

    #[test]
    // FINE-POLICE-ROWS, FINE-50 / FINE-54 [measured]: a parked police car is listed (region byte 0) but not near for the attempt
    fn parked_car_rows_wrong_way_180_no_speeding_fine_camera_140() {
        use crate::input::ListedPolice;
        let mut parked = RulesInput::default();
        parked.set_police(&[ListedPolice::parked()], Some(1));
        assert!(parked.police_listed && !parked.police_near_attempt);
        let held = |offence: u8, hold_s: f32| RulesInput { dt: 1.0, player_level: 6, reported: Some(Report { offence, hold_s, latched: None }).into(), police_listed: true, police_near_attempt: parked.police_near_attempt, ..Default::default() };
        // F-WRONGWAY-5S: wrong way at level 6 is 180 on every fine, never 360
        let mut d = spec_defs();
        sure(&mut d);
        let mut o = Offences::default();
        let mut ev = Vec::new();
        for _ in 0..60 {
            o.step(&d, &held(2, 12.0), &mut ev);
        }
        assert!(!o.issued.is_empty());
        assert!(o.issued.iter().all(|f| *f == (OffenceKind::WrongWay, 180)), "{:?}", o.issued);
        // F-SPEED6-PARKED: speeding held beside a parked car: no fine (normal chance 0; the police chance needs "near")
        let mut d = spec_defs();
        d.police.offence_probability = vec![0.0; COUNT];
        d.police.offence_police_probability = vec![0.9; COUNT];
        let mut o = Offences::default();
        for _ in 0..60 {
            o.step(&d, &held(6, 12.0), &mut ev);
        }
        assert!(o.issued.is_empty(), "{:?}", o.issued);
        // F-POLICE-NEAR-NEG: camera 3 at level 6 beside a parked car: 140, never 280
        assert_eq!(fine_amount(&d, OffenceKind::SpeedingCamera, 6, parked.police_near_attempt, 0.0), 140);
        let mut sure_d = spec_defs();
        sure(&mut sure_d);
        let mut o = Offences::default();
        for _ in 0..32 {
            o.step(&sure_d, &held(3, 0.0), &mut ev);
        }
        assert!(!o.issued.is_empty() && o.issued.iter().all(|f| *f == (OffenceKind::SpeedingCamera, 140)), "{:?}", o.issued);
    }

    #[test]
    // A12-FIX FINE-47: a latched report is fined with the speed and L of its entry, not the sending frame's
    fn latched_report_amount_uses_the_entry_overspeed() {
        let mut d = spec_defs();
        sure(&mut d);
        let l = 24.5872;
        let fine = |latched| {
            let mut o = Offences::default();
            let mut ev = Vec::new();
            let rep = Some(Report { offence: 3, hold_s: 0.0, latched });
            o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: 27.32, speed_limit_mps: l, reported: rep.into(), ..Default::default() }, &mut ev);
            o.issued
        };
        assert_eq!(fine(None), vec![(OffenceKind::SpeedingCamera, 140)]);
        assert_eq!(fine(Some(30.58 - l)), vec![(OffenceKind::SpeedingCamera, 540)], "as at the entry frame");
    }

    #[test]
    // rules-complete 6.2 CHK-FINE-02 b.8 b.9: stored overspeed only when L <= 0
    fn stored_overspeed_is_used_only_without_a_truck_limit() {
        let mut d = spec_defs();
        sure(&mut d);
        d.police.offence_probability[6] = 0.0;
        let mut o = Offences::default();
        let mut ev = Vec::new();
        // The speeding detection stores 30.58 - 24.5872 (no fine: offence 6 never fires without police here).
        o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: 30.58, speed_limit_mps: 24.5872, ..Default::default() }, &mut ev);
        let rep = Some(Report { offence: 3, hold_s: 0.0, latched: None });
        o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: 0.0, speed_limit_mps: 0.0, reported: rep.into(), ..Default::default() }, &mut ev);
        assert_eq!(o.issued, vec![(OffenceKind::SpeedingCamera, 540)], "L <= 0: stale stored overspeed");
        o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: 0.0, speed_limit_mps: 24.5872, reported: rep.into(), ..Default::default() }, &mut ev);
        assert_eq!(o.issued[1], (OffenceKind::SpeedingCamera, 140), "L > 0: recomputed, stored ignored");
    }
}
