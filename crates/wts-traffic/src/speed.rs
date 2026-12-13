//! Target speed, speed requests and the mover (spec `traffic.md` 5.2 to 5.5,
//! part B sections 2 to 4).
//!
//! - [`lane_speed`]: the per-lane speed band `ls`;
//! - [`env_speed`], [`curve_speed`]: requests that lower it;
//! - [`Plan`]: one update's target `ts` and acceleration request `acc`, with
//!   `Req(vt, d)` as [`Plan::req`];
//! - [`Mover`]: integrates the speed toward `ts` with the jerk limits.

use crate::character::Character;
use crate::params as k;

/// One lane's speed-limit inputs. A missing limit is `f32::INFINITY`. All m/s.
#[derive(Clone, Copy, Debug)]
pub struct LaneLimits {
    /// P(default class): the posted car limit (`urban_limit` on urban lanes, else `limit`).
    pub posted_default: f32,
    /// X(default class): the car `max_limit`.
    pub cap_default: f32,
    /// P and X of the vehicle's own speed class.
    pub posted_own: f32,
    pub cap_own: f32,
    pub urban: bool,
    /// 1-based index among the lanes going the same way, 1 = inner (next to the center line).
    pub k: u8,
    /// Lanes going that way.
    pub n: u8,
    /// The lane has no speed class: `ls` is the vehicle's `max_speed`.
    pub no_speed_class: bool,
}

/// The lane speed `ls` (spec 5.2). `rule` is the current `speed_limit` rule
/// value R, `vmax` the vehicle's `max_speed`, `p` its patience.
pub fn lane_speed(l: &LaneLimits, rule: Option<f32>, vmax: f32, p: f32) -> f32 {
    if l.no_speed_class {
        return vmax;
    }
    let [c_lo, c_hi] = k::SPEED_LANE_COEF_RANGE;
    let gap = k::SPEED_LANE_COEF_GAP;
    let n = f32::from(l.n.max(1));
    let kk = f32::from(l.k.clamp(1, l.n.max(1)));
    let d = l.cap_default.min(k::SPEED_LANE_DEFAULT);
    let v = rule.unwrap_or(l.posted_default).min(d);
    let spread = !l.urban || v >= k::SPEED_LANE_INTERVALS_MIN;
    let w = ((c_hi - c_lo) * v - (n - 1.0) * gap * v) / if spread { n } else { 1.0 };
    let mut top = c_hi * v;
    if spread {
        top -= (kk - 1.0) * w;
        if l.k != 1 {
            top -= (kk - 2.0) * gap * v; // part B 2.2 step 5, correction 12-10: (k - 2), zero for lane 2
        }
    }
    let mut low = top - w;
    // 27.92 item 2: the own class enters only through its max_limit; P (R none) is the default (car) class row.
    let m = v.min(l.cap_own);
    let cap = (c_hi * m).min(vmax);
    if cap < top {
        top = cap;
        low = if l.k >= l.n || !spread { m.min(vmax) } else { cap };
    }
    top + p * (low - top)
}

/// The environment's global factors, each 0 to 1 (spec 5.3).
#[derive(Clone, Copy, Debug, Default)]
pub struct Env {
    /// Light: 1 in daylight, 0 at night.
    pub light: f32,
    pub wet: f32,
    pub rain: f32,
    pub fog: f32,
}

impl Env {
    pub const DAY: Env = Env { light: 1.0, wet: 0.0, rain: 0.0, fog: 0.0 };

    /// From sky illuminance (lux), wetness, rain, fog density and the world fog offset.
    pub fn from_weather(lux: f32, wetness: f32, rain: f32, fog_density: f32, fog_offset: f32) -> Env {
        let [l0, l1] = k::ENV_FACTOR_SUNLIGHT.map(f32::log2);
        let [w0, w1] = k::ENV_FACTOR_WETNESS;
        let [r0, r1] = k::ENV_FACTOR_RAIN;
        let [f0, f1] = k::ENV_FACTOR_FOG_DENSITY;
        let off = k::ENV_FACTOR_FOG_OFFSET;
        Env {
            light: ((lux.max(1e-6).log2() - l0) / (l1 - l0)).clamp(0.0, 1.0),
            wet: ((wetness - w0) / (w1 - w0)).clamp(0.0, 1.0),
            rain: ((rain - r0) / (r1 - r0)).clamp(0.0, 1.0),
            fog: ((fog_density - f0) / (f1 - f0)).clamp(0.0, 1.0) * ((off - fog_offset) / off).clamp(0.0, 1.0),
        }
    }

    /// `E_env` for one driver: below 1 slows it down. Rain does not enter.
    pub fn coef(&self, c: &Character) -> f32 {
        let sun = c.sunlight_coef();
        (1.0 + (c.wetness_coef() - 1.0) * self.wet) * (sun + (1.0 - sun) * self.light) * (1.0 + (c.fog_coef() - 1.0) * self.fog)
    }
}

/// The environment's immediate request, if it slows this driver (spec 5.3).
pub fn env_speed(env: &Env, c: &Character, posted_own: f32, cap_own: f32, rule: Option<f32>, vmax: f32) -> Option<f32> {
    let e = env.coef(c);
    if e >= 1.0 {
        return None;
    }
    let mut v0 = posted_own.min(k::SPEED_LANE_DEFAULT);
    if let Some(r) = rule {
        v0 = v0.max(r);
    }
    v0 = v0.min(cap_own);
    Some(((k::SPEED_LANE_COEF_RANGE[1] * v0).min(vmax) * e).max(k::SPEED_FLOOR))
}

/// Grip for the bend speed: `0.8 - 0.24 Wf`, x1.2 for rail vehicles, x0.4 with a trailer chain.
pub fn grip(env: &Env, rail: bool, trailer: bool) -> f32 {
    let mu = 0.8 - 0.24 * env.wet;
    if rail {
        mu * 1.2
    } else if trailer {
        mu * 0.4
    } else {
        mu
    }
}

/// The bend speed at curvature `kappa` (1/m); infinite on a straight.
pub fn curve_speed(mu: f32, kappa: f32, c: &Character) -> f32 {
    if kappa.abs() < 1e-9 {
        return f32::INFINITY;
    }
    (mu * 9.81 / kappa.abs()).sqrt() * c.curvature_coef()
}

/// traffic-complete 21.6 (100 + 3 v, plus 500 m off urban lanes).
/// How far ahead items are gathered: 100 + 3 v, plus 500 m off urban lanes.
pub fn look_ahead(v: f32, urban: bool) -> f32 {
    k::AI_ITEM_CACHE_DISTANCE_MIN + k::AI_ITEM_CACHE_TIME * v + if urban { 0.0 } else { 500.0 }
}

/// One update's target speed and acceleration request (spec 5.4).
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub ts: f32,
    pub acc: f32,
    v: f32,
    /// Planning deceleration: decides only when braking starts.
    b: f32,
}

impl Plan {
    /// `ls` the lane speed, `v` the current speed.
    pub fn new(ls: f32, v: f32, c: &Character, deceleration_limit: f32) -> Plan {
        let acc = if ls >= v { 10.0 * (ls - v) } else { -1.0 };
        Plan { ts: ls, acc, v, b: c.deceleration_coef() * deceleration_limit }
    }

    pub fn speed(&self) -> f32 {
        self.v
    }

    /// `Req(vt, d)`: reach `vt` at `d` meters ahead (`d <= 0`: now).
    pub fn req(&mut self, vt: f32, d: f32) {
        self.req_with(vt, d, false);
    }

    /// `Req` of traffic-complete 20.2 (oracle `trafficdrive-req`, 672 rows): `bit` is the vehicle state bit that drops
    /// the "hold the speed" band (acts only when `d <= S`). The pair it writes replaces ts and acc (not a minimum) and
    /// is written only when its acc is at most the old acc. True when it acted.
    pub fn req_with(&mut self, vt: f32, d: f32, bit: bool) -> bool {
        let v = self.v;
        if d <= 0.0 {
            if vt > self.ts {
                return false;
            }
            let vt = if vt < k::AI_SPEED_THRESHOLD { 0.0 } else { vt };
            self.ts = vt;
            if vt <= v {
                self.acc = 10.0 * (vt - v);
            }
            return true;
        }
        if vt > v {
            return false;
        }
        let s = (v * v - vt * vt) / (2.0 * self.b.max(1e-3));
        if d > if bit { s } else { 2.0 * s } {
            return false;
        }
        let (ts, acc) = if d <= 1.1 * s { (vt, -(v * v - vt * vt) / (2.0 * d)) } else { (v, 0.0) };
        if acc <= self.acc {
            self.ts = ts;
            self.acc = acc;
            return true;
        }
        false
    }
}

/// What the mover needs of the vehicle.
#[derive(Clone, Copy, Debug)]
pub struct Drive {
    /// `engine_power` from the vehicle's definition (about hp; 700 W per unit).
    pub engine_power: f32,
    /// Vehicle plus trailer masses, kg.
    pub mass: f32,
    pub deceleration_limit: f32,
}

impl Drive {
    fn a_eng(&self, v: f32) -> f32 {
        self.engine_power * 700.0 / (v.max(0.1) * self.mass.max(1.0))
    }
}

/// The speed integrator (spec 5.5).
#[derive(Clone, Copy, Debug, Default)]
pub struct Mover {
    pub v: f32,
    pub a: f32,
}

impl Mover {
    /// One step toward `plan.ts`. `grade` is the vertical component of the unit heading (uphill > 0).
    pub fn step(&mut self, plan: &Plan, drive: &Drive, grade: f32, dt: f32) {
        let ts = plan.ts;
        if plan.acc >= 0.0 {
            if self.a < 0.0 {
                self.a = 0.0;
            }
            let g_along = -9.81 * grade * k::VEHICLE_MASS_SLOPE_COEF;
            let mut a_lim = (drive.a_eng(self.v) + g_along - 0.1).min(drive.a_eng(10.0));
            if self.v < k::VEHICLE_MASS_SPEED_MIN && a_lim < 1.0 {
                a_lim = a_lim.max(1.0 - self.v / k::VEHICLE_MASS_SPEED_MIN);
            }
            self.a = (self.a + 4.0 * dt).min(a_lim);
            self.v += self.a * dt;
            if self.v > ts - 0.001 {
                self.v = ts;
                self.a = 0.0;
            }
        } else {
            if self.a > 0.0 {
                self.a = 0.0;
            }
            self.a = plan.acc.max(-drive.deceleration_limit).max(self.a - 9.0 * dt).min(-0.001);
            self.v += self.a * dt;
            if self.v < ts + 0.001 {
                self.v = ts;
                self.a = 0.0;
            }
        }
        self.v = self.v.max(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn look_ahead_is_100_plus_3v_and_500_more_off_urban_lanes() {
        // traffic-complete 21.6
        assert_eq!(look_ahead(10.0, true), 130.0);
        assert_eq!(look_ahead(10.0, false), 630.0);
        assert_eq!(look_ahead(0.0, true), 100.0);
    }


    const MPH: f32 = 0.447_04;

    fn ca_freeway(k: u8, truck: bool) -> LaneLimits {
        let car = 70.0 * MPH;
        let own = if truck { 55.0 * MPH } else { car };
        LaneLimits { posted_default: car, cap_default: f32::INFINITY, posted_own: own, cap_own: if truck { own } else { f32::INFINITY }, urban: false, k, n: 2, no_speed_class: false }
    }

    #[test]
    fn california_freeway_bands_match_the_spec_example() {
        // Part B 2.2 (correction 12-10, gap term (k - 2)): cars 72.3..77.0 mph inner, 67.6..72.3 outer; trucks 60.5 inner, 55..60.5 outer.
        let mph = |v: f32| v / MPH;
        let car = |k, p| mph(lane_speed(&ca_freeway(k, false), None, 60.0, p));
        assert!((car(1, 0.0) - 77.0).abs() < 0.05 && (car(1, 1.0) - 72.3).abs() < 0.05);
        assert!((car(2, 0.0) - 72.3).abs() < 0.05 && (car(2, 1.0) - 67.6).abs() < 0.05);
        let truck = |k, p| mph(lane_speed(&ca_freeway(k, true), None, 60.0, p));
        assert!((truck(1, 0.0) - 60.5).abs() < 0.05 && (truck(1, 1.0) - 60.5).abs() < 0.05);
        assert!((truck(2, 0.0) - 60.5).abs() < 0.05 && (truck(2, 1.0) - 55.0).abs() < 0.05);
    }

    #[test]
    fn slow_urban_lanes_share_one_band() {
        let l = LaneLimits { posted_default: 30.0 * MPH, cap_default: f32::INFINITY, posted_own: 30.0 * MPH, cap_own: f32::INFINITY, urban: true, k: 2, n: 2, no_speed_class: false };
        let one = LaneLimits { k: 1, ..l };
        assert_eq!(lane_speed(&l, None, 60.0, 0.3), lane_speed(&one, None, 60.0, 0.3));
    }

    #[test]
    fn vehicle_max_speed_caps_the_band() {
        let ls = lane_speed(&ca_freeway(1, false), None, 25.0, 0.0);
        assert_eq!(ls, 25.0);
        let free = LaneLimits { no_speed_class: true, ..ca_freeway(1, false) };
        assert_eq!(lane_speed(&free, None, 25.0, 0.5), 25.0);
    }

    #[test]
    fn a_rule_limit_sets_the_reference() {
        let ls = lane_speed(&ca_freeway(1, false), Some(20.0), 60.0, 0.0);
        assert!((ls - 22.0).abs() < 1e-3);
    }

    #[test]
    fn night_slows_with_a_50_kph_floor() {
        let c = Character { s: 1.0, p: 0.0 };
        let night = Env { light: 0.0, ..Env::DAY };
        assert!(env_speed(&Env::DAY, &c, 30.0, f32::INFINITY, None, 60.0).is_none());
        let v = env_speed(&night, &c, 30.0, f32::INFINITY, None, 60.0).unwrap();
        assert!((v - 1.1 * 30.0 * 0.9).abs() < 1e-4);
        assert_eq!(env_speed(&night, &c, 10.0, f32::INFINITY, None, 60.0).unwrap(), k::SPEED_FLOOR);
    }

    #[test]
    fn env_factors_from_weather() {
        let e = Env::from_weather(7000.0, 1.0, 0.8, 0.02, 0.0);
        assert!((e.light - 1.0).abs() < 1e-5 && e.wet == 1.0 && e.rain == 1.0 && e.fog == 1.0);
        let e = Env::from_weather(5.0, 0.1, 0.0, 0.0, 0.0);
        assert!(e.light.abs() < 1e-5 && e.wet == 0.0 && e.fog == 0.0);
    }

    #[test]
    fn bend_speed_uses_grip_and_safety() {
        let c = Character { s: 0.0, p: 0.0 };
        let mu = grip(&Env::DAY, false, false);
        assert!((curve_speed(mu, 0.01, &c) - (0.8f32 * 9.81 / 0.01).sqrt() * 1.1).abs() < 1e-3);
        assert!((grip(&Env { wet: 1.0, ..Env::DAY }, false, true) - 0.56 * 0.4).abs() < 1e-6);
        assert!((grip(&Env::DAY, true, true) - 0.96).abs() < 1e-6);
        assert!(curve_speed(mu, 0.0, &c).is_infinite());
    }

    #[test]
    fn request_braking_starts_at_twice_the_planned_distance() {
        let c = Character { s: 1.0, p: 0.0 };
        // b = 0.1 x 6 = 0.6; from 20 to 0: S = 400 / 1.2 = 333.3.
        let mut p = Plan::new(20.0, 20.0, &c, 6.0);
        p.req(0.0, 700.0);
        assert_eq!((p.ts, p.acc), (20.0, 0.0));
        p.req(0.0, 600.0);
        assert_eq!((p.ts, p.acc), (20.0, 0.0), "between 1.1 S and 2 S: hold");
        let mut p = Plan::new(20.0, 20.0, &c, 6.0);
        p.req(0.0, 300.0);
        assert_eq!(p.ts, 0.0);
        assert!((p.acc + 400.0 / 600.0).abs() < 1e-5, "kinematic v2 / 2d");
    }

    #[test]
    fn immediate_request_below_threshold_stops() {
        let c = Character { s: 0.5, p: 0.5 };
        let mut p = Plan::new(20.0, 10.0, &c, 6.0);
        p.req(0.1, 0.0);
        // traffic-complete 20.2: below 0.2 the request counts as 0, so acc = 10 (0 - v).
        assert!((p.acc - 10.0 * (0.0 - 10.0)).abs() < 1e-4);
        assert_eq!(p.ts, 0.0);
    }

    #[test]
    fn mover_jerk_limits_and_snaps() {
        let c = Character { s: 0.5, p: 0.5 };
        let drive = Drive { engine_power: 150.0, mass: 1500.0, deceleration_limit: 6.0 };
        let mut m = Mover::default();
        let plan = Plan::new(10.0, 0.0, &c, 6.0);
        m.step(&plan, &drive, 0.0, 0.1);
        assert!((m.a - 0.4).abs() < 1e-6, "jerk 4 m/s3");
        for _ in 0..400 {
            let plan = Plan::new(10.0, m.v, &c, 6.0);
            m.step(&plan, &drive, 0.0, 0.1);
        }
        assert_eq!((m.v, m.a), (10.0, 0.0));
        let mut plan = Plan::new(10.0, 10.0, &c, 6.0);
        plan.req(0.0, 0.0);
        m.step(&plan, &drive, 0.0, 0.1);
        assert!((m.a + 0.9).abs() < 1e-6, "jerk 9 m/s3");
        for _ in 0..30 {
            m.step(&plan, &drive, 0.0, 0.1);
        }
        assert!(m.a >= -6.0 - 1e-6);
    }

    #[test]
    fn mover_guarantees_creep_below_5_mps_uphill() {
        let c = Character { s: 0.5, p: 0.5 };
        let weak = Drive { engine_power: 10.0, mass: 40_000.0, deceleration_limit: 6.0 };
        let mut m = Mover { v: 0.0, a: 0.0 };
        for _ in 0..10 {
            let plan = Plan::new(20.0, m.v, &c, 6.0);
            m.step(&plan, &weak, 0.1, 0.1);
        }
        assert!(m.v > 0.5);
    }
}
