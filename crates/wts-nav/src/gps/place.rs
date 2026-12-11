//! Prefab vnode placement in f32 cell arithmetic (spec `gps-complete.md` 14.1) and the f32 chord (2.5).
//!
//! A cell position is three f32 remainders plus 16-bit cells for x and z; the world value is
//! `cell * 512 + remainder` (y has no cell). Every operation is f32 in the order the spec writes it, with no
//! fused multiply-add. Quaternions are scalar first (w, x, y, z).

/// A cell position: remainders and the x and z cells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cp {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub cx: i16,
    pub cz: i16,
}

const INV_512: f32 = 0.001_953_125;

fn cell_of(v: f32) -> i16 {
    // v / 512 truncated toward zero (v * (1/512) for v >= 0, -trunc(v * (-1/512)) for v < 0).
    if v >= 0.0 { (v * INV_512).trunc() as i32 as i16 } else { (-((v * -INV_512).trunc() as i32)) as i16 }
}

/// Cell split of a world vector (gps-complete 14.1, prefab vnode placement).
pub fn split(v: [f32; 3]) -> Cp {
    let (cx, cz) = (cell_of(v[0]), cell_of(v[2]));
    Cp { x: v[0] - f32::from(cx) * 512.0, y: v[1], z: v[2] - f32::from(cz) * 512.0, cx, cz }
}

fn wrap(r: f32) -> (f32, i16) {
    if r <= -512.0 {
        (r + 512.0, -1)
    } else if r >= 512.0 {
        (r - 512.0, 1)
    } else {
        (r, 0)
    }
}

/// Cell add: remainders add, then step the cell when the sum leaves (-512, 512); cells add with 16-bit wrap.
pub fn cell_add(base: Cp, off: Cp) -> Cp {
    let (x, sx) = wrap(off.x + base.x);
    let (z, sz) = wrap(off.z + base.z);
    Cp { x, y: off.y + base.y, z, cx: base.cx.wrapping_add(off.cx).wrapping_add(sx), cz: base.cz.wrapping_add(off.cz).wrapping_add(sz) }
}

/// The world value of a cell position as f32 (cell x 512 + remainder).
pub fn world(c: Cp) -> [f32; 3] {
    [f32::from(c.cx) * 512.0 + c.x, c.y, f32::from(c.cz) * 512.0 + c.z]
}

/// Rotation of `p` by `q`, order 1.
pub fn rotate1(p: [f32; 3], q: [f32; 4]) -> [f32; 3] {
    let (w, qx, qy, qz) = (q[0], q[1], q[2], q[3]);
    let (px, py, pz) = (p[0], p[1], p[2]);
    let rx = (px * w + pz * qy) - py * qz;
    let ry = (py * w + px * qz) - pz * qx;
    let rz = (pz * w + py * qx) - px * qy;
    let rw = -((px * qx + py * qy) + pz * qz);
    let c = [w, 0.0 - qx, 0.0 - qy, 0.0 - qz];
    [((rw * c[1] + rx * c[0]) + ry * c[3]) - rz * c[2], ((rw * c[2] + ry * c[0]) + rz * c[1]) - rx * c[3], ((rw * c[3] + rx * c[2]) + rz * c[0]) - ry * c[1]]
}

/// Rotation of `p` by `q`, order 2 (used only for the origin inverse).
pub fn rotate2(p: [f32; 3], q: [f32; 4]) -> [f32; 3] {
    let (w, qx, qy, qz) = (q[0], q[1], q[2], q[3]);
    let (px, py, pz) = (p[0], p[1], p[2]);
    let rx = (px * w + pz * qy) - py * qz;
    let ry = (py * w + px * qz) - pz * qx;
    let rz = (py * qx + pz * w) - px * qy;
    let rw = -((py * qy + px * qx) + pz * qz);
    let c = [w, 0.0 - qx, 0.0 - qy, 0.0 - qz];
    [((ry * c[3] + rw * c[1]) + rx * c[0]) - rz * c[2], ((rz * c[1] + rw * c[2]) + ry * c[0]) - rx * c[3], ((rz * c[0] + rw * c[3]) + rx * c[2]) - ry * c[1]]
}

fn s_poly(v: f32) -> f32 {
    let a = v.abs();
    let t = a * 0.318_309_87 + 12_582_912.0;
    let n = t - 12_582_912.0;
    let mut r = a - 3.140_625 * n;
    r -= 9.675_026e-4 * n;
    r -= 1.509_906_7e-7 * n;
    r -= 5.126_688e-12 * n;
    let r2 = r * r;
    if (n as i64) & 1 != 0 {
        r = -r;
    }
    let p = ((2.605_780_5e-6 * r2 - 1.980_960_2e-4) * r2 + 8.333_063e-3) * r2 - 0.166_666_6;
    let res = r + (r2 * p) * r;
    if v < 0.0 { -res } else { res }
}

/// The game's f32 (sine, cosine) of `x` (14.1).
pub fn sincos(x: f32) -> (f32, f32) {
    if x.abs() < 1.220_703_1e-4 {
        (x, 1.0 - (x * x) * 0.5)
    } else {
        (s_poly(x), s_poly(x.abs() + 1.570_796_4))
    }
}

/// The origin rotation from the origin node's direction (14.1 step 1).
pub fn origin_rotation(d: [f32; 3]) -> [f32; 4] {
    const DEG: f32 = 57.295_776;
    let len = ((d[0] * d[0] + d[1] * d[1]) + d[2] * d[2]).sqrt();
    let (mut pitch, mut head) = (0.0f32, 0.0f32);
    if len >= 1e-5 {
        pitch = ((d[1] / len).clamp(-1.0, 1.0) as f64).asin() as f32 * DEG;
        head = if d[2].abs() >= 1e-5 {
            let h = ((d[0] / d[2]) as f64).atan() as f32 * DEG;
            if d[2] < 0.0 { h + if h < 0.0 { 360.0 } else { 0.0 } } else { h + 180.0 }
        } else if d[0] < 0.0 {
            90.0
        } else if d[0] > 0.0 {
            270.0
        } else {
            0.0
        };
    }
    let half = |a: f32| a * 0.017_453_292 * 0.5;
    let (sh, ch) = sincos(half(head));
    let (sp, cp) = sincos(half(pitch));
    [ch * cp, ch * sp, sh * cp, -(sh * sp)]
}

/// q_n x conj (14.1 step 3): a = q_n, b = conj.
pub fn mul_conj(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        -(((b[2] * a[2] + b[1] * a[1]) + b[3] * a[3]) - b[0] * a[0]),
        ((b[0] * a[1] + b[1] * a[0]) + b[3] * a[2]) - b[2] * a[3],
        ((b[0] * a[2] + b[2] * a[0]) + b[1] * a[3]) - b[3] * a[1],
        ((b[2] * a[1] + b[3] * a[0]) + b[0] * a[3]) - b[1] * a[2],
    ]
}

/// The placement of one prefab item: the cell position of its model origin and the item rotation.
pub struct Placement {
    pub at: Cp,
    pub q_item: [f32; 4],
}

/// Steps 1-4 of 14.1. `origin_pos`/`origin_dir`: the descriptor's origin node; `n0_fixed`: node 0's fixed-point
/// position (x256 integers); `q_n`: node 0's rotation (scalar first).
pub fn placement(origin_pos: [f32; 3], origin_dir: [f32; 3], n0_fixed: [i32; 3], q_n: [f32; 4]) -> Placement {
    let q_origin = origin_rotation(origin_dir);
    // Step 2: the inverse origin.
    let t = split(origin_pos);
    let d = Cp { x: 0.0 - t.x, y: 0.0 - t.y, z: 0.0 - t.z, cx: 0i16.wrapping_sub(t.cx), cz: 0i16.wrapping_sub(t.cz) };
    let d = cell_add(Cp { x: 0.0, y: 0.0, z: 0.0, cx: 0, cz: 0 }, d);
    let conj = [q_origin[0], -q_origin[1], -q_origin[2], -q_origin[3]];
    let inv = split(rotate2(world(d), conj));
    // Step 3: compose with node 0's rotation.
    let p = [f32::from(inv.cx) * 512.0 + inv.x, inv.y, f32::from(inv.cz) * 512.0 + inv.z];
    let zero = Cp { x: 0.0, y: 0.0, z: 0.0, cx: 0, cz: 0 };
    let pos = cell_add(zero, split(rotate1(p, q_n)));
    let q_item = mul_conj(q_n, conj);
    // Step 4: add node 0's position through f32.
    let n = [n0_fixed[0] as f32 * 0.003_906_25, n0_fixed[1] as f32 * 0.003_906_25, n0_fixed[2] as f32 * 0.003_906_25];
    Placement { at: cell_add(pos, split(n)), q_item }
}

impl Placement {
    /// Step 5 and 6: a vnode at the nav curve end `end`, as a fixed-point position (x256 integers).
    pub fn vnode_fixed(&self, end: [f32; 3]) -> [i64; 3] {
        let w = cell_add(self.at, split(rotate1(end, self.q_item)));
        let fix = |v: f64| -> i64 {
            let s = v * 256.0;
            (if s < 0.0 { s - 0.5 } else { s + 0.5 }).trunc() as i64
        };
        [fix(f64::from(w.cx) * 512.0 + f64::from(w.x)), fix(f64::from(w.y)), fix(f64::from(w.cz) * 512.0 + f64::from(w.z))]
    }
}

/// Fixed-point integers of a position held as metres on the 1/256 grid.
pub fn to_fixed(p: [f64; 3]) -> [i32; 3] {
    p.map(|c| (c * 256.0).round() as i32)
}

/// The f32 chord between two fixed-point positions (2.5): each end converted to f32 and x 1/256, f32
/// differences, f32 square root of ((dx2 + dy2) + dz2).
pub fn chord(a: [i32; 3], b: [i32; 3]) -> f32 {
    let f = |i: i32| i as f32 * 0.003_906_25;
    let (dx, dy, dz) = (f(b[0]) - f(a[0]), f(b[1]) - f(a[1]), f(b[2]) - f(a[2]));
    ((dx * dx + dy * dy) + dz * dz).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec 14.1 worked example: item 0x5D3F0F81D6017F8B vnode 7.
    fn example() -> (Placement, [f32; 3]) {
        let pl = placement([0.009_275_513, 0.0, -22.407_928], [-1.224_646_7e-16, 0.0, 1.0], [-1_988_247, 5888, -6_761_738], [-0.003_686_159_8, 4.396_836_2e-9, 0.999_993_2, 1.192_861_1e-6]);
        (pl, [-18.378_298, 0.0, 6.842_077_3])
    }

    // gps-complete 14.1.
    #[test]
    fn s14_1_game_sine_cosine_of_half_pi() {
        let (s, c) = sincos(1.570_796_4);
        assert_eq!(s, 0.999_999_94);
        assert_eq!(c, -8.742_278e-8);
        assert_eq!(sincos(0.0), (0.0, 1.0));
    }

    // gps-complete 14.1.
    #[test]
    fn s14_1_origin_rotation_facing_plus_z() {
        // h = 180, pitch 0: q = (-8.742278e-8, -0, 0.99999994, -0).
        let q = origin_rotation([-1.224_646_7e-16, 0.0, 1.0]);
        assert_eq!(q[0], -8.742_278e-8);
        assert_eq!(q[2], 0.999_999_94);
        assert_eq!((q[1], q[3]), (0.0, 0.0));
    }

    // gps-complete 14.1.
    #[test]
    fn s14_1_cell_split_and_add() {
        let c = split([-7_766.59, 23.0, -26_413.04]);
        assert_eq!((c.cx, c.cz), (-15, -51));
        assert_eq!(c.x, -86.589_84);
        let a = cell_add(Cp { x: 500.0, y: 1.0, z: -500.0, cx: 2, cz: 3 }, Cp { x: 20.0, y: 2.0, z: -20.0, cx: 1, cz: 1 });
        assert_eq!((a.x, a.y, a.z, a.cx, a.cz), (8.0, 3.0, -8.0, 4, 3));
    }

    // gps-complete 14.1.
    #[test]
    fn s14_1_example_q_item_and_placement() {
        let (pl, _) = example();
        assert!((pl.q_item[0] - 0.999_993_15).abs() < 2e-7, "{:?}", pl.q_item);
        assert!((pl.q_item[2] - 0.003_686_072_3).abs() < 1e-8);
        assert_eq!((pl.at.cx, pl.at.cz), (-15, -51));
        assert!((pl.at.x - -86.433_93).abs() < 1e-3 && (pl.at.z - -278.631_68).abs() < 1e-3, "{:?}", pl.at);
    }

    // gps-complete 14.1.
    #[test]
    fn s14_1_example_vnode_7_z_and_chord() {
        let (pl, end) = example();
        let f = pl.vnode_fixed(end);
        // z = -26383.65625 -> x256 = -6,754,216; x -> -1,992,899; y -> 5888.
        assert_eq!(f, [-1_992_899, 5888, -6_754_216]);
        // Other end: map node 0x5D3F0F853A81AABA (-7788.921875, 23, -26390.375); L = 7.902436.
        let other = to_fixed([-7788.921_875, 23.0, -26390.375]);
        let l = chord([f[0] as i32, f[1] as i32, f[2] as i32], other);
        assert!((l - 7.902_436).abs() < 1e-6, "{l}"); // the dump prints 7 digits
    }

    #[test]
    fn s2_5_chord_f32_beyond_65536_m_rounds() {
        // 20,000,000 units is above 2^24: the int to f32 conversion rounds to even.
        let a = [20_000_001, 0, 0];
        let l = chord([0, 0, 0], a);
        assert_eq!(l, 20_000_000.0 * 0.003_906_25);
        assert_eq!(chord([0, 0, 0], [256, 0, 0]), 1.0);
    }
}
