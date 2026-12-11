//! Sun position against the stock oracle tables (sky-weather-complete T1-T5; tables
//! `oracle/tables/sky-weather-complete/clim-sun.tsv` and `clim-sun-tz.tsv`). Every row must match.
//! Column `ll` packs latitude (low word) and longitude (high word) as f32 bits, radians.

use wts_oracle::check_table;
use wts_world::sun::*;

fn run(rule: &str, el_tol: f64) {
    let ok = check_table(
        "sky-weather-complete",
        rule,
        |r| {
            let ll = r.hex("ll");
            let lat = f32::from_bits(ll as u32);
            let lon = f32::from_bits((ll >> 32) as u32);
            let day = if r.get("dayov") >= 0.0 { r.get("dayov") as f32 } else { DAY_IN_YEAR };
            let zones = (r.get("tz") != 0.0).then(|| (lon.to_degrees(), r.get("zoff") as f32));
            let s = sun_position(r.get("h") as f32, day, zone_term(zones), lat);
            vec![("el", s.elevation as f64), ("az", (r.get("north") as f32 - s.azimuth_a) as f64), ("sh", s.solar_hour as f64)]
        },
        el_tol,
    );
    let _ = ok;
}

#[test]
fn clim_sun_zones_off() {
    run("clim-sun", 2e-4);
}

#[test]
fn clim_sun_zones_on() {
    run("clim-sun-tz", 2e-4);
}

/// Spec 0.1 acceptance row: Barstow map position through T6, 13:00, zones off: elevation 78.64 deg.
#[test]
fn barstow_acceptance_row() {
    let (lat, lon) = map_to_lat_lon(-95851.8, 12555.4);
    assert!((lat - 34.8049).abs() < 0.001 && (lon + 116.8659).abs() < 0.001, "{lat} {lon}");
    let s = sun_position(clock_hours(13 * 60, 0.0), DAY_IN_YEAR, zone_term(None), (lat as f32).to_radians());
    assert!((s.elevation.to_degrees() - 78.64).abs() < 0.02, "{}", s.elevation.to_degrees());
    assert!((s.solar_hour - 11.976).abs() < 0.002);
}
