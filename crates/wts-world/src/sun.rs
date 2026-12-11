//! Time of day and sun position (spec sky-weather-complete 1, 6; rules T1-T7, F1 fog mix).
//!
//! Built from settled rules only. The camera lat/lon is T6 (`map_to_lat_lon`); map north is a caller
//! input; the lamp elevation (T8) belongs to the lamp system.

use std::f32::consts::PI;

/// `env_data.sii` `day_in_year` (sky-weather-complete T2, data). The day never advances with the calendar.
pub const DAY_IN_YEAR: f32 = 172.0;
/// `env_data.sii` `summer_time` (sky-weather-complete T3, data).
pub const SUMMER_TIME: f32 = 1.0;
/// Light and shadow direction floor, 25 deg (T7; dusk behavior still RUN SW-5).
pub const LIGHT_ELEVATION_FLOOR: f32 = 0.43633;
/// Cached sun direction updates only when elevation + azimuth moved this much (T7).
pub const SUN_CACHE_STEP: f32 = 0.00043633;

/// sky-weather-complete T8 [data]: `env_data.sii` `lamps_on_elevation` in degrees (read by the lamp system).
pub const LAMPS_ON_ELEVATION_DEG: f32 = 5.0;

/// sky-weather-complete T1: clock hours from the game minute counter and its sub-minute fraction (0..1).
pub fn clock_hours(minute_counter: u32, fraction: f32) -> f32 {
    let minute_of_day = minute_counter % 1440;
    let ms = minute_of_day as i64 * 60000 + (fraction * 60000.0) as i64;
    ms as f32 / 3_600_000.0
}

/// sky-weather-complete T3: zone term in minutes. `zones: None` is time zones off (the default).
pub fn zone_term(zones: Option<(f32, f32)>) -> f32 {
    match zones {
        None => -60.0 * SUMMER_TIME,
        // (lon_deg, zone_offset_min); economy default offset is -360.
        Some((lon, off)) => 4.0 * lon.clamp(-180.0, 180.0) - off,
    }
}

/// Result of sky-weather-complete T4, T5.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sun {
    /// Solar hour wrapped into [0, 24).
    pub solar_hour: f32,
    pub hour_angle: f32,
    pub declination: f32,
    /// Radians.
    pub elevation: f32,
    /// Radians, measured from map north before the `map_north_angle - A` step (T4 last line).
    pub azimuth_a: f32,
    /// T5: false = rising (solar hour in [0, 12)), true = setting.
    pub setting: bool,
}

/// sky-weather-complete T4, T5: solar position and the rising/setting flag. `clock_h` from [`clock_hours`], `day` from T2, `zone_min` from [`zone_term`],
/// `lat` in radians.
pub fn sun_position(clock_h: f32, day: f32, zone_min: f32, lat: f32) -> Sun {
    let b = (day - 81.0) * 2.0 * PI / 365.0;
    let eot = 0.1645 * (2.0 * b).sin() - 0.1255 * b.cos() - 0.025 * b.sin();
    let mut s = clock_h + eot + zone_min / 60.0;
    if s < 0.0 {
        s += 24.0;
    } else if s >= 24.0 {
        s -= 24.0;
    }
    let h = (s - 12.0) * 0.2617994;
    let d = 0.40927973 * b.sin();
    let phi = lat.clamp(-1.5706, 1.5706);
    let sin_el = (d.cos() * phi.cos() * h.cos() + d.sin() * phi.sin()).clamp(-1.0, 1.0);
    let el = sin_el.asin().clamp(-1.5706, 1.5706);
    let denom = el.cos() * phi.cos();
    let cos_a = if denom.abs() < 1e-9 {
        1.0
    } else {
        ((d.sin() - sin_el * phi.sin()) / denom).clamp(-1.0, 1.0)
    };
    let mut a = cos_a.acos();
    if h.sin() > 0.0 {
        a = 2.0 * PI - a;
    }
    Sun { solar_hour: s, hour_angle: h, declination: d, elevation: el, azimuth_a: a, setting: s >= 12.0 }
}

/// sky-weather-complete T7: sun disc visibility, 0 at -7.2 deg, 1 at -3.3 deg.
pub fn disc_visibility(el: f32) -> f32 {
    ((el + 7.2f32.to_radians()) * 14.691227).clamp(0.0, 1.0)
}

/// sky-weather-complete T7: horizon factor, 0 at -4 deg, 1 at 0 deg.
pub fn horizon_factor(el: f32) -> f32 {
    (el * 14.323945 + 1.0).clamp(0.0, 1.0)
}

/// sky-weather-complete T7: elevation used for the light and shadow direction.
pub fn light_elevation(el: f32) -> f32 {
    el.max(LIGHT_ELEVATION_FLOOR)
}

/// sky-weather-complete T7: cache gate: true when the cached sun direction must be refreshed.
pub fn sun_cache_stale(cached_el_plus_az: f32, el: f32, az: f32) -> bool {
    ((el + az) - cached_el_plus_az).abs() >= SUN_CACHE_STEP
}

/// One keyframe value pair for the fog fields (F1, data from the weather files).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogKey {
    /// Degrees.
    pub elevation: f32,
    pub density: f32,
    pub vgradient: f32,
    pub offset: f32,
}

/// F1 (sky-weather-complete 6; mix as K1 of sky-weather.md §2): bracket `el_deg` among keyframes of one direction (sorted by
/// elevation) and mix linearly with `p = (el - prev) / (next - prev)` clamped 0..1.
/// Below the first or above the last keyframe the end keyframe is returned.
pub fn mix_fog(keys: &[FogKey], el_deg: f32) -> Option<FogKey> {
    let first = *keys.first()?;
    let last = *keys.last()?;
    if el_deg <= first.elevation {
        return Some(first);
    }
    if el_deg >= last.elevation {
        return Some(last);
    }
    let i = keys.iter().position(|k| k.elevation > el_deg)?;
    let (a, b) = (keys[i - 1], keys[i]);
    let p = ((el_deg - a.elevation) / (b.elevation - a.elevation)).clamp(0.0, 1.0);
    let m = |x: f32, y: f32| x + (y - x) * p;
    Some(FogKey {
        elevation: el_deg,
        density: m(a.density, b.density),
        vgradient: m(a.vgradient, b.vgradient),
        offset: m(a.offset, b.offset),
    })
}


/// T6 (sky-weather-complete 1): the climate's Lambert conic projection, `climate.sii` values.
pub const LAMBERT_PARALLELS_DEG: (f64, f64) = (33.0, 45.0);
/// T6 `map_origin` (lat, lon) in degrees (data).
pub const LAMBERT_ORIGIN_DEG: (f64, f64) = (39.0, -96.0);
/// T6 `map_factor` (z, x) in degrees per map meter (data).
pub const LAMBERT_FACTOR_DEG: (f64, f64) = (-1.7706234e-4, 1.76689948e-4);

/// T6 (sky-weather-complete 1, settled by RUN SW-2): map position (x, z) to (lat, lon) in
/// degrees. Spherical Lambert conic on a unit sphere with no offsets.
pub fn map_to_lat_lon(x: f64, z: f64) -> (f64, f64) {
    let (phi1, phi2) = (LAMBERT_PARALLELS_DEG.0.to_radians(), LAMBERT_PARALLELS_DEG.1.to_radians());
    let (phi0, lon0) = (LAMBERT_ORIGIN_DEG.0.to_radians(), LAMBERT_ORIGIN_DEG.1.to_radians());
    let t = |p: f64| (std::f64::consts::FRAC_PI_4 + p / 2.0).tan();
    let n = (phi1.cos() / phi2.cos()).ln() / (t(phi2) / t(phi1)).ln();
    let big_f = phi1.cos() * t(phi1).powf(n) / n;
    let rho0 = big_f / t(phi0).powf(n);
    let u = (z * LAMBERT_FACTOR_DEG.0).to_radians();
    let v = (x * LAMBERT_FACTOR_DEG.1).to_radians();
    let rho = n.signum() * ((rho0 - u).powi(2) + v * v).sqrt();
    if rho == 0.0 {
        return (90.0 * n.signum(), lon0.to_degrees());
    }
    let lat = 2.0 * (big_f / rho).powf(1.0 / n).atan() - std::f64::consts::FRAC_PI_2;
    let lon = v.atan2(rho0 - u) / n + lon0;
    (lat.to_degrees(), lon.to_degrees())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t1_clock() {
        assert!((clock_hours(13 * 60, 0.0) - 13.0).abs() < 1e-6);
        assert!((clock_hours(1440 + 30, 0.5) - 0.508333).abs() < 1e-4);
    }

    // Spec 0.1 row 1: Barstow 13:00, zones off: EoT -0.0241 h, solar hour 11.976,
    // hour angle -0.36 deg, declination 23.45 deg, elevation = 90 - (lat - 23.45).
    #[test]
    fn t4_barstow_noon() {
        // sky-weather-complete T4
        let lat = 34.70f32.to_radians();
        let s = sun_position(13.0, DAY_IN_YEAR, zone_term(None), lat);
        assert!((s.solar_hour - 11.976).abs() < 0.002, "{}", s.solar_hour);
        assert!((s.hour_angle.to_degrees() + 0.36).abs() < 0.03);
        assert!((s.declination.to_degrees() - 23.45).abs() < 0.02);
        let want = 90.0 - (34.70 - 23.45);
        assert!((s.elevation.to_degrees() - want).abs() < 0.05, "{}", s.elevation.to_degrees());
        assert!(!s.setting);
    }

    #[test]
    fn t5_direction_flips_at_solar_noon() {
        // sky-weather-complete T5
        let lat = 34.7f32.to_radians();
        assert!(!sun_position(12.9, DAY_IN_YEAR, -60.0, lat).setting);
        assert!(sun_position(13.1, DAY_IN_YEAR, -60.0, lat).setting);
    }

    #[test]
    fn t3_zones_on() {
        // sky-weather-complete T3
        assert_eq!(zone_term(None), -60.0);
        assert_eq!(zone_term(Some((-117.0, -360.0))), 4.0 * -117.0 + 360.0);
        assert_eq!(zone_term(Some((500.0, 0.0))), 720.0);
    }

    // sky-weather-complete 1 T7: values between the end points, and the 0.025 deg cache step.
    #[test]
    fn t7_midpoints() {
        let mid = disc_visibility(-5.25f32.to_radians());
        assert!((mid - 0.5).abs() < 0.01, "{mid}");
        assert!((horizon_factor(-2f32.to_radians()) - 0.5).abs() < 0.01);
        assert_eq!(light_elevation(1.0), 1.0);
        assert!((SUN_CACHE_STEP - 0.025f32.to_radians()).abs() < 1e-7);
    }

    // sky-weather-complete 6 F1: ends clamp to the end keyframe, empty gives None, bad entry 0 values.
    #[test]
    fn f1_fog_ends_and_bad_entry() {
        assert!(mix_fog(&[], 10.0).is_none());
        let keys = [
            FogKey { elevation: 0.0, density: 0.00315, vgradient: 0.008, offset: 0.0 },
            FogKey { elevation: 89.0, density: 0.00137, vgradient: 0.008, offset: 0.0 },
        ];
        assert_eq!(mix_fog(&keys, -5.0).unwrap().density, 0.00315);
        assert_eq!(mix_fog(&keys, 89.0).unwrap().density, 0.00137);
        let half = mix_fog(&keys, 44.5).unwrap();
        assert!((half.density - 0.00226).abs() < 1e-6);
    }

    #[test]
    fn t1_t2_t8_clock_day_lamps() {
        // sky-weather-complete T1, T2, T8
        assert_eq!(clock_hours(1440 + 90, 0.5), 1.5 + 30.0 / 3600.0);
        assert_eq!(DAY_IN_YEAR, 172.0);
        assert_eq!(LAMPS_ON_ELEVATION_DEG, 5.0);
    }

    #[test]
    fn t7_helpers() {
        // sky-weather-complete T7
        assert_eq!(disc_visibility(-8f32.to_radians()), 0.0);
        assert_eq!(disc_visibility(-3.3f32.to_radians()), 1.0);
        assert_eq!(horizon_factor(-4f32.to_radians()), 0.0);
        assert_eq!(horizon_factor(0.0), 1.0);
        assert_eq!(light_elevation(0.1), LIGHT_ELEVATION_FLOOR);
        assert!(sun_cache_stale(1.0, 1.0005, 0.0));
        assert!(!sun_cache_stale(1.0, 1.0002, 0.0));
    }

    // Spec 0.1 row 6 / F1: nice entry 0 gradient 0.008, density 0.000910 at 75 and 89 deg.
    #[test]
    fn f1_fog_mix() {
        let keys = [
            FogKey { elevation: 65.0, density: 0.000891, vgradient: 0.008, offset: 0.0 },
            FogKey { elevation: 75.0, density: 0.000910, vgradient: 0.008, offset: 139.6 },
            FogKey { elevation: 89.0, density: 0.000910, vgradient: 0.008, offset: 139.6 },
        ];
        let f = mix_fog(&keys, 78.75).unwrap();
        assert!((f.density - 0.000910).abs() < 1e-7);
        assert_eq!(f.vgradient, 0.008);
        let mid = mix_fog(&keys, 70.0).unwrap();
        assert!((mid.density - 0.0009005).abs() < 1e-7);
    }

    // sky-weather-complete 1 T6 / SW-2: Barstow and LA HQ worked examples (measured).
    #[test]
    fn t6_barstow_lambert() {
        let (lat, lon) = map_to_lat_lon(-95851.8, 12555.4);
        assert!((lat - 34.8049).abs() < 0.002 && (lon + 116.8659).abs() < 0.002, "{lat} {lon}");
        assert_eq!((format!("{lat:.2}"), format!("{lon:.2}")), ("34.80".into(), "-116.87".into()));
        let (lat, lon) = map_to_lat_lon(-102952.0, 16883.0);
        assert!((lat - 33.7639).abs() < 0.002 && (lon + 118.1272).abs() < 0.002, "{lat} {lon}");
    }
}
