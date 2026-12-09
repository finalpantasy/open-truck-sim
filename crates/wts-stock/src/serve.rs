//! `ots-stock serve | submit | status`: one kept-open stock game that runs check scripts from
//! any lane, so a check costs seconds instead of a game launch.
//!
//! ```text
//! ots-stock serve [--from PROFILE_DIR --slot N|LABEL] [--life-min 230] [--idle-min 60] [--hours 10] [--stop]
//! ots-stock submit SCRIPT [--rule] [--name NAME] [--wait [SECS]]   prints the job id and its result file
//! ots-stock status                                                 the serve status, the queue, the last results
//! ```
//! Everything lives under `<run root>/stock-serve` (env `OTS_SERVE_ROOT`): `queue/`, `running/`,
//! `done/`, `results/<id>/` (result.json, game.log.txt for the script's time, TSV logs,
//! screenshots), `status.json`, `serve.log`, `bin/` (the Roadwright build with named SDK channels
//! and `--long`). The game runs in the kit home `stock-kit/serve` (`--home` to change it), through
//! rw-run directly (no spira game lock: the lock keeps working for everything else), 640x360,
//! muted, BelowNormal, low effects, on the runner's hidden desktop.
//!
//! A script is a text file, one step per line (`#` comments):
//! ```text
//! priority rule            header: rule checks run before normal ones (or `submit --rule`)
//! cap 300                  header: time cap in seconds (default and most 600)
//! load 4 [PROFILE_DIR]     load save slot 4 (number or manifest label) of the serve profile, or of PROFILE_DIR
//! teleport x;y;z[;yaw] [exact|noroad]
//! console LINE             one console line (cheats are on)
//! cvar NAME VALUE          console `NAME VALUE`
//! key NAME | press CONTROL | click X Y | drive STEER THROTTLE BRAKE [MS]
//! wait SECS | settle [SECS]
//! sdk NAME... | sdk *      one read of named SDK values (`job.*` matches a prefix)
//! log SECS HZ NAME... [> FILE.tsv]   sample named values to a TSV in the result folder
//! loglines TEXT[|TEXT...] [MAX]       game log lines since the script started that contain TEXT
//! mark                     later `loglines` start here
//! screenshot | state | save LABEL | rw GAME-ARGS...   (any `rw-run game` command)
//! ```
//! Console commands that run for minutes (`check_company` and the like) freeze the game; the hang
//! check then restarts it before the next script. A failed start sends the script back to the queue.
//! Debug switches: `A:/dev/wts-re/tools/debug-switches.tsv` when it exists (a switch marked costly
//! stays off), plus `<serve root>/switches.tsv`, plus the two known GPS switches. Each one goes into
//! config.cfg at launch and is re-sent on the console before every script (some are one-shot).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};

use crate::{Args, Game, find_profile, home_dir, run_root, slot_of_label, read_manifest};

/// Longest one script may run.
const MAX_CAP_S: u64 = 600;
const RULE_PRIO: u8 = 1;
const NORMAL_PRIO: u8 = 5;
/// The debug switch list the tooling lane writes.
const SWITCHES_TSV: &str = "A:/dev/wts-re/tools/debug-switches.tsv";
/// Known switches, on even without the list (gps-complete; memory note gps-search-trace-cvar).
const KNOWN_SWITCHES: [(&str, &str); 2] = [("g_gps_debug_graph", "1"), ("g_gps_debug_next_search", "1")];
/// Low look: effects off, frame cap 30; nothing that changes the simulation.
const LOW_CFG: [&str; 12] = [
    "r_ssao=0",
    "r_sunshafts=0",
    "r_dof=0",
    "r_light_flares=0",
    "r_cloud_shadows=0",
    "r_sun_shadow_quality=0",
    "r_sun_shadow_texture_size=1024",
    "r_deferred_mirrors=0",
    "r_mirror_view_distance=0",
    "r_aa=0",
    "r_interior_raindrops=0",
    "t_limit_fps=30",
];

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

pub(crate) fn serve_root() -> PathBuf {
    std::env::var_os("OTS_SERVE_ROOT").map_or_else(|| run_root().join("stock-serve"), PathBuf::from)
}

fn dirs(root: &Path) -> Result<()> {
    for d in ["queue", "running", "done", "results", "bin"] {
        std::fs::create_dir_all(root.join(d))?;
    }
    Ok(())
}

fn write_atomic(p: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, p).with_context(|| p.display().to_string())
}

// ---------- scripts (pure, unit tested) ----------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    Load { slot: String, from: Option<String> },
    Teleport { target: String, mode: String },
    Console(String),
    Key(String),
    Press(String),
    Click(String, String),
    Drive(Vec<String>),
    Wait(f64),
    Settle(f64),
    Sdk(Vec<String>),
    Log { secs: f64, hz: f64, names: Vec<String>, out: Option<String> },
    LogLines { pats: Vec<String>, max: usize },
    Mark,
    Screenshot,
    State,
    Save(String),
    Rw(Vec<String>),
}

#[derive(Debug, Clone)]
pub(crate) struct Script {
    pub priority: Option<u8>,
    pub cap: u64,
    pub steps: Vec<(usize, String, Step)>,
}

fn num(s: Option<&&str>, what: &str, line: usize) -> Result<f64> {
    s.ok_or_else(|| anyhow!("line {line}: {what} is missing"))?.parse().map_err(|_| anyhow!("line {line}: {what} is not a number"))
}

pub(crate) fn parse_script(text: &str) -> Result<Script> {
    let mut s = Script { priority: None, cap: MAX_CAP_S, steps: vec![] };
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let l = raw.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let (head, rest) = l.split_once(char::is_whitespace).map_or((l, ""), |(h, r)| (h, r.trim()));
        let w: Vec<&str> = rest.split_whitespace().collect();
        let step = match head.to_ascii_lowercase().as_str() {
            "priority" => {
                s.priority = Some(match rest {
                    "rule" => RULE_PRIO,
                    "normal" => NORMAL_PRIO,
                    n => n.parse::<u8>().map_err(|_| anyhow!("line {line}: priority rule|normal|0-9"))?.min(9),
                });
                continue;
            }
            "cap" => {
                s.cap = (num(w.first(), "cap seconds", line)? as u64).clamp(10, MAX_CAP_S);
                continue;
            }
            "load" => Step::Load { slot: w.first().ok_or_else(|| anyhow!("line {line}: load SLOT [PROFILE_DIR]"))?.to_string(), from: (w.len() > 1).then(|| w[1..].join(" ")) },
            "teleport" => Step::Teleport { target: w.first().ok_or_else(|| anyhow!("line {line}: teleport x;y;z[;yaw]"))?.to_string(), mode: w.get(1).unwrap_or(&"").to_string() },
            "console" if !rest.is_empty() => Step::Console(rest.to_string()),
            "cvar" if w.len() >= 2 => Step::Console(format!("{} {}", w[0], w[1..].join(" "))),
            "key" if w.len() == 1 => Step::Key(w[0].to_string()),
            "press" if w.len() == 1 => Step::Press(w[0].to_string()),
            "click" if w.len() == 2 => Step::Click(w[0].to_string(), w[1].to_string()),
            "drive" if (3..=4).contains(&w.len()) => Step::Drive(w.iter().map(|x| x.to_string()).collect()),
            "wait" => Step::Wait(num(w.first(), "wait seconds", line)?),
            "settle" => Step::Settle(if w.is_empty() { 3.0 } else { num(w.first(), "settle seconds", line)? }),
            "sdk" if !w.is_empty() => Step::Sdk(w.iter().map(|x| x.to_string()).collect()),
            "log" => {
                let secs = num(w.first(), "log seconds", line)?;
                let hz = num(w.get(1), "log rate (Hz)", line)?;
                let mut names = vec![];
                let mut out = None;
                let mut it = w.iter().skip(2);
                while let Some(x) = it.next() {
                    if *x == ">" {
                        out = Some(it.next().ok_or_else(|| anyhow!("line {line}: '>' needs a file name"))?.to_string());
                    } else {
                        names.push(x.to_string());
                    }
                }
                if names.is_empty() {
                    bail!("line {line}: log SECS HZ NAME... [> FILE.tsv]");
                }
                Step::Log { secs, hz, names, out }
            }
            "loglines" if !w.is_empty() => Step::LogLines { pats: w[0].split('|').map(String::from).collect(), max: w.get(1).and_then(|m| m.parse().ok()).unwrap_or(200) },
            "mark" => Step::Mark,
            "screenshot" => Step::Screenshot,
            "state" => Step::State,
            "save" if w.len() == 1 => Step::Save(w[0].to_string()),
            "rw" if !w.is_empty() => Step::Rw(w.iter().map(|x| x.to_string()).collect()),
            _ => bail!("line {line}: unknown or incomplete step '{l}'"),
        };
        s.steps.push((line, l.to_string(), step));
    }
    Ok(s)
}

/// Queue file name: priority digit, submit time, name. Sorting the names gives the run order.
fn queue_name(prio: u8, ms: u128, name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(48).collect();
    format!("{prio}-{ms:015}-{clean}.ots")
}

fn job_id(file_name: &str) -> String {
    file_name.trim_end_matches(".ots").to_string()
}

// ---------- named SDK values (pure, unit tested) ----------

/// SDK channel names for values the bridge keeps in its own fields.
const ALIASES: [(&str, &str); 18] = [
    ("truck.speed", "speed"),
    ("game.time", "game_time_min"),
    ("truck.engine.rpm", "engine_rpm"),
    ("truck.engine.gear", "gear"),
    ("truck.engine.enabled", "engine_enabled"),
    ("truck.brake.parking", "parking_brake"),
    ("truck.navigation.speed.limit", "speed_limit"),
    ("truck.world.placement.x", "position.0"),
    ("truck.world.placement.y", "position.1"),
    ("truck.world.placement.z", "position.2"),
    ("truck.world.placement.heading", "heading"),
    ("trailer.0.connected", "trailer_connected"),
    ("trailer.0.world.placement.x", "trailer_position.0"),
    ("trailer.0.world.placement.z", "trailer_position.2"),
    ("truck.wear.engine", "wear.engine"),
    ("truck.wear.transmission", "wear.transmission"),
    ("truck.wear.cabin", "wear.cabin"),
    ("truck.wear.chassis", "wear.chassis"),
];

fn scalar(text: &str) -> Value {
    match text {
        "true" => json!(true),
        "false" => json!(false),
        t => t.parse::<f64>().map_or_else(|_| json!(t), |f| json!(f)),
    }
}

fn flatten_into(prefix: &str, v: &Value, out: &mut BTreeMap<String, Value>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten_into(&key, x, out);
            }
        }
        Value::Array(a) => {
            // Configuration attributes come as [name, value] pairs.
            if !a.is_empty() && a.iter().all(|p| p.as_array().is_some_and(|p| p.len() == 2 && p[0].is_string())) {
                for p in a {
                    let (k, x) = (p[0].as_str().unwrap_or(""), &p[1]);
                    out.insert(format!("{prefix}.{k}"), x.as_str().map_or_else(|| x.clone(), scalar));
                }
            } else {
                for (i, x) in a.iter().enumerate() {
                    flatten_into(&format!("{prefix}.{i}"), x, out);
                }
                out.insert(prefix.to_string(), v.clone());
            }
        }
        _ => {
            out.insert(prefix.to_string(), v.clone());
        }
    }
}

/// Every value of one `rw-run game telemetry` snapshot by name: the bridge's fields
/// (`speed`, `position.0`, `wear.engine`), the truck/trailer/job configuration
/// (`job.income`, `trailer.cargo`), the named SDK channels (`truck.navigation.distance`) and
/// the SDK names of the bridge's own fields (`truck.speed`, `game.time`).
pub(crate) fn named_values(tele: &Value) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let mut body = tele.clone();
    let channels = body.as_object_mut().and_then(|m| m.remove("channels"));
    flatten_into("", &body, &mut out);
    if let Some(Value::Object(ch)) = channels {
        for (k, x) in ch {
            out.insert(k, x.as_str().map_or(x.clone(), scalar));
        }
    }
    for (sdk, ours) in ALIASES {
        if let Some(v) = out.get(ours).cloned() {
            out.entry(sdk.to_string()).or_insert(v);
        }
    }
    out
}

/// The values a script asked for: exact names, `prefix.*`, or `*` for all.
pub(crate) fn pick(all: &BTreeMap<String, Value>, names: &[String]) -> Map<String, Value> {
    let mut m = Map::new();
    for n in names {
        if n == "*" {
            m.extend(all.iter().map(|(k, v)| (k.clone(), v.clone())));
        } else if let Some(p) = n.strip_suffix('*') {
            m.extend(all.iter().filter(|(k, _)| k.starts_with(p)).map(|(k, v)| (k.clone(), v.clone())));
        } else {
            m.insert(n.clone(), all.get(n).cloned().unwrap_or(Value::Null));
        }
    }
    m
}

fn tsv_cell(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.replace(['\t', '\n'], " "),
        Some(x) => x.to_string(),
    }
}

/// JSON lines from `rw-run game telemetry HZ SECS OUT` into a TSV of `t_ms` and the names.
pub(crate) fn jsonl_to_tsv(jsonl: &str, names: &[String]) -> String {
    let mut out = String::from("t_ms");
    for n in names {
        out.push('\t');
        out.push_str(n);
    }
    out.push('\n');
    for l in jsonl.lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        let all = named_values(&v);
        out.push_str(&tsv_cell(all.get("t_ms")));
        for n in names {
            out.push('\t');
            out.push_str(&tsv_cell(all.get(n)));
        }
        out.push('\n');
    }
    out
}

// ---------- debug switches (pure, unit tested) ----------

/// Switches the game clears after one use: re-sent before every script.
fn one_shot(name: &str) -> bool {
    name.contains("_next_")
}

/// `(name, value)` of every switch to turn on from the tooling lane's TSV (columns by header
/// name: `rank`, `name`, `kind`, `type`, `costly`; a `value` column when there is one, else 1).
/// Only ranked rows (the lane's list), only `kind` cvar of an int type (never a console command,
/// a start option or a memory write), and a `costly` cell starting with yes, very, high or costly
/// keeps the switch off. Without a header: name, value per row, every row a cvar.
pub(crate) fn parse_switches(text: &str) -> Vec<(String, String)> {
    let rows: Vec<Vec<String>> = text.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).map(|l| l.split('\t').map(|c| c.trim().to_string()).collect()).collect();
    let Some(first) = rows.first() else { return vec![] };
    let lower: Vec<String> = first.iter().map(|c| c.to_ascii_lowercase()).collect();
    let col = |names: &[&str]| lower.iter().position(|c| names.contains(&c.as_str()));
    let ni = col(&["name", "cvar", "switch", "variable"]);
    let header = ni.is_some();
    let (ni, vi) = if header { (ni.unwrap_or(0), col(&["value", "on", "on_value", "set"])) } else { (0, Some(1)) };
    let (ri, ki, ti, ci) = (col(&["rank"]), col(&["kind"]), col(&["type"]), col(&["cost", "costly", "expensive"]));
    let cell = |r: &Vec<String>, i: Option<usize>| i.and_then(|i| r.get(i)).map(|s| s.to_ascii_lowercase());
    let mut out = vec![];
    for r in rows.iter().skip(usize::from(header)) {
        let Some(name) = r.get(ni).filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) else { continue };
        if ri.is_some() && cell(r, ri).is_none_or(|x| x.is_empty()) {
            continue;
        }
        if ki.is_some() && cell(r, ki).as_deref() != Some("cvar") {
            continue;
        }
        if ti.is_some() && !cell(r, ti).is_some_and(|t| t.contains("int") || t.contains("bool")) {
            continue;
        }
        let costly = cell(r, ci).is_some_and(|x| ["yes", "very", "high", "costly"].iter().any(|w| x.starts_with(w)));
        if costly {
            continue;
        }
        let value = vi.and_then(|i| r.get(i)).filter(|v| !v.is_empty() && !v.contains(' ')).cloned().unwrap_or_else(|| "1".into());
        out.push((name.clone(), value));
    }
    out
}

fn load_switches(root: &Path) -> (Vec<(String, String)>, Vec<String>) {
    let mut list: Vec<(String, String)> = KNOWN_SWITCHES.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let mut sources = vec!["known".to_string()];
    for p in [PathBuf::from(SWITCHES_TSV), root.join("switches.tsv")] {
        if let Ok(t) = std::fs::read_to_string(&p) {
            for (n, v) in parse_switches(&t) {
                list.retain(|(k, _)| *k != n);
                list.push((n, v));
            }
            sources.push(p.display().to_string());
        }
    }
    (list, sources)
}

// ---------- the server ----------

struct Server {
    root: PathBuf,
    home: PathBuf,
    game: Game,
    life_s: u64,
    switches: Vec<(String, String)>,
    switch_sources: Vec<String>,
    started: u64,
    launches: Vec<Value>,
    done: u64,
    failed: u64,
    current: Option<String>,
    last_script: Instant,
    up_since: Option<u64>,
    log: std::fs::File,
    /// `(profile dir, slot)` imported fresh at every start.
    save: Option<(String, String)>,
}

impl Server {
    fn note(&mut self, what: &str) {
        use std::io::Write;
        let _ = writeln!(self.log, "{} {what}", now_unix());
        eprintln!("serve: {what}");
    }

    fn status(&self, queue: &[String]) -> Value {
        json!({
            "serve_pid": std::process::id(),
            "started_unix": self.started,
            "updated_unix": now_unix(),
            "home": self.home,
            "save": self.save,
            "game_up_since_unix": self.up_since,
            "game_pid": read_game_pid(&self.home),
            "launches": self.launches,
            "scripts_done": self.done,
            "scripts_failed": self.failed,
            "running": self.current,
            "queue": queue,
            "switches": self.switches.iter().map(|(n, v)| format!("{n} {v}")).collect::<Vec<_>>(),
            "switch_sources": self.switch_sources,
        })
    }

    fn write_status(&self) {
        let q = list_queue(&self.root);
        let _ = write_atomic(&self.root.join("status.json"), serde_json::to_string_pretty(&self.status(&q)).unwrap_or_default().as_bytes());
    }

    /// The game is in the world and its frame counter moves; else (re)start it.
    fn ensure(&mut self, need_s: u64) -> Result<()> {
        let mut why = None;
        match self.game.call_t(&["telemetry"], Duration::from_secs(30)) {
            Err(e) => why = Some(format!("no game ({e:#})")),
            Ok(t) => {
                let left = t.get("seconds_left").and_then(Value::as_u64).unwrap_or(0);
                if left < need_s + 90 {
                    why = Some(format!("planned restart: {left} s left of the game's time cap"));
                } else if t.get("paused").and_then(Value::as_bool) != Some(false) || t.get("frame").and_then(Value::as_u64).unwrap_or(0) == 0 {
                    // Paused (a menu or dialog): Escape once, then look again.
                    let _ = self.game.call(&["key", "esc"]);
                    std::thread::sleep(Duration::from_secs(2));
                    if self.game.in_world().is_none() {
                        why = Some("not in the world (paused or in a menu)".into());
                    }
                } else if !self.frames_move() {
                    why = Some("hung: the frame counter did not move for 10 s".into());
                }
            }
        }
        let Some(why) = why else { return Ok(()) };
        self.restart(&why)
    }

    fn frames_move(&self) -> bool {
        let f = |g: &Game| g.call_t(&["telemetry"], Duration::from_secs(20)).ok().and_then(|t| t.get("frame").and_then(Value::as_u64));
        let Some(a) = f(&self.game) else { return false };
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(200));
            if f(&self.game).is_some_and(|b| b != a) {
                return true;
            }
        }
        false
    }

    fn stop_game(&mut self) {
        if read_game_pid(&self.home).is_none() {
            return;
        }
        self.game.down();
        for _ in 0..40 {
            if read_game_pid(&self.home).is_none() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        // The game did not close: stop our own game and its rw-run serve process, by PID.
        if let Some((game, serve)) = read_game_pids(&self.home) {
            for pid in [game, serve] {
                let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
            }
            // A killed game holds its files for a few seconds; the next import needs them free.
            for _ in 0..30 {
                if !pid_alive(game) && !pid_alive(serve) {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            let _ = std::fs::remove_file(self.home.join("rw-game.json"));
            self.note(&format!("killed game pid {game} and rw-run serve pid {serve}"));
        }
    }

    fn restart(&mut self, why: &str) -> Result<()> {
        self.restart_on(why, None)
    }

    /// [`Server::restart`] on `next` (a `load`'s profile and slot) when given. `next` becomes
    /// the kept save only once its import succeeds: a load whose import fails leaves the old
    /// save, so the next restart still works (12-09: a failed import was kept and every later
    /// restart failed for 25 minutes).
    fn restart_on(&mut self, why: &str, next: Option<(String, String)>) -> Result<()> {
        self.note(&format!("restart: {why}"));
        self.stop_game();
        self.up_since = None;
        // Keep the last game's log (the launch starts a new one): it holds why the game was restarted.
        let log = self.game.log_path();
        if log.is_file() {
            let _ = std::fs::rename(&log, self.root.join("game.log.prev.txt"));
        }
        let t0 = Instant::now();
        // Every start is a fresh import of the current save: Continue then has exactly one save to
        // load (restarts on a used home sat at the menu for minutes, 12-08).
        // Files of a game that just died can stay locked for a while (os error 32, 12-08): retry.
        let home = self.home.display().to_string();
        let r = import_then_keep(&mut self.save, next, |from, slot| {
            let mut r = Ok(());
            for attempt in 0..6 {
                r = crate::cmd_import(&Args::parse(&["import".to_string(), from.to_string(), "--slot".into(), slot.to_string(), "--home".into(), home.clone()])).map(drop);
                if r.is_ok() {
                    break;
                }
                if attempt < 5 {
                    std::thread::sleep(Duration::from_secs(10));
                }
            }
            r
        });
        let r = r.and_then(|()| self.game.up());
        if r.is_err() {
            if let Ok(v) = self.game.call(&["screenshot"]) {
                self.note(&format!("start failed; picture {}", v.get("path").and_then(Value::as_str).unwrap_or("?")));
            }
        }
        let entry = json!({ "unix": now_unix(), "why": why, "seconds": t0.elapsed().as_secs_f64(), "ok": r.is_ok(), "error": r.as_ref().err().map(|e| format!("{e:#}")) });
        self.launches.push(entry);
        if self.launches.len() > 50 {
            self.launches.remove(0);
        }
        r?;
        self.up_since = Some(now_unix());
        if let Some(pid) = read_game_pid(&self.home) {
            crate::below_normal(pid);
        }
        let _ = self.game.call(&["console", "rw_enable_cheats"]);
        self.note(&format!("game up in {:.0} s", t0.elapsed().as_secs_f64()));
        Ok(())
    }

    /// Re-sends the one-shot switches (the rest went on at the menu before the load).
    fn arm_switches(&self) -> Vec<Value> {
        self.switches.iter().filter(|(n, _)| one_shot(n)).map(|(n, v)| json!({ "switch": n, "value": v, "ok": self.game.call(&["console", &format!("{n} {v}")]).is_ok() })).collect()
    }
}

fn read_game_pids(home: &Path) -> Option<(u64, u64)> {
    let t = std::fs::read_to_string(home.join("rw-game.json")).ok()?;
    let v: Value = serde_json::from_str(&t).ok()?;
    Some((v.get("pid")?.as_u64()?, v.get("serve_pid")?.as_u64()?))
}

fn read_game_pid(home: &Path) -> Option<u64> {
    read_game_pids(home).map(|(g, _)| g)
}

fn list_queue(root: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(root.join("queue")).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".ots")).collect();
    v.sort();
    v
}

fn pid_alive(pid: u64) -> bool {
    std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
}

/// Lines of the game log after byte `from` (a `log_lines` mark).
fn log_since(game: &Game, from: u64) -> Vec<String> {
    game.log_bytes_from(from).0.lines().map(String::from).collect()
}

/// One script: every step in order, each with its own result; stops at the first failure or the cap.
fn run_script(sv: &mut Server, id: &str, script: &Script, out_dir: &Path) -> Value {
    let t0 = Instant::now();
    let cap = Duration::from_secs(script.cap);
    let log_from = sv.game.log_lines();
    let mut mark = log_from;
    let switches = sv.arm_switches();
    let mut steps = vec![];
    let mut ok = true;
    let mut error = Value::Null;
    let mut n_log = 0;
    for (line, text, step) in &script.steps {
        let left = cap.saturating_sub(t0.elapsed());
        if left.is_zero() {
            ok = false;
            error = json!(format!("time cap {} s reached before line {line}", script.cap));
            break;
        }
        let ts = Instant::now();
        let r = run_step(sv, step, left, out_dir, &mut mark, &mut n_log);
        let mut e = json!({ "line": line, "step": text, "seconds": ts.elapsed().as_secs_f64() });
        match r {
            Ok(v) => e["value"] = v,
            Err(err) => {
                e["error"] = json!(format!("{err:#}"));
                ok = false;
                error = json!(format!("line {line}: {err:#}"));
            }
        }
        steps.push(e);
        if !ok {
            break;
        }
    }
    let lines = log_since(&sv.game, log_from);
    let _ = std::fs::write(out_dir.join("game.log.txt"), lines.join("\n"));
    let _ = id;
    json!({ "ok": ok, "error": error, "seconds": t0.elapsed().as_secs_f64(), "steps": steps, "switches": switches, "game_log": out_dir.join("game.log.txt"), "game_log_lines": lines.len() })
}

fn kit_args(v: &[&str], home: &Path) -> Args {
    let mut raw: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    raw.extend(["--home".to_string(), home.display().to_string()]);
    Args::parse(&raw)
}

fn run_step(sv: &mut Server, step: &Step, left: Duration, out_dir: &Path, mark: &mut u64, n_log: &mut usize) -> Result<Value> {
    let g = &sv.game;
    let secs_left = left.as_secs_f64();
    Ok(match step {
        Step::Console(l) => g.call(&["console", l])?,
        Step::Key(k) => g.call(&["key", k])?,
        Step::Press(c) => g.call(&["press", c])?,
        Step::Click(x, y) => g.call(&["click", x, y])?,
        Step::Drive(a) => {
            let mut v = vec!["drive"];
            v.extend(a.iter().map(String::as_str));
            g.call(&v)?
        }
        Step::Rw(a) => g.call(&a.iter().map(String::as_str).collect::<Vec<_>>())?,
        Step::Wait(s) => {
            let s = s.min(secs_left);
            std::thread::sleep(Duration::from_secs_f64(s.max(0.0)));
            json!({ "waited_s": s })
        }
        Step::Settle(s) => json!({ "position": g.settle(*s, secs_left.min(120.0) as u64)? }),
        Step::State => g.state()?,
        Step::Sdk(names) => Value::Object(pick(&named_values(&g.call(&["telemetry"])?), names)),
        Step::Log { secs, hz, names, out } => {
            *n_log += 1;
            let secs = secs.min(secs_left - 5.0).max(0.5);
            let raw = out_dir.join(format!("log{n_log}.jsonl"));
            let r = g.call_t(&["telemetry", &hz.to_string(), &secs.to_string(), &raw.display().to_string()], Duration::from_secs_f64(secs + 60.0))?;
            let tsv = jsonl_to_tsv(&std::fs::read_to_string(&raw).unwrap_or_default(), names);
            let name = out.clone().unwrap_or_else(|| format!("log{n_log}.tsv"));
            let file = out_dir.join(Path::new(&name).file_name().ok_or_else(|| anyhow!("bad file name {name}"))?);
            std::fs::write(&file, &tsv)?;
            let _ = std::fs::remove_file(&raw);
            json!({ "tsv": file, "samples": r.get("samples"), "seconds": r.get("seconds") })
        }
        Step::LogLines { pats, max } => {
            let hits: Vec<String> = log_since(g, *mark).into_iter().filter(|l| pats.iter().any(|p| l.contains(p.as_str()))).collect();
            json!({ "count": hits.len(), "lines": hits.iter().take(*max).collect::<Vec<_>>() })
        }
        Step::Mark => {
            *mark = g.log_lines();
            json!({ "log_line": *mark })
        }
        Step::Screenshot => {
            let v = g.call(&["screenshot"])?;
            let src = v.get("path").and_then(Value::as_str).map(PathBuf::from);
            match src {
                Some(p) if p.is_file() => {
                    let dst = out_dir.join(p.file_name().unwrap_or_default());
                    std::fs::copy(&p, &dst)?;
                    json!({ "png": dst })
                }
                _ => v,
            }
        }
        Step::Teleport { target, mode } => {
            let mut a = vec!["teleport", target.as_str()];
            match mode.as_str() {
                "exact" => a.push("--exact"),
                "noroad" => a.push("--no-roadcheck"),
                "" => {}
                m => bail!("teleport mode '{m}' (exact or noroad)"),
            }
            crate::cmd_teleport(&kit_args(&a, &sv.home))?
        }
        Step::Save(label) => crate::cmd_save(&kit_args(&["save", label, "--no-verify"], &sv.home))?,
        Step::Load { slot, from } => load(sv, slot, from.as_deref(), left)?,
    })
}

/// Loads a save by restarting the game on a fresh import of it (later restarts keep it).
/// The console `load_game` is not used: issued in the world it ends the game, and at the
/// main menu it is refused. A load therefore costs one relaunch (about 1 to 7 minutes,
/// depending on the menu switches); put load steps in their own scripts.
fn load(sv: &mut Server, slot: &str, from: Option<&str>, left: Duration) -> Result<Value> {
    let t0 = Instant::now();
    let src_profile = match from.map(PathBuf::from).or_else(|| sv.save.as_ref().map(|(p, _)| PathBuf::from(p))) {
        Some(p) => p,
        None => find_profile(&sv.home, &kit_args(&[], &sv.home))?,
    };
    // Checked before `sv.save` changes: every later restart imports that slot again.
    let src_slot = resolve_slot(&src_profile, &read_manifest(&src_profile), slot)?;
    let _ = left;
    // `sv.save` switches only once the import succeeds (see [`import_then_keep`]).
    sv.restart_on(&format!("load {slot}"), Some((src_profile.display().to_string(), src_slot.clone())))?;
    let s = sv.game.state()?;
    Ok(json!({ "how": "restart on a fresh import", "from": src_profile.display().to_string(), "slot": src_slot, "position": s.get("position"), "seconds": t0.elapsed().as_secs_f64() }))
}

/// Imports `next`, else the kept save, with `import(from, slot)`; `next` replaces the kept save
/// only when its import succeeded.
fn import_then_keep(kept: &mut Option<(String, String)>, next: Option<(String, String)>, mut import: impl FnMut(&str, &str) -> Result<()>) -> Result<()> {
    if let Some((from, slot)) = next.as_ref().or(kept.as_ref()) {
        import(from, slot)?;
    }
    if next.is_some() {
        *kept = next;
    }
    Ok(())
}

/// The numbered save slot a `load` step names: a slot number that exists in the profile, or a
/// manifest label. Anything else (an unnumbered slot such as `autosave_job`) is refused, since the
/// import that every later restart runs takes only numbered slots.
fn resolve_slot(profile: &Path, m: &Value, slot: &str) -> Result<String> {
    if !slot.is_empty() && slot.bytes().all(|b| b.is_ascii_digit()) {
        if profile.join("save").join(slot).is_dir() {
            return Ok(slot.to_string());
        }
        bail!("no save slot {slot} in {}", profile.display());
    }
    slot_of_label(m, slot).ok_or_else(|| {
        anyhow!("'{slot}' is neither a slot number nor a label in {}'s manifest; unnumbered slots (autosave_job and the like) cannot be loaded: save them to a numbered slot first (`ots-stock save <label>`)", profile.display())
    })
}

pub(crate) fn cmd_serve(a: &Args) -> Result<Value> {
    let root = serve_root();
    dirs(&root)?;
    if a.flag("--stop") {
        std::fs::write(root.join("stop"), b"stop")?;
        return Ok(json!({ "stop": "asked; serve quits the game after the running script" }));
    }
    let pid_file = root.join("serve.pid");
    if let Some(pid) = std::fs::read_to_string(&pid_file).ok().and_then(|t| t.trim().parse::<u64>().ok()) {
        if pid != u64::from(std::process::id()) && pid_alive(pid) {
            bail!("serve already runs (pid {pid}); `ots-stock status`, or `ots-stock serve --stop`");
        }
    }
    std::fs::write(&pid_file, std::process::id().to_string())?;
    let _ = std::fs::remove_file(root.join("stop"));
    // Scripts left running by a serve that died go back to the queue once.
    for e in std::fs::read_dir(root.join("running"))?.flatten() {
        let _ = std::fs::rename(e.path(), root.join("queue").join(e.file_name()));
    }
    let home_args = if a.val("--home").is_some() { a.opts.clone() } else { vec![("--home".to_string(), Some("serve".to_string()))] };
    let home = home_dir(&Args { pos: vec![], opts: home_args });
    // The save every start imports fresh (`load` switches it).
    let save = match a.val("--from") {
        None => None,
        Some(from) => {
            let slot = match a.val("--slot") {
                Some(s) => s.to_string(),
                None => crate::slots_of(Path::new(from)).iter().filter_map(|s| s.parse::<u32>().ok()).filter(|&n| n < 1_000_000).max().ok_or_else(|| anyhow!("{from} holds no numbered save; pass --slot"))?.to_string(),
            };
            Some((from.to_string(), slot))
        }
    };
    let life_s = (a.num("--life-min", 230.0) * 60.0) as u64;
    let idle = Duration::from_secs_f64(a.num("--idle-min", 60.0) * 60.0);
    let end = Instant::now() + Duration::from_secs_f64(a.num("--hours", 10.0) * 3600.0);
    // Every kit call in this process goes through the serve build of rw-run and launches long.
    let bin = root.join("bin").join("rw-run.exe");
    if !bin.is_file() {
        bail!("{} is missing: build Roadwright branch wip/ots-serve (rw-bridge, rw-runner) and copy rw-run.exe, rw-game.exe and rw_bridge.dll there", bin.display());
    }
    let (switches, switch_sources) = load_switches(&root);
    // -unlimitedlog: the GPS graph dump alone is about 3.8 million log lines.
    let mut extra = vec!["--long".to_string(), "--secs".into(), life_s.to_string(), "--arg".into(), "-unlimitedlog".into()];
    for c in LOW_CFG {
        extra.extend(["--cfg".into(), c.into()]);
    }
    for (n, v) in &switches {
        extra.extend(["--cfg".into(), format!("{n}={v}")]);
    }
    // SAFETY: single-threaded here, before any other thread starts.
    unsafe {
        std::env::set_var("OTS_STOCK_RW_RUN", &bin);
        std::env::set_var("OTS_STOCK_LAUNCH_EXTRA", extra.join(" "));
        std::env::set_var("OTS_STOCK_MENU_CONSOLE", switches.iter().map(|(n, v)| format!("{n} {v}")).collect::<Vec<_>>().join("|"));
    }
    let log = std::fs::OpenOptions::new().create(true).append(true).open(root.join("serve.log"))?;
    let mut sv = Server {
        root: root.clone(),
        game: Game::new(&home),
        home,
        life_s,
        switches,
        switch_sources,
        started: now_unix(),
        launches: vec![],
        done: 0,
        failed: 0,
        current: None,
        last_script: Instant::now(),
        up_since: None,
        log,
        save,
    };
    let mut start_fails: BTreeMap<String, u32> = BTreeMap::new();
    sv.note(&format!("serve pid {} home {} life {} s", std::process::id(), sv.home.display(), sv.life_s));
    if !a.flag("--lazy") {
        sv.write_status();
        if let Err(e) = sv.ensure(MAX_CAP_S) {
            sv.note(&format!("first start failed: {e:#}; the next script tries again"));
        }
    }
    while Instant::now() < end && !root.join("stop").exists() {
        sv.write_status();
        let Some(next) = list_queue(&root).into_iter().next() else {
            if sv.up_since.is_some() && sv.last_script.elapsed() > idle {
                sv.note("idle: quitting the game until the next script");
                sv.stop_game();
                sv.up_since = None;
            }
            std::thread::sleep(Duration::from_millis(250));
            continue;
        };
        let running = root.join("running").join(&next);
        if std::fs::rename(root.join("queue").join(&next), &running).is_err() {
            continue;
        }
        let id = job_id(&next);
        sv.current = Some(id.clone());
        sv.write_status();
        let out_dir = root.join("results").join(&id);
        std::fs::create_dir_all(&out_dir)?;
        let queued_ms = next.split('-').nth(1).and_then(|t| t.parse::<u128>().ok()).unwrap_or(0);
        let t0 = Instant::now();
        let text = std::fs::read_to_string(&running).unwrap_or_default();
        let launches_before = sv.launches.len();
        let mut result = match parse_script(&text) {
            Err(e) => json!({ "ok": false, "error": format!("script: {e:#}") }),
            Ok(script) => match sv.ensure(script.cap) {
                // A failed start is not the script's fault: back to the queue (three tries), after a pause,
                // so one bad restart does not fail every script behind it (12-08).
                Err(e) if *start_fails.entry(next.clone()).and_modify(|n| *n += 1).or_insert(1) < 3 => {
                    sv.note(&format!("{id}: game start failed ({e:#}); back to the queue"));
                    let _ = std::fs::rename(&running, root.join("queue").join(&next));
                    sv.current = None;
                    std::thread::sleep(Duration::from_secs(30));
                    continue;
                }
                Err(e) => json!({ "ok": false, "error": format!("game start: {e:#}") }),
                Ok(()) => run_script(&mut sv, &id, &script, &out_dir),
            },
        };
        result["id"] = json!(id);
        result["queued_s"] = json!(now_ms().saturating_sub(queued_ms) as f64 / 1000.0 - t0.elapsed().as_secs_f64());
        result["total_s"] = json!(t0.elapsed().as_secs_f64());
        result["game_launches_during"] = json!(sv.launches.len() - launches_before);
        result["finished_unix"] = json!(now_unix());
        if result["ok"] == json!(true) {
            sv.done += 1;
        } else {
            sv.failed += 1;
        }
        write_atomic(&out_dir.join("result.json"), serde_json::to_string_pretty(&result)?.as_bytes())?;
        let _ = std::fs::rename(&running, root.join("done").join(&next));
        sv.note(&format!("{id}: ok={} {:.1} s", result["ok"], t0.elapsed().as_secs_f64()));
        sv.current = None;
        sv.last_script = Instant::now();
    }
    sv.note("serve stopping");
    sv.stop_game();
    sv.up_since = None;
    sv.write_status();
    let _ = std::fs::remove_file(&pid_file);
    let _ = std::fs::remove_file(root.join("stop"));
    Ok(json!({ "stopped": true, "scripts_done": sv.done, "scripts_failed": sv.failed }))
}

pub(crate) fn cmd_submit(a: &Args) -> Result<Value> {
    let root = serve_root();
    dirs(&root)?;
    let src = PathBuf::from(a.pos.get(1).ok_or_else(|| anyhow!("usage: submit SCRIPT [--rule] [--name N] [--wait [SECS]]"))?);
    let text = std::fs::read_to_string(&src).with_context(|| src.display().to_string())?;
    let script = parse_script(&text)?;
    let prio = if a.flag("--rule") { RULE_PRIO } else { script.priority.unwrap_or(NORMAL_PRIO) };
    let name = a.val("--name").map(str::to_string).unwrap_or_else(|| src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    let file = queue_name(prio, now_ms(), &name);
    let tmp = root.join("queue").join(format!(".{file}.tmp"));
    std::fs::write(&tmp, &text)?;
    std::fs::rename(&tmp, root.join("queue").join(&file))?;
    let id = job_id(&file);
    let result = root.join("results").join(&id).join("result.json");
    let alive = std::fs::read_to_string(root.join("serve.pid")).ok().and_then(|t| t.trim().parse::<u64>().ok()).is_some_and(pid_alive);
    let mut out = json!({ "id": id, "priority": prio, "steps": script.steps.len(), "result": result, "serve_running": alive });
    if a.opts.iter().any(|(k, _)| k == "--wait") {
        let secs = a.num("--wait", 1800.0);
        let t0 = Instant::now();
        while !result.is_file() {
            if t0.elapsed().as_secs_f64() > secs {
                bail!("no result for {id} within {secs} s (queued: {})", list_queue(&root).len());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        out["result_json"] = serde_json::from_str(&std::fs::read_to_string(&result)?)?;
        out["waited_s"] = json!(t0.elapsed().as_secs_f64());
    }
    Ok(out)
}

pub(crate) fn cmd_status(_a: &Args) -> Result<Value> {
    let root = serve_root();
    let mut st: Value = std::fs::read_to_string(root.join("status.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    let pid = std::fs::read_to_string(root.join("serve.pid")).ok().and_then(|t| t.trim().parse::<u64>().ok());
    st["serve_alive"] = json!(pid.is_some_and(pid_alive));
    st["queue"] = json!(list_queue(&root));
    let mut res: Vec<(SystemTime, String, Value)> = std::fs::read_dir(root.join("results"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path().join("result.json");
            let t = p.metadata().ok()?.modified().ok()?;
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
            Some((t, e.file_name().to_string_lossy().into_owned(), json!({ "ok": v["ok"], "total_s": v["total_s"], "error": v["error"] })))
        })
        .collect();
    res.sort_by(|a, b| b.0.cmp(&a.0));
    st["last_results"] = Value::Object(res.into_iter().take(10).map(|(_, k, v)| (k, v)).collect());
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_parses_headers_and_steps() {
        let s = parse_script("# c\npriority rule\ncap 120\nload 4 A:/x/b_road\nteleport 1;2;3 exact\ncvar g_gps_debug_next_search 1\nsdk truck.navigation.distance job.*\nlog 10 5 truck.speed game.time > speed.tsv\nloglines gps|route 50\nwait 2\n").unwrap();
        assert_eq!(s.priority, Some(RULE_PRIO));
        assert_eq!(s.cap, 120);
        assert_eq!(s.steps.len(), 7);
        assert_eq!(s.steps[0].2, Step::Load { slot: "4".into(), from: Some("A:/x/b_road".into()) });
        assert_eq!(s.steps[2].2, Step::Console("g_gps_debug_next_search 1".into()));
        assert_eq!(s.steps[4].2, Step::Log { secs: 10.0, hz: 5.0, names: vec!["truck.speed".into(), "game.time".into()], out: Some("speed.tsv".into()) });
        assert_eq!(s.steps[5].2, Step::LogLines { pats: vec!["gps".into(), "route".into()], max: 50 });
    }

    #[test]
    fn a_load_is_kept_only_after_its_import_succeeds() {
        let old = Some(("A:/old".to_string(), "4".to_string()));
        let new = Some(("A:/new".to_string(), "1".to_string()));
        let mut kept = old.clone();
        let mut seen = vec![];
        // The new profile fails to import: the old save stays for the next restart.
        assert!(import_then_keep(&mut kept, new.clone(), |f, _| { seen.push(f.to_string()); bail!("os error 123") }).is_err());
        assert_eq!(kept, old);
        // A plain restart imports the kept save.
        import_then_keep(&mut kept, None, |f, _| { seen.push(f.to_string()); Ok(()) }).unwrap();
        assert_eq!(seen, ["A:/new", "A:/old"]);
        // The new profile imports: it becomes the kept save.
        import_then_keep(&mut kept, new.clone(), |_, _| Ok(())).unwrap();
        assert_eq!(kept, new);
    }

    #[test]
    fn load_takes_numbered_slots_and_labels_only() {
        let p = std::env::temp_dir().join(format!("ots-stock-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        for s in ["4", "autosave_job"] {
            std::fs::create_dir_all(p.join("save").join(s)).unwrap();
        }
        let m = json!({ "slots": { "4": { "label": "fjc-intro" } } });
        assert_eq!(resolve_slot(&p, &m, "4").unwrap(), "4");
        assert_eq!(resolve_slot(&p, &m, "fjc-intro").unwrap(), "4");
        // The slot folder exists, but it has no number and no label: refused.
        let e = resolve_slot(&p, &m, "autosave_job").unwrap_err().to_string();
        assert!(e.contains("neither a slot number nor a label"), "{e}");
        assert!(resolve_slot(&p, &m, "7").is_err());
        assert!(resolve_slot(&p, &m, "").is_err());
        let _ = std::fs::remove_dir_all(&p);
    }

    #[test]
    fn script_errors_name_the_line() {
        let e = parse_script("wait 1\nfly away\n").unwrap_err().to_string();
        assert!(e.contains("line 2"), "{e}");
        assert_eq!(parse_script("cap 9999").unwrap().cap, MAX_CAP_S);
    }

    #[test]
    fn queue_names_sort_rules_first_then_by_time() {
        let mut v = [queue_name(5, 100, "a b"), queue_name(1, 200, "x"), queue_name(5, 50, "c")];
        v.sort();
        assert!(v[0].starts_with("1-"));
        assert!(v[1].ends_with("-c.ots"));
        assert_eq!(job_id(&v[2]), "5-000000000000100-a_b");
    }

    #[test]
    fn named_values_cover_fields_config_channels_and_sdk_names() {
        let t = json!({
            "speed": 12.5, "game_time_min": 600, "position": [1.0, 2.0, 3.0],
            "wear": { "engine": 0.1 },
            "job": [["income", "5727"], ["cargo", "apples"]],
            "channels": { "truck.navigation.distance": "333000.5", "truck.navigation.time": "15840" }
        });
        let n = named_values(&t);
        assert_eq!(n["truck.speed"], json!(12.5));
        assert_eq!(n["game.time"], json!(600));
        assert_eq!(n["truck.world.placement.z"], json!(3.0));
        assert_eq!(n["truck.wear.engine"], json!(0.1));
        assert_eq!(n["job.income"], json!(5727.0));
        assert_eq!(n["job.cargo"], json!("apples"));
        assert_eq!(n["truck.navigation.distance"], json!(333000.5));
        let p = pick(&n, &["job.*".into(), "missing".into()]);
        assert_eq!(p.len(), 3);
        assert_eq!(p["missing"], Value::Null);
    }

    #[test]
    fn tsv_has_a_header_and_one_row_per_sample() {
        let j = "{\"t_ms\":0,\"speed\":1.0}\n{\"t_ms\":200,\"speed\":2.0,\"channels\":{\"truck.navigation.time\":\"60\"}}\n";
        let t = jsonl_to_tsv(j, &["truck.speed".into(), "truck.navigation.time".into()]);
        assert_eq!(t, "t_ms\ttruck.speed\ttruck.navigation.time\n0\t1.0\t\n200\t2.0\t60.0\n");
    }

    #[test]
    fn switches_skip_costly_rows() {
        // The tooling lane's layout (A:/dev/wts-re/tools/debug-switches.tsv).
        let lane = "rank\tname\tkind\ttype\tdefault\tsystem\twhat\twrites_to\tcostly\n\
            1\tg_developer\tcvar\tint\t0\tall\tx\tgame.log\tno (2 is noisier)\n\
            2\ttraffic_mgr.flags&0x20\tmemory\tbit/byte\t-\tAI\tx\tgame.log\tno\n\
            4\tg_gps_debug_graph\tcvar\tint\t0\tGPS\tx\tgame.log\tvery (hundreds of MB)\n\
            5\tg_gps_debug_next_search\tcvar\tint\t0\tGPS\tx\tgame.log\tyes during a search\n\
            6\t-unlimitedlog\tcli\tstartup option\t-\tall\tx\t\tdisk\n\
            7\tcheck\tcommand\tconsole command\t-\tjobs\tx\t\tyes (minutes)\n\
            13\tg_info\tcommand\tconsole command\t-\tUI\tx\t\tno\n\
            14\tg_debug_detours\tcvar\tint\t0\ttraffic\tx\tgame.log\tno\n\
            \tg_atest\tcvar\tstring\tNO_TEST\tall\tx\t\t\n";
        assert_eq!(parse_switches(lane), vec![("g_developer".into(), "1".into()), ("g_debug_detours".into(), "1".into())]);
        let bare = "# list\ng_x\t1\ng_y\t2\n";
        assert_eq!(parse_switches(bare), vec![("g_x".into(), "1".into()), ("g_y".into(), "2".into())]);
        assert!(one_shot("g_gps_debug_next_search") && !one_shot("g_gps_debug_graph"));
    }
}
