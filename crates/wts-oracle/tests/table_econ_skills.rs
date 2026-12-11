//! Level from XP and the skill rules against stored stock tables (skills.md K05-K18, economy.md 4,
//! economy-complete.md C11 C12 D40 D41 D42; tables `oracle/tables/skills/*`).

mod econ_common;

use econ_common::install_level_xp;
use wts_economy::gates::{cargo_allowed, urgency_from_u, CargoTraits, Ranks};
use wts_economy::level::{level, xp_for};
use wts_economy::skills::{eco_factor, points_available};

fn s(v: f32) -> f64 {
    format!("{v}").parse().unwrap()
}

#[test]
fn level_tables() {
    let Some(t) = install_level_xp() else { return };
    for (spec, rule) in [("skills", "skills-level"), ("save-delivery", "skills-level"), ("truck-dealer-complete", "skills-level")] {
        wts_oracle::check_table(spec, rule, |r| vec![("level", level(&t, r.get("xp") as u64) as f64)], 0.0);
    }
    wts_oracle::check_table("skills", "skills-levelstart", |r| vec![("xp_start", xp_for(&t, r.int("L") as u32) as f64)], 0.0);
}

/// Five ladders (max 6 each) and ADR (max 6, applied as a class bit set whose bit count is its rank); pending ranks are ignored.
#[test]
fn skills_points() {
    wts_oracle::check_table(
        "skills",
        "skills-points",
        |r| {
            let applied = [r.int("ld") as u32, r.int("hv") as u32, r.int("fr") as u32, r.int("ur") as u32, r.int("me") as u32, (r.int("adr") as u32).count_ones()];
            vec![("available", points_available(r.int("level") as u32, &[6; 6], &applied) as f64)]
        },
        0.0,
    );
}

#[test]
fn skills_eco() {
    // percentage_decrease_per_rank[] of skill_data (skills.md 2.5, [data]).
    let d = [0.10, 0.15, 0.20, 0.25, 0.30, 0.35];
    wts_oracle::check_table("skills", "skills-eco", |r| vec![("factor", s(eco_factor(&d, r.int("rank") as u32)))], 0.0);
}

#[test]
fn skills_gates() {
    // ADR rank_classes[] = 1, 2, 3, 4, 6, 8 (skills.md 2.6, [data]); columns heavy and fragile are the applied ranks.
    let classes = [1, 2, 3, 4, 6, 8];
    wts_oracle::check_table(
        "skills",
        "skills-gates",
        |r| {
            let c = CargoTraits { valuable: r.int("valuable") != 0, fragility: r.get("fragility") as f32, adr_class: r.int("adr_class") as u32 };
            let k = Ranks { heavy: r.int("heavy") as u32, fragile: r.int("fragile") as u32, adr_bits: r.int("adr_bits") as u32 };
            vec![("allowed", cargo_allowed(&c, &k, &classes, 6) as u32 as f64)]
        },
        0.0,
    );
}

#[test]
fn urgency_tables() {
    wts_oracle::check_table("skills", "skills-urgency", |r| vec![("urgency", urgency_from_u(r.int("rank") as u32, 6, r.get("u") as f32) as f64)], 0.0);
    wts_oracle::check_table("job-offers", "jobs-urgency", |r| vec![("urgency", urgency_from_u(r.int("rank") as u32, 6, r.get("u") as f32) as f64)], 0.0);
}
