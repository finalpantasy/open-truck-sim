//! World definitions (`def/world/<stem>.sii` plus every `<stem>.<suffix>.sii`
//! that DLCs add), parsed with `rw_catalog`'s `.sii` reader and resolved
//! through our [`Vfs`] so includes and DLC files come from the same tree.
//!
//! Source (public): the SCS modding wiki pages "Unit (sii) format" and
//! "Definition files".

use std::collections::{BTreeMap, HashMap};

use crate::sii::{self, Unit};
use crate::vfs::Vfs;

/// Parses one `.sii` file, resolving `@include` relative to its folder.
pub fn units(vfs: &Vfs, path: &str) -> Vec<Unit> {
    let Ok(bytes) = vfs.read(path) else { return Vec::new() };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let base = path.trim_matches('/').rsplit_once('/').map_or("", |(d, _)| d).to_string();
    sii::parse(&text, &mut |inc| {
        let target = match inc.strip_prefix('/') {
            Some(a) => a.to_string(),
            None => format!("{base}/{inc}"),
        };
        vfs.read(&target).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
    })
}

/// Units of every `<dir>/<stem>.sii` and `<dir>/<stem>.*.sii`, keyed by the
/// unit name's part after the first dot (the token the map uses).
pub fn definitions(vfs: &Vfs, dir: &str, stem: &str) -> BTreeMap<String, Unit> {
    let (files, _) = vfs.list(dir);
    let mut out = BTreeMap::new();
    for f in files {
        let ok = f.strip_prefix(stem).is_some_and(|rest| rest.starts_with('.') && rest.ends_with(".sii"));
        if ok {
            for u in units(vfs, &format!("{dir}/{f}")) {
                out.insert(u.short_name().to_string(), u);
            }
        }
    }
    out
}

/// The definitions a world build needs, each keyed by map token.
#[derive(Default)]
pub struct WorldDefs {
    pub models: BTreeMap<String, Unit>,
    pub vegetation_models: HashMap<String, Unit>,
    pub vegetation: BTreeMap<String, Unit>,
    pub prefabs: BTreeMap<String, Unit>,
    pub road_looks: BTreeMap<String, Unit>,
    /// `road_material_def` units: the surface texture of a road with an old look, keyed by the road item's `road_material` token.
    pub road_materials: BTreeMap<String, Unit>,
    pub terrain_materials: BTreeMap<String, Unit>,
    pub terrain_profiles: BTreeMap<String, Unit>,
    pub sidewalks: BTreeMap<String, Unit>,
    /// Scenery item definitions: `building_scheme` (building items), `building_model`,
    /// `curve_model` (curve items), `sign` (sign models), `far_model`.
    pub building_schemes: BTreeMap<String, Unit>,
    pub building_models: BTreeMap<String, Unit>,
    pub curve_models: BTreeMap<String, Unit>,
    /// `railing_model` units: the barriers, walls and rails a road carries on its sides.
    pub railing_models: BTreeMap<String, Unit>,
    pub signs: BTreeMap<String, Unit>,
    pub far_models: BTreeMap<String, Unit>,
    pub semaphore_profiles: BTreeMap<String, Unit>,
    pub semaphore_models: BTreeMap<String, Unit>,
}

impl WorldDefs {
    pub fn load(vfs: &Vfs) -> Self {
        wts_trace::zone!("defs load");
        // The definition families are independent reads of the same archives: one thread each.
        std::thread::scope(|s| {
            let d = |stem: &'static str| s.spawn(move || definitions(vfs, "def/world", stem));
            let h_models = d("model");
            let h_vegetation_models = d("vegetation_model");
            let h_vegetation = d("vegetation");
            let h_prefabs = d("prefab");
            let h_road_looks = d("road_look");
            let h_road_materials = d("road_material");
            let h_terrain_materials = d("terrain_material");
            let h_terrain_profiles = d("terrain_profile");
            let h_sidewalks = d("sidewalk");
            let h_building_schemes = d("building_scheme");
            let h_building_models = d("building_model");
            let h_curve_models = d("curve_model");
            let h_railing_models = d("railing");
            let h_signs = d("sign");
            let h_far_models = d("far_model");
            let h_semaphore_profiles = d("semaphore_profile");
            let h_semaphore_models = d("semaphore_model");
            let j = |h: std::thread::ScopedJoinHandle<'_, BTreeMap<String, Unit>>| h.join().expect("definitions thread");
            WorldDefs {
                models: j(h_models),
                vegetation_models: j(h_vegetation_models).into_iter().collect(),
                vegetation: j(h_vegetation),
                prefabs: j(h_prefabs),
                road_looks: j(h_road_looks),
                road_materials: j(h_road_materials),
                terrain_materials: j(h_terrain_materials),
                terrain_profiles: j(h_terrain_profiles),
                sidewalks: j(h_sidewalks),
                building_schemes: j(h_building_schemes),
                building_models: j(h_building_models),
                curve_models: j(h_curve_models),
                railing_models: j(h_railing_models),
                signs: j(h_signs),
                far_models: j(h_far_models),
                semaphore_profiles: j(h_semaphore_profiles),
                semaphore_models: j(h_semaphore_models),
            }
        })
    }

    /// The `.pmd` standing at signal slot `id` under a semaphore profile, if any.
    /// A profile that lists no models uses the one it inherits from. (A profile
    /// that overrides only some slots of its parent is not merged yet: the sii
    /// reader drops array indices.)
    pub fn semaphore_unit(&self, profile: &str, id: u32, state: &str) -> Option<&Unit> {
        self.semaphore_unit_at(profile, id, state, true)
    }

    /// Same as [`semaphore_unit`]. The profile's `model[id]` is taken exactly: an array in a sii file is written
    /// `model: N` (the count) and then `model[0]: ..`, and our sii reader keeps the count as the first value, so it is
    /// dropped (format: the SCS modding wiki "SII Files" array syntax; spec `world-content-2.md` 13.2 item 4).
    pub fn semaphore_unit_exact(&self, profile: &str, id: u32, state: &str) -> Option<&Unit> {
        self.semaphore_unit_at(profile, id, state, true)
    }

    fn semaphore_unit_at(&self, profile: &str, id: u32, state: &str, exact: bool) -> Option<&Unit> {
        let mut unit = self.semaphore_profiles.get(profile)?;
        for _ in 0..8 {
            if unit.all("model").next().is_some() {
                break;
            }
            let parent = unit.get("inherited")?;
            unit = self.semaphore_profiles.get(parent.split_once('.').map_or(parent, |(_, s)| s))?;
        }
        // The index is clamped to the last entry (spec `world-content-2.md` 13.2).
        let all: Vec<&str> = unit.all("model").collect();
        let list: &[&str] = match all.first().and_then(|v| v.trim().parse::<usize>().ok()) {
            Some(_) if exact => &all[1..],
            _ => &all[..],
        };
        let name = list.get(id as usize).or_else(|| list.last())?;
        // The model unit is variant-keyed the same way: `<model>.<state>` first (`.california` heads are the `_ca` models).
        let name = name.trim();
        let variant = format!("{name}.{state}");
        let unit = if state.is_empty() { None } else { self.semaphore_models.get(&variant) };
        unit.or_else(|| self.semaphore_models.get(name))
    }

    pub fn semaphore_pmd(&self, profile: &str, id: u32, state: &str) -> Option<&str> {
        self.semaphore_unit(profile, id, state)?.get("model_desc")
    }

    /// `<token>.<state>` when that profile unit exists, else the plain token (spec `world-content-2.md` 13.1; the fallback
    /// order is inferred from the game's error text). `state` is the country of the nearest city.
    pub fn semaphore_variant(&self, token: &str, state: &str) -> String {
        let v = format!("{token}.{state}");
        if !state.is_empty() && self.semaphore_profiles.contains_key(&v) { v } else { token.to_string() }
    }

    /// Colour variant `index` of a model token: (part name pattern, sRGB colour) pairs. A
    /// `model_def` lists them as `color_variant[]: "name | pattern : r,g,b | ..."` (the
    /// game's own `/def/world/model*.sii` text); the map item picks one by number.
    pub fn model_colors(&self, token: &str, index: usize) -> Vec<(String, [u8; 3])> {
        let Some(line) = self.models.get(token).and_then(|u| u.all("color_variant").filter(|v| v.contains('|')).nth(index)) else { return Vec::new() };
        line.split('|')
            .skip(1)
            .filter_map(|e| {
                let (pattern, rgb) = e.split_once(':')?;
                let c: Vec<u8> = rgb.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                (c.len() == 3).then(|| (pattern.trim().to_string(), [c[0], c[1], c[2]]))
            })
            .collect()
    }

    /// LOD chain of a model token: (distance it starts at, `.pmd`), near first.
    /// Vegetation models give their hi-poly model, then the sprite card.
    pub fn model_lods(&self, token: &str) -> Option<Vec<(f32, String)>> {
        let u = self.models.get(token)?;
        let mut lods = Vec::new();
        if let Some(pmd) = u.get("model_desc") {
            lods.push((0.0, pmd.to_string()));
            let descs: Vec<&str> = u.all("dynamic_lod_desc").filter(|v| v.starts_with('/')).collect();
            let dists: Vec<f32> = u.all("dynamic_lod_dist").filter_map(|v| v.parse().ok()).collect();
            let dists = &dists[dists.len().saturating_sub(descs.len())..];
            for (p, &dist) in descs.iter().zip(dists) {
                lods.push((dist, p.to_string()));
            }
        } else if let Some(v) = u.get("vegetation_model").and_then(|n| self.vegetation_models.get(n.split_once('.').map_or(n, |x| x.1))) {
            if let Some(hi) = v.get("hi_poly_model") {
                lods.push((0.0, hi.to_string()));
            }
        }
        lods.sort_by(|a, b| a.0.total_cmp(&b.0));
        (!lods.is_empty()).then_some(lods)
    }
}
