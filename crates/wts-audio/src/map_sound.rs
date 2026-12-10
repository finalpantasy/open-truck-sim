//! Map sounds: point sounds, ambient areas and reverb zones (`sound-complete.md` section 10, rules MS-1..MS-11).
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

/// A map position: two 512 m tile numbers and offsets inside the tile, y plain (MS-3).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pos {
    pub tile: [i32; 2],
    /// x and z offsets in meters inside the tile.
    pub off: [f32; 2],
    pub y: f32,
}

/// MS-3: a fixed-point node coordinate (1/256 m) split into a 512 m tile and the offset in meters.
pub fn split_fixed(v: i32) -> (i32, f32) {
    (v >> 17, (v & 0x1FFFF) as f32 / 256.0)
}

/// MS-3: y is the plain fixed-point value / 256, no tile.
pub fn fixed_y(v: i32) -> f32 {
    v as f32 / 256.0
}

/// MS-4: yaw of a node quaternion (w, y component); only yaw matters.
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
/// Point distance is the 3D squared compare against M squared, inclusive (the spec says "distance"; the oracle
/// rows keep the listener at the item's height, so both readings agree there).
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
    /// Starts at 0 (`[inferred]`: the initial value is not stated); falls by dt while >= 0.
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

/// MS-11: the `daytime` global, hours, from the minute of day; `Some` only when it changed.
pub fn daytime_hours(minute_of_day: u32, last: Option<u32>) -> Option<f32> {
    (last != Some(minute_of_day)).then(|| minute_of_day as f32 / 60.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: Kind, area: [f32; 2], m: f32, yaw_deg: f32, unit: u32) -> Item {
        Item { kind, pos: Pos::default(), yaw: yaw_deg.to_radians(), area, max_dist: m, unit, reverb: None, alive: true }
    }
    fn at(x: f32, y: f32, z: f32) -> Pos {
        Pos { tile: [0, 0], off: [x, z], y }
    }
    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn kinds_and_fixed_point() {
        assert_eq!(Kind::from_flags(0x21), Some(Kind::Ambient));
        assert_eq!(Kind::from_flags(3), None);
        assert_eq!(split_fixed((3 << 17) | (256 * 10)), (3, 10.0));
        assert_eq!(fixed_y(256 * 34), 34.0);
    }

    // MS-6 worked rows: plain_norm 685.0781 x 523.7698, M 100.
    #[test]
    fn ms6_plain_norm() {
        let it = item(Kind::Ambient, [685.0781, 523.7698], 100.0, 0.0, 1);
        assert_eq!(weights(&it, &at(0.0, 0.0, 0.0)).0, 1.0);
        assert!(near(weights(&it, &at(400.0, 0.0, 0.0)).0, 0.4254));
        assert_eq!(weights(&it, &at(460.0, 0.0, 0.0)).0, 0.0);
        assert!(near(weights(&it, &at(0.0, 0.0, 280.0)).0, 0.8188));
        assert!(near(weights(&it, &at(0.0, 0.0, -361.0)).0, 0.0088));
    }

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
}
