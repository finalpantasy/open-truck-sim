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

impl SkyState {
    /// The sky dome's brightness multiplier at night: none. The stock sky shader (eut2.sky fragment: material colour x vertex
    /// colour x the forward light multiplier, then fogged) has no night term, so the dome is the texture times the keyframe
    /// `sky_color` times the frame exposure like every other surface (docs/day-night.md 3a). The fitted boost toward a 0.011
    /// on-screen dome is removed.
    pub(crate) fn night_boost(&self, _exposure: f32) -> f32 {
        1.0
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_sky_has_no_boost() {
        let sky = SkyState { sky_color: [0.001; 3], night_weight: 1.0, ..Default::default() };
        assert_eq!(sky.night_boost(1.0), 1.0);
        assert_eq!(sky.night_boost(38.43709), 1.0);
    }

    #[test]
    fn default_state_has_no_textures() {
        let s = SkyState::default();
        assert_eq!(s.tex_a, NO_TEXTURE);
        assert_eq!(s.tex_b, NO_TEXTURE);
        assert_eq!(s.stars_tex, NO_TEXTURE);
        assert_eq!(s.night_boost(1.0), 1.0);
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

    #[test]
    fn texture_keys_are_distinct_and_deterministic() {
        let a = texture_key("asset/skybox/s_nice_05/s_nice05_10_80_g.tobj");
        let b = texture_key("asset/skybox/shared/stars.tobj");
        assert_ne!(a, b);
        assert_eq!(a, texture_key("asset/skybox/s_nice_05/s_nice05_10_80_g.tobj"));
    }
}
