//! Traffic lights: where the heads stand, which lens is which, and what each
//! one shows at a given time.
//!
//! What the data gives (SCS modding wiki, "Documentation/Engine/Units" and the
//! prefab descriptor page; the comments inside `def/world/semaphore_profile*.sii`
//! of the player's install):
//! - a prefab descriptor (`.ppd`) has a table of signal slots: position,
//!   rotation, an `id`, four intervals, a cycle delay and a default profile;
//! - a navigation curve of the prefab names the `id` of the signal that guards it
//!   (`wts_nav::Edge::semaphore`);
//! - a semaphore profile (`tr_semaphore_profile`) lists, per `id`: the model
//!   that stands there (`model[]`, empty for a signal with no head), its
//!   `type[]`, its `interval[]` "green > yellow > red > yellow" in seconds
//!   (the file's own comment) and its `cycle[]` delay. A profile inherits what
//!   it does not list. The map item's profile wins over the slot's default
//!   (same rule as `wts-world`'s placement of the head models).
//!
//! What is ours and has no stock measurement (see `docs/traffic.md`):
//! - the phase at time `t` is `(t + cycle) mod (sum of the intervals)`. The
//!   sign was chosen because it is the one under which the stock T-junction
//!   profile (`base_left3`) never shows green to crossing directions; the
//!   opposite sign overlaps them for 10 s;
//! - profile timing is used before the descriptor's own numbers;
//! - (stock, spec `world-content-2.md` 11) a light is created when its sector loads and ticks from there in 0.1 s steps; see `ticking_time`;
//! - which lens is red: the head models carry no usable names for their
//!   lenses, so a column of three lenses is read top to bottom as red, yellow,
//!   green.

use std::collections::HashMap;

use anyhow::Result;
use glam::{DQuat, DVec3, Vec3};
use wts_formats::defs::WorldDefs;
use wts_formats::map::ItemData;
use wts_formats::map::kdop::node_position;
use wts_formats::material::Material;
use wts_formats::model::Model;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_world::map::{self, MapIndex};

/// What a signal shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lamp {
    Red,
    Yellow,
    Green,
    /// The fourth interval (red with yellow before green; 0 s in every ATS profile).
    RedYellow,
}

impl Lamp {
    /// Whether the lens of colour `lens` (never `RedYellow`) is lit.
    pub fn lights(self, lens: Lamp) -> bool {
        self == lens || (self == Lamp::RedYellow && lens != Lamp::Green)
    }
}

/// One signal's timing.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Program {
    /// Seconds of green, yellow, red, red-yellow.
    pub intervals: [f32; 4],
    /// The cycle delay.
    pub offset: f32,
}

impl Program {
    pub fn total(&self) -> f32 {
        wts_world::items::item_rules_more::signal_cycle(self.intervals.map(f64::from)) as f32
    }

    pub fn lamp(&self, t: f64) -> Lamp {
        let total = f64::from(self.total());
        if total <= 0.0 {
            return Lamp::Green;
        }
        let p = (t + f64::from(self.offset)).rem_euclid(total) as f32;
        let [g, y, r, _] = self.intervals;
        if p < g {
            Lamp::Green
        } else if p < g + y {
            Lamp::Yellow
        } else if p < g + y + r {
            Lamp::Red
        } else {
            Lamp::RedYellow
        }
    }

    /// Whether AI traffic must stop for the light (spec `traffic.md` 11): yellow,
    /// red and red-yellow block like red, except red-yellow with under 1 s
    /// left, so AI pulls away 1 s before green. There is no "can I stop" test
    /// for yellow: the vehicle brakes for the stop point like for a standing leader.
    pub fn blocks(&self, t: f64) -> bool {
        let total = f64::from(self.total());
        if total <= 0.0 {
            return false;
        }
        let p = (t + f64::from(self.offset)).rem_euclid(total) as f32;
        let [g, y, r, _] = self.intervals;
        p >= g && !(p >= g + y + r && self.total() - p < 1.0)
    }
}

/// One signal slot of one prefab on the map.
#[derive(Clone, Debug)]
pub struct Signal {
    /// The prefab map item.
    pub item: u64,
    /// Index in the descriptor's signal table.
    pub slot: u8,
    /// The slot's `id`: its index in the profile's lists, and what a lane edge names.
    pub id: u32,
    pub profile: String,
    /// The head model, empty for a signal without one.
    pub model: String,
    pub program: Program,
    pub position: [f64; 3],
    pub first_lens: u32,
    pub lens_count: u32,
    /// Sim time (the clock `SignalSet::lamp` is asked with) when this light was created: at the sector load that
    /// brought it in (spec `world-content-2.md` 11 item 1). A light that left the set and came back is created again.
    pub created: f64,
    /// Created by the first load of a session: its first update waits [`COLD_FIRST_FRAMES`] frames, not [`WARM_FIRST_FRAMES`].
    pub cold: bool,
}

/// Sim frames are 1/60 s (spec 11: "the game's frame step is fixed at 16.67 ms of sim time").
pub const FRAME_S: f64 = 1.0 / 60.0;
/// Every light is advanced by `STEP_S` every `STEP_FRAMES` frames (spec 11 item 4).
pub const STEP_S: f64 = 0.1;
pub const STEP_FRAMES: u32 = 6;
/// Frames before the first update: 137 on a cold load, 6 when the sectors were cached (spec 11 item 5).
pub const COLD_FIRST_FRAMES: u32 = 137;
pub const WARM_FIRST_FRAMES: u32 = 6;

/// Seconds of ticking a light has had `age` sim seconds after its creation: the step taken at creation (0.1 s),
/// nothing until the first update frame, then 0.1 s every 6 frames.
pub fn ticking_time(age: f64, cold: bool) -> f64 {
    let frames = (age.max(0.0) / FRAME_S + 1e-6).floor() as i64;
    let first = i64::from(if cold { COLD_FIRST_FRAMES } else { WARM_FIRST_FRAMES });
    let steps = if frames < first { 0 } else { 1 + (frames - first) / i64::from(STEP_FRAMES) };
    STEP_S * (1 + steps) as f64
}

/// One lens of a head, in the world.
#[derive(Clone, Copy, Debug)]
pub struct Lens {
    pub position: [f64; 3],
    /// Unit vector out of the lens.
    pub normal: [f32; 3],
    pub radius: f32,
    /// `Red`, `Yellow` or `Green`.
    pub lamp: Lamp,
    /// Index into [`SignalSet::signals`].
    pub signal: u32,
}

/// A lens in its head model's frame.
#[derive(Clone, Copy, Debug)]
struct LocalLens {
    center: Vec3,
    normal: Vec3,
    radius: f32,
    lamp: Lamp,
}

/// Every signal within a radius of a spot.
#[derive(Default)]
pub struct SignalSet {
    pub center: [f64; 2],
    pub radius: f64,
    pub signals: Vec<Signal>,
    pub lenses: Vec<Lens>,
    /// Lens groups of head models that are not a column of three (left out).
    pub odd_groups: usize,
    /// Traffic Area items within the radius (spawn density and urban rules).
    pub areas: Vec<crate::areas::Area>,
    lookup: HashMap<(u64, u8), u32>,
}

fn dquat(q: [f32; 4]) -> DQuat {
    DQuat::from_xyzw(f64::from(q[1]), f64::from(q[2]), f64::from(q[3]), f64::from(q[0])).normalize()
}

/// The values of a profile list, without the count line some files put first
/// (`cycle: 20` before `cycle[0]` ..: the reader drops the index, so the count
/// shows up as one more value).
fn list<'a>(unit: &'a Unit, key: &'a str) -> Vec<&'a str> {
    let all: Vec<&str> = unit.all(key).collect();
    match all.first().and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(n) if n + 1 == all.len() => all[1..].to_vec(),
        _ => all,
    }
}

/// The first profile, walking up `inherited`, that lists `key`.
pub(crate) fn inherited_list<'a>(defs: &'a WorldDefs, profile: &str, key: &'a str) -> Vec<&'a str> {
    let mut unit = defs.semaphore_profiles.get(profile);
    for _ in 0..8 {
        let Some(u) = unit else { break };
        let values = list(u, key);
        if !values.is_empty() {
            return values;
        }
        unit = u.get("inherited").and_then(|p| defs.semaphore_profiles.get(p.split_once('.').map_or(p, |(_, s)| s)));
    }
    Vec::new()
}

/// Hue of the red, orange and green lenses: `color[0..3]` of `def/traffic_light_lamp_colors.sii` (linear RGB, spec
/// `world-content-2.md` 3.1), each scaled so its largest channel is 1. The file's values are absolute HDR intensities
/// (red 16, orange 35.8, green 12); how stock maps them to the picture is not in the spec, so only the hue is taken and
/// the brightness stays the renderer's lamp level. None when the file is missing or short.
pub fn lamp_colors(vfs: &Vfs) -> Option<[[f32; 3]; 3]> {
    let units = wts_formats::defs::units(vfs, "def/traffic_light_lamp_colors.sii");
    let u = units.iter().find(|u| u.all("color").next().is_some())?;
    let c: Vec<Vec<f32>> = u.all("color").map(floats).filter(|v| v.len() == 3).collect();
    let hue = |v: &[f32]| {
        let m = v.iter().copied().fold(0.0f32, f32::max);
        (m > 0.0).then(|| [v[0] / m, v[1] / m, v[2] / m])
    };
    Some([hue(c.first()?)?, hue(c.get(1)?)?, hue(c.get(2)?)?])
}

pub(crate) fn floats(text: &str) -> Vec<f32> {
    text.trim().trim_start_matches('(').trim_end_matches(')').split(',').filter_map(|v| v.trim().parse().ok()).collect()
}

/// A profile's timing for slot `id`. One `interval[]` entry serves every id
/// (the stock four-way profile has a single one).
fn profile_program(defs: &WorldDefs, profile: &str, id: u32) -> Option<Program> {
    let intervals = inherited_list(defs, profile, "interval");
    let cycles = inherited_list(defs, profile, "cycle");
    let i = intervals.get(id as usize).or(intervals.last())?;
    let v = floats(i);
    let offset = cycles.get(id as usize).or(cycles.last()).and_then(|c| c.trim().parse().ok()).unwrap_or(0.0);
    (v.len() == 4).then(|| Program { intervals: [v[0], v[1], v[2], v[3]], offset })
}

/// Whether slot `id` of a profile is a road traffic light (with or without a
/// head). Barriers, railroad crossings and the rest are not run here.
fn is_traffic_light(defs: &WorldDefs, profile: &str, id: u32) -> bool {
    let types = inherited_list(defs, profile, "type");
    types.get(id as usize).or(types.last()).is_none_or(|t| t.trim().starts_with("traffic_light"))
}

/// Timing stored in the descriptor's own signal records: 84 bytes each, the
/// four intervals at byte 36 and the cycle delay at byte 52 (SCS modding wiki,
/// prefab descriptor page). Used when the profile gives none.
fn descriptor_programs(ppd: &[u8]) -> Vec<Program> {
    let u = |o: usize| ppd.get(o..o + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let f = |o: usize| f32::from_bits(u(o));
    let (count, at) = (u(0x10) as usize, u(0x3c) as usize);
    (0..count.min(256)).map(|i| at + i * 84).map(|o| Program { intervals: [f(o + 36), f(o + 40), f(o + 44), f(o + 48)], offset: f(o + 52) }).collect()
}

/// The lenses of a head model: the connected pieces of its `lamp` material,
/// grouped into columns and coloured top to bottom.
fn head_lenses(vfs: &Vfs, pmd: &str) -> Result<(Vec<LocalLens>, usize)> {
    let stem = pmd.trim_end_matches(".pmd");
    let model = Model::parse(pmd, &vfs.read(pmd)?, &vfs.read(&format!("{stem}.pmg"))?)?;
    let abs = format!("/{}", pmd.trim_start_matches('/'));
    let lamp: Vec<bool> = model.desc.materials.first().map(|row| row.iter().map(|m| Material::load(vfs, &wts_cook::blob::resolve_material(&abs, m)).is_ok_and(|m| m.effect.contains("lamp"))).collect()).unwrap_or_default();
    let mut discs: Vec<(Vec3, Vec3, f32)> = Vec::new();
    for piece in model.pieces.iter().filter(|p| lamp.get(p.material).copied().unwrap_or(false)) {
        // Connected components by shared vertices and by position (a lens may be split along a UV seam).
        let n = piece.positions.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(p: &mut [usize], mut i: usize) -> usize {
            while p[i] != i {
                p[i] = p[p[i]];
                i = p[i];
            }
            i
        }
        for tri in piece.indices.chunks_exact(3) {
            let a = find(&mut parent, tri[0] as usize);
            for &v in &tri[1..] {
                let b = find(&mut parent, v as usize);
                parent[b] = a;
            }
        }
        let mut seen: HashMap<[i32; 3], usize> = HashMap::new();
        for i in 0..n {
            let key = piece.positions[i].map(|v| (v * 2000.0).round() as i32);
            if let Some(&j) = seen.get(&key) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                parent[a] = b;
            } else {
                seen.insert(key, i);
            }
        }
        let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..n {
            let root = find(&mut parent, i);
            groups.entry(root).or_default().push(i);
        }
        let mut roots: Vec<&Vec<usize>> = groups.values().collect();
        roots.sort_by_key(|g| g[0]);
        for g in roots {
            let center = g.iter().map(|&i| Vec3::from(piece.positions[i])).sum::<Vec3>() / g.len() as f32;
            let normal = g.iter().map(|&i| piece.normals.get(i).copied().map_or(Vec3::ZERO, Vec3::from)).sum::<Vec3>().normalize_or(Vec3::Z);
            let radius = g.iter().map(|&i| (Vec3::from(piece.positions[i]) - center).length()).fold(0.0, f32::max);
            // The lens bulges: the lit disc goes at its foremost point, so no part of the lens pokes through it.
            let bulge = g.iter().map(|&i| (Vec3::from(piece.positions[i]) - center).dot(normal)).fold(0.0, f32::max);
            if radius > 0.02 && radius < 0.4 {
                discs.push((center + normal * bulge, normal, radius));
            }
        }
    }
    // Columns: lenses that share x and z.
    let mut out = Vec::new();
    let mut odd = 0;
    let mut used = vec![false; discs.len()];
    for i in 0..discs.len() {
        if used[i] {
            continue;
        }
        let mut column: Vec<usize> = (i..discs.len()).filter(|&j| !used[j] && (discs[j].0.x - discs[i].0.x).abs() < 0.12 && (discs[j].0.z - discs[i].0.z).abs() < 0.12).collect();
        for &j in &column {
            used[j] = true;
        }
        column.sort_by(|a, b| discs[*b].0.y.total_cmp(&discs[*a].0.y));
        if column.len() != 3 {
            odd += 1;
            continue;
        }
        for (k, lamp) in [Lamp::Red, Lamp::Yellow, Lamp::Green].into_iter().enumerate() {
            let (center, normal, radius) = discs[column[k]];
            out.push(LocalLens { center, normal, radius, lamp });
        }
    }
    Ok((out, odd))
}

impl SignalSet {
    /// Reads the map around `center` and builds every traffic light of the
    /// prefabs that show their signals. Allocates and reads files: run it at
    /// start-up or in a job, never in a frame.
    pub fn build(vfs: &Vfs, defs: &WorldDefs, jobs: &Jobs, map_name: &str, center: [f64; 2], radius: f64) -> Result<SignalSet> {
        wts_trace::zone!("traffic signals build");
        let index = MapIndex::open(vfs, map_name);
        let sectors = index.sectors_in([center[0] - radius, center[1] - radius, center[0] + radius, center[1] + radius]);
        let loaded = map::load(vfs, jobs, map_name, &sectors)?;
        let cities = map::city_states(vfs, &loaded);
        let mut set = SignalSet { center, radius, ..Default::default() };
        set.areas = crate::areas::from_items(&loaded);
        let mut heads: HashMap<String, Vec<LocalLens>> = HashMap::new();
        let mut descs: HashMap<String, Option<(wts_formats::ppd::Descriptor, Vec<Program>)>> = HashMap::new();
        for item in &loaded.items {
            let ItemData::Prefab(p) = &item.data else { continue };
            // Item flag bit 19 shows the signals (SCS modding wiki, prefab item).
            if item.header.flags & (1 << 19) == 0 {
                continue;
            }
            let Some(node) = p.head.node_uids.first().and_then(|u| loaded.node(*u)) else { continue };
            let np = node_position(node);
            if (np[0] - center[0]).hypot(np[2] - center[1]) > radius {
                continue;
            }
            let Some(ppd) = defs.prefabs.get(&p.head.model.to_string()).and_then(|u| u.get("prefab_desc")) else { continue };
            let desc = descs.entry(ppd.to_string()).or_insert_with(|| {
                let bytes = vfs.read(ppd).ok()?;
                Some((wts_formats::ppd::parse(&bytes).ok()?, descriptor_programs(&bytes)))
            });
            let Some((desc, own_programs)) = desc else { continue };
            let Some(origin) = desc.nodes.get(usize::from(p.head.origin_index)) else { continue };
            // The prefab's frame, as `wts-world` places its model.
            let dir = Vec3::from(origin.direction);
            let ppd_yaw = f64::from((-dir.x).atan2(-dir.z));
            let rot = dquat(node.rotation) * DQuat::from_rotation_y(-ppd_yaw);
            let at = DVec3::from(np) - rot * Vec3::from(origin.position).as_dvec3();
            let own = p.semaphore_profile.to_string();
            // The variant is the state of the nearest city (spec `world-content-2.md` 13.1); cities come from the loaded sectors only.
            let state_here = map::nearest_state(&cities, np[0], np[2]).to_string();
            for (slot, s) in desc.semaphores.iter().enumerate().take(127) {
                let base = if own.is_empty() { s.profile.as_str() } else { own.as_str() };
                let resolved = defs.semaphore_variant(base, &state_here);
                let profile = resolved.as_str();
                if !is_traffic_light(defs, profile, s.id) {
                    continue;
                }
                let Some(program) = profile_program(defs, profile, s.id).or_else(|| own_programs.get(slot).copied()) else { continue };
                let position = at + rot * Vec3::from(s.position).as_dvec3();
                let head_rot = rot * dquat(s.rotation);
                let model = defs.semaphore_pmd(profile, s.id, &state_here).unwrap_or("").to_string();
                let first_lens = set.lenses.len() as u32;
                // A model whose file name says `no_lamp` (`dbl_sh_nl`, `single_nl`) has no lamps to light: stock shows those heads dark (a10, left mast arm) [inferred from the name].
                if !model.is_empty() && !model.contains("no_lamp") {
                    let local = heads.entry(model.clone()).or_insert_with(|| match head_lenses(vfs, &model) {
                        Ok((l, odd)) => {
                            set.odd_groups += odd;
                            l
                        }
                        Err(_) => Vec::new(),
                    });
                    let signal = set.signals.len() as u32;
                    set.lenses.extend(local.iter().map(|l| Lens {
                        position: (position + head_rot * l.center.as_dvec3()).to_array(),
                        normal: (head_rot.as_quat() * l.normal).to_array(),
                        radius: l.radius,
                        lamp: l.lamp,
                        signal,
                    }));
                }
                set.lookup.insert((item.header.uid, s.id.min(255) as u8), set.signals.len() as u32);
                set.signals.push(Signal { item: item.header.uid, slot: slot as u8, id: s.id, profile: profile.to_string(), model, program, position: position.to_array(), first_lens, lens_count: set.lenses.len() as u32 - first_lens, created: 0.0, cold: true });
            }
        }
        Ok(set)
    }

    /// The signal that guards a lane edge of prefab item `item`. `id` is the
    /// number the lane names (`wts_nav::Edge::semaphore`): the signal's `id`, not its
    /// place in the descriptor's table (at the Barstow T-junction a lane names 9 in a
    /// table of 8, and every named number is an `id` of the table).
    pub fn find(&self, item: u64, id: i8) -> Option<u32> {
        if id < 0 {
            return None;
        }
        self.lookup.get(&(item, id as u8)).copied()
    }

    /// What signal `signal` shows at sim time `now` (the clock its `created` is on).
    pub fn lamp(&self, signal: u32, now: f64) -> Lamp {
        let s = &self.signals[signal as usize];
        s.program.lamp(ticking_time(now - s.created, s.cold))
    }

    /// What signal `signal` shows after `ticking` seconds of ticking (see [`ticking_time`]).
    /// [`Program::blocks`] for one signal at traffic time `now`, on the same 0.1 s clock as [`Self::lamp`].
    pub fn blocks(&self, signal: u32, now: f64) -> bool {
        let s = &self.signals[signal as usize];
        s.program.blocks(ticking_time(now - s.created, s.cold))
    }

    pub fn lamp_ticking(&self, signal: u32, ticking: f64) -> Lamp {
        self.signals[signal as usize].program.lamp(ticking)
    }

    /// This set read again around a new center at sim time `now`: a light that was in `prev` keeps its creation
    /// time, one that was not is created now (warm: its sectors are cached), one that left is gone, so coming
    /// back resets it (spec `world-content-2.md` 11 item 2).
    pub fn continued(mut self, prev: &SignalSet, now: f64) -> SignalSet {
        for s in &mut self.signals {
            match prev.lookup.get(&(s.item, s.id.min(255) as u8)).map(|&i| &prev.signals[i as usize]) {
                Some(p) => (s.created, s.cold) = (p.created, p.cold),
                None => (s.created, s.cold) = (now, false),
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yellow_and_red_block_and_red_yellow_frees_1_s_early() {
        let p = Program { intervals: [20.0, 4.0, 28.0, 3.0], offset: 0.0 };
        assert!(!p.blocks(10.0), "green");
        assert!(p.blocks(21.0), "yellow blocks like red");
        assert!(p.blocks(40.0), "red");
        assert!(p.blocks(53.5), "red-yellow, 1.5 s left");
        assert!(!p.blocks(54.2), "red-yellow, 0.8 s left");
        let stock = Program { intervals: [20.0, 4.0, 28.0, 0.0], offset: 0.0 };
        assert!(stock.blocks(51.5), "red to the end when red-yellow is 0 s");
    }

    #[test]
    fn phases_follow_the_intervals() {
        let p = Program { intervals: [20.0, 4.0, 44.0, 0.0], offset: 0.0 };
        assert_eq!(p.lamp(0.0), Lamp::Green);
        assert_eq!(p.lamp(19.9), Lamp::Green);
        assert_eq!(p.lamp(21.0), Lamp::Yellow);
        assert_eq!(p.lamp(30.0), Lamp::Red);
        assert_eq!(p.lamp(68.5), Lamp::Green);
    }

    /// The stock T-junction profile: through 36 s, side road 20 s delayed 26 s,
    /// the other through 20 s delayed 52 s. Crossing greens must not overlap.
    #[test]
    fn t_junction_greens_do_not_cross() {
        let through = Program { intervals: [36.0, 4.0, 28.0, 0.0], offset: 0.0 };
        let side = Program { intervals: [20.0, 4.0, 44.0, 0.0], offset: 26.0 };
        let mut side_green = 0;
        for tenth in 0..680 {
            let t = f64::from(tenth) * 0.1;
            let (a, b) = (through.lamp(t), side.lamp(t));
            assert!(!(a != Lamp::Red && b != Lamp::Red), "both open at {t}");
            side_green += u32::from(b == Lamp::Green);
        }
        assert_eq!(side_green, 200);
    }

    #[test]
    fn red_yellow_lights_two_lenses() {
        assert!(Lamp::RedYellow.lights(Lamp::Red) && Lamp::RedYellow.lights(Lamp::Yellow) && !Lamp::RedYellow.lights(Lamp::Green));
        assert!(Lamp::Green.lights(Lamp::Green) && !Lamp::Green.lights(Lamp::Red));
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    /// Spec 11 items 3 to 5: 0.1 s taken at creation, nothing for 137 frames (cold) or 6 (warm), then 0.1 s per 6 frames.
    #[test]
    fn ticking_follows_the_measured_clock() {
        assert!((ticking_time(0.0, true) - 0.1).abs() < 1e-9);
        assert!((ticking_time(136.0 * FRAME_S, true) - 0.1).abs() < 1e-9);
        assert!((ticking_time(137.0 * FRAME_S, true) - 0.2).abs() < 1e-9);
        assert!((ticking_time(142.0 * FRAME_S, true) - 0.2).abs() < 1e-9);
        assert!((ticking_time(143.0 * FRAME_S, true) - 0.3).abs() < 1e-9);
        assert!((ticking_time(5.0 * FRAME_S, false) - 0.1).abs() < 1e-9);
        assert!((ticking_time(6.0 * FRAME_S, false) - 0.2).abs() < 1e-9);
    }

    /// Spec 6 item 6: offset 26 with (20, 4, 44) is red until 42 s of ticking.
    #[test]
    fn base_left3_offsets() {
        let side = Program { intervals: [20.0, 4.0, 44.0, 0.0], offset: 26.0 };
        assert_eq!(side.lamp(ticking_time(0.0, true)), Lamp::Red);
        assert_eq!(side.lamp(41.9), Lamp::Red);
        assert_eq!(side.lamp(42.1), Lamp::Green);
        let far = Program { intervals: [20.0, 4.0, 44.0, 0.0], offset: 52.0 };
        assert_eq!(far.lamp(15.9), Lamp::Red);
        assert_eq!(far.lamp(16.1), Lamp::Green);
    }
}
