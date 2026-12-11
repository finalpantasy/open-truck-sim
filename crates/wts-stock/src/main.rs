//! `ots-stock`: the stock-state kit. Puts the real stock American Truck Simulator into a named,
//! verified state and keeps the save. Drives the game only through Roadwright's `rw-run game ...`.
//!
//! ```text
//! ots-stock import <src> [--home NAME] [--slot N|LABEL] [--launch]   fresh run home with that profile
//! ots-stock up [--home NAME]                                         launch, Continue, wait for the world
//!   --drive-enter (any command that starts the game, or env OTS_STOCK_DRIVE_ENTER=1): press Enter 5 s after
//!   Drive. Off by default: on a new profile that Enter advances page 1 of the HQ intro box.
//! ots-stock teleport "x;y;z[;yaw]" [--home NAME] [--settle S] [--road-m M] [--quit] (then `rw-run game engine-start`: a teleport turns the engine off)
//!   --exact: no road check, no retry; reports the offset between the target and the pose read back
//! ots-stock fps [--home NAME] [--secs S]                              frame rate over S s (default 10); `up` sets t_limit_fps=30 (MEASURED: the game stays at about 60 fps anyway, see run/done/claude-stockkit2.md)
//! ots-stock save <label> [--home NAME] [--no-verify]                 next free slot, manifest, reload check
//! ots-stock export <label> <dest> [--home NAME] [--all]              profile under <dest>/<hex id> + manifest
//! ots-stock state | down [--home NAME]
//! ots-stock serve | submit SCRIPT [--rule] [--wait] | status         kept-open game running queued check scripts (src/serve.rs)
//! ```
//! Homes live under `<run root>/stock-kit/NAME` (default `kit`); the run root is env
//! `OTS_STOCK_RUN_ROOT`, else `A:/dev/world-truck-sim/run`. Every game command starts with the run
//! home as working directory and never goes through a spira ticket. One game at a time, 640x360,
//! muted, BelowNormal. Send output to a file, not a pipe (the game inherits a pipe and the reader waits for it). Never touches the owner's Documents profiles.

mod serve;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

const ATS_DIR: &str = "American Truck Simulator";
const MANIFEST: &str = "ots-stock.json";
const DEFAULT_GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
/// The game's own frame cap, listed in its config.cfg (`uset t_limit_fps "300"`); the runner rewrites config.cfg at every launch from `--cfg`.
const FPS_CFG: &str = "t_limit_fps=30";

// ---------- small pure helpers (unit tested below) ----------

/// The folder name the game wants for a profile: the hex of its profile name.
fn hex_name(profile_name: &str) -> String {
    profile_name.bytes().map(|b| format!("{b:02X}")).collect()
}

/// The `profile_name` value of a decoded profile.sii text. The text form writes non-ASCII
/// bytes as `\xNN` escapes (`É` is `\xc3\x89`); they are turned back into bytes, so the hex
/// folder name matches the game's (`C389`), not the escape text (12-09: a 320-character
/// folder name, os error 123).
fn profile_name_of(text: &str) -> Option<String> {
    let v = text.lines().find_map(|l| l.trim().strip_prefix("profile_name:").map(|v| v.trim().trim_matches('"').to_string()))?;
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            if b[i + 1] == b'x' && i + 3 < b.len() {
                if let Some(n) = std::str::from_utf8(&b[i + 2..i + 4]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(n);
                    i += 4;
                    continue;
                }
            } else if b[i + 1] == b'\\' || b[i + 1] == b'"' {
                out.push(b[i + 1]);
                i += 2;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// The next free numbered slot: one above the highest plain number below 1,000,000
/// (the console's 4294967295 is not a numbered slot).
fn next_slot(existing: &[String]) -> u32 {
    existing.iter().filter_map(|s| s.parse::<u32>().ok()).filter(|&n| n < 1_000_000).max().map_or(1, |n| n + 1)
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Yaw in radians, counter-clockwise from north (north is -z), for a travel direction in x,z.
fn yaw_of(dx: f64, dz: f64) -> f64 {
    (-dx).atan2(-dz)
}

/// `x;y;z` or `x;y;z;yaw`.
fn parse_target(s: &str) -> Result<(Vec<f64>, [f64; 3])> {
    let v: Vec<f64> = s.split(';').map(|p| p.trim().parse::<f64>()).collect::<Result<_, _>>().with_context(|| format!("target '{s}'"))?;
    if v.len() != 3 && v.len() != 4 {
        bail!("target '{s}' is not x;y;z or x;y;z;yaw");
    }
    let p = [v[0], v[1], v[2]];
    Ok((v, p))
}

fn target_line(v: &[f64]) -> String {
    format!("cheat teleport {}", v.iter().map(|x| format!("{x:.2}")).collect::<Vec<_>>().join(";"))
}

/// Tracks "speed 0 and position unchanged for `need` seconds".
struct Settle {
    need: f64,
    anchor: Option<([f64; 3], Instant)>,
}

impl Settle {
    fn new(need: f64) -> Self {
        Self { need, anchor: None }
    }
    /// Feed one sample; true once the truck has stood still for the needed time.
    fn push(&mut self, pos: [f64; 3], speed: f64, now: Instant) -> bool {
        let still = speed.abs() < 0.05;
        match self.anchor {
            Some((a, t)) if still && dist3(a, pos) < 0.05 => now.duration_since(t).as_secs_f64() >= self.need,
            _ => {
                self.anchor = Some((pos, now));
                false
            }
        }
    }
}

// ---------- paths and arguments ----------

struct Args {
    pos: Vec<String>,
    opts: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(raw: &[String]) -> Self {
        const FLAGS: [&str; 11] = ["--drive-enter", "--no-verify", "--quit", "--all", "--launch", "--keep", "--no-roadcheck", "--exact", "--rule", "--stop", "--lazy"];
        let (mut pos, mut opts) = (vec![], vec![]);
        let mut i = 0;
        while i < raw.len() {
            let a = &raw[i];
            if a.starts_with("--") {
                if FLAGS.contains(&a.as_str()) || i + 1 >= raw.len() {
                    opts.push((a.clone(), None));
                } else {
                    opts.push((a.clone(), Some(raw[i + 1].clone())));
                    i += 1;
                }
            } else {
                pos.push(a.clone());
            }
            i += 1;
        }
        Self { pos, opts }
    }
    fn flag(&self, k: &str) -> bool {
        self.opts.iter().any(|(o, _)| o == k)
    }
    fn val(&self, k: &str) -> Option<&str> {
        self.opts.iter().find(|(o, _)| o == k).and_then(|(_, v)| v.as_deref())
    }
    fn num(&self, k: &str, default: f64) -> f64 {
        self.val(k).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
}

fn run_root() -> PathBuf {
    std::env::var_os("OTS_STOCK_RUN_ROOT").map_or_else(|| PathBuf::from("A:/dev/world-truck-sim/run"), PathBuf::from)
}

fn home_dir(a: &Args) -> PathBuf {
    let n = a.val("--home").map(str::to_string).or_else(|| std::env::var("OTS_STOCK_HOME").ok()).unwrap_or_else(|| "kit".into());
    let p = PathBuf::from(&n);
    if p.is_absolute() { p } else { run_root().join("stock-kit").join(n) }
}

fn profiles_dir(home: &Path) -> PathBuf {
    home.join(ATS_DIR).join("profiles")
}

/// The one profile folder of a run home (or the one named by `--profile`).
fn find_profile(home: &Path, a: &Args) -> Result<PathBuf> {
    let root = profiles_dir(home);
    if let Some(p) = a.val("--profile") {
        return Ok(root.join(p));
    }
    let mut v: Vec<PathBuf> = std::fs::read_dir(&root)
        .with_context(|| format!("no profiles in {}", root.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("profile.sii").is_file())
        .collect();
    v.sort();
    match v.len() {
        1 => Ok(v.remove(0)),
        0 => bail!("no profile in {}", root.display()),
        _ => bail!("several profiles in {}; pass --profile HEX", root.display()),
    }
}

fn profile_name(profile_dir: &Path) -> Result<String> {
    let text = sii_text(&profile_dir.join("profile.sii"))?;
    profile_name_of(&text).ok_or_else(|| anyhow!("no profile_name in {}", profile_dir.display()))
}

fn sii_text(p: &Path) -> Result<String> {
    let b = std::fs::read(p).with_context(|| p.display().to_string())?;
    let d = wts_save::container::decode(&b).map_err(|e| anyhow!("{}: {e}", p.display()))?;
    if d.bytes.starts_with(b"BSII") {
        let doc = wts_save::bsii::Document::parse(&d.bytes).map_err(|e| anyhow!("{}: {e}", p.display()))?;
        Ok(wts_save::text::to_text(&doc))
    } else {
        Ok(String::from_utf8_lossy(&d.bytes).into_owned())
    }
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)?.flatten() {
        let (s, d) = (e.path(), dst.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_dir(&s, &d)?;
        } else {
            std::fs::copy(&s, &d).with_context(|| s.display().to_string())?;
        }
    }
    Ok(())
}

/// Numbered slot folders and their names, sorted.
fn slots_of(profile: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(profile.join("save")).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

// ---------- manifest ----------

fn read_manifest(profile: &Path) -> Value {
    std::fs::read_to_string(profile.join(MANIFEST)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({ "slots": {} }))
}

fn write_manifest(profile: &Path, m: &Value) -> Result<()> {
    std::fs::write(profile.join(MANIFEST), serde_json::to_string_pretty(m)?)?;
    Ok(())
}

fn slot_of_label(m: &Value, label: &str) -> Option<String> {
    let s = m.get("slots")?.as_object()?;
    // The newest entry with that label wins (highest slot number).
    s.iter().filter(|(_, v)| v.get("label").and_then(Value::as_str) == Some(label)).filter_map(|(k, _)| k.parse::<u32>().ok()).max().map(|n| n.to_string())
}

// ---------- driving rw-run ----------

/// Set by `--drive-enter` on the command line; see [`Game::drive_enter`].
static DRIVE_ENTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Game {
    home: PathBuf,
    rw: PathBuf,
    /// Extra `rw-run game launch` arguments, env `OTS_STOCK_LAUNCH_EXTRA` (`serve` sets it).
    launch_extra: Vec<String>,
    /// Console lines run at the menu before Continue, env `OTS_STOCK_MENU_CONSOLE` (`|` between lines).
    menu_console: Vec<String>,
    /// Press Enter 5 s after Drive (`--drive-enter` or env `OTS_STOCK_DRIVE_ENTER=1`). Off by default:
    /// on a new profile that Enter advances page 1 of the HQ intro box.
    drive_enter: bool,
}

impl Game {
    fn new(home: &Path) -> Self {
        let rw = std::env::var_os("OTS_STOCK_RW_RUN").map_or_else(|| run_root().join("ots-control/bin/rw-run.exe"), PathBuf::from);
        let launch_extra = std::env::var("OTS_STOCK_LAUNCH_EXTRA").map(|s| s.split_whitespace().map(String::from).collect()).unwrap_or_default();
        let menu_console = std::env::var("OTS_STOCK_MENU_CONSOLE").map(|s| s.split('|').map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()).unwrap_or_default();
        let drive_enter = DRIVE_ENTER.load(std::sync::atomic::Ordering::Relaxed) || std::env::var("OTS_STOCK_DRIVE_ENTER").is_ok_and(|v| v == "1");
        Self { home: home.to_path_buf(), rw, launch_extra, menu_console, drive_enter }
    }

    /// One `rw-run game ...` call from the run home (never through a spira ticket).
    fn call(&self, args: &[&str]) -> Result<Value> {
        let t = if args.first() == Some(&"launch") { 480 } else { 150 };
        self.call_t(args, Duration::from_secs(t))
    }

    /// [`Game::call`] that stops (kills our own `rw-run` child, by handle) after `timeout`.
    /// Output goes to a file, not a pipe, so no background process can hold the reader.
    fn call_t(&self, args: &[&str], timeout: Duration) -> Result<Value> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let repo = std::env::var("ROADWRIGHT_REPO").unwrap_or_else(|_| "A:/dev/roadwright".into());
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let out_path = std::env::temp_dir().join(format!("ots-stock-{}-{n}.json", std::process::id()));
        let file = std::fs::File::create(&out_path).with_context(|| out_path.display().to_string())?;
        let mut child = Command::new(&self.rw)
            .arg("game")
            .args(args)
            .current_dir(&self.home)
            .env("ROADWRIGHT_REPO", repo)
            .env("RW_GAME_HOME", &self.home)
            .stdin(std::process::Stdio::null())
            .stdout(file)
            .stderr(std::process::Stdio::null())
            .spawn()
            .with_context(|| format!("run {}", self.rw.display()))?;
        let end = Instant::now() + timeout;
        while child.try_wait()?.is_none() {
            if Instant::now() > end {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&out_path);
                bail!("rw-run game {} gave no answer within {} s", args.first().copied().unwrap_or(""), timeout.as_secs());
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let text = std::fs::read_to_string(&out_path).unwrap_or_default();
        let _ = std::fs::remove_file(&out_path);
        let v: Value = serde_json::from_str(text.trim()).unwrap_or_else(|_| json!({ "raw": text.trim() }));
        if let Some(e) = v.get("error") {
            bail!("rw-run game {}: {}", args.first().copied().unwrap_or(""), e.as_str().map_or_else(|| e.to_string(), str::to_string));
        }
        Ok(v)
    }

    fn state(&self) -> Result<Value> {
        self.call(&["state"])
    }

    fn running(&self) -> bool {
        self.state().is_ok()
    }

    fn in_world(&self) -> Option<([f64; 3], f64)> {
        let s = self.state().ok()?;
        if s.get("in_world")?.as_bool()? {
            Some((pos_of(&s)?, s.get("speed_mps").and_then(Value::as_f64).unwrap_or(0.0)))
        } else {
            None
        }
    }

    fn log_path(&self) -> PathBuf {
        self.home.join(ATS_DIR).join("game.log.txt")
    }

    /// Waits until the game log has `needle` after byte `from` (a [`Game::log_lines`] mark).
    /// Reads only the new bytes each second: with the GPS graph dump the log passes 300 MB.
    fn wait_log(&self, from: u64, needle: &str, secs: u64) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        let mut pos = from;
        let mut carry = String::new();
        while Instant::now() < end {
            let (text, next) = self.log_bytes_from(pos);
            pos = next;
            carry.push_str(&text);
            if carry.contains(needle) {
                return true;
            }
            // Keep only the unfinished last line.
            carry = carry.rsplit_once('\n').map_or(carry.clone(), |(_, t)| t.to_string());
            std::thread::sleep(Duration::from_secs(1));
        }
        false
    }

    /// The log mark: its size in bytes now.
    fn log_lines(&self) -> u64 {
        std::fs::metadata(self.log_path()).map_or(0, |m| m.len())
    }

    /// The log text after byte `from` (from the start when the log is new and shorter), and the
    /// size read up to.
    fn log_bytes_from(&self, from: u64) -> (String, u64) {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = std::fs::File::open(self.log_path()) else { return (String::new(), from) };
        let len = f.metadata().map_or(0, |m| m.len());
        let from = if len < from { 0 } else { from };
        let mut buf = Vec::new();
        if f.seek(SeekFrom::Start(from)).is_err() || f.read_to_end(&mut buf).is_err() {
            return (String::new(), from);
        }
        (String::from_utf8_lossy(&buf).into_owned(), from + buf.len() as u64)
    }

    /// Menu launch, Continue, Drive: leaves the truck in the world.
    fn up(&self) -> Result<f64> {
        let t0 = Instant::now();
        if self.in_world().is_some() {
            return Ok(0.0);
        }
        if !self.running() {
            if !steam_running() {
                bail!("Steam is not running (the game exits with code 53 after 2.5 s). Start Steam first; the kit does not start it on the owner's desktop.");
            }
            std::fs::create_dir_all(&self.home)?;
            // 30 fps and the low look when the runner supports it; ignored by older runners.
            let _ = std::fs::write(self.home.join("gpu-profile.txt"), "low");
            let mut la: Vec<String> = ["launch", "--menu", "--no-queue", "--secs", "570", "--wait", "300", "--cfg", "r_mode_width=640", "--cfg", "r_mode_height=360", "--cfg", FPS_CFG].map(String::from).to_vec();
            if let Ok(x) = std::env::var("OTS_STOCK_CFG_EXTRA") {
                for kv in x.split(',').filter(|s| !s.is_empty()) {
                    la.extend(["--cfg".to_string(), kv.to_string()]);
                }
            }
            // `serve` adds `--long --secs N` (later values win in rw-run's parser).
            la.extend(self.launch_extra.iter().cloned());
            let l = self.call(&la.iter().map(String::as_str).collect::<Vec<_>>())?;
            if let Some(pid) = l.pointer("/state/pid").and_then(Value::as_u64) {
                below_normal(pid);
            }
            if l.pointer("/sdk/sdk_started").and_then(Value::as_bool) != Some(true) {
                let _ = self.call(&["sdk-start"]);
            }
        }
        // Console lines that must run at the menu, before the map loads (`serve`'s debug
        // switches: the GPS graph dump is written only while the map and its graph load).
        for line in &self.menu_console {
            let _ = self.call(&["console", line]);
        }
        let n = self.log_lines();
        self.call(&["click", "0.195", "0.436"])?; // Continue Career
        if !self.wait_log(n, "Initialized at", 600) {
            bail!("the save did not load within 600 s (no 'Initialized at' in the game log)");
        }
        std::thread::sleep(Duration::from_secs(3));
        self.call(&["click", "0.234", "0.924"])?; // Drive
        if self.drive_enter {
            std::thread::sleep(Duration::from_secs(5));
            let _ = self.call(&["key", "enter"]);
        }
        for round in 0..30 {
            if self.in_world().is_some() {
                return Ok(t0.elapsed().as_secs_f64());
            }
            if round == 8 {
                // Company Branding dialog after some loads: logo, then Confirm.
                let _ = self.call(&["click", "0.209", "0.414"]);
                std::thread::sleep(Duration::from_secs(1));
                let _ = self.call(&["click", "0.5", "0.942"]);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        bail!("not in the world 60 s after Drive; run `ots-stock state` and look at a picture")
    }

    fn down(&self) {
        let _ = self.call(&["quit"]);
    }

    /// Cheats on, then one console line.
    fn cheat(&self, line: &str) -> Result<()> {
        self.call(&["console", "rw_enable_cheats"])?;
        self.call(&["console", line])?;
        Ok(())
    }

    /// A teleport turns the engine off (rw-runner README), so every teleport is followed by `rw-run game engine-start`
    /// (ignition on and engine, confirmed from telemetry, up to 4 tries). A failure is reported, not fatal.
    fn engine_start(&self) -> Value {
        match self.call(&["engine-start"]) {
            Ok(_) => json!("ok"),
            Err(e) => json!(format!("failed: {e:#}")),
        }
    }

    /// Waits for the truck to stand still `need` s; returns the settled position.
    fn settle(&self, need: f64, max_s: u64) -> Result<[f64; 3]> {
        let mut s = Settle::new(need);
        let end = Instant::now() + Duration::from_secs(max_s);
        while Instant::now() < end {
            if let Some((p, v)) = self.in_world()
                && s.push(p, v, Instant::now()) {
                    return Ok(p);
                }
            std::thread::sleep(Duration::from_millis(500));
        }
        bail!("the truck did not settle within {max_s} s")
    }
}

fn pos_of(s: &Value) -> Option<[f64; 3]> {
    let a = s.get("position")?.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
}

fn steam_running() -> bool {
    Command::new("tasklist").args(["/FI", "IMAGENAME eq steam.exe", "/NH"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("steam.exe"))
}

fn below_normal(pid: u64) {
    let _ = Command::new("powershell").args(["-NoProfile", "-Command", &format!("(Get-Process -Id {pid}).PriorityClass='BelowNormal'")]).output();
}

// ---------- road check (wts-nav) ----------

struct Road {
    graph: wts_nav::Graph,
}

struct RoadHit {
    distance: f64,
    at: [f64; 3],
    yaw: Option<f64>,
}

impl Road {
    fn open() -> Result<Self> {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| DEFAULT_GAME.into());
        let path = wts_nav::cache::path_for(Path::new(&game))?;
        if !path.is_file() {
            bail!("no cached lane graph at {} (run `wts-nav build --game DIR` once)", path.display());
        }
        Ok(Self { graph: wts_nav::cache::load(&path)? })
    }

    fn nearest(&self, p: [f64; 3]) -> Option<RoadHit> {
        let h = self.graph.nearest(p, 1.0)?;
        let n = self.graph.local_points(h.edge).len();
        let mut yaw = None;
        if n >= 2 {
            let i = (0..n).min_by(|&a, &b| dist3(self.graph.point(h.edge, a), h.position).total_cmp(&dist3(self.graph.point(h.edge, b), h.position))).unwrap_or(0);
            let (a, b) = if i + 1 < n { (i, i + 1) } else { (i - 1, i) };
            let (pa, pb) = (self.graph.point(h.edge, a), self.graph.point(h.edge, b));
            yaw = Some(yaw_of(pb[0] - pa[0], pb[2] - pa[2]));
        }
        Some(RoadHit { distance: dist3(p, h.position), at: h.position, yaw })
    }
}

// ---------- subcommands ----------

fn cmd_teleport(a: &Args) -> Result<Value> {
    let target = a.pos.get(1).ok_or_else(|| anyhow!("usage: teleport x;y;z[;yaw]"))?;
    let (v, want) = parse_target(target)?;
    let home = home_dir(a);
    let g = Game::new(&home);
    let t0 = Instant::now();
    g.up()?;
    let need = a.num("--settle", 5.0);
    let road_m = a.num("--road-m", 4.0);
    if a.flag("--exact") {
        // One teleport, no road check, no retry; read the pose back and report the error.
        g.cheat(&target_line(&v))?;
        let at = g.settle(need, 120)?;
        let engine = g.engine_start();
        let s = g.state()?;
        let heading_turns = s.get("heading_turns").and_then(Value::as_f64);
        let horiz = ((at[0] - want[0]).powi(2) + (at[2] - want[2]).powi(2)).sqrt();
        let mut out = json!({ "target": v, "settled_at": at, "offset_m": dist3(at, want), "offset_horizontal_m": horiz, "offset_xyz": [at[0] - want[0], at[1] - want[1], at[2] - want[2]], "heading_turns": heading_turns, "seconds": t0.elapsed().as_secs_f64() });
        out["engine_start"] = engine;
        if let Some(yaw) = v.get(3) {
            // The state heading is in turns (0..1, counter-clockwise from north); target yaw is radians.
            out["target_yaw_turns"] = json!(yaw / std::f64::consts::TAU);
        }
        if a.flag("--quit") {
            g.down();
        }
        return Ok(out);
    }
    let road = if a.flag("--no-roadcheck") { None } else { Road::open().map_err(|e| eprintln!("road check unavailable: {e:#}")).ok() };

    let before = g.in_world().map(|(p, _)| p);
    g.cheat(&target_line(&v))?;
    let mut at = g.settle(need, 120)?;
    let moved = before.is_none_or(|b| dist3(b, at) > 0.5);
    let mut out = json!({ "target": want, "settled_at": at, "moved": moved });
    let mut hit = road.as_ref().and_then(|r| r.nearest(at));
    let mut retried = false;
    if let (Some(r), Some(h)) = (&road, &hit) {
        out["lane_distance_m"] = json!(h.distance);
        if h.distance > road_m {
            // Not on a road: retry at the nearest lane point, facing along the lane.
            let mut w = vec![h.at[0], h.at[1] + 0.3, h.at[2]];
            if let Some(y) = h.yaw {
                w.push(y);
            }
            g.cheat(&target_line(&w))?;
            at = g.settle(need, 120)?;
            retried = true;
            hit = r.nearest(at);
            out["retry_at"] = json!(w);
            out["settled_at"] = json!(at);
        }
    }
    out["retried"] = json!(retried);
    out["on_road"] = match (&road, &hit) {
        (Some(_), Some(h)) => json!(h.distance <= road_m),
        _ => Value::Null,
    };
    if let Some(h) = &hit {
        out["lane_distance_m"] = json!(h.distance);
    }
    out["engine_start"] = g.engine_start();
    out["seconds"] = json!(t0.elapsed().as_secs_f64());
    if a.flag("--quit") {
        g.down();
    }
    Ok(out)
}

/// `fps [--secs S]`: frame rate from the state `frame` counter over S seconds (default 10).
fn cmd_fps(a: &Args) -> Result<Value> {
    let g = Game::new(&home_dir(a));
    g.up()?;
    let secs = a.num("--secs", 10.0);
    let frame_of = |s: &Value| s.get("frame").and_then(Value::as_f64);
    let t0 = Instant::now();
    let f0 = frame_of(&g.state()?).ok_or_else(|| anyhow!("state has no frame counter"))?;
    std::thread::sleep(Duration::from_secs_f64(secs));
    let s1 = g.state()?;
    let t1 = Instant::now();
    let f1 = frame_of(&s1).ok_or_else(|| anyhow!("state has no frame counter"))?;
    let dt = t1.duration_since(t0).as_secs_f64();
    Ok(json!({ "frames": f1 - f0, "seconds": dt, "fps": (f1 - f0) / dt, "cap_cfg": FPS_CFG }))
}

/// A save source the game just wrote: a folder under save/ whose files changed.
fn changed_slot(profile: &Path, before: &[(String, std::time::SystemTime)]) -> Option<String> {
    let mut best: Option<(String, std::time::SystemTime)> = None;
    for e in std::fs::read_dir(profile.join("save")).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(t) = e.path().join("game.sii").metadata().and_then(|m| m.modified()) else { continue };
        let old = before.iter().find(|(n, _)| *n == name).map(|(_, t)| *t);
        if old.is_none_or(|o| t > o) && best.as_ref().is_none_or(|(_, bt)| t > *bt) {
            best = Some((name, t));
        }
    }
    best.map(|(n, _)| n)
}

fn snapshot(profile: &Path) -> Vec<(String, std::time::SystemTime)> {
    std::fs::read_dir(profile.join("save"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().into_owned(), e.path().join("game.sii").metadata().ok()?.modified().ok()?)))
        .collect()
}

fn cmd_save(a: &Args) -> Result<Value> {
    let label = a.pos.get(1).ok_or_else(|| anyhow!("usage: save <label>"))?.clone();
    let home = home_dir(a);
    let profile = find_profile(&home, a)?;
    let g = Game::new(&home);
    let t0 = Instant::now();
    g.up()?;
    // Save only a standing truck, so the reload check compares like with like.
    let pos = g.settle(a.num("--settle", 3.0), 120)?;
    let state = g.state()?;
    let before = snapshot(&profile);
    let n = g.log_lines();
    // The game's own quicksave (ScrollLock) never touches the scrambled text box; the new
    // folder is then copied to the next free numbered slot. Fallbacks: the control, the console.
    let attempts: [&[&str]; 3] = [&["key", "vk:145"], &["press", "quicksave"], &["console", "save"]];
    let mut method = None;
    let mut src = None;
    for att in attempts {
        if g.call(att).is_err() {
            continue;
        }
        if g.wait_log(n, "Game save completed", 20) {
            std::thread::sleep(Duration::from_secs(1));
            if let Some(s) = changed_slot(&profile, &before) {
                method = Some(att.join(" "));
                src = Some(s);
                break;
            }
        }
    }
    let (method, src) = method.zip(src).ok_or_else(|| anyhow!("no save appeared (tried ScrollLock, press quicksave, console save); is the game in the world and unpaused?"))?;
    let slot = next_slot(&slots_of(&profile)).to_string();
    copy_dir(&profile.join("save").join(&src), &profile.join("save").join(&slot))?;
    let mut m = read_manifest(&profile);
    m["slots"][&slot] = json!({
        "label": label,
        "position": pos,
        "heading_turns": state.get("heading_turns"),
        "game_time_min": state.get("game_time_min"),
        "source": src,
        "method": method,
        "unix": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
    });
    write_manifest(&profile, &m)?;
    let mut out = json!({ "label": label, "slot": slot, "from": src, "method": method, "position": pos });
    if a.flag("--no-verify") {
        out["verified"] = Value::Null;
    } else {
        g.down(); // one game at a time
        let v = verify(&home, &profile, &slot, pos, a.flag("--keep"))?;
        out["verified"] = v["ok"].clone();
        out["reload"] = v;
    }
    out["seconds"] = json!(t0.elapsed().as_secs_f64());
    Ok(out)
}

/// Copy `profile` into `dest_profiles/<hex>` with only `slots` saves and the manifest.
fn copy_profile(profile: &Path, dest_root: &Path, slots: &[String], manifest_all: bool) -> Result<PathBuf> {
    let name = profile_name(profile)?;
    let dest = dest_root.join(hex_name(&name));
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::create_dir_all(&dest)?;
    for e in std::fs::read_dir(profile)?.flatten() {
        let (s, d) = (e.path(), dest.join(e.file_name()));
        if e.file_name() == "save" || e.file_name() == MANIFEST {
            continue;
        }
        if e.file_type()?.is_dir() {
            copy_dir(&s, &d)?;
        } else {
            std::fs::copy(&s, &d)?;
        }
    }
    for s in slots {
        copy_dir(&profile.join("save").join(s), &dest.join("save").join(s))?;
    }
    let mut m = read_manifest(profile);
    if !manifest_all
        && let Some(o) = m["slots"].as_object_mut() {
            o.retain(|k, _| slots.contains(k));
        }
    write_manifest(&dest, &m)?;
    Ok(dest)
}

/// Reload a slot in a throwaway home and compare the position with the one saved.
fn verify(home: &Path, profile: &Path, slot: &str, want: [f64; 3], keep: bool) -> Result<Value> {
    let t0 = Instant::now();
    let vhome = PathBuf::from(format!("{}-verify", home.display()));
    let _ = std::fs::remove_dir_all(&vhome);
    copy_profile(profile, &profiles_dir(&vhome), &[slot.to_string()], false)?;
    let g = Game::new(&vhome);
    let r = (|| -> Result<Value> {
        g.up()?;
        let got = g.settle(3.0, 60)?;
        let d = dist3(want, got);
        Ok(json!({ "ok": d <= 1.0, "distance_m": d, "saved": want, "reloaded": got }))
    })();
    g.down();
    if !keep {
        std::thread::sleep(Duration::from_secs(3));
        let _ = std::fs::remove_dir_all(&vhome);
    }
    let mut v = r?;
    v["seconds"] = json!(t0.elapsed().as_secs_f64());
    Ok(v)
}

fn cmd_export(a: &Args) -> Result<Value> {
    let label = a.pos.get(1).ok_or_else(|| anyhow!("usage: export <label> <dest>"))?;
    let dest = PathBuf::from(a.pos.get(2).ok_or_else(|| anyhow!("usage: export <label> <dest>"))?);
    let home = home_dir(a);
    let profile = find_profile(&home, a)?;
    let m = read_manifest(&profile);
    let slots: Vec<String> = if a.flag("--all") {
        m["slots"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default()
    } else {
        vec![slot_of_label(&m, label).ok_or_else(|| anyhow!("no label '{label}' in {}", profile.join(MANIFEST).display()))?]
    };
    let out = copy_profile(&profile, &dest, &slots, a.flag("--all"))?;
    Ok(json!({ "exported": out.display().to_string(), "slots": slots, "label": label }))
}

fn cmd_import(a: &Args) -> Result<Value> {
    let src = PathBuf::from(a.pos.get(1).ok_or_else(|| anyhow!("usage: import <src>"))?);
    let src = if src.join("profile.sii").is_file() {
        src
    } else {
        let v: Vec<PathBuf> = std::fs::read_dir(&src)?.flatten().map(|e| e.path()).filter(|p| p.join("profile.sii").is_file()).collect();
        if v.len() != 1 {
            bail!("{} is not a profile folder and holds {} profile folders", src.display(), v.len());
        }
        v[0].clone()
    };
    let home = home_dir(a);
    if home.exists() {
        // Only ever replace a kit home.
        if !home.starts_with(run_root().join("stock-kit")) {
            bail!("{} exists outside the kit folder; not replacing it", home.display());
        }
        let g = Game::new(&home);
        if g.running() {
            g.down();
            std::thread::sleep(Duration::from_secs(5));
        }
        std::fs::remove_dir_all(&home)?;
    }
    let m = read_manifest(&src);
    let slot = match a.val("--slot") {
        Some(s) if s.parse::<u32>().is_ok() => s.to_string(),
        Some(l) => slot_of_label(&m, l).ok_or_else(|| anyhow!("no label '{l}' in the manifest"))?,
        None => {
            // The newest save of a copy is its highest numbered slot.
            let n = slots_of(&src).iter().filter_map(|s| s.parse::<u32>().ok()).filter(|&n| n < 1_000_000).max().ok_or_else(|| anyhow!("{} holds no numbered save", src.display()))?;
            n.to_string()
        }
    };
    let dest = copy_profile(&src, &profiles_dir(&home), std::slice::from_ref(&slot), false)?;
    std::fs::write(home.join("gpu-profile.txt"), "low")?;
    let mut out = json!({ "home": home.display().to_string(), "profile": dest.display().to_string(), "slot": slot });
    if a.flag("--launch") {
        let g = Game::new(&home);
        out["up_seconds"] = json!(g.up()?);
        out["state"] = g.state().map(|s| json!({ "position": s.get("position"), "speed_mps": s.get("speed_mps"), "trailer_connected": s.get("trailer_connected") }))?;
    }
    Ok(out)
}

/// `road x;y;z`: nearest lane of our own map data, no game needed.
fn cmd_road(a: &Args) -> Result<Value> {
    let (_, p) = parse_target(a.pos.get(1).ok_or_else(|| anyhow!("usage: road x;y;z"))?)?;
    let h = Road::open()?.nearest(p).ok_or_else(|| anyhow!("no lane near {p:?}"))?;
    Ok(json!({ "distance_m": h.distance, "lane_point": h.at, "yaw": h.yaw }))
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let a = Args::parse(&raw);
    DRIVE_ENTER.store(a.flag("--drive-enter"), std::sync::atomic::Ordering::Relaxed);
    let r = match a.pos.first().map(String::as_str) {
        Some("teleport") => cmd_teleport(&a),
        Some("fps") => cmd_fps(&a),
        Some("save") => cmd_save(&a),
        Some("export") => cmd_export(&a),
        Some("import") => cmd_import(&a),
        Some("road") => cmd_road(&a),
        Some("serve") => serve::cmd_serve(&a),
        Some("submit") => serve::cmd_submit(&a),
        Some("status") => serve::cmd_status(&a),
        Some("up") => Game::new(&home_dir(&a)).up().map(|s| json!({ "up_seconds": s })),
        Some("state") => Game::new(&home_dir(&a)).state(),
        Some("down") => {
            Game::new(&home_dir(&a)).down();
            Ok(json!({ "quit": true }))
        }
        _ => Err(anyhow!("usage: ots-stock import|up|road|teleport|save|export|state|down|serve|submit|status (see the header of crates/wts-stock/src/main.rs)")),
    };
    match r {
        Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()),
        Err(e) => {
            println!("{}", json!({ "error": format!("{e:#}") }));
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_names_match_the_game() {
        assert_eq!(hex_name("TesterPantasy"), "54657374657250616E74617379");
        assert_eq!(hex_name("RW"), "5257");
    }

    #[test]
    fn profile_name_is_read_unquoted() {
        assert_eq!(profile_name_of(" a: 1\n profile_name: TesterPantasy\n").as_deref(), Some("TesterPantasy"));
        assert_eq!(profile_name_of(" profile_name: \"Two Words\"").as_deref(), Some("Two Words"));
    }

    #[test]
    fn escaped_non_ascii_names_give_the_games_folder() {
        // How the text form of the run/re-checks-newgame/h1 profile.sii writes "ÉÉ".
        let n = profile_name_of(" profile_name: \"\\xc3\\x89\\xc3\\x89\"\n").unwrap();
        assert_eq!(n, "ÉÉ");
        assert_eq!(hex_name(&n), "C389C389");
        assert_eq!(profile_name_of(" profile_name: \"a\\\\b\\\"c\\xZZ\"").as_deref(), Some("a\\b\"c\\xZZ"));
    }

    #[test]
    fn next_slot_skips_the_console_slot() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(next_slot(&s(&["1", "4", "autosave", "4294967295", "quicksave"])), 5);
        assert_eq!(next_slot(&s(&["autosave"])), 1);
    }

    #[test]
    fn yaw_is_counter_clockwise_from_north() {
        assert!(yaw_of(0.0, -1.0).abs() < 1e-9);
        assert!((yaw_of(-1.0, 0.0) - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
    }

    #[test]
    fn settle_needs_still_time() {
        let t = Instant::now();
        let mut s = Settle::new(2.0);
        assert!(!s.push([0.0; 3], 0.0, t));
        assert!(!s.push([0.0; 3], 0.0, t + Duration::from_secs(1)));
        assert!(!s.push([1.0, 0.0, 0.0], 0.0, t + Duration::from_secs(2)));
        assert!(s.push([1.0, 0.0, 0.0], 0.0, t + Duration::from_secs(4)));
    }

    #[test]
    fn target_parses_with_and_without_yaw() {
        assert_eq!(parse_target("1;2;3").unwrap().1, [1.0, 2.0, 3.0]);
        assert_eq!(target_line(&parse_target("1;2;3;0.5").unwrap().0), "cheat teleport 1.00;2.00;3.00;0.50");
        assert!(parse_target("1;2").is_err());
    }

    #[test]
    fn label_lookup_takes_the_newest_slot() {
        let m = json!({ "slots": { "2": { "label": "x" }, "7": { "label": "x" }, "3": { "label": "y" } } });
        assert_eq!(slot_of_label(&m, "x").as_deref(), Some("7"));
        assert_eq!(slot_of_label(&m, "z"), None);
    }
}
