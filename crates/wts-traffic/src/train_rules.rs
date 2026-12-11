//! Train and road spawn rules that are pure arithmetic: the composition random generator, the rule table by time of
//! day, the live count limit, one chain group draw and the spawn timer. Source: `A:/dev/wts-re/specs/train-spawning.md`
//! (TR-RNG1, TR-RNG2, TR-RNG3, TR-TAB, TR-LIM, TR-GRP, section 7 timer) [code, oracle tables].

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The composition generator: two buffers of 624 words, a buffer select and an index (TR-RNG1, TR-RNG2). This is the
/// stock variant, not textbook MT19937 from output 851 on.
#[derive(Clone)]
pub struct CompRng {
    pub buf: [[u32; 624]; 2],
    pub sel: usize,
    pub idx: usize,
}

fn twist(a: u32, b: u32) -> u32 {
    (((a & 0x8000_0000) | (b & 0x7fff_ffff)) >> 1) ^ if b & 1 != 0 { 0x9908_b0df } else { 0 }
}

impl CompRng {
    /// TR-RNG1: textbook initialisation of buffer 0 from `seed`, one textbook in-place twist; select 0, index 0.
    pub fn seeded(seed: u32) -> CompRng {
        let mut b = [0u32; 624];
        b[0] = seed;
        for i in 1..624 {
            b[i] = 1812433253u32.wrapping_mul(b[i - 1] ^ (b[i - 1] >> 30)).wrapping_add(i as u32);
        }
        for k in 0..624 {
            b[k] = b[(k + 397) % 624] ^ twist(b[k], b[(k + 1) % 624]);
        }
        CompRng { buf: [b, [0; 624]], sel: 0, idx: 0 }
    }

    /// TR-RNG2: tempered output of the current word; the same index of the other buffer gets
    /// `x[i+397] xor twist(x[i], x[i+1])` read from the current buffer; index + 1, buffers swap at 624.
    pub fn next(&mut self) -> u32 {
        let (c, i) = (self.sel, self.idx);
        let cur = self.buf[c];
        let mut y = cur[i];
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        self.buf[1 - c][i] = cur[(i + 397) % 624] ^ twist(cur[i], cur[(i + 1) % 624]);
        self.idx += 1;
        if self.idx == 624 {
            self.sel = 1 - self.sel;
            self.idx = 0;
        }
        y
    }
}

/// TR-RNG3: an index or count from a 32-bit draw `r` over `n` choices is the multiply-high, never a modulo.
pub fn pick(r: u32, n: u32) -> u32 {
    ((r as u64 * n as u64) >> 32) as u32
}

/// TR-TAB: `(frequency, limit)` of a rule table of `(hour, frequency, limit)` triples at game minute `minute`; no triples: 0, 0.
pub fn rule_table(triples: &[(f32, f32, f32)], minute: u32) -> (f32, f32) {
    let hour = (minute % 1440) as f32 / 60.0;
    for (i, a) in triples.iter().enumerate() {
        let b = triples[(i + 1) % triples.len()];
        let start = a.0;
        let mut end = b.0;
        if end <= start {
            end += 24.0;
        }
        let h = if hour < start { hour + 24.0 } else { hour };
        if h <= end {
            let t = (h - start) / (end - start);
            return (lerp(a.1, b.1, t), lerp(a.2, b.2, t));
        }
    }
    (0.0, 0.0)
}

/// TR-LIM: `min(G', trunc(max(1, min(D, cap)) x L(t)))` with `cap` 0 meaning none and `G'` = `global` times the crash-calm
/// scale when that is below 1 (truncated).
pub fn count_limit(limit_t: f32, global: u32, calm: f32, density: f32, cap: f32) -> u32 {
    let g = if calm < 1.0 { (global as f32 * calm) as u32 } else { global };
    let d = if cap > 0.0 { density.min(cap) } else { density };
    g.min((d.max(1.0) * limit_t) as u32)
}

/// TR-GRP: car count of one group from the draw `r`: `min` when `min >= max`, else `min + floor(r (max - min + 1) / 2^32)`.
pub fn group_count(min: u32, max: u32, r: u32) -> u32 {
    if min >= max { min } else { min + pick(r, max - min + 1) }
}

/// TR-GRP: the look of a chain. A group marked for a random look keeps `current` when one is already set, else draws
/// from `looks` (TR-RNG3); an empty list or an unmarked group leaves `current`.
pub fn group_look(marked: bool, looks: &[u32], current: Option<u32>, r: u32) -> Option<u32> {
    if !marked || current.is_some() || looks.is_empty() {
        return current;
    }
    Some(looks[pick(r, looks.len() as u32) as usize])
}

/// Section 7 spawn timer, one call. `r` is a 15-bit draw, `cap` the rule's density cap (0 or less: none). Skipped when the
/// live count `cnt` is not below `lim`; a timer above 0 is only reduced; a denominator of 0 or less sets 0.
pub fn spawn_timer(timer: f32, dt: f32, r: u32, f: f32, m: f32, density: f32, cap: f32, k: f32, p_lo: f32, p_hi: f32, cnt: u32, lim: u32) -> f32 {
    if cnt >= lim {
        return timer;
    }
    let mut t = timer;
    if t <= 0.0 {
        let d = if cap > 0.0 { density.min(cap) } else { density };
        let den = f * m * d * k;
        if den <= 0.0 {
            return 0.0;
        }
        t += lerp(p_lo, p_hi, r as f32 * 3.051851e-5) / den;
    }
    t - dt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_outputs_are_textbook_mt19937_seed_5489() {
        let mut g = CompRng::seeded(5489);
        // The seeding twist already ran, so the first outputs are the textbook ones.
        assert_eq!(g.next(), 3499211612);
        assert_eq!(g.next(), 581869302);
    }
}
