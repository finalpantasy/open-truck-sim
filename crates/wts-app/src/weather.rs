//! `--weather clear|rain` for `ots play` and `ots parity` (docs/weather.md).
//!
//! Reads `def/climate/default/bad.sii`, `def/game_data.sii`, and
//! `material/environment/rain.tobj` from the player's install at start-up.
//! Does nothing in clear weather; allocates nothing per frame.

use std::sync::Arc;

use anyhow::{Result, bail};
use wts_cook::blob::path_hash;
use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::daylight::lamps_on_elevation;
use wts_render::gpu_types::NO_TEXTURE;
use wts_render::weather::{BadWeather, WeatherState};

use crate::take;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WeatherMode {
    #[default]
    Clear,
    Rain,
}

/// sky-weather-complete C3: the weather file of a climate in the bad state.
fn bad_file(climate: &str) -> String {
    wts_world::weather::weather_file_path(climate, wts_world::weather::Weather::Bad)
}

/// sky-weather-complete S1: a weather file holds 34 keyframes.
fn keyframes_match_layout(n: usize) -> bool {
    n == wts_world::weather::SKY_KEYFRAMES_PER_FILE
}

/// sky-weather-complete T8: lamps-on elevation in degrees, read from `env_data.sii`; a value that
/// differs from the stock constant is reported.
fn lamps_on(vfs: &Vfs) -> f32 {
    let v = lamps_on_elevation(vfs);
    if (v - wts_world::sun::LAMPS_ON_ELEVATION_DEG).abs() > 1e-6 {
        eprintln!("ots: env_data lamps_on_elevation {v} differs from stock {}", wts_world::sun::LAMPS_ON_ELEVATION_DEG);
    }
    v
}

pub struct Weather {
    mode: WeatherMode,
    bad: Option<BadWeather>,
    rain_tex: u32,
    time_s: f32,
    last_hours: Option<f32>,
    pub dynamics: Option<Dynamics>,
    intensity: f32,
}

impl Weather {
    pub const HELP: &'static str = concat!(
        "--weather MODE   weather: clear (default) or rain (def/climate/default/bad.sii)\n",
        "--weather-dynamics on|off   run the weather timers, wetness and wind state (default on)\n"
    );

    pub fn mode_name(&self) -> &'static str {
        match self.mode {
            WeatherMode::Clear => "clear",
            WeatherMode::Rain => "rain",
        }
    }

    /// Takes `--weather` out of `args` and loads `bad.sii` / `game_data.sii` when `rain`.
    pub fn take(vfs: &Vfs, args: &mut Vec<String>) -> Result<Self> {
        Self::take_with_default(vfs, args, None)
    }

    /// Like [`Weather::take`], falling back to `default_mode` when `--weather` is omitted.
    pub fn take_with_default(vfs: &Vfs, args: &mut Vec<String>, default_mode: Option<&str>) -> Result<Self> {
        let dynamics = match take(args, "--weather-dynamics").as_deref() {
            None | Some("on") => true,
            Some("off") => false,
            Some(o) => bail!("unknown --weather-dynamics {o}: want on or off"),
        };
        let cli = take(args, "--weather");
        let chosen = cli.as_deref().or(default_mode);
        let mode = match chosen {
            None | Some("clear") => WeatherMode::Clear,
            Some("rain") => WeatherMode::Rain,
            Some(other) => bail!("unknown --weather {other}: want clear or rain"),
        };
        let dynamics = dynamics.then(|| Dynamics::forced(mode));
        if mode == WeatherMode::Clear {
            return Ok(Self { mode, bad: None, rain_tex: NO_TEXTURE, time_s: 0.0, last_hours: None, dynamics, intensity: 0.0 });
        }
        let bad = BadWeather::load(vfs, "default", lamps_on(vfs));
        let file = bad_file("default");
        if !vfs.contains(file.trim_start_matches('/')) {
            eprintln!("ots: weather file {file} missing (sky-weather-complete C3)");
        } else if !keyframes_match_layout(bad.climate.profiles.len()) {
            eprintln!("ots: {file} has {} keyframes, stock has {} (sky-weather-complete S1)", bad.climate.profiles.len(), wts_world::weather::SKY_KEYFRAMES_PER_FILE);
        }
        if bad.is_empty() {
            eprintln!("ots: def/climate/default/bad.sii not found or empty: --weather rain uses clear light");
        } else {
            let (_, sample) = bad.at(13.0, 0.0, NO_TEXTURE);
            println!(
                "weather: rain (bad.sii variant {}, intensity {:.2}, wetness {:.2}, shadow_strength {:.2}, spec {:.2}, env {:.2})",
                bad.variant, sample.rain_intensity, sample.wetness, sample.shadow_strength, bad.rain.specular_strength, bad.rain.cube_strength
            );
        }
        Ok(Self { mode, bad: Some(bad), rain_tex: NO_TEXTURE, time_s: 0.0, last_hours: None, dynamics, intensity: 0.0 })
    }

    pub fn is_rain(&self) -> bool {
        self.mode == WeatherMode::Rain
    }

    pub fn rain_intensity(&self) -> f32 {
        self.intensity
    }

    /// Uploads `material/environment/rain.tobj` once after the renderer is created.
    pub fn init_gpu(&mut self, vfs: &Vfs, r: &mut Renderer) {
        if self.mode != WeatherMode::Rain {
            return;
        }
        match vfs.texture("material/environment/rain.tobj", 1024) {
            Ok(t) => {
                let cooked = Arc::new(wts_cook::texture::as_it_is(&t));
                match r.flare_texture(path_hash("/play/weather/rain.tobj"), &cooked) {
                    Ok(slot) => self.rain_tex = slot,
                    Err(e) => eprintln!("weather: rain texture upload failed ({e:#})"),
                }
            }
            Err(e) => eprintln!("weather: material/environment/rain.tobj not loaded ({e:#})"),
        }
    }

    /// Steps the world weather timers and road wetness with the sample's two scalars (SW-9 closed: `rain_intensity` and
    /// `rain_max_wetness`, plain 0..1 file values; the nice list gives 0 and 0).
    fn step_dynamics(&mut self, dt: f32, hours: Option<f32>, rain: f32, max_wet: f32) {
        if let Some(d) = &mut self.dynamics {
            d.update_with(dt.clamp(0.0, 0.25), dt.max(0.0), hours.unwrap_or(13.0), rain, max_wet); // the wetness step takes the real frame seconds
            if let Some(raw) = d.sky_raw.take() {
                SKY_REDRAW.store(raw as u64 | 1 << 32, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// The road wetness `w` the tires read (truck-physics GA-7.5a); 0 with `--weather-dynamics off`.
    pub fn road_wetness(&self) -> f32 {
        self.dynamics.as_ref().map_or(0.0, |d| d.wetness)
    }

    /// The air temperature of the weather sample, degrees C (climate-env T3, T4; truck-physics GA-8 item 1): the bad list of the
    /// shown rain entry in rain, the nice list otherwise. `None` when the climate files give no keyframes.
    pub fn air_temperature(&self, day: &crate::daynight::DayNight, hours: Option<f32>) -> Option<f32> {
        let bad_entry = match (&self.mode, &self.bad) {
            (WeatherMode::Rain, Some(b)) => Some(b.variant),
            _ => None,
        };
        day.air_temperature(hours.unwrap_or(13.0), bad_entry)
    }

    /// Updates renderer lighting and weather state once per frame.
    pub fn frame(&mut self, r: &mut Renderer, hours: Option<f32>, dt: f32) {
        // Nice list: rain 0 and ceiling 0 (truck-physics GA-7.5a). Bad weather overwrites them below.
        let (mut rain, mut max_wet) = (0.0, 0.0);
        let Some(bad) = &self.bad else {
            self.step_dynamics(dt, hours, rain, max_wet);
            return;
        };
        self.time_s = (self.time_s + dt.clamp(0.0, 0.25)) % 3600.0;
        let h = hours.unwrap_or(13.0);
        if bad.is_empty() {
            self.intensity = 0.75;
            r.set_weather(WeatherState {
                wetness: 0.9,
                rain_intensity: 0.75,
                rain_max_wetness: 0.0,
                specular_strength: bad.rain.specular_strength * 0.9,
                env_strength: bad.rain.cube_strength * 0.9,
                shadow_strength: 0.25,
                time_s: self.time_s,
                rain_tex: self.rain_tex,
                rain_alpha: 1.0,
            });
            self.step_dynamics(dt, hours, rain, max_wet); // bad.sii unread: no rain or ceiling to feed
            return;
        }
        let (day, state) = bad.at(h, self.time_s, self.rain_tex);
        self.intensity = state.rain_intensity;
        (rain, max_wet) = (state.rain_intensity, state.rain_max_wetness);
        // Also when the clear light was set this frame (daynight.rs does that every frame while a sky picture loads).
        let overwritten = crate::daynight::take_clear_light_set();
        if overwritten || self.last_hours.is_none_or(|prev| (prev - h).abs() > 1.0 / 3600.0) {
            self.last_hours = Some(h);
            r.set_daylight(Some(day));
        }
        r.set_weather(state);
        self.step_dynamics(dt, hours, rain, max_wet);
    }
}

/// S4: a sky redraw waiting for the sky upload (bit 32 set, low bits the random draw).
static SKY_REDRAW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Takes the pending sky redraw (the draw for the entry pick), if any.
pub fn take_sky_redraw() -> Option<u32> {
    let v = SKY_REDRAW.swap(0, std::sync::atomic::Ordering::Relaxed);
    (v >> 32 != 0).then_some(v as u32)
}

/// Live weather state from the world rules (spec sky-weather-complete 2, 4, 5). Runs beside the
/// CLI-chosen look: `--weather` is a forced weather (W5), so the state here never changes what
/// the renderer is given. Its `wetness` (SW-9 closed) goes to the truck's tires (`weather_feed.rs`); `--weather-dynamics off` skips all of it.
pub struct Dynamics {
    pub timer: wts_world::weather::WeatherTimer,
    pub climate: wts_world::weather::ClimateTimer,
    pub wind: wts_world::weather::Wind,
    pub wetness: f32,
    pub thunderstorm: bool,
    /// Fade in progress: target state and the game-ms stamp it started at (W4, W6).
    pub fade: Option<(wts_world::weather::Weather, u32)>,
    pub climate_ticks: u32,
    /// S4: the sky target index is cleared (at start and after each commit).
    pub target_cleared: bool,
    /// S4: sky entry redraws so far.
    pub sky_redraws: u32,
    /// S4: the draw to hand the sky for the redraw just signalled.
    pub sky_raw: Option<u32>,
    rng: u32,
}

impl Dynamics {

    /// W5: start in the forced state with a fresh period and the R1 wetness.
    pub fn forced(mode: WeatherMode) -> Self {
        use wts_world::weather as w;
        let state = if mode == WeatherMode::Rain { w::Weather::Bad } else { w::Weather::Nice };
        let mut d = Self {
            timer: w::WeatherTimer { state, remaining: 0.0 },
            climate: w::ClimateTimer::new(),
            wind: w::Wind::default(),
            wetness: 0.0,
            thunderstorm: false,
            fade: None,
            climate_ticks: 0,
            target_cleared: true,
            sky_redraws: 0,
            sky_raw: None,
            rng: 0x9E37_79B9,
        };
        let raw = d.raw();
        let (timer, wet) = w::force_instant(state, Self::factor(), w::DEFAULT_BAD_WEATHER_SETTING, raw);
        d.timer = timer;
        d.wetness = wet;
        d.thunderstorm = state == w::Weather::Bad && w::thunderstorm(d.raw());
        d
    }

    fn factor() -> f32 {
        wts_world::weather::climate_bad_weather_factor(&crate::climate_place::current())
    }

    fn raw(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }

    /// One frame. `rain` and `max_wet` are the sample's `rain_intensity` and `rain_max_wetness` (SW-9 closed; 0 and 0 in nice weather);
    /// `hours` the clock; `real_dt` seconds.
    pub fn update(&mut self, real_dt: f32, hours: f32, rain: f32, max_wet: f32) {
        self.update_with(real_dt, real_dt, hours, rain, max_wet);
    }

    /// [`Dynamics::update`] with the frame time of the wetness step apart from the timers' (SW-9: real frame seconds, unclamped).
    pub fn update_with(&mut self, real_dt: f32, wet_dt: f32, hours: f32, rain: f32, max_wet: f32) {
        use wts_world::weather as w;
        let g = w::DEFAULT_BAD_WEATHER_SETTING;
        // C1: the climate lookup is the one stock climate, so an expiry changes nothing.
        if self.climate.tick(real_dt) {
            self.climate_ticks += 1;
        }
        let minutes = hours.rem_euclid(24.0) * 60.0;
        let whole = minutes.floor();
        let now_ms = w::transition_stamp_ms(whole as u32, minutes - whole);
        match self.fade {
            None => {
                if let Some(target) = self.timer.tick(real_dt, g) {
                    self.fade = Some((target, now_ms));
                    // S4: a transition starting with the target index cleared redraws the sky entry.
                    if w::sky_redraw_needed(false, true, self.target_cleared) {
                        self.sky_redraws += 1;
                        self.sky_raw = Some(self.raw());
                        self.target_cleared = false;
                    }
                }
            }
            Some((target, start)) => {
                if w::fade_progress(start, now_ms) >= 1.0 {
                    let raw = self.raw();
                    w::commit_fade(&mut self.timer, target, false, Self::factor(), g, raw);
                    if target == w::Weather::Bad {
                        self.thunderstorm = w::thunderstorm(self.raw());
                    }
                    self.fade = None;
                    self.target_cleared = true;
                }
            }
        }
        self.wetness = wts_drive::translated::road_wetness_step(self.wetness, w::WETTING_FACTOR, w::DRYING_FACTOR, rain, max_wet, w::timer_dt(wet_dt));
        let mut rng = self.rng;
        self.wind.step(real_dt, || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            (rng >> 8) as u16 & 0x7FFF
        });
        self.rng = rng;
    }
}

#[cfg(test)]
mod dynamics_tests {
    use super::*;
    use wts_world::weather as w;

    // sky-weather-complete 5 R1: forced rain starts wet, forced clear dry; W5 draws a period.
    #[test]
    fn forced_sets_wetness_and_timer() {
        let r = Dynamics::forced(WeatherMode::Rain);
        assert_eq!(r.wetness, 1.0);
        assert_eq!(r.timer.state, w::Weather::Bad);
        assert!(r.timer.remaining > 0.0);
        let c = Dynamics::forced(WeatherMode::Clear);
        assert_eq!(c.wetness, 0.0);
        assert_eq!(c.timer.state, w::Weather::Nice);
    }

    // sky-weather-complete 2 C1: the 60 s climate timer ticks once a minute; W4 stamp and W6 fade commit.
    #[test]
    fn climate_and_fade() {
        let mut d = Dynamics::forced(WeatherMode::Clear);
        d.timer.remaining = 0.5;
        for _ in 0..120 {
            d.update(0.5, 13.0, 0.0, 0.0);
        }
        assert_eq!(d.climate_ticks, 1);
        assert!(d.fade.is_some(), "timer expiry starts a fade");
        // 20 game minutes later the fade commits and a new period is drawn.
        d.update(0.1, 13.0 + 21.0 / 60.0, 0.0, 0.0);
        assert!(d.fade.is_none());
        assert_eq!(d.timer.state, w::Weather::Bad);
        assert!(d.timer.remaining > 0.0);
    }

    // truck-physics GA-7.5a: the wetness follows the sample's two scalars: ceiling under rain 1, zero in nice weather.
    #[test]
    fn wetness_follows_rain_and_ceiling() {
        let mut d = Dynamics::forced(WeatherMode::Clear);
        for _ in 0..100 {
            d.update(0.1, 13.0, 0.0, 0.0);
        }
        assert_eq!(d.wetness, 0.0, "nice weather: rain 0, ceiling 0");
        for _ in 0..100 {
            d.update(0.1, 13.0, 1.0, 0.8);
        }
        assert!((d.wetness - 0.8).abs() < 1e-6, "{}", d.wetness);
        d.update(0.1, 13.0, 0.0, 0.0);
        assert_eq!(d.wetness, 0.0, "the ceiling clamp drops it in the same frame");
    }

    // open: RUN SW-11. The weather mix weight is not chosen, so the mix stays off.
    #[test]
    fn weather_mix_stays_off_until_sw11() {
        assert!(!w::OLD_NEW_MIX_CHOSEN);
    }

    // sky-weather-complete S4: a transition start redraws once when the target index is cleared, not again while set.
    #[test]
    fn s4_redraw_gate_counts_once_per_start() {
        let mut d = Dynamics::forced(WeatherMode::Clear);
        d.timer.remaining = 0.1;
        d.update(0.5, 13.0, 0.0, 0.0);
        assert_eq!(d.sky_redraws, 1);
        assert!(!d.target_cleared);
        assert!(d.sky_raw.is_some(), "the redraw carries a draw for the sky pick");
        d.update(0.5, 13.0 + 21.0 / 60.0, 0.0, 0.0);
        assert!(d.target_cleared, "commit clears the target index");
        assert_eq!(d.sky_redraws, 1);
    }

    // sky-weather-complete C3: path of a climate's weather file.
    #[test]
    fn c3_bad_file_path() {
        assert_eq!(bad_file("default"), "/def/climate/default/bad.sii");
    }

    // sky-weather-complete S1: 34 keyframes per file.
    #[test]
    fn s1_layout_is_34() {
        assert!(keyframes_match_layout(34));
        assert!(!keyframes_match_layout(33));
    }

    // sky-weather-complete T8: the stock lamp constant is 5 degrees.
    #[test]
    fn t8_lamp_constant() {
        assert_eq!(wts_world::sun::LAMPS_ON_ELEVATION_DEG, 5.0);
    }

    // sky-weather-complete W4: the stamp is milliseconds of the game day, 13:30 -> 48,600,000.
    #[test]
    fn w4_stamp_from_hours() {
        let mut d = Dynamics::forced(WeatherMode::Clear);
        d.timer.remaining = 0.1;
        d.update(0.5, 13.5, 0.0, 0.0);
        assert_eq!(d.fade.unwrap().1, 48_600_000);
    }

    // sky-weather-complete 5 R2 and 4 W7: wetness stays within [0, max]; wind rate is limited.
    #[test]
    fn wetness_and_wind_bounded() {
        let mut d = Dynamics::forced(WeatherMode::Clear);
        for _ in 0..600 {
            d.update(0.1, 13.0, 1.0, 0.8);
            assert!((0.0..=0.8).contains(&d.wetness));
        }
        let a = d.wind.angle;
        d.update(1.0, 13.0, 0.0, 0.8);
        assert!((d.wind.angle - a).abs() <= w::WIND_MAX_RATE + 1e-6);
    }
}
