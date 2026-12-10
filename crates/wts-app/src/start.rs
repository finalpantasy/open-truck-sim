//! Where `ots play` starts: the map's cities, the lane to stand on in one,
//! the start-up picker and the settings file that remembers the last choice.
//!
//! - The city list is every City item of the map (the same data as
//!   `ots probe cities`). Reading it takes the whole map's sector files, so
//!   it is kept as a small text file (`.cities2`) beside the lane graph's cache and read
//!   from there on every later start.
//! - The settings file is `%LOCALAPPDATA%\OpenTruckSim\settings.txt`
//!   (`OTS_SETTINGS` names another file), lines of `key = value`. Lines this
//!   module does not know are kept as they are.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use wts_formats::map::ItemData;
use wts_formats::map::kdop::node_position;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_nav::query::LanePoint;
use wts_nav::{Graph, eflag, kind};
use wts_world::map::{self, MapIndex};

pub struct City {
    /// The game's token of the city (`barstow`, `las_vegas`).
    pub name: String,
    pub position: [f64; 3],
}

// ---- the city list ------------------------------------------------------------

fn list_path(nav_cache: &Path, map: &str) -> PathBuf {
    nav_cache.with_extension(format!("{map}.cities2"))
}

/// The city list kept from an earlier start, if there is one for this game version and map.
pub fn cached_cities(nav_cache: &Path, map: &str) -> Option<Vec<City>> {
    let text = std::fs::read_to_string(list_path(nav_cache, map)).ok()?;
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let name = parts.next()?.to_string();
        let mut p = [0.0; 3];
        for v in &mut p {
            *v = parts.next()?.parse().ok()?;
        }
        out.push(City { name, position: p });
    }
    (!out.is_empty()).then_some(out)
}

/// Reads every city of the map from the game's files (sorted by name) and keeps the list for the next start.
pub fn read_cities(vfs: &Vfs, jobs: &Jobs, map_name: &str, nav_cache: &Path) -> Result<Vec<City>> {
    let index = MapIndex::open(vfs, map_name);
    let all: Vec<&map::SectorName> = index.sectors.iter().collect();
    let loaded = map::load(vfs, jobs, map_name, &all)?;
    // A city is many City items, one per area of it (Chicago has 40, some of
    // them a strip of one street, some out of town): the largest area is
    // taken as where the city is.
    let mut areas = Vec::new();
    for item in &loaded.items {
        if let ItemData::City(city) = &item.data
            && let Some(n) = loaded.node(city.node_uid)
        {
            areas.push((city.city.to_string(), f64::from(city.width) * f64::from(city.height), node_position(n)));
        }
    }
    areas.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
    areas.dedup_by(|b, a| a.0 == b.0);
    let out: Vec<City> = areas.into_iter().map(|(name, _, position)| City { name, position }).collect();
    let mut text = String::new();
    for c in &out {
        text.push_str(&format!("{}\t{}\t{}\t{}\n", c.name, c.position[0], c.position[1], c.position[2]));
    }
    let path = list_path(nav_cache, map_name);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, text) {
        eprintln!("ots play: city list not kept ({}: {e})", path.display());
    }
    Ok(out)
}

/// The cities a typed name can mean: the one with exactly that name, else
/// those that start with it, else those that contain it. Case is ignored.
pub fn matches(cities: &[City], typed: &str) -> Vec<usize> {
    let t = typed.trim().to_lowercase().replace(' ', "_");
    if let Some(i) = cities.iter().position(|c| c.name.to_lowercase() == t) {
        return vec![i];
    }
    let starts: Vec<usize> = (0..cities.len()).filter(|&i| cities[i].name.to_lowercase().starts_with(&t)).collect();
    if !starts.is_empty() {
        return starts;
    }
    (0..cities.len()).filter(|&i| cities[i].name.to_lowercase().contains(&t)).collect()
}

fn columns(cities: &[City], which: &[usize]) -> String {
    let width = which.iter().map(|&i| cities[i].name.len()).max().unwrap_or(0) + 2;
    let per_row = (110 / width.max(1)).max(1);
    let mut out = String::new();
    for (k, &i) in which.iter().enumerate() {
        out.push_str(&format!("{:<width$}", cities[i].name));
        if k % per_row == per_row - 1 || k + 1 == which.len() {
            out.push('\n');
        }
    }
    out
}

/// The city of `--city NAME`: the exact name or a prefix only one city has.
pub fn find(cities: &[City], typed: &str) -> Result<usize> {
    let all: Vec<usize> = (0..cities.len()).collect();
    match matches(cities, typed)[..] {
        [one] => Ok(one),
        [] => bail!("no city matches \"{typed}\". The cities of this map:\n{}", columns(cities, &all)),
        ref many => bail!("\"{typed}\" fits {} cities; type more of the name:\n{}", many.len(), columns(cities, many)),
    }
}

/// The start-up picker, in the terminal: type part of a name and press Enter.
/// One match starts there; several are listed and the question comes again.
/// An empty line (or no terminal) takes `fallback`.
pub fn pick(cities: &[City], fallback: usize) -> usize {
    let all: Vec<usize> = (0..cities.len()).collect();
    print!("{}", columns(cities, &all));
    let stdin = std::io::stdin();
    let mut line = String::new();
    loop {
        print!("Start in which city? Type part of a name, then Enter (Enter alone: {}): ", cities[fallback].name);
        let _ = std::io::stdout().flush();
        line.clear();
        match stdin.lock().read_line(&mut line) {
            Ok(n) if n > 0 => {}
            _ => {
                println!();
                return fallback;
            }
        }
        if line.trim().is_empty() {
            return fallback;
        }
        match matches(cities, &line)[..] {
            [one] => return one,
            [] => println!("No city has \"{}\" in its name.", line.trim()),
            ref many => print!("{}", columns(cities, many)),
        }
    }
}

// ---- the lane to stand on -------------------------------------------------------

/// A place to start in a city: a point on a road lane of the drivable
/// network near `center`, and the driving direction there (x, z).
///
/// Only lanes of road items are taken (a prefab's lanes run through depots,
/// fuel stations and junctions), at least 40 m long, and the point is kept
/// 15 m from the lane's ends. The search goes outward from the centre in
/// rings and takes the nearest such lane of the first ring that has one.
/// The centre's height is not trusted: the lane decides it.
///
/// `nth` asks for the next such place (0 the first): each is at least 60 m
/// from the ones before it. The caller takes a later one when the collision
/// shows the first is under a bridge or under the ground.
pub fn city_pose(graph: &Graph, center: [f64; 3], nth: usize) -> Option<([f64; 3], [f64; 2], f32)> {
    let mut taken = [[0.0f64; 2]; 8];
    let mut count = 0;
    for ring in 0..=20 {
        let radius = f64::from(ring) * 150.0;
        let mut best: Option<(f64, u32, f32)> = None;
        for k in 0..if ring == 0 { 1 } else { 12 } {
            let a = f64::from(k) * std::f64::consts::TAU / 12.0;
            let p = [center[0] + radius * a.cos(), center[1], center[2] + radius * a.sin()];
            let Some(hit) = graph.nearest_with(p, 0.0, eflag::MAIN) else { continue };
            let e = &graph.edges[hit.edge as usize];
            if e.kind != kind::ROAD || e.flags & (eflag::NOT_ROAD_LANE | eflag::DEAD_END | eflag::OFF_NETWORK) != 0 || e.length < 40.0 {
                continue;
            }
            let d = (hit.position[0] - center[0]).hypot(hit.position[2] - center[2]);
            let apart = taken[..count].iter().all(|t| (t[0] - hit.position[0]).hypot(t[1] - hit.position[2]) >= 60.0);
            if apart && d < 4000.0 && best.is_none_or(|b| d < b.0) {
                best = Some((d, hit.edge, hit.s.clamp(15.0, e.length - 15.0)));
            }
        }
        if let Some((d, edge, s)) = best {
            let mut pts = [LanePoint::default(); 8];
            let n = graph.ahead(edge, s, 6.0, &mut |g, e| g.first_continuation(e), &mut pts);
            if n >= 2 {
                let (a, b) = (pts[0].position, pts[n - 1].position);
                let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
                let len = dx.hypot(dz);
                if len > 0.5 {
                    if count == nth.min(taken.len() - 1) {
                        return Some((a, [dx / len, dz / len], d as f32));
                    }
                    taken[count] = [a[0], a[2]];
                    count += 1;
                }
            }
        }
    }
    None
}

/// The city nearest a position (index into `cities`).
pub fn nearest_city(cities: &[City], p: [f64; 3]) -> Option<usize> {
    (0..cities.len()).min_by(|&a, &b| {
        let d = |i: usize| (cities[i].position[0] - p[0]).hypot(cities[i].position[2] - p[2]);
        d(a).total_cmp(&d(b))
    })
}

// ---- the settings file ------------------------------------------------------------

fn settings_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("OTS_SETTINGS") {
        return Some(PathBuf::from(p));
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("OpenTruckSim").join("settings.txt"))
}

pub fn setting(key: &str) -> Option<String> {
    let text = std::fs::read_to_string(settings_path()?).ok()?;
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_string())
    })
}

/// Writes one setting; every other line of the file stays.
pub fn set_setting(key: &str, value: &str) -> Result<()> {
    let path = settings_path().context("no LOCALAPPDATA folder")?;
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut text = String::new();
    let mut done = false;
    for l in old.lines() {
        if l.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            if !done {
                text.push_str(&format!("{key} = {value}\n"));
            }
            done = true;
        } else {
            text.push_str(l);
            text.push('\n');
        }
    }
    if !done {
        text.push_str(&format!("{key} = {value}\n"));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    }
    wts_save::atomic::write_atomic(&path, text.as_bytes(), wts_save::atomic::Backup::Off).with_context(|| path.display().to_string())
}

// ---- where the start-up time goes ---------------------------------------------------

/// Wall time of each part of the start-up, in the order they ran.
pub struct Phases {
    last: Instant,
    parts: Vec<(&'static str, f64)>,
}

impl Phases {
    pub fn new() -> Phases {
        Phases { last: Instant::now(), parts: Vec::with_capacity(16) }
    }

    /// Ends the part that has run since the last call.
    pub fn mark(&mut self, name: &'static str) {
        let now = Instant::now();
        self.parts.push((name, now.duration_since(self.last).as_secs_f64()));
        self.last = now;
    }

    pub fn line(&self) -> String {
        self.parts.iter().map(|(n, s)| format!("{n} {s:.2} s")).collect::<Vec<_>>().join(", ")
    }
}

// ---- memory -----------------------------------------------------------------------------

/// Memory of this process right now, bytes: the working set (which counts
/// the pages of the memory-mapped stores Windows happens to keep in, so it
/// swings by gigabytes with what else runs on the PC) and the private bytes
/// (what the process itself allocated: the number that shows a leak).
/// Zeros where it cannot be read.
#[cfg(windows)]
pub fn memory_bytes() -> (u64, u64) {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota: [usize; 4],
        pagefile: usize,
        peak_pagefile: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, cb: u32) -> i32;
    }
    let mut c = Counters { cb: std::mem::size_of::<Counters>() as u32, ..Default::default() };
    // SAFETY: the pseudo-handle is always valid and `c` is a valid out-pointer of the stated size.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    if ok != 0 { (c.working_set as u64, c.pagefile as u64) } else { (0, 0) }
}

#[cfg(not(windows))]
pub fn memory_bytes() -> (u64, u64) {
    (0, 0)
}
