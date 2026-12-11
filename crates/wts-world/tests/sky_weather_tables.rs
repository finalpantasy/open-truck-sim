//! Weather state machine against the stock oracle tables (sky-weather-complete W1 W3 W4 W6 S3;
//! tables `oracle/tables/sky-weather-complete/clim-*.tsv`). Every row must match.

use wts_oracle::check_table;
use wts_world::weather::*;

const SPEC: &str = "sky-weather-complete";

fn st(v: f64) -> Weather {
    if v == 0.0 { Weather::Nice } else { Weather::Bad }
}

#[test]
fn clim_choose_and_stamp() {
    for rule in ["clim-choose", "clim-stamp"] {
        check_table(
            SPEC,
            rule,
            |r| {
                let c = choose_transition(r.get("g") as f32, st(r.get("cur")), r.get("th0") != 0.0, r.get("r") as u32, r.get("day") as u32, r.get("frac") as f32);
                vec![("target", (c.target == Weather::Bad) as u8 as f64), ("thunder", c.thunder as u8 as f64), ("tstart", c.start_ms as f64)]
            },
            0.0,
        );
    }
}

// Single precision: the stored value is a rounded f32, so compare at f32 resolution (1e-6 relative on 3e7 s).
#[test]
fn clim_dur() {
    check_table(SPEC, "clim-dur", |r| vec![("d", period_seconds(st(r.get("state")), r.get("f") as f32, r.get("g") as f32, r.get("r") as u32) as f64)], 32.0);
}

#[test]
fn clim_dur_noclim() {
    check_table(SPEC, "clim-dur-noclim", |r| vec![("d", period_seconds_no_climate(st(r.get("state")), r.get("g") as f32, r.get("r") as u32) as f64)], 32.0);
}

#[test]
fn clim_progress() {
    check_table(
        SPEC,
        "clim-progress",
        |r| {
            let now = transition_stamp_ms(r.get("day") as u32, r.get("frac") as f32);
            vec![("t", fade_progress(r.get("start") as u32, now) as f64)]
        },
        1e-4,
    );
}

#[test]
fn clim_skydraw() {
    check_table(
        SPEC,
        "clim-skydraw",
        |r| {
            let len = (r.get("cnt") as usize).min(13);
            let w: Vec<u32> = (0..len).map(|i| r.get(&format!("w{i}")) as u32).collect();
            let count = if r.get("flag") != 0.0 && r.get("clr") > 0.0 { r.get("clr") as usize } else { len };
            vec![("idx", pick_sky_entry(&w, count, r.get("r") as u32).map_or(-1.0, |i| i as f64))]
        },
        0.0,
    );
}

#[test]
fn c1_decision() {
    assert!(!climate_switch_needed("default", Some("default")));
    assert!(climate_switch_needed("default", Some("desert")));
    assert!(!climate_switch_needed("default", None));
}
