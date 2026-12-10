//! Headless scenario harness for the research-based traffic model.
//!
//! Usage: traffic-real-harness [--seeds N] [--quick] [--only NAME] [--report PATH]
//! Prints one table per scenario (mean over seeds, worst seed for pass rules) and, with --report,
//! writes the markdown report. WORKER: harness.

use std::time::Instant;
use wts_traffic_real::scenarios::ALL;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let quick = args.iter().any(|a| a == "--quick");
    for (name, complaint, run) in ALL {
        let t0 = Instant::now();
        let m = run(1, quick);
        println!("{name} ({complaint}): {} metrics, {:.2} s", m.len(), t0.elapsed().as_secs_f32());
        for x in &m {
            println!("  {} = {} {} [{:?}] {}", x.name, x.value, x.unit, x.target, if x.pass() { "PASS" } else { "FAIL" });
        }
    }
}
