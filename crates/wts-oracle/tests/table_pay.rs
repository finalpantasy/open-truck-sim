//! Job pay parts against a stored stock table (spec `desktop-jobs-complete.md` R21 pay value): quick jobs at level 0 with
//! long-distance and urgent rank 6. Table columns: inputs job_kind, level, units, distance_km,
//! unit_reward_per_km, urgency, long_distance_rank, urgent_rank; outputs the seven parts and total_usd.

use wts_economy::defs::EconomyDefs;
use wts_economy::pay::{pay, CargoPay, JobInputs, JobKind, Skills};

const PCT: [f32; 6] = [0.05, 0.10, 0.15, 0.20, 0.25, 0.30];
const MAX_KM: [f32; 6] = [403.0, 644.0, 1047.0, 1610.0, 2575.0, 4024.0];

#[test]
fn pay_parts_match_stored_table() {
    let mut d = EconomyDefs::default();
    // Stock economy_data values (the proof table header lists them).
    d.minimal_driver_salary = 350.0;
    d.fixed_revenue = 600.0;
    d.driver_revenue_coef_per_km = 0.67;
    d.driver_cargo_market_revenue_coef_per_km = 0.77;
    d.revenue_coef_per_km = 0.9;
    d.cargo_market_revenue_coef_per_km = 1.0;
    d.reward_bonus_level = 0.01;
    d.important_job_revenue_bonus_coef = 0.6;
    d.long_distance_km = MAX_KM.to_vec();
    for s in [&mut d.long_distance, &mut d.valuable, &mut d.fragile, &mut d.urgent] {
        s.revenue = PCT.to_vec();
    }
    wts_oracle::check_table(
        "desktop-jobs-complete",
        "pay",
        |r| {
            let job = JobInputs {
                kind: JobKind::Quick,
                units: r.int("units") as u32,
                distance_km: r.int("distance_km") as u32,
                urgency: r.int("urgency") as u32,
                ferry_price: 0,
                cargo: CargoPay { unit_reward_per_km: r.get("unit_reward_per_km") as f32, fragility: 0.0, valuable: false, adr_class: 0 },
            };
            let s = Skills { long_distance: r.int("long_distance_rank") as u32, valuable: 0, fragile: 0, urgent: r.int("urgent_rank") as u32, adr: 0 };
            let p = pay(&d, &job, r.int("level") as u32, &s);
            vec![("fixed", p.fixed as f64), ("base", p.base as f64), ("long_distance", p.long_distance as f64), ("urgent", p.urgent as f64)]
        },
        0.0,
    );
}
