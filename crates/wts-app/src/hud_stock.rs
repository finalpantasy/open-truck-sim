//! Rule cites (hud-complete.md): the driving HUD is the map block, job card, finances and damage sections, so this
//! file implements hud-complete.md 4, 5 and 6 through the numbered rules cited on its functions, and the oracle-table
//! corrections of hud-complete.md 8.
//! What stock's driving HUD shows, as plain rules (behavior spec `wts-re/specs/hud-driving.md`, sections cited per
//! function). `ui/adviser.rs` draws the units; this file decides their texts, colours and sizes. Nothing here
//! allocates: every text goes into a caller's fixed buffer.
//!
//! The simulation values the HUD needs and does not own (fuel, damage, fatigue from the rules hook; the job's signed
//! minutes from the job lane) are handed in through [`feed`] from any thread.

use std::fmt::Write;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};

/// km/h to mph.
pub const MPH: f32 = 1.0 / 1.609_344;
/// `clr_white` and `clr_red` as RGBA (the UI files write `FFFFFFFF` and ABGR `FF4C4CFC`).
pub const WHITE: [u8; 4] = [255, 255, 255, 255];
pub const RED: [u8; 4] = [0xFC, 0x4C, 0x4C, 255];

/// Options a fresh profile starts with (`options.md`); no options screen feeds them to the HUD yet.
/// `g_hud_speed_warning`: 0, the warning on with no tolerance.
pub const SPEED_WARNING: i32 = 0;
/// `g_time_zones`: 0, base time and no zone name (2.5).
pub const TIME_ZONES: u8 = 0;
/// `g_adviser_eta`: 1, to the final destination (2.4).
pub const ETA_MODE: u8 = 1;
/// `g_gps_navigation` ("Show navigation line"): 3.
pub const GPS_NAVIGATION: u8 = 3;
/// 2.9 and A.4: the tachometer's gear names write "A<n>" exactly when `g_trans` is 0 (Simple Automatic) or 3 (Real
/// Automatic), the two modes that use the automatic gearbox; 1 (Sequential) and 2 (H-Shifter) write plain numbers.
pub fn auto_prefix(g_trans: u32) -> bool {
    matches!(g_trans.min(3), 0 | 3)
}

/// The limit sign (hud-complete.md 4.2): the widget's cached number. The HUD does not look at lanes or roads: it reads
/// the truck's per-frame limit L (m/s), the one the speeding offence uses, written by the enforcement lane
/// (`feed::limit`): -1 on a matched lane flagged with no limit, 0 with no lane match.
#[derive(Debug, Clone, Copy)]
pub struct LimitSign {
    /// The widget's cache: -1 when built (4.2 start value), else the last number sent.
    cache: i64,
}

impl Default for LimitSign {
    fn default() -> Self {
        LimitSign { cache: -1 }
    }
}

impl LimitSign {
    /// 4.2: hand in L (m/s) once a frame. N = floor(L x 3.6 x F + 0.5); L < 0 or N equal to the cache changes nothing;
    /// else the cache becomes N (0 hides the sign).
    pub fn update(&mut self, l_mps: f32, factor: f32) {
        let n = i64::from(display_speed(l_mps, factor));
        if l_mps < 0.0 || n == self.cache {
            return;
        }
        self.cache = n;
    }

    /// The number on the sign, or None while it is hidden (cache 0 or -1). The speeding colour blends only while shown.
    pub fn shown(&self) -> Option<u32> {
        (self.cache > 0).then_some(self.cache as u32)
    }
}

/// The display unit factor of 2.6: 1 for km/h, the mph factor for mph.
pub fn unit_factor(metric: bool) -> f32 {
    if metric { 1.0 } else { MPH }
}

/// 2.6: a speed in m/s as the readout shows it: |v| x 3.6 x factor + 0.5, floored.
pub fn display_speed(mps: f32, factor: f32) -> u32 {
    (mps.abs() * 3.6 * factor + 0.5).floor().max(0.0) as u32
}

/// 2.6: the byte of a weight: floor(x x 255 + 0.5) in 0..255, then at most 127 below one half and at least 128 from it.
fn weight_byte(x: f32) -> u32 {
    let b = (x * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u32;
    if x < 0.5 { b.min(127) } else { b.max(128) }
}

/// 2.6: per-channel byte blend from `a` toward `b` with weight `t` (not clamped first).
pub fn blend(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let (fb, fa) = (weight_byte(t), weight_byte(1.0 - t));
    std::array::from_fn(|c| (u32::from(a[c]) * fa / 255 + u32::from(b[c]) * fb / 255).min(255) as u8)
}

/// hud-complete.md 4.3: the speed text's colour from the truck's speed `mps` (m/s). `warning` is `g_hud_speed_warning`
/// (negative: off); `limit` the sign's number N (none: the sign is hidden, no warning). Active when
/// (warning + N) < trunc(F x |v| x 3.6), the TRUNCATED speed; the ramp t = (F x v_kmh - (warning + N)) / (F x 8.04672)
/// uses the UNROUNDED speed and is not clamped.
pub fn speed_colour(mps: f32, limit: Option<u32>, warning: i32, factor: f32) -> [u8; 4] {
    speed_colour_kmh(mps.abs() * 3.6, limit, warning, factor)
}

/// [`speed_colour`] from the unrounded speed in km/h (the oracle tables feed km/h directly).
pub fn speed_colour_kmh(v_kmh: f32, limit: Option<u32>, warning: i32, factor: f32) -> [u8; 4] {
    let Some(limit) = limit.filter(|_| warning >= 0) else { return WHITE };
    let threshold = i64::from(limit) + i64::from(warning);
    if threshold >= (factor * v_kmh) as i64 {
        return WHITE;
    }
    let t = (factor * v_kmh - threshold as f32) / (factor * 8.046_72);
    blend(WHITE, RED, t)
}

/// hud-complete.md 2: a widget background's colour: elements base+1 (ids 1001, 4001, 5001, 7001, ...) take
/// `g_adviser_alpha` (clamped to 0..1) times the file's alpha; every other element keeps its own colour.
pub fn panel_colour(id: i32, file: [u8; 4], adviser_alpha: f32) -> [u8; 4] {
    if id % 1000 != 1 {
        return file;
    }
    let a = (f32::from(file[3]) * adviser_alpha.clamp(0.0, 1.0)).round() as u8;
    [file[0], file[1], file[2], a]
}

/// hud-complete.md 4.6: the map's bottom edge, design units (y up). With the strip shown it is the strip's top:
/// b 15 + clamp(text height, 27, 55); with the strip hidden it is 20 (strip b + 5). The zoom row moves by the same amount.
pub fn map_bottom(strip_text_height: Option<f32>) -> f32 {
    match strip_text_height {
        Some(h) => 15.0 + h.clamp(27.0, 55.0),
        None => 20.0,
    }
}

/// hud-complete.md 4.6: the ETA strip's text after its icon: "<arrival clock>; <time left>; <distance> <unit>".
/// `now_min` game minutes, `left_s` and `metres` the GPS route's shown pair (consumed, not recomputed), `miles` from
/// `g_mph`, `clock24` from `g_clock_24`. Minutes and km round half up; the distance is km first, then x F, truncated.
pub fn write_strip<W: Write>(out: &mut W, now_min: u64, left_s: f64, metres: f64, miles: bool, clock24: bool, zone: Option<&str>) {
    let left_min = round_minutes(left_s);
    write_clock(out, local_minutes(now_min + left_min, 0, TIME_ZONES), clock24, zone, TIME_ZONES);
    let _ = out.write_str(STRIP_SEPARATOR);
    write_minutes(out, left_min);
    let _ = write!(out, "{}{} {}", STRIP_SEPARATOR, wts_nav::gps::shown::strip_distance(metres, miles), if miles { "mi" } else { "km" });
}

/// hud-complete.md 6.1: money with the plus flag on, for the change display: "+$500", "-$350", "$0".
pub fn write_change<W: Write>(out: &mut W, change: i64, currency: &str) {
    if change > 0 {
        let _ = out.write_char('+');
    }
    crate::ui::status::amount(out, change, currency);
}

/// hud-complete.md 6.1: the finances row's balance part. State 1 shows the balance; a change of the balance starts
/// state 2 for 4.5 s, which shows the change (new balance minus the balance when state 2 began) in `clr_green` (>= 0)
/// or `clr_red`; another change during state 2 restarts the 4.5 s and keeps that base; at the end state 1.
#[derive(Clone, Copy, Debug, Default)]
pub struct Finances {
    base: i64,
    last: i64,
    /// µs left of state 2; 0 in state 1. None before the first frame (show: no change display).
    timer_us: Option<i64>,
}

/// What the finances row shows this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoneyShown {
    Balance(i64),
    /// The change, and whether it is a rise (`clr_green`) or a fall (`clr_red`).
    Change(i64, bool),
}

impl Finances {
    /// 4 500 000 µs [code, data constant].
    pub const CHANGE_US: i64 = 4_500_000;

    pub fn frame(&mut self, balance: i64, dt_us: i64) -> MoneyShown {
        let Some(timer) = self.timer_us.as_mut() else {
            *self = Finances { base: balance, last: balance, timer_us: Some(0) };
            return MoneyShown::Balance(balance);
        };
        if *timer > 0 {
            *timer -= dt_us;
            if *timer <= 0 {
                *timer = 0;
                self.base = self.last;
            }
        }
        if balance != self.last {
            if *timer <= 0 {
                self.base = self.last;
            }
            *timer = Self::CHANGE_US;
            self.last = balance;
        }
        if *timer > 0 {
            let change = balance - self.base;
            MoneyShown::Change(change, change >= 0)
        } else {
            MoneyShown::Balance(balance)
        }
    }
}

/// A colour as the UI's eight hex digits, alpha first (ABGR), which `ui::Assets::color` reads.
pub fn write_abgr<W: Write>(out: &mut W, c: [u8; 4]) {
    let _ = write!(out, "{:02X}{:02X}{:02X}{:02X}", c[3], c[2], c[1], c[0]);
}

/// 2.3: `g_pounds`: 0 kg and tonnes, 1 lb and long tons, 2 lb and short tons, 3 lb only (the USA profile).
pub fn weight_mode(metric: bool) -> u8 {
    if metric { 0 } else { 3 }
}

/// 2.3 and hud-complete.md 5.2: the job card's mass. Truncated, never rounded; m <= 0 writes nothing.
/// The spec leaves the number's text open (`%s`); a stock still on a job (run/hud-stock/pics/stock-right.png, 18 582 kg)
/// reads "40,966 lb": grouped by thousands, one space before the unit. Asked in re-questions.md.
pub fn write_mass<W: Write>(out: &mut W, kg: f32, mode: u8) {
    if kg <= 0.0 {
        return;
    }
    let lb = (f64::from(kg) * 2.204_622_5) as i64;
    let tons = |per_kg: f64| (f64::from(kg) * per_kg) as i64;
    let (n, unit) = match mode {
        0 if kg < 1000.0 => (kg as i64, "kg"),
        0 => (tons(0.001), "t"),
        1 if tons(9.842_064e-4) >= 1 => (tons(9.842_064e-4), "t"),
        2 if tons(1.102_311_3e-3) >= 1 => (tons(1.102_311_3e-3), "t"),
        _ => (lb, "lb"),
    };
    crate::ui::status::amount(out, n, "");
    let _ = write!(out, " {unit}");
}

/// 2.3 and 2.4: "H h M min" (hours unpadded, minutes not zero padded); at 59 minutes or fewer only the minutes.
pub fn write_minutes<W: Write>(out: &mut W, minutes: u64) {
    let _ = if minutes > 59 { write!(out, "{} h {} min", minutes / 60, minutes % 60) } else { write!(out, "{minutes} min") };
}

/// 2.3: the job card's time line from the signed whole minutes left: white without a sign while >= 0, red with "+" and
/// the minutes late below 0. Returns the colour.
pub fn write_job_time<W: Write>(out: &mut W, minutes_left: i64) -> [u8; 4] {
    if minutes_left >= 0 {
        write_minutes(out, minutes_left as u64);
        WHITE
    } else {
        let _ = out.write_char('+');
        write_minutes(out, minutes_left.unsigned_abs());
        RED
    }
}

/// 2.4: seconds to whole minutes, half up.
pub fn round_minutes(seconds: f64) -> u64 {
    (seconds.max(0.0) * (1.0 / 60.0) + 0.5).floor() as u64
}

/// 2.4: `g_adviser_eta`: 0 hidden, 1 final destination, 2 next checkpoint. The key steps 0 -> 1, 1 -> 2, 2 -> 1.
#[allow(dead_code)] // called by other lanes' hooks (see the module doc)
pub fn next_eta_mode(mode: u8) -> u8 {
    if mode == 1 { 2 } else { 1 }
}

/// 2.4: the strip shows with a route, `g_gps_navigation` >= 3 and `g_adviser_eta` not 0.
pub fn strip_shown(route: bool, gps_navigation: u8, eta_mode: u8) -> bool {
    route && gps_navigation >= 3 && eta_mode != 0
}

/// 2.4: separator between the strip's clock, time left and distance: the code literal (the stock shot read ": ", open).
pub const STRIP_SEPARATOR: &str = "; ";

/// 2.5: game minutes to the local minutes the clock writes: `g_time_zones` 0 is the base time, 1 or more adds the zone
/// offset (hours x 60), with a week added first so negative offsets stay positive.
pub fn local_minutes(base: u64, zone_hours: i32, time_zones: u8) -> u64 {
    if time_zones == 0 {
        return base;
    }
    (base as i64 + 10_080 + i64::from(zone_hours) * 60).max(0) as u64
}

/// 2.5: "<weekday> <h>:<mm> <am|pm>" (ATS) or "<weekday> <hh>:<mm>" (ETS2), then the zone name when `g_time_zones` > 1.
/// Weekday = (minutes / 1440) mod 7, 0 = Monday.
pub fn write_clock<W: Write>(out: &mut W, local: u64, metric: bool, zone: Option<&str>, time_zones: u8) {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let day = DAYS[((local / 1440) % 7) as usize];
    let (h, m) = ((local % 1440) / 60, local % 60);
    let _ = if metric {
        write!(out, "{day} {h}:{m:02}")
    } else {
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        write!(out, "{day} {h12}:{m:02} {}", if h < 12 { "am" } else { "pm" })
    };
    if let Some(z) = zone.filter(|z| time_zones > 1 && !z.is_empty()) {
        let _ = write!(out, " {z}");
    }
}

/// 3: the dial: (step rpm, full scale rpm, label divisor). Step 1000 with labels in thousands above 3500 rpm, else 500
/// in hundreds; ticks = ceil(limit / step) + 1, raised to an odd count; full scale = (ticks - 1) x step.
pub fn dial(rpm_limit: f32) -> (f32, f32, f32) {
    let (step, divisor) = if rpm_limit > 3500.0 { (1000.0, 1000.0) } else { (500.0, 100.0) };
    let mut ticks = (rpm_limit.max(0.0) / step).ceil() as u32 + 1;
    if ticks.is_multiple_of(2) {
        ticks += 1;
    }
    (step, (ticks - 1) as f32 * step, divisor)
}

/// 2.8: the fuel warning: v below 0.15, or the AdBlue left below 0.15 of its tank (only with an AdBlue tank).
#[allow(dead_code)] // called by other lanes' hooks (see the module doc)
pub fn fuel_warning(v: f32, tank_l: f32, adblue_tank_l: f32, adblue_consumption: f32) -> bool {
    let adblue = adblue_tank_l > 0.0 && {
        let left = (adblue_tank_l - (tank_l - tank_l * v) * adblue_consumption).max(0.0);
        left / adblue_tank_l < 0.15
    };
    v < 0.15 || adblue
}

/// 2.9: the gear's name for signed index g (no names from the transmission file: those are handed in as `named`).
/// `reverse` = R, `crawl_f` / `crawl_r` = forward and reverse crawler counts, `auto_prefix` writes "A<n>".
pub fn write_gear<W: Write>(out: &mut W, g: i32, named: Option<&str>, reverse: u32, crawl_f: u32, crawl_r: u32, auto_prefix: bool) {
    if let Some(n) = named {
        let _ = out.write_str(n);
        return;
    }
    let _ = match g {
        g if g < 0 => {
            let a = g.unsigned_abs();
            if reverse < 2 {
                out.write_str("R")
            } else if a > crawl_r {
                write!(out, "R{}", a - crawl_r)
            } else if crawl_r > 1 {
                write!(out, "RC{a}")
            } else {
                out.write_str("RC")
            }
        }
        0 => out.write_str("N"),
        g => {
            let g = g as u32;
            if g > crawl_f {
                if auto_prefix { write!(out, "A{}", g - crawl_f) } else { write!(out, "{}", g - crawl_f) }
            } else if crawl_f > 1 {
                write!(out, "C{g}")
            } else {
                out.write_str("C")
            }
        }
    };
}

/// 2.10: fatigue bar fill (0..1) from x = fatigue / max driving time, and whether its icon is red.
pub fn fatigue(x: f32) -> (f32, bool) {
    ((1.0 - x).clamp(0.0, 1.0), x >= 1.0)
}

/// 2.10: the break text from y = minutes to the mandatory break: "<y> min" to 59, "<h> h" (half up) from 60; red at 0
/// or below. Returns whether it is red (text `clr_red`, icon `clr_red`; else text `clr_txt`, icon `clr_white`).
pub fn write_break<W: Write>(out: &mut W, y: i64) -> bool {
    let y = y.max(0) as u64;
    let _ = if y <= 59 { write!(out, "{y} min") } else { write!(out, "{} h", (y + 30) / 60) };
    y == 0
}

/// 2.2: one damage value as the row shows it: fraction x 100, truncated, capped at 100.
pub fn damage_percent(fraction: f32) -> u32 {
    ((fraction.max(0.0) * 100.0) as u32).min(100)
}

/// hud-complete.md 6.2: one damage group's values [0] (old), [1] (new: the text and the amber layer) and [2] (the red
/// layer), with the widget's state: 0 idle, 1 poll hold, 2 event easing. Times in µs (R5).
#[derive(Clone, Copy, Debug, Default)]
pub struct DamageBar {
    v: [u32; 3],
    state: u8,
    timer_us: i64,
    /// False until the first poll: show starts with every value at the polled one.
    shown: bool,
}

impl DamageBar {
    /// 6.2: hold after a poll change, 3 000 000 µs.
    pub const HOLD_US: i64 = 3_000_000;
    /// 6.2: event 12 easing, 1 500 000 µs, of which the first 1 000 000 hold the old value.
    pub const EVENT_US: i64 = 1_500_000;
    pub const DELAY_US: i64 = 1_000_000;
    pub const MOVE_US: i64 = 500_000;

    /// Event 12 (old, new): [0] = [2] = old, [1] = new, timer 1.5 s, state 2.
    pub fn event(&mut self, old: u32, new: u32) {
        self.v = [old, new, old];
        self.timer_us = Self::EVENT_US;
        self.state = 2;
        self.shown = true;
    }

    /// Once a frame with this frame's polled percent and the frame time in µs.
    pub fn frame(&mut self, now: u32, dt_us: i64) {
        if !self.shown {
            *self = DamageBar { v: [now; 3], shown: true, ..DamageBar::default() };
            return;
        }
        match self.state {
            1 => {
                self.timer_us -= dt_us;
                if self.timer_us <= 0 {
                    self.v = [self.v[1]; 3];
                    self.state = 0;
                }
            }
            2 => {
                self.timer_us -= dt_us;
                let elapsed = Self::EVENT_US - self.timer_us;
                if self.timer_us <= 0 {
                    self.v = [self.v[1]; 3];
                    self.state = 0;
                } else if elapsed > Self::DELAY_US {
                    let f = (elapsed - Self::DELAY_US) as f64 / Self::MOVE_US as f64;
                    self.v[2] = ((1.0 - f) * f64::from(self.v[0]) + f * f64::from(self.v[1])) as u32;
                }
            }
            _ => {}
        }
        // Poll change: the new value in [1], hold 3 s, state 1.
        if now != self.v[1] {
            self.v[1] = now;
            self.timer_us = Self::HOLD_US;
            self.state = 1;
        }
    }

    /// The text's percent: min([1], 100).
    pub fn value(&self) -> u32 {
        self.v[1].min(100)
    }

    /// Widths of the amber (new, [1]) and red (shown, [2]) layers as fractions of the bar; state 0 draws both at [1].
    pub fn layers(&self) -> (f32, f32) {
        let w = |p: u32| (p as f32 / 100.0).clamp(0.0, 1.0);
        if self.state == 0 { (w(self.v[1]), w(self.v[1])) } else { (w(self.v[1]), w(self.v[2])) }
    }
}

/// hud-complete.md 6.2 R7: the player's damage cache, one entry per group (truck, trailer, cargo), which sends event 12.
/// A rise of v = trunc(fraction x 100) above the stored value while the entry's countdown is below 1 starts a countdown
/// of 699 999 µs with the old value; the stored value always becomes v; when the countdown reaches 0 or below, one event
/// (old, value), each capped at 100.
#[derive(Clone, Copy, Debug, Default)]
pub struct DamageCache {
    value: u32,
    old: u32,
    countdown_us: i64,
    started: bool,
}

impl DamageCache {
    pub const COUNTDOWN_US: i64 = 699_999;

    /// Once a frame; returns the event to send, if any.
    pub fn frame(&mut self, v: u32, dt_us: i64) -> Option<(u32, u32)> {
        if !self.started {
            *self = DamageCache { value: v, started: true, ..DamageCache::default() };
            return None;
        }
        let mut event = None;
        if self.countdown_us > 0 {
            self.countdown_us -= dt_us;
            if self.countdown_us <= 0 {
                event = Some((self.old.min(100), self.value.min(100)));
            }
        }
        if v > self.value && self.countdown_us < 1 {
            self.old = self.value;
            self.countdown_us = Self::COUNTDOWN_US;
        }
        self.value = v;
        event
    }
}

/// hud-complete.md 6.2: which damage groups show: truck when the player truck exists (bit 0), trailer when the truck's
/// own trailer reference is set (bit 1, it survives uncoupling), cargo when that trailer's cargo mass is above 0.0001
/// or the job has cargo (bit 2).
pub fn damage_groups(truck: bool, trailer_ref: bool, cargo_kg: f32, job_cargo: bool) -> [bool; 3] {
    [truck, trailer_ref, cargo_kg > 0.0001 || job_cargo]
}

/// Values from other systems, set from any thread. Each is NaN or `i32::MIN` while nothing has been handed in, and the
/// HUD then keeps its unit as before (no made-up values).
pub mod feed {
    use super::*;

    static FUEL: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());
    static FUEL_WARN: AtomicU32 = AtomicU32::new(0);
    static DAMAGE: [AtomicU32; 3] = [AtomicU32::new(f32::NAN.to_bits()), AtomicU32::new(f32::NAN.to_bits()), AtomicU32::new(f32::NAN.to_bits())];
    static FATIGUE: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());
    static BREAK_MIN: AtomicI32 = AtomicI32::new(i32::MIN);
    static JOB_MIN: AtomicI32 = AtomicI32::new(i32::MIN);
    /// Reverse gear count, forward and reverse crawler counts, 8 bits each.
    static GEARBOX: AtomicU32 = AtomicU32::new(1);

    /// hud.rs at start: the transmission's reverse count and crawler counts (2.9). The crawler counts are not read
    /// from the transmission files yet (the spec does not name the attributes), so callers pass 0.
    pub fn gearbox(reverse: u32, crawl_f: u32, crawl_r: u32) {
        GEARBOX.store(reverse.min(255) | crawl_f.min(255) << 8 | crawl_r.min(255) << 16, Relaxed);
    }
    pub fn gearbox_now() -> (u32, u32, u32) {
        let g = GEARBOX.load(Relaxed);
        (g & 255, g >> 8 & 255, g >> 16 & 255)
    }

    /// `g_trans` (A.4): 0 simple automatic, 1 sequential, 2 H-shifter, 3 real automatic. `ots play` always drives the
    /// automatic gearbox, so 3 until a manual mode hands its value in.
    static TRANS: AtomicU32 = AtomicU32::new(3);
    #[allow(dead_code)]
    pub fn transmission(g_trans: u32) {
        TRANS.store(g_trans.min(3), Relaxed);
    }
    pub fn transmission_now() -> u32 {
        TRANS.load(Relaxed)
    }

    /// `g_mph` of the loaded profile's `config.cfg` (2.6): 1 mph, 0 km/h; `u32::MAX` while no profile set it (the
    /// game's default then: km/h in ETS2, mph in ATS).
    static MPH_CVAR: AtomicU32 = AtomicU32::new(u32::MAX);
    /// Play hook (play.rs, before the save hook takes `--profile DIR`): reads `g_mph` from `DIR/config.cfg`.
    pub fn profile_units(args: &[String]) {
        let Some(dir) = args.iter().position(|a| a == "--profile").and_then(|i| args.get(i + 1)) else { return };
        let text = std::fs::read_to_string(std::path::Path::new(dir).join("config.cfg")).unwrap_or_default();
        if let Some(v) = super::cvar(&text, "g_mph") {
            MPH_CVAR.store(u32::from(v != "0"), Relaxed);
        }
        if let Some(m) = super::cvar(&text, "g_pounds").and_then(super::pounds_mode) {
            POUNDS.store(u32::from(m), Relaxed);
        }
        if let Some(a) = super::cvar(&text, "g_adviser_alpha").and_then(|v| v.parse::<f32>().ok()) {
            ADVISER_ALPHA.store(a.to_bits(), Relaxed);
        }
        if let Some(v) = super::cvar(&text, "g_clock_24") {
            CLOCK_24.store(u32::from(v != "0"), Relaxed);
        }
    }
    /// `g_pounds` of the profile as a weight mode 0..3, `u32::MAX` while unset.
    static POUNDS: AtomicU32 = AtomicU32::new(u32::MAX);
    /// The card's weight mode (mass rule in 2.3): the profile's `g_pounds`, else the game's default (ETS2 0 kg and tonnes, ATS 3 lb).
    pub fn weight_mode(ets2: bool) -> u8 {
        match POUNDS.load(Relaxed) {
            u32::MAX => super::weight_mode(ets2),
            v => v as u8,
        }
    }
    /// Metric display units: the profile's `g_mph` 0, else the game's default `ets2`.
    pub fn metric(ets2: bool) -> bool {
        match MPH_CVAR.load(Relaxed) {
            u32::MAX => ets2,
            v => v == 0,
        }
    }

    /// hud-complete.md 2: `g_adviser_alpha`, the widget backgrounds' opacity; 0.8 in a stock profile [data, config.cfg].
    static ADVISER_ALPHA: AtomicU32 = AtomicU32::new(0x3F4C_CCCD);
    pub fn adviser_alpha() -> f32 {
        f32::from_bits(ADVISER_ALPHA.load(Relaxed))
    }
    /// hud-complete.md 3 and 4.4: `g_clock_24` (0 12-hour, the stock ATS profile); `u32::MAX` while no profile set it.
    static CLOCK_24: AtomicU32 = AtomicU32::new(u32::MAX);
    /// The 24-hour clock: the profile's `g_clock_24`, else the game's default (ETS2 24-hour, ATS 12-hour).
    pub fn clock24(ets2: bool) -> bool {
        match CLOCK_24.load(Relaxed) {
            u32::MAX => ets2,
            v => v != 0,
        }
    }

    /// hud-complete.md 4.2: the player truck's per-frame limit L, m/s, the one the speeding offence uses. Written each frame
    /// by the enforcement lane (enforcement.md 3.2): -1 on a matched lane flagged with no limit, 0 with no lane match.
    /// NaN while nothing writes it: the sign then gets no update and stays hidden.
    static LIMIT: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());
    #[allow(dead_code)] // called by the enforcement lane
    pub fn limit(l_mps: f32) {
        LIMIT.store(l_mps.to_bits(), Relaxed);
    }
    pub fn limit_now() -> Option<f32> {
        get(&LIMIT)
    }

    /// hud-complete.md 6.2: whether the player truck has its own trailer reference (bit 1 of the damage mask; it survives
    /// uncoupling) and that trailer's cargo mass, kg. Written by the rules hook; unset (None) until it is.
    static TRAILER: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());
    #[allow(dead_code)] // called by the rules hook
    pub fn trailer(present: bool, cargo_kg: f32) {
        TRAILER.store(if present { cargo_kg.max(0.0) } else { -1.0f32 }.to_bits(), Relaxed);
    }
    /// (trailer reference set, its cargo kg), or None while nothing has been handed in.
    pub fn trailer_now() -> Option<(bool, f32)> {
        get(&TRAILER).map(|v| (v >= 0.0, v.max(0.0)))
    }

    fn get(a: &AtomicU32) -> Option<f32> {
        Some(f32::from_bits(a.load(Relaxed))).filter(|v| !v.is_nan())
    }

    /// Rules hook: fuel fraction v (1 = full) and the warning of 2.8.
#[allow(dead_code)] // called by other lanes' hooks (see the module doc)
    pub fn fuel(v: f32, warning: bool) {
        FUEL.store(v.to_bits(), Relaxed);
        FUEL_WARN.store(u32::from(warning), Relaxed);
    }
    pub fn fuel_now() -> Option<(f32, bool)> {
        get(&FUEL).map(|v| (v, FUEL_WARN.load(Relaxed) != 0))
    }

    /// Rules hook: truck (already the max of 2.2), trailer and cargo damage fractions.
#[allow(dead_code)] // called by other lanes' hooks (see the module doc)
    pub fn damage(truck: f32, trailer: f32, cargo: f32) {
        for (a, v) in DAMAGE.iter().zip([truck, trailer, cargo]) {
            a.store(v.to_bits(), Relaxed);
        }
    }
    pub fn damage_now() -> Option<[f32; 3]> {
        let v = [get(&DAMAGE[0])?, get(&DAMAGE[1]).unwrap_or(0.0), get(&DAMAGE[2]).unwrap_or(0.0)];
        Some(v)
    }

    /// Rules hook, 2.10: x = fatigue / max driving time, y = minutes to the mandatory break.
#[allow(dead_code)] // called by other lanes' hooks (see the module doc)
    pub fn fatigue(x: f32, y: i32) {
        FATIGUE.store(x.to_bits(), Relaxed);
        BREAK_MIN.store(y, Relaxed);
    }
    pub fn fatigue_now() -> Option<(f32, i32)> {
        Some((get(&FATIGUE)?, Some(BREAK_MIN.load(Relaxed)).filter(|&y| y != i32::MIN)?))
    }

    /// Job lane, 2.3: the job's signed whole minutes left (negative: late); `None` when the job has no deadline.
#[allow(dead_code)] // called by other lanes' hooks (see the module doc)
    pub fn job_minutes(m: Option<i32>) {
        JOB_MIN.store(m.unwrap_or(i32::MIN), Relaxed);
    }
    pub fn job_minutes_now() -> Option<i32> {
        Some(JOB_MIN.load(Relaxed)).filter(|&m| m != i32::MIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_render::overlay::TextBuf;

    fn text(f: impl FnOnce(&mut TextBuf<48>)) -> String {
        let mut b = TextBuf::new();
        f(&mut b);
        b.as_str().to_string()
    }

    #[test]
    fn speed_rounds_half_up_in_the_display_unit() {
        // 26.8224 m/s is 60 mph exactly.
        assert_eq!(display_speed(26.8224, MPH), 60);
        assert_eq!(display_speed(-26.8224, MPH), 60);
        assert_eq!(display_speed(0.6 / 3.6, 1.0), 1); // 0.6 km/h rounds up
        assert_eq!(display_speed(0.1, 1.0), 0);
    }

    #[test]
    fn mass_is_truncated_per_weight_mode() {
        assert_eq!(text(|b| write_mass(b, 18_143.7, 3)), "40,000 lb");
        assert_eq!(text(|b| write_mass(b, 999.9, 0)), "999 kg");
        assert_eq!(text(|b| write_mass(b, 18_999.0, 0)), "18 t");
        assert_eq!(text(|b| write_mass(b, 500.0, 1)), "1,102 lb");
        assert_eq!(text(|b| write_mass(b, 2_100.0, 1)), "2 t");
        assert_eq!(text(|b| write_mass(b, 0.0, 3)), "");
        assert_eq!(text(|b| write_mass(b, 18_582.0, 3)), "40,966 lb"); // the stock still
    }

    #[test]
    fn job_time_is_white_or_red_with_plus() {
        let mut b: TextBuf<48> = TextBuf::new();
        assert_eq!(write_job_time(&mut b, 0), WHITE);
        assert_eq!(b.as_str(), "0 min");
        b.clear();
        assert_eq!(write_job_time(&mut b, 321), WHITE);
        assert_eq!(b.as_str(), "5 h 21 min");
        b.clear();
        assert_eq!(write_job_time(&mut b, -65), RED);
        assert_eq!(b.as_str(), "+1 h 5 min");
        assert_eq!(text(|b| write_minutes(b, 60)), "1 h 0 min");
        assert_eq!(text(|b| write_minutes(b, 59)), "59 min");
    }

    #[test]
    fn eta_modes_and_rounding() {
        assert_eq!([next_eta_mode(0), next_eta_mode(1), next_eta_mode(2)], [1, 2, 1]);
        assert!(strip_shown(true, 3, 1) && !strip_shown(true, 2, 1) && !strip_shown(true, 3, 0) && !strip_shown(false, 3, 2));
        assert_eq!(round_minutes(89.9), 1);
        assert_eq!(round_minutes(29.9), 0);
        assert_eq!(round_minutes(30.0), 1);
    }

    #[test]
    fn clock_with_zones() {
        // Friday 9:40 = day 4.
        let base = 4 * 1440 + 9 * 60 + 40;
        assert_eq!(text(|b| write_clock(b, local_minutes(base, -8, 0), false, Some("PDT"), 0)), "Fri 9:40 am");
        assert_eq!(text(|b| write_clock(b, local_minutes(base, -8, 1), false, Some("PDT"), 1)), "Fri 1:40 am");
        assert_eq!(text(|b| write_clock(b, local_minutes(base, -10, 2), false, Some("PDT"), 2)), "Thu 11:40 pm PDT");
        assert_eq!(text(|b| write_clock(b, 13 * 60 + 5, true, None, 2)), "Mon 13:05");
        assert_eq!(text(|b| write_clock(b, 12 * 60, false, None, 0)), "Mon 12:00 pm");
    }

    #[test]
    fn dial_steps() {
        // hud-complete.md 11 (tachometer dial: step 500 up to 3500, 1000 above; full scale from the odd tick count)
        assert_eq!(dial(1900.0), (500.0, 2000.0, 100.0));
        assert_eq!(dial(2000.0), (500.0, 2000.0, 100.0));
        assert_eq!(dial(2080.0), (500.0, 3000.0, 100.0));
        assert_eq!(dial(2200.0), (500.0, 3000.0, 100.0));
        assert_eq!(dial(3500.0), (500.0, 4000.0, 100.0));
        assert_eq!(dial(6000.0), (1000.0, 6000.0, 1000.0));
        assert_eq!(dial(6500.0), (1000.0, 8000.0, 1000.0));
    }

    #[test]
    fn fuel_warning_below_fifteen_percent_or_adblue() {
        assert!(!fuel_warning(0.15, 700.0, 0.0, 0.0));
        assert!(fuel_warning(0.149, 700.0, 0.0, 0.0));
        // 100 l AdBlue, 5 % of fuel used: 0.5 x 700 x 0.05 = 17.5 l used of 100 -> fine; 0.3 left -> 24.5 used.
        assert!(!fuel_warning(0.5, 700.0, 100.0, 0.05));
        assert!(fuel_warning(0.5, 700.0, 100.0, 0.25));
    }

    #[test]
    fn gear_names() {
        let g = |g, r, kf, kr, a| text(|b| write_gear(b, g, None, r, kf, kr, a));
        assert_eq!(g(-1, 1, 0, 0, true), "R");
        assert_eq!(g(-3, 4, 0, 1, true), "R2");
        assert_eq!(g(-1, 4, 0, 1, true), "RC");
        assert_eq!(g(-2, 4, 0, 2, true), "RC2");
        assert_eq!(g(0, 4, 0, 0, true), "N");
        assert_eq!(g(5, 4, 0, 0, false), "5");
        assert_eq!(g(5, 4, 0, 0, true), "A5");
        assert_eq!(g(3, 4, 2, 0, false), "1");
        assert_eq!(g(1, 4, 1, 0, false), "C");
        assert_eq!(g(2, 4, 2, 0, false), "C2");
        assert_eq!(text(|b| write_gear(b, 1, Some("L"), 1, 0, 0, true)), "L");
    }

    #[test]
    fn fatigue_and_break() {
        assert_eq!(fatigue(0.0), (1.0, false));
        assert_eq!(fatigue(0.25), (0.75, false));
        assert_eq!(fatigue(1.0), (0.0, true));
        let mut b: TextBuf<48> = TextBuf::new();
        assert!(!write_break(&mut b, 58));
        assert_eq!(b.as_str(), "58 min");
        b.clear();
        write_break(&mut b, 89);
        assert_eq!(b.as_str(), "1 h");
        b.clear();
        write_break(&mut b, 90);
        assert_eq!(b.as_str(), "2 h");
        b.clear();
        assert!(write_break(&mut b, -5));
        assert_eq!(b.as_str(), "0 min");
    }

}

#[cfg(test)]
mod limit_and_prefix_tests {
    use super::*;

    #[test]
    fn a_prefix_only_for_the_automatic_modes() {
        assert!(auto_prefix(0) && auto_prefix(3));
        assert!(!auto_prefix(1) && !auto_prefix(2));
        assert!(auto_prefix(7)); // clamped to 3, as stock clamps g_trans
    }

}

/// The value of `uset <name> "<value>"` in a `config.cfg` text (the last one wins, as the game reads the file in order).
pub fn cvar<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            (w.next()? == "uset" && w.next()? == name).then(|| w.next().map(|v| v.trim_matches('"')))?
        })
        .next_back()
}

#[cfg(test)]
mod units_tests {
    #[test]
    fn g_mph_from_config() {
        let cfg = "uset g_fahrenheit \"1\"\nuset g_mph \"1\"\nuset g_mph \"0\"\n";
        assert_eq!(super::cvar(cfg, "g_mph"), Some("0"));
        assert_eq!(super::cvar(cfg, "g_pounds"), None);
        // km/h: 55 mph lane (24.5872 m/s) reads 89 on the sign, a 100 km/h speed 100.
        assert_eq!(super::display_speed(24.5872, super::unit_factor(true)), 89);
        assert_eq!(super::display_speed(100.0 / 3.6, super::unit_factor(true)), 100);
    }

}

/// hud-complete.md 3: the `g_pounds` value parser: "lb" 1 (lb and long tons), "lb_short" 2 (lb and short tons),
/// "lb_only" 3, anything else 0 (kg and tonnes).
pub fn pounds_mode(v: &str) -> Option<u8> {
    Some(match v {
        "lb" => 1,
        "lb_short" => 2,
        "lb_only" => 3,
        _ => 0,
    })
}

#[cfg(test)]
mod pounds_tests {
    /// hud-complete.md 3: the four `g_pounds` branches.
    #[test]
    fn s3_pounds_parser() {
        assert_eq!(super::pounds_mode("lb"), Some(1));
        assert_eq!(super::pounds_mode("lb_short"), Some(2));
        assert_eq!(super::pounds_mode("lb_only"), Some(3));
        assert_eq!(super::pounds_mode("kg_t"), Some(0));
        assert_eq!(super::pounds_mode("3"), Some(0));
    }
}

/// One test per rule and branch of `wts-re/specs/hud-complete.md`, named after its section; the worked examples of
/// section 10 are acceptance tests (`s10_*`).
#[cfg(test)]
mod hud_complete_tests {
    use super::*;
    use wts_render::overlay::TextBuf;

    fn text(f: impl FnOnce(&mut TextBuf<96>)) -> String {
        let mut b = TextBuf::new();
        f(&mut b);
        b.as_str().to_string()
    }
    fn hex(c: [u8; 4]) -> String {
        text(|b| write_abgr(b, c))
    }
    const MPH_MPS: f32 = 0.447_04;

    // 4.2 and 10.1: the limit sign.
    #[test]
    fn s10_1_limit_sign_hidden_at_slot_4() {
        // Slot 4: L read -1.0 while standing, then 0.0 driving on: the cache stays -1, then 0; no sign.
        let mut s = LimitSign::default();
        for _ in 0..9 {
            s.update(-1.0, MPH);
        }
        assert_eq!(s.shown(), None);
        for _ in 0..8 {
            s.update(0.0, MPH);
        }
        assert_eq!(s.shown(), None);
    }

    #[test]
    fn s10_1_limit_sign_street_control_45() {
        // L = 20.1168 m/s: N = floor(20.1168 x 3.6 x 0.6213712 + 0.5) = floor(45.5) = 45.
        let mut s = LimitSign::default();
        s.update(20.1168, MPH);
        assert_eq!(s.shown(), Some(45));
    }

    #[test]
    fn s4_2_minus_one_keeps_the_number_zero_hides_equal_skips() {
        let mut s = LimitSign::default();
        s.update(24.5872, MPH); // 55 mph
        assert_eq!(s.shown(), Some(55));
        s.update(-1.0, MPH); // L < 0: no change, the last number stays
        assert_eq!(s.shown(), Some(55));
        s.update(24.5872, MPH); // N equal to the cache: no change
        assert_eq!(s.shown(), Some(55));
        s.update(0.0, MPH); // N = 0 hides
        assert_eq!(s.shown(), None);
        s.update(0.1, 1.0); // 0.36 km/h rounds to 0: still hidden
        assert_eq!(s.shown(), None);
    }

    // 4.1: speed readout.
    #[test]
    fn s4_1_speed_rounds_half_up_in_the_unit() {
        assert_eq!(display_speed(20.28, unit_factor(true)), 73); // 73.0 km/h
        assert_eq!(display_speed(20.28, MPH), 45); // 45.36 mph
        assert_eq!(display_speed(-3.0, 1.0), 11); // |v|
    }

    // hud-complete.md 4.3, 8, 10: the speeding colour (correction 1: the ramp reads the unrounded speed).
    #[test]
    fn s10_4_ramp_uses_the_unrounded_speed() {
        // N = 55 mph, warning 0, v_kmh = 94.31 (58.6 mph): t = 0.72, "|FF7D7DFC".
        let c = speed_colour(94.31 / 3.6, Some(55), 0, MPH);
        assert_eq!(hex(c), "FF7D7DFC");
    }

    #[test]
    fn s10_4_threshold_uses_the_truncated_speed() {
        // Limit 45: 46.11 mph (shown "46", trunc 46 > 45) is tinted; 45.99 (trunc 45) is white.
        assert_eq!(speed_colour(45.99 * MPH_MPS, Some(45), 0, MPH), WHITE);
        let c = speed_colour(46.11 * MPH_MPS, Some(45), 0, MPH);
        assert!(c != WHITE && c[1] > RED[1]);
        // Measured shown "46" at 45.55 mph stays white (trunc 45).
        assert_eq!(speed_colour(45.55 * MPH_MPS, Some(45), 0, MPH), WHITE);
    }

    #[test]
    fn s10_4_ramp_reaches_clr_red_by_54() {
        // t reaches 1 at 5 mph over (50 mph); from there the bytes saturate (t not clamped).
        assert_eq!(speed_colour(50.0 * MPH_MPS, Some(45), 0, MPH), RED);
        assert_eq!(speed_colour(53.8 * MPH_MPS, Some(45), 0, MPH), RED);
        assert_eq!(speed_colour(54.0 * MPH_MPS, Some(45), 0, MPH), RED);
        // G/R near 0.57 at 48.1 mph (4.3 gives 0.57).
        let c = speed_colour(48.1 * MPH_MPS, Some(45), 0, MPH);
        let ratio = f32::from(c[1]) / f32::from(c[0]);
        assert!((ratio - 0.57).abs() < 0.02, "G/R {ratio}");
    }

    #[test]
    fn s4_3_no_sign_or_warning_off_is_white() {
        assert_eq!(speed_colour(30.0, None, 0, MPH), WHITE);
        assert_eq!(speed_colour(30.0, Some(45), -1, MPH), WHITE);
        // warning 3: 47 mph (trunc 47) is not over 45 + 3.
        assert_eq!(speed_colour(47.5 * MPH_MPS, Some(45), 3, MPH), WHITE);
        // km/h: the ramp spans 8.04672 km/h.
        assert_eq!(speed_colour(98.0 / 3.6, Some(89), 0, 1.0), RED);
    }

    // hud-complete.md 2, 8, 10: panel alpha (correction 7).
    #[test]
    fn s10_2_panel_alpha_0_8_text_opaque() {
        let bg = panel_colour(4001, [30, 30, 30, 255], 0.8);
        assert_eq!(bg, [30, 30, 30, 204]);
        // Over sand (168,157,125): 0.8 x 30 + 0.2 x ground = (58,55,49).
        let over = |g: u8| (0.8 * 30.0 + 0.2 * f32::from(g)).round() as u8;
        assert_eq!([over(168), over(157), over(125)], [58, 55, 49]);
        // Not a background (base+1): the speed box backing and the card's grey row keep their own alpha.
        assert_eq!(panel_colour(1301, [0x59, 0x59, 0x59, 0x9A], 0.8), [0x59, 0x59, 0x59, 0x9A]);
        assert_eq!(panel_colour(7002, [0x59, 0x59, 0x59, 0x9A], 0.8), [0x59, 0x59, 0x59, 0x9A]);
        // Clamped to 0..1.
        assert_eq!(panel_colour(1001, [30, 30, 30, 255], 1.7)[3], 255);
        assert_eq!(panel_colour(1001, [30, 30, 30, 255], -1.0)[3], 0);
        assert!((feed::adviser_alpha() - 0.8).abs() < 1e-6);
    }

    // hud-complete.md 4.6, 8, 10: the ETA strip (correction 2).
    #[test]
    fn s10_5_strip_distance_km_first() {
        // hud-complete.md 4 (map block: ETA strip text)
        // m = 334 400: km_r 334 -> trunc(334 x 0.6213712) = 207 mi (converting first would give 208).
        assert_eq!(wts_nav::gps::shown::strip_distance(334_400.0, true), 207);
        assert_eq!(wts_nav::gps::shown::strip_distance(333_499.0, true), 206);
        assert_eq!(wts_nav::gps::shown::strip_distance(334_400.0, false), 334);
    }

    #[test]
    fn s0_slot_4_strip_acceptance() {
        // Minute 814 ("Mon 1:34 pm"), 4 h 25 min left, 334 km: "Mon 5:59 pm; 4 h 25 min; 207 mi".
        let s = text(|b| write_strip(b, 814, 265.0 * 60.0, 334_400.0, true, false, None));
        assert_eq!(s, "Mon 5:59 pm; 4 h 25 min; 207 mi");
        // Slot 5: at the drop, "Mon 1:50 pm; 0 min; 0 mi" at minute 830.
        assert_eq!(text(|b| write_strip(b, 830, 10.0, 200.0, true, false, None)), "Mon 1:50 pm; 0 min; 0 mi");
        // g_mph 0: km.
        assert_eq!(text(|b| write_strip(b, 814, 265.0 * 60.0, 334_400.0, false, false, None)), "Mon 5:59 pm; 4 h 25 min; 334 km");
    }

    // hud-complete.md 4.6
    #[test]
    fn s4_6_strip_shown_needs_route_navigation_3_and_eta() {
        assert!(strip_shown(true, 3, 1) && strip_shown(true, 3, 2));
        assert!(!strip_shown(false, 3, 1) && !strip_shown(true, 2, 1) && !strip_shown(true, 3, 0));
    }

    // hud-complete.md 4.6, 10: the map's bottom.
    #[test]
    fn s10_6_map_bottom_20_without_strip() {
        assert_eq!(map_bottom(None), 20.0);
        // One line (under 27): 15 + 27 = 42, the captured tree's value.
        assert_eq!(map_bottom(Some(18.0)), 42.0);
        assert_eq!(map_bottom(Some(40.0)), 55.0);
        assert_eq!(map_bottom(Some(80.0)), 70.0);
    }

    // 4.4: the clock row.
    #[test]
    fn s4_4_clock_acceptance() {
        assert_eq!(text(|b| write_clock(b, 814, false, None, 0)), "Mon 1:34 pm");
        assert_eq!(text(|b| write_clock(b, 826, false, None, 0)), "Mon 1:46 pm");
        assert_eq!(text(|b| write_clock(b, 0, false, None, 0)), "Mon 12:00 am");
        assert_eq!(text(|b| write_clock(b, 814, true, None, 0)), "Mon 13:34");
    }

    // 6.1 and 10.7: finances.
    #[test]
    fn s10_7_rise_shows_plus_in_green_then_the_balance() {
        let mut f = Finances::default();
        assert_eq!(f.frame(-10_296, 33_333), MoneyShown::Balance(-10_296)); // show: no change display
        assert_eq!(f.frame(-9_796, 33_333), MoneyShown::Change(500, true));
        assert_eq!(text(|b| write_change(b, 500, "$")), "+$500");
        // 1.3 s later still the change; 6.8 s after, the balance.
        assert_eq!(f.frame(-9_796, 1_300_000), MoneyShown::Change(500, true));
        assert_eq!(f.frame(-9_796, 3_200_000), MoneyShown::Balance(-9_796));
        let mut b = TextBuf::<24>::new();
        crate::ui::status::amount(&mut b, -9_796, "$");
        assert_eq!(b.as_str(), "-$9,796");
    }

    #[test]
    fn s10_7_fall_shows_minus_350_red_for_4_5_s() {
        let mut f = Finances::default();
        f.frame(-10_146, 33_333);
        assert_eq!(f.frame(-10_496, 33_333), MoneyShown::Change(-350, false));
        assert_eq!(text(|b| write_change(b, -350, "$")), "-$350");
        assert_eq!(f.frame(-10_496, 4_400_000), MoneyShown::Change(-350, false));
        assert_eq!(f.frame(-10_496, 100_000), MoneyShown::Balance(-10_496));
    }

    #[test]
    fn s6_1_change_during_state_2_restarts_and_keeps_the_base() {
        let mut f = Finances::default();
        f.frame(1_000, 0);
        f.frame(1_500, 0);
        assert_eq!(f.frame(1_500, 4_000_000), MoneyShown::Change(500, true));
        // A second change at 4.0 s: the 4.5 s start again, the base stays 1 000.
        assert_eq!(f.frame(1_200, 0), MoneyShown::Change(200, true));
        assert_eq!(f.frame(1_200, 4_400_000), MoneyShown::Change(200, true));
        assert_eq!(f.frame(1_200, 200_000), MoneyShown::Balance(1_200));
        assert_eq!(text(|b| write_change(b, 0, "$")), "$0");
        // Fall to exactly zero change is a rise colour (>= 0).
        let mut g = Finances::default();
        g.frame(5, 0);
        g.frame(6, 0);
        assert_eq!(g.frame(5, 0), MoneyShown::Change(0, true));
    }

    // 5.2 to 5.4 and 10.8: the job card.
    #[test]
    fn s10_8_job_card_slot_4() {
        // hud-complete.md 5 (job card), 1 (coverage: adviser widgets built from the type table)
        assert_eq!(text(|b| write_mass(b, 18_869.5, 3)), "41,600 lb");
        // Deadline 1406, minute 814: "9 h 52 min" white; 791: "10 h 15 min"; 830: "9 h 36 min".
        let mut b = TextBuf::<96>::new();
        assert_eq!(write_job_time(&mut b, 1406 - 814), WHITE);
        assert_eq!(b.as_str(), "9 h 52 min");
        assert_eq!(text(|b| { write_job_time(b, 1406 - 791); }), "10 h 15 min");
        assert_eq!(text(|b| { write_job_time(b, 1406 - 830); }), "9 h 36 min");
        // Late: minute 1420 -> "+14 min" in clr_red.
        let mut b = TextBuf::<96>::new();
        assert_eq!(write_job_time(&mut b, 1406 - 1420), RED);
        assert_eq!(b.as_str(), "+14 min");
        let mut p = TextBuf::<24>::new();
        crate::ui::status::amount(&mut p, 4_166, "$");
        assert_eq!(p.as_str(), "$4,166");
    }

    #[test]
    fn s5_2_mass_modes() {
        // hud-complete.md 5.2
        assert_eq!(text(|b| write_mass(b, 999.9, 0)), "999 kg");
        assert_eq!(text(|b| write_mass(b, 18_999.0, 0)), "18 t");
        assert_eq!(text(|b| write_mass(b, 500.0, 1)), "1,102 lb"); // under 1 long ton: lb
        assert_eq!(text(|b| write_mass(b, 2_100.0, 1)), "2 t");
        assert_eq!(text(|b| write_mass(b, 950.0, 2)), "1 t"); // 1.047 short tons
        assert_eq!(text(|b| write_mass(b, 800.0, 2)), "1,763 lb"); // 0.88 short tons: lb
        assert_eq!(text(|b| write_mass(b, 0.0, 3)), "");
    }

    // hud-complete.md 6.2, 10: damage.
    #[test]
    fn s10_9_event_old_7_new_12() {
        let mut d = DamageBar::default();
        d.frame(7, 33_333);
        d.event(7, 12);
        assert_eq!(d.value(), 12); // the text at once
        d.frame(12, 999_000);
        assert_eq!(d.layers().1, 0.07); // red holds 7 % to 1.0 s
        d.frame(12, 251_000); // 1.25 s: trunc(0.5 x 7 + 0.5 x 12) = 9
        assert_eq!(d.layers().1, 0.09);
        d.frame(12, 250_000); // 1.5 s: 12
        assert_eq!(d.layers(), (0.12, 0.12));
    }

    #[test]
    fn s6_2_poll_change_holds_the_red_3_s() {
        let mut d = DamageBar::default();
        d.frame(7, 0);
        assert_eq!(d.layers(), (0.07, 0.07));
        d.frame(10, 33_333);
        assert_eq!((d.value(), d.layers()), (10, (0.10, 0.07)));
        d.frame(10, 2_900_000);
        assert_eq!(d.layers().1, 0.07);
        d.frame(10, 200_000);
        assert_eq!(d.layers(), (0.10, 0.10));
        // The text caps at 100.
        d.frame(140, 0);
        assert_eq!(d.value(), 100);
        assert_eq!(d.layers().0, 1.0);
    }

    #[test]
    fn s6_2_r7_cache_sends_the_event_0_7_s_after_a_rise() {
        // hud-complete.md 6 (finances and damage), 12 (R7 closed: countdown 699 999 us)
        let mut c = DamageCache::default();
        assert_eq!(c.frame(21, 0), None); // the loaded value starts the cache
        assert_eq!(c.frame(22, 16_000), None); // rise: countdown 699 999 µs, old 21
        assert_eq!(c.frame(23, 600_000), None); // a further rise updates the value, the countdown runs on
        assert_eq!(c.frame(23, 99_999), Some((21, 23))); // reaches 0: event (old, value)
        assert_eq!(c.frame(23, 16_000), None);
        // A fall stores the value, no event.
        assert_eq!(c.frame(5, 16_000), None);
        assert_eq!(c.frame(5, 800_000), None);
        // Capped at 100.
        let mut c = DamageCache::default();
        c.frame(90, 0);
        c.frame(130, 0);
        assert_eq!(c.frame(130, 700_000), Some((90, 100)));
    }

    #[test]
    fn s10_9_slot_4_values_and_groups() {
        assert_eq!([damage_percent(0.0799), damage_percent(0.0251), damage_percent(0.0)], [7, 2, 0]);
        // damage-effects.md 15.1 rule 10: truncation of the 32-bit float product, no rounding: 0.29 + 0.01 shows 29.
        let core = 0.29_f32 + 0.01_f32;
        assert_eq!([damage_percent(core), damage_percent(0.1501), damage_percent(0.999), damage_percent(1.0), damage_percent(0.441)], [29, 15, 99, 100, 44]);
        // Coupled or uncoupled (the reference survives): all three groups.
        assert_eq!(damage_groups(true, true, 18_869.5, true), [true, true, true]);
        assert_eq!(damage_groups(true, true, 0.0, true), [true, true, true]);
        // No trailer object, no job: the truck group only.
        assert_eq!(damage_groups(true, false, 0.0, false), [true, false, false]);
        assert_eq!(damage_groups(true, true, 0.00005, false), [true, true, false]);
    }

    // 4.5 and 10.10: the break text.
    #[test]
    fn s10_10_break_text() {
        let mut b = TextBuf::<48>::new();
        assert!(!write_break(&mut b, 810));
        assert_eq!(b.as_str(), "14 h");
        assert_eq!(text(|b| { write_break(b, 809); }), "13 h");
        assert_eq!(text(|b| { write_break(b, 59); }), "59 min");
        let mut b = TextBuf::<48>::new();
        assert!(write_break(&mut b, 0));
        assert_eq!(b.as_str(), "0 min");
        let mut b = TextBuf::<48>::new();
        assert!(write_break(&mut b, -3)); // y = max(0, y)
        assert_eq!(b.as_str(), "0 min");
        assert_eq!(fatigue(0.5), (0.5, false));
        assert_eq!(fatigue(1.0), (0.0, true));
    }

    // 3: units.
    #[test]
    fn s3_units_from_the_profile() {
        assert_eq!(unit_factor(false), MPH);
        assert!((MPH - 0.621_371_2).abs() < 1e-6);
        assert_eq!(unit_factor(true), 1.0);
        assert_eq!(cvar("uset g_adviser_alpha \"0.8\"\n", "g_adviser_alpha"), Some("0.8"));
        assert_eq!(cvar("uset g_clock_24 \"0\"\n", "g_clock_24"), Some("0"));
    }

    // 7: gear prefix.
    #[test]
    fn s7_gear_a_prefix_for_g_trans_0_and_3() {
        assert!(auto_prefix(0) && auto_prefix(3) && !auto_prefix(1) && !auto_prefix(2));
        assert_eq!(text(|b| write_gear(b, 1, None, 1, 0, 0, true)), "A1");
        assert_eq!(text(|b| write_gear(b, 0, None, 1, 0, 0, true)), "N");
    }
}

/// Tests of rules whose code lives in other files; the cite sits on the test.
#[cfg(test)]
mod hud_complete_cross_tests {
    // hud-complete.md 4.7: the route is drawn in `navigation_current_color`, code default FF0C42DF (ABGR), #DF420C.
    #[test]
    fn s4_7_route_colour_is_df420c() {
        assert_eq!(crate::ui::route::COLOR, [0xDF, 0x42, 0x0C, 255]);
    }

    // hud-complete.md 4.8: the road width rule on the stock look `us_tmpla33` (4 lanes, median 4.5): 4 x 4.5 + 4.5 = 22.5;
    // one lane: max(4.5 + s, 9) x 0.75 = 6.75.
    #[test]
    fn s4_8_road_width_rule() {
        assert_eq!(crate::ui::map::road_half_width(4, Some(4.5), None), 22.5);
        assert_eq!(crate::ui::map::road_half_width(1, Some(0.0), None), 6.75);
    }
}
