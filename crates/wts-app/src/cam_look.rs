#![allow(dead_code)]
//! Player camera rules as pure functions (spec cameras-complete): switching and default (section 1), the cam1 look
//! update and clamp (IC-L1 to IC-L6), range blend (IC-R1, IC-R3, IC-R4), auto-center timer (AC-1 to AC-3), horizon
//! lock (HL-1 to HL-4), driver-body limits (IC-H3, IC-H4) and stock data constants (IC-D3, IC-P1).
//! Behind a hook later; nothing here changes the picture until `play.rs` calls it.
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
    let r = ranges.iter().find(|r| deg >= r.start && deg < r.end)?;
    let span = r.end - r.start;
    let t = if span < 0.01 { 0.0 } else { ((deg - r.start) / span).clamp(0.0, 1.0) };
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
        // cameras-complete IC-L1, IC-L2, IC-L3, IC-L5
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
        // cameras-complete IC-R1, IC-R3, IC-R4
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
        // cameras-complete AC-1, AC-2, AC-3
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
        // cameras-complete HL-1, HL-2, HL-3, HL-4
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
}
