//! Air temperature of the weather sample (climate-env 11.2 keyframe pair, T4 and 11.3 sample mix), the
//! `T_air` the brakes cool toward (truck-physics GA-8 item 1). Pure arithmetic: the caller reads the keyframes.

/// The unit change stock applies to the file's keyframe elevations (degrees) once at load, in f32
/// (truck-physics GA-8 item 1: `x * 0.017453292f`, measured live).
pub const DEG_TO_RAD: f32 = 0.017_453_292;

/// A keyframe's file elevation in degrees as the radians the compare runs in.
pub fn elevation_rad(file_degrees: f32) -> f32 {
    file_degrees * DEG_TO_RAD
}

/// One `sun_profile` keyframe as the pair choice needs it. `temp` is the keyframe's value at its chosen sky index with the
/// climate profile's offset already added (climate-env T3, 11.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyframe {
    /// Radians ([`elevation_rad`]).
    pub low: f32,
    /// Radians.
    pub high: f32,
    /// `sun_direction`: 1 rising side, -1 setting side, 0 on both.
    pub dir: i32,
    pub temp: f32,
}

const HALF_PI: f32 = std::f32::consts::FRAC_PI_2;

/// climate-env 11.2: the keyframe pair at sun elevation `e` (radians) and the fraction between them. `setting` is the direction
/// flag (false: solar hour 0 to 12). `None` when no keyframe qualifies.
pub fn pick_pair(e: f32, setting: bool, kfs: &[Keyframe]) -> Option<(usize, usize, f32)> {
    let ok = |k: &Keyframe| k.dir == 0 || (k.dir == 1 && !setting) || (k.dir == -1 && setting);
    if let Some(i) = kfs.iter().position(|k| ok(k) && k.low <= e && e <= k.high) {
        return Some((i, i, 0.0));
    }
    let mut a: Option<usize> = None;
    let mut b: Option<usize> = None;
    for (i, k) in kfs.iter().enumerate().filter(|(_, k)| ok(k)) {
        if k.high <= e && k.high > -HALF_PI && a.is_none_or(|j| k.high > kfs[j].high) {
            a = Some(i);
        }
        if k.low >= e && k.low < HALF_PI && b.is_none_or(|j| k.low < kfs[j].low) {
            b = Some(i);
        }
    }
    let (a, b) = match (a, b) {
        (Some(a), Some(b)) => (a, b),
        (Some(i), None) | (None, Some(i)) => (i, i),
        (None, None) => return None,
    };
    let span = kfs[b].low - kfs[a].high;
    let f = if a == b || span == 0.0 { 0.0 } else { (e - kfs[a].high) / span };
    Some((a, b, f))
}

/// climate-env T4 with the 11.3 clamp: `T_a + (T_b - T_a) x clamp(f, 0, 1)`.
pub fn air_temperature(e: f32, setting: bool, kfs: &[Keyframe]) -> Option<f32> {
    let (a, b, f) = pick_pair(e, setting, kfs)?;
    let (ta, tb) = (kfs[a].temp, kfs[b].temp);
    Some(ta + (tb - ta) * f.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kf(low: f32, dir: i32) -> Keyframe {
        Keyframe { low, high: low, dir, temp: 0.0 }
    }

    // climate-env 11.2 oracle rows (climate-kfpick): six keyframes, rising -0.70, 0.0, 1.2, noon 1.5533, setting 1.0, -0.5.
    #[test]
    fn pair_rows_of_the_spec() {
        let k = [kf(-0.70, 1), kf(0.0, 1), kf(1.2, 1), kf(1.5533, 0), kf(1.0, -1), kf(-0.5, -1)];
        let pair = |e, s| pick_pair(e, s, &k).map(|(a, b, _)| (a, b));
        assert_eq!(pair(0.5, false), Some((1, 2)));
        assert_eq!(pair(1.1, true), Some((4, 3)));
        assert_eq!(pair(1.5533, false), Some((3, 3)));
        assert_eq!(pair(1.5533, true), Some((3, 3)));
    }

    #[test]
    fn nothing_qualifies_gives_none() {
        assert_eq!(pick_pair(0.0, false, &[]), None);
        assert_eq!(pick_pair(0.0, false, &[kf(0.5, -1)]), None);
    }

    // truck-physics GA-8 item 1, T_air worked example: desert +6, keyframes 65 and 75 degrees, sky-index temperatures 30.435 and 31.
    #[test]
    fn t_air_worked_example() {
        assert!((elevation_rad(65.0) - 1.13446).abs() < 1e-5 && (elevation_rad(75.0) - 1.30900).abs() < 1e-5);
        let k = [
            Keyframe { low: elevation_rad(65.0), high: elevation_rad(65.0), dir: 1, temp: 30.435 + 6.0 },
            Keyframe { low: elevation_rad(75.0), high: elevation_rad(75.0), dir: 1, temp: 31.0 + 6.0 },
        ];
        let t = air_temperature(1.26523, false, &k).unwrap();
        assert!((t - 36.8583).abs() < 2e-4, "{t}");
        let t = air_temperature(1.26550, false, &k).unwrap();
        assert!((t - 36.85918).abs() < 2e-4, "{t}");
    }

    // climate-env T4 / 11.3: outside the list ends the nearest keyframe stands (f = 0), so the value is that keyframe's.
    #[test]
    fn single_side_uses_that_keyframe() {
        let k = [Keyframe { low: 0.5, high: 0.5, dir: 0, temp: 20.0 }];
        assert_eq!(air_temperature(0.1, false, &k), Some(20.0));
        assert_eq!(air_temperature(1.0, true, &k), Some(20.0));
    }
}
