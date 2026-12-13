//! One switch point per translated stock function. When `wts-translated` was built from the player's own
//! executable (`ROADWRIGHT_GAME_DIR` at build time), the simulation runs the translated stock function;
//! without a game it runs our clean rule (the functions named in each doc line, which stay the tested
//! reference). [`log_path`] prints once which path is live.
//!
//! Where a translated function stops (`Trap`), the clean rule answers that call: the electric engine brake
//! (its motor-torque routine is not translated) and the stock index checks (the clean rules return their own
//! "no value" there).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;

use crate::drivetrain_engine::{self, Kind};
use crate::{mass, phys_rules, tire_slip, wheels};
pub use wts_translated::live::{LateralConsts, LateralWheel};
use wts_translated::live;

/// True when the translated stock functions run.
pub const fn stock_live() -> bool {
    wts_translated::available()
}

/// Which path runs, for the startup log.
pub fn path() -> String {
    if stock_live() {
        "drive physics: stock functions translated from the player's executable (spring curve, damper, z_cg, inertia length, \
         engine brake, slip q, lateral slip step, align torque; tire rho with wheel radius has a switch but no caller yet; brake \
         fade has a switch, off while the air temperature is unread; effective throttle, brake temperature, anti-slip step, weather grip, road wetness, the automatic-shift clutch closing rate; clutch strength and the implicit engine update have switches but no caller yet)"
            .into()
    } else {
        format!("drive physics: clean implementations (no translation: {})", wts_translated::STATUS.trim())
    }
}

/// Unexpected stops of the translated functions since start (each falls back to our rule for that call; the first
/// stop of each function is logged). Expected stops (electric engine brake, the z_cg index check) are not counted.
pub fn trap_total() -> u32 {
    live::trap_total()
}

/// Print [`path`] once per process.
pub fn log_path() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| eprintln!("{}", path()));
}

/// Spring curve 6.1. Clean: `phys_rules::spring_curve`.
pub fn spring_curve(x: f32) -> f32 {
    live::spring_curve(&wheels::SPRING_CURVE, 20.0, x).unwrap_or_else(|| wheels::spring_curve(x))
}

/// Damper force 6.3. Clean: `phys_rules::damper_force`.
pub fn damper_force(c: f32, v_c: f32, r_reb: f32, s_hi: f32) -> f32 {
    live::damper_force(c, v_c, r_reb, s_hi).unwrap_or_else(|| phys_rules::damper_force(c, v_c, r_reb, s_hi))
}

/// Brake fade factor `P` (brake-torque 3.3). Clean: `brake_torque::fade_factor`. Off in the truck while the air
/// temperature is unread (`Truck::brake_fade`).
pub fn brake_fade(t: f32, t_max: f32) -> f32 {
    live::brake_fade(t, t_max).unwrap_or_else(|| crate::brake_torque::fade_factor(t, t_max))
}

/// `z_cg` 11.4. Clean: `mass::z_cg`.
pub fn z_cg(kerb: &[f32], axle_z: &[f32], n_wheels: usize) -> Option<f32> {
    if stock_live() { live::z_cg(kerb, axle_z, n_wheels) } else { mass::z_cg(kerb, axle_z, n_wheels) }
}

/// Inertia box length 11.7 (two wheels per axle at `axle_z`). Clean: `mass::inertia_length`.
pub fn inertia_length(axle_z: &[f32]) -> f32 {
    live::inertia_length(axle_z).unwrap_or_else(|| mass::inertia_length(axle_z))
}

/// Wheel to ground speed ratio (tire-slip Round 4 section 6; the translation reads the radius through the stock
/// wheel-radius accessor). Clean: `tire_slip::wheel_ground_ratio`.
pub fn wheel_ground_ratio(v_along: f32, omega: f32, radius: f32) -> f32 {
    live::tire_rho(v_along, omega, radius).unwrap_or_else(|| tire_slip::wheel_ground_ratio(v_along, omega, radius))
}

/// Engine brake torque 3.8 / BT-8: `omega` engine speed in rad/s, `idle` in rev/min, `cold_boost` the cold-start
/// addition to idle. Clean: `drivetrain_engine::engine_brake` (always for an electric engine).
#[allow(clippy::too_many_arguments)]
pub fn engine_brake(kind: Kind, omega: f32, p: f32, level: f32, idle: f32, cold_boost: f32, t_max: f32, engine_brake: f32, electric_x: f32) -> f32 {
    let token = match kind {
        Kind::Diesel => Some("diesel"),
        Kind::Petrol => Some("petrol"),
        Kind::Electric => None,
    };
    token
        .and_then(|t| live::engine_brake(wts_formats::token(t), omega, p, level, idle, cold_boost, t_max, engine_brake))
        .unwrap_or_else(|| {
            let rpm = omega * wheels::RPM;
            drivetrain_engine::engine_brake(kind, rpm, p, level, idle + cold_boost, t_max, engine_brake, electric_x)
        })
}

/// Combined slip ratio q (tire-slip B) from the contact velocity (`v_x` along, `v_y` across), wheel speed and
/// radius. Clean: `tire_slip::slip_ratio_q` of `s_x = v_x + r * omega`, `s_y = v_y`.
pub fn slip_q(v_x: f32, v_y: f32, omega: f32, radius: f32, fr: &tire_slip::Friction) -> f32 {
    live::slip_q(v_y, v_x, omega, radius, fr.kinetic, fr.stat)
        .unwrap_or_else(|| tire_slip::slip_ratio_q(v_x + radius * omega, v_y, fr))
}

/// Lateral bristle step of every wheel (tire-slip D3): new bristle `z_out` and lateral force `f_out` per wheel.
/// Clean: `lateral_step_clean`.
pub fn lateral_step(w: &[LateralWheel], k: &LateralConsts, z_out: &mut [f32], f_out: &mut [f32]) {
    if live::slip_lateral(w, k, z_out, f_out).is_none() {
        lateral_step_clean(w, k, z_out, f_out);
    }
}

/// Our lateral step from the D3 rules: deflection (step 1), side average over touching wheels (step 2), force with
/// the stiffness factor and chassis scale (step 3). A wheel off the ground keeps its bristle and has no force here
/// (the caller relaxes it with its contact-hold timer).
pub fn lateral_step_clean(w: &[LateralWheel], k: &LateralConsts, z_out: &mut [f32], f_out: &mut [f32]) {
    let n = w.len();
    let mut touching = [false; live::MAX_WHEELS];
    for (i, x) in w.iter().enumerate() {
        touching[i] = x.touching;
        z_out[i] = if x.touching {
            let sigma = k.stiffness * x.q / (x.mu_k_y * x.mu_k_y);
            (x.z + k.step * x.slip) / (1.0 + k.step * sigma)
        } else {
            x.z
        };
    }
    tire_slip::side_average(&mut z_out[..n], &touching[..n], k.side_mask);
    let scale = tire_slip::lateral_scale(k.chassis_type as u32, n);
    for (i, x) in w.iter().enumerate() {
        f_out[i] = if x.touching {
            let z = z_out[i];
            -x.load * (tire_slip::lateral_stiffness_factor(z) * k.stiffness * z + k.damping * (z - x.z) + k.viscous * k.grip * x.slip) * scale
        } else {
            0.0
        };
    }
}


/// Effective throttle 3.5: `(u_eff, cut after)`. `omega` is the engine speed in rad/s (`i.rpm` in rev/min) and `curve`
/// the torque table (the stock function also computes the 3.6 torque from it, which this switch does not use). AdBlue
/// level and the secondary-map test are passed as the callbacks' results (`i.adblue_left`, no secondary map). Clean:
/// `drivetrain_engine::effective_throttle` (always for an electric engine, whose governor gains the stock setup
/// fills is unread).
pub fn effective_throttle(e: &drivetrain_engine::ThrottleEngine, i: &drivetrain_engine::ThrottleIn, omega: f32, curve: &[f32]) -> (f32, bool) {
    if e.electric || curve.is_empty() || i.gear < 0 {
        return drivetrain_engine::effective_throttle(e, i);
    }
    live::effective_throttle(&live::ThrottleCall {
        step: i.h,
        omega,
        engine_speed: omega,
        k_neutral: i.k_neutral,
        k_gear: i.k_gear,
        clutch: i.clutch_pedal,
        throttle: i.prev,
        stalled: !i.running,
        cut: i.cut,
        running: i.running,
        gear: i.gear as u32,
        speed: i.speed_ms,
        pedal: i.pedal,
        adblue: i.adblue_left,
        kind: wts_formats::token("diesel"),
        turbo: if e.turbo { wts_formats::token("turbocharger") } else { 0 },
        idle_rpm: i.idle_eff,
        limit_rpm: e.rpm_limit,
        limit_hyst: e.hysteresis,
        neutral_limit_rpm: e.rpm_limit_neutral,
        neutral_hyst: e.hysteresis_neutral,
        volume: e.volume,
        no_adblue_limit: e.no_adblue_power_limit,
        max_torque: 1.0,
        curve,
        ..Default::default()
    })
    .map(|(_, u, cut)| (u, cut))
    .unwrap_or_else(|| drivetrain_engine::effective_throttle(e, i))
}

/// Brake temperature after one frame (brake-torque BT-5). Clean: `brake_torque::temperature_step`.
#[allow(clippy::too_many_arguments)]
pub fn brake_temperature_step(t: f32, speed: f32, level: f32, dt: f32, ambient: f32, max_t: f32, cooling: f32, warming: f32) -> f32 {
    live::brake_temperature_step(t, speed, level, dt, ambient, max_t, cooling, warming)
        .unwrap_or_else(|| crate::brake_torque::temperature_step(t, speed, level, dt, ambient, max_t, cooling, warming))
}
/// Contact values of one wheel the stock anti-slip step reads itself (it computes `rho` with the translated tire rho):
/// contact velocity across and along the wheel, m/s, wheel speed rad/s and radius m.
#[derive(Debug, Clone, Copy, Default)]
pub struct AsrContact {
    pub across: f32,
    pub along: f32,
    pub omega: f32,
    pub radius: f32,
}

static FALLBACKS: AtomicU32 = AtomicU32::new(0);

/// Calls a switch point answered with the clean rule because its input failed a guard of ours (not a stock rule),
/// while the translation was live. Counted like the traps, kept apart so tests that feed guarded inputs do not
/// disturb [`trap_total`].
pub fn fallback_total() -> u32 {
    FALLBACKS.load(Ordering::Relaxed)
}

/// Anti-slip step 5.7 / GA-7.1 (requests `q` and the new throttle limit). Clean: `anti_slip::step`. Wheels are
/// pairs per axle (`powered` and `rear` of the first wheel of a pair stand for the axle, as stock keeps them per
/// axle). Guard (ours, not a stock rule): stock stores the chassis `max_steering_angle` as an unsigned whole number of
/// degrees (truck-drivetrain chassis table: `uint`, degree `[doc]`; steering-drag-coupling: integer degrees `[code]`),
/// so an odd wheel count or a lock our data gives that is not a whole non-negative number of degrees cannot be fed
/// and answers with the clean rule, counted in [`fallback_total`].
///
/// Constant inputs of the translated call and their source (offsets and code reading in the private notes):
/// - `drive` `[i.drive, 1, 1]`: stock multiplies three drive factors and divides by the limit; the caller supplies
///   their product (`AsrIn::drive`, the clean rule's drive torque, also divided by `m` there); `1 * d * 1 == d` exactly.
/// - `tire_force` `[tire_torque, 0]` and `force_scale` 1: stock sums the two lanes and scales them; the caller
///   supplies the product (`AsrWheel::tire_torque`); `(t + 0) * 1 == t` exactly.
/// - `gate` 1, `pedal` 0, `abs_enabled` false, `abs_mask` 0: inert because they enter only the per-wheel ABS brake
///   level and the slip array, both outputs this switch discards (spec 5.7: with `g_abs` off the gate stays 1); our
///   brakes run their own ABS rule.
/// - `angular_velocity0` 0 (and lane 2): inert because the step reads only lane 1, the yaw rate.
/// - `anti_slip_enabled` true: `g_anti_slip` defaults to 1 (spec 5.7 N1); the caller skips the step otherwise.
pub fn anti_slip_step(i: &crate::anti_slip::AsrIn, w: &[crate::anti_slip::AsrWheel], contact: &[AsrContact], q: &mut [f32]) -> f32 {
    let n = w.len();
    let fed = n % 2 == 0 && n <= live::MAX_WHEELS && contact.len() >= n && q.len() >= n && i.lock_deg.fract() == 0.0 && i.lock_deg >= 0.0;
    if stock_live() && !fed {
        FALLBACKS.fetch_add(1, Ordering::Relaxed);
    }
    if stock_live() && fed {
        let mut wheels = [live::AntiSlipWheel::default(); live::MAX_WHEELS];
        let mut powered = [false; live::MAX_WHEELS / 2];
        let mut rear_mask = 0u32;
        for (k, (a, c)) in w.iter().zip(contact).enumerate() {
            wheels[k] = live::AntiSlipWheel {
                velocity: [c.across, c.along],
                omega: c.omega,
                radius: c.radius,
                tire_force: [a.tire_torque, 0.0],
                force_scale: 1.0,
                gate: 1.0,
                full_brake_torque: a.brake_full,
                request: q[k],
            };
            if k % 2 == 0 {
                powered[k / 2] = a.powered;
                rear_mask |= u32::from(a.rear) << (k / 2);
            }
        }
        let call = live::AntiSlipCall {
            anti_slip_enabled: true,
            abs_enabled: false,
            player: i.player,
            speed: i.speed,
            steer: i.steer,
            pedal: 0.0,
            yaw_rate: i.yaw_rate,
            lock_deg: i.lock_deg as u32,
            wheelbase: i.wheelbase,
            rear_mask,
            abs_mask: 0,
            drive: [i.drive, 1.0, 1.0],
            limit: i.m,
        };
        let mut brake = [0.0f32; live::MAX_WHEELS];
        if let Some(m) = live::anti_slip_step(&call, &mut wheels[..n], &powered[..n / 2], &mut brake[..n]) {
            for (k, x) in q[..n].iter_mut().enumerate() {
                *x = wheels[k].request;
            }
            return m;
        }
    }
    crate::anti_slip::step(i, w, q)
}

/// Weather grip factor `W` (tire-slip Round 4 section 2) from world wetness, speed m/s and the tires' mean `wet_grip`,
/// with tire state 0 (one zero entry in each wear list: tire wear is not modelled). Clean: `tire_slip::weather_grip`.
///
/// Constant inputs: wear lists `[0]` give tire state 0, the value the clean rule is given (tire wear is not modelled,
/// truck.rs field doc); one tire with the mean `wet_grip` as the data path computes it (`data.rs`, front and rear tire)
/// gives the same bits as stock dividing the sum of those two by 2. The class callback (the oracle tire's class) and
/// the flag top bit set make stock count every handle as a tire, the premise of the clean rule's mean; the class
/// check and flag only skip handles that are not counted tires, which this switch never has.
pub fn weather_grip(wet: f32, speed: f32, wet_grip: f32) -> f32 {
    live::weather_grip(wet, speed, &[wet_grip], &[0.0], &[0.0]).unwrap_or_else(|| tire_slip::weather_grip(wet, speed, wet_grip, 0.0))
}

/// One frame of road wetness `w' = clamp(w + (wetting rain - drying) dt, 0, ceiling)` (truck-physics GA-7.5a, sky-weather-complete SW-9
/// closed): `rain` is the weather sample's `rain_intensity` and `max_wet` its `rain_max_wetness`, plain 0..1 file values (nice
/// weather gives 0 and 0), `dt` the real frame seconds. The app feeds it (`weather.rs`) and the truck reads the result as the
/// tires' `wet` input (`weather_grip`). Clean: `wts_world::weather::step_wetness`.
///
/// Constant inputs of the translated call and their source:
/// - `transition` 0, `crossfade` 0 and the next profile equal to the current one: `weather.rs` keeps one climate
///   profile today. Stock data makes the crossfade the identity: every climate profile holds wetting 0.4 and drying 0.01, so
///   old and new rates are equal whatever the weight (truck-physics GA-7.5a, WET-XFADE closed as inert data).
/// - `rain_level` 100, gust timers 1e12, flash state, list count and sound timers 0 (in `live::road_wetness_step`):
///   inert because they drive only the rain-sound level, gusts, lightning tint, particle list and sound restart of
///   the same stock routine, which nothing here reads back; the wetness arithmetic reads none of them. They are the
///   idle state of the oracle sweeps, and the paths they keep off stop the call (counted trap) if reached.
pub fn road_wetness_step(wet: f32, wetting: f32, drying: f32, rain: f32, max_wet: f32, dt: f32) -> f32 {
    let v = live::WetnessCall { wetness: wet, rain, wet_max: max_wet, step: dt, wet_rate: wetting, dry_rate: drying, next_wet_rate: wetting, next_dry_rate: drying, transition: 0, crossfade: 0.0 };
    live::road_wetness_step(&v).unwrap_or_else(|| wts_world::weather::step_wetness(wet, wetting, drying, rain, max_wet, dt))
}

/// Self-aligning torque GA-4 of a touching wheel. Clean: `tire_slip::align_torque`.
pub fn align_torque(across: f32, along: f32, lateral_force: f32) -> f32 {
    live::align_torque(across, along, lateral_force).unwrap_or_else(|| tire_slip::align_torque(across, along, lateral_force, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both paths: with a game the switch must agree with the translated function, without one with our rule.
    #[test]
    fn switches_follow_the_build() {
        log_path();
        let fr = tire_slip::Friction { kinetic: [0.75, 0.79], stat: [0.9, 0.85] };
        for x in [-1.2f32, -0.999, -0.3, 0.0, 0.42, 0.999, 1.0, 1.4] {
            let want = if stock_live() { live::spring_curve(&wheels::SPRING_CURVE, 20.0, x).unwrap() } else { wheels::spring_curve(x) };
            assert_eq!(spring_curve(x).to_bits(), want.to_bits(), "spring {x}");
            // The clean curve matches stock at the 0.999 edge too (6.1).
            if stock_live() {
                assert_eq!(wheels::spring_curve(x).to_bits(), want.to_bits(), "clean spring {x}");
            }
        }
        assert_eq!(z_cg(&[5202.0, 2027.0], &[0.0, 5.0], 4).is_some(), true);
        assert_eq!(z_cg(&[5202.0], &[0.0, 5.0], 4), None, "too few kerb weights: no value on either path");
        let q = slip_q(2.0, 0.5, -1.0, 0.5, &fr);
        assert!((q - tire_slip::slip_ratio_q(2.0 - 0.5, 0.5, &fr)).abs() < 1e-5);
        assert!((engine_brake(Kind::Diesel, 200.0, 0.0, 1.0, 650.0, 0.0, 2500.0, 0.5, 0.0) - 1250.0).abs() < 0.01);
        assert_eq!(engine_brake(Kind::Electric, 200.0, 0.0, 1.0, 650.0, 0.0, 2500.0, 0.5, 0.0), 0.0, "electric: clean rule, X stub 0");
        let te = drivetrain_engine::ThrottleEngine {
            electric: false,
            turbo: true,
            volume: 14.9,
            rpm_limit: 2000.0,
            rpm_limit_neutral: 1600.0,
            hysteresis: 0.0,
            hysteresis_neutral: 0.0,
            no_adblue_power_limit: 1.0,
        };
        let ti = drivetrain_engine::ThrottleIn {
            gear: 1,
            speed_ms: 10.0,
            pedal: 1.0,
            rpm: 1500.0,
            idle_eff: 650.0,
            k_neutral: 0.05,
            k_gear: 0.1,
            cut: false,
            prev: 0.5,
            clutch_pedal: 0.0,
            adblue_left: 1.0,
            running: true,
            h: wheels::H,
        };
        let (u, cut) = effective_throttle(&te, &ti, 1500.0 / wheels::RPM, &[0.0, 0.5, 1.0, 1.0]);
        let (uc, cutc) = drivetrain_engine::effective_throttle(&te, &ti);
        assert_eq!(cut, cutc);
        if stock_live() {
            assert!((u - uc).abs() < 1e-5, "turbo lag: stock {u}, ours {uc}");
        } else {
            assert_eq!(u.to_bits(), uc.to_bits());
        }
        let bt = brake_temperature_step(37.0, 26.8, 1.0, 1.0 / 60.0, 37.0, 200.0, 0.01, 4.0);
        assert_eq!(bt.to_bits(), crate::brake_torque::temperature_step(37.0, 26.8, 1.0, 1.0 / 60.0, 37.0, 200.0, 0.01, 4.0).to_bits());
        assert_eq!(live::trap_total(), 0);
    }

    #[test]
    fn lateral_step_paths_agree_within_rounding() {
        let k = LateralConsts {
            step: wheels::H,
            stiffness: 250.0,
            damping: 80.0,
            viscous: 0.1,
            grip: 1.0,
            chassis_type: 0,
            side_mask: 0,
        };
        let w: Vec<LateralWheel> = (0..4)
            .map(|i| LateralWheel { touching: i != 3, slip: 0.5 + i as f32, load: 30000.0, q: 0.37, mu_k_y: 0.79, z: 0.001 * i as f32 })
            .collect();
        let (mut z, mut f, mut zc, mut fc) = ([0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]);
        lateral_step(&w, &k, &mut z, &mut f);
        lateral_step_clean(&w, &k, &mut zc, &mut fc);
        for i in 0..3 {
            assert!((z[i] - zc[i]).abs() <= 1e-6 * zc[i].abs().max(1e-3), "wheel {i}: {} vs {}", z[i], zc[i]);
            assert!((f[i] - fc[i]).abs() <= 1e-5 * fc[i].abs(), "wheel {i}: {} vs {}", f[i], fc[i]);
        }
        assert_eq!(f[3], 0.0);
    }

    /// The anti-slip switch: without a game it is our rule exactly; with one the translated step runs (no stop) and
    /// keeps the limit in 0.2..1 and the requests at or above zero over spinning, gripping and turning cases.
    #[test]
    fn anti_slip_switch_follows_the_build() {
        use crate::anti_slip::{AsrIn, AsrWheel};
        let before = trap_total();
        for (spin, yaw, m) in [(1.0f32, 0.0f32, 1.0f32), (1.3, 0.0, 1.0), (1.3, 0.2, 0.6), (0.9, -0.3, 1.0)] {
            let i = AsrIn { speed: 10.0, steer: 0.3, lock_deg: 40.0, wheelbase: 4.0, yaw_rate: yaw, drive: 1000.0, m, player: true };
            let w: Vec<AsrWheel> = (0..6).map(|k| AsrWheel { rho: if k >= 2 { spin } else { 1.0 }, powered: k >= 2, rear: k >= 2, brake_full: 300.0, tire_torque: 120.0 }).collect();
            let c: Vec<AsrContact> = w.iter().map(|a| AsrContact { across: 0.0, along: 10.0, omega: 10.0 * a.rho / 0.5, radius: 0.5 }).collect();
            let (mut q, mut qc) = ([0.05f32; 6], [0.05f32; 6]);
            let got = anti_slip_step(&i, &w, &c, &mut q);
            let clean = crate::anti_slip::step(&i, &w, &mut qc);
            if stock_live() {
                assert!((0.2..=1.0).contains(&got), "limit {got}");
                assert!(q.iter().all(|x| *x >= 0.0), "{q:?}");
            } else {
                assert_eq!((got.to_bits(), q.map(f32::to_bits)), (clean.to_bits(), qc.map(f32::to_bits)));
            }
        }
        assert_eq!(trap_total(), before, "the translated anti-slip step stopped");
    }

    #[test]
    fn anti_slip_guard_falls_back_and_is_counted() {
        use crate::anti_slip::{AsrIn, AsrWheel};
        let i = AsrIn { speed: 10.0, steer: 0.3, lock_deg: 40.5, wheelbase: 4.0, yaw_rate: 0.1, drive: 1000.0, m: 1.0, player: true };
        let w: Vec<AsrWheel> = (0..4).map(|k| AsrWheel { rho: 1.2, powered: k >= 2, rear: k >= 2, brake_full: 300.0, tire_torque: 120.0 }).collect();
        let c = vec![AsrContact { across: 0.0, along: 10.0, omega: 24.0, radius: 0.5 }; 4];
        let (traps, before) = (trap_total(), fallback_total());
        let (mut q, mut qc) = ([0.05f32; 4], [0.05f32; 4]);
        let got = anti_slip_step(&i, &w, &c, &mut q);
        let clean = crate::anti_slip::step(&i, &w, &mut qc);
        assert_eq!((got.to_bits(), q.map(f32::to_bits)), (clean.to_bits(), qc.map(f32::to_bits)), "a fractional lock answers with the clean rule");
        assert!(fallback_total() >= before + u32::from(stock_live()), "the guarded fallback is counted when the translation is live");
        assert_eq!(trap_total(), traps, "a guarded fallback is not a trap");
    }

    #[test]
    fn weather_grip_switch_follows_the_build() {
        let before = trap_total();
        for wet in [0.0f32, 0.3, 1.0] {
            for speed in [0.0f32, -12.0, 27.0] {
                for wg in [0.6f32, 1.0, 1.5] {
                    let got = weather_grip(wet, speed, wg);
                    let clean = tire_slip::weather_grip(wet, speed, wg, 0.0);
                    if stock_live() {
                        assert!((got - clean).abs() <= 1e-6, "{wet} {speed} {wg}: translated {got}, clean {clean}");
                    } else {
                        assert_eq!(got.to_bits(), clean.to_bits());
                    }
                }
            }
        }
        assert_eq!(trap_total(), before, "the translated weather grip stopped");
    }

    #[test]
    fn road_wetness_switch_follows_the_build() {
        use wts_world::weather::{step_wetness, DRYING_FACTOR, WETTING_FACTOR};
        let before = trap_total();
        for w in [0.0f32, 0.3, 1.0] {
            for rain in [0.0f32, 0.314, 1.0] {
                for dt in [0.0f32, 0.016, 1.0] {
                    let got = road_wetness_step(w, WETTING_FACTOR, DRYING_FACTOR, rain, 0.8, dt);
                    let clean = step_wetness(w, WETTING_FACTOR, DRYING_FACTOR, rain, 0.8, dt);
                    if stock_live() {
                        assert!((got - clean).abs() <= 1e-6, "{w} {rain} {dt}: translated {got}, clean {clean}");
                    } else {
                        assert_eq!(got.to_bits(), clean.to_bits());
                    }
                }
            }
        }
        assert_eq!(trap_total(), before, "the translated road wetness step stopped");
    }
    // truck-physics GA-7.5a: w' = clamp(w + (wetting rain - drying) dt, 0, ceiling), file values unscaled, real frame seconds.
    #[test]
    fn wetness_reaches_the_ceiling_under_rain_and_dries_to_zero() {
        use wts_world::weather::{DRYING_FACTOR, WETTING_FACTOR};
        let (traps, fallbacks) = (trap_total(), fallback_total());
        let mut w = 0.0f32;
        for _ in 0..600 {
            w = road_wetness_step(w, WETTING_FACTOR, DRYING_FACTOR, 1.0, 0.8, 0.016);
            assert!(w <= 0.8 + 1e-6);
        }
        assert!((w - 0.8).abs() < 1e-6, "rain 1 holds wetness at the ceiling: {w}");
        // Measured live (stock, rain 0.27655, ceiling 0.35764): 0.4 x 0.2766 - 0.01 > 0, so w sits at the ceiling.
        let w = road_wetness_step(0.0, WETTING_FACTOR, DRYING_FACTOR, 0.27655, 0.35764, 10.0);
        assert!((w - 0.35764).abs() < 1e-6, "{w}");
        // Nice weather gives rain 0 and ceiling 0: wetness is 0 in the same frame.
        assert_eq!(road_wetness_step(0.9, WETTING_FACTOR, DRYING_FACTOR, 0.0, 0.0, 0.016), 0.0);
        // Rain gone with the ceiling still up: the drying rate takes it down at 0.01 per second.
        let mut w = 0.5f32;
        for _ in 0..120 {
            w = road_wetness_step(w, WETTING_FACTOR, DRYING_FACTOR, 0.0, 0.8, 0.5);
        }
        assert_eq!(w, 0.0, "60 s at 0.01 per second dries 0.5");
        assert_eq!(trap_total(), traps, "the translated wetness step stopped");
        assert_eq!(fallback_total(), fallbacks, "the wetness step fell back to the clean rule");
    }

    #[test]
    fn wet_road_lowers_the_tire_grip_factor() {
        let dry = weather_grip(0.0, 20.0, 1.0);
        let wet = weather_grip(1.0, 20.0, 1.0);
        assert!(wet < dry, "wet {wet} dry {dry}");
    }
}

/// Clutch closing rate of an automatic shift (4.8, GB-C4/C5), per second. `kind` says electric or a converter,
/// `stall_ratio` is the gearbox `stall_torque_ratio`, `lock_inhibited` the launch flag of GB-C4 (`launch && rpm_c <=
/// down_n`), `omega_e` the engine speed in rad/s and `idle` the idle speed in rev/min, `cold_boost` the cold-start addition to it. Clean: `drivetrain_ctl::engage_rate`.
///
/// Constant inputs of the translated call and their source:
/// - engine type token: `electric` for an electric engine, `diesel` otherwise. The stock routine tells only electric
///   from the rest; the oracle sweep `drivetrain-closerate` (diesel and electric) and the test with the petrol token
///   (same bits as diesel on every row) show it.
/// - cold-start idle boost `cold_boost` = `rpm_idle_eff - rpm_idle` (truck-physics A 3.4, `truck_heat::idle_rpm_eff`): spec 4.8 runs the anti-stall on `rpm_idle_eff`, which stock reads as idle plus this boost (pt field the oracle case `drivetrain-closerate` sets, rows with boost 0 and 100). The clean fallback uses `idle + cold_boost`.
/// - transmission handle 1 and the handle lookup callback answering "valid": one gearbox object stands for the handle
///   (the oracle fixture does the same; the lookup only maps the handle to the gearbox data).
/// - automatic-clutch test: the driver option `auto_clutch` (`Truck::tuning`), the answer the virtual call gives.
#[allow(clippy::too_many_arguments)]
pub fn engage_rate(kind: crate::drivetrain_ctl::Kind, stall_ratio: f32, shift_time: f32, launch: bool, rpm_c: f32, down_n: f32, auto_clutch: bool, omega_e: f32, idle: f32, cold_boost: f32) -> f32 {
    let token = wts_formats::token(if kind.electric { "electric" } else { "diesel" });
    live::clutch_close_rate(launch && rpm_c <= down_n, auto_clutch, token, omega_e, cold_boost, idle, stall_ratio, shift_time)
        .unwrap_or_else(|| crate::drivetrain_ctl::engage_rate(kind, shift_time, launch, rpm_c, down_n, auto_clutch, omega_e * wheels::RPM, idle + cold_boost))
}

/// What the clutch strength and the implicit engine update read (4.1 to 4.3), in the clean rules' units: the engine speed `omega_e` in rad/s, idle and limit in rev/min, `p` the clutch pedal 0..1, `lock` the converter lock-up state `L`, `pedal_range` the pedal-clutch-range
/// setting `q`, `standard` the gearbox class `standard`.
#[derive(Debug, Clone, Copy)]
pub struct ClutchIn {
    pub kind: Kind,
    pub stall_ratio: f32,
    pub auto_clutch: bool,
    pub p: f32,
    pub lock: f32,
    pub inhibit: bool,
    pub gear: i32,
    pub lock_gear: u32,
    pub standard: bool,
    pub omega_e: f32,
    pub idle: f32,
    pub rpm_limit: f32,
    pub t_max: f32,
    pub viscosity: crate::drivetrain_stall::Viscosity,
    pub pedal_range: f32,
    pub h: f32,
}

fn live_clutch(i: &ClutchIn) -> Option<live::ClutchIn> {
    let v = &i.viscosity;
    Some(live::ClutchIn {
        pedal_value: i.p,
        step: i.h,
        cold_boost: 0.0,
        omega: i.omega_e,
        pedal: i.p,
        lockup: i.lock,
        inhibit: i.inhibit,
        gear: i.gear,
        stall_torque_ratio: i.stall_ratio,
        lock_gear: i.lock_gear,
        class: if i.standard { wts_formats::token("standard") } else { 0 },
        kind: wts_formats::token(match i.kind {
            Kind::Electric => "electric",
            Kind::Petrol | Kind::Diesel => "diesel",
        }),
        torque: i.t_max,
        idle_rpm: i.idle,
        limit_rpm: i.rpm_limit,
        viscosity: [v.manual, v.manual_connected, v.clutch, v.clutch_connected, v.converter, v.converter_locked],
        auto_clutch: i.auto_clutch,
        pedal_range: i.pedal_range,
    })
}

/// Clutch coupling strength `K` (4.1) and the lock-up state after the step (4.3): `(K, L)`. Clean:
/// `drivetrain_stall::coupling_strength` and `lockup_step`. No caller yet (the truck's engine update does not use `K`).
///
/// Constant inputs of the translated call and their source:
/// - cold-start idle boost 0 and the clutch pedal copy equal to `p`: the clean rules take one pedal value and one idle.
/// - gearbox class token: `standard` or 0, the two values the oracle sweep `drivetrain-clutchk-tc` covers; the stock routine compares it only with `standard`.
/// - engine type token: `electric`, else `diesel` (the sweeps cover those two; petrol is the clean rule's non-electric case).
/// - gear ratio and the six viscosities are the caller's data (`physics_data`, 1.7).
/// - the pedal-clutch-range setting is the caller's `pedal_range` (default 1.0, spec 4.1).
pub fn clutch_strength(i: &ClutchIn) -> (f32, f32) {
    if let Some(r) = live_clutch(i).and_then(|c| live::clutch_strength(&c)) {
        return r;
    }
    use crate::drivetrain_stall as ds;
    let electric = i.kind == Kind::Electric;
    let fam = ds::clutch_family(electric, i.stall_ratio, i.auto_clutch);
    let k = ds::coupling_strength(fam, electric, &i.viscosity, i.p, i.lock, i.omega_e * wheels::RPM, i.idle, i.rpm_limit, i.t_max, i.pedal_range);
    let l = ds::lockup_step(i.lock, i.lock_gear, i.gear, i.omega_e * wheels::RPM, i.idle, i.p, i.inhibit, i.standard, i.h);
    (k, l)
}

/// Engine speed after one implicit update through the clutch (4.2 path B), rad/s, closure `e = 1 - p`. Clean:
/// `drivetrain_stall::path_b` with the clean `K`. No caller yet. Constant inputs as for [`clutch_strength`]; the
/// stock routine asks `K` at its own pedal value from the stored pedal copy `i.p`.
pub fn clutch_engine_speed(i: &ClutchIn, e: f32, i_e: f32, w_c: f32, t_net: f32) -> f32 {
    let w_e = i.omega_e;
    if let Some(w) = live_clutch(i).and_then(|c| live::clutch_engine_speed(&c, e, i_e, w_c, t_net)) {
        return w;
    }
    let (k, _) = clutch_strength(&ClutchIn { p: 1.0 - e, ..*i });
    crate::drivetrain_stall::path_b(w_e, w_c, t_net, i_e, i.h, k, e)
}
