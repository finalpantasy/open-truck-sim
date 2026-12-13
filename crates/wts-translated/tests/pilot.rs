//! Translator pilot: the translated stock aligning-torque function against (1) the stored oracle rows,
//! (2) the live emulator on a dense sweep, (3) our own rule `wts_drive::tire_slip::align_torque`, plus its
//! assertion path and the native library routines it calls. Every test skips with a message when the game
//! (ROADWRIGHT_GAME_DIR) or the emulator is absent.

use wts_oracle::{Oracle, Val};
use wts_translated::{available, stock_align_torque, Trap, REPORT, STATUS};

const ALIGN: &str = include_str!("../../wts-drive/tests/data/tire_slip/tire-align.tsv");

fn skip() -> bool {
    if !available() {
        eprintln!("SKIPPED translator pilot: {STATUS}");
    }
    !available()
}

/// One wheel through the translated function.
fn stock(vx: f32, vz: f32, f: f32, contact: i32) -> f32 {
    let mut t = [99.0f32];
    stock_align_torque(1, &[contact], &[[vx, vz]], &[[f, 0.0]], &mut t).unwrap().unwrap();
    t[0]
}

fn ulps(a: f32, b: f32) -> u32 {
    if a == b {
        return 0;
    }
    let k = |x: f32| {
        let i = x.to_bits() as i32;
        if i < 0 { i32::MIN - i } else { i }
    };
    (k(a) as i64 - k(b) as i64).unsigned_abs() as u32
}

fn rows() -> Vec<[f32; 5]> {
    let mut lines = ALIGN.lines();
    assert_eq!(lines.next().unwrap().trim(), "vx\tvz\tF\tcontact\tMz");
    lines.map(|l| {
        let v: Vec<f32> = l.split('\t').map(|c| c.trim().parse().unwrap()).collect();
        [v[0], v[1], v[2], v[3], v[4]]
    })
    .collect()
}

#[test]
fn coverage_every_executed_instruction_is_lifted() {
    if skip() {
        return;
    }
    println!("{REPORT}");
    assert!(REPORT.contains("tire_align_torque: fingerprint") && REPORT.contains("matched 1 function"));
    assert!(REPORT.contains("native routines: atanf, expf"));
}

#[test]
fn oracle_rows_bit_exact() {
    if skip() {
        return;
    }
    let rows = rows();
    assert_eq!(rows.len(), 158);
    let mut worst = 0;
    for [vx, vz, f, c, mz] in rows {
        let got = stock(vx, vz, f, c as i32);
        worst = worst.max(ulps(got, mz));
        assert_eq!(got.to_bits(), mz.to_bits(), "vx {vx} vz {vz} F {f} contact {c}: translated {got}, oracle {mz}");
    }
    println!("158 oracle rows: bit exact (max {worst} ulp)");
}

/// A dense sweep through every branch: both thresholds on both axes, signs, zero, contact off.
fn sweep() -> Vec<[f32; 4]> {
    let speeds = [
        -30.0, -10.0, -2.5, -1.0, -0.3, -0.0101, -0.01, -0.0099, -0.003, -0.000101, -0.0001, -0.000099, -0.0, 0.0, 0.000099,
        0.0001, 0.000101, 0.004, 0.0099, 0.01, 0.0101, 0.07, 0.6, 1.0, 3.3, 12.0, 40.0,
    ];
    let mut v = Vec::new();
    for &vx in &speeds {
        for &vz in &speeds {
            for (f, c) in [(12500.0, 1), (-3.75, 2), (7000.0, 0)] {
                v.push([vx, vz, f, c as f32]);
            }
        }
    }
    v
}

#[test]
fn live_emulator_sweep_bit_exact() {
    if skip() {
        return;
    }
    let Some(o) = Oracle::for_test("tire-align") else { return };
    let input = sweep();
    let rows: Vec<_> = input
        .iter()
        .map(|&[vx, vz, f, c]| {
            vec![("vx", Val::F32(vx)), ("vz", Val::F32(vz)), ("F", Val::F32(f)), ("contact", Val::Int(c as i64))]
        })
        .collect();
    let out = o.run("tire-align", &rows).expect("emulator run");
    let mut exact = 0;
    for (&[vx, vz, f, c], r) in input.iter().zip(&out) {
        assert!(r.error.is_none(), "{:?}", r.error);
        let mz: f32 = r.cols["Mz"].parse().unwrap();
        let got = stock(vx, vz, f, c as i32);
        assert_eq!(got.to_bits(), mz.to_bits(), "vx {vx} vz {vz} F {f} contact {c}: translated {got}, emulator {mz}");
        exact += 1;
    }
    println!("{exact} live emulator rows: bit exact");
}

#[test]
fn matches_our_align_torque_rule() {
    if skip() {
        return;
    }
    let (mut worst, mut n) = (0u32, 0);
    for [vx, vz, f, c] in sweep() {
        let ours = wts_drive::tire_slip::align_torque(vx, vz, f, c != 0.0);
        let st = stock(vx, vz, f, c as i32);
        worst = worst.max(ulps(ours, st));
        n += 1;
        // Same tolerance as wts-drive's own oracle test (s5_aligning_torque_all_oracle_rows).
        assert!((ours - st).abs() <= 1e-3_f32.max(st.abs() * 1e-5), "vx {vx} vz {vz} F {f} contact {c}: ours {ours}, stock {st}");
    }
    println!("{n} sweep rows: align_torque within tolerance, max {worst} ulp from the translation");
}

#[test]
fn several_wheels_and_the_index_check() {
    if skip() {
        return;
    }
    let mut t = [5.0f32; 3];
    let v = [[1.0, 10.0], [0.0, 10.0], [-2.0, 4.0]];
    let f = [[1000.0, 0.0], [1000.0, 0.0], [-500.0, 0.0]];
    stock_align_torque(3, &[1, 1, 0], &v, &f, &mut t).unwrap().unwrap();
    assert_eq!(t, [stock(1.0, 10.0, 1000.0, 1), 0.0, 0.0]);
    // Count larger than an array: stock stops in its index check.
    let mut t = [5.0f32; 2];
    assert_eq!(stock_align_torque(2, &[1, 1], &v[..1], &f[..2], &mut t).unwrap(), Err(Trap::Assert));
    // Count zero: nothing written.
    let mut t = [5.0f32; 1];
    stock_align_torque(0, &[1], &v[..1], &f[..1], &mut t).unwrap().unwrap();
    assert_eq!(t, [5.0]);
}

/// The native routines bound to the calls (`rt::hle`) against the stock routines in the emulator, over the
/// inputs the aligning torque can give them: atan of any ratio, exp of -18 * alpha^2 with |alpha| < pi/2.
#[test]
fn native_routines_match_stock() {
    if skip() {
        return;
    }
    for (case, lo, hi, native) in [
        ("hle-atanf", -1.0e4f32, 1.0e4f32, wts_translate::rt::hle::atanf as fn(f32) -> f32),
        ("hle-expf", -44.5, 0.0, wts_translate::rt::hle::expf),
    ] {
        let Some(o) = Oracle::for_test(case) else { return };
        let n = 4000;
        let xs: Vec<f32> = (0..=n)
            .map(|i| {
                let t = i as f32 / n as f32;
                if case == "hle-atanf" { (t * 2.0 - 1.0).powi(5) * hi.max(-lo) } else { lo + (hi - lo) * t }
            })
            .collect();
        let rows: Vec<_> = xs.iter().map(|&x| vec![("x", Val::F32(x))]).collect();
        let out = o.run(case, &rows).expect("emulator run");
        let (mut worst, mut differ) = (0, 0);
        for (&x, r) in xs.iter().zip(&out) {
            assert!(r.error.is_none(), "{case} {x}: {:?}", r.error);
            let y: f32 = r.cols["y"].parse().unwrap();
            let d = ulps(native(x), y);
            worst = worst.max(d);
            differ += (d != 0) as u32;
        }
        println!("{case}: {} inputs, {differ} differ, max {worst} ulp", xs.len());
        assert_eq!(worst, 0, "{case}: native routine differs from stock");
    }
}
