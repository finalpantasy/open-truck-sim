//! `play-check <scenario> [--exe ots.exe] [--out DIR] [--timeout S]`
//! Scenarios: `career-two` (both deliveries booked by the explicit `--career-deliver-after` shortcut),
//! `career-two-driven` (delivery 1 by the yard driver, delivery 2 booked).
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use wts_playcheck::{parse_delivery, read_save, verify, Delivery};

const START: i64 = 1500;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let scenario = a.first().cloned().unwrap_or_default();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let target = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "A:/dev/wts-targets/coord".into());
    let exe = PathBuf::from(opt("--exe").unwrap_or(format!("{target}/release/ots.exe")));
    let out = PathBuf::from(opt("--out").unwrap_or(format!("run/playcheck-{scenario}")));
    let timeout: u64 = opt("--timeout").and_then(|s| s.parse().ok()).unwrap_or(540);
    let after = match scenario.as_str() {
        "career-two" => "8,3",
        "career-two-driven" => "-1,3",
        _ => {
            eprintln!("play-check: unknown scenario {scenario:?} (career-two, career-two-driven)");
            std::process::exit(2);
        }
    };
    match run(&exe, &out, after, timeout) {
        Ok(lines) => {
            for l in &lines {
                println!("{l}");
            }
            println!("PLAYCHECK PASS {scenario}");
        }
        Err(e) => {
            eprintln!("PLAYCHECK FAIL {scenario}: {e}");
            std::process::exit(1);
        }
    }
}

/// Starts `ots`, hands each stdout line to `on_line` (return true to stop), kills the child by its own pid at the end.
fn ots(exe: &Path, args: &[String], log: &Path, limit: Duration, mut on_line: impl FnMut(&str) -> bool) -> Result<bool, String> {
    let mut child = Command::new(exe).args(args).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    let out = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(|l| { let _ = tx.send(l); }));
    let start = Instant::now();
    let mut text = String::new();
    let mut stopped = false;
    while start.elapsed() < limit {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(l) => {
                text.push_str(&l);
                text.push('\n');
                if on_line(&l) {
                    stopped = true;
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::write(log, text);
    Ok(stopped)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let t = to.join(e.file_name());
        if e.file_type()?.is_dir() { copy_dir(&e.path(), &t)?; } else { std::fs::copy(e.path(), t)?; }
    }
    Ok(())
}

fn run(exe: &Path, out: &Path, after: &str, timeout: u64) -> Result<Vec<String>, String> {
    let _ = std::fs::remove_dir_all(out);
    let (profiles, shots) = (out.join("profiles"), out.join("shots"));
    std::fs::create_dir_all(&shots).map_err(|e| e.to_string())?;
    let new = wts_save::profile::NewProfile { name: "Play Check".into(), face: 0, male: true, map_path: "/map/usa.mbd".into() };
    let profile = wts_save::profile::Profile::create(&profiles, &new, 1_700_000_000).map_err(|e| format!("profile: {e}"))?;
    profile.set_brand("peterbilt_389").map_err(|e| format!("brand: {e}"))?;
    let dir = profile.dir.display().to_string();
    let s = |v: &str| v.to_string();
    let args: Vec<String> = ["play", "--profile", &dir, "--econ", "--first-job", "--city", "bakersfield", "--seed", "1", "--time", "10:00", "--career", "bakersfield", "--rules", "--career-profile", &dir, "--career-auto", "--career-deliver-after", after, "--script", "--shots", &shots.display().to_string(), "--hidden", "--mute", "--deadline", &timeout.to_string()]
        .iter().map(|x| s(x)).collect();
    let mut report = vec![format!("play-check: profile {dir}; shortcut offsets after each take: {after} s (a negative offset means that job is driven)")];
    let (mut done, mut continued, mut snaps): (Vec<Delivery>, u32, Vec<(usize, PathBuf)>) = (Vec::new(), 0, Vec::new());
    let mut awaiting_save = false;
    let stopped = ots(exe, &args, &out.join("run-a.log"), Duration::from_secs(timeout), |l| {
        if let Some(d) = parse_delivery(l) {
            report.push(format!("checkpoint delivered {} ({}): payout {} xp {}", d.n, d.label.to_uppercase(), d.payout, d.xp));
            done.push(d);
        } else if let Some(n) = l.strip_prefix("playcheck: continued ").and_then(|n| n.trim().parse::<u32>().ok()) {
            continued = n;
            awaiting_save = true;
            report.push(format!("checkpoint continued {n}"));
        } else if l.starts_with("playcheck:") {
            report.push(format!("checkpoint {}", l.trim_start_matches("playcheck: ")));
        } else if awaiting_save && l.starts_with("save: autosaved stock") {
            awaiting_save = false;
            let snap = out.join(format!("after-{continued}"));
            match copy_dir(&profile.dir, &snap) {
                Ok(()) => snaps.push((continued as usize, snap)),
                Err(e) => report.push(format!("snapshot failed: {e}")),
            }
            report.push(format!("checkpoint saved {continued}"));
        }
        snaps.len() >= 2
    })?;
    if !stopped {
        return Err(format!("run A ended before both deliveries were continued and saved (got {} deliveries, {} saves); see {}", done.len(), snaps.len(), out.join("run-a.log").display()));
    }
    for (n, snap) in &snaps {
        let facts = read_save(&snap.join("save/autosave/game.sii"))?;
        verify(START, &facts, &done[..*n])?;
        report.push(format!("save after delivery {n}: balance {} xp {} log rows {:?} job left {}", facts.money, facts.xp, facts.rows.iter().map(|r| r.pay).collect::<Vec<_>>(), facts.job));
        // Reload the copy through the app, as Continue Career does, and compare what it reads with the save.
        let rargs: Vec<String> = ["play", "--profile", &snap.display().to_string(), "--econ", "--hidden", "--mute", "--seconds", "4"].iter().map(|x| s(x)).collect();
        let mut seen = String::new();
        ots(exe, &rargs, &out.join(format!("reload-{n}.log")), Duration::from_secs(120), |l| {
            if l.starts_with("econ: bank ") { seen = l.to_string(); }
            l.starts_with("econ: bank ") && false
        })?;
        let want = format!("econ: bank {} | xp {}", facts.money, facts.xp);
        if !seen.starts_with(&want) {
            return Err(format!("reload {n}: app read {seen:?}, the save says {want:?}"));
        }
        report.push(format!("reload {n}: app read {}", seen.split(" | skills").next().unwrap_or(&seen)));
        let again = read_save(&snap.join("save/autosave/game.sii"))?;
        verify(START, &again, &done[..*n]).map_err(|e| format!("after reload {n}: {e}"))?;
    }
    report.push(format!("deliveries: {}", done.iter().map(|d| format!("{} {}", d.n, d.label)).collect::<Vec<_>>().join(", ")));
    Ok(report)
}
