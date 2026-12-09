//! In-process cost report: each system's own CPU time, steady under shared-machine load.
//!
//! Wall-clock frame time swings 2x between identical runs when other jobs share the GPU; a
//! zone's own thread CPU time (QueryThreadCycleTime, children taken out) does not. [`enable`]
//! (before [`crate::threads::begin`]) makes the thread accounting keep a histogram of own CPU
//! cycles per call for every zone, preallocated, so nothing allocates inside a frame. After
//! [`crate::threads::report`], [`Cost::from_report`] turns it into one row per system and
//! [`Cost::tsv`] prints it; [`diff`] compares two such files.
//!
//! Rows: scope `main` (the frame thread) or `other` (every other thread, same name summed).
//! calls_per_frame, mean_us / p50_us / p99_us are per call (own CPU, percentiles from 3%-wide
//! buckets), cpu_us_per_frame is the zone's own CPU per frame, share is that over the main
//! thread's CPU per frame (`other` rows can add up past 1). The `(main thread)` row is the
//! main thread's whole CPU per frame.

use crate::threads::{self, Report};
use std::collections::BTreeMap;
use std::fmt::Write;

/// Turns the histogram on for the next [`threads::begin`].
pub fn enable() {
    threads::set_cost(true);
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub scope: String,
    pub system: String,
    pub calls_per_frame: f64,
    pub mean_us: f64,
    pub p50_us: f64,
    pub p99_us: f64,
    pub cpu_us_per_frame: f64,
    pub share: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Cost {
    pub frames: u64,
    pub wall_s: f64,
    pub main_cpu_us_per_frame: f64,
    pub main_ghz: f64,
    pub tsc_ghz: f64,
    pub rows: Vec<Row>,
}

fn quantile_us(buckets: &[u32], total: u64, q: f64, us_per_cycle: f64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let want = ((total as f64 * q).ceil() as u64).max(1);
    let mut seen = 0u64;
    for (i, &n) in buckets.iter().enumerate() {
        seen += n as u64;
        if seen >= want {
            let lo = threads::bucket_low(i) as f64;
            let hi = threads::bucket_low(i + 1) as f64;
            return (lo + hi) * 0.5 * us_per_cycle;
        }
    }
    0.0
}

impl Cost {
    pub fn from_report(r: &Report) -> Cost {
        let frames = r.frames.max(1) as f64;
        let us_per_cycle = if r.cycles_per_s > 0.0 { 1e6 / r.cycles_per_s } else { 0.0 };
        let main_cpu = r.main().map_or(0.0, |m| m.cpu_s) * 1e6 / frames;
        let mut groups: BTreeMap<(bool, &str), (u64, u64, Vec<u32>)> = BTreeMap::new();
        for h in &r.hists {
            let e = groups.entry((h.thread_id == r.main_thread, h.name)).or_insert_with(|| (0, 0, vec![0; h.buckets.len()]));
            e.0 += h.calls;
            e.1 += h.cycles;
            for (a, b) in e.2.iter_mut().zip(&h.buckets) {
                *a += b;
            }
        }
        let mut rows: Vec<Row> = groups
            .into_iter()
            .map(|((main, name), (calls, cycles, b))| {
                let per_frame = cycles as f64 * us_per_cycle / frames;
                Row {
                    scope: if main { "main" } else { "other" }.into(),
                    system: name.into(),
                    calls_per_frame: calls as f64 / frames,
                    mean_us: cycles as f64 * us_per_cycle / calls.max(1) as f64,
                    p50_us: quantile_us(&b, calls, 0.50, us_per_cycle),
                    p99_us: quantile_us(&b, calls, 0.99, us_per_cycle),
                    cpu_us_per_frame: per_frame,
                    share: if main_cpu > 0.0 { per_frame / main_cpu } else { 0.0 },
                }
            })
            .collect();
        rows.sort_by(|a, b| a.scope.cmp(&b.scope).then(b.cpu_us_per_frame.total_cmp(&a.cpu_us_per_frame)).then(a.system.cmp(&b.system)));
        rows.insert(0, Row { scope: "main".into(), system: "(main thread)".into(), calls_per_frame: 1.0, mean_us: main_cpu, p50_us: main_cpu, p99_us: main_cpu, cpu_us_per_frame: main_cpu, share: 1.0 });
        Cost { frames: r.frames, wall_s: r.wall_s, main_cpu_us_per_frame: main_cpu, main_ghz: r.main_ghz, tsc_ghz: r.cycles_per_s * 1e-9, rows }
    }

    /// The machine-readable form: two `#` lines, a header, one tab-separated row per system.
    pub fn tsv(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "# ots-cost v1");
        let _ = writeln!(s, "# frames={} wall_s={:.3} main_cpu_us_per_frame={:.3} main_ghz={:.3} tsc_ghz={:.3}", self.frames, self.wall_s, self.main_cpu_us_per_frame, self.main_ghz, self.tsc_ghz);
        let _ = writeln!(s, "scope\tsystem\tcalls_per_frame\tmean_us\tp50_us\tp99_us\tcpu_us_per_frame\tshare");
        for r in &self.rows {
            let _ = writeln!(s, "{}\t{}\t{:.4}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.5}", r.scope, r.system, r.calls_per_frame, r.mean_us, r.p50_us, r.p99_us, r.cpu_us_per_frame, r.share);
        }
        s
    }

    pub fn parse(text: &str) -> Result<Cost, String> {
        let mut c = Cost::default();
        for line in text.lines() {
            if let Some(m) = line.strip_prefix("# frames=") {
                for kv in m.split_whitespace() {
                    let (k, v) = kv.split_once('=').unwrap_or(("frames", kv));
                    let f: f64 = v.parse().unwrap_or(0.0);
                    match k {
                        "frames" => c.frames = f as u64,
                        "wall_s" => c.wall_s = f,
                        "main_cpu_us_per_frame" => c.main_cpu_us_per_frame = f,
                        "main_ghz" => c.main_ghz = f,
                        "tsc_ghz" => c.tsc_ghz = f,
                        _ => {}
                    }
                }
                continue;
            }
            if line.starts_with('#') || line.starts_with("scope\t") || line.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 8 {
                return Err(format!("bad row (want 8 tab-separated fields): {line}"));
            }
            let n = |i: usize| f[i].parse::<f64>().map_err(|e| format!("{}: {e}", f[i]));
            c.rows.push(Row { scope: f[0].into(), system: f[1].into(), calls_per_frame: n(2)?, mean_us: n(3)?, p50_us: n(4)?, p99_us: n(5)?, cpu_us_per_frame: n(6)?, share: n(7)? });
        }
        if c.rows.is_empty() {
            return Err("no rows: not an ots-cost file".into());
        }
        Ok(c)
    }
}

/// Compares two reports per system. Two runs of one build on a shared machine differ by 20 to 30%
/// in absolute CPU per frame (which core the thread lands on, cache and SMT sharing move every
/// zone together), so the comparison is on `share`, a system's part of the main thread's CPU
/// per frame, which cancels that. A `main` row is flagged when its share moved by more than
/// `pct` percent (relative) and by more than `floor_pp` percentage points of the frame. `other`
/// (async worker) rows are shown unflagged: their per-frame cost follows the frame count. The
/// `(main thread)` row's absolute change is shown unflagged: a speed shift of the whole
/// machine and a real across-the-board change look alike there. The last lines give, per scope,
/// the median and largest relative share move among systems over 2% of the frame: for two runs
/// of one build that is the noise.
pub fn diff(a: &Cost, b: &Cost, pct: f64, floor_pp: f64) -> String {
    let mut s = String::new();
    let key = |r: &Row| (r.scope.clone(), r.system.clone());
    let bm: BTreeMap<_, _> = b.rows.iter().map(|r| (key(r), r)).collect();
    let mut lines: Vec<(f64, String)> = Vec::new();
    let mut flagged = 0;
    let mut big: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for ra in &a.rows {
        let Some(rb) = bm.get(&key(ra)) else { continue };
        if ra.cpu_us_per_frame.max(rb.cpu_us_per_frame) < 1.0 {
            continue;
        }
        let rel = |x: f64, y: f64| if x > 0.0 { 100.0 * (y - x) / x } else { 0.0 };
        let (dus, dsh, dp99) = (rel(ra.cpu_us_per_frame, rb.cpu_us_per_frame), rel(ra.share, rb.share), rel(ra.p99_us, rb.p99_us));
        let counted = ra.scope == "main" && ra.system != "(main thread)";
        if counted && ra.share.min(rb.share) >= 0.02 {
            big.entry(ra.scope.clone()).or_default().push(dsh.abs());
        }
        let flag = counted && dsh.abs() > pct && (rb.share - ra.share).abs() * 100.0 > floor_pp;
        flagged += flag as usize;
        lines.push((if counted { (rb.share - ra.share).abs() } else { 0.0 }, format!("{:<5} {:<38} {:>9.1} {:>9.1} {:>+8.1}% {:>7.2}% {:>7.2}% {:>+8.1}% {:>+8.1}%  {}", ra.scope, ra.system, ra.cpu_us_per_frame, rb.cpu_us_per_frame, dus, ra.share * 100.0, rb.share * 100.0, dsh, dp99, if flag { "CHANGED" } else { "" })));
    }
    let _ = writeln!(s, "cost diff: A {} frames {:.1} s main {:.0} us/frame {:.2} GHz; B {} frames {:.1} s main {:.0} us/frame {:.2} GHz", a.frames, a.wall_s, a.main_cpu_us_per_frame, a.main_ghz, b.frames, b.wall_s, b.main_cpu_us_per_frame, b.main_ghz);
    let _ = writeln!(s, "flag = a main system's share of the frame moved over {pct}% (relative) and over {floor_pp} points");
    let _ = writeln!(s, "{:<5} {:<38} {:>9} {:>9} {:>9} {:>8} {:>8} {:>9} {:>9}", "scope", "system", "A us/fr", "B us/fr", "us %", "A share", "B share", "share %", "p99 %");
    lines.sort_by(|x, y| y.0.total_cmp(&x.0));
    for (_, l) in &lines {
        let _ = writeln!(s, "{l}");
    }
    let _ = writeln!(s, "flagged {flagged} of {} systems", lines.len());
    for (scope, mut v) in big {
        v.sort_by(f64::total_cmp);
        let _ = writeln!(s, "{scope} systems over 2% of the frame: {}, median share move {:.1}%, largest {:.1}%", v.len(), v[v.len() / 2], v[v.len() - 1]);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_ordered_and_narrow() {
        let mut last = 0;
        for c in (0..5_000_000u64).step_by(37) {
            let i = threads::bucket(c);
            assert!(i >= last, "{c}");
            last = i;
            assert!(threads::bucket_low(i) <= c && c < threads::bucket_low(i + 1), "{c} {i}");
            if c > 64 {
                assert!((threads::bucket_low(i + 1) - threads::bucket_low(i)) as f64 / c as f64 <= 0.032);
            }
        }
        assert!(threads::bucket(u64::MAX) < crate::threads::HIST_BUCKETS);
    }

    #[test]
    fn tsv_round_trips_and_diff_flags_a_change() {
        let row = |sys: &str, us: f64| Row { scope: "main".into(), system: sys.into(), calls_per_frame: 1.0, mean_us: us, p50_us: us, p99_us: us * 2.0, cpu_us_per_frame: us, share: us / 500.0 };
        let a = Cost { frames: 10, wall_s: 1.0, main_cpu_us_per_frame: 500.0, main_ghz: 4.0, tsc_ghz: 3.0, rows: vec![row("stream", 100.0), row("draw", 200.0)] };
        let b = Cost { rows: vec![row("stream", 101.0), row("draw", 260.0)], main_cpu_us_per_frame: 500.0, ..a.clone() };
        let back = Cost::parse(&a.tsv()).unwrap();
        assert_eq!(back.frames, 10);
        assert_eq!(back.rows.len(), 2);
        let d = diff(&a, &b, 10.0, 0.3);
        assert!(d.lines().any(|l| l.contains("draw") && l.contains("CHANGED")));
        assert!(!d.lines().any(|l| l.contains("stream") && l.contains("CHANGED")));
    }

    #[test]
    fn zones_get_a_histogram_row() {
        let _l = threads::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
        enable();
        threads::begin();
        for _ in 0..50 {
            let _z = threads::Scope::new("cost-test-zone");
            std::hint::black_box((0..2000u64).sum::<u64>());
            threads::frame();
        }
        let r = threads::report();
        threads::set_cost(false);
        let c = Cost::from_report(&r);
        let row = c.rows.iter().find(|x| x.system == "cost-test-zone").expect("row");
        assert!((row.calls_per_frame - 1.0).abs() < 0.05, "{row:?}");
        assert!(row.p50_us <= row.p99_us && row.p50_us > 0.0, "{row:?}");
    }
}
