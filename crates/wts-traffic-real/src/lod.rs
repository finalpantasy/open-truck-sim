//! Density tiers (plan §3.9): full model within about 500 m, a single-lane simplified model to about 2 km,
//! and a queue model per 100 m segment beyond (SUMO mesoscopic style: Eissfeldt 2004, one queue per edge
//! segment, speed from density, outflow limited by a capacity headway). Vehicles move between tiers with
//! positions and speeds drawn to match the segment's density, so nothing pops in.

use crate::core::Rng;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    Full,
    Simple,
    Meso,
}

pub const FULL_M: f32 = 500.0;
pub const SIMPLE_M: f32 = 2000.0;
/// Hysteresis band (m) so a vehicle at a boundary does not flip tiers every frame.
pub const HYST_M: f32 = 50.0;

/// Tunables of this model (data, mod-overridable through `params.rs`).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LodParams {
    /// Full-model radius (m); design choice (plan §3.9).
    pub full_m: f32,
    /// Simplified-model radius (m); design choice (plan §3.9).
    pub simple_m: f32,
    /// Hysteresis half-band (m) around each boundary.
    pub hyst_m: f32,
    /// Meso segment length (m); SUMO meso default segment length is 98 m (Eissfeldt 2004; SUMO docs).
    pub segment_len: f32,
    /// Jam spacing per lane (m) = vehicle length 5.5 + IDM s0 2.0 (Treiber, Hennecke, Helbing 2000).
    pub jam_spacing: f32,
    /// Capacity headway per lane (s). 2.0 s = 1800 veh/h/lane, inside HCM 7th ed. freeway basic-segment
    /// capacity of up to 2400 pc/h/ln and below the IDM equilibrium maximum, so the queue model never
    /// out-flows the full model.
    pub capacity_headway: f32,
    /// IDM equilibrium time headway T (s), Treiber, Hennecke, Helbing 2000 (typical car 1.5 s).
    pub idm_t: f32,
    /// IDM minimum gap s0 (m), same source (2 m).
    pub idm_s0: f32,
    /// IDM acceleration exponent delta, same source (4).
    pub idm_delta: f32,
    /// Crawl speed (m/s) used for exit times in a jam so a queue head never waits forever.
    pub min_speed: f32,
    /// Fraction of the slack (spacing - jam spacing) used as position noise range when materialising.
    pub pos_noise: f32,
    /// Relative speed noise (sigma) when materialising; design choice, small (a few percent).
    pub speed_noise: f32,
}

impl Default for LodParams {
    fn default() -> Self {
        Self {
            full_m: FULL_M,
            simple_m: SIMPLE_M,
            hyst_m: HYST_M,
            segment_len: 100.0,
            jam_spacing: 7.5,
            capacity_headway: 2.0,
            idm_t: 1.5,
            idm_s0: 2.0,
            idm_delta: 4.0,
            min_speed: 1.0,
            pos_noise: 0.5,
            speed_noise: 0.05,
        }
    }
}

/// Tier for a vehicle at distance `d` from the player, given its current tier. A vehicle changes tier only
/// after passing the boundary by `hyst_m`, so oscillating around a boundary does not flip it.
pub fn tier(cfg: &LodParams, d: f32, current: Tier) -> Tier {
    let (f, s, h) = (cfg.full_m, cfg.simple_m, cfg.hyst_m);
    match current {
        Tier::Full => {
            if d <= f + h {
                Tier::Full
            } else if d > s + h {
                Tier::Meso
            } else {
                Tier::Simple
            }
        }
        Tier::Simple => {
            if d < f - h {
                Tier::Full
            } else if d > s + h {
                Tier::Meso
            } else {
                Tier::Simple
            }
        }
        Tier::Meso => {
            if d >= s - h {
                Tier::Meso
            } else if d < f - h {
                Tier::Full
            } else {
                Tier::Simple
            }
        }
    }
}

/// IDM equilibrium speed for a per-lane spacing (front bumper to front bumper, m): solve
/// s_e(v) = (s0 + v T) / sqrt(1 - (v/v0)^delta) = spacing - length for v by bisection (s_e is increasing
/// in v). 0 at or below the jam gap, `v0` when the gap is unbounded. Fixed 28 iterations, no allocation.
fn equilibrium_speed(cfg: &LodParams, spacing: f32, v0: f32) -> f32 {
    let gap = spacing - (cfg.jam_spacing - cfg.idm_s0);
    if gap <= cfg.idm_s0 || v0 <= 0.0 {
        return 0.0;
    }
    let (mut lo, mut hi) = (0.0f32, v0);
    for _ in 0..28 {
        let mid = 0.5 * (lo + hi);
        let r = (mid / v0).powf(cfg.idm_delta);
        let se = if r >= 1.0 { f32::INFINITY } else { (cfg.idm_s0 + mid * cfg.idm_t) / (1.0 - r).sqrt() };
        if se > gap {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    lo
}

/// One mesoscopic segment: a queue of vehicles with exit times (fixed capacity ring buffer).
#[derive(Clone, Debug)]
pub struct MesoSegment {
    pub length: f32,
    pub lanes: u8,
    pub v_free: f32,
    /// Vehicles currently in the segment.
    pub count: u32,
    /// Earliest time each queued vehicle may leave (ring buffer).
    pub exit_t: Vec<f32>,
    pub head: usize,
    /// Time the last vehicle left (capacity headway).
    pub last_out: f32,
    /// Parameters used by this segment (defaults unless replaced).
    pub cfg: LodParams,
}

impl MesoSegment {
    pub fn new(length: f32, lanes: u8, v_free: f32, cap: usize) -> Self {
        Self {
            length,
            lanes,
            v_free,
            count: 0,
            exit_t: vec![0.0; cap],
            head: 0,
            last_out: f32::MIN,
            cfg: LodParams::default(),
        }
    }
    /// Density (veh/km/lane).
    pub fn density(&self) -> f32 {
        self.count as f32 / (self.length / 1000.0) / self.lanes.max(1) as f32
    }
    /// Jam capacity in vehicles: length * lanes / jam spacing, limited by the ring size.
    pub fn max_count(&self) -> u32 {
        let jam = (self.length * self.lanes as f32 / self.cfg.jam_spacing).floor() as u32;
        jam.min(self.exit_t.len() as u32)
    }
    /// Speed from the density (a fundamental diagram consistent with IDM's equilibrium): the per-lane
    /// spacing 1000/k gives the equilibrium speed; capped at `v_free`, 0 at jam spacing.
    pub fn speed(&self) -> f32 {
        let k = self.density();
        if k <= 0.0 {
            return self.v_free;
        }
        equilibrium_speed(&self.cfg, 1000.0 / k, self.v_free).min(self.v_free)
    }
    /// Try to enter at time t; false when the segment is full (jam density).
    pub fn enter(&mut self, t: f32) -> bool {
        if self.count >= self.max_count() {
            return false;
        }
        let v = self.speed().max(self.cfg.min_speed);
        let cap = self.exit_t.len();
        let tail = (self.head + self.count as usize) % cap;
        // Travel time at the density speed, but never longer than free travel plus the time the vehicles
        // ahead need to discharge at capacity (queue clearance), so a jam discharges at capacity.
        let clear = self.length / self.v_free.max(0.1)
            + self.count as f32 * self.cfg.capacity_headway / self.lanes.max(1) as f32;
        self.exit_t[tail] = t + (self.length / v).min(clear);
        self.count += 1;
        true
    }
    /// Whether the head vehicle may leave at time t (travel time and capacity headway met).
    pub fn can_leave(&self, t: f32) -> bool {
        self.count > 0
            && t >= self.exit_t[self.head]
            && t - self.last_out >= self.cfg.capacity_headway / self.lanes.max(1) as f32
    }
    pub fn leave(&mut self, t: f32) {
        if self.count == 0 {
            return;
        }
        self.head = (self.head + 1) % self.exit_t.len();
        self.count -= 1;
        self.last_out = t;
    }
}

/// Positions (m from segment start, ascending) and speeds for `n` vehicles materialising from a meso
/// segment into the full model, consistent with the segment's density (equilibrium gaps plus noise).
/// Writes into the given slices (length >= n), no allocation.
pub fn materialise(cfg: &LodParams, seg: &MesoSegment, n: usize, rng: &mut Rng, s_out: &mut [f32], v_out: &mut [f32]) {
    if n == 0 {
        return;
    }
    let lanes = seg.lanes.max(1) as f32;
    let spacing = seg.length / n as f32;
    // Merged stream over all lanes: neighbours may be in different lanes, so the hard floor is jam/lanes.
    let min_sep = cfg.jam_spacing / lanes;
    // Each vehicle moves at most +-amp, so neighbours stay at least spacing - 2 amp >= min_sep apart.
    let amp = 0.5 * cfg.pos_noise.clamp(0.0, 1.0) * (spacing - min_sep).max(0.0);
    let lane_spacing = spacing * lanes;
    let v_eq = equilibrium_speed(cfg, lane_spacing, seg.v_free).min(seg.v_free);
    for k in 0..n {
        s_out[k] = spacing * (k as f32 + 0.5) + rng.range(-amp, amp);
        let v = v_eq * (1.0 + cfg.speed_noise * rng.normal().clamp(-2.0, 2.0));
        v_out[k] = v.clamp(0.0, seg.v_free);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_hysteresis_no_flip_flop() {
        let c = LodParams::default();
        let mut t = Tier::Full;
        for i in 0..200 {
            let d = 500.0 + if i % 2 == 0 { 10.0 } else { -10.0 };
            t = tier(&c, d, t);
            assert_eq!(t, Tier::Full);
        }
        let mut t = Tier::Simple;
        for i in 0..200 {
            let d = 500.0 + if i % 2 == 0 { 10.0 } else { -10.0 };
            t = tier(&c, d, t);
            assert_eq!(t, Tier::Simple);
        }
        // Past the band it does change, and back only past the other side of the band.
        assert_eq!(tier(&c, 560.0, Tier::Full), Tier::Simple);
        assert_eq!(tier(&c, 460.0, Tier::Simple), Tier::Simple);
        assert_eq!(tier(&c, 440.0, Tier::Simple), Tier::Full);
        assert_eq!(tier(&c, 2040.0, Tier::Simple), Tier::Simple);
        assert_eq!(tier(&c, 2060.0, Tier::Simple), Tier::Meso);
        assert_eq!(tier(&c, 1960.0, Tier::Meso), Tier::Meso);
        assert_eq!(tier(&c, 1940.0, Tier::Meso), Tier::Simple);
    }

    #[test]
    fn speed_decreases_with_density_and_zero_at_jam() {
        let mut s = MesoSegment::new(100.0, 1, 30.0, 32);
        assert_eq!(s.speed(), 30.0);
        let mut prev = f32::MAX;
        for n in 0..=14 {
            s.count = n;
            let v = s.speed();
            assert!(v <= prev + 1e-4, "n={n} v={v} prev={prev}");
            assert!(v <= 30.0);
            prev = v;
        }
        s.count = 14; // spacing 7.14 m < jam spacing
        assert_eq!(s.speed(), 0.0);
        s.count = 13;
        assert!(s.speed() < 0.5);
        s.count = 1; // 10 veh/km: mostly free
        assert!(s.speed() > 25.0);
    }

    /// Run a chain of `n` segments for `secs` seconds; vehicles arrive every `arr_headway` s at the first.
    /// Returns (vehicles out per hour measured after the first 30 % of the run, rejected arrivals).
    fn run_chain(n: usize, arr_headway: f32, secs: f32, block_last: bool) -> (f32, u32, Vec<MesoSegment>) {
        let mut segs: Vec<MesoSegment> = (0..n).map(|_| MesoSegment::new(100.0, 1, 30.0, 16)).collect();
        let dt = 0.1;
        let steps = (secs / dt) as usize;
        let warm = steps * 3 / 10;
        let (mut out, mut rejected) = (0u32, 0u32);
        let mut next_arr = 0.0f32;
        for i in 0..steps {
            let t = i as f32 * dt;
            if !block_last {
                let l = n - 1;
                if segs[l].can_leave(t) {
                    segs[l].leave(t);
                    if i >= warm {
                        out += 1;
                    }
                }
            }
            for j in (0..n - 1).rev() {
                if segs[j].can_leave(t) && segs[j + 1].count < segs[j + 1].max_count() {
                    let ok = segs[j + 1].enter(t);
                    assert!(ok);
                    segs[j].leave(t);
                }
            }
            if t >= next_arr {
                if segs[0].enter(t) {
                    next_arr += arr_headway;
                } else {
                    rejected += 1; // keeps trying every step (a waiting vehicle)
                }
            }
        }
        let hours = (steps - warm) as f32 * dt / 3600.0;
        (out as f32 / hours, rejected, segs)
    }

    #[test]
    fn chain_flow_below_capacity_equals_inflow() {
        let (q, rej, _) = run_chain(10, 3.0, 1800.0, false); // 1200 veh/h
        assert!((q - 1200.0).abs() / 1200.0 < 0.05, "q={q}");
        assert_eq!(rej, 0);
        let (q, _, _) = run_chain(10, 2.4, 1800.0, false); // 1500 veh/h
        assert!((q - 1500.0).abs() / 1500.0 < 0.05, "q={q}");
    }

    #[test]
    fn chain_flow_above_capacity_is_capped() {
        let (q, rej, _) = run_chain(10, 1.2, 1800.0, false); // 3000 veh/h offered
        let cap = 3600.0 / LodParams::default().capacity_headway;
        eprintln!("above capacity: q={q} cap={cap} rejected={rej}");
        assert!(q <= cap * 1.05, "q={q}");
        assert!(q >= cap * 0.8, "q={q}");
        assert!(rej > 0);
    }

    #[test]
    fn queue_spills_back_when_downstream_jammed() {
        let (_, rej, segs) = run_chain(4, 3.0, 1200.0, true);
        for s in &segs {
            assert_eq!(s.count, s.max_count(), "every segment fills to jam");
        }
        assert!(rej > 0, "arrivals refused at the first segment");
        // Release the last segment: queue drains from the head.
        let mut s = segs[3].clone();
        let t = 5000.0;
        assert!(s.can_leave(t));
        s.leave(t);
        assert!(!s.can_leave(t), "capacity headway holds the next one");
        assert!(s.can_leave(t + 2.0));
        assert!(s.enter(t)); // room again
    }

    #[test]
    fn materialise_matches_density_without_overlap() {
        let c = LodParams::default();
        let mut rng = Rng::new(7);
        for &(lanes, n) in &[(1u8, 3usize), (1, 8), (1, 13), (2, 6), (2, 20)] {
            let mut seg = MesoSegment::new(100.0, lanes, 30.0, 64);
            seg.count = n as u32;
            let (mut s, mut v) = ([0.0f32; 32], [0.0f32; 32]);
            materialise(&c, &seg, n, &mut rng, &mut s, &mut v);
            let min_sep = c.jam_spacing / lanes as f32;
            for k in 1..n {
                assert!(s[k] - s[k - 1] >= min_sep - 1e-3, "overlap lanes={lanes} n={n} k={k}");
            }
            assert!(s[0] >= 0.0 && s[n - 1] <= 100.0);
            let mean_gap = (s[n - 1] - s[0]) / (n - 1) as f32;
            let want = 100.0 / n as f32;
            assert!((mean_gap - want).abs() < 0.2 * want, "mean gap {mean_gap} want {want}");
            let veq = seg.speed();
            let vm = v[..n].iter().sum::<f32>() / n as f32;
            assert!((vm - veq).abs() <= 0.12 * veq.max(1.0) + 0.3, "lanes={lanes} n={n} v {vm} vs {veq}");
        }
        // Jam: speed 0 for all.
        let mut seg = MesoSegment::new(100.0, 1, 30.0, 64);
        seg.count = 13;
        let (mut s, mut v) = ([0.0f32; 16], [1.0f32; 16]);
        materialise(&c, &seg, 14, &mut rng, &mut s, &mut v);
        assert!(v[..14].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn ring_buffer_wraps() {
        let mut s = MesoSegment::new(100.0, 1, 30.0, 4);
        let mut t = 0.0;
        for round in 0..10 {
            for _ in 0..3 {
                assert!(s.enter(t), "round {round}");
            }
            assert!(!s.enter(t) || s.count <= 4);
            let before = s.count;
            t += 100.0;
            let mut left = 0;
            while s.can_leave(t) {
                s.leave(t);
                t += 2.0;
                left += 1;
            }
            assert_eq!(left, before);
            assert_eq!(s.count, 0);
            assert!(s.head < 4);
        }
        // Order is preserved across the wrap: exit times are non-decreasing from the head.
        let mut s = MesoSegment::new(100.0, 1, 30.0, 4);
        for i in 0..3 {
            s.enter(i as f32);
        }
        s.leave(500.0);
        s.leave(502.0);
        for i in 3..6 {
            s.enter(i as f32);
        }
        assert_eq!(s.count, 4);
        let e: Vec<f32> = (0..4).map(|k| s.exit_t[(s.head + k) % 4]).collect();
        assert!(e.windows(2).all(|w| w[0] <= w[1]), "{e:?}");
    }
}
