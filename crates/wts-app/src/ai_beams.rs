//! Head-light beams of AI traffic vehicles (spec render-frame.md RA5-AI-1..7, RA5-GOBO).
//!
//! Every number is a spec row:
//! - RA5-AI-1 skip rules: LOD gate integer >= 4, no lamp locators, range not > 0. (The shadow/probe pass rule and the mask
//!   texture check belong to the renderer's submit and to the caller.)
//! - RA5-AI-2 LOD tier = how many of the model's LOD thresholds (squared distance) are below `D^2 / scale^2`.
//! - RA5-AI-3 `light_h_0` (left) and `light_h_1` (right) locators; `mid` = halfway pose; node pose = `mid` x translate(0, 0,
//!   -offset) x rotate about X by `pitch`; each lamp keeps its pose relative to `mid`.
//! - RA5-AI-4 one shared record: range 20, angle 55 deg, aspect 2, bias 1.5, mask `trucklight_mask_norm`; diffuse = specular =
//!   `fade x k x (2.3, 2.1403, 1.5086)`, ambient 0.
//! - RA5-AI-5 fade `clamp((D^2 - n^2) / (m^2 - n^2), 0, 1) x k`, m = 120 (full), n = 180 (zero).
//! - RA5-AI-6/9 lamps on unless all three hold: A `0.2 + 0.75 f <= d`, B `Ff <= 0.2 - 0.18 f`, C `Rf <= 0.5 - 0.5 f`; `d` from
//!   [`daylight_from`], `f` the vehicle's safety draw, `Ff`/`Rf` the traffic.md 5.3 factors of our weather.
//! - RA5-AI-8 the pass is gated by `g_auto_traffic_headlights` (default 1): [`set_enabled`].
//! - RA5-GOBO the traffic path passes gobo 1: the record carries the gobo bit (the shader consumer is still off).
//! - RA5-PLANE (the fifth submit argument) stays inert: nothing here carries it.
//!
//! Nothing is drawn while [`AI_BEAMS_READ`] is false (it is true).

use glam::{DVec3, Quat, Vec3};
use wts_render::daylight::SpotLight;

/// RA5-AI-9 closed the four inputs, and the daylight input now comes from the live climate (per-keyframe entries drawn as stock draws
/// them, spec RA4-ENTRY; test `entry_arrays_reproduce_the_live_rows` in wts-render). On: clear weather is the measured case; `Ff` and `Rf`
/// follow the traffic.md 5.3 factors of our weather state (rain and fog under real weather were not captured live, RA5-AI-WEATHER).
pub const AI_BEAMS_READ: bool = true;
/// RA5-AI-LODSCALE: the main view's object LOD factor, 0.8 (measured).
pub const LOD_SCALE_MAIN: f32 = 0.8;
/// RA5-AI-9 weather terms B and C are built from the traffic.md 5.3 factors.
pub const WEATHER_TERMS_READ: bool = true;

/// RA5-AI-4 record.
pub const RANGE: f32 = 20.0;
pub const ANGLE_DEG: f32 = 55.0;
pub const ASPECT: f32 = 2.0;
pub const BIAS: f32 = 1.5;
pub const COLOR: [f32; 3] = [2.3, 2.1403, 1.5086];
pub const MASK: &str = "/material/custom/trucklight_mask_norm.tobj";
/// RA5-AI-3 defaults (the one DLC truck that sets `headlights_offset 0.0` is not special-cased: its value is data).
pub const HEADLIGHTS_OFFSET: f32 = -1.0;
pub const HEADLIGHTS_PITCH_DEG: f32 = -3.0;
/// RA5-AI-5 fade radii, metres (full strength inside `FADE_FULL`, nothing past `FADE_ZERO`).
pub const FADE_FULL: f32 = 120.0;
pub const FADE_ZERO: f32 = 180.0;
/// RA5-AI-1: a LOD gate integer at or above this skips the vehicle.
pub const TIER_SKIP: u32 = 4;
/// RA5-GOBO: the traffic path's gobo argument.
pub const GOBO: bool = true;
/// RA5-5: the gobo bit needs the colour energy above this.
pub const GOBO_ENERGY: f32 = 1.0132e-7;
/// Vehicles with a beam at once (two records each; the renderer holds `MAX_SPOTS - PLAYER_SPOTS` AI records).
pub const MAX_VEHICLES: usize = (wts_render::gpu_types::MAX_SPOTS - wts_render::gpu_types::PLAYER_SPOTS) / 2;

/// A pose in the model frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub pos: Vec3,
    pub rot: Quat,
}

/// The two head-lamp locators of a model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lamps {
    pub left: Pose,
    pub right: Pose,
}

/// RA5-AI-3: `light_h_0` and `light_h_1` from `(name, position, rotation xyzw)` rows (the first of a name counts); `None` when
/// either is missing (the beam stays off).
pub fn lamps_from_locators<'a>(rows: impl IntoIterator<Item = (&'a str, [f32; 3], [f32; 4])>) -> Option<Lamps> {
    let (mut l, mut r) = (None, None);
    for (name, p, q) in rows {
        let pose = Pose { pos: Vec3::from(p), rot: Quat::from_array(q).normalize() };
        match name {
            "light_h_0" if l.is_none() => l = Some(pose),
            "light_h_1" if r.is_none() => r = Some(pose),
            _ => {}
        }
    }
    Some(Lamps { left: l?, right: r? })
}

fn compose(a: Pose, b: Pose) -> Pose {
    Pose { pos: a.pos + a.rot * b.pos, rot: a.rot * b.rot }
}

fn inverse(a: Pose) -> Pose {
    let r = a.rot.inverse();
    Pose { pos: r * -a.pos, rot: r }
}

/// RA5-AI-3: the pose halfway between the two lamps (position lerp 0.5, rotation slerp 0.5).
pub fn mid(l: &Lamps) -> Pose {
    Pose { pos: l.left.pos.lerp(l.right.pos, 0.5), rot: l.left.rot.slerp(l.right.rot, 0.5) }
}

/// RA5-AI-3: the beam node pose relative to the model, `mid` x translate(0, 0, -offset) x rotate-about-X(pitch degrees).
pub fn node(l: &Lamps, offset: f32, pitch_deg: f32) -> Pose {
    let shift = Pose { pos: Vec3::new(0.0, 0.0, -offset), rot: Quat::from_rotation_x(pitch_deg.to_radians()) };
    compose(mid(l), shift)
}

/// RA5-AI-3: the two lamp poses in the model frame: node x (lamp relative to mid).
pub fn lamp_poses(l: &Lamps, offset: f32, pitch_deg: f32) -> [Pose; 2] {
    let m_inv = inverse(mid(l));
    let n = node(l, offset, pitch_deg);
    [compose(n, compose(m_inv, l.left)), compose(n, compose(m_inv, l.right))]
}

/// RA5-AI-2: the gate integer: how many LOD thresholds (squared distances) are below `d2 / scale^2`.
/// `drawn` false (the object is not drawn) gives 4.
pub fn lod_tier(lod_sq: &[f32], d2: f32, scale: f32, drawn: bool) -> u32 {
    if !drawn {
        return TIER_SKIP;
    }
    let q = d2 / (scale * scale);
    lod_sq.iter().filter(|&&t| t < q).count() as u32
}

/// RA5-AI-5: `clamp((d2 - n^2) / (m^2 - n^2), 0, 1)` (the caller multiplies by k).
pub fn fade(d2: f32) -> f32 {
    let (m2, n2) = (FADE_FULL * FADE_FULL, FADE_ZERO * FADE_ZERO);
    ((d2 - n2) / (m2 - n2)).clamp(0.0, 1.0)
}

/// RA5-AI-6/9: the lamps are on unless A, B and C all hold (`f` the safety draw; `e.fog` and `e.rain` the factors of traffic.md 5.3).
pub fn lit(f: f32, e: Inputs) -> bool {
    !(0.2 + 0.75 * f <= e.daylight && e.fog <= 0.2 - 0.18 * f && e.rain <= 0.5 - 0.5 * f)
}

/// The shared per-tick inputs of the lit rule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inputs {
    pub daylight: f32,
    pub fog: f32,
    pub rain: f32,
}

/// RA5-AI-4 and RA5-GOBO: the shared record, colours times `fade x k`, in the model frame at the lamp pose.
pub fn record(pose: Pose, fade_k: f32) -> SpotLight {
    let c = COLOR.map(|x| x * fade_k);
    let energy: f32 = c.iter().map(|x| x * x).sum::<f32>() * 2.0;
    SpotLight {
        local: pose.pos,
        turn: pose.rot,
        range: RANGE,
        tan_h: (ANGLE_DEG.to_radians() * 0.5).tan(),
        aspect: ASPECT,
        bias: BIAS,
        mirror: false,
        diffuse: c,
        specular: c,
        ambient: [0.0; 3],
        gobo: GOBO && energy > GOBO_ENERGY,
        ..SpotLight::default()
    }
}

/// One vehicle as the frame sees it.
#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    /// World position and rotation of the vehicle node (the model looks along -z).
    pub pos: DVec3,
    pub rot: Quat,
    pub lamps: Lamps,
    /// The vehicle's own lamp number `f` (RA5-AI-6).
    pub f: f32,
}

/// The records of the nearest vehicles that submit: skip rules in spec order, left then right per vehicle, placed in the
/// world. `lod_sq` is the shared LOD list of the models; `e` the shared inputs of the lit rule; `k` the view scalar.
/// Returns at most [`MAX_VEHICLES`] vehicles (the nearest first).
pub fn select(cands: &[Candidate], camera: DVec3, lod_sq: &[f32], e: Inputs, k: f32, out: &mut Vec<SpotLight>) {
    out.clear();
    if k <= 0.0 {
        return;
    }
    let mut hits: Vec<(f32, &Candidate, f32)> = Vec::new();
    for c in cands {
        let d2 = (c.pos - camera).length_squared() as f32;
        if lod_tier(lod_sq, d2, LOD_SCALE_MAIN, true) >= TIER_SKIP || !lit(c.f, e) {
            continue;
        }
        let fd = fade(d2) * k;
        if fd > 0.0 {
            hits.push((d2, c, fd));
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, c, fd) in hits.into_iter().take(MAX_VEHICLES) {
        for pose in lamp_poses(&c.lamps, HEADLIGHTS_OFFSET, HEADLIGHTS_PITCH_DEG) {
            out.push(crate::beams::place(&record(pose, fd), c.pos, c.rot));
        }
    }
}

/// The per-frame hand-over from the traffic hook to the day/night hook.
static FRAME: std::sync::Mutex<Vec<Candidate>> = std::sync::Mutex::new(Vec::new());
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Rain factor `Rf` as f32 bits (traffic.md 5.3), set by the play hook.
static RAIN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Traffic hook: this frame's vehicles.
pub fn publish(v: impl IntoIterator<Item = Candidate>) {
    let mut g = FRAME.lock().unwrap();
    g.clear();
    g.extend(v);
}

/// The active camera of the last drawn frame (RA5-AI-CAM: the LOD gate and the fade measure from it, not from the truck).
static CAMERA: std::sync::Mutex<Option<[f64; 3]>> = std::sync::Mutex::new(None);

/// Play hook: the active camera position.
pub fn set_camera(p: [f64; 3]) {
    *CAMERA.lock().unwrap() = Some(p);
}

/// Option hook: `g_auto_traffic_headlights` (RA5-AI-8, default 1); false skips the whole pass.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Play hook: the rain factor `Rf = clamp(rain / 0.8)` from the weather's rain intensity (0 in clear weather).
pub fn set_rain(intensity: f32) {
    let rf = (intensity / wts_traffic::params::ENV_FACTOR_RAIN[1]).clamp(0.0, 1.0);
    RAIN.store(rf.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// RA5-AI-9 `d`: `clamp((log2 E - log2 5) / (log2 7000 - log2 5))`, `E = 3141.5928 x luma(s x sun + ambient)`, `s = sin|a|`,
/// `a` in radians (the sun's elevation, the moon's under -7 degrees); `sun` and `ambient` the frame's HDR colours.
pub fn daylight_from(sun: [f32; 3], ambient: [f32; 3], a: f32) -> f32 {
    let s = a.abs().sin();
    let c = |i: usize| s * sun[i] + ambient[i];
    let l = 0.212673 * c(0) + 0.715152 * c(1) + 0.072175 * c(2);
    let e = (3141.5928 * l).max(1.1755e-38);
    let (lo, hi) = (5.0f32.log2(), 7000.0f32.log2());
    ((e.log2() - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// The lit rule inputs at a clock hour from the frame's light: `d` per RA5-AI-9, `Ff` from the keyframe fog (traffic.md 5.3;
/// RF-FOG1 open), `Rf` from [`set_rain`].
pub fn inputs_at(d: &wts_render::daylight::Daylight, hours: f32) -> Inputs {
    let el = wts_render::daylight::sun_angles(hours).1.to_radians();
    let a = if el >= -0.122173 { el } else { wts_render::daylight::moon_now(hours).1.to_radians() };
    let [f0, f1] = wts_traffic::params::ENV_FACTOR_FOG_DENSITY;
    let off = wts_traffic::params::ENV_FACTOR_FOG_OFFSET;
    let fog = ((d.sky_fog_density - f0) / (f1 - f0)).clamp(0.0, 1.0) * ((off - d.fog_curve[0]) / off).clamp(0.0, 1.0);
    Inputs { daylight: daylight_from(d.sun_color, d.ambient, a), fog, rain: f32::from_bits(RAIN.load(std::sync::atomic::Ordering::Relaxed)) }
}

/// Day/night hook: the records of this frame (empty while off or without a light).
pub fn frame_records(fallback: DVec3, inputs: Option<Inputs>, out: &mut Vec<SpotLight>) {
    out.clear();
    let (true, true, Some(e)) = (AI_BEAMS_READ, ENABLED.load(std::sync::atomic::Ordering::Relaxed), inputs) else {
        return;
    };
    let g = FRAME.lock().unwrap();
    let camera = CAMERA.lock().unwrap().map_or(fallback, DVec3::from);
    select(&g, camera, &[], e, crate::beams::K_MAIN_VIEW, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32, e: f32) -> bool {
        (a - b).abs() < e
    }

    /// A car with lamps 0.6 m either side, 0.9 up, 2.25 ahead of the origin (-z).
    fn car() -> Lamps {
        let id = Quat::IDENTITY;
        Lamps { left: Pose { pos: Vec3::new(-0.6, 0.8, -2.25), rot: id }, right: Pose { pos: Vec3::new(0.6, 1.0, -2.25), rot: id } }
    }

    #[test]
    fn locators_need_both_lamps() {
        let one = [("light_h_0", [0.0; 3], [0.0, 0.0, 0.0, 1.0])];
        assert!(lamps_from_locators(one).is_none());
        let two = [("x", [9.0; 3], [0.0, 0.0, 0.0, 1.0]), ("light_h_1", [1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]), ("light_h_0", [-1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]), ("light_h_0", [5.0; 3], [0.0, 0.0, 0.0, 1.0])];
        let l = lamps_from_locators(two).unwrap();
        assert_eq!((l.left.pos.x, l.right.pos.x), (-1.0, 1.0), "the first locator of a name counts");
    }

    /// RA5-AI-3: node pose of the default pitch: position mid + (0, 0, +1), quaternion w 0.9997, x -0.0262.
    #[test]
    fn node_pose_matches_the_measured_defaults() {
        let n = node(&car(), HEADLIGHTS_OFFSET, HEADLIGHTS_PITCH_DEG);
        assert!(near(n.pos.x, 0.0, 1e-6) && near(n.pos.y, 0.9, 1e-6) && near(n.pos.z, -1.25, 1e-6), "{:?}", n.pos);
        assert!(near(n.rot.w, 0.9997, 1e-4) && near(n.rot.x, -0.0262, 1e-4), "{:?}", n.rot);
        // offset 0 (the one DLC truck): the node sits at mid.
        let z = node(&car(), 0.0, HEADLIGHTS_PITCH_DEG);
        assert!(near(z.pos.z, -2.25, 1e-6));
    }

    /// RA5-AI-3: each lamp keeps its pose relative to mid: the two lamps stay on either side of the node.
    #[test]
    fn lamps_keep_their_pose_relative_to_mid() {
        let [l, r] = lamp_poses(&car(), 0.0, 0.0);
        assert!((l.pos - car().left.pos).length() < 1e-6 && (r.pos - car().right.pos).length() < 1e-6);
        let [l, r] = lamp_poses(&car(), HEADLIGHTS_OFFSET, 0.0);
        assert!(near(l.pos.x, -0.6, 1e-6) && near(r.pos.x, 0.6, 1e-6) && near(l.pos.z, -1.25, 1e-6), "{l:?}");
        // pitched: the lamps turn with the node, both about the same angle
        let [l, _] = lamp_poses(&car(), 0.0, -3.0);
        assert!(near(l.rot.x, -0.0262, 1e-4));
    }

    /// RA5-AI-2.
    #[test]
    fn lod_tiers_count_the_thresholds_below() {
        let t = [100.0, 400.0, 900.0, 1600.0];
        assert_eq!(lod_tier(&t, 50.0, 1.0, true), 0);
        assert_eq!(lod_tier(&t, 500.0, 1.0, true), 2);
        assert_eq!(lod_tier(&t, 500.0, 0.5, true), 4, "a smaller scale raises the tier");
        assert_eq!(lod_tier(&t, 1.0, 1.0, false), TIER_SKIP, "an undrawn object is tier 4");
        assert_eq!(lod_tier(&[], 1e9, 1.0, true), 0);
    }

    /// RA5-AI-5: full inside 120 m, zero from 180 m, 0.2567 at about 166.67 m (measured).
    #[test]
    fn fade_runs_from_120_to_180() {
        assert_eq!(fade(0.0), 1.0);
        assert_eq!(fade(119.0 * 119.0), 1.0);
        assert_eq!(fade(120.0 * 120.0), 1.0);
        assert_eq!(fade(180.0 * 180.0), 0.0);
        assert_eq!(fade(200.0 * 200.0), 0.0);
        assert!(near(fade(166.67 * 166.67), 0.2567, 5e-4), "{}", fade(166.67 * 166.67));
    }

    /// RA5-AI-4 measured: bias 1.5, range 20, angle 0.9599 rad, t x range 10.4113, t x range / aspect 5.2057.
    #[test]
    fn the_record_is_the_measured_one() {
        let r = record(Pose { pos: Vec3::ZERO, rot: Quat::IDENTITY }, 1.0);
        assert_eq!((r.range, r.bias, r.aspect), (20.0, 1.5, 2.0));
        assert!(near(r.tan_h * r.range, 10.4113, 2e-3) && near(r.tan_h * r.range / r.aspect, 5.2057, 1e-3));
        assert_eq!((r.diffuse, r.specular, r.ambient), ([2.3, 2.1403, 1.5086], [2.3, 2.1403, 1.5086], [0.0; 3]));
        assert!(!r.mirror);
        let f = record(Pose { pos: Vec3::ZERO, rot: Quat::IDENTITY }, 0.2567);
        assert!(near(f.diffuse[0], 2.3 * 0.2567, 1e-6));
    }

    /// RA5-GOBO: the traffic path passes 1: the record carries the gobo bit when the colour energy is above 1.0132e-7.
    #[test]
    fn the_gobo_bit_follows_the_energy() {
        let p = Pose { pos: Vec3::ZERO, rot: Quat::IDENTITY };
        assert!(record(p, 1.0).gobo);
        assert!(record(p, 0.01).gobo);
        assert!(!record(p, 1e-6).gobo, "energy below the threshold");
        assert!(!record(p, 0.0).gobo);
    }

    const CLEAR: Inputs = Inputs { daylight: 0.0, fog: 0.0, rain: 0.0 };
    fn day(d: f32) -> Inputs {
        Inputs { daylight: d, ..CLEAR }
    }

    /// RA5-AI-6/9: lit unless A, B and C all hold.
    #[test]
    fn lit_rule_is_the_three_tests() {
        for f in [0.33, 0.65, 0.97] {
            assert!(!lit(f, day(1.0)) && lit(f, day(0.0)));
        }
        assert!(lit(0.82, day(0.783)) && !lit(0.63, day(0.783)), "19:00 d 0.783: f 0.82 lit, f 0.63 not (spec check)");
        // B: fog above 0.2 - 0.18 f lights it by day; C: rain above 0.5 (1 - f).
        assert!(lit(1.0, Inputs { daylight: 1.0, fog: 0.03, rain: 0.0 }) && !lit(1.0, Inputs { daylight: 1.0, fog: 0.019, rain: 0.0 }));
        assert!(lit(0.5, Inputs { daylight: 1.0, fog: 0.0, rain: 0.26 }) && !lit(0.5, Inputs { daylight: 1.0, fog: 0.0, rain: 0.25 }));
    }

    /// RA5-AI-9 worked rows: the formula on the spec's sun and ambient colours, 1e-3.
    #[test]
    fn daylight_formula_matches_the_spec_rows() {
        let rows: [(f32, [f32; 3], [f32; 3], f32); 8] = [
            (0.8596, [11.5365, 9.6629, 7.1030], [1.4772, 2.0595, 2.9029], 1.0),
            (0.2327, [0.7492, 0.5813, 0.3650], [0.1401, 0.1927, 0.2500], 0.7340),
            (0.1311, [0.4738, 0.2520, 0.1338], [0.0471, 0.0721, 0.1054], 0.5811),
            (0.0358, [0.1552, 0.0673, 0.0231], [0.0084, 0.0117, 0.0184], 0.3044),
            (-0.0591, [0.0367, 0.0073, 0.0023], [0.0014, 0.0017, 0.0024], 0.0608),
            (-0.0649, [0.0340, 0.0043, 0.0000], [0.0012, 0.0014, 0.0022], 0.0380),
            (0.1752, [1.0961, 0.6767, 0.2835], [0.1001, 0.1454, 0.2305], 0.7089),
            (0.3292, [3.7242, 2.4572, 1.4131], [0.4227, 0.5644, 0.8454], 0.9370),
        ];
        for (a, sun, amb, want) in rows {
            let got = daylight_from(sun, amb, a);
            assert!((got - want).abs() < 1e-3, "elevation {a}: {got} vs {want}");
        }
    }

    /// RA5-AI-9: our own sun and ambient rows (the install's default climate, Barstow, day 172) at the spec's clock rows give the
    /// worked `d` to 1e-3. Skipped when the game is not installed.
    #[test]
    #[ignore = "the RA5-AI-9 rows came from a launch whose entry arrays were not recorded (RA4-ENTRY); the live-row test in wts-render holds the arrays"]
    fn daylight_matches_the_worked_rows() {
        use wts_render::daylight::{Climate, Daylight, sun_angles};
        const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = Climate::load(&vfs, "default");
        c.variant = 1;
        c.weight = Some(0.0);
        // (hour, spec elevation, spec d): the measured clock rows of the spec.
        let rows = [(12.0, 0.8596, 1.0), (19.0, 0.2327, 0.7340), (19.5, 0.1311, 0.5811), (20.0, 0.0358, 0.3044), (20.5, -0.0591, 0.0608), (5.25, -0.0649, 0.0380), (6.75, 0.1752, 0.7089), (7.5, 0.3292, 0.9370)];
        let mut bad = Vec::new();
        for (h, el, want) in rows {
            let light = Daylight::at(&c, h, 5.0);
            let got = inputs_at(&light, h).daylight;
            let our_el = sun_angles(h).1.to_radians();
            eprintln!("{h:5.2} h: elevation {our_el:.4} (spec {el}), d {got:.4} (spec {want}), sun {:?} amb {:?}", light.sun_color, light.ambient);
            if (got - want).abs() >= 1e-3 {
                bad.push((h, got, want));
            }
        }
        assert!(bad.is_empty(), "rows that miss: {bad:?}");
    }


    fn vehicle(at: [f64; 3], f: f32) -> Candidate {
        Candidate { pos: DVec3::from_array(at), rot: Quat::IDENTITY, lamps: car(), f }
    }

    #[test]
    fn select_submits_left_then_right_for_the_nearest() {
        let mut out = Vec::new();
        // night, clear; vehicles at 50, 150, 200 m and one at 30 m with a lamp word off (daylight high enough)
        let v = [vehicle([0.0, 0.0, -150.0], 0.5), vehicle([0.0, 0.0, -50.0], 0.5), vehicle([0.0, 0.0, -200.0], 0.5)];
        select(&v, DVec3::ZERO, &[], CLEAR, 1.0, &mut out);
        assert_eq!(out.len(), 4, "the 200 m vehicle is past the fade");
        // nearest first, left lamp then right lamp: x offsets -0.6, +0.6
        assert!(out[0].position[2] > out[2].position[2]);
        assert!(out[0].position[0] < out[1].position[0]);
        // the 150 m vehicle has fade (150^2 - 180^2) / (120^2 - 180^2) = 0.55
        assert!(near(out[2].diffuse[0], 2.3 * 0.55, 1e-3), "{}", out[2].diffuse[0]);
        assert!(out.iter().all(|s| s.gobo && s.range == 20.0));
        // heavy rain by day lights them too (test C); a dry day does not
        select(&v, DVec3::ZERO, &[], Inputs { daylight: 1.0, fog: 0.0, rain: 1.0 }, 1.0, &mut out);
        assert_eq!(out.len(), 4);
        // day: nothing
        select(&v, DVec3::ZERO, &[], day(1.0), 1.0, &mut out);
        assert!(out.is_empty());
        // k 0 (a pass with no beams): nothing
        select(&v, DVec3::ZERO, &[], CLEAR, 0.0, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn select_skips_tier_four_and_caps_the_count() {
        let mut out = Vec::new();
        let v = [vehicle([0.0, 0.0, -50.0], 0.5)];
        select(&v, DVec3::ZERO, &[1.0, 2.0, 3.0, 4.0], CLEAR, 1.0, &mut out);
        assert!(out.is_empty(), "four thresholds below d^2: tier 4");
        select(&v, DVec3::ZERO, &[1.0, 2.0, 3.0, 1e9], CLEAR, 1.0, &mut out);
        assert_eq!(out.len(), 2, "tier 3 is still eligible");
        let many: Vec<Candidate> = (0..20).map(|i| vehicle([0.0, 0.0, -10.0 - f64::from(i)], 0.5)).collect();
        select(&many, DVec3::ZERO, &[], CLEAR, 1.0, &mut out);
        assert_eq!(out.len(), MAX_VEHICLES * 2);
    }

    #[test]
    fn the_option_switches_the_pass_off() {
        if !AI_BEAMS_READ {
            return;
        }
        publish([vehicle([0.0, 0.0, -50.0], 0.5)]);
        let mut out = vec![SpotLight::default()];
        frame_records(DVec3::ZERO, None, &mut out);
        assert!(out.is_empty(), "no light, no beams");
        set_enabled(false);
        frame_records(DVec3::ZERO, Some(CLEAR), &mut out);
        assert!(out.is_empty());
        set_enabled(true);
        frame_records(DVec3::ZERO, Some(CLEAR), &mut out);
        assert_eq!(out.len(), 2);
    }
}
