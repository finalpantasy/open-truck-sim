//! Replaceable models. Each is a trait; the research implementations are registered under fixed names and
//! `Params::models` picks one by name. A mod (a Rust crate linked into the game, or a later scripting
//! layer) registers its own implementation under a new name and selects it from its data file, without
//! editing this crate. Driver profiles are data (`DriverTable`), so adding a profile needs no code.

use crate::conflict;
use crate::core::{DriverParams, Neighbor};
use crate::idm::{self, Ego};
use crate::mobil::{self, LcDecision, LcInput};
use crate::params::Params;
use crate::road::Movement;

/// Longitudinal following model.
pub trait FollowModel: Send + Sync {
    fn accel(&self, prm: &Params, ego: &Ego, p: &DriverParams, leader: Option<&Neighbor>, leader2: Option<&Neighbor>) -> f32;
}

/// Lane-change decision for one candidate lane.
pub trait LaneChangeModel: Send + Sync {
    fn decide(&self, prm: &Params, inp: &LcInput, p: &DriverParams, keep_side_bias: f32) -> LcDecision;
}

/// Critical gap (s) at an unsignalised conflict.
pub trait GapModel: Send + Sync {
    fn critical_gap(&self, prm: &Params, m: Movement, heavy: bool, grade_pct: f32, p: &DriverParams, wait_s: f32) -> f32;
    fn follow_up(&self, prm: &Params, m: Movement, heavy: bool, p: &DriverParams) -> f32;
}

pub struct IdmPlus;
impl FollowModel for IdmPlus {
    fn accel(&self, prm: &Params, ego: &Ego, p: &DriverParams, l: Option<&Neighbor>, l2: Option<&Neighbor>) -> f32 {
        idm::accel(&prm.idm, ego, p, l, l2)
    }
}

pub struct Mobil;
impl LaneChangeModel for Mobil {
    fn decide(&self, prm: &Params, inp: &LcInput, p: &DriverParams, bias: f32) -> LcDecision {
        mobil::decide(&prm.mobil, inp, p, bias)
    }
}

pub struct Hcm;
impl GapModel for Hcm {
    fn critical_gap(&self, prm: &Params, m: Movement, heavy: bool, g: f32, p: &DriverParams, w: f32) -> f32 {
        conflict::critical_gap(&prm.conflict, m, heavy, g, p, w)
    }
    fn follow_up(&self, prm: &Params, m: Movement, heavy: bool, p: &DriverParams) -> f32 {
        conflict::follow_up(&prm.conflict, m, heavy, p)
    }
}

type Ctor<T> = fn() -> Box<T>;

fn idm_plus() -> Box<dyn FollowModel> {
    Box::new(IdmPlus)
}
fn mobil_model() -> Box<dyn LaneChangeModel> {
    Box::new(Mobil)
}
fn hcm() -> Box<dyn GapModel> {
    Box::new(Hcm)
}

/// Named constructors for each model kind. `Registry::research()` holds the built-ins; mods `add_*`.
pub struct Registry {
    follow: Vec<(&'static str, Ctor<dyn FollowModel>)>,
    lane_change: Vec<(&'static str, Ctor<dyn LaneChangeModel>)>,
    gap: Vec<(&'static str, Ctor<dyn GapModel>)>,
}

/// The chosen implementations, built once per world (dynamic dispatch, no per-step allocation).
pub struct Models {
    pub follow: Box<dyn FollowModel>,
    pub lane_change: Box<dyn LaneChangeModel>,
    pub gap: Box<dyn GapModel>,
}

impl Registry {
    pub fn research() -> Self {
        Self {
            follow: vec![("idm_plus", idm_plus as Ctor<dyn FollowModel>)],
            lane_change: vec![("mobil", mobil_model as Ctor<dyn LaneChangeModel>)],
            gap: vec![("hcm", hcm as Ctor<dyn GapModel>)],
        }
    }
    pub fn add_follow(&mut self, name: &'static str, c: Ctor<dyn FollowModel>) {
        self.follow.push((name, c));
    }
    pub fn add_lane_change(&mut self, name: &'static str, c: Ctor<dyn LaneChangeModel>) {
        self.lane_change.push((name, c));
    }
    pub fn add_gap(&mut self, name: &'static str, c: Ctor<dyn GapModel>) {
        self.gap.push((name, c));
    }
    /// Build the models `prm.models` names; the latest registration of a name wins.
    pub fn build(&self, prm: &Params) -> Result<Models, String> {
        fn pick<T: ?Sized>(v: &[(&'static str, Ctor<T>)], name: &str, kind: &str) -> Result<Box<T>, String> {
            v.iter().rev().find(|(n, _)| *n == name).map(|(_, c)| c()).ok_or_else(|| format!("unknown {kind} model '{name}'"))
        }
        Ok(Models {
            follow: pick(&self.follow, &prm.models.follow, "follow")?,
            lane_change: pick(&self.lane_change, &prm.models.lane_change, "lane_change")?,
            gap: pick(&self.gap, &prm.models.gap_acceptance, "gap_acceptance")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Zero;
    impl FollowModel for Zero {
        fn accel(&self, _: &Params, _: &Ego, _: &DriverParams, _: Option<&Neighbor>, _: Option<&Neighbor>) -> f32 {
            -1.0
        }
    }

    #[test]
    fn mod_can_register_and_select_a_follow_model() {
        let mut r = Registry::research();
        assert!(r.build(&Params::default()).is_ok());
        r.add_follow("zero", || -> Box<dyn FollowModel> { Box::new(Zero) });
        let p = Params::from_layers([r#"{"models":{"follow":"zero"}}"#]).unwrap();
        let m = r.build(&p).unwrap();
        let ego = Ego { v: 0.0, v0: 30.0, class: crate::core::VehClass::Car, mass: 1.0, power: 1.0, grade: 0.0 };
        assert_eq!(m.follow.accel(&p, &ego, &DriverParams::default(), None, None), -1.0);
        let bad = Params::from_layers([r#"{"models":{"follow":"nope"}}"#]).unwrap();
        assert!(r.build(&bad).is_err());
    }
}
