//! Anti-slip (ASR): per-wheel brake requests and the engine throttle limit, one evaluation a physics step
//! (truck-physics-complete 5.7, N1, GA-2 "anti-slip internals", GA-7.1 `[code]`; stock table
//! `truck-drivetrain/drt-antislip`, checked by `wts-oracle` `table_truck_coupling`).

/// Degrees to radians as the rule writes it.
const DEG: f32 = 0.017_453_292;

/// One wheel as the anti-slip step reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct AsrWheel {
    /// Wheel speed ratio `rho` (5.7): wheel surface speed over ground speed, 1 below 0.5 m/s.
    pub rho: f32,
    pub powered: bool,
    /// On a rear-group axle (axle z at or behind the model origin, mass-and-centre M3.1).
    pub rear: bool,
    /// Brake torque of the wheel at full pedal, N m.
    pub brake_full: f32,
    /// Torque the tire carries, `|F * radius|`, N m.
    pub tire_torque: f32,
}

/// Vehicle values of one anti-slip step.
#[derive(Debug, Clone, Copy)]
pub struct AsrIn {
    /// Vehicle speed, m/s (the steering step's speed).
    pub speed: f32,
    /// Steering value `s`, -1..1.
    pub steer: f32,
    /// Chassis `max_steering_angle`, degrees.
    pub lock_deg: f32,
    pub wheelbase: f32,
    /// Body angular velocity about the up axis, rad/s.
    pub yaw_rate: f32,
    /// Drive torque the driven wheels get after the limit (engine torque times ratio and the flywheel factor).
    pub drive: f32,
    /// Throttle limit `m` before the step.
    pub m: f32,
    /// The requests run for this vehicle (the player's truck); stock skips the slip and yaw requests otherwise.
    pub player: bool,
}

/// Yaw error `E` (GA-7.1 step 1): how far the body's yaw rate is from the steady-turn yaw rate of a single-track
/// model, capped at 1; 0 at 1 m/s or less.
pub fn yaw_error(i: &AsrIn) -> f32 {
    if i.speed.abs() <= 1.0 {
        return 0.0;
    }
    let t = (i.lock_deg * i.steer * -DEG).tan();
    let r = if t == 0.0 { 0.0 } else { i.speed.abs() / (i.wheelbase / t).abs() };
    (i.yaw_rate * i.yaw_rate - r * r).abs().min(1.0)
}

/// One anti-slip step over the wheels (pairs `2a`, `2a + 1`): updates the persistent requests `q` and returns the
/// new throttle limit `m` (GA-7.1 steps 2 to 4, N1 update). The caller skips it while the differential lock is
/// engaged or `g_anti_slip` is off.
pub fn step(i: &AsrIn, wheels: &[AsrWheel], q: &mut [f32]) -> f32 {
    let e = yaw_error(i);
    let mut carried = 0.0f32;
    let mut spin = false;
    for a in 0..wheels.len() / 2 {
        for k in 0..2 {
            let j = 2 * a + k;
            let w = wheels[j];
            let mut s = 0.0f32;
            let mut y = 0.0f32;
            if i.player && w.powered {
                carried += w.tire_torque;
                if w.rho > 1.04 {
                    let den = (i.drive - w.tire_torque).abs();
                    s = if den == 0.0 { 0.0 } else { w.brake_full / den };
                    s = if s >= 0.0 { s.min(0.3) } else { 0.0 };
                }
            }
            if i.player && i.m > 0.99 && w.rear && (k == 0) == (i.steer > 0.0) && e > 0.02 {
                if w.rho >= 1.05 || w.rho <= 0.95 {
                    y = 0.1 * e;
                    let other = 1 - k;
                    let raised = (q[other] + y) * 0.5;
                    if raised >= q[other] {
                        q[other] = raised;
                    }
                } else {
                    y = 0.5 * e;
                }
            }
            q[j] = (q[j] + s.max(y)) * 0.5;
        }
        let (fa, fb) = (2 * a, 2 * a + 1);
        if !(wheels[fa].powered || wheels[fb].powered) {
            continue;
        }
        if (wheels[fb].rho > 1.04 || q[fb] > 0.0) && (wheels[fa].rho > 1.04 || q[fa] > 0.0) {
            spin = true;
        }
        if !spin && i.m >= 1.0 {
            continue;
        }
        let d = q[fa].min(q[fb]);
        q[fa] -= d;
        q[fb] -= d;
        if (i.lock_deg * i.steer * DEG).abs() < 0.01 && i.yaw_rate.abs() > 0.01 {
            let v = (i.yaw_rate * 5.0).abs().min(0.1);
            let at = 2 * a + usize::from(i.yaw_rate > 0.0);
            q[at] = q[at].max(v);
        }
    }
    let target = if spin {
        let r = carried / (i.drive / i.m).abs();
        if r >= 0.2 { r.min(1.0) } else { 0.2 }
    } else {
        1.0
    };
    if i.m <= target {
        let m = if i.m >= 0.99 { 1.0 } else { i.m };
        target * 0.05 + m * 0.95
    } else {
        target
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vehicle(steer: f32, yaw: f32, m: f32) -> AsrIn {
        AsrIn { speed: 10.0, steer, lock_deg: 40.0, wheelbase: 4.0, yaw_rate: yaw, drive: 1000.0, m, player: true }
    }

    #[test]
    fn wheelbase_is_first_axle_to_the_fixed_axles_or_the_last_two() {
        use crate::data::chassis_wheelbase;
        assert!((chassis_wheelbase(&[-2.6, 1.4, 2.7], &[false, true, true]) - 4.65).abs() < 1e-6);
        // No `false` entry (or no array): the mean of the last two axles.
        assert!((chassis_wheelbase(&[-3.0, 2.0, 3.4], &[]) - 5.7).abs() < 1e-6);
        assert_eq!(chassis_wheelbase(&[-1.0], &[]), 0.0);
        assert_eq!(chassis_wheelbase(&[], &[]), 0.0);
    }

    #[test]
    fn no_spin_no_yaw_keeps_everything_off() {
        let w = [AsrWheel { rho: 1.0, powered: true, rear: true, brake_full: 500.0, tire_torque: 100.0 }; 4];
        let mut q = [0.0; 4];
        assert_eq!(step(&vehicle(0.0, 0.0, 1.0), &w, &mut q), 1.0);
        assert_eq!(q, [0.0; 4]);
    }

    #[test]
    fn a_spinning_pair_is_braked_on_the_faster_side_only_and_lowers_m() {
        let mut w = [AsrWheel { rho: 1.0, powered: true, rear: true, brake_full: 500.0, tire_torque: 100.0 }; 2];
        w[0].rho = 1.5;
        w[1].rho = 1.2;
        let mut q = [0.0; 2];
        let m = step(&vehicle(0.0, 0.0, 1.0), &w, &mut q);
        // Both ask 0.3 * 0.5 = 0.15 (500 / 900 > 0.3), the smaller is taken from both.
        assert_eq!(q, [0.0, 0.0]);
        // Carried 200 of 1000: target 0.2 at once.
        assert_eq!(m, 0.2);
    }
}
