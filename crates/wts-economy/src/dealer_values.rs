//! Truck dealer value rules in 32-bit floats (spec `truck-dealer-complete.md` 3.1 condition scalar, 4.1 and economy.md 11.2
//! resale value of a part, R35b refund value; oracle tables `ocv-dealer-partvalue`, `-condscalar`, `ocv-dealer2-*`).

/// Resale value of one part (economy.md 11.2, truck-dealer-complete.md 4.1): `a = (km + fraction) * 2e-7`,
/// `u = min(unfixable, 1 - a)`, `dmg = min(damage, 1 - (u + a))`, `P - trunc(dmg * P) - trunc(2 u P) - trunc(4 a P)`, at least
/// `trunc(0.1 P)`. A skipped class has no value.
pub fn part_value(price: f32, odometer_km: f32, fraction: f32, unfixable: f32, damage: f32, skipped: bool) -> i64 {
    if skipped {
        return 0;
    }
    let a = (odometer_km + fraction) * 2e-7;
    let u = unfixable.min(1.0 - a);
    let dmg = damage.min(1.0 - (u + a));
    let v = price as i64 - (dmg * 1.0 * price).trunc() as i64 - (2.0 * u * price).trunc() as i64 - (4.0 * a * price).trunc() as i64;
    v.max((0.1 * price).trunc() as i64)
}

/// Condition scalar of a truck (truck-dealer-complete.md 3.1): `0.2 x (sum of the five wears) + 0.2 x ((km + fraction) x 1e-6)`.
pub fn cond_scalar(wears: [f32; 5], odometer_km: f32, fraction: f32) -> f32 {
    let sum = wears.iter().fold(0.0f32, |s, w| s + w);
    0.2 * sum + 0.2 * ((odometer_km + fraction) * 1e-6)
}

/// Condition scalar of a vehicle chain of a class other than the truck (3.1 correction 12-10):
/// `0.2 x (mean over the chain of (1 + 1e-6 km + 1e-6 fraction) - 1) + sum over the chain of (three wears) / (3 n)`.
/// `chain` = (odometer km, fraction, [wear, wear, wheel mean]) per vehicle.
pub fn cond_chain(chain: &[(f32, f32, [f32; 3])]) -> f32 {
    let n = chain.len() as f32;
    let mean = chain.iter().fold(0.0f32, |s, c| s + (1.0 + 1e-6 * c.0 + 1e-6 * c.1)) / n;
    let wears = chain.iter().fold(0.0f32, |s, c| s + (c.2[0] + c.2[1] + c.2[2]));
    0.2 * (mean - 1.0) + wears / (3.0 * n)
}

/// Mean of a vehicle's per-wheel unfixable wear list (3.1 correction 12-10): a cached value of 0 or more is returned as is;
/// else the sum over the count, 0 for an empty list.
pub fn wheel_mean(entries: &[f32], cached: f32) -> f32 {
    if cached >= 0.0 {
        cached
    } else if entries.is_empty() {
        0.0
    } else {
        entries.iter().fold(0.0f32, |s, e| s + e) / entries.len() as f32
    }
}

/// Refund value of a part taken off the truck (truck-dealer-complete.md 12.1 item 3, R35b): `trunc((1 - w) x truck_refund x P)`
/// with `w = clamp(a + b, 0, 1)` supplied by the caller.
pub fn refund_value(price: f32, w: f32, truck_refund: f32) -> i64 {
    ((1.0 - w) * truck_refund * price).trunc() as i64
}
