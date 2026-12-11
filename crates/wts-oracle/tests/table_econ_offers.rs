//! Offer rules against stored stock tables (job-offers.md 3.3). `jobs-softdraw` has two columns named `ret`: the first is the raw
//! bit pattern of the second (the float result, -1.0 for no cap), so the table is read as text and the second one is used.

mod econ_common;

use econ_common::rows;
use wts_freight::market::soft_cap_of;

/// The case (`cases/ocv-jobs-softdraw.toml`) gives the skill object the list 100, 250, 500, 1000, 2000, 4000.
#[test]
fn jobs_softdraw() {
    let Some(rs) = rows("job-offers", "jobs-softdraw") else { return };
    assert_eq!(rs.len(), 1440);
    let caps = [100.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0];
    for r in rs {
        let u = (r.n("raw") as u32 >> 9) as f32 * (1.0 / 8_388_608.0);
        let got = soft_cap_of(u, r.f("g") as f32, r.f("lim") as f32, r.n("n") as u32, &caps).unwrap_or(-1.0);
        assert_eq!(got as f64, r.f("ret"), "row raw={} g={} lim={} n={}", r.s("raw"), r.s("g"), r.s("lim"), r.s("n"));
    }
}
