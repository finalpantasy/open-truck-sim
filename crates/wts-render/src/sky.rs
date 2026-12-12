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
    /// The climate sample can outlive many meter updates, even with the game clock paused.
    /// Evaluate the existing Barstow night fit with the exposure used by this frame's tonemapper.
    pub(crate) fn night_boost(&self, exposure: f32) -> f32 {
        if self.night_weight == 0.0 {
            return 1.0;
        }
        const NIGHT_SKY_DOME: f32 = 0.011;
        let [r, g, b] = self.sky_color;
        let sky_lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) * 0.022;
        let target = if sky_lum > 1e-8 { (NIGHT_SKY_DOME / (sky_lum * exposure.max(1e-4))).clamp(1.0, 2000.0) } else { 1.0 };
        1.0 + (target - 1.0) * self.night_weight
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_sky_tracks_frame_exposure() {
        let mut sky = SkyState { sky_color: [0.001; 3], night_weight: 1.0, ..Default::default() };
        let initial = sky.night_boost(1.0);
        let adapted = 38.43709;
        assert!(initial > 1.0);
        assert!((sky.night_boost(adapted) * adapted / initial - 1.0).abs() < 1e-5);
        assert_eq!(sky.night_boost(1000.0), 1.0);
        sky.night_weight = 0.5;
        assert_eq!(sky.night_boost(1.0), 1.0 + (initial - 1.0) * 0.5);
        sky.night_weight = 0.0;
        assert_eq!(sky.night_boost(adapted), 1.0);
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
    fn texture_keys_are_distinct_and_deterministic() {
        let a = texture_key("asset/skybox/s_nice_05/s_nice05_10_80_g.tobj");
        let b = texture_key("asset/skybox/shared/stars.tobj");
        assert_ne!(a, b);
        assert_eq!(a, texture_key("asset/skybox/s_nice_05/s_nice05_10_80_g.tobj"));
    }
}
