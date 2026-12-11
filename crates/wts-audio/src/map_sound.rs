//! Map sounds: point sounds, ambient areas and reverb zones (`sound-complete.md` section 10, rules MS-1..MS-11).
//! sound-complete 10.7 (defaults: bank-defined distance attenuation, one-shot position not read) and 10.8 (open list, MS-RUN-1 to MS-RUN-3 queued, BLOCKED): not built, nothing invented.
//!
//! Pure logic only: item weights (MS-6), the three-ambient mix (MS-7), the reverb choice and its 0.7 s
//! transition (MS-8), the one-second fades (MS-9), the one-shot layer timer (MS-10) and the `daytime` value (MS-11).
//! The caller owns the FMOD-side events and the map loader. Open rules stay inputs: whether the camera is inside a
//! city or a no-precipitation area (spec 10.8 item 2, RUN MS-RUN-2), the unit names of the two default ambients
//! (item 3) and the one-shot position (item 4, MS-RUN-3).

/// Item kind, the low four bits of the item flags (MS-1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 0: point sound.
    Point,
    /// 1: ambient area.
    Ambient,
    /// 2: reverb area.
    Reverb,
}

impl Kind {
    /// MS-1: `flags & 0xF`; other values are not a map-sound kind.
    pub fn from_flags(flags: u32) -> Option<Kind> {
        match flags & 0xF {
            0 => Some(Kind::Point),
            1 => Some(Kind::Ambient),
            2 => Some(Kind::Reverb),
            _ => None,
        }
    }
}

/// sound-complete MS-3: a map position: two 512 m tile numbers and offsets inside the tile, y plain (MS-3).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pos {
    pub tile: [i32; 2],
    /// x and z offsets in meters inside the tile.
    pub off: [f32; 2],
    pub y: f32,
}

/// sound-complete MS-3: a fixed-point node coordinate (1/256 m) split into a 512 m tile and the offset in meters.
pub fn split_fixed(v: i32) -> (i32, f32) {
    (v >> 17, (v & 0x1FFFF) as f32 / 256.0)
}

/// sound-complete MS-3: y is the plain fixed-point value / 256, no tile.
pub fn fixed_y(v: i32) -> f32 {
    v as f32 / 256.0
}

/// sound-complete MS-4: yaw of a node quaternion (w, y component); only yaw matters.
pub fn yaw_of(w: f32, qy: f32) -> f32 {
    2.0 * qy.atan2(w)
}

/// The reverb unit an item names (MS-2) and the flag the weight rule reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReverbRef {
    /// Caller's id for the unit (index into its reverb unit list).
    pub id: u32,
    /// Unit `ceiling` (true only for the tunnel units).
    pub ceiling: bool,
}

/// One loaded Sound item (MS-1).
#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub kind: Kind,
    pub pos: Pos,
    /// Node yaw, radians (MS-4).
    pub yaw: f32,
    /// Area width and height (local x, local z); ignored for point sounds.
    pub area: [f32; 2],
    /// The sound unit's `max_dist` (M).
    pub max_dist: f32,
    /// Ambient or sound unit id; items sharing an ambient unit share one event instance.
    pub unit: u32,
    pub reverb: Option<ReverbRef>,
    /// The item's ambient event instance exists (MS-6).
    pub alive: bool,
}

/// Reverb weights per kind when inside (MS-6, MS-8).
const R_POINT: f32 = 0.3;
const R_AMBIENT: f32 = 0.6;
const R_AREA: f32 = 1.0;
/// Weather default reverb weight inside a no-precipitation area (MS-8).
pub const R_NO_PRECIP: f32 = 0.8;
/// Below this the plain default reverb is used (MS-8).
pub const R_MIN: f32 = 0.1;

/// Listener offset from the item with 512 m tile wrap (MS-3): (dx, dy, dz).
fn delta(item: &Item, l: &Pos) -> [f32; 3] {
    let dx = (l.tile[0] - item.pos.tile[0]) as f32 * 512.0 + (l.off[0] - item.pos.off[0]);
    let dz = (l.tile[1] - item.pos.tile[1]) as f32 * 512.0 + (l.off[1] - item.pos.off[1]);
    [dx, l.y - item.pos.y, dz]
}

/// MS-6: ambient weight A and reverb weight R of one item for the listener `l`.
/// Point distance is the 3D squared compare against M squared, inclusive (MS-12). sound-complete 10.7: nothing here models
/// distance attenuation (the bank event owns it; M is only the gate) or the one-shot position (unread).
pub fn weights(item: &Item, l: &Pos) -> (f32, f32) {
    let [dx, dy, dz] = delta(item, l);
    let m = item.max_dist;
    match item.kind {
        Kind::Point => {
            let near = dx * dx + dy * dy + dz * dz <= m * m;
            (0.0, if item.reverb.is_some() && near { R_POINT } else { 0.0 })
        }
        Kind::Ambient | Kind::Reverb => {
            let (s, c) = item.yaw.sin_cos();
            let a = dx * c - dz * s;
            let b = dx * s + dz * c;
            let (hx, hz) = (item.area[0] * 0.5, item.area[1] * 0.5);
            let inside = a.abs() <= hx && b.abs() <= hz;
            // Ceiling test: R only while the listener is at or below the item.
            let ceiling_ok = !item.reverb.is_some_and(|r| r.ceiling) || l.y <= item.pos.y;
            let has_rev = item.reverb.is_some();
            if item.kind == Kind::Reverb {
                return (0.0, if inside && ceiling_ok { R_AREA } else { 0.0 });
            }
            if inside {
                (if item.alive { 1.0 } else { 0.0 }, if has_rev && ceiling_ok { R_AMBIENT } else { 0.0 })
            } else {
                let d = (a.abs() - hx).max(b.abs() - hz);
                let wa = if item.alive && 0.0 < m && d < m { (m - d) / m } else { 0.0 };
                (wa, 0.0)
            }
        }
    }
}

/// What the listener-dependent pass decides (MS-7, MS-8).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    /// Ambient unit id and target volume, largest first (at most three; the default may be among them).
    pub ambients: Vec<(u32, f32)>,
    /// Per input item: a point sound's target (1 inside M, else 0); 0 for other kinds.
    pub point_on: Vec<f32>,
    pub reverb: ReverbChoice,
}

/// The reverb the listener is in (MS-8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReverbChoice {
    /// "default - none".
    #[default]
    Plain,
    /// The weather default (no-precipitation area); its unit binding is open (10.8 item 3).
    NoPrecip,
    /// A reverb unit named by an item.
    Unit(u32),
}

/// Context the caller supplies for the open camera-area tests and default ambient ids (10.8 items 2, 3).
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub in_city: bool,
    pub in_no_precip: bool,
    /// `ambient.def_city` and `ambient.def_country` unit ids.
    pub default_city: u32,
    pub default_country: u32,
}

/// MS-7 step 2: add `w` for `unit`; a new unit goes before the first strictly smaller weight, ties after, the list
/// keeps three.
fn add_entry(list: &mut Vec<(u32, f32)>, unit: u32, w: f32) {
    if let Some(e) = list.iter_mut().find(|e| e.0 == unit) {
        e.1 += w;
        return;
    }
    let at = list.iter().position(|e| e.1 < w).unwrap_or(list.len());
    list.insert(at, (unit, w));
    list.truncate(3);
}

/// MS-7 and MS-8: the pure per-listener pass. A port may run it every frame (the spec's 1 m gate is an optimization).
pub fn select(items: &[Item], l: &Pos, ctx: &Context) -> Selection {
    let mut ambients: Vec<(u32, f32)> = Vec::new();
    let mut point_on = vec![0.0; items.len()];
    let mut best: Option<(f32, ReverbChoice)> = None;
    let mut consider = |r: f32, c: ReverbChoice| {
        if best.is_none_or(|b| r > b.0) {
            best = Some((r, c));
        }
    };
    for (i, it) in items.iter().enumerate() {
        if it.kind == Kind::Point {
            let [dx, dy, dz] = delta(it, l);
            if dx * dx + dy * dy + dz * dz <= it.max_dist * it.max_dist {
                point_on[i] = 1.0;
            }
        }
        let (a, r) = weights(it, l);
        if a > 0.0 {
            add_entry(&mut ambients, it.unit, a);
        }
        if r > 0.0 {
            if let Some(rv) = it.reverb {
                consider(r, ReverbChoice::Unit(rv.id));
            }
        }
    }
    if ctx.in_no_precip {
        consider(R_NO_PRECIP, ReverbChoice::NoPrecip);
    }
    let reverb = match best {
        Some((r, c)) if r >= R_MIN => c,
        _ => ReverbChoice::Plain,
    };
    let mut s: f32 = ambients.iter().map(|e| e.1).sum();
    if s < 1.0 {
        let unit = if ctx.in_city { ctx.default_city } else { ctx.default_country };
        add_entry(&mut ambients, unit, 1.0 - s);
        s = ambients.iter().map(|e| e.1).sum();
    }
    let div = s.max(1.0);
    for e in &mut ambients {
        e.1 /= div;
    }
    Selection { ambients, point_on, reverb }
}

/// MS-9: one fade step toward `target`: step = min(dt, 0.2), full fade 1 s.
pub fn fade(cur: f32, target: f32, dt: f32) -> f32 {
    let step = dt.min(0.2);
    if cur < target { (cur + step).min(target) } else { (cur - step).max(target) }
}

/// MS-8: the 13 reverb numbers in order: decay_time, early_delay, late_delay, hf_reference, hf_decay_ratio,
/// diffusion, density, low_shelf_frequency, low_shelf_gain, high_cut, early_late_mix, wet_level, dry_level.
pub type ReverbParams = [f32; 13];

const CLAMP: [(f32, f32); 13] = [
    (100.0, 20000.0),
    (0.0, 300.0),
    (0.0, 100.0),
    (20.0, 20000.0),
    (10.0, 100.0),
    (0.0, 100.0),
    (0.0, 100.0),
    (20.0, 1000.0),
    (-36.0, 12.0),
    (20.0, 20000.0),
    (0.0, 100.0),
    (-80.0, 20.0),
    (-80.0, 20.0),
];

/// Seconds every number takes to reach its target (MS-8).
pub const REVERB_TIME: f32 = 0.7;

/// The reverb numbers in flight (MS-8).
#[derive(Clone, Debug, PartialEq)]
pub struct ReverbState {
    pub current: ReverbParams,
    pub target: ReverbParams,
    pub rate: [f32; 13],
}

impl ReverbState {
    pub fn new(start: ReverbParams) -> Self {
        let c = clamp_reverb(start);
        ReverbState { current: c, target: c, rate: [0.0; 13] }
    }

    /// Sets the targets (clamped) and each number's rate = |target - current| / 0.7. A number whose clamped target
    /// is unchanged keeps its rate.
    pub fn set_target(&mut self, p: ReverbParams) {
        let t = clamp_reverb(p);
        for i in 0..13 {
            if t[i] != self.target[i] {
                self.rate[i] = (t[i] - self.current[i]).abs() / REVERB_TIME;
            }
        }
        self.target = t;
    }

    /// Each frame: current moves toward target by min(dt x rate, distance).
    pub fn step(&mut self, dt: f32) {
        for i in 0..13 {
            let d = self.target[i] - self.current[i];
            let m = (dt * self.rate[i]).min(d.abs());
            self.current[i] += m.copysign(d);
        }
    }
}

/// MS-8: clamp the 13 numbers to their ranges.
pub fn clamp_reverb(p: ReverbParams) -> ReverbParams {
    let mut o = p;
    for (v, (lo, hi)) in o.iter_mut().zip(CLAMP) {
        *v = v.clamp(lo, hi);
    }
    o
}

/// MS-10: the one-shot layer's timer and count rule.
#[derive(Clone, Copy, Debug, Default)]
pub struct OneShotLayer {
    /// Starts at 0 with the system (MS-13), set to 1.0 when a one-shot starts, falls by dt while >= 0; never random.
    pub timer: f32,
}

impl OneShotLayer {
    /// One frame. `has_sfx`: the first (largest) ambient entry's `sound_sfx` is non-empty; `sfx_count` its count;
    /// `active`: one-shots still running after finished ones were removed. Returns true when a new one-shot starts.
    pub fn update(&mut self, dt: f32, has_sfx: bool, sfx_count: u32, active: u32) -> bool {
        let spawn = has_sfx && sfx_count > 0 && active < sfx_count.min(20) && self.timer < 0.0;
        if spawn {
            self.timer = 1.0;
        } else if self.timer >= 0.0 {
            self.timer -= dt;
        }
        spawn
    }
}

/// sound-complete SC-29 (`daytime` = game hours; the ambient pair is MS-7).
/// sound-complete MS-11: the `daytime` global, hours, from the minute of day; `Some` only when it changed.
pub fn daytime_hours(minute_of_day: u32, last: Option<u32>) -> Option<f32> {
    (last != Some(minute_of_day)).then(|| minute_of_day as f32 / 60.0)
}

/// sound-complete MS-5: the fields of one `sound_item_data` unit the rules read.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundUnit {
    /// Hash token of the unit name after its prefix (`ambient.plain_norm` -> `plain_norm`), made by the caller.
    pub token: u64,
    /// Unit name with its prefix, `ambient.*` or `sound.*`.
    pub name: String,
    /// `sound_path`: bank file and event, split at `#` ([`split_sound_path`]).
    pub event: Option<(String, String)>,
    /// `sound_sfx` (the one-shot layer) and its `sfx_count`.
    pub sfx: Option<(String, String)>,
    pub sfx_count: u32,
    pub max_dist: f32,
}

/// sound-complete MS-5: one `sound_item_reverb` unit: the 13 numbers and the `ceiling` flag.
#[derive(Clone, Debug, PartialEq)]
pub struct ReverbUnit {
    pub token: u64,
    pub name: String,
    pub params: ReverbParams,
    pub ceiling: bool,
}

/// sound-complete MS-5: the keys of a reverb unit, in the [`ReverbParams`] order.
pub const REVERB_KEYS: [&str; 13] = [
    "decay_time", "early_delay", "late_delay", "hf_reference", "hf_decay_ratio", "diffusion", "density",
    "low_shelf_frequency", "low_shelf_gain", "high_cut", "early_late_mix", "wet_level", "dry_level",
];

/// sound-complete MS-5: `"/sound/world/ambients/city.bank#ambient/city/entertainment"` to the archive path of the bank
/// (`sound/world/ambients/city.bank`) and the event path (`event:/ambient/city/entertainment`). The `event:/` form
/// is how [`crate::fev_play::load_event`] names events (public FMOD Studio convention).
pub fn split_sound_path(s: &str) -> Option<(String, String)> {
    let (bank, event) = s.trim().split_once('#')?;
    let (bank, event) = (bank.trim_start_matches('/'), event.trim_start_matches('/'));
    (!bank.is_empty() && !event.is_empty()).then(|| (bank.to_string(), format!("event:/{event}")))
}

/// The loaded unit lists (MS-2). A unit's id is its index in its list.
#[derive(Clone, Debug, Default)]
pub struct Units {
    pub sound: Vec<SoundUnit>,
    pub reverb: Vec<ReverbUnit>,
}

impl Units {
    /// MS-2: the first unit with this token among the units of the item kind's prefix: kind 1 reads `ambient.*`,
    /// kinds 0 and 2 read `sound.*`. `None` is the "Unable to find" case: the item is disabled.
    pub fn sound_id(&self, kind: Kind, token: u64) -> Option<u32> {
        let prefix = if kind == Kind::Ambient { "ambient." } else { "sound." };
        self.sound.iter().position(|u| u.token == token && u.name.starts_with(prefix)).map(|i| i as u32)
    }

    /// MS-2: the first `reverb.*` unit with this token.
    pub fn reverb_id(&self, token: u64) -> Option<ReverbRef> {
        self.reverb.iter().position(|u| u.token == token).map(|i| ReverbRef { id: i as u32, ceiling: self.reverb[i].ceiling })
    }

    /// The id of the unit with this full name (`ambient.def_city`), for the defaults of [`Context`].
    pub fn sound_by_name(&self, name: &str) -> Option<u32> {
        self.sound.iter().position(|u| u.name == name).map(|i| i as u32)
    }

    pub fn reverb_by_name(&self, name: &str) -> Option<u32> {
        self.reverb.iter().position(|u| u.name == name).map(|i| i as u32)
    }
}

/// A Sound item as the map file stores it (MS-1), before the unit lookup.
#[derive(Clone, Copy, Debug)]
pub struct RawItem {
    pub flags: u32,
    pub sound_token: u64,
    pub reverb_token: u64,
    /// Width, then height; maps below version 885 have none (the caller passes 100 x 100, MS-1).
    pub area: [f32; 2],
    /// Node position in 1/256 m, and node quaternion (w, x, y, z).
    pub position: [i32; 3],
    pub rotation: [f32; 4],
}

/// MS-1 to MS-4: a loaded item, or `None` when its kind is not a map-sound kind or the sound token has no unit (MS-2:
/// disabled). The reverb token is optional: a failed reverb lookup leaves the item without a reverb unit. A point
/// sound with a missing reverb token is normal (MS-1: only 66 of 11,491 carry one).
pub fn build_item(raw: &RawItem, units: &Units) -> Option<Item> {
    let kind = Kind::from_flags(raw.flags)?;
    // A kind-2 item names a reverb only (397 of 398): it has no sound to look up (MS-1).
    let unit = if kind == Kind::Reverb && raw.sound_token == 0 { None } else { Some(units.sound_id(kind, raw.sound_token)?) };
    let (tx, ox) = split_fixed(raw.position[0]);
    let (tz, oz) = split_fixed(raw.position[2]);
    Some(Item {
        kind,
        pos: Pos { tile: [tx, tz], off: [ox, oz], y: fixed_y(raw.position[1]) },
        yaw: yaw_of(raw.rotation[0], raw.rotation[2]),
        area: raw.area,
        max_dist: unit.map_or(0.0, |u| units.sound[u as usize].max_dist),
        unit: unit.unwrap_or(u32::MAX),
        reverb: units.reverb_id(raw.reverb_token),
        alive: true,
    })
}


// ---- Playing (MS-7 to MS-11 on a live audio handle) ----

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::fev_play::EventInstance;
use crate::mixer::{Handle, Spatial, VoiceParams};

/// One event template: a bank file and an event path, as `sound_path` names them (MS-5).
type EventKey = (String, String);

enum Slot {
    /// Asked of the loader thread, not back yet.
    Loading,
    Ready(Box<EventInstance>),
    /// The bank, the event or its samples are not in the install: the items of the unit stay silent (MS-6 `alive` off).
    Failed,
}

/// One playing instance: an ambient unit, a point sound item or a one-shot.
struct Playing {
    inst: EventInstance,
    vol: f32,
    target: f32,
    /// The voices were stopped (volume and target both 0): the next target above 0 restarts the event.
    idle: bool,
}

/// What the player did on one frame, for the tests and the status line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub ambients: usize,
    pub points: usize,
    pub one_shots: usize,
    pub reselected: bool,
}

/// Plays the map's ambient areas, point sounds and the one-shot layer, and keeps the reverb numbers (MS-6..MS-11).
///
/// Banks are read and decoded on a loader thread; the main thread only starts, moves and stops voices. Items with no
/// loaded event are treated as not alive (MS-6), so they take no weight until the event is there.
///
/// Open rules, kept as stated inputs: which sectors' items are active (MS-RUN-1: the caller passes the items it
/// loaded), the city and no-precipitation tests (MS-RUN-2: `Context`), the one-shot's position (MS-RUN-3: it plays
/// from the listener) and the reverb DSP (out of scope, spec 10 header: the numbers are tracked in [`MapPlayer::reverb`]
/// and not applied to the mixer).
pub struct MapPlayer {
    units: Arc<Units>,
    items: Vec<Item>,
    ctx: Context,
    slots: HashMap<EventKey, Slot>,
    request: Sender<EventKey>,
    reply: Receiver<(EventKey, Option<EventInstance>)>,
    ambients: HashMap<u32, Playing>,
    points: HashMap<usize, Playing>,
    /// One-shot layer instances with the id and event path the bank caps count them by (VL-8..VL-10).
    oneshots: Vec<(u64, String, EventInstance)>,
    caps: crate::event_cap::EventCaps,
    next_shot: u64,
    layer: OneShotLayer,
    /// The listener the last selection ran for (the spec's 1 m gate).
    gate: Option<Pos>,
    selection: Selection,
    reverb: ReverbState,
    last_minute: Option<u32>,
    daytime: f32,
}

impl MapPlayer {
    /// `read` reads one archive file by path (the bank, and its `.guids` file next to it). `default_reverb` is the
    /// unit the plain default names (`reverb.default`); `None` leaves the 13 numbers at 0 until a unit applies.
    pub fn new(units: Units, items: Vec<Item>, ctx: Context, read: impl Fn(&str) -> Option<Vec<u8>> + Send + 'static) -> MapPlayer {
        let (request, wanted) = channel::<EventKey>();
        let (back, reply) = channel();
        let spawned = std::thread::Builder::new().name("map-sound-load".into()).spawn(move || {
            // One decoded bank at a time; a request for an event of the same bank re-reads it (banks are small next to a frame budget on this thread).
            while let Ok(key) = wanted.recv() {
                let inst = read(&key.0).and_then(|bytes| {
                    let guids = String::from_utf8_lossy(&read(&format!("{}.guids", key.0))?).into_owned();
                    crate::fev_play::load_event(&bytes, &guids, &key.1).ok().map(|(_, i)| i)
                });
                if back.send((key, inst)).is_err() {
                    break;
                }
            }
        });
        if let Err(e) = spawned {
            eprintln!("map sound: no loader thread ({e}); map sounds stay silent");
        }
        let start = units.reverb_by_name("reverb.default").map_or([0.0; 13], |i| units.reverb[i as usize].params);
        MapPlayer {
            units: Arc::new(units),
            items,
            ctx,
            slots: HashMap::new(),
            request,
            reply,
            ambients: HashMap::new(),
            points: HashMap::new(),
            oneshots: Vec::new(),
            caps: Default::default(),
            next_shot: 0,
            layer: OneShotLayer::default(),
            gate: None,
            selection: Selection::default(),
            reverb: ReverbState::new(start),
            last_minute: None,
            daytime: 0.0,
        }
    }

    /// The camera-area answers (MS-RUN-2, open): the caller sets them when it can tell.
    pub fn set_context(&mut self, ctx: Context) {
        self.ctx = ctx;
        self.gate = None;
    }

    /// The reverb numbers now (MS-8). Not applied to the mixer.
    pub fn reverb(&self) -> &ReverbParams {
        &self.reverb.current
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Replaces the item list (sectors loaded or dropped): point instances stop, ambients keep fading.
    pub fn set_items(&mut self, items: Vec<Item>) {
        self.items = items;
        self.gate = None;
        for p in self.points.values_mut() {
            p.target = 0.0;
        }
    }

    fn want(&mut self, key: &EventKey) {
        if !self.slots.contains_key(key) {
            self.slots.insert(key.clone(), Slot::Loading);
            if self.request.send(key.clone()).is_err() {
                self.slots.insert(key.clone(), Slot::Failed);
            }
        }
    }

    fn collect(&mut self) {
        while let Ok((key, inst)) = self.reply.try_recv() {
            self.slots.insert(key, inst.map_or(Slot::Failed, |i| Slot::Ready(Box::new(i))));
        }
    }

    /// Sets `alive` of every item from the unit's slot: an item whose event failed to load takes no weight (MS-6).
    fn refresh_alive(&mut self) {
        for it in &mut self.items {
            if it.unit == u32::MAX {
                continue;
            }
            let failed = self.units.sound[it.unit as usize].event.as_ref().is_some_and(|k| matches!(self.slots.get(k), Some(Slot::Failed))) || self.units.sound[it.unit as usize].event.is_none();
            it.alive = !failed;
        }
    }

    /// One frame. `listener` is the camera as a map position (MS-3); `minute_of_day` drives `daytime` (MS-11).
    /// `audio` is the live handle of the session.
    pub fn frame(&mut self, audio: &mut Handle, listener: Pos, minute_of_day: u32, dt: f32) -> Frame {
        self.collect();
        let mut out = Frame::default();
        // MS-7: the pass runs when the listener moved 1 m (or the items changed); between, the targets stand.
        let moved = self.gate.is_none_or(|g| {
            let dx = (g.tile[0] - listener.tile[0]) as f32 * 512.0 + g.off[0] - listener.off[0];
            let dz = (g.tile[1] - listener.tile[1]) as f32 * 512.0 + g.off[1] - listener.off[1];
            dx * dx + dz * dz + (g.y - listener.y).powi(2) >= 1.0
        });
        if moved {
            self.refresh_alive();
            self.selection = select(&self.items, &listener, &self.ctx);
            self.gate = Some(listener);
            out.reselected = true;
            let mut keys: Vec<EventKey> = Vec::new();
            for &(u, _) in &self.selection.ambients {
                keys.extend(self.units.sound[u as usize].event.clone());
            }
            for (i, on) in self.selection.point_on.iter().enumerate() {
                if *on > 0.0 && self.items[i].unit != u32::MAX {
                    keys.extend(self.units.sound[self.items[i].unit as usize].event.clone());
                }
            }
            if let Some(&(u, _)) = self.selection.ambients.first() {
                keys.extend(self.units.sound[u as usize].sfx.clone());
            }
            for k in keys {
                self.want(&k);
            }
            // Reverb numbers: MS-8 targets.
            let unit = match self.selection.reverb {
                ReverbChoice::Plain => self.units.reverb_by_name("reverb.default"),
                ReverbChoice::NoPrecip => self.units.reverb_by_name("reverb.noweather"),
                ReverbChoice::Unit(id) => Some(id),
            };
            if let Some(id) = unit {
                self.reverb.set_target(self.units.reverb[id as usize].params);
            }
        }
        self.reverb.step(dt);
        // MS-11.
        if let Some(h) = daytime_hours(minute_of_day, self.last_minute) {
            self.last_minute = Some(minute_of_day);
            self.daytime = h;
        }
        // Ambient targets: the selected units get their weight, every other playing one goes to 0.
        for p in self.ambients.values_mut() {
            p.target = 0.0;
        }
        for &(u, w) in &self.selection.ambients.clone() {
            let Some(key) = self.units.sound[u as usize].event.clone() else { continue };
            if let Some(Slot::Ready(t)) = self.slots.get(&key) {
                let p = self.ambients.entry(u).or_insert_with(|| Playing { inst: (**t).clone(), vol: 0.0, target: 0.0, idle: true });
                p.target = w;
            }
        }
        let daytime = self.daytime;
        let center = |gain: f32, vol: f32, pitch: f32| VoiceParams { gain: gain * vol, pitch, ..VoiceParams::default() };
        self.ambients.retain(|_, p| {
            p.vol = fade(p.vol, p.target, dt);
            if p.vol <= 0.0 && p.target <= 0.0 {
                if !p.idle {
                    p.inst.stop(audio, 0.05);
                    p.idle = true;
                }
                return true;
            }
            if p.idle || p.inst.finished() {
                p.inst.restart();
                p.idle = false;
            }
            p.inst.set_parameter("daytime", daytime);
            p.inst.advance(dt);
            let vol = p.vol;
            p.inst.apply(audio, &|g, pitch| center(g, vol, pitch));
            true
        });
        out.ambients = self.ambients.values().filter(|p| !p.idle).count();
        // Point sounds: 1 inside M, else 0, with the same fade (MS-7 step 1, MS-9); 3D at the item.
        for (i, on) in self.selection.point_on.clone().into_iter().enumerate() {
            if self.items.get(i).is_none_or(|it| it.unit == u32::MAX) {
                continue;
            }
            let u = self.items[i].unit;
            let Some(key) = self.units.sound[u as usize].event.clone() else { continue };
            if let Some(Slot::Ready(t)) = self.slots.get(&key) {
                if on > 0.0 || self.points.contains_key(&i) {
                    let p = self.points.entry(i).or_insert_with(|| Playing { inst: (**t).clone(), vol: 0.0, target: 0.0, idle: true });
                    p.target = on;
                }
            }
        }
        let items = &self.items;
        let units = &self.units;
        self.points.retain(|&i, p| {
            let Some(it) = items.get(i) else {
                p.inst.stop(audio, 0.05);
                return false;
            };
            p.vol = fade(p.vol, p.target, dt);
            if p.vol <= 0.0 && p.target <= 0.0 {
                p.inst.stop(audio, 0.05);
                return false;
            }
            if p.idle || p.inst.finished() {
                p.inst.restart();
                p.idle = false;
            }
            p.inst.advance(dt);
            let at = [
                f64::from(it.pos.tile[0]) * 512.0 + f64::from(it.pos.off[0]),
                f64::from(it.pos.y),
                f64::from(it.pos.tile[1]) * 512.0 + f64::from(it.pos.off[1]),
            ];
            let (vol, max) = (p.vol, units.sound[it.unit as usize].max_dist);
            let min = p.inst.min_distance.max(1.0);
            p.inst.apply(audio, &|g, pitch| VoiceParams {
                gain: g * vol,
                pitch,
                spatial: Some(Spatial { position: at, min_distance: min, max_distance: max, ..Spatial::default() }),
                ..VoiceParams::default()
            });
            true
        });
        out.points = self.points.len();
        // MS-10: the one-shot layer follows the first (largest) ambient entry.
        self.oneshots.retain(|(id, path, o)| {
            let done = o.finished();
            if done {
                self.caps.finished(path, *id);
            }
            !done
        });
        let first = self.selection.ambients.first().map(|e| e.0);
        let sfx = first.and_then(|u| self.units.sound[u as usize].sfx.clone().map(|k| (k, self.units.sound[u as usize].sfx_count)));
        let want = self.layer.update(dt, sfx.is_some(), sfx.as_ref().map_or(0, |s| s.1), self.oneshots.len() as u32);
        if want && let Some((k, _)) = sfx && let Some(Slot::Ready(t)) = self.slots.get(&k) {
            let mut o = (**t).clone();
            o.restart();
            // sound-complete VL-8..VL-10: the event's cap and steal mode. The layer plays from the listener (MS-RUN-3), so
            // every instance has the same distance and the unit volume: a capped event steals its oldest (ties go to the oldest).
            let (id, outcome) = admit_shot(&mut self.caps, &mut self.next_shot, &k.1);
            match outcome {
                crate::event_cap::CapOutcome::Start => self.oneshots.push((id, k.1.clone(), o)),
                crate::event_cap::CapOutcome::StopOne(old) => {
                    if let Some(i) = self.oneshots.iter().position(|s| s.0 == old) {
                        let (_, _, mut gone) = self.oneshots.remove(i);
                        gone.stop(audio, 0.05);
                    }
                    self.oneshots.push((id, k.1.clone(), o));
                }
                crate::event_cap::CapOutcome::Refuse => {}
            }
        }
        for (_, _, o) in &mut self.oneshots {
            o.advance(dt);
            // MS-RUN-3 (position not read): plays from the listener.
            o.apply(audio, &|g, pitch| VoiceParams { gain: g, pitch, ..VoiceParams::default() });
        }
        out.one_shots = self.oneshots.len();
        out
    }
}

/// sound-complete VL-8..VL-10: registers one start of the one-shot layer's event `path` against its cap. The layer plays from
/// the listener (MS-RUN-3), so every instance has distance 0 and the unit volume: a capped event steals its oldest.
fn admit_shot(caps: &mut crate::event_cap::EventCaps, next: &mut u64, path: &str) -> (u64, crate::event_cap::CapOutcome) {
    let id = *next;
    *next += 1;
    (id, caps.start(path, crate::event_cap::Instance { id, volume: 1.0, distance: 0.0 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // sound-complete VL-8, VL-9, VL-10: the layer's start path stops the oldest running instance of a capped event (`weather/thunder`, 5, oldest) and leaves an uncapped one alone.
    #[test]
    fn vl8_cap_stops_the_oldest_one_shot_on_the_sixth_start() {
        use crate::event_cap::CapOutcome::{Start, StopOne};
        let (mut caps, mut next) = (crate::event_cap::EventCaps::default(), 0);
        for want in 0..5 {
            assert_eq!(admit_shot(&mut caps, &mut next, "event:/weather/thunder"), (want, Start));
        }
        assert_eq!(admit_shot(&mut caps, &mut next, "event:/weather/thunder"), (5, StopOne(0)));
        assert_eq!(caps.count("event:/weather/thunder"), 5);
        for _ in 0..9 {
            assert_eq!(admit_shot(&mut caps, &mut next, "event:/ambience/uncapped_example").1, Start);
        }
    }

    fn item(kind: Kind, area: [f32; 2], m: f32, yaw_deg: f32, unit: u32) -> Item {
        Item { kind, pos: Pos::default(), yaw: yaw_deg.to_radians(), area, max_dist: m, unit, reverb: None, alive: true }
    }
    fn at(x: f32, y: f32, z: f32) -> Pos {
        Pos { tile: [0, 0], off: [x, z], y }
    }
    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

// sound-complete 10, 10.1, MS-1: item kinds and the fixed-point area.
    #[test]
    fn kinds_and_fixed_point() {
        assert_eq!(Kind::from_flags(0x21), Some(Kind::Ambient));
        assert_eq!(Kind::from_flags(3), None);
        assert_eq!(split_fixed((3 << 17) | (256 * 10)), (3, 10.0));
        assert_eq!(fixed_y(256 * 34), 34.0);
    }

    // MS-6 worked rows: plain_norm 685.0781 x 523.7698, M 100.
// sound-complete 10.2, 10.6, MS-6: per-item weights against the mapsnd-weights and mapsnd-worked oracle tables.
    #[test]
    fn ms6_plain_norm() {
        let it = item(Kind::Ambient, [685.0781, 523.7698], 100.0, 0.0, 1);
        assert_eq!(weights(&it, &at(0.0, 0.0, 0.0)).0, 1.0);
        assert!(near(weights(&it, &at(400.0, 0.0, 0.0)).0, 0.4254));
        assert_eq!(weights(&it, &at(460.0, 0.0, 0.0)).0, 0.0);
        assert!(near(weights(&it, &at(0.0, 0.0, 280.0)).0, 0.8188));
        assert!(near(weights(&it, &at(0.0, 0.0, -361.0)).0, 0.0088));
    }

// sound-complete 10.2, 10.6, MS-6: yaw, tile wrap and a dead instance.
    #[test]
    fn ms6_yaw_30_and_tile_wrap_and_dead() {
        let mut it = item(Kind::Ambient, [100.0, 60.0], 100.0, 30.0, 1);
        assert!(near(weights(&it, &at(55.0, 0.0, 20.0)).0, 0.8518));
        it.yaw = 0.0;
        it.area = [100.0, 100.0];
        let wrapped = Pos { tile: [1, 0], off: [-450.0, 0.0], y: 0.0 };
        assert!(near(weights(&it, &wrapped).0, 0.88));
        it.alive = false;
        assert_eq!(weights(&it, &at(0.0, 0.0, 0.0)).0, 0.0);
    }

// sound-complete 10.2, 10.6, MS-6: point sounds and the ceiling.
    #[test]
    fn ms6_point_and_ceiling() {
        let mut p = item(Kind::Point, [100.0, 100.0], 105.0, 0.0, 2);
        p.reverb = Some(ReverbRef { id: 7, ceiling: false });
        assert_eq!(weights(&p, &at(104.9, 0.0, 0.0)), (0.0, 0.3));
        assert_eq!(weights(&p, &at(105.0, 0.0, 0.0)), (0.0, 0.3));
        assert_eq!(weights(&p, &at(105.1, 0.0, 0.0)), (0.0, 0.0));
        let mut z = item(Kind::Reverb, [166.141, 262.817], 50.0, 29.4, 3);
        z.pos.y = 34.73;
        z.reverb = Some(ReverbRef { id: 9, ceiling: true });
        assert_eq!(weights(&z, &at(0.0, 34.0, 0.0)), (0.0, 1.0));
        assert_eq!(weights(&z, &at(60.0, 40.0, 0.0)), (0.0, 0.0));
        let mut a = item(Kind::Ambient, [100.0, 100.0], 100.0, 0.0, 1);
        a.reverb = Some(ReverbRef { id: 9, ceiling: true });
        a.pos.y = 10.0;
        assert_eq!(weights(&a, &at(0.0, 5.0, 0.0)), (1.0, 0.6));
        assert_eq!(weights(&a, &at(0.0, 15.0, 0.0)), (1.0, 0.0));
    }

    const CTX: Context = Context { in_city: false, in_no_precip: false, default_city: 100, default_country: 101 };

    // MS-7: A 0.4254 leaves 0.5746 to the default, which sorts first (larger weight).
// sound-complete 10, 10.3, MS-7, SC-29, 6: the ambients sum to volume 1.00.
    #[test]
    fn ms7_default_fills_to_one() {
        let a = item(Kind::Ambient, [685.0781, 523.7698], 100.0, 0.0, 1);
        let sel = select(&[a], &at(400.0, 0.0, 0.0), &CTX);
        assert_eq!(sel.ambients.len(), 2);
        assert_eq!((sel.ambients[0].0, sel.ambients[1].0), (101, 1));
        assert!(near(sel.ambients[0].1, 0.5746) && near(sel.ambients[1].1, 0.4254));
        let city = select(&[a], &at(400.0, 0.0, 0.0), &Context { in_city: true, ..CTX });
        assert_eq!(city.ambients[0].0, 100);
    }

// sound-complete 10.3, MS-7: overlapping items halve; the top three are kept.
    #[test]
    fn ms7_two_overlapping_halve_and_cap_three() {
        let a = item(Kind::Ambient, [100.0, 100.0], 100.0, 0.0, 1);
        let b = item(Kind::Ambient, [100.0, 100.0], 100.0, 0.0, 2);
        let sel = select(&[a, b], &at(0.0, 0.0, 0.0), &CTX);
        assert_eq!(sel.ambients, vec![(1, 0.5), (2, 0.5)]);
        // Same unit adds; four units keep three, ties go after.
        let c = item(Kind::Ambient, [100.0, 100.0], 100.0, 0.0, 3);
        let d = item(Kind::Ambient, [100.0, 100.0], 100.0, 0.0, 4);
        let sel = select(&[a, b, c, d], &at(0.0, 0.0, 0.0), &CTX);
        assert_eq!(sel.ambients.iter().map(|e| e.0).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert!(near(sel.ambients[0].1, 1.0 / 3.0));
        let twice = select(&[a, a, b], &at(0.0, 0.0, 0.0), &CTX);
        assert!(near(twice.ambients[0].1, 2.0 / 3.0));
    }

// sound-complete 10.4, 10.6, MS-8: reverb choice (mapsnd-reverb oracle).
    #[test]
    fn ms8_choice() {
        let mut area = item(Kind::Reverb, [100.0, 100.0], 50.0, 0.0, 0);
        area.reverb = Some(ReverbRef { id: 5, ceiling: false });
        let mut amb = item(Kind::Ambient, [100.0, 100.0], 100.0, 0.0, 1);
        amb.reverb = Some(ReverbRef { id: 6, ceiling: false });
        let l = at(0.0, 0.0, 0.0);
        assert_eq!(select(&[amb, area], &l, &CTX).reverb, ReverbChoice::Unit(5));
        assert_eq!(select(&[amb], &l, &CTX).reverb, ReverbChoice::Unit(6));
        let np = Context { in_no_precip: true, ..CTX };
        assert_eq!(select(&[amb], &l, &np).reverb, ReverbChoice::NoPrecip);
        assert_eq!(select(&[], &l, &CTX).reverb, ReverbChoice::Plain);
    }

    // Oracle row default -> city_small (mapsnd-reverb): rates and the 0.7 s arrival.
// sound-complete 10.4, 10.6, MS-8: reverb clamps, per-number rates and the transition.
    #[test]
    fn ms8_rates_and_transition() {
        let start = [1500.0, 20.0, 40.0, 5000.0, 50.0, 100.0, 100.0, 250.0, 0.0, 20000.0, 50.0, -60.0, 0.0];
        let to = [1500.0, 42.0, 67.0, 5000.0, 65.0, 50.0, 100.0, 250.0, 0.0, 7000.0, 60.0, -25.0, 0.0];
        let mut s = ReverbState::new(start);
        s.set_target(to);
        assert!(near(s.rate[1], 31.428572) && near(s.rate[9], 18571.43) && near(s.rate[11], 50.0));
        s.step(0.35);
        assert!(near(s.current[11], -42.5));
        s.step(0.35);
        assert_eq!(s.current, to);
        s.step(0.1);
        assert_eq!(s.current, to);
        // Clamps.
        let c = clamp_reverb([5.0, 400.0, -1.0, 5.0, 500.0, 0.0, 0.0, 5000.0, -50.0, 99999.0, 0.0, 30.0, -99.0]);
        assert_eq!(c, [100.0, 300.0, 0.0, 20.0, 100.0, 0.0, 0.0, 1000.0, -36.0, 20000.0, 0.0, 20.0, -80.0]);
    }

    // MS-12: point distance is 3D, inclusive at M.
// sound-complete 10.9, MS-12: 3D squared distance, inclusive.
    #[test]
    fn ms12_point_distance_is_3d() {
        let mut p = item(Kind::Point, [0.0, 0.0], 5.0, 0.0, 2);
        p.reverb = Some(ReverbRef { id: 7, ceiling: false });
        assert_eq!(weights(&p, &at(3.0, 0.0, 4.0)).1, 0.3); // 5 m, flat, inclusive
        assert_eq!(weights(&p, &at(4.0, 4.0, 0.0)).1, 0.0); // 4 m across and 4 m up: 5.66 m
        assert_eq!(weights(&p, &at(0.0, 3.0, 4.0)).1, 0.3); // 3 m up and 4 m across: exactly M
    }

    // MS-13: the one-shot timer starts at 0, no random phase; the first start is the second update.
// sound-complete 10.9, MS-13: the one-shot timer starts at zero.
    #[test]
    fn ms13_one_shot_timer_starts_at_zero() {
        let mut l = OneShotLayer::default();
        assert_eq!(l.timer, 0.0);
        assert!(!l.update(0.016, true, 4, 0));
        assert!(l.timer < 0.0);
        assert!(l.update(0.016, true, 4, 0));
    }

// sound-complete 10.5, MS-9, MS-10, MS-11: fades, the one-shot layer and the game clock written as hours (SC-29 daytime).
    #[test]
    fn ms9_ms10_ms11() {
        assert_eq!(fade(0.0, 1.0, 0.1), 0.1);
        assert_eq!(fade(0.0, 1.0, 5.0), 0.2);
        assert_eq!(fade(0.1, 0.0, 1.0), 0.0);
        let mut l = OneShotLayer::default();
        assert!(!l.update(0.016, true, 4, 0)); // timer 0 is not below 0 yet
        assert!(l.update(0.016, true, 4, 0));
        assert_eq!(l.timer, 1.0);
        assert!(!l.update(0.5, true, 4, 1));
        assert!(!l.update(0.6, true, 4, 1));
        assert!(!l.update(0.1, true, 4, 4)); // full
        let mut m = OneShotLayer { timer: -1.0 };
        assert!(!m.update(0.1, false, 4, 0));
        assert!(!m.update(0.1, true, 0, 0));
        assert_eq!(daytime_hours(90, None), Some(1.5));
        assert_eq!(daytime_hours(90, Some(90)), None);
    }

    fn units() -> Units {
        let su = |name: &str, token: u64, max_dist: f32| SoundUnit { token, name: name.into(), event: None, sfx: None, sfx_count: 0, max_dist };
        Units {
            sound: vec![su("sound.village", 7, 100.0), su("ambient.plain_norm", 7, 150.0), su("ambient.def_city", 9, 150.0)],
            reverb: vec![ReverbUnit { token: 5, name: "reverb.tunel_big".into(), params: [0.0; 13], ceiling: true }],
        }
    }

// sound-complete MS-2: the token is looked up by the kind prefix.
    #[test]
    fn ms2_lookup_uses_the_kind_prefix() {
        let u = units();
        // Same token 7 in two lists: kind 1 takes the ambient.* unit, kind 0 the sound.* one.
        assert_eq!(u.sound_id(Kind::Ambient, 7), Some(1));
        assert_eq!(u.sound_id(Kind::Point, 7), Some(0));
        assert_eq!(u.sound_id(Kind::Reverb, 7), Some(0));
        assert_eq!(u.sound_id(Kind::Point, 8), None);
        assert_eq!(u.reverb_id(5), Some(ReverbRef { id: 0, ceiling: true }));
        assert_eq!(u.sound_by_name("ambient.def_city"), Some(2));
    }

    #[test]
    fn ms5_sound_path_splits_bank_and_event() {
        assert_eq!(
            split_sound_path("/sound/world/ambients/city.bank#ambient/city/entertainment"),
            Some(("sound/world/ambients/city.bank".into(), "event:/ambient/city/entertainment".into()))
        );
        assert_eq!(split_sound_path("nothing"), None);
    }

// sound-complete MS-1, MS-2, MS-4: item building (sound token, unit lookup, node yaw).
    #[test]
    fn ms1_to_4_item_building() {
        let u = units();
        // Stock row: pos Fixed(454377), 0, Fixed(625068), yaw 0, ambient plain_norm.
        let raw = RawItem { flags: 1, sound_token: 7, reverb_token: 5, area: [685.0, 523.0], position: [454377, 0, 625068], rotation: [1.0, 0.0, 0.0, 0.0] };
        let it = build_item(&raw, &u).unwrap();
        assert_eq!(it.kind, Kind::Ambient);
        assert_eq!((it.unit, it.max_dist), (1, 150.0));
        assert_eq!(it.pos.tile, [3, 4]);
        assert!((it.pos.off[0] - (454377 - 3 * 131072) as f32 / 256.0).abs() < 1e-3);
        assert_eq!(it.reverb.map(|r| r.id), Some(0));
        // Unknown sound token: disabled. Kind 3: not a map sound.
        assert!(build_item(&RawItem { sound_token: 99, ..raw }, &u).is_none());
        assert!(build_item(&RawItem { flags: 3, ..raw }, &u).is_none());
        // A reverb area with no sound token loads with no unit.
        let rv = build_item(&RawItem { flags: 2, sound_token: 0, ..raw }, &u).unwrap();
        assert_eq!((rv.kind, rv.unit), (Kind::Reverb, u32::MAX));
    }
}
