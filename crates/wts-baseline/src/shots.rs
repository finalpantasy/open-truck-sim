//! `wts-baseline shots`: one picture of the real game at each spot of a list, for the
//! stock-against-ours set of `docs/parity-set.md` (`ots parity` starts this command).
//!
//! ```text
//! wts-baseline shots --spots FILE --runner RW-RUN.EXE --repo ROADWRIGHT --mod START-MOD
//!                    --run-dir DIR --out DIR [--only ID,ID] [--size 1920x1080] [--time "13 0"]
//!                    [--weather 0] [--settle 14] [--cam cam2] [--console LINE]... [--per-launch N]
//!                    [--queue "spira-tool heavy -n parity-game -t 590 --game --"]
//! ```
//!
//! One launch covers as many spots as fit in eight minutes: the game starts in preview mode on
//! the first spot (`rw-run --start`), and the truck goes to each later spot with the game's
//! `cheat teleport`. A spot the teleport does not reach gets a launch of its own. Per spot:
//! - wait `--settle` seconds standing still (the map around the spot streams in);
//! - `g_set_time` and `g_set_weather` through the bridge's console, so every picture has the same
//!   clock and a clear sky (preview mode picks its own weather otherwise);
//! - the game's own screenshot, moved to `<out>/<id>.game.png`;
//! - `<out>/<id>.game.json`: where the truck stood (telemetry), which the engine camera is built
//!   from, and the game clock.
//!
//! `--queue` words go in front of every `rw-run` command, so each game launch (at most 570 s)
//! is its own job of the machine's job queue.
//!
//! Traffic is off (`g_traffic 0`), so no car differs between two captures.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{Pipe, Spot, spots, take};

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn console(pipe: &mut Pipe, line: &str) -> Result<()> {
    let reply = pipe.ask(&format!("{}\n", json!({ "cmd": "console", "line": line })))?.to_string();
    ensure!(reply.contains("\"ok\""), "console `{line}`: {reply}");
    Ok(())
}

/// Pedals up for `secs`; returns the last telemetry.
fn hold(pipe: &mut Pipe, secs: f64) -> Result<Value> {
    hold_steer(pipe, secs, 0.0)
}

/// [`hold`] with the steering held at `steer` (1 = full right).
fn hold_steer(pipe: &mut Pipe, secs: f64, steer: f64) -> Result<Value> {
    let t = Instant::now();
    loop {
        pipe.ask(&format!("{}\n", json!({ "cmd": "controls", "steering": steer, "throttle": 0.0, "brake": 0.0, "hold_ms": 1500 })))?;
        let v = pipe.state()?;
        if t.elapsed().as_secs_f64() >= secs {
            return Ok(v);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Without this the game runs its first-run hardware auto setup and picks graphics values per GPU (r_interior_shadow,
/// r_ssao, r_aa, r_sun_shadow_quality; FLi), so stills would depend on the machine. With it the config keeps the engine
/// defaults. `vs-stock render` refuses stock refs whose recorded config lacks it.
const ENGINE_DEFAULT_GFX: &str = "r_setup_done=1";

struct Args {
    runner: PathBuf,
    repo: String,
    start_mod: String,
    run_dir: PathBuf,
    out: PathBuf,
    size: (String, String),
    time: String,
    weather: String,
    settle: f64,
    cam: String,
    lines: Vec<String>,
    /// `--press NAME`: bridge inputs pressed once after the console lines (`light` steps the light switch).
    presses: Vec<String>,
    /// `--also CAM[:STEER]`: more pictures of each spot after the first, each from that camera
    /// input with the steering held at STEER (1 = full right); saved as `<id>.also<N>.game.png`.
    also: Vec<(String, f64)>,
    per_launch: usize,
    /// Words put in front of every `rw-run` command (a job queue).
    queue: Vec<String>,
}

pub fn main(mut args: Vec<String>) -> Result<()> {
    let file = spots(&take(&mut args, "--spots").context("--spots FILE")?)?;
    let size = take(&mut args, "--size").unwrap_or_else(|| "1920x1080".into());
    let (w, h) = size.split_once('x').context("--size WxH")?;
    let mut a = Args {
        runner: PathBuf::from(take(&mut args, "--runner").context("--runner RW-RUN.EXE")?),
        repo: take(&mut args, "--repo").context("--repo ROADWRIGHT")?,
        start_mod: take(&mut args, "--mod").context("--mod START-MOD")?,
        run_dir: PathBuf::from(take(&mut args, "--run-dir").context("--run-dir DIR")?),
        out: PathBuf::from(take(&mut args, "--out").context("--out DIR")?),
        size: (w.to_string(), h.to_string()),
        time: take(&mut args, "--time").unwrap_or_else(|| "13 0".into()),
        weather: take(&mut args, "--weather").unwrap_or_else(|| "0".into()),
        settle: take(&mut args, "--settle").map_or(Ok(14.0), |s| s.parse())?,
        cam: take(&mut args, "--cam").unwrap_or_else(|| "cam2".into()),
        lines: Vec::new(),
        presses: Vec::new(),
        also: Vec::new(),
        per_launch: take(&mut args, "--per-launch").map_or(Ok(usize::MAX), |s| s.parse())?,
        queue: take(&mut args, "--queue").map(|q| q.split_whitespace().map(str::to_string).collect()).unwrap_or_default(),
    };
    let only: Option<Vec<String>> = take(&mut args, "--only").map(|s| s.split(',').map(str::to_string).collect());
    while let Some(l) = take(&mut args, "--console") {
        a.lines.push(l);
    }
    while let Some(p) = take(&mut args, "--press") {
        a.presses.push(p);
    }
    while let Some(x) = take(&mut args, "--also") {
        let (cam, steer) = x.split_once(':').unwrap_or((&x, "0"));
        a.also.push((cam.to_string(), steer.parse().context("--also CAM[:STEER]")?));
    }
    ensure!(args.is_empty(), "unknown arguments {args:?}");
    for p in [&a.run_dir, &PathBuf::from(&a.start_mod), &PathBuf::from(&a.repo), &a.runner, &a.out] {
        ensure!(p.is_absolute(), "{} must be an absolute path", p.display());
    }
    std::fs::create_dir_all(a.run_dir.join("reports"))?;
    std::fs::create_dir_all(&a.out)?;
    let todo: Vec<Spot> = file.spots.iter().filter(|s| only.as_ref().is_none_or(|o| o.contains(&s.id))).cloned().collect();

    // `next` is the first spot without a picture; a launch that takes none skips its first spot.
    let (mut next, mut failed) = (0, Vec::new());
    while next < todo.len() {
        let done = launch(&a, &file.map, &todo[next..])?;
        if done == 0 {
            eprintln!("  {}: no picture, spot skipped", todo[next].id);
            failed.push(todo[next].id.clone());
            next += 1;
        } else {
            next += done;
        }
    }
    println!("game pictures: {} of {} spots{}", todo.len() - failed.len(), todo.len(), if failed.is_empty() { String::new() } else { format!("; none for {}", failed.join(", ")) });
    ensure!(failed.is_empty(), "no game picture for {}", failed.join(", "));
    Ok(())
}

/// One game launch on `todo[0]`; returns how many spots from the front got a picture.
fn launch(a: &Args, map: &str, todo: &[Spot]) -> Result<usize> {
    let first = &todo[0];
    eprintln!("== launch on {} ({} spots to go)", first.id, todo.len());
    let home = a.run_dir.join("home");
    let start = format!("{},{},{},{},{}", first.pos[0], first.pos[1], first.pos[2], first.forward[0], first.forward[1]);
    let mut c = match a.queue.split_first() {
        Some((program, rest)) => {
            let mut c = Command::new(program);
            c.args(rest).arg(&a.runner);
            c
        }
        None => Command::new(&a.runner),
    };
    c.args(["launch", "--repo", &a.repo, "--mod", &a.start_mod, "--preview", map, "--bridge"])
        .arg("--home")
        .arg(&home)
        .args(["--start", &start])
        .args(["--secs", "570", "--settle", "570"])
        .args(["--cfg", &format!("r_mode_width={}", a.size.0), "--cfg", &format!("r_mode_height={}", a.size.1)])
        .args(["--cfg", "r_scale_x=1", "--cfg", "r_scale_y=1", "--cfg", "r_vsync=0", "--cfg", "t_limit_fps_inactive=1000"])
        .args(["--cfg", "g_traffic=0", "--cfg", "g_developer=1", "--cfg", "g_console=1"])
        .args(["--cfg", ENGINE_DEFAULT_GFX])
        .arg("--out")
        .arg(a.run_dir.join("reports").join(format!("{}.json", first.id)));
    let mut child = c.stdout(Stdio::null()).stderr(Stdio::piped()).spawn().with_context(|| format!("start {}", a.runner.display()))?;
    let mut pipe_name = None;
    let mut err = BufReader::new(child.stderr.take().context("stderr")?);
    let mut text = String::new();
    while err.read_line(&mut text)? > 0 {
        eprint!("  {text}");
        if let Some(i) = text.find(" pipe ") {
            pipe_name = Some(text[i + 6..].trim().to_string());
            break;
        }
        text.clear();
    }
    let drain = std::thread::spawn(move || {
        let mut l = String::new();
        while err.read_line(&mut l).is_ok_and(|n| n > 0) {
            eprint!("  {l}");
            l.clear();
        }
    });
    let done = match pipe_name {
        Some(name) => session(a, &name, &mut child, &home, todo),
        None => {
            eprintln!("  rw-run printed no pipe name");
            0
        }
    };
    let status = child.wait()?;
    let _ = drain.join();
    // Record the launch cvars and the config the game left, next to the pictures (`vs-stock render` checks both).
    let cvars = format!(
        "r_mode_width={}\nr_mode_height={}\nr_scale_x=1\nr_scale_y=1\nr_vsync=0\nt_limit_fps_inactive=1000\ng_traffic=0\ng_developer=1\ng_console=1\n{ENGINE_DEFAULT_GFX}\n",
        a.size.0, a.size.1
    );
    let _ = std::fs::write(a.out.join("launch-cvars.txt"), cvars);
    let _ = std::fs::copy(home.join("American Truck Simulator").join("config.cfg"), a.out.join("config.cfg"));
    eprintln!("  rw-run exit {status}");
    Ok(done)
}

fn session(a: &Args, pipe_name: &str, child: &mut std::process::Child, home: &Path, todo: &[Spot]) -> usize {
    let t0 = Instant::now();
    let mut done = 0;
    let mut pipe = None;
    let result = (|| -> Result<()> {
        let p = pipe.insert(loop {
            match Pipe::open(pipe_name) {
                Ok(p) => break p,
                Err(_) if t0.elapsed() < Duration::from_secs(300) => {
                    if child.try_wait()?.is_some() {
                        bail!("rw-run ended before the bridge pipe was free");
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(e) => bail!("bridge pipe {pipe_name}: {e}"),
            }
        });
        loop {
            let v = p.state()?;
            let placed = v["position"][0].as_f64().is_some_and(|x| x != 0.0);
            if placed && v["frame"].as_u64().unwrap_or(0) > 300 && v["paused"].as_bool() == Some(false) {
                break;
            }
            ensure!(t0.elapsed() < Duration::from_secs(300), "the game never reached a driving truck: {v}");
            std::thread::sleep(Duration::from_millis(100));
        }
        eprintln!("  truck placed after {:.1} s", t0.elapsed().as_secs_f64());
        hold(p, 4.0)?;
        console(p, "rw_enable_cheats")?;
        // No rain or overcast rolls during the run (the profile default is a small chance of them).
        console(p, "g_bad_weather_factor 0")?;
        for l in &a.lines {
            console(p, l)?;
        }
        for input in &a.presses {
            p.ask(&format!("{}\n", json!({ "cmd": "press", "input": input })))?;
            hold(p, 1.0)?;
        }
        // A press while the map still loads is lost, so the camera button goes twice... but a
        // second press of the same camera button steps to its next view, so check by picture.
        p.ask(&format!("{}\n", json!({ "cmd": "press", "input": a.cam })))?;
        hold(p, 2.0)?;
        let mut form: Option<usize> = None;
        for (i, spot) in todo.iter().enumerate().take(a.per_launch) {
            // rw-run ends the game at 570 s; a spot takes about 25 s.
            if t0.elapsed() > Duration::from_secs(500) {
                eprintln!("  eight minutes used: the next spots get a new launch");
                break;
            }
            if i > 0 {
                teleport(p, spot, &mut form)?;
            }
            let v = shot(a, p, home, spot)?;
            eprintln!("  {}: picture at {:.1},{:.1},{:.1} heading {:.4} turns, clock {} min", spot.id, f(&v["position"][0]), f(&v["position"][1]), f(&v["position"][2]), f(&v["heading"]), v["game_time_min"]);
            done += 1;
        }
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("  stopped after {done} pictures: {e:#}");
    }
    if let Some(mut p) = pipe {
        let _ = console(&mut p, "quit");
    }
    done
}

/// Turns the truck's heading (turns, 0 north, 0.25 west) is to the left of the spot's road direction.
fn heading_off(spot: &Spot, heading: f64) -> f64 {
    let want = (-spot.forward[0]).atan2(-spot.forward[1]) / std::f64::consts::TAU;
    (heading - want + 0.5).rem_euclid(1.0) - 0.5
}

/// `cheat teleport X;Y;Z;A;E`. The unit and sense of A are not documented, so the first
/// teleport of a launch tries the forms until the truck faces along the road.
fn teleport(pipe: &mut Pipe, spot: &Spot, form: &mut Option<usize>) -> Result<()> {
    let target = (-spot.forward[0]).atan2(-spot.forward[1]);
    let forms: Vec<usize> = match *form {
        Some(k) => vec![k],
        None => (0..16).collect(),
    };
    for k in forms {
        let sign = if k & 1 == 0 { 1.0 } else { -1.0 };
        let rad = sign * target + (k >> 2) as f64 * std::f64::consts::FRAC_PI_2;
        let angle = if k & 2 == 0 { rad } else { rad.to_degrees() };
        console(pipe, &format!("cheat teleport {};{};{};{angle:.5};0", spot.pos[0], spot.pos[1] + 0.3, spot.pos[2]))?;
        // A far spot loads first: wait until the truck is there and has come to rest.
        let t = Instant::now();
        let v = loop {
            let v = hold(pipe, 1.0)?;
            let d = (f(&v["position"][0]) - spot.pos[0]).hypot(f(&v["position"][2]) - spot.pos[2]);
            if d < 30.0 && f(&v["speed"]).abs() < 0.05 && t.elapsed() > Duration::from_secs(3) {
                break v;
            }
            ensure!(t.elapsed() < Duration::from_secs(60), "{}: 60 s after the teleport the truck is {d:.0} m from the spot", spot.id);
        };
        ensure!((f(&v["position"][1]) - spot.pos[1]).abs() < 15.0, "{}: the truck is at height {:.1}, the spot at {:.1}", spot.id, f(&v["position"][1]), spot.pos[1]);
        if heading_off(spot, f(&v["heading"])).abs() < 0.02 {
            if form.is_none() {
                eprintln!("  teleport heading form {k}");
            }
            *form = Some(k);
            return Ok(());
        }
    }
    bail!("{}: no teleport form left the truck facing along the road", spot.id)
}

/// Settles, sets clock and sky, takes the game's screenshot and writes the pose file.
fn shot(a: &Args, pipe: &mut Pipe, home: &Path, spot: &Spot) -> Result<Value> {
    console(pipe, &format!("g_set_weather {}", a.weather))?;
    // The debug line is on BEFORE the clock set and off two seconds after it (it floods the log): the first "Active change" line
    // names the pair stock draws while it fades to the new side (spec render-frame.md FMc).
    let log = home.join("American Truck Simulator").join("game.log.txt");
    let mark = std::fs::read_to_string(&log).map(|t| t.lines().count()).unwrap_or(0);
    console(pipe, "g_debug_environment 2")?;
    console(pipe, &format!("g_set_time {}", a.time))?;
    hold(pipe, 2.0)?;
    console(pipe, "g_debug_environment 0")?;
    let env_log = active_changes(&std::fs::read_to_string(&log).unwrap_or_default(), mark, 3);
    hold(pipe, (a.settle - 2.0).max(0.0))?;
    // The clock ran during the settle; set it again so every picture has the same sun.
    let mark2 = std::fs::read_to_string(&log).map(|t| t.lines().count()).unwrap_or(0);
    console(pipe, &format!("g_set_time {}", a.time))?;
    let v = hold(pipe, 2.0)?;
    let log_text = std::fs::read_to_string(&log).unwrap_or_default();
    let set2_s = first_stamp(&log_text, mark2, "");
    // The world's first frame is not logged; the player actor's creation is the last load step before it (the cloud keys of the launch pair run from about here).
    let world_s = first_stamp(&log_text, 0, "[actor] Initialized");
    let d = (f(&v["position"][0]) - spot.pos[0]).hypot(f(&v["position"][2]) - spot.pos[2]);
    ensure!(d < 30.0 && (f(&v["position"][1]) - spot.pos[1]).abs() < 15.0, "{}: the truck is {d:.0} m from the spot at height {:.1} (spot {:.1})", spot.id, f(&v["position"][1]), spot.pos[1]);
    let shot_s = snap(a, pipe, home, &spot.id, 0.0)?;
    let mut cam = a.cam.as_str();
    for (n, (also, steer)) in a.also.iter().enumerate() {
        if also != cam {
            pipe.ask(&format!("{}\n", json!({ "cmd": "press", "input": also })))?;
            cam = also;
        }
        hold_steer(pipe, 4.0, *steer)?;
        console(pipe, &format!("g_set_time {}", a.time))?;
        hold_steer(pipe, 1.0, *steer)?;
        snap(a, pipe, home, &format!("{}.also{}", spot.id, n + 1), *steer)?;
    }
    if cam != a.cam {
        pipe.ask(&format!("{}\n", json!({ "cmd": "press", "input": a.cam })))?;
    }
    let env = env_entries(pipe, home, a.also.last().map_or(0.0, |x| x.1))?;
    let pose = json!({
        "id": spot.id,
        "sky_entries": env,
        "env_log": env_log,
        "position": v["position"],
        "heading_turns": v["heading"],
        "pitch_turns": v["pitch"],
        "roll_turns": v["roll"],
        "game_time_min": v["game_time_min"],
        // Game-log seconds since launch (the log's own stamps, ms): the first log line after the second clock set and the screenshot line of the main picture.
        // With the first Active change stamp in env_log they give the real time since a cloud key first appeared (cloud shadow phase, spec render-frame.md FPd).
        "log_s": { "world": world_s, "set2": set2_s, "shot": shot_s },
        "time": a.time,
        "weather": a.weather,
        "camera": a.cam,
        "size": format!("{}x{}", a.size.0, a.size.1),
    });
    std::fs::write(a.out.join(format!("{}.game.json", spot.id)), serde_json::to_string_pretty(&pose)?)?;
    Ok(v)
}

/// Seconds of the log stamp `HH:MM:SS.mmm :` that starts a log line.
fn stamp_of(line: &str) -> Option<f64> {
    let s = line.trim_start().get(..12)?;
    let (h, rest) = s.split_once(':')?;
    let (m, rest) = rest.split_once(':')?;
    Some(h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0 + rest.parse::<f64>().ok()?)
}

/// The stamp of the first log line after line `skip` that contains `needle` (any line for an empty needle).
fn first_stamp(text: &str, skip: usize, needle: &str) -> Option<f64> {
    text.lines().skip(skip).filter(|l| l.contains(needle)).find_map(stamp_of)
}

/// The sky/fog entries the game drew this launch (RENDER-REF-ENTRY, spec FHa): `g_debug_environment 2` makes the game log its
/// "Regular weather" (in a fade "Active change") line `profile <name>[keyframe][entry]/<name>[keyframe][entry]` every frame;
/// one second of it is enough. Returns the first such line as text, or null when none was logged.
fn env_entries(pipe: &mut Pipe, home: &Path, steer: f64) -> Result<Value> {
    let log = home.join("American Truck Simulator").join("game.log.txt");
    let before = std::fs::read_to_string(&log).map(|t| t.lines().count()).unwrap_or(0);
    console(pipe, "g_debug_environment 2")?;
    hold_steer(pipe, 1.0, steer)?;
    console(pipe, "g_debug_environment 0")?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let line = text.lines().skip(before).find(|l| l.contains("Active change") || l.contains("Regular weather"));
    Ok(line.map_or(Value::Null, |l| json!(l.trim())))
}

/// The pair of profiles of an "Active change" line (the part after the first `profile `, before its `(mixed`).
fn change_pair(l: &str) -> &str {
    l.split_once("profile ").map_or(l, |p| p.1).split(" (mixed").next().unwrap_or("")
}

/// The first `max` "Active change" lines of the log after line `skip`, each pair of profiles once (the fade logs one line per frame).
fn active_changes(text: &str, skip: usize, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in text.lines().skip(skip).filter(|l| l.contains("Active change")) {
        if !out.iter().any(|o| change_pair(o) == change_pair(l)) {
            out.push(l.trim().to_string());
        }
        if out.len() == max {
            break;
        }
    }
    out
}

/// Takes the game's own screenshot and moves it to `<out>/<name>.game.png`.
fn snap(a: &Args, pipe: &mut Pipe, home: &Path, name: &str, steer: f64) -> Result<Option<f64>> {
    let log = home.join("American Truck Simulator").join("game.log.txt");
    let mark = std::fs::read_to_string(&log).map(|t| t.lines().count()).unwrap_or(0);
    let shots = home.join("American Truck Simulator").join("screenshot");
    let list = || -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(&shots).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "png")).collect()).unwrap_or_default();
        v.sort();
        v
    };
    for old in list() {
        let _ = std::fs::remove_file(old);
    }
    pipe.ask("{\"cmd\":\"press\",\"input\":\"screenshot\"}\n")?;
    let t = Instant::now();
    let png = loop {
        hold_steer(pipe, 0.3, steer)?;
        if let Some(p) = list().pop() {
            break p;
        }
        ensure!(t.elapsed() < Duration::from_secs(15), "{name}: no screenshot appeared");
    };
    // The file is listed before the game has finished writing it.
    hold_steer(pipe, 1.5, steer)?;
    std::fs::copy(&png, a.out.join(format!("{name}.game.png")))?;
    let _ = std::fs::remove_file(&png);
    Ok(first_stamp(&std::fs::read_to_string(&log).unwrap_or_default(), mark, "creenshot"))
}

#[cfg(test)]
mod launch_cfg_tests {
    #[test]
    fn first_stamp_finds_the_world_load_line_and_skips_marked_lines() {
        let t = "00:00:22.107 : [actor] Vehicle suspension class is heavy.\n00:00:22.128 : [actor] Initialized at [0.0;0.0;0.0]\n00:00:48.035 : g_set_time 23 0\n00:01:02.500 : [actor] Initialized again";
        assert_eq!(super::first_stamp(t, 0, "[actor] Initialized"), Some(22.128));
        assert_eq!(super::first_stamp(t, 2, "[actor] Initialized"), Some(62.5));
        assert_eq!(super::first_stamp(t, 3, "g_set_time"), None);
    }

    #[test]
    fn active_changes_keep_each_pair_once_after_the_mark() {
        let a = "[env] Active change (0.02): profile _desert.nice[8][9]/_desert.nice[9][9] (mixed 0.50) to profile _desert.nice[26][2]/_desert.nice[25][2] (mixed 0.33)";
        let b = a.replace("(0.02)", "(0.03)").replace("mixed 0.50", "mixed 0.51");
        let c = a.replace("[8][9]/_desert.nice[9][9]", "[9][9]/_desert.nice[10][9]");
        let text = format!("old line\n{a}\nnoise\n{b}\n{c}\n");
        let got = super::active_changes(&text, 1, 3);
        assert_eq!(got, vec![a.to_string(), c.clone()], "the second frame of the same pair is dropped");
        assert!(super::active_changes(&text, 5, 3).is_empty(), "lines before the mark do not count");
        assert_eq!(super::active_changes(&text, 0, 1).len(), 1);
    }

    #[test]
    fn log_stamps_read_seconds_and_pick_the_first_matching_line_after_the_mark() {
        assert_eq!(super::stamp_of("00:00:41.870 : [env] x"), Some(41.87));
        assert_eq!(super::stamp_of("01:02:03.500 : y"), Some(3723.5));
        assert_eq!(super::stamp_of("no stamp here"), None);
        let text = "00:00:01.000 : Screenshot old\n00:00:09.250 : noise\n00:00:10.500 : Screenshot saved\n";
        assert_eq!(super::first_stamp(text, 1, "creenshot"), Some(10.5));
        assert_eq!(super::first_stamp(text, 1, ""), Some(9.25));
        assert_eq!(super::first_stamp(text, 3, ""), None);
    }

    #[test]
    fn stock_launch_keeps_engine_default_graphics() {
        assert_eq!(super::ENGINE_DEFAULT_GFX, "r_setup_done=1");
    }
}
