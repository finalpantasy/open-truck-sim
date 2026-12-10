//! The cab's moving parts in the interior view: gauge needles, indicator
//! lamps, sticks, the steering column. `docs/truck-model.md`, section "Cab
//! instruments", lists what drives what.
//!
//! The interior unit names an `animated_model` (a skinned model: one skeleton,
//! every vertex bound to bones) and one `.pma` clip per instrument (SCS
//! modding wiki, "Documentation/Engine/Units/accessory_interior_data"; model
//! and clip layouts from ConverterPIX, see `wts_formats::model::Bone` and
//! `wts_formats::anim`). A gauge clip sweeps its needle from the dial's lowest
//! value (first frame) to its highest (last frame); `<clip>_min` and
//! `<clip>_max` in the unit give those two values. A lamp or switch clip has
//! its off pose first and its on pose last.
//!
//! How it is drawn: the renderer has no skinning stage, and it does not need
//! one here. 98% of the vertices hang on a single bone, so the model is cut
//! into one rigid mesh per bone (a triangle goes with the bone that weighs
//! most on its first vertex) and each mesh is an instance of the truck's
//! moving object whose pose is rewritten every frame: bone pose now times the
//! inverse of the bone's bind pose. Nothing is allocated per frame.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{Context, Result};
use glam::{Affine3A, Mat3, Mat4, Quat, Vec3};
use wts_cook::blob::{path_hash, resolve_material};
use wts_cook::mesh::{MeshInput, PieceExtra, Vertex, cook_mesh_ex};
use wts_drive::TruckState;
use wts_formats::anim::Clip;
use wts_formats::model::Model;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_render::{Renderer, SharedChunk, SharedMesh};

use super::truck_model::{Finished, Materials};

/// What moves a clip.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    /// Road speed, km/h.
    Speed,
    /// Engine speed, rpm.
    Rpm,
    /// Brake pedal times the gauge's top value (the sim has no brake circuit pressure).
    BrakePedal,
    /// Parking brake on.
    Parking,
    /// Light switch (key L: parking lights and low beam).
    Lights,
    /// Windshield wiper sweep phase (0 parked .. 0.5 outer .. 1 parked).
    Wiper,
    /// Wiper stalk position (0 off .. 1 fast).
    WiperStick,
    /// A fixed value in the gauge's own unit: the sim has no such quantity yet.
    Fixed(f32),
}

/// Clip key in the interior unit and its source. Values for [`Source::Fixed`] are
/// placeholders in the unit the clip's `_min` / `_max` use (bar, degrees C, volts);
/// a clip with no `_min` / `_max` runs from 0 to 1.
const DRIVEN: &[(&str, Source)] = &[
    ("speedometer_anim", Source::Speed),
    ("tachometer_anim", Source::Rpm),
    ("brake_pressure_anim", Source::BrakePedal),
    ("button_parking_brake", Source::Parking),
    ("parking_stick_anim", Source::Parking),
    ("lights_anim", Source::Lights),
    ("wiper_anim", Source::Wiper),
    ("wiper_stick_anim", Source::WiperStick),
    // Placeholders, stated in docs/truck-model.md: a full tank, 8.3 bar (120 psi) of air,
    // a warm engine (85 C water, 95 C oil, 3.1 bar oil), 14 V, a 60 C differential.
    ("fuel_anim", Source::Fixed(1.0)),
    ("ad_blue_anim", Source::Fixed(1.0)),
    ("air_pressure_anim", Source::Fixed(8.3)),
    ("water_temp_anim", Source::Fixed(85.0)),
    ("oil_temp_anim", Source::Fixed(95.0)),
    ("oil_pressure_anim", Source::Fixed(3.1)),
    ("battery_anim", Source::Fixed(14.0)),
    ("diff_temp_anim", Source::Fixed(60.0)),
];

/// One clip ready to play: per track the skeleton bone and its keys, frame by frame.
struct Track {
    key: String,
    source: Option<Source>,
    /// The values at the first and the last frame.
    range: (f32, f32),
    /// A fixed position 0..1 for an undriven clip (`<clip>_default` in the unit), else 0.
    rest: f32,
    frames: usize,
    bones: Vec<usize>,
    /// `poses[frame * bones.len() + track]`: rotation, translation, scale.
    poses: Vec<(Quat, Vec3, Vec3)>,
}

/// The animated interior as the frame loop moves it.
pub(crate) struct Cab {
    /// The interior model's frame in the truck's.
    place: (Vec3, Mat3),
    bone_names: Vec<String>,
    parent: Vec<Option<usize>>,
    /// Each bone's bind pose relative to its parent, and the inverse of its bind pose in the model.
    bind_local: Vec<Affine3A>,
    bind_inverse: Vec<Affine3A>,
    /// Scratch, one per bone: pose relative to the parent, pose in the model.
    local: Vec<Affine3A>,
    world: Vec<Affine3A>,
    tracks: Vec<Track>,
    /// Instance number in the moving object and the bone it rides.
    parts: Vec<(usize, usize)>,
    /// The bone the steering wheel turns about (its own Y), if the model has it.
    steering: Option<usize>,
    /// `OTS_CAB_TEST`, for still pictures and checks; words separated by commas:
    /// `speed=60` and `rpm=1500` fix the two readings (mph, rpm), `view` keeps the camera in
    /// the seat, `shot=2.5` saves one picture at that second, `log` prints the readings each second,
    /// `cam=x:y:z:fov:pitch` puts the seat camera at that point of the interior model's frame
    /// (metres) with that vertical angle and pitch down (degrees), for close-ups of the dials,
    /// `parking` shows the parking brake as set.
    forced: (Option<f32>, Option<f32>),
    pub(super) test_view: bool,
    shot_at: Option<f64>,
    log: Option<f64>,
    /// With `log`: seconds spent in [`Cab::frame`] and calls since the last line.
    spent: (f64, u32),
    camera: Option<[f32; 5]>,
    parking: bool,
    /// `steer=0.5`: the wheel is drawn at that input (-1 to 1, 1 = full right) whatever the driver does.
    forced_steer: Option<f32>,
    wiper_phase: f32,
    wiper_stick: f32,
}

fn text(u: &Unit, key: &str) -> Option<String> {
    u.get(key).map(|v| v.split('#').next().unwrap_or("").trim().trim_matches('"').to_string()).filter(|v| !v.is_empty())
}

fn number(u: &Unit, key: &str) -> Option<f32> {
    text(u, key)?.parse().ok()
}

/// A stored bone matrix (row by row, translation in the last column) as a transform.
pub(super) fn affine(m: &[f32; 16]) -> Affine3A {
    Affine3A::from_mat4(Mat4::from_cols_array(m).transpose())
}

/// The geometry of one bone: pieces of the model cut down to the triangles that ride it.
#[derive(Default)]
pub(super) struct Cut {
    pub(super) material: u32,
    pub(super) positions: Vec<[f32; 3]>,
    pub(super) normals: Vec<[f32; 3]>,
    pub(super) uvs: Vec<[f32; 2]>,
    pub(super) colors: Vec<[u8; 4]>,
    pub(super) uv1: Vec<[f32; 2]>,
    pub(super) uv2: Vec<[f32; 2]>,
    pub(super) indices: Vec<u32>,
}

/// Cuts the model by bone. Returns bone -> pieces, and how many triangles had vertices on more than one bone.
pub(super) fn cut(model: &Model) -> (BTreeMap<usize, Vec<Cut>>, usize) {
    let mut out: BTreeMap<usize, Vec<Cut>> = BTreeMap::new();
    let mut shared = 0;
    for p in &model.pieces {
        let heaviest = |v: usize| -> usize {
            match (p.bone_index.get(v), p.bone_weight.get(v)) {
                (Some(i), Some(w)) => i[(0..4).max_by_key(|&k| w[k]).unwrap_or(0)] as usize,
                _ => 0,
            }
        };
        let mut at: HashMap<(usize, u32), u32> = HashMap::new();
        let mut piece_of: HashMap<usize, usize> = HashMap::new();
        for tri in p.indices.chunks_exact(3) {
            let bone = heaviest(tri[0] as usize);
            if tri.iter().any(|&v| heaviest(v as usize) != bone || p.bone_weight.get(v as usize).is_some_and(|w| !w.contains(&255))) {
                shared += 1;
            }
            let list = out.entry(bone).or_default();
            let slot = *piece_of.entry(bone).or_insert_with(|| {
                list.push(Cut { material: p.material as u32, ..Default::default() });
                list.len() - 1
            });
            let c = &mut list[slot];
            for &v in tri {
                let n = *at.entry((bone, v)).or_insert_with(|| {
                    let v = v as usize;
                    c.positions.push(p.positions[v]);
                    c.normals.push(p.normals[v]);
                    c.uvs.push(p.uvs[v]);
                    c.colors.extend(p.colors.get(v));
                    c.uv1.extend(p.uv1.get(v));
                    c.uv2.extend(p.uv2.get(v));
                    c.positions.len() as u32 - 1
                });
                c.indices.push(n);
            }
        }
    }
    (out, shared)
}

/// Reads the clips the unit names. Keys are every attribute whose value ends in `.pma`.
fn tracks(vfs: &Vfs, unit: &Unit, bones: usize, notes: &mut Vec<String>) -> Vec<Track> {
    let mut out = Vec::new();
    for (key, value) in &unit.attributes {
        let path = value.split('#').next().unwrap_or("").trim().trim_matches('"');
        if !path.ends_with(".pma") {
            continue;
        }
        let clip = match Clip::load(vfs, path) {
            Ok(c) if c.bones.iter().all(|&b| (b as usize) < bones) && c.frames() > 0 => c,
            Ok(_) => {
                notes.push(format!("{path}: clip does not fit the skeleton, left out"));
                continue;
            }
            Err(e) => {
                notes.push(format!("{path}: not read ({e:#})"));
                continue;
            }
        };
        let source = DRIVEN.iter().find(|(k, _)| k == key).map(|d| d.1);
        let range = (number(unit, &format!("{key}_min")).unwrap_or(0.0), number(unit, &format!("{key}_max")).unwrap_or(1.0));
        out.push(Track {
            key: key.clone(),
            source,
            range,
            rest: number(unit, &format!("{key}_default")).unwrap_or(0.0),
            frames: clip.frames(),
            bones: clip.bones.iter().map(|&b| b as usize).collect(),
            poses: clip.keys.iter().map(|k| (Quat::from_array(k.rotation).normalize(), Vec3::from_array(k.translation), Vec3::from_array(k.scale))).collect(),
        });
    }
    out
}

/// Reads the interior unit's animated model and its clips, cooks one mesh per
/// bone and adds them to the truck's chunk at `place` (the cabin's `interior`
/// locator). `None`, with a line saying why, when there is nothing to draw.
pub(super) fn load(vfs: &Vfs, jobs: &Jobs, unit: &Unit, place: Option<(Vec3, Quat)>, paint: Vec3, chunk: &mut SharedChunk) -> Option<Cab> {
    let pmd = text(unit, "animated_model")?;
    match build(vfs, jobs, unit, pmd.trim_start_matches('/'), place, paint, chunk) {
        Ok(cab) => Some(cab),
        Err(e) => {
            println!("cab: {pmd} not drawn ({e:#})");
            None
        }
    }
}

fn build(vfs: &Vfs, jobs: &Jobs, unit: &Unit, pmd: &str, place: Option<(Vec3, Quat)>, paint: Vec3, chunk: &mut SharedChunk) -> Result<Cab> {
    let (pos, rot) = place.context("no 'interior' locator")?;
    let model = Model::load(vfs, pmd)?;
    anyhow::ensure!(!model.bones.is_empty(), "the model has no skeleton");
    let mut notes = Vec::new();
    let tracks = tracks(vfs, unit, model.bones.len(), &mut notes);
    let (cuts, shared) = cut(&model);

    let look = model.look_index(wts_formats::token(&text(unit, "look").unwrap_or_default()));
    let abs = format!("/{pmd}");
    let mut mats = Materials::new(paint);
    mats.backlight_always = super::truck_model::backlight_always(unit);
    let mut meshes = Vec::new();
    // (bone, extras offset, [(submesh, material)]).
    let mut placed: Vec<(usize, u32, Vec<(u32, u32)>)> = Vec::new();
    let mut triangles = 0;
    for (&bone, list) in &cuts {
        let inputs: Vec<MeshInput<'_>> = list.iter().map(|c| MeshInput { material: c.material, part: 0, positions: &c.positions, normals: &c.normals, uvs: &c.uvs, indices: &c.indices }).collect();
        let extras: Vec<PieceExtra<'_>> = list.iter().map(|c| PieceExtra { colors: &c.colors, uv1: &c.uv1, uv2: &c.uv2 }).collect();
        let mut mesh = cook_mesh_ex(&inputs, &extras);
        // Vertex extras after the vertices, as `truck_model::cook` lays them out.
        let mut extra_offset = 0;
        if !mesh.vertices.is_empty() && mesh.extras.len() == mesh.vertices.len() {
            extra_offset = mesh.vertices.len() as u32;
            let e = std::mem::take(&mut mesh.extras);
            mesh.vertices.extend(e.iter().map(|x| Vertex { pos: [f32::from_bits(u32::from_le_bytes(x.color)), x.uv1[0], x.uv1[1]], normal: x.uv2[0].to_bits(), uv: [x.uv2[1], f32::from_bits(x.spare)] }));
        }
        let mut draws = Vec::new();
        for (si, s) in mesh.submeshes.iter().enumerate() {
            if let Some(path) = model.desc.materials.get(look).and_then(|r| r.get(s.material as usize)).filter(|p| !p.is_empty()) {
                draws.push((si as u32, mats.index(vfs, &resolve_material(&abs, path))));
            }
        }
        triangles += list.iter().map(|c| c.indices.len() / 3).sum::<usize>();
        meshes.push(SharedMesh { key: path_hash(&format!("/play/cab/{pmd}#bone{bone}")), data: Arc::new(mesh) });
        placed.push((bone, extra_offset, draws));
    }
    let Finished { materials, textures, .. } = mats.finish(vfs, jobs, &mut notes);
    let (mesh_count, material_count) = (meshes.len(), materials.len());
    let mut own = SharedChunk::new(meshes, materials, placed.len(), placed.iter().map(|p| p.2.len()).sum());
    let basis = Mat3::from_quat(rot);
    let mut parts = Vec::new();
    for (mesh, (bone, extras, draws)) in placed.iter().enumerate() {
        let i = own.instance(pos.to_array(), basis.to_cols_array_2d());
        for &(submesh, material) in draws {
            own.draw_extras(mesh as u32, submesh, i, material, *extras);
        }
        parts.push((i as usize, *bone));
    }
    let first = chunk.append(own) as usize;
    parts.iter_mut().for_each(|p| p.0 += first);

    let (mut forced, mut test_view, mut shot_at, mut log, mut camera) = ((None, None), false, None, None, None);
    let mut parking = false;
    let mut forced_steer = None;
    if let Ok(v) = std::env::var("OTS_CAB_TEST") {
        for word in v.split(',') {
            let (k, x) = word.split_once('=').unwrap_or((word, ""));
            match (k.trim(), x.trim().parse::<f32>().ok()) {
                ("speed", x) => forced.0 = x,
                ("rpm", x) => forced.1 = x,
                ("shot", x) => shot_at = x.map(f64::from),
                ("view", _) => test_view = true,
                ("log", _) => log = Some(0.0),
                ("parking", _) => parking = true,
                ("steer", x) => forced_steer = x,
                ("cam", _) => {
                    let v: Vec<f32> = x.split(':').filter_map(|n| n.trim().parse().ok()).collect();
                    camera = <[f32; 5]>::try_from(v).ok();
                }
                _ => {}
            }
        }
    }
    let bind_local: Vec<Affine3A> = model.bones.iter().map(|b| Affine3A::from_scale_rotation_translation(Vec3::from_array(b.scale) * b.sign, Quat::from_array(b.rotation).normalize(), Vec3::from_array(b.translation))).collect();
    let driven = tracks.iter().filter(|t| t.source.is_some()).count();
    println!(
        "cab: {pmd}: {} bones, {mesh_count} bone meshes, {triangles} triangles ({shared} with vertices on more than one bone), {material_count} materials, {textures} textures; {} clips, {driven} driven",
        model.bones.len(),
        tracks.len()
    );
    for n in &notes {
        println!("cab: {n}");
    }
    Ok(Cab {
        place: (pos, basis),
        bone_names: model.bones.iter().map(|b| b.name.clone()).collect(),
        parent: model.bones.iter().map(|b| b.parent).collect(),
        bind_inverse: model.bones.iter().map(|b| affine(&b.matrix_inverse)).collect(),
        local: bind_local.clone(),
        world: bind_local.clone(),
        bind_local,
        steering: model.bones.iter().position(|b| b.name == "steering_w"),
        tracks,
        parts,
        forced,
        test_view,
        shot_at,
        log,
        spent: (0.0, 0),
        camera,
        parking,
        forced_steer,
        wiper_phase: 0.0,
        wiper_stick: 0.0,
    })
}

impl Cab {
    pub(super) fn set_wipers(&mut self, phase: f32, stick: f32) {
        self.wiper_phase = phase;
        self.wiper_stick = stick;
    }

    pub(super) fn bone_index(&self, name: &str) -> Option<usize> {
        self.bone_names.iter().position(|n| n == name)
    }

    pub(super) fn bone_truck_pose(&self, bone: usize) -> (Vec3, Mat3) {
        let w = self.world[bone];
        (self.place.0 + self.place.1 * Vec3::from(w.translation), self.place.1 * Mat3::from(w.matrix3))
    }

    /// The test camera, if `OTS_CAB_TEST` names one: the eye in the truck's frame, the vertical angle and the pitch down.
    pub(super) fn test_camera(&self, eye: &mut Vec3, fov: &mut f32, pitch_down: &mut f32) {
        if let Some([x, y, z, f, p]) = self.camera {
            (*eye, *fov, *pitch_down) = (self.place.0 + self.place.1 * Vec3::new(x, y, z), f, p);
        }
    }

    /// Where along its clip (0 first frame, 1 last) each source puts a track.
    fn position(&self, t: &Track, state: &TruckState, lights: bool) -> f32 {
        let value = match t.source {
            None => return t.rest,
            Some(Source::Speed) => self.forced.0.map_or(state.speed.abs() * 3.6, |mph| mph * 1.609_344),
            Some(Source::Rpm) => self.forced.1.unwrap_or(state.rpm),
            Some(Source::BrakePedal) => t.range.0 + state.brake.clamp(0.0, 1.0) * (t.range.1 - t.range.0),
            Some(Source::Parking) => return f32::from(u8::from(self.parking || state.flags & 2 != 0)),
            Some(Source::Lights) => return f32::from(u8::from(lights)),
            Some(Source::Wiper) => return self.wiper_phase.clamp(0.0, 1.0),
            Some(Source::WiperStick) => return self.wiper_stick.clamp(0.0, 1.0),
            Some(Source::Fixed(v)) => v,
        };
        ((value - t.range.0) / (t.range.1 - t.range.0).max(1e-6)).clamp(0.0, 1.0)
    }

    /// Poses every bone for `state`. `steer` is the wheel input, -1 to 1.
    fn pose(&mut self, state: &TruckState, lights: bool) {
        self.local.copy_from_slice(&self.bind_local);
        for ti in 0..self.tracks.len() {
            let t = &self.tracks[ti];
            let at = self.position(t, state, lights) * (t.frames - 1) as f32;
            let a = (at as usize).min(t.frames.saturating_sub(2));
            let (b, f) = ((a + 1).min(t.frames - 1), at - a as f32);
            for (k, &bone) in t.bones.iter().enumerate() {
                let (p, q) = (t.poses[a * t.bones.len() + k], t.poses[b * t.bones.len() + k]);
                self.local[bone] = Affine3A::from_scale_rotation_translation(p.2.lerp(q.2, f), p.0.slerp(q.0, f), p.1.lerp(q.1, f));
            }
        }
        if let Some(s) = self.steering {
            // The wheel model rides this bone (`steering_wheel`). It turns about the bone's Y, which
            // points up the column at the driver: 900 degrees lock to lock (not read from the game yet).
            self.local[s] *= Affine3A::from_rotation_y(-self.forced_steer.unwrap_or(state.steer) * 7.854);
        }
        for i in 0..self.local.len() {
            self.world[i] = match self.parent[i] {
                Some(p) => self.world[p] * self.local[i],
                None => self.local[i],
            };
        }
    }

    /// Where the steering wheel model sits this frame, in the truck's frame: on the `steering_w`
    /// bone, after the column's tilt and reach clips and the turn of the wheel. The wheel model's
    /// disc lies across its own Y, as the bone's does; the interior model's `steering_w` locator
    /// has another frame (its Y points at the floor) and is not where the game hangs the wheel.
    /// Valid after [`Cab::frame`] ran with `seated`.
    pub(super) fn steering_wheel(&self) -> Option<(Vec3, Mat3)> {
        let w = self.world[self.steering?];
        Some((self.place.0 + self.place.1 * Vec3::from(w.translation), self.place.1 * Mat3::from(w.matrix3)))
    }

    /// Writes this frame's instances. Drawn from the driver's seat only. True when the
    /// test switch wants a picture of this frame.
    pub(super) fn frame(&mut self, r: &mut Renderer, state: &TruckState, lights: bool, seated: bool, time_s: f64) -> bool {
        wts_trace::span!("cab instruments");
        let _part = crate::spikes::Part::new("cab instruments");
        let t0 = self.log.map(|_| std::time::Instant::now());
        if seated {
            self.pose(state, lights);
        }
        if self.log.is_some_and(|next| time_s >= next) {
            self.log = Some(time_s.floor() + 1.0);
            println!("cab: update {:.1} us mean of {} frames", self.spent.0 * 1e6 / f64::from(self.spent.1.max(1)), self.spent.1);
            self.spent = (0.0, 0);
            let at = |key: &str| self.tracks.iter().find(|t| t.key == key).map_or(0.0, |t| self.position(t, state, lights));
            println!("cab: t {time_s:.2} s  {:.1} mph (needle at {:.3} of its sweep)  {:.0} rpm ({:.3})  brake {:.2}  parking {}  lights {}  seated {seated}", state.speed.abs() * 2.236_936, at("speedometer_anim"), state.rpm, at("tachometer_anim"), state.brake, state.flags & 2 != 0, lights);
        }
        let (pos, basis) = self.place;
        for &(instance, bone) in &self.parts {
            let skin = self.world[bone] * self.bind_inverse[bone];
            let m = if seated { basis * Mat3::from(skin.matrix3) } else { Mat3::ZERO };
            r.set_dynamic_instance(instance, (pos + basis * Vec3::from(skin.translation)).to_array(), m.to_cols_array_2d());
        }
        if let Some(t0) = t0 {
            self.spent = (self.spent.0 + t0.elapsed().as_secs_f64(), self.spent.1 + 1);
        }
        self.shot_at.take_if(|at| time_s >= *at).is_some()
    }
}

/// `ots probe cab [TRUCK] [INTERIOR]`: the skeleton and every clip of an interior
/// (the first interior file of the truck without the second argument).
pub(crate) fn probe(vfs: &Vfs, args: &[String]) -> Result<()> {
    let truck = args.first().map_or("kenworth.w900", String::as_str);
    let dir = format!("def/vehicle/truck/{truck}/interior");
    let file = match args.get(1) {
        Some(f) => f.clone(),
        None => vfs.list(&dir).0.into_iter().find(|f| f.ends_with(".sii")).with_context(|| format!("{dir}: no interior"))?,
    };
    let unit = wts_formats::defs::units(vfs, &format!("{dir}/{file}")).into_iter().find(|u| u.kind == "accessory_interior_data").with_context(|| format!("{dir}/{file}: no accessory_interior_data"))?;
    let pmd = text(&unit, "animated_model").context("no animated_model")?;
    let model = Model::load(vfs, pmd.trim_start_matches('/'))?;
    let (cuts, shared) = cut(&model);
    println!("{pmd}: {} bones, {shared} triangles with vertices on more than one bone", model.bones.len());
    for (i, b) in model.bones.iter().enumerate() {
        let m = affine(&b.matrix);
        let t = cuts.get(&i).map_or(0, |l| l.iter().map(|c| c.indices.len() / 3).sum::<usize>());
        println!("  bone {i:2} {:<12} parent {:<10} at {:7.3} {:7.3} {:7.3}  y axis {:6.3} {:6.3} {:6.3}  {t} triangles", b.name, b.parent.map_or("-", |p| model.bones[p].name.as_str()), m.translation.x, m.translation.y, m.translation.z, m.matrix3.y_axis.x, m.matrix3.y_axis.y, m.matrix3.y_axis.z);
    }
    let mut notes = Vec::new();
    for t in tracks(vfs, &unit, model.bones.len(), &mut notes) {
        println!("  clip {:<28} {} frames, values {} .. {}, rest {}, source {:?}", t.key, t.frames, t.range.0, t.range.1, t.rest, t.source);
        for (k, &bone) in t.bones.iter().enumerate() {
            let b = &model.bones[bone];
            let bind = (Quat::from_array(b.rotation).normalize(), Vec3::from_array(b.translation));
            let (first, last) = (t.poses[k], t.poses[(t.frames - 1) * t.bones.len() + k]);
            let mut sweep = 0.0;
            for f in 1..t.frames {
                sweep += t.poses[(f - 1) * t.bones.len() + k].0.angle_between(t.poses[f * t.bones.len() + k].0).to_degrees();
            }
            let (axis, _) = (last.0 * first.0.inverse()).to_axis_angle();
            println!(
                "    {:<12} first frame: {:5.1} deg and {:.4} m from bind (y {:+.3}), scale {:.2}; last: {:5.1} deg, {:.4} m, scale {:.2}; sweep {:.1} deg, axis in parent {:.2} {:.2} {:.2}",
                b.name,
                first.0.angle_between(bind.0).to_degrees(),
                (first.1 - bind.1).length(),
                first.1.y - bind.1.y,
                first.2.max_element(),
                last.0.angle_between(bind.0).to_degrees(),
                (last.1 - bind.1).length(),
                last.2.max_element(),
                sweep,
                axis.x,
                axis.y,
                axis.z
            );
        }
    }
    notes.iter().for_each(|n| println!("  {n}"));
    Ok(())
}
