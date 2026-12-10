//! Scenario `complaint`: AI cuts in, rear-ends or fails to yield to the player; fault goes to the AI and the player pays nothing under the realistic preset. WORKER: scenario-complaint. Keep `run`'s signature.

use crate::stats::Metric;

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let _ = (seed, quick);
    Vec::new()
}
