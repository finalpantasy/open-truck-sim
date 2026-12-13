//! A truck's numbers, read at run time from the player's own game files.
//! Parity: truck-physics-complete 1.1 to 1.8 (data answers data-TP-04, data-TP-14, data-Q19).
//!
//! Everything here comes from the `.sii` definition files and the chassis and
//! tire models of the local install: nothing is stored in the repo.
//!
//! Sources (public):
//! - `.sii` units: SCS modding wiki, "Documentation/Engine/Units" pages for
//!   `accessory_engine_data`, `accessory_transmission_data`,
//!   `accessory_chassis_data`, `accessory_wheel_data`. `physics_data` has no
//!   wiki page; its field names are the ones in the game's own
//!   `def/vehicle/physics.sii`.
//! - `.pmg` header, part table and locators (version 0x15): SCS modding wiki
//!   "PMG" page and the open ConverterPIX project. A locator record is 44
//!   bytes: name token, position, scale, rotation, hookup offset.
//!
//! A field a file leaves out takes the default the drivetrain spec lists
//! (sections 1.1 to 1.7); the load-time corrections of its section 3.2 are
//! applied here.

use anyhow::{Context, Result, bail, ensure};
use wts_formats::defs::units;
use wts_formats::model::Descriptor;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;

/// One axle. Positions are in the chassis model frame: +X right, +Y up,
/// -Z forward, origin on the ground under the truck.
#[derive(Debug, Clone, PartialEq)]
pub struct AxleSpec {
    /// Wheel centre: distance along Z (negative is ahead of the origin).
    pub z: f32,
    /// Wheel centre height at kerb weight.
    pub y: f32,
    /// Half the distance between the left and right wheel locators.
    pub half_track: f32,
    /// Tire radius, from the tire model's box.
    pub radius: f32,
    /// Tire width, from the tire model's box (both tires of a dual).
    pub width: f32,
    /// Two tires a side (from the tire model's width).
    pub dual: bool,
    pub powered: bool,
    pub steered: bool,
    /// `kerb_weight[]`: mass carried by this axle with the truck empty, kg.
    pub kerb_load_kg: f32,
    /// `residual_travel[]`, metres.
    pub residual_travel: f32,
    /// `liftable_axle[]` (a trailer's; false for a truck): the player can raise this axle.
    pub liftable: bool,
    /// `suspension_damping_factor[]`, when the chassis sets it.
    pub damping_factor: Option<f32>,
    /// `brake_rotor_diameter[]`, when the chassis sets it.
    pub brake_rotor_diameter: Option<f32>,
    /// `disc_brake[]`.
    pub disc_brake: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EngineSpec {
    pub name: String,
    /// `torque`: peak torque, N m.
    pub torque_nm: f32,
    /// `torque_curve[]`: (rpm, fraction of peak), rising rpm.
    pub curve: Vec<(f32, f32)>,
    /// `volume`, liters.
    pub volume: f32,
    /// `resistance_torque`, N m at 2000 rev/min.
    pub resistance_torque: f32,
    pub rpm_idle: f32,
    /// `cold_start_rpm`, raised to the idle: the idle speed of a cold engine (A 3.4).
    pub cold_start_rpm: f32,
    pub rpm_limit: f32,
    pub rpm_limit_hysteresis: f32,
    pub rpm_limit_neutral: f32,
    pub rpm_limit_neutral_hysteresis: f32,
    /// Automatic downshift and upshift speeds: low gears, high gears, power, engine brake.
    pub rpm_range_low_gear: (f32, f32),
    pub rpm_range_high_gear: (f32, f32),
    pub rpm_range_power: (f32, f32),
    pub rpm_range_engine_brake: (f32, f32),
    /// `engine_brake`: strength relative to an exhaust brake of the same size.
    pub engine_brake: f32,
    pub engine_brake_positions: u32,
    /// `flywheel_inertia`, kg m^2.
    pub flywheel_inertia: f32,
    /// `drivetrain_loss`, N m taken off the peak torque.
    pub drivetrain_loss: f32,
    /// `engine_aspiration` is `turbocharger`.
    pub turbo: bool,
    /// `type` is `electric` (not simulated: the diesel path is used).
    pub electric: bool,
}

impl EngineSpec {
    /// Full-throttle torque at `rpm`, N m (linear between curve points).
    pub fn torque_at(&self, rpm: f32) -> f32 {
        let c = &self.curve;
        let Some(first) = c.first() else { return self.torque_nm };
        if rpm <= first.0 {
            return first.1 * self.torque_nm;
        }
        for w in c.windows(2) {
            if rpm <= w[1].0 {
                let t = (rpm - w[0].0) / (w[1].0 - w[0].0).max(1e-3);
                return (w[0].1 + (w[1].1 - w[0].1) * t) * self.torque_nm;
            }
        }
        c[c.len() - 1].1 * self.torque_nm
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GearboxSpec {
    pub name: String,
    /// `ratios_forward[]`, first gear first.
    pub forward: Vec<f32>,
    /// `ratios_reverse[]`, negative.
    pub reverse: Vec<f32>,
    /// `differential_ratio`.
    pub final_drive: f32,
    /// `shift_time`, seconds.
    pub shift_time: f32,
    /// `retarder`: number of levels.
    pub retarder: u32,
    /// `auxiliary_brakes[]` of the transmission: per position (retarder level, engine-brake level, downshift flag), truck-physics GA-3 [code].
    pub aux_brakes: Vec<[f32; 3]>,
    /// `transmission_class` is `standard` (else heavy).
    pub standard_class: bool,
    /// `stall_torque_ratio`; above 0 means a torque converter (not simulated).
    pub stall_torque_ratio: f32,
}

/// `suspension_class` of the chassis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuspensionClass {
    Heavy,
    Bus,
    Standard,
    Sport,
}

/// Values of `def/vehicle/physics.sii` this crate uses. A field the file
/// leaves out has the game's built-in value (spec 1.7, "compiled").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicsSii {
    pub steering_speed_coef: f32,
    pub steering_angle_coef: f32,
    pub steering_ratio_coef: f32,
    /// `steering_sensitivity_multiplier_*`: at 0 km/h, at 100 km/h, minimum, maximum.
    pub steering_sensitivity: [f32; 4],
    pub brake_torque_factor: f32,
    pub braking_curve_peak_rel: f32,
    pub brake_characteristic_rpm: f32,
    pub brake_balance: f32,
    pub max_brake_temperature: f32,
    pub brake_cooling_rate: f32,
    pub brake_friction_warming_rate: f32,
    pub cabin_mass: f32,
    /// `cabin_suspension_travel`, metres.
    pub cabin_suspension_travel: f32,
    pub damping_scaling_front_factor: f32,
    pub damping_scaling_rear_factor: f32,
    pub damping_scaling_trailer_factor: f32,
    /// `fifth_wheel_pitch`, `fifth_wheel_roll`: truck to semi-trailer limits, degrees.
    pub fifth_wheel_pitch: f32,
    pub fifth_wheel_roll: f32,
    pub sway_bar_stiffness_factor: f32,
    pub thrust_characteristic_viscosity_factor: f32,
    pub transmission_viscosity_factor: f32,
    pub transmission_viscosity_retarder_factor: f32,
    pub wheel_viscosity_factor: f32,
    pub clutch_viscosity_factor: f32,
    pub clutch_connected_viscosity_factor: f32,
    pub inertia_scaling_const: f32,
    pub transmission_rel_flywheel_inertia: f32,
    /// Drag force is this times speed squared (N, m/s).
    pub air_resistance: f32,
    /// `bristle_stiffness_*_factor`, `bristle_damping_*_factor`, `slip_*_factor`: longitudinal, lateral.
    pub bristle_stiffness: [f32; 2],
    pub bristle_damping: [f32; 2],
    pub slip: [f32; 2],
}

/// Means of the truck's tire files (`accessory_wheel_data`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TireSpec {
    pub roll_resistance: f32,
    pub grip_factor: f32,
    pub wet_grip: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TruckSpec {
    /// Folder name under `def/vehicle/truck`, for example `kenworth.w900`.
    pub truck: String,
    pub chassis: String,
    /// Sum of the axle kerb weights, kg.
    pub mass_kg: f32,
    /// Front axle first.
    pub axles: Vec<AxleSpec>,
    pub engine: EngineSpec,
    pub gearbox: GearboxSpec,
    pub physics: PhysicsSii,
    pub tires: TireSpec,
    /// `cog_height`, metres (0.9 when the chassis has none).
    pub cog_height: f32,
    /// Chassis `air_resistance`, when it sets one.
    pub air_resistance: Option<f32>,
    /// `max_steering_angle`, degrees.
    pub max_steering_angle: f32,
    /// Wheelbase the chassis wheel processing stores, metres ([`chassis_wheelbase`]): the anti-slip yaw reference `W`. Not
    /// [`TruckSpec::wheelbase`] (the steering base length of 7.6).
    pub chassis_wheelbase: f32,
    pub sway_bar_stiffness: f32,
    pub suspension_class: SuspensionClass,
    /// `tank_size`, liters.
    pub tank_liters: f32,
    /// Box of the chassis model (model frame).
    pub body_min: [f32; 3],
    pub body_max: [f32; 3],
    /// Fifth-wheel point of the chassis model (spec 8.3), model frame.
    pub fifth_wheel: [f32; 3],
    /// Where the cabin joint holds the chassis, chassis model frame (behavior spec
    /// `mass-and-centre` 9.2). `hinge2air`: on the hinge line at the front end of the cabin,
    /// 0.15 m plus the cabin spring travel above the `cabin` locator. `4air`: the locator.
    pub cabin_joint: [f32; 3],
    /// Things the loader could not read; shown by `drive_test`.
    pub notes: Vec<String>,
}

/// A semi-trailer: chassis, axles and mass data (spec 1.6, 6.7, 8.3, 8.4).
/// Positions are in the trailer chassis model frame, as for the truck.
#[derive(Debug, Clone, PartialEq)]
pub struct TrailerSpec {
    pub chassis: String,
    /// The definition files of what is drawn at every wheel: the tire, then
    /// the disc, hub and nuts the install has for this trailer.
    pub wheel_parts: Vec<String>,
    /// z range (front, rear) of the chassis model's collision shapes for the chassis variant, model frame (chase-camera N7 [code+data]).
    /// None when the model ships no collision file or the variant has no shape.
    pub collision_z: Option<(f32, f32)>,
    /// `chassis_mass` plus `body_mass` of the `trailer_def`, kg.
    pub mass_kg: f32,
    /// `gross_trailer_weight_limit`, kg: trailer plus cargo.
    pub gross_limit_kg: f32,
    /// Front axle first. None is powered or steered; `kerb_load_kg` is 0
    /// (the static loads come from the lever rule of 6.7).
    pub axles: Vec<AxleSpec>,
    /// Coupling point of the trailer model (8.3).
    pub kingpin: [f32; 3],
    /// `cog_height`, metres (1.0 when the chassis has none).
    pub cog_height: f32,
    /// `cog_cargo_mass_min`, `cog_cargo_mass_max`, kg.
    pub cog_cargo_mass: (f32, f32),
    /// `cog_cargo_offset_min`, `cog_cargo_offset_max`, metres.
    pub cog_cargo_offset: ([f32; 3], [f32; 3]),
    /// `weight_distribution` (0 truck, 1 semitrailer, 2 trailer, 3 spreader, 4 perimeter); the chassis default is 1 (spec paint-and-lift-axle 8.7).
    pub weight_distribution: u8,
    /// `joint_yaw_limit`, `joint_pitch_limit`, `joint_roll_limit`, degrees,
    /// when the chassis sets one inside 0..90.
    pub joint_limits: [Option<f32>; 3],
    pub suspension_class: SuspensionClass,
    pub body_min: [f32; 3],
    pub body_max: [f32; 3],
    pub notes: Vec<String>,
}

fn unit(vfs: &Vfs, path: &str, kind: &str) -> Result<Unit> {
    units(vfs, path).into_iter().find(|u| u.kind == kind).with_context(|| format!("{path}: no {kind} unit"))
}

fn num(u: &Unit, key: &str) -> Result<f32> {
    let v = u.get(key).with_context(|| format!("{}: no '{key}'", u.name))?;
    v.trim().parse::<f32>().with_context(|| format!("{}: {key} = '{v}'", u.name))
}

fn pair(text: &str) -> Option<(f32, f32)> {
    let (a, b) = text.trim().trim_start_matches('(').trim_end_matches(')').split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn triple(text: &str) -> Option<[f32; 3]> {
    let mut it = text.trim().trim_start_matches('(').trim_end_matches(')').split(',').map(|v| v.trim().parse::<f32>());
    let v = [it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?];
    it.next().is_none().then_some(v)
}

/// `drivetrain_loss` is reset to 0 when negative, at or above the peak torque, or (secondary torque set) at or above `secondary_torque` (`truck-drivetrain` 3.2).
fn loss_reset(loss: f32, torque: f32, secondary: f32) -> bool {
    loss < 0.0 || loss >= torque || (secondary > 0.0 && loss >= secondary)
}

/// A non-empty `auxiliary_brakes` list replaces `engine_brake_positions` with its count (`truck-drivetrain` 3.2).
fn brake_positions(file: u32, aux: usize) -> u32 {
    if aux > 0 { aux as u32 } else { file }
}

fn suspension_class(chassis: &Unit) -> SuspensionClass {
    match chassis.get("suspension_class").map_or("heavy", str::trim).trim_matches('"') {
        "bus" => SuspensionClass::Bus,
        "standard" => SuspensionClass::Standard,
        "sport" => SuspensionClass::Sport,
        _ => SuspensionClass::Heavy,
    }
}

/// Radius and width of a tire, from its model's box.
fn tire_size(vfs: &Vfs, model: &str) -> Result<(f32, f32)> {
    let (min, max) = model_box(vfs, model)?;
    Ok(((max[1] - min[1]).max(max[2] - min[2]) * 0.5, max[0] - min[0]))
}

fn nums(u: &Unit, key: &str) -> Vec<f32> {
    u.all(key).filter_map(|v| v.trim().parse().ok()).collect()
}

fn u32_at(b: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(b.get(at..at + 4).context("pmg cut short")?.try_into()?) as usize)
}

fn f32x3(b: &[u8], at: usize) -> Result<[f32; 3]> {
    let s = b.get(at..at + 12).context("pmg cut short")?;
    Ok([0, 4, 8].map(|o| f32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]])))
}

const PMG_MAGIC: usize = u32::from_le_bytes([0x15, b'g', b'm', b'P']) as usize;

/// Box of a model, from its `.pmg` header.
fn model_box(vfs: &Vfs, pmd: &str) -> Result<([f32; 3], [f32; 3])> {
    let pmg = vfs.read(&format!("{}.pmg", pmd.trim_start_matches('/').trim_end_matches(".pmd")))?;
    ensure!(u32_at(&pmg, 0)? == PMG_MAGIC, "{pmd}: not a 0x15 pmg");
    Ok((f32x3(&pmg, 0x30)?, f32x3(&pmg, 0x3c)?))
}

struct Locator {
    name: String,
    pos: [f32; 3],
    /// Whether a part the chassis variant shows holds it.
    shown: bool,
}

/// Locators of a model with whether `variant` shows their part.
fn locators(vfs: &Vfs, pmd_path: &str, variant: &str) -> Result<Vec<Locator>> {
    let stem = pmd_path.trim_start_matches('/').trim_end_matches(".pmd");
    let pmd = vfs.read(&format!("{stem}.pmd"))?;
    let pmg = vfs.read(&format!("{stem}.pmg"))?;
    ensure!(u32_at(&pmg, 0)? == PMG_MAGIC, "{pmd_path}: not a 0x15 pmg");
    let desc = Descriptor::parse(&pmd)?;
    let variant_index = desc.variants.iter().position(|&v| v == wts_formats::token(variant));
    let (part_count, locator_count) = (u32_at(&pmg, 8)?, u32_at(&pmg, 0x14)?);
    let (part_off, locator_off) = (u32_at(&pmg, 0x4c)?, u32_at(&pmg, 0x50)?);
    let mut shown = vec![variant_index.is_none(); locator_count];
    if let Some(vi) = variant_index {
        for part in 0..part_count {
            let p = part_off + part * 24;
            let (n, first) = (u32_at(&pmg, p + 16)?, u32_at(&pmg, p + 20)?);
            if desc.visible.get(vi).and_then(|v| v.get(part)).copied().unwrap_or(true) {
                for s in shown.iter_mut().skip(first).take(n) {
                    *s = true;
                }
            }
        }
    }
    let mut out = Vec::with_capacity(locator_count);
    for (i, &shown) in shown.iter().enumerate() {
        let o = locator_off + i * 44;
        let name = wts_formats::token_text(u64::from_le_bytes(pmg.get(o..o + 8).context("pmg cut short")?.try_into()?));
        out.push(Locator { name, pos: f32x3(&pmg, o + 8)?, shown });
    }
    Ok(out)
}

/// Picks a definition file: `want` (file stem) if given, else the truck's
/// `fallback[]` entry for `slot`, else the first file of the folder.
fn pick(vfs: &Vfs, base: &str, data: &Unit, slot: &str, want: Option<&str>) -> Result<String> {
    let dir = format!("{base}/{slot}");
    if let Some(w) = want {
        return Ok(format!("{dir}/{w}.sii"));
    }
    if let Some(f) = data.all("fallback").filter_map(|f| f.split_once('|')).find(|(s, _)| *s == slot) {
        let path = format!("{dir}/{}", f.1);
        // A fallback naming a file the truck does not ship (westernstar.57x `transmission|10_speed.sii`) gives way to the
        // slot's own `defaults` entry (spec truck-defs-availability, [data]; stock's handling of the dangling name is unread).
        if vfs.contains(&path) {
            return Ok(path);
        }
        let own = format!("{dir}/");
        let default = data.all("defaults").map(|d| d.trim().trim_matches('"').trim_start_matches('/')).find(|d| d.starts_with(&own) && vfs.contains(d));
        return Ok(default.map_or(path, str::to_string));
    }
    let (mut files, _) = vfs.list(&dir);
    files.retain(|f| f.ends_with(".sii"));
    files.sort();
    files.first().map(|f| format!("{dir}/{f}")).with_context(|| format!("{dir}: no definitions"))
}

/// Which parts to load. `None` takes the truck's own fallback part.
#[derive(Debug, Clone, Default)]
pub struct TruckChoice<'a> {
    /// Folder under `def/vehicle/truck`.
    pub truck: &'a str,
    pub chassis: Option<&'a str>,
    pub engine: Option<&'a str>,
    pub transmission: Option<&'a str>,
}

impl TruckSpec {
    /// Distance from the frontmost steered axle to the reference line of the
    /// steering (the mean of the non-steered axles; spec 7.6), metres.
    pub fn wheelbase(&self) -> f32 {
        let rear: Vec<f32> = self.axles.iter().filter(|a| !a.steered).map(|a| a.z).collect();
        let steered: Vec<f32> = self.axles.iter().filter(|a| a.steered).map(|a| a.z).collect();
        let front = steered.iter().copied().fold(f32::MAX, f32::min);
        let reference = if rear.is_empty() { steered.iter().sum::<f32>() / steered.len().max(1) as f32 } else { rear.iter().sum::<f32>() / rear.len() as f32 };
        reference - front
    }

    /// Reads a stock truck from the game files behind `vfs`.
    pub fn load(vfs: &Vfs, choice: &TruckChoice<'_>) -> Result<TruckSpec> {
        let base = format!("def/vehicle/truck/{}", choice.truck);
        let data = unit(vfs, &format!("{base}/data.sii"), "accessory_truck_data")?;
        let mut notes = Vec::new();

        let chassis_path = pick(vfs, &base, &data, "chassis", choice.chassis)?;
        let chassis = unit(vfs, &chassis_path, "accessory_chassis_data")?;
        let kerb = nums(&chassis, "kerb_weight");
        let residual = nums(&chassis, "residual_travel");
        let powered: Vec<bool> = chassis.all("powered_axle").map(|v| v.trim() == "true").collect();
        ensure!(kerb.len() >= 2, "{chassis_path}: {} kerb weights", kerb.len());
        // ETS2 chassis files of trucks that ship one model for every distance name it `detail_model` only.
        let model = chassis.get("model").or_else(|| chassis.get("detail_model")).with_context(|| format!("{chassis_path}: no model"))?;
        let variant = chassis.get("variant").unwrap_or("default");
        let (body_min, body_max) = model_box(vfs, model)?;

        // Wheel locators are `wheel_f_<n>` / `wheel_r_<n>` with an optional
        // `_<k>` that tells apart the wheel sets of chassis variants sharing
        // one model. Even n is left, odd is right.
        let mut sets: std::collections::BTreeMap<u32, Vec<(bool, u32, [f32; 3], bool)>> = Default::default();
        for l in locators(vfs, model, variant)? {
            let Some(rest) = l.name.strip_prefix("wheel_") else { continue };
            let mut it = rest.split('_');
            let front = match it.next() {
                Some("f") => true,
                Some("r") => false,
                _ => continue,
            };
            let Some(n) = it.next().and_then(|s| s.parse::<u32>().ok()) else { continue };
            let k = it.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            sets.entry(k).or_default().push((front, n, l.pos, l.shown));
        }
        // The wheels of this chassis are the ones in parts its variant shows
        // (front and rear wheels can carry different suffixes).
        let mut shown: Vec<(bool, u32, [f32; 3], bool)> = Vec::new();
        for w in sets.values().flatten().filter(|w| w.3) {
            // A shown part can carry one wheel under two suffixes (Peterbilt 389 `ch_bc`:
            // `wheel_r_0_0` and `wheel_r_0_2` at one place): the lowest suffix stays.
            if !shown.iter().any(|s| s.0 == w.0 && s.1 == w.1) {
                shown.push(*w);
            }
        }
        let chosen = if shown.len() == kerb.len() * 2 {
            shown
        } else {
            notes.push(format!("wheel set not decided by variant '{variant}' ({} wheels shown): took the first set with {} axles", shown.len(), kerb.len()));
            sets.values().find(|s| s.len() == kerb.len() * 2).cloned().with_context(|| format!("{model}: no wheel locator set with {} axles", kerb.len()))?
        };

        let tire = |slot: &str| -> Result<(f32, f32, [f32; 3])> {
            let path = pick(vfs, "def/vehicle", &data, slot, None)?;
            let u = unit(vfs, &path, "accessory_wheel_data")?;
            let (min, max) = model_box(vfs, u.get("model").with_context(|| format!("{path}: no model"))?)?;
            let label = [num(&u, "roll_resistance").unwrap_or(5.5), num(&u, "grip_factor").unwrap_or(1.0), num(&u, "wet_grip").unwrap_or(1.0)];
            Ok(((max[1] - min[1]).max(max[2] - min[2]) * 0.5, max[0] - min[0], label))
        };
        let (front_tire, rear_tire) = (tire("f_tire")?, tire("r_tire")?);
        let tires = TireSpec {
            roll_resistance: (front_tire.2[0] + rear_tire.2[0]) * 0.5,
            grip_factor: (front_tire.2[1] + rear_tire.2[1]) * 0.5,
            wet_grip: (front_tire.2[2] + rear_tire.2[2]) * 0.5,
        };

        let mut axles = Vec::new();
        for front in [true, false] {
            let mut pairs: std::collections::BTreeMap<u32, Vec<[f32; 3]>> = Default::default();
            for w in chosen.iter().filter(|w| w.0 == front) {
                pairs.entry(w.1 / 2).or_default().push(w.2);
            }
            for p in pairs.values() {
                if p.len() != 2 {
                    bail!("{model}: an axle with {} wheel locators", p.len());
                }
                let (radius, width, _) = if front { front_tire } else { rear_tire };
                axles.push(AxleSpec {
                    z: (p[0][2] + p[1][2]) * 0.5,
                    y: (p[0][1] + p[1][1]) * 0.5,
                    half_track: (p[0][0] - p[1][0]).abs() * 0.5,
                    radius,
                    width,
                    dual: width > 0.45,
                    powered: false,
                    steered: false,
                    kerb_load_kg: 0.0,
                    residual_travel: 0.1,
                    liftable: false,
                    damping_factor: None,
                    brake_rotor_diameter: None,
                    disc_brake: false,
                });
            }
        }
        axles.sort_by(|a, b| a.z.total_cmp(&b.z));
        // `steerable_axle[]`: anything but `false` steers; with no array the first axle does (spec 7.6).
        let steerable: Vec<bool> = chassis.all("steerable_axle").map(|v| v.trim() != "false").collect();
        let damping = nums(&chassis, "suspension_damping_factor");
        let rotors = nums(&chassis, "brake_rotor_diameter");
        let discs: Vec<bool> = chassis.all("disc_brake").map(|v| matches!(v.trim(), "true" | "1")).collect();
        for (i, a) in axles.iter_mut().enumerate() {
            a.kerb_load_kg = kerb[i];
            a.powered = powered.get(i).copied().unwrap_or(i > 0);
            a.steered = if steerable.is_empty() { i == 0 } else { steerable.get(i).copied().unwrap_or(false) };
            a.residual_travel = residual.get(i).copied().unwrap_or(0.1);
            a.damping_factor = damping.get(i).copied();
            a.brake_rotor_diameter = rotors.get(i).copied().filter(|d| *d > 0.0);
            a.disc_brake = discs.get(i).copied().unwrap_or(false);
        }

        let engine_path = pick(vfs, &base, &data, "engine", choice.engine)?;
        let e = unit(vfs, &engine_path, "accessory_engine_data")?;
        let mut curve: Vec<(f32, f32)> = e.all("torque_curve").filter_map(pair).collect();
        curve.sort_by(|a, b| a.0.total_cmp(&b.0));
        if curve.is_empty() {
            notes.push("engine has no torque_curve: the built-in curve is used".into());
            curve = vec![(0.0, 0.0), (440.0, 0.5), (1000.0, 1.0), (1300.0, 1.0), (1900.0, 0.77), (2400.0, 0.4), (2600.0, 0.0)];
        }
        let kind = e.get("type").map_or("diesel", str::trim).trim_matches('"').to_string();
        let electric = kind == "electric";
        if electric {
            notes.push("electric engine: simulated with the diesel path".into());
        }
        // Load-time corrections, spec 3.2.
        let mut torque_nm = num(&e, "torque").unwrap_or(0.0);
        if torque_nm <= 0.0 {
            torque_nm = 2000.0;
        }
        let mut volume = num(&e, "volume").unwrap_or(0.0);
        if volume <= 0.8 {
            volume = if kind == "petrol" { 2.0 } else { 12.0 };
        }
        let mut resistance_torque = num(&e, "resistance_torque").unwrap_or(-1.0);
        if resistance_torque < 0.0 {
            resistance_torque = 20.0 * volume;
        }
        let mut flywheel_inertia = num(&e, "flywheel_inertia").unwrap_or(-1.0);
        if flywheel_inertia < 0.0 {
            flywheel_inertia = 4.071505 * (volume / 12.0).max(0.2);
        }
        let mut drivetrain_loss = num(&e, "drivetrain_loss").unwrap_or(0.0);
        let secondary_torque = num(&e, "secondary_torque").unwrap_or(0.0);
        if loss_reset(drivetrain_loss, torque_nm, secondary_torque) {
            drivetrain_loss = 0.0;
        }
        let rpm_idle = num(&e, "rpm_idle").unwrap_or(550.0).clamp(0.0, 1200.0);
        let rpm_limit = num(&e, "rpm_limit").unwrap_or(2500.0);
        let band = |v: f32| v.clamp(rpm_idle, rpm_limit.max(rpm_idle));
        let range = |key: &str, d: (f32, f32)| {
            let r = e.get(key).and_then(pair).unwrap_or(d);
            (band(r.0), band(r.1))
        };
        let engine = EngineSpec {
            name: e.name.clone(),
            torque_nm,
            curve,
            volume,
            resistance_torque,
            rpm_idle,
            cold_start_rpm: num(&e, "cold_start_rpm").unwrap_or(0.0).max(rpm_idle),
            rpm_limit,
            rpm_limit_hysteresis: num(&e, "rpm_limit_hysteresis").unwrap_or(0.0).max(0.0),
            rpm_limit_neutral: band(num(&e, "rpm_limit_neutral").unwrap_or(2500.0)),
            rpm_limit_neutral_hysteresis: num(&e, "rpm_limit_neutral_hysteresis").unwrap_or(0.0).max(0.0),
            rpm_range_low_gear: range("rpm_range_low_gear", (700.0, 1500.0)),
            rpm_range_high_gear: range("rpm_range_high_gear", (1000.0, 1350.0)),
            rpm_range_power: range("rpm_range_power", (1400.0, 1900.0)),
            rpm_range_engine_brake: range("rpm_range_engine_brake", (1500.0, 2500.0)),
            engine_brake: num(&e, "engine_brake").unwrap_or(1.0),
            engine_brake_positions: brake_positions(num(&e, "engine_brake_positions").map_or(3, |v| v as u32), e.all("auxiliary_brakes").count()),
            flywheel_inertia,
            drivetrain_loss,
            turbo: e.get("engine_aspiration").is_none_or(|v| v.trim().trim_matches('"') == "turbocharger"),
            electric,
        };

        let gearbox_path = pick(vfs, &base, &data, "transmission", choice.transmission)?;
        let t = unit(vfs, &gearbox_path, "accessory_transmission_data")?;
        let gearbox = GearboxSpec {
            name: t.name.clone(),
            forward: nums(&t, "ratios_forward"),
            reverse: nums(&t, "ratios_reverse"),
            final_drive: num(&t, "differential_ratio").unwrap_or(1.0),
            shift_time: num(&t, "shift_time").unwrap_or(1.0),
            retarder: num(&t, "retarder").map_or(0, |v| v as u32),
            aux_brakes: t.all("auxiliary_brakes").filter_map(triple).collect(),
            standard_class: t.get("transmission_class").is_some_and(|v| v.trim().trim_matches('"') == "standard"),
            stall_torque_ratio: num(&t, "stall_torque_ratio").unwrap_or(-1.0),
        };
        ensure!(!gearbox.forward.is_empty(), "{gearbox_path}: no forward gears");
        if gearbox.stall_torque_ratio > 0.0 {
            notes.push("torque converter gearbox: simulated as an automatic clutch".into());
        }

        let p = unit(vfs, "def/vehicle/physics.sii", "physics_data")?;
        let f = |key: &str, compiled: f32| num(&p, key).unwrap_or(compiled);
        let mut physics = PhysicsSii {
            steering_speed_coef: f("steering_speed_coef", 4.0),
            steering_angle_coef: f("steering_angle_coef", 2.0),
            steering_ratio_coef: f("steering_ratio_coef", 0.95),
            steering_sensitivity: [
                f("steering_sensitivity_multiplier_0kmh", 1.0),
                f("steering_sensitivity_multiplier_100kmh", 0.4),
                f("steering_sensitivity_multiplier_minimum", 0.2),
                f("steering_sensitivity_multiplier_maximum", 10.0),
            ],
            brake_torque_factor: f("brake_torque_factor", 1.0),
            braking_curve_peak_rel: f("braking_curve_peak_rel", 1.5),
            brake_characteristic_rpm: f("brake_characteristic_rpm", 250.0),
            brake_balance: f("brake_balance", 1.1),
            max_brake_temperature: f("max_brake_temperature", 200.0),
            brake_cooling_rate: f("brake_cooling_rate", 0.01),
            brake_friction_warming_rate: f("brake_friction_warming_rate", 4.0),
            cabin_mass: f("cabin_mass", 650.0),
            cabin_suspension_travel: f("cabin_suspension_travel", 0.05),
            damping_scaling_front_factor: f("damping_scaling_front_factor", 0.68),
            damping_scaling_rear_factor: f("damping_scaling_rear_factor", 1.25),
            damping_scaling_trailer_factor: f("damping_scaling_trailer_factor", 0.35),
            fifth_wheel_pitch: f("fifth_wheel_pitch", 20.0),
            fifth_wheel_roll: f("fifth_wheel_roll", 3.0),
            sway_bar_stiffness_factor: f("sway_bar_stiffness_factor", 2.0),
            thrust_characteristic_viscosity_factor: f("thrust_characteristic_viscosity_factor", 1.0),
            transmission_viscosity_factor: f("transmission_viscosity_factor", 1.0),
            transmission_viscosity_retarder_factor: f("transmission_viscosity_retarder_factor", 1.0),
            wheel_viscosity_factor: f("wheel_viscosity_factor", 1.0),
            clutch_viscosity_factor: f("clutch_viscosity_factor", 1.0),
            clutch_connected_viscosity_factor: f("clutch_connected_viscosity_factor", 10.0),
            inertia_scaling_const: f("inertia_scaling_const", 1.0),
            transmission_rel_flywheel_inertia: f("transmission_rel_flywheel_inertia", 0.5),
            air_resistance: f("air_resistance", 3.0),
            bristle_stiffness: [f("bristle_stiffness_longitudinal_factor", 1.0), f("bristle_stiffness_lateral_factor", 1.0)],
            bristle_damping: [f("bristle_damping_longitudinal_factor", 1.0), f("bristle_damping_lateral_factor", 1.0)],
            slip: [f("slip_longitudinal_factor", 1.0), f("slip_lateral_factor", 1.0)],
        };

        let cog = num(&chassis, "cog_height").unwrap_or(-1.0);
        let lock = num(&chassis, "max_steering_angle").unwrap_or(40.0);
        let suspension_class = suspension_class(&chassis);
        // The truck-side coupling point: the spec leaves the locator's name
        // open (8.3, section 9 row 20). The stock chassis models carry
        // `hook_t<n>` locators over the rear axles; the first one is taken.
        let mut hooks: Vec<(String, [f32; 3])> = locators(vfs, model, variant)?.into_iter().filter(|l| l.name.starts_with("hook_t")).map(|l| (l.name, l.pos)).collect();
        hooks.sort_by(|a, b| a.0.cmp(&b.0));
        let fifth_wheel = match hooks.first() {
            Some(h) => h.1,
            None => {
                let rear: Vec<f32> = axles.iter().filter(|a| !a.steered).map(|a| a.z).collect();
                notes.push("chassis model has no hook_t locator: fifth wheel put over the middle of the rear axles, 1.0 m up".into());
                [0.0, 1.0, rear.iter().sum::<f32>() / rear.len().max(1) as f32]
            }
        };
        // The cabin joint (`mass-and-centre` 9.1, 9.2). The reference point is the chassis
        // model's `cabin` locator. For `hinge2air` the hinge is at the front end of the cabin's
        // bounds; the cabin model's own box stands in for its collision bounds here, taken as
        // sitting on the locator.
        let cabin_at = locators(vfs, model, variant)?.into_iter().find(|l| l.name == "cabin").map(|l| l.pos);
        let cabin_unit = pick(vfs, &base, &data, "cabin", None).and_then(|p| unit(vfs, &p, "accessory_cabin_data"));
        // A cabin with `suspension: false` is part of the chassis: no cabin body, no joint, and its `cabin_mass` is not added (`tire-slip` sixth pass 3, the Volvo VNL).
        if cabin_unit.as_ref().is_ok_and(|cab| cab.get("suspension").is_some_and(|v| v.trim() == "false")) {
            physics.cabin_mass = 0.0;
        }
        let cabin_joint = match (cabin_at, cabin_unit) {
            (Some(at), Ok(cab)) => {
                let hinge = cab.get("suspension_type").is_some_and(|v| v.trim().trim_matches('"') == "hinge2air");
                let front = cab.get("model").or_else(|| cab.get("detail_model")).and_then(|m| model_box(vfs, m).ok()).map(|(lo, _)| lo[2]);
                match (hinge, front) {
                    (true, Some(front)) => [0.0, at[1] + 0.15 + physics.cabin_suspension_travel, at[2] + front],
                    (true, None) => {
                        notes.push("cabin model not read: cabin hinge put over the cabin locator".into());
                        [0.0, at[1] + 0.15 + physics.cabin_suspension_travel, at[2]]
                    }
                    (false, _) => at,
                }
            }
            (Some(at), Err(_)) => {
                notes.push("no cabin definition read: cabin joint put at the cabin locator".into());
                at
            }
            (None, _) => {
                notes.push("chassis model has no cabin locator: cabin joint put at the centre of mass height over the front axle".into());
                [0.0, 0.5 * if cog < 0.0 { 0.9 } else { cog }, axles.first().map_or(0.0, |a| a.z)]
            }
        };
        let wheelbase = chassis_wheelbase(&axles.iter().map(|a| a.z).collect::<Vec<_>>(), &steerable.iter().map(|s| !s).collect::<Vec<_>>());
        Ok(TruckSpec {
            cabin_joint,
            truck: choice.truck.to_string(),
            chassis: chassis.name.clone(),
            mass_kg: kerb.iter().sum(),
            axles,
            engine,
            gearbox,
            physics,
            tires,
            cog_height: crate::mass::load_cog_height(cog, 0, 1, false, false).0,
            air_resistance: num(&chassis, "air_resistance").ok().filter(|a| *a >= 0.0),
            max_steering_angle: if lock <= 0.0 || lock > 70.0 { 40.0 } else { lock },
            chassis_wheelbase: wheelbase,
            sway_bar_stiffness: num(&chassis, "sway_bar_stiffness").unwrap_or(1.0),
            suspension_class,
            tank_liters: num(&chassis, "tank_size").unwrap_or(0.0),
            body_min,
            body_max,
            fifth_wheel,
            notes,
        })
    }

}


/// Wheelbase the chassis wheel processing stores (the anti-slip yaw reference `W` of truck-physics GA-7.1) `[code]`:
/// `|z_0 - z_ref|`, `z_0` the first axle's z and `z_ref` the mean z of the axles whose `steerable_axle[]` entry is `false`
/// (`fixed`, one entry per array element: axles past the array do not count). With none, `z_ref` is the last axle's z,
/// averaged with the one before it when there are two or more axles. 0 without axles.
pub fn chassis_wheelbase(axle_z: &[f32], fixed: &[bool]) -> f32 {
    let Some(&z0) = axle_z.first() else { return 0.0 };
    let (mut sum, mut n) = (0.0f32, 0u32);
    for (z, _) in axle_z.iter().zip(fixed).filter(|(_, f)| **f) {
        sum += z;
        n += 1;
    }
    let z_ref = if n > 0 {
        sum / n as f32
    } else {
        let last = axle_z[axle_z.len() - 1];
        if axle_z.len() > 1 { (last + axle_z[axle_z.len() - 2]) * 0.5 } else { last }
    };
    (z0 - z_ref).abs()
}

/// Which trailer files to load: paths inside the game's file system.
#[derive(Debug, Clone)]
pub struct TrailerChoice<'a> {
    /// The `accessory_chassis_data` file.
    pub chassis: &'a str,
    /// The `trailer_def` file.
    pub definition: &'a str,
    /// The `accessory_wheel_data` file of its tires; `None` takes the one the
    /// install has for the chassis ([`trailer_wheel_part`]).
    pub tire: Option<&'a str>,
    /// The `accessory_trailer_body_data` file.
    pub body: &'a str,
}

impl TrailerChoice<'static> {
    /// The stock 53 ft dry van of ATS, for the physics examples that are
    /// tied to that game. `ots` asks `wts_freight::assets::stock` instead,
    /// which picks by what the install has.
    pub const ATS_DRY_VAN: TrailerChoice<'static> = TrailerChoice {
        chassis: "def/vehicle/trailer_owned/scs.box/chassis/ch_53.sii",
        definition: "def/vehicle/trailer_defs/scs.box.single_53.dryvan.sii",
        tire: None,
        body: "def/vehicle/trailer_owned/scs.box/body/dryvan_53.sii",
    };
}

/// The definition file of one wheel part of a trailer: `slot` is a folder of
/// `/def/vehicle/trailer_wheel/` (`r_tire`, `d_disc`, ...). The part is the one
/// the trailer family's own `data.sii` names in a `fallback[]: "<slot>|<file>"`
/// line (ETS2's box trailers and the ATS dropdeck have them), else the first
/// file of the folder by name. `chassis` is the chassis file, which sits in
/// `/def/vehicle/trailer_owned/<family>/chassis/`.
///
/// Source: the install's own files; `accessory_trailer_data` is listed on the
/// SCS modding wiki's units page.
pub fn trailer_wheel_part(vfs: &Vfs, chassis: &str, slot: &str) -> Option<String> {
    let folder = format!("def/vehicle/trailer_wheel/{slot}");
    let (files, _) = vfs.list(&folder);
    let family = chassis.trim_start_matches('/').rsplitn(3, '/').nth(2);
    let named = family.and_then(|f| units(vfs, &format!("{f}/data.sii")).into_iter().find(|u| u.kind == "accessory_trailer_data")).and_then(|u| {
        u.all("fallback").filter_map(|v| v.trim().trim_matches('"').split_once('|').map(|(s, f)| (s.to_string(), f.to_string()))).find(|(s, f)| s == slot && files.contains(f)).map(|(_, f)| f)
    });
    let file = named.or_else(|| files.iter().find(|f| f.ends_with(".sii")).cloned())?;
    Some(format!("{folder}/{file}"))
}

impl TrailerSpec {
    /// Reads a stock semi-trailer from the game files behind `vfs`.
    ///
    /// Sources: the SCS modding wiki pages for `trailer_def` and
    /// `accessory_chassis_data`
    /// (<https://modding.scssoft.com/wiki/Documentation/Engine/Units/trailer_def>,
    /// <https://modding.scssoft.com/wiki/Documentation/Engine/Units/accessory_chassis_data>).
    pub fn load(vfs: &Vfs, choice: &TrailerChoice<'_>) -> Result<TrailerSpec> {
        let mut notes = Vec::new();
        let def = unit(vfs, choice.definition, "trailer_def")?;
        let chassis = unit(vfs, choice.chassis, "accessory_chassis_data")?;
        let model = chassis.get("model").with_context(|| format!("{}: no model", choice.chassis))?;
        let variant = chassis.get("variant").unwrap_or("default");
        let (mut body_min, mut body_max) = model_box(vfs, model)?;
        // The box in the file's header is wider than the frame on the flatbed
        // family (z -8.0 to 10.6 m around a frame of -6.4 to 8.2 m): the ground
        // points then hang 2.6 m ahead of the kingpin and 2.4 m behind the
        // tail. Where the header is over a metre off, the vertices' own extent
        // along the trailer is taken.
        if let Ok(m) = wts_formats::model::Model::load(vfs, model.trim_start_matches('/')) {
            let (lo, hi) = m.pieces.iter().flat_map(|p| p.positions.iter()).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[2]), hi.max(v[2])));
            if lo < hi && (lo - body_min[2] > 1.0 || body_max[2] - hi > 1.0) {
                notes.push(format!("chassis box along the trailer {:.2} .. {:.2} m taken from its vertices (the file's header says {:.2} .. {:.2})", lo, hi, body_min[2], body_max[2]));
                (body_min[2], body_max[2]) = (lo, hi);
            }
        }
        // Wheels: `wheel_r_<n>` locators of the chassis model (`wheel_d_<n>` on a
        // drop deck, whose smaller wheels are the `d_*` wheel parts), and those
        // of each `axle_model[]` hung on the chassis model's `axle_<i>` locator.
        let own = locators(vfs, model, variant)?;
        let is_wheel = |l: &&Locator| l.name.starts_with("wheel_r_") || l.name.starts_with("wheel_d_");
        let mut wheels: Vec<[f32; 3]> = own.iter().filter(is_wheel).map(|l| l.pos).collect();
        let mut any_r = own.iter().any(|l| l.name.starts_with("wheel_r_"));
        for (i, axle_model) in chassis.all("axle_model").enumerate() {
            let name = format!("axle_{i}");
            let at = own.iter().find(|l| l.name == name).with_context(|| format!("{model}: no {name} locator"))?.pos;
            let on_axle = locators(vfs, axle_model.trim().trim_matches('"'), "default")?;
            any_r |= on_axle.iter().any(|l| l.name.starts_with("wheel_r_"));
            for l in on_axle.iter().filter(is_wheel) {
                wheels.push([at[0] + l.pos[0], at[1] + l.pos[1], at[2] + l.pos[2]]);
            }
        }
        // The wheel parts: the chosen tire or the install's own for the chassis, then disc, hub and nuts.
        let class = if any_r { 'r' } else { 'd' };
        let part = |kind: &str| trailer_wheel_part(vfs, choice.chassis, &format!("{class}_{kind}"));
        let tire_file = match choice.tire {
            Some(t) => t.to_string(),
            None => part("tire").with_context(|| format!("no trailer tire in def/vehicle/trailer_wheel/{class}_tire"))?,
        };
        let tire = unit(vfs, &tire_file, "accessory_wheel_data")?;
        let (radius, width) = tire_size(vfs, tire.get("model").with_context(|| format!("{tire_file}: no model"))?)?;
        let wheel_parts: Vec<String> = std::iter::once(tire_file).chain(["disc", "hub", "nuts"].into_iter().filter_map(part)).collect();
        if chassis.get("axle_model_sliding_limits").is_some() {
            notes.push("sliding axle group left where the model puts it".into());
        }
        // Pair left and right wheels by their place along the trailer.
        wheels.sort_by(|a, b| a[2].total_cmp(&b[2]).then(a[0].total_cmp(&b[0])));
        ensure!(!wheels.is_empty() && wheels.len() % 2 == 0, "{model}: {} wheel locators", wheels.len());
        let residual = nums(&chassis, "residual_travel");
        let damping = nums(&chassis, "suspension_damping_factor");
        let lift: Vec<bool> = chassis.all("liftable_axle").map(|v| v.trim() == "true").collect();
        let mut axles = Vec::new();
        for (i, p) in wheels.chunks(2).enumerate() {
            ensure!((p[0][2] - p[1][2]).abs() < 0.05, "{model}: wheel locators do not pair into axles");
            axles.push(AxleSpec {
                z: (p[0][2] + p[1][2]) * 0.5,
                y: (p[0][1] + p[1][1]) * 0.5,
                half_track: (p[0][0] - p[1][0]).abs() * 0.5,
                radius,
                width,
                dual: width > 0.45,
                powered: false,
                steered: false,
                kerb_load_kg: 0.0,
                residual_travel: residual.get(i).copied().unwrap_or(0.1),
                liftable: lift.get(i).copied().unwrap_or(false),
                damping_factor: damping.get(i).copied(),
                brake_rotor_diameter: None,
                disc_brake: false,
            });
        }

        // The trailer-side coupling point (8.3): the `hook<n>` locator
        // nearest the front of the chassis model.
        let kingpin = own
            .iter()
            .filter(|l| l.name.starts_with("hook") && l.name[4..].chars().all(|c| c.is_ascii_digit()))
            .min_by(|a, b| a.pos[2].total_cmp(&b.pos[2]))
            .map(|l| l.pos)
            .with_context(|| format!("{model}: no hook locator for the coupling point"))?;
        ensure!(kingpin[2] < axles[0].z, "{model}: coupling point behind the first axle");

        let limit = |key: &str| num(&chassis, key).ok().filter(|v| (0.0..=90.0).contains(v));
        let cog = num(&chassis, "cog_height").unwrap_or(-1.0);
        // `cog_height` default after load (`mass-and-centre` 11.5): 0.9 for a truck distribution (forced when the chassis has powered
        // axles and is not `powered_trailer`), else 1.0. The `weight_distribution` field below keeps the file value (other rules read it).
        let wd_file = match chassis.get("weight_distribution").map_or("semitrailer", str::trim).trim_matches('"') {
            "truck" => 0,
            "trailer" => 2,
            "spreader" => 3,
            "perimeter" => 4,
            _ => 1,
        };
        let powered_trailer = chassis.get("powered_trailer").is_some_and(|v| v.trim() == "true");
        let cog = crate::mass::load_cog_height(cog, wd_file, chassis.all("powered_axle").count(), powered_trailer, false).0;
        let offset =|key: &str, d: [f32; 3]| chassis.get(key).and_then(triple).unwrap_or(d);
        let collision_z = wts_formats::collision::load(vfs, model).ok().flatten().and_then(|c| c.z_bounds(variant));
        Ok(TrailerSpec {
            chassis: chassis.name.clone(),
            collision_z,
            // Stock weighs the trailer by the chassis' `trailer_mass` (`tire-slip` fifth pass A3: 5,600 kg for the bottom dump, not the
            // definition's `chassis_mass` plus `body_mass` 8,451 kg); the definition only when the chassis has none.
            mass_kg: num(&chassis, "trailer_mass").or_else(|_| num(&def, "chassis_mass").map(|m| m + num(&def, "body_mass").unwrap_or(0.0))).unwrap_or(7000.0),
            gross_limit_kg: num(&def, "gross_trailer_weight_limit").unwrap_or(0.0),
            axles,
            kingpin,
            cog_height: cog,
            cog_cargo_mass: (num(&chassis, "cog_cargo_mass_min").unwrap_or(0.0), num(&chassis, "cog_cargo_mass_max").unwrap_or(20_000.0)),
            cog_cargo_offset: (offset("cog_cargo_offset_min", [0.0; 3]), offset("cog_cargo_offset_max", [0.0, 0.6, 0.0])),
            weight_distribution: match chassis.get("weight_distribution").map_or("semitrailer", str::trim).trim_matches('"') {
                "truck" => 0,
                "trailer" => 2,
                "spreader" => 3,
                "perimeter" => 4,
                _ => 1,
            },
            joint_limits: [limit("joint_yaw_limit"), limit("joint_pitch_limit"), limit("joint_roll_limit")],
            suspension_class: suspension_class(&chassis),
            wheel_parts,
            body_min,
            body_max,
            notes,
        })
    }

    /// The heaviest cargo the trailer may carry, kg.
    pub fn max_cargo_kg(&self) -> f32 {
        (self.gross_limit_kg - self.mass_kg).max(0.0)
    }
}

#[cfg(test)]
mod load_rule_tests {
    use super::*;

    #[test]
    fn s3_2_drivetrain_loss_reset_against_secondary_torque() {
        assert!(!loss_reset(100.0, 2000.0, 0.0));
        assert!(loss_reset(-1.0, 2000.0, 0.0));
        assert!(loss_reset(2000.0, 2000.0, 0.0));
        assert!(!loss_reset(300.0, 2000.0, 400.0));
        assert!(loss_reset(400.0, 2000.0, 400.0));
        assert!(!loss_reset(500.0, 2000.0, 0.0));
    }

    #[test]
    fn s3_2_auxiliary_brakes_count_replaces_engine_brake_positions() {
        assert_eq!(brake_positions(3, 0), 3);
        assert_eq!(brake_positions(3, 5), 5);
        assert_eq!(brake_positions(3, 3), 3);
    }
}

#[cfg(test)]
mod chassis_field_tests {
    use super::*;

    // chase-camera N7 [code+data]: A + B is the trailer's collision length along z; bottom_dump 45 ft 13.418, ch_53_f reefer 16.627.
    #[test]
    #[ignore = "reads the player's install"]
    fn n7_trailer_collision_length_from_the_install() -> Result<()> {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let vfs = Vfs::open(std::path::Path::new(&game))?;
        let van = TrailerSpec::load(&vfs, &TrailerChoice::ATS_DRY_VAN)?;
        let (front, rear) = van.collision_z.context("53 ft dry van: no collision box")?;
        println!("ch_53 collision z {front:.3} .. {rear:.3}, length {:.3}", rear - front);
        // The spec's ch_53_f rear z is 11.994 (reefer and dry van share the chassis tail); the front differs with the variant.
        assert!((rear - 11.994).abs() < 0.01, "rear {rear}");
        Ok(())
    }

    // truck-physics-complete 1.3, 1.4 (data answers data-TP-04, data-TP-14): the chassis fields no stock truck sets read as absent.
    #[test]
    fn chassis_tank_and_rotor_fields() {
        let text = "accessory_chassis_data : t.chassis\n{\n tank_size: 758\n brake_rotor_diameter[]: 0.308\n brake_rotor_diameter[]: 0.356\n disc_brake[]: true\n disc_brake[]: false\n}\n";
        let units = wts_formats::sii::parse(text, &mut |_| None);
        let u = &units[0];
        assert_eq!(num(u, "tank_size").unwrap(), 758.0);
        assert_eq!(nums(u, "brake_rotor_diameter"), vec![0.308, 0.356]);
        assert_eq!(u.all("disc_brake").count(), 2);
        let none = wts_formats::sii::parse("accessory_chassis_data : t.c\n{\n tank_size: 833\n}\n", &mut |_| None);
        assert!(nums(&none[0], "brake_rotor_diameter").is_empty() && none[0].all("disc_brake").next().is_none());
    }
}
