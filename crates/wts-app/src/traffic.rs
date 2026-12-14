//! AI traffic and lit traffic lights for `ots play --traffic`: the drawing
//! side of `wts-traffic`. `docs/traffic.md` has the method and the limits.
//!
//! - Vehicles: a few of the game's AI cars and trucks (`def/vehicle/traffic_storage_*.sii`,
//!   read by `wts_traffic::vehicles`), each a chassis model with wheel models at
//!   the chassis' `wheel_f_*` / `wheel_r_*` locators (the same layout as the
//!   player's truck, see `truck_model.rs`). They are cooked in memory at start-up.
//!   Every pool slot of the simulation has one fixed model and paint colour.
//! - Lit lamps: one small disc per lens that is lit now, in a material that
//!   glows (`MAT_LAMP`), laid just in front of the head model's own lens.
//! - Both go into the renderer's second moving set (`wts_render::movers`).
//!
//! Per frame: no allocation and no file access here; the step runs as a job
//! (`wts_traffic::Traffic`).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[path = "traffic/wheels.rs"]
mod wheels; // AI wheels: layout, variant, pose, spin (spec 27.83, 27.84w)

use anyhow::{Context, Result, bail};
use glam::{DVec3, Mat3, Quat, Vec2, Vec3};
use wts_cook::blob::{path_hash, resolve_material};
use wts_cook::mesh::{MeshInput, PieceExtra, cook_mesh_ex};
use wts_cook::{CookedMesh, CookedTexture};
use wts_drive::TruckSpec;
use wts_formats::defs::WorldDefs;
use wts_formats::locator::{self, Locator};
use wts_formats::material::Material;
use wts_formats::model::Model;
use wts_formats::vfs::Vfs;
use wts_jobs::{Jobs, Priority};
use wts_nav::Graph;
use wts_render::gpu_types::MAT_LAMP;
use wts_render::scene::material_info;
use wts_render::{Camera, Renderer, SharedChunk, SharedMaterial, SharedMesh, SharedTexture};
use wts_traffic::signals::{Lamp, SignalSet};
use wts_traffic::sim::{Kind, MAX_VEHICLES, Part, Player, Pose, Sim};
use wts_traffic::{Traffic, vehicles};

/// Vehicles kept on the road around the player.
const TARGET: usize = 24;

/// Traffic is part of visible interactive play, while scripted and hidden runs stay repeatable.
pub(super) fn resolve_traffic(request_on: bool, request_off: bool, script: bool, hidden: bool, park: bool) -> Result<bool> {
    if request_on && request_off {
        bail!("--traffic and --no-traffic cannot be used together");
    }
    if park && !script {
        bail!("--traffic-park requires --script");
    }
    let enabled = request_on || (!request_off && !script && !hidden);
    if park && !enabled {
        bail!("--traffic-park requires traffic; add --traffic");
    }
    Ok(enabled)
}

#[cfg(test)]
mod activation_tests {
    use super::resolve_traffic;

    #[test]
    fn visible_interactive_play_including_career_defaults_to_traffic() {
        // Career play uses the same visible, unscripted play path.
        assert!(resolve_traffic(false, false, false, false, false).unwrap());
    }

    #[test]
    fn scripted_and_hidden_runs_default_to_traffic_off() {
        assert!(!resolve_traffic(false, false, true, false, false).unwrap());
        assert!(!resolve_traffic(false, false, false, true, false).unwrap());
        assert!(!resolve_traffic(false, false, true, true, false).unwrap());
    }

    #[test]
    fn explicit_switches_override_the_mode_default() {
        assert!(resolve_traffic(true, false, true, true, false).unwrap());
        assert!(resolve_traffic(true, false, false, true, false).unwrap());
        assert!(!resolve_traffic(false, true, false, false, false).unwrap());
    }

    #[test]
    fn contradictory_switches_are_rejected() {
        assert!(resolve_traffic(true, true, false, false, false).is_err());
    }

    #[test]
    fn traffic_park_requires_script_and_active_traffic() {
        assert!(resolve_traffic(true, false, true, false, true).unwrap());
        assert!(resolve_traffic(false, false, false, false, true).is_err());
        assert!(resolve_traffic(false, false, true, true, true).is_err());
        assert!(resolve_traffic(false, true, true, false, true).is_err());
    }
}

/// Different car and truck models loaded.
const CAR_MODELS: usize = 8;
const TRUCK_MODELS: usize = 2;
/// Lit lenses drawn per colour.
const LENS_POOL: usize = 160;
/// Lit lenses are drawn up to this far from the player, meters.
const LENS_RANGE: f64 = 700.0;
/// Signals are read this far around a centre; a new set is read once the player is `SIGNAL_RADIUS - SIGNAL_MARGIN` from it.
const SIGNAL_RADIUS: f64 = 2500.0;
const SIGNAL_MARGIN: f64 = 1000.0;
/// The moving set's origin snaps to this grid, meters.
const ORIGIN_GRID: f64 = 256.0;
/// Full-throttle acceleration of AI cars and trucks, m/s2 (ours; no stock measurement).
/// Half the width of the player's truck and trailer as traffic sees them, meters (8.5 ft bodies).
const PLAYER_HALF_WIDTH: f32 = 1.3;
/// The trailer's nose ahead of the tractor's last axle, meters.
const TRAILER_NOSE: f32 = 2.2;
/// Fallback lens colours when the install has no `def/traffic_light_lamp_colors.sii` (ours; see [`lens_colors`]).
pub(super) const LENS_COLORS: [[f32; 3]; 3] = [[1.0, 0.07, 0.04], [1.0, 0.70, 0.04], [0.08, 1.0, 0.42]];

/// Red, orange and green lens colours: the hue of the stock lamp colour file, else [`LENS_COLORS`].
pub(super) fn lens_colors(vfs: &Vfs) -> [[f32; 3]; 3] {
    wts_traffic::signals::lamp_colors(vfs).unwrap_or(LENS_COLORS)
}

/// One model instance of a pool slot's vehicle.
struct PartInst {
    instance: usize,
    pos: Vec3,
    /// A wheel's rolling radius (27.84w); 0 for the chassis and for a wheel with no `bb` locator (no spin).
    radius: f32,
    /// One of the frontmost wheel pair (layout index 0 or 1): it takes the vehicle steer (27.83 item 6).
    steered: bool,
}

pub(super) struct TrafficDraw {
    traffic: Traffic,
    signals: Arc<SignalSet>,
    incoming: Arc<Mutex<Option<(SignalSet, wts_traffic::conflict::ConflictMap)>>>,
    reading: Arc<AtomicBool>,
    reads: u32,
    vfs: Arc<Vfs>,
    defs: Arc<WorldDefs>,
    graph: Arc<Graph>,
    map: String,
    slots: Vec<Vec<PartInst>>,
    /// Per pool slot: the chassis's `light_h_0` / `light_h_1` locators (RA5-AI-3), when it has both.
    lamps: Vec<Option<crate::ai_beams::Lamps>>,
    lens_first: [usize; 3],
    lens_used: [usize; 3],
    poses: [Pose; MAX_VEHICLES],
    /// OTS_TRAFFIC_STOPS="X,Z,R;..." : stands of vehicles near a spot, for the stock comparison (wts-traffic stops.rs).
    stop_logs: Vec<wts_traffic::stops::StopLog>,
    /// Per pool slot: origin to front and to rear, half width (`Kind`), for the job trailer test (spawn_sweep.rs).
    boxes: Vec<[f32; 3]>,
    front: f32,
    back: f32,
    /// The trailer's front and rear end from its origin, taken when it is first seen.
    trailer_ends: Option<(f32, f32)>,
    player: DVec3,
    models: String,
    // Pictures of a scripted run: the queue at a red light, then the same view on green.
    script: bool,
    stage: u8,
    leader: usize,
    views: [Option<Camera>; 2],
    pending: VecDeque<(Camera, &'static str)>,
    held_frames: u32,
    pictures: u32,
    seen_most: u32,
    /// Scripted run with the truck parked in its lane: a queue behind it is wanted and pictured.
    park: bool,
    queue_stage: u8,
    /// Pictures of a vehicle held before a junction slot: 0 looking, 1 waiting for it to go, 2 done.
    yield_stage: u8,
    yield_who: usize,
    queue_since: f64,
    /// Frames longer than `SLOW_MS`: (traffic time, ms, a picture of ours was being taken).
    slow: [(f32, f32, bool); SLOW_KEPT],
    slow_count: u32,
    clock: f64,
}

/// Frames longer than this are listed at the end of the run, milliseconds.
const SLOW_MS: f64 = 30.0;
const SLOW_KEPT: usize = 12;

/// A model cooked for drawing (as `truck_model.rs` does it).
pub(super) struct Cooked {
    pub(super) mesh: Arc<CookedMesh>,
    pub(super) looks: Vec<u64>,
    pub(super) variants: Vec<u64>,
    pub(super) visible: Vec<Vec<bool>>,
    pub(super) materials: Vec<Vec<String>>,
    locators: Vec<Locator>,
}

pub(super) fn cook(vfs: &Vfs, pmd: &str) -> Result<Cooked> {
    let stem = pmd.trim_end_matches(".pmd");
    let pmg = vfs.read(&format!("{stem}.pmg")).with_context(|| format!("{stem}.pmg"))?;
    let model = Model::parse(pmd, &vfs.read(pmd).with_context(|| pmd.to_string())?, &pmg)?;
    let inputs: Vec<MeshInput<'_>> = model.pieces.iter().map(|p| MeshInput { material: p.material as u32, part: p.part as u32, positions: &p.positions, normals: &p.normals, uvs: &p.uvs, indices: &p.indices }).collect();
    let extras: Vec<PieceExtra<'_>> = model.pieces.iter().map(|p| PieceExtra { colors: &p.colors, uv1: &p.uv1, uv2: &p.uv2 }).collect();
    let abs = format!("/{}", pmd.trim_start_matches('/'));
    Ok(Cooked {
        mesh: Arc::new(cook_mesh_ex(&inputs, &extras)),
        looks: model.desc.looks.clone(),
        variants: model.desc.variants.clone(),
        visible: model.desc.visible.clone(),
        materials: model.desc.materials.iter().map(|row| row.iter().map(|m| resolve_material(&abs, m)).collect()).collect(),
        locators: locator::parse(&pmg)?,
    })
}

pub(super) fn texture(vfs: &Vfs, tobj: &str) -> Result<CookedTexture> {
    let t = vfs.texture(tobj, 16384)?;
    Ok(if !t.format.is_bc() && !t.rg16.is_empty() { wts_cook::texture::rg16_as_it_is(&t) } else { wts_cook::texture::as_it_is(&t) })
}

/// A flat disc of radius 1 around the origin, facing +Z and -Z.
pub(super) fn disc() -> CookedMesh {
    const N: usize = 16;
    let mut positions = vec![[0.0f32; 3]];
    for k in 0..N {
        let a = k as f32 / N as f32 * std::f32::consts::TAU;
        positions.push([a.cos(), a.sin(), 0.0]);
    }
    let normals = vec![[0.0, 0.0, 1.0]; N + 1];
    let uvs = vec![[0.5, 0.5]; N + 1];
    let mut indices = Vec::new();
    for k in 0..N as u32 {
        let (a, b) = (1 + k, 1 + (k + 1) % N as u32);
        indices.extend([0, a, b, 0, b, a]);
    }
    cook_mesh_ex(&[MeshInput { material: 0, part: 0, positions: &positions, normals: &normals, uvs: &uvs, indices: &indices }], &[])
}

/// One vehicle model to put in pool slots.
struct Choice {
    def: vehicles::VehicleDef,
    chassis: usize,
    /// (wheel position, model index, left variant) in `wheels::layout` order.
    wheels: Vec<(Vec3, usize, bool, bool)>,
    /// Front axle ahead of the origin and the steer drag length (27.93 item 4, 27.84w item 1); 0 without a layout.
    steer: (f32, f32),
}

/// Reads the vehicles and the signals around `at`, puts them in the renderer
/// and starts the simulation. `at` is the player's start.
#[allow(clippy::too_many_arguments)]
pub(super) fn start(vfs: &Arc<Vfs>, defs: &Arc<WorldDefs>, jobs: &Jobs, graph: Arc<Graph>, renderer: &mut Renderer, map: &str, at: [f64; 3], spec: &TruckSpec, script: bool, park: bool) -> Result<TrafficDraw> {
    let t0 = Instant::now();
    let signals = Arc::new(SignalSet::build(vfs, defs, jobs, map, [at[0], at[2]], SIGNAL_RADIUS)?);
    let t_signals = t0.elapsed().as_secs_f64();

    // ---- which vehicles: a spread over the car list, and the first trucks that have a chassis
    let cars = vehicles::load(vfs, "def/vehicle/traffic_storage_car.sii", false);
    let mut trucks = Vec::new();
    let (files, _) = vfs.list("def/vehicle");
    let mut truck_files: Vec<&String> = files.iter().filter(|f| f.starts_with("traffic_storage_truck") && f.ends_with(".sii")).collect();
    truck_files.sort();
    for f in truck_files {
        if let Some(d) = vehicles::load(vfs, &format!("def/vehicle/{f}"), true).into_iter().next() {
            trucks.push(d);
        }
    }
    if cars.is_empty() {
        bail!("def/vehicle/traffic_storage_car.sii: no vehicle with a chassis model");
    }
    let stride = (cars.len() / CAR_MODELS).max(1);
    let mut wanted: Vec<vehicles::VehicleDef> = cars.into_iter().step_by(stride).take(CAR_MODELS).collect();
    let car_count = wanted.len();
    let truck_stride = (trucks.len() / TRUCK_MODELS).max(1);
    wanted.extend(trucks.into_iter().step_by(truck_stride).take(TRUCK_MODELS));

    // ---- every model, cooked on the jobs
    let mut paths: Vec<String> = wanted.iter().flat_map(|d| std::iter::once(d.chassis.clone()).chain(d.front_wheel.clone()).chain(d.rear_wheels.iter().map(|w| w.1.clone()))).collect();
    paths.sort();
    paths.dedup();
    let cooked: Vec<Result<Cooked>> = jobs.map(&paths, 1, &|p| cook(vfs, p));
    let mut notes: Vec<String> = Vec::new();
    let mut model_at: HashMap<&str, usize> = HashMap::new();
    let mut models: Vec<&Cooked> = Vec::new();
    let mut meshes: Vec<SharedMesh> = Vec::new();
    for (path, c) in paths.iter().zip(&cooked) {
        match c {
            Ok(c) => {
                model_at.insert(path, models.len());
                models.push(c);
                meshes.push(SharedMesh { key: path_hash(&format!("/play/traffic/{path}")), data: c.mesh.clone() });
            }
            Err(e) => notes.push(format!("{path}: not loaded ({e:#})")),
        }
    }
    let lens_mesh = meshes.len() as u32;
    meshes.push(SharedMesh { key: path_hash("/play/traffic/lens disc"), data: Arc::new(disc()) });

    let mut choices: Vec<Choice> = Vec::new();
    for def in wanted {
        let Some(&chassis) = model_at.get(def.chassis.as_str()) else { continue };
        let mut wheels = Vec::new();
        let rows: Vec<(&str, [f32; 3])> = models[chassis].locators.iter().map(|l| (l.name.as_str(), l.position)).collect();
        let layout = wheels::layout(&rows);
        for (i, w) in layout.iter().enumerate() {
            // `wheel_r_2` and `wheel_r_3` are the second rear axle.
            let model = if w.letter == 'f' { def.front_wheel.as_deref() } else { def.rear_wheels.iter().rev().find(|r| r.0 <= (w.number / 2) as usize).or(def.rear_wheels.first()).map(|r| r.1.as_str()) };
            if let Some(&m) = model.and_then(|m| model_at.get(m)) {
                wheels.push((w.pos, m, wheels::is_left(i), i < 2));
            }
        }
        if wheels.is_empty() {
            notes.push(format!("{}: no wheel placed (no wheel_* locator or no wheel model)", def.name));
        }
        let steer = match (layout.first(), layout.iter().map(|w| w.pos.z).reduce(f32::max)) {
            (Some(f), Some(rear)) => (-f.pos.z, wts_traffic::steer::drag_length(rear, f.pos.z, def.virtual_rear_wheels_offset, def.displacement_limit, Some(wts_traffic::params::AI_DRAG_LENGTH_LIMIT))),
            _ => (0.0, 0.0),
        };
        choices.push(Choice { def, chassis, wheels, steer });
    }
    let cars: Vec<usize> = (0..choices.len()).filter(|&i| !choices[i].def.truck).collect();
    let trucks: Vec<usize> = (0..choices.len()).filter(|&i| choices[i].def.truck).collect();
    if cars.is_empty() {
        bail!("no AI car model could be loaded");
    }

    // ---- materials: the world's reading of the file, the paint colour on paint effects
    let mut materials: Vec<SharedMaterial> = Vec::new();
    let mut material_at: HashMap<(String, [u32; 3]), u32> = HashMap::new();
    let mut texture_of: Vec<Option<String>> = Vec::new();
    let mut material = |path: &str, paint: [f32; 3]| -> u32 {
        let info = material_info(vfs, path);
        let painted = Material::load(vfs, path).map(|m| m.effect.contains("paint")).unwrap_or(false);
        let paint = if painted { paint } else { [1.0; 3] };
        let key = (path.to_string(), paint.map(f32::to_bits));
        if let Some(i) = material_at.get(&key) {
            return *i;
        }
        let tint = [info.tint[0] * paint[0], info.tint[1] * paint[1], info.tint[2] * paint[2]];
        materials.push(SharedMaterial { key: path_hash(&format!("{path}#traffic{paint:?}")), flags: info.flags, tint, texture: None, hidden: info.hidden, shading: Default::default() });
        texture_of.push(if info.hidden { None } else { info.texture });
        material_at.insert(key, materials.len() as u32 - 1);
        materials.len() as u32 - 1
    };

    // ---- the pool: every fifth slot a truck, the rest cars; a slot keeps its model and colour
    struct Placed {
        mesh: u32,
        draws: Vec<(u32, u32)>,
    }
    let mut placed: Vec<Placed> = Vec::new();
    let mut slots: Vec<Vec<PartInst>> = Vec::new();
    let mut lamps: Vec<Option<crate::ai_beams::Lamps>> = Vec::new();
    let mut kinds: Vec<Kind> = Vec::new();
    let mut paint_rng = 0x5EED_0F_1A_17u64;
    for slot in 0..MAX_VEHICLES {
        let which = if slot % 5 == 4 && !trucks.is_empty() { trucks[(slot / 5) % trucks.len()] } else { cars[slot % cars.len()] };
        let c = &choices[which];
        let paint = if c.def.colors.is_empty() { [1.0; 3] } else { c.def.colors[wts_traffic::vehicles::paint_index(c.def.colors.len(), wts_traffic::vehicles::uniform23(&mut paint_rng))] };
        let mut draws_of = |model: usize, variant: &str, look: &str| -> Vec<(u32, u32)> {
            let m = models[model];
            let v = m.variants.iter().position(|&t| t == wts_formats::token(variant)).unwrap_or(0);
            let l = m.looks.iter().position(|&t| t == wts_formats::token(look)).unwrap_or(0);
            let mut out = Vec::new();
            for (si, s) in m.mesh.submeshes.iter().enumerate() {
                let shown = m.visible.get(v).and_then(|r| r.get(s.part as usize)).copied().unwrap_or(true);
                if let (true, Some(path)) = (shown, m.materials.get(l).and_then(|r| r.get(s.material as usize)).filter(|p| !p.is_empty())) {
                    out.push((si as u32, material(path, paint)));
                }
            }
            out
        };
        let mut parts = Vec::new();
        parts.push(PartInst { instance: placed.len(), pos: Vec3::ZERO, radius: 0.0, steered: false });
        placed.push(Placed { mesh: c.chassis as u32, draws: draws_of(c.chassis, &c.def.variant, &c.def.look) });
        for &(pos, model, left, steered) in &c.wheels {
            let rows: Vec<(&str, [f32; 3])> = models[model].locators.iter().map(|l| (l.name.as_str(), l.position)).collect();
            let radius = wheels::radius(&rows).unwrap_or(0.0);
            parts.push(PartInst { instance: placed.len(), pos, radius, steered });
            placed.push(Placed { mesh: model as u32, draws: draws_of(model, if left { "left" } else { "right" }, "default") });
        }
        slots.push(parts);
        lamps.push(crate::ai_beams::lamps_from_locators(models[c.chassis].locators.iter().map(|l| (l.name.as_str(), l.position, l.rotation))));
        let body = &models[c.chassis].mesh;
        // Models look along -Z: the front bumper is the smallest z.
        let k = Kind::sized((-body.min[2]).max(1.0), body.max[2].max(1.0), body.max[0].max(-body.min[0]).clamp(0.7, 1.4), c.def.truck).with_def(&c.def);
        kinds.push(Kind { max_speed: k.max_speed.max(8.0), front_axle: c.steer.0, drag_len: c.steer.1, ..k });
    }
    drop(material);

    // ---- the lamp materials and the lens pool
    let lamp_material = materials.len() as u32;
    for (k, color) in lens_colors(vfs).iter().enumerate() {
        materials.push(SharedMaterial { key: path_hash(&format!("/play/traffic/lamp {k}")), flags: MAT_LAMP, tint: *color, texture: None, hidden: false, shading: Default::default() });
        texture_of.push(None);
    }
    let vehicle_instances = placed.len();
    let lens_first = [vehicle_instances, vehicle_instances + LENS_POOL, vehicle_instances + 2 * LENS_POOL];

    // ---- textures, read on the jobs
    let mut tobjs: Vec<String> = texture_of.iter().flatten().cloned().collect();
    tobjs.sort();
    tobjs.dedup();
    let loaded: Vec<Result<CookedTexture>> = jobs.map(&tobjs, 1, &|t| texture(vfs, t));
    let mut textures: HashMap<&str, SharedTexture> = HashMap::new();
    let mut texture_bytes = 0usize;
    for (path, t) in tobjs.iter().zip(loaded) {
        match t {
            Ok(t) => {
                texture_bytes += t.bytes();
                textures.insert(path, SharedTexture { key: path_hash(path), tex: Arc::new(t) });
            }
            Err(e) => notes.push(format!("{path}: texture not loaded ({e:#})")),
        }
    }
    for (m, t) in materials.iter_mut().zip(&texture_of) {
        m.texture = t.as_deref().and_then(|t| textures.get(t)).cloned();
    }

    // ---- the chunk
    let (mesh_count, material_count) = (meshes.len(), materials.len());
    let draw_count: usize = placed.iter().map(|p| p.draws.len()).sum::<usize>() + 3 * LENS_POOL;
    let mut chunk = SharedChunk::new(meshes, materials, vehicle_instances + 3 * LENS_POOL, draw_count);
    let mut draws = 0usize;
    for p in &placed {
        let i = chunk.instance([0.0; 3], Mat3::IDENTITY.to_cols_array_2d());
        for &(submesh, material) in &p.draws {
            draws += usize::from(chunk.draw(p.mesh, submesh, i, material));
        }
    }
    for k in 0..3u32 {
        for _ in 0..LENS_POOL {
            let i = chunk.instance([0.0; 3], (Mat3::IDENTITY * 0.15).to_cols_array_2d());
            draws += usize::from(chunk.draw(lens_mesh, 0, i, lamp_material + k));
        }
    }
    renderer.add_movers(chunk)?;

    let models_text = choices.iter().map(|c| c.def.name.as_str()).collect::<Vec<_>>().join(", ");
    println!(
        "traffic: {} signals with {} lenses within {SIGNAL_RADIUS:.0} m (read in {t_signals:.2} s); {car_count} car and {} truck models ({models_text}), {mesh_count} meshes, {material_count} materials, {} textures ({:.0} MiB), {} vehicle instances, {draws} draws; read and cooked in {:.2} s",
        signals.signals.len(),
        signals.lenses.len(),
        trucks.len(),
        textures.len(),
        texture_bytes as f64 / 1048576.0,
        vehicle_instances,
        t0.elapsed().as_secs_f64()
    );
    for n in &notes {
        println!("traffic: {n}");
    }

    // The player's truck as traffic sees it: bumper to the end of the frame (no trailer yet).
    let (first, last) = spec.axles.iter().fold((0.0f32, 0.0f32), |(a, b), x| (a.min(x.z), b.max(x.z)));
    let boxes = kinds.iter().map(|k| [k.front, k.back, k.half_width]).collect(); // spawn_sweep.rs: the bodies a job trailer may not be made in
    let t_c = Instant::now();
    let conflicts = wts_traffic::conflict_build::build_near(vfs, defs, &graph, [at[0], at[2]], SIGNAL_RADIUS);
    println!("traffic: junction right of way: {} conflict objects, {} slots within {SIGNAL_RADIUS:.0} m (read in {:.2} s)", conflicts.objects(), conflicts.slots(), t_c.elapsed().as_secs_f64());
    let mut sim = Sim::new(graph.clone(), signals.clone(), kinds, TARGET, vehicles::stop_rule_params(vfs));
    sim.set_conflicts(Some(Arc::new(conflicts)));
    // Diagnostic: the same run without the arbitration, for before and after numbers.
    sim.set_right_of_way(std::env::var_os("OTS_TRAFFIC_NO_ROW").is_none());
    sim.set_limits(wts_traffic::limits::Limits::load(vfs, true)); // ATS: mph tables
    sim.set_density(wts_traffic::density::Density::load(vfs));
    Ok(TrafficDraw {
        traffic: Traffic::new(sim),
        boxes,
        signals,
        incoming: Arc::new(Mutex::new(None)),
        reading: Arc::new(AtomicBool::new(false)),
        reads: 0,
        vfs: vfs.clone(),
        defs: defs.clone(),
        graph,
        map: map.to_string(),
        slots,
        lamps,
        lens_first,
        lens_used: [0; 3],
        poses: [Pose::default(); MAX_VEHICLES],
        stop_logs: std::env::var("OTS_TRAFFIC_STOPS").map_or_else(|_| Vec::new(), |t| wts_traffic::stops::StopLog::parse(&t)),
        front: -first + 1.5,
        back: last + 1.5,
        trailer_ends: None,
        player: DVec3::from_array(at),
        models: models_text,
        script,
        stage: 0,
        leader: 0,
        views: [None, None],
        pending: VecDeque::with_capacity(8),
        held_frames: 0,
        pictures: 0,
        seen_most: 0,
        park,
        queue_stage: 0,
        yield_stage: 0,
        yield_who: 0,
        queue_since: 0.0,
        slow: [(0.0, 0.0, false); SLOW_KEPT],
        slow_count: 0,
        clock: 0.0,
    })
}

impl TrafficDraw {
    /// Once per frame, before the picture: hands the player to the step job
    /// and places every vehicle and lit lens.
    ///
    /// `trailer` is the trailer's origin, rotation and how far its tail is
    /// behind the truck's origin when they stand in line; it stays an obstacle
    /// when it is left standing uncoupled.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn frame(&mut self, jobs: &Jobs, renderer: &mut Renderer, dt: f64, pos: DVec3, rot: Quat, speed: f32, hour: Option<f32>, trailer: Option<([f64; 3], [f32; 4], f32)>) {
        wts_trace::zone!("traffic frame");
        let flat = |q: Quat| {
            let f = q * Vec3::NEG_Z;
            Vec2::new(f.x, f.z).try_normalize().unwrap_or(Vec2::NEG_Y)
        };
        let h = flat(rot);
        self.player = pos;
        // The frame before this one took `dt`: the long ones are kept for the end of the run.
        self.clock += dt;
        if dt * 1e3 > SLOW_MS && self.clock > 1.0 {
            // The slowest SLOW_KEPT are kept.
            let entry = (self.clock as f32, (dt * 1e3) as f32, !self.pending.is_empty() || self.held_frames > 0);
            if let Some(least) = self.slow.iter_mut().min_by(|a, b| a.1.total_cmp(&b.1)).filter(|l| l.1 < entry.1) {
                *least = entry;
            }
            self.slow_count += 1;
        }
        let mut player = Player { position: pos.to_array(), speed, parts: [Part { position: pos.to_array(), forward: [h.x, h.y], front: self.front, back: self.back, half_width: PLAYER_HALF_WIDTH }; 2], count: 1 };
        if let Some((at, turned, reach)) = trailer {
            let (at, th) = (DVec3::from_array(at), flat(Quat::from_array(turned)));
            // The run starts coupled and in line: the tail is `reach` behind the truck's origin, and
            // the nose is taken as TRAILER_NOSE ahead of the truck's last axle (the trailer's own
            // box is not handed to this file).
            let along = |p: DVec3| ((p.x - at.x) * f64::from(th.x) + (p.z - at.z) * f64::from(th.y)) as f32;
            let tf = DVec3::new(f64::from(h.x), 0.0, f64::from(h.y));
            let fifth = pos - tf * f64::from(self.back - 1.5);
            let (front, back) = *self.trailer_ends.get_or_insert_with(|| (along(fifth) + TRAILER_NOSE, (reach - (self.back - 1.5) - along(fifth)).max(1.0)));
            player.parts[1] = Part { position: at.to_array(), forward: [th.x, th.y], front, back, half_width: PLAYER_HALF_WIDTH };
            player.count = 2;
        }
        self.traffic.frame_at_hour(jobs, dt, player, hour, &mut self.poses);
        let now = self.traffic.time();
        for l in &mut self.stop_logs {
            l.update(&self.poses, now);
        }

        let origin = (pos / ORIGIN_GRID).round() * ORIGIN_GRID;
        renderer.set_movers_origin(origin.to_array());
        let mut alive = 0u32;
        for (slot, pose) in self.slots.iter().zip(&self.poses) {
            if !pose.alive {
                for p in slot {
                    renderer.hide_mover(p.instance);
                }
                continue;
            }
            alive += 1;
            let f = Vec3::from_array(pose.forward).try_normalize().unwrap_or(Vec3::NEG_Z);
            let x = f.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X);
            let b = Mat3::from_cols(x, (-f).cross(x), -f);
            let at = (DVec3::from_array(pose.position) - origin).as_vec3();
            for p in slot {
                let spin = if p.radius > 0.0 { wheels::spin_angle(pose.travelled, p.radius) } else { 0.0 };
                let basis = wheels::wheel_basis(b, if p.steered { pose.steer } else { 0.0 }, spin);
                renderer.set_mover(p.instance, at + b * p.pos, basis);
            }
        }
        self.seen_most = self.seen_most.max(alive);
        // AI head-light beams (render-frame.md RA5-AI): the vehicles with both lamp locators and a lamp number `f`; nothing is
        // published while the option is off (ai_beams.rs).
        if crate::ai_beams::AI_BEAMS_READ {
            let at_slot = |i: usize| -> Option<crate::ai_beams::Candidate> {
                let pose = self.poses.get(i).filter(|p| p.alive)?;
                let fwd = Vec3::from_array(pose.forward).try_normalize().unwrap_or(Vec3::NEG_Z);
                let x = fwd.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X);
                let rot = Quat::from_mat3(&Mat3::from_cols(x, (-fwd).cross(x), -fwd));
                Some(crate::ai_beams::Candidate { pos: DVec3::from_array(pose.position), rot, lamps: (*self.lamps.get(i)?)?, f: pose.safety })
            };
            crate::ai_beams::publish((0..self.poses.len()).filter_map(at_slot));
        }

        // ---- a new set of signals, read by a job once the player nears the edge of this one
        if let Some((set, conflicts)) = self.incoming.lock().unwrap().take() {
            self.traffic.set_conflicts(Some(Arc::new(conflicts)));
            self.signals = Arc::new(set);
            self.traffic.set_signals(self.signals.clone());
            self.reads += 1;
        }
        let from_center = DVec2::new(pos.x - self.signals.center[0], pos.z - self.signals.center[1]).length();
        if from_center > SIGNAL_RADIUS - SIGNAL_MARGIN && !self.reading.swap(true, Ordering::AcqRel) {
            let (vfs, defs, map, out, reading, inner) = (self.vfs.clone(), self.defs.clone(), self.map.clone(), self.incoming.clone(), self.reading.clone(), jobs.clone());
            let (center, prev, now, graph) = ([pos.x, pos.z], self.signals.clone(), self.traffic.time(), self.graph.clone());
            jobs.spawn_at(Priority::Background, "traffic signals", move || {
                match SignalSet::build(&vfs, &defs, &inner, &map, center, SIGNAL_RADIUS) {
                    Ok(set) => {
                        let map = wts_traffic::conflict_build::build_near(&vfs, &defs, &graph, center, SIGNAL_RADIUS);
                        *out.lock().unwrap() = Some((set.continued(&prev, now), map));
                    }
                    Err(e) => eprintln!("traffic: signals not read ({e:#})"),
                }
                reading.store(false, Ordering::Release);
            });
        }

        // ---- the lenses lit now
        let t = self.traffic.time();
        let mut used = [0usize; 3];
        for lens in &self.signals.lenses {
            let k = match lens.lamp {
                Lamp::Red => 0,
                Lamp::Yellow => 1,
                Lamp::Green => 2,
                Lamp::RedYellow => continue,
            };
            let p = DVec3::from_array(lens.position);
            if used[k] >= LENS_POOL || (p - pos).length_squared() > LENS_RANGE * LENS_RANGE || !self.signals.lamp(lens.signal, t).lights(lens.lamp) {
                continue;
            }
            let n = Vec3::from_array(lens.normal).try_normalize().unwrap_or(Vec3::Z);
            let x = Vec3::Y.cross(n).try_normalize().unwrap_or(Vec3::X);
            let r = lens.radius.clamp(0.04, 0.2);
            // 2 cm in front of the model's own lens, so the two do not fight for depth.
            renderer.set_mover(self.lens_first[k] + used[k], (p - origin).as_vec3() + n * 0.02, Mat3::from_cols(x * r, n.cross(x) * r, n * r));
            used[k] += 1;
        }
        for k in 0..3 {
            for i in used[k]..self.lens_used[k] {
                renderer.hide_mover(self.lens_first[k] + i);
            }
        }
        self.lens_used = used;

        if self.script {
            self.plan_pictures();
            self.plan_yield_pictures();
            if self.park {
                self.plan_queue_pictures(h);
            }
        }
    }

    /// Scripted run with the truck parked: once two vehicles have stood behind
    /// it for two seconds, a picture along the queue and one from the side.
    fn plan_queue_pictures(&mut self, h: Vec2) {
        if self.queue_stage > 1 {
            return;
        }
        let queued = self.poses.iter().filter(|p| p.alive && p.queued && p.speed < 0.1).count();
        if queued < 2 {
            self.queue_stage = 0;
            return;
        }
        if self.queue_stage == 0 {
            (self.queue_stage, self.queue_since) = (1, self.clock);
            return;
        }
        if self.clock - self.queue_since < 2.0 || !self.pending.is_empty() {
            return;
        }
        let f = DVec3::new(f64::from(h.x), 0.0, f64::from(h.y));
        let right = f.cross(DVec3::Y).normalize_or_zero();
        // The last vehicle of the queue: the one farthest behind the truck.
        let far = self.poses.iter().filter(|p| p.alive && p.queued).map(|p| (self.player - DVec3::from_array(p.position)).dot(f)).fold(0.0f64, f64::max);
        let view = |eye: DVec3, at: DVec3, fov_y: f32| {
            let look = at - eye;
            Camera { position: eye.to_array(), yaw: look.x.atan2(-look.z).to_degrees(), pitch: (-look.y).atan2(look.x.hypot(look.z)).to_degrees(), fov_y, near: 0.1, roll: 0.0 }
        };
        let mid = self.player - f * (far * 0.5);
        self.pending.push_back((view(self.player - f * (far + 14.0) + right * 6.0 + DVec3::Y * 5.0, self.player - f * (far * 0.4) + DVec3::Y * 1.5, 45.0), "traffic-queue.png"));
        self.pending.push_back((view(mid + right * (far * 0.75 + 16.0) + DVec3::Y * 3.0, mid + DVec3::Y * 1.2, 50.0), "traffic-queue-side.png"));
        self.pending.push_back((view(mid + DVec3::Y * (far * 1.1 + 30.0) + f * 0.01, mid, 50.0), "traffic-queue-top.png"));
        println!("traffic: {queued} vehicles stand behind the parked truck, the last {far:.1} m behind its origin (t {:.1} s)", self.traffic.time());
        self.queue_stage = 2;
    }

    /// Scripted runs: a vehicle held before a junction slot by the right-of-way arbitration, a picture of it and of the
    /// junction from above, and again when it drives on.
    fn plan_yield_pictures(&mut self) {
        let view = |eye: DVec3, at: DVec3, fov_y: f32| {
            let look = at - eye;
            Camera { position: eye.to_array(), yaw: look.x.atan2(-look.z).to_degrees(), pitch: (-look.y).atan2(look.x.hypot(look.z)).to_degrees(), fov_y, near: 0.1, roll: 0.0 }
        };
        match self.yield_stage {
            0 if self.pending.is_empty() => {
                // The vehicle that has stood at a hold with the most other vehicles within 40 m.
                let near = |p: &Pose, q: &Pose| (DVec3::from_array(p.position) - DVec3::from_array(q.position)).length() < 40.0;
                let best = self.poses.iter().enumerate().filter(|(_, p)| p.alive && p.row_hold && p.speed < 0.3).map(|(i, p)| (i, self.poses.iter().filter(|q| q.alive && near(p, q)).count())).max_by_key(|b| b.1);
                let Some((i, n)) = best.filter(|b| b.1 >= 3) else { return };
                let p = self.poses[i];
                let (at, f) = (DVec3::from_array(p.position), Vec3::from_array(p.forward).as_dvec3());
                let right = f.cross(DVec3::Y).normalize_or_zero();
                self.pending.push_back((view(at - f * 18.0 + right * 6.0 + DVec3::Y * 5.0, at + f * 8.0 + DVec3::Y * 1.0, 50.0), "traffic-yield.png"));
                self.pending.push_back((view(at + DVec3::Y * 60.0 + f * 0.01, at + f * 8.0, 50.0), "traffic-yield-top.png"));
                println!("traffic: vehicle held before a junction slot at {:.1}, {:.1}, {:.1} with {n} vehicles within 40 m (t {:.1} s)", p.position[0], p.position[1], p.position[2], self.traffic.time());
                (self.yield_stage, self.yield_who) = (1, i);
            }
            1 if self.pending.is_empty() => {
                let p = self.poses[self.yield_who];
                if !p.alive {
                    self.yield_stage = 0;
                } else if !p.row_hold && p.speed > 2.5 {
                    let (at, f) = (DVec3::from_array(p.position), Vec3::from_array(p.forward).as_dvec3());
                    let right = f.cross(DVec3::Y).normalize_or_zero();
                    self.pending.push_back((view(at - f * 18.0 + right * 6.0 + DVec3::Y * 5.0, at + f * 8.0 + DVec3::Y * 1.0, 50.0), "traffic-yield-go.png"));
                    println!("traffic: the held vehicle drives on (t {:.1} s)", self.traffic.time());
                    self.yield_stage = 2;
                }
            }
            _ => {}
        }
    }

    /// Scripted runs: finds vehicles standing in a row at a red light and
    /// asks for a picture of them, of the signal head, and of both again once they drive.
    fn plan_pictures(&mut self) {
        let dir = |p: &Pose| Vec3::from_array(p.forward);
        match self.stage {
            0 => {
                let mut best = (0usize, 0usize);
                for (i, p) in self.poses.iter().enumerate().filter(|(_, p)| p.alive && p.held && p.speed < 0.3) {
                    let (at, f) = (DVec3::from_array(p.position), dir(p).as_dvec3());
                    let row = self.poses.iter().filter(|q| q.alive && q.speed < 0.5 && dir(q).dot(dir(p)) > 0.8).filter(|q| {
                        let d = DVec3::from_array(q.position) - at;
                        let along = d.dot(f);
                        (-45.0..=0.5).contains(&along) && (d - f * along).length() < 5.0
                    }).count();
                    if row > best.1 {
                        best = (i, row);
                    }
                }
                if best.1 < 3 {
                    return;
                }
                let p = self.poses[best.0];
                let (at, f) = (DVec3::from_array(p.position), dir(&p).as_dvec3());
                let right = f.cross(DVec3::Y).normalize_or_zero();
                // Behind and beside the row, looking along it to the signal.
                let eye = at - f * 30.0 + right * 5.5 + DVec3::Y * 5.0;
                let look = at + f * 12.0 + DVec3::Y * 2.0 - eye;
                let row_view = Camera { position: eye.to_array(), yaw: look.x.atan2(-look.z).to_degrees(), pitch: (-look.y).atan2(look.x.hypot(look.z)).to_degrees(), fov_y: 45.0, near: 0.1, roll: 0.0 };
                // The lit red lens that faces the row and is nearest ahead of it.
                let t = self.traffic.time();
                let head = self.signals.lenses.iter().filter(|l| l.lamp == Lamp::Red && self.signals.lamp(l.signal, t).lights(Lamp::Red)).filter(|l| Vec3::from_array(l.normal).as_dvec3().dot(f) < -0.5).map(|l| (l, DVec3::from_array(l.position) - at)).filter(|(_, d)| d.dot(f) > 0.0 && d.length() < 90.0).min_by(|a, b| a.1.length().total_cmp(&b.1.length()));
                let head_view = head.map(|(l, _)| {
                    let (c, n) = (DVec3::from_array(l.position), Vec3::from_array(l.normal).as_dvec3());
                    let eye = c + n * 9.0 - DVec3::Y * 1.2;
                    let look = c - DVec3::Y * 0.3 - eye;
                    Camera { position: eye.to_array(), yaw: look.x.atan2(-look.z).to_degrees(), pitch: (-look.y).atan2(look.x.hypot(look.z)).to_degrees(), fov_y: 30.0, near: 0.1, roll: 0.0 }
                });
                self.leader = best.0;
                self.views = [Some(row_view), head_view];
                self.pending.push_back((row_view, "traffic-red.png"));
                if let Some(v) = head_view {
                    self.pending.push_back((v, "traffic-red-head.png"));
                }
                println!("traffic: {} vehicles in a row at a red light at {:.1}, {:.1}, {:.1} (t {:.1} s)", best.1, p.position[0], p.position[1], p.position[2], t);
                self.stage = 1;
            }
            1 if self.pending.is_empty() => {
                let p = self.poses[self.leader];
                if !p.alive {
                    self.stage = 0;
                } else if !p.held && p.speed > 2.5 {
                    if let Some(v) = self.views[0] {
                        self.pending.push_back((v, "traffic-green.png"));
                    }
                    if let Some(v) = self.views[1] {
                        self.pending.push_back((v, "traffic-green-head.png"));
                    }
                    println!("traffic: the row drives on (t {:.1} s)", self.traffic.time());
                    self.stage = 2;
                }
            }
            _ => {}
        }
    }

    /// The camera of a picture that is due: used for the picture only, three
    /// frames in a row (the renderer's visibility comes from the frame before).
    /// Every live vehicle's body box, for the test before a job trailer is made (spawn_sweep.rs).
    pub(super) fn bodies(&self, out: &mut Vec<super::spawn_sweep::Body>) {
        for (p, b) in self.poses.iter().zip(&self.boxes).filter(|(p, _)| p.alive) {
            out.push(super::spawn_sweep::Body::upright(p.position, [f64::from(p.forward[0]), f64::from(p.forward[2])], f64::from(b[0]), f64::from(b[1]), f64::from(b[2]), super::spawn_sweep::TRAFFIC_HEIGHT_M));
        }
    }

    pub(super) fn camera(&mut self) -> Option<Camera> {
        let (cam, _) = self.pending.front()?;
        self.held_frames += 1;
        Some(*cam)
    }

    /// After the frame's picture: the file name to save it under, if it is one of ours.
    pub(super) fn shot_due(&mut self) -> Option<&'static str> {
        if self.held_frames < 3 {
            return None;
        }
        self.held_frames = 0;
        self.pictures += 1;
        self.pending.pop_front().map(|(_, name)| name)
    }

    /// End of the run: the numbers, and the checks of a scripted run.
    pub(super) fn summary(&mut self, renderer: &mut Renderer, failures: &mut Vec<String>) {
        self.traffic.finish();
        for (n, l) in self.stop_logs.iter_mut().enumerate() {
            for line in l.report(&format!("#{n}")) {
                println!("traffic: {line}");
            }
        }
        renderer.remove_movers();
        let r = self.traffic.report();
        let s = r.stats;
        println!("traffic lane changes: {} started over {:.1} km on multilane lanes ({:.2} per km); route tasks {}, out of patience {}, ticks with a planned next road lane of another index {}", s.lane_changes, s.multilane_m / 1000.0, s.lane_changes as f64 / (s.multilane_m / 1000.0).max(1e-9), s.lc_tasks, s.lc_failed, s.lc_delta_ticks);
        println!(
            "traffic: {} vehicles at the end, most {} at once (pool {MAX_VEHICLES}, wanted {TARGET}); spawned {}, taken out: far {}, lane end {}, stuck {}; most standing at a signal {}; smallest bumper gap {:.2} m; {} steps in {} jobs, {:.1} us per step, slowest job {} us; signals {} with {} lenses, read again {} times; lit lenses now red {} yellow {} green {}; pictures {}",
            s.alive, s.peak_alive, s.spawned, s.despawned_far, s.despawned_end, s.despawned_stuck, s.peak_at_red, s.min_gap, s.steps, r.jobs, r.step_us_mean, r.job_us_max, self.signals.signals.len(), self.signals.lenses.len(), self.reads, self.lens_used[0], self.lens_used[1], self.lens_used[2], self.pictures
        );
        println!("traffic: junction right of way: most held at a slot at once {}, {} vehicle-steps held, longest wait at a hold {:.1} s, smallest bumper gap {:.2} m", s.peak_row_holding, s.row_hold_steps, s.max_row_wait, s.min_gap);
        println!("traffic: models {}", self.models);
        println!(
            "traffic and the player: most standing behind it {}, smallest room to it while parked {:.2} m, rectangles came to overlap {} times, of them a vehicle drove into the parked player {} times (last at {:.1}, {:.1})",
            s.peak_queued, s.min_player_gap, s.touches, s.drove_into_player, s.drove_into_at[0], s.drove_into_at[2]
        );
        let mut slow = self.slow;
        slow.sort_by(|a, b| a.0.total_cmp(&b.0));
        print!("traffic: {} frames over {SLOW_MS:.0} ms after the first second; the slowest (time s, ms, * = one of the traffic pictures):", self.slow_count);
        for (t, ms, picture) in slow.iter().filter(|e| e.1 > 0.0) {
            print!(" {t:.1}: {ms:.0}{}", if *picture { "*" } else { "" });
        }
        println!();
        if self.script && s.drove_into_player > 0 {
            failures.push(format!("traffic: a vehicle drove into the parked player {} times (last at {:.1}, {:.1})", s.drove_into_player, s.drove_into_at[0], s.drove_into_at[2]));
        }
        if self.script && self.park && s.peak_queued < 2 {
            failures.push(format!("traffic: no queue behind the parked truck (most standing behind it {})", s.peak_queued));
        }
        if self.script {
            if s.peak_alive == 0 {
                failures.push("traffic: no vehicle appeared".into());
            }
            if s.steps == 0 {
                failures.push("traffic: the step job never ran".into());
            }
            if s.min_gap < 0.0 {
                failures.push(format!("traffic: two vehicles overlapped ({:.2} m)", s.min_gap));
            }
        }
    }
}

use glam::DVec2;
