//! Loans against stored stock tables (economy-complete.md D 3.3 and 3.4): weekly installment W, elapsed days, the noon payment
//! run and its eligibility (`stamp < t` and `t - stamp >= 1440`, `t` = game time + offset).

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

/// `econ-elig` and `econ-run`: one run at minute `now + off`; a `-` in the withdraw column means nothing was paid.
fn run_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let t = (r.int("now") + r.int("off")) as u32;
    let mut bank = Bank::new(10_000_000);
    bank.loans = vec![Loan { principal: r.int("A"), interest_rate: r.get("rate") as f32, weeks: r.int("weeks") as u32, remaining: r.int("B"), time_stamp: r.int("stamp") as u32 }];
    bank.next_run_min = Some(t);
    bank.advance(t);
    let paid = (10_000_000 - bank.balance) as f64;
    let mut out = vec![("withdraw.arg3", if paid == 0.0 && !r.has("withdraw.arg3") { f64::NAN } else { paid }), ("count_after", bank.loans.len() as f64)];
    if let Some(l) = bank.loans.first() {
        out.push(("amount_after", l.remaining as f64));
    }
    out
}

#[test]
fn econ_run() {
    wts_oracle::check_table("economy-complete", "econ-run", run_row, 0.0);
}

#[test]
fn econ_elig() {
    wts_oracle::check_table("economy-complete", "econ-elig", run_row, 0.0);
}
