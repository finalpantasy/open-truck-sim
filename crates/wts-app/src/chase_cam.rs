//! cameras-complete 3, cameras-mirrors-complete 3 (cam2 chase camera). The chase camera (key 2), from wts-re `specs/chase-camera.md` (the unit `camera.behind.basic`,
//! `/def/camera/units/behind_rotation_basic.sui`, plus the behavior read from the game).
//!
//! The camera orbits a pivot 1.5 m up and 1.5 m ahead of the truck's origin (in the truck's own frame,
//! so the pivot rolls and pitches with the body). It looks at the pivot from `D` metres away along
//! its own view axis, yaw and pitch only, no roll: `D` is the smoothed zoom distance plus the trailer
//! term plus the smoothed speed pull-back. Truck alone at rest: D 9.0, pitch 18 degrees down, which
//! is 4.28 m up and 7.06 m behind the origin (stock measured 4.3 up, 7.0 to 7.1 behind, -18.0).
//!
//! Smoothing is `value += min(dt * rate, 1) * (target - value)`: the zoom distance 3.0 per second,
//! the follow heading 1.0, the pull-back 0.7. The pitch is not smoothed.
//!
//! Field of view: 48.517 degrees vertical, the unit's `camera_fov: 62` as the horizontal angle of a
//! 4:3 picture ([`crate::cameras::vertical_fov`]).
//!
//! The trailer term is `(A + B) * max(0, dot(view, trailer axis))^2` (spec sections 3 and 12, chase-camera N7 [code+data+measured]):
//! A is the front z of the first trailer's collision box, B the distance from its origin to the last trailer's origin plus that
//! trailer's rear z. A single trailer: A + B is the collision length along z (bottom_dump 45 ft 13.418 m, ch_53_f reefer 16.627 m;
//! `TrailerDraw::length`, from `TrailerSpec::collision_z`). A trailer with no collision box gives 0. Chains of trailers are not
//! modelled: the camera sees the first trailer only.
//!
//! Mouse and wheel (spec sections 5, 6.8 and the RE answers on mouse and zoom): 0.0396 degrees a mouse
//! count (c_msens 0.33 x 0.12), mouse forward looks up, pitch 0 to 50 degrees down, one 0.6 m zoom
//! step a wheel notch (up zooms in). The recenter button is ours, unmeasured.
//!
//! The pull-in (section 6): from the truck's `cam_cabin` point (the vehicle origin without an exact one) to the
//! wanted place, against the obstacles of `collide_view`. The camera moves in at 0.9 of that length per
//! second and out at 0.3, never closer than 0.05 of it. The 0.3 m sphere is swept from the cab point and the
//! farthest of each shape's nearest hit counts, `invis` pieces not seen (6.2, 6.3); `OTS_CAM_RAY=1` goes back to a ray
//! stopped 0.3 m short. Matched stock at two poses (run/chase-cam). Not done: the shape test (6.4) for hits of
//! other groups, which the obstacle data does not hold.
//!
//! Also here: the right-stick look, the recenter command (ours: middle mouse) and the height limit (section 7).

use std::sync::Mutex;

use glam::{DVec3, Quat, Vec3};
use winit::event::{DeviceEvent, MouseScrollDelta};

#[path = "chase_sweep.rs"]
mod sweep;

/// The sweep's sphere radius: the unit's `validation_radius`, metres.
/// Building flags of the chase camera's collision (cameras-complete CAM-B1, CAM-B2 [code], 3.6): both default false, so
/// buildings use the 5 m parts and the non-railing collision shape.
pub(crate) const USE_15M_VARIANT: bool = false;
pub(crate) const RAILING_MODEL: bool = false;
const RADIUS: f64 = 0.3;
/// Pull-in speeds in fractions of the pivot distance per second (`validation_speed_negative`, `_positive`), and the least fraction.
const IN_SPEED: f64 = 0.9;
const OUT_SPEED: f64 = 0.3;
const LEAST: f64 = 0.05;
/// The unit's `camera_fov`, horizontal degrees of a 4:3 picture.
const FILE_FOV: f32 = 62.0;
/// Pivot offset in the truck's frame (+Z is back): 1.5 m up, 1.5 m ahead.
const PIVOT: Vec3 = Vec3::new(0.0, 1.5, -1.5);
/// Zoom range, default distances (alone, trailer), the trailer's extra maximum, zoom step.
const ZOOM: (f64, f64) = (6.5, 10.5);
const ZOOM_DEFAULT: (f64, f64) = (9.0, 10.5);
const TRAILER_MAX_EXTRA: f64 = 2.0;
const ZOOM_STEP: f64 = 0.6;
/// Start and limit of the elevation (degrees down): default alone and with a trailer, interval.
const ELEVATION_DEFAULT: (f64, f64) = (18.0, 12.5);
const ELEVATION: (f64, f64) = (0.0, 50.0);
/// Degrees per mouse unit.
const MOUSE_DEG: f64 = 0.33 * 0.12;
/// Smoothing rates per second: distance, follow heading, speed pull-back.
const RATE_DISTANCE: f64 = 3.0;
const RATE_AZIMUTH: f64 = 1.0;
const RATE_DYNAMIC: f64 = 0.7;
/// Speed pull-back: up to this many metres between these speeds (km/h).
const DYNAMIC_MAX: f64 = 1.0;
const DYNAMIC_SPEED: (f64, f64) = (15.0, 40.0);
/// A move of the truck between two frames longer than this is a teleport: the camera starts over.
const TELEPORT_M: f64 = 30.0;

/// A camera place: position, heading in degrees (0 north, clockwise), degrees down, vertical field of view.
pub type Place = ([f64; 3], f64, f64, f32);

/// The coupled trailer, as the camera needs it.
#[derive(Clone, Copy)]
pub struct Trailer {
    /// The trailer's long axis pointing forward, in the world.
    pub forward: DVec3,
    /// A + B (chase-camera N7): the first trailer's collision length along z, metres.
    pub length: f64,
}

/// What the camera needs of the truck for one frame.
pub struct Truck<'a> {
    pub pos: DVec3,
    pub rot: Quat,
    /// Metres per second, signed.
    pub speed: f64,
    pub trailer: Option<&'a Trailer>,
    /// Extra manual turn around the truck, degrees (`--orbit`).
    pub orbit_deg: f64,
    pub dt: f64,
}

/// Mouse counts and wheel notches since the last frame, and what the camera is told from elsewhere.
struct Pending {
    live: bool,
    mouse: (f64, f64),
    wheel: f64,
    map_open: bool,
    /// The truck's `cam_cabin` point in its own frame.
    cab: Option<Vec3>,
    /// The recenter command was given (middle mouse button: ours, unmeasured).
    recenter: bool,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending { live: false, mouse: (0.0, 0.0), wheel: 0.0, map_open: false, cab: None, recenter: false });

fn pending() -> std::sync::MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

impl Pending {
    fn event(&mut self, event: &DeviceEvent) {
        if !self.live {
            return;
        }
        match event {
            DeviceEvent::MouseMotion { delta } => self.mouse = (self.mouse.0 + delta.0, self.mouse.1 + delta.1),
            DeviceEvent::MouseWheel { delta } => {
                self.wheel += match delta {
                    MouseScrollDelta::LineDelta(_, y) => f64::from(*y),
                    MouseScrollDelta::PixelDelta(p) => p.y / 40.0,
                }
            }
            DeviceEvent::Button { button: RECENTER_BUTTON, state: winit::event::ElementState::Pressed } => self.recenter = true,
            _ => {}
        }
    }
}

/// Raw button id that recenters the camera. Ours, unmeasured: stock's binding is not known.
const RECENTER_BUTTON: u32 = 2;
/// `g_cam_auto_move_speed` (stock default 0.0, which makes a recenter a snap), times 2 pi radians a second.
const AUTO_MOVE_SPEED: f64 = 0.0;
/// A mouse turn beyond this many degrees in a frame cancels a recenter animation; a stick turn beyond `STICK_CANCEL` radians.
const MOUSE_CANCEL_DEG: f64 = 0.1;
const STICK_CANCEL: f64 = 0.035;
/// `height_limit`: the camera stays this far above the truck's origin (spec 7; the reference point is unverified).
const HEIGHT_LIMIT: f64 = 10.5;

/// A running recenter animation (section 5): how far it has to go and how far along it is.
#[derive(Clone, Copy)]
struct Blend {
    t: f64,
    applied: f64,
    d_az: f64,
    d_el: f64,
    speed: f64,
}

/// Raw mouse motion and wheel, kept while the camera takes input ([`Chase::input`]).
pub fn device_event(event: &DeviceEvent) {
    pending().event(event);
}

/// The world map takes the mouse while it is open.
pub fn set_map_open(open: bool) {
    pending().map_open = open;
}

/// The truck's `cam_cabin` point (truck frame), where the pull-in sweep starts; `None` when no visible
/// `cam_cabin*` locator is found: the start height is then a stub (RUN CAM-C2) and the camera is not pulled in.
pub fn set_cab_point(at: Option<Vec3>) {
    pending().cab = at;
}

/// The camera's state.
pub struct Chase {
    zoom: f64,
    dist: f64,
    /// Follow heading and manual turn, degrees; elevation, degrees down.
    follow: f64,
    manual: f64,
    elevation: f64,
    dynamic: f64,
    fraction: f64,
    last: Option<DVec3>,
    /// The sweep's start in the truck's frame.
    cab: Option<Vec3>,
    /// Speed fov multiplier (N2): chases the speed target at 2.5 a second.
    fov_mult: f64,
    /// The 0.3 m sphere is swept (stock's query); `OTS_CAM_RAY=1` goes back to the ray stopped 0.3 m short.
    swept: bool,
    /// Camera 2 was on the screen last frame.
    shown: bool,
    /// The right stick this frame (x right, y up), and a recenter asked for.
    stick: (f64, f64),
    recenter: bool,
    blend: Option<Blend>,
    /// `OTS_CAM_LOG`: seconds since the last printed line.
    log: Option<f64>,
}

impl Default for Chase {
    fn default() -> Self {
        Chase { zoom: ZOOM_DEFAULT.0, dist: ZOOM_DEFAULT.0, follow: 0.0, manual: 0.0, elevation: ELEVATION_DEFAULT.0, dynamic: 0.0, fraction: 1.0, last: None, cab: pending().cab, fov_mult: 1.0, swept: std::env::var_os("OTS_CAM_RAY").is_none(), shown: true, stick: (0.0, 0.0), recenter: false, blend: None, log: std::env::var_os("OTS_CAM_LOG").map(|_| 1e9) }
    }
}

fn wrap(a: f64) -> f64 {
    (a + 180.0).rem_euclid(360.0) - 180.0
}

fn approach(value: &mut f64, target: f64, rate: f64, dt: f64) {
    *value += (dt * rate).clamp(0.0, 1.0) * (target - *value);
    if (target - *value).abs() < 1e-5 {
        *value = target;
    }
}

/// The truck's heading, degrees (0 north, clockwise).
pub fn heading_of(rot: Quat) -> f64 {
    let f = rot * Vec3::NEG_Z;
    f64::from(f.x).atan2(f64::from(-f.z)).to_degrees()
}

/// The direction the camera looks at, from its heading and degrees down.
fn view_dir(heading_deg: f64, down_deg: f64) -> DVec3 {
    let (h, d) = (heading_deg.to_radians(), down_deg.to_radians());
    DVec3::new(h.sin() * d.cos(), -d.sin(), -h.cos() * d.cos())
}

/// The pivot the camera orbits, in the world.
pub fn pivot(pos: DVec3, rot: Quat) -> DVec3 {
    pos + (rot * PIVOT).as_dvec3()
}

/// The camera's place without pull-in: `dist` metres behind the pivot along the view axis.
pub fn rest_place(pos: DVec3, rot: Quat, heading_deg: f64, down_deg: f64, dist: f64) -> Place {
    let at = pivot(pos, rot) - view_dir(heading_deg, down_deg) * dist;
    (at.to_array(), heading_deg, down_deg, crate::cameras::vertical_fov(FILE_FOV))
}

/// The camera of a chase still: a fresh chase at rest (default zoom and pitch, straight behind).
pub fn still_place(pos: DVec3, rot: Quat) -> Place {
    rest_place(pos, rot, heading_of(rot), ELEVATION_DEFAULT.0, ZOOM_DEFAULT.0)
}

impl Chase {
    fn max_zoom(trailer: bool) -> f64 {
        ZOOM.1 + if trailer { TRAILER_MAX_EXTRA } else { 0.0 }
    }

    /// Starts over, as at a teleport or a new vehicle: directly behind the truck, default distance and pitch.
    fn reset(&mut self, t: &Truck) {
        let trailer = t.trailer.is_some();
        self.zoom = if trailer { ZOOM_DEFAULT.1 } else { ZOOM_DEFAULT.0 }.clamp(ZOOM.0, Self::max_zoom(trailer));
        self.dist = self.zoom;
        self.follow = heading_of(t.rot);
        self.manual = 0.0;
        self.elevation = if trailer { ELEVATION_DEFAULT.1 } else { ELEVATION_DEFAULT.0 };
        self.dynamic = Self::dynamic_target(t.speed);
        self.blend = None;
    }

    /// Starts the recenter to straight behind at the default pitch: a snap at speed 0, else an ease-out animation.
    fn start_recenter(&mut self, trailer: bool, speed: f64) {
        let target = if trailer { ELEVATION_DEFAULT.1 } else { ELEVATION_DEFAULT.0 };
        let (d_az, d_el) = (wrap(-self.manual), target - self.elevation);
        if speed <= 0.0 {
            self.manual = 0.0;
            self.elevation = target;
            self.blend = None;
        } else {
            self.blend = Some(Blend { t: 0.0, applied: 0.0, d_az, d_el, speed });
        }
    }

    /// One frame of the recenter animation: progress by speed over the largest angle (30 to 80 degrees), ease-out curve.
    fn step_blend(&mut self, dt: f64) {
        let Some(mut b) = self.blend else { return };
        #[allow(clippy::approx_constant)]
        let span = b.d_az.abs().max(b.d_el.abs()).to_radians().clamp(0.5236, 1.3963);
        b.t = (b.t + dt * b.speed / span).min(1.0);
        let f = 1.0 - (1.0 - b.t).powi(2);
        let step = f - b.applied;
        self.manual = wrap(self.manual + step * b.d_az);
        self.elevation += step * b.d_el;
        b.applied = f;
        self.blend = (b.t < 1.0).then_some(b);
    }

    fn dynamic_target(speed: f64) -> f64 {
        ((speed.abs() * 3.6 - DYNAMIC_SPEED.0) / (DYNAMIC_SPEED.1 - DYNAMIC_SPEED.0)).clamp(0.0, 1.0) * DYNAMIC_MAX
    }

    /// Turns the camera around the truck by mouse counts (`dx` right, `dy` toward the player): 0.12
    /// degrees a count. Mouse forward looks up (the camera goes down), pitch kept in 0 to 50 down.
    pub fn turn(&mut self, dx: f64, dy: f64) {
        self.manual = wrap(self.manual + dx * MOUSE_DEG);
        self.elevation = (self.elevation + dy * MOUSE_DEG).clamp(ELEVATION.0, ELEVATION.1);
    }

    /// Zoom impulses, positive out: 0.6 m each.
    pub fn zoom_by(&mut self, steps: f64) {
        self.zoom += steps * ZOOM_STEP;
    }

    /// Once a frame, before [`Chase::place`]: `chase_view` when camera 2 is the view, `active` when the
    /// window has the player's input. Coming back to the camera starts it over (section 9).
    pub fn input(&mut self, chase_view: bool, active: bool) {
        let shown = chase_view && crate::cameras::selected() == 0;
        if shown && !self.shown {
            self.last = None;
        }
        self.shown = shown;
        let (mouse, wheel, recenter) = {
            let mut p = pending();
            p.live = shown && active && !p.map_open && !crate::controls::paused();
            let taken = (std::mem::take(&mut p.mouse), std::mem::take(&mut p.wheel), std::mem::take(&mut p.recenter));
            if p.live { taken } else { ((0.0, 0.0), 0.0, false) }
        };
        let live = shown && active && !crate::controls::paused() && !pending().map_open;
        self.stick = if live { crate::controls::look_stick() } else { (0.0, 0.0) };
        self.recenter |= recenter;
        if (mouse.0.abs().max(mouse.1.abs())) * MOUSE_DEG > MOUSE_CANCEL_DEG {
            self.blend = None;
        }
        self.turn(mouse.0, mouse.1);
        // The wheel turned away from the player zooms in.
        self.zoom_by(-wheel);
    }

    /// The camera for this frame, after the pull-in on what is in the way.
    pub fn place(&mut self, t: &Truck) -> Place {
        wts_trace::span!("chase camera");
        if self.last.is_none_or(|l| (l - t.pos).length() > TELEPORT_M) {
            self.reset(t);
        }
        self.last = Some(t.pos);
        let trailer = t.trailer.is_some();
        // Second look input: the right stick adds axis * dt radians a second; a recenter command; the running animation.
        let (sx, sy) = self.stick;
        if sx.abs().max(sy.abs()) * t.dt > STICK_CANCEL {
            self.blend = None;
        }
        self.manual = wrap(self.manual + sx * t.dt.to_degrees());
        self.elevation = (self.elevation - sy * t.dt.to_degrees()).clamp(ELEVATION.0, ELEVATION.1);
        if std::mem::take(&mut self.recenter) {
            self.start_recenter(trailer, AUTO_MOVE_SPEED * std::f64::consts::TAU);
        }
        self.step_blend(t.dt);
        // Follow heading: wrapped to within half a turn of the truck's, then eased toward it.
        let truck_yaw = heading_of(t.rot);
        self.follow = truck_yaw - wrap(truck_yaw - self.follow);
        approach(&mut self.follow, truck_yaw, RATE_AZIMUTH, t.dt);
        self.elevation = self.elevation.clamp(ELEVATION.0, ELEVATION.1);
        self.zoom = self.zoom.clamp(ZOOM.0, Self::max_zoom(trailer));
        approach(&mut self.dist, self.zoom, RATE_DISTANCE, t.dt);
        approach(&mut self.dynamic, Self::dynamic_target(t.speed), RATE_DYNAMIC, t.dt);
        let heading = self.follow + self.manual + t.orbit_deg;
        let view = view_dir(heading, self.elevation);
        // Trailer term, not smoothed: the whole length when looking along the trailer, nothing from the side or the front.
        let term = t.trailer.map_or(0.0, |tr| tr.length * view.dot(tr.forward.normalize_or_zero()).max(0.0).powi(2));
        let dist = self.dist + term + self.dynamic;
        let (want, yaw, down, _) = rest_place(t.pos, t.rot, heading, self.elevation, dist);
        self.fov_mult = fov_step(self.fov_mult, t.speed, t.dt);
        let fov = crate::cameras::vertical_fov(FILE_FOV * self.fov_mult as f32);
        // Pull-in along the line from the cab point to the camera (section 6.5).
        let start = t.pos + (t.rot * self.cab.unwrap_or(Vec3::ZERO)).as_dvec3();
        let to = DVec3::from(want) - start;
        let len = to.length();
        // STUB RUN CAM-C2: with no visible `cam_cabin*` point the sweep start height is unread (cabin variant of the truck's own
        // model, cameras-complete 3.9), so no height is chosen: no pull-in. Measured on a stock W900 day cab: full distance at rest.
        let free = if self.cab.is_none() {
            1.0
        } else if len > 1e-6 {
            let dir = to / len;
            let reach = if self.swept { sweep_length(start, dir, len) } else { clear_length(start, dir, len).map(|d| d - RADIUS) };
            reach.map_or(1.0, |d| (d / len).clamp(LEAST, 1.0))
        } else {
            1.0
        };
        self.fraction = pull(self.fraction, free, t.dt);
        let mut at = start + to * self.fraction;
        // Height limit (section 7): lowered to the cap, still looking at the pivot.
        let (mut yaw, mut down) = (yaw, down);
        let cap = t.pos.y + HEIGHT_LIMIT;
        if at.y > cap {
            at.y = cap;
            let p = pivot(t.pos, t.rot);
            let flat = (p.x - at.x).hypot(p.z - at.z);
            if flat > 1e-6 {
                down = (at.y - p.y).atan2(flat).to_degrees();
                yaw = (p.x - at.x).atan2(-(p.z - at.z)).to_degrees();
            }
        }
        if let Some(s) = self.log.as_mut() {
            *s += t.dt;
            if *s >= 0.5 {
                *s = 0.0;
                println!("chase cam: truck {:.2},{:.2},{:.2} cam {:.2},{:.2},{:.2} fraction {:.3} from-origin {:.2} m", t.pos.x, t.pos.y, t.pos.z, at.x, at.y, at.z, self.fraction, (at - t.pos).length());
            }
        }
        (at.to_array(), yaw, down, fov)
    }
}

/// Speed fov (spec N2, chase branch): factor 1.2 (the code default; no truck unit sets it), full at 200 km/h
/// (`s = min(km/h x 0.005, 1)`), the multiplier moves toward `1 + 0.2 s` by at most 2.5 a second and snaps when within the step.
const FOV_FACTOR: f64 = 1.2;
const FOV_RATE: f64 = 2.5;
fn fov_step(mult: f64, speed_ms: f64, dt: f64) -> f64 {
    let s = (speed_ms.abs() * 3.6 * 0.005).min(1.0);
    let target = 1.0 + (FOV_FACTOR - 1.0) * s;
    let step = FOV_RATE * dt;
    if (target - mult).abs() <= step { target } else if target > mult { mult + step } else { mult - step }
}

/// The cab point the pull-in sweep starts at (spec 6.9.1 step 2, N1): the first `cam_cabin` locator (prefix match, so
/// `cam_cabin_a` to `_c` count: cameras-complete 12-10 late correction of N1) found by walking the accessory models in
/// accessory order (chassis, cabin, interior, and so on), else the vehicle's own model (we keep no list apart from the
/// accessories), else `None`: the stored point stays at the origin. The caller lists only parts visible in the instance
/// variant (ICAM-2). `found` holds (accessory index, locator position in the truck frame).
pub fn pick_cab_point(found: &[(usize, Vec3)]) -> Option<Vec3> {
    found.iter().min_by_key(|f| f.0).map(|f| f.1)
}

/// How the shape test (6.9.6) answered for a hit's shape at the pulled-in point: inside, outside, or another shape kind.
#[derive(Clone, Copy, PartialEq, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum Inside {
    Yes,
    No,
    OtherKind,
}

/// One sweep hit for the walk of 6.9.4 (list nearest first). `back` is the back sweep's answer for this hit's shape:
/// (it hit this same shape, fraction of the full length).
#[cfg_attr(not(test), allow(dead_code))]
pub struct WalkHit {
    pub fraction: f64,
    pub group1: bool,
    pub actor: u32,
    pub test: Inside,
    pub back: Option<(bool, f64)>,
}

/// Spec 6.9.4 on a fixed hit list (nearest first), full length `l`, kept state `f`, frame time `dt`: the new kept fraction.
/// Not wired to the live sweep (it has no shape groups yet, open checks C2 to C4, C6); the oracle table runs it.
#[cfg_attr(not(test), allow(dead_code))]
pub fn walk(hits: &[WalkHit], l: f64, f: f64, dt: f64) -> f64 {
    let mut a = l;
    let mut body: Option<u32> = None;
    'walk: for k in (0..hits.len()).rev() {
        let d = hits[k].fraction * l;
        if body == Some(hits[k].actor) || hits[k].group1 {
            a = d;
            continue;
        }
        for j in (0..=k).rev() {
            let accept = match hits[j].test {
                Inside::Yes => true,
                Inside::No => false,
                Inside::OtherKind => match hits[j].back {
                    None => true,
                    Some((same, frac)) => !same || frac * l < RADIUS,
                },
            };
            if accept {
                a = d;
                body = Some(hits[k].actor);
                continue 'walk;
            }
        }
        break; // stop the whole walk; A keeps its value
    }
    pull(f, (a / l).clamp(LEAST, 1.0), dt)
}

/// One frame of the pull-in: toward `free` at 0.9 per second coming in, 0.3 going out.
fn pull(fraction: f64, free: f64, dt: f64) -> f64 {
    if free < fraction { (fraction - IN_SPEED * dt).max(free) } else { (fraction + OUT_SPEED * dt).min(free) }
}

/// The farthest of the nearest hits per placed copy: the stock walk goes through the hits of the sweep, one per shape,
/// from the farthest, and a group-1 hit passes at once (chase-camera.md 6.3). All triangles of a copy come in one run.
#[derive(Default)]
struct Farthest {
    copy: Option<u32>,
    near: Option<f32>,
    far: Option<f32>,
}

impl Farthest {
    /// How far a triangle of `copy` still needs to be looked for: not past this copy's nearest hit so far.
    fn bound(&self, copy: u32, len: f32) -> f32 {
        if self.copy == Some(copy) { self.near.unwrap_or(len) } else { len }
    }

    fn add(&mut self, copy: u32, hit: Option<f32>) {
        if self.copy != Some(copy) {
            self.close();
            self.copy = Some(copy);
        }
        if let Some(t) = hit {
            self.near = Some(self.near.map_or(t, |n| n.min(t)));
        }
    }

    /// The copies of one sector are done (copy numbers are per sector).
    fn close(&mut self) {
        if let Some(n) = self.near.take() {
            self.far = Some(self.far.map_or(n, |f| f.max(n)));
        }
        self.copy = None;
    }
}

/// How far the 0.3 m sphere's centre gets from `from` along `dir` (unit) when stock's walk stops it: the farthest of the
/// nearest hits of each shape, within `len`. The `invis` group is not seen.
fn sweep_length(from: DVec3, dir: DVec3, len: f64) -> Option<f64> {
    let to = from + dir * len;
    let obs = super::collide_view::obstacles(from.to_array())?;
    let mut walk = Farthest::default();
    for sec in obs.sectors() {
        let o = DVec3::from(sec.origin);
        let (a, b) = ((from - o).as_vec3(), (to - o).as_vec3());
        let pad = Vec3::splat(RADIUS as f32);
        let d = dir.as_vec3();
        sec.query_copies(a.min(b) - pad, a.max(b) + pad, &mut |copy, kind, tri| {
            if kind == wts_world::collide::Kind::CollInvis {
                return; // the camera ignores the `invis` group (spec 6.2)
            }
            let hit = sweep::sphere_triangle(a, d, walk.bound(copy, len as f32), RADIUS as f32, tri);
            walk.add(copy, hit);
        });
        walk.close();
    }
    walk.far.map(f64::from)
}

/// How far the segment from `from` along `dir` (unit) goes before the first obstacle triangle, if one is in `len`.
pub fn clear_length(from: DVec3, dir: DVec3, len: f64) -> Option<f64> {
    let to = from + dir * len;
    let obs = super::collide_view::obstacles(from.to_array())?;
    let mut best: Option<f64> = None;
    for sec in obs.sectors() {
        let o = DVec3::from(sec.origin);
        let (a, b) = ((from - o).as_vec3(), (to - o).as_vec3());
        let pad = Vec3::splat(RADIUS as f32);
        let d = dir.as_vec3();
        sec.query(a.min(b) - pad, a.max(b) + pad, &mut |kind, tri| {
            if kind == wts_world::collide::Kind::CollInvis {
                return; // the camera ignores the `invis` group (spec 6.3)
            }
            if let Some(t) = segment_triangle(a, d, len as f32, tri) {
                let t = f64::from(t);
                if best.is_none_or(|b| t < b) {
                    best = Some(t);
                }
            }
        });
    }
    best
}

/// Moeller-Trumbore, both faces: the distance along the ray where it crosses the triangle, within `max`.
fn segment_triangle(o: Vec3, d: Vec3, max: f32, tri: [Vec3; 3]) -> Option<f32> {
    let (e1, e2) = (tri[1] - tri[0], tri[2] - tri[0]);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-9 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - tri[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t >= 0.0 && t <= max).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn truck(trailer: Option<&Trailer>, speed: f64) -> Truck<'_> {
        Truck { pos: DVec3::ZERO, rot: Quat::IDENTITY, speed, trailer, orbit_deg: 0.0, dt: 0.016 }
    }

    #[test]
    fn ray_crosses_a_triangle_from_either_side() {
        let tri = [Vec3::new(-1.0, -1.0, 5.0), Vec3::new(1.0, -1.0, 5.0), Vec3::new(0.0, 2.0, 5.0)];
        assert!((segment_triangle(Vec3::ZERO, Vec3::Z, 10.0, tri).unwrap() - 5.0).abs() < 1e-5);
        assert!((segment_triangle(Vec3::new(0.0, 0.0, 9.0), Vec3::NEG_Z, 10.0, tri).unwrap() - 4.0).abs() < 1e-5);
        assert!(segment_triangle(Vec3::ZERO, Vec3::Z, 4.0, tri).is_none());
        assert!(segment_triangle(Vec3::new(3.0, 0.0, 0.0), Vec3::Z, 10.0, tri).is_none());
    }

    #[test]
    // cameras-mirrors-complete R9
    fn truck_alone_sits_where_stock_does() {
        // cameras-complete CAM-B1, CAM-B2
        assert!(!USE_15M_VARIANT && !RAILING_MODEL);
        let (at, yaw, down, fov) = Chase::default().place(&truck(None, 0.0));
        // cameras-complete 3, cameras-mirrors-complete 3 (rest pose, 3.1). Spec section 2: up 1.5 + 9 sin 18 = 4.28, back 9 cos 18 - 1.5 = 7.06 (truck faces -Z, so behind is +Z).
        assert!((at[1] - 4.281).abs() < 1e-3 && (at[2] - 7.060).abs() < 1e-3 && at[0].abs() < 1e-9, "{at:?}");
        assert!(yaw.abs() < 1e-9 && (down - 18.0).abs() < 1e-9 && (fov - 48.517).abs() < 1e-3);
    }

    #[test]
    // cameras-mirrors-complete R8, R10
    fn trailer_starts_at_10_5_and_12_5_degrees_and_the_term_follows_the_view() {
        let tr = Trailer { forward: DVec3::NEG_Z, length: 12.7 };
        let (at, _, down, _) = Chase::default().place(&truck(Some(&tr), 0.0));
        assert!((down - 12.5).abs() < 1e-9);
        let d = 10.5 + 12.7 * 12.5_f64.to_radians().cos().powi(2);
        let back = (d * 12.5_f64.to_radians().cos() - 1.5, 1.5 + d * 12.5_f64.to_radians().sin());
        assert!((at[2] - back.0).abs() < 1e-6 && (at[1] - back.1).abs() < 1e-6, "{at:?} {back:?}");
        // Seen from the side the term is 0.
        let side = Trailer { forward: DVec3::X, length: 12.7 };
        let (at, ..) = Chase::default().place(&truck(Some(&side), 0.0));
        assert!((at[2] - (10.5 * 12.5_f64.to_radians().cos() - 1.5)).abs() < 1e-6);
    }

    #[test]
    // cameras-mirrors-complete R12
    fn stick_adds_radians_a_second_and_recenter_snaps_or_eases() {
        let mut c = Chase::default();
        c.place(&truck(None, 0.0));
        // Full right and up for one second at dt 0.01: 1 rad/s = 57.3 degrees a second.
        c.stick = (1.0, 1.0);
        for _ in 0..100 {
            c.place(&Truck { dt: 0.01, ..truck(None, 0.0) });
        }
        assert!((c.manual - 57.2958).abs() < 0.01, "{}", c.manual);
        assert_eq!(c.elevation, 0.0, "stick up looks up until the pitch limit");
        c.stick = (0.0, 0.0);
        // Speed 0: snap straight behind at the default pitch.
        c.start_recenter(false, 0.0);
        assert_eq!((c.manual, c.elevation), (0.0, 18.0));
        // Animated: ease-out, arrives, and a mouse turn cancels it.
        c.manual = 90.0;
        c.elevation = 40.0;
        c.start_recenter(false, 2.0);
        let mut last = c.manual;
        for _ in 0..1000 {
            c.step_blend(0.01);
            assert!(c.manual <= last + 1e-9);
            last = c.manual;
            if c.blend.is_none() {
                break;
            }
        }
        assert!(c.manual.abs() < 1e-9 && (c.elevation - 18.0).abs() < 1e-9, "{} {}", c.manual, c.elevation);
        c.manual = 90.0;
        c.start_recenter(false, 2.0);
        c.blend = None;
        c.step_blend(0.5);
        assert_eq!(c.manual, 90.0);
    }

    #[test]
    fn height_limit_lowers_the_camera_and_keeps_looking_at_the_pivot() {
        // Looking along the trailer at 50 degrees: 12.5 + 12.7 out at the top of the range is above 10.5 m.
        let tr = Trailer { forward: DVec3::NEG_Z, length: 12.7 };
        let mut c = Chase::default();
        c.place(&truck(Some(&tr), 0.0));
        c.zoom = 12.5;
        c.dist = 12.5;
        c.elevation = 50.0;
        let (at, _, down, _) = c.place(&truck(Some(&tr), 0.0));
        assert!((at[1] - 10.5).abs() < 1e-9, "{at:?}");
        assert!(down < 50.0 && down > 0.0);
        // The pivot sits on the view axis: from the camera, 1.5 m up at the truck's origin height.
        let flat = (at[2] - -1.5).abs();
        assert!((((at[1] - 1.5) / flat).atan().to_degrees() - down).abs() < 1e-6);
    }

    #[test]
    // cameras-mirrors-complete R13
    fn the_walk_keeps_the_farthest_of_each_shapes_nearest_hit() {
        let mut w = Farthest::default();
        // Copy 0: hit at 5 then nearer at 3 (a wall's two faces); copy 1: hit at 4; copy 2: no hit.
        assert_eq!(w.bound(0, 10.0), 10.0);
        w.add(0, Some(5.0));
        assert_eq!(w.bound(0, 10.0), 5.0);
        w.add(0, Some(3.0));
        w.add(1, Some(4.0));
        assert_eq!(w.bound(1, 10.0), 4.0);
        w.add(2, None);
        w.close();
        assert_eq!(w.far, Some(4.0));
        // The next sector starts over its copy numbers but keeps the farthest.
        w.add(0, Some(2.0));
        w.close();
        assert_eq!(w.far, Some(4.0));
        w.add(0, Some(7.5));
        w.close();
        assert_eq!(w.far, Some(7.5));
        assert_eq!(Farthest::default().far, None);
    }

    fn rows(tsv: &str) -> Vec<Vec<f64>> {
        tsv.lines().skip(1).map(|l| l.split('\t').map(|c| c.parse().unwrap()).collect()).collect()
    }

    #[test]
    fn n2_speed_fov_matches_the_oracle_table() {
        // Camera 1 rows are the chase branch (camera 2 rows are the interior branch, interior_cam.rs).
        let mut n = 0;
        for r in rows(include_str!("../tests/data/chase-fov.tsv")).into_iter().filter(|r| r[0] == 1.0) {
            let (kmh, dt, mult_after, fov_deg) = (r[1], r[2], r[10], r[11]);
            let m = fov_step(1.0, kmh / 3.6, dt);
            assert!((m - mult_after).abs() < 1e-5, "kmh {kmh} dt {dt}: {m} vs {mult_after}");
            assert!((m * f64::from(FILE_FOV) - fov_deg).abs() < 1e-3, "fov at {kmh} km/h");
            n += 1;
        }
        assert_eq!(n, 12);
    }

    #[test]
    // cameras-mirrors-complete R13
    fn n11_pull_in_walk_matches_the_oracle_table() {
        let mut n = 0;
        for r in rows(include_str!("../tests/data/chase-pullin.tsv")) {
            let (l, dt, state, count) = (r[0], r[1], r[2], r[3] as usize);
            let hits: Vec<WalkHit> = (0..count)
                .map(|i| WalkHit {
                    fraction: r[4 + i],
                    group1: r[7 + i] == 32.0, // the table's group mask for group 1
                    actor: i as u32,
                    test: match r[10 + i] as u8 { 0 => Inside::Yes, 1 => Inside::No, _ => Inside::OtherKind },
                    back: (r[13] != 0.0).then_some((true, r[14])),
                })
                .collect();
            let f = walk(&hits, l, state, dt);
            assert!((f - r[15]).abs() < 1e-6, "row {n}: {f} vs {}", r[15]);
            n += 1;
        }
        assert_eq!(n, 23);
    }

    #[test]
    // cameras-mirrors-complete R13
    fn n1_cam_cabin_comes_from_the_first_accessory_that_has_it() {
        let cabin = Vec3::new(0.0, 3.9236, -0.1364);
        assert_eq!(pick_cab_point(&[(1, cabin)]), Some(cabin));
        // Accessory order decides, not the order the parts happened to be placed in.
        assert_eq!(pick_cab_point(&[(2, Vec3::ONE), (0, cabin), (1, Vec3::Y)]), Some(cabin));
        assert_eq!(pick_cab_point(&[]), None);
    }

    #[test]
    // cameras-mirrors-complete R13
    fn pull_in_rates_and_least_fraction() {
        // In at 0.9 of the length a second, out at 0.3, neither past the target.
        assert!((pull(1.0, 0.2, 0.1) - 0.91).abs() < 1e-12);
        assert!((pull(0.2, 1.0, 0.1) - 0.23).abs() < 1e-12);
        assert_eq!(pull(0.25, 0.2, 1.0), 0.2);
        assert_eq!(pull(0.95, 1.0, 1.0), 1.0);
        let run = |from: f64, to: f64| (1..1000).scan(from, |f, i| {
            *f = pull(*f, to, 0.01);
            Some((i, *f))
        }).find(|&(_, f)| f == to).map(|(i, _)| f64::from(i) * 0.01).unwrap();
        // A full pull-in takes about 1.1 s, a full release about 3.3 s (section 6.5).
        assert!((run(1.0, LEAST) - 0.95 / 0.9).abs() < 0.02);
        assert!((run(LEAST, 1.0) - 0.95 / 0.3).abs() < 0.02);
    }

    #[test]
    // cameras-mirrors-complete R8
    fn mouse_counts_wheel_notches_and_their_limits() {
        let mut p = Pending { live: false, mouse: (0.0, 0.0), wheel: 0.0, map_open: false, cab: None, recenter: false };
        let motion = DeviceEvent::MouseMotion { delta: (100.0, -50.0) };
        p.event(&motion);
        assert_eq!(p.mouse, (0.0, 0.0));
        p.live = true;
        p.event(&motion);
        p.event(&DeviceEvent::MouseWheel { delta: MouseScrollDelta::LineDelta(0.0, 2.0) });
        assert_eq!((p.mouse, p.wheel), ((100.0, -50.0), 2.0));
        let mut c = Chase::default();
        c.place(&truck(None, 0.0));
        // 100 counts right and 50 forward: 3.96 degrees right, 1.98 degrees less down (0.33 x 0.12 a count).
        c.turn(100.0, -50.0);
        let (_, yaw, down, _) = c.place(&truck(None, 0.0));
        assert!((yaw - 3.96).abs() < 1e-9 && (down - 16.02).abs() < 1e-9, "{yaw} {down}");
        // The turn stays, and goes all the way round.
        c.turn(360.0 / MOUSE_DEG, 0.0);
        assert!((c.manual - 3.96).abs() < 1e-9);
        c.zoom_by(1.0);
        c.place(&truck(None, 0.0));
        assert!((c.zoom - 9.6).abs() < 1e-9);
        c.zoom_by(100.0);
        c.place(&truck(None, 0.0));
        assert_eq!(c.zoom, 10.5);
        let tr = Trailer { forward: DVec3::NEG_Z, length: 12.7 };
        c.zoom_by(100.0);
        c.place(&truck(Some(&tr), 0.0));
        assert_eq!(c.zoom, 12.5);
    }

    #[test]
    // cameras-mirrors-complete R11
    fn smoothing_zoom_and_pullback_follow_the_spec() {
        let mut c = Chase::default();
        c.place(&truck(None, 0.0));
        c.zoom_by(-100.0);
        assert!(c.zoom <= 9.0);
        c.place(&truck(None, 0.0));
        assert!((c.zoom - 6.5).abs() < 1e-9);
        let before = c.dist;
        c.place(&truck(None, 0.0));
        assert!(((before - 6.5) * (1.0 - 0.016 * 3.0) - (c.dist - 6.5)).abs() < 1e-9);
        assert!((Chase::dynamic_target(40.0 / 3.6) - 1.0).abs() < 1e-9 && Chase::dynamic_target(10.0 / 3.6) == 0.0);
        assert!((Chase::dynamic_target(27.5 / 3.6) - 0.5).abs() < 1e-9);
        c.turn(0.0, 10000.0);
        assert_eq!(c.elevation, 50.0);
        c.turn(0.0, -10000.0);
        assert_eq!(c.elevation, 0.0);
    }
}
