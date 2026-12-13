//! The truck's mirrors in `ots play` (docs/mirrors.md).
//!
//! The game marks mirror glass by its texture: a material whose base texture is
//! `/material/environment/close_mirror_reflection.tobj` (the mirror on the driver's
//! side) or `far_mirror_reflection.tobj` (the other side) is glass the engine paints
//! a view behind the truck on. That is read from the truck's own material files at
//! load; the SCS modding wiki has no page on mirrors. Each glass face covers the
//! texture once. On the Kenworth W900 only the seat model's mirror has such glass;
//! the outside model's glass is a plain grey material.
//!
//! One view per glass face. Its camera is the mirror model's locator `cam_d`
//! (driver's side) or `cam_p`: it sits at the glass and looks behind the truck,
//! turned outward. The picture's angle is not in the files; the slot data (R28) sets it
//! against one stock picture. A truck without those locators gets a view fitted
//! from the driver's eye instead ([`fit`]): every glass vertex reflects the eye's
//! sight line about its normal and the view covers those reflected lines.
//!
//! The renderer draws the views into one sheet (`wts_render::mirrors`) and the
//! glass shows its part of the sheet through its own texture coordinates, left and
//! right swapped as a mirror does. The seat model's glass is kept drawn in the
//! outside views too, so the chase camera sees working mirrors.
//!
//! Switches, all for checks: `OTS_MIRRORS=0` turns the feature off, `OTS_MIRROR_M`
//! sets how far the mirrors draw in metres (80, the stock `r_mirror_view_distance`
//! default), `OTS_MIRROR_FOV=H,V` the picture's angles in degrees,
//! `OTS_MIRROR_CAMS=fit` uses the fitted views, `OTS_MIRROR_LOOK=DEG` turns the
//! seat camera for pictures of the mirrors.

use std::collections::HashMap;
use std::sync::OnceLock;

use glam::{DMat3, DVec3, Mat3, Quat, Vec3};
use wts_cook::CookedMesh;
use wts_render::gpu_types::MAT_MIRROR;
use wts_render::{GpuTimes, MAX_MIRRORS, MirrorView, Renderer, SharedChunk, SharedMaterial};

/// Which mirror a base texture stands for: 0 the main mirror, 1 the driver_side-angle one.
pub(super) fn kind_of(texture: Option<&str>) -> Option<u32> {
    let t = texture?;
    if t.ends_with("/environment/far_mirror_reflection.tobj") {
        Some(0)
    } else if t.ends_with("/environment/close_mirror_reflection.tobj") {
        Some(1)
    // The round lower glasses (specs/mirror-cameras.md 1 and 3, slots 1 and 3) have no view of their own yet: bit 2 marks them,
    // they show their side's main view through their own texture coordinates and do not take part in fitting it.
    } else if t.ends_with("/environment/far_s_mirror_reflection.tobj") {
        Some(2)
    } else if t.ends_with("/environment/close_s_mirror_reflection.tobj") {
        Some(3)
    } else {
        None
    }
}

pub(super) fn enabled() -> bool {
    std::env::var("OTS_MIRRORS").map_or(true, |v| v.trim() != "0")
}

/// One glass face in the chassis frame (+X right, +Y up, -Z forward).
#[derive(Clone, Debug)]
pub(super) struct Glass {
    driver_side: bool,
    /// The round lower glass (slots 1 and 3 of specs/mirror-cameras.md), not the main one.
    small: bool,
    /// From a model drawn only from the driver's seat.
    inside: bool,
    /// Position, unit normal, texture coordinate.
    points: Vec<(Vec3, Vec3, [f32; 2])>,
}

fn oct_decode(packed: u32) -> Vec3 {
    let f = |v: u32| f32::from(v as u16 as i16) / 32767.0;
    let (mut x, mut y) = (f(packed & 0xffff), f(packed >> 16));
    let z = 1.0 - x.abs() - y.abs();
    if z < 0.0 {
        let (ox, oy) = (x, y);
        x = (1.0 - oy.abs()) * ox.signum();
        y = (1.0 - ox.abs()) * oy.signum();
    }
    Vec3::new(x, y, z).normalize_or_zero()
}

/// What a truck's models hold for its mirrors.
#[derive(Clone, Debug, Default)]
pub(super) struct Found {
    glass: Vec<Glass>,
    /// The mirror model's camera locators in the chassis frame: `cam_d` (driver's side), `cam_p`, `cam_ds` and `cam_ps` (the lower round glasses).
    cams: [Option<(Vec3, Quat)>; 4],
    /// Per material: its mirror kind.
    kinds: Vec<Option<bool>>,
    /// The seat model's glass, each kind on an instance of its own so it can stay drawn in the
    /// outside views: instance, the part's instance, place, basis, kind.
    own: Vec<(usize, u32, Vec3, Mat3, bool)>,
}

impl Found {
    /// The instance a draw goes on: the part's own, or for the seat model's glass one made for it.
    pub(super) fn instance(&mut self, chunk: &mut SharedChunk, part: u32, material: u32, inside: bool, pos: Vec3, basis: Mat3) -> u32 {
        let Some(&Some(kind)) = self.kinds.get(material as usize).filter(|_| inside) else { return part };
        if let Some(o) = self.own.iter().find(|o| o.1 == part && o.4 == kind) {
            return o.0 as u32;
        }
        let i = chunk.instance(pos.to_array(), basis.to_cols_array_2d());
        self.own.push((i as usize, part, pos, basis, kind));
        i
    }
}

/// The mirror glass and camera locators of the placed parts: `parts` gives each part's mesh number,
/// place, whether it is drawn only from the seat, and its draws (submesh, material).
pub(super) fn find<'a>(meshes: &[&CookedMesh], materials: &[SharedMaterial], locators: &HashMap<String, (Vec3, Quat)>, parts: impl Iterator<Item = (u32, Vec3, Quat, bool, &'a [(u32, u32)])>) -> Found {
    let mut out: Vec<Glass> = Vec::new();
    for (mesh, pos, rot, inside, draws) in parts {
        for &(submesh, material) in draws {
            let (Some(m), Some(data)) = (materials.get(material as usize), meshes.get(mesh as usize)) else { continue };
            if m.flags & MAT_MIRROR == 0 {
                continue;
            }
            let Some(s) = data.submeshes.get(submesh as usize) else { continue };
            let driver_side = m.shading.k[0] & 1 != 0;
            let small = m.shading.k[0] & 2 != 0;
            for v in data.vertices.iter().skip(s.vertex_base as usize).take(s.vertex_count as usize) {
                let p = pos + rot * Vec3::from_array(v.pos);
                let n = rot * oct_decode(v.normal);
                // One face per kind and side of the truck.
                let at = match out.iter().position(|g| g.driver_side == driver_side && g.small == small && g.inside == inside && g.points[0].0.x.signum() == p.x.signum()) {
                    Some(i) => i,
                    None => {
                        out.push(Glass { driver_side, small, inside, points: Vec::new() });
                        out.len() - 1
                    }
                };
                out[at].points.push((p, n, v.uv));
            }
        }
    }
    let kinds = materials.iter().map(|m| (m.flags & MAT_MIRROR != 0).then_some(m.shading.k[0] & 1 != 0)).collect();
    Found { glass: out, cams: [SLOT_LOCATORS[0], SLOT_LOCATORS[2], SLOT_LOCATORS[1], SLOT_LOCATORS[3]].map(|n| locators.get(n).copied()), kinds, own: Vec::new() }
}

/// A view in the chassis frame.
#[derive(Clone, Copy, Debug)]
struct Fit {
    eye: Vec3,
    forward: Vec3,
    right: Vec3,
    up: Vec3,
    tan: [f32; 4],
    near: f32,
    face: Vec3,
    radius: f32,
    driver_side: bool,
    small: bool,
    uv: [f32; 4],
    rect: [f32; 4],
}

/// Height of the main glass's part of the sheet, 0..1: its target 256 x 512 over the sheet's 256 x 768 column (R31, wts-render `SHEET`).
const MAIN_H: f32 = 512.0 / 768.0;

/// The nine mirror camera slots, in the game's order (cameras-mirrors-complete.md R24): close (driver main), close small,
/// far (passenger main), far small, side, front, front2 (hood), parking back, parking 360.
pub(super) const SLOT_COUNT: usize = 9;
/// Locator names per slot, first set (R24). Slots 7 and 8 also search the vehicle's own model (R25).
pub(super) const SLOT_LOCATORS: [&str; SLOT_COUNT] = ["cam_d", "cam_ds", "cam_p", "cam_ps", "cam_s", "cam_f", "cam_h", "cam_parkbck", "cam_park360"];
/// The second locator set, slots 0 to 6 (R24, used only with `g_phys_mirrors` nonzero, R26).
pub(super) const SLOT_LOCATORS_PHYS: [&str; 7] = ["cam_m_d", "cam_m_ds", "cam_m_p", "cam_m_ps", "cam_m_s", "cam_m_f", "cam_m_h"];
/// `game_data.mirror_fov[slot]`, horizontal degrees, slots 0 to 6 (R28 [data]).
pub(super) const SLOT_FOV: [f32; 7] = [30.0, 90.0, 30.0, 90.0, 60.0, 45.0, 45.0];
/// `mirror_data.mirror_size[slot]` in metres, width x height (R29 [data]); its ratio is the render target's (256 x 512 for 0.2 x 0.4).
pub(super) const SLOT_SIZE: [(f32, f32); 7] = [(0.2, 0.4), (0.2, 0.2), (0.2, 0.4), (0.2, 0.2), (0.3, 0.15), (0.2, 0.2), (0.2, 0.2)];
/// `r_mirror_view_distance` default, metres (R30 [measured]: far 80 m on slots 0 to 2).
pub(super) const VIEW_DISTANCE_M: f32 = 80.0;
/// Near plane of a mirror camera, metres (R30 [code]).
pub(super) const NEAR_M: f32 = 0.1;

/// Vertical fov in degrees from the horizontal one and the target's pixel size: 2 atan(tan(h/2) * th/tw) (R28).
pub(super) fn vertical_fov(h_deg: f32, target: (u32, u32)) -> f32 {
    2.0 * ((h_deg.to_radians() * 0.5).tan() * target.1 as f32 / target.0 as f32).atan().to_degrees()
}

/// A slot's picture, degrees across and up: the locator's own fov property when it carries one above 0, else the slot's data (R28).
pub(super) fn slot_fov(slot: usize, locator_fov: Option<f32>, target: (u32, u32)) -> Option<(f32, f32)> {
    let h = locator_fov.filter(|f| *f > 0.0).or_else(|| SLOT_FOV.get(slot).copied())?;
    Some((h, vertical_fov(h, target)))
}

/// The camera's own far plane: 100 m when its forward is within about 18 degrees of straight up or down
/// (|forward.y| > 0.95), else 500 m (R30 [code]). The mirror view itself is drawn to the view distance.
pub(super) fn camera_far(forward: Vec3) -> f32 {
    if forward.y.abs() > 0.95 { 100.0 } else { 500.0 }
}

/// The locator a slot looks up first (R26): `cam_m_X` only with `g_phys_mirrors` nonzero, the slot's screen switch off
/// and a slot of 0 to 6; the plain name otherwise, and as the fallback when `cam_m_X` is not found. The switches on
/// stock trucks are RUN CM-3, so callers pass `screen_switch` false until that check is back.
pub(super) fn locator_for<T: Copy>(slot: usize, phys_mirrors: bool, screen_switch: bool, find: impl Fn(&str) -> Option<T>) -> Option<T> {
    if phys_mirrors && !screen_switch {
        if let Some(found) = SLOT_LOCATORS_PHYS.get(slot).and_then(|n| find(n)) {
            return Some(found);
        }
    }
    SLOT_LOCATORS.get(slot).and_then(|n| find(n))
}

/// Slot 8's fixed turn: -90 degrees about the x axis, w = 0.70710678, x = -0.70710678 (cameras-mirrors-complete R27 step 1 [code]).
pub(super) const SLOT_8_TURN: Quat = Quat::from_xyzw(-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2);

/// Whether the R26 arc step turns a plain-locator camera. OFF: the live stock read of the stored camera pose (R27c [measured], RUN
/// CM-1, W900 slots 0 and 2) equals the locator rotation, 20 degrees outward; the arc would give about 20 degrees inward.
pub(super) const ARC_STEP_APPLIED: bool = false;

/// The slot's pose (cameras-mirrors-complete R27 [code], RUN MR27): position = the locator position; rotation Q0 = the locator
/// rotation (slot 8: [`SLOT_8_TURN`] instead, assigned), then (only when [`ARC_STEP_APPLIED`], off per R27c [measured]) for a plain `cam_X` locator the R26 arc step A * Q0
/// ([`plain_locator_rotation`], skipped for `cam_m_X`), then times the slot's user rotation on the right (camera * user: the user
/// rotation acts in the camera's own axes). `eye` is the driver's eye in the chassis frame.
pub(super) fn slot_pose(slot: usize, (at, rot): (Vec3, Quat), plain: bool, eye: Vec3, user: Quat) -> (Vec3, Quat) {
    let q0 = if slot == 8 { SLOT_8_TURN } else { rot };
    let q1 = if plain && ARC_STEP_APPLIED { plain_locator_rotation(at, q0, eye) } else { q0 };
    (at, (q1 * user).normalize())
}

/// Decodes the four floats of a save's `user_mirror_rot` entry. STUB (RUN MR27: the field order is not settled; reader-questions.md
/// 2026-12-11 mirror-r27b): only the stock identity (1; 0, 0, 0) is accepted, anything else gives `None` and the caller keeps
/// the identity until the layout is read (open: MR27).
#[allow(dead_code)]
pub(super) fn user_rotation_from_save(raw: [f32; 4]) -> Option<Quat> {
    (raw == [1.0, 0.0, 0.0, 0.0]).then_some(Quat::IDENTITY)
}

/// The rendered fov angles (horizontal, vertical, degrees) for a base fov `b` and the target's aspect `a` = width / height
/// (cameras-mirrors-complete R28 [code], table ocv-mirror2-fov: t = tan(b/2), ty = 0.75 t, tx = t; the wide flag makes tx
/// 1.2 t and the threshold 1.6 instead of 1.3333334; a below the threshold: ty = tx / a, else tx = ty * a).
/// The locator's two optional fixed angles, when above 0, replace the result outright.
pub(super) fn fov_angles(b_deg: f32, aspect: f32, wide: bool, fixed: (f32, f32)) -> (f32, f32) {
    let t = (b_deg.to_radians() * 0.5).tan();
    let (mut tx, mut ty) = if wide { (1.2 * t, 0.75 * t) } else { (t, 0.75 * t) };
    if aspect < if wide { 1.6 } else { 1.333_333_4 } {
        ty = tx / aspect;
    } else {
        tx = ty * aspect;
    }
    let (h, v) = (2.0 * tx.atan().to_degrees(), 2.0 * ty.atan().to_degrees());
    (if fixed.0 > 0.0 { fixed.0 } else { h }, if fixed.1 > 0.0 { fixed.1 } else { v })
}

/// `mirror_fov_extension` as stored on the camera: each of L, R, B, T clamped to 0..25 degrees, kept in radians
/// (value * 0.017453292). Only the physical-mirror projection (mode 2 or 3) reads them; the stock path never does (R29 [code]).
#[allow(dead_code)]
pub(super) fn fov_extension_rad(deg: [f32; 4]) -> [f32; 4] {
    deg.map(|v| v.clamp(0.0, 25.0) * 0.017_453_292)
}

/// The slot's cvar-driven far plane in the mirror pass: `r_mirror_view_distance` as is (80 default, no clamp) unless the
/// camera looks nearly straight up or down, then 20 m (R30 [code]; RUN CM-2 is the picture check at 120 / 200 / 400).
#[allow(dead_code)]
pub(super) fn pass_far(forward: Vec3, view_distance: f32) -> f32 {
    if forward.y.abs() > 0.95 { 20.0 } else { view_distance }
}

/// Where a locator is looked up (R25 [code]): every slot searches the truck's accessory models in order, the first match
/// winning; slots 7 and 8 then also search the vehicle's own model. `phys_mirrors` and `screen_switch` as in [`locator_for`].
#[allow(dead_code)]
pub(super) fn search_locator<T: Copy>(slot: usize, phys_mirrors: bool, screen_switch: bool, accessories: &[&dyn Fn(&str) -> Option<T>], vehicle: &dyn Fn(&str) -> Option<T>) -> Option<T> {
    locator_for(slot, phys_mirrors, screen_switch, |n| accessories.iter().find_map(|f| f(n)).or_else(|| if slot >= 7 { vehicle(n) } else { None }))
}

/// The camera rotation of a slot that used its plain `cam_X` locator, the stock case (R26 pose rule, found 12-10, [code] by
/// read; picture check RUN CM-1): with f the locator's forward (0, 0, -1) turned by its rotation and d the unit vector from
/// the locator to the driver's eye, the camera turns by the shortest arc from f to h = normalize(f + d), so its forward is h.
/// A `cam_m_X` locator (mode 3) keeps its own rotation.
#[allow(dead_code)]
pub(super) fn plain_locator_rotation(at: Vec3, rot: Quat, eye: Vec3) -> Quat {
    let f = rot * -Vec3::Z;
    let Some(d) = (eye - at).try_normalize() else { return rot };
    let Some(h) = (f + d).try_normalize() else { return rot };
    let c = f.cross(h);
    let q = Quat::from_xyzw(c.x, c.y, c.z, f.length() * h.length() + f.dot(h));
    q.normalize() * rot
}

/// Stock render target of each slot 0 to 6 in pixels, width x height (R31 [measured]; slots 4 to 6 are 2:1). Slots 7 and 8
/// have none.
pub(super) const SLOT_TARGET: [(u32, u32); 7] = [(256, 512), (256, 256), (256, 512), (256, 256), (256, 128), (256, 128), (256, 128)];

/// The glass and HUD material name of a target: `<name>_<w>x<h>` (R31 [code]).
#[allow(dead_code)]
pub(super) fn target_material(name: &str, (w, h): (u32, u32)) -> String {
    format!("{name}_{w}x{h}")
}

/// The scale factor the mirror pass writes: min(`r_mirror_scale` * max(`r_scale`, 1), 2) (R31 [code]).
#[allow(dead_code)]
pub(super) fn pass_scale(mirror_scale: f32, r_scale: f32) -> f32 {
    (mirror_scale * r_scale.max(1.0)).min(2.0)
}

/// The pass's target size: ceil(width * x) by ceil(height * y), at least 16 each (R31 [code]); the camera aspect (R28)
/// stays that of the unscaled table size.
#[allow(dead_code)]
pub(super) fn scaled_target((w, h): (u32, u32), sx: f32, sy: f32) -> (u32, u32) {
    ((w as f32 * sx).ceil().max(16.0) as u32, (h as f32 * sy).ceil().max(16.0) as u32)
}

/// Mirror setups per rendered frame: each requested camera once, no throttling (R32 [measured]).
#[allow(dead_code)]
pub(super) fn setups_per_frame(requested: usize) -> usize {
    requested
}

/// The slots the pass is asked for (R33 [code][measured], the per-camera list for cam3 to cam8 is RUN CAM-K8): the seat view
/// asks 0, 1, 2; every other camera only the HUD windows' slots (2 for the right window, 0 for the left).
#[allow(dead_code)]
pub(super) fn requested_slots(seat: bool, hud_windows: [bool; 2]) -> Vec<usize> {
    if seat {
        vec![0, 1, 2]
    } else {
        [(0, hud_windows[0]), (2, hud_windows[1])].iter().filter(|s| s.1).map(|s| s.0).collect()
    }
}

/// The glass colour: `rt.rgb * 2 * vertex_colour` in the glow pass of the flat `eut2.dif.lum` pane (R34 [data][code]).
#[allow(dead_code)]
pub(super) fn glass_rgb(rt: [f32; 3], vertex: [f32; 3]) -> [f32; 3] {
    [rt[0] * 2.0 * vertex[0], rt[1] * 2.0 * vertex[1], rt[2] * 2.0 * vertex[2]]
}

/// The Adjust Mirrors screen (R35 [code][data]): `/ui/set_mirrors.sii`, handler window 1440 x 900 centered, controls "Rotate"
/// and "Zoom". Stub: the step, limits, zoom effect and reset target are RUN CM-4, so only the identity user rotation is used.
#[allow(dead_code)]
pub(super) const ADJUST_WINDOW: (u32, u32) = (1440, 900);

/// Slot pairing for the glass placement step (cameras-mirrors-complete R36a [code]): with the interior's `left_hand_traffic`
/// the left and right main and small slots swap (0 <-> 2, 1 <-> 3); other slots and the default (no stock file sets it) stay.
pub(super) fn pair_slot(slot: usize, left_hand_traffic: bool) -> usize {
    match (left_hand_traffic, slot) {
        (true, 0) => 2,
        (true, 2) => 0,
        (true, 1) => 3,
        (true, 3) => 1,
        _ => slot,
    }
}

/// How a view is drawn (R32, R33): `Forced` every frame whether or not its glass is on screen (a requested mirror), `Culled` only while
/// its glass is in the camera's picture (the live glass the owner asked for beyond the request: chase view, slot 3), `Off` when
/// `r_mirror_group` does not let the pass build the slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Draw {
    Forced,
    Culled,
    Off,
}

/// The draw mode of slot `slot` (R32, R33, R31 eligibility): the seat view forces the requested slots 0, 1, 2 that the group allows.
pub(super) fn draw_mode(seated: bool, slot: usize, group: u32) -> Draw {
    if !group_slots(group, false).contains(&slot) {
        Draw::Off
    } else if requested_slots(seated, [false, false]).contains(&slot) {
        Draw::Forced
    } else {
        Draw::Culled
    }
}

/// Which slots `r_mirror_group` lets the pass build, ascending (R31 per-mirror pass order [code], RUN CM-5 for what each
/// group draws): 0 none; any nonzero 0 and 2, plus 7 and 8 when `parking_switch`; 2 or more adds 4, 5, 6; 3 adds 1 and 3.
#[allow(dead_code)]
pub(super) fn group_slots(group: u32, parking_switch: bool) -> Vec<usize> {
    (0..SLOT_COUNT)
        .filter(|&s| match s {
            0 | 2 => group >= 1,
            7 | 8 => group >= 1 && parking_switch,
            4..=6 => group >= 2,
            _ => group >= 3,
        })
        .collect()
}

/// Mirror option defaults from the cvar constructors (R37 [code], section 6; `g_mirrors_visibility_setup` is
/// `hud_mirror::DEFAULT_SETUP`). `g_phys_mirrors` 0 means stock uses `cam_X` for every mirror (RUN CM-1 covers 1).
pub(super) mod options {
    pub const G_MIRRORS: u8 = 1;
    pub const G_MIRRORS_KEEP_HIDDEN: bool = false;
    pub const G_PHYS_MIRRORS: bool = false;
    pub const R_DEFERRED_MIRRORS: u8 = 1;
    pub const R_MIRROR_SCALE: f32 = 1.0;
    pub const R_MIRROR_VIEW_DISTANCE: f32 = 80.0;
    pub const R_MIRROR_GROUP: u32 = 3;
    pub const G_CAM_PARKING: bool = true;
    /// Options menu: Mirror quality Low / Medium / High, resolution, distance.
    pub const QUALITY: [u8; 3] = [0, 1, 2];
    pub const SCALE: [f32; 3] = [0.5, 1.0, 2.0];
    pub const DISTANCE_M: [f32; 4] = [80.0, 120.0, 200.0, 400.0];
}
/// `g_phys_mirrors` stock value and `left_hand_traffic` stock value (no stock file sets it, R36a): the slot pairing is the identity.
const LEFT_HAND_TRAFFIC: bool = false;

/// Index of slot `s` (0 close, 1 close small, 2 far, 3 far small) in `Found::cams`, which runs driver main, far main, driver small, far small.
fn cam_index(s: usize) -> usize {
    (s >> 1) + 2 * (s & 1)
}

/// The picture of a mirror slot 0 to 3 from the slot data and its target (R28): main glass 30 x 56.37 degrees on 256 x 512,
/// lower glass 90 x 90 on 256 x 256.
fn slot_picture(slot: usize) -> (f32, f32) {
    let (w, h) = SLOT_TARGET[slot];
    fov_angles(SLOT_FOV[slot], w as f32 / h as f32, false, (0.0, 0.0))
}

/// `OTS_MIRROR_LOOK=DEG` turns the seat camera (positive to the right), for pictures of the mirrors.
pub(super) fn look() -> f64 {
    static LOOK: OnceLock<f64> = OnceLock::new();
    *LOOK.get_or_init(|| std::env::var("OTS_MIRROR_LOOK").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0.0))
}

/// The view of a camera locator on the mirror model: it looks along the locator's Z axis,
/// whichever way points behind the truck, and the glass shows the picture left to right swapped.
fn from_locator(g: &Glass, (at, rot): (Vec3, Quat), fov: (f32, f32), rect: [f32; 4]) -> Option<Fit> {
    let n = g.points.len();
    if n < 3 {
        return None;
    }
    // The camera looks along the locator's -Z after the R26 pose rule turned it (cameras-mirrors-complete R26, R27).
    let forward = rot * -Vec3::Z;
    let y = rot * Vec3::Y;
    let right = forward.cross(if y.y >= 0.0 { y } else { -y }).normalize_or_zero();
    if right == Vec3::ZERO {
        return None;
    }
    let up = right.cross(forward);
    let face = g.points.iter().map(|p| p.0).sum::<Vec3>() / n as f32;
    let radius = g.points.iter().map(|p| (p.0 - face).length()).fold(0.0f32, f32::max);
    // Which way the texture runs over the glass: across against the camera's right (a mirror swaps sides), and up.
    let (au, _) = line(g.points.iter().map(|p| (f64::from((p.0 - face).dot(right)), f64::from(p.2[0]))));
    let (av, _) = line(g.points.iter().map(|p| (f64::from((p.0 - face).dot(up)), f64::from(p.2[1]))));
    let (u0, u1) = g.points.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.2[0]), a.1.max(p.2[0])));
    let (v0, v1) = g.points.iter().fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.2[1]), a.1.max(p.2[1])));
    if u1 - u0 < 1e-4 || v1 - v0 < 1e-4 {
        return None;
    }
    // Picture x runs with the camera's right, picture y down.
    let (sx, ox) = if au >= 0.0 { (1.0 / (u1 - u0), -u0 / (u1 - u0)) } else { (-1.0 / (u1 - u0), u1 / (u1 - u0)) };
    let (sy, oy) = if av >= 0.0 { (-1.0 / (v1 - v0), v1 / (v1 - v0)) } else { (1.0 / (v1 - v0), -v0 / (v1 - v0)) };
    let (th, tv) = ((fov.0.to_radians() * 0.5).tan(), (fov.1.to_radians() * 0.5).tan());
    println!(
        "mirrors: {} glass ({}), {n} vertices at {:.2} {:.2} {:.2}, texture {u0:.2}..{u1:.2} x {v0:.2}..{v1:.2}: camera locator at {:.2} {:.2} {:.2}, {:.1} degrees out, {:.1} up, {:.0} x {:.0} degrees",
        if g.driver_side { "driver's" } else { "far" },
        if g.inside { "seat model" } else { "outside model" },
        face.x,
        face.y,
        face.z,
        at.x,
        at.y,
        at.z,
        (forward.x * face.x.signum()).atan2(forward.z).to_degrees(),
        forward.y.asin().to_degrees(),
        fov.0,
        fov.1,
    );
    Some(Fit { eye: at, forward, right, up, tan: [-th, th, -tv, tv], near: NEAR_M, face, radius, driver_side: g.driver_side, small: g.small, uv: [sx, sy, ox, oy], rect })
}

/// Least squares `t = a * x + b`.
fn line(points: impl Iterator<Item = (f64, f64)> + Clone) -> (f64, f64) {
    let n = points.clone().count() as f64;
    let (sx, st) = points.clone().fold((0.0, 0.0), |a, (x, t)| (a.0 + x, a.1 + t));
    let (mx, mt) = (sx / n, st / n);
    let (sxx, sxt) = points.fold((0.0, 0.0), |a, (x, t)| (a.0 + (x - mx) * (x - mx), a.1 + (x - mx) * (t - mt)));
    if sxx < 1e-12 {
        return (0.0, mt);
    }
    let a = sxt / sxx;
    (a, mt - a * mx)
}

fn fit(g: &Glass, eye: Vec3, rect: [f32; 4]) -> Option<Fit> {
    let n = g.points.len();
    if n < 3 {
        return None;
    }
    let face = g.points.iter().map(|p| p.0).sum::<Vec3>() / n as f32;
    let forward = g.points.iter().map(|p| p.1).sum::<Vec3>().normalize_or_zero();
    // The glass must face the driver.
    if forward == Vec3::ZERO || forward.dot(eye - face) <= 0.0 {
        return None;
    }
    let right = forward.cross(Vec3::Y).normalize_or_zero();
    if right == Vec3::ZERO {
        return None;
    }
    let up = right.cross(forward);
    // The reflected sight line at each vertex, and the point nearest all of them.
    let rays: Vec<(DVec3, DVec3)> = g
        .points
        .iter()
        .map(|&(p, nrm, _)| {
            let d = (p - eye).normalize();
            (p.as_dvec3(), (d - 2.0 * d.dot(nrm) * nrm).normalize().as_dvec3())
        })
        .collect();
    let (mut m, mut b) = (DMat3::ZERO, DVec3::ZERO);
    for &(p, r) in &rays {
        let k = DMat3::IDENTITY - DMat3::from_cols(r * r.x, r * r.y, r * r.z);
        m += k;
        b += k * p;
    }
    if m.determinant().abs() < 1e-9 {
        return None;
    }
    let v = (m.inverse() * b).as_vec3();
    // Where each reflected line lands in the view, against the texture coordinate.
    let mut tans = Vec::with_capacity(n);
    for (&(_, r), &(_, _, uv)) in rays.iter().zip(&g.points) {
        let r = r.as_vec3();
        let along = r.dot(forward);
        if along < 0.05 {
            return None;
        }
        tans.push((r.dot(right) / along, r.dot(up) / along, uv));
    }
    let (l, r) = tans.iter().fold((f32::MAX, f32::MIN), |a, t| (a.0.min(t.0), a.1.max(t.0)));
    let (bt, tp) = tans.iter().fold((f32::MAX, f32::MIN), |a, t| (a.0.min(t.1), a.1.max(t.1)));
    if r - l < 1e-4 || tp - bt < 1e-4 {
        return None;
    }
    let (ax, bx) = line(tans.iter().map(|t| (f64::from(t.2[0]), f64::from(t.0))));
    let (ay, by) = line(tans.iter().map(|t| (f64::from(t.2[1]), f64::from(t.1))));
    let (ax, bx, ay, by) = (ax as f32, bx as f32, ay as f32, by as f32);
    let worst = tans.iter().map(|t| (ax * t.2[0] + bx - t.0).abs().max((ay * t.2[1] + by - t.1).abs())).fold(0.0f32, f32::max);
    // The near plane sits on the glass, so the mirror's own housing is not in the picture.
    let near = g.points.iter().map(|p| (p.0 - v).dot(forward)).fold(f32::MIN, f32::max).max(0.02) + 0.02;
    let radius = g.points.iter().map(|p| (p.0 - face).length()).fold(0.0f32, f32::max);
    println!(
        "mirrors: {} {} glass ({}), {n} vertices at {:.2} {:.2} {:.2}: view {:.1} x {:.1} degrees, turned {:.1} degrees out, eye {:.2} m behind the glass, fit error {:.3}",
        if face.x < 0.0 { "left" } else { "right" },
        if g.driver_side { "driver's" } else { "far" },
        if g.inside { "seat model" } else { "outside model" },
        face.x,
        face.y,
        face.z,
        (r.atan() - l.atan()).to_degrees(),
        (tp.atan() - bt.atan()).to_degrees(),
        (forward.x * face.x.signum()).atan2(forward.z).to_degrees(),
        (face - v).dot(forward),
        worst,
    );
    Some(Fit { eye: v, forward, right, up, tan: [l, r, bt, tp], near, face, radius, driver_side: g.driver_side, small: g.small, uv: [ax / (r - l), -ay / (tp - bt), (bx - l) / (r - l), (tp - by) / (tp - bt)], rect })
}

/// The mirror views of one truck: a set for the driver's seat and one for the outside views.
pub(super) struct Mirrors {
    /// `[seat, outside]`.
    sets: [Vec<Fit>; 2],
    /// The seat model's glass instances: instance, place, basis, and the way the glass faces.
    glass: Vec<(usize, Vec3, Mat3, Vec3)>,
    range_m: f32,
    /// Sums over the frames: cull, sun shadows, mirrors, opaque, blended, all.
    gpu_ms: [f64; 6],
    /// `OTS_MIRROR_VIEWS=0`: the glass stays but no view is drawn (for timing the rest).
    blind: bool,
    frames: u64,
    /// Where the vehicle reflection cube is drawn from, chassis frame: (0, 3.5, 4.19) m, centre line, 3.5 m up,
    /// 4.19 m behind the model origin (behaviour spec of the stock game, measured on the Peterbilt 389).
    /// Where the reflection cube sits in the truck's frame; none for a truck whose offset is unread (no reflection).
    cube_at: Option<Vec3>,
}

impl Mirrors {
    /// `eye` is the driver's eye in the chassis frame.
    pub(super) fn new(found: &Found, eye: Vec3, cube_at: Option<Vec3>) -> Option<Mirrors> {
        let glass = &found.glass;
        if !enabled() || glass.is_empty() {
            return None;
        }
        let fitted = std::env::var("OTS_MIRROR_CAMS").is_ok_and(|v| v.trim() == "fit");
        let env_fov: Option<(f32, f32)> = std::env::var("OTS_MIRROR_FOV").ok().and_then(|v| v.split_once(',').and_then(|(h, v)| Some((h.trim().parse().ok()?, v.trim().parse().ok()?))));
        let set = |inside: bool| -> Vec<Fit> {
            let mut out: Vec<Fit> = Vec::new();
            for g in glass.iter().filter(|g| g.inside == inside) {
                // The sheet: the driver's mirrors on the left half, the others on the right; the main glass (256 x 512 in
                // stock) above the round lower one (256 x 256), as wts-render's SHEET is laid out.
                let x = if g.driver_side { 0.0 } else { 0.5 };
                let rect = if g.small { [x, MAIN_H, 0.5, 1.0 - MAIN_H] } else { [x, 0.0, 0.5, MAIN_H] };
                if out.len() < MAX_MIRRORS && !out.iter().any(|f| f.rect == rect) {
                    let slot = 2 * usize::from(!g.driver_side) + usize::from(g.small); // R24: 0 close, 1 close small, 2 far, 3 far small
                    let cam = found.cams[cam_index(pair_slot(slot, LEFT_HAND_TRAFFIC))].filter(|_| !fitted).map(|loc| slot_pose(slot, loc, true, eye, Quat::IDENTITY)); // cameras-mirrors-complete R26 pose rule, R27 (user rotation: identity until the save field order is read, MR27)
                    // Measured on the stock game: main glass 30 x 56.37 degrees (2 atan(2 tan 15)), lower glass 90 x 90 (R28 slot data).
                    let fov = if g.small { slot_picture(slot) } else { env_fov.unwrap_or_else(|| slot_picture(slot)) };
                    out.extend(cam.and_then(|c| from_locator(g, c, fov, rect)).or_else(|| fit(g, eye, rect)));
                }
            }
            out
        };
        let (seat, outside) = (set(true), set(false));
        // A truck with one mirror model for both views.
        let sets = match (seat.is_empty(), outside.is_empty()) {
            (true, true) => return None,
            (true, false) => [outside.clone(), outside],
            (false, true) => [seat.clone(), seat],
            (false, false) => [seat, outside],
        };
        let range_m = std::env::var("OTS_MIRROR_M").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(VIEW_DISTANCE_M);
        let facing = |kind: bool| glass.iter().filter(|g| g.inside && g.driver_side == kind).flat_map(|g| g.points.iter().map(|p| p.1)).sum::<Vec3>().normalize_or_zero();
        let own = found.own.iter().map(|&(i, _, pos, basis, kind)| (i, pos, basis, facing(kind))).collect();
        Some(Mirrors { sets, glass: own, range_m, gpu_ms: [0.0; 6], blind: std::env::var("OTS_MIRROR_VIEWS").is_ok_and(|v| v.trim() == "0"), frames: 0, cube_at })
    }

    /// Before each frame: the views at the truck's pose, and which truck parts each view draws.
    /// From the seat the cab's outside is drawn in the mirrors alone and its inside not in them.
    pub(super) fn frame(&self, renderer: &mut Renderer, pos: DVec3, rot: Quat, seated: bool, outside: &[(usize, Vec3, Mat3)], inside: &[(usize, Vec3, Mat3)]) {
        wts_trace::span!("mirrors");
        let _part = crate::spikes::Part::new("mirrors");
        let group = options::R_MIRROR_GROUP;
        let slot_of = |f: &Fit| 2 * usize::from(!f.driver_side) + usize::from(f.small);
        let fits: Vec<Fit> = self.sets[usize::from(!seated)].iter().copied().filter(|f| draw_mode(seated, slot_of(f), group) != Draw::Off).collect();
        let fits = &fits;
        let blank = MirrorView { position: [0.0; 3], forward: Vec3::NEG_Z, right: Vec3::X, up: Vec3::Y, tan: [-1.0, 1.0, -1.0, 1.0], near: 0.1, face: [0.0; 3], face_radius: 0.0, driver_side: false, small: false, uv: [1.0, 1.0, 0.0, 0.0], rect: [0.0, 0.0, 1.0, 1.0] };
        let mut views = [blank; MAX_MIRRORS];
        for (v, f) in views.iter_mut().zip(fits) {
            *v = MirrorView {
                position: (pos + (rot * f.eye).as_dvec3()).to_array(),
                forward: rot * f.forward,
                right: rot * f.right,
                up: rot * f.up,
                tan: f.tan,
                near: f.near,
                face: (pos + (rot * f.face).as_dvec3()).to_array(),
                face_radius: f.radius,
                driver_side: f.driver_side,
                small: f.small,
                uv: f.uv,
                rect: f.rect,
            };
        }
        if let Err(e) = renderer.set_mirrors(&views[..if self.blind { 0 } else { fits.len().min(MAX_MIRRORS) }], self.range_m) {
            eprintln!("mirrors: {e:#}");
        }
        // The HUD mirror (hud_mirror.rs) shows the main glass of slot 0 (left) and slot 2 (right) from the sheet:
        // those views stay drawn while its window is up, whether or not the glass is on screen.
        let main = |x: f32| fits.iter().take(MAX_MIRRORS).position(|f| f.rect == [x, 0.0, 0.5, MAIN_H]);
        let (left, right) = (main(0.0), main(0.5));
        let up = crate::hud_mirror::publish(seated, [left.map(|v| fits[v].rect), right.map(|v| fits[v].rect)]);
        let mask = left.filter(|_| up[0]).map_or(0, |v| 1u32 << v) | right.filter(|_| up[1]).map_or(0, |v| 1u32 << v);
        let requested = fits.iter().enumerate().filter(|(_, f)| draw_mode(seated, slot_of(f), group) == Draw::Forced).fold(0u32, |m, (v, _)| m | 1 << v);
        let mask = if seated { mask | requested } else { mask };
        renderer.force_mirror_views(if self.blind { 0 } else { mask });
        if let Err(e) = renderer.set_vehicle_cube(self.cube_at.map(|c| (pos + (rot * c).as_dvec3()).to_array())) {
            eprintln!("vehicle cube: {e:#}");
        }
        // Seen 3: the camera and the mirrors, not the vehicle cube (wts-render cull.comp).
        for (i, center, basis) in outside {
            if seated {
                renderer.set_dynamic_instance(*i, center.to_array(), basis.to_cols_array_2d());
            }
            renderer.set_dynamic_seen(*i, if seated { 2 } else { 3 });
        }
        for (i, ..) in inside {
            renderer.set_dynamic_seen(*i, 1);
        }
        // The glass is the seat model's in every view; outside it sits a hair proud of the outside model's blank glass.
        for (i, pos, basis, facing) in &self.glass {
            renderer.set_dynamic_instance(*i, (*pos + if seated { Vec3::ZERO } else { *facing * 0.004 }).to_array(), basis.to_cols_array_2d());
            renderer.set_dynamic_seen(*i, 1);
        }
    }

    pub(super) fn tally(&mut self, t: &GpuTimes) {
        for (sum, ms) in self.gpu_ms.iter_mut().zip([t.cull_ms, t.shadow_ms, t.mirror_ms, t.opaque_ms, t.blend_ms, t.total_ms]) {
            *sum += ms;
        }
        self.frames += 1;
    }

    /// The line at the end of a run.
    pub(super) fn report(&self, renderer: &Renderer) {
        let s = renderer.mirror_stats();
        let per = |v: u64| v as f64 / s.frames.max(1) as f64;
        println!(
            "mirrors: {:.1} views a frame on a {} x {} sheet, {:.0} draws and {:.0} triangles a frame, to {:.0} m; GPU {:.3} ms a frame; busiest bucket {} of {} commands",
            per(s.views),
            s.sheet.0,
            s.sheet.1,
            per(s.draws),
            per(s.triangles),
            self.range_m,
            self.gpu_ms[2] / self.frames.max(1) as f64,
            s.worst_bucket,
            s.capacity,
        );
        let g = self.gpu_ms.map(|v| v / self.frames.max(1) as f64);
        println!("mirrors: GPU parts a frame: cull {:.3} ms, sun shadows {:.3}, mirrors {:.3}, opaque and sky {:.3}, blended {:.3}, all {:.3}", g[0], g[1], g[2], g[3], g[4], g[5]);
    }
}

/// Scripted check: a mirror command bucket that filled up left draws out of a mirror picture.
pub(super) fn check_buckets(renderer: &Renderer, failures: &mut Vec<String>) {
    let s = renderer.mirror_stats();
    if s.worst_bucket >= s.capacity {
        failures.push(format!("a mirror command bucket was full: {} draws wanted, room for {}", s.worst_bucket, s.capacity));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // cameras-mirrors-complete R28
    fn vertical_fov_matches_the_measured_stock_values() {
        // cameras-mirrors-complete.md R28: 30 on 256 x 512 -> 56.37, 90 on 256 x 256 -> 90.
        assert!((vertical_fov(30.0, (256, 512)) - 56.37).abs() < 0.01);
        assert!((vertical_fov(90.0, (256, 256)) - 90.0).abs() < 1e-3);
        assert!((slot_picture(0).1 - 56.37).abs() < 0.01 && (slot_picture(2).0 - 30.0).abs() < 1e-4);
        assert!((slot_picture(1).0 - 90.0).abs() < 1e-3 && (slot_picture(3).1 - 90.0).abs() < 1e-3);
    }

    #[test]
    // cameras-mirrors-complete R28
    fn locator_fov_wins_when_above_zero() {
        assert_eq!(slot_fov(0, None, (256, 512)).unwrap().0, 30.0);
        assert_eq!(slot_fov(4, None, (256, 256)).unwrap().0, 60.0);
        assert_eq!(slot_fov(0, Some(45.0), (256, 512)).unwrap().0, 45.0);
        assert_eq!(slot_fov(0, Some(0.0), (256, 512)).unwrap().0, 30.0);
        assert!(slot_fov(7, None, (256, 256)).is_none());
    }

    #[test]
    // cameras-mirrors-complete R30
    fn far_plane_follows_the_forward_direction() {
        assert_eq!(camera_far(Vec3::Y), 100.0);
        assert_eq!(camera_far(-Vec3::Z), 500.0);
        assert_eq!(camera_far(Vec3::new(0.0, 0.94, 0.34).normalize()), 500.0);
    }

    #[test]
    // cameras-mirrors-complete R26
    fn second_locator_set_only_with_phys_mirrors_and_screen_off() {
        let has = |n: &str| (n == "cam_m_d" || n == "cam_d" || n == "cam_s").then(|| n.len());
        assert_eq!(locator_for(0, false, false, has), Some(5));
        assert_eq!(locator_for(0, true, false, has), Some(7));
        assert_eq!(locator_for(0, true, true, has), Some(5));
        assert_eq!(locator_for(4, true, false, has), Some(5));
        assert_eq!(locator_for(7, true, false, has), None);
    }

    #[test]
    // cameras-mirrors-complete R24, R29
    fn slot_tables_have_the_documented_shape() {
        assert_eq!(SLOT_LOCATORS.len(), 9);
        assert_eq!(SLOT_LOCATORS[2], "cam_p");
        assert_eq!(SLOT_LOCATORS_PHYS[6], "cam_m_h");
        assert_eq!(SLOT_FOV, [30.0, 90.0, 30.0, 90.0, 60.0, 45.0, 45.0]);
        assert_eq!(SLOT_SIZE[4], (0.3, 0.15));
        assert_eq!(VIEW_DISTANCE_M, 80.0);
    }

    #[test]
    // cameras-mirrors-complete R27
    fn pose_is_locator_then_user_without_arc() {
        let loc = (Vec3::new(1.0, 2.0, 3.0), Quat::from_rotation_y(0.4));
        let eye = Vec3::new(-0.4, 2.0, 1.0);
        // Identity user rotation: the locator rotation as stored (R27c [measured]: no arc step in the stock pose).
        assert!(!ARC_STEP_APPLIED);
        assert_eq!(slot_pose(0, loc, true, eye, Quat::IDENTITY), (loc.0, loc.1.normalize()));
        assert_eq!(slot_pose(0, loc, false, eye, Quat::IDENTITY), (loc.0, loc.1));
        // The user rotation multiplies on the right: it turns about the camera's own x axis.
        let u = Quat::from_rotation_x(0.3);
        let (_, q) = slot_pose(0, loc, false, eye, u);
        assert!((q - loc.1 * u).length() < 1e-6 && (q - u * loc.1).length() > 1e-3);
        // Slot 8: -90 degrees about x replaces the locator rotation.
        let (_, q8) = slot_pose(8, loc, false, eye, Quat::IDENTITY);
        assert!((q8 - Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)).length() < 1e-6);
        assert!(((q8 * -Vec3::Z) + Vec3::Y).length() < 1e-6); // looks straight down
    }

    #[test]
    // cameras-mirrors-complete R27 (stub: field order, MR27)
    fn save_user_rotation_accepts_only_identity() {
        assert_eq!(user_rotation_from_save([1.0, 0.0, 0.0, 0.0]), Some(Quat::IDENTITY));
        assert_eq!(user_rotation_from_save([0.0, 0.0, 0.0, 1.0]), None);
        assert_eq!(user_rotation_from_save([0.9, 0.1, 0.0, 0.0]), None);
    }

    #[test]
    // cameras-mirrors-complete R28
    fn fov_angles_follow_the_oracle_branches() {
        // Mirror targets (a <= 1): horizontal is the base, vertical 2 atan(tan(b/2) / a).
        let (h, v) = fov_angles(30.0, 0.5, false, (0.0, 0.0));
        assert!((h - 30.0).abs() < 1e-3 && (v - 56.37).abs() < 0.01, "{h} {v}");
        let (h, v) = fov_angles(90.0, 1.0, false, (0.0, 0.0));
        assert!((h - 90.0).abs() < 1e-3 && (v - 90.0).abs() < 1e-3, "{h} {v}");
        // Oracle rows ocv-mirror2-fov, slots 4 to 6 (a = 2): the formula, not the old first-branch sentence.
        let (h, v) = fov_angles(60.0, 2.0, false, (0.0, 0.0));
        assert!((h - 81.786_78).abs() < 1e-3 && (v - 46.826_447).abs() < 1e-3, "{h} {v}");
        let (h, v) = fov_angles(45.0, 2.0, false, (0.0, 0.0));
        assert!((h - 63.707_05).abs() < 1e-3 && (v - 34.515_877).abs() < 1e-3, "{h} {v}");
        // cameras-mirrors-complete R36a
        assert_eq!((pair_slot(0, true), pair_slot(2, true), pair_slot(1, true), pair_slot(3, true)), (2, 0, 3, 1));
        assert_eq!((pair_slot(0, false), pair_slot(3, false), pair_slot(5, true)), (0, 3, 5));
        // Past the threshold the other branch: tx = ty * a (a = 2, b = 60: tx = 1.5 t).
        let (h, v) = fov_angles(60.0, 2.0, false, (0.0, 0.0));
        let t = 30f32.to_radians().tan();
        assert!((h - 2.0 * (1.5 * t).atan().to_degrees()).abs() < 1e-3 && (v - 2.0 * (0.75 * t).atan().to_degrees()).abs() < 1e-3);
        // The wide flag: tx = 1.2 t, threshold 1.6 (a = 1.5 is still below it).
        let (h, _) = fov_angles(60.0, 1.5, true, (0.0, 0.0));
        assert!((h - 2.0 * (1.2 * t).atan().to_degrees()).abs() < 1e-3, "{h}");
        // Locator fixed angles replace the result outright.
        assert_eq!(fov_angles(30.0, 0.5, false, (45.0, 0.0)).0, 45.0);
        assert_eq!(fov_angles(30.0, 0.5, false, (0.0, 70.0)).1, 70.0);
    }

    #[test]
    // cameras-mirrors-complete R29
    fn extension_is_clamped_to_25_degrees_and_stored_in_radians() {
        let r = fov_extension_rad([5.0, -3.0, 30.0, 25.0]);
        assert!((r[0] - 5.0 * 0.017_453_292).abs() < 1e-7);
        assert_eq!(r[1], 0.0);
        assert!((r[2] - 25.0 * 0.017_453_292).abs() < 1e-7 && r[2] == r[3]);
    }

    #[test]
    // cameras-mirrors-complete R30, CM-2
    fn pass_far_is_the_cvar_or_20_when_looking_vertically() {
        for d in [80.0, 120.0, 200.0, 400.0] {
            assert_eq!(pass_far(-Vec3::Z, d), d);
            assert_eq!(pass_far(Vec3::new(0.0, 0.96, 0.28).normalize(), d), 20.0);
        }
        assert_eq!(options::DISTANCE_M, [80.0, 120.0, 200.0, 400.0]);
    }

    #[test]
    // cameras-mirrors-complete R25
    fn locator_search_takes_the_first_accessory_and_only_slots_7_8_look_in_the_vehicle() {
        let a = |n: &str| (n == "cam_d").then_some(1);
        let b = |n: &str| (n == "cam_d" || n == "cam_p").then_some(2);
        let v = |n: &str| (n == "cam_parkbck" || n == "cam_p").then_some(3);
        let acc: [&dyn Fn(&str) -> Option<i32>; 2] = [&a, &b];
        assert_eq!(search_locator(0, false, false, &acc, &v), Some(1));
        assert_eq!(search_locator(2, false, false, &acc, &v), Some(2));
        assert_eq!(search_locator(7, false, false, &acc, &v), Some(3));
        assert_eq!(search_locator(4, false, false, &acc, &v), None);
    }

    #[test]
    // cameras-mirrors-complete R26, CM-1
    fn plain_locator_turns_by_the_shortest_arc_to_the_half_vector() {
        let (at, eye) = (Vec3::new(-1.4, 2.0, -1.0), Vec3::new(-0.4, 2.0, -1.0));
        let rot = Quat::from_rotation_y(160f32.to_radians());
        let q = plain_locator_rotation(at, rot, eye);
        let f = rot * -Vec3::Z;
        let d = (eye - at).normalize();
        let h = (f + d).normalize();
        assert!(((q * -Vec3::Z) - h).length() < 1e-5);
        // Roll about the new forward stays small: the shortest arc keeps the up vector near the locator's.
        assert!((q * Vec3::Y).dot(rot * Vec3::Y) > 0.7);
        // The stock case: g_phys_mirrors off.
        assert!(!options::G_PHYS_MIRRORS);
        let has = |n: &str| (n == "cam_m_d" || n == "cam_d").then_some(n.len());
        assert_eq!(locator_for(0, options::G_PHYS_MIRRORS, false, has), Some(5));
        // Eye on the locator: no turn.
        assert_eq!(plain_locator_rotation(at, rot, at), rot);
    }

    #[test]
    // cameras-mirrors-complete R31, CM-2
    fn targets_scale_to_whole_pixels() {
        assert_eq!(SLOT_TARGET[0], (256, 512));
        assert_eq!(SLOT_TARGET[5], (256, 128));
        assert_eq!(target_material("close", SLOT_TARGET[0]), "close_256x512");
        assert_eq!(scaled_target((256, 512), 0.5, 0.5), (128, 256));
        assert_eq!(scaled_target((256, 512), 2.0, 2.0), (512, 1024));
        assert_eq!(scaled_target((256, 512), 1.0, 1.0), (256, 512));
        assert_eq!(scaled_target((256, 128), 0.3, 0.3), (77, 39));
        assert_eq!(scaled_target((256, 128), 0.01, 0.01), (16, 16));
        assert_eq!(pass_scale(1.0, 1.0), 1.0);
        assert_eq!(pass_scale(2.0, 1.5), 2.0);
        assert_eq!(pass_scale(0.5, 0.5), 0.5);
        // Each aspect for R28 is the unscaled table size's.
        let (w, h) = SLOT_TARGET[0];
        assert_eq!(w as f32 / h as f32, 0.5);
    }

    #[test]
    // cameras-mirrors-complete R31, CM-5
    fn mirror_group_picks_the_slots_in_order() {
        assert!(group_slots(0, true).is_empty());
        assert_eq!(group_slots(1, false), [0, 2]);
        assert_eq!(group_slots(1, true), [0, 2, 7, 8]);
        assert_eq!(group_slots(2, false), [0, 2, 4, 5, 6]);
        assert_eq!(group_slots(options::R_MIRROR_GROUP, true), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    // cameras-mirrors-complete R31
    fn the_sheet_holds_the_stock_targets() {
        let (w, h) = wts_render::mirrors::SHEET;
        assert_eq!((w as f32 * 0.5) as u32, SLOT_TARGET[0].0, "a column is the main target's width");
        assert_eq!((h as f32 * MAIN_H).round() as u32, SLOT_TARGET[0].1, "main glass 256 x 512");
        assert_eq!(h - SLOT_TARGET[0].1, SLOT_TARGET[1].1, "round glass 256 x 256 below it");
        assert_eq!(SLOT_TARGET[1].0, w / 2);
    }

    #[test]
    // cameras-mirrors-complete R32, R33, R31 eligibility
    fn seat_forces_slots_0_1_2_and_slot_3_needs_group_3() {
        let g = options::R_MIRROR_GROUP;
        assert_eq!([0, 1, 2].map(|s| draw_mode(true, s, g)), [Draw::Forced; 3], "no off-screen skipping for the requested mirrors");
        assert_eq!(draw_mode(true, 3, g), Draw::Culled, "slot 3 is not requested; live glass only");
        assert_eq!(draw_mode(true, 3, 2), Draw::Off);
        assert_eq!(draw_mode(true, 1, 2), Draw::Off);
        assert_eq!(draw_mode(true, 0, 0), Draw::Off);
        assert_eq!(draw_mode(false, 0, g), Draw::Culled, "chase view keeps the live glass");
    }

    #[test]
    // cameras-mirrors-complete R32, R33
    fn one_setup_per_requested_camera_and_the_seat_asks_three() {
        assert_eq!(setups_per_frame(3), 3);
        assert_eq!(requested_slots(true, [false, true]), [0, 1, 2]);
        assert_eq!(requested_slots(false, [false, true]), [2]);
        assert_eq!(requested_slots(false, [true, true]), [0, 2]);
        assert!(requested_slots(false, [false, false]).is_empty());
    }

    #[test]
    // cameras-mirrors-complete R34, R35
    fn glass_doubles_the_target_by_vertex_colour() {
        assert_eq!(glass_rgb([0.25, 0.5, 1.0], [1.0, 0.5, 0.25]), [0.5, 0.5, 0.5]);
        assert_eq!(ADJUST_WINDOW, (1440, 900));
    }

    #[test]
    // cameras-mirrors-complete R37
    fn option_defaults_and_menu_values() {
        assert_eq!((options::G_MIRRORS, options::G_MIRRORS_KEEP_HIDDEN, options::G_PHYS_MIRRORS), (1, false, false));
        assert_eq!((options::R_DEFERRED_MIRRORS, options::R_MIRROR_SCALE, options::R_MIRROR_VIEW_DISTANCE), (1, 1.0, VIEW_DISTANCE_M));
        assert!(options::G_CAM_PARKING);
        assert_eq!((options::QUALITY, options::SCALE), ([0, 1, 2], [0.5, 1.0, 2.0]));
        assert_eq!(crate::hud_mirror::DEFAULT_SETUP, 5);
    }
}
