//! Repair insurance (specs `economy.md` 8.3, 8.3a, `damage-effects.md` 9.3, 9.5, 9.6; checks 13 to 15 measured
//! 2026-12-08). The numbers are the stock `bank_data.sii` insurance block as the spec states them.

const FIXED_BASE: i64 = 1000;
const FIXED_MIN: i64 = 200;
const FIXED_MAX: i64 = 10000;
const FIXED_INC: f32 = 500.0;
const FIXED_DEC: i64 = 100;
const RATIO_BASE: f32 = 0.1;
const RATIO_MIN: f32 = 0.02;
const RATIO_MAX: f32 = 1.0;
const RATIO_INC: f32 = 0.05;
const RATIO_DEC: f32 = 0.01;

/// The bank's coinsurance state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coinsurance {
    pub fixed: i64,
    pub ratio: f32,
    /// Raw damage of today's hits on the truck body (trailer hits never count).
    pub accident_severity: f32,
}

impl Default for Coinsurance {
    fn default() -> Self {
        Coinsurance { fixed: FIXED_BASE, ratio: RATIO_BASE, accident_severity: 0.0 }
    }
}

impl Coinsurance {
    /// `count` game midnights crossed since the last update: the first applies the day's severity and clears it,
    /// every boundary without severity eases the insurance.
    /// rules-complete.md DMG-49 midnight coinsurance update; A8 severity 0.4 takes 1000/0.10 to 1200/0.12.
    pub fn midnights(&mut self, count: u32) {
        for _ in 0..count {
            let s = std::mem::take(&mut self.accident_severity);
            if s > 0.0 {
                self.fixed += (FIXED_INC * s) as i64;
                self.ratio += s * RATIO_INC;
            } else {
                self.fixed -= FIXED_DEC;
                self.ratio -= RATIO_DEC;
            }
            self.fixed = self.fixed.clamp(FIXED_MIN, FIXED_MAX);
            self.ratio = self.ratio.clamp(RATIO_MIN, RATIO_MAX);
        }
    }

    /// What the player pays for one confirmed repair of `cost`: the truck and trailer rows are added first and
    /// the rule applies once to the sum. There is no balance check, so it can take the account below zero.
    /// Stock writes no autosave after it (measured; `damage-effects.md` 5.2 step 5 says it does).
    /// rules-complete.md DMG-43 coinsurance and F7 (round 5 coinsurance row).
    pub fn pays(&self, cost: i64) -> i64 {
        let pct = (self.ratio * 100.0) as i32;
        // R5-6: part = trunc(pct x 0.01 x C), 0.01 and C single precision (ratio 0.10 at C 1200 gives 119, not 120).
        let part = (pct as f32 * 0.01 * cost as f32) as i64;
        cost.min(self.fixed.max(part))
    }

    /// `pays` for a player with or without insurance data: with none the whole cost is paid (R5-6).
    pub fn pays_with(&self, has_insurance: bool, cost: i64) -> i64 {
        if has_insurance { self.pays(cost) } else { cost }
    }
}

/// The price of a total restoration of one vehicle (`damage-effects.md` 9.5): not insured.
pub fn restoration_price(accessory_prices: &[f32]) -> i64 {
    accessory_prices.iter().map(|p| (p * 1.1) as i64 + 1000).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_midnight_after_hits_raises_the_insurance() {
        // rules-complete.md A8 (severity 0.4: 1000/0.10 to 1200/0.12, severity 0), DMG-49 midnight coinsurance update
        // Measured check 13: severity 0.4 takes 1000 / 0.10 to 1200 / 0.12 and clears it.
        let mut c = Coinsurance { accident_severity: 0.4, ..Default::default() };
        c.midnights(1);
        assert_eq!((c.fixed, c.accident_severity), (1200, 0.0));
        assert!((c.ratio - 0.12).abs() < 1e-6);
        // A quiet day eases it by 100 and 0.01.
        c.midnights(1);
        assert_eq!(c.fixed, 1100);
        assert!((c.ratio - 0.11).abs() < 1e-6);
    }

    #[test]
    fn r5_6_copay_is_single_precision() {
        let c = Coinsurance { fixed: 0, ratio: 0.10, accident_severity: 0.0 };
        assert_eq!(c.pays(1200), 119);
    }

    #[test]
    fn r5_6_svc_coinsurance_oracle_rows() {
        // rules-complete.md DMG-43 coinsurance (oracle table, 300 rows)
        let mut n = 0;
        for l in include_str!("../tests/data/svc_coinsurance.tsv").lines().skip(1).filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = l.split('\t').collect();
            let c = Coinsurance { fixed: f[0].parse().unwrap(), ratio: f[1].parse().unwrap(), accident_severity: 0.0 };
            let (cost, ins, pay): (i64, bool, i64) = (f[2].parse().unwrap(), f[3] == "1", f[4].parse().unwrap());
            assert_eq!(c.pays_with(ins, cost), pay, "row {l}");
            n += 1;
        }
        assert_eq!(n, 300);
    }

    #[test]
    fn the_floor_applies_once_per_confirm() {
        // rules-complete.md DMG-43 coinsurance floor
        // Measured check 14 (fixed 1200, ratio 0.12): engine 3795 and chassis 1173.
        let c = Coinsurance { fixed: 1200, ratio: 0.12, accident_severity: 0.0 };
        assert_eq!(c.pays(3795 + 1173), 1200);
        assert_eq!((c.pays(3795), c.pays(1173)), (1200, 1173));
        let new = Coinsurance::default();
        assert_eq!((new.pays(600 + 600), new.pays(600) + new.pays(600)), (1000, 1200));
        assert_eq!((new.pays(600), new.pays(5000), new.pays(20000), new.pays(30000)), (600, 1000, 1999, 2999));
    }
}
