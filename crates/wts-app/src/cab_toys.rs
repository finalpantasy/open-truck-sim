//! Cab toys: the small hanging and dash decorations (`physics_toy_data`).
//! Behavior from `specs/cab-toys.md` (settled rules TOY-2, 6, 7, 9 to 16, 12R;
//! rule ids are cited at each function). Toys are visual only: they never push
//! the cab. The whole system is gated by the option `g_toy_physics`
//! (default on, TOY-2): with it off, `step` returns at once and the toy keeps
//! its last pose.
//!
//! Open items kept as stubs: rope solver numbers (OPEN-1), rope look and
//! variant selection (OPEN-3), what fills the joint's toy-centre vector at
//! creation (spec "Not tabled"; the caller passes it in).
//!
//! The module is not hooked into the draw path yet: the hook (a few lines in
//! the cab pose code behind `g_toy_physics`) belongs to the coordinator.
#![allow(dead_code)]

use glam::{Quat, Vec3};

/// Fixed step: 16,666 microseconds, not the frame time (TOY-13).
pub const STEP_H: f32 = 0.016666;
/// Fixed constant that turns a per-frame delta into a rate (TOY-6).
pub const RATE: f32 = 60.0;
/// Clamp of the hook-point rate P, per component (TOY-6).
pub const P_CLAMP: f32 = 100.0;
/// Speed clamp of the joint state (TOY-9).
pub const SPEED_CLAMP: f32 = 50.0;
/// Degrees to radians as the game's constant (TOY-10).
pub const DEG_TO_RAD: f32 = 0.017453292;
pub const GRAVITY: f32 = 9.81;
/// Below this toy-centre length the 1/L term is dropped (TOY-12R step 4).
pub const MIN_CENTRE_LEN: f32 = 0.01;
/// Physics units per meter (TOY-4).
pub const UNITS_PER_METER: f32 = 32.0;

/// `toy_type` enum numbering (spec section 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToyType {
    Rope = 0,
    DoubleRope = 1,
    Joint = 2,
    JointFree = 3,
}

impl ToyType {
    pub fn from_token(s: &str) -> Option<Self> {
        Some(match s {
            "TT_rope" => Self::Rope,
            "TT_double_rope" => Self::DoubleRope,
            "TT_joint" => Self::Joint,
            "TT_joint_free" => Self::JointFree,
            _ => return None,
        })
    }
}

/// TOY-1: true when a rope toy's length trips the "too short" load error
/// (the toy still loads).
pub fn rope_length_too_short(rope_length: f32) -> bool {
    rope_length < 0.01
}

// ---------------------------------------------------------------- joint

/// Joint derivative (TOY-9): state `[angle_a, angle_b, speed_a, speed_b]`.
fn joint_deriv(s: [f32; 4], k: [f32; 2], c: [f32; 2], f: [f32; 2]) -> [f32; 4] {
    [
        s[2],
        s[3],
        -f[0] - k[0] * s[0] - c[0] * s[2],
        -f[1] - k[1] * s[1] - c[1] * s[3],
    ]
}

/// One RK4 step of the joint pendulum with the forcing held constant (TOY-9).
pub fn joint_rk4(s: [f32; 4], k: [f32; 2], c: [f32; 2], f: [f32; 2], h: f32) -> [f32; 4] {
    let a = joint_deriv(s, k, c, f);
    let b = joint_deriv(add_scaled(s, a, h * 0.5), k, c, f);
    let cc = joint_deriv(add_scaled(s, b, h * 0.5), k, c, f);
    let d = joint_deriv(add_scaled(s, cc, h), k, c, f);
    let mut out = s;
    for i in 0..4 {
        out[i] = s[i] + h / 6.0 * (a[i] + 2.0 * b[i] + 2.0 * cc[i] + d[i]);
    }
    out
}

fn add_scaled(s: [f32; 4], d: [f32; 4], h: f32) -> [f32; 4] {
    [s[0] + h * d[0], s[1] + h * d[1], s[2] + h * d[2], s[3] + h * d[3]]
}

/// Speed clamp to +-50, then the amplitude limit (TOY-9, TOY-10). `amp_rad` is
/// the x and y of `angular_amplitude` in radians (z is never read). A limit of
/// 0 pins that axis at angle 0; speed pointing outward is zeroed.
pub fn clamp_and_limit(mut s: [f32; 4], amp_rad: [f32; 2]) -> [f32; 4] {
    s[2] = s[2].clamp(-SPEED_CLAMP, SPEED_CLAMP);
    s[3] = s[3].clamp(-SPEED_CLAMP, SPEED_CLAMP);
    for i in 0..2 {
        let lim = amp_rad[i];
        if s[i] < -lim {
            s[i] = -lim;
            if s[2 + i] < 0.0 {
                s[2 + i] = 0.0;
            }
        }
        if s[i] > lim {
            s[i] = lim;
            if s[2 + i] > 0.0 {
                s[2 + i] = 0.0;
            }
        }
    }
    s
}

/// Joint forcing for any cab and rest orientation (TOY-12R).
/// `p` is the clamped hook-point rate, `a` the point-velocity change rate
/// (both world frame), `cab_q` the cab body orientation, `rest_q` the toy rest
/// orientation, `centre` the toy-centre vector, `angles` the current angles.
pub fn joint_forcing(
    p: Vec3,
    a: Vec3,
    cab_q: Quat,
    rest_q: Quat,
    centre: Vec3,
    angles: [f32; 2],
) -> [f32; 2] {
    let cab_inv = cab_q.conjugate();
    let rest_inv = rest_q.conjugate();
    let grav = Vec3::new(0.0, GRAVITY, 0.0);
    // Gravity is added in the world frame, rotated with the vector, and
    // subtracted again along cab y (TOY-16 correction 12-10).
    let u = cab_inv * (p + grav) - grav;
    let w = rest_inv * u;
    let a_toy = rest_inv * (cab_inv * a);
    let l = centre.length();
    let (fp_a, fp_b) = if l > MIN_CENTRE_LEN {
        (
            (angles[0].cos() / l * w.z).clamp(-P_CLAMP, P_CLAMP),
            (-angles[1].cos() / l * w.x).clamp(-P_CLAMP, P_CLAMP),
        )
    } else {
        (0.0, 0.0)
    };
    [a_toy.x + fp_a, a_toy.z + fp_b]
}

/// Per-joint-toy parameters from the unit (stiffness, damping, amplitude).
#[derive(Clone, Copy, Debug)]
pub struct JointParams {
    pub stiffness: [f32; 2],
    pub damping: [f32; 2],
    /// `angular_amplitude` in degrees (z unused).
    pub amplitude_deg: [f32; 3],
}

/// A TT_joint toy: pendulum state plus the history the per-frame inputs need.
#[derive(Clone, Debug)]
pub struct JointToy {
    pub params: JointParams,
    /// `[angle_a, angle_b, speed_a, speed_b]`, radians.
    pub state: [f32; 4],
    /// Rest orientation, set once at creation (TOY-12 correction 12-10).
    pub rest_q: Quat,
    /// Toy-centre vector (OPEN: what fills it at creation is not tabled).
    pub centre: Vec3,
    last_hook: Vec3,
    last_vel: Vec3,
}

impl JointToy {
    pub fn new(params: JointParams, rest_q: Quat, centre: Vec3) -> Self {
        Self {
            params,
            state: [0.0; 4],
            rest_q,
            centre,
            last_hook: Vec3::ZERO,
            last_vel: Vec3::ZERO,
        }
    }

    /// Set the "last frame" inputs (call at creation so the first frame does
    /// not see a jump from the origin).
    pub fn prime(&mut self, hook: Vec3, vel: Vec3) {
        self.last_hook = hook;
        self.last_vel = vel;
    }

    /// One frame (TOY-6, TOY-9, TOY-10, TOY-12R, TOY-2). Returns the forcing
    /// used, or `None` when `g_toy_physics` is off (the toy keeps its pose).
    pub fn step(
        &mut self,
        g_toy_physics: bool,
        hook_now: Vec3,
        vel_now: Vec3,
        cab_q: Quat,
    ) -> Option<[f32; 2]> {
        if !g_toy_physics {
            return None;
        }
        let p = ((hook_now - self.last_hook) * RATE).clamp(Vec3::splat(-P_CLAMP), Vec3::splat(P_CLAMP));
        let a = (vel_now - self.last_vel) * RATE;
        self.last_hook = hook_now;
        self.last_vel = vel_now;
        let f = joint_forcing(p, a, cab_q, self.rest_q, self.centre, [self.state[0], self.state[1]]);
        let s = joint_rk4(self.state, self.params.stiffness, self.params.damping, f, STEP_H);
        let amp = [
            self.params.amplitude_deg[0] * DEG_TO_RAD,
            self.params.amplitude_deg[1] * DEG_TO_RAD,
        ];
        self.state = clamp_and_limit(s, amp);
        Some(f)
    }
}

// ----------------------------------------------------------------- rope

/// Inner node count: `rope_resolution` clamped to [2,8] (TOY-14). The rope has
/// two more end nodes.
pub fn rope_inner_nodes(resolution: i32) -> usize {
    resolution.clamp(2, 8) as usize
}

/// Rope parameters from the unit (TOY-14, TOY-15). Rope look, variant and
/// material choice stay a stub: OPEN-3 (visual only).
#[derive(Clone, Copy, Debug)]
pub struct RopeParams {
    pub double: bool,
    pub linear_stiffness: f32,
    pub position_iterations: u32,
    pub node_damping: f32,
    pub bending_constraints: bool,
    pub rope_length: f32,
    pub rope_hook_offset: f32,
    pub rope_toy_offset: f32,
    pub rope_resolution: i32,
    pub rope_linear_density: f32,
    pub rest_position_offset_y: f32,
}

/// One rope. Positions are meters in the cab frame (the game uses x32 physics
/// units, TOY-14; the unit only changes constants, not behavior).
///
/// NOTE: the game's rope solver lives in its physics engine and is not
/// specified (OPEN-1). This is our own simple solver (damped Verlet with
/// distance and optional bending constraints) fed exactly the inputs the game
/// passes: stiffness, iterations, damping, bending flag, 0.01 fixed value
/// (kept as `engine_const`), node positions, gravity and the middle-node
/// force of TOY-7.
#[derive(Clone, Debug)]
pub struct Rope {
    pub pos: Vec<Vec3>,
    prev: Vec<Vec3>,
    rest_len: f32,
    stiffness: f32,
    iterations: u32,
    damping: f32,
    bending: bool,
    pub engine_const: f32,
    /// Rope mass, `rope_linear_density * rope_length` (the game code is not
    /// known to read the density, spec TOY-14; used here only for mass).
    pub mass: f32,
    last_mid: Vec3,
}

impl Rope {
    pub fn node_count(&self) -> usize {
        self.pos.len()
    }
    pub fn mid_index(&self) -> usize {
        self.pos.len() / 2
    }
    pub fn toy_end(&self) -> Vec3 {
        *self.pos.last().unwrap()
    }
    pub fn set_hook(&mut self, p: Vec3) {
        self.pos[0] = p;
    }

    /// One frame at fixed `STEP_H` (TOY-7, TOY-13). `hook` is the hook anchor
    /// in the cab frame, `cab_q` the cab orientation, `g_toy_physics` the gate.
    pub fn step(&mut self, g_toy_physics: bool, hook: Vec3, cab_q: Quat) {
        if !g_toy_physics {
            return;
        }
        let h = STEP_H;
        let mid = self.pos[self.mid_index()];
        let p = ((mid - self.last_mid) * RATE).clamp(Vec3::splat(-P_CLAMP), Vec3::splat(P_CLAMP));
        self.last_mid = mid;
        // TOY-7: (-Px, -9.81 - Py, -Pz) into the cab frame; force =
        // vector x 32 x (mass / node count) on a node of mass mass/count, in
        // physics units, so the acceleration in meters is the vector itself.
        let f = cab_q.conjugate() * Vec3::new(-p.x, -GRAVITY - p.y, -p.z);
        let mi = self.mid_index();
        let n = self.pos.len();
        let keep = (1.0 - self.damping * h).clamp(0.0, 1.0);
        for i in 1..n {
            let v = (self.pos[i] - self.prev[i]) * keep;
            self.prev[i] = self.pos[i];
            let acc = if i == mi { f } else { Vec3::new(0.0, -GRAVITY, 0.0) };
            self.pos[i] += v + acc * (h * h);
        }
        self.prev[0] = self.pos[0];
        self.pos[0] = hook;
        let k = self.stiffness.clamp(0.0, 1.0);
        for _ in 0..self.iterations {
            for i in 0..n - 1 {
                self.relax(i, i + 1, self.rest_len, k);
            }
            if self.bending {
                for i in 0..n.saturating_sub(2) {
                    self.relax(i, i + 2, self.rest_len * 2.0, k * 0.5);
                }
            }
            self.pos[0] = hook;
        }
    }

    fn relax(&mut self, i: usize, j: usize, rest: f32, k: f32) {
        let d = self.pos[j] - self.pos[i];
        let len = d.length();
        if len < 1e-9 {
            return;
        }
        let corr = d * ((len - rest) / len * 0.5 * k);
        if i == 0 {
            self.pos[j] -= corr * 2.0;
        } else {
            self.pos[i] += corr;
            self.pos[j] -= corr;
        }
    }
}

/// Create the ropes of a toy (TOY-14, TOY-15): 1 rope, or 2 for a double rope
/// with anchors mirrored left (-1) and right (+1) of the locator, offsets
/// halved. `locator` is the accessory locator position plus
/// `locator_hook_offset`. Nodes start evenly spaced from the hook anchor to
/// the toy anchor (parameter i/(n+1), n inner nodes).
pub fn create_ropes(p: &RopeParams, locator: Vec3) -> Vec<Rope> {
    let inner = rope_inner_nodes(p.rope_resolution);
    let total = inner + 2;
    let sides: &[f32] = if p.double { &[-1.0, 1.0] } else { &[0.0] };
    sides
        .iter()
        .map(|&side| {
            let hook = locator + Vec3::new(side * p.rope_hook_offset * 0.5, 0.0, 0.0);
            let toy = locator
                + Vec3::new(
                    side * p.rope_toy_offset * 0.5,
                    p.rest_position_offset_y - p.rope_length,
                    0.0,
                );
            let pos: Vec<Vec3> = (0..total)
                .map(|i| hook.lerp(toy, i as f32 / (inner + 1) as f32))
                .collect();
            let rest_len = (toy - hook).length() / (inner + 1) as f32;
            Rope {
                prev: pos.clone(),
                last_mid: pos[total / 2],
                pos,
                rest_len,
                stiffness: p.linear_stiffness,
                iterations: p.position_iterations,
                damping: p.node_damping,
                bending: p.bending_constraints,
                engine_const: 0.01,
                mass: p.rope_linear_density * p.rope_length,
            }
        })
        .collect()
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    const RK4: &str = include_str!("cab_toys_data/toys-rk4.tsv");
    const FORCING: &str = include_str!("cab_toys_data/toys-joint-forcing.tsv");
    const LIMITS: &str = include_str!("cab_toys_data/toys-joint-limits.tsv");
    const NODES: &str = include_str!("cab_toys_data/toys-rope-nodes.tsv");
    const ROT: &str = include_str!("cab_toys_data/ocv-toys-forcing-rot.tsv");

    struct Row(std::collections::HashMap<String, f32>);
    impl Row {
        fn g(&self, k: &str) -> f32 {
            *self.0.get(k).unwrap_or_else(|| panic!("column {k}"))
        }
        fn q(&self, p: &str) -> Quat {
            Quat::from_xyzw(
                self.g(&format!("{p}1")),
                self.g(&format!("{p}2")),
                self.g(&format!("{p}3")),
                self.g(&format!("{p}0")),
            )
        }
    }
    fn rows(t: &str) -> Vec<Row> {
        let mut l = t.lines();
        let head: Vec<&str> = l.next().unwrap().split('\t').collect();
        l.filter(|s| !s.trim().is_empty())
            .map(|s| {
                Row(head
                    .iter()
                    .zip(s.split('\t'))
                    .map(|(h, v)| (h.to_string(), v.trim().parse::<f32>().unwrap()))
                    .collect())
            })
            .collect()
    }
    fn close(a: f32, b: f32, what: &str, row: usize) {
        let tol = 2e-4 + 1e-4 * b.abs();
        assert!((a - b).abs() <= tol, "{what} row {row}: got {a} want {b}");
    }

    #[test]
    fn s3_toy9_rk4_oracle() {
        let r = rows(RK4);
        assert_eq!(r.len(), 2916);
        for (i, x) in r.iter().enumerate() {
            let s = joint_rk4(
                [x.g("s0"), x.g("s1"), x.g("s2"), x.g("s3")],
                [x.g("k0"), x.g("k1")],
                [x.g("c0"), x.g("c1")],
                [x.g("f0"), x.g("f1")],
                x.g("dt"),
            );
            for j in 0..4 {
                close(s[j], x.g(&format!("n{j}")), "rk4", i);
            }
        }
    }

    fn frame(x: &Row, hook: Vec3, vel: Vec3, centre: Vec3) -> (JointToy, [f32; 2]) {
        let mut t = JointToy::new(
            JointParams {
                stiffness: [x.g("k0"), x.g("k1")],
                damping: [x.g("c0"), x.g("c1")],
                amplitude_deg: [x.g("amp0"), x.g("amp1"), 0.0],
            },
            x.q("r"),
            centre,
        );
        t.state = [x.g("a0"), x.g("a1"), x.g("w0"), x.g("w1")];
        let f = t.step(true, hook, vel, x.q("q")).unwrap();
        (t, f)
    }

    fn check_frame(x: &Row, i: usize, hook: Vec3, vel: Vec3, centre: Vec3) {
        let (t, f) = frame(x, hook, vel, centre);
        close(f[0], x.g("F0"), "F0", i);
        close(f[1], x.g("F1"), "F1", i);
        for j in 0..4 {
            close(t.state[j], x.g(&format!("n{j}")), "state", i);
        }
    }

    #[test]
    fn s3_toy12_forcing_identity_oracle() {
        let r = rows(FORCING);
        assert_eq!(r.len(), 192);
        for (i, x) in r.iter().enumerate() {
            check_frame(
                x,
                i,
                Vec3::new(x.g("px"), x.g("py"), x.g("pz")),
                Vec3::new(x.g("vx"), x.g("vy"), x.g("vz")),
                Vec3::new(0.0, x.g("L"), 0.0),
            );
        }
    }

    #[test]
    fn s3_toy10_amplitude_and_speed_clamp_oracle() {
        let r = rows(LIMITS);
        assert_eq!(r.len(), 240);
        for (i, x) in r.iter().enumerate() {
            check_frame(
                x,
                i,
                Vec3::new(x.g("px"), x.g("py"), x.g("pz")),
                Vec3::new(x.g("vx"), x.g("vy"), x.g("vz")),
                Vec3::new(0.0, x.g("L"), 0.0),
            );
        }
    }

    #[test]
    fn s4_toy12r_forcing_rotated_oracle() {
        let r = rows(ROT);
        assert_eq!(r.len(), 1440);
        for (i, x) in r.iter().enumerate() {
            check_frame(
                x,
                i,
                Vec3::new(x.g("px"), x.g("py"), x.g("pz")),
                Vec3::new(x.g("vx"), x.g("vy"), x.g("vz")),
                Vec3::new(x.g("lx"), x.g("L"), x.g("lz")),
            );
        }
    }

    #[test]
    fn s3_toy2_gate_off_keeps_pose() {
        let mut t = JointToy::new(
            JointParams { stiffness: [100.0; 2], damping: [3.0; 2], amplitude_deg: [40.0, 30.0, 0.0] },
            Quat::IDENTITY,
            Vec3::new(0.0, 0.1, 0.0),
        );
        t.state = [0.1, 0.2, 0.3, 0.4];
        assert!(t.step(false, Vec3::ONE, Vec3::ONE, Quat::IDENTITY).is_none());
        assert_eq!(t.state, [0.1, 0.2, 0.3, 0.4]);
    }

    #[test]
    fn s3_toy14_rope_nodes_oracle() {
        let r = rows(NODES);
        assert_eq!(r.len(), 12);
        for x in &r {
            assert_eq!(rope_inner_nodes(x.g("res") as i32), x.g("nodes") as usize);
        }
    }

    fn stock_rope(double: bool) -> RopeParams {
        RopeParams {
            double,
            linear_stiffness: 1.55,
            position_iterations: 4,
            node_damping: 0.2,
            bending_constraints: double,
            rope_length: 0.09,
            rope_hook_offset: 0.04,
            rope_toy_offset: 0.02,
            rope_resolution: 3,
            rope_linear_density: 0.5435,
            rest_position_offset_y: 0.0,
        }
    }

    #[test]
    fn s3_toy14_rope_creation() {
        let one = create_ropes(&stock_rope(false), Vec3::ZERO);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].node_count(), 5);
        let two = create_ropes(&stock_rope(true), Vec3::ZERO);
        assert_eq!(two.len(), 2);
        assert!(two[0].pos[0].x < 0.0 && two[1].pos[0].x > 0.0);
        // even spacing, hook at the top, toy rope_length below
        assert!((one[0].toy_end().y + 0.09).abs() < 1e-6);
        let d: Vec<f32> = one[0].pos.windows(2).map(|w| (w[1] - w[0]).length()).collect();
        assert!(d.iter().all(|x| (x - d[0]).abs() < 1e-6));
    }

    #[test]
    fn s3_toy1_short_rope_flag() {
        assert!(rope_length_too_short(0.009));
        assert!(!rope_length_too_short(0.05));
        assert_eq!(ToyType::from_token("TT_double_rope"), Some(ToyType::DoubleRope));
    }

    #[test]
    fn s3_toy7_rope_hangs_and_gate() {
        let mut r = create_ropes(&stock_rope(false), Vec3::ZERO).remove(0);
        // push the toy sideways, let it settle: it must hang below the hook
        r.pos[4].x += 0.05;
        for _ in 0..600 {
            r.step(true, Vec3::ZERO, Quat::IDENTITY);
        }
        assert!(r.toy_end().y < -0.07, "toy end {:?}", r.toy_end());
        assert!(r.toy_end().is_finite());
        let before = r.pos.clone();
        r.step(false, Vec3::ZERO, Quat::IDENTITY);
        assert_eq!(before, r.pos);
    }
}
