//! Crash fault (owner 2026-12-10): on every player-AI contact decide who caused it from the contact record,
//! log the rule that decided, and apply the consequence options. Stock assigns no fault (plan §1 #4): the
//! player pays for every contact. This is new design, not a stock rule; stock fine and damage amounts come
//! from the stock rules (wts-rules / wts-drive) and are passed in, never computed here.
//!
//! Rules, first match wins (each is a `FaultRule`):
//! 1. Red-light runner entered on red -> runner at fault.
//! 2. Failed to yield: entered a conflict zone without priority or an accepted gap while the other had
//!    priority -> that vehicle at fault.
//! 3. Lane change / merge into an occupied gap: the vehicle that changed lane within the last few seconds
//!    and whose new gap was unsafe -> at fault.
//! 4. Rear-end: same lane, the follower hit the leader's rear -> follower at fault, unless the leader cut in
//!    within the last few seconds (rule 3 already caught it) or reversed.
//! 5. Otherwise Unknown (stock consequence).
//!
//! WORKER: fault. Keep these signatures; add private helpers and tests freely.

use serde::{Deserialize, Serialize};

use crate::core::{LaneId, Signal, VehClass, VehId};

/// State of one party at the moment of contact (filled by sim from the fleet and its own logs).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Party {
    pub id: VehId,
    pub player: bool,
    pub class: VehClass,
    pub lane: LaneId,
    pub s: f32,
    pub v: f32,
    pub a: f32,
    pub length: f32,
    pub signal: Signal,
    /// Seconds since this vehicle's last lane change or merge (large if none).
    pub since_lc: f32,
    /// Lane it came from in that change (NONE if none).
    pub lc_from: LaneId,
    /// Bumper gap (m) it accepted behind itself when it changed lane (INFINITY if none).
    pub lc_rear_gap: f32,
    /// Entered the conflict zone where the contact happened on red.
    pub ran_red: bool,
    /// Entered the conflict zone without priority and without an accepted gap.
    pub failed_yield: bool,
    /// Had priority at the conflict zone (major road, green, or first at an all-way stop).
    pub had_priority: bool,
    /// The last lane change was a merge (ramp, lane drop), not a free-lane change. Default false.
    pub merged: bool,
}

/// One contact. `zone` is the conflict zone if it happened inside a junction (NONE otherwise).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Contact {
    pub t: f32,
    pub a: Party,
    pub b: Party,
    pub zone: u32,
    /// Closing speed at contact (m/s).
    pub closing_v: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultRule {
    RedLight,
    FailedToYield,
    UnsafeLaneChange,
    UnsafeMerge,
    RearEnd,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtFault {
    A,
    B,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Verdict {
    pub at_fault: AtFault,
    pub rule: FaultRule,
}

/// Who pays for the player's damage when the AI is at fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Insurance {
    /// The other driver's insurance pays all of it.
    #[default]
    Full,
    /// The player pays `partial_share` of it.
    Partial,
    /// Stock: the player pays everything, fault or not.
    Stock,
}

/// Fault and consequence options (data, mod-overridable). WORKER: every threshold here, cited or marked
/// as chosen.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct FaultParams {
    /// Assign fault at all (false = stock behaviour: no fault, player pays).
    pub enabled: bool,
    pub insurance: Insurance,
    /// Player's share of damage cost under `Partial`.
    pub partial_share: f32,
    /// Waive the stock fine when the AI is at fault.
    pub waive_fine: bool,
    /// A lane change counts as recent (rule 3) when it ended this many seconds ago or less.
    /// Chosen: about the time a following driver needs to perceive the new gap and react.
    pub lc_recent_s: f32,
    /// Unsafe rear gap after a lane change: below this headway (s) x the changer's speed. Chosen 0.5 s:
    /// a gap under half a second cannot be braked into (well under the usual two-second following rule).
    pub lc_gap_headway: f32,
    /// Unsafe rear gap floor (m), about the jam distance s0. Chosen.
    pub lc_gap_min: f32,
    /// Rear-end geometry tolerance (m): the follower's front counts as at the leader's rear within this.
    /// Chosen: slack of the contact record.
    pub rear_tol: f32,
    /// A leader slower than this (m/s, negative) is reversing: no rear-end fault. Chosen.
    pub reverse_v: f32,
}

impl Default for FaultParams {
    fn default() -> Self {
        Self {
            enabled: true,
            insurance: Insurance::Full,
            partial_share: 0.5,
            waive_fine: true,
            lc_recent_s: 3.0,
            lc_gap_headway: 0.5,
            lc_gap_min: 2.0,
            rear_tol: 1.0,
            reverse_v: -0.5,
        }
    }
}

/// Common traffic-law principles only (red-light violation, failure to yield, unsafe lane change or merge,
/// following too closely: the rear driver is presumed at fault); no jurisdiction-specific text.
pub fn decide(cfg: &FaultParams, c: &Contact) -> Verdict {
    let unknown = Verdict { at_fault: AtFault::Unknown, rule: FaultRule::Unknown };
    if !cfg.enabled {
        return unknown;
    }
    let (a, b) = (&c.a, &c.b);
    let win = |at: AtFault, rule| Verdict { at_fault: at, rule };

    // 1. Red light: exactly one party entered on red.
    if a.ran_red != b.ran_red {
        return win(if a.ran_red { AtFault::A } else { AtFault::B }, FaultRule::RedLight);
    }
    // 2. Failed to yield: exactly one failed, and the other had priority.
    let ya = a.failed_yield && b.had_priority && !a.had_priority;
    let yb = b.failed_yield && a.had_priority && !b.had_priority;
    if ya != yb {
        return win(if ya { AtFault::A } else { AtFault::B }, FaultRule::FailedToYield);
    }
    // 3. Unsafe lane change or merge: exactly one changed recently into an unsafe rear gap.
    let ua = unsafe_change(cfg, a);
    let ub = unsafe_change(cfg, b);
    if ua != ub {
        let (who, p) = if ua { (AtFault::A, a) } else { (AtFault::B, b) };
        let rule = if p.merged { FaultRule::UnsafeMerge } else { FaultRule::UnsafeLaneChange };
        return win(who, rule);
    }
    // 4. Rear-end: same lane, the follower's front is at the leader's rear.
    if a.lane == b.lane {
        let (f, l, who) = if a.s < b.s { (a, b, AtFault::A) } else { (b, a, AtFault::B) };
        let at_rear = f.s >= l.s - l.length - cfg.rear_tol && f.s <= l.s + cfg.rear_tol;
        if at_rear && l.v >= cfg.reverse_v {
            return win(who, FaultRule::RearEnd);
        }
    }
    // 5. Otherwise unknown.
    unknown
}

fn unsafe_change(cfg: &FaultParams, p: &Party) -> bool {
    p.lc_from != crate::core::NONE
        && p.since_lc <= cfg.lc_recent_s
        && p.lc_rear_gap < (p.v.max(0.0) * cfg.lc_gap_headway).max(cfg.lc_gap_min)
}

/// What the player is charged for one contact, given the stock fine and damage cost (game currency).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Charge {
    pub fine: f32,
    pub damage: f32,
}

/// `player_is_a`: whether party A of the verdict is the player. Player at fault or Unknown -> stock charge.
pub fn charge(cfg: &FaultParams, v: &Verdict, player_is_a: bool, stock_fine: f32, stock_damage: f32) -> Charge {
    let ai_at_fault = match v.at_fault {
        AtFault::Unknown => false,
        AtFault::A => !player_is_a,
        AtFault::B => player_is_a,
    };
    if !cfg.enabled || !ai_at_fault {
        return Charge { fine: stock_fine, damage: stock_damage };
    }
    let damage = match cfg.insurance {
        Insurance::Full => 0.0,
        Insurance::Partial => stock_damage * cfg.partial_share.clamp(0.0, 1.0),
        Insurance::Stock => stock_damage,
    };
    Charge { fine: if cfg.waive_fine { 0.0 } else { stock_fine }, damage }
}

/// Fixed-capacity log of contacts and verdicts for tests and the harness (no allocation after new).
#[derive(Clone, Debug)]
pub struct FaultLog {
    pub items: Vec<(Contact, Verdict)>,
    pub len: usize,
}

impl FaultLog {
    pub fn with_capacity(n: usize) -> Self {
        Self { items: vec![(Contact::default(), Verdict { at_fault: AtFault::Unknown, rule: FaultRule::Unknown }); n], len: 0 }
    }
    pub fn push(&mut self, c: Contact, v: Verdict) {
        if self.len < self.items.len() {
            self.items[self.len] = (c, v);
            self.len += 1;
        }
    }
    pub fn entries(&self) -> &[(Contact, Verdict)] {
        &self.items[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::NONE;

    fn party(player: bool, lane: u32, s: f32, v: f32) -> Party {
        Party {
            player,
            lane,
            s,
            v,
            length: 5.0,
            since_lc: 100.0,
            lc_from: NONE,
            lc_rear_gap: f32::INFINITY,
            ..Party::default()
        }
    }
    fn contact(a: Party, b: Party) -> Contact {
        Contact { a, b, closing_v: 5.0, ..Contact::default() }
    }

    #[test]
    fn cut_in_then_brake_is_ai_unsafe_lane_change() {
        let truck = party(true, 1, 100.0, 25.0);
        let mut ai = party(false, 1, 106.0, 10.0); // ahead, braked hard
        ai.since_lc = 1.5;
        ai.lc_from = 0;
        ai.lc_rear_gap = 3.0; // 3 m at 10 m/s: below 0.5 s x 10 = 5 m
        let v = decide(&FaultParams::default(), &contact(truck, ai));
        assert_eq!(v, Verdict { at_fault: AtFault::B, rule: FaultRule::UnsafeLaneChange });
        ai.merged = true;
        let v = decide(&FaultParams::default(), &contact(truck, ai));
        assert_eq!(v.rule, FaultRule::UnsafeMerge);
    }

    #[test]
    fn safe_or_old_lane_change_is_not_unsafe() {
        let truck = party(true, 1, 100.0, 25.0);
        let mut ai = party(false, 1, 106.0, 10.0);
        ai.lc_from = 0;
        ai.since_lc = 1.0;
        ai.lc_rear_gap = 30.0; // safe gap, then braked: truck is the follower
        let v = decide(&FaultParams::default(), &contact(truck, ai));
        assert_eq!((v.at_fault, v.rule), (AtFault::A, FaultRule::RearEnd));
        ai.lc_rear_gap = 1.0;
        ai.since_lc = 10.0; // too long ago
        let v = decide(&FaultParams::default(), &contact(truck, ai));
        assert_eq!(v.rule, FaultRule::RearEnd);
    }

    #[test]
    fn ai_rear_ends_truck() {
        let ai = party(false, 1, 99.0, 20.0);
        let truck = party(true, 1, 105.0, 15.0);
        let v = decide(&FaultParams::default(), &contact(ai, truck));
        assert_eq!(v, Verdict { at_fault: AtFault::A, rule: FaultRule::RearEnd });
    }

    #[test]
    fn player_rear_ends_cruising_ai() {
        let truck = party(true, 1, 99.0, 25.0);
        let ai = party(false, 1, 105.0, 20.0);
        let v = decide(&FaultParams::default(), &contact(ai, truck));
        assert_eq!(v, Verdict { at_fault: AtFault::B, rule: FaultRule::RearEnd });
    }

    #[test]
    fn reversing_leader_or_bad_geometry_is_unknown() {
        let f = party(false, 1, 99.0, 5.0);
        let mut l = party(true, 1, 105.0, -3.0);
        assert_eq!(decide(&FaultParams::default(), &contact(f, l)).rule, FaultRule::Unknown);
        l.v = 5.0;
        l.s = 200.0; // not at the rear
        assert_eq!(decide(&FaultParams::default(), &contact(f, l)).at_fault, AtFault::Unknown);
    }

    #[test]
    fn red_light_and_yield() {
        let truck = party(true, 1, 100.0, 15.0);
        let mut ai = party(false, 2, 100.0, 15.0);
        ai.ran_red = true;
        let v = decide(&FaultParams::default(), &contact(truck, ai));
        assert_eq!((v.at_fault, v.rule), (AtFault::B, FaultRule::RedLight));
        let mut t2 = truck;
        t2.ran_red = true; // both on red: rule 1 does not decide
        assert_eq!(decide(&FaultParams::default(), &contact(t2, ai)).rule, FaultRule::Unknown);

        let mut ai = party(false, 2, 100.0, 8.0);
        ai.failed_yield = true;
        let mut truck = truck;
        truck.had_priority = true;
        let v = decide(&FaultParams::default(), &contact(ai, truck));
        assert_eq!((v.at_fault, v.rule), (AtFault::A, FaultRule::FailedToYield));
        truck.had_priority = false; // nobody had priority: unknown
        assert_eq!(decide(&FaultParams::default(), &contact(ai, truck)).rule, FaultRule::Unknown);
    }

    #[test]
    fn rule_order_red_beats_lane_change() {
        let mut truck = party(true, 1, 100.0, 15.0);
        truck.ran_red = true;
        let mut ai = party(false, 1, 106.0, 10.0);
        ai.lc_from = 0;
        ai.since_lc = 1.0;
        ai.lc_rear_gap = 1.0;
        let v = decide(&FaultParams::default(), &contact(truck, ai));
        assert_eq!((v.at_fault, v.rule), (AtFault::A, FaultRule::RedLight));
    }

    #[test]
    fn ambiguous_side_contact_is_unknown() {
        let a = party(true, 1, 100.0, 20.0);
        let b = party(false, 2, 101.0, 20.0);
        assert_eq!(decide(&FaultParams::default(), &contact(a, b)).at_fault, AtFault::Unknown);
    }

    #[test]
    fn disabled_is_unknown_and_stock_charge() {
        let cfg = FaultParams { enabled: false, ..FaultParams::default() };
        let ai = party(false, 1, 99.0, 20.0);
        let truck = party(true, 1, 105.0, 15.0);
        assert_eq!(decide(&cfg, &contact(ai, truck)).at_fault, AtFault::Unknown);
        let forced = Verdict { at_fault: AtFault::A, rule: FaultRule::RearEnd };
        assert_eq!(charge(&cfg, &forced, false, 100.0, 1000.0), Charge { fine: 100.0, damage: 1000.0 });
    }

    #[test]
    fn charge_matrix() {
        let ai_a = Verdict { at_fault: AtFault::A, rule: FaultRule::RearEnd };
        let ai_b = Verdict { at_fault: AtFault::B, rule: FaultRule::RearEnd };
        let unk = Verdict { at_fault: AtFault::Unknown, rule: FaultRule::Unknown };
        let stock = Charge { fine: 100.0, damage: 1000.0 };
        for (ins, dmg) in [(Insurance::Full, 0.0), (Insurance::Partial, 250.0), (Insurance::Stock, 1000.0)] {
            let cfg = FaultParams { insurance: ins, partial_share: 0.25, ..FaultParams::default() };
            assert_eq!(charge(&cfg, &ai_a, false, 100.0, 1000.0), Charge { fine: 0.0, damage: dmg });
            assert_eq!(charge(&cfg, &ai_a, true, 100.0, 1000.0), stock);
            assert_eq!(charge(&cfg, &ai_b, true, 100.0, 1000.0), Charge { fine: 0.0, damage: dmg });
            assert_eq!(charge(&cfg, &ai_b, false, 100.0, 1000.0), stock);
            assert_eq!(charge(&cfg, &unk, true, 100.0, 1000.0), stock);
        }
        let cfg = FaultParams { waive_fine: false, ..FaultParams::default() };
        assert_eq!(charge(&cfg, &ai_a, false, 100.0, 1000.0), Charge { fine: 100.0, damage: 0.0 });
    }

    #[test]
    fn log_is_bounded() {
        let mut l = FaultLog::with_capacity(1);
        let v = Verdict { at_fault: AtFault::Unknown, rule: FaultRule::Unknown };
        l.push(Contact::default(), v);
        l.push(Contact::default(), v);
        assert_eq!(l.entries().len(), 1);
    }
}
