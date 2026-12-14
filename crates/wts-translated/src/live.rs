//! Allocation-free entry points for the running simulation: each runs one translated stock function on a
//! [`Call`] (fixed memory, no heap) and returns `None` when the crate was built without the player's executable
//! or the function stopped (`Trap`), so the caller falls back to its own rule. `wts-drive` holds the one switch
//! point per function; these take plain numbers and slices.
//!
//! A stop that is not an expected one (the electric engine brake's untranslated routine, the z_cg index check)
//! is counted per function ([`traps`]) and the first one of each function is logged.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

#[allow(unused_imports)]
use wts_translate::rt::{f32_at, put_f32, Call, Trap};

#[cfg(stock_translated)]
use crate::generated as g;

/// Most wheels one batch call takes (the stock arrays hold one element per wheel).
pub const MAX_WHEELS: usize = 16;

/// The live functions, for the trap counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fun {
    SpringCurve,
    DamperForce,
    ZCg,
    InertiaLength,
    TireRho,
    EngineBrake,
    SlipQ,
    SlipLateral,
    AlignTorque,
    BrakeFade,
    EffectiveThrottle,
    BrakeTemperature,
    AntiSlip,
    WeatherGrip,
    RoadWetness,
    ClutchStrength,
    ClutchEngineSpeed,
    ClutchCloseRate,
    CollisionTime,
    EngineAcceleration,
    AreaBlend,
}

pub const FUNS: [Fun; 21] = [
    Fun::SpringCurve, Fun::DamperForce, Fun::ZCg, Fun::InertiaLength, Fun::TireRho, Fun::EngineBrake, Fun::SlipQ, Fun::SlipLateral, Fun::AlignTorque, Fun::BrakeFade, Fun::EffectiveThrottle, Fun::BrakeTemperature,
    Fun::AntiSlip, Fun::WeatherGrip, Fun::RoadWetness, Fun::ClutchStrength, Fun::ClutchEngineSpeed, Fun::ClutchCloseRate, Fun::CollisionTime, Fun::EngineAcceleration, Fun::AreaBlend,
];

static TRAPS: [AtomicU32; FUNS.len()] = [const { AtomicU32::new(0) }; FUNS.len()];
static LOGGED: [AtomicBool; FUNS.len()] = [const { AtomicBool::new(false) }; FUNS.len()];

/// Unexpected stops of `f` since start.
pub fn traps(f: Fun) -> u32 {
    TRAPS[f as usize].load(Ordering::Relaxed)
}

/// Unexpected stops of every live function since start.
pub fn trap_total() -> u32 {
    FUNS.iter().map(|&f| traps(f)).sum()
}

/// `Ok` as `Some`; an unexpected `Err` is counted (and logged the first time for that function).
#[allow(dead_code)]
fn settle<T>(f: Fun, r: Result<T, Trap>, expected: impl Fn(Trap) -> bool) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(t) => {
            if !expected(t) {
                TRAPS[f as usize].fetch_add(1, Ordering::Relaxed);
                if !LOGGED[f as usize].swap(true, Ordering::Relaxed) {
                    eprintln!("translated {f:?} stopped ({t:?}); our rule answers this call (further stops are counted, not logged)");
                }
            }
            None
        }
    }
}

#[allow(dead_code)]
fn none(_: Trap) -> bool {
    false
}

#[cfg(stock_translated)]
fn xmm0(c: &Call) -> f32 {
    f32::from_bits(c.regs.xmm[0] as u32)
}

/// Spring curve 6.1 over the 21-sample `table` (`steps` intervals from 0 to 1).
pub fn spring_curve(table: &[f32], steps: f32, x: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::SPRING_CURVE_LAYOUT);
            let b = c.array_mut("samples", table.len())?;
            for (i, v) in table.iter().enumerate() {
                put_f32(b, i * 4, *v);
            }
            c.set_f32("steps", steps);
            c.set_f32("x", x);
            c.run(|m, r| g::spring_curve(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::SpringCurve, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (table, steps, x);
        None
    }
}

/// Damper force 6.3: `coefficient` c, compression `rate` v_c, `rebound` r_reb, `high_speed` s_hi.
pub fn damper_force(coefficient: f32, rate: f32, rebound: f32, high_speed: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::DAMPER_FORCE_LAYOUT);
            c.set_f32("coefficient", coefficient);
            c.set_f32("rate", rate);
            c.set_f32("rebound", rebound);
            c.set_f32("high_speed", high_speed);
            c.run(|m, r| g::damper_force(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::DamperForce, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (coefficient, rate, rebound, high_speed);
        None
    }
}

/// Brake fade factor `P` (brake-torque 3.3) at brake temperature `t` with the chassis `max_brake_temperature`.
pub fn brake_fade(t: f32, t_max: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::BRAKE_FADE_LAYOUT);
            c.set_f32("brake_temperature", t);
            c.set_f32("max_brake_temperature", t_max);
            c.run(|m, r| g::brake_fade(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::BrakeFade, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (t, t_max);
        None
    }
}

/// Fill the chassis wheel list (`f32x3` locators, z third) with two wheels per axle at `axle_z`.
#[cfg(stock_translated)]
fn put_wheels(c: &mut Call, axle_z: &[f32], n_wheels: usize) -> Result<(), Trap> {
    let b = c.array_mut("wheels", n_wheels)?;
    for w in 0..n_wheels {
        put_f32(b, w * 12 + 8, axle_z[w / 2]);
    }
    Ok(())
}

/// `z_cg` (11.4): kerb-weighted mean axle z over `n_wheels / 2` axles. `None` also when the stock index check
/// stops (fewer kerb weights than axles; expected, not counted).
pub fn z_cg(kerb: &[f32], axle_z: &[f32], n_wheels: usize) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        if axle_z.len() < n_wheels / 2 {
            return None;
        }
        let r = (|| {
            let mut c = Call::new(g::Z_CG_LAYOUT);
            let b = c.array_mut("kerb", kerb.len())?;
            for (i, v) in kerb.iter().enumerate() {
                put_f32(b, i * 4, *v);
            }
            put_wheels(&mut c, axle_z, n_wheels)?;
            c.set_f32("split", 0.0);
            c.run(|m, r| g::z_cg(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::ZCg, r, |t| t == Trap::Assert)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (kerb, axle_z, n_wheels);
        None
    }
}

/// Inertia box length (11.7) of a chassis with two wheels per axle at `axle_z`.
pub fn inertia_length(axle_z: &[f32]) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        if axle_z.is_empty() {
            return None;
        }
        let r = (|| {
            let mut c = Call::new(g::INERTIA_LENGTH_LAYOUT);
            put_wheels(&mut c, axle_z, 2 * axle_z.len())?;
            c.run(|m, r| g::inertia_length(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::InertiaLength, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = axle_z;
        None
    }
}

/// Wheel to ground speed ratio (tire-slip Round 4 section 6) of one wheel; reads the radius through the
/// translated wheel-radius accessor.
pub fn tire_rho(v_along: f32, omega: f32, radius: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::TIRE_RHO_LAYOUT);
            c.set("wheel", 0);
            put_f32(c.array_mut("velocity", 1)?, 4, v_along);
            put_f32(c.array_mut("omega", 1)?, 0, omega);
            put_f32(c.array_mut("radius", 1)?, 0, radius);
            c.run(|m, r| g::tire_rho(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::TireRho, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (v_along, omega, radius);
        None
    }
}

/// Engine brake torque at the crank (3.8, BT-8). `kind` is the engine `type` token, `engine_speed` in rad/s,
/// `idle` in rev/min, `cold_boost` the cold-start addition to idle. `None` for an electric engine (its motor
/// torque routine is not translated; expected, not counted).
#[allow(clippy::too_many_arguments)]
pub fn engine_brake(kind: u64, engine_speed: f32, clutch: f32, level: f32, idle: f32, cold_boost: f32, torque: f32, brake_factor: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::ENGINE_BRAKE_LAYOUT);
            c.set("kind", kind);
            c.set_f32("engine_speed", engine_speed);
            c.set_f32("clutch", clutch);
            c.set_f32("level", level);
            c.set_f32("idle", idle);
            c.set_f32("cold_boost", cold_boost);
            c.set_f32("torque", torque);
            c.set_f32("brake_factor", brake_factor);
            c.run(|m, r| g::engine_brake(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::EngineBrake, r, |t| t == Trap::Unmodelled)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (kind, engine_speed, clutch, level, idle, cold_boost, torque, brake_factor);
        None
    }
}

/// Combined slip ratio q (tire-slip B) of one wheel: contact velocity `across` and `along`, wheel speed, radius,
/// kinetic and static friction `[x, y]`.
pub fn slip_q(across: f32, along: f32, omega: f32, radius: f32, kinetic: [f32; 2], stat: [f32; 2]) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::SLIP_Q_LAYOUT);
            put_f32(c.array_mut("kinetic_x", 1)?, 0, kinetic[0]);
            put_f32(c.array_mut("kinetic_y", 1)?, 0, kinetic[1]);
            put_f32(c.array_mut("static_x", 1)?, 0, stat[0]);
            put_f32(c.array_mut("static_y", 1)?, 0, stat[1]);
            c.set("count", 1);
            c.array_mut("q", 1)?;
            let v = c.array_mut("velocity", 1)?;
            put_f32(v, 0, across);
            put_f32(v, 4, along);
            put_f32(c.array_mut("omega", 1)?, 0, omega);
            put_f32(c.array_mut("radius", 1)?, 0, radius);
            c.run(|m, r| g::slip_q(m, r))?;
            Ok(f32_at(c.array_bytes("q"), 0))
        })();
        settle(Fun::SlipQ, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (across, along, omega, radius, kinetic, stat);
        None
    }
}

/// Per-wheel inputs of the lateral bristle step (tire-slip D3).
#[derive(Clone, Copy, Debug, Default)]
pub struct LateralWheel {
    pub touching: bool,
    /// Lateral slip speed `v_y`.
    pub slip: f32,
    pub load: f32,
    pub q: f32,
    pub mu_k_y: f32,
    /// Bristle `z_y` before the step.
    pub z: f32,
}

/// Coefficients of the lateral step.
#[derive(Clone, Copy, Debug, Default)]
pub struct LateralConsts {
    pub step: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub viscous: f32,
    /// Weather grip `W` on the viscous term.
    pub grip: f32,
    pub chassis_type: i32,
    /// Side-average group mask (0 = every wheel).
    pub side_mask: u32,
}

/// Lateral bristle step of every wheel (tire-slip D3): writes each wheel's new bristle to `z_out` and lateral
/// force to `force_out`. At most [`MAX_WHEELS`] wheels. The step's wheel-count branch is gated on two build-variant
/// globals being equal; in stock they never are (D3 item 3), so they are fed as two different values (gate closed).
pub fn slip_lateral(w: &[LateralWheel], k: &LateralConsts, z_out: &mut [f32], force_out: &mut [f32]) -> Option<()> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let n = w.len();
            if n > MAX_WHEELS {
                return Err(Trap::Full);
            }
            let mut c = Call::new(g::SLIP_LATERAL_LAYOUT);
            // Gate closed: any two different values.
            c.set("build_variant", 0);
            c.set("variant_gate", 1);
            c.set_f32("step", k.step);
            c.set_f32("grip", k.grip);
            c.set("count", n as u64);
            c.set("context", 0);
            c.set("side_mask", k.side_mask as u64);
            c.set_f32("stiffness", k.stiffness);
            c.set_f32("damping", k.damping);
            c.set_f32("viscous", k.viscous);
            c.set_f32("locator_limit", 0.0);
            c.set("chassis_type", k.chassis_type as u32 as u64);
            c.array_mut("locators", 0)?;
            c.array_mut("force", n)?;
            c.array_mut("bristle_next", n)?;
            let b = c.array_mut("velocity", n)?;
            for (i, x) in w.iter().enumerate() {
                put_f32(b, i * 8, x.slip);
            }
            let b = c.array_mut("contact", n)?;
            for (i, x) in w.iter().enumerate() {
                b[i * 4..i * 4 + 4].copy_from_slice(&(x.touching as i32).to_le_bytes());
            }
            for (role, get) in [
                ("load", (|x: &LateralWheel| x.load) as fn(&LateralWheel) -> f32),
                ("kinetic_y", |x| x.mu_k_y),
                ("q", |x| x.q),
                ("bristle", |x| x.z),
            ] {
                let b = c.array_mut(role, n)?;
                for (i, x) in w.iter().enumerate() {
                    put_f32(b, i * 4, get(x));
                }
            }
            c.run(|m, r| g::slip_lateral(m, r))?;
            for i in 0..n {
                z_out[i] = f32_at(c.array_bytes("bristle"), i * 4);
                force_out[i] = f32_at(c.array_bytes("force"), i * 8);
            }
            Ok(())
        })();
        settle(Fun::SlipLateral, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (w, k, z_out, force_out);
        None
    }
}

/// Self-aligning torque (GA-4) of one touching wheel: contact velocity `across` and `along`, lateral force.
pub fn align_torque(across: f32, along: f32, lateral_force: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::TIRE_ALIGN_TORQUE_LAYOUT);
            c.set("count", 1);
            c.array_mut("contact", 1)?[..4].copy_from_slice(&1i32.to_le_bytes());
            let v = c.array_mut("velocity", 1)?;
            put_f32(v, 0, across);
            put_f32(v, 4, along);
            put_f32(c.array_mut("force", 1)?, 0, lateral_force);
            c.array_mut("torque", 1)?;
            c.run(|m, r| g::tire_align_torque(m, r))?;
            Ok(f32_at(c.array_bytes("torque"), 0))
        })();
        settle(Fun::AlignTorque, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (across, along, lateral_force);
        None
    }
}

/// Bytes of the largest call memory any shipped layout needs (with `wheels` wheels per array); a test keeps it
/// within the arena. 0 without a translation.
pub fn largest_call_bytes(wheels: usize) -> usize {
    #[cfg(not(stock_translated))]
    let _ = wheels;
    #[allow(unused_mut)]
    let mut most = 0;
    #[cfg(stock_translated)]
    for l in [
        g::SPRING_CURVE_LAYOUT,
        g::DAMPER_FORCE_LAYOUT,
        g::Z_CG_LAYOUT,
        g::INERTIA_LENGTH_LAYOUT,
        g::TIRE_RHO_LAYOUT,
        g::ENGINE_BRAKE_LAYOUT,
        g::SLIP_Q_LAYOUT,
        g::SLIP_LATERAL_LAYOUT,
        g::TIRE_ALIGN_TORQUE_LAYOUT,
        g::BRAKE_FADE_LAYOUT,
        g::EFFECTIVE_THROTTLE_LAYOUT,
        g::BRAKE_TEMPERATURE_STEP_LAYOUT,
        g::ANTI_SLIP_STEP_LAYOUT,
        g::WEATHER_GRIP_LAYOUT,
        g::ROAD_WETNESS_STEP_LAYOUT,
    ] {
        let mut n = 0;
        for node in l.nodes {
            n += wts_translate::rt::node_bytes(node);
            for f in node.fields {
                if let wts_translate::rt::Kind::Array { stride, .. } = f.kind {
                    n += (wheels * stride as usize).max(1).next_multiple_of(16);
                }
            }
        }
        most = most.max(n);
    }
    most
}

/// Inputs of one effective-throttle call (drivetrain 3.5 and the engine torque of 3.6), by manifest role. Tokens are
/// those of the engine `type` text and of its turbocharger entry (0 without one).
#[derive(Clone, Copy, Debug, Default)]
pub struct ThrottleCall<'a> {
    /// Sub-step length, s.
    pub step: f32,
    /// Crank speed for the torque lookup and the engine speed the governor and limiter read, rad/s.
    pub omega: f32,
    pub engine_speed: f32,
    /// Added to the idle speed by the governor, rev/min.
    pub idle_offset: f32,
    pub k_neutral: f32,
    pub k_gear: f32,
    pub clutch: f32,
    /// Effective throttle of the last sub-step.
    pub throttle: f32,
    pub stalled: bool,
    pub cut: bool,
    pub running: bool,
    pub gear: u32,
    /// Chassis speed, m/s.
    pub speed: f32,
    pub pedal: f32,
    /// The two wear terms of 3.6 (summed and clamped to 0..1 by the stock code).
    pub wear: [f32; 2],
    /// Result of the AdBlue-level routine and of the secondary-torque-map test (callbacks).
    pub adblue: f32,
    pub alt_map: bool,
    pub kind: u64,
    pub turbo: u64,
    pub idle_rpm: f32,
    pub limit_rpm: f32,
    pub limit_hyst: f32,
    pub neutral_limit_rpm: f32,
    pub neutral_hyst: f32,
    pub volume: f32,
    pub no_adblue_limit: f32,
    pub max_torque: f32,
    pub max_torque_alt: f32,
    pub friction: f32,
    /// Torque curve samples (at least one) and the secondary map's.
    pub curve: &'a [f32],
    pub curve_alt: &'a [f32],
    /// Game physics friction scale (a game setting read through the game object).
    pub friction_scale: f32,
}

/// Effective throttle (3.5) and engine torque (3.6): `(torque, effective throttle, limiter cut after)`.
pub fn effective_throttle(t: &ThrottleCall) -> Option<(f32, f32, bool)> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::EFFECTIVE_THROTTLE_LAYOUT);
            for (role, v) in [
                ("step", t.step),
                ("omega", t.omega),
                ("engine_speed", t.engine_speed),
                ("idle_offset", t.idle_offset),
                ("idle_gain_neutral", t.k_neutral),
                ("idle_gain_gear", t.k_gear),
                ("clutch", t.clutch),
                ("throttle", t.throttle),
                ("speed", t.speed),
                ("pedal", t.pedal),
                ("wear_a", t.wear[0]),
                ("wear_b", t.wear[1]),
                ("adblue_level", t.adblue),
                ("idle_rpm", t.idle_rpm),
                ("limit_rpm", t.limit_rpm),
                ("limit_hyst", t.limit_hyst),
                ("neutral_limit_rpm", t.neutral_limit_rpm),
                ("neutral_hyst", t.neutral_hyst),
                ("volume", t.volume),
                ("no_adblue_limit", t.no_adblue_limit),
                ("max_torque", t.max_torque),
                ("max_torque_alt", t.max_torque_alt),
                ("friction", t.friction),
                ("friction_scale", t.friction_scale),
            ] {
                c.set_f32(role, v);
            }
            for (role, v) in [("stalled", t.stalled), ("cut", t.cut), ("running", t.running), ("uses_alt_map", t.alt_map)] {
                c.set(role, v as u64);
            }
            c.set("gear", t.gear as u64);
            c.set("kind", t.kind);
            c.set("turbo", t.turbo);
            for (role, v) in [("curve", t.curve), ("curve_alt", t.curve_alt)] {
                let b = c.array_mut(role, v.len())?;
                for (i, x) in v.iter().enumerate() {
                    put_f32(b, i * 4, *x);
                }
            }
            c.run(|m, r| g::effective_throttle(m, r))?;
            Ok((xmm0(&c), f32::from_bits(c.get("throttle") as u32), c.get("cut") != 0))
        })();
        settle(Fun::EffectiveThrottle, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = t;
        None
    }
}

/// Brake temperature after one frame (brake-torque BT-5): temperature `t`, chassis `speed` m/s, service brake `level`,
/// frame `dt` s, `ambient` (the ambient helper's result), the physics `max_t`, `cooling` and `warming` rates. The
/// stock step also moves the engine heat fields (left at zero here; only they read the game time scale, set to 1).
#[allow(clippy::too_many_arguments)]
pub fn brake_temperature_step(t: f32, speed: f32, level: f32, dt: f32, ambient: f32, max_t: f32, cooling: f32, warming: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::BRAKE_TEMPERATURE_STEP_LAYOUT);
            for (role, v) in [
                ("brake_temperature", t),
                ("speed", speed),
                ("brake", level),
                ("step", dt),
                ("ambient_temperature", ambient),
                ("max_brake_temperature", max_t),
                ("brake_cooling", cooling),
                ("brake_heating", warming),
                ("time_scale", 1.0),
            ] {
                c.set_f32(role, v);
            }
            c.set("running", 1);
            c.run(|m, r| g::brake_temperature_step(m, r))?;
            Ok(f32::from_bits(c.get("brake_temperature") as u32))
        })();
        settle(Fun::BrakeTemperature, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (t, speed, level, dt, ambient, max_t, cooling, warming);
        None
    }
}

/// One wheel of an anti-slip step (stock per-wheel arrays; wheels in pairs `2a`, `2a + 1`, one pair per axle).
#[derive(Clone, Copy, Debug, Default)]
pub struct AntiSlipWheel {
    /// Contact velocity (across, along), m/s, and wheel speed, rad/s; radius, m.
    pub velocity: [f32; 2],
    pub omega: f32,
    pub radius: f32,
    /// The two tire force values the step sums for the carried torque, and the factor it scales them by.
    pub tire_force: [f32; 2],
    pub force_scale: f32,
    /// ABS gate of the wheel (0..1) and its full-pedal brake torque (the stock routine's result).
    pub gate: f32,
    pub full_brake_torque: f32,
    /// Persistent anti-slip request (read and written).
    pub request: f32,
}

/// Vehicle values of an anti-slip step.
#[derive(Clone, Copy, Debug, Default)]
pub struct AntiSlipCall {
    /// The two game settings `g_anti_slip` and `g_abs`.
    pub anti_slip_enabled: bool,
    pub abs_enabled: bool,
    /// The vehicle is the player's (stock skips the slip and yaw requests otherwise).
    pub player: bool,
    /// Chassis speed m/s, steering -1..1, service brake level, body yaw rate rad/s.
    pub speed: f32,
    pub steer: f32,
    pub pedal: f32,
    pub yaw_rate: f32,
    /// Chassis `max_steering_angle` (whole degrees, as stock stores it) and wheelbase, m.
    pub lock_deg: u32,
    pub wheelbase: f32,
    /// Bit per wheel: rear-group wheel; ABS acts on the wheel.
    pub rear_mask: u32,
    pub abs_mask: u32,
    /// The three drive factors the step multiplies (engine torque, ratio, flywheel factor) and the throttle limit `m`.
    pub drive: [f32; 3],
    pub limit: f32,
}

/// Anti-slip and ABS step (truck-physics 5.7, GA-7.1) over `wheels` (pairs) with `powered` one flag per axle: updates
/// each wheel's `request`, writes the ABS brake level of each wheel to `brake` and returns the new throttle limit.
pub fn anti_slip_step(v: &AntiSlipCall, wheels: &mut [AntiSlipWheel], powered: &[bool], brake: &mut [f32]) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let n = wheels.len();
        let r = (|| {
            if n > MAX_WHEELS || brake.len() < n || powered.len() * 2 < n {
                return Err(Trap::Full);
            }
            let mut c = Call::new(g::ANTI_SLIP_STEP_LAYOUT);
            c.set("class_of", g::CLASS_EXACT_CLASS);
            c.set("not_player", u64::from(!v.player));
            c.set_f32s("angular_velocity0", &[0.0]);
            c.set_f32("angular_velocity1", v.yaw_rate);
            c.set("anti_slip_enabled", u64::from(v.anti_slip_enabled));
            c.set("abs_enabled", u64::from(v.abs_enabled));
            for (role, x) in [("speed", v.speed), ("steer", v.steer), ("pedal", v.pedal), ("wheelbase", v.wheelbase), ("drive_a", v.drive[0]), ("drive_b", v.drive[1]), ("drive_c", v.drive[2]), ("limit", v.limit)] {
                c.set_f32(role, x);
            }
            c.set("lock", v.lock_deg as u64);
            c.set("rear_mask", v.rear_mask as u64);
            c.set("abs_mask", v.abs_mask as u64);
            c.set("wheel_count", n as u64);
            let mut full = [0f32; MAX_WHEELS];
            for (k, w) in wheels.iter().enumerate() {
                full[k] = w.full_brake_torque;
            }
            c.set_f32s("full_brake_torque", &full[..n]);
            let b = c.array_mut("powered", powered.len())?;
            for (k, p) in powered.iter().enumerate() {
                b[k] = u8::from(*p);
            }
            for (role, stride) in [("tire_force", 8), ("velocity", 8), ("omega", 4), ("radius", 4), ("force_scale", 4), ("gate", 4), ("request", 4)] {
                let b = c.array_mut(role, n)?;
                for (k, w) in wheels.iter().enumerate() {
                    let o = k * stride;
                    match role {
                        "tire_force" => (put_f32(b, o, w.tire_force[0]), put_f32(b, o + 4, w.tire_force[1])).0,
                        "velocity" => (put_f32(b, o, w.velocity[0]), put_f32(b, o + 4, w.velocity[1])).0,
                        "omega" => put_f32(b, o, w.omega),
                        "radius" => put_f32(b, o, w.radius),
                        "force_scale" => put_f32(b, o, w.force_scale),
                        "gate" => put_f32(b, o, w.gate),
                        _ => put_f32(b, o, w.request),
                    }
                }
            }
            c.array_mut("slip", n)?;
            c.array_mut("brake", n)?;
            c.run(|m, r| g::anti_slip_step(m, r))?;
            let req = c.array_bytes("request");
            for (k, w) in wheels.iter_mut().enumerate() {
                w.request = f32_at(req, k * 4);
            }
            let out = c.array_bytes("brake");
            for (k, x) in brake.iter_mut().take(n).enumerate() {
                *x = f32_at(out, k * 4);
            }
            Ok(f32::from_bits(c.get("limit") as u32))
        })();
        settle(Fun::AntiSlip, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (v, wheels, powered, brake);
        None
    }
}

/// Weather grip factor `W` (tire-slip Round 4 section 2) of a vehicle at world wetness `wet` (0..1) and speed
/// `speed` (m/s): `wet_grip` holds the `wet_grip` of each of its tires (stock adds them up and divides by the count,
/// so the mean of two tires passed as one gives the same bits), `wear_a`/`wear_b` the two tire-state lists whose
/// means stock caches. Each call starts with the caches cleared, as after a stock change of the tires.
pub fn weather_grip(wet: f32, speed: f32, wet_grip: &[f32], wear_a: &[f32], wear_b: &[f32]) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            if wet_grip.len() > MAX_WHEELS || wear_a.len() > MAX_WHEELS || wear_b.len() > MAX_WHEELS || wet_grip.iter().any(|&x| x != wet_grip[0]) {
                // One tire object stands for every handle: tires with different values are not modelled.
                return Err(Trap::Unmodelled);
            }
            let mut c = Call::new(g::WEATHER_GRIP_LAYOUT);
            c.set("class_of", g::CLASS_EXACT_CLASS);
            c.set("object_of", 1);
            c.set("flags", u32::MAX as u64);
            c.set_f32("wet_grip", wet_grip.first().copied().unwrap_or(0.0));
            c.set_f32("wetness", wet);
            c.set_f32("speed", speed);
            for role in ["wear_a_mean", "wear_b_mean", "grip"] {
                c.set_f32(role, -1.0);
            }
            c.array_mut("handles", wet_grip.len())?.fill(1);
            for (role, v) in [("wear_a", wear_a), ("wear_b", wear_b)] {
                let b = c.array_mut(role, v.len())?;
                for (k, &x) in v.iter().enumerate() {
                    put_f32(b, k * 4, x);
                }
            }
            c.run(|m, r| g::weather_grip(m, r))?;
            Ok(f32::from_bits(c.regs.xmm[0] as u32))
        })();
        settle(Fun::WeatherGrip, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (wet, speed, wet_grip, wear_a, wear_b);
        None
    }
}

/// Inputs of one road-wetness step (weather-driving 1.2), by manifest role.
#[derive(Clone, Copy, Debug, Default)]
pub struct WetnessCall {
    /// Road wetness before the step, the mixed rain level and the wetness ceiling of the keyframe.
    pub wetness: f32,
    pub rain: f32,
    pub wet_max: f32,
    /// Frame length, s.
    pub step: f32,
    /// Wetting and drying rates of the current climate profile and of the next one, the climate transition state
    /// (1: crossfading to the next profile) and the crossfade weight the stock routine would return.
    pub wet_rate: f32,
    pub dry_rate: f32,
    pub next_wet_rate: f32,
    pub next_dry_rate: f32,
    pub transition: u32,
    pub crossfade: f32,
}

/// One road-wetness step: the new wetness. The rest of the stock per-frame weather step runs on idle state (no
/// lightning flash, list entries or sound to restart, gust timers far from expiry, the rain-sound level past its
/// period), as in the oracle sweeps; its callbacks have no effect.
pub fn road_wetness_step(v: &WetnessCall) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::ROAD_WETNESS_STEP_LAYOUT);
            c.set_f32("step", v.step);
            c.set("crossfade", v.crossfade.to_bits() as u64);
            for (role, x) in [
                ("wetness", v.wetness),
                ("rain", v.rain),
                ("wet_max", v.wet_max),
                ("wet_rate", v.wet_rate),
                ("dry_rate", v.dry_rate),
                ("next_wet_rate", v.next_wet_rate),
                ("next_dry_rate", v.next_dry_rate),
                ("rain_level", 100.0),
            ] {
                c.set_f32(role, x);
            }
            c.set("transition", v.transition as u64);
            for role in ["gust_timer", "gust_timer2"] {
                c.set(role, 1_000_000_000_000);
            }
            c.run(|m, r| g::road_wetness_step(m, r))?;
            Ok(f32::from_bits(c.get("wetness") as u32))
        })();
        settle(Fun::RoadWetness, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = v;
        None
    }
}

/// What the stock clutch routines read of the powertrain (4.1, 4.3). `omega` is the engine speed in rad/s, `pedal`
/// the stored clutch pedal copy, `pedal_value` the clutch value the strength is asked at. `kind` and `class` are
/// the engine `type` and gearbox `class` tokens. `viscosity` is the six clutch factors of the physics data in the
/// order manual open, manual connected, clutch open, clutch connected, converter open, converter locked.
/// `auto_clutch` answers the driver input object's automatic-clutch test, `pedal_range` the pedal-clutch-range setting.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClutchIn {
    pub pedal_value: f32,
    pub step: f32,
    pub cold_boost: f32,
    pub omega: f32,
    pub pedal: f32,
    pub lockup: f32,
    pub inhibit: bool,
    pub gear: i32,
    pub stall_torque_ratio: f32,
    pub lock_gear: u32,
    pub class: u64,
    pub kind: u64,
    pub torque: f32,
    pub idle_rpm: f32,
    pub limit_rpm: f32,
    pub viscosity: [f32; 6],
    pub auto_clutch: bool,
    pub pedal_range: f32,
}

#[cfg(stock_translated)]
fn clutch_fill(c: &mut Call, i: &ClutchIn) {
    c.set_f32("step", i.step);
    c.set_f32("cold_boost", i.cold_boost);
    c.set_f32("engine_speed", i.omega);
    c.set_f32("pedal", i.pedal);
    c.set_f32("lockup", i.lockup);
    c.set("lock_inhibit", u64::from(i.inhibit));
    c.set("gear", i.gear as u32 as u64);
    c.set_f32("stall_torque_ratio", i.stall_torque_ratio);
    c.set("lock_gear", u64::from(i.lock_gear));
    c.set("class", i.class);
    c.set("kind", i.kind);
    c.set_f32("torque", i.torque);
    c.set_f32("idle_rpm", i.idle_rpm);
    c.set_f32("limit_rpm", i.limit_rpm);
    for (role, v) in ["manual_open", "manual_connected", "clutch_open", "clutch_connected", "converter_open", "converter_locked"].into_iter().zip(i.viscosity) {
        c.set_f32(role, v);
    }
    c.set("automatic_clutch", u64::from(i.auto_clutch));
    c.set_f32("pedal_range", i.pedal_range);
}

/// Clutch coupling strength `K` (4.1) and the converter lock-up state after the step (4.3): `(K, lockup)`.
pub fn clutch_strength(i: &ClutchIn) -> Option<(f32, f32)> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::CLUTCH_STRENGTH_LAYOUT);
            clutch_fill(&mut c, i);
            c.set_f32("pedal_value", i.pedal_value);
            c.run(|m, r| g::clutch_strength(m, r))?;
            Ok((xmm0(&c), f32::from_bits(c.get("lockup") as u32)))
        })();
        settle(Fun::ClutchStrength, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = i;
        None
    }
}

/// Engine speed after one implicit update through the clutch (4.2 path B), rad/s: closure `e`, engine inertia,
/// driven-side speed `g * w_ds` and net engine torque. The strength is asked at the same powertrain (`i.pedal_value`
/// is not used: the routine passes its own value).
pub fn clutch_engine_speed(i: &ClutchIn, closure: f32, inertia: f32, driven_speed: f32, net_torque: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::CLUTCH_ENGINE_SPEED_LAYOUT);
            clutch_fill(&mut c, i);
            c.set_f32("closure", closure);
            c.set_f32("engine_inertia", inertia);
            c.set_f32("driven_speed", driven_speed);
            c.set_f32("net_torque", net_torque);
            c.run(|m, r| g::clutch_engine_speed(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::ClutchEngineSpeed, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (i, closure, inertia, driven_speed, net_torque);
        None
    }
}

/// Clutch closing rate of an automatic shift (4.8), per second. `slow_close` is the controller's flag.
#[allow(clippy::too_many_arguments)]
pub fn clutch_close_rate(slow_close: bool, auto_clutch: bool, kind: u64, omega: f32, cold_boost: f32, idle_rpm: f32, stall_torque_ratio: f32, shift_time: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::CLUTCH_CLOSE_RATE_LAYOUT);
            c.set("slow_close", u64::from(slow_close));
            c.set("transmission_handle", 1);
            c.set("object_of", 1);
            c.set("automatic_clutch", u64::from(auto_clutch));
            c.set("kind", kind);
            c.set_f32("engine_speed", omega);
            c.set_f32("cold_boost", cold_boost);
            c.set_f32("idle_rpm", idle_rpm);
            c.set_f32("stall_torque_ratio", stall_torque_ratio);
            c.set_f32("shift_time", shift_time);
            c.run(|m, r| g::clutch_close_rate(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::ClutchCloseRate, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (slow_close, auto_clutch, kind, omega, cold_boost, idle_rpm, stall_torque_ratio, shift_time);
        None
    }
}

/// Time to collision of a follower behind a leader (traffic-complete 21.3): own acceleration and speed, leader
/// acceleration and speed, gap in metres. -1: no collision; 0 for a gap of zero or less.
pub fn collision_time(own_acceleration: f32, own_speed: f32, leader_acceleration: f32, leader_speed: f32, gap: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::COLLISION_TIME_LAYOUT);
            c.set_f32("own_acceleration", own_acceleration);
            c.set_f32("own_speed", own_speed);
            c.set_f32("leader_acceleration", leader_acceleration);
            c.set_f32("leader_speed", leader_speed);
            c.set_f32("gap", gap);
            c.run(|m, r| g::collision_time(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::CollisionTime, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (own_acceleration, own_speed, leader_acceleration, leader_speed, gap);
        None
    }
}

/// Engine acceleration of an AI vehicle at `speed` (traffic-complete 22.2) from its engine power and total mass.
pub fn engine_acceleration(engine_power: f32, mass: f32, speed: f32) -> Option<f32> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::ENGINE_ACCELERATION_LAYOUT);
            c.set_f32("mass", mass);
            c.set_f32("engine_power", engine_power);
            c.set_f32("speed", speed);
            c.run(|m, r| g::engine_acceleration(m, r))?;
            Ok(xmm0(&c))
        })();
        settle(Fun::EngineAcceleration, r, none)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (engine_power, mass, speed);
        None
    }
}

/// State of the area climate blend that one frame updates (climate-env 4.1): the covered ramp, the blend, the
/// tracked area climate token and the travel measure.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AreaBlendState {
    pub covered_ramp: f32,
    pub blend: f32,
    pub tracked: u64,
    pub travel: f32,
}

/// One frame of the area climate blend (climate-env 4.1): `distance` the camera moved, `step` the frame seconds,
/// `covered` the first containing area's covered flag, `token` its climate token (0: none). The vehicle-speed term of
/// the blend stays off (open: RUN O4, the speed routine's unit is unread): the camera mode field holds a value the
/// stock code skips it for.
pub fn area_blend_step(s: &mut AreaBlendState, distance: f32, step: f32, covered: bool, token: u64) -> Option<()> {
    #[cfg(stock_translated)]
    {
        let r = (|| {
            let mut c = Call::new(g::AREA_BLEND_STEP_LAYOUT);
            c.set_f32("distance", distance);
            c.set_f32("step", step);
            c.set("covered", u64::from(covered));
            c.set("token", token);
            c.set("mode", 0);
            c.set_f32("covered_ramp", s.covered_ramp);
            c.set_f32("blend", s.blend);
            c.set("tracked", s.tracked);
            c.set_f32("travel", s.travel);
            c.run(|m, r| g::area_blend_step(m, r))?;
            Ok(AreaBlendState {
                covered_ramp: f32::from_bits(c.get("covered_ramp") as u32),
                blend: f32::from_bits(c.get("blend") as u32),
                tracked: c.get("tracked"),
                travel: f32::from_bits(c.get("travel") as u32),
            })
        })();
        settle(Fun::AreaBlend, r, none).map(|n| *s = n)
    }
    #[cfg(not(stock_translated))]
    {
        let _ = (s, distance, step, covered, token);
        None
    }
}
