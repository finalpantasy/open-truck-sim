#![allow(dead_code)]
//! Player camera rules as pure functions (spec cameras-complete): switching and default (section 1), the cam1 look
//! update and clamp (IC-L1 to IC-L6), range blend (IC-R1, IC-R3, IC-R4), auto-center timer (AC-1 to AC-3), horizon
//! lock (HL-1 to HL-4), driver-body limits (IC-H3, IC-H4) and stock data constants (IC-D3, IC-P1).
//! Behind a hook later; nothing here changes the picture until `play.rs` calls it.
//! Section ids: cameras-complete 7.1 (look update), 7.5 (range blend, head physics, driver body), 7.6 (horizon lock), 7.7 (auto-center),
//! IC-D1, IC-D2, IC-R2, IC-H1, IC-P1a, IC-P1b.
//! cameras-mirrors-complete 1, 2, 4, R4, R6, R15, R21, R22, R23 (slots and cycling, per-camera data, cam1 fov and look).
//! Open and left out: IC-L7 preset table values (RUN CAM-K5), IC-H2 inputs (IC-H4 open), IC-M1.

// ---- Section 1: switching ----------------------------------------------------------------------------------

/// Camera impulse to slot, in the game's fixed order (cameras-complete 1): cam1 -> 2, cam2 -> 1, cam3 -> 7, cam4 -> 5,
/// cam5 -> 4, cam6 -> 3, cam7 -> 6, cam8 -> 9, then slot 12 and the developer slot 0.
pub const SLOT_TABLE: [u8; 10] = [2, 1, 7, 5, 4, 3, 6, 9, 12, 0];

/// Slot of `camN` (1 to 8), None otherwise (cameras-complete 1).
pub fn slot_of_cam(n: u8) -> Option<u8> {
    (1..=8).contains(&n).then(|| SLOT_TABLE[usize::from(n) - 1])
}

/// `camcycle` (cameras-complete 2): position p of the current slot in the table; candidate (p + 1) mod 8, stepping by 1
/// mod 8 while unavailable; a slot not in the table switches to slot 2. None when nothing is available.
pub fn cam_cycle(current: u8, available: impl Fn(u8) -> bool) -> Option<u8> {
    let Some(p) = SLOT_TABLE.iter().position(|&s| s == current) else { return Some(2) };
    let mut c = (p + 1) % 8;
    for _ in 0..8 {
        if available(SLOT_TABLE[c]) {
            return Some(SLOT_TABLE[c]);
        }
        c = (c + 1) % 8;
    }
    None
}

/// Camera slot loaded from a save (cameras-complete 4 of section 1, default camera): stored 0, 11, 13, 14 or an
/// unavailable camera loads as slot 2 (interior); anything else loads as is.
pub fn load_slot(stored: u8, available: impl Fn(u8) -> bool) -> u8 {
    if matches!(stored, 0 | 11 | 13 | 14) || !available(stored) { 2 } else { stored }
}

// ---- IC-L: look update and clamp ----------------------------------------------------------------------------

/// Limits in degrees from the range blend (IC-R1) plus the live view angles.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub left: f64,
    pub right: f64,
    pub up: f64,
    pub down: f64,
    /// Live horizontal and vertical view angles, degrees.
    pub h: f64,
    pub v: f64,
}

/// View-edge clamp (IC-L4): yaw in [R + H/2, L - H/2], pitch in [D + V/2, U - V/2], degrees to radians; a mirrored
/// view uses yaw in [-(L - H/2), -(R + H/2)] and leaves pitch alone. Radians in and out.
pub fn view_edge_clamp(yaw: f64, pitch: f64, l: &Limits, mirrored: bool) -> (f64, f64) {
    let (lo, hi) = (l.right + l.h / 2.0, l.left - l.h / 2.0);
    let (lo, hi) = if mirrored { (-hi, -lo) } else { (lo, hi) };
    let y = yaw.clamp(lo.to_radians(), hi.to_radians());
    let p = pitch.clamp((l.down + l.v / 2.0).to_radians(), (l.up - l.v / 2.0).to_radians());
    (y, p)
}

/// Inputs of one cam1 look frame (IC-L1).
#[derive(Clone, Copy, Debug, Default)]
pub struct LookFrame {
    /// Mouse axes in radians per second.
    pub yaw_axis: f64,
    pub pitch_axis: f64,
    pub dt: f64,
    /// A recenter is running: the mouse term is skipped.
    pub recentering: bool,
    /// Stick/key term on, with its axes (degrees) and per-camera scale `s`.
    pub stick_on: bool,
    pub stick_yaw: f64,
    pub stick_pitch: f64,
    pub stick_scale: f64,
    /// Window block range [lo, hi] degrees, when the player vehicle's window value is below `g_cam_window_block`.
    pub window_block: Option<(f64, f64)>,
    pub mirrored: bool,
}

/// Result of a look frame: the new yaw and pitch (radians) and whether the glide and preset accumulators were zeroed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LookOut {
    pub yaw: f64,
    pub pitch: f64,
    pub zero_accumulators: bool,
}

/// Mouse term (IC-L2): a mouse axis above 2 degrees per second zeroes the accumulators first.
pub const MOUSE_ZERO: f64 = 0.034_906_585;
/// Stick term zeroing threshold and unit (IC-L3).
pub const STICK_ZERO: f64 = 0.001_745_3;
pub const DEG: f64 = 0.017_453_292;

/// One look frame in the order of IC-L1: mouse, stick, window block, view-edge clamp, accumulators zeroed.
pub fn look_frame(yaw: f64, pitch: f64, f: &LookFrame, lim: &Limits) -> LookOut {
    let (mut y, mut p) = (yaw, pitch);
    let mut zero = true; // step (5): the accumulators are zeroed at the end of every frame
    if !f.recentering {
        y += f.yaw_axis * f.dt;
        p += f.pitch_axis * f.dt;
        zero |= f.yaw_axis.abs().max(f.pitch_axis.abs()) > MOUSE_ZERO;
    }
    if f.stick_on {
        y += f.stick_yaw * DEG * f.stick_scale;
        p += f.stick_pitch * DEG * f.stick_scale;
    }
    if let Some((lo, hi)) = f.window_block {
        let (lo, hi) = if f.mirrored { (-hi, -lo) } else { (lo, hi) };
        y = y.clamp(lo.to_radians(), hi.to_radians());
    }
    let (y, p) = view_edge_clamp(y, p, lim, f.mirrored);
    LookOut { yaw: y, pitch: p, zero_accumulators: zero }
}

// ---- IC-R: range blend ---------------------------------------------------------------------------------------

/// One interior range (IC-R1): azimuth span in degrees and the values that blend across it.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub start: f64,
    pub end: f64,
    pub up: (f64, f64),
    pub down: (f64, f64),
    pub pitch: (f64, f64),
    pub yaw: (f64, f64),
    pub shift: ([f64; 3], [f64; 3]),
}

/// Blended values at a yaw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blend {
    pub up: f64,
    pub down: f64,
    pub default_pitch: f64,
    pub default_yaw: f64,
    pub shift: [f64; 3],
}

/// The first range containing the yaw (degrees, [start, end)) blends linearly (IC-R1); a mirrored view reads the table
/// at the opposite yaw and negates the shift x and the default yaw (IC-R3). None when no range matches.
pub fn range_blend(ranges: &[Range], yaw_rad: f64, mirrored: bool) -> Option<Blend> {
    let y = if mirrored { -yaw_rad } else { yaw_rad };
    let deg = y * 57.295_78;
    let r = ranges.iter().find(|r| deg >= r.start.min(r.end) && deg < r.start.max(r.end))?;
    let span = r.end - r.start;
    let t = if span.abs() < 0.01 { 0.0 } else { ((deg - r.start) / span).clamp(0.0, 1.0) };
    let l = |a: (f64, f64)| a.0 + (a.1 - a.0) * t;
    let mut shift = [0.0; 3];
    for (i, s) in shift.iter_mut().enumerate() {
        *s = r.shift.0[i] + (r.shift.1[i] - r.shift.0[i]) * t;
    }
    let mut b = Blend { up: l(r.up), down: l(r.down), default_pitch: l(r.pitch), default_yaw: l(r.yaw), shift };
    if mirrored {
        b.shift[0] = -b.shift[0];
        b.default_yaw = -b.default_yaw;
    }
    Some(b)
}

/// Default clamp after the blend (IC-R4): yaw to [R + H/2, L - H/2] (mirrored negated and swapped), pitch to
/// [D + V/2, U - V/2]; all degrees.
pub fn clamp_default(b: &mut Blend, l: &Limits, mirrored: bool) {
    let (lo, hi) = (l.right + l.h / 2.0, l.left - l.h / 2.0);
    let (lo, hi) = if mirrored { (-hi, -lo) } else { (lo, hi) };
    b.default_yaw = b.default_yaw.clamp(lo, hi);
    b.default_pitch = b.default_pitch.clamp(l.down + l.v / 2.0, l.up - l.v / 2.0);
}

// ---- ICD2: the 579 interior unit ranges -----------------------------------------------------------------------------

/// Per-truck camera selection of the 579 (cameras-complete IC-D1): the 11 slot fields of `accessory_truck_data`, in file order.
pub const TRUCK_CAM_FIELDS: [&str; 11] = ["behind", "interior", "interior_oculus", "bumper", "window", "cabin", "wheel", "top", "tv", "wander", "debug"];

/// Units a stock 579 names for the first ten fields (cameras-complete IC-D1; `interior_oculus` is the VR twin, left out).
pub const R579_CAM_UNITS: [(&str, &str); 9] = [
    ("behind", "behind.basic"),
    ("interior", "interior.peterbilt.579"),
    ("bumper", "bumper.basic"),
    ("window", "window.basic"),
    ("cabin", "cabin.basic"),
    ("wheel", "wheel.basic"),
    ("top", "top.basic"),
    ("tv", "tv.basic"),
    ("wander", "wander"),
];

/// Top-level limits of the 579 interior unit (cameras-complete IC-D2): R -180, L 210, U 73, D -50, h fov 65.
pub const R579_LIMITS: (f64, f64, f64, f64, f64) = (-180.0, 210.0, 73.0, -50.0, 65.0);

/// The seven ranges of the 579 interior unit (cameras-complete IC-D2): left1 to left5, right1, right2. Right ranges run
/// from the larger yaw to the smaller one, as the unit lists them.
pub fn r579_ranges() -> [Range; 7] {
    let r = |start, end, up, down, pitch, yaw, shift| Range { start, end, up, down, pitch, yaw, shift };
    [
        r(30.0, 60.0, (73.0, 73.0), (-50.0, -49.0), (-9.5, -9.5), (0.0, 0.0), ([0.0; 3], [0.0, 0.0, -0.2])),
        r(60.0, 90.0, (73.0, 73.0), (-49.0, -49.0), (-9.5, -7.0), (0.0, 0.0), ([0.0, 0.0, -0.2], [0.0, 0.0, -0.3])),
        r(90.0, 105.0, (73.0, 73.0), (-49.0, -49.0), (-7.0, -7.0), (0.0, 155.0), ([0.0, 0.0, -0.3], [-0.5, -0.1, -0.3])),
        r(105.0, 120.0, (73.0, 73.0), (-49.0, -70.0), (-7.0, -20.0), (155.0, 180.0), ([-0.5, -0.1, -0.3], [-0.75, -0.1, -0.3])),
        r(120.0, 210.0, (73.0, 90.0), (-70.0, -70.0), (-20.0, -20.0), (180.0, 180.0), ([-0.75, -0.1, -0.3], [-0.85, -0.18, -0.3])),
        r(-30.0, -90.0, (73.0, 73.0), (-50.0, -49.0), (-9.5, -9.5), (0.0, 0.0), ([0.0; 3], [0.1, 0.0, -0.4])),
        r(-90.0, -180.0, (73.0, 73.0), (-49.0, -49.0), (-9.5, -7.0), (0.0, 0.0), ([0.1, 0.0, -0.4], [0.2, 0.0, -0.2])),
    ]
}

/// Head shift endpoint plus the stored seat triple (cameras-complete IC-R2): an endpoint that is exactly (0, 0, 0) is added
/// to the unit head offset PLUS the player's saved seat offset; a nonzero endpoint to the unit head offset only.
pub fn shift_endpoint(endpoint: [f64; 3], unit_head: [f64; 3], saved_seat: [f64; 3]) -> [f64; 3] {
    let zero = endpoint == [0.0; 3];
    let mut o = [0.0; 3];
    for i in 0..3 {
        o[i] = endpoint[i] + unit_head[i] + if zero { saved_seat[i] } else { 0.0 };
    }
    o
}

// ---- IC-H1: physical head movement -------------------------------------------------------------------------------

/// Head displacement (vehicle space) and the camera quaternion [w, x, y, z] of the physical head movement
/// (cameras-complete IC-H1). `physics` is `g_cam_physics` nonzero, `value` `g_cam_physics_value`, `k` the per-vehicle ramp,
/// `a_len` the pendulum length A, `roll` the cab roll scalar, `pitch` and `height` the driver states, `(b, c)` the two stored
/// offsets. Off (or value <= 0.01): zero displacement, identity.
pub fn head_physics(physics: bool, value: f64, k: f64, a_len: f64, roll: f64, pitch: f64, height: f64, b: f64, c: f64) -> ([f64; 3], Quat) {
    if !physics || value <= 0.01 {
        return ([0.0; 3], [1.0, 0.0, 0.0, 0.0]);
    }
    let s = value * k;
    let (theta, phi) = (s * roll, (b + pitch) * s);
    let d = [a_len * theta.sin(), a_len * phi.cos() * theta.cos() + (height + c) * s - a_len, a_len * phi.sin()];
    let q = if s <= 0.01 { [1.0, 0.0, 0.0, 0.0] } else { [(theta / 2.0).cos(), 0.0, 0.0, (theta / 2.0).sin()] };
    (d, q)
}

// ---- AC: auto-center ------------------------------------------------------------------------------------------

/// The idle timer of auto-center (AC-1 to AC-3).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AutoCenter {
    pub timer: f64,
}

impl AutoCenter {
    /// One frame. `delay` is `g_cam_auto_center_delay` (0 leaves the timer alone), `idle_blockers` is look input active
    /// or the zoom/look-held flag, `reverse` the gear flag, `speed` the signed speed in m/s. Returns true on the frame
    /// the recenter starts (timer strictly greater than the delay).
    pub fn frame(&mut self, active: bool, delay: f64, idle_blockers: bool, reverse: bool, speed: f64, dt: f64) -> bool {
        if !active || delay <= 0.0 {
            return false;
        }
        let speed_ok = if reverse { speed <= -0.1 } else { speed >= 2.0 };
        if idle_blockers || !speed_ok {
            self.timer = 0.0;
            return false;
        }
        self.timer += dt;
        self.timer > delay
    }
}

// ---- HL: horizon lock ------------------------------------------------------------------------------------------

type Quat = [f64; 4]; // w, x, y, z

fn qmul(a: Quat, b: Quat) -> Quat {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

fn axis_quat(axis: usize, deg: f64) -> Quat {
    let h = deg.to_radians() / 2.0;
    let mut q = [h.cos(), 0.0, 0.0, 0.0];
    q[axis + 1] = h.sin();
    q
}

/// Pitch and roll in degrees of a (w, x, y, z) orientation (HL-1): R = Ry(heading) Rx(pitch) Rz(roll); pitch =
/// asin(clamp(-R12)); roll = atan2(R10, R11) when |pitch| < 89.9 deg, else 0.
pub fn pitch_roll(q: Quat) -> (f64, f64) {
    let [w, x, y, z] = q;
    let r12 = 2.0 * (y * z - w * x);
    let r10 = 2.0 * (x * y + w * z);
    let r11 = 1.0 - 2.0 * (x * x + z * z);
    let pitch = (-r12).clamp(-1.0, 1.0).asin().to_degrees();
    let roll = if pitch.abs() < 89.9 { r10.atan2(r11).to_degrees() } else { 0.0 };
    (pitch, roll)
}

/// Correction magnitude of one angle (HL-2): c(a) = L x 90 x (x - x^3), x = a / 90, for |a| < 90, else 0.
pub fn horizon_curve(lock: f64, a_deg: f64) -> f64 {
    if a_deg.abs() >= 90.0 {
        return 0.0;
    }
    let x = a_deg / 90.0;
    lock * 90.0 * (x - x * x * x)
}

/// The correction rotation (HL-3): C = Ry(cp sin(roll)) x Rx(-cp cos(roll)) x Rz(-cr), degrees. `lock` is clamped to
/// at most 1; lock <= 0 skips the step (identity).
pub fn horizon_correction(q: Quat, lock: f64) -> Quat {
    let lock = lock.min(1.0);
    if lock <= 0.0 {
        return [1.0, 0.0, 0.0, 0.0];
    }
    let (p, r) = pitch_roll(q);
    let (cp, cr) = (horizon_curve(lock, p), horizon_curve(lock, r));
    let rr = r.to_radians();
    qmul(qmul(axis_quat(1, cp * rr.sin()), axis_quat(0, -cp * rr.cos())), axis_quat(2, -cr))
}

// ---- IC-H: driver body -------------------------------------------------------------------------------------------

/// `physics_interior_camera_data` stock values (IC-P1).
pub const PITCH_LIMIT_FORWARD_DEG: f64 = 5.0;
pub const PITCH_LIMIT_BACKWARD_DEG: f64 = 8.0;
pub const HEIGHT_LIMIT_M: f64 = 0.16;
pub const SEAT_RESTITUTION: f64 = 0.8;

/// Constructor numbers (IC-H3): pendulum length A and (kp, kh, cp, ch) from the unit factors; `first_class` picks
/// (250, 1000, 65, 6), else (200, 5000, 40, 20).
pub fn body_constants(length_factor: f64, pitch_stiff: f64, height_stiff: f64, pitch_damp: f64, height_damp: f64, first_class: bool) -> (f64, [f64; 4]) {
    let k = if first_class { [250.0, 1000.0, 65.0, 6.0] } else { [200.0, 5000.0, 40.0, 20.0] };
    (length_factor * 0.2, [k[0] * pitch_stiff, k[1] * height_stiff, k[2] * pitch_damp, k[3] * height_damp])
}

/// Per-frame state clamp (IC-H4): [pitch rad, height m, pitch rate, height rate]. Pitch to [-8, +5] degrees: at the
/// forward stop the rate is reversed and scaled by the restitution, at the backward stop it is set to 0; height to
/// +-0.16 m with its rate set to 0.
pub fn clamp_body(s: &mut [f64; 4]) {
    let (fw, bw) = (PITCH_LIMIT_FORWARD_DEG.to_radians(), -PITCH_LIMIT_BACKWARD_DEG.to_radians());
    if s[0] > fw {
        s[0] = fw;
        s[2] *= -SEAT_RESTITUTION;
    } else if s[0] < bw {
        s[0] = bw;
        s[2] = 0.0;
    }
    if s[1].abs() > HEIGHT_LIMIT_M {
        s[1] = HEIGHT_LIMIT_M * s[1].signum();
        s[3] = 0.0;
    }
}

/// Base set choice (cameras-complete IC-P1b, IC-P1a.2): the interior accessory's `seat_type` token equal to `air` picks set B
/// (`first_class` of `body_constants`); another token or an absent key picks set A.
pub fn seat_is_air(seat_type: Option<&str>) -> bool {
    seat_type == Some("air")
}

/// Fade-in gain (cameras-complete IC-P1a.4): starts at 0, rises by 0.2 x frame time while below 1.
pub fn fade_gain(g: f64, dt: f64) -> f64 {
    if g < 1.0 { g + 0.2 * dt } else { g }
}

/// Height forcing of one step (cameras-complete IC-P1a.5): the filter moves 0.005 of the way to the vertical acceleration
/// first, then d = a - filtered gives forcing = filtered + sign(d) x max(|d| - 6, 0). Returns (new filtered, forcing).
pub fn height_forcing(filtered: f64, a_vertical: f64) -> (f64, f64) {
    let f = filtered + 0.005 * (a_vertical - filtered);
    let d = a_vertical - f;
    let dead = if d == 0.0 { 0.0 } else { d.signum() * (d.abs() - 6.0).max(0.0) };
    (f, f + dead)
}

// ---- cam1 fov, view reset, defaults (cameras-mirrors-complete R6, R15, R21, R22, R23) -----------------------------

/// Vertical fov from the horizontal one at the 4:3 reference (cameras-mirrors-complete R6): 2 atan(tan(h/2) * 3/4), degrees.
pub fn vertical_fov(h_deg: f64) -> f64 {
    2.0 * ((h_deg.to_radians() / 2.0).tan() * 0.75).atan().to_degrees()
}

/// Stock constants of the interior fov routine (cameras-mirrors-complete R15; `interior-camera.md` section 3).
pub const SPEED_FOV_FACTOR: f64 = 1.2;
pub const ZOOM_FOV_FACTOR: f64 = 0.5;
pub const ZOOM_SPEED: f64 = 2.5;
pub const MAX_FOV_DEG: f64 = 120.0;

/// One frame of the cam1 fov (cameras-mirrors-complete R15). `base` = camera_fov + saved user_fov, `speed_ms` the vehicle
/// speed (absolute value used), `fov_speed` = `g_cam_fov_speed` (clamped 0..1), `zoom_held` swaps the target for 0.5.
/// The multiplier moves toward its target by at most `ZOOM_SPEED` per second. Returns (new multiplier, fov degrees).
pub fn interior_fov(mult: f64, base: f64, speed_ms: f64, fov_speed: f64, zoom_held: bool, dt: f64) -> (f64, f64) {
    let s = (speed_ms.abs() * 3.6 * 0.005).min(1.0);
    let g = fov_speed.clamp(0.0, 1.0);
    let target = if zoom_held { ZOOM_FOV_FACTOR } else { 1.0 + (SPEED_FOV_FACTOR - 1.0) * g * s * (60.0 / base) };
    let step = ZOOM_SPEED * dt;
    let m = mult + (target - mult).clamp(-step, step);
    (m, (m * base).min(MAX_FOV_DEG))
}

/// Reset on a camera switch or teleport (cameras-mirrors-complete R23): yaw and pitch go to the blended range defaults;
/// the zoom state is not touched by it.
pub fn reset_look(b: &Blend) -> (f64, f64) {
    (b.default_yaw, b.default_pitch)
}

/// Stock cvar defaults of the head-movement rows (cameras-mirrors-complete R21, R22): physics on at 1.0; steering and
/// blinker turn off, value 1.0, reverse 1.
pub const CAM_PHYSICS_DEFAULT: (bool, f64) = (true, 1.0);
pub const CAM_STEERING_DEFAULT: (bool, bool, f64, i32) = (false, false, 1.0, 1);

/// Top camera stock data (IC-D3): minimum and maximum height, speed, height factor, near, far, h fov.
pub const TOP_CAM: (f32, f32, f32, f32, f32, f32, f32) = (10.0, 35.0, 2.5, 1.3, 3.0, 200.0, 70.0);

#[cfg(test)]
mod tests {
    use super::*;

    const W900: Limits = Limits { left: 210.0, right: -180.0, up: 73.0, down: -50.0, h: 70.0, v: 55.413 };

    fn near(a: f64, b: f64, e: f64) -> bool {
        (a - b).abs() < e
    }

    #[test]
    // cameras-mirrors-complete R1, R2, R3, R5
    fn switching_follows_the_slot_table_and_cycles_over_available_cameras() {
        // cameras-complete 1, 2, 4
        assert_eq!((1..=8).map(|n| slot_of_cam(n).unwrap()).collect::<Vec<_>>(), [2, 1, 7, 5, 4, 3, 6, 9]);
        assert_eq!(slot_of_cam(9), None);
        let all = |_: u8| true;
        let mut s = 2;
        let order: Vec<u8> = (0..9).map(|_| { s = cam_cycle(s, all).unwrap(); s }).collect();
        assert_eq!(order, [1, 7, 5, 4, 3, 6, 9, 2, 1], "cam1..cam8 then cam1 again");
        assert_eq!(cam_cycle(12, all), Some(1), "from position 8 the candidate is 1");
        assert_eq!(cam_cycle(13, all), Some(2), "not in the table: interior");
        assert_eq!(cam_cycle(2, |s| s != 1 && s != 7), Some(5), "skips unavailable");
        assert_eq!(cam_cycle(2, |_| false), None);
        assert_eq!([0, 11, 13, 14, 5].map(|s| load_slot(s, all)), [2, 2, 2, 2, 5]);
        assert_eq!(load_slot(5, |_| false), 2);
    }

    #[test]
    // cameras-mirrors-complete R16
    fn the_view_edge_clamp_matches_the_oracle_numbers() {
        // cameras-complete IC-L4, IC-L6
        let (y, p) = view_edge_clamp(100.0, 100.0, &W900, false);
        assert!(near(y, 3.054326, 1e-6) && near(p, 0.7905207, 1e-6), "{y} {p}");
        let (y, p) = view_edge_clamp(-100.0, -100.0, &W900, false);
        assert!(near(y, -2.5307274, 1e-6) && near(p, -0.38909498, 1e-6));
        let (y, p) = view_edge_clamp(100.0, 0.0, &W900, true);
        assert!(near(y, 2.5307274, 1e-6) && near(p, 0.0, 1e-9));
        assert!(near(view_edge_clamp(-100.0, 0.0, &W900, true).0, -3.054326, 1e-6));
        let f = LookFrame { stick_scale: 1.0, dt: 1.0 / 60.0, ..Default::default() };
        assert!(near(look_frame(3.6, 0.0, &f, &W900).yaw, 3.054326, 1e-6), "IC-L6 snap");
        assert!(near(look_frame(3.6, 0.0, &LookFrame { mirrored: true, ..f }, &W900).yaw, 2.5307274, 1e-6));
        let f = LookFrame { yaw_axis: -300.0, ..f };
        assert!(near(look_frame(3.6, 0.0, &f, &W900).yaw, -1.4000006, 1e-5), "inside the range, no snap");
    }

    #[test]
    fn a_look_frame_runs_mouse_then_stick_then_window_block_then_clamp() {
        // cameras-complete IC-L1, IC-L2, IC-L3, IC-L5, 7.1
        let f = LookFrame { pitch_axis: 20.0, dt: 1.0 / 60.0, stick_scale: 1.0, ..Default::default() };
        let o = look_frame(0.0, -0.05235988, &f, &W900);
        assert!(near(o.pitch, 0.28097346, 1e-6) && o.zero_accumulators);
        let rec = LookFrame { recentering: true, ..f };
        assert!(near(look_frame(0.0, -0.05235988, &rec, &W900).pitch, -0.05235988, 1e-9), "recenter skips the mouse");
        let st = LookFrame { stick_on: true, stick_pitch: 10.0, dt: 1.0 / 60.0, stick_scale: 1.0, ..Default::default() };
        assert!(near(look_frame(0.0, 0.0, &st, &W900).pitch, 0.17453, 1e-5));
        let wb = LookFrame { stick_on: true, stick_yaw: 400.0, stick_scale: 1.0, window_block: Some((-150.0, 150.0)), ..Default::default() };
        assert!(near(look_frame(0.0, 0.0, &wb, &W900).yaw, 2.6179938, 1e-6));
        assert!(near(look_frame(0.0, 0.0, &LookFrame { mirrored: true, ..wb }, &W900).yaw, 2.5307274, 1e-6), "narrower view edge wins");
    }

    fn r579() -> Range {
        Range { start: 30.0, end: 90.0, up: (60.0, 70.0), down: (-50.0, -40.0), pitch: (-3.0, -20.0), yaw: (0.0, 180.0), shift: ([0.0; 3], [-0.7, -0.1, -0.3]) }
    }

    #[test]
    // cameras-mirrors-complete R17
    fn the_range_blend_is_linear_and_a_mirrored_view_reads_the_opposite_side() {
        // cameras-complete IC-R1, IC-R3, IC-R4, 7.5
        let r = [r579()];
        let mid = range_blend(&r, 60.0_f64.to_radians(), false).unwrap();
        assert!(near(mid.up, 65.0, 1e-3) && near(mid.default_pitch, -11.5, 1e-3) && near(mid.shift[0], -0.35, 1e-3));
        assert!(range_blend(&r, 10.0_f64.to_radians(), false).is_none(), "no range: unit top level");
        let m = range_blend(&r, (-60.0_f64).to_radians(), true).unwrap();
        assert!(near(m.shift[0], 0.35, 1e-3) && near(m.default_yaw, -90.0, 1e-3));
        let mut b = Blend { default_yaw: 180.0, default_pitch: -20.0, ..mid };
        let l = Limits { left: 210.0, right: -180.0, up: 90.0, down: -70.0, h: 65.0, v: 51.077 };
        clamp_default(&mut b, &l, false);
        assert!(near(b.default_yaw, 177.5, 1e-9) && near(b.default_pitch, -20.0, 1e-9));
        let mut m = Blend { default_yaw: -180.0, ..b };
        clamp_default(&mut m, &l, true);
        assert!(near(m.default_yaw, -177.5, 1e-9));
        let zero = [Range { start: 5.0, end: 5.001, ..r579() }];
        assert_eq!(range_blend(&zero, 5.0005_f64.to_radians(), false).unwrap().up, 60.0, "span under 0.01 deg: t = 0");
    }

    #[test]
    // cameras-mirrors-complete R18
    fn auto_center_counts_idle_time_at_speed() {
        // cameras-complete AC-1, AC-2, AC-3, 7.7
        let mut a = AutoCenter::default();
        assert!(!a.frame(true, 0.0, false, false, 10.0, 1.0) && a.timer == 0.0, "delay 0 leaves the timer");
        assert!(!a.frame(true, 0.5, false, false, 1.999, 1.0) && a.timer == 0.0);
        assert!(!a.frame(true, 0.5, false, false, 2.0, 0.4999667));
        let mut b = AutoCenter::default();
        assert!(b.frame(true, 0.5, false, false, 2.0, 0.5000667), "strictly greater than the delay");
        let mut c = AutoCenter { timer: 0.3 };
        assert!(!c.frame(true, 0.5, true, false, 10.0, 0.1) && c.timer == 0.0, "input resets");
        let mut r = AutoCenter::default();
        r.frame(true, 5.0, false, true, -0.1, 1.0);
        assert_eq!(r.timer, 1.0);
        r.frame(true, 5.0, false, true, -0.09, 1.0);
        assert_eq!(r.timer, 0.0);
        assert!(!AutoCenter::default().frame(false, 0.5, false, false, 10.0, 1.0));
    }

    #[test]
    // cameras-mirrors-complete R20
    fn the_horizon_lock_matches_the_spec_anchors() {
        // cameras-complete HL-1, HL-2, HL-3, HL-4, 7.6
        assert!(near(horizon_curve(0.5, 40.0), 16.05, 0.01), "pitch +40, L 0.5: 16.05 deg");
        assert!(near(horizon_curve(0.5, 80.0), 8.40, 0.01));
        assert_eq!(horizon_curve(0.5, 90.0), 0.0);
        let q = qmul(qmul(axis_quat(1, 30.0), axis_quat(0, 25.0)), axis_quat(2, -15.0));
        let (p, r) = pitch_roll(q);
        assert!(near(p, 25.0, 1e-9) && near(r, -15.0, 1e-9), "{p} {r}");
        let (p, _) = pitch_roll(qmul(axis_quat(0, 100.0), [1.0, 0.0, 0.0, 0.0]));
        assert!(near(p, 80.0, 1e-9), "a 100 deg single-axis tilt reads as 80");
        let head_only = horizon_correction(axis_quat(1, 70.0), 0.5);
        assert!(near(head_only[0], 1.0, 1e-12), "heading alone: no correction");
        let c = horizon_correction(axis_quat(0, 40.0), 0.5);
        let half = 2.0 * (c[1] * c[1] + c[2] * c[2] + c[3] * c[3]).sqrt().asin();
        assert!(near(half.to_degrees(), 16.05, 0.01), "pure pitch: all about the right axis");
        assert!(c[1] < 0.0, "pitch +X is cancelled by the negative sign");
        assert_eq!(horizon_correction(axis_quat(0, 40.0), 0.0), [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(horizon_correction(axis_quat(0, 40.0), 3.0), horizon_correction(axis_quat(0, 40.0), 1.0), "L clamps to 1");
    }

    #[test]
    fn driver_body_constants_and_limits() {
        // cameras-complete IC-H3, IC-H4, IC-P1, IC-D3
        let (a, k) = body_constants(1.0, 1.0, 0.55, 0.5, 0.4, false);
        assert!(near(a, 0.2, 1e-12) && k == [200.0, 2750.0, 20.0, 8.0]);
        let (_, k) = body_constants(1.0, 1.0, 0.55, 0.5, 0.4, true);
        assert!(near(k[0], 250.0, 1e-9) && near(k[1], 550.0, 1e-9) && near(k[2], 32.5, 1e-9) && near(k[3], 2.4, 1e-9));
        let mut s = [0.2, 0.3, 1.0, 1.0];
        clamp_body(&mut s);
        assert!(near(s[0], 5.0_f64.to_radians(), 1e-12) && near(s[2], -0.8, 1e-12) && near(s[1], 0.16, 1e-12) && s[3] == 0.0);
        let mut s = [-0.5, -0.3, -1.0, -1.0];
        clamp_body(&mut s);
        assert!(near(s[0], -8.0_f64.to_radians(), 1e-12) && s[2] == 0.0 && near(s[1], -0.16, 1e-12));
        assert_eq!(TOP_CAM.0, 10.0);
    }

    #[test]
    fn cam1_fov_reset_and_defaults() {
        // cameras-mirrors-complete 2, 4, R6, R15, R21, R22, R23
        assert!(near(vertical_fov(70.0), 55.413, 1e-3) && near(vertical_fov(68.0), 53.668, 1e-3) && near(vertical_fov(62.0), 48.517, 1e-3));
        // 200 km/h = 55.556 m/s: target 1 + 0.2 * 60 / 70, reached after enough steps; at rest the fov is B
        let (mut m, mut f) = (1.0, 70.0);
        for _ in 0..600 {
            (m, f) = interior_fov(m, 70.0, 55.556, 1.0, false, 0.01);
        }
        assert!(near(f, 82.0, 1e-2), "+12 deg at 200 km/h: {f}");
        assert_eq!(interior_fov(1.0, 70.0, 0.0, 1.0, false, 0.01).1, 70.0);
        let (m1, _) = interior_fov(1.0, 70.0, 55.556, 1.0, false, 0.01);
        assert!(m1 - 1.0 <= 2.5 * 0.01 + 1e-12, "at most 2.5 per second");
        assert!(near(interior_fov(1.0, 70.0, 0.0, 1.0, true, 10.0).1, 35.0, 1e-9), "zoom held: 0.5 B");
        assert_eq!(interior_fov(5.0, 100.0, 0.0, 1.0, false, 10.0).0, 1.0);
        assert_eq!(interior_fov(2.0, 100.0, 80.0, 1.0, false, 0.0).1, 120.0, "capped at 120");
        let r = r579_ranges();
        let b = range_blend(&r, 112.5_f64.to_radians(), false).unwrap();
        assert_eq!(reset_look(&b), (b.default_yaw, b.default_pitch));
        assert_eq!(CAM_PHYSICS_DEFAULT, (true, 1.0));
        assert_eq!(CAM_STEERING_DEFAULT, (false, false, 1.0, 1));
    }

    #[test]
    fn driver_body_setup_fade_and_jolt_follow_the_pass() {
        // cameras-complete IC-P1a, IC-P1b, 7.5
        assert!(seat_is_air(Some("air")) && !seat_is_air(Some("standard")) && !seat_is_air(None));
        assert!(near(fade_gain(0.0, 1.0), 0.2, 1e-12) && fade_gain(1.0, 1.0) == 1.0);
        let (f, force) = height_forcing(0.0, 10.0);
        assert!(near(f, 0.05, 1e-12) && near(force, 0.05 + (9.95 - 6.0), 1e-9), "jolt past the 6 m/s^2 dead zone");
        let (_, small) = height_forcing(0.0, 4.0);
        assert!(near(small, 0.02, 1e-12), "inside the dead zone only the filtered value");
        let (_, neg) = height_forcing(0.0, -10.0);
        assert!(near(neg, -0.05 - 3.95, 1e-9));
        assert!(near(HEIGHT_LIMIT_M, 0.16, 1e-12) && near(SEAT_RESTITUTION, 0.8, 1e-12));
    }

    #[test]
    fn the_579_unit_tables_and_the_seat_and_head_rules() {
        // cameras-complete IC-D1, IC-D2, IC-R2, IC-H1
        assert_eq!(TRUCK_CAM_FIELDS.len(), 11);
        assert_eq!(R579_CAM_UNITS[1], ("interior", "interior.peterbilt.579"));
        let r = r579_ranges();
        assert_eq!(R579_LIMITS, (-180.0, 210.0, 73.0, -50.0, 65.0));
        let b = range_blend(&r, 75.0_f64.to_radians(), false).unwrap();
        assert!(near(b.down, -49.0, 1e-3) && near(b.default_pitch, -8.25, 1e-3) && near(b.shift[2], -0.25, 1e-3));
        let b = range_blend(&r, 112.5_f64.to_radians(), false).unwrap();
        assert!(near(b.down, -59.5, 1e-3) && near(b.default_pitch, -13.5, 1e-3) && near(b.default_yaw, 167.5, 1e-3));
        assert!(near(b.shift[0], -0.625, 1e-3) && near(b.shift[1], -0.1, 1e-3) && near(b.shift[2], -0.3, 1e-3));
        let b = range_blend(&r, (-60.0_f64).to_radians(), false).unwrap();
        assert!(near(b.shift[0], 0.1 * 30.0 / 60.0, 1e-3), "right1 blends from -30 toward -90");
        // the oracle row left5 at 2.5 rad: head shift x -0.7758 and up limit 77.39
        let b = range_blend(&r, 2.5, false).unwrap();
        assert!(near(b.shift[0], -0.7758, 1e-3) && near(b.up, 77.39, 1e-2), "{b:?}");
        let unit = [0.5, 0.0, 0.0];
        let seat = [0.3, 0.0, 0.0];
        assert_eq!(shift_endpoint([-0.75, -0.1, -0.3], unit, seat), [-0.25, -0.1, -0.3], "nonzero endpoint: unit offset only");
        assert_eq!(shift_endpoint([0.0; 3], unit, seat), [0.8, 0.0, 0.0], "zero endpoint: unit offset plus saved seat");
        let (d, q) = head_physics(true, 1.0, 1.0, 1.0, 1.0, 0.02, 0.01, 0.0, 0.0);
        assert!(near(d[0], 0.84147, 1e-4) && near(d[1], -0.44981, 1e-4) && near(d[2], 0.019999, 1e-5));
        assert!(near(q[0], 0.87758, 1e-4) && near(q[3], 0.47943, 1e-4));
        let (d, q) = head_physics(true, 0.5, 1.0, 1.0, 1.0, 0.02, 0.01, 0.0, 0.0);
        assert!(near(d[0], 0.47943, 1e-4) && near(d[1], -0.11746, 1e-4) && near(d[2], 0.01, 1e-5) && near(q[0], 0.96891, 1e-4));
        assert_eq!(head_physics(false, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0).1, [1.0, 0.0, 0.0, 0.0]);
    }
}
