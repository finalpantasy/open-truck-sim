//! Shared types for the research-based traffic model: random numbers, vehicle classes, the
//! struct-of-arrays fleet and the per-lane sorted position index.
//!
//! Units: SI everywhere (m, s, m/s, m/s², kg, W). Reports convert to US units at the edge.
//! Nothing here allocates after `Fleet::with_capacity` / `LaneIndex::new`.

/// Index of a vehicle slot in the [`Fleet`].
pub type VehId = u32;
/// Index of a lane in the road graph ([`crate::road::Road::lanes`]).
pub type LaneId = u32;
/// Marker for "no vehicle" / "no lane" in packed columns.
pub const NONE: u32 = u32::MAX;

/// Deterministic generator (SplitMix64 seeding a xoshiro128++ core is overkill here; SplitMix64 alone
/// passes BigCrush for this use). Same seed, same run: every scenario is reproducible.
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed ^ 0x9E37_79B9_7F4A_7C15 }
    }
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 * (1.0 / (1u64 << 24) as f32)
    }
    /// Uniform in [lo, hi).
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
    /// Standard normal (Box-Muller, one value per call).
    pub fn normal(&mut self) -> f32 {
        let u1 = (self.f32()).max(1e-7);
        let u2 = self.f32();
        (-2.0 * u1.ln()).sqrt() * (std::f32::consts::TAU * u2).cos()
    }
    /// Lognormal with the given median and log-space sigma.
    pub fn lognormal(&mut self, median: f32, sigma: f32) -> f32 {
        median * (sigma * self.normal()).exp()
    }
    pub fn chance(&mut self, p: f32) -> bool {
        self.f32() < p
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum VehClass {
    #[default]
    Car,
    Truck,
}

impl VehClass {
    /// Emergency deceleration clamp (m/s²). Stock uses the same class limits (T 5.2), the plan keeps them
    /// as the physical bound only.
    pub fn emergency_decel(self) -> f32 {
        match self {
            VehClass::Car => 9.0,
            VehClass::Truck => 7.0,
        }
    }
}

/// Turn-signal state of a vehicle.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(i8)]
pub enum Signal {
    Left = -1,
    #[default]
    Off = 0,
    Right = 1,
}

/// Bit flags in [`Fleet::flags`].
pub mod flag {
    pub const ALIVE: u8 = 1;
    /// The player's truck: AI models read it, never write its kinematics.
    pub const PLAYER: u8 = 1 << 1;
    /// Seen by the camera this frame (recover.rs, lod.rs).
    pub const SEEN: u8 = 1 << 2;
    /// Crashed (AI-AI contact) and waiting to clear.
    pub const CRASHED: u8 = 1 << 3;
    /// Mid lane change (lateral move in progress).
    pub const CHANGING: u8 = 1 << 4;
    /// Stopped at a stop line / yield line and waiting for a gap or its turn.
    pub const WAITING: u8 = 1 << 5;
}

/// Per-driver parameters, drawn once at spawn by `driver::sample`. Kept as one row per vehicle (cold data:
/// read together, written once); the hot kinematics live in the [`Fleet`] columns.
#[derive(Clone, Copy, Debug, Default)]
pub struct DriverParams {
    /// Latent aggressiveness z (standard normal); every other field is a function of it plus noise.
    pub latent: f32,
    /// Desired speed / speed limit.
    pub v0_factor: f32,
    /// Governed (limiter) top speed in m/s, f32::INFINITY = none. Trucks vary by fleet (no US federal
    /// limiter rule since 2025); sim uses min(v0_factor x limit, governed).
    pub governed: f32,
    /// Desired time headway T (s).
    pub t_headway: f32,
    /// Jam distance s0 (m).
    pub s0: f32,
    /// Maximum acceleration a (m/s²), before the truck power cap.
    pub a_max: f32,
    /// Comfortable deceleration b (m/s², positive).
    pub b_comf: f32,
    /// MOBIL politeness p (0 to 0.5).
    pub politeness: f32,
    /// MOBIL switching threshold (m/s²).
    pub lc_threshold: f32,
    /// Brake reaction time for an expected event (s); unexpected/surprise scale from it.
    pub reaction: f32,
    /// Multiplier on HCM critical gaps and follow-up headways (cautious > 1 > aggressive).
    pub gap_mult: f32,
    /// Yellow light: time to the stop line (s) at which this driver stops half the time.
    pub yellow_t50: f32,
    /// Yellow light: logistic slope (1/s).
    pub yellow_slope: f32,
    /// Rare red-light runner (about 0.1 % of drivers).
    pub red_runner: bool,
}

/// Struct-of-arrays vehicle pool. Slot i is one vehicle; dead slots have `flags & ALIVE == 0` and are
/// reused by `spawn`. Capacity is fixed at construction: no allocation inside a step.
#[derive(Clone, Debug, Default)]
pub struct Fleet {
    pub lane: Vec<LaneId>,
    /// Distance along the lane centre from its start (m), front bumper.
    pub s: Vec<f32>,
    /// Speed (m/s).
    pub v: Vec<f32>,
    /// Acceleration applied in the last step (m/s²).
    pub a: Vec<f32>,
    /// Vehicle length (m), front to rear bumper.
    pub length: Vec<f32>,
    pub class: Vec<VehClass>,
    /// Mass (kg) and engine power (W) for the power-limited acceleration (trucks; cars too, loosely).
    pub mass: Vec<f32>,
    pub power: Vec<f32>,
    pub flags: Vec<u8>,
    pub signal: Vec<Signal>,
    /// Seconds the current signal has been on.
    pub signal_t: Vec<f32>,
    /// Seconds since the last completed lane change (MOBIL hysteresis).
    pub since_lc: Vec<f32>,
    /// Target lane of a lane change in progress or signalled, NONE if none.
    pub target_lane: Vec<LaneId>,
    /// Seconds with v below the stuck speed while wanting to move (recover.rs).
    pub stuck_t: Vec<f32>,
    /// Seconds waited at a stop/yield line (gap acceptance shrinks with it).
    pub wait_t: Vec<f32>,
    /// Remaining reaction delay before a new braking demand takes effect (s).
    pub react_left: Vec<f32>,
    /// Route: the lane to take at the end of the current lane when there is a choice, NONE = default `next`.
    pub route_next: Vec<LaneId>,
    pub driver: Vec<DriverParams>,
    /// Number of slots in use at the high-water mark (slots >= this are never alive).
    pub high: usize,
}

/// Values for a new vehicle.
#[derive(Clone, Copy, Debug)]
pub struct Spawn {
    pub lane: LaneId,
    pub s: f32,
    pub v: f32,
    pub class: VehClass,
    pub length: f32,
    pub mass: f32,
    pub power: f32,
    pub driver: DriverParams,
    pub player: bool,
}

impl Fleet {
    pub fn with_capacity(n: usize) -> Self {
        Self {
            lane: vec![NONE; n],
            s: vec![0.0; n],
            v: vec![0.0; n],
            a: vec![0.0; n],
            length: vec![0.0; n],
            class: vec![VehClass::Car; n],
            mass: vec![0.0; n],
            power: vec![0.0; n],
            flags: vec![0; n],
            signal: vec![Signal::Off; n],
            signal_t: vec![0.0; n],
            since_lc: vec![0.0; n],
            target_lane: vec![NONE; n],
            stuck_t: vec![0.0; n],
            wait_t: vec![0.0; n],
            react_left: vec![0.0; n],
            route_next: vec![NONE; n],
            driver: vec![DriverParams::default(); n],
            high: 0,
        }
    }
    pub fn capacity(&self) -> usize {
        self.s.len()
    }
    #[inline]
    pub fn alive(&self, i: usize) -> bool {
        self.flags[i] & flag::ALIVE != 0
    }
    pub fn count_alive(&self) -> usize {
        (0..self.high).filter(|&i| self.alive(i)).count()
    }
    /// Put a vehicle in the first free slot; None when the pool is full.
    pub fn spawn(&mut self, sp: Spawn) -> Option<VehId> {
        let i = (0..self.capacity()).find(|&i| !self.alive(i))?;
        self.lane[i] = sp.lane;
        self.s[i] = sp.s;
        self.v[i] = sp.v;
        self.a[i] = 0.0;
        self.length[i] = sp.length;
        self.class[i] = sp.class;
        self.mass[i] = sp.mass;
        self.power[i] = sp.power;
        self.flags[i] = flag::ALIVE | if sp.player { flag::PLAYER } else { 0 };
        self.signal[i] = Signal::Off;
        self.signal_t[i] = 0.0;
        self.since_lc[i] = 1e3;
        self.target_lane[i] = NONE;
        self.stuck_t[i] = 0.0;
        self.wait_t[i] = 0.0;
        self.react_left[i] = 0.0;
        self.route_next[i] = NONE;
        self.driver[i] = sp.driver;
        self.high = self.high.max(i + 1);
        Some(i as VehId)
    }
    pub fn despawn(&mut self, id: VehId) {
        let i = id as usize;
        self.flags[i] = 0;
        self.lane[i] = NONE;
    }
}

/// Typical vehicle bodies (m, kg, W). Truck: 53 ft trailer rig, 80 000 lb gross at 400 kW; the
/// 200 lb/hp design truck of the plan (§3.1) is `TRUCK_DESIGN_POWER` at the same mass.
pub const CAR_LENGTH: f32 = 4.8;
pub const CAR_MASS: f32 = 1600.0;
pub const CAR_POWER: f32 = 120_000.0;
pub const TRUCK_LENGTH: f32 = 21.0;
pub const TRUCK_MASS: f32 = 36_287.0;
pub const TRUCK_POWER: f32 = 336_000.0;
/// 80 000 lb / 200 lb/hp = 400 hp = 298 kW.
pub const TRUCK_DESIGN_POWER: f32 = 298_000.0;

/// Per-lane order of vehicles by `s` (ascending), rebuilt incrementally each step. Storage is one flat
/// array of capacity = fleet capacity, partitioned by lane with start offsets; no allocation after `new`.
#[derive(Clone, Debug, Default)]
pub struct LaneIndex {
    /// Vehicle ids grouped by lane, each group sorted by s ascending.
    pub order: Vec<VehId>,
    /// order[start[l]..start[l+1]] are the vehicles on lane l.
    pub start: Vec<u32>,
    count: Vec<u32>,
}

impl LaneIndex {
    pub fn new(lanes: usize, vehicles: usize) -> Self {
        Self { order: vec![NONE; vehicles], start: vec![0; lanes + 1], count: vec![0; lanes] }
    }
    /// Counting sort by lane, then insertion sort inside each lane (nearly sorted from the last step, so
    /// close to linear).
    pub fn rebuild(&mut self, f: &Fleet) {
        self.count.iter_mut().for_each(|c| *c = 0);
        for i in 0..f.high {
            if f.alive(i) {
                self.count[f.lane[i] as usize] += 1;
            }
        }
        let mut acc = 0u32;
        for l in 0..self.count.len() {
            self.start[l] = acc;
            acc += self.count[l];
            self.count[l] = self.start[l];
        }
        self.start[self.count.len()] = acc;
        for i in 0..f.high {
            if f.alive(i) {
                let l = f.lane[i] as usize;
                self.order[self.count[l] as usize] = i as VehId;
                self.count[l] += 1;
            }
        }
        for l in 0..self.count.len() {
            let g = &mut self.order[self.start[l] as usize..self.start[l + 1] as usize];
            for k in 1..g.len() {
                let mut j = k;
                while j > 0 && f.s[g[j - 1] as usize] > f.s[g[j] as usize] {
                    g.swap(j - 1, j);
                    j -= 1;
                }
            }
        }
    }
    pub fn on_lane(&self, l: LaneId) -> &[VehId] {
        &self.order[self.start[l as usize] as usize..self.start[l as usize + 1] as usize]
    }
    /// First vehicle on lane `l` with s > `s` (the leader of a point), if any.
    pub fn ahead_of(&self, f: &Fleet, l: LaneId, s: f32) -> Option<VehId> {
        let g = self.on_lane(l);
        let k = g.partition_point(|&id| f.s[id as usize] <= s);
        g.get(k).copied()
    }
    /// Last vehicle on lane `l` with s <= `s` (the follower of a point), if any.
    pub fn behind_of(&self, f: &Fleet, l: LaneId, s: f32) -> Option<VehId> {
        let g = self.on_lane(l);
        let k = g.partition_point(|&id| f.s[id as usize] <= s);
        if k == 0 { None } else { Some(g[k - 1]) }
    }
}

/// A neighbour seen by a model: bumper-to-bumper gap (m), its speed and acceleration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Neighbor {
    pub id: VehId,
    pub gap: f32,
    pub v: f32,
    pub a: f32,
    pub class: VehClass,
    pub length: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp(lane: LaneId, s: f32) -> Spawn {
        Spawn {
            lane,
            s,
            v: 20.0,
            class: VehClass::Car,
            length: CAR_LENGTH,
            mass: CAR_MASS,
            power: CAR_POWER,
            driver: DriverParams::default(),
            player: false,
        }
    }

    #[test]
    fn rng_is_deterministic_and_normal_has_unit_spread() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        assert_eq!(a.next_u64(), b.next_u64());
        let n = 20_000;
        let (mut m, mut m2) = (0.0f64, 0.0f64);
        for _ in 0..n {
            let x = a.normal() as f64;
            m += x;
            m2 += x * x;
        }
        let mean = m / n as f64;
        let var = m2 / n as f64 - mean * mean;
        assert!(mean.abs() < 0.03, "{mean}");
        assert!((var - 1.0).abs() < 0.05, "{var}");
    }

    #[test]
    fn lane_index_orders_and_finds_neighbours() {
        let mut f = Fleet::with_capacity(8);
        for (l, s) in [(0, 50.0), (1, 10.0), (0, 10.0), (0, 30.0)] {
            f.spawn(sp(l, s)).unwrap();
        }
        let mut ix = LaneIndex::new(2, 8);
        ix.rebuild(&f);
        let on0: Vec<f32> = ix.on_lane(0).iter().map(|&i| f.s[i as usize]).collect();
        assert_eq!(on0, vec![10.0, 30.0, 50.0]);
        assert_eq!(ix.ahead_of(&f, 0, 30.0).map(|i| f.s[i as usize]), Some(50.0));
        assert_eq!(ix.behind_of(&f, 0, 29.0).map(|i| f.s[i as usize]), Some(10.0));
        assert_eq!(ix.ahead_of(&f, 0, 50.0), None);
        f.despawn(0);
        ix.rebuild(&f);
        assert_eq!(ix.on_lane(0).len(), 2);
    }
}
