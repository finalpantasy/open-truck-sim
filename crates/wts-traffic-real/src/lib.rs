//! Research-based AI traffic for Open Truck Sim, the `traffic_model = real` option (plan:
//! docs/traffic-upgrade.md). Stock parity stays in `wts-traffic`; nothing here is a stock rule.
//!
//! Layout: `core` (pool, index, rng), `road` (graphs), one file per model, `sim` (the step that ties
//! them together), `stats` (measurements), `scenarios` (the complaint tests the harness runs).

pub mod avoid;
pub mod conflict;
pub mod core;
pub mod driver;
pub mod fault;
pub mod idm;
pub mod lod;
pub mod merge;
pub mod mobil;
pub mod models;
pub mod overtake;
pub mod params;
pub mod params_check;
pub mod recover;
pub mod road;
pub mod scenarios;
pub mod sim;
pub mod stats;
