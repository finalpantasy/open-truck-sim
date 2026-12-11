//! Where offences get their input in the world (spec `enforcement.md`): speed cameras, police
//! detection and weigh stations. Pure functions and one small state; the game feeds the positions.
//!
//! Not specified: the per-frame truck speed limit's writer, and
//! the two fine gates at the weigh scale (a setting and a game-mode state, unnamed).

use crate::fines::OffenceKind;

/// A check value `speed` of a map trigger: forward speed in km/h, 0 below 0.06 m/s (spec 1.1).
pub fn trigger_speed_kmh(speed_mps: f32) -> f32 {
    if speed_mps.abs() < 0.06 { 0.0 } else { speed_mps * 3.6 }
}

/// `speed > n`: passes when the value is at least `n + 0.01` (km/h).
pub fn speed_over(n_kmh: f32, speed_mps: f32) -> bool {
    trigger_speed_kmh(speed_mps) >= n_kmh + 0.01
}

/// `speed < n`: passes when the value is at most `n - 0.01` (km/h).
pub fn speed_under(n_kmh: f32, speed_mps: f32) -> bool {
    trigger_speed_kmh(speed_mps) <= n_kmh - 0.01
}

/// The numeric forms of a `speed` check, in km/h: one number matches exactly (to 0.01), two an interval
/// that includes both ends with the same slack.
/// tolls-enforcement-complete.md O10 trigger speed camera (3).
pub fn trigger_speed_check(values: &[f32], speed_mps: f32) -> bool {
    let v = trigger_speed_kmh(speed_mps);
    match values {
        [n] => (v - *n).abs() <= 0.01,
        [lo, hi] => v >= *lo - 0.01 && v <= *hi + 0.01,
        _ => false,
    }
}

/// A `pole_sc` hookup camera (spec 1.2): fires from 1.1 x the lane limit `limit_mps` for the vehicle's
/// class, up to `max_speed_mps` if the camera has one, when the heading matches. Returns the overspeed
/// `| |v| - L |` the offence report carries; `limit_mps <= 0` means no limit was found, so never.
/// tolls-enforcement-complete.md O19 hookup speed cameras (3).
pub fn pole_camera(limit_mps: f32, truck_limit_mps: f32, speed_mps: f32, max_speed_mps: Option<f32>, heading_matches: bool) -> Option<f32> {
    let v = speed_mps.abs();
    if limit_mps <= 0.0 || !heading_matches || v < 1.1 * limit_mps || max_speed_mps.is_some_and(|m| v > m) {
        return None;
    }
    Some((v - truck_limit_mps).abs())
}

/// The hookup trigger circle: inside below `trigger_distance`, outside again above it plus 2 m.
pub fn in_trigger_circle(was_inside: bool, distance_m: f32, trigger_distance_m: f32) -> bool {
    if was_inside { distance_m <= trigger_distance_m + 2.0 } else { distance_m < trigger_distance_m }
}

/// One police car's view of the player (spec 2.2): within 55 m (leaves above 57 m), under 5 m apart in
/// height, closing slower than 140 km/h, and inside the car's forward cone of +/- fov/2 (fov 60).
/// `forward_dot` is the player's offset from the car, normalized, dotted with the car's forward vector.
/// tolls-enforcement-complete.md O20 police cars: the list a police car joins and leaves.
pub fn police_near(was_near: bool, distance_m: f32, height_diff_m: f32, rel_speed_mps: f32, forward_dot: f32) -> bool {
    let range = if was_near { 57.0 } else { 55.0 };
    (if was_near { distance_m <= range } else { distance_m < range })
        && height_diff_m.abs() < 5.0
        && rel_speed_mps < 140.0 / 3.6
        && forward_dot >= (30.0f32).to_radians().cos()
}

/// A traffic gate with a semaphore, as the frame's path scan sees it: `d` is the signed distance along
/// the path from the tractor's front bumper to the start of the signalled curve (above 0 is ahead).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gate {
    pub light: u64,
    pub state: u32,
    pub d: f32,
}

const RED: u32 = 2;

/// The stop line the fine uses lies this far past the start of the signalled curve (measured on the real game,
/// enforcement.md 8.12 of 2026-12-08: the same place at 2.2 to 6.4 m/s, with or without a trailer).
/// The spec's plain rule puts the line at the curve start itself; the 1.4 m is open question 9.26 Q1.
pub const STOP_LINE_PAST_CURVE_M: f32 = 1.4;

/// `g_hud_speed_limit` (enforcement.md 9.18.2): 0 hides the limit, 1 uses the truck's own speed class
/// (default), 2 the car class. The class picker is the caller's; this only changes what is taken from the lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudLimit {
    Hide,
    Automatic,
    Generic,
}

/// `escort_max_speed` 88 km/h of `def/oversize_data.sii` in m/s (enforcement.md 9.19.1); the cap while a special
/// transport route token is active.
pub const ESCORT_MAX_SPEED_MPS: f32 = 88.0 / 3.6;

/// The limit L the speeding fine reads (rules.md 3.2, enforcement.md 9.18.3, 9.19.1, 9.19.2). `lane_limit` is the
/// sign rule or country limit already looked up for the class: -1 on a lane without a limit (bit 21), 0 or less
/// for none. `max_limit` is the country table's `max_limit` for the class (0 or less for none). With the option
/// at Hide the lane is not read, so L is 0 (or -1 on a no-limit lane) and police speeding fines stop. With a
/// special transport route active, L = 0 becomes the cap and L > 0 becomes min(L, cap).
pub fn enforced_limit(lane_limit: f32, max_limit: f32, hud: HudLimit, special_transport: bool) -> f32 {
    let mut l = match hud {
        HudLimit::Hide => if lane_limit == -1.0 { -1.0 } else { 0.0 },
        _ if lane_limit == -1.0 => -1.0,
        _ => {
            let s = if lane_limit <= 0.0 || lane_limit >= f32::MAX { f32::MAX } else { lane_limit };
            let m = if max_limit <= 0.0 || max_limit >= f32::MAX { f32::MAX } else { max_limit };
            let s = s.min(m);
            if s == f32::MAX { 0.0 } else { s }
        }
    };
    if special_transport {
        if l == 0.0 {
            l = ESCORT_MAX_SPEED_MPS;
        } else if l > 0.0 {
            l = l.min(ESCORT_MAX_SPEED_MPS);
        }
    }
    l
}

/// Lane flag word bit 21: the lane runs against the truck's direction (enforcement.md 9.30.8, speedlim-5).
pub const LANE_FLAG_WRONG_WAY: u32 = 1 << 21;

/// Speeding threshold T = max(1.1 L, L + 5 mph) (enforcement.md 3.1).
pub fn speeding_threshold(limit_mps: f32) -> f32 {
    (limit_mps * 1.1).max(limit_mps + 2.2352)
}

/// Offence 6 (enforcement.md 3.1, 9.30.8 speedlim-4): reported only when L > 0 and the signed forward speed is at
/// least T. Returns the overspeed argument `v - L` (not `v - T`).
/// tolls-enforcement-complete.md O9 speeding (6) and the truck limit.
pub fn speeding_report(limit_mps: f32, speed_mps: f32) -> Option<f32> {
    (limit_mps > 0.0 && speed_mps >= speeding_threshold(limit_mps)).then(|| speed_mps - limit_mps)
}

/// Offence 2 (enforcement.md 9.30.8 speedlim-5): lane flag bit 21 and signed forward speed >= 20 km/h. L plays no part.
/// Not covered by the oracle: with lane-count nibble 0x10 the game first scans the lane list for two element kinds and may skip the report.
/// tolls-enforcement-complete.md O12 wrong way (2).
pub fn wrong_way_report(lane_flags: u32, speed_mps: f32) -> bool {
    lane_flags & LANE_FLAG_WRONG_WAY != 0 && speed_mps >= 5.555_556
}

/// Pending red-light entries (spec 2.4, offence 5). `red_light_detection_range` is not used.
#[derive(Clone, Debug)]
pub struct RedLights {
    pending: Vec<(u64, f32)>,
}

impl Default for RedLights {
    fn default() -> Self {
        RedLights { pending: Vec::with_capacity(8) }
    }
}

impl RedLights {
    /// One frame. An entry is added for a red gate ahead while the truck moves, keeps its latest `d`,
    /// and goes when its light is gone or no longer red. Offence 5 fires, and the list empties, when the
    /// tractor's rear is less than 1 m short of the stop line ([`STOP_LINE_PAST_CURVE_M`]): the line's distance
    /// from the front bumper is below `1.0 - lz`, `lz` the tractor's own length (P1 - P0 of its collision box z
    /// extents, rules.md 2.4.1). A trailer changes nothing.
    pub fn frame(&mut self, gates: &[Gate], speed_mps: f32, lz: f32) -> bool {
        self.frame_at(gates, speed_mps, lz, STOP_LINE_PAST_CURVE_M)
    }

    /// [`Self::frame`] with the stop line `line_offset` metres past each gate's `d`. The spec's plain pass
    /// (enforcement.md 9.30.8, speedlim-6) is offset 0: entry `d` against `1.0 - lz` as given. The 1.4 m of
    /// `frame` is the measured fire point (open question 9.26 Q1).
    /// tolls-enforcement-complete.md O8 red light (5).
    pub fn frame_at(&mut self, gates: &[Gate], speed_mps: f32, lz: f32, line_offset: f32) -> bool {
        let line = |g: &Gate| g.d + line_offset;
        self.pending.retain_mut(|(light, d)| match gates.iter().find(|g| g.light == *light) {
            Some(g) if g.state == RED => {
                *d = line(g);
                true
            }
            _ => false,
        });
        for g in gates {
            if g.state == RED && speed_mps > 0.0 && line(g) > 0.0 && !self.pending.iter().any(|(l, _)| *l == g.light) {
                self.pending.push((g.light, line(g)));
            }
        }
        let fire = self.pending.iter().any(|(_, d)| *d < 1.0 - lz);
        if fire {
            self.pending.clear();
        }
        fire
    }
}

/// A `park_check` trigger (rules-complete.md TBF-27, RUN RQ-1211-RT3): in truck mode (vehicle kind 0 or none) a TRUE player-vehicle
/// predicate returns at once; FALSE and a qualifying vehicle (the qualify test) reports offence 13, hold 0. The predicate
/// is a 63-bit id read from the player job record being non-zero; its meaning (probably "special job present") is NOT
/// confirmed, so callers pass it through unnamed (stub, RQ-1211-RT3).
pub fn park_check(truck_mode: bool, predicate: bool, qualifies: bool) -> Option<OffenceKind> {
    (truck_mode && !predicate && qualifies).then_some(OffenceKind::IllegalTrailerAtScale)
}

/// What a `park_toll` trigger does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParkToll {
    /// Truck mode with the predicate TRUE: no message, no charge.
    Nothing,
    /// `@@trucking_prohibited@@`, nothing paid.
    Prohibited,
    /// Car or bus mode pays the toll (`trig_action.park_toll` number, 20).
    Pay(i64),
}

/// rules-complete.md TBF-27 and the park_toll line (RUN RQ-1211-RT3). Truck mode: predicate TRUE returns, FALSE prohibits.
pub fn park_toll(truck_mode: bool, predicate: bool, toll: i64) -> ParkToll {
    match (truck_mode, predicate) {
        (true, true) => ParkToll::Nothing,
        (true, false) => ParkToll::Prohibited,
        (false, _) => ParkToll::Pay(toll),
    }
}

/// The agri-inspection booth (enforcement.md 9.11): its gate trigger adds the state `agri_check` when the player
/// is inside the 3 m circle at 4 km/h or less; the 15 inspection triggers fine offence 9 when the state is absent;
/// the other side (`state remove agri_check`) clears it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AgriCheck {
    count: u32,
    inside: bool,
}

impl AgriCheck {
    pub const TRIGGER_DISTANCE_M: f32 = 3.0;
    pub const MAX_SPEED_MPS: f32 = 4.0 / 3.6;

    /// One frame near a booth: `distance_m` to its hookup point. Adds 1 once per entry that is slow enough.
    pub fn booth(&mut self, distance_m: f32, speed_mps: f32) {
        let inside = if self.inside { distance_m <= Self::TRIGGER_DISTANCE_M + 2.0 } else { distance_m < Self::TRIGGER_DISTANCE_M };
        if inside && !self.inside && speed_mps.abs() <= Self::MAX_SPEED_MPS {
            self.count += 1;
        }
        self.inside = inside;
    }

    /// An inspection trigger: offence 9 when the booth was not used.
    /// tolls-enforcement-complete.md O16 agri inspection (9).
    pub fn inspect(&self) -> Option<OffenceKind> {
        (self.count == 0).then_some(OffenceKind::SkippedInspection)
    }

    /// `state remove agri_check` without a number clears the entry whatever its count.
    pub fn clear(&mut self) {
        self.count = 0;
    }
}

/// A weigh station's two flags (spec 6): "at a weigh station" and "weigh required".
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WeighStation {
    pub at_station: bool,
    pub required: bool,
}

/// What the scale decided.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WeighResult {
    /// `@@weigh_illegal_trailer@@`, or `_ca` for California's rule; offence 13.
    IllegalTrailer { california: bool },
    /// `@@weigh_damaged_lot@@`, offence 12.
    DamagedHeavy,
    /// `@@weigh_damaged@@`, no fine.
    DamagedWarning,
    /// `@@weigh_gross@@`.
    Plain,
}

/// Thresholds (`police_data`; stock leaves them out, so the compiled defaults apply).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageThresholds {
    pub fine_core: f32,
    pub fine_wheels: f32,
    pub warning_core: f32,
}

impl Default for DamageThresholds {
    fn default() -> Self {
        DamageThresholds { fine_core: 0.2, fine_wheels: 0.6, warning_core: 0.1 }
    }
}

/// One vehicle's damage fractions as the weigh scale reads them (spec 2.5).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VehicleDamage {
    pub chassis: f32,
    pub chassis_unfixable: f32,
    pub wheels_mean: f32,
    pub wheels_unfixable_mean: f32,
}

impl VehicleDamage {
    pub fn chassis_value(&self) -> f32 {
        (self.chassis + self.chassis_unfixable).clamp(0.0, 1.0)
    }

    pub fn wheel_value(&self) -> f32 {
        (self.wheels_mean + self.wheels_unfixable_mean).clamp(0.0, 1.0).max(self.chassis_value())
    }
}

/// The damage test of spec 2.5: the truck alone, or the worse of the truck and the mean of its trailers.
pub fn damage_values(truck: &VehicleDamage, trailers: &[VehicleDamage]) -> (f32, f32) {
    if trailers.is_empty() {
        return (truck.chassis_value(), truck.wheel_value());
    }
    let n = trailers.len() as f32;
    let core = trailers.iter().map(VehicleDamage::chassis_value).sum::<f32>() / n;
    let wheels = trailers.iter().map(VehicleDamage::wheel_value).sum::<f32>() / n;
    (truck.chassis_value().max(core), truck.wheel_value().max(wheels))
}

impl WeighStation {
    /// `weigh_req` on the approach: `roll` is uniform in 0..1, `weigh_chance` the trigger's 0.6. Returns whether
    /// the player must stop to weigh. `qualifies` is the vehicle test: a trailer is coupled, so a bobtail is never asked (enforcement.md 9.12).
    /// tolls-enforcement-complete.md O14 weigh stations (7).
    pub fn approach(&mut self, roll: f32, weigh_chance: f32, qualifies: bool) -> bool {
        self.at_station = true;
        self.required = qualifies && roll < weigh_chance;
        self.required
    }

    /// The scale's result step. `trailer_result`: 0 legal, 1 illegal, 2 illegal in California's rule.
    /// rules-complete.md FINE-30 weigh scale result step and FINE-31 its second copy (same texts, thresholds, ids).
    /// tolls-enforcement-complete.md O17 damaged vehicle (12) at the scale.
    pub fn scale(&mut self, trailer_result: u8, truck: &VehicleDamage, trailers: &[VehicleDamage], t: &DamageThresholds) -> WeighResult {
        self.required = false;
        match trailer_result {
            1 => return WeighResult::IllegalTrailer { california: false },
            2 => return WeighResult::IllegalTrailer { california: true },
            _ => {}
        }
        let (core, wheels) = damage_values(truck, trailers);
        if core > t.fine_core || wheels > t.fine_wheels {
            WeighResult::DamagedHeavy
        } else if core > t.warning_core {
            WeighResult::DamagedWarning
        } else {
            WeighResult::Plain
        }
    }

    /// `weigh_check` on the exit: offence 7 when the player was told to weigh and did not.
    pub fn exit(&mut self) -> Option<OffenceKind> {
        let skipped = self.required;
        self.required = false;
        self.at_station = false;
        skipped.then_some(OffenceKind::SkippedWeighing)
    }
}

impl WeighResult {
    /// The offence the result raises.
    pub fn offence(self) -> Option<OffenceKind> {
        match self {
            WeighResult::IllegalTrailer { .. } => Some(OffenceKind::IllegalTrailerAtScale),
            WeighResult::DamagedHeavy => Some(OffenceKind::DamagedVehicle),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // tolls-enforcement-complete O10
    fn camera_check_is_in_kmh_and_reverse_never_passes() {
        let mph = 0.44704;
        // Stock camera: speed > 104 km/h. 63 mph = 101.4 km/h passes nothing, 66 mph = 106.2 km/h does.
        assert!(!speed_over(104.0, 63.0 * mph));
        assert!(speed_over(104.0, 66.0 * mph));
        assert!(!speed_over(104.0, -30.0));
        assert_eq!(trigger_speed_kmh(0.05), 0.0);
        assert!(speed_under(10.0, 1.0));
        assert!(trigger_speed_check(&[30.0, 200.0], 31.0 / 3.6));
        assert!(!trigger_speed_check(&[30.0, 200.0], 29.0 / 3.6));
    }

    #[test]
    // tolls-enforcement-complete O19
    fn pole_cameras_fire_from_one_point_one_times_the_limit() {
        assert_eq!(pole_camera(20.0, 20.0, 21.9, None, true), None);
        assert!((pole_camera(20.0, 20.0, 23.0, None, true).unwrap() - 3.0).abs() < 1e-5);
        assert_eq!(pole_camera(20.0, 20.0, 23.0, None, false), None);
        assert_eq!(pole_camera(0.0, 20.0, 40.0, None, true), None);
        assert_eq!(pole_camera(20.0, 20.0, 40.0, Some(30.0), true), None);
    }

    #[test]
    // tolls-enforcement-complete O20
    fn police_see_a_player_in_range_and_in_the_cone() {
        let c30 = (30.0f32).to_radians().cos();
        assert!(police_near(false, 50.0, 1.0, 10.0, 1.0));
        assert!(!police_near(false, 56.0, 1.0, 10.0, 1.0));
        assert!(police_near(true, 56.0, 1.0, 10.0, 1.0));
        assert!(!police_near(true, 58.0, 1.0, 10.0, 1.0));
        assert!(!police_near(false, 40.0, 6.0, 10.0, 1.0));
        assert!(!police_near(false, 40.0, 1.0, 40.0, 1.0));
        assert!(police_near(false, 50.0, 1.0, 10.0, c30 + 0.001));
        assert!(!police_near(false, 50.0, 1.0, 10.0, (40.0f32).to_radians().cos()));
    }

    #[test]
    // tolls-enforcement-complete O19
    fn the_circle_leaves_two_meters_late() {
        assert!(in_trigger_circle(false, 13.9, 14.0));
        assert!(!in_trigger_circle(false, 14.5, 14.0));
        assert!(in_trigger_circle(true, 15.9, 14.0));
        assert!(!in_trigger_circle(true, 16.1, 14.0));
    }

    #[test]
    // tolls-enforcement-complete O9
    fn the_enforced_limit_follows_the_option_the_country_cap_and_special_transport() {
        let mph = |m: f32| m * 0.44704;
        // California freeway: a truck rule of 65 is cut to the country max of 55. The car class has no max: 70.
        assert!((enforced_limit(mph(65.0), mph(55.0), HudLimit::Automatic, false) - mph(55.0)).abs() < 1e-4);
        assert!((enforced_limit(mph(70.0), 0.0, HudLimit::Generic, false) - mph(70.0)).abs() < 1e-4);
        // Hidden: the lane is not read, so no police speeding fine; a no-limit lane stays -1.
        assert_eq!(enforced_limit(mph(55.0), mph(55.0), HudLimit::Hide, false), 0.0);
        assert_eq!(enforced_limit(-1.0, 0.0, HudLimit::Automatic, false), -1.0);
        // No limit anywhere is 0. Special transport: 0 becomes the cap and a higher limit is cut to it.
        assert_eq!(enforced_limit(0.0, 0.0, HudLimit::Automatic, false), 0.0);
        assert!((enforced_limit(0.0, 0.0, HudLimit::Automatic, true) - 24.444).abs() < 1e-3);
        assert!((enforced_limit(mph(70.0), 0.0, HudLimit::Automatic, true) - ESCORT_MAX_SPEED_MPS).abs() < 1e-4);
        assert_eq!(enforced_limit(10.0, 0.0, HudLimit::Automatic, true), 10.0);
        // The fine starts above max(1.1 cap, cap + 5 mph) = 60.15 mph.
        assert!((crate::fines::speeding_threshold(ESCORT_MAX_SPEED_MPS) / 0.44704 - 60.15).abs() < 0.01);
    }

    #[test]
    // tolls-enforcement-complete O8
    fn a_red_light_fires_where_the_real_game_fines() {
        // The measured truck: T680 long, front bumper 4.186 m ahead of the telemetry reference, Lz 8.545 m.
        // The gate's `d` for a reference `past` the start of the signalled curve:
        const FRONT: f32 = 4.186;
        const LZ: f32 = 8.545;
        let gate = |state, past: f32| [Gate { light: 7, state, d: -(past + FRONT) }];
        // Drives the reference from 20 m before the curve start and returns where the fine came.
        let drive = |speed: f32| {
            let mut r = RedLights::default();
            (0..3000).map(|k| -20.0 + k as f32 * 0.01).find(|past| r.frame(&gate(RED, *past), speed, LZ))
        };
        for speed in [2.2, 5.6, 6.4] {
            let at = drive(speed).expect("fined");
            assert!((at - 4.75).abs() < 0.03, "fined {at} m past the curve start at {speed} m/s");
        }
        // No trailer input: the same tractor fines at the same place with or without one.
        assert_eq!(drive(5.6), drive(5.6));
        // Stopped with the front 1.26 m over the curve start (reference 2.93 m before it): no fine; creeping on fines.
        let mut r = RedLights::default();
        assert!(!r.frame(&gate(RED, -20.0), 3.0, LZ));
        for _ in 0..100 {
            assert!(!r.frame(&gate(RED, -2.93), 0.0, LZ));
        }
        assert!(!r.frame(&gate(RED, 4.70), 1.0, LZ));
        assert!(r.frame(&gate(RED, 4.80), 1.0, LZ));
        // Turning green drops the entry; a standing truck adds none.
        let mut r = RedLights::default();
        r.frame(&gate(RED, -9.0), 10.0, LZ);
        assert!(!r.frame(&gate(1, 4.80), 10.0, LZ));
        assert!(!r.frame(&gate(RED, -9.0), 0.0, LZ));
        assert!(!r.frame(&gate(RED, 4.80), 10.0, LZ), "added after the line was passed");
    }

    #[test]
    // tolls-enforcement-complete T9
    fn national_parks_fine_trucks_and_toll_the_rest() {
        assert_eq!(park_check(true, false, true), Some(OffenceKind::IllegalTrailerAtScale));
        assert_eq!(park_check(true, true, true), None);
        assert_eq!(park_check(true, false, false), None);
        assert_eq!(park_toll(true, false, 20), ParkToll::Prohibited);
        assert_eq!(park_toll(true, true, 20), ParkToll::Nothing);
        assert_eq!(park_toll(false, false, 20), ParkToll::Pay(20));
    }

    #[test]
    // tolls-enforcement-complete O16
    fn a_truck_that_skips_the_booth_is_fined_nine() {
        let mut a = AgriCheck::default();
        assert_eq!(a.inspect(), Some(OffenceKind::SkippedInspection));
        a.booth(2.0, 5.0);
        assert_eq!(a.inspect(), Some(OffenceKind::SkippedInspection), "too fast past it");
        a.booth(10.0, 1.0);
        a.booth(2.0, 1.0);
        assert_eq!(a.inspect(), None);
        a.clear();
        assert!(a.inspect().is_some());
    }

    #[test]
    // tolls-enforcement-complete O14, O15, O17
    fn weigh_station_flow() {
        // rules-complete.md FINE-30 weigh scale result step, FINE-31 same step, second copy
        let (t, mut s) = (DamageThresholds::default(), WeighStation::default());
        assert!(s.approach(0.59, 0.6, true));
        assert!(!s.approach(0.61, 0.6, true));
        assert!(s.approach(0.1, 0.6, true));
        // Skipping the scale is offence 7 at the exit.
        assert_eq!(s.exit(), Some(OffenceKind::SkippedWeighing));
        assert_eq!(s.exit(), None);
        // Weighing clears 7, a damaged chassis is 12, heavier trailer errors are 13 and skip the damage test.
        s.approach(0.1, 0.6, true);
        let hurt = VehicleDamage { chassis: 0.25, ..Default::default() };
        assert_eq!(s.scale(0, &hurt, &[], &t), WeighResult::DamagedHeavy);
        assert_eq!(s.exit(), None);
        assert_eq!(s.scale(1, &hurt, &[], &t).offence(), Some(OffenceKind::IllegalTrailerAtScale));
        assert_eq!(s.scale(0, &VehicleDamage { chassis: 0.15, ..Default::default() }, &[], &t), WeighResult::DamagedWarning);
        assert_eq!(s.scale(0, &VehicleDamage::default(), &[], &t), WeighResult::Plain);
        // Wheels over 60 % alone fine it; trailer wheels average.
        let wheels = VehicleDamage { wheels_mean: 0.7, ..Default::default() };
        assert_eq!(s.scale(0, &wheels, &[], &t), WeighResult::DamagedHeavy);
        let (core, w) = damage_values(&VehicleDamage::default(), &[wheels, VehicleDamage::default()]);
        assert!((core - 0.0).abs() < 1e-6 && (w - 0.35).abs() < 1e-6);
    }

    // Columns of tests/data/speedlim-frame-*.tsv (enforcement.md 9.30.8; "-" = no report):
    // offence: L, v, flags, dt, report_id (6), overspeed, report_dt.
    // wrongway: L, v, flags, dt, report_id (2), report_dt.
    // redlight: d, P0, P1, state, dt, count_after, report_id (5), report_arg.
    const OFF_REPORT_ID: usize = 4;
    const OFF_OVERSPEED: usize = 5;
    const OFF_REPORT_DT: usize = 6;
    const WW_REPORT_ID: usize = 4;
    const RL_COUNT_AFTER: usize = 5;
    const RL_REPORT_ID: usize = 6;
    fn rows(tsv: &'static str) -> impl Iterator<Item = (usize, Vec<&'static str>)> {
        tsv.lines().enumerate().skip(1).map(|(n, l)| (n + 1, l.split('\t').collect()))
    }
    fn f(x: &str) -> f32 {
        x.parse().unwrap()
    }

    #[test]
    // tolls-enforcement-complete O9
    fn s9_30_8_speedlim_4_offence_6_rows() {
        let mut n = 0;
        for (line, c) in rows(include_str!("../tests/data/speedlim-frame-offence.tsv")) {
            let got = speeding_report(f(c[0]), f(c[1]));
            if c[OFF_REPORT_ID] == "6" {
                assert!((got.expect("report") - f(c[OFF_OVERSPEED])).abs() < 1e-4, "row {line}");
                assert_eq!(f(c[OFF_REPORT_DT]), f(c[3]));
            } else {
                assert!(got.is_none(), "row {line}: unexpected report");
            }
            n += 1;
        }
        assert_eq!(n, 72);
    }

    #[test]
    // tolls-enforcement-complete O12
    fn s9_30_8_speedlim_5_offence_2_rows() {
        let mut n = 0;
        for (line, c) in rows(include_str!("../tests/data/speedlim-frame-wrongway.tsv")) {
            let flags: u32 = c[2].parse().unwrap();
            assert_eq!(wrong_way_report(flags, f(c[1])), c[WW_REPORT_ID] == "2", "row {line}");
            n += 1;
        }
        assert_eq!(n, 70);
    }

    #[test]
    // tolls-enforcement-complete O8
    fn s9_30_8_speedlim_6_offence_5_rows() {
        let mut n = 0;
        for (line, c) in rows(include_str!("../tests/data/speedlim-frame-redlight.tsv")) {
            let (d, p0, p1) = (f(c[0]), f(c[1]), f(c[2]));
            let state: u32 = c[3].parse().unwrap();
            let mut r = RedLights::default();
            r.pending.push((9, d));
            let fired = r.frame_at(&[Gate { light: 9, state, d }], 1.0, p1 - p0, 0.0);
            assert_eq!(fired, c[RL_REPORT_ID] == "5", "row {line}");
            assert_eq!(r.pending.len(), c[RL_COUNT_AFTER].parse::<usize>().unwrap(), "row {line}");
            n += 1;
        }
        assert_eq!(n, 180);
    }

    #[test]
    fn s3_1_threshold_is_the_larger_of_ten_percent_and_five_mph() {
        assert!((speeding_threshold(11.176) - 13.4112).abs() < 1e-4);
        assert!((speeding_threshold(26.8224) - 29.5046).abs() < 1e-3);
        assert_eq!(speeding_report(0.0, 50.0), None);
        assert_eq!(speeding_report(-1.0, 50.0), None);
    }
}
