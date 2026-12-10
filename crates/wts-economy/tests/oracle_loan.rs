//! Loan weekly installment W (economy-complete.md D 3, section 0.1a) over the oracle grid: 216 rows,
//! amount 1,000..700,000 x rate 0..0.23 x weeks 1..26. Daily charge is ceil(f32(W) x f32(1/7)), economy-complete.md D 3.4 correction (a multiple of 7 rounds up).

use wts_economy::bank::Loan;
use wts_economy::defs::LoanOffer;

#[test]
fn loan_w_grid() {
    let mut n = 0;
    for line in include_str!("data/loan_w.tsv").lines().skip(1).filter(|l| !l.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        let offer = LoanOffer { amount: c[0].parse().unwrap(), interest_rate: c[1].parse().unwrap(), duration_weeks: c[2].parse().unwrap() };
        let w: i64 = c[3].parse().unwrap();
        let l = Loan::new(&offer, 0);
        assert_eq!(l.weekly(), w, "row `{line}`");
        assert_eq!(l.daily(), (w as f32 * 0.142_857_15_f32).ceil() as i64, "daily, row `{line}`");
        n += 1;
    }
    assert_eq!(n, 216);
}
