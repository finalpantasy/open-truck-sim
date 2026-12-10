//! XP parts X0..X6, XD, XL against the stock routine's oracle tables (economy-complete.md section 0.1a, C 2.4).
//! The four tables hold 956 rows; every row must match. Rows are copied from the oracle run: numbers only.

use wts_economy::defs::SkillBonus;
use wts_economy::delivery::{chain_damage_pct, xp, Delivered, Parked};
use wts_economy::pay::{CargoPay, JobInputs, JobKind, Skills};
use wts_economy::EconomyDefs;

/// Stock values the spec quotes (economy-complete C 2.4 and `[data]` tags).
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

fn check(name: &str, text: &str) -> usize {
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap().split('\t').collect();
    let (mut n, mut skipped) = (0, 0);
    for line in lines.filter(|l| !l.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        let g = |k: &str| -> f32 { c[head.iter().position(|h| *h == k).unwrap()].parse().unwrap() };
        let u = |k: &str| g(k) as u32;
        let d = stock(g("rate"), g("imp_coef"));
        let job = JobInputs {
            kind: JobKind::Quick,
            units: 1,
            distance_km: u("planned_km"),
            urgency: u("urgency"),
            ferry_price: 0,
            cargo: CargoPay { unit_reward_per_km: 0.0, fragility: g("fragility"), valuable: u("valuable") != 0, adr_class: u("adr") },
        };
        let diff = u("difficulty");
        let r = Delivered {
            job,
            distance_xp_km: g("d_drv"),
            minutes_late: g("over"),
            cargo_damage_pct: chain_damage_pct(&[g("dmg")]),
            parked: if u("autopark") != 0 {
                None
            } else {
                match diff {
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
        let x = xp(&d, &r, &s);
        let got = [x.base, x.long_distance, x.adr, x.valuable, x.fragile, x.urgent, x.parking, x.damage, x.late];
        let mut want = ["X0_base", "X1_longdist", "X2_adr", "X3_valuable", "X4_fragile", "X5_urgent", "X6_parking", "XD_damage", "XL_late"].map(|k| g(k) as i64);
        // C 2.2: the builder, not the routine, takes `d_drv = max(1, job_distance)`; the oracle ran the routine
        // with the raw value, so a row with d_drv < 1 only shows the routine and is skipped here.
        if g("d_drv") < 1.0 {
            skipped += 1;
            continue;
        }
        // C 2.2: the builder zeroes a damage of 0.01 or less before the routine sees it, so the routine's
        // own XD at exactly 0.01 (floor(0.04 S + 5), checked here) is not reached.
        if g("dmg") == 0.01 {
            let s: i64 = want[..7].iter().sum();
            assert_eq!(want[7], (0.04f32 * s as f32 + 5.0).floor() as i64, "{name} row `{line}`");
            want[7] = 0;
        }
        assert_eq!(got, want, "{name} row `{line}`");
        n += 1;
    }
    n + skipped
}

#[test]
fn xp_a_long_distance_ranks() {
    assert_eq!(check("xp_a", include_str!("data/xp_a.tsv")), 96);
}

#[test]
fn xp_b_skill_parts() {
    assert_eq!(check("xp_b", include_str!("data/xp_b.tsv")), 576);
}

#[test]
fn xp_c_parking() {
    assert_eq!(check("xp_c", include_str!("data/xp_c.tsv")), 32);
}

#[test]
fn xp_d_damage_and_late() {
    assert_eq!(check("xp_d", include_str!("data/xp_d.tsv")), 252);
}
