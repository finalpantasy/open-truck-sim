//! Emergency brake (spec 4). E5 `q` is our own braking distance S (closed 12-10, gap6-assist);
//! the meaning of `x` in E2 is [inferred] (E2b).

/// Result of a test: brake request 1.0, warning only, or nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    None,
    Warn,
    Brake,
}

/// E5 (driver-assists.md, gap6-assist 12-10): lead speed along the truck heading, cosine clamped to -1..1.
pub fn lead_speed_along(lead_speed: f32, heading_cos: f32) -> f32 {
    lead_speed * heading_cos.clamp(-1.0, 1.0)
}

/// E5: vehicle ahead. `v` truck speed m/s, `w` lead speed along the truck heading (see [`lead_speed_along`]),
/// `gap` in m, `s` own braking distance of E2 at the current speed.
/// `X = 1.15 * S * ((v - w) / v)^2 + 0.5`.
pub fn vehicle_ahead(v: f32, w: f32, gap: f32, s: f32) -> Request {
    if !(w < v && v > 0.015) {
        return Request::None;
    }
    let x = 1.15 * s * ((v - w) / v).powi(2) + 0.5;
    if x > gap {
        Request::Brake
    } else if gap < x + 1.5 * (v - w) {
        Request::Warn
    } else {
        Request::None
    }
}

/// E2 forms of `S0` (v in km/h). `h` is the truck chassis wheel count halved, `h_t` the trailers' (lift axles
/// already subtracted); `mt` the truck chassis mass value, `mtot` truck plus trailers (kg is [inferred], E2b).
#[derive(Clone, Copy, Debug)]
pub enum Form {
    /// Chassis type 3: `0.005173 v^2`, no +0.5.
    Type3,
    NoTrailer { h: f32, mt: f32 },
    Trailer { h: f32, h_t: f32, mtot: f32 },
}

pub fn s0(v: f32, form: Form) -> f32 {
    match form {
        Form::Type3 => 0.005173 * v * v,
        Form::NoTrailer { h, mt } => {
            let n = 3.0 - h;
            ((n * 1.943924e-7 + 6.0094e-7) * v * v + (n * 6.9263257e-7 + 4.017975e-6) * v + 3.75e-5) * mt + 0.5
        }
        Form::Trailer { h, h_t, mtot } => {
            let n = 6.0 - h_t - h;
            1e-5 * mtot * ((n * 0.004406815 + 0.017384) * v * v + (n * 0.04608528 + 0.2377865) * v + 1.5) + 0.5
        }
    }
}

/// E2: `S = S0^(1 + 0.002 x) * g_brake_intensity^-0.6 * (1 - 0.017453 pitch_deg)`; `x` is a float of the
/// retarder/engine-brake device record ([inferred] meaning, E2b), pitch positive nose up.
pub fn braking_distance(s0: f32, x: f32, g_brake_intensity: f32, pitch_deg: f32) -> f32 {
    s0.powf(1.0 + 0.002 * x) * g_brake_intensity.powf(-0.6) * (1.0 - 0.017453 * pitch_deg)
}

/// E5b: a vehicle counts for the vehicle-ahead test within 40 m, lateral offset 4.0 m, with the option on.
pub fn detection_counts(distance: f32, lateral: f32, g_emergency_brake: u8) -> bool {
    distance <= 40.0 && lateral <= 4.0 && g_emergency_brake != 0
}

/// E3 confirmation timer: counts up while an obstacle exists, resets when none.
#[derive(Clone, Copy, Debug, Default)]
pub struct Confirm {
    pub timer: f32,
}

impl Confirm {
    /// E4: `d` distance to the first obstacle (None when none), `s` braking distance, `v` m/s.
    pub fn frame(&mut self, dt: f32, d: Option<f32>, s: f32, v: f32) -> Request {
        let Some(d) = d else {
            self.timer = 0.0;
            return Request::None;
        };
        self.timer += dt;
        if self.timer <= 0.1 {
            return Request::None;
        }
        if d < s {
            Request::Brake
        } else if d < 1.5 * v + s {
            Request::Warn
        } else {
            Request::None
        }
    }
}

/// E7: hazard lights switch on when mode is non-zero and a brake request is made; never switched off here.
pub fn hazard_on(mode: u8, request: Request, hazard_now: bool) -> bool {
    hazard_now || (mode != 0 && request == Request::Brake)
}

/// E1: key cycles 0, 1, 2.
pub fn cycle(mode: u8) -> u8 {
    (mode + 1) % 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e1_cycle() {
        assert_eq!([cycle(0), cycle(1), cycle(2)], [1, 2, 0]);
    }

    #[test]
    fn e2_forms_and_scaling() {
        let n = 1.5_f32;
        let want = ((n * 1.943924e-7 + 6.0094e-7) * 6400.0 + (n * 6.9263257e-7 + 4.017975e-6) * 80.0 + 3.75e-5) * 7.0 + 0.5;
        assert!((s0(80.0, Form::NoTrailer { h: 1.5, mt: 7.0 }) - want).abs() < 1e-5);
        let t = 1e-5 * 20.0 * ((1.0 * 0.004406815 + 0.017384) * 6400.0 + (1.0 * 0.04608528 + 0.2377865) * 80.0 + 1.5) + 0.5;
        assert!((s0(80.0, Form::Trailer { h: 2.0, h_t: 3.0, mtot: 20.0 }) - t).abs() < 1e-4);
        assert_eq!(s0(80.0, Form::Type3), 0.005173 * 6400.0, "no +0.5 for type 3");
        let s = braking_distance(100.0, 5.0, 2.0, 10.0);
        let w = 100f32.powf(1.01) * 2f32.powf(-0.6) * (1.0 - 0.17453);
        assert!((s - w).abs() < 1e-3);
        assert!(detection_counts(40.0, 4.0, 1));
        assert!(!detection_counts(40.1, 4.0, 1) && !detection_counts(10.0, 4.1, 1) && !detection_counts(10.0, 1.0, 0));
    }

    #[test]
    fn e3_e4_confirmation_timer_and_thresholds() {
        let mut c = Confirm::default();
        assert_eq!(c.frame(0.05, Some(5.0), 10.0, 20.0), Request::None, "timer 0.05");
        assert_eq!(c.frame(0.06, Some(5.0), 10.0, 20.0), Request::Brake, "timer 0.11, D < S");
        assert_eq!(c.frame(0.0, Some(10.0), 10.0, 20.0), Request::Warn, "D == S");
        assert_eq!(c.frame(0.0, Some(39.9), 10.0, 20.0), Request::Warn);
        assert_eq!(c.frame(0.0, Some(40.0), 10.0, 20.0), Request::None);
        assert_eq!(c.frame(0.1, None, 10.0, 20.0), Request::None);
        assert_eq!(c.timer, 0.0);
    }

    #[test]
    fn e5_vehicle_ahead() {
        // v 20, w 10, S 1: X = 1.15 * 1 * 0.25 + 0.5 = 0.7875
        assert_eq!(vehicle_ahead(20.0, 10.0, 0.5, 1.0), Request::Brake);
        assert_eq!(vehicle_ahead(20.0, 10.0, 0.7875, 1.0), Request::Warn);
        assert_eq!(vehicle_ahead(20.0, 10.0, 15.7875, 1.0), Request::None, "X + 15 = 15.7875 not under");
        assert_eq!(vehicle_ahead(20.0, 10.0, 15.7, 1.0), Request::Warn);
        assert_eq!(vehicle_ahead(20.0, 25.0, 0.1, 1.0), Request::None, "lead faster");
        assert_eq!(vehicle_ahead(0.01, 0.0, 0.1, 1.0), Request::None, "v under 0.015");
        // S scales X: S 40 -> X = 1.15 * 40 * 0.25 + 0.5 = 12.0
        assert_eq!(vehicle_ahead(20.0, 10.0, 11.9, 40.0), Request::Brake);
        assert_eq!(vehicle_ahead(20.0, 10.0, 12.0, 40.0), Request::Warn);
    }

    #[test]
    fn e5_lead_speed_cosine_clamped() {
        assert_eq!(lead_speed_along(10.0, 0.5), 5.0);
        assert_eq!(lead_speed_along(10.0, 1.5), 10.0);
        assert_eq!(lead_speed_along(10.0, -2.0), -10.0);
        // oncoming lead (cos -1): w = -10, v 20: ((20+10)/20)^2 = 2.25, X = 1.15*2*2.25+0.5
        let w = lead_speed_along(10.0, -1.0);
        assert_eq!(vehicle_ahead(20.0, w, 5.6, 2.0), Request::Brake);
        assert_eq!(vehicle_ahead(20.0, w, 5.675, 2.0), Request::Warn);
    }

    #[test]
    fn e7_hazards_on_not_off() {
        assert!(hazard_on(1, Request::Brake, false));
        assert!(!hazard_on(0, Request::Brake, false));
        assert!(!hazard_on(1, Request::Warn, false));
        assert!(hazard_on(1, Request::None, true));
    }
}
