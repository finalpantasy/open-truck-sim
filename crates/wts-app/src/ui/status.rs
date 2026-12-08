//! What the route advisor's money row and rest indicator show (`adviser.rs` draws them from the
//! game's own units: finances 4020, fatigue 1108 / 1104 / 1103, time to the break 1107 / 1106).
//!
//! Money: there is no economy yet, so the balance is what the delivered jobs of this run paid,
//! starting from nothing. `freight.rs` reports a delivery's pay with [`earned`].
//!
//! Rest: the driver may drive `maximum_driving_time` minutes of the game's clock
//! (`/def/economy_data.sii`; 840 in ATS) before the mandatory break. The time left counts down
//! with the world clock from a rested start. There is no sleeping yet, so nothing fills it
//! again: at zero the icons and the time turn red, as in stock, and stay so.
//!
//! How stock rounds the time left and when it changes color are not in the game's files: a
//! stock frame of a rested driver reads "14 h", one of a spent driver a red "0 min", and the
//! script's own sample is "58 min".

#[cfg(test)]
use std::fmt::Write;
use std::sync::atomic::{AtomicI64, Ordering};

use wts_formats::vfs::Vfs;
use wts_render::overlay::TextBuf;

/// The balance, whole units of the game's currency.
static BALANCE: AtomicI64 = AtomicI64::new(0);
/// What jobs paid since the run began: the money row's "/ 7d" figure. PLACEHOLDER (specs/hud-driving.md 2.1): the game sums a per-day profit log over seven days; ours keeps no log.
static EARNED: AtomicI64 = AtomicI64::new(0);
/// Whether any job has paid this run: with none the "/ 7d" figure reads "N / A" (no profit log yet).
static HISTORY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Status hook (freight.rs): a delivered job's pay goes onto the balance. Any thread.
pub fn earned(pay: f64) {
    if pay.is_finite() {
        BALANCE.fetch_add(pay.round() as i64, Ordering::Relaxed);
        EARNED.fetch_add(pay.round() as i64, Ordering::Relaxed);
        HISTORY.store(true, Ordering::Relaxed);
    }
}

/// Save hook (save.rs): a stock save's bank balance replaces ours on load. Any thread.
pub fn set_balance(v: i64) {
    BALANCE.store(v, Ordering::Relaxed);
}

/// Save hook (save.rs): the balance written back into a stock save.
pub fn balance() -> i64 {
    BALANCE.load(Ordering::Relaxed)
}

/// Writes `v` with its thousands grouped after `sign`: "$12,340".
pub fn amount<W: std::fmt::Write>(out: &mut W, v: i64, sign: &str) {
    let _ = out.write_str(if v < 0 { "-" } else { "" });
    let _ = out.write_str(sign);
    let n = v.unsigned_abs();
    // Groups of three digits from the top; an i64 has at most seven.
    let mut groups = [0u16; 7];
    let (mut rest, mut count) = (n, 0);
    loop {
        groups[count] = (rest % 1000) as u16;
        rest /= 1000;
        count += 1;
        if rest == 0 {
            break;
        }
    }
    for i in (0..count).rev() {
        let _ = if i == count - 1 { write!(out, "{}", groups[i]) } else { write!(out, ",{:03}", groups[i]) };
    }
}

/// The money row's text: the currency sign and the balance with its thousands grouped ("$12,340").
pub fn money(out: &mut TextBuf<24>, metric: bool) {
    amount(out, BALANCE.load(Ordering::Relaxed), if metric { "\u{20ac}" } else { "$" });
}

/// The driver's time until the mandatory break.
pub struct Rest {
    /// `maximum_driving_time`, minutes of the game's clock.
    limit_min: f32,
    /// Minutes used since the rested start.
    used_min: f32,
    /// The clock at the last frame, hours since the week began.
    last: Option<f32>,
}

impl Rest {
    pub fn load(vfs: &Vfs) -> Rest {
        let limit_min = wts_formats::defs::units(vfs, "/def/economy_data.sii")
            .iter()
            .find_map(|u| u.get("maximum_driving_time").and_then(|v| v.trim().parse::<f32>().ok()))
            .filter(|m| *m >= 1.0)
            .unwrap_or(840.0);
        Rest { limit_min, used_min: 0.0, last: None }
    }

    /// Once a frame, with the advisor clock's day and hour. A step of an hour or more, or
    /// backwards, is the clock being set (T, G, `--time`), not time passing: it uses nothing.
    pub fn tick(&mut self, day: u32, hours: f32) {
        let now = (day % 7) as f32 * 24.0 + hours.rem_euclid(24.0);
        if let Some(last) = self.last {
            let step = (now - last).rem_euclid(168.0);
            if step < 1.0 {
                self.used_min = (self.used_min + step * 60.0).min(self.limit_min);
            }
        }
        self.last = Some(now);
    }

    /// Minutes left.
    pub fn left_min(&self) -> f32 {
        (self.limit_min - self.used_min).max(0.0)
    }

    /// How much of the bar is filled, 0 to 1.
    pub fn fraction(&self) -> f32 {
        self.left_min() / self.limit_min
    }

    /// True when the time is used up: stock paints the indicator red.
    pub fn spent(&self) -> bool {
        self.left_min() < 0.5
    }

    #[cfg(test)] // the advisor writes it through hud_stock::write_break now
    /// The time left as the advisor writes it: whole hours from an hour up, minutes under it.
    pub fn text(&self, out: &mut TextBuf<12>) {
        let left = self.left_min();
        let _ = if left >= 59.5 { write!(out, "{:.0} h", left / 60.0) } else { write!(out, "{:.0} min", left) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rest() -> Rest {
        Rest { limit_min: 840.0, used_min: 0.0, last: None }
    }

    #[test]
    fn the_time_left_counts_down_with_the_clock_and_stops_at_zero() {
        let mut r = rest();
        r.tick(0, 13.0);
        r.tick(0, 13.5);
        assert!((r.left_min() - 810.0).abs() < 0.01);
        // Over midnight and over the week's end.
        r.tick(0, 23.9);
        r.tick(1, 0.1);
        let mut t = TextBuf::new();
        r.text(&mut t);
        assert_eq!(t.as_str(), "13 h");
        for i in 0..2000 {
            let h = 0.1 + i as f32 * 0.5;
            r.tick(1 + (h / 24.0) as u32, h % 24.0);
        }
        assert!(r.spent());
        let mut t = TextBuf::new();
        r.text(&mut t);
        assert_eq!(t.as_str(), "0 min");
        assert_eq!(r.fraction(), 0.0);
    }

    #[test]
    fn setting_the_clock_uses_no_driving_time() {
        let mut r = rest();
        r.tick(0, 13.0);
        r.tick(0, 23.0);
        r.tick(0, 2.0);
        assert_eq!(r.left_min(), 840.0);
        let mut t = TextBuf::new();
        r.text(&mut t);
        assert_eq!(t.as_str(), "14 h");
    }

    #[test]
    fn money_is_grouped_by_thousands() {
        let text = |v: i64| {
            BALANCE.store(v, Ordering::Relaxed);
            let mut t = TextBuf::new();
            money(&mut t, false);
            t.as_str().to_string()
        };
        assert_eq!(text(0), "$0");
        assert_eq!(text(999), "$999");
        assert_eq!(text(12_340), "$12,340");
        assert_eq!(text(500_000), "$500,000");
        assert_eq!(text(1_002_003), "$1,002,003");
        BALANCE.store(0, Ordering::Relaxed);
    }
}

/// The money row's right string after the profit icon (the icon is in the row's template, `adviser.rs`): "/ 7d: $2,841",
/// or "/ 7d: N / A" (`compman_na`) with no profit history yet (coordinator 2026-12-08; the RE question is in
/// run/lanes/re-questions.md).
pub fn week<W: std::fmt::Write>(out: &mut W, metric: bool) {
    let _ = out.write_str("/ 7d: ");
    if !HISTORY.load(Ordering::Relaxed) {
        let _ = out.write_str("N / A");
        return;
    }
    amount(out, EARNED.load(Ordering::Relaxed), if metric { "\u{20ac}" } else { "$" });
}
