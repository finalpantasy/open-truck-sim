//! Toll sites from the map: Trigger items whose actions hold `toll_onetime`, `toll_start` or `toll_end`
//! (tolls-enforcement-complete T2, T3, T6, G11). The polygon is the item's node corners; the first toll action
//! gives the gate type, its first number the toll (a start gate has none, an end gate the per-meter rate); a
//! negative number rejects the item (T3 step 2). `check_and trailer_count ...` actions before it are the class
//! test of T2 (forms in tolls-borders-ferries 1.3: `N`, `LO HI`, `> N`; the one-value form is equal within 0.01,
//! its open question OQ1). Stand-ins, open: the gate's own hookup circle (3.0 m, G1) lives in prefab and model
//! files this does not read, so the item polygon is the activation volume (RUN TG-R3 for the autopass offset);
//! the speed window is not applied (RUN TG-R1).
//!
//! [`Finder`] reads the 3x3 sectors around the truck on a background thread, so a warm sector cache (which skips
//! the map files) does not hide the items.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use wts_formats::map::ItemData;
use wts_formats::map::items::Trigger;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use crate::map::{self, Loaded, MapIndex, SECTOR_SIZE};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    OneTime,
    Start,
    End,
}

/// One `trailer_count` condition of a `check_and` action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cond {
    /// Equal within 0.01.
    Eq(f32),
    /// Closed interval.
    Range(f32, f32),
    /// Greater than.
    Gt(f32),
}

#[derive(Clone, Debug)]
pub struct Site {
    pub uid: u64,
    /// Polygon corners, ground plane (x, z), map metres.
    pub corners: Vec<[f64; 2]>,
    pub kind: Kind,
    /// One-time toll, or the end gate's rate; 0 for a start gate.
    pub toll: f32,
    pub trailers: Vec<Cond>,
}

impl Site {
    /// The `check_and trailer_count` class test with `n` trailers coupled (T2).
    pub fn passes(&self, n: u32) -> bool {
        let n = n as f32;
        self.trailers.iter().all(|c| match *c {
            Cond::Eq(v) => (n - v).abs() <= 0.01,
            Cond::Range(a, b) => n >= a - 0.01 && n <= b + 0.01,
            Cond::Gt(v) => n > v,
        })
    }

    /// Point in polygon (ground plane).
    pub fn contains(&self, x: f64, z: f64) -> bool {
        let c = &self.corners;
        let mut inside = false;
        let mut j = c.len().wrapping_sub(1);
        for i in 0..c.len() {
            let (a, b) = (c[i], c[j]);
            if (a[1] > z) != (b[1] > z) && x < (b[0] - a[0]) * (z - a[1]) / (b[1] - a[1]) + a[0] {
                inside = !inside;
            }
            j = i;
        }
        inside
    }
}

fn cond(s: &str) -> Option<Cond> {
    let w: Vec<&str> = s.split_whitespace().collect();
    if w.first() != Some(&"trailer_count") {
        return None;
    }
    let num = |i: usize| w.get(i)?.parse::<f32>().ok();
    match w.len() {
        2 => Some(Cond::Eq(num(1)?)),
        3 if w[1] == ">" => Some(Cond::Gt(num(2)?)),
        3 => Some(Cond::Range(num(1)?, num(2)?)),
        _ => None,
    }
}

/// The toll site of a Trigger item, if its actions hold a toll action (T3). `corner` resolves a node uid.
pub fn site(uid: u64, t: &Trigger, corner: &dyn Fn(u64) -> Option<[f64; 3]>) -> Option<Site> {
    let mut trailers = Vec::new();
    for a in &t.actions {
        let name = a.name.to_string();
        let params = a.body.params.as_ref();
        let kind = match name.as_str() {
            "check_and" => {
                for s in params.map(|p| p.1.strings.as_slice()).unwrap_or_default() {
                    trailers.extend(cond(&s.to_string_lossy()));
                }
                continue;
            }
            "toll_onetime" => Kind::OneTime,
            "toll_start" => Kind::Start,
            "toll_end" => Kind::End,
            _ => continue,
        };
        let toll = params.and_then(|p| p.0.first().copied()).unwrap_or(0.0);
        if toll < 0.0 {
            return None; // T3: rejected, the gate keeps its type
        }
        let corners: Vec<[f64; 2]> = t.node_uids.iter().filter_map(|u| corner(*u)).map(|p| [p[0], p[2]]).collect();
        return (corners.len() == t.node_uids.len() && corners.len() >= 3).then_some(Site { uid, corners, kind, toll, trailers });
    }
    None
}

/// Every toll site among the loaded items.
pub fn sites(map: &Loaded) -> Vec<Site> {
    map.items
        .iter()
        .filter_map(|i| match &i.data {
            ItemData::Trigger(t) => site(i.header.uid, t, &|u| map.node_pos(u)),
            _ => None,
        })
        .collect()
}

/// Toll sites over a ground box `[x0, z0, x1, z1]` of a stock map (loads the sectors; for counts and tests).
pub fn sites_in_box(vfs: &Vfs, jobs: &Jobs, map_name: &str, area: [f64; 4]) -> anyhow::Result<Vec<Site>> {
    let index = MapIndex::open(vfs, map_name);
    let sectors = index.sectors_in(area);
    let loaded = map::load(vfs, jobs, map_name, &sectors)?;
    let mut seen = HashSet::new();
    Ok(sites(&loaded).into_iter().filter(|s| seen.insert(s.uid)).collect())
}

/// Background reader of the toll sites around the truck.
pub struct Finder {
    game: PathBuf,
    map: String,
    busy: Arc<AtomicBool>,
    done: Arc<Mutex<Vec<Site>>>,
    last: Option<(i64, i64)>,
}

impl Finder {
    pub fn new(game: PathBuf, map: &str) -> Self {
        Self { game, map: map.into(), busy: Arc::default(), done: Arc::default(), last: None }
    }

    /// Call each frame with the truck's ground position; returns sites read since the last call.
    pub fn poll(&mut self, x: f64, z: f64) -> Vec<Site> {
        let cell = ((x / SECTOR_SIZE).floor() as i64, (z / SECTOR_SIZE).floor() as i64);
        if self.last != Some(cell) && !self.busy.swap(true, Ordering::AcqRel) {
            self.last = Some(cell);
            let (game, map, busy, done) = (self.game.clone(), self.map.clone(), self.busy.clone(), self.done.clone());
            let area = [x - SECTOR_SIZE, z - SECTOR_SIZE, x + SECTOR_SIZE, z + SECTOR_SIZE];
            std::thread::spawn(move || {
                let r = Vfs::open(&game).map_err(anyhow::Error::from).and_then(|v| sites_in_box(&v, &Jobs::new(2), &map, area));
                match r {
                    Ok(s) => done.lock().unwrap_or_else(|e| e.into_inner()).extend(s),
                    Err(e) => eprintln!("toll: world sites not read: {e:#}"),
                }
                busy.store(false, Ordering::Release);
            });
        }
        std::mem::take(&mut *self.done.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad() -> Site {
        let corners = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 20.0], [0.0, 20.0]];
        Site { uid: 1, corners, kind: Kind::OneTime, toll: 5.0, trailers: vec![Cond::Eq(0.0)] }
    }

    #[test]
    // G11 site 1: a point in the quad is inside, outside is not
    fn polygon_contains() {
        let s = quad();
        assert!(s.contains(5.0, 10.0) && !s.contains(11.0, 10.0) && !s.contains(5.0, 21.0));
    }

    #[test]
    // T2: trailer_count forms `0`, `2 10`, `> 1`
    fn class_conditions() {
        assert_eq!(cond("trailer_count 0"), Some(Cond::Eq(0.0)));
        assert_eq!(cond("trailer_count 2 10"), Some(Cond::Range(2.0, 10.0)));
        assert_eq!(cond("trailer_count > 1"), Some(Cond::Gt(1.0)));
        assert_eq!(cond("speed 3"), None);
        let s = quad();
        assert!(s.passes(0) && !s.passes(1));
    }
}

#[cfg(test)]
mod stock {
    use super::*;

    #[test]
    #[ignore = "reads the stock install: cargo test -p wts-world stock_route_count -- --ignored --nocapture"]
    // The stock toll sites within 30 m of the benchmark (Barstow gate) route, and in the whole map.
    fn stock_route_count() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = Vfs::open(std::path::Path::new(&game)) else { return };
        let route = wts_bench::route::Route::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bench/route-ats-gate.json"))).unwrap();
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in &route.points {
            lo = [lo[0].min(p[0]), lo[1].min(p[2])];
            hi = [hi[0].max(p[0]), hi[1].max(p[2])];
        }
        let jobs = Jobs::new(4);
        let near: Vec<Site> = sites_in_box(&vfs, &jobs, "usa", [lo[0] - 100.0, lo[1] - 100.0, hi[0] + 100.0, hi[1] + 100.0]).unwrap().into_iter().filter(|s| route.points.iter().any(|p| s.corners.iter().any(|c| (c[0] - p[0]).hypot(c[1] - p[2]) < 30.0))).collect();
        println!("route box x {:.0}..{:.0} z {:.0}..{:.0}: {} toll sites within 30 m of the route", lo[0], hi[0], lo[1], hi[1], near.len());
        let all = sites_in_box(&vfs, &jobs, "usa", [-1.0e7, -1.0e7, 1.0e7, 1.0e7]).unwrap();
 for s in all.iter().filter(|s| s.kind == Kind::OneTime && s.passes(0)) { println!("site {:#x} {:?} toll {} corners {:?}", s.uid, s.kind, s.toll, s.corners); }
        let k = |k: Kind| all.iter().filter(|s| s.kind == k).count();
        println!("usa base map: {} toll sites ({} one_time, {} start, {} end)", all.len(), k(Kind::OneTime), k(Kind::Start), k(Kind::End));
    }
}
