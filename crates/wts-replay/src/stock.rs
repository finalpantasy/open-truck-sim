//! Records the scripted drive in the stock game, only through the kit (`ots-stock up`, Roadwright's `rw-run game ...`).
//! The script: idle 5 s, full throttle 20 s, coast 5 s, full brake to a stop, then 30 km/h with a gentle left turn.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::diff::{Sample, sample_to_json};

#[derive(Clone)]
pub struct Paths {
    /// Roadwright runner of the stock-serve build (named SDK channels, `telemetry HZ SECS OUT`).
    pub rw: PathBuf,
    /// The kit binary.
    pub kit: PathBuf,
    pub home: PathBuf,
    /// Pristine copy of the save folder the drive starts from.
    pub save: PathBuf,
    pub out: PathBuf,
}

const TURN_KMH: f64 = 30.0;
const HZ: u32 = 120;

fn rw(p: &Paths, args: &[&str]) -> Result<String> {
    let o = Command::new(&p.rw)
        .arg("game")
        .args(args)
        .current_dir(&p.home)
        .env("RW_GAME_HOME", &p.home)
        .env("ROADWRIGHT_REPO", std::env::var("ROADWRIGHT_REPO").unwrap_or_else(|_| "A:/dev/roadwright".into()))
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("{} game {args:?}", p.rw.display()))?;
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

fn profile_save_dir(home: &Path) -> Result<PathBuf> {
    let root = home.join("American Truck Simulator/profiles");
    let p = fs::read_dir(&root).with_context(|| root.display().to_string())?.filter_map(Result::ok).map(|e| e.path()).find(|p| p.is_dir()).context("no profile in the replay home")?;
    Ok(p.join("save"))
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let t = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &t)?;
        } else {
            fs::copy(e.path(), t)?;
        }
    }
    Ok(())
}

/// The fixed start: the game down, the pristine save over `autosave` (Continue loads it), the game up in the world.
fn start_game(p: &Paths) -> Result<()> {
    let _ = rw(p, &["quit"]);
    std::thread::sleep(Duration::from_secs(4));
    let save = profile_save_dir(&p.home)?;
    let auto = save.join("autosave");
    let _ = fs::remove_dir_all(&auto);
    copy_dir(&p.save, &auto)?;
    let st = Command::new(&p.kit)
        .args(["up", "--home"])
        .arg(&p.home)
        .env("OTS_STOCK_RW_RUN", &p.rw)
        .stdout(File::create(p.out.with_extension("up.txt"))?)
        .stderr(Stdio::null())
        .status()?;
    if !st.success() {
        bail!("ots-stock up failed, see {}", p.out.with_extension("up.txt").display());
    }
    Ok(())
}

/// Telemetry JSON lines into one sample per stock tick (`simulation_us` changes), on the stock clock.
pub fn samples_from_raw(raw: &str) -> Vec<Sample> {
    let mut out: Vec<Sample> = vec![];
    let (mut last_us, mut t0) = (0u64, None);
    for l in raw.lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        let Some(us) = v.get("simulation_us").and_then(Value::as_u64) else { continue };
        if us == last_us {
            continue;
        }
        last_us = us;
        let t0 = *t0.get_or_insert(us);
        let f = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let ch = |k: &str| v.pointer(&format!("/channels/{k}")).and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()));
        let i = |k: &str| v.pointer(&format!("/input/{k}")).and_then(Value::as_f64).unwrap_or(0.0);
        let pos = v.get("position").and_then(Value::as_array).map_or([0.0; 3], |a| [0, 1, 2].map(|j| a.get(j).and_then(Value::as_f64).unwrap_or(0.0)));
        out.push(Sample {
            t: (us - t0) as f64 / 1e6,
            // The bridge reports the semantic steering value, positive = left; our sim and the drive port say positive = right.
            input: [-i("steering"), i("throttle"), i("brake")],
            speed: f("speed"),
            rpm: f("engine_rpm"),
            gear: f("gear"),
            fuel: ch("truck.fuel.amount").unwrap_or(0.0),
            pos,
            heading: f("heading"),
            air: ch("truck.brake.air.pressure").unwrap_or(0.0),
        });
    }
    out
}

/// The bridge pipe serves one client at a time: a sampler (`telemetry HZ SECS OUT`) and a `drive` call cannot overlap.
/// The recorder therefore sends a drive command (the game holds it up to 10 s) and samples at 120 Hz in segments;
/// the gap at each command is the process start of `rw-run` (about 40 ms, a tick and a half).
struct Rec<'a> {
    p: &'a Paths,
    raw: String,
    last_speed: f64,
    last_rpm: f64,
    last_gear: f64,
    last_us: u64,
    first_us: u64,
    /// Gear presses of the manual modes: (stock simulation microseconds, control name).
    events: Vec<(u64, String)>,
    /// `g_trans` of this run: 1 sequential and 2 H-shifter get shifted by rpm; 0 and 3 shift themselves.
    mode: u32,
    n: u32,
}

impl Rec<'_> {
    /// A gear press in a manual mode, logged with the stock clock.
    fn press_gear(&mut self, up: bool) -> Result<()> {
        let g = self.last_gear as i64;
        let name = if self.mode == 2 { format!("gear{}", (g + if up { 1 } else { -1 }).clamp(1, 16)) } else { (if up { "gearup" } else { "geardown" }).to_string() };
        rw(self.p, &["press", &name])?;
        self.events.push((self.last_us, name));
        Ok(())
    }

    /// Samples `secs`; in the manual modes shifts by rpm every half second (up above 1650, down below 800 while moving).
    fn seg_shift(&mut self, secs: f64, throttle: bool) -> Result<()> {
        if self.mode != 1 && self.mode != 2 {
            return self.seg(secs);
        }
        let mut left = secs;
        let mut since = 9.0;
        while left > 0.01 {
            let d = left.min(0.5);
            self.seg(d)?;
            left -= d;
            since += d;
            if since > 1.2 && throttle && self.last_rpm > 1650.0 && self.last_gear < 16.0 {
                self.press_gear(true)?;
                since = 0.0;
            } else if since > 1.2 && self.last_rpm < 800.0 && self.last_gear > 1.0 && self.last_speed.abs() > 0.5 {
                self.press_gear(false)?;
                since = 0.0;
            }
        }
        Ok(())
    }

    fn drive(&self, steer: f64, thr: f64, brake: f64) -> Result<()> {
        rw(self.p, &["drive", &format!("{steer:.3}"), &format!("{thr:.3}"), &format!("{brake:.3}"), "10000"])?;
        Ok(())
    }

    /// Samples for `secs` and keeps the lines; `last_speed` is the newest speed.
    fn seg(&mut self, secs: f64) -> Result<()> {
        self.n += 1;
        let f = self.p.out.with_extension(format!("seg{}.jsonl", self.n));
        rw(self.p, &["telemetry", &HZ.to_string(), &format!("{secs:.3}"), &f.display().to_string()])?;
        let text = fs::read_to_string(&f).unwrap_or_default();
        let _ = fs::remove_file(&f);
        if let Some(v) = text.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok()) {
            self.last_speed = v.get("speed").and_then(Value::as_f64).unwrap_or(0.0);
            self.last_rpm = v.get("engine_rpm").and_then(Value::as_f64).unwrap_or(0.0);
            self.last_gear = v.get("gear").and_then(Value::as_f64).unwrap_or(0.0);
            self.last_us = v.get("simulation_us").and_then(Value::as_u64).unwrap_or(self.last_us);
            if self.first_us == 0 {
                self.first_us = text.lines().find_map(|l| serde_json::from_str::<Value>(l).ok()).and_then(|v| v.get("simulation_us").and_then(Value::as_u64)).unwrap_or(0);
            }
        }
        self.raw.push_str(&text);
        Ok(())
    }
}

pub fn record(p: &Paths) -> Result<()> {
    start_game(p)?;
    let mut r = Rec { p, raw: String::new(), last_speed: 0.0, last_rpm: 0.0, last_gear: 0.0, last_us: 0, first_us: 0, events: vec![], mode: 0, n: 0 };
    script(&mut r)?;
    let samples = samples_from_raw(&r.raw);
    if samples.len() < 100 {
        bail!("only {} stock ticks recorded", samples.len());
    }
    let body: Vec<String> = samples.iter().map(|s| sample_to_json(s).to_string()).collect();
    fs::write(&p.out, body.join("\n") + "\n")?;
    let _ = rw(p, &["quit"]);
    println!("recorded {} stock ticks over {:.1} s into {}", samples.len(), samples.last().map_or(0.0, |s| s.t), p.out.display());
    Ok(())
}

fn script(r: &mut Rec) -> Result<()> {
    let p = r.p;
    std::thread::sleep(Duration::from_secs(2));
    // Engine on and Drive selected before the recording starts; nothing else is pressed during the script.
    rw(p, &["press", "engineelect"])?;
    std::thread::sleep(Duration::from_millis(1500));
    rw(p, &["press", "engine"])?;
    std::thread::sleep(Duration::from_secs(2));
    rw(p, &["press", if r.mode == 2 { "gear1" } else { "gearup" }])?;
    std::thread::sleep(Duration::from_millis(500));
    println!("phase idle 5 s");
    r.seg(5.0)?;
    println!("phase full throttle 20 s");
    r.drive(0.0, 1.0, 0.0)?;
    r.seg_shift(9.6, true)?;
    r.drive(0.0, 1.0, 0.0)?;
    r.seg_shift(10.3, true)?;
    println!("phase coast 5 s (speed {:.1} m/s)", r.last_speed);
    r.drive(0.0, 0.0, 0.0)?;
    r.seg_shift(5.0, false)?;
    println!("phase full brake to a stop (speed {:.1} m/s)", r.last_speed);
    r.drive(0.0, 0.0, 1.0)?;
    for _ in 0..80 {
        r.seg_shift(0.5, false)?;
        if r.last_speed < 0.05 {
            break;
        }
    }
    // A brake held at a standstill selects reverse, so it is let go at once.
    r.drive(0.0, 0.0, 0.0)?;
    r.seg(2.0)?;
    println!("phase 30 km/h, gentle left turn");
    let target = TURN_KMH / 3.6;
    let (mut turning, mut turn_start) = (false, Instant::now());
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(60) {
        let v = r.last_speed;
        if !turning && v >= target - 0.3 {
            turning = true;
            turn_start = Instant::now();
        }
        if turning && turn_start.elapsed() > Duration::from_secs(8) {
            break;
        }
        let thr = (0.25 + 0.6 * (target - v)).clamp(0.0, 1.0);
        r.drive(if turning { -0.08 } else { 0.0 }, thr, 0.0)?;
        r.seg_shift(0.4, true)?;
    }
    // Stop, so the next run's save is at a standstill.
    r.drive(0.0, 0.0, 1.0)?;
    for _ in 0..80 {
        r.seg(0.5)?;
        if r.last_speed.abs() < 0.05 {
            break;
        }
    }
    r.drive(0.0, 0.0, 0.0)?;
    r.seg(1.0)?;
    Ok(())
}

/// The newest `"NAME" is:"V"` line of the game log: the cvar value the running game reports.
fn cvar_from_log(home: &Path, name: &str) -> Option<String> {
    let t = fs::read_to_string(home.join("American Truck Simulator/game.log.txt")).ok()?;
    let key = format!("\"{name}\" is:\"");
    t.lines().rev().find_map(|l| l.split_once(&key).map(|(_, r)| r.split('"').next().unwrap_or("").to_string()))
}

fn slots(home: &Path) -> Vec<String> {
    profile_save_dir(home).ok().and_then(|d| fs::read_dir(d).ok()).map(|r| r.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default()
}

/// One stock session: the game up on `p.save`, then one recording per mode in `modes`, each from a save written by the game at that start.
/// The header line of every recording carries the truck configuration (`cfg::stock_header`).
pub fn record_set(p: &Paths, name: &str, modes: &[u32], out_dir: &Path) -> Result<()> {
    start_game(p)?;
    std::thread::sleep(Duration::from_secs(3));
    let prof = profile_save_dir(&p.home)?.parent().map(Path::to_path_buf).context("profile")?;
    for &mode in modes {
        let before = slots(&p.home);
        let label = format!("{name}-m{mode}");
        let st = Command::new(&p.kit)
            .args(["save", &label, "--home"])
            .arg(&p.home)
            .arg("--no-verify")
            .env("OTS_STOCK_RW_RUN", &p.rw)
            .stdout(File::create(out_dir.join(format!("{label}.save.txt")))?)
            .stderr(Stdio::null())
            .status()?;
        let new: Vec<String> = slots(&p.home).into_iter().filter(|s| !before.contains(s)).collect();
        println!("save {label}: exit {st}, new slots {new:?}");
        let slot = new.first().cloned().context("the kit wrote no new slot")?;
        // The mode, set and read back by its cvar name in the running game.
        rw(p, &["console", &format!("g_trans {mode}")])?;
        rw(p, &["console", "g_trans"])?;
        std::thread::sleep(Duration::from_millis(800));
        let got = cvar_from_log(&p.home, "g_trans").unwrap_or_default();
        println!("{label}: g_trans set {mode}, game reports {got:?}");
        let mut cvars = vec![("g_trans".to_string(), got)];
        for c in ["g_retarder_auto", "g_motor_brake_auto", "g_hshifter_layout", "g_throttle_double_tap"] {
            rw(p, &["console", c])?;
            std::thread::sleep(Duration::from_millis(300));
            cvars.push((c.to_string(), cvar_from_log(&p.home, c).unwrap_or_default()));
        }
        let state: Value = serde_json::from_str(&rw(p, &["state"])?).unwrap_or(Value::Null);
        let mut q = p.clone();
        q.out = out_dir.join(format!("{label}.rec.jsonl"));
        let mut r = Rec { p: &q, raw: String::new(), last_speed: 0.0, last_rpm: 0.0, last_gear: 0.0, last_us: 0, first_us: 0, events: vec![], mode, n: 0 };
        script(&mut r)?;
        let samples = samples_from_raw(&r.raw);
        if samples.len() < 100 {
            bail!("{label}: only {} stock ticks recorded", samples.len());
        }
        let ev: Vec<Value> = r.events.iter().map(|(us, k)| serde_json::json!({ "t": (*us as f64 - r.first_us as f64) / 1e6, "press": k })).collect();
        let extra = serde_json::json!({ "name": label, "home": p.home.display().to_string(), "slot": slot, "mode": mode, "events": ev, "start": [samples[0].pos[0], samples[0].pos[1], samples[0].pos[2]] });
        let header = crate::cfg::stock_header(&prof.join("save").join(&slot).join("game.sii"), &state, &cvars, extra)?;
        let body: Vec<String> = samples.iter().map(|s| sample_to_json(s).to_string()).collect();
        fs::write(&q.out, format!("{}\n{}\n", serde_json::json!({ "config": header }), body.join("\n")))?;
        println!("recorded {label}: {} ticks over {:.1} s, {} gear presses, truck {} {} engine {} transmission {}", samples.len(), samples.last().map_or(0.0, |s| s.t), r.events.len(), header["brand"], header["model"], header["engine"], header["transmission"]);
    }
    let _ = rw(p, &["quit"]);
    Ok(())
}
