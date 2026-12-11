//! `just shots-batch`: many workers' pictures in one GPU run.
//!
//! A worker who wants a picture writes one request file, `run/shot-requests/<name>.toml`:
//!
//! ```text
//! requester = "claude/veg-tufts"
//! out = "A:/dev/world-truck-sim/run/veg/tuft-front.png"
//! stand = "-95851.8,12555.4,lane"        # as ots play --stand: x,z,heading | x,y,z,heading | x,z,lane | x,z,lane-
//! cam = "14,30,3,50"                     # as --cam (dist,azimuth,height,fov[,aim_up[,aim_ahead]] or seat); or cam_abs = "x,y,z,yaw,pitch_down,fov"
//! flags = "--time 21:00"                 # optional: run-wide ots play flags; requests with the same flags share a run
//! exe = "A:/dev/wts-targets/<name>/release/ots.exe"   # optional: the build; default the coordinator's
//! ```
//!
//! The batch claims every pending request (moves it to `claimed/`), groups them by build and
//! flags, orders each group so the truck moves the shortest way from stand to stand, and runs
//! `ots play --still-list` once per group (at most `--max` pictures a run) through
//! `spira-tool heavy --gpu`. Each request ends in `done/` with a `.done` marker beside it: first
//! line `OK <picture>` or `FAILED <why>`, then the run's log.
//!
//! The file is flat TOML: `key = "value"` lines, `#` comments. Flags are split on spaces.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime};

/// Flags a request may not set: the batch owns the pictures and the window.
const OWNED: [&str; 11] = [
    "--still",
    "--still-list",
    "--still-name",
    "--stand",
    "--cam",
    "--cam-abs",
    "--shots",
    "--script",
    "--hidden",
    "--mute",
    "--size",
];

#[derive(Debug, Clone, PartialEq)]
struct Request {
    file: PathBuf,
    stem: String,
    requester: String,
    out: PathBuf,
    stand: String,
    /// `cam=` or `cam-abs=` and its value, as the still list writes them.
    cam: (&'static str, String),
    flags: Vec<String>,
    exe: String,
}

/// `key = "value"` or `key = value` lines; `#` starts a comment outside quotes.
fn parse_toml(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| format!("line {}: no `=`", n + 1))?;
        let v = v.trim();
        let value = if let Some(rest) = v.strip_prefix('"') {
            let mut s = String::new();
            let mut chars = rest.chars();
            loop {
                match chars.next() {
                    Some('"') => break,
                    Some('\\') => match chars.next() {
                        Some('n') => s.push('\n'),
                        Some(c) => s.push(c),
                        None => return Err(format!("line {}: unfinished string", n + 1)),
                    },
                    Some(c) => s.push(c),
                    None => return Err(format!("line {}: unfinished string", n + 1)),
                }
            }
            s
        } else {
            v.split('#').next().unwrap_or("").trim().to_string()
        };
        map.insert(k.trim().to_string(), value);
    }
    Ok(map)
}

fn request(file: &Path, text: &str, default_exe: &str) -> Result<Request, String> {
    let mut m = parse_toml(text)?;
    let mut need = |k: &str| {
        m.remove(k)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("no `{k}`"))
    };
    let out = PathBuf::from(need("out")?);
    let stand = need("stand")?;
    let cam = match (m.remove("cam"), m.remove("cam_abs")) {
        (Some(c), None) => ("cam", c),
        (None, Some(c)) => ("cam-abs", c),
        _ => return Err("give one of `cam` or `cam_abs`".into()),
    };
    let flags: Vec<String> = m
        .remove("flags")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    if let Some(f) = flags.iter().find(|f| OWNED.contains(&f.as_str())) {
        return Err(format!(
            "flag {f} belongs to the batch (use stand, cam, out)"
        ));
    }
    if out
        .extension()
        .is_none_or(|e| !e.eq_ignore_ascii_case("png"))
    {
        return Err("`out` must end in .png".into());
    }
    if stand.contains(char::is_whitespace) || cam.1.contains(char::is_whitespace) {
        return Err("`stand` and `cam` take no spaces".into());
    }
    let exe = m
        .remove("exe")
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| default_exe.to_string())
        .replace('\\', "/");
    let requester = m.remove("requester").unwrap_or_else(|| "?".into());
    if let Some(k) = m.keys().next() {
        return Err(format!(
            "unknown key `{k}` (requester, out, stand, cam, cam_abs, flags, exe)"
        ));
    }
    let stem = file
        .file_stem()
        .map_or_else(|| "request".into(), |s| s.to_string_lossy().into_owned());
    Ok(Request {
        file: file.to_path_buf(),
        stem,
        requester,
        out,
        stand,
        cam,
        flags,
        exe,
    })
}

/// The stand's ground position x, z (for ordering only).
fn xz(stand: &str) -> (f64, f64) {
    let v: Vec<f64> = stand
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    match (stand.contains("lane"), v.len()) {
        (true, n) if n >= 2 => (v[0], v[1]),
        (false, 3) => (v[0], v[1]),
        (false, 4) => (v[0], v[2]),
        _ => (0.0, 0.0),
    }
}

/// Nearest first from the first request: the truck (and the streaming) moves the least.
fn order(mut group: Vec<Request>) -> Vec<Request> {
    let mut out = Vec::with_capacity(group.len());
    if group.is_empty() {
        return out;
    }
    let mut at = xz(&group[0].stand);
    while !group.is_empty() {
        let i = (0..group.len())
            .min_by(|&a, &b| {
                let d = |r: &Request| {
                    let p = xz(&r.stand);
                    (p.0 - at.0).powi(2) + (p.1 - at.1).powi(2)
                };
                d(&group[a]).total_cmp(&d(&group[b]))
            })
            .unwrap_or(0);
        let r = group.remove(i);
        at = xz(&r.stand);
        out.push(r);
    }
    out
}

/// Requests with the same build and flags share a run; at most `max` pictures a run.
fn groups(reqs: Vec<Request>, max: usize) -> Vec<Vec<Request>> {
    let mut by: BTreeMap<(String, Vec<String>), Vec<Request>> = BTreeMap::new();
    for r in reqs {
        let mut key = r.flags.clone();
        key.sort();
        by.entry((r.exe.clone(), key)).or_default().push(r);
    }
    by.into_values()
        .flat_map(|g| {
            order(g)
                .chunks(max.max(1))
                .map(<[Request]>::to_vec)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn list_text(group: &[Request], root: &Path) -> String {
    let mut s = String::new();
    for r in group {
        let out = if r.out.is_absolute() {
            r.out.clone()
        } else {
            root.join(&r.out)
        };
        s += &format!(
            "# {} ({})\nstand={} {}={} out={}\n",
            r.stem,
            r.requester,
            r.stand,
            r.cam.0,
            r.cam.1,
            out.display().to_string().replace('\\', "/")
        );
    }
    s
}

fn mark(dir: &Path, r: &Request, first: &str, log: &Path) {
    let done = dir.join("done");
    let _ = fs::create_dir_all(&done);
    let _ = fs::rename(&r.file, done.join(format!("{}.toml", r.stem)));
    let _ = fs::write(
        done.join(format!("{}.done", r.stem)),
        format!(
            "{first}\nrequester {}\nlog {}\n",
            r.requester,
            log.display()
        ),
    );
    println!("  {:<28} {first}", r.stem);
}

/// `teaser: saved PATH (...) at T s, D s after the last`: path and seconds since the last picture.
fn saved(line: &str) -> Option<(String, f64, f64)> {
    let rest = line.strip_prefix("teaser: saved ")?;
    let (path, tail) = rest.split_once(" (")?;
    let at: f64 = tail.split(" at ").nth(1)?.split(' ').next()?.parse().ok()?;
    let gap: f64 = tail.split(", ").last()?.split(' ').next()?.parse().ok()?;
    Some((path.replace('\\', "/"), at, gap))
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .map(|i| args.drain(i..i + 2).nth(1).unwrap_or_default())
    };
    let dir = PathBuf::from(take("--dir").unwrap_or_else(|| "run/shot-requests".into()));
    let exe = take("--exe")
        .unwrap_or_else(|| "A:/dev/wts-targets/coord/release/ots.exe".into())
        .replace('\\', "/");
    let max: usize = take("--max").and_then(|m| m.parse().ok()).unwrap_or(12);
    let dry = args.iter().any(|a| a == "--dry-run");
    let root = std::env::current_dir().unwrap_or_default();
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (claimed, runs) = (
        dir.join("claimed"),
        root.join("run/shot-batch").join(stamp.to_string()),
    );
    let _ = fs::create_dir_all(&claimed);

    // Claim: a rename is atomic, so two batches never take the same request.
    let mut reqs = Vec::new();
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map(|d| {
            d.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|e| e == "toml"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for f in files {
        let to = claimed.join(f.file_name().unwrap_or_default());
        if !dry && fs::rename(&f, &to).is_err() {
            continue;
        }
        let file = if dry { f } else { to };
        match fs::read_to_string(&file)
            .map_err(|e| e.to_string())
            .and_then(|t| request(&file, &t, &exe))
        {
            Ok(r) => reqs.push(r),
            Err(e) if dry => println!("  {:<28} FAILED {e}", file.display()),
            Err(e) => mark(
                &dir,
                &Request {
                    file: file.clone(),
                    stem: file
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into(),
                    requester: "?".into(),
                    out: PathBuf::new(),
                    stand: String::new(),
                    cam: ("cam", String::new()),
                    flags: Vec::new(),
                    exe: String::new(),
                },
                &format!("FAILED {e}"),
                &file,
            ),
        }
    }
    if reqs.is_empty() {
        println!("shots-batch: no pending requests in {}", dir.display());
        return;
    }
    let all = groups(reqs, max);
    println!(
        "shots-batch: {} pictures in {} runs",
        all.iter().map(Vec::len).sum::<usize>(),
        all.len()
    );
    for (g, group) in all.iter().enumerate() {
        let run = runs.join(format!("g{g}"));
        let _ = fs::create_dir_all(&run);
        let list = run.join("list.txt");
        let _ = fs::write(&list, list_text(group, &root));
        let flags = &group[0].flags;
        println!(
            "run {g}: {} pictures, {} {}",
            group.len(),
            group[0].exe,
            flags.join(" ")
        );
        if dry {
            print!("{}", list_text(group, &root));
            continue;
        }
        let (out_log, err_log) = (run.join("out.txt"), run.join("err.txt"));
        let started = SystemTime::now();
        let t = Instant::now();
        let status = Command::new("spira-tool")
            .args([
                "heavy",
                "--gpu",
                "-n",
                &format!("shots-batch-g{g}"),
                "-t",
                "580",
                "--",
            ])
            .arg(&group[0].exe)
            .args(["play", "--still-list"])
            .arg(&list)
            .args(["--hidden", "--mute"])
            .args(flags)
            .stdin(Stdio::null())
            .stdout(fs::File::create(&out_log).map_or(Stdio::null(), Stdio::from))
            .stderr(fs::File::create(&err_log).map_or(Stdio::null(), Stdio::from))
            .status();
        let wall = t.elapsed().as_secs_f64();
        let text = fs::read_to_string(&out_log).unwrap_or_default();
        let startup = text.lines().find_map(|l| {
            l.strip_prefix("start-up: ")?
                .split(' ')
                .next()?
                .parse::<f64>()
                .ok()
        });
        let shots: Vec<(String, f64, f64)> = text.lines().filter_map(saved).collect();
        let last_at = shots.last().map_or(0.0, |s| s.1);
        println!(
            "run {g}: exit {:?}, {wall:.1} s wall (queue wait included), start-up {}, {} pictures by {last_at:.1} s of play ({:.1} s a picture after start-up)",
            status.as_ref().ok().and_then(|s| s.code()),
            startup.map_or("?".into(), |s| format!("{s:.2} s")),
            shots.len(),
            if shots.is_empty() {
                0.0
            } else {
                last_at / shots.len() as f64
            }
        );
        for r in group {
            let out = if r.out.is_absolute() {
                r.out.clone()
            } else {
                root.join(&r.out)
            };
            let fresh = fs::metadata(&out)
                .and_then(|m| m.modified())
                .is_ok_and(|m| m >= started);
            let key = out.display().to_string().replace('\\', "/");
            let first = match (fresh, shots.iter().find(|s| s.0 == key)) {
                (true, Some((_, at, gap))) => {
                    format!("OK {key} (at {at:.1} s of play, {gap:.1} s after the one before)")
                }
                (true, None) => format!("OK {key}"),
                _ => format!(
                    "FAILED no picture written (run exit {:?}; see the log)",
                    status.as_ref().ok().and_then(|s| s.code())
                ),
            };
            mark(&dir, r, &first, &out_log);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQ: &str = "requester = \"w1\"\nout = \"run/x/a.png\" # comment\nstand = \"1,2,lane\"\ncam = \"14,30,3,50\"\nflags = \"--time 21:00\"\n";

    #[test]
    fn request_fields() {
        let r = request(Path::new("q/a.toml"), REQ, "ots.exe").unwrap();
        assert_eq!(
            (
                r.stem.as_str(),
                r.out.to_str().unwrap(),
                r.cam.0,
                r.flags.len(),
                r.exe.as_str()
            ),
            ("a", "run/x/a.png", "cam", 2, "ots.exe")
        );
        assert!(
            request(Path::new("a.toml"), &REQ.replace("cam =", "cam_abs ="), "e")
                .is_ok_and(|r| r.cam.0 == "cam-abs")
        );
        assert!(request(Path::new("a.toml"), &format!("{REQ}cam_abs = \"1\"\n"), "e").is_err());
        assert!(
            request(
                Path::new("a.toml"),
                &REQ.replace("--time 21:00", "--stand 1,2,3"),
                "e"
            )
            .is_err()
        );
        assert!(
            request(
                Path::new("a.toml"),
                &format!("{REQ}colour = \"red\"\n"),
                "e"
            )
            .is_err()
        );
        assert!(request(Path::new("a.toml"), &REQ.replace("a.png", "a.jpg"), "e").is_err());
    }

    #[test]
    fn grouping_and_order() {
        let mk = |n: &str, stand: &str, flags: &str, exe: &str| {
            request(Path::new(&format!("{n}.toml")), &format!("out = \"{n}.png\"\nstand = \"{stand}\"\ncam = \"seat\"\nflags = \"{flags}\"\nexe = \"{exe}\"\n"), "d").unwrap()
        };
        let reqs = vec![
            mk("a", "0,0,lane", "", "x"),
            mk("b", "1000,0,90", "", "x"),
            mk("c", "10,5,0,0", "", "x"),
            mk("d", "0,0,lane", "--rain", "x"),
            mk("e", "0,0,lane", "", "y"),
        ];
        let g = groups(reqs.clone(), 12);
        assert_eq!(g.len(), 3);
        let names: Vec<Vec<&str>> = g
            .iter()
            .map(|g| g.iter().map(|r| r.stem.as_str()).collect())
            .collect();
        assert!(names.contains(&vec!["a", "c", "b"]), "{names:?}");
        assert_eq!(groups(reqs, 2).iter().map(Vec::len).sum::<usize>(), 5);
        assert!(list_text(&g[0], Path::new("R")).contains("stand="));
    }

    #[test]
    fn saved_line() {
        let s = saved(
            "teaser: saved A:/r/x.png (1920x1080, supersample 1) at 12.50 s, 6.25 s after the last",
        )
        .unwrap();
        assert_eq!(s, ("A:/r/x.png".to_string(), 12.5, 6.25));
    }
}
