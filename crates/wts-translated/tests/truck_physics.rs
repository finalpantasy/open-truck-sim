//! Translated truck-physics functions (translate-t2) against the stock function in the emulator (bit for bit, on
//! sweeps through every branch), and against our own rules in `wts-drive`, listing where they differ. Every test
//! skips with a message when the game (ROADWRIGHT_GAME_DIR) or the emulator is absent; with
//! `WTS_ORACLE_REQUIRED=1` a missing emulator fails instead.

use wts_oracle::{Oracle, Row, Val};
use wts_translated::*;

fn skip() -> bool {
    if !available() {
        eprintln!("SKIPPED translated truck physics: {STATUS}");
    }
    !available()
}

fn ulps(a: f32, b: f32) -> u32 {
    if a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()) {
        return 0;
    }
    let k = |x: f32| {
        let i = x.to_bits() as i32;
        if i < 0 { i32::MIN - i } else { i }
    };
    (k(a) as i64 - k(b) as i64).unsigned_abs().min(u32::MAX as u64) as u32
}

/// Bit equality; two NaNs count as equal because the oracle prints NaN as text
/// and loses its sign bit.
fn exact(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

fn f(r: &Row, col: &str) -> f32 {
    r.cols[col].parse().unwrap_or_else(|_| panic!("{col}: {}", r.cols[col]))
}

fn emulate(case: &str, rows: &[Vec<(&'static str, Val)>]) -> Option<Vec<Row>> {
    let o = Oracle::for_test(case)?;
    Some(o.run(case, rows).expect("emulator run"))
}

/// Differences between the translation and our rule: count, worst ulps, and the first few rows.
#[derive(Default)]
struct Diff {
    rows: usize,
    differ: usize,
    worst: u32,
    first: Vec<String>,
}

impl Diff {
    fn add(&mut self, stock: f32, ours: f32, what: impl FnOnce() -> String) {
        self.rows += 1;
        let d = ulps(stock, ours);
        if d != 0 {
            self.differ += 1;
            self.worst = self.worst.max(d);
            if self.first.len() < 5 {
                self.first.push(format!("{} -> stock {stock:e}, ours {ours:e}", what()));
            }
        }
    }
    fn report(&self, name: &str) {
        println!("{name}: ours differs from the translated stock function on {} of {} rows (max {} ulp)", self.differ, self.rows, self.worst);
        for l in &self.first {
            println!("  {l}");
        }
    }
}

// ---- spring curve (6.1) ----

fn spring_table() -> Option<Vec<f32>> {
    let out = emulate("translate-spring-table", &[vec![("x", Val::F32(0.0))]])?;
    Some((0..21).map(|i| f(&out[0], &format!("s{i}"))).collect())
}

fn spring_xs() -> Vec<f32> {
    let mut xs: Vec<f32> = (-1300..=1300).map(|i| i as f32 * 0.001).collect();
    xs.extend([0.999, -0.999, 0.9989999, 0.99900001, 1.0, -1.0, -0.0, 0.05, 0.95, 0.049999997, 1e-30, 3.0, -7.5]);
    xs
}

fn stock_spring(table: &[f32], x: f32) -> f32 {
    SpringCurve { samples: table.to_vec(), steps: 20.0, x }.call().unwrap().unwrap()
}

#[test]
fn spring_curve_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let Some(table) = spring_table() else { return };
    let xs = spring_xs();
    let rows: Vec<_> = xs.iter().map(|&x| vec![("x", Val::F32(x))]).collect();
    let Some(out) = emulate("ocv-phys-curve", &rows) else { return };
    for (&x, r) in xs.iter().zip(&out) {
        assert!(r.error.is_none(), "x {x}: {:?}", r.error);
        assert!(exact(stock_spring(&table, x), f(r, "C")), "x {x}");
    }
    println!("spring_curve: {} rows bit exact", xs.len());
}

#[test]
fn spring_curve_vs_ours() {
    if skip() {
        return;
    }
    let Some(table) = spring_table() else { return };
    let mut d = Diff::default();
    for x in spring_xs() {
        d.add(stock_spring(&table, x), wts_drive::phys_rules::spring_curve(x), || format!("x {x}"));
    }
    d.report("spring_curve");
    assert_eq!(d.differ, 0, "our spring curve differs from stock (6.1)");
}

// ---- damper force (6.3, SP-1) ----

fn damper_rows() -> Vec<[f32; 4]> {
    let mut v = Vec::new();
    for c in [1000.0, 2345.5] {
        for rreb in [0.4, 0.5, 1.0] {
            for shi in [0.7, 0.5, 0.8, 1.0] {
                for i in -400..=400 {
                    v.push([i as f32 * 0.02, rreb, shi, c]);
                }
                for x in [0.05, -0.05, 0.050000004, -0.050000004, 0.0, -0.0, 5.0, 100.0, -100.0] {
                    v.push([x, rreb, shi, c]);
                }
            }
        }
    }
    v
}

fn stock_damper([v, rreb, shi, c]: [f32; 4]) -> f32 {
    DamperForce { rebound: rreb, high_speed: shi, coefficient: c, rate: v }.call().unwrap().unwrap()
}

#[test]
fn damper_force_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let input = damper_rows();
    let rows: Vec<_> = input
        .iter()
        .map(|&[v, rreb, shi, c]| vec![("v", Val::F32(v)), ("rreb", Val::F32(rreb)), ("shi", Val::F32(shi)), ("c", Val::F32(c))])
        .collect();
    let Some(out) = emulate("ocv-phys-damper", &rows) else { return };
    for (&i, r) in input.iter().zip(&out) {
        assert!(r.error.is_none(), "{i:?}: {:?}", r.error);
        assert!(exact(stock_damper(i), f(r, "F")), "{i:?}");
    }
    println!("damper_force: {} rows bit exact", input.len());
}

#[test]
fn damper_force_vs_ours() {
    if skip() {
        return;
    }
    let mut d = Diff::default();
    for i @ [v, rreb, shi, c] in damper_rows() {
        d.add(stock_damper(i), wts_drive::phys_rules::damper_force(c, v, rreb, shi), || format!("{i:?}"));
    }
    d.report("damper_force");
}

// ---- brake fade (brake-torque 3.3; the maximum through a pointer global) ----

fn fade_rows() -> Vec<[f32; 2]> {
    let mut v = Vec::new();
    for t_max in [200.0, 100.0, 650.0, 0.0, -50.0] {
        for t in [-10.0, 0.0, 20.0, 37.0, 100.0, 152.0, 200.0, 250.0, 1e-30, -0.0, 1e30, 649.99] {
            v.push([t, t_max]);
        }
    }
    v
}

#[test]
fn brake_fade_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let input = fade_rows();
    let rows: Vec<_> = input.iter().map(|&[t, m]| vec![("T", Val::F32(t)), ("tmax", Val::F32(m))]).collect();
    let Some(out) = emulate("brake-fade", &rows) else { return };
    for (&[t, m], r) in input.iter().zip(&out) {
        assert!(r.error.is_none(), "{t} {m}: {:?}", r.error);
        assert!(exact(live::brake_fade(t, m).unwrap(), f(r, "P")), "{t} {m}");
    }
    println!("brake_fade: {} rows bit exact", input.len());
}

#[test]
fn brake_fade_vs_ours() {
    if skip() {
        return;
    }
    let mut d = Diff::default();
    for [t, m] in fade_rows() {
        d.add(live::brake_fade(t, m).unwrap(), wts_drive::brake_torque::fade_factor(t, m), || format!("T {t} max {m}"));
    }
    d.report("brake_fade");
}

// ---- mass: inertia length and z_cg (6.7) ----

/// (wheel count, kerb count, axle z, kerb weights, split)
type MassRow = (usize, usize, [f32; 4], [f32; 4], f32);

fn mass_rows() -> Vec<MassRow> {
    let zs = [-3.0, 0.0, 2.5, 6.3];
    let mut v = Vec::new();
    for nw in [2usize, 4, 6, 8] {
        for (a, z) in [[0.0, 5.0, 6.3, 0.0], [-3.0, 2.0, 3.3, 7.1], [6.3, 2.5, 0.0, -3.0], [1.0, 1.0, 1.0, 1.0]].iter().enumerate() {
            for (b, k) in [[5202.0, 2027.0, 2027.0, 900.0], [5202.0, 1627.0, 2027.0, 0.0], [0.0, 0.0, 0.0, 0.0]].iter().enumerate() {
                for split in [0.0, 2.5] {
                    v.push((nw, nw / 2, *z, *k, split));
                    if a == 0 && b == 0 && split == 0.0 && nw > 2 {
                        v.push((nw, nw / 2 - 1, *z, *k, split)); // too few kerb weights: the index check
                    }
                }
            }
        }
        for z0 in zs {
            v.push((nw, nw / 2, [z0, 1.5, -1.0, 4.0], [100.0, 200.0, 300.0, 400.0], 0.0));
        }
    }
    v
}

fn mass_vals(&(nw, nk, z, k, split): &MassRow) -> Vec<(&'static str, Val)> {
    let mut r = vec![("nw", Val::Int(nw as i64)), ("nk", Val::Int(nk as i64)), ("split", Val::F32(split))];
    for (i, n) in ["z0", "z1", "z2", "z3"].into_iter().enumerate() {
        r.push((n, Val::F32(z[i])));
    }
    for (i, n) in ["k0", "k1", "k2", "k3"].into_iter().enumerate() {
        r.push((n, Val::F32(k[i])));
    }
    r
}

fn wheels(nw: usize, z: &[f32; 4]) -> Vec<[f32; 3]> {
    (0..nw).map(|w| [0.0, 0.0, z[w / 2]]).collect()
}

fn stock_zcg(&(nw, nk, z, k, split): &MassRow) -> Result<(f32, u32, u32), Trap> {
    let mut c = ZCg { split, front_mask: 0, rear_mask: 0, kerb: k[..nk].to_vec(), wheels: wheels(nw, &z) };
    c.call().unwrap().map(|zcg| (zcg, c.front_mask, c.rear_mask))
}

fn stock_inertia(&(nw, _, z, _, _): &MassRow) -> f32 {
    InertiaLength { wheels: wheels(nw, &z) }.call().unwrap().unwrap()
}

#[test]
fn mass_functions_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let input = mass_rows();
    let rows: Vec<_> = input.iter().map(mass_vals).collect();
    let Some(zcg) = emulate("mass-zcg", &rows) else { return };
    let Some(len) = emulate("mass-inertia-length", &rows) else { return };
    let mut asserts = 0;
    for ((i, r), l) in input.iter().zip(&zcg).zip(&len) {
        match stock_zcg(i) {
            Ok((z, front, rear)) => {
                assert!(r.error.is_none(), "{i:?}: emulator {:?}, translated ok", r.error);
                assert!(exact(z, f(r, "z_cg")), "{i:?}");
                assert_eq!((front, rear), (r.cols["front_mask"].parse().unwrap(), r.cols["rear_mask"].parse().unwrap()), "{i:?}");
            }
            Err(t) => {
                assert_eq!(t, Trap::Assert, "{i:?}");
                assert!(r.error.as_deref().is_some_and(|e| e.contains("interrupt 3") || e.contains("RaiseException")), "{i:?}: emulator {:?}", r.error);
                asserts += 1;
            }
        }
        assert!(l.error.is_none(), "{i:?}: {:?}", l.error);
        assert!(exact(stock_inertia(i), f(l, "L")), "{i:?}");
    }
    assert!(asserts > 0, "the index-check rows were not reached");
    println!("z_cg and inertia_length: {} rows bit exact ({asserts} index-check stops on both)", input.len());
}

#[test]
fn mass_functions_vs_ours() {
    if skip() {
        return;
    }
    let (mut dz, mut dm, mut dl) = (Diff::default(), Diff::default(), Diff::default());
    for i @ (nw, nk, z, k, split) in mass_rows() {
        let axle_z: Vec<f32> = z[..nw / 2].to_vec();
        match (stock_zcg(&i), wts_drive::mass::z_cg(&k[..nk], &axle_z, nw)) {
            (Ok((zc, front, rear)), Some(ours)) => {
                dz.add(zc, ours, || format!("{i:?}"));
                let (of, or) = wts_drive::mass::axle_groups(&axle_z, nw, split);
                dm.add(f32::from_bits(front ^ of | rear ^ or), 0.0, || format!("{i:?}: masks stock {front:#x}/{rear:#x} ours {of:#x}/{or:#x}"));
            }
            (Err(Trap::Assert), None) => {}
            (s, o) => panic!("{i:?}: stock {s:?}, ours {o:?}"),
        }
        let wz: Vec<f32> = wheels(nw, &z).iter().map(|w| w[2]).collect();
        dl.add(stock_inertia(&i), wts_drive::mass::inertia_length(&wz), || format!("{i:?}"));
    }
    dz.report("z_cg");
    dm.report("axle group masks");
    dl.report("inertia_length");
    assert_eq!(dm.differ + dl.differ, 0);
}

// ---- wheel radius read and tire rho (5.7 ABS input) ----

#[test]
fn wheel_radius_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let radii = [0.5f32, 0.52, 0.53, 0.54];
    let input: Vec<i64> = (0..6).collect();
    let rows: Vec<_> = input.iter().map(|&i| vec![("i", Val::Int(i)), ("n", Val::Int(4))]).collect();
    let Some(out) = emulate("translate-wheel-radius", &rows) else { return };
    for (&i, r) in input.iter().zip(&out) {
        let got = WheelRadius { wheel: i as u64, radius: radii.to_vec() }.call().unwrap();
        if i < 4 {
            assert!(r.error.is_none());
            assert!(exact(got.unwrap(), f(r, "r")), "wheel {i}");
        } else {
            assert_eq!(got, Err(Trap::Assert), "wheel {i}");
            assert!(r.error.as_deref().is_some_and(|e| e.contains("interrupt 3") || e.contains("RaiseException")), "wheel {i}: {:?}", r.error);
        }
    }
}

fn rho_rows() -> Vec<[f32; 3]> {
    let mut v = Vec::new();
    for r1 in [0.55, 0.5, 0.4999] {
        for vel in [-30.0, -10.0, -0.6, -0.50000006, -0.5, -0.4, -0.0, 0.0, 0.4, 0.5, 0.50000006, 0.51, 1.0, 10.0, 30.0] {
            for w in [-60.0, -20.0, -18.0, -10.0, -0.0, 0.0, 10.0, 20.0] {
                v.push([vel, w, r1]);
            }
        }
    }
    v
}

fn stock_rho([vel, w, r1]: [f32; 3]) -> f32 {
    TireRho { wheel: 1, velocity: vec![[0.0, 0.0], [0.0, vel]], omega: vec![0.0, w], radius: vec![0.5, r1] }.call().unwrap().unwrap()
}

#[test]
fn tire_rho_bit_exact_with_stock() {
    if skip() {
        return;
    }
    assert!(REPORT.contains("tire_rho") && REPORT.contains("calls translated: wheel_radius"));
    let input = rho_rows();
    let rows: Vec<_> = input.iter().map(|&[v, w, r1]| vec![("v", Val::F32(v)), ("w", Val::F32(w)), ("r1", Val::F32(r1))]).collect();
    let Some(out) = emulate("tire-rho", &rows) else { return };
    for (&i, r) in input.iter().zip(&out) {
        assert!(r.error.is_none(), "{i:?}: {:?}", r.error);
        assert!(exact(stock_rho(i), f(r, "rho")), "{i:?}");
    }
    // Index past either array: the function's own index check.
    let mut c = TireRho { wheel: 2, velocity: vec![[0.0, 5.0]; 2], omega: vec![1.0; 2], radius: vec![0.5; 4] };
    assert_eq!(c.call().unwrap(), Err(Trap::Assert));
    println!("tire_rho: {} rows bit exact", input.len());
}

#[test]
fn tire_rho_vs_ours() {
    if skip() {
        return;
    }
    let mut d = Diff::default();
    for i @ [vel, w, r1] in rho_rows() {
        d.add(stock_rho(i), wts_drive::tire_slip::wheel_ground_ratio(vel, w, r1), || format!("v {vel} w {w} r {r1}"));
    }
    d.report("tire_rho");
}

// ---- engine brake (3.8, BT-8) ----

/// Engine kinds are tokens of the `type` text of the engine definition.
fn diesel() -> i64 {
    wts_formats::token("diesel") as i64
}

fn electric() -> i64 {
    wts_formats::token("electric") as i64
}

fn ebrake_rows() -> Vec<(i64, [f32; 7])> {
    let mut v = Vec::new();
    for kind in [diesel(), electric()] {
        for clutch in [0.0, 0.01, -0.0] {
            for rpm_w in [0.0, 68.07, 94.25, 104.72, 125.66, 136.1357, 157.08, 261.8] {
                for boost in [0.0, 100.0] {
                    for lvl in [0.0, 0.333333, 0.666667, 1.0] {
                        // clutch, rad/s, idle, boost, torque, engine_brake, level
                        v.push((kind, [clutch, rpm_w, 650.0, boost, 2508.0, 2.0, lvl]));
                    }
                }
            }
        }
    }
    v
}

fn stock_ebrake(kind: i64, [clutch, rpm_w, idle, boost, tq, eb, lvl]: [f32; 7]) -> Result<f32, Trap> {
    EngineBrake {
        cold_boost: boost,
        engine_speed: rpm_w,
        clutch,
        level: lvl,
        kind: kind as u64,
        torque: tq,
        idle,
        brake_factor: eb,
    }
    .call()
    .unwrap()
}

#[test]
fn engine_brake_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let input = ebrake_rows();
    let rows: Vec<_> = input
        .iter()
        .map(|&(kind, [clutch, rpm_w, idle, boost, tq, eb, lvl])| {
            vec![
                ("type", Val::Int(kind)),
                ("clutch", Val::F32(clutch)),
                ("rpm_w", Val::F32(rpm_w)),
                ("idle", Val::F32(idle)),
                ("boost", Val::F32(boost)),
                ("tq", Val::F32(tq)),
                ("eb", Val::F32(eb)),
                ("lvl", Val::F32(lvl)),
            ]
        })
        .collect();
    let Some(out) = emulate("brake-engine", &rows) else { return };
    let (mut same, mut unmodelled) = (0, 0);
    for (&(kind, i), r) in input.iter().zip(&out) {
        assert!(r.error.is_none(), "{i:?}: {:?}", r.error);
        match stock_ebrake(kind, i) {
            Ok(t) => {
                assert!(exact(t, f(r, "T_eb")), "{kind:#x} {i:?}");
                same += 1;
            }
            Err(Trap::Unmodelled) => {
                assert_eq!(kind, electric(), "only the electric path calls the untranslated routine");
                unmodelled += 1;
            }
            Err(e) => panic!("{i:?}: {e:?}"),
        }
    }
    assert!(same > 0 && unmodelled > 0);
    println!("engine_brake: {same} rows bit exact, {unmodelled} electric rows stop at the untranslated motor-torque call");
}

#[test]
fn engine_brake_vs_ours() {
    if skip() {
        return;
    }
    let mut d = Diff::default();
    for (kind, i @ [clutch, rpm_w, idle, boost, tq, eb, lvl]) in ebrake_rows() {
        if kind != diesel() {
            continue;
        }
        let rpm = rpm_w * (30.0 / std::f32::consts::PI);
        let ours = wts_drive::brake_torque::diesel_engine_brake(clutch, rpm, idle, boost, tq, eb, lvl);
        d.add(stock_ebrake(kind, i).unwrap(), ours, || format!("{i:?}"));
    }
    d.report("engine_brake (diesel)");
}

// ---- combined slip ratio q (tire-slip B) ----

const MU: [[f32; 4]; 3] = [[0.75, 0.79, 0.9, 0.85], [0.07, 0.07, 0.1, 0.1], [1.5, 0.79, 1.8, 0.85]];

/// (along velocity, across velocity, wheel speed, radius, [kinetic x, kinetic y, static x, static y])
type QRow = (f32, f32, f32, f32, [f32; 4]);

fn q_rows() -> Vec<QRow> {
    let mut v = Vec::new();
    for mu in MU {
        for vlong in [0.0, 0.0005, 0.001, 0.0010001, 0.002, 0.01, 0.1, 0.5, 1.0, 2.0, 4.0, 8.0, 20.0, -1.0, -0.0] {
            for vlat in [0.0, 0.0005, 0.001, 0.0010001, 0.1, 0.5, 1.0, 2.0, 4.0, 8.0, -1.0] {
                for w in [0.0, -2.0, 3.0] {
                    v.push((vlong, vlat, w, 0.5, mu));
                }
            }
        }
    }
    v
}

fn stock_q(&(vlong, vlat, w, r, [kx, ky, sx, sy]): &QRow) -> f32 {
    let mut c = SlipQ {
        kinetic_x: vec![kx],
        kinetic_y: vec![ky],
        static_x: vec![sx],
        static_y: vec![sy],
        count: 1,
        q: vec![-99.0],
        velocity: vec![[vlat, vlong]],
        omega: vec![w],
        radius: vec![r],
    };
    c.call().unwrap().unwrap();
    c.q[0]
}

#[test]
fn slip_q_bit_exact_with_stock() {
    if skip() {
        return;
    }
    assert!(REPORT.contains("slip_q") && REPORT.contains("native routines: expf"));
    let input = q_rows();
    let rows: Vec<_> = input
        .iter()
        .map(|&(vlong, vlat, w, r, [kx, ky, sx, sy])| {
            vec![
                ("vlong", Val::F32(vlong)),
                ("vlat", Val::F32(vlat)),
                ("w", Val::F32(w)),
                ("r", Val::F32(r)),
                ("muk_x", Val::F32(kx)),
                ("muk_y", Val::F32(ky)),
                ("mus_x", Val::F32(sx)),
                ("mus_y", Val::F32(sy)),
            ]
        })
        .collect();
    let Some(out) = emulate("tireslip-q", &rows) else { return };
    for (i, r) in input.iter().zip(&out) {
        assert!(r.error.is_none(), "{i:?}: {:?}", r.error);
        assert!(exact(stock_q(i), f(r, "q")), "{i:?}: {} vs {}", stock_q(i), f(r, "q"));
    }
    println!("slip_q: {} rows bit exact", input.len());
}

#[test]
fn slip_q_vs_ours() {
    if skip() {
        return;
    }
    let mut d = Diff::default();
    for i @ (vlong, vlat, w, r, [kx, ky, sx, sy]) in q_rows() {
        let fr = wts_drive::tire_slip::Friction { kinetic: [kx, ky], stat: [sx, sy] };
        d.add(stock_q(&i), wts_drive::tire_slip::slip_ratio_q(vlong + r * w, vlat, &fr), || format!("{i:?}"));
    }
    d.report("slip_q");
}

// ---- lateral bristle step (tire-slip D3) ----

/// One lateral-step row: inputs of the oracle case `ocv-tireslip-lat` (two to four wheels, every wheel touching;
/// wheel 1 slides at `vy2`, the others at `vy`).
#[derive(Clone, Copy, Debug)]
struct LatRow {
    vy: f32,
    vy2: f32,
    zo: f32,
    q: f32,
    w: f32,
    ctype: i32,
    nw: u32,
    mask: u32,
}

const LAT_N: f32 = 30000.0;
const LAT_AY: f32 = 0.79;
const LAT_H: f32 = 0.0055556;

fn lat_rows() -> Vec<LatRow> {
    let mut v = Vec::new();
    for vy in [0.0, 0.01, 0.5, 2.0, -1.0, 8.0] {
        for vy2 in [0.5, 2.5, -3.0] {
            for zo in [0.0, 0.001, 0.0019, 0.0034, -0.0034, 0.01] {
                for q in [0.0, 0.37, 1.2] {
                    for (ctype, nw, mask) in [(0, 2, 0), (3, 2, 0), (3, 4, 0), (0, 4, 0), (0, 4, 0b0101), (0, 4, 0b1100), (0, 3, 0)] {
                        v.push(LatRow { vy, vy2, zo, q, w: if q == 0.37 { 0.7 } else { 1.0 }, ctype, nw, mask });
                    }
                }
            }
        }
    }
    v
}

/// The wheel-count branch of the lateral step is gated on two build-variant globals being equal; in stock they
/// never are (D3 item 3), so any two different values close it.
const GATE_CLOSED: (u64, u64) = (0, 1);

/// (new bristle of wheels 0 and 1, lateral force of wheels 0 and 1)
fn stock_lat(r: &LatRow) -> [f32; 4] {
    let mut c = SlipLateral {
        build_variant: GATE_CLOSED.0,
        variant_gate: GATE_CLOSED.1,
        step: LAT_H,
        force: vec![[0.0; 2]; 4],
        velocity: vec![[r.vy, 0.0], [r.vy2, 0.0], [r.vy, 0.0], [r.vy, 0.0]],
        contact: vec![1; 4],
        load: vec![LAT_N; 4],
        grip: r.w,
        count: r.nw,
        context: 0,
        side_mask: r.mask,
        kinetic_y: vec![LAT_AY; 4],
        q: vec![r.q; 4],
        bristle: vec![r.zo; 4],
        bristle_next: vec![0.0; 4],
        stiffness: 250.0,
        damping: 80.0,
        viscous: 0.1,
        locator_limit: 0.0,
        chassis_type: r.ctype,
        locators: Vec::new(),
    };
    c.call().unwrap().unwrap();
    [c.bristle[0], c.bristle[1], c.force[0][0], c.force[1][0]]
}

#[test]
fn slip_lateral_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let input = lat_rows();
    let rows: Vec<_> = input
        .iter()
        .map(|r| {
            vec![
                ("vy", Val::F32(r.vy)),
                ("vy2", Val::F32(r.vy2)),
                ("zo", Val::F32(r.zo)),
                ("q", Val::F32(r.q)),
                ("W", Val::F32(r.w)),
                ("ctype", Val::Int(r.ctype as i64)),
                ("nw", Val::Int(r.nw as i64)),
                ("mask", Val::Int(r.mask as i64)),
            ]
        })
        .collect();
    let Some(out) = emulate("ocv-tireslip-lat", &rows) else { return };
    for (i, r) in input.iter().zip(&out) {
        assert!(r.error.is_none(), "{i:?}: {:?}", r.error);
        let s = stock_lat(i);
        for (k, col) in ["z0new", "z1new", "Fy0", "Fy1"].iter().enumerate() {
            assert!(exact(s[k], f(r, col)), "{i:?} {col}: translated {} emulator {}", s[k], f(r, col));
        }
    }
    println!("slip_lateral: {} rows bit exact (4 outputs each)", input.len());
}

#[test]
fn slip_lateral_vs_ours() {
    if skip() {
        return;
    }
    use wts_drive::tire_slip as ts;
    let (mut dz, mut df) = (Diff::default(), Diff::default());
    for r in lat_rows() {
        let s = stock_lat(&r);
        let n = r.nw as usize;
        let vy = [r.vy, r.vy2, r.vy, r.vy];
        let mut z: Vec<f32> = (0..n).map(|i| ts::lateral_deflection(r.zo, vy[i], r.q, LAT_H, LAT_AY)).collect();
        ts::side_average(&mut z, &[true; 4][..n], r.mask);
        let scale = ts::lateral_scale(r.ctype as u32, n);
        for i in 0..2 {
            dz.add(s[i], z[i], || format!("{r:?} wheel {i}"));
            df.add(s[2 + i], ts::lateral_force(LAT_N, r.zo, z[i], vy[i], r.w, scale), || format!("{r:?} wheel {i}"));
        }
    }
    dz.report("slip_lateral bristle");
    df.report("slip_lateral force");
}
