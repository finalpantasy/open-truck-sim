//! One stock payment run on every row of the oracle's run table (economy-complete.md D 3.4, `ocv-econ-run.tsv`, 1,375
//! rows): amount left and money withdrawn must equal the stock routine's. Ground truth: only our code changes.
//! Skipped when the oracle proof folder (`$OTS_ORACLE_PROOF`, default A:/dev/wts-re/oracle/proof) is absent.

use wts_economy::bank::{Bank, Loan};

#[test]
fn loan_run_rows() {
    let dir = std::env::var("OTS_ORACLE_PROOF").unwrap_or_else(|_| "A:/dev/wts-re/oracle/proof".into());
    let Ok(text) = std::fs::read_to_string(format!("{dir}/ocv-econ-run.tsv")) else {
        eprintln!("oracle table absent, skipped");
        return;
    };
    let mut n = 0;
    for line in text.lines().skip(1).filter(|l| !l.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        let (b, a, weeks): (i64, i64, u32) = (c[0].parse().unwrap(), c[1].parse().unwrap(), c[2].parse().unwrap());
        let (rate, stamp, now): (f32, u32, u32) = (c[3].parse().unwrap(), c[4].parse().unwrap(), c[5].parse().unwrap());
        let (after, count, withdraw): (i64, usize, i64) = (c[7].parse().unwrap(), c[8].parse().unwrap(), c[9].parse().unwrap());
        let mut bank = Bank::new(10_000_000);
        bank.loans = vec![Loan { principal: a, interest_rate: rate, weeks, remaining: b, time_stamp: stamp }];
        bank.next_run_min = Some(now);
        bank.advance(now);
        let paid = 10_000_000 - bank.balance;
        assert_eq!(paid, withdraw, "withdrawn, row `{line}`");
        assert_eq!(bank.loans.len(), count, "loan count, row `{line}`");
        if let Some(l) = bank.loans.first() {
            assert_eq!(l.remaining, after, "amount left, row `{line}`");
        }
        n += 1;
    }
    assert_eq!(n, 1375);
}
