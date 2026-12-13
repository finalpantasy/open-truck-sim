//! Cameras 3 to 8 of `ots play`, on the stock keys: 3 from above, 4 on the cab roof, 5 leaning
//! out of the driver's window looking back, 6 on the bumper, 7 beside the front wheel, 8 standing
//! by the road ahead. Camera 1 (the seat) and 2 (behind the truck) stay in `play.rs`.
//!
//! The numbers come from the game's own camera units, read at start as data from
//! `/def/camera/units/*.sui` in the install (the file layout is the SII text format of the SCS
//! modding wiki): `top_basic` (height limits, the truck-length factor, field of view),
//! `cabin_basic` (field of view), `window_<truck>` or `window_basic` (head offset, default look),
//! `bumper_<truck>` or `bumper_basic` and `wheel_basic` (offset from the truck's origin, field of
//! view), `tv_basic` (reach, height over the road, field of view).
//!
//! What the files do not hold, and is estimated here, not measured against stock:
//! - camera 3: the front overhang (1.3 m) in the length the height
//!   factor works on, and the 1 m from the last axle to the truck's rear end;
//! - camera 4: where on the roof it sits (1.3 m over the seat's eye, on the truck's middle line);
//! - camera 8: where by the road it stands (ahead of the truck by 85% of its reach, 7 m to the
//!   right, at the truck's height plus the file's uplift; stock stands it on the road network);
//! - camera 6: what its offset is measured from. From the truck's origin it lies inside the
//!   hood of a long-nosed truck (a black picture on the W900), so it is kept at least 1.6 m ahead
//!   of the front axle;
//! - none of them rolls with the truck, shakes, turns with the mouse or zooms.

use std::sync::Mutex;

use glam::{DVec3, Quat, Vec3};
use wts_formats::defs::units;
use wts_formats::vfs::Vfs;

/// The numbers of the camera units. The defaults are the `*_basic` files' values.
#[derive(Clone, Copy, Debug)]
struct Rig {
    top_height: (f32, f32),
    top_factor: f32,
    top_fov: f32,
    roof_fov: f32,
    /// Head offset of the window camera less the seat camera's: from the seat's eye.
    window_from_eye: Vec3,
    /// Default look of the window camera: degrees left of ahead, degrees up.
    window_look: (f32, f32),
    window_fov: f32,
    bumper: Vec3,
    bumper_fov: f32,
    wheel: Vec3,
    wheel_fov: f32,
    tv_reach: f32,
    tv_uplift: f32,
    tv_fov: f32,
}

const BASIC: Rig = Rig {
    top_height: (10.0, 35.0),
    top_factor: 1.3,
    top_fov: 70.0,
    roof_fov: 70.0,
    window_from_eye: Vec3::new(-0.85, 0.18, 0.0),
    window_look: (180.0, -20.0),
    window_fov: 70.0,
    bumper: Vec3::new(0.0, 1.5, -3.5),
    bumper_fov: 65.0,
    wheel: Vec3::new(-1.8, 1.0, -0.7),
    wheel_fov: 65.0,
    tv_reach: 70.0,
    tv_uplift: 2.0,
    tv_fov: 57.0,
};

struct State {
    /// 3 to 8, or 0: the view of `play.rs`.
    selected: u8,
    rig: Rig,
    /// Where camera 8 stands.
    tv_at: Option<DVec3>,
    /// Print where the camera sits on the next frame (after a key picked it).
    report: bool,
}

static STATE: Mutex<State> = Mutex::new(State { selected: 0, rig: BASIC, tv_at: None, report: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Front axle to the front bumper of the W900, metres: measured in our top picture (2026-12-06).
const FRONT_OVERHANG: f32 = 0.8;


/// The units' `camera_fov` is the horizontal angle of a 4:3 picture: the vertical angle has 0.75 of its tangent.
/// Every camera of the running stock game follows this (wts-re `specs/runtime-measured.md` section 1, 1280x720):
/// 70 gives 55.413, 65 gives 51.077, 57 gives 44.314, 62 (chase) gives 48.517, 68 (Volvo seat) gives 53.668.
const FOV_4X3: f32 = 0.75;

/// Vertical field of view, degrees, of a camera unit's `camera_fov`.
pub fn vertical_fov(camera_fov: f32) -> f32 {
    2.0 * ((camera_fov.to_radians() * 0.5).tan() * FOV_4X3).atan().to_degrees()
}

/// Near plane of the camera in use, metres: 0.2 for all of them and 3.0 from above (camera 3), as the stock
/// projection matrices have it (runtime-measured.md section 1).
pub fn near() -> f32 {
    if state().selected == 3 { 3.0 } else { 0.2 }
}


/// Least distance of camera 6 ahead of the front axle, metres: the front overhang plus clear air.
const BUMPER_AHEAD: f32 = FRONT_OVERHANG + 0.15;

const NAMES: [&str; 6] = ["from above", "cab roof", "out of the window", "bumper", "front wheel", "by the road"];

fn triple(text: &str) -> Option<Vec3> {
    let mut n = text.trim().trim_start_matches('(').trim_end_matches(')').split(',').map(|v| v.trim().parse::<f32>());
    Some(Vec3::new(n.next()?.ok()?, n.next()?.ok()?, n.next()?.ok()?))
}

/// Reads the camera units for `truck` (as in `kenworth.w900`). A unit that is missing keeps the
/// basic file's values; the line printed says which were found.
pub fn load(vfs: &Vfs, truck: &str) {
    let (files, _) = vfs.list("def/camera/units");
    let all: Vec<_> = files.iter().filter(|f| f.ends_with(".sui")).flat_map(|f| units(vfs, &format!("def/camera/units/{f}"))).collect();
    let find = |kind: &str| {
        let own = format!("camera.{kind}.{truck}");
        all.iter().find(|u| u.name == own).or_else(|| all.iter().find(|u| u.name == format!("camera.{kind}.basic")))
    };
    let num = |u: &wts_formats::sii::Unit, key: &str| u.get(key).and_then(|v| v.split("//").next()?.trim().parse::<f32>().ok());
    let mut rig = BASIC;
    let mut found = Vec::new();
    if let Some(u) = find("top") {
        rig.top_height = (num(u, "minimum_height").unwrap_or(rig.top_height.0), num(u, "maximum_height").unwrap_or(rig.top_height.1));
        rig.top_factor = num(u, "camera_height_factor").unwrap_or(rig.top_factor);
        rig.top_fov = num(u, "camera_fov").unwrap_or(rig.top_fov);
        found.push(u.name.clone());
    }
    if let Some(u) = find("cabin") {
        rig.roof_fov = num(u, "camera_fov").unwrap_or(rig.roof_fov);
        found.push(u.name.clone());
    }
    if let Some(u) = find("window") {
        let seat = find("interior").and_then(|i| i.get("head_offset").and_then(triple)).unwrap_or(Vec3::ZERO);
        rig.window_from_eye = u.get("head_offset").and_then(triple).unwrap_or(Vec3::new(-0.85, 0.18, 0.0)) - seat;
        rig.window_look = (num(u, "mouse_left_right_default").unwrap_or(180.0), num(u, "mouse_up_down_default").unwrap_or(-20.0));
        rig.window_fov = num(u, "camera_fov").unwrap_or(rig.window_fov);
        found.push(u.name.clone());
    }
    if let Some(u) = find("bumper") {
        rig.bumper = u.get("camera_offset").and_then(triple).unwrap_or(rig.bumper);
        rig.bumper_fov = num(u, "camera_fov").unwrap_or(rig.bumper_fov);
        found.push(u.name.clone());
    }
    if let Some(u) = find("wheel") {
        rig.wheel = u.get("camera_offset").and_then(triple).unwrap_or(rig.wheel);
        rig.wheel_fov = num(u, "camera_fov").unwrap_or(rig.wheel_fov);
        found.push(u.name.clone());
    }
    if let Some(u) = find("tv") {
        rig.tv_reach = num(u, "max_distance").unwrap_or(rig.tv_reach);
        rig.tv_uplift = u.get("road_uplift").and_then(triple).map_or(rig.tv_uplift, |v| v.y);
        rig.tv_fov = num(u, "camera_fov").unwrap_or(rig.tv_fov);
        found.push(u.name.clone());
    }
    println!("cameras 3 to 8: {} of 6 units from the game's files ({})", found.len(), found.join(", "));
    state().rig = rig;
}

/// Picks camera `n` (3, 5, 6 or 7); anything else gives the view back to `play.rs`. Cameras 4 (roof) and 8 (by the road) are
/// off: their update behavior is unread (RUN CAM-K9, RQ-GA-TP7), and the fitted look-up, height and distance are not used.
pub fn select(n: u8) {
    let mut s = state();
    let n = if matches!(n, 3 | 5 | 6 | 7) { n } else { 0 };
    if n != s.selected {
        s.selected = n;
        s.tv_at = None;
        s.report = n != 0;
        if n != 0 {
            println!("camera {n}: {}", NAMES[usize::from(n) - 3]);
        }
    }
}

/// The camera picked, 3 to 8, or 0.
pub fn selected() -> u8 {
    state().selected
}

/// This frame's camera, when one of 3 to 8 is picked: position, heading in degrees (0 north,
/// clockwise), degrees looking down, field of view. `pos` and `rot` are the truck's; `eye` the
/// seat's eye in the truck's space; `rear` how far behind the origin the truck or its trailer ends, metres; `front_axle` the front axle's z; `speed` the truck's, m/s;
/// `outside` is false while the seat view is on (which puts these cameras away).
pub fn pose(pos: DVec3, rot: Quat, eye: Vec3, rear: f32, front_axle: f32, speed: f32, outside: bool) -> Option<([f64; 3], f64, f64, f32)> {
    let mut s = state();
    if !outside {
        s.selected = 0;
    }
    let r = s.rig;
    let at = |local: Vec3| pos + (rot * local).as_dvec3();
    let fwd = rot * Vec3::NEG_Z;
    let yaw = f64::from(fwd.x).atan2(f64::from(-fwd.z)).to_degrees();
    let down = f64::from(-fwd.y.clamp(-1.0, 1.0).asin().to_degrees());
    let (p, yaw, down, fov) = match s.selected {
        3 => {
            // Fitted to stock's picture of its preview truck at the Barstow start (2026-12-06): its lane lines are
            // 176 px apart where ours were 131 px at 13.2 m, so stock stands near 9.8 m, the unit's least height.
            // First to last axle times the factor gives that for a bare truck (the full length gave 13.2 m).
            // Its centre is 1.9 m behind the front bumper.
            // That fit took the file's 70 degrees as vertical. At the measured 55.413 the lane lines are as far apart
            // at 1 / 0.75 of the height, so the fitted height is divided by 0.75 (13.1 m at Barstow, near the 13.2 m
            // the full length gave).
            let height = ((rear - 1.0 - front_axle) * r.top_factor / FOV_4X3).clamp(r.top_height.0, r.top_height.1);
            (at(Vec3::new(0.0, 0.0, front_axle - FRONT_OVERHANG + 1.9)) + DVec3::Y * f64::from(height), yaw, 89.9, vertical_fov(r.top_fov))
        }
        5 => (at(eye + r.window_from_eye), yaw - f64::from(r.window_look.0), down.mul_add(-1.0, -f64::from(r.window_look.1)), vertical_fov(r.window_fov)),
        // The file's offset from the origin can lie inside a long hood: then it goes ahead of the front axle.
        6 => (at(Vec3::new(r.bumper.x, r.bumper.y, r.bumper.z.min(front_axle - BUMPER_AHEAD))), yaw, down, vertical_fov(r.bumper_fov)),
        7 => (at(r.wheel), yaw, down, vertical_fov(r.wheel_fov)),
        _ => return None,
    };
    if std::mem::take(&mut s.report) {
        let l = rot.inverse() * (p - pos).as_vec3();
        println!("camera {}: at {:.2}, {:.2}, {:.2} from the truck origin (front axle at z {front_axle:.2}), {down:.1} degrees down, field of view {fov:.0}", s.selected, l.x, l.y, l.z);
    }
    Some((p.to_array(), yaw, down, fov))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test: the state is one global.
    #[test]
    fn places_each_camera() {
        let (pos, rot, eye) = (DVec3::new(100.0, 10.0, 200.0), Quat::IDENTITY, Vec3::new(-0.6, 2.3, -0.4));
        assert_eq!(pose(pos, rot, eye, 8.0, -1.0, 0.0, true), None);
        // From above: over the truck's middle, at the least height for a short truck, looking down.
        select(3);
        let (p, yaw, down, fov) = pose(pos, rot, eye, 8.0, -1.0, 0.0, true).unwrap();
        assert!((p[2] - 200.1).abs() < 1e-4);
        assert_eq!((p[0], yaw), (100.0, 0.0));
        assert!((fov - 55.413).abs() < 1e-3, "{fov}");
        assert!((near() - 3.0).abs() < 1e-6);
        // 8 m axle to end at 1.3, over 0.75: 13.87 m.
        assert!((p[1] - 23.8667).abs() < 1e-3, "{}", p[1]);
        assert!(down > 89.0);
        // With a trailer it climbs to the unit's highest, 35 m.
        assert!((pose(pos, rot, eye, 24.0, -1.0, 0.0, true).unwrap().0[1] - 45.0).abs() < 1e-4);
        // Every measured stock camera: the unit's angle as the horizontal of a 4:3 picture.
        for (file, measured) in [(70.0, 55.413), (65.0, 51.077), (57.0, 44.314), (62.0, 48.517), (68.0, 53.668)] {
            assert!((vertical_fov(file) - measured).abs() < 2e-3, "{file}: {}", vertical_fov(file));
        }
        // Bumper: the basic file's offset ahead of the origin, looking ahead.
        select(6);
        let (p, yaw, down, fov) = pose(pos, rot, eye, 8.0, -1.0, 0.0, true).unwrap();
        assert_eq!((p, yaw, down), ([100.0, 11.5, 196.5], 0.0, 0.0));
        assert!((fov - 51.077).abs() < 1e-3, "{fov}");
        assert!((near() - 0.2).abs() < 1e-6);
        // A front axle far ahead pushes it out: the front overhang plus 0.15 m ahead of an axle at -3.3.
        assert!((pose(pos, rot, eye, 8.0, -3.3, 0.0, true).unwrap().0[2] - 195.75).abs() < 1e-4);
        // Window: left of the eye, looking back and 20 degrees down.
        select(5);
        let (p, yaw, down, _) = pose(pos, rot, eye, 8.0, -1.0, 0.0, true).unwrap();
        assert!((p[0] - 98.55).abs() < 1e-4 && (yaw + 180.0).abs() < 1e-9 && (down - 20.0).abs() < 1e-9);
        // Roof (4) and by the road (8) are off until their update behavior is read (RQ-GA-TP7): the view goes back to the chase code.
        for n in [4, 8] {
            select(n);
            assert_eq!(selected(), 0);
            assert_eq!(pose(pos, rot, eye, 8.0, -1.0, 0.0, true), None);
        }
        // The seat view puts them away.
        assert_eq!(pose(pos, rot, eye, 8.0, -1.0, 0.0, false), None);
        assert_eq!(selected(), 0);
    }
}
