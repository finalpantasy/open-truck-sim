//! Measurements the harness compares with the plan's §4 targets: time headways by follower/leader class
//! (highD), speeds (NHTSA), time-to-collision, decelerations, accepted gaps, event counts.

use crate::core::{flag, VehId};
use crate::road::MPH;
use crate::sim::{Event, World};

/// Streaming sample set with fixed capacity (reservoir, Vitter's Algorithm R) and exact count, sum, min and
/// max; percentiles come from the reservoir. Non-finite values are ignored. No allocation after construction.
#[derive(Clone, Debug)]
pub struct Samples {
    pub buf: Vec<f32>,
    pub n: u64,
    pub sum: f64,
    pub min: f32,
    pub max: f32,
    /// Reservoir capacity.
    cap: usize,
    /// SplitMix64 state, fixed seed: the same stream gives the same reservoir.
    rng: u64,
}

impl Samples {
    pub fn with_capacity(cap: usize) -> Self {
        Self { buf: Vec::with_capacity(cap), n: 0, sum: 0.0, min: f32::INFINITY, max: f32::NEG_INFINITY, cap, rng: 0x5EED_1234_ABCD_0001 }
    }
    fn next_u64(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn push(&mut self, x: f32) {
        if !x.is_finite() {
            return;
        }
        self.n += 1;
        self.sum += x as f64;
        self.min = self.min.min(x);
        self.max = self.max.max(x);
        if self.buf.len() < self.cap {
            self.buf.push(x);
        } else if self.cap > 0 {
            // Algorithm R: item n replaces a random slot with probability cap / n.
            let j = self.next_u64() % self.n;
            if (j as usize) < self.cap {
                self.buf[j as usize] = x;
            }
        }
    }
    pub fn mean(&self) -> f32 {
        if self.n == 0 { f32::NAN } else { (self.sum / self.n as f64) as f32 }
    }
    /// q in [0, 1]; linear interpolation between order statistics of the reservoir. NaN when empty.
    pub fn percentile(&mut self, q: f32) -> f32 {
        let len = self.buf.len();
        if len == 0 || q.is_nan() {
            return f32::NAN;
        }
        let pos = q.clamp(0.0, 1.0) * (len - 1) as f32;
        let lo = pos.floor() as usize;
        let frac = pos - lo as f32;
        let (_, &mut lo_v, right) = self.buf.select_nth_unstable_by(lo, |a, b| a.total_cmp(b));
        if frac == 0.0 || right.is_empty() {
            return lo_v;
        }
        let hi_v = right.iter().copied().fold(f32::INFINITY, f32::min);
        lo_v + (hi_v - lo_v) * frac
    }
}

/// Everything recorded over a run.
#[derive(Clone, Debug)]
pub struct Recorder {
    /// Time headway (s) of followers in car-following (gap < 150 m and not free-flowing), by
    /// [follower][leader] class: 0 car, 1 truck.
    pub headway: [[Samples; 2]; 2],
    /// Speed (m/s) of free-flowing vehicles (time headway > 5 s or no leader), by class.
    pub free_speed: [Samples; 2],
    /// Speed / limit ratio of free-flowing vehicles.
    pub speed_ratio: Samples,
    /// Minimum time-to-collision seen per vehicle-step under 10 s.
    pub ttc: Samples,
    /// Decelerations (positive m/s²) above 1 m/s².
    pub decel: Samples,
    /// Accepted gaps at junctions (s).
    pub accepted_gap: Samples,
    pub lane_changes: u64,
    pub signalled_lc: u64,
    pub merges: u64,
    pub merge_stops: u64,
    pub crashes: u64,
    pub red_runs: u64,
    pub zone_entries: u64,
    pub deadlock_breaks: u64,
    pub removed_stuck: u64,
    pub revived: u64,
    pub passes: u64,
    pub pass_aborts: u64,
    /// Vehicle-seconds simulated.
    pub veh_s: f64,
    /// Exact counters (the reservoirs are subsampled): follower steps with time headway under 1 s,
    /// steps with TTC under 1.5 s, steps with deceleration over 3 m/s², free-flowing car steps over the limit.
    pub thw_lt1: u64,
    pub ttc_lt15: u64,
    pub decel_gt3: u64,
    pub car_over_limit: u64,
    /// Diagnostic (unweighted, per step): speed / desired speed of free-flowing cars, and how many of those
    /// steps had a desired speed above the limit. Shows how far an IDM driver sits below its own v0.
    pub free_v_over_v0: Samples,
    pub free_car_steps: u64,
    pub free_car_v0_over_limit: u64,
    /// xorshift state for the speed-weighted acceptance in `sample`.
    rng_state: u64,
}

/// Speed above which a free-flowing sample is always kept (m/s, above any freeway speed in the model).
const POINT_SAMPLE_VREF: f32 = 45.0;

impl Recorder {
    /// Spot-speed sampling. NHTSA's Speeds Survey counts each vehicle once as it passes a point (a flow
    /// sample); sampling all vehicles at an instant (a density sample) over-counts slow ones by 1/v. Keeping a
    /// step-sample with probability v / POINT_SAMPLE_VREF turns the density sample into the flow sample
    /// (Treiber and Kesting 2013, Traffic Flow Dynamics, sec. 2.1: time mean vs space mean speed).
    fn keep_spot_sample(&mut self, v: f32) -> bool {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        let u = (x >> 40) as f32 / (1u64 << 24) as f32;
        u < v / POINT_SAMPLE_VREF
    }
}

impl Recorder {
    pub fn new() -> Self {
        let s = || Samples::with_capacity(20_000);
        Self {
            headway: [[s(), s()], [s(), s()]],
            free_speed: [s(), s()],
            speed_ratio: s(),
            ttc: s(),
            decel: s(),
            accepted_gap: s(),
            lane_changes: 0,
            signalled_lc: 0,
            merges: 0,
            merge_stops: 0,
            crashes: 0,
            red_runs: 0,
            zone_entries: 0,
            deadlock_breaks: 0,
            removed_stuck: 0,
            revived: 0,
            passes: 0,
            pass_aborts: 0,
            veh_s: 0.0,
            thw_lt1: 0,
            ttc_lt15: 0,
            decel_gt3: 0,
            car_over_limit: 0,
            free_v_over_v0: s(),
            free_car_steps: 0,
            free_car_v0_over_limit: 0,
            rng_state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// Record one step of `w` (call after `w.step()`); reads `w.events` and the fleet. The player counts as a
    /// leader for others (through `w.leader`) but is never sampled.
    ///
    /// Time headway is the bumper-to-bumper gap divided by the follower's speed (highD's "time headway" is
    /// the distance headway over speed; with bumper gaps this is the net time gap, a little under the
    /// front-to-front figure by length / v).
    pub fn sample(&mut self, w: &World) {
        let dt = w.cfg.dt;
        let f = &w.fleet;
        let mut alive = 0usize;
        for i in 0..f.capacity() {
            if !f.alive(i) {
                continue;
            }
            alive += 1;
            if f.flags[i] & flag::PLAYER != 0 {
                continue;
            }
            let id = i as VehId;
            let v = f.v[i];
            let a = f.a[i];
            if a < -1.0 {
                self.decel.push(-a);
                if a < -3.0 {
                    self.decel_gt3 += 1;
                }
            }
            if v <= 1.0 {
                continue;
            }
            let cls = f.class[i] as usize;
            let mut free = true;
            if let Some(l) = w.leader(id) {
                let thw = l.gap / v;
                if l.gap < 150.0 && thw < 5.0 {
                    free = false;
                    self.headway[cls][l.class as usize].push(thw);
                    if thw < 1.0 {
                        self.thw_lt1 += 1;
                    }
                }
                let closing = v - l.v;
                if closing > 0.1 {
                    let ttc = l.gap.max(0.0) / closing;
                    if ttc < 10.0 {
                        self.ttc.push(ttc);
                        if ttc < 1.5 {
                            self.ttc_lt15 += 1;
                        }
                    }
                }
            }
            if free {
                let limit = w.road.lane(f.lane[i]).speed_limit;
                if cls == 0 && limit > 0.0 {
                    let d = &f.driver[i];
                    let v0 = (d.v0_factor * limit).min(d.governed);
                    self.free_v_over_v0.push(v / v0);
                    self.free_car_steps += 1;
                    self.free_car_v0_over_limit += (v0 > limit) as u64;
                }
                if self.keep_spot_sample(v) {
                    self.free_speed[cls].push(v);
                    if limit > 0.0 {
                        let r = v / limit;
                        self.speed_ratio.push(r);
                        if cls == 0 && r > 1.0 {
                            self.car_over_limit += 1;
                        }
                    }
                }
            }
        }
        self.veh_s += alive as f64 * dt as f64;
        for e in &w.events {
            match *e {
                Event::LaneChange { signalled, .. } => {
                    self.lane_changes += 1;
                    self.signalled_lc += signalled as u64;
                }
                Event::Merge { .. } => self.merges += 1,
                Event::MergeStop { .. } => self.merge_stops += 1,
                Event::Crash { .. } => self.crashes += 1,
                Event::RedRun { .. } => self.red_runs += 1,
                Event::ZoneEnter { gap_s, .. } => {
                    self.zone_entries += 1;
                    if gap_s.is_finite() {
                        self.accepted_gap.push(gap_s);
                    }
                }
                Event::DeadlockBreak { .. } => self.deadlock_breaks += 1,
                Event::Removed { stuck, .. } => self.removed_stuck += stuck as u64,
                Event::Revived { .. } => self.revived += 1,
                Event::PassStart { .. } => self.passes += 1,
                Event::PassAbort { .. } => self.pass_aborts += 1,
                Event::PassDone { .. } => {}
            }
        }
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

/// A target from the plan §4 and whether a measured value meets it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Range(f32, f32),
    AtMost(f32),
    AtLeast(f32),
    /// Reported, no pass rule.
    Info,
}

impl Target {
    pub fn pass(&self, x: f32) -> bool {
        match *self {
            Target::Range(lo, hi) => x >= lo && x <= hi,
            Target::AtMost(h) => x <= h,
            Target::AtLeast(l) => x >= l,
            Target::Info => true,
        }
    }
}

/// One line of a scenario's result table.
#[derive(Clone, Debug)]
pub struct Metric {
    pub name: String,
    pub value: f32,
    pub unit: &'static str,
    pub target: Target,
    /// Where the target comes from (highD, HCM, NHTSA, plan §4 complaint rule).
    pub source: &'static str,
}

impl Metric {
    pub fn pass(&self) -> bool {
        self.value.is_finite() && self.target.pass(self.value)
    }
}

/// m/s to mph.
pub fn mph(v: f32) -> f32 {
    v / MPH
}

fn m(name: &str, value: f32, unit: &'static str, target: Target, source: &'static str) -> Metric {
    Metric { name: name.to_string(), value, unit, target, source }
}

/// Time-headway metrics. Targets: highD (Krajewski et al. 2018, German freeways) mean time headway about
/// 2.1 to 2.7 s for car-car; trucks behind cars and truck-truck from the plan §4 table.
pub fn headway_metrics(r: &mut Recorder) -> Vec<Metric> {
    let mut out = Vec::new();
    let rows: [(&str, usize, usize, Target, &'static str); 4] = [
        ("car-car", 0, 0, Target::Range(2.1, 2.7), "highD (Krajewski 2018), plan §4"),
        ("truck-behind-car", 1, 0, Target::Range(2.35, 3.4), "highD, plan §4"),
        ("truck-truck", 1, 1, Target::Range(2.3, 3.2), "highD, plan §4"),
        ("car-behind-truck", 0, 1, Target::Info, "reported only"),
    ];
    for (name, f, l, target, src) in rows {
        let s = &mut r.headway[f][l];
        out.push(m(&format!("mean time headway {name}"), s.mean(), "s", target, src));
        out.push(m(&format!("10th percentile time headway {name}"), s.percentile(0.10), "s", Target::Info, src));
    }
    let n: u64 = r.headway.iter().flatten().map(|s| s.n).sum();
    let share = if n == 0 { f32::NAN } else { r.thw_lt1 as f32 / n as f32 };
    out.push(m("share of time headways under 1 s", share, "", Target::Info, "plan §4 (tailgating rate)"));
    out
}

/// Speed metrics for free-flowing vehicles. NHTSA National Traffic Speeds Survey III (2015, DOT HS 812 489):
/// US freeways with 65 to 75 mph limits, 85th percentile about 78 mph and about 70 % of vehicles over the
/// limit. 78 / 75 = 1.04 and 78 / 65 = 1.20 bound the 85th-percentile-to-limit ratio.
pub fn speed_metrics(r: &mut Recorder, limit_mph: f32) -> Vec<Metric> {
    let p85 = mph(r.free_speed[0].percentile(0.85));
    let n = r.free_speed[0].n;
    let over = if n == 0 { f32::NAN } else { r.car_over_limit as f32 / n as f32 };
    vec![
        m("car free speed 85th percentile", p85, "mph", Target::Info, "NHTSA Speeds Survey III: 78 mph on 65-75 mph freeways"),
        m("car free speed 85th percentile / limit", p85 / limit_mph, "", Target::Range(1.04, 1.20), "NHTSA Speeds Survey III (78 / 75 to 78 / 65)"),
        m("share of free-flowing cars over the limit", over, "", Target::Range(0.6, 0.8), "NHTSA Speeds Survey III (about 70 %)"),
        m("diagnostic: free-car share with desired speed over limit", r.free_car_v0_over_limit as f32 / (r.free_car_steps as f32).max(1.0), "", Target::Info, "driver table v0_factor"),
        m("diagnostic: free-car mean speed / desired speed", r.free_v_over_v0.mean(), "", Target::Info, "IDM+ approach to v0"),
        m("truck free speed mean", mph(r.free_speed[1].mean()), "mph", Target::Info, "reported only"),
    ]
}

/// Safety metrics: no crashes (plan §4), and surrogate measures for the report.
pub fn safety_metrics(r: &mut Recorder) -> Vec<Metric> {
    let hours = r.veh_s as f32 / 3600.0;
    let per_h = |c: u64| if hours > 0.0 { c as f32 / hours } else { f32::NAN };
    let share = if r.decel.n == 0 { 0.0 } else { r.decel_gt3 as f32 / r.decel.n as f32 };
    vec![
        m("crashes", r.crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"),
        m("TTC under 1.5 s per vehicle-hour", per_h(r.ttc_lt15), "1/h", Target::Info, "TTC threshold, Hayward 1972"),
        m("max deceleration", if r.decel.n == 0 { 0.0 } else { r.decel.max }, "m/s2", Target::Info, "vehicle limit 9 m/s2 (cars), 7 (trucks)"),
        m("share of decelerations over 3 m/s2", share, "", Target::Info, "plan §4"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::road;
    use crate::sim::Config;

    fn lcg_stream(n: usize) -> impl Iterator<Item = f32> {
        let mut s = 12345u64;
        (0..n).map(move |_| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 40) as f32 / (1u64 << 24) as f32
        })
    }

    #[test]
    fn reservoir_exact_mean_and_close_percentiles() {
        let mut s = Samples::with_capacity(2000);
        for x in lcg_stream(200_000) {
            s.push(x);
        }
        assert_eq!(s.n, 200_000);
        assert!((s.mean() - 0.5).abs() < 0.005);
        assert!(s.min >= 0.0 && s.max < 1.0);
        for q in [0.1f32, 0.5, 0.85] {
            let p = s.percentile(q);
            assert!((p - q).abs() < 0.04, "q {q} got {p}");
        }
    }

    #[test]
    fn capacity_respected_and_no_realloc() {
        let mut s = Samples::with_capacity(100);
        let ptr = s.buf.as_ptr();
        for i in 0..10_000 {
            s.push(i as f32);
        }
        assert_eq!(s.buf.len(), 100);
        assert_eq!(s.buf.as_ptr(), ptr);
        assert_eq!(s.n, 10_000);
        assert_eq!(s.max, 9999.0);
        assert_eq!(s.min, 0.0);
        assert!((s.mean() - 4999.5).abs() < 1e-3);
    }

    #[test]
    fn small_set_percentiles_interpolate_and_empty_is_nan() {
        let mut s = Samples::with_capacity(10);
        assert!(s.percentile(0.5).is_nan() && s.mean().is_nan());
        for x in [4.0, 1.0, 3.0, 2.0] {
            s.push(x);
        }
        assert_eq!(s.percentile(0.0), 1.0);
        assert_eq!(s.percentile(1.0), 4.0);
        assert!((s.percentile(0.5) - 2.5).abs() < 1e-6);
        s.push(f32::NAN);
        assert_eq!(s.n, 4);
    }

    #[test]
    fn deterministic_reservoir() {
        let mut a = Samples::with_capacity(50);
        let mut b = Samples::with_capacity(50);
        for x in lcg_stream(5000) {
            a.push(x);
            b.push(x);
        }
        assert_eq!(a.buf, b.buf);
    }

    #[test]
    fn target_pass_cases() {
        assert!(Target::Range(1.0, 2.0).pass(1.0) && Target::Range(1.0, 2.0).pass(2.0));
        assert!(!Target::Range(1.0, 2.0).pass(2.01) && !Target::Range(1.0, 2.0).pass(0.99));
        assert!(Target::AtMost(0.0).pass(0.0) && !Target::AtMost(0.0).pass(1.0));
        assert!(Target::AtLeast(3.0).pass(3.0) && !Target::AtLeast(3.0).pass(2.9));
        assert!(Target::Info.pass(1e9));
        let nan = Metric { name: "x".into(), value: f32::NAN, unit: "", target: Target::Info, source: "" };
        assert!(!nan.pass());
    }

    #[test]
    fn mph_converts() {
        assert!((mph(29.0576) - 65.0).abs() < 1e-3);
    }

    #[test]
    fn headway_metrics_pass_and_fail() {
        let mut r = Recorder::new();
        for _ in 0..100 {
            r.headway[0][0].push(2.4);
            r.headway[1][0].push(2.8);
            r.headway[1][1].push(2.7);
        }
        r.headway[0][0].push(0.5);
        r.thw_lt1 = 1;
        let ms = headway_metrics(&mut r);
        let get = |n: &str| ms.iter().find(|x| x.name == n).unwrap().clone();
        assert!(get("mean time headway car-car").pass());
        assert!(get("mean time headway truck-behind-car").pass());
        assert!(get("mean time headway truck-truck").pass());
        let share = get("share of time headways under 1 s");
        assert!((share.value - 1.0 / 301.0).abs() < 1e-6);
        assert!((get("10th percentile time headway car-car").value - 2.4).abs() < 0.5);
        let mut bad = Recorder::new();
        for _ in 0..10 {
            bad.headway[0][0].push(1.2);
        }
        let ms = headway_metrics(&mut bad);
        assert!(!ms[0].pass());
        // Empty classes give NaN, which never passes.
        assert!(!ms[2].pass());
    }

    #[test]
    fn speed_metrics_pass_and_fail() {
        let mut r = Recorder::new();
        let limit = 70.0;
        for i in 0..100 {
            // 70 % over the limit, 85th percentile near 78 mph.
            let v = if i < 70 { 78.0 } else { 66.0 };
            r.free_speed[0].push(v * MPH);
            if i < 70 {
                r.car_over_limit += 1;
            }
        }
        r.free_speed[1].push(62.0 * MPH);
        r.free_v_over_v0.push(0.97);
        let ms = speed_metrics(&mut r, limit);
        assert!(ms.iter().all(|x| x.pass()), "{ms:?}");
        let tr = ms.iter().find(|x| x.name == "truck free speed mean").unwrap();
        assert!((tr.value - 62.0).abs() < 0.01);
        // Everyone at the limit: ratio 1.0 and nobody over: both fail.
        let mut slow = Recorder::new();
        for _ in 0..50 {
            slow.free_speed[0].push(70.0 * MPH);
        }
        let ms = speed_metrics(&mut slow, limit);
        assert!(!ms[1].pass() && !ms[2].pass());
    }

    #[test]
    fn safety_metrics_rules() {
        let mut r = Recorder::new();
        r.veh_s = 7200.0;
        r.ttc_lt15 = 10;
        for x in [1.5f32, 2.0, 4.0, 6.0] {
            r.decel.push(x);
        }
        r.decel_gt3 = 2;
        let ms = safety_metrics(&mut r);
        assert!(ms[0].pass());
        assert!((ms[1].value - 5.0).abs() < 1e-4);
        assert_eq!(ms[2].value, 6.0);
        assert!((ms[3].value - 0.5).abs() < 1e-6);
        r.crashes = 1;
        assert!(!safety_metrics(&mut r)[0].pass());
    }

    #[test]
    fn sample_on_empty_world_counts_time_and_events() {
        let w = World::new(road::freeway(2, 1000.0, 30.0), 16, 1, Config::default());
        let mut r = Recorder::new();
        r.sample(&w);
        assert_eq!(r.veh_s, 0.0);
        assert_eq!(r.crashes, 0);
        assert_eq!(r.headway[0][0].n, 0);
    }
}
