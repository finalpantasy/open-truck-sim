//! Vehicle beacon rules as pure functions (spec beacons.md, prefix gap6-beacon).
//! Not wired in yet. Hook points: per-vehicle flare update (rotation + blink state),
//! flare submit (sprite visibility), road-work sign flares (`sync_phase_ms`).
//! Open items stay stubs: BC-12 / BC-13 (GAP6B-1, GAP6B-2: lamp mask and lit test),
//! BC-14 (GAP6B-3: AI emergency rule), BC-16 (GAP6B-4: first step after switch-on),
//! BC-17 (GAP6B-5: `r_light_flares`, `g_light_randomization`).
#![allow(dead_code)]

use std::f32::consts::TAU;

/// Stock rotation speed of every rotating beacon unit, deg/s (beacons.md 2.1, 3.1) [data].
pub const ROT_SPEED_DEG_S: f32 = 720.0;
/// Light-word bit set by the beacon switch (beacons.md 6, lamp-wiring.md 3) [inferred, BC-12].
pub const BEACON_SWITCH_BIT: u32 = 0x8000;
/// Smallest blink step, s (beacons.md 4.2).
pub const MIN_STEP_S: f32 = 0.01;
/// Stock bulb fade time, s (beacons.md 2.4).
pub const STATE_CHANGE_DURATION_S: f32 = 0.083;

/// beacons.md 3.1, 3.2: angle += dt * rot_speed, wrapped to [0, 2 pi), every frame, lit or not,
/// never reset and never synced between beacons.
pub fn rotate_angle(angle: f32, dt: f32, rot_speed_deg_s: f32) -> f32 {
    let mut a = angle + dt * rot_speed_deg_s * (std::f32::consts::PI / 180.0);
    a %= TAU;
    if a < 0.0 {
        a += TAU;
    }
    a
}

/// `g_disable_beacons` (beacons.md 6, BC-11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisableBeacons {
    Normal,
    /// Any non-zero value other than 2: sprites hidden, lights still follow the blink.
    HideSprites,
    /// Value 2: debug, blink flags forced on, sprite test fails (lights only).
    Debug,
}

impl DisableBeacons {
    pub fn from_cvar(v: i32) -> Self {
        match v {
            0 => Self::Normal,
            2 => Self::Debug,
            _ => Self::HideSprites,
        }
    }
    /// Sprite visibility term of 5.2 / 5.3: only value 0 shows sprites.
    pub fn sprites_allowed(self) -> bool {
        self == Self::Normal
    }
}

/// Blink flare state (beacons.md 4.3): timer 0, index 0, off.
#[derive(Clone, Debug, PartialEq)]
pub struct BlinkState {
    pub timer: f32,
    pub index: usize,
    pub on: bool,
}

impl Default for BlinkState {
    fn default() -> Self {
        Self { timer: 0.0, index: 0, on: false }
    }
}

/// Load checks (beacons.md 4.2): empty pattern becomes "X--", step below 0.01 s becomes 0.01 s.
pub fn sanitize_blink(pattern: &str, step: f32) -> (String, f32) {
    let p = if pattern.is_empty() { "X--".to_string() } else { pattern.to_string() };
    (p, step.max(MIN_STEP_S))
}

/// Fade time clamp for blink units (beacons.md 4.2): at most half the step; negative becomes half the step.
pub fn blink_fade_duration(state_change_duration: f32, step: f32) -> f32 {
    let half = step * 0.5;
    if state_change_duration < 0.0 {
        half
    } else {
        state_change_duration.min(half)
    }
}

/// Fade rate per second (beacons.md 5.1): 1 / max(duration, 0.001); `None` (no duration)
/// gives 4/s for the light and 8/s for the sprite.
pub fn fade_rate(duration: Option<f32>, is_sprite: bool) -> f32 {
    match duration {
        Some(d) if d >= 0.0 => 1.0 / d.max(0.001),
        _ => {
            if is_sprite {
                8.0
            } else {
                4.0
            }
        }
    }
}

/// Move `value` toward `target` (0 or 1) by at most rate * dt (beacons.md 5.1).
pub fn fade_step(value: f32, target: f32, rate: f32, dt: f32) -> f32 {
    let d = rate * dt;
    if value < target {
        (value + d).min(target)
    } else {
        (value - d).max(target)
    }
}

/// beacons.md 4.4: one frame of a `flare_blink`. `word_masked_on` is `(light word & mask) != 0`
/// (which mask each light_type uses is open, BC-12 / GAP6B-1). `night_only` / `night` per 4.6.
/// Pattern must be non-empty and step >= 0.01 (see `sanitize_blink`). `blink_desync` (4.5) is not
/// built (road-work only).
pub fn blink_update(
    s: &mut BlinkState,
    pattern: &[u8],
    step: f32,
    dt: f32,
    word_masked_on: bool,
    disable: DisableBeacons,
    night_only: bool,
    night: bool,
) {
    if !word_masked_on {
        // 4.4a: reset while masked off, nothing else happens.
        *s = BlinkState::default();
        return;
    }
    s.timer += dt;
    while s.timer >= step {
        s.index = (s.index + 1) % pattern.len();
        s.timer -= step;
        s.on = pattern[s.index] == b'X';
    }
    if night_only && !night {
        s.on = false;
    }
    if disable == DisableBeacons::Debug {
        s.on = true; // 4.7
    }
}

/// beacons.md 5.2: sprite visible test of a plain `flare_blink`: lit and `g_disable_beacons == 0`.
/// The lit test itself is the blink flag (inferred; BC-13 / GAP6B-2 open).
pub fn blink_sprite_visible(lit: bool, disable: DisableBeacons) -> bool {
    lit && disable.sprites_allowed()
}

/// beacons.md 5.3: sprite visible test of `beacon_vehicle`.
pub fn vehicle_beacon_sprite_visible(
    lit: bool,
    g_vehicle_flare_lights: bool,
    x_combined_lights: bool,
    mask_has_aux_bits: bool,
    disable: DisableBeacons,
) -> bool {
    lit && g_vehicle_flare_lights
        && (!x_combined_lights || !mask_has_aux_bits)
        && disable.sprites_allowed()
}

/// beacons.md 9.3: phase in ms of a `flare_blink_sync` unit (road-work flares), tied to the game
/// clock. `None` when the cycle length is 0 or less (sync check disabled).
pub fn sync_phase_ms(game_clock_ms: i64, sync_ms_delay: i64, group_index: i64, pattern_len: usize, step: f32) -> Option<i64> {
    let cycle = (pattern_len as f32 * step * 1000.0) as i64;
    if cycle <= 0 {
        return None;
    }
    Some((game_clock_ms - sync_ms_delay * group_index).rem_euclid(cycle))
}

/// beacons.md 9.3: one frame of the sync check. When the phase is below one step in ms and the
/// index is not already 0, jump to index 0 (flag = pattern[0], timer 0).
pub fn sync_blink_update(
    s: &mut BlinkState,
    pattern: &[u8],
    step: f32,
    game_clock_ms: i64,
    sync_ms_delay: i64,
    group_index: i64,
) {
    if let Some(phase) = sync_phase_ms(game_clock_ms, sync_ms_delay, group_index, pattern.len(), step) {
        if phase < (step * 1000.0) as i64 && s.index != 0 {
            s.index = 0;
            s.on = pattern[0] == b'X';
            s.timer = 0.0;
        }
    }
}

#[cfg(test)]
mod beacon_tests {
    use super::*;

    const L: &[u8] = b"X-X-XXX-----------"; // beacons.md 2.2, step 0.06

    // beacons.md 3.1 (BC-5)
    #[test]
    fn rotation_720_deg_per_s_wraps() {
        let a = rotate_angle(0.0, 0.25, ROT_SPEED_DEG_S); // 180 deg
        assert!((a - std::f32::consts::PI).abs() < 1e-4);
        let a = rotate_angle(0.0, 0.5, ROT_SPEED_DEG_S); // one full turn
        assert!(a < 1e-3 || (TAU - a) < 1e-3);
        let a = rotate_angle(TAU - 0.01, 0.001, ROT_SPEED_DEG_S);
        assert!((0.0..TAU).contains(&a));
    }

    // beacons.md 3.2 (BC-5): never reset or synced, independent of lit state
    #[test]
    fn rotation_ignores_lit_and_switch() {
        let mut a = 1.0;
        let mut b = 2.0;
        for _ in 0..10 {
            a = rotate_angle(a, 0.016, ROT_SPEED_DEG_S);
            b = rotate_angle(b, 0.016, ROT_SPEED_DEG_S);
        }
        let d0 = 1.0f32;
        assert!(((b - a) - d0).abs() < 1e-3 || ((b - a) + TAU - d0).abs() < 1e-3);
    }

    // beacons.md 4.4b (BC-6): index advances per step, on = 'X'
    #[test]
    fn blink_steps_and_on_flag() {
        let mut s = BlinkState::default();
        blink_update(&mut s, L, 0.06, 0.061, true, DisableBeacons::Normal, false, true);
        assert_eq!(s.index, 1);
        assert!(!s.on); // pattern[1] == '-'
        blink_update(&mut s, L, 0.06, 0.06, true, DisableBeacons::Normal, false, true);
        assert_eq!(s.index, 2);
        assert!(s.on); // pattern[2] == 'X'
    }

    // beacons.md 4.4b: several steps in one frame, wrap by length
    #[test]
    fn blink_multi_step_and_wrap() {
        let mut s = BlinkState::default();
        blink_update(&mut s, b"X--", 0.5, 1.6, true, DisableBeacons::Normal, false, true);
        assert_eq!(s.index, 3 % 3);
        assert!((s.timer - 0.1).abs() < 1e-4);
        assert!(s.on);
    }

    // beacons.md 4.4a (BC-6): reset while masked off
    #[test]
    fn blink_reset_when_masked_off() {
        let mut s = BlinkState::default();
        blink_update(&mut s, L, 0.06, 0.13, true, DisableBeacons::Normal, false, true);
        assert!(s.index > 0);
        blink_update(&mut s, L, 0.06, 0.13, false, DisableBeacons::Normal, false, true);
        assert_eq!(s, BlinkState::default());
    }

    // beacons.md 4.2 (BC-7)
    #[test]
    fn load_checks() {
        assert_eq!(sanitize_blink("", 0.06), ("X--".to_string(), 0.06));
        assert_eq!(sanitize_blink("X-", 0.0).1, 0.01);
        assert!((blink_fade_duration(0.083, 0.06) - 0.03).abs() < 1e-6);
        assert!((blink_fade_duration(0.083, 0.09) - 0.045).abs() < 1e-6);
        assert!((blink_fade_duration(0.083, 0.5) - 0.083).abs() < 1e-6);
        assert!((blink_fade_duration(-1.0, 0.06) - 0.03).abs() < 1e-6);
    }

    // beacons.md 5.1 (BC-10)
    #[test]
    fn fade_rates() {
        assert!((fade_rate(Some(0.083), false) - 1.0 / 0.083).abs() < 1e-3);
        assert!((fade_rate(Some(0.0), false) - 1000.0).abs() < 1e-3);
        assert_eq!(fade_rate(None, false), 4.0);
        assert_eq!(fade_rate(None, true), 8.0);
        assert_eq!(fade_step(0.0, 1.0, 10.0, 0.05), 0.5);
        assert_eq!(fade_step(0.9, 1.0, 10.0, 0.05), 1.0);
        assert_eq!(fade_step(0.2, 0.0, 10.0, 0.05), 0.0);
    }

    // beacons.md 6, 4.7, 5.2, 5.3 (BC-11): non-zero hides sprites only; 2 = debug forced on
    #[test]
    fn disable_beacons_values() {
        assert_eq!(DisableBeacons::from_cvar(0), DisableBeacons::Normal);
        assert_eq!(DisableBeacons::from_cvar(1), DisableBeacons::HideSprites);
        assert_eq!(DisableBeacons::from_cvar(2), DisableBeacons::Debug);
        assert!(blink_sprite_visible(true, DisableBeacons::Normal));
        assert!(!blink_sprite_visible(true, DisableBeacons::HideSprites));
        assert!(!blink_sprite_visible(true, DisableBeacons::Debug));
        // lights keep following the blink flag with sprites hidden
        let mut s = BlinkState::default();
        blink_update(&mut s, b"X", 0.1, 0.11, true, DisableBeacons::HideSprites, false, true);
        assert!(s.on);
        // debug forces on even on a '-' step
        let mut s = BlinkState::default();
        blink_update(&mut s, L, 0.06, 0.061, true, DisableBeacons::Debug, false, true);
        assert!(s.on);
        assert!(vehicle_beacon_sprite_visible(true, true, false, true, DisableBeacons::Normal));
        assert!(!vehicle_beacon_sprite_visible(true, false, false, false, DisableBeacons::Normal));
        assert!(!vehicle_beacon_sprite_visible(true, true, true, true, DisableBeacons::Normal));
        assert!(!vehicle_beacon_sprite_visible(true, true, false, false, DisableBeacons::HideSprites));
    }

    // beacons.md 4.6 (BC-9)
    #[test]
    fn night_only_forces_off_by_day() {
        let mut s = BlinkState::default();
        blink_update(&mut s, b"X", 0.1, 0.11, true, DisableBeacons::Normal, true, false);
        assert!(!s.on);
    }

    // beacons.md 9.2 (BC-18): vehicles have no shared clock, each starts at its own switch-on
    #[test]
    fn vehicles_not_synced() {
        let (mut a, mut b) = (BlinkState::default(), BlinkState::default());
        blink_update(&mut a, L, 0.06, 0.13, true, DisableBeacons::Normal, false, true);
        blink_update(&mut b, L, 0.06, 0.01, true, DisableBeacons::Normal, false, true);
        assert_ne!(a.index, b.index);
    }

    // beacons.md 9.3 (BC-18): road-work flares follow the game clock
    #[test]
    fn road_work_flares_sync_to_clock() {
        let p = b"XX--------";
        // cycle = 10 * 0.1 * 1000 = 1000 ms; unit 2 of group, delay 150
        assert_eq!(sync_phase_ms(2300, 150, 2, 10, 0.1), Some(0));
        let mut s = BlinkState { timer: 0.04, index: 5, on: false };
        sync_blink_update(&mut s, p, 0.1, 2300, 150, 2);
        assert_eq!((s.index, s.on, s.timer), (0, true, 0.0));
        // phase above one step: unchanged
        let mut s = BlinkState { timer: 0.04, index: 5, on: false };
        sync_blink_update(&mut s, p, 0.1, 2450, 150, 2);
        assert_eq!(s.index, 5);
        assert_eq!(sync_phase_ms(100, 0, 0, 0, 0.1), None);
    }
}
