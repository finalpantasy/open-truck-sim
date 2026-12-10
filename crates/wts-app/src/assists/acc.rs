//! Adaptive cruise (spec 2.1, A1-A5).

/// A1: desired gap in metres. `g_acc` is the option value (20, 30, 40 m), `v_ms` the truck speed.
pub fn desired_gap(g_acc: f32, v_ms: f32) -> f32 {
    (g_acc * (v_ms.abs() / 30.0 + 0.25)).max(4.0)
}

/// A2/A3: whether the vehicle ahead counts: raw gap above 0 and under 100 m, lead speed (m/s) not negative,
/// and `3.6 * v_lead` below the set speed (km/h).
pub fn lead_counts(gap_m: f32, v_lead_ms: f32, set_kmh: f32) -> bool {
    gap_m > 0.0 && gap_m < 100.0 && v_lead_ms >= 0.0 && 3.6 * v_lead_ms < set_kmh
}

/// A3: target speed in km/h. `v`, `v_lead` m/s; `gap`, `g` metres; `mass_kg` the summed chassis mass
/// (kg is [inferred]); `set_kmh` the set speed. No lead: pass `lead = None` to get the set speed.
pub fn target_speed_kmh(mass_kg: f32, v: f32, lead: Option<(f32, f32)>, g: f32, set_kmh: f32) -> f32 {
    let Some((v_lead, gap)) = lead else { return set_kmh };
    if !lead_counts(gap, v_lead, set_kmh) {
        return set_kmh;
    }
    let k = 132840.0 / mass_kg;
    if v - v_lead > k {
        return 0.0;
    }
    let e = gap - g;
    let t = 3.6 * v_lead + (e.abs() * std::f32::consts::LN_10 / k).exp().min(10.0) * e;
    if t < 0.0 { set_kmh } else { t.min(set_kmh) }
}

/// A5: the key cycle of `g_acc` (metres): 0 -> 40 -> 30 -> 20 -> 0.
pub fn cycle(g_acc: u8) -> u8 {
    match g_acc {
        0 => 40,
        40 => 30,
        30 => 20,
        _ => 0,
    }
}

/// A4: automatic service level when the gap `d` is under half the desired gap, else 0.
pub fn auto_brake(gap_m: f32, g_acc: f32, v_ms: f32) -> f32 {
    let half = 0.5 * desired_gap(g_acc, v_ms);
    if gap_m < half { (1.0 - gap_m / half).clamp(0.0, 1.0) } else { 0.0 }
}

/// A4: merge with the cruise level: the larger one when the lead is closer than half the gap
/// ("larger" is `[inferred]` in the spec).
pub fn merge_brake(cruise_level: f32, gap_m: f32, g_acc: f32, v_ms: f32) -> f32 {
    let a = auto_brake(gap_m, g_acc, v_ms);
    if a > 0.0 { a.max(cruise_level) } else { cruise_level }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a1_gap_examples() {
        for g in [20.0, 30.0, 40.0] {
            assert!((desired_gap(g, 22.5) - g).abs() < 1e-4);
        }
        assert_eq!(desired_gap(20.0, 0.0), 5.0);
        assert_eq!(desired_gap(30.0, 0.0), 7.5);
        assert_eq!(desired_gap(40.0, 0.0), 10.0);
        assert_eq!(desired_gap(10.0, 0.0), 4.0, "4 m floor");
    }

    #[test]
    fn a2_lead_counts() {
        assert!(lead_counts(10.0, 10.0, 80.0));
        assert!(!lead_counts(0.0, 10.0, 80.0));
        assert!(!lead_counts(100.0, 10.0, 80.0));
        assert!(!lead_counts(50.0, -0.1, 80.0));
        assert!(!lead_counts(50.0, 80.0 / 3.6, 80.0));
    }

    #[test]
    fn a3_target_speed() {
        // M = 13284 -> k = 10. v 20, lead 15, gap 30, G 30: e = 0 -> target 54 km/h.
        assert!((target_speed_kmh(13284.0, 20.0, Some((15.0, 30.0)), 30.0, 90.0) - 54.0).abs() < 1e-3);
        // e = 1: 54 + min(10, exp(ln10/10)) * 1 = 54 + 1.2589
        assert!((target_speed_kmh(13284.0, 20.0, Some((15.0, 31.0)), 30.0, 90.0) - 55.2589).abs() < 1e-3);
        // closing speed over k: 0
        assert_eq!(target_speed_kmh(13284.0, 30.0, Some((15.0, 31.0)), 30.0, 90.0), 0.0);
        // negative: no limit -> set; above set -> cut to set; no lead -> set
        assert_eq!(target_speed_kmh(13284.0, 8.0, Some((0.5, 5.0)), 30.0, 90.0), 90.0);
        assert_eq!(target_speed_kmh(13284.0, 20.0, Some((20.0, 90.0)), 30.0, 90.0), 90.0);
        assert_eq!(target_speed_kmh(13284.0, 20.0, None, 30.0, 90.0), 90.0);
    }

    #[test]
    fn a5_cycle_order() {
        assert_eq!([cycle(0), cycle(40), cycle(30), cycle(20)], [40, 30, 20, 0]);
    }

    #[test]
    fn a4_brake_under_half_gap() {
        // G = 20 at 22.5 m/s: half = 10.
        assert_eq!(auto_brake(10.0, 20.0, 22.5), 0.0);
        assert!((auto_brake(5.0, 20.0, 22.5) - 0.5).abs() < 1e-5);
        assert_eq!(auto_brake(0.0, 20.0, 22.5), 1.0);
        assert!((merge_brake(0.7, 5.0, 20.0, 22.5) - 0.7).abs() < 1e-6);
        assert!((merge_brake(0.2, 5.0, 20.0, 22.5) - 0.5).abs() < 1e-5);
        assert_eq!(merge_brake(0.2, 50.0, 20.0, 22.5), 0.2);
    }
}
