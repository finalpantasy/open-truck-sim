//! Area climate blend (spec climate-env 4.1, rules 1 to 5): one frame of the covered ramp, the blend toward the
//! tracked area climate and the travel measure, kept by the environment object.
//!
//! With the player's executable at build time (`wts-translated`), [`AreaBlend::step`] runs the stock function
//! translated from it; without one, or when the translated function stops, it runs our rule [`AreaBlend::step_clean`]
//! (the tested reference: both agree bit for bit on the 540 rows of the oracle case `climate-areablend`).
//! Rule 5's vehicle-speed term is open (RUN O4: the speed getter's unit is unread), so the speed term is 0 on both paths.
//!
//! Every constant below is a spec value read from the stock data: 0.001, 150, 1000, +-0.1, +-0.5, +-0.25, 1, 15 (climate-env
//! 4.1 rules 1 to 5, confirmed against the executable's constants by `oracle peek`).

use wts_translated::live::{self, AreaBlendState};

/// Frame seconds a camera jump is replaced by (rule 1), the jump speed in metres per second, and the smallest frame
/// step the jump test divides by.
const JUMP_STEP: f32 = 1000.0;
const JUMP_SPEED: f32 = 150.0;
const MIN_STEP: f32 = 0.001;
/// Travel measure change per metre (rule 2), covered ramp rate per second (rule 3), blend decay per second (rule 5).
const TRAVEL_PER_M: f32 = 0.1;
const RAMP_PER_S: f32 = 0.25;
const DECAY_PER_S: f32 = 0.5;
/// Metres of travel per unit of blend with the speed term at 0 (rule 5).
const BLEND_METRES: f32 = 15.0;

/// The environment object's state for this rule.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AreaBlend {
    /// `cov_a`: the covered amount, 0 to 1.
    pub covered_ramp: f32,
    /// `blend`: the area climate's weight, 0 to 1.
    pub blend: f32,
    /// `last`: the token the blend tracks.
    pub tracked: u64,
    /// `acc`: the travel measure, 0 to 1.
    pub travel: f32,
}

fn clamp01(x: f32) -> f32 {
    // `comiss` against 0 (jae), then `minss` with 1.
    if x >= 0.0 {
        if x < 1.0 { x } else { 1.0 }
    } else {
        0.0
    }
}

impl AreaBlend {
    /// One frame: `distance` the camera moved (m), `dt` the frame seconds, `covered` the first containing area's
    /// covered flag, `token` its climate token (0: none or empty).
    pub fn step(&mut self, distance: f32, dt: f32, covered: bool, token: u64) {
        let mut s = AreaBlendState { covered_ramp: self.covered_ramp, blend: self.blend, tracked: self.tracked, travel: self.travel };
        if live::area_blend_step(&mut s, distance, dt, covered, token).is_some() {
            *self = AreaBlend { covered_ramp: s.covered_ramp, blend: s.blend, tracked: s.tracked, travel: s.travel };
        } else {
            self.step_clean(distance, dt, covered, token);
        }
    }

    /// Our rule (climate-env 4.1 rules 1 to 5, speed term 0).
    pub fn step_clean(&mut self, distance: f32, dt: f32, covered: bool, token: u64) {
        // Rule 1: a jump snaps everything.
        let dt = if distance / dt.max(MIN_STEP) > JUMP_SPEED { JUMP_STEP } else { dt };
        // Rule 2.
        let step = TRAVEL_PER_M * distance;
        self.travel = clamp01(if covered { step + self.travel } else { self.travel - step });
        // Rule 4: an empty blend takes the area's token.
        if self.blend == 0.0 {
            self.tracked = token;
        }
        // Rule 5: no tracked token (the stock test masks bit 63 off; its meaning is unread) or another one fades out, else grows.
        if self.tracked & 0x7fff_ffff_ffff_ffff == 0 || self.tracked != token {
            let b = self.blend;
            self.blend = if b.abs() > dt * DECAY_PER_S { b - DECAY_PER_S * dt } else { 0.0 };
        } else {
            self.blend = clamp01(distance / BLEND_METRES + self.blend);
        }
        // Rule 3: the covered amount ramps to 1 or 0.
        let target = if covered { 1.0 } else { 0.0 };
        let x = self.covered_ramp;
        let delta = target - x;
        self.covered_ramp = if delta.abs() > dt * RAMP_PER_S { x + (if delta < 0.0 { -RAMP_PER_S } else { RAMP_PER_S }) * dt } else { target };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_still_uncovered_keeps_positive_zero_travel() {
        let mut a = AreaBlend::default();
        a.step_clean(0.0, 0.016, false, 0);
        assert_eq!(a.travel.to_bits(), 0.0f32.to_bits());
    }
}
