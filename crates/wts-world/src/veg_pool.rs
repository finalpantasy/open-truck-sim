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

/// The game's 32-bit generator: MT19937 with a different twist after the first.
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
}
