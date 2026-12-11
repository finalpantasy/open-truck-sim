//! Delivery window at take (economy-complete.md B 3.2, job-offers.md 3.6) against stored stock tables. The `-cm` tables
//! add the Cargo Market loading term (units x unit_load_time); the others carry units and load_time but the Quick Job and
//! Freight Market rules ignore them.

use wts_economy::deadline::{limits, Loading, Rules};

fn window(cm: bool) -> impl Fn(&wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    move |r| {
        let rules = Rules { avg_speed: r.get("speed") as f32, max_driving: r.int("maxdrive") as u32, sleeping: r.int("sleep") as u32, ..Rules::default() };
        let loading = cm.then(|| Loading { units: r.int("units") as u32, unit_load_time: r.get("load_time") as f32 });
        let (lo, up) = limits(&rules, r.int("now") as u32, r.int("km") as u16, r.int("ferry") as u16, r.int("urgency") as u32, r.int("P") as u32, loading).unwrap();
        vec![("lower", lo as f64), ("upper", up as f64)]
    }
}

#[test]
fn deadline_tables() {
    wts_oracle::check_table("job-offers", "jobs-deadline", window(false), 0.0);
    wts_oracle::check_table("job-offers", "jobs-deadline-cm", window(true), 0.0);
    wts_oracle::check_table("desktop-jobs-complete", "deadline", window(false), 0.0);
    wts_oracle::check_table("desktop-jobs-complete", "fj-deadline", window(false), 0.0);
    wts_oracle::check_table("desktop-jobs-complete", "fj-deadline-allkm", window(false), 0.0);
    wts_oracle::check_table("desktop-jobs-complete", "fj-deadline-cm", window(true), 0.0);
}
