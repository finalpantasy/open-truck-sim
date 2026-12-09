//! The driving dashboard of `ots play`, drawn with `wts_render::overlay`.
//!
//! Bottom right: speed (mph; km/h when the game is ETS2), range and gear
//! (R, N, D with the gear number; grey while a shift is in progress), an rpm
//! bar with the engine's limit from the truck data, the parking brake lamp
//! and a fuel placeholder. Top centre: the notice line. Top left: the
//! frame-time readout (F3). Bottom left: the key help (F1).
//!
//! Everything scales with the window's height (the unit is 1/900 of it) and
//! sits on dark panels, so it reads the same over road, truck or bright sky.
//!
//! `wts-drive` does not report a cruise control or a retarder state in
//! `TruckState` (12-05), so the dashboard shows neither.
//!
//! Other code posts a notice with [`notice`] or [`notice_fmt`] from any
//! thread: a fixed queue of [`NOTICE_CAPACITY`] lines of at most
//! [`NOTICE_BYTES`] bytes, no allocation. A full queue drops its oldest line.
//!
//! Environment: `OTS_HUD=0` turns the overlay off (for cost comparisons),
//! `OTS_HUD=all` starts with the help, the frame-time readout and a test
//! notice on (for pictures).

use std::fmt::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

use anyhow::Result;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::KeyCode;
use wts_drive::{TruckSpec, TruckState};
use wts_formats::vfs::Vfs;
use wts_nav::Graph;
use wts_render::Renderer;
use wts_render::overlay::{Overlay, TextBuf, system_font};

use crate::ui::adviser::{Adviser, UiInput};

/// Notices that can wait at once.
pub const NOTICE_CAPACITY: usize = 8;
/// Longest notice, bytes; the rest is cut off.
pub const NOTICE_BYTES: usize = 96;

static SHOW_HELP: AtomicBool = AtomicBool::new(false);
static SHOW_TIMES: AtomicBool = AtomicBool::new(false);
/// `--no-hud`: no overlay at all.
static HIDE: AtomicBool = AtomicBool::new(false);
/// The world clock's hour as `f32` bits (a NaN while the clock is off), and whether the truck's lights are on.
static WORLD_HOURS: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());
static WORLD_LIGHTS: AtomicBool = AtomicBool::new(false);
/// The hour the route advisor's clock shows (its own clock while the world clock is off), as `f32` bits; NaN before the first frame.
static SHOWN_HOURS: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());

/// The advisor publishes the hour it shows, so the dash screen reads the same clock.
pub(crate) fn clock_shown(hours: f32) {
    SHOWN_HOURS.store(hours.to_bits(), Ordering::Relaxed);
}

/// The hour the advisor's clock shows now, once it has drawn a frame.
pub(crate) fn shown_hours() -> Option<f32> {
    Some(f32::from_bits(SHOWN_HOURS.load(Ordering::Relaxed))).filter(|h| !h.is_nan())
}

/// `--no-hud`: the overlay draws nothing, for clean pictures. Call before [`Hud::new`].
pub fn hide(on: bool) {
    HIDE.store(on, Ordering::Relaxed);
}

/// Once a frame: the world clock's hour (none while it is off) and the truck's lights, for the route advisor.
pub fn world(hours: Option<f32>, lights: bool) {
    WORLD_HOURS.store(hours.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
    WORLD_LIGHTS.store(lights, Ordering::Relaxed);
}

struct Notices {
    lines: [TextBuf<NOTICE_BYTES>; NOTICE_CAPACITY],
    first: usize,
    len: usize,
}

static NOTICES: Mutex<Option<Notices>> = Mutex::new(None);

/// Shows a line at the top of the window for a few seconds, for example
/// "teleported to Reno" or "wheel connected". Any thread; does not allocate.
pub fn notice(text: &str) {
    notice_fmt(format_args!("{text}"));
}

/// [`notice`] with formatting: `hud::notice_fmt(format_args!("teleported to {city}"))`.
pub fn notice_fmt(args: std::fmt::Arguments<'_>) {
    let Ok(mut guard) = NOTICES.lock() else { return };
    let q = guard.get_or_insert_with(|| Notices { lines: std::array::from_fn(|_| TextBuf::new()), first: 0, len: 0 });
    if q.len == NOTICE_CAPACITY {
        q.first = (q.first + 1) % NOTICE_CAPACITY;
        q.len -= 1;
    }
    let line = &mut q.lines[(q.first + q.len) % NOTICE_CAPACITY];
    line.clear();
    let _ = line.write_fmt(args);
    q.len += 1;
}

/// Set by [`covered`]: a full-screen panel is up.
static COVERED: AtomicBool = AtomicBool::new(false);

/// While on, the route advisor with its mini-map and the key help are not drawn (job_menu.rs: the job
/// list is up and would only show them dimmed around its edges).
pub fn covered(on: bool) {
    COVERED.store(on, Ordering::Relaxed);
}

/// Set by [`clear_notices`]: the line on screen goes at the next frame.
static CLEAR: AtomicBool = AtomicBool::new(false);

/// Takes down the notice on screen and drops the waiting ones (job_menu.rs: the delivered panel
/// replaces "Parked: uncouple the trailer"). Any thread; does not allocate.
pub fn clear_notices() {
    if let Ok(mut guard) = NOTICES.lock()
        && let Some(q) = guard.as_mut()
    {
        q.len = 0;
    }
    CLEAR.store(true, Ordering::Relaxed);
}

/// Takes the oldest waiting notice into `out`; false when none waits.
fn next_notice(out: &mut TextBuf<NOTICE_BYTES>) -> (bool, usize) {
    let Ok(mut guard) = NOTICES.lock() else { return (false, 0) };
    let Some(q) = guard.as_mut() else { return (false, 0) };
    if q.len == 0 {
        return (false, 0);
    }
    out.clear();
    let _ = out.write_str(q.lines[q.first].as_str());
    q.first = (q.first + 1) % NOTICE_CAPACITY;
    q.len -= 1;
    (true, q.len)
}

/// What the keys and the mouse asked of the route advisor and the world map since the last frame, and whether the left button is down.
static INPUT: Mutex<(UiInput, bool)> = Mutex::new((UiInput { map_toggle: false, zoom_cycle: false, wheel: 0.0, drag: [0.0; 2], cursor: [0.0; 2] }, false));

/// A window event that is not a key: the mouse pans and zooms the world map.
pub fn window_event(event: &WindowEvent) {
    let Ok(mut g) = INPUT.lock() else { return };
    match event {
        WindowEvent::CursorMoved { position, .. } => {
            let p = [position.x as f32, position.y as f32];
            if g.1 {
                g.0.drag = [g.0.drag[0] + p[0] - g.0.cursor[0], g.0.drag[1] + p[1] - g.0.cursor[1]];
            }
            g.0.cursor = p;
        }
        WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => g.1 = *state == ElementState::Pressed,
        WindowEvent::MouseWheel { delta, .. } => {
            g.0.wheel += match delta {
                MouseScrollDelta::LineDelta(_, y) => *y,
                MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
            }
        }
        _ => {}
    }
}

fn take_input() -> UiInput {
    let Ok(mut g) = INPUT.lock() else { return UiInput::default() };
    let taken = g.0;
    g.0 = UiInput { cursor: taken.cursor, ..UiInput::default() };
    taken
}

/// A key the window got: F1 toggles the help line, F3 the frame-time readout,
/// M the world map, F5 steps the mini-map's zoom, PageUp and PageDown zoom the world map.
pub fn key(code: KeyCode) {
    let ui = |f: fn(&mut UiInput)| drop(INPUT.lock().map(|mut g| f(&mut g.0)));
    match code {
        KeyCode::KeyM => ui(|i| i.map_toggle = true),
        KeyCode::F5 => ui(|i| i.zoom_cycle = true),
        KeyCode::PageUp => ui(|i| i.wheel += 1.0),
        KeyCode::PageDown => ui(|i| i.wheel -= 1.0),
        KeyCode::F1 => drop(SHOW_HELP.fetch_xor(true, Ordering::Relaxed)),
        KeyCode::F3 => drop(SHOW_TIMES.fetch_xor(true, Ordering::Relaxed)),
        KeyCode::F4 => crate::hud_mirror::cycle(),
        _ => {}
    }
}

/// The key list (F1), kept with the bindings in controls.rs.
const HELP: [&str; 5] = crate::controls::HELP;

const TEXT: [u8; 4] = [240, 242, 245, 255];
const DIM: [u8; 4] = [176, 182, 192, 255];
const PANEL: [u8; 4] = [8, 10, 14, 235];
const RED: [u8; 4] = [225, 50, 40, 255];
/// Faces of the overlay's font atlas.
const SMALL: usize = 0;
const MEDIUM: usize = 1;
const BIG: usize = 2;

struct Inner {
    overlay: Overlay,
    /// The game's own route advisor; without it the plain dashboard is drawn.
    adviser: Option<Adviser>,
    /// Window height the text sizes were made for.
    height: u32,
    metric: bool,
    /// `OTS_HUD=all`: a test notice is always up.
    test: bool,
    rpm_limit: f32,
    rpm_scale: f32,
    /// The notice on screen and the seconds it still has.
    notice: TextBuf<NOTICE_BYTES>,
    notice_left: f64,
    /// Frame times since the readout last changed, and what it shows.
    acc_ms: f64,
    acc_n: u32,
    acc_worst: f64,
    acc_gpu: f64,
    shown: [f64; 4],
    since: f64,
    /// Totals for the end-of-run line.
    frames: u64,
    build_us: u64,
    gpu_ms_sum: f64,
    quads_max: u32,
    /// The HUD mirror's picture (hud_mirror.rs).
    mirror: crate::hud_mirror::Picture,
    /// The notice cards (hud_notice.rs).
    notices: crate::hud_notice::Notices,
}

/// The dashboard. Without a font or with `OTS_HUD=0` it is there but draws nothing.
pub struct Hud {
    inner: Option<Inner>,
}

fn text_sizes(height: u32) -> [f32; 3] {
    let u = height as f32 / 900.0;
    [17.0 * u, 24.0 * u, 52.0 * u]
}

impl Hud {
    /// `window` is the window's size in pixels; `game` the game folder (ETS2 gets km/h).
    pub fn new(r: &mut Renderer, window: (u32, u32), spec: &TruckSpec, game: &Path, vfs: &Arc<Vfs>, graph: &Graph, at: [f64; 3]) -> Hud {
        let mode = std::env::var("OTS_HUD").unwrap_or_default();
        if mode == "0" || HIDE.load(Ordering::Relaxed) {
            return Hud { inner: None };
        }
        if mode == "all" {
            SHOW_TIMES.store(true, Ordering::Relaxed);
            notice("teleported to Reno (test notice)");
        }
        let height = window.1.max(1);
        let mut overlay = match system_font().and_then(|font| Overlay::new(r, &font, &text_sizes(height))) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("ots play: no dashboard: {e:#}");
                return Hud { inner: None };
            }
        };
        let metric = crate::hud_stock::feed::metric(game.join("bin/win_x64/eurotrucks2.exe").is_file() || game.to_string_lossy().to_lowercase().contains("euro truck")); // HUD lane: g_mph of the profile, else the game's default
        let rpm_limit = spec.engine.rpm_limit.max(500.0);
        let adviser = match Adviser::new(vfs, game, &mut overlay, r, graph, rpm_limit, metric) {
            Ok(mut a) => {
                a.lamp_test = mode == "all";
                // `OTS_HUD=map` opens the world map; `map:EAST,SOUTH,SCALE` also moves it that many
                // metres from the truck and sets the metres per design unit (pictures of a pan and zoom).
                if let Some(rest) = mode.strip_prefix("map") {
                    a.open_map(at);
                    let mut n = rest.trim_start_matches(':').split(',').filter_map(|v| v.trim().parse::<f64>().ok());
                    if let (Some(east), Some(south), Some(scale)) = (n.next(), n.next(), n.next()) {
                        a.place_map(east, south, scale.clamp(1.0, 400.0));
                    }
                }
                Some(a)
            }
            Err(e) => {
                eprintln!("ots play: plain dashboard, the game's route advisor did not load: {e:#}");
                None
            }
        };
        // The bar ends where stock's dial does (specs/hud-driving.md 3).
        let rpm_scale = crate::hud_stock::dial(rpm_limit).1;
        crate::hud_stock::feed::gearbox(spec.gearbox.reverse.len() as u32, 0, 0);
        Hud {
            inner: Some(Inner {
                overlay,
                adviser,
                height,
                metric,
                test: mode == "all",
                rpm_limit,
                rpm_scale,
                notice: TextBuf::new(),
                notice_left: 0.0,
                acc_ms: 0.0,
                acc_n: 0,
                acc_worst: 0.0,
                acc_gpu: 0.0,
                shown: [0.0; 4],
                since: f64::INFINITY,
                frames: 0,
                build_us: 0,
                gpu_ms_sum: 0.0,
                quads_max: 0,
                mirror: Default::default(),
                notices: Default::default(),
            }),
        }
    }

    /// The overlay to hand to `Presenter::present_with`.
    pub fn overlay(&mut self) -> Option<&mut Overlay> {
        self.inner.as_mut().map(|i| &mut i.overlay)
    }

    /// Builds this frame's dashboard. `window` is the swapchain size, `dt`
    /// the last frame's time in seconds, `gpu_ms` the scene's GPU time.
    pub fn frame(&mut self, r: &mut Renderer, window: (u32, u32), s: &TruckState, graph: &Graph, dt: f64, gpu_ms: f64) -> Result<()> {
        let Some(h) = self.inner.as_mut() else { return Ok(()) };
        if window.0 == 0 || window.1 == 0 {
            return Ok(());
        }
        if window.1 != h.height {
            h.overlay.set_text_sizes(r, &text_sizes(window.1))?;
            h.height = window.1;
        }
        h.mirror.prepare(r, &mut h.overlay);
        if let Some(a) = h.adviser.as_mut() {
            a.sync_job(&mut h.overlay, r);
        }
        wts_trace::span!("hud build");
        let started = Instant::now();
        h.build(window, s, graph, dt, gpu_ms);
        h.frames += 1;
        h.build_us += started.elapsed().as_micros() as u64;
        h.gpu_ms_sum += h.overlay.gpu_ms();
        h.quads_max = h.quads_max.max(h.overlay.quad_count());
        Ok(())
    }

    /// Before a picture is read back: draws the dashboard onto the frame.
    pub fn shot(&mut self, r: &mut Renderer) -> Result<()> {
        match self.inner.as_mut() {
            Some(h) => h.overlay.draw_on_frame(r),
            None => Ok(()),
        }
    }

    /// Prints the dashboard's cost over the run and frees it.
    pub fn finish(self, r: &mut Renderer) {
        let Some(h) = self.inner else {
            println!("dashboard: off");
            return;
        };
        let n = h.frames.max(1) as f64;
        println!(
            "dashboard: GPU mean {:.4} ms, CPU build mean {:.1} us, at most {} quads in a frame, {} dropped, 1 draw call",
            h.gpu_ms_sum / n,
            h.build_us as f64 / n,
            h.quads_max,
            h.overlay.dropped
        );
        h.overlay.destroy(r);
    }
}

impl Inner {
    fn build(&mut self, window: (u32, u32), s: &TruckState, graph: &Graph, dt: f64, gpu_ms: f64) {
        let (w, h) = (window.0 as f32, window.1 as f32);
        let u = h / 900.0;
        let px = |v: f32| (v * u).round();
        let o = &mut self.overlay;
        o.begin(w, h);
        let (small, medium, big) = (o.line_height(SMALL), o.line_height(MEDIUM), o.line_height(BIG));
        let (pad, m) = (px(24.0), px(14.0));
        let mut buf: TextBuf<128> = TextBuf::new();
        let input = take_input();
        let mut map_open = false;
        let stock = self.adviser.is_some();
        let covered = COVERED.load(Ordering::Relaxed);
        if let Some(a) = self.adviser.as_mut().filter(|_| !covered) {
            let hours = f32::from_bits(WORLD_HOURS.load(Ordering::Relaxed));
            a.set_world((!hours.is_nan()).then_some(hours), WORLD_LIGHTS.load(Ordering::Relaxed));
            a.draw(o, (w, h), s, graph, dt, input);
            map_open = a.map_open();
        }
        crate::fly::play::chase_cam::set_map_open(map_open); // chase camera hook: the map takes the mouse
        self.mirror.draw(o, (w, h));
        // Read once: on Windows every `var_os` call allocates the wide name, and this runs every frame.
        static NOTICE_TEST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let notice_test = *NOTICE_TEST.get_or_init(|| std::env::var_os("OTS_NOTICE_TEST").is_some());
        self.notices.update(dt, crate::brakes::engine_running() && !notice_test);
        self.notices.draw(o, (w, h), SMALL, MEDIUM);

        // ---- the plain dashboard, bottom right, when the game's own did not load
        let x0 = w - pad - px(380.0);
        if !stock {
        let panel_w = px(380.0);
        let bar_h = px(14.0);
        let panel_h = m + big + px(4.0) + bar_h + px(5.0) + small + px(8.0) + small + m;
        let y0 = h - pad - panel_h;
        let (left, right) = (x0 + m, x0 + panel_w - m);
        o.rect(x0, y0, panel_w, panel_h, PANEL);
        let mut y = y0 + m;
        // Range and gear.
        let shifting = s.flags & 1 != 0;
        match s.gear {
            g if g < 0 => drop(buf.write_str("R")),
            0 => drop(buf.write_str("N")),
            g => drop(write!(buf, "D{g}")),
        }
        o.text(BIG, left, y, if shifting { DIM } else { TEXT }, buf.as_str());
        // Speed, right-aligned, with its unit.
        let (factor, unit) = if self.metric { (3.6, "km/h") } else { (2.236_936, "mph") };
        let unit_w = o.text_width(SMALL, unit);
        o.text(SMALL, right - unit_w, y + big - small - px(7.0), DIM, unit);
        buf.clear();
        let _ = write!(buf, "{:.0}", (f64::from(s.speed) * factor).abs());
        let speed_w = o.text_width(BIG, buf.as_str());
        o.text(BIG, right - unit_w - px(8.0) - speed_w, y, TEXT, buf.as_str());
        y += big + px(4.0);
        // The rpm bar: the part past the engine's limit is red.
        let bar_w = right - left;
        let at = |rpm: f32| (bar_w * (rpm / self.rpm_scale).clamp(0.0, 1.0)).round();
        let limit_x = at(self.rpm_limit);
        o.rect(left, y, bar_w, bar_h, [58, 62, 70, 255]);
        o.rect(left + limit_x, y, bar_w - limit_x, bar_h, [120, 28, 24, 255]);
        let fill = at(s.rpm);
        o.rect(left, y, fill.min(limit_x), bar_h, TEXT);
        if fill > limit_x {
            o.rect(left + limit_x, y, fill - limit_x, bar_h, RED);
        }
        let mut mark = 500.0;
        while mark < self.rpm_scale {
            o.rect(left + at(mark) - px(1.0), y, px(2.0).max(1.0), bar_h, [8, 10, 14, 255]);
            mark += 500.0;
        }
        y += bar_h + px(5.0);
        buf.clear();
        // The number sits right-aligned in a four-digit field, so "rpm" stays still.
        let _ = write!(buf, "{:.0}", s.rpm.clamp(0.0, 9999.0));
        let field = left + 4.0 * o.digit_width(SMALL);
        o.text_right(SMALL, field, y, TEXT, buf.as_str());
        o.text(SMALL, field, y, TEXT, " rpm");
        buf.clear();
        let _ = write!(buf, "limit {:.0}", self.rpm_limit);
        let limit_w = o.text_width(SMALL, buf.as_str());
        o.text(SMALL, right - limit_w, y, DIM, buf.as_str());
        y += small + px(8.0);
        // Lamps: parking brake, then the fuel placeholder.
        let parking = s.flags & 2 != 0;
        let label = "P BRAKE";
        let lamp_w = o.text_width(SMALL, label) + px(12.0);
        if parking {
            o.rect(left, y - px(1.0), lamp_w, small + px(2.0), RED);
        }
        o.text(SMALL, left + px(6.0), y, if parking { [255, 255, 255, 255] } else { [128, 134, 144, 255] }, label);
        let fuel = "FUEL  n/a";
        let fuel_w = o.text_width(SMALL, fuel);
        o.text(SMALL, right - fuel_w, y, DIM, fuel);
        }

        // ---- the notice line, top centre: the next one is taken here, drawn below
        if CLEAR.swap(false, Ordering::Relaxed) {
            self.notice_left = 0.0;
        }
        self.notice_left -= dt;
        if self.notice_left <= 0.0 {
            if self.test {
                notice("teleported to Reno (test notice)");
            }
            let (got, waiting) = next_notice(&mut self.notice);
            // A line gives way sooner when more are waiting.
            self.notice_left = if !got {
                0.0
            } else if waiting > 0 {
                1.5
            } else {
                3.5
            };
        }
        // Right and bottom edge of the frame-time readout, for the notice to keep clear of.
        let mut readout = (0.0f32, 0.0f32);

        // ---- the frame-time readout, top left: refreshed four times a second
        self.acc_ms += dt * 1e3;
        self.acc_worst = self.acc_worst.max(dt * 1e3);
        self.acc_gpu += gpu_ms;
        self.acc_n += 1;
        self.since += dt;
        if self.since >= 0.25 {
            let n = f64::from(self.acc_n.max(1));
            self.shown = [self.acc_ms / n, self.acc_worst, self.acc_gpu / n, o.gpu_ms()];
            (self.acc_ms, self.acc_worst, self.acc_gpu, self.acc_n, self.since) = (0.0, 0.0, 0.0, 0, 0.0);
        }
        if SHOW_TIMES.load(Ordering::Relaxed) {
            let [mean, worst, gpu, own] = self.shown;
            // Each number is right-aligned in its own field, so nothing moves as digits change.
            let cell = 5.0 * o.digit_width(SMALL);
            let parts: [(&str, f64, usize); 5] = [("frame", mean, 1), (" ms    fps", 1000.0 / mean.max(1e-3), 0), ("    worst", worst, 1), (" ms    GPU", gpu, 1), (" ms    overlay", own, 2)];
            let labels: f32 = parts.iter().map(|p| o.text_width(SMALL, p.0)).sum::<f32>() + o.text_width(SMALL, " ms");
            let ty = pad + px(6.0);
            o.rect(pad, pad, labels + 5.0 * cell + 2.0 * m, small + px(12.0), PANEL);
            let mut x = pad + m;
            for (label, value, decimals) in parts {
                x = o.text(SMALL, x, ty, DIM, label) + cell;
                buf.clear();
                let _ = write!(buf, "{:.*}", decimals, value.clamp(0.0, 9999.0));
                o.text_right(SMALL, x, ty, TEXT, buf.as_str());
            }
            o.text(SMALL, x, ty, DIM, " ms");
            readout = (pad + labels + 5.0 * cell + 2.0 * m, pad + small + px(12.0));
        }
        // ---- the key help: top left over the game's tachometer, bottom left beside the plain dashboard
        let help_w = HELP.iter().map(|l| o.text_width(SMALL, l)).fold(0.0, f32::max) + 2.0 * m;
        let help_h = HELP.len() as f32 * (small + px(4.0)) + px(8.0);
        let help_y = match (stock, readout.1 > 0.0) {
            (true, true) => readout.1 + px(8.0),
            (true, false) => pad,
            (false, _) => h - pad - help_h,
        };
        let help = SHOW_HELP.load(Ordering::Relaxed) && !map_open && !covered;
        if help {
            o.rect(pad, help_y, help_w, help_h, if stock { [8, 10, 14, 150] } else { PANEL });
            for (i, line) in HELP.iter().enumerate() {
                o.text(SMALL, pad + m, help_y + px(6.0) + i as f32 * (small + px(4.0)), if i == 0 { TEXT } else { DIM }, line);
            }
        }
        // What the notice keeps clear of at the top left: the readout, and the help under it.
        let taken = if help && stock { (readout.0.max(pad + help_w), help_y + help_h) } else { readout };
        if self.notice_left > 0.0 {
            let fade = (self.notice_left / 0.4).clamp(0.0, 1.0) as f32;
            let alpha = |c: [u8; 4]| [c[0], c[1], c[2], (f32::from(c[3]) * fade) as u8];
            let tw = o.text_width(MEDIUM, self.notice.as_str());
            let (bw, bh) = (tw + 2.0 * m, medium + px(12.0));
            let bx = ((w - bw) * 0.5).round();
            // Under the readout and the help when it would touch them.
            let by = if bx < taken.0 + px(8.0) { taken.1 + px(8.0) } else { pad };
            o.rect(bx, by, bw, bh, alpha(PANEL));
            o.text(MEDIUM, bx + m, by + px(6.0), alpha(TEXT), self.notice.as_str());
        }
    }
}

/// Play hook (play.rs): `OTS_HUD_SHOT_AT=<seconds>` takes one picture at that run time, for HUD stills of a loaded save
/// with the truck left standing (no `--script`). Read once; true on the first frame at or past the time.
pub fn shot_due(time_s: f64) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static AT: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    static TAKEN: AtomicU64 = AtomicU64::new(0);
    let Some(at) = *AT.get_or_init(|| std::env::var("OTS_HUD_SHOT_AT").ok().and_then(|v| v.trim().parse().ok())) else { return false };
    time_s >= at && TAKEN.swap(1, Relaxed) == 0
}
