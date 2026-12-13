//! The environment's random source for the per-keyframe sky entry draws (spec render-frame.md RA4-ENTRY, FHb, FHd).
//!
//! Stock draws from one Mersenne Twister (MT19937) owned by the environment, seeded once at construction from the first 32-bit
//! word of the SHA-1 of the wall-clock seconds, and reads each draw as `(rand32 >> 9) x 2^-23`. Both algorithms are the public
//! ones (Matsumoto and Nishimura 1998; FIPS 180-4), written here from those definitions. Launches therefore differ; a test or shot
//! passes a fixed seed instead ([`SkyMt::from_seed`]).

use crate::daylight::SkyRng;

const N: usize = 624;
const M: usize = 397;

/// MT19937 (the reference `init_genrand` seeding and tempering).
#[derive(Debug, Clone)]
pub struct Mt19937 {
    state: Box<[u32; N]>,
    index: usize,
}

impl Mt19937 {
    pub fn new(seed: u32) -> Self {
        let mut state = Box::new([0u32; N]);
        state[0] = seed;
        for i in 1..N {
            state[i] = 1_812_433_253u32.wrapping_mul(state[i - 1] ^ (state[i - 1] >> 30)).wrapping_add(i as u32);
        }
        Self { state, index: N }
    }

    fn twist(&mut self) {
        for i in 0..N {
            let y = (self.state[i] & 0x8000_0000) | (self.state[(i + 1) % N] & 0x7fff_ffff);
            let mut v = self.state[(i + M) % N] ^ (y >> 1);
            if y & 1 != 0 {
                v ^= 0x9908_b0df;
            }
            self.state[i] = v;
        }
        self.index = 0;
    }

    pub fn next_u32(&mut self) -> u32 {
        if self.index >= N {
            self.twist();
        }
        let mut y = self.state[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }
}

/// SHA-1 of `data` (FIPS 180-4).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, b) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (hv, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *hv = hv.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (o, v) in out.chunks_exact_mut(4).zip(h) {
        o.copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// The seed stock derives: the first 32-bit word (big-endian) of the SHA-1 of the wall-clock seconds (8 bytes, little-endian; the
/// byte layout of the hashed value is not read, and any seed is faithful since launches are not reproducible).
pub fn seed_from_seconds(unix_seconds: u64) -> u32 {
    let d = sha1(&unix_seconds.to_le_bytes());
    u32::from_be_bytes([d[0], d[1], d[2], d[3]])
}

/// The environment's entry-draw generator.
#[derive(Debug, Clone)]
pub struct SkyMt(pub Mt19937);

impl SkyMt {
    /// Seeded from the wall clock as stock is.
    pub fn from_clock() -> Self {
        let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        Self::from_seed(seed_from_seconds(s))
    }

    /// A fixed seed, for tests and shots (`OTS_SKY_MT_SEED` in the app).
    pub fn from_seed(seed: u32) -> Self {
        Self(Mt19937::new(seed))
    }
}

impl SkyRng for SkyMt {
    fn pick(&mut self, _kf: usize, weights: &[u32], count: usize) -> Option<usize> {
        wts_world::weather::pick_sky_entry(weights, count, self.0.next_u32())
    }
    fn uniform(&mut self) -> f32 {
        (self.0.next_u32() >> 9) as f32 * (1.0 / 8_388_608.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FIPS 180-4 / RFC 3174 vectors.
    #[test]
    fn sha1_known_vectors() {
        let hex = |d: [u8; 20]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
    }

    /// The reference generator seeded with 5489: first output 3499211612, 10000th output 4123659995 (the C++ standard's check value).
    #[test]
    fn mt19937_reference_values() {
        let mut m = Mt19937::new(5489);
        assert_eq!(m.next_u32(), 3_499_211_612);
        let mut m = Mt19937::new(5489);
        let mut last = 0;
        for _ in 0..10_000 {
            last = m.next_u32();
        }
        assert_eq!(last, 4_123_659_995);
    }
}
