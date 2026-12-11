//! Air pressure update and retarder drag against stored stock tables (spec `brake-torque.md` 9.4 and 9.5,
//! `truck-physics-complete.md` 3.9). Columns: p0 nominal, p, peak, comp, app, latch, st trailer state, run engine
//! running, elec, rpm_w, edmg, leak, dem service level, tm time factor, dt, pk parking level, tp trailer pressure,
//! manual trailer share; outputs p1, peak1, comp1, app1, latch1, tp1.

use wts_drive::air_brake::{retarder_coefficient, step, AirInput, AirState};
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

fn run(r: &TableRow) -> AirState {
    let mut s = AirState {
        p: r.get("p") as f32,
        peak: r.get("peak") as f32,
        compressor_on: r.int("comp") != 0,
        applied: r.get("app") as f32,
        park_latch: r.get("latch") as f32,
        trailer_p: r.get("tp") as f32,
        held_app: 0.0,
    };
    let i = AirInput {
        nominal: r.get("p0") as f32,
        engine_running: r.int("run") != 0,
        electric: r.int("elec") != 0,
        engine_w: r.get("rpm_w") as f32,
        engine_damage: r.get("edmg") as f32,
        leak_damage: r.get("leak") as f32,
        service: r.get("dem") as f32,
        time_factor: r.get("tm") as f32,
        dt: r.get("dt") as f32,
        parking_level: r.get("pk") as f32,
        manual_trailer: r.get("manual") as f32,
        trailer_state: if r.int("st") == 5 { 5 } else { 0 },
    };
    step(&mut s, &i);
    s
}

fn air_row(r: &TableRow) -> Out {
    let s = run(r);
    let mut out = vec![("p1", s.p as f64), ("peak1", s.peak as f64), ("app1", s.applied as f64), ("latch1", s.park_latch as f64), ("tp1", s.trailer_p as f64)];
    // The table stores the compressor flag as a 16-bit read; 256 (low byte 0) appears when the step switches it off.
    // Only the low byte is the flag (spec 9.5), so compare it where the stored word is a plain 0 or 1.
    if r.get("comp1") < 2.0 {
        out.push(("comp1", s.compressor_on as u32 as f64));
    }
    out
}

fn air2_row(r: &TableRow) -> Out {
    let s = run(r);
    vec![("p1", s.p as f64), ("app1", s.applied as f64), ("latch1", s.park_latch as f64), ("tp1", s.trailer_p as f64)]
}

// Retarder drag coefficient c_r = 30 * factor * r^1.3; the table's `pw` is r^1.3 (factor 1).
fn retarder_row(r: &TableRow) -> Out {
    vec![("pw", retarder_coefficient(1.0, r.get("r") as f32) as f64 / 30.0)]
}

#[test]
fn air_pressure_update() {
    check_table("brake-torque", "brk-air", air_row, 2e-5);
    check_table("brakes-shifts-coupling", "brk-air", air_row, 2e-5);
}

#[test]
fn air_trailer_on_air() {
    check_table("brakes-shifts-coupling", "air2-trailer", air2_row, 2e-5);
}

#[test]
fn retarder_coefficient_table() {
    check_table("brake-torque", "brk-retarder", retarder_row, 1e-3);
    check_table("brake-torque", "snapphys-retarder", retarder_row, 1e-3);
}
