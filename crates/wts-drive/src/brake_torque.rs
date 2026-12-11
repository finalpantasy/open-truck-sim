//! Brake torque rules as pure functions (behavior spec `brake-torque` sections 2, 3, 4 and 9).
//! Parity: truck-physics-complete 5.6, 5.7, SP-5.
//!
//! Settled rules only (`[code]`/`[data]` rows of the oracle tables BT-1 to BT-8 and the yaw-side
//! table). Open items stay with their callers: the pedal path (section 1, 8 item 5), the trailer
//! service share (9.4 item 5) and the fitted fade shape in `Tuning` (a tuning, not a rule).
//!
//! The ABS gate, speed ratio, curve factor and parking level are used by `wheels.rs`. The rest waits for
//! hooks in `truck.rs` (named in the lane report).
#![allow(dead_code)]

/// Base torque of a wheel when the chassis lists no `brake_rotor_diameter[]` (BT-1), N m.
pub const BASE_NO_ROTOR: f32 = 21000.0;
/// Ambient lapse constant: the map scale (3.1 step 1), `[code]`.
pub const MAP_SCALE: f32 = 19.0;

/// Base torque from a rotor diameter (BT-1, 9.2): `A = d * clamp(0.12 + 0.6 x, 0.3, 0.4) * 1.2e7 * (s/2)^2 * F_d`,
/// `x = (engine_torque - 100) / 700`, `s = clamp(0.0024 + 0.92 m', 0.03, 0.08)`, `m' = (mass_value - 800) / 2200`,
/// `F_d` 2.1991148 (disc) or 1.0995574 (drum, exactly half). Floors, never 0 for a real diameter.
pub fn rotor_base_torque(diameter: f32, disc: bool, engine_torque: f32, mass_value: f32) -> f32 {
    let x = (engine_torque - 100.0) / 700.0;
    let m = (mass_value - 800.0) / 2200.0;
    let s = (0.0024 + 0.92 * m).clamp(0.03, 0.08);
    let f_d = if disc { 2.1991148 } else { 1.0995574 };
    diameter * (0.12 + 0.6 * x).clamp(0.3, 0.4) * 1.2e7 * (s * 0.5) * (s * 0.5) * f_d
}

/// Base torque of one wheel (BT-1): the rotor formula with a diameter, else 21000.
pub fn base_torque(rotor: Option<(f32, bool)>, engine_torque: f32, mass_value: f32) -> f32 {
    match rotor {
        Some((d, disc)) => rotor_base_torque(d, disc, engine_torque, mass_value),
        None => BASE_NO_ROTOR,
    }
}

/// `C(w)` of section 2 (BT-2): `1 + (peak - 1) / (1 + n / ref_rpm)`, `n` the wheel's own speed in rev/min, absolute.
pub fn curve_factor(peak_rel: f32, ref_rpm: f32, omega: f32) -> f32 {
    let n = omega.abs() * (30.0 / std::f32::consts::PI);
    1.0 + (peak_rel - 1.0) / (1.0 + n / ref_rpm)
}

/// Decimal value of the "false" token stock compares an axle's steer flag against (9.2, BT-2).
pub const FALSE_TOKEN: u32 = 32_900_530;

/// An axle is steerable when its steer token is anything but the "false" token (read per axle).
pub fn steerable_axle(token: u32) -> bool {
    token != FALSE_TOKEN
}

/// `beta` (BT-2): `balance` on a steerable axle, `2 - balance` on the others; 1 for every wheel of a
/// vehicle that is not the player's truck (trailer, traffic).
pub fn balance_factor(player_truck: bool, steerable_axle: bool, balance: f32) -> f32 {
    if !player_truck {
        1.0
    } else if steerable_axle {
        balance
    } else {
        2.0 - balance
    }
}

/// Everything of section 2 that is not the speed curve, for one wheel (BT-2): `brake_torque_factor * A * max(0, K_b) * P
/// * inertia_scaling_const * W * beta`. Multiply by [`curve_factor`] for `T_cap`.
#[allow(clippy::too_many_arguments)]
pub fn capacity_base(torque_factor: f32, a: f32, k_b: f32, fade: f32, inertia_scaling: f32, weather: f32, beta: f32) -> f32 {
    torque_factor * a * k_b.max(0.0) * fade * inertia_scaling * weather * beta
}

/// `P` (BT-4): `1 - 0.5 T / T_max`, no clamp: above 1 below 0 degrees (1.025 at -10 with `T_max` 200).
pub fn fade_factor(temperature: f32, max_temperature: f32) -> f32 {
    1.0 - 0.5 * temperature / max_temperature
}

/// Ambient value the brakes start at and cool toward (3.1 step 1): `T_air - max(0, (19 y - 250) * 0.006)`,
/// `y` the body height in map units.
pub fn ambient_temperature(air: f32, height: f32) -> f32 {
    air - ((MAP_SCALE * height - 250.0) * 0.006).max(0.0)
}

/// One step of the brake temperature (BT-5, 3.1): the floor is tested first, then the limit.
/// `speed` is the chassis speed (sign ignored), `level` the service brake level `u_b` before the gates.
#[allow(clippy::too_many_arguments)]
pub fn temperature_step(t: f32, speed: f32, level: f32, dt: f32, ambient: f32, max_t: f32, cooling: f32, warming: f32) -> f32 {
    let t = t + (speed.abs() * level * warming - (t - ambient) * cooling) * dt;
    let t = if t < ambient { ambient } else { t };
    if t > max_t { max_t } else { t }
}

/// Speed ratio of a wheel for the ABS gate (BT-6), in our sign (a rolling wheel has `omega` of the sign of
/// `v_x`): `omega * r / v_x`, exactly 1 when `|v_x| <= 0.5`.
pub fn speed_ratio(omega: f32, radius: f32, v_x: f32) -> f32 {
    if v_x.abs() <= 0.5 { 1.0 } else { omega * radius / v_x }
}

/// Closing thresholds `(first wheel of a pair, second)` (4.2, yaw-side table): a negative yaw component
/// gives `(0.4, 0.8)`; zero or positive gives `(0.8, 0.4)`.
pub fn abs_thresholds(yaw: f32) -> (f32, f32) {
    if yaw < 0.0 { (0.4, 0.8) } else { (0.8, 0.4) }
}

/// ABS gate of one wheel (BT-7, 4.1), as the stored value 0..1: above 0.9 it is open and closes (to 0) when
/// `rho` is strictly below `threshold` and ABS is on; below 0.1 it is closed and opens (to 1) when `rho` is strictly above
/// 0.95, ABS on or off; any other value is left alone.
pub fn abs_gate(gate: f32, rho: f32, threshold: f32, enabled: bool) -> f32 {
    if gate > 0.9 {
        if enabled && rho < threshold { 0.0 } else { gate }
    } else if gate < 0.1 && rho > 0.95 {
        1.0
    } else {
        gate
    }
}

/// Boolean form of [`abs_gate`] for a gate that is only ever 0 or 1.
pub fn abs_open_next(open: bool, rho: f32, threshold: f32, enabled: bool) -> bool {
    abs_gate(if open { 1.0 } else { 0.0 }, rho, threshold, enabled) > 0.5
}

/// Parking-brake wheel set of a truck (truck-physics-complete 5.6 `[code]`): the wheels of non-steered axles; when there
/// are none, the wheels of the powered axles. One entry per wheel, `steerable[i]` / `powered[i]` the flags of wheel `i`'s axle.
pub fn parking_set(steerable: &[bool], powered: &[bool]) -> Vec<bool> {
    let n = steerable.len().min(powered.len());
    if (0..n).any(|i| !steerable[i]) {
        (0..n).map(|i| !steerable[i]).collect()
    } else {
        (0..n).map(|i| powered[i]).collect()
    }
}

/// Cap of one anti-slip brake request (5.7 `[code]`) and the speed ratio above which a driven wheel asks for it.
pub const ANTI_SLIP_CAP: f32 = 0.3;
pub const ANTI_SLIP_RHO: f32 = 1.04;

/// STUB `[RUN TP-14]`: the request size below the 0.3 cap was read only in part (tire-slip Update 9 item 6), so this
/// returns the cap for a spinning wheel (`rho > 1.04`, strict) and 0 otherwise. Replace when the size is read.
pub fn anti_slip_target_stub(rho: f32) -> f32 {
    if rho > ANTI_SLIP_RHO { ANTI_SLIP_CAP } else { 0.0 }
}

/// Anti-slip request of one wheel (5.7 `[code]`): "smoothed by averaging with its previous value each update".
pub fn anti_slip_smooth(previous: f32, target: f32) -> f32 {
    0.5 * (previous + target)
}

/// Requests of the two wheels of a powered axle after the pair rule (5.7 `[code]`): the smaller of the two is subtracted
/// from both, so only the faster wheel is braked.
pub fn anti_slip_pair(a: f32, b: f32) -> (f32, f32) {
    let m = a.min(b);
    (a - m, b - m)
}

/// Anti-slip request after the per-step halving that applies while anti-slip makes no request (BT-7).
pub fn anti_slip_decay(extra: f32) -> f32 {
    extra * 0.5
}

/// Per-wheel service level (4.1, BT-7): `gate * clamp(u_b + e, 0, 1)`.
pub fn service_level(gate: f32, u_b: f32, extra: f32) -> f32 {
    gate * (u_b + extra).clamp(0.0, 1.0)
}

/// Level a wheel is braked with (BT-3): `u = max(u_i, park)` on a wheel in the parking set, `park` being 1 when the
/// "full" flag is set, else the parking level; a wheel outside the set keeps `u_i`.
pub fn wheel_level(u_i: f32, in_parking_set: bool, parking_level: f32, full: bool) -> f32 {
    if in_parking_set { u_i.max(if full { 1.0 } else { parking_level }) } else { u_i }
}

/// Engine brake of a diesel (BT-8): `clamp((rpm - idle - cold_boost) / 600, 0, 1) * engine_torque * engine_brake * level`,
/// 0 when the clutch pedal is above 0. Speeds in rev/min.
pub fn diesel_engine_brake(clutch: f32, rpm: f32, idle: f32, cold_boost: f32, engine_torque: f32, engine_brake: f32, level: f32) -> f32 {
    if clutch > 0.0 {
        return 0.0;
    }
    ((rpm - idle - cold_boost) / 600.0).clamp(0.0, 1.0) * engine_torque * engine_brake * level
}

/// Engine brake of an electric engine (9.3, BT-8): `clamp(rpm / 100, 0, 1) * T_e * engine_brake * level`, `T_e` the motor
/// torque of the electric model; 0 when the clutch pedal is above 0.
pub fn electric_engine_brake(clutch: f32, rpm: f32, motor_torque: f32, engine_brake: f32, level: f32) -> f32 {
    if clutch > 0.0 {
        return 0.0;
    }
    (rpm / 100.0).clamp(0.0, 1.0) * motor_torque * engine_brake * level
}

#[cfg(test)]
mod tests {
    use super::*;

    const RPM: f32 = 30.0 / std::f32::consts::PI;

    /// Rows of a tab-separated oracle table (header dropped) as numbers.
    fn rows(tsv: &str) -> Vec<Vec<f32>> {
        tsv.lines().skip(1).filter(|l| !l.trim().is_empty()).map(|l| l.split('\t').map(|c| c.trim().parse::<f32>().unwrap()).collect()).collect()
    }

    fn near(a: f32, b: f32, rel: f32, what: &str) {
        assert!((a - b).abs() <= rel * b.abs().max(1.0), "{what}: got {a}, table {b}");
    }

    // truck-physics-complete 5.6, 5.7
    #[test]
    fn s9_bt1_base_torque_no_rotor_is_21000() {
        let t = rows(include_str!("../tests/data/brake-base.tsv"));
        let mut n = 0;
        for r in t.iter().filter(|r| r[0] == 0.0) {
            for (i, a) in r[7..11].iter().enumerate() {
                assert_eq!(base_torque(None, r[3], r[4]), *a, "row {r:?} entry {i}");
            }
            n += 1;
        }
        assert_eq!(n, 210);
    }

    #[test]
    fn s9_bt1_base_torque_rotor_formula() {
        // disc_brake[] and brake_rotor_diameter[] are indexed by axle; the table's flags are (row flag, false, true).
        let t = rows(include_str!("../tests/data/brake-base.tsv"));
        let mut n = 0;
        for r in t.iter().filter(|r| r[0] > 0.0) {
            let flags = [r[2] != 0.0, false, true];
            for (k, disc) in flags.into_iter().enumerate() {
                near(rotor_base_torque(r[1], disc, r[3], r[4]), r[7 + k], 2e-5, &format!("A{k} {r:?}"));
            }
            n += 1;
        }
        assert_eq!(n, 210);
        near(rotor_base_torque(0.4, true, 2508.0, 9256.0), 6755.68, 1e-5, "anchor disc");
        near(rotor_base_torque(0.4, false, 2508.0, 9256.0), 3377.84, 1e-5, "anchor drum");
        near(rotor_base_torque(0.4, true, 100.0, 9256.0), 5066.76, 1e-5, "anchor torque 100");
        near(rotor_base_torque(0.4, true, 2508.0, 900.0), 2063.91, 1e-5, "anchor mass 900");
        near(rotor_base_torque(0.4, true, 2508.0, 800.0), 950.02, 1e-5, "anchor floor");
        near(rotor_base_torque(0.4, true, 2508.0, 0.0), 950.02, 1e-5, "anchor mass 0");
    }

    #[test]
    fn s9_bt2_capacity() {
        let t = rows(include_str!("../tests/data/brake-tmax.tsv"));
        assert_eq!(t.len(), 1600);
        for r in &t {
            // wheel player steer0 kb w fade W A peak nc bal btf isc Tcap
            let (wheel, player, steer0) = (r[0] as usize, r[1] != 0.0, steerable_axle(r[2] as u32));
            let beta = balance_factor(player, steer0 && wheel / 2 == 0, r[10]);
            let got = capacity_base(r[11], r[7], r[3], r[5], r[12], r[6], beta) * curve_factor(r[8], r[9], r[4]);
            near(got, r[13], 3e-5, &format!("{r:?}"));
        }
    }

    #[test]
    fn s9_bt2_anchor_rows() {
        let c = |w: f32| curve_factor(1.5, 250.0, w);
        near(c(1.0e9), 1.0, 1e-5, "free spin");
        near(c(0.0), 1.5, 1e-6, "locked curve");
        near(21000.0 * 1.1 * c(0.0), 34650.0, 1e-6, "steer at rest");
        near(21000.0 * 1.1 * c(26.17994), 28875.0, 1e-5, "steer 250 rpm");
        near(21000.0 * 1.1 * c(52.88), 26924.5, 1e-4, "steer 505 rpm");
        near(21000.0 * 1.1 * c(-52.88), 26924.5, 1e-4, "either sign");
        near(21000.0 * 0.9 * c(1000.0), 19141.1, 1e-5, "drive at 1000 rad/s");
        near(21000.0 * 1.0 * c(1000.0), 21267.9, 1e-5, "player flag off");
        assert_eq!(capacity_base(1.0, 21000.0, -1.0, 1.0, 1.0, 1.0, 1.1), 0.0);
        assert_eq!(capacity_base(1.0, 21000.0, 0.0, 1.0, 1.0, 1.0, 1.1), 0.0);
    }

    #[test]
    fn s9_bt3_per_wheel_torque_and_parking() {
        let t = rows(include_str!("../tests/data/brake-wheel.tsv"));
        assert_eq!(t.len(), 216);
        for r in &t {
            // player u park pflag mask w kb T_wheel0 T_wheel1 T_wheel2 T_wheel5
            let player = r[0] != 0.0;
            let mask = r[4] as u32;
            for (col, wheel) in [(7usize, 0usize), (8, 1), (9, 2), (10, 5)] {
                let a = 21000.0;
                let beta = balance_factor(player, wheel / 2 == 0, 1.1);
                let u = wheel_level(r[1], mask >> wheel & 1 == 1, r[2], r[3] != 0.0);
                let got = u * capacity_base(1.0, a, r[6], 1.0, 1.0, 1.0, beta) * curve_factor(1.5, 250.0, r[5]);
                near(got, r[col], 3e-5, &format!("wheel {wheel} {r:?}"));
            }
        }
        // 9.2 anchor: u_i 0.3, park 0.5, rear wheel in the set: 0.5 * 28350; steer wheel outside: 0.3 * 34650.
        assert_eq!(wheel_level(0.3, true, 0.5, false), 0.5);
        assert_eq!(wheel_level(0.3, false, 0.5, false), 0.3);
        assert_eq!(wheel_level(0.3, true, 0.5, true), 1.0);
    }

    #[test]
    fn s9_bt4_fade_unclamped() {
        let t = rows(include_str!("../tests/data/brake-fade.tsv"));
        assert_eq!(t.len(), 16);
        for r in &t {
            near(fade_factor(r[0], r[1]), r[2], 1e-6, &format!("{r:?}"));
        }
        near(fade_factor(37.0, 200.0), 0.9075, 1e-6, "T 37");
        near(fade_factor(152.0, 200.0), 0.62, 1e-6, "T 152");
        assert_eq!(fade_factor(200.0, 200.0), 0.5);
        near(fade_factor(-10.0, 200.0), 1.025, 1e-6, "below 0 C above 1");
    }

    #[test]
    fn s9_bt5_temperature_step() {
        // truck-physics-complete TP23
        let t = rows(include_str!("../tests/data/brake-temp.tsv"));
        assert_eq!(t.len(), 720);
        for r in &t {
            // T0 v u dt amb tmax cool warm T1
            near(temperature_step(r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7]), r[8], 2e-5, &format!("{r:?}"));
        }
        near(temperature_step(37.0, 26.8, 1.0, 1.0 / 60.0, 37.0, 200.0, 0.01, 4.0), 38.787, 1e-4, "anchor 1/60 s");
    }

    #[test]
    fn s3_2_ambient_formula() {
        assert_eq!(ambient_temperature(37.0, 3.8), 37.0);
        near(ambient_temperature(37.0, 33.485), 37.0 - (19.0 * 33.485 - 250.0) * 0.006, 1e-6, "height 33.485");
        assert_eq!(ambient_temperature(37.0, 13.1), 37.0);
    }

    #[test]
    fn s9_bt6_speed_ratio() {
        let t = rows(include_str!("../tests/data/brake-rho.tsv"));
        assert_eq!(t.len(), 42);
        for r in &t {
            // vx w r i rho; the game's sign has a rolling wheel with w < 0 for v_x > 0, ours has them equal.
            near(speed_ratio(-r[1], r[2], r[0]), r[4], 2e-5, &format!("{r:?}"));
        }
        assert_eq!(speed_ratio(60.0, 0.507, 0.5), 1.0);
        assert!(speed_ratio(60.0, 0.507, 0.51) > 59.0);
    }

    fn run_abs(r: &[f32], thresholds: (f32, f32)) -> [f32; 4] {
        // abs gate vx w u extra ...
        let (enabled, gate, vx, w, u, extra) = (r[0] != 0.0, r[1], r[2], r[3], r[4], r[5]);
        let rho = speed_ratio(-w, 0.5, vx);
        let e = anti_slip_decay(extra);
        let g1 = abs_gate(gate, rho, thresholds.0, enabled);
        let g2 = abs_gate(gate, rho, thresholds.1, enabled);
        [g1, g2, service_level(g1, u, e), service_level(g2, u, e)]
    }

    #[test]
    fn s9_bt7_abs_gate_and_input() {
        let t = rows(include_str!("../tests/data/brake-abs.tsv"));
        assert_eq!(t.len(), 810);
        for r in &t {
            // Yaw component zero or positive: first 0.8, second 0.4 (9.2).
            let g = run_abs(r, abs_thresholds(0.0));
            for (k, col) in [6usize, 7, 8, 9].into_iter().enumerate() {
                near(g[k], r[col], 2e-5, &format!("col {col} {r:?}"));
            }
            near(anti_slip_decay(r[5]), r[10], 1e-6, &format!("extra {r:?}"));
        }
    }

    #[test]
    fn s9_bt7_thresholds_are_strict() {
        assert_eq!(abs_gate(1.0, 0.79, 0.8, true), 0.0);
        assert_eq!(abs_gate(1.0, 0.8, 0.8, true), 1.0);
        assert_eq!(abs_gate(1.0, 0.4, 0.4, true), 1.0);
        assert_eq!(abs_gate(0.0, 0.95, 0.8, true), 0.0);
        assert_eq!(abs_gate(0.0, 0.96, 0.8, true), 1.0);
        // ABS off: nothing closes, a closed gate still opens.
        assert_eq!(abs_gate(1.0, 0.0, 0.8, false), 1.0);
        assert_eq!(abs_gate(0.0, 0.96, 0.8, false), 1.0);
        // Anti-slip example: 0.4 halves to 0.2; u_b 0.5 gives 0.7.
        assert!((service_level(1.0, 0.5, anti_slip_decay(0.4)) - 0.7).abs() < 1e-6);
        assert_eq!(service_level(1.0, 0.0, anti_slip_decay(-0.2)), 0.0);
    }

    #[test]
    fn abs_side_by_yaw_sign() {
        let t = rows(include_str!("../tests/data/snapphys-abs-yaw.tsv"));
        assert_eq!(t.len(), 24);
        for r in &t {
            // abs gate vx w u extra yaw gate_first gate_second u_first u_second extra_after
            let g = run_abs(r, abs_thresholds(r[6]));
            for (k, col) in [7usize, 8, 9, 10].into_iter().enumerate() {
                near(g[k], r[col], 2e-5, &format!("col {col} {r:?}"));
            }
        }
        assert_eq!(abs_thresholds(-0.001), (0.4, 0.8));
        assert_eq!(abs_thresholds(0.0), (0.8, 0.4));
        assert_eq!(abs_thresholds(0.5), (0.8, 0.4));
    }

    #[test]
    fn s9_bt8_engine_brake() {
        let t = rows(include_str!("../tests/data/brake-engine.tsv"));
        assert_eq!(t.len(), 224);
        let mut n = [0usize; 2];
        for r in &t {
            // type clutch rpm_w idle boost tq eb lvl etq T_eb
            let rpm = r[2] * RPM;
            if r[0] == 1776064420.0 {
                near(diesel_engine_brake(r[1], rpm, r[3], r[4], r[5], r[6], r[7]), r[9], 1e-4, &format!("diesel {r:?}"));
                n[0] += 1;
            } else {
                near(electric_engine_brake(r[1], rpm, r[8], r[6], r[7]), r[9], 1e-4, &format!("electric {r:?}"));
                n[1] += 1;
            }
        }
        assert_eq!(n, [112, 112]);
    }
}
