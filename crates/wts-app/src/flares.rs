//! Lamp flares and the light of vehicle lamps (docs/day-night.md).
//!
//! A flare is the glow drawn over a lamp: a small textured rectangle that
//! turns to the camera and adds its colour to the picture. The game's data
//! says where they are and what they look like:
//! - a model's `.pmg` locators carry a hookup name (ConverterPIX
//!   `pmg_locator_t`), and the units under `/unit/hookup/` say what sits there
//!   (SCS modding wiki "Unit (sii) format"; keys read from the player's
//!   install at run time): `flare_vehicle`, `flare_lamp`,
//!   `flare_traffic_light`, and `light_source` units that name a `model`;
//! - the flare `model` is a `.pmd` of one or two flat rectangles with a
//!   texture rectangle and a vertex colour each, and its material carries
//!   `luminance_night`.
//!
//! Read from the files: where, which model, its rectangles, colours and
//! texture, `dir_type`, `flare_inner_angle`, `flare_outer_angle`,
//! `default_scale`, `scale_factor`, the scaling distances, `visual_offset`,
//! `fade_distance`, `fade_span`, `light_type`, and for a vehicle lamp's light
//! the candela, hue, saturation, range and cone angles.
//!
//! Ours (fitted or open (reader question NG-9), listed in docs/day-night.md): how
//! `luminance_night` maps to brightness on screen ([`GAIN_NIGHT`],
//! [`GAIN_DAY`]), how size follows distance, what `wide` and `narrow` mean
//! in degrees, and the falloff of a lamp's light (inverse square, in the
//! shader).
//!
//! Nothing here allocates per frame.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use glam::{DVec3, Quat, Vec3};
use wts_cook::blob::path_hash;
use wts_cook::texture::CookedTexture;
use wts_formats::defs::units;
use wts_formats::locator;
use wts_formats::material::Material;
use wts_formats::model::Model;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;
use wts_render::daylight::{Flare, MapLight};
use wts_render::gpu_types::{MAX_FLARES, MAX_VEHICLE_LIGHTS, NO_TEXTURE};
use wts_render::{Camera, Renderer};

/// Display brightness of a flare texel of full colour per unit of the material's
/// `luminance_night`, while lamps are lit (fitted to the stock 11:00 pm picture).
const GAIN_NIGHT: f32 = 0.18;
/// The same by day (fitted: a brake lamp shows, a signal lamp reads as lit).
const GAIN_DAY: f32 = 0.05;
/// The flare's facing direction in its locator's frame (the lights' cone axis, crate::maplights).
const AXIS: Vec3 = Vec3::NEG_Z;
/// Scene light units per candela one metre away (the map lights' lux scale).
const CANDELA: f32 = crate::maplights::LUX;
/// Map flares farther than this are left out, metres (units without `fade_distance`).
const FAR: f32 = 450.0;
/// The texture slot is not asked for yet.
const UNSET: u32 = u32::MAX - 1;

/// One rectangle of a flare model.
#[derive(Debug, Clone, Copy)]
struct Quad {
    rect: [f32; 4],
    uv: [f32; 4],
    color: [f32; 3],
}

/// A flare model: its rectangles and its texture.
pub struct FlareModel {
    quads: Vec<Quad>,
    tex: Option<Arc<CookedTexture>>,
    key: u64,
    slot: AtomicU32,
    /// The material's `luminance_night`.
    lum: f32,
}

fn model(vfs: &Vfs, pmd: &str) -> Option<FlareModel> {
    let pmd = pmd.trim_start_matches('/');
    let m = Model::load(vfs, pmd).ok()?;
    let mut quads = Vec::new();
    let (mut tex, mut key, mut lum) = (None, 0, 1.0);
    for p in &m.pieces {
        if let (None, Some(path)) = (&tex, m.desc.materials.first().and_then(|l| l.get(p.material)).filter(|s| !s.is_empty())) {
            let path = path.trim_start_matches('/');
            if let Ok(mat) = Material::load(vfs, path) {
                lum = mat.attribute("luminance_night").and_then(|v| v.first().copied()).unwrap_or(1.0);
                if let Some(t) = mat.base_texture() {
                    let tobj = match t.strip_prefix('/') {
                        Some(abs) => abs.to_string(),
                        None => format!("{}/{t}", path.rsplit_once('/').map_or("", |(d, _)| d)),
                    };
                    if let Ok(t) = vfs.texture(&tobj, 16384) {
                        key = path_hash(&format!("/play/flare/{tobj}"));
                        tex = Some(Arc::new(wts_cook::texture::as_it_is(&t)));
                    }
                }
            }
        }
        // Four vertices to a rectangle on the model's XY plane.
        for (i, v) in p.positions.chunks_exact(4).enumerate() {
            let at = |f: &dyn Fn(&[f32; 3]) -> f32| (0..4).max_by(|a, b| f(&v[*a]).total_cmp(&f(&v[*b]))).unwrap();
            let (lo, hi) = (at(&|p| -p[0] - p[1]), at(&|p| p[0] + p[1]));
            let (a, b) = (v[lo], v[hi]);
            let uv = |k: usize| p.uvs.get(i * 4 + k).copied().unwrap_or([0.0; 2]);
            let c = p.colors.get(i * 4).copied().unwrap_or([128, 128, 128, 255]);
            let alpha = f32::from(c[3]) / 255.0;
            quads.push(Quad {
                rect: [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, (b[0] - a[0]) * 0.5, (b[1] - a[1]) * 0.5],
                uv: [uv(lo)[0], uv(lo)[1], uv(hi)[0], uv(hi)[1]],
                color: [c[0], c[1], c[2]].map(|x| f32::from(x) * 2.0 / 255.0 * alpha),
            });
        }
    }
    (!quads.is_empty() && tex.is_some()).then_some(FlareModel { quads, tex, key, slot: AtomicU32::new(UNSET), lum })
}

/// What switches a flare on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lit {
    /// A signal lamp: day and night.
    Always,
    /// A map lamp: while lamps are lit.
    Night,
    Parking,
    LowBeam,
    Brake,
    Reverse,
    /// The arrows (flashing, hazard on both) and the high beam, from `truck_lights.rs`.
    LeftSignal,
    RightSignal,
    HighBeam,
}

/// The light a vehicle lamp throws (from its unit's `candela_hue_saturation` set-up).
#[derive(Debug, Clone, Copy)]
struct LampLight {
    color: [f32; 3],
    range: f32,
    cos_inner: f32,
    cos_outer: f32,
}

impl FlareModel {
    /// The picture's place in the renderer's texture table, made at the first call.
    fn slot(&self, r: &mut Renderer) -> u32 {
        let mut slot = self.slot.load(Ordering::Relaxed);
        if slot == UNSET {
            crate::part!("flare texture");
            slot = self.tex.as_ref().and_then(|t| r.flare_texture(self.key, t).ok()).unwrap_or(NO_TEXTURE);
            self.slot.store(slot, Ordering::Relaxed);
        }
        slot
    }
}

/// One flare unit.
pub struct FlareDef {
    model: Option<Arc<FlareModel>>,
    /// Cosines between which the flare fades in as the camera comes round to its front; an
    /// outer cosine of -2 shows it from everywhere.
    cos_inner: f32,
    cos_outer: f32,
    /// Size factor at `start` metres and at `end` metres and beyond.
    size: [f32; 2],
    start: f32,
    end: f32,
    /// Metres the flare is drawn in front of its locator, towards the camera.
    pull: f32,
    /// Gone beyond `fade.0 + fade.1` metres, fading over the last `fade.1`.
    fade: (f32, f32),
    pub lit: Lit,
    light: Option<LampLight>,
}

fn text<'a>(u: &'a Unit, key: &'a str) -> Option<&'a str> {
    u.get(key).map(|s| s.trim().trim_matches('"'))
}

fn num(u: &Unit, key: &str) -> Option<f32> {
    text(u, key).and_then(|s| s.parse().ok())
}

/// The flare models read so far, by path. One table for the map's job and the vehicles.
fn models() -> &'static Mutex<HashMap<String, Option<Arc<FlareModel>>>> {
    static M: OnceLock<Mutex<HashMap<String, Option<Arc<FlareModel>>>>> = OnceLock::new();
    M.get_or_init(Mutex::default)
}

/// The flare a unit describes, if it is one we draw. Reads the flare model on first use.
pub fn def_of(vfs: &Vfs, u: &Unit) -> Option<FlareDef> {
    let lit = match u.kind.as_str() {
        // Signals do not cycle here, so the red lamp of each is the one shown (the lit lens
        // discs of `--traffic` are the traffic module's own).
        "flare_traffic_light" if u.name.starts_with("flare.traffic.red") && !u.name.contains("blink") => Lit::Always,
        "flare_lamp" | "light_source" => Lit::Night,
        "flare_vehicle" => match text(u, "light_type")? {
            "parking" => Lit::Parking,
            "low_beam" => Lit::LowBeam,
            "brake" => Lit::Brake,
            "reverse" => Lit::Reverse,
            "left_blinker" => Lit::LeftSignal,
            "right_blinker" => Lit::RightSignal,
            "high_beam" => Lit::HighBeam,
            _ => return None,
        },
        _ => return None,
    };
    let path = text(u, "model").filter(|m| !m.is_empty());
    let model = path.and_then(|p| {
        let mut all = models().lock().unwrap();
        if let Some(m) = all.get(p) {
            return m.clone();
        }
        let m = model(vfs, p).map(Arc::new);
        all.insert(p.to_string(), m.clone());
        m
    });
    let vehicle = u.kind == "flare_vehicle";
    // A vehicle lamp's light: candela, hue, saturation; a cone about the lamp's axis.
    let light = (vehicle && text(u, "setup").is_some_and(|s| s.contains("candela")))
        .then(|| {
            let c = text(u, "diffuse_color").and_then(crate::maplights::floats3)?;
            let range = num(u, "range").filter(|r| *r > 0.0)?;
            let half = |k: &str, d: f32| (num(u, k).unwrap_or(d).clamp(0.0, 360.0).to_radians() * 0.5).cos();
            Some(LampLight { color: crate::maplights::hue_sat(c).map(|v| v * CANDELA), range, cos_inner: half("inner_angle", 0.0), cos_outer: half("outer_angle", 180.0) })
        })
        .flatten();
    if model.is_none() && light.is_none() {
        return None;
    }
    let cos = |deg: f32| deg.to_radians().cos();
    // `angle` gives both angles (taken as full angles across the axis). `wide` and `narrow`
    // give at most the inner one; their outer edges are ours (open: reader question NG-9): the front half-space
    // for `wide`, 70 degrees off the axis for `narrow`.
    let inner = num(u, "flare_inner_angle").unwrap_or(0.0) * 0.5;
    let (cos_inner, cos_outer) = match text(u, "dir_type") {
        Some("angle") => (cos(inner), cos(num(u, "flare_outer_angle").unwrap_or(180.0) * 0.5)),
        Some("wide") => (cos(inner.max(60.0)), cos(90.0)),
        Some("narrow") => (cos(inner.max(10.0)), cos(70.0)),
        _ => (1.0, -2.0),
    };
    // Size: `default_scale` up close, times `scale_factor` from the scaling end distance on
    // (our reading: the flare grows with distance so a far lamp still shows). A unit with
    // no scaling distances is `scale_factor` times the model throughout.
    let (base, factor) = (num(u, "default_scale").unwrap_or(1.0), num(u, "scale_factor").unwrap_or(1.0));
    let (start, end) = (num(u, "scaling_start_distance"), num(u, "scaling_end_distance"));
    let size = if end.is_some() { [base, base * factor] } else { [base * factor; 2] };
    let fade = match (num(u, "fade_distance"), num(u, "fade_span")) {
        (Some(d), s) if !vehicle => (d, s.unwrap_or(d * 0.5).max(1.0)),
        _ => (FAR * 0.8, FAR * 0.2),
    };
    Some(FlareDef { model, cos_inner, cos_outer, size, start: start.unwrap_or(0.0), end: end.unwrap_or(1.0), pull: num(u, "visual_offset").unwrap_or(if vehicle { 0.15 } else { 0.4 }), fade, lit, light })
}

/// One flare of the map, in the world frame.
#[derive(Clone)]
pub struct MapFlare {
    pub position: [f64; 3],
    pub dir: Vec3,
    pub def: Arc<FlareDef>,
}

/// A model that goes on a vehicle and may carry lamps: noted by the truck and trailer
/// loaders where they place it.
#[derive(Debug, Clone)]
pub struct LampPart {
    pub pmd: String,
    pub variant: String,
    pub pos: Vec3,
    pub rot: Quat,
    /// Drawn in the chase view only.
    pub outside: bool,
}

/// One lamp of a vehicle, in the vehicle's frame.
struct VehicleFlare {
    at: Vec3,
    dir: Vec3,
    def: Arc<FlareDef>,
    outside: bool,
}

/// The lamps on a vehicle's placed models: the locators of the parts its variant shows.
fn vehicle(vfs: &Vfs, defs: &HashMap<String, Arc<FlareDef>>, parts: &[LampPart], log: bool) -> Vec<VehicleFlare> {
    let mut out = Vec::new();
    for part in parts {
        let stem = part.pmd.trim_start_matches('/').trim_end_matches(".pmd");
        let Ok(pmg) = vfs.read(&format!("{stem}.pmg")) else { continue };
        let (Ok(locs), Ok(hooks)) = (locator::parse(&pmg), locator::hookups(&pmg)) else { continue };
        if hooks.iter().all(Option::is_none) {
            continue;
        }
        let desc = Model::load(vfs, &format!("{stem}.pmd")).ok().map(|m| m.desc);
        let shown = desc.as_ref().and_then(|d| {
            let v = d.variants.iter().position(|&t| t == wts_formats::token(&part.variant)).unwrap_or(0);
            d.visible.get(v)
        });
        for (l, h) in locs.iter().zip(&hooks) {
            let Some(h) = h else { continue };
            if !shown.and_then(|r| r.get(l.part)).copied().unwrap_or(true) {
                continue;
            }
            let Some(def) = defs.get(h.split('#').next().unwrap_or(h)) else { continue };
            let rot = (part.rot * Quat::from_array(l.rotation)).normalize();
            let at = part.pos + part.rot * Vec3::from(l.position);
            if log {
                eprintln!("flares: {} {h} at {at:.2?} facing {:.2?} ({:?})", part.pmd, rot * AXIS, def.lit);
            }
            out.push(VehicleFlare { at, dir: rot * AXIS, def: def.clone(), outside: part.outside });
        }
    }
    out
}

/// What the frame loop knows of the vehicles this frame.
pub struct Scene {
    /// Lamps are lit on the map (night).
    pub night: bool,
    pub truck: (DVec3, Quat),
    pub trailer: Option<(DVec3, Quat)>,
    /// Parking lights, low beam, brake, reverse: 0 to 1.
    pub lamps: [f32; 4],
    /// The view is from the driver's seat (the cab's outside parts are not drawn).
    pub seated: bool,
}

/// The flares and vehicle lamp lights of the coming frame.
pub struct Flares {
    truck: Vec<VehicleFlare>,
    trailer: Vec<VehicleFlare>,
    near: Vec<(f32, Flare)>,
    out: Vec<Flare>,
    lights: Vec<(f32, MapLight)>,
    lights_out: Vec<MapLight>,
    log: bool,
}

impl Flares {
    /// `truck` and `trailer` are the models the loaders placed.
    pub fn new(vfs: &Vfs, truck: &[LampPart], trailer: &[LampPart]) -> Flares {
        let log = std::env::var_os("OTS_FLARES_LOG").is_some();
        let mut defs = HashMap::new();
        let (files, _) = vfs.list("unit/hookup/vehicle/flare");
        for f in files.iter().filter(|f| f.ends_with(".sii")) {
            for u in units(vfs, &format!("unit/hookup/vehicle/flare/{f}")) {
                if let Some(d) = def_of(vfs, &u) {
                    defs.insert(u.name.clone(), Arc::new(d));
                }
            }
        }
        let (truck, trailer) = (vehicle(vfs, &defs, truck, log), vehicle(vfs, &defs, trailer, log));
        println!("flares: {} vehicle flare units, {} lamps on the truck, {} on the trailer", defs.len(), truck.len(), trailer.len());
        Flares { truck, trailer, near: Vec::with_capacity(4096), out: Vec::with_capacity(MAX_FLARES), lights: Vec::with_capacity(256), lights_out: Vec::with_capacity(MAX_VEHICLE_LIGHTS), log }
    }

    /// Before the first frame: the truck's and the trailer's flare pictures go to the renderer,
    /// so the frame a lamp first shows in does not make them.
    pub fn prepare(&self, r: &mut Renderer) {
        for m in self.truck.iter().chain(&self.trailer).filter_map(|l| l.def.model.as_ref()) {
            m.slot(r);
        }
    }

    /// Adds one flare's rectangles to the pick. `on` is 0 to 1.
    fn add(near: &mut Vec<(f32, Flare)>, r: &mut Renderer, cam: DVec3, position: DVec3, dir: Vec3, def: &FlareDef, on: f32, night: bool) {
        let Some(m) = &def.model else { return };
        let to = (cam - position).as_vec3();
        let d = to.length();
        if d < 0.05 || d > def.fade.0 + def.fade.1 {
            return;
        }
        let facing = if def.cos_outer < -1.5 { 1.0 } else { smooth(def.cos_outer, def.cos_inner.max(def.cos_outer + 0.01), dir.dot(to / d)) };
        let far = 1.0 - smooth(def.fade.0, def.fade.0 + def.fade.1, d);
        let w = on * facing * far;
        if w < 0.004 || near.len() + m.quads.len() > near.capacity() {
            return;
        }
        let slot = m.slot(r);
        if slot == NO_TEXTURE {
            return;
        }
        let size = def.size[0] + (def.size[1] - def.size[0]) * ((d - def.start) / (def.end - def.start).max(0.01)).clamp(0.0, 1.0);
        let gain = w * m.lum * if night { GAIN_NIGHT } else { GAIN_DAY };
        for q in &m.quads {
            near.push((d, Flare { position: position.to_array(), rect: q.rect.map(|v| v * size), uv: q.uv, color: q.color.map(|c| c * gain), pull: def.pull, texture: slot }));
        }
    }

    /// Once per frame, after the camera is known: picks the flares and the vehicle lamp
    /// lights and hands them to the renderer. `map` is the map's flares near the truck.
    pub fn frame(&mut self, r: &mut Renderer, cam: &Camera, map: &[MapFlare], s: &Scene) {
        let eye = DVec3::from_array(cam.position);
        self.near.clear();
        self.lights.clear();
        for f in map {
            let on = match f.def.lit {
                Lit::Always => 1.0,
                _ => f32::from(u8::from(s.night)),
            };
            Self::add(&mut self.near, r, eye, DVec3::from_array(f.position), f.dir, &f.def, on, s.night);
        }
        let vehicles = [(Some(s.truck), &self.truck), (s.trailer, &self.trailer)];
        let signals = crate::truck_lights::last(); // lights hook (truck_lights.rs)
        for (pose, lamps) in vehicles {
            let Some((pos, rot)) = pose else { continue };
            for l in lamps.iter().filter(|l| !(s.seated && l.outside)) {
                let on = match l.def.lit {
                    Lit::Parking => s.lamps[0],
                    Lit::LowBeam => s.lamps[1],
                    Lit::Brake => s.lamps[2],
                    Lit::Reverse => s.lamps[3],
                    Lit::LeftSignal => f32::from(u8::from(signals.left)),
                    Lit::RightSignal => f32::from(u8::from(signals.right)),
                    Lit::HighBeam => f32::from(u8::from(signals.high_beam)),
                    Lit::Always | Lit::Night => 0.0,
                };
                if on <= 0.0 {
                    continue;
                }
                let (at, dir) = (pos + (rot * l.at).as_dvec3(), rot * l.dir);
                Self::add(&mut self.near, r, eye, at, dir, &l.def, on, s.night);
                if let (Some(light), true) = (&l.def.light, self.lights.len() < self.lights.capacity()) {
                    // The strongest at the camera go first when there are more than the slots.
                    let d2 = at.distance_squared(eye).max(1.0) as f32;
                    let strength = light.color.iter().sum::<f32>() * on / d2;
                    self.lights.push((-strength, MapLight { position: at.to_array(), dir, color: light.color.map(|c| c * on), ambient: [0.0; 3], range: light.range, cut: -0.6 * light.range, cos_inner: light.cos_inner, cos_outer: light.cos_outer }));
                }
            }
        }
        self.near.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        self.out.clear();
        self.out.extend(self.near.iter().take(MAX_FLARES).map(|f| f.1));
        r.set_flares(&self.out);
        self.lights.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        self.lights_out.clear();
        self.lights_out.extend(self.lights.iter().take(MAX_VEHICLE_LIGHTS).map(|l| l.1));
        r.set_vehicle_lights(&self.lights_out);
        if self.log && std::mem::take(&mut self.log) {
            eprintln!("flares: first frame: {} rectangles ({} from the map's {} flares), {} lamp lights", self.out.len(), self.near.len(), map.len(), self.lights_out.len());
        }
    }
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
