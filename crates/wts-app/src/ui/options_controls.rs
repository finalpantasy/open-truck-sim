//! Options, Controls tab and bindings: the settled rules of `options-complete.md` 11.3, 11.4, 12.5, 13.6, 13.7, 13.9, 14.1,
//! 14.5 (OC-8 measured) and 15.3 (ATS 1.62.2.2). Pure data and functions; the menu rows call them. Controls-tab values are
//! `controls.sii` constants of the profile, not cvars. The stock axis defaults stay in `options_values.rs` and are called from here.
//! Stubs (open, not built): OC-8b capture dialog cancel and "cannot be used" lists and modifier rules (RUN OC-8b); OP-12 binding
//! lists (built at runtime); PR-3 wheel centering, self-aligning torque and the use of the 101-point curve; PR-4 device config
//! selection (13.7: data only); the full list of the Reset button (id 1100) handler beyond its label.

#![allow(dead_code)] // the menu rows adopt these in later rounds

use super::options_gfx::fmt_g;
use super::options_values::{controls_range, controls_text, steering_sens, AxisMode, STOCK_BRAKE, STOCK_CLUTCH, STOCK_THROTTLE};

// ---- 11.3 axis mode lists ----
/// Labels of the axis mode lists (locale `ax_mode_*`), in list order; entry i has flags `AXIS_MODE_LIST[i].flags()`.
pub const AXIS_MODE_LABELS: [&str; 4] = ["Normal", "Inverted", "Centered", "Inverted + centered"];
pub const AXIS_MODE_LIST: [AxisMode; 4] = [AxisMode::Normal, AxisMode::Inverted, AxisMode::Centered, AxisMode::InvertedCentered];
/// Stock axis modes and constants (11.3): (axis, mode). Steering, look up-down and look left-right have `c_ji* 0` (no centered flag in the stock list).
pub const STOCK_AXES: [(&str, AxisMode); 3] = [("throttle", STOCK_THROTTLE), ("brake", STOCK_BRAKE), ("clutch", STOCK_CLUTCH)];
pub const STOCK_JI_ZERO: [&str; 3] = ["c_jisteer", "c_jilookud", "c_jilooklr"];

// ---- 12.5 change handler and loader ----
/// Controller subtype (row 105): list index written to `c_relatsteer`; labels by index.
pub const STEER_SUBTYPE: [&str; 2] = ["relative", "absolute"];
/// Slider rows of FFB and the deadzones, in the order the spec lists rows and names (12.5): rows 134 to 142, 146, then 143 to 145.
const FFB_ROWS: [(i32, &str); 13] = [
    (134, "c_ff_hi_spd"),
    (135, "c_ff_lo_spd"),
    (136, "c_ff_fricton"),
    (137, "c_ff_engine"),
    (138, "c_ff_surface"),
    (139, "c_ff_bumps"),
    (140, "c_ff_collis"),
    (141, "c_ff_gearbox"),
    (142, "c_ff_undrstr"),
    (146, "c_ff_assist"),
    (143, "c_vff_surfac"),
    (144, "c_vff_bumps"),
    (145, "c_vff_collis"),
];
/// Rows 271 to 276 in token-table order (12.5).
const ATR_ROWS: [(i32, &str); 6] = [(271, "c_atr_abs"), (272, "c_atr_fail"), (273, "c_atr_start"), (274, "c_atr_wear"), (275, "c_atr_brake"), (276, "c_atr_clutch")];
/// Deadzone rows 160 to 260 by axis (12.5; axis order of 11.3 and 11.4).
const DEADZONE_ROWS: [(i32, &str); 6] = [(160, "c_steer_dz"), (180, "c_throt_dz"), (200, "c_brake_dz"), (220, "c_clutch_dz"), (240, "c_ud_dz"), (260, "c_lr_dz")];

/// Constants written when a Controls-tab row changes, at once (12.5). `s` is the slider integer, the toggle 0/1 or the list index/value.
/// Steering sensitivity (110) writes two constants.
pub fn controls_change(row: i32, s: i32) -> Vec<(&'static str, String)> {
    let v = f64::from(s);
    if row == 110 {
        return steering_sens(s).into_iter().collect();
    }
    if let Some(w) = controls_text(row, s) {
        return vec![w];
    }
    let x01 = |name: &'static str| vec![(name, fmt_g(v * 0.01))];
    match row {
        105 => vec![("c_relatsteer", s.to_string())],
        107 => vec![("g_trans", s.to_string())],
        108 => vec![("g_intelligent_transmission", i32::from(s != 0).to_string())],
        130 => vec![("c_ff_enabled", i32::from(s != 0).to_string())],
        270 => vec![("c_atr_enable", i32::from(s != 0).to_string())],
        _ => {
            for (id, name) in FFB_ROWS.iter().chain(ATR_ROWS.iter()).chain(DEADZONE_ROWS.iter()) {
                if *id == row {
                    return x01(name);
                }
            }
            Vec::new()
        }
    }
}
/// Slider range of a Controls row (14.1); `None` for rows that are not sliders.
pub fn controls_slider_range(row: i32) -> Option<(i32, i32)> {
    controls_range(row)
}
/// Steering sensitivity range check (14.1): 5..150 writes `c_rsteersens` 0.05..1.5 and `c_asteersens` 0.3..9.0 (ratio 6).
pub fn steering_sens_ends() -> [([(&'static str, String); 2], i32); 2] {
    [(steering_sens(5), 5), (steering_sens(150), 150)]
}

// ---- 15.3 Steam Input row 750 ----
/// Choice entries (locale keys, neither is in the en_us file); entry 0 advanced, entry 1 simple.
pub const STEAM_INPUT_KEYS: [&str; 2] = ["steam_input_mode_advanced", "steam_input_mode_simple"];
/// Related texts present in en_us (15.3).
pub const STEAM_INPUT_TEXTS: [(&str, &str); 2] = [("api_steam_input_simple", "Steam Input - In-game Mapping Mode (recommended)"), ("api_steam_input_advanced", "Steam Input - Steam Client Mapping Mode")];
/// Load: selection 1 when `c_stm_simple` >= 0.5, else 0; no selection when the constant is missing or -1.0.
pub fn steam_input_load(c_stm_simple: Option<f64>) -> Option<usize> {
    match c_stm_simple {
        None => None,
        Some(v) if v == -1.0 => None,
        Some(v) => Some(usize::from(v >= 0.5)),
    }
}
/// Reset button (Controls, Audio and Eye id 1100; keyboard id 1000; online id 1103), label from `@@reset_defaults@@`. The handler's full list of
/// writes is a stub (not read); only `c_stm_simple` 1.0 is settled.
pub const RESET_BUTTON_ID: i32 = 1100;
pub const RESET_LABEL: &str = "Reset to defaults";
pub const RESET_STM_SIMPLE: (&str, &str) = ("c_stm_simple", "1");

// ---- 11.4 and 14.5 OC-8 key conflict (measured) ----
/// One binding row: the function name and its slots (primary, secondary); `None` = N/A.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindRow {
    pub function: String,
    pub slots: [Option<String>; 2],
}
/// Result of assigning an input: the message under the list and whether Undo is enabled.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AssignResult {
    pub message: Option<String>,
    pub undo_enabled: bool,
}
/// Assign `input` to slot `slot` of the row `target` (measured RUN OC-8): when the input already belongs to another row, the key moves (the losing
/// row's slot shows N/A), the message is "Lost function assignment: <function>" and Undo is enabled. The cancel and "cannot be used" lists
/// and modifier rules are OC-8b (stub).
pub fn assign_binding(rows: &mut [BindRow], target: usize, slot: usize, input: &str) -> AssignResult {
    let mut out = AssignResult::default();
    for (i, r) in rows.iter_mut().enumerate() {
        for (j, s) in r.slots.iter_mut().enumerate() {
            if (i, j) != (target, slot) && s.as_deref() == Some(input) {
                *s = None;
                out.message = Some(format!("Lost function assignment: {}", r.function));
                out.undo_enabled = true;
            }
        }
    }
    rows[target].slots[slot] = Some(input.to_string());
    out
}

// ---- 13.6 force feedback data (def/force_feedback.sii, stock values) ----
/// All 48 fields, stock values, in the order of the spec. Names in code spans are the file's keys; the others are the spec's wording
/// (the exact key names of those fields are not stated). Periods and durations: the unit is not stated (PR-3).
pub const FFB_DATA: [(&str, f64); 48] = [
    ("engine_min_rpm", 500.0),
    ("engine_min_rpm_magnitude", 0.33),
    ("engine_max_rpm", 1500.0),
    ("engine_max_rpm_magnitude", 0.25),
    ("engine_load_magnitude", 1.0),
    ("engine_period_rpm_multiplier", 0.5),
    ("surface_period", 45000.0),
    ("surface lf vibration magnitude", 0.005),
    ("surface lf vibration min", 0.0),
    ("surface lf vibration max", 0.25),
    ("surface hf vibration magnitude", 0.25),
    ("surface hf vibration min", 0.0),
    ("surface hf vibration max", 0.3),
    ("surface hf vibration ratio", 0.1),
    ("surface_vibration_kick_chance", 0.1),
    ("surface vibration kick magnitude", 5.0),
    ("surface vibration kick decay speed", 15.0),
    ("collision duration", 210000.0),
    ("collision period", 70000.0),
    ("collision exponent", 0.3),
    ("collision vibration magnitude", 3.0),
    ("collision vibration duration", 500000.0),
    ("bump_duration", 210000.0),
    ("bump_period", 70000.0),
    ("bump_min_limit", 0.15),
    ("bump_max_limit", 4.0),
    ("bump_exponent", 2.0),
    ("gearbox_grind_magnitude_rpm_range", 900.0),
    ("gearbox_grind_magnitude_exponent", 0.5),
    ("gearbox_grind_min_period", 44000.0),
    ("gearbox_grind_max_period", 350000.0),
    ("gearbox_grind_period_exp", 0.75),
    ("understeer_min_angle_range", 4.0),
    ("understeer_max_angle_range", 10.0),
    ("understeer_min_period", 30000.0),
    ("understeer_max_period", 80000.0),
    ("bump vibration magnitude", 0.1),
    ("bump vibration factor", 1.0),
    ("bump vibration duration", 50000.0),
    ("bump vibration min limit", 5.0),
    ("bump vibration min value", 5.0),
    ("bump vibration max limit", 10.0),
    ("minibump vibration magnitude", 4.0),
    ("minibump vibration factor", 0.01),
    ("minibump vibration duration", 25000.0),
    ("minibump vibration min limit", 0.25),
    ("minibump vibration min value", 0.0),
    ("minibump vibration max limit", 0.5),
];
pub fn ffb_value(name: &str) -> f64 {
    FFB_DATA.iter().find(|(n, _)| *n == name).map(|(_, v)| *v).unwrap_or(f64::NAN)
}

// ---- 13.9 effect inputs, steps 1 to 6 (PR-3 narrowed) ----
/// Speed factor `f` = min(v / 90, 1), v in km/h (13.9 gate).
pub fn ffb_speed_factor(v_kmh: f64) -> f64 {
    (v_kmh / 90.0).min(1.0)
}
/// Step 1 engine vibration: (magnitude, period). `engine_on` false: magnitude 0 (period 0).
pub fn ffb_engine(engine_rad_s: f64, torque_fraction: f64, engine_on: bool) -> (f64, i64) {
    if !engine_on {
        return (0.0, 0);
    }
    let rpm = engine_rad_s.abs() * 9.549296;
    let (lo, hi) = (ffb_value("engine_min_rpm"), ffb_value("engine_max_rpm"));
    let (ml, mh) = (ffb_value("engine_min_rpm_magnitude"), ffb_value("engine_max_rpm_magnitude"));
    let r = (rpm - lo).clamp(0.0, hi - lo);
    let mag = (ml + (mh - ml) * r / (hi - lo)).max(torque_fraction * ffb_value("engine_load_magnitude"));
    (mag, (60_000_000.0 / (rpm * ffb_value("engine_period_rpm_multiplier"))) as i64)
}
/// Step 2 surface rumble: (signed amplitude, period). `sign` is the random sign (+1 or -1).
pub fn ffb_surface(roughness: f64, f: f64, sign: f64) -> (f64, i64) {
    (roughness.clamp(-1.0, 1.0) * f * sign, (ffb_value("surface_period") / f.max(0.02)) as i64)
}
/// Step 3 bump (impact `x`): `None` below `bump_min_limit`; else (signed magnitude, duration, period).
pub fn ffb_bump(x: f64, sign: f64) -> Option<(f64, i64, i64)> {
    let (mn, mx) = (ffb_value("bump_min_limit"), ffb_value("bump_max_limit"));
    if x < mn {
        return None;
    }
    let u = (x - mn).min(mx) / mx;
    Some((u.powf(ffb_value("bump_exponent")) * sign, ffb_value("bump_duration") as i64, ffb_value("bump_period") as i64))
}
/// Step 4 gearbox grind (`g` > 0): (a, period).
pub fn ffb_grind(g: f64) -> Option<(f64, i64)> {
    if g <= 0.0 {
        return None;
    }
    let range = ffb_value("gearbox_grind_magnitude_rpm_range");
    let a = (g.min(range) / range).powf(ffb_value("gearbox_grind_magnitude_exponent"));
    let (pmin, pmax) = (ffb_value("gearbox_grind_min_period"), ffb_value("gearbox_grind_max_period"));
    Some((a, (a.powf(ffb_value("gearbox_grind_period_exp")) * (pmin - pmax) + pmax) as i64))
}
/// Step 5 understeer (angle `a`, slip `s`, both > 0; `f` the speed factor): (magnitude, period).
pub fn ffb_understeer(a: f64, s: f64, f: f64) -> Option<(f64, i64)> {
    if a <= 0.0 || s <= 0.0 {
        return None;
    }
    let (amin, amax) = (ffb_value("understeer_min_angle_range"), ffb_value("understeer_max_angle_range"));
    let w = (a.clamp(amin, amax) - amin) / (amax - amin);
    let (pmin, pmax) = (ffb_value("understeer_min_period"), ffb_value("understeer_max_period"));
    Some((w * s, ((pmin - pmax) * f + pmax) as i64))
}
/// Step 6 steering assist level: clamp(input + offset, -1, 1).
pub fn ffb_assist(steering: f64, offset: f64) -> f64 {
    (steering + offset).clamp(-1.0, 1.0)
}
/// Per-effect output gain (trigger path): min(1, value x c_ff gain x data gain).
pub fn ffb_output(value: f64, c_ff_gain: f64, data_gain: f64) -> f64 {
    (value * c_ff_gain * data_gain).min(1.0)
}

// ---- 13.7 input device configs (data only; selection code is PR-4, stub) ----
/// The five force-feedback output curves (`input_force_feedback_lut`), each 101 values for input 0.00..1.00.
pub const FFB_LUTS: [&str; 5] = ["lg_gxx_lut", "lg_g92x_lut", "lg_df_lut", "tm_t150_lut", "tm_t248_lut"];
/// Spot values of `lg_gxx_lut` (index = input x 100): 0.0928 at 0, 0.4992 at 0.23, 0.8981 at 0.83, 0.9941 at 0.99.
pub const LG_GXX_SPOT: [(usize, f64); 4] = [(0, 0.0928), (23, 0.4992), (83, 0.8981), (99, 0.9941)];
/// FFB wheel groups: (product ids or vendor.product as the spec gives them, lut). The G920 product id and the vendor id of the Logitech units are
/// not stated in the spec; the group lists only the ids it does state.
pub const FFB_DEVICE_GROUPS: [(&[&str], &str); 5] = [
    (&["c299", "c29b", "c24f"], "lg_gxx_lut"),
    (&["c26e", "c266"], "lg_g92x_lut"),
    (&["c294", "c29a", "c298"], "lg_df_lut"),
    (&["044f.b677"], "tm_t150_lut"),
    (&["044f.b696"], "tm_t248_lut"),
];
/// Counts of the stock file: 27 units, 20 FFB wheels (9 evdev, 11 di8), 7 gamepads with generated buttons or an id only.
pub const DEVICE_COUNTS: (u32, u32, u32, u32, u32) = (27, 20, 9, 11, 7);
/// Gamepad generated buttons: stick halves -1.0..-0.5 and 0.5..1.0, trigger axis z at -1.0..-0.9 and 0.9..1.0 (`button_lt`, `button_rt`).
pub const GAMEPAD_STICK_RANGES: [(f64, f64); 2] = [(-1.0, -0.5), (0.5, 1.0)];
pub const GAMEPAD_TRIGGER_RANGES: [(f64, f64); 2] = [(-1.0, -0.9), (0.9, 1.0)];
/// Xbox gamepad ids with generated buttons (vendor 045e): products 028e, 02d1, 02dd, 02ff.
pub const XBOX_GENERATED: [&str; 4] = ["045e.028e", "045e.02d1", "045e.02dd", "045e.02ff"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_modes_12_5_14_1_and_steam_15_3() {
        // options-complete 11.3: the four lists and the stock pairs
        assert_eq!(AXIS_MODE_LIST.map(|m| m.flags()), [(0, 0), (0, 1), (1, 0), (1, 1)]);
        assert_eq!(STOCK_AXES[0].1.flags(), (1, 1));
        // 12.5 change handler: both steering constants; stock pair keeps ratio 6
        assert_eq!(controls_change(110, 40), vec![("c_rsteersens", "0.4".to_string()), ("c_asteersens", "2.4".to_string())]);
        assert_eq!(controls_change(125, 252), vec![("g_steer_anim_range", "2520".to_string())]);
        assert_eq!(controls_change(132, 100), vec![("c_ff_gain", "5".to_string())]);
        assert_eq!(controls_change(500, 50), vec![("g_pedal_clutch_range", "0.5".to_string())]);
        assert_eq!(controls_change(270, 1), vec![("c_atr_enable", "1".to_string())]);
        assert_eq!(controls_change(272, 150), vec![("c_atr_fail", "1.5".to_string())]);
        assert_eq!(controls_change(160, 100), vec![("c_steer_dz", "1".to_string())]);
        assert_eq!(controls_change(145, 200), vec![("c_vff_collis", "2".to_string())]);
        assert!(controls_change(9999, 1).is_empty());
        // 14.1 range ends: 5 -> 0.05 / 0.3, 150 -> 1.5 / 9.0
        let e = steering_sens_ends();
        assert_eq!((e[0].0[0].1.as_str(), e[0].0[1].1.as_str()), ("0.05", "0.3"));
        assert_eq!((e[1].0[0].1.as_str(), e[1].0[1].1.as_str()), ("1.5", "9"));
        assert_eq!(controls_slider_range(110), Some((5, 150)));
        // 15.3 Steam Input load rule
        assert_eq!((steam_input_load(Some(1.0)), steam_input_load(Some(0.5)), steam_input_load(Some(0.0))), (Some(1), Some(1), Some(0)));
        assert_eq!((steam_input_load(None), steam_input_load(Some(-1.0))), (None, None));
        assert_eq!((RESET_BUTTON_ID, RESET_LABEL), (1100, "Reset to defaults"));
    }

    #[test]
    fn key_conflict_moves_the_key_oc8() {
        // measured RUN OC-8: Start/Stop Engine Electricity <- E, which was Start/Stop Engine primary
        let mut rows = vec![
            BindRow { function: "Start/Stop Engine".into(), slots: [Some("keyboard.e".into()), None] },
            BindRow { function: "Start/Stop Engine Electricity".into(), slots: [None, None] },
        ];
        let r = assign_binding(&mut rows, 1, 0, "keyboard.e");
        assert_eq!(r.message.as_deref(), Some("Lost function assignment: Start/Stop Engine"));
        assert!(r.undo_enabled);
        assert_eq!((rows[0].slots[0].clone(), rows[1].slots[0].clone()), (None, Some("keyboard.e".to_string())));
        let r2 = assign_binding(&mut rows, 1, 1, "keyboard.f10");
        assert_eq!(r2, AssignResult::default());
    }

    #[test]
    fn ffb_table_and_effect_examples_13_6_13_9() {
        assert_eq!(FFB_DATA.len(), 48);
        assert_eq!(ffb_value("bump_max_limit"), 4.0);
        // step 1: rpm 1000, torque fraction 0.3 -> 0.3000 / 120000; rpm 500 -> 0.33 / 240000; rpm 1800 -> 0.25 / 66666
        let rad = |rpm: f64| rpm / 9.549296;
        let (m, p) = ffb_engine(rad(1000.0), 0.3, true);
        assert_eq!((format!("{m:.4}"), p), ("0.3000".to_string(), 120000));
        let (m, p) = ffb_engine(rad(500.0), 0.0, true);
        assert_eq!((format!("{m:.2}"), p), ("0.33".to_string(), 240000));
        let (m, p) = ffb_engine(rad(1800.0), 0.0, true);
        assert_eq!((format!("{m:.2}"), p), ("0.25".to_string(), 66666));
        assert_eq!(ffb_engine(rad(1000.0), 0.3, false).0, 0.0);
        // step 3: x = 1.15 -> u 0.25, magnitude 0.0625
        assert_eq!(ffb_bump(1.15, 1.0).map(|b| (b.0 * 1e4).round() / 1e4), Some(0.0625));
        assert_eq!(ffb_bump(0.1, 1.0), None);
        // step 4: g = 450 -> a 0.7071, period 114041; g >= 900 -> a 1, period 44000
        let (a, p) = ffb_grind(450.0).unwrap();
        assert_eq!((format!("{a:.4}"), p), ("0.7071".to_string(), 114041));
        assert_eq!(ffb_grind(2000.0), Some((1.0, 44000)));
        assert_eq!(ffb_grind(0.0), None);
        // step 2: 72 km/h -> f 0.8, period 56250; 1 km/h -> 2250000
        assert_eq!((ffb_speed_factor(72.0), ffb_surface(1.0, 0.8, 1.0).1, ffb_surface(1.0, ffb_speed_factor(1.0), 1.0).1), (0.8, 56250, 2250000));
        // step 5: A = 7, S = 0.5, 45 km/h -> 0.25 / 55000
        assert_eq!(ffb_understeer(7.0, 0.5, ffb_speed_factor(45.0)), Some((0.25, 55000)));
        assert_eq!(ffb_understeer(0.0, 0.5, 0.5), None);
        // step 6 and output gain
        assert_eq!((ffb_assist(0.8, 0.5), ffb_output(0.5, 5.0, 1.0)), (1.0, 1.0));
        assert_eq!(FFB_LUTS.len(), 5);
        assert_eq!(DEVICE_COUNTS.0, DEVICE_COUNTS.1 + DEVICE_COUNTS.4);
    }
}
