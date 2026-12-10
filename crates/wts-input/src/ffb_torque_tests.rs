//! Tests for `ffb_torque`: the oracle tables of force-feedback.md section 11
//! (copied to `tests/data/`, header kept) and the worked rules of sections 8-9.

use super::*;

struct Table {
    cols: Vec<&'static str>,
    rows: Vec<Vec<f32>>,
}

impl Table {
    fn parse(text: &'static str) -> Table {
        let mut lines = text.lines();
        let cols: Vec<&str> = lines.next().unwrap().split('\t').collect();
        let rows = lines.filter(|l| !l.is_empty()).map(|l| l.split('\t').map(|c| c.parse::<f64>().unwrap_or(f64::NAN) as f32).collect()).collect();
        Table { cols, rows }
    }
    fn get(&self, r: usize, name: &str) -> f32 {
        let c = self.cols.iter().position(|c| *c == name).unwrap_or_else(|| panic!("no column {name}"));
        self.rows[r][c]
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 2e-4 + 2e-3 * b.abs()
}

fn is_none(x: f32) -> bool {
    x >= 3.0e38
}

struct Case {
    set: Settings,
    g: Geometry,
    rec: Record,
    f: Filters,
}

fn case(t: &Table, r: usize) -> Case {
    let c = |n: &str| t.get(r, n);
    let g = Geometry { pressure: c("press"), angle_a: c("ang_a"), angle_b: c("ang_b"), kingpin_offset: c("offs"), tire_radius: c("radius"), tire_width: c("width"), k_off: c("k_off"), k_on: c("k_on"), v_ref: c("vref"), friction_scale: 1.0, max_steer: c("maxsteer"), wheelbase: c("wheelbase"), half_track: c("halftrack") };
    let set = Settings { gain: 1.0, hi_spd: c("hi"), lo_spd: c("lo"), fricton: c("fric"), assist: c("assist_gain"), ..Settings::zero() };
    let rec = Record { speed_kmh: c("speed"), engine_running: c("engine") != 0.0, powered: c("powered") != 0.0, p: [c("latf0"), c("latf1")], w: [c("load0"), c("load1")], mu: [c("mu"), c("mu")], assist_on: c("assist_on") != 0.0, assist_target: c("assist_t"), effects: [EffectInput::default(); 6] };
    let f = Filters { p_fast: [c("latf0"), c("latf1")], p_slow: [c("lats0"), c("lats1")], w_fast: [c("loadf0"), c("loadf1")], w_slow: [c("loads0"), c("loads1")] };
    Case { set, g, rec, f }
}

fn state(t: &Table, r: usize) -> TorqueState {
    let c = |n: &str| t.get(r, n);
    TorqueState { anchor: if is_none(c("anchor")) { None } else { Some(c("anchor")) }, hold: c("hold"), hold_f: c("holdf"), pa: c("pa"), scr: c("scr"), fr_acc: c("fr_acc"), fr_f: c("fr_f"), prev_rate: c("prev_rate"), t: c("outf") }
}

#[test]
fn s5_ff30_tire_deflection_oracle() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-patch.tsv"));
    assert_eq!(t.rows.len(), 48);
    for r in 0..t.rows.len() {
        let k = case(&t, r);
        let d = tire_deflection(&k.g, k.rec.w[0]);
        assert!(close(d, t.get(r, "ret")), "row {r}: {d} vs {}", t.get(r, "ret"));
    }
}

#[test]
fn s10_deflection_worked_example() {
    let g = Geometry::truck(40.0, 5.7, 0.988);
    assert!((tire_deflection(&g, 25000.0) - 0.034116).abs() < 2e-6);
}

#[test]
fn s6_ff32_ff33_aligning_torque_oracle() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-align.tsv"));
    assert_eq!(t.rows.len(), 336);
    for r in 0..t.rows.len() {
        let k = case(&t, r);
        let rho = rho(t.get(r, "dth"), t.get(r, "dt"));
        let m = aligning_torque(&k.g, &k.rec, &k.f, t.get(r, "theta"), rho);
        assert!(close(m, t.get(r, "ret")), "row {r}: {m} vs {}", t.get(r, "ret"));
    }
}

#[test]
fn s6_ff34_standing_scrub_oracle() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-scrub.tsv"));
    assert_eq!(t.rows.len(), 600);
    for r in 0..t.rows.len() {
        let k = case(&t, r);
        let anchor = if is_none(t.get(r, "anchor")) { None } else { Some(t.get(r, "anchor")) };
        let (m, g) = scrub_torque(&k.g, &k.rec, t.get(r, "theta"), t.get(r, "dq"), anchor);
        assert!(close(m, t.get(r, "ret")), "row {r}: {m} vs {}", t.get(r, "ret"));
        assert!(close(g, t.get(r, "anchor_out")), "row {r} anchor: {g} vs {}", t.get(r, "anchor_out"));
    }
}

#[test]
fn s10_scrub_worked_examples() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-scrub.tsv"));
    let k = case(&t, 0);
    let (m, g) = scrub_torque(&k.g, &k.rec, -0.5, -0.001, Some(-0.03));
    assert!((m - 589.82).abs() < 0.6 && (g + 0.46509).abs() < 1e-4, "{m} {g}");
}

#[test]
fn s7_ff41_ff42_ff43_centering_feel_oracle() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-assist.tsv"));
    assert_eq!(t.rows.len(), 2520);
    for r in 0..t.rows.len() {
        let k = case(&t, r);
        let mut st = state(&t, r);
        let q = t.get(r, "theta");
        let a = Angles { theta: q, theta_q: q, d_theta: 0.0, d_q: t.get(r, "dq") };
        let pa = centering_feel(&mut st, &k.set, &k.g, &k.rec, t.get(r, "m"), &a, t.get(r, "anchor"), t.get(r, "dt"));
        assert!(close(pa, t.get(r, "pa_out")) && close(pa, t.get(r, "ret")), "row {r}: pa {pa} vs {}", t.get(r, "pa_out"));
        assert!(close(st.scr, t.get(r, "scr_out")), "row {r}: scr {} vs {}", st.scr, t.get(r, "scr_out"));
    }
}

#[test]
fn s7_feel_worked_examples() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-assist.tsv"));
    let mut k = case(&t, 0);
    let a = Angles { theta: 0.05, theta_q: 0.05, d_theta: 0.0, d_q: 0.0 };
    let go = |k: &Case, engine: bool, v: f32| {
        let mut rec = k.rec;
        rec.engine_running = engine;
        rec.speed_kmh = v;
        let mut st = TorqueState { hold_f: 0.01, scr: 0.02, ..Default::default() };
        centering_feel(&mut st, &k.set, &k.g, &rec, 800.0, &a, 0.0, 0.008333)
    };
    k.set.lo_spd = 0.5;
    k.set.hi_spd = 1.0;
    assert!((go(&k, false, 0.0) - 0.45454).abs() < 1e-3);
    assert!((go(&k, false, 60.0) - 0.45454).abs() < 1e-3);
}

#[test]
// HARNESS START STATE, not the game start (G3: the game starts the scrub filter at 0): the section-10 text omits it and the oracle harness case starts it at 0.02.
fn s7_feel_worked_examples_engine_on() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-assist.tsv"));
    let k = case(&t, 0);
    let a = Angles { theta: 0.05, theta_q: 0.05, d_theta: 0.0, d_q: 0.0 };
    for (v, want) in [(0.0, 0.08543), (60.0, 0.24243)] {
        let mut rec = k.rec;
        rec.engine_running = true;
        rec.speed_kmh = v;
        let mut st = TorqueState { hold_f: 0.01, scr: 0.02, ..Default::default() };
        let pa = centering_feel(&mut st, &k.set, &k.g, &rec, 800.0, &a, 0.0, 0.008333);
        assert!((pa - want).abs() < 1e-3, "v {v}: {pa}");
    }
}

#[test]
fn s8_ff35_ff50_ff53_whole_tick_oracle() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-torque.tsv"));
    assert_eq!(t.rows.len(), 768);
    for r in 0..t.rows.len() {
        let k = case(&t, r);
        let mut st = state(&t, r);
        let (theta, dth, dt) = (t.get(r, "theta"), t.get(r, "dth"), t.get(r, "dt"));
        let prev_q = (((theta as f64) - (dth as f64)) * 1000.0).trunc() / 1000.0;
        let theta_q = quantize(theta);
        let a = Angles { theta, theta_q, d_theta: dth, d_q: theta_q - prev_q as f32 };
        let tv = torque_tick(&mut st, &k.set, &k.g, &k.rec, &k.f, t.get(r, "res"), &a, dt);
        let want = [("anchor_out", st.anchor.unwrap()), ("hold_out", st.hold), ("holdf_out", st.hold_f), ("pa_out", st.pa), ("scr_out", st.scr), ("fr_acc_out", st.fr_acc), ("fr_f_out", st.fr_f), ("prev_rate_out", st.prev_rate), ("outf_out", st.t)];
        for (name, got) in want {
            assert!(close(got, t.get(r, name)), "row {r} {name}: {got} vs {}", t.get(r, name));
        }
        assert!(close(tv, t.get(r, "ret")), "row {r} ret");
    }
}

/// The out table's fixed harness: first torque row, speed 30, engine on, no
/// assist, all kept state zero, dt 0.008333, no effects (`fx` = 0 rows).
fn out_harness(o: &Table, r: usize, tq: &Table) -> (WheelFfb, Settings, Geometry, Vec<f32>) {
    let mut k = case(tq, 0);
    k.rec.speed_kmh = o.get(r, "speed");
    k.rec.engine_running = o.get(r, "engine") != 0.0;
    k.rec.assist_on = false;
    let mut w = WheelFfb::new();
    w.timer = o.get(r, "fade");
    w.filt = k.f;
    w.rec = k.rec;
    let pq = o.get(r, "prevq");
    w.prev = if is_none(pq) { None } else { Some((pq, pq)) };
    let set = Settings { gain: o.get(r, "gain"), jisteer: o.get(r, "jisteer"), steer_dz: o.get(r, "dz"), steer_func: o.get(r, "func"), engine: 0.5, surface: 0.2, collis: 1.0, bumps: 1.0, gearbox: 0.32, undrstr: 0.5, ..k.set };
    // G2: n = 3 is the harness's three-point table, not a stock one.
    let lut: Vec<f32> = if o.get(r, "n") == 3.0 { vec![0.1, 0.5, 0.9] } else { Vec::new() };
    // G2: every effect magnitude is fx x factor; periods, durations, gains and the kept state are fixed.
    let fx = o.get(r, "fx");
    let e = |m: f32, per: f32, dur: f32, counter: u32| EffectInput { magnitude: fx * m, period_us: per, duration_us: dur, counter };
    w.rec.effects = [e(0.3, 120_000.0, 0.0, 0), e(0.4, 56_250.0, 0.0, 0), e(0.2, 70_000.0, 210_000.0, 1), e(0.0625, 70_000.0, 210_000.0, 1), e(0.7, 114_041.0, 0.0, 0), e(0.25, 55_000.0, 0.0, 0)];
    w.phase = [0.2, 0.3, 0.6, 0.0, 0.9, 0.7];
    w.remaining = [100_000.0, 0.0];
    w.last_counter = [1, 0];
    (w, set, k.g, lut)
}

#[test]
// G5: the fx = 0 rows depend on silent collision and bump skipping their block (remaining frozen).
fn s9_ff27_ff29_ff60_ff61_ff64_output_oracle_with_effects() {
    let o = Table::parse(include_str!("../tests/data/fable-ffb-out.tsv"));
    let tq = Table::parse(include_str!("../tests/data/fable-ffb-torque.tsv"));
    assert_eq!(o.rows.len(), 1536);
    let mut n = 0;
    for r in 0..o.rows.len() {
        n += 1;
        let (mut w, set, g, lut) = out_harness(&o, r, &tq);
        let out = w.update(&set, &g, &lut, o.get(r, "x"), 0.008333);
        assert!((out.o - o.get(r, "out")).abs() <= 0.0011, "row {r}: O {} vs {}", out.o, o.get(r, "out"));
        assert!((out.theta_q - o.get(r, "thetaq")).abs() < 1e-6, "row {r} theta_q");
        assert!((out.theta - o.get(r, "theta")).abs() < 1e-5, "row {r} theta");
        assert!(close(out.torque, o.get(r, "torque_f")), "row {r}: T {} vs {}", out.torque, o.get(r, "torque_f"));
        let res_want = o.get(r, "res_out");
        assert!(if is_none(res_want) { is_none(w.res) } else { close(w.res, res_want) }, "row {r} res");
        assert!((w.timer - o.get(r, "fade_out")).abs() < 1e-5, "row {r} fade timer");
        assert!(close(w.phase[ENGINE], o.get(r, "eng_phase")), "row {r} engine phase");
        assert!((w.remaining[0] - o.get(r, "coll_left")).abs() < 1.0 && (w.remaining[1] - o.get(r, "bump_left")).abs() < 1.0, "row {r} remaining");
    }
    assert_eq!(n, 1536);
}



#[test]
fn s9_ff65_directinput_oracle() {
    let t = Table::parse(include_str!("../tests/data/fable-ffb-di.tsv"));
    assert_eq!(t.rows.len(), 64);
    for r in 0..t.rows.len() {
        // `scale` in the table is 10000 / N.
        let n = 10000.0 / t.get(r, "scale");
        let c = constant_force(t.get(r, "val"), n, t.get(r, "dur") as u32);
        assert_eq!(c.magnitude as f32, t.get(r, "magnitude"), "row {r}");
        assert_eq!(c.size as f32, t.get(r, "size"));
        assert_eq!(c.flags as f32, t.get(r, "flags"));
        assert_eq!(c.duration as f32, t.get(r, "duration"), "row {r} duration");
        assert_eq!(c.direction as f32, t.get(r, "direction"));
    }
}

#[test]
fn s9_ff65_directinput_worked_examples() {
    assert_eq!(constant_force(-12.0, 10.0, 0).magnitude, -10000);
    assert_eq!(constant_force(-12.0, 20.0, 0).magnitude, -6000);
    assert_eq!(constant_force(5.0, 0.0, 0).magnitude, 5000, "N = 0 falls back to 10");
    assert_eq!(constant_force(1.0, 10.0, 0).duration, u32::MAX);
}

#[test]
fn s9_ff64_device_curve() {
    let lut = [0.1, 0.5, 0.9]; // synthetic table, not a stock one
    assert!((device_curve(-1.0, &lut) - 0.9).abs() < 1e-6);
    assert!((device_curve(0.25, &lut) - 0.3).abs() < 1e-6);
    assert_eq!(device_curve(-0.3, &[]), 0.3);
    assert_eq!(device_curve(0.3, &[0.7]), 0.3, "fewer than two values: no table");
}

#[test]
fn s9_ff60_gain_applied_once_at_output() {
    // Zero torque (engine running, centered, standing): only the understeer
    // square wave (phase 0 = +magnitude) contributes, with its own gain.
    let set = Settings { gain: 5.0, undrstr: 0.5, ..Settings::default() };
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut rec = Record { engine_running: true, ..Default::default() };
    rec.effects[UNDERSTEER] = EffectInput { magnitude: 0.2, period_us: 100_000.0, ..Default::default() };
    let mut w = WheelFfb::new();
    w.timer = 0.0;
    w.push_record(&rec, 0.0083);
    let out = w.update(&set, &g, &[], 0.0, 0.008333);
    // V = 0.2 x 0.5 = 0.1; O = 0.1 x gain 5 (not 5 x 0.5 x 5).
    assert!((out.o - 0.5).abs() < 1e-3, "{}", out.o);
    // Gain 5 saturates V at 1: |O| up to 5.
    rec.effects[UNDERSTEER].magnitude = 5.0;
    let mut w = WheelFfb::new();
    w.timer = 0.0;
    w.push_record(&rec, 0.0083);
    assert!((w.update(&set, &g, &[], 0.0, 0.008333).o - 5.0).abs() < 1e-3);
}

#[test]
fn s9_ff61_fade_in_ramp() {
    let set = Settings { gain: 1.0, undrstr: 1.0, ..Settings::default() };
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut rec = Record { engine_running: true, ..Default::default() };
    rec.effects[UNDERSTEER] = EffectInput { magnitude: 0.5, period_us: 1e9, ..Default::default() };
    let mut w = WheelFfb::new();
    w.push_record(&rec, 0.0083);
    let first = w.update(&set, &g, &[], 0.0, 0.008333).o;
    assert_eq!(first, 0.0, "fade starts at 0");
    let second = w.update(&set, &g, &[], 0.0, 0.008333).o;
    assert!((second - 0.5 * 0.008333).abs() < 1.5e-3, "{second}");
    let mut last = 0.0;
    for _ in 0..130 {
        last = w.update(&set, &g, &[], 0.0, 0.008333).o;
    }
    assert!((last - 0.5).abs() < 1e-3, "full after one second: {last}");
}

#[test]
fn s9_ff62_waves_phase_and_reset() {
    let set = Settings { gain: 1.0, gearbox: 1.0, undrstr: 1.0, surface: 1.0, engine: 1.0, ..Settings::default() };
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut rec = Record { engine_running: true, ..Default::default() };
    // period 33,000 us: the phase advances by 0.2525 per update (8,333 us);
    rec.effects[GEARBOX] = EffectInput { magnitude: 0.5, period_us: 33_000.0, ..Default::default() };
    let mut w = WheelFfb::new();
    w.timer = 0.0;
    w.push_record(&rec, 0.0083);
    // saw: (2 phase - 1) x mag, phase before advance: 0, .2525, .505, .7576, then wrapped .0101
    let want = [-0.5, -0.2475, 0.005, 0.2575, -0.4899];
    for (i, e) in want.iter().enumerate() {
        let o = w.update(&set, &g, &[], 0.0, 0.008333).o;
        assert!((o - e).abs() < 2e-3, "step {i}: {o} vs {e}");
    }
    // magnitude below 1e-6 gives 0 and resets the phase
    rec.effects[GEARBOX].magnitude = 0.0;
    w.push_record(&rec, 0.0083);
    w.update(&set, &g, &[], 0.0, 0.008333);
    assert_eq!(w.phase[GEARBOX], 0.0);
    // square (understeer): +1 below phase 0.5, -1 after
    rec.effects[GEARBOX] = EffectInput::default();
    rec.effects[UNDERSTEER] = EffectInput { magnitude: 0.4, period_us: 33_000.0, ..Default::default() };
    w.push_record(&rec, 0.0083);
    let got: Vec<f32> = (0..4).map(|_| w.update(&set, &g, &[], 0.0, 0.008333).o).collect();
    let want = [0.4, 0.4, -0.4, -0.4];
    for i in 0..4 {
        assert!((got[i] - want[i]).abs() < 2e-3, "square {i}: {got:?}");
    }
}

#[test]
fn s9_ff62_engine_effect_fades_with_torque_and_sine() {
    let set = Settings { gain: 1.0, engine: 1.0, ..Settings::default() };
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut rec = Record { engine_running: true, ..Default::default() };
    // period 33,000 us: phases 0, .2525 -> sine 0, ~1
    rec.effects[ENGINE] = EffectInput { magnitude: 0.3, period_us: 33_000.0, ..Default::default() };
    let mut w = WheelFfb::new();
    w.timer = 0.0;
    w.push_record(&rec, 0.0083);
    let a = w.update(&set, &g, &[], 0.0, 0.008333);
    let b = w.update(&set, &g, &[], 0.0, 0.008333);
    assert!(a.o.abs() < 1e-3);
    // |T| = 0 -> clamp to 0.5 -> factor 1.0
    assert!((b.o - 0.3).abs() < 2e-3, "{}", b.o);
}

#[test]
// G5: time left tested after the retrigger, value from the phase before the advance, then the countdown.
fn s9_ff62_collision_lasts_its_duration_and_retriggers() {
    let set = Settings { gain: 1.0, collis: 1.0, ..Settings::default() };
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut rec = Record { engine_running: true, ..Default::default() };
    // 20,000 us: three updates (8,333 us each) see time left, the fourth does not.
    rec.effects[COLLISION] = EffectInput { magnitude: 0.3, period_us: 1e9, duration_us: 20_000.0, counter: 1 };
    let mut w = WheelFfb::new();
    w.timer = 0.0;
    w.push_record(&rec, 0.0083);
    let got: Vec<f32> = (0..4).map(|_| w.update(&set, &g, &[], 0.0, 0.008333).o).collect();
    assert!(got[..3].iter().all(|o| (o - 0.3).abs() < 2e-3) && got[3] == 0.0, "{got:?}");
    // same counter: stays off; new counter: on again
    assert_eq!(w.update(&set, &g, &[], 0.0, 0.008333).o, 0.0);
    rec.effects[COLLISION].counter = 2;
    w.push_record(&rec, 0.0083);
    assert!((w.update(&set, &g, &[], 0.0, 0.008333).o - 0.3).abs() < 2e-3);
}

#[test]
fn s4_ff29b_input_conditioning() {
    let mut w = WheelFfb::new();
    // engine running: fast k = 0.1 / (0.08 + 0.1); slow k = 0.1 / 0.638
    let rec = Record { engine_running: true, p: [100.0, 300.0], w: [100.0, 100.5], ..Default::default() };
    w.push_record(&rec, 0.1);
    let (kf, ks) = (0.1f32 / 0.18, 0.1f32 / 0.638);
    assert!((w.filt.p_fast[0] - kf * 100.0).abs() < 1e-3, "|P0-P1| >= 1: no blend");
    assert!((w.filt.p_slow[1] - ks * 300.0).abs() < 1e-3);
    // load pair differs by 0.5 < 1: both move toward the mean, 100.125 / 100.375
    assert!((w.filt.w_fast[0] - kf * 100.125).abs() < 1e-3 && (w.filt.w_fast[1] - kf * 100.375).abs() < 1e-3);
    // engine off: T = 0.2 s
    let mut w = WheelFfb::new();
    w.push_record(&Record { p: [10.0, 500.0], ..Default::default() }, 0.1);
    assert!((w.filt.p_fast[0] - 10.0 * 0.1 / 0.3).abs() < 1e-3);
}

#[test]
fn s4_ff29b_braking_fade() {
    let set = Settings::default();
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut w = WheelFfb::new();
    w.push_record(&Record { speed_kmh: 100.0, p: [100.0, 300.0], ..Default::default() }, 0.1);
    w.update(&set, &g, &[], 0.0, 0.01);
    // -0.05 km/h in 0.01 s = -5: both P multiplied by 1 - 0.1 x 5 = 0.5
    let before = w.filt;
    w.push_record(&Record { speed_kmh: 99.95, p: [100.0, 300.0], ..Default::default() }, 0.1);
    let want = before.p_fast[0] + (0.1 / 0.3) * (50.0 - before.p_fast[0]);
    assert!((w.filt.p_fast[0] - want).abs() < 2e-3, "{:?}", w.filt);
}

#[test]
fn s3_ff4_update_under_a_millisecond_does_nothing() {
    let set = Settings::default();
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut w = WheelFfb::new();
    let a = w.update(&set, &g, &[], 0.5, 0.008333);
    let t = w.timer;
    let b = w.update(&set, &g, &[], -0.5, 0.0005);
    assert_eq!(a, b);
    assert_eq!(t, w.timer);
}

#[test]
fn s4_ff28_ff29_wheel_angle() {
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut s = Settings::default();
    assert!((wheel_angle(&s, &g, -1.0) - 0.6981317).abs() < 1e-6);
    s.jisteer = 1.0;
    assert!((wheel_angle(&s, &g, -1.0) + 0.6981317).abs() < 1e-6);
    s.jisteer = 0.0;
    s.steer_dz = 0.1;
    assert_eq!(wheel_angle(&s, &g, 0.1), -0.0);
    assert!((wheel_angle(&s, &g, 0.55) + 0.5 * 0.6981317).abs() < 1e-5);
    s.steer_dz = 1.0;
    assert_eq!(wheel_angle(&s, &g, 0.9).abs(), 0.0, "1 - d < 1e-5 gives 0");
    assert_eq!(quantize(0.69813), 0.698);
    assert_eq!(quantize(-0.69813), -0.698);
}

#[test]
fn s1_ff10_ff11_ff12_constants() {
    let g = Geometry::truck(40.0, 5.7, 0.988);
    assert!((g.max_steer - 0.6981317).abs() < 1e-6);
    assert!((g.angle_a - 0.0349066).abs() < 1e-6 && (g.angle_b - 0.1308997).abs() < 1e-6);
    let c = Geometry::car(30.0, 3.0, 0.8);
    assert_eq!((c.pressure, c.k_off, c.k_on, c.v_ref, c.friction_scale), (4.0, 16.1, 1000.0, 150.0, 0.5));
    let s = Settings::default();
    assert_eq!((s.gain, s.hi_spd, s.lo_spd, s.gearbox), (5.0, 1.0, 0.5, 0.32));
}

#[test]
fn s9_ff64_stock_device_tables_g1() {
    use super::ffb_lut::*;
    for t in [&LG_GXX, &LG_G92X, &LG_DF, &TM_T150, &TM_T248] {
        assert_eq!(t.len(), 101);
        assert!(t.iter().all(|v| (0.0..=1.0).contains(v)) && t[100] == 1.0);
    }
    // The spec text puts 0.8981 at index 89; its own full list has it at index 83 (spec inconsistency, reported).
    assert_eq!((LG_GXX[0], LG_GXX[23], LG_GXX[83], LG_GXX[99]), (0.0928, 0.4992, 0.8981, 0.9941));
    assert_eq!((LG_G92X[0], LG_G92X[4], LG_G92X[50], LG_G92X[99]), (0.003, 0.040, 0.500, 0.990));
    assert_eq!((LG_DF[0], LG_DF[12], LG_DF[50], LG_DF[90]), (0.0050, 0.3200, 0.6780, 0.9100));
    assert_eq!((TM_T150[3], TM_T150[13], TM_T150[50], TM_T150[99]), (0.3300, 0.4500, 0.6420, 0.9900));
    assert_eq!((TM_T248[30], TM_T248[50], TM_T248[80]), (0.1200, 0.3000, 0.7200));
    // FF-64 with n = 101: p = 100 |V|
    assert!((device_curve(0.835, &LG_GXX) - (0.8981 + 0.5 * (0.9042 - 0.8981))).abs() < 1e-5);
}

#[test]
fn s4_g3_start_state_is_zero_and_anchor_none() {
    let w = WheelFfb::new();
    assert_eq!((w.st.scr, w.st.pa, w.st.hold_f, w.st.t, w.st.fr_acc, w.timer), (0.0, 0.0, 0.0, 0.0, 0.0, 1.0));
    assert!(w.st.anchor.is_none() && w.res == NONE);
    assert_eq!(w.filt, Filters::default());
}

#[test]
fn s4_ff29b_conditioning_oracle_g4() {
    let t = Table::parse(include_str!("../tests/data/ocv-ffb-cond.tsv"));
    assert_eq!(t.rows.len(), 1667, "every 7th row of the 11,664-row table, header kept");
    for r in 0..t.rows.len() {
        let c = |n: &str| t.get(r, n);
        let mut w = WheelFfb::new();
        // The case's filter start state (harness values; the game starts at zero, G3).
        w.filt = Filters { p_fast: [300.0, -200.0], p_slow: [250.0, -150.0], w_fast: [25000.0, 26000.0], w_slow: [24000.0, 27000.0] };
        w.v_prev = c("vprev");
        w.dt_prev = 0.008333;
        let rec = Record { speed_kmh: c("speed"), engine_running: c("engine") != 0.0, p: [c("p0"), c("p1")], w: [c("w0"), c("w1")], ..Default::default() };
        let dt_g = (8333.0 - c("tg")) * 1e-6;
        w.push_record(&rec, dt_g);
        let want = [(w.filt.p_fast[0], "pf0"), (w.filt.p_fast[1], "pf1"), (w.filt.w_fast[0], "wf0"), (w.filt.w_fast[1], "wf1"), (w.filt.p_slow[0], "ps0"), (w.filt.p_slow[1], "ps1"), (w.filt.w_slow[0], "ws0"), (w.filt.w_slow[1], "ws1")];
        for (got, name) in want {
            assert!(close(got, c(name)), "row {r} {name}: {got} vs {}", c(name));
        }
    }
}

#[test]
fn s9_ff25_gearbox_grind_input_oracle() {
    let t = Table::parse(include_str!("../tests/data/ocv-ffb5-grind.tsv"));
    assert_eq!(t.rows.len(), 9);
    for r in 0..t.rows.len() {
        let c = |n: &str| t.get(r, n);
        let (mag, per) = grind_input(c("g"), c("grng"), c("gexp"), c("pexp"), 44_000.0, 350_000.0);
        assert!(close(mag, c("grind_mag")), "row {r} magnitude {mag}");
        match per {
            Some(p) => assert!((p as f32 - c("grind_per")).abs() <= 2.0, "row {r} period {p} vs {}", c("grind_per")),
            None => assert_eq!(c("grind_per"), 0.0, "row {r}: period untouched"),
        }
    }
}

#[test]
fn s9_ff62_g5_silent_effect_oracle() {
    let t = Table::parse(include_str!("../tests/data/ocv-ffb6-silent.tsv"));
    assert_eq!(t.rows.len(), 2304);
    let tq = Table::parse(include_str!("../tests/data/fable-ffb-torque.tsv"));
    for r in 0..t.rows.len() {
        let c = |n: &str| t.get(r, n);
        let mut k = case(&tq, 0);
        k.rec.speed_kmh = c("speed");
        k.rec.engine_running = c("engine") != 0.0;
        k.rec.assist_on = false;
        let mut w = WheelFfb::new();
        w.timer = c("fade");
        w.filt = k.f;
        w.rec = k.rec;
        let set = Settings { gain: c("gain"), engine: 0.5, surface: 0.2, collis: 1.0, bumps: 1.0, gearbox: 0.32, undrstr: 0.5, ..k.set };
        // Magnitude factors, periods and durations of the G2 case; the magnitude columns are 0 / 1.
        let e = |m: f32, f: f32, per: f32, dur: f32| EffectInput { magnitude: m * f, period_us: per, duration_us: dur, counter: 1 };
        w.rec.effects = [e(c("me"), 0.3, 120_000.0, 0.0), e(c("ms"), 0.4, 56_250.0, 0.0), e(c("mc"), 0.2, 70_000.0, 210_000.0), e(c("mb"), 0.0625, 70_000.0, 210_000.0), e(c("mg"), 0.7, 114_041.0, 0.0), e(c("mu"), 0.25, 55_000.0, 0.0)];
        w.phase = [0.2, 0.3, 0.6, 0.4, 0.9, 0.7];
        w.remaining = [c("cr"), c("br")];
        w.last_counter = [c("cl") as u32, c("bl") as u32];
        w.prev = None;
        w.update(&set, &k.g, &[], c("x"), 0.008333);
        let names = ["eng_ph", "surf_ph", "coll_ph", "bump_ph", "grind_ph", "und_ph"];
        for (i, n) in names.iter().enumerate() {
            assert!((w.phase[i] - c(n)).abs() < 1e-4, "row {r} {n}: {} vs {}", w.phase[i], c(n));
        }
        assert!((w.remaining[0] - c("coll_left")).abs() < 1.0 && (w.remaining[1] - c("bump_left")).abs() < 1.0, "row {r} remaining {:?} vs {} {}", w.remaining, c("coll_left"), c("bump_left"));
        assert_eq!((w.last_counter[0] as f32, w.last_counter[1] as f32), (c("coll_last"), c("bump_last")), "row {r} last seen");
    }
}

#[test]
fn s9_ff62_g5_trigger_while_silent_fires_on_first_loud_update() {
    let set = Settings { gain: 1.0, collis: 1.0, ..Settings::default() };
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut rec = Record { engine_running: true, ..Default::default() };
    rec.effects[COLLISION] = EffectInput { magnitude: 0.0, period_us: 1e9, duration_us: 50_000.0, counter: 5 };
    let mut w = WheelFfb::new();
    w.timer = 0.0;
    w.push_record(&rec, 0.0083);
    assert_eq!(w.update(&set, &g, &[], 0.0, 0.008333).o, 0.0);
    assert_eq!((w.last_counter[0], w.remaining[0]), (0, 0.0), "the silent frame did not consume the trigger");
    rec.effects[COLLISION].magnitude = 0.3;
    w.push_record(&rec, 0.0083);
    let o = w.update(&set, &g, &[], 0.0, 0.008333).o;
    assert!((o - 0.3).abs() < 2e-3, "{o}");
    assert_eq!(w.last_counter[0], 5);
    assert!((w.remaining[0] - (50_000.0 - 8333.0)).abs() < 1.0);
}

#[test]
fn s9_ff62_g5_engine_flag_off_is_silent() {
    let set = Settings { gain: 1.0, engine: 1.0, ..Settings::default() };
    let g = Geometry::truck(40.0, 5.7, 0.988);
    let mut rec = Record { engine_running: false, ..Default::default() };
    rec.effects[ENGINE] = EffectInput { magnitude: 0.5, period_us: 33_000.0, ..Default::default() };
    let mut w = WheelFfb::new();
    w.timer = 0.0;
    w.phase[ENGINE] = 0.25;
    w.push_record(&rec, 0.0083);
    w.update(&set, &g, &[], 0.0, 0.008333);
    assert_eq!(w.phase[ENGINE], 0.0);
}
