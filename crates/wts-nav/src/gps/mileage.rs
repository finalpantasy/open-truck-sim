//! Mileage sign distance text (road-signs.md 2.3 steps 3 to 8, mileage.md M10 to M13).

/// Metres to kilometres (2.3 step 4).
const KM: f32 = 0.001;
/// Kilometres to miles (2.3 step 6).
const MILES_PER_KM: f32 = 0.621_371_2;

/// The number a mileage sign prints (2.3 steps 4 to 8): `route_length` is the first route entry's distance field (L),
/// `leftover` the straight 3D distance from the route's last entry to the target point, `k` the tc scale of the last entry's item
/// (1.0 with no item), `miles` the region's unit flag, `offset` the target's `distance_offset`. `None` when the distance is
/// negative (the text stays empty, step 5). A result at or below 1 prints 1; the fraction is cut off, not rounded.
pub fn sign_distance(route_length: f32, leftover: f32, k: f32, miles: bool, offset: f32) -> Option<u32> {
    let mut d = (leftover * k + route_length) * KM;
    if d < 0.0 {
        return None;
    }
    if miles {
        d *= MILES_PER_KM;
    }
    d += offset;
    if d <= 1.0 {
        d = 1.0;
    }
    Some(d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn road_signs_2_3_worked_rows() {
        assert_eq!(sign_distance(0.0, 0.0, 1.0, false, 0.0), Some(1));
        assert_eq!(sign_distance(999.0, 2500.0, 1.0, false, 0.0), Some(3));
        assert_eq!(sign_distance(999.0, 2500.0, 1.0, true, 0.0), Some(2));
        assert_eq!(sign_distance(160_934.0, 0.0, 1.0, true, 0.0), Some(99));
        assert_eq!(sign_distance(5000.0, 100.0, 15.0, false, 0.0), Some(6));
        assert_eq!(sign_distance(-5.0, 0.0, 1.0, false, 0.0), None);
    }
}
