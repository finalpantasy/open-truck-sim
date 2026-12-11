//! Rules: economy-complete.md D 3.6, D 3.7, D10, D11.
//! The bank's midnight coinsurance ratchet and the sell-later asset sales of the overdraft.

/// Data of `bank_data` for the ratchet (economy-complete.md D 3.7 `[data]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ratchet {
    pub fixed_min: i64,
    pub fixed_max: i64,
    pub fixed_inc: f32,
    pub fixed_dec: i64,
    pub ratio_min: f32,
    pub ratio_max: f32,
    pub ratio_inc: f32,
    pub ratio_dec: f32,
}

impl Default for Ratchet {
    /// Stock: fixed base 1000 min 200 max 10000 inc 500 dec 100; ratio base 0.1 min 0.02 max 1 inc 0.05 dec 0.01.
    fn default() -> Self {
        Ratchet { fixed_min: 200, fixed_max: 10000, fixed_inc: 500.0, fixed_dec: 100, ratio_min: 0.02, ratio_max: 1.0, ratio_inc: 0.05, ratio_dec: 0.01 }
    }
}

/// The saved coinsurance state (`coinsurance_fixed`, `ratio`, `accident_severity`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coinsurance {
    pub fixed: i64,
    pub ratio: f32,
    pub severity: f32,
}

impl Default for Coinsurance {
    fn default() -> Self {
        Coinsurance { fixed: 1000, ratio: 0.1, severity: 0.0 }
    }
}

impl Coinsurance {
    /// Midnight step (economy-complete.md D 3.7, D11): severity above 0 raises fixed by trunc(inc x s) and ratio by
    /// s x ratio_inc, clamps to the maximum and resets severity to 0; otherwise both drop by their decrement and clamp
    /// to the minimum.
    pub fn midnight(&mut self, r: &Ratchet) {
        if self.severity > 0.0 {
            let s = self.severity;
            self.fixed = (self.fixed + (r.fixed_inc * s) as i64).min(r.fixed_max);
            self.ratio = (self.ratio + s * r.ratio_inc).min(r.ratio_max);
            self.severity = 0.0;
        } else {
            self.fixed = (self.fixed - r.fixed_dec).max(r.fixed_min);
            self.ratio = (self.ratio - r.ratio_dec).max(r.ratio_min);
        }
    }
}

/// What the asset sale does (economy-complete.md D 3.6, D10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sale {
    /// Nothing is due.
    Wait,
    /// Fade with the confiscation message, then sell.
    FadeAndSell,
}

/// Sell-later fires only when the player has no current job, bus job or car job and no fade is running.
pub fn sell_later_due(flag: bool, current_job: bool, bus_job: bool, car_job: bool, fade_running: bool) -> Sale {
    if flag && !current_job && !bus_job && !car_job && !fade_running { Sale::FadeAndSell } else { Sale::Wait }
}

/// The sale itself: clears the flag and sells only when the balance is still below 0 (mail `bank_sellpt` for the truck,
/// `bank_sellptr` for the trailer). Returns whether the vehicle is sold.
pub fn sell_later(flag: &mut bool, balance: i64) -> bool {
    *flag = false;
    balance < 0
}

#[cfg(test)]
mod tests {
    use super::*;

    // economy-complete.md D 3.7, D11: severity 1 adds 500 and 0.05; severity resets.
    #[test]
    fn d11_severity_raises_then_resets() {
        let r = Ratchet::default();
        let mut c = Coinsurance { severity: 1.0, ..Default::default() };
        c.midnight(&r);
        assert_eq!((c.fixed, c.severity), (1500, 0.0));
        assert!((c.ratio - 0.15).abs() < 1e-6);
        c.severity = 0.5;
        c.midnight(&r);
        assert_eq!(c.fixed, 1750);
        assert!((c.ratio - 0.175).abs() < 1e-6);
    }

    // economy-complete.md D 3.7: clamps at the maximum.
    #[test]
    fn d11_raise_clamps_at_max() {
        let r = Ratchet::default();
        let mut c = Coinsurance { fixed: 9900, ratio: 0.98, severity: 2.0 };
        c.midnight(&r);
        assert_eq!((c.fixed, c.ratio), (10000, 1.0));
    }

    // economy-complete.md D 3.7: no accident, both decay by 100 and 0.01 down to the minimum.
    #[test]
    fn d11_decay_clamps_at_min() {
        let r = Ratchet::default();
        let mut c = Coinsurance::default();
        c.midnight(&r);
        assert_eq!(c.fixed, 900);
        assert!((c.ratio - 0.09).abs() < 1e-6);
        for _ in 0..50 {
            c.midnight(&r);
        }
        assert_eq!((c.fixed, c.ratio), (200, 0.02));
    }

    // economy-complete.md D 3.6, D10: sell-later waits for no job and no fade; the sale needs a balance still below 0.
    #[test]
    fn d10_sell_later_waits_and_checks_balance() {
        assert_eq!(sell_later_due(true, true, false, false, false), Sale::Wait);
        assert_eq!(sell_later_due(true, false, false, false, true), Sale::Wait);
        assert_eq!(sell_later_due(false, false, false, false, false), Sale::Wait);
        assert_eq!(sell_later_due(true, false, false, false, false), Sale::FadeAndSell);
        let mut flag = true;
        assert!(!sell_later(&mut flag, 10));
        assert!(!flag);
        flag = true;
        assert!(sell_later(&mut flag, -1));
    }
}
