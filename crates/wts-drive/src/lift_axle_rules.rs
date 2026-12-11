//! Lift-axle object rules as pure functions (spec `paint-and-lift-axle.md` 10.1 to 10.3, tags `[code, oracle]`).
//! Parity: paint-and-lift-axle LA-AUTO, LA-STEP, LA-SET, LA-INIT; truck-physics-complete 6.8.
//!
//! Bit `i` of a mask is liftable axle `i`; `lambda[i]` is its raise fraction (0 down, 1 raised). States: 0 down,
//! 1 lowering, 2 raising, 3 raised; any other state value does nothing in a step.

// The trailer's static axle loads with lifted axles (8.7) live in `trailer.rs`; re-exported here for the tests and callers.
pub use crate::trailer::{trailer_axle_loads, TrailerLoadIn, TrailerLoadOut};

/// LA-AUTO (10.1): the "must lower" test of `g_axle_drop_auto`: the cvar is on and the coupled trailer's mass `m`
/// (0 with no trailer) is above 21000 kg, or above 16000 kg while `|v| * 3.6` exceeds 20 km/h. Float32, strict `>`.
pub fn auto_lower(cvar_on: bool, trailer_mass: f32, speed_ms: f32) -> bool {
    cvar_on && (trailer_mass > 21000.0 || (trailer_mass > 16000.0 && speed_ms.abs() * 3.6 > 20.0))
}

/// LA-STEP (10.2): one step over the axles in `mask` (`lambda` has one entry per axle). `lambda' = clamp(lambda + s r,
/// 0, 1)`, `s` -1 in state 1 and +1 in state 2, `r = 0.2 dt` (`dt` in seconds) or 1.1 when `instant`. State 1 becomes 0
/// when an axle reaches exactly 0, state 2 becomes 3 when one reaches exactly 1. Returns whether the object is "moving"
/// (states 1 and 2, also with an empty mask, where the state never changes).
pub fn lift_step(state: &mut u32, lambda: &mut [f32], mask: u32, dt: f32, instant: bool) -> bool {
    let s = match *state {
        1 => -1.0f32,
        2 => 1.0,
        _ => return false,
    };
    let r = if instant { 1.1 } else { 0.2 * dt };
    for (i, l) in lambda.iter_mut().enumerate() {
        if mask >> i & 1 == 0 {
            continue;
        }
        *l = (*l + s * r).clamp(0.0, 1.0);
        if *state == 1 && *l == 0.0 {
            *state = 0;
        } else if *state == 2 && *l == 1.0 {
            *state = 3;
        }
    }
    true
}

/// LA-SET (10.3): any state other than 0 becomes 3; state 0 puts every `lambda` at 0, state 3 puts 1 on the liftable axles
/// and 0 on the rest.
pub fn lift_set(state: u32, lambda: &mut [f32], mask: u32) -> u32 {
    let new = if state == 0 { 0 } else { 3 };
    for (i, l) in lambda.iter_mut().enumerate() {
        *l = if new == 3 && mask >> i & 1 == 1 { 1.0 } else { 0.0 };
    }
    new
}

/// LA-INIT (10.3): axle count `wheels / 2`; an axle is liftable when its `liftable_axle[]` entry is true, entries past the
/// end of the array count as false. The mask is OR-ed onto `pre_mask`; state 0 and every `lambda` 0 follow from the caller
/// building a fresh object. Returns `(axle_count, mask)`.
pub fn lift_init(wheels: u32, liftable: &[bool], pre_mask: u32) -> (u32, u32) {
    let axles = wheels / 2;
    let mut mask = pre_mask;
    for i in 0..axles {
        if liftable.get(i as usize).copied().unwrap_or(false) {
            mask |= 1 << i;
        }
    }
    (axles, mask)
}

/// Probe origin of a lifted axle's wheel: linear from the lowered to the raised mount position with `lambda` (truck-physics-complete 6.8).
pub fn probe_origin(lowered: [f32; 3], raised: [f32; 3], lambda: f32) -> [f32; 3] {
    std::array::from_fn(|k| lowered[k] + (raised[k] - lowered[k]) * lambda)
}

/// Above `lambda` 0.9 the axle carries no spring or damper force and its wheels are not driven (truck-physics-complete 6.8).
pub fn axle_carries_force(lambda: f32) -> bool {
    !(lambda > 0.9)
}

#[cfg(test)]
mod tests {
    use super::*;

    // truck-physics-complete 6.8
    #[test]
    fn probe_origin_and_cutoff() {
        assert_eq!(probe_origin([0.0, 0.0, 1.0], [0.0, 0.5, 1.0], 0.5), [0.0, 0.25, 1.0]);
        assert!(axle_carries_force(0.9) && !axle_carries_force(0.91));
    }

    #[test]
    fn spec_vectors() {
        // 10.2: dt 16667 us, state 2, lambda 0 -> 0.0033334, state 2; lambda 0.997 -> 1, state 3; dt 1 s state 1 0.5 -> 0.3.
        let (mut s, mut l) = (2, [0.0f32]);
        assert!(lift_step(&mut s, &mut l, 1, 0.016667, false) && s == 2 && (l[0] - 0.0033334).abs() < 1e-6);
        let (mut s, mut l) = (2, [0.997f32]);
        lift_step(&mut s, &mut l, 1, 0.016667, false);
        assert_eq!((s, l[0]), (3, 1.0));
        let (mut s, mut l) = (1, [0.5f32]);
        lift_step(&mut s, &mut l, 1, 1.0, false);
        assert!((l[0] - 0.3).abs() < 1e-6 && s == 1);
        // Quirk: an empty mask in state 1 never changes state and reports moving.
        let (mut s, mut l) = (1, [0.0f32]);
        assert!(lift_step(&mut s, &mut l, 0, 0.016667, false) && s == 1);
        assert!(!lift_step(&mut 3, &mut l, 1, 0.016667, false));
    }

    #[test]
    fn auto_lower_boundaries() {
        assert!(!auto_lower(true, 16000.0, 50.0));
        assert!(auto_lower(true, 16000.002, 5.6) && !auto_lower(true, 16000.002, 5.555556));
        assert!(!auto_lower(true, 21000.0, 0.0) && auto_lower(true, 21000.002, 0.0));
        assert!(auto_lower(true, 17000.0, -5.6) && !auto_lower(false, 30000.0, 20.0));
    }

    #[test]
    fn init_and_set() {
        assert_eq!(lift_init(8, &[true, false, false, true], 0), (4, 9));
        assert_eq!(lift_init(8, &[true, false, false], 0), (4, 1));
        let mut l = [0.4, 0.4];
        assert_eq!(lift_set(2, &mut l, 1), 3);
        assert_eq!(l, [1.0, 0.0]);
    }
}
