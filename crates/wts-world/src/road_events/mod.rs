//! Random road events (accidents, roadworks, decals): data, rolls, candidates, road filter,
//! generation and expiry. Spec `road-events.md` (status INCOMPLETE: the 53 settled rules R1 to R55
//! are built here). Open items stay stubs: roadevt-A (console switch run), C (expiry on an item
//! that leaves and returns), D (live record compare), E (when items enter the simulation), F
//! (curvature unit of R38), G (map-sign removal result), H (map-file meaning of the item flag
//! bits), I (game state 6 and the special session mode), J (semaphore profile runtime and the
//! traffic AI's reaction to rule codes). Movers, trajectory tokens and detours live elsewhere.
//!
//! The module takes the map facts as inputs: it reads roads through [`filter::RoadItem`].

pub mod data;
pub mod filter;
pub mod generate;
pub mod roll;

pub use data::{Cutscene, Master, RoadEventDef, SequenceMode, SignSet};
pub use filter::{Candidates, Mode, Placement, RoadItem};
pub use roll::{slider_to_scale, Manager, Record, RollContext, RollOutcome};

/// A source of 32-bit random values (the manager's own generator, the seeded record generator).
pub trait Rng32 {
    fn next_u32(&mut self) -> u32;
}

/// The standard 32-bit Mersenne twister (MT19937) that drives every random choice of a generation
/// from the record's seed (R14).
#[derive(Clone)]
pub struct Mt19937 {
    state: [u32; 624],
    i: usize,
}

impl Mt19937 {
    pub fn new(seed: u32) -> Mt19937 {
        let mut state = [0u32; 624];
        state[0] = seed;
        for k in 1..624 {
            let p = state[k - 1];
            state[k] = 1_812_433_253u32.wrapping_mul(p ^ (p >> 30)).wrapping_add(k as u32);
        }
        Mt19937 { state, i: 624 }
    }

    fn twist(&mut self) {
        for k in 0..624 {
            let y = (self.state[k] & 0x8000_0000) | (self.state[(k + 1) % 624] & 0x7FFF_FFFF);
            let mut v = self.state[(k + 397) % 624] ^ (y >> 1);
            if y & 1 != 0 {
                v ^= 0x9908_B0DF;
            }
            self.state[k] = v;
        }
        self.i = 0;
    }
}

impl Rng32 for Mt19937 {
    fn next_u32(&mut self) -> u32 {
        if self.i >= 624 {
            self.twist();
        }
        let mut y = self.state[self.i];
        self.i += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^ (y >> 18)
    }
}

/// High 32 bits of (value x 4294967295): the seed of a record or a piece (R14, R52).
pub fn seed_from(v: u32) -> u32 {
    ((v as u64 * 4_294_967_295u64) >> 32) as u32
}

#[cfg(test)]
mod tests;
