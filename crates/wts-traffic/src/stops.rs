//! Stop log for the stock comparison (traffic-c4): how long each vehicle stands (speed under 0.5 m/s)
//! within a radius of a spot. The same rule runs on the headless sim and on the app's poses, and
//! the stock side is measured by the same rule on the memwatch samples.

use crate::sim::{Pose, MAX_VEHICLES};

/// One finished stand: start, end (seconds), position, edge, flags (red hold, junction hold, queued behind the player).
#[derive(Clone, Copy, Debug)]
pub struct Stand {
    pub t0: f64,
    pub t1: f64,
    pub at: [f64; 2],
    pub edge: u32,
    pub red: bool,
    pub row: bool,
    pub queued: bool,
}

#[derive(Clone, Copy)]
struct Run {
    stand: Stand,
    traced: bool,
}

pub struct StopLog {
    pub center: [f64; 2],
    pub radius: f64,
    runs: [Option<Run>; MAX_VEHICLES],
    was_near: [bool; MAX_VEHICLES],
    pub passes: u32,
    pub stands: Vec<Stand>,
}

impl StopLog {
    pub fn new(center: [f64; 2], radius: f64) -> Self {
        Self { center, radius, runs: [None; MAX_VEHICLES], was_near: [false; MAX_VEHICLES], passes: 0, stands: Vec::new() }
    }

    /// `X,Z,R` (several joined with `;`).
    pub fn parse(text: &str) -> Vec<Self> {
        text.split(';')
            .filter_map(|p| {
                let v: Vec<f64> = p.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                (v.len() == 3).then(|| Self::new([v[0], v[1]], v[2]))
            })
            .collect()
    }

    pub fn update(&mut self, poses: &[Pose], now: f64) {
        for (i, p) in poses.iter().enumerate().take(MAX_VEHICLES) {
            let near = p.alive && (p.position[0] - self.center[0]).hypot(p.position[2] - self.center[1]) <= self.radius;
            let still = near && p.speed < 0.5;
            self.passes += u32::from(near && !self.was_near[i]);
            self.was_near[i] = near;
            match (self.runs[i].as_mut(), still) {
                (Some(r), true) => {
                    r.stand.t1 = now;
                    r.stand.red |= p.held;
                    r.stand.row |= p.row_hold;
                    r.stand.queued |= p.queued;
                    if !r.traced && r.stand.t1 - r.stand.t0 > 10.0 {
                        r.traced = true;
                        println!("stand trace {}: {}", label_of(self.center), waits_for(poses, i, now));
                    }
                }
                (Some(r), false) => {
                    if r.stand.t1 - r.stand.t0 >= 1.0 {
                        self.stands.push(r.stand);
                    }
                    self.runs[i] = None;
                }
                (None, true) => self.runs[i] = Some(Run { traced: false, stand: Stand { t0: now, t1: now, at: [p.position[0], p.position[2]], edge: p.edge, red: p.held, row: p.row_hold, queued: p.queued } }),
                (None, false) => {}
            }
        }
    }

    /// Lines for the report: the summary, then the stands of 2 s or more, longest first.
    pub fn report(&mut self, label: &str) -> Vec<String> {
        for r in self.runs.iter_mut() {
            if let Some(r) = r.take() {
                if r.stand.t1 - r.stand.t0 >= 1.0 {
                    self.stands.push(r.stand);
                }
            }
        }
        let long = self.stands.iter().filter(|s| s.t1 - s.t0 >= 2.0).count();
        let mut out = vec![format!(
            "stops {label}: {} vehicle passes within {:.0} m of {:.1},{:.1}; {} stands of 1 s or more, {long} of 2 s or more, longest {:.1} s",
            self.passes,
            self.radius,
            self.center[0],
            self.center[1],
            self.stands.len(),
            self.stands.iter().map(|s| s.t1 - s.t0).fold(0.0, f64::max)
        )];
        let mut s = self.stands.clone();
        s.sort_by(|a, b| (b.t1 - b.t0).total_cmp(&(a.t1 - a.t0)));
        for s in s.iter().filter(|s| s.t1 - s.t0 >= 2.0) {
            out.push(format!(
                "stop {label}: t {:.1}..{:.1} ({:.1} s) at {:.1},{:.1} ({:.0} m) edge {} red {} junction hold {} queued {}",
                s.t0,
                s.t1,
                s.t1 - s.t0,
                s.at[0],
                s.at[1],
                (s.at[0] - self.center[0]).hypot(s.at[1] - self.center[1]),
                s.edge,
                s.red,
                s.row,
                s.queued
            ));
        }
        out
    }
}

fn label_of(c: [f64; 2]) -> String {
    format!("{:.0},{:.0}", c[0], c[1])
}

/// The waits-for chain of vehicle `i` when it has stood over 10 s: itself, then the vehicle (or player, or rule) it waited for at its
/// last step, then that one's obstacle, up to six links, so a loop or a stalled leader shows.
pub fn waits_for(poses: &[Pose], i: usize, now: f64) -> String {
    let mut out = format!("t {now:.1}");
    let mut cur = i;
    for hop in 0..6 {
        let p = &poses[cur];
        out += &format!(" | slot {cur} at {:.1},{:.1} edge {} v {:.2} gap {:.1} m waits for ", p.position[0], p.position[2], p.edge, p.speed, p.lead_gap);
        match p.lead_kind {
            k if k >= 100 && usize::from(k - 100) < poses.len() => {
                cur = usize::from(k - 100);
                if hop == 5 {
                    out += &format!("slot {cur}...");
                }
            }
            5 => {
                out += "the player";
                break;
            }
            k => {
                out += &format!("rule or signal (kind {k})");
                break;
            }
        }
    }
    out
}
