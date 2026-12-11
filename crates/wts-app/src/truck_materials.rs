//! The materials of a moving object (the truck, its trailer). Moved out of truck_model.rs unchanged
//! (split-hot); `use super::*` brings in the loader's imports and helpers.

#[allow(unused_imports)]
use super::*;

/// The materials of a moving object (the truck, its trailer): the world's
/// reading of each file plus what paint, glass, reflections and lamps need.
pub(in super::super) struct Materials {
    paint: Vec3,
    /// Material files whose normal map reads the third UV set (nmap_uv.rs).
    pub(in super::super) third: std::collections::HashSet<String>,
    /// The paint job's mask sheet, when it has one (paint_job.rs).
    pub(in super::super) mask: Option<super::super::paint_job::PaintMask>,
    /// The paint job's own flip colour and strength, replacing the material's (spec 8.1).
    pub(in super::super) flip: super::super::paint_job::FlipFields,
    /// The cab's glowing materials are lit with the lights off too ([`backlight_always`]).
    pub(in super::super) backlight_always: bool,
    /// The files come from another game than the world (teaser.rs): texture keys must not meet the world's.
    pub(in super::super) foreign: bool,
    materials: Vec<SharedMaterial>,
    material_at: HashMap<String, u32>,
    texture_of: Vec<Option<String>>,
    /// The second layer of each material (`oclu`, lamp mask), a `.tobj` path.
    mask_of: Vec<Option<String>>,
    /// The normal map of each material (`tsnmap` family, `texture_nmap`), a `.tobj` path.
    nmap_of: Vec<Option<String>>,
    effects: BTreeMap<String, u32>,
}

/// What [`Materials::finish`] hands back.
pub(in super::super) struct Finished {
    pub materials: Vec<SharedMaterial>,
    pub textures: usize,
    pub texture_bytes: usize,
    /// Effect name and how many materials use it.
    pub effects: BTreeMap<String, u32>,
}

impl Materials {
    /// `paint` is the paint job's `base_color`.
    pub(in super::super) fn new(paint: Vec3) -> Materials {
        Materials { paint, third: Default::default(), mask: None, flip: Default::default(), backlight_always: false, foreign: false, materials: Vec::new(), material_at: HashMap::new(), texture_of: Vec::new(), mask_of: Vec::new(), nmap_of: Vec::new(), effects: BTreeMap::new() }
    }

    /// The number of the material file `path`, read on first use.
    pub(in super::super) fn index(&mut self, vfs: &Vfs, path: &str) -> u32 {
        let (paint, backlight_always, foreign) = (self.paint, self.backlight_always, self.foreign);
        let Materials { materials, material_at, texture_of, mask_of, nmap_of, effects, .. } = self;
        if let Some(i) = material_at.get(path) {
            return *i;
        }
        // A license plate material carries its side after a `#` (plates.rs): same file, its own picture.
        let (file_path, plate) = path.split_once('#').map_or((path, None), |(p, s)| (p, s.strip_prefix("plate:")));
        let mut info = material_info(vfs, file_path);
        if let Some(side) = plate {
            info.texture = Some(format!("/play/plate/{side}.tobj"));
        }
        let file = Material::load(vfs, file_path).ok();
        let effect = file.as_ref().map_or_else(|| "(unreadable)".into(), |m| m.effect.clone());
        let has = |part: &str| effect.split('.').any(|p| p == part);
        let (glass, painted, lamp) = (has("glass"), has("truckpaint"), has("lamp"));
        // The dash computer and GPS screens bind a placeholder picture ("DASHBOARD", "GPS") that the
        // game paints its live UI over. Until that UI is drawn they are dark screens (docs/truck-model.md).
        let screen = info.texture.as_deref().is_some_and(|t| t.ends_with("/truck/share/dashboard.tobj") || t.ends_with("/truck/share/gps.tobj"));
        let dash = screen && !foreign && super::super::dash::enabled() && info.texture.as_deref().is_some_and(|t| t.ends_with("/truck/share/dashboard.tobj"));
        let gps = screen && !foreign && super::super::gps::enabled() && info.texture.as_deref().is_some_and(|t| t.ends_with("/truck/share/gps.tobj"));
        let tint = if dash || gps { [1.0; 3] } else if screen { [0.0; 3] } else if painted { (Vec3::from_array(info.tint) * paint).to_array() } else { info.tint };
        // What the effect needs beyond `dif.spec` (docs/materials.md sections 3.4, 4.7, 4.17,
        // 4.18 and 4.19; names and attributes from SCS Blender Tools `eut2/*/__init__.py`
        // and the SCS modding wiki's "Supported shaders" page).
        let attr = |keys: &[&str]| keys.iter().find_map(|k| file.as_ref().and_then(|m| m.attribute(k)));
        let three = |keys: &[&str], d: [f32; 3]| attr(keys).filter(|v| v.len() >= 3).map_or(d, |v| [v[0], v[1], v[2]]);
        let one = |keys: &[&str], d: f32| attr(keys).and_then(|v| v.first().copied()).unwrap_or(d);
        let (base_kind, slots) = effect_kind(&effect);
        let (kind, second) = if glass {
            (FX_GLASS, None)
        } else if painted {
            (FX_PAINT, None)
        } else if lamp {
            (FX_LAMP, Some("texture_mask"))
        } else if base_kind == FX_OCLU {
            (FX_OCLU, Some(slots[0]))
        } else {
            (FX_DIF, None)
        };
        let mut k = [0u32; 3];
        if glass || painted || effect.contains(".add.env") {
            // Vehicle parts see the vehicle environment; a material that names one of the game's blurred
            // reflection cubes (`fuzzy_reflection`, `soft_reflection`, `brushed_reflection` ...) sees it blurred.
            let mut flags = ENV_ON | ENV_VEHICLE;
            if file.as_ref().and_then(|m| m.texture("texture_reflection")).is_some_and(|t| ["fuzzy", "soft", "brushed", "blurr"].iter().any(|w| t.contains(w))) {
                flags |= ENV_SOFT;
            }
            if has("nofresnel") {
                flags |= ENV_NOFRESNEL;
            }
            if glass || painted {
                flags |= ENV_SCHLICK;
            }
            if painted || has("weight") {
                flags |= ENV_WEIGHT;
            }
            let mut env = three(&["env_factor"], [1.0; 3]);
            let mut fresnel = attr(&["fresnel"]).filter(|v| v.len() >= 2).map_or([0.2, 0.9], |v| [v[0], v[1]]);
            if glass {
                env = env.map(|e| e * 0.5);
                fresnel[0] = attr(&["fresnel"]).and_then(|v| v.first().copied()).unwrap_or(0.07);
            }
            if painted {
                // Truck paint takes a Fresnel bias of 0.035 (behaviour spec of the stock game, measured on the
                // Peterbilt 389 paint, whose file says 0.2, 0.9); the material's own bias when its scale is -1
                // (SCS Blender Tools `eut2/parameters.py`, `get_fresnel_truckpaint`).
                fresnel[0] = if fresnel[1] == -1.0 { fresnel[0] } else { 0.035 };
            }
            let mut t = three(&["glass_tint_color", "tint"], [1.0; 3]);
            let mut t_a = one(&["glass_tint_opacity", "tint_opacity"], 0.0);
            if painted && has("flipflake") && self.mask.as_ref().is_none_or(|m| m.flipflake) {
                // Flip-flake: the flip colour (times diffuse) and flip_strength (defaults from the effect's input list).
                flags |= ENV_FLIP;
                t = (Vec3::from_array(self.flip.color.map_or_else(|| three(&["flip_color"], [0.0, 0.0, 1.0]), |c| c.to_array())) * Vec3::from_array(info.tint)).to_array();
                t_a = self.flip.strength.unwrap_or_else(|| one(&["flip_strength"], 0.27));
            }
            k = pack_env(env, flags, fresnel, [t[0], t[1], t[2], t_a]);
        }
        // Glass, paint and lamps have a highlight though their names carry no `spec` part.
        let specular = if glass || painted || lamp { three(&["specular"], [0.0; 3]) } else { info.specular };
        let mut shading = SharedShading { kind, layers: [None, None, None], nmap_uv: 0, add_ambient: one(&["add_ambient", "additional_ambient"], info.add_ambient), specular, shininess: info.shininess, k, n: [0; 2] };
        // Paint mask (spec paint-and-lift-axle 1.2): the colours go in premultiplied by the diffuse; flip-flake keeps its own k.
        let flipped = k[0] & wts_render::gpu_types::ENV_FLIP != 0;
        // Airbrush with flip-flake (spec effects/truckpaint.md 2 and 4): the mask is applied after the flip colour. A colormask with flip-flake is not in the spec table.
        let paint_mask = if painted && !info.hidden && (!flipped || self.mask.as_ref().is_some_and(|m| m.airbrush)) { self.mask.clone() } else { None };
        let mut mask_flags = 0u32;
        if let Some(pm) = &paint_mask {
            let d = Vec3::from_array(info.tint);
            let pk = |c: Vec3| wts_render::gpu_types::pack_paint((c * d).to_array());
            if !flipped {
                shading.n = [pk(pm.colors[0]), pk(pm.colors[1])];
                shading.k[2] = pk(pm.colors[2]);
            }
            mask_flags = wts_render::gpu_types::MAT_PAINTMASK | if pm.airbrush { wts_render::gpu_types::MAT_AIRBRUSH } else { 0 } | if pm.alt_uv { wts_render::gpu_types::MAT_ALTUV } else { 0 };
        }
        let (nmap, nmap_uv) = (has("tsnmap") || has("tsnmapuv") || has("tsnmapcalc"), has("tsnmapuv"));
        *effects.entry(effect).or_default() += 1;
        // Night lighting hook (docs/day-night.md): a glowing material.s `luminance_night`, for the shader.
        let glows = info.flags & wts_render::gpu_types::MAT_GLOW != 0;
        let lum_night = if glows { one(&["luminance_night"], 0.0).clamp(0.0, 255.0) as u32 } else { 0 };
        // By day: `luminance_output` in nits, stored over 10 (the W900's gauges and screens carry 2000).
        let lum_day = if glows { (one(&["luminance_output"], 0.0) / 10.0).clamp(0.0, 255.0) as u32 } else { 0 };
        // Bit 512 (`MAT_GLOW_ON` in common.glsl): lit with the lights off too. A screen always is.
        let glow_on = if glows && screen { 512 } else if glows && backlight_always { 4096 } else { 0 };
        // The truck's own copy: the same file in a streamed sector is read without these extras.
        let key = path_hash(&format!("/play/truck/{path}#paint{paint:?}{:?}{}", self.flip, paint_mask.as_ref().map_or(String::new(), |m| m.tag())));
        materials.push(SharedMaterial { key, flags: info.flags | (info.flags & wts_render::gpu_types::MAT_GLOW) << 3 | glow_on | mask_flags | lum_night << 16 | lum_day << 24, tint, texture: None, hidden: info.hidden, shading });
        // Mirrors hook (mirrors.rs): mirror glass shows the mirror view, not its placeholder texture.
        let mirror = super::super::mirrors::kind_of(info.texture.as_deref()).filter(|_| !info.hidden && super::super::mirrors::enabled());
        if let (Some(kind), Some(m)) = (mirror, materials.last_mut()) {
            (m.flags, m.shading.k) = (wts_render::gpu_types::MAT_MIRROR, [kind, 0, 0]);
        }
        mask_of.push(if let Some(pm) = &paint_mask { Some(pm.sheet.trim_start_matches('/').to_string()) } else if info.hidden { None } else { second.and_then(|s| file.as_ref().and_then(|m| m.texture(s))).map(str::to_string) });
        // Normal maps (behaviour specs effects/tsnmap.md, tsnmapuv.md). `tsnmapuv` reads its own UV set; which
        // one the piece's texture-coordinate mask names is not routed yet, so it takes UV set 1. `WTS_NMAP=0`: off.
        nmap_of.push(if info.hidden || mirror.is_some() || !nmap || !nmap_on() { None } else { file.as_ref().and_then(|m| m.texture("texture_nmap")).map(str::to_string) });
        if let (true, Some(m)) = (nmap_uv, materials.last_mut()) {
            m.shading.nmap_uv = if self.third.contains(path) { 2 } else { 1 };
        }
        texture_of.push(if info.hidden || mirror.is_some() { None } else { info.texture });
        material_at.insert(path.to_string(), materials.len() as u32 - 1);
        materials.len() as u32 - 1
    }

    /// Reads every texture on the jobs and hands the materials over.
    pub(in super::super) fn finish(self, vfs: &Vfs, jobs: &Jobs, notes: &mut Vec<String>) -> Finished {
        let Materials { mut materials, texture_of, mask_of, nmap_of, effects, foreign, .. } = self;
        let mut tobjs: Vec<String> = texture_of.iter().chain(&mask_of).chain(&nmap_of).flatten().cloned().collect();
        tobjs.sort();
        tobjs.dedup();
        let loaded: Vec<Result<CookedTexture>> = jobs.map(&tobjs, 1, &|t| match t.strip_prefix("/play/plate/") {
            // Plate pictures and the dash screen are made here, not read (plates.rs, dash.rs).
            Some(side) => Ok(super::super::plates::texture_kind(vfs, side.starts_with("front"), if side.starts_with("trailer") { "trailer" } else { "truck" })),
            None if t.ends_with("/truck/share/dashboard.tobj") && super::super::dash::enabled() && !foreign => Ok(super::super::dash::placeholder()),
            None if t.ends_with("/truck/share/gps.tobj") && super::super::gps::enabled() && !foreign => Ok(super::super::gps::placeholder()),
            None => texture(vfs, t),
        });
        let mut textures: HashMap<&str, SharedTexture> = HashMap::new();
        let mut texture_bytes = 0usize;
        for (path, t) in tobjs.iter().zip(loaded) {
            match t {
                Ok(t) => {
                    texture_bytes += t.bytes();
                    let key = if foreign { path_hash(&format!("/play/other-game{path}")) } else if path.ends_with("/truck/share/dashboard.tobj") && super::super::dash::enabled() { super::super::dash::key() } else if path.ends_with("/truck/share/gps.tobj") && super::super::gps::enabled() { super::super::gps::key() } else { path_hash(path) };
                    textures.insert(path, SharedTexture { key, tex: Arc::new(t) });
                }
                Err(e) => notes.push(format!("{path}: texture not loaded ({e:#})")),
            }
        }
        for (((m, t), mask), nmap) in materials.iter_mut().zip(&texture_of).zip(&mask_of).zip(&nmap_of) {
            m.texture = t.as_deref().and_then(|t| textures.get(t)).cloned();
            m.shading.layers[2] = nmap.as_deref().and_then(|t| textures.get(t)).cloned();
            m.shading.layers[0] = mask.as_deref().and_then(|t| textures.get(t)).cloned();
            // An `oclu` material whose occlusion map will not load draws its base alone.
            if m.shading.layers[0].is_none() && m.shading.kind == FX_OCLU {
                m.shading.kind = FX_DIF;
            }
        }

        Finished { materials, textures: textures.len(), texture_bytes, effects }
    }
}

/// Env `WTS_NMAP=0`: the truck's normal maps are left out (read once).
fn nmap_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("WTS_NMAP").map_or(true, |v| v.trim() != "0"))
}
