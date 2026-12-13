//! Truck limit data (enforcement.md 9.27.2 sign rules onto lanes, 9.23 stored limit S, 9.19.2 country cap): the
//! per-frame L the rules hook hands to `wts_rules` as `speed_limit_mps`, and the HUD limit sign.
//!
//! A worker thread reads the Sign items of the 4 km map sectors around the truck, turns each sign's `speed_limit`
//! rule (with its `additional_rules`) into entries on the road lanes it attaches to, and builds the lane graph's
//! predecessor lists once. The frame step only reads what the worker finished; it never waits on it.
//!
//! Not built (open, named in the report): the prefab lane-pick (a sign hosted by a prefab gets no rule here),
//! `traffic_rule_lane_count` (all same-carriageway lanes get the rule), the 9.27.2 item 9 pruning, the urban lane
//! bit 20 source (9.13: every lane is taken as rural), country rules on the path, and the 3 s hold before a re-snap
//! to a lane without speed-class bits.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

use glam::DVec3;
use wts_formats::vfs::Vfs;
use wts_nav::{Graph, SECTOR_SIZE, kind, link};
use wts_rules::enforcement::HudLimit;
use wts_rules::truck_limit::{CountryLimit, Entry, Latch, Move, lookup_on_lane, truck_limit};
use wts_traffic::signs::{PLAYER_TYPE, SignData, SignEntry, Types, project, sector_entries};

/// The lane under the truck: stock's nearest-lane fallback reach of the item lookup (rules.md 1.3.1 step 3).
const REACH_M: f32 = 3.125;

/// A sector's entries for the player's table: lane, place, limit in m/s and whether the rule's class mask holds the player.
fn player_entries(list: Vec<SignEntry>, types: &Types) -> Vec<(u32, f32, f32, bool)> {
    let tags = types.get(PLAYER_TYPE).map_or(&[][..], |v| v.as_slice());
    list.into_iter().map(|e| (e.lane, e.s, e.limit_mps, e.classes.holds(PLAYER_TYPE, tags))).collect()
}

fn predecessors(g: &Graph) -> (Vec<u32>, Vec<u32>) {
    let n = g.edges.len();
    let mut count = vec![0u32; n + 1];
    for e in g.edges.iter() {
        for &v in &g.succ[e.succ_start as usize..e.succ_start as usize + usize::from(e.succ_count)] {
            if v >> link::SHIFT == link::CONTINUE {
                count[link::edge(v) as usize + 1] += 1;
            }
        }
    }
    for i in 0..n {
        count[i + 1] += count[i];
    }
    let mut fill = count.clone();
    let mut list = vec![0u32; count[n] as usize];
    for (id, e) in g.edges.iter().enumerate() {
        for &v in &g.succ[e.succ_start as usize..e.succ_start as usize + usize::from(e.succ_count)] {
            if v >> link::SHIFT == link::CONTINUE {
                let t = link::edge(v) as usize;
                list[fill[t] as usize] = id as u32;
                fill[t] += 1;
            }
        }
    }
    (count, list)
}

/// Rule entries per lane, sorted by position; built and sorted on the worker, swapped in whole by the frame step.
pub type LaneEntries = HashMap<u32, Box<[Entry]>>;

/// What the worker hands back.
enum Done {
    Preds(Arc<(Vec<u32>, Vec<u32>)>),
    Entries(Arc<LaneEntries>),
}

/// The ring of sectors read around the truck's sector (3 x 3), and how far a read sector may lie before it is dropped.
const RING: i32 = 1;
const KEEP: i32 = 2;
/// Seconds before the worker tries a sector whose read failed again.
const RETRY_S: u64 = 5;
/// The 9.23.2 walk back through single predecessors stops after this many lanes (a frame-time bound, not a stock
/// value: no stock limit was read; a chain this long without a merge does not occur on the stock map's ramps).
const MAX_WALK: usize = 256;
/// Lane speed classes in the order of [`class_index`].
const CLASSES: [&str; 6] = ["local_road", "divided_road", "freeway", "expressway", "motorway", "slow_road"];

fn class_index(class: &str) -> usize {
    CLASSES.iter().position(|c| *c == class).unwrap_or(0)
}

/// The sorted per-lane table of every read sector.
pub(crate) fn lane_table(sectors: &HashMap<(i32, i32), Vec<(u32, f32, f32, bool)>>) -> LaneEntries {
    let mut by: HashMap<u32, Vec<Entry>> = HashMap::new();
    for list in sectors.values() {
        for &(lane, s, limit_mps, applies) in list {
            by.entry(lane).or_default().push(Entry { s, limit_mps, applies });
        }
    }
    by.into_iter()
        .map(|(lane, mut v)| {
            v.sort_by(|a, b| a.s.total_cmp(&b.s));
            (lane, v.into_boxed_slice())
        })
        .collect()
}

/// The worker loop: keeps the ring around the last requested centre read, drops far sectors, retries failures.
fn worker(vfs: Arc<Vfs>, map: String, graph: Arc<Graph>, to_mps: f32, rx: Receiver<(i32, i32)>, tx: SyncSender<Done>) {
    if tx.send(Done::Preds(Arc::new(predecessors(&graph)))).is_err() {
        return;
    }
    let data = SignData::load(&vfs);
    let mut read: HashMap<(i32, i32), Vec<(u32, f32, f32, bool)>> = HashMap::new();
    let mut centre: Option<(i32, i32)> = None;
    loop {
        match rx.recv_timeout(std::time::Duration::from_secs(RETRY_S)) {
            Ok(c) => centre = Some(c),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
        let Some(c) = centre else { continue };
        let before = read.len();
        read.retain(|k, _| (k.0 - c.0).abs() <= KEEP && (k.1 - c.1).abs() <= KEEP);
        let mut changed = read.len() != before;
        for dz in -RING..=RING {
            for dx in -RING..=RING {
                let k = (c.0 + dx, c.1 + dz);
                if read.contains_key(&k) {
                    continue;
                }
                match sector_entries(&vfs, &map, &graph, &data, k, to_mps) {
                    Ok(list) => {
                        read.insert(k, player_entries(list, &data.types));
                        changed = true;
                    }
                    Err(e) => eprintln!("truck limit: sector {k:?} not read ({e:#}); retried in {RETRY_S} s"),
                }
            }
        }
        if changed && tx.send(Done::Entries(Arc::new(lane_table(&read)))).is_err() {
            return;
        }
    }
}

/// The per-frame L writer with its data. [`TruckLimit::frame`] does not allocate.
pub struct TruckLimit {
    tx: Option<SyncSender<(i32, i32)>>,
    rx: Option<Receiver<Done>>,
    /// The centre sector last sent to the worker; `None` until one was accepted.
    sent: Option<(i32, i32)>,
    entries: Arc<LaneEntries>,
    preds: Arc<(Vec<u32>, Vec<u32>)>,
    /// Truck class country table by `country id * CLASSES.len() + class index`.
    country: Box<[CountryLimit]>,
    latch: Latch,
    /// Country context: (country id, lane speed class index) of the last road lane held (9.23.1 item 2).
    context: Option<(u8, usize)>,
    pub last: f32,
}

fn country_table(vfs: &Vfs, miles: bool) -> Box<[CountryLimit]> {
    let limits = wts_traffic::limits::Limits::load(vfs, miles);
    (0..256 * CLASSES.len())
        .map(|i| {
            let t = limits.get((i / CLASSES.len()) as u8, CLASSES[i % CLASSES.len()]).1;
            CountryLimit { rural: t.rural, urban: t.urban, max: t.max }
        })
        .collect()
}

impl TruckLimit {
    fn new(vfs: &Vfs, miles: bool, preds: Arc<(Vec<u32>, Vec<u32>)>) -> TruckLimit {
        TruckLimit { tx: None, rx: None, sent: None, entries: Arc::new(HashMap::new()), preds, country: country_table(vfs, miles), latch: Latch::default(), context: None, last: 0.0 }
    }

    /// Starts the worker. `miles`: rule and table values are mph (ATS).
    pub fn start(vfs: Arc<Vfs>, map: String, graph: Arc<Graph>, miles: bool) -> TruckLimit {
        let (tx, wrx) = sync_channel::<(i32, i32)>(4);
        let (wtx, rx) = sync_channel::<Done>(4);
        let mut t = TruckLimit::new(&vfs, miles, Arc::new((Vec::new(), Vec::new())));
        let to_mps = if miles { 0.447_04 } else { 1.0 / 3.6 };
        let _ = std::thread::Builder::new().name("truck-limit".into()).spawn(move || worker(vfs, map, graph, to_mps, wrx, wtx));
        (t.tx, t.rx) = (Some(tx), Some(rx));
        t
    }

    /// No worker: the caller hands in the lane table ([`TruckLimit::swap_entries`]); the predecessor lists are built here.
    pub(crate) fn without_worker(vfs: &Vfs, graph: &Graph, miles: bool) -> TruckLimit {
        TruckLimit::new(vfs, miles, Arc::new(predecessors(graph)))
    }

    /// Swaps in a finished lane table and runs the lookup again when S came from one (reviewer 52e7587c item 1).
    pub(crate) fn swap_entries(&mut self, table: Arc<LaneEntries>) {
        self.entries = table;
        self.relookup();
    }

    fn relookup(&mut self) {
        let mut latch = self.latch;
        latch.relookup(|lane, s| self.lookup(lane, s));
        self.latch = latch;
    }

    fn take(&mut self) {
        loop {
            let d = match self.rx.as_ref().map(|r| r.try_recv()) {
                Some(Ok(d)) => d,
                Some(Err(TryRecvError::Disconnected)) => {
                    self.rx = None;
                    return;
                }
                _ => return,
            };
            match d {
                Done::Preds(p) => {
                    self.preds = p;
                    self.relookup();
                }
                Done::Entries(t) => self.swap_entries(t),
            }
        }
    }

    /// 9.23.2: the nearest applying entry at or behind `s` on the lane, then back through the lanes behind it while
    /// there is exactly one (a merge stops the walk: which branch stock follows there is not read).
    fn lookup(&self, lane: u32, s: f32) -> f32 {
        let at = |l: u32, s: f32| self.entries.get(&l).and_then(|v| lookup_on_lane(v, s));
        if let Some(v) = at(lane, s) {
            return if v > 0.0 { v } else { -1.0 };
        }
        let (c, l) = &*self.preds;
        let mut cur = lane;
        for _ in 0..MAX_WALK {
            if cur as usize + 1 >= c.len() {
                break;
            }
            let (a, b) = (c[cur as usize] as usize, c[cur as usize + 1] as usize);
            if b - a != 1 {
                break;
            }
            cur = l[a];
            if cur == lane {
                break;
            }
            if let Some(v) = at(cur, f32::INFINITY) {
                return if v > 0.0 { v } else { -1.0 };
            }
        }
        -1.0
    }

    /// One frame at truck position `p`: L in m/s (0 none, -1 a no-limit lane).
    pub fn frame(&mut self, g: &Graph, p: [f64; 3]) -> f32 {
        wts_trace::zone!("truck limit");
        self.take();
        let sector = ((p[0] / SECTOR_SIZE).floor() as i32, (p[2] / SECTOR_SIZE).floor() as i32);
        if self.sent != Some(sector) {
            if let Some(tx) = &self.tx {
                // A full queue is tried again next frame.
                if tx.try_send(sector).is_ok() {
                    self.sent = Some(sector);
                }
            }
        }
        let l = match g.nearest(p, 1.0).filter(|h| h.distance <= REACH_M) {
            None => {
                self.latch.lost();
                truck_limit(-1.0, None, false, HudLimit::Automatic, false)
            }
            Some(h) => self.on_lane(g, h.edge, project(g, h.edge, p).map_or(h.s, |x| x.0)),
        };
        if (l - self.last).abs() > 1e-4 {
            println!("truck limit: L={l:.4} m/s from {} at x {:.1} z {:.1}", if self.latch.stored > 0.0 && l > 0.0 { "sign" } else { "country" }, p[0], p[2]);
        }
        self.last = l;
        l
    }

    fn on_lane(&mut self, g: &Graph, edge: u32, s: f32) -> f32 {
        let e = &g.edges[edge as usize];
        let how = match self.latch.lane() {
            _ if self.context.is_none() => Move::Resnap,
            Some(held) if held == edge => Move::Along,
            Some(held) => {
                let he = &g.edges[held as usize];
                let next = g.succ[he.succ_start as usize..he.succ_start as usize + usize::from(he.succ_count)].iter().any(|&v| v >> link::SHIFT == link::CONTINUE && link::edge(v) == edge);
                if next { Move::Next } else { Move::Resnap }
            }
            None => Move::Resnap,
        };
        if e.kind == kind::ROAD && e.lane_type != u16::MAX && e.country != 0 {
            self.context = Some((e.country, class_index(wts_nav::build::speed_class(&g.names[usize::from(e.lane_type)]))));
        } else if self.context.is_none() {
            self.context = Some((0, 0));
        }
        let empty: [Entry; 0] = [];
        let list: &[Entry] = self.entries.get(&edge).map_or(&empty, |v| v);
        let mut latch = self.latch;
        let stored = latch.step(edge, s, how, list, || self.lookup(edge, s));
        self.latch = latch;
        let country = self.context.filter(|c| c.0 != 0).map(|(id, class)| self.country[usize::from(id) * CLASSES.len() + class]);
        truck_limit(stored, country, false, HudLimit::Automatic, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

    /// The point `s` metres along a lane.
    fn point_at(g: &Graph, edge: u32, s: f32) -> [f64; 3] {
        let e = &g.edges[edge as usize];
        let o = g.origin(e.sector);
        let pts: Vec<DVec3> = g.points[e.first_point as usize..e.first_point as usize + usize::from(e.point_count)].iter().map(|q| DVec3::new(o[0] + f64::from(q[0]), f64::from(q[1]), o[1] + f64::from(q[2]))).collect();
        let mut left = f64::from(s);
        for w in pts.windows(2) {
            let len = (w[1] - w[0]).length();
            if left <= len {
                let p = w[0] + (w[1] - w[0]) * (left / len.max(1e-9));
                return [p.x, p.y, p.z];
            }
            left -= len;
        }
        let p = pts[pts.len() - 1];
        [p.x, p.y, p.z]
    }

    /// Drives the lane under `from` forward 1 m a step (first CONTINUE successor at each lane end) until `until` says
    /// stop; returns L at that point.
    fn drive(t: &mut TruckLimit, g: &Graph, from: [f64; 3], until: impl Fn([f64; 3]) -> bool) -> f32 {
        let h = g.nearest(from, 1.0).expect("a lane at the start");
        eprintln!("start lane {} item {:#x} at {:?}", h.edge, g.items[g.edges[h.edge as usize].item as usize].uid, h.position);
        let (mut lane, mut s) = (h.edge, project(g, h.edge, from).unwrap().0);
        for _ in 0..2000 {
            let p = point_at(g, lane, s);
            let l = t.frame(g, p);
            if until(p) {
                return l;
            }
            s += 1.0;
            if s > g.edges[lane as usize].length {
                let e = &g.edges[lane as usize];
                let next = g.succ[e.succ_start as usize..e.succ_start as usize + usize::from(e.succ_count)].iter().find(|&&v| v >> link::SHIFT == link::CONTINUE).copied();
                let Some(v) = next else { return l };
                (lane, s) = (link::edge(v), 0.0);
            }
        }
        panic!("did not reach the stop point");
    }

    /// rules-complete.md 6.2 CHK-FINE-02 reader 2026-12-12: the 13c camera at (17441, -19270) on Iowa freeway item
    /// 0x54202e3da6230033 fines with L = 55 mph = 24.5872 m/s. Source: the item-override rule `limit_55` of the two
    /// signs 38 to 42 m before it (enforcement.md 9.23.1 item 3, 9.27.2), not the lane class (freeway, 70 mph).
    /// Without the sign entries the same drive gives the Iowa truck freeway `limit` 70 mph = 31.2928 m/s.
    #[test]
    fn chk_fine_02_camera_limit_is_the_55_sign_not_the_freeway_70() {
        let game = std::path::Path::new(GAME);
        if !game.exists() {
            eprintln!("skipped: no install at {GAME}");
            return;
        }
        let vfs = Vfs::open(game).unwrap();
        let jobs = wts_jobs::Jobs::new(4);
        let g = Arc::new(wts_nav::cache::load_or_build(&vfs, &jobs, &wts_nav::cache::path_for(game).unwrap()).unwrap());
        let start = [17438.0, 10.6, -19340.0];
        let at_camera = |p: [f64; 3]| p[2] >= -19270.0;
        // Country table only (no signs read): the lane class answer.
        let mut bare = TruckLimit::without_worker(&vfs, &g, true);
        let l70 = drive(&mut bare, &g, start, at_camera);
        assert!((l70 - 31.2928).abs() < 1e-3, "country only: {l70}");
        // With the sign rules of the camera's sector.
        let data = SignData::load(&vfs);
        let list = sector_entries(&vfs, "usa", &g, &data, ((17441.0 / SECTOR_SIZE).floor() as i32, (-19270.0 / SECTOR_SIZE).floor() as i32), 0.447_04).unwrap();
        assert!(list.iter().any(|e| (e.limit_mps - 24.5872).abs() < 1e-3), "no 55 entry read near the camera");
        let mut signs = TruckLimit::without_worker(&vfs, &g, true);
        let table = Arc::new(lane_table(&HashMap::from([((4, -5), player_entries(list, &data.types))])));
        signs.swap_entries(table.clone());
        let l = drive(&mut signs, &g, start, at_camera);
        assert!((l - 24.5872).abs() < 1e-4, "camera L {l}");
        // Reviewer 52e7587c item 1: the truck re-snaps past the signs before the table arrives (S = -1, country 70);
        // the table's arrival runs the lookup again and the next frame gives 55.
        let mut late = TruckLimit::without_worker(&vfs, &g, true);
        let past = [17441.0, 10.8, -19272.0];
        let before = late.frame(&g, past);
        assert!((before - 31.2928).abs() < 1e-3, "before the table: {before}");
        late.swap_entries(table);
        let after = late.frame(&g, past);
        assert!((after - 24.5872).abs() < 1e-4, "after the table: {after}");
    }
}
