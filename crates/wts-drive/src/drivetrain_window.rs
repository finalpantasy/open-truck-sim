//! Automatic shifting: the shift window (truck-drivetrain 4.6).
//! Parity: truck-physics-complete 4.6.
//!
//! Settled rules only. Open: the origin of the two engine values `T_a`, `T_b`
//! and the mass helper of step 4 (the push is a function of `A`, the caller
//! supplies `A` when it has one), how the per-gear ratio step is built (the
//! caller passes the ratio to the next gear), the global flag of step 3, and
//! what makes the engine brake ask for downshifts.

/// Engine and gearbox numbers the window reads.
#[derive(Debug, Clone, Copy)]
pub struct WindowSpec {
    pub rpm_range_low_gear: (f32, f32),
    pub rpm_range_high_gear: (f32, f32),
    pub rpm_range_power: (f32, f32),
    pub rpm_limit: f32,
}

/// One window query.
#[derive(Debug, Clone, Copy)]
pub struct WindowIn {
    /// Forward gear (1-based) and forward gear count.
    pub n: i32,
    pub n_max: i32,
    /// Adaptive shift setting `Q`.
    pub q: f32,
    /// Controller throttle `f`.
    pub f: f32,
    /// Grade in degrees, uphill positive.
    pub grade_deg: f32,
    /// Ratio step to the next gear; 0 or less when there is none (top gear).
    pub step: f32,
    /// Predicted acceleration `A` for the load push (4.6 step 4), when it applies.
    pub load_accel: Option<f32>,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + t * (b - a)
}

/// The gear blend `k` of step 2.
/// truck-physics-complete 4.6.
pub fn gear_blend(n: i32, n_max: i32) -> f32 {
    if n_max > 1 { ((n - 1) as f32 / (n_max - 1) as f32).clamp(0.0, 1.0) } else { 0.0 }
}

/// Predicted acceleration of step 4 (`[code]`):
/// `A = D |g_n| 0.5 (T_a + k (T_b - T_a)) / (m r) - 0.04905 - v^2 / m`.
/// `None` when `T_a` or `T_b` is below 0 (the push is skipped).
/// truck-physics-complete 4.6.
pub fn load_accel(d_g: f32, k: f32, t_a: f32, t_b: f32, m: f32, r: f32, v: f32) -> Option<f32> {
    if t_a < 0.0 || t_b < 0.0 {
        return None;
    }
    Some(d_g * 0.5 * (t_a + k * (t_b - t_a)) / (m * r) - 0.04905 - v * v / m)
}

/// The window `(down, up)` in rev/min for forward gear `n` (4.6 steps 2 to 7).
/// Step 1 (engine brake window) is the caller's.
/// truck-physics-complete 4.6.
pub fn window(s: &WindowSpec, i: &WindowIn) -> (f32, f32) {
    let k = gear_blend(i.n, i.n_max);
    let mut down = lerp(s.rpm_range_low_gear.0, s.rpm_range_high_gear.0, k);
    let mut up = lerp(s.rpm_range_low_gear.1, s.rpm_range_high_gear.1, k);
    let (p_down, p_up) = s.rpm_range_power;
    if i.q > 0.0 {
        // Step 3.
        let a = (1.2 * i.f - 0.2).max(0.0);
        let c = a.powf(i.q).min(1.0 / (i.q / 2.0).max(1.0));
        up += c * (p_up - up);
        if s.rpm_limit > 4000.0 {
            down += 0.5 * c * (p_down - down);
        }
    } else if let Some(a) = i.load_accel {
        // Step 4 (standard class, Q <= 0): pushes only while A is under 0.5 m/s2.
        if a < 0.5 {
            let t = (1.0 - 2.0 * a).clamp(0.0, 1.0);
            up += 0.3 * t * (p_up - up);
            down += 0.2 * t * (p_down - down);
        }
    }
    // Step 5.
    let w_g = (0.125 * i.grade_deg).clamp(0.0, 1.0).powf(if i.q > 0.0 { i.q } else { 2.0 });
    down += w_g * (p_down - down);
    up += w_g * (p_up - up);
    // Steps 6 and 7 run only with a ratio step above 0 and a lower end above 0
    // (the top gear is neither widened nor scaled).
    if i.step > 0.0 && down > 0.0 {
        let want = i.step + 0.1;
        let have = up / down;
        if have < want {
            let widen = (want / have).sqrt();
            up *= widen;
            down /= widen;
        }
        if up >= s.rpm_limit {
            let scale = 0.99 * s.rpm_limit / up;
            up *= scale;
            down *= scale;
        }
    }
    (down, up)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivetrain_tsv::{Table, near};

    const SPEC: WindowSpec = WindowSpec { rpm_range_low_gear: (800.0, 1500.0), rpm_range_high_gear: (1100.0, 1500.0), rpm_range_power: (1500.0, 2000.0), rpm_limit: 2000.0 };

    fn input(r: &[f32], t: &Table) -> WindowIn {
        let c = |n: &str| r[t.col(n)];
        WindowIn { n: c("n") as i32, n_max: c("nmax") as i32, q: c("Q"), f: c("f"), grade_deg: c("grade"), step: c("step"), load_accel: None }
    }

    // truck-physics-complete 4.6
    #[test]
    fn s4_6_window_oracle_rows() {
        // truck-physics-complete TP9
        let t = Table::parse(include_str!("../tests/data/drivetrain-shiftwin.tsv"));
        assert_eq!(t.rows.len(), 384);
        for r in &t.rows {
            let (down, up) = window(&SPEC, &input(r, &t));
            let (d, u) = (r[t.col("down")], r[t.col("up")]);
            assert!(near(down, d, 1e-4) && near(up, u, 1e-4), "{r:?} gave ({down}, {up})");
        }
    }

    #[test]
    fn s4_6_step_guard_and_limit_scaling_need_a_positive_ratio_step() {
        // Top gear, no step: grade 8 power window (1500, 2000) is not scaled below the limit.
        let i = WindowIn { n: 18, n_max: 18, q: 0.0, f: 0.0, grade_deg: 8.0, step: 0.0, load_accel: None };
        assert_eq!(window(&SPEC, &i), (1500.0, 2000.0));
        let with_step = WindowIn { step: 1.17, ..i };
        let (d, u) = window(&SPEC, &with_step);
        assert!(near(d, 1485.0, 1e-5) && near(u, 1980.0, 1e-5));
    }

    #[test]
    fn s4_6_step4_load_push_terms() {
        // The table has no gear ratio column: solve D*|g_n| per gear from the loaded rest row, then
        // every other mass and speed of that gear must follow from the formula.
        let t = Table::parse(include_str!("../tests/data/drivetrain-shiftwin-load.tsv"));
        let (n_col, m_col, v_col, ta, tb) = (t.col("n"), t.col("mass"), t.col("v"), t.col("ta"), t.col("tb"));
        // truck-drivetrain GB-W1: the load push (4.6 step 4) applies only to class standard; the `cls` column is 0 for the other class.
        let mut solved: Vec<(i32, f32)> = Vec::new();
        for r in t.rows.iter().filter(|r| r[t.col("eb")] == 0.0 && r[t.col("cls")] != 0.0 && r[m_col] == 36287.0 && r[v_col] == 0.0 && r[ta] == 2508.0 && r[tb] == 2508.0 && r[t.col("Q")] == 0.0 && r[t.col("grade")] == 0.0) {
            let (base_up, up_target) = (1500.0f32, r[t.col("up")]);
            if up_target > base_up + 1.0 && up_target < 1999.0 {
                // up = base + 0.3 s (2000 - base), s = 1 - 2A, A = X 0.5 T / (m r) - 0.04905
                let s = (up_target - base_up) / (0.3 * (2000.0 - base_up));
                let a = (1.0 - s) / 2.0;
                solved.push((r[n_col] as i32, (a + 0.04905) * 36287.0 * 0.5 / (0.5 * 2508.0)));
            }
        }
        assert!(!solved.is_empty());
        let mut checked = 0;
        for r in &t.rows {
            let Some((_, x)) = solved.iter().find(|(n, _)| *n == r[n_col] as i32) else { continue };
            if r[t.col("eb")] != 0.0 || r[t.col("Q")] != 0.0 || r[t.col("grade")] != 0.0 || r[t.col("step")] != 0.0 {
                continue;
            }
            let n_max = r[t.col("nmax")] as i32;
            let k = gear_blend(r[n_col] as i32, n_max);
            let a = if r[t.col("cls")] != 0.0 { load_accel(*x, k, r[ta], r[tb], r[m_col], r[t.col("radius")], r[v_col]) } else { None };
            let w = window(&SPEC, &WindowIn { n: r[n_col] as i32, n_max, q: 0.0, f: r[t.col("f")], grade_deg: 0.0, step: 0.0, load_accel: a });
            assert!(near(w.0, r[t.col("down")], 2e-3) && near(w.1, r[t.col("up")], 2e-3), "{r:?} gave {w:?}");
            checked += 1;
        }
        assert!(checked > 20);
    }
}
