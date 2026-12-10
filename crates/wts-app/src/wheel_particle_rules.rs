//! Wheel particle rules as pure functions (spec wheel-particles.md, prefix gap6-smoke).
//! Not wired in yet. Hook points: per-wheel particle feed (tire smoke level + class gate),
//! per-vehicle spray state each frame (speed, wetness, covered flag), wheel effect swap.
//! Open items stay stubs: W2 snow state (GAP6-SMOKE-2), W3 hookup choice (GAP6-SMOKE-3),
//! W4 spray spawn scaling (GAP6-SMOKE-4), W5 vehicle-mode gate, W6 skid source.
#![allow(dead_code)]

/// Spray is off below this forward speed, m/s (wheel-particles.md W2.1) [code].
pub const SPRAY_MIN_SPEED_MS: f32 = 1.8;
/// Wetness thresholds for spray levels 1, 2, 3 (W2.1) [code].
pub const SPRAY_WETNESS_LEVELS: [f32; 3] = [0.1, 0.4, 0.7];

/// W1.1: tire smoke level factor from `g_tire_smoke` (0..3, default 0): 0 at 0, else (n + 1) * 0.25.
pub fn tire_smoke_level(g_tire_smoke: i32) -> f32 {
    if g_tire_smoke <= 0 {
        0.0
    } else {
        (g_tire_smoke.min(3) + 1) as f32 * 0.25
    }
}

/// Suspension classes known to the tire smoke setup (W1.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuspensionClass {
    Light,
    Medium,
    Heavy,
    Bus,
    /// Not in the stock table ("Unsupported suspension class"): no smoke.
    Unsupported,
}

/// W1.5: heavy and bus never smoke; unsupported classes get none.
pub fn class_can_smoke(c: SuspensionClass) -> bool {
    matches!(c, SuspensionClass::Light | SuspensionClass::Medium)
}

/// W1.1 and W1.5 together: the level applied to the emitters of one vehicle.
/// (Density, thresholds and alpha are `particles.md` section 2, not repeated here.)
pub fn effective_smoke_level(g_tire_smoke: i32, c: SuspensionClass) -> f32 {
    if class_can_smoke(c) {
        tire_smoke_level(g_tire_smoke)
    } else {
        0.0
    }
}

/// W2.1: spray level 0..3 from forward speed (absolute, m/s), road wetness 0..1 and the
/// covered-area flag. Level 0 below 1.8 m/s, when dry (w < 0.1) or when covered.
pub fn spray_level(speed_ms: f32, wetness: f32, covered: bool) -> u8 {
    if speed_ms.abs() < SPRAY_MIN_SPEED_MS || covered {
        return 0;
    }
    SPRAY_WETNESS_LEVELS.iter().filter(|&&t| wetness >= t).count() as u8
}

/// W2.1: the spray state is "on" at or above 1.8 m/s (stored with the speed).
pub fn spray_on(speed_ms: f32) -> bool {
    speed_ms.abs() >= SPRAY_MIN_SPEED_MS
}

/// W2.2 (inferred, GAP6-SMOKE-2): level read as the rain state index 0 dry, 1 low, 2 medium,
/// 3 heavy; state 4 (snow) is open and never produced here.
pub fn rain_state_index(level: u8) -> usize {
    level.min(3) as usize
}

/// W2.3: swap only when (substance, state) changes; the new effect is created only if the
/// substance entry at that state is present (not "none").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpraySwap {
    Keep,
    /// Kill the old effect (fades out) and create nothing.
    KillOnly,
    /// Kill the old effect and create the new one.
    Replace,
}

pub fn spray_swap(current: (u32, usize), next: (u32, usize), next_entry_present: bool) -> SpraySwap {
    if current == next {
        SpraySwap::Keep
    } else if next_entry_present {
        SpraySwap::Replace
    } else {
        SpraySwap::KillOnly
    }
}

#[cfg(test)]
mod wheel_particle_tests {
    use super::*;

    // wheel-particles.md W1.1 (gap6-smoke): 0 at default option, else (n+1)*0.25
    #[test]
    fn w1_1_tire_smoke_level() {
        assert_eq!(tire_smoke_level(0), 0.0);
        assert_eq!(tire_smoke_level(1), 0.5);
        assert_eq!(tire_smoke_level(2), 0.75);
        assert_eq!(tire_smoke_level(3), 1.0);
    }

    // W1.5: heavy and bus never smoke, unsupported classes none
    #[test]
    fn w1_5_heavy_and_bus_never_smoke() {
        assert_eq!(effective_smoke_level(3, SuspensionClass::Heavy), 0.0);
        assert_eq!(effective_smoke_level(3, SuspensionClass::Bus), 0.0);
        assert_eq!(effective_smoke_level(3, SuspensionClass::Unsupported), 0.0);
        assert_eq!(effective_smoke_level(3, SuspensionClass::Medium), 1.0);
        assert_eq!(effective_smoke_level(0, SuspensionClass::Light), 0.0);
    }

    // W2.1: off below 1.8 m/s
    #[test]
    fn w2_1_spray_off_below_speed() {
        assert_eq!(spray_level(1.79, 1.0, false), 0);
        assert!(!spray_on(1.79));
        assert!(spray_on(1.8));
        assert_eq!(spray_level(1.8, 1.0, false), 3);
        assert_eq!(spray_level(-5.0, 1.0, false), 3); // absolute speed
    }

    // W2.1: levels 1/2/3 at 0.1/0.4/0.7; 0 dry or covered
    #[test]
    fn w2_1_spray_levels() {
        assert_eq!(spray_level(10.0, 0.0, false), 0);
        assert_eq!(spray_level(10.0, 0.099, false), 0);
        assert_eq!(spray_level(10.0, 0.1, false), 1);
        assert_eq!(spray_level(10.0, 0.399, false), 1);
        assert_eq!(spray_level(10.0, 0.4, false), 2);
        assert_eq!(spray_level(10.0, 0.699, false), 2);
        assert_eq!(spray_level(10.0, 0.7, false), 3);
        assert_eq!(spray_level(10.0, 0.9, true), 0);
    }

    // W2.2 (inferred, GAP6-SMOKE-2): level is the rain state index
    #[test]
    fn w2_2_level_as_state_index() {
        assert_eq!(rain_state_index(0), 0);
        assert_eq!(rain_state_index(3), 3);
    }

    // W2.3: swap only on change, none entries create nothing
    #[test]
    fn w2_3_swap_rule() {
        assert_eq!(spray_swap((1, 2), (1, 2), true), SpraySwap::Keep);
        assert_eq!(spray_swap((1, 2), (1, 3), true), SpraySwap::Replace);
        assert_eq!(spray_swap((1, 2), (2, 2), true), SpraySwap::Replace);
        assert_eq!(spray_swap((1, 2), (1, 0), false), SpraySwap::KillOnly);
    }
}
