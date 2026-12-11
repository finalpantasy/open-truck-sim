//! Money actions against stored stock tables (rules-complete.md R5-6b tow and emergency refuel, DMG-51 row prices;
//! economy.md 11; tables `ocv-money-*`).

use wts_rules::damage_rules::{row_display, row_prices};
use wts_rules::fuel_rules::{emergency_refuel, tow_price_and_time, Tow};

/// An f32 result as its shortest decimal text, parsed back, so it compares exactly with the table text.
fn s(v: f32) -> f64 {
    format!("{v}").parse().unwrap()
}

#[test]
fn money_towprice() {
    wts_oracle::check_table(
        "economy",
        "money-towprice",
        |r| {
            let sq = |x: f64, z: f64| (x as f32) * (x as f32) + (z as f32) * (z as f32);
            let d = sq(r.get("xt"), r.get("zt")).max(sq(r.get("xr"), r.get("zr"))).sqrt();
            let t = Tow { price_base: r.get("tpb") as f32, price_factor: r.get("tpf") as f32, time_base: r.get("ttb") as f32, time_factor: r.get("ttf") as f32, fuel_ratio: r.get("ratio") as f32, refuel_price_factor: r.get("rpf") as f32 };
            let (price, time) = tow_price_and_time(&t, d, r.get("price") as f32, r.get("f") as f32 + r.get("p") as f32, r.get("cap") as f32);
            vec![("price_out", price as f64), ("time_out", s(time))]
        },
        0.0,
    );
}

#[test]
fn money_emergency_refuel() {
    // liters = refuel_fuel_small below 100 L else refuel_fuel; as a fraction of the tank, applied to f 0.
    wts_oracle::check_table("economy", "money-emrgamt", |r| vec![("liters", (emergency_refuel(0.0, r.get("cap") as f32, r.get("big") as f32, r.get("small") as f32) * r.get("cap") as f32) as f64)], 1e-3);
    wts_oracle::check_table("economy", "money-emrgapply", |r| vec![("fnew", s(emergency_refuel(r.get("f") as f32, r.get("cap") as f32, r.get("r") as f32, r.get("r") as f32)))], 0.0);
}

#[test]
fn money_rowprice() {
    wts_oracle::check_table(
        "save-delivery",
        "money-rowprice",
        |r| {
            let (d, u, p) = (r.get("d") as f32, r.get("u") as f32, r.get("p") as f32);
            let f = d.min(1.0 - u);
            let (repair, replace) = row_prices(&[(p, f)]);
            let big_r = r.int("r0") + repair;
            vec![("R", big_r as f64), ("F", (r.int("f0") + replace) as f64), ("meanU", s(row_display(u, big_r))), ("meanF", s(row_display(f, big_r)))]
        },
        0.0,
    );
}
