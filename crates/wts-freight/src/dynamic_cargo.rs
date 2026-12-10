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

/// Squared 3D search distance of a hookup, 15 m (DC-5).
pub const HOOKUP_RADIUS_SQ: f32 = 225.0;
/// Largest height difference of a hookup, meters (DC-5).
pub const HOOKUP_HEIGHT: f32 = 2.5;
/// Squared search distance of a pile hookup, 25 m (DC-6).
pub const PILE_RADIUS_SQ: f32 = 625.0;
/// Half-size of the mover query box around the hookup, meters (DC-7).
pub const MOVER_BOX_HALF: f32 = 20.125;
/// Extra reach on the diagonal sweep of the mover query, meters (DC-7).
pub const MOVER_BOX_DIAGONAL: f32 = 14.23053;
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

fn dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dx, dy, dz) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    dx * dx + dy * dy + dz * dz
}

/// DC-5: nearest hookup of the direction's kind with 3D squared distance (x, y, z summed) below 225 and an
/// offset of at most 2.5 m along the reference point's second axis (index 1). Calling that axis "height" is
/// inferred (DC-O6). `None` falls back (DC-4).
pub fn find_hookup(items: &[Hookup], reference: [f32; 3], unload: bool) -> Option<Hookup> {
    let kind = hookup_kind(unload);
    items
        .iter()
        .filter(|h| h.kind == kind)
        .filter(|h| dist_sq(h.pos, reference) < HOOKUP_RADIUS_SQ && (h.pos[1] - reference[1]).abs() <= HOOKUP_HEIGHT)
        .min_by(|a, b| dist_sq(a.pos, reference).total_cmp(&dist_sq(b.pos, reference)))
        .copied()
}

/// A pile hookup (`dynamic_cargo_pile_hookup`); `pile_type` of `None` accepts every type (DC-6).
#[derive(Clone, Copy, Debug)]
pub struct PileHookup {
    pub id: u32,
    pub pos: [f32; 3],
    pub pile_type: Option<LoadType>,
}

/// DC-6: nearest pile hookup by 3D squared distance (x, y, z summed) below 625 (25 m) of the same reference
/// point; a set `pile_type` must equal the cargo's type.
pub fn find_pile(items: &[PileHookup], reference: [f32; 3], cargo: LoadType) -> Option<PileHookup> {
    items
        .iter()
        .filter(|p| p.pile_type.is_none_or(|t| t == cargo))
        .filter(|p| dist_sq(p.pos, reference) < PILE_RADIUS_SQ)
        .min_by(|a, b| dist_sq(a.pos, reference).total_cmp(&dist_sq(b.pos, reference)))
        .copied()
}

/// A map mover item and whether its model group carries the required tag (DC-7).
#[derive(Clone, Copy, Debug)]
pub struct MoverCandidate {
    pub id: u32,
    pub pos: [f32; 3],
    /// Stored bounds of the item in world space, `[min, max]` (DC-7 tests overlap, not a point).
    pub bounds: [[f32; 3]; 2],
    pub has_required_tag: bool,
}

/// DC-7 [code]: the item's stored bounds must overlap the axis-aligned box of half-size 20.125 m around the hookup
/// in x, y and z, AND the diamond: u = (x+z)/2 and v = (x-z)/2 each within 14.23053 of the hookup's own (so
/// |dx+dz| and |dx-dz| up to 28.461; not divided by sqrt 2). An item is dropped only when its bounds lie strictly
/// beyond a limit, so touching counts as inside. Winner: nearest by 3D squared distance of `pos` among tagged
/// items with a model; no further limit.
pub fn find_mover(items: &[MoverCandidate], hookup: [f32; 3]) -> Option<MoverCandidate> {
    let hu = (hookup[0] + hookup[2]) / 2.0;
    let hv = (hookup[0] - hookup[2]) / 2.0;
    items
        .iter()
        .filter(|m| {
            let [lo, hi] = m.bounds;
            let box_ok = (0..3).all(|a| hi[a] >= hookup[a] - MOVER_BOX_HALF && lo[a] <= hookup[a] + MOVER_BOX_HALF);
            let (u_lo, u_hi) = ((lo[0] + lo[2]) / 2.0, (hi[0] + hi[2]) / 2.0);
            let (v_lo, v_hi) = ((lo[0] - hi[2]) / 2.0, (hi[0] - lo[2]) / 2.0);
            let diamond_ok = u_hi >= hu - MOVER_BOX_DIAGONAL
                && u_lo <= hu + MOVER_BOX_DIAGONAL
                && v_hi >= hv - MOVER_BOX_DIAGONAL
                && v_lo <= hv + MOVER_BOX_DIAGONAL;
            m.has_required_tag && box_ok && diamond_ok
        })
        .min_by(|a, b| dist_sq(a.pos, hookup).total_cmp(&dist_sq(b.pos, hookup)))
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
    /// DC-9b: loading starts every compartment at 0, unloading at 1.0. Done (DC-9b) is all at 1.0 when loading or
    /// all at 0 when unloading; the 1.0 s finish delay applies to both directions (inferred, DC-O7).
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
        // DC-5 is 3D: the y offset counts in the squared distance (2.4^2 + 14.8^2 = 224.8 in, 2.5^2 + 14.9^2 = 228.3 out).
        assert!(find_hookup(&[h(1, 1, 0.0, 2.4, 14.8)], [0.0; 3], false).is_some());
        assert!(find_hookup(&[h(1, 1, 0.0, 2.5, 14.9)], [0.0; 3], false).is_none());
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
    fn dc6_pile_radius_and_type() {
        let pile = |id, x, t| PileHookup { id, pos: [x, 0.0, 0.0], pile_type: t };
        assert!(find_pile(&[pile(1, 25.0, None)], [0.0; 3], LoadType::Mover).is_none());
        assert!(find_pile(&[pile(1, 24.9, None)], [0.0; 3], LoadType::Mover).is_some());
        // DC-6 is 3D: y counts (24 m across, 8 m up = 640 > 625).
        assert!(find_pile(&[PileHookup { id: 1, pos: [24.0, 8.0, 0.0], pile_type: None }], [0.0; 3], LoadType::Mover).is_none());
        // A set pile type must match; an unset one accepts all.
        let items = [pile(1, 5.0, Some(LoadType::MoverBulk)), pile(2, 20.0, Some(LoadType::Mover)), pile(3, 22.0, None)];
        assert_eq!(find_pile(&items, [0.0; 3], LoadType::Mover).unwrap().id, 2);
        assert_eq!(find_pile(&items, [0.0; 3], LoadType::MoverBulk).unwrap().id, 1);
    }

    #[test]
    fn dc7_mover_box_tag_nearest() {
        let m = |id, x, z, tag| MoverCandidate { id, pos: [x, 0.0, z], bounds: [[x, 0.0, z]; 2], has_required_tag: tag };
        let items = [m(1, 2.0, 0.0, false), m(2, 10.0, 0.0, true), m(3, 5.0, 5.0, true), m(4, 21.0, 0.0, true)];
        assert_eq!(find_mover(&items, [0.0; 3]).unwrap().id, 3);
        assert!(find_mover(&[m(4, 21.0, 0.0, true)], [0.0; 3]).is_none());
        // Inside the box but outside the rotated band (|dx|+|dz| > 20.125) is culled; inside both passes.
        assert!(find_mover(&[m(5, 15.0, 15.0, true)], [0.0; 3]).is_none());
        assert!(find_mover(&[m(6, 10.0, -10.0, true)], [0.0; 3]).is_some());
        // Outside the box in y is culled.
        assert!(find_mover(&[MoverCandidate { id: 7, pos: [0.0, 21.0, 0.0], bounds: [[0.0, 21.0, 0.0]; 2], has_required_tag: true }], [0.0; 3]).is_none());
        // Nearest is by 3D distance: a close item 10 m up loses to one 5 m away on the ground.
        let up = MoverCandidate { id: 8, pos: [0.0, 3.0, 0.0], bounds: [[0.0, 3.0, 0.0]; 2], has_required_tag: true };
        let far = MoverCandidate { id: 9, pos: [4.0, 0.0, 0.0], bounds: [[4.0, 0.0, 0.0]; 2], has_required_tag: true };
        assert_eq!(find_mover(&[up, far], [0.0; 3]).unwrap().id, 8);
    }

    #[test]
    fn dc7_bounds_overlap_touching_counts_inside() {
        let b = |lo: [f32; 3], hi: [f32; 3]| MoverCandidate { id: 1, pos: lo, bounds: [lo, hi], has_required_tag: true };
        // Box: bounds starting exactly at the limit touch (inside); just beyond are dropped.
        assert!(find_mover(&[b([20.125, 0.0, 0.0], [25.0, 0.0, 0.0])], [0.0; 3]).is_some());
        assert!(find_mover(&[b([20.126, 0.0, 0.0], [25.0, 0.0, 0.0])], [0.0; 3]).is_none());
        // A big item whose center is outside still counts when its bounds reach inside.
        assert!(find_mover(&[b([-50.0, 0.0, 0.0], [-20.0, 0.0, 0.0])], [0.0; 3]).is_some());
        // Diamond (u = (x+z)/2 within 14.23053, so dx+dz up to 28.461, not 20.125): a point at dx=14, dz=14 is in.
        assert!(find_mover(&[b([14.0, 0.0, 14.0], [14.0, 0.0, 14.0])], [0.0; 3]).is_some());
        assert!(find_mover(&[b([14.3, 0.0, 14.3], [14.3, 0.0, 14.3])], [0.0; 3]).is_none());
        // Diamond overlap by bounds: min corner outside, max corner reaching in.
        assert!(find_mover(&[b([14.3, 0.0, 14.3], [18.0, 0.0, 18.0])], [0.0; 3]).is_none());
        assert!(find_mover(&[b([10.0, 0.0, 14.3], [14.3, 0.0, 14.3])], [0.0; 3]).is_some());
        // Hookup not at the origin: limits are relative to its own u, v.
        assert!(find_mover(&[b([114.0, 0.0, 214.0], [114.0, 0.0, 214.0])], [100.0, 0.0, 200.0]).is_some());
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
    fn dc9_unload_decrements_and_clamps() {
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
    fn dc9b_unload_starts_full_and_finishes_with_same_delay() {
        let mut f = Fill::new(2, true);
        assert_eq!((f.level(0), f.level(1)), (1.0, 1.0));
        f.advance(0, 0, 1.0);
        assert!(!f.all_done());
        f.advance(1, 1, 2.0);
        assert!(f.all_done());
        // Same 1.0 s delay when unloading (inferred, DC-O7).
        assert!(!f.tick_finish(0.9));
        assert!(f.tick_finish(0.2));
        assert_eq!(Fill::new(1, false).level(0), 0.0);
    }

    #[test]
    fn gap6_cargo_open_items_stay_stubs() {
        assert_eq!(stock_fill_step_per_second(), None);
        assert_eq!(uses_smooth_fill(true), None);
    }
}
