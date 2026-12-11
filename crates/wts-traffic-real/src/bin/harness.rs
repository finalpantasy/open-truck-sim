//! Headless scenario harness for the research-based traffic model.
//!
//! Usage: traffic-real-harness [--seeds N] [--quick] [--only NAME] [--report PATH]
//! Runs each scenario over seeds 1..=N (scenarios in parallel), prints one table per scenario (mean, min,
//! max over seeds; a metric passes only if every seed passes) and, with --report, writes the markdown report.
//! Exit code 0 even with FAILs; 2 on an internal error (bad arguments, a scenario panic, a write failure).

use std::fmt::Write as _;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use wts_traffic_real::scenarios::{RunFn, ALL};
use wts_traffic_real::stats::{mph, Metric, Target};

struct Args {
    seeds: u64,
    quick: bool,
    only: Option<String>,
    report: Option<String>,
}

fn parse_args(a: &[String]) -> Result<Args, String> {
    let mut r = Args { seeds: 5, quick: false, only: None, report: None };
    let mut i = 0;
    while i < a.len() {
        let val = |i: &mut usize, what: &str| -> Result<String, String> {
            *i += 1;
            a.get(*i).cloned().ok_or_else(|| format!("{what} needs a value"))
        };
        match a[i].as_str() {
            "--quick" => r.quick = true,
            "--seeds" => {
                r.seeds = val(&mut i, "--seeds")?.parse().map_err(|_| "--seeds needs a whole number".to_string())?;
                if r.seeds == 0 {
                    return Err("--seeds must be at least 1".into());
                }
            }
            "--only" => r.only = Some(val(&mut i, "--only")?),
            "--report" => r.report = Some(val(&mut i, "--report")?),
            other => return Err(format!("unknown argument {other}")),
        }
        i += 1;
    }
    Ok(r)
}

/// One metric over all seeds.
struct Row {
    name: String,
    unit: &'static str,
    target: Target,
    source: &'static str,
    /// (seed, value) in seed order.
    values: Vec<(u64, f32)>,
}

impl Row {
    fn finite(&self) -> impl Iterator<Item = f32> + '_ {
        self.values.iter().map(|v| v.1).filter(|v| v.is_finite())
    }
    fn mean(&self) -> f32 {
        let (s, n) = self.finite().fold((0.0f64, 0u32), |(s, n), v| (s + v as f64, n + 1));
        if n == 0 { f32::NAN } else { (s / n as f64) as f32 }
    }
    fn min(&self) -> f32 {
        self.finite().fold(f32::NAN, f32::min)
    }
    fn max(&self) -> f32 {
        self.finite().fold(f32::NAN, f32::max)
    }
    /// Seeds that fail, with their values.
    fn failing(&self) -> Vec<(u64, f32)> {
        self.values.iter().copied().filter(|&(_, v)| !(v.is_finite() && self.target.pass(v))).collect()
    }
    fn pass(&self) -> bool {
        self.failing().is_empty()
    }
    /// The failing seed farthest from the target, if any.
    fn worst(&self) -> Option<(u64, f32)> {
        let miss = |v: f32| -> f32 {
            if !v.is_finite() {
                return f32::INFINITY;
            }
            match self.target {
                Target::Range(lo, hi) => (lo - v).max(v - hi).max(0.0),
                Target::AtMost(h) => (v - h).max(0.0),
                Target::AtLeast(l) => (l - v).max(0.0),
                Target::Info => 0.0,
            }
        };
        self.failing().into_iter().max_by(|a, b| miss(a.1).total_cmp(&miss(b.1)))
    }
}

struct Outcome {
    name: &'static str,
    complaint: &'static str,
    secs: f32,
    rows: Vec<Row>,
    error: Option<String>,
}

fn run_scenario(name: &'static str, complaint: &'static str, run: RunFn, seeds: u64, quick: bool) -> Outcome {
    let t0 = Instant::now();
    let mut rows: Vec<Row> = Vec::new();
    let mut error = None;
    for seed in 1..=seeds {
        let res = std::panic::catch_unwind(|| run(seed, quick));
        match res {
            Ok(ms) => {
                for m in ms {
                    add(&mut rows, seed, m);
                }
            }
            Err(e) => {
                let msg = e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned());
                error = Some(format!("seed {seed} panicked: {}", msg.unwrap_or_else(|| "no message".into())));
                break;
            }
        }
    }
    Outcome { name, complaint, secs: t0.elapsed().as_secs_f32(), rows, error }
}

fn add(rows: &mut Vec<Row>, seed: u64, m: Metric) {
    if let Some(r) = rows.iter_mut().find(|r| r.name == m.name) {
        r.values.push((seed, m.value));
    } else {
        rows.push(Row { name: m.name, unit: m.unit, target: m.target, source: m.source, values: vec![(seed, m.value)] });
    }
}

fn num(v: f32) -> String {
    if v.is_nan() {
        "n/a".into()
    } else if v != 0.0 && v.abs() < 0.01 {
        format!("{v:.4}")
    } else if v.abs() >= 1000.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

/// Value with a mph figure next to it when the unit is m/s.
fn val(v: f32, unit: &str) -> String {
    if unit == "m/s" && v.is_finite() {
        format!("{} ({} mph)", num(v), num(mph(v)))
    } else {
        num(v)
    }
}

fn target_str(t: Target, unit: &str) -> String {
    match t {
        Target::Range(lo, hi) => format!("{} to {}", val(lo, unit), val(hi, unit)),
        Target::AtMost(h) => format!("at most {}", val(h, unit)),
        Target::AtLeast(l) => format!("at least {}", val(l, unit)),
        Target::Info => "none (reported)".into(),
    }
}

fn result_str(r: &Row) -> String {
    if matches!(r.target, Target::Info) {
        return "INFO".into();
    }
    match r.worst() {
        None => "PASS".into(),
        Some((seed, v)) => format!("FAIL (worst seed {seed}: {})", val(v, r.unit)),
    }
}

/// (passes, total) over metrics that have a target.
fn counts(o: &Outcome) -> (usize, usize) {
    let judged: Vec<&Row> = o.rows.iter().filter(|r| !matches!(r.target, Target::Info)).collect();
    (judged.iter().filter(|r| r.pass()).count(), judged.len())
}

fn print_table(o: &Outcome, seeds: u64) {
    println!("{} ({}): {} metrics, {} seeds, {:.2} s", o.name, o.complaint, o.rows.len(), seeds, o.secs);
    if let Some(e) = &o.error {
        println!("  ERROR {e}");
    }
    for r in &o.rows {
        println!(
            "  {} | mean {} min {} max {} {} | {} | {}",
            r.name,
            val(r.mean(), r.unit),
            val(r.min(), r.unit),
            val(r.max(), r.unit),
            r.unit,
            target_str(r.target, r.unit),
            result_str(r)
        );
    }
}

fn civil_date(secs: u64) -> String {
    let z = (secs / 86400) as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn git_commit() -> String {
    std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn cell(s: &str) -> String {
    s.replace('|', "/")
}

fn report(outs: &[Outcome], a: &Args, wall: f32) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut s = String::new();
    let _ = writeln!(s, "# Traffic model scenario report\n");
    let _ = writeln!(s, "- Date (UTC): {}", civil_date(now));
    let _ = writeln!(s, "- Commit: {}", git_commit());
    let _ = writeln!(s, "- Seeds: 1 to {} ({} seeds){}", a.seeds, a.seeds, if a.quick { ", quick mode (shortened runs)" } else { "" });
    let _ = writeln!(s, "- Wall time: {wall:.1} s");
    let _ = writeln!(s, "- A metric passes only if every seed passes. Mean, Min and Max are over seeds; Result names the worst failing seed.\n");
    for o in outs.iter().filter(|o| !o.rows.is_empty()) {
        let _ = writeln!(s, "## {}\n", o.name);
        let _ = writeln!(s, "Complaint: {}\n", o.complaint);
        if let Some(e) = &o.error {
            let _ = writeln!(s, "ERROR: {e}\n");
        }
        let _ = writeln!(s, "| Metric | Mean | Min | Max | Unit | Target | Source | Result |");
        let _ = writeln!(s, "|---|---|---|---|---|---|---|---|");
        for r in &o.rows {
            let _ = writeln!(
                s,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                cell(&r.name),
                val(r.mean(), r.unit),
                val(r.min(), r.unit),
                val(r.max(), r.unit),
                r.unit,
                target_str(r.target, r.unit),
                cell(r.source),
                result_str(r)
            );
        }
        s.push('\n');
    }
    let _ = writeln!(s, "## Summary\n");
    let _ = writeln!(s, "| Scenario | Passes / total | Seconds |");
    let _ = writeln!(s, "|---|---|---|");
    let (mut tp, mut tt) = (0, 0);
    for o in outs.iter().filter(|o| !o.rows.is_empty()) {
        let (p, t) = counts(o);
        tp += p;
        tt += t;
        let _ = writeln!(s, "| {} | {p} / {t} | {:.1} |", o.name, o.secs);
    }
    let _ = writeln!(s, "| total | {tp} / {tt} | |\n");
    let _ = writeln!(s, "## Not yet measured\n");
    let empty: Vec<&Outcome> = outs.iter().filter(|o| o.rows.is_empty()).collect();
    if empty.is_empty() {
        let _ = writeln!(s, "None.");
    }
    for o in empty {
        let _ = writeln!(s, "- {}: {}{}", o.name, o.complaint, o.error.as_ref().map(|e| format!(" (error: {e})")).unwrap_or_default());
    }
    s
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\nusage: traffic-real-harness [--seeds N] [--quick] [--only NAME] [--report PATH]");
            std::process::exit(2);
        }
    };
    let list: Vec<_> = ALL.iter().filter(|(n, _, _)| args.only.as_deref().map_or(true, |o| o == *n)).collect();
    if list.is_empty() {
        eprintln!("error: no scenario named {:?}", args.only);
        std::process::exit(2);
    }
    let t0 = Instant::now();
    let outs: Vec<Outcome> = std::thread::scope(|sc| {
        let hs: Vec<_> = list
            .iter()
            .map(|&&(n, c, f)| sc.spawn(move || run_scenario(n, c, f, args.seeds, args.quick)))
            .collect();
        hs.into_iter()
            .zip(&list)
            .map(|(h, &&(n, c, _))| {
                h.join().unwrap_or(Outcome { name: n, complaint: c, secs: 0.0, rows: vec![], error: Some("thread failed".into()) })
            })
            .collect()
    });
    let wall = t0.elapsed().as_secs_f32();
    for o in &outs {
        print_table(o, args.seeds);
    }
    let mut internal = outs.iter().any(|o| o.error.is_some());
    if let Some(p) = &args.report {
        let text = report(&outs, &args, wall);
        if let Some(dir) = std::path::Path::new(p).parent().filter(|d| !d.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(p, text) {
            eprintln!("error: cannot write {p}: {e}");
            internal = true;
        } else {
            println!("report written to {p}");
        }
    }
    if internal {
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_and_dates() {
        let a = parse_args(&["--seeds".into(), "3".into(), "--quick".into()]).unwrap();
        assert!(a.seeds == 3 && a.quick);
        assert!(parse_args(&["--seeds".into()]).is_err());
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(1_796_860_800), "2026-12-10");
    }

    #[test]
    fn worst_seed_fails_row() {
        let mut rows = Vec::new();
        for (seed, v) in [(1, 2.2), (2, 3.5), (3, 2.4)] {
            add(&mut rows, seed, Metric { name: "x".into(), value: v, unit: "s", target: Target::Range(2.1, 2.7), source: "t" });
        }
        assert!(!rows[0].pass());
        assert_eq!(rows[0].worst(), Some((2, 3.5)));
        assert_eq!(rows[0].min(), 2.2);
    }
}
