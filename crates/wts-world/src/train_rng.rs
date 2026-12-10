//! Train consist randomness and rule tables, from `train-spawning.md` (TR-RNG1..4, TR-GRP, TR-TAB, TR-LIM).
//! Pure functions; the oracle tables under `tests/data/train-*.tsv` run every row (`tests/train_oracle.rs`).

const N: usize = 624;

/// The composition generator: two buffers of 624 words, a buffer select and an index (TR-RNG1, TR-RNG2).
/// It is textbook MT19937 for the first 624 draws and differs afterwards, so no library generator fits.
#[derive(Clone)]
pub struct ConsistGen {
    pub buf: [[u32; N]; 2],
    pub sel: usize,
    pub idx: usize,
}

fn twist(a: u32, b: u32) -> u32 {
    let y = (a & 0x8000_0000) | (b & 0x7fff_ffff);
    (y >> 1) ^ if y & 1 != 0 { 0x9908_b0df } else { 0 }
}

impl ConsistGen {
    /// TR-RNG1: textbook initialisation of buffer 0, then one textbook in-place twist over it; select 0, index 0.
    pub fn seed(s: u32) -> Self {
        let mut x = [0u32; N];
        x[0] = s;
        for i in 1..N {
            x[i] = 1_812_433_253u32.wrapping_mul(x[i - 1] ^ (x[i - 1] >> 30)).wrapping_add(i as u32);
        }
        for i in 0..N {
            x[i] = x[(i + 397) % N] ^ twist(x[i], x[(i + 1) % N]);
        }
        Self { buf: [x, [0; N]], sel: 0, idx: 0 }
    }

    /// TR-RNG2: temper the current word, refill the same index of the other buffer from the current one.
    pub fn next(&mut self) -> u32 {
        let cur = self.buf[self.sel];
        let i = self.idx;
        let mut y = cur[i];
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        self.buf[self.sel ^ 1][i] = cur[(i + 397) % N] ^ twist(cur[i], cur[(i + 1) % N]);
        self.idx += 1;
        if self.idx == N {
            self.sel ^= 1;
            self.idx = 0;
        }
        y
    }
}

/// TR-RNG3: an index or count below `n` from a draw `r`, always multiply-high, never a modulo.
pub fn pick(r: u32, n: usize) -> usize {
    ((r as u64 * n as u64) >> 32) as usize
}

/// TR-RNG4: the seed derived from a draw: `floor(r x 0xffffffff / 2^32)`.
pub fn derived_seed(r: u32) -> u32 {
    ((r as u64 * 0xffff_ffff) >> 32) as u32
}

/// TR-RNG4: the two generators of one spawn attempt. `a` picks the locomotive storage and the chain; `b`
/// (seeded by one draw of `a`) picks every car design, group count and look.
pub struct ConsistRng {
    pub a: ConsistGen,
    pub b: ConsistGen,
}

impl ConsistRng {
    /// `r` is the traffic manager's draw for this attempt (stock seeds that manager from a clock; we pass a hash).
    pub fn new(r: u32) -> Self {
        let mut a = ConsistGen::seed(derived_seed(r));
        let u = a.next();
        let b = ConsistGen::seed(derived_seed(u));
        Self { a, b }
    }
}

/// TR-GRP: cars of a chain group. `min >= max` gives `min` without a draw (max below min is raised to min).
pub fn group_count(min: usize, max: usize, r: u32) -> usize {
    if min >= max {
        return min;
    }
    min + pick(r, max - min + 1)
}

/// TR-GRP: the look of a consist. A look already set is reused; a design not marked, or an empty look list,
/// sets none. Otherwise one draw picks from the list, and the caller keeps the result for the whole consist.
/// Returns the new look index (`None` = no look) and whether a draw was consumed.
pub fn consist_look(marked: bool, looks: usize, current: Option<usize>, r: impl FnOnce() -> u32) -> (Option<usize>, bool) {
    if current.is_some() {
        return (current, false);
    }
    if !marked || looks == 0 {
        return (None, false);
    }
    (Some(pick(r(), looks)), true)
}

/// TR-TAB: rule table value at game minute `m`; `triples` are (hour, frequency, limit), `col` 1 frequency, 2 limit.
pub fn table_value(triples: &[(f64, f64, f64)], m: i64, col: usize) -> f64 {
    let pickv = |t: &(f64, f64, f64)| if col == 1 { t.1 } else { t.2 };
    match triples.len() {
        0 => return 0.0,
        1 => return pickv(&triples[0]),
        _ => {}
    }
    let hour = m.rem_euclid(1440) as f64 / 60.0;
    for (i, t) in triples.iter().enumerate() {
        let nx = &triples[(i + 1) % triples.len()];
        let (hs, mut he) = (t.0, nx.0);
        if he <= hs {
            he += 24.0;
        }
        let mut h = hour;
        if h < hs {
            h += 24.0;
        }
        if he >= h {
            let f = (h - hs) / (he - hs);
            return pickv(t) + (pickv(nx) - pickv(t)) * f;
        }
    }
    pickv(&triples[0])
}

/// TR-LIM: live count limit per vehicle type: `min(G', trunc(max(1, min(D, cap)) x L))`, cap 0 meaning none,
/// G' the global spawn count times the crash-calm scale when that is below 1 (truncated).
pub fn count_limit(l: f64, global: i64, calm: f64, density: f64, cap: f64) -> i64 {
    let g = if calm < 1.0 { (global as f64 * calm).trunc() as i64 } else { global };
    let d = if cap > 0.0 { density.min(cap) } else { density };
    g.min((d.max(1.0) * l).trunc() as i64)
}
