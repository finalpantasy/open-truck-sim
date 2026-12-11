//! Moving trains and level crossings for `ots play --trains`: the drawing side of `wts_traffic::trains`.
//!
//! - Trains: a library of consists planned at start (`wts_world::content::plan_consist`: the locomotive's
//!   `trailer_chains[]`, cars by their spawn conditions), each unit one chassis model placed on the rail
//!   path from its two couplers. A spawn takes a free library entry of the right kind.
//! - Crossings: the prefab's gate models are not drawn by the sector build while this flag is on
//!   (`WTS_DYNAMIC_GATES`); here each gate is a static part, two flasher lamp halves, and the moving parts of
//!   the model baked at sample frames of its `state_anim[]` clips (`rr_l1_*_dwn.pma`, `_up.pma`), one shown
//!   at a time.
//! - Both go into the renderer's second set of moving instances (`wts_render::movers`, set 1).
//!
//! Pictures: with `--shots DIR` a run that has a crossing on a train's way takes five (gates up, gates down,
//! train on the crossing, gates rising, gates up again) from a camera beside the crossing.
//!
//! Per frame: no file access and no allocation beyond the sim's path growth.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use glam::{DVec3, Mat3, Quat, Vec3};
use wts_cook::blob::{path_hash, resolve_material};
use wts_cook::mesh::{MeshInput, PieceExtra, cook_mesh_ex};
use wts_cook::{CookedMesh, CookedTexture};
use wts_formats::anim::Clip;
use wts_formats::defs::WorldDefs;
use wts_formats::material::Material;
use wts_formats::model::{Model, Piece};
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_nav::Graph;
use wts_render::gpu_types::MAT_LAMP;
use wts_render::scene::material_info;
use wts_render::{Camera, Renderer, SharedChunk, SharedMaterial, SharedMesh, SharedTexture};
use wts_traffic::trains::{self as sim, CrossState, GateState, SpawnRequest, TrainMap, TrainSim};
use wts_world::content::{ConsistKind, TrainUnit, plan_consist};

/// The renderer's moving set the trains and gates use.
const SET: usize = 1;
/// The moving set's origin snaps to this grid, meters.
const ORIGIN_GRID: f64 = 256.0;
/// Consists planned at start: cargo, passenger.
const LIBRARY_CARGO: usize = 3;
const LIBRARY_PASSENGER: usize = 2;
/// Crossings are read this far around the start, meters.
const MAP_RADIUS: f64 = 2500.0;
/// Sample frames baked of each gate clip (181 frames at 24 per second).
const GATE_FRAMES: usize = 14;
/// Gates are drawn up to this far from the player, meters.
const GATE_RANGE: f64 = 1500.0;
/// Warning lights alternate this often, seconds per half.
const FLASH_S: f64 = 0.5;
/// Gates per run at most (instances are limited).
const MAX_GATES: usize = 48;
/// The longest step handed to the sim, seconds.
const MAX_STEP: f64 = 0.05;

fn linear(c: [u8; 3]) -> [f32; 3] {
    c.map(|v| (f32::from(v) / 255.0).powf(2.2))
}

/// One planned consist and its instances.
struct Entry {
    passenger: bool,
    wire: bool,
    units: Vec<TrainUnit>,
    /// Per unit: distance behind the locomotive's front of its model origin.
    centers: Vec<f64>,
    len: f64,
    max_speed: f64,
    /// First instance of the entry in the set.
    first: usize,
    in_use: bool,
}

/// One gate model baked for the crossing's states.
struct GateModel {
    /// Mesh indices in the chunk: static part, lamp half A and B, moving frames of the down and the up clip.
    stat: Option<u32>,
    lamp: [Option<u32>; 2],
    down: Vec<u32>,
    up: Vec<u32>,
    /// Material path per model material slot.
    materials: Vec<String>,
    /// Variant 0 visibility per part.
    visible: Vec<bool>,
}

/// One placed gate: instance numbers and where it stands.
struct GateDraw {
    crossing: usize,
    position: DVec3,
    basis: Mat3,
    stat: Option<usize>,
    lamp: [Option<usize>; 2],
    lit: [Option<usize>; 2],
    down: Vec<usize>,
    up: Vec<usize>,
}

pub(super) struct TrainsDraw {
    sim: TrainSim,
    entries: Vec<Entry>,
    gates: Vec<GateDraw>,
    /// Instances of the units of entry `k` start at `entries[k].first`.
    instances: usize,
    player: DVec3,
    // forced spawn for tests
    forced: Option<(f64, f64)>,
    forced_done: bool,
    natural: bool,
    // pictures
    shots: bool,
    stage: u8,
    focus: Option<usize>,
    pending: VecDeque<(Camera, &'static str)>,
    held_frames: u32,
    pictures: u32,
    last_state: Vec<GateState>,
    log: Vec<String>,
    clock: f64,
    passed: u32,
    gate_seen: [bool; 4],
    notes: Vec<String>,
}

fn cook_pieces(pieces: &[&Piece]) -> CookedMesh {
    let inputs: Vec<MeshInput<'_>> = pieces.iter().map(|p| MeshInput { material: p.material as u32, part: p.part as u32, positions: &p.positions, normals: &p.normals, uvs: &p.uvs, indices: &p.indices }).collect();
    let extras: Vec<PieceExtra<'_>> = pieces.iter().map(|p| PieceExtra { colors: &p.colors, uv1: &p.uv1, uv2: &p.uv2 }).collect();
    cook_mesh_ex(&inputs, &extras)
}

/// The two halves of a lamp piece (its triangles split at the middle of its longer horizontal extent).
fn split_lamp(p: &Piece) -> [Piece; 2] {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for q in &p.positions {
        for k in 0..3 {
            lo[k] = lo[k].min(q[k]);
            hi[k] = hi[k].max(q[k]);
        }
    }
    let axis = if hi[2] - lo[2] >= hi[0] - lo[0] { 2 } else { 0 };
    let mid = 0.5 * (lo[axis] + hi[axis]);
    let mut halves = [p.clone(), p.clone()];
    halves[0].indices.clear();
    halves[1].indices.clear();
    for tri in p.indices.chunks_exact(3) {
        let c = tri.iter().map(|&i| p.positions[i as usize][axis]).sum::<f32>() / 3.0;
        halves[usize::from(c >= mid)].indices.extend_from_slice(tri);
    }
    halves
}

fn moved(a: &Model, b: &Model) -> Vec<bool> {
    a.pieces.iter().zip(&b.pieces).map(|(x, y)| x.positions.iter().zip(&y.positions).any(|(p, q)| (0..3).any(|k| (p[k] - q[k]).abs() > 1e-4))).collect()
}

/// Bakes one gate model: the static pieces, the lamp halves and the moving pieces at sample frames.
fn bake_gate(vfs: &Vfs, pmd: &str, down: &str, up: &str, meshes: &mut Vec<SharedMesh>, kept: &mut Vec<Arc<CookedMesh>>) -> Result<GateModel> {
    let rest = Model::load(vfs, pmd)?;
    let dclip = Clip::load(vfs, down).with_context(|| down.to_string())?;
    let uclip = Clip::load(vfs, up).with_context(|| up.to_string())?;
    let sample = |clip: &Clip, k: usize| (k * (clip.frames() - 1)) / (GATE_FRAMES - 1);
    let posed = |clip: &Clip, f: usize| {
        let mut m = rest.clone();
        wts_cook::posed::pose(&mut m, clip, f);
        m
    };
    // Which pieces move: any difference between the end poses of the clips and the middle.
    let (d0, d1, dm) = (posed(&dclip, 0), posed(&dclip, dclip.frames() - 1), posed(&dclip, dclip.frames() / 2));
    let mv: Vec<bool> = moved(&d0, &d1).iter().zip(moved(&d0, &dm)).map(|(a, b)| *a || b).collect();
    let abs = format!("/{}", pmd.trim_start_matches('/'));
    let materials: Vec<String> = rest.desc.materials.first().map(|row| row.iter().map(|m| resolve_material(&abs, m)).collect()).unwrap_or_default();
    let is_lamp: Vec<bool> = materials.iter().map(|m| Material::load(vfs, m).is_ok_and(|m| m.effect.contains("lamp"))).collect();
    let mut add = |name: String, mesh: CookedMesh| -> u32 {
        let mesh = Arc::new(mesh);
        kept.push(mesh.clone());
        meshes.push(SharedMesh { key: path_hash(&format!("/play/trains/{name}")), data: mesh });
        meshes.len() as u32 - 1
    };
    let stat_pieces: Vec<&Piece> = rest.pieces.iter().enumerate().filter(|(i, p)| !mv[*i] && !is_lamp.get(p.material).copied().unwrap_or(false)).map(|(_, p)| p).collect();
    let stat = (!stat_pieces.is_empty()).then(|| add(format!("{pmd}#static"), cook_pieces(&stat_pieces)));
    let mut lamp = [None, None];
    let lamps: Vec<&Piece> = rest.pieces.iter().enumerate().filter(|(i, p)| !mv[*i] && is_lamp.get(p.material).copied().unwrap_or(false)).map(|(_, p)| p).collect();
    if !lamps.is_empty() {
        let halves: Vec<[Piece; 2]> = lamps.iter().map(|p| split_lamp(p)).collect();
        for h in 0..2 {
            let part: Vec<&Piece> = halves.iter().map(|x| &x[h]).filter(|p| !p.indices.is_empty()).collect();
            if !part.is_empty() {
                lamp[h] = Some(add(format!("{pmd}#lamp{h}"), cook_pieces(&part)));
            }
        }
    }
    let mut frames = |clip: &Clip, tag: &str, meshes_out: &mut Vec<u32>| {
        for k in 0..GATE_FRAMES {
            let m = posed(clip, sample(clip, k));
            let part: Vec<&Piece> = m.pieces.iter().enumerate().filter(|(i, _)| mv[*i]).map(|(_, p)| p).collect();
            if !part.is_empty() {
                meshes_out.push(add(format!("{pmd}#{tag}{k}"), cook_pieces(&part)));
            }
        }
    };
    let (mut dv, mut uv) = (Vec::new(), Vec::new());
    frames(&dclip, "down", &mut dv);
    frames(&uclip, "up", &mut uv);
    let visible = rest.desc.visible.first().cloned().unwrap_or_default();
    Ok(GateModel { stat, lamp, down: dv, up: uv, materials, visible })
}

/// Which consist kinds to plan and how many of each.
fn plan_library(vfs: &Vfs, notes: &mut Vec<String>) -> Vec<Entry> {
    let mut out = Vec::new();
    let kinds: Vec<(ConsistKind, usize)> = vec![(ConsistKind::Cargo, LIBRARY_CARGO), (ConsistKind::Passenger, LIBRARY_PASSENGER)];
    for (kind, n) in kinds {
        for i in 0..n * 4 {
            if out.iter().filter(|e: &&Entry| e.passenger == (kind == ConsistKind::Passenger)).count() >= n {
                break;
            }
            let key = [f64::from(i as u32) * 13.0 + 1.0, 7.0, 3.0];
            match plan_consist(vfs, kind, &[], key) {
                Ok(units) if units.len() > 1 => {
                    let mut centers = Vec::with_capacity(units.len());
                    for (k, u) in units.iter().enumerate() {
                        let c = if k == 0 { -f64::from(u.hook_front) } else { centers[k - 1] + f64::from(units[k - 1].hook_rear) - f64::from(u.hook_front) };
                        centers.push(c);
                    }
                    let last = units.last().unwrap();
                    let len = centers[units.len() - 1] + f64::from(last.hook_rear);
                    let max_speed = if units[0].max_speed > 0.0 { f64::from(units[0].max_speed) / 3.6 } else { 20.0 };
                    out.push(Entry { passenger: kind == ConsistKind::Passenger, wire: false, units, centers, len, max_speed, first: 0, in_use: false });
                }
                Ok(_) => notes.push(format!("consist {kind:?} #{i}: only a locomotive")),
                Err(e) => notes.push(format!("consist {kind:?} #{i}: {e}")),
            }
        }
    }
    out
}

/// Reads the map, plans consists, cooks the models and puts the set in the renderer.
#[allow(clippy::too_many_arguments)]
pub(super) fn start(vfs: &Arc<Vfs>, defs: &Arc<WorldDefs>, jobs: &Jobs, graph: Arc<Graph>, renderer: &mut Renderer, map: &str, at: [f64; 3], forced: Option<(f64, f64)>, shots: bool, seed: u64) -> Result<TrainsDraw> {
    let t0 = Instant::now();
    let tmap = TrainMap::build(vfs, defs, jobs, &graph, map, [at[0], at[2]], MAP_RADIUS)?;
    let t_map = t0.elapsed().as_secs_f64();
    let mut notes: Vec<String> = Vec::new();
    let mut entries = plan_library(vfs, &mut notes);

    // ---- every chassis model of the library, cooked on the jobs
    let mut paths: Vec<String> = entries.iter().flat_map(|e| e.units.iter().map(|u| u.chassis.clone())).collect();
    paths.sort();
    paths.dedup();
    let cooked: Vec<Result<super::traffic::Cooked>> = jobs.map(&paths, 1, &|p| super::traffic::cook(vfs, p));
    let mut model_at: HashMap<&str, usize> = HashMap::new();
    let mut models: Vec<&super::traffic::Cooked> = Vec::new();
    let mut meshes: Vec<SharedMesh> = Vec::new();
    let mut kept: Vec<Arc<CookedMesh>> = Vec::new();
    for (path, c) in paths.iter().zip(&cooked) {
        match c {
            Ok(c) => {
                model_at.insert(path, models.len());
                models.push(c);
                kept.push(c.mesh.clone());
                meshes.push(SharedMesh { key: path_hash(&format!("/play/trains/{path}")), data: c.mesh.clone() });
            }
            Err(e) => notes.push(format!("{path}: not loaded ({e:#})")),
        }
    }
    entries.retain(|e| e.units.iter().all(|u| model_at.contains_key(u.chassis.as_str())));
    let model_count = meshes.len();

    // ---- gates: one baked set per distinct gate model of the crossings
    let mut gate_models: HashMap<(String, String, String), Option<GateModel>> = HashMap::new();
    let mut placed_gates: Vec<(usize, &sim::Gate)> = Vec::new();
    let mut crossings: Vec<usize> = (0..tmap.crossings.len()).collect();
    crossings.sort_by(|&a, &b| {
        let d = |i: usize| (tmap.crossings[i].position[0] - at[0]).hypot(tmap.crossings[i].position[2] - at[2]);
        d(a).total_cmp(&d(b))
    });
    for &ci in &crossings {
        for g in &tmap.crossings[ci].gates {
            if placed_gates.len() >= MAX_GATES || g.down.is_empty() || g.up.is_empty() {
                continue;
            }
            let key = (g.model.clone(), g.down.clone(), g.up.clone());
            gate_models.entry(key).or_insert_with(|| {
                let baked = bake_gate(vfs, &g.model, &g.down, &g.up, &mut meshes, &mut kept);
                if let Err(e) = &baked {
                    notes.push(format!("gate {}: {e:#}", g.model));
                }
                baked.ok()
            });
            if gate_models[&(g.model.clone(), g.down.clone(), g.up.clone())].is_some() {
                placed_gates.push((ci, g));
            }
        }
    }

    // ---- materials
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
        materials.push(SharedMaterial { key: path_hash(&format!("{path}#trains{paint:?}")), flags: info.flags, tint, texture: None, hidden: info.hidden, shading: Default::default() });
        texture_of.push(if info.hidden { None } else { info.texture });
        material_at.insert(key, materials.len() as u32 - 1);
        materials.len() as u32 - 1
    };
    // The lit lens colour of a flasher: the traffic lights' red.
    let lamp_material = {
        let mut m = SharedMaterial { key: path_hash("/play/trains/lamp red"), flags: MAT_LAMP, tint: super::traffic::LENS_COLORS[0], texture: None, hidden: false, shading: Default::default() };
        m.tint = super::traffic::LENS_COLORS[0];
        m
    };

    // ---- draws: (instance, mesh, submesh, material)
    struct DrawRec {
        instance: usize,
        mesh: u32,
        submesh: u32,
        material: u32,
    }
    let mut draws: Vec<DrawRec> = Vec::new();
    let mut instance_count = 0usize;
    for e in &mut entries {
        e.first = instance_count;
        for (k, u) in e.units.iter().enumerate() {
            let m = models[model_at[u.chassis.as_str()]];
            let paint = u.colors.first().map_or([1.0; 3], |c| linear(*c));
            let v = m.variants.iter().position(|&t| t == wts_formats::token(&u.variant)).unwrap_or(0);
            let l = m.looks.iter().position(|&t| t == wts_formats::token(&u.look)).unwrap_or(0);
            for (si, s) in m.mesh.submeshes.iter().enumerate() {
                let shown = m.visible.get(v).and_then(|r| r.get(s.part as usize)).copied().unwrap_or(true);
                if let (true, Some(path)) = (shown, m.materials.get(l).and_then(|r| r.get(s.material as usize)).filter(|p| !p.is_empty())) {
                    let mat = material(path, paint);
                    draws.push(DrawRec { instance: instance_count + k, mesh: model_at[u.chassis.as_str()] as u32, submesh: si as u32, material: mat });
                }
            }
        }
        instance_count += e.units.len();
    }
    let units_instances = instance_count;
    // Gates.
    let mut gate_draws: Vec<GateDraw> = Vec::new();
    let mesh_draws = |gm: &GateModel, mesh: u32, meshes: &[Arc<CookedMesh>], instance: usize, lit: Option<u32>, material: &mut dyn FnMut(&str, [f32; 3]) -> u32, out: &mut Vec<DrawRec>| {
        for (si, s) in meshes[mesh as usize].submeshes.iter().enumerate() {
            let shown = gm.visible.get(s.part as usize).copied().unwrap_or(true);
            if !shown {
                continue;
            }
            let Some(path) = gm.materials.get(s.material as usize).filter(|p| !p.is_empty()) else { continue };
            let mat = lit.unwrap_or_else(|| material(path, [1.0; 3]));
            out.push(DrawRec { instance, mesh, submesh: si as u32, material: mat });
        }
    };
    let mut lit_needed = false;
    for (ci, g) in &placed_gates {
        let Some(gm) = gate_models[&(g.model.clone(), g.down.clone(), g.up.clone())].as_ref() else { continue };
        let basis = Mat3::from_quat(Quat::from_array(g.rotation).normalize());
        let mut next = || {
            instance_count += 1;
            instance_count - 1
        };
        let stat = gm.stat.map(|m| {
            let i = next();
            mesh_draws(gm, m, &kept, i, None, &mut material, &mut draws);
            i
        });
        let mut lamp = [None, None];
        let mut lit = [None, None];
        for h in 0..2 {
            if let Some(m) = gm.lamp[h] {
                let i = next();
                mesh_draws(gm, m, &kept, i, None, &mut material, &mut draws);
                lamp[h] = Some(i);
                let j = next();
                for (si, s) in kept[m as usize].submeshes.iter().enumerate() {
                    if gm.visible.get(s.part as usize).copied().unwrap_or(true) {
                        draws.push(DrawRec { instance: j, mesh: m, submesh: si as u32, material: u32::MAX });
                        lit_needed = true;
                    }
                }
                lit[h] = Some(j);
            }
        }
        let mut frames = |list: &[u32]| -> Vec<usize> {
            list.iter()
                .map(|&m| {
                    let i = next();
                    mesh_draws(gm, m, &kept, i, None, &mut material, &mut draws);
                    i
                })
                .collect()
        };
        let down = frames(&gm.down);
        let up = frames(&gm.up);
        gate_draws.push(GateDraw { crossing: *ci, position: DVec3::from(g.position), basis, stat, lamp, lit, down, up });
    }
    drop(material);
    let lit_material = materials.len() as u32;
    if lit_needed {
        materials.push(lamp_material);
        texture_of.push(None);
    }
    for d in &mut draws {
        if d.material == u32::MAX {
            d.material = lit_material;
        }
    }

    // ---- textures, read on the jobs
    let mut tobjs: Vec<String> = texture_of.iter().flatten().cloned().collect();
    tobjs.sort();
    tobjs.dedup();
    let loaded: Vec<Result<CookedTexture>> = jobs.map(&tobjs, 1, &|t| super::traffic::texture(vfs, t));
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
    let mut chunk = SharedChunk::new(meshes, materials, instance_count.max(1), draws.len().max(1));
    let mut ids = Vec::with_capacity(instance_count);
    for _ in 0..instance_count {
        ids.push(chunk.instance([0.0; 3], Mat3::IDENTITY.to_cols_array_2d()));
    }
    let mut drawn = 0usize;
    for d in &draws {
        drawn += usize::from(chunk.draw(d.mesh, d.submesh, ids[d.instance], d.material));
    }
    if instance_count > 0 {
        renderer.add_movers_in(SET, chunk)?;
    }
    println!(
        "trains: graph of {} edges; {} stop spots {:?}, {} crossings with {} gates ({} baked models), {} trajectories; library {} consists ({} units) over {model_count} models; {mesh_count} meshes, {material_count} materials, {} textures ({:.0} MiB), {instance_count} instances ({units_instances} train), {drawn} draws; map read in {t_map:.2} s, all in {:.2} s",
        graph.edges.len(),
        tmap.stops.len(),
        tmap.stop_rules,
        tmap.crossings.len(),
        gate_draws.len(),
        gate_models.values().filter(|g| g.is_some()).count(),
        tmap.trajectories.len(),
        entries.len(),
        entries.iter().map(|e| e.units.len()).sum::<usize>(),
        textures.len(),
        texture_bytes as f64 / 1048576.0,
        t0.elapsed().as_secs_f64()
    );
    for n in &notes {
        println!("trains: {n}");
    }
    for c in &tmap.crossings {
        println!("trains: crossing {:016x} at {:.1}, {:.1}, {:.1}: {} rail curves, {} gate models {:?}", c.item, c.position[0], c.position[1], c.position[2], c.edges.len(), c.gates.len(), c.gates.iter().map(|g| (g.model.as_str(), g.down.as_str(), g.up.as_str())).collect::<Vec<_>>());
    }
    let mut sim = TrainSim::new(graph, tmap, seed);
    sim.keep_within = forced.map(|_| 1500.0);
    println!("trains: sim has {} rail lane edges", sim.rail_edge_count());
    let n_cross = sim.map().crossings.len();
    Ok(TrainsDraw {
        sim,
        entries,
        gates: gate_draws,
        instances: instance_count,
        player: DVec3::from_array(at),
        forced,
        forced_done: false,
        natural: forced.is_none(),
        shots,
        stage: 0,
        focus: None,
        pending: VecDeque::with_capacity(8),
        held_frames: 0,
        pictures: 0,
        last_state: vec![GateState::Green; n_cross],
        log: Vec::new(),
        clock: 0.0,
        passed: 0,
        gate_seen: [false; 4],
        notes,
    })
}

impl TrainsDraw {
    /// Builds and places a train on `req`'s edge; false when there is no free consist of its kind.
    fn spawn(&mut self, req: &SpawnRequest, s: f64) -> bool {
        let Some(k) = self.entries.iter().position(|e| !e.in_use && e.passenger == req.passenger && e.wire == req.wire) else { return false };
        let (len, speed) = (self.entries[k].len, self.entries[k].max_speed);
        if self.sim.spawn(req.edge, s, req, k as u32, len, speed) {
            self.entries[k].in_use = true;
            true
        } else {
            false
        }
    }

    /// Once per frame, before the picture: runs the trains and the crossings and places every instance.
    pub(super) fn frame(&mut self, renderer: &mut Renderer, dt: f64, pos: DVec3, rot: Quat) {
        wts_trace::zone!("trains frame");
        self.player = pos;
        self.clock += dt;
        let f = rot * Vec3::NEG_Z;
        let fwd = glam::Vec2::new(f.x, f.z).try_normalize().unwrap_or(glam::Vec2::NEG_Y);
        let forward = [f64::from(fwd.x), f64::from(fwd.y)];
        // ---- a forced train for tests: on the rail lane nearest the spot, at the start of its edge
        if let (Some((x, z)), false) = (self.forced, self.forced_done) {
            self.forced_done = true;
            match self.sim.nearest_rail(x, z, 40.0) {
                Some((edge, s)) => {
                    let req = SpawnRequest { edge, passenger: false, wire: false, seed: 1 };
                    let ok = self.spawn(&req, s);
                    println!("trains: forced train at {x:.1}, {z:.1}: lane edge {edge} at {s:.1} m, {}", if ok { "placed" } else { "no free consist" });
                }
                None => println!("trains: forced train at {x:.1}, {z:.1}: no rail lane within 40 m"),
            }
        }
        // ---- the sim, in steps
        let mut left = dt.min(0.5);
        while left > 1e-6 {
            let step = left.min(MAX_STEP);
            left -= step;
            let before: Vec<u32> = self.sim.trains.iter().map(|t| t.consist).collect();
            if let Some(req) = self.sim.step(step, pos.to_array(), forward)
                && self.natural
                && self.spawn(&req, 0.0)
            {
                println!("trains: t {:.1} s a {} train spawned on lane edge {} ({} units, {:.0} m)", self.sim.time(), if req.passenger { "passenger" } else { "cargo" }, req.edge, self.entries.iter().find(|e| e.in_use && e.passenger == req.passenger).map_or(0, |e| e.units.len()), self.entries.iter().find(|e| e.in_use).map_or(0.0, |e| e.len));
            }
            // A consist whose train was taken out is free again.
            for c in before {
                if !self.sim.trains.iter().any(|t| t.consist == c) {
                    self.entries[c as usize].in_use = false;
                }
            }
        }
        // ---- crossings: log changes
        for (ci, s) in self.sim.states.iter().enumerate() {
            if s.gate != self.last_state[ci] {
                self.log.push(format!("t {:.1} s crossing {:016x}: {:?} -> {:?}", self.sim.time(), self.sim.map().crossings[ci].item, self.last_state[ci], s.gate));
                {
                    self.gate_seen[match s.gate {
                        GateState::OrangeToRed => 0,
                        GateState::Red => 1,
                        GateState::OrangeToGreen => 2,
                        GateState::Green => 3,
                    }] = self.sim.states[ci].since > 0.0 || s.gate != GateState::Green;
                }
                println!("trains: {}", self.log.last().unwrap());
                self.last_state[ci] = s.gate;
            }
        }
        // ---- placement
        let origin = (pos / ORIGIN_GRID).round() * ORIGIN_GRID;
        renderer.set_movers_origin_in(SET, origin.to_array());
        for e in &self.entries {
            if !e.in_use {
                for k in 0..e.units.len() {
                    renderer.hide_mover_in(SET, e.first + k);
                }
            }
        }
        for t in &self.sim.trains {
            let e = &self.entries[t.consist as usize];
            for (k, u) in e.units.iter().enumerate() {
                let (df, dr) = (t.head - (e.centers[k] + f64::from(u.hook_front)), t.head - (e.centers[k] + f64::from(u.hook_rear)));
                let (Some((pf, _)), Some((pr, _))) = (self.sim.point_at(t, df), self.sim.point_at(t, dr)) else {
                    renderer.hide_mover_in(SET, e.first + k);
                    continue;
                };
                let dir = (pf - pr).normalize_or_zero();
                if dir == DVec3::ZERO {
                    renderer.hide_mover_in(SET, e.first + k);
                    continue;
                }
                let zax = (-dir).as_vec3();
                let xax = Vec3::Y.cross(zax).normalize_or_zero();
                let basis = Mat3::from_cols(xax, zax.cross(xax), zax);
                // The model origin is behind the front coupler by -hook_front along its own z.
                let mid = (pf + pr) * 0.5;
                let origin_at = mid - (zax * ((u.hook_front + u.hook_rear) * 0.5)).as_dvec3();
                renderer.set_mover_in(SET, e.first + k, (origin_at - origin).as_vec3(), basis);
            }
        }
        // ---- gates
        for g in &self.gates {
            let far = (g.position - pos).truncate_y_len() > GATE_RANGE;
            let st: CrossState = self.sim.states[g.crossing];
            let (down_clip, secs) = sim::gate_clip(&st, self.sim.time());
            let flash_on = st.lights() && ((self.sim.time() / FLASH_S) as i64) % 2 == 0;
            let local = (g.position - origin).as_vec3();
            let place = |renderer: &mut Renderer, i: Option<usize>, show: bool| {
                if let Some(i) = i {
                    if show && !far {
                        renderer.set_mover_in(SET, i, local, g.basis);
                    } else {
                        renderer.hide_mover_in(SET, i);
                    }
                }
            };
            place(renderer, g.stat, true);
            for h in 0..2 {
                let on = st.lights() && (h == 0) == flash_on;
                place(renderer, g.lamp[h], !on);
                place(renderer, g.lit[h], on);
            }
            let frame = ((secs / sim::GATE_ANIM_S) * (GATE_FRAMES - 1) as f64).round() as usize;
            for (k, &i) in g.down.iter().enumerate() {
                place(renderer, Some(i), down_clip && k == frame.min(g.down.len() - 1));
            }
            for (k, &i) in g.up.iter().enumerate() {
                place(renderer, Some(i), !down_clip && k == frame.min(g.up.len() - 1));
            }
        }
        self.pictures_due();
    }

    /// The crossing a picture looks at: the first on the way of the train alive.
    fn focus_crossing(&self) -> Option<usize> {
        self.sim.trains.first().and_then(|t| self.sim.crossing_ahead(t))
    }

    fn camera_for(&self, ci: usize) -> Option<Camera> {
        let (pos, dir) = self.sim.crossing_axis(ci)?;
        let perp = DVec3::new(-dir.z, 0.0, dir.x).normalize_or_zero();
        let eye = pos + perp * 26.0 + DVec3::new(0.0, 3.2, 0.0) - dir * 4.0;
        let look = (pos + DVec3::new(0.0, 1.0, 0.0) - eye).normalize();
        Some(Camera { position: eye.to_array(), yaw: look.x.atan2(-look.z).to_degrees(), pitch: (-look.y).atan2(look.x.hypot(look.z)).to_degrees(), fov_y: 55.0, near: 0.1, roll: 0.0 })
    }

    /// Takes the five pictures of a train passing a crossing, as their moments come.
    fn pictures_due(&mut self) {
        if !self.shots || !self.pending.is_empty() || self.held_frames > 0 {
            return;
        }
        let Some(ci) = self.focus.or_else(|| {
            let f = self.focus_crossing();
            if f.is_some() {
                println!("trains: pictures look at crossing {:016x}", self.sim.map().crossings[f.unwrap()].item);
            }
            f
        }) else { return };
        self.focus = Some(ci);
        let st = self.sim.states[ci];
        let now = self.sim.time();
        let front_rear = self.sim.trains.iter().find_map(|t| self.sim.approach(t, ci));
        let want = match (self.stage, st.gate) {
            (0, GateState::Green) if self.clock > 2.5 && front_rear.is_some_and(|a| a.front > 560.0) => Some("train-1-gates-up.png"),
            (1, GateState::Red) if now - st.since > sim::GATE_ANIM_S + 0.5 && front_rear.is_some_and(|a| a.front > 40.0) => Some("train-2-gates-down.png"),
            (2, GateState::Red) if front_rear.is_some_and(|a| a.front < -10.0 && a.rear > 30.0) => Some("train-3-train-on-crossing.png"),
            (3, GateState::OrangeToGreen) if now - st.since > 3.0 => Some("train-4-gates-rising.png"),
            (4, GateState::Green) if now - st.since > 0.0 && front_rear.is_none_or(|a| a.rear < -60.0) => Some("train-5-gates-up-again.png"),
            _ => None,
        };
        if let (Some(name), Some(cam)) = (want, self.camera_for(ci)) {
            self.pending.push_back((cam, name));
            self.stage += 1;
            println!("trains: picture {name} (t {:.1} s, {:?})", now, st.gate);
        }
    }

    pub(super) fn camera(&mut self) -> Option<Camera> {
        let (cam, _) = self.pending.front()?;
        self.held_frames += 1;
        Some(*cam)
    }

    pub(super) fn shot_due(&mut self) -> Option<&'static str> {
        if self.held_frames < 3 {
            return None;
        }
        self.held_frames = 0;
        self.pictures += 1;
        self.pending.pop_front().map(|(_, name)| name)
    }

    /// End of the run: numbers and the checks of a forced run.
    pub(super) fn summary(&mut self, renderer: &mut Renderer, failures: &mut Vec<String>) {
        renderer.remove_movers_in(SET);
        let s = self.sim.stats;
        println!(
            "trains: spawned {} (attempts {}, no point found {}), taken out: far {}, way ended {}, stuck {}; most alive {}; stops served {}; crossings closed {}; pictures {}; {} instances",
            s.spawned, s.attempts, s.attempts_failed, s.despawned_far, s.despawned_end, s.despawned_stuck, s.max_alive, s.stops_served, s.crossings_closed, self.pictures, self.instances
        );
        for t in &self.sim.trains {
            println!("trains: train {} {}", t.id, self.sim.describe_path(t));
        }
        for l in &self.log {
            println!("trains: crossing log: {l}");
        }
        if self.forced.is_some() {
            if s.spawned == 0 {
                failures.push("trains: the forced train did not spawn".into());
            }
            if self.shots && self.stage < 5 {
                failures.push(format!("trains: pictures taken {} of 5 (the gates did not run through all their states)", self.stage));
            }
        }
        let _ = (&self.notes, self.passed);
    }
}

trait GroundLen {
    fn truncate_y_len(self) -> f64;
}
impl GroundLen for DVec3 {
    fn truncate_y_len(self) -> f64 {
        self.x.hypot(self.z)
    }
}
