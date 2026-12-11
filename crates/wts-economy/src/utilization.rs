//! Rules: economy-complete.md C24, C 2.6.
//! Trailer utilization log (own trailer only), updated when a delivery builds its results (C 2.6 step 3).

use std::collections::BTreeMap;

const DAY_MIN: u32 = 1440;
/// Day buckets older than this many days are dropped.
pub const KEEP_DAYS: u32 = 30;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Utilization {
    pub total_distance_km: u32,
    pub job_count: u32,
    pub mass_sum: f32,
    /// Minutes of job time per day (day = game minute / 1440).
    pub day_minutes: BTreeMap<u32, u32>,
}

impl Utilization {
    /// C24: ignored when `time_taken` is longer than the profile's age (returns false); else distance (whole km), job
    /// count and mass sum rise, the job's minutes `[start, start + time_taken)` are spread into day buckets, and buckets
    /// older than 30 days are dropped.
    pub fn record(&mut self, now_min: u32, time_taken: u32, profile_age: u32, km: f32, mass: f32) -> bool {
        if time_taken > profile_age {
            return false;
        }
        self.total_distance_km += km as u32;
        self.job_count += 1;
        self.mass_sum += mass;
        let start = now_min.saturating_sub(time_taken);
        let mut t = start;
        while t < now_min {
            let day = t / DAY_MIN;
            let next = ((day + 1) * DAY_MIN).min(now_min);
            *self.day_minutes.entry(day).or_insert(0) += next - t;
            t = next;
        }
        let today = now_min / DAY_MIN;
        self.day_minutes.retain(|d, _| today.saturating_sub(*d) <= KEEP_DAYS);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // economy-complete.md C24: a job across midnight splits into two day buckets; totals rise.
    #[test]
    fn c24_minutes_spread_into_days() {
        let mut u = Utilization::default();
        assert!(u.record(1440 + 60, 120, 99999, 41.9, 1000.0));
        assert_eq!((u.total_distance_km, u.job_count, u.mass_sum), (41, 1, 1000.0));
        assert_eq!(u.day_minutes.get(&0), Some(&60));
        assert_eq!(u.day_minutes.get(&1), Some(&60));
    }

    // economy-complete.md C24: a time longer than the profile age is ignored; old buckets are dropped.
    #[test]
    fn c24_ignored_and_old_buckets_dropped() {
        let mut u = Utilization::default();
        assert!(!u.record(1000, 500, 100, 5.0, 5.0));
        assert_eq!(u, Utilization::default());
        u.record(100, 50, 9999, 1.0, 1.0);
        u.record(40 * DAY_MIN, 10, 9999, 1.0, 1.0);
        assert!(!u.day_minutes.contains_key(&0));
        assert_eq!(u.day_minutes.get(&39), Some(&10));
    }
}
