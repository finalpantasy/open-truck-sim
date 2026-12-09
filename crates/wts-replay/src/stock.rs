//! Records the scripted drive in the stock game, only through the kit (`ots-stock up`, Roadwright's `rw-run game ...`).
//! The script: idle 5 s, full throttle 20 s, coast 5 s, full brake to a stop, then 30 km/h with a gentle left turn.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::diff::{Sample, sample_to_json};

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
    n: u32,
}

impl Rec<'_> {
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
        }
        self.raw.push_str(&text);
        Ok(())
    }
}

pub fn record(p: &Paths) -> Result<()> {
    start_game(p)?;
    let mut r = Rec { p, raw: String::new(), last_speed: 0.0, n: 0 };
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
    rw(p, &["press", "gearup"])?;
    std::thread::sleep(Duration::from_millis(500));
    println!("phase idle 5 s");
    r.seg(5.0)?;
    println!("phase full throttle 20 s");
    r.drive(0.0, 1.0, 0.0)?;
    r.seg(9.6)?;
    r.drive(0.0, 1.0, 0.0)?;
    r.seg(10.3)?;
    println!("phase coast 5 s (speed {:.1} m/s)", r.last_speed);
    r.drive(0.0, 0.0, 0.0)?;
    r.seg(5.0)?;
    println!("phase full brake to a stop (speed {:.1} m/s)", r.last_speed);
    r.drive(0.0, 0.0, 1.0)?;
    for _ in 0..80 {
        r.seg(0.5)?;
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
        r.seg(0.4)?;
    }
    r.drive(0.0, 0.0, 0.0)?;
    r.seg(1.0)?;
    Ok(())
}
