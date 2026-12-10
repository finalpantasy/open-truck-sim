//! Complaint scenarios (plan §1 and §4) on synthetic roads. Each returns metrics with targets; the
//! harness runs every scenario over several seeds and writes docs/traffic-real-report.md.
//!
//! One file per scenario; each exposes `pub fn run(seed: u64, quick: bool) -> Vec<Metric>`, where `quick`
//! shortens the run for unit tests (under a few seconds in debug).

use crate::stats::Metric;

pub mod allway;
pub mod brakecheck;
pub mod complaint;
pub mod freeway;
pub mod gridlock;
pub mod onramp;
pub mod overtake2;
pub mod roundabout;
pub mod soak;

pub type RunFn = fn(u64, bool) -> Vec<Metric>;

/// (name, complaint it tests, run function).
pub const ALL: &[(&str, &str, RunFn)] = &[
    ("freeway", "8 speed, calibration (highD headways, NHTSA speeds)", freeway::run),
    ("onramp", "1 merges and on-ramps", onramp::run),
    ("brakecheck", "2 brake checks and sudden stops, 6 cutting in", brakecheck::run),
    ("allway", "3 right of way (all-way stop, priority junction)", allway::run),
    ("roundabout", "10 roundabouts", roundabout::run),
    ("gridlock", "5 gridlock and stuck AI", gridlock::run),
    ("overtake2", "9 overtaking on two-lane roads", overtake2::run),
    ("complaint", "crash fault: AI cut-in, rear-end, failed yield against the player", complaint::run),
    ("soak", "M3 one hour, no stuck or crashed cars", soak::run),
];
