//! The planned route the streamer can prefetch along.
//!
//! [`Streamer::set_route`](crate::Streamer::set_route) takes the player's
//! planned route as a polyline of map positions (`[x, z]`, metres, `f64`, in
//! travel order). While the camera is on the route the streamer loads the
//! sectors the route will reach before the velocity estimate can see them.
//!
//! # How it works
//!
//! - The polyline is stored coarse: points closer than 250 m of path are
//!   merged and chords longer than 500 m are split. Next to a 5.5 km load
//!   radius the error is nothing, and a route of any length costs the same
//!   per frame.
//! - Every frame the camera is projected on the few segments around where it
//!   was last frame. On the route means within `rejoin_m` to get on and
//!   within `corridor_m` to stay on.
//! - On the route, each time the camera has moved 100 m along it, the
//!   streamer marks the sectors within the load radius of the route from
//!   `behind_m` behind the camera to `ahead_m` ahead. Marked sectors ahead
//!   are queued; marked sectors stay loaded.
//! - Loads start in this order: sectors within the load radius of the camera
//!   (nearest first), then route sectors (the one the route reaches first,
//!   first), then sectors only the velocity estimate wants. The velocity estimate
//!   keeps running, so a wrong route costs memory, never a late sector.
//! - Off the route (farther than `corridor_m`) the marks are kept for
//!   `leave_grace_s`, then dropped, and the streamer is exactly the velocity
//!   streamer again. While off the route 256 segments are searched per frame
//!   for a place to rejoin, anywhere on the route.
//!
//! Route sectors that the velocity rule does not want yet are prefetch: they
//! start only while memory use is under `prefetch_budget_share` of the
//! budget, and they never evict a sector the camera's reach wants.
//!
//! # The defaults, from measured times (gate route, 2026-12-05)
//!
//! - `ahead_m` 5,000 m. A cached sector loads in 117 ms (p95) and a cold one
//!   builds in 840 ms (p95, worst 1,255 ms), 8 at a time. A turn in the route
//!   brings at most one row of four new sectors, so 2 s covers the loads. The
//!   distance is set by what is free to hold, not by load time: 5 km is 167 s
//!   at highway speed (30 m/s) and 55 s at the gate flight's 91 m/s, against
//!   16 s from the velocity estimate, and it is the most that keeps every loaded
//!   sector within the `f32` render limit (5,000 + 750 corridor + 6,000 keep
//!   radius + one 4,000 m sector = 15,750 m of 16,000 m).
//! - `behind_m` 2,000 m, kept within 6,000 m of the route: a sector behind is
//!   held until the camera is about 8 km past it along the route (67 s at
//!   30 m/s), so backing up or a missed turn costs no load.
//! - `corridor_m` 750 m, `rejoin_m` 500 m. Wider than a highway interchange, a
//!   rest area or a fuel stop beside the road, so those do not drop the
//!   route; far narrower than a sector, so a real detour does.
//! - `leave_grace_s` 15 s: longer than the 10 s thrash window, so leaving and
//!   coming straight back never reloads a sector that was just dropped.
//! - `prefetch_budget_share` 0.85: the last 15% of the budget (307 MiB of
//!   2 GiB, three of the largest packages) is always free for the sectors
//!   around the camera.
//!
//! # Measured (`stream_fly`, gate route, 91 m/s, warm cache, 2026-12-05)
//!
//! | run | late | thrash | smallest head start | p95 update | worst update | peak held |
//! |---|---|---|---|---|---|---|
//! | no route | 0 | 0 | 7.5 s | 0.0053 ms | 0.033 ms | 910 MiB |
//! | route planned | 0 | 0 | 39.1 s | 0.0076 ms | 0.044 ms | 947 MiB |
//! | route, 3 km detour from km 18 to km 30 | 0 | 0 | 8.5 s | 0.0079 ms | 0.042 ms | 950 MiB |
//!
//! Update times are on-core time of `Streamer::update`. On the detour the
//! head start falls back to what the velocity estimate gives, as it should; the
//! slowest update in the 2 s after leaving ran 0.023 ms and after rejoining
//! 0.039 ms.

/// Settings for route prefetch. See the [module docs](self) for the numbers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RouteConfig {
    /// The camera leaves the route when it is farther than this from it, metres.
    pub corridor_m: f64,
    /// The camera joins the route when it is within this of it, metres.
    pub rejoin_m: f64,
    /// Sectors within the load radius of this much route ahead are loaded, metres.
    pub ahead_m: f64,
    /// Sectors near this much route behind the camera stay loaded, metres.
    pub behind_m: f64,
    /// A loaded route sector is kept within `load_radius + keep_margin_m` of the marked route.
    pub keep_margin_m: f64,
    /// After leaving the route its sectors are kept this long, seconds.
    pub leave_grace_s: f64,
    /// Prefetch loads start only while memory use is under this share of the budget.
    pub prefetch_budget_share: f64,
}

impl Default for RouteConfig {
    fn default() -> Self {
        RouteConfig { corridor_m: 750.0, rejoin_m: 500.0, ahead_m: 5000.0, behind_m: 2000.0, keep_margin_m: 500.0, leave_grace_s: 15.0, prefetch_budget_share: 0.85 }
    }
}

/// Points closer than this along the path are merged, metres.
const MIN_STEP: f64 = 250.0;
/// Chords longer than this are split, metres.
const MAX_STEP: f64 = 500.0;
/// The route window is marked again when the camera moved this far along the route, metres.
pub(crate) const MARK_STEP: f64 = 100.0;
/// Segments searched per frame for a place to rejoin while off the route.
pub(crate) const SCAN_PER_FRAME: usize = 256;

/// The coarse polyline: points and the true path length up to each.
#[derive(Debug, Default)]
pub(crate) struct Path {
    pub pts: Vec<[f64; 2]>,
    pub cum: Vec<f64>,
}

impl Path {
    pub fn clear(&mut self) {
        self.pts.clear();
        self.cum.clear();
    }

    /// Number of segments (0 when there is no route).
    pub fn segs(&self) -> usize {
        self.pts.len().saturating_sub(1)
    }

    pub fn set(&mut self, points: &[[f64; 2]]) {
        self.clear();
        let mut pts = points.iter().copied().filter(|p| p[0].is_finite() && p[1].is_finite());
        let Some(first) = pts.next() else { return };
        self.pts.push(first);
        self.cum.push(0.0);
        let (mut prev, mut run) = (first, 0.0f64);
        let mut pending = false;
        let push = |me: &mut Path, q: [f64; 2], run: f64| {
            let (k, ck) = (me.pts[me.pts.len() - 1], me.cum[me.cum.len() - 1]);
            let chord = ((q[0] - k[0]).powi(2) + (q[1] - k[1]).powi(2)).sqrt();
            let parts = (chord / MAX_STEP).ceil().max(1.0) as usize;
            for j in 1..=parts {
                let t = j as f64 / parts as f64;
                me.pts.push([k[0] + (q[0] - k[0]) * t, k[1] + (q[1] - k[1]) * t]);
                me.cum.push(ck + (run - ck) * t);
            }
        };
        for q in pts {
            run += ((q[0] - prev[0]).powi(2) + (q[1] - prev[1]).powi(2)).sqrt();
            prev = q;
            pending = true;
            if run - self.cum[self.cum.len() - 1] >= MIN_STEP {
                push(self, q, run);
                pending = false;
            }
        }
        if pending && run > self.cum[self.cum.len() - 1] {
            push(self, prev, run);
        }
        if self.pts.len() < 2 {
            self.clear();
        }
    }
}

/// Distance from `p` to the segment `a`-`b` and where on the segment (0..=1) the nearest point is.
pub(crate) fn point_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> (f64, f64) {
    let d = [b[0] - a[0], b[1] - a[1]];
    let len2 = d[0] * d[0] + d[1] * d[1];
    let t = if len2 > 0.0 { (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (x, z) = (a[0] + d[0] * t - p[0], a[1] + d[1] * t - p[1]);
    ((x * x + z * z).sqrt(), t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_coarse_and_keeps_its_length() {
        let mut p = Path::default();
        // 10 km east in 10 m steps, then one 3 km jump north.
        let mut pts: Vec<[f64; 2]> = (0..=1000).map(|i| [f64::from(i) * 10.0, 0.0]).collect();
        pts.push([10_000.0, 3000.0]);
        p.set(&pts);
        assert!((p.cum[p.cum.len() - 1] - 13_000.0).abs() < 1e-6);
        assert_eq!(p.pts[p.pts.len() - 1], [10_000.0, 3000.0]);
        for w in p.cum.windows(2) {
            assert!(w[1] - w[0] >= MIN_STEP - 1e-6 && w[1] - w[0] <= MAX_STEP + 1e-6, "{w:?}");
        }
        p.set(&[[0.0, 0.0]]);
        assert_eq!(p.segs(), 0);
    }

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct Counting;
    thread_local! { static COUNT: Cell<usize> = const { Cell::new(0) }; }
    // SAFETY: forwards to the system allocator unchanged.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            COUNT.with(|c| c.set(c.get() + 1));
            unsafe { System.alloc(l) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            COUNT.with(|c| c.set(c.get() + 1));
            unsafe { System.dealloc(p, l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            COUNT.with(|c| c.set(c.get() + 1));
            unsafe { System.realloc(p, l, n) }
        }
    }
    #[global_allocator]
    static A: Counting = Counting;

    /// Setting a route again (same or shorter) reuses the path's buffers: only a longer route than any before grows them.
    #[test]
    fn set_reuses_buffers_after_warm_up() {
        let long: Vec<[f64; 2]> = (0..=2000).map(|i| [f64::from(i) * 10.0, 0.0]).collect();
        let short: Vec<[f64; 2]> = (0..=500).map(|i| [f64::from(i) * 10.0, 5.0]).collect();
        let mut p = Path::default();
        p.set(&long);
        let before = COUNT.with(Cell::get);
        for _ in 0..20 {
            p.set(&short);
            p.set(&long);
        }
        let n = COUNT.with(Cell::get) - before;
        assert_eq!(n, 0, "Path::set allocated {n} times after warm-up");
    }
}
