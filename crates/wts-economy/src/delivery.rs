//! Delivery result: late and damage deductions, final pay, XP (spec `economy.md` sections 2 and 3).

use crate::defs::EconomyDefs;
use crate::pay::{by_rank, long_distance_step, pay, JobInputs, PayParts, Skills, FRAGILE_ABOVE};

/// Difficulty of the destination spot when the player parked it without auto-park.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parked {
    Easy,
    Medium,
    Hard,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delivered {
    pub job: JobInputs,
    /// Planned distance in km as a float for the XP base (spec 3 step 1).
    pub distance_xp_km: f32,
    /// Game minutes past the deadline, 0 when on time.
    pub minutes_late: f32,
    /// Cargo damage in percent (0..100).
    pub cargo_damage_pct: f32,
    /// Manual parking at the destination; `None` for auto-park or no parking.
    pub parked: Option<Parked>,
    pub double_trailer: bool,
    /// The trailer was parked manually at loading.
    pub parked_at_load: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeliveryResult {
    pub parts: PayParts,
    pub late_deduction: i64,
    pub damage_deduction: i64,
    /// What reaches the bank.
    pub payout: i64,
    pub xp: Xp,
    /// Index into `reward_title[]` / `reward_medal[]` (first damage level not exceeded).
    pub reward: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Xp {
    pub base: i64,
    pub long_distance: i64,
    pub adr: i64,
    pub valuable: i64,
    pub fragile: i64,
    pub urgent: i64,
    pub parking: i64,
    pub late: i64,
    pub damage: i64,
}

impl Xp {
    pub fn sum(&self) -> i64 {
        self.base + self.long_distance + self.adr + self.valuable + self.fragile + self.urgent + self.parking
    }
    /// XP gained: the parts minus the penalties, never below 0 (skills.md B8, economy.md 3 step 11).
    pub fn gained(&self) -> i64 {
        (self.sum() - self.late - self.damage).max(0)
    }
}

/// Cargo damage at or below this counts as none (spec `damage-effects.md` 9).
pub const DAMAGE_NEGLIGIBLE: f32 = 0.01;

pub fn counted_damage(pct: f32) -> f32 {
    if pct <= DAMAGE_NEGLIGIBLE { 0.0 } else { pct }
}

fn late_fraction(d: &EconomyDefs, urgency: u32, minutes_late: f32) -> f32 {
    let max = d.late_delivery_max_overtime.get(urgency as usize).copied().unwrap_or(0.0);
    if minutes_late <= 0.0 || max <= 0.0 {
        return 0.0;
    }
    (minutes_late / max).clamp(0.0, 1.0)
}

pub fn deliver(d: &EconomyDefs, r: &Delivered, level: u32, skills: &Skills) -> DeliveryResult {
    let parts = pay(d, &r.job, level, skills);
    let total = parts.total();
    let t = total as f32;
    let late_deduction = (t * late_fraction(d, r.job.urgency, r.minutes_late)).trunc() as i64;
    let dmg = counted_damage(r.cargo_damage_pct);
    let damage_deduction = if dmg > 0.0 { (dmg * d.cargo_damage_cost_factor * t + dmg * d.cargo_damage_cost + 0.5).floor() as i64 } else { 0 };
    let payout = (total - late_deduction - damage_deduction).max(0);
    let reward = d.reward_damage_level.iter().position(|&l| l > dmg).unwrap_or(d.reward_damage_level.len().saturating_sub(1));
    DeliveryResult { parts, late_deduction, damage_deduction, payout, xp: xp(d, r, skills), reward }
}

pub fn xp(d: &EconomyDefs, r: &Delivered, s: &Skills) -> Xp {
    let job = &r.job;
    let x0 = (d.exp_cargo_delivery * r.distance_xp_km.max(1.0)).ceil();
    let tr = |v: f32| v.trunc() as i64;
    let mut x = Xp { base: x0 as i64, ..Default::default() };
    let j = long_distance_step(d, job.distance_km, s.long_distance);
    if j > 0 {
        x.long_distance = tr(x0 * by_rank(&d.long_distance.xp, j));
    }
    if job.cargo.adr_class != 0 && s.adr != 0 {
        x.adr = tr(x0 * by_rank(&d.adr.xp, 1));
    }
    if job.cargo.valuable && s.valuable > 0 {
        x.valuable = tr(x0 * by_rank(&d.valuable.xp, s.valuable));
    }
    if job.cargo.fragility > FRAGILE_ABOVE && s.fragile > 0 {
        x.fragile = tr(x0 * by_rank(&d.fragile.xp, s.fragile));
    }
    if s.urgent > 0 {
        let u = by_rank(&d.urgent.xp, s.urgent);
        x.urgent = match job.urgency {
            1 => tr(u * (x0 * d.important_job_xp_bonus_coef)),
            2 => tr(u * x0),
            _ => 0,
        };
    }
    if let Some(p) = r.parked {
        let i = p as usize;
        x.parking = if r.double_trailer { d.exp_park_double_bonus[i] } else { d.exp_park_bonus[i] } as i64;
    }
    if r.parked_at_load {
        x.parking += d.exp_park_load_bonus as i64;
    }
    let sum = x.sum() as f32;
    x.late = tr(sum * late_fraction(d, job.urgency, r.minutes_late).min(1.0));
    let dmg = counted_damage(r.cargo_damage_pct);
    if dmg > 0.0 {
        x.damage = (dmg * d.exp_damaged_cargo_factor * sum + dmg * d.exp_damaged_cargo).floor() as i64;
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::defs;
    use crate::pay::{CargoPay, JobKind};

    fn job() -> Delivered {
        Delivered {
            job: JobInputs { kind: JobKind::Quick, units: 16, distance_km: 500, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 0.7, ..Default::default() } },
            distance_xp_km: 500.0,
            minutes_late: 0.0,
            cargo_damage_pct: 0.0,
            parked: None,
            double_trailer: false,
            parked_at_load: false,
        }
    }

    /// Spec 2.2 rule on the 1.4 job without the level bonus: total 4102, 2.5 % damage, deduction 423.
    #[test]
    fn spec_damage_example() {
        let mut r = job();
        r.cargo_damage_pct = 2.5;
        let out = deliver(&defs(), &r, 3, &Skills::default());
        assert_eq!(out.parts.total(), 4102);
        assert_eq!(out.damage_deduction, 423);
        assert_eq!(out.payout, 4102 - 423);
        assert_eq!(out.reward, 1);
    }

    /// Spec `damage-effects.md` 9: 0.01 or less is no damage; the medal is the first level strictly above.
    #[test]
    fn negligible_damage_takes_nothing_and_the_medal_is_the_first_level_above() {
        let d = defs();
        let mut r = job();
        r.cargo_damage_pct = 0.01;
        let out = deliver(&d, &r, 3, &Skills::default());
        assert_eq!((out.damage_deduction, out.xp.damage, out.reward), (0, 0, 0));
        r.cargo_damage_pct = 0.4;
        assert_eq!(deliver(&d, &r, 3, &Skills::default()).reward, 0);
        r.cargo_damage_pct = 0.5;
        assert_eq!(deliver(&d, &r, 3, &Skills::default()).reward, 1);
    }

    #[test]
    fn penalties_above_the_parts_give_zero_xp() {
        let mut r = job();
        r.cargo_damage_pct = 40.0;
        r.distance_xp_km = 1.0;
        let x = xp(&defs(), &r, &Skills::default());
        assert!(x.sum() < x.late + x.damage);
        assert_eq!(x.gained(), 0);
    }

    #[test]
    fn late_takes_a_share_and_full_overtime_takes_all() {
        let d = defs();
        let mut r = job();
        r.minutes_late = 1440.0;
        assert_eq!(deliver(&d, &r, 3, &Skills::default()).late_deduction, 2051);
        r.minutes_late = 9999.0;
        assert_eq!(deliver(&d, &r, 3, &Skills::default()).payout, 0);
    }

    #[test]
    fn xp_parts() {
        let d = defs();
        let mut r = job();
        r.parked = Some(Parked::Hard);
        r.parked_at_load = true;
        let x = xp(&d, &r, &Skills::default());
        assert_eq!((x.base, x.parking), (500, 105));
        r.double_trailer = true;
        assert_eq!(xp(&d, &r, &Skills::default()).parking, 285);
        let mut r = job();
        r.cargo_damage_pct = 2.5;
        let x = xp(&d, &r, &Skills::default());
        // floor(2.5 * 0.04 * 500 + 2.5 * 5) = 62
        assert_eq!(x.damage, 62);
        assert_eq!(x.gained(), 438);
        r.job.urgency = 1;
        let s = Skills { urgent: 1, long_distance: 1, ..Default::default() };
        let x = xp(&d, &r, &s);
        assert_eq!(x.urgent, (0.3f32 * (500.0 * 0.66)).trunc() as i64);
        assert_eq!(x.long_distance, 125);
    }
}
