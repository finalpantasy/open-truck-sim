//! The drivable truck.
//!
//! - [`data`]: a stock truck's numbers, read at run time from the player's
//!   game files (`.sii` definitions, chassis and tire models).
//! - [`truck`]: the fixed-step simulation (60 Hz, 3 sub-steps): one chassis
//!   body with our own suspension, tire, powertrain, brake and steering
//!   models, following the M2 drivetrain behavior spec.
//! - [`collision`]: ground collision per sector from `wts_world` packages,
//!   built on background jobs.
//! - [`state`]: the per-tick [`TruckState`] and the replay hash.
//!
//! A frame: [`FrameClock::steps`] says how many ticks to run (at most 7).
//! A tick: `world.poll()`, then `world.view(truck.position())`; when that is
//! `None` a needed sector is still loading and the simulation waits (it does
//! not tick), otherwise `truck.tick(controls, &view)`. The controls must have
//! gone through an input-log frame (`wts_input::InputLog::push`), which is
//! what makes a replay exact.
//!
//! `wts_trace::init` must have run before `Truck::new` (the tick opens a
//! Tracy zone).

pub mod accessory_fields;
pub mod collision;
pub mod controls;
pub mod coupling;
pub mod data;
pub mod mass;
pub mod state;
pub mod tire_slip;
pub mod translated;
pub mod air_brake;
pub mod phys_rules;
pub mod steering;
pub mod phys_partial;
pub mod phys_n7;
pub mod rest_anchor;
pub mod road_bump;
pub mod lift_axle_rules;
pub mod truck_heat;
mod trailer;
pub mod truck;
pub mod anti_slip;
pub mod brake_torque;
mod wheels;
#[cfg(test)]
mod drivetrain_tsv;
pub mod drivetrain_search;
pub mod drivetrain_ctl;
pub mod drivetrain_engine;
pub mod drivetrain_stall;
pub mod drivetrain_window;

pub use collision::{CollisionView, CollisionWorld, Hit, SectorCollision};
pub use data::{TrailerChoice, TrailerSpec, TruckChoice, TruckSpec, trailer_wheel_part};
pub use state::{MAX_WHEELS, ReplayHash, TrailerState, TruckState};
pub use truck::{FrameClock, MAX_STEPS_PER_FRAME, Range, ResumeState, SUBSTEPS, SteeringMode, TICK_HZ, Truck, Tuning};
