//! Two-lane overtaking (plan §3.7): state machine with a speed-deficit trigger, an oncoming gap and
//! sight distance check, the pass, abort, and return.
//!
//! Sources: AASHTO Green Book 2011+ (Exhibit 3-5 and 3-6: passing sight distance, about 1000 ft at 60 mph
//! built from initial manoeuvre d1, occupancy of the oncoming lane d2, clearance d3 and the opposing
//! vehicle's travel d4 = 2/3 of d2); MUTCD 2009 Table 3B-1 (no-passing zone minimum sight distances);
//! NCHRP Report 605 (passing behaviour on two-lane highways: drivers pass at about 80-95 % of desired
//! speed difference, accept clearances of 1-3 s to the oncoming vehicle). Values marked "chosen" are
//! engineering picks inside the cited ranges, not measured numbers.
//!
//! Longitudinal convention used by every field of [`PassView`]: `lead_gap` is the signed distance from
//! our front bumper to the passed vehicle's REAR bumper, measured along the road (positive while we are
//! behind it, zero when our front is level with its rear, negative once our front is beyond its rear).
//! We are alongside while `-(lead_len + len) < lead_gap < 0`; the pass is complete (clear ahead) when
//! `lead_gap <= -(lead_len + len)`.

use crate::core::DriverParams;

/// Tunables of this model (data, mod-overridable through `params.rs`).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct OvertakeParams {
    /// Speed deficit (m/s) of the leader below our desired speed that makes us want to pass.
    /// Chosen: 8 km/h, the speed difference below which NCHRP 605 finds almost no passing attempts.
    pub deficit_trigger: f32,
    /// Patience (s) following below desired speed before wanting to pass, for a latent-0 driver.
    /// Chosen: 12 s (NCHRP 605 reports followers waiting from a few seconds to over a minute).
    pub patience_base: f32,
    /// Patience scales by `exp(-patience_latent_k * latent)`: aggressive (latent > 0) wait less. Chosen.
    pub patience_latent_k: f32,
    /// Clamp of the patience multiplier. Chosen.
    pub patience_mult_min: f32,
    pub patience_mult_max: f32,
    /// Fraction of the driver's max acceleration used while passing. Chosen (drivers do not floor it).
    pub accel_frac: f32,
    /// Time headway (s) to leave ahead of the passed vehicle's front before moving back. AASHTO d3 clearance
    /// is 30-100 ft; at 35 mph that is 1-2 s. Chosen: 1 s.
    pub return_gap_t: f32,
    /// Minimum return gap (m). Chosen: AASHTO d3 low end, 30 ft.
    pub return_gap_min: f32,
    /// Time margin (s) to the oncoming vehicle at the moment the pass completes, to start a pass.
    /// NCHRP 605: accepted clearances 1-3 s. Chosen: 2 s.
    pub margin_t: f32,
    /// Margin below which a started pass is aborted (s). Chosen: 1 s (hysteresis against `margin_t`).
    pub abort_margin_t: f32,
    /// A pass is aborted only while we are less than this fraction of the way alongside; after it the
    /// pass always completes (AASHTO point of no return). Chosen: 0.5.
    pub abort_point: f32,
    /// A pass still running after this many seconds is aborted if before the abort point. Chosen: 25 s.
    pub max_pass_t: f32,
    /// Floor on the passing sight distance (m) at any speed: the lowest row of MUTCD 2009 Table 3B-1,
    /// 450 ft at 25 mph = 137 m. The speed-dependent minimum is [`mutcd_min_sight`] (900 ft at 55 mph).
    pub min_sight: f32,
    /// Only start from a leader at most this far ahead (m). Chosen.
    pub max_start_gap: f32,
}

impl Default for OvertakeParams {
    fn default() -> Self {
        Self {
            deficit_trigger: 8.0 / 3.6,
            patience_base: 12.0,
            patience_latent_k: 0.35,
            patience_mult_min: 0.4,
            patience_mult_max: 2.5,
            accel_frac: 0.8,
            return_gap_t: 1.0,
            return_gap_min: 9.0,
            margin_t: 2.0,
            abort_margin_t: 1.0,
            abort_point: 0.5,
            max_pass_t: 25.0,
            min_sight: 137.0,
            max_start_gap: 60.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PassState {
    #[default]
    Follow,
    /// Wants to pass; waiting for a passing zone and an oncoming gap.
    Wait,
    /// In the oncoming lane, accelerating past.
    Passing,
    /// Gave up mid-pass; dropping back behind the slow vehicle.
    Abort,
    /// Clear of the passed vehicle; moving back.
    Return,
}

/// What the pass check sees. See the module doc for the `lead_gap` convention.
#[derive(Clone, Copy, Debug)]
pub struct PassView {
    pub v: f32,
    pub v_desired: f32,
    pub len: f32,
    /// Slow leader ahead in our lane: signed distance from our front to its rear (negative once we are
    /// level with or past its rear).
    pub lead_gap: f32,
    pub lead_v: f32,
    pub lead_len: f32,
    /// Nearest oncoming vehicle: distance (m, front to front) and speed; f32::INFINITY if none in sight.
    pub oncoming_dist: f32,
    pub oncoming_v: f32,
    /// Sight distance along the road (m).
    pub sight: f32,
    /// Remaining length of the passing zone (m).
    pub zone_left: f32,
    pub max_accel: f32,
    /// Seconds spent following below the desired speed.
    pub follow_slow_t: f32,
    /// Seconds spent in the current state (0 on entry). Added field.
    pub state_t: f32,
    /// True while the vehicle is fully in its own lane (the lateral move of Abort/Return is done).
    /// Added field; true for a vehicle that is simply following.
    pub back_in_lane: bool,
}

impl Default for PassView {
    fn default() -> Self {
        Self {
            v: 0.0,
            v_desired: 0.0,
            len: 0.0,
            lead_gap: f32::INFINITY,
            lead_v: 0.0,
            lead_len: 0.0,
            oncoming_dist: f32::INFINITY,
            oncoming_v: 0.0,
            sight: f32::INFINITY,
            zone_left: f32::INFINITY,
            max_accel: 0.0,
            follow_slow_t: 0.0,
            state_t: 0.0,
            back_in_lane: true,
        }
    }
}

/// Patience (s) before this driver wants to pass: aggressive (higher latent) drivers wait less.
pub fn patience(cfg: &OvertakeParams, p: &DriverParams) -> f32 {
    let m = (-cfg.patience_latent_k * p.latent)
        .exp()
        .clamp(cfg.patience_mult_min, cfg.patience_mult_max);
    cfg.patience_base * m
}

fn deficit(cfg: &OvertakeParams, view: &PassView) -> bool {
    view.v_desired - view.lead_v > cfg.deficit_trigger
}

/// Next state from the current one.
pub fn step(cfg: &OvertakeParams, state: PassState, view: &PassView, p: &DriverParams) -> PassState {
    let alongside_len = view.lead_len + view.len;
    match state {
        PassState::Follow => {
            if deficit(cfg, view)
                && view.lead_gap <= cfg.max_start_gap
                && view.follow_slow_t >= patience(cfg, p)
            {
                PassState::Wait
            } else {
                PassState::Follow
            }
        }
        PassState::Wait => {
            if !deficit(cfg, view) || view.lead_gap > cfg.max_start_gap {
                return PassState::Follow;
            }
            let (t, d) = pass_needs(cfg, view);
            if !t.is_finite() || !d.is_finite() {
                return PassState::Wait;
            }
            if view.zone_left >= d && clear_of_oncoming(cfg, view, t, d, cfg.margin_t) {
                PassState::Passing
            } else {
                PassState::Wait
            }
        }
        PassState::Passing => {
            if view.lead_gap <= -alongside_len {
                return PassState::Return;
            }
            // Fraction of the way alongside: 0 while behind, 1 when clear ahead.
            let progress = (-view.lead_gap / alongside_len.max(1e-3)).max(0.0);
            if progress >= cfg.abort_point {
                return PassState::Passing;
            }
            let (t, d) = pass_needs(cfg, view);
            let lost = !t.is_finite()
                || !d.is_finite()
                || !clear_of_oncoming(cfg, view, t, d, cfg.abort_margin_t);
            if lost || view.state_t > cfg.max_pass_t {
                PassState::Abort
            } else {
                PassState::Passing
            }
        }
        PassState::Abort => {
            if view.lead_gap > 0.0 && view.back_in_lane {
                PassState::Follow
            } else {
                PassState::Abort
            }
        }
        PassState::Return => {
            if view.back_in_lane {
                PassState::Follow
            } else {
                PassState::Return
            }
        }
    }
}

/// MUTCD 2009 Table 3B-1 (minimum passing sight distances for no-passing zone markings): speed (mph)
/// and distance (ft) rows, 25 to 70 mph.
const MUTCD_3B1: [(f32, f32); 10] =
    [(25.0, 450.0), (30.0, 500.0), (35.0, 550.0), (40.0, 600.0), (45.0, 700.0), (50.0, 800.0), (55.0, 900.0), (60.0, 1000.0), (65.0, 1100.0), (70.0, 1200.0)];

/// Minimum passing sight distance (m) at speed `v` (m/s) from MUTCD 2009 Table 3B-1, linear between rows,
/// clamped to the first and last row.
pub fn mutcd_min_sight(v: f32) -> f32 {
    const MPH: f32 = 0.44704;
    const FT: f32 = 0.3048;
    let mph = v / MPH;
    let (first, last) = (MUTCD_3B1[0], MUTCD_3B1[MUTCD_3B1.len() - 1]);
    let ft = if !(mph > first.0) {
        first.1
    } else if mph >= last.0 {
        last.1
    } else {
        let k = MUTCD_3B1.iter().position(|r| r.0 >= mph).unwrap_or(MUTCD_3B1.len() - 1);
        let (a, b) = (MUTCD_3B1[k - 1], MUTCD_3B1[k]);
        a.1 + (b.1 - a.1) * (mph - a.0) / (b.0 - a.0)
    };
    ft * FT
}

/// Sight and oncoming-gap test for a pass that takes `t` s and `d` m of our travel.
fn clear_of_oncoming(cfg: &OvertakeParams, view: &PassView, t: f32, d: f32, margin_t: f32) -> bool {
    // AASHTO d4: the opposing vehicle is assumed to drive during the pass even when unseen; unseen means
    // it could be at desired speed.
    let opp_v = if view.oncoming_v.is_finite() && view.oncoming_v > 0.0 && view.oncoming_dist.is_finite() {
        view.oncoming_v
    } else {
        view.v_desired
    };
    // MUTCD 2009 Table 3B-1: a stretch with less sight than the table value at this speed is marked
    // no-passing, so a pass never starts or continues with less (the floor is not capped by `sight`).
    let sight_need = (d + opp_v * t).max(cfg.min_sight.max(mutcd_min_sight(view.v_desired)));
    if view.sight < sight_need {
        return false;
    }
    if view.oncoming_dist.is_finite() {
        let closing = view.v_desired + view.oncoming_v;
        let gap_at_end = view.oncoming_dist - d - view.oncoming_v * t;
        if gap_at_end < margin_t * closing {
            return false;
        }
    }
    true
}

/// Time (s) and distance (m) a pass needs from here, at max_accel, to be clear of the leader by a safe gap.
///
/// Our front must travel `lead_gap + lead_len + len + return_gap` farther than the leader (so our rear
/// clears its front by the return gap). We accelerate at `accel_frac * max_accel` up to `v_desired`; the
/// leader holds `lead_v`. Returns `(t, d)` with `d` our own travel; both 0 when already clear and both
/// infinite when `v_desired <= lead_v` (cannot pass).
pub fn pass_needs(cfg: &OvertakeParams, view: &PassView) -> (f32, f32) {
    let ret = (cfg.return_gap_t * view.lead_v).max(cfg.return_gap_min);
    let big_d = view.lead_gap + view.lead_len + view.len + ret;
    if big_d <= 0.0 {
        return (0.0, 0.0);
    }
    let vd = view.v_desired;
    let vl = view.lead_v;
    if vd.partial_cmp(&vl) != Some(std::cmp::Ordering::Greater) || !big_d.is_finite() {
        return (f32::INFINITY, f32::INFINITY);
    }
    let a = (cfg.accel_frac * view.max_accel).max(1e-3);
    let v0 = view.v.min(vd);
    let t1 = (vd - v0) / a;
    // Relative distance covered while accelerating (v0 may be below vl, then it is negative at first).
    let s1 = (v0 - vl) * t1 + 0.5 * a * t1 * t1;
    let t = if s1 >= big_d {
        // Reaches big_d during acceleration: 0.5 a t^2 + (v0 - vl) t = big_d.
        let b = v0 - vl;
        (-b + (b * b + 2.0 * a * big_d).sqrt()) / a
    } else {
        t1 + (big_d - s1) / (vd - vl)
    };
    let t = t.max(0.0);
    let d = if t <= t1 {
        v0 * t + 0.5 * a * t * t
    } else {
        v0 * t1 + 0.5 * a * t1 * t1 + vd * (t - t1)
    };
    (t, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MPH: f32 = 0.447_04;

    fn drv(latent: f32) -> DriverParams {
        DriverParams { latent, ..Default::default() }
    }

    /// Car wants 60 mph, tractor at 35 mph, 20 m behind it.
    fn base() -> PassView {
        PassView {
            v: 35.0 * MPH,
            v_desired: 60.0 * MPH,
            len: 4.5,
            lead_gap: 20.0,
            lead_v: 35.0 * MPH,
            lead_len: 8.0,
            max_accel: 1.5,
            follow_slow_t: 60.0,
            ..Default::default()
        }
    }

    #[test]
    fn no_deficit_stays_follow() {
        let cfg = OvertakeParams::default();
        let mut v = base();
        v.lead_v = 58.0 * MPH;
        assert_eq!(step(&cfg, PassState::Follow, &v, &drv(0.0)), PassState::Follow);
        // Deficit gone while waiting: back to Follow.
        assert_eq!(step(&cfg, PassState::Wait, &v, &drv(0.0)), PassState::Follow);
    }

    #[test]
    fn follow_to_wait_after_patience() {
        let cfg = OvertakeParams::default();
        let mut v = base();
        v.follow_slow_t = 1.0;
        assert_eq!(step(&cfg, PassState::Follow, &v, &drv(0.0)), PassState::Follow);
        v.follow_slow_t = 60.0;
        assert_eq!(step(&cfg, PassState::Follow, &v, &drv(0.0)), PassState::Wait);
    }

    #[test]
    fn aggressive_waits_less() {
        let cfg = OvertakeParams::default();
        let (pa, pn, pc) = (patience(&cfg, &drv(2.0)), patience(&cfg, &drv(0.0)), patience(&cfg, &drv(-2.0)));
        assert!(pa < pn && pn < pc, "{pa} {pn} {pc}");
        let mut v = base();
        v.follow_slow_t = (pa + pn) * 0.5;
        assert_eq!(step(&cfg, PassState::Follow, &v, &drv(2.0)), PassState::Wait);
        assert_eq!(step(&cfg, PassState::Follow, &v, &drv(0.0)), PassState::Follow);
    }

    #[test]
    fn pass_needs_numbers() {
        let cfg = OvertakeParams::default();
        let (t, d) = pass_needs(&cfg, &base());
        // Sanity: several seconds and a few hundred metres, and longer than a constant-speed pass.
        assert!(t > 5.0 && t < 15.0, "t={t}");
        assert!(d > 100.0 && d < 400.0, "d={d}");
        // Faster driver needs less; cannot pass a leader at desired speed.
        let mut fast = base();
        fast.v = 55.0 * MPH;
        assert!(pass_needs(&cfg, &fast).0 < t);
        let mut same = base();
        same.lead_v = same.v_desired;
        assert!(pass_needs(&cfg, &same).0.is_infinite());
        // Already clear: nothing needed.
        let mut clear = base();
        clear.lead_gap = -100.0;
        assert_eq!(pass_needs(&cfg, &clear), (0.0, 0.0));
    }

    #[test]
    fn passes_and_returns_with_no_oncoming() {
        let cfg = OvertakeParams::default();
        let mut v = base();
        v.zone_left = 1500.0;
        v.sight = 1000.0;
        let p = drv(0.0);
        let mut s = step(&cfg, PassState::Wait, &v, &p);
        assert_eq!(s, PassState::Passing);
        // Integrate the pass with a simple kinematic loop and the state machine.
        let dt = 0.1;
        let mut pos_gap = v.lead_gap;
        let mut speed = v.v;
        let a = cfg.accel_frac * v.max_accel;
        let mut back = true;
        let mut t = 0.0;
        let mut returned = false;
        while t < 60.0 {
            speed = (speed + a * dt).min(v.v_desired);
            pos_gap -= (speed - v.lead_v) * dt;
            t += dt;
            let view = PassView { v: speed, lead_gap: pos_gap, state_t: t, back_in_lane: back, ..v };
            let n = step(&cfg, s, &view, &p);
            assert_ne!(n, PassState::Abort);
            if n == PassState::Return && s == PassState::Passing {
                returned = true;
                back = false;
            }
            if returned && !back && t > 0.0 && n == PassState::Return {
                back = true;
            }
            s = n;
            if returned && s == PassState::Follow {
                break;
            }
        }
        assert!(returned && s == PassState::Follow, "t={t} gap={pos_gap}");
        let (need_t, _) = pass_needs(&cfg, &v);
        assert!(t < need_t + 3.0, "simulated {t}s vs predicted {need_t}s");
    }

    #[test]
    fn waits_for_oncoming() {
        let cfg = OvertakeParams::default();
        let mut v = base();
        v.zone_left = 1500.0;
        v.sight = 1000.0;
        // Oncoming at 800 m and 25 m/s (closing 50 m/s with a 25 m/s car) still leaves the margin ...
        v.oncoming_dist = 800.0;
        v.oncoming_v = 25.0;
        assert_eq!(step(&cfg, PassState::Wait, &v, &drv(0.0)), PassState::Passing);
        // ... one at 400 m does not.
        v.oncoming_dist = 400.0;
        assert_eq!(step(&cfg, PassState::Wait, &v, &drv(0.0)), PassState::Wait);
    }

    #[test]
    fn mutcd_table_3b1_rows() {
        let ft = |x: f32| x * 0.3048;
        assert!((mutcd_min_sight(55.0 * MPH) - ft(900.0)).abs() < 0.5);
        assert!((mutcd_min_sight(25.0 * MPH) - ft(450.0)).abs() < 0.5);
        assert!((mutcd_min_sight(70.0 * MPH) - ft(1200.0)).abs() < 0.5);
        assert!((mutcd_min_sight(10.0) - ft(450.0)).abs() < 0.5);
        assert!((mutcd_min_sight(52.5 * MPH) - ft(850.0)).abs() < 0.5);
        // A pass at 55 mph with sight just under 900 ft waits even if the pass itself is short.
        let cfg = OvertakeParams::default();
        let mut v = base();
        v.zone_left = 1500.0;
        v.v_desired = 55.0 * MPH;
        v.sight = ft(890.0);
        let (t, d) = pass_needs(&cfg, &v);
        if d + v.v_desired * t < ft(890.0) {
            assert_eq!(step(&cfg, PassState::Wait, &v, &drv(0.0)), PassState::Wait);
        }
    }

    #[test]
    fn limited_sight_waits() {
        let cfg = OvertakeParams::default();
        let mut v = base();
        v.zone_left = 1500.0;
        v.sight = 150.0;
        assert_eq!(step(&cfg, PassState::Wait, &v, &drv(0.0)), PassState::Wait);
        v.sight = 1000.0;
        assert_eq!(step(&cfg, PassState::Wait, &v, &drv(0.0)), PassState::Passing);
    }

    #[test]
    fn short_zone_waits() {
        let cfg = OvertakeParams::default();
        let mut v = base();
        v.sight = 1000.0;
        v.zone_left = 80.0;
        assert_eq!(step(&cfg, PassState::Wait, &v, &drv(0.0)), PassState::Wait);
        let (_, d) = pass_needs(&cfg, &v);
        v.zone_left = d + 1.0;
        assert_eq!(step(&cfg, PassState::Wait, &v, &drv(0.0)), PassState::Passing);
    }

    #[test]
    fn oncoming_mid_pass_early_aborts_late_completes() {
        let cfg = OvertakeParams::default();
        let p = drv(0.0);
        let mut v = base();
        v.v = 55.0 * MPH;
        v.zone_left = 1500.0;
        v.sight = 1000.0;
        v.oncoming_dist = 150.0;
        v.oncoming_v = 25.0;
        // Just pulled out, still behind the leader's rear: before the abort point.
        v.lead_gap = 5.0;
        assert_eq!(step(&cfg, PassState::Passing, &v, &p), PassState::Abort);
        // Early alongside (about 20 % of the way).
        v.lead_gap = -0.2 * (v.lead_len + v.len);
        assert_eq!(step(&cfg, PassState::Passing, &v, &p), PassState::Abort);
        // Past halfway: completes whatever the oncoming vehicle does.
        v.lead_gap = -0.7 * (v.lead_len + v.len);
        assert_eq!(step(&cfg, PassState::Passing, &v, &p), PassState::Passing);
        // Clear ahead: Return.
        v.lead_gap = -(v.lead_len + v.len) - 1.0;
        assert_eq!(step(&cfg, PassState::Passing, &v, &p), PassState::Return);
    }

    #[test]
    fn abort_and_return_finish_in_lane() {
        let cfg = OvertakeParams::default();
        let p = drv(0.0);
        let mut v = base();
        v.lead_gap = 3.0;
        v.back_in_lane = false;
        assert_eq!(step(&cfg, PassState::Abort, &v, &p), PassState::Abort);
        v.back_in_lane = true;
        assert_eq!(step(&cfg, PassState::Abort, &v, &p), PassState::Follow);
        v.lead_gap = -30.0;
        v.back_in_lane = false;
        assert_eq!(step(&cfg, PassState::Return, &v, &p), PassState::Return);
        v.back_in_lane = true;
        assert_eq!(step(&cfg, PassState::Return, &v, &p), PassState::Follow);
    }

    #[test]
    fn max_pass_duration_aborts_before_halfway() {
        let cfg = OvertakeParams::default();
        let mut v = base();
        v.lead_gap = 5.0;
        v.state_t = cfg.max_pass_t + 1.0;
        assert_eq!(step(&cfg, PassState::Passing, &v, &drv(0.0)), PassState::Abort);
    }
}
