//! Steering input shaping: where the player's steering input becomes the
//! command record the truck reads once per frame (spec
//! `truck-physics-complete.md`, "Input shaping", rules IS-1 to IS-5, and 7.1).
//!
//! Settled rules only. Open items keep their stub:
//! - IS-5 `q` (a truck field, 0 until identified): passed in by the caller,
//!   default 0 (`[open]`, meaning not identified).
//! - IS-6 axis dead zones and pedal curves: not in this routine; the wheel
//!   dead zone and curve belong to the device layer (`[RUN IN-2]` for the
//!   throttle dead-zone remap). Nothing here applies them.
//! - Which setting is which of the three flags and `F_ac`: `[RUN IN-1]`.

/// The four `steering_sensitivity_multiplier_*` style fields of 7.1 plus the
/// clamp. Stock: 1.25 at rest, 0.5 at 100 km/h, floor 0.25, ceiling 10.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedTable {
    pub m0: f32,
    pub m100: f32,
    pub m_min: f32,
    pub m_max: f32,
}

impl Default for SpeedTable {
    fn default() -> Self {
        SpeedTable { m0: 1.25, m100: 0.5, m_min: 0.25, m_max: 10.0 }
    }
}

/// IS-1 / 7.1: `clamp(m0 + (v_kmh / 100) * (m100 - m0), m_min, m_max)`.
/// `speed_ms` is the forward speed in m/s; its sign is ignored. Linear in
/// speed and continues past 100 km/h until the clamp.
pub fn steering_scale(speed_ms: f32, t: &SpeedTable) -> f32 {
    let v = (speed_ms * 3.6).abs();
    (v * 0.01 * (t.m100 - t.m0) + t.m0).clamp(t.m_min, t.m_max)
}

/// IS-1 / 7.2: 1 when the vehicle mass is above 4000, else 2.
pub fn light_vehicle_factor(mass: f32) -> f32 {
    if mass > 4000.0 { 1.0 } else { 2.0 }
}

/// Settings read when the driver starts (names by role; which stock setting
/// is which flag is `[RUN IN-1]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SteerSettings {
    /// Relative steering sensitivity (stock 0.4).
    pub s_r: f32,
    /// Absolute steering sensitivity (stock 2.4).
    pub s_a: f32,
    /// `F_mouse`: the steering axis is relative (accumulating).
    pub f_mouse: bool,
    /// `F_rate`: the truck steers by rate toward the direction.
    pub f_rate: bool,
    /// `F_ac`: self-centering (`g_steer_autocenter`, `[RUN IN-1]`).
    pub f_ac: bool,
    /// Non-linearity setting `n` (exponent `1 + n / 2`).
    pub n: f32,
    pub table: SpeedTable,
}

impl Default for SteerSettings {
    fn default() -> Self {
        SteerSettings {
            s_r: 0.4,
            s_a: 2.4,
            f_mouse: false,
            f_rate: false,
            f_ac: false,
            n: 0.0,
            table: SpeedTable::default(),
        }
    }
}

/// One frame of raw input.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SteerInput {
    /// Absolute axis (used when `f_mouse` is off).
    pub abs_axis: f32,
    /// Relative axis delta (used when `f_mouse` is on).
    pub rel_axis: f32,
    /// The driver's second input `k` (keyboard).
    pub key: f32,
    /// |forward speed| source, m/s.
    pub speed_ms: f32,
    pub mass_kg: f32,
    /// IS-5 `q`: the truck's launch value (0 in normal play); a parameter.
    pub q: f32,
    /// The axis-mode object's mode field; 2 skips the relative branch (IS-3).
    pub axis_mode: i32,
}

/// The command record handed to the truck (IS-5), plus the shaped steering
/// value `st`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SteerCommand {
    pub st: f32,
    pub direction: f32,
    pub rate: f32,
    pub centering_rate: f32,
    pub key: f32,
    pub extra: f32,
    pub scale: f32,
}

/// IS-3: the relative-axis accumulator step, `b` from the speed in km/h.
pub fn relative_step(acc: f32, axis: f32, speed_kmh: f32, s_a: f32) -> f32 {
    let b = if speed_kmh >= 60.0 { 0.0006 } else { 0.0006 + 0.00001 * (60.0 - speed_kmh) };
    (acc + (2.0 * b * s_a + b) * axis).clamp(-1.0, 1.0)
}

/// IS-4: `sign(a) * |a|^(1 + 0.5 n)`, 0 when `a` is 0.
pub fn curve(a: f32, n: f32) -> f32 {
    if a == 0.0 {
        return 0.0;
    }
    a.abs().powf(1.0 + 0.5 * n).copysign(a)
}

/// IS-1 to IS-5 in one call. `acc` is the relative accumulator, updated in
/// place (only the relative branch changes it).
pub fn shape_steering(s: &SteerSettings, inp: &SteerInput, acc: &mut f32) -> SteerCommand {
    let v = (inp.speed_ms * 3.6).abs();
    let scale = steering_scale(inp.speed_ms, &s.table);
    let ml = light_vehicle_factor(inp.mass_kg);

    // IS-2 / IS-3 / IS-4: the steering value.
    let mut st = if !s.f_mouse {
        inp.abs_axis.clamp(-1.0, 1.0)
    } else if inp.axis_mode == 2 {
        0.0
    } else {
        *acc = relative_step(*acc, inp.rel_axis, v, s.s_a);
        curve(*acc, s.n)
    };

    // IS-5: the command record.
    let raw_key = inp.key;
    let mut key = raw_key;
    let (direction, rate, centering_rate);
    if !s.f_rate {
        if key.abs() < 0.01 {
            key = 0.0;
        }
        direction = st;
        rate = s.s_a;
        centering_rate = 0.0;
    } else {
        let before = st;
        if st.abs() < 0.01 {
            st = 0.0;
        }
        if key.abs() < 0.001 {
            key = 0.0;
        }
        direction = if st == 0.0 { 0.0 } else { 1.0f32.copysign(st) };
        rate = ((1.0 + inp.q) * ml * scale * (s.s_r * before)).abs();
        centering_rate = if s.f_ac { s.s_r * scale * ml } else { 0.0 };
    }
    SteerCommand {
        st,
        direction,
        rate,
        centering_rate,
        key,
        extra: (0.33 * raw_key * scale).abs(),
        scale,
    }
}
