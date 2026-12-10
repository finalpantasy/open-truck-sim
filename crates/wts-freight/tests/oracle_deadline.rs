//! Delivery window at take against the stock routine's oracle tables (economy-complete.md B 3.2, section 0.1a).
//! `deadline.tsv`: 216 rows, km 0..3000 x urgency x driving time P x ferry. `deadline_cm.tsv`: 120 rows, the
//! Cargo Market load term (units x unit_load_time). Numbers only; no addresses.

use wts_freight::market::{earliest_start, Rules};

fn rows(text: &str) -> Vec<Vec<f32>> {
    text.lines().skip(1).filter(|l| !l.is_empty()).map(|l| l.split('\t').map(|v| v.parse().unwrap()).collect()).collect()
}

/// Columns: now km ferry urgency P units load_time speed maxdrive sleep lower upper.
fn window(r: &[f32], cargo_market: bool) -> (u32, u32) {
    let rules = Rules { avg_speed: r[7], max_driving: r[8] as u32, sleeping: r[9] as u32, ..Rules::default() };
    let u = r[3] as u8;
    let mut lower = earliest_start(&rules, r[0] as u32, r[1] as u32, r[2] as u32, u, r[4] as u32) as u32;
    let mut upper = lower + rules.delivery_window[u as usize];
    if cargo_market {
        let l = wts_save::game::cargo_load_minutes(r[5] as u32, r[6]);
        lower += l;
        upper += l;
    }
    (lower, upper)
}

#[test]
fn deadline_freight_and_quick_216_rows() {
    let t = rows(include_str!("data/deadline.tsv"));
    assert_eq!(t.len(), 216);
    for r in &t {
        assert_eq!(window(r, false), (r[10] as u32, r[11] as u32), "row {r:?}");
    }
}

#[test]
fn deadline_cargo_market_load_term_120_rows() {
    let t = rows(include_str!("data/deadline_cm.tsv"));
    assert_eq!(t.len(), 120);
    for r in &t {
        assert_eq!(window(r, true), (r[10] as u32, r[11] as u32), "row {r:?}");
    }
}
