//! Every behaviour parameter of the model in one data file, so a mod can override any of them
//! (schema and examples: docs/traffic-modding.md). Defaults are the research values each model's
//! `*Params::default()` documents. A mod file may set any subset: missing keys keep the defaults.
//!
//! File: `traffic_real.json` (JSON object; top-level keys below). Later files override earlier ones key by
//! key (`merge_json`), so a mod stack applies in load order.

use serde::{Deserialize, Serialize};

use crate::avoid::AvoidParams;
use crate::conflict::ConflictParams;
use crate::driver::DriverTable;
use crate::fault::FaultParams;
use crate::idm::IdmParams;
use crate::lod::LodParams;
use crate::merge::MergeParams;
use crate::mobil::MobilParams;
use crate::overtake::OvertakeParams;
use crate::recover::RecoverParams;

/// Which registered implementation runs each replaceable model (see `models.rs`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModelChoice {
    pub follow: String,
    pub lane_change: String,
    pub gap_acceptance: String,
}

impl Default for ModelChoice {
    fn default() -> Self {
        Self { follow: "idm_plus".into(), lane_change: "mobil".into(), gap_acceptance: "hcm".into() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    /// Schema version of the file (this crate writes 1).
    pub version: u32,
    pub models: ModelChoice,
    pub drivers: DriverTable,
    pub idm: IdmParams,
    pub mobil: MobilParams,
    pub merge: MergeParams,
    pub conflict: ConflictParams,
    pub recover: RecoverParams,
    pub lod: LodParams,
    pub overtake: OvertakeParams,
    pub fault: FaultParams,
    pub avoid: AvoidParams,
    /// Multiplier on spawn density (busy preset raises it).
    pub density_scale: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            version: 1,
            models: ModelChoice::default(),
            drivers: DriverTable::default(),
            idm: IdmParams::default(),
            mobil: MobilParams::default(),
            merge: MergeParams::default(),
            conflict: ConflictParams::default(),
            recover: RecoverParams::default(),
            lod: LodParams::default(),
            overtake: OvertakeParams::default(),
            fault: FaultParams::default(),
            avoid: AvoidParams::default(),
            density_scale: 1.0,
        }
    }
}

/// Shipped presets (owner 2026-12-10): each is a layer over the research defaults; a mod file layers on top.
/// `Stock` here only turns the new consequences off; the game picks the stock *model* (crates/wts-traffic)
/// with `traffic_model = stock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Stock,
    Realistic,
    Busy,
}

impl Preset {
    pub fn layer(self) -> &'static str {
        match self {
            Preset::Stock => include_str!("../data/presets/stock.json"),
            Preset::Realistic => include_str!("../data/presets/realistic.json"),
            Preset::Busy => include_str!("../data/presets/busy.json"),
        }
    }
    /// Preset, then mod layers in load order.
    pub fn params<'a>(self, mods: impl IntoIterator<Item = &'a str>) -> Result<Params, String> {
        Params::from_layers(std::iter::once(self.layer()).chain(mods))
    }
}

impl Params {
    /// Defaults with the given JSON layers applied in order (base game file, then mods).
    pub fn from_layers<'a>(layers: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let mut v = serde_json::to_value(Params::default()).map_err(|e| e.to_string())?;
        for (k, text) in layers.into_iter().enumerate() {
            let layer: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("layer {k}: {e}"))?;
            merge_json(&mut v, layer);
        }
        serde_json::from_value(v).map_err(|e| e.to_string())
    }
    /// The full default file (what docs/traffic-modding.md shows and the harness can write out).
    pub fn default_json() -> String {
        serde_json::to_string_pretty(&Params::default()).unwrap_or_default()
    }
}

/// Deep merge: objects merge key by key, anything else (numbers, strings, arrays) is replaced whole.
/// Arrays replace whole so a mod can redefine the driver profile list.
pub fn merge_json(base: &mut serde_json::Value, over: serde_json::Value) {
    match (base, over) {
        (serde_json::Value::Object(b), serde_json::Value::Object(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(slot) => merge_json(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (b, o) => *b = o,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_partial_override() {
        let d = Params::default_json();
        let p = Params::from_layers([d.as_str()]).unwrap();
        assert_eq!(p.models, ModelChoice::default());
        let p = Params::from_layers([r#"{"models":{"follow":"my_follow"}}"#]).unwrap();
        assert_eq!(p.models.follow, "my_follow");
        assert_eq!(p.models.lane_change, "mobil");
        assert!(Params::from_layers(["{not json"]).is_err());
        for pr in [Preset::Stock, Preset::Realistic, Preset::Busy] {
            assert!(pr.params([]).is_ok(), "{pr:?}");
        }
        let s = Preset::Stock.params([]).unwrap();
        assert!(!s.fault.enabled && !s.avoid.enabled);
        // Oracle-proven: stock AI has no yellow rule; yellow counts as red unless it cannot stop.
        assert_eq!(s.conflict.yellow_rule, crate::conflict::YellowRule::TreatAsRed);
        let r = Preset::Realistic.params([]).unwrap();
        assert!(r.fault.enabled && r.avoid.enabled);
        assert_eq!(r.conflict.yellow_rule, crate::conflict::YellowRule::Logistic);
        assert!(Preset::Busy.params([]).unwrap().density_scale > 1.0);
    }
}
