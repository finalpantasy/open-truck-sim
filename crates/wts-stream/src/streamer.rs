//! The sector streamer.
//!
//! Every frame [`Streamer::update`] takes the camera position and velocity and
//! tells the loader which sectors to load and unload:
//!
//! - A sector is wanted when its square is within `load_radius` of the
//!   look-ahead segment: the line from the camera to where it will be in
//!   `lookahead_s` seconds.
//! - A loaded sector is dropped when it is farther than `unload_radius` from
//!   that segment. `unload_radius` is larger than `load_radius`, so a camera
//!   that hovers on a boundary does not load and unload the same sector.
//! - Loads start nearest-to-camera first, at most `max_in_flight` at a time.
//! - Memory (loaded, unloading and reserved for loads in flight) stays under
//!   `budget_bytes`: a load that does not fit waits, and loaded sectors farther
//!   from the camera than the waiting one are evicted to make room.
//!
//! All tables are sized when the streamer is built; `update` does not allocate.
//!
//! # The defaults, in plain words
//!
//! - Memory budget: 2 GiB. All 57 sectors the ATS gate route touches are
//!   2,001 MiB together and the largest is 86 MiB (measured 2026-12-05), so
//!   the budget holds everything within reach of the camera with room for the
//!   loads in flight.
//! - Look-ahead: 16 seconds, at most 2,500 m. The streamer asks for a sector
//!   when the camera will be within 5.5 km of it 16 seconds from now. At
//!   highway speed (30 m/s) that is 480 m of extra warning; the 2,500 m cap
//!   is reached at 156 m/s. The slowest sector on the gate route builds from
//!   the game files in under a second (771 ms, measured alone), so 16 seconds
//!   is many builds of warning.
//! - Load radius 5.5 km, unload radius 7.5 km, at most 8 loads at once.
//!
//! # Two optional modes (both off by default)
//!
//! - A planned route ([`Streamer::set_route`]): sectors along the next 5 km
//!   of the route are loaded ahead of the velocity estimate. See [`crate::route`].
//! - A budget that follows free RAM ([`Streamer::set_adaptive_budget`]):
//!   with spare memory, sectors out of reach are held instead of evicted.
//!   See [`crate::memory`].
//!
//! With neither set, `update` decides exactly as described above.

use crate::index::SectorIndex;
use crate::loader::{LoaderEvent, SectorLoader};
use crate::memory::{AdaptiveBudget, MemoryStatus};
use crate::pos::{MAX_RENDER_OFFSET, SECTOR_SIZE, SectorId, WorldPos};
use crate::route::{MARK_STEP, Path, RouteConfig, SCAN_PER_FRAME, point_segment};
use glam::DVec3;

/// No loaded sector may be farther than this from the camera (to its near edge), metres.
const CAMERA_CAP: f64 = MAX_RENDER_OFFSET - SECTOR_SIZE;

/// Where a sector is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectorState {
    /// Not in memory and not wanted.
    Unloaded,
    /// Wanted, waiting for a load slot or for memory.
    Queued,
    /// The loader is working on it.
    Loading,
    /// In memory, can be drawn.
    Ready,
    /// The loader is freeing it.
    Evicting,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamConfig {
    /// Sectors within this distance (metres) of the look-ahead segment are loaded.
    pub load_radius: f64,
    /// Sectors farther than this (metres) from the look-ahead segment are unloaded.
    pub unload_radius: f64,
    /// The look-ahead segment ends where the camera will be in this many seconds.
    pub lookahead_s: f64,
    /// The look-ahead segment is never longer than this, metres.
    pub max_lookahead: f64,
    /// The most loads running at once.
    pub max_in_flight: usize,
    /// Memory budget for sectors, bytes.
    pub budget_bytes: u64,
    /// A sector loaded again sooner than this after its unload counts as a thrash, seconds.
    pub thrash_window_s: f64,
    /// A failed load is tried again after this long, seconds.
    pub retry_s: f64,
}

impl Default for StreamConfig {
    fn default() -> Self {
        StreamConfig {
            load_radius: 5500.0,
            unload_radius: 7500.0,
            lookahead_s: 16.0,
            max_lookahead: 2500.0,
            max_in_flight: 8,
            budget_bytes: 2 << 30,
            thrash_window_s: 10.0,
            retry_s: 5.0,
        }
    }
}

/// Counters since the streamer was built.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StreamStats {
    pub load_requests: u64,
    pub loaded: u64,
    pub failed: u64,
    pub unload_requests: u64,
    pub unloaded: u64,
    /// Loads started sooner than `thrash_window_s` after the same sector's unload.
    pub thrash: u64,
    /// Sectors evicted to make room for a nearer one.
    pub budget_evictions: u64,
    /// Frames in which the nearest queued sector waited for memory.
    pub budget_wait_frames: u64,
    /// Frames that ended over budget (a sector came out larger than its hint).
    pub over_budget_frames: u64,
    pub peak_used_bytes: u64,
    /// The most sectors Ready at once.
    pub peak_ready: u32,
    /// Frames spent on the planned route.
    pub route_frames: u64,
    /// Times the camera joined the planned route.
    pub route_joins: u64,
    /// Times the camera left the planned route.
    pub route_leaves: u64,
    /// Loads started for the route before the velocity rule wanted them.
    pub prefetch_loads: u64,
    /// Times the adaptive budget changed.
    pub budget_changes: u64,
    /// The most sectors held out of reach at once (adaptive budget).
    pub peak_held: u32,
}

const NOT_ACTIVE: u32 = u32::MAX;

pub struct Streamer {
    cfg: StreamConfig,
    index: SectorIndex,
    // Per slot (one per existing sector).
    state: Vec<SectorState>,
    bytes: Vec<u64>,
    d_cam: Vec<f64>,
    d_seg: Vec<f64>,
    last_unload: Vec<f64>,
    retry_at: Vec<f64>,
    /// Per slot, the streamer clock when it was queued, when its load began, when it came back, and its
    /// distance from the camera when queued (NaN until it happens). For the late-frame lines of `ots play`.
    stamp: Vec<[f64; 4]>,
    active_pos: Vec<u32>,
    /// Slots that are not Unloaded.
    active: Vec<u32>,
    now: f64,
    used: u64,
    evicting: u64,
    in_flight: usize,
    ready: u32,
    stats: StreamStats,
    /// The budget in force: `cfg.budget_bytes`, or what the adaptive mode set.
    budget: u64,
    // Load order key per slot, lower first.
    rank: Vec<f64>,
    // The planned route.
    route_cfg: RouteConfig,
    route: Path,
    route_on: bool,
    /// Segment the camera was last projected on.
    route_cursor: usize,
    /// Next segment of the rejoin search.
    route_scan: usize,
    /// The camera's distance along the route, metres.
    route_s: f64,
    /// `route_s` when the window was last marked; NaN when it must be marked.
    route_marked_s: f64,
    /// Marks from the last marking are still in force.
    route_marks_live: bool,
    route_left_at: f64,
    /// A slot's route marks count when its stamp equals this.
    route_gen: u32,
    route_stamp: Vec<u32>,
    /// Distance from the slot's square to the marked route (behind and ahead), metres.
    route_keep_d: Vec<f64>,
    /// Distance from the slot's square to the marked route ahead, metres.
    route_want_d: Vec<f64>,
    /// Route distance at which the route first comes within the load radius of the slot.
    route_arrive: Vec<f64>,
    // The adaptive budget.
    adaptive: Option<AdaptiveBudget>,
    memory: Option<MemoryStatus>,
    mem_seq: u64,
    /// Readings before this one are skipped (memory from a shrink is still being freed).
    mem_wait_seq: u64,
}

impl Streamer {
    /// Panics when the configuration could let a loaded sector be farther from
    /// the camera than `f32` render offsets allow ([`MAX_RENDER_OFFSET`]).
    pub fn new(index: &SectorIndex, cfg: StreamConfig) -> Self {
        assert!(cfg.load_radius > 0.0 && cfg.unload_radius > cfg.load_radius, "unload_radius must be larger than load_radius");
        assert!(cfg.lookahead_s >= 0.0 && cfg.max_lookahead >= 0.0 && cfg.max_in_flight > 0);
        assert!(
            cfg.unload_radius + cfg.max_lookahead + SECTOR_SIZE <= MAX_RENDER_OFFSET,
            "unload_radius + max_lookahead + one sector must stay within {MAX_RENDER_OFFSET} m"
        );
        let n = index.len();
        Streamer {
            budget: cfg.budget_bytes,
            rank: vec![0.0; n],
            route_cfg: RouteConfig::default(),
            route: Path::default(),
            route_on: false,
            route_cursor: 0,
            route_scan: 0,
            route_s: 0.0,
            route_marked_s: f64::NAN,
            route_marks_live: false,
            route_left_at: 0.0,
            route_gen: 1,
            route_stamp: vec![0; n],
            route_keep_d: vec![f64::INFINITY; n],
            route_want_d: vec![f64::INFINITY; n],
            route_arrive: vec![f64::INFINITY; n],
            adaptive: None,
            memory: None,
            mem_seq: 0,
            mem_wait_seq: 0,
            cfg,
            index: index.clone(),
            state: vec![SectorState::Unloaded; n],
            bytes: vec![0; n],
            d_cam: vec![0.0; n],
            d_seg: vec![0.0; n],
            last_unload: vec![f64::NEG_INFINITY; n],
            retry_at: vec![f64::NEG_INFINITY; n],
            stamp: vec![[f64::NAN; 4]; n],
            active_pos: vec![NOT_ACTIVE; n],
            active: Vec::with_capacity(n),
            now: 0.0,
            used: 0,
            evicting: 0,
            in_flight: 0,
            ready: 0,
            stats: StreamStats::default(),
        }
    }

    /// Sets both radii (the career Loading cover widens them to the pre-stream square, firstjob-complete R29a).
    /// Needs `unload > load`; the sectors beyond the new unload radius leave on the next update.
    pub fn set_radii(&mut self, load: f64, unload: f64) {
        assert!(load > 0.0 && unload > load, "unload_radius must be larger than load_radius");
        self.cfg.load_radius = load;
        self.cfg.unload_radius = unload;
    }

    pub fn config(&self) -> &StreamConfig {
        &self.cfg
    }

    pub fn index(&self) -> &SectorIndex {
        &self.index
    }

    pub fn stats(&self) -> &StreamStats {
        &self.stats
    }

    /// The streamer's clock: the sum of the `dt` it was given, seconds.
    pub fn now(&self) -> f64 {
        self.now
    }

    /// Bytes loaded, unloading or reserved for loads in flight.
    pub fn used_bytes(&self) -> u64 {
        self.used
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// The state of a sector; `None` when the map has no such sector.
    pub fn state(&self, id: SectorId) -> Option<SectorState> {
        self.index.slot(id).map(|s| self.state[s as usize])
    }

    /// When the sector was last queued, when its load began and when it came back (streamer clock, seconds;
    /// NaN for what has not happened), and its distance from the camera when queued, metres.
    pub fn stamps(&self, id: SectorId) -> Option<[f64; 4]> {
        self.index.slot(id).map(|s| self.stamp[s as usize])
    }

    /// Sectors waiting for a load slot or for memory.
    pub fn queued_count(&self) -> usize {
        self.active.iter().filter(|&&s| self.state[s as usize] == SectorState::Queued).count()
    }

    pub fn is_ready(&self, id: SectorId) -> bool {
        self.state(id) == Some(SectorState::Ready)
    }

    /// The sectors that can be drawn this frame.
    pub fn ready(&self) -> impl Iterator<Item = SectorId> + '_ {
        self.active.iter().filter(|&&s| self.state[s as usize] == SectorState::Ready).map(|&s| self.index.id(s))
    }

    /// Sets the planned route: map positions `[x, z]` in metres, in travel
    /// order. Replaces any earlier route. Fewer than two points clears it.
    /// Not for every frame: this copies the route (it may allocate); `update`
    /// then works from the copy without allocating.
    pub fn set_route(&mut self, points: &[[f64; 2]]) {
        self.route.set(points);
        self.reset_route();
    }

    /// Forgets the planned route. Its sectors fall back to the velocity rule at once.
    pub fn clear_route(&mut self) {
        self.route.clear();
        self.reset_route();
    }

    fn reset_route(&mut self) {
        self.route_on = false;
        self.route_cursor = 0;
        self.route_scan = 0;
        self.route_marked_s = f64::NAN;
        self.route_marks_live = false;
        self.route_gen = self.route_gen.wrapping_add(1).max(1);
    }

    /// Replaces the route prefetch settings. Panics when they could let a
    /// loaded sector be farther from the camera than `f32` render offsets allow.
    pub fn set_route_config(&mut self, cfg: RouteConfig) {
        assert!(cfg.rejoin_m > 0.0 && cfg.corridor_m >= cfg.rejoin_m, "corridor_m must be at least rejoin_m");
        assert!(cfg.ahead_m >= 0.0 && cfg.behind_m >= 0.0 && cfg.keep_margin_m >= 0.0 && cfg.leave_grace_s >= 0.0);
        assert!((0.0..=1.0).contains(&cfg.prefetch_budget_share));
        assert!(
            cfg.ahead_m.max(cfg.behind_m) + cfg.corridor_m + self.cfg.load_radius + cfg.keep_margin_m + SECTOR_SIZE <= MAX_RENDER_OFFSET,
            "route reach + corridor_m + load_radius + keep_margin_m + one sector must stay within {MAX_RENDER_OFFSET} m"
        );
        self.route_cfg = cfg;
        self.route_marked_s = f64::NAN;
    }

    pub fn route_config(&self) -> &RouteConfig {
        &self.route_cfg
    }

    /// The camera was on the planned route at the last update.
    pub fn route_active(&self) -> bool {
        self.route_on
    }

    /// The camera's distance along the planned route in metres, while it is on it.
    pub fn route_progress(&self) -> Option<f64> {
        self.route_on.then_some(self.route_s)
    }

    /// Makes the budget follow free memory (see [`crate::memory`]). `status`
    /// is what a [`crate::MemoryProbe`] (and later the renderer, for VRAM)
    /// writes to. Until its first reading the budget is the configured one,
    /// kept within the floor and the ceiling.
    pub fn set_adaptive_budget(&mut self, cfg: AdaptiveBudget, status: MemoryStatus) {
        assert!(cfg.floor_bytes <= cfg.ceiling_bytes, "floor_bytes must not be over ceiling_bytes");
        assert!(cfg.hold_radius <= CAMERA_CAP, "hold_radius must stay within {CAMERA_CAP} m");
        self.budget = self.cfg.budget_bytes.clamp(cfg.floor_bytes, cfg.ceiling_bytes);
        self.adaptive = Some(cfg);
        self.memory = Some(status);
        self.mem_seq = 0;
        self.mem_wait_seq = 0;
    }

    /// Back to the fixed budget of the configuration. Held sectors are evicted at the next update.
    pub fn clear_adaptive_budget(&mut self) {
        self.adaptive = None;
        self.memory = None;
        self.budget = self.cfg.budget_bytes;
    }

    /// The memory budget in force now, bytes.
    pub fn budget_bytes(&self) -> u64 {
        self.budget
    }

    /// The sector is loaded only because there is spare memory (adaptive
    /// budget): it is out of the camera's reach and off the route.
    pub fn is_held(&self, id: SectorId) -> bool {
        self.index.slot(id).is_some_and(|s| self.held(s as usize))
    }

    fn held(&self, s: usize) -> bool {
        self.state[s] == SectorState::Ready && self.d_seg[s] > self.cfg.unload_radius && !self.route_keeps(s)
    }

    /// The route marks say: load this sector.
    fn route_wants(&self, s: usize) -> bool {
        self.route_stamp[s] == self.route_gen && self.route_want_d[s] <= self.cfg.load_radius && self.d_cam[s] <= CAMERA_CAP
    }

    /// The route marks say: keep this sector loaded.
    fn route_keeps(&self, s: usize) -> bool {
        self.route_stamp[s] == self.route_gen && self.route_keep_d[s] <= self.cfg.load_radius + self.route_cfg.keep_margin_m && self.d_cam[s] <= CAMERA_CAP
    }

    /// Follows free memory with the budget, once per new reading.
    fn adapt_budget(&mut self) {
        let (Some(ad), Some(mem)) = (self.adaptive, &self.memory) else { return };
        let seq = mem.readings();
        if seq == self.mem_seq {
            return;
        }
        self.mem_seq = seq;
        if seq < self.mem_wait_seq {
            return;
        }
        let held = (self.used - self.evicting) as i64;
        let mut headroom = mem.available() as i64 - ad.reserve_bytes as i64;
        if let Some(v) = mem.vram_free() {
            headroom = headroom.min(v as i64 - ad.vram_reserve_bytes as i64);
        }
        let margin = ad.regrow_margin_bytes as i64;
        let target = if headroom > margin {
            held + headroom - margin
        } else if headroom >= 0 {
            (self.budget as i64).min(held)
        } else {
            self.mem_wait_seq = seq + 3;
            (self.budget as i64).min(held) + headroom
        };
        let new = (target.max(0) as u64).clamp(ad.floor_bytes, ad.ceiling_bytes);
        if new != self.budget {
            self.budget = new;
            self.stats.budget_changes += 1;
        }
    }

    /// Projects the camera on the route and switches route mode on and off.
    fn track_route(&mut self, p: [f64; 2]) -> bool {
        let segs = self.route.segs();
        if segs == 0 {
            return false;
        }
        let pts = &self.route.pts;
        let (lo, hi) = (self.route_cursor.saturating_sub(2), (self.route_cursor + 8).min(segs - 1));
        let (mut best_d, mut best_i, mut best_t) = (f64::INFINITY, lo, 0.0);
        for i in lo..=hi {
            let (d, t) = point_segment(p, pts[i], pts[i + 1]);
            if d < best_d {
                (best_d, best_i, best_t) = (d, i, t);
            }
        }
        let limit = if self.route_on { self.route_cfg.corridor_m } else { self.route_cfg.rejoin_m };
        if best_d > limit {
            // Not near where the camera was: look for the route elsewhere, a few segments per frame.
            for _ in 0..SCAN_PER_FRAME.min(segs) {
                let i = self.route_scan;
                self.route_scan = (i + 1) % segs;
                let (d, t) = point_segment(p, pts[i], pts[i + 1]);
                if d <= self.route_cfg.rejoin_m {
                    (best_d, best_i, best_t) = (d, i, t);
                    break;
                }
            }
        }
        if best_d <= limit {
            self.route_cursor = best_i;
            self.route_s = self.route.cum[best_i] + (self.route.cum[best_i + 1] - self.route.cum[best_i]) * best_t;
            if !self.route_on {
                self.route_on = true;
                self.route_marked_s = f64::NAN;
                self.stats.route_joins += 1;
            }
        } else {
            if self.route_on {
                self.route_on = false;
                self.route_left_at = self.now;
                self.stats.route_leaves += 1;
            }
            if self.route_marks_live && self.now - self.route_left_at > self.route_cfg.leave_grace_s {
                self.route_marks_live = false;
                self.route_gen = self.route_gen.wrapping_add(1).max(1);
            }
        }
        self.route_on
    }

    /// Marks the sectors near the route window around the camera and queues
    /// the unloaded ones ahead. `a`-`b` is the look-ahead segment.
    fn mark_route(&mut self, camera: WorldPos, a: [f64; 2], b: [f64; 2]) {
        self.route_gen = self.route_gen.wrapping_add(1).max(1);
        self.route_marks_live = true;
        self.route_marked_s = self.route_s;
        let generation = self.route_gen;
        let (r, keep_r) = (self.cfg.load_radius, self.cfg.load_radius + self.route_cfg.keep_margin_m);
        let (s0, s1) = (self.route_s - self.route_cfg.behind_m, self.route_s + self.route_cfg.ahead_m);
        let (lo, hi) = self.index.bounds();
        let cell = |v: f64| (v / SECTOR_SIZE).floor().clamp(-1e9, 1e9) as i32;
        let segs = self.route.segs();
        let mut i = self.route_cursor.min(segs - 1);
        while i > 0 && self.route.cum[i] > s0 {
            i -= 1;
        }
        while i < segs && self.route.cum[i] < s1 {
            let (pa, pb) = (self.route.pts[i], self.route.pts[i + 1]);
            let ahead = self.route.cum[i + 1] > self.route_s;
            let arrive = self.route.cum[i].max(self.route_s);
            let (x0, x1) = (cell(pa[0].min(pb[0]) - keep_r).max(lo.x), cell(pa[0].max(pb[0]) + keep_r).min(hi.x));
            let (z0, z1) = (cell(pa[1].min(pb[1]) - keep_r).max(lo.z), cell(pa[1].max(pb[1]) + keep_r).min(hi.z));
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let id = SectorId::new(x, z);
                    let Some(slot) = self.index.slot(id) else { continue };
                    let s = slot as usize;
                    let d = segment_distance(id, pa, pb);
                    if d > keep_r {
                        continue;
                    }
                    if self.route_stamp[s] != generation {
                        self.route_stamp[s] = generation;
                        self.route_keep_d[s] = d;
                        self.route_want_d[s] = f64::INFINITY;
                        self.route_arrive[s] = f64::INFINITY;
                    } else {
                        self.route_keep_d[s] = self.route_keep_d[s].min(d);
                    }
                    if !ahead || d > r {
                        continue;
                    }
                    self.route_want_d[s] = self.route_want_d[s].min(d);
                    self.route_arrive[s] = self.route_arrive[s].min(arrive);
                    if self.state[s] == SectorState::Unloaded && self.now >= self.retry_at[s] {
                        let d_cam = id.ground_distance(camera);
                        if d_cam <= CAMERA_CAP {
                            self.d_cam[s] = d_cam;
                            self.d_seg[s] = segment_distance(id, a, b);
                            self.state[s] = SectorState::Queued;
                            self.stamp[s] = [self.now, f64::NAN, f64::NAN, d_cam];
                            self.active_pos[s] = self.active.len() as u32;
                            self.active.push(slot);
                        }
                    }
                }
            }
            i += 1;
        }
    }

    /// One frame. `velocity` is in metres per second, `dt` in seconds.
    pub fn update<L: SectorLoader>(&mut self, camera: WorldPos, velocity: DVec3, dt: f64, loader: &mut L) {
        wts_trace::span!("stream update");
        self.now += dt;
        loader.poll(self.now, &mut |e| self.apply(e));
        self.adapt_budget();

        // The look-ahead segment on the ground plane.
        let a = [camera.0.x, camera.0.z];
        let mut look = [velocity.x * self.cfg.lookahead_s, velocity.z * self.cfg.lookahead_s];
        let len = (look[0] * look[0] + look[1] * look[1]).sqrt();
        if len > self.cfg.max_lookahead {
            let k = self.cfg.max_lookahead / len;
            look = [look[0] * k, look[1] * k];
        }
        let b = [a[0] + look[0], a[1] + look[1]];

        for i in 0..self.active.len() {
            let s = self.active[i] as usize;
            let id = self.index.id(s as u32);
            self.d_cam[s] = id.ground_distance(camera);
            self.d_seg[s] = segment_distance(id, a, b);
        }

        // Queue the unloaded sectors that came into reach.
        let (lo, hi) = self.index.bounds();
        let r = self.cfg.load_radius;
        let cell = |v: f64| (v / SECTOR_SIZE).floor().clamp(-1e9, 1e9) as i32;
        let (x0, x1) = (cell(a[0].min(b[0]) - r).max(lo.x), cell(a[0].max(b[0]) + r).min(hi.x));
        let (z0, z1) = (cell(a[1].min(b[1]) - r).max(lo.z), cell(a[1].max(b[1]) + r).min(hi.z));
        for z in z0..=z1 {
            for x in x0..=x1 {
                let id = SectorId::new(x, z);
                let Some(slot) = self.index.slot(id) else { continue };
                let s = slot as usize;
                if self.state[s] != SectorState::Unloaded || self.now < self.retry_at[s] {
                    continue;
                }
                let d = segment_distance(id, a, b);
                if d <= r {
                    self.d_seg[s] = d;
                    self.d_cam[s] = id.ground_distance(camera);
                    self.state[s] = SectorState::Queued;
                    self.stamp[s] = [self.now, f64::NAN, f64::NAN, self.d_cam[s]];
                    self.active_pos[s] = self.active.len() as u32;
                    self.active.push(slot);
                }
            }
        }

        // On the planned route: mark its window when the camera moved along it.
        let route_on = self.track_route(a);
        if route_on {
            self.stats.route_frames += 1;
            if !((self.route_s - self.route_marked_s).abs() < MARK_STEP) {
                self.mark_route(camera, a, b);
            }
        }

        // Load order: around the camera, then along the route, then the velocity estimate.
        for i in 0..self.active.len() {
            let s = self.active[i] as usize;
            self.rank[s] = if self.d_cam[s] <= r {
                self.d_cam[s]
            } else if route_on && self.route_wants(s) {
                r + (self.route_arrive[s] - self.route_s).max(0.0)
            } else {
                1e9 + self.d_cam[s]
            };
        }

        // Drop what went out of reach.
        let hold_radius = self.adaptive.map_or(f64::NEG_INFINITY, |ad| ad.hold_radius);
        let mut held = 0u32;
        let mut i = self.active.len();
        while i > 0 {
            i -= 1;
            let slot = self.active[i];
            let s = slot as usize;
            if self.d_seg[s] <= self.cfg.unload_radius {
                continue;
            }
            match self.state[s] {
                SectorState::Ready => {
                    if self.route_keeps(s) {
                    } else if self.d_cam[s] <= hold_radius {
                        held += 1;
                    } else {
                        self.evict(slot, loader);
                    }
                }
                SectorState::Queued if !self.route_wants(s) => {
                    self.state[s] = SectorState::Unloaded;
                    self.remove_active(slot);
                }
                _ => {}
            }
        }
        self.stats.peak_held = self.stats.peak_held.max(held);

        // A sector that came out larger than its hint, or a budget that shrank, can put us over budget.
        while self.used - self.evicting > self.budget {
            let Some(far) = self.farthest_held().or_else(|| self.farthest_ready(f64::NEG_INFINITY)) else { break };
            self.evict(far, loader);
            self.stats.budget_evictions += 1;
        }

        // Start loads, lowest rank first.
        let mut allow_prefetch = true;
        while self.in_flight < self.cfg.max_in_flight {
            let Some(slot) = self.next_queued(allow_prefetch) else { break };
            let s = slot as usize;
            let id = self.index.id(slot);
            let hint = loader.size_hint(id);
            // Prefetch: the route wants it, the camera's reach does not yet.
            let prefetch = self.is_prefetch(s);
            let limit = if prefetch { (self.budget as f64 * self.route_cfg.prefetch_budget_share) as u64 } else { self.budget };
            if self.used + hint > limit {
                while self.used - self.evicting + hint > limit {
                    let far = match self.farthest_held() {
                        Some(far) => far,
                        None if prefetch => break,
                        None => match self.farthest_ready(self.d_cam[s]) {
                            Some(far) => far,
                            None => break,
                        },
                    };
                    self.evict(far, loader);
                    self.stats.budget_evictions += 1;
                }
                if prefetch {
                    // It waits; a sector the camera's reach wants may still fit.
                    allow_prefetch = false;
                    continue;
                }
                self.stats.budget_wait_frames += 1;
                break;
            }
            self.state[s] = SectorState::Loading;
            self.stamp[s][1] = self.now;
            self.bytes[s] = hint;
            self.used += hint;
            self.in_flight += 1;
            self.stats.load_requests += 1;
            self.stats.prefetch_loads += u64::from(prefetch);
            if self.now - self.last_unload[s] < self.cfg.thrash_window_s {
                self.stats.thrash += 1;
            }
            loader.begin_load(id);
        }

        if self.used > self.budget {
            self.stats.over_budget_frames += 1;
        }
        self.stats.peak_used_bytes = self.stats.peak_used_bytes.max(self.used);
    }

    fn apply(&mut self, e: LoaderEvent) {
        match e {
            LoaderEvent::Loaded { id, bytes } => {
                let Some(slot) = self.index.slot(id) else { return };
                let s = slot as usize;
                if self.state[s] != SectorState::Loading {
                    debug_assert!(false, "Loaded for {id:?} in state {:?}", self.state[s]);
                    return;
                }
                self.used = self.used - self.bytes[s] + bytes;
                self.bytes[s] = bytes;
                self.state[s] = SectorState::Ready;
                self.stamp[s][2] = self.now;
                self.in_flight -= 1;
                self.ready += 1;
                self.stats.loaded += 1;
                self.stats.peak_ready = self.stats.peak_ready.max(self.ready);
            }
            LoaderEvent::Failed { id } => {
                let Some(slot) = self.index.slot(id) else { return };
                let s = slot as usize;
                if self.state[s] != SectorState::Loading {
                    debug_assert!(false, "Failed for {id:?} in state {:?}", self.state[s]);
                    return;
                }
                self.used -= self.bytes[s];
                self.bytes[s] = 0;
                self.state[s] = SectorState::Unloaded;
                self.retry_at[s] = self.now + self.cfg.retry_s;
                self.in_flight -= 1;
                self.stats.failed += 1;
                self.remove_active(slot);
            }
            LoaderEvent::Unloaded { id } => {
                let Some(slot) = self.index.slot(id) else { return };
                let s = slot as usize;
                if self.state[s] != SectorState::Evicting {
                    debug_assert!(false, "Unloaded for {id:?} in state {:?}", self.state[s]);
                    return;
                }
                self.used -= self.bytes[s];
                self.evicting -= self.bytes[s];
                self.bytes[s] = 0;
                self.state[s] = SectorState::Unloaded;
                self.last_unload[s] = self.now;
                self.stats.unloaded += 1;
                self.remove_active(slot);
            }
        }
    }

    fn evict<L: SectorLoader>(&mut self, slot: u32, loader: &mut L) {
        let s = slot as usize;
        debug_assert_eq!(self.state[s], SectorState::Ready);
        self.state[s] = SectorState::Evicting;
        self.evicting += self.bytes[s];
        self.ready -= 1;
        self.stats.unload_requests += 1;
        loader.begin_unload(self.index.id(slot));
    }

    fn remove_active(&mut self, slot: u32) {
        let p = self.active_pos[slot as usize] as usize;
        self.active.swap_remove(p);
        if let Some(&moved) = self.active.get(p) {
            self.active_pos[moved as usize] = p as u32;
        }
        self.active_pos[slot as usize] = NOT_ACTIVE;
    }

    /// A sector only the route marks keep in the queue.
    fn is_prefetch(&self, s: usize) -> bool {
        self.d_seg[s] > self.cfg.unload_radius && self.route_stamp[s] == self.route_gen
    }

    /// The queued sector to load next: lowest rank (without a route, nearest to the camera).
    fn next_queued(&self, allow_prefetch: bool) -> Option<u32> {
        let mut best: Option<u32> = None;
        for &slot in &self.active {
            let s = slot as usize;
            if self.state[s] == SectorState::Queued && best.is_none_or(|b| self.rank[s] < self.rank[b as usize]) && (allow_prefetch || !self.is_prefetch(s)) {
                best = Some(slot);
            }
        }
        best
    }

    /// The held sector (adaptive budget) farthest from the camera.
    fn farthest_held(&self) -> Option<u32> {
        self.adaptive?;
        let mut best: Option<u32> = None;
        let mut d = f64::NEG_INFINITY;
        for &slot in &self.active {
            if self.d_cam[slot as usize] > d && self.held(slot as usize) {
                d = self.d_cam[slot as usize];
                best = Some(slot);
            }
        }
        best
    }

    /// The Ready sector farthest from the camera, if it is farther than `beyond`.
    fn farthest_ready(&self, beyond: f64) -> Option<u32> {
        let mut best: Option<u32> = None;
        let mut d = beyond;
        for &slot in &self.active {
            if self.state[slot as usize] == SectorState::Ready && self.d_cam[slot as usize] > d {
                d = self.d_cam[slot as usize];
                best = Some(slot);
            }
        }
        best
    }
}

/// Ground distance from a sector's square to the segment `a`-`b` (x, z).
fn segment_distance(id: SectorId, a: [f64; 2], b: [f64; 2]) -> f64 {
    let o = id.origin();
    let (lo, hi) = ([o.x, o.z], [o.x + SECTOR_SIZE, o.z + SECTOR_SIZE]);
    let point = |p: [f64; 2]| {
        let dx = (lo[0] - p[0]).max(p[0] - hi[0]).max(0.0);
        let dz = (lo[1] - p[1]).max(p[1] - hi[1]).max(0.0);
        (dx * dx + dz * dz).sqrt()
    };
    let d = [b[0] - a[0], b[1] - a[1]];
    let len2 = d[0] * d[0] + d[1] * d[1];
    if len2 < 1e-12 {
        return point(a);
    }
    // Does the segment cross the square? (slab test)
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let mut hit = true;
    for k in 0..2 {
        if d[k].abs() < 1e-12 {
            if a[k] < lo[k] || a[k] > hi[k] {
                hit = false;
            }
        } else {
            let (mut n, mut f) = ((lo[k] - a[k]) / d[k], (hi[k] - a[k]) / d[k]);
            if n > f {
                std::mem::swap(&mut n, &mut f);
            }
            t0 = t0.max(n);
            t1 = t1.min(f);
        }
    }
    if hit && t0 <= t1 {
        return 0.0;
    }
    // Otherwise the nearest pair has a segment end or a square corner in it.
    let mut best = point(a).min(point(b));
    for c in [[lo[0], lo[1]], [hi[0], lo[1]], [lo[0], hi[1]], [hi[0], hi[1]]] {
        let t = (((c[0] - a[0]) * d[0] + (c[1] - a[1]) * d[1]) / len2).clamp(0.0, 1.0);
        let (px, pz) = (a[0] + d[0] * t - c[0], a[1] + d[1] * t - c[1]);
        best = best.min((px * px + pz * pz).sqrt());
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::FakeLoader;
    use crate::memory::{AdaptiveBudget, MemoryStatus};

    fn grid(n: i32) -> SectorIndex {
        SectorIndex::from_ids((0..n).flat_map(|x| (0..n).map(move |z| SectorId::new(x, z))))
    }

    fn settle(st: &mut Streamer, l: &mut FakeLoader, cam: WorldPos, frames: usize) {
        for _ in 0..frames {
            st.update(cam, DVec3::ZERO, 1.0 / 60.0, l);
        }
    }

    #[test]
    fn segment_distance_cases() {
        let id = SectorId::new(0, 0);
        assert_eq!(segment_distance(id, [2000.0, 2000.0], [2000.0, 2000.0]), 0.0);
        assert_eq!(segment_distance(id, [-1000.0, 2000.0], [9000.0, 2000.0]), 0.0);
        assert_eq!(segment_distance(id, [-3000.0, -500.0], [-3000.0, 9000.0]), 3000.0);
        assert_eq!(segment_distance(id, [5000.0, 2000.0], [9000.0, 2000.0]), 1000.0);
        // Diagonal passing the (4000, 0) corner: x - z = 6000, distance 2000 / sqrt(2).
        let d = segment_distance(id, [0.0, -6000.0], [12000.0, 6000.0]);
        assert!((d - 2000.0 / 2f64.sqrt()).abs() < 1e-6, "{d}");
    }

    #[test]
    fn loads_around_camera_and_unloads_with_hysteresis() {
        wts_trace::init("test");
        let ix = grid(12);
        let cfg = StreamConfig { load_radius: 3000.0, unload_radius: 5000.0, lookahead_s: 0.0, max_lookahead: 0.0, ..Default::default() };
        let mut st = Streamer::new(&ix, cfg);
        let mut l = FakeLoader::new(0.1, 0.05, 10, 0, 256);
        let cam = WorldPos::new(22_000.0, 50.0, 22_000.0);
        st.update(cam, DVec3::ZERO, 1.0 / 60.0, &mut l);
        assert_eq!(st.state(SectorId::new(5, 5)), Some(SectorState::Loading));
        assert_eq!(st.in_flight(), 8, "in-flight cap");
        assert_eq!(st.state(SectorId::new(0, 0)), Some(SectorState::Unloaded));
        settle(&mut st, &mut l, cam, 60);
        // 3 km around the middle of sector (5,5): the 3x3 block.
        assert_eq!(st.ready().count(), 9);
        assert_eq!(st.used_bytes(), 90);
        // 2.5 km east: column 4 is 4.5 km away, past the load radius but inside the
        // unload radius, so it stays; column 7 is 3.5 km away and is not loaded yet.
        let cam2 = WorldPos::new(24_500.0, 50.0, 22_000.0);
        settle(&mut st, &mut l, cam2, 60);
        assert!(st.is_ready(SectorId::new(4, 5)) && !st.is_ready(SectorId::new(7, 5)));
        assert_eq!(st.stats().unload_requests, 0);
        // 6 km further: column 4 goes.
        settle(&mut st, &mut l, WorldPos::new(31_500.0, 50.0, 22_000.0), 60);
        assert_eq!(st.state(SectorId::new(4, 5)), Some(SectorState::Unloaded));
        assert_eq!(st.stats().thrash, 0);
        assert_eq!(st.stats().unloaded, st.stats().unload_requests);
    }

    #[test]
    fn lookahead_loads_ahead_of_travel() {
        wts_trace::init("test");
        let ix = grid(12);
        let cfg = StreamConfig { load_radius: 1000.0, unload_radius: 3000.0, lookahead_s: 10.0, max_lookahead: 8000.0, ..Default::default() };
        let mut st = Streamer::new(&ix, cfg);
        let mut l = FakeLoader::new(0.0, 0.0, 10, 0, 256);
        let cam = WorldPos::new(6000.0, 0.0, 22_000.0);
        for _ in 0..10 {
            st.update(cam, DVec3::new(500.0, 0.0, 0.0), 1.0 / 60.0, &mut l);
        }
        // 5 km ahead at 500 m/s for 10 s, capped to 8 km: sectors 1..=3 on x, not 5.
        assert!(st.is_ready(SectorId::new(3, 5)));
        assert!(!st.is_ready(SectorId::new(5, 5)));
        assert!(!st.is_ready(SectorId::new(1, 7)));
    }

    #[test]
    fn budget_evicts_farthest_and_is_never_exceeded() {
        wts_trace::init("test");
        let ix = grid(12);
        // Room for 6 sectors of 10 bytes; the camera wants 9.
        let cfg = StreamConfig { load_radius: 3000.0, unload_radius: 5000.0, lookahead_s: 0.0, max_lookahead: 0.0, budget_bytes: 60, ..Default::default() };
        let mut st = Streamer::new(&ix, cfg);
        let mut l = FakeLoader::new(0.1, 0.05, 10, 0, 256);
        let mut cam = WorldPos::new(22_000.0, 0.0, 22_000.0);
        for _ in 0..600 {
            cam.0.x += 20.0;
            st.update(cam, DVec3::new(1200.0, 0.0, 0.0), 1.0 / 60.0, &mut l);
            assert!(st.used_bytes() <= 60);
        }
        assert_eq!(st.stats().over_budget_frames, 0);
        assert!(st.stats().budget_evictions > 0);
        // The sector under the camera is always the nearest, so it is in.
        assert!(st.is_ready(cam.sector()));
        assert!((5..=6).contains(&st.ready().count()));
    }

    #[test]
    fn failed_load_is_retried_later() {
        wts_trace::init("test");
        let ix = grid(3);
        let cfg = StreamConfig { load_radius: 100.0, unload_radius: 200.0, lookahead_s: 0.0, max_lookahead: 0.0, retry_s: 1.0, ..Default::default() };
        let mut st = Streamer::new(&ix, cfg);
        let mut l = FakeLoader::new(0.1, 0.0, 10, 0, 16);
        l.failing.push(SectorId::new(1, 1));
        let cam = WorldPos::new(6000.0, 0.0, 6000.0);
        settle(&mut st, &mut l, cam, 30);
        assert_eq!(st.stats().failed, 1);
        assert_eq!(st.state(SectorId::new(1, 1)), Some(SectorState::Unloaded));
        assert_eq!(st.used_bytes(), 0);
        l.failing.clear();
        settle(&mut st, &mut l, cam, 90);
        assert!(st.is_ready(SectorId::new(1, 1)));
    }

    #[test]
    fn jobs_loader_round_trip() {
        wts_trace::init("test");
        let ix = grid(3);
        let cfg = StreamConfig { load_radius: 100.0, unload_radius: 200.0, lookahead_s: 0.0, max_lookahead: 0.0, ..Default::default() };
        let mut st = Streamer::new(&ix, cfg);
        let jobs = wts_jobs::Jobs::new(2);
        let mut dropped = Vec::new();
        {
            let mut l = crate::loader::JobsLoader::new(&jobs, 64, 16, |id: SectorId| (id.x == 1).then_some(48), |id| dropped.push(id));
            let step = |st: &mut Streamer, l: &mut _, x: f64| {
                for _ in 0..500 {
                    st.update(WorldPos::new(x, 0.0, 6000.0), DVec3::ZERO, 1.0 / 60.0, l);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    if st.in_flight() == 0 && st.used_bytes() <= 48 {
                        break;
                    }
                }
            };
            step(&mut st, &mut l, 6000.0);
            assert!(st.is_ready(SectorId::new(1, 1)));
            assert_eq!(st.used_bytes(), 48);
            step(&mut st, &mut l, 60_000.0);
            st.update(WorldPos::new(60_000.0, 0.0, 6000.0), DVec3::ZERO, 1.0 / 60.0, &mut l);
            assert_eq!(st.used_bytes(), 0);
        }
        assert_eq!(dropped, vec![SectorId::new(1, 1)]);
        jobs.shutdown();
    }

    #[test]
    fn route_prefetches_ahead_and_falls_back_off_route() {
        wts_trace::init("test");
        let ix = grid(12);
        let cfg = StreamConfig { load_radius: 3000.0, unload_radius: 5000.0, lookahead_s: 0.0, max_lookahead: 0.0, ..Default::default() };
        let mut st = Streamer::new(&ix, cfg);
        let mut l = FakeLoader::new(0.1, 0.05, 10, 0, 256);
        st.set_route(&[[2000.0, 22_000.0], [46_000.0, 22_000.0]]);
        let on = WorldPos::new(6000.0, 0.0, 22_000.0);
        settle(&mut st, &mut l, on, 120);
        assert!(st.route_active());
        assert!((st.route_progress().unwrap() - 4000.0).abs() < 1.0);
        // The camera's reach ends at x = 9 km (sectors 0..=2); 5 km of route ahead
        // reaches x = 11 km, so sector 3 (from 12 km, 1 km farther) is in and 4 (from 16 km) is not.
        assert!(st.is_ready(SectorId::new(3, 5)));
        assert_eq!(st.state(SectorId::new(4, 5)), Some(SectorState::Unloaded));
        assert!(st.stats().prefetch_loads > 0);
        // 8 km off the route: velocity mode at once, route sectors kept for the grace time only.
        let off = WorldPos::new(6000.0, 0.0, 30_000.0);
        settle(&mut st, &mut l, off, 300);
        assert!(!st.route_active());
        assert!(st.is_ready(SectorId::new(1, 7)), "the velocity rule keeps loading off the route");
        assert!(st.is_ready(SectorId::new(3, 5)), "kept during the grace time");
        settle(&mut st, &mut l, off, 1500);
        assert_eq!(st.state(SectorId::new(3, 5)), Some(SectorState::Unloaded));
        // Back on the route.
        settle(&mut st, &mut l, on, 120);
        assert!(st.route_active() && st.is_ready(SectorId::new(3, 5)));
        assert_eq!((st.stats().route_joins, st.stats().route_leaves, st.stats().thrash), (2, 1, 0));
        st.clear_route();
        settle(&mut st, &mut l, on, 60);
        assert!(!st.route_active());
        assert_eq!(st.state(SectorId::new(3, 5)), Some(SectorState::Unloaded));
    }

    #[test]
    fn adaptive_budget_holds_with_spare_memory_and_shrinks_without_thrash() {
        wts_trace::init("test");
        let ix = grid(12);
        let cfg = StreamConfig { load_radius: 3000.0, unload_radius: 5000.0, lookahead_s: 0.0, max_lookahead: 0.0, budget_bytes: 90, ..Default::default() };
        let mut st = Streamer::new(&ix, cfg);
        let mut l = FakeLoader::new(0.1, 0.05, 10, 0, 256);
        let mem = MemoryStatus::new();
        let ad = AdaptiveBudget { floor_bytes: 90, ceiling_bytes: 400, reserve_bytes: 1000, regrow_margin_bytes: 50, vram_reserve_bytes: 0, hold_radius: 12_000.0 };
        st.set_adaptive_budget(ad, mem.clone());
        assert_eq!(st.budget_bytes(), 90);
        mem.set_ram(2000, 4000);
        let home = WorldPos::new(22_000.0, 0.0, 22_000.0);
        let away = WorldPos::new(30_000.0, 0.0, 22_000.0);
        settle(&mut st, &mut l, home, 60);
        assert_eq!(st.budget_bytes(), 400);
        assert_eq!(st.ready().count(), 9);
        settle(&mut st, &mut l, away, 60);
        // Column 4 is 10 km behind: out of reach, held because memory is spare.
        assert!(st.is_ready(SectorId::new(4, 5)) && st.is_held(SectorId::new(4, 5)));
        assert_eq!(st.stats().unload_requests, 0);
        let loads = st.stats().load_requests;
        settle(&mut st, &mut l, home, 60);
        assert_eq!(st.stats().load_requests, loads, "turning back loads nothing");
        settle(&mut st, &mut l, away, 60);
        let held_before = st.ready().count();
        // Free RAM falls 30 under the reserve: three sectors' worth goes, held ones first.
        mem.set_ram(970, 4000);
        settle(&mut st, &mut l, away, 60);
        assert_eq!(st.ready().count(), held_before - 3);
        assert!(st.used_bytes() <= st.budget_bytes());
        for dx in 6..=8 {
            assert!(st.is_ready(SectorId::new(dx, 5)), "the camera's reach stays loaded");
        }
        // Free RAM back at the reserve, then a little over: inside the margin, nothing grows.
        let budget = st.budget_bytes();
        for free in [1000, 1010, 1030, 1040, 1050] {
            mem.set_ram(free, 4000);
            settle(&mut st, &mut l, away, 30);
        }
        assert!(st.budget_bytes() <= budget);
        // Plenty free again: the budget grows back.
        mem.set_ram(2000, 4000);
        settle(&mut st, &mut l, away, 30);
        assert_eq!(st.budget_bytes(), 400);
        assert_eq!(st.stats().thrash, 0);
        // The VRAM hook caps it the same way.
        mem.set_vram_free(Some(0));
        mem.set_ram(2000, 4000);
        settle(&mut st, &mut l, away, 30);
        assert!(st.budget_bytes() < 400);
        st.clear_adaptive_budget();
        assert_eq!(st.budget_bytes(), 90);
    }
}
