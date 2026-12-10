//! `wts-replay`: records one scripted drive in the stock game and replays the same inputs in our sim,
//! then prints where our truck differs (docs: run/done/claude-drive-replay.md, `just replay <recording>`).
//!
//! ```text
//! wts-replay record [NAME]        stock game: fixed save, the script, telemetry at 120 Hz -> run/replay/NAME.rec.jsonl
//! wts-replay run REC [--ots EXE]  our sim: the recorded inputs frame by frame; prints the table, writes REC.diff.csv
//! ```
//! Nothing here tunes our sim: it reports differences. Paths come from `WTS_REPLAY_ROOT` (default
//! A:/dev/world-truck-sim) and `OTS_EXE` (default the `replay` target build).

mod cfg;
mod diff;
mod ours;
mod stock;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use anyhow::{Context, Result, bail};

use diff::{CHANNELS, Ours, divergence_line, first_divergence, Row, Sample, compare, sample_from_json, stock_at};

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

/// The `config` header line of a recording (None for the first, header-less recording).
fn header(path: &str) -> Option<Value> {
    let l = std::fs::read_to_string(path).ok()?.lines().next()?.to_string();
    serde_json::from_str::<Value>(&l).ok()?.get("config").cloned()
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
    let hdr = header(rec_path);
    let (profile, slot) = match &hdr {
        Some(h) => {
            let home = PathBuf::from(h["home"].as_str().context("config: no home")?);
            let p = std::fs::read_dir(home.join("American Truck Simulator/profiles"))?.filter_map(Result::ok).map(|e| e.path()).find(|p| p.is_dir()).context("no profile in the recorded home")?;
            (p, h["slot"].as_str().context("config: no slot")?.to_string())
        }
        None => (profile, "4".to_string()),
    };
    // Same truck, engine, transmission and mode as stock, or a loud list of what differs.
    let mut notes: Vec<String> = vec![];
    if let Some(h) = &hdr {
        println!("stock configuration: {} {} | chassis {} engine {} transmission {} | g_trans {} | trailer {}", h["brand"], h["model"], h["chassis"], h["engine"], h["transmission"], h["cvars"]["g_trans"], h["trailer"]);
        match cfg::ours_config(h) {
            Ok(o) => {
                println!("our sim would load: chassis {} engine {} transmission {}", o["chassis"], o["engine"]["name"], o["transmission"]["name"]);
                notes = cfg::mismatches(h, &o);
            }
            Err(e) => notes.push(format!("our sim cannot load this truck's parts: {e:#}")),
        }
        for n in &notes {
            println!("!! CONFIG MISMATCH !! {n}");
        }
    } else {
        println!("!! this recording has no configuration header: stock truck unknown !!");
        notes.push("no configuration header".into());
    }
    ours::copy_profile(&profile, &work)?;
    let cfg = ours::Cfg {
        ots: ots.or_else(|| std::env::var("OTS_EXE").ok()).unwrap_or_else(|| "A:/dev/wts-targets/replay/release/ots.exe".into()).into(),
        cwd: root,
        profile: work,
        slot,
        port: 48733,
        log: PathBuf::from(format!("{rec_path}.ours.log")),
    };
    let frames = match ours::replay(&cfg, &rec) {
        Ok(f) => f,
        Err(e) => {
            notes.push(format!("our sim did not drive: {e:#}"));
            let sum = json!({ "rec": rec_path, "config": hdr, "notes": notes, "ours_failed": format!("{e:#}"), "rows": [] });
            std::fs::write(format!("{rec_path}.summary.json"), serde_json::to_string_pretty(&sum)?)?;
            for n in &notes {
                println!("!! CONFIG MISMATCH !! {n}");
            }
            return Ok(());
        }
    };
    let mut rows = compare(&rec, &frames);
    std::fs::write(format!("{rec_path}.diff.csv"), csv(&rec, &frames))?;
    println!("stock {:.1} s, {} ticks; ours {} frames at 60 Hz; per-frame values in {rec_path}.diff.csv", rec.last().map_or(0.0, |s| s.t), rec.len(), frames.len());
    let div = first_divergence(&rec, &frames);
    let tbl = table(&mut rows);
    std::fs::write(format!("{rec_path}.table.txt"), &tbl)?;
    let ours_log = std::fs::read_to_string(format!("{rec_path}.ours.log")).unwrap_or_default();
    let ours_trailer = ours_log.lines().find(|l| l.starts_with("trailer:")).unwrap_or("none").to_string();
    let sum = json!({
        "rec": rec_path, "config": hdr, "notes": notes, "ours_trailer": ours_trailer, "first_divergence": div.as_ref().map(|d| json!({ "channel": d.channel, "unit": d.unit, "t": d.t, "tick": d.tick, "stock": d.stock, "ours": d.ours, "tolerance": d.tolerance })), "seconds": rec.last().map_or(0.0, |s| s.t),
        "rows": rows.iter().filter(|r| r.modelled).map(|r| json!({ "channel": r.channel, "unit": r.unit, "max_abs": r.max_abs, "mean_abs": r.mean_abs, "at": r.t })).collect::<Vec<_>>(),
        "unmodelled": rows.iter().filter(|r| !r.modelled).map(|r| r.channel).collect::<Vec<_>>(),
    });
    std::fs::write(format!("{rec_path}.summary.json"), serde_json::to_string_pretty(&sum)?)?;
    println!("rank by the largest difference over the stock channel's span in this drive:\n{tbl}\nours trailer: {ours_trailer}\n{}", divergence_line(&div));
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
        Some("record-set") => {
            // record-set HOME NAME MODES [SAVE_DIR]: one stock session on the profile in HOME, one recording per mode.
            let home = PathBuf::from(a.get(1).context("HOME")?);
            let name = a.get(2).context("NAME")?.clone();
            let modes: Vec<u32> = a.get(3).context("MODES like 3,1,2")?.split(',').filter_map(|m| m.parse().ok()).collect();
            let out = run_dir.join("replay/mx");
            std::fs::create_dir_all(&out)?;
            let save = a.get(4).map_or_else(|| run_dir.join("replay/save4-pristine"), PathBuf::from);
            let p = stock::Paths { rw: run_dir.join("stock-serve/bin/rw-run.exe"), kit: run_dir.join("stock-serve/bin/ots-stock.exe"), home, save, out: out.join(format!("{name}.rec.jsonl")) };
            stock::record_set(&p, &name, &modes, &out)
        }
        Some("variant") => {
            // variant GAME.SII OUT.SII slot=stem ... : swap the truck's engine / transmission accessory.
            let swaps: Vec<(String, String)> = a[3..].iter().filter_map(|x| x.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
            cfg::variant(Path::new(a.get(1).context("GAME.SII")?), Path::new(a.get(2).context("OUT.SII")?), &swaps)
        }
        Some("parts") => cfg::parts(a.get(1).context("TRUCK like volvo.vnl2025")?),
        Some("matrix") => matrix(a.iter().skip(1).find(|x| !x.starts_with("--")).map_or_else(|| run_dir.join("replay/mx"), PathBuf::from), a.iter().any(|x| x == "--full")),
        _ => bail!("usage: wts-replay record [NAME] | record-set HOME NAME MODES [SAVE] | variant IN OUT slot=stem.. | run RECORDING [--ots EXE] | matrix [DIR] [--full]"),
    }
}

/// One summary row per recording (largest difference per channel); `--full` adds each recording's table.
fn matrix(dir: PathBuf, full: bool) -> Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)?.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".summary.json")).collect();
    files.sort();
    if files.is_empty() {
        bail!("no *.summary.json in {} (run `just replay REC` first)", dir.display());
    }
    println!("{:<14} {:<22} {:<16} {:<22} {:<5} {:<9} {:<4} max difference per channel (unit)", "recording", "truck", "engine", "transmission", "mode", "trailer", "cfg!");
    for f in &files {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(f)?)?;
        let c = &v["config"];
        let name = c["name"].as_str().unwrap_or("(no header)");
        let s = |k: &str| c[k].as_str().unwrap_or("?").to_string();
        let truck = format!("{} {}", c["brand"].as_str().unwrap_or("?"), c["model"].as_str().unwrap_or("?"));
        let trailer = c["trailer"]["cargo_kg"].as_f64().map_or("bobtail".to_string(), |k| format!("{k:.0} kg"));
        let failed = v["ours_failed"].as_str().map(|e| format!("OUR SIM DID NOT DRIVE: {}", e.lines().next().unwrap_or("")));
        let ch: Vec<String> = v["rows"].as_array().map(|r| r.iter().map(|x| format!("{} {:.2}", x["channel"].as_str().unwrap_or(""), x["max_abs"].as_f64().unwrap_or(0.0))).collect()).unwrap_or_default();
        let notes: Vec<String> = if c.is_null() { vec!["no configuration header".into()] } else { cfg::ours_config(c).map_or_else(|e| vec![format!("our sim cannot load this truck's parts: {e:#}")], |o| cfg::mismatches(c, &o)) };
        let n = notes.len();
        println!("{:<14} {:<22} {:<16} {:<22} {:<5} {:<9} {:<4} {}", name, truck, s("engine"), s("transmission"), c["cvars"]["g_trans"].as_str().unwrap_or("?"), trailer, n, failed.unwrap_or_else(|| ch.join(", ")));
        if full {
            for note in &notes {
                println!("    ! {note}");
            }
            let t = std::fs::read_to_string(format!("{}.table.txt", v["rec"].as_str().unwrap_or("").to_string())).unwrap_or_default();
            println!("{}", t.lines().map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n"));
        }
    }
    println!("cfg! = number of configuration differences between stock and our sim for that recording (`--full` lists them)");
    Ok(())
}
