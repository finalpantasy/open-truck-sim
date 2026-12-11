//! Static axle loads of the truck (8.6) and the trailer (8.7) against stored stock tables (spec `paint-and-lift-axle.md`
//! 10.4 and 10.5; `truck-physics-complete.md` 6.7, 6.8, 8.3).

use wts_drive::mass::truck_axle_loads;
use wts_drive::lift_axle_rules::{trailer_axle_loads, TrailerLoadIn};
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

// Truck: `n` axles with design loads k0..k3 at the case's axle positions (-6.2, -0.65, 0.65, 1.95 m: the W900 midlift layout of 10.4 and a fourth axle),
// kingpin load P at fifth wheel z `zp`, lift fractions `l1..l3` (the first axle is never lifted).
fn truckload(r: &TableRow) -> Out {
    let n = r.int("n") as usize;
    let kerb: Vec<f32> = ["k0", "k1", "k2", "k3"][..n].iter().map(|c| r.get(c) as f32).collect();
    let z = [-6.2f32, -0.65, 0.65, 1.95];
    let lifted = [false, r.get("l1") > 0.0, r.get("l2") > 0.0, r.get("l3") > 0.0];
    let loads = truck_axle_loads(&kerb, &z[..n], r.get("P") as f32, r.get("zp") as f32, &lifted[..n]);
    let names = ["N0", "N1", "N2", "N3"];
    (0..4).map(|k| (names[k], if k < n { loads[k] as f64 * 4.905 } else { 0.0 })).collect()
}

// Trailer: curtain 53_3 axles z 5.5538, 4.1575, 2.7829; `behind` says a trailer is coupled behind (its rear coupling at z `zc`).
fn trailerload(r: &TableRow) -> Out {
    let z = [5.5538f32, 4.1575, 2.7829];
    let lifted = [r.get("l0") != 0.0, r.get("l1") != 0.0, r.get("l2") != 0.0];
    let zc = r.get("zc") as f32;
    let o = trailer_axle_loads(&TrailerLoadIn {
        z_axles: &z,
        lifted: &lifted,
        weight_distribution: r.int("wd") as u8,
        z_com: r.get("zcom") as f32,
        mass: r.get("M") as f32,
        z_k: r.get("zk") as f32,
        z_r: zc,
        rear_coupling: if r.int("behind") != 0 { Some(zc) } else { None },
        p2: r.get("P2") as f32,
        p3: r.get("P3") as f32,
    });
    // Quarantined rows (stubs, no value chosen): TP-b6-2 (no front group, trailer behind) skips the whole row;
    // TP-b6-1 (clamp of output 1 before or after the P term) skips the two kingpin outputs where the placements differ.
    if o.no_front_group {
        return vec![];
    }
    let mut v = vec![("N_ax0", o.n_per_wheel[0] as f64), ("N_ax1", o.n_per_wheel[1] as f64), ("N_ax2", o.n_per_wheel[2] as f64)];
    if !o.clamp_placement_open {
        v.push(("out1", o.out1 as f64));
        v.push(("out2", o.out2 as f64));
    }
    v
}

#[test]
fn truck_static_loads() {
    check_table("paint-and-lift-axle", "paintlift-truckload", truckload, 0.05);
}

#[test]
fn trailer_static_loads() {
    check_table("paint-and-lift-axle", "paintlift-trailerload", trailerload, 0.05);
}
