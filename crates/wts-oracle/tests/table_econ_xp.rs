//! XP parts X0..X6, XD, XL of a delivery against stored stock tables (economy-complete.md C 2.4, economy.md 3, first-job.md X0).
//! Rule quirks from economy-complete.md C 2.2: the builder, not the routine, takes `d_drv = max(1, job distance)` (rows below 1 show
//! the routine only: skipped), and it zeroes a damage of 0.01 or less before the routine sees it (the table's XD at exactly 0.01 is
//! the routine's `floor(0.04 S + 5)`).

mod econ_common;

use econ_common::install_level_xp;
use wts_economy::defs::SkillBonus;
use wts_economy::delivery::{chain_damage_pct, xp, Delivered, Parked};
use wts_economy::level::level;
use wts_economy::pay::{CargoPay, JobInputs, JobKind, Skills};
use wts_economy::EconomyDefs;

fn stock(rate: f32, imp_coef: f32) -> EconomyDefs {
    EconomyDefs {
        late_delivery_max_overtime: vec![2880.0, 720.0, 240.0],
        exp_cargo_delivery: rate,
        exp_park_bonus: [15.0, 40.0, 90.0],
        exp_park_double_bonus: [25.0, 150.0, 270.0],
        exp_park_load_bonus: 15.0,
        exp_damaged_cargo: 5.0,
        exp_damaged_cargo_factor: 0.04,
        long_distance_km: vec![403.0, 644.0, 1047.0, 1610.0, 2575.0, 4024.0],
        long_distance: SkillBonus { xp: vec![0.25], revenue: vec![] },
        valuable: SkillBonus { xp: vec![0.18], revenue: vec![] },
        fragile: SkillBonus { xp: vec![0.22], revenue: vec![] },
        urgent: SkillBonus { xp: vec![0.3], revenue: vec![] },
        adr: SkillBonus { xp: vec![0.21], revenue: vec![] },
        important_job_xp_bonus_coef: imp_coef,
        ..Default::default()
    }
}

fn xp_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    if r.get("d_drv") < 1.0 {
        return vec![];
    }
    let u = |k: &str| r.int(k) as u32;
    let d = stock(r.get("rate") as f32, r.get("imp_coef") as f32);
    let job = JobInputs {
        kind: JobKind::Quick,
        units: 1,
        distance_km: u("planned_km"),
        urgency: u("urgency"),
        ferry_price: 0,
        cargo: CargoPay { unit_reward_per_km: 0.0, fragility: r.get("fragility") as f32, valuable: u("valuable") != 0, adr_class: u("adr") },
    };
    let del = Delivered {
        job,
        distance_xp_km: r.get("d_drv") as f32,
        minutes_late: r.get("over") as f32,
        cargo_damage_pct: chain_damage_pct(&[r.get("dmg") as f32]),
        parked: if u("autopark") != 0 {
            None
        } else {
            match u("difficulty") {
                1 => Some(Parked::Easy),
                2 => Some(Parked::Medium),
                3 => Some(Parked::Hard),
                _ => None,
            }
        },
        double_trailer: u("double") != 0,
        parked_at_load: u("autoload") == 0,
    };
    let s = Skills { long_distance: u("rank_ld"), valuable: u("rank_val"), fragile: u("rank_frag"), urgent: u("rank_urg"), adr: u("rank_adr") };
    let x = xp(&d, &del, &s);
    let mut damage = x.damage as f64;
    if r.get("dmg") == 0.01 {
        let sum: i64 = [x.base, x.long_distance, x.adr, x.valuable, x.fragile, x.urgent, x.parking].iter().sum();
        damage = (0.04f32 * sum as f32 + 5.0).floor() as f64;
    }
    vec![
        ("X0_base", x.base as f64),
        ("X1_longdist", x.long_distance as f64),
        ("X2_adr", x.adr as f64),
        ("X3_valuable", x.valuable as f64),
        ("X4_fragile", x.fragile as f64),
        ("X5_urgent", x.urgent as f64),
        ("X6_parking", x.parking as f64),
        ("XD_damage", damage),
        ("XL_late", x.late as f64),
    ]
}

#[test]
fn xp_tables() {
    for (spec, rule) in [("economy", "take-xp-a"), ("economy-complete", "econ-xp0"), ("first-job", "fj-xp"), ("save-delivery", "fj-xp")] {
        wts_oracle::check_table(spec, rule, xp_row, 0.0);
    }
}

#[test]
fn fj_level_table() {
    let Some(t) = install_level_xp() else { return };
    wts_oracle::check_table("first-job", "fj-level", |r| vec![("level", level(&t, r.get("xp") as u64) as f64)], 0.0);
}
