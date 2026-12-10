//! Dynamic cargo loading rules (spec `dynamic-cargo.md`): when the mode starts, hookup search, fill levels.
//!
//! Pure rules, not wired in. Player-only mode (DC-3): nothing here is for AI or ambient yards. Every
//! failure falls back to standard loading (DC-4).
//!
//! Hook point: `wts-world/src/content.rs` maps `cargo_particle_hookup` items to `Hook::Other("particles")`
//! and ignores them; that is where hookup items would be fed to [`find_hookup`].
//!
//! Open (stubs, not built), all GAP6-CARGO: fill step per second of a stock job (DC-O1), controller phase
//! timing (DC-O2), cutscene scene contents (DC-O3), smooth fill path of trailer flag 0x4 (DC-O4), hookup
//! attribute spellings in prefab files (DC-O5).

/// Squared horizontal search distance of a hookup, 15 m (DC-5).
pub const HOOKUP_RADIUS_SQ: f32 = 225.0;
/// Largest height difference of a hookup, meters (DC-5).
pub const HOOKUP_HEIGHT: f32 = 2.5;
/// Squared search distance of a pile hookup, 25 m (DC-6).
pub const PILE_RADIUS_SQ: f32 = 625.0;
/// Half-size of the mover query box around the hookup, meters (DC-7).
pub const MOVER_BOX_HALF: f32 = 20.125;
/// Extra reach on the diagonal sweep of the mover query, meters (DC-7).
pub const MOVER_BOX_DIAGONAL: f32 = 14.23;
/// Distance of the source spot at which `g_parking_difficulty` > 0 starts the mode, meters (DC-3).
pub const START_DISTANCE: f32 = 200.0;
/// Real-time delay between all-full/all-empty and the standard finish, seconds (DC-12).
pub const FINISH_DELAY: f32 = 1.0;

/// Load type of a cargo's `dynamic_cargo_data` (DC-1, DC-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadType {
    Particles,
    Mover,
    MoverBulk,
}

impl LoadType {
    /// Code 1 particles, 2 mover, 3 mover_bulk (DC-6). Unknown codes fail (DC-4).
    pub fn from_code(code: u32) -> Result<Self, Fallback> {
        match code {
            1 => Ok(Self::Particles),
            2 => Ok(Self::Mover),
            3 => Ok(Self::MoverBulk),
            _ => Err(Fallback::UnknownLoadType),
        }
    }
    /// Types 2 and 3 also need a pile hookup and a mover (DC-6, DC-7).
    pub fn needs_mover(self) -> bool {
        !matches!(self, Self::Particles)
    }
}

/// Reason the mode is abandoned for standard loading with the time skip (DC-4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    NoTrailerOrJob,
    NoHookup,
    NoDynamicCargoData,
    NoMoverOrPile,
    GrabPileInit,
    TrailerInit,
    UnknownLoadType,
}

/// Where the start routine was reached (DC-3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StartPoint {
    /// The job take, at the source spot.
    JobTake,
    /// The player closing to the source spot.
    NearSource { distance: f32 },
    /// The delivery target after any load.
    DeliveryTarget,
}

/// DC-3: may the start routine run. Player only; never for AI. The first job of a new profile never starts it.
pub fn may_start(point: StartPoint, is_player: bool, parking_difficulty: i32, first_job_of_profile: bool) -> bool {
    if !is_player || first_job_of_profile {
        return false;
    }
    match point {
        StartPoint::JobTake => true,
        StartPoint::NearSource { distance } => parking_difficulty > 0 && distance <= START_DISTANCE,
        StartPoint::DeliveryTarget => parking_difficulty > 0,
    }
}

/// Hookup kind searched: `2 x unload + 1`, so 1 load, 3 unload (DC-5).
pub fn hookup_kind(unload: bool) -> u32 {
    2 * unload as u32 + 1
}

/// A hookup item. `pos` is world `[x, y, z]` with y up; horizontal distance uses x and z.
#[derive(Clone, Copy, Debug)]
pub struct Hookup {
    pub id: u32,
    pub kind: u32,
    pub pos: [f32; 3],
}

fn horiz_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dx, dz) = (a[0] - b[0], a[2] - b[2]);
    dx * dx + dz * dz
}

/// DC-5: nearest hookup of the direction's kind with squared horizontal distance below 225 and height
/// difference at most 2.5. `None` falls back (DC-4).
pub fn find_hookup(items: &[Hookup], reference: [f32; 3], unload: bool) -> Option<Hookup> {
    let kind = hookup_kind(unload);
    items
        .iter()
        .filter(|h| h.kind == kind)
        .filter(|h| horiz_sq(h.pos, reference) < HOOKUP_RADIUS_SQ && (h.pos[1] - reference[1]).abs() <= HOOKUP_HEIGHT)
        .min_by(|a, b| horiz_sq(a.pos, reference).total_cmp(&horiz_sq(b.pos, reference)))
        .copied()
}

/// A pile hookup (`dynamic_cargo_pile_hookup`); `pile_type` of `None` accepts every type (DC-6).
#[derive(Clone, Copy, Debug)]
pub struct PileHookup {
    pub id: u32,
    pub pos: [f32; 3],
    pub pile_type: Option<LoadType>,
}

// OPEN (spec gap, asked reader 12-10): DC-6 states "squared distance" only, current reading: horizontal (x, z) like DC-5.
/// DC-6: nearest pile hookup within squared distance 625 of the same reference point; a set `pile_type`
/// must equal the cargo's type. Distance is horizontal like DC-5 (spec states "squared distance" only;
/// the horizontal reading follows DC-5, check with GAP6-CARGO if a vertical case shows up).
pub fn find_pile(items: &[PileHookup], reference: [f32; 3], cargo: LoadType) -> Option<PileHookup> {
    items
        .iter()
        .filter(|p| p.pile_type.is_none_or(|t| t == cargo))
        .filter(|p| horiz_sq(p.pos, reference) < PILE_RADIUS_SQ)
        .min_by(|a, b| horiz_sq(a.pos, reference).total_cmp(&horiz_sq(b.pos, reference)))
        .copied()
}

/// A map mover item and whether its model group carries the required tag (DC-7).
#[derive(Clone, Copy, Debug)]
pub struct MoverCandidate {
    pub id: u32,
    pub pos: [f32; 3],
    pub has_required_tag: bool,
}

// OPEN (spec gap, asked reader 12-10): DC-7 adds 14.23 m on the diagonal sweep, current reading: box only, no sweep.
/// DC-7: movers inside the box of half-size 20.125 m around the hookup (x and z), nearest tagged one wins.
/// The 14.23 m diagonal-sweep extension is open (GAP6-CARGO, DC-7 wording), so only the box is applied.
pub fn find_mover(items: &[MoverCandidate], hookup: [f32; 3]) -> Option<MoverCandidate> {
    items
        .iter()
        .filter(|m| {
            m.has_required_tag
                && (m.pos[0] - hookup[0]).abs() <= MOVER_BOX_HALF
                && (m.pos[2] - hookup[2]).abs() <= MOVER_BOX_HALF
        })
        .min_by(|a, b| horiz_sq(a.pos, hookup).total_cmp(&horiz_sq(b.pos, hookup)))
        .copied()
}

/// DC-8: of the compartments touching the spot only the lowest index is used.
pub fn pick_compartment(touching: &[bool]) -> Option<usize> {
    touching.iter().position(|&t| t)
}

/// DC-10: visible stage 0..=3 = `min(3, floor(fill x 2.9850745 + 0.5))`.
pub fn fill_stage(fill: f32) -> u32 {
    let s = (fill.clamp(0.0, 1.0) * 2.985_074_5 + 0.5).floor();
    (s as u32).min(3)
}

/// DC-10: share of the cargo model height shown, `stage x 0.3333`.
pub fn stage_height(stage: u32) -> f32 {
    stage as f32 * 0.3333
}

/// Fill values of the compartments of the player's trailer chain (DC-9), runtime only.
#[derive(Clone, Debug)]
pub struct Fill {
    levels: Vec<f32>,
    /// Count of clamps hit (compartments finished) (DC-9).
    pub finished: usize,
    unload: bool,
    timer: Option<f32>,
}

impl Fill {
    // OPEN (spec gap, asked reader 12-10): the start fill of an unload is unstated, current reading: 1.0 (full).
    /// Loading starts at 0 everywhere, unloading at 1 (a full trailer; the start value is not stated by the
    /// spec and is the natural reading of DC-9/DC-12).
    pub fn new(compartments: usize, unload: bool) -> Self {
        Self { levels: vec![if unload { 1.0 } else { 0.0 }; compartments], finished: 0, unload, timer: None }
    }

    pub fn level(&self, i: usize) -> f32 {
        self.levels[i]
    }

    /// DC-9: add `step` (positive) to compartment `i` of a loading, or subtract it when unloading, only while
    /// the level is below 1 (loading) or above 0 (unloading); clamp, counting a finish when the clamp is hit.
    /// `touching` is the compartment index touching the spot; any other index is the logged error and
    /// returns false.
    pub fn advance(&mut self, touching: usize, i: usize, step: f32) -> bool {
        if i != touching || i >= self.levels.len() {
            return false;
        }
        let v = &mut self.levels[i];
        if self.unload {
            if *v > 0.0 {
                *v -= step.abs();
                if *v <= 0.0 {
                    *v = 0.0;
                    self.finished += 1;
                }
            }
        } else if *v < 1.0 {
            *v += step.abs();
            if *v >= 1.0 {
                *v = 1.0;
                self.finished += 1;
            }
        }
        true
    }

    pub fn all_done(&self) -> bool {
        !self.levels.is_empty() && self.finished >= self.levels.len()
    }

    /// DC-12: once all are full (or empty) a real-time timer of 1.0 s runs; returns true on the frame it
    /// elapses, when the standard finish runs.
    pub fn tick_finish(&mut self, dt: f32) -> bool {
        if !self.all_done() {
            return false;
        }
        let t = self.timer.get_or_insert(0.0);
        *t += dt;
        *t >= FINISH_DELAY
    }
}

/// DC-11 / DC-O1 stub (GAP6-CARGO): the stock fill step per second of a job is unread; no value is invented.
pub fn stock_fill_step_per_second() -> Option<f32> {
    None
}

/// DC-O4 stub (GAP6-CARGO): trailers using the smooth fill path (flag 0x4) are unread.
pub fn uses_smooth_fill(_trailer_flag_bit_4: bool) -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(id: u32, kind: u32, x: f32, y: f32, z: f32) -> Hookup {
        Hookup { id, kind, pos: [x, y, z] }
    }

    #[test]
    fn dc3_player_only_and_job_take() {
        assert!(may_start(StartPoint::JobTake, true, 0, false));
        assert!(!may_start(StartPoint::JobTake, false, 1, false));
    }

    #[test]
    fn dc3_distance_start_needs_parking_difficulty() {
        let near = StartPoint::NearSource { distance: 150.0 };
        assert!(!may_start(near, true, 0, false));
        assert!(may_start(near, true, 1, false));
        assert!(!may_start(StartPoint::NearSource { distance: 250.0 }, true, 1, false));
        assert!(!may_start(StartPoint::DeliveryTarget, true, 0, false));
        assert!(may_start(StartPoint::DeliveryTarget, true, 2, false));
    }

    #[test]
    fn dc3_first_job_never() {
        assert!(!may_start(StartPoint::JobTake, true, 3, true));
    }

    #[test]
    fn dc4_failures_fall_back() {
        assert_eq!(LoadType::from_code(0), Err(Fallback::UnknownLoadType));
        assert_eq!(LoadType::from_code(4), Err(Fallback::UnknownLoadType));
        assert_eq!(find_hookup(&[], [0.0; 3], false).map(|h| h.id), None);
    }

    #[test]
    fn dc5_kind_by_direction() {
        assert_eq!(hookup_kind(false), 1);
        assert_eq!(hookup_kind(true), 3);
        let items = [h(1, 1, 1.0, 0.0, 0.0), h(2, 3, 5.0, 0.0, 0.0)];
        assert_eq!(find_hookup(&items, [0.0; 3], false).unwrap().id, 1);
        assert_eq!(find_hookup(&items, [0.0; 3], true).unwrap().id, 2);
    }

    #[test]
    fn dc5_radius_and_height() {
        // 15 m horizontal is excluded (strictly below 225), 14.9 m is in.
        assert!(find_hookup(&[h(1, 1, 15.0, 0.0, 0.0)], [0.0; 3], false).is_none());
        assert!(find_hookup(&[h(1, 1, 14.9, 0.0, 0.0)], [0.0; 3], false).is_some());
        // Height: 2.5 m in, 2.6 m out, and height does not count toward the horizontal distance.
        assert!(find_hookup(&[h(1, 1, 0.0, 2.5, 14.0)], [0.0; 3], false).is_some());
        assert!(find_hookup(&[h(1, 1, 0.0, 2.6, 1.0)], [0.0; 3], false).is_none());
    }

    #[test]
    fn dc5_nearest_wins() {
        let items = [h(1, 1, 10.0, 0.0, 0.0), h(2, 1, 3.0, 0.0, 0.0), h(3, 1, 0.0, 0.0, 7.0)];
        assert_eq!(find_hookup(&items, [0.0; 3], false).unwrap().id, 2);
    }

    #[test]
    fn dc6_load_type_codes() {
        assert_eq!(LoadType::from_code(1), Ok(LoadType::Particles));
        assert_eq!(LoadType::from_code(2), Ok(LoadType::Mover));
        assert_eq!(LoadType::from_code(3), Ok(LoadType::MoverBulk));
        assert!(!LoadType::Particles.needs_mover());
        assert!(LoadType::Mover.needs_mover() && LoadType::MoverBulk.needs_mover());
    }

    #[test]
    fn dc6_pile_radius_and_type_reading_open() {
        let pile = |id, x, t| PileHookup { id, pos: [x, 0.0, 0.0], pile_type: t };
        assert!(find_pile(&[pile(1, 25.0, None)], [0.0; 3], LoadType::Mover).is_none());
        assert!(find_pile(&[pile(1, 24.9, None)], [0.0; 3], LoadType::Mover).is_some());
        // A set pile type must match; an unset one accepts all.
        let items = [pile(1, 5.0, Some(LoadType::MoverBulk)), pile(2, 20.0, Some(LoadType::Mover)), pile(3, 22.0, None)];
        assert_eq!(find_pile(&items, [0.0; 3], LoadType::Mover).unwrap().id, 2);
        assert_eq!(find_pile(&items, [0.0; 3], LoadType::MoverBulk).unwrap().id, 1);
    }

    #[test]
    fn dc7_mover_box_tag_nearest_reading_open() {
        let m = |id, x, z, tag| MoverCandidate { id, pos: [x, 0.0, z], has_required_tag: tag };
        let items = [m(1, 2.0, 0.0, false), m(2, 10.0, 0.0, true), m(3, 5.0, 5.0, true), m(4, 21.0, 0.0, true)];
        assert_eq!(find_mover(&items, [0.0; 3]).unwrap().id, 3);
        assert!(find_mover(&[m(4, 21.0, 0.0, true)], [0.0; 3]).is_none());
        assert!(find_mover(&[m(5, 20.0, -20.0, true)], [0.0; 3]).is_some());
    }

    #[test]
    fn dc8_lowest_compartment_only() {
        assert_eq!(pick_compartment(&[false, true, true]), Some(1));
        assert_eq!(pick_compartment(&[false, false]), None);
    }

    #[test]
    fn dc9_load_increments_touched_only_and_clamps() {
        let mut f = Fill::new(2, false);
        assert!(!f.advance(0, 1, 0.5), "different compartment is the error case");
        assert_eq!(f.level(1), 0.0);
        assert!(f.advance(0, 0, 0.6));
        assert!(f.advance(0, 0, 0.6));
        assert_eq!(f.level(0), 1.0);
        assert_eq!(f.finished, 1);
        f.advance(0, 0, 0.6);
        assert_eq!(f.finished, 1, "no step once full");
    }

    #[test]
    fn dc9_unload_decrements_and_clamps_reading_open() {
        let mut f = Fill::new(1, true);
        f.advance(0, 0, 0.7);
        assert!((f.level(0) - 0.3).abs() < 1e-6);
        f.advance(0, 0, 0.7);
        assert_eq!(f.level(0), 0.0);
        assert_eq!(f.finished, 1);
    }

    #[test]
    fn dc10_stage_thresholds() {
        assert_eq!(fill_stage(0.0), 0);
        assert_eq!(fill_stage(0.1674), 0);
        assert_eq!(fill_stage(0.1676), 1);
        assert_eq!(fill_stage(0.5024), 1);
        assert_eq!(fill_stage(0.5026), 2);
        assert_eq!(fill_stage(0.8374), 2);
        assert_eq!(fill_stage(0.8376), 3);
        assert_eq!(fill_stage(1.0), 3);
        assert_eq!(fill_stage(5.0), 3);
        assert!((stage_height(3) - 0.9999).abs() < 1e-4);
    }

    #[test]
    fn dc12_finish_after_one_second() {
        let mut f = Fill::new(1, false);
        assert!(!f.tick_finish(5.0), "not all full yet");
        f.advance(0, 0, 1.0);
        assert!(f.all_done());
        assert!(!f.tick_finish(0.6));
        assert!(f.tick_finish(0.5));
    }

    #[test]
    fn gap6_cargo_open_items_stay_stubs() {
        assert_eq!(stock_fill_step_per_second(), None);
        assert_eq!(uses_smooth_fill(true), None);
    }
}
