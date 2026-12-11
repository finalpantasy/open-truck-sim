//! Whole-truck checks of truck-physics-complete rules the unit modules cannot reach: the frame loop (2.1, 2.3) and
//! steering (7.1 to 7.6), run on the synthetic truck of `truck::tests`.

use super::*;

fn fresh(tuning: Tuning) -> Truck {
    Truck::new(sample_spec(), tuning, [2000.0, 0.02, 2500.0], [0.0, -1.0])
}

fn rolling(tuning: Tuning, kmh: f32) -> Truck {
    let mut t = fresh(tuning);
    let fwd = t.rot * Vec3::new(0.0, 0.0, -1.0);
    t.linvel = fwd * (kmh / 3.6);
    t
}

fn one_tick(t: &mut Truck, c: Controls) -> TruckState {
    t.tick(c, &flat_view())
}

// truck-physics-complete 2.1, 2.3
#[test]
fn s2_1_frame_clock_is_60_hz_capped_at_seven_steps_with_carry_and_three_substeps() {
    assert_eq!(TICK_HZ, 60);
    assert_eq!(SUBSTEPS, 3);
    let mut c = FrameClock::default();
    assert_eq!(c.steps(16_666), 1);
    assert_eq!(c.steps(1_000_000), MAX_STEPS_PER_FRAME);
    // The accumulator may end below zero: the next short frame owes the overrun and runs no step.
    assert_eq!(c.steps(1), 0);
}

// truck-physics-complete 7.1, 7.2, 7.3
#[test]
fn s7_1_relative_steering_rate_follows_speed_with_light_factor_one_and_dead_zone() {
    let mut tu = Tuning { autocenter: false, ..Tuning::default() };
    tu.steer_sensitivity = 0.5;
    // At rest: m = m0 = 1.0 (sample sensitivity [1.0, 0.4, 0.2, 10.0]); a truck is above 4000 kg so M_l = 1.
    let mut t = fresh(tu.clone());
    one_tick(&mut t, Controls { steer: 1.0, ..Controls::default() });
    let per_tick = 1.0 * 0.5 / 60.0;
    assert!((t.steering() - per_tick).abs() < 1e-5, "steer {}", t.steering());
    // Holds its value when the input is released (self-centering off).
    let held = t.steering();
    one_tick(&mut t, Controls::default());
    assert_eq!(t.steering(), held);
    // |u| < 0.01 counts as zero.
    let mut t = fresh(tu.clone());
    one_tick(&mut t, Controls { steer: 0.009, ..Controls::default() });
    assert_eq!(t.steering(), 0.0);
    // Half input gives half the rate.
    let mut t = fresh(tu.clone());
    one_tick(&mut t, Controls { steer: 0.5, ..Controls::default() });
    assert!((t.steering() - per_tick * 0.5).abs() < 1e-5);
    // At 100 km/h: m = 1.0 + 1 * (0.4 - 1.0) = 0.4 (linear in speed, the sample table's m100).
    let mut t = rolling(tu.clone(), 100.0);
    one_tick(&mut t, Controls { steer: 1.0, ..Controls::default() });
    let want = 0.4 * 0.5 / 60.0;
    assert!((t.steering() - want).abs() < want * 0.03, "steer {} want {}", t.steering(), want);
    // Past 100 km/h the line continues until the floor: 200 km/h gives 1.0 - 2 * 0.6 = -0.2, clamped to m_min 0.2.
    let mut t = rolling(tu, 200.0);
    one_tick(&mut t, Controls { steer: 1.0, ..Controls::default() });
    let want = 0.2 * 0.5 / 60.0;
    assert!((t.steering() - want).abs() < want * 0.03, "steer {} want {}", t.steering(), want);
}

// truck-physics-complete 7.4
#[test]
fn s7_4_absolute_steering_moves_toward_the_axis_at_the_rate_and_ignores_centering() {
    let tu = Tuning { wheel_rate: 0.6, autocenter: true, ..Tuning::default() };
    let mut t = rolling(tu, 100.0);
    t.set_steering_mode(SteeringMode::Absolute);
    one_tick(&mut t, Controls { steer: 1.0, ..Controls::default() });
    assert!((t.steering() - 0.6 / 60.0).abs() < 1e-5, "steer {}", t.steering());
    // Axis beyond 1 is clamped; with an unlimited rate the value jumps to the target.
    let mut t = fresh(Tuning::default());
    t.set_steering_mode(SteeringMode::Absolute);
    one_tick(&mut t, Controls { steer: 3.0, ..Controls::default() });
    assert_eq!(t.steering(), 1.0);
    // No centering: with the axis released the value goes straight to 0.
    one_tick(&mut t, Controls { steer: 0.0, ..Controls::default() });
    assert_eq!(t.steering(), 0.0);
}

// truck-physics-complete 7, 7.5
#[test]
fn s7_5_self_centering_is_zero_at_rest_and_capped_by_the_ratio_coefficient_at_speed() {
    let tu = Tuning { autocenter: true, steer_sensitivity: 0.4, ..Tuning::default() };
    let mut t = fresh(tu.clone());
    t.steer = 0.5;
    one_tick(&mut t, Controls::default());
    assert!((t.steering() - 0.5).abs() < 1e-6, "no centering at rest: {}", t.steering());
    // 100 km/h straight, s = 0.5: e_s = 0.5, K_s = 4 * 1 * 2 * 0.5 = 4, capped to steering_ratio_coef 0.95;
    // r_c = m * S = 0.4 * 0.4; three sub-steps of h = 1/180.
    let mut t = rolling(tu.clone(), 100.0);
    t.steer = 0.5;
    one_tick(&mut t, Controls::default());
    let drop = 3.0 / 180.0 * 0.95 * 0.16;
    assert!(((0.5 - t.steering()) - drop).abs() < drop * 0.08, "moved {} want {}", 0.5 - t.steering(), drop);
    // Full input beats centering: the value still moves toward the key.
    let mut t = rolling(tu, 100.0);
    t.steer = 0.5;
    one_tick(&mut t, Controls { steer: 1.0, ..Controls::default() });
    assert!(t.steering() > 0.5, "steer {}", t.steering());
}

// truck-physics-complete 7.6, 7.7
#[test]
fn s7_6_angles_follow_the_value_only_not_speed_and_rear_axles_stay_straight() {
    let angles = |kmh: f32| {
        let mut t = rolling(Tuning::default(), kmh);
        t.set_steering_mode(SteeringMode::Absolute);
        let s = one_tick(&mut t, Controls { steer: 1.0, ..Controls::default() });
        (s.steer_angle, t.wheels[0].angle, t.wheels[1].angle, t.wheels[2].angle, t.wheels[5].angle)
    };
    let (slow, fast) = (angles(0.0), angles(60.0));
    // N_deg = 40: the centerline angle is 39.999 degrees at full lock, at any speed.
    assert!((slow.0.to_degrees() - 39.999).abs() < 1e-3 && (fast.0.to_degrees() - 39.999).abs() < 1e-3);
    // Wheel angles at full lock agree between speeds to the table's precision.
    assert!((slow.1 - fast.1).abs() < 1e-3 && (slow.2 - fast.2).abs() < 1e-3);
    // Left wheel is the outer one in a right turn: smaller than the right, inner wheel exceeds N_deg (not clamped).
    assert!(slow.1.abs() < slow.2.abs());
    assert!(slow.2.abs().to_degrees() > 40.0, "inner {}", slow.2.to_degrees());
    // Unsteered axles keep angle 0.
    assert_eq!(slow.3, 0.0);
    assert_eq!(slow.4, 0.0);
}
