//! The trailer of `ots play --trailer`: the install's stock dry van, put
//! together from the definition files of the player's install at start-up,
//! and the coupling between it and the truck. `docs/trailer.md` lists what is
//! read, what is drawn and what is still missing.
//!
//! How an owned trailer is assembled (SCS modding wiki,
//! "Documentation/Engine/Units": `accessory_chassis_data`,
//! `accessory_trailer_body_data`, `accessory_addon_data`,
//! `accessory_wheel_data`, `accessory_rim_data`; model and locator layout
//! from ConverterPIX, see `wts_formats::locator`):
//! - the chassis model is the trailer's frame. Each `axle_model[i]` hangs on
//!   its `axle_<i>` locator and carries the `wheel_r_*` locators;
//! - the body model sits on the chassis' `body` locator, with the variant the
//!   body unit names;
//! - every addon in the `defaults[]` of the chassis and the body is authored
//!   around the locator named after its folder, on a model already placed;
//! - tire, disc, hub and nuts sit at every wheel with a `left` and a `right`
//!   variant, as on the truck;
//! - the landing gear is `trailer_brace_model` (skinned, moved by
//!   `trailer_brace_anim`). The animation is not read: the model is drawn as
//!   stored (legs down) while the trailer stands alone and left out while it
//!   is coupled.
//!
//! The models are cooked in memory with the truck loader's functions
//! (`truck_model::cook`) and added to the truck's chunk: the renderer has one
//! moving object, so the trailer's instances are written each frame in the
//! truck's frame.
//!
//! The physics is `wts-drive`'s trailer. Uncoupled, the trailer has no
//! physics: it stays at the pose it had when the pin was pulled.

use std::collections::HashMap;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use glam::{DVec3, Mat3, Quat, Vec3};
use wts_cook::blob::path_hash;
use wts_drive::{MAX_WHEELS, TrailerChoice, TrailerSpec, TrailerState, Truck, TruckState};
use wts_formats::defs::units;
use wts_formats::model::Model;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_render::{Renderer, SharedChunk, SharedMesh};

use super::WheelDraw;
use super::truck_model::{Cooked, Finished, Materials, cook, frame, triple};

/// The fifth wheel has to be this close to the kingpin to couple, metres (ours).
const COUPLE_REACH: f32 = 1.0;
/// Coupling and uncoupling wait for the truck to be slower than this, m/s (ours).
const COUPLE_SPEED: f32 = 1.5;

#[derive(Clone, PartialEq)]
enum Place {
    /// The trailer's frame.
    Frame,
    /// The locator of this name on a model placed earlier.
    Locator(String),
    /// Every wheel.
    Wheels,
    /// On the body's loading area of this number (its `larea_s_<n>` and `larea_e_<n>` locators),
    /// this many metres along it from its start, in the middle of its width.
    Area(usize, f32),
    /// The locator of this name on a model placed earlier, moved and turned by this much in the
    /// locator's own frame.
    At(String, Vec3, Quat),
}

struct Part {
    source: String,
    pmd: String,
    variant: String,
    look: String,
    place: Place,
    /// The landing gear model.
    brace: bool,
}

struct Placed {
    mesh: u32,
    /// The mesh's extras offset (`Cooked::extras`).
    extras: u32,
    pos: Vec3,
    rot: Quat,
    draws: Vec<(u32, u32)>,
    wheel: Option<usize>,
    /// Landing gear: drawn only uncoupled (true) or only coupled (false).
    legs: Option<bool>,
}

/// The trailer as the frame loop moves it.
pub(super) struct TrailerDraw {
    pub chunk: Option<SharedChunk>,
    /// Flares hook (crate::flares): the placed models that may carry lamps.
    pub lamps: Vec<crate::flares::LampPart>,
    /// Every instance that is not a wheel: number, position and basis in the
    /// trailer's frame, and when it is shown (see [`Placed::legs`]).
    fixed: Vec<(usize, Vec3, Mat3, Option<bool>)>,
    wheels: Vec<WheelDraw>,
    spin: [f32; MAX_WHEELS],
    /// How far behind the truck's origin the trailer's tail is, metres.
    pub reach: f32,
    /// A + B of the chase camera's trailer term, metres: the trailer's collision length along z (chase-camera N7); 0 without a collision box.
    pub length: f32,
}

/// The cargo the next trailer loaded carries on its deck: the cargo's name in `/def/cargo` and how
/// many units of it. The job sets it before the trailer is loaded.
pub(super) static CARGO: std::sync::Mutex<Option<(String, u32)>> = std::sync::Mutex::new(None);

/// The company whose livery the next trailer loaded wears (spec paint-and-lift-axle section 2): the job sets it to
/// the pick-up company (the spec reads "source" as the natural choice, not proven). Env `OTS_TRAILER_LOOK` names a look directly.
pub(super) static COMPANY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The destination company: its look is used when the source's is `plain` (firstjob-complete D R33a, economy-complete 4.5, C4).
pub(super) static DEST_COMPANY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// A company's `trailer_look` (`def/company/<base>[.<pack>].sui`), or its own name token when unset (economy-complete 4.5).
fn company_look(vfs: &Vfs, base: &str) -> String {
    let (files, _) = vfs.list("def/company");
    let mut names: Vec<&String> = files.iter().filter(|f| f.strip_prefix(base).is_some_and(|r| r == ".sui" || (r.starts_with('.') && r.ends_with(".sui")))).collect();
    names.sort_by_key(|f| f.len());
    names
        .into_iter()
        .find_map(|f| {
            let text = String::from_utf8_lossy(&vfs.read(&format!("def/company/{f}")).ok()?).into_owned();
            text.lines().find_map(|l| l.trim().strip_prefix("trailer_look:").map(|v| v.trim().trim_matches('"').to_string()))
        })
        .unwrap_or_else(|| base.to_string())
}

/// The livery of a company on a trailer family (`def/company/<id>.sui` `trailer_look`, then
/// `def/vehicle/trailer/<family>/company_paint_job/<look>.sii`): its look and mask, `None` when the family has no file for the look
/// (the empty `default.sii`: the flat paint stays).
fn livery(vfs: &Vfs, chassis: &str) -> Option<(String, super::paint_job::PaintMask)> {
    let look = match std::env::var("OTS_TRAILER_LOOK") {
        Ok(l) if !l.trim().is_empty() => l.trim().to_string(),
        _ => {
            let company = COMPANY.lock().ok()?.clone()?;
            let mut look = company_look(vfs, &company);
            if look == "plain" {
                look = company_look(vfs, &DEST_COMPANY.lock().ok()?.clone()?); // R33a: the destination's look when the source's is plain
            }
            look
        }
    };
    // `def/vehicle/trailer_owned/scs.box/chassis/ch_53.sii` -> family `scs_box`
    let family = chassis.split('/').nth(3)?.replace('.', "_");
    let file = format!("def/vehicle/trailer/{family}/company_paint_job/{look}.sii");
    let u = units(vfs, &file).into_iter().find(|u| u.kind == "accessory_paint_job_data")?;
    super::paint_job::PaintMask::read(&u).map(|m| (look, m))
}

/// The cargo's models on the body's loading areas. From the game's files: the body states
/// `cargo_areas[]` (width, length) and its model has their corners as `larea_s_<n>` and
/// `larea_e_<n>`; `/def/vehicle/cargo/<name>/` has `cargo_model_match` units with the model's
/// `dimensions` and the `accessory_cargo_data` file of the model. How many are put where is ours:
/// as many as the job counts and fit end to end, the first area first, each row in the middle of
/// its area.
fn cargo_parts(vfs: &Vfs, body: &Unit, name: &str, count: u32) -> Result<Vec<Part>> {
    let areas: Vec<(f32, f32)> = body
        .all("cargo_areas")
        .filter_map(|t| {
            let mut it = t.trim().trim_start_matches('(').trim_end_matches(')').split(',').map(|v| v.trim().parse::<f32>());
            Some((it.next()?.ok()?, it.next()?.ok()?))
        })
        .collect();
    if areas.is_empty() {
        bail!("the body states no cargo_areas");
    }
    let dir = format!("def/vehicle/cargo/{name}");
    let (mut files, _) = vfs.list(&dir);
    files.sort();
    for f in files {
        let path = format!("{dir}/{f}");
        let Some(m) = units(vfs, &path).into_iter().find(|u| u.kind == "cargo_model_match") else { continue };
        let Some(data) = m.all("data_path").next().map(|d| d.trim().trim_matches('"').trim_start_matches('/').to_string()) else { continue };
        let Some(acc) = units(vfs, &data).into_iter().find(|u| u.kind == "accessory_cargo_data") else { continue };
        let Some(pmd) = text(&acc, "model") else { continue };
        // The `custom` method: the body's `cargo_custom_loads_path` folder has a
        // `cargo_custom_load_data` unit for this cargo with its `offset` (metres) and `rotation`
        // (degrees about X, Y, Z) from the body model's `cargo` locator.
        if word(&m, "loading_method", "") == "custom" && body.all("cargo_loading_methods").any(|v| v.trim() == "custom") {
            let loads = text(body, "cargo_custom_loads_path").unwrap_or_default();
            let load = vfs.list(&loads).0.iter().flat_map(|f| units(vfs, &format!("{loads}/{f}"))).find(|u| u.kind == "cargo_custom_load_data" && word(u, "cargo_token", "") == name);
            if let Some(load) = load {
                let offset = load.get("offset").and_then(triple).unwrap_or(Vec3::ZERO);
                let deg = load.get("rotation").and_then(triple).unwrap_or(Vec3::ZERO);
                let turn = Quat::from_euler(glam::EulerRot::YXZ, deg.y.to_radians(), deg.x.to_radians(), deg.z.to_radians());
                println!("trailer model: cargo {name}: {pmd} on the body's cargo locator, offset {offset:?}, rotation {deg:?} degrees ({loads})");
                return Ok(vec![Part { source: path.clone(), pmd, variant: word(&acc, "variant", "default"), look: word(&acc, "look", "default"), place: Place::At("cargo".into(), offset, turn), brace: false }]);
            }
        }
        let Some(dim) = m.get("dimensions").and_then(triple) else { continue };
        let mut out = Vec::new();
        let mut left = count.max(1);
        for (i, &(_, len)) in areas.iter().enumerate() {
            // save-job-take.md 7.3 step 5 [code]: the rows along an area are floor(l / dimZ + 1e-5) and the width counts
            // as max(w, dimX), so a cargo wider than the area (a 3.2 m engine on a 2.4 m flatbed) still gets its column.
            if dim.z < 0.1 {
                continue;
            }
            let n = (((len / dim.z) + 1e-5).floor() as u32).min(left);
            let first = (len - n as f32 * dim.z) * 0.5;
            for k in 0..n {
                out.push(Part { source: path.clone(), pmd: pmd.clone(), variant: word(&acc, "variant", "default"), look: word(&acc, "look", "default"), place: Place::Area(i, first + (k as f32 + 0.5) * dim.z), brace: false });
            }
            left -= n;
            if left == 0 {
                break;
            }
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }
    bail!("no cargo_model_match in /{dir} fits the body's cargo areas")
}

fn unit_of(vfs: &Vfs, path: &str, kind: &str) -> Result<Unit> {
    units(vfs, path).into_iter().find(|u| u.kind == kind).with_context(|| format!("{path}: no {kind}"))
}

fn text(u: &Unit, key: &str) -> Option<String> {
    u.get(key).map(|v| v.trim().trim_matches('"').trim_start_matches('/').to_string()).filter(|v| !v.is_empty())
}

fn word(u: &Unit, key: &str, default: &str) -> String {
    u.get(key).map_or(default, str::trim).trim_matches('"').to_string()
}

/// Reads and cooks the trailer `spec` was loaded from (`choice`).
/// `rest_compression` is each wheel's suspension compression at the design
/// load; `fifth_wheel_z` is the truck's coupling point along its own Z.
pub(super) fn load(vfs: &Vfs, jobs: &Jobs, spec: &TrailerSpec, choice: &TrailerChoice<'_>, rest_compression: &[f32], fifth_wheel_z: f32) -> Result<TrailerDraw> {
    let t0 = Instant::now();
    let chassis = unit_of(vfs, choice.chassis, "accessory_chassis_data")?;
    let body = unit_of(vfs, choice.body, "accessory_trailer_body_data")?;
    let mut parts: Vec<Part> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut paint = Vec3::ONE;

    let chassis_pmd = text(&chassis, "model").with_context(|| format!("{}: no model", choice.chassis))?;
    parts.push(Part { source: choice.chassis.into(), pmd: chassis_pmd.clone(), variant: word(&chassis, "variant", "default"), look: word(&chassis, "look", "default"), place: Place::Frame, brace: false });
    for (i, m) in chassis.all("axle_model").enumerate() {
        parts.push(Part { source: choice.chassis.into(), pmd: m.trim().trim_matches('"').trim_start_matches('/').into(), variant: "default".into(), look: "default".into(), place: Place::Locator(format!("axle_{i}")), brace: false });
    }
    if let Some(m) = text(&chassis, "trailer_brace_model") {
        parts.push(Part { source: choice.chassis.into(), pmd: m, variant: "default".into(), look: "default".into(), place: Place::Frame, brace: true });
        notes.push(format!("{}: trailer_brace_anim not read (the landing gear is drawn down or not at all)", choice.chassis));
    }
    if let Some(m) = text(&body, "model") {
        parts.push(Part { source: choice.body.into(), pmd: m, variant: word(&body, "variant", "default"), look: word(&body, "look", "default"), place: Place::Locator("body".into()), brace: false });
    }
    for d in chassis.all("defaults").chain(body.all("defaults")) {
        let path = d.trim().trim_matches('"').trim_start_matches('/');
        let Some(u) = units(vfs, path).into_iter().find(|u| u.kind.starts_with("accessory_")) else {
            notes.push(format!("{path}: no accessory unit"));
            continue;
        };
        if u.kind == "accessory_paint_job_data" {
            paint = u.get("base_color").and_then(triple).unwrap_or(paint);
            continue;
        }
        // The slot is the folder the file is in.
        let slot = path.rsplit('/').nth(1).unwrap_or("").to_string();
        match text(&u, "exterior_model") {
            Some(m) => parts.push(Part { source: path.into(), pmd: m, variant: word(&u, "variant", "default"), look: word(&u, "look", "default"), place: Place::Locator(slot), brace: false }),
            None => notes.push(format!("{path}: no exterior_model")),
        }
    }
    // ---- the cargo on the deck
    if let Some((name, count)) = CARGO.lock().ok().and_then(|g| g.clone()) {
        match cargo_parts(vfs, &body, &name, count) {
            Ok(list) => {
                notes.push(format!("cargo {name}: {} model(s) on the deck from {}", list.len(), list[0].source));
                parts.extend(list);
            }
            Err(e) => notes.push(format!("cargo {name}: not drawn ({e:#})")),
        }
    }
    // ---- the rear plate: the chassis locator whose hookup is `license.plate_rear`, with the truck's
    // plate quad and a picture of the state's `trailer` plate type (plates.rs)
    if super::plates::enabled() {
        let hook = vfs.read(&format!("{}.pmg", chassis_pmd.trim_end_matches(".pmd"))).ok().and_then(|b| wts_formats::locator::hookups(&b).ok()).and_then(|h| h.iter().position(|n| n.as_deref() == Some("license.plate_rear")));
        match hook.and_then(|i| wts_formats::locator::load(vfs, &chassis_pmd).ok()?.get(i).map(|l| l.name.clone())) {
            Some(name) => parts.push(Part { source: "plate:trailer".into(), pmd: "vehicle/truck/share/lp_proxy.pmd".into(), variant: "default".into(), look: "default".into(), place: Place::Locator(name), brace: false }),
            None => notes.push(format!("{chassis_pmd}: no locator with the hookup license.plate_rear; no rear plate")),
        }
    }
    for file in spec.wheel_parts.iter().map(String::as_str) {
        match units(vfs, file).into_iter().find(|u| u.kind == "accessory_wheel_data" || u.kind == "accessory_rim_data") {
            Some(u) => {
                if let Some(m) = text(&u, "model") {
                    parts.push(Part { source: file.into(), pmd: m, variant: String::new(), look: word(&u, "look", "default"), place: Place::Wheels, brace: false });
                }
            }
            None => notes.push(format!("{file}: no wheel part unit")),
        }
    }

    // ---- every model, cooked on the jobs
    let mut paths: Vec<String> = parts.iter().map(|p| p.pmd.clone()).collect();
    paths.sort();
    paths.dedup();
    let cooked: Vec<Result<Cooked>> = jobs.map(&paths, 1, &|p| cook(vfs, p));
    let mut models: HashMap<&str, (u32, &Cooked)> = HashMap::new();
    let mut meshes = Vec::new();
    for (path, c) in paths.iter().zip(&cooked) {
        match c {
            Ok(c) => {
                models.insert(path, (meshes.len() as u32, c));
                meshes.push(SharedMesh { key: path_hash(&format!("/play/trailer/{path}")), data: c.mesh.clone() });
            }
            Err(e) => notes.push(format!("{path}: not loaded ({e:#})")),
        }
    }
    if !models.contains_key(chassis_pmd.as_str()) {
        bail!("{chassis_pmd}: the chassis model did not load");
    }
    // The chassis model's own landing gear parts, when it has any geometry in them.
    let part_names = Model::load(vfs, &chassis_pmd).map(|m| m.part_names).unwrap_or_default();
    let part_of = |name: &str| part_names.iter().position(|&t| t == wts_formats::token(name)).map(|p| p as u32);

    // ---- materials, as the truck loader makes them
    let mut mats = Materials::new(paint);
    if let Some((look, mask)) = livery(vfs, choice.chassis) {
        notes.push(format!("livery {look}: {}", mask.tag()));
        mats.mask = Some(mask);
    }
    let mut material = |path: &str| -> u32 { mats.index(vfs, path) };

    // ---- placing: the chassis first, then whatever finds its locator
    let wheel_at: Vec<Vec3> = spec.axles.iter().flat_map(|a| [-1.0f32, 1.0].map(|side| Vec3::new(side * a.half_track, a.y, a.z))).collect();
    let mut locators: HashMap<String, (Vec3, Quat)> = HashMap::new();
    let mut placed: Vec<Placed> = Vec::new();
    let mut waiting: Vec<&Part> = parts.iter().collect();
    let mut triangles = 0usize;
    let mut lamp_parts = Vec::new(); // flares hook (crate::flares)
    let mut own_legs = false;
    for pass in 0..4 {
        let mut next = Vec::new();
        for part in waiting {
            let Some(&(mesh, c)) = models.get(part.pmd.as_str()) else { continue };
            // The draws of a variant, or of one part whatever the variant shows.
            let draws_of = |variant: &str, only: Option<u32>, material: &mut dyn FnMut(&str) -> u32| -> Vec<(u32, u32)> {
                let v = c.variants.iter().position(|&t| t == wts_formats::token(variant)).unwrap_or(0);
                let l = c.looks.iter().position(|&t| t == wts_formats::token(&part.look)).unwrap_or(0);
                let mut out = Vec::new();
                for (si, s) in c.mesh.submeshes.iter().enumerate() {
                    let shown = match only {
                        Some(p) => s.part == p,
                        None => c.visible.get(v).and_then(|r| r.get(s.part as usize)).copied().unwrap_or(true),
                    };
                    if let (true, Some(path)) = (shown, c.materials.get(l).and_then(|r| r.get(s.material as usize)).filter(|p| !p.is_empty())) {
                        out.push((si as u32, material(path)));
                    }
                }
                out
            };
            if part.place == Place::Wheels {
                for (wheel, &pos) in wheel_at.iter().enumerate() {
                    let side = if wheel % 2 == 0 { "left" } else { "right" };
                    placed.push(Placed { mesh, extras: c.extras, pos, rot: Quat::IDENTITY, draws: draws_of(side, None, &mut material), wheel: Some(wheel), legs: None });
                    triangles += c.triangles / 2;
                }
                continue;
            }
            let at = match &part.place {
                Place::Locator(name) => locators.get(name).copied(),
                Place::At(name, by, turn) => locators.get(name).map(|&(p, r)| (p + r * *by, (r * *turn).normalize())),
                Place::Area(i, along) => match (locators.get(&format!("larea_s_{i}")), locators.get(&format!("larea_e_{i}"))) {
                    (Some(&(s, r)), Some(&(e, _))) => Some((Vec3::new((s.x + e.x) * 0.5, s.y, s.z + along * (e.z - s.z).signum()), r)),
                    _ => None,
                },
                _ => Some((Vec3::ZERO, Quat::IDENTITY)),
            };
            let Some((mut pos, rot)) = at else {
                next.push(part);
                continue;
            };
            let plate = part.source.starts_with("plate:");
            if plate {
                pos += rot * Vec3::new(0.0, 0.0, super::plates::lift()); // off what is behind it, as on the truck
            }
            for l in &c.locators {
                let (lp, lr) = frame(l);
                locators.entry(l.name.clone()).or_insert((pos + rot * lp, (rot * lr).normalize()));
            }
            if part.brace {
                if !own_legs {
                    placed.push(Placed { mesh, extras: c.extras, pos, rot, draws: draws_of(&part.variant, None, &mut material), wheel: None, legs: Some(true) });
                    triangles += c.triangles;
                }
                continue;
            }
            lamp_parts.push(crate::flares::LampPart { pmd: part.pmd.clone(), variant: part.variant.clone(), pos, rot, outside: false }); // flares hook
            // A plate's material carries its side after a `#`: same file, its own picture (truck_model.rs).
            let draws = if plate { draws_of(&part.variant, None, &mut |p: &str| material(&format!("{p}#{}", part.source))) } else { draws_of(&part.variant, None, &mut material) };
            placed.push(Placed { mesh, extras: c.extras, pos, rot, draws, wheel: None, legs: None });
            triangles += c.triangles;
            if part.pmd == chassis_pmd {
                for (name, down) in [("brace_on", true), ("brace_off", false)] {
                    let draws = part_of(name).map(|p| draws_of("", Some(p), &mut material)).unwrap_or_default();
                    if !draws.is_empty() {
                        own_legs = true;
                        placed.push(Placed { mesh, extras: c.extras, pos, rot, draws, wheel: None, legs: Some(down) });
                    }
                }
            }
        }
        waiting = next;
        if waiting.is_empty() || pass == 3 {
            break;
        }
    }
    for part in &waiting {
        if let Place::Locator(n) | Place::At(n, ..) = &part.place {
            notes.push(format!("{}: {} not drawn (no locator '{n}' on the placed models)", part.source, part.pmd));
        }
        if let Place::Area(i, _) = &part.place {
            notes.push(format!("{}: {} not drawn (the body model has no larea_s_{i} and larea_e_{i} locators)", part.source, part.pmd));
        }
    }
    drop(material);

    let Finished { materials, textures: texture_count, effects, .. } = mats.finish(vfs, jobs, &mut notes);

    // ---- the chunk
    let (mesh_count, material_count) = (meshes.len(), materials.len());
    let mut chunk = SharedChunk::new(meshes, materials, placed.len(), placed.iter().map(|p| p.draws.len()).sum());
    let mut out = TrailerDraw { lamps: lamp_parts, chunk: None, fixed: Vec::new(), wheels: Vec::new(), spin: [0.0; MAX_WHEELS], reach: fifth_wheel_z + spec.body_max[2] - spec.kingpin[2], length: spec.collision_z.map_or(0.0, |(front, rear)| rear - front) };
    for (n, &center) in wheel_at.iter().enumerate() {
        out.wheels.push(WheelDraw { parts: Vec::new(), center, steered: false, rest: rest_compression.get(n).copied().unwrap_or(0.0) });
    }
    let mut draws = 0;
    for p in &placed {
        let basis = Mat3::from_quat(p.rot);
        let i = chunk.instance(p.pos.to_array(), basis.to_cols_array_2d());
        for &(submesh, material) in &p.draws {
            draws += usize::from(chunk.draw_extras(p.mesh, submesh, i, material, p.extras));
        }
        match p.wheel {
            Some(w) => out.wheels[w].parts.push((i as usize, basis)),
            None => out.fixed.push((i as usize, p.pos, basis, p.legs)),
        }
    }
    println!(
        "trailer model: {} ({} parts, {mesh_count} models, {material_count} materials, {} textures, {} instances, {draws} draws, {triangles} triangles); landing gear: {}; paint {:.2} {:.2} {:.2}; read and cooked in {:.2} s",
        spec.chassis,
        parts.len(),
        texture_count,
        placed.len(),
        if own_legs { "the chassis model's brace_on / brace_off parts" } else { "trailer_brace_model as stored, uncoupled only" },
        paint.x,
        paint.y,
        paint.z,
        t0.elapsed().as_secs_f64(),
    );
    println!("trailer model: material effects: {}", effects.iter().map(|(e, n)| format!("{e} x{n}")).collect::<Vec<_>>().join(", "));
    for n in &notes {
        println!("trailer model: {n}");
    }
    out.chunk = Some(chunk);
    Ok(out)
}

impl TrailerDraw {
    /// After the trailer's chunk went into the truck's: `first` is the number
    /// its first instance has there.
    pub fn moved_to(&mut self, first: usize) {
        self.fixed.iter_mut().for_each(|f| f.0 += first);
        self.wheels.iter_mut().flat_map(|w| &mut w.parts).for_each(|p| p.0 += first);
    }

    /// The wheel centers in the trailer's own frame (x right, y up, z back), for the tire sound (`sound-rules` E6-2): fills
    /// `out` and returns how many. The caller groups them there and moves only the emitter points into the truck's frame
    /// with [`Self::place_in_truck`].
    pub fn wheel_centers(&self, out: &mut [[f32; 3]]) -> usize {
        let n = self.wheels.len().min(out.len());
        for (o, w) in out.iter_mut().zip(&self.wheels) {
            *o = w.center.to_array();
        }
        n
    }

    /// Moves a point in the trailer's frame into the truck's frame with the trailer at `pose`.
    pub fn place_in_truck(truck: (DVec3, Quat), pose: (DVec3, Quat)) -> impl Fn([f32; 3]) -> [f32; 3] {
        let back = truck.1.inverse();
        let (rot, pos) = ((back * pose.1).normalize(), back * (pose.0 - truck.0).as_vec3());
        move |p| (pos + rot * glam::Vec3::from(p)).to_array()
    }

    /// Writes this frame's instances: the trailer at `pose`, seen from the
    /// truck at `truck` (the moving object's own pose).
    pub fn frame(&mut self, r: &mut Renderer, truck: (DVec3, Quat), pose: (DVec3, Quat), state: &TrailerState, coupled: bool, dt: f32) {
        let back = truck.1.inverse();
        let rot = (back * pose.1).normalize();
        let pos = back * (pose.0 - truck.0).as_vec3();
        let turn = Mat3::from_quat(rot);
        for (i, center, basis, legs) in &self.fixed {
            let shown = legs.is_none_or(|down| down != coupled);
            r.set_dynamic_instance(*i, (pos + rot * *center).to_array(), if shown { turn * *basis } else { Mat3::ZERO }.to_cols_array_2d());
        }
        for (i, w) in self.wheels.iter().enumerate() {
            let (spin, lift) = wheel_motion(&mut self.spin, i, state, w.rest, coupled, dt);
            let roll = Mat3::from_rotation_x(-spin);
            let center = pos + rot * (w.center + Vec3::Y * lift);
            for (instance, basis) in &w.parts {
                r.set_dynamic_instance(*instance, center.to_array(), (turn * roll * *basis).to_cols_array_2d());
            }
        }
    }
}

/// Wheel `i`'s turn (radians) and its lift above its place this frame. The simulation keeps
/// [`MAX_WHEELS`] wheels (four axles); a trailer model with more axles draws the rest unturned at
/// their place instead of indexing past the state's arrays (a panic every frame).
fn wheel_motion(spin: &mut [f32; MAX_WHEELS], i: usize, state: &TrailerState, rest: f32, coupled: bool, dt: f32) -> (f32, f32) {
    let (Some(s), Some(&speed), Some(&travel)) = (spin.get_mut(i), state.wheel_speed.get(i), state.suspension.get(i)) else { return (0.0, 0.0) };
    *s = (*s + speed * dt).rem_euclid(std::f32::consts::TAU);
    // Uncoupled, the trailer has no physics: its wheels stay where the model puts them.
    let lift = if coupled { (travel - rest).clamp(-0.25, 0.25) + super::lift_axle::raised(i / 2) * super::lift_axle::RAISE } else { 0.0 };
    (*s, lift)
}

// ---- the coupling, on the simulation thread ---------------------------------

/// The trailer's side of the simulation thread: coupled it is part of the
/// truck's physics, uncoupled it stands where it was left.
pub(super) struct Hitch {
    spec: TrailerSpec,
    cargo_kg: f32,
    initial_orientation: Option<[f32; 4]>,
    coupled: bool,
    parked: TrailerState,
    saved: Option<(bool, [f64; 3], [f32; 4])>,
    /// Set by an uncouple: the truck is held until the driver touches a pedal or the gear keys.
    hold: bool,
}

impl Hitch {
    pub fn new(spec: TrailerSpec, cargo_kg: f32) -> Hitch {
        Hitch { spec, cargo_kg, initial_orientation: None, coupled: false, parked: TrailerState::default(), saved: None, hold: false }
    }

    /// Sets the starting world orientation (xyzw quaternion) for road starts so a
    /// trailer spawned at a bend follows the lane behind the tractor.
    pub fn with_initial_orientation(mut self, orientation: Option<[f32; 4]>) -> Hitch {
        self.initial_orientation = orientation;
        self
    }

    /// Sets the trailer pose and coupling state to restore on the next `start`.
    pub fn set_saved(&mut self, coupled: bool, position: [f64; 3], orientation: [f32; 4]) {
        self.saved = Some((coupled, position, orientation));
    }

    /// After a start or a reset: restored from a save, or coupled behind the truck
    /// (aligned with the lane when `initial_orientation` is set).
    pub fn start(&mut self, truck: &mut Truck) -> (TrailerState, bool) {
        if let Some((coupled, pos, orient)) = self.saved.take() {
            if coupled {
                truck.attach_trailer_turned(self.spec.clone(), self.cargo_kg, orient);
                self.coupled = true;
                self.parked = truck.trailer_state().unwrap_or_default();
            } else {
                self.coupled = false;
                self.parked = TrailerState {
                    position: pos,
                    orientation: orient,
                    wheel_count: (self.spec.axles.len() * 2).min(MAX_WHEELS) as u32,
                    ..TrailerState::default()
                };
            }
            return (self.parked, self.coupled);
        }
        if let Some(q) = self.initial_orientation {
            truck.attach_trailer_turned(self.spec.clone(), self.cargo_kg, q);
        } else {
            truck.attach_trailer(self.spec.clone(), self.cargo_kg);
        }
        self.coupled = true;
        self.parked = truck.trailer_state().unwrap_or_default();
        (self.parked, true)
    }

    /// Before a step. After an uncouple the truck stands in neutral with no brake and rolled off on
    /// any slope (0.8 m/s at the drop at the Barstow spot, 1.8 m from the kingpin 2 s later), so
    /// a second press could not couple again. The hold keeps the parking brake on until the
    /// driver presses a pedal or a gear key.
    pub fn hold(&mut self, c: &mut wts_input::Controls) {
        if self.hold {
            if c.throttle > 0.05 || c.brake > 0.05 || c.gear_up || c.gear_down {
                self.hold = false;
            } else {
                c.parking_brake = true;
            }
        }
    }

    /// After a step. `toggle` asks to couple or uncouple. Returns the
    /// trailer as it is and whether it is coupled.
    pub fn tick(&mut self, truck: &mut Truck, state: &TruckState, toggle: bool) -> (TrailerState, bool) {
        if self.coupled {
            self.parked = truck.trailer_state().unwrap_or(self.parked);
        }
        if toggle && state.speed.abs() > COUPLE_SPEED {
            println!("ots play: the trailer coupling waits for the truck to stop ({:.1} m/s)", state.speed);
            crate::hud::notice("Stop the truck to couple or uncouple the trailer");
        } else if toggle && self.coupled {
            truck.detach_trailer();
            self.hold = true;
            self.coupled = false;
            self.parked.velocity = [0.0; 3];
            self.parked.angular_velocity = [0.0; 3];
            self.parked.wheel_speed = [0.0; MAX_WHEELS];
            println!("ots play: trailer uncoupled at {:.1}, {:.1}, {:.1} (truck {:.2} m/s, gear {}, brake {:.2}, throttle {:.2})", self.parked.position[0], self.parked.position[1], self.parked.position[2], state.speed, state.gear, state.brake, state.throttle);
        } else if toggle {
            let rot = Quat::from_array(state.orientation);
            let fifth = DVec3::from(state.position) + (rot * Vec3::new(0.0, truck.spec().fifth_wheel[1], truck.spec().fifth_wheel[2])).as_dvec3();
            let trailer_rot = Quat::from_array(self.parked.orientation);
            let pin = DVec3::from(self.parked.position) + (trailer_rot * Vec3::new(0.0, self.spec.kingpin[1], self.spec.kingpin[2])).as_dvec3();
            let gap = (pin - fifth).as_vec3();
            let level = Vec3::new(gap.x, 0.0, gap.z).length();
            let facing = (rot * Vec3::NEG_Z).dot(trailer_rot * Vec3::NEG_Z);
            if level <= COUPLE_REACH && gap.y.abs() <= COUPLE_REACH && facing > 0.0 {
                truck.attach_trailer_turned(self.spec.clone(), self.cargo_kg, self.parked.orientation);
                self.coupled = true;
                self.parked = truck.trailer_state().unwrap_or(self.parked);
                println!("ots play: trailer coupled (the fifth wheel was {level:.2} m from the kingpin)");
            } else {
                println!("ots play: not coupled: the fifth wheel is {level:.2} m from the kingpin ({:.2} m up), within {COUPLE_REACH} m couples{}; truck {:.2} m/s, gear {}, throttle {:.2}", gap.y, if facing > 0.0 { "" } else { "; the truck faces the trailer's tail" }, state.speed, state.gear, state.throttle);
                if facing > 0.0 {
                    crate::hud::notice_fmt(format_args!("Not coupled: the fifth wheel is {:.1} ft from the kingpin; back under the trailer", level * 3.280_84));
                } else {
                    crate::hud::notice("Not coupled: the truck faces the trailer; back under it");
                }
            }
        }
        (self.parked, self.coupled)
    }
}

// ---- the scripted run's checks ------------------------------------------------

/// What the scripted run watches of the trailer.
#[derive(Default)]
pub(super) struct Watch {
    frames: u64,
    /// Largest yaw between truck and trailer, radians.
    yaw: f32,
    /// Largest distance between the kingpin and the fifth wheel, metres.
    gap: f32,
    /// Lowest Y of the trailer's up axis.
    up: f32,
    touched: bool,
    /// Frames the trailer stood uncoupled.
    uncoupled_frames: u64,
    recoupled: bool,
    /// Requests the coupling test has made.
    asked: usize,
    /// How far the trailer moved while it stood uncoupled, metres.
    parked_drift: f64,
    parked_at: Option<[f64; 3]>,
    last: TrailerState,
    coupled: bool,
}

impl Watch {
    pub fn see(&mut self, s: &TrailerState, coupled: bool) {
        if self.frames == 0 {
            self.up = 1.0;
        }
        self.frames += 1;
        self.up = self.up.min((Quat::from_array(s.orientation) * Vec3::Y).y);
        if coupled {
            self.yaw = self.yaw.max(s.articulation[0].abs());
            self.gap = self.gap.max(s.pivot_gap);
            self.touched |= s.flags & 1 != 0;
            self.recoupled |= self.uncoupled_frames > 0;
            self.parked_at = None;
        } else {
            self.uncoupled_frames += 1;
            let at = *self.parked_at.get_or_insert(s.position);
            self.parked_drift = self.parked_drift.max((DVec3::from(s.position) - DVec3::from(at)).length());
        }
        (self.last, self.coupled) = (*s, coupled);
    }

    /// Prints the trailer's line of the summary and adds what failed.
    pub fn report(&self, truck: &TruckState, failures: &mut Vec<String>) {
        let behind = (DVec3::from(self.last.position) - DVec3::from(truck.position)).length();
        println!(
            "trailer: {}; largest yaw against the truck {:.1} degrees, largest kingpin gap {:.3} m, lowest up.y {:.3}, body touched the ground: {}; stood uncoupled for {} frames (moved {:.3} m), coupled again: {}; origin {behind:.1} m from the truck's at the end",
            if self.coupled { "coupled" } else { "uncoupled" },
            self.yaw.to_degrees(),
            self.gap,
            self.up,
            self.touched,
            self.uncoupled_frames,
            self.parked_drift,
            self.recoupled,
        );
        let mut fail = |text: String| failures.push(text);
        if self.yaw.to_degrees() > 60.0 {
            fail(format!("the trailer jackknifed ({:.0} degrees against the truck)", self.yaw.to_degrees()));
        }
        if self.gap > 0.1 || !self.gap.is_finite() {
            fail(format!("the kingpin left the fifth wheel ({:.2} m)", self.gap));
        }
        if self.up < 0.95 {
            fail(format!("the trailer is not upright (up.y {:.3})", self.up));
        }
        if self.touched {
            fail("the trailer's body touched the ground".into());
        }
        if self.uncoupled_frames == 0 || !self.recoupled || !self.coupled {
            fail(format!("the uncouple and couple test did not complete (uncoupled frames {}, coupled again {}, coupled at the end {})", self.uncoupled_frames, self.recoupled, self.coupled));
        }
        if self.parked_drift > 0.01 {
            fail(format!("the uncoupled trailer moved {:.2} m", self.parked_drift));
        }
        if !self.last.position.iter().all(|v| v.is_finite()) {
            fail("the trailer's position is not a number".into());
        }
    }
}

impl Watch {
    /// The scripted run's coupling test: true on the frame that should ask
    /// to uncouple (3 s before the end, the truck stands by then) and on the
    /// one that should ask to couple again (1.5 s before the end).
    pub fn due(&mut self, time_s: f64, seconds: f64) -> bool {
        let at = [seconds - 3.0, seconds - 1.5];
        if self.frames == 0 || self.asked >= at.len() || time_s < at[self.asked] {
            return false;
        }
        self.asked += 1;
        true
    }
}

/// Everything `ots play --trailer` needs at start-up: the data of `choice`
/// or, without one, of the install's stock dry van (`wts_freight::assets::stock`:
/// the 53 ft one on ATS, the three-axle box semi-trailer on ETS2), its model
/// and its side of the simulation thread.
pub(super) fn setup(vfs: &Vfs, jobs: &Jobs, truck: &wts_drive::TruckSpec, cargo_kg: f32, position: [f64; 3], heading: [f64; 2], choice: Option<&TrailerChoice<'_>>) -> Result<(TrailerDraw, Hitch)> {
    let stock = if choice.is_none() { Some(wts_freight::assets::stock(vfs).context("this install has no stock dry van (scs.box single_53 or single_3)")?.1) } else { None };
    let own = stock.as_ref().map(|a| TrailerChoice { chassis: &a.chassis, definition: &a.definition, body: &a.body, tire: None });
    let choice = choice.or(own.as_ref()).context("no trailer")?;
    let spec = TrailerSpec::load(vfs, choice).context("the trailer")?;
    if !(0.0..=spec.max_cargo_kg()).contains(&cargo_kg) {
        bail!("--cargo-kg {cargo_kg}: this trailer carries 0 to {:.0} kg", spec.max_cargo_kg());
    }
    // Suspension compression at the design load, where the wheel locators are.
    let mut t = Truck::new(truck.clone(), wts_drive::Tuning::default(), position, heading);
    t.attach_trailer(spec.clone(), cargo_kg);
    let rest: Vec<f32> = (0..spec.axles.len() * 2).map(|i| t.trailer_suspension_limits(i).map_or(0.0, |l| l.0)).collect();
    println!(
        "trailer: {} ({} axles, {:.0} kg empty, cargo {cargo_kg:.0} kg of at most {:.0}; {:.0} kg on the fifth wheel); kingpin at z {:.2} m, fifth wheel at z {:.2} m on the truck",
        spec.chassis,
        spec.axles.len(),
        spec.mass_kg,
        spec.max_cargo_kg(),
        t.fifth_wheel_load(),
        spec.kingpin[2],
        truck.fifth_wheel[2],
    );
    for n in &spec.notes {
        println!("trailer: {n}");
    }
    let draw = load(vfs, jobs, &spec, choice, &rest, truck.fifth_wheel[2])?;
    Ok((draw, Hitch::new(spec, cargo_kg)))
}

fn edge_point_at(graph: &wts_nav::Graph, edge: u32, s: f32) -> ([f64; 3], [f64; 2]) {
    let e = &graph.edges[edge as usize];
    let o = graph.origin(e.sector);
    let pts = graph.local_points(edge);
    let mut left = s.clamp(0.0, e.length);
    let mut last_dir = [0.0, -1.0];
    let mut last_pt = pts.first().copied().unwrap_or([0.0; 3]);
    for w in pts.windows(2) {
        let dx = f64::from(w[1][0] - w[0][0]);
        let dy = f64::from(w[1][1] - w[0][1]);
        let dz = f64::from(w[1][2] - w[0][2]);
        let len = (dx * dx + dy * dy + dz * dz).sqrt();
        if len <= 1e-6 {
            continue;
        }
        let dir = [dx / dx.hypot(dz).max(1e-6), dz / dx.hypot(dz).max(1e-6)];
        if f64::from(left) <= len {
            let t = f64::from(left) / len;
            return ([o[0] + f64::from(w[0][0]) + dx * t, f64::from(w[0][1]) + dy * t, o[1] + f64::from(w[0][2]) + dz * t], dir);
        }
        left -= len as f32;
        last_dir = dir;
        last_pt = w[1];
    }
    ([o[0] + f64::from(last_pt[0]), f64::from(last_pt[1]), o[1] + f64::from(last_pt[2])], last_dir)
}

fn edge_predecessor(graph: &wts_nav::Graph, edge: u32) -> Option<u32> {
    let cur = &graph.edges[edge as usize];
    let cs = &graph.sectors[cur.sector as usize];
    let (_, cur_start_dir) = edge_point_at(graph, edge, 0.0);
    let mut best: Option<(f64, u32)> = None;
    for s in &graph.sectors {
        if (s.x - cs.x).abs() > 1 || (s.z - cs.z).abs() > 1 {
            continue;
        }
        for p in s.edge_start..s.edge_start + s.edge_count {
            let pe = &graph.edges[p as usize];
            if pe.flags & wts_nav::eflag::MAIN == 0 || pe.point_count < 2 {
                continue;
            }
            if !graph.successors(p).iter().any(|&v| wts_nav::link::kind(v) == wts_nav::link::CONTINUE && wts_nav::link::edge(v) == edge) {
                continue;
            }
            let (_, p_end_dir) = edge_point_at(graph, p, pe.length);
            let align = p_end_dir[0] * cur_start_dir[0] + p_end_dir[1] * cur_start_dir[1];
            if best.is_none_or(|(b, _)| align > b) {
                best = Some((align, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Computes a safe initial trailer orientation (`xyzw` quaternion) aligned with
/// the lane behind the tractor so a trailer spawned on a bend does not swing
/// across an adjacent lane. Returns `None` if no nearby lane fits or if
/// articulation would exceed 25 degrees.
pub(super) fn lane_start_orientation(graph: &wts_nav::Graph, start: [f64; 3], truck_heading: [f64; 2], fifth_wheel_z: f32, axle_span: f32) -> Option<[f32; 4]> {
    let hit = graph.nearest_with(start, 1.0, wts_nav::eflag::MAIN)?;
    if hit.distance >= 2.0 {
        return None;
    }
    let mut edge = hit.edge;
    let mut cur_s = hit.s;
    let mut rem = fifth_wheel_z + axle_span;
    let mut rear = None;
    for _ in 0..8 {
        if cur_s >= rem {
            rear = Some(edge_point_at(graph, edge, cur_s - rem).0);
            break;
        }
        rem -= cur_s;
        let Some(prev) = edge_predecessor(graph, edge) else { break };
        edge = prev;
        cur_s = graph.edges[prev as usize].length;
    }
    let rear = rear?;
    let fifth_x = start[0] - truck_heading[0] * f64::from(fifth_wheel_z);
    let fifth_z = start[2] - truck_heading[1] * f64::from(fifth_wheel_z);
    let (dx, dz) = (fifth_x - rear[0], fifth_z - rear[2]);
    let len = dx.hypot(dz);
    if len <= 1.0 {
        return None;
    }
    let dir = [dx / len, dz / len];
    if dir[0] * truck_heading[0] + dir[1] * truck_heading[1] <= 25.0_f64.to_radians().cos() {
        return None;
    }
    let yaw = (-dir[0] as f32).atan2(-dir[1] as f32);
    Some(Quat::from_rotation_y(yaw).to_array())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_nav::{Cell, Edge, Graph, SectorInfo, eflag, kind, link};

    fn bend_graph() -> Graph {
        // Predecessor lane (edge 0) runs North (-Z) from (0, 0, 20) to (0, 0, 0).
        // Curved ramp (edge 1) turns 15 deg West-North-West from (0, 0, 0) to (-5.18, 0, -19.32).
        let angle = 15.0_f32.to_radians();
        let p0 = [0.0f32, 0.0, 20.0];
        let p1 = [0.0f32, 0.0, 0.0];
        let p2 = [-20.0 * angle.sin(), 0.0, -20.0 * angle.cos()];
        let segs = vec![
            wts_nav::Seg { a: p0, b: p1, edge: 0, s0: 0.0 },
            wts_nav::Seg { a: p1, b: p2, edge: 1, s0: 0.0 },
        ];
        // 16-slot open-addressed cell hash table matching wts_nav::build::cell_slot.
        let mut cells = vec![Cell { key: 0, start: 0, count: 0 }; 16];
        for key in [0u64, u64::from((-1i32) as u32), (u64::from((-1i32) as u32) << 32) | u64::from((-1i32) as u32)] {
            let mut slot = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 60) as usize;
            while cells[slot].count != 0 {
                slot = (slot + 1) & 15;
            }
            cells[slot] = Cell { key, start: 0, count: 2 };
        }
        Graph {
            sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 2, point_start: 0, point_count: 4 }].into(),
            edges: vec![
                Edge { first_point: 0, succ_start: 0, length: 20.0, item: 0, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count: 1, kind: kind::ROAD, speed_kph: 80, semaphore: -1, truck_kph: 80, country: 0, reserved: [0; 2] },
                Edge { first_point: 2, succ_start: 1, length: 20.0, item: 1, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: 0, traffic_rule: u16::MAX, lane: 0, succ_count: 0, kind: kind::ROAD, speed_kph: 80, semaphore: -1, truck_kph: 80, country: 0, reserved: [0; 2] },
            ].into(),
            succ: vec![1 | (link::CONTINUE << link::SHIFT)].into(),
            points: vec![p0, p1, p1, p2].into(),
            cells: cells.into(),
            segs: segs.into(),
            ..Graph::default()
        }
    }

    #[test]
    fn curved_start_aligns_trailer_behind_tractor() {
        let g = bend_graph();
        let angle = 15.0_f64.to_radians();
        let start = [-2.0 * angle.sin(), 0.0, -2.0 * angle.cos()];
        let heading = [-angle.sin(), -angle.cos()];
        let q = lane_start_orientation(&g, start, heading, 3.25, 10.5).expect("expected orientation");
        let fwd = Quat::from_array(q) * Vec3::NEG_Z;
        // Trailer should point closer to edge 0's North (-Z) than the tractor's 15-deg turn.
        assert!(fwd.x.abs() < angle.sin() as f32 * 0.5, "fwd={fwd:?}");
        assert!(fwd.z < -0.98, "fwd={fwd:?}");
        // An unaligned heading 40 deg off lane returns None instead of over-articulating.
        let bad = (40.0_f64).to_radians();
        assert!(lane_start_orientation(&g, start, [-bad.sin(), -bad.cos()], 3.25, 10.5).is_none());
    }
}

#[cfg(test)]
mod wheel_tests {
    use super::*;

    /// A five-axle trailer has ten wheels; the state keeps eight. The ninth and tenth are drawn at their place, no panic.
    #[test]
    fn wheels_past_the_state_do_not_panic() {
        let mut spin = [0.0; MAX_WHEELS];
        let mut state = TrailerState::default();
        state.wheel_speed[0] = 2.0;
        state.suspension[0] = 0.15;
        let (s, lift) = wheel_motion(&mut spin, 0, &state, 0.1, true, 0.5);
        assert!((s - 1.0).abs() < 1e-6 && (lift - 0.05).abs() < 1e-6, "{s} {lift}");
        assert_eq!(wheel_motion(&mut spin, 8, &state, 0.1, true, 0.5), (0.0, 0.0));
        assert_eq!(wheel_motion(&mut spin, 9, &state, 0.1, false, 0.5), (0.0, 0.0));
    }
}

#[cfg(test)]
mod cargo_fit_tests {
    use super::*;

    /// 4 jet engines (3.2 m wide, 3.59 m long) on the 2.4 x 14.39 m area of the aluminum-wood flatbed:
    /// the cargo is wider than the area, and stock still puts them in a row (save-job-take.md 7.3 step 5:
    /// the width counts as max(w, dimX)). Before: "no cargo_model_match ... fits". Skipped without the install.
    #[test]
    fn cargo_wider_than_the_area_is_still_drawn() {
        let Ok(vfs) = Vfs::open(std::path::Path::new("F:/Steam/steamapps/common/American Truck Simulator")) else { return };
        let body = unit_of(&vfs, "def/vehicle/trailer_owned/lodeking.bril_flat/body/flat_48_aluwood.sii", "accessory_trailer_body_data").unwrap();
        let parts = cargo_parts(&vfs, &body, "air_eng2", 4).expect("air_eng2 on the flatbed");
        assert_eq!(parts.len(), 4);
    }
}
