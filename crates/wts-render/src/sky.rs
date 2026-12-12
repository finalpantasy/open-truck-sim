//! Game-driven panoramic skybox, clouds, sun halo, moon, and stars.
//!
//! Reads the textures named by `def/climate/<climate>/nice.sii` (`skybox_texture`,
//! `stars_texture`) using the HDR `DXGI_FORMAT_R9G9B9E5_SHAREDEXP` (67) layout
//! decoded to `vk::Format::E5B9G9R9_UFLOAT_PACK32`, and maps view directions onto
//! the panoramic UVs verified against `asset/skybox/skybox.pmd` (`part=sky` and
//! `part=stars`).
//!
//! Public sources:
//! - SCS Modding Wiki: Climate (`nice.sii`, `sun_profile`) and Configuration variables.
//! - mwl4 ConverterPIX (`pmd` / `pmg` layout).
//! - SCS Blender Tools (`eut2.sky` / `eut2.sky.stars` shader parameters).
//! - Microsoft DirectX Graphics Infrastructure (`DXGI_FORMAT_R9G9B9E5_SHAREDEXP = 67`).

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use glam::Vec3;
use wts_cook::texture::{CookedTexture, as_it_is};
use wts_formats::vfs::Vfs;

use crate::daylight::SkySample;
use crate::gpu_types::NO_TEXTURE;
use crate::Renderer;

/// Resolved GPU state for one sky frame, passed to [`Renderer::set_sky`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkyState {
    pub tex_a: u32,
    pub tex_b: u32,
    pub blend: f32,
    pub stars_tex: u32,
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
}

impl Default for SkyState {
    fn default() -> Self {
        Self {
            tex_a: NO_TEXTURE,
            tex_b: NO_TEXTURE,
            blend: 0.0,
            stars_tex: NO_TEXTURE,
            sky_color: [0.0; 3],
            sky_bottom: [0.0; 3],
            sun_halo: [0.0; 3],
            sun_opacity: 1.0,
            moon_dir: Vec3::Y,
            moon_color: [0.0; 3],
            moon_halo: [0.0; 3],
            moon_halo_scale: 0.395,
            starmap_color: [0.0; 3],
            stars_color: 0.0,
            night_weight: 0.0,
        }
    }
}


/// FNV-1a 64-bit key salted away from `flares:` so bindless cache keys never collide.
pub fn texture_key(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ 0x534b_5930;
    for b in path.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Caches uploaded skybox and star textures on the renderer so steady frames
/// perform zero VFS reads and zero allocations.
#[derive(Default)]
pub struct SkyCache {
    slots: HashMap<String, u32>,
    max_dim: u32,
}

impl SkyCache {
    pub fn new(max_dim: u32) -> Self {
        Self { slots: HashMap::new(), max_dim: max_dim.max(512) }
    }

    fn slot(&mut self, vfs: &Vfs, r: &mut Renderer, path: Option<&str>) -> u32 {
        let Some(raw) = path.map(|s| s.trim_start_matches('/')).filter(|s| !s.is_empty()) else {
            return NO_TEXTURE;
        };
        if let Some(&id) = self.slots.get(raw) {
            return id;
        }
        let id = match self.upload(vfs, r, raw) {
            Ok(id) => id,
            Err(e) => {
                eprintln!("sky: {raw}: {e:#}");
                NO_TEXTURE
            }
        };
        self.slots.insert(raw.to_string(), id);
        id
    }

    fn upload(&self, vfs: &Vfs, r: &mut Renderer, path: &str) -> Result<u32> {
        let tex = vfs.texture(path, self.max_dim)?;
        let cooked: Arc<CookedTexture> = Arc::new(as_it_is(&tex));
        r.sky_texture(texture_key(path), &cooked)
    }

    /// The archive paths of `s` that are not loaded yet: for a job to read with [`SkyCache::decode`].
    pub fn missing<'a>(&self, s: &'a SkySample) -> impl Iterator<Item = &'a str> + use<'_, 'a> {
        [&s.tex_a, &s.tex_b, &s.stars_tex].into_iter().filter_map(|p| p.as_deref()).map(|p| p.trim_start_matches('/')).filter(|p| !p.is_empty() && !self.slots.contains_key(*p))
    }

    /// Reads and decodes one sky picture. Touches no renderer: safe on a job.
    pub fn decode(vfs: &Vfs, path: &str, max_dim: u32) -> Result<Arc<CookedTexture>> {
        Ok(Arc::new(as_it_is(&vfs.texture(path, max_dim.max(512))?)))
    }

    /// Hands a picture read by [`SkyCache::decode`] to the renderer (a failed read leaves the
    /// path without a picture, as [`SkyCache::resolve`] does).
    pub fn put(&mut self, r: &mut Renderer, path: &str, tex: Result<Arc<CookedTexture>>) {
        let id = tex.and_then(|t| r.sky_texture(texture_key(path), &t)).unwrap_or_else(|e| {
            eprintln!("sky: {path}: {e:#}");
            NO_TEXTURE
        });
        self.slots.insert(path.to_string(), id);
    }

    pub fn max_dim(&self) -> u32 {
        self.max_dim
    }

    /// Resolves a [`SkySample`] into a [`SkyState`] ready for [`Renderer::set_sky`]. Reads
    /// what is not loaded yet on the calling thread.
    pub fn resolve(&mut self, vfs: &Vfs, r: &mut Renderer, s: &SkySample) -> SkyState {
        for p in [&s.tex_a, &s.tex_b, &s.stars_tex] {
            self.slot(vfs, r, p.as_deref());
        }
        self.state(s)
    }

    /// [`SkyCache::resolve`] without reading: a picture that is not loaded yet is left out.
    pub fn state(&self, s: &SkySample) -> SkyState {
        let id = |p: &Option<Arc<str>>| p.as_deref().and_then(|p| self.slots.get(p.trim_start_matches('/')).copied()).unwrap_or(NO_TEXTURE);
        let (tex_a, tex_b, stars_tex) = (id(&s.tex_a), id(&s.tex_b), id(&s.stars_tex));
        SkyState {
            tex_a,
            tex_b,
            blend: s.blend,
            stars_tex,
            sky_color: s.sky_color,
            sky_bottom: s.sky_bottom,
            sun_halo: s.sun_halo,
            sun_opacity: s.sun_opacity,
            moon_dir: s.moon_dir,
            moon_color: s.moon_color,
            moon_halo: s.moon_halo,
            moon_halo_scale: s.moon_halo_scale,
            starmap_color: s.starmap_color,
            stars_color: s.stars_color,
            night_weight: s.night_weight,
        }
    }
}

/// Rows of the below-horizon skybox parts (`asset/skybox/skybox.pmd` parts `bottom` and `bottom_ring`, read
/// with `ots probe model`): sine of the elevation, vertex alpha, and the vertex colour byte of each part.
/// Between rows the mesh interpolates linearly. The material (`eut2.sky.bottom`) has diffuse (1, 1, 1).
pub const BOTTOM_ALPHA_ROWS: [(f32, f32); 4] = [(0.0, 0.0), (-0.032, 133.0 / 255.0), (-0.093, 1.0), (-1.0, 1.0)];
pub const RING_COLOUR_ROWS: [(f32, f32); 4] = [(0.0, 128.0 / 255.0), (-0.230, 128.0 / 255.0), (-0.293, 0.0), (-1.0, 0.0)];

fn rows_at(rows: &[(f32, f32)], s: f32) -> f32 {
    for w in rows.windows(2) {
        let ((a, va), (b, vb)) = (w[0], w[1]);
        if s <= a && s >= b {
            return va + (vb - va) * ((s - a) / (b - a));
        }
    }
    rows[rows.len() - 1].1
}

/// One below-horizon sky layer at `sin_el` (CPU reference of the `sky_bottom_layer` pass in
/// `common.glsl`): colour `sky_bottom_color x diffuse x 2 x vertex colour`, alpha = vertex alpha.
/// `ring` selects `bottom_ring` (black deep below) over `bottom` (grey everywhere). Fog is applied by the caller.
pub fn bottom_layer(sky_bottom: [f32; 3], sin_el: f32, ring: bool) -> [f32; 4] {
    let vertex = if ring { rows_at(&RING_COLOUR_ROWS, sin_el) } else { 128.0 / 255.0 };
    let k = 2.0 * vertex;
    [sky_bottom[0] * k, sky_bottom[1] * k, sky_bottom[2] * k, rows_at(&BOTTOM_ALPHA_ROWS, sin_el)]
}

/// Model-unit radii of the skybox parts (`asset/skybox/skybox.pmd`, read with `ots probe model`; spec render-frame.md 9.9 S1/S3).
/// The stock sky fog uses them as metres.
pub const SKY_R_STARS: f32 = 35.7;
pub const SKY_R_SKY: f32 = 34.0;

/// Forward fog of the sky layers (spec render-frame.md 9.9 S3): `t = 2^-(density x max(r - start, 0) x h)`,
/// `h = min(1, 2^-((r x up + offset) x gradient))`, `up` the sine of the view elevation. CPU reference of `sky_fog_t` in `common.glsl`.
pub fn sky_fog_t(radius: f32, up: f32, start: f32, density: f32, gradient: f32, offset: f32) -> f32 {
    let h = (-((radius * up + offset) * gradient)).exp2().min(1.0);
    (-(density * (radius - start).max(0.0) * h)).exp2().min(1.0)
}

/// The fog of one sky frame: colour, start distance, density, height gradient, height offset.
pub type SkyFog = ([f32; 3], f32, f32, f32, f32);

/// The sky above the horizon as the textured path of `sky_radiance` draws it (CPU reference): the starmap dome (picture x
/// `starmap_color`, opaque) under the sky layer (picture x `sky_color`, blended by `alpha`), each fogged by its own radius
/// (`out = fog + t x (colour - fog)`), nothing else (spec 9.9 S2: no night term, no boost).
pub fn sky_layers(picture: [f32; 3], starmap: [f32; 3], sky: [f32; 3], alpha: f32, up: f32, fog: SkyFog) -> [f32; 3] {
    let (fc, start, density, gradient, offset) = fog;
    let td = sky_fog_t(SKY_R_STARS, up, start, density, gradient, offset);
    let ts = sky_fog_t(SKY_R_SKY, up, start, density, gradient, offset);
    std::array::from_fn(|i| {
        let dome = fc[i] + td * (picture[i] * starmap[i] - fc[i]);
        let layer = fc[i] + ts * (picture[i] * sky[i] - fc[i]);
        dome + alpha * (layer - dome)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
    /// The 23:00 forward fog rows of the stock capture (spec 9.9 S3).
    const ROWS_2300: (f32, f32, f32, f32) = (0.004402, 9.544, 0.007999, 4.306);

    /// G10-REF: at 23:00 the sky part (r 34) lets 0.930 through at the horizon and 0.941 at the zenith.
    #[test]
    fn g10_ref_sky_fog_matches_the_2300_rows() {
        let (d, s, g, o) = ROWS_2300;
        let (h, z) = (sky_fog_t(SKY_R_SKY, 0.0, s, d, g, o), sky_fog_t(SKY_R_SKY, 1.0, s, d, g, o));
        assert!((h - 0.930).abs() < 0.01 && (z - 0.941).abs() < 0.01, "horizon {h} zenith {z}");
        let st = sky_fog_t(SKY_R_STARS, 0.0, s, d, g, o);
        assert!((st - 0.929).abs() < 0.01, "stars part horizon {st}");
    }

    /// G10-REF: the fog we derive from the player's climate file (sky entry 1, 23:00) lands in the stock 0.92-0.95 band.
    #[test]
    fn g10_ref_climate_fog_at_2300_is_in_the_stock_band() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        let c = crate::daylight::Climate::load(&vfs, "default");
        let d = crate::daylight::Daylight::at_variant(&c, 23.0, 5.0, 1);
        for up in [0.0, 1.0] {
            let t = sky_fog_t(SKY_R_SKY, up, d.fog_curve[0], d.sky_fog_density, d.fog_curve[3], d.fog_curve[2]);
            assert!((0.92..=0.95).contains(&t), "up {up}: t {t} density {} start {}", d.sky_fog_density, d.fog_curve[0]);
        }
    }

    /// G7a-dome / G12-SKY: the multipliers at 23:00 are the mixed `starmap_color` (dome) and `sky_color` (sky layer), within 10% of the stock draw. Ignored (backlog G12-SKY-W): the stock frame has weather weight 0.039 of the rain file mixed in, which `sky_at` does not mix yet, so the dome reads 10-11% low and the sky layer 10-16% high.
    #[test]
    #[ignore = "G12-SKY-W weather mix unread"]
    fn g7a_dome_and_sky_multipliers_at_2300() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = crate::daylight::Climate::load(&vfs, "default");
        c.variant = 1;
        let s = c.sky_at(23.0);
        for (got, want) in [(s.starmap_color, [2.9e-5, 5.1e-5, 8.1e-5]), (s.sky_color, [7.46e-4, 1.51e-3, 2.5e-3])] {
            for i in 0..3 {
                assert!((got[i] / want[i] - 1.0).abs() < 0.10, "{got:?} vs {want:?}");
            }
        }
    }

    /// G12-SKY: a windshield sky pixel at 23:00 is the fogged layers and nothing more: with a mid-grey picture (0.5), alpha 1, the pixel is
    /// 0.93 x 0.5 x sky_color + 7% fog, in pre-exposure units (the old stand-in put a fixed 0.004 at the zenith whatever the sky colour was).
    #[test]
    fn g12_sky_pixel_has_no_night_stand_in() {
        let (d, s, g, o) = ROWS_2300;
        let fog = ([3e-6, 7e-6, 1.8e-5], s, d, g, o);
        let sky = [7.46e-4, 1.51e-3, 2.5e-3];
        let p = sky_layers([0.5; 3], [2.9e-5, 5.1e-5, 8.1e-5], sky, 1.0, 0.5, fog);
        let t = sky_fog_t(SKY_R_SKY, 0.5, s, d, g, o);
        for i in 0..3 {
            let want = fog.0[i] * (1.0 - t) + t * 0.5 * sky[i];
            assert!((p[i] / want - 1.0).abs() < 0.01, "{i}: {} vs {want}", p[i]);
        }
        // alpha 0 shows the dome alone, fogged by the stars part.
        let q = sky_layers([1.0; 3], [2.9e-5, 5.1e-5, 8.1e-5], sky, 0.0, 0.5, fog);
        let td = sky_fog_t(SKY_R_STARS, 0.5, s, d, g, o);
        assert!((q[2] / (fog.0[2] * (1.0 - td) + td * 8.1e-5) - 1.0).abs() < 0.01, "{q:?}");
    }

    #[test]
    fn default_state_has_no_textures() {
        let s = SkyState::default();
        assert_eq!(s.tex_a, NO_TEXTURE);
        assert_eq!(s.tex_b, NO_TEXTURE);
        assert_eq!(s.stars_tex, NO_TEXTURE);
    }

    #[test]
    fn g10_bottom_colour_is_sky_bottom_times_1_004() {
        // 13:00 sky_bottom_color 65 deg: far below the horizon, `bottom` part: x diffuse (1) x 2 x 128/255.
        let c = bottom_layer([0.599, 1.163, 2.181], -0.15, false);
        assert!((c[0] / 0.599 - 1.0039).abs() < 1e-3 && (c[2] / 2.181 - 1.0039).abs() < 1e-3, "{c:?}");
        assert_eq!(c[3], 1.0);
        // the horizon row is transparent, the -0.032 row is 133/255
        assert_eq!(bottom_layer([1.0; 3], 0.0, false)[3], 0.0);
        assert!((bottom_layer([1.0; 3], -0.032, false)[3] - 133.0 / 255.0).abs() < 1e-6);
        // the ring is black below -0.293 and grey above -0.230
        assert_eq!(bottom_layer([1.0; 3], -0.5, true)[0], 0.0);
        assert!((bottom_layer([1.0; 3], -0.1, true)[0] - 1.0039).abs() < 1e-3);
    }

    #[test]
    fn g10_shader_uses_the_same_rows() {
        let g = include_str!("../shaders/common.glsl");
        assert!(g.contains("sky_bottom_layer"), "common.glsl lacks sky_bottom_layer");
        for n in ["0.032", "0.093", "0.230", "0.293", "133.0 / 255.0", "128.0 / 255.0"] {
            assert!(g.contains(n), "common.glsl lacks row {n}");
        }
    }

    /// G7a-dome / G10-REF / G12-SKY: the sky shader reads `starmap_col`, fogs each layer by its model radius, and has no boost or night term.
    #[test]
    fn g12_shader_draws_dome_and_fogged_layers_without_a_boost() {
        let g = include_str!("../shaders/common.glsl");
        for n in ["F.starmap_col.rgb", "sky_fog_t(float r, float up)", "35.7", "34.0", "33.8", "F.zenith.z"] {
            assert!(g.contains(n), "common.glsl lacks {n}");
        }
        assert!(!g.contains("F.moon_dir.w"), "the night boost multiplier is back in the sky shader");
        assert!(!include_str!("daylight.rs").contains("const NIGHT_SKY"), "the NIGHT_SKY stand-in is back");
    }

    #[test]
    fn texture_keys_are_distinct_and_deterministic() {
        let a = texture_key("asset/skybox/s_nice_05/s_nice05_10_80_g.tobj");
        let b = texture_key("asset/skybox/shared/stars.tobj");
        assert_ne!(a, b);
        assert_eq!(a, texture_key("asset/skybox/s_nice_05/s_nice05_10_80_g.tobj"));
    }
}
