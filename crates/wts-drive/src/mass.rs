//! Mass and centre of mass rules of the behavior spec `mass-and-centre` (section 11, settled
//! Parity: truck-physics-complete 6.7, 6.8, 8.4.
//! rules only). Pure functions: the truck and trailer set-up call them.
//!
//! Open: section 10 items 1, 3 to 6 (RUN lines not queued); the W900 axle z values and the
//! model origin come from the chassis model, so nothing here is tuned to them.

/// Fuel type of the engine (spec 11.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuelKind {
    Diesel,
    Petrol,
    Electric,
}

/// Kerb mass: the sum of `kerb_weight[a]` for `a` in `0 .. n_wheels / 2` (integer halving, spec 11.2).
/// `None` when fewer entries than axles (the game stops on a bounds assert); extra entries are ignored.
pub fn kerb_mass(kerb: &[f32], n_wheels: usize) -> Option<f32> {
    let axles = n_wheels / 2;
    (kerb.len() >= axles).then(|| kerb[..axles].iter().sum())
}

/// Applies `pending` fuel (added but not yet applied) to the tank fraction: when `|pending| > 1e-5`
/// the fraction becomes `clamp(fraction + pending, 0, 1)` and pending is cleared (spec 11.3).
/// Returns `(fraction, pending)` after.
pub fn apply_pending_fuel(fraction: f32, pending: f32) -> (f32, f32) {
    if pending.abs() > 1e-5 { ((fraction + pending).clamp(0.0, 1.0), 0.0) } else { (fraction, pending) }
}

/// Fuel mass in kg before rounding: `liters * 0.832` (diesel) or `* 0.7489` (petrol), liters being
/// `capacity * clamp(fraction + pending, 0, 1)`. Electric: `None` (nothing computed, the last sent value stays).
pub fn fuel_mass_exact(kind: FuelKind, capacity_l: f32, fraction: f32, pending: f32) -> Option<f32> {
    let density = match kind {
        FuelKind::Diesel => 0.832,
        FuelKind::Petrol => 0.7489,
        FuelKind::Electric => return None,
    };
    Some(capacity_l * (fraction + pending).clamp(0.0, 1.0) * density)
}

/// The fuel mass sent to the body: rounded UP to the next even kilogram, 0 stays 0 (spec 11.3).
pub fn fuel_mass_sent(exact_kg: f32) -> f32 {
    (exact_kg / 2.0).ceil() * 2.0
}

/// The fuel mass to send for a tank state, given the value sent last. Electric keeps `last_sent`.
pub fn fuel_mass_for(kind: FuelKind, capacity_l: f32, fraction: f32, pending: f32, last_sent: f32) -> f32 {
    fuel_mass_exact(kind, capacity_l, fraction, pending).map_or(last_sent, fuel_mass_sent)
}

/// The new chassis body mass (`kerb + sent fuel`) when the sent value differs from the last sent
/// one by at least 1e-5, else `None`: the body mass is not rewritten (spec 11.3).
pub fn body_mass_rewrite(kerb_kg: f32, last_sent: f32, new_sent: f32) -> Option<f32> {
    ((new_sent - last_sent).abs() >= 1e-5).then_some(kerb_kg + new_sent)
}

/// `z_cg`: the kerb-weighted mean of the axle z values (the z of each axle's first wheel locator),
/// over the first `n_wheels / 2` axles (spec 3, 11.4). NaN with zero total weight or no axles.
/// `None` when fewer kerb weights than axles. The result is `0.0 / 0.0` = NaN on stock-impossible input.
pub fn z_cg(kerb: &[f32], axle_z: &[f32], n_wheels: usize) -> Option<f32> {
    let axles = n_wheels / 2;
    if kerb.len() < axles || axle_z.len() < axles {
        return None;
    }
    let sum: f32 = kerb[..axles].iter().sum();
    let moment: f32 = kerb[..axles].iter().zip(axle_z).map(|(k, z)| k * z).sum();
    Some(moment / sum)
}

/// Axle groups as bit masks `(front, rear)` over the first `n_wheels / 2` axles: an axle whose z is at
/// or above `split` (the centre-of-mass z at call time, 0 at setup) is rear, below it front (spec 11.4).
pub fn axle_groups(axle_z: &[f32], n_wheels: usize, split: f32) -> (u32, u32) {
    let (mut front, mut rear) = (0, 0);
    for (a, z) in axle_z.iter().take(n_wheels / 2).enumerate() {
        if *z >= split {
            rear |= 1 << a;
        } else {
            front |= 1 << a;
        }
    }
    (front, rear)
}

/// `k_cls`: 0.3 for suspension class standard or sport, else 1 (spec 3).
pub fn k_cls(standard_or_sport: bool) -> f32 {
    if standard_or_sport { 0.3 } else { 1.0 }
}

/// `k_cls` from the chassis `suspension_class` name token: standard (1687026487773) and sport (64127613) give 0.3; every other
/// token (heavy 74752136, bus 43066, 0, anything else) gives 1 (spec 11.5, proof ocv-mass-class).
pub fn k_cls_for_token(token: u64) -> f32 {
    k_cls(matches!(token, 1_687_026_487_773 | 64_127_613))
}

/// Sent fuel mass when the tank capacity is still 0 after the reload from the definition (spec 11.3, not a stock tank).
/// Fuel simulation on and game time scale > 0: 0 (the last value is not kept). Fuel simulation on and time scale 0: the
/// burn makes `pending` NaN, so the last sent value stays. Fuel simulation off: 0.
pub fn zero_tank_sent(fuel_sim_on: bool, time_scale: f32, last_sent: f32) -> f32 {
    if fuel_sim_on && time_scale == 0.0 { last_sent } else { 0.0 }
}

/// Truck `y_cg = H * (0.5 - k_cls * (t - 0.5))`, `t` = `g_truck_stability`; no clamp on `t` (spec 11.5).
pub fn truck_y_cg(cog_height: f32, k_cls: f32, stability: f32) -> f32 {
    cog_height * (0.5 - k_cls * (stability - 0.5))
}

/// `cog_height` after the chassis file is loaded (spec 11.5). `weight_distribution` is 0 truck,
/// 1 semitrailer, 2 trailer, 3 spreader, 4 perimeter; `raw` is the file value (-1 when absent).
/// Returns the effective `(cog_height, weight_distribution)`. `bullet`: the alternative physics
/// backend (`-bullet`) takes 0.1 off; a normal start never does.
pub fn load_cog_height(raw: f32, weight_distribution: u8, powered_axles: usize, powered_trailer: bool, bullet: bool) -> (f32, u8) {
    let wd = if powered_axles > 0 && !powered_trailer { 0 } else { weight_distribution };
    let mut h = if raw < 0.0 { if wd == 0 { 0.9 } else { 1.0 } } else { raw };
    if bullet {
        h -= 0.1;
    }
    (h, wd)
}

/// Trailer centre of mass (spec 11.6): the cargo blends the offset between min and max (the min
/// offset when `mass_min == mass_max`); `y = offset.y + cog_height - stability`, floored at 0.05 m.
pub fn trailer_com(cargo_kg: f32, mass_min: f32, mass_max: f32, offset_min: [f32; 3], offset_max: [f32; 3], cog_height: f32, stability: f32) -> [f32; 3] {
    let s = if mass_min == mass_max { 0.0 } else { (cargo_kg.max(mass_min).min(mass_max) - mass_min) / (mass_max - mass_min) };
    let o = [0, 1, 2].map(|i| offset_min[i] + s * (offset_max[i] - offset_min[i]));
    [o[0], (o[1] + cog_height - stability).max(0.05), o[2]]
}

/// Inertia box length `L = 1.5 * (z of the last wheel - z of the first wheel)`: the last wheel, not
/// the last axle's first wheel; sign kept, only `L^2` is used (spec 11.7). 0 with no wheels
/// (undefined in the game, never on a stock truck).
pub fn inertia_length(wheel_z: &[f32]) -> f32 {
    match (wheel_z.first(), wheel_z.last()) {
        (Some(f), Some(l)) => 1.5 * (l - f),
        _ => 0.0,
    }
}

/// Chassis inertia about the centre of mass `(pitch, yaw, roll)` (spec 4, 11.7): a 2.5 m wide, 1 m
/// high, `L` long box plus `a = |(t - 0.5) * k_cls * H|` and `z_cg` offsets.
pub fn chassis_inertia(mass_kg: f32, length: f32, a: f32, z_cg: f32) -> [f32; 3] {
    [
        mass_kg / 12.0 * (length * length + 1.0) + mass_kg * a * a + mass_kg * z_cg * z_cg,
        mass_kg / 12.0 * (length * length + 6.25) + mass_kg * z_cg * z_cg,
        mass_kg / 12.0 * 7.25 + mass_kg * a * a,
    ]
}

/// Static axle loads of the truck in kg per axle (paint-and-lift-axle 8.6, `[code]`, table `paintlift-truckload`):
/// the design loads `kerb`, a coupled trailer's kingpin load `p` shared by every axle behind the first (`z[0]` is the
/// first axle, `zp` the fifth wheel), then every axle from the second on with a lift fraction above 0 (`lifted`)
/// hands its load to the other axles behind the first by the lever rule, the first axle taking the rest; an axle that
/// was zeroed earlier can still receive a share from a later one (the loop quirk of 8.6). Multiply by 4.905 for N per wheel.
/// Parity: truck-physics-complete 6.7, 6.8.
pub fn truck_axle_loads(kerb: &[f32], z: &[f32], p: f32, zp: f32, lifted: &[bool]) -> Vec<f32> {
    let n = kerb.len().min(z.len());
    let mut l: Vec<f32> = kerb[..n].to_vec();
    if n < 2 {
        return l;
    }
    let z0 = z[0];
    if p != 0.0 {
        let denom: f32 = z[1..n].iter().map(|za| z0 - za).sum();
        let share = p * (z0 - zp) / denom;
        for a in l[1..].iter_mut() {
            *a += share;
        }
        l[0] += p - (n - 1) as f32 * share;
    }
    let rear_z: f32 = z[1..n].iter().sum();
    for a in 1..n {
        if !lifted.get(a).copied().unwrap_or(false) {
            continue;
        }
        let ld = l[a];
        let q = ld * (z0 - z[a]) / ((n as f32 - 2.0) * z0 - (rear_z - z[a]));
        for b in 1..n {
            if b != a {
                l[b] += q;
            }
        }
        l[0] += ld - (n as f32 - 2.0) * q;
        l[a] = 0.0;
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(tsv: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
        tsv.lines().skip(1).map(|l| l.split('\t').collect())
    }
    fn f(s: &str) -> f32 {
        match s {
            "NaN" => f32::NAN,
            _ => s.parse().unwrap(),
        }
    }
    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a.is_nan() && b.is_nan()) || (a - b).abs() <= tol
    }

    /// The kerb and axle columns shared by the zcg, kerb-sum and inertia-length tables.
    fn axle_case(r: &[&str]) -> (Vec<f32>, usize, usize, Vec<f32>) {
        let nk = r[5].parse::<usize>().unwrap();
        let nw = r[6].parse::<usize>().unwrap();
        (r[1..1 + nk].iter().map(|s| f(s)).collect(), nk, nw, r[7..11].iter().map(|s| f(s)).collect())
    }

    // truck-physics-complete 6.7, 8.4
    #[test]
    fn s11_2_kerb_mass_rows() {
        let mut n = 0;
        for r in rows(include_str!("../tests/data/mass-kerb-sum.tsv")) {
            let (kerb, _, nw, _) = axle_case(&r);
            let want = r[12].parse::<f32>().unwrap_or(f32::NAN);
            match kerb_mass(&kerb, nw) {
                Some(m) => assert_eq!(m, want, "row {}", r[0]),
                None => assert_eq!(r[12], "ERR", "row {}", r[0]),
            }
            n += 1;
        }
        assert_eq!(n, 14);
        assert_eq!(kerb_mass(&[5202.0, 2027.0, 2027.0], 6), Some(9256.0));
        assert_eq!(kerb_mass(&[5202.0, 2027.0], 6), None);
    }

    #[test]
    fn s11_3_fuel_mass_rows() {
        let mut n = 0;
        for r in rows(include_str!("../tests/data/mass-fuel.tsv")) {
            let kind = match r[5] {
                "1" => FuelKind::Diesel,
                "2" => FuelKind::Electric,
                _ => FuelKind::Petrol,
            };
            let (cap, fuel, pending, prev) = (f(r[12]), f(r[13]), f(r[14]), f(r[15]));
            let kerb = f(r[16]);
            if cap == 0.0 {
                // Zero-liter rows of this table come from a stubbed reload (spec 11.3); `s11_3_zero_liter_tank_rows` tests them.
                n += 1;
                continue;
            }
            let sent = fuel_mass_for(kind, cap, fuel, pending, prev);
            assert_eq!(sent, f(r[19]), "sent row {n}: {r:?}");
            // A zero-liter tank reads NaN in the proof (not stated in the spec); the sent value is 0 there.
            if let Some(exact) = fuel_mass_exact(kind, cap, fuel, pending).filter(|_| !f(r[18]).is_nan()) {
                assert!(close(exact, f(r[18]), 1e-3), "exact row {n}: {exact} vs {}", r[18]);
            }
            let (frac, left) = apply_pending_fuel(fuel, pending);
            // A zero-liter tank (not stock) leaves the fraction cells at 0 in the proof; the spec does not say why.
            assert!(close(frac, f(r[20]), 1e-5) && (f(r[21]).is_nan() || close(left, f(r[21]), 1e-6)), "fraction row {n}: {frac} {left}");
            // Call gate: a rewrite only when the sent value changed.
            assert_eq!(body_mass_rewrite(kerb, prev, sent).is_some(), sent != prev);
            n += 1;
        }
        assert_eq!(n, 324);
    }

    #[test]
    fn s11_3_full_w900_is_9950_kg() {
        let sent = fuel_mass_for(FuelKind::Diesel, 833.0, 1.0, 0.0, 0.0);
        assert_eq!(sent, 694.0);
        assert_eq!(body_mass_rewrite(9256.0, 0.0, sent), Some(9950.0));
        assert_eq!(body_mass_rewrite(9256.0, 694.0, sent), None);
        assert_eq!(fuel_mass_sent(0.0), 0.0);
        assert_eq!(fuel_mass_sent(0.69305605), 2.0);
        assert_eq!(fuel_mass_sent(348.0), 348.0);
        assert_eq!(fuel_mass_for(FuelKind::Electric, 833.0, 0.5, 0.0, 694.0), 694.0);
    }

    #[test]
    fn s11_4_z_cg_and_axle_groups_rows() {
        let mut n = 0;
        for r in rows(include_str!("../tests/data/mass-zcg.tsv")) {
            let (kerb, _, nw, z) = axle_case(&r);
            let split = f(r[11]);
            match z_cg(&kerb, &z, nw) {
                None => assert_eq!(r[12], "ERR", "row {}", r[0]),
                Some(v) => {
                    assert!(close(v, f(r[12]), 1e-5), "z_cg row {}: {v} vs {}", r[0], r[12]);
                    let (fm, rm) = axle_groups(&z, nw, split);
                    assert_eq!((fm, rm), (r[13].parse().unwrap(), r[14].parse().unwrap()), "groups row {}", r[0]);
                }
            }
            n += 1;
        }
        assert_eq!(n, 14);
    }

    #[test]
    fn s11_5_truck_y_cg_rows() {
        let mut n = 0;
        for r in rows(include_str!("../tests/data/mass-cog-height.tsv")) {
            // Header: H t cls x_cg y_cg z_cg. The class column holds name hashes the spec does not map to
            // standard/sport/other (mapped by s11_5_class_token_mapping), so the factor is checked as one of the two spec
            // values, and the same one for every row of a token.
            let (h, t, y) = (f(r[0]), f(r[1]), f(r[4]));
            assert!([0.3, 1.0].iter().any(|k| close(truck_y_cg(h, *k, t), y, 1e-5)), "row {n}: y_cg {y} fits neither k_cls");
            let single = [0.3, 1.0].iter().any(|k| rows(include_str!("../tests/data/mass-cog-height.tsv")).filter(|q| q[2] == r[2]).all(|q| close(truck_y_cg(f(q[0]), *k, f(q[1])), f(q[4]), 1e-5)));
            assert!(single, "token {} has no single k_cls", r[2]);
            assert_eq!((f(r[3]), f(r[5])), (0.0, 0.0), "x_cg and z_cg");
            n += 1;
        }
        assert_eq!(n, 105);
        // Spec 11.5 rows, H 0.9.
        for (t, want) in [(0.0, 0.585), (0.25, 0.5175), (0.5, 0.45), (0.75, 0.3825), (1.0, 0.315), (-1.0, 0.855), (2.0, 0.045)] {
            assert!(close(truck_y_cg(0.9, k_cls(true), t), want, 1e-5), "standard t {t}");
        }
        for (t, want) in [(0.0, 0.9), (0.25, 0.675), (0.5, 0.45), (0.75, 0.225), (1.0, 0.0), (-1.0, 1.8), (2.0, -0.9)] {
            assert!(close(truck_y_cg(0.9, k_cls(false), t), want, 1e-5), "other t {t}");
        }
        // Stock start keeps y_cg 0.45 (H 0.9, t 0.5).
        assert_eq!(truck_y_cg(0.9, 0.3, 0.5), 0.45);
    }

    #[test]
    fn s11_5_class_token_mapping() {
        assert_eq!((k_cls_for_token(1_687_026_487_773), k_cls_for_token(64_127_613)), (0.3, 0.3));
        for t in [74_752_136, 43_066, 0, 12_345] {
            assert_eq!(k_cls_for_token(t), 1.0, "token {t}");
        }
        for (file, count) in [(include_str!("../tests/data/mass-cog-height.tsv"), 105), (include_str!("../tests/data/ocv-mass-class.tsv"), 30)] {
            let mut n = 0;
            for r in rows(file) {
                let y = truck_y_cg(f(r[0]), k_cls_for_token(r[2].parse().unwrap()), f(r[1]));
                assert!(close(y, f(r[4]), 1e-5), "token {} H {} t {}: {y} vs {}", r[2], r[0], r[1], r[4]);
                n += 1;
            }
            assert_eq!(n, count);
        }
    }

    #[test]
    fn s11_3_zero_liter_tank_rows() {
        let mut n = 0;
        for r in rows(include_str!("../tests/data/ocv-mass-fuel0.tsv")) {
            let (scale, cap, fuel, pending, prev, sim) = (f(r[11]), f(r[12]), f(r[13]), f(r[14]), f(r[15]), r[17] == "1");
            let want = f(r[19]);
            let got = if cap == 0.0 { zero_tank_sent(sim, scale, prev) } else { fuel_mass_for(FuelKind::Diesel, cap, fuel, pending, prev) };
            assert_eq!(got, want, "row {n}: {r:?}");
            n += 1;
        }
        assert_eq!(n, 64);
        assert_eq!(zero_tank_sent(true, 1.0, 694.0), 0.0);
        assert_eq!(zero_tank_sent(true, 0.0, 694.0), 694.0);
        assert_eq!(zero_tank_sent(false, 0.0, 694.0), 0.0);
    }

    #[test]
    fn s11_5_cog_height_default_rows() {
        // Columns per the proof header: H wd powered ptrl phys cog_height weight_distribution. The spec rows
        // pair "alternative backend" with the -0.1 value, which is the phys = 0 half of every pair; ptrl is
        // read as powered_trailer from the spec rows ("powered axles and powered_trailer -> 1.0").
        let mut n = 0;
        for r in rows(include_str!("../tests/data/mass-cog-default.tsv")) {
            let (h, wd) = load_cog_height(f(r[0]), r[1].parse().unwrap(), r[2].parse().unwrap(), r[3] == "1", r[4] == "0");
            assert!(close(h, f(r[5]), 1e-6), "row {n}: {h} vs {}", r[5]);
            assert_eq!(wd, r[6].parse::<u8>().unwrap(), "row {n}");
            n += 1;
        }
        assert_eq!(n, 96);
        assert_eq!(load_cog_height(-1.0, 0, 0, false, false), (0.9, 0));
        assert_eq!(load_cog_height(-1.0, 1, 0, false, false), (1.0, 1));
    }

    #[test]
    fn s11_6_trailer_com_rows() {
        let mut n = 0;
        for r in rows(include_str!("../tests/data/mass-trailer-cog.tsv")) {
            let v: Vec<f32> = r.iter().map(|s| f(s)).collect();
            let c = trailer_com(v[0], v[3], v[4], [v[5], v[6], v[7]], [v[8], v[9], v[10]], v[2], v[1]);
            assert!(close(c[0], v[11], 1e-5) && close(c[1], v[12], 1e-5) && close(c[2], v[13], 1e-5), "row {n}: {c:?} vs {r:?}");
            n += 1;
        }
        assert_eq!(n, 288);
    }

    #[test]
    fn s11_7_inertia_length_rows() {
        let mut n = 0;
        for r in rows(include_str!("../tests/data/mass-inertia-length.tsv")) {
            let (_, _, nw, z) = axle_case(&r);
            // Wheel i sits at its axle's z (the first wheel of the axle; the pair share it for the length).
            let wheels: Vec<f32> = (0..nw).map(|i| z[i / 2]).collect();
            let l = inertia_length(&wheels);
            assert!(close(l, f(r[12]), 1e-5), "row {}: {l} vs {}", r[0], r[12]);
            n += 1;
        }
        assert_eq!(n, 14);
    }

    #[test]
    fn s4_chassis_inertia_w900_values() {
        // Full W900: m = 9256 + 694 = 9950, L = 9.45 (axles 0, 5, 6.3), z_cg = 2.474622, default stability (a = 0).
        let i = chassis_inertia(9950.0, 9.45, 0.0, 2.474622);
        assert!((i[0] - 135_807.2).abs() < 5.0, "pitch {}", i[0]);
        assert!((i[1] - 140_160.3).abs() < 5.0, "yaw {}", i[1]);
        assert!((i[2] - 6011.46).abs() < 0.1, "roll {}", i[2]);
        // a = 0.1 adds m a^2 = 99.5 to pitch and roll only.
        let j = chassis_inertia(9950.0, 9.45, 0.1, 2.474622);
        assert!((j[0] - i[0] - 99.5).abs() < 0.5 && (j[2] - i[2] - 99.5).abs() < 0.1 && (j[1] - i[1]).abs() < 1e-3);
    }

    #[test]
    fn s11_7_inertia_terms_match_inverse_form() {
        // truck-physics-complete TP17
        let (m, l, a, z) = (9950.0_f32, 9.45, 0.0, 2.4746);
        let i = chassis_inertia(m, l, a, z);
        let inv = [12.0 / m / (l * l + 1.0 + 12.0 * a * a + 12.0 * z * z), 12.0 / m / (l * l + 6.25 + 12.0 * z * z), 12.0 / m / (7.25 + 12.0 * a * a)];
        for k in 0..3 {
            assert!(((1.0 / i[k]) / inv[k] - 1.0).abs() < 1e-4, "axis {k}");
        }
    }
}
