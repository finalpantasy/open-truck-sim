//! Weather state, rain settings, and overcast/rain climate profiles.
//!
//! Reads the game's own weather definitions at run time from the player's
//! install (no SCS files in the repo). Format from public sources:
//! - SCS modding wiki "Unit (sii) format" and "Climate" (`def/climate.sii`,
//!   `def/climate/<climate>/bad.sii`, `def/game_data.sii`).
//! - Plain-text `sun_profile` arrays shared with [`crate::daylight`].

use wts_formats::defs::units;
use wts_formats::vfs::Vfs;

use crate::daylight::{Climate, Daylight, number, sun_angles};
use crate::gpu_types::NO_TEXTURE;

/// Wetness & reflection strengths from `def/game_data.sii` (`game_data`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RainConfig {
    pub cube_strength: f32,
    pub planar_strength: f32,
    pub specular_strength: f32,
}

impl Default for RainConfig {
    fn default() -> Self {
        Self { cube_strength: 0.9, planar_strength: 0.9, specular_strength: 0.9 }
    }
}

impl RainConfig {
    /// Parses `rain_*_strength` from `def/game_data.sii`, falling back to defaults.
    pub fn load(vfs: &Vfs) -> Self {
        let mut cfg = Self::default();
        for u in units(vfs, "def/game_data.sii") {
            if u.kind != "game_data" {
                continue;
            }
            if let Some(v) = u.get("rain_cube_strength").and_then(number) {
                cfg.cube_strength = v.clamp(0.0, 4.0);
            }
            if let Some(v) = u.get("rain_planar_strength").and_then(number) {
                cfg.planar_strength = v.clamp(0.0, 4.0);
            }
            if let Some(v) = u.get("rain_specular_strength").and_then(number) {
                cfg.specular_strength = v.clamp(0.0, 4.0);
            }
        }
        cfg
    }
}

/// Per-frame weather state handed to [`crate::Renderer::set_weather`].
///
/// Default is clear dry weather (`wetness == 0.0`, `rain_intensity == 0.0`,
/// `shadow_strength == 1.0`), leaving the clear-weather picture unchanged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeatherState {
    /// Road and ground wetness, 0..1.
    pub wetness: f32,
    /// Active rainfall strength, 0..1.
    pub rain_intensity: f32,
    /// The mixed keyframe `rain_max_wetness`, 0..1 as the file holds it (ceiling of the road wetness step, sky-weather-complete SW-9).
    pub rain_max_wetness: f32,
    /// Specular boost multiplier on wet horizontal surfaces.
    pub specular_strength: f32,
    /// Environment reflection multiplier on wet horizontal surfaces.
    pub env_strength: f32,
    /// Sun shadow contrast multiplier (1.0 in clear weather, lowered under overcast rain).
    pub shadow_strength: f32,
    /// Elapsed simulation seconds for rain streak motion.
    pub time_s: f32,
    /// Bindless texture slot of `material/environment/rain.tobj` (`NO_TEXTURE` = none).
    pub rain_tex: u32,
    /// Rain streak brightness multiplier.
    pub rain_alpha: f32,
}

impl Default for WeatherState {
    fn default() -> Self {
        Self {
            wetness: 0.0,
            rain_intensity: 0.0,
            rain_max_wetness: 0.0,
            specular_strength: 0.0,
            env_strength: 0.0,
            shadow_strength: 1.0,
            time_s: 0.0,
            rain_tex: NO_TEXTURE,
            rain_alpha: 1.0,
        }
    }
}

/// Loaded `def/climate/<climate>/bad.sii` rain climate and wet-road settings.
#[derive(Debug, Clone)]
pub struct BadWeather {
    pub climate: Climate,
    pub rain: RainConfig,
    pub variant: usize,
    pub lamps_on: f32,
}

impl BadWeather {
    /// Loads `bad.sii` and `game_data.sii` for `climate`, picking the strongest
    /// rainy variant (matching `g_set_weather 1 f`).
    pub fn load(vfs: &Vfs, climate: &str, lamps_on: f32) -> Self {
        let path = format!("def/climate/{climate}/bad.sii");
        let clim = Climate::load_file(vfs, &path);
        let rain = RainConfig::load(vfs);
        let variant = pick_rain_variant(&clim);
        Self { climate: clim, rain, variant, lamps_on }
    }

    pub fn is_empty(&self) -> bool {
        self.climate.is_empty()
    }

    /// Evaluates overcast/rain [`Daylight`] and [`WeatherState`] at clock hour `hours`.
    pub fn at(&self, hours: f32, time_s: f32, rain_tex: u32) -> (Daylight, WeatherState) {
        let mut day = Daylight::at_variant(&self.climate, hours, self.lamps_on, self.variant);
        let (_, el) = sun_angles(hours.rem_euclid(24.0));
        let rising = (hours.rem_euclid(24.0) - 12.792).rem_euclid(24.0) > 12.0;
        let (rain_intensity, max_wetness, shadow_strength) = match self.climate.around(el, rising) {
            Some((a, b, w)) => {
                let lerp = |key: &str, fallback: f32| -> f32 {
                    let va = a.get::<1>(key, self.variant)[0];
                    let vb = b.get::<1>(key, self.variant)[0];
                    let v = va + (vb - va) * w;
                    if v == 0.0 && a.values.get(key).is_none() { fallback } else { v }
                };
                (
                    lerp("rain_intensity", 0.0).clamp(0.0, 1.0),
                    lerp("rain_max_wetness", 0.0).clamp(0.0, 1.0),
                    lerp("sun_shadow_strength", 1.0).clamp(0.0, 1.0),
                )
            }
            None => (0.0, 0.0, 0.25), // no keyframes: rain off (open: RUN SW-9-MISSING-KEY)
        };
        // Under overcast rain the stock frame shows almost no hard directional shadow;
        // scale shadow contrast down with diffuse/ambient ratio as well as `sun_shadow_strength`.
        let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let dir_ratio = (lum(day.sun_color) / lum(day.ambient).max(1e-4)).clamp(0.0, 1.0);
        let effective_shadow = (shadow_strength * (dir_ratio * 0.12).min(0.35)).clamp(0.0, 1.0);
        // Suppress direct sun disc during rain so overcast sky shows no sharp clear-day sun.
        day.disc = day.disc.map(|c| c * (1.0 - rain_intensity).max(0.02));
        let wetness = (max_wetness * 1.15).clamp(0.0, 1.0);
        let state = WeatherState {
            wetness,
            rain_intensity,
            rain_max_wetness: max_wetness,
            specular_strength: self.rain.specular_strength * wetness,
            env_strength: self.rain.cube_strength.max(self.rain.planar_strength) * wetness,
            shadow_strength: effective_shadow,
            time_s,
            rain_tex,
            rain_alpha: 1.0,
        };
        (day, state)
    }
}

/// Chooses the variant index in `bad.sii` for daytime rain (`rain_intensity >= 0.5`
/// and `rain_max_wetness >= 0.6`), preferring the brighter overcast variant (variant 8
/// in stock `bad.sii`) over the dark-storm edge case (variant 9) so scene exposure
/// matches the stock `g_set_weather 1 f` capture.
fn pick_rain_variant(climate: &Climate) -> usize {
    let Some(p) = climate.profiles.iter().max_by(|a, b| a.elevation.total_cmp(&b.elevation)) else {
        return 0;
    };
    let count = p.values.get("rain_intensity").map_or(0, Vec::len);
    let lum = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let bright_heavy = (0..count)
        .filter(|&k| p.get::<1>("rain_intensity", k)[0] >= 0.5 && p.get::<1>("rain_max_wetness", k)[0] >= 0.6)
        .max_by(|&i, &j| {
            let b = |k: usize| lum(p.get::<3>("ambient", k)) + lum(p.get::<3>("diffuse", k));
            b(i).total_cmp(&b(j))
        });
    bright_heavy.unwrap_or_else(|| {
        (0..count)
            .max_by(|&i, &j| {
                let score = |k: usize| p.get::<1>("rain_intensity", k)[0] * (0.5 + p.get::<1>("rain_max_wetness", k)[0]);
                score(i).total_cmp(&score(j))
            })
            .unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daylight::Profile;
    use std::collections::HashMap;

    #[test]
    fn default_weather_is_inert() {
        let w = WeatherState::default();
        assert_eq!(w.wetness, 0.0);
        assert_eq!(w.rain_intensity, 0.0);
        assert_eq!(w.shadow_strength, 1.0);
        assert_eq!(w.rain_tex, NO_TEXTURE);
    }

    #[test]
    fn picks_rainiest_variant_from_profiles() {
        let mut values = HashMap::new();
        values.insert("rain_intensity".into(), vec![vec![0.2], vec![0.6], vec![0.94]]);
        values.insert("rain_max_wetness".into(), vec![vec![0.4], vec![0.7], vec![1.0]]);
        values.insert("sun_shadow_strength".into(), vec![vec![1.0], vec![1.0], vec![1.0]]);
        values.insert("ambient".into(), vec![vec![2.0, 2.5, 3.0]; 3]);
        values.insert("diffuse".into(), vec![vec![1.2, 1.4, 1.6]; 3]);
        values.insert("specular".into(), vec![vec![1.2, 1.4, 1.6]; 3]);
        values.insert("fog_color".into(), vec![vec![0.5, 0.6, 0.7]; 3]);
        values.insert("fog_color2".into(), vec![vec![0.5, 0.6, 0.7]; 3]);
        values.insert("sky_color".into(), vec![vec![8.0, 9.0, 10.0]; 3]);
        values.insert("min_scale".into(), vec![vec![0.45]; 3]);
        values.insert("max_scale".into(), vec![vec![1.0]; 3]);
        values.insert("target_gray".into(), vec![vec![0.18]; 3]);
        let clim = Climate {
            profiles: vec![Profile { name: "test".into(), elevation: 70.0, direction: 0, values, strings: HashMap::new() }],
            variant: 0,
            weights: Vec::new(),
            ..Default::default()
        };
        assert_eq!(pick_rain_variant(&clim), 2);
        let bw = BadWeather { climate: clim, rain: RainConfig::default(), variant: 2, lamps_on: 5.0 };
        let (_, st) = bw.at(13.0, 1.5, 7);
        assert!((st.wetness - 1.0).abs() < 1e-5);
        assert!((st.rain_intensity - 0.94).abs() < 1e-5);
        assert!(st.shadow_strength < 0.3);
        assert_eq!(st.rain_tex, 7);
    }
}
