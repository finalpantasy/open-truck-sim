//! `ots play`: the streamed world of `ots fly` in a window, with a truck to drive.
//!
//! ```text
//! ots play [--city NAME | --spot barstow | --at x,y,z] [--view 0..4] [--truck NAME] [--size WxH] [--vsync]
//!          [--script [--route-follow [--to CITY] [--cruise MPH]]] [--traffic | --no-traffic]
//!          [--seconds N] [--shots DIR] [--hidden]
//!          [--deadline S] [--cook DIR] [--sector-cache DIR]
//! ```
//!
//! Where it starts (`start.rs`, `docs/play.md`): `--city` puts the truck on a
//! road lane in that city; with no start argument a picker in the terminal
//! asks for the city before the window opens and the choice is remembered.
//! F2 in the window goes to the next city of the list.
//!
//! How it is put together:
//! - The world streams exactly as in `ots fly` (this module is a child of
//!   `fly` and uses its streaming, asset and chunk code unchanged).
//! - The truck is `wts-drive`, stepped at its fixed 60 Hz on a thread of its
//!   own ("play sim"). The frame thread hands over how many steps are due,
//!   the controls and the collision around the truck, and reads the two
//!   latest states back; it draws the truck between them, so the picture is
//!   smooth at any frame rate and a slow step never holds a frame.
//! - Collision comes from the sector packages the streamer already holds
//!   (`wts-drive`'s `CollisionWorld`, built on jobs). While a sector under
//!   the truck is not in yet, no step is issued: the truck waits.
//! - The spawn pose and the reset pose are the nearest lane of `wts-nav`.
//! - The truck is the game's own model, assembled from its definition files
//!   at start-up (`truck_model.rs`, `docs/truck-model.md`) and drawn as one
//!   moving object: body, spinning and steering wheels, an interior from the
//!   driver's seat. `--boxes` (or a truck that fails to load) draws plain
//!   boxes and cylinders sized from the truck's data instead.
//! - The frame goes to the window through `wts_render::present::Presenter`.
//!
//! `--script` drives by itself for `--seconds` (default 60): it follows the
//! lane ahead at up to 35 mph, brakes to a stop for the last 10 s, saves a
//! chase and an interior picture, and prints the checks (upright, on the
//! road, needed sectors not drawn, frame times). Exit code 0 when they pass.
//!
//! `--script --route-follow` is the long drive: it plans a route over the
//! lane graph to another city (`--to`, else the nearest one at least 12 km
//! of road away), follows it at `--cruise` (default 65 mph, slower where the
//! lane bends) for `--seconds` (default 300), checks every frame that the
//! needed sectors are drawn and logs memory every 5 s.

use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use glam::{DVec3, Mat3, Quat, Vec3};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};
use wts_cook::Store;
use wts_drive::{
    CollisionView, CollisionWorld, MAX_STEPS_PER_FRAME, SteeringMode, TICK_HZ, TrailerState, Truck,
    TruckChoice, TruckSpec, TruckState, Tuning,
};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_input::{Bindings, Controls, InputMapper};
use wts_jobs::Jobs;
use wts_jobs::io::Io;
use wts_nav::Graph;
use wts_nav::query::LanePoint;
use wts_render::present::Presenter;
use wts_render::{
    ArenaReserve, Options, RenderConfig, Renderer, ShadowConfig, ShadowMode, SharedChunk,
    ViewDistance,
};
use wts_stream::{SectorIndex, StreamConfig, Streamer, WorldPos};
use wts_world::{SectorBuilder, WorldLoader};

use super::{
    Assets, Flight, Handoff, LOAD_RADIUS, RESERVE_BASE, RESERVE_SCALE, Trash, UNLOAD_RADIUS,
    camera, flag, frame_h as HEIGHT_FN, frame_w as WIDTH_FN, head_start, mib, os, save_shot,
};
use crate::{Common, floats, take};

#[path = "start.rs"]
pub(crate) mod start;
#[path = "truck_defs.rs"]
mod truck_defs; // installed-truck check and the missing-truck fallback
#[path = "truck_model.rs"]
mod truck_model;
#[path = "truck_shape.rs"]
mod truck_shape; // the truck as the frame loop moves it, and the stand-in boxes (truck_shape.rs)
use truck_shape::{TruckDraw, WheelDraw, truck_shape};
#[path = "autopilot.rs"]
mod autopilot; // the lane-following autopilot (autopilot.rs)
use autopilot::{Autopilot, SIGHT};
#[path = "sim_thread.rs"]
mod sim_thread; // the simulation thread and its shared box (sim_thread.rs)
use sim_thread::{Sim, SimBox, sim_settled, sim_thread, standing};
#[path = "cab_anim.rs"]
pub(crate) mod cab_anim; // cab instruments hook (cab_anim.rs, docs/truck-model.md)
#[path = "chase_cam.rs"]
pub(crate) mod chase_cam; // chase camera hook (chase_cam.rs): stock numbers and the pull-in against obstacles
#[path = "collide_view.rs"]
mod collide_view; // collision hook
#[path = "cpu_ui.rs"]
mod cpu_ui; // CPU painter for the game's UI markup (cpu_ui.rs)
#[path = "dash.rs"]
mod dash; // dash screen hook (dash.rs, docs/truck-model.md)
#[path = "econ_hook.rs"]
pub(crate) mod econ_hook; // econ hook (econ_hook.rs, crates/wts-economy): pay, bank and XP behind --econ
mod egui_menus; // egui menus hook (egui_menus.rs): --ui
#[path = "frame_trace.rs"]
mod frame_trace; // frame trace hook (frame_trace.rs): OTS_TRACE_FRAME=<path>, one CSV line per frame for hookmatch
#[path = "freight.rs"]
pub(crate) mod freight; // freight hook 1 of 8 (freight.rs, docs/jobs.md): the cargo job behind --job N
#[cfg(test)]
#[path = "freight_yard.rs"]
mod freight_yard;
#[path = "gps.rs"]
mod gps; // GPS screen hook (gps.rs, docs/truck-model.md)
#[path = "interior_cam.rs"]
pub(crate) mod interior_cam; // interior camera hook (interior_cam.rs): fov speed and zoom terms, look sensitivity and limits
pub(crate) mod interior_eye; // cameras-complete.md ICAM-1..4: prefix-match eye locator lookup
pub(crate) mod job_menu; // job menu hook 1 of 9 (job_menu.rs, docs/jobs.md): the job list, prompts and delivered panel on screen
mod lift_axle; // trailer lift axles, key U (lift_axle.rs)
#[path = "mirrors.rs"]
mod mirrors; // mirrors hook (mirrors.rs, docs/mirrors.md): the truck's mirrors show the world behind
mod nmap_uv;
mod paint_job; // paint masks: colormask stripes and airbrush liveries (paint_job.rs)
#[path = "parity_signals.rs"]
pub(crate) mod parity_signals; // `ots parity` hook (parity_signals.rs): lit signal lamps in the parity pictures
#[path = "parity_truck.rs"]
pub(crate) mod parity_truck; // `ots parity` hook (parity_truck.rs): the preview truck in the parity pictures
#[path = "plates.rs"]
mod plates; // license plate hook (plates.rs, docs/truck-model.md)
mod play_bus; // bus hook 1 of 3 (play_bus.rs, gps-complete.md 8.5): the navigation channel behind --bus
#[path = "rules_hook.rs"]
pub(crate) mod rules_hook; // rules hook (rules_hook.rs, crates/wts-rules): fuel and fatigue; --rules adds fines
mod spawn_sweep; // the vehicle-body test before a job trailer is made (spawn_sweep.rs, trailer-parking spec L5)
#[path = "stall.rs"]
mod stall; // progress hook (stall.rs): the scripted run fails when the truck stands under throttle
#[path = "stock_job.rs"]
mod stock_job; // save hook (stock_job.rs): a stock save's job as a freight job
mod stock_jobs; // job-offers hook (stock_jobs.rs): the stock generator's job list behind OTS_STOCK_OFFERS=1
#[path = "teaser.rs"]
mod teaser; // teaser hook (teaser.rs, docs/teaser.md): another game's truck, a standing pose, scripted stills
#[path = "testloop.rs"]
mod testloop; // test map loop hook (testloop.rs, docs/testmap.md)
#[path = "traffic.rs"]
mod traffic; // traffic hook 1 of 7 (traffic.rs): AI vehicles and lit signals
#[path = "trailer_model.rs"]
mod trailer_model; // trailer hook (trailer_model.rs, docs/trailer.md)
#[path = "trains.rs"]
mod trains; // trains hook 1 of 5 (trains.rs): moving trains and level crossing gates behind --trains
#[path = "truck_paint.rs"]
mod truck_paint; // dealer paint hook (truck_paint.rs, docs/truck-model.md)
#[path = "wipers.rs"]
mod wipers;
mod yard_way; // the scripted job menu run's way through a yard // wipers hook (wipers.rs): windshield droplets and animated wipers in rain

/// The Barstow compare spot (memory note `m0-compare-spot`): on the road at the T-junction.
const SPOT_BARSTOW: [f64; 3] = [-95851.8, 23.3, 12555.4];
const MPH: f64 = 2.236_936;
const STEP_US: i64 = 1_000_000 / TICK_HZ as i64;
/// A frame longer than this is counted as this long (the rule of `wts_drive::FrameClock`).
const MAX_FRAME_US: i64 = 100_000;

/// Bindings of `ots play`: the stock game's defaults (controls.rs, docs/controls.md).
const BINDINGS: &str = crate::controls::BINDINGS;

const HELP: &str = "\
ots play [--game DIR] [--map NAME] [--city NAME | --spot barstow | --at x,y,z] [--view 0..4] [--truck NAME] [--size WxH] [--vsync]
         [--script [--route-follow [--to CITY] [--cruise MPH]]] [--traffic | --no-traffic] [--seconds N] [--shots DIR] [--hidden] [--deadline S] [--vram-report] [--texture-mib N]
         [--cook DIR] [--sector-cache DIR] [--boxes] [--no-hud] [--orbit DEG]

Opens a window on the streamed world with a truck to drive.

Where it starts
  --city NAME   on a road lane in that city. Case does not matter and the first letters are
                enough when only one city starts with them (--city las_v).
  --at x,y,z    on the lane nearest that position.   --spot barstow   the Barstow compare spot.
  nothing       the city list is printed and you are asked: type part of a name, Enter.
                Enter alone takes the city of the last start.

Keyboard                         Gamepad
  W / Up        throttle           right trigger   throttle
  S / Down      brake              left trigger    brake
  Space         brake              left stick      steer
  A D / arrows  steer              right bumper    range up   (R > N > D)
  E             range up           left bumper     range down (D > N > R)
  Q             range down         Y / triangle    camera: chase / interior
  C             camera             A / cross       parking brake
  P             parking brake
  R             reset: back on the nearest lane
  T             couple / uncouple the trailer (--trailer; stopped, fifth wheel over the kingpin)
  F2            go to the next city of the list
  F12           save a picture to the shots folder
  T / G         clock forward / back 30 minutes     Y  clock runs / stops
                (--time HH:MM starts at that hour, --headlights with the beams on; docs/day-night.md)
  L             lights: parking lights and low beam (lens and the two beams on the road)
  Esc           quit

The truck starts in Drive with an automatic gearbox. The window title shows speed (mph), gear and rpm.
--trains   Moving trains on the rail lanes, their stop spots, and level crossings whose gates and lights follow the trains (docs/world-content.md, Trains).
           --train-at X,Z: a train at the rail lane nearest that spot at the start (no natural spawns); with --shots, five pictures of it passing the first crossing on its way.
--traffic  explicitly enable AI cars and trucks near the truck, and lit traffic lights (docs/traffic.md).
--no-traffic  disable AI traffic. Visible interactive play enables it by default; scripted and hidden runs leave it off unless --traffic is given.
             If default-on traffic assets are unavailable, play continues without traffic. Explicit --traffic reports setup errors.
             --traffic-park S requires --script and active traffic: the truck stops in its lane at second S and stays; the run fails if no queue forms behind it or a vehicle drives into it.
--script   drives by itself for --seconds (default 60), saves two pictures and prints the checks.
--route-follow   with --script: plans a route to another city (--to CITY, else the nearest one at least
           12 km of road away) and follows it at --cruise (default 65 mph) for --seconds (default 300).
--hidden   keeps the window off the screen (the frames are still presented to it).
--boxes    draws the stand-in boxes instead of the game's truck model.
--preview-paint   paints the truck as the game's preview truck (the one in the stock comparison pictures), not the dealer's.
--preview-truck   starts in the truck of the game's preview mode (def/initial_save/preview), with its parts and paint.
--no-hud   draws no overlay at all (no route advisor, help or notices), for clean pictures.
--orbit    turns the chase camera around the truck by DEG (180 looks at its front).
--trailer  starts with the install's stock dry van coupled (53 ft on ATS, the 3-axle box semi-trailer on ETS2); --cargo-kg N loads it (default 0, empty).
--job N    takes offer N of `ots jobs --city NAME [--seed S]` (default city barstow): starts at the source
           company's trailer place with the cargo loaded, shows the route, ends when the trailer is parked in
           the destination's unloading place and uncoupled (T). With --script it drives itself. docs/jobs.md
";

// ---- collision from the streamed sectors -----------------------------------

struct Ground {
    world: CollisionWorld,
    store: Arc<Store>,
}

impl Ground {
    /// The collision for a step at `pos`, or None while a sector is not in.
    /// Asks for what is missing (from packages the streamer holds) and drops
    /// what is more than a sector away. Never waits.
    fn view(&mut self, f: &Flight, pos: [f64; 3]) -> Option<CollisionView> {
        self.world.poll();
        // Also what the truck gets to within the next 1.2 km in any direction, so no step waits for a build.
        let mut ids = [None; 20];
        let mut n = 0;
        for (dx, dz) in [
            (0.0, 0.0),
            (1200.0, 0.0),
            (-1200.0, 0.0),
            (0.0, 1200.0),
            (0.0, -1200.0),
        ] {
            for id in self.world.missing([pos[0] + dx, pos[1], pos[2] + dz]) {
                if n < ids.len() && !ids[..n].contains(&Some(id)) {
                    ids[n] = Some(id);
                    n += 1;
                }
            }
        }
        for id in ids.into_iter().flatten() {
            if let Some(pkg) = f.loader.package(id) {
                let pkg = pkg.clone();
                self.world
                    .submit(&f.jobs, id, Some(self.store.clone()), move || Ok(pkg));
            }
        }
        let here = wts_drive::collision::sector_of(pos[0], pos[2]);
        let mut far = [None; 8];
        for (slot, id) in far.iter_mut().zip(
            self.world
                .loaded()
                .filter(|id| (id.x - here.x).abs() > 1 || (id.z - here.z).abs() > 1),
        ) {
            *slot = Some(id);
        }
        for id in far.into_iter().flatten() {
            self.world.remove(id);
        }
        self.world.view(pos)
    }
}

// ---- the window -------------------------------------------------------------

struct App {
    window: Option<Window>,
    mapper: InputMapper,
    /// Egui menus hook (egui_menus.rs): `--ui`.
    egui: Option<egui_menus::Hook>,
    size: (u32, u32),
    visible: bool,
    active: bool,
    quit: bool,
    reset: bool,
    /// F2: go to the next city of the list.
    next_city: bool,
    shot: bool,
    quick_save: bool,
    hitch: bool,
    /// Parking lights and low beam (key L).
    lights: bool,
    wipers_toggle: bool,
    /// Controls hook: camera asked for (0 the other one, 1 cab, 2 behind) and a parking brake toggle from the gamepad.
    view_key: Option<u8>,
    parking_toggle: bool,
    resized: bool,
    /// Keys for the clock and the headlights (daynight.rs).
    day_keys: Vec<KeyCode>,
}

// Controls hook (controls.rs): what a key or a gamepad button asks for.
impl App {
    fn act(&mut self, a: crate::controls::Act) {
        use crate::controls::Act;
        match a {
            Act::Quit => self.quit = true,
            Act::Reset => self.reset = true,
            Act::NextCity => self.next_city = true,
            Act::Shot => self.shot = true,
            Act::QuickSave => self.quick_save = true,
            Act::Day(k) => self.day_keys.push(k),
            Act::CollideView => collide_view::toggle(), // collision hook
            Act::Hitch => self.hitch = true,
            Act::Lights => self.lights = crate::truck_lights::switch(self.lights),
            Act::Wipers => self.wipers_toggle = true,
            Act::View(n) => self.view_key = Some(n),
            Act::ViewNext => self.view_key = Some(0),
            Act::Hud(k) => crate::hud::key(k), // HUD hook (hud.rs)
            Act::ParkingBrake => self.parking_toggle = true,
            Act::JobList => {
                if !job_menu::key(KeyCode::KeyJ) {
                    crate::first_gate::toggle_locked_menu(); // row 36: the jobs menu stays shut, items grey, tooltip (first_gate.rs)
                }
            }
            Act::Signal(k) => crate::truck_lights::key(k),
            Act::Cruise => crate::cruise::key(),
            Act::CruiseStep(up) => crate::cruise::step(up),
            Act::Retarder(up) => crate::brakes::retarder(up),
            Act::Engine => crate::brakes::engine_key(),
            Act::LiftAxle => lift_axle::key(),
            Act::Mute => crate::controls::request_mute(),
            Act::Menu | Act::Activate => {} // taken by the pause menu in controls.rs
        }
    }

    /// A scripted key (OTS_KEYS): the same path as a key of the keyboard.
    fn key(&mut self, code: KeyCode, down: bool) {
        self.mapper.set_source(
            wts_input::SourceKind::Key,
            &format!("{code:?}"),
            f32::from(u8::from(down)),
        );
        crate::controls::held(code, down);
        crate::cam_hook::key(code, down); // cam hook: look presets
        crate::sound_extra::windows::key(code, down); // cab sound hook 1 of 3: window keys (sound_extra.rs)
        if down && !job_menu::key(code) {
            crate::controls::key(code)
                .into_iter()
                .for_each(|a| self.act(a));
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            let attributes =
                crate::logo::with_icon(Window::default_attributes().with_title("Open Truck Sim"))
                    .with_inner_size(PhysicalSize::new(self.size.0, self.size.1))
                    .with_visible(self.visible)
                    .with_active(self.active);
            match event_loop.create_window(attributes) {
                Ok(w) => self.window = Some(w),
                Err(e) => {
                    eprintln!("ots play: no window: {e}");
                    self.quit = true;
                }
            }
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if let Some(u) = self.egui.as_mut()
            && u.event(&event)
        {
            return; // egui menus hook: a menu took the event
        }
        match event {
            WindowEvent::CloseRequested => self.quit = true,
            WindowEvent::Resized(_) => self.resized = true,
            WindowEvent::CursorMoved { position, .. } => {
                crate::jobs_popup::pointer(position.x as f32, position.y as f32)
            } // row 36: the hovered item's tooltip
            WindowEvent::KeyboardInput { event, .. } => {
                // intro boxes hook (intro_hook.rs): Enter and Escape belong to the boxes, the driving keys wait
                if let PhysicalKey::Code(k) = event.physical_key
                    && crate::intro_hook::active()
                {
                    if event.state == ElementState::Pressed && !event.repeat {
                        crate::intro_hook::key(k);
                    }
                    return;
                }
                // service repair hook (service_repair.rs): Enter, R and Escape at a service point and on its screens
                if let PhysicalKey::Code(k) = event.physical_key && event.state == ElementState::Pressed && !event.repeat && !crate::career_hook::active() {
                    let mapped = match k { KeyCode::Enter | KeyCode::NumpadEnter => Some(crate::service_repair::Key::Enter), KeyCode::KeyR => Some(crate::service_repair::Key::RepairAll), KeyCode::Escape => Some(crate::service_repair::Key::Escape), _ => None };
                    if mapped.is_some_and(crate::service_repair::key) {
                        return;
                    }
                }
                if crate::career_hook::active() {
                    crate::career_hook::key(&event); // career hook: its screens take the keys and the typed text
                    return;
                }
                // job menu hook: the list's keys (the arrows are throttle, brake and steering) do not reach the driving input
                if !matches!(event.physical_key, PhysicalKey::Code(k) if event.state == ElementState::Pressed && job_menu::takes(k))
                {
                    self.mapper.key_event(&event);
                }
                if let PhysicalKey::Code(k) = event.physical_key {
                    crate::controls::held(k, event.state == ElementState::Pressed); // controls hook: the horn key
                    crate::cam_hook::key(k, event.state == ElementState::Pressed); // cam hook: look presets
                    crate::sound_extra::windows::key(k, event.state == ElementState::Pressed); // cab sound hook 2 of 3
                }
                if event.state == ElementState::Pressed && !event.repeat {
                    if let PhysicalKey::Code(k) = event.physical_key
                        && !job_menu::key(k)
                    {
                        // job menu hook 3 of 9: J, and the list's own keys while it is up
                        crate::controls::key(k)
                            .into_iter()
                            .for_each(|a| self.act(a)); // controls hook (controls.rs): stock keys, pause menu
                    }
                }
            }
            e => {
                crate::intro_hook::event(&e); // intro boxes hook: the mouse on the button
                crate::career_hook::event(&e); // career hook: the mouse on its screens
                crate::controls::pointer_event(&e); // controls hook: the mouse on the pause menu
                crate::hud::window_event(&e) // HUD hook (hud.rs): the mouse on the world map
            }
        }
    }

    fn device_event(
        &mut self,
        _: &ActiveEventLoop,
        _: winit::event::DeviceId,
        event: winit::event::DeviceEvent,
    ) {
        crate::controls::device_event(&event); // controls hook: mouse look in the cab
        chase_cam::device_event(&event); // chase camera hook
        interior_cam::device_event(&event); // interior camera hook: middle button zooms
    }
}

#[cfg(windows)]
fn window_handles(window: &Window) -> Result<(isize, isize)> {
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }
    let handle = window
        .window_handle()
        .map_err(|e| anyhow::anyhow!("window handle: {e}"))?;
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        bail!("not a Win32 window")
    };
    // SAFETY: a null name asks for the handle of this process's own module.
    let hinstance = h.hinstance.map_or_else(
        || unsafe { GetModuleHandleW(std::ptr::null()) },
        |i| i.get(),
    );
    Ok((h.hwnd.get(), hinstance))
}

#[cfg(not(windows))]
fn window_handles(_: &Window) -> Result<(isize, isize)> {
    let _ = RawWindowHandle::Win32;
    bail!("ots play presents through a Win32 surface only, for now")
}

// ---- the command ----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum View {
    Chase,
    Interior,
}

/// The height of the ground at `p`, from the collision the truck feels. The
/// ray starts 2.5 m above `p` so a bridge over the road is not taken for the
/// road; where that finds nothing (the lane lies under the ground it was
/// drawn for), from 30 m above.
fn ground_height(view: &CollisionView, p: [f64; 3]) -> Option<f64> {
    [2.5, 30.0].into_iter().find_map(|up| {
        view.cast([p[0], p[1] + up, p[2]], [0.0, -1.0, 0.0], up as f32 + 50.0)
            .map(|hit| p[1] + up - f64::from(hit.distance))
    })
}

/// The height a truck set down level at `p`, facing `heading`, clears the
/// ground at: the highest ground along its length. On a slope the low end
/// then drops a little onto the road instead of the high end starting inside it.
fn standing_height(view: &CollisionView, p: [f64; 3], heading: [f64; 2]) -> Option<f64> {
    let here = ground_height(view, p)?;
    Some(
        [-7.0, -3.5, 3.5, 7.0]
            .into_iter()
            .filter_map(|d| {
                ground_height(view, [p[0] + heading[0] * d, here, p[2] + heading[1] * d])
            })
            .fold(here, f64::max),
    )
}

/// The first of a city's start places (`start::city_pose`) with ground under
/// it and nothing over it within 30 m: not under a bridge, in a tunnel or
/// under the terrain. None when the collision around shows no such place.
fn open_pose(
    graph: &Graph,
    view: &CollisionView,
    center: [f64; 3],
) -> Option<([f64; 3], [f64; 2])> {
    (0..8).find_map(|nth| {
        let (p, h, _) = start::city_pose(graph, center, nth)?;
        let ground = ground_height(view, p)?;
        let top = view
            .cast([p[0], p[1] + 30.0, p[2]], [0.0, -1.0, 0.0], 80.0)
            .map(|hit| p[1] + 30.0 - f64::from(hit.distance))?;
        (top < ground + 1.0).then_some((p, h))
    })
}

/// The nearest lane to `p`: a point on it, the driving direction there (x, z) and the distance to it.
fn lane_pose(graph: &Graph, p: [f64; 3], need: u16) -> Option<([f64; 3], [f64; 2], f32)> {
    let hit = graph.nearest_with(p, 1.0, need)?;
    let mut pts = [LanePoint::default(); 8];
    let n = graph.ahead(
        hit.edge,
        hit.s,
        6.0,
        &mut |g, e| g.first_continuation(e),
        &mut pts,
    );
    let mut dir = DVec3::new(0.0, 0.0, -1.0);
    if n >= 2 {
        let d = DVec3::from(pts[n - 1].position) - DVec3::from(pts[0].position);
        dir = DVec3::new(d.x, 0.0, d.z).try_normalize().unwrap_or(dir);
    } else {
        // At the very end of a lane: the direction of its last segment.
        let e = &graph.edges[hit.edge as usize];
        if e.point_count >= 2 {
            let (a, b) = (
                graph.point(hit.edge, e.point_count as usize - 2),
                graph.point(hit.edge, e.point_count as usize - 1),
            );
            dir = DVec3::new(b[0] - a[0], 0.0, b[2] - a[2])
                .try_normalize()
                .unwrap_or(dir);
        }
    }
    Some((hit.position, [dir.x, dir.z], hit.distance))
}

pub fn play(c: &Common, mut args: Vec<String>) -> Result<()> {
    if flag(&mut args, "--help") || flag(&mut args, "-h") {
        print!("{HELP}");
        print!("{}", rules_hook::HELP); // rules hook
        print!("{}", crate::toll_hook::HELP); // toll hook
        println!(
            "  --cam-rules         camera rules hook: horizon lock in the cab view (cameras-complete HL-1 to HL-4)"
        );
        print!("{}", wts_audio::session::Options::HELP); // sound hook 1 of 4 (crates/wts-audio/src/session.rs)
        print!("{}", crate::save::SaveHook::HELP); // save hook
        print!("{}", crate::weather::Weather::HELP); // weather hook
        print!("{}", wipers::Wipers::HELP); // wipers hook
        print!("{}", teaser::HELP); // teaser hook
        println!(
            "  --options FILE      saved options hook: --view, --size, --vsync, --mute, gearbox, hints from the settings file (flags given here win)"
        );
        return Ok(());
    }
    crate::ui::options_apply::apply_file(&mut args); // options hook (ui/options_apply.rs): `--options FILE` hands the saved options over
    os::raise_frame_thread();
    // What ran before this function: the operating system loading the program.
    let launch_s = os::seconds_since_process_start();
    let mut phases = start::Phases::new();
    crate::intro_hook::want(flag(&mut args, "--intro")); // intro boxes hook (intro_hook.rs): the game intro boxes after the load
    crate::career_hook::take(&mut args); // career hook (career_hook.rs): --career HQ [--career-profile DIR] [--career-auto]
    let service_repair_args = crate::service_repair::take(&mut args); // service repair hook (service_repair.rs): --service-repair, --service-repair-script D
    let service_preset = args.iter().position(|a| a == "--truck-preset").and_then(|i| args.get(i + 1)).cloned(); // service repair hook: the company truck's accessory list
    let script = flag(&mut args, "--script") | job_menu::Args::scripted(&args); // job menu hook 2 of 9: --menu-script N is a scripted run
    crate::intro_hook::script(script); // intro boxes hook: a scripted run presses Enter through the pages
    let menu_args = job_menu::Args::take(&mut args)?;
    let mut play_bus = play_bus::PlayBus::take(&mut args)?; // bus hook 2 of 3: --bus
    let route_loop = take(&mut args, "--route-loop"); // test map loop hook: the loop of testmap.json instead of a route to a city
    let laps: usize = take(&mut args, "--laps")
        .and_then(|a| a.parse().ok())
        .unwrap_or(1);
    let loop_part = take(&mut args, "--loop-part"); // test map loop hook: FROM:LEGS, a part of the loop
    let route_follow = flag(&mut args, "--route-follow") || route_loop.is_some();
    let city_arg = take(&mut args, "--city");
    let first_job = args.iter().any(|a| a == "--first-job"); // econ hook: a new career's money is booked
    let career_menu = args.iter().any(|a| a == "--career"); // first job hook: the menus wrote the career's saves (Truck Preference Yes)
    let (job_args, city_arg) = freight::Args::take(&mut args, city_arg)?; // freight hook 2 of 8: --job N [--seed S]; --city then names whose offers
    let to_arg = take(&mut args, "--to");
    let cruise_mph: f64 = take(&mut args, "--cruise")
        .map(|s| s.parse())
        .transpose()
        .context("--cruise")?
        .unwrap_or(65.0);
    // For tests: what F2 does, every so many seconds of a scripted run.
    let teleport_every: Option<f64> = take(&mut args, "--teleport-every")
        .map(|s| s.parse())
        .transpose()
        .context("--teleport-every")?;
    truck_paint::PREVIEW.store(
        flag(&mut args, "--preview-paint"),
        std::sync::atomic::Ordering::Relaxed,
    ); // preview paint hook (truck_paint.rs)
    truck_paint::PREVIEW_TRUCK.store(
        flag(&mut args, "--preview-truck"),
        std::sync::atomic::Ordering::Relaxed,
    );
    if route_follow && !script {
        bail!("--route-follow goes with --script");
    }
    let hidden = flag(&mut args, "--hidden");
    let vsync = flag(&mut args, "--vsync");
    let head_start_on = !flag(&mut args, "--no-head-start"); // loading hook 1 of 5 (head_start.rs): off = renderer, window, then the first sector load, as before
    let vram_report = flag(&mut args, "--vram-report"); // memory hook (docs/vram.md): video memory by kind at the end of the run
    let texture_mib: Option<u64> = take(&mut args, "--texture-mib").and_then(|a| a.parse().ok()); // memory hook, measuring aid: the streamed-texture budget in place of the view step's own
    let thread_report = flag(&mut args, "--thread-report"); // threads hook (docs/threads.md)
    let cost = crate::cost_hook::CostHook::parse(&mut args); // cost report hook (cost_hook.rs): --cost-report [PATH]
    if thread_report || cost.on {
        wts_trace::threads::begin();
    }
    let fixed_step = flag(&mut args, "--fixed-step"); // for the run-to-run check: every frame is 1/60 s and waits for its simulation steps
    let overlap = !flag(&mut args, "--no-overlap"); // threads hook: off = wait for the GPU before the dashboard and present, as before
    let boxes = flag(&mut args, "--boxes");
    let traffic_requested = flag(&mut args, "--traffic"); // traffic hook 2 of 7
    let traffic_disabled = flag(&mut args, "--no-traffic");
    let trains_on = flag(&mut args, "--trains"); // trains hook 2 of 5: moving trains, stop spots, crossing gates (docs/world-content.md, "Trains")
    let train_at: Option<(f64, f64)> = take(&mut args, "--train-at").map(|s| {
        let v: Vec<f64> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        (
            v.first().copied().unwrap_or(0.0),
            v.get(1).copied().unwrap_or(0.0),
        )
    }); // a train at the rail lane nearest X,Z at the start, no natural spawns
    let train_shots = args.iter().any(|a| a == "--shots"); // pictures of a train passing a crossing only when asked for
    let train_seed: u64 = take(&mut args, "--train-seed")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    wts_world::build::set_dynamic_gates(trains_on); // crossing gates are drawn by trains.rs, not by the sectors
    let traffic_park: Option<f64> = take(&mut args, "--traffic-park")
        .map(|s| s.parse())
        .transpose()
        .context("--traffic-park")?; // traffic hook: the scripted truck parks in its lane from this second on
    let traffic_on = traffic::resolve_traffic(
        traffic_requested,
        traffic_disabled,
        script,
        hidden,
        traffic_park.is_some(),
    )?;
    let with_trailer_flag = flag(&mut args, "--trailer");
    crate::hud::hide(flag(&mut args, "--no-hud")); // HUD hook (hud.rs): no overlay at all, for clean pictures
    let egui_ui = egui_menus::take(&mut args, &Bindings::parse(BINDINGS)?); // egui menus hook (egui_menus.rs): --ui, --ui-show
    let cargo_kg_arg = take(&mut args, "--cargo-kg")
        .map(|s| s.parse::<f32>())
        .transpose()
        .context("--cargo-kg")?;
    let orbit: f64 = take(&mut args, "--orbit")
        .map(|s| s.parse())
        .transpose()
        .context("--orbit")?
        .unwrap_or(0.0);
    let spot = take(&mut args, "--spot");
    let at = take(&mut args, "--at")
        .map(|a| floats(&a, 3, "--at"))
        .transpose()?
        .map(|v| [v[0], v[1], v[2]]);
    let view_step: u32 = take(&mut args, "--view")
        .map(|s| s.parse())
        .transpose()
        .context("--view")?
        .unwrap_or(2);
    if view_step > 4 {
        bail!("--view takes 0..4");
    }
    let shadow_cfg = match take(&mut args, "--shadow-mode") {
        Some(m) => ShadowConfig::for_mode(
            ShadowMode::parse(&m)
                .with_context(|| format!("--shadow-mode {m} (expected stock|stable|soft|ultra)"))?,
        ),
        None => ShadowConfig::from_env(),
    };
    let truck_arg = take(&mut args, "--truck");
    let sound_options = wts_audio::session::Options::take(&mut args)?; // sound hook 2 of 4: --mute, --volume X, --sound-wav FILE
    let size_arg = take(&mut args, "--size");
    let size = size_arg.as_deref().map_or(Ok((1600, 900)), |s| {
        s.split_once('x')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
            .context("--size WxH")
    })?;
    if hidden && size_arg.is_some() {
        super::set_frame(size.0, size.1);
    } // a hidden run writes pictures at --size (the frame was fixed at 1920x1080)
    let mut day_args: Vec<String> = ["--time", "--time-rate"]
        .iter()
        .filter_map(|n| take(&mut args, n).map(|v| [n.to_string(), v]))
        .flatten()
        .collect();
    let time_cli = day_args.iter().any(|a| a == "--time");
    day_args.extend(flag(&mut args, "--headlights").then(|| "--headlights".to_string()));
    let headlights_cli = day_args.iter().any(|a| a == "--headlights");
    crate::hud_stock::feed::profile_units(&args); // HUD hook: g_mph of the profile's config.cfg
    if let Some(dir) = args
        .iter()
        .position(|a| a == "--profile")
        .and_then(|i| args.get(i + 1))
    {
        crate::first_hints::set_start_auto(crate::first_hints::start_auto_of(
            &std::fs::read_to_string(std::path::Path::new(dir).join("config.cfg"))
                .unwrap_or_default(),
        ));
    } // hints hook: g_engine_start_auto
    let mut save_hook = crate::save::SaveHook::take(&mut args)?; // save hook: --save / --load
    if script {
        save_hook.script_start();
    } // save hook: a scripted run drives off from a parked stock save
    let truck_arg_given = truck_arg.is_some();
    let truck_name = truck_arg.unwrap_or_else(|| {
        save_hook
            .loaded
            .as_ref()
            .map_or_else(|| "kenworth.w900".into(), |s| s.truck.name.clone())
    });
    let with_trailer = with_trailer_flag
        || save_hook
            .loaded
            .as_ref()
            .is_some_and(|s| s.trailer.is_some());
    let cargo_kg = cargo_kg_arg.unwrap_or_else(|| {
        save_hook
            .loaded
            .as_ref()
            .and_then(|s| s.trailer.as_ref())
            .map_or(0.0, |t| t.cargo_kg)
    });
    let saved_odometer = save_hook
        .loaded
        .as_ref()
        .map_or(0.0, |s| s.truck.odometer_m);
    let rain_arg = take(&mut args, "--weather");
    let seconds: f64 = take(&mut args, "--seconds")
        .and_then(|a| a.parse().ok())
        .unwrap_or(if route_follow {
            300.0
        } else if script {
            if job_args.is_some() { 570.0 } else { 60.0 } // freight hook: a scripted job ends when it is delivered
        } else {
            f64::INFINITY
        });
    let shots = PathBuf::from(take(&mut args, "--shots").unwrap_or_else(|| "out/play".into()));
    let deadline: Option<u64> = take(&mut args, "--deadline")
        .and_then(|a| a.parse().ok())
        .or(script.then_some(if route_follow || job_args.is_some() {
            580
        } else {
            300
        }));
    let cook = take(&mut args, "--cook").map_or_else(|| wts_cook::all::cache_dir(), PathBuf::from);
    let sector_cache = take(&mut args, "--sector-cache")
        .map_or_else(|| wts_formats::cache_root::dir("wts-world"), PathBuf::from);
    let mut teaser = teaser::Teaser::take(&mut args)?; // teaser hook: --truck-from, --stand, --cam, --still
    let at = at.or(teaser.start());
    if flag(&mut args, "--cab-sounds") {
        crate::sound_extra::windows::enable();
    } // cab sound hook (sound_extra.rs): window motor keys
    if flag(&mut args, "--cam-rules") {
        crate::cam_hook::enable();
    } // scripted presets
    if flag(&mut args, "--cam-physics") {
        crate::cam_look_hook::enable();
    } // cam look hook (cam_look_hook.rs): driver-body head movement
    let mut toll_gates = crate::toll_hook::from_args(&mut args); // toll hook (toll_hook.rs): --toll-gate test gates
    let rules_on = flag(&mut args, "--rules"); // rules hook (rules_hook.rs, crates/wts-rules)
    let econ_on = flag(&mut args, "--econ") || first_job; // econ hook
    if !args.is_empty() {
        bail!("unknown arguments: {args:?} (ots play --help)");
    }
    // Loading hook 2 of 5: the renderer is made on its own thread while the game's files are read.
    let make_renderer = {
        let (frame_w, frame_h, supersample) = teaser.frame((WIDTH_FN(), HEIGHT_FN()));
        move || {
            let (d, k) = (RESERVE_BASE, RESERVE_SCALE[view_step as usize]);
            let scale = |n: u32| (f64::from(n) * k).min(f64::from(u32::MAX)) as u32;
            let reserve = ArenaReserve {
                vertices: scale(d.vertices),
                indices: scale(d.indices),
                meshlets: scale(d.meshlets),
                meshlet_vertices: scale(d.meshlet_vertices),
                meshlet_triangles: scale(d.meshlet_triangles),
                draws: scale(d.draws),
                instances: scale(d.instances),
                materials: d.materials,
            };
            let config = RenderConfig {
                view: ViewDistance::from_step(view_step),
                upload_bytes_per_frame: 4 << 20,
                reserve: Some(reserve),
                defer_drops: true,
                texture_budget: texture_mib.map(|m| m << 20),
                shadow: shadow_cfg,
                ..RenderConfig::default()
            };
            Renderer::with_config(
                Options {
                    width: frame_w,
                    height: frame_h,
                    supersample,
                    mesh_shaders: None,
                    lod_pixels: 1.0,
                },
                config,
            )
        }
    };
    let (mut renderer_thread, mut make_renderer) = if head_start_on {
        (Some(head_start::renderer(make_renderer)?), None)
    } else {
        (None, Some(make_renderer))
    };
    if let Some(other) = spot.as_deref().filter(|s| *s != "barstow") {
        bail!("unknown spot {other}: barstow, or --city NAME, or --at x,y,z");
    }

    // ---- where to start: the city list, and the picker when nothing was asked for
    let nav_path = wts_nav::cache::path_for(&c.game)?;
    let last_key = format!("last_city.{}", c.map);
    let mut opened: Option<(Arc<Vfs>, Jobs)> = None;
    let cities = match start::cached_cities(&nav_path, &c.map) {
        Some(list) => list,
        None => {
            println!("ots play: reading the map's cities (once per game version) ...");
            let vfs = Arc::new(Vfs::open(&c.game).with_context(|| c.game.display().to_string())?);
            let jobs = Jobs::new(c.jobs);
            let list = start::read_cities(&vfs, &jobs, &c.map, &nav_path)?;
            opened = Some((vfs, jobs));
            list
        }
    };
    phases.mark("city list");
    // The city to start in (index into `cities`), unless a position was given.
    let mut city: Option<usize> = match &city_arg {
        Some(name) => Some(start::find(&cities, name)?),
        None => None,
    };
    let mut picker_s = 0.0;
    if city.is_none()
        && at.is_none()
        && spot.is_none()
        && save_hook.loaded.is_none()
        && !script
        && !cities.is_empty()
        && job_args.is_none()
    {
        let fallback = start::setting(&last_key)
            .and_then(|name| cities.iter().position(|c| c.name == name))
            .or_else(|| cities.iter().position(|c| c.name == "barstow"))
            .unwrap_or(0);
        let t = Instant::now();
        city = Some(start::pick(&cities, fallback));
        picker_s = t.elapsed().as_secs_f64();
        phases = start::Phases::new();
    }
    if let Some(i) = city
        && let Err(e) = start::set_setting(&last_key, &cities[i].name)
    {
        eprintln!("ots play: the start city was not remembered: {e:#}");
    }
    let to_city = to_arg
        .as_deref()
        .map(|name| start::find(&cities, name))
        .transpose()?;
    if let Some(deadline) = deadline {
        // The hard deadline: nothing below can keep the process alive past it.
        std::thread::spawn(move || {
            // Near the deadline the frame loop ends on its own, so the exit save is written (save.rs deadline_near).
            std::thread::sleep(Duration::from_secs(deadline.saturating_sub(20)));
            crate::save::set_deadline_near();
            std::thread::sleep(Duration::from_secs(deadline.min(20)));
            eprintln!("ots play: hard deadline of {deadline} s reached, stopping");
            std::process::exit(3);
        });
    }

    // ---- the world, as `ots fly` sets it up
    let t_setup = Instant::now();
    let (vfs, jobs) = match opened {
        Some(pair) => pair,
        None => (
            Arc::new(Vfs::open(&c.game).with_context(|| c.game.display().to_string())?),
            Jobs::new(c.jobs),
        ),
    };
    let mut weather_args: Vec<String> = rain_arg
        .into_iter()
        .flat_map(|v| ["--weather".to_string(), v])
        .collect();
    let weather_def = save_hook.loaded.as_ref().and_then(|s| s.weather.as_deref());
    let mut weather =
        crate::weather::Weather::take_with_default(&vfs, &mut weather_args, weather_def)?;
    phases.mark("game archives");
    let defs = Arc::new(WorldDefs::load(&vfs));
    phases.mark("definitions");
    let io = Io::new(&jobs, 0);
    let store_index = cook.join("index.wtsi");
    let builder = SectorBuilder::new(
        vfs.clone(),
        defs.clone(),
        &store_index,
        &jobs,
        &c.map,
        &sector_cache,
    )?;
    let mut collide = collide_view::Collide::start(&builder, &vfs, &store_index)?; // collision hook
    let index = SectorIndex::from_ids(builder.sectors());
    let cfg = StreamConfig {
        load_radius: LOAD_RADIUS[view_step as usize],
        unload_radius: UNLOAD_RADIUS[view_step as usize],
        budget_bytes: ([2.0, 2.0, 2.0, 4.0, 5.0][view_step as usize] * 1073741824.0) as u64,
        ..StreamConfig::default()
    };
    let streamer = Streamer::new(&index, cfg.clone());
    let mut ground = Ground {
        world: CollisionWorld::new(),
        store: Arc::new(wts_cook::open(&store_index)?),
    };
    ground.world.set_known(builder.sectors());
    let mut loader = WorldLoader::new(builder, &jobs, Some(io.clone()));
    let assets = Arc::new(Assets {
        store: Store::open(&store_index)?,
        materials: Mutex::new(Default::default()),
        textures: Default::default(),
        models: Default::default(),
        missing_models: AtomicU32::new(0),
        missing_textures: AtomicU32::new(0),
        missing_materials: AtomicU32::new(0),
        missing_material_names: Default::default(),
        // Play draws the CPU-bent meshes: its collision reads the same data.
        gpu_bend: false,
        generated: Default::default(),
    });

    phases.mark("sector index, stores");

    // ---- the truck's data and the lanes
    // preview truck hook (truck_paint.rs): --preview-truck starts in the game's preview-mode truck
    let truck_name = match truck_paint::preview_truck(&vfs) {
        Some((name, list)) => {
            teaser.preset = Some(list);
            name
        }
        None => truck_name,
    };
    // first job hook (first_gate.rs, row 33): a profile whose save has no truck of its own drives its brand: the truck folder of
    // `truck_desktop/<brand>.sii` and that file as the preset, not a string swap of the brand. Profile truck hook (profile_truck.rs, B08): else the brand of a --profile with no save.
    let truck_name = match crate::save::take_brand_fallback()
        .or_else(|| {
            crate::profile_truck::brand(
                save_hook.stock.as_ref().map(|s| s.0.as_path()),
                truck_arg_given || teaser.preset.is_some(),
                save_hook.loaded.is_some(),
            )
        })
        .and_then(|b| crate::career_hook::desktop_truck(&vfs, &b))
    {
        Some((_, _)) if truck_arg_given => truck_name,
        Some((truck, file)) => {
            if teaser.preset.is_none() {
                teaser.preset = Some(file);
            }
            truck
        }
        None => truck_name,
    };
    let truck_vfs = teaser.truck_vfs(&vfs)?; // teaser hook: the truck may come from the other game
    let truck_name = truck_defs::or_default(&truck_vfs, &truck_name, "kenworth.w900").to_string(); // truck_defs.rs: a profile truck absent from the install
    let preset = ["chassis", "engine", "transmission"].map(|slot| teaser.part(slot).map(str::to_string));
    let wanted = TruckChoice { truck: &truck_name, chassis: preset[0].as_deref().or(Some("6x4_mid")), engine: preset[1].as_deref().or(Some("isx15_550")), transmission: preset[2].as_deref().or(Some("18_speed_retarder")) };
    let (spec, chassis) = match TruckSpec::load(&truck_vfs, &wanted) {
        Ok(s) => (s, wanted.chassis),
        Err(_) => (
            TruckSpec::load(
                &truck_vfs,
                &TruckChoice {
                    truck: &truck_name,
                    chassis: None,
                    engine: None,
                    transmission: None,
                },
            )
            .with_context(|| format!("truck {truck_name}"))?,
            None,
        ),
    };
    phases.mark("truck data");
    let graph = match wts_nav::cache::load(&nav_path) {
        Ok(g) => g,
        Err(_) => {
            println!("ots play: building the lane graph (once per game version) ...");
            let g = wts_nav::build::build(&vfs, &jobs)?;
            if let Err(e) = wts_nav::cache::save(&g, &nav_path) {
                eprintln!("lane graph not cached: {e:#}");
            }
            wts_nav::cache::load(&nav_path).unwrap_or(g) // read back mapped: file-backed, not heap
        }
    };
    let graph = Arc::new(graph); // traffic hook (traffic.rs): the step job shares the lane graph
    phases.mark("lane graph");
    let (mut lane, mut heading, lane_distance) = match (city, at, save_hook.loaded.as_ref()) {
        (Some(i), _, _) => start::city_pose(&graph, cities[i].position, 0)
            .or_else(|| lane_pose(&graph, cities[i].position, wts_nav::eflag::MAIN))
            .with_context(|| format!("no lane of the drivable network near {}", cities[i].name))?,
        (None, None, Some(s)) => {
            if s.map != c.map {
                eprintln!(
                    "save: saved map '{}' differs from current '{}'",
                    s.map, c.map
                );
            }
            (
                s.truck.position,
                s.truck.heading,
                graph
                    .nearest(s.truck.position, 1.0)
                    .map_or(0.0, |h| h.distance),
            )
        }
        (None, p, _) => lane_pose(
            &graph,
            p.unwrap_or(SPOT_BARSTOW),
            if route_loop.is_some() {
                0
            } else {
                wts_nav::eflag::MAIN
            },
        ) /* test map loop hook: the loop is not the map's largest network */
        .context("no lane of the drivable network near the spot")?,
    };
    teaser.resolve(|p| lane_pose(&graph, p, 0).map(|(p, h, _)| (p, h))); // still list hook: every listed stand on its lane
    if let Some((p, h)) = teaser.start_pose(lane, heading) {
        (lane, heading) = (p, h);
    }
    // first job hook (first_gate.rs, rows 31 and 34): the stock "first job" event, asked once at launch (our first job is built
    // before the world is up; first_gate::Watch then asks it every frame, row 31). A new career's `--first-job` and a load with no job and bit 3 clear (D R7a) both pass it.
    let mut first_watch: Option<crate::first_gate::Watch>;
    let job_args = {
        use crate::first_gate::{self, Facts, Step};
        let read = save_hook
            .stock
            .as_ref()
            .and_then(|(d, slot)| crate::save::profile_facts(d, slot));
        first_watch = read.as_ref().map(|f| {
            first_gate::Watch::new(Facts {
                career_game: true,
                transition: false,
                economy: econ_on,
                hq_city: f.hq_city.clone(),
                hq_missing: false,
                brand: f.brand.clone(),
                truck_job: f.truck_job,
                bit3: f.bit3,
                transports: f.transports,
            })
        }); // row 31: the per-frame event
        let facts = |city: &str, f: &crate::save::ProfileFacts| Facts {
            career_game: true,
            transition: false,
            economy: econ_on,
            hq_city: city.to_string(),
            hq_missing: false,
            brand: f.brand.clone(),
            truck_job: f.truck_job,
            bit3: f.bit3,
            transports: f.transports,
        };
        let wall_seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() & 0xffff_ffff);
        match (job_args, read) {
            (Some(a), Some(f)) if a.is_first() => match first_gate::step(&facts(a.city(), &f)) {
                Step::Remove => {
                    println!(
                        "first job: event removed (a job exists, bit 3 is set or a delivery is counted): no first job"
                    );
                    None
                }
                s => {
                    if s == Step::Wait {
                        println!(
                            "first job: event not ready (HQ, brand or economy missing); --first-job forces it"
                        );
                    }
                    if !career_menu {
                        crate::save::want_job_save();
                    }
                    Some(a)
                }
            },
            (None, Some(f))
                if econ_on
                    && save_hook.loaded.is_some()
                    && first_gate::step(&facts(&f.hq_city, &f)) == Step::Run =>
            {
                println!(
                    "first job: a save with no job and bit 3 clear: the selection runs (D R7a)"
                );
                crate::save::want_job_save();
                Some(freight::Args::first_job(&f.hq_city, wall_seed))
            }
            (a, _) => a,
        }
    };
    // Freight hook 3 of 7: the job's offer and route search; the truck starts with the loaded trailer in the source's pick-up place.
    let (job_args, job_from_save) = match job_args {
        Some(a) => (Some(a), false),
        None => match save_hook
            .loaded
            .as_ref()
            .and_then(|s| s.job.as_ref())
            .filter(|j| j.stage != "delivered")
        {
            Some(j) => (
                Some(freight::Args::from_save(j.city.clone(), j.seed, j.offer)),
                true,
            ),
            None => (None, false),
        },
    };
    if econ_on {
        econ_hook::start(&vfs, save_hook.stock.as_ref())?;
    } // econ hook: before the first job is priced
    crate::career_hook::begin(&vfs, &jobs, &c.map, |hq| {
        cities.iter().find(|x| x.name == hq).map(|x| x.position)
    }); // career hook: the HQ garage lookup
    let first_picked = job_args.as_ref().is_some_and(|a| a.is_first());
    let mut job = match job_args
        .map(|a| freight::Job::setup(a, c, &vfs, &jobs, &graph, &spec, script))
        .transpose()
    {
        Ok(j) => j,
        // first job hook (D R23-R24): an empty pool or a failed take logs and runs the console command `quit`.
        Err(e) if e.is::<freight::FirstJobQuit>() => {
            println!("quit");
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    crate::first_gate::set_open(first_picked && job.is_some()); // the no_cancel_first_job guard applies until the first delivery
    let (with_trailer, cargo_kg) = job
        .as_ref()
        .map_or((with_trailer, cargo_kg), |j| (true, j.cargo_kg));
    if let Some(j) = job.as_mut() {
        if job_from_save {
            if let Some(sj) = save_hook.loaded.as_ref().and_then(|s| s.job.as_ref()) {
                j.restore_from_save(&jobs, lane, sj);
            }
        } else {
            (lane, heading) = j.start;
        }
        if first_picked
            && let Some(brand) = save_hook.first_take_brand()
            && let Some(take) = j.first_take_for_save(&vfs, brand, econ_hook::minute())
        {
            let placement = crate::save_quick::node_placement(j.stand.0, j.start.1);
            save_hook.note_take(
                take,
                crate::save::Progress::default(),
                crate::save::TrailerPose {
                    placement: Some(placement),
                    coupled: true,
                },
            );
        }
    }
    if econ_on && !job_from_save && job.is_some() && save_hook.stock.is_some() {
        save_hook.loaded = None;
    } // econ hook: --job with --profile starts at the job's yard with its trailer; the save gives the money
    if job.is_none()
        && let Some(s) = save_hook.loaded.as_ref().filter(|s| s.stock_job.is_some())
    {
        // save hook: a stock save's job (stock_job.rs)
        match stock_job::job(s, c, &vfs, &jobs, &graph, &spec, script) {
            Ok(Some(mut j)) => {
                j.restore_from_save(
                    &jobs,
                    lane,
                    &crate::save::JobSave {
                        city: String::new(),
                        seed: 0,
                        offer: 1,
                        stage: "driving".into(),
                        driven_m: 0.0,
                        stock: None,
                        gps: save_hook
                            .loaded
                            .as_ref()
                            .and_then(|s| s.stock_job.as_ref())
                            .and_then(|s| s.gps.clone()),
                    },
                );
                job = Some(j);
            }
            Ok(None) => {}
            Err(e) => println!("save job: {e:#}; driving without it"),
        }
    }
    let mut pause_menu: Option<crate::ui::menu_pause::Pause> = None; // stock pause menu hook (ui/menu_pause.rs)
    let career_menu = crate::career_hook::wants(); /* career hook: the desktop Quick Job list */
    let mut menu = job_menu::Menu::new(
        menu_args,
        career_menu
            || (job.is_none()
                && !with_trailer
                && c.map == "usa"
                && !route_follow
                && save_hook.loaded.is_none()),
        script && !career_menu,
        &c.map,
    );
    if let Some(m) = menu.as_mut() {
        m.drive_script = script;
    } // job menu hook 5 of 9
    // The long drive's route: to the asked city, else to the nearest city with at least 12 km of road to it.
    let mut route: Vec<u32> = Vec::new();
    let mut route_note = String::new();
    if let Some(file) = &route_loop {
        (route, route_note) = testloop::plan(&graph, file, laps, loop_part.as_deref())?; // test map loop hook
    } else if route_follow {
        // The start may be any lane of the road the truck was put on: the one the route is shortest from
        // (the lane it stands on may lead away from the destination, with kilometres to the first place to turn).
        let mut starts: Vec<([f64; 3], [f64; 2], wts_nav::query::Hit)> = Vec::new();
        for side in [0.0, -6.0, 6.0, -12.0, 12.0, -20.0, 20.0, -30.0, 30.0] {
            let p = [
                lane[0] - heading[1] * side,
                lane[1],
                lane[2] + heading[0] * side,
            ];
            if let Some((q, h, _)) = lane_pose(&graph, p, wts_nav::eflag::MAIN)
                && let Some(hit) = graph.nearest_with(q, 1.0, wts_nav::eflag::MAIN)
                && graph.edges[hit.edge as usize].kind == wts_nav::kind::ROAD
                && starts.iter().all(|s| s.2.edge != hit.edge)
            {
                starts.push((q, h, hit));
            }
        }
        if starts.is_empty() {
            let hit = graph
                .nearest_with(lane, 1.0, wts_nav::eflag::MAIN)
                .context("no lane at the start")?;
            starts.push((lane, heading, hit));
        }
        let mut scratch = wts_nav::query::RouteScratch::default();
        let mut order: Vec<usize> = match to_city {
            Some(i) => vec![i],
            None => (0..cities.len()).collect(),
        };
        let origin = lane;
        let away =
            |i: usize| (cities[i].position[0] - origin[0]).hypot(cities[i].position[2] - origin[2]);
        order.sort_by(|&a, &b| away(a).total_cmp(&away(b)));
        let need = cruise_mph / MPH * seconds;
        let mut path = Vec::new();
        // Of the first ten cities with a route, the one whose route leads farthest away.
        let (mut tried, mut farthest) = (0, -1.0f64);
        for i in order {
            if to_city.is_none() && away(i) < 8000.0 {
                continue;
            }
            let Some((p, _, _)) = start::city_pose(&graph, cities[i].position, 0) else {
                continue;
            };
            let Some(to) = graph.nearest_with(p, 1.0, wts_nav::eflag::MAIN) else {
                continue;
            };
            let mut best: Option<(usize, wts_nav::query::RouteInfo)> = None;
            for (k, s) in starts.iter().enumerate() {
                if let Some(info) = graph.route(s.2, to, &mut scratch, &mut path)
                    && best.is_none_or(|b| info.length < b.1.length)
                {
                    best = Some((k, info));
                }
            }
            let Some((k, _)) = best else { continue };
            let Some(info) = graph.route(starts[k].2, to, &mut scratch, &mut path) else {
                continue;
            };
            let ferry = path
                .iter()
                .any(|&e| graph.edges[e as usize].kind >= wts_nav::kind::FERRY);
            if to_city.is_some() || (info.length >= 12000.0 && !ferry) {
                // How far from the start the truck is after two thirds of the run at cruise speed: a route
                // that leaves the start area tests streaming, one that goes round the block does not.
                let (mut along, mut out) = (0.0, 0.0f64);
                for &e in &path {
                    along += f64::from(graph.edges[e as usize].length);
                    let p = graph.point(e, 0);
                    out = (p[0] - starts[k].0[0]).hypot(p[2] - starts[k].0[2]);
                    if along >= need * 0.66 {
                        break;
                    }
                }
                tried += 1;
                if out > farthest {
                    farthest = out;
                    route_note = format!(
                        "route to {}: {:.1} km over {} lanes{}",
                        cities[i].name,
                        info.length / 1000.0,
                        path.len(),
                        if info.length < need {
                            " (shorter than the run at cruise speed: the truck stops at its end)"
                        } else {
                            ""
                        }
                    );
                    route = path.clone();
                    (lane, heading) = (starts[k].0, starts[k].1);
                }
                if tried >= 10 {
                    break;
                }
            }
        }
        if route.is_empty() {
            bail!(
                "no route from the start to {}",
                to_city.map_or("another city".into(), |i| cities[i].name.clone())
            );
        }
    }
    phases.mark("start lane, route");
    // Loading hook 3 of 5: the sectors around the start load, their chunks are prepared and the ground is built from here on.
    let head = head_start_on.then(|| {
        head_start::HeadStart::begin(
            &mut loader,
            &index,
            &cfg,
            &jobs,
            &assets,
            &ground.store,
            &ground.world,
            [lane[0], lane[1] + 4.0, lane[2]],
            lane,
        )
    });

    // ---- sound hook 3 of 4: the device (the game goes on without one), the truck's sound, the sample loader thread.
    // Every stock truck engine is a six; the cylinder count is not in the game's data.
    let mut sound = {
        let vfs = vfs.clone();
        wts_audio::session::Session::start(
            wts_audio::session::Options {
                pause_unfocused: !script,
                keys: false,
                ..sound_options
            },
            &truck_name,
            6,
            move |path| vfs.read(path).ok(),
        )
    };
    crate::first_hints::set_truck(spec.engine.electric); // hints hook (first_hints.rs)
    let peak_torque = spec.engine.torque_nm.max(1.0);
    let sound_engine = crate::sound_extra::Engine {
        peak: peak_torque,
        resistance: spec.engine.resistance_torque,
        rpm_limit: spec.engine.rpm_limit,
        eb_enabled: spec.engine.engine_brake_positions > 0,
    };
    let mut map_sound = crate::sound_extra::MapSound::start(
        vfs.clone(),
        &c.map,
        wts_world::map::MapIndex::open(&vfs, &c.map)
            .sectors
            .into_iter()
            .map(|s| (s.x, s.z, s.stem))
            .collect(),
    ); // map sound hook 1 of 2 (sound_extra.rs)

    let view = ViewDistance::from_step(view_step);
    let mut renderer = match (renderer_thread.take(), make_renderer.take()) {
        (Some(thread), _) => head_start::join_renderer(thread)?,
        (None, Some(make)) => make()?,
        (None, None) => bail!("no renderer"),
    };
    weather.init_gpu(&vfs, &mut renderer);
    renderer.set_texture_source(crate::tex_reload::StoreTextures::start(
        ground.store.clone(),
    )); // tex_reload hook: no CPU copy of uploaded textures

    phases.mark("renderer");
    let trash: Arc<Handoff<Trash>> = Handoff::new(1 << 16);
    {
        let trash = trash.clone();
        std::thread::Builder::new()
            .name("play-free".into())
            .spawn(move || {
                let mut mine: Vec<Trash> = Vec::with_capacity(1 << 16);
                loop {
                    {
                        let mut list = trash.list.lock().unwrap();
                        while list.is_empty() {
                            list = trash.signal.wait(list).unwrap();
                        }
                        std::mem::swap(&mut *list, &mut mine);
                    }
                    mine.clear();
                }
            })?;
    }
    let mut f = Flight {
        streamer,
        loader,
        renderer,
        jobs,
        assets,
        cfg,
        index,
        tracked: std::collections::HashMap::with_capacity(1024),
        cover_radii: None,
        cover_waiting: usize::MAX,
        generation: 0,
        prepared: head
            .as_ref()
            .map_or_else(|| Handoff::new(256), |h| h.prepared.clone()),
        early: head.clone(), // loading hook 4 of 5
        trash,
        fresh: Vec::with_capacity(256),
        gone: Vec::with_capacity(256),
        arrived: Vec::with_capacity(256),
        garbage: Vec::with_capacity(1 << 16),
        need: Vec::with_capacity(256),
        worst_update_ms: 0.0,
        late_tally: Vec::with_capacity(256),
        stages: std::collections::HashMap::with_capacity(1024),
        paced: false,
        driving: false,
        route_seen: 0,
        stream_worst: [0.0; 4],
        ring: super::detail_ring::Ring::new(),
    };

    // ---- the window
    let mut event_loop = EventLoop::new().context("event loop")?;
    let mut day = crate::daynight::DayNight::new(&vfs, &mut day_args, Some(&truck_name))?;
    let mut damage_hook = crate::damage_hook::Hook::default(); // damage hook
    let mut rules_hook = rules_hook::Hook::new(&vfs, &spec, rules_on); // rules hook
    if let Some((dir, slot)) = save_hook.stock.as_ref() { rules_hook.load_save(dir, slot, save_hook.loaded.is_some() && !truck_arg_given, &mut damage_hook, job.is_some()); } // rules hook
    if let Some(script) = service_repair_args { // service repair hook (service_repair.rs): owned = the truck came from the profile's save, else a company truck
        let owned = save_hook.loaded.is_some() && !truck_arg_given && save_hook.stock.is_some();
        let prices = match (owned, save_hook.stock.as_ref(), service_preset.as_ref()) {
            (true, Some((dir, slot)), _) => crate::service_repair::prices_of_save(&vfs, dir, slot).filter(|p| *p != crate::service_repair::Prices::default()).or_else(|| { // the save has no truck block (save_buy/save.rs: the app then builds the profile brand's truck_desktop preset, save.rs load_stock fallback, play.rs "resolves the brand through truck_desktop"): price the truck the app actually built
                let brand = wts_save::profile::Profile::open(dir).ok()?.brand.clone();
                println!("service-repair: the save lists no truck accessories; prices from def/vehicle/truck_desktop/{brand}.sii");
                vfs.read(&format!("def/vehicle/truck_desktop/{brand}.sii")).ok().map(|b| crate::service_repair::prices_of_text(&vfs, &String::from_utf8_lossy(&b)))
            }),
            (_, _, Some(preset)) => vfs.read(preset.trim_start_matches('/')).ok().map(|b| crate::service_repair::prices_of_text(&vfs, &String::from_utf8_lossy(&b))),
            _ => None,
        };
        crate::service_repair::init(prices.unwrap_or_default(), owned, script);
    }
    if let Some(s) = &save_hook.loaded {
        if !time_cli {
            day.set_clock(s.clock.hours, s.clock.rate);
        }
        if !headlights_cli {
            day.headlights = s.headlights;
        }
    }
    let mut mapper = InputMapper::new(Bindings::parse(BINDINGS)?);
    if save_hook
        .loaded
        .as_ref()
        .is_some_and(|s| s.truck.parking_brake)
    {
        mapper.set_parking_brake(true);
    }
    let mut app = App {
        window: None,
        mapper,
        egui: egui_ui,
        size,
        visible: !hidden,
        active: !script,
        quit: false,
        reset: false,
        next_city: false,
        shot: false,
        quick_save: false,
        lights: std::env::var_os("OTS_LIGHTS").is_some() || day.headlights,
        wipers_toggle: false,
        view_key: None,
        parking_toggle: false,
        resized: false,
        day_keys: Vec::new(),
        hitch: false,
    };
    for _ in 0..200 {
        if app.window.is_some() || app.quit {
            break;
        }
        let _ = event_loop.pump_app_events(Some(Duration::from_millis(5)), &mut app);
    }
    let (hwnd, hinstance) =
        window_handles(app.window.as_ref().context("the window did not open")?)?;
    let mut presenter = Presenter::new(&f.renderer, hwnd, hinstance, size.0, size.1, vsync)?;
    let mut hud = crate::hud::Hud::new(&mut f.renderer, size, &spec, &c.game, &vfs, &graph, lane); // HUD hook (hud.rs): the dashboard overlay
    phases.mark("window");
    let mut pads = match wts_input::devices::Gamepads::new() {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("ots play: {e:#}; keyboard only");
            None
        }
    };
    // Steering wheel hook (see `WheelHook` at the end of this file).
    let mut wheel = WheelHook::start(&mut app.mapper);
    phases.mark("input devices");
    if let Some(i) = city {
        println!(
            "ots play: starting in {} ({:.0} m from the city's map position)",
            cities[i].name, lane_distance
        );
    }
    if !route_note.is_empty() {
        println!("ots play: {route_note}");
    }
    println!(
        "ots play: {} ({} axles, {:.0} kg, wheelbase {:.2} m) at {:.1}, {:.1}, {:.1} (lane {:.1} m from the spot, heading {:.3}, {:.3}); view step {view_step} ({}); {} ({}), window {}x{} {}, frame {}x{}; {} gamepads; {} workers",
        spec.truck,
        spec.axles.len(),
        spec.mass_kg,
        spec.wheelbase(),
        lane[0],
        lane[1],
        lane[2],
        lane_distance,
        heading[0],
        heading[1],
        view.name(),
        f.renderer.device_name(),
        if f.renderer.mesh_shaders() {
            "mesh shaders"
        } else {
            "indexed draws"
        },
        size.0,
        size.1,
        presenter.mode_name(),
        WIDTH_FN(),
        HEIGHT_FN(),
        pads.as_ref()
            .map_or(0, wts_input::devices::Gamepads::connected),
        f.jobs.worker_count(),
    );

    // ---- the truck's shape, then everything around the start drawn and solid
    // Suspension compression at the design load, where the wheel locators are.
    let rest: Vec<f32> = {
        let t = Truck::new(spec.clone(), Tuning::default(), lane, heading);
        (0..spec.axles.len() * 2)
            .map(|i| t.suspension_limits(i).0)
            .collect()
    };
    let mut shape = if boxes {
        truck_shape(&spec, &rest)
    } else {
        truck_model::load(&truck_vfs, &f.jobs, &spec, chassis, &rest, &teaser.truck).unwrap_or_else(
            |e| {
                println!(
                    "ots play: the game's truck model was not put together ({e:#}); drawing boxes"
                );
                truck_shape(&spec, &rest)
            },
        )
    };
    // Trailer hook: the trailer's data, its model into the truck's chunk, its side of the simulation thread.
    let save_trailer = save_hook
        .loaded
        .as_ref()
        .and_then(|s| crate::save::trailer_assets(&vfs, s)); // save hook: a stock save's trailer
    let job_trailer = job
        .as_ref()
        .and_then(|j| j.trailer_choice()) // freight hook 8 of 8: the trailer the job's cargo is on
        .or(save_trailer.as_ref().map(|a| wts_drive::TrailerChoice {
            chassis: &a.chassis,
            definition: &a.definition,
            body: &a.body,
            tire: None,
        }));
    let (mut trailer, mut hitch) = match with_trailer
        .then(|| {
            trailer_model::setup(
                &vfs,
                &f.jobs,
                &spec,
                cargo_kg,
                lane,
                heading,
                job_trailer.as_ref(),
            )
            .or_else(|e| match job_trailer {
                Some(_) => {
                    println!("job: the job's trailer did not load ({e:#}); the dry van stands in");
                    trailer_model::setup(&vfs, &f.jobs, &spec, cargo_kg, lane, heading, None)
                }
                None => Err(e),
            })
        })
        .transpose()?
    {
        Some((mut draw, hitch)) => {
            let first = shape
                .chunk
                .as_mut()
                .context("truck chunk")?
                .append(draw.chunk.take().context("trailer chunk")?);
            draw.moved_to(first as usize);
            let hitch = hitch.with_initial_orientation(
                job.is_none()
                    .then(|| {
                        trailer_model::lane_start_orientation(
                            &graph,
                            lane,
                            heading,
                            spec.fifth_wheel[2],
                            10.5,
                        )
                    })
                    .flatten(),
            );
            (Some(draw), Some(hitch))
        }
        None => (None, None),
    };
    if let (Some(h), Some(ts)) = (
        hitch.as_mut(),
        save_hook.loaded.as_ref().and_then(|s| s.trailer.as_ref()),
    ) {
        h.set_saved(ts.coupled, ts.position, ts.orientation);
    }
    let mut flares = crate::flares::Flares::new(
        &truck_vfs,
        &shape.lamps,
        trailer.as_ref().map_or(&[], |t| &t.lamps),
    ); // flares hook (flares.rs, docs/day-night.md)
    let (mut trailer_watch, mut trailer_view) = (trailer_model::Watch::default(), 0.0f64);
    let mut chase = chase_cam::Chase::default();
    phases.mark("truck model");
    let truck_only = menu
        .as_ref()
        .and_then(|_| shape.chunk.as_ref().map(SharedChunk::duplicate)); // job menu hook 6 of 9: the truck's chunk again, for a taken job's trailer
    let truck_chunk = f
        .renderer
        .add_dynamic(shape.chunk.take().context("truck chunk")?)?;
    let mut trains = if trains_on {
        Some(trains::start(
            &vfs,
            &defs,
            &f.jobs,
            graph.clone(),
            &mut f.renderer,
            &c.map,
            lane,
            train_at,
            train_shots,
            train_seed,
        )?)
    } else {
        None
    }; // trains hook 3 of 5
    let mut traffic = if traffic_on {
        match traffic::start(
            &vfs,
            &defs,
            &f.jobs,
            graph.clone(),
            &mut f.renderer,
            &c.map,
            lane,
            &spec,
            script,
            traffic_park.is_some(),
        ) {
            Ok(t) => Some(t),
            Err(e) => {
                // start can fail at mover insertion after setting up part of set 0; discard that partial state.
                f.renderer.remove_movers();
                if traffic_requested {
                    return Err(e);
                }
                eprintln!(
                    "traffic: could not start; continuing without AI traffic or lit signals ({e:#})"
                );
                None
            }
        }
    } else {
        None
    }; // traffic hook 3 of 7
    crate::reflection::ensure(&mut f.renderer, &vfs); // reflection quality hook: the static cube at quality 1
    let mut mirrors = mirrors::Mirrors::new(&shape.mirror_glass, shape.eye); // mirrors hook
    let mut dash = dash::Dash::new(&vfs); // dash screen hook
    let mut gps_screen = gps::Gps::new(&vfs, c.game.join("bin/win_x64/eurotrucks2.exe").is_file()); // GPS screen hook
    let TruckDraw {
        mut wheels,
        mut outside,
        mut inside,
        mut steering_wheel,
        mut cab,
        mut wipers,
        mut eye,
        fov: mut eye_fov,
        pitch_down: mut eye_pitch,
        ..
    } = shape;
    // First-frame hook: the sky pictures, the lamps' flare pictures and the mirror sheet are made here, while the world loads, not in the first frame.
    day.prepare(&mut f.renderer, &f.jobs);
    flares.prepare(&mut f.renderer);
    if let Some(m) = &mirrors {
        m.frame(
            &mut f.renderer,
            DVec3::from(lane),
            Quat::IDENTITY,
            false,
            &outside,
            &inside,
        );
    }
    if let Some(w) = &mut wipers {
        w.init_gpu(&truck_vfs, &mut f.renderer, weather.is_rain()); // wipers hook: blobs_rain texture
    }
    let start_eye = [lane[0], lane[1] + 4.0, lane[2]];
    let start = WorldPos::new(start_eye[0], start_eye[1], start_eye[2]);
    f.renderer.set_camera_hint(start_eye);
    let mut start_view = None;
    loop {
        let _ = event_loop.pump_app_events(Some(Duration::ZERO), &mut app);
        f.stream(start, DVec3::ZERO, 1.0 / 60.0)?;
        f.renderer.flush_uploads()?;
        f.empty_garbage();
        if let Some(h) = &head {
            h.hand_ground(&mut ground.world); // loading hook 5 of 5: the ground builds the head start began
        }
        if start_view.is_none() {
            start_view = ground.view(&f, lane);
        }
        if (f.not_drawn(start) == 0 && start_view.is_some() && f.renderer.chunk_ready(truck_chunk))
            || app.quit
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    // A city start that is under a bridge or under the ground moves to the city's next lane in the open.
    if let (Some(i), Some(v)) = (city, start_view.as_ref())
        && let Some((p, h)) = open_pose(&graph, v, cities[i].position)
        && (p[0] - lane[0]).hypot(p[2] - lane[2]) > 1.0
        && !route_follow
    {
        println!(
            "ots play: the first lane of {} is under cover; starting {:.0} m from it",
            cities[i].name,
            (p[0] - lane[0]).hypot(p[2] - lane[2])
        );
        (lane, heading) = (p, h);
    }
    // The start stands on the ground the truck will feel, not on the lane's own height.
    let mut spawn = lane;
    let ground_y = start_view
        .as_ref()
        .and_then(|v| standing_height(v, lane, heading));
    if let Some(y) = job
        .as_ref()
        .filter(|_| save_hook.loaded.is_none())
        .map_or(ground_y, |j| j.start_height(ground_y))
    {
        // freight hook: a load point starts at its node's height
        if save_hook.loaded.is_none() || (spawn[1] - y).abs() > 2.0 {
            spawn[1] = y + 0.02;
        }
    }
    if let Some(h) = &head {
        h.finish(&mut f.loader);
    }
    phases.mark("world around the start");
    let setup_s = t_setup.elapsed().as_secs_f64();
    println!(
        "start-up: {setup_s:.2} s to everything around the start drawn ({} sectors) and solid; ground at the start {:.2} m (lane {:.2} m)",
        f.need.len(),
        spawn[1],
        lane[1]
    );
    println!(
        "start-up parts: program load {launch_s:.2} s, {}",
        phases.line()
    );

    let resume_init = save_hook.loaded.as_ref().map(|s| s.truck.to_resume_state());
    let mut last_resume = resume_init.unwrap_or_default();
    let mut init_state = standing(spawn, heading);
    if let Some(rs) = resume_init {
        let q = Quat::from_array(rs.orientation);
        let spd = Vec3::from(rs.velocity).dot(q * Vec3::NEG_Z);
        (
            init_state.orientation,
            init_state.velocity,
            init_state.angular_velocity,
            init_state.gear,
            init_state.rpm,
            init_state.speed,
        ) = (
            rs.orientation,
            rs.velocity,
            rs.angular_velocity,
            rs.gear,
            rs.rpm,
            spd,
        );
    }
    let sim = Arc::new(Sim {
        state: Mutex::new(SimBox {
            steps: 0,
            controls: Controls::default(),
            view: None,
            reset: Some((spawn, heading)),
            quit: false,
            prev: init_state,
            cur: init_state,
            done: 0,
            ticks: 0,
            tick_us_sum: 0,
            tick_us_max: 0,
            hitch: false,
            new_hitch: None,
            tprev: TrailerState::default(),
            tcur: TrailerState::default(),
            coupled: false,
            resume: last_resume,
        }),
        wake: Condvar::new(),
    });
    let sim_join = {
        let (sim, spec) = (sim.clone(), spec.clone());
        let mode = if script {
            SteeringMode::Absolute
        } else {
            SteeringMode::Relative
        };
        std::thread::Builder::new()
            .name("play-sim".into())
            .spawn(move || sim_thread(&sim, spec, mode, hitch, resume_init))?
    };
    sim.wake.notify_one();
    let mut autopilot = Autopilot {
        points: [LanePoint::default(); SIGHT],
        wheelbase: spec.wheelbase(),
        max_steer: spec.max_steering_angle.to_radians().max(0.1),
        off: 0.0,
        edge: wts_nav::NONE,
        route,
        at: 0,
        cruise: (if route_follow { cruise_mph } else { 35.0 } / MPH) as f32,
        by_curve: route_follow,
        relocated: 0,
        left: wts_nav::NONE,
    };

    // ---- the frame loop
    let capacity = 1 << 21;
    let mut frame_ms: Vec<f32> = Vec::with_capacity(capacity);
    let mut frame_trace = frame_trace::open(); // frame trace hook
    let mut title = String::with_capacity(160);
    let (mut acc_us, mut issued) = (0i64, 0u64);
    let mut dt = 1.0 / 60.0f64;
    let mut time_s = 0.0f64;
    let mut n = 0u64;
    // C4/C5 (cab_start.rs): the stored slot decides; no save -> interior; no first-job override.
    let mut view_mode = if crate::cab_start::start_is_interior(
        save_hook
            .loaded
            .as_ref()
            .and_then(|s| crate::cab_start::slot_of_view(&s.view)),
        true,
    ) {
        View::Interior
    } else {
        View::Chase
    };
    let mut last_tcur = TrailerState::default();
    let mut last_coupled = false;
    let mut spin = [0.0f32; wts_drive::MAX_WHEELS];
    let stream_old = std::env::var_os("OTS_STREAM_OLD").is_some(); // test switch: the streaming of before 2026-12-07 (velocity look-ahead only, chunks handed over in arrival order)
    f.driving = true;
    f.paced = !stream_old; // stream2 hook 2 of 2: from here on chunks go to the renderer nearest-first, a few at a time
    let (mut late_frames, mut late_checks, mut waits, mut top_speed) = (0u64, 0u64, 0u64, 0.0f32);
    // Late sectors in run time (the time since the check before, so checks every 16th frame count
    // their whole span). Late frames within 16 s of a frame over 250 ms (a busy GPU queue holds
    // uploads back) are printed apart; both fail the run.
    let (mut late_s, mut late_stalled, mut late_stalled_s, mut stall_until, mut last_check) =
        (0.0f64, 0u64, 0.0f64, f64::NEG_INFINITY, f64::NAN);
    let mut lost_frames = 0u64; // needed sectors the renderer could not place
    let (mut odometer, mut worst_off, mut next_log, mut touched_at) =
        (0.0f64, 0.0f32, 0.0f64, f64::NAN);
    let (mut next_title, mut shots_taken) = (0.0f64, 0u32);
    let mut latched = (false, false);
    let mut touched = false;
    let mut stall = stall::Stall::default(); // progress hook
    // A move to another place (F2): where, which way, whether the truck was sent there yet, and when it was asked.
    let mut settle: Option<([f64; 3], [f64; 2], bool, Instant)> = None;
    let (mut next_teleport, mut teleports) = (teleport_every.unwrap_or(f64::INFINITY), 0u32);
    let started_city = city;
    // Seconds from launch to the first frame the truck could be driven in (the time in the picker left out).
    let mut drivable_s: Option<f64> = None;
    let mut drivable_told = false;
    // Private bytes, MiB: after the first minute, the highest and the latest of the 5 s samples.
    let (mut ram_minute, mut ram_high, mut ram_now) = (0.0f64, 0.0f64, 0.0f64);
    let mut ram_start = 0.0f64; // 5 s in: the start-up payloads must be freed by then (build.rs segment heap)
    // Sectors held when each memory reading was taken: memory steps up with every sector that
    // comes into range, so the growth check compares memory per held sector.
    let (mut held_minute, mut held_now) = (0u64, 0u64);
    let mut skip_frame = false;
    // Wall time per frame of each part: sum and worst, ms.
    const PARTS: [&str; 6] = [
        "events + input",
        "truck: ground, exchange, pose",
        "stream",
        "render (CPU + wait for the GPU)",
        "GPU",
        "present",
    ];
    let (mut part_sum, mut part_max) = ([0.0f64; 6], [0.0f64; 6]);
    let mut last = init_state;
    let mut last_drawn = spawn;
    let mut gpu_ms_shown = 0.0f64;
    if thread_report || cost.on {
        let r = wts_trace::threads::report();
        if thread_report {
            print!("start-up, {}", r.table(5));
        }
        wts_trace::threads::begin();
    }
    crate::spikes::start();
    crate::controls::script_start(); // controls hook: OTS_KEYS check run
    crate::drive_port::start(); // drive port hook 1 of 3 (drive_port.rs)
    crate::cameras::load(&vfs, &truck_name); // cameras hook (cameras.rs): the stock camera units
    let wall = Instant::now();
    while !app.quit && time_s < seconds && !crate::save::deadline_near() {
        let _alloc_guard = crate::perf_guard::Guard::new("play frame");
        let frame_start = Instant::now();
        let mut mark = frame_start;
        let mut lap = |i: usize, sum: &mut [f64; 6], max: &mut [f64; 6]| {
            let now = Instant::now();
            let ms = now.duration_since(mark).as_secs_f64() * 1e3;
            mark = now;
            sum[i] += ms;
            max[i] = max[i].max(ms);
        };
        wts_trace::span!("play frame");
        crate::spikes::section("play: events + input");
        if matches!(
            event_loop.pump_app_events(Some(Duration::ZERO), &mut app),
            PumpStatus::Exit(_)
        ) {
            break;
        }
        // ---- input
        let mut controls = {
            wts_trace::span!("play input");
            if let Some(p) = pads.as_mut() {
                app.mapper.poll(&mut crate::controls::Tee(p)); // controls hook: keeps the gamepad buttons
            }
            crate::controls::pad_frame(dt as f32)
                .into_iter()
                .flatten()
                .for_each(|a| app.act(a)); // controls hook: gamepad buttons
            while let Some((k, down)) = crate::controls::script_due(time_s) {
                app.key(k, down); // controls hook: OTS_KEYS check run
            }
            wheel.frame(&mut app, &last, script);
            app.mapper.sample(dt as f32)
        };
        crate::controls::pad_gears(&mut controls);
        if let Some(k) = crate::drive_port::apply(&mut controls) {
            app.key(k, true); // drive port hook 2 of 3
            app.key(k, false);
        }
        controls.throttle =
            crate::cruise::frame(dt as f32, last.speed, controls.throttle, controls.brake); // cruise hook (cruise.rs)
        if std::mem::take(&mut app.parking_toggle) {
            controls.parking_brake = !controls.parking_brake;
            app.mapper.set_parking_brake(controls.parking_brake);
        }
        match app.view_key.take() {
            Some(1) => view_mode = View::Interior,
            Some(2) => view_mode = View::Chase,
            Some(_) => controls.camera_next = true,
            None => {}
        }
        if controls.camera_next {
            view_mode = if view_mode == View::Chase {
                View::Interior
            } else {
                View::Chase
            };
        }
        if script {
            controls = match job
                .as_mut()
                .and_then(|j| j.drive(&graph, &last, &mut autopilot))
            {
                Some(c) => c, // freight hook 4 of 8: the scripted job drives yard, road, yard
                None => match menu
                    .as_mut()
                    .and_then(|m| m.drive(&graph, &last, &mut autopilot))
                {
                    Some(c) => c, // job menu hook 7 of 9: the scripted key run stands, or backs under the trailer
                    None => autopilot.drive(
                        &graph,
                        &last,
                        time_s > seconds - 10.0 || traffic_park.is_some_and(|t| time_s > t),
                    ), // traffic hook: parked
                },
            };
            view_mode = if (seconds * 0.5..seconds * 0.75).contains(&time_s) {
                View::Interior
            } else {
                View::Chase
            };
        }
        if cab.as_ref().is_some_and(|c| c.test_view) || teaser.seat() {
            view_mode = View::Interior; // cab instruments hook: OTS_CAB_TEST=view, for still pictures
        }
        crate::controls::set_looking(view_mode == View::Interior && app.active);
        chase.input(view_mode == View::Chase, app.active); // chase camera hook: mouse look and zoom
        latched = (latched.0 | controls.gear_up, latched.1 | controls.gear_down);

        lap(0, &mut part_sum, &mut part_max);
        crate::spikes::section("play: ground + collision view");
        // ---- the simulation: steps due, controls and ground in; the two latest states out
        // ---- F2: to the next city of the list that has a lane to stand on
        if (std::mem::take(&mut app.next_city) || time_s >= next_teleport) && !cities.is_empty() {
            next_teleport += teleport_every.unwrap_or(f64::INFINITY);
            let from = city
                .or_else(|| start::nearest_city(&cities, last.position))
                .unwrap_or(0);
            for k in 1..=cities.len() {
                let i = (from + k) % cities.len();
                if let Some((p, h, _)) = start::city_pose(&graph, cities[i].position, 0) {
                    city = Some(i);
                    settle = Some((p, h, false, Instant::now()));
                    teleports += 1;
                    break;
                }
            }
        }
        let ground_view = ground.view(&f, settle.map_or(last.position, |s| s.0));
        if let Some(j) = job.as_mut() {
            j.give_ground(ground_view.as_ref(), last.position); // freight hook: the drive ground for the way out of a pick-up place
        }
        collide.frame(&mut f.renderer, last.position)?; // collision hook
        // Half a metre up: the truck settles onto the road.
        let mut reset = std::mem::take(&mut app.reset)
            .then(|| lane_pose(&graph, last.position, 0))
            .flatten()
            .map(|(p, h, _)| ([p[0], p[1] + 0.5, p[2]], h));
        if let Some(j) = job.as_mut() {
            j.enable_autopark();
        }
        if let Some((p, h)) = job.as_mut().and_then(|j| j.take_autopark()) {
            reset = Some(([p[0], p[1] + 0.5, p[2]], h));
        } // freight hook: autopark (trailer-parking.md 0.4)
        if let Some((p, h, sent, asked)) = settle {
            if !sent {
                // The truck (and the camera with it) goes there at once and waits; the world streams in around it.
                reset = Some(([p[0], p[1] + 0.5, p[2]], h));
                settle = Some((p, h, true, asked));
            } else if let Some(v) = ground_view.as_ref()
                && f.not_drawn(WorldPos::new(p[0], p[1] + 4.0, p[2])) == 0
            {
                // Everything around is drawn and solid: onto the ground it stands on, in the open.
                let (p, h) = city
                    .and_then(|i| open_pose(&graph, v, cities[i].position))
                    .unwrap_or((p, h));
                reset = Some((
                    [p[0], standing_height(v, p, h).unwrap_or(p[1]) + 0.02, p[2]],
                    h,
                ));
                settle = None;
                println!(
                    "ots play: now in {} ({:.2} s after the key)",
                    city.map_or("?", |i| cities[i].name.as_str()),
                    asked.elapsed().as_secs_f64()
                );
                skip_frame = true;
            }
        }
        crate::spikes::section("play: sim exchange");
        let held = teaser.hold(ground_view.as_ref(), &spec, &rest, spawn[1]); // teaser hook: the truck stands where it was put
        let (mut prev, mut cur, done, tprev, tcur, coupled, rs) = {
            wts_trace::span!("play sim exchange");
            let mut b = sim.state.lock().unwrap();
            if let Some(to) = reset {
                b.reset = Some(to);
                b.steps = 0;
                (acc_us, issued) = (0, 0);
            } else if b.reset.is_none() && ground_view.is_some() && settle.is_none() {
                if drivable_s.is_none() {
                    drivable_s = Some(os::seconds_since_process_start() - picker_s);
                }
                acc_us += ((dt * 1e6) as i64).min(MAX_FRAME_US);
                let mut steps = 0u32;
                while acc_us > 0 {
                    steps += 1;
                    acc_us -= STEP_US;
                }
                // A simulation that fell behind drops steps (time slows) instead of piling them up.
                let room = MAX_STEPS_PER_FRAME.saturating_sub(b.steps);
                let steps = steps.min(room);
                b.steps += steps;
                issued += u64::from(steps);
                // A press the simulation has not taken yet stays: above 60 frames a second most frames issue no step, and the next frame's controls would wipe it.
                b.controls = Controls {
                    gear_up: latched.0 || b.controls.gear_up,
                    gear_down: latched.1 || b.controls.gear_down,
                    ..controls
                };
                latched = (false, false);
                b.view = ground_view;
            } else {
                // No ground under the truck yet: it waits.
                acc_us = 0;
                waits += u64::from(b.reset.is_none() && settle.is_none());
            }
            // Trailer hook: T, and the scripted run's uncouple and couple once it stands (3 s and 1.5 s before the end).
            b.hitch |= std::mem::take(&mut app.hitch)
                || (script && job.is_none() && trailer_watch.due(time_s, seconds))
                || job.as_mut().is_some_and(|j| j.take_hitch()); // freight hook 5 of 8: the scripted job uncouples once parked
            (b.prev, b.cur, b.done, b.tprev, b.tcur, b.coupled, b.resume)
        };
        sim.wake.notify_one();
        crate::controls::observe(
            time_s,
            &controls,
            cur.gear as i32,
            [app.lights, view_mode == View::Interior, coupled],
        ); // controls hook: OTS_KEYS check run
        crate::drive_port::observe(
            time_s,
            (
                cur.position,
                cur.orientation,
                cur.speed,
                cur.gear,
                cur.rpm,
                [cur.throttle, cur.brake, cur.steer],
                cur.flags,
            ),
            coupled,
            (tcur.position, tcur.orientation),
        ); // drive port hook 3 of 3
        if fixed_step {
            sim_settled(&sim, issued);
        }
        if let Some(h) = held {
            (prev, cur) = (h, h);
        }
        last = cur;
        last_resume = rs;
        (last_tcur, last_coupled) = (tcur, coupled);
        if let Some(w) = first_watch.as_mut() {
            // row 31: the event is asked every frame (first_gate::Watch)
            let delivered = u64::from(
                !crate::first_gate::open()
                    && first_picked
                    && job
                        .as_ref()
                        .is_some_and(|j| j.progress().0 == wts_freight::delivery::Stage::Delivered),
            );
            if w.tick(job.is_some(), delivered) == crate::first_gate::Step::Run {
                println!(
                    "first job: the event is ready with no job (t = {time_s:.1} s); a job is built before the world, so it is not started mid-run"
                );
            }
        }
        if crate::first_gate::open()
            && job
                .as_ref()
                .is_some_and(|j| j.progress().0 == wts_freight::delivery::Stage::Delivered)
        {
            crate::first_gate::set_open(false); // the first delivery sets player.flags bit 3: the guard lifts
        }
        if crate::save::take_continue_save() {
            // firstjob E R46: Results Continue writes the plain autosave, requested before the garage intro starts
            let tr = trailer
                .as_ref()
                .map(|_| (cargo_kg, &last_tcur, last_coupled));
            save_hook.spawn_continue_autosave(rules_hook.capture(crate::save::snapshot(
                &c.map,
                &truck_name,
                &last,
                &last_resume,
                saved_odometer + odometer,
                tr,
                day.hours(),
                day.rate(),
                app.lights,
                view_mode == View::Interior,
                weather.mode_name(),
                job.as_ref().map(|j| j.save_info()),
            )));
        }
        let cinematic = crate::career_hook::cinematic();
        let delivery_save = !cinematic && save_hook.delivery_due();
        if delivery_save {
            let tr = trailer
                .as_ref()
                .map(|_| (cargo_kg, &last_tcur, last_coupled));
            save_hook.spawn_autosave(
                rules_hook.capture(crate::save::snapshot(
                    &c.map,
                    &truck_name,
                    &last,
                    &last_resume,
                    saved_odometer + odometer,
                    tr,
                    day.hours(),
                    day.rate(),
                    app.lights,
                    view_mode == View::Interior,
                    weather.mode_name(),
                    job.as_ref().map(|j| j.save_info()),
                )),
                crate::save::StockSlot::Delivery,
            );
        }
        let pre_take = !cinematic && crate::save::take_job_save();
        if pre_take {
            // save-job-take.md 6 step 2: queue before the job menu can install the take.
            let tr = trailer
                .as_ref()
                .map(|_| (cargo_kg, &last_tcur, last_coupled));
            save_hook.spawn_autosave(
                crate::save::snapshot(
                    &c.map,
                    &truck_name,
                    &last,
                    &last_resume,
                    saved_odometer + odometer,
                    tr,
                    day.hours(),
                    day.rate(),
                    app.lights,
                    view_mode == View::Interior,
                    weather.mode_name(),
                    None,
                ),
                crate::save::StockSlot::Job,
            );
        }
        if cinematic {
            // career hook: no saves while the garage intro plays (firstjob-complete E R41)
            app.quick_save = false;
        } else if std::mem::take(&mut app.quick_save) {
            let tr = trailer
                .as_ref()
                .map(|_| (cargo_kg, &last_tcur, last_coupled));
            save_hook.spawn_quick_save(rules_hook.capture(crate::save::snapshot(
                &c.map,
                &truck_name,
                &last,
                &last_resume,
                saved_odometer + odometer,
                tr,
                day.hours(),
                day.rate(),
                app.lights,
                view_mode == View::Interior,
                weather.mode_name(),
                job.as_ref().map(|j| j.save_info()),
            )));
        } else if !pre_take && !delivery_save && save_hook.drive_timer(dt) {
            // save hook: stock's 300 s autosave_drive
            let tr = trailer
                .as_ref()
                .map(|_| (cargo_kg, &last_tcur, last_coupled));
            save_hook.spawn_drive_autosave(rules_hook.capture(crate::save::snapshot(
                &c.map,
                &truck_name,
                &last,
                &last_resume,
                saved_odometer + odometer,
                tr,
                day.hours(),
                day.rate(),
                app.lights,
                view_mode == View::Interior,
                weather.mode_name(),
                job.as_ref().map(|j| j.save_info()),
            )));
        }
        if cur.flags & 4 != 0 && !touched {
            touched_at = time_s;
        }
        // A move to another place is not driving.
        let step = (DVec3::from(cur.position) - DVec3::from(last_drawn)).length();
        odometer += if step < 50.0 { step } else { 0.0 };
        if last_coupled && step < 50.0 {
            save_hook.trailer_m += step;
        } // save hook: the coupled trailer's own odometer
        last_drawn = cur.position;
        if script {
            worst_off = worst_off.max(autopilot.off);
            if settle.is_none() && held.is_none() {
                stall.frame(&cur, dt, time_s, autopilot.off, autopilot.edge); // progress hook
            }
        }
        let drive_scale = rules_hook.frame(
            &graph,
            &cur,
            dt as f32,
            app.lights,
            day.night(),
            crate::brakes::engine_running(),
            coupled,
        );
        {
            let cargo_fragility = job.as_ref().and_then(|j| j.damage_fragility());
            damage_hook.frame(
                cur.orientation,
                dt as f32,
                if step < 50.0 { step as f32 } else { 0.0 },
                drive_scale,
                coupled,
                cargo_fragility,
            );
            if let Some(ticket) = job.as_mut().and_then(|j| j.econ.as_mut()) {
                ticket.set_cargo_damage(damage_hook.cargo_damage());
            }
        } // damage hook (damage_hook.rs)
        crate::service_repair::frame(cur.position, dt as f32, &mut damage_hook, crate::service_repair::World { vfs: &vfs, map: &c.map }); // service repair hook (service_repair.rs)
        if let Some(h) = toll_gates.as_mut() { for l in h.frame(cur.position, cur.speed) { println!("{l}"); } } // toll hook (toll_hook.rs)
        touched |= cur.flags & 4 != 0;
        top_speed = top_speed.max(cur.speed);

        crate::spikes::section("play: sound state");
        let signal_lights = crate::truck_lights::frame(dt as f32, controls.steer, app.lights); // lights hook (truck_lights.rs): signals, hazards, high beam, horn
        // ---- sound hook 4 of 4: this frame's truck state to the sound (wait-free; M, H, [ and ] are read inside while the window is in front)
        if crate::controls::take_mute() {
            sound.toggle_mute(); // F11 (controls.rs)
        }
        sound.frame(
            &wts_audio::truck_sound::TruckSoundState {
                rpm: cur.rpm,
                throttle: cur.throttle,
                engine_load: cur
                    .throttle
                    .max(cur.clutch_torque / peak_torque)
                    .clamp(0.0, 1.0),
                engine_brake: crate::brakes::sound(cur.throttle),
                engine_on: crate::brakes::engine_running(),
                cranking: crate::brakes::cranking(),
                wiper_phase: wipers.as_ref().map_or(0.0, wipers::Wipers::sweep_phase),
                speed: cur.speed,
                gear: cur.gear,
                shifting: cur.flags & 1 != 0,
                brake: cur.brake,
                parking_brake: cur.flags & 2 != 0,
                in_cab: view_mode == View::Interior,
                turn_signal: signal_lights.signal,
                horn: signal_lights.horn,
                air_horn: signal_lights.air_horn,
                trailer_coupled: coupled,
                ..crate::sound_extra::state(
                    sound_engine,
                    cur.rpm,
                    cur.clutch_torque,
                    cur.shaft_omega,
                    &signal_lights,
                    app.lights,
                    wipers.as_ref().map_or(0, wipers::Wipers::stalk_mode),
                    dt as f32,
                ) // cab sound hook 3 of 3: window motor; torque scale and stalk positions (sound_extra.rs)
            },
            app.window.as_ref().is_some_and(Window::has_focus),
            dt as f32,
        );

        lap(1, &mut part_sum, &mut part_max);
        // ---- the pose to draw: between the two latest states
        crate::spikes::section("play: truck, trailer, day, camera");
        let t =
            (1.0 + issued as f64 + acc_us as f64 / STEP_US as f64 - done as f64).clamp(0.0, 2.0);
        let (p0, p1) = (DVec3::from(prev.position), DVec3::from(cur.position));
        let pos = p0 + (p1 - p0) * t;
        let rot = Quat::from_array(prev.orientation)
            .slerp(Quat::from_array(cur.orientation), t as f32)
            .normalize();
        f.renderer.set_dynamic_pose(pos.to_array(), rot.to_array());
        crate::spikes::section("play: traffic");
        if let Some(t) = traffic.as_mut() {
            t.frame(
                &f.jobs,
                &mut f.renderer,
                dt,
                pos,
                rot,
                cur.speed,
                day.hours(),
                trailer
                    .as_ref()
                    .filter(|_| tcur.wheel_count > 0)
                    .map(|tr| (tcur.position, tcur.orientation, tr.reach)),
            ); // traffic hook 4 of 7
        }
        if let Some(t) = trains.as_mut() {
            t.frame(&mut f.renderer, dt, pos, rot); // trains hook 4 of 5
        }
        crate::spikes::section("play: day, map lights");
        app.day_keys.drain(..).for_each(|k| day.key(k));
        let lights = f32::from(u8::from(app.lights));
        let low_beam = lights * crate::truck_lights::low_beam(); // light switch stage (truck_lights.rs)
        let (brake_lamp, reverse_lamp) = crate::lamp_hook::frame(
            crate::lamp_hook::power(crate::brakes::engine_running(), crate::brakes::cranking()),
            cur.brake,
            controls.brake,
            cur.gear,
        ); // lamp-wiring 3: power gate, all brake sources (lamp_hook.rs)
        f.renderer
            .set_lamps(lights, low_beam, brake_lamp, reverse_lamp);
        f.renderer.set_lamp_signals(
            f32::from(u8::from(signal_lights.left)),
            f32::from(u8::from(signal_lights.right)),
            f32::from(u8::from(signal_lights.high_beam)),
        ); // lights hook: arrows and high beam lenses
        f.renderer.set_engine_off(!crate::brakes::engine_running()); // screens follow the engine (OTS_ENGINE=off forces dark)
        f.renderer
            .set_dash_colors(*truck_model::DASH_COLORS.lock().unwrap()); // dash backlight slot colours
        day.headlights = app.lights;
        if let Some(rate) =
            crate::career_hook::clock_rate(pause_menu.is_some() || crate::controls::paused())
        {
            day.set_running_rate(rate);
        } // career hook: the game clock (firstjob-complete C 2.9)
        day.frame(&mut f.renderer, dt as f32, Some((pos, rot)));
        weather.frame(&mut f.renderer, day.hours(), dt as f32);
        day.map_lights(&vfs, &f.loader, &f.jobs, &mut f.renderer, pos);
        crate::hud::world(day.hours(), app.lights); // HUD hook (hud.rs): the advisor's clock and beam lamp
        crate::spikes::section("play: wheels, mirrors, dash, cab");
        let steer = Quat::from_rotation_y(-cur.steer_angle);
        for (i, w) in wheels.iter().enumerate() {
            spin[i] = (spin[i] + cur.wheel_speed[i] * dt as f32).rem_euclid(std::f32::consts::TAU);
            let turn = Mat3::from_quat(
                if w.steered { steer } else { Quat::IDENTITY } * Quat::from_rotation_x(-spin[i]),
            );
            // The wheel rides up by what the suspension is compressed past its design load.
            let center = w.center + Vec3::Y * (cur.suspension[i] - w.rest).clamp(-0.25, 0.25);
            for (instance, basis) in &w.parts {
                f.renderer.set_dynamic_instance(
                    *instance,
                    center.to_array(),
                    (turn * *basis).to_cols_array_2d(),
                );
            }
        }
        let seated = view_mode == View::Interior;
        for (shown, list) in [(!seated, &outside), (seated, &inside)] {
            for (i, center, basis) in list {
                f.renderer.set_dynamic_instance(
                    *i,
                    center.to_array(),
                    if shown { *basis } else { Mat3::ZERO }.to_cols_array_2d(),
                );
            }
        }
        if let Some(m) = &mirrors {
            m.frame(&mut f.renderer, pos, rot, seated, &outside, &inside); // mirrors hook
        }
        if let Some(d) = dash.as_mut() {
            d.frame(
                &vfs,
                &f.jobs,
                &mut f.renderer,
                &cur,
                &dash::Values { hours: day.hours() },
                time_s,
                seated,
            ); // dash screen hook
        }
        if let Some(g) = gps_screen.as_mut() {
            g.road(&graph, &cur, time_s);
        }
        if let Some(g) = gps_screen.as_mut().filter(|_| seated) {
            g.frame(&vfs, &f.jobs, &mut f.renderer, &graph, &cur, time_s); // GPS screen hook
        }
        // Wipers + cab instruments hook: update wiper sweep, windshield droplets, needles, lamps and sticks.
        if let Some(w) = &mut wipers {
            if std::mem::take(&mut app.wipers_toggle) {
                w.toggle();
            }
            w.frame(
                &mut f.renderer,
                cab.as_mut(),
                weather.rain_intensity(),
                cur.speed,
                dt as f32,
                seated,
            );
        }
        if let Some(c) = cab.as_mut() {
            app.shot |= c.frame(&mut f.renderer, &cur, app.lights, seated, time_s);
        }
        if let Some((i, center, basis)) = &steering_wheel {
            // The wheel rides the animated model's `steering_w` bone (cab_anim.rs). A truck without
            // that bone keeps the interior model's locator, turned about the wheel's own Y.
            let (at, turned) = cab
                .as_ref()
                .and_then(|c| c.steering_wheel())
                .unwrap_or_else(|| (*center, *basis * Mat3::from_rotation_y(-cur.steer * 7.854)));
            f.renderer.set_dynamic_instance(
                *i,
                at.to_array(),
                if seated { turned } else { Mat3::ZERO }.to_cols_array_2d(),
            );
        }

        crate::spikes::section("play: trailer, camera, flares");
        let mut trailer_pose = None; // flares hook
        let mut chase_trailer = None; // chase camera hook
        // Trailer hook: the trailer between its two latest states, in the truck's frame.
        if let Some(tr) = trailer.as_mut().filter(|_| tcur.wheel_count > 0) {
            let at = DVec3::from(tprev.position).lerp(DVec3::from(tcur.position), t);
            let turned = Quat::from_array(tprev.orientation)
                .slerp(Quat::from_array(tcur.orientation), t as f32)
                .normalize();
            tr.frame(
                &mut f.renderer,
                (pos, rot),
                (at, turned),
                &tcur,
                coupled,
                dt as f32,
            );
            trailer_pose = Some((at, turned));
            chase_trailer = coupled.then(|| chase_cam::Trailer {
                forward: (turned * Vec3::NEG_Z).as_dvec3(),
                length: f64::from(tr.length),
            }); // chase_cam.rs
            trailer_watch.see(&tcur, coupled);
            // The chase camera backs off to take the trailer in while it is coupled or right behind.
            let near = coupled || (at - pos).length() < f64::from(tr.reach) + 10.0;
            trailer_view += (if near { f64::from(tr.reach) } else { 0.0 } - trailer_view)
                * (1.0 - (-2.0 * dt).exp());
        }
        // ---- the camera
        let cam_look = crate::cam_hook::look(
            view_mode == View::Interior,
            crate::controls::look(),
            interior_cam::limits(),
            crate::controls::look_stick() != (0.0, 0.0),
            (cur.gear as i32) < 0,
            f64::from(cur.speed),
            f64::from(dt),
        ); // cam hook (cam_hook.rs): look presets, auto-center
        let cam = match view_mode {
            View::Chase => {
                let (p, y, d, f) = chase.place(&chase_cam::Truck {
                    pos,
                    rot,
                    speed: f64::from(cur.speed),
                    trailer: chase_trailer.as_ref(),
                    orbit_deg: orbit,
                    dt,
                }); // chase_cam.rs
                camera(p, y, d, f)
            }
            View::Interior => {
                let (truck_yaw, down, roll) = crate::cam_hook::cab_angles(rot);
                let head = crate::cam_look_hook::frame(
                    true,
                    cur.tick,
                    cur.position,
                    cur.velocity,
                    Quat::from_array(cur.orientation),
                ); // cam look hook (cam_look_hook.rs): head displacement
                wts_render::Camera {
                    roll,
                    ..camera(
                        (pos + (rot * (eye + head)).as_dvec3()).to_array(),
                        truck_yaw + mirrors::look() + crate::controls::look().0 + cam_look.0,
                        f64::from(down + eye_pitch) - crate::controls::look().1 - cam_look.1,
                        eye_fov * interior_cam::step(f64::from(cur.speed), f64::from(dt)) as f32,
                    )
                }
            } // controls hook: mouse look; interior_cam hook: speed and zoom fov
        };
        let cam = crate::cameras::pose(
            pos,
            rot,
            eye,
            wheels
                .iter()
                .map(|w| w.center.z + 1.0)
                .fold(trailer_view as f32, f32::max),
            wheels.iter().map(|w| w.center.z).fold(0.0, f32::min),
            cur.speed,
            view_mode == View::Chase,
        )
        .map_or(cam, |(p, y, d, f)| camera(p, y, d, f)); // cameras hook (cameras.rs): 3 to 8
        let cam = wts_render::Camera {
            near: crate::cameras::near(),
            ..cam
        }; // cameras hook: stock near planes (0.2 m, 3 m from above)
        let cam = teaser.camera(pos, rot).unwrap_or(cam); // teaser hook: the scripted camera
        let cam = crate::career_hook::camera().unwrap_or(cam); // career hook: the garage intro camera
        let cam_pos = WorldPos::new(cam.position[0], cam.position[1], cam.position[2]);
        crate::sound_extra::listener(cam.position, pos, rot, eye); // sound hook 5: the listener for distance roll-off (sound_extra.rs)
        map_sound.frame(
            &mut sound,
            cam.position,
            day.hours().unwrap_or(12.0),
            dt as f32,
        ); // map sound hook 2 of 2: ambient areas, point sounds, reverb numbers (sound_extra.rs)
        // Flares hook: lamp flares and the vehicles. lamp lights, for this camera.
        flares.frame(
            &mut f.renderer,
            &cam,
            day.map_flares(),
            &crate::flares::Scene {
                night: day.night(),
                truck: (pos, rot),
                trailer: trailer_pose,
                lamps: [lights, low_beam, brake_lamp, reverse_lamp],
                seated,
            },
        );
        if let Some(w) = &mut wipers {
            w.emit_drops(
                &mut f.renderer,
                pos,
                rot,
                DVec3::from(cam.position),
                seated,
                weather.is_rain(),
            );
        }

        lap(1, &mut part_sum, &mut part_max);
        // ---- the world and the picture
        crate::spikes::section("play: stream");
        if !stream_old {
            f.follow_shown_route(); // stream2 hook 1 of 2: the streamer plans along the shown route
        }
        f.stream(
            cam_pos,
            DVec3::new(
                f64::from(cur.velocity[0]),
                f64::from(cur.velocity[1]),
                f64::from(cur.velocity[2]),
            ),
            dt,
        )?;
        lap(2, &mut part_sum, &mut part_max);
        crate::spikes::section("play: render");
        // threads hook: the dashboard and the present are built while the GPU draws the frame (docs/threads.md)
        f.renderer.render_submit(
            traffic
                .as_mut()
                .and_then(|t| t.camera())
                .or_else(|| trains.as_mut().and_then(|t| t.camera()))
                .as_ref()
                .unwrap_or(&cam),
        )?; // traffic hook 5 of 7: its own camera for its pictures
        let early = if overlap {
            None
        } else {
            Some(f.renderer.render_finish()?)
        };
        lap(3, &mut part_sum, &mut part_max);
        crate::spikes::section("play: hud");
        crate::first_hints::init(&vfs); // hints hook: the install's tutorial hint data (first_hints.rs), read once
        hud.frame(&mut f.renderer, presenter.extent(), &cur, &graph, dt, early.as_ref().map_or(gpu_ms_shown, |t| t.total_ms))?; // HUD hook (hud.rs)
        if let (Some(m), Some(o)) = (menu.as_ref().filter(|_| !crate::career_hook::covers_world()), hud.overlay()) { // career screens (results, desktop) cover the world: the job prompt is not drawn under them
            m.draw(o, presenter.extent()); // job menu hook 8 of 9
        }
        if crate::first_gate::locked_menu_shown()
            && let Some(o) = hud.overlay()
        {
            crate::jobs_popup::init(&vfs);
            crate::jobs_popup::draw(o, presenter.extent()); // row 36 (jobs_popup.rs)
        }
        if let Some(o) = hud.overlay() {
            crate::intro_hook::frame(&vfs, o, &mut f.renderer, presenter.extent()); // intro boxes hook (intro_hook.rs)
            let streamed = crate::career_hook::active()
                && if crate::career_hook::loading() {
                    f.square_pending(cam_pos, 4000.0, true) == 0
                } else {
                    f.square_pending(cam_pos, 0.0, false);
                    f.not_drawn(cam_pos) == 0
                }; // R29a: the Loading cover waits for the 4000 m square
            crate::career_hook::frame(&vfs, o, &mut f.renderer, presenter.extent(), streamed); // career hook (career_hook.rs)
            if crate::controls::paused() && pause_menu.is_none() {
                pause_menu = crate::ui::menu_pause::Pause::new(&vfs, o, &mut f.renderer).ok(); // stock pause menu hook (ui/menu_pause.rs)
                crate::controls::stock_pause(pause_menu.is_some());
            }
            crate::controls::draw(o, presenter.extent()); // controls hook: the cruise text; the old pause list unless the stock one is up
            if crate::service_repair::on() { let e = presenter.extent(); crate::service_repair::draw(o, (e.0 as f32, e.1 as f32), cur.position, damage_hook.truck()); } // service repair hook (service_repair.rs)
            if let (true, Some(p)) = (crate::controls::paused(), pause_menu.as_ref()) {
                let window = presenter.extent();
                crate::controls::pause_mouse(|pt| p.row_at(window, pt))
                    .into_iter()
                    .for_each(|a| app.act(a));
                p.draw(o, window, crate::controls::pause_row());
            }
        }
        if let (Some(u), Some(o)) = (app.egui.as_mut(), hud.overlay()) {
            u.frame(
                o,
                &mut f.renderer,
                presenter.extent(),
                dt as f32,
                gpu_ms_shown as f32,
                menu.as_ref(),
            )?; // egui menus hook (egui_menus.rs)
            app.quit |= u.requests(&mut app.mapper);
        }
        crate::spikes::section("play: present");
        if app.resized || !presenter.present_with(&f.renderer, hud.overlay())? {
            app.resized = false;
            let s = app
                .window
                .as_ref()
                .map_or(PhysicalSize::new(size.0, size.1), Window::inner_size);
            presenter.resize(&f.renderer, s.width, s.height)?;
        }
        lap(5, &mut part_sum, &mut part_max);
        crate::spikes::section("play: wait for the GPU");
        let times = match early {
            Some(t) => t,
            None => f.renderer.render_finish()?,
        };
        lap(3, &mut part_sum, &mut part_max);
        gpu_ms_shown = times.total_ms;
        crate::spikes::gpu(times.total_ms); // long-frame list (spikes.rs)
        if let Some(m) = mirrors.as_mut() {
            m.tally(&times); // mirrors hook
        }
        part_sum[4] += times.total_ms;
        part_max[4] = part_max[4].max(times.total_ms);
        crate::spikes::section("play: garbage, late check, title, log");
        f.empty_garbage();
        if teaser.after_frame(&mut f, cam_pos, time_s)? {
            break; // teaser hook: the last still is saved
        }
        // The long drive checks every frame; a move to another city is not a late frame.
        if (route_follow || n % 16 == 0) && settle.is_none() && !crate::career_hook::loading() {
            // career hook: no late checks under the loading cover (firstjob-complete R29c)
            late_checks += 1;
            if dt > 0.25 {
                stall_until = time_s + 16.0;
            }
            let (late, stalled) = (f.not_drawn(cam_pos) > 0, time_s < stall_until);
            late_frames += u64::from(late && !stalled);
            late_stalled += u64::from(late && stalled);
            let span = if last_check.is_nan() {
                dt
            } else {
                time_s - last_check
            };
            last_check = time_s;
            if late {
                f.tally_late(time_s, span); // late summary (fly.rs)
                *(if stalled {
                    &mut late_stalled_s
                } else {
                    &mut late_s
                }) += span;
                if late_frames + late_stalled <= 16 {
                    println!(
                        "late frame at {time_s:.2} s ({:.0} ms after the frame before, {:.0} mph{}):{}",
                        dt * 1e3,
                        last.speed * 2.237,
                        if stalled {
                            ", within 16 s of a frame over 250 ms"
                        } else {
                            ""
                        },
                        f.late_detail(cam_pos)
                    );
                }
            }
            lost_frames += u64::from(f.not_placed() > 0);
        }
        if let Some(client) = wts_trace::tracy_client::Client::running() {
            client.frame_mark();
        }

        let took = frame_start.elapsed().as_secs_f64();
        if !skip_frame && frame_ms.len() < capacity {
            frame_ms.push((took * 1e3) as f32);
        }
        crate::spikes::frame(n, time_s, (took * 1e3) as f32, !skip_frame); // longest-frame hook (spikes.rs)
        if let Some(tr) = frame_trace.as_mut() {
            let (w, h) = presenter.extent();
            tr.frame(
                &cur,
                &cam,
                if h > 0 {
                    w as f32 / h as f32
                } else {
                    16.0 / 9.0
                },
                f.renderer.metered().1,
                (took * 1e3) as f32,
            ); // frame trace hook
        }
        skip_frame = false;
        n += 1;
        dt = if fixed_step {
            1.0 / 60.0
        } else if crate::controls::paused() {
            1e-6
        } else {
            took.max(1e-6)
        }; // controls hook: the pause menu stops the clock
        time_s += dt;
        if let Some(b) = play_bus.as_mut() {
            b.frame(n, time_s);
        } // bus hook 3 of 3: the navigation record of this frame
        wts_trace::threads::frame();

        // ---- between frames: the title four times a second, pictures
        if time_s >= next_title {
            use std::fmt::Write;
            next_title = time_s + 0.25;
            title.clear();
            let gear = match cur.gear {
                g if g < 0 => 'R',
                0 => 'N',
                _ => 'D',
            };
            let _ = write!(
                title,
                "Open Truck Sim | {:.0} mph | {gear}{} | {:.0} rpm | {} | {:.0} fps",
                f64::from(cur.speed) * MPH,
                cur.gear.max(0),
                cur.rpm,
                if view_mode == View::Chase {
                    "chase"
                } else {
                    "interior"
                },
                1.0 / dt
            );
            if let Some(i) = city {
                let _ = write!(
                    title,
                    " | {}{}",
                    cities[i].name,
                    if settle.is_some() { " (loading)" } else { "" }
                );
            }
            if let Some(w) = app.window.as_ref() {
                w.set_title(&title);
            }
        }
        // The long drive ends early when the truck is on its side or roof: the rest would measure nothing.
        if route_follow && (Quat::from_array(cur.orientation) * Vec3::Y).y < 0.3 {
            println!(
                "the truck rolled over at {time_s:.1} s, at {:.1}, {:.1}, {:.1}: the run ends here",
                cur.position[0], cur.position[1], cur.position[2]
            );
            break;
        }
        if !drivable_told && let Some(s) = drivable_s {
            drivable_told = true;
            println!(
                "first drivable frame {s:.2} s after launch{}",
                if picker_s > 0.0 {
                    " (the time in the picker not counted)"
                } else {
                    ""
                }
            );
            skip_frame = true;
        }
        if script && time_s >= next_log {
            let (working, private) = start::memory_bytes();
            ram_now = mib(private);
            ram_high = ram_high.max(ram_now);
            held_now = f.streamer.stats().loaded - f.streamer.stats().unloaded;
            if ram_start == 0.0 && time_s >= 5.0 {
                ram_start = ram_now;
            }
            if ram_minute == 0.0 && time_s >= 60.0 {
                ram_minute = ram_now;
                held_minute = held_now;
            }
            if route_follow {
                println!(
                    "  t {time_s:5.1} s  private memory {ram_now:.0} MiB  working set {:.0} MiB  GPU memory {:.0} MiB  streamer counts {:.0} MiB  sectors needed {} held {}  late frames {late_frames}  waited for ground {waits}  route lane {} of {}",
                    mib(working),
                    mib(f.renderer.gpu_bytes()),
                    mib(f.streamer.used_bytes()),
                    f.need.len(),
                    held_now,
                    autopilot.at + 1,
                    autopilot.route.len()
                );
            }
            #[cfg(feature = "mem-sites")]
            crate::mem_sites::tick(time_s, &f.mem_holders()); // mem-sites hook 1 of 2
            next_log += stall::log_every(); // progress hook: OTS_LOG_EVERY seconds, default 5
            println!(
                "  t {time_s:5.1} s  at {:.1}, {:.1}, {:.1}  {:5.1} mph  gear {}  {:4.0} rpm  steer {:+.2}  throttle {:.2}  brake {:.2}  {:.2} m off the lane centre  driven {odometer:.0} m  lane {}",
                cur.position[0],
                cur.position[1],
                cur.position[2],
                f64::from(cur.speed) * MPH,
                cur.gear,
                cur.rpm,
                cur.steer,
                cur.throttle,
                cur.brake,
                autopilot.off,
                autopilot.edge
            );
            skip_frame = true;
        }
        if let Some(name) = trains.as_mut().and_then(|t| t.shot_due()) {
            save_shot(&f.jobs, &mut f.renderer, shots.join(name), false)?; // trains hook 5 of 5
            skip_frame = true;
        }
        if let Some(name) = traffic.as_mut().and_then(|t| t.shot_due()) {
            save_shot(&f.jobs, &mut f.renderer, shots.join(name), false)?; // traffic hook 6 of 7
            skip_frame = true;
        }
        if route_loop.is_some() && autopilot.at + 1 >= autopilot.route.len() {
            break; // test map loop hook: the run ends on the route's last lane
        }
        // Freight hook 6 of 7: the job's progress, arrival, parking and result; its scripted pictures; the scripted run ends when delivered.
        if let Some(j) = job.as_mut() {
            if let Some(name) = j.frame(&f.jobs, &cur, &tcur, coupled, time_s, dt) {
                hud.shot(&mut f.renderer)?;
                save_shot(&f.jobs, &mut f.renderer, shots.join(name), false)?;
                skip_frame = true;
            }
            let delivered = j.progress().0 == wts_freight::delivery::Stage::Delivered;
            let booked = econ_hook::frame(
                j.econ.as_mut(),
                delivered || crate::career_hook::deliver_now(time_s),
                day.hours(),
            );
            let (result, results_own_save) = booked.map_or((None, false), |(result, owns_save)| {
                (Some(result), owns_save)
            });
            if (delivered || result.is_some()) && save_hook.accepts_delivery() {
                let progress = save_hook.progress(day.hours(), odometer);
                let tr = trailer.as_ref().map(|_| &tcur);
                let pose = crate::save::TrailerPose::live(tr, coupled);
                save_hook.note_delivery(result, results_own_save, progress, pose, || {
                    crate::save::snapshot(
                        &c.map,
                        &truck_name,
                        &cur,
                        &last_resume,
                        odometer,
                        tr.map(|t| (cargo_kg, t, coupled)),
                        day.hours(),
                        day.rate(),
                        app.lights,
                        view_mode == View::Interior,
                        weather.mode_name(),
                        Some(j.save_info()),
                    )
                });
            }
            if j.over(time_s) && menu.is_none() && !crate::career_hook::holding() {
                // career hook: the screens after the delivery
                break;
            }
        }
        // Job menu hook 9 of 9: the keys, a taken job's trailer, the prompts; the scripted key run's pictures and end.
        if let Some(m) = menu.as_mut() {
            // The vehicle bodies a job trailer may not be made in (spawn_sweep.rs): parked ones in the loaded sectors, traffic.
            let bodies =
                |at: [f64; 3], reach: f64, viewer: [f64; 3], out: &mut Vec<spawn_sweep::Body>| {
                    spawn_sweep::parked_bodies(
                        &ground.store,
                        at,
                        reach,
                        viewer,
                        &|id| f.loader.package(id).cloned(),
                        out,
                    );
                    traffic.as_ref().inspect(|t| t.bodies(out));
                };
            let mut ctx = job_menu::Ctx {
                job: &mut job,
                trailer: &mut trailer,
                truck_only: truck_only.as_ref(),
                renderer: &mut f.renderer,
                jobs: &f.jobs,
                vfs: &vfs,
                graph: &graph,
                spec: &spec,
                sim: &sim,
                common: c,
                hitch: &mut app.hitch,
                settle: &mut settle,
                truck: &cur,
                save_hook: &mut save_hook,
                save_hours: day.hours(),
                save_truck_m: odometer,
                save_trailer: &tcur,
                coupled,
                time_s,
                dt,
                bodies: &bodies,
            };
            match m.frame(&mut ctx)? {
                job_menu::Act::Shot(name) => {
                    hud.shot(&mut f.renderer)?;
                    save_shot(&f.jobs, &mut f.renderer, shots.join(name), false)?;
                    skip_frame = true;
                }
                job_menu::Act::End => break,
                job_menu::Act::None => {}
            }
            if let Some(d) = m.take_swap() {
                // company truck hook (company_truck.rs): its parts in the frame its chunk went in
                (mirrors, flares) = (
                    mirrors::Mirrors::new(&d.mirror_glass, d.eye),
                    crate::flares::Flares::new(
                        &truck_vfs,
                        &d.lamps,
                        trailer.as_ref().map_or(&[], |t| &t.lamps),
                    ),
                );
                flares.prepare(&mut f.renderer);
                TruckDraw {
                    wheels,
                    outside,
                    inside,
                    steering_wheel,
                    cab,
                    wipers,
                    eye,
                    fov: eye_fov,
                    pitch_down: eye_pitch,
                    ..
                } = d;
                if let Some(w) = &mut wipers {
                    w.init_gpu(&truck_vfs, &mut f.renderer, weather.is_rain());
                }
            }
        }
        if let Some(name) = crate::career_hook::shot() {
            hud.shot(&mut f.renderer)?; // career hook: its screens on the picture
            save_shot(&f.jobs, &mut f.renderer, shots.join(name), false)?;
            skip_frame = true;
        }
        let scripted_shot = script
            && job.is_none()
            && ((shots_taken == 0 && time_s >= seconds / 3.0)
                || (shots_taken == 1 && time_s >= seconds * 0.65)
                || (shots_taken == 2 && time_s >= seconds - 6.0)
                || (trailer.is_some() && shots_taken == 3 && time_s >= seconds - 2.0));
        if scripted_shot || std::mem::take(&mut app.shot) || crate::hud::shot_due(time_s) {
            // HUD hook: OTS_HUD_SHOT_AT
            let name = if script {
                [
                    "chase.png",
                    "interior.png",
                    "chase-brake.png",
                    "uncoupled.png",
                ][shots_taken.min(3) as usize]
                    .to_string()
            } else {
                format!("play-{shots_taken:03}.png")
            };
            hud.shot(&mut f.renderer)?; // HUD hook (hud.rs): the dashboard on the picture
            save_shot(&f.jobs, &mut f.renderer, shots.join(name), false)?;
            shots_taken += 1;
            skip_frame = true;
        }
    }
    let wall_s = wall.elapsed().as_secs_f64();
    if save_hook.save_path.is_some() || save_hook.stock.is_some() {
        // save hook: --save, or --profile writes its stock quicksave
        let tr = trailer
            .as_ref()
            .map(|_| (cargo_kg, &last_tcur, last_coupled));
        save_hook.save_on_exit(&rules_hook.capture(crate::save::snapshot(
            &c.map,
            &truck_name,
            &last,
            &last_resume,
            saved_odometer + odometer,
            tr,
            day.hours(),
            day.rate(),
            app.lights,
            view_mode == View::Interior,
            weather.mode_name(),
            job.as_ref().map(|j| j.save_info()),
        )));
    }
    if thread_report || cost.on {
        let r = wts_trace::threads::report();
        if thread_report {
            print!("{}", r.table(5));
        }
        if cost.on {
            cost.finish(&r);
        }
    }
    sound.finish(); // sound hook: the audio thread's timing, and the --sound-wav measurements

    // ---- the summary and the checks
    let (ticks, tick_mean_us, tick_max_us) = {
        let mut b = sim.state.lock().unwrap();
        b.quit = true;
        (
            b.ticks,
            b.tick_us_sum as f64 / b.ticks.max(1) as f64,
            b.tick_us_max,
        )
    };
    sim.wake.notify_all();
    // Steering wheel hook: fades the force feedback to zero and stops the device thread.
    drop(wheel);
    let _ = sim_join.join();
    let up = Quat::from_array(last.orientation) * Vec3::Y;
    let off_lane = graph
        .nearest(last.position, 1.0)
        .map_or(f32::MAX, |h| h.distance);
    let moved = (DVec3::from(last.position) - DVec3::from(spawn)).length();
    let mut sorted = frame_ms.clone();
    sorted.sort_by(f32::total_cmp);
    let pick = |q: f64| {
        sorted
            .get(((sorted.len() as f64 * q) as usize).min(sorted.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0.0)
    };
    let mean = sorted.iter().map(|v| f64::from(*v)).sum::<f64>() / sorted.len().max(1) as f64;
    println!();
    println!(
        "play: {time_s:.1} s, {n} frames in {wall_s:.1} s of wall clock; frame time mean {mean:.2} ms ({:.0} fps), median {:.2}, 99th percentile {:.2}, 99.9th {:.2}, worst {:.2} ms",
        1000.0 / mean.max(1e-9),
        pick(0.5),
        pick(0.99),
        pick(0.999),
        sorted.last().copied().unwrap_or(0.0)
    );
    for (i, name) in PARTS.iter().enumerate() {
        println!(
            "  {name:<34} mean {:7.3} ms, worst {:8.3} ms",
            part_sum[i] / n.max(1) as f64,
            part_max[i]
        );
    }
    crate::spikes::print();
    if let Some(m) = &mirrors {
        m.report(&f.renderer); // mirrors hook
    }
    if fixed_step {
        let bits = last
            .position
            .iter()
            .map(|v| v.to_bits())
            .chain(last.orientation.iter().map(|v| u64::from(v.to_bits())))
            .chain([
                u64::from(last.speed.to_bits()),
                u64::from(last.rpm.to_bits()),
            ]);
        println!(
            "fixed step: {n} frames, {ticks} steps, state hash {:016x}",
            bits.fold(0xcbf29ce484222325u64, |h, b| (h ^ b)
                .wrapping_mul(0x100000001b3))
        );
    }
    println!(
        "window: {} frames presented, {} skipped (no free image), mode {}",
        presenter.presented,
        presenter.skipped,
        presenter.mode_name()
    );
    println!(
        "truck: {ticks} steps ({:.1} per second of play), step mean {tick_mean_us:.0} us, worst {tick_max_us} us; frames that waited for ground: {waits}; top speed {:.1} mph; moved {moved:.0} m from the start",
        ticks as f64 / time_s.max(1e-9),
        f64::from(top_speed) * MPH
    );
    println!(
        "end: speed {:.1} mph, up.y {:.3}, {off_lane:.2} m from the nearest lane centre (worst during the run {worst_off:.2} m), driven {odometer:.0} m, body touched the ground: {touched} (first at {touched_at:.1} s)",
        f64::from(last.speed) * MPH,
        up.y
    );
    println!(
        "needed sectors not drawn yet: {late_frames} of {late_checks} checked frames ({late_s:.2} s of the run), and {late_stalled} more ({late_stalled_s:.2} s) within 16 s of a frame over 250 ms; streaming: {} loads, {} failed; models not in the store {}, textures not in the store {}, materials not in the store {}",
        f.streamer.stats().loaded,
        f.streamer.stats().failed,
        f.assets
            .missing_models
            .load(std::sync::atomic::Ordering::Relaxed),
        f.assets
            .missing_textures
            .load(std::sync::atomic::Ordering::Relaxed),
        f.assets
            .missing_materials
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    {
        let names = f.assets.missing_material_names.lock().unwrap();
        if !names.is_empty() {
            println!(
                "materials not in the store, by name: {}",
                names
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    println!("{}", f.late_summary()); // every late sector, not only the first 16 lines
    println!("{}", f.head_start_line()); // stream2: how far ahead of need the sectors were drawn
    collide.summary(); // collision hook
    println!(
        "stream, worst on the main thread since launch (start-up included): streamer update {:.3} ms, sectors in and out {:.3} ms, finished chunks {:.3} ms, plant ring {:.3} ms",
        f.stream_worst[0], f.stream_worst[1], f.stream_worst[2], f.stream_worst[3]
    );
    println!(
        "peak RAM {:.0} MiB, GPU memory held {:.0} MiB",
        mib(os::peak_memory_bytes()),
        mib(f.renderer.gpu_bytes())
    );
    if vram_report {
        print!("{}", f.renderer.vram_report());
    }
    #[cfg(feature = "mem-sites")]
    crate::mem_sites::report("end", 30); // mem-sites hook 2 of 2
    #[cfg(all(feature = "mem-sites", windows))]
    crate::mem_sites::regions("end");
    if route_follow {
        println!(
            "long drive: private memory {ram_minute:.0} MiB after the first minute ({held_minute} sectors held), {ram_now:.0} MiB at the end ({held_now} held), highest 5 s sample {ram_high:.0} MiB; route lane {} of {}; took the nearest lane instead of its own {} times",
            autopilot.at + 1,
            autopilot.route.len(),
            autopilot.relocated
        );
    }
    if teleports > 0 {
        println!("moves to another city: {teleports}");
    }
    if city != started_city
        && let Some(i) = city
        && let Err(e) = start::set_setting(&last_key, &cities[i].name)
    {
        eprintln!("ots play: the city was not remembered: {e:#}");
    }
    let mut failures: Vec<String> = Vec::new();
    if let Some(t) = traffic.as_mut() {
        t.summary(&mut f.renderer, &mut failures); // traffic hook 7 of 7
    }
    if let Some(t) = trains.as_mut() {
        t.summary(&mut f.renderer, &mut failures);
    }
    if let Some(m) = &menu {
        m.report(&mut failures); // job menu hook
    }
    if let Some(j) = &job {
        j.report(&mut failures); // freight hook 7 of 8: the job's line of the summary
    }
    if script {
        if up.y < 0.95 {
            failures.push(format!("the truck is not upright (up.y {:.3})", up.y));
        }
        if worst_off
            > if route_follow || job.is_some() {
                5.0
            } else {
                3.0
            }
        {
            failures.push(format!(
                "the truck got {worst_off:.1} m from the lane centre during the run"
            ));
        }
        if off_lane > 3.0 && job.is_none() {
            failures.push(format!(
                "the truck is {off_lane:.1} m from the nearest lane"
            ));
        }
        stall.report(&mut failures); // progress hook
        if rules_on {
            rules_hook.report(damage_hook.truck_damage());
        } // rules hook
        if let Some(h) = &toll_gates {
            h.report();
        } // toll hook
        if moved < 100.0 && traffic_park.is_none() {
            failures.push(format!("the truck moved only {moved:.0} m"));
        }
        if route_follow {
            if odometer < 0.5 * f64::from(autopilot.cruise) * seconds.min(time_s) {
                failures.push(format!(
                    "the truck drove only {odometer:.0} m: under half of the run at cruise speed"
                ));
            }
            if waits > 0 {
                failures.push(format!(
                    "{waits} frames waited for the ground under the truck"
                ));
            }
            // A leak shows as more memory for the same sectors. More sectors in range is not one:
            // an ETS2 city sector costs 0.8 to 1.9 GiB, and a 2 km drive goes from 8 held to 10 or 11.
            let (per_minute, per_now) = (
                ram_minute / held_minute.max(1) as f64,
                ram_now / held_now.max(1) as f64,
            );
            if ram_minute > 0.0 && per_now > 1.25 * per_minute {
                failures.push(format!("private memory per held sector grew from {per_minute:.0} MiB after the first minute ({held_minute} held) to {per_now:.0} MiB ({held_now} held)"));
            }
            if ram_minute > 0.0 && ram_start > ram_minute + 2048.0 {
                failures.push(format!("private memory 5 s in was {ram_start:.0} MiB, {:.0} MiB over the first minute: the start-up payloads were still being freed (the old process heap took 8 s)", ram_start - ram_minute));
            }
            if f.streamer.stats().failed > 0 {
                failures.push(format!(
                    "{} sectors failed to load",
                    f.streamer.stats().failed
                ));
            }
            // The lane graph is read in place from the mapped cache file (wts-nav table.rs); it was 0.46 GB of heap.
            if graph.heap_bytes() > 64 << 20 {
                failures.push(format!("the lane graph holds {:.0} MiB in the heap (bound 64 MiB): its arrays are no longer read from the mapped cache", mib(graph.heap_bytes())));
            }
            // Uploaded world textures keep no CPU pixels (tex_reload.rs); they were 3.9 GB of heap on this drive.
            let cpu_tex = f.renderer.texture_stats().cpu_bytes;
            println!(
                "texture pixels held on the CPU at the end: {:.0} MiB",
                mib(cpu_tex)
            );
            if cpu_tex > 512 << 20 {
                failures.push(format!("the CPU holds {:.0} MiB of texture pixels (bound 512 MiB): uploaded textures keep their copy again", mib(cpu_tex)));
            }
        }
        if late_frames + late_stalled > 0 {
            failures.push(format!("needed sectors were not drawn for {:.2} s of the run ({} checked frames, {late_stalled} of them within 16 s of a frame over 250 ms)", late_s + late_stalled_s, late_frames + late_stalled));
        }
        f.placement_report(lost_frames, &mut failures);
        if trailer.is_some() && job.is_none() {
            trailer_watch.report(&last, &mut failures); // trailer hook
        }
        mirrors::check_buckets(&f.renderer, &mut failures); // mirrors hook: a full command bucket drops draws
        if !last.position.iter().all(|v| v.is_finite()) {
            failures.push("the truck's position is not a number".into());
        }
        for failure in &failures {
            println!("FAIL: {failure}");
        }
        println!(
            "{}",
            if failures.is_empty() {
                "PLAY PASS"
            } else {
                "PLAY FAIL"
            }
        );
    }

    // Pictures still being written finish before the pool goes away.
    std::thread::sleep(Duration::from_millis(if shots_taken > 0 {
        1500
    } else {
        0
    }));
    let Flight {
        mut renderer, jobs, ..
    } = f;
    renderer.remove_dynamic();
    hud.finish(&mut renderer); // HUD hook (hud.rs)
    presenter.destroy(&renderer);
    drop(renderer);
    drop(app);
    io.shutdown();
    jobs.shutdown();
    let alloc_failed = crate::perf_guard::finish().is_err();
    std::process::exit(i32::from(!failures.is_empty() || alloc_failed));
}

// ---- steering wheel hook ----------------------------------------------------

/// A steering wheel, pedals and shifter through `wts_input::wheel`, used when
/// one is plugged in. The keyboard and gamepad paths do not go through here.
/// The device thread does the reading and the force feedback; a frame only
/// reads its latest state and leaves the latest force for it.
struct WheelHook {
    rig: Option<wts_input::wheel::WheelRig>,
    devices: usize,
}

impl WheelHook {
    fn start(mapper: &mut InputMapper) -> WheelHook {
        let rig = wts_input::wheel::WheelRig::start().and_then(|rig| {
            mapper
                .add_bindings(wts_input::wheel::DEFAULT_WHEEL_BINDINGS)
                .map(|()| rig)
        });
        if let Err(e) = &rig {
            eprintln!("ots play: {e:#}; no steering wheel");
        }
        WheelHook {
            rig: rig.ok(),
            devices: 0,
        }
    }

    /// Once a frame, before the controls are sampled. `truck` is the state
    /// of the frame before. Force feedback is a speed-based centering force
    /// until `wts-drive` reports steering torque; it is silent in a scripted
    /// run and whenever the window does not have the focus.
    fn frame(&mut self, app: &mut App, truck: &TruckState, script: bool) {
        let Some(rig) = self.rig.as_mut() else { return };
        app.mapper.poll(rig);
        let devices = rig.connected();
        if devices != self.devices {
            println!("ots play: {devices} wheel, pedal or shifter devices");
            self.devices = devices;
        }
        rig.set_active(!script && app.window.as_ref().is_some_and(|w| w.has_focus()));
        let feel = wts_input::ffb::SpeedCentering {
            steer: truck.steer,
            speed: truck.speed,
            engine_rpm: truck.rpm,
            throttle: truck.throttle,
        };
        rig.drive(&feel, &app.mapper.bindings().ffb);
    }
}
