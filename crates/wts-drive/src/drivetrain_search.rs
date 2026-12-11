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
    /// The speed-limiter upshift flag of GB-D2: while set, a low engine speed is never a downshift (GB-S2).
    pub limiter_flag: bool,
    /// Lowest candidate of a downshift or kickdown search: `G_acc` (GB-S3), 1 in reverse.
    pub lowest: i32,
    /// Speed-prediction threshold `c`, m/s (GB-S4): see [`predict_threshold`].
    pub predict_c: f32,
    /// Highest gear allowed (see [`highest_allowed`]).
    pub highest: i32,
}

/// Highest allowed gear after transmission wear: `n_max - floor(n_max * clamp(d_t - 0.2, 0, 1))`.
/// truck-physics-complete 4.7.
pub fn highest_allowed(n_max: i32, wear: f32) -> i32 {
    (n_max - (n_max as f32 * (wear - 0.2).clamp(0.0, 1.0)).trunc() as i32).max(1)
}

/// Speed ratio after the shift: `v' = |v + (0.75 a_g + 0.25 a_v) T|`, `z = v' / |v|`
/// when both speeds exceed `c`, else 1.
/// `c` of GB-S4: 0.1 m/s for the simple automatic and class heavy, 1.5 m/s for a real automatic of another class.
pub fn predict_threshold(simple: bool, heavy: bool) -> f32 {
    if simple || heavy { 0.1 } else { 1.5 }
}

/// truck-physics-complete 4.7.
pub fn speed_ratio(v: f32, a_v: f32, sin_grade: f32, t: f32, c: f32) -> f32 {
    let a_g = -9.81 * sin_grade - 0.04905;
    let after = (v + (0.75 * a_g + 0.25 * a_v) * t).abs();
    if after > c && v.abs() > c { after / v.abs() } else { 1.0 }
}

/// Searches the gear (GB-S). `window(j)` is the shift window `(down, up)` of gear `j` without the
/// engine-brake raise. `stop(j)` is the uphill stop S6, asked of each valid candidate of an
/// upshift search before it is scored: true ends the search there.
/// truck-physics-complete 4.7.
pub fn gear_search(i: &SearchIn, window: impl Fn(i32) -> (f32, f32), stop: impl Fn(i32) -> bool) -> i32 {
    let ratio = |j: i32| i.ratios.get(j as usize - 1).copied().unwrap_or(0.0);
    let upshift = !i.kickdown && (i.limiter_flag || !(i.rpm_e < window(i.n).0));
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
/// truck-physics-complete 4.7.
#[allow(clippy::too_many_arguments)]
pub fn uphill_stop(ratio_jn: f32, g_n: f32, d: f32, r: f32, t: f32, e_eff: f32, m: f32, sin_grade: f32) -> bool {
    ratio_jn * (d / r) * g_n.abs() * 0.5 * t * e_eff / m < 9.81 * sin_grade + 0.04905
}

/// The limit applied after the search: the standard transmission class with
/// `Q < 3` and no kickdown moves one gear at most. Other classes, `Q >= 3` or a
/// kickdown take the result as is.
/// truck-physics-complete 4.7.
pub fn limit_result(current: i32, found: i32, standard: bool, q: f32, kickdown: bool) -> i32 {
    if standard && q < 3.0 && !kickdown { found.clamp(current - 1, current + 1) } else { found }
}

/// Whether wheel slip blocks the search: above 1 m/s and the driven wheels
/// slipping by more than 10 % of road speed.
pub fn slip_blocks(v: f32, slip: f32) -> bool {
    v.abs() > 1.0 && slip.abs() > 0.1 * v.abs()
}

// ---- GB-S7 highest allowed gear -----------------------------------------------------------------------------

/// GB-S7: `max(1, n_max - trunc(n_max * clamp(w - 0.2, 0, 1)))`, `w` the clamped sum of the transmission's two wear values.
pub fn highest_forward(n_max: i32, wear_sum: f32) -> i32 {
    highest_allowed(n_max, wear_sum.clamp(0.0, 1.0))
}

/// GB-S7 reverse: the same with 0.1 in place of 0.2.
pub fn highest_reverse(n_max: i32, wear_sum: f32) -> i32 {
    (n_max - (n_max as f32 * (wear_sum.clamp(0.0, 1.0) - 0.1).clamp(0.0, 1.0)).trunc() as i32).max(1)
}

// ---- GB-D decision --------------------------------------------------------------------------------------------

/// GB-D2: the speed-limiter upshift flag: limiter in use, `n < hi` and `|v| * 3.6 >= limit - 1` (km/h).
pub fn limiter_upshift(limiter_on: bool, n: i32, hi: i32, v: f32, limit_kmh: f32) -> bool {
    limiter_on && n < hi && v.abs() * 3.6 >= limit_kmh - 1.0
}

/// GB-D3 "can accelerate": `(D / r) |g_n| 0.5 T f / M - 0.04905 > 9.81 sin(grade)`; no drag term, no torque curve.
#[allow(clippy::too_many_arguments)]
pub fn can_accelerate(d: f32, r: f32, g_n: f32, torque: f32, f: f32, m: f32, sin_grade: f32) -> bool {
    (d / r) * g_n.abs() * 0.5 * torque * f / m - 0.04905 > 9.81 * sin_grade
}

/// Inputs of the search trigger (GB-D4).
#[derive(Debug, Clone, Copy)]
pub struct TriggerIn {
    pub kickdown: bool,
    pub limiter_flag: bool,
    pub converter: bool,
    pub adaptive: bool,
    /// Lockout timer `L` below 0.
    pub expired: bool,
    pub n: i32,
    pub hi: i32,
    pub f: f32,
    pub rpm_e: f32,
    /// Window of gear `n`: `down`, and `up'` with the engine-brake raise (GB-D1).
    pub down: f32,
    pub up_raised: f32,
    pub can_accelerate: bool,
    pub standard: bool,
    pub engine_brake: f32,
    /// Acceleration along the direction of the gear.
    pub accel_along: f32,
}

/// GB-D4: a search is asked for when one of the listed triggers holds; nothing else starts one.
pub fn search_trigger(i: &TriggerIn) -> bool {
    i.kickdown
        || i.limiter_flag
        || (i.converter && i.adaptive && i.expired && i.n != i.hi && i.f < 0.4)
        || (i.rpm_e > i.up_raised && (i.can_accelerate || i.standard))
        || (i.rpm_e < i.down && i.n.abs() >= 2 && (i.engine_brake > 0.0 || i.accel_along < 0.0 || (i.standard && i.expired)))
}

/// GB-D5 to D7: the target after a search result. `None` means the upshift was dropped (nothing changes, `L` is not
/// restarted); `Some((target, restart_lockout))` accepts it, with `L = 1.5` on every acceptance, also when it equals `n`.
#[allow(clippy::too_many_arguments)]
pub fn accept_result(n: i32, found: i32, standard: bool, q: f32, kickdown: bool, expired: bool, rpm_over_up: bool, f: f32) -> Option<(i32, f32)> {
    if standard && q < 3.0 && !kickdown {
        let t = found.clamp(n - 1, n + 1);
        if t > n && !expired && !(rpm_over_up && f > 0.4) {
            return None;
        }
        return Some((t, 1.5));
    }
    Some((found, 1.5))
}

/// The search modes of GB-S2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Kickdown,
    Down,
    Up,
}

/// GB-S2: the mode and its aim point (0.7, 0.8, 0.3): kickdown first, else `rpm_e < down_n` without the limiter flag is a downshift.
/// truck-physics-complete 4.7.
pub fn search_mode(kickdown: bool, rpm_e: f32, down_n: f32, limiter_flag: bool) -> (Mode, f32) {
    if kickdown {
        (Mode::Kickdown, 0.7)
    } else if rpm_e < down_n && !limiter_flag {
        (Mode::Down, 0.8)
    } else {
        (Mode::Up, 0.3)
    }
}

// ---- 4.9.1 and GB-G starting gear --------------------------------------------------------------------------------

/// Threshold `thr` of the acceleration gear (4.9.1): 3.0 m/s^2 with a trailer, 5.0 without; `standard` class with
/// `Q > 0` and cruise control off scales it by 1.2 (`Q` below 2.5) or 0.8 (2.5 and above).
/// truck-physics-complete 4.9.1.
pub fn acc_threshold(trailer: bool, standard: bool, q: f32, cruise: bool) -> f32 {
    let base = if trailer { 3.0 } else { 5.0 };
    if standard && q > 0.0 && !cruise { base * if q < 2.5 { 1.2 } else { 0.8 } } else { base }
}

/// `A_j` of 4.9.1: `D * 0.5 * T_max * g_j / (r * M) - c_roll - 9.81 sin(grade)`; `c_roll` 0.04905 except the standard class (0),
/// the grade term only when the grade is above 0 (`sin_grade` is then positive).
/// truck-physics-complete 4.9.1.
#[allow(clippy::too_many_arguments)]
pub fn acc_gear_accel(d: f32, t_max: f32, g_j: f32, r: f32, m: f32, standard: bool, sin_grade: f32) -> f32 {
    let c_roll = if standard { 0.0 } else { 0.04905 };
    d * 0.5 * t_max * g_j / (r * m) - c_roll - 9.81 * sin_grade.max(0.0)
}

/// `G_acc` (4.9.1, GB-G2): walk gears 1, 2, ... below `hi`; the last gear whose `A` exceeded `thr` with every lower
/// gear also above it; at least 1.
/// truck-physics-complete 4.9.1.
pub fn g_acc(hi: i32, thr: f32, accel: impl Fn(i32) -> f32) -> i32 {
    let mut g = 1;
    for j in 1..hi {
        if accel(j) > thr {
            g = j;
        } else {
            break;
        }
    }
    g
}

/// Reverse candidates (shaft turning with the requested reverse direction) are searched with the caller's reverse ratios and windows;
/// which window a reverse gear uses is unread (reader question RQ-TPB5-1).
/// `G_rpm` (4.9.1, GB-G3): `shaft_rpm` signed (`w_ds * 9.5493`); `dir` +1 for drive, -1 for reverse. Neutral (0) when the
/// shaft turns against the requested direction. Candidates 1 up to `hi` (gear numbers positive, `ratio(j)` the absolute
/// ratio); stops at the first gear under 150 rev/min; score `|rpm_j - sqrt(down_j up_j)|`, the lowest wins, ties keep the lower.
/// truck-physics-complete 4.9.1.
pub fn g_rpm(hi: i32, dir: i32, shaft_rpm: f32, ratio: impl Fn(i32) -> f32, window: impl Fn(i32) -> (f32, f32)) -> i32 {
    if (dir > 0 && shaft_rpm < 0.0) || (dir < 0 && shaft_rpm > 0.0) {
        return 0;
    }
    let mut best = 1;
    let mut best_d = f32::MAX;
    for j in 1..=hi {
        let rpm_j = ratio(j).abs() * shaft_rpm.abs();
        if rpm_j < 150.0 {
            break;
        }
        let (down, up) = window(j);
        let d = (rpm_j - (down * up).sqrt()).abs();
        if d < best_d {
            (best, best_d) = (j, d);
        }
    }
    best
}

/// GB-G1: the start gear, the signed `max(G_rpm, G_acc)` with `G_acc >= 1`, so a reverse `G_rpm` never wins (no negation for reverse).
/// truck-physics-complete reader round 2026-12-11 RQ-TPB5-1.
pub fn start_gear(g_rpm: i32, g_acc: i32) -> i32 {
    g_rpm.max(g_acc)
}

/// The smart sequential's match walk (4.9.4): gears from first; a gear giving under 150 rev/min returns neutral; the
/// first gear whose rpm after the shift is below `down_j + c (up_j - down_j)` is returned (minus one for up).
/// truck-physics-complete 4.9.4.
pub fn seq_match(top: i32, shaft_rpm: f32, c: f32, up: bool, ratio: impl Fn(i32) -> f32, window: impl Fn(i32) -> (f32, f32)) -> i32 {
    for j in 1..=top {
        let rpm_j = ratio(j).abs() * shaft_rpm.abs();
        if rpm_j < 150.0 {
            return 0;
        }
        let (down, upper) = window(j);
        if rpm_j < down + c * (upper - down) {
            return if up { j - 1 } else { j };
        }
    }
    top
}

/// GB-W3: the ratio step `s_n` of gear `n`: the larger of the steps to the next and to the previous gear (each the
/// ratio above 1; 0 when that neighbor is neutral or does not exist). `ratios[0]` is gear 1; neutral (`n` 0) has no guard (W4).
pub fn ratio_step(ratios: &[f32], n: i32) -> f32 {
    if n < 1 || n as usize > ratios.len() {
        return 0.0;
    }
    let g = ratios[n as usize - 1].abs();
    let next = ratios.get(n as usize).map_or(0.0, |&x| if x != 0.0 { (g / x.abs()).max(x.abs() / g) } else { 0.0 });
    let prev = if n >= 2 { let x = ratios[n as usize - 2].abs(); if x != 0.0 { (g / x).max(x / g) } else { 0.0 } } else { 0.0 };
    next.max(prev)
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
        let input = SearchIn { ratios: &live, n: gear, rpm_e: rpm, rpm_c, v, a_v: acc, sin_grade, shift_time: 1.0, kickdown: kick, limiter_flag: false, lowest: 1, predict_c: predict_threshold(f108 != 0.0, true), highest: if reverse_style { 3 } else { 13 } };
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
            let input = SearchIn { ratios: &UPGRADE_RATIOS, n: gear, rpm_e: rpm, rpm_c: rpm, v, a_v: 0.0, sin_grade, shift_time: 1.0, kickdown: false, limiter_flag: false, lowest: 1, predict_c: predict_threshold(true, true), highest: 13 };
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

#[cfg(test)]
mod batch5_tests {
    use super::*;

    const FWD: [f32; 13] = [12.29, 8.51, 6.05, 4.38, 3.2, 2.29, 1.95, 1.62, 1.38, 1.17, 1.0, 0.86, 0.73];

    // truck-drivetrain GB-S7
    #[test]
    fn gb_s7_highest_gear() {
        assert_eq!(highest_forward(13, 0.2), 13);
        assert_eq!(highest_forward(13, 0.5), 13 - (13.0f32 * 0.3).trunc() as i32);
        assert_eq!(highest_forward(13, 5.0), 13 - (13.0f32 * 0.8).trunc() as i32);
        assert_eq!(highest_reverse(3, 0.1), 3);
        assert_eq!(highest_reverse(3, 1.0), 1);
    }

    // truck-drivetrain GB-D2, D3, D4
    #[test]
    fn gb_d_trigger() {
        assert!(limiter_upshift(true, 5, 13, 104.0 / 3.6, 104.607));
        assert!(!limiter_upshift(true, 13, 13, 30.0, 104.607));
        assert!(!limiter_upshift(false, 5, 13, 30.0, 104.607));
        assert!(!can_accelerate(3.55, 0.5, 2.29, 2237.0, 0.0, 26096.0, 0.0), "f = 0 cannot accelerate on the flat");
        assert!(can_accelerate(3.55, 0.5, 2.29, 2237.0, 1.0, 26096.0, 0.0));
        let base = TriggerIn {
            kickdown: false, limiter_flag: false, converter: false, adaptive: false, expired: false, n: 6, hi: 13, f: 0.5, rpm_e: 1200.0, down: 983.0,
            up_raised: 1500.0, can_accelerate: true, standard: false, engine_brake: 0.0, accel_along: 0.5,
        };
        assert!(!search_trigger(&base));
        assert!(search_trigger(&TriggerIn { kickdown: true, ..base }));
        assert!(search_trigger(&TriggerIn { rpm_e: 1600.0, ..base }));
        assert!(!search_trigger(&TriggerIn { rpm_e: 1600.0, can_accelerate: false, ..base }), "not standard, cannot accelerate: no upshift");
        assert!(search_trigger(&TriggerIn { rpm_e: 1600.0, can_accelerate: false, standard: true, ..base }));
        assert!(!search_trigger(&TriggerIn { rpm_e: 900.0, ..base }));
        assert!(search_trigger(&TriggerIn { rpm_e: 900.0, accel_along: -0.1, ..base }));
        assert!(search_trigger(&TriggerIn { rpm_e: 900.0, engine_brake: 0.3, ..base }));
        assert!(search_trigger(&TriggerIn { rpm_e: 900.0, standard: true, expired: true, ..base }));
        assert!(!search_trigger(&TriggerIn { rpm_e: 900.0, n: 1, engine_brake: 1.0, ..base }), "gear 1 never downshifts");
        assert!(search_trigger(&TriggerIn { converter: true, adaptive: true, expired: true, f: 0.3, ..base }));
    }

    // truck-drivetrain GB-D5 to D7
    #[test]
    fn gb_d_accept() {
        assert_eq!(accept_result(6, 9, false, 0.0, false, false, false, 0.0), Some((9, 1.5)), "heavy class skips gears");
        assert_eq!(accept_result(6, 9, true, 0.0, false, true, true, 0.0), Some((7, 1.5)), "standard is clamped to one gear");
        assert_eq!(accept_result(6, 9, true, 3.0, false, true, true, 0.0), Some((9, 1.5)));
        assert_eq!(accept_result(6, 9, true, 0.0, true, false, false, 0.0), Some((9, 1.5)), "kickdown");
        assert_eq!(accept_result(6, 7, true, 0.0, false, false, false, 1.0), None, "upshift during the lockout");
        assert_eq!(accept_result(6, 7, true, 0.0, false, false, true, 0.5), Some((7, 1.5)));
        assert_eq!(accept_result(6, 6, true, 0.0, false, false, false, 0.0), Some((6, 1.5)), "same gear restarts the lockout");
        assert_eq!(search_mode(true, 900.0, 1000.0, false), (Mode::Kickdown, 0.7));
        assert_eq!(search_mode(false, 900.0, 1000.0, false), (Mode::Down, 0.8));
        assert_eq!(search_mode(false, 900.0, 1000.0, true), (Mode::Up, 0.3));
    }

    // truck-physics-complete 4.9.1
    #[test]
    fn s4_9_1_start_gear() {
        assert_eq!(acc_threshold(true, false, 0.0, false), 3.0);
        assert_eq!(acc_threshold(false, false, 3.0, false), 5.0);
        assert!((acc_threshold(true, true, 1.0, false) - 3.6).abs() < 1e-6);
        assert!((acc_threshold(true, true, 3.0, false) - 2.4).abs() < 1e-6);
        assert_eq!(acc_threshold(true, true, 3.0, true), 3.0, "cruise control off the scale");
        // Spec worked example: W900-like numbers give the monotone walk; here the walk stops at the first failing gear.
        assert_eq!(g_acc(13, 3.0, |j| 10.0 - j as f32 * 2.0), 3);
        assert_eq!(g_acc(13, 3.0, |_| 0.0), 1, "at least 1");
        assert_eq!(g_acc(4, 0.0, |_| 5.0), 3, "the walk stops one below the top gear");
        // A_j has no rolling term for the standard class and a grade term only uphill.
        assert!(acc_gear_accel(3.55, 2237.0, 12.29, 0.5, 32000.0, true, 0.0) > acc_gear_accel(3.55, 2237.0, 12.29, 0.5, 32000.0, false, 0.0));
        assert!(acc_gear_accel(3.55, 2237.0, 12.29, 0.5, 32000.0, false, -0.1) == acc_gear_accel(3.55, 2237.0, 12.29, 0.5, 32000.0, false, 0.0));
        // G_rpm: against the direction -> neutral; slow shaft keeps the best so far.
        let ratio = |j: i32| FWD[j as usize - 1];
        let win = |_j: i32| (1000.0, 1500.0);
        assert_eq!(g_rpm(13, 1, -100.0, ratio, win), 0);
        assert_eq!(g_rpm(13, -1, 100.0, ratio, win), 0);
        assert_eq!(g_rpm(13, 1, 0.0, ratio, win), 1);
        assert_eq!(start_gear(-3, 1), 1, "a reverse window gear never beats G_acc");
        assert_eq!(start_gear(0, 1), 1);
    }

    // truck-drivetrain GB-W3, W4
    #[test]
    fn gb_w_ratio_step() {
        assert_eq!(ratio_step(&FWD, 0), 0.0);
        assert_eq!(ratio_step(&FWD, 14), 0.0);
        assert!((ratio_step(&FWD, 1) - 12.29 / 8.51).abs() < 1e-5);
        assert!((ratio_step(&FWD, 13) - 0.86 / 0.73).abs() < 1e-5);
        assert!((ratio_step(&FWD, 2) - (12.29f32 / 8.51).max(8.51 / 6.05)).abs() < 1e-5, "the larger of the two neighbors");
    }

    // truck-physics-complete 4.9.4
    #[test]
    fn s4_9_4_seq_match() {
        let ratio = |j: i32| FWD[j as usize - 1];
        let win = |_j: i32| (1000.0, 2000.0);
        assert_eq!(seq_match(13, 10.0, 0.3, false, ratio, win), 0, "under 150 rev/min returns neutral");
        // 12.29 * 120 = 1475 is not below 1300; gear 2: 1021 is.
        assert_eq!(seq_match(13, 120.0, 0.3, false, ratio, win), 2);
        assert_eq!(seq_match(13, 120.0, 0.3, true, ratio, win), 1, "up returns the gear minus one");
    }
}
