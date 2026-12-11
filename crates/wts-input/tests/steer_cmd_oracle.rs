//! Oracle rows for the steering input shaping (spec truck-physics-complete IS-1, IS-2, IS-3, IS-4, IS-5, 7.1)
//! "Input shaping". Tables are copied from the oracle proof
//! folder into `tests/data/`; every row is run.

use wts_input::steer_cmd::*;

struct Table {
    cols: Vec<String>,
    rows: Vec<Vec<f32>>,
}

impl Table {
    fn parse(text: &str) -> Table {
        let mut lines = text.lines();
        let cols: Vec<String> = lines.next().unwrap().split('\t').map(String::from).collect();
        let rows = lines
            .filter(|l| !l.is_empty())
            .map(|l| l.split('\t').map(|x| x.parse::<f32>().unwrap()).collect())
            .collect();
        Table { cols, rows }
    }
    fn at(&self, row: &[f32], name: &str) -> f32 {
        let i = self.cols.iter().position(|c| c == name).unwrap_or_else(|| panic!("column {name}"));
        row[i]
    }
}

/// The oracle's own comparison: relative 3e-6 plus 3e-7 absolute.
fn ok(got: f32, want: f32) -> bool {
    (got as f64 - want as f64).abs() <= 3e-6 * (want as f64).abs() + 3e-7
}

fn run_input_table(text: &str, name: &str) {
    let t = Table::parse(text);
    assert!(!t.rows.is_empty());
    let mut failed = 0;
    for (n, r) in t.rows.iter().enumerate() {
        let g = |c: &str| t.at(r, c);
        let s = SteerSettings {
            s_r: g("s8c"),
            s_a: g("s90"),
            f_mouse: g("rel89") != 0.0,
            f_rate: g("m88") != 0.0,
            f_ac: g("k8b") != 0.0,
            n: g("func"),
            table: SpeedTable::default(),
        };
        let inp = SteerInput {
            abs_axis: g("a30"),
            rel_axis: g("a40"),
            key: g("key"),
            speed_ms: g("spd"),
            mass_kg: g("mass"),
            q: g("v730"),
            axis_mode: g("mode") as i32,
        };
        let mut acc = g("acc");
        let c = shape_steering(&s, &inp, &mut acc);
        let good = ok(c.st, g("st"))
            && ok(c.direction, g("v70"))
            && ok(c.rate, g("v74"))
            && ok(c.centering_rate, g("v78"))
            && ok(c.key, g("v7c"))
            && ok(c.extra, g("v80"))
            && ok(c.scale, g("v84"))
            && ok(acc, g("ac"));
        if !good {
            failed += 1;
            if failed <= 5 {
                eprintln!("{name} row {}: got {c:?} acc {acc}; want st {} v70 {} v74 {} v78 {} v7c {} v80 {} v84 {} ac {}",
                    n + 2, g("st"), g("v70"), g("v74"), g("v78"), g("v7c"), g("v80"), g("v84"), g("ac"));
            }
        }
    }
    assert_eq!(failed, 0, "{name}: {failed} of {} rows failed", t.rows.len());
}

#[test]
fn is2_absolute_axis_rows() {
    run_input_table(include_str!("data/ocv-input-abs.tsv"), "abs");
}

#[test]
fn is5_keyboard_second_input_rows() {
    run_input_table(include_str!("data/ocv-input-key.tsv"), "key");
}

#[test]
fn is3_is4_relative_axis_rows() {
    run_input_table(include_str!("data/ocv-input-rel2.tsv"), "rel2");
}

#[test]
fn is3_relative_axis_mode_field_rows() {
    run_input_table(include_str!("data/ocv-input-rel3.tsv"), "rel3");
}

#[test]
fn s7_1_steering_scale_stock_rows() {
    let t = Table::parse(include_str!("data/ocv-phys-steerctl.tsv"));
    let mut n = 0;
    for r in &t.rows {
        if t.at(r, "m0") != 1.25 {
            continue;
        }
        n += 1;
        let got = steering_scale(t.at(r, "v"), &SpeedTable::default());
        assert!(ok(got, t.at(r, "mo")), "v {} got {got} want {}", t.at(r, "v"), t.at(r, "mo"));
    }
    assert!(n > 1000);
}

#[test]
fn s7_1_steering_scale_at_rest_any_table() {
    let t = Table::parse(include_str!("data/ocv-phys-steerctl.tsv"));
    for r in t.rows.iter().filter(|r| t.at(r, "v") == 0.0) {
        let m0 = t.at(r, "m0");
        let tab = SpeedTable { m0, ..SpeedTable::default() };
        assert!(ok(steering_scale(0.0, &tab), t.at(r, "mo")));
    }
}

#[test]
fn s7_1_steering_scale_case_table_rows() {
    let t = Table::parse(include_str!("data/ocv-phys-steerctl.tsv"));
    for r in t.rows.iter().filter(|r| t.at(r, "m0") == 1.0) {
        let got = steering_scale(t.at(r, "v"), &SpeedTable { m0: 1.0, m100: 0.4, m_min: 0.2, m_max: 10.0 });
        assert!(ok(got, t.at(r, "mo")), "v {} got {got} want {}", t.at(r, "v"), t.at(r, "mo"));
    }
}

#[test]
fn s7_1_stock_points() {
    let t = SpeedTable::default();
    let kmh = |k: f32| steering_scale(k / 3.6, &t);
    assert!(ok(kmh(0.0), 1.25));
    assert!(ok(kmh(50.0), 0.875));
    assert!(ok(kmh(100.0), 0.5));
    assert!(ok(kmh(200.0), 0.25));
    // Speed sign is ignored.
    assert!(ok(steering_scale(-27.7778, &t), 0.5));
}

#[test]
fn is1_light_vehicle_boundary() {
    assert_eq!(light_vehicle_factor(4000.0), 2.0);
    assert_eq!(light_vehicle_factor(4000.5), 1.0);
}

#[test]
fn is5_q_is_open_and_defaults_to_zero() {
    assert_eq!(SteerInput::default().q, 0.0);
}
