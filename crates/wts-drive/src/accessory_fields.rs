//! Truck accessory data fields: the settled rules of `truck-accessory-fields.md`.
//!
//! Pure functions, no state: chassis post-load clamps (section 1), wheel pose
//! by `axle_suspension_type` (1.2) and the truck-trailer collision switch
//! (1.3). The callers (`truck.rs`, `trailer.rs`, `wheels.rs`) are other
//! workers' files; the hooks they need are named in the lane report.
//!
//! `cog_height` is not here: q-mass owns it in `mass.rs` (TODO: call that once both land).
//! Open: nothing of the spec is left out except render-only fields and the
//! per-array rules that are `[code]` only (listed in section 1, implemented below).

/// Wheel suspension kind, `axle_suspension_type[]` after the post-load rule
/// (section 1): an unknown token becomes `Macpherson`; an array of the wrong
/// length is dropped (use [`AxleSuspension::None`] for every axle then).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxleSuspension {
    /// Empty array or `simple`: no pose shift.
    None,
    Solid,
    Wishbone,
    Macpherson,
}

impl AxleSuspension {
    /// Section 1: tokens `solidaxle`, `wishbone`, `simple`, `macpherson`;
    /// anything else becomes `macpherson`.
    pub fn from_token(t: &str) -> Self {
        match t {
            "solidaxle" => Self::Solid,
            "wishbone" => Self::Wishbone,
            "simple" => Self::None,
            _ => Self::Macpherson,
        }
    }
}

/// Which side of the axle the wheel is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Section 1.2: the wheel frame's sideways shift and turn from suspension
/// travel. Moves only the drawn wheel and telemetry, never the contact ray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelPose {
    /// Inward shift (left wheel: x - d, right wheel: x + d).
    pub d: f32,
    /// Turn angle in radians (left wheel +, right wheel -, already signed).
    pub turn: f32,
}

impl WheelPose {
    /// Quaternion x lane and w lane of the turn.
    pub fn quat_xw(&self) -> (f32, f32) {
        ((self.turn * 0.5).sin(), (self.turn * 0.5).cos())
    }

    /// Lateral position of the wheel frame for a base x.
    pub fn x(&self, base: f32, side: Side) -> f32 {
        match side {
            Side::Left => base - self.d,
            Side::Right => base + self.d,
        }
    }
}

/// `s` spring position 0..1 of this wheel, `s_other` the axle's other wheel
/// (used by the solid axle only), `t` residual travel, `w` half track.
pub fn wheel_pose(kind: AxleSuspension, side: Side, s: f32, s_other: f32, t: f32, w: f32) -> WheelPose {
    let u = (2.0 * s - 1.0) * t;
    let sign = match side {
        Side::Left => 1.0,
        Side::Right => -1.0,
    };
    match kind {
        AxleSuspension::None => WheelPose { d: 0.0, turn: 0.0 },
        AxleSuspension::Solid => {
            let (sl, sr) = match side {
                Side::Left => (s, s_other),
                Side::Right => (s_other, s),
            };
            let a = ((t * (sl + sr - 1.0) - u) / w).clamp(-1.0, 1.0).asin();
            WheelPose { d: w * (1.0 - a.cos()), turn: sign * a }
        }
        AxleSuspension::Wishbone | AxleSuspension::Macpherson => {
            let h = 0.6 * w;
            let a = ((-0.15 * h - u) / h).clamp(-1.0, 1.0).asin();
            let turn = if kind == AxleSuspension::Macpherson { sign * (-u / (3.0 * w)).clamp(-1.0, 1.0).asin() } else { 0.0 };
            WheelPose { d: h * (1.0 - a.cos()), turn }
        }
    }
}

/// Section 1 `master_collision_angle`: degrees to radians; below 0 or above
/// 180 gives 90 first.
pub fn master_collision_angle(deg: f32) -> f32 {
    let d = if !(0.0..=180.0).contains(&deg) { 90.0 } else { deg };
    d.to_radians()
}

/// Section 1.3: the articulation angle `2 * acos|w|` of the trailer body
/// relative to the truck body; `w` is the relative quaternion's scalar lane
/// and `norm` its length.
pub fn articulation_angle(w: f32, norm: f32) -> f32 {
    2.0 * (w / norm).abs().min(1.0).acos()
}

/// Section 1.3: the stored bit `B` = (angle > limit). Collisions between the
/// truck and trailer bodies are ON exactly when `B` is true.
pub fn articulation_collides(angle: f32, limit: f32) -> bool {
    angle > limit
}

/// Section 1.3: one frame of the switch. Returns the new stored bit and
/// `Some(collide)` when the hook joint must be told (bit changed).
pub fn articulation_switch(stored: bool, w: f32, norm: f32, limit: f32) -> (bool, Option<bool>) {
    let b = articulation_collides(articulation_angle(w, norm), limit);
    (b, (b != stored).then_some(b))
}

/// Chassis weight-distribution type (enum order of section 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChassisType {
    Truck = 0,
    Semitrailer = 1,
    Trailer = 2,
    Spreader = 3,
    Perimeter = 4,
}

/// Section 1: a non-empty `powered_axle[]` with `powered_trailer` false types
/// the chassis `truck`.
pub fn chassis_type(declared: ChassisType, powered_axle_present: bool, powered_trailer: bool) -> ChassisType {
    if powered_axle_present && !powered_trailer { ChassisType::Truck } else { declared }
}

/// Section 1 `max_steering_angle`: truck 0 or above 70 gives 40; other
/// types 0 or above 85 gives 50.
pub fn max_steering_angle(t: ChassisType, v: f32) -> f32 {
    if t == ChassisType::Truck {
        if v == 0.0 || v > 70.0 { 40.0 } else { v }
    } else if v == 0.0 || v > 85.0 {
        50.0
    } else {
        v
    }
}

/// Section 1 `cog_cargo_mass_max`: below the minimum, set to the minimum.
pub fn cog_cargo_mass_max(min: f32, max: f32) -> f32 {
    if max < min { min } else { max }
}

/// Section 1 `caster_angle`: outside -20..20 gives 3.0.
pub fn caster_angle(v: f32) -> f32 {
    if (-20.0..=20.0).contains(&v) { v } else { 3.0 }
}

/// Section 1 `sway_bar_stiffness`: outside 0..10 gives 1.0.
pub fn sway_bar_stiffness(v: f32) -> f32 {
    if (0.0..=10.0).contains(&v) { v } else { 1.0 }
}

/// Section 1 joint limits: above 90 becomes -1; 0..90 and negatives kept.
pub fn joint_limit(v: f32) -> f32 {
    if v > 90.0 { -1.0 } else { v }
}

/// Section 1 `steerable_axle[]`: steered wheels = 2 per entry that is not
/// `false`; with no entries a truck-typed chassis counts 2, else 0.
pub fn steered_wheels(entries: &[bool], t: ChassisType) -> u32 {
    if entries.is_empty() {
        if t == ChassisType::Truck { 2 } else { 0 }
    } else {
        2 * entries.iter().filter(|&&e| e).count() as u32
    }
}

/// Section 1 `suspension_class`: `bus`, `standard`, `sport` kept; anything
/// else becomes `heavy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuspensionClass {
    Heavy,
    Bus,
    Standard,
    Sport,
}

impl SuspensionClass {
    pub fn from_token(t: &str) -> Self {
        match t {
            "bus" => Self::Bus,
            "standard" => Self::Standard,
            "sport" => Self::Sport,
            _ => Self::Heavy,
        }
    }
}

/// Section 1.1 needle easing: move toward `target` by at most `rate * dt`;
/// land on it when the gap is no larger than the step.
pub fn ease_needle(current: f32, target: f32, rate: f32, dt: f32) -> f32 {
    let step = rate * dt;
    let gap = target - current;
    if gap.abs() <= step { target } else { current + step * gap.signum() }
}

/// Air needle rate, bar per second.
pub const AIR_NEEDLE_RATE: f32 = 7.0;
/// Voltage needle rate, volts per second.
pub const VOLT_NEEDLE_RATE: f32 = 5.0;
/// Voltage needle target with the instrument-power flag off.
pub const VOLT_OFF_TARGET: f32 = 9.0;
/// Psi per bar for imperial display.
pub const PSI_PER_BAR: f32 = 14.5;

/// Section 1.1 air needle targets `(service, parking, brake application)` in
/// bar; all 0 with the instrument-power flag off.
pub fn air_needle_targets(tank_bar: f32, service: f32, parking: f32, service_brake: f32, powered: bool) -> (f32, f32, f32) {
    if !powered {
        return (0.0, 0.0, 0.0);
    }
    let s = service * tank_bar;
    (s, parking * tank_bar, (6.5 * service_brake).min(s))
}

/// Section 1.1 voltage needle target.
pub fn volt_needle_target(nominal: f32, battery: f32, powered: bool) -> f32 {
    if powered { battery * nominal } else { VOLT_OFF_TARGET }
}

/// Section 1.1: the air model runs only with a positive tank pressure.
pub fn air_model_enabled(tank_bar: f32) -> bool {
    tank_bar > 0.0
}

/// Section 1 `axle_suspension_type[]`: non-empty with a length other than
/// the axle count: dropped (empty). Unknown tokens become `macpherson`.
pub fn axle_suspension_types(tokens: &[&str], axles: usize) -> Vec<AxleSuspension> {
    if !tokens.is_empty() && tokens.len() != axles {
        return Vec::new();
    }
    tokens.iter().map(|t| AxleSuspension::from_token(t)).collect()
}

/// Section 1 `suspension_damping_factor[]`: wrong length, or any entry
/// outside 0..2: whole array dropped.
pub fn damping_factors(v: &[f32], axles: usize) -> Vec<f32> {
    if v.len() != axles || v.iter().any(|x| !(0.0..=2.0).contains(x)) { Vec::new() } else { v.to_vec() }
}

/// Section 1 `brake_rotor_diameter[]`: wrong length, or any entry <= 0 or
/// > 0.6: whole array dropped.
pub fn brake_rotor_diameters(v: &[f32], axles: usize) -> Vec<f32> {
    if v.len() != axles || v.iter().any(|&x| x <= 0.0 || x > 0.6) { Vec::new() } else { v.to_vec() }
}

/// Section 1 `disc_brake[]`: wrong length: dropped.
pub fn disc_brakes(v: &[bool], axles: usize) -> Vec<bool> {
    if v.len() != axles { Vec::new() } else { v.to_vec() }
}

/// Section 1 `axle_model_sliding_limits`: a pair other than (0,0) needs axle
/// models (else zeroed); first forced <= 0 and second >= 0 by flipping signs;
/// second smaller than first: zeroed.
pub fn sliding_limits(pair: (f32, f32), has_axle_models: bool) -> (f32, f32) {
    if pair == (0.0, 0.0) || !has_axle_models {
        return (0.0, 0.0);
    }
    let a = if pair.0 > 0.0 { -pair.0 } else { pair.0 };
    let b = if pair.1 < 0.0 { -pair.1 } else { pair.1 };
    if b < a { (0.0, 0.0) } else { (a, b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHEELPOSE: &str = include_str!("accessory_data/accfield-wheelpose.tsv");
    const MASTERCOL: &str = include_str!("accessory_data/accfield-mastercol.tsv");
    const CHASSIS: &str = include_str!("accessory_data/accfield-chassis.tsv");

    fn rows(t: &str) -> impl Iterator<Item = Vec<f32>> + '_ {
        t.lines().skip(1).map(|l| l.split('\t').map(|c| c.parse::<f32>().unwrap_or(f32::NAN)).collect())
    }

    fn close(a: f32, b: f32, what: &str, row: &[f32]) {
        assert!((a - b).abs() <= 2e-6, "{what}: got {a} want {b} in row {row:?}");
    }

    // The proof file names the type by token: derived by hashing the type names
    // the spec lists (section 1) with the repo token function.
    fn kind_of(tok: &str) -> AxleSuspension {
        let t: u64 = tok.parse().unwrap();
        ["solidaxle", "wishbone", "simple", "macpherson"]
            .into_iter()
            .find(|n| wts_formats::token(n) == t)
            .map(AxleSuspension::from_token)
            .unwrap_or_else(|| panic!("token {t} is none of the four type names"))
    }

    #[test]
    fn s1_2_wheel_pose_oracle_rows() {
        let mut n = 0;
        for l in WHEELPOSE.lines().skip(1) {
            let c: Vec<&str> = l.split('\t').collect();
            let f: Vec<f32> = c.iter().map(|x| x.parse().unwrap()).collect();
            let kind = kind_of(c[1]);
            let (side, s, so) = if f[0] == 0.0 { (Side::Left, f[2], f[3]) } else { (Side::Right, f[3], f[2]) };
            let p = wheel_pose(kind, side, s, so, f[4], f[5]);
            // o0 is the wheel x lane, o16 the quaternion x lane, o28 its w lane.
            close(p.x(0.5, side), f[10], "x", &f);
            let (qx, qw) = p.quat_xw();
            close(qx, f[14], "qx", &f);
            close(qw, f[17], "qw", &f);
            n += 1;
        }
        assert_eq!(n, 49);
    }

    #[test]
    fn s1_2_simple_and_empty_do_not_shift() {
        let p = wheel_pose(AxleSuspension::from_token("simple"), Side::Left, 1.0, 0.0, 0.1, 1.0);
        assert_eq!(p, WheelPose { d: 0.0, turn: 0.0 });
    }

    #[test]
    fn s1_2_unknown_token_is_macpherson() {
        assert_eq!(AxleSuspension::from_token("airbag"), AxleSuspension::Macpherson);
    }

    #[test]
    fn s1_2_macpherson_rotation_is_mirrored() {
        let l = wheel_pose(AxleSuspension::Macpherson, Side::Left, 0.0, 0.5, 0.1, 1.0);
        let r = wheel_pose(AxleSuspension::Macpherson, Side::Right, 0.0, 0.5, 0.1, 1.0);
        assert_eq!(l.turn, -r.turn);
        assert!((l.turn - (0.1f32 / 3.0).asin()).abs() < 1e-7);
    }

    #[test]
    fn s1_3_mastercol_oracle_rows() {
        let mut n = 0;
        for r in rows(MASTERCOL) {
            let (w, s, lim, flag0, after) = (r[0], r[1], r[2], r[3] != 0.0, r[4] != 0.0);
            let _ = s;
            let (b, call) = articulation_switch(flag0, w, 1.0, lim);
            assert_eq!(b, after, "row {r:?}");
            assert_eq!(call.is_some(), flag0 != after, "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 12);
    }

    #[test]
    fn s1_3_default_limit_collides_past_right_angle() {
        let lim = master_collision_angle(90.0);
        assert!(!articulation_collides(89f32.to_radians(), lim));
        assert!(articulation_collides(91f32.to_radians(), lim));
    }

    #[test]
    fn s1_3_master_collision_angle_clamp() {
        assert_eq!(master_collision_angle(180.0), 3.1415927);
        assert_eq!(master_collision_angle(181.0), 1.5707964);
        assert_eq!(master_collision_angle(-1.0), 1.5707964);
        assert_eq!(master_collision_angle(45.0), 0.7853982);
    }

    #[test]
    fn s1_chassis_post_load_oracle_rows() {
        let mut n = 0;
        for r in rows(CHASSIS) {
            let ty = |v: f32| match v as i32 {
                0 => ChassisType::Truck,
                1 => ChassisType::Semitrailer,
                _ => ChassisType::Trailer,
            };
            // inputs: type nsteer maxst cogh cmin cmax caster sway yaw pit rol mca phys axm pwr
            let t = chassis_type(ty(r[0]), r[13] != 0.0, r[14] != 0.0);
            // outputs from column 15: maxst cogh cmin cmax caster sway yaw pit rol mca type steered
            close(max_steering_angle(t, r[2]), r[15], "maxst", &r);
            close(cog_cargo_mass_max(r[4], r[5]), r[18], "cmax", &r);
            close(caster_angle(r[6]), r[19], "caster", &r);
            close(sway_bar_stiffness(r[7]), r[20], "sway", &r);
            close(joint_limit(r[8]), r[21], "yaw", &r);
            close(joint_limit(r[9]), r[22], "pit", &r);
            close(joint_limit(r[10]), r[23], "rol", &r);
            close(master_collision_angle(r[11]), r[24], "mca", &r);
            assert_eq!(t as i32, r[25] as i32, "type {r:?}");
            assert_eq!(steered_wheels(&[], t) as f32, r[26], "steered {r:?}");
            n += 1;
        }
        assert_eq!(n, 32);
    }

    #[test]
    fn s1_suspension_class_tokens() {
        assert_eq!(SuspensionClass::from_token("bus"), SuspensionClass::Bus);
        assert_eq!(SuspensionClass::from_token("standard"), SuspensionClass::Standard);
        assert_eq!(SuspensionClass::from_token("sport"), SuspensionClass::Sport);
        assert_eq!(SuspensionClass::from_token("12345"), SuspensionClass::Heavy);
    }

    #[test]
    fn s1_1_needle_easing_and_targets() {
        assert_eq!(ease_needle(0.0, 8.5, 7.0, 0.5), 3.5);
        assert_eq!(ease_needle(8.0, 8.5, 7.0, 0.5), 8.5);
        assert_eq!(ease_needle(9.0, 0.0, 5.0, 1.0), 4.0);
        assert_eq!(air_needle_targets(8.5, 1.0, 0.5, 0.5, true), (8.5, 4.25, 3.25));
        assert_eq!(air_needle_targets(8.5, 1.0, 0.5, 0.5, false), (0.0, 0.0, 0.0));
        assert_eq!(volt_needle_target(12.0, 1.0, true), 12.0);
        assert_eq!(volt_needle_target(12.0, 1.0, false), 9.0);
        assert!(!air_model_enabled(0.0) && air_model_enabled(8.5));
    }

    #[test]
    fn s1_array_drop_rules() {
        assert!(axle_suspension_types(&["wishbone"], 3).is_empty());
        assert_eq!(axle_suspension_types(&["x", "simple"], 2), vec![AxleSuspension::Macpherson, AxleSuspension::None]);
        assert!(damping_factors(&[0.5, 2.1], 2).is_empty());
        assert_eq!(damping_factors(&[0.0, 2.0], 2).len(), 2);
        assert!(brake_rotor_diameters(&[0.3, 0.61], 2).is_empty());
        assert!(brake_rotor_diameters(&[0.3, 0.0], 2).is_empty());
        assert_eq!(brake_rotor_diameters(&[0.3, 0.6], 2).len(), 2);
        assert!(disc_brakes(&[true], 2).is_empty());
    }

    #[test]
    fn s1_sliding_limits() {
        assert_eq!(sliding_limits((0.0, 0.0), true), (0.0, 0.0));
        assert_eq!(sliding_limits((0.2, -0.3), false), (0.0, 0.0));
        assert_eq!(sliding_limits((0.2, -0.3), true), (-0.2, 0.3));
    }
}
