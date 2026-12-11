//! The game's own truck for `ots play`, put together from the definition
//! files of the player's install at start-up. `docs/truck-model.md` lists
//! what is read, what is drawn and what is still missing.
//!
//! How a truck is assembled (SCS modding wiki, "Documentation/Engine/Units":
//! `accessory_truck_data`, `accessory_chassis_data`, `accessory_cabin_data`,
//! `accessory_interior_data`, `accessory_addon_data`, `accessory_wheel_data`,
//! `accessory_rim_data`; model and locator layout from ConverterPIX, see
//! `wts_formats::locator`):
//! - a truck is a set of accessory units, one per slot. The slot of a unit
//!   is its folder (`chassis`, `cabin`, `interior`, `accessory/<type>`,
//!   `f_tire` ...). The set starts from the chosen chassis and follows every
//!   unit's `defaults[]`; the truck's own `defaults[]` and `fallback[]` fill
//!   the slots still empty;
//! - chassis and cabin models are in the truck's frame. Every other model is
//!   authored around the locator named after its slot on a model already
//!   placed (chassis, cabin, interior or another accessory);
//! - wheel models (tire, disc, hub, nuts) sit at the chassis' `wheel_f_*` and
//!   `wheel_r_*` locators and carry a `left` and a `right` variant;
//! - an addon has an `exterior_model` (seen from outside) and may have an
//!   `interior_model` (seen from the driver's seat). The interior unit has
//!   `model` (driver's seat; its origin is the driver's head) and
//!   `ext_model` (the cab's inside as seen through the windows).
//!
//! The truck's models are not in the map cook (it follows `def/world` only),
//! so they are cooked here, in memory, on the job system, with the same
//! functions the cooker uses. Nothing is written to the cook cache.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use glam::{Mat3, Quat, Vec3};
use wts_cook::blob::{path_hash, resolve_material};
use wts_cook::mesh::{MeshInput, PieceExtra, Vertex, cook_mesh_ex};
use wts_cook::{CookedMesh, CookedTexture};
use wts_drive::TruckSpec;
use wts_formats::defs::units;
use wts_formats::locator::{self, Locator};
use wts_formats::material::Material;
use wts_formats::model::Model;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_render::gpu_types::{ENV_FLIP, ENV_NOFRESNEL, ENV_ON, ENV_SCHLICK, ENV_SOFT, ENV_VEHICLE, ENV_WEIGHT, FX_DIF, FX_GLASS, FX_LAMP, FX_OCLU, FX_PAINT, pack_env};
use wts_render::scene::{effect_kind, material_info};
use wts_render::{SharedChunk, SharedMaterial, SharedMesh, SharedShading, SharedTexture};

use super::{TruckDraw, WheelDraw};

/// When a part is drawn.
#[derive(Clone, Copy, PartialEq, Debug)]
enum When {
    Always,
    /// Chase view only.
    Outside,
    /// Driver's seat only.
    Inside,
}

/// Where a part goes.
#[derive(Clone, PartialEq, Debug)]
enum Place {
    /// The truck's frame.
    Truck,
    /// The locator of this name on a model placed earlier.
    Locator(String),
    /// Every wheel of the front (true) or rear axles.
    Wheels(bool),
}

struct Part {
    /// The definition file it comes from.
    source: String,
    pmd: String,
    variant: String,
    look: String,
    place: Place,
    when: When,
    /// A5 (cameras-complete 4.1b): the vehicle's own models (chassis, cabin, interior units), not accessories.
    own: bool,
}

/// A model cooked for drawing, with what placing it needs.
pub(super) struct Cooked {
    pub(super) mesh: Arc<CookedMesh>,
    pub(super) looks: Vec<u64>,
    pub(super) variants: Vec<u64>,
    pub(super) visible: Vec<Vec<bool>>,
    /// `materials[look][slot]`, absolute paths.
    pub(super) materials: Vec<Vec<String>>,
    pub(super) locators: Vec<Locator>,
    pub(super) triangles: usize,
    /// Material slots whose normal map is on the third UV set (nmap_uv.rs).
    pub(super) third: Vec<usize>,
    /// Vertices of the mesh when its extras follow them, else 0.
    pub(super) extras: u32,
}

pub(super) fn cook(vfs: &Vfs, pmd: &str) -> Result<Cooked> {
    cook_nmap(vfs, pmd, None)
}

/// [`cook`], moving a late normal-map UV set (nmap_uv.rs): `Some(true)` when the paint mask is on the alternate set.
pub(super) fn cook_nmap(vfs: &Vfs, pmd: &str, nmap: Option<bool>) -> Result<Cooked> {
    let stem = pmd.trim_end_matches(".pmd");
    let pmg = vfs.read(&format!("{stem}.pmg")).with_context(|| format!("{stem}.pmg"))?;
    let mut model = Model::parse(pmd, &vfs.read(pmd).with_context(|| pmd.to_string())?, &pmg)?;
    let third = nmap.map_or(Vec::new(), |into_uv1| super::nmap_uv::reroute(&mut model, into_uv1));
    let inputs: Vec<MeshInput<'_>> = model.pieces.iter().map(|p| MeshInput { material: p.material as u32, part: p.part as u32, positions: &p.positions, normals: &p.normals, uvs: &p.uvs, indices: &p.indices }).collect();
    let extras: Vec<PieceExtra<'_>> = model.pieces.iter().map(|p| PieceExtra { colors: &p.colors, uv1: &p.uv1, uv2: &p.uv2 }).collect();
    let mut mesh = cook_mesh_ex(&inputs, &extras);
    // The vertex extras (colour, UV sets 1 and 2) go after the vertices in the same array,
    // word for word, the way `wts_render::scene::assemble` lays out a world mesh; the draws
    // then carry the vertex count as the extras offset (`SharedChunk::draw_extras`).
    let mut extra_offset = 0;
    if !mesh.vertices.is_empty() && mesh.extras.len() == mesh.vertices.len() {
        extra_offset = mesh.vertices.len() as u32;
        let e = std::mem::take(&mut mesh.extras);
        mesh.vertices.extend(e.iter().map(|x| Vertex { pos: [f32::from_bits(u32::from_le_bytes(x.color)), x.uv1[0], x.uv1[1]], normal: x.uv2[0].to_bits(), uv: [x.uv2[1], f32::from_bits(x.spare)] }));
    }
    let abs = format!("/{}", pmd.trim_start_matches('/'));
    Ok(Cooked {
        third,
        triangles: model.pieces.iter().map(|p| p.indices.len() / 3).sum(),
        extras: extra_offset,
        mesh: Arc::new(mesh),
        looks: model.desc.looks.clone(),
        variants: model.desc.variants.clone(),
        visible: model.desc.visible.clone(),
        materials: model.desc.materials.iter().map(|row| row.iter().map(|m| resolve_material(&abs, m)).collect()).collect(),
        locators: locator::parse(&pmg)?,
    })
}

/// A texture straight from the game files, stored the way the cooker stores it by default.
pub(super) fn texture(vfs: &Vfs, tobj: &str) -> Result<CookedTexture> {
    let t = vfs.texture(tobj, 16384)?;
    Ok(if !t.format.is_bc() && !t.rg16.is_empty() { wts_cook::texture::rg16_as_it_is(&t) } else { wts_cook::texture::as_it_is(&t) })
}

/// The slot of a definition file: its folder under the truck (the type folder
/// for `accessory/<type>/`), or under `def/vehicle` for shared parts.
fn slot_of(path: &str, base: &str) -> String {
    let p = path.trim_start_matches('/');
    let mut it = match p.strip_prefix(base) {
        Some(rest) => rest.trim_start_matches('/').split('/'),
        None => p.strip_prefix("def/vehicle/").unwrap_or(p).split('/'),
    };
    match it.next() {
        Some("accessory") => it.next().unwrap_or("accessory").to_string(),
        Some(first) => first.to_string(),
        None => String::new(),
    }
}

/// The interior's dash backlight slot colours (`dashboard_color[]`), read by `play.rs` each frame.
pub(super) static DASH_COLORS: std::sync::Mutex<[[f32; 4]; 8]> = std::sync::Mutex::new([[1.0, 1.0, 1.0, 0.0]; 8]);

pub(super) fn triple(text: &str) -> Option<Vec3> {
    let mut it = text.trim().trim_start_matches('(').trim_end_matches(')').split(',').map(|v| v.trim().parse::<f32>());
    Some(Vec3::new(it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?))
}

/// The accessory set: slot -> (definition file, unit), in the order taken.
struct Set {
    base: String,
    order: Vec<String>,
    units: HashMap<String, (String, Unit)>,
}

impl Set {
    fn take(&mut self, vfs: &Vfs, path: &str, depth: u32) {
        let path = path.trim_start_matches('/');
        let slot = slot_of(path, &self.base);
        if slot.is_empty() || self.units.contains_key(&slot) || (depth > 16 && depth != 99) {
            return;
        }
        let Some(unit) = units(vfs, path).into_iter().find(|u| u.kind.starts_with("accessory_")) else { return };
        let defaults: Vec<String> = unit.all("defaults").map(str::to_string).collect();
        self.order.push(slot.clone());
        self.units.insert(slot, (path.to_string(), unit));
        if depth == 99 {
            return; // a preset's unit: its defaults are followed once every preset slot is filled
        }
        for d in &defaults {
            self.take(vfs, d, depth + 1);
        }
    }
}

pub(super) fn frame(l: &Locator) -> (Vec3, Quat) {
    (Vec3::from_array(l.position), Quat::from_array(l.rotation).normalize())
}

/// One model at one place: the chunk instance and its draws.
struct Placed {
    mesh: u32,
    /// The mesh's extras offset (`Cooked::extras`).
    pub(super) extras: u32,
    pos: Vec3,
    rot: Quat,
    when: When,
    /// (submesh, material index).
    draws: Vec<(u32, u32)>,
    /// A wheel: the wheel's number in `wts-drive`'s order.
    wheel: Option<usize>,
    /// The cab's steering wheel.
    steering: bool,
}

/// What a caller fixes ahead of the truck's own defaults (teaser.rs).
#[derive(Default)]
pub(super) struct Extra {
    /// The files come from another game than the world.
    pub foreign: bool,
    /// Definition files taken before the chassis and the truck's defaults: a dealer or desktop preset.
    pub first: Vec<String>,
    /// The paint colour, in place of the paint job's `base_color`.
    pub paint: Option<Vec3>,
}

/// Reads and cooks the truck `spec` was loaded from. `chassis` is the chosen
/// chassis file stem (the truck's fallback chassis when `None`).
pub(super) fn load(vfs: &Vfs, jobs: &Jobs, spec: &TruckSpec, chassis: Option<&str>, rest_compression: &[f32], extra: &Extra) -> Result<TruckDraw> {
    let t0 = Instant::now();
    let base = format!("def/vehicle/truck/{}", spec.truck);
    let data = units(vfs, &format!("{base}/data.sii")).into_iter().find(|u| u.kind == "accessory_truck_data").with_context(|| format!("{base}/data.sii: no accessory_truck_data"))?;
    let fallback = |slot: &str| data.all("fallback").filter_map(|f| f.split_once('|')).find(|(s, _)| *s == slot).map(|(_, file)| file.to_string());
    let mut set = Set { base: base.clone(), order: Vec::new(), units: HashMap::new() };
    // A preset fills its slots before any of its units' own defaults are followed.
    // ETS2 trucks list required slots (cabin, interior...) with no defaults: with no preset chosen, the
    // game's own showroom truck (`def/vehicle/truck_desktop/<truck>.sii`, docs/teaser.md) fills them.
    let auto_first: Vec<String> = if extra.first.is_empty() && data.all("defaults").all(|d| !d.contains("/cabin/")) {
        let file = format!("def/vehicle/truck_desktop/{}.sii", spec.truck.replace('.', "_"));
        units(vfs, &file).iter().filter_map(|u| u.get("data_path")).map(|p| p.trim().trim_matches('"').trim_start_matches('/').to_string()).filter(|p| !p.ends_with("/data.sii")).collect()
    } else {
        Vec::new()
    };
    let firsts: &[String] = if extra.first.is_empty() { &auto_first } else { &extra.first };
    for first in firsts {
        set.take(vfs, first, 99);
    }
    for first in firsts {
        let slot = slot_of(first, &base);
        let defaults: Vec<String> = set.units.get(&slot).map_or_else(Vec::new, |(_, u)| u.all("defaults").map(str::to_string).collect());
        for d in &defaults {
            set.take(vfs, d, 1);
        }
    }
    let chassis_file = match chassis {
        Some(c) => format!("{c}.sii"),
        None => fallback("chassis").context("no chassis chosen and no fallback chassis")?,
    };
    set.take(vfs, &format!("{base}/chassis/{chassis_file}"), 0);
    for d in data.all("defaults") {
        set.take(vfs, d, 0);
    }
    for (slot, file) in data.all("fallback").filter_map(|f| f.split_once('|')) {
        // Wheel parts are shared by every truck; the rest is the truck's own.
        let shared = format!("def/vehicle/{slot}/{file}");
        let path = if vfs.contains(&shared) { shared } else { format!("{base}/{slot}/{file}") };
        set.take(vfs, &path, 0);
    }

    // ---- the parts of the set
    let mut parts: Vec<Part> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut paint = Vec3::ONE;
    let mut paint_mask = None;
    let mut flip = super::paint_job::FlipFields::default();
    let mut head = None;
    for slot in &set.order {
        let (source, u) = &set.units[slot];
        let key = |k: &str, d: &str| u.get(k).map_or(d, str::trim).trim_matches('"').to_string();
        let mut add = |model_key: &str, variant: String, look: String, place: Place, when: When| {
            if let Some(m) = u.get(model_key).map(|m| m.trim().trim_matches('"').trim_start_matches('/').to_string()).filter(|m| !m.is_empty()) {
                parts.push(Part { source: source.clone(), pmd: m, variant, look, place, when, own: matches!(u.kind.as_str(), "accessory_chassis_data" | "accessory_cabin_data" | "accessory_interior_data") });
            }
        };
        let (variant, look) = (key("variant", "default"), key("look", "default"));
        match (u.kind.as_str(), slot.as_str()) {
            ("accessory_chassis_data", _) => add(if u.get("model").is_some() { "model" } else { "detail_model" }, variant, look, Place::Truck, When::Always), // ETS2 names it `detail_model`
            ("accessory_cabin_data", _) => {
                add(if u.get("model").is_some() { "model" } else { "detail_model" }, variant, look, Place::Truck, When::Outside);
                if u.get("windows_model").is_some() {
                    notes.push(format!("{source}: windows_model not drawn (animated)"));
                }
            }
            ("accessory_interior_data", _) => {
                add("model", variant.clone(), look.clone(), Place::Locator("interior".into()), When::Inside);
                add("ext_model", key("ext_variant", &variant), key("ext_look", &look), Place::Locator("ext_interior".into()), When::Outside);
                head = Some(source.clone());
            }
            ("accessory_paint_job_data", _) => {
                if let Some(c) = u.get("base_color").and_then(triple) {
                    paint = c;
                }
                paint_mask = super::paint_job::PaintMask::read(u);
                flip = super::paint_job::FlipFields::read(u);
                if let Some(m) = &paint_mask {
                    notes.push(format!("{source}: paint mask {}", m.tag()));
                }
            }
            ("accessory_wheel_data" | "accessory_rim_data", s) if s.starts_with("f_") || s.starts_with("r_") => add("model", String::new(), look, Place::Wheels(s.starts_with("f_")), When::Always),
            _ => {
                let (ext, int) = (u.get("exterior_model"), u.get("interior_model"));
                let place = Place::Locator(slot.clone());
                match (ext, int) {
                    (Some(e), Some(i)) if e == i => add("exterior_model", variant, look, place, When::Always),
                    _ => {
                        add("exterior_model", variant.clone(), look.clone(), place.clone(), When::Outside);
                        add("interior_model", variant, look, place, When::Inside);
                    }
                }
            }
        }
    }
    // Plates and dash screen hooks (plates.rs, dash.rs, docs/truck-model.md).
    if !extra.foreign {
        super::plates::add_parts(&mut |source, locator| parts.push(Part { source, pmd: "vehicle/truck/share/lp_proxy.pmd".into(), variant: "default".into(), look: "default".into(), place: Place::Locator(locator.into()), when: When::Always, own: false }));
        if let Some((_, u)) = set.units.get("interior")
            && let Some(p) = u.get("dashboard_path")
        {
            super::dash::note(p, u.get("dashboard_drawable_size"));
        }
        if let Some((_, u)) = set.units.get("interior") {
            // Dash backlight hook: `dashboard_color[]` fills slots 0..7, the rest white (docs/day-night.md).
            let mut c = [[1.0f32, 1.0, 1.0, 0.0]; 8];
            for (slot, v) in u.all("dashboard_color").take(8).enumerate() {
                if let Some(t) = triple(v) {
                    c[slot] = [t.x, t.y, t.z, 0.0];
                }
            }
            *DASH_COLORS.lock().unwrap() = c;
        }
        if let Some((_, u)) = set.units.get("interior")
            && let Some(p) = u.get("gps_path")
        {
            super::gps::note(p); // GPS screen hook (gps.rs)
        }
    }
    paint = extra.paint.unwrap_or(paint);
    if extra.paint.is_none() && extra.first.is_empty() {
        // Dealer paint hook (truck_paint.rs): the colour the game's dealer sells this chassis in.
        if let Some((file, c)) = super::truck_paint::dealer(vfs, &spec.truck, &chassis_file) {
            notes.push(format!("paint from the dealer's truck: {file}"));
            paint = c;
        }
    }
    if parts.is_empty() {
        bail!("{base}: no part with a model");
    }

    // Env `OTS_PAINT_JOB=<paint job file>`: dresses the truck in that paint job (a mask check without a save that has one).
    if let Ok(file) = std::env::var("OTS_PAINT_JOB") {
        if let Some(u) = units(vfs, file.trim().trim_start_matches('/')).into_iter().find(|u| u.kind == "accessory_paint_job_data") {
            paint = u.get("base_color").and_then(triple).unwrap_or(Vec3::ONE);
            paint_mask = super::paint_job::PaintMask::read(&u);
            flip = super::paint_job::FlipFields::read(&u);
            notes.push(format!("{file}: paint job from OTS_PAINT_JOB, base {paint:?}, mask {:?}", paint_mask.as_ref().map(|m| m.tag())));
        }
    }

    // ---- every model, cooked on the jobs
    let mut paths: Vec<String> = parts.iter().map(|p| p.pmd.clone()).collect();
    paths.sort();
    paths.dedup();
    let alt = paint_mask.as_ref().is_some_and(|m| m.alt_uv);
    let cooked: Vec<Result<Cooked>> = jobs.map(&paths, 1, &|p| cook_nmap(vfs, p, Some(alt)));
    let mut models: HashMap<&str, (u32, &Cooked)> = HashMap::new();
    let mut meshes = Vec::new();
    for (path, c) in paths.iter().zip(&cooked) {
        match c {
            Ok(c) => {
                models.insert(path, (meshes.len() as u32, c));
                meshes.push(SharedMesh { key: path_hash(&format!("/play/truck/{path}")), data: c.mesh.clone() });
            }
            Err(e) => notes.push(format!("{path}: not loaded ({e:#})")),
        }
    }
    let t_models = t0.elapsed().as_secs_f64();

    // ---- materials: the world's reading of the file, plus the paint colour
    let mut mats = Materials::new(paint);
    mats.mask = paint_mask;
    mats.flip = flip;
    mats.foreign = extra.foreign;
    mats.backlight_always = set.units.get("interior").is_some_and(|(_, u)| backlight_always(u));
    // Materials whose pieces keep the normal-map UV on the third set (nmap_uv.rs).
    for c in cooked.iter().flatten() {
        mats.third.extend(c.materials.iter().flat_map(|row| c.third.iter().filter_map(|&s| row.get(s).cloned())));
    }
    let mut material = |path: &str| -> u32 { mats.index(vfs, path) };

    // ---- placing: chassis and cabin first, then whatever finds its locator
    let mut locators: HashMap<String, (Vec3, Quat)> = HashMap::new();
    let mut eye_order: Vec<(String, (Vec3, Quat))> = Vec::new(); // own models only, file order, visible parts (ICAM-2, A5) for the prefix-match eye lookup (interior_eye.rs)
    let mut placed: Vec<Placed> = Vec::new();
    let mut wheel_at: Vec<(Vec3, Quat)> = Vec::new();
    let mut cam_cabin: Vec<(usize, Vec3)> = Vec::new(); // chase camera hook (chase_cam.rs, N1)
    let mut lamp_parts = Vec::new(); // flares hook (crate::flares): the models that may carry lamps
    let mut waiting: Vec<&Part> = parts.iter().collect();
    let mut triangles = [0usize; 3];
    for pass in 0..4 {
        let mut next = Vec::new();
        for part in waiting {
            let Some(&(mesh, c)) = models.get(part.pmd.as_str()) else { continue };
            let draws_of = |variant: &str, material: &mut dyn FnMut(&str) -> u32| -> Vec<(u32, u32)> {
                let v = c.variants.iter().position(|&t| t == wts_formats::token(variant)).unwrap_or(0);
                let l = c.looks.iter().position(|&t| t == wts_formats::token(&part.look)).unwrap_or(0);
                let mut out = Vec::new();
                for (si, s) in c.mesh.submeshes.iter().enumerate() {
                    let shown = c.visible.get(v).and_then(|r| r.get(s.part as usize)).copied().unwrap_or(true);
                    if let (true, Some(path)) = (shown, c.materials.get(l).and_then(|r| r.get(s.material as usize)).filter(|p| !p.is_empty())) {
                        out.push((si as u32, material(path)));
                    }
                }
                out
            };
            let which = match part.when {
                When::Always => 0,
                When::Outside => 1,
                When::Inside => 2,
            };
            match &part.place {
                Place::Wheels(front) => {
                    if wheel_at.is_empty() {
                        // Not placed yet: the chassis comes first.
                        next.push(part);
                        continue;
                    }
                    let mut wheel = 0;
                    for a in &spec.axles {
                        for side in ["left", "right"] {
                            let (pos, rot) = wheel_at[wheel];
                            // Front wheel parts go on the axles the chassis names `wheel_f_*`.
                            let is_front = locators.iter().any(|(n, l)| n.starts_with("wheel_f_") && (l.0.z - a.z).abs() < 0.02);
                            if is_front == *front {
                                placed.push(Placed { mesh, extras: c.extras, pos, rot, when: When::Always, draws: draws_of(side, &mut material), wheel: Some(wheel), steering: false });
                                triangles[0] += c.triangles / 2;
                            }
                            wheel += 1;
                        }
                    }
                }
                place => {
                    let at = match place {
                        Place::Truck => Some((Vec3::ZERO, Quat::IDENTITY)),
                        // ETS2 cabs name some locators after the cab type (`mirror_s`, `doorhndl_s`, `f_logo_s`):
                        // once the exact name had its chance, a short suffix is accepted.
                        // A11: `interior` is one lookup (ICAM-1..3, interior_eye.rs) for the model placement, cab_anim and the eye.
                        Place::Locator(name) if name == "interior" => super::interior_eye::first_hit(&eye_order, "interior"),
                        // OPEN A11: for other names the suffix rule below is not in the spec; left as it was, not extended.
                        Place::Locator(name) => name.split('|').find_map(|n| locators.get(n).copied()).or_else(|| {
                            let mut close: Vec<&String> = locators.keys().filter(|k| pass >= 2 && k.strip_prefix(name.as_str()).and_then(|r| r.strip_prefix('_')).is_some_and(|r| !r.is_empty() && r.len() <= 3 && !r.contains('_'))).collect();
                            close.sort();
                            close.first().map(|k| locators[*k])
                        }),
                        Place::Wheels(_) => None,
                    };
                    let Some((mut pos, rot)) = at else {
                        next.push(part);
                        continue;
                    };
                    if part.source.starts_with("plate:") {
                        pos += rot * Vec3::new(0.0, 0.0, super::plates::lift()); // off the bracket behind it
                    }
                    for l in &c.locators {
                        let (lp, lr) = frame(l);
                        // cameras-complete ICAM-1, ICAM-2 (12-10 late correction of N1): a prefix match, so cam_cabin_a to _c count, and only in a part visible in the instance variant.
                        let shown_variant = c.variants.iter().position(|&t| t == wts_formats::token(&part.variant)).unwrap_or(0);
                        let visible_here = c.visible.get(shown_variant).and_then(|r| r.get(l.part)).copied().unwrap_or(true); // CAM-C2: the W900 day cab variant is unread, so no start height is chosen here
                        if visible_here && super::interior_eye::matches(&l.name, "cam_cabin") {
                            cam_cabin.push((parts.iter().position(|q| std::ptr::eq(q, part)).unwrap_or(usize::MAX), pos + rot * lp)); // chase camera hook: N1, accessory order
                        }
                        let shown = c.variants.iter().position(|&t| t == wts_formats::token(&part.variant)).unwrap_or(0);
                        if part.own && c.visible.get(shown).and_then(|r| r.get(l.part)).copied().unwrap_or(true) {
                            // OPEN A4: the cross-model group order (ICAM-3) is not known for our chassis/cabin/interior; placement order here.
                            eye_order.push((l.name.clone(), (pos + rot * lp, (rot * lr).normalize())));
                        }
                        locators.entry(l.name.clone()).or_insert((pos + rot * lp, (rot * lr).normalize()));
                        if matches!(place, Place::Locator(n) if n == "r_bumper") {
                            // The bumper carries its own rear plate locator; the chassis one sits inside it.
                            locators.entry(format!("r_bumper:{}", l.name)).or_insert((pos + rot * lp, (rot * lr).normalize()));
                        }
                    }
                    // ETS2 cabs number the seat spot (`interior1`, `interior2`) and call the wheel `swheel`.
                    for (plain, other) in [("steering_w", "swheel")] { // `interior1` is covered by the ICAM-1 prefix match (A11)
                        if !locators.contains_key(plain)
                            && let Some(&at) = locators.get(other)
                        {
                            locators.insert(plain.to_string(), at);
                        }
                    }
                    if *place == Place::Truck && wheel_at.is_empty() {
                        // The wheels, in the order `wts-drive` numbers them: axles front to back, left then right.
                        for a in &spec.axles {
                            for side in [-1.0f32, 1.0] {
                                let want = Vec3::new(side * a.half_track, a.y, a.z);
                                let rot = c.locators.iter().filter(|l| l.name.starts_with("wheel_")).map(frame).find(|(p, _)| (*p - want).length() < 0.05).map_or(Quat::IDENTITY, |f| f.1);
                                wheel_at.push((want, rot));
                            }
                        }
                    }
                    if part.when != When::Inside {
                        lamp_parts.push(crate::flares::LampPart { pmd: part.pmd.clone(), variant: part.variant.clone(), pos, rot, outside: part.when == When::Outside }); // flares hook
                    }
                    placed.push(Placed { mesh, extras: c.extras, pos, rot, when: part.when, draws: if part.source.starts_with("plate:") { draws_of(&part.variant, &mut |p| material(&format!("{p}#{}", part.source))) } else { draws_of(&part.variant, &mut material) }, wheel: None, steering: part.place == Place::Locator("steering_w".into()) && part.when == When::Inside });
                    triangles[which] += c.triangles;
                }
            }
        }
        waiting = next;
        if waiting.is_empty() || pass == 3 {
            break;
        }
    }
    for part in &waiting {
        let what = match &part.place {
            Place::Locator(n) => format!("no locator '{n}' on the placed models"),
            _ => "no place".into(),
        };
        notes.push(format!("{}: {} not drawn ({what})", part.source, part.pmd));
    }

    drop(material);
    let Finished { materials, textures: texture_count, texture_bytes, effects } = mats.finish(vfs, jobs, &mut notes);

    // Mirrors hook (mirrors.rs): the glass faces, for the mirror views.
    let cooked_meshes: Vec<&CookedMesh> = cooked.iter().flatten().map(|c| &*c.mesh).collect();
    let mirror_glass = super::mirrors::find(&cooked_meshes, &materials, &locators, placed.iter().filter(|p| p.wheel.is_none()).map(|p| (p.mesh, p.pos, p.rot, p.when == When::Inside, &p.draws[..])));

    // ---- the chunk
    let (mesh_count, material_count) = (meshes.len(), materials.len());
    let mut chunk = SharedChunk::new(meshes, materials, placed.len(), placed.iter().map(|p| p.draws.len()).sum());
    let mut out = TruckDraw { lamps: lamp_parts, chunk: None, wheels: Vec::new(), outside: Vec::new(), inside: Vec::new(), steering_wheel: None, cab: None, wipers: None, eye: Vec3::ZERO, fov: 0.0, pitch_down: 0.0, mirror_glass };
    for (n, a) in spec.axles.iter().enumerate() {
        for side in 0..2 {
            let (center, _) = wheel_at.get(n * 2 + side).copied().unwrap_or((Vec3::ZERO, Quat::IDENTITY));
            out.wheels.push(WheelDraw { parts: Vec::new(), center, steered: a.steered, rest: rest_compression.get(n * 2 + side).copied().unwrap_or(0.0) });
        }
    }
    let mut draws = 0;
    for p in &placed {
        let basis = Mat3::from_quat(p.rot);
        let i = chunk.instance(p.pos.to_array(), basis.to_cols_array_2d());
        for &(submesh, material) in &p.draws {
            let at = out.mirror_glass.instance(&mut chunk, i, material, p.when == When::Inside, p.pos, basis); // mirrors hook: the seat model's glass on its own instance
            draws += usize::from(chunk.draw_extras(p.mesh, submesh, at, material, p.extras));
        }
        match (p.wheel, p.when) {
            _ if p.steering => out.steering_wheel = Some((i as usize, p.pos, basis)),
            (Some(w), _) => out.wheels[w].parts.push((i as usize, basis)),
            (None, When::Outside) => out.outside.push((i as usize, p.pos, basis)),
            (None, When::Inside) => out.inside.push((i as usize, p.pos, basis)),
            (None, When::Always) => {}
        }
    }

    // Cab instruments hook (cab_anim.rs): the interior's animated model, cut by bone, in the same chunk.
    out.cab = set.units.get("interior").and_then(|(_, u)| super::cab_anim::load(vfs, jobs, u, super::interior_eye::first_hit(&eye_order, "interior").map(|h| (h.0, h.1)), paint, &mut chunk));
    // Wipers hook (wipers.rs): exterior wipers, cab wiper bones, and windshield droplet sim.
    let int_pair = set.units.get("interior");
    out.wipers = set.units.get("cabin").map(|(_, cabin_u)| {
        super::wipers::Wipers::load(vfs, jobs, cabin_u, int_pair.map(|(s, _)| s.as_str()), int_pair.map(|(_, u)| u), &locators, out.cab.as_ref(), paint, &mut chunk, &mut notes, false)
    });

    // ---- the driver's head: the interior model's origin, moved by the camera's head_offset
    let camera_name = data.get("interior_camera").map_or("", str::trim).to_string();
    let (mut offset, mut fov_h, mut pitch) = (Vec3::ZERO, 70.0f32, 0.0f32);
    let (files, _) = vfs.list("def/camera/units");
    let camera = files.iter().filter(|f| f.starts_with("interior")).flat_map(|f| units(vfs, &format!("def/camera/units/{f}"))).find(|u| u.name == camera_name);
    match &camera {
        Some(u) => {
            offset = u.get("head_offset").and_then(triple).unwrap_or(offset);
            fov_h = u.get("camera_fov").and_then(|v| v.trim().parse().ok()).unwrap_or(fov_h);
            pitch = u.get("mouse_up_down_default").and_then(|v| v.trim().parse().ok()).unwrap_or(pitch);
        }
        None => notes.push(format!("interior camera unit '{camera_name}' not found under def/camera/units: 70 degrees, no head offset")),
    }
    // ICAM-1..4 + B1/B2/B5: one prefix match over the vehicle's own models; a true miss gives a zero locator term (no fallback eye).
    let hit = super::interior_eye::first_hit(&eye_order, "interior");
    if hit.is_none() {
        notes.push(format!("no locator starting with 'interior' on the vehicle's own models ({}): stock result, the eye sits at the origin sum (locator term zero, head_offset only)", head.unwrap_or_default()));
    }
    // B6 (4.1): a plain vehicle-space sum, no locator rotation; the vehicle rotates it at use.
    // OPEN B6: the cab displacement, range shift and seat offset terms of 4.1 are added by the camera code, not here. OPEN B4: miss rotation not stated.
    out.eye = super::interior_eye::eye_sum(hit.map(|h| h.0), offset);
    // chase camera hook (chase_cam.rs): the pull-in sweep starts at the exact `cam_cabin` locator; a model without
    // one (the W900 has only cam_cabin_a/b/c) starts it at the vehicle origin, as stock does.
    let cab_point = super::chase_cam::pick_cab_point(&cam_cabin);
    println!("truck model: cam_cabin {cab_point:?}");
    super::chase_cam::set_cab_point(cab_point);
    // interior camera hook (interior_cam.rs): the unit's fov, mouse sensitivity and look limits
    {
        let num = |k: &str, d: f64| camera.as_ref().and_then(|u| u.get(k)).and_then(|v| v.trim().parse().ok()).unwrap_or(d);
        let d = super::interior_cam::Unit::default();
        super::interior_cam::set_unit(super::interior_cam::Unit {
            fov: f64::from(fov_h),
            mouse_sensitivity: num("mouse_sensitivity", d.mouse_sensitivity),
            right_limit: num("mouse_right_limit", d.right_limit),
            left_limit: num("mouse_left_limit", d.left_limit),
            up_limit: num("mouse_up_limit", d.up_limit),
            down_limit: num("mouse_down_limit", d.down_limit),
            pitch_default: f64::from(pitch),
        });
    }
    // `camera_fov` is taken as the horizontal angle of a 4:3 picture (the
    // chase camera's 70 matched the game at 55 vertical at the compare spot).
    out.fov = 2.0 * ((fov_h.to_radians() * 0.5).tan() * 0.75).atan().to_degrees();
    out.pitch_down = -pitch;
    if let Some(c) = &out.cab {
        c.test_camera(&mut out.eye, &mut out.fov, &mut out.pitch_down); // cab instruments hook: OTS_CAB_TEST close-up camera
    }

    if std::env::var_os("OTS_TRUCK_PARTS").is_some() {
        for p in &parts {
            println!("truck part: {} | {} | {} | {}", p.source, p.pmd, p.variant, p.look);
        }
    }
    println!(
        "truck model: {} parts of {} definition files, {mesh_count} models, {material_count} materials, {} textures ({:.0} MiB), {} instances, {draws} draws; triangles always {} / outside {} / inside {}; paint {:.2} {:.2} {:.2}; read and cooked in {:.2} s (models {t_models:.2} s)",
        parts.len(),
        set.order.len(),
        texture_count,
        texture_bytes as f64 / 1048576.0,
        placed.len(),
        triangles[0],
        triangles[1],
        triangles[2],
        paint.x,
        paint.y,
        paint.z,
        t0.elapsed().as_secs_f64(),
    );
    println!("truck model: driver's head at {:.3}, {:.3}, {:.3}; interior camera {:.1} degrees vertical, {:.1} down", out.eye.x, out.eye.y, out.eye.z, out.fov, out.pitch_down);
    println!("truck model: material effects: {}", effects.iter().map(|(e, n)| format!("{e} x{n}")).collect::<Vec<_>>().join(", "));
    for n in &notes {
        println!("truck model: {n}");
    }
    out.chunk = Some(chunk);
    Ok(out)
}

/// True when the interior's dashboard backlight does not wait for the light switch
/// (`backlight_with_lights: false` in the interior unit, usually through its `computers.sui`).
pub(super) fn backlight_always(interior: &Unit) -> bool {
    interior.get("backlight_with_lights").is_some_and(|v| v.trim() == "false")
}

/// The materials of a moving object (the truck, its trailer): the world's
/// reading of each file plus what paint, glass, reflections and lamps need.
pub(super) struct Materials {
    paint: Vec3,
    /// Material files whose normal map reads the third UV set (nmap_uv.rs).
    pub(super) third: std::collections::HashSet<String>,
    /// The paint job's mask sheet, when it has one (paint_job.rs).
    pub(super) mask: Option<super::paint_job::PaintMask>,
    /// The paint job's own flip colour and strength, replacing the material's (spec 8.1).
    pub(super) flip: super::paint_job::FlipFields,
    /// The cab's glowing materials are lit with the lights off too ([`backlight_always`]).
    pub(super) backlight_always: bool,
    /// The files come from another game than the world (teaser.rs): texture keys must not meet the world's.
    pub(super) foreign: bool,
    materials: Vec<SharedMaterial>,
    material_at: HashMap<String, u32>,
    texture_of: Vec<Option<String>>,
    /// The second layer of each material (`oclu`, lamp mask), a `.tobj` path.
    mask_of: Vec<Option<String>>,
    /// The normal map of each material (`tsnmap` family, `texture_nmap`), a `.tobj` path.
    nmap_of: Vec<Option<String>>,
    effects: BTreeMap<String, u32>,
}

/// What [`Materials::finish`] hands back.
pub(super) struct Finished {
    pub materials: Vec<SharedMaterial>,
    pub textures: usize,
    pub texture_bytes: usize,
    /// Effect name and how many materials use it.
    pub effects: BTreeMap<String, u32>,
}

impl Materials {
    /// `paint` is the paint job's `base_color`.
    pub(super) fn new(paint: Vec3) -> Materials {
        Materials { paint, third: Default::default(), mask: None, flip: Default::default(), backlight_always: false, foreign: false, materials: Vec::new(), material_at: HashMap::new(), texture_of: Vec::new(), mask_of: Vec::new(), nmap_of: Vec::new(), effects: BTreeMap::new() }
    }

    /// The number of the material file `path`, read on first use.
    pub(super) fn index(&mut self, vfs: &Vfs, path: &str) -> u32 {
        let (paint, backlight_always, foreign) = (self.paint, self.backlight_always, self.foreign);
        let Materials { materials, material_at, texture_of, mask_of, nmap_of, effects, .. } = self;
        if let Some(i) = material_at.get(path) {
            return *i;
        }
        // A license plate material carries its side after a `#` (plates.rs): same file, its own picture.
        let (file_path, plate) = path.split_once('#').map_or((path, None), |(p, s)| (p, s.strip_prefix("plate:")));
        let mut info = material_info(vfs, file_path);
        if let Some(side) = plate {
            info.texture = Some(format!("/play/plate/{side}.tobj"));
        }
        let file = Material::load(vfs, file_path).ok();
        let effect = file.as_ref().map_or_else(|| "(unreadable)".into(), |m| m.effect.clone());
        let has = |part: &str| effect.split('.').any(|p| p == part);
        let (glass, painted, lamp) = (has("glass"), has("truckpaint"), has("lamp"));
        // The dash computer and GPS screens bind a placeholder picture ("DASHBOARD", "GPS") that the
        // game paints its live UI over. Until that UI is drawn they are dark screens (docs/truck-model.md).
        let screen = info.texture.as_deref().is_some_and(|t| t.ends_with("/truck/share/dashboard.tobj") || t.ends_with("/truck/share/gps.tobj"));
        let dash = screen && !foreign && super::dash::enabled() && info.texture.as_deref().is_some_and(|t| t.ends_with("/truck/share/dashboard.tobj"));
        let gps = screen && !foreign && super::gps::enabled() && info.texture.as_deref().is_some_and(|t| t.ends_with("/truck/share/gps.tobj"));
        let tint = if dash || gps { [1.0; 3] } else if screen { [0.0; 3] } else if painted { (Vec3::from_array(info.tint) * paint).to_array() } else { info.tint };
        // What the effect needs beyond `dif.spec` (docs/materials.md sections 3.4, 4.7, 4.17,
        // 4.18 and 4.19; names and attributes from SCS Blender Tools `eut2/*/__init__.py`
        // and the SCS modding wiki's "Supported shaders" page).
        let attr = |keys: &[&str]| keys.iter().find_map(|k| file.as_ref().and_then(|m| m.attribute(k)));
        let three = |keys: &[&str], d: [f32; 3]| attr(keys).filter(|v| v.len() >= 3).map_or(d, |v| [v[0], v[1], v[2]]);
        let one = |keys: &[&str], d: f32| attr(keys).and_then(|v| v.first().copied()).unwrap_or(d);
        let (base_kind, slots) = effect_kind(&effect);
        let (kind, second) = if glass {
            (FX_GLASS, None)
        } else if painted {
            (FX_PAINT, None)
        } else if lamp {
            (FX_LAMP, Some("texture_mask"))
        } else if base_kind == FX_OCLU {
            (FX_OCLU, Some(slots[0]))
        } else {
            (FX_DIF, None)
        };
        let mut k = [0u32; 3];
        if glass || painted || effect.contains(".add.env") {
            // Vehicle parts see the vehicle environment; a material that names one of the game's blurred
            // reflection cubes (`fuzzy_reflection`, `soft_reflection`, `brushed_reflection` ...) sees it blurred.
            let mut flags = ENV_ON | ENV_VEHICLE;
            if file.as_ref().and_then(|m| m.texture("texture_reflection")).is_some_and(|t| ["fuzzy", "soft", "brushed", "blurr"].iter().any(|w| t.contains(w))) {
                flags |= ENV_SOFT;
            }
            if has("nofresnel") {
                flags |= ENV_NOFRESNEL;
            }
            if glass || painted {
                flags |= ENV_SCHLICK;
            }
            if painted || has("weight") {
                flags |= ENV_WEIGHT;
            }
            let mut env = three(&["env_factor"], [1.0; 3]);
            let mut fresnel = attr(&["fresnel"]).filter(|v| v.len() >= 2).map_or([0.2, 0.9], |v| [v[0], v[1]]);
            if glass {
                env = env.map(|e| e * 0.5);
                fresnel[0] = attr(&["fresnel"]).and_then(|v| v.first().copied()).unwrap_or(0.07);
            }
            if painted {
                // Truck paint takes a Fresnel bias of 0.035 (behaviour spec of the stock game, measured on the
                // Peterbilt 389 paint, whose file says 0.2, 0.9); the material's own bias when its scale is -1
                // (SCS Blender Tools `eut2/parameters.py`, `get_fresnel_truckpaint`).
                fresnel[0] = if fresnel[1] == -1.0 { fresnel[0] } else { 0.035 };
            }
            let mut t = three(&["glass_tint_color", "tint"], [1.0; 3]);
            let mut t_a = one(&["glass_tint_opacity", "tint_opacity"], 0.0);
            if painted && has("flipflake") && self.mask.as_ref().is_none_or(|m| m.flipflake) {
                // Flip-flake: the flip colour (times diffuse) and flip_strength (defaults from the effect's input list).
                flags |= ENV_FLIP;
                t = (Vec3::from_array(self.flip.color.map_or_else(|| three(&["flip_color"], [0.0, 0.0, 1.0]), |c| c.to_array())) * Vec3::from_array(info.tint)).to_array();
                t_a = self.flip.strength.unwrap_or_else(|| one(&["flip_strength"], 0.27));
            }
            k = pack_env(env, flags, fresnel, [t[0], t[1], t[2], t_a]);
        }
        // Glass, paint and lamps have a highlight though their names carry no `spec` part.
        let specular = if glass || painted || lamp { three(&["specular"], [0.0; 3]) } else { info.specular };
        let mut shading = SharedShading { kind, layers: [None, None, None], nmap_uv: 0, add_ambient: one(&["add_ambient", "additional_ambient"], info.add_ambient), specular, shininess: info.shininess, k, n: [0; 2] };
        // Paint mask (spec paint-and-lift-axle 1.2): the colours go in premultiplied by the diffuse; flip-flake keeps its own k.
        let flipped = k[0] & wts_render::gpu_types::ENV_FLIP != 0;
        // Airbrush with flip-flake (spec effects/truckpaint.md 2 and 4): the mask is applied after the flip colour. A colormask with flip-flake is not in the spec table.
        let paint_mask = if painted && !info.hidden && (!flipped || self.mask.as_ref().is_some_and(|m| m.airbrush)) { self.mask.clone() } else { None };
        let mut mask_flags = 0u32;
        if let Some(pm) = &paint_mask {
            let d = Vec3::from_array(info.tint);
            let pk = |c: Vec3| wts_render::gpu_types::pack_paint((c * d).to_array());
            if !flipped {
                shading.n = [pk(pm.colors[0]), pk(pm.colors[1])];
                shading.k[2] = pk(pm.colors[2]);
            }
            mask_flags = wts_render::gpu_types::MAT_PAINTMASK | if pm.airbrush { wts_render::gpu_types::MAT_AIRBRUSH } else { 0 } | if pm.alt_uv { wts_render::gpu_types::MAT_ALTUV } else { 0 };
        }
        let (nmap, nmap_uv) = (has("tsnmap") || has("tsnmapuv") || has("tsnmapcalc"), has("tsnmapuv"));
        *effects.entry(effect).or_default() += 1;
        // Night lighting hook (docs/day-night.md): a glowing material.s `luminance_night`, for the shader.
        let glows = info.flags & wts_render::gpu_types::MAT_GLOW != 0;
        let lum_night = if glows { one(&["luminance_night"], 0.0).clamp(0.0, 255.0) as u32 } else { 0 };
        // By day: `luminance_output` in nits, stored over 10 (the W900's gauges and screens carry 2000).
        let lum_day = if glows { (one(&["luminance_output"], 0.0) / 10.0).clamp(0.0, 255.0) as u32 } else { 0 };
        // Bit 512 (`MAT_GLOW_ON` in common.glsl): lit with the lights off too. A screen always is.
        let glow_on = if glows && screen { 512 } else if glows && backlight_always { 4096 } else { 0 };
        // The truck's own copy: the same file in a streamed sector is read without these extras.
        let key = path_hash(&format!("/play/truck/{path}#paint{paint:?}{:?}{}", self.flip, paint_mask.as_ref().map_or(String::new(), |m| m.tag())));
        materials.push(SharedMaterial { key, flags: info.flags | (info.flags & wts_render::gpu_types::MAT_GLOW) << 3 | glow_on | mask_flags | lum_night << 16 | lum_day << 24, tint, texture: None, hidden: info.hidden, shading });
        // Mirrors hook (mirrors.rs): mirror glass shows the mirror view, not its placeholder texture.
        let mirror = super::mirrors::kind_of(info.texture.as_deref()).filter(|_| !info.hidden && super::mirrors::enabled());
        if let (Some(kind), Some(m)) = (mirror, materials.last_mut()) {
            (m.flags, m.shading.k) = (wts_render::gpu_types::MAT_MIRROR, [kind, 0, 0]);
        }
        mask_of.push(if let Some(pm) = &paint_mask { Some(pm.sheet.trim_start_matches('/').to_string()) } else if info.hidden { None } else { second.and_then(|s| file.as_ref().and_then(|m| m.texture(s))).map(str::to_string) });
        // Normal maps (behaviour specs effects/tsnmap.md, tsnmapuv.md). `tsnmapuv` reads its own UV set; which
        // one the piece's texture-coordinate mask names is not routed yet, so it takes UV set 1. `WTS_NMAP=0`: off.
        nmap_of.push(if info.hidden || mirror.is_some() || !nmap || !nmap_on() { None } else { file.as_ref().and_then(|m| m.texture("texture_nmap")).map(str::to_string) });
        if let (true, Some(m)) = (nmap_uv, materials.last_mut()) {
            m.shading.nmap_uv = if self.third.contains(path) { 2 } else { 1 };
        }
        texture_of.push(if info.hidden || mirror.is_some() { None } else { info.texture });
        material_at.insert(path.to_string(), materials.len() as u32 - 1);
        materials.len() as u32 - 1
    }

    /// Reads every texture on the jobs and hands the materials over.
    pub(super) fn finish(self, vfs: &Vfs, jobs: &Jobs, notes: &mut Vec<String>) -> Finished {
        let Materials { mut materials, texture_of, mask_of, nmap_of, effects, foreign, .. } = self;
        let mut tobjs: Vec<String> = texture_of.iter().chain(&mask_of).chain(&nmap_of).flatten().cloned().collect();
        tobjs.sort();
        tobjs.dedup();
        let loaded: Vec<Result<CookedTexture>> = jobs.map(&tobjs, 1, &|t| match t.strip_prefix("/play/plate/") {
            // Plate pictures and the dash screen are made here, not read (plates.rs, dash.rs).
            Some(side) => Ok(super::plates::texture_kind(vfs, side.starts_with("front"), if side.starts_with("trailer") { "trailer" } else { "truck" })),
            None if t.ends_with("/truck/share/dashboard.tobj") && super::dash::enabled() && !foreign => Ok(super::dash::placeholder()),
            None if t.ends_with("/truck/share/gps.tobj") && super::gps::enabled() && !foreign => Ok(super::gps::placeholder()),
            None => texture(vfs, t),
        });
        let mut textures: HashMap<&str, SharedTexture> = HashMap::new();
        let mut texture_bytes = 0usize;
        for (path, t) in tobjs.iter().zip(loaded) {
            match t {
                Ok(t) => {
                    texture_bytes += t.bytes();
                    let key = if foreign { path_hash(&format!("/play/other-game{path}")) } else if path.ends_with("/truck/share/dashboard.tobj") && super::dash::enabled() { super::dash::key() } else if path.ends_with("/truck/share/gps.tobj") && super::gps::enabled() { super::gps::key() } else { path_hash(path) };
                    textures.insert(path, SharedTexture { key, tex: Arc::new(t) });
                }
                Err(e) => notes.push(format!("{path}: texture not loaded ({e:#})")),
            }
        }
        for (((m, t), mask), nmap) in materials.iter_mut().zip(&texture_of).zip(&mask_of).zip(&nmap_of) {
            m.texture = t.as_deref().and_then(|t| textures.get(t)).cloned();
            m.shading.layers[2] = nmap.as_deref().and_then(|t| textures.get(t)).cloned();
            m.shading.layers[0] = mask.as_deref().and_then(|t| textures.get(t)).cloned();
            // An `oclu` material whose occlusion map will not load draws its base alone.
            if m.shading.layers[0].is_none() && m.shading.kind == FX_OCLU {
                m.shading.kind = FX_DIF;
            }
        }

        Finished { materials, textures: textures.len(), texture_bytes, effects }
    }
}

/// Env `WTS_NMAP=0`: the truck's normal maps are left out (read once).
fn nmap_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WTS_NMAP").map_or(true, |v| v.trim() != "0"))
}
