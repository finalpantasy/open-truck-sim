//! Suspension force pieces against stored stock tables (spec `truck-physics-complete.md` 6.1, 6.3 to 6.5, SP-1, SP-3).
//! `phys-damper`: columns v, rreb, shi, c, F (6.3). `susp-bump` and `phys2-ar`: the six-wheel case of the suspension
//! step; `d_i` hit fraction, `x_i` compression, `k_i` spring scale, `F_i` wheel force, `vy` the wheel point's vertical
//! velocity. The case holds a per-wheel road bump factor `(1 + 2 b_g B)` constant (spec B4 note: it is not zeroed), so the
//! tests recover it from rows that need no other rule and then check the rule under test against it.

use wts_drive::phys_rules::*;
use wts_oracle::{check_table, parse_tsv, tables_dir, Cell, TableRow};

type Out = Vec<(&'static str, f64)>;

fn damper(r: &TableRow) -> Out {
    vec![("F", damper_force(r.get("c") as f32, r.get("v") as f32, r.get("rreb") as f32, r.get("shi") as f32) as f64)]
}

#[test]
fn damper_table() {
    for spec in ["parts-suspension-step", "truck-drivetrain"] {
        check_table(spec, "phys-damper", damper, 0.05);
    }
}

fn load(spec: &str, rule: &str) -> Option<wts_oracle::Table> {
    let path = tables_dir().join(spec).join(format!("{rule}.tsv"));
    match std::fs::read_to_string(&path) {
        Ok(t) => Some(parse_tsv(&t).unwrap()),
        Err(e) => {
            assert!(std::env::var("WTS_ORACLE_REQUIRED").map_or(true, |v| v != "1"), "{}: {e}", path.display());
            eprintln!("SKIP no table {}", path.display());
            None
        }
    }
}

fn col(t: &wts_oracle::Table, name: &str) -> usize {
    t.head.iter().position(|h| h == name).unwrap_or_else(|| panic!("no column {name}"))
}
fn num(t: &wts_oracle::Table, row: usize, name: &str) -> f64 {
    match &t.rows[row][col(t, name)] {
        Cell::Num(v) => *v,
        other => panic!("{name}: {other:?}"),
    }
}

/// SP-3: the same wheel at the same `d` with the point velocity below 0 versus above 0 differs by exactly the boost factor
/// (1 from d = 0.2 up), 6 wheels per row, 100 d values.
#[test]
fn bump_stop_boost_ratio() {
    let Some(t) = load("parts-suspension-step", "susp-bump") else { return };
    let mut pairs = 0;
    for a in 0..t.rows.len() {
        if num(&t, a, "vy") >= 0.0 {
            continue;
        }
        let b = (0..t.rows.len()).find(|&b| num(&t, b, "vy") > 0.0 && (0..6).all(|w| num(&t, b, &format!("d{w}")) == num(&t, a, &format!("d{w}")))).expect("partner row");
        for w in 0..6 {
            let d = num(&t, a, &format!("d{w}")) as f32;
            let ratio = num(&t, a, &format!("F{w}")) / num(&t, b, &format!("F{w}"));
            let want = (bump_stop_boost(d, -1.0) / bump_stop_boost(d, 1.0)) as f64;
            assert!((ratio - want).abs() < 3e-4 * want, "d {d} wheel {w}: table {ratio} ours {want}");
            pairs += 1;
        }
    }
    assert!(pairs >= 300, "only {pairs} wheel pairs");
}

/// 6.5: transfer on the first axle only, others unchanged. The bump factor of every wheel is recovered from the rows
/// with equal compression (no transfer there) and must be the same in all of them.
#[test]
fn anti_roll_axle_zero() {
    let Some(t) = load("parts-suspension-step", "phys2-ar") else { return };
    let mut bump = [None::<f64>; 6];
    for r in 0..t.rows.len() {
        let (x0, x1) = (num(&t, r, "x0") as f32, num(&t, r, "x1") as f32);
        if x0 != x1 {
            continue;
        }
        for w in 0..6 {
            let c = num(&t, r, &format!("F{w}")) / (spring_curve(num(&t, r, &format!("x{w}")) as f32) as f64 * num(&t, r, &format!("k{w}")));
            let known = *bump[w].get_or_insert(c);
            assert!((c - known).abs() < 1e-5, "wheel {w} bump factor drifts: {c} vs {known}");
        }
    }
    let bump = bump.map(|b| b.expect("a row with equal compression"));
    let (mut capped, mut moved) = (0, 0);
    for r in 0..t.rows.len() {
        let x = |w: usize| num(&t, r, &format!("x{w}")) as f32;
        let fs = |w: usize| spring_part(x(w), num(&t, r, &format!("k{w}")) as f32, 1.0, 0.0, 0.0) as f64 * bump[w];
        let ratio = anti_roll_ratio(x(0), x(1), num(&t, r, "ksb") as f32, num(&t, r, "ksbf") as f32);
        let (l, rr) = anti_roll_transfer(fs(0) as f32, fs(1) as f32, ratio);
        let want = [l as f64, rr as f64, fs(2), fs(3), fs(4), fs(5)];
        for (w, want) in want.iter().enumerate() {
            let got = num(&t, r, &format!("F{w}"));
            assert!((got - want).abs() <= 2e-4 * got.abs().max(1.0), "row {r} wheel {w}: table {got} ours {want}");
        }
        if ratio >= 0.6 {
            capped += 1;
        }
        if ratio > 0.0 {
            moved += 1;
        }
    }
    assert!(capped > 0 && moved > capped, "the table must reach the cap and the open range");
}

/// SP-3 and 6.4: stored load is F with boost and without the tilt fade; the body force carries the fade; lift above 0.9 cuts both.
#[test]
fn stored_load_and_tilt() {
    let up = wheel_force(10_000.0, 500.0, 0.1, -1.0, 0.0, 0.0);
    assert_eq!(up.stored_load, 10_500.0 * bump_stop_boost(0.1, -1.0));
    assert_eq!(up.body_force, up.stored_load);
    for deg in [0.0f32, 50.0, 65.0, 80.0, 120.0, 180.0] {
        let f = wheel_force(10_000.0, 500.0, 0.5, 1.0, 0.0, deg);
        assert_eq!(f.stored_load, 10_500.0, "stored load changes with tilt {deg}");
        assert!((f.body_force - 10_500.0 * (1.0 - (deg - 50.0).max(0.0) / 30.0).max(0.0)).abs() < 1e-2);
    }
    assert_eq!(wheel_force(10_000.0, 0.0, 0.5, 1.0, 0.95, 0.0).stored_load, 0.0);
    assert_eq!(wheel_force(-5000.0, 100.0, 0.5, 1.0, 0.0, 0.0).stored_load, 0.0, "a suspension never pulls");
    assert_eq!(bump_stop_boost(0.1, 0.0), 1.0, "exactly 0 gives no boost");
    assert_eq!(bump_stop_boost(0.2, -1.0), 1.0);
    assert_eq!(bump_stop_boost(0.0, -1.0), 2.25, "d = 0 gives 2.25 and the rule has no cap of its own");
}

/// 6.1: the table of samples, oddness and the tail.
#[test]
fn spring_curve_samples() {
    assert!((spring_curve(0.5) - 0.523).abs() < 1e-6);
    assert!((spring_curve(0.975) - (1.593 + 2.159) / 2.0).abs() < 1e-5);
    assert_eq!(spring_curve(-0.3), -spring_curve(0.3));
    assert!((spring_curve(1.2) - 2.159 * 1.2).abs() < 1e-5);
}
