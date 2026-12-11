//! Automatic shifting: the gear search (truck-drivetrain 4.7).
//! Parity: truck-physics-complete 4.7.
//!
//! The search decides direction by itself from `rpm_e < down_n`; "upshift when
//! `rpm_e > up`" is the caller's trigger. The search can jump several gears (-5
//! and +4 seen on the live search); the one-gear limit is applied after it, by
//! [`limit_result`]. No valid candidate keeps the current gear.
//!
//! Open: what "could not hold the grade at the current throttle" computes (the
//! caller passes it as `holds`), and the meaning of the cruise trigger.

/// One search.
pub struct SearchIn<'a> {
    /// Absolute ratios of the gear set searched, index 0 is gear 1.
    pub ratios: &'a [f32],
    /// Current gear, 1-based within `ratios`.
    pub n: i32,
    /// Engine speed, and the clutch output side `rpm(w_c)`, rev/min.
    pub rpm_e: f32,
    pub rpm_c: f32,
    /// Vehicle speed (m/s) and its current acceleration `a_v`.
    pub v: f32,
    pub a_v: f32,
    /// Sine of the grade, uphill positive.
    pub sin_grade: f32,
    /// Look-ahead `T` of the speed prediction, seconds (the transmission value, 1.0 stock).
    pub shift_time: f32,
    pub kickdown: bool,
    /// Lowest candidate of a downshift or kickdown search: `G_acc` (GB-S3), 1 in reverse.
    pub lowest: i32,
    /// Speed-prediction threshold `c`, m/s (GB-S4): see [`predict_threshold`].
    pub predict_c: f32,
    /// Highest gear allowed (see [`highest_allowed`]).
    pub highest: i32,
}

/// Highest allowed gear after transmission wear: `n_max - floor(n_max * clamp(d_t - 0.2, 0, 1))`.
pub fn highest_allowed(n_max: i32, wear: f32) -> i32 {
    (n_max - (n_max as f32 * (wear - 0.2).clamp(0.0, 1.0)).trunc() as i32).max(1)
}

/// Speed ratio after the shift: `v' = |v + (0.75 a_g + 0.25 a_v) T|`, `z = v' / |v|`
/// when both speeds exceed `c`, else 1.
/// `c` of GB-S4: 0.1 m/s for the simple automatic and class heavy, 1.5 m/s for a real automatic of another class.
pub fn predict_threshold(simple: bool, heavy: bool) -> f32 {
    if simple || heavy { 0.1 } else { 1.5 }
}

pub fn speed_ratio(v: f32, a_v: f32, sin_grade: f32, t: f32, c: f32) -> f32 {
    let a_g = -9.81 * sin_grade - 0.04905;
    let after = (v + (0.75 * a_g + 0.25 * a_v) * t).abs();
    if after > c && v.abs() > c { after / v.abs() } else { 1.0 }
}

/// Searches the gear (GB-S). `window(j)` is the shift window `(down, up)` of gear `j` without the
/// engine-brake raise. `stop(j)` is the uphill stop S6, asked of each valid candidate of an
/// upshift search before it is scored: true ends the search there.
pub fn gear_search(i: &SearchIn, window: impl Fn(i32) -> (f32, f32), stop: impl Fn(i32) -> bool) -> i32 {
    let ratio = |j: i32| i.ratios.get(j as usize - 1).copied().unwrap_or(0.0);
    let upshift = !i.kickdown && !(i.rpm_e < window(i.n).0);
    let (lo, hi, aim) = if i.kickdown {
        (i.lowest, i.highest, 0.7)
    } else if !upshift {
        (i.lowest.min(i.n), i.n, 0.8)
    } else {
        (i.n, i.highest.max(i.n), 0.3)
    };
    let z = speed_ratio(i.v, i.a_v, i.sin_grade, i.shift_time, i.predict_c);
    let (mut best, mut best_d) = (i.n, f32::MAX);
    for j in lo..=hi {
        let rpm_j = ratio(j) / ratio(i.n) * i.rpm_c * z;
        let (down, up) = window(j);
        if (j == lo || rpm_j >= down) && (j == hi || rpm_j <= up) {
            if upshift && stop(j) {
                break;
            }
            let d = (rpm_j - (down + aim * (up - down))).abs();
            if d < best_d {
                (best, best_d) = (j, d);
            }
        }
    }
    best
}

/// The uphill stop of GB-S6 for candidate `j`: `ratio_jn` is `g_j / g_n`, `g_n` the current ratio,
/// `d` final drive, `r` radius (0.5 m for class heavy), `t` engine torque, `e_eff` the engine's
/// effective throttle, `m` mass with trailers. True when the candidate cannot hold the grade.
#[allow(clippy::too_many_arguments)]
pub fn uphill_stop(ratio_jn: f32, g_n: f32, d: f32, r: f32, t: f32, e_eff: f32, m: f32, sin_grade: f32) -> bool {
    ratio_jn * (d / r) * g_n.abs() * 0.5 * t * e_eff / m < 9.81 * sin_grade + 0.04905
}

/// The limit applied after the search: the standard transmission class with
/// `Q < 3` and no kickdown moves one gear at most. Other classes, `Q >= 3` or a
/// kickdown take the result as is.
pub fn limit_result(current: i32, found: i32, standard: bool, q: f32, kickdown: bool) -> i32 {
    if standard && q < 3.0 && !kickdown { found.clamp(current - 1, current + 1) } else { found }
}

/// Whether wheel slip blocks the search: above 1 m/s and the driven wheels
/// slipping by more than 10 % of road speed.
pub fn slip_blocks(v: f32, slip: f32) -> bool {
    v.abs() > 1.0 && slip.abs() > 0.1 * v.abs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivetrain_tsv::Table;
    use std::collections::HashMap;

    /// Ratios of the truck behind `fable-gbx-upgrade` (a different snapshot truck from the live truck; the reader's correction names gears 6 and 7 as 2.28 and 1.94).
    const UPGRADE_RATIOS: [f32; 13] = [12.29, 8.51, 6.05, 4.38, 3.2, 2.28, 1.94, 1.62, 1.38, 1.17, 1.0, 0.86, 0.73];

    /// Forward ratios of the live truck of the gear-search tables, from `ocv-dt-ratios.tsv` (columns f1 to f13; final drive 3.55, shift time 1.0).
    fn live_ratios() -> [f32; 13] {
        let t = Table::parse(include_str!("../tests/data/ocv-dt-ratios.tsv"));
        let mut out = [0.0; 13];
        for (i, o) in out.iter_mut().enumerate() {
            *o = t.rows[0][t.col(&format!("f{}", i + 1))];
        }
        out
    }

    /// Windows of the live truck per (gear, candidate, thr, grade, q, f115, f108).
    fn windows() -> HashMap<[i32; 7], (f32, f32)> {
        let t = Table::parse(include_str!("../tests/data/ocv-dt-shiftwin-reduced.tsv"));
        t.rows.iter().map(|r| ([r[0] as i32, r[1] as i32, (r[2] * 10.0) as i32, r[3] as i32, r[4] as i32, r[5] as i32, r[6] as i32], (r[7], r[8]))).collect()
    }

    fn run(r: &[f32], w: &HashMap<[i32; 7], (f32, f32)>, kick: bool) -> i32 {
        let (gear, rpm, v, acc, thr, grade, q, f108) = (r[0] as i32, r[1], r[2], r[3], r[4], r[5], r[6], r[8]);
        // Column q is the controller direction state (Correction 12-10 ocv-dt); windows are those of kickdown flag 0 (the flag is cleared before the candidate loop).
        let key = |j: i32| [gear, j, (thr * 10.0) as i32, grade as i32, q as i32, 0, f108 as i32];
        let reverse_style = q < 2.0;
        let sin_grade = (grade.to_radians()).sin();
        let live = live_ratios();
        // The game keeps the clutch side speed in rad/s: rpm -> rad/s -> rpm in f32 before the ratio quotient (g_j / g_n) * rpm * z.
        let rpm_c = (rpm / 9.549296) * 9.549296;
        let input = SearchIn { ratios: &live, n: gear, rpm_e: rpm, rpm_c, v, a_v: acc, sin_grade, shift_time: 1.0, kickdown: kick, lowest: 1, predict_c: predict_threshold(f108 != 0.0, true), highest: if reverse_style { 3 } else { 13 } };
        // The production uphill stop (GB-S6), the same predicate for every Q: the live truck is adaptive with a trailer, or not adaptive, so the search always ends there.
        gear_search(&input, |j| w.get(&key(j)).copied().unwrap_or((f32::NAN, f32::NAN)), |j| uphill_stop(live[j as usize - 1] / live[gear as usize - 1], live[gear as usize - 1], 3.55, 0.5, 2237.0, thr, 26_096.0, sin_grade))
    }

    // truck-physics-complete 4.7
    #[test]
    fn s4_7_gear_search_downshift_rows() {
        // truck-physics-complete TP9
        let (t, w) = (Table::parse(include_str!("../tests/data/ocv-dt-gearsearch.tsv")), windows());
        let (mut n, mut bad) = (0, Vec::new());
        for r in t.rows.iter().filter(|r| r[7] == 0.0) {
            let down_n = w[&[r[0] as i32, r[0] as i32, (r[4] * 10.0) as i32, r[5] as i32, r[6] as i32, 0, r[8] as i32]].0;
            if r[1] >= down_n {
                continue;
            }
            n += 1;
            if run(r, &w, false) != r[9] as i32 {
                bad.push(r.clone());
            }
        }
        assert!(n > 1000);
        assert!(bad.is_empty(), "{} of {n} downshift rows differ, first {:?}", bad.len(), bad.first());
    }

    #[test]
    fn s4_7_gear_search_direction_rule_and_no_candidate_keeps_gear() {
        let (t, w) = (Table::parse(include_str!("../tests/data/ocv-dt-gearsearch.tsv")), windows());
        let (mut up_rows, mut kept, mut bad) = (0, 0, Vec::new());
        for r in t.rows.iter().filter(|r| r[7] == 0.0) {
            let down_n = w[&[r[0] as i32, r[0] as i32, (r[4] * 10.0) as i32, r[5] as i32, r[6] as i32, 0, r[8] as i32]].0;
            if r[1] >= down_n {
                up_rows += 1;
                kept += (r[9] as i32 == r[0] as i32) as i32;
                if run(r, &w, false) != r[9] as i32 {
                    bad.push(r.clone());
                }
            }
        }
        assert!(up_rows > 1000 && kept > 0);
        if !bad.is_empty() {
            eprintln!("direction rows (row, got): {:?}", bad.iter().map(|r| (r.clone(), run(r, &w, false))).collect::<Vec<_>>());
        }
        assert!(bad.is_empty(), "{} of {up_rows} rows differ, first {:?}", bad.len(), bad.first());
    }

    #[test]
    fn s4_7_gear_search_kickdown_rows() {
        let (t, w) = (Table::parse(include_str!("../tests/data/ocv-dt-gearsearch.tsv")), windows());
        let rows: Vec<_> = t.rows.iter().filter(|r| r[7] == 1.0).collect();
        let bad_rows: Vec<_> = rows.iter().filter(|r| run(r, &w, true) != r[9] as i32).map(|r| (r.to_vec(), run(r, &w, true))).collect();
        let bad = bad_rows.len();
        if bad > 0 {
            eprintln!("kickdown rows (row, got): {:?}", &bad_rows[..bad.min(16)]);
        }
        assert!(bad == 0, "{bad} of {} kickdown rows differ", rows.len());
    }

    #[test]
    fn s4_7_gear_search_jump_limit() {
        // The search returns jumps up to -5 and +4; the one-gear limit comes after it.
        let (t, w) = (Table::parse(include_str!("../tests/data/ocv-dt-gearsearch.tsv")), windows());
        let jumps: Vec<i32> = t.rows.iter().filter(|r| r[7] == 0.0).map(|r| r[9] as i32 - r[0] as i32).collect();
        assert!(jumps.contains(&-5) && jumps.contains(&4));
        assert_eq!(limit_result(6, 1, true, 2.0, false), 5);
        assert_eq!(limit_result(6, 10, true, 2.0, false), 7);
        assert_eq!(limit_result(6, 10, true, 3.0, false), 10);
        assert_eq!(limit_result(6, 1, true, 2.0, true), 1);
        assert_eq!(limit_result(6, 1, false, 2.0, false), 1);
        let _ = w;
    }

    #[test]
    fn s4_7_wear_and_speed_prediction() {
        assert_eq!(highest_allowed(18, 0.0), 18);
        assert_eq!(highest_allowed(18, 0.2), 18);
        assert_eq!(highest_allowed(18, 0.5), 18 - 5);
        assert_eq!(speed_ratio(1.0, 0.0, 0.0, 1.0, 1.5), 1.0);
        assert!((speed_ratio(10.0, 0.0, 0.0, 1.0, 1.5) - (10.0 - 0.75 * 0.04905) / 10.0).abs() < 1e-6);
        assert!(slip_blocks(5.0, 0.6) && !slip_blocks(5.0, 0.4) && !slip_blocks(0.9, 5.0));
    }

    #[test]
    fn gb_s6_uphill_stop_oracle_rows() {
        // fable-gbx-upgrade: gear 6 on +3 degrees stays 6 at half pedal and reaches 7 at full pedal; flat 8 or 9.
        // Live truck: heavy class (r 0.5 m), trailer coupled, 26,096 kg, 13 gears, engine 2237 N m.
        use crate::drivetrain_window::{window, WindowIn, WindowSpec};
        let spec = WindowSpec { rpm_range_low_gear: (900.0, 1500.0), rpm_range_high_gear: (1100.0, 1500.0), rpm_range_power: (1500.0, 2000.0), rpm_limit: 2000.0 };
        let t = Table::parse(include_str!("../tests/data/fable-gbx-upgrade.tsv"));
        assert_eq!(t.rows.len(), 16);
        for r in &t.rows {
            // The case writes thr into the pedal, f and E_eff together; the `f` and `eff` columns are stale labels (Correction 12-10 ocv-dt).
            let (gear, rpm, v, f, eff, grade, q, want) = (r[0] as i32, r[3], r[5], r[7], r[7], r[10], r[11], r[33] as i32);
            let win = |j: i32| {
                let step = if j < 13 { UPGRADE_RATIOS[j as usize - 1] / UPGRADE_RATIOS[j as usize] } else { 0.0 };
                let prev = if j > 1 { UPGRADE_RATIOS[j as usize - 2] / UPGRADE_RATIOS[j as usize - 1] } else { 0.0 };
                window(&spec, &WindowIn { n: j, n_max: 13, q, f, grade_deg: grade, step: step.max(prev), load_accel: None })
            };
            let sin_grade = grade.to_radians().sin();
            let input = SearchIn { ratios: &UPGRADE_RATIOS, n: gear, rpm_e: rpm, rpm_c: rpm, v, a_v: 0.0, sin_grade, shift_time: 1.0, kickdown: false, lowest: 1, predict_c: predict_threshold(true, true), highest: 13 };
            let g_n = UPGRADE_RATIOS[gear as usize - 1];
            let got = gear_search(&input, win, |j| uphill_stop(UPGRADE_RATIOS[j as usize - 1] / g_n, g_n, 3.55, 0.5, 2237.0, eff, 26_096.0, sin_grade));
            assert_eq!(got, want, "{r:?}");
        }
    }

    #[test]
    fn gb_s4_prediction_threshold() {
        assert_eq!(predict_threshold(true, false), 0.1);
        assert_eq!(predict_threshold(false, true), 0.1);
        assert_eq!(predict_threshold(false, false), 1.5);
        // 1.0 m/s on +3 degrees: z is predicted at c = 0.1 and held at 1 at c = 1.5.
        let s = 3.0f32.to_radians().sin();
        assert!(speed_ratio(1.4, 0.0, s, 1.0, 0.1) < 0.9);
        assert_eq!(speed_ratio(1.4, 0.0, s, 1.0, 1.5), 1.0);
    }
}
