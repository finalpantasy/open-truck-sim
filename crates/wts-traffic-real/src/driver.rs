//! Driver traits: one latent aggressiveness value per driver moves every behaviour parameter together
//! (plan §3.1; correlated draws as in Kim and Mahmassani 2011). Trucks have their own distributions.
//!
//! Draw: pick a profile by share, z = profile.latent_mean + N(0,1), then per parameter
//! `value = clamp(mean + sd * (loading * z + sqrt(1 - loading^2) * e), min, max)` with e an independent
//! N(0,1). Aggressive (z > 0) means higher v0_factor, a_max, b_comf and lower T, s0, politeness,
//! gap_mult, reaction, yellow_t50. Profiles are data: a mod adds "elderly" or "rookie" with no code.
//! ours: the driver mix shares, yellow-light stop time, reaction sigma and signal-time split are our own traffic
//! model, not stock behavior and not a parity claim (reader-questions NG-11); preset values belong to the traffic mod presets.

use crate::core::{DriverParams, Rng, VehClass};
use serde::{Deserialize, Serialize};

const MPH: f32 = 0.447_04;

/// One driver profile: a share of the class and a shift of the latent mean.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    /// Relative share within the class; shares are normalised, so they need not sum to 1.
    pub share: f32,
    /// Mean of the latent z for this profile (aggressive > 0, cautious < 0).
    pub latent_mean: f32,
}

impl Default for Profile {
    fn default() -> Self {
        Self { name: "normal".into(), share: 1.0, latent_mean: 0.0 }
    }
}

/// Distribution of one parameter and its loading on the latent value.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Dist {
    pub mean: f32,
    pub sd: f32,
    pub min: f32,
    pub max: f32,
    /// Correlation with the latent z, -1..1 (sign: see module doc).
    #[serde(default)]
    pub loading: f32,
}

impl Dist {
    const fn new(mean: f32, sd: f32, min: f32, max: f32, loading: f32) -> Self {
        Self { mean, sd, min, max, loading }
    }
    fn draw(&self, rng: &mut Rng, z: f32) -> f32 {
        let l = self.loading.clamp(-1.0, 1.0);
        let e = rng.normal();
        (self.mean + self.sd * (l * z + (1.0 - l * l).sqrt() * e)).clamp(self.min, self.max)
    }
}

/// One governed (speed limiter) setting for the truck fleet table; `mph` 0 = no limiter.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct GovernedEntry {
    pub mph: f32,
    pub share: f32,
}

/// Everything for one vehicle class.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ClassDrivers {
    pub profiles: Vec<Profile>,
    pub v0_factor: Dist,
    pub t_headway: Dist,
    pub s0: Dist,
    pub a_max: Dist,
    pub b_comf: Dist,
    pub politeness: Dist,
    pub lc_threshold: Dist,
    pub reaction: Dist,
    pub gap_mult: Dist,
    pub yellow_t50: Dist,
    pub yellow_slope: Dist,
    /// Probability a driver runs a red light (plan §3.6).
    pub red_runner_prob: f32,
    /// Governed speed table; empty = nobody is governed.
    pub governed: Vec<GovernedEntry>,
}

fn default_profiles() -> Vec<Profile> {
    // Shares are our own starting values, open: reader question NG-11 (15-20 % aggressive, 60-70 % normal, 15-20 % cautious), to fit
    // later against the highD speed and headway spread.
    vec![
        Profile { name: "aggressive".into(), share: 0.175, latent_mean: 1.0 },
        Profile { name: "normal".into(), share: 0.65, latent_mean: 0.0 },
        Profile { name: "cautious".into(), share: 0.175, latent_mean: -1.0 },
    ]
}

impl ClassDrivers {
    fn car() -> Self {
        Self {
            profiles: default_profiles(),
            // Desired speed = free-flow speed (Treiber, Hennecke, Helbing 2000, PRE 62: v0 is the speed on a free road).
            // NHTSA Speeds Survey III (DOT HS 812 485) free-flow (headway over 5 s) speeds: 68-70 % of limited-access
            // traffic over the limit. P(v0_factor > 1) = 0.70 needs mean = 1 + 0.524 x sd_eff; sd_eff = 0.06 x
            // sqrt(1 + 0.36 x 0.35) = 0.0637 (profile shifts widen the latent z to variance 1.35), so mean 1.033.
            // The old 1.07 put 87 % of drivers over the limit, which contradicted this source.
            v0_factor: Dist::new(1.033, 0.06, 0.85, 1.30, 0.6),
            // Desired T, below the measured highD mean 2.1-2.7 s (which includes loose following).
            t_headway: Dist::new(1.3, 0.3, 0.6, 3.0, -0.6),
            s0: Dist::new(2.0, 0.4, 1.0, 4.0, -0.4),
            // IDM literature a = 1.4 m/s^2.
            a_max: Dist::new(1.4, 0.25, 0.7, 2.5, 0.4),
            // IDM literature b = 2.0 m/s^2.
            b_comf: Dist::new(2.0, 0.4, 1.0, 3.5, 0.3),
            // MOBIL politeness range 0 to 0.5 (Kesting, Treiber, Helbing 2007).
            politeness: Dist::new(0.25, 0.12, 0.0, 0.5, -0.4),
            // MOBIL paper threshold 0.2 m/s^2; not tied to the latent value.
            lc_threshold: Dist::new(0.2, 0.05, 0.05, 0.5, 0.0),
            // Green 2000: median expected brake reaction 0.7 s.
            reaction: Dist::new(0.7, 0.15, 0.4, 1.3, -0.3),
            gap_mult: Dist::new(1.0, 0.1, 0.7, 1.4, -0.5),
            // Yellow dilemma-zone studies: half stop at ~3.5 s from the line (open: reader question NG-11).
            yellow_t50: Dist::new(3.5, 0.4, 2.0, 5.0, -0.4),
            yellow_slope: Dist::new(1.5, 0.3, 0.5, 4.0, 0.0),
            red_runner_prob: 0.001, // plan §3.6
            governed: Vec::new(),
        }
    }

    fn truck() -> Self {
        Self {
            profiles: default_profiles(),
            v0_factor: Dist::new(1.0, 0.03, 0.85, 1.15, 0.6),
            // Volpe: US trucks follow at about 2 s.
            t_headway: Dist::new(1.9, 0.3, 1.0, 3.5, -0.6),
            s0: Dist::new(3.0, 0.5, 1.5, 5.0, -0.4),
            a_max: Dist::new(1.1, 0.15, 0.6, 1.6, 0.4), // launch value
            b_comf: Dist::new(1.5, 0.25, 0.8, 2.5, 0.3),
            // Higher than cars: trucks yield to lane changers more readily (open: reader question NG-11).
            politeness: Dist::new(0.35, 0.12, 0.0, 0.5, -0.4),
            lc_threshold: Dist::new(0.3, 0.05, 0.1, 0.6, 0.0),
            reaction: Dist::new(0.8, 0.15, 0.5, 1.4, -0.3),
            gap_mult: Dist::new(1.1, 0.1, 0.8, 1.5, -0.5),
            yellow_t50: Dist::new(4.0, 0.4, 2.5, 5.5, -0.4),
            yellow_slope: Dist::new(1.5, 0.3, 0.5, 4.0, 0.0),
            red_runner_prob: 0.001,
            // Shares are open (reader question NG-11); no US federal limiter rule since 2025, fleets vary.
            governed: vec![
                GovernedEntry { mph: 62.0, share: 0.10 },
                GovernedEntry { mph: 65.0, share: 0.20 },
                GovernedEntry { mph: 68.0, share: 0.15 },
                GovernedEntry { mph: 70.0, share: 0.15 },
                GovernedEntry { mph: 75.0, share: 0.10 },
                GovernedEntry { mph: 0.0, share: 0.30 },
            ],
        }
    }

    fn pick_profile(&self, rng: &mut Rng) -> usize {
        let total: f32 = self.profiles.iter().map(|p| p.share.max(0.0)).sum();
        if self.profiles.is_empty() || total <= 0.0 {
            return 0;
        }
        let mut x = rng.f32() * total;
        for (i, p) in self.profiles.iter().enumerate() {
            x -= p.share.max(0.0);
            if x < 0.0 {
                return i;
            }
        }
        self.profiles.len() - 1
    }
}

impl Default for ClassDrivers {
    fn default() -> Self {
        Self::car()
    }
}

/// Before / During / Never shares of a signal-timing choice (normalised on use).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SignalShares {
    pub before: f32,
    pub during: f32,
    pub never: f32,
}

/// Driver profiles (data, mod-overridable). Defaults = the plan §3.1 research values: per class about
/// 15-20 % aggressive, 60-70 % normal, 15-20 % cautious; every parameter a function of one latent value.
/// A partial mod file works: omitted classes or fields keep the defaults (a given `profiles` list or
/// `governed` list replaces the whole list).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DriverTable {
    pub car: ClassDrivers,
    pub truck: ClassDrivers,
    /// Median reaction time (s) for the reference driver, by event kind (Green 2000).
    pub reaction_expected: f32,
    pub reaction_unexpected: f32,
    pub reaction_surprise: f32,
    /// Log-space sigma of the lognormal reaction time (open: reader question NG-11).
    pub reaction_sigma: f32,
    /// Driver `reaction` that counts as the reference (Green 2000 expected median).
    pub reaction_ref: f32,
    /// Discretionary lane change signal timing: Gothenburg naturalistic study, 60 / 33 / 7 %.
    pub signal_discretionary: SignalShares,
    /// Forced changes (ramp end, route): signalled earlier more often. 80 / 17 / 3 is open: reader question NG-11.
    pub signal_forced: SignalShares,
}

impl Default for DriverTable {
    fn default() -> Self {
        Self {
            car: ClassDrivers::car(),
            truck: ClassDrivers::truck(),
            reaction_expected: 0.7,   // Green 2000
            reaction_unexpected: 1.25, // Green 2000
            reaction_surprise: 1.5,   // Green 2000
            reaction_sigma: 0.3,
            reaction_ref: 0.7,
            signal_discretionary: SignalShares { before: 0.60, during: 0.33, never: 0.07 },
            signal_forced: SignalShares { before: 0.80, during: 0.17, never: 0.03 },
        }
    }
}

impl DriverTable {
    fn class(&self, class: VehClass) -> &ClassDrivers {
        match class {
            VehClass::Car => &self.car,
            VehClass::Truck => &self.truck,
        }
    }
}

/// Kind of event a reaction time is drawn for (Green 2000: ~0.7 s expected, ~1.25 s unexpected but
/// common, ~1.5 s surprise).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EventKind {
    Expected,
    Unexpected,
    Surprise,
}

/// When a driver uses the turn signal relative to a lane change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignalTiming {
    Before,
    During,
    Never,
}

/// Index of the profile a draw of this class would pick (exposed for share tests and tools).
pub fn pick_profile(t: &DriverTable, rng: &mut Rng, class: VehClass) -> usize {
    t.class(class).pick_profile(rng)
}

/// Draw one driver for a vehicle class.
pub fn sample(t: &DriverTable, rng: &mut Rng, class: VehClass) -> DriverParams {
    let c = t.class(class);
    let latent_mean = c.profiles.get(c.pick_profile(rng)).map_or(0.0, |p| p.latent_mean);
    let z = latent_mean + rng.normal();
    let governed = {
        let total: f32 = c.governed.iter().map(|g| g.share.max(0.0)).sum();
        if total <= 0.0 {
            f32::INFINITY
        } else {
            let mut x = rng.f32() * total;
            let mut out = f32::INFINITY;
            for g in &c.governed {
                x -= g.share.max(0.0);
                if x < 0.0 {
                    out = if g.mph > 0.0 { g.mph * MPH } else { f32::INFINITY };
                    break;
                }
            }
            out
        }
    };
    DriverParams {
        latent: z,
        v0_factor: c.v0_factor.draw(rng, z),
        governed,
        t_headway: c.t_headway.draw(rng, z),
        s0: c.s0.draw(rng, z),
        a_max: c.a_max.draw(rng, z),
        b_comf: c.b_comf.draw(rng, z),
        politeness: c.politeness.draw(rng, z),
        lc_threshold: c.lc_threshold.draw(rng, z),
        reaction: c.reaction.draw(rng, z),
        gap_mult: c.gap_mult.draw(rng, z),
        yellow_t50: c.yellow_t50.draw(rng, z),
        yellow_slope: c.yellow_slope.draw(rng, z),
        red_runner: rng.chance(c.red_runner_prob),
    }
}

/// Reaction delay for one event (s): lognormal around the Green 2000 median for the event kind, scaled by
/// this driver's own reaction relative to the reference median.
pub fn reaction_time(t: &DriverTable, rng: &mut Rng, p: &DriverParams, kind: EventKind) -> f32 {
    let median = match kind {
        EventKind::Expected => t.reaction_expected,
        EventKind::Unexpected => t.reaction_unexpected,
        EventKind::Surprise => t.reaction_surprise,
    };
    let scale = if t.reaction_ref > 0.0 { p.reaction / t.reaction_ref } else { 1.0 };
    (rng.lognormal(median, t.reaction_sigma) * scale).clamp(0.2, 5.0)
}

/// Signal timing for one lane change; `forced` = mandatory change (ramp end, route), signalled more often.
pub fn signal_timing(t: &DriverTable, rng: &mut Rng, _p: &DriverParams, forced: bool) -> SignalTiming {
    let s = if forced { t.signal_forced } else { t.signal_discretionary };
    let (b, d, n) = (s.before.max(0.0), s.during.max(0.0), s.never.max(0.0));
    let total = b + d + n;
    if total <= 0.0 {
        return SignalTiming::Before;
    }
    let x = rng.f32() * total;
    if x < b {
        SignalTiming::Before
    } else if x < b + d {
        SignalTiming::During
    } else {
        SignalTiming::Never
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = 20_000;

    fn corr(a: &[f32], b: &[f32]) -> f32 {
        let n = a.len() as f32;
        let (ma, mb) = (a.iter().sum::<f32>() / n, b.iter().sum::<f32>() / n);
        let (mut cab, mut va, mut vb) = (0.0, 0.0, 0.0);
        for (x, y) in a.iter().zip(b) {
            cab += (x - ma) * (y - mb);
            va += (x - ma) * (x - ma);
            vb += (y - mb) * (y - mb);
        }
        cab / (va * vb).sqrt()
    }

    #[test]
    fn profile_shares_within_two_percent() {
        let t = DriverTable::default();
        for class in [VehClass::Car, VehClass::Truck] {
            let mut rng = Rng::new(11);
            let mut n = [0usize; 3];
            for _ in 0..N {
                n[pick_profile(&t, &mut rng, class)] += 1;
            }
            for (i, want) in [0.175, 0.65, 0.175].iter().enumerate() {
                let got = n[i] as f32 / N as f32;
                assert!((got - want).abs() < 0.02, "{class:?} profile {i}: {got} vs {want}");
            }
        }
    }

    #[test]
    fn latent_correlations_have_the_right_sign() {
        let t = DriverTable::default();
        let mut rng = Rng::new(5);
        let (mut z, mut v0, mut th, mut pol, mut am) = (vec![], vec![], vec![], vec![], vec![]);
        for _ in 0..N {
            let p = sample(&t, &mut rng, VehClass::Car);
            z.push(p.latent);
            v0.push(p.v0_factor);
            th.push(p.t_headway);
            pol.push(p.politeness);
            am.push(p.a_max);
        }
        let (c1, c2, c3, c4) = (corr(&z, &v0), corr(&z, &th), corr(&z, &pol), corr(&z, &am));
        println!("corr z: v0 {c1:.2} T {c2:.2} politeness {c3:.2} a_max {c4:.2}");
        assert!(c1 > 0.3 && c2 < -0.3 && c3 < -0.2 && c4 > 0.2);
        assert!(corr(&v0, &th) < -0.1, "v0 and T move together through z");
    }

    #[test]
    fn values_stay_inside_bounds() {
        let t = DriverTable::default();
        let mut rng = Rng::new(3);
        for class in [VehClass::Car, VehClass::Truck] {
            let c = t.class(class);
            for _ in 0..N {
                let p = sample(&t, &mut rng, class);
                for (v, d) in [
                    (p.v0_factor, &c.v0_factor),
                    (p.t_headway, &c.t_headway),
                    (p.s0, &c.s0),
                    (p.a_max, &c.a_max),
                    (p.b_comf, &c.b_comf),
                    (p.politeness, &c.politeness),
                    (p.lc_threshold, &c.lc_threshold),
                    (p.reaction, &c.reaction),
                    (p.gap_mult, &c.gap_mult),
                    (p.yellow_t50, &c.yellow_t50),
                    (p.yellow_slope, &c.yellow_slope),
                ] {
                    assert!(v >= d.min && v <= d.max, "{v} outside {}..{}", d.min, d.max);
                }
            }
        }
    }

    #[test]
    fn means_match_research_defaults() {
        let t = DriverTable::default();
        let mut rng = Rng::new(9);
        let (mut cv, mut ct, mut tv, mut tt) = (0.0, 0.0, 0.0, 0.0);
        for _ in 0..N {
            let c = sample(&t, &mut rng, VehClass::Car);
            let k = sample(&t, &mut rng, VehClass::Truck);
            assert!(c.governed.is_infinite());
            cv += c.v0_factor;
            ct += c.t_headway;
            tv += k.v0_factor;
            tt += k.t_headway;
        }
        let n = N as f32;
        println!("car v0 {:.3} T {:.2}; truck v0 {:.3} T {:.2}", cv / n, ct / n, tv / n, tt / n);
        assert!((cv / n - 1.033).abs() < 0.02 && (ct / n - 1.3).abs() < 0.1);
        assert!((tv / n - 1.0).abs() < 0.02 && (tt / n - 1.9).abs() < 0.1);
    }

    #[test]
    fn red_runner_rate_is_about_a_tenth_of_a_percent() {
        let t = DriverTable::default();
        let mut rng = Rng::new(21);
        let n = 200_000;
        let hits = (0..n).filter(|_| sample(&t, &mut rng, VehClass::Car).red_runner).count();
        let rate = hits as f32 / n as f32;
        println!("red runner rate {rate:.5}");
        assert!(rate > 0.0007 && rate < 0.0013, "{rate}");
    }

    #[test]
    fn truck_governed_shares() {
        let t = DriverTable::default();
        let mut rng = Rng::new(8);
        let (mut none, mut s65) = (0usize, 0usize);
        for _ in 0..N {
            let g = sample(&t, &mut rng, VehClass::Truck).governed;
            if g.is_infinite() {
                none += 1;
            } else if (g - 65.0 * MPH).abs() < 1e-3 {
                s65 += 1;
            } else {
                assert!([62.0, 68.0, 70.0, 75.0].iter().any(|m| (g - m * MPH).abs() < 1e-3), "{g}");
            }
        }
        assert!((none as f32 / N as f32 - 0.30).abs() < 0.02);
        assert!((s65 as f32 / N as f32 - 0.20).abs() < 0.02);
    }

    #[test]
    fn partial_json_keeps_other_defaults() {
        let t: DriverTable = serde_json::from_str(
            r#"{"car":{"profiles":[{"name":"rookie","share":1.0,"latent_mean":0.5}],"red_runner_prob":0.01}}"#,
        )
        .unwrap();
        assert_eq!(t.car.profiles.len(), 1);
        assert_eq!(t.car.profiles[0].name, "rookie");
        assert_eq!(t.car.red_runner_prob, 0.01);
        assert_eq!(t.car.v0_factor.mean, 1.033);
        assert_eq!(t.truck.profiles.len(), 3);
        assert_eq!(t.reaction_unexpected, 1.25);
        let t2: DriverTable = serde_json::from_str(r#"{"car":{"t_headway":{"mean":2.0,"sd":0.1,"min":1.0,"max":3.0}}}"#).unwrap();
        assert_eq!(t2.car.t_headway.mean, 2.0);
        assert_eq!(t2.car.t_headway.loading, 0.0);
        assert_eq!(t2.car.profiles.len(), 3);
        // The mod profile is picked with no code.
        let mut rng = Rng::new(1);
        assert_eq!(pick_profile(&t, &mut rng, VehClass::Car), 0);
    }

    #[test]
    fn reaction_medians_and_ordering() {
        let t = DriverTable::default();
        let mut rng = Rng::new(4);
        let p = DriverParams { reaction: 0.7, ..Default::default() };
        let mut med = [0.0f32; 3];
        for (i, k) in [EventKind::Expected, EventKind::Unexpected, EventKind::Surprise].into_iter().enumerate() {
            let mut v: Vec<f32> = (0..N).map(|_| reaction_time(&t, &mut rng, &p, k)).collect();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            med[i] = v[N / 2];
        }
        println!("reaction medians {med:?}");
        assert!((med[0] - 0.7).abs() < 0.05 && (med[1] - 1.25).abs() < 0.07 && (med[2] - 1.5).abs() < 0.08);
        let slow = DriverParams { reaction: 1.4, ..Default::default() };
        let m: f32 = (0..N).map(|_| reaction_time(&t, &mut rng, &slow, EventKind::Expected)).sum::<f32>() / N as f32;
        assert!(m > 1.3, "slower driver reacts slower: {m}");
    }

    #[test]
    fn signal_timing_shares() {
        let t = DriverTable::default();
        let p = DriverParams::default();
        for (forced, want) in [(false, [0.60, 0.33, 0.07]), (true, [0.80, 0.17, 0.03])] {
            let mut rng = Rng::new(6);
            let mut n = [0usize; 3];
            for _ in 0..N {
                n[match signal_timing(&t, &mut rng, &p, forced) {
                    SignalTiming::Before => 0,
                    SignalTiming::During => 1,
                    SignalTiming::Never => 2,
                }] += 1;
            }
            for i in 0..3 {
                assert!((n[i] as f32 / N as f32 - want[i]).abs() < 0.02, "forced={forced} {i}");
            }
        }
    }
}
