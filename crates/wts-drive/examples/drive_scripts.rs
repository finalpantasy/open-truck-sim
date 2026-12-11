//! Runs the stock-baseline input scripts on our truck and writes the same curve files.
//!
//! ```text
//! drive_scripts --out DIR [--label NAME] [--scripts a,b] [--strip M] [--set CVAR=VALUE]...
//!               [--carry-heat] [--tune NAME=VALUE]... [--dump-spec] [--trace]
//!               [--game DIR] [--truck NAME] [--chassis NAME] [--engine NAME] [--transmission NAME]
//!               [--trailer-chassis FILE --trailer-def FILE [--cargo-kg KG]]
//! ```
//!
//! The scripts and the curve format are the ones `wts-baseline drive` uses on the real
//! game (`crates/wts-baseline/src/script.rs`, included here as a module), so both sides get
//! the same inputs at the same speeds and distances. The truck stands on a level strip of
//! our own, no map. `--set` takes the game's setting names and maps the ones our `Tuning`
//! has; the others are listed in the file header as not modeled and change nothing.
//! Nothing is tuned here: the truck is `Tuning::default()` plus the named settings.
//!
//! `--carry-heat` runs the scripts in the order given as one stock launch does: each truck
//! starts with the brake temperature the one before ended with, less the cooling of the 6 s
//! the stock driver rests between scripts. Without it every script starts with cold brakes.
//! `--tune` sets one of our own tuning numbers by name, for fitting runs; the tables in
//! `docs/bench-drive.md` are made without it.

use std::path::{Path, PathBuf};

/// Our cruise control, the same file `ots play` runs (it depends on `std` only): the `cruise` script presses it.
#[allow(dead_code)]
#[path = "../../wts-app/src/cruise.rs"]
mod cruise;

use anyhow::{Context, Result, bail};
use wts_drive::collision::{CollisionWorld, SectorCollision};
use wts_drive::truck::SteeringMode;
use wts_drive::{TICK_HZ, TrailerChoice, TrailerSpec, Truck, TruckChoice, TruckSpec, TruckState, Tuning};
use wts_formats::vfs::Vfs;
use wts_input::Controls;
use wts_stream::SectorId;

#[path = "../../wts-baseline/src/script.rs"]
#[allow(dead_code)]
mod script;
use script::{Curve, Obs, Runner, Sample, Script, metrics, shifts};

const PAD_X: i32 = 200;
const PAD_Z: std::ops::RangeInclusive<i32> = 195..=200;
/// Near the +Z end of the strip, looking along -Z.
const START: [f64; 3] = [802_000.0, 0.02, 803_500.0];
/// Curve samples a second (the stock side's telemetry rate).
const SAMPLE_HZ: u32 = 60;

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn pad() -> CollisionWorld {
    let v = [[0.0, 0.0, 0.0], [4000.0, 0.0, 0.0], [4000.0, 0.0, 4000.0], [0.0, 0.0, 4000.0]];
    let mut world = CollisionWorld::new();
    world.set_known(PAD_Z.map(|z| SectorId::new(PAD_X, z)));
    for z in PAD_Z {
        let origin = [f64::from(PAD_X) * 4000.0, 0.0, f64::from(z) * 4000.0];
        world.insert(SectorCollision::from_triangles(SectorId::new(PAD_X, z), origin, &v, &[[0, 2, 1], [0, 3, 2]]));
    }
    world
}

/// Applies one of the game's settings to our tuning. False when we have nothing for it.
fn apply(tuning: &mut Tuning, key: &str, value: f32) -> bool {
    match key {
        "g_brake_intensity" => tuning.brake_intensity = value,
        "g_truck_stability" => tuning.truck_stability = value,
        "g_suspension_stiffness" => tuning.suspension_stiffness = value,
        "g_abs" => tuning.abs = value != 0.0,
        "g_adaptive_shift" => tuning.adaptive_shift = value,
        "g_pedal_clutch_range" => tuning.clutch_range = value,
        "g_steer_autocenter" => tuning.autocenter = value != 0.0,
        "g_hill_brake_assist" => tuning.hill_brake_assist = value != 0.0,
        "g_clutch_brake" => tuning.clutch_brake = value,
        _ => return false,
    }
    true
}

/// Sets one of our own tuning numbers, for fitting runs. False for an unknown name.
fn tune(tuning: &mut Tuning, key: &str, value: f32) -> bool {
    match key {
        "brake_torque" => tuning.brake_torque = value,
        "brake_rise" => tuning.brake_rise = value,
        "brake_fade" => tuning.brake_fade = value,
        "brake_fade_power" => tuning.brake_fade_power = value,
        "trailer_brake_fade" => tuning.trailer_brake_fade = value > 0.5,
        "joint_per_step" => tuning.joint_per_step = value > 0.5,
        "rolling_hold" => tuning.rolling_hold = value,
        "fuel_fraction" => tuning.fuel_fraction = value,
        "mu_static" => tuning.mu_static = [value, tuning.mu_static[1]],
        "mu_kinetic" => tuning.mu_kinetic = [value, tuning.mu_kinetic[1]],
        "throttle_follow" => tuning.throttle_follow = value,
        "shift_hold_throttle" => tuning.shift_hold_throttle = value,
        "launch_rpm" => tuning.launch_rpm = value,
        "rolling_radius" => tuning.rolling_radius = value,
        "ambient_c" => tuning.ambient_c = value,
        "steer_sensitivity" => tuning.steer_sensitivity = value,
        _ => return false,
    }
    true
}

/// (yaw to the right of the strip, nose-up pitch), radians.
fn attitude(q: [f32; 4]) -> (f64, f64) {
    let [x, y, z, w] = q.map(f64::from);
    // The chassis looks along its -Z.
    let f = [-2.0 * (x * z + w * y), -2.0 * (y * z - w * x), -(1.0 - 2.0 * (x * x + y * y))];
    (f[0].atan2(-f[2]), f[1].clamp(-1.0, 1.0).asin())
}

/// Runs one script. `heat` is the brake temperature to start with (None: cold) and gets the
/// temperature at the end.
fn run(spec: &TruckSpec, tuning: &Tuning, world: &CollisionWorld, script: Script, strip: f64, heat: &mut Option<f32>, trace: bool, trailer: Option<(&TrailerSpec, f32)>) -> Result<Vec<Sample>> {
    let mut truck = Truck::new(spec.clone(), tuning.clone(), START, [0.0, -1.0]);
    if let Some((t, cargo)) = trailer {
        truck.attach_trailer(t.clone(), cargo);
    }
    if let Some(t) = *heat {
        truck.set_brake_temperature(t);
    }
    // The bridge feeds the game's `steering` input, which the game treats as a keyboard or gamepad
    // command: a rate with self-centering (spec 7.3), not a wheel position.
    truck.set_steering_mode(SteeringMode::Relative);
    let mut runner = Runner::new(script, strip);
    let mut state = TruckState { position: START, ..TruckState::default() };
    let mut samples = Vec::new();
    let every = u64::from(TICK_HZ / SAMPLE_HZ);
    let dt = 1.0 / f64::from(TICK_HZ);
    let mut last_speed = 0.0;
    let mut tick = 0u64;
    let mut in_neutral = false;
    // Stock shows a steering command as its input after the bridge sets it (the `steer_step`
    // recording): ours gets it one tick late, which fits that recording best.
    let mut steer_line = [0.0f32; 3];
    loop {
        let t = tick as f64 * dt;
        let along = START[2] - state.position[2];
        let cmd = runner.step(&Obs { t, speed: f64::from(state.speed), along });
        // The tick that ended the script is written too, whichever tick it is.
        let Some(cmd) = cmd else {
            if tick % every != 0 {
                if let Some(last) = samples.last().copied() {
                    let (yaw, pitch) = attitude(state.orientation);
                    samples.push(Sample { t, speed: f64::from(state.speed), along, side: state.position[0] - START[0], gear: state.gear, rpm: f64::from(state.rpm), yaw, pitch, ..last });
                }
            }
            break;
        };
        let view = world.view(truck.position()).context("the truck left the strip")?;
        // Neutral: one press of the range selector, from D.
        let gear_down = cmd.neutral && !in_neutral;
        in_neutral = cmd.neutral;
        let steer = steer_line[0];
        steer_line = [cmd.steer_right, steer_line[0], steer_line[1]];
        if cmd.press.is_some() {
            cruise::key();
        }
        let throttle = if script == Script::Cruise { cruise::frame(dt as f32, state.speed, cmd.throttle, cmd.brake) } else { cmd.throttle };
        state = truck.tick(Controls { throttle, brake: cmd.brake, steer, gear_down, ..Controls::default() }, &view);
        tick += 1;
        if trace && cmd.phase == script::phase::ACT {
            let n = state.wheel_count as usize;
            let rim: Vec<String> = (0..n).map(|i| format!("{:.1}", state.wheel_speed[i])).collect();
            let load: Vec<String> = (0..n).map(|i| format!("{:.0}", state.wheel_load[i] / 1000.0)).collect();
            let tr = truck.trailer_state().map_or(String::new(), |t| {
                let n = t.wheel_count as usize;
                let rim: Vec<String> = (0..n).map(|i| format!("{:.1}", t.wheel_speed[i])).collect();
                let load: Vec<String> = (0..n).map(|i| format!("{:.0}", t.wheel_load[i] / 1000.0)).collect();
                format!(" trailer w {} kN {}", rim.join(" "), load.join(" "))
            });
            println!("trace {:.3} v {:.2} w {} kN {} T {:.0}{tr}", tick as f64 * dt, state.speed, rim.join(" "), load.join(" "), truck.brake_temperature());
        }
        if tick % every == 0 {
            let (yaw, pitch) = attitude(state.orientation);
            let speed = f64::from(state.speed);
            samples.push(Sample {
                t: tick as f64 * dt,
                phase: cmd.phase,
                speed,
                along: START[2] - state.position[2],
                side: state.position[0] - START[0],
                gear: state.gear,
                rpm: f64::from(state.rpm),
                throttle: f64::from(state.throttle),
                brake: f64::from(state.brake),
                steer: f64::from(truck.steering()),
                accel: (speed - last_speed) * f64::from(SAMPLE_HZ),
                yaw,
                pitch,
            });
            last_speed = speed;
        }
        if !state.position.iter().all(|v| v.is_finite()) || tick > u64::from(TICK_HZ) * 900 {
            bail!("{}: the truck blew up or ran over 15 minutes", script.name());
        }
    }
    *heat = Some(truck.brake_temperature());
    Ok(samples)
}

fn main() -> Result<()> {
    wts_trace::init("main");
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let out = PathBuf::from(take(&mut args, "--out").context("--out DIR")?);
    let label = take(&mut args, "--label").unwrap_or_else(|| "default".into());
    let strip: f64 = take(&mut args, "--strip").map_or(Ok(1900.0), |s| s.parse())?;
    let truck_name = take(&mut args, "--truck").unwrap_or_else(|| "kenworth.w900".into());
    let chassis = take(&mut args, "--chassis").unwrap_or_else(|| "6x4_mid".into());
    let engine = take(&mut args, "--engine").unwrap_or_else(|| "isx15_550".into());
    let transmission = take(&mut args, "--transmission").unwrap_or_else(|| "18_speed_retarder".into());
    let scripts: Vec<Script> = match take(&mut args, "--scripts") {
        Some(list) => list.split(',').map(|n| Script::parse(n).with_context(|| format!("no script {n}"))).collect::<Result<_>>()?,
        None => Script::ALL.to_vec(),
    };
    let mut tuning = Tuning::default();
    let (mut sets, mut modeled, mut not_modeled) = (Vec::new(), Vec::new(), Vec::new());
    while let Some(s) = take(&mut args, "--set") {
        let (k, v) = s.split_once('=').with_context(|| format!("--set {s}: want CVAR=VALUE"))?;
        if apply(&mut tuning, k, v.parse().with_context(|| s.clone())?) { modeled.push(k.to_string()) } else { not_modeled.push(k.to_string()) }
        sets.push(s);
    }
    while let Some(s) = take(&mut args, "--tune") {
        let (k, v) = s.split_once('=').with_context(|| format!("--tune {s}: want NAME=VALUE"))?;
        if !tune(&mut tuning, k, v.parse().with_context(|| s.clone())?) {
            bail!("--tune {k}: no such tuning number");
        }
        sets.push(format!("tune:{s}"));
    }
    // A coupled trailer: its chassis and `trailer_def` files, and the cargo in kg.
    let trailer_files = (take(&mut args, "--trailer-chassis"), take(&mut args, "--trailer-def"));
    let cargo_kg: f32 = take(&mut args, "--cargo-kg").map_or(Ok(0.0), |s| s.parse())?;
    let carry = args.iter().position(|a| a == "--carry-heat").map(|i| args.remove(i)).is_some();
    // --trace: print wheel speeds (rad/s), wheel loads and the brake temperature for every tick of the manoeuvre.
    let trace = args.iter().position(|a| a == "--trace").map(|i| args.remove(i)).is_some();
    // --dump-spec: print what was read from the game files and stop.
    let dump = args.iter().position(|a| a == "--dump-spec").map(|i| args.remove(i)).is_some();
    if !args.is_empty() {
        bail!("unknown arguments: {args:?}");
    }

    let vfs = Vfs::open(Path::new(&game)).with_context(|| game.clone())?;
    let spec = TruckSpec::load(&vfs, &TruckChoice { truck: &truck_name, chassis: Some(&chassis), engine: Some(&engine), transmission: Some(&transmission) })?;
    let trailer = match &trailer_files {
        (Some(chassis), Some(definition)) => Some((TrailerSpec::load(&vfs, &TrailerChoice { chassis, definition, tire: None, body: "" })?, cargo_kg)),
        (None, None) => None,
        _ => bail!("--trailer-chassis and --trailer-def go together"),
    };
    if dump {
        println!("{spec:#?}");
        if let Some((t, _)) = &trailer {
            println!("{t:#?}");
        }
        return Ok(());
    }
    let world = pad();
    let mut heat: Option<f32> = None;
    for script in scripts {
        // The stock driver teleports back and rests 6 s before the next script of a launch.
        heat = match heat {
            Some(t) if carry => Some(tuning.ambient_c + (t - tuning.ambient_c) * (-spec.physics.brake_cooling_rate * 6.0).exp()),
            _ => None,
        };
        let brakes_start = heat.unwrap_or(tuning.ambient_c);
        let samples = run(&spec, &tuning, &world, script, strip, &mut heat, trace, trailer.as_ref().map(|(t, c)| (t, *c)))?;
        let s = shifts(&samples);
        let header: Vec<(String, String)> = vec![
            ("side".into(), "ours".into()),
            ("script".into(), script.name().into()),
            ("inputs".into(), script.inputs().into()),
            ("label".into(), label.clone()),
            ("settings".into(), if sets.is_empty() { "defaults".into() } else { sets.join(" ") }),
            ("settings our tuning has".into(), modeled.join(" ")),
            ("settings not modeled (no effect here)".into(), not_modeled.join(" ")),
            ("truck".into(), format!("{} / {} / {} / {}", spec.truck, spec.chassis, spec.engine.name, spec.gearbox.name)),
            ("forward gears".into(), spec.gearbox.forward.len().to_string()),
            ("differential ratio".into(), format!("{}", spec.gearbox.final_drive)),
            ("trailer".into(), trailer.as_ref().map_or("none".into(), |(t, c)| format!("{} ({:.0} kg empty), cargo {c:.0} kg ({:.0} lb)", t.chassis, t.mass_kg, c * 2.204_623))),
            ("ground".into(), "level strip of our own, no map".into()),
            ("brake temperature at the start, C".into(), format!("{brakes_start:.0}")),
            ("strip m".into(), format!("{strip}")),
            ("tick".into(), format!("simulated at {TICK_HZ} Hz, every {} tick written", TICK_HZ / SAMPLE_HZ)),
            ("steering".into(), "relative (the command is a rate, with self-centering)".into()),
            ("accel column".into(), "speed difference between written ticks".into()),
            ("shifts".into(), s.iter().map(|x| format!("{}>{} at {:.2} s {:.1} mph {:.0} rpm", x.from, x.to, x.t, x.speed_mph, x.rpm)).collect::<Vec<_>>().join("; ")),
        ];
        let path = out.join(&label).join(format!("{}.csv.gz", script.name()));
        let curve = Curve { header, samples };
        curve.write(&path)?;
        println!("{} / {}: {}", label, script.name(), path.display());
        for m in metrics(script, &curve.samples) {
            println!("  {:44} {}", m.name, m.value.map_or("-".into(), |v| format!("{v:.*} {}", m.digits, m.unit)));
        }
        println!("  shifts: {}", curve.get("shifts").unwrap_or(""));
    }
    Ok(())
}
