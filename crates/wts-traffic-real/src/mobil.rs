//! Lane changes: MOBIL (Kesting-Treiber-Helbing 2007) with politeness, safe deceleration 4 m/s²,
//! threshold, keep-right bias, hysteresis timer, turn-signal gap reservation and the truck-front rule
//! (plan §3.3).

use crate::core::{DriverParams, LaneId, Rng, VehClass, VehId};

/// Tunables of this model (data, mod-overridable through `params.rs`). Defaults = the research values the
/// doc comments cite.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MobilParams {
    /// Safe deceleration limit imposed on the new follower (m/s²). MOBIL paper, Kesting et al. 2007,
    /// Table 1 (b_safe = 4 m/s²).
    pub b_safe: f32,
    /// Minimum time between two lane changes (s). CHOSEN (not from a paper): about the duration of one
    /// lane change plus settling; stops lane hopping.
    pub hysteresis_s: f32,
    /// Minimum bumper gap to the new leader (m). CHOSEN: about the IDM jam distance s0.
    pub min_gap_front_m: f32,
    /// Minimum bumper gap to the new follower (m). CHOSEN: about the IDM jam distance s0.
    pub min_gap_rear_m: f32,
    /// Assumed length of a truck follower (m): 70 ft tractor-trailer combination (53 ft trailer plus
    /// tractor, FHWA size and weight guidance).
    pub truck_len_m: f32,
    /// Extra margin ahead of a truck (m) on top of its length: the AI never cuts in closer than
    /// truck length + margin (plan §3.3). CHOSEN.
    pub truck_front_margin_m: f32,
    /// Minimum time gap in front of a truck, gap_rear / v_newf (s). CHOSEN (heavy vehicles need more
    /// room to stop; US CDL manuals advise at least 1 s per 10 ft of length plus 1 s).
    pub truck_front_time_gap_s: f32,
    /// Incentive returned for a mandatory change that passes safety (m/s²), so it outranks any
    /// discretionary candidate.
    pub mandatory_incentive: f32,
    /// Keep-right nudge (m/s²) multiplied by `toward_keep_side` and the caller's bias. US rules allow
    /// passing on the right, so this is a small preference, not the European asymmetric rule of
    /// Kesting et al. 2007 sec. 4 (which forbids right overtaking). CHOSEN.
    pub keep_side_gain: f32,
    /// Reservation horizon (s): followers further than this from the gap do not yield. CHOSEN, plan §3.3.
    pub reservation_horizon_s: f32,
    /// Yield probability at politeness 0. CHOSEN, tunable.
    pub yield_p0: f32,
    /// Slope of yield probability per unit politeness (politeness 0..0.5 spans 0.3..1.0). CHOSEN, tunable.
    pub yield_slope: f32,
    /// Hard cap on a yielding follower's deceleration (m/s²); also capped by the driver's b_comf.
    pub max_yield_decel: f32,
}

impl Default for MobilParams {
    fn default() -> Self {
        Self {
            b_safe: 4.0,
            hysteresis_s: 4.0,
            min_gap_front_m: 2.0,
            min_gap_rear_m: 2.0,
            truck_len_m: 21.3,
            truck_front_margin_m: 5.0,
            truck_front_time_gap_s: 1.0,
            mandatory_incentive: 100.0,
            keep_side_gain: 0.1,
            reservation_horizon_s: 3.0,
            yield_p0: 0.3,
            yield_slope: 1.4,
            max_yield_decel: 2.5,
        }
    }
}

/// Accelerations of the three affected vehicles with and without the change, as computed by
/// `idm::accel` by the caller (sim), plus the gaps on the target lane.
#[derive(Clone, Copy, Debug, Default)]
pub struct LcInput {
    pub a_self_now: f32,
    pub a_self_new: f32,
    /// New follower (on target lane) before / after we cut in. None-equivalent: both 0 and `has_new_follower` false.
    pub a_newf_now: f32,
    pub a_newf_new: f32,
    pub has_new_follower: bool,
    /// Old follower (current lane) before / after we leave.
    pub a_oldf_now: f32,
    pub a_oldf_new: f32,
    pub has_old_follower: bool,
    pub gap_front: f32,
    pub gap_rear: f32,
    pub new_follower_class: VehClass,
    pub new_leader_class: VehClass,
    pub self_class: VehClass,
    pub self_len: f32,
    /// Speed of the new follower (m/s) for the truck-front time-gap check; 0 = unknown (check skipped).
    pub v_newf: f32,
    /// +1 = toward the keep-right side (US: right), -1 = away from it.
    pub toward_keep_side: i8,
    /// Seconds since the last lane change.
    pub since_lc: f32,
    /// Mandatory change (route, ramp end): skip incentive, keep safety.
    pub mandatory: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LcDecision {
    Stay,
    /// Change; incentive value (m/s²) for ranking left vs right.
    Change(f32),
}

/// MOBIL decision for one candidate lane (Kesting, Treiber, Helbing 2007, eqs. 1-3).
///
/// Safety: new follower must not brake harder than `b_safe`; both gaps positive; if the new follower is a
/// truck the rear gap must be >= truck length + margin and the time gap long enough.
/// Incentive: (a_self_new - a_self_now) + p (dA_newf + dA_oldf) + bias > threshold.
pub fn decide(cfg: &MobilParams, inp: &LcInput, p: &DriverParams, keep_side_bias: f32) -> LcDecision {
    if inp.gap_front < cfg.min_gap_front_m || inp.gap_rear < cfg.min_gap_rear_m {
        return LcDecision::Stay;
    }
    if inp.has_new_follower {
        if inp.a_newf_new < -cfg.b_safe {
            return LcDecision::Stay;
        }
        if inp.new_follower_class == VehClass::Truck {
            if inp.gap_rear < cfg.truck_len_m + cfg.truck_front_margin_m {
                return LcDecision::Stay;
            }
            if inp.v_newf > 0.1 && inp.gap_rear / inp.v_newf < cfg.truck_front_time_gap_s {
                return LcDecision::Stay;
            }
        }
    }
    if inp.mandatory {
        return LcDecision::Change(cfg.mandatory_incentive);
    }
    if inp.since_lc < cfg.hysteresis_s {
        return LcDecision::Stay;
    }
    let mut d_newf = 0.0;
    if inp.has_new_follower {
        d_newf = inp.a_newf_new - inp.a_newf_now;
    }
    let mut d_oldf = 0.0;
    if inp.has_old_follower {
        d_oldf = inp.a_oldf_new - inp.a_oldf_now;
    }
    let bias = cfg.keep_side_gain * keep_side_bias * f32::from(inp.toward_keep_side);
    let incentive = (inp.a_self_new - inp.a_self_now) + p.politeness * (d_newf + d_oldf) + bias;
    if incentive > p.lc_threshold {
        LcDecision::Change(incentive)
    } else {
        LcDecision::Stay
    }
}

/// A signalled request for a gap on `lane` between s_from and s_to, by vehicle `by`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reservation {
    pub by: VehId,
    pub lane: LaneId,
    pub s_from: f32,
    pub s_to: f32,
    /// Seconds left before it expires.
    pub t_left: f32,
}

/// Fixed-capacity table of active reservations (no allocation in a step).
#[derive(Clone, Debug)]
pub struct Reservations {
    pub items: Vec<Reservation>,
    pub len: usize,
}

impl Reservations {
    pub fn with_capacity(n: usize) -> Self {
        Self { items: vec![Reservation { by: 0, lane: 0, s_from: 0.0, s_to: 0.0, t_left: 0.0 }; n], len: 0 }
    }
    pub fn active(&self) -> &[Reservation] {
        &self.items[..self.len]
    }
    /// Add or refresh `by`'s reservation; false when full.
    pub fn put(&mut self, r: Reservation) -> bool {
        for it in &mut self.items[..self.len] {
            if it.by == r.by {
                *it = r;
                return true;
            }
        }
        if self.len < self.items.len() {
            self.items[self.len] = r;
            self.len += 1;
            true
        } else {
            false
        }
    }
    pub fn clear_by(&mut self, by: VehId) {
        let mut i = 0;
        while i < self.len {
            if self.items[i].by == by {
                self.len -= 1;
                self.items[i] = self.items[self.len];
            } else {
                i += 1;
            }
        }
    }
    /// Age all reservations by dt and drop expired ones.
    pub fn tick(&mut self, dt: f32) {
        let mut i = 0;
        while i < self.len {
            self.items[i].t_left -= dt;
            if self.items[i].t_left <= 0.0 {
                self.len -= 1;
                self.items[i] = self.items[self.len];
            } else {
                i += 1;
            }
        }
    }
}

/// Probability that a follower `time_to_gap` s behind the reserved gap yields: 0 outside
/// [0, horizon], else clamp(yield_p0 + yield_slope x politeness, 0, 1). Shape CHOSEN (courtesy
/// yielding is common but driver-dependent; no single published curve), tunable.
pub fn yield_probability(cfg: &MobilParams, p: &DriverParams, time_to_gap: f32) -> f32 {
    if !(0.0..=cfg.reservation_horizon_s).contains(&time_to_gap) {
        return 0.0;
    }
    (cfg.yield_p0 + cfg.yield_slope * p.politeness).clamp(0.0, 1.0)
}

/// Whether a follower on the reserved lane, `time_to_gap` s behind the reserved gap, yields (eases off to
/// open it). Probability rises with politeness; never beyond ~3 s.
pub fn yields(cfg: &MobilParams, rng: &mut Rng, p: &DriverParams, time_to_gap: f32) -> bool {
    let pr = yield_probability(cfg, p, time_to_gap);
    pr > 0.0 && rng.f32() < pr
}

/// Deceleration (positive m/s²) a yielding follower applies to open the reserved gap: the IDM
/// interaction term (Treiber, Hennecke, Helbing 2000) against a virtual leader at the reserved gap's
/// rear moving at `v_req`, minus the equilibrium share, so it is 0 once the gap is at least the desired
/// gap s*. Clamped to [0, min(max_yield_decel, b_comf)].
pub fn yield_decel(cfg: &MobilParams, p: &DriverParams, gap_to_reserved_rear: f32, v: f32, v_req: f32) -> f32 {
    let gap = gap_to_reserved_rear.max(0.1);
    let s_star = p.s0 + (v * p.t_headway + v * (v - v_req) / (2.0 * (p.a_max * p.b_comf).sqrt())).max(0.0);
    let d = p.a_max * ((s_star / gap).powi(2) - 1.0);
    d.clamp(0.0, cfg.max_yield_decel.min(p.b_comf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drv(pol: f32) -> DriverParams {
        DriverParams { politeness: pol, lc_threshold: 0.2, a_max: 1.4, b_comf: 2.0, s0: 2.0, t_headway: 1.5, ..Default::default() }
    }
    fn good() -> LcInput {
        LcInput {
            a_self_now: -0.5,
            a_self_new: 1.0,
            a_newf_now: 0.0,
            a_newf_new: -1.0,
            has_new_follower: true,
            gap_front: 40.0,
            gap_rear: 30.0,
            since_lc: 20.0,
            ..Default::default()
        }
    }
    fn change(d: LcDecision) -> bool {
        matches!(d, LcDecision::Change(_))
    }

    #[test]
    fn faster_lane_big_gap_changes() {
        let d = decide(&MobilParams::default(), &good(), &drv(0.0), 0.0);
        assert!(change(d));
    }

    #[test]
    fn unsafe_new_follower_stays() {
        let mut i = good();
        i.a_newf_new = -4.5;
        assert_eq!(decide(&MobilParams::default(), &i, &drv(0.0), 0.0), LcDecision::Stay);
        i.a_newf_new = -3.9;
        assert!(change(decide(&MobilParams::default(), &i, &drv(0.0), 0.0)));
    }

    #[test]
    fn politeness_blocks_selfish_change() {
        let mut i = good();
        i.a_self_new = 0.8; // self gain 1.3
        i.a_newf_new = -3.0; // follower loses 3
        let c = MobilParams::default();
        assert!(change(decide(&c, &i, &drv(0.0), 0.0)));
        assert_eq!(decide(&c, &i, &drv(0.5), 0.0), LcDecision::Stay);
    }

    #[test]
    fn truck_front_rule() {
        let c = MobilParams::default();
        let mut i = good();
        i.gap_rear = 15.0;
        assert!(change(decide(&c, &i, &drv(0.2), 0.0)));
        i.new_follower_class = VehClass::Truck;
        assert_eq!(decide(&c, &i, &drv(0.2), 0.0), LcDecision::Stay);
        i.gap_rear = 40.0;
        assert!(change(decide(&c, &i, &drv(0.2), 0.0)));
        i.v_newf = 40.0; // 30 m at 40 m/s = 0.75 s < 1 s
        i.gap_rear = 30.0;
        assert_eq!(decide(&c, &i, &drv(0.2), 0.0), LcDecision::Stay);
    }

    #[test]
    fn hysteresis_blocks_early_change() {
        let c = MobilParams::default();
        let mut i = good();
        i.since_lc = 1.0;
        assert_eq!(decide(&c, &i, &drv(0.0), 0.0), LcDecision::Stay);
        i.since_lc = c.hysteresis_s + 0.1;
        assert!(change(decide(&c, &i, &drv(0.0), 0.0)));
    }

    #[test]
    fn mandatory_ignores_incentive_not_safety() {
        let c = MobilParams::default();
        let mut i = good();
        i.a_self_new = -2.0; // incentive negative
        i.since_lc = 0.0;
        assert_eq!(decide(&c, &i, &drv(0.0), 0.0), LcDecision::Stay);
        i.mandatory = true;
        match decide(&c, &i, &drv(0.0), 0.0) {
            LcDecision::Change(v) => assert!(v >= 10.0),
            LcDecision::Stay => panic!("mandatory should change"),
        }
        i.a_newf_new = -5.0;
        assert_eq!(decide(&c, &i, &drv(0.0), 0.0), LcDecision::Stay);
        i.a_newf_new = 0.0;
        i.gap_front = 0.0;
        assert_eq!(decide(&c, &i, &drv(0.0), 0.0), LcDecision::Stay);
    }

    #[test]
    fn keep_right_bias_nudges() {
        let c = MobilParams::default();
        let mut i = good();
        i.a_self_new = -0.5 + 0.15; // own gain 0.15 < 0.2 threshold; bias 0.1 tips it
        i.toward_keep_side = -1;
        assert_eq!(decide(&c, &i, &drv(0.0), 1.0), LcDecision::Stay);
        i.toward_keep_side = 1;
        assert!(change(decide(&c, &i, &drv(0.0), 1.0)));
    }

    fn res(by: VehId, t: f32) -> Reservation {
        Reservation { by, lane: 1, s_from: 0.0, s_to: 20.0, t_left: t }
    }

    #[test]
    fn reservations_put_refresh_expire_clear() {
        let mut r = Reservations::with_capacity(2);
        assert!(r.put(res(1, 3.0)));
        assert!(r.put(res(2, 1.0)));
        assert!(!r.put(res(3, 3.0)), "full");
        assert!(r.put(Reservation { s_to: 30.0, ..res(1, 3.0) }), "refresh while full");
        assert_eq!(r.active().len(), 2);
        assert_eq!(r.active()[0].s_to, 30.0);
        r.tick(1.5);
        assert_eq!(r.active().len(), 1);
        assert_eq!(r.active()[0].by, 1);
        assert!((r.active()[0].t_left - 1.5).abs() < 1e-6);
        r.put(res(7, 2.0));
        r.clear_by(1);
        assert_eq!(r.active().len(), 1);
        assert_eq!(r.active()[0].by, 7);
        r.clear_by(99);
        r.tick(5.0);
        assert!(r.active().is_empty());
    }

    #[test]
    fn yield_probability_monotone_and_bounded() {
        let c = MobilParams::default();
        let mut last = -1.0;
        for k in 0..=5 {
            let pr = yield_probability(&c, &drv(k as f32 * 0.1), 2.0);
            assert!(pr >= last && (0.0..=1.0).contains(&pr));
            last = pr;
        }
        assert_eq!(yield_probability(&c, &drv(0.5), 3.1), 0.0);
        assert_eq!(yield_probability(&c, &drv(0.5), -0.1), 0.0);
        let mut rng = Rng::new(7);
        let n = 4000;
        let hits = |pol: f32, rng: &mut Rng| (0..n).filter(|_| yields(&c, rng, &drv(pol), 1.0)).count();
        let lo = hits(0.0, &mut rng);
        let hi = hits(0.5, &mut rng);
        assert!(hi > lo);
        assert!((0..n).all(|_| !yields(&c, &mut rng, &drv(0.5), 3.5)));
    }

    #[test]
    fn yield_decel_bounded_and_monotone() {
        let c = MobilParams::default();
        let p = drv(0.3);
        assert_eq!(yield_decel(&c, &p, 200.0, 25.0, 25.0), 0.0);
        let near = yield_decel(&c, &p, 60.0, 25.0, 20.0);
        let nearer = yield_decel(&c, &p, 40.0, 25.0, 20.0);
        assert!(near > 0.0 && nearer >= near, "{near} {nearer}");
        let hard = yield_decel(&c, &p, 0.5, 25.0, 10.0);
        assert!(hard <= p.b_comf && hard <= c.max_yield_decel);
    }
}
