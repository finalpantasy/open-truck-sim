//! The unit calculator (job-offers-answers.md 10.13 steps 1 to 6) against the stored tables of the stock function
//! (cases ocv-jobs-units, ocv-jobs-units-nocountry, ocv-jobs-fill). The cases fix the context at 2 truck axles and 10000 kg
//! (columns `axc`, `extra`); rows that change them are skipped, because 10.13 states only that context.
//! Country lists come from the case files: list A 30000, 34000, 38000, 42000; list B 31000, 33000, 40000, 36000, cut to `cnt` entries.
//! Open: the economy's own fill draw (min < max, no generator word) is not specified, so those `jobs-fill` rows are not compared
//! (reader question, A:/dev/wts-re/notes/reader-questions.md 2026-12-11 otab-econ).

use wts_freight::defs::{Cargo, TrailerDef};
use wts_freight::market_input::{calc_units_ctx, fill_ratio};
use wts_oracle::TableRow;

const LIST_A: [f32; 4] = [30000.0, 34000.0, 38000.0, 42000.0];
const LIST_B: [f32; 4] = [31000.0, 33000.0, 40000.0, 36000.0];

fn row(r: &TableRow, countries: bool, has_gen: bool) -> Vec<(&'static str, f64)> {
    if r.get("axc") != 2.0 || r.get("extra") != 10000.0 {
        return vec![];
    }
    let bt = r.int("bt");
    let cargo_types: Vec<String> = if has_gen { vec!["t5".into(), "t9".into()] } else { vec!["t5".into()] };
    let cargo = Cargo {
        token: "c".into(),
        volume: r.get("cvol") as f32,
        mass: r.get("cmass") as f32,
        unit_reward_per_km: 0.0,
        fragility: 0.0,
        valuable: false,
        adr_class: 0,
        body_types: cargo_types,
        prob_coef: 1.0,
        min_km: 0,
        max_km: 0,
        overweight: r.int("over") != 0,
        oversize: false,
    };
    let trailer = TrailerDef {
        name: "t".into(),
        file: String::new(),
        body_type: format!("t{bt}"),
        chain_type: "single".into(),
        volume: r.get("dvol") as f32,
        chassis_mass: r.get("chassis") as f32,
        body_mass: r.get("body") as f32,
        gross_limit: r.get("gross") as f32,
        axles: r.int("axd") as u32,
        length: 0.0,
        mass_ratios: 1,
        countries: Vec::new(),
    };
    // The economy's trailer entry exists for body token 5 only (the case's `fent`).
    let entry = (bt == 5).then(|| (r.get("fmin") as f32, r.get("fmax") as f32));
    let gen_raw = (has_gen && r.int("gen") != 0).then(|| r.int("raw") as u32);
    let Some(fill) = fill_ratio(r.get("f") as f32, entry, gen_raw) else { return vec![] };
    let cnt = if countries { r.int("cnt") as usize } else { 0 };
    let (a, b) = (&LIST_A[..cnt], &LIST_B[..cnt]);
    let units = calc_units_ctx(&cargo, &trailer, countries.then_some((a, b)), r.int("exempt") != 0, fill);
    // 10.13 does not say what the fill field holds when the load does not fit (steps 1 to 5 give 0 units); the stock function
    // leaves it 0 then, so `fill` is compared only for loads that fit.
    let fits = calc_units_ctx(&cargo, &trailer, countries.then_some((a, b)), r.int("exempt") != 0, 1.0) > 0;
    let mut out = vec![("units", units as f64), ("ret", units as f64)];
    if fits {
        out.push(("fill", fill as f64));
    }
    out
}

#[test]
fn jobs_units_with_countries() {
    wts_oracle::check_table("job-offers-answers", "jobs-units", |r| row(r, true, false), 0.0);
}

#[test]
fn jobs_units_without_countries() {
    wts_oracle::check_table("job-offers-answers", "jobs-units-nocountry", |r| row(r, false, false), 0.0);
}

#[test]
fn jobs_fill_body_entry_and_generator() {
    wts_oracle::check_table("job-offers-answers", "jobs-fill", |r| row(r, true, true), 1e-6);
}
