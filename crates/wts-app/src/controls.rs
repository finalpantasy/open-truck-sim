//! The controls a person uses in `ots play`, laid out like the stock game's defaults.
//!
//! Sources for the stock layout (clean room, read as data; nothing is copied here):
//! the game's own `/def/default_input_setup.sii` in the player's install (keyboard keys of the
//! driving actions, the XInput gamepad layout with its short and long presses, dead zones), and
//! SCS's public page on `controls.sii` (<https://eurotrucksimulator2.com/input_config.php>).
//! `docs/controls.md` has the table: stock, ours, missing.
//!
//! What lives here:
//! - [`BINDINGS`]: the driving axes and buttons for `wts_input::InputMapper`.
//! - [`act`]: every other key, as an [`Act`] the frame loop carries out.
//! - Mouse look in the cab ([`device_event`], [`look`]), and the right stick of a gamepad.
//! - The gamepad's buttons with the stock short and long presses ([`Tee`], [`pad_frame`]).
//! - A scripted key-press run for checks ([`script_due`], [`observe`]): `OTS_KEYS`.
//!
//! Nothing here allocates in a frame, except the scripted run, which is a test.

use std::sync::Mutex;

use winit::event::DeviceEvent;
use winit::keyboard::KeyCode;
use wts_input::{AxisDevice, Controls, SourceKind};

/// Driving bindings: stock keyboard defaults, and the stock XInput axes. The gamepad's buttons
/// are not here: stock tells short from long presses, which [`pad_frame`] does.
pub const BINDINGS: &str = "\
throttle = key:KeyW
throttle = key:ArrowUp
brake = key:KeyS
brake = key:ArrowDown
steer_left = key:KeyA
steer_left = key:ArrowLeft
steer_right = key:KeyD
steer_right = key:ArrowRight
gear_up = key:ShiftLeft
gear_up = key:ShiftRight
gear_down = key:ControlLeft
gear_down = key:ControlRight
camera_next = key:Digit9
parking_brake = key:Space

throttle = pad:RightTrigger2
brake = pad:LeftTrigger2
steer = pad:LeftStickX

deadzone.steer = 0.16
deadzone.pedal = 0.1
keyboard.steer_rate = 1.2
keyboard.steer_return = 2.5
keyboard.pedal_rate = 3.0
";

/// The key list shown with F1.
pub const HELP: [&str; 5] = [
    "W/S throttle, brake    A/D steer    Shift/Ctrl range up, down    Space parking brake    T couple trailer    E engine start, stop    B (held) engine brake    ; ' retarder up, down",
    "L light switch (parking, low beam, off)    K high beam    [ ] turn signals    F hazards    H horn    P wipers    C cruise control    0 / - cruise speed up, down",
    "1 cab    2 behind    3 top    4 roof    5 window    6 bumper    7 wheel    8 roadside    9 next camera    mouse: look around in the cab    M map    F5 map zoom",
    "J job list    Test keys: F7 back on the road    F9 next city    F8 collision view    , . clock -/+ 30 min    / clock runs, stops",
    "F1 this help    F3 frame time    F4 HUD mirrors    F6 save    F10 picture    F11 sound on, off    Esc pause menu (resume, job list, quit)",
];

/// What a key or a gamepad button asks for, outside the driving axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Quit,
    /// Back on the nearest lane (test key).
    Reset,
    /// The next city of the list (test key).
    NextCity,
    Shot,
    QuickSave,
    /// A key of the clock (`daynight.rs` takes T, G and Y).
    Day(KeyCode),
    CollideView,
    /// Couple or drop the trailer.
    Hitch,
    /// The trailer's lift axles (stock key U).
    LiftAxle,
    Lights,
    /// A signal light key, for `truck_lights::key`: 0 left signal, 1 right signal, 2 hazards, 3 high beam.
    Signal(u8),
    /// Cruise control on at this speed, or off (`cruise.rs`).
    Cruise,
    /// The cruise set speed one step up (true) or down.
    CruiseStep(bool),
    /// The retarder one level up (true) or down (`brakes.rs`).
    Retarder(bool),
    /// The engine key: off when it runs, start when it does not (`brakes.rs`).
    Engine,
    /// Mute or unmute the sound (F11).
    Mute,
    Wipers,
    /// Camera 1 (cab) or 2 (behind the truck).
    View(u8),
    /// The other of the two cameras.
    ViewNext,
    /// A key of the HUD (`hud.rs` takes M, F4, F5, PageUp, PageDown, F1, F3).
    Hud(KeyCode),
    ParkingBrake,
    /// Open the job list (from the pause menu).
    JobList,
    /// The pause menu, from the gamepad.
    Menu,
    /// Take the pause menu's row, from the gamepad.
    Activate,
}

/// The action of a key press. Stock keys first, then ours where stock has nothing to match.
pub fn act(code: KeyCode) -> Option<Act> {
    Some(match code {
        // Stock defaults.

        KeyCode::KeyT => Act::Hitch,
        KeyCode::KeyU => Act::LiftAxle,
        KeyCode::KeyL => Act::Lights,
        KeyCode::BracketLeft => Act::Signal(0),
        KeyCode::BracketRight => Act::Signal(1),
        KeyCode::KeyF => Act::Signal(2),
        KeyCode::KeyK => Act::Signal(3),
        KeyCode::KeyC => Act::Cruise,
        KeyCode::KeyE => Act::Engine,
        KeyCode::F11 => Act::Mute,
        // Ours: stock has the set speed steps on wheel buttons only.
        KeyCode::Digit0 | KeyCode::Minus => Act::CruiseStep(code == KeyCode::Digit0),
        KeyCode::Semicolon | KeyCode::Quote => Act::Retarder(code == KeyCode::Semicolon),
        KeyCode::KeyP => Act::Wipers,
        KeyCode::Digit1 | KeyCode::Digit2 => {
            crate::cameras::select(0);
            Act::View(if code == KeyCode::Digit1 { 1 } else { 2 })
        }
        // Cameras 3 to 8 (cameras.rs) sit on top of the outside view.
        KeyCode::Digit3 | KeyCode::Digit4 | KeyCode::Digit5 | KeyCode::Digit6 | KeyCode::Digit7 | KeyCode::Digit8 => {
            crate::cameras::select(3 + [KeyCode::Digit3, KeyCode::Digit4, KeyCode::Digit5, KeyCode::Digit6, KeyCode::Digit7, KeyCode::Digit8].iter().position(|k| *k == code).unwrap_or(0) as u8);
            Act::View(2)
        }
        KeyCode::KeyM | KeyCode::F5 | KeyCode::F3 | KeyCode::F4 => Act::Hud(code),
        KeyCode::F10 | KeyCode::F12 => Act::Shot,
        // Ours: help, saving and test keys, on keys stock leaves alone or uses for things we lack.
        KeyCode::F1 | KeyCode::PageUp | KeyCode::PageDown => Act::Hud(code),
        KeyCode::F6 => Act::QuickSave,
        KeyCode::F7 => Act::Reset,
        KeyCode::F8 => Act::CollideView,
        KeyCode::F9 => Act::NextCity,
        KeyCode::Period => Act::Day(KeyCode::KeyT),
        KeyCode::Comma => Act::Day(KeyCode::KeyG),
        KeyCode::Slash => Act::Day(KeyCode::KeyY),
        _ => return None,
    })
}

/// Acts asked for by other modules, taken by [`pad_frame`] (play.rs applies what it returns).
static INJECTED: Mutex<Vec<Act>> = Mutex::new(Vec::new());

pub fn inject(a: Act) {
    if let Ok(mut q) = INJECTED.lock() {
        q.push(a);
    }
}

// ---- pause menu (Esc) -----------------------------------------------------------

const MENU: [&str; crate::ui::menu_pause::ROWS.len()] =["Resume", "Job list", "Options", "Title Screen", "Quit"];

/// A key press. Esc opens the pause menu (stock: Esc is the menu); while it is up the keys are
/// the menu's: Up/Down or W/S move, Enter or Space takes the row, Esc resumes. Otherwise the
/// key's [`act`].
pub fn key(code: KeyCode) -> Option<Act> {
    let mut s = state();
    if !s.paused {
        if code == KeyCode::Escape {
            // desktop-jobs-complete.md R12: in the world, Escape opens the desktop (the pause menu is not the world's Escape).
            if crate::career_hook::open_desktop() {
                return None;
            }
            set_paused(&mut s, true);
            return None;
        }
        drop(s);
        return act(code);
    }
    match code {
        KeyCode::Escape => set_paused(&mut s, false),
        KeyCode::ArrowUp | KeyCode::KeyW => s.menu_row = (s.menu_row + MENU.len() - 1) % MENU.len(),
        KeyCode::ArrowDown | KeyCode::KeyS => s.menu_row = (s.menu_row + 1) % MENU.len(),
        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => return take_row(&mut s),
        KeyCode::F10 | KeyCode::F12 => return Some(Act::Shot),
        _ => {}
    }
    None
}

use crate::ui::menu_pause::Row;

fn take_row(s: &mut State) -> Option<Act> {
    let row = s.menu_row;
    let act = row_act(row);
    // Rows with no screen yet leave the menu up; every other row closes it.
    if !matches!(crate::ui::menu_pause::ROWS.get(row).map(|r| r.2), Some(Row::Options | Row::TitleScreen)) {
        set_paused(s, false);
    }
    act
}

/// The action of a pause row, from `ui::menu_pause::ROWS`: the table the stock popup draws.
fn row_act(row: usize) -> Option<Act> {
    match crate::ui::menu_pause::ROWS.get(row)?.2 {
        Row::Resume => None,
        Row::JobList => Some(Act::JobList),
        Row::Quit => Some(Act::Quit),
        Row::Options | Row::TitleScreen => {
            println!("controls: that menu screen is not built yet");
            None
        }
    }
}

fn set_paused(s: &mut State, on: bool) {
    if on == s.paused {
        return;
    }
    s.paused = on;
    s.menu_row = 0;
    match (on, s.paused_since.take()) {
        (true, _) => s.paused_since = Some(std::time::Instant::now()),
        (false, Some(t)) => s.paused_s += t.elapsed().as_secs_f64(),
        (false, None) => {}
    }
    println!("controls: {}", if on { "paused" } else { "resumed" });
}

/// The mouse over the pause menu (`ui/menu_pause.rs` finds the row): the pointer in window pixels, and a left press waiting to be taken.
pub fn pointer_event(e: &winit::event::WindowEvent) {
    use winit::event::{ElementState, MouseButton, WindowEvent};
    let mut s = state();
    match e {
        WindowEvent::CursorMoved { position, .. } => s.cursor = [position.x as f32, position.y as f32],
        WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } if s.paused => s.click = true,
        _ => {}
    }
}

/// One frame of the pause menu with the mouse: `row_at` gives the row under the pointer. A hover moves the highlight, a click takes the row.
pub fn pause_mouse(row_at: impl Fn([f32; 2]) -> Option<usize>) -> Option<Act> {
    let mut s = state();
    if !s.paused {
        s.click = false;
        return None;
    }
    let hit = row_at(s.cursor);
    if let Some(r) = hit && s.cursor != s.cursor_seen {
        s.menu_row = r;
    }
    s.cursor_seen = s.cursor;
    if std::mem::take(&mut s.click) && let Some(r) = hit {
        s.menu_row = r;
        return take_row(&mut s);
    }
    None
}

/// The highlighted row of the pause menu.
/// The stock pause menu is drawn by `ui/menu_pause.rs`: [`draw`] then leaves the old list out.
pub fn stock_pause(on: bool) {
    state().stock = on;
}

pub fn pause_row() -> usize {
    state().menu_row
}

/// The pause menu is up: the frame loop stops the clock (and with it the simulation).
pub fn paused() -> bool {
    state().paused
}

/// Draws the pause menu into the dashboard's overlay (after `Hud::frame`). Faces: 1 medium, 2 big.
pub fn draw(o: &mut wts_render::overlay::Overlay, window: (u32, u32)) {
    let (paused, row) = {
        let s = state();
        (s.paused, s.menu_row)
    };
    let (w, h) = (window.0 as f32, window.1 as f32);
    if let (Some(v), true) = (crate::cruise::set_speed(), h >= 1.0) {
        // The speed cruise control holds, above the speed dial (both units: the dashboard's unit is not known here).
        let px = |v: f32| (v * h / 900.0).round();
        // A fixed buffer: this draws every frame while cruise control is on.
        let mut text: wts_render::overlay::TextBuf<40> = wts_render::overlay::TextBuf::new();
        let _ = std::fmt::Write::write_fmt(&mut text, format_args!("Cruise {:.0} mph ({:.0} km/h)", v * 2.236_936, v * 3.6));
        let text = text.as_str();
        let (x, y, tw) = (px(14.0), h - px(232.0), o.text_width(1, text));
        o.rect(x, y, tw + px(16.0), o.line_height(1) + px(8.0), [8, 10, 14, 200]);
        o.text(1, x + px(8.0), y + px(4.0), [120, 220, 120, 255], text);
    }
    if !paused || w < 1.0 || h < 1.0 || state().stock {
        return;
    }
    let px = |v: f32| (v * h / 900.0).round();
    let (medium, big) = (o.line_height(1), o.line_height(2));
    let row_h = medium + px(14.0);
    let (pw, ph) = (px(320.0), big + px(36.0) + row_h * MENU.len() as f32 + px(30.0));
    let (x, y) = (((w - pw) * 0.5).round(), ((h - ph) * 0.5).round());
    o.rect(0.0, 0.0, w, h, [0, 0, 0, 160]);
    o.rect(x, y, pw, ph, [8, 10, 14, 235]);
    o.rect(x, y, pw, px(5.0), [240, 170, 40, 255]);
    o.text(2, x + px(20.0), y + px(16.0), [240, 242, 245, 255], "Paused");
    for (i, name) in MENU.iter().enumerate() {
        let ry = y + big + px(36.0) + row_h * i as f32;
        if i == row {
            o.rect(x + px(12.0), ry, pw - px(24.0), row_h - px(2.0), [240, 170, 40, 255]);
        }
        o.text(1, x + px(22.0), ry + px(6.0), if i == row { [8, 10, 14, 255] } else { [240, 242, 245, 255] }, name);
    }
}

// ---- looking around in the cab ------------------------------------------------

// Mouse degrees per count, the stick rate and the head limits come from the truck's interior camera unit (interior_cam.rs).
use crate::fly::play::interior_cam;
const STICK_DEG_S: f64 = interior_cam::STICK_DEG_S;

/// Clamps a head turn to the interior camera's limits: the view edge, not its center, stops at the unit's numbers.
fn clamp_look(yaw: f64, pitch: f64) -> (f64, f64) {
    let (y0, y1, p0, p1) = interior_cam::limits();
    (yaw.clamp(y0, y1), pitch.clamp(p0, p1))
}

/// A press shorter than this is a short press, seconds. Stock's own limit is not public.
const LONG_PRESS: f32 = 0.4;
/// Stock dead zone of the look stick.
const LOOK_DEAD: f32 = 0.16;

#[derive(Clone, Copy, Default)]
struct Button {
    down: bool,
    held: f32,
    fired: bool,
}

/// The gamepad buttons with press-length rules, in the order of [`PAD_BUTTONS`].
const PAD_BUTTONS: [(&str, Option<Act>, Option<Act>); 11] = [
    // (gilrs name, short press, long press): stock XInput layout.
    ("DPadUp", Some(Act::ViewNext), Some(Act::View(1))),
    ("DPadDown", Some(Act::Wipers), Some(Act::ParkingBrake)),
    ("DPadLeft", Some(Act::Signal(0)), Some(Act::Hitch)),
    ("West", Some(Act::Lights), Some(Act::Signal(3))),
    ("North", Some(Act::Hud(KeyCode::F5)), None),
    ("Select", Some(Act::Hud(KeyCode::KeyM)), Some(Act::Signal(2))),
    ("Start", Some(Act::Menu), None),
    ("South", Some(Act::Activate), None),
    ("DPadRight", Some(Act::Signal(1)), None),
    ("East", None, Some(Act::Cruise)),
    // The horn: held, not a press (see `pad_frame`).
    ("LeftThumb", None, None),
];

struct State {
    /// Mouse look is taken (in the cab, window active).
    looking: bool,
    yaw: f64,
    pitch: f64,
    buttons: [Button; PAD_BUTTONS.len()],
    /// Latest raw values: each button of [`PAD_BUTTONS`], then LB, right stick X and Y.
    raw: [f32; PAD_BUTTONS.len() + 3],
    stick_up: bool,
    stick_down: bool,
    gears: (bool, bool),
    script: Vec<(f64, KeyCode, bool)>,
    script_next: usize,
    watch: [bool; 13],
    paused: bool,
    menu_row: usize,
    paused_since: Option<std::time::Instant>,
    /// Seconds spent paused so far: the scripted keys keep their own time through a pause.
    paused_s: f64,
    /// The pause state the check last printed.
    pause_seen: bool,
    cursor: [f32; 2],
    cursor_seen: [f32; 2],
    click: bool,
    stock: bool,
}

const LB: usize = PAD_BUTTONS.len();
const RX: usize = LB + 1;
const RY: usize = LB + 2;

static STATE: Mutex<State> = Mutex::new(State {
    looking: false,
    yaw: 0.0,
    pitch: 0.0,
    buttons: [Button { down: false, held: 0.0, fired: false }; PAD_BUTTONS.len()],
    raw: [0.0; PAD_BUTTONS.len() + 3],
    stick_up: false,
    stick_down: false,
    gears: (false, false),
    script: Vec::new(),
    script_next: 0,
    watch: [false; 13],
    paused: false,
    menu_row: 0,
    paused_since: None,
    paused_s: 0.0,
    pause_seen: false,
    cursor: [0.0; 2],
    cursor_seen: [0.0; 2],
    click: false,
    stock: false,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Raw mouse motion: turns the head while [`set_looking`] is on.
pub fn device_event(event: &DeviceEvent) {
    if let DeviceEvent::MouseMotion { delta } = event {
        let mut s = state();
        if s.looking {
            let deg = interior_cam::mouse_deg();
            s.yaw = clamp_look(s.yaw + delta.0 * deg, 0.0).0;
            s.pitch = clamp_look(0.0, s.pitch - delta.1 * deg).1;
        }
    }
}

/// Whether the mouse and the right stick turn the head: in the cab, with the window active.
/// Leaving the cab puts the head back to straight ahead.
pub fn set_looking(on: bool) {
    let mut s = state();
    if s.looking && !on {
        (s.yaw, s.pitch) = (0.0, 0.0);
    }
    s.looking = on;
}

/// The right stick past its dead zone (x right, y up), each -1 to 1, zero while LB holds it for shifting. Not gated
/// by [`set_looking`]: the chase camera reads it too.
pub fn look_stick() -> (f64, f64) {
    let s = state();
    if s.raw[LB] > 0.5 {
        return (0.0, 0.0);
    }
    let dead = |v: f32| if v.abs() < LOOK_DEAD { 0.0 } else { f64::from((v.abs() - LOOK_DEAD) / (1.0 - LOOK_DEAD) * v.signum()) };
    (dead(s.raw[RX]), dead(s.raw[RY]))
}

/// Where the head is turned, degrees: yaw to the right, pitch up.
pub fn look() -> (f64, f64) {
    let s = state();
    (s.yaw, s.pitch)
}

// ---- gamepad buttons ----------------------------------------------------------

/// Passes a device's sources on to the mapper and keeps the gamepad's buttons for
/// [`pad_frame`].
pub struct Tee<'a, D: AxisDevice>(pub &'a mut D);

impl<D: AxisDevice> AxisDevice for Tee<'_, D> {
    fn poll(&mut self, sink: &mut dyn FnMut(SourceKind, &str, f32)) {
        let mut s = state();
        self.0.poll(&mut |kind, name, value| {
            if kind == SourceKind::Pad {
                pad_source(&mut s, name, value);
            }
            sink(kind, name, value);
        });
    }
}

fn pad_source(s: &mut State, name: &str, value: f32) {
    let slot = match name {
        "LeftTrigger" => Some(LB),
        "RightStickX" => Some(RX),
        "RightStickY" => Some(RY),
        _ => PAD_BUTTONS.iter().position(|b| b.0 == name),
    };
    if let Some(i) = slot {
        s.raw[i] = value;
    }
}

/// One frame of the gamepad's buttons: the actions due now. A short press acts on release, a
/// long press once the button has been down for [`LONG_PRESS`]. With LB held, the right stick
/// shifts (up: range up, down: range down); without it the stick turns the head.
pub fn pad_frame(dt: f32) -> [Option<Act>; PAD_BUTTONS.len()] {
    let mut out = [None; PAD_BUTTONS.len()];
    let mut s = state();
    let s = &mut *s;
    crate::truck_lights::horn(1, !s.paused && s.raw[PAD_BUTTONS.len() - 1] > 0.5);
    for (i, (_, short, long)) in PAD_BUTTONS.iter().enumerate() {
        let down = s.raw[i] > 0.5;
        let b = &mut s.buttons[i];
        if down {
            b.held = if b.down { b.held + dt } else { 0.0 };
            if b.held >= LONG_PRESS && !b.fired && long.is_some() {
                b.fired = true;
                out[i] = *long;
            }
        } else if b.down {
            if !b.fired {
                out[i] = *short;
            }
            b.fired = false;
        }
        b.down = down;
    }
    let (x, y) = (s.raw[RX], s.raw[RY]);
    if s.raw[LB] > 0.5 {
        let (up, down) = (y > 0.5, y < -0.5);
        s.gears = (s.gears.0 | (up && !s.stick_up), s.gears.1 | (down && !s.stick_down));
        (s.stick_up, s.stick_down) = (up, down);
    } else {
        (s.stick_up, s.stick_down) = (false, false);
        if s.looking {
            let dead = |v: f32| if v.abs() < LOOK_DEAD { 0.0 } else { f64::from((v.abs() - LOOK_DEAD) / (1.0 - LOOK_DEAD) * v.signum()) };
            s.yaw = clamp_look(s.yaw + dead(x) * STICK_DEG_S * f64::from(dt), 0.0).0;
            s.pitch = clamp_look(0.0, s.pitch + dead(y) * STICK_DEG_S * f64::from(dt)).1;
        }
    }
    // Acts other code asks for (the take puts the player in the cab: interior view), handed out in free slots.
    if let Ok(mut q) = INJECTED.lock() {
        for slot in out.iter_mut().filter(|a| a.is_none()) {
            if q.is_empty() {
                break;
            }
            *slot = Some(q.remove(0));
        }
    }
    // The pause menu takes the gamepad while it is up: Start opens and closes it, the d-pad moves, A takes the row.
    for a in out.iter_mut() {
        *a = match *a {
            Some(Act::Menu) => {
                let on = !s.paused;
                set_paused(s, on);
                None
            }
            Some(Act::Activate) => {
                if s.paused {
                    take_row(s)
                } else {
                    None
                }
            }
            Some(Act::ViewNext) if s.paused => {
                s.menu_row = (s.menu_row + MENU.len() - 1) % MENU.len();
                None
            }
            Some(Act::Wipers) if s.paused => {
                s.menu_row = (s.menu_row + 1) % MENU.len();
                None
            }
            Some(_) if s.paused => None,
            a => a,
        };
    }
    out
}

/// Adds the gamepad's shifts (LB with the right stick) to this tick's controls.
pub fn pad_gears(c: &mut Controls) {
    let mut s = state();
    c.gear_up |= s.gears.0;
    c.gear_down |= s.gears.1;
    s.gears = (false, false);
}

// ---- scripted key presses (a check, not play) ----------------------------------

const KEYS: [(&str, KeyCode); 58] = [
    ("F11", KeyCode::F11),
    ("KeyE", KeyCode::KeyE),
    ("KeyB", KeyCode::KeyB),
    ("Semicolon", KeyCode::Semicolon),
    ("Quote", KeyCode::Quote),
    ("Minus", KeyCode::Minus),
    ("Digit0", KeyCode::Digit0),
    ("Escape", KeyCode::Escape),
    ("Enter", KeyCode::Enter),
    ("KeyW", KeyCode::KeyW),
    ("KeyS", KeyCode::KeyS),
    ("KeyA", KeyCode::KeyA),
    ("KeyD", KeyCode::KeyD),
    ("ArrowUp", KeyCode::ArrowUp),
    ("ArrowDown", KeyCode::ArrowDown),
    ("ArrowLeft", KeyCode::ArrowLeft),
    ("ArrowRight", KeyCode::ArrowRight),
    ("ShiftLeft", KeyCode::ShiftLeft),
    ("ShiftRight", KeyCode::ShiftRight),
    ("ControlLeft", KeyCode::ControlLeft),
    ("ControlRight", KeyCode::ControlRight),
    ("Space", KeyCode::Space),
    ("KeyT", KeyCode::KeyT),
    ("KeyL", KeyCode::KeyL),
    ("BracketLeft", KeyCode::BracketLeft),
    ("BracketRight", KeyCode::BracketRight),
    ("KeyF", KeyCode::KeyF),
    ("KeyK", KeyCode::KeyK),
    ("KeyJ", KeyCode::KeyJ),
    ("KeyC", KeyCode::KeyC),
    ("KeyH", KeyCode::KeyH),
    ("KeyN", KeyCode::KeyN),
    ("KeyP", KeyCode::KeyP),
    ("KeyM", KeyCode::KeyM),
    ("Digit1", KeyCode::Digit1),
    ("Digit2", KeyCode::Digit2),
    ("Digit3", KeyCode::Digit3),
    ("Digit4", KeyCode::Digit4),
    ("Digit5", KeyCode::Digit5),
    ("Digit6", KeyCode::Digit6),
    ("Digit7", KeyCode::Digit7),
    ("Digit8", KeyCode::Digit8),
    ("Digit9", KeyCode::Digit9),
    ("F1", KeyCode::F1),
    ("F3", KeyCode::F3),
    ("F4", KeyCode::F4),
    ("F5", KeyCode::F5),
    ("F6", KeyCode::F6),
    ("F7", KeyCode::F7),
    ("F8", KeyCode::F8),
    ("F9", KeyCode::F9),
    ("F10", KeyCode::F10),
    ("F12", KeyCode::F12),
    ("Comma", KeyCode::Comma),
    ("Period", KeyCode::Period),
    ("Slash", KeyCode::Slash),
    ("PageUp", KeyCode::PageUp),
    ("PageDown", KeyCode::PageDown),
];

/// Reads `OTS_KEYS`: `seconds:Key[:held seconds]`, separated by commas, for example
/// `2:KeyW:3,6:KeyT`. A key is held 0.15 s unless told. Call once before the first frame.
pub fn script_start() {
    let Ok(text) = std::env::var("OTS_KEYS") else { return };
    let mut list = Vec::new();
    for item in text.split(',').map(str::trim).filter(|i| !i.is_empty()) {
        let mut parts = item.split(':');
        let at = parts.next().and_then(|t| t.parse::<f64>().ok());
        let key = parts.next().and_then(|n| KEYS.iter().find(|k| k.0 == n)).map(|k| k.1);
        let held = parts.next().map_or(Some(0.15), |h| h.parse::<f64>().ok());
        match (at, key, held) {
            (Some(at), Some(key), Some(held)) => {
                list.push((at, key, true));
                list.push((at + held, key, false));
            }
            _ => eprintln!("OTS_KEYS: cannot read \"{item}\" (seconds:Key[:held seconds])"),
        }
    }
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("controls check: {} scripted key presses", list.len() / 2);
    let mut s = state();
    s.script = list;
    s.script_next = 0;
}

/// The next scripted key event due at `time_s` (key, pressed), one per call until none is left.
pub fn script_due(time_s: f64) -> Option<(KeyCode, bool)> {
    let mut s = state();
    let (at, key, pressed) = *s.script.get(s.script_next)?;
    // The script keeps time through a pause, when the run's clock stands.
    let time_s = time_s + s.paused_s + s.paused_since.map_or(0.0, |t| t.elapsed().as_secs_f64());
    if at > time_s {
        return None;
    }
    s.script_next += 1;
    if pressed {
        println!("controls check: {time_s:6.2} s key {key:?} -> {}", if key == KeyCode::Escape || s.paused { "pause menu".to_string() } else { act(key).map_or("driving input".to_string(), |a| format!("{a:?}")) });
    }
    Some((key, pressed))
}

/// During a scripted key run, prints each change of what the keys drive, so the run's output
/// shows every binding doing its work. `state_now` is: lights, in the cab, trailer coupled.
pub fn observe(time_s: f64, c: &Controls, gear: i32, state_now: [bool; 3]) {
    let mut s = state();
    if s.script.is_empty() {
        return;
    }
    if s.paused != s.pause_seen {
        s.pause_seen = s.paused;
        println!("controls check: run clock {time_s:.3} s, {}", if s.paused { "paused" } else { "resumed" });
    }
    const NAMES: [&str; 13] = ["throttle", "brake", "steer left", "steer right", "parking brake", "lights", "cab camera", "trailer coupled", "left signal", "right signal", "hazards", "high beam", "horn"];
    let l = crate::truck_lights::last();
    use wts_audio::truck_sound::TurnSignal as Turn;
    let now = [c.throttle > 0.5, c.brake > 0.5, c.steer < -0.5, c.steer > 0.5, c.parking_brake, state_now[0], state_now[1], state_now[2], l.signal == Turn::Left, l.signal == Turn::Right, l.hazard, l.high_beam, l.horn];
    for i in 0..now.len() {
        if now[i] != s.watch[i] {
            println!("controls check: {time_s:6.2} s {} {}", NAMES[i], if now[i] { "on" } else { "off" });
        }
    }
    s.watch = now;
    if c.gear_up || c.gear_down {
        println!("controls check: {time_s:6.2} s range {} asked (gear now {gear})", if c.gear_up { "up" } else { "down" });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pause_row_maps_to_its_own_action() {
        let want = [None, Some(Act::JobList), None, None, Some(Act::Quit)];
        assert_eq!(crate::ui::menu_pause::ROWS.len(), want.len());
        for (i, w) in want.iter().enumerate() {
            assert_eq!(row_act(i), *w, "row {i}");
        }
    }

    struct Fake(Vec<(&'static str, f32)>);

    impl AxisDevice for Fake {
        fn poll(&mut self, sink: &mut dyn FnMut(SourceKind, &str, f32)) {
            for (n, v) in &self.0 {
                sink(SourceKind::Pad, n, *v);
            }
        }
    }

    fn feed(values: &[(&'static str, f32)]) {
        Tee(&mut Fake(values.to_vec())).poll(&mut |_, _, _| {});
    }

    /// One test, because the state is shared.
    #[test]
    fn pad_presses_keys_and_look() {
        // Short press of d-pad down: wipers, on release.
        feed(&[("DPadDown", 1.0)]);
        assert_eq!(pad_frame(0.1), [None; PAD_BUTTONS.len()]);
        feed(&[("DPadDown", 0.0)]);
        assert_eq!(pad_frame(0.1)[1], Some(Act::Wipers));
        // Long press: parking brake once, nothing on release.
        feed(&[("DPadDown", 1.0)]);
        let mut seen = Vec::new();
        for _ in 0..8 {
            seen.extend(pad_frame(0.1).into_iter().flatten());
        }
        feed(&[("DPadDown", 0.0)]);
        seen.extend(pad_frame(0.1).into_iter().flatten());
        assert_eq!(seen, vec![Act::ParkingBrake]);
        // A button with no long press still acts when held long, on release.
        feed(&[("North", 1.0)]);
        for _ in 0..8 {
            assert_eq!(pad_frame(0.1), [None; PAD_BUTTONS.len()]);
        }
        feed(&[("North", 0.0)]);
        assert_eq!(pad_frame(0.1)[4], Some(Act::Hud(KeyCode::F5)));
        // LB with the right stick shifts once per push.
        feed(&[("LeftTrigger", 1.0), ("RightStickY", 1.0)]);
        pad_frame(0.1);
        pad_frame(0.1);
        let mut c = Controls::default();
        pad_gears(&mut c);
        assert!(c.gear_up && !c.gear_down);
        let mut c = Controls::default();
        pad_gears(&mut c);
        assert!(!c.gear_up);
        // Without LB the stick turns the head, only in the cab.
        feed(&[("LeftTrigger", 0.0), ("RightStickY", 0.0), ("RightStickX", 1.0)]);
        pad_frame(0.5);
        assert_eq!(look(), (0.0, 0.0));
        set_looking(true);
        pad_frame(0.5);
        assert!((look().0 - 28.647_889_75).abs() < 1e-6, "{:?}", look()); // 1 rad/s for half a second
        device_event(&DeviceEvent::MouseMotion { delta: (100.0, -50.0) });
        assert!((look().0 - (28.647_889_75 + 9.9)).abs() < 1e-6 && (look().1 - 4.95).abs() < 1e-6, "{:?}", look()); // 0.3 x 0.33 degrees a count
        set_looking(false);
        assert_eq!(look(), (0.0, 0.0));
        // Stock keys.
        assert_eq!(act(KeyCode::KeyT), Some(Act::Hitch));
        assert_eq!(act(KeyCode::KeyP), Some(Act::Wipers));
        assert_eq!(act(KeyCode::KeyK), Some(Act::Signal(3)));
        assert!(wts_input::Bindings::parse(BINDINGS).is_ok());
    }
}

/// A key went down or up (every key, before the menus): H sounds the horn and N the air horn while held (stock: keyboard.h and keyboard.n in default_input_setup.sii).
pub fn held(code: KeyCode, down: bool) {
    if code == KeyCode::KeyB {
        crate::brakes::engine_brake(down && !paused());
    }
    if code == KeyCode::KeyN {
        crate::truck_lights::air_horn(down && !paused());
    }
    if code == KeyCode::KeyH {
        crate::truck_lights::horn(0, down && !paused());
    }
}

static MUTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The mute key was pressed since the last call (the frame loop flips the sound's mute).
pub fn take_mute() -> bool {
    MUTE.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// F11: ask for the sound's mute to flip.
pub fn request_mute() {
    MUTE.store(true, std::sync::atomic::Ordering::Relaxed);
}
