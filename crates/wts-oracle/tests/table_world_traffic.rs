//! Traffic tables bound to wts-traffic (specs `traffic`, `traffic-complete`, `parts-traffic-*`).

use wts_traffic::gate::Gate;

/// traffic.md 20.14a gate tick (D-09). Columns: st state, frz frozen, t0 timer, c0 present count P, c4 request count Q (the
/// object's two counts in field order), ta..td the durations D_a..D_d; one tick of dt = 0.25 s (the case file's step).
fn gate(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let mut g = Gate {
        state: r.int("st") as i32,
        frozen: r.int("frz") != 0,
        timer: r.get("t0") as f32,
        d: [r.get("ta") as f32, r.get("tb") as f32, r.get("tc") as f32, r.get("td") as f32],
        present: r.int("c0") as i32,
        asked: r.int("c4") as i32,
    };
    g.tick(0.25);
    vec![("st_out", g.state as f64), ("t_out", g.timer as f64)]
}

#[test]
fn gate_tick_traffic() {
    wts_oracle::check_table("traffic", "traf7-gate", gate, 1e-4);
}

#[test]
fn gate_tick_traffic_complete() {
    wts_oracle::check_table("traffic-complete", "traf7-gate", gate, 1e-4);
}

/// parts-traffic-b-speed section 5: columns s (safety factor), Lf, Ff, Rf -> off_ok (lights may stay off).
fn lights(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let ok = wts_traffic::lights::lights_may_stay_off(r.get("s") as f32, r.get("Lf") as f32, r.get("Ff") as f32, r.get("Rf") as f32);
    vec![("off_ok", ok as u8 as f64)]
}

#[test]
fn lights_rule() {
    wts_oracle::check_table("traffic", "traf-lights", lights, 0.0);
    wts_oracle::check_table("parts-traffic-b-speed", "traf-lights", lights, 0.0);
}

/// parts-traffic-d-junctions section 5: columns v, dec (deceleration_limit), d, p (patience) -> yield.
#[test]
fn yield_room() {
    wts_oracle::check_table("parts-traffic-d-junctions", "junc-yield", |r| {
        let ok = wts_traffic::yield_room::yield_room_ok(r.get("v") as f32, r.get("dec") as f32, r.get("d") as f32, r.get("p") as f32);
        vec![("yield", ok as u8 as f64)]
    }, 0.0);
}

/// parts-traffic-b-speed 2.2: lane word (bits 4 to 7 = k, 8 to 11 = N, the urban bit: see URBAN_BIT;
/// traffic-complete 24: "lane flag bits 4 to 7" and "count nibble bits 8 to 11"), Pdef/Xdef/Pown/Xown limits, R rule limit
/// (0 = none), Vmax, p -> ls.
// open: reader question 12-10 urban bit
const URBAN_BIT: u32 = 0x10_0000;

fn lane_speed_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    use wts_traffic::speed::{lane_speed, LaneLimits};
    let w = r.int("word") as u32;
    let l = LaneLimits {
        posted_default: r.get("Pdef") as f32,
        cap_default: r.get("Xdef") as f32,
        posted_own: r.get("Pown") as f32,
        cap_own: r.get("Xown") as f32,
        urban: w & URBAN_BIT != 0,
        k: ((w >> 4) & 0xf) as u8,
        n: ((w >> 8) & 0xf) as u8,
        no_speed_class: false,
    };
    let rule = if r.get("R") > 0.0 { Some(r.get("R") as f32) } else { None };
    vec![("ls", lane_speed(&l, rule, r.get("Vmax") as f32, r.get("p") as f32) as f64)]
}

#[test]
#[ignore = "reader question 12-10 urban bit"]
fn lane_speed_band() {
    wts_oracle::check_table("parts-traffic-b-speed", "junc-ls", lane_speed_row, 1e-4);
    wts_oracle::check_table("train-spawning", "junc-ls", lane_speed_row, 1e-4);
}

#[test]
#[ignore = "reader question 12-10 urban bit"]
fn lane_speed_band_with_rule() {
    wts_oracle::check_table("parts-traffic-b-speed", "junc-ls-r", lane_speed_row, 1e-4);
}
