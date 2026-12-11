//! The quick-job row rules of `desktop-jobs-complete.md` (R21 order, R21a sort modes, R21b search, R22 row texts) against the
//! stored tables of the stock functions (`check_table`). The tables hold text as packed little-endian words (16 bytes, NUL-ended).
//!
//! Not bound, with the reason:
//! - `vx-desk-search`: the needle's first word column (`n0`) is missing from the stored table (header `id h0 h1 h2 n1 n2 r`), so the
//!   needle cannot be read; the same 275 cases are bound through `desk-search`. Reader question 2026-12-11 otab-econ.
//! - `fj-qjrow-perdist-round`: columns are raw call arguments (`sprintf_a.arg6.1` ...) with no spec line naming them.
//! - km = 0 rows of the per-distance tables: the stock builder converts a NaN or infinite rate to the integer indefinite value
//!   (9223372036854775808); stock offers never have 0 km, so that quirk is not copied (R22 note).
//! - Sort modes 1 to 15 have no stored table in the tables folder (only modes 0, 16 and 17).

use super::menu_quick_job::*;
use std::cmp::Ordering;
use wts_oracle::TableRow;

/// A packed text: the words as little-endian bytes up to the first NUL.
fn text(words: &[u64]) -> String {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).take_while(|&b| b != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn words(r: &TableRow, at: usize, n: usize) -> Vec<u64> {
    (0..n).map(|i| r.hex(&format!("@{}", at + i))).collect()
}

/// Reports the table's own value when the sign of ours agrees (the rule is "negative, positive or 0", not the stock difference).
fn sign_agrees(ours: Ordering, table: f64) -> f64 {
    let want = if table < 0.0 { Ordering::Less } else if table > 0.0 { Ordering::Greater } else { Ordering::Equal };
    if ours == want { table } else { f64::from(ours as i8) + 1000.0 }
}

/// Sort table layout (the proof layout `id oa0 oa1 ob0 ob1 da0 da1 db0 db1 ca0 ca1 cb0 cb1 pa pb fa fb ka kb wa wb ea eb r ...`;
/// the stored copies rename the origin columns, so columns are addressed by position): origin, destination, a name (the one
/// text the case hangs on every name field of the row), pay, fixed part, km, weight, expiry.
fn sort_offers_of(r: &TableRow) -> (Offer, Offer) {
    let make = |o: usize, d: usize, c: usize, pay: usize, fixed: usize, km: usize, w: usize, e: usize| {
        let name = text(&words(r, c, 2));
        Offer {
            id: 0,
            cargo: name.clone(),
            mass_kg: r.get(&format!("@{w}")),
            from_company: name.clone(),
            from_city: text(&words(r, o, 2)),
            to_company: name,
            to_city: text(&words(r, d, 2)),
            km: r.get(&format!("@{km}")),
            pay: r.get(&format!("@{pay}")),
            fixed: r.get(&format!("@{fixed}")),
            urgency: 0,
            expiry: r.int(&format!("@{e}")) as u32,
            extra: Extra::default(),
        }
    };
    (make(1, 5, 9, 13, 15, 17, 19, 21), make(3, 7, 11, 14, 16, 18, 20, 22))
}

fn sort_row(r: &TableRow, mode: usize) -> Vec<(&'static str, f64)> {
    let (a, b) = sort_offers_of(r);
    vec![("@23", sign_agrees(compare_offers(&a, &b, mode), r.get("@23")))]
}

#[test]
fn r21a_sort_mode_0() {
    wts_oracle::check_table("desktop-jobs-complete", "desk-sort0", |r| sort_row(r, 0), 0.0);
    wts_oracle::check_table("desktop-jobs-complete", "vx-desk-sort0", |r| sort_row(r, 0), 0.0);
}

#[test]
fn r21a_sort_modes_16_and_17() {
    wts_oracle::check_table("job-offers-answers", "desk-sort16", |r| sort_row(r, 16), 0.0);
    wts_oracle::check_table("job-offers-answers", "desk-sort17", |r| sort_row(r, 17), 0.0);
    wts_oracle::check_table("desktop-jobs-complete", "desk-sort17", |r| sort_row(r, 17), 0.0);
    wts_oracle::check_table("desktop-jobs-complete", "vx-desk-sort17", |r| sort_row(r, 17), 0.0);
}

/// `economy-sort` (economy-complete A-R13, desktop-jobs-complete R21): mode 0 on rows that differ in destination city and expiry.
#[test]
fn r21_economy_sort_default_order() {
    let rule = |r: &TableRow| {
        let row = |pay: &str, city: [&str; 2], e: &str| Offer {
            id: 0,
            cargo: String::new(),
            mass_kg: 0.0,
            from_company: String::new(),
            from_city: String::new(),
            to_company: String::new(),
            to_city: text(&[r.hex(city[0]), r.hex(city[1])]),
            km: 1.0,
            pay: r.get(pay),
            fixed: 0.0,
            urgency: 0,
            expiry: r.int(e) as u32,
            extra: Extra::default(),
        };
        let (a, b) = (row("pa", ["a0", "a1"], "ea"), row("pb", ["b0", "b1"], "eb"));
        vec![("r", sign_agrees(compare_offers(&a, &b, 0), r.get("r")))]
    };
    wts_oracle::check_table("desktop-jobs-complete", "economy-sort", rule, 0.0);
    wts_oracle::check_table("economy-complete", "economy-sort", rule, 0.0);
}

/// R21b: the search box over one field (the table's `match` column is the stock result).
#[test]
fn r21b_search_per_field() {
    wts_oracle::check_table("desktop-jobs-complete", "desk-search", |r| vec![("match", f64::from(u8::from(search_matches(&r.text("haystack"), &r.text("needle")))))], 0.0);
}

fn mass_row(r: &TableRow) -> Vec<(&'static str, f64)> {
    let mut out = Vec::new();
    // Weight-unit setting `unit`, mass in kg (single precision).
    let shown = mass_in_setting(r.get("mass") as f32, r.int("unit") as u32);
    out.push(("mass_shown", shown.map_or(f64::NAN, |s| s.0 as f64)));
    assert_eq!(shown.map_or("-", |s| s.1), r.text("mass_unit"), "mass_unit for mass {} setting {}", r.get("mass"), r.get("unit"));
    let (h, m) = validity_parts(r.int("exp") as u32, r.int("now") as u32);
    out.push(("valid_h", h.map_or(f64::NAN, f64::from)));
    out.push(("valid_m", f64::from(m)));
    out.push(("pay_shown", pay_text(r.get("pay")).replace(['$', ','], "").parse().unwrap()));
    out
}

#[test]
fn r22_row_texts_mass_validity_pay() {
    for rule in ["desktop-qjrow-mass", "desktop-qjrow-valid"] {
        wts_oracle::check_table("desktop-jobs-complete", rule, mass_row, 0.0);
    }
    for rule in ["fj-qjrow-mass-final", "fj-qjrow-valid-final"] {
        wts_oracle::check_table("desktop-jobs-complete", rule, mass_row, 0.0);
    }
}

/// The f32 the table prints (shortest decimal) read the same way from ours.
fn shown(x: f32) -> f64 {
    x.to_string().parse().unwrap()
}

#[test]
fn r22_pay_per_distance() {
    wts_oracle::check_table(
        "desktop-jobs-complete",
        "desktop-qjrow-perdist",
        |r| {
            if r.get("km") == 0.0 {
                return vec![];
            }
            let (pay, fixed, km, dfac) = (r.get("pay"), r.get("fixed"), r.get("km"), r.get("dfac") as f32);
            let ours: f64 = per_dist_text(pay, fixed, km, dfac).parse().unwrap();
            vec![("per_dist_f32", shown(per_dist_value(pay, fixed, km, dfac))), ("shown", ours)]
        },
        0.0,
    );
    wts_oracle::check_table(
        "desktop-jobs-complete",
        "fj-qjrow-perdist",
        |r| {
            if r.get("km") == 0.0 {
                return vec![];
            }
            vec![("money_f.arg2", shown(per_dist_value(r.get("pay"), r.get("fixed"), r.get("km"), r.get("dfac") as f32)))]
        },
        0.0,
    );
}
