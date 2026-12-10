//! Merging (plan §3.4): ramp vehicles project onto the through lane and pick a gap; through vehicles with
//! a free lane to the left move over, others ease off; zipper merge at lane drops at the taper end.
//!
//! Gap convention: `Neighbor::gap` in a `MergeView` is measured from the merger's projected FRONT bumper:
//! `lead.gap` = merger front to the lead's rear bumper (a plain bumper gap), `lag.gap` = merger front to
//! the lag's front bumper, so the merger's own length is part of it and a long truck has less room left
//! behind it than a car with the same `lag.gap`.
//!
//! Constants marked "chosen" are tuning choices without a single published value; the rest cite sources.

use crate::core::{DriverParams, Neighbor, VehClass};

/// Tunables of this model (data, mod-overridable through `params.rs`).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MergeParams {
    /// Safe braking the lag may be asked for (m/s²). MOBIL b_safe = 4 (Kesting, Treiber, Helbing 2007).
    pub b_safe: f32,
    /// Minimum time gap to the lead after merging (s). Chosen; highD ramp merges show accepted lead gaps
    /// from about 1 s (Krajewski et al. 2018).
    pub min_lead_time: f32,
    /// Minimum time gap the lag keeps behind the merger (s). Chosen; HCM 7th ed. ch. 14 merge critical
    /// gaps are 2 to 3 s measured lag-to-lead, which this splits across lead and lag.
    pub min_lag_time: f32,
    /// Zipper relaxation at the taper end: time gaps shrink to this fraction (lane drop). Chosen.
    pub zipper_factor: f32,
    /// The same for an ordinary ramp, which relaxes less than a signed lane drop. Chosen.
    pub ramp_taper_factor: f32,
    /// Distance from the lane end over which time gaps shrink linearly to the taper factor (m). Chosen.
    pub taper_len: f32,
    /// StopAtEnd starts when dist_to_end falls below stopping distance plus this buffer (m). Chosen.
    pub end_buffer: f32,
    /// A through vehicle reacts to a merger projected within this many seconds of travel (s). Chosen.
    pub courtesy_horizon: f32,
    /// Largest deceleration offered to ease off for a merger (m/s²). Chosen, below MOBIL b_safe and
    /// near comfortable braking (Treiber & Kesting 2013, b about 1.5 to 2).
    pub max_courtesy_decel: f32,
    /// Politeness (MOBIL p, 0 to 0.5) at or above which a driver moves left for a merger when the lane is
    /// free. Chosen; deterministic stand-in for a politeness-scaled probability (no rng here).
    pub move_left_politeness: f32,
    /// Vehicles at least this long count as trucks for the emergency deceleration limit (m).
    pub truck_len: f32,
    /// Acceleration fraction of a_max used to speed up toward a gap. Chosen.
    pub speed_up_frac: f32,
}

impl Default for MergeParams {
    fn default() -> Self {
        Self {
            b_safe: 4.0,
            min_lead_time: 1.0,
            min_lag_time: 1.0,
            zipper_factor: 0.5,
            ramp_taper_factor: 0.7,
            taper_len: 150.0,
            end_buffer: 10.0,
            courtesy_horizon: 4.0,
            max_courtesy_decel: 2.0,
            move_left_politeness: 0.1,
            truck_len: 10.0,
            speed_up_frac: 0.8,
        }
    }
}

/// A merging vehicle's view: its distance to the end of the acceleration lane and the projected
/// neighbours on the target lane (gaps measured from its projected position).
#[derive(Clone, Copy, Debug)]
pub struct MergeView {
    pub v: f32,
    pub len: f32,
    pub dist_to_end: f32,
    pub lead: Option<Neighbor>,
    pub lag: Option<Neighbor>,
    /// Zipper: this is a lane drop, not a ramp.
    pub zipper: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MergeAction {
    /// Take the gap now.
    Go,
    /// Keep going in the acceleration lane, target this acceleration (m/s²) to line up with a gap.
    Adjust(f32),
    /// Running out of lane: stop before its end (last resort, counted as a failure by the harness).
    StopAtEnd(f32),
}

/// Time-gap scale at `dist_to_end`: 1 far from the end, the taper factor at the end.
fn relax(cfg: &MergeParams, view: &MergeView) -> f32 {
    let end = if view.zipper { cfg.zipper_factor } else { cfg.ramp_taper_factor };
    let k = ((cfg.taper_len - view.dist_to_end) / cfg.taper_len.max(1.0)).clamp(0.0, 1.0);
    1.0 + (end - 1.0) * k
}

/// Deceleration (m/s², >= 0) a follower at speed `vf`, `gap` m behind a leader at `vl`, would need so the
/// IDM interaction term is satisfied: a * ((s*/gap)^2 - 1), s* = s0 + vf T + vf dv / (2 sqrt(a b))
/// (Treiber, Hennecke, Helbing 2000), free-road term dropped. Private, independent of idm.rs.
fn decel_needed(vf: f32, vl: f32, gap: f32, t: f32, s0: f32, a: f32, b: f32) -> f32 {
    let dv = vf - vl;
    let s_star = (s0 + vf * t + vf * dv / (2.0 * (a * b).sqrt())).max(s0);
    let r = s_star / gap.max(0.1);
    (a * (r * r - 1.0)).max(0.0)
}

/// Is merging into the gap acceptable now. Returns (lead_ok, lag_ok).
fn feasible(cfg: &MergeParams, view: &MergeView, p: &DriverParams, f: f32) -> (bool, bool) {
    let lead_ok = match &view.lead {
        None => true,
        Some(l) => {
            let need = p.s0
                + view.v * cfg.min_lead_time * f * p.gap_mult
                + (view.v - l.v).max(0.0).powi(2) / (2.0 * p.b_comf.max(0.1));
            l.gap >= need
        }
    };
    let lag_ok = match &view.lag {
        None => true,
        Some(l) => {
            let bumper = l.gap - view.len; // space between lag front and our rear
            let min_gap = p.s0 + l.v * cfg.min_lag_time * f * p.gap_mult;
            bumper >= min_gap
                && decel_needed(l.v, view.v, bumper, cfg.min_lag_time * f, p.s0, p.a_max, p.b_comf)
                    <= cfg.b_safe
        }
    };
    (lead_ok, lag_ok)
}

pub fn ramp_decision(cfg: &MergeParams, view: &MergeView, p: &DriverParams) -> MergeAction {
    let f = relax(cfg, view);
    let (lead_ok, lag_ok) = feasible(cfg, view, p, f);
    if lead_ok && lag_ok {
        return MergeAction::Go;
    }
    // No gap: out of lane?
    let b = p.b_comf.max(0.5);
    let stop_dist = view.v * view.v / (2.0 * b);
    if view.dist_to_end < stop_dist + cfg.end_buffer {
        let class = if view.len >= cfg.truck_len { VehClass::Truck } else { VehClass::Car };
        let room = (view.dist_to_end - p.s0).max(0.5);
        let d = (view.v * view.v / (2.0 * room)).clamp(0.0, class.emergency_decel());
        return MergeAction::StopAtEnd(d);
    }
    let up = (p.a_max * cfg.speed_up_frac).min(p.a_max);
    let down = -p.b_comf;
    // Distance to gain (speed up past the lead) or lose (drop behind the lag) to reach a free gap.
    let pass_lead = view.lead.map(|l| l.gap + l.length + p.s0 + view.v * cfg.min_lag_time * f);
    let drop_lag =
        view.lag.map(|l| (l.gap - view.len).max(0.0) + l.length + p.s0 + l.v * cfg.min_lead_time * f);
    let a = match (lead_ok, lag_ok) {
        // The lead is fine, the lag too close: open the distance to it.
        (true, false) => up,
        // The lag is fine, the lead too close: fall back from it.
        (false, true) => down,
        _ => match (pass_lead, drop_lag) {
            (Some(pl), Some(dl)) => {
                if pl <= dl {
                    up
                } else {
                    down
                }
            }
            (Some(_), None) => up,
            (None, Some(_)) => down,
            (None, None) => 0.0,
        },
    };
    MergeAction::Adjust(a.clamp(-p.b_comf, p.a_max))
}

/// What a through-lane vehicle does about a merging vehicle projected `gap_to_merger` m ahead
/// (negative = beside or behind).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Courtesy {
    None,
    /// Move one lane left (only if MOBIL-safe there; the caller checks).
    MoveLeft,
    /// Ease off with this deceleration (positive m/s²).
    EaseOff(f32),
}

/// Courtesy for a merger projected `merger.gap` m ahead (bumper gap). Deterministic: a driver with
/// politeness >= `move_left_politeness` moves left when the lane is free (the plan's probability scaled
/// by politeness is replaced by this threshold because no rng is available here). Otherwise it eases
/// off by a deceleration proportional to the missing gap and to politeness, capped at
/// `max_courtesy_decel`, harder when the merger is near the end of its lane.
pub fn through_courtesy(
    cfg: &MergeParams,
    v: f32,
    p: &DriverParams,
    merger: &Neighbor,
    merger_dist_to_end: f32,
    left_lane_free: bool,
) -> Courtesy {
    if merger.gap < 0.0 || merger.gap > v.max(1.0) * cfg.courtesy_horizon {
        return Courtesy::None;
    }
    if left_lane_free && p.politeness >= cfg.move_left_politeness {
        return Courtesy::MoveLeft;
    }
    let required = p.s0 + v * cfg.min_lag_time * p.gap_mult;
    if merger.gap >= required {
        return Courtesy::None;
    }
    let deficit = ((required - merger.gap) / required.max(0.1)).clamp(0.0, 1.0);
    let polite = (p.politeness / 0.5).clamp(0.2, 1.0);
    let urgency = if merger_dist_to_end < cfg.taper_len { 1.0 } else { 0.6 };
    Courtesy::EaseOff((cfg.max_courtesy_decel * deficit * polite * urgency).min(cfg.max_courtesy_decel))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drv() -> DriverParams {
        DriverParams {
            t_headway: 1.4,
            s0: 2.0,
            a_max: 1.5,
            b_comf: 2.0,
            politeness: 0.25,
            gap_mult: 1.0,
            v0_factor: 1.0,
            governed: f32::INFINITY,
            ..Default::default()
        }
    }
    fn nb(gap: f32, v: f32, length: f32) -> Neighbor {
        Neighbor { id: 1, gap, v, a: 0.0, class: VehClass::Car, length }
    }
    fn view(len: f32, end: f32, lead: Option<Neighbor>, lag: Option<Neighbor>) -> MergeView {
        MergeView { v: 25.0, len, dist_to_end: end, lead, lag, zipper: false }
    }

    #[test]
    fn big_gap_goes() {
        let v = view(4.5, 200.0, Some(nb(80.0, 25.0, 4.5)), Some(nb(80.0, 25.0, 4.5)));
        assert_eq!(ramp_decision(&MergeParams::default(), &v, &drv()), MergeAction::Go);
        let v = view(4.5, 200.0, None, None);
        assert_eq!(ramp_decision(&MergeParams::default(), &v, &drv()), MergeAction::Go);
    }

    #[test]
    fn close_lag_is_not_go() {
        let v = view(4.5, 200.0, Some(nb(80.0, 25.0, 4.5)), Some(nb(5.0, 25.0, 4.5)));
        assert_ne!(ramp_decision(&MergeParams::default(), &v, &drv()), MergeAction::Go);
    }

    #[test]
    fn never_go_when_lag_must_brake_over_b_safe() {
        let p = drv();
        let cfg = MergeParams::default();
        for lag_gap in (6..120).step_by(3) {
            for lagv in [15.0f32, 25.0, 33.0] {
                let v = view(4.5, 200.0, None, Some(nb(lag_gap as f32, lagv, 4.5)));
                if ramp_decision(&cfg, &v, &p) == MergeAction::Go {
                    let d = decel_needed(
                        lagv,
                        25.0,
                        lag_gap as f32 - 4.5,
                        cfg.min_lag_time,
                        p.s0,
                        p.a_max,
                        p.b_comf,
                    );
                    assert!(d <= cfg.b_safe, "gap {lag_gap} lagv {lagv} decel {d}");
                }
            }
        }
    }

    #[test]
    fn truck_needs_more_room_than_car() {
        let lag = Some(nb(32.0, 25.0, 4.5));
        let car = view(4.5, 200.0, None, lag);
        let truck = view(21.0, 200.0, None, lag);
        assert_eq!(ramp_decision(&MergeParams::default(), &car, &drv()), MergeAction::Go);
        assert_ne!(ramp_decision(&MergeParams::default(), &truck, &drv()), MergeAction::Go);
    }

    #[test]
    fn end_approaching_without_gap_stops() {
        let p = drv();
        let v = MergeView {
            v: 15.0,
            ..view(4.5, 60.0, Some(nb(3.0, 15.0, 4.5)), Some(nb(6.0, 15.0, 4.5)))
        };
        match ramp_decision(&MergeParams::default(), &v, &p) {
            MergeAction::StopAtEnd(d) => {
                assert!(d > 0.0 && d <= VehClass::Car.emergency_decel(), "{d}")
            }
            o => panic!("{o:?}"),
        }
        let t = MergeView { len: 21.0, ..v };
        match ramp_decision(&MergeParams::default(), &t, &p) {
            MergeAction::StopAtEnd(d) => assert!(d <= VehClass::Truck.emergency_decel()),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn adjust_picks_direction() {
        let p = drv();
        let cfg = MergeParams::default();
        // Lag tight, lead far ahead: speed up.
        let v = view(4.5, 300.0, Some(nb(100.0, 25.0, 4.5)), Some(nb(5.0, 25.0, 4.5)));
        match ramp_decision(&cfg, &v, &p) {
            MergeAction::Adjust(a) => assert!(a > 0.0 && a <= p.a_max, "{a}"),
            o => panic!("{o:?}"),
        }
        // Lead tight and slow, lag far behind: slow down.
        let v = view(4.5, 300.0, Some(nb(6.0, 20.0, 4.5)), Some(nb(100.0, 25.0, 4.5)));
        match ramp_decision(&cfg, &v, &p) {
            MergeAction::Adjust(a) => assert!(a < 0.0 && a >= -p.b_comf, "{a}"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn courtesy_cases() {
        let cfg = MergeParams::default();
        let p = drv();
        let near = nb(15.0, 22.0, 4.5);
        assert_eq!(through_courtesy(&cfg, 25.0, &p, &near, 50.0, true), Courtesy::MoveLeft);
        match through_courtesy(&cfg, 25.0, &p, &near, 50.0, false) {
            Courtesy::EaseOff(d) => assert!(d > 0.0 && d <= cfg.max_courtesy_decel, "{d}"),
            o => panic!("{o:?}"),
        }
        let far = nb(200.0, 22.0, 4.5);
        assert_eq!(through_courtesy(&cfg, 25.0, &p, &far, 50.0, true), Courtesy::None);
        let behind = nb(-8.0, 22.0, 4.5);
        assert_eq!(through_courtesy(&cfg, 25.0, &p, &behind, 50.0, true), Courtesy::None);
        let polite = DriverParams { politeness: 0.5, ..p };
        let rude = DriverParams { politeness: 0.02, ..p };
        let d = |q: &DriverParams| match through_courtesy(&cfg, 25.0, q, &near, 50.0, false) {
            Courtesy::EaseOff(d) => d,
            _ => 0.0,
        };
        assert!(d(&polite) > d(&rude));
    }

    #[test]
    fn zipper_accepts_at_taper_what_it_rejects_early() {
        let p = drv();
        let mk = |end: f32| MergeView {
            zipper: true,
            ..view(4.5, end, Some(nb(30.0, 25.0, 4.5)), Some(nb(27.0, 25.0, 4.5)))
        };
        let cfg = MergeParams::default();
        assert_ne!(ramp_decision(&cfg, &mk(350.0), &p), MergeAction::Go);
        assert_eq!(ramp_decision(&cfg, &mk(20.0), &p), MergeAction::Go);
    }
}
