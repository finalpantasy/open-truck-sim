//! Plays the recorded inputs into our sim through its closed-loop drive port (`OTS_DRIVE_PORT`, `--fixed-step`:
//! every frame is 1/60 s and the world waits for the driver, crates/wts-app/src/drive_port.rs).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::diff::{Ours, Sample, input_at};

pub struct Cfg {
    pub ots: PathBuf,
    /// Working directory of `ots` (the checkout with the `cache` folder).
    pub cwd: PathBuf,
    /// A copy of the profile folder; `ots` writes its quicksave into it.
    pub profile: PathBuf,
    pub slot: String,
    pub port: u16,
    pub log: PathBuf,
}

/// Frames before the script starts: the truck settles on the ground like the stock truck did before its first tick.
const WARMUP: u32 = 180;
const FPS: f64 = 60.0;

pub fn parse_state(line: &str) -> Option<Ours> {
    let w: Vec<&str> = line.split_whitespace().collect();
    if w.first() != Some(&"s") || w.len() < 18 {
        return None;
    }
    let f = |i: usize| w[i].parse::<f64>().ok();
    let used = f(13)?;
    Some(Ours {
        t: f(1)?,
        pos: [f(2)?, f(3)?, f(4)?],
        heading_deg: f(5)?,
        speed: f(6)?,
        gear: f(7)?,
        rpm: f(12)?,
        fuel_used: (used >= 0.0).then_some(used),
        pedals: [f(14)?, f(15)?, f(16)?],
        flags: w[17].parse().ok()?,
    })
}

struct Port {
    r: BufReader<TcpStream>,
    w: TcpStream,
}

impl Port {
    fn cmd(&mut self, c: &str) -> Result<Ours> {
        writeln!(self.w, "{c}")?;
        let mut l = String::new();
        if self.r.read_line(&mut l)? == 0 {
            bail!("the sim closed the drive port");
        }
        parse_state(&l).with_context(|| format!("state line: {l}"))
    }

    fn d(&mut self, n: u32, i: [f64; 3]) -> Result<Ours> {
        writeln!(self.w, "d {n} {:.4} {:.4} {:.4}", i[0], i[1], i[2])?;
        let mut l = String::new();
        if self.r.read_line(&mut l)? == 0 {
            bail!("the sim closed the drive port");
        }
        parse_state(&l).with_context(|| format!("state line: {l}"))
    }
}

pub fn replay(c: &Cfg, rec: &[Sample]) -> Result<Vec<Ours>> {
    let mut child = Command::new(&c.ots)
        .current_dir(&c.cwd)
        .args(["play", "--profile"])
        .arg(&c.profile)
        .args(["--save-slot", &c.slot, "--fixed-step", "--rules", "--hidden", "--mute"])
        .env("OTS_DRIVE_PORT", c.port.to_string())
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&c.log)?)
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| c.ots.display().to_string())?;
    let out = drive(c, rec, &mut child);
    let _ = child.kill(); // our own child, by handle
    let _ = child.wait();
    out
}

fn connect(port: u16, child: &mut std::process::Child) -> Result<TcpStream> {
    let end = Instant::now() + Duration::from_secs(420);
    while Instant::now() < end {
        if let Ok(s) = TcpStream::connect(("127.0.0.1", port)) {
            return Ok(s);
        }
        if let Some(st) = child.try_wait()? {
            bail!("ots exited before the drive port opened ({st})");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    bail!("no drive port in 420 s")
}

fn drive(c: &Cfg, rec: &[Sample], child: &mut std::process::Child) -> Result<Vec<Ours>> {
    let s = connect(c.port, child)?;
    let mut p = Port { r: BufReader::new(s.try_clone()?), w: s };
    let warm = p.d(WARMUP, [0.0; 3])?;
    println!("ours: warm-up {WARMUP} frames done, at {:.2} {:.2} {:.2}, {:.2} m/s, flags {}", warm.pos[0], warm.pos[1], warm.pos[2], warm.speed, warm.flags);
    // The stock truck stood with the engine on and Drive selected when its recording began: E, then range up.
    let e = p.cmd("k KeyE")?;
    p.d(60, [0.0; 3])?;
    let g = p.cmd("g up")?;
    let w = p.d(60, [0.0; 3])?;
    let sp = p.cmd("p 0")?;
    p.d(60, [0.0; 3])?;
    println!("ours: parking brake off at {:.2} m/s, flags {}", sp.speed, sp.flags);
    if std::env::var_os("REPLAY_PROBE").is_some() {
        for k in ["k KeyT"] {
            p.cmd(k)?;
            let o = p.d(30, [0.0; 3])?;
            println!("probe {k}: flags {} coupled? gear {}", o.flags, o.gear);
        }
        for (name, n, i) in [("throttle", 120, [0.0, 1.0, 0.0]), ("brake", 240, [0.0, 0.0, 1.0])] {
            let o = p.d(n, i)?;
            println!("probe {name} {n} frames: {:.2} m/s gear {} {:.0} rpm pedals {:?} flags {}", o.speed, o.gear, o.rpm, o.pedals, o.flags);
        }
    }
    println!("ours: engine key then range up: gear {} -> {}, {:.0} rpm after", e.gear, g.gear, w.rpm);
    let end = rec.last().map_or(0.0, |s| s.t);
    let frames = (end * FPS) as u32;
    let mut out = Vec::with_capacity(frames as usize);
    for k in 0..frames {
        let mut o = p.d(1, input_at(rec, f64::from(k) / FPS))?;
        o.t = f64::from(k + 1) / FPS;
        out.push(o);
    }
    let _ = writeln!(p.w, "q");
    Ok(out)
}

pub fn copy_profile(from: &Path, to: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(to);
    fn rec(a: &Path, b: &Path) -> Result<()> {
        std::fs::create_dir_all(b)?;
        for e in std::fs::read_dir(a)? {
            let e = e?;
            let t = b.join(e.file_name());
            if e.path().is_dir() { rec(&e.path(), &t)? } else { std::fs::copy(e.path(), t).map(|_| ())? }
        }
        Ok(())
    }
    rec(from, to)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_a_state_line() {
        let o = super::parse_state("s 1.000 -96965.20 22.83 12647.40 180.0 0.00 1 1 0.0 0.0 180.0 650.0 0.0123 0.5 0.0 0.0 2").unwrap();
        assert_eq!((o.rpm, o.fuel_used, o.gear), (650.0, Some(0.0123), 1.0));
        assert!(super::parse_state("s 1 2 3").is_none());
    }
}
