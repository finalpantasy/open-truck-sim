//! `wts-replay`: records one scripted drive in the stock game and replays the same inputs in our sim,
//! then prints where our truck differs (docs: run/done/claude-drive-replay.md, `just replay <recording>`).
//!
//! ```text
//! wts-replay record [NAME]        stock game: fixed save, the script, telemetry at 120 Hz -> run/replay/NAME.rec.jsonl
//! wts-replay run REC [--ots EXE]  our sim: the recorded inputs frame by frame; prints the table, writes REC.diff.csv
//! ```
//! Nothing here tunes our sim: it reports differences. Paths come from `WTS_REPLAY_ROOT` (default
//! A:/dev/world-truck-sim) and `OTS_EXE` (default the `replay` target build).

mod diff;
mod ours;
mod stock;

use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use diff::{CHANNELS, Ours, Row, Sample, compare, sample_from_json, stock_at};

fn root() -> PathBuf {
    std::env::var_os("WTS_REPLAY_ROOT").map_or_else(|| PathBuf::from("A:/dev/world-truck-sim"), PathBuf::from)
}

fn load(path: &str) -> Result<Vec<Sample>> {
    let text = std::fs::read_to_string(path).with_context(|| path.to_string())?;
    let v: Vec<Sample> = text.lines().filter_map(|l| serde_json::from_str(l).ok().and_then(|v| sample_from_json(&v))).collect();
    if v.len() < 10 {
        bail!("{path}: no recording");
    }
    Ok(v)
}

fn table(rows: &mut [Row]) -> String {
    rows.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut s = String::from("rank  channel     unit  at s     stock        ours         max diff     mean diff    first >10% of span\n");
    for (i, r) in rows.iter().enumerate() {
        let (ours, max, mean) = if r.modelled { (format!("{:.3}", r.ours), format!("{:.3}", r.max_abs), format!("{:.3}", r.mean_abs)) } else { ("not modelled".into(), "-".into(), "-".into()) };
        let first = r.first_over.map_or("never".into(), |t| format!("{t:.2} s"));
        let _ = writeln!(s, "{:<5} {:<11} {:<5} {:<8.2} {:<12.3} {:<12} {:<12} {:<12} {first}", i + 1, r.channel, r.unit, r.t, r.stock, ours, max, mean);
    }
    s
}

fn csv(rec: &[Sample], ours: &[Ours]) -> String {
    let fuel0 = rec[0].fuel;
    let mut s = String::from("t");
    for (n, ..) in CHANNELS {
        let _ = write!(s, ",{n}_stock,{n}_ours");
    }
    s.push('\n');
    for o in ours {
        let v = diff::channel_values(&stock_at(rec, o.t), fuel0, o);
        let _ = write!(s, "{:.4}", o.t);
        for (st, ou) in v {
            let _ = write!(s, ",{st:.5},{}", ou.map_or(String::new(), |x| format!("{x:.5}")));
        }
        s.push('\n');
    }
    s
}

fn run(rec_path: &str, ots: Option<String>) -> Result<()> {
    let rec = load(rec_path)?;
    let root = root();
    let run = root.join("run");
    let home = run.join("replay-home");
    let profile = std::fs::read_dir(home.join("American Truck Simulator/profiles"))?.filter_map(Result::ok).map(|e| e.path()).find(|p| p.is_dir()).context("no profile in run/replay-home")?;
    let work = run.join("replay/ours-profile");
    ours::copy_profile(&profile, &work)?;
    let cfg = ours::Cfg {
        ots: ots.or_else(|| std::env::var("OTS_EXE").ok()).unwrap_or_else(|| "A:/dev/wts-targets/replay/release/ots.exe".into()).into(),
        cwd: root,
        profile: work,
        slot: "4".into(),
        port: 48733,
        log: PathBuf::from(format!("{rec_path}.ours.log")),
    };
    let frames = ours::replay(&cfg, &rec)?;
    let mut rows = compare(&rec, &frames);
    std::fs::write(format!("{rec_path}.diff.csv"), csv(&rec, &frames))?;
    println!("stock {:.1} s, {} ticks; ours {} frames at 60 Hz; per-frame values in {rec_path}.diff.csv", rec.last().map_or(0.0, |s| s.t), rec.len(), frames.len());
    println!("rank by the largest difference over the stock channel's span in this drive:\n{}", table(&mut rows));
    Ok(())
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let root = root();
    let run_dir = root.join("run");
    match a.first().map(String::as_str) {
        Some("record") => {
            let name = a.get(1).cloned().unwrap_or_else(|| "drive".into());
            std::fs::create_dir_all(run_dir.join("replay"))?;
            let p = stock::Paths {
                rw: run_dir.join("stock-serve/bin/rw-run.exe"),
                kit: run_dir.join("stock-serve/bin/ots-stock.exe"),
                home: run_dir.join("replay-home"),
                save: run_dir.join("replay/save4-pristine"),
                out: run_dir.join(format!("replay/{name}.rec.jsonl")),
            };
            stock::record(&p)
        }
        Some("run") => {
            let rec = a.get(1).context("usage: wts-replay run RECORDING [--ots EXE]")?;
            let ots = a.iter().position(|x| x == "--ots").and_then(|i| a.get(i + 1)).cloned();
            run(rec, ots)
        }
        _ => bail!("usage: wts-replay record [NAME] | run RECORDING [--ots EXE]"),
    }
}
