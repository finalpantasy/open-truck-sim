//! Car following: IDM+ (Treiber-Kesting) blended with the constant-acceleration heuristic (CAH) so a
//! vehicle that is cut in on does not overreact, plus look-ahead to the leader's leader, and the
//! power-limited acceleration of heavy trucks (plan §3.1-3.2).
//!
//! Sources (public literature only):
//! - IDM: Treiber, Hennecke, Helbing 2000, "Congested traffic states in empirical observations and
//!   microscopic simulations", Phys. Rev. E 62.
//! - IDM+: Schakel, van Arem, Netten 2010, "Effects of Cooperative Adaptive Cruise Control on traffic
//!   flow stability", ITSC (the min of free and interaction term).
//! - CAH and the ACC blend: Kesting, Treiber, Helbing 2010, "Enhanced intelligent driver model to
//!   access the impact of driving strategies on traffic capacity", Phil. Trans. R. Soc. A 368.
//! - Vehicle road load: standard longitudinal dynamics (rolling resistance + aerodynamic drag + grade).

use crate::core::{DriverParams, Neighbor, VehClass};

/// Tunables of this model (data, mod-overridable through `params.rs`). Defaults = the research values the
/// doc comments cite.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct IdmParams {
    /// Free-acceleration exponent delta (Treiber et al. 2000: 4).
    pub delta: f32,
    /// Coolness factor c of the ACC blend (Kesting et al. 2010: 0.99).
    pub coolness: f32,
    /// Weight of the leader-of-leader term (1 = plain min of both accelerations, 0 = off).
    pub lookahead_weight: f32,
    /// Desired-headway multiplier toward the leader's leader (the second leader is further away, so the
    /// driver wants about twice the time headway; keeps the term quiet at equilibrium spacing).
    pub lookahead_headway_mult: f32,
    /// Rolling resistance coefficient c_rr (radial tyres on asphalt 0.006 to 0.007; Wong, Theory of
    /// Ground Vehicles). Value used for both classes.
    pub crr: f32,
    /// Air density (kg/m³), ISA sea level about 1.2.
    pub air_density: f32,
    /// Drag area Cd*A of a passenger car (m²): Cd 0.30 x A 2.3.
    pub cda_car: f32,
    /// Drag area Cd*A of a tractor-trailer (m²): Cd 0.6 x A 10 (typical class 8 range 6 to 7).
    pub cda_truck: f32,
    /// Drivetrain efficiency (engine to wheels), about 0.85 for a loaded truck driveline.
    pub drivetrain_eff: f32,
    /// Gravity (m/s²).
    pub g: f32,
}

impl Default for IdmParams {
    fn default() -> Self {
        Self {
            delta: 4.0,
            coolness: 0.99,
            lookahead_weight: 1.0,
            lookahead_headway_mult: 2.0,
            crr: 0.006,
            air_density: 1.2,
            cda_car: 0.7,
            cda_truck: 6.0,
            drivetrain_eff: 0.85,
            g: 9.81,
        }
    }
}

/// Physical state of the subject vehicle as the model needs it.
#[derive(Clone, Copy, Debug)]
pub struct Ego {
    pub v: f32,
    /// Desired speed (m/s): driver v0_factor x lane limit, already capped by curve/road rules.
    pub v0: f32,
    pub class: VehClass,
    pub mass: f32,
    pub power: f32,
    /// Road grade as a fraction (0.03 = 3 %), positive uphill.
    pub grade: f32,
}

/// Smallest gap treated as non-overlapping (m); below it the model returns emergency braking.
const MIN_GAP: f32 = 0.01;

/// IDM+ core with a headway multiplier (1 = the driver's T).
fn idm_core(cfg: &IdmParams, ego: &Ego, p: &DriverParams, gap: f32, v_lead: f32, t_mult: f32) -> f32 {
    let v = ego.v.max(0.0);
    let v0 = ego.v0.max(0.1);
    let a = p.a_max.max(0.01);
    let b = p.b_comf.max(0.01);
    let free = 1.0 - (v / v0).powf(cfg.delta);
    if gap <= MIN_GAP {
        return -ego.class.emergency_decel();
    }
    let dv = v - v_lead;
    let s_star = p.s0 + (v * p.t_headway * t_mult + v * dv / (2.0 * (a * b).sqrt())).max(0.0);
    let inter = 1.0 - (s_star / gap) * (s_star / gap);
    a * free.min(inter)
}

/// IDM+ acceleration toward one leader (None = free road). Unclamped: it can be below the physical
/// braking limit, `accel` clamps it.
pub fn idm_plus(cfg: &IdmParams, ego: &Ego, p: &DriverParams, leader: Option<&Neighbor>) -> f32 {
    match leader {
        None => idm_core(cfg, ego, p, f32::INFINITY, ego.v, 1.0),
        Some(l) => idm_core(cfg, ego, p, l.gap, l.v, 1.0),
    }
}

/// Constant-acceleration heuristic acceleration (Kesting-Treiber-Helbing 2010).
pub fn cah(_cfg: &IdmParams, ego: &Ego, p: &DriverParams, leader: &Neighbor) -> f32 {
    let v = ego.v.max(0.0);
    let s = leader.gap;
    if s <= MIN_GAP {
        return -ego.class.emergency_decel();
    }
    let a_lead = leader.a.min(p.a_max);
    let dv = v - leader.v;
    let denom = leader.v * leader.v - 2.0 * s * a_lead;
    if leader.v * dv <= -2.0 * s * a_lead && denom > 1e-3 {
        v * v * a_lead / denom
    } else {
        a_lead - if dv > 0.0 { dv * dv / (2.0 * s) } else { 0.0 }
    }
}

/// ACC blend of Kesting et al. 2010: IDM when it is the milder one, else a mix with CAH that never
/// brakes harder than CAH plus a tanh-limited excess.
fn blend(cfg: &IdmParams, p: &DriverParams, a_idm: f32, a_cah: f32) -> f32 {
    if a_idm >= a_cah {
        a_idm
    } else {
        let b = p.b_comf.max(0.01);
        (1.0 - cfg.coolness) * a_idm + cfg.coolness * (a_cah + b * ((a_idm - a_cah) / b).tanh())
    }
}

/// Full following acceleration: IDM+ / CAH blend (coolness 0.99), leader-of-leader anticipation,
/// truck power cap, clamped to the class emergency deceleration. This is what `sim` calls.
///
/// `leader2.gap` is the bumper gap between `leader` and `leader2` (not from the ego); the total gap to
/// the second leader is `leader.gap + leader.length + leader2.gap`.
pub fn accel(cfg: &IdmParams, ego: &Ego, p: &DriverParams, leader: Option<&Neighbor>, leader2: Option<&Neighbor>) -> f32 {
    let mut a = match leader {
        None => idm_plus(cfg, ego, p, None),
        Some(l) => blend(cfg, p, idm_plus(cfg, ego, p, leader), cah(cfg, ego, p, l)),
    };
    if let (Some(l1), Some(l2)) = (leader, leader2) {
        let total = l1.gap + l1.length + l2.gap;
        let a2 = idm_core(cfg, ego, p, total, l2.v, cfg.lookahead_headway_mult);
        if a2 < a {
            a += cfg.lookahead_weight * (a2 - a);
        }
    }
    if a > 0.0 {
        a = a.min(power_cap(cfg, ego, p.a_max));
    }
    a.max(-ego.class.emergency_decel())
}

/// Most acceleration the engine allows at speed v on a grade (m/s²): min(launch cap, eta P/(m v)) minus
/// grade, rolling and air drag. May be negative (cannot hold speed on the grade).
pub fn power_cap(cfg: &IdmParams, ego: &Ego, launch_cap: f32) -> f32 {
    if ego.mass <= 0.0 || ego.power <= 0.0 {
        return launch_cap;
    }
    let v = ego.v.max(0.0);
    let cda = match ego.class {
        VehClass::Car => cfg.cda_car,
        VehClass::Truck => cfg.cda_truck,
    };
    let traction = launch_cap.min(cfg.drivetrain_eff * ego.power / (ego.mass * v.max(1.0)));
    traction - cfg.g * (ego.grade + cfg.crr) - 0.5 * cfg.air_density * cda * v * v / ego.mass
}

/// Equilibrium bumper gap (m) at speed v for this driver: s0 + v T. This is exact for IDM+: the min of
/// the two terms is zero at s = s*(v) with dv = 0 whenever v < v0 (so no 1/sqrt(1-(v/v0)^delta)
/// correction, unlike plain IDM).
pub fn equilibrium_gap(p: &DriverParams, v: f32) -> f32 {
    p.s0 + v * p.t_headway
}

/// Steady-state speed (m/s) of a free-flowing platoon with bumper gap `gap`, capped at `v0`: the
/// inverse of `equilibrium_gap`, found by bisection (fixed 30 iterations, no allocation). Gap at or
/// below s0 gives 0. The IDM parameters are accepted for models with a v0-dependent equilibrium.
pub fn equilibrium_speed(_cfg: &IdmParams, p: &DriverParams, v0: f32, gap: f32) -> f32 {
    let v0 = v0.max(0.0);
    if equilibrium_gap(p, v0) <= gap {
        return v0;
    }
    let (mut lo, mut hi) = (0.0f32, v0);
    for _ in 0..30 {
        let mid = 0.5 * (lo + hi);
        if equilibrium_gap(p, mid) <= gap {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{CAR_LENGTH, CAR_MASS, CAR_POWER, TRUCK_DESIGN_POWER, TRUCK_MASS};

    fn drv() -> DriverParams {
        DriverParams { t_headway: 1.2, s0: 2.0, a_max: 1.4, b_comf: 2.0, ..Default::default() }
    }
    fn car(v: f32, v0: f32) -> Ego {
        Ego { v, v0, class: VehClass::Car, mass: CAR_MASS, power: CAR_POWER, grade: 0.0 }
    }
    fn truck(v: f32, v0: f32, grade: f32) -> Ego {
        Ego { v, v0, class: VehClass::Truck, mass: TRUCK_MASS, power: TRUCK_DESIGN_POWER, grade }
    }
    fn nb(gap: f32, v: f32, a: f32) -> Neighbor {
        Neighbor { id: 0, gap, v, a, class: VehClass::Car, length: CAR_LENGTH }
    }

    #[test]
    fn free_road_reaches_v0() {
        let (cfg, p) = (IdmParams::default(), drv());
        let (mut v, dt) = (0.0f32, 0.1);
        for _ in 0..1200 {
            let a = accel(&cfg, &car(v, 30.0), &p, None, None);
            v += a * dt;
        }
        assert!((v - 30.0).abs() < 0.1, "{v}");
        assert!(v <= 30.01);
    }

    #[test]
    #[allow(clippy::needless_range_loop)]
    fn platoon_behind_braking_leader_never_collides() {
        let (cfg, p) = (IdmParams::default(), drv());
        let n = 11; // index 0 = leader, 10 followers
        let v_start = 8.0;
        let step = CAR_LENGTH + equilibrium_gap(&p, v_start);
        let mut x: Vec<f32> = (0..n).map(|i| (n - 1 - i) as f32 * step).collect();
        let mut v = vec![v_start; n];
        let mut a = vec![0.0f32; n];
        let dt = 0.1;
        let mut min_gap = f32::INFINITY;
        for k in 0..2400 {
            let t = k as f32 * dt;
            let mut an = vec![0.0f32; n];
            // leader cruises 5 s, then brakes at 3 m/s² to a stop
            an[0] = if t < 5.0 && v[0] > 0.0 { 0.0 } else if v[0] > 0.0 { -3.0 } else { 0.0 };
            for i in 1..n {
                let l1 = nb(x[i - 1] - x[i] - CAR_LENGTH, v[i - 1], a[i - 1]);
                let l2 = (i >= 2).then(|| nb(x[i - 2] - x[i - 1] - CAR_LENGTH, v[i - 2], a[i - 2]));
                an[i] = accel(&cfg, &car(v[i], 30.0), &p, Some(&l1), l2.as_ref());
            }
            for i in 0..n {
                v[i] = (v[i] + an[i] * dt).max(0.0);
                x[i] += v[i] * dt;
                a[i] = an[i];
            }
            for i in 1..n {
                min_gap = min_gap.min(x[i - 1] - x[i] - CAR_LENGTH);
            }
        }
        eprintln!("platoon min gap {min_gap:.2} m, final v {:?}", v.iter().map(|q| (q * 10.0).round() / 10.0).collect::<Vec<_>>());
        assert!(min_gap >= p.s0 * 0.5, "min gap {min_gap}");
        assert!(v.iter().all(|&q| q < 0.05));
    }

    #[test]
    fn steady_following_settles_at_equilibrium_gap() {
        let (cfg, p) = (IdmParams::default(), drv());
        let vl = 25.0;
        let (mut x, mut v) = (0.0f32, 25.0f32);
        let mut xl = 120.0f32;
        let mut gap = 0.0;
        for _ in 0..6000 {
            xl += vl * 0.1;
            gap = xl - x - CAR_LENGTH;
            let a = accel(&cfg, &car(v, 33.0), &p, Some(&nb(gap, vl, 0.0)), None);
            v = (v + a * 0.1).max(0.0);
            x += v * 0.1;
        }
        let eq = equilibrium_gap(&p, 25.0);
        eprintln!("settled gap {gap:.2} m vs equilibrium {eq:.2} m, v {v:.2}");
        assert!((gap - eq).abs() < 0.05 * eq + 0.5, "gap {gap} eq {eq}");
        assert!((v - vl).abs() < 0.1);
    }

    #[test]
    fn cut_in_brakes_much_less_than_plain_idm_plus() {
        let (cfg, p) = (IdmParams::default(), drv());
        let ego = car(25.0, 33.0);
        let l = nb(10.0, 25.0, 0.0);
        let plain = idm_plus(&cfg, &ego, &p, Some(&l));
        let a = accel(&cfg, &ego, &p, Some(&l), None);
        eprintln!("cut-in: idm_plus {plain:.2}, accel {a:.2}");
        assert!(plain < -8.0, "{plain}");
        assert!(a > -3.0 && a < 0.0, "{a}");
    }

    #[test]
    fn design_truck_top_speed_on_3_percent_grade() {
        let cfg = IdmParams::default();
        // Highest speed at which the engine still delivers a >= 0.
        let mut v = 0.0f32;
        while v < 40.0 && power_cap(&cfg, &truck(v + 0.01, 40.0, 0.03), 1.0) > 0.0 {
            v += 0.01;
        }
        eprintln!("design truck top speed on 3 %: {v:.2} m/s = {:.1} mph", v * 2.23694);
        assert!((17.5..=22.0).contains(&v), "{v}");
    }

    fn time_to_60mph(mk: impl Fn(f32) -> Ego) -> f32 {
        let (cfg, p) = (IdmParams::default(), drv());
        let (mut v, mut t) = (0.0f32, 0.0f32);
        while v < 26.8 && t < 1000.0 {
            v += accel(&cfg, &mk(v), &p, None, None) * 0.1;
            t += 0.1;
        }
        t
    }

    #[test]
    fn loaded_truck_is_much_slower_to_60_mph_than_car() {
        let tc = time_to_60mph(|v| car(v, 35.0));
        let tt = time_to_60mph(|v| truck(v, 35.0, 0.0));
        eprintln!("0-60 mph: car {tc:.1} s, design truck {tt:.1} s");
        assert!(tc < 40.0, "{tc}");
        assert!(tt > 3.0 * tc, "{tt} vs {tc}");
    }

    #[test]
    fn emergency_decel_clamp() {
        let (cfg, p) = (IdmParams::default(), drv());
        let l = nb(0.5, 0.0, 0.0);
        assert_eq!(accel(&cfg, &car(30.0, 33.0), &p, Some(&l), None), -9.0);
        assert_eq!(accel(&cfg, &truck(30.0, 33.0, 0.0), &p, Some(&l), None), -7.0);
        // overlapping gap
        assert_eq!(accel(&cfg, &car(10.0, 33.0), &p, Some(&nb(-1.0, 0.0, 0.0)), None), -9.0);
    }

    #[test]
    fn idm_plus_monotone_in_gap_and_speed() {
        let (cfg, p) = (IdmParams::default(), drv());
        let ego = car(20.0, 30.0);
        let a1 = idm_plus(&cfg, &ego, &p, Some(&nb(20.0, 20.0, 0.0)));
        let a2 = idm_plus(&cfg, &ego, &p, Some(&nb(60.0, 20.0, 0.0)));
        assert!(a2 > a1);
        let a3 = idm_plus(&cfg, &car(25.0, 30.0), &p, Some(&nb(40.0, 20.0, 0.0)));
        let a4 = idm_plus(&cfg, &car(15.0, 30.0), &p, Some(&nb(40.0, 20.0, 0.0)));
        assert!(a4 > a3);
    }

    #[test]
    fn equilibrium_speed_inverts_gap() {
        let (cfg, p) = (IdmParams::default(), drv());
        for v in [0.0f32, 5.0, 17.0, 29.0] {
            let g = equilibrium_gap(&p, v);
            assert!((equilibrium_speed(&cfg, &p, 33.0, g) - v).abs() < 1e-3);
        }
        assert_eq!(equilibrium_speed(&cfg, &p, 20.0, 500.0), 20.0);
        assert_eq!(equilibrium_speed(&cfg, &p, 20.0, 1.0), 0.0);
    }
}
