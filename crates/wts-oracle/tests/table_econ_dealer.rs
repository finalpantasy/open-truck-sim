//! Truck dealer values against stored stock tables (truck-dealer.md 2.5, truck-dealer-complete.md 3.1, 4.1, 12.1, 13;
//! tables `ocv-dealer-*`, `ocv-dealer2-*`).

use wts_economy::dealer_values::*;
use wts_economy::used::{wear_value, Rng};

fn s(v: f32) -> f64 {
    format!("{v}").parse().unwrap()
}

fn partvalue(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    vec![("value", part_value(r.get("price") as f32, r.get("odo") as f32, r.get("frac") as f32, r.get("u") as f32, r.get("d") as f32, r.int("skip") != 0) as f64)]
}
fn condscalar(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let w = [r.get("w1") as f32, r.get("w2") as f32, r.get("w3") as f32, r.get("w4") as f32, r.get("w5") as f32];
    vec![("scalar", cond_scalar(w, r.get("odo") as f32, r.get("frac") as f32) as f64)]
}
/// `cases/ocv-dealer2-condchain.toml` links two vehicles (the `two` column is not read by the case); `-condchain1` has no link: one vehicle.
fn condchain(linked: bool) -> impl Fn(&wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    move |r| {
    let v0 = (r.get("o0") as f32, r.get("f0") as f32, [r.get("x0") as f32, r.get("y0") as f32, r.get("z0") as f32]);
    let v1 = (r.get("o1") as f32, 0.0, [r.get("x1") as f32, r.get("y1") as f32, r.get("z1") as f32]);
    let chain: Vec<_> = if linked { vec![v0, v1] } else { vec![v0] };
    vec![("scalar", cond_chain(&chain) as f64)]
    }
}

#[test]
fn dealer_partvalue_tables() {
    for (spec, rule) in [("economy", "dealer-partvalue"), ("truck-dealer", "dealer-partvalue"), ("truck-dealer-complete", "dealer-partvalue")] {
        wts_oracle::check_table(spec, rule, partvalue, 0.0);
    }
}
#[test]
fn dealer_condscalar_tables() {
    wts_oracle::check_table("truck-dealer", "dealer-condscalar", condscalar, 2e-6);
    wts_oracle::check_table("truck-dealer-complete", "dealer-condscalar", condscalar, 2e-6);
}
#[test]
fn dealer_condchain_tables() {
    wts_oracle::check_table("truck-dealer", "dealer2-condchain", condchain(true), 2e-6);
    wts_oracle::check_table("truck-dealer-complete", "dealer2-condchain", condchain(true), 2e-6);
    wts_oracle::check_table("truck-dealer-complete", "dealer2-condchain1", condchain(false), 2e-6);
}
#[test]
fn dealer_wheelmean_refund_tables() {
    let wm = |r: &wts_oracle::TableRow| {
        // the case fills the array a, b, a, b, ...
        let e: Vec<f32> = (0..r.int("n") as usize).map(|i| r.get(if i % 2 == 0 { "a" } else { "b" }) as f32).collect();
        vec![("mean", s(wheel_mean(&e, r.get("c") as f32)))]
    };
    wts_oracle::check_table("truck-dealer", "dealer2-wheelmean", wm, 0.0);
    wts_oracle::check_table("truck-dealer-complete", "dealer2-wheelmean", wm, 0.0);
    let rf = |r: &wts_oracle::TableRow| vec![("value", refund_value(r.get("price") as f32, r.get("w") as f32, r.get("rf") as f32) as f64)];
    wts_oracle::check_table("truck-dealer", "dealer2-refundv", rf, 0.0);
    wts_oracle::check_table("truck-dealer-complete", "dealer2-refundv", rf, 0.0);
}
/// Columns w, x, y, z hold the state words in generator order; `st0..st3` the state after one step.
#[test]
fn dealer_weardraw_table() {
    wts_oracle::check_table(
        "truck-dealer-complete",
        "dealer-weardraw",
        |r| {
            let mut g = Rng::from_state([r.get("w") as u32, r.get("x") as u32, r.get("y") as u32, r.get("z") as u32]);
            let v = g.unit();
            let st = g.state();
            vec![("value", wear_value(r.get("s"), r.get("mn"), r.get("mx"), v)), ("st0", st[0] as f64), ("st1", st[1] as f64), ("st2", st[2] as f64), ("st3", st[3] as f64)]
        },
        1e-6,
    );
}
