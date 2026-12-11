//! Driver controls as rules: what the brake, parking-brake, trailer-brake, engine-brake, retarder, diff-lock,
//! Parity: driving-controls-complete DRV1, DRV2, 2, 2.1, 2.2, 2.3, 3, 3.3, 5, 6, 7, 8, 8.2, 8.3, 8.4, 9, 9.2, 9.3; truck-physics-complete 4.9.4, 4.10.
//! gearbox, lift-axle and coupling controls do to the truck state. Behavior spec
//! the behavior spec for driving controls (ATS 1.62, status INCOMPLETE): only its settled rules (tagged code, data or
//! measured) are built here, each cited by section. Open parts are stubs that name their stock-game check
//! (`RUN DRV-01` .. `DRV-05`) and take the open value from the caller until the check comes back.
//!
//! Every function is plain arithmetic on its inputs: no allocation, no globals, callable from a simulation step.

/// Relative air pressure, wheel speeds and the like are 0..1 or SI; speeds in m/s unless the name says km/h.
const KMH: f32 = 1.0 / 3.6;

/// Moves `v` toward `goal` by at most `up` (rising) or `down` (falling) and snaps when the remaining gap is
/// under one step.
fn approach(v: f32, goal: f32, up: f32, down: f32) -> f32 {
    if goal > v { (v + up).min(goal) } else { (v - down).max(goal) }
}

// ---- 2. Service brake input ---------------------------------------------------------------------------

/// Brake-key ramp up, per second, diesel truck (spec 2.1 [code]).
pub const BRAKE_KEY_UP_DIESEL: f32 = 0.75;
/// Brake-key ramp up, per second, petrol truck (spec 2.1 [code]).
pub const BRAKE_KEY_UP_PETROL: f32 = 1.5;
/// Brake-key ramp down, per second (spec 2.1 [code]).
pub const BRAKE_KEY_DOWN: f32 = 20.0;

/// The ramped brake key (spec 2.1 [code]). `key` is the key's raw value; it counts as released at 0.5 or less.
pub fn brake_key_step(ramped: f32, key: f32, petrol: bool, dt: f32) -> f32 {
    let up = if petrol { BRAKE_KEY_UP_PETROL } else { BRAKE_KEY_UP_DIESEL };
    let goal = if key > 0.5 { 1.0 } else { 0.0 };
    approach(ramped, goal, up * dt, BRAKE_KEY_DOWN * dt)
}

/// Brake pedal value: the larger of the analog axis (used as is, no smoothing) and the ramped key, 0..1
/// (spec 2.1 [code]). A combined axis gives its negative part to the brake: pass `max(0, -axis)`.
pub fn brake_pedal(axis: f32, ramped_key: f32) -> f32 {
    axis.max(ramped_key).clamp(0.0, 1.0)
}

/// Throttle and brake inputs as the ramps see them: a simple automatic in reverse (direction state `D` 0 or 1,
/// spec 8.1) exchanges them; a real automatic never does (spec 2.1 [code]). Returns `(throttle, brake)`.
pub fn pedal_inputs(throttle: f32, brake: f32, simple_auto_reverse: bool) -> (f32, f32) {
    if simple_auto_reverse { (brake, throttle) } else { (throttle, brake) }
}

/// Rate of the automatic brake request, per second (spec 2.2 [code]).
pub const BRAKE_REQUEST_RATE: f32 = 5.0;

/// The automatic brake request steps toward `target` at 5 per s (spec 2.2 [code]). Only the emergency-brake
/// assist (`g_emergency_brake`, default 0) sets a target other than 0.
pub fn brake_request_step(req: f32, target: f32, dt: f32) -> f32 {
    req + (target - req).clamp(-BRAKE_REQUEST_RATE * dt, BRAKE_REQUEST_RATE * dt)
}

/// Service level sent to the brakes: `max(pedal, request)` (spec 2.2 [code]). Cruise-control braking and the
/// hill-brake assist latch add to it; their unit and latch rules are a reader question (notes/reader-questions
/// 12-09 driving controls), so they are not built.
pub fn service_level(pedal: f32, request: f32) -> f32 {
    pedal.max(request)
}

/// The coupled trailer's brake level: `max(V, V + T)` plus the parking share (spec 2.3 [code]). The vehicle
/// call that hands it to the trailer wheels waits on trailer-parking check 27.
pub fn trailer_brake_level(service: f32, manual: f32, parking_share: f32) -> f32 {
    service.max(service + manual) + parking_share
}

// ---- 3. Parking brake -----------------------------------------------------------------------------------

// Key toggle, release air cost and the automatic apply (spec 3.1, 3.2) are `crate::coupling` (coupling-complete 11).
/// The flag at truck setup: OR-ed with `g_park_brake_init` (default 0) (spec 3.3 [code]).
pub fn park_at_setup(saved: bool, park_brake_init: bool) -> bool {
    saved || park_brake_init
}

// ---- 4. Manual trailer brake ----------------------------------------------------------------------------

// Built in `crate::coupling::manual_brake_step` (the coupling spec); spec 4 agrees.

// ---- 5. Engine brake and retarder -------------------------------------------------------------------------

/// Engine brake switch and position (spec 5 [code], truck-physics N3, N6.2). `count` is the truck's position count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EngineBrake {
    pub on: bool,
    pub position: u8,
    pub count: u8,
}

impl EngineBrake {
    /// Toggle: switches on or off.
    pub fn toggle(&mut self) {
        self.on = !self.on;
    }
    /// Up: one position up (capped at the count) and on.
    pub fn up(&mut self) {
        self.position = (self.position + 1).min(self.count);
        self.on = true;
    }
    /// Down: one position down; off at 0.
    pub fn down(&mut self) {
        self.position = self.position.saturating_sub(1);
        if self.position == 0 {
            self.on = false;
        }
    }
    /// Level 0..1 from the truck's per-position table (`levels[p - 1]` for position `p`): position 0 while on uses
    /// position 1's level; the hold control gives 1 while held.
    pub fn level(&self, levels: &[f32], hold: bool) -> f32 {
        if hold {
            return 1.0;
        }
        if !self.on || levels.is_empty() {
            return 0.0;
        }
        levels[usize::from(self.position.max(1)).min(levels.len()) - 1]
    }
}

/// Retarder up or down: one step between 0 and the transmission's `retarder` count (spec 5 [code]).
pub fn retarder_step(position: u8, count: u8, up: bool) -> u8 {
    if up { (position + 1).min(count) } else { position.saturating_sub(1) }
}

// ---- 6. Differential lock --------------------------------------------------------------------------------

/// Diff-lock key (spec 6 [code]): an engaged lock always releases; it engages only below 5 km/h. `Err(())` is the
/// refusal (the game shows a message and the lock stays off).
pub fn diff_lock_key(engaged: bool, speed: f32) -> Result<bool, ()> {
    if engaged {
        Ok(false)
    } else if speed.abs() < 5.0 * KMH {
        Ok(true)
    } else {
        Err(())
    }
}

// ---- 7. Gearbox type -------------------------------------------------------------------------------------

/// `g_trans` (spec 7 [code]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gearbox {
    SimpleAutomatic,
    Sequential,
    HShifter,
    RealAutomatic,
}

impl Gearbox {
    /// Values below 0 clamp to 0 (simple automatic, the default); 4 or more are rejected with "g_trans value
    /// specifies unknown gearbox" (spec 7 [code]).
    pub fn from_cvar(v: i32) -> Result<Gearbox, &'static str> {
        match v {
            i32::MIN..=0 => Ok(Gearbox::SimpleAutomatic),
            1 => Ok(Gearbox::Sequential),
            2 => Ok(Gearbox::HShifter),
            3 => Ok(Gearbox::RealAutomatic),
            _ => Err("g_trans value specifies unknown gearbox"),
        }
    }
}

// ---- 8.2 Real automatic ----------------------------------------------------------------------------------

/// Real-automatic selector `R` (spec 8.2 [code]): 0 reverse, 2 neutral, 4 drive.
pub const R_REVERSE: u8 = 0;
pub const R_NEUTRAL: u8 = 2;
pub const R_DRIVE: u8 = 4;
/// Speed limit of a direction change, m/s; one engine family named by a data token uses 0.1 for reverse
/// (spec 8.2, truck-physics 4.10).
pub const REAL_AUTO_LIMIT: f32 = 1.5;

/// A real-automatic button press (`R_*`) at signed forward speed `v`; `reverse_limit` is 1.5 m/s, or 0.1 for the
/// engine family of truck-physics 4.10. Returns the new `R` (unchanged when refused) (spec 8.2 [code]).
pub fn real_auto_button(r: u8, button: u8, v: f32, reverse_limit: f32) -> u8 {
    match button {
        R_NEUTRAL => R_NEUTRAL,
        R_DRIVE if v > -REAL_AUTO_LIMIT => R_DRIVE,
        R_REVERSE if v < reverse_limit => R_REVERSE,
        _ => r,
    }
}

/// Real-automatic gear up or down: one step within `lo..=hi` (spec 8.2 [code]).
pub fn real_auto_gear(target: i32, up: bool, lo: i32, hi: i32) -> i32 {
    (if up { target + 1 } else { target - 1 }).clamp(lo, hi)
}

// ---- 8.3 Sequential --------------------------------------------------------------------------------------

/// A sequential button (spec 8.3 [code]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqButton {
    Up,
    Down,
    Neutral,
    Reverse,
}

/// Gear `G` after a sequential button (positive forward, 0 neutral, negative reverse; `top` forward gears,
/// `reverses` reverse gears allowed) at signed forward speed `v` m/s (spec 8.3 [code]).
/// truck-physics-complete 4.9.4.
pub fn sequential_button(g: i32, b: SeqButton, v: f32, top: i32, reverses: i32) -> i32 {
    match b {
        SeqButton::Up if g == 0 && v < -1.0 => g,
        SeqButton::Up => (g + 1).min(top),
        SeqButton::Down if g == 0 && v > 1.0 => g,
        SeqButton::Down => (g - 1).max(-reverses),
        SeqButton::Neutral => 0,
        SeqButton::Reverse if g >= 0 && v <= 1.0 => -1,
        SeqButton::Reverse => g,
    }
}

/// Smart sequential (`g_intelligent_transmission` 1, spec 8.3 [code], truck-physics 4.9.4): up picks
/// `max(G + 1, match_up, G_acc)`, down picks `min(G - 1, max(match_dn, G_acc))`. The matches and `G_acc` come from
/// truck-physics 4.9.4; the caller caps the result as [`sequential_button`] does.
/// truck-physics-complete 4.9.4.
pub fn smart_sequential(g: i32, up: bool, match_up: i32, match_dn: i32, g_acc: i32) -> i32 {
    if up { (g + 1).max(match_up).max(g_acc) } else { (g - 1).min(match_dn.max(g_acc)) }
}

/// Smart-sequential acceleration threshold, m/s^2: 2.4 with a trailer, 5.0 without (spec 8.3, truck-physics 4.9.4).
/// truck-physics-complete 4.9.4.
pub fn smart_acc_threshold(trailer: bool) -> f32 {
    if trailer { 2.4 } else { 5.0 }
}

/// Reverse gears allowed at damage `d` (0..1): `max(1, N - floor(N * clamp(d - 0.1, 0, 1)))` (spec 8.3, truck-physics
/// N7.5 [code]; which damage: TP-24).
/// truck-physics-complete N7.5.
pub fn reverses_allowed(n: i32, d: f32) -> i32 {
    (n - (n as f32 * (d - 0.1).clamp(0.0, 1.0)).floor() as i32).max(1)
}

/// How a sequential gear request is carried out each frame: settled 12-10 (driving-controls-complete 8.3, DRV-01, code and measured); see [`seq_applied_target`] and `drivetrain_ctl`. Only the 1,400 rpm confirmation stays queued.
/// Until it comes back the caller keeps its current shift sequence.
pub const SEQUENTIAL_PER_FRAME: &str = "RUN DRV-01";

// ---- 8.4 H-shifter ---------------------------------------------------------------------------------------

/// A range or splitter selector: set, clear and toggle inputs (spec 8.4 [code]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Selector {
    pub set: bool,
    pub clear: bool,
    pub toggle: bool,
}

impl Selector {
    /// The selector bit after this frame's inputs: toggle flips; set or clear alone sets 1 or 0; both, no change.
    pub fn apply(self, bit: bool) -> bool {
        let bit = bit ^ self.toggle;
        match (self.set, self.clear) {
            (true, false) => true,
            (false, true) => false,
            _ => bit,
        }
    }
}

/// Slot of this frame: the first H position (layout order, 1-based) whose input is pressed, 0 for none (spec 8.4).
/// truck-physics-complete N8.4.
pub fn hshifter_slot(pressed: &[bool]) -> usize {
    pressed.iter().position(|&p| p).map_or(0, |i| i + 1)
}

/// Layout table index: `i = s`, then for each selector in order `i = 2 i + bit` (spec 8.4 [code]).
/// truck-physics-complete N8.4.
pub fn hshifter_index(slot: usize, bits: &[bool]) -> usize {
    bits.iter().fold(slot, |i, &b| 2 * i + usize::from(b))
}

/// Requested gear `g'`: `layout[i]`; an empty entry (`None`), a missing index, or a gear above `top` or below
/// `-reverses` keeps the current gear `g` (spec 8.4 [code]). The stock layout tables are open (**RUN DRV-03**):
/// the caller passes its own.
/// truck-physics-complete N6.5.
pub fn hshifter_request(layout: &[Option<i32>], i: usize, g: i32, top: i32, reverses: i32) -> i32 {
    match layout.get(i).copied().flatten() {
        Some(r) if r <= top && r >= -reverses => r,
        _ => g,
    }
}

/// Whether gear `g0` is one of slot `s`'s entries (any selector combination) in a table indexed by
/// [`hshifter_index`] with `selectors` selectors.
pub fn hshifter_in_slot(layout: &[Option<i32>], slot: usize, selectors: u32, g0: i32) -> bool {
    let n = 1usize << selectors;
    (slot * n..slot * n + n).any(|i| layout.get(i).copied().flatten() == Some(g0))
}

/// Clutch input mode (spec 8.4 [code]). Which binding or device gives which mode is open (**RUN DRV-02**).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClutchMode {
    /// Mode 0: no clutch control; the clutch opens while a gear change is pending.
    None,
    /// Mode 1: clutch on a button.
    Button,
    /// Mode 2: clutch axis.
    Axis,
}

/// Clutch-open target `q` from the clutch input `c` (spec 8.4 [code]): axis `clamp((c - 0.1) * 1.25, 0, 1)` (dead zone
/// 0.1, full at 0.9), button 1 above 0.5, none 1 while the requested gear differs from the current one.
pub fn clutch_target(mode: ClutchMode, c: f32, change_pending: bool) -> f32 {
    match mode {
        ClutchMode::Axis => ((c - 0.1) * 1.25).clamp(0.0, 1.0),
        ClutchMode::Button => f32::from(u8::from(c > 0.5)),
        ClutchMode::None => f32::from(u8::from(change_pending)),
    }
}

/// Rate at which the clutch value `k` (0 engaged, 1 open) moves toward `q`, per second (spec 8.4 [code],
/// truck-physics N7.5): 10; with no clutch control 5 with a torque converter, else `3 / shift_time`.
/// truck-physics-complete N6.5, N7.5.
pub fn clutch_rate(mode: ClutchMode, converter: bool, shift_time: f32) -> f32 {
    match mode {
        ClutchMode::None if converter => 5.0,
        ClutchMode::None => 3.0 / shift_time,
        _ => 10.0,
    }
}

/// One frame of the clutch value toward `q` at `rate` per second.
pub fn clutch_step(k: f32, q: f32, rate: f32, dt: f32) -> f32 {
    approach(k, q, rate * dt, rate * dt)
}

/// Clutch phase (spec 8.4 [code]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClutchPhase {
    Engaged,
    Open,
    Opening,
    Closing,
}

/// Phase of clutch value `k` moving toward `q`: engaged at 0 or less, open at 1 or more, else opening or closing.
pub fn clutch_phase(k: f32, q: f32) -> ClutchPhase {
    if k <= 0.0 {
        ClutchPhase::Engaged
    } else if k >= 1.0 {
        ClutchPhase::Open
    } else if q > k {
        ClutchPhase::Opening
    } else {
        ClutchPhase::Closing
    }
}

/// Synchro time set when the clutch reaches fully open or the lever leaves a gear: `0.5 shift_time`, 0 with a torque
/// converter or an electric engine (spec 8.4 [code]).
/// truck-physics-complete N6.5.
pub fn synchro_time(shift_time: f32, converter_or_electric: bool) -> f32 {
    if converter_or_electric { 0.0 } else { 0.5 * shift_time }
}

/// H-shifter state for layout behavior 0 or 1 (`g_hshifter_layout_shifting`, default 1), spec 8.4 [code].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HShifter {
    /// Current gear `g`.
    pub gear: i32,
    /// Gear when the clutch last reached fully open, `g0`.
    pub gear0: i32,
    /// Synchro timer `S`, seconds.
    pub synchro: f32,
    /// The lever passed neutral since the clutch opened.
    pub through_neutral: bool,
    /// Phase of the previous frame.
    pub phase: ClutchPhase,
}

impl Default for HShifter {
    fn default() -> HShifter {
        HShifter { gear: 0, gear0: 0, synchro: 0.0, through_neutral: false, phase: ClutchPhase::Engaged }
    }
}

/// What one behavior-1 frame needs besides the clutch.
#[derive(Debug, Clone, Copy)]
pub struct HFrame {
    pub requested: i32,
    pub slot: usize,
    /// `g0` is one of the current slot's entries ([`hshifter_in_slot`]).
    pub gear0_in_slot: bool,
    /// `g_hshifter_layout_shifting` is 1 (grind flag tested) rather than 0.
    pub behavior1: bool,
    /// `g_hshifter_synchronized` (default 1).
    pub synchronized: bool,
    /// Input-shaft speed of the engaged gear (driveshaft speed x ratio), rpm.
    pub input_rpm: f32,
    pub engine_rpm: f32,
    /// `0.5 shift_time`, or 0 ([`synchro_time`]).
    pub synchro_time: f32,
    pub dt: f32,
}

impl HShifter {
    /// One frame of layout behavior 0 or 1 with clutch value `k` and phase `phase` (spec 8.4 [code]). Returns the
    /// grind flag (behavior 1 only). The gear stays engaged either way; what the flag does is open (TP-11).
    pub fn step(&mut self, k: f32, phase: ClutchPhase, f: &HFrame) -> bool {
        let prev = self.phase;
        self.phase = phase;
        if phase == ClutchPhase::Open && prev != ClutchPhase::Open {
            self.synchro = f.synchro_time;
            self.gear0 = self.gear;
            self.through_neutral = false;
        }
        if prev == ClutchPhase::Open && f.slot == 0 {
            self.through_neutral = true;
        }
        if k >= 1.0 {
            self.gear = f.requested;
            if phase == ClutchPhase::Open {
                self.synchro = (self.synchro - f.dt).max(0.0);
            }
        }
        if !f.behavior1 || prev != ClutchPhase::Open || phase != ClutchPhase::Closing {
            return false;
        }
        let (g, g0) = (self.gear, self.gear0);
        if g == 0 || g == g0 {
            return false;
        }
        let selector_only = (g - g0).abs() < 4 && f.gear0_in_slot;
        let unsynced = !f.synchronized
            && f.input_rpm > 100.0
            && (f.engine_rpm < 0.8 * f.input_rpm || f.engine_rpm > 1.2 * f.input_rpm);
        (g0 != 0 && self.synchro > 0.0 && !selector_only) || ((g - g0).abs() > 3 && !self.through_neutral) || unsynced
    }
}

/// Behavior 2 (clutchless engagement): input-shaft speed in neutral with the clutch fully open falls 300 rpm per s
/// (floor 0) and is multiplied by `1 - u` when `u > 0` (spec 8.4 [code]; which input `u` is: **RUN DRV-02**).
pub fn neutral_shaft_step(n: f32, u: f32, dt: f32) -> f32 {
    let n = (n - 300.0 * dt).max(0.0);
    if u > 0.0 { n * (1.0 - u) } else { n }
}

/// Outcome of a behavior-2 shift attempt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shift {
    Engage,
    /// Synchro still running: try again next frame, nothing stored.
    Wait,
    /// Refused; the stored grind amount `|n - t|`. `None` for the low-speed case, whose stored value (100 or 0) is a
    /// reader question.
    Refuse(Option<f32>),
}

/// Behavior 2, neutral to gear (spec 8.4 [code]): `n` input-shaft speed, `t` target speed of the requested gear (rpm),
/// `k` clutch value, `throttle` the truck's throttle value (corrected 12-10: not the clutch target), `s` synchro timer.
pub fn b2_neutral_to_gear(n: f32, t: f32, k: f32, throttle: f32, synchronized: bool, s: f32) -> Shift {
    if n < 100.0 && t < 100.0 {
        return if k >= 1.0 { Shift::Engage } else { Shift::Refuse(Some(if (n - t).abs() > 100.0 { 100.0 } else { 0.0 })) };
    }
    let grind = Shift::Refuse(Some((n - t).abs()));
    let within = |w: f32| n >= (1.0 - w) * t && n <= (1.0 + w) * t;
    if k >= 1.0 {
        if synchronized {
            if s > 0.0 { Shift::Wait } else { Shift::Engage }
        } else if !within(0.07) || (t >= 100.0 && s > 0.0) {
            grind
        } else {
            Shift::Engage
        }
    } else if throttle != 0.0 {
        grind
    } else if within(if synchronized { 0.05 } else { 0.03 }) {
        Shift::Engage
    } else {
        grind
    }
}

/// Behavior 2, gear to neutral (spec 8.4 [code], corrected 12-10 to the truck throttle value): allowed with throttle 0 or the clutch fully open, not with
/// a throttle on. On success the caller sets `S` ([`synchro_time`]) and `g0 = g`.
pub fn b2_to_neutral(k: f32, throttle: f32) -> bool {
    throttle == 0.0 || k >= 1.0
}

/// Behavior 2, gear to gear without neutral (spec 8.4 [code]): only a selector change inside the same slot, never when
/// the layout kind field is 1 (stock kinds: **RUN DRV-03**). `g_hshifter_split` (default 3): bit value 2 allows it
/// with throttle 0, bit value 1 with the clutch fully down.
pub fn b2_gear_to_gear(selector_change_in_slot: bool, layout_kind: u8, split: u8, k: f32, throttle: f32) -> bool {
    if !selector_change_in_slot || layout_kind == 1 {
        return false;
    }
    (split & 2 != 0 && throttle == 0.0) || (split & 1 != 0 && k >= 1.0)
}

/// H-shifter automatic clutch anti-stall (driving-controls-complete DRV-04, spec 8.4 [code], settled 12-10): the applied
/// target starts as the stored request; with `|engine rpm| < 900` (strict) and the service brake level (0..1) above 0.01
/// it becomes neutral (0) unless the converter lock-inhibit flag (truck-physics-complete 4.3) is set. No throttle term.
pub fn auto_clutch_target(request: i32, engine_rpm: f32, service_brake: f32, lock_inhibit: bool) -> i32 {
    if engine_rpm.abs() < 900.0 && service_brake > 0.01 && !lock_inhibit { 0 } else { request }
}

/// Shaped clutch value (driving-controls-complete 5, [code]): `clamp((c - 0.2) / clamp(range, 0.1, 1) + 0.2, 0, 1)`.
pub fn shaped_clutch(c: f32, pedal_clutch_range: f32) -> f32 {
    ((c - 0.2) / pedal_clutch_range.clamp(0.1, 1.0) + 0.2).clamp(0.0, 1.0)
}


/// H-shifter clutch input `c` (driving-controls-complete 8.4a DRV-02, [code]): the shaped clutch value of the raw axis `a`
/// (0 when no clutch control exists). The default range 1.0 gives `c = a`.
pub fn hshifter_clutch_input(a: f32, pedal_clutch_range: f32) -> f32 {
    shaped_clutch(a, pedal_clutch_range)
}

/// H-shifter clutch-brake input `u` (driving-controls-complete 8.4a DRV-02, [code]): 0 when `g_clutch_brake <= 0`; else
/// `d = clamp(b, 0.01, 1)` below 1 and 0.01 at 1 or more (stock quirk), `u = clamp(1 - (1 - a) / d, 0, 1)` on the raw axis `a`.
pub fn hshifter_clutch_brake_input(a: f32, g_clutch_brake: f32) -> f32 {
    let b = g_clutch_brake;
    if b <= 0.0 {
        return 0.0;
    }
    let d = if b < 1.0 { b.clamp(0.01, 1.0) } else { 0.01 };
    (1.0 - (1.0 - a) / d).clamp(0.0, 1.0)
}
/// Engine-brake candidate test (driving-controls-complete 5, [code], read 12-10): the selected position's level counts
/// only when the throttle (after the W/S exchange) is not above 0, the shaped clutch value is not above 0 and the gear is not 0.
pub fn engine_brake_candidate(throttle: f32, clutch_input: f32, pedal_clutch_range: f32, gear: i32) -> bool {
    throttle <= 0.0 && shaped_clutch(clutch_input, pedal_clutch_range) <= 0.0 && gear != 0
}

/// Hill-brake assist latch `H` (driving-controls-complete 2.2, [code], read 12-10). `hold`: the standstill-hold flag;
/// `pitch_deg`: the body's Euler pitch. Set when on, hold, `H <= 0`, brake above 0.3 and pitch above 2.0 (all strict);
/// off while `H > 0` gives -1; while `H > 0` and the brake is below 0.1 it falls by `dt`.
/// DRV-06 [measured] 12-10: the pitch is positive nose up, so the latch fires on an uphill stop only; downhill the level goes straight to 0.
pub fn hill_latch_step(h: f32, assist: bool, hold: bool, brake: f32, pitch_deg: f32, dt: f32) -> f32 {
    let mut h = h;
    if assist && hold && h <= 0.0 && brake > 0.3 && pitch_deg > 2.0 {
        h = 1.0;
    } else if !assist && h > 0.0 {
        h = -1.0;
    }
    if h > 0.0 && brake < 0.1 {
        h -= dt;
    }
    h
}

/// Standstill-hold flag (2.2): speed under 0.05 m/s and, with the assist on, throttle below 0.1; with it off, the larger
/// of the two brake values below 0.8.
pub fn standstill_hold(speed: f32, assist: bool, throttle: f32, brake_a: f32, brake_b: f32) -> bool {
    speed.abs() < 0.05 && if assist { throttle < 0.1 } else { brake_a.max(brake_b) < 0.8 }
}

/// Level sent to the brakes with the latch applied (2.2 step 3): `max(brake, H * f)`, f 0.3 bobtail, 0.5 with a trailer.
pub fn latched_service_level(brake: f32, h: f32, assist: bool, trailer: bool) -> f32 {
    if assist && h > 0.0 { brake.max(h * if trailer { 0.5 } else { 0.3 }) } else { brake }
}

/// Sequential gearbox applied target (driving-controls-complete 8.3 step 1, DRV-01): `A = G`, but neutral when
/// `|engine rpm| < idle_eff * (V + 0.8)` (strict, `V` the service brake level) unless the converter lock-inhibit flag is set.
pub fn seq_applied_target(request: i32, engine_rpm: f32, idle_eff: f32, service_brake: f32, lock_inhibit: bool) -> i32 {
    if engine_rpm.abs() < idle_eff * (service_brake + 0.8) && !lock_inhibit { 0 } else { request }
}

// ---- 9. Lift axles ---------------------------------------------------------------------------------------

/// Lift motion per second, 0..1 (5 s for a full move) (spec 9.3 [code]).
pub const LIFT_RATE: f32 = 0.2;

/// The overload test (spec 9.2 [code]): only with `g_axle_drop_auto` on (default 1) and a trailer coupled; true above
/// 21,000 kg, or above 16,000 kg with truck speed above 20 km/h. Which mass (cargo, trailer total or the chain) is open
/// (driving-controls-complete DRV-05, settled 12-10): the mass is the first coupled trailer's own body mass (`Trailer::mass`), never the chain; whether that holds cargo stays RUN DRV-05. The caller passes `Some(mass)` with a trailer, `None` without.
pub fn lift_overload(auto_drop: bool, trailer_mass: Option<f32>, truck_speed: f32) -> bool {
    match trailer_mass {
        Some(m) if auto_drop => m > 21000.0 || (m > 16000.0 && truck_speed.abs() > 20.0 * KMH),
        _ => false,
    }
}

/// The truck lift key raising (request bit off): refused when the last element of the truck chassis lift array is
/// true and the overload test is true (spec 9.2 [code], correction 0.2).
pub fn truck_lift_refused(last_liftable: bool, overload: bool) -> bool {
    last_liftable && overload
}

// ---- 10. Coupling ----------------------------------------------------------------------------------------

// Built in `crate::coupling` from the coupling spec, which section 10 only summarizes.


// ---- 4.10 Direction state of the automatic gearbox (truck-physics-complete 4.10, N8.3) -------------------------------

/// Direction state `D` of the automatic gearbox (truck-physics 4.10 [code]): 4 drive, 3 forward-neutral, 2 neutral,
/// 1 reverse-neutral, 0 reverse. A new gearbox object starts at 2 (neutral).
pub const DIR_DRIVE: u8 = 4;
pub const DIR_FWD_NEUTRAL: u8 = 3;
pub const DIR_NEUTRAL: u8 = 2;
pub const DIR_REV_NEUTRAL: u8 = 1;
pub const DIR_REVERSE: u8 = 0;
/// The threshold `e` of the W and S inputs, and the idle-latch speed (m/s) of the simple automatic (4.10, N8.3).
pub const DIR_INPUT_E: f32 = 0.01;
pub const DIR_LATCH_SPEED: f32 = 0.1;

/// The simple automatic's per-frame state (the direction `D` and the idle latch).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirState {
    pub d: u8,
    pub latch: bool,
}

impl Default for DirState {
    fn default() -> Self {
        DirState { d: DIR_NEUTRAL, latch: false }
    }
}

/// Inputs of one simple-automatic direction update (rules 1 to 5 of 4.10, in that order).
#[derive(Debug, Clone, Copy)]
pub struct DirIn {
    /// W and S amounts, 0..1 (never exchanged for the gearbox).
    pub w: f32,
    pub s: f32,
    /// `|forward speed|`, m/s.
    pub speed: f32,
    /// The current gear (signed, 0 neutral).
    pub gear: i32,
    /// The forward starting gear of 4.9.1 / GB-G (`max(G_rpm, G_acc)`).
    pub start_gear: i32,
    /// Rule 2: the shift logic's stop test made the target neutral this frame (GB-N).
    pub stop_to_neutral: bool,
    /// The player is not driving (autopilot or scripted): the gearbox ignores W and S (RUN TP-11).
    pub driving: bool,
}

/// The result of one update: the new state and, when a rule chose one, the target gear.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirOut {
    pub state: DirState,
    pub target: Option<i32>,
}

/// Rules 1 to 5 of 4.10 for the simple automatic (`g_trans` 0), once a frame. Rule 1 idle latch; 2 stopping to
/// neutral; 3 drive request; 4 reverse request; 5 latch use. Reverse selects target -1.
/// truck-physics-complete 4.10, N8.3.
pub fn simple_direction(st: DirState, i: &DirIn) -> DirOut {
    let e = DIR_INPUT_E;
    let (mut d, mut latch, mut target) = (st.d, st.latch, None);
    let (w, s) = if i.driving { (i.w, i.s) } else { (0.0, 0.0) };
    // 1. Idle latch.
    if i.speed >= DIR_LATCH_SPEED {
        latch = false;
    } else if w < e && s < e {
        latch = true;
        target = Some(0);
        d = step_neutral(d);
    }
    // 2. Stopping to neutral.
    if i.stop_to_neutral {
        target = Some(0);
        d = step_neutral(d);
    }
    // 3. Drive request; when it fires, rules 4 and 5 are skipped (W wins in D 2 and 3).
    // truck-physics-complete reader round 2026-12-11 RQ-TPB5-5.
    let mut done = false;
    if (d == DIR_FWD_NEUTRAL || d == DIR_NEUTRAL || (d == DIR_DRIVE && i.gear == 0)) && w > e {
        target = Some(i.start_gear);
        d = DIR_DRIVE;
        done = true;
    }
    // 4. Reverse request (skips rule 5 when it fires; reverse wins only in D 1 with W also pressed).
    if !done && (d == DIR_NEUTRAL || d == DIR_REV_NEUTRAL || (d == DIR_REVERSE && i.gear == 0)) && s > e {
        target = Some(-1);
        d = DIR_REVERSE;
        done = true;
    }
    // 5. Latch use, on the D value left by rules 3 and 4.
    if !done && latch && (DIR_REV_NEUTRAL..=DIR_FWD_NEUTRAL).contains(&d) {
        if s > e {
            target = Some(-1);
            d = DIR_REVERSE;
            latch = false;
        } else if w > e {
            target = Some(i.start_gear);
            d = DIR_DRIVE;
            latch = false;
        }
    }
    DirOut { state: DirState { d, latch }, target }
}

fn step_neutral(d: u8) -> u8 {
    match d {
        DIR_DRIVE => DIR_FWD_NEUTRAL,
        DIR_REVERSE => DIR_REV_NEUTRAL,
        d => d,
    }
}

/// The truck counts as reversing when `D` is 0 or 1.
/// truck-physics-complete 4.10.
pub fn dir_reversing(d: u8) -> bool {
    d <= DIR_REV_NEUTRAL
}

/// Real automatic (`g_trans` 3) per frame (4.10): with `R` neutral the target is neutral; with `W > 0.01` in `D` 1 to 3,
/// `D` 1 with `R` reverse selects reverse (`D` 0) and `D` 2 or 3 with `R` drive selects the starting gear (`D` 4).
/// A Neutral press changes `D` to 2 (`neutral_pressed`).
/// truck-physics-complete 4.10.
pub fn real_automatic_direction(d: u8, r: u8, w: f32, start_gear: i32, neutral_pressed: bool) -> (u8, Option<i32>) {
    let mut d = d;
    let mut target = None;
    if neutral_pressed {
        d = DIR_NEUTRAL;
    }
    if r == R_NEUTRAL {
        target = Some(0);
    }
    if (DIR_REV_NEUTRAL..=DIR_FWD_NEUTRAL).contains(&d) && w > DIR_INPUT_E {
        if d == DIR_REV_NEUTRAL && r == R_REVERSE {
            target = Some(-1);
            d = DIR_REVERSE;
        } else if (d == DIR_NEUTRAL || d == DIR_FWD_NEUTRAL) && r == R_DRIVE {
            target = Some(start_gear);
            d = DIR_DRIVE;
        }
    }
    (d, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 600.0;

    fn run(mut v: f32, secs: f32, f: impl Fn(f32) -> f32) -> f32 {
        for _ in 0..(secs / DT).round() as usize {
            v = f(v);
        }
        v
    }

    // truck-physics-complete 4.9.4, 4.10
    // driving-controls-complete 2, 2.1, 0.3
    #[test]
    fn brake_key_ramp_acceptance() {
        // 0.3: keyboard brake from 0 on a diesel truck: 0.75 after 1 s, full after 1.33 s; release 1 to 0 in 0.05 s.
        let at1 = run(0.0, 1.0, |v| brake_key_step(v, 1.0, false, DT));
        assert!((at1 - 0.75).abs() < 1e-3, "{at1}");
        assert_eq!(run(0.0, 1.34, |v| brake_key_step(v, 1.0, false, DT)), 1.0);
        assert!(run(0.0, 1.30, |v| brake_key_step(v, 1.0, false, DT)) < 1.0);
        assert_eq!(run(1.0, 0.05, |v| brake_key_step(v, 1.0 * 0.5, false, DT)), 0.0);
        assert!(run(1.0, 0.04, |v| brake_key_step(v, 0.0, false, DT)) > 0.0);
        // Petrol ramps twice as fast.
        assert!((run(0.0, 0.5, |v| brake_key_step(v, 1.0, true, DT)) - 0.75).abs() < 1e-3);
        assert_eq!(brake_pedal(0.4, 0.2), 0.4);
        assert_eq!(brake_pedal(1.3, 0.0), 1.0);
    }

    // driving-controls-complete 2, 2.2, 2.3, 8.1, 0.2
    #[test]
    fn service_and_trailer_levels() {
        assert_eq!(pedal_inputs(0.2, 0.7, true), (0.7, 0.2));
        assert_eq!(pedal_inputs(0.2, 0.7, false), (0.2, 0.7));
        // Request moves at most 5 per s: 0 to 1 in 0.2 s.
        assert!(run(0.0, 0.1, |r| brake_request_step(r, 1.0, DT)) < 0.51);
        assert_eq!(run(0.0, 0.21, |r| brake_request_step(r, 1.0, DT)), 1.0);
        assert_eq!(service_level(0.3, 0.0), 0.3);
        assert_eq!(trailer_brake_level(0.5, 0.25, 0.0), 0.75);
        assert_eq!(trailer_brake_level(0.5, 0.0, 1.0), 1.5);
    }

    // driving-controls-complete 3, 3.3
    #[test]
    fn parking_brake_setup() {
        assert!(!park_at_setup(false, false) && park_at_setup(false, true) && park_at_setup(true, false));
    }

    // driving-controls-complete 5
    #[test]
    fn engine_brake_w900_three_positions() {
        // 0.3: W900, 3 positions, levels 1/3, 2/3, 1.
        let levels = [1.0 / 3.0, 2.0 / 3.0, 1.0];
        let mut e = EngineBrake { count: 3, ..Default::default() };
        assert_eq!(e.level(&levels, false), 0.0);
        e.toggle();
        assert_eq!(e.level(&levels, false), 1.0 / 3.0, "position 0 uses position 1's level");
        e.up();
        e.up();
        assert_eq!(e.level(&levels, false), 2.0 / 3.0);
        e.up();
        e.up();
        assert_eq!((e.position, e.level(&levels, false)), (3, 1.0));
        e.down();
        e.down();
        e.down();
        assert!(!e.on && e.level(&levels, true) == 1.0);
        assert_eq!(retarder_step(3, 3, true), 3);
        assert_eq!(retarder_step(0, 3, false), 0);
        assert_eq!(retarder_step(1, 3, true), 2);
    }

    // driving-controls-complete 6
    #[test]
    fn diff_lock_gate() {
        // 0.3: diff lock key at 6 km/h refused; release works at any speed.
        assert_eq!(diff_lock_key(false, 6.0 / 3.6), Err(()));
        assert_eq!(diff_lock_key(false, 4.0 / 3.6), Ok(true));
        assert_eq!(diff_lock_key(true, 30.0), Ok(false));
    }

    // driving-controls-complete 7
    #[test]
    fn gearbox_cvar() {
        assert_eq!(Gearbox::from_cvar(-2), Ok(Gearbox::SimpleAutomatic));
        assert_eq!(Gearbox::from_cvar(2), Ok(Gearbox::HShifter));
        assert!(Gearbox::from_cvar(4).is_err());
    }

    // driving-controls-complete 8, 8.2, 8.3
    #[test]
    fn real_automatic_and_sequential() {
        // truck-physics-complete TP11, TP24
        assert_eq!(real_auto_button(R_DRIVE, R_REVERSE, 2.0, 1.5), R_DRIVE);
        assert_eq!(real_auto_button(R_DRIVE, R_REVERSE, 1.0, 1.5), R_REVERSE);
        assert_eq!(real_auto_button(R_DRIVE, R_REVERSE, 1.0, 0.1), R_DRIVE);
        assert_eq!(real_auto_button(R_REVERSE, R_DRIVE, -2.0, 1.5), R_REVERSE);
        assert_eq!(real_auto_button(R_REVERSE, R_NEUTRAL, -9.0, 1.5), R_NEUTRAL);
        assert_eq!(real_auto_gear(5, true, 1, 5), 5);
        assert_eq!(sequential_button(0, SeqButton::Up, -1.5, 10, 2), 0);
        assert_eq!(sequential_button(10, SeqButton::Up, 5.0, 10, 2), 10);
        assert_eq!(sequential_button(0, SeqButton::Down, 1.5, 10, 2), 0);
        assert_eq!(sequential_button(-2, SeqButton::Down, 0.0, 10, 2), -2);
        assert_eq!(sequential_button(3, SeqButton::Reverse, 0.5, 10, 2), -1);
        assert_eq!(sequential_button(3, SeqButton::Reverse, 2.0, 10, 2), 3);
        assert_eq!(smart_sequential(3, true, 5, 0, 4), 5);
        assert_eq!(smart_sequential(6, false, 3, 2, 4), 4);
        assert_eq!(reverses_allowed(4, 0.0), 4);
        assert_eq!(reverses_allowed(4, 0.6), 2);
        assert_eq!(reverses_allowed(2, 1.0), 1);
    }

    // driving-controls-complete 8, 8.4
    #[test]
    fn hshifter_request_path() {
        assert_eq!(hshifter_slot(&[false, false, true, true]), 3);
        assert_eq!(hshifter_slot(&[false; 4]), 0);
        let s = Selector { toggle: true, ..Default::default() };
        assert!(s.apply(false) && !s.apply(true));
        assert!(!Selector { set: true, clear: true, ..Default::default() }.apply(false));
        assert!(Selector { set: true, ..Default::default() }.apply(false));
        assert_eq!(hshifter_index(3, &[true, false]), 14);
        // A made-up one-selector table (the stock ones wait on DRV-03): slot 1 holds gears 1 and 2.
        let layout = [None, None, Some(1), Some(2), Some(3), Some(99)];
        assert_eq!(hshifter_request(&layout, 3, 0, 10, 2), 2);
        assert_eq!(hshifter_request(&layout, 5, 1, 10, 2), 1, "above top gear keeps the current one");
        assert_eq!(hshifter_request(&layout, 0, 4, 10, 2), 4, "empty keeps the current one");
        assert!(hshifter_in_slot(&layout, 1, 1, 2) && !hshifter_in_slot(&layout, 2, 1, 2));
    }

    #[test]
    fn clutch_modes() {
        assert_eq!(clutch_target(ClutchMode::Axis, 0.1, false), 0.0);
        assert!((clutch_target(ClutchMode::Axis, 0.5, false) - 0.5).abs() < 1e-6);
        assert!(clutch_target(ClutchMode::Axis, 0.9, false) > 0.9999);
        assert_eq!(clutch_target(ClutchMode::Axis, 1.0, false), 1.0);
        assert_eq!(clutch_target(ClutchMode::Button, 0.6, false), 1.0);
        assert_eq!(clutch_target(ClutchMode::None, 0.0, true), 1.0);
        assert_eq!(clutch_rate(ClutchMode::Axis, false, 1.0), 10.0);
        assert_eq!(clutch_rate(ClutchMode::None, true, 1.0), 5.0);
        assert_eq!(clutch_rate(ClutchMode::None, false, 1.5), 2.0);
        assert_eq!(clutch_phase(0.0, 1.0), ClutchPhase::Engaged);
        assert_eq!(clutch_phase(0.5, 1.0), ClutchPhase::Opening);
        assert_eq!(clutch_phase(0.5, 0.0), ClutchPhase::Closing);
        assert_eq!(synchro_time(1.0, false), 0.5);
        assert_eq!(synchro_time(1.0, true), 0.0);
    }

    fn frame(requested: i32, slot: usize) -> HFrame {
        HFrame {
            requested,
            slot,
            gear0_in_slot: false,
            behavior1: true,
            synchronized: true,
            input_rpm: 0.0,
            engine_rpm: 0.0,
            synchro_time: 0.5,
            dt: 0.1,
        }
    }

    #[test]
    fn hshifter_behavior1_needs_clutch_down() {
        // 0.3: pedal clutch, behavior 1: the gear changes only while the clutch value is 1.
        let mut h = HShifter { gear: 1, ..Default::default() };
        h.step(0.99, ClutchPhase::Opening, &frame(2, 2));
        assert_eq!(h.gear, 1);
        h.step(1.0, ClutchPhase::Open, &frame(2, 2));
        assert_eq!((h.gear, h.gear0), (2, 1));
        assert!((h.synchro - 0.4).abs() < 1e-6);
        // Closing at once with the synchro still running: grind.
        assert!(h.step(0.9, ClutchPhase::Closing, &frame(2, 2)));
        // A slow change: synchro done, no grind.
        let mut h = HShifter { gear: 1, ..Default::default() };
        for _ in 0..6 {
            h.step(1.0, ClutchPhase::Open, &frame(2, 2));
        }
        assert!(!h.step(0.9, ClutchPhase::Closing, &frame(2, 2)));
        // A jump of more than 3 gears without passing neutral grinds even after the synchro.
        let mut h = HShifter { gear: 1, ..Default::default() };
        for _ in 0..6 {
            h.step(1.0, ClutchPhase::Open, &frame(6, 3));
        }
        assert!(h.step(0.9, ClutchPhase::Closing, &frame(6, 3)));
    }

    #[test]
    fn behavior2_windows() {
        // driving-controls-complete 8.4, DRV2: the throttle value, not the clutch target, gates the three tests.
        assert!(!b2_to_neutral(0.5, 0.3));
        // 0.3: no clutch, neutral to gear at a 1,000 rpm target, synchro on: engages only with 950..1,050 rpm.
        assert_eq!(b2_neutral_to_gear(950.0, 1000.0, 0.0, 0.0, true, 0.0), Shift::Engage);
        assert_eq!(b2_neutral_to_gear(1050.0, 1000.0, 0.0, 0.0, true, 0.0), Shift::Engage);
        assert_eq!(b2_neutral_to_gear(940.0, 1000.0, 0.0, 0.0, true, 0.0), Shift::Refuse(Some(60.0)));
        assert_eq!(b2_neutral_to_gear(960.0, 1000.0, 0.0, 0.0, false, 0.0), Shift::Refuse(Some(40.0)));
        assert_eq!(b2_neutral_to_gear(1000.0, 1000.0, 0.5, 0.5, true, 0.0), Shift::Refuse(Some(0.0)));
        assert_eq!(b2_neutral_to_gear(500.0, 1000.0, 1.0, 1.0, true, 0.2), Shift::Wait);
        assert_eq!(b2_neutral_to_gear(500.0, 1000.0, 1.0, 1.0, true, 0.0), Shift::Engage);
        assert_eq!(b2_neutral_to_gear(1060.0, 1000.0, 1.0, 1.0, false, 0.0), Shift::Engage);
        assert_eq!(b2_neutral_to_gear(1080.0, 1000.0, 1.0, 1.0, false, 0.0), Shift::Refuse(Some(80.0)));
        assert_eq!(b2_neutral_to_gear(50.0, 50.0, 1.0, 1.0, false, 0.0), Shift::Engage);
        assert!(b2_to_neutral(0.0, 0.0) && b2_to_neutral(1.0, 1.0) && !b2_to_neutral(0.5, 0.5));
        assert!(b2_gear_to_gear(true, 0, 3, 0.0, 0.0));
        assert!(!b2_gear_to_gear(true, 1, 3, 0.0, 0.0));
        assert!(!b2_gear_to_gear(true, 0, 1, 0.0, 0.0));
        assert!(b2_gear_to_gear(true, 0, 1, 1.0, 1.0));
        assert!((neutral_shaft_step(1000.0, 0.0, 1.0) - 700.0).abs() < 1e-3);
        assert_eq!(neutral_shaft_step(100.0, 0.0, 1.0), 0.0);
        // driving-controls-complete DRV-04; truck-physics-complete 4.3, TP7
        assert_eq!(auto_clutch_target(3, 850.0, 0.5, false), 0);
        assert_eq!(auto_clutch_target(3, 850.0, 0.5, true), 3, "lock-inhibit keeps the request");
        assert_eq!(auto_clutch_target(3, 900.0, 0.5, false), 3, "strict below 900");
        assert_eq!(auto_clutch_target(3, -850.0, 0.5, false), 0, "absolute engine speed");
        assert_eq!(auto_clutch_target(3, 850.0, 0.01, false), 3, "brake must exceed 0.01");
        assert_eq!(auto_clutch_target(-1, 850.0, 0.0, false), -1, "throttle plays no part");
    }

    // driving-controls-complete 5, 2.2, 8.3, DRV1, DRV6 (pitch sign settled by DRV-06: positive nose up)
    #[test]
    fn engine_brake_test_hill_latch_and_sequential_target() {
        assert!(engine_brake_candidate(0.0, 0.0, 1.0, 3));
        assert!(!engine_brake_candidate(0.001, 0.0, 1.0, 3), "any positive throttle cancels");
        assert!(!engine_brake_candidate(0.0, 0.3, 1.0, 3));
        assert!(!engine_brake_candidate(0.0, 0.0, 1.0, 0));
        assert_eq!(shaped_clutch(0.5, 1.0), 0.5);
        assert!((shaped_clutch(0.5, 0.5) - 0.8).abs() < 1e-6);
        assert_eq!(shaped_clutch(0.0, 1.0), 0.0);
        // Hill latch: needs pitch above 2.0 and brake above 0.3, both strict.
        assert_eq!(hill_latch_step(0.0, true, true, 0.31, 2.1, 0.0), 1.0);
        assert_eq!(hill_latch_step(0.0, true, true, 0.3, 2.1, 0.0), 0.0);
        assert_eq!(hill_latch_step(0.0, true, true, 0.5, 2.0, 0.0), 0.0);
        assert_eq!(hill_latch_step(0.0, true, false, 0.5, 5.0, 0.0), 0.0);
        assert_eq!(hill_latch_step(1.0, false, true, 0.5, 5.0, 0.0), -1.0);
        // Decay 1 per s once the brake is below 0.1: a full latch lasts one second.
        let mut h = 1.0;
        for _ in 0..30 {
            h = hill_latch_step(h, true, true, 0.05, 5.0, 1.0 / 60.0);
        }
        assert!((h - 0.5).abs() < 1e-4);
        assert_eq!(latched_service_level(0.0, 1.0, true, false), 0.3);
        assert_eq!(latched_service_level(0.2, 1.0, true, true), 0.5);
        assert_eq!(latched_service_level(0.2, 1.0, false, true), 0.2);
        assert!(standstill_hold(0.04, true, 0.09, 1.0, 1.0) && !standstill_hold(0.04, true, 0.1, 0.0, 0.0));
        assert!(standstill_hold(0.0, false, 1.0, 0.79, 0.5) && !standstill_hold(0.0, false, 0.0, 0.8, 0.0));
        // 8.3: below idle x (V + 0.8) the target drops to neutral, higher with the brake; the inhibit flag keeps it.
        assert_eq!(seq_applied_target(3, 600.0, 800.0, 0.0, false), 0);
        assert_eq!(seq_applied_target(3, 640.0, 800.0, 0.0, false), 3, "strict at 0.8 x idle");
        assert_eq!(seq_applied_target(3, 1400.0, 800.0, 1.0, false), 0);
        assert_eq!(seq_applied_target(3, 1400.0, 800.0, 1.0, true), 3);
        // Behavior 2 reads the throttle value, not the clutch target; low-speed grind amount is 100 or 0.
        assert_eq!(b2_neutral_to_gear(50.0, -80.0, 0.5, 0.0, true, 0.0), Shift::Refuse(Some(100.0)));
        assert_eq!(b2_neutral_to_gear(50.0, 50.0, 0.5, 0.0, true, 0.0), Shift::Refuse(Some(0.0)));
        assert!(!b2_to_neutral(0.5, 0.1) && b2_to_neutral(0.5, 0.0));
    }

    // driving-controls-complete DRV-06 SETTLED [measured] (live-truck2 12-10, bobtail, 6.4 % grade, assist on, gear 0):
    // uphill (nose up, positive pitch) brake 0.7 then release: level 0.70, then 0.3 held and falling 0.03 per 0.1 s to 0
    // at about 1 s. Downhill (nose down, negative pitch): no latch, 0.70 straight to 0. The trailer value 0.5 was not run.
    #[test]
    fn drv06_hill_latch_fires_uphill_only_and_decays_to_zero_in_one_second() {
        let dt = 1.0 / 60.0;
        let run = |pitch: f32| -> Vec<f32> {
            let mut h = 0.0;
            let mut out = Vec::new();
            for i in 0..170 {
                let brake = if i < 90 { 0.7 } else { 0.0 };
                h = hill_latch_step(h, true, true, brake, pitch, dt);
                out.push(latched_service_level(brake, h, true, false));
            }
            out
        };
        let up = run(3.7); // 6.4 % is about 3.66 degrees, nose up
        assert_eq!(up[89], 0.7);
        assert!((up[90] - 0.3).abs() < 0.006, "latch held at f = 0.3 on release");
        for w in up[90..].windows(2) {
            assert!(w[1] <= w[0] + 1e-6);
        }
        assert!(((up[91] - up[97]) - 0.03).abs() < 1e-4, "0.03 per 0.1 s");
        assert_eq!(up[90 + 61], 0.0);
        let down = run(-3.7);
        assert_eq!(down[89], 0.7);
        assert!(down[90..].iter().all(|l| *l == 0.0), "downhill: straight to 0");
    }

    // driving-controls-complete 9, 9.1, 9.2, 9.3, 0.2, 0.3
    #[test]
    fn lift_overload_acceptance() {
        // driving-controls-complete DRV-05: the mass argument is the first trailer's own body mass; thresholds as 9.2.
        // 0.3: refused at 22,000 kg at rest and at 17,000 kg at 25 km/h; 17,000 kg at 15 km/h raises.
        assert!(lift_overload(true, Some(22000.0), 0.0));
        assert!(lift_overload(true, Some(17000.0), 25.0 / 3.6));
        assert!(!lift_overload(true, Some(17000.0), 15.0 / 3.6));
        assert!(!lift_overload(true, None, 30.0), "no trailer: never overloaded");
        assert!(!lift_overload(false, Some(30000.0), 30.0));
        assert!(truck_lift_refused(true, true) && !truck_lift_refused(false, true));
        assert!((1.0 / LIFT_RATE - 5.0).abs() < 1e-6);
    }


    // driving-controls-complete 8.4a DRV-02: c uses the range cvar, u the raw axis; value 1 or more acts like 0.01.
    #[test]
    fn hshifter_clutch_inputs() {
        let near = |x: f32, y: f32| (x - y).abs() < 1e-5;
        assert!(near(hshifter_clutch_input(0.7, 1.0), 0.7));
        assert!(near(hshifter_clutch_input(0.7, 0.5), 1.0));
        assert!(near(hshifter_clutch_input(0.1, 0.5), 0.0));
        assert_eq!(hshifter_clutch_brake_input(0.95, 0.0), 0.0);
        assert_eq!(hshifter_clutch_brake_input(0.95, -1.0), 0.0);
        assert!(near(hshifter_clutch_brake_input(0.95, 0.5), 0.9));
        assert!(near(hshifter_clutch_brake_input(0.995, 1.0), 0.5), "1 acts like 0.01");
        assert!(near(hshifter_clutch_brake_input(0.995, 5.0), 0.5));
        assert!(near(hshifter_clutch_brake_input(0.995, 0.005), 0.5), "d floors at 0.01");
        assert_eq!(hshifter_clutch_brake_input(0.4, 0.5), 0.0);
    }
}

#[cfg(test)]
mod batch5_tests {
    use super::*;

    fn inp(w: f32, s: f32, speed: f32, gear: i32) -> DirIn {
        DirIn { w, s, speed, gear, start_gear: 2, stop_to_neutral: false, driving: true }
    }

    // truck-physics-complete 4.10 rules 1 to 5 (the measured stop-and-reverse sequence, N8.3)
    #[test]
    fn s4_10_simple_direction_sequence() {
        let mut st = DirState { d: DIR_DRIVE, latch: false };
        // Moving in drive with S held: S never selects reverse.
        let o = simple_direction(st, &inp(0.0, 1.0, 4.0, 5));
        assert_eq!((o.state.d, o.target), (DIR_DRIVE, None));
        // The stop test makes the target neutral: D becomes 3. S held at the stop: no latch, no reverse.
        st = simple_direction(o.state, &DirIn { stop_to_neutral: true, ..inp(0.0, 1.0, 0.05, 5) }).state;
        assert_eq!(st.d, DIR_FWD_NEUTRAL);
        let o = simple_direction(st, &inp(0.0, 1.0, 0.0, 0));
        assert_eq!((o.state.d, o.state.latch, o.target), (DIR_FWD_NEUTRAL, false, None), "holding S through the stop does not reverse");
        // Release both: latch set, target neutral.
        let o = simple_direction(o.state, &inp(0.0, 0.0, 0.0, 0));
        assert!(o.state.latch);
        // Press S: reverse (-1), D 0, latch cleared.
        let o = simple_direction(o.state, &inp(0.0, 1.0, 0.0, 0));
        assert_eq!((o.state.d, o.state.latch, o.target), (DIR_REVERSE, false, Some(-1)));
        // Reverse: W is the brake; D stays 0 while in gear.
        let o = simple_direction(o.state, &inp(1.0, 0.0, 2.0, -1));
        assert_eq!((o.state.d, o.target), (DIR_REVERSE, None));
    }

    #[test]
    fn s4_10_direction_rules_3_to_5() {
        // Rule 3 and 4: from neutral D 2, W beats S.
        let o = simple_direction(DirState::default(), &inp(0.5, 0.5, 0.0, 0));
        assert_eq!((o.state.d, o.target), (DIR_DRIVE, Some(2)));
        let o = simple_direction(DirState::default(), &inp(0.0, 0.5, 0.0, 0));
        assert_eq!((o.state.d, o.target), (DIR_REVERSE, Some(-1)));
        // Rolling in D 3 with W returns to drive without a latch.
        let o = simple_direction(DirState { d: DIR_FWD_NEUTRAL, latch: false }, &inp(0.5, 0.0, 3.0, 0));
        assert_eq!((o.state.d, o.target), (DIR_DRIVE, Some(2)));
        // W and S both pressed: drive in D 2 and 3 (rule 3 first), reverse only in D 1 (RQ-TPB5-5).
        let o = simple_direction(DirState { d: DIR_FWD_NEUTRAL, latch: true }, &inp(0.5, 0.5, 0.0, 0));
        assert_eq!((o.state.d, o.target), (DIR_DRIVE, Some(2)));
        let o = simple_direction(DirState { d: DIR_REV_NEUTRAL, latch: true }, &inp(0.5, 0.5, 0.0, 0));
        assert_eq!((o.state.d, o.state.latch, o.target), (DIR_REVERSE, true, Some(-1)));
        // From reverse (D 1) W alone goes forward only through the latch.
        let o = simple_direction(DirState { d: DIR_REV_NEUTRAL, latch: false }, &inp(0.5, 0.0, 0.0, 0));
        assert_eq!((o.state.d, o.target), (DIR_REV_NEUTRAL, None));
        let o = simple_direction(DirState { d: DIR_REV_NEUTRAL, latch: true }, &inp(0.5, 0.0, 0.0, 0));
        assert_eq!((o.state.d, o.target), (DIR_DRIVE, Some(2)));
        // Not driving: W and S are ignored (the latch sets as both read zero).
        let o = simple_direction(DirState::default(), &DirIn { driving: false, ..inp(1.0, 0.0, 0.0, 0) });
        assert_eq!(o.state.d, DIR_NEUTRAL);
        assert!(dir_reversing(DIR_REVERSE) && dir_reversing(DIR_REV_NEUTRAL) && !dir_reversing(DIR_NEUTRAL));
        assert_eq!(DirState::default().d, DIR_NEUTRAL);
    }

    // truck-physics-complete 4.10 real automatic
    #[test]
    fn s4_10_real_automatic_direction() {
        assert_eq!(real_automatic_direction(DIR_NEUTRAL, R_NEUTRAL, 0.0, 2, false), (DIR_NEUTRAL, Some(0)));
        assert_eq!(real_automatic_direction(DIR_NEUTRAL, R_DRIVE, 0.5, 2, false), (DIR_DRIVE, Some(2)));
        assert_eq!(real_automatic_direction(DIR_REV_NEUTRAL, R_REVERSE, 0.5, 2, false), (DIR_REVERSE, Some(-1)));
        assert_eq!(real_automatic_direction(DIR_NEUTRAL, R_REVERSE, 0.5, 2, false), (DIR_NEUTRAL, None), "D 2 with R reverse stays");
        assert_eq!(real_automatic_direction(DIR_DRIVE, R_DRIVE, 0.0, 2, true).0, DIR_NEUTRAL, "a Neutral press sets D to 2");
    }
}
