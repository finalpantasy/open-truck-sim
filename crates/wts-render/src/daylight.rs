//! Time of day: a clock, the sun's path, and the light, fog and sky colours the
//! game's own clear-weather definition gives for each sun height.
//!
//! The numbers are read at run time from the player's install
//! (`def/climate/<climate>/nice.sii`): a list of `sun_profile` units, each for
//! one sun elevation on the rising or the setting side, each holding arrays
//! with one entry per weather variant. Nothing of that file is in this repo.
//! What we know of the layout comes from reading the file itself (it is plain
//! text) and from our behaviour spec of the stock day and night frames, which
//! gives three measured light sets to check the reading against.
//!
//! The sun's path is the stock rule (spec sky-weather-complete.md T1-T7, `wts_world::sun`), the moon's the
//! stock ecliptic rule (spec render-frame.md RA4-M1) and the exposure comes from the stock metering
//! (`meter.rs`): nothing in them is fitted. The clear array entry is drawn uniformly from the climate's
//! clear count, as stock does (`clear_pick`). Not read from the game yet (see docs/day-night.md): the night
//! star points and the sun disc quad, which stay off.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Quat, Vec3};
use wts_formats::defs::units;
use wts_formats::vfs::Vfs;

/// One `sun_profile`: sun elevation (degrees), side (1 rising, -1 setting, 0
/// the lowest and highest points), numeric arrays, and string arrays (e.g.
/// `skybox_texture`, `skycloud_mask_texture`, `stars_texture`), one row per variant.
#[derive(Debug, Clone)]
pub struct Profile {
    pub name: String,
    pub elevation: f32,
    pub direction: i32,
    pub values: HashMap<String, Vec<Vec<f32>>>,
    pub strings: HashMap<String, Vec<Arc<str>>>,
}

impl Profile {
    /// Entry `variant` of array `key` (the last entry when the array is shorter), or zeros.
    pub fn get<const N: usize>(&self, key: &str, variant: usize) -> [f32; N] {
        let mut out = [0.0; N];
        if let Some(row) = self.values.get(key).and_then(|rows| rows.get(variant).or(rows.last())) {
            for (o, v) in out.iter_mut().zip(row) {
                *o = *v;
            }
        }
        out
    }

    /// Entry `variant` of string array `key` (stripped of quotes), or `None` when absent/empty.
    pub fn get_str(&self, key: &str, variant: usize) -> Option<&str> {
        self.strings
            .get(key)
            .and_then(|rows| rows.get(variant).or(rows.last()))
            .map(|s| &**s)
            .filter(|s| !s.is_empty())
    }

    /// [`Profile::get_str`] as a shared copy (no allocation).
    pub fn get_arc(&self, key: &str, variant: usize) -> Option<Arc<str>> {
        self.strings.get(key).and_then(|rows| rows.get(variant).or(rows.last())).filter(|s| !s.is_empty()).cloned()
    }
}

/// A number as the unit format writes it: plain decimal, or `&` and the eight hex digits of the float's bits.
pub(crate) fn number(s: &str) -> Option<f32> {
    let s = s.trim();
    match s.strip_prefix('&') {
        Some(hex) => u32::from_str_radix(hex, 16).ok().map(f32::from_bits),
        None => s.parse().ok(),
    }
}

/// A scalar or a `(a, b, c)` tuple; `None` for text.
pub(crate) fn numbers(s: &str) -> Option<Vec<f32>> {
    let s = s.trim();
    let inner = s.strip_prefix('(').and_then(|r| r.strip_suffix(')')).unwrap_or(s);
    inner.split(',').map(number).collect()
}

/// The clear-weather profiles of one climate, sorted through the day: rising
/// side from the lowest sun up, then the setting side down.
#[derive(Debug, Clone, Default)]
pub struct Climate {
    pub profiles: Vec<Profile>,
    /// Which entry of each array is in use (see [`clear_variant`]).
    pub variant: usize,
    /// The climate's `weights[]` (sky-weather-complete S2); empty counts as 1 for every entry.
    pub weights: Vec<f32>,
    /// The climate's `temperatures[]` offsets, empty unless the profile has a `copy:` (climate-env 11.1: without it the list is not applied).
    pub temperatures: Vec<f32>,
    /// The same climate's `bad.sii` (the other end of the sky mix, spec render-frame.md 9.10 W1); `None` when it is not there.
    pub bad: Option<Box<Climate>>,
    /// The nice-to-bad weight `w` of the sky mix. The stock source of it in a clear session is unread (G12-SKY-W-SRC, reader question in
    /// the render backlog): 0 unless `OTS_SKY_W` names a measured value (0.039 in the stock 23:00 capture).
        /// The climate's `clear_skyboxes_count`.
    pub clear_count: usize,
    pub weight: Option<f32>,
    /// G12-SKY-COLOR / G12-SKY-W-SRC (spec render-frame.md 9.13 KS4): the real time of an evening or night clock set at launch (or a later
    /// set). While it is `Some`, the keyframe side stays rising and `w` ramps with the seconds since it ([`sky_w_ramp`]). Only clock sets
    /// at 20:00 to 24:00 are measured (KS4b); a set at any other hour, and the natural passage into the afternoon, drop it
    /// ([`Climate::note_clock_hours`]) and the old behavior returns: the sun's own side and [`stub_weight`].
    pub evening_set: Option<std::time::Instant>,
    /// Stills only: the age in seconds [`sky_w_ramp`] reads instead of the real time since `evening_set`, so a one-frame shot has the weight
    /// of a stock capture taken that long after the set (`OTS_SKY_AGE`).
    pub sky_age: Option<f32>,
    /// G12-SKY-KF-CHAIN (spec render-frame.md FH): the sky/fog entry of each keyframe of this file, parallel to `profiles`. Empty means one
    /// entry for every keyframe (`variant`, the capture pin and the old behavior); [`Climate::start_chain`] fills it.
    pub kf_entries: Vec<usize>,
    /// The environment's entry-draw generator ([`crate::sky_rng::SkyMt`], spec RA4-ENTRY): one per session, so every later pass (half day,
    /// weather commit) continues the same sequence. `None` until [`Climate::start_chain`].
    pub sky_rng: Option<crate::sky_rng::SkyMt>,
    /// The half of the day (`true` from 12:00) the last pass ran in; a change of half runs the pass again ([`Climate::note_half`]).
    pub half: Option<bool>,
}

/// Spec FJc: the zone term of the time (sky-weather-complete T3) with time zones off, in minutes.
pub const ZONE_TERM_MINUTES: i32 = -60;

/// Spec FJa-FJc: whether the entry pass draws only clear entries below 1 degree of elevation (nice file). The table value of the day
/// bucket must be below 90 degrees; the bucket steps every 1440 game minutes at minute-of-day 780 (zones off) and repeats every 32 days.
pub fn clear_only_flag(game_minute: i64, zone_minutes: i32) -> bool {
    let sum = (zone_minutes as u32).wrapping_add(46800).wrapping_add(game_minute as u32);
    CLEAR_ONLY_TABLE_DEG[((sum % 46080) / 1440) as usize] < 90.0
}

/// Spec FJb: the stock clear-only table, one value per day bucket, in degrees (10000 = off, far above 90).
const CLEAR_ONLY_TABLE_DEG: [f32; 32] = {
    let mut t = [10000.0; 32];
    t[2] = 0.0;
    t[9] = 0.0;
    t[12] = 2.0;
    t[16] = -3.0;
    t[22] = -1.0;
    t[29] = 3.0;
    t[31] = 1.0;
    t
};

/// The random numbers of the entry pass, so a test can pin them. `pick` is the weighted draw for keyframe `kf` (called once per keyframe in
/// list order; `weights` are the S2 integers, `count` the entries the sum covers), `uniform` the fresh value in [0, 1) the stability test
/// compares with.
pub trait SkyRng {
    fn pick(&mut self, kf: usize, weights: &[u32], count: usize) -> Option<usize>;
    fn uniform(&mut self) -> f32;
}

/// Spec render-frame.md FHb: one entry per keyframe, walking the list in order. Each keyframe draws by its weights (times the climate's);
/// a keyframe of the held pair keeps its stored entry; any other takes the draw, unless the previous keyframe's `stability` at its entry
/// beats a fresh uniform, when it takes the previous keyframe's entry (the draw if that entry is not valid here). `clear_only` is the
/// clear-skies count, used only below 1 degree of elevation (nice file, flag on). `stored` grows to one entry per keyframe.
pub fn assign_entries(profiles: &[Profile], stored: &mut Vec<usize>, keep: [Option<usize>; 2], climate_weights: &[f32], clear_only: Option<usize>, rng: &mut dyn SkyRng) {
    stored.resize(profiles.len(), 0);
    for (i, p) in profiles.iter().enumerate() {
        let rows = p.values.get("weight").map_or(&[][..], |r| &r[..]);
        let w: Vec<u32> = rows
            .iter()
            .enumerate()
            .map(|(e, r)| wts_world::weather::sky_weight(r.first().copied().unwrap_or(0.0), climate_weights.get(e).copied().unwrap_or(1.0)))
            .collect();
        let count = clear_only.filter(|_| p.elevation < 1.0).unwrap_or(w.len());
        let fresh = rng.pick(i, &w, count).unwrap_or(stored[i]);
        if keep.contains(&Some(i)) {
            continue;
        }
        stored[i] = fresh;
        if i > 0 {
            let prev = stored[i - 1];
            let stability = profiles[i - 1].get::<1>("stability", prev)[0];
            if stability > 0.0 && stability > rng.uniform() && prev < w.len() {
                stored[i] = prev;
            }
        }
    }
}

/// G12-SKY-W-SRC (spec 9.13 KS4e): the sky-layer weight `w` `age` seconds after the clock set, clamped to 0..1. A least-squares line through
/// the eleven stock rows from +8 s to +379 s (slope 0.002373 per second; the intercept 0.0185 is the stock command-to-frame latency of
/// about 8 s, the rows are offsets from the console command); the +469 s row reads 0.9992, the clamp. Not read by day (KS4e).
pub fn sky_w_ramp(age: f32) -> f32 {
    (0.002373 * age + 0.0185).clamp(0.0, 1.0)
}

/// `OTS_SKY_KF=16:7,17:9` pins single keyframes of the nice file to their own entries (the rest keep `variant`), to reproduce a stock
/// launch whose pair mixed two entries (spec FHa; `vs-stock render` sets it from the entries the stock still logged). Empty without it.
pub fn pinned_keyframes(n: usize, variant: usize) -> Vec<usize> {
    let Ok(spec) = std::env::var("OTS_SKY_KF") else { return Vec::new() };
    parse_pinned_keyframes(&spec, n, variant)
}

fn parse_pinned_keyframes(spec: &str, n: usize, variant: usize) -> Vec<usize> {
    let mut v = vec![variant; n];
    for kv in spec.split(',') {
        if let Some((k, e)) = kv.split_once(':')
            && let (Ok(k), Ok(e)) = (k.trim().parse::<usize>(), e.trim().parse::<usize>())
            && k < n
        {
            v[k] = e;
        }
    }
    v
}

/// The array entry clear weather shows. `def/climate.sii` gives each climate a
/// `clear_skyboxes_count`: the first that many entries of every array are the
/// clear skies (in the file they share one cloud mask and have no cloud shadow),
/// the rest are cloudy. Stock draws one of the clear ones uniformly (spec render-frame.md
/// 9.10 E1): [`clear_pick`] draws it from a seed, `OTS_SKY_SEED=n` sets that seed and
/// `OTS_SKY_VARIANT=n` forces an entry, for measuring. Without a count the old fitted entry stays.
pub fn clear_variant(vfs: &Vfs, climate: &str) -> usize {
    if let Some(n) = std::env::var("OTS_SKY_VARIANT").ok().and_then(|v| v.parse().ok()) {
        return n;
    }
    let count = clear_count(vfs, climate);
    if count == 0 {
        return VARIANT;
    }
    let seed = std::env::var("OTS_SKY_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(CLEAR_SEED);
    clear_pick(count, seed)
}

/// The climate's `clear_skyboxes_count` (0 when it has none).
pub fn clear_count(vfs: &Vfs, climate: &str) -> usize {
    let name = format!("climate.{climate}");
    units(vfs, "def/climate.sii")
        .iter()
        .find(|u| u.kind == "climate_profile" && u.name == name)
        .and_then(|u| u.get("clear_skyboxes_count").and_then(number))
        .map_or(0, |n| n as usize)
}

/// Stock draws the clear entry uniformly (spec render-frame.md 9.10 E1: every clear entry has weight 3 at every keyframe): `raw` is a
/// 32-bit random draw, `count` the climate's `clear_skyboxes_count`.
pub fn clear_pick(count: usize, raw: u32) -> usize {
    let n = count.max(1);
    wts_world::weather::pick_sky_entry(&vec![1; n], n, raw).unwrap_or(0)
}

/// The climate whose keyframe files `climate` uses: itself when it ships `nice.sii`, else the profile's `copy` source (stock: only
/// `default` ships files; hot, arid, arid_hot and desert copy it, spec climate-env.md 11.1). `None` for a name with neither.
pub fn keyframe_source(vfs: &Vfs, climate: &str) -> Option<String> {
    let mut name = climate.to_string();
    for _ in 0..4 {
        if vfs.contains(&format!("def/climate/{name}/nice.sii")) {
            return Some(name);
        }
        let unit = units(vfs, "def/climate.sii").into_iter().find(|u| u.kind == "climate_profile" && u.name == format!("climate.{name}"))?;
        let next = unit.get("copy")?.trim().trim_matches('"').trim_start_matches("climate.").to_string();
        if next.is_empty() {
            return None;
        }
        name = next;
    }
    None
}

/// The seed tests, shots and parity runs use when `OTS_SKY_SEED` and `OTS_SKY_VARIANT` are not set: it draws entry 0 (the entry the
/// still pictures were taken with). The app draws a fresh seed per session (`Climate::draw_clear`), as stock draws per weather period.
pub const CLEAR_SEED: u32 = 0;

impl Climate {
    /// Reads `def/climate/<climate>/nice.sii` and picks its clear-weather entry.
    /// Empty when the file is not there.
    pub fn load(vfs: &Vfs, climate: &str) -> Self {
        // A profile that `copy`s another takes that profile's keyframes (spec climate-env.md 11.1).
        let src = keyframe_source(vfs, climate);
        let src = src.as_deref().unwrap_or(climate);
        let mut c = Self::load_file(vfs, &format!("def/climate/{src}/nice.sii"));
        c.variant = clear_variant(vfs, climate);
        c.kf_entries = pinned_keyframes(c.profiles.len(), c.variant);
        c.clear_count = clear_count(vfs, climate);
        let bad = Self::load_file(vfs, &format!("def/climate/{src}/bad.sii"));
        c.bad = (!bad.profiles.is_empty()).then(|| Box::new(bad));
        c.sky_age = std::env::var("OTS_SKY_AGE").ok().and_then(|v| v.parse::<f32>().ok());
        c.weight = std::env::var("OTS_SKY_W").ok().and_then(|v| v.parse::<f32>().ok()).map(|w| w.clamp(0.0, 1.0));
        let name = format!("climate.{climate}");
        c.weights = units(vfs, "def/climate.sii")
            .iter()
            .find(|u| u.kind == "climate_profile" && u.name == name)
            .map(|u| {
                // An array is written as its length, then its entries.
                let mut v: Vec<f32> = u.attributes.iter().filter(|(k, _)| k.starts_with("weights")).filter_map(|(_, v)| number(v)).collect();
                if !v.is_empty() {
                    v.remove(0);
                }
                v
            })
            .unwrap_or_default();
        c.temperatures = units(vfs, "def/climate.sii")
            .iter()
            .find(|u| u.kind == "climate_profile" && u.name == name)
            .filter(|u| u.get("copy").is_some_and(|v| !v.trim().trim_matches('"').is_empty()))
            .map(|u| {
                // An array is written as its length, then its entries.
                let mut v: Vec<f32> = u.attributes.iter().filter(|(k, _)| k.starts_with("temperatures")).filter_map(|(_, v)| number(v)).collect();
                if !v.is_empty() {
                    v.remove(0);
                }
                v
            })
            .unwrap_or_default();
        c
    }

    /// The air temperature of the weather sample at `hours` (climate-env T3, T4, 11.1, 11.2; truck-physics GA-8 item 1): the keyframe
    /// pair by the sun elevation (radians) and the rising or setting side, the two keyframes' values at their sky entries plus the
    /// profile's offset, mixed by the elevation fraction. `bad_entry` is the sky entry shown by the bad list when the weather is bad (T5), `None` for the nice list. Outside a weather transition only; the
    /// old-to-new mix is open (RUN SW-11).
    pub fn air_temperature(&self, hours: f32, bad_entry: Option<usize>) -> Option<f32> {
        use wts_world::air_temperature as at;
        let list = if bad_entry.is_some() { self.bad.as_deref()? } else { self };
        // N: the sky entries of the nice list; the bad list's offsets start after them (climate-env 11.1).
        let nice_entries = self.profiles.first().map_or(0, |p| p.values.get("temperature").map_or(0, Vec::len));
        let kfs: Vec<at::Keyframe> = list
            .profiles
            .iter()
            .map(|p| {
                let i = bad_entry.unwrap_or_else(|| list.entry_or(p, self.variant));
                let j = if bad_entry.is_some() { nice_entries + i } else { i };
                let offset = self.temperatures.get(j.min(self.temperatures.len().saturating_sub(1))).copied().unwrap_or(0.0);
                let high = p.values.get("high_elevation").and_then(|r| r.first()).and_then(|r| r.first()).copied().unwrap_or(p.elevation);
                at::Keyframe { low: at::elevation_rad(p.elevation), high: at::elevation_rad(high), dir: p.direction, temp: p.get::<1>("temperature", i)[0] + offset }
            })
            .collect();
        let hours = hours.rem_euclid(24.0);
        let s = sun_state(hours);
        at::air_temperature(s.elevation, s.setting, &kfs)
    }

    /// The entry keyframe `p` of this file shows (spec FHa): its own stored entry, or `variant` when no chain has run (a pinned entry).
    pub fn entry_of(&self, p: &Profile) -> usize {
        self.entry_or(p, self.variant)
    }

    /// [`Climate::entry_of`] with `fallback` for a file without a chain (the bad file follows the nice file's pinned entry).
    pub fn entry_or(&self, p: &Profile, fallback: usize) -> usize {
        if self.kf_entries.is_empty() {
            return fallback;
        }
        self.profiles.iter().position(|q| std::ptr::eq(q, p)).and_then(|i| self.kf_entries.get(i)).copied().unwrap_or(fallback)
    }

    /// The indices of the two keyframes of the pair at `elevation` on one side (the held pair the pass keeps, spec FHb).
    fn held_pair(&self, elevation: f32, rising: bool) -> [Option<usize>; 2] {
        let at = |p: &Profile| self.profiles.iter().position(|q| std::ptr::eq(q, p));
        self.around(elevation, rising).map_or([None; 2], |(a, b, _)| [at(a), at(b)])
    }

    /// Spec FHb, FHd: the assignment pass for the nice file, then the bad file, with the pair held at `hours` kept.
    pub fn assign_chain(&mut self, hours: f32, rng: &mut dyn SkyRng) {
        let minute = day_start_minutes() + f64::from(hours.rem_euclid(24.0)) * 60.0;
        self.assign_chain_at(hours, minute.floor() as i64, rng);
    }

    /// [`Climate::assign_chain`] at a known game minute (the clear-only flag follows the day, spec FJ).
    pub fn assign_chain_at(&mut self, hours: f32, game_minute: i64, rng: &mut dyn SkyRng) {
        let hours = hours.rem_euclid(24.0);
        let (_, el) = sun_angles(hours);
        let rising = self.rising_at(hours);
        let keep = self.held_pair(el, rising);
        let clear = (clear_only_flag(game_minute, ZONE_TERM_MINUTES) && self.clear_count > 0).then_some(self.clear_count);
        let mut stored = std::mem::take(&mut self.kf_entries);
        assign_entries(&self.profiles, &mut stored, keep, &self.weights, clear, rng);
        self.kf_entries = stored;
        if let Some(bad) = self.bad.as_deref_mut() {
            let keep = bad.held_pair(el, rising);
            let mut stored = std::mem::take(&mut bad.kf_entries);
            assign_entries(&bad.profiles, &mut stored, keep, &[], None, rng);
            bad.kf_entries = stored;
        }
        self.half = Some(hours >= 12.0);
    }

    /// The pass at load (spec FHd 1, RA4-ENTRY): each keyframe draws its own entry from the environment's generator `rng`
    /// (`SkyMt::from_clock()` in a session, `from_seed` in a test or shot). A pinned entry (`OTS_SKY_VARIANT`, `OTS_SKY_SEED`) never calls this.
    /// During an active weather transition the entries stay those of the pre-transition weather (no blend): the transition's second
    /// sample is unread, RUN RA4-FHE.
    pub fn start_chain(&mut self, hours: f32, mut rng: crate::sky_rng::SkyMt) {
        self.assign_chain(hours, &mut rng);
        self.sky_rng = Some(rng);
    }

    /// Spec FHd 1: a weather-state commit that clears the indices runs the pass again with the current pair kept. Returns false
    /// without a chain (a pinned entry).
    pub fn weather_commit(&mut self, hours: f32) -> bool {
        let Some(mut rng) = self.sky_rng.take() else { return false };
        self.assign_chain(hours, &mut rng);
        self.sky_rng = Some(rng);
        true
    }

    /// Spec FHd 2: when the hour crosses 12:00 the pass runs again with the current pair kept. Returns true when it ran; nothing happens
    /// without a chain (a pinned entry).
    pub fn note_half(&mut self, hours: f32) -> bool {
        let Some(half) = self.half else { return false };
        if half == (hours.rem_euclid(24.0) >= 12.0) {
            return false;
        }
        self.weather_commit(hours)
    }

    /// A clock set (launch `--time`, save restore, console): at 20:00 to 24:00 stock keeps the rising keyframes and starts the `w` ramp
    /// (G12-SKY-COLOR, G12-SKY-W-SRC, spec 9.13 KS4b, KS4c, KS4e); any other hour drops both (unmeasured, so the old behavior).
    pub fn note_clock_set(&mut self, hours: f32) {
        self.evening_set = (hours.rem_euclid(24.0) >= 20.0).then(std::time::Instant::now);
    }

    /// The running clock at `hours`. The natural flip clock of the side flag is unread (G12-SKY-COLOR open question, KS4g), so the evening
    /// state is kept through midnight and the morning and dropped once the clock reaches 12:00 to 20:00: from there the old rule applies.
    pub fn note_clock_hours(&mut self, hours: f32) {
        let h = hours.rem_euclid(24.0);
        if self.evening_set.is_some() && (12.0..20.0).contains(&h) {
            self.evening_set = None;
        }
    }

    /// Which side's keyframes are in use at `hours`: rising after an evening set (KS4b), else the sun's own side.
    pub fn rising_at(&self, hours: f32) -> bool {
        self.evening_set.is_some() || !sun_state(hours).setting
    }

    /// The nice-to-bad weight at `hours`: the pinned `weight` (`OTS_SKY_W`), else the ramp since an evening set, else the stub.
    pub fn sky_weight(&self, hours: f32) -> f32 {
        if let Some(w) = self.weight {
            return w;
        }
        match self.evening_set {
            Some(at) => sky_w_ramp(self.sky_age.unwrap_or_else(|| at.elapsed().as_secs_f32())),
            None => stub_weight(hours),
        }
    }

    /// sky-weather-complete S2, S3, S4: draws the sky entry again from the keyframe weights at `hours`
    /// times the climate weights, over all entries (the clear-only flag is open, RUN SW-4). `raw` is a
    /// 32-bit random draw. Returns true when the entry changed; a zero sum keeps the old one.
    pub fn redraw(&mut self, hours: f32, raw: u32) -> bool {
        let hours = hours.rem_euclid(24.0);
        let (_, el) = sun_angles(hours);
        let rising = self.rising_at(hours);
        let Some((a, _, _)) = self.around(el, rising) else { return false };
        let Some(rows) = a.values.get("weight") else { return false };
        let w: Vec<u32> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| wts_world::weather::sky_weight(r.first().copied().unwrap_or(0.0), self.weights.get(i).copied().unwrap_or(1.0)))
            .collect();
        match wts_world::weather::pick_sky_entry(&w, w.len(), raw) {
            Some(i) if i != self.variant => {
                self.variant = i;
                true
            }
            _ => false,
        }
    }

    /// Draws the clear entry again from a 32-bit random draw (the app does it once per session; spec 9.10 E1). A climate without a count keeps its entry.
    pub fn draw_clear(&mut self, raw: u32) {
        if self.clear_count > 0 {
            self.variant = clear_pick(self.clear_count, raw);
        }
    }

    /// Reads any climate `.sii` file (`nice.sii` or `bad.sii`). Empty when the file is not there.
    pub fn load_file(vfs: &Vfs, path: &str) -> Self {
        let mut profiles = Vec::new();
        for u in units(vfs, path) {
            if u.kind != "sun_profile" {
                continue;
            }
            let mut values: HashMap<String, Vec<Vec<f32>>> = HashMap::new();
            let mut strings: HashMap<String, Vec<Arc<str>>> = HashMap::new();
            for (k, v) in &u.attributes {
                if let Some(n) = numbers(v) {
                    values.entry(k.clone()).or_default().push(n);
                } else {
                    strings.entry(k.clone()).or_default().push(Arc::from(v.trim().trim_matches('"')));
                }
            }
            // An array is written as its length, then its entries: drop the length.
            for rows in values.values_mut() {
                if rows.len() > 1 && rows[0].len() == 1 && rows[0][0] as usize == rows.len() - 1 {
                    rows.remove(0);
                }
            }
            let one = |k: &str| values.get(k).and_then(|r| r.first()).and_then(|r| r.first()).copied().unwrap_or(0.0);
            profiles.push(Profile { name: u.name.clone(), elevation: one("low_elevation"), direction: one("sun_direction") as i32, values, strings });
        }
        Climate { profiles, variant: VARIANT, weights: Vec::new(), ..Default::default() }
    }

    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// The two profiles around a sun elevation on one side of the day and the
    /// weight of the second. `rising` picks the morning side.
    pub fn around(&self, elevation: f32, rising: bool) -> Option<(&Profile, &Profile, f32)> {
        // Called every frame while the clock runs: one pass, no list (the same picks as a
        // stable sort by elevation: on equal elevations the lowest takes the first in file
        // order, the highest and the one below `elevation` the last, the one above the first).
        let side = if rising { 1 } else { -1 };
        let (mut first, mut last, mut below, mut above): (Option<&Profile>, Option<&Profile>, Option<&Profile>, Option<&Profile>) = (None, None, None, None);
        for p in self.profiles.iter().filter(|p| p.direction == side || p.direction == 0) {
            let e = p.elevation;
            if first.is_none_or(|f| e.total_cmp(&f.elevation).is_lt()) {
                first = Some(p);
            }
            if last.is_none_or(|l| e.total_cmp(&l.elevation).is_ge()) {
                last = Some(p);
            }
            if e <= elevation {
                if below.is_none_or(|b| e.total_cmp(&b.elevation).is_ge()) {
                    below = Some(p);
                }
            } else if above.is_none_or(|a| e.total_cmp(&a.elevation).is_lt()) {
                above = Some(p);
            }
        }
        let (first, last) = (first?, last?);
        if elevation <= first.elevation {
            return Some((first, first, 0.0));
        }
        if elevation >= last.elevation {
            return Some((last, last, 0.0));
        }
        let (a, b) = (below?, above?);
        Some((a, b, (elevation - a.elevation) / (b.elevation - a.elevation).max(1e-6)))
    }
}

/// Map position (x, z) the sky is computed for; Barstow's junction until the caller says otherwise (spec sky-weather-complete.md T6 takes latitude
/// and longitude from the camera's map position).
static MAP_POS: [std::sync::atomic::AtomicU64; 2] = [std::sync::atomic::AtomicU64::new(0xC0F7_66BC_CCCC_CCCD), std::sync::atomic::AtomicU64::new(0x40C8_85B3_3333_3333)];

pub fn set_map_position(x: f64, z: f64) {
    MAP_POS[0].store(x.to_bits(), std::sync::atomic::Ordering::Relaxed);
    MAP_POS[1].store(z.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// Latitude (degrees) and the angle of map north from true north (degrees, the projection's convergence n x (lon - lon0)) at the map position.
fn place() -> (f32, f32) {
    use std::sync::atomic::Ordering::Relaxed;
    let (x, z) = (f64::from_bits(MAP_POS[0].load(Relaxed)), f64::from_bits(MAP_POS[1].load(Relaxed)));
    let (lat, lon) = wts_world::sun::map_to_lat_lon(x, z);
    let (p1, p2) = (wts_world::sun::LAMBERT_PARALLELS_DEG.0.to_radians(), wts_world::sun::LAMBERT_PARALLELS_DEG.1.to_radians());
    let t = |p: f64| (std::f64::consts::FRAC_PI_4 + p / 2.0).tan();
    let n = (p1.cos() / p2.cos()).ln() / (t(p2) / t(p1)).ln();
    (lat as f32, (n * (lon - wts_world::sun::LAMBERT_ORIGIN_DEG.1)) as f32)
}

/// The sun at a clock hour by the stock rule (spec sky-weather-complete.md T1-T6, implemented in `wts_world::sun`): day 172,
/// time zones off (solar hour = clock - 1 + equation of time), Barstow's latitude.
fn sun_state(hours: f32) -> wts_world::sun::Sun {
    use wts_world::sun;
    sun::sun_position(hours.rem_euclid(24.0), sun::DAY_IN_YEAR, sun::zone_term(None), place().0.to_radians())
}

/// Sun azimuth (degrees clockwise from north) and elevation (degrees up) at a clock hour.
pub fn sun_angles(hours: f32) -> (f32, f32) {
    let s = sun_state(hours);
    // The stock azimuth is map north minus the angle from true north; ours turns the physical angle by the convergence the other way
    // so the map's own north is up the screen (the 13:00 stock sun measured at about 193 degrees agrees, see the test).
    ((s.azimuth_a.to_degrees() - place().1).rem_euclid(360.0), s.elevation.to_degrees())
}

/// Game minutes at the start of the day being shown (the moon's phase follows total game minutes, spec render-frame.md N2).
/// Set once by the caller from the save's clock or `--game-minutes`; 0 until then.
static DAY_START_MINUTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn set_day_start_minutes(minutes: f64) {
    DAY_START_MINUTES.store(minutes.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

fn day_start_minutes() -> f64 {
    f64::from_bits(DAY_START_MINUTES.load(std::sync::atomic::Ordering::Relaxed))
}

/// The moon's cycle in game minutes (29.53 days; spec render-frame.md N2).
const MOON_CYCLE_MINUTES: f64 = 42525.0;
/// Obliquity of the ecliptic, degrees (spec render-frame.md RA4-M1 step 2).
const OBLIQUITY: f32 = 23.45;
/// Largest tilt of the moon's path out of the ecliptic, degrees (RA4-M1 step 3).
const MOON_TILT: f32 = 3.0;

/// Where the moon is (spec render-frame.md RA4-M1, N2): azimuth and elevation in degrees, and the cycle fraction `f`
/// (0 new, 0.5 full). `game_minutes` is the total game time at this instant.
pub fn moon_angles(hours: f32, game_minutes: f64) -> (f32, f32, f32) {
    let (lat, north) = (place().0.to_radians(), place().1);
    let (az, el, f) = moon_at(hours, game_minutes, wts_world::sun::DAY_IN_YEAR, lat);
    ((az.to_degrees() - north).rem_euclid(360.0), el.to_degrees(), f)
}

/// The moon by the stock rule: the sun's direction (hour angle `H`, declination `d`) turned about the ecliptic pole (declination
/// 90 - 23.45 degrees, hour angle `H + B + 90`) by `2 pi f` toward the east, then tilted toward that pole by
/// `3 deg x sign(s) sqrt|s| cos(2 pi f)`. Radians in and out; azimuth from north through east before the map-north step.
fn moon_at(hours: f32, game_minutes: f64, day: f32, lat: f32) -> (f32, f32, f32) {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_3, FRAC_PI_6, PI, TAU};
    use wts_world::sun;
    let x = (game_minutes.rem_euclid(MOON_CYCLE_MINUTES) / MOON_CYCLE_MINUTES) as f32 + 0.2;
    let f = x.fract();
    let sun = sun::sun_position(hours.rem_euclid(24.0), day, sun::zone_term(None), lat);
    let b = (day - 81.0) * TAU / 365.0;
    // Equatorial frame: x at hour angle 0 on the equator, y at hour angle +90, z the pole.
    let v = |h: f32, d: f32| Vec3::new(d.cos() * h.cos(), d.cos() * h.sin(), d.sin());
    let pole = v(sun.hour_angle + b + FRAC_PI_2, (90.0 - OBLIQUITY).to_radians());
    let s = v(sun.hour_angle, sun.declination);
    let turn = |a: Vec3, k: Vec3, t: f32| a * t.cos() + k.cross(a) * t.sin() + k * (k.dot(a) * (1.0 - t.cos()));
    let m = turn(s, pole, -TAU * f);
    let sg = (x * FRAC_PI_3 + FRAC_PI_6).sin();
    let beta = (MOON_TILT * sg.signum() * sg.abs().sqrt() * (TAU * f).cos()).to_radians();
    let toward = (pole - m * pole.dot(m)).normalize_or_zero();
    let m = (m * beta.cos() + toward * beta.sin()).normalize();
    let (h, d) = (m.y.atan2(m.x), m.z.clamp(-1.0, 1.0).asin());
    let el = (lat.sin() * d.sin() + lat.cos() * d.cos() * h.cos()).clamp(-1.0, 1.0).asin();
    let az = h.sin().atan2(h.cos() * lat.sin() - d.tan() * lat.cos()) + PI;
    (az.rem_euclid(TAU), el.clamp(-89.99f32.to_radians(), 89.99f32.to_radians()), f)
}

/// The moon at a clock hour of the day shown (see [`set_day_start_minutes`]).
pub fn moon_now(hours: f32) -> (f32, f32, f32) {
    moon_angles(hours, day_start_minutes() + f64::from(hours) * 60.0)
}

/// The hour a new game starts at: `game_time` 600 minutes, Monday 10:00 (spec new-game-options-complete NGO-S2, render-frame.md RA4-C1).
pub const CLOCK_START_HOURS: f32 = 10.0;

/// Lowest elevation of the directional light's source, degrees (spec render-frame.md SH-1: 25).
pub const LIGHT_FLOOR: f32 = 25.0;

/// The entry used when `def/climate.sii` gives no clear count, and for files
/// read through `load_file`. It was the closest single fit to one measured
/// 1:00 pm frame (sun and ambient within 4%); its sky is cloudy.
pub const VARIANT: usize = 5;
/// Sun elevation (degrees) under which the directional diffuse colour takes the moon-phase factor
/// (spec render-frame.md 9.2: below -7 degrees, `0.5 (p^10 + p)`).
const MOON_PHASE_BELOW: f32 = -7.0;
/// Cap on the mixed fog density when the environment does not keep the raw value (spec render-frame.md 2.5).
const FOG_DENSITY_CAP: f32 = 0.0018;

/// The night diffuse factor of spec render-frame.md 9.2: `p` is the lit fraction of the moon,
/// `0.5 (1 - cos(angle between the sun and moon directions))`; the factor is `0.5 (p^10 + p)` while
/// the sun is under -7 degrees and 1 above. Our moon stands opposite the sun (a full moon, p = 1)
/// until the game's moon placement is known (run/lanes/re-questions.md).
pub fn night_diffuse_factor(sun_elevation: f32, sun: Vec3, moon: Vec3) -> f32 {
    if sun_elevation >= MOON_PHASE_BELOW {
        return 1.0;
    }
    let p = (0.5 * (1.0 - sun.normalize_or_zero().dot(moon.normalize_or_zero()))).clamp(0.0, 1.0);
    0.5 * (p.powi(10) + p)
}

/// Geometric mix of two keyframe values (the stock fog density and height gradient, spec 2.5).
fn mix_geo(a: f32, b: f32, w: f32) -> f32 {
    if a > 0.0 && b > 0.0 { (a.ln() + (b.ln() - a.ln()) * w).exp() } else { a + (b - a) * w }
}
/// Sun elevation under which lamps are on when `def/env_data.sii` cannot be read.
const LAMPS_ON_ELEVATION: f32 = 5.0;

/// Everything the frame needs from the time of day.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Daylight {
    /// Unit vector towards the directional light: the sun by day, by night the
    /// point opposite the sun (a stand-in for the moon).
    pub light_dir: Vec3,
    /// Unit vector towards the sun itself (below the horizon at night).
    pub sun_dir: Vec3,
    /// Directional light: diffuse and specular colour.
    pub sun_color: [f32; 3],
    pub sun_specular: [f32; 3],
    pub ambient: [f32; 3],
    /// Fog colour away from the light and towards it.
    pub fog: [f32; 3],
    pub fog_sun: [f32; 3],
    /// Clear distance (m), halvings per metre, height offset (m), halvings of density per metre up.
    pub fog_curve: [f32; 4],
    /// 1 when lamps are on.
    pub night: f32,
    /// Sun disc radiance, sky colour added towards the zenith, star radiance.
    pub disc: [f32; 3],
    pub sky_top: [f32; 3],
    pub stars: f32,
    /// Fog density of the sky layers: the climate value as mixed, without the 0.0018 cap of the world pass (spec render-frame.md 9.9 S3).
    pub sky_fog_density: f32,
    /// Added to the ambient light on surfaces at night, in place of street lamp pools.
    pub lamp_fill: [f32; 3],
    pub grade: Grade,
    /// The tone curve built from the mixed `contrast` and `shoulder_length` (spec render-frame.md 2.7).
    pub tone: crate::tone::ToneCurve,
    /// `target_gray`, mixed by sun elevation: the stock exposure is the metered scale times this (spec 2.7).
    pub target_gray: f32,
    /// The tone-map pass's low-light desaturation constants (spec render-frame.md 9.13 SS2b): `SunPost::low_intensity_row()`
    /// and `SunPost::low_color_row()` at this hour.
    pub low_light: [[f32; 4]; 2],
}

/// What the climate file says about exposure and colour after the light is worked out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grade {
    /// `bright_adaptation_speed`, `dark_adaptation_speed`.
    pub adapt: [f32; 2],
    /// `color_saturation`.
    pub saturation: f32,
    /// Mixed `min_scale`, `max_scale` (raised to the minimum), `scale_override` (the softness k): the
    /// state slots 0..2 of the adaptation upload (exposure.md X4, X7). All zero: no state bound (X3).
    pub scale: [f32; 3],
}

impl Default for Grade {
    /// No meter, colours as they are.
    fn default() -> Self {
        Grade { adapt: [0.9, 0.38], saturation: 1.0, scale: [0.0; 3] }
    }
}

impl Daylight {
    /// The light at a clock hour using the default clear-weather variant.
    pub fn at(c: &Climate, hours: f32, lamps_on: f32) -> Self {
        Self::at_pick(c, hours, lamps_on, None)
    }

    /// The light at a clock hour and array variant. `lamps_on` is the sun elevation under which lamps are lit.
    pub fn at_variant(c: &Climate, hours: f32, lamps_on: f32, variant: usize) -> Self {
        Self::at_pick(c, hours, lamps_on, Some(variant))
    }

    /// The light at a clock hour: every keyframe at the one entry `pin`, or (None) each keyframe at its own entry (spec FHa).
    fn at_pick(c: &Climate, hours: f32, lamps_on: f32, pin: Option<usize>) -> Self {
        let ent = |p: &Profile| pin.unwrap_or_else(|| c.entry_of(p));
        let hours = hours.rem_euclid(24.0);
        let (az, el) = sun_angles(hours);
        let rising = c.rising_at(hours);
        let around = c.around(el, rising);
        let mix3 = |key: &str| -> [f32; 3] {
            let Some((a, b, w)) = around else { return [0.0; 3] };
            let (x, y): ([f32; 3], [f32; 3]) = (a.get(key, ent(a)), b.get(key, ent(b)));
            // SW-10 (sky-weather-complete T7b): largest component in log2 space, sqrt-chroma linear.
            mix_colour(x, y, clamp_t(w))
        };
        // Scalars stay the K1a linear mix: `A + (B - A) x clamp(c)`, single precision.
        let mix1 = |key: &str| around.map_or(0.0, |(a, b, w)| mix_lin(a.get::<1>(key, ent(a))[0], b.get::<1>(key, ent(b))[0], clamp_t(w)));
        // E4 and exposure.md X7: min_scale, max_scale and target_gray mix in log2 space.
        let mix_exp = |key: &str| around.map_or(0.0, |(a, b, w)| mix_log(a.get::<1>(key, ent(a))[0], b.get::<1>(key, ent(b))[0], clamp_t(w)));
        let scale = |c: [f32; 3], k: f32| c.map(|v| v * k);
        // SH-1 / SH-4 (render-frame.md, G11): from -7 degrees up the light comes from the sun's own azimuth at no less than 25 degrees (not mirrored
        // through the horizon); under -7 degrees it is the moon's with the same floor.
        let (maz, mel, _) = moon_now(hours);
        let moon_dir = dir(maz, mel);
        let light_dir = if el < MOON_PHASE_BELOW { dir(maz, mel.max(LIGHT_FLOOR)) } else { dir(az, el.max(LIGHT_FLOOR)) };
        let specular = mix3("specular");
        // The file's diffuse mixed by elevation, then the moon-phase factor once the sun is under -7 degrees.
        let sun_color = scale(mix3("diffuse"), night_diffuse_factor(el, dir(az, el), moon_dir));
        let mix_geo1 = |key: &str| around.map_or(0.0, |(a, b, w)| mix_geo(a.get::<1>(key, ent(a))[0], b.get::<1>(key, ent(b))[0], w));
        let ambient = mix3("ambient");
        let night = if el < lamps_on { 1.0 } else { 0.0 };
        let lo = mix_exp("min_scale");
        let hi = mix_exp("max_scale").max(lo);
        let gray = mix_exp("target_gray").max(0.01);
        // Stand-ins sized against the exposure so they show the same at any hour of the night:
        // the sky's own colour towards the zenith, the stars, and the light street lamps would
        // throw (no lamp pools yet).
        // The sky has no night stand-in (spec render-frame.md 9.9 S2/S5): the textured sky is drawn from the keyframe colours (common.glsl).
        let sky_top = [0.0; 3];
        let stars = 0.0; // the hashed star field is not stock (RA4-Q1: the 52,716-point mesh is unread); the starmap dome stays
        // No stand-in fill: the stock light pass adds only the records' own rows (spec render-frame.md 9.8c G1).
        let lamp_fill = [0.0; 3];
        Daylight {
            light_dir,
            sun_dir: dir(az, el),
            sun_color,
            sun_specular: specular,
            ambient,
            fog: mix3("fog_color"),
            fog_sun: mix3("fog_color2"),
            fog_curve: [mix1("fog_offset"), mix_geo1("fog_density").min(FOG_DENSITY_CAP), FOG_HEIGHT_OFFSET, mix_geo1("fog_vgradient")],
            sky_fog_density: mix_geo1("fog_density"),
            night,
            disc: scale(mix3("sun_color"), 0.6),
            sky_top,
            lamp_fill,
            stars,
            grade: Grade {
                adapt: [mix1("bright_adaptation_speed"), mix1("dark_adaptation_speed")],
                saturation: if mix1("color_saturation") > 0.0 { mix1("color_saturation") } else { 1.0 },
                scale: [lo, hi, mix1("scale_override")],
            },
            tone: if mix1("shoulder_length") > 0.0 { crate::tone::ToneCurve::build(mix1("contrast"), mix1("shoulder_length")) } else { crate::tone::ToneCurve::day() },
            target_gray: gray,
            low_light: {
                let post = c.sun_post_pick(el, rising, pin, &BloomCvars::default()).unwrap_or_default();
                [post.low_intensity_row(), post.low_color_row()]
            },
        }
    }
}

/// Game sky dome parameters interpolated from `nice.sii` at one clock hour.
#[derive(Debug, Clone, PartialEq)]
pub struct SkySample {
    pub tex_a: Option<Arc<str>>,
    pub tex_b: Option<Arc<str>>,
    pub blend: f32,
    pub stars_tex: Option<Arc<str>>,
    pub sky_color: [f32; 3],
    pub sky_bottom: [f32; 3],
    pub sun_halo: [f32; 3],
    pub sun_opacity: f32,
    pub moon_dir: Vec3,
    pub moon_color: [f32; 3],
    pub moon_halo: [f32; 3],
    pub moon_halo_scale: f32,
    pub starmap_color: [f32; 3],
    pub stars_color: f32,
    pub night_weight: f32,
    /// Spec 9.10 M1: the mask pictures of the two keyframes (`skycloud_mask_texture`) and the `bad.sii` entry's colour and mask pictures.
    pub mask_a: Option<Arc<str>>,
    pub mask_b: Option<Arc<str>>,
    pub bad_a: Option<Arc<str>>,
    pub bad_b: Option<Arc<str>>,
    pub bad_mask_a: Option<Arc<str>>,
    pub bad_mask_b: Option<Arc<str>>,
    /// The nice-to-bad weight (`Climate::weight`; 0 when there is no `bad.sii`).
    pub sky_w: f32,
}

impl Climate {
    /// Reads the panoramic skybox, sun halo, moon, and stars parameters for `hours`.
    pub fn sky_at(&self, hours: f32) -> SkySample {
        let hours = hours.rem_euclid(24.0);
        let (az, el) = sun_angles(hours);
        let rising = self.rising_at(hours);
        let around = self.around(el, rising);
        let mix3 = |key: &str| -> [f32; 3] {
            let Some((a, b, w)) = around else { return [0.0; 3] };
            let (x, y): ([f32; 3], [f32; 3]) = (a.get(key, self.entry_of(a)), b.get(key, self.entry_of(b)));
            mix_colour(x, y, w)
        };
        let mix1 = |key: &str| around.map_or(0.0, |(a, b, w)| { let (x, y) = (a.get::<1>(key, self.entry_of(a))[0], b.get::<1>(key, self.entry_of(b))[0]); x + (y - x) * w });
        let (tex_a, tex_b, blend, stars_tex) = if let Some((a, b, w)) = around {
            (
                // Shared copies of the file's strings: called every frame while the clock runs.
                a.get_arc("skybox_texture", self.entry_of(a)),
                b.get_arc("skybox_texture", self.entry_of(b)),
                w,
                a.get_arc("stars_texture", self.entry_of(a)).or_else(|| b.get_arc("stars_texture", self.entry_of(b))),
            )
        } else {
            (None, None, 0.0, None)
        };
        // Spec 9.10 W1: the colours are the keyframe-mixed nice and bad entries, mixed linearly by the weight.
        let w = self.sky_weight(hours);
        let bad = self.bad.as_deref().filter(|_| w > 0.0);
        let bad_at = bad.and_then(|b| b.around(el, rising));
        let v = self.variant;
        let wmix3 = |key: &str| -> [f32; 3] {
            let n = mix3(key);
            let Some((a, b, t)) = bad_at else { return n };
            let o = mix_colour(a.get(key, v), b.get(key, v), t);
            std::array::from_fn(|i| n[i] + (o[i] - n[i]) * w)
        };
        let wmix1 = |key: &str| -> f32 {
            let n = mix1(key);
            let Some((a, b, t)) = bad_at else { return n };
            let (x, y) = (a.get::<1>(key, v)[0], b.get::<1>(key, v)[0]);
            n + (x + (y - x) * t - n) * w
        };
        let strs = |key: &str, t: Option<(&Profile, &Profile, f32)>| (t.and_then(|(a, _, _)| a.get_arc(key, v)), t.and_then(|(_, b, _)| b.get_arc(key, v)));
        let (mask_a, mask_b) = strs("skycloud_mask_texture", around);
        let (bad_a, bad_b) = strs("skybox_texture", bad_at);
        let (bad_mask_a, bad_mask_b) = strs("skycloud_mask_texture", bad_at);
        let sky_color = wmix3("sky_color");
        SkySample {
            tex_a,
            tex_b,
            blend,
            stars_tex,
            sky_color,
            sky_bottom: mix3("sky_bottom_color"),
            sun_halo: mix3("sun_halo_color"),
            sun_opacity: mix1("sun_opacity").clamp(0.0, 1.0),
            moon_dir: { let (maz, mel, _) = moon_now(hours); dir(maz, mel) },
            moon_color: mix3("moon_color"),
            moon_halo: mix3("moon_halo_color"),
            moon_halo_scale: mix1("moon_halo_scale").max(0.05),
            starmap_color: wmix3("starmap_color"),
            stars_color: wmix1("stars_color"),
            night_weight: ((-el - 4.0) / 6.0).clamp(0.0, 1.0),
            mask_a,
            mask_b,
            bad_a,
            bad_b,
            bad_mask_a,
            bad_mask_b,
            sky_w: if bad_at.is_some() { w } else { 0.0 },
        }
    }
}


/// Fog height offset (m) of the stock day frame; the file has no such key.
const FOG_HEIGHT_OFFSET: f32 = 4.306;

fn dir(azimuth: f32, elevation: f32) -> Vec3 {
    let (a, e) = (azimuth.to_radians(), elevation.to_radians());
    Vec3::new(a.sin() * e.cos(), e.sin(), -a.cos() * e.cos())
}

/// The sun elevation under which the game turns lamps on (`def/env_data.sii`, `lamps_on_elevation`).
pub fn lamps_on_elevation(vfs: &Vfs) -> f32 {
    units(vfs, "def/env_data.sii").iter().find_map(|u| u.get("lamps_on_elevation").and_then(number)).unwrap_or(LAMPS_ON_ELEVATION)
}

/// One projected-texture head-light record (spec render-frame.md RA5-1..RA5-5): the lamp's pose, the cone, three colour rows
/// and the mask texture slot. The shader maps a fragment through four rows (`rows`) to a mask coordinate and a forward distance.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpotLight {
    /// World position of the lamp (set by the caller's placement).
    pub position: [f64; 3],
    /// The lamp's place in the truck frame (the caller's record builder), before placement.
    pub local: Vec3,
    /// The lamp's rotation in the truck frame, before placement.
    pub turn: Quat,
    /// Unit axes of the lamp: the beam looks along `forward`; `right` and `up` span the mask.
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// Metres; 0 turns the record off.
    pub range: f32,
    /// `tan(angle / 2)` (RA5-3).
    pub tan_h: f32,
    /// Width over height.
    pub aspect: f32,
    /// Shifts the forward distance only (`*_beam_bias`).
    pub bias: f32,
    /// The object's mirror flag (flag word bit 22): flips the mask's horizontal direction.
    pub mirror: bool,
    /// The three colour rows (linear RGB, already times the per-frame scalar k).
    pub diffuse: [f32; 3],
    pub specular: [f32; 3],
    pub ambient: [f32; 3],
    /// Texture slot of the mask (`Renderer::flare_texture`); in a builder's output 0 = beam mask, 1 = refracted mask.
    pub mask: u32,
    /// RA5-GOBO: the submit call's gobo argument was set and the colour energy is above the threshold (record flag bit 2). Carried only;
    /// the shader's interior-fragment gobo shadow is not drawn yet.
    pub gobo: bool,
}

impl SpotLight {
    /// RA5-4 as four rows over the fragment's offset `d` from the lamp, `r_i = dot(row.xyz, d) + row.w`: with the lamp frame
    /// (x right, y up, the beam along -z): `r0 = (-s/t) x - z`, `r1 = (aspect/t) y - z`, `r2 = -z - bias`, `r3 = -2 z`,
    /// `s` = +1 (-1 when mirrored). The shader takes `(u, v) = (r0, r1) / r3` and the forward distance `r2`.
    pub fn rows(&self) -> [[f32; 4]; 4] {
        let s = if self.mirror { -1.0 } else { 1.0 };
        let t = self.tan_h.max(1e-6);
        let r0 = self.right * (-s / t) + self.forward;
        let r1 = self.up * (self.aspect / t) + self.forward;
        let f = self.forward;
        [[r0.x, r0.y, r0.z, 0.0], [r1.x, r1.y, r1.z, 0.0], [f.x, f.y, f.z, -self.bias], [2.0 * f.x, 2.0 * f.y, 2.0 * f.z, 0.0]]
    }

    /// Centre (relative to the lamp) and radius of a sphere that holds the pyramid (apex at the lamp, `range` long, half
    /// sides `t x range` and `t x range / aspect`), for the frustum test of RA5-GATE.
    pub fn bound(&self) -> (Vec3, f32) {
        let hw = self.tan_h * self.range;
        let hh = hw / self.aspect.max(1e-6);
        let l = self.range * 0.5;
        (self.forward * l, (l * l + hw * hw + hh * hh).sqrt())
    }
}

/// One light of the map: a street lamp, a yard light, a lit doorway. The numbers
/// come from the game's `light_source` units (`/unit/hookup/`); see docs/day-night.md.
#[derive(Debug, Clone, Copy, Default)]
pub struct MapLight {
    pub position: [f64; 3],
    /// Unit vector along the cone's axis.
    pub dir: Vec3,
    /// Light inside the cone, scene units on a surface that faces it within the cut range.
    pub color: [f32; 3],
    /// Light sent all round, the same units.
    pub ambient: [f32; 3],
    /// Metres; nothing is lit beyond it.
    pub range: f32,
    /// Metres; full strength out to here, then a fade to nothing at `range`.
    pub cut: f32,
    /// Cosines of the half inner and half outer angle; an outer cosine of -2 shines all round.
    pub cos_inner: f32,
    pub cos_outer: f32,
}

/// A map light with its falloff row (spec render-frame.md L1, L2d): what `set_map_lights` takes.
#[derive(Debug, Clone, Copy, Default)]
pub struct StockLamp {
    pub light: MapLight,
    /// Falloff flags: bit 0 inverse-square, bit 1 distance along the cone axis, bit 2 no distance term (a lux spot).
    pub flags: u32,
}

/// One flare quad (docs/day-night.md): a camera-facing rectangle of a flare texture, added
/// to the picture. A flare model of several quads is several of these at one position.
#[derive(Debug, Clone, Copy, Default)]
pub struct Flare {
    pub position: [f64; 3],
    /// The quad's centre on the flare's plane (right, up) and its half size, metres.
    pub rect: [f32; 4],
    /// Texture coordinates at the left bottom and the right top.
    pub uv: [f32; 4],
    /// Colour added where the texture is full, before the exposure.
    pub color: [f32; 3],
    /// Metres the quad is drawn nearer the camera than its position.
    pub pull: f32,
    /// From [`crate::Renderer::flare_texture`].
    pub texture: u32,
}

/// The clock: a time of day that can be stepped or left running.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// Hours, 0..24.
    pub hours: f32,
    /// Game hours per real second while running (0 = stopped).
    pub rate: f32,
}

impl Clock {
    /// Parses `HH:MM` (or a plain number of hours).
    pub fn parse(s: &str) -> Option<f32> {
        let h = match s.split_once(':') {
            Some((h, m)) => h.trim().parse::<f32>().ok()? + m.trim().parse::<f32>().ok()? / 60.0,
            None => s.trim().parse().ok()?,
        };
        (0.0..=24.0).contains(&h).then_some(h.rem_euclid(24.0))
    }

    pub fn advance(&mut self, dt: f32) {
        self.hours = (self.hours + self.rate * dt).rem_euclid(24.0);
    }

    pub fn step(&mut self, hours: f32) {
        self.hours = (self.hours + hours).rem_euclid(24.0);
    }

    pub fn label(&self) -> String {
        let m = (self.hours * 60.0).round() as u32 % 1440;
        format!("{:02}:{:02}", m / 60, m % 60)
    }
}

// ---- Sun profile post-processing fields (spec sun-profile-post.md, settled rules only) ----

/// Stock `low_intensity_minimum` and `low_intensity_maximum` (2^-29; spec S5d). The render-frame spec's 0 was wrong.
pub const LOW_INTENSITY_STOCK: f32 = 1.907349e-9;
/// Smallest value a log-mixed field counts as (2^-126; S2a).
const LOG_FLOOR: f32 = 1.1754944e-38;

/// The bloom, depth of field, colour grade, low-light and lightning fields of one keyframe (S1).
/// `dof_filter_size` and the bloom blur kernel consumer are open (S5f, SP-3); lightning consumer open (SP-4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunPost {
    pub bloom_threshold: f32,
    pub bloom_limit: f32,
    pub bloom_intensity: f32,
    pub bloom_standard_deviation: f32,
    pub dof_start: f32,
    pub dof_transition: f32,
    pub dof_filter_size: f32,
    pub color_balance: [f32; 3],
    pub color_saturation: f32,
    pub low_intensity_minimum: f32,
    pub low_intensity_maximum: f32,
    pub low_intensity_color: [f32; 3],
    pub lightning_intensity: f32,
}

impl Default for SunPost {
    fn default() -> Self {
        SunPost {
            bloom_threshold: 0.0,
            bloom_limit: 0.0,
            bloom_intensity: 0.0,
            bloom_standard_deviation: 0.0,
            dof_start: 0.0,
            dof_transition: 0.0,
            dof_filter_size: 0.0,
            color_balance: [0.0; 3],
            color_saturation: 1.0,
            low_intensity_minimum: LOW_INTENSITY_STOCK,
            low_intensity_maximum: LOW_INTENSITY_STOCK,
            low_intensity_color: [1.0; 3],
            lightning_intensity: 0.0,
        }
    }
}

/// S2: `t` clamped to 0..1 (below 0 or NaN gives 0).
fn clamp_t(t: f32) -> f32 {
    if t.is_nan() || t < 0.0 { 0.0 } else { t.min(1.0) }
}

/// S2a: `2^lerp(log2(max(a, 2^-126)), log2(max(b, 2^-126)), t)`; `t` already clamped.
fn mix_log(a: f32, b: f32, t: f32) -> f32 {
    let (la, lb) = (a.max(LOG_FLOOR).log2(), b.max(LOG_FLOOR).log2());
    (la + (lb - la) * t).exp2()
}

/// SW-10 (`sky-weather-complete.md` T7b): the colour triple mix. Largest component `m` mixed in log2 space, `sqrt(c / m)` mixed linearly,
/// result `m_mix x chroma_mix^2`.
pub fn mix_colour(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let m = |c: [f32; 3]| c[0].max(c[1]).max(c[2]).max(LOG_FLOOR);
    let (ma, mb) = (m(a), m(b));
    let mm = mix_log(ma, mb, t);
    std::array::from_fn(|i| {
        let ch = mix_lin((a[i].max(0.0) / ma).sqrt(), (b[i].max(0.0) / mb).sqrt(), t);
        mm * ch * ch
    })
}

/// S2b: `a + (b - a) t`.
fn mix_lin(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Cvars that act after the mix (S3a, S3b).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloomCvars {
    /// `g_bloom`, default 1.
    pub bloom: f32,
    /// `g_bloom_override`, default 0 (off).
    pub override_on: bool,
    /// `g_bloom_standard_deviation`, default 0.5.
    pub standard_deviation: f32,
}

impl Default for BloomCvars {
    fn default() -> Self {
        BloomCvars { bloom: 1.0, override_on: false, standard_deviation: 0.5 }
    }
}

impl SunPost {
    /// Entry `variant` of a profile's gap fields (S1: plain copy).
    pub fn from_profile(p: &Profile, variant: usize) -> Self {
        let one = |k: &str| p.get::<1>(k, variant)[0];
        SunPost {
            bloom_threshold: one("bloom_threshold"),
            bloom_limit: one("bloom_limit"),
            bloom_intensity: one("bloom_intensity"),
            bloom_standard_deviation: one("bloom_standard_deviation"),
            dof_start: one("dof_start"),
            dof_transition: one("dof_transition"),
            dof_filter_size: one("dof_filter_size"),
            color_balance: p.get::<3>("color_balance", variant),
            color_saturation: one("color_saturation"),
            low_intensity_minimum: one("low_intensity_minimum"),
            low_intensity_maximum: one("low_intensity_maximum"),
            low_intensity_color: p.get::<3>("low_intensity_color", variant),
            lightning_intensity: one("lightning_intensity"),
        }
    }

    /// S2: mix keyframe `a` (t = 0) towards `b` (t = 1). Also the weather re-mix (S2c, S3).
    pub fn mix(a: &SunPost, b: &SunPost, t: f32) -> SunPost {
        let t = clamp_t(t);
        let v3 = |x: [f32; 3], y: [f32; 3]| std::array::from_fn(|i| mix_lin(x[i], y[i], t));
        SunPost {
            bloom_threshold: mix_log(a.bloom_threshold, b.bloom_threshold, t),
            bloom_limit: mix_log(a.bloom_limit, b.bloom_limit, t),
            bloom_intensity: mix_log(a.bloom_intensity, b.bloom_intensity, t),
            bloom_standard_deviation: mix_lin(a.bloom_standard_deviation, b.bloom_standard_deviation, t),
            dof_start: mix_lin(a.dof_start, b.dof_start, t),
            dof_transition: mix_lin(a.dof_transition, b.dof_transition, t),
            dof_filter_size: mix_lin(a.dof_filter_size, b.dof_filter_size, t),
            color_balance: v3(a.color_balance, b.color_balance),
            color_saturation: mix_lin(a.color_saturation, b.color_saturation, t),
            low_intensity_minimum: mix_lin(a.low_intensity_minimum, b.low_intensity_minimum, t),
            low_intensity_maximum: mix_lin(a.low_intensity_maximum, b.low_intensity_maximum, t),
            low_intensity_color: v3(a.low_intensity_color, b.low_intensity_color),
            lightning_intensity: mix_lin(a.lightning_intensity, b.lightning_intensity, t),
        }
    }

    /// S3a, S3b: `g_bloom` scales the bloom intensity; an active `g_bloom_override` replaces the blur width
    /// with `g_bloom_standard_deviation` clamped to 0.1..6.0. S3c (DOF freeze flag) is open.
    pub fn with_cvars(mut self, cv: &BloomCvars) -> SunPost {
        self.bloom_intensity *= cv.bloom;
        if cv.override_on {
            self.bloom_standard_deviation = cv.standard_deviation.clamp(0.1, 6.0);
        }
        self
    }

    /// S5a: constant row `(threshold, limit, intensity, untouched 0)`.
    pub fn bloom_row(&self) -> [f32; 4] {
        [self.bloom_threshold, self.bloom_limit, self.bloom_intensity, 0.0]
    }
    /// S5b: `(dof_start, 1 / max(dof_transition, 0.001), 0, 0)`.
    pub fn dof_row(&self) -> [f32; 4] {
        [self.dof_start, 1.0 / self.dof_transition.max(0.001), 0.0, 0.0]
    }
    /// S5c: `(color_balance.xyz, color_saturation)`.
    pub fn color_row(&self) -> [f32; 4] {
        let c = self.color_balance;
        [c[0], c[1], c[2], self.color_saturation]
    }
    /// S5d: `(minimum, 1 / max(maximum - minimum, 0.0001), 0, 0)`.
    pub fn low_intensity_row(&self) -> [f32; 4] {
        let (mn, mx) = (self.low_intensity_minimum, self.low_intensity_maximum);
        [mn, 1.0 / (mx - mn).max(0.0001), 0.0, 0.0]
    }
    /// S5e: `low_intensity_color` unchanged.
    pub fn low_color_row(&self) -> [f32; 4] {
        let c = self.low_intensity_color;
        [c[0], c[1], c[2], 0.0]
    }
}

/// The tone-map pass's low-light desaturation on a pre-exposure colour (spec render-frame.md 9.13 SS2b; the same
/// arithmetic as the first lines of `tonemap` in common.glsl). `row` is `SunPost::low_intensity_row()`, `low` the
/// `low_color_row()` colour. The weight `t` ramps 0..1 with luminance; below it the colour tends to `luma x low`.
pub fn low_light_desaturate(c: [f32; 3], row: [f32; 4], low: [f32; 4]) -> [f32; 3] {
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let t = ((luma - row[0]) * row[1]).clamp(0.0, 1.0);
    std::array::from_fn(|i| luma * low[i] + t * (c[i] - luma * low[i]))
}

impl Climate {
    /// The mixed post-processing fields at a sun elevation (S2 on the bracketing keyframes), with `cv` applied.
    pub fn sun_post_at(&self, elevation: f32, rising: bool, variant: usize, cv: &BloomCvars) -> Option<SunPost> {
        self.sun_post_pick(elevation, rising, Some(variant), cv)
    }

    /// [`Climate::sun_post_at`] with each keyframe at its own entry when `pin` is None (spec FHa).
    pub fn sun_post_pick(&self, elevation: f32, rising: bool, pin: Option<usize>, cv: &BloomCvars) -> Option<SunPost> {
        let (a, b, t) = self.around(elevation, rising)?;
        let ent = |p: &Profile| pin.unwrap_or_else(|| self.entry_of(p));
        Some(SunPost::mix(&SunPost::from_profile(a, ent(a)), &SunPost::from_profile(b, ent(b)), t).with_cvars(cv))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_keyframes_override_single_entries() {
        let v = parse_pinned_keyframes("16:7, 17:9,99:1,x:2", 34, 1);
        assert_eq!((v[15], v[16], v[17], v.len()), (1, 7, 9, 34));
    }

    /// sky-weather-complete K1a: the 43 plain fields of `oracle/tables/sky-weather-complete/clim-mix.tsv`
    /// (9 fractions from -0.5 to 1.5) are `A + (B - A) x clamp(c)`; the colour triples are left out (SW-10).
    #[test]
    fn k1a_plain_keyframe_mix_oracle() {
        let src = include_str!("../tests/data/clim-mix-plain.tsv");
        let mut lines = src.lines();
        let fs: Vec<f32> = lines.next().unwrap().split('\t').skip(3).map(|v| v.parse().unwrap()).collect();
        assert_eq!(fs.len(), 9);
        let mut n = 0;
        for l in lines {
            let v: Vec<f32> = l.split('\t').skip(1).map(|v| v.parse().unwrap()).collect();
            for (i, f) in fs.iter().enumerate() {
                let got = mix_lin(v[0], v[1], clamp_t(*f));
                let want = v[2 + i];
                assert!((got - want).abs() <= 1e-5 * want.abs().max(1.0), "field {n} f {f}: {got} vs {want}");
            }
            n += 1;
        }
        assert_eq!(n, 43);
    }

    /// Spec RA4-ENTRY (live rows, stock ATS 1.62.2.2s, preview usa, clear): with the entry arrays the stock launch drew, our climate
    /// gives the live sun and ambient colours at the live sun elevation to 1e-5. The clock hour is only the way to the elevation (the
    /// stock clock rows are not exact minutes): it is solved from the live elevation, nothing is fitted. Skipped without the install.
    #[test]
    fn entry_arrays_reproduce_the_live_rows() {
        const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let pm: Vec<usize> = "10 2 7 8 11 2 1 2 2 2 2 2 0 2 5 1 0 0 1 7 1 5 10 0 0 1 1 1 1 2 1 6 9 5".split(' ').map(|v| v.parse().unwrap()).collect();
        let am: Vec<usize> = "7 1 2 2 6 11 2 10 10 10 10 10 5 8 0 2 8 8 10 6 8 1 1 1 1 9 9 1 1 0 6 2 2 7".split(' ').map(|v| v.parse().unwrap()).collect();
        // (arrays, search window in hours, live elevation rad, live sun, live ambient)
        let rows: [(&[usize], (f32, f32), f32, [f32; 3], [f32; 3]); 5] = [
            (&pm, (19.0, 21.0), 0.112187, [0.465571, 0.237058, 0.072048], [0.038186, 0.057849, 0.090587]),
            (&pm, (19.0, 21.0), 0.014016, [0.117393, 0.060779, 0.018116], [0.007746, 0.009405, 0.012415]),
            (&pm, (19.0, 21.5), -0.083789, [0.006192, 0.001975, 0.001174], [0.000819, 0.001014, 0.001480]),
            (&am, (6.0, 8.0), 0.161216, [0.416887, 0.314043, 0.195253], [0.075408, 0.108178, 0.139701]),
            (&am, (6.0, 8.0), 0.316023, [1.336715, 1.066775, 0.666194], [0.270571, 0.354917, 0.464911]),
        ];
        let mut c = Climate::load(&vfs, "default");
        c.weight = Some(0.0); // the live rows show the nice file alone (bw = 0)
        for (entries, (mut lo, mut hi), el, sun, amb) in rows {
            c.kf_entries = entries.to_vec();
            // The elevation is monotone over each window: bisect the clock hour that has the live elevation.
            let rising = sun_angles(hi).1 > sun_angles(lo).1;
            for _ in 0..60 {
                let mid = 0.5 * (lo + hi);
                if (sun_angles(mid).1.to_radians() < el) == rising { lo = mid } else { hi = mid }
            }
            let d = Daylight::at(&c, 0.5 * (lo + hi), 5.0);
            eprintln!("el {el}: hour {:.4} sun {:?} ambient {:?}", 0.5 * (lo + hi), d.sun_color, d.ambient);
            for i in 0..3 {
                assert!((d.sun_color[i] - sun[i]).abs() <= 1e-5, "el {el}: sun {:?} vs {sun:?}", d.sun_color);
                assert!((d.ambient[i] - amb[i]).abs() <= 1e-5, "el {el}: ambient {:?} vs {amb:?}", d.ambient);
            }
        }
    }

    /// Spec RA4-ENTRY: the draws are `(rand32 >> 9) x 2^-23` from the environment's generator; a fixed seed repeats, two seeds differ,
    /// and the half-day and weather-commit passes continue the same sequence.
    #[test]
    fn chain_draws_come_from_the_seeded_generator() {
        use crate::sky_rng::SkyMt;
        let prof = |el: f32, dir: i32| {
            let mut values = HashMap::new();
            values.insert("stability".to_string(), vec![vec![0.0]; 13]);
            values.insert("weight".to_string(), vec![vec![3.0]; 13]);
            Profile { name: "k".into(), elevation: el, direction: dir, values, strings: HashMap::new() }
        };
        let mk = || Climate { profiles: (0..8).map(|i| prof(-40.0 + 10.0 * i as f32, 1)).collect(), weights: vec![1.0; 13], ..Default::default() };
        let (mut a, mut b, mut c) = (mk(), mk(), mk());
        a.start_chain(10.0, SkyMt::from_seed(7));
        b.start_chain(10.0, SkyMt::from_seed(7));
        c.start_chain(10.0, SkyMt::from_seed(8));
        assert_eq!(a.kf_entries, b.kf_entries);
        assert_ne!(a.kf_entries, c.kf_entries);
        let first = a.kf_entries.clone();
        assert!(!a.note_half(11.0), "same half: entries persist");
        assert_eq!(a.kf_entries, first);
        assert!(a.note_half(13.0), "AM to PM: drawn again");
        assert!(a.weather_commit(13.0));
        assert!(!mk().weather_commit(13.0), "no chain, no draw");
    }

    #[test]
    fn copy_profiles_use_the_default_keyframes() {
        const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        if let Some(u) = units(&vfs, "def/climate.sii").iter().find(|u| u.name == "climate.desert") {
            eprintln!("desert attributes: {:?}", u.attributes.iter().map(|a| a.0.as_str()).collect::<Vec<_>>());
        }
        assert_eq!(keyframe_source(&vfs, "default").as_deref(), Some("default"));
        for n in ["desert", "arid", "arid_hot", "hot"] {
            assert_eq!(keyframe_source(&vfs, n).as_deref(), Some("default"), "{n}");
            assert_eq!(Climate::load(&vfs, n).profiles.len(), Climate::load(&vfs, "default").profiles.len(), "{n}");
        }
        assert_eq!(keyframe_source(&vfs, "nowhere"), None);
    }

    #[test]
    fn moon_follows_the_ecliptic_rule_rows() {
        // Behaviour rows (spec render-frame.md RA4-M1, oracle rd-a4-moon): clock hour, game minute, day, elevation, azimuth output.
        let text = include_str!("../tests/data/rd-a4-moon.tsv");
        let lat = 34.8049f32.to_radians();
        let (mut n, mut worst_el, mut worst_az) = (0, 0f32, 0f32);
        for l in text.lines().skip(1) {
            let c: Vec<&str> = l.split('\t').collect();
            let (h, gm, day): (f32, f64, f32) = (c[0].parse().unwrap(), c[1].parse().unwrap(), c[4].parse().unwrap());
            let (el_w, az_w): (f32, f32) = (c[8].parse().unwrap(), c[9].parse().unwrap());
            let (az, el, _) = moon_at(h, gm, day, lat);
            // The stock output is map north minus the angle measured from north through east.
            let az_out = (-az).rem_euclid(std::f32::consts::TAU);
            let d_az = (az_out - az_w + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            worst_el = worst_el.max((el - el_w).abs());
            worst_az = worst_az.max(d_az.abs());
            n += 1;
        }
        assert_eq!(n, 192);
        assert!(worst_el < 1e-4 && worst_az < 1e-4, "worst el {worst_el} az {worst_az}");
    }

    #[test]
    fn one_pm_is_the_measured_sun() {
        let (az, el) = sun_angles(13.0);
        assert!((az - 193.0).abs() < 3.0 && (el - 78.75).abs() < 0.3, "{az} {el}");
    }

    /// Spec render-frame.md 9.8c G4 worked values at Barstow; the old fitted sun (latitude 34.6, noon 12.792) gave -0.4 degrees at 20:00.
    #[test]
    fn barstow_sun_follows_the_stock_rule() {
        for (clock, want) in [(19.5, 7.7), (20.0, 2.1), (20.25, -0.6), (21.0, -8.4), (23.0, -25.0)] {
            let el = sun_angles(clock).1;
            assert!((el - want).abs() < 0.3, "{clock}: {el} want {want}");
        }
    }

    #[test]
    fn numbers_read_hex_floats_and_tuples() {
        assert_eq!(numbers("(&3f800000, 2, 0.5)"), Some(vec![1.0, 2.0, 0.5]));
        assert_eq!(numbers("\"/a/b.tobj\""), None);
        assert_eq!(Clock::parse("19:30"), Some(19.5));
    }

    /// The list-and-sort pick `around` replaced (kept here to check the one-pass one against).
    fn around_sorted(c: &Climate, elevation: f32, rising: bool) -> Option<(&str, &str, f32)> {
        let side = if rising { 1 } else { -1 };
        let mut list: Vec<&Profile> = c.profiles.iter().filter(|p| p.direction == side || p.direction == 0).collect();
        list.sort_by(|a, b| a.elevation.total_cmp(&b.elevation));
        let (first, last) = (*list.first()?, *list.last()?);
        if elevation <= first.elevation {
            return Some((first.name.as_str(), first.name.as_str(), 0.0));
        }
        if elevation >= last.elevation {
            return Some((last.name.as_str(), last.name.as_str(), 0.0));
        }
        let i = list.partition_point(|p| p.elevation <= elevation);
        let (a, b) = (list[i - 1], list[i]);
        Some((a.name.as_str(), b.name.as_str(), (elevation - a.elevation) / (b.elevation - a.elevation).max(1e-6)))
    }

    // sky-weather-complete S2-S4: a redraw takes keyframe weight x climate weight; a zero sum keeps the entry.
    #[test]
    fn redraw_draws_by_weight() {
        let mut values = HashMap::new();
        values.insert("weight".to_string(), vec![vec![3.0], vec![3.0], vec![1.0]]);
        let p = Profile { name: "k".into(), elevation: 89.0, direction: 0, values, strings: HashMap::new() };
        let mut c = Climate { profiles: vec![p], variant: 0, weights: vec![1.0, 0.0, 1.0], ..Default::default() };
        assert!(!c.redraw(13.0, 0)); // first entry again
        assert!(c.redraw(13.0, u32::MAX)); // last entry
        assert_eq!(c.variant, 2);
        c.weights = vec![0.0; 3];
        assert!(!c.redraw(13.0, 0));
        assert_eq!(c.variant, 2);
    }

    /// G12-CLEAR-FLAG (spec FJb, FJc): the clear-only flag is true only in buckets 2, 9, 12, 16, 22, 29, 31 of the 32-day cycle.
    #[test]
    fn clear_only_flag_follows_the_stock_day_table() {
        // Spec FJd worked rows (zones off, zone term -60).
        assert!(!clear_only_flag(0, -60));
        assert!(!clear_only_flag(780, -60));
        assert!(clear_only_flag(2220, -60));
        assert!(clear_only_flag(2220 + 1439, -60));
        assert!(!clear_only_flag(2220 + 1440, -60));
        let on: Vec<usize> = (0..32).filter(|d| clear_only_flag(1440 * (*d as i64 + 32) - 660, -60)).collect();
        assert_eq!(on, vec![2, 9, 12, 16, 22, 29, 31]);
        // The cycle repeats every 32 days.
        assert!(clear_only_flag(2220 + 46080, -60));
    }

    /// G12-CLEAR-FLAG: on a flagged day the nice file draws only clear entries below 1 degree; on an unflagged day it draws by weight.
    #[test]
    fn flagged_day_restricts_night_keyframes_to_clear_entries() {
        struct Last;
        impl SkyRng for Last {
            fn pick(&mut self, _kf: usize, _w: &[u32], count: usize) -> Option<usize> {
                Some(count - 1)
            }
            fn uniform(&mut self) -> f32 {
                0.9
            }
        }
        let prof = |el: f32| {
            let mut values = HashMap::new();
            values.insert("stability".to_string(), vec![vec![0.0]; 6]);
            values.insert("weight".to_string(), vec![vec![1.0]; 6]);
            Profile { name: "k".into(), elevation: el, direction: 1, values, strings: HashMap::new() }
        };
        let mk = || Climate { profiles: vec![prof(-10.0), prof(20.0)], clear_count: 2, weights: vec![1.0; 6], ..Default::default() };
        let (mut flagged, mut plain) = (mk(), mk());
        flagged.assign_chain_at(12.0, 2220, &mut Last);
        plain.assign_chain_at(12.0, 0, &mut Last);
        assert_eq!(flagged.kf_entries[0], 1, "below 1 deg: the draw covers only the 2 clear entries");
        assert_eq!(plain.kf_entries[0], 5, "unflagged day: the whole set");
    }

    #[test]
    fn around_picks_as_the_sorted_list_did() {
        let p = |name: &str, elevation: f32, direction: i32| Profile { name: name.into(), elevation, direction, values: HashMap::new(), strings: HashMap::new() };
        // Out of order, both sides, ties on one elevation.
        let c = Climate {
            profiles: vec![
                p("top", 89.0, 0),
                p("r20", 20.0, 1),
                p("s20", 20.0, -1),
                p("r6a", 6.0, 1),
                p("r6b", 6.0, 1),
                p("bottom", -40.0, 0),
                p("s0", 0.0, -1),
                p("r40", 40.0, 1),
                p("bottom2", -40.0, 0),
            ],
            variant: 0,
            weights: Vec::new(),
            ..Default::default()
        };
        for rising in [true, false] {
            for el in [-90.0, -40.0, -39.0, -1.0, 0.0, 3.0, 6.0, 6.5, 20.0, 33.0, 40.0, 88.0, 89.0, 95.0] {
                let got = c.around(el, rising).map(|(a, b, w)| (a.name.as_str(), b.name.as_str(), w));
                assert_eq!(got, around_sorted(&c, el, rising), "elevation {el} rising {rising}");
            }
        }
        assert!(Climate::default().around(10.0, true).is_none());
    }
}

#[cfg(test)]
mod sunpost_tests {
    use super::*;

    const MIX_BLOOM: &str = include_str!("../tests/data/sunpost-mix-bloom.tsv");
    const MIX_MISC: &str = include_str!("../tests/data/sunpost-mix-misc.tsv");

    fn rows(tsv: &str) -> Vec<Vec<&str>> {
        tsv.lines().skip(1).filter(|l| !l.is_empty()).map(|l| l.split('\t').collect()).collect()
    }
    fn f(s: &str) -> f32 {
        s.parse().unwrap()
    }
    /// Relative tolerance (spec: the game's log/exp carry about 3e-6), tiny absolute slack for zeros.
    fn near(got: f32, want: f32, rel: f32) -> bool {
        (got - want).abs() <= rel * want.abs().max(got.abs()) + 1e-30
    }

    fn check_mix(tsv: &str) -> usize {
        let mut n = 0;
        for r in rows(tsv) {
            assert_eq!(r.len(), 52, "columns");
            let v: Vec<f32> = r.iter().map(|s| f(s)).collect();
            let pair = |i: usize| (v[1 + 2 * i], v[2 + 2 * i]);
            let mk = |sel: fn((f32, f32)) -> f32| SunPost {
                bloom_threshold: sel(pair(0)),
                bloom_limit: sel(pair(1)),
                bloom_intensity: sel(pair(2)),
                bloom_standard_deviation: sel(pair(3)),
                dof_start: sel(pair(4)),
                dof_transition: sel(pair(5)),
                dof_filter_size: sel(pair(6)),
                color_balance: [sel(pair(7)), sel(pair(8)), sel(pair(9))],
                color_saturation: sel(pair(10)),
                low_intensity_minimum: sel(pair(11)),
                low_intensity_maximum: sel(pair(12)),
                low_intensity_color: [sel(pair(13)), sel(pair(14)), sel(pair(15))],
                lightning_intensity: sel(pair(16)),
            };
            let m = SunPost::mix(&mk(|p| p.0), &mk(|p| p.1), v[0]);
            let got = [
                m.bloom_threshold, m.bloom_limit, m.bloom_intensity, m.bloom_standard_deviation, m.dof_start,
                m.dof_transition, m.dof_filter_size, m.color_balance[0], m.color_balance[1], m.color_balance[2],
                m.color_saturation, m.low_intensity_minimum, m.low_intensity_maximum, m.low_intensity_color[0],
                m.low_intensity_color[1], m.low_intensity_color[2], m.lightning_intensity,
            ];
            for (i, g) in got.iter().enumerate() {
                let want = v[35 + i];
                let rel = if i < 3 { 1e-5 } else { 1e-6 };
                assert!(near(*g, want, rel), "row {n} field {i}: got {g} want {want} (t={})", v[0]);
            }
            n += 1;
        }
        n
    }

    #[test]
    fn s2a_s2b_mix_bloom_rows() {
        assert_eq!(check_mix(MIX_BLOOM), 8640);
    }
    #[test]
    fn s2_mix_misc_rows() {
        assert_eq!(check_mix(MIX_MISC), 1792);
    }
    #[test]
    fn s2_clamp_t_and_zero_endpoint() {
        let a = SunPost { bloom_threshold: 0.0, ..Default::default() };
        let b = SunPost { bloom_threshold: 0.001, ..Default::default() };
        assert!(near(SunPost::mix(&a, &b, -0.5).bloom_threshold, LOG_FLOOR, 1e-5));
        assert!(near(SunPost::mix(&a, &b, 1.5).bloom_threshold, 0.001, 1e-5));
        assert!(near(SunPost::mix(&a, &b, f32::NAN).bloom_threshold, LOG_FLOOR, 1e-5));
        assert!(near(SunPost::mix(&a, &b, 0.5).bloom_threshold, 3.4285417e-21, 1e-5));
    }
    #[test]
    fn s3a_g_bloom_multiplies_intensity() {
        let p = SunPost { bloom_intensity: 0.2, bloom_standard_deviation: 3.0, ..Default::default() };
        let q = p.with_cvars(&BloomCvars { bloom: 2.5, ..Default::default() });
        assert_eq!(q.bloom_intensity, 0.5);
        assert_eq!(q.bloom_standard_deviation, 3.0, "override off keeps the keyframe width");
    }
    #[test]
    fn s3b_override_replaces_and_clamps_width() {
        let p = SunPost { bloom_standard_deviation: 3.0, ..Default::default() };
        let w = |sd: f32| p.with_cvars(&BloomCvars { bloom: 1.0, override_on: true, standard_deviation: sd }).bloom_standard_deviation;
        assert_eq!(w(0.5), 0.5);
        assert_eq!(w(0.0), 0.1);
        assert_eq!(w(10.0), 6.0);
        assert_eq!(BloomCvars::default().standard_deviation, 0.5);
    }
    #[test]
    fn s5d_stock_low_intensity() {
        assert_eq!(SunPost::default().low_intensity_row(), [1.907349e-9, 10000.0, 0.0, 0.0]);
    }

    /// Up-table rows: flags 1024 = view state present; flags 0 = no state (ERR for bloom/lowint/lowcolor,
    /// zeros for dof/colour grade).
    fn up_rows(tsv: &str, nin: usize, with: impl Fn(&[f32]) -> [f32; 4], no_state_zero: bool) -> usize {
        let mut n = 0;
        for r in rows(tsv) {
            let flags = f(r[0]);
            let ins: Vec<f32> = r[1..=nin].iter().map(|s| f(s)).collect();
            if flags == 0.0 {
                if no_state_zero {
                    assert!(r[nin + 1..].iter().all(|s| f(s) == 0.0));
                } else {
                    assert!(r[nin + 1..].iter().all(|s| *s == "ERR"));
                }
                continue;
            }
            let got = with(&ins);
            for (i, g) in got.iter().enumerate() {
                let want = f(r[nin + 1 + i]);
                assert!(near(*g, want, 1e-6), "{r:?} lane {i}: got {g}");
            }
            n += 1;
        }
        n
    }
    /// G11: at 20:00 (sun about 2 degrees up) and just after sunset (under the horizon, over -7) the light is the sun's own azimuth at 25 degrees.
    #[test]
    fn g11_sun_light_floor_is_25_degrees() {
        let c = Climate::default();
        let mut seen_under = false;
        for h in [20.0_f32, 20.25, 20.5, 20.75, 21.0] {
            let (az, el) = sun_angles(h);
            if !(MOON_PHASE_BELOW..25.0).contains(&el) {
                continue;
            }
            seen_under |= el < 0.0;
            let d = Daylight::at(&c, h, 0.0).light_dir;
            let want = dir(az, 25.0);
            assert!((d - want).length() < 1e-4, "{h} h el {el}: got {d:?} want {want:?}");
        }
        assert!(sun_angles(20.0).1 > 0.0 && sun_angles(20.0).1 < 8.0, "20:00 sun elevation {}", sun_angles(20.0).1);
        assert!(seen_under, "no sample between the horizon and -7 degrees");
    }
    /// G7a / SW-10: grey `sky_color` between the 0 and 6 degree keyframes at t = 0.35 mixes to 0.221 (log2), not the linear 0.257.
    #[test]
    fn g7a_sky_colour_mix_is_log_space() {
        let got = mix_colour([0.1487; 3], [0.4585; 3], 0.35);
        assert!((got[0] - 0.221).abs() < 0.002, "{got:?}");
        assert!((got[0] - got[2]).abs() < 1e-6);
        assert_eq!(mix_colour([0.0; 3], [0.0; 3], 0.5), [0.0; 3]);
        let c = mix_colour([1.0, 0.5, 0.25], [1.0, 0.5, 0.25], 0.3);
        assert!((c[1] - 0.5).abs() < 1e-5 && (c[2] - 0.25).abs() < 1e-5, "{c:?}");
    }
    #[test]
    fn s5a_bloom_row() {
        let n = up_rows(include_str!("../tests/data/sunpost-up-bloom.tsv"), 3, |i| {
            SunPost { bloom_threshold: i[0], bloom_limit: i[1], bloom_intensity: i[2], ..Default::default() }.bloom_row()
        }, false);
        assert_eq!(n, 36);
    }
    #[test]
    fn s5b_dof_row() {
        let n = up_rows(include_str!("../tests/data/sunpost-up-dof.tsv"), 2, |i| {
            SunPost { dof_start: i[0], dof_transition: i[1], ..Default::default() }.dof_row()
        }, true);
        assert_eq!(n, 24);
    }
    #[test]
    fn s5c_color_row() {
        let n = up_rows(include_str!("../tests/data/sunpost-up-colorgrade.tsv"), 4, |i| {
            SunPost { color_balance: [i[0], i[1], i[2]], color_saturation: i[3], ..Default::default() }.color_row()
        }, true);
        assert_eq!(n, 48);
    }
    #[test]
    fn s5d_low_intensity_rows() {
        let n = up_rows(include_str!("../tests/data/sunpost-up-lowint.tsv"), 2, |i| {
            SunPost { low_intensity_minimum: i[0], low_intensity_maximum: i[1], ..Default::default() }.low_intensity_row()
        }, false);
        assert_eq!(n, 15);
    }
    #[test]
    fn s5e_low_color_rows() {
        let n = up_rows(include_str!("../tests/data/sunpost-up-lowcolor.tsv"), 3, |i| {
            SunPost { low_intensity_color: [i[0], i[1], i[2]], ..Default::default() }.low_color_row()
        }, false);
        assert_eq!(n, 12);
    }
}

/// STUB (G12-SKY-W-SRC, blocked: what sets the nice-to-bad weight in a clear stock session is not found, spec render-frame.md 9.11 W2):
/// the measured weights, 0 at 13:00, 0.0346 at 20:00, 0.039 at 23:00, joined linearly and held outside. Not a derived rule.
pub fn stub_weight(hours: f32) -> f32 {
    const KEYS: [(f32, f32); 3] = [(13.0, 0.0), (20.0, 0.0346), (23.0, 0.039)];
    let h = hours.rem_euclid(24.0);
    if h <= KEYS[0].0 {
        return KEYS[0].1;
    }
    for k in KEYS.windows(2) {
        if h <= k[1].0 {
            return k[0].1 + (k[1].1 - k[0].1) * (h - k[0].0) / (k[1].0 - k[0].0);
        }
    }
    KEYS[2].1
}

#[cfg(test)]
mod stub_weight_tests {
    /// G12-SKY-W stub: the three measured weights of spec 9.11 W2.
    #[test]
    fn stub_weight_hits_the_measured_rows() {
        for (h, w) in [(13.0, 0.0), (20.0, 0.0346), (23.0, 0.039)] {
            assert!((super::stub_weight(h) - w).abs() < 1e-6, "{h}");
        }
    }
}

/// G12-SKY-STRIP (spec render-frame.md 9.13 SS2): the tone-map pass's luminance-gated desaturation.
#[cfg(test)]
mod low_light_tests {
    use super::*;

    const ROW: [f32; 4] = [1.907349e-9, 10000.0, 0.0, 0.0];
    const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 0.0];
    fn luma(c: [f32; 3]) -> f32 {
        0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
    }
    fn ratio(c: [f32; 3]) -> f32 {
        c[0].max(c[1]).max(c[2]) / c[0].min(c[1]).min(c[2])
    }

    /// SS2a/SS2b: stock's chase-corner pixel (HDR 2.45e-6, 4.5e-6, 9.5e-6, ratio 3.9) leaves the stage at (4.3, 4.4, 4.6)e-6.
    #[test]
    fn ss2_corner_becomes_nearly_grey() {
        let c = [2.45e-6, 4.5e-6, 9.5e-6];
        let o = low_light_desaturate(c, ROW, WHITE);
        assert!((luma(o) / luma(c) - 1.0).abs() < 1e-4, "luma kept");
        for (got, want) in o.iter().zip([4.3e-6, 4.4e-6, 4.6e-6]) {
            assert!((got / want - 1.0).abs() < 0.03, "{o:?}");
        }
        assert!(ratio(o) < 1.1, "{o:?}");
    }

    /// SS2b: the open-sky pixel (luma 1.36e-5, t 0.136) leaves at (12.5, 13.6, 17.2)e-6, ratio 1.38 (inputs are the pre-image of that row).
    #[test]
    fn ss2_open_sky_keeps_a_little_blue() {
        let c = [5.5e-6, 13.5e-6, 40.0e-6];
        let o = low_light_desaturate(c, ROW, WHITE);
        for (got, want) in o.iter().zip([12.5e-6, 13.6e-6, 17.2e-6]) {
            assert!((got / want - 1.0).abs() < 0.03, "{o:?}");
        }
        assert!(ratio(o) < 1.4 && ratio(o) > 1.3, "{o:?}");
    }

    /// SS2b: luma 1e-4 and over (day, dusk) is untouched, black stays black.
    #[test]
    fn ss2_day_and_dusk_unchanged() {
        for c in [[0.2, 0.3, 0.5], [1e-4, 1e-4, 1e-4], [3e-5, 1.5e-4, 2e-4], [0.5, 0.01, 0.0]] {
            let o = low_light_desaturate(c, ROW, WHITE);
            if luma(c) >= 1e-4 {
                for i in 0..3 {
                    assert!((o[i] / c[i].max(1e-30) - 1.0).abs() < 1e-5 || c[i] == 0.0, "{c:?} -> {o:?}");
                }
            }
        }
        assert_eq!(low_light_desaturate([0.0; 3], ROW, WHITE), [0.0; 3]);
    }

    /// The stage is wired: the hour's rows are the stock row, and `tonemap` reads them before the exposure multiply.
    #[test]
    fn rows_reach_tonemap() {
        let d = Daylight::at(&Climate::default(), 23.0, 0.0);
        assert_eq!(d.low_light[0], ROW);
        assert_eq!(d.low_light[1], WHITE);
        let g = include_str!("../shaders/common.glsl");
        let tm = &g[g.find("vec3 tonemap(vec3 c)").unwrap()..];
        let (read, expo) = (tm.find("F.low_light[0]").expect("tonemap never reads the row"), tm.find("c *= F.sun_color.w").unwrap());
        assert!(read < expo, "desaturation must come before exposure");
    }
}

/// G12-SKY-COLOR and G12-SKY-W-SRC (spec render-frame.md 9.13 KS4): the keyframe side and the `w` ramp after a launch-time clock set.
#[cfg(test)]
mod evening_set_tests {
    use super::*;
    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

    /// KS4e rows (seconds after the set, w) read from the stock game; the +469 s row is the clamp.
    const W_ROWS: [(f32, f32); 12] = [(8.0, 0.035), (14.0, 0.0519), (16.0, 0.0574), (94.0, 0.2426), (95.0, 0.2433), (100.0, 0.2558), (189.0, 0.465), (190.0, 0.4744), (201.0, 0.4945), (284.0, 0.6925), (379.0, 0.917), (469.0, 0.9992)];

    #[test]
    fn w_ramp_hits_the_stock_rows() {
        for (t, w) in W_ROWS {
            let got = sky_w_ramp(t);
            assert!((got - w).abs() < 0.006, "+{t} s: {got} vs stock {w}");
        }
        assert_eq!(sky_w_ramp(10_000.0), 1.0);
    }

    /// With the weight left to the ramp, the age an evening set has is what picks `w`; a day set keeps the stub (0 at 13:00).
    #[test]
    fn w_comes_from_the_age_after_an_evening_set() {
        let mut c = Climate::default();
        c.note_clock_set(23.0);
        c.sky_age = Some(95.0);
        assert!((c.sky_weight(23.0) - 0.2433).abs() < 0.006);
        c.sky_age = Some(16.0);
        assert!((c.sky_weight(23.0) - 0.0555).abs() < 0.006);
        c.note_clock_set(13.0);
        assert_eq!(c.sky_weight(13.0), stub_weight(13.0));
        // The pinned weight (OTS_SKY_W) still wins.
        c.note_clock_set(23.0);
        c.weight = Some(0.5);
        assert_eq!(c.sky_weight(23.0), 0.5);
    }

    #[test]
    fn side_follows_the_set() {
        let mut c = Climate::default();
        assert!(!c.rising_at(23.0), "no set: the sun's own (setting) side at 23:00");
        c.note_clock_set(20.0);
        assert!(c.rising_at(23.0) && c.rising_at(21.0));
        c.note_clock_hours(23.9);
        c.note_clock_hours(3.0);
        assert!(c.rising_at(3.0), "the state survives midnight");
        c.note_clock_hours(15.0);
        assert!(!c.rising_at(15.0), "natural passage into the afternoon: old rule (natural flip clock unread, G12-SKY-COLOR)");
        c.note_clock_set(19.9);
        assert!(!c.rising_at(19.9), "unmeasured evening hours before 20:00 keep the old rule");
    }

    /// Stock rows at 23:00, entry 1: sky_color red 7.953e-4 (rising night keyframes, KS1), stars_color 5.066e-3 at w 0 (KS2).
    #[test]
    fn night_set_reads_the_rising_keyframes() {
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = Climate::load(&vfs, "default");
        c.variant = 1;
        c.weight = Some(0.0);
        let before = c.sky_at(23.0);
        c.note_clock_set(23.0);
        let after = c.sky_at(23.0);
        assert!((after.sky_color[0] / 7.953e-4 - 1.0).abs() < 0.01, "{:?}", after.sky_color);
        assert!((after.sky_color[2] / 2.533e-3 - 1.0).abs() < 0.01, "{:?}", after.sky_color);
        assert!((after.stars_color / 5.066e-3 - 1.0).abs() < 0.01, "{}", after.stars_color);
        assert!(before.sky_color[0] > after.sky_color[0] * 1.05, "the setting side is the old, brighter one: {:?}", before.sky_color);
        // A day set changes nothing.
        let mut d = Climate::load(&vfs, "default");
        d.variant = 1;
        d.weight = Some(0.0);
        let day = d.sky_at(13.0).sky_color;
        d.note_clock_set(13.0);
        assert_eq!(d.sky_at(13.0).sky_color, day);
    }

    /// KS4f row 22:56 (a launch set, +16 s: w .0593): stars_color 5.069e-3, sky_color (7.173e-4, 1.465e-3, 2.466e-3), entry 1. The check of
    /// G12-SKY-COLOR / G12-SKY-W-SRC through the sampler the app calls; the ramp reads the age of the stock capture (w 0.0593 is age 17.2 s here).
    #[test]
    fn stock_row_2256_through_the_sampler() {
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = Climate::load(&vfs, "default");
        c.variant = 1;
        c.weight = None;
        c.note_clock_set(22.0 + 56.0 / 60.0);
        c.sky_age = Some(17.2);
        let s = c.sky_at(22.0 + 56.0 / 60.0);
        assert!((s.sky_w - 0.0593).abs() < 0.006, "w {}", s.sky_w);
        assert!((s.stars_color / 5.069e-3 - 1.0).abs() < 0.03, "stars {}", s.stars_color);
        for (g, w) in s.sky_color.iter().zip([7.173e-4, 1.465e-3, 2.466e-3]) {
            // Red reads +6.0% (ours 7.60e-4): the stock rows scatter 7.12e-4 to 7.46e-4 across sets at w near 0.06, cause unread (the sun elevation is known to about 1 degree, KS4c).
            assert!((g / w - 1.0).abs() < 0.07, "{:?}", s.sky_color);
        }
    }
}

/// G12-SKY-KF-CHAIN (spec render-frame.md FH): one entry per keyframe, chained by the previous keyframe's stability.
#[cfg(test)]
mod kf_chain_tests {
    use super::*;
    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

    /// The oracle's draw stub: at call k the draw is entry (5k+3) mod 13.
    struct Pinned;

    impl SkyRng for Pinned {
        fn pick(&mut self, kf: usize, _weights: &[u32], _count: usize) -> Option<usize> {
            Some((5 * kf + 3) % 13)
        }
        fn uniform(&mut self) -> f32 {
            0.5
        }
    }

    /// Oracle row (A:/dev/wts-re/oracle/proof/ocv-clim-skychain.tsv, nice stability data): draw k gives (5k+3) mod 13, the pair kf 10 / kf 11
    /// is held with stored entries 4 and 6. Rising -4, 0, 6, 10 deg keyframes inherit, kf 12 draws fresh.
    #[test]
    fn oracle_row_through_the_pass() {
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let c = Climate::load(&vfs, "default");
        assert_eq!(c.profiles.len(), 34);
        let mut stored = vec![0; 34];
        stored[10] = 4;
        stored[11] = 6;
        assign_entries(&c.profiles, &mut stored, [Some(10), Some(11)], &c.weights, None, &mut Pinned);
        let want = [3, 8, 0, 5, 10, 2, 7, 12, 12, 12, 4, 6, 11, 3, 8, 0, 5, 10, 2, 7, 12, 4, 9, 1, 1, 11, 11, 11, 11, 5, 10, 2, 7, 12];
        assert_eq!(stored, want);
    }

    /// 20:00 fog with keyframes 8 and 9 (0 and 6 deg rising) both at entry 0: start 90.35 m, density 0.001866 at p 0.3238 (FHe; stock
    /// 90.67 / 0.001867, not tuned to it).
    #[test]
    fn fog_at_2000_with_both_keyframes_at_entry_zero() {
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = Climate::load(&vfs, "default");
        c.note_clock_set(20.0);
        c.kf_entries = vec![0; c.profiles.len()];
        // The hour whose sun is at the stock pair fraction 0.3238 (1.943 degrees on the 0 to 6 degree pair; the 20:00 sun here is a little higher).
        let (mut lo, mut hi) = (19.0f32, 21.0f32);
        for _ in 0..40 {
            let mid = (lo + hi) / 2.0;
            if sun_angles(mid).1 > 0.3238 * 6.0 { lo = mid } else { hi = mid }
        }
        let at = (lo + hi) / 2.0;
        let d = Daylight::at(&c, at, 5.0);
        assert!((d.fog_curve[0] - 90.35).abs() < 0.1, "start {}", d.fog_curve[0]);
        assert!((d.sky_fog_density - 0.001866).abs() < 0.000003, "density {}", d.sky_fog_density);
        // A pair that mixes two entries differs from either alone (FHa).
        let (a, b, _) = c.around(sun_angles(at).1, true).unwrap();
        let (ia, ib) = (c.profiles.iter().position(|p| std::ptr::eq(p, a)).unwrap(), c.profiles.iter().position(|p| std::ptr::eq(p, b)).unwrap());
        c.kf_entries[ib] = 11;
        let mixed = Daylight::at(&c, at, 5.0);
        assert_ne!(mixed.fog_curve[0], d.fog_curve[0], "kf {ia} at entry 0 and kf {ib} at entry 11");
    }

    /// The pass keeps the held pair, inherits only when the previous stability is 1, and runs again when the half of the day flips.
    #[test]
    fn held_pair_stability_and_half_day_rerun() {
        let prof = |elev: f32, stab: f32| {
            let mut values = HashMap::new();
            values.insert("weight".to_string(), vec![vec![1.0]; 4]);
            values.insert("stability".to_string(), vec![vec![stab]; 4]);
            Profile { name: "k".into(), elevation: elev, direction: 1, values, strings: HashMap::new() }
        };
        struct Seq(u32);
        impl SkyRng for Seq {
            fn pick(&mut self, kf: usize, _weights: &[u32], _count: usize) -> Option<usize> {
                Some(kf % 4 + self.0 as usize)
            }
            fn uniform(&mut self) -> f32 {
                0.25
            }
        }
        let profiles = vec![prof(-10.0, 0.0), prof(-4.0, 1.0), prof(0.0, 1.0), prof(10.0, 0.0), prof(20.0, 0.0)];
        let mut stored = vec![9, 9, 9, 9, 9];
        assign_entries(&profiles, &mut stored, [None, None], &[], None, &mut Seq(0));
        // kf0 draws 0; kf1 follows kf0 (stability 0) so draws 1; kf2 inherits kf1's 1 (stability 1); kf3 inherits (1) from kf2; kf4 draws 0 (kf3 stability 0).
        assert_eq!(stored, vec![0, 1, 1, 1, 0]);
        // Keeping kf2 and kf3: they stay at their stored entry; kf4 sees kf3's stability 0 and draws.
        let mut stored = vec![9, 9, 2, 3, 9];
        assign_entries(&profiles, &mut stored, [Some(2), Some(3)], &[], None, &mut Seq(0));
        assert_eq!(stored, vec![0, 1, 2, 3, 0]);
        // An entry that is not valid at the keyframe is not inherited.
        let mut stored = vec![0, 7, 9, 9, 9];
        assign_entries(&profiles[..3], &mut stored, [Some(0), Some(1)], &[], None, &mut Seq(0));
        assert_eq!(stored[2], 2, "entry 7 does not exist at kf 2: the draw");
    }

    /// G10-FOG-KF (spec FId): fog start and density are the mix of keyframe 8 and keyframe 9 (0 and 6 deg rising) at their own entries at the
    /// pair fraction p of the sun's elevation. Rows are derived from the file data (offsets 79.483 / 113.053, density 0.0020446 - p x 5.04e-4).
    #[test]
    fn fog_rows_follow_the_pair_fraction_and_the_entry() {
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = Climate::load(&vfs, "default");
        c.note_clock_set(20.0);
        let fog_at_p = |c: &Climate, p: f32| {
            let (mut lo, mut hi) = (19.0f32, 21.0f32);
            for _ in 0..40 {
                let mid = (lo + hi) / 2.0;
                if sun_angles(mid).1 > p * 6.0 { lo = mid } else { hi = mid }
            }
            let d = Daylight::at(c, (lo + hi) / 2.0, 5.0);
            (d.fog_curve[0], d.sky_fog_density)
        };
        for e in [9, 0, 8, 10] {
            c.kf_entries = vec![e; 34];
            for (p, start, dens) in [(0.0290, 80.46, 0.002031), (0.0236, 80.28, 0.002033), (0.333, 90.67, 0.0018608), (0.533, 97.40, 0.0017585)] {
                let (s, d) = fog_at_p(&c, p);
                assert!((s - start).abs() < 0.05, "entry {e} p {p}: start {s} want {start}");
                assert!((d - dens).abs() < 0.00001, "entry {e} p {p}: density {d} want {dens}");
            }
        }
        c.kf_entries = vec![1; 34];
        let (s, _) = fog_at_p(&c, 0.333);
        assert!(s < 40.0, "entry 1 is the old wrong answer: {s}");
    }
}

#[cfg(test)]
mod spot_tests {
    use super::*;

    fn low() -> SpotLight {
        SpotLight { forward: Vec3::NEG_Z, right: Vec3::X, up: Vec3::Y, range: 80.0, tan_h: 0.6370703, aspect: 2.0, ..Default::default() }
    }

    fn eval(rows: [[f32; 4]; 4], d: Vec3) -> [f32; 4] {
        rows.map(|r| r[0] * d.x + r[1] * d.y + r[2] * d.z + r[3])
    }

    /// RA5-4 worked row (oracle `headlight-proj`): low beam, identity pose, point (5, -1, -20) gives
    /// r = (12.151573, 16.860629, 20, 40), (u, v) = (0.303789, 0.421516), forward 20 m.
    #[test]
    fn rows_match_the_worked_row() {
        let r = eval(low().rows(), Vec3::new(5.0, -1.0, -20.0));
        for (a, b) in r.iter().zip([12.151573, 16.860629, 20.0, 40.0]) {
            assert!((a - b).abs() < 1e-3, "{r:?}");
        }
        assert!(((r[0] / r[3]) - 0.303789).abs() < 1e-5 && ((r[1] / r[3]) - 0.421516).abs() < 1e-5);
    }

    /// Oracle matrix entries: m00 -1.5696856 (= -1/t), m11 3.1393712 (aspect 2), a flipped record has +1.5696856, a bias moves r2 only.
    #[test]
    fn rows_flip_and_bias() {
        let mut l = low();
        let r = l.rows();
        assert!((r[0][0] - -1.5696856).abs() < 1e-5 && (r[1][1] - 3.1393712).abs() < 1e-5);
        l.mirror = true;
        assert!((l.rows()[0][0] - 1.5696856).abs() < 1e-5);
        l.bias = 1.1;
        let e = eval(l.rows(), Vec3::new(0.0, 0.0, -20.0));
        assert!((e[2] - 18.9).abs() < 1e-4 && (e[3] - 40.0).abs() < 1e-4);
    }

    /// The cone edge x = t|z| maps to u = 0 or 1, y = t|z|/aspect to v = 0 or 1.
    #[test]
    fn the_cone_edge_spans_the_mask() {
        let t = 0.6370703;
        let r = eval(low().rows(), Vec3::new(t * 10.0, t * 5.0, -10.0));
        assert!((r[0] / r[3]).abs() < 1e-5 && ((r[1] / r[3]) - 1.0).abs() < 1e-5);
    }

    /// RA5-3: the pyramid's base radius 56.981 m lies inside the bounding sphere.
    #[test]
    fn the_bound_holds_the_pyramid() {
        let (c, r) = low().bound();
        let corner = Vec3::new(0.6370703 * 80.0, 0.6370703 * 80.0 / 2.0, -80.0);
        assert!((corner - c).length() <= r + 1e-3 && c.length() <= r);
    }
    /// Climate-env T3 and 11.1: the profile offset is added to the keyframe value at its sky entry; the bad list's offset index
    /// starts after the nice list's entries and a short list repeats its last entry. Desert noon: nice 31 + 6 = 37, bad 28 + 6 = 34.
    #[test]
    fn air_temperature_adds_the_profile_offset() {
        let kf = |t: f32| {
            let mut values = HashMap::new();
            values.insert("temperature".to_string(), vec![vec![t]]);
            values.insert("high_elevation".to_string(), vec![vec![89.0]]);
            Profile { name: "noon".into(), elevation: 89.0, direction: 0, values, strings: HashMap::new() }
        };
        let bad = Climate { profiles: vec![kf(28.0)], temperatures: vec![6.0], ..Default::default() };
        let mut c = Climate { profiles: vec![kf(31.0)], temperatures: vec![6.0], bad: Some(Box::new(bad)), ..Default::default() };
        assert_eq!(c.air_temperature(12.8, None), Some(37.0));
        assert_eq!(c.air_temperature(12.8, Some(0)), Some(34.0));
        c.temperatures.clear();
        assert_eq!(c.air_temperature(12.8, None), Some(31.0), "no copy: the list is not applied");
    }

    // climate-env 11.2: the side is the wrapped solar hour, not the evening-set override of the sky side.
    #[test]
    fn air_temperature_side_ignores_evening_set() {
        let kf = |t: f32, el: f32, dir: i32| {
            let mut values = HashMap::new();
            values.insert("temperature".to_string(), vec![vec![t]]);
            Profile { name: "k".into(), elevation: el, direction: dir, values, strings: HashMap::new() }
        };
        // Rising keyframe 10 C and setting keyframe 20 C, both at 45 degrees: the sun is below 45 degrees at 08:00 (rising side).
        let mut c = Climate { profiles: vec![kf(10.0, 45.0, 1), kf(20.0, 45.0, -1)], ..Default::default() };
        let morning = c.air_temperature(8.0, None);
        c.evening_set = Some(std::time::Instant::now());
        assert!(c.rising_at(8.0) && c.rising_at(18.0), "the override holds the sky side rising");
        assert_eq!(c.air_temperature(8.0, None), morning);
        assert_eq!(c.air_temperature(8.0, None), Some(10.0), "morning uses the rising keyframe");
        assert_eq!(c.air_temperature(18.0, None), Some(20.0), "evening uses the setting keyframe even with evening_set on");
    }
}
