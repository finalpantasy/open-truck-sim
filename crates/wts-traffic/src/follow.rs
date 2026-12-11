//! Following a moving object ahead (spec `traffic.md` 6, part B 4.1).
//!
//! The same rule serves AI vehicles, trains and the player's truck.

use crate::character::Character;
use crate::params as k;
use crate::speed::Plan;

/// The object ahead, as the follower sees it.
#[derive(Clone, Copy, Debug)]
pub struct Lead {
    /// Path distance from the follower's front to the lead's rear clearance
    /// line: the lead's rear bumper minus its `safe_distance`, the articulation
    /// term and the 10 m crash margin (see [`rear_clearance`]).
    pub gap: f32,
    /// Speed and acceleration projected on the follower's heading.
    pub v: f32,
    pub a: f32,
}

/// The extra rear clearance `L_lead` adds beyond the lead's rear bumper:
/// `safe_distance`, `2 (1 - |cos joint|) x length` for an articulated chain,
/// and `ai_safe_distance_crash` when crashed.
pub fn rear_clearance(safe_distance: f32, joint_cos: f32, chain_length: f32, crashed: bool) -> f32 {
    safe_distance + 2.0 * (1.0 - joint_cos.abs()) * chain_length + if crashed { k::AI_SAFE_DISTANCE_CRASH } else { 0.0 }
}

/// What following found, for the overtaking and horn logic.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Outcome {
    /// Held up (bit 30 of the vehicle word): predicted contact within 3.5 s or a gap under 20 m on the raw gap, and
    /// the own mode nibble is 1 or the lead's side value is 0 (traffic-complete 21.4 step 2, 22.1).
    pub held_up: bool,
    /// The lead is under 5 km/h.
    pub stopped_obstacle: bool,
    /// Bit 29, "tight": raw gap g <= 0.6 e (22.1).
    pub tight: bool,
    /// Bit 31, "target lowered" by the time-gap rule (21.4 step 3).
    pub lowered: bool,
}

/// The closest predicted hit among the leaders of one vehicle update (22.1, "closest-hit store"): it starts empty and
/// the time at the largest float at the start of each update.
#[derive(Clone, Copy, Debug)]
pub struct Closest {
    pub time: f32,
    pub stored: bool,
}

impl Default for Closest {
    fn default() -> Closest {
        Closest { time: f32::MAX, stored: false }
    }
}

/// The collision-time solver (traffic-complete 21.3): seconds until the gap `g` closes, `None` for -1.
/// `dv` = lead speed - own speed, `da` = lead acceleration - own acceleration.
pub fn contact_time(g: f32, dv: f32, da: f32) -> Option<f32> {
    if g <= 0.0 {
        return Some(0.0);
    }
    if da >= 0.0 {
        if dv >= 0.0 { None } else { Some(g / -dv) }
    } else {
        let disc = dv * dv - 2.0 * da * g;
        if disc < 0.0 {
            return None;
        }
        Some((-dv - disc.sqrt()) / da)
    }
}

/// Lowers the plan for one lead. `a` is the follower's current acceleration,
/// `w_curve` = 5 x |own lateral offset x own curvature|, `e` the extra margin
/// (0 unless the lead is changing into the own lane). One lead, side value 0, own mode nibble 0: the
/// plain rule of a lead in the own lane.
pub fn follow(plan: &mut Plan, c: &Character, a: f32, lead: &Lead, w_curve: f32, e: f32) -> Outcome {
    follow_leader(plan, c, a, lead, 0, false, w_curve, e, &mut Closest::default())
}

/// The full rule of traffic-complete 21.4 with the corrections of 22.1, for one lead of possibly several.
/// `side` is the lead's side value (0 = in the own lane), `mode1` whether the own mode nibble is 1,
/// `closest` the store shared by all leads of this vehicle's update. Raw gap g = `lead.gap` - stop distance -
/// `w_curve`; g - e is used only for the "6 m" test and the collision request.
#[allow(clippy::too_many_arguments)]
pub fn follow_leader(plan: &mut Plan, c: &Character, a: f32, lead: &Lead, side: i32, mode1: bool, w_curve: f32, e: f32, closest: &mut Closest) -> Outcome {
    let v = plan.speed();
    let g = lead.gap - c.stop_distance() - w_curve;
    let gap_e = g - e;
    let mut out = Outcome { stopped_obstacle: lead.v < k::STOPPED_LEADER, ..Outcome::default() };
    let held_rule = mode1 || side == 0;
    if gap_e <= 0.0 {
        plan.req(if g >= 0.0 { 0.9 * lead.v } else { 0.0 }, 0.0);
        out.held_up = held_rule;
        out.tight = g <= 0.6 * e;
        return out;
    }
    let (dv, da) = (lead.v - v, lead.a - a);
    let t_g = contact_time(g, dv, da);
    out.held_up = (t_g.is_some_and(|t| (0.0..=3.5).contains(&t)) || g < 20.0) && held_rule;
    // Time gap: against the raw gap.
    let dg = (c.spacing_time() * lead.v).max(e);
    if g < 1.3 * dg {
        let vt = if g <= 0.8 * dg { 0.9 * lead.v } else { lead.v };
        if vt < plan.ts {
            plan.ts = vt;
            plan.acc = plan.acc.min(if v <= vt { vt - v } else { -1.0 });
            out.lowered = true;
        }
    }
    // Closest-hit store.
    let better = t_g.is_some_and(|t| t >= 0.0 && t < closest.time);
    if better || !closest.stored {
        closest.stored = true;
        closest.time = t_g.filter(|t| *t >= 0.0).unwrap_or(f32::MAX);
    }
    if !better && gap_e > 6.0 {
        return out;
    }
    if let Some(t) = contact_time(gap_e, dv, da).filter(|t| *t >= 0.0) {
        let s_lead = (0.5 * lead.a * t * t + lead.v * t).max(0.0);
        let kk = if lead.a <= 0.0 { 1.0 } else { 0.6 };
        let v_lead = (lead.v + kk * lead.a * t).max(0.0);
        plan.req(v_lead, s_lead + gap_e);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: Character = Character { s: 0.5, p: 0.5 };

    #[test]
    fn far_faster_lead_changes_nothing() {
        let mut p = Plan::new(25.0, 25.0, &C, 6.0);
        let before = (p.ts, p.acc);
        let o = follow(&mut p, &C, 0.0, &Lead { gap: 300.0, v: 30.0, a: 0.0 }, 0.0, 0.0);
        assert_eq!((p.ts, p.acc), before);
        assert!(!o.held_up && !o.stopped_obstacle);
    }

    #[test]
    fn inside_1_3_time_gaps_matches_the_lead_and_inside_0_8_drops_back() {
        // T = lerp(0.6, 2.0, 0.5) = 1.3 s; lead 20 m/s: Dg = 26 m.
        let stop = C.stop_distance();
        let mut p = Plan::new(25.0, 20.0, &C, 6.0);
        follow(&mut p, &C, 0.0, &Lead { gap: 30.0 + stop, v: 20.0, a: 0.0 }, 0.0, 0.0);
        assert_eq!(p.ts, 20.0);
        let mut p = Plan::new(25.0, 20.0, &C, 6.0);
        follow(&mut p, &C, 0.0, &Lead { gap: 20.0 + stop, v: 20.0, a: 0.0 }, 0.0, 0.0);
        assert!((p.ts - 18.0).abs() < 1e-5);
        assert_eq!(p.acc, -1.0);
        let mut p = Plan::new(25.0, 20.0, &C, 6.0);
        follow(&mut p, &C, 0.0, &Lead { gap: 40.0 + stop, v: 20.0, a: 0.0 }, 0.0, 0.0);
        assert_eq!(p.ts, 25.0, "beyond 1.3 Dg the lane speed stands");
    }

    #[test]
    fn closing_on_a_standing_lead_brakes_to_stop_at_its_rear() {
        let stop = C.stop_distance();
        let mut p = Plan::new(20.0, 20.0, &C, 6.0);
        let o = follow(&mut p, &C, 0.0, &Lead { gap: 50.0 + stop, v: 0.0, a: 0.0 }, 0.0, 0.0);
        assert_eq!(p.ts, 0.0);
        assert!((p.acc + 400.0 / 100.0).abs() < 1e-4, "v2 / 2 gap");
        assert!(o.stopped_obstacle && o.held_up);
    }

    #[test]
    fn overlap_stops_now() {
        let mut p = Plan::new(20.0, 5.0, &C, 6.0);
        follow(&mut p, &C, 0.0, &Lead { gap: 0.0, v: 4.0, a: 0.0 }, 0.0, 0.0);
        assert_eq!(p.ts, 0.0);
        let mut p = Plan::new(20.0, 5.0, &C, 6.0);
        follow(&mut p, &C, 0.0, &Lead { gap: C.stop_distance() + 0.2, v: 4.0, a: 0.0 }, 0.0, 0.5);
        assert!((p.ts - 3.6).abs() < 1e-5);
    }

    #[test]
    fn rear_clearance_terms() {
        assert_eq!(rear_clearance(0.0, 1.0, 15.0, false), 0.0);
        assert_eq!(rear_clearance(1000.0, 1.0, 15.0, true), 1010.0);
        assert!((rear_clearance(0.0, 0.5, 10.0, false) - 10.0).abs() < 1e-6);
    }

    #[test]
    fn contact_time_cases() {
        assert_eq!(contact_time(10.0, -5.0, 0.0), Some(2.0));
        assert_eq!(contact_time(10.0, 5.0, 0.0), None);
        let t = contact_time(10.0, 0.0, -5.0).unwrap();
        assert!((t - 2.0).abs() < 1e-5);
    }
}
