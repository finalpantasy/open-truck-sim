//! Seven-part job pay against stored stock tables (economy.md 1, economy-complete.md E01-E06, job-offers-answers.md
//! sec 3 / E06, drivers-garages.md 6.3). Wide layout: kind 0..4 = JobKind order (quick, freight market, hired
//! freight, cargo market, hired cargo), the pay constants are table columns, P0..P6 the parts, total the sum.
//! The ranks tables (percent per rank, long-distance km caps) are not columns: stock economy_data values.

use wts_economy::defs::EconomyDefs;
use wts_economy::pay::{CargoPay, JobInputs, JobKind, Skills};
use wts_oracle::TableRow;

const PCT: [f32; 6] = [0.05, 0.10, 0.15, 0.20, 0.25, 0.30];
const MAX_KM: [f32; 6] = [403.0, 644.0, 1047.0, 1610.0, 2575.0, 4024.0];

fn kind(n: i64) -> JobKind {
    [JobKind::Quick, JobKind::FreightMarket, JobKind::HiredFreight, JobKind::CargoMarket, JobKind::HiredCargo][n as usize]
}

fn wide(r: &TableRow) -> Vec<(&'static str, f64)> {
    let mut d = EconomyDefs::default();
    d.minimal_driver_salary = r.get("min_salary") as f32;
    d.fixed_revenue = r.get("fixed_revenue") as f32;
    d.driver_revenue_coef_per_km = r.get("coef_driver") as f32;
    d.driver_cargo_market_revenue_coef_per_km = r.get("coef_driver_cm") as f32;
    d.revenue_coef_per_km = r.get("coef_market") as f32;
    d.cargo_market_revenue_coef_per_km = r.get("coef_cm") as f32;
    d.reward_bonus_level = r.get("bonus_level") as f32;
    d.important_job_revenue_bonus_coef = r.get("important_coef") as f32;
    d.long_distance_km = MAX_KM.to_vec();
    for s in [&mut d.long_distance, &mut d.valuable, &mut d.fragile, &mut d.urgent] {
        s.revenue = PCT.to_vec();
    }
    let job = JobInputs {
        kind: kind(r.int("kind")),
        units: r.int("units") as u32,
        distance_km: r.int("km") as u32,
        urgency: r.int("urgency") as u32,
        ferry_price: r.int("ferry"),
        cargo: CargoPay { unit_reward_per_km: r.get("rpk") as f32, fragility: r.get("fragility") as f32, valuable: r.int("valuable") != 0, adr_class: 0 },
    };
    let s = Skills { long_distance: r.int("rank_ld") as u32, valuable: r.int("rank_val") as u32, fragile: r.int("rank_frag") as u32, urgent: r.int("rank_urg") as u32, adr: 0 };
    let p = wts_economy::drivers::pay_with_income(&d, job.kind, job.units, job.distance_km, job.urgency, job.ferry_price, &job.cargo, r.int("level") as u32, &s, r.get("income") as f32);
    vec![
        ("P0_fixed", p.fixed as f64),
        ("P1_base", p.base as f64),
        ("P2_level", p.level as f64),
        ("P3_longdist", p.long_distance as f64),
        ("P4_valuable", p.valuable as f64),
        ("P5_fragile", p.fragile as f64),
        ("P6_urgent", p.urgent as f64),
        ("total", p.total() as f64),
    ]
}

#[test]
fn joa_pay() {
    wts_oracle::check_table("job-offers-answers", "joa-pay", wide, 0.0);
}
#[test]
fn pay_full() {
    wts_oracle::check_table("job-offers-answers", "pay-full", wide, 0.0);
}
#[test]
fn joa_pay_firstjob_parts() {
    wts_oracle::check_table("firstjob-parts-R-results", "joa-pay", wide, 0.0);
}
#[test]
fn fj_pay_sweep() {
    wts_oracle::check_table("desktop-jobs-complete", "fj-pay-sweep", wide, 0.0);
}
#[test]
fn fj_pay_wiki() {
    wts_oracle::check_table("desktop-jobs-complete", "fj-pay-wiki", wide, 0.0);
}
#[test]
fn take_pay_sweep() {
    wts_oracle::check_table("save-delivery", "take-pay-sweep", wide, 0.0);
}
#[test]
fn drivers_pay() {
    wts_oracle::check_table("drivers-garages", "drivers-pay", wide, 0.0);
}
