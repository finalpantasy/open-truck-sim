//! Options, every tab except Graphics: the conversions the stock handlers apply between a control and its cvar text,
//! from `options-complete.md` (ATS 1.62.2.2). Pure functions; the menu rows call them. Float text is `%g`
//! (`options_gfx::fmt_g`). Controls-tab values are `controls.sii` constants, not cvars (NGO-F4).

use super::options_gfx::fmt_g;

/// Gameplay and Interface change handler, toggles (options-complete 4, OP-06): 1 if checked else 0, except Smart throttle
/// control `g_throttle_double_tap`, which writes 2.
#[allow(dead_code)]
pub fn toggle_text(cvar: &str, checked: bool) -> &'static str {
    match (cvar, checked) {
        ("g_throttle_double_tap", true) => "2",
        // Fade chat completely is inverted: checked writes 0 (new-game-options-complete NGO-R2, measured RUN NGO-4).
        ("g_chat_partial_fade_out", c) => if c { "0" } else { "1" },
        (_, true) => "1",
        _ => "0",
    }
}

/// Slider scale of a gameplay or interface cvar (options-complete 4): 0.01, 0.005, or 0.03 for road events.
#[allow(dead_code)]
pub fn slider_scale(cvar: &str) -> Option<f64> {
    match cvar {
        "g_cam_steering_value" | "g_cam_physics_value" | "g_cam_fov_speed" | "g_driveshaft_torque" | "g_suspension_stiffness" | "g_cabin_suspension_stiffness" | "g_bumps" | "g_bad_weather_factor" => Some(0.01),
        "g_truck_stability" | "g_trailer_stability" | "g_camera_horizon_lock" => Some(0.005),
        "g_road_events" => Some(0.03),
        _ => None,
    }
}

/// Integer slider value to cvar text (options-complete 4, 12.2, OP-06). `None` for a cvar with no plain scale.
#[allow(dead_code)]
pub fn slider_text(cvar: &str, s: i32) -> Option<String> {
    slider_scale(cvar).map(|k| fmt_g(f64::from(s) * k))
}

/// Brake intensity (12.2): slider 50..150, `9 ^ ((s - 50) / 100 - 0.5)`.
#[allow(dead_code)]
pub fn brake_intensity(s: i32) -> f64 {
    9f64.powf(f64::from(s.clamp(50, 150) - 50) / 100.0 - 0.5)
}
/// Brake intensity load: `50 + floor(100 log9(b) + 50.5)`; at or below 0.33 loads as 50.
#[allow(dead_code)]
pub fn brake_slider(b: f64) -> i32 {
    if b <= 0.33 {
        return 50;
    }
    (50 + (100.0 * b.ln() / 9f64.ln() + 50.5).floor() as i32).clamp(50, 150)
}
/// Job distance (12.2): slider 50..150, `25 ^ (0.5 - (s - 50) / 100)`.
#[allow(dead_code)]
pub fn job_distance(s: i32) -> f64 {
    25f64.powf(0.5 - f64::from(s.clamp(50, 150) - 50) / 100.0)
}
/// Job distance load: `v = max(0.5 - ln(d) / ln(25), 0)`, `s = floor(100 v + 0.5) + 50`; at or below 0.2 loads as 150.
#[allow(dead_code)]
pub fn job_slider(d: f64) -> i32 {
    if d <= 0.2 {
        return 150;
    }
    let v = (0.5 - d.ln() / 25f64.ln()).max(0.0);
    ((100.0 * v + 0.5).floor() as i32 + 50).clamp(50, 150)
}

/// `g_trans` list (options-complete 4): (label, value) in list order.
#[allow(dead_code)]
pub const TRANSMISSION: [(&str, i32); 4] = [("Simple automatic", 0), ("Real automatic", 3), ("Sequential", 1), ("H-Shifter", 2)];
/// `g_emergency_brake` labels by value; any other value shows no selection (4).
#[allow(dead_code)]
pub fn emergency_brake_label(v: i32) -> Option<&'static str> {
    ["Disabled", "Only vehicles", "Full detection"].get(usize::try_from(v).ok()?).copied()
}
/// `g_trailer_cables_mode` entries 0..4 (4, data order).
#[allow(dead_code)]
pub const TRAILER_CABLES: [&str; 5] = ["None", "First player trailer", "Player trailers", "Player trailers & first traffic trailers", "Player & all traffic trailers"];
/// Auto camera centering delay: seconds for entries 0..5 (4); entry 0 is "Disabled" (12.3).
#[allow(dead_code)]
pub const CAM_CENTER_DELAY: [f32; 6] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
/// Camera movement speed entries (4, 12.3): (label, `g_cam_auto_move_speed`, `g_cam_auto_move_interior_mult`).
#[allow(dead_code)]
pub const CAM_MOVE: [(&str, f32, f32); 4] = [("Instant", 0.0, 1.0), ("Fast", 1.9, 1.5), ("Medium", 1.0, 1.6), ("Slow", 0.6, 2.0)];
/// The loader picks the entry by speed alone (within 0.01, last match wins), so a fresh 0.0 / 1.6 shows Instant (12.3).
#[allow(dead_code)]
pub fn cam_move_entry(speed: f32) -> Option<usize> {
    CAM_MOVE.iter().rposition(|e| (speed - e.1).abs() < 0.01)
}
/// Parking difficulty list (12.3): the cvar is the index.
#[allow(dead_code)]
pub const PARKING: [&str; 4] = ["Always select", "Safe parking", "Skilled parking", "Random parking"];

/// Weight unit list entries write these texts (options-complete 5, 12.3).
#[allow(dead_code)]
pub const WEIGHT_TEXT: [&str; 4] = ["kg", "lb", "lb_short", "lb_only"];
/// Reading back: `lb` 1, `lb_short` 2, `lb_only` 3, anything else 0 (12.3).
#[allow(dead_code)]
pub fn weight_entry(text: &str) -> usize {
    match text {
        "lb" => 1,
        "lb_short" => 2,
        "lb_only" => 3,
        _ => 0,
    }
}
/// The other unit rows write the list index as integer text (12.3, 5): `g_mph`, `g_fahrenheit`, `g_psi`, `g_gallon`, `g_mpg`, `g_clock_24`.
pub fn unit_text(index: usize) -> String {
    index.to_string()
}

/// Shifter Toggles use Switch Mode (options-complete 15.4, row 2110) is a binding style, not a cvar: checked = 2 (switch, the input drives the
/// on/off pair), unchecked = 1 (toggle, the input drives `...tgl`). It never touches `g_hshifter_synchronized`.
#[allow(dead_code)]
pub fn shifter_style(checked: bool) -> u8 {
    if checked { 2 } else { 1 }
}
/// The `controls.sii` mixes of Shifter Toggle 1 (row 2070) and 2 (row 2080): (on, off, tgl).
#[allow(dead_code)]
pub const SHIFTER_MIXES: [[&str; 3]; 2] = [["gearsel1on", "gearsel1off", "gearsel1tgl"], ["gearsel2on", "gearsel2off", "gearsel2tgl"]];
/// Row change (15.4): each toggle that has a binding of the switchable kind (`Some(style)`) with the old style takes the new one; others are left.
/// A keyboard-only profile (both `None`) is left unchanged.
#[allow(dead_code)]
pub fn shifter_rewrite(styles: [Option<u8>; 2], checked: bool) -> [Option<u8>; 2] {
    let (new, old) = (shifter_style(checked), shifter_style(!checked));
    styles.map(|s| s.map(|v| if v == old { new } else { v }))
}
/// Box state on load comes from Shifter Toggle 1's binding only (15.4); no switchable binding gives `None`.
#[allow(dead_code)]
pub fn shifter_box_load(toggle1: Option<u8>) -> Option<bool> {
    toggle1.map(|v| v == 2)
}

/// Audio (options-complete 3, 11.1, 14.3): a volume slider is whole percent 0..100 and writes `s x 0.01`.
pub fn volume_text(percent: i32) -> String {
    fmt_g(f64::from(percent.clamp(0, 100)) * 0.01)
}
/// Load truncates `float(cvar) x 100` (14.3); stored 0.53 and 0.59 read one lower (the float product loses a unit).
pub fn volume_load(text: &str) -> i32 {
    (text.parse::<f32>().unwrap_or(0.0) * 100.0) as i32
}
/// Audio toggles of 11.1 (OP-09): (cvar, text) for control id `id` set to `on`. 309 is inverted: checked writes 0.
#[allow(dead_code)]
pub fn audio_toggle(id: i32, on: bool) -> Option<(&'static str, String)> {
    let b = |x: bool| u8::from(x).to_string();
    let name = match id {
        201 => "g_voice_navigation",
        303 => "s_reverse_enabled",
        304 => "s_rumble_enabled",
        305 => "s_noise_windows",
        306 => "s_noise_aero",
        307 => "s_reverb_cabin",
        308 => "s_reverb_world",
        309 => return Some(("s_suspend_sound", b(!on))),
        310 => "s_bus_passengers_enabled",
        701 => "s_cb_radio_noise_enabled",
        702 => "s_cb_radio_beep_enabled",
        703 => "s_cb_radio_beep_own",
        _ => return None,
    };
    Some((name, b(on)))
}
/// CB beep type (11.1): entry 0 writes `roger01`, other entries their name.
#[allow(dead_code)]
pub fn cb_beep_text(entry: usize, name: &str) -> String {
    if entry == 0 { "roger01".into() } else { name.to_string() }
}
/// Audio driver (11.1): the first list entry "- system default driver -" writes the empty text.
#[allow(dead_code)]
pub fn audio_driver_text(entry: usize, text: &str) -> String {
    if entry == 0 { String::new() } else { text.to_string() }
}

/// Online tab (options-complete 11.2, OP-11): ids 1000, 1001, 1002 write 0/1; 1103 resets the three to -1, -1, 1.
#[allow(dead_code)]
pub fn online_toggle(id: i32, on: bool) -> Option<(&'static str, &'static str)> {
    let t = if on { "1" } else { "0" };
    match id {
        1000 => Some(("g_news", t)),
        1001 => Some(("g_online_loading_screens", t)),
        1002 => Some(("g_online_billboards", t)),
        _ => None,
    }
}
#[allow(dead_code)]
pub const ONLINE_RESET: [(&str, &str); 3] = [("g_news", "-1"), ("g_online_loading_screens", "-1"), ("g_online_billboards", "1")];

/// Controller axis modes (options-complete 11.3, OP-10): the pair (`c_jz<axis>` centered, `c_ji<axis>` inverted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisMode {
    Normal,
    Inverted,
    Centered,
    InvertedCentered,
}
impl AxisMode {
    #[allow(dead_code)]
    pub fn flags(self) -> (u8, u8) {
        match self {
            AxisMode::Normal => (0, 0),
            AxisMode::Inverted => (0, 1),
            AxisMode::Centered => (1, 0),
            AxisMode::InvertedCentered => (1, 1),
        }
    }
    #[allow(dead_code)]
    pub fn from_flags(centered: u8, inverted: u8) -> AxisMode {
        match (centered != 0, inverted != 0) {
            (false, false) => AxisMode::Normal,
            (false, true) => AxisMode::Inverted,
            (true, false) => AxisMode::Centered,
            (true, true) => AxisMode::InvertedCentered,
        }
    }
    /// Raw axis a in -1..1 mapped by the mode: centered uses the raw axis, else the full range `a x -0.5 + 0.5`; inverted negates.
    #[allow(dead_code)]
    pub fn map(self, a: f32) -> f32 {
        let (c, i) = self.flags();
        let v = if c == 1 { a } else { a * -0.5 + 0.5 };
        if i == 1 { -v } else { v }
    }
}
/// Stock modes (11.3): throttle, brake, clutch.
pub const STOCK_THROTTLE: AxisMode = AxisMode::InvertedCentered;
pub const STOCK_BRAKE: AxisMode = AxisMode::Centered;
pub const STOCK_CLUTCH: AxisMode = AxisMode::Inverted;
/// Stock deadzones (11.3): steering 0, the other five axes 0.1.
#[allow(dead_code)]
pub const STOCK_DEADZONES: [(&str, f32); 6] = [("c_steer_dz", 0.0), ("c_throt_dz", 0.1), ("c_brake_dz", 0.1), ("c_clutch_dz", 0.1), ("c_ud_dz", 0.1), ("c_lr_dz", 0.1)];

/// Controls tab (options-complete 12.5, OP-10): steering sensitivity slider s writes `c_rsteersens` = s x 0.01 and `c_asteersens` = x 6.
pub fn steering_sens(s: i32) -> [(&'static str, String); 2] {
    let r = f64::from(s) * 0.01;
    [("c_rsteersens", fmt_g(r)), ("c_asteersens", fmt_g(r * 6.0))]
}
/// The loader shows round(100 x `c_rsteersens`).
#[allow(dead_code)]
pub fn steering_sens_load(c_rsteersens: f64) -> i32 {
    (100.0 * c_rsteersens).round() as i32
}
/// Other Controls-tab writes (12.5): (scale, constant text) by row id. Deadzone rows 160..260 and FFB rows s x 0.01.
pub fn controls_text(row: i32, s: i32) -> Option<(&'static str, String)> {
    let v = f64::from(s);
    match row {
        120 => Some(("c_steer_func", fmt_g(v * 0.01))),
        125 => Some(("g_steer_anim_range", format!("{}", s * 10))),
        500 => Some(("g_pedal_clutch_range", fmt_g(v * 0.01))),
        132 => Some(("c_ff_gain", fmt_g(v * 0.05))),
        _ => None,
    }
}
/// Slider ranges of the Controls tab (options-complete 14.1; new-game-options-complete 6, NGO-R1 points here): row id to (min, max).
pub fn controls_range(row: i32) -> Option<(i32, i32)> {
    match row {
        110 => Some((5, 150)),
        120 => Some((0, 200)),
        125 => Some((0, 252)),
        132 => Some((0, 200)),
        134..=142 | 146 => Some((0, 100)),
        143..=145 => Some((0, 200)),
        271..=276 => Some((0, 200)),
        160 | 180 | 200 | 220 | 240 | 260 => Some((0, 100)),
        _ => None,
    }
}
/// Cursor speed row 610 (options-complete 14.4): integer slider 200..1000.
#[allow(dead_code)]
pub const CURSOR_SPEED: (i32, i32) = (200, 1000);

/// Brightness (options-complete 12.6): slider s writes the gray offset `clamp(s / 100, 0, 1) x 8 - 4`, printed `%g`.
#[allow(dead_code)]
pub fn gray_offset_text(s: i32) -> String {
    fmt_g((f64::from(s) / 100.0).clamp(0.0, 1.0) * 8.0 - 4.0)
}
/// The cvar that receives it: the HDR pair on an HDR display (12.6).
#[allow(dead_code)]
pub fn gray_offset_cvar(hdr: bool) -> &'static str {
    if hdr { "r_hdr_display_gray_offset" } else { "r_sdr_display_gray_offset" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::options_gfx::Cvars;
    use wts_save::options::{self as nopt, File};

    #[test]
    fn gameplay_handler_op06_section4_and_acceptance7() {
        // options-complete 4, OP-06, 7: acceptance numbers 4 and 5; scales
        assert_eq!(toggle_text("g_throttle_double_tap", true), "2");
        assert_eq!(toggle_text("g_throttle_double_tap", false), "0");
        assert_eq!(toggle_text("g_hardcore_simulation", true), "1");
        assert_eq!(slider_text("g_truck_stability", 100).as_deref(), Some("0.5"));
        assert_eq!(slider_text("g_bumps", 29).as_deref(), Some("0.29"));
        assert_eq!(slider_text("g_road_events", 100).as_deref(), Some("3"));
        assert!(slider_text("g_mph", 1).is_none());
        assert_eq!(TRANSMISSION[1], ("Real automatic", 3));
        assert_eq!(emergency_brake_label(2), Some("Full detection"));
        assert_eq!(emergency_brake_label(3), None);
        assert_eq!((TRAILER_CABLES.len(), CAM_CENTER_DELAY[5]), (5, 5.0));
        // a toggle changes its cvar at once: no apply step between the change and the text
        let mut cv = Cvars::default();
        cv.set("g_throttle_double_tap", toggle_text("g_throttle_double_tap", true));
        assert_eq!(cv.get("g_throttle_double_tap"), Some("2"));
    }

    #[test]
    fn curves_12_2_and_lists_12_3() {
        // options-complete 12.2, 12.3: brake and job-distance curves, camera movement, parking, weight units
        assert_eq!(fmt_g(brake_intensity(100)), "1");
        assert_eq!(fmt_g(brake_intensity(50)), "0.333333");
        assert_eq!(fmt_g(brake_intensity(150)), "3");
        assert_eq!((brake_slider(1.0 / 3.0), brake_slider(1.0), brake_slider(3.0), brake_slider(0.2)), (50, 100, 150, 50));
        assert_eq!(fmt_g(job_distance(50)), "5");
        assert_eq!(fmt_g(job_distance(100)), "1");
        assert_eq!(fmt_g(job_distance(150)), "0.2");
        assert_eq!((job_slider(5.0), job_slider(1.0), job_slider(0.2), job_slider(0.1)), (50, 100, 150, 150));
        for s in 50..=150 {
            assert_eq!(brake_slider(brake_intensity(s)), s, "brake {s}");
            assert_eq!(job_slider(job_distance(s)), s, "job {s}");
        }
        assert_eq!(cam_move_entry(0.0), Some(0));
        assert_eq!(cam_move_entry(1.9), Some(1));
        assert_eq!(cam_move_entry(0.6), Some(3));
        assert_eq!(cam_move_entry(0.3), None);
        assert_eq!(PARKING[3], "Random parking");
        assert_eq!((weight_entry("lb"), weight_entry("lb_short"), weight_entry("lb_only"), weight_entry("tons")), (1, 2, 3, 0));
        assert_eq!(WEIGHT_TEXT[3], "lb_only");
        assert_eq!(unit_text(2), "2");
    }

    #[test]
    fn audio_section3_11_1_14_3_and_online_11_2() {
        // options-complete 3, 11.1, OP-09, 14.3: percent to text, the 0.53 and 0.59 round-trip quirk, inverted toggle
        assert_eq!(volume_text(75), "0.75");
        let bad: Vec<i32> = (0..=100).filter(|&p| volume_load(&volume_text(p)) != p).collect();
        assert_eq!(bad, [53, 59]);
        assert_eq!(volume_load("0.53"), 52);
        assert_eq!(audio_toggle(309, true), Some(("s_suspend_sound", "0".to_string())));
        assert_eq!(audio_toggle(305, true), Some(("s_noise_windows", "1".to_string())));
        assert!(audio_toggle(999, true).is_none());
        assert_eq!(cb_beep_text(0, "x"), "roger01");
        assert_eq!(audio_driver_text(0, "dev"), "");
        // options-complete 11.2, OP-11: online toggles and reset
        assert_eq!(online_toggle(1002, true), Some(("g_online_billboards", "1")));
        assert_eq!(ONLINE_RESET[1], ("g_online_loading_screens", "-1"));
        assert!(online_toggle(1101, true).is_none(), "the page buttons write no cvar");
    }

    #[test]
    fn controller_11_3_12_5_14_1_and_brightness_12_6() {
        // options-complete 11.3, OP-10, 12.5, 14.1, 14.4, 12.6
        assert_eq!(AxisMode::Inverted.flags(), (0, 1));
        assert_eq!(AxisMode::from_flags(1, 1), STOCK_THROTTLE);
        assert_eq!((STOCK_BRAKE.flags(), STOCK_CLUTCH.flags()), ((1, 0), (0, 1)));
        assert_eq!(AxisMode::Normal.map(1.0), 0.0);
        assert_eq!(AxisMode::Centered.map(0.25), 0.25);
        assert_eq!(AxisMode::Inverted.map(-1.0), -1.0);
        assert_eq!(STOCK_DEADZONES[0], ("c_steer_dz", 0.0));
        let [a, b] = steering_sens(40);
        assert_eq!((a.1.as_str(), b.1.as_str()), ("0.4", "2.4"));
        assert_eq!(steering_sens_load(0.4), 40);
        assert_eq!(controls_text(132, 100), Some(("c_ff_gain", "5".to_string())));
        assert_eq!(controls_text(125, 252), Some(("g_steer_anim_range", "2520".to_string())));
        assert_eq!(controls_range(110), Some((5, 150)));
        assert_eq!(controls_range(143), Some((0, 200)));
        assert_eq!(controls_range(240), Some((0, 100)));
        assert_eq!(CURSOR_SPEED, (200, 1000));
        assert_eq!((gray_offset_text(0), gray_offset_text(50), gray_offset_text(100), gray_offset_text(150), gray_offset_text(-20)), ("-4".into(), "0".into(), "4".into(), "4".into(), "-4".into()));
        assert_eq!(gray_offset_cvar(true), "r_hdr_display_gray_offset");
    }

    #[test]
    fn chat_fade_inverted_and_shifter_switch_style() {
        assert_eq!((toggle_text("g_chat_partial_fade_out", true), toggle_text("g_chat_partial_fade_out", false)), ("0", "1"));
        assert_eq!(toggle_text("g_chat_close_automatic", true), "1");
        assert_eq!((shifter_style(true), shifter_style(false)), (2, 1));
        assert_eq!(shifter_rewrite([Some(1), Some(2)], true), [Some(2), Some(2)]);
        assert_eq!(shifter_rewrite([Some(2), None], false), [Some(1), None]);
        assert_eq!(shifter_rewrite([None, None], true), [None, None]);
        assert_eq!((shifter_box_load(Some(2)), shifter_box_load(None)), (Some(true), None));
        assert_eq!(SHIFTER_MIXES[1][2], "gearsel2tgl");
    }

    #[test]
    fn new_game_options_where_saved_4_5_6_7_8() {
        // new-game-options-complete 4, 4.1, 5, 6, 7, 8, NGO-F1, NGO-F2, NGO-R1: the save file of each row, worked examples, acceptance 3 and 4
        assert_eq!(nopt::file_of("g_mph"), Some(File::Profile));
        assert_eq!(nopt::file_of("s_master_volume"), Some(File::Local));
        assert_eq!(nopt::file_of("r_mode_width"), Some(File::Home));
        assert_eq!(nopt::file_of("t_limit_fps"), Some(File::Home));
        assert_eq!(nopt::find("g_mph").map(|c| c.2), Some("0"));
        // change Length units: only the profile file changes; Master volume: only config_local; FPS limit: only the home file
        let mut cv = Cvars::default();
        let before = [cv.file_text(File::Home), cv.file_text(File::Profile), cv.file_text(File::Local)];
        cv.set("g_mph", "1");
        assert_eq!((cv.file_text(File::Home), cv.file_text(File::Local)), (before[0].clone(), before[2].clone()));
        assert_ne!(cv.file_text(File::Profile), before[1]);
        cv.set("s_master_volume", volume_text(75));
        assert!(cv.file_text(File::Local).contains("uset s_master_volume \"0.75\""));
        // the three value ranges of NGO-R1: audio percent, camera and ranges all come from this module
        assert_eq!((volume_text(0), volume_text(100)), ("0".to_string(), "1".to_string()));
        assert_eq!(slider_text("g_cam_fov_speed", 200).as_deref(), Some("2"));
        assert_eq!(cv.file_text(File::Home).lines().count(), 2, "header and blank line only: no home cvar was set");
    }
}
