//! Driving input.
//!
//! - [`Controls`]: what the truck simulation reads each fixed tick.
//! - [`Frame`] / [`InputLog`] / [`InputPlayer`]: the input log. A frame is the
//!   quantized form of `Controls` (5 bytes). The simulation is only ever fed
//!   values that went through a frame ([`Controls::snapped`], which
//!   [`InputLog::push`] returns), so a replay of the log feeds bit-identical
//!   inputs.
//! - [`Bindings`] / [`InputMapper`]: a plain-text bindings file that maps
//!   named sources (`key:KeyW`, `pad:RightTrigger2`, `dev:wheel.steer`) to
//!   actions, with dead zones and keyboard ramps.
//! - With the `devices` feature (default): `winit` key events and `gilrs`
//!   gamepads feed the mapper ([`devices`]).
//! - [`shaping`]: dead zone, sensitivity, non-linearity, inversion, pedal
//!   calibration and rotation range as plain functions.
//! - [`wheel`]: steering wheels, pedal sets and shifters behind a worker
//!   thread ([`wheel::WheelRig`]), a simulated wheel and the axis log. With
//!   the `wheel` feature (default) on Windows the devices come from
//!   Windows.Gaming.Input. They feed the mapper through [`AxisDevice`] with
//!   `dev:` sources.
//! - [`ffb`]: device-independent force feedback effects, gains and the
//!   fixed-rate scheduler with its fade to zero.
//! - [`slot`]: the lock-free latest-value slot the worker and the frame
//!   loop talk through.
//!
//! `docs/input.md` maps the stock game's input options onto these.
//!
//! The crate without default features has no dependencies besides `anyhow`,
//! so the simulation can use the log types without pulling in a window
//! library.

use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

#[cfg(feature = "devices")]
pub mod devices;
pub mod ffb;
pub mod ffb_torque;
pub mod shaping;
pub mod slot;
pub mod steer_cmd;
#[cfg(all(windows, feature = "wheel"))]
mod wgi;
pub mod wheel;

/// One tick of driver input. `steer` is -1 (full left) to 1 (full right),
/// pedals are 0 to 1. The three buttons are true for the one tick they were
/// pressed on; `parking_brake` is a held state.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Controls {
    pub throttle: f32,
    pub brake: f32,
    pub steer: f32,
    pub gear_up: bool,
    pub gear_down: bool,
    pub camera_next: bool,
    pub parking_brake: bool,
    /// Clutch axis 0..1 (driving-controls-complete 8.4a `a`); 0 when no clutch control exists. Not in the log frame.
    pub clutch: f32,
}

impl Controls {
    /// The same input after a round trip through a log frame.
    pub fn snapped(self) -> Controls {
        Frame::from(self).controls()
    }
}

/// A log record: `Controls` quantized (steer to 1/32767, pedals to 1/255).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Frame {
    pub steer: i16,
    pub throttle: u8,
    pub brake: u8,
    /// Bit 0 gear up, 1 gear down, 2 camera, 3 parking brake.
    pub buttons: u8,
}

impl From<Controls> for Frame {
    fn from(c: Controls) -> Frame {
        let pedal = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Frame {
            steer: (c.steer.clamp(-1.0, 1.0) * 32767.0).round() as i16,
            throttle: pedal(c.throttle),
            brake: pedal(c.brake),
            buttons: u8::from(c.gear_up) | u8::from(c.gear_down) << 1 | u8::from(c.camera_next) << 2 | u8::from(c.parking_brake) << 3,
        }
    }
}

impl Frame {
    pub fn controls(self) -> Controls {
        Controls {
            throttle: f32::from(self.throttle) / 255.0,
            brake: f32::from(self.brake) / 255.0,
            steer: f32::from(self.steer) / 32767.0,
            gear_up: self.buttons & 1 != 0,
            gear_down: self.buttons & 2 != 0,
            camera_next: self.buttons & 4 != 0,
            parking_brake: self.buttons & 8 != 0,
            clutch: 0.0,
        }
    }
}

const LOG_MAGIC: [u8; 4] = *b"WTIL";
const LOG_VERSION: u32 = 1;

/// The recorded input of a run: one frame per simulation tick, from tick 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputLog {
    pub tick_hz: u32,
    pub frames: Vec<Frame>,
}

impl InputLog {
    pub fn new(tick_hz: u32) -> Self {
        InputLog { tick_hz, frames: Vec::new() }
    }

    /// Records one tick and returns the input the simulation must use for it.
    pub fn push(&mut self, c: Controls) -> Controls {
        let f = Frame::from(c);
        self.frames.push(f);
        f.controls()
    }

    /// File layout: `WTIL`, version, tick rate, frame count (u64), then
    /// 5 bytes a frame (steer i16, throttle, brake, buttons), little endian.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(20 + self.frames.len() * 5);
        b.extend_from_slice(&LOG_MAGIC);
        b.extend_from_slice(&LOG_VERSION.to_le_bytes());
        b.extend_from_slice(&self.tick_hz.to_le_bytes());
        b.extend_from_slice(&(self.frames.len() as u64).to_le_bytes());
        for f in &self.frames {
            b.extend_from_slice(&f.steer.to_le_bytes());
            b.extend_from_slice(&[f.throttle, f.brake, f.buttons]);
        }
        b
    }

    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        ensure!(b.len() >= 20 && b[0..4] == LOG_MAGIC, "not an input log");
        let u32_at = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        ensure!(u32_at(4) == LOG_VERSION, "input log version {}", u32_at(4));
        let n = u64::from_le_bytes(b[12..20].try_into()?);
        let body = u64::try_from(b.len() - 20)?;
        ensure!(n.checked_mul(5) == Some(body), "input log cut short");
        let frames = b[20..].chunks_exact(5).map(|r| Frame { steer: i16::from_le_bytes([r[0], r[1]]), throttle: r[2], brake: r[3], buttons: r[4] }).collect();
        Ok(InputLog { tick_hz: u32_at(8), frames })
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        std::fs::write(path, self.to_bytes()).with_context(|| path.display().to_string())
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::from_bytes(&std::fs::read(path).with_context(|| path.display().to_string())?)
    }
}

/// Plays a log back, one frame per tick.
#[derive(Debug, Clone)]
pub struct InputPlayer<'a> {
    log: &'a InputLog,
    at: usize,
}

impl<'a> InputPlayer<'a> {
    pub fn new(log: &'a InputLog) -> Self {
        InputPlayer { log, at: 0 }
    }
}

impl Iterator for InputPlayer<'_> {
    type Item = Controls;
    fn next(&mut self) -> Option<Controls> {
        let f = self.log.frames.get(self.at)?;
        self.at += 1;
        Some(f.controls())
    }
}

/// What a binding drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Analog pedal, or a key held.
    Throttle,
    Brake,
    /// Analog axis, -1 left to 1 right.
    Steer,
    /// Keys.
    SteerLeft,
    SteerRight,
    GearUp,
    GearDown,
    CameraNext,
    /// Toggles on press.
    ParkingBrake,
    /// Combined pedals: one axis, throttle above the centre, brake below.
    Pedals,
    /// Analog clutch pedal. Reported in [`Extras`], not in [`Controls`].
    Clutch,
    /// An H-shifter slot: -1 reverse, 1 and up. Reported in [`Extras`].
    Gear(i8),
}

impl Action {
    fn parse(s: &str) -> Option<Action> {
        Some(match s {
            "throttle" => Action::Throttle,
            "brake" => Action::Brake,
            "steer" => Action::Steer,
            "steer_left" => Action::SteerLeft,
            "steer_right" => Action::SteerRight,
            "gear_up" => Action::GearUp,
            "gear_down" => Action::GearDown,
            "camera_next" => Action::CameraNext,
            "parking_brake" => Action::ParkingBrake,
            "pedals" => Action::Pedals,
            "clutch" => Action::Clutch,
            "gear_r" => Action::Gear(-1),
            _ => match s.strip_prefix("gear_").and_then(|n| n.parse::<i8>().ok()) {
                Some(n @ 1..=18) => Action::Gear(n),
                _ => return None,
            },
        })
    }
}

/// Where a source's value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// Keyboard key by its `winit` `KeyCode` name (`KeyW`, `ArrowLeft`, `Space`).
    Key,
    /// Gamepad button or axis by its `gilrs` name (`South`, `RightTrigger2`, `LeftStickX`).
    Pad,
    /// Any other device ([`AxisDevice`]), by the name the device gives.
    Dev,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    pub action: Action,
    pub kind: SourceKind,
    pub source: String,
    /// Steering: left and right swapped. Pedals and buttons: released and
    /// pressed swapped.
    pub invert: bool,
    /// The source reports 0 to 1 and 0.5 is its centre (a raw axis used for
    /// steering or combined pedals).
    pub centered: bool,
}

/// Shaping of `dev:` steering and pedals (wheels). Gamepad axes keep
/// `deadzone.steer` and `deadzone.pedal`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelSettings {
    /// Dead zone, non-linearity and sensitivity of the steering axis.
    pub shape: shaping::AxisShape,
    /// Degrees lock to lock that should be full lock; 0 uses the whole
    /// rotation of the device.
    pub rotation: f32,
    /// Degrees lock to lock the device turns; 0 asks the device.
    pub device_rotation: f32,
    /// Dead zone of the pedals, after calibration.
    pub pedal_deadzone: f32,
    /// Raw value with the pedal released, then fully pressed.
    pub throttle_range: (f32, f32),
    pub brake_range: (f32, f32),
    pub clutch_range: (f32, f32),
}

impl Default for WheelSettings {
    fn default() -> Self {
        WheelSettings { shape: shaping::AxisShape::default(), rotation: 0.0, device_rotation: 0.0, pedal_deadzone: 0.0, throttle_range: (0.0, 1.0), brake_range: (0.0, 1.0), clutch_range: (0.0, 1.0) }
    }
}

/// What a wheel adds to [`Controls`]. `Controls` and the input log keep
/// their layout; the truck side reads these next to them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Extras {
    /// Clutch pedal, 0 released to 1 pressed.
    pub clutch: f32,
    /// H-shifter slot: `None` with no H-shifter connected, otherwise -1
    /// reverse, 0 neutral, 1 and up.
    pub h_gear: Option<i8>,
}

/// The parsed bindings file.
#[derive(Debug, Clone, PartialEq)]
pub struct Bindings {
    pub bindings: Vec<Binding>,
    /// Dead zone of steering axes, as a fraction of full travel.
    pub deadzone_steer: f32,
    /// Dead zone of analog pedals and triggers.
    pub deadzone_pedal: f32,
    /// Keyboard steering: full lock per second while a key is held.
    pub key_steer_rate: f32,
    /// Keyboard steering: return to centre per second with no key held.
    pub key_steer_return: f32,
    /// Keyboard pedals: full travel per second.
    pub key_pedal_rate: f32,
    /// Wheel and pedal shaping (`wheel.*`, `throttle.range` and so on).
    pub wheel: WheelSettings,
    /// Force feedback gains (`ffb.*`).
    pub ffb: ffb::FfbGains,
}

/// The bindings used when the player has no file yet.
pub const DEFAULT_BINDINGS: &str = "\
# Open Truck Sim bindings. One per line: action = source [invert]
# Sources: key:<winit KeyCode name>  pad:<gilrs button or axis name>  dev:<device source>
# Actions: throttle brake steer steer_left steer_right gear_up gear_down camera_next parking_brake
throttle = key:KeyW
throttle = key:ArrowUp
brake = key:KeyS
brake = key:ArrowDown
steer_left = key:KeyA
steer_left = key:ArrowLeft
steer_right = key:KeyD
steer_right = key:ArrowRight
gear_up = key:KeyE
gear_down = key:KeyQ
camera_next = key:KeyC
parking_brake = key:Space

throttle = pad:RightTrigger2
brake = pad:LeftTrigger2
steer = pad:LeftStickX
gear_up = pad:RightTrigger
gear_down = pad:LeftTrigger
camera_next = pad:North
parking_brake = pad:South

deadzone.steer = 0.08
deadzone.pedal = 0.05
keyboard.steer_rate = 1.2
keyboard.steer_return = 2.5
keyboard.pedal_rate = 3.0
";

impl Default for Bindings {
    fn default() -> Self {
        Bindings::parse(DEFAULT_BINDINGS).expect("the built-in bindings parse")
    }
}

impl Bindings {
    /// Parses the text form (see [`DEFAULT_BINDINGS`]). `#` starts a comment.
    pub fn parse(text: &str) -> Result<Self> {
        let mut b = Bindings { bindings: Vec::new(), deadzone_steer: 0.08, deadzone_pedal: 0.05, key_steer_rate: 1.2, key_steer_return: 2.5, key_pedal_rate: 3.0, wheel: WheelSettings::default(), ffb: ffb::FfbGains::default() };
        for (n, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (key, value) = line.split_once('=').with_context(|| format!("bindings line {}: no '='", n + 1))?;
            let (key, value) = (key.trim(), value.trim());
            let number = || value.parse::<f32>().with_context(|| format!("bindings line {}: '{value}' is not a number", n + 1));
            match key {
                "deadzone.steer" => b.deadzone_steer = number()?.clamp(0.0, 0.9),
                "deadzone.pedal" => b.deadzone_pedal = number()?.clamp(0.0, 0.9),
                "keyboard.steer_rate" => b.key_steer_rate = number()?.max(0.01),
                "keyboard.steer_return" => b.key_steer_return = number()?.max(0.01),
                "keyboard.pedal_rate" => b.key_pedal_rate = number()?.max(0.01),
                "wheel.deadzone" => b.wheel.shape.dead_zone = number()?.clamp(0.0, 0.9),
                "wheel.sensitivity" => b.wheel.shape.sensitivity = number()?.clamp(0.0, 10.0),
                "wheel.nonlinearity" => b.wheel.shape.non_linearity = number()?.clamp(0.0, 10.0),
                "wheel.rotation" => b.wheel.rotation = number()?.clamp(0.0, 7200.0),
                "wheel.device_rotation" => b.wheel.device_rotation = number()?.clamp(0.0, 7200.0),
                "wheel.pedal_deadzone" => b.wheel.pedal_deadzone = number()?.clamp(0.0, 0.9),
                "throttle.range" | "brake.range" | "clutch.range" => {
                    let mut ends = value.split_whitespace().map(str::parse::<f32>);
                    let (Some(Ok(released)), Some(Ok(pressed)), None) = (ends.next(), ends.next(), ends.next()) else {
                        bail!("bindings line {}: '{key}' takes two numbers: the raw value released, then pressed", n + 1);
                    };
                    *match key {
                        "throttle.range" => &mut b.wheel.throttle_range,
                        "brake.range" => &mut b.wheel.brake_range,
                        _ => &mut b.wheel.clutch_range,
                    } = (released, pressed);
                }
                "ffb.gain" => b.ffb.master = number()?.clamp(0.0, 1.0),
                "ffb.centering_low" => b.ffb.centering_low = number()?.clamp(0.0, 1.0),
                "ffb.centering_high" => b.ffb.centering_high = number()?.clamp(0.0, 1.0),
                "ffb.spring" => b.ffb.spring = number()?.clamp(0.0, 1.0),
                "ffb.damper" => b.ffb.damper = number()?.clamp(0.0, 1.0),
                "ffb.road" => b.ffb.road = number()?.clamp(0.0, 1.0),
                "ffb.engine" => b.ffb.engine = number()?.clamp(0.0, 1.0),
                _ => {
                    let action = Action::parse(key).with_context(|| format!("bindings line {}: unknown action '{key}'", n + 1))?;
                    let mut words = value.split_whitespace();
                    let source = words.next().with_context(|| format!("bindings line {}: no source", n + 1))?;
                    let (mut invert, mut centered) = (false, false);
                    for w in words {
                        match w {
                            "invert" => invert = true,
                            "centered" => centered = true,
                            _ => bail!("bindings line {}: unknown option '{w}'", n + 1),
                        }
                    }
                    let (kind, name) = source.split_once(':').with_context(|| format!("bindings line {}: source '{source}' has no kind", n + 1))?;
                    let kind = match kind {
                        "key" => SourceKind::Key,
                        "pad" => SourceKind::Pad,
                        "dev" => SourceKind::Dev,
                        _ => bail!("bindings line {}: unknown source kind '{kind}'", n + 1),
                    };
                    b.bindings.push(Binding { action, kind, source: name.to_string(), invert, centered });
                }
            }
        }
        Ok(b)
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(&std::fs::read_to_string(path).with_context(|| path.display().to_string())?)
    }
}

/// A device that reports named sources: what a steering wheel over raw HID
/// (or any other controller) implements to drive `dev:` bindings. `poll`
/// calls `sink(kind, name, value)` for every source it has; buttons report
/// 0 or 1, pedals 0 to 1, steering -1 to 1.
pub trait AxisDevice {
    fn poll(&mut self, sink: &mut dyn FnMut(SourceKind, &str, f32));
}

fn approach(v: f32, target: f32, step: f32) -> f32 {
    if (target - v).abs() <= step { target } else { v + step.copysign(target - v) }
}

/// Turns source values into [`Controls`], once per tick.
#[derive(Debug, Clone)]
pub struct InputMapper {
    bindings: Bindings,
    /// Latest raw value of each binding's source. NaN: the source is absent
    /// (its device is unplugged), and the binding is skipped.
    values: Vec<f32>,
    key_steer: f32,
    key_throttle: f32,
    key_brake: f32,
    /// Button state at the previous sample: gear up, gear down, camera, parking.
    held: [bool; 4],
    parking: bool,
    /// Rotation the connected wheel reports, degrees lock to lock; 0 unknown.
    device_rotation: f32,
    extras: Extras,
}

impl InputMapper {
    pub fn new(bindings: Bindings) -> Self {
        // Keys start released; device sources start absent until a device reports them.
        let values = bindings.bindings.iter().map(|b| if b.kind == SourceKind::Dev { f32::NAN } else { 0.0 }).collect();
        InputMapper { bindings, values, key_steer: 0.0, key_throttle: 0.0, key_brake: 0.0, held: [false; 4], parking: false, device_rotation: 0.0, extras: Extras::default() }
    }

    pub fn bindings(&self) -> &Bindings {
        &self.bindings
    }

    /// Sets the latched parking brake state (used when restoring a saved run).
    pub fn set_parking_brake(&mut self, on: bool) {
        self.parking = on;
    }

    /// Adds the bindings of another text (for example
    /// [`wheel::DEFAULT_WHEEL_BINDINGS`]) to a mapper that is already in
    /// use. Only its `action = source` lines are taken; settings such as
    /// dead zones stay as they are.
    pub fn add_bindings(&mut self, text: &str) -> Result<()> {
        for b in Bindings::parse(text)?.bindings {
            self.values.push(if b.kind == SourceKind::Dev { f32::NAN } else { 0.0 });
            self.bindings.bindings.push(b);
        }
        Ok(())
    }

    /// Rebinding from a menu: every keyboard binding of `action` is replaced by one on the key `name` (a
    /// `winit` `KeyCode` name such as `KeyW`). Gamepad and device bindings of the action stay. The key
    /// starts released.
    pub fn rebind_key(&mut self, action: Action, name: &str) {
        let mut keep = self.bindings.bindings.iter().map(|b| !(b.action == action && b.kind == SourceKind::Key));
        self.values.retain(|_| keep.next().unwrap_or(true));
        self.bindings.bindings.retain(|b| !(b.action == action && b.kind == SourceKind::Key));
        self.bindings.bindings.push(Binding { action, kind: SourceKind::Key, source: name.to_string(), invert: false, centered: false });
        self.values.push(0.0);
    }

    /// Stores the latest value of a source (a key going down is 1, up is 0).
    /// NaN marks the source absent. Does not allocate.
    pub fn set_source(&mut self, kind: SourceKind, name: &str, value: f32) {
        if kind == SourceKind::Dev && name == wheel::SOURCE_WHEEL_ROTATION {
            self.device_rotation = if value.is_finite() { value.max(0.0) } else { 0.0 };
            return;
        }
        for (b, v) in self.bindings.bindings.iter().zip(&mut self.values) {
            if b.kind == kind && b.source == name {
                *v = value;
            }
        }
    }

    /// Reads every source of a device.
    pub fn poll(&mut self, device: &mut dyn AxisDevice) {
        device.poll(&mut |kind, name, value| self.set_source(kind, name, value));
    }

    /// Clutch and H-shifter as of the last [`sample`](InputMapper::sample).
    pub fn extras(&self) -> Extras {
        self.extras
    }

    /// The controls for a tick of `dt` seconds. Does not allocate.
    pub fn sample(&mut self, dt: f32) -> Controls {
        use shaping::{calibrate, centered, dead_zone, invert, invert_pedal, rotation, split_combined};
        let b = &self.bindings;
        let w = &b.wheel;
        let device_rotation = if w.device_rotation > 0.0 { w.device_rotation } else { self.device_rotation };
        let (mut throttle, mut brake, mut steer, mut clutch) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let (mut key_throttle, mut key_brake, mut key_steer) = (0.0f32, 0.0f32, 0.0f32);
        let mut down = [false; 4];
        let mut h_gear = None;
        for (bind, &raw) in b.bindings.iter().zip(&self.values) {
            if raw.is_nan() {
                continue;
            }
            let key = bind.kind == SourceKind::Key;
            let dev = bind.kind == SourceKind::Dev;
            // A wheel's pedal is calibrated; a gamepad trigger only has its dead zone.
            let pedal = |range: (f32, f32)| {
                if dev { dead_zone(invert_pedal(calibrate(raw, range.0, range.1), bind.invert), w.pedal_deadzone) } else { dead_zone(invert_pedal(raw, bind.invert), b.deadzone_pedal) }
            };
            let bipolar = || invert(if bind.centered { centered(raw) } else { raw }, bind.invert);
            let button = || invert_pedal(raw, bind.invert) > 0.5;
            match bind.action {
                Action::Throttle if key => key_throttle = key_throttle.max(raw),
                Action::Brake if key => key_brake = key_brake.max(raw),
                Action::Throttle => throttle = throttle.max(pedal(w.throttle_range)),
                Action::Brake => brake = brake.max(pedal(w.brake_range)),
                Action::Clutch => clutch = clutch.max(pedal(w.clutch_range)),
                Action::Steer if dev => steer += w.shape.apply(rotation(bipolar(), device_rotation, w.rotation)),
                Action::Steer => steer += dead_zone(bipolar(), b.deadzone_steer),
                Action::Pedals => {
                    let (t, br) = split_combined(dead_zone(bipolar(), if dev { w.pedal_deadzone } else { b.deadzone_pedal }));
                    throttle = throttle.max(t);
                    brake = brake.max(br);
                }
                Action::SteerLeft => key_steer -= raw.clamp(0.0, 1.0),
                Action::SteerRight => key_steer += raw.clamp(0.0, 1.0),
                Action::GearUp => down[0] |= button(),
                Action::GearDown => down[1] |= button(),
                Action::CameraNext => down[2] |= button(),
                Action::ParkingBrake => down[3] |= button(),
                Action::Gear(n) => {
                    if button() {
                        h_gear = Some(n);
                    } else if h_gear.is_none() {
                        h_gear = Some(0);
                    }
                }
            }
        }
        self.extras = Extras { clutch: clutch.clamp(0.0, 1.0), h_gear };
        self.key_throttle = approach(self.key_throttle, key_throttle.clamp(0.0, 1.0), b.key_pedal_rate * dt);
        self.key_brake = approach(self.key_brake, key_brake.clamp(0.0, 1.0), b.key_pedal_rate * dt);
        let target = key_steer.clamp(-1.0, 1.0);
        let rate = if target == 0.0 || target * self.key_steer < 0.0 { b.key_steer_return } else { b.key_steer_rate };
        self.key_steer = approach(self.key_steer, target, rate * dt);
        let pressed = [0, 1, 2, 3].map(|i| down[i] && !self.held[i]);
        self.held = down;
        if pressed[3] {
            self.parking = !self.parking;
        }
        Controls {
            throttle: throttle.max(self.key_throttle).clamp(0.0, 1.0),
            brake: brake.max(self.key_brake).clamp(0.0, 1.0),
            steer: (steer + self.key_steer).clamp(-1.0, 1.0),
            gear_up: pressed[0],
            gear_down: pressed[1],
            camera_next: pressed[2],
            parking_brake: self.parking,
            clutch: 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trip_is_stable() {
        let c = Controls { throttle: 0.4321, brake: 0.1, steer: -0.777, gear_up: true, parking_brake: true, ..Default::default() };
        let s = c.snapped();
        assert_eq!(s, s.snapped());
        assert!((s.steer - c.steer).abs() < 1e-4 && s.gear_up && s.parking_brake && !s.gear_down);
    }

    #[test]
    fn log_round_trip() {
        let mut log = InputLog::new(120);
        for i in 0..100 {
            log.push(Controls { throttle: i as f32 / 100.0, steer: (i as f32 * 0.1).sin(), gear_down: i == 7, ..Default::default() });
        }
        let back = InputLog::from_bytes(&log.to_bytes()).unwrap();
        assert_eq!(back, log);
        assert_eq!(InputPlayer::new(&back).count(), 100);
        assert!(InputLog::from_bytes(&log.to_bytes()[..50]).is_err());
    }

    #[test]
    fn log_with_an_overflowing_frame_count_is_rejected() {
        // 2 stray bytes and a count whose `n * 5` wraps to 2: once read as a valid log.
        let mut b = InputLog::new(60).to_bytes();
        b[12..20].copy_from_slice(&0x9999_9999_9999_999Au64.to_le_bytes());
        b.extend_from_slice(&[0, 0]);
        assert!(InputLog::from_bytes(&b).is_err());
    }

    #[test]
    fn keys_ramp_and_buttons_pulse() {
        let mut m = InputMapper::new(Bindings::default());
        m.set_source(SourceKind::Key, "KeyW", 1.0);
        m.set_source(SourceKind::Key, "KeyD", 1.0);
        m.set_source(SourceKind::Key, "KeyE", 1.0);
        let a = m.sample(0.1);
        assert!(a.throttle > 0.29 && a.throttle < 0.31 && a.steer > 0.0 && a.gear_up);
        let b = m.sample(0.1);
        assert!(!b.gear_up && b.throttle > a.throttle);
        m.set_source(SourceKind::Pad, "LeftStickX", 0.05);
        assert_eq!(shaping::dead_zone(0.05, 0.08), 0.0);
        assert!((shaping::dead_zone(1.0, 0.08) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn bad_lines_are_reported() {
        assert!(Bindings::parse("fly = key:KeyF").is_err());
        assert!(Bindings::parse("steer = LeftStickX").is_err());
        assert!(Bindings::parse("steer = pad:LeftStickX invert").unwrap().bindings[0].invert);
    }

    #[test]
    fn wheel_settings_parse_and_shape_dev_sources_only() {
        let text = "steer = dev:wheel.steer\nsteer = pad:LeftStickX\nthrottle = dev:wheel.throttle invert\npedals = dev:joy1.a3 centered\nclutch = dev:wheel.clutch\n\
                    wheel.deadzone = 0.1\nwheel.sensitivity = 2\nwheel.nonlinearity = 2\nwheel.device_rotation = 900\nwheel.rotation = 900\nwheel.pedal_deadzone = 0.2\n\
                    clutch.range = 0.25 0.75\nffb.gain = 0.9\nffb.centering_low = 0.1\nffb.road = 3\n";
        let b = Bindings::parse(text).unwrap();
        assert_eq!(b.wheel.clutch_range, (0.25, 0.75));
        assert_eq!((b.ffb.master, b.ffb.centering_low, b.ffb.road), (0.9, 0.1, 1.0));
        assert!(b.bindings[3].centered && b.bindings[2].invert);
        let mut m = InputMapper::new(b);
        // Nothing connected: device sources are absent, not zero (an inverted pedal would read 1).
        assert_eq!(m.sample(0.01), Controls::default());
        assert_eq!(m.extras(), Extras::default());
        m.set_source(SourceKind::Dev, "wheel.steer", 0.55);
        m.set_source(SourceKind::Dev, "wheel.throttle", 0.4);
        m.set_source(SourceKind::Dev, "wheel.clutch", 0.5);
        let c = m.sample(0.01);
        // 0.55 -> 0.5 (dead zone 0.1) -> 0.25 (non-linearity 2) -> 0.5 (sensitivity 2).
        assert!((c.steer - 0.5).abs() < 1e-5, "{}", c.steer);
        // Inverted: 0.6, then the pedal dead zone 0.2: 0.5.
        assert!((c.throttle - 0.5).abs() < 1e-5, "{}", c.throttle);
        assert!((m.extras().clutch - 0.375).abs() < 1e-5, "{}", m.extras().clutch);
        // The gamepad stick keeps its own dead zone and no curve.
        m.set_source(SourceKind::Dev, "wheel.steer", 0.0);
        m.set_source(SourceKind::Pad, "LeftStickX", 0.54);
        assert!((m.sample(0.01).steer - 0.5).abs() < 1e-5);
        // Combined pedals on a raw axis: 0.1 raw is 0.8 below the centre.
        m.set_source(SourceKind::Dev, "wheel.throttle", f32::NAN);
        m.set_source(SourceKind::Dev, "joy1.a3", 0.1);
        let c = m.sample(0.01);
        assert!(c.throttle == 0.0 && (c.brake - 0.75).abs() < 1e-5, "{c:?}");
        assert!(Bindings::parse("throttle.range = 0.2").is_err());
        assert!(Bindings::parse("gear_19 = key:KeyG").is_err());
        assert_eq!(Bindings::parse("gear_r = key:KeyG").unwrap().bindings[0].action, Action::Gear(-1));
    }
}
