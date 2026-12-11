//! Service-point rules of rules-complete.md section R5 (F-rows), one test per rule. The 300-row coinsurance table and the
//! 60-row sleep-key table are oracle rows committed under tests/data (AGENTS.md, owner 12-10).

use wts_rules::damage_rules::row_prices;
use wts_rules::fuel::EngineKind;
use wts_rules::insurance::Coinsurance;
use wts_rules::service::{Country, sleep_key_ok};

#[test]
fn f7_coinsurance_oracle_rows() {
    // rules-complete.md F7 coinsurance: pay = min(C, max(fixed, trunc(pct x 0.01 x C))) in single precision; no insurance data pays C.
    let text = include_str!("data/svc_coinsurance.tsv");
    let mut n = 0;
    for l in text.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = l.trim().split('\t').collect();
        let c = Coinsurance { fixed: f[0].parse().unwrap(), ratio: f[1].parse().unwrap(), accident_severity: 0.0 };
        let (cost, has_ins, pay): (i64, bool, i64) = (f[2].parse().unwrap(), f[3] == "1", f[4].parse().unwrap());
        assert_eq!(c.pays_with(has_ins, cost), pay, "row {l}");
        n += 1;
    }
    assert_eq!(n, 300);
    // the worked example in the spec: ratio 0.10 and C = 1200 pay 119, not 120
    assert_eq!(Coinsurance { fixed: 0, ratio: 0.10, accident_severity: 0.0 }.pays(1200), 119);
}

#[test]
fn f9_sleep_key_oracle_rows() {
    // rules-complete.md F9 time-skip offer and sleep key: the key request 22 appears in exactly the oracle rows where the
    // driving state is not 1 or 2 and the speed is at most 0.1 m/s.
    let mut n = 0;
    for l in include_str!("data/ocv-svc-sleepkey.tsv").lines().skip(1).filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = l.trim().split('\t').collect();
        let req: i32 = f[2].parse().unwrap();
        assert_eq!(sleep_key_ok(f[0].parse().unwrap(), f[1].parse().unwrap()), req == 22, "row {l}");
        n += 1;
    }
    assert_eq!(n, 60);
}

#[test]
fn f6_price_per_liter_by_country() {
    // rules-complete.md F6 price per liter: the country's fuel_price for diesel (and electric), petrol_price for petrol.
    let c = Country { fuel_price: 1.0, petrol_price: 2.0, driving_tired_offence: true };
    assert_eq!(c.price(EngineKind::Diesel), 1.0);
    assert_eq!(c.price(EngineKind::Electric), 1.0);
    assert_eq!(c.price(EngineKind::Petrol), 2.0);
}

#[test]
fn f8_service_row_prices() {
    // rules-complete.md F8 service screen row prices (DMG-51): repair R += trunc(P x f) when f >= 0.01; replace F += P.
    assert_eq!(row_prices(&[(1000.0, 0.5), (200.0, 0.005), (99.0, 0.5)]), (549, 1299));
    assert_eq!(row_prices(&[(1000.0, 0.01)]), (10, 1000));
    assert_eq!(row_prices(&[]), (0, 0));
}

#[test]
fn r5_3_kind_one_is_bus() {
    // rules-complete.md R5-3 (RUN RQ-1211-RT3): kinds 0 truck, 1 bus, 2 car, 3 none; modes 2 and 14 refuse a bus, sleep (3) is
    // refused only for a bus with a pending job, modes 16 and 31 need a bus.
    use wts_rules::service::mode_allowed;
    assert!(!mode_allowed(0, 1, 2, false) && !mode_allowed(0, 1, 14, false));
    assert!(mode_allowed(0, 2, 2, false) && mode_allowed(0, 3, 14, false));
    assert!(!mode_allowed(0, 1, 3, true) && mode_allowed(0, 2, 3, true) && mode_allowed(0, 3, 3, true) && mode_allowed(0, 0, 3, true));
    assert!(mode_allowed(0, 1, 16, false) && mode_allowed(0, 1, 31, false) && !mode_allowed(0, 2, 16, false));
}
