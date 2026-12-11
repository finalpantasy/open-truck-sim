//! Loans against stored stock tables (economy-complete.md D 3.3 and 3.4): weekly installment W, elapsed days, the noon payment
//! run and its eligibility (`stamp < t` and `t - stamp >= 1440`, `t` = game time + offset).

mod econ_common;

use econ_common::rows;
use wts_economy::bank::{elapsed_days, Bank, Loan};
use wts_economy::defs::LoanOffer;

#[test]
fn econ_w() {
    wts_oracle::check_table(
        "economy-complete",
        "econ-w",
        |r| {
            let offer = LoanOffer { amount: r.int("amount"), interest_rate: r.get("rate") as f32, duration_weeks: r.int("weeks") as u32 };
            vec![("W", Loan::new(&offer, 0).weekly() as f64)]
        },
        0.0,
    );
}

#[test]
fn econ_days() {
    wts_oracle::check_table("economy-complete", "econ-days", |r| vec![("days", elapsed_days(r.int("stamp") as u32, r.int("now") as u32) as f64)], 0.0);
}

/// `econ-elig` and `econ-run`: one run at minute `now + off`; `-` in the withdraw column means nothing was paid.
#[test]
fn econ_run_and_elig() {
    for rule in ["econ-run", "econ-elig"] {
        let Some(rs) = rows("economy-complete", rule) else { continue };
        assert!(!rs.is_empty());
        for r in rs {
            let (now, off) = (r.n("now"), r.n("off"));
            let t = (now + off) as u32;
            let mut bank = Bank::new(10_000_000);
            bank.loans = vec![Loan { principal: r.n("A"), interest_rate: r.f("rate") as f32, weeks: r.n("weeks") as u32, remaining: r.n("B"), time_stamp: r.n("stamp") as u32 }];
            bank.next_run_min = Some(t);
            bank.advance(t);
            let paid = 10_000_000 - bank.balance;
            let want = if r.has("withdraw.arg3") { r.n("withdraw.arg3") } else { 0 };
            assert_eq!(paid, want, "{rule} withdrawn");
            assert_eq!(bank.loans.len() as i64, r.n("count_after"), "{rule} count");
            if let Some(l) = bank.loans.first() {
                assert_eq!(l.remaining, r.n("amount_after"), "{rule} amount left");
            }
        }
    }
}
