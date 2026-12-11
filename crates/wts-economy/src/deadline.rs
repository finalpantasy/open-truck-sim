//! Rules: economy-complete.md B 3, B 3.1, B 3.2, B 3.3, B 3.4, B 3.5, B29, B75, A39.
//! The delivery window a take writes into the job: `time_lower_limit` and `time_upper_limit` (spec
//! `economy-complete.md` B 3.1 to B 3.5). Written once at the take; nothing moves them later (B 3.3).

/// The data the window reads (economy-complete.md B 3.1): `simulation_avg_speed`, `maximum_driving_time`,
/// `sleeping_time` and `delivery_window[]`. Stock values below.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    pub avg_speed: f32,
    pub max_driving: u32,
    pub sleeping: u32,
    pub delivery_window: Vec<u32>,
}

impl Default for Rules {
    fn default() -> Self {
        Rules { avg_speed: 62.0, max_driving: 840, sleeping: 600, delivery_window: vec![400, 250, 90] }
    }
}

/// Cargo Market only (economy-complete.md B 3.2 step 6): loading time of the units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loading {
    pub units: u32,
    /// `unit_load_time`, seconds per unit, from the cargo def.
    pub unit_load_time: f32,
}

/// `(lower, upper)` in game minutes (economy-complete.md B 3.2, all unsigned 32-bit):
/// 1. `t = trunc(km / V x 60) + ferry` in single precision;
/// 2. `lower = now + t`;
/// 3. `d = min(P, M) + t`, and while `d > M`: `lower += S`, `d -= M`;
/// 4. `lower -= floor(W / 4)`; 5. `upper = lower + W`;
/// 6. Cargo Market: `L = trunc(units x unit_load_time x (1/60))`, added to both.
/// `None` for an urgency past `delivery_window[]` (the game asserts; B 3.4) or `maximum_driving_time` 0 (it never ends).
pub fn limits(rules: &Rules, now: u32, km: u16, ferry: u16, urgency: u32, driving: u32, loading: Option<Loading>) -> Option<(u32, u32)> {
    let w = *rules.delivery_window.get(urgency as usize)?;
    if rules.max_driving == 0 {
        return None;
    }
    let t = (km as f32 / rules.avg_speed * 60.0).trunc() as u32 + ferry as u32;
    let mut lower = now.wrapping_add(t);
    let mut d = driving.min(rules.max_driving) + t;
    while d > rules.max_driving {
        lower = lower.wrapping_add(rules.sleeping);
        d -= rules.max_driving;
    }
    lower = lower.wrapping_sub(w / 4);
    let mut upper = lower.wrapping_add(w);
    if let Some(l) = loading {
        let load = (l.units as f32 * l.unit_load_time * 0.016_666_668).trunc() as u32;
        lower = lower.wrapping_add(load);
        upper = upper.wrapping_add(load);
    }
    Some((lower, upper))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// economy-complete.md B 3, B 3.5, A39, B29, B75: the ten worked examples (first jobs, quick jobs with and without a sleep, and the
    /// Cargo Market batteries with L = 28).
    #[test]
    fn b3_5_worked_examples() {
        let r = Rules::default();
        let rows: [(u32, u16, u16, u32, u32, Option<Loading>, (u32, u32)); 10] = [
            (600, 41, 0, 0, 0, None, (539, 939)),
            (600, 24, 0, 0, 0, None, (523, 923)),
            (789, 328, 0, 0, 0, None, (1006, 1406)),
            (12330, 210, 0, 0, 494, None, (12433, 12833)),
            (12528, 498, 0, 0, 198, None, (12909, 13309)),
            (7966, 538, 0, 0, 708, None, (8986, 9386)),
            (9035, 927, 0, 0, 501, None, (10432, 10832)),
            (958, 581, 0, 0, 0, None, (1420, 1820)),
            (4790, 935, 0, 0, 776, None, (6194, 6594)),
            (614, 1002, 0, 0, 12, Some(Loading { units: 22, unit_load_time: 78.0 }), (2111, 2511)),
        ];
        for (now, km, ferry, u, p, load, want) in rows {
            assert_eq!(limits(&r, now, km, ferry, u, p, load), Some(want), "now {now} km {km}");
        }
    }

    /// economy-complete.md B 3.3, B 3.4: km 0 gives `t = ferry`; P above 840 clamps; d exactly 840 does not sleep; urgency
    /// 1 and 2 use windows 250 and 90; a cleared slot's urgency has no window; maximum driving time 0 has no answer.
    #[test]
    fn b3_4_edge_cases() {
        let r = Rules::default();
        assert_eq!(limits(&r, 1000, 0, 30, 0, 0, None), Some((1000 + 30 - 100, 1000 + 30 - 100 + 400)));
        assert_eq!(limits(&r, 1000, 0, 0, 0, 5000, None), limits(&r, 1000, 0, 0, 0, 840, None));
        // 840 minutes of driving in total: no sleep. 841: one sleep.
        let t = |km: u16| (km as f32 / 62.0 * 60.0).trunc() as u32;
        let (a, b) = (limits(&r, 0, 868, 0, 0, 0, None).unwrap(), limits(&r, 0, 870, 0, 0, 0, None).unwrap());
        assert_eq!((t(868), t(870)), (840, 841));
        assert_eq!((a.0, b.0), (840 - 100, 841 + 600 - 100));
        assert_eq!(limits(&r, 600, 41, 0, 1, 0, None), Some((600 + 39 - 62, 600 + 39 - 62 + 250)));
        assert_eq!(limits(&r, 600, 41, 0, 2, 0, None), Some((600 + 39 - 22, 600 + 39 - 22 + 90)));
        assert_eq!(limits(&r, 600, 41, 0, u32::MAX, 0, None), None);
        assert_eq!(limits(&Rules { max_driving: 0, ..Rules::default() }, 600, 41, 0, 0, 0, None), None);
        assert_eq!(limits(&r, 600, 41, 0, 0, 0, Some(Loading { units: 0, unit_load_time: 78.0 })), limits(&r, 600, 41, 0, 0, 0, None));
    }

    /// economy-complete.md B 3.2 step 1: `trunc(km / 62 x 60)` in single precision equals `floor(30 km / 31)` for
    /// every 16-bit km (the spec's arithmetic bound, checked over the whole range).
    #[test]
    fn b3_2_trip_minutes_equal_the_integer_form_for_every_km() {
        for km in 0..=u16::MAX {
            assert_eq!((km as f32 / 62.0 * 60.0).trunc() as u32, 30 * km as u32 / 31, "km {km}");
        }
    }
}
