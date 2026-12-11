//! Service and repair-payment rules against the stored stock tables (rules-complete.md R5-1/R5-6, R5-3, R5-4).

use wts_rules::insurance::Coinsurance;
use wts_rules::service::{mode_allowed, sleep_key_ok};

/// R5-6 `svc-coinsurance`: the pay for repair cost `cost` with insurance data (`has_ins`) or without (the whole cost).
#[test]
fn r5_6_coinsurance_pay() {
    wts_oracle::check_table(
        "rules-complete",
        "svc-coinsurance",
        |r| {
            let c = Coinsurance { fixed: r.int("fixed"), ratio: r.get("ratio") as f32, accident_severity: 0.0 };
            vec![("pay", c.pays_with(r.int("has_ins") != 0, r.int("cost")) as f64)]
        },
        0.0,
    );
}

/// R5-3 `svc-modeallowed`: modes 0 to 32 x vehicle kinds 0 to 3 x pending job object x mask. Modes 29 and 30 ask the area object
/// itself (not read, R5-3); the oracle's stub allows them, which is what `mode_allowed` does, so those rows hold by that stub only.
#[test]
fn r5_3_mode_allowed() {
    wts_oracle::check_table("rules-complete", "svc-modeallowed", |r| vec![("ok", f64::from(u8::from(mode_allowed(r.int("mask") as u32, r.int("kind") as u32, r.int("mode") as u32, r.int("pend") != 0))))], 0.0);
}

/// R5-4 `svc-sleepkey`: the request is raised (a non-zero value) only for a driving state other than 1 and 2 and |speed| <= 0.1.
/// The value of the request (22) is not stated by the spec, so only zero against non-zero is compared.
#[test]
fn r5_4_sleep_key() {
    wts_oracle::check_table(
        "rules-complete",
        "svc-sleepkey",
        |r| {
            let raised = sleep_key_ok(r.int("state") as i32, r.get("spd") as f32);
            let table = r.get("req");
            vec![("req", if raised == (table != 0.0) { table } else { f64::from(u8::from(raised)) + 1000.0 })]
        },
        0.0,
    );
}

/// rules-complete 9.2 b8 `money-fuelpay`: `emp` is the job test of the finish (0 = the employer pays: nothing moves); `litres` and
/// `totpay` are the liters and dollars added to the profile totals. `pay.arg3` and `pay.arg4` (both 1 on every charged row) are not
/// named by any spec line and are not compared (reader question OW-1).
#[test]
fn fuel_payment_on_finish() {
    for spec in ["rules-complete", "rules"] {
        wts_oracle::check_table(
            spec,
            "money-fuelpay",
            |r| {
                let (money, liters) = if r.int("emp") != 0 { wts_rules::service::refuel_bill(r.get("total") as f32, r.get("price") as f32) } else { (0, 0) };
                vec![("litres", liters as f64), ("totpay", money as f64)]
            },
            0.0,
        );
    }
}
