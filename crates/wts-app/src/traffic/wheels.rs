//! AI traffic wheels: layout, left/right variant, pose and spin (spec traffic-complete 27.83 and
//! 27.84w, all [code] unless said otherwise).
//!
//! - Layout (27.83 items 1, 2): wheel locators found by name `wheel_<letter>_<n>` (letters
//!   alphabetical, then number; the first locator of a name counts), only the POSITION is kept,
//!   entries pair up (2i, 2i+1), each pair is made symmetric from its odd member and the pairs
//!   are sorted by z, front first.
//! - Variant (item 3): list index even is `left`, odd is `right`.
//! - Rest pose (item 4): identity, whatever the locator rotates.
//! - Pose (item 5): body * Ry(steer) * Rx(spin).
//! - Steer (item 6): OFF, the angle drawn is 0. Stock steers the frontmost axle by S = the sine of
//!   the yaw from a body heading (a rear point dragged a length L behind the tracked point at the
//!   front axle) to the path tangent at that point. The sim keeps only the path tangent at the model
//!   origin, so there is no body heading to read. Open check in spec 27.84w.
//! - Spin (item 7, 27.84w): -(distance / R) wrapped to 2 pi, R = the z of the wheel model's `bb`
//!   locator. A wheel model with no `bb` locator does not spin.

use std::collections::BTreeMap;

use glam::{Mat3, Vec3};

/// A wheel's orientation on its vehicle before steer and spin. The AI chassis locators carry
/// authoring rotations (27.83 item 4: they never reach the wheel).
pub(super) fn rest_basis() -> Mat3 {
    Mat3::IDENTITY
}

/// One wheel of the layout.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Wheel {
    /// The locator letter (`f` front, `r` rear) and number it was found under.
    pub letter: char,
    pub number: u32,
    pub pos: Vec3,
}

/// The wheel list of a chassis from its `(locator name, position)` rows (27.83 items 1 and 2).
pub(super) fn layout(locators: &[(&str, [f32; 3])]) -> Vec<Wheel> {
    let mut found: BTreeMap<(char, u32), [f32; 3]> = BTreeMap::new();
    for &(name, pos) in locators {
        let mut parts = name.strip_prefix("wheel_").unwrap_or("").split('_');
        let (Some(letter), Some(number)) = (parts.next().and_then(|l| l.chars().next().filter(|c| c.is_ascii_lowercase())), parts.next().and_then(|n| n.parse::<u32>().ok())) else { continue };
        found.entry((letter, number)).or_insert(pos);
    }
    let mut list: Vec<Wheel> = found.into_iter().map(|((letter, number), p)| Wheel { letter, number, pos: Vec3::from_array(p) }).collect();
    for pair in list.chunks_exact_mut(2) {
        let odd = pair[1].pos;
        pair[0].pos = Vec3::new(-odd.x, odd.y, odd.z);
    }
    let mut pairs: Vec<Vec<Wheel>> = list.chunks(2).map(<[Wheel]>::to_vec).collect();
    pairs.sort_by(|a, b| a[0].pos.z.total_cmp(&b[0].pos.z));
    pairs.concat()
}

/// The model variant of list index `i` (27.83 item 3).
pub(super) fn is_left(i: usize) -> bool {
    i % 2 == 0
}

/// A wheel model's rolling radius: the z of its `bb` locator (27.84w), `None` without one.
pub(super) fn radius(locators: &[(&str, [f32; 3])]) -> Option<f32> {
    locators.iter().find(|l| l.0 == "bb").map(|l| l.1[2]).filter(|r| *r > 0.0)
}

/// One wheel's basis: body * rest * Ry(steer) * Rx(spin) (27.83 item 5).
pub(super) fn wheel_basis(body: Mat3, steer: f32, spin: f32) -> Mat3 {
    body * rest_basis() * Mat3::from_rotation_y(steer) * Mat3::from_rotation_x(spin)
}

/// Spin angle after `travelled` meters on a wheel of `radius` (27.83 item 7, forward only).
pub(super) fn spin_angle(travelled: f32, radius: f32) -> f32 {
    (-(travelled / radius)) % std::f32::consts::TAU
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 27.81 item 1 and 27.83 item 4: the axle stays lateral at any spin, whatever yaw a chassis
    /// locator carries (the Kenworth T680 +-90 degrees).
    #[test]
    fn wheel_axle_stays_lateral_whatever_the_locator_rotation() {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let kenworth = glam::Quat::from_xyzw(0.0, h, 0.0, h);
        assert!((kenworth * Vec3::X).x.abs() < 0.01, "the locator turns the axle, which is what must not be applied");
        for spin in [0.0f32, 1.0, -2.5] {
            let axle = wheel_basis(Mat3::IDENTITY, 0.0, spin) * Vec3::X;
            assert!((axle - Vec3::X).length() < 1e-5, "spin {spin}: axle {axle}");
        }
    }

    const T680: [(&str, [f32; 3]); 6] = [
        ("wheel_f_0_0", [-1.0917735, 0.5353756, -2.9562962]),
        ("wheel_f_1_0", [1.0999855, 0.5353756, -2.956251]),
        ("wheel_r_3_0", [0.9433093, 0.5360835, 2.0962243]),
        ("wheel_r_2_0", [-0.94241536, 0.5360835, 2.0966208]),
        ("wheel_r_1_0", [0.9433093, 0.5360835, 3.4407058]),
        ("wheel_r_0_0", [-0.94241536, 0.5360835, 3.4411023]),
    ];

    /// 27.83 items 1 and 2: names by prefix, list order letter then number, pairs symmetric from
    /// the odd member, sorted by z: front first.
    #[test]
    fn t680_layout_is_front_pair_then_rear_pairs_made_symmetric() {
        let w = layout(&T680);
        assert_eq!(w.len(), 6);
        let order: Vec<(char, u32)> = w.iter().map(|w| (w.letter, w.number)).collect();
        assert_eq!(order, [('f', 0), ('f', 1), ('r', 2), ('r', 3), ('r', 0), ('r', 1)]);
        assert!((w[0].pos.x + 1.0999855).abs() < 1e-6, "even x is minus odd x: {}", w[0].pos.x);
        assert_eq!(w[0].pos.z, w[1].pos.z);
        assert_eq!(w[0].pos.y, w[1].pos.y);
        assert!(w.windows(2).step_by(2).all(|p| p[0].pos.z <= p[1].pos.z));
    }

    /// A repeated locator name (the first one counts) and a name with no number draw no extra wheel.
    #[test]
    fn repeated_and_numberless_wheel_names_add_no_wheel() {
        let rows = [("wheel_f_0_0", [-1.0, 0.5, -2.6]), ("wheel_f_1_0", [1.0, 0.5, -2.6]), ("wheel_f_0_0", [-1.1, 0.5, -2.6]), ("wheel_f_", [1.0, 0.5, -2.6])];
        assert_eq!(layout(&rows).len(), 2);
    }

    /// 27.83 item 3: even list index is left, odd right.
    #[test]
    fn variant_follows_the_list_index() {
        assert!(is_left(0) && !is_left(1) && is_left(2) && !is_left(5));
    }

    /// 27.83 item 5: the steer yaw is about the vertical, on top of the spin about the axle, and a
    /// positive steer turns the front to the left (-Z toward -X).
    #[test]
    fn steer_is_a_yaw_on_top_of_the_spin() {
        let s = 0.3f32;
        let b = wheel_basis(Mat3::IDENTITY, s, 1.2);
        let axle = b * Vec3::X;
        assert!((axle - Vec3::new(s.cos(), 0.0, -s.sin())).length() < 1e-5, "axle {axle}");
        let nose = wheel_basis(Mat3::IDENTITY, s, 0.0) * Vec3::NEG_Z;
        assert!(nose.x < 0.0, "positive steer turns left: {nose}");
    }

    /// 27.83 item 7: forward spin is negative about X and wraps at 2 pi.
    #[test]
    fn spin_is_minus_distance_over_radius_wrapped() {
        assert!((spin_angle(1.0, 0.5) + 2.0).abs() < 1e-6);
        let wrapped = spin_angle(1000.0, 0.5);
        assert!(wrapped.abs() < std::f32::consts::TAU);
    }

    /// 27.84w: R is the z of the wheel model's `bb` locator (chrome front 0.52, low cab 0.4006);
    /// a model without one has no radius and does not spin.
    #[test]
    fn radius_is_the_bounding_locator_z() {
        assert_eq!(radius(&[("bb", [-0.1189, 0.0, 0.52])]), Some(0.52));
        assert_eq!(radius(&[("other", [0.0, 0.0, 0.5])]), None);
        assert_eq!(radius(&[]), None);
    }
}
