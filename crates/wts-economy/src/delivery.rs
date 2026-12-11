//! Delivery result: late and damage deductions, final pay, XP (spec `economy.md` sections 2 and 3).
//! Rules: economy-complete.md C 2.2, C 2.3, C 2.4, C03, C07, C08, C09, C10, D38, D39.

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
    /// Past the deadline: the late row and medal show even when the deduction rounds to 0 (C 3).
    pub late: bool,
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

/// Cargo damage at or below this many percent counts as none (C 2.2: a mean of 0.01 or less).
pub const DAMAGE_NEGLIGIBLE: f32 = 1.0;

/// The job's cargo damage in percent from the `cargo_damage` fraction of every trailer of the chain: their
/// mean, 0 without a trailer (C 2.2).
pub fn chain_damage_pct(trailers: &[f32]) -> f32 {
    if trailers.is_empty() {
        return 0.0;
    }
    counted_damage(trailers.iter().sum::<f32>() / trailers.len() as f32 * 100.0)
}

/// Whether Continue opens the skills screen (C 2.7 step 8): the level changed and not every skill is at its
/// max rank. `ranks` is the sum of the applied ranks (ADR: the owned classes), `max_ranks` the sum of the max.
pub fn opens_skills(level_before: u32, level_after: u32, ranks: u32, max_ranks: u32) -> bool {
    level_before != level_after && ranks < max_ranks
}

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
    DeliveryResult { parts, late: r.minutes_late > 0.0, late_deduction, damage_deduction, payout, xp: xp(d, r, skills), reward }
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
    use crate::pay::{CargoPay, JobInputs, JobKind};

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

    /// economy-complete.md C 2.3 and C07, step 3 on a total of 4102 at 2.5 % damage: deduction 423.
    #[test]
    fn spec_damage_example() {
        let mut r = job();
        r.cargo_damage_pct = 2.5;
        let out = deliver(&defs(), &r, 0, &Skills::default());
        assert_eq!(out.parts.total(), 4102);
        assert_eq!(out.damage_deduction, 423);
        assert_eq!(out.payout, 4102 - 423);
        assert_eq!(out.reward, 1);
    }

    /// economy-complete.md C 2.2, C 3, C03, C13: the mean over the trailer chain, 1 % or less is no damage, and the medal is the first
    /// `reward_damage_level` entry strictly above the damage.
    #[test]
    fn c2_damage_is_the_chain_mean_and_one_percent_is_forgiven() {
        let d = defs();
        assert_eq!(chain_damage_pct(&[]), 0.0);
        assert_eq!(chain_damage_pct(&[0.008]), 0.0);
        assert_eq!(chain_damage_pct(&[0.01]), 0.0);
        assert!((chain_damage_pct(&[0.015]) - 1.5).abs() < 1e-4);
        assert!((chain_damage_pct(&[0.04, 0.0]) - 2.0).abs() < 1e-4);
        let mut r = job();
        r.cargo_damage_pct = 0.8;
        let out = deliver(&d, &r, 0, &Skills::default());
        assert_eq!((out.damage_deduction, out.xp.damage, out.reward), (0, 0, 0));
        // C-R2: 1.5 % on a $4,166 job with 16 XP takes $257 and 8 XP.
        let mut r = job();
        r.job = JobInputs { kind: JobKind::Quick, units: 52, distance_km: 328, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 0.334, ..Default::default() } };
        (r.distance_xp_km, r.parked, r.cargo_damage_pct) = (1.0, Some(Parked::Easy), 1.5);
        let out = deliver(&d, &r, 0, &Skills::default());
        assert_eq!((out.parts.total(), out.damage_deduction, out.xp.damage, out.payout, out.xp.gained()), (4166, 257, 8, 3909, 8));
        // the medal bands
        let mut r = job();
        r.cargo_damage_pct = 1.9;
        assert_eq!(deliver(&d, &r, 0, &Skills::default()).reward, 1);
        r.cargo_damage_pct = 2.0;
        assert_eq!(deliver(&d, &r, 0, &Skills::default()).reward, 1, "the fixture ends at 2.0: the last index");
    }

    /// economy-complete.md C 2.7, C35, C46: step 8.
    #[test]
    fn c2_7_skills_open_only_on_a_level_change_with_a_skill_left() {
        assert!(opens_skills(0, 1, 0, 36));
        assert!(!opens_skills(1, 1, 0, 36));
        assert!(!opens_skills(40, 41, 36, 36));
    }

    /// economy-complete.md C 2.3, C 7: late money is trunc(float(total) x fraction), and being late shows even at $0.
    #[test]
    fn c2_3_late_money_truncates_and_late_is_reported_at_zero() {
        let mut r = job();
        // C-R3: 61 minutes over on an urgent job: 61 / 240 of $4,102.
        (r.job.urgency, r.minutes_late) = (2, 61.0);
        let out = deliver(&defs(), &r, 0, &Skills::default());
        assert_eq!(out.late_deduction, (4102.0f32 * (61.0f32 / 240.0)).trunc() as i64);
        let mut r = job();
        r.job.units = 0;
        r.job.distance_km = 0;
        r.job.kind = JobKind::Quick;
        r.minutes_late = 1.0;
        let out = deliver(&defs(), &r, 0, &Skills::default());
        assert!(out.late && out.late_deduction == 0, "{out:?}");
    }

    /// economy-complete.md C 2.4, C08, C09, C10, D39: X0 = ceil(max(1, job_distance)), the driven kilometres.
    #[test]
    fn c2_4_base_xp_is_the_driven_distance_rounded_up_and_at_least_one() {
        let d = defs();
        let mut r = job();
        for (driven, want) in [(0.0, 1), (1.0, 1), (47.3, 48), (48.0, 48)] {
            r.distance_xp_km = driven;
            assert_eq!(xp(&d, &r, &Skills::default()).base, want, "{driven}");
        }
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
        assert_eq!(deliver(&d, &r, 0, &Skills::default()).late_deduction, 2051);
        r.minutes_late = 9999.0;
        assert_eq!(deliver(&d, &r, 0, &Skills::default()).payout, 0);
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

#[cfg(test)]
mod worked_examples {
    use super::*;
    use crate::defs::fixture::defs;
    use crate::pay::{CargoPay, JobInputs, JobKind};

    /// economy-complete.md C 6, C 6.1, 0.1: the San Diego first job (21 units, 24 km, driven 1.0 km, 2.7 % damage, parking
    /// skipped). The reward per unit and km is chosen so the base is the spec's $647; the damage and XP steps then give
    /// -$83 and -13 XP, a total of $564 and 0 XP.
    #[test]
    fn c6_1_san_diego_first_job() {
        let r = Delivered {
            job: JobInputs { kind: JobKind::Quick, units: 21, distance_km: 24, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 0.88, ..Default::default() } },
            distance_xp_km: 1.0,
            minutes_late: 0.0,
            cargo_damage_pct: 2.7,
            parked: None,
            double_trailer: false,
            parked_at_load: false,
        };
        let out = deliver(&defs(), &r, 0, &Skills::default());
        assert_eq!(out.parts.total(), 647);
        assert_eq!(out.damage_deduction, 83);
        assert_eq!(out.payout, 564);
        assert_eq!(out.xp.damage, 13);
        assert_eq!(out.xp.gained(), 0);
    }

    /// economy-complete.md C 6.2: a first job's XP is the driven km plus the parking bonus: 48 km driven with medium
    /// parking is 48 + 40 = 88 XP.
    #[test]
    fn c6_2_bakersfield_xp_is_driven_km_plus_parking() {
        let r = Delivered {
            job: JobInputs { kind: JobKind::Quick, units: 7, distance_km: 41, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 0.5, ..Default::default() } },
            distance_xp_km: 48.0,
            minutes_late: 0.0,
            cargo_damage_pct: 0.0,
            parked: Some(Parked::Medium),
            double_trailer: false,
            parked_at_load: false,
        };
        let out = deliver(&defs(), &r, 0, &Skills::default());
        assert_eq!(out.xp.gained(), 88);
    }
}
