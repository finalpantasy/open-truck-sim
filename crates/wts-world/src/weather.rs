//! Weather timer cycle and sky entry choice (spec sky-weather-complete 3, 4, 5; rules W1-W7, S2, S3, C1, C2, R1, R2).
//!
//! Stubs: which clock the timers count in is open (sky-weather-complete SW-1); the climate source of the
//! factor (C1, sky-weather-complete SW-3) and the clear-only flag (S3, sky-weather-complete SW-4) are
//! caller inputs; the wetness binding is sky-weather-complete SW-9. Open game checks: sky-weather-complete 10.

/// Seconds in a year, the length used when the setting is exactly 0 or 1 (W3).
pub const YEAR_SECONDS: f32 = 31_536_000.0;
/// `env_data.sii` `thunderstorm_probability` (W4, data).
pub const THUNDERSTORM_PROBABILITY: f32 = 0.37;
/// Cross-fade length in game milliseconds (W6, code): 20 game minutes.
pub const FADE_MS: u32 = 1_200_000;
/// Default saved setting `g_bad_weather_factor` (W1).
pub const DEFAULT_BAD_WEATHER_SETTING: f32 = 0.07;

/// Which clock the weather timers (W2) and the climate timer (C1) count in: real seconds or
/// game seconds. SW-1 settled 12-10: real frame seconds (W2). The paused case is open (SW-1b).
/// Every caller multiplies frame time by this one constant, so the answer changes one line.
pub const TIMER_SECONDS_PER_REAL_SECOND: f32 = 1.0; // stub SW-1

/// Frame time in timer seconds (W2). Single place the SW-1 answer will land.
pub fn timer_dt(real_dt: f32) -> f32 {
    real_dt * TIMER_SECONDS_PER_REAL_SECOND // stub SW-1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weather {
    Nice,
    Bad,
}

/// `rand32 >> 9` as used by W3, W4 and S3: a 23-bit integer.
fn r23(raw: u32) -> u32 {
    raw >> 9
}

/// W1: next state from the setting `g` and the current state.
pub fn next_state(g: f32, current: Weather) -> Weather {
    if g <= 0.0 {
        Weather::Nice
    } else if g >= 1.0 {
        Weather::Bad
    } else {
        match current {
            Weather::Nice => Weather::Bad,
            Weather::Bad => Weather::Nice,
        }
    }
}

/// W3: period length in seconds for `state`. `f` is the climate bad-weather factor (clamped
/// here), `g` the setting, `raw` one raw 32-bit random draw (ignored when g is 0 or 1).
pub fn period_seconds(state: Weather, f: f32, g: f32, raw: u32) -> f32 {
    let f = f.clamp(0.0, 1.0);
    let g = g.clamp(0.0, 1.0); // W3: g is clamped to [0, 1] first (correction 12-10)
    if g == 0.0 || g == 1.0 {
        return match state {
            Weather::Nice => (1.0 - g) * YEAR_SECONDS,
            Weather::Bad => g * YEAR_SECONDS,
        };
    }
    let p = f.powf(g.ln() / 0.07f32.ln());
    let m = p.min(1.0 - p);
    let scale = if m < 1.0 / 30.0 { (1.0 / 30.0) / m.max(0.001) } else { 1.0 };
    let base = (2400.0 + r23(raw) as f32 * 0.0002861023) * scale;
    match state {
        Weather::Nice => (1.0 - p) * base,
        Weather::Bad => p * base,
    }
}

/// W3, no climate loaded: the factor `f` is the setting `g` clamped to [0, 1].
pub fn period_seconds_no_climate(state: Weather, g: f32, raw: u32) -> f32 {
    period_seconds(state, g.clamp(0.0, 1.0), g, raw)
}

/// W1 + W4 + W6 start: what one expiry of the weather timer decides (oracle `clim-choose`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub target: Weather,
    /// Thunderstorm flag after the choice: redrawn only for a bad target, else the old flag stays (W4).
    pub thunder: bool,
    /// Transition start stamp, game ms of the day (W4, W6).
    pub start_ms: u32,
}

/// Steady-state expiry: choose the target (W1), redraw the thunderstorm flag when it is bad (W4)
/// and stamp the transition start (W6). `raw` is one raw 32-bit draw.
pub fn choose_transition(g: f32, current: Weather, thunder_before: bool, raw: u32, minute_counter: u32, fraction: f32) -> Choice {
    let target = next_state(g, current);
    let thunder = if target == Weather::Bad { thunderstorm(raw) } else { thunder_before };
    Choice { target, thunder, start_ms: transition_stamp_ms(minute_counter, fraction) }
}

/// C1 decision (`climate-env.md` C1.5, first branch): a lookup result that differs from the active
/// climate name starts the faded switch (W6); the same name changes nothing. `None` (no sector,
/// C1.3) keeps the climate.
pub fn climate_switch_needed(active: &str, looked_up: Option<&str>) -> bool {
    matches!(looked_up, Some(n) if n != active)
}

/// W4: thunderstorm draw, made each time the target state is bad.
pub fn thunderstorm(raw: u32) -> bool {
    r23(raw) as f32 * (1.0 / 8_388_608.0) < THUNDERSTORM_PROBABILITY
}

/// W6: cross-fade progress from game milliseconds of the day; wraps midnight. 1.0 or more
/// means commit.
pub fn fade_progress(start_ms: u32, now_ms: u32) -> f32 {
    const DAY_MS: u32 = 86_400_000;
    let d = (now_ms % DAY_MS) as i64 - (start_ms % DAY_MS) as i64;
    (if d < 0 { d + DAY_MS as i64 } else { d }) as f32 / FADE_MS as f32
}

/// Weather timer (W1, W2, W3). Steady state only; the fade (W6) belongs to the caller.
#[derive(Clone, Copy, Debug)]
pub struct WeatherTimer {
    pub state: Weather,
    pub remaining: f32,
}

impl WeatherTimer {
    /// Start in `state` with a fresh period (also W5 instant set).
    pub fn new(state: Weather, f: f32, g: f32, raw: u32) -> Self {
        Self { state, remaining: period_seconds(state, f, g, raw) }
    }

    /// W2: count down. Returns the target state when the timer has expired (<= 0), else None.
    pub fn tick(&mut self, real_dt: f32, g: f32) -> Option<Weather> {
        self.remaining -= timer_dt(real_dt);
        (self.remaining <= 0.0).then(|| next_state(g, self.state))
    }

    /// W6 commit: switch to `target` and draw a new period (a pure direction flip does not call this).
    pub fn commit(&mut self, target: Weather, f: f32, g: f32, raw: u32) {
        self.state = target;
        self.remaining = period_seconds(target, f, g, raw);
    }
}

/// sky-weather-complete S2: integer weight = trunc(keyframe weight x climate weight).
pub fn sky_weight(keyframe_weight: f32, climate_weight: f32) -> u32 {
    (keyframe_weight * climate_weight).trunc().max(0.0) as u32
}

/// sky-weather-complete S3: draw a sky entry. `weights` are the S2 integers of all entries; `count` limits the sum
/// (all, or `clear_skyboxes_count` when clear-only and count > 0). `None` means keep the old
/// entry (sum 0). The walk covers all entries, not only the first `count`.
pub fn pick_sky_entry(weights: &[u32], count: usize, raw: u32) -> Option<usize> {
    if weights.len() == 1 {
        return Some(0);
    }
    let n = count.min(weights.len());
    let sum: u32 = weights[..n].iter().sum();
    if sum == 0 {
        return None; // game logs "Sum of all skybox weights is zero"
    }
    let u = r23(raw) as f32 * (1.0 / 8_388_608.0);
    let mut acc = 0.0f32;
    for (i, &w) in weights.iter().enumerate() {
        acc += w as f32 / sum as f32;
        if acc > u {
            return Some(i);
        }
    }
    Some(weights.len() - 1)
}

/// sky-weather-complete S1 [data]: keyframe elevations in degrees in stock weather files. The first and the
/// last carry direction 0 (one keyframe each); every other elevation has a rising and a setting keyframe.
pub const SKY_KEYFRAME_ELEVATIONS_DEG: [i16; 18] =
    [-40, -30, -25, -20, -15, -10, -7, -4, 0, 6, 10, 20, 25, 40, 50, 65, 75, 89];
/// sky-weather-complete S1 [data]: keyframes per weather file.
pub const SKY_KEYFRAMES_PER_FILE: usize = 34;

/// sky-weather-complete S4 [code]: the sky entry is redrawn at a climate change, and when a transition
/// starts with the target index cleared. Whether the noon/midnight flip also redraws is open (RUN SW-4):
/// the caller passes `target_cleared` as it stands, nothing here decides it.
pub fn sky_redraw_needed(climate_changed: bool, transition_starts: bool, target_cleared: bool) -> bool {
    climate_changed || (transition_starts && target_cleared)
}

/// sky-weather-complete C3 [code]: weather file of a climate, `/def/climate/<name>/nice.sii` or `bad.sii`.
pub fn weather_file_path(climate: &str, state: Weather) -> String {
    let leaf = match state {
        Weather::Nice => "nice",
        Weather::Bad => "bad",
    };
    format!("/def/climate/{climate}/{leaf}.sii")
}

/// C1 (sky-weather-complete 2): the climate timer re-arms at 60 s, same clock as W2.
pub const CLIMATE_TIMER_SECONDS: f32 = 60.0;

/// C1: counts down; `true` on expiry (the caller looks up the climate at the camera and, when it
/// differs, starts a W6 transition). Which map item names the climate is sky-weather-complete SW-3.
#[derive(Clone, Copy, Debug)]
pub struct ClimateTimer {
    pub remaining: f32,
}

impl ClimateTimer {
    pub fn new() -> Self {
        Self { remaining: CLIMATE_TIMER_SECONDS }
    }

    pub fn tick(&mut self, real_dt: f32) -> bool {
        self.remaining -= timer_dt(real_dt);
        if self.remaining <= 0.0 {
            self.remaining = CLIMATE_TIMER_SECONDS;
            true
        } else {
            false
        }
    }
}

impl Default for ClimateTimer {
    fn default() -> Self {
        Self::new()
    }
}

/// C2 (sky-weather-complete 2): stock `bad_weather_factor` per climate name (data); 0 for the
/// debug looks (reference, albedo, black, integrity, grayscale, underground) and unknown names.
pub fn climate_bad_weather_factor(name: &str) -> f32 {
    match name {
        "default" | "hot" => 0.07,
        "arid" | "arid_hot" => 0.035,
        "desert" => 0.01,
        _ => 0.0,
    }
}

/// open: RUN SW-11. The old-to-new mix of two weather samples during a change (cosine-eased weight of weather-driving 1.3 or the plain
/// weight of sky-weather-complete W6) is not chosen: with this off every sample (rain, ceiling, air temperature) comes from the
/// current state alone, which is what a sample outside a change is under either weight.
pub const OLD_NEW_MIX_CHOSEN: bool = false;

/// C2 stock `wetting_factor` (data).
pub const WETTING_FACTOR: f32 = 0.4;
/// C2 stock `drying_factor` (data).
pub const DRYING_FACTOR: f32 = 0.01;

/// R1 (sky-weather-complete 5): wetness at load and on an instant set.
pub fn initial_wetness(state: Weather) -> f32 {
    match state {
        Weather::Bad => 1.0,
        Weather::Nice => 0.0,
    }
}

/// sky-weather-complete R2, R3: one frame of wetness (R3 worked example in the tests). `rain` and `max_wet` are the mixed keyframe
/// values (SW-9 closed: `rain_intensity` and `rain_max_wetness`, plain 0..1).
pub fn step_wetness(wet: f32, wetting: f32, drying: f32, rain: f32, max_wet: f32, dt: f32) -> f32 {
    (wet + (wetting * rain - drying) * dt).clamp(0.0, max_wet.max(0.0))
}

/// W4 (sky-weather-complete 4): transition start stamp in game milliseconds of the day.
pub fn transition_stamp_ms(minute_counter: u32, fraction: f32) -> u32 {
    (fraction * 60000.0) as u32 + (minute_counter % 1440) * 60000
}

/// W5 (sky-weather-complete 4): instant forced weather. Switches at once, wetness jumps to 1 or 0
/// (R1), a new timer is drawn. Returns the timer and the wetness. The caller clears the sky
/// indices and, for a bad target, redraws the thunderstorm flag with [`thunderstorm`].
pub fn force_instant(state: Weather, f: f32, g: f32, raw: u32) -> (WeatherTimer, f32) {
    (WeatherTimer::new(state, f, g, raw), initial_wetness(state))
}

/// W6 (sky-weather-complete 4): at fade end the timer is redrawn only when the weather or the
/// climate changed; a pure direction flip keeps the running timer.
pub fn commit_fade(timer: &mut WeatherTimer, target: Weather, climate_changed: bool, f: f32, g: f32, raw: u32) {
    if target != timer.state || climate_changed {
        timer.commit(target, f, g, raw);
    }
}

/// W7 (sky-weather-complete 4): wind direction used by cloud drift and rain. Random numbers are
/// 15-bit draws (`rand15 / 32767`) supplied by the caller.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wind {
    /// Radians.
    pub base: f32,
    pub target: f32,
    /// Applied angle, radians.
    pub angle: f32,
    base_timer: f32,
    target_timer: f32,
}

/// W7 limits.
pub const WIND_MAX_RATE: f32 = 0.05;

impl Wind {
    /// Advance by `dt`; `rand15` returns draws in 0..=32767.
    pub fn step(&mut self, dt: f32, mut rand15: impl FnMut() -> u16) {
        let mut u = |lo: f32, hi: f32| lo + (hi - lo) * (rand15() as f32 / 32767.0);
        self.base_timer -= dt;
        if self.base_timer <= 0.0 {
            self.base += u(-20.0, 20.0).to_radians();
            self.base_timer = u(10.0, 20.0);
        }
        self.target_timer -= dt;
        if self.target_timer <= 0.0 {
            self.target = self.base + u(-5.0, 5.0).to_radians();
            self.target_timer = 1.0;
        }
        let d = (self.target - self.angle).clamp(-WIND_MAX_RATE * dt, WIND_MAX_RATE * dt);
        self.angle += d;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LO: u32 = 0;
    const HI: u32 = u32::MAX;

    #[test]
    fn w1_alternates_and_clamps() {
        assert_eq!(next_state(0.07, Weather::Nice), Weather::Bad);
        assert_eq!(next_state(0.07, Weather::Bad), Weather::Nice);
        assert_eq!(next_state(0.0, Weather::Bad), Weather::Nice);
        assert_eq!(next_state(1.0, Weather::Nice), Weather::Bad);
    }

    // Spec 0.1: f = g = 0.07: nice 2232..4464 s, bad 168..336 s.
    #[test]
    fn w3_default() {
        let n_lo = period_seconds(Weather::Nice, 0.07, 0.07, LO);
        let n_hi = period_seconds(Weather::Nice, 0.07, 0.07, HI);
        assert!((n_lo - 2232.0).abs() < 0.5 && (n_hi - 4464.0).abs() < 1.0, "{n_lo} {n_hi}");
        assert!((period_seconds(Weather::Bad, 0.07, 0.07, LO) - 168.0).abs() < 0.1);
        assert!((period_seconds(Weather::Bad, 0.07, 0.07, HI) - 336.0).abs() < 0.2);
    }

    // Desert f = 0.01: base 8000..16000, nice 7920..15840, bad 80..160.
    #[test]
    fn w3_desert() {
        assert!((period_seconds(Weather::Nice, 0.01, 0.07, LO) - 7920.0).abs() < 2.0);
        assert!((period_seconds(Weather::Nice, 0.01, 0.07, HI) - 15840.0).abs() < 4.0);
        assert!((period_seconds(Weather::Bad, 0.01, 0.07, LO) - 80.0).abs() < 0.1);
        assert!((period_seconds(Weather::Bad, 0.01, 0.07, HI) - 160.0).abs() < 0.2);
    }

    // g = 0.21: p = 0.21, bad 504..1008.
    #[test]
    fn w3_setting_021() {
        assert!((period_seconds(Weather::Bad, 0.07, 0.21, LO) - 504.0).abs() < 0.5);
        assert!((period_seconds(Weather::Bad, 0.07, 0.21, HI) - 1008.0).abs() < 1.0);
    }

    #[test]
    fn w3_extremes() {
        assert_eq!(period_seconds(Weather::Nice, 0.07, 0.0, LO), YEAR_SECONDS);
        assert_eq!(period_seconds(Weather::Bad, 0.07, 0.0, LO), 0.0);
        assert_eq!(period_seconds(Weather::Bad, 0.07, 1.0, LO), YEAR_SECONDS);
    }

    #[test]
    fn w4_thunder_share() {
        assert!(thunderstorm(0));
        assert!(!thunderstorm(u32::MAX));
        let hits = (0..10_000u32).filter(|i| thunderstorm(i.wrapping_mul(429_496))).count();
        assert!((hits as f32 / 10_000.0 - 0.37).abs() < 0.01);
    }

    #[test]
    fn w6_fade_wraps_midnight() {
        assert_eq!(fade_progress(0, 600_000), 0.5);
        assert!((fade_progress(86_400_000 - 600_000, 600_000) - 1.0).abs() < 1e-6);
        assert!(fade_progress(1000, 1000 + FADE_MS) >= 1.0);
    }

    #[test]
    fn timer_alternates() {
        let mut t = WeatherTimer::new(Weather::Nice, 0.07, 0.07, LO);
        assert_eq!(t.tick(2000.0, 0.07), None);
        let target = t.tick(300.0, 0.07).expect("expired");
        assert_eq!(target, Weather::Bad);
        t.commit(target, 0.07, 0.07, LO);
        assert!((t.remaining - 168.0).abs() < 0.1);
    }

    // Spec 0.1: arid climate weight 0.6 on keyframe weight 1 -> 0.
    #[test]
    fn s2_truncation() {
        assert_eq!(sky_weight(1.0, 0.6), 0);
        assert_eq!(sky_weight(3.0, 0.6), 1);
    }

    #[test]
    fn s3_draw() {
        let w = [3, 3, 3, 0, 3];
        assert_eq!(pick_sky_entry(&w, 5, 0), Some(0));
        assert_eq!(pick_sky_entry(&w, 5, u32::MAX), Some(4));
        assert_eq!(pick_sky_entry(&w, 3, 0x8000_0000), Some(1));
        assert_eq!(pick_sky_entry(&[0, 0, 0], 3, 5), None);
        assert_eq!(pick_sky_entry(&[0], 1, 5), Some(0));
    }
    // sky-weather-complete 2: C1 re-arm at 60 s; C2 stock factors.
    #[test]
    fn c1_c2_climate_timer_and_factors() {
        let mut c = ClimateTimer::new();
        assert!(!c.tick(59.0));
        assert!(c.tick(1.5));
        assert!((c.remaining - 60.0).abs() < 1e-6);
        assert_eq!(climate_bad_weather_factor("desert"), 0.01);
        assert_eq!(climate_bad_weather_factor("arid_hot"), 0.035);
        assert_eq!(climate_bad_weather_factor("black"), 0.0);
    }

    // sky-weather-complete R1, R2, R3: the R3 worked example (bad entry 2: rain 0.314, max 0.398).
    #[test]
    fn r1_r2_r3_wetness() {
        assert_eq!(initial_wetness(Weather::Bad), 1.0);
        assert_eq!(initial_wetness(Weather::Nice), 0.0);
        let rate = WETTING_FACTOR * 0.314 - DRYING_FACTOR;
        assert!((rate - 0.1156).abs() < 1e-4);
        let mut w = 0.0;
        for _ in 0..35 {
            w = step_wetness(w, WETTING_FACTOR, DRYING_FACTOR, 0.314, 0.398, 0.1);
        }
        assert!((w - 0.398).abs() < 1e-6, "cap {w}");
        let mut t = 0.0f32;
        while w > 0.0 {
            w = step_wetness(w, WETTING_FACTOR, DRYING_FACTOR, 0.0, 0.398, 0.1);
            t += 0.1;
        }
        assert!((t - 39.8).abs() < 0.3, "dry {t}");
    }

    // sky-weather-complete 4: W4 stamp, W5 instant set, W6 timer redraw only on a change.
    #[test]
    fn w4_w5_w6_stamp_force_commit() {
        assert_eq!(transition_stamp_ms(1440 + 61, 0.5), 61 * 60000 + 30000);
        let (t, wet) = force_instant(Weather::Bad, 0.07, 0.07, LO);
        assert_eq!(wet, 1.0);
        assert!((t.remaining - 168.0).abs() < 0.1);
        let (t, wet) = force_instant(Weather::Nice, 0.07, 0.07, LO);
        assert_eq!(wet, 0.0);
        assert!((t.remaining - 2232.0).abs() < 0.5);
        let mut t = WeatherTimer { state: Weather::Nice, remaining: 100.0 };
        commit_fade(&mut t, Weather::Nice, false, 0.07, 0.07, LO);
        assert_eq!(t.remaining, 100.0, "direction flip keeps the timer");
        commit_fade(&mut t, Weather::Nice, true, 0.07, 0.07, LO);
        assert!((t.remaining - 2232.0).abs() < 0.5, "climate change redraws");
        commit_fade(&mut t, Weather::Bad, false, 0.07, 0.07, LO);
        assert!((t.remaining - 168.0).abs() < 0.1);
    }

    // sky-weather-complete W7 wind. Draws of 16383 are about 0.5 (zero offset); applied angle
    // moves at most 0.05 rad/s.
    #[test]
    fn w7_wind_rate_limit() {
        let mut w = Wind::default();
        let mut n = 0u32;
        let mut prev = w.angle;
        for _ in 0..600 {
            w.step(0.1, || {
                n += 1;
                if n % 2 == 1 { 32767 } else { 0 }
            });
            assert!((w.angle - prev).abs() <= WIND_MAX_RATE * 0.1 + 1e-6);
            prev = w.angle;
        }
        assert!(w.base != 0.0 && w.angle != 0.0);
    }

    // sky-weather-complete S1, S4, C3: stock keyframe layout, redraw points, weather file names.
    #[test]
    fn s1_s4_c3_layout_redraw_files() {
        assert_eq!((SKY_KEYFRAME_ELEVATIONS_DEG.len() - 2) * 2 + 2, SKY_KEYFRAMES_PER_FILE);
        assert!(sky_redraw_needed(true, false, false));
        assert!(sky_redraw_needed(false, true, true));
        assert!(!sky_redraw_needed(false, true, false));
        assert!(!sky_redraw_needed(false, false, true));
        assert_eq!(weather_file_path("default", Weather::Nice), "/def/climate/default/nice.sii");
        assert_eq!(weather_file_path("desert", Weather::Bad), "/def/climate/desert/bad.sii");
    }

    // sky-weather-complete SW-1, SW-3, SW-4, SW-9: open rules stay stubs; pin the stub inputs.
    #[test]
    fn open_rules_stay_stubs() {
        assert_eq!(TIMER_SECONDS_PER_REAL_SECOND, 1.0); // SW-1
        assert_eq!(timer_dt(0.5), 0.5);
        // SW-3: the climate arrives from the caller as a name; nothing here picks it from the map.
        assert_eq!(climate_bad_weather_factor("unnamed"), 0.0);
        // SW-4: clear-only is a caller count; 0 keeps the whole list in the sum.
        assert_eq!(pick_sky_entry(&[1, 1], 0, 0), None);
        // SW-9: wetness takes rain and max_wet as inputs, whatever fields feed them.
        assert_eq!(step_wetness(0.0, 0.4, 0.01, 0.0, 1.0, 1.0), 0.0);
    }

    // sky-weather-complete 0.1, 11: acceptance rows and the weather-force tool's W1/W3 lines.
    #[test]
    fn acceptance_and_tool_lines() {
        assert!((period_seconds(Weather::Bad, 0.07, 0.07, LO) - 168.0).abs() < 0.1);
        assert!((period_seconds(Weather::Nice, 0.0, 0.07, LO) - 80000.0).abs() < 5.0, "f = 0: p = 0, scale 33.3");
        assert_eq!(next_state(1.0, Weather::Bad), Weather::Bad);
        assert_eq!(sky_weight(1.0, 0.6), 0);
    }
}
