//! Street lamps and the map's other lights at night (docs/day-night.md).
//!
//! Where they are: a model's `.pmg` locators carry a hookup name, and the
//! `light_source` units under `/unit/hookup/` say what shines there (public
//! sources: ConverterPIX `pmg_locator_t` for the hookup, the SCS modding wiki
//! "Unit (sii) format" for the units; the unit keys are read from the
//! player's install at run time). Each loaded sector's models are looked up
//! once on a job; every frame the 64 lights nearest the camera go to the
//! renderer, which lights the picture with them while lamps are on.
//!
//! Read from the files: colour (as lumen or lux, hue, saturation), `range`,
//! `cut_range`, `inner_angle`, `outer_angle`, `type: point`. Ours: how
//! lumens map to scene units ([`LUMEN`], fitted to the stock 11:00 pm
//! picture), the falloff (in the shader) and the cone axis ([`AXIS`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use glam::{DVec3, Mat3, Quat, Vec3};
use wts_formats::defs::units;
use wts_formats::locator;
use wts_formats::vfs::Vfs;
use wts_jobs::{Jobs, Priority};
use wts_render::Renderer;
use wts_render::daylight::{MapLight, StockLamp};

use crate::flares::{FlareDef, MapFlare};
use wts_render::gpu_types::MAX_LAMPS;
use wts_stream::SectorId;
use wts_world::{SECTOR_SIZE, SectorPackage, WorldLoader};

/// Scene light units per candela of a vehicle lamp (crate::flares, fitted; the map lights use the stock rule
/// of spec render-frame.md L2a and have no such constant).
pub(crate) const LUX: f32 = 0.06;
/// The cone's axis in the locator's own frame.
const AXIS: Vec3 = Vec3::NEG_Z;
/// Lights farther than this from the camera are left out, metres.
const FAR: f32 = 400.0;

/// How a unit's `setup` turns its numbers into light (spec render-frame.md L2).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Setup {
    Lumen,
    Candela,
    Lux,
}

/// One `light_source` unit as the file gives it.
#[derive(Debug, Clone, Copy)]
struct LightDef {
    setup: Setup,
    /// `(intensity, hue in degrees, saturation in percent)` of the diffuse and the ambient colour.
    diffuse: [f32; 3],
    ambient: [f32; 3],
    /// Solid angle the lumens spread over (spec L2a); 1 for candela and lux.
    omega: f32,
    range: f32,
    cut: f32,
    cos_inner: f32,
    cos_outer: f32,
    spot: bool,
    forward: bool,
    /// `fade_distance` and `fade_span`, metres; none without both keys.
    fade: Option<[f32; 2]>,
}

/// A light of a sector: the renderer's record, its falloff row and the stock distance fade.
#[derive(Debug, Clone, Copy)]
struct Placed {
    light: MapLight,
    flags: u32,
    fade: Option<[f32; 2]>,
}

/// One flare of a model, in the model's frame.
struct ModelFlare {
    at: Vec3,
    dir: Vec3,
    def: Arc<FlareDef>,
}

/// What shines on a model.
#[derive(Default)]
struct ModelLamps {
    lights: Vec<ModelLight>,
    flares: Vec<ModelFlare>,
}

/// The light and flare units, by unit name.
#[derive(Default)]
struct Defs {
    lights: HashMap<String, LightDef>,
    flares: HashMap<String, Arc<FlareDef>>,
}

/// One light of a model, in the model's frame.
#[derive(Debug, Clone, Copy)]
struct ModelLight {
    at: Vec3,
    dir: Vec3,
    def: LightDef,
}

/// `(amount, hue in degrees, saturation in percent)` to linear rgb times the amount. Fitted (gamma 1.8): only the
/// vehicle lamps of crate::flares still use it; the map lights use [`record_colour`].
pub(crate) fn hue_sat(v: [f32; 3]) -> [f32; 3] {
    let (h, s) = (v[1].rem_euclid(360.0) / 60.0, (v[2] / 100.0).clamp(0.0, 1.0));
    let f = |n: f32| {
        let k = (n + h).rem_euclid(6.0);
        let srgb = 1.0 - s * k.min(4.0 - k).clamp(0.0, 1.0);
        // 1.8, not 2.2: with it the stock lamp of hue 41, saturation 54 comes out in the colour
        // ratio measured in the stock night frame (1 : 0.72 : 0.26).
        srgb.powf(1.8) * v[0]
    };
    [f(5.0), f(3.0), f(1.0)]
}

/// The colour a hue/saturation triple becomes (spec render-frame.md L2a, `[code]`): HSV(hue, saturation, 1), each channel
/// decoded from sRGB, then scaled so its luminance is `intensity / omega / (1000 pi)`.
fn record_colour(t: [f32; 3], omega: f32) -> [f32; 3] {
    let (h, s) = ((t[1] / 360.0).clamp(0.0, 1.0) * 6.0, (t[2] / 100.0).clamp(0.0, 1.0));
    let f = |n: f32| {
        let k = (n + h).rem_euclid(6.0);
        let c = 1.0 - s * k.min(4.0 - k).clamp(0.0, 1.0);
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let lin = [f(5.0), f(3.0), f(1.0)];
    let y = (0.2126729 * lin[0] + 0.7151522 * lin[1] + 0.072175 * lin[2]).clamp(0.001, 1.0);
    let k = t[0] / omega * 0.001 / std::f32::consts::PI / y;
    lin.map(|v| v * k)
}

/// The per-light draw of spec render-frame.md L2b: intensity x 0.8..1.0, hue +-2 degrees, saturation +-10 points, from
/// one state per light. The game's generator is shared and order dependent, so exact values are not reproducible;
/// ours is a hash of the light's place, steady between runs.
fn randomise(t: [f32; 3], u: [f32; 3]) -> [f32; 3] {
    [t[0] * (1.0 - 0.2 * u[0]), (t[1] + 4.0 * u[1] - 2.0).clamp(0.0, 360.0), (t[2] + 20.0 * u[2] - 10.0).clamp(0.0, 100.0)]
}

/// Three numbers in [0, 1) from a place (splitmix64 on its bits).
fn unit_triple(p: [f64; 3]) -> [f32; 3] {
    let mut x = p.iter().fold(0x9E37_79B9_7F4A_7C15u64, |a, v| a ^ v.to_bits().wrapping_mul(0xBF58_476D_1CE4_E5B9).rotate_left(23));
    std::array::from_fn(|_| {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    })
}

/// The falloff row of a light (spec L2d): flags, scale, bias, 1 / range.
fn falloff_flags(def: &LightDef) -> u32 {
    // Lumen and candela units are inverse-square (bit 0). Lux units are linear with the attenuation start at 0: an omni light ramps
    // (range - D) / range; a spot has no distance term inside the volume (bit 2). Bit 1: distance along the cone axis.
    (if def.setup == Setup::Lux { if def.spot { 4 } else { 0 } } else { 1 }) | if def.forward { 2 } else { 0 }
}

pub(crate) fn floats3(s: &str) -> Option<[f32; 3]> {
    let v: Vec<f32> = s.trim().trim_start_matches('(').trim_end_matches(')').split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    v.try_into().ok()
}

/// Whether the attenuation window runs along the lamp axis. A spot that omits the field is forward: the default is inferred from
/// stock records (not read), spec item RD3-NIGHT-CAB-2 (render-frame.md 9.12 NC6). An omni light has no axis and stays off (the
/// stock omni records carry no forward bit); an explicit value other than true stays off.
fn forward_distance(v: Option<&str>, spot: bool) -> bool {
    v.map_or(spot, |v| v.trim() == "true")
}

/// Every `light_source` and flare unit under `dir`. Vehicle lamps are crate::flares' own.
fn light_defs(vfs: &Vfs, dir: &str, out: &mut Defs) {
    if dir.ends_with("/vehicle") {
        return;
    }
    let (files, dirs) = vfs.list(dir);
    for d in dirs {
        light_defs(vfs, &format!("{dir}/{d}"), out);
    }
    for f in files.iter().filter(|f| f.ends_with(".sii")) {
        let all = units(vfs, &format!("{dir}/{f}"));
        for u in &all {
            if let Some(d) = crate::flares::def_of(vfs, u) {
                out.flares.insert(u.name.clone(), Arc::new(d));
            }
        }
        for u in all.iter().filter(|u| u.kind == "light_source") {
            let one = |k: &str| u.get(k).and_then(|s| s.trim().parse::<f32>().ok());
            let Some(range) = one("range").filter(|r| *r > 0.0) else { continue };
            let point = u.get("type").is_some_and(|t| t.trim() == "point") || one("outer_angle").is_none();
            let outer = one("outer_angle").unwrap_or(360.0).clamp(1.0, 360.0);
            let inner = one("inner_angle").unwrap_or(0.0).clamp(0.0, outer);
            let setup = match u.get("setup").map(|s| s.trim()) {
                Some(s) if s.starts_with("lumen") => Setup::Lumen,
                Some(s) if s.starts_with("candela") => Setup::Candela,
                Some(s) if s.starts_with("lux") => Setup::Lux,
                _ => continue,
            };
            // Spec render-frame.md L2a: the lumens spread over the light's solid angle, a spot's the mean of its inner and outer cone
            // (each half angle 0..90 degrees); candela and lux are taken as they are.
            let cone = |deg: f32| 2.0 * std::f32::consts::PI * (1.0 - (deg * 0.5).clamp(0.0, 90.0).to_radians().cos());
            let omega = match setup {
                Setup::Lumen if point => 4.0 * std::f32::consts::PI,
                Setup::Lumen => 0.5 * (cone(inner) + cone(outer)),
                _ => 1.0,
            };
            // Spec L2d: a spot's outer angle is held to 5..175 degrees.
            let (inner, outer) = if point { (inner, outer) } else { let o = outer.clamp(5.0, 175.0); (inner.min(o), o) };
            let cut = one("cut_range").unwrap_or(range / 3.0).clamp(0.5, range);
            let cos = |deg: f32| (deg.to_radians() * 0.5).cos();
            let fade = one("fade_distance").zip(one("fade_span")).map(|(d, s)| [d, s]);
            let forward = forward_distance(u.get("forward_distance"), !point);
            let triple = |k: &str| u.get(k).and_then(floats3).unwrap_or([0.0; 3]);
            out.lights.insert(
                u.name.clone(),
                LightDef { setup, diffuse: triple("diffuse_color"), ambient: triple("ambient_color"), omega, range, cut, cos_inner: cos(inner), cos_outer: if point { -2.0 } else { cos(outer) }, spot: !point, forward, fade },
            );
        }
    }
}

/// The light a hookup names. A street lamp names a template and its own height
/// (`template.light.lamp.n.normal.fadelong.deg130#height:7;target:7`): the template is
/// written for a lamp as high as its `cut_range`, and we scale it to the lamp's height so
/// the ground under it is lit the same (both ranges by the ratio). The
/// scaling is our reading of the plain `light.y.3m` .. `light.y.25m` series, which follows it.
fn light_of(defs: &HashMap<String, LightDef>, hookup: &str) -> Option<LightDef> {
    let (name, params) = hookup.split_once('#').unwrap_or((hookup, ""));
    let mut def = *defs.get(name)?;
    let param = |key: &str| params.split(';').find_map(|p| p.trim().strip_prefix(key)?.strip_prefix(':')?.trim().parse::<f32>().ok());
    if let Some(h) = param("target").or(param("height")).filter(|h| *h > 0.1) {
        let s = h / def.cut;
        def.range *= s;
        def.cut *= s;
    }
    Some(def)
}

/// One sector's lights and flares.
type Lamps = (Vec<Placed>, Vec<MapFlare>);

struct Shared {
    vfs: Arc<Vfs>,
    defs: OnceLock<Defs>,
    models: Mutex<HashMap<String, Arc<ModelLamps>>>,
    done: Mutex<Vec<(SectorId, Lamps)>>,
    log: bool,
}

impl Shared {
    fn model(&self, pmd: &str) -> Arc<ModelLamps> {
        if let Some(m) = self.models.lock().unwrap().get(pmd) {
            return m.clone();
        }
        let defs = self.defs.get_or_init(|| {
            let mut d = Defs::default();
            light_defs(&self.vfs, "unit/hookup", &mut d);
            if self.log {
                eprintln!("map lights: {} light_source units, {} flare units", d.lights.len(), d.flares.len());
            }
            d
        });
        let pmg = format!("{}.pmg", pmd.trim_start_matches('/').trim_end_matches(".pmd"));
        let mut out = ModelLamps::default();
        if let Ok(bytes) = self.vfs.read(&pmg)
            && let (Ok(locs), Ok(hooks)) = (locator::parse(&bytes), locator::hookups(&bytes))
        {
            for (l, h) in locs.iter().zip(&hooks) {
                let Some(h) = h else { continue };
                let def = light_of(&defs.lights, h);
                let flare = defs.flares.get(h.split('#').next().unwrap_or(h));
                let dir = Quat::from_array(l.rotation).normalize() * AXIS;
                if let Some(f) = flare {
                    out.flares.push(ModelFlare { at: Vec3::from(l.position), dir, def: f.clone() });
                }
                if self.log {
                    eprintln!("map lights: {pmd} locator {} hookup {h} at {:?} rot {:?}{}", l.name, l.position, l.rotation, match (def.is_some(), flare.is_some()) {
                        (true, true) => " (light, flare)",
                        (true, false) => "",
                        (false, true) => " (flare)",
                        (false, false) => " (not a light)",
                    });
                }
                if let Some(def) = def {
                    out.lights.push(ModelLight { at: Vec3::from(l.position), dir, def });
                }
            }
        }
        let out = Arc::new(out);
        self.models.lock().unwrap().insert(pmd.to_string(), out.clone());
        out
    }

    /// The lights and flares of one sector, in the world frame.
    fn sector(&self, pkg: &SectorPackage) -> Lamps {
        let mut seen = HashSet::new();
        let (mut out, mut flares) = (Vec::new(), Vec::new());
        for d in &pkg.draws {
            let Some(pmd) = pkg.models.get(d.mesh as usize) else { continue };
            if !seen.insert((d.mesh, d.instance)) {
                continue;
            }
            let lamps = self.model(pmd);
            let Some(inst) = pkg.instances.get(d.instance as usize).filter(|_| !lamps.lights.is_empty() || !lamps.flares.is_empty()) else { continue };
            let (origin, basis) = (pkg.world(inst), Mat3::from_cols_array_2d(&inst.basis));
            for f in &lamps.flares {
                flares.push(MapFlare { position: (origin + (basis * f.at).as_dvec3()).to_array(), dir: (basis * f.dir).try_normalize().unwrap_or(Vec3::NEG_Y), def: f.def.clone() });
            }
            for l in &lamps.lights {
                let position = (origin + (basis * l.at).as_dvec3()).to_array();
                let u = unit_triple(position);
                let d = &l.def;
                out.push(Placed {
                    light: MapLight {
                        position,
                        dir: (basis * l.dir).try_normalize().unwrap_or(Vec3::NEG_Y),
                        color: record_colour(randomise(d.diffuse, u), d.omega),
                        ambient: record_colour(randomise(d.ambient, u), d.omega),
                        range: d.range,
                        cut: d.cut,
                        cos_inner: d.cos_inner,
                        cos_outer: d.cos_outer,
                    },
                    flags: falloff_flags(d),
                    fade: d.fade,
                });
            }
        }
        if self.log {
            eprintln!("map lights: sector {} {}: {} lights, {} flares", pkg.id.x, pkg.id.z, out.len(), flares.len());
        }
        (out, flares)
    }
}

/// The lights of the sectors around the camera and the pick sent to the renderer.
pub struct MapLights {
    shared: Option<Arc<Shared>>,
    sectors: HashMap<SectorId, Lamps>,
    /// The flares within reach of the last pick's place.
    flares: Vec<MapFlare>,
    pending: Vec<SectorId>,
    near: Vec<(f32, Placed)>,
    out: Vec<StockLamp>,
    last: Option<DVec3>,
    sent: bool,
}

impl MapLights {
    pub fn new() -> Self {
        MapLights { shared: None, sectors: HashMap::new(), flares: Vec::with_capacity(2048), pending: Vec::new(), near: Vec::with_capacity(4096), out: Vec::with_capacity(MAX_LAMPS), last: None, sent: false }
    }

    /// The map's flares near the place of the last `frame` (crate::flares draws them).
    pub fn flares(&self) -> &[MapFlare] {
        &self.flares
    }

    /// Once per frame. `on` is whether lamps are lit; while they are not the renderer holds
    /// no lights. The sectors are read by day too: a signal's flare shows at any hour.
    pub fn frame(&mut self, on: bool, vfs: &Arc<Vfs>, loader: &WorldLoader, jobs: &Jobs, r: &mut Renderer, at: DVec3) {
        if !on && std::mem::take(&mut self.sent) {
            r.set_map_lights(&[]);
            self.last = None;
        }
        let shared = self.shared.get_or_insert_with(|| Arc::new(Shared { vfs: vfs.clone(), defs: OnceLock::new(), models: Mutex::default(), done: Mutex::default(), log: std::env::var_os("OTS_LAMPS_LOG").is_some() }));
        let here = SectorId::new((at.x / SECTOR_SIZE).floor() as i32, (at.z / SECTOR_SIZE).floor() as i32);
        let mut changed = false;
        for (dx, dz) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let id = SectorId::new(here.x + dx, here.z + dz);
            if self.sectors.contains_key(&id) || self.pending.contains(&id) {
                continue;
            }
            let Some(pkg) = loader.package(id) else { continue };
            self.pending.push(id);
            let (pkg, sh) = (pkg.clone(), shared.clone());
            jobs.spawn_at(Priority::Streaming, "map lights", move || {
                let lights = sh.sector(&pkg);
                sh.done.lock().unwrap().push((id, lights));
            });
        }
        if let Ok(mut done) = shared.done.try_lock() {
            for (id, lights) in done.drain(..) {
                self.pending.retain(|p| *p != id);
                self.sectors.insert(id, lights);
                changed = true;
            }
        }
        let before = self.sectors.len();
        // By day there are no lights to pick, and `sent` stays false.
        self.sectors.retain(|id, _| (id.x - here.x).abs() <= 2 && (id.z - here.z).abs() <= 2);
        changed |= self.sectors.len() != before;
        if !changed && self.last.is_some_and(|l| l.distance_squared(at) < 4.0) {
            return;
        }
        self.last = Some(at);
        self.flares.clear();
        for f in self.sectors.values().flat_map(|s| &s.1) {
            // 8 m more than a flare's reach: the pick is made again every 2 m of travel, and the camera sits behind the truck.
            if DVec3::from(f.position).distance_squared(at) < 560.0 * 560.0 && self.flares.len() < self.flares.capacity() {
                self.flares.push(f.clone());
            }
        }
        if !on {
            return;
        }
        self.near.clear();
        // Spec render-frame.md G3: every light in range, in list order (ours: sector by sector, in sector order), no sort; the
        // view-distance term is ours (FAR), the frustum test is left to the shader's range test. The list holds at most MAX_LAMPS
        // lights, vehicle lamps included: the stock list stops at 480 and drops the rest in list order.
        let mut ids: Vec<SectorId> = self.sectors.keys().copied().collect();
        ids.sort_unstable_by_key(|id| (id.x, id.z));
        for l in ids.iter().flat_map(|id| &self.sectors[id].0) {
            let d = DVec3::from(l.light.position).distance(at) as f32;
            if d < FAR + l.light.range && self.near.len() < self.near.capacity() {
                self.near.push((d, *l));
            }
        }
        let edge = FAR;
        self.out.clear();
        for (d, l) in self.near.iter() {
            let mut w = 1.0;
            // Spec render-frame.md L2c: the record's colours are multiplied by 1 - fade, fade = clamp((d^2 - fade_distance^2) / fade_span^2, 0, 1)
            // (both cvar factors 1). The unit is lit (on = 1); the switch-on ramp is not played.
            if let Some([fd, fs]) = l.fade {
                w *= 1.0 - ((d * d - fd * fd) / (fs * fs).max(1e-4)).clamp(0.0, 1.0);
            }
            if w <= 0.0 {
                continue;
            }
            if self.out.len() >= MAX_LAMPS - 16 {
                break;
            }
            self.out.push(StockLamp { light: MapLight { color: l.light.color.map(|v| v * w), ambient: l.light.ambient.map(|v| v * w), ..l.light }, flags: l.flags });
        }
        if shared.log && changed {
            for (d, l) in self.near.iter().take(8) {
                eprintln!("map lights: near {d:.1} m, {:.1} m up, range {:.1} cut {:.1} colour {:.3?} dir {:.2?} cos {:.2}", l.light.position[1] - at.y, l.light.range, l.light.cut, l.light.color, l.light.dir, l.light.cos_outer);
            }
            eprintln!("map lights: {} within {FAR} m, pick ends at {edge:.0} m", self.near.len());
        }
        r.set_map_lights(&self.out);
        self.sent = true;
    }
}

/// Census hook (census.rs, docs/census.md): where the lights of a sector's models are, no renderer needed.
pub(crate) struct LightCounter(Shared);

impl LightCounter {
    pub(crate) fn new(vfs: Arc<Vfs>) -> Self {
        LightCounter(Shared { vfs, defs: OnceLock::new(), models: Mutex::new(HashMap::new()), done: Mutex::new(Vec::new()), log: false })
    }

    /// World positions of the lights (flares not counted) the sector's models carry.
    pub(crate) fn positions(&self, pkg: &SectorPackage) -> Vec<[f64; 3]> {
        self.0.sector(pkg).0.iter().map(|l| l.light.position).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec render-frame.md L2e worked example: 6,500 lm, hue 41, saturation 54, spot 5 to 130 degrees.
    #[test]
    fn record_colour_matches_the_worked_example() {
        let omega = 0.5 * (2.0 * std::f32::consts::PI * (1.0 - (2.5f32).to_radians().cos()) + 2.0 * std::f32::consts::PI * (1.0 - (65.0f32).to_radians().cos()));
        assert!((omega - 1.8169).abs() < 1e-3, "omega {omega}");
        let c = record_colour([6500.0, 41.0, 54.0], omega);
        for (got, want) in c.iter().zip([1.642, 1.074, 0.294]) {
            assert!((got - want).abs() / want < 0.01, "{c:?}");
        }
    }

    #[test]
    fn randomisation_stays_in_the_stock_ranges() {
        for i in 0..200 {
            let u = unit_triple([i as f64 * 7.3, 1.0, -(i as f64)]);
            let r = randomise([1000.0, 41.0, 54.0], u);
            assert!((800.0..=1000.0).contains(&r[0]) && (39.0..=43.0).contains(&r[1]) && (44.0..=64.0).contains(&r[2]), "{r:?}");
        }
        assert_eq!(unit_triple([1.0, 2.0, 3.0]), unit_triple([1.0, 2.0, 3.0]));
    }

    #[test]
    fn absent_forward_distance_defaults_to_true() {
        assert!(forward_distance(None, true));
        assert!(!forward_distance(None, false));
        assert!(forward_distance(Some(" true "), false));
        assert!(!forward_distance(Some("false"), true));
    }

    #[test]
    fn lux_spots_have_no_distance_term_and_lumen_lights_are_inverse_square() {
        let mut d = LightDef { setup: Setup::Lux, diffuse: [0.0; 3], ambient: [0.0; 3], omega: 1.0, range: 20.0, cut: 5.0, cos_inner: 1.0, cos_outer: 0.5, spot: true, forward: false, fade: None };
        assert_eq!(falloff_flags(&d), 4);
        d.spot = false;
        assert_eq!(falloff_flags(&d), 0);
        d.setup = Setup::Lumen;
        assert_eq!(falloff_flags(&d), 1);
    }
}
