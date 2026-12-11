//! Rules of spec vegetation-complete (section numbers there).
//! The two pieces of terrain-vegetation placement that stock draws from fixed data:
//! the Mersenne Twister stream and the 616-point lattice cell.
//!
//! The stock lattice cell is a fixed table of 616 points in the unit square. That table is
//! numeric data from the game executable and is not in this repository. [`point`] is a
//! PLACEHOLDER with the same shape (616 points, one cell, values in [0, 1), spread evenly):
//! a 22 by 28 grid, each point moved by a fixed seeded jitter. It gives stock's plant
//! density and a plausible spread, not stock's plants. Replace the body of [`point`] (one
//! function, one table) when the owner allows the real table.

use std::sync::OnceLock;

/// Points in one lattice cell.
pub const POINTS: usize = 616;

const COLS: usize = 22;
const ROWS: usize = 28;

fn table() -> &'static [(f64, f64); POINTS] {
    static T: OnceLock<[(f64, f64); POINTS]> = OnceLock::new();
    T.get_or_init(|| {
        debug_assert_eq!(COLS * ROWS, POINTS);
        // SplitMix64, fixed seed: the table is the same on every machine.
        let mut s = 0x5EED_0616_u64;
        let mut unit = move || {
            s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut t = [(0.0, 0.0); POINTS];
        for (j, p) in t.iter_mut().enumerate() {
            let (c, r) = ((j % COLS) as f64, (j / COLS) as f64);
            let x = (c + 0.5 + (unit() - 0.5) * 0.7) / COLS as f64;
            let z = (r + 0.5 + (unit() - 0.5) * 0.7) / ROWS as f64;
            *p = (x.clamp(0.0, 0.999_999), z.clamp(0.0, 0.999_999));
        }
        t
    })
}

/// Point `j` (0..616) of a lattice cell as fractions of the cell side along x and z.
pub fn point(j: usize) -> (f64, f64) {
    table()[j]
}

/// The game's 32-bit generator (vegetation-complete R25 R26 R27): textbook init and one in-place twist (R25), then a double buffer
/// where each draw writes the next generation word from the OTHER buffer (R26); equals `std::mt19937` for draws 0..850 only (R27).
pub struct Mt19937 {
    s: [u32; 624],
    i: usize,
    /// The seeding twist is done: later generations read the old buffer only (draws 851 on differ from textbook MT19937, world-content-2 section 24).
    later: bool,
}

impl Mt19937 {
    pub fn new(seed: u32) -> Self {
        let mut s = [0u32; 624];
        s[0] = seed;
        for i in 1..624 {
            s[i] = 1_812_433_253u32.wrapping_mul(s[i - 1] ^ (s[i - 1] >> 30)).wrapping_add(i as u32);
        }
        Mt19937 { s, i: 624, later: false }
    }

    pub fn next_u32(&mut self) -> u32 {
        if self.i >= 624 {
            let old = self.later.then_some(self.s);
            self.later = true;
            for k in 0..624 {
                let from = old.as_ref().unwrap_or(&self.s);
                let y = (from[k] & 0x8000_0000) | (from[(k + 1) % 624] & 0x7fff_ffff);
                let mut v = from[(k + 397) % 624] ^ (y >> 1);
                if y & 1 != 0 {
                    v ^= 0x9908_b0df;
                }
                self.s[k] = v;
            }
            self.i = 0;
        }
        let mut y = self.s[self.i];
        self.i += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }

    /// The value stock uses everywhere: the top 23 bits of a word, in [0, 1).
    pub fn unit(&mut self) -> f64 {
        f64::from(self.next_u32() >> 9) / f64::from(1u32 << 23)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Pure rules of vegetation-complete.md (partial: R28, R29, R31, R36-R39, R45). Each is cited in its doc comment, tested below.
// ---------------------------------------------------------------------------------------------------------------------

/// vegetation-complete R28: kept points sort by (model index, hi flag) ascending with an unstable sort. The key order is the rule;
/// the exact permutation among equal keys (`veg-sort.tsv`) matters only for byte-exact instance buffers and is not reproduced.
pub fn sort_kept<T>(points: &mut [T], key: impl Fn(&T) -> (u32, u32)) {
    points.sort_unstable_by_key(|p| key(p));
}

/// vegetation-complete R29: runs of equal (model, hi) in sorted order as `(model, hi, start, len)`; each run is appended to the
/// item's batch for that model.
pub fn batch_runs(keys: &[(u32, u32)]) -> Vec<(u32, u32, usize, usize)> {
    let mut out: Vec<(u32, u32, usize, usize)> = Vec::new();
    for (i, &(m, h)) in keys.iter().enumerate() {
        match out.last_mut() {
            Some(r) if (r.0, r.1) == (m, h) => r.3 += 1,
            _ => out.push((m, h, i, 1)),
        }
    }
    out
}

/// vegetation-complete R29: hi instance scale field, the plant scale clamped to [1/1024, 16] and multiplied by 1/16.
pub fn hi_scale_field(scale: f64) -> f64 {
    scale.clamp(1.0 / 1024.0, 16.0) / 16.0
}

/// vegetation-complete R29: collider size, `colbox_size x plant scale`.
pub fn collider_size(colbox: [f64; 3], scale: f64) -> [f64; 3] {
    colbox.map(|c| c * scale)
}

/// vegetation-complete R29 kinds `[code]`: a batch is kind 2 (collision) when the model's `use_collision` flag is set, kind 1
/// (plain) when it is not; kind 4 (sprite-only) when the model's second flag byte, the one after it, is set.
pub fn batch_kind(use_collision: bool, sprite_only: bool) -> u32 {
    if sprite_only {
        4
    } else if use_collision {
        2
    } else {
        1
    }
}

/// vegetation-complete R29 sign `[code]`: hi instance word 0 = `((min(trunc(scale x 127), 127) + 128 if normal.z < 0 strictly)
/// << 24) | (colour & 0xffffff)`. The sign is bit 31 and comes from the plant normal's z component.
pub fn hi_word0(scale: f64, normal_z: f64, colour: u32) -> u32 {
    let mut s = ((scale * 127.0) as u32).min(127);
    if normal_z < 0.0 {
        s += 128;
    }
    s << 24 | (colour & 0x00ff_ffff)
}

/// vegetation-complete R29 sprite path `[code]`: the scale is negated when the normal's x component is negative, before the
/// 16-bit pack.
pub fn sprite_signed_scale(scale: f64, normal_x: f64) -> f64 {
    if normal_x < 0.0 { -scale } else { scale }
}

/// vegetation-complete R31: sprite (low) instance words. `rand` is the C `rand()` value (0..=32767; any uniform value is
/// stock-equivalent), `grey` the 24-bit colour. word0 = `(s + 128 if normal.z < 0) << 24 | grey` with
/// `s = trunc(rand / 32767 x 127)` clamped to 127; word1 byte 1 = `round(scale x 0.5 x 255)`.
pub fn sprite_words(rand: u32, normal_z: f64, grey: u32, scale: f64) -> (u32, u32) {
    let mut s = ((f64::from(rand) / 32767.0 * 127.0) as u32).min(127);
    if normal_z < 0.0 {
        s += 128;
    }
    let b1 = (scale * 0.5 * 255.0).round().clamp(0.0, 255.0) as u32;
    (s << 24 | (grey & 0x00ff_ffff), b1 << 8)
}

/// vegetation-complete R36: a model part is a vegetation candidate when its first 4 characters are `veg_`.
pub fn is_veg_part(name: &str) -> bool {
    name.as_bytes().starts_with(b"veg_")
}

/// vegetation-complete R37: seed of every (slot, part) stream, `((random_seed + 666) x 727) mod 2^32` (484182 for seed 0).
pub fn prefab_stream_seed(random_seed: u32) -> u32 {
    random_seed.wrapping_add(666).wrapping_mul(727)
}

/// vegetation-complete R37: processing order, slot 1 over all kept parts, then slot 2, as `(slot, part)`.
pub fn prefab_order(parts: usize) -> Vec<(u32, usize)> {
    (1..=2).flat_map(|slot| (0..parts).map(move |p| (slot, p))).collect()
}

/// vegetation-complete R38: each triangle of an index list (3 at a time) is one lattice polygon; a trailing partial triple is not one.
pub fn prefab_polygons(indices: &[u32]) -> Vec<[u32; 3]> {
    indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect()
}

/// vegetation-complete R38: lattice cell side of a prefab polygon, `density x 0.1` m.
pub fn prefab_cell(density: f64) -> f64 {
    density * 0.1
}

/// vegetation-complete R13: lattice point `j` of cell (cx, cz) with side `cell`, at `((cx + X[j]) cell, (cz + Z[j]) cell)`.
/// The table behind [`point`] is a placeholder until the owner allows `veg-pool-616.csv` into the public repo.
pub fn lattice_point(cx: i64, cz: i64, j: usize, cell: f64) -> (f64, f64) {
    let (x, z) = point(j);
    ((cx as f64 + x) * cell, (cz as f64 + z) * cell)
}

/// vegetation-complete R40 [data]: stock 1.62 `usa` places no prefab plant (the 7 items with entries use `d_wd_hrv`, which has no
/// `veg_` part), so the prefab path above never runs on stock data.
/// vegetation-complete R39: the hi distance of a prefab plant is the largest float (no band; `start` and `end` do not exist).
pub const PREFAB_HI_DISTANCE: f32 = f32::MAX;

/// vegetation-complete R45: rotation base in degrees from the frame yaw: yaw + 90, or yaw + 450 when yaw < -90.
/// The sign convention of the yaw itself is open (RUN VEG-C2): callers must not wire this into placement yet.
pub fn curve_rot_base(yaw_deg: f64) -> f64 {
    if yaw_deg < -90.0 {
        yaw_deg + 450.0
    } else {
        yaw_deg + 90.0
    }
}

/// vegetation-complete R45: rotation in degrees = `base`, plus `r0 + u (r1 - r0)` only when r0 < r1 (`u` is drawn only then), wrapped at 360.
pub fn curve_rot_deg(base: f64, r0: f64, r1: f64, u: impl FnOnce() -> f64) -> f64 {
    let v = if r0 < r1 { base + r0 + u() * (r1 - r0) } else { base };
    v % 360.0
}

/// vegetation-complete R45: the curve plant word pair. word0 = clamp(trunc(rot x 255), 0, 255) << 24 | (colour & 0xffffff) with
/// rot = degrees / 360; word1 = clamp(trunc(u3 x 255), 0, 255) << 8 | clamp(trunc(scale x 127.5), 0, 255).
pub fn curve_plant_words(rot_deg: f64, colour: u32, u3: f64, scale: f64) -> (u32, u32) {
    let b = |v: f64| v.trunc().clamp(0.0, 255.0) as u32;
    (b(rot_deg / 360.0 * 255.0) << 24 | (colour & 0x00ff_ffff), b(u3 * 255.0) << 8 | b(scale * 127.5))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Oracle output of the real vegetation stream (seed, draw number, 32-bit draw, rotation byte).
    const VEG_VECTORS: [(u32, usize, u32, u32); 24] = [
        (484182, 0, 1630171523, 96),
        (484182, 1, 3706034911, 220),
        (484182, 2, 2513957615, 149),
        (484182, 3, 2220661743, 131),
        (484182, 4, 4042152267, 239),
        (484182, 5, 3471103457, 206),
        (484182, 6, 1108830885, 65),
        (484182, 7, 157929724, 9),
        (485636, 0, 4216557749, 250),
        (485636, 1, 163080865, 9),
        (485636, 2, 466384460, 27),
        (485636, 3, 3580584004, 212),
        (485636, 4, 3487309595, 207),
        (485636, 5, 427644330, 25),
        (485636, 6, 262591527, 15),
        (485636, 7, 1897755537, 112),
        (221778, 0, 2295734264, 136),
        (221778, 1, 3127142597, 185),
        (221778, 2, 1081847869, 64),
        (221778, 3, 3325437446, 197),
        (221778, 4, 2474481258, 146),
        (221778, 5, 3099012430, 183),
        (221778, 6, 62718399, 3),
        (221778, 7, 745470749, 44),
    ];

    #[test]
    fn r29_kinds_and_sign() {
        // vegetation-complete R29
        assert_eq!((batch_kind(true, false), batch_kind(false, false), batch_kind(false, true)), (2, 1, 4));
        assert_eq!(hi_word0(1.0, 0.5, 0xff_aabbcc) >> 24, 127);
        assert_eq!(hi_word0(1.0, -0.5, 0x123456), 0xff00_0000 | 0x123456);
        assert_eq!(hi_word0(0.5, 0.0, 0), 63 << 24, "z = 0 is not negative");
        assert_eq!(hi_word0(9.0, -0.1, 0) >> 24, 255);
        assert_eq!((sprite_signed_scale(2.0, -0.1), sprite_signed_scale(2.0, 0.1)), (-2.0, 2.0));
    }

    #[test]
    fn the_stream_matches_the_game_oracle_vectors() {
        for seed in [484_182u32, 485_636, 221_778] {
            let mut m = Mt19937::new(seed);
            for &(s, n, draw, rot) in VEG_VECTORS.iter().filter(|v| v.0 == seed) {
                let d = m.next_u32();
                assert_eq!(d, draw, "seed {s} draw {n}");
                assert_eq!(((d >> 9) as f64 * 255.0 / 8_388_608.0) as u32, rot, "rotation byte, seed {s} draw {n}");
            }
        }
    }

    /// Draws 0 to 850 are textbook MT19937, draw 851 is the first that is not (world-content-2 section 24).
    #[test]
    fn the_stream_leaves_textbook_mt19937_at_draw_851() {
        let mut book = [0u32; 624];
        book[0] = 5489;
        for k in 1..624 {
            book[k] = 1_812_433_253u32.wrapping_mul(book[k - 1] ^ (book[k - 1] >> 30)).wrapping_add(k as u32);
        }
        let mut textbook = Vec::new();
        for _ in 0..2 {
            for k in 0..624 {
                let y = (book[k] & 0x8000_0000) | (book[(k + 1) % 624] & 0x7fff_ffff);
                book[k] = book[(k + 397) % 624] ^ (y >> 1) ^ if y & 1 != 0 { 0x9908_b0df } else { 0 };
            }
            textbook.extend(book.iter().map(|&s| {
                let mut y = s ^ (s >> 11);
                y ^= (y << 7) & 0x9d2c_5680;
                y ^= (y << 15) & 0xefc6_0000;
                y ^ (y >> 18)
            }));
        }
        let mut m = Mt19937::new(5489);
        let ours: Vec<u32> = (0..textbook.len()).map(|_| m.next_u32()).collect();
        assert_eq!(ours[..851], textbook[..851]);
        assert_ne!(ours[851], textbook[851]);
    }

    #[test]
    fn mt19937_matches_the_reference_stream() {
        // The reference first outputs for seed 5489 (the C++ std::mt19937 default).
        let mut m = Mt19937::new(5489);
        assert_eq!(m.next_u32(), 3_499_211_612);
        assert_eq!(m.next_u32(), 581_869_302);
        assert_eq!(m.next_u32(), 3_890_346_734);
    }

    #[test]
    fn the_placeholder_cell_has_616_points_inside_the_square() {
        for j in 0..POINTS {
            let (x, z) = point(j);
            assert!((0.0..1.0).contains(&x) && (0.0..1.0).contains(&z));
        }
        assert_eq!(point(5), point(5));
    }

    /// vegetation-complete R25: seeding is the textbook init and one in-place twist, so draw 0 of seed 5489 is the reference value.
    #[test]
    fn r25_seeding_is_textbook_init_with_one_twist() {
        assert_eq!(Mt19937::new(5489).next_u32(), 3_499_211_612);
    }

    /// vegetation-complete R26: an independent model of the double buffer (the new word for slot i is written to the OTHER buffer
    /// from words i, i+1 and i+397 mod 624 of the current one; swap after 623) gives the same 3000 draws.
    #[test]
    fn r26_double_buffer_model_matches() {
        let seed = 484_182u32;
        let mut a = [0u32; 624];
        a[0] = seed;
        for k in 1..624 {
            a[k] = 1_812_433_253u32.wrapping_mul(a[k - 1] ^ (a[k - 1] >> 30)).wrapping_add(k as u32);
        }
        for k in 0..624 {
            let y = (a[k] & 0x8000_0000) | (a[(k + 1) % 624] & 0x7fff_ffff);
            a[k] = a[(k + 397) % 624] ^ (y >> 1) ^ if y & 1 != 0 { 0x9908_b0df } else { 0 };
        }
        let mut b = [0u32; 624];
        let mut m = Mt19937::new(seed);
        for n in 0..3000 {
            let i = n % 624;
            let mut y = a[i];
            y ^= y >> 11;
            y ^= (y << 7) & 0x9d2c_5680;
            y ^= (y << 15) & 0xefc6_0000;
            y ^= y >> 18;
            let yy = (a[i] & 0x8000_0000) | (a[(i + 1) % 624] & 0x7fff_ffff);
            b[i] = a[(i + 397) % 624] ^ (yy >> 1) ^ if yy & 1 != 0 { 0x9908_b0df } else { 0 };
            if i == 623 {
                std::mem::swap(&mut a, &mut b);
            }
            assert_eq!(m.next_u32(), y, "draw {n}");
        }
    }

    /// vegetation-complete R27: 4149 of the first 5000 draws differ from `std::mt19937` (textbook in-place generator).
    #[test]
    fn r27_differs_from_textbook_in_4149_of_5000() {
        let mut s = [0u32; 624];
        s[0] = 5489;
        for k in 1..624 {
            s[k] = 1_812_433_253u32.wrapping_mul(s[k - 1] ^ (s[k - 1] >> 30)).wrapping_add(k as u32);
        }
        let mut book = Vec::new();
        while book.len() < 5000 {
            for k in 0..624 {
                let y = (s[k] & 0x8000_0000) | (s[(k + 1) % 624] & 0x7fff_ffff);
                s[k] = s[(k + 397) % 624] ^ (y >> 1) ^ if y & 1 != 0 { 0x9908_b0df } else { 0 };
            }
            book.extend(s.iter().map(|&v| {
                let mut y = v ^ (v >> 11);
                y ^= (y << 7) & 0x9d2c_5680;
                y ^= (y << 15) & 0xefc6_0000;
                y ^ (y >> 18)
            }));
        }
        let mut m = Mt19937::new(5489);
        let differ = (0..5000).filter(|&i| m.next_u32() != book[i]).count();
        assert_eq!(differ, 4149);
    }

    /// vegetation-complete R28 and R29: sort by (model, hi), runs of equal keys, scale clamp and collider size.
    #[test]
    fn r28_r29_sort_runs_scale_and_collider() {
        let mut pts = vec![(2u32, 0u32), (1, 2), (1, 0), (2, 0), (1, 2), (0, 2)];
        sort_kept(&mut pts, |p| *p);
        assert_eq!(pts, vec![(0, 2), (1, 0), (1, 2), (1, 2), (2, 0), (2, 0)]);
        assert_eq!(batch_runs(&pts), vec![(0, 2, 0, 1), (1, 0, 1, 1), (1, 2, 2, 2), (2, 0, 4, 2)]);
        assert_eq!(hi_scale_field(100.0), 1.0);
        assert_eq!(hi_scale_field(0.0), 1.0 / 1024.0 / 16.0);
        assert_eq!(hi_scale_field(2.0), 0.125);
        assert_eq!(collider_size([1.0, 2.0, 4.0], 0.5), [0.5, 1.0, 2.0]);
    }

    /// vegetation-complete R31: sprite words.
    #[test]
    fn r31_sprite_words() {
        assert_eq!(sprite_words(32767, 1.0, 0x0a0b0c, 1.0), (127 << 24 | 0x0a0b0c, 128 << 8));
        assert_eq!(sprite_words(0, -1.0, 0xff0a0b0c, 0.0), (128 << 24 | 0x0a0b0c, 0));
        assert_eq!(sprite_words(16383, 1.0, 0, 2.0).1, 255 << 8);
    }

    /// vegetation-complete R36 to R39: prefab `veg_` parts.
    #[test]
    fn r36_to_r39_prefab_rules() {
        assert!(is_veg_part("veg_palm") && !is_veg_part("Veg_x") && !is_veg_part("ve"));
        assert_eq!(prefab_stream_seed(0), 484_182);
        assert_eq!(prefab_stream_seed(u32::MAX), 665u32.wrapping_mul(727));
        assert_eq!(prefab_order(2), vec![(1, 0), (1, 1), (2, 0), (2, 1)]);
        assert_eq!(prefab_polygons(&[0, 1, 2, 2, 1, 3, 9]), vec![[0, 1, 2], [2, 1, 3]]);
        assert_eq!(prefab_cell(50.0), 5.0);
        assert_eq!(PREFAB_HI_DISTANCE, f32::MAX);
    }

    /// vegetation-complete R45: yaw base, range add only when r0 < r1, wrap and the proven word pack.
    #[test]
    fn r45_curve_rotation_base_and_pack() {
        assert_eq!(curve_rot_base(0.0), 90.0);
        assert_eq!(curve_rot_base(-90.0), 0.0);
        assert_eq!(curve_rot_base(-120.0), 330.0);
        assert_eq!(curve_rot_deg(90.0, 5.0, 5.0, || panic!("no draw when r0 >= r1")), 90.0);
        assert_eq!(curve_rot_deg(350.0, 0.0, 40.0, || 0.5), 10.0);
        assert_eq!(curve_plant_words(360.0, 0x112233, 1.0, 2.0), (255 << 24 | 0x112233, 255 << 8 | 255));
        assert_eq!(curve_plant_words(-5.0, 0, 0.5, 1.0), (0, 127 << 8 | 127));
        assert_eq!(curve_plant_words(180.0, 0xff000000, 0.0, 9.0), (127 << 24, 255));
    }

    /// vegetation-complete R13: cell (cx, cz) spans [cx cell, (cx+1) cell) in x and z.
    #[test]
    fn r13_lattice_points_stay_inside_their_world_aligned_cell() {
        for (cx, cz) in [(0i64, 0i64), (-3, 7), (12, -1)] {
            for j in 0..POINTS {
                let (x, z) = lattice_point(cx, cz, j, 4.0);
                assert!((cx as f64 * 4.0..(cx + 1) as f64 * 4.0).contains(&x));
                assert!((cz as f64 * 4.0..(cz + 1) as f64 * 4.0).contains(&z));
            }
        }
    }
}
