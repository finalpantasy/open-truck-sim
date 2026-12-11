//! The economy's 32-bit generator and the three ways the job-offer spec turns one draw into a number
//! (economy-complete A 3). It is MT19937 (Matsumoto and Nishimura, 1998: initialization multiplier
//! 1812433253, standard tempering) with one difference: after the first, in-place twist every later
//! generation is built only from the previous one, so outputs 851 on differ from textbook MT19937.

const N: usize = 624;
const M: usize = 397;

#[derive(Clone)]
pub struct Mt {
    state: [u32; N],
    i: usize,
    /// The seeding twist is done: later generations read the old buffer only.
    later: bool,
}

impl Mt {
    pub fn new(seed: u32) -> Mt {
        let mut state = [0u32; N];
        state[0] = seed;
        for k in 1..N {
            let p = state[k - 1];
            state[k] = 1_812_433_253u32.wrapping_mul(p ^ (p >> 30)).wrapping_add(k as u32);
        }
        Mt { state, i: N, later: false }
    }

    fn twist(&mut self) {
        let old = self.later.then_some(self.state);
        self.later = true;
        for k in 0..N {
            let from = old.as_ref().unwrap_or(&self.state);
            let y = (from[k] & 0x8000_0000) | (from[(k + 1) % N] & 0x7FFF_FFFF);
            let mut v = from[(k + M) % N] ^ (y >> 1);
            if y & 1 != 0 {
                v ^= 0x9908_B0DF;
            }
            self.state[k] = v;
        }
        self.i = 0;
    }

    /// The next 32-bit output.
    pub fn next(&mut self) -> u32 {
        if self.i >= N {
            self.twist();
        }
        let mut y = self.state[self.i];
        self.i += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^ (y >> 18)
    }

    /// "Pick among n": `floor(r * n / 2^32)`.
    pub fn pick(&mut self, n: u32) -> u32 {
        pick(self.next(), n)
    }

    /// "Uniform 0..1": `(r >> 9) * 2^-23`, a 32-bit float in [0, 1).
    pub fn uniform(&mut self) -> f32 {
        uniform(self.next())
    }

    /// "Minutes between a and b": `a + floor((b - a) * r / 2^32)`.
    pub fn between(&mut self, a: u32, b: u32) -> u32 {
        a + pick(self.next(), b - a)
    }
}

pub fn pick(r: u32, n: u32) -> u32 {
    ((u64::from(r) * u64::from(n)) >> 32) as u32
}

pub fn uniform(r: u32) -> f32 {
    (r >> 9) as f32 * (1.0 / 8_388_608.0)
}

/// firstjob-complete C-71: the economy's float in [a, b): `(r >> 9) * 2^-23 * (b - a) + a`.
pub fn float_between(r: u32, a: f32, b: f32) -> f32 {
    uniform(r) * (b - a) + a
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3 step 3 and correction C9: outputs 0 to 850 are textbook MT19937 (first draw of seed 5489 is
    /// 3499211612), output 851 is the first that differs.
    #[test]
    fn a3_the_generator_leaves_textbook_mt19937_at_output_851() {
        let mut book = [0u32; N];
        book[0] = 5489;
        for k in 1..N {
            book[k] = 1_812_433_253u32.wrapping_mul(book[k - 1] ^ (book[k - 1] >> 30)).wrapping_add(k as u32);
        }
        let mut textbook = Vec::new();
        for _ in 0..2 {
            for k in 0..N {
                let y = (book[k] & 0x8000_0000) | (book[(k + 1) % N] & 0x7FFF_FFFF);
                book[k] = book[(k + M) % N] ^ (y >> 1) ^ if y & 1 != 0 { 0x9908_B0DF } else { 0 };
            }
            textbook.extend(book.iter().map(|&s| {
                let mut y = s ^ (s >> 11);
                y ^= (y << 7) & 0x9D2C_5680;
                y ^= (y << 15) & 0xEFC6_0000;
                y ^ (y >> 18)
            }));
        }
        let mut m = Mt::new(5489);
        let ours: Vec<u32> = (0..textbook.len()).map(|_| m.next()).collect();
        assert_eq!(ours[0], 3_499_211_612);
        assert_eq!(ours[..851], textbook[..851]);
        assert_ne!(ours[851], textbook[851]);
    }

    #[test]
    fn conversions() {
        assert_eq!(pick(0, 7), 0);
        assert_eq!(pick(u32::MAX, 7), 6);
        assert_eq!(pick(0x8000_0000, 1620), 810);
        assert_eq!(uniform(0), 0.0);
        assert!(uniform(u32::MAX) < 1.0);
        assert_eq!(uniform(0x8000_0000), 0.5);
    }
}

#[cfg(test)]
mod float_tests {
    use super::*;

    #[test]
    fn c_71_float_between_stays_in_a_b_half_open() {
        // firstjob-complete C-71
        assert_eq!(float_between(0, 2.0, 6.0), 2.0);
        assert_eq!(float_between(0x8000_0000, 2.0, 6.0), 4.0);
        assert!(float_between(u32::MAX, 2.0, 6.0) < 6.0);
    }
}
