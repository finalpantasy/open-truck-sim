//! Weather timer cycle and sky entry choice (spec sky-weather-complete.md rules W1-W4, W6, S2, S3).
//!
//! Stubs: which clock the timers count in is open (RUN SW-1); the climate source of the factor
//! (C1, RUN SW-3) and the clear-only flag (S3, RUN SW-4) are caller inputs.

/// Seconds in a year, the length used when the setting is exactly 0 or 1 (W3).
pub const YEAR_SECONDS: f32 = 31_536_000.0;
/// `env_data.sii` `thunderstorm_probability` (W4, data).
pub const THUNDERSTORM_PROBABILITY: f32 = 0.37;
/// Cross-fade length in game milliseconds (W6, code): 20 game minutes.
pub const FADE_MS: u32 = 1_200_000;
/// Default saved setting `g_bad_weather_factor` (W1).
pub const DEFAULT_BAD_WEATHER_SETTING: f32 = 0.07;

/// Which clock the weather timers (W2) and the climate timer (C1) count in: real seconds or
/// game seconds, paused or not. OPEN: RUN SW-1. Until it returns this is real seconds scaled by 1.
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

/// W4: thunderstorm draw, made each time the target state is bad.
pub fn thunderstorm(raw: u32) -> bool {
    r23(raw) as f32 * (1.0 / 8_388_608.0) < THUNDERSTORM_PROBABILITY
}

/// W6: cross-fade progress from game milliseconds of the day; wraps midnight. 1.0 or more
/// means commit.
pub fn fade_progress(start_ms: u32, now_ms: u32) -> f32 {
    ((now_ms + 86_400_000 - start_ms) % 86_400_000) as f32 / FADE_MS as f32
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

/// S2: integer weight = trunc(keyframe weight x climate weight).
pub fn sky_weight(keyframe_weight: f32, climate_weight: f32) -> u32 {
    (keyframe_weight * climate_weight).trunc().max(0.0) as u32
}

/// S3: draw a sky entry. `weights` are the S2 integers of all entries; `count` limits the sum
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
}
