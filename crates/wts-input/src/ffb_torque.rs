//! Steering-wheel force feedback: the torque chain of the stock game, as
//! specified in `force-feedback.md` (rule ids FF-nn below).
//!
//! Centering, damping and the six vibration effects are summed in software
//! at 120 Hz into ONE constant force. `c_ff_gain` multiplies that final
//! output once (FF-60); the six effect gains are applied to their own effect
//! only (this corrects `options-complete.md` 13.9). All math is `f32`, no
//! allocation after construction (the output curve table is borrowed).
//!
//! Still open, not built (stubs cite the id): O1 (second axle list), O2
//! (`c_ff_enabled`), O3 (vibration record setter, gamepad `c_vff_*` slots),
//! O5 (device timer thread), O7 (start flag on a changed value), RUN ffb-1
//! to ffb-3 (axis force N, which tire-force component is sideways, bump
//! value). The effect inputs of FF-25 are filled by the game layer; the hook
//! is `WheelFfb::push_record` (play.rs wiring is outside this crate).

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Device update period, FF-4 (microseconds).
pub const UPDATE_PERIOD_US: u32 = 8333;
/// "none" for the resolution estimate, FF-29.
pub const NONE: f32 = f32::MAX;

fn sgn(x: f32) -> f32 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Profile settings read when the driver starts, FF-10. Stock defaults in
/// [`Default`]; a missing setting is 0 in the stock reader, so callers that
/// parse a profile start from `Settings::zero()`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub gain: f32,
    pub hi_spd: f32,
    pub lo_spd: f32,
    pub fricton: f32,
    pub engine: f32,
    pub surface: f32,
    pub bumps: f32,
    pub collis: f32,
    pub gearbox: f32,
    pub undrstr: f32,
    pub assist: f32,
    /// `c_jisteer`: invert when >= 0.5.
    pub jisteer: f32,
    pub steer_dz: f32,
    pub steer_func: f32,
}

impl Settings {
    pub const fn zero() -> Self {
        Settings { gain: 0.0, hi_spd: 0.0, lo_spd: 0.0, fricton: 0.0, engine: 0.0, surface: 0.0, bumps: 0.0, collis: 0.0, gearbox: 0.0, undrstr: 0.0, assist: 0.0, jisteer: 0.0, steer_dz: 0.0, steer_func: 0.0 }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings { gain: 5.0, hi_spd: 1.0, lo_spd: 0.5, fricton: 0.5, engine: 0.0, surface: 0.2, bumps: 1.0, collis: 1.0, gearbox: 0.32, undrstr: 0.5, assist: 0.5, jisteer: 0.0, steer_dz: 0.0, steer_func: 0.0 }
    }
}

/// Steering geometry, FF-11 (fixed per chassis class) plus FF-12 and FF-21.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub pressure: f32,
    pub angle_a: f32,
    pub angle_b: f32,
    pub kingpin_offset: f32,
    pub tire_radius: f32,
    pub tire_width: f32,
    pub k_off: f32,
    pub k_on: f32,
    /// Reference speed, km/h.
    pub v_ref: f32,
    pub friction_scale: f32,
    /// `S_max`, radians.
    pub max_steer: f32,
    /// Wheelbase `L`, meters.
    pub wheelbase: f32,
    /// Half track `h`, meters.
    pub half_track: f32,
}

impl Geometry {
    /// Any suspension class except `standard` and `sport`.
    pub fn truck(max_steer_deg: f32, wheelbase: f32, half_track: f32) -> Self {
        Geometry { pressure: 9.0, angle_a: 2f32.to_radians(), angle_b: 7.5f32.to_radians(), kingpin_offset: 0.134, tire_radius: 0.5017, tire_width: 0.315, k_off: 23.1, k_on: 6649.0, v_ref: 90.0, friction_scale: 1.0, max_steer: max_steer_deg * PI / 180.0, wheelbase, half_track }
    }

    /// Suspension class `standard` or `sport`.
    pub fn car(max_steer_deg: f32, wheelbase: f32, half_track: f32) -> Self {
        Geometry { pressure: 4.0, angle_a: 4f32.to_radians(), angle_b: 11f32.to_radians(), kingpin_offset: 0.06, tire_radius: 0.316, tire_width: 0.205, k_off: 16.1, k_on: 1000.0, v_ref: 150.0, friction_scale: 0.5, max_steer: max_steer_deg * PI / 180.0, wheelbase, half_track }
    }
}

/// One vibration effect input of FF-25.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EffectInput {
    pub magnitude: f32,
    /// Microseconds.
    pub period_us: f32,
    /// Microseconds (collision and bump only).
    pub duration_us: f32,
    /// Rises by one per new event (collision and bump only).
    pub counter: u32,
}

pub const ENGINE: usize = 0;
pub const SURFACE: usize = 1;
pub const COLLISION: usize = 2;
pub const BUMP: usize = 3;
pub const GEARBOX: usize = 4;
pub const UNDERSTEER: usize = 5;

/// The parameter record of FF-22 to FF-25, filled once per rendered frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Record {
    /// |forward speed| x 3.6.
    pub speed_kmh: f32,
    pub engine_running: bool,
    /// Steered axle is powered (`powered_axle`).
    pub powered: bool,
    /// `P_i`, FF-22.
    pub p: [f32; 2],
    /// `W_i`, vertical load in newtons.
    pub w: [f32; 2],
    /// `mu_i`, weather grip x surface friction.
    pub mu: [f32; 2],
    /// FF-24.
    pub assist_on: bool,
    pub assist_target: f32,
    pub effects: [EffectInput; 6],
}

/// Filter states of FF-29b: fast and slow low-passes of `P` and `W`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Filters {
    pub p_fast: [f32; 2],
    pub p_slow: [f32; 2],
    pub w_fast: [f32; 2],
    pub w_slow: [f32; 2],
}

/// Wheel angle of one update, FF-29.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Angles {
    pub theta: f32,
    pub theta_q: f32,
    pub d_theta: f32,
    pub d_q: f32,
}

/// State kept between torque ticks (FF-34, FF-43, FF-50, FF-52, FF-53).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TorqueState {
    /// Scrub anchor angle; `None` until the first tick (then theta_q).
    pub anchor: Option<f32>,
    pub hold: f32,
    pub hold_f: f32,
    pub pa: f32,
    pub scr: f32,
    pub fr_acc: f32,
    pub fr_f: f32,
    pub prev_rate: f32,
    pub t: f32,
}

impl Default for TorqueState {
    fn default() -> Self {
        TorqueState { anchor: None, hold: 0.0, hold_f: 0.0, pa: 0.0, scr: 0.0, fr_acc: 0.0, fr_f: 0.0, prev_rate: 0.0, t: 0.0 }
    }
}

/// FF-30: tire deflection (meters) under unfiltered load `w`.
pub fn tire_deflection(g: &Geometry, w: f32) -> f32 {
    let (r, wd) = (g.tire_radius, g.tire_width);
    0.01 * (0.1 * w).max(1.0).powf(0.85) * (0.0225 * 100.0 * wd + 0.63) / ((200.0 * r).powf(0.43) * (100.0 * wd).powf(0.7) * g.pressure.powf(0.6))
}

/// FF-31: scrub radius.
pub fn scrub_radius(g: &Geometry, defl: f32) -> f32 {
    g.kingpin_offset - (g.tire_radius - defl) * g.angle_b.tan()
}

/// FF-32: steering-rate blend.
pub fn rho(d_theta: f32, dt: f32) -> f32 {
    if dt > 1e-5 { (1.6370223 * d_theta.abs() / dt).clamp(0.0, 1.0) } else { 0.0 }
}

/// FF-33: aligning torque at quantized angle `theta_q`, with rate blend `rho`.
pub fn aligning_torque(g: &Geometry, rec: &Record, f: &Filters, theta_q: f32, rho: f32) -> f32 {
    let v = rec.speed_kmh;
    let mut sum = 0.0;
    for (i, s) in [1.0f32, -1.0].into_iter().enumerate() {
        let r = scrub_radius(g, tire_deflection(g, rec.w[i]));
        let delta = if theta_q.abs() < 1e-5 {
            0.0
        } else if theta_q.abs() <= 1.5707864 {
            (g.wheelbase / (g.wheelbase / theta_q.tan() - s * g.half_track)).atan()
        } else {
            sgn(theta_q) * FRAC_PI_2
        };
        let wl = lerp(f.w_fast[i], f.w_slow[i], rho) * r;
        let force = if rec.powered { 0.0 } else { lerp(f.p_fast[i], f.p_slow[i], rho) * r * s };
        sum += force + delta.cos() * s * wl * g.angle_a.sin() - delta.sin() * wl * g.angle_b.sin();
    }
    (0.2 * v).clamp(0.0, 1.0) * sum
}

/// FF-34: standing scrub torque. Returns (`M_s`, new anchor).
pub fn scrub_torque(g: &Geometry, rec: &Record, theta_q: f32, d_q: f32, anchor: Option<f32>) -> (f32, f32) {
    let v = rec.speed_kmh;
    let mut gg = anchor.unwrap_or(theta_q);
    if d_q > 0.0 {
        gg = gg.max(theta_q - 0.0349066);
    }
    if d_q < 0.0 {
        gg = gg.min(theta_q + 0.0349066);
    }
    let vp = if v < 0.3 { 0.0 } else { v };
    let u = (0.2 * vp).clamp(0.0, 1.0);
    gg = (1.0 - u) * gg + u * theta_q;
    let e = (28.64789 * (gg - theta_q)).clamp(-1.0, 1.0);
    let mut weight = e.powi(5);
    if (gg - theta_q) * d_q > 0.0 {
        weight = 0.0;
    }
    if weight.abs() <= 1e-6 {
        return (0.0, gg);
    }
    let (rad, wd) = (g.tire_radius, g.tire_width);
    let mut total = 0.0;
    for i in 0..2 {
        let defl = tire_deflection(g, rec.w[i]);
        let r = scrub_radius(g, defl);
        let cw = (100.0 * defl / (200.0 * rad)).powf(0.557) * 400.0 * rad;
        let cl = (1.0 - (-12270.0 * defl).exp()) * 100.0 * wd;
        let mut integral = 0.0f32;
        let mut x = -cw / 2.0 + 3.05;
        while x < cw / 2.0 {
            let mut y = 3.05 - (cl / 2.0 + 100.0 * r);
            while y < cl / 2.0 - 100.0 * r {
                integral += (x * x + y * y).sqrt() * (cw.powi(4) / 16.0 - x.powi(4)) * 6.1 * 6.1;
                y += 6.1;
            }
            x += 6.1;
        }
        total += 20.0 * (0.1 * rec.w[i]).max(1.0) / (cl * cw.powi(5)) * rec.mu[i] * (0.6 * (-0.46003 * v).exp() + 0.3176) * integral;
    }
    (0.01 * weight * total, gg)
}

#[allow(clippy::too_many_arguments)]
/// FF-41 to FF-43: centering feel from kingpin torque `m`; updates `pa` and
/// `scr` in `st`. `anchor` is the scrub anchor after FF-34.
pub fn centering_feel(st: &mut TorqueState, set: &Settings, g: &Geometry, rec: &Record, m: f32, a: &Angles, anchor: f32, dt: f32) -> f32 {
    let v = rec.speed_kmh;
    let fr = v.min(g.v_ref) / g.v_ref;
    let c = set.lo_spd + (set.hi_spd - set.lo_spd) * fr;
    let t = if !rec.engine_running {
        let b = (0.1388889 * v).clamp(0.0, 1.0);
        let u = (2.864789 * (a.theta_q - st.hold_f).abs()).clamp(0.0, 1.0);
        let t = (m / g.k_off) * ((3.0 * u * u - 2.0 * u * u * u) * b + (1.0 - b)) * (0.2777778 * v).clamp(0.0, 1.0).max(0.1) * if c > 0.0 { 1.0 } else { 0.0 };
        t.clamp(-1.0, 1.0)
    } else {
        let th = a.theta_q - lerp(anchor, st.hold_f, (0.2 * v).clamp(0.0, 1.0));
        let z = if th * a.d_q <= 0.0 {
            let q = th.abs().min(0.17453292);
            let q2 = q * q * (98.48418 - q * 32.82806 * 11.459155);
            0.05 * q2 * q2.sqrt()
        } else {
            0.0
        };
        st.scr += dt / (dt + 0.01) * (z - st.scr);
        let n = (st.scr + m.abs() / g.k_on).clamp(0.0, 1.0);
        let p1 = (0.257045 * (49.90176 * n + 1.0000013).ln()).powf(0.89 - 0.39 * (11.459155 * th.abs()).clamp(0.0, 1.0));
        let p2 = (0.151551 * (379.39572 * n + 1.0000002).ln()).powf(1.9 - 1.1 * (0.1 * v).clamp(0.0, 1.0));
        ((p2 + (p1 - p2) * fr) * sgn(m) * c).clamp(-1.0, 1.0)
    };
    let mut t = t;
    if st.pa * t < -0.01 {
        t = 0.0;
        st.scr = 0.0;
    }
    st.pa += dt / (dt + 0.01) * (t - st.pa);
    st.pa
}

#[allow(clippy::too_many_arguments)]
/// FF-35 to FF-53: one torque tick. Returns the steering torque value `T`
/// (unitless, before the effects); all kept state is in `st`.
pub fn torque_tick(st: &mut TorqueState, set: &Settings, g: &Geometry, rec: &Record, f: &Filters, res: f32, a: &Angles, dt: f32) -> f32 {
    let v = rec.speed_kmh;
    let fr = v.min(g.v_ref) / g.v_ref;
    let rho = rho(a.d_theta, dt);
    let m_a = aligning_torque(g, rec, f, a.theta_q, rho);
    let (m_s, anchor) = scrub_torque(g, rec, a.theta_q, a.d_q, st.anchor);
    st.anchor = Some(anchor);
    let mut m = m_a + m_s;
    if m.abs() < 0.1 {
        m = 0.0;
    }
    let pa = centering_feel(st, set, g, rec, m, a, anchor, dt);

    // FF-50 friction
    let rate = a.d_theta / dt;
    st.fr_acc -= rate - st.prev_rate;
    st.prev_rate = rate;
    let k = if res >= NONE { 10.0 } else { (10000.0 * res).clamp(1.0, 10.0) };
    st.fr_f += dt / (k / 120.0 + dt) * (st.fr_acc - st.fr_f);
    let gain = if rec.engine_running { set.lo_spd + (set.hi_spd - set.lo_spd) * (3.0 * fr * fr - 2.0 * fr * fr * fr) } else { 1.0 };
    let mut fric = st.fr_f * (2.5 + 1.5 * fr) * g.friction_scale * gain * set.fricton;
    if fric.abs() < 1e-5 {
        fric = 0.0;
    }

    // FF-51 assist
    let mut assist = 0.0;
    if rec.assist_on {
        assist = dt / (k / 120.0 + dt) * (rec.assist_target - a.theta / g.max_steer) * set.assist * 40.0;
        if assist.abs() < 1e-5 {
            assist = 0.0;
        }
    }

    // FF-52 hold angle
    let m0 = aligning_torque(g, rec, f, 0.0, 0.0);
    if m.abs() >= 10.0 || (a.d_q / dt).abs() >= 0.0349066 || v <= 5.0 {
        if m0.abs() < 10.0 {
            st.hold = 0.0;
        }
    } else {
        st.hold = if m.abs() < m0.abs() { a.theta_q } else { 0.0 };
    }
    st.hold_f += dt / (dt + 0.133) * (st.hold - st.hold_f);

    // FF-53
    st.t += dt / (dt + 0.04) * ((fric + pa + assist) - st.t);
    st.t
}

/// FF-28 and FF-29: normalized axis reading `x` (-1..1, raw axis / 65,535)
/// to wheel angle theta (radians).
pub fn wheel_angle(set: &Settings, g: &Geometry, x: f32) -> f32 {
    let mut x = x.clamp(-1.0, 1.0);
    if set.jisteer >= 0.5 {
        x = -x;
    }
    let (d, a) = (set.steer_dz, x.abs());
    let y = if 1.0 - d < 1e-5 || a <= d {
        0.0
    } else if a < 1.0 {
        (a - d) / (1.0 - d)
    } else {
        1.0
    };
    let y = y.powf(1.0 + 0.5 * set.steer_func) * sgn(x);
    -(y * g.max_steer)
}

/// Truncation toward zero to millirad, FF-29.
pub fn quantize(theta: f32) -> f32 {
    (theta * 1000.0).trunc() / 1000.0
}

/// FF-64: device curve.
pub fn device_curve(v: f32, lut: &[f32]) -> f32 {
    let a = v.abs();
    if lut.len() >= 2 {
        let p = (lut.len() - 1) as f32 * a;
        let i = (p.trunc() as usize).min(lut.len() - 1);
        let j = (i + 1).min(lut.len() - 1);
        lut[i] + (p - i as f32) * (lut[j] - lut[i])
    } else {
        a
    }
}

/// FF-60: output value from the mixed value `v` (-1..1).
pub fn output_value(v: f32, lut: &[f32], gain: f32, fade: f32) -> f32 {
    let o = ((1000.0 * sgn(v) * device_curve(v, lut) * gain * fade).trunc() / 1000.0).clamp(-10.0, 10.0);
    if o.is_nan() { 0.0 } else { o }
}

/// The DirectInput constant-force effect of FF-65.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConstantForce {
    pub size: u32,
    pub flags: u32,
    pub duration: u32,
    pub direction: i32,
    pub magnitude: i32,
}

/// FF-65: `n_force` is the axis' reported maximum force in newtons (0 means
/// unreported: 10). `duration_us` 0 is infinite.
pub fn constant_force(o: f32, n_force: f32, duration_us: u32) -> ConstantForce {
    let n = if n_force == 0.0 { 10.0 } else { n_force };
    let mag = ((o * 10000.0 / n).trunc() as i32).clamp(-10000, 10000);
    ConstantForce { size: 80, flags: 0x12, duration: if duration_us == 0 { u32::MAX } else { duration_us }, direction: 10000, magnitude: mag }
}

/// FF-25 gearbox grind input (options-complete 13.9 item 4; stock range 900, exponent 0.5,
/// period exponent 0.75, periods 44,000 (min) to 350,000 (max) us). Returns the magnitude and,
/// when `g` > 0, the new period; with `g` <= 0 the magnitude is 0 and the period stays as it was.
pub fn grind_input(g: f32, range: f32, exponent: f32, period_exponent: f32, min_period: f32, max_period: f32) -> (f32, Option<i32>) {
    if g <= 0.0 {
        return (0.0, None);
    }
    let a = (g.min(range) / range).powf(exponent);
    (a, Some((a.powf(period_exponent) * (min_period - max_period) + max_period) as i32))
}

/// What one update returns.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Output {
    /// FF-60 output value `O`.
    pub o: f32,
    /// Steering torque value `T` (FF-53).
    pub torque: f32,
    pub theta: f32,
    pub theta_q: f32,
}

/// The device layer of one wheel: everything that persists between the 120 Hz
/// updates.
#[derive(Debug, Clone, Copy)]
pub struct WheelFfb {
    /// FF-61 fade-in timer.
    pub timer: f32,
    prev: Option<(f32, f32)>,
    /// FF-29 resolution estimate.
    pub res: f32,
    pub st: TorqueState,
    pub filt: Filters,
    rec: Record,
    v_prev: f32,
    dt_prev: f32,
    pub phase: [f32; 6],
    /// Remaining time of collision and bump, microseconds.
    pub remaining: [f32; 2],
    last_counter: [u32; 2],
    last: Output,
}

impl Default for WheelFfb {
    fn default() -> Self {
        Self::new()
    }
}

fn blend(a: &mut [f32; 2]) {
    let e = (a[0] - a[1]).abs();
    if e < 1.0 {
        let mean = (a[0] + a[1]) / 2.0;
        a[0] = (a[0] - mean) * e + mean;
        a[1] = (a[1] - mean) * e + mean;
    }
}

impl WheelFfb {
    /// FF-5: start with a 1.0 s fade-in and zero filter states.
    pub fn new() -> Self {
        WheelFfb { timer: 1.0, prev: None, res: NONE, st: TorqueState::default(), filt: Filters::default(), rec: Record::default(), v_prev: 0.0, dt_prev: 0.0, phase: [0.0; 6], remaining: [0.0; 2], last_counter: [0; 2], last: Output::default() }
    }

    /// FF-26 and FF-29b: take a new game record; `dt_g` is the time since the
    /// previous record. The unfiltered record is kept for FF-30.
    #[allow(clippy::needless_range_loop)]
    pub fn push_record(&mut self, rec: &Record, dt_g: f32) {
        let mut p = rec.p;
        let mut w = rec.w;
        let accel = if self.dt_prev > 1e-5 { ((rec.speed_kmh - self.v_prev) / self.dt_prev).clamp(-10.0, 0.0) } else { 0.0 };
        let fade = 1.0 - 0.1 * accel.abs();
        p[0] *= fade;
        p[1] *= fade;
        blend(&mut p);
        blend(&mut w);
        let t = if rec.engine_running { 0.08 } else { 0.2 };
        let kf = dt_g / (t + dt_g);
        let ks = dt_g / (dt_g + 0.538);
        for i in 0..2 {
            self.filt.p_fast[i] += kf * (p[i] - self.filt.p_fast[i]);
            self.filt.p_slow[i] += ks * (p[i] - self.filt.p_slow[i]);
            self.filt.w_fast[i] += kf * (w[i] - self.filt.w_fast[i]);
            self.filt.w_slow[i] += ks * (w[i] - self.filt.w_slow[i]);
        }
        self.rec = *rec;
    }

    /// One 120 Hz device update (FF-27 to FF-64). `x` is the bound axis
    /// reading / 65,535, `dt` seconds since the previous update. An update
    /// less than 0.001 s after the last one does nothing (FF-4).
    #[allow(clippy::needless_range_loop)]
    pub fn update(&mut self, set: &Settings, g: &Geometry, lut: &[f32], x: f32, dt: f32) -> Output {
        if dt < 0.001 {
            return self.last;
        }
        let theta = wheel_angle(set, g, x);
        let theta_q = quantize(theta);
        let (tp, tqp) = self.prev.unwrap_or((theta, theta_q));
        let a = Angles { theta, theta_q, d_theta: theta - tp, d_q: theta_q - tqp };
        self.prev = Some((theta, theta_q));
        if a.d_theta.abs() > 1e-5 && a.d_theta.abs() < self.res {
            self.res = a.d_theta.abs();
        }
        let rec = self.rec;
        let t = torque_tick(&mut self.st, set, g, &rec, &self.filt, self.res, &a, dt);
        self.v_prev = rec.speed_kmh;
        self.dt_prev = dt;

        // FF-62 effects
        let gains = [set.engine, set.surface, set.collis, set.bumps, set.gearbox, set.undrstr];
        let mut sum = 0.0;
        for k in 0..6 {
            let e = rec.effects[k];
            // force-feedback.md G5 [code]: silent (period 0, |magnitude| < 1e-6, or engine flag off) is
            // tested first. Value 0, phase 0; collision and bump skip their whole block, so their
            // last-seen counter and remaining time stay as they were (a trigger that arrives while silent
            // is not consumed).
            if e.period_us == 0.0 || e.magnitude.abs() < 1e-6 || (k == ENGINE && !rec.engine_running) {
                self.phase[k] = 0.0;
                continue;
            }
            let timed = k == COLLISION || k == BUMP;
            if timed {
                let s = k - COLLISION;
                if e.counter != self.last_counter[s] {
                    self.last_counter[s] = e.counter;
                    self.phase[k] = 0.0;
                    self.remaining[s] = e.duration_us;
                }
                // G5: with no time left the value is 0 and phase and remaining are kept.
                if self.remaining[s] <= 0.0 {
                    continue;
                }
            }
            let ph = self.phase[k];
            let wave = match k {
                ENGINE | SURFACE | BUMP => (TAU * ph).sin(),
                GEARBOX => 2.0 * ph - 1.0,
                _ => {
                    if ph < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
            };
            let mut val = wave * e.magnitude * gains[k];
            if k == ENGINE {
                val *= 2.0 - 2.0 * t.abs().clamp(0.5, 1.0);
            }
            // G5: the value uses the phase from before the advance, then the time left drops.
            if timed {
                self.remaining[k - COLLISION] -= dt * 1_000_000.0;
            }
            sum += val;
            let mut np = ph + dt * 1_000_000.0 / e.period_us;
            if np >= 1.0 {
                np -= np.floor();
            }
            self.phase[k] = np;
        }
        let v = (t + sum).clamp(-1.0, 1.0);

        // FF-61 fade-in
        let fade = if self.timer > 0.0 {
            let f = 1.0 - self.timer;
            self.timer = (self.timer - dt).max(0.0);
            f
        } else {
            1.0
        };
        self.last = Output { o: output_value(v, lut, set.gain, fade), torque: t, theta, theta_q };
        self.last
    }
}
/// Stock device output tables (FF-64).
#[path = "ffb_lut.rs"]
pub mod ffb_lut;

#[cfg(test)]
#[path = "ffb_torque_tests.rs"]
mod tests;
