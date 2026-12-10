//! Rules: economy-complete.md D 3.3, D 3.8, D05, D14, D17, D18.
//! The bank's two special events and the repay gate (spec `economy-complete.md` D 3.3 repay and D 3.8): the bank
//! opens at the second delivery, and the credit limit rises with the level. Money and loans stay in [`crate::bank`].

use crate::bank::{Bank, Reason};

/// `special_event_data.sii` (economy-complete.md D 3.8, [data]); stock below.
#[derive(Clone, Debug, PartialEq)]
pub struct SpecialData {
    pub jobs_before_first_loan: u32,
    pub level_for_credit_raise: Vec<u32>,
    pub credit_limit: Vec<i64>,
}

impl Default for SpecialData {
    fn default() -> Self {
        SpecialData { jobs_before_first_loan: 2, level_for_credit_raise: vec![0, 3], credit_limit: vec![130_000, 500_000] }
    }
}

/// The bank fields the events read and write, and whether each event is still in the special-event list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BankEvents {
    pub app_enabled: bool,
    pub loan_limit: i64,
    pub credit_listed: bool,
    pub start_listed: bool,
}

impl Default for BankEvents {
    /// A new profile (economy-complete.md D 3.1): bank app disabled, loan limit 0, both events listed.
    fn default() -> Self {
        BankEvents { app_enabled: false, loan_limit: 0, credit_listed: true, start_listed: true }
    }
}

/// A mail the events send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mail {
    BankStart,
    /// `mail.bank_credit` with `$MONEY$` = the new limit.
    BankCredit(i64),
}

/// Index of the last `level_for_credit_raise` entry at or below `level` (economy-complete.md D 3.8, D17): entry `i`
/// when `entry[i] <= L` and `i` is last or `entry[i+1] > L`; 0 for an empty list.
pub fn credit_index(levels: &[u32], level: u32) -> usize {
    (0..levels.len()).find(|&i| levels[i] <= level && (i + 1 == levels.len() || levels[i + 1] > level)).unwrap_or(0)
}

/// What a delivery count `N` is (economy-complete.md D 3.8, D18): the sum of the dock counts of the three transport
/// units plus the bus job log entries plus the car job log's cached count.
pub fn job_count(dock_counts: &[u32], bus_entries: u32, car_cached: u32) -> u32 {
    dock_counts.iter().sum::<u32>() + bus_entries + car_cached
}

impl BankEvents {
    /// One pass over the special-event list, in list order: the credit raise, then the bank start (D 3.8; the
    /// measured order of the mails). For each listed event a false keep condition removes it; otherwise a true fire
    /// condition runs its action. `level` is the larger of the truck and bus levels; `jobs` is [`job_count`];
    /// `locked` is `screen_access_list`.
    pub fn pass(&mut self, d: &SpecialData, level: u32, jobs: u32, locked: &mut Vec<String>) -> Vec<Mail> {
        let mut mails = Vec::new();
        if self.credit_listed {
            let keep = d.credit_limit.last().is_some_and(|&last| self.loan_limit < last);
            if !keep {
                self.credit_listed = false;
            } else {
                let i = credit_index(&d.level_for_credit_raise, level);
                if i != 0 && i < d.credit_limit.len() && self.loan_limit < d.credit_limit[i] {
                    self.loan_limit = d.credit_limit[i];
                    mails.push(Mail::BankCredit(self.loan_limit));
                }
            }
        }
        if self.start_listed {
            if self.app_enabled {
                self.start_listed = false;
            } else if jobs >= d.jobs_before_first_loan {
                locked.retain(|s| s != "screen.bank");
                self.app_enabled = true;
                if let Some(&first) = d.credit_limit.first() {
                    self.loan_limit = first;
                }
                mails.push(Mail::BankStart);
            }
        }
        mails
    }
}

/// Can repay (economy-complete.md D 3.3, D05): `min_after_loan_repay + loan.amount <= money` (the minimum is 0 in stock data).
pub fn can_repay(min_after_loan_repay: i64, loan_amount: i64, money: i64) -> bool {
    min_after_loan_repay + loan_amount <= money
}

/// Repay button, id 300 on the selected row (economy-complete.md D 3.3, D14): needs the app enabled and can-repay;
/// withdraws the loan's amount and removes it. No fee, no interest. Returns whether it ran.
pub fn repay(bank: &mut Bank, app_enabled: bool, selected: usize, min_after_loan_repay: i64, game_min: u32) -> bool {
    let Some(l) = bank.loans.get(selected) else { return false };
    if !app_enabled || !can_repay(min_after_loan_repay, l.remaining, bank.balance) {
        return false;
    }
    let amount = l.remaining;
    bank.loans.remove(selected);
    bank.book(game_min, -amount, Reason::LoanPayment);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bank::Loan;
    use crate::defs::LoanOffer;

    fn tsv(text: &'static str) -> impl Iterator<Item = Vec<f64>> {
        text.lines().skip(1).filter(|l| !l.is_empty()).map(|l| l.split('\t').map(|v| v.parse().unwrap()).collect())
    }

    /// economy-complete.md D17: the index is the last entry at or below the level; empty list gives 0.
    #[test]
    fn d17_credit_index() {
        let l = [0, 3];
        assert_eq!((credit_index(&l, 0), credit_index(&l, 2), credit_index(&l, 3), credit_index(&l, 40)), (0, 0, 1, 1));
        assert_eq!(credit_index(&[], 9), 0);
        assert_eq!(credit_index(&[0, 3, 10], 10), 2);
    }

    /// economy-complete.md D 3.8, D18: the bank opens at the second delivery, takes `screen.bank` off the locked list,
    /// sets the limit to the first credit entry and mails once; the event then leaves the list.
    #[test]
    fn d3_8_bank_opens_at_the_second_delivery() {
        let (d, mut e) = (SpecialData::default(), BankEvents::default());
        let mut locked = vec!["screen.bank".to_string(), "screen.skills".to_string()];
        assert!(e.pass(&d, 0, 1, &mut locked).is_empty());
        assert_eq!((e.app_enabled, e.loan_limit), (false, 0));
        assert_eq!(e.pass(&d, 0, job_count(&[1, 1], 0, 0), &mut locked), vec![Mail::BankStart]);
        assert_eq!((e.app_enabled, e.loan_limit, locked.clone()), (true, 130_000, vec!["screen.skills".to_string()]));
        assert!(e.pass(&d, 0, 3, &mut locked).is_empty());
        assert!(!e.start_listed, "the event leaves the list on the next pass");
    }

    /// economy-complete.md D 3.8, D17 (measured 12-08): level 5 with one prior delivery, then the second: bank_credit
    /// $500,000 first, then bank_start; the limit reads 130,000 until the next pass raises it to 500,000 and the credit
    /// event leaves the list.
    #[test]
    fn d3_8_credit_raise_before_bank_start_then_raised_again() {
        let (d, mut e) = (SpecialData::default(), BankEvents::default());
        let mut locked = vec!["screen.bank".to_string()];
        assert_eq!(e.pass(&d, 5, 2, &mut locked), vec![Mail::BankCredit(500_000), Mail::BankStart]);
        assert_eq!(e.loan_limit, 130_000);
        assert_eq!(e.pass(&d, 5, 2, &mut locked), vec![Mail::BankCredit(500_000)]);
        assert_eq!(e.loan_limit, 500_000);
        assert!(e.pass(&d, 5, 2, &mut locked).is_empty());
        assert!(!e.credit_listed && !e.start_listed);
    }

    /// economy-complete.md D 3.8: below level 3 no raise; the raise does not look at `app_enabled`.
    #[test]
    fn d3_8_credit_needs_level_3() {
        let (d, mut e) = (SpecialData::default(), BankEvents::default());
        assert!(e.pass(&d, 2, 0, &mut Vec::new()).is_empty());
        assert_eq!(e.loan_limit, 0);
        assert_eq!(e.pass(&d, 3, 0, &mut Vec::new()), vec![Mail::BankCredit(500_000)]);
        assert!(!e.app_enabled);
    }

    /// economy-complete.md D 3.3, D05, D14: repay needs the app on and `min + amount <= money`; it withdraws the
    /// loan's amount and removes the row.
    #[test]
    fn d3_3_repay_gate_and_effect() {
        let offer = LoanOffer { amount: 10_000, interest_rate: 0.23, duration_weeks: 4 };
        let mut b = Bank::new(9_999);
        b.loans.push(Loan::new(&offer, 0));
        assert!(!can_repay(0, 10_000, 9_999) && can_repay(0, 10_000, 10_000) && !can_repay(1, 10_000, 10_000));
        assert!(!repay(&mut b, true, 0, 0, 5), "9,999 is short");
        b.balance = 12_000;
        assert!(!repay(&mut b, false, 0, 0, 5), "app disabled");
        assert!(!repay(&mut b, true, 3, 0, 5), "no such row");
        assert!(repay(&mut b, true, 0, 0, 5));
        assert_eq!((b.balance, b.loans.len()), (2_000, 0));
    }

    /// economy-complete.md D02, D03, D16, C21, D 3.2 (oracle, 133 rows): the deposit routine over balance, overdraft flag and
    /// signed amount. A negative amount runs the opposite operation; the timer resets only when the flag starts.
    #[test]
    fn d16_bank_deposit_matches_the_oracle_table() {
        let mut n = 0;
        for v in tsv(include_str!("../tests/data/oracle_bank.tsv")) {
            let (bal, od, amt) = (v[0] as i64, v[1] == 1.0, v[2] as i64);
            let mut b = Bank::new(bal);
            (b.overdraft, b.overdraft_timer_s) = (od, 777.0);
            b.book(0, amt, Reason::JobPay);
            assert_eq!((b.balance, b.overdraft as u8, b.overdraft_timer_s), (v[4] as i64, v[5] as u8, v[6] as f32), "row {v:?}");
            n += 1;
        }
        assert_eq!(n, 133);
    }
}
