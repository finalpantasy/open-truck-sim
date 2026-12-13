//! Map offence triggers: `Trigger` items whose actions are `check_and "speed > N"` then `offence ID [hold]`
//! (the 3 stock speed cameras, offence 3; rules-complete.md 6.2 CHK-FINE-02, b.9; enforcement.md 1.1, 9.30.4).
//! A worker reads the 3x3 sectors around the truck off the main thread and swaps in a site list; `frame` tests
//! the truck against the polygons without allocating and returns the report for `RulesInput::reported`.
//! The amount is not decided here: the fine uses the truck limit L at that frame (b.9, reader 2026-12-12); N only
//! decides firing.
//! Fires once per entry (FINE-41): entering sets inside; while inside and not fired the condition runs each
//! frame; the first pass fires; leaving clears both.
//! State list and else flag (FINE-STATE): built and unit-tested, but sites that use them are not built until the agri
//! booth hookup adds `agri_check` (`AGRI_BOOTH`); border (10) and shoulder (11) have no stock trigger.
//! Stubs (reader questions, not tuned): triggers with any other condition (`trailer_count`) are skipped;
//! the tested point is the chassis origin (stock tests the vehicle point, and more points by hookup flags);
//! the exit test grows the polygon by 2.0 m (FINE-41 states it for circles and rectangles; a polygon site is the
//! same rule on the outline, a reader question). One report per frame: a second site passing in the same frame
//! stays unfired and fires on the next frame (the stock order of overlapping hookups is unread).
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

use wts_formats::map::ItemData;
use wts_formats::map::items::Trigger;
use wts_formats::vfs::Vfs;
use wts_rules::input::{Report, Reports};
use wts_world::map::SECTOR_SIZE;

/// One `speed` comparison of a `check_and` action (km/h).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Speed {
    Over(f32),
    Under(f32),
}

impl Speed {
    /// enforcement.md 1.1: `>` passes at value >= N + 0.01, `<` at value <= N - 0.01.
    pub fn passes(self, kmh: f32) -> bool {
        match self {
            Speed::Over(n) => kmh >= n + 0.01,
            Speed::Under(n) => kmh <= n - 0.01,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Site {
    pub uid: u64,
    pub corners: Vec<[f64; 2]>,
    pub conds: Vec<Speed>,
    /// `state NAME [a [b]]` conditions (rules-complete.md b.9 FINE-STATE).
    pub states: Vec<StateCond>,
    /// The offence action, if the trigger has one (the agri AHEAD trigger has none).
    pub offence: Option<u8>,
    pub hold_s: f32,
    /// Kind 2 ("else") on the offence: it runs only when a condition failed (FINE-42).
    pub else_flag: bool,
    /// Kind-0 `state remove NAME [n]` actions, run when the conditions pass (n none: delete the entry).
    pub removes: Vec<(String, Option<f32>)>,
}

/// One `state` condition: passes when the named count is above 0, or with numbers when
/// a <= round(count) <= max(a, b) (round half up).
#[derive(Clone, Debug, PartialEq)]
pub struct StateCond {
    pub name: String,
    pub range: Option<(f32, f32)>,
}

impl StateCond {
    pub fn passes(&self, count: f32) -> bool {
        match self.range {
            None => count > 0.0,
            Some((a, b)) => {
                let r = (count + 0.5).floor();
                a <= r && r <= a.max(b)
            }
        }
    }
}

/// The game-wide named state list (name -> count). Runtime only: stock saves hold none, so it is empty at load.
#[derive(Default, Debug)]
pub struct StateList(Vec<(String, f32)>);

impl StateList {
    pub fn count(&self, name: &str) -> f32 {
        self.0.iter().find(|e| e.0 == name).map_or(0.0, |e| e.1)
    }
    /// Create the name if missing, then add n (1 when none).
    pub fn add(&mut self, name: &str, n: Option<f32>) {
        let n = n.unwrap_or(1.0);
        match self.0.iter_mut().find(|e| e.0 == name) {
            Some(e) => e.1 += n,
            None => self.0.push((name.to_string(), n)),
        }
    }
    /// If the name exists and its count is above n, subtract n; else delete it. No number deletes.
    pub fn remove(&mut self, name: &str, n: Option<f32>) {
        let n = n.unwrap_or(f32::INFINITY);
        if let Some(i) = self.0.iter().position(|e| e.0 == name) {
            if self.0[i].1 > n {
                self.0[i].1 -= n;
            } else {
                self.0.remove(i);
            }
        }
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The agri booth hookup (the only stock writer of `agri_check`) is not built yet: until it is, a `state` trigger
/// would fine every truck at CHECK, so sites that use the state list are not built (FINE-AGRI-BOOTH).
pub const AGRI_BOOTH: bool = false;

/// `state NAME [a [b]]` (the condition string).
pub fn state_cond(s: &str) -> Option<StateCond> {
    let w: Vec<&str> = s.split_whitespace().collect();
    if w.first() != Some(&"state") || w.len() < 2 || w.len() > 4 {
        return None;
    }
    let nums: Vec<f32> = w[2..].iter().map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let range = match nums.as_slice() {
        [] => None,
        [a] => Some((*a, *a)),
        [a, b] => Some((*a, *b)),
        _ => return None,
    };
    Some(StateCond { name: w[1].to_string(), range })
}

/// `state add|remove NAME [n]` parameters, flattened over strings (the first word is add or remove).
pub fn state_action(words: &[&str]) -> Option<(bool, String, Option<f32>)> {
    let add = match words.first()? {
        &"add" => true,
        &"remove" => false,
        _ => return None,
    };
    if words.len() > 3 {
        return None; // more than one `NAME [n]` pair, or a `reset` suffix: unread, rejected until AGRI_BOOTH
    }
    let name = words.get(1)?.to_string();
    let n = match words.get(2) {
        Some(x) => Some(x.parse().ok()?),
        None => None,
    };
    Some((add, name, n))
}

impl Site {
    /// Point in polygon, ground plane.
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

    /// Distance from the point to the outline, ground plane.
    pub fn edge_distance(&self, x: f64, z: f64) -> f64 {
        let c = &self.corners;
        let mut best = f64::MAX;
        let mut j = c.len().wrapping_sub(1);
        for i in 0..c.len() {
            let (a, b) = (c[i], c[j]);
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let l2 = dx * dx + dz * dz;
            let t = if l2 > 0.0 { (((x - a[0]) * dx + (z - a[1]) * dz) / l2).clamp(0.0, 1.0) } else { 0.0 };
            best = best.min((x - a[0] - t * dx).hypot(z - a[1] - t * dz));
            j = i;
        }
        best
    }
}

fn speed_cond(s: &str) -> Option<Speed> {
    let w: Vec<&str> = s.split_whitespace().collect();
    match (w.as_slice(), w.first()) {
        ([_, op, n], Some(&"speed")) => {
            let n = n.parse::<f32>().ok()?;
            match *op {
                ">" => Some(Speed::Over(n)),
                "<" => Some(Speed::Under(n)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The offence site of a Trigger item: only speed conditions, then an `offence` action (id < 14, enforcement.md 1.1).
pub fn site(uid: u64, t: &Trigger, corner: &dyn Fn(u64) -> Option<[f64; 3]>) -> Option<Site> {
    site_with(uid, t, corner, AGRI_BOOTH)
}

fn site_with(uid: u64, t: &Trigger, corner: &dyn Fn(u64) -> Option<[f64; 3]>, booth: bool) -> Option<Site> {
    let mut conds = Vec::new();
    let mut states = Vec::new();
    let mut removes = Vec::new();
    let mut else_flag = false;
    let mut found = None;
    for a in &t.actions {
        let name = a.name.to_string();
        let params = a.body.params.as_ref();
        match name.as_str() {
            "check_and" => {
                for s in params.map(|p| p.1.strings.as_slice()).unwrap_or_default() {
                    let s = s.to_string_lossy();
                    match speed_cond(&s) {
                        Some(c) => conds.push(c),
                        None => states.push(state_cond(&s)?), // any other condition: stub, skip the item
                    }
                }
            }
            "hud_message" => {} // the message is the HUD's; no rule here
            "state" => {
                let strings = params.map(|p| p.1.strings.as_slice()).unwrap_or_default();
                let owned: Vec<String> = strings.iter().map(|s| s.to_string_lossy().to_string()).collect();
                let words: Vec<&str> = owned.iter().flat_map(|s| s.split_whitespace()).collect();
                match state_action(&words)? {
                    (false, name, n) => removes.push((name, n)),
                    (true, ..) => return None, // only the booth adds
                }
            }
            "offence" => {
                let n = params.map(|p| p.0.as_slice()).unwrap_or_default();
                let id = *n.first()?;
                if !(0.0..14.0).contains(&id) {
                    return None;
                }
                found = Some((id as u8, n.get(1).copied().unwrap_or(0.0)));
                else_flag = params.is_some_and(|p| p.1.flags == 2);
            }
            _ => return None,
        }
    }
    if (!states.is_empty() || !removes.is_empty()) && !booth {
        return None;
    }
    if found.is_none() && removes.is_empty() {
        return None;
    }
    let (offence, hold_s) = found.map_or((None, 0.0), |(i, h)| (Some(i), h));
    let corners: Vec<[f64; 2]> = t.node_uids.iter().filter_map(|u| corner(*u)).map(|p| [p[0], p[2]]).collect();
    (corners.len() == t.node_uids.len() && corners.len() >= 3).then_some(Site { uid, corners, conds, states, offence, hold_s, else_flag, removes })
}

/// Offence sites of the given sector (read on the worker thread).
fn sector_sites(vfs: &Vfs, map: &str, sector: (i32, i32)) -> anyhow::Result<Vec<Site>> {
    let index = wts_world::map::MapIndex::open(vfs, map);
    let sectors: Vec<_> = index.sectors.iter().filter(|s| (s.x, s.z) == sector).collect();
    let jobs = wts_jobs::Jobs::new(1);
    let loaded = wts_world::map::load(vfs, &jobs, map, &sectors)?;
    Ok(loaded
        .items
        .iter()
        .filter_map(|i| match &i.data {
            ItemData::Trigger(t) => site(i.header.uid, t, &|u| loaded.node_pos(u)),
            _ => None,
        })
        .collect())
}

const RING: i32 = 1;
const RETRY_S: u64 = 5;

fn worker(vfs: Arc<Vfs>, map: String, rx: Receiver<(i32, i32)>, tx: SyncSender<Arc<Vec<Site>>>) {
    let mut read: std::collections::HashMap<(i32, i32), Vec<Site>> = Default::default();
    let mut centre = None;
    loop {
        match rx.recv_timeout(std::time::Duration::from_secs(RETRY_S)) {
            Ok(c) => centre = Some(c),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
        let Some(c) = centre else { continue };
        let before = read.len();
        read.retain(|k, _| (k.0 - c.0).abs() <= RING + 1 && (k.1 - c.1).abs() <= RING + 1);
        let mut changed = read.len() != before;
        for dz in -RING..=RING {
            for dx in -RING..=RING {
                let k = (c.0 + dx, c.1 + dz);
                if read.contains_key(&k) {
                    continue;
                }
                match sector_sites(&vfs, &map, k) {
                    Ok(s) => {
                        read.insert(k, s);
                        changed = true;
                    }
                    Err(e) => eprintln!("map triggers: sector {k:?} not read ({e:#}); retried in {RETRY_S} s"),
                }
            }
        }
        if changed {
            let mut all: Vec<Site> = read.values().flatten().cloned().collect();
            all.sort_by_key(|s| s.uid);
            all.dedup_by_key(|s| s.uid);
            if tx.send(Arc::new(all)).is_err() {
                return;
            }
        }
    }
}

#[derive(Default)]
struct State {
    inside: bool,
    fired: bool,
    /// FINE-47: the offence latched at entry whose report did not fit the frame buffer; sent on a later frame whatever the
    /// truck does then (speed, position).
    pending: Option<f32>,
}

/// A latched offence whose site left the list before its report was sent (FINE-47): still sent once.
#[derive(Clone, Copy)]
struct Orphan {
    uid: u64,
    report: Report,
}

/// What fired this frame, for the caller to log (no printing in `frame`).
#[derive(Clone, Copy, Debug)]
pub struct Fired {
    pub offence: u8,
    pub uid: u64,
}

/// FINE-41 exit margin, metres (b.9).
const EXIT_MARGIN_M: f64 = 2.0;

/// The per-frame trigger tester. `frame` does not allocate (the site list and state change only when the worker
/// delivers a new list).
#[derive(Default)]
pub struct MapTriggers {
    tx: Option<SyncSender<(i32, i32)>>,
    rx: Option<Receiver<Arc<Vec<Site>>>>,
    sent: Option<(i32, i32)>,
    sites: Arc<Vec<Site>>,
    state: Vec<State>,
    orphans: Vec<Orphan>,
    /// The named state list (empty at load).
    pub names: StateList,
    /// The site that fired in the last `frame` call.
    pub fired: Option<Fired>,
}

impl MapTriggers {
    pub fn start(vfs: Arc<Vfs>, map: String) -> MapTriggers {
        let (tx, wrx) = sync_channel::<(i32, i32)>(4);
        let (wtx, rx) = sync_channel::<Arc<Vec<Site>>>(4);
        let _ = std::thread::Builder::new().name("map-triggers".into()).spawn(move || worker(vfs, map, wrx, wtx));
        MapTriggers { tx: Some(tx), rx: Some(rx), ..Default::default() }
    }

    /// Without a worker: the caller hands the sites in.
    pub fn with_sites(sites: Vec<Site>) -> MapTriggers {
        let mut t = MapTriggers::default();
        t.swap(Arc::new(sites));
        t
    }

    /// A load: stock saves hold no site or state data, so every site is fresh (not inside, not fired, nothing pending),
    /// no latched report is kept and the state list is empty (FINE-SAVE-TRIGGER). The site list itself is map data.
    pub fn reset(&mut self) {
        for st in &mut self.state {
            *st = State::default();
        }
        self.orphans.clear();
        self.names.clear();
        self.fired = None;
    }

    fn swap(&mut self, new: Arc<Vec<Site>>) {
        let old = std::mem::take(&mut self.state);
        for (o, st) in self.sites.iter().zip(old.iter()) {
            if let Some(lat) = st.pending {
                if !new.iter().any(|n| n.uid == o.uid) {
                    self.orphans.push(Orphan { uid: o.uid, report: Report { offence: o.offence.unwrap_or_default(), hold_s: o.hold_s, latched: Some(lat) } });
                }
            }
        }
        self.state = new.iter().map(|n| self.sites.iter().position(|o| o.uid == n.uid).and_then(|i| old.get(i)).map_or_else(State::default, |s| State { inside: s.inside, fired: s.fired, pending: s.pending })).collect();
        self.sites = new;
        // A uid that comes back while its orphan is unsent keeps the pending offence: sent once, not fired again.
        let mut k = 0;
        while k < self.orphans.len() {
            match self.sites.iter().position(|n| n.uid == self.orphans[k].uid) {
                Some(i) => {
                    self.state[i] = State { inside: true, fired: true, pending: self.orphans[k].report.latched };
                    self.orphans.swap_remove(k);
                }
                None => k += 1,
            }
        }
    }

    /// `speed_mps` signed forward speed. Returns the offence report of a trigger that fired this frame.
    pub fn frame(&mut self, p: [f64; 3], speed_mps: f32, over_mps: f32) -> Reports {
        wts_trace::zone!("map triggers");
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(l) => self.swap(l),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => {}
            }
        }
        let sector = ((p[0] / SECTOR_SIZE).floor() as i32, (p[2] / SECTOR_SIZE).floor() as i32);
        if self.sent != Some(sector) {
            if let Some(tx) = &self.tx {
                if tx.try_send(sector).is_ok() {
                    self.sent = Some(sector);
                }
            }
        }
        // enforcement.md 1.1: the `speed` value is the signed forward speed x 3.6, 0 under 0.06 m/s.
        let kmh = if speed_mps.abs() < 0.06 { 0.0 } else { speed_mps * 3.6 };
        let mut out = Reports::default();
        self.fired = None;
        let mut k = 0;
        while k < self.orphans.len() {
            let o = self.orphans[k];
            if out.push(o.report) {
                self.fired = Some(Fired { offence: o.report.offence, uid: o.uid });
                self.orphans.swap_remove(k);
            } else {
                k += 1;
            }
        }
        for (s, st) in self.sites.iter().zip(self.state.iter_mut()) {
            if st.pending.is_some_and(|lat| out.push(Report { offence: s.offence.unwrap_or_default(), hold_s: s.hold_s, latched: Some(lat) })) {
                st.pending = None;
                self.fired = Some(Fired { offence: s.offence.unwrap_or_default(), uid: s.uid });
            }
            // FINE-41: enter on the bare shape, leave only past the shape grown by 2.0 m.
            let bare = s.contains(p[0], p[2]);
            if !st.inside {
                if !bare {
                    continue;
                }
                st.inside = true;
            } else if !bare && s.edge_distance(p[0], p[2]) > EXIT_MARGIN_M {
                *st = State { pending: st.pending, ..State::default() };
                continue;
            }
            // FINE-47: no per-frame limit; every passing site fires in the frame it is entered (fixed buffer, no allocation).
            if !st.fired && st.pending.is_none() {
                let pass = s.conds.iter().all(|c| c.passes(kmh)) && s.states.iter().all(|c| c.passes(self.names.count(&c.name)));
                // FINE-42: a condition failure runs only the kind-2 offence; a pass runs the others.
                // Else-firing is for state conditions only (stock kind 2 follows a `state` check); a speed-only kind-2 never fires.
                if pass || (s.else_flag && s.offence.is_some() && !s.states.is_empty()) {
                    st.fired = true;
                    if pass {
                        for (n, k) in &s.removes {
                            self.names.remove(n, *k);
                        }
                    }
                    if let Some(id) = s.offence.filter(|_| pass != s.else_flag) {
                        // A full buffer must not drop a site: the offence is latched now and sent on a later frame.
                        if out.push(Report { offence: id, hold_s: s.hold_s, latched: None }) {
                            self.fired = Some(Fired { offence: id, uid: s.uid });
                        } else {
                            st.pending = Some(over_mps);
                            continue;
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_rules::fines::{OffenceKind, Offences};
    use wts_rules::{RulesDefs, RulesInput};

    /// The stock camera at (17441, -19270), N = 96 km/h: a 5 m x 30 m polygon across the lane (enforcement.md 1.1).
    fn camera() -> Site {
        let (x, z) = (17441.0, -19270.0);
        Site { uid: 1, corners: vec![[x - 15.0, z - 2.5], [x + 15.0, z - 2.5], [x + 15.0, z + 2.5], [x - 15.0, z + 2.5]], conds: vec![Speed::Over(96.0)], states: vec![], offence: Some(3), hold_s: 0.0, else_flag: false, removes: vec![] }
    }

    /// Drives +z through the camera at a steady speed, feeds each frame's report to the rules at level 6 with L = 55 mph.
    fn pass(d: &RulesDefs, sites: &[Site], v: f32) -> Vec<(OffenceKind, i64)> {
        let mut t = MapTriggers::with_sites(sites.to_vec());
        let mut o = Offences::default();
        let mut ev = Vec::new();
        let mut z = -19290.0; // drives +z through x 17441
        let dt = 0.016_f32;
        while z < -19250.0 {
            let reported = t.frame([17441.0, 10.0, z], v, 24.5872);
            o.step(d, &RulesInput { dt, player_level: 6, speed_mps: v, speed_limit_mps: 24.5872, reported, ..Default::default() }, &mut ev);
            z += f64::from(v * dt);
        }
        o.issued
    }

    #[test]
    // A10-NITS: a fifth site entered in one frame is not lost; it fires the next frame the truck is still inside.
    fn fifth_site_in_one_frame_is_deferred_not_dropped() {
        let sites: Vec<Site> = (0..5).map(|k| Site { uid: k + 1, ..camera() }).collect();
        let mut t = MapTriggers::with_sites(sites);
        let p = [17441.0, 10.0, -19270.0];
        assert_eq!(t.frame(p, 30.0, 0.0).as_slice().len(), wts_rules::input::MAX_REPORTS);
        assert_eq!(t.frame(p, 30.0, 0.0).as_slice().len(), 1);
        assert!(t.frame(p, 30.0, 0.0).is_empty());
    }

    #[test]
    // A11-FIX FINE-47: 5 sites in one frame, the truck slows under the limit (and later leaves), the 5th is fined exactly once
    fn deferred_fifth_site_keeps_its_offence_when_the_truck_slows_or_leaves() {
        for leave in [false, true] {
            let sites: Vec<Site> = (0..5).map(|k| Site { uid: k + 1, ..camera() }).collect();
            let mut t = MapTriggers::with_sites(sites);
            let p = [17441.0, 10.0, -19270.0];
            let mut total = t.frame(p, 30.0, 0.0).as_slice().len();
            assert_eq!(total, wts_rules::input::MAX_REPORTS);
            // slower than N = 96 km/h, and (second case) far outside the grown shape
            let q = if leave { [17441.0, 10.0, -19200.0] } else { p };
            for _ in 0..6 {
                total += t.frame(q, 10.0, 0.0).as_slice().len();
            }
            assert_eq!(total, 5, "leave={leave}");
            // a new visit fires every site again, once each
            // leave the grown shape, then come back
            assert!(t.frame([17441.0, 10.0, -19200.0], 30.0, 0.0).is_empty());
            let mut again = 0;
            for _ in 0..4 {
                again += t.frame(p, 30.0, 0.0).as_slice().len();
            }
            assert_eq!(again, 5, "leave={leave} second visit");
        }
    }

    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

    #[test]
    // rules-complete 6.2 CHK-FINE-02 b.9: the three stock passes through the app-side trigger code, stock defs, level 6, L = 55 mph
    fn camera_crossing_three_stock_passes() {
        let game = std::path::Path::new(GAME);
        if !game.exists() {
            eprintln!("skipped: no install at {GAME}");
            return;
        }
        let vfs = Vfs::open(game).unwrap();
        let d = RulesDefs::load(&vfs);
        // The real item: sector of (17441, -19270) holds a speed trigger with N = 96.
        let sector = ((17441.0 / SECTOR_SIZE).floor() as i32, (-19270.0 / SECTOR_SIZE).floor() as i32);
        let real = sector_sites(&vfs, "usa", sector).unwrap();
        let cam = real.iter().find(|s| s.conds == [Speed::Over(96.0)] && s.contains(17441.0, -19270.0)).unwrap_or_else(|| panic!("no N = 96 camera at the stock site; read {} offence items", real.len()));
        assert_eq!(cam.offence, Some(3));
        assert!(pass(&d, std::slice::from_ref(cam), 25.87).is_empty(), "93.1 km/h < 96: no fire");
        assert_eq!(pass(&d, std::slice::from_ref(cam), 27.32), vec![(OffenceKind::SpeedingCamera, 140)]);
        assert_eq!(pass(&d, std::slice::from_ref(cam), 30.58), vec![(OffenceKind::SpeedingCamera, 540)]);
    }

    #[test]
    fn fires_once_per_entry_and_not_in_reverse() {
        let mut t = MapTriggers::with_sites(vec![camera()]);
        assert!(t.frame([17441.0, 10.0, -19270.0], -30.0, 0.0).is_empty(), "reversing reads a negative speed");
        assert!(!t.frame([17441.0, 10.0, -19270.0], 30.0, 0.0).is_empty());
        assert!(t.frame([17441.0, 10.0, -19269.0], 30.0, 0.0).is_empty(), "once per entry");
        assert!(t.frame([17441.0, 10.0, -19200.0], 30.0, 0.0).is_empty());
        assert!(!t.frame([17441.0, 10.0, -19270.0], 30.0, 0.0).is_empty(), "fires again on a new entry");
    }

    #[test]
    // rules-complete b.9 FINE-41: leaving needs the shape grown by 2.0 m; edge jitter fires once
    fn edge_jitter_fires_once() {
        let mut t = MapTriggers::with_sites(vec![camera()]);
        let x = 17441.0;
        let edge = -19270.0 + 2.5; // +z edge of the 5 m wide polygon
        assert!(!t.frame([x, 10.0, edge - 0.5], 30.0, 0.0).is_empty(), "in");
        assert!(t.frame([x, 10.0, edge + 1.0], 30.0, 0.0).is_empty(), "1 m out, inside the 2 m margin");
        assert!(t.frame([x, 10.0, edge - 0.5], 30.0, 0.0).is_empty(), "in again: still the same entry");
        assert!(t.frame([x, 10.0, edge + 2.5], 30.0, 0.0).is_empty(), "past the margin: leaves");
        assert!(!t.frame([x, 10.0, edge - 0.5], 30.0, 0.0).is_empty(), "new entry fires");
    }

    #[test]
    fn fine_47_two_sites_one_frame_two_reports() {
        let mut b = camera();
        b.uid = 2;
        let mut t = MapTriggers::with_sites(vec![camera(), b]);
        assert_eq!(t.frame([17441.0, 10.0, -19270.0], 30.0, 0.0).as_slice().len(), 2, "both sites report in the frame they are entered");
        assert!(t.frame([17441.0, 10.0, -19270.0], 30.0, 0.0).is_empty(), "each fires once per entry");
    }

    // FINE-47: two overlapping sites entered in one frame give two fines in that frame, no per-frame limit.
    #[test]
    fn fine_47_two_sites_one_frame_two_fines() {
        let mut b = camera();
        b.uid = 2;
        let mut t = MapTriggers::with_sites(vec![camera(), b]);
        let mut d = RulesDefs::default();
        d.police.offence_probability = vec![1.0; 14];
        d.police.fine_amounts = vec![100.0; 14];
        let mut o = Offences::default();
        let mut ev = Vec::new();
        let reported = t.frame([17441.0, 10.0, -19270.0], 30.0, 0.0);
        o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: 30.0, speed_limit_mps: 24.5872, reported, ..Default::default() }, &mut ev);
        assert_eq!(o.issued.iter().filter(|(k, _)| *k == OffenceKind::SpeedingCamera).count(), 2, "two sites, two camera fines in one frame");
    }

    #[test]
    // A12-FIX FINE-47: the deferred 5th site is fined as at entry (120 km/h), not as at the later frame (100 km/h)
    fn deferred_site_latches_speed_and_limit_at_entry() {
        let sites: Vec<Site> = (0..5).map(|k| Site { uid: k + 1, ..camera() }).collect();
        let mut t = MapTriggers::with_sites(sites);
        let p = [17441.0, 10.0, -19270.0];
        let l = 24.5872;
        let first = t.frame(p, 120.0 / 3.6, 120.0 / 3.6 - l);
        assert!(first.as_slice().iter().all(|r| r.latched.is_none()), "sent in the entry frame: nothing to latch");
        let late = t.frame(p, 100.0 / 3.6, 100.0 / 3.6 - (l - 1.0));
        assert_eq!(late.as_slice().len(), 1);
        assert_eq!(late.as_slice()[0].latched, Some(120.0 / 3.6 - l), "overspeed of the entry frame");
    }

    #[test]
    // A12-FIX FINE-47: a pending site whose uid leaves the sector list in the swap frame is still sent once
    fn pending_site_survives_a_list_swap_without_its_uid() {
        let sites: Vec<Site> = (0..5).map(|k| Site { uid: k + 1, ..camera() }).collect();
        let mut t = MapTriggers::with_sites(sites.clone());
        let p = [17441.0, 10.0, -19270.0];
        assert_eq!(t.frame(p, 30.0, 24.5872).as_slice().len(), wts_rules::input::MAX_REPORTS);
        t.swap(Arc::new(sites[..4].to_vec())); // uid 5 is gone
        assert_eq!(t.frame(p, 30.0, 24.5872).as_slice().len(), 1, "the latched offence is not lost");
        assert!(t.frame(p, 30.0, 24.5872).is_empty(), "and sent once");
    }

    #[test]
    // A13-FIX FINE-47: a deferred site entered with L <= 0 is fined with the overspeed stored at entry, not the later frame's |v| - L
    fn deferred_site_entered_without_a_limit_is_fined_as_at_entry() {
        let mut d = RulesDefs::default();
        d.police.offence_probability = vec![1.0; 14];
        d.police.fine_amounts = vec![100.0; 14];
        let mut o = Offences::default();
        let mut ev = Vec::new();
        let l = 24.5872;
        // an earlier speeding frame stores 30.58 - L
        o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: 30.58, speed_limit_mps: l, ..Default::default() }, &mut ev);
        let sites: Vec<Site> = (0..5).map(|k| Site { uid: k + 1, ..camera() }).collect();
        let mut t = MapTriggers::with_sites(sites);
        let p = [17441.0, 10.0, -19270.0];
        let entry = t.frame(p, 30.58, o.resolved_overspeed(30.58, 0.0)); // L <= 0 at entry
        o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: 30.58, speed_limit_mps: 0.0, reported: entry, ..Default::default() }, &mut ev);
        let n = o.issued.len();
        let late = t.frame(p, 26.0, o.resolved_overspeed(26.0, l)); // a frame later: L > 0, slower
        assert_eq!(late.as_slice().len(), 1);
        assert_eq!(late.as_slice()[0].latched, Some(30.58 - l), "the overspeed stored at the L <= 0 entry, not 26.0 - L");
        o.step(&d, &RulesInput { dt: 0.016, player_level: 6, speed_mps: 26.0, speed_limit_mps: l, reported: late, ..Default::default() }, &mut ev);
        assert_eq!(o.issued.len(), n + 1);
        assert_eq!(o.issued[n].1, o.issued[0].1, "same amount as the sites sent in the entry frame");
    }

    #[test]
    // A13-FIX FINE-47: the uid of an unsent pending site leaves the list and returns while the truck is inside: one fine
    fn pending_site_whose_uid_returns_is_fined_once() {
        let sites: Vec<Site> = (0..5).map(|k| Site { uid: k + 1, ..camera() }).collect();
        let mut t = MapTriggers::with_sites(sites.clone());
        let p = [17441.0, 10.0, -19270.0];
        assert_eq!(t.frame(p, 30.0, 5.0).as_slice().len(), wts_rules::input::MAX_REPORTS);
        t.swap(Arc::new(sites[..4].to_vec())); // uid 5 is gone, orphaned
        t.swap(Arc::new(sites.clone())); // and back before the orphan was sent
        assert_eq!(t.frame(p, 30.0, 5.0).as_slice().len(), 1, "the one latched offence");
        assert!(t.frame(p, 30.0, 5.0).is_empty(), "not fired again");
        assert!(t.orphans.is_empty());
    }

    #[test]
    fn only_speed_conditions_are_built() {
        assert_eq!(speed_cond("speed > 96"), Some(Speed::Over(96.0)));
        assert_eq!(speed_cond("state agri_check"), None);
        assert!(Speed::Over(96.0).passes(96.01) && !Speed::Over(96.0).passes(96.0));
    }

    // ---- FINE-SAVE-TRIGGER (a load resets every site; stock saves hold no trigger state) ----

    #[test]
    fn a_load_makes_every_site_fresh_and_a_loaded_truck_at_rest_inside_is_not_fined() {
        let mut t = MapTriggers::with_sites(vec![camera()]);
        let p = [17441.0, 10.0, -19270.0];
        assert_eq!(t.frame(p, 30.0, 4.0).as_slice().len(), 1, "fine before the save");
        assert!(t.frame(p, 30.0, 4.0).is_empty(), "fired stays fired without a load");
        t.names.add("agri_check", None);
        t.reset(); // the load
        assert!(t.names.is_empty(), "the state list is empty after a load");
        assert!(t.frame(p, 0.0, 0.0).is_empty(), "at rest inside the shape after the load: no fine by itself");
        assert_eq!(t.frame(p, 30.0, 4.0).as_slice().len(), 1, "over N inside the shape: exactly one fine");
        assert!(t.frame(p, 30.0, 4.0).is_empty(), "and only one");
    }

    #[test]
    fn a_load_drops_a_deferred_report_and_the_orphans() {
        let sites: Vec<Site> = (0..5).map(|k| Site { uid: k + 1, ..camera() }).collect();
        let mut t = MapTriggers::with_sites(sites);
        let p = [17441.0, 10.0, -19270.0];
        assert_eq!(t.frame(p, 30.0, 4.0).as_slice().len(), wts_rules::input::MAX_REPORTS);
        t.reset();
        assert!(t.frame(p, 0.0, 0.0).is_empty(), "the fifth site's latched offence does not survive a load");
    }

    // ---- FINE-STATE (agri 9: state conditions and the kind-2 else flag) ----

    fn agri_square(uid: u64, x: f64) -> Vec<[f64; 2]> {
        let _ = uid;
        vec![[x - 5.0, -5.0], [x + 5.0, -5.0], [x + 5.0, 5.0], [x - 5.0, 5.0]]
    }

    /// AHEAD (`state remove agri_check`, no offence) at x = 0 and CHECK (`state agri_check`, else `offence 9`) at x = 100.
    fn agri_sites() -> Vec<Site> {
        let base = Site { uid: 0, corners: vec![], conds: vec![], states: vec![], offence: None, hold_s: 0.0, else_flag: false, removes: vec![] };
        vec![
            Site { uid: 1, corners: agri_square(1, 0.0), removes: vec![("agri_check".into(), None)], ..base.clone() },
            Site { uid: 2, corners: agri_square(2, 100.0), states: vec![state_cond("state agri_check").unwrap()], offence: Some(9), else_flag: true, ..base },
        ]
    }

    fn drive(t: &mut MapTriggers, x: f64) -> usize {
        t.frame([x, 0.0, 0.0], 10.0, 0.0).as_slice().iter().filter(|r| r.offence == 9).count()
    }

    #[test]
    fn agri_ahead_then_check_with_no_state_is_one_offence() {
        let mut t = MapTriggers::with_sites(agri_sites());
        assert_eq!(drive(&mut t, 0.0), 0);
        assert_eq!(drive(&mut t, 100.0), 1);
        assert_eq!(drive(&mut t, 100.0), 0, "once per entry");
    }

    #[test]
    fn agri_ahead_then_state_added_then_check_is_not_fined() {
        let mut t = MapTriggers::with_sites(agri_sites());
        assert_eq!(drive(&mut t, 0.0), 0);
        t.names.add("agri_check", None); // the booth
        assert_eq!(drive(&mut t, 100.0), 0);
        assert_eq!(t.names.count("agri_check"), 1.0);
    }

    #[test]
    fn agri_ahead_deletes_a_stale_state() {
        let mut t = MapTriggers::with_sites(agri_sites());
        t.names.add("agri_check", Some(3.0));
        assert_eq!(drive(&mut t, 0.0), 0);
        assert!(t.names.is_empty(), "state remove without a number deletes a count of 3");
        assert_eq!(drive(&mut t, 100.0), 1);
    }

    #[test]
    fn state_list_rules() {
        let mut l = StateList::default();
        l.add("a", Some(3.0));
        l.remove("a", Some(1.0));
        assert_eq!(l.count("a"), 2.0);
        l.remove("a", Some(2.0)); // count not above n: deleted
        assert!(l.is_empty());
        l.add("a", Some(3.0));
        l.remove("a", None);
        assert!(l.is_empty() && l.count("a") == 0.0);
    }

    #[test]
    fn state_condition_ranges_round_half_up() {
        let c = state_cond("state x 2 3").unwrap();
        assert!(c.passes(2.5), "round(2.5) = 3 is in 2..=3");
        assert!(!c.passes(1.0) && !c.passes(0.0) && !c.passes(3.5), "1, 0 and round(3.5) = 4 fail");
        assert!(c.passes(2.0) && c.passes(1.5));
        let bare = state_cond("state x").unwrap();
        assert!(bare.passes(0.5) && !bare.passes(0.0), "no numbers: count above 0");
        assert_eq!(state_cond("speed > 3"), None);
    }

    /// A trigger shaped like the stock agri CHECK (check_and "state agri_check", then offence 9 with kind 2).
    fn stock_agri_check() -> Trigger {
        use wts_formats::map::items::{Action, ActionBody, ActionParams};
        use wts_formats::map::ScsString;
        let strings = |s: &str| ActionParams { strings: vec![ScsString(s.as_bytes().to_vec())], ..Default::default() };
        let action = |n: &str, nums: Vec<f32>, p: ActionParams| Action { name: n.parse().unwrap(), body: ActionBody { params: Some((nums, p)) } };
        Trigger {
            tags: vec![],
            node_uids: vec![1, 2, 3, 4],
            actions: vec![
                action("check_and", vec![], ActionParams { flags: 1, ..strings("state agri_check") }),
                action("offence", vec![9.0], ActionParams { flags: 2, ..Default::default() }),
            ],
            range: None,
        }
    }

    #[test]
    fn a_truck_passing_with_no_booth_hookup_is_not_fined() {
        let corner = |u: u64| Some([(u % 2) as f64 * 10.0, 0.0, (u / 3) as f64 * 10.0]);
        // The booth hookup is not built: the app builds no state site, so nothing can fine every truck at CHECK.
        assert!(!AGRI_BOOTH);
        assert!(site(7, &stock_agri_check(), &corner).is_none());
        // With the hookup enabled the same trigger is built, kind 2 included.
        let s = site_with(7, &stock_agri_check(), &corner, true).expect("built with a booth");
        assert!(s.else_flag && s.offence == Some(9) && s.states.len() == 1);
        // No site in the list: a truck driving anywhere gets no report.
        let mut t = MapTriggers::with_sites(vec![]);
        assert!(t.frame([0.0, 0.0, 0.0], 10.0, 5.0).is_empty());
    }

    #[test]
    fn a_kind_2_offence_on_a_speed_only_trigger_never_fines_a_slow_truck() {
        let s = Site { else_flag: true, ..camera() };
        let mut t = MapTriggers::with_sites(vec![s]);
        let p = [17441.0, 10.0, -19270.0];
        assert!(t.frame(p, 5.0, 0.0).is_empty(), "slow truck: the speed check failed, no else fine");
        assert!(t.frame(p, 30.0, 4.0).is_empty(), "a pass runs no else action");
    }

    #[test]
    fn state_action_rejects_multi_pair_and_reset_suffix() {
        assert_eq!(state_action(&["remove", "a"]), Some((false, "a".into(), None)));
        assert_eq!(state_action(&["add", "a", "2"]), Some((true, "a".into(), Some(2.0))));
        assert_eq!(state_action(&["add", "a", "1", "b", "2"]), None);
        assert_eq!(state_action(&["add", "a", "reset"]), None);
        assert_eq!(state_action(&["add", "a", "1", "reset"]), None);
    }
}
