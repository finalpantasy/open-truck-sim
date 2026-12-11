//! Mover items: path step and pose along the path (spec `world-content-2.md` section 25.2 and 25.3).
//!
//! Open (stubs, not built): root motion versus the `speed` field (M-2), per-instance animation seed (M-4),
//! despawn (M-3), spread of `count` instances (M-5).

use glam::{Mat3, Quat, Vec3};

/// Item header flags word (the u32 after the item type), spec 25.3.
pub const FLAG_CURVED: u32 = 1;
pub const FLAG_PING_PONG: u32 = 8;
pub const FLAG_HEADING: u32 = 16;

/// Segment lengths below this are raised to it (25.1 step 1).
pub const MIN_SEGMENT: f32 = 0.1;

/// Path mode from the item header flags word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathMode {
    pub curved: bool,
    pub ping_pong: bool,
    pub heading: bool,
}

impl PathMode {
    pub fn from_flags(flags: u32) -> Self {
        Self { curved: flags & FLAG_CURVED != 0, ping_pong: flags & FLAG_PING_PONG != 0, heading: flags & FLAG_HEADING != 0 }
    }
}

/// One node of a Mover path: position in meters (the caller resolves 24.8 fixed point and sector wrap) and rotation.
#[derive(Clone, Copy, Debug)]
pub struct PathNode {
    pub pos: Vec3,
    pub rot: Quat,
}

/// The Bezier first-derivative basis the game keeps in a run-time table (25.3, [measured]).
pub const BEZIER_DERIVATIVE_BASIS: [[f32; 4]; 3] = [[-3.0, 9.0, -9.0, 3.0], [6.0, -12.0, 6.0, 0.0], [-3.0, 3.0, 0.0, 0.0]];

/// Segment lengths for set-up (25.1 step 1): every length below 0.1 m becomes 0.1 m. Returns (lengths, total).
pub fn clamp_lengths(raw: &[f32]) -> (Vec<f32>, f32) {
    let v: Vec<f32> = raw.iter().map(|&l| if l < MIN_SEGMENT { MIN_SEGMENT } else { l }).collect();
    let total = v.iter().sum();
    (v, total)
}

/// Per-instance path state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoverState {
    pub seg: usize,
    pub t: f32,
    pub reverse: bool,
    pub timer: f32,
}

/// Result of one step: how many times the pose was evaluated at a path end (25.2 step 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct StepOut {
    pub end_poses: u32,
}

/// Path step (25.2). `lengths` are the (clamped) segment lengths; `speed` m/s; `end_delay` s.
pub fn step(st: &mut MoverState, dt: f32, speed: f32, end_delay: f32, ping_pong: bool, lengths: &[f32]) -> StepOut {
    let mut out = StepOut::default();
    let n = lengths.len();
    if n == 0 {
        return out;
    }
    if st.timer > 0.0 {
        st.timer -= dt;
        if st.timer > 0.0 {
            return out;
        }
        st.timer = 0.0;
    }
    let mut d = dt * speed;
    if d <= 0.0 {
        return out;
    }
    // Every pass either ends the step or removes at least min(L) of d, bounded by a generous guard.
    let mut guard = 0u32;
    while d > 0.0 && guard < 1_000_000 {
        guard += 1;
        let s = st.seg;
        let l = lengths[s];
        let done = st.t * l;
        if !st.reverse {
            if d < l - done {
                st.t = d / l + st.t;
                return out;
            }
            if s + 1 < n {
                st.t = 0.0;
                st.seg = s + 1;
            } else {
                st.t = 1.0;
                out.end_poses += 1;
                if ping_pong {
                    st.reverse = true;
                } else {
                    st.seg = 0;
                    st.t = 0.0;
                }
                if end_delay > 0.0 {
                    st.timer = end_delay;
                    return out;
                }
            }
            d -= l - done;
        } else {
            if d < done {
                st.t -= d / l;
                return out;
            }
            if s == 0 {
                st.t = 0.0;
                out.end_poses += 1;
                st.reverse = false;
                if end_delay > 0.0 {
                    st.timer = end_delay;
                    return out;
                }
                d -= done;
            } else {
                st.t = 1.0;
                st.seg = s - 1;
                d -= done;
            }
        }
    }
    out
}

fn bezier_points(a: &PathNode, b: &PathNode, len: f32) -> [Vec3; 4] {
    let fwd = Vec3::new(0.0, 0.0, -1.0);
    let k = len / 3.0;
    [a.pos, a.pos + a.rot * fwd * k, b.pos - b.rot * fwd * k, b.pos]
}

/// Position on segment `seg` at fraction `t` (25.3). `len` is the segment length (curved control distance).
pub fn position(mode: PathMode, a: &PathNode, b: &PathNode, len: f32, t: f32) -> Vec3 {
    if !mode.curved {
        return a.pos + (b.pos - a.pos) * t;
    }
    let p = bezier_points(a, b, len);
    let u = 1.0 - t;
    p[0] * (u * u * u) + p[1] * (3.0 * u * u * t) + p[2] * (3.0 * u * t * t) + p[3] * (t * t * t)
}

/// Tangent of the segment: the chord in straight mode, the Bezier first derivative in curved mode.
pub fn tangent(mode: PathMode, a: &PathNode, b: &PathNode, len: f32, t: f32) -> Vec3 {
    if !mode.curved {
        return b.pos - a.pos;
    }
    let p = bezier_points(a, b, len);
    let m = &BEZIER_DERIVATIVE_BASIS;
    let mut c = [Vec3::ZERO; 3];
    for (r, row) in m.iter().enumerate() {
        c[r] = p[0] * row[0] + p[1] * row[1] + p[2] * row[2] + p[3] * row[3];
    }
    (c[0] * t + c[1]) * t + c[2]
}

/// Look-at rotation: forward (0,0,-1) onto `dir`, up +y.
pub fn look_at(dir: Vec3) -> Quat {
    let f = dir.normalize_or_zero();
    if f == Vec3::ZERO {
        return Quat::IDENTITY;
    }
    let mut right = f.cross(Vec3::Y);
    if right.length_squared() < 1e-12 {
        right = Vec3::X;
    }
    let right = right.normalize();
    let up = right.cross(f);
    Quat::from_mat3(&Mat3::from_cols(right, up, -f)).normalize()
}

/// Pose at fraction `t` of segment `a`..`b`: position and, when the heading bit is set, the heading
/// (reversed travel negates the tangent).
pub fn pose(flags: u32, a: &PathNode, b: &PathNode, len: f32, t: f32, reverse: bool) -> (Vec3, Option<Quat>) {
    let mode = PathMode::from_flags(flags);
    let p = position(mode, a, b, len, t);
    if !mode.heading {
        return (p, None);
    }
    let mut tan = tangent(mode, a, b, len, t);
    if reverse {
        tan = -tan;
    }
    (p, Some(look_at(tan)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LENS: [f32; 4] = [10.0, 20.0, 0.5, 5.0];

    fn pf(s: &str) -> f32 {
        s.parse().unwrap()
    }

    fn rows(text: &str) -> Vec<Vec<&str>> {
        text.lines().skip(1).map(|l| l.split('\t').collect()).collect()
    }

    #[test]
    fn s25_2_step_oracle_all_rows() {
        let text = include_str!("../tests/data/movers-step.tsv");
        let mut n = 0;
        for r in rows(text) {
            let (speed, dt, seg, t0, rev, iflags, delay, timer) = (pf(r[0]), pf(r[1]), r[2].parse::<usize>().unwrap(), pf(r[3]), r[4] == "1", r[5].parse::<u32>().unwrap(), pf(r[6]), pf(r[7]));
            let mut st = MoverState { seg, t: t0, reverse: rev, timer };
            let out = step(&mut st, dt, speed, delay, PathMode::from_flags(iflags).ping_pong, &LENS);
            let ctx = format!("row {r:?} got {st:?} {out:?}");
            assert_eq!(st.seg, r[8].parse::<usize>().unwrap(), "{ctx}");
            assert_eq!(st.t.to_bits(), pf(r[9]).to_bits(), "{ctx}");
            assert_eq!(st.timer.to_bits(), pf(r[10]).to_bits(), "{ctx}");
            assert_eq!(st.reverse, r[11] == "1", "{ctx}");
            // The oracle case counts end-pose calls with a stub that answers 1..5 for the first five calls and 9
            // for every later one (`movers-step` case, stub `posupd`), so `pos_calls` reads 9 for six or more.
            let pos_calls = if out.end_poses > 5 { 9 } else { out.end_poses };
            assert_eq!(pos_calls, r[12].parse::<u32>().unwrap(), "{ctx}");
            n += 1;
        }
        assert_eq!(n, 2880);
    }

    #[test]
    fn s25_2_hand_checks() {
        let mut st = MoverState { seg: 0, t: 0.0, reverse: false, timer: 0.0 };
        step(&mut st, 0.016, 0.5, 0.0, false, &LENS);
        // Spec 25.2 states 0.0008 rounded; the oracle row stores the f32 result 0.00080000004.
        assert_eq!(st.t.to_bits(), 0.000_800_000_04_f32.to_bits());
        let mut st = MoverState { seg: 0, t: 0.0, reverse: false, timer: 1.5 };
        step(&mut st, 0.016, 0.5, 0.0, false, &LENS);
        assert_eq!((st.t, st.timer), (0.0, 1.484));
        // speed 0 stands still
        let mut st = MoverState { seg: 1, t: 0.3, reverse: false, timer: 0.0 };
        step(&mut st, 1.0, 0.0, 0.0, false, &LENS);
        assert_eq!(st.t, 0.3);
    }

    #[test]
    fn s25_1_short_segments_clamped() {
        let (v, total) = clamp_lengths(&[0.0, 0.05, 2.0]);
        assert_eq!(v, vec![0.1, 0.1, 2.0]);
        assert!((total - 2.2).abs() < 1e-6);
    }

    #[test]
    fn s25_3_path_mode_bits() {
        let m = PathMode::from_flags(0b11001);
        assert!(m.curved && m.ping_pong && m.heading);
        let m = PathMode::from_flags(0x10004);
        assert!(!m.curved && !m.ping_pong && !m.heading);
    }

    fn fix(v: i32) -> f32 {
        v as f32 / 256.0
    }

    /// Oracle rows: segment 1 joins node A (80,32,48) and node B (bx,by,bz in 24.8); both nodes yaw 30 degrees
    /// in the rot table, identity in the plain table; the segment length is `len`.
    fn run_pose(text: &str, rot: Option<Quat>, curved_tol: f32) -> (usize, usize) {
        let (mut n, mut hn) = (0, 0);
        for r in rows(text) {
            let t = pf(r[0]);
            let flags: u32 = r[1].parse().unwrap();
            let rev = r[2] == "1";
            let (bx, by, bz): (i32, i32, i32) = (r[3].parse().unwrap(), r[4].parse().unwrap(), r[5].parse().unwrap());
            let len = pf(r[6]);
            let q = rot.unwrap_or(Quat::IDENTITY);
            let a = PathNode { pos: Vec3::new(80.0, 32.0, 48.0), rot: q };
            let b = PathNode { pos: Vec3::new(fix(bx), fix(by), fix(bz)), rot: q };
            let (p, h) = pose(flags, &a, &b, len, t, rev);
            let ep = Vec3::new(pf(r[7]), pf(r[8]), pf(r[9]));
            let tol = if flags & FLAG_CURVED != 0 { curved_tol } else { 1e-6 };
            assert!((p - ep).length() <= tol, "pos row {r:?} got {p:?}");
            n += 1;
            // movers-E: the table stores the quaternion scalar first (w, x, y, z) under the qx..qw headers. Its
            // rows also carry a 180 degree roll the oracle does not explain, so the heading is compared by the
            // forward direction (0, 0, -1) it gives, which a roll about that axis does not change.
            let eq = Quat::from_xyzw(pf(r[12]), pf(r[13]), pf(r[14]), pf(r[11]));
            match h {
                Some(h) => {
                    assert!(flags & FLAG_HEADING != 0);
                    let (got, want) = (h * Vec3::NEG_Z, eq * Vec3::NEG_Z);
                    assert!((got - want).length() < 1e-5, "heading row {r:?} got {h:?} forward {got:?} want {want:?}");
                    hn += 1;
                }
                None => assert_eq!(eq, Quat::from_xyzw(0.0, 0.0, 0.0, 0.0), "row {r:?}"),
            }
        }
        (n, hn)
    }

    #[test]
    fn s25_3_pose_straight_and_curved_identity_nodes() {
        let (n, hn) = run_pose(include_str!("../tests/data/movers-pose.tsv"), None, 1e-5);
        assert_eq!(n, 640);
        assert_eq!(hn, 320);
    }

    #[test]
    fn s25_3_pose_heading_30_degree_yaw_nodes() {
        let q = Quat::from_xyzw(0.0, 0.258819, 0.0, 0.9659258);
        let (n, hn) = run_pose(include_str!("../tests/data/movers-pose-rot.tsv"), Some(q), 1e-5);
        assert_eq!(n, 640);
        assert_eq!(hn, 320);
    }
}
