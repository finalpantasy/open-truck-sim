//! Offer rules against stored stock tables (job-offers.md 3.3). `jobs-softdraw` has two columns named `ret`: the first is the raw
//! bit pattern of the second (the float result, -1.0 for no cap), so the second one is addressed as `ret#2`.

use wts_freight::market::soft_cap_of;

/// The case (`cases/ocv-jobs-softdraw.toml`) gives the skill object the list 100, 250, 500, 1000, 2000, 4000.
#[test]
fn jobs_softdraw() {
    let caps = [100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0];
    wts_oracle::check_table(
        "job-offers",
        "jobs-softdraw",
        |r| {
            let u = (r.int("raw") as u32 >> 9) as f32 * (1.0 / 8_388_608.0);
            let got = soft_cap_of(u, r.get("g") as f32, r.get("lim") as f32, r.int("n") as u32, &caps).unwrap_or(-1.0);
            vec![("ret#2", got as f64)]
        },
        0.0,
    );
}
