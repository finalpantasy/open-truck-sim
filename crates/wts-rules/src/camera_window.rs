//! Hookup speed camera window and truck limit store. Source: `A:/dev/wts-re/specs/tolls-enforcement-complete.md` O19
//! (camera window and threshold) and O9 (limit store with the special-job cap, speeding trigger) [code, oracle tables
//! toll-camfire, toll-lcap, toll-speedrule]. Pure functions; the lane lookup that supplies `lane_limit` is the caller's.

/// O19. Cached threshold kept when > 0; otherwise `lane_limit` L gives `(1 + tolerance) x L`, with L <= 0 or float max
/// giving float max (never fires). Fires when `thr <= |v| <= max_speed`, both ends inclusive. Returns `(fires, threshold)`.
pub fn camera_window(cached_thr: f32, tolerance: f32, max_speed: f32, v: f32, lane_limit: f32) -> (bool, f32) {
    let thr = if cached_thr > 0.0 {
        cached_thr
    } else if lane_limit <= 0.0 || lane_limit == f32::MAX {
        f32::MAX
    } else {
        (1.0 + tolerance) * lane_limit
    };
    let a = v.abs();
    (thr <= a && a <= max_speed, thr)
}

/// O9 limit store: with a special transport job, a stored limit of 0 becomes the cap, a positive one becomes
/// `min(L, cap)`, a negative one is unchanged; without a special job it is unchanged.
pub fn store_limit(l: f32, cap: f32, special_job: bool) -> f32 {
    if !special_job {
        l
    } else if l == 0.0 {
        cap
    } else if l > 0.0 {
        l.min(cap)
    } else {
        l
    }
}

/// O9 speeding trigger: with L > 0 reports when `max(1.1 L, L + 2.2352) <= v` (signed speed, inclusive); L <= 0 never.
pub fn speeding_fires(l: f32, v: f32) -> bool {
    l > 0.0 && (1.1 * l).max(l + 2.2352) <= v
}
