//! `play-check <scenario> [--exe ots.exe] [--out DIR] [--timeout S]`
//! Scenarios: `repair-quick-job`, `repair-owned` (truck repair at a service point, scripted damage shortcut), `career-two` (both deliveries booked by the explicit `--career-deliver-after` shortcut),
//! `career-two-driven` (delivery 1 by the yard driver, delivery 2 booked), `career-reload-continue` (delivery 1 booked,
//! save, quit; a fresh `ots` through the menu's Continue Career takes and delivers job 2; reload again).
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use wts_playcheck::{parse_fine, parse_bank, parse_delivery, parse_logged, read_save, verify, Delivery};

const START: i64 = 1500;

/// What a scenario runs and the labels its deliveries must carry.
struct Scenario {
    /// `--career-deliver-after` of the first run.
    after: &'static str,
    /// Deliveries and saves the first run makes before it is stopped.
    first_run: usize,
    /// The shortcut offset of the second run (a fresh start through Continue Career); empty: no second run.
    second_after: &'static str,
    /// Expected label of every delivery, in order.
    labels: &'static [&'static str],
    /// `--career-fine N` of the first run (0: none): the fine must reach the bank and every save.
    fine: i64,
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let scenario = a.first().cloned().unwrap_or_default();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let target = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "A:/dev/wts-targets/coord".into());
    let exe = PathBuf::from(opt("--exe").unwrap_or(format!("{target}/release/ots.exe")));
    let out = PathBuf::from(opt("--out").unwrap_or(format!("run/playcheck-{scenario}")));
    let timeout: u64 = opt("--timeout").and_then(|s| s.parse().ok()).unwrap_or(540);
    if let Some(owned) = match scenario.as_str() { "repair-quick-job" => Some(false), "repair-owned" => Some(true), _ => None } {
        match repair(&exe, &out, owned, timeout) {
            Ok(lines) => {
                lines.iter().for_each(|l| println!("{l}"));
                println!("PLAYCHECK PASS {scenario}");
                return;
            }
            Err(e) => {
                eprintln!("PLAYCHECK FAIL {scenario}: {e}");
                std::process::exit(1);
            }
        }
    }
    let sc = match scenario.as_str() {
        "career-two" => Scenario { after: "8,3", first_run: 2, second_after: "", labels: &["booked", "booked"], fine: 0 },
        "career-two-driven" => Scenario { after: "-1,3", first_run: 2, second_after: "", labels: &["driven", "booked"], fine: 0 },
        "career-reload-continue" => Scenario { after: "8", first_run: 1, second_after: "3", labels: &["booked", "booked"], fine: 0 },
        "career-two-fine" => Scenario { after: "8,3", first_run: 2, second_after: "", labels: &["booked", "booked"], fine: 750 },
        _ => {
            eprintln!("play-check: unknown scenario {scenario:?} (career-two, career-two-driven, career-reload-continue)");
            std::process::exit(2);
        }
    };
    match run(&exe, &out, &sc, timeout) {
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

/// One `ots play` run: collects deliveries and, after each Continue, the profile folder as saved.
struct Run<'a> {
    report: &'a mut Vec<String>,
    done: &'a mut Vec<Delivery>,
    snaps: Vec<(usize, PathBuf)>,
    continued: u32,
    awaiting_save: bool,
    profile: PathBuf,
    out: PathBuf,
    tag: &'static str,
    fines: Vec<(i64, i64, i64)>,
    /// The first `econ: bank` line this run printed (balance, xp).
    first_bank: Option<(i64, i64)>,
    /// Rows the app logged: `econ: save delivery log: N`.
    logged: Option<u32>,
    /// `branding` or `desktop`: what a reloaded career opened first.
    opened: Option<String>,
}

impl Run<'_> {
    fn line(&mut self, l: &str) {
        if self.first_bank.is_none() {
            self.first_bank = parse_bank(l);
        }
        if let Some(f) = parse_fine(l) {
            self.report.push(format!("[{}] fine paid {}: bank {} -> {}", self.tag, f.0, f.1, f.2));
            self.fines.push(f);
        }
        if let Some(n) = parse_logged(l) {
            self.logged = Some(n);
        }
        if let Some(w) = l.strip_prefix("playcheck: reload opens ") {
            self.opened = Some(w.trim().to_string());
        }
        if let Some(d) = parse_delivery(l) {
            self.report.push(format!("[{}] delivered {} ({}): payout {} xp {} cargo {} to {}", self.tag, d.n, d.label.to_uppercase(), d.payout, d.xp, d.cargo, d.city));
            self.done.push(d);
        } else if let Some(n) = l.strip_prefix("playcheck: continued ").and_then(|n| n.trim().parse::<u32>().ok()) {
            self.continued = n;
            self.awaiting_save = true;
            self.report.push(format!("[{}] continued {n}", self.tag));
        } else if l.starts_with("playcheck:") || l.starts_with("career: loaded career") {
            self.report.push(format!("[{}] {}", self.tag, l.trim_start_matches("playcheck: ")));
        } else if self.awaiting_save && l.starts_with("save: autosaved stock") {
            self.awaiting_save = false;
            let snap = self.out.join(format!("after-{}", self.continued));
            match copy_dir(&self.profile, &snap) {
                Ok(()) => self.snaps.push((self.continued as usize, snap)),
                Err(e) => self.report.push(format!("snapshot failed: {e}")),
            }
            self.report.push(format!("[{}] saved {}", self.tag, self.continued));
        }
    }
}

/// Reloads a saved profile through the app and checks what the app read (numbers, not prefixes) against the save.
fn reload(exe: &Path, out: &Path, snap: &Path, n: usize, report: &mut Vec<String>) -> Result<(), String> {
    let facts = read_save(&snap.join("save/autosave/game.sii"))?;
    let s = |v: &str| v.to_string();
    let rargs: Vec<String> = ["play", "--profile", &snap.display().to_string(), "--econ", "--hidden", "--mute", "--seconds", "4"].iter().map(|x| s(x)).collect();
    let (mut bank, mut logged) = (None, None);
    ots(exe, &rargs, &out.join(format!("reload-{n}.log")), Duration::from_secs(120), |l| {
        bank = bank.or_else(|| parse_bank(l));
        logged = logged.or_else(|| parse_logged(l));
        false
    })?;
    let bank = bank.ok_or_else(|| format!("reload {n}: the app printed no bank line; see reload-{n}.log"))?;
    if bank != (facts.money, i64::from(facts.xp)) {
        return Err(format!("reload {n}: app read balance/xp {bank:?}, the save says ({}, {})", facts.money, facts.xp));
    }
    if logged != Some(facts.rows.len() as u32) {
        return Err(format!("reload {n}: app read {logged:?} logged deliveries, the save has {} rows", facts.rows.len()));
    }
    report.push(format!("reload {n}: app read balance {} xp {} and {} logged deliveries", bank.0, bank.1, facts.rows.len()));
    Ok(())
}

fn run(exe: &Path, out: &Path, sc: &Scenario, timeout: u64) -> Result<Vec<String>, String> {
    let _ = std::fs::remove_dir_all(out);
    let (profiles, shots) = (out.join("profiles"), out.join("shots"));
    std::fs::create_dir_all(&shots).map_err(|e| e.to_string())?;
    let new = wts_save::profile::NewProfile { name: "Play Check".into(), face: 0, male: true, map_path: "/map/usa.mbd".into() };
    let profile = wts_save::profile::Profile::create(&profiles, &new, 1_700_000_000).map_err(|e| format!("profile: {e}"))?;
    profile.set_brand("peterbilt_389").map_err(|e| format!("brand: {e}"))?;
    profile.set_input_configured().map_err(|e| format!("input: {e}"))?;
    let dir = profile.dir.display().to_string();
    let s = |v: &str| v.to_string();
    let args: Vec<String> = ["play", "--profile", &dir, "--econ", "--first-job", "--city", "bakersfield", "--seed", "1", "--time", "10:00", "--career", "bakersfield", "--rules", "--career-profile", &dir, "--career-auto", "--playcheck", "--career-deliver-after", sc.after, "--script", "--shots", &shots.display().to_string(), "--hidden", "--mute", "--deadline", &timeout.to_string()]
        .iter().map(|x| s(x)).collect();
    let mut args = args;
    if sc.fine > 0 {
        args.extend(["--career-fine".to_string(), sc.fine.to_string()]);
    }
    let mut report = vec![format!("play-check: profile {dir}; shortcut offsets after each take: {} s (a negative offset means that job is driven)", sc.after)];
    let mut done: Vec<Delivery> = Vec::new();
    let mut a = Run { report: &mut report, done: &mut done, snaps: Vec::new(), continued: 0, awaiting_save: false, profile: profile.dir.clone(), out: out.to_path_buf(), tag: "run A", fines: Vec::new(), first_bank: None, logged: None, opened: None };
    let stopped = ots(exe, &args, &out.join("run-a.log"), Duration::from_secs(timeout), |l| {
        a.line(l);
        a.snaps.len() >= sc.first_run
    })?;
    let mut snaps = std::mem::take(&mut a.snaps);
    let fines: i64 = a.fines.iter().map(|f| f.0).sum();
    if sc.fine > 0 && (a.fines.len() != 1 || a.fines[0].0 != sc.fine || a.fines[0].2 != a.fines[0].1 - sc.fine) {
        return Err(format!("--career-fine {} must book exactly one fine of that size, bank A -> A - fine; saw {:?} (see run-a.log)", sc.fine, a.fines));
    }
    if sc.fine == 0 && !a.fines.is_empty() {
        return Err(format!("unexpected fines {:?}", a.fines));
    }
    if !stopped {
        let got = a.done.len();
        return Err(format!("run A ended before {} delivery(ies) were continued and saved (got {got} deliveries, {} saves); see {}", sc.first_run, snaps.len(), out.join("run-a.log").display()));
    }
    // Run B: a fresh ots started the way the menu's Continue Career starts it, on a copy of the saved profile.
    if !sc.second_after.is_empty() {
        let base = snaps.last().map(|(_, p)| p.clone()).ok_or("no snapshot to continue")?;
        let home = out.join("profiles-b");
        let name = profile.dir.file_name().ok_or("profile dir name")?;
        copy_dir(&base, &home.join(name)).map_err(|e| format!("copy profile: {e}"))?;
        let menu: Vec<String> = ["menu", "--profiles", &home.display().to_string(), "--settings", &out.join("ots_settings.txt").display().to_string(), "--shot", &out.join("shots/menu-continue.png").display().to_string(), "--do", "click:1002", "--hidden", "--mute"].iter().map(|x| s(x)).collect();
        let mut drive: Option<Vec<String>> = None;
        ots(exe, &menu, &out.join("menu-b.log"), Duration::from_secs(120), |l| {
            if let Some(rest) = l.strip_prefix("ots menu: drive-args\t") {
                drive = Some(rest.split('\t').filter(|x| !x.is_empty()).map(String::from).collect());
            }
            false
        })?;
        let mut args = vec![s("play")];
        args.extend(drive.ok_or_else(|| format!("Continue Career did not start the game; see {}", out.join("menu-b.log").display()))?);
        for need in ["--career", "--career-profile", "--rules"] {
            if !args.iter().any(|x| x == need) {
                return Err(format!("Continue Career passed no {need}: a reloaded career has no Results screen or career desktop; args {args:?}"));
            }
        }
        args.extend(["--career-auto", "--playcheck", "--career-deliver-after", sc.second_after, "--script", "--shots", &shots.join("b").display().to_string(), "--hidden", "--mute", "--deadline", &timeout.to_string()].map(s));
        a.report.push(format!("play-check: run B started by Continue Career: {}", args[1..].join(" ")));
        let before = a.done.len();
        a.profile = home.join(name);
        a.tag = "run B";
        a.first_bank = None;
        a.opened = None;
        let saved_before = snaps.last().map(|(_, p)| read_save(&p.join("save/autosave/game.sii"))).ok_or("no snapshot")??;
        let stopped = ots(exe, &args, &out.join("run-b.log"), Duration::from_secs(timeout), |l| {
            a.line(l);
            !a.snaps.is_empty()
        })?;
        if !stopped {
            return Err(format!("run B (after Continue Career) ended before job 2 was delivered, continued and saved; see {}", out.join("run-b.log").display()));
        }
        match a.opened.as_deref() {
            Some("branding" | "desktop") => {}
            other => return Err(format!("run B: the reloaded career opened {other:?}, not Branding or the desktop; see {}", out.join("run-b.log").display())),
        }
        if a.first_bank != Some((saved_before.money, i64::from(saved_before.xp))) {
            return Err(format!("run B: first econ bank line {:?} != the save before job 2 ({}, {})", a.first_bank, saved_before.money, saved_before.xp));
        }
        a.report.push(format!("run B: reload opened {:?}; first bank {:?} equals the save before job 2", a.opened, a.first_bank));
        let more = std::mem::take(&mut a.snaps);
        snaps.extend(more.into_iter().map(|(n, p)| (n, p)));
        let _ = before;
    }
    if done.len() != sc.labels.len() {
        return Err(format!("{} deliveries, the scenario expects {}", done.len(), sc.labels.len()));
    }
    let labels: Vec<&str> = done.iter().map(|d| d.label.as_str()).collect();
    if labels != sc.labels {
        return Err(format!("delivery labels {labels:?}, expected {:?} (a run that ignores --career-deliver-after must fail)", sc.labels));
    }
    for (n, snap) in &snaps {
        let facts = read_save(&snap.join("save/autosave/game.sii"))?;
        verify(START - fines, &facts, &done[..*n])?;
        report.push(format!("save after delivery {n}: balance {} xp {} log rows {:?} job left {}", facts.money, facts.xp, facts.rows.iter().map(|r| r.pay).collect::<Vec<_>>(), facts.job));
        reload(exe, out, snap, *n, &mut report)?;
    }
    report.push(format!("deliveries: {}", done.iter().map(|d| format!("{} {}", d.n, d.label)).collect::<Vec<_>>().join(", ")));
    Ok(report)
}

/// The one `service-repair: result` line of a repair run.
struct Repair {
    payer: String,
    total: i64,
    pay: i64,
    before: Option<i64>,
    after: Option<i64>,
    damage_before: f32,
    damage_after: f32,
}

fn parse_repair(l: &str) -> Option<Repair> {
    let rest = l.strip_prefix("service-repair: result ")?;
    let get = |k: &str| rest.split_whitespace().find_map(|w| w.strip_prefix(&format!("{k}=")));
    let num = |k: &str| get(k).and_then(|v| v.parse::<i64>().ok());
    Some(Repair { payer: get("payer")?.to_string(), total: num("total")?, pay: num("pay")?, before: num("money_before"), after: num("money_after"), damage_before: get("damage_before")?.parse().ok()?, damage_after: get("damage_after")?.parse().ok()? })
}

/// `repair-quick-job` (company truck, no save) and `repair-owned` (the truck of a saved career): the truck is damaged by the
/// labelled single-use `--service-repair-script 0.35` shortcut, then repaired through the app's own service screen keys.
fn repair(exe: &Path, out: &Path, owned: bool, timeout: u64) -> Result<Vec<String>, String> {
    let mut report = Vec::new();
    let s = |v: &str| v.to_string();
    let (args, home): (Vec<String>, PathBuf) = if owned {
        let sc = Scenario { after: "8", first_run: 1, second_after: "", labels: &["booked"], fine: 0 };
        report.extend(run(exe, out, &sc, timeout)?);
        let snap = out.join("after-1");
        let a = ["play", "--profile", &snap.display().to_string(), "--econ", "--rules", "--hidden", "--mute", "--seconds", "60", "--service-repair-script", "0.35", "--service-repair-job", "0"].iter().map(|x| s(x)).collect();
        (a, snap)
    } else {
        let _ = std::fs::remove_dir_all(out);
        let profiles = out.join("profiles");
        std::fs::create_dir_all(&profiles).map_err(|e| e.to_string())?;
        let new = wts_save::profile::NewProfile { name: "Play Check".into(), face: 0, male: true, map_path: "/map/usa.mbd".into() };
        let profile = wts_save::profile::Profile::create(&profiles, &new, 1_700_000_000).map_err(|e| format!("profile: {e}"))?;
        profile.set_brand("peterbilt_389").map_err(|e| format!("brand: {e}"))?;
        profile.set_input_configured().map_err(|e| format!("input: {e}"))?;
        let dir = profile.dir.display().to_string();
        let a = ["play", "--profile", &dir, "--econ", "--first-job", "--city", "bakersfield", "--seed", "1", "--time", "10:00", "--career", "bakersfield", "--rules", "--career-profile", &dir, "--career-auto", "--playcheck", "--script", "--hidden", "--mute", "--deadline", &timeout.to_string(), "--service-repair-script", "0.35", "--service-repair-job", "1"].iter().map(|x| s(x)).collect();
        (a, profile.dir.clone())
    };
    let mut found: Option<Repair> = None;
    let mut rows: Option<(i64, bool)> = None;
    let mut lines = Vec::new();
    ots(exe, &args, &out.join("repair.log"), Duration::from_secs(timeout), |l| {
        if l.starts_with("service-repair:") || l.starts_with("econ: repair") {
            lines.push(l.to_string());
        }
        if let Some(rest) = l.strip_prefix("service-repair: rows ") {
            let get = |k: &str| rest.split_whitespace().find_map(|w| w.strip_prefix(&format!("{k}=")));
            let parts: Vec<i64> = ["engine", "transmission", "chassis", "cabin", "wheels"].iter().filter_map(|k| get(k)?.parse().ok()).collect();
            let sum: Option<i64> = get("sum").and_then(|v| v.parse().ok());
            if parts.len() == 5 && sum == Some(parts.iter().sum()) {
                rows = sum.map(|s| (s, get("job") == Some("1")));
            }
        }
        found = found.take().or_else(|| parse_repair(l));
        found.is_some()
    })?;
    report.push(format!("repair run on {}", home.display()));
    report.extend(lines);
    let r = found.ok_or_else(|| format!("no `service-repair: result` line; see {}", out.join("repair.log").display()))?;
    let (b, a) = (r.before.ok_or("no money read (needs --econ)")?, r.after.ok_or("no money read")?);
    let (sum, job) = rows.ok_or("no `service-repair: rows` line whose five rows add up to its sum")?;
    // Independent expectation from the logged rows (damage-complete DC-11 step 2 at the base insurance fixed 1000, ratio 0.10).
    let expected = sum.min(1000.max(sum * 10 / 100));
    if job == owned {
        return Err(format!("job state {job} does not match the scenario (owned = {owned}, quick job needs a job, owned none)"));
    }
    if r.damage_before < 0.34 || r.damage_after != 0.0 || sum <= 0 || r.total != expected {
        return Err(format!("damage {} -> {}, rows sum {sum}, shown total {}, expected total {expected}", r.damage_before, r.damage_after, r.total));
    }
    let want_after = if owned { b - expected } else { b };
    if a != want_after || r.pay != if owned { expected } else { 0 } || r.payer != if owned { "player" } else { "company" } {
        return Err(format!("payer {}, pay {}, money {b} -> {a}; expected pay {} and money {want_after}", r.payer, r.pay, if owned { expected } else { 0 }));
    }
    report.push(format!("repair ok: payer {}, total ${}, money {b} -> {a}, damage {:.2} -> {:.2}", r.payer, r.total, r.damage_before, r.damage_after));
    Ok(report)
}
