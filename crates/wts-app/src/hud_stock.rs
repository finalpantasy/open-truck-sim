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

/// A.3: the sideways offset from a lane's centre line up to which the truck still matches it, m.
pub const LANE_SIDE_M: f32 = 2.7;
/// A.3: how long a matched lane is kept after the match tests start failing, s.
pub const LANE_HOLD_S: f32 = 3.0;

/// The limit sign (2.6 with A.1 to A.3): the per-frame limit L from the lane match, and the widget's cached number.
#[derive(Debug, Clone, Copy)]
pub struct LimitSign {
    /// The last matched lane's L, m/s (-1 for a lane with no speed class).
    lane: f32,
    /// Seconds since the last frame with a lane match.
    unmatched_s: f32,
    /// The widget's cache: -1 when built (A.2 start value), else the last number sent.
    cache: i64,
}

impl Default for LimitSign {
    fn default() -> Self {
        LimitSign { lane: 0.0, unmatched_s: f32::INFINITY, cache: -1 }
    }
}

impl LimitSign {
    /// A.3: this frame's L. `matched` is the lane's limit when the truck matches a lane (m/s, -1 for no speed class);
    /// a lane kept through the 3 s hold still counts; past it L is 0 (no lane).
    pub fn limit(&mut self, matched: Option<f32>, dt: f32) -> f32 {
        match matched {
            Some(l) => {
                self.lane = l;
                self.unmatched_s = 0.0;
            }
            None => self.unmatched_s += dt,
        }
        if self.unmatched_s < LANE_HOLD_S { self.lane } else { 0.0 }
    }

    /// A.2 steps 2 to 4: hand in L (m/s) once a frame.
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

/// 2.6: the speed's colour. `warning` is `g_hud_speed_warning` (negative: off); `limit` the sign's number (none: no warning).
pub fn speed_colour(speed: u32, limit: Option<u32>, warning: i32, factor: f32) -> [u8; 4] {
    let Some(limit) = limit.filter(|_| warning >= 0) else { return WHITE };
    let threshold = i64::from(limit) + i64::from(warning);
    if i64::from(speed) <= threshold {
        return WHITE;
    }
    let t = (i64::from(speed) - threshold) as f32 / (factor * 8.046_72);
    blend(WHITE, RED, t)
}

/// A colour as the UI's eight hex digits, alpha first (ABGR), which `ui::Assets::color` reads.
pub fn write_abgr<W: Write>(out: &mut W, c: [u8; 4]) {
    let _ = write!(out, "{:02X}{:02X}{:02X}{:02X}", c[3], c[2], c[1], c[0]);
}

/// 2.3: `g_pounds`: 0 kg and tonnes, 1 lb and long tons, 2 lb and short tons, 3 lb only (the USA profile).
pub fn weight_mode(metric: bool) -> u8 {
    if metric { 0 } else { 3 }
}

/// 2.3: the job card's mass. Truncated, never rounded; m <= 0 writes nothing.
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
        write!(out, "{day} {h:02}:{m:02}")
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
    if ticks % 2 == 0 {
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

/// 2.2: the truck's value: the largest of chassis, cabin, engine and transmission (wheels not counted).
#[allow(dead_code)] // called by other lanes' hooks (see the module doc)
pub fn truck_damage(chassis: f32, cabin: f32, engine: f32, transmission: f32) -> f32 {
    chassis.max(cabin).max(engine).max(transmission)
}

/// 2.2: one damage bar: the amber layer at the new value, the red layer on top at the shown value.
/// Event path: red starts at the old value, waits 1 s, then moves linearly to the new one over 0.5 s.
/// Poll path: amber jumps, red holds the old value 3 s, then jumps. (Seconds: the spec's unit is inferred.)
#[derive(Clone, Copy, Debug, Default)]
pub struct DamageBar {
    /// Percent the text and the amber layer show.
    pub value: u32,
    /// Percent of the red layer.
    pub red: u32,
    from: u32,
    clock: f32,
    event: bool,
    pending: bool,
}

impl DamageBar {
    const DELAY: f32 = 1.0;
    const MOVE: f32 = 0.5;
    const HOLD: f32 = 3.0;

    /// A damage-changed event with its old and new percent.
#[allow(dead_code)] // called by other lanes' hooks (see the module doc)
    pub fn event(&mut self, old: u32, new: u32) {
        *self = DamageBar { value: new, red: old, from: old, clock: 0.0, event: true, pending: true };
    }

    /// Once a frame with the current percent (polling is ignored while an event animates).
    pub fn frame(&mut self, now: u32, dt: f32) {
        if self.pending {
            self.clock += dt;
            if self.event {
                let t = ((self.clock - Self::DELAY) / Self::MOVE).clamp(0.0, 1.0);
                self.red = (self.from as f32 + (self.value as f32 - self.from as f32) * t) as u32;
                if self.clock >= Self::DELAY + Self::MOVE {
                    self.pending = false;
                    self.red = self.value;
                }
                return;
            }
            if self.clock >= Self::HOLD {
                self.pending = false;
                self.red = self.value;
            }
        }
        if now != self.value {
            if !self.pending {
                self.from = self.value;
                self.red = self.value;
                self.clock = 0.0;
                self.pending = true;
                self.event = false;
            }
            self.value = now;
        }
    }

    /// Widths of the amber and red layers as fractions of the bar.
    pub fn layers(&self) -> (f32, f32) {
        ((self.value as f32 / 100.0).clamp(0.0, 1.0), (self.red as f32 / 100.0).clamp(0.0, 1.0))
    }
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
    fn speeding_colour_ramps_to_red_over_five_mph() {
        assert_eq!(speed_colour(65, Some(65), 0, MPH), WHITE);
        assert_eq!(speed_colour(70, Some(65), 0, MPH), RED);
        assert_eq!(speed_colour(90, Some(65), -1, MPH), WHITE);
        assert_eq!(speed_colour(68, Some(65), 3, MPH), WHITE);
        assert_eq!(speed_colour(70, None, 0, MPH), WHITE);
        // Two of five: weight bytes 102 (red) and 153 (white).
        let c = speed_colour(67, Some(65), 0, MPH);
        assert_eq!(c[1], (255 * 153 / 255 + 0x4C * 102 / 255) as u8);
        // Past the ramp t is not clamped, but bytes are.
        assert_eq!(speed_colour(90, Some(65), 0, MPH), RED);
        assert_eq!(text(|b| write_abgr(b, RED)), "FF4C4CFC");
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

    #[test]
    fn damage_values_and_bar() {
        assert_eq!(damage_percent(0.0199), 1);
        assert_eq!(damage_percent(1.7), 100);
        assert_eq!(truck_damage(0.01, 0.05, 0.02, 0.0), 0.05);
        let mut d = DamageBar::default();
        d.frame(0, 0.016);
        // Poll path: amber jumps, red holds 3 s then jumps.
        d.frame(10, 0.016);
        assert_eq!((d.value, d.red), (10, 0));
        d.frame(10, 2.9);
        assert_eq!(d.red, 0);
        d.frame(10, 0.2);
        assert_eq!(d.red, 10);
        // Event path: 1 s delay, then 0.5 s linear move.
        d.event(10, 30);
        d.frame(30, 1.0);
        assert_eq!(d.red, 10);
        d.frame(30, 0.25);
        assert_eq!(d.red, 20);
        d.frame(30, 0.25);
        assert_eq!(d.red, 30);
        assert_eq!(d.layers(), (0.3, 0.3));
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

    #[test]
    fn sign_hidden_after_load_until_a_lane_matches() {
        let (mut s, f) = (LimitSign::default(), MPH);
        // Loaded off any lane (Barstow slot 4): no match, L = 0, the sign stays hidden.
        for _ in 0..10 {
            let l = s.limit(None, 0.1);
            s.update(l, f);
        }
        assert_eq!(s.shown(), None);
        // A 55 mph lane matches: the sign shows 55.
        let l = s.limit(Some(24.5872), 0.016);
        s.update(l, f);
        assert_eq!(s.shown(), Some(55));
    }

    #[test]
    fn hold_then_hide_and_minus_one_keeps_the_number() {
        let (mut s, f) = (LimitSign::default(), MPH);
        let l = s.limit(Some(24.5872), 0.016);
        s.update(l, f);
        // Lost for under 3 s: the lane is kept.
        let l = s.limit(None, 2.9);
        s.update(l, f);
        assert_eq!(s.shown(), Some(55));
        // Past the hold: L = 0 hides the sign.
        let l = s.limit(None, 0.2);
        s.update(l, f);
        assert_eq!(s.shown(), None);
        // A lane with no speed class (-1) does not bring a number back; a 55 lane then a -1 lane keeps 55.
        let l = s.limit(Some(-1.0), 0.016);
        s.update(l, f);
        assert_eq!(s.shown(), None);
        let l = s.limit(Some(24.5872), 0.016);
        s.update(l, f);
        let l = s.limit(Some(-1.0), 0.016);
        s.update(l, f);
        assert_eq!(s.shown(), Some(55));
    }

    #[test]
    fn limit_under_half_a_unit_hides() {
        let mut s = LimitSign::default();
        s.update(10.0, 1.0);
        assert_eq!(s.shown(), Some(36));
        s.update(0.1, 1.0); // 0.36 km/h rounds to 0
        assert_eq!(s.shown(), None);
    }
}
