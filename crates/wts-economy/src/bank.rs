//! Rules: economy-complete.md D01, D02, D03, D04, D07, D08, D15, D 3.2, D 3.3, D 3.4, D 3.5, D 4, D 5, D12, D13.
//! Bank: balance, history, loans (spec `economy.md` section 5) and the money events of the rules lane.

use crate::defs::{EconomyDefs, LoanOffer};
use wts_rules::{MoneyReason, RulesEvent};

/// Game minutes in a day.
pub const DAY_MIN: u32 = 1440;

/// f32 of 1/7: the stock daily-payment routine multiplies by it instead of dividing (economy-complete.md D 3.4).
const ONE_SEVENTH: f32 = 0.142_857_15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    JobPay,
    /// A truck bought at a dealer (`truck-dealer-complete.md` 7.7).
    TruckPurchase,
    LoanTaken,
    /// One line for all loans of the day (`@@bank_msg_payment@@`).
    LoanPayment,
    /// The fine for abandoning a job (economy-complete.md B84).
    AbandonedJob,
    Rules(MoneyReason),
}

/// One bank history line; `amount` is signed (negative = money out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub game_min: u32,
    pub amount: i64,
    pub reason: Reason,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loan {
    pub principal: i64,
    pub interest_rate: f32,
    pub weeks: u32,
    /// Principal still owed (`B`).
    pub remaining: i64,
    /// Game minute the loan was taken; never changes (spec 7.5).
    pub time_stamp: u32,
}

impl Loan {
    pub fn new(offer: &LoanOffer, now_min: u32) -> Self {
        Loan { principal: offer.amount, interest_rate: offer.interest_rate, weeks: offer.duration_weeks, remaining: offer.amount, time_stamp: now_min }
    }

    /// A loan read from a save (spec 7.6).
    pub fn from_saved(l: &crate::save::SavedLoan) -> Self {
        Loan {
            principal: l.original_amount,
            interest_rate: l.interest_rate,
            weeks: l.duration_weeks,
            remaining: l.amount,
            time_stamp: l.time_stamp,
        }
    }

    fn principal_week(&self) -> f32 {
        (self.principal as f32 / self.weeks.max(1) as f32).round()
    }

    /// Weekly annuity `W` (economy-complete.md D 3.4): above rate 0.001, r = rate / 52, W = ceil(A r P / (P - 1)) with
    /// P = (1 + r)^n in f32; otherwise floor(A / n + 0.5).
    pub fn weekly(&self) -> i64 {
        let a = self.principal as f32;
        if self.interest_rate <= 0.001 {
            return self.principal_week() as i64;
        }
        let r = self.interest_rate * (1.0 / 52.0);
        let g = (1.0 + r).powi(self.weeks as i32);
        (a * r * g / (g - 1.0)).ceil() as i64
    }

    /// Daily charge `Q` = ceil(W x f32(1/7)) (economy-complete.md D 3.4: a multiple of 7 lands just above the integer, so W 7000 pays 1001).
    pub fn daily(&self) -> i64 {
        (self.weekly() as f32 * ONE_SEVENTH).ceil() as i64
    }

    /// Daily principal `Qp` = ceil(round(A / n) x f32(1/7)) (economy-complete.md D 3.4).
    pub fn daily_principal(&self) -> i64 {
        (self.principal_week() * ONE_SEVENTH).ceil() as i64
    }

    /// One day's payment against this loan's own amount (economy-complete.md D 3.5): the money paid, and whether the loan goes.
    /// A loan paid down to exactly 0 stays listed; the next run pays 0 and removes it.
    fn pay_day(&mut self) -> (i64, bool) {
        let (q, qp) = (self.daily(), self.daily_principal());
        if qp <= self.remaining {
            self.remaining -= qp;
            (q, false)
        } else {
            let last = (self.remaining.max(0) as f32 / qp as f32 * q as f32).trunc() as i64;
            self.remaining = 0;
            (last, true)
        }
    }
}

/// What can still be borrowed (economy-complete.md D 3.3): the limit less the amounts owed.
pub fn available(loan_limit: i64, loans: &[Loan]) -> i64 {
    (loan_limit - loans.iter().map(|l| l.remaining).sum::<i64>()).max(0)
}

/// The bank screen's "You can borrow" (economy-complete.md D 3.3): the largest sum of base offer amounts, repeats allowed, that is
/// at most `available`. A base amount is one no other offer amount divides (stock: only 10,000).
pub fn borrow_shown(offers: &[LoanOffer], available: i64) -> i64 {
    let amounts: Vec<i64> = offers.iter().map(|o| o.amount).filter(|&a| a > 0).collect();
    let base: Vec<i64> = amounts.iter().copied().filter(|&a| !amounts.iter().any(|&b| b != a && a % b == 0)).collect();
    fn gcd(a: i64, b: i64) -> i64 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let step = base.iter().copied().fold(0, gcd);
    if step <= 0 || available < step {
        return 0;
    }
    let top = (available / step).min(1 << 20) as usize;
    let mut reach = vec![false; top + 1];
    reach[0] = true;
    for i in 1..=top {
        reach[i] = base.iter().any(|&b| (b / step) as usize <= i && reach[i - (b / step) as usize]);
    }
    (0..=top).rev().find(|&i| reach[i]).map_or(0, |i| i as i64 * step)
}

/// Whole days a loan shows as elapsed (economy-complete.md D 3.3, proven on 420 oracle rows): 0 when the stamp is
/// before minute 720; otherwise e = minutes from the stamp to the next noon strictly after it, and the days are
/// 0 while now - stamp < e, else floor((now - stamp - e) / 1440). A loan taken exactly at noon shows one day low.
pub fn elapsed_days(time_stamp: u32, now_min: u32) -> u32 {
    if time_stamp < 720 || now_min < time_stamp {
        return 0;
    }
    let e = next_noon(time_stamp) - time_stamp;
    let elapsed = now_min - time_stamp;
    if elapsed < e { 0 } else { (elapsed - e) / DAY_MIN }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bank {
    pub balance: i64,
    pub loans: Vec<Loan>,
    pub history: Vec<Entry>,
    /// Game minute of the next noon payment run (`game_time` + `payment_timer`, spec 7.5);
    /// `None` until a loan is taken or a save sets it.
    pub next_run_min: Option<u32>,
    /// The balance is below zero (D 3.6): set by the withdrawal that crosses zero.
    pub overdraft: bool,
    /// Seconds in overdraft and warnings sent; both start from 0 (D 3.2, correction 2).
    pub overdraft_timer_s: f32,
    pub overdraft_warn_count: u32,
}

/// The next minute 720 of a day (12:00, `G` = 0 with stock data) after `now_min` (spec 7.5).
pub fn next_noon(now_min: u32) -> u32 {
    let day = now_min - now_min % DAY_MIN;
    if now_min % DAY_MIN < 720 { day + 720 } else { day + DAY_MIN + 720 }
}

impl Bank {
    pub fn new(balance: i64) -> Self {
        Bank { balance, history: Vec::with_capacity(256), ..Default::default() }
    }

    /// Money in or out with the overdraft flag (economy-complete.md D 3.2: withdraw below zero starts the overdraft,
    /// a deposit back to zero or more ends it).
    fn money_moves(&mut self, amount: i64) {
        self.balance += amount;
        if amount < 0 && !self.overdraft && self.balance < 0 {
            (self.overdraft, self.overdraft_timer_s, self.overdraft_warn_count) = (true, 0.0, 0);
        } else if amount > 0 && self.overdraft && self.balance >= 0 {
            self.overdraft = false;
        }
    }

    pub fn book(&mut self, game_min: u32, amount: i64, reason: Reason) {
        if amount == 0 {
            // economy-complete.md D02: a deposit of 0 still ends an overdraft whose balance is back at 0 or more (oracle).
            if self.overdraft && self.balance >= 0 {
                self.overdraft = false;
            }
            return;
        }
        self.money_moves(amount);
        self.history.push(Entry { game_min, amount, reason });
    }

    /// Books the money a rules event takes; other events are not money.
    pub fn book_rules(&mut self, game_min: u32, e: &RulesEvent) {
        if let RulesEvent::Money { reason, amount } = e {
            self.book(game_min, -amount, Reason::Rules(*reason));
        }
    }

    /// Takes loan offer `i` of `bank_data` (economy-complete.md D 3.3 take): a new loan with the offer's amount, rate
    /// and weeks, time stamp = the take minute, then a deposit of the amount.
    pub fn take_loan(&mut self, d: &EconomyDefs, i: usize, now_min: u32) -> Option<&Loan> {
        let offer = d.loans.get(i)?;
        self.loans.push(Loan::new(offer, now_min));
        self.book(now_min, offer.amount, Reason::LoanTaken);
        self.next_run_min.get_or_insert(next_noon(now_min));
        self.loans.last()
    }

    /// Runs every noon payment run up to `now_min` (spec 7.5): in each, every loan at least
    /// 1440 minutes old pays one day (section 5); the run's total is one history line.
    pub fn advance(&mut self, now_min: u32) {
        let Some(mut t) = self.next_run_min else { return };
        while t <= now_min {
            let mut paid = 0;
            self.loans.retain_mut(|l| {
                if !(t > l.time_stamp && t - l.time_stamp >= DAY_MIN) {
                    return true;
                }
                let (money, gone) = l.pay_day();
                paid += money;
                !gone
            });
            self.book(t, -paid, Reason::LoanPayment);
            t += DAY_MIN;
        }
        self.next_run_min = Some(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::defs;

    /// economy-complete.md D07, D08, D 3.5: 10000 at 0.23 for 4 weeks: W 2528, Q 362, Qp 358; 27 full days, then 337.
    /// Taken at 10:00, so the first noon (120 min old) skips and day n pays at noon of day n.
    #[test]
    fn spec_loan_example() {
        let d = defs();
        let mut b = Bank::new(0);
        let l = *b.take_loan(&d, 0, 600).unwrap();
        assert_eq!((l.weekly(), l.daily(), l.daily_principal()), (2528, 362, 358));
        assert_eq!(b.balance, 10000);
        b.advance(720 + 27 * DAY_MIN);
        assert_eq!(b.balance, 10000 - 27 * 362);
        assert_eq!(b.loans[0].remaining, 334);
        b.advance(720 + 28 * DAY_MIN);
        assert_eq!(b.balance, 10000 - 27 * 362 - 337);
        assert!(b.loans.is_empty());
        assert_eq!(b.history.iter().filter(|e| e.reason == Reason::LoanPayment).count(), 28);
    }

    /// Spec 7.5: taken at 10:03 pays first at noon the next day; taken at 12:30 skips the next
    /// noon (1410 min old) and pays the noon after.
    #[test]
    fn first_payment_waits_a_full_day() {
        let d = defs();
        let mut b = Bank::new(0);
        b.take_loan(&d, 0, 603);
        b.advance(720 + DAY_MIN - 1);
        assert_eq!(b.balance, 10000);
        b.advance(720 + DAY_MIN);
        assert_eq!(b.balance, 10000 - 362);

        let mut b = Bank::new(0);
        b.take_loan(&d, 0, 750);
        b.advance(720 + DAY_MIN);
        assert_eq!(b.balance, 10000);
        b.advance(720 + 2 * DAY_MIN);
        assert_eq!(b.balance, 10000 - 362);
    }

    /// economy-complete.md D07, D 3.4, the four stock offers: Q = 362, 1207, 1814 and 5788 (D-R1), Qp 358, 1191, 1786, 5715.
    #[test]
    fn d3_4_the_four_stock_loans_cost_362_1207_1814_and_5788_a_day() {
        let d = defs();
        let got: Vec<(i64, i64, i64)> = d.loans.iter().map(|o| { let l = Loan::new(o, 0); (l.weekly(), l.daily(), l.daily_principal()) }).collect();
        assert_eq!(got, [(2528, 362, 358), (8446, 1207, 1191), (12696, 1814, 1786), (40511, 5788, 5715)]);
    }

    /// economy-complete.md D 3.5 and D-R3: a loan whose amount equals Qp pays Q, stays listed at 0, and the next run pays 0 and
    /// removes it.
    #[test]
    fn d3_5_a_loan_paid_to_exactly_zero_stays_one_more_day() {
        let d = defs();
        let mut b = Bank::new(10_000);
        b.loans = vec![Loan { remaining: 358, ..Loan::new(&d.loans[0], 0) }];
        b.next_run_min = Some(DAY_MIN + 720);
        b.advance(DAY_MIN + 720);
        assert_eq!((b.balance, b.loans.len(), b.loans[0].remaining), (10_000 - 362, 1, 0));
        b.advance(2 * DAY_MIN + 720);
        assert_eq!((b.balance, b.loans.len()), (10_000 - 362, 0));
    }

    /// economy-complete.md D02, D03, D 3.2: the withdrawal that crosses zero starts the overdraft with timer and warn count at 0; a deposit
    /// back to zero or more ends it.
    #[test]
    fn d3_2_overdraft_start_zeroes_timer_and_warn_count() {
        let mut b = Bank::new(100);
        (b.overdraft_timer_s, b.overdraft_warn_count) = (55.0, 2);
        b.book(0, -100, Reason::LoanPayment);
        assert!(!b.overdraft, "zero is not an overdraft");
        b.book(0, -1, Reason::LoanPayment);
        assert_eq!((b.overdraft, b.overdraft_timer_s, b.overdraft_warn_count), (true, 0.0, 0));
        b.overdraft_warn_count = 1;
        b.book(0, -5, Reason::LoanPayment);
        assert_eq!(b.overdraft_warn_count, 1, "already in overdraft: nothing is reset");
        b.book(0, 6, Reason::JobPay);
        assert!(!b.overdraft);
    }

    /// economy-complete.md D04, D 3.3 and D-R5: 700,000 less 580,234 owed leaves 119,766, shown as $110,000; 130,000 shows as it is.
    #[test]
    fn d3_3_you_can_borrow_rounds_down_to_the_base_amounts() {
        let d = defs();
        let loans = [Loan { remaining: 580_234, ..Loan::new(&d.loans[3], 0) }];
        assert_eq!(available(700_000, &loans), 119_766);
        assert_eq!(borrow_shown(&d.loans, 119_766), 110_000);
        assert_eq!(borrow_shown(&d.loans, 130_000), 130_000);
        assert_eq!(borrow_shown(&d.loans, 9_999), 0);
        assert_eq!(available(100, &loans), 0);
    }

    #[test]
    fn rules_money_goes_out() {
        let mut b = Bank::new(1000);
        b.book_rules(5, &RulesEvent::Money { reason: MoneyReason::Fuel, amount: 250 });
        b.book_rules(5, &RulesEvent::OutOfFuel);
        assert_eq!(b.balance, 750);
        assert_eq!(b.history.len(), 1);
    }

    /// economy-complete.md D 3.4: W 7000 (multiple of 7) pays 1001 a day, not 1000; the stock four are unaffected.
    #[test]
    fn d3_4_a_weekly_payment_that_is_a_multiple_of_seven_rounds_up() {
        let l = Loan { principal: 7000, interest_rate: 0.0, weeks: 1, remaining: 7000, time_stamp: 0 };
        assert_eq!((l.weekly(), l.daily(), l.daily_principal()), (7000, 1001, 1001));
    }

    /// economy-complete.md D15, D 3.3 elapsed days: rows from the oracle table (stamp, now) = days.
    #[test]
    fn d3_3_elapsed_days_follow_the_noon_rule() {
        assert_eq!(elapsed_days(719, 100_000), 0, "a stamp below minute 720 counts nothing");
        assert_eq!(elapsed_days(720, 720 + 1440), 0, "taken exactly at noon shows one day low");
        assert_eq!(elapsed_days(720, 720 + 2880), 1);
        assert_eq!(elapsed_days(800, 800 + 1360 - 1), 0);
        assert_eq!(elapsed_days(800, 800 + 1360), 0);
        assert_eq!(elapsed_days(800, 800 + 1360 + 1440), 1);
        assert_eq!(elapsed_days(2000, 1000), 0, "now before the stamp");
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    /// economy-complete.md D 4, D 5: a withdrawal during a payment run can start the overdraft mid-run, and the 400,000
    /// offer costs 5,788 a day, not 5,768.
    #[test]
    fn d4_withdraw_starts_the_overdraft_and_d5_the_big_loan() {
        let mut b = Bank::new(100);
        b.book(10, -150, Reason::LoanPayment);
        assert!(b.overdraft);
        assert_eq!((b.overdraft_timer_s, b.overdraft_warn_count), (0.0, 0));
        let big = Loan::new(&LoanOffer { amount: 400_000, interest_rate: 0.23, duration_weeks: 26 }, 0);
        assert_ne!(big.daily(), 5768);
    }

    /// economy-complete.md D12, D13: the bank screen's greyed offer (borrow cell) and the repay confirm gate.
    #[test]
    fn d12_d13_borrow_cell_and_repay_gate() {
        let offers = [LoanOffer { amount: 10_000, interest_rate: 0.05, duration_weeks: 4 }];
        assert_eq!(borrow_shown(&offers, 25_000), 20_000);
        assert_eq!(borrow_shown(&offers, 9_999), 0);
        assert!(crate::bankevents::can_repay(0, 5_000, 5_000));
        assert!(!crate::bankevents::can_repay(0, 5_001, 5_000));
    }
}
