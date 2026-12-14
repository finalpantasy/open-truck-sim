//! The job's route on the maps and its row on the route advisor
//! (`docs/jobs.md`). The job (`freight.rs`) leaves here what is to be shown;
//! the mini-map, the world map and the advisor read it while they draw.
//!
//! A frame formats text into fixed buffers and walks the line's points: no
//! heap allocation. The line itself is built once per search, on a worker.

use std::fmt::Write;
use std::sync::{Arc, Mutex};

use wts_freight::route::Line;
use wts_nav::gps::shown as gps_shown;
use wts_render::overlay::{LineView, Overlay, TextBuf};

/// hud-complete.md 4.7: the active route's colour, `map_data` field `navigation_current_color`, code default
/// `FF0C42DF` (ABGR, so #DF420C), which the stock `/def/map_data.sii` does not set. Measured #DE430B to #E0430C.
pub const COLOR: [u8; 4] = [0xDF, 0x42, 0x0C, 255];
static NAVIGATION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::from_le_bytes(COLOR));

/// Sets the route's color from the game's map data (`map.rs`, `MapStyle`).
pub fn set_color(c: [u8; 4]) {
    NAVIGATION.store(u32::from_le_bytes(c), std::sync::atomic::Ordering::Relaxed);
}

/// The route's color.
pub fn color() -> [u8; 4] {
    NAVIGATION.load(std::sync::atomic::Ordering::Relaxed).to_le_bytes()
}
/// Line pieces drawn at most in one map.
const MAX_PIECES: usize = 2400;

struct Shown {
    line: Arc<Line>,
    /// The segment the truck is on: the line is drawn from there.
    segment: usize,
    /// The row's text ("0h 12min  3.4 mi  Elegrid").
    row: TextBuf<64>,
    /// False once the truck has parked: the lanes behind it are no longer the way, only the mark stays.
    show_line: bool,
    /// Seconds left on the game clock, game metres left and miles (else km): the arrival strip (gps-complete.md 8.2).
    left: (f64, f64, bool),
    /// The destination's place on the map (x, z).
    target: [f64; 2],
}

static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);
/// A world map view asked for by the job's scripted pictures: open or closed, centre (x, z), metres per design unit.
static MAP_VIEW: Mutex<Option<(bool, [f64; 2], f64)>> = Mutex::new(None);

/// Counts the routes set (the streamer follows the shown route: `Flight::follow_shown_route`).
static SET_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times a route (or none) has been set.
pub fn set_count() -> u64 {
    SET_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

/// A new route (or none).
pub fn set(line: Option<Arc<Line>>, target: [f64; 2]) {
    SET_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut g) = SHOWN.lock() {
        *g = line.map(|line| Shown { line, segment: 0, row: TextBuf::new(), target, show_line: true, left: (0.0, 0.0, true) });
    }
}

/// Stops drawing the line (the destination's mark stays): the truck is parked in the yard.
pub fn hide_line() {
    if let Ok(mut g) = SHOWN.lock()
        && let Some(s) = g.as_mut()
    {
        s.show_line = false;
    }
}

/// This frame's progress: the segment the truck is on and the row's text parts.
/// `seconds` is the time left on the game's clock, `metres` what is left in game metres; rounded as the strip
/// rounds them (gps-complete.md 8.3: minutes half up; km half up, then miles truncated).
pub fn progress(segment: usize, seconds: f64, metres: f64, miles: bool, name: &str) {
    if let Ok(mut g) = SHOWN.lock()
        && let Some(s) = g.as_mut()
    {
        s.segment = segment;
        s.left = (seconds, metres, miles);
        s.row.clear();
        let minutes = gps_shown::minutes(seconds);
        let _ = write!(s.row, " {}h {:02}min   {} {}   {name}", minutes / 60, minutes % 60, gps_shown::strip_distance(metres, miles), unit(miles));
    }
}

/// The strip's unit word.
pub fn unit(miles: bool) -> &'static str {
    if miles { "mi" } else { "km" }
}

/// The shown route for another painter (the cab GPS screen, gps.rs): its points, the segment
/// the truck is on when the line is still drawn, and the destination.
pub fn with_line(f: &mut dyn FnMut(&[[f32; 2]], Option<usize>, [f64; 2])) {
    if let Ok(g) = SHOWN.try_lock()
        && let Some(s) = g.as_ref()
    {
        f(&s.line.pts, s.show_line.then_some(s.segment), s.target);
    }
}

/// The shown route as a whole, for the arrow layer of another painter (gps.rs): the line and the segment the truck is on
/// when the line is still drawn.
pub fn with_shown(f: &mut dyn FnMut(&Line, Option<usize>)) {
    if let Ok(g) = SHOWN.try_lock()
        && let Some(s) = g.as_ref()
    {
        f(&s.line, s.show_line.then_some(s.segment));
    }
}

/// Asks the advisor to open the world map on a view, or to close it.
pub fn ask_map(open: bool, center: [f64; 2], scale: f64) {
    if let Ok(mut g) = MAP_VIEW.lock() {
        *g = Some((open, center, scale));
    }
}

pub fn take_map() -> Option<(bool, [f64; 2], f64)> {
    MAP_VIEW.lock().ok().and_then(|mut g| g.take())
}

/// The part of the segment `a`..`b` inside the rectangle (x, y, width, height), if any.
fn clip(a: [f32; 2], b: [f32; 2], r: [f32; 4]) -> Option<([f32; 2], [f32; 2])> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [(-dx, a[0] - r[0]), (dx, r[0] + r[2] - a[0]), (-dy, a[1] - r[1]), (dy, r[1] + r[3] - a[1])] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
    }
    (t0 < t1).then(|| ([a[0] + dx * t0, a[1] + dy * t0], [a[0] + dx * t1, a[1] + dy * t1]))
}

/// Walks the line from segment `first` on, as pieces in window pixels clipped to
/// `inner`, and gives each to `emit` (start, end). Points closer together on
/// screen than a step are joined; the step grows until the pieces fit.
fn pieces(pts: &[[f32; 2]], first: usize, to_px: &dyn Fn(f32, f32) -> [f32; 2], inner: [f32; 4], emit: &mut dyn FnMut([f32; 2], [f32; 2])) {
    let mut step = 2.5f32;
    loop {
        let (mut last, mut count) = (to_px(pts[first][0], pts[first][1]), 0usize);
        for (i, p) in pts.iter().enumerate().skip(first + 1) {
            let q = to_px(p[0], p[1]);
            if (q[0] - last[0]).hypot(q[1] - last[1]) >= step || i == pts.len() - 1 {
                count += usize::from(clip(last, q, inner).is_some());
                last = q;
            }
        }
        if count <= MAX_PIECES {
            break;
        }
        step *= (count as f32 / MAX_PIECES as f32).max(1.3);
    }
    let mut last = to_px(pts[first][0], pts[first][1]);
    for (i, p) in pts.iter().enumerate().skip(first + 1) {
        let q = to_px(p[0], p[1]);
        if (q[0] - last[0]).hypot(q[1] - last[1]) < step && i != pts.len() - 1 {
            continue;
        }
        if let Some((a, b)) = clip(last, q, inner) {
            emit(a, b);
        }
        last = q;
    }
}

/// Draws the route from the truck on, over a map drawn with `view`, `half`
/// pixels to each side of its middle, and the destination's mark.
/// `half` is the band's half width in pixels, `mark` the destination mark's.
pub fn draw(o: &mut Overlay, view: &LineView, half: f32, mark: f32) {
    let Ok(g) = SHOWN.try_lock() else { return };
    let Some(s) = g.as_ref() else { return };
    if view.tilt != 0.0 {
        return draw_tilted(o, view, s, half, mark);
    }
    let pts = &s.line.pts;
    let (cos, sin) = (view.turn.cos(), view.turn.sin());
    let to_px = |x: f32, z: f32| {
        let (dx, dy) = ((x - view.center[0]) * view.zoom, (z - view.center[1]) * view.zoom);
        [view.origin[0] + dx * cos - dy * sin, view.origin[1] + dx * sin + dy * cos]
    };
    // The line keeps inside the map by its own half width.
    let inner = [view.clip[0] + half, view.clip[1] + half, (view.clip[2] - 2.0 * half).max(0.0), (view.clip[3] - 2.0 * half).max(0.0)];
    if pts.len() >= 2 && s.show_line {
        let first = s.segment.min(pts.len() - 2);
        pieces(pts, first, &to_px, inner, &mut |a, b| {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let len = dx.hypot(dy).max(1e-6);
            let (nx, ny) = (-dy / len * half, dx / len * half);
            o.solid([[a[0] + nx, a[1] + ny], [b[0] + nx, b[1] + ny], [a[0] - nx, a[1] - ny], [b[0] - nx, b[1] - ny]], color());
            // A square over the joint closes the notch a bend leaves between two pieces.
            o.rect(b[0] - half, b[1] - half, 2.0 * half, 2.0 * half, color());
        });
    }
    // The destination: a white square with a dark rim, when it is inside the map.
    let t = to_px(s.target[0] as f32, s.target[1] as f32);
    let d = mark * 1.6;
    if t[0] - d >= view.clip[0] && t[1] - d >= view.clip[1] && t[0] + d <= view.clip[0] + view.clip[2] && t[1] + d <= view.clip[1] + view.clip[3] {
        o.rect(t[0] - d - 1.0, t[1] - d - 1.0, 2.0 * d + 2.0, 2.0 * d + 2.0, [20, 20, 20, 255]);
        o.rect(t[0] - d, t[1] - d, 2.0 * d, 2.0 * d, [255, 255, 255, 255]);
        o.rect(t[0] - d * 0.5, t[1] - d * 0.5, d, d, color());
    }
}

/// [`draw`] for a tilted view: the band lies on the ground, `half` ground pixels to each side
/// (its width at the truck), so it narrows with distance as the roads under it do. The quads are
/// cut to the map's rectangle by the overlay, not here.
fn draw_tilted(o: &mut Overlay, view: &LineView, s: &Shown, half: f32, mark: f32) {
    /// Pieces deeper than this are a pixel at the horizon.
    const FAR: f32 = 24.0;
    o.clip(Some(view.clip));
    let pts = &s.line.pts;
    if pts.len() >= 2 && s.show_line {
        let first = s.segment.min(pts.len() - 2);
        let mut last = view.ground(pts[first]);
        let mut count = 0;
        for (i, p) in pts.iter().enumerate().skip(first + 1) {
            let q = view.ground(*p);
            if (q[0] - last[0]).hypot(q[1] - last[1]) < 2.0 && i != pts.len() - 1 {
                continue;
            }
            let ends = (last, q);
            last = q;
            if view.depth(ends.0) > FAR.min(view.far) && view.depth(ends.1) > FAR.min(view.far) {
                continue;
            }
            let Some((a, b)) = view.in_front(ends.0, ends.1) else { continue };
            if count == MAX_PIECES {
                break;
            }
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let len = dx.hypot(dy).max(1e-6);
            let (ax, ay) = (dx / len * half, dy / len * half);
            // Half a width past each end closes the notch a bend leaves between two pieces.
            let corner = |p: [f32; 2], along: f32, side: f32| view.window([p[0] + ax * along * 0.5 - ay * side, p[1] + ay * along * 0.5 + ax * side]);
            if let (Some(c0), Some(c1), Some(c2), Some(c3)) = (corner(a, -1.0, 1.0), corner(b, 1.0, 1.0), corner(a, -1.0, -1.0), corner(b, 1.0, -1.0)) {
                o.solid([c0, c1, c2, c3], color());
                count += 1;
            }
        }
    }
    if let Some(t) = view.window(view.ground([s.target[0] as f32, s.target[1] as f32])) {
        let d = mark * 1.6;
        if t[0] - d >= view.clip[0] && t[1] - d >= view.clip[1] && t[0] + d <= view.clip[0] + view.clip[2] && t[1] + d <= view.clip[1] + view.clip[3] {
            o.rect(t[0] - d - 1.0, t[1] - d - 1.0, 2.0 * d + 2.0, 2.0 * d + 2.0, [20, 20, 20, 255]);
            o.rect(t[0] - d, t[1] - d, 2.0 * d, 2.0 * d, [255, 255, 255, 255]);
            o.rect(t[0] - d * 0.5, t[1] - d * 0.5, d, d, color());
        }
    }
    // Crossroad arrows over the band, first leg only, tilted levels 0 and 1 (route_arrows.rs, GPS-RB3).
    if super::route_arrows::ARROWS_READ && pts.len() >= 2 && s.show_line {
        let first = s.segment.min(pts.len() - 2);
        if let Some(&cur) = s.line.elem.get(first).filter(|&&e| e != u32::MAX) {
            super::route_arrows::lay(&s.line.elements, cur as usize, half / view.zoom, &mut |d| {
                if let Some(q) = super::route_arrows::laid_dart(&|p| view.ground(p), d, half)
                    && let [Some(a), Some(b), Some(n), Some(e)] = q.map(|p| view.window(p))
                {
                    for t in super::route_arrows::triangles([a, b, n, e]) {
                        o.solid(t, super::route_arrows::COLOR);
                    }
                }
            });
        }
    }
    o.clip(None);
}

#[cfg(test)]
mod tests {
    use super::{clip, pieces};

    #[test]
    fn clip_keeps_the_part_inside() {
        let r = [10.0, 10.0, 100.0, 50.0];
        assert_eq!(clip([0.0, 20.0], [200.0, 20.0], r), Some(([10.0, 20.0], [110.0, 20.0])));
        assert_eq!(clip([0.0, 0.0], [5.0, 100.0], r), None);
        assert_eq!(clip([20.0, 20.0], [30.0, 30.0], r), Some(([20.0, 20.0], [30.0, 30.0])));
    }

    fn collect(pts: &[[f32; 2]], first: usize, inner: [f32; 4]) -> Vec<([f32; 2], [f32; 2])> {
        let mut out = Vec::new();
        pieces(pts, first, &|x, z| [x, z], inner, &mut |a, b| out.push((a, b)));
        out
    }

    #[test]
    fn the_line_is_drawn_from_the_trucks_segment_on() {
        // Three segments east, 40 m each; the truck is on the second: nothing of the first is drawn.
        let pts = [[0.0, 50.0], [40.0, 50.0], [80.0, 50.0], [120.0, 50.0]];
        let all = [0.0, 0.0, 200.0, 100.0];
        let p = collect(&pts, 1, all);
        assert_eq!(p.first().map(|p| p.0), Some([40.0, 50.0]));
        assert_eq!(p.last().map(|p| p.1), Some([120.0, 50.0]));
        // After the last segment's start only that segment is left.
        let p = collect(&pts, 2, all);
        assert_eq!((p.first().map(|p| p.0), p.last().map(|p| p.1)), (Some([80.0, 50.0]), Some([120.0, 50.0])));
    }

    #[test]
    fn pieces_outside_the_map_are_not_drawn() {
        let pts = [[0.0, 50.0], [300.0, 50.0]];
        let p = collect(&pts, 0, [100.0, 0.0, 50.0, 100.0]);
        assert_eq!(p, vec![([100.0, 50.0], [150.0, 50.0])]);
    }

    #[test]
    fn a_long_line_is_joined_into_a_bounded_number_of_pieces() {
        // 60000 points a pixel apart: more than the budget, so the step grows.
        let pts: Vec<[f32; 2]> = (0..60_000).map(|i| [i as f32, 10.0 + (i % 2) as f32 * 0.1]).collect();
        let p = collect(&pts, 0, [0.0, 0.0, 70_000.0, 100.0]);
        assert!(p.len() <= super::MAX_PIECES, "{}", p.len());
        assert!(!p.is_empty());
    }
}

/// What the job card shows (specs/hud-driving.md 2.3): set when a job begins, cleared when it ends.
#[derive(Clone, Debug, Default)]
pub struct JobCard {
    /// The cargo's token, which names its icon `/material/ui/cargo_icons/<token>.mat`.
    pub cargo: String,
    /// The cargo definition's own name; empty shows the token made readable.
    pub name: String,
    pub mass_kg: f32,
    pub pay: f64,
    pub city: String,
    pub company: String,
}

static JOB: Mutex<Option<JobCard>> = Mutex::new(None);
/// Counts [`set_job`] calls, so a painter rebuilds its card texts only when the card changed
/// (cloning the card every frame allocates).
static JOB_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A job begins (or ends, with none).
pub fn set_job(card: Option<JobCard>) {
    if let Ok(mut g) = JOB.lock() {
        *g = card;
        JOB_GEN.fetch_add(1, std::sync::atomic::Ordering::Release);
    }
}

/// Changes each time the job card is set; read it before [`job`].
pub fn job_generation() -> u64 {
    JOB_GEN.load(std::sync::atomic::Ordering::Acquire)
}

/// The job card, when a job is on.
pub fn job() -> Option<JobCard> {
    JOB.lock().ok().and_then(|g| g.clone())
}

/// Seconds left, game metres left and miles (else km) on the shown route: the arrival strip's numbers.
pub fn eta() -> Option<(f64, f64, bool)> {
    SHOWN.lock().ok().and_then(|g| g.as_ref().map(|s| s.left))
}

/// A cargo token as a name: `clothes` to `Clothes`, `hay_bales` to `Hay bales`. PLACEHOLDER: the game's own display
/// names live in its locale files, which are not read yet.
pub fn cargo_name(token: &str) -> String {
    let mut s = token.replace('_', " ");
    if let Some(c) = s.get(..1).map(str::to_uppercase) {
        s.replace_range(..1, &c);
    }
    s
}

#[cfg(test)]
mod card_tests {
    use super::*;

    #[test]
    fn mass_and_names() {
        assert_eq!(cargo_name("hay_bales"), "Hay bales");
    }
}
