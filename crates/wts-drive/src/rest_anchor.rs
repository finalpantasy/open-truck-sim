//! truck-physics-complete N8.1 (partial build, `[code]` rules only): rest anchors, the pose integrator and the
//! velocity sync of the world step, as pure functions. The force hand-off of the same rule is
//! `phys_n7::force_handoff`. Parity: truck-physics-complete N8.1.
//!
//! Stubs: what an anchor does on a slope with the brakes released beyond the measured hold is `RUN TP-25`
//! (nothing here consumes the anchors; the solver joint they feed is solver internals). Open reader questions
//! (notes/reader-questions.md, 2026-12-11 tp-b7 N8.1), no value chosen: (2) sector origin of the 512 m wrap
//! (corner or centre): [`integrate_pose`] does not wrap (sector step 0); (4) the contact axis order of an
//! anchor's stored offset: the slots follow the caller's order and carry no name. Write-mode angular velocity
//! is also a stub (see its doc).

/// N8.1: world-step length, `h` = 16 666 us.
pub const WORLD_STEP_S: f32 = 16_666e-6;
/// N8.1: anchor timer start, seconds.
pub const ANCHOR_TIMER_S: f32 = 1.0;
/// N8.1: speeds above this drop an anchor, m/s (`|w r|` and the contact-point velocity on both contact axes).
pub const ANCHOR_DROP_SPEED: f32 = 0.05;
/// N8.1: strength cap (writable global, file value 1/128, no writer in the program).
pub const ANCHOR_STRENGTH_CAP: f32 = 1.0 / 128.0;
/// N8.1: first-step strength before the cap, and the per-step growth factor.
pub const ANCHOR_FIRST_STRENGTH: f32 = 0.0142;
pub const ANCHOR_GROWTH: f32 = 1.0142;
/// N8.1: sector size of the physics world, metres.
pub const PHYS_SECTOR_M: f32 = 512.0;

/// A stored anchor: the world point it was set at, its offset from the contact point in the contact's three
/// axes (0 on the first step) and its strength.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub point: [f32; 3],
    pub offset: [f32; 3],
    pub strength: f32,
}

/// Per-wheel anchor state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RestAnchor {
    pub timer: f32,
    pub anchor: Option<Anchor>,
}

impl Default for RestAnchor {
    fn default() -> Self {
        Self { timer: ANCHOR_TIMER_S, anchor: None }
    }
}

/// One wheel's inputs for one world step.
#[derive(Debug, Clone, Copy)]
pub struct AnchorInput {
    pub in_contact: bool,
    /// Wheel spin times radius, m/s (signed; only the magnitude is used).
    pub spin_speed: f32,
    /// Contact-point velocity along the contact's longitudinal and lateral axes, m/s.
    pub contact_vel_long: f32,
    pub contact_vel_lat: f32,
    pub contact_point: [f32; 3],
    /// The contact's three axes in the caller's order, used for the stored offset. STUB (reader question 2026-12-11
    /// tp-b7 (4)): which (longitudinal, normal, lateral) order the stored offset uses is not stated; the slots are unnamed.
    pub axes: [[f32; 3]; 3],
}

impl RestAnchor {
    /// N8.1: one world step. `drop_all` is the vehicle state flag that drops every anchor at once.
    pub fn step(&mut self, i: &AnchorInput, h: f32, drop_all: bool) {
        if drop_all || !i.in_contact {
            // Not in contact: timer 1 s, strength 0 (no anchor). The flag only drops.
            self.timer = ANCHOR_TIMER_S;
            self.anchor = None;
            return;
        }
        if i.spin_speed.abs() > ANCHOR_DROP_SPEED
            || i.contact_vel_long.abs() > ANCHOR_DROP_SPEED
            || i.contact_vel_lat.abs() > ANCHOR_DROP_SPEED
        {
            self.timer = ANCHOR_TIMER_S;
            self.anchor = None;
            return;
        }
        self.timer = (self.timer - h).max(0.0);
        if self.timer > 0.0 {
            self.anchor = None;
            return;
        }
        self.anchor = Some(match self.anchor {
            None => Anchor {
                point: i.contact_point,
                offset: [0.0; 3],
                strength: ANCHOR_FIRST_STRENGTH.min(ANCHOR_STRENGTH_CAP),
            },
            Some(a) => {
                let d = [
                    a.point[0] - i.contact_point[0],
                    a.point[1] - i.contact_point[1],
                    a.point[2] - i.contact_point[2],
                ];
                let dot = |u: &[f32; 3]| u[0] * d[0] + u[1] * d[1] + u[2] * d[2];
                Anchor {
                    point: a.point,
                    offset: [dot(&i.axes[0]), dot(&i.axes[1]), dot(&i.axes[2])],
                    strength: (a.strength * ANCHOR_GROWTH).min(ANCHOR_STRENGTH_CAP),
                }
            }
        });
    }
}

/// N8.1 pose integrator: `p += v h` with x and z wrapped into 512 m sectors; `q = normalize(dq q)`,
/// `dq = (axis sin(|w| h / 2), cos(|w| h / 2))`; `|w|^2 <= 1e-5` keeps `q`. Quaternions are `[x, y, z, w]`.
/// Returns the new position and the sector step (in sectors) the wrap moved x and z by.
pub fn integrate_pose(p: [f32; 3], q: [f32; 4], v: [f32; 3], w: [f32; 3], h: f32) -> ([f32; 3], [i32; 2], [f32; 4]) {
    // STUB (reader question 2026-12-11 tp-b7 (2), N8.1): the 512 m sector wrap origin is not stated; no wrap is
    // applied and the sector step is 0 until a reader answers.
    let (px, sx) = (p[0] + v[0] * h, 0);
    let (pz, sz) = (p[2] + v[2] * h, 0);
    let w2 = w[0] * w[0] + w[1] * w[1] + w[2] * w[2];
    let q2 = if w2 <= 1e-5 {
        q
    } else {
        let m = w2.sqrt();
        let s = (m * h * 0.5).sin() / m;
        let dq = [w[0] * s, w[1] * s, w[2] * s, (m * h * 0.5).cos()];
        normalize(quat_mul(dq, q))
    };
    ([px, p[1] + v[1] * h, pz], [sx, sz], q2)
}

/// STUB-pending (reader question 2026-12-11 tp-b7 (2)): the sector origin is not stated. Still wraps into `[0, 512)`
/// only for its one caller outside this change's files (`truck/contact.rs` `contact_world`); [`integrate_pose`] no
/// longer uses it. Returns the value and how many sectors it moved.
pub fn wrap_sector(x: f32) -> (f32, i32) {
    let n = (x / PHYS_SECTOR_M).floor();
    (x - n * PHYS_SECTOR_M, n as i32)
}

/// Hamilton product `a * b`, quaternions `[x, y, z, w]`.
pub fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

fn normalize(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
}

/// N8.1 velocity sync, write mode, linear part: `(p_new - p_old) / h`. Positions are in one sector frame (the caller
/// carries sectors). The angular part `axis * 2 * angle / h` is NOT built: whether `angle` is the rotation angle or
/// its half (the quaternion `acos w`) is not stated, so the factor is 2 or 4 (reader question 2026-12-11).
pub fn write_mode_linear_velocity(p_old: [f32; 3], p_new: [f32; 3], h: f32) -> [f32; 3] {
    [(p_new[0] - p_old[0]) / h, (p_new[1] - p_old[1]) / h, (p_new[2] - p_old[2]) / h]
}

/// N8.1 velocity sync accumulators: both modes keep the new pose as the old one and add the velocity change
/// since the last call to two accumulators (linear, angular).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct VelocitySync {
    pub last_v: [f32; 3],
    pub last_w: [f32; 3],
    pub acc_v: [f32; 3],
    pub acc_w: [f32; 3],
}

impl VelocitySync {
    pub fn record(&mut self, v: [f32; 3], w: [f32; 3]) {
        for i in 0..3 {
            self.acc_v[i] += v[i] - self.last_v[i];
            self.acc_w[i] += w[i] - self.last_w[i];
        }
        self.last_v = v;
        self.last_w = w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AXES: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    fn still(contact: bool) -> AnchorInput {
        AnchorInput { in_contact: contact, spin_speed: 0.0, contact_vel_long: 0.0, contact_vel_lat: 0.0, contact_point: [1.0, 0.0, 2.0], axes: AXES }
    }

    // truck-physics-complete N8.1: timer 1 s, no anchor until it reaches 0, then strength 1/128 from the first step.
    #[test]
    fn n8_1_anchor_appears_after_one_second_at_rest_with_capped_strength() {
        let h = WORLD_STEP_S;
        let mut a = RestAnchor::default();
        let mut steps = 0;
        while a.anchor.is_none() {
            a.step(&still(true), h, false);
            steps += 1;
            assert!(steps < 100);
        }
        assert_eq!(steps, (ANCHOR_TIMER_S / h).ceil() as i32);
        let first = a.anchor.unwrap();
        assert_eq!(first.strength, 1.0 / 128.0);
        assert_eq!(first.offset, [0.0; 3]);
        // Later step: offset of the stored point from the (moved) contact point in the contact axes.
        let mut moved = still(true);
        moved.contact_point = [1.0, 0.0, 2.5];
        a.step(&moved, h, false);
        let second = a.anchor.unwrap();
        assert_eq!(second.point, [1.0, 0.0, 2.0]);
        assert_eq!(second.offset, [0.0, 0.0, -0.5]);
        assert_eq!(second.strength, 1.0 / 128.0);
    }

    // truck-physics-complete N8.1: drop conditions and the 0.05 m/s threshold (strictly above).
    #[test]
    fn n8_1_anchor_drops_above_0_05_and_not_in_contact_and_on_the_vehicle_flag() {
        let h = WORLD_STEP_S;
        let mut a = RestAnchor { timer: 0.0, anchor: None };
        a.step(&still(true), h, false);
        assert!(a.anchor.is_some());
        let mut at = still(true);
        at.spin_speed = -0.05;
        a.step(&at, h, false);
        assert!(a.anchor.is_some(), "exactly 0.05 does not drop");
        for f in 0..3 {
            let mut b = RestAnchor { timer: 0.0, anchor: None };
            b.step(&still(true), h, false);
            let mut i = still(true);
            match f {
                0 => i.spin_speed = 0.051,
                1 => i.contact_vel_long = -0.051,
                _ => i.contact_vel_lat = 0.051,
            }
            b.step(&i, h, false);
            assert!(b.anchor.is_none());
            assert_eq!(b.timer, ANCHOR_TIMER_S);
        }
        let mut c = RestAnchor { timer: 0.0, anchor: None };
        c.step(&still(true), h, false);
        c.step(&still(false), h, false);
        assert!(c.anchor.is_none() && c.timer == ANCHOR_TIMER_S);
        let mut d = RestAnchor { timer: 0.0, anchor: None };
        d.step(&still(true), h, true);
        assert!(d.anchor.is_none());
    }

    // truck-physics-complete N8.1 pose integrator: p += v h with x, z wrapped; small |w| keeps q; rotation about y.
    #[test]
    fn n8_1_pose_integrator_rotates_and_leaves_the_sector_wrap_open() {
        let id = [0.0, 0.0, 0.0, 1.0];
        // The wrap origin is an open reader question (tp-b7 (2)): position integrates unwrapped, sector step 0.
        let (p, s, q) = integrate_pose([511.9, 3.0, 0.0], id, [6.0, 1.0, -6.0], [0.0; 3], 0.1);
        assert!((p[0] - 512.5).abs() < 1e-3 && s == [0, 0] && (p[2] + 0.6).abs() < 1e-3 && (p[1] - 3.1).abs() < 1e-6);
        assert_eq!(q, id);
        let (_, _, q) = integrate_pose([0.0; 3], id, [0.0; 3], [0.0, 2.0, 0.0], 0.5);
        assert!((q[1] - (0.5f32).sin()).abs() < 1e-6 && (q[3] - (0.5f32).cos()).abs() < 1e-6);
        // |w|^2 = 1e-5 exactly keeps q (<=).
        let (_, _, q) = integrate_pose([0.0; 3], id, [0.0; 3], [1e-5f32.sqrt(), 0.0, 0.0], 1.0);
        let w2 = 1e-5f32.sqrt() * 1e-5f32.sqrt();
        if w2 <= 1e-5 {
            assert_eq!(q, id);
        }
    }

    // truck-physics-complete N8.1 velocity sync: write-mode linear velocity inverts the integrator; accumulators sum changes.
    #[test]
    fn n8_1_write_mode_velocity_inverts_the_integrator_and_accumulators_sum_changes() {
        let id = [0.0, 0.0, 0.0, 1.0];
        let h = WORLD_STEP_S;
        let (p, _, _q) = integrate_pose([1.0, 2.0, 3.0], id, [2.0, 0.0, -1.0], [0.0, 1.5, 0.0], h);
        let v = write_mode_linear_velocity([1.0, 2.0, 3.0], p, h);
        assert!((v[0] - 2.0).abs() < 1e-2 && (v[2] + 1.0).abs() < 1e-2);
        let mut s = VelocitySync::default();
        s.record([1.0, 0.0, 0.0], [0.0; 3]);
        s.record([3.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(s.acc_v, [3.0, 0.0, 0.0]);
        assert_eq!(s.acc_w, [0.0, 1.0, 0.0]);
    }
}
