//! Scenario `brakecheck`. WORKER: scenario-brakecheck. Keep `run`'s signature.

use crate::stats::Metric;

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let _ = (seed, quick);
    Vec::new()
}
