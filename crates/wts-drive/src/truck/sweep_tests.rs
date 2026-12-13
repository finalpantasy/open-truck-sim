//! Whole-truck checks of truck-physics-complete rules the unit modules cannot reach: the frame loop (2.1, 2.3) and
//! steering (7.1 to 7.6), run on the synthetic truck of `truck::tests`.

use super::tests::{flat_view, sample_spec, sample_trailer};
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
        // truck-physics-complete 2, TP1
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
    // Axis beyond 1 is clamped; the default rate is the stock profile's 2.4 steering units a second (GA-2 [code]+[data]).
    assert_eq!(Tuning::default().wheel_rate, 2.4);
    let mut t = fresh(Tuning::default());
    t.set_steering_mode(SteeringMode::Absolute);
    one_tick(&mut t, Controls { steer: 3.0, ..Controls::default() });
    assert!((t.steering() - 2.4 / 60.0).abs() < 1e-5, "steer {}", t.steering());
    for _ in 0..60 {
        one_tick(&mut t, Controls { steer: 3.0, ..Controls::default() });
    }
    assert_eq!(t.steering(), 1.0);
    // No centering: with the axis released the value goes straight toward 0 at the same rate.
    one_tick(&mut t, Controls { steer: 0.0, ..Controls::default() });
    assert!((t.steering() - (1.0 - 2.4 / 60.0)).abs() < 1e-5, "steer {}", t.steering());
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
        // truck-physics-complete TP18, 7
    let angles = |kmh: f32| {
        // The rate is not under test here: unlimited, so one tick reaches full lock.
        let mut t = rolling(Tuning { wheel_rate: f32::INFINITY, ..Tuning::default() }, kmh);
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

// truck-physics-complete 0.2, TP2
#[test]
fn s0_2_units_axes_and_wheel_numbering() {

    // rpm = w * 60 / (2 pi)
    assert!((RPM - 60.0 / (2.0 * std::f32::consts::PI)).abs() < 1e-4);
    let t = fresh(Tuning::default());
    // Wheels are numbered two per axle, front to back; even index left (x is right, so negative), odd right.
    for i in 0..t.wheel_count {
        let x = t.wheels[i].mount.x;
        assert!(if i % 2 == 0 { x < 0.0 } else { x > 0.0 }, "wheel {i} at x {x}");
        assert_eq!(t.wheels[i].mount.z, t.wheels[i & !1].mount.z, "same axle");
    }
    assert!(t.wheels[0].mount.z < t.wheels[2].mount.z && t.wheels[2].mount.z < t.wheels[4].mount.z, "forward is -z");
    // Rolling forward turns every wheel with a positive spin and gives a positive forward speed.
    let mut t = rolling(Tuning::default(), 20.0);
    let mut s = TruckState::default();
    for _ in 0..30 {
        s = one_tick(&mut t, Controls::default());
    }
    assert!(s.speed > 3.0, "speed {}", s.speed);
    assert!(s.wheel_speed[..6].iter().all(|w| *w > 0.0), "{:?}", s.wheel_speed);
}

// truck-physics-complete 3.3
#[test]
fn s3_3_inertias_scale_the_flywheel_and_the_transmission_hangs_off_it() {
        // truck-physics-complete 3
    let t = fresh(Tuning::default());
    // sample spec: flywheel 1.5, inertia_scaling_const 1.0, transmission_rel_flywheel_inertia 0.5
    assert_eq!(t.c.i_engine, 1.5);
    assert_eq!(t.c.i_trans, 0.75);
    let mut spec = sample_spec();
    spec.physics.inertia_scaling_const = 2.0;
    spec.physics.transmission_rel_flywheel_inertia = 0.25;
    let t = Truck::new(spec, Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0]);
    assert_eq!(t.c.i_engine, 3.0);
    assert_eq!(t.c.i_trans, 0.75);
}

// truck-physics-complete 4.4
#[test]
fn s4_4_driven_wheels_are_the_powered_axles_and_the_gearbox_sees_their_mean() {
    let mut t = fresh(Tuning::default());
    assert_eq!(t.c.driven, 4.0, "two powered axles, two wheels each");
    let powered: Vec<usize> = (0..t.wheel_count).filter(|i| t.wheels[*i].powered).collect();
    assert_eq!(powered, vec![2, 3, 4, 5]);
    for (k, i) in powered.iter().enumerate() {
        t.wheels[*i].omega = 10.0 * (k as f32 + 1.0);
    }
    t.wheels[0].omega = 500.0;
    t.wheels[1].omega = -500.0;
    assert_eq!(t.driven_omega(), 25.0);
}

// truck-physics-complete 4.5 (the open case: wheel speeds stay independent, only the lock forces equality)
#[test]
fn s4_5_open_differential_keeps_wheel_speeds_apart_and_a_locked_one_gives_the_mean() {
        // truck-physics-complete 4, TP8
    let spin = |locked: bool| {
        let mut t = rolling(Tuning::default(), 30.0);
        t.set_diff_lock(locked);
        let w = 30.0 / 3.6 / 0.51;
        for (i, f) in [(2usize, 0.5f32), (3, 1.5), (4, 0.75), (5, 1.25)] {
            t.wheels[i].omega = w * f;
        }
        one_tick(&mut t, Controls::default());
        [2usize, 3, 4, 5].map(|i| t.wheels[i].omega)
    };
    let open = spin(false);
    assert!(open.iter().cloned().fold(0.0f32, f32::max) - open.iter().cloned().fold(f32::MAX, f32::min) > 1e-3, "open {open:?}");
    let locked = spin(true);
    assert!(locked.iter().all(|w| (*w - locked[0]).abs() < 1e-6), "locked {locked:?}");
}

// truck-physics-complete 4.9.1, TP10
#[test]
fn s4_9_1_acceleration_gear_walks_the_ratios_against_the_threshold() {
    // A_j = D * 0.5 * T_max * g_j / (r * M) - c_roll [- 9.81 sin(grade) uphill]; the gear is the last of an unbroken run above thr.
    let expect = |mass: f32, thr: f32, grade_term: f32, c_roll: f32, t: &Truck| {
        let g = &t.spec.gearbox;
        let mut gear = 1;
        for j in 1..g.forward.len() as i32 {
            let a = g.final_drive * 0.5 * 2500.0 * g.forward[j as usize - 1] / (0.5 * mass) - c_roll - grade_term;
            if a > thr { gear = j } else { break }
        }
        gear
    };
    let bobtail = fresh(Tuning::default());
    assert_eq!(bobtail.g_acc(0.0), expect(9250.0, 5.0, 0.0, 0.04905, &bobtail));
    // Flat with a trailer: the fixed 32,000 kg and the lower threshold 3.0.
    let mut hitched = fresh(Tuning::default());
    hitched.attach_trailer(sample_trailer(), 20_000.0);
    assert_eq!(hitched.g_acc(0.0), expect(32_000.0, 3.0, 0.0, 0.04905, &hitched));
    assert!(hitched.g_acc(0.0) >= 1);
    // Uphill the real masses count and the grade term is 9.81 sin(grade): never a higher start gear than flat.
    let sin = 0.06;
    let m = 9250.0 + hitched.trailer_mass();
    assert_eq!(hitched.g_acc(sin), expect(m, 3.0, 9.81 * sin, 0.04905, &hitched));
    assert!(hitched.g_acc(sin) <= hitched.g_acc(0.0));
    // Standard class with adaptive shift: threshold x1.2 below 2.5, x0.8 from 2.5; and no rolling term.
    let mut spec = sample_spec();
    spec.gearbox.standard_class = true;
    let std_flat = Truck::new(spec.clone(), Tuning { adaptive_shift: 1.0, ..Tuning::default() }, [2000.0, 0.02, 2500.0], [0.0, -1.0]);
    assert_eq!(std_flat.g_acc(0.0), expect(9250.0, 5.0 * 1.2, 0.0, 0.0, &std_flat));
    let std_hi = Truck::new(spec, Tuning { adaptive_shift: 3.0, ..Tuning::default() }, [2000.0, 0.02, 2500.0], [0.0, -1.0]);
    assert_eq!(std_hi.g_acc(0.0), expect(9250.0, 5.0 * 0.8, 0.0, 0.0, &std_hi));
}

fn settle(t: &mut Truck, ticks: usize) -> TruckState {
    let mut s = TruckState::default();
    for _ in 0..ticks {
        s = one_tick(t, Controls::default());
    }
    s
}

// truck-physics-complete 6.1, 6.4
#[test]
fn s6_4_wheel_force_carries_the_weight_and_a_stiffer_spring_compresses_less() {
    let mut t = fresh(Tuning::default());
    let s = settle(&mut t, 240);
    let total: f32 = s.wheel_load[..s.wheel_count as usize].iter().sum();
    // At rest the wheel forces carry the chassis weight: the cabin hangs on its own springs without loading the wheels.
    let weight = t.c.mass * G;
    assert!((total - weight).abs() < 0.12 * weight, "load {total} N against weight {weight} N");
    assert!(s.wheel_load[..6].iter().all(|l| *l > 0.0));
    // 6.1: the spring curve compresses less under the same weight with a higher stiffness slider.
    let mut stiff = fresh(Tuning { suspension_stiffness: 2.0, ..Tuning::default() });
    let s2 = settle(&mut stiff, 240);
    assert!(s2.suspension[2] < s.suspension[2], "stiff {} soft {}", s2.suspension[2], s.suspension[2]);
    // 6.5: an unevenly loaded pair stays level at rest (no roll of the body on a flat road).
    assert!((s.suspension[0] - s.suspension[1]).abs() < 0.01 && (s.suspension[2] - s.suspension[3]).abs() < 0.01);
}

// truck-physics-complete 4.1, 4.2
#[test]
fn s4_2_open_clutch_frees_the_engine_and_a_closed_clutch_pulls_it_to_the_wheels() {
    let setup = |p: f32| {
        let mut t = rolling(Tuning::default(), 40.0);
        let w = 40.0 / 3.6 / 0.51;
        for i in 0..t.wheel_count {
            t.wheels[i].omega = w;
        }
        t.gear = 6;
        t.target_gear = 6;
        t.phase = Phase::Waiting;
        t.wait = 100.0;
        t.clutch = p;
        t.engine_omega = 800.0 / RPM;
        t
    };
    let ratio = |t: &Truck| t.ratio(6) * t.c.final_drive;
    // Open (p = 1): K * (1 - p) = 0, so the engine does not follow the gearbox side.
    let mut open = setup(1.0);
    let w_c = ratio(&open) * 40.0 / 3.6 / 0.51;
    assert!(w_c * RPM > 2500.0, "gearbox side {} rpm", w_c * RPM);
    one_tick(&mut open, Controls::default());
    assert!((open.engine_omega * RPM - 800.0).abs() < 100.0, "free engine {} rpm", open.engine_omega * RPM);
    // Closed (p = 0): the engine goes toward the gearbox side within a tick.
    let mut closed = setup(0.0);
    one_tick(&mut closed, Controls::default());
    let after = closed.engine_omega * RPM;
    assert!(after > 1500.0, "closed clutch {after} rpm, gearbox side {} rpm", w_c * RPM);
}

// truck-physics-complete 4.9.2, 4.9, 1.8
#[test]
fn s4_9_2_fresh_profile_keeps_engine_brake_and_retarder_off_and_the_brake_slider_scales_braking() {
    let tu = Tuning::default();
    assert_eq!(tu.adaptive_shift, 0.0, "g_adaptive_shift 0 in a fresh profile");
    let mut t = rolling(tu.clone(), 40.0);
    for _ in 0..30 {
        one_tick(&mut t, Controls { brake: 1.0, ..Controls::default() });
    }
    assert_eq!((t.engine_brake_level, t.retarder_level), (0.0, 0.0), "no automatic engine brake or retarder");
    // 1.8: g_brake_intensity scales the brake: a weaker slider leaves more speed after the same stop time.
    let speed_after = |intensity: f32| {
        let mut t = rolling(Tuning { brake_intensity: intensity, ..Tuning::default() }, 40.0);
        let mut s = TruckState::default();
        for _ in 0..40 {
            s = one_tick(&mut t, Controls { brake: 1.0, ..Controls::default() });
        }
        s.speed
    };
    assert!(speed_after(0.3) > speed_after(1.0) + 0.5, "{} against {}", speed_after(0.3), speed_after(1.0));
}

// truck-physics-complete 2.2, 2.3, 2.4, SP-9: h = dt / 3 with dt = 16 666 us, 60 steps per second, and the rest
// anchors hold only after 1 s at rest (N8.1).
#[test]
fn s2_3_sp9_substep_is_a_third_of_the_fixed_step_and_anchors_wait_one_second() {
    assert_eq!(STEP_US, 16_666);
    assert!((crate::rest_anchor::WORLD_STEP_S - STEP_US as f32 * 1e-6).abs() < 1e-9);
    assert!((crate::rest_anchor::WORLD_STEP_S / SUBSTEPS as f32 - 1.0 / 180.0).abs() < 2e-6);
    // Rest anchors: 1 s timer at the 60 Hz step is 61 world steps (16 666 us each).
    let mut a = crate::rest_anchor::RestAnchor::default();
    let i = crate::rest_anchor::AnchorInput {
        in_contact: true, spin_speed: 0.0, contact_vel_long: 0.0, contact_vel_lat: 0.0,
        contact_point: [0.0; 3], axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };
    let mut n = 0;
    while a.anchor.is_none() { a.step(&i, crate::rest_anchor::WORLD_STEP_S, false); n += 1; }
    assert_eq!(n, 61);
}
