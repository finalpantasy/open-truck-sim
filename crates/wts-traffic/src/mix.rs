//! Which vehicle a spawn makes: stock vehicle choice (spec `traffic.md` 3.6, part A 5, 18.9, 18.15.1).
//!
//! - Types: `def/vehicle/traffic_vehicle_type.sii`; a type's list is its storage file (`storage_path`, else
//!   `def/vehicle/traffic_storage_<type>.sii`), the `traffic_vehicle` units in file order.
//! - Variants (a unit listed in another's `variant[]`, or with `base`) leave the list and join their base's variant
//!   list. The rest is shuffled once with a fixed-seed xorshift128 (18.15.1).
//! - Weights per country: the country's `country_traffic_info` spawn_ratio, else the vehicle's own, else 0.
//! - Pick: r in [0, W) picks an entry; if it fails the filters, walk +1 or -1 (random, wrapping) over non-zero
//!   entries to the first that passes.
//! - Filters: every `spawn_condition` passes and the rule's tags hold (`tag` present, `!tag` absent).
//! - Variant: n passing variants, b = 1 if the base passes and not `prefer_variant`; index floor(r (n + b)).
//! - Paint index round((n - 1) r) with the vehicle's number r (18.9).
//!
//! Conditions ours cannot evaluate yet (no input for them): `sun` and `rain` pass, `weather` passes (ours is
//! always clear), `region` fails. `city` needs the spawn point's city, which the spec does not define; the caller
//! gives none for now, so city-gated vehicles fall back to their base (police) or are skipped (city buses).

use std::collections::HashMap;

use wts_formats::defs::units;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;

/// One `traffic_spawn_condition`.
#[derive(Clone, Debug, PartialEq)]
pub enum Cond {
    /// Patterns against the spawn point's area tags; `none` = the first param was `!`.
    Area { none: bool, patterns: Vec<String> },
    City(Vec<String>),
    Country(Vec<String>),
    Region(Vec<String>),
    /// Params in (start, end) pairs of minutes (`spawn_cond::time_passes`).
    Time(Vec<f32>),
    /// `sun` and `rain` ranges and the `weather` flag; they pass when the context has no such input.
    Sun(Vec<f32>),
    Rain(Vec<f32>),
    Weather(Vec<f32>),
    /// Unknown kinds.
    Pass,
}

/// Where and when a spawn happens.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ctx<'a> {
    /// Country id of the spawn lane (`Edge::country`).
    pub country: u8,
    /// The country's directory name (`california`).
    pub country_name: &'a str,
    pub city: Option<&'a str>,
    /// Game minute of the day.
    pub minute: u16,
    pub area_tags: &'a [String],
    /// Sun elevation, rain, and (state is bad, transition toward bad): None when the caller has no such input.
    pub sun: Option<f32>,
    pub rain: Option<f32>,
    pub weather: Option<(bool, bool)>,
}

#[derive(Clone, Debug)]
pub struct Vehicle {
    /// `traffic.accord`.
    pub unit: String,
    pub tags: Vec<String>,
    pub conds: Vec<Cond>,
    pub variants: Vec<u32>,
    pub prefer_variant: bool,
    pub own_ratio: Option<f32>,
    pub colors: u32,
}

#[derive(Clone, Debug, Default)]
pub struct VType {
    /// `car`, `truck_light`.
    pub name: String,
    /// `car`, `truck`, `bus`, `tram`, `train`.
    pub speed_class: String,
    /// Base vehicles (indices into [`Mix::vehicles`]) in the shuffled order.
    pub list: Vec<u32>,
    /// Per country id: the weight of each list entry.
    weights: HashMap<u8, Vec<f32>>,
}

/// The vehicle a spawn makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pick {
    pub vtype: u16,
    /// Index into [`Mix::vehicles`]: the variant when one was chosen.
    pub vehicle: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Mix {
    pub vehicles: Vec<Vehicle>,
    pub types: Vec<VType>,
    by_type: HashMap<String, u16>,
    /// Country id to its directory name (`california`).
    pub countries: HashMap<u8, String>,
}

/// The fixed-seed shuffle of 18.15.1: xorshift128 from (x, y, z, w), j = floor(n u / 2^32), swap i and j.
pub fn shuffle<T>(list: &mut [T]) {
    let (mut x, mut y, mut z, mut w): (u32, u32, u32, u32) = (0x2E35_D5FF, 0x33FC_90BE, 0x2FA7_84AE, 0x4920_D57F);
    let n = list.len();
    for i in 0..n {
        let t = x ^ (x << 11);
        x = y;
        y = z;
        z = w;
        w = w ^ (w >> 19) ^ t ^ (t >> 8);
        let j = ((n as u64 * u64::from(w)) >> 32) as usize;
        list.swap(i, j);
    }
}

/// `*` any run, `?` any one character, whole string, case-sensitive (train-spawning.md 4).
pub fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0usize, 0usize, None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

fn clean(v: &str) -> String {
    v.split('#').next().unwrap_or("").trim().trim_matches('"').to_string()
}

impl Cond {
    fn parse(u: &Unit) -> Cond {
        let strs: Vec<String> = u.all("str_param").map(clean).collect();
        let nums: Vec<f32> = u.all("num_param").filter_map(|v| clean(v).parse().ok()).collect();
        match u.get("type").map(clean).as_deref() {
            Some("area") => {
                let none = strs.first().is_some_and(|s| s == "!");
                Cond::Area { none, patterns: strs.into_iter().skip(usize::from(none)).collect() }
            }
            Some("city") => Cond::City(strs),
            Some("country") => Cond::Country(strs),
            Some("region") => Cond::Region(strs),
            Some("time") => Cond::Time(nums),
            Some("sun") => Cond::Sun(nums),
            Some("rain") => Cond::Rain(nums),
            Some("weather") => Cond::Weather(nums),
            _ => Cond::Pass,
        }
    }

    /// traffic-complete 7.3 (spawn conditions; ours has no sun, rain, weather or region input).
    pub fn passes(&self, ctx: &Ctx) -> bool {
        match self {
            Cond::Area { none: true, patterns } => !patterns.iter().any(|p| ctx.area_tags.iter().any(|t| glob(p, t))),
            Cond::Area { none: false, patterns } => patterns.iter().any(|p| ctx.area_tags.iter().any(|t| glob(p, t))),
            // traffic-complete 7.3: lists with the `!` negation, the time pairs and the ranges (spawn_cond).
            Cond::City(c) => crate::spawn_cond::list_match(c, ctx.city.as_slice()),
            Cond::Country(c) => crate::spawn_cond::list_match(c, &[ctx.country_name]),
            Cond::Region(c) => crate::spawn_cond::list_match(c, &[]),
            Cond::Time(p) => crate::spawn_cond::time_passes(p, ctx.minute),
            Cond::Sun(p) => ctx.sun.is_none_or(|v| crate::spawn_cond::range_passes(p, v)),
            Cond::Rain(p) => ctx.rain.is_none_or(|v| crate::spawn_cond::range_passes(p, v)),
            Cond::Weather(p) => ctx.weather.is_none_or(|(bad, to_bad)| crate::spawn_cond::weather_passes(p, bad, to_bad)),
            Cond::Pass => true,
        }
    }
}

impl Vehicle {
    fn passes(&self, ctx: &Ctx, plain: &[&str], not: &[&str]) -> bool {
        self.conds.iter().all(|c| c.passes(ctx)) && plain.iter().all(|t| self.tags.iter().any(|x| x == t)) && !not.iter().any(|t| self.tags.iter().any(|x| x == t))
    }

    /// The paint index for vehicle number r (18.9): round((n - 1) r).
    pub fn color(&self, r: f32) -> usize {
        if self.colors == 0 { 0 } else { (((self.colors - 1) as f32 * r) + 0.5).floor() as usize }
    }
}

impl Mix {
    pub fn load(vfs: &Vfs) -> Mix {
        let mut mix = Mix::default();
        let mut index: HashMap<String, u32> = HashMap::new();
        for t in units(vfs, "def/vehicle/traffic_vehicle_type.sii").iter().filter(|u| u.kind == "traffic_vehicle_type") {
            let name = t.name.rsplit('.').next().unwrap_or("").to_string();
            let path = t.get("storage_path").map(clean).filter(|p| !p.is_empty()).unwrap_or_else(|| format!("def/vehicle/traffic_storage_{name}.sii"));
            let file = units_with_parts(vfs, path.trim_start_matches('/'));
            let conds: HashMap<&str, Cond> = file.iter().filter(|u| u.kind == "traffic_spawn_condition").map(|u| (u.name.as_str(), Cond::parse(u))).collect();
            let mut all: Vec<u32> = Vec::new();
            for u in file.iter().filter(|u| u.kind == "traffic_vehicle") {
                if let Some(&i) = index.get(&u.name) {
                    all.push(i);
                    continue;
                }
                let v = Vehicle {
                    unit: u.name.clone(),
                    tags: u.all("tags").map(clean).collect(),
                    conds: u.all("spawn_condition").filter_map(|c| conds.get(clean(c).as_str()).cloned()).collect(),
                    variants: Vec::new(),
                    prefer_variant: u.get("prefer_variant").is_some_and(|v| clean(v) == "true"),
                    own_ratio: u.get("spawn_ratio").and_then(|v| clean(v).parse().ok()),
                    colors: u.all("color").count() as u32,
                };
                index.insert(u.name.clone(), mix.vehicles.len() as u32);
                all.push(mix.vehicles.len() as u32);
                mix.vehicles.push(v);
            }
            // Variants leave the list for their base's, in the order the list is walked.
            let mut base_of: HashMap<u32, u32> = HashMap::new();
            for u in file.iter().filter(|u| u.kind == "traffic_vehicle") {
                let Some(&b) = index.get(&u.name) else { continue };
                for v in u.all("variant").map(clean) {
                    if let Some(&vi) = index.get(&v) {
                        base_of.entry(vi).or_insert(b);
                    }
                }
                if let Some(&bi) = u.get("base").map(clean).and_then(|n| index.get(&n)) {
                    base_of.entry(b).or_insert(bi);
                }
            }
            let mut list = Vec::new();
            for &i in &all {
                match base_of.get(&i) {
                    Some(&b) if b != i => {
                        if !mix.vehicles[b as usize].variants.contains(&i) {
                            mix.vehicles[b as usize].variants.push(i);
                        }
                    }
                    _ => list.push(i),
                }
            }
            shuffle(&mut list);
            mix.by_type.insert(name.clone(), mix.types.len() as u16);
            mix.types.push(VType { name, speed_class: t.get("speed_class").map(clean).unwrap_or_default(), list, weights: HashMap::new() });
        }
        // Weights per country id.
        let (files, _) = vfs.list("def/country");
        for f in files.iter().filter(|f| f.ends_with(".sii") || f.ends_with(".sui")) {
            let stem = f.rsplit_once('.').map_or(f.as_str(), |x| x.0);
            let Some(id) = units(vfs, &format!("def/country/{f}")).iter().find_map(|u| u.get("country_id").and_then(|v| clean(v).parse::<u8>().ok())) else { continue };
            mix.countries.insert(id, stem.to_string());
            let ratios: HashMap<String, f32> = units_with_parts(vfs, &format!("def/country/{stem}/traffic.sii")).iter().filter_map(|u| Some((clean(u.get("object")?), clean(u.get("spawn_ratio")?).parse().ok()?))).collect();
            for t in &mut mix.types {
                let w = t.list.iter().map(|&i| {
                    let v = &mix.vehicles[i as usize];
                    ratios.get(&v.unit).copied().or(v.own_ratio).unwrap_or(0.0).max(0.0)
                });
                t.weights.insert(id, w.collect());
            }
        }
        mix
    }

    pub fn type_index(&self, name: &str) -> Option<u16> {
        self.by_type.get(name).copied()
    }

    /// The pick of part A 5 for type `vtype` with the rule's tag string `tags` (`urban !large_city`). `r1`, `r2`, `r3`
    /// are uniforms in [0, 1): the weighted draw, the walk direction, the variant draw.
    /// traffic-complete 7.2 (storage pick: weighted start, random direction, walk, variants).
    pub fn pick(&self, vtype: u16, tags: &str, ctx: &Ctx, r1: f32, r2: f32, r3: f32) -> Option<Pick> {
        let t = self.types.get(usize::from(vtype))?;
        // 7.2 item 3: no country found at the spot (country 0) means no table: a uniform start, and (item 5) only entries whose own
        // spawn_ratio is above 0 are tried. A country that is found but has no table gives no vehicle.
        let no_country = ctx.country == 0 && !t.weights.contains_key(&0);
        let uniform: Vec<f32>;
        let weights = match t.weights.get(&ctx.country) {
            Some(w) => w,
            None if no_country => {
                uniform = vec![1.0; t.list.len()];
                &uniform
            }
            None => return None,
        };
        let total: f32 = weights.iter().sum();
        if total <= 0.0 || t.list.is_empty() {
            return None;
        }
        let plain: Vec<&str> = tags.split_whitespace().filter(|x| !x.starts_with('!')).collect();
        let not: Vec<&str> = tags.split_whitespace().filter_map(|x| x.strip_prefix('!')).collect();
        let mut at = 0usize;
        let mut acc = 0.0;
        let r = r1 * total;
        for (k, w) in weights.iter().enumerate() {
            acc += w;
            if r < acc {
                at = k;
                break;
            }
            at = k;
        }
        let n = t.list.len();
        let step = if r2 < 0.5 { 1 } else { n - 1 };
        for k in 0..n {
            let i = (at + k * step) % n;
            if no_country && self.vehicles[t.list[i] as usize].own_ratio.is_none_or(|r| r <= 0.0) || !no_country && k > 0 && weights[i] <= 0.0 {
                continue;
            }
            let base = &self.vehicles[t.list[i] as usize];
            let base_ok = base.passes(ctx, &plain, &not);
            let ok: Vec<u32> = base.variants.iter().copied().filter(|&v| self.vehicles[v as usize].passes(ctx, &plain, &not)).collect();
            if !base_ok && ok.is_empty() {
                continue;
            }
            let b = usize::from(base_ok && !base.prefer_variant);
            let idx = ((r3 * (ok.len() + b) as f32) as usize).min(ok.len() + b - 1);
            let vehicle = if idx < ok.len() { ok[idx] } else { t.list[i] };
            return Some(Pick { vtype, vehicle });
        }
        None
    }
}


/// Files `<stem>.<part>.sii` beside `<stem>.sii` (27.54: the def file header's rule for added files), in name order. The match
/// stops at the dot, so `traffic_storage_truck` does not take `traffic_storage_truck_custom`.
fn part_files(files: &[String], stem: &str) -> Vec<String> {
    let mut out: Vec<String> = files.iter().filter(|f| f.strip_prefix(stem).is_some_and(|r| r.starts_with('.') && r.ends_with(".sii") && r.len() > 4)).cloned().collect();
    out.sort();
    out
}

/// The units of `path` and of all its part files (27.54); a type with no base file, only parts, still gets its units.
fn units_with_parts(vfs: &Vfs, path: &str) -> Vec<Unit> {
    let path = path.trim_start_matches('/');
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = file.strip_suffix(".sii").unwrap_or(file);
    let mut out = units(vfs, path);
    let (files, _) = vfs.list(dir);
    for f in part_files(&files, stem) {
        out.extend(units(vfs, &format!("{dir}/{f}")));
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shuffle_is_fixed() {
        let mut a: Vec<u32> = (0..10).collect();
        shuffle(&mut a);
        let mut b: Vec<u32> = (0..10).collect();
        shuffle(&mut b);
        assert_eq!(a, b);
        let mut s = a.clone();
        s.sort();
        assert_eq!(s, (0..10).collect::<Vec<_>>());
        assert_ne!(a, (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn glob_matches_whole_strings() {
        assert!(glob("comp*", "company"));
        assert!(glob("c?mpany", "company"));
        assert!(!glob("comp", "company"));
        assert!(glob("*", ""));
    }

    #[test]
    fn area_none_passes_without_tags() {
        let c = Cond::Area { none: true, patterns: vec!["plane".into()] };
        assert!(c.passes(&Ctx::default()));
        let tags = vec!["plane".to_string()];
        assert!(!c.passes(&Ctx { area_tags: &tags, ..Ctx::default() }));
        let any = Cond::Area { none: false, patterns: vec!["company".into()] };
        assert!(!any.passes(&Ctx::default()));
    }

    #[test]
    fn time_wraps_past_midnight() {
        // traffic-complete 7.3
        let c = Cond::Time(vec![1320.0, 360.0]);
        assert!(c.passes(&Ctx { minute: 1400, ..Ctx::default() }));
        assert!(c.passes(&Ctx { minute: 100, ..Ctx::default() }));
        assert!(!c.passes(&Ctx { minute: 720, ..Ctx::default() }));
    }

    #[test]
    fn paint_ends_have_half_weight() {
        let v = Vehicle { unit: String::new(), tags: vec![], conds: vec![], variants: vec![], prefer_variant: false, own_ratio: None, colors: 6 };
        assert_eq!(v.color(0.0), 0);
        assert_eq!(v.color(0.09), 0);
        assert_eq!(v.color(0.11), 1);
        assert_eq!(v.color(0.95), 5);
    }

    fn mix_of(n: usize, weights: Vec<f32>) -> Mix {
        let vehicles = (0..n).map(|i| Vehicle { unit: format!("v{i}"), tags: vec![if i == 1 { "urban".into() } else { "x".into() }], conds: vec![], variants: vec![], prefer_variant: false, own_ratio: None, colors: 1 }).collect();
        let mut t = VType { name: "car".into(), speed_class: "car".into(), list: (0..n as u32).collect(), weights: HashMap::new() };
        t.weights.insert(1, weights);
        Mix { vehicles, types: vec![t], by_type: HashMap::new(), countries: HashMap::new() }
    }

    #[test]
    fn weighted_pick_and_walk_to_a_passing_neighbour() {
        // traffic-complete 7.2 (weighted start, walk to a passing neighbour); traffic-complete 7 (vehicle pick)
        let m = mix_of(3, vec![1.0, 1.0, 2.0]);
        let ctx = Ctx { country: 1, ..Ctx::default() };
        assert_eq!(m.pick(0, "", &ctx, 0.1, 0.0, 0.0).unwrap().vehicle, 0);
        assert_eq!(m.pick(0, "", &ctx, 0.3, 0.0, 0.0).unwrap().vehicle, 1);
        assert_eq!(m.pick(0, "", &ctx, 0.9, 0.0, 0.0).unwrap().vehicle, 2);
        // Only v1 carries `urban`: from v2 the walk goes +1 (wrap to v0, fails) then v1.
        assert_eq!(m.pick(0, "urban", &ctx, 0.9, 0.0, 0.0).unwrap().vehicle, 1);
        assert_eq!(m.pick(0, "!x", &ctx, 0.9, 0.9, 0.0).unwrap().vehicle, 1);
        assert!(m.pick(0, "nothing", &ctx, 0.5, 0.0, 0.0).is_none());
        assert!(m.pick(0, "", &Ctx { country: 2, ..Ctx::default() }, 0.5, 0.0, 0.0).is_none());
    }


    #[test]
    fn a_spot_with_no_country_picks_uniformly_among_entries_with_their_own_ratio_27_44() {
        // traffic-complete 7.2 items 3 and 5: no country at the spot (country 0): no table, start floor(N r), walk, only entries
        // whose own spawn_ratio is above 0. Stock spawned 62 vehicles per 300 s on such a lane (27.43 B, country 0 in the map data).
        let mut m = mix_of(3, vec![1.0, 1.0, 1.0]);
        m.vehicles[1].own_ratio = Some(1.0);
        m.vehicles[0].own_ratio = Some(0.0);
        let none = Ctx { country: 0, ..Ctx::default() };
        assert_eq!(m.pick(0, "", &none, 0.1, 0.0, 0.0).unwrap().vehicle, 1, "start 0 has ratio 0: the walk goes on to entry 1");
        assert_eq!(m.pick(0, "", &none, 0.9, 0.0, 0.0).unwrap().vehicle, 1, "start 2 has no ratio: wraps to 0 (0) and on to 1");
        assert_eq!(m.pick(0, "", &none, 0.5, 0.9, 0.0).unwrap().vehicle, 1, "start 1, walking down");
        m.vehicles[1].own_ratio = None;
        assert!(m.pick(0, "", &none, 0.5, 0.0, 0.0).is_none(), "no entry with a ratio: no vehicle");
        assert!(m.pick(0, "", &Ctx { country: 2, ..Ctx::default() }, 0.5, 0.0, 0.0).is_none(), "a country without a table still gives none");
    }
    #[test]
    fn variants_follow_prefer_variant() {
        let mut m = mix_of(3, vec![1.0, 0.0, 0.0]);
        m.vehicles[0].variants = vec![2];
        m.types[0].list = vec![0, 1];
        m.types[0].weights.insert(1, vec![1.0, 0.0]);
        let ctx = Ctx { country: 1, ..Ctx::default() };
        assert_eq!(m.pick(0, "", &ctx, 0.0, 0.0, 0.2).unwrap().vehicle, 2);
        assert_eq!(m.pick(0, "", &ctx, 0.0, 0.0, 0.8).unwrap().vehicle, 0);
        m.vehicles[0].prefer_variant = true;
        assert_eq!(m.pick(0, "", &ctx, 0.0, 0.0, 0.8).unwrap().vehicle, 2);
    }
}

#[cfg(test)]
mod spawn_cond_wiring {
    use super::*;

    #[test]
    fn city_and_country_lists_use_the_negation_and_region_has_no_input() {
        // traffic-complete 7.3 through Cond::passes: "!" first entry negates; an empty list fails.
        let ctx = Ctx { country_name: "california", city: Some("barstow"), ..Ctx::default() };
        assert!(Cond::City(vec!["barstow".into()]).passes(&ctx));
        assert!(!Cond::City(vec!["!".into(), "barstow".into()]).passes(&ctx));
        assert!(Cond::City(vec!["!".into(), "reno".into()]).passes(&ctx));
        assert!(!Cond::City(vec![]).passes(&ctx));
        assert!(Cond::Country(vec!["cal*".into()]).passes(&ctx));
        assert!(!Cond::Region(vec!["west".into()]).passes(&ctx), "no region input: a positive list fails");
        assert!(Cond::Region(vec!["!".into(), "west".into()]).passes(&ctx), "no region input: a negated list passes");
    }

    #[test]
    fn sun_rain_weather_pass_without_input_and_follow_7_3_with_it() {
        let none = Ctx::default();
        let sun = Cond::Sun(vec![-5.0, 20.0]);
        assert!(sun.passes(&none));
        assert!(sun.passes(&Ctx { sun: Some(10.0), ..none }));
        assert!(!sun.passes(&Ctx { sun: Some(30.0), ..none }));
        assert!(!Cond::Rain(vec![0.5]).passes(&Ctx { rain: Some(0.7), ..none }), "needs two params");
        assert!(Cond::Weather(vec![1.0]).passes(&Ctx { weather: Some((true, false)), ..none }));
        assert!(!Cond::Weather(vec![1.0]).passes(&Ctx { weather: Some((false, false)), ..none }));
    }

    #[test]
    fn time_params_truncate_and_over_1440_fail() {
        assert!(Cond::Time(vec![60.9, 120.2]).passes(&Ctx { minute: 60, ..Ctx::default() }));
        assert!(!Cond::Time(vec![0.0, 1441.0]).passes(&Ctx { minute: 5, ..Ctx::default() }));
    }
}

#[cfg(test)]
mod storage_parts_tests {
    use super::*;

    /// 27.54: a base file name also takes every `<stem>.<part>.sii` beside it (the file header's modder rule); the stem match stops at the dot,
    /// so `truck` does not take `truck_custom`. Parts come in name order.
    #[test]
    fn part_files_follow_the_dot_rule_27_54() {
        let files: Vec<String> = ["traffic_storage_truck.b.sii", "traffic_storage_truck_custom.sii", "traffic_storage_truck.a.sii", "traffic_storage_truck.sii", "traffic_storage_truck.a.sui", "xtraffic_storage_truck.c.sii"].iter().map(|s| (*s).to_string()).collect();
        assert_eq!(part_files(&files, "traffic_storage_truck"), ["traffic_storage_truck.a.sii", "traffic_storage_truck.b.sii"]);
        assert!(part_files(&files, "traffic_storage_bus").is_empty());
    }

    /// 27.54, measured at spot a: the stock east freeway point births heavy `truck` vehicles (21 of 40, s_truck_h); in ours the type `truck` had no
    /// base file, only per-brand parts, so its list was empty and every rule of it (truck_h, truck_u, truck_l; truck_long: truck_d_l) failed the pick.
    /// Reads the player's install (skips when it is not there).
    #[test]
    fn types_with_only_part_files_have_vehicles_27_54() {
        let game = std::path::PathBuf::from(std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into()));
        let Ok(vfs) = Vfs::open(&game) else { return };
        let mix = Mix::load(&vfs);
        for name in ["truck", "truck_long", "car", "truck_heavy"] {
            let t = &mix.types[usize::from(mix.by_type[name])];
            assert!(!t.list.is_empty(), "type {name}: empty storage list");
        }
        // The country table of California counts the oversize part's entries as well as the base file's (7.2: 32 listed objects in two files).
        let cal = mix.countries.iter().find(|(_, n)| n.as_str() == "california").map(|(id, _)| *id).unwrap();
        let t = &mix.types[usize::from(mix.by_type["car"])];
        assert!(t.weights[&cal].iter().any(|w| *w > 0.0));
    }
}
