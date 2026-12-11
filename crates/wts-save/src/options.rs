//! Options as cvars, from the behavior spec `new-game-options-complete.md` (partial build: rules tagged
//! `[code]`, `[data]` or `[measured]`). The table below is every row of the spec's 4.1 and 4.1b
//! (NGO-F1: name, value type, code default, file) plus the change-hook flag (NGO-A6); it is generated from
//! the spec tables, one entry per cvar, and tested against the spec's counts and worked examples.
//!
//! Coverage: NGO-F1/F2 [`CVARS`], [`file_of`]; NGO-F3 [`config_text`]; NGO-D4 [`NEW_PROFILE_FIRST_WRITE`];
//! NGO-P2 to P4 [`limit_name`], [`name_error`]; NGO-S1, S2, S10 [`START`], [`PREVIEW_START`].
//! Open and not built: NGO-1 (restart rows' visible effect), NGO-2 (live pick-up of no-hook rows), NGO-3
//! (cloud contents), NGO-4 (three row pairings), OC-2/OC-3/OC-4 slider ranges.

/// Where a cvar is saved (NGO-F1; `Controls` = the profile `controls.sii` constants, NGO-F4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    /// Home `config.cfg`, shared by every profile.
    Home,
    /// Profile `config.cfg`.
    Profile,
    /// Profile `config_local.cfg`.
    Local,
    /// Profile `controls.sii` (not a cvar file; constants and bindings).
    Controls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    Int,
    Float,
    Text,
}

/// `(name, type, code default text, file, has change hook)`. An empty default is the empty string.
pub type Cvar = (&'static str, Ty, &'static str, File, bool);

/// The profile `config.cfg` first write at creation (NGO-D4).
pub const NEW_PROFILE_FIRST_WRITE: [(&str, &str); 4] = [("g_show_tutorial_hints", "1"), ("g_desktop_tutorial", "1"), ("g_input_configured", "0"), ("g_park_brake_init", "0")];

/// New-career starting state (NGO-S1, S2, S9): money, clock minutes, XP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    pub money: i64,
    pub game_time_min: u32,
    pub xp: u32,
    pub bank_app_enabled: bool,
}

/// NGO-S1/S2/S3: $1,500, 10:00 on day 0, XP 0, bank app off, no loan.
pub const START: Start = Start { money: 1500, game_time_min: 600, xp: 0, bank_app_enabled: false };
/// NGO-S10: the preview start (not reachable from New Career).
pub const PREVIEW_START: Start = Start { money: 500_000, game_time_min: 600, xp: 100_000, bank_app_enabled: false };

/// NGO-P2: the name box keeps the first 20 characters (characters, not bytes).
pub fn limit_name(text: &str) -> String {
    text.chars().take(20).collect()
}

/// NGO-P4: what refuses a name: empty (`You have to enter your name!`) or byte-equal to an existing
/// profile of the same storage (`profile_already_exists`). No trimming: spaces-only is accepted.
pub fn name_error(name: &str, existing: &[&str]) -> Option<&'static str> {
    if name.is_empty() {
        Some("You have to enter your name!")
    } else if existing.iter().any(|e| e.as_bytes() == name.as_bytes()) {
        Some("profile_already_exists")
    } else {
        None
    }
}

pub fn find(name: &str) -> Option<&'static Cvar> {
    CVARS.iter().find(|c| c.0 == name)
}

/// The file a cvar is saved in (NGO-F1), `None` for a name not in the options table.
pub fn file_of(name: &str) -> Option<File> {
    find(name).map(|c| c.3)
}

/// NGO-F3: header line, blank line, then `uset <name> "<text>"` per entry.
pub fn config_text(entries: &[(&str, &str)]) -> String {
    let mut s = String::from("# prism3d variable config data\n\n");
    for (n, v) in entries {
        s.push_str(&format!("uset {n} \"{v}\"\n"));
    }
    s
}

/// The default entries of one file in table order (what a fresh file holds for the options rows).
pub fn defaults(file: File) -> Vec<(&'static str, &'static str)> {
    CVARS.iter().filter(|c| c.3 == file).map(|c| (c.0, c.2)).collect()
}

pub const CVARS: &[Cvar] = &[
    ("r_fullscreen", Ty::Int, "1", File::Home, false),
    ("r_fullscreen_borderless", Ty::Int, "1", File::Home, false),
    ("r_mode_width", Ty::Int, "0", File::Home, false),
    ("r_mode_height", Ty::Int, "0", File::Home, false),
    ("r_mode_refresh", Ty::Int, "0", File::Home, false),
    ("r_vsync", Ty::Int, "1", File::Home, true),
    ("t_limit_fps", Ty::Int, "300", File::Home, false),
    ("t_limit_fps_inactive", Ty::Int, "30", File::Home, false),
    ("r_scale_x", Ty::Float, "1.0", File::Home, true),
    ("r_scale_y", Ty::Float, "1.0", File::Home, true),
    ("r_aa", Ty::Int, "6", File::Home, false),
    ("r_taa_tuning", Ty::Int, "0", File::Home, false),
    ("r_taa_luma_sharpen", Ty::Float, "1.0", File::Home, false),
    ("r_texture_detail", Ty::Int, "0", File::Home, false),
    ("r_anisotropy_factor", Ty::Float, "0.25", File::Home, false),
    ("r_normal_maps", Ty::Int, "1", File::Home, false),
    ("g_reflection_scale", Ty::Int, "0", File::Home, true),
    ("g_reflection", Ty::Int, "3", File::Home, false),
    ("r_deferred_mirrors", Ty::Int, "1", File::Home, false),
    ("r_mirror_scale_x", Ty::Float, "1.0", File::Home, true),
    ("r_mirror_scale_y", Ty::Float, "1.0", File::Home, true),
    ("r_mirror_view_distance", Ty::Float, "80.0", File::Home, false),
    ("r_sun_shadow_quality", Ty::Int, "3", File::Home, false),
    ("r_sun_shadow_texture_size", Ty::Int, "3", File::Home, false),
    ("r_far_shadow_disable", Ty::Int, "0", File::Home, false),
    ("r_interior_shadow", Ty::Int, "1", File::Home, true),
    ("r_ssao", Ty::Int, "2", File::Home, false),
    ("g_light_distance_factor", Ty::Float, "1.0", File::Home, false),
    ("g_light_span_factor", Ty::Float, "1.0", File::Home, false),
    ("g_auto_traffic_headlights", Ty::Int, "1", File::Home, false),
    ("g_vehicle_flare_lights", Ty::Int, "1", File::Home, false),
    ("r_dof", Ty::Int, "1", File::Home, false),
    ("r_sunshafts", Ty::Int, "1", File::Home, false),
    ("g_veg_detail", Ty::Int, "2", File::Home, false),
    ("g_grass_density", Ty::Int, "2", File::Home, false),
    ("g_tire_smoke", Ty::Int, "0", File::Home, false),
    ("g_pedestrian", Ty::Int, "1", File::Home, false),
    ("s_master_volume", Ty::Float, "0.75", File::Local, true),
    ("s_master_mute", Ty::Int, "0", File::Local, true),
    ("s_output_driver", Ty::Text, "", File::Home, true),
    ("s_ui_music_volume", Ty::Float, "0.5", File::Local, true),
    ("s_intro_music_volume", Ty::Float, "0.5", File::Local, false),
    ("s_music_volume", Ty::Float, "0.5", File::Local, true),
    ("s_ui_volume", Ty::Float, "0.5", File::Local, true),
    ("s_radio_volume", Ty::Float, "0.5", File::Local, true),
    ("s_suspend_sound", Ty::Int, "1", File::Home, false),
    ("s_truck_engine_volume", Ty::Float, "0.5", File::Local, true),
    ("s_truck_exhaust_volume", Ty::Float, "0.5", File::Local, true),
    ("s_truck_turbo_volume", Ty::Float, "0.5", File::Local, true),
    ("s_truck_effects_volume", Ty::Float, "0.5", File::Local, true),
    ("s_truck_noise_volume", Ty::Float, "0.5", File::Local, true),
    ("s_trailer_volume", Ty::Float, "0.5", File::Local, true),
    ("s_reverse_enabled", Ty::Int, "1", File::Profile, false),
    ("s_interior_volume", Ty::Float, "0.5", File::Local, true),
    ("s_bus_passengers_enabled", Ty::Int, "1", File::Profile, false),
    ("s_noise_windows", Ty::Int, "1", File::Profile, false),
    ("s_noise_aero", Ty::Int, "1", File::Profile, false),
    ("s_reverb_cabin", Ty::Int, "1", File::Profile, true),
    ("s_rumble_enabled", Ty::Int, "1", File::Profile, false),
    ("s_traffic_volume", Ty::Float, "0.5", File::Local, true),
    ("s_ambient_volume", Ty::Float, "0.5", File::Local, true),
    ("s_world_volume", Ty::Float, "0.5", File::Local, true),
    ("s_reverb_world", Ty::Int, "1", File::Profile, true),
    ("s_navigation_volume", Ty::Float, "0.5", File::Local, true),
    ("g_voice_navigation", Ty::Int, "0", File::Profile, true),
    ("g_voice_navigation_pack", Ty::Text, "", File::Profile, true),
    ("g_speed_warning", Ty::Int, "0", File::Profile, true),
    ("s_voiceover_volume", Ty::Float, "0.5", File::Local, true),
    ("s_cbeffects_volume", Ty::Float, "0.5", File::Local, true),
    ("s_cb_radio_noise_enabled", Ty::Int, "1", File::Profile, false),
    ("s_cb_radio_beep_enabled", Ty::Int, "1", File::Profile, false),
    ("s_cb_radio_beep_own", Ty::Int, "0", File::Profile, false),
    ("s_cb_radio_beep_type", Ty::Text, "roger01", File::Profile, true),
    ("g_fatigue", Ty::Int, "1", File::Profile, false),
    ("g_mandatory_break", Ty::Int, "1", File::Profile, false),
    ("g_police", Ty::Int, "1", File::Profile, false),
    ("g_job_distance", Ty::Float, "1.0", File::Profile, false),
    ("g_job_distance_limit", Ty::Float, "1.0", File::Profile, false),
    ("g_parking_difficulty", Ty::Int, "0", File::Profile, true),
    ("g_road_events", Ty::Float, "1.0", File::Profile, false),
    ("g_bad_weather_factor", Ty::Float, "0.07", File::Profile, false),
    ("g_time_zones", Ty::Int, "0", File::Profile, true),
    ("g_show_game_blockers", Ty::Int, "1", File::Profile, true),
    ("g_trans", Ty::Int, "0", File::Local, true),
    ("g_adaptive_shift", Ty::Float, "0.0", File::Profile, false),
    ("g_intelligent_transmission", Ty::Int, "0", File::Home, false),
    ("g_truck_stability", Ty::Float, "0.5", File::Profile, true),
    ("g_cabin_suspension_stiffness", Ty::Float, "1.0", File::Profile, true),
    ("g_suspension_stiffness", Ty::Float, "1.0", File::Profile, true),
    ("g_driveshaft_torque", Ty::Float, "0.0", File::Profile, false),
    ("g_brake_intensity", Ty::Float, "1.0", File::Local, false),
    ("g_hardcore_simulation", Ty::Int, "0", File::Profile, false),
    ("g_fuel_simulation", Ty::Int, "0", File::Profile, false),
    ("g_bumps", Ty::Float, "1.0", File::Home, false),
    ("g_toy_physics", Ty::Int, "1", File::Local, true),
    ("g_use_speed_limiter", Ty::Int, "", File::Profile, false),
    ("g_acc", Ty::Float, "0.0", File::Profile, false),
    ("g_cruise_control_smart", Ty::Float, "5.0", File::Profile, false),
    ("g_cruise_control_grid", Ty::Float, "5.0", File::Profile, false),
    ("g_lane_assistant", Ty::Int, "0", File::Profile, false),
    ("g_blind_spot", Ty::Int, "1", File::Profile, false),
    ("g_rain_sensor", Ty::Int, "0", File::Home, false),
    ("g_engine_start_auto", Ty::Int, "1", File::Profile, false),
    ("g_automatic_headlights", Ty::Int, "0", File::Profile, false),
    ("g_automatic_high_beams", Ty::Int, "0", File::Profile, false),
    ("g_blinker_auto_off", Ty::Int, "1", File::Profile, false),
    ("g_park_brake_init", Ty::Int, "0", File::Profile, false),
    ("g_motor_brake_auto", Ty::Int, "0", File::Profile, false),
    ("g_retarder_auto", Ty::Int, "0", File::Profile, false),
    ("g_hill_brake_assist", Ty::Int, "1", File::Profile, false),
    ("g_abs", Ty::Int, "1", File::Home, false),
    ("g_anti_slip", Ty::Int, "1", File::Home, false),
    ("g_emergency_brake", Ty::Int, "0", File::Profile, false),
    ("g_emergency_brake_mode", Ty::Int, "0", File::Profile, false),
    ("g_auto_diff_lock", Ty::Int, "0", File::Profile, false),
    ("g_axle_drop_auto", Ty::Int, "1", File::Profile, false),
    ("g_throttle_double_tap", Ty::Int, "1", File::Profile, false),
    ("g_trailer_advanced_coupling", Ty::Int, "0", File::Profile, true),
    ("g_trailer_cables_mode", Ty::Int, "2", File::Home, true),
    ("g_trailer_stability", Ty::Float, "0.5", File::Profile, true),
    ("c_minvert", Ty::Float, "0.0", File::Controls, false),
    ("g_cam_steering", Ty::Int, "0", File::Local, false),
    ("g_cam_steering_value", Ty::Float, "1.0", File::Local, false),
    ("g_cam_steering_reverse", Ty::Int, "1", File::Local, false),
    ("g_cam_blinker", Ty::Int, "0", File::Profile, false),
    ("g_cam_physics", Ty::Int, "1", File::Profile, true),
    ("g_cam_physics_value", Ty::Float, "1.0", File::Profile, true),
    ("g_camera_horizon_lock", Ty::Float, "0.5", File::Profile, false),
    ("g_cam_fov_speed", Ty::Float, "1.0", File::Profile, false),
    ("g_cam_auto_center_delay", Ty::Float, "0.0", File::Local, false),
    ("g_cam_auto_move_speed", Ty::Float, "0.0", File::Local, false),
    ("g_cam_interior_zoom", Ty::Int, "0", File::Local, false),
    ("g_desktop_bcg", Ty::Text, "config", File::Profile, false),
    ("g_desktop_rnd", Ty::Int, "0", File::Profile, false),
    ("g_desktop_fadeout", Ty::Int, "60", File::Home, false),
    ("g_hud_speed_limit", Ty::Int, "1", File::Profile, false),
    ("g_hud_speed_warning", Ty::Int, "0", File::Profile, false),
    ("g_adviser_keep_hidden", Ty::Int, "0", File::Profile, false),
    ("g_mirrors_keep_hidden", Ty::Int, "0", File::Profile, false),
    ("g_hud_notifications_keep_hidden", Ty::Int, "0", File::Profile, true),
    ("g_gps_navigation", Ty::Int, "3", File::Profile, false),
    ("g_gps_routing_mode", Ty::Int, "0", File::Profile, true),
    ("g_ui_map_align", Ty::Int, "0", File::Profile, false),
    ("g_proximity_exploration", Ty::Int, "1", File::Profile, false),
    ("g_reg_setting", Ty::Text, "", File::Profile, true),
    ("g_name_localization", Ty::Int, "1", File::Profile, false),
    ("g_mp_name_tags", Ty::Int, "1", File::Profile, false),
    ("g_chat_activate", Ty::Int, "1", File::Profile, false),
    ("g_chat_close_automatic", Ty::Int, "0", File::Profile, false),
    ("g_chat_partial_fade_out", Ty::Int, "0", File::Profile, false),
    ("g_chat_fade_out_timer", Ty::Int, "5", File::Profile, false),
    ("g_lang", Ty::Text, "", File::Profile, false),
    ("g_name_localization_secondary", Ty::Int, "0", File::Profile, false),
    ("g_currency", Ty::Int, "0", File::Profile, true),
    ("g_clock_24", Ty::Int, "1", File::Profile, false),
    ("g_mph", Ty::Int, "0", File::Profile, true),
    ("g_pounds", Ty::Text, "kg", File::Profile, true),
    ("g_fahrenheit", Ty::Int, "0", File::Profile, false),
    ("g_mpg", Ty::Int, "0", File::Profile, false),
    ("g_gallon", Ty::Int, "0", File::Profile, false),
    ("g_psi", Ty::Int, "0", File::Profile, false),
    ("g_show_tutorial_hints", Ty::Int, "1", File::Profile, true),
    ("g_cutscenes", Ty::Int, "1", File::Profile, false),
    ("g_heavy_cargo_popup", Ty::Int, "1", File::Profile, false),
    ("g_adviser_auto_parking", Ty::Int, "1", File::Profile, false),
    ("g_steer_autocenter", Ty::Int, "1", File::Local, false),
    ("i_controller_cursor_speed", Ty::Float, "800.0", File::Home, true),
    ("c_asteersens", Ty::Float, "2.4", File::Controls, false),
    ("c_rsteersens", Ty::Float, "0.4", File::Controls, false),
    ("c_steer_func", Ty::Float, "0.0", File::Controls, false),
    ("g_steer_anim_range", Ty::Int, "900", File::Local, false),
    ("c_ff_enabled", Ty::Float, "1.0", File::Controls, false),
    ("c_ff_gain", Ty::Float, "5.0", File::Controls, false),
    ("c_ff_hi_spd", Ty::Float, "1.0", File::Controls, false),
    ("c_ff_lo_spd", Ty::Float, "0.5", File::Controls, false),
    ("c_ff_fricton", Ty::Float, "0.5", File::Controls, false),
    ("c_ff_engine", Ty::Float, "0.0", File::Controls, false),
    ("c_ff_surface", Ty::Float, "0.2", File::Controls, false),
    ("c_ff_bumps", Ty::Float, "1.0", File::Controls, false),
    ("c_ff_collis", Ty::Float, "1.0", File::Controls, false),
    ("c_ff_gearbox", Ty::Float, "0.32", File::Controls, false),
    ("c_ff_undrstr", Ty::Float, "0.5", File::Controls, false),
    ("c_ff_assist", Ty::Float, "0.5", File::Controls, false),
    ("c_vff_surfac", Ty::Float, "1.0", File::Controls, false),
    ("c_vff_bumps", Ty::Float, "1.0", File::Controls, false),
    ("c_vff_collis", Ty::Float, "1.0", File::Controls, false),
    ("c_steer_dz", Ty::Float, "0.0", File::Controls, false),
    ("c_throt_dz", Ty::Float, "0.1", File::Controls, false),
    ("c_brake_dz", Ty::Float, "0.1", File::Controls, false),
    ("c_clutch_dz", Ty::Float, "0.1", File::Controls, false),
    ("g_pedal_clutch_range", Ty::Float, "1.0", File::Local, false),
    ("c_ud_dz", Ty::Float, "0.1", File::Controls, false),
    ("c_lr_dz", Ty::Float, "0.1", File::Controls, false),
    ("g_hshifter_layout", Ty::Text, "splitter", File::Local, true),
    ("g_hshifter_layout_shifting", Ty::Int, "1", File::Local, false),
    ("g_hshifter_split", Ty::Int, "3", File::Local, false),
    ("g_hshifter_synchronized", Ty::Int, "1", File::Local, false),
    ("g_color_feedback", Ty::Int, "0", File::Home, true),
    ("g_news", Ty::Int, "-1", File::Home, false),
    ("g_online_loading_screens", Ty::Int, "-1", File::Home, false),
    ("g_online_billboards", Ty::Int, "1", File::Profile, false),
    ("s_cbeffects_mute", Ty::Int, "0", File::Local, true),
    ("s_voiceover_mute", Ty::Int, "0", File::Local, true),
    ("s_intro_music_mute", Ty::Int, "0", File::Local, false),
    ("s_ui_music_mute", Ty::Int, "0", File::Local, true),
    ("s_ui_mute", Ty::Int, "0", File::Local, true),
    ("s_navigation_mute", Ty::Int, "0", File::Local, true),
    ("s_music_mute", Ty::Int, "0", File::Local, true),
    ("s_radio_mute", Ty::Int, "0", File::Local, true),
    ("s_interior_mute", Ty::Int, "0", File::Local, true),
    ("s_ambient_mute", Ty::Int, "0", File::Local, true),
    ("s_world_mute", Ty::Int, "0", File::Local, true),
    ("s_traffic_mute", Ty::Int, "0", File::Local, true),
    ("s_trailer_mute", Ty::Int, "0", File::Local, true),
    ("s_truck_noise_mute", Ty::Int, "0", File::Local, true),
    ("s_truck_effects_mute", Ty::Int, "0", File::Local, true),
    ("s_truck_turbo_mute", Ty::Int, "0", File::Local, true),
    ("s_truck_exhaust_mute", Ty::Int, "0", File::Local, true),
    ("s_truck_engine_mute", Ty::Int, "0", File::Local, true),
    ("r_interior", Ty::Int, "1", File::Local, false),
    ("r_steering_wheel", Ty::Int, "1", File::Local, false),
    ("g_eye_preset_5", Ty::Text, "", File::Local, false),
    ("g_eye_preset_4", Ty::Text, "", File::Local, false),
    ("g_eye_preset_3", Ty::Text, "", File::Local, false),
    ("g_eye_preset_2", Ty::Text, "", File::Local, false),
    ("g_eye_preset_1", Ty::Text, "", File::Local, false),
    ("g_eye_enable", Ty::Int, "0", File::Local, true),
    ("g_cam_parking", Ty::Int, "1", File::Local, false),
    ("g_cam_window_block", Ty::Float, "0.0", File::Local, false),
    ("g_cam_auto_move_interior_mult", Ty::Float, "1.6", File::Local, false),
    ("g_clutch_brake", Ty::Float, "0.0", File::Local, false),
    ("g_baked_vehicle", Ty::Int, "1", File::Local, true),
    ("g_force_economy_reset", Ty::Int, "0", File::Local, false),
    ("g_input_configured", Ty::Int, "0", File::Local, false),
];


/// Row text rules of the Options screens that live at the cvar level (options-complete 0.4, 0.5, 11.2, 12.3,
/// 12.4, 12.6, 14.1, 14.3, 14.4, 15.5). Screens in `wts-app` call these; each is tested below.
pub mod rows {
    use super::{find, File};

    /// options-complete 0.4: a whole value prints as `%d`.
    pub fn int_text(v: i64) -> String {
        v.to_string()
    }

    /// options-complete 0.4 and 12.6: `%g`-style text (shortest form, no trailing zeros, no exponent for these ranges).
    pub fn g_text(v: f64) -> String {
        let r = (v * 1e6).round() / 1e6;
        let s = format!("{r}");
        if s == "-0" { "0".into() } else { s }
    }

    /// options-complete 0.5: "Reset to defaults" writes each listed cvar's default text; `None` for a name outside the table.
    pub fn reset_text(name: &str) -> Option<&'static str> {
        find(name).map(|c| c.2)
    }

    /// options-complete 11.2: the Online reset (id 1103) writes `g_news`, `g_online_loading_screens`, `g_online_billboards`
    /// as -1, -1, 1; the toggles (1000, 1001, 1002) write 0 or 1.
    pub const ONLINE_RESET: [(&str, &str); 3] = [("g_news", "-1"), ("g_online_loading_screens", "-1"), ("g_online_billboards", "1")];
    pub fn online_toggle(id: u32, on: bool) -> Option<(&'static str, &'static str)> {
        let name = match id {
            1000 => "g_news",
            1001 => "g_online_loading_screens",
            1002 => "g_online_billboards",
            _ => return None,
        };
        Some((name, if on { "1" } else { "0" }))
    }

    /// options-complete 12.4: code defaults of the HDR, peak-brightness and eye cvars (not rows of the NGO table).
    pub const HDR_EYE_DEFAULTS: [(&str, &str); 6] = [
        ("r_hdr_display_black", "-1.0"),
        ("r_hdr_display_white", "-1.0"),
        ("r_hdr_display_gray_offset", "0.0"),
        ("r_peak_brightness", "1.0"),
        ("g_eye_pause", "0"),
        ("g_eye_pause_gaze", "3000"),
    ];
    /// options-complete 12.4: HDR white preview scale.
    pub const HDR_WHITE_PREVIEW_SCALE: f64 = 0.0125;
    /// options-complete 12.4: seconds the keep-settings prompt counts down from.
    pub const KEEP_SETTINGS_SECONDS: u32 = 20;

    /// options-complete 15.5: the eye screen Reset (id 1100) writes the defaults of `g_eye_pause` and `g_eye_pause_gaze` only
    /// (whether it clears the presets and `g_eye_enable` is not read: RUN OC-4e).
    pub fn eye_reset() -> [(&'static str, &'static str); 2] {
        [("g_eye_pause", "0"), ("g_eye_pause_gaze", "3000")]
    }
    /// options-complete 15.5: slider 110 is enabled only while `g_eye_pause` is above 1; it holds 0..300.
    pub fn eye_gaze_slider_enabled(g_eye_pause: i32) -> bool {
        g_eye_pause > 1
    }

    /// options-complete 12.3: weight unit entries (kg and tonnes, lb and long tons, lb and short tons, lb only).
    pub const WEIGHT_TEXTS: [&str; 4] = ["kg", "lb", "lb_short", "lb_only"];
    /// options-complete 12.3: reading back, any other text is entry 0.
    pub fn weight_entry(text: &str) -> usize {
        WEIGHT_TEXTS.iter().position(|t| *t == text).unwrap_or(0)
    }

    /// options-complete 12.3: parking difficulty list index 0..3 (Always select, Safe, Skilled, Random) is the cvar text.
    pub fn parking_text(index: i32) -> String {
        int_text(i64::from(index.clamp(0, 3)))
    }

    /// options-complete 14.4: cursor speed row 610 range.
    pub const CURSOR_SPEED_RANGE: (i32, i32) = (200, 1000);

    /// options-complete 14.1: Controls tab slider rows as `(row id, min, max, scale)`; the cvar text is `s x scale`.
    pub const CONTROL_SLIDERS: [(u32, i32, i32, f64); 8] = [
        (110, 5, 150, 0.01),  // steering sensitivity, see `steering_sens`
        (120, 0, 200, 0.01),  // c_steer_func 0..2.0
        (125, 0, 252, 10.0),  // g_steer_anim_range 0..2520
        (132, 0, 200, 0.05),  // c_ff_gain 0..10.0
        (134, 0, 100, 0.01),  // FFB centering to assist 0..1.0
        (143, 0, 200, 0.01),  // c_vff_surfac, c_vff_bumps, c_vff_collis 0..2.0
        (271, 0, 200, 0.01),  // c_atr_* 0..2.0
        (160, 0, 100, 0.01),  // six deadzones 0..1.0
    ];
    /// Slider position to cvar value for a row of [`CONTROL_SLIDERS`] (rows 134..=142 and 146 share the 134 entry,
    /// 143..=145 the 143 entry, 271..=276 the 271 entry, deadzones 160..=260 the 160 entry).
    pub fn control_slider_value(row: u32, s: i32) -> Option<f64> {
        let key = match row {
            134..=142 | 146 => 134,
            143..=145 => 143,
            271..=276 => 271,
            160..=260 => 160,
            r => r,
        };
        let &(_, lo, hi, scale) = CONTROL_SLIDERS.iter().find(|e| e.0 == key)?;
        Some(f64::from(s.clamp(lo, hi)) * scale)
    }
    /// options-complete 14.1 and 12.5: steering sensitivity s (5..150) writes `c_rsteersens` = s x 0.01 and
    /// `c_asteersens` = six times that, both at once.
    pub fn steering_sens(s: i32) -> [(&'static str, String); 2] {
        let r = f64::from(s.clamp(5, 150)) * 0.01;
        [("c_rsteersens", g_text(r)), ("c_asteersens", g_text(r * 6.0))]
    }

    /// options-complete 14.3: an audio volume slider (0..100) writes `s x 0.01`.
    pub fn volume_text(percent: i32) -> String {
        g_text(f64::from(percent.clamp(0, 100)) * 0.01)
    }
    /// options-complete 14.3: the screen loads `trunc(float(cvar) x 100)` in single precision, so stored 0.53 and 0.59 read one lower.
    pub fn volume_load(text: &str) -> i32 {
        (text.parse::<f32>().unwrap_or(0.0) * 100.0) as i32
    }

    /// options-complete 12.6: Brightness slider s writes `clamp(s / 100, 0, 1) x 8 - 4`; the cvar is the HDR one on an HDR display.
    pub fn gray_offset(s: i32, hdr: bool) -> (&'static str, String) {
        let name = if hdr { "r_hdr_display_gray_offset" } else { "r_sdr_display_gray_offset" };
        (name, g_text((f64::from(s) / 100.0).clamp(0.0, 1.0) * 8.0 - 4.0))
    }

    /// options-complete 14.1: steering and force-feedback rows are constants in the profile `controls.sii`.
    pub fn is_controls_constant(name: &str) -> bool {
        find(name).is_some_and(|c| c.3 == File::Controls)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn options_complete_0_4_text_formats() {
            assert_eq!(int_text(-1), "-1");
            assert_eq!(g_text(2.4000000000000004), "2.4");
            assert_eq!(g_text(-0.0), "0");
            assert_eq!(g_text(-4.0), "-4");
        }

        #[test]
        fn options_complete_0_5_reset_writes_defaults() {
            assert_eq!(reset_text("g_pounds"), Some("kg"));
            assert_eq!(reset_text("s_master_volume"), Some("0.75"));
            assert_eq!(reset_text("not_a_cvar"), None);
        }

        #[test]
        fn options_complete_11_2_online() {
            assert_eq!(online_toggle(1000, true), Some(("g_news", "1")));
            assert_eq!(online_toggle(1001, false), Some(("g_online_loading_screens", "0")));
            assert_eq!(online_toggle(1002, true), Some(("g_online_billboards", "1")));
            assert_eq!(online_toggle(1101, true), None, "1101, 1102, 1201 only raise an event");
            // the reset triple equals the table defaults
            for (n, v) in ONLINE_RESET {
                assert_eq!(reset_text(n), Some(v), "{n}");
            }
        }

        #[test]
        fn options_complete_12_4_defaults_and_prompt() {
            assert_eq!(HDR_EYE_DEFAULTS[0], ("r_hdr_display_black", "-1.0"));
            assert_eq!(HDR_EYE_DEFAULTS[3], ("r_peak_brightness", "1.0"));
            assert_eq!(KEEP_SETTINGS_SECONDS, 20);
            assert!((HDR_WHITE_PREVIEW_SCALE - 0.0125).abs() < 1e-12);
            // the eye cvars of the table keep their stated defaults
            assert_eq!(reset_text("g_eye_enable"), Some("0"));
            assert_eq!(reset_text("g_eye_preset_1"), Some(""));
        }

        #[test]
        fn options_complete_15_5_eye() {
            assert_eq!(eye_reset(), [("g_eye_pause", "0"), ("g_eye_pause_gaze", "3000")]);
            assert!(!eye_gaze_slider_enabled(1));
            assert!(eye_gaze_slider_enabled(2));
        }

        #[test]
        fn options_complete_12_3_lists() {
            assert_eq!(weight_entry("lb"), 1);
            assert_eq!(weight_entry("lb_short"), 2);
            assert_eq!(weight_entry("lb_only"), 3);
            assert_eq!(weight_entry("kg"), 0);
            assert_eq!(weight_entry("stone"), 0);
            assert_eq!(parking_text(3), "3");
            assert_eq!(parking_text(9), "3");
        }

        #[test]
        fn options_complete_14_1_slider_ranges() {
            assert_eq!(steering_sens(40), [("c_rsteersens", "0.4".to_string()), ("c_asteersens", "2.4".to_string())]);
            assert_eq!(steering_sens(5)[1].1, "0.3");
            assert_eq!(steering_sens(150)[0].1, "1.5");
            assert_eq!(steering_sens(150)[1].1, "9");
            assert_eq!(steering_sens(0)[0].1, "0.05", "clamped to the row minimum");
            assert_eq!(control_slider_value(125, 252), Some(2520.0));
            assert_eq!(control_slider_value(132, 200), Some(10.0));
            assert_eq!(control_slider_value(140, 100), Some(1.0));
            assert_eq!(control_slider_value(145, 200), Some(2.0));
            assert_eq!(control_slider_value(274, 200), Some(2.0));
            assert_eq!(control_slider_value(200, 100), Some(1.0));
            assert_eq!(control_slider_value(999, 1), None);
            assert!(is_controls_constant("c_steer_func") && !is_controls_constant("g_mph"));
        }

        #[test]
        fn options_complete_14_3_volume_round_trip() {
            assert_eq!(volume_text(75), "0.75");
            assert_eq!(volume_text(120), "1");
            let bad: Vec<i32> = (0..=100).filter(|&p| volume_load(&volume_text(p)) != p).collect();
            assert_eq!(bad, vec![53, 59], "stock quirk: 99 of 101 round trip");
            assert_eq!(volume_load(&volume_text(53)), 52);
            assert_eq!(volume_load(&volume_text(59)), 58);
        }

        #[test]
        fn options_complete_14_4_cursor_speed() {
            assert_eq!(CURSOR_SPEED_RANGE, (200, 1000));
            let d: f64 = reset_text("i_controller_cursor_speed").unwrap().parse().unwrap();
            assert!(d >= 200.0 && d <= 1000.0);
        }

        #[test]
        fn options_complete_12_6_brightness() {
            assert_eq!(gray_offset(0, false), ("r_sdr_display_gray_offset", "-4".to_string()));
            assert_eq!(gray_offset(50, false).1, "0");
            assert_eq!(gray_offset(100, true), ("r_hdr_display_gray_offset", "4".to_string()));
            assert_eq!(gray_offset(-20, false).1, "-4");
            assert_eq!(gray_offset(150, false).1, "4");
            assert_eq!(gray_offset(25, false).1, "-2");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ngo_f1_files_and_counts() {
        // 4.1b: all 69 cvars of config_local.cfg; no name appears twice.
        assert_eq!(CVARS.iter().filter(|c| c.3 == File::Local).count(), 69);
        let mut names: Vec<_> = CVARS.iter().map(|c| c.0).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), CVARS.len());
        // worked example 2: g_mph profile (integer, default 0), s_master_volume local (0.75), r_mode_width home
        assert_eq!(file_of("g_mph"), Some(File::Profile));
        assert_eq!(find("g_mph").unwrap().1, Ty::Int);
        assert_eq!(find("g_mph").unwrap().2, "0");
        assert_eq!(file_of("s_master_volume"), Some(File::Local));
        assert_eq!(find("s_master_volume").unwrap().2, "0.75");
        assert!(find("s_master_volume").unwrap().4);
        assert_eq!(file_of("r_mode_width"), Some(File::Home));
        // acceptance 3 and 4: units change the profile file, volume the local one, FPS limit the home one
        assert_eq!(file_of("t_limit_fps"), Some(File::Home));
        assert_eq!(file_of("g_trans"), Some(File::Local));
        assert_eq!(file_of("g_hshifter_layout"), Some(File::Local));
        assert_eq!(find("g_hshifter_layout").unwrap().2, "splitter");
        assert_eq!(file_of("g_lang"), Some(File::Profile));
        assert_eq!(file_of("c_asteersens"), Some(File::Controls));
        assert_eq!(file_of("no_such_cvar"), None);
        // every other s_*_volume 0.5
        assert_eq!(find("s_radio_volume").map(|c| c.2), Some("0.5"));
    }

    #[test]
    fn ngo_f3_line_format() {
        assert_eq!(config_text(&NEW_PROFILE_FIRST_WRITE), "# prism3d variable config data\n\nuset g_show_tutorial_hints \"1\"\nuset g_desktop_tutorial \"1\"\nuset g_input_configured \"0\"\nuset g_park_brake_init \"0\"\n");
        let local = config_text(&defaults(File::Local));
        assert_eq!(local.lines().count(), 2 + 69, "header + blank + 69 cvars");
    }

    #[test]
    fn ngo_p_name_rules() {
        assert_eq!(limit_name("Final Pantasy").chars().count(), 13);
        assert_eq!(limit_name(&"é".repeat(30)).chars().count(), 20);
        assert_eq!(name_error("", &[]), Some("You have to enter your name!"));
        assert_eq!(name_error("Bob", &["bob"]), None, "case-sensitive");
        assert_eq!(name_error("Bob", &["Bob"]), Some("profile_already_exists"));
        assert_eq!(name_error("  ", &[]), None, "no trimming");
        // worked example 4: folder of "Final Pantasy"
        assert_eq!(crate::profile::folder_name("Final Pantasy"), "46696E616C2050616E74617379");
    }

    #[test]
    fn ngo_s_start_state() {
        assert_eq!((START.money, START.game_time_min, START.xp, START.bank_app_enabled), (1500, 600, 0, false));
        assert_eq!((PREVIEW_START.money, PREVIEW_START.xp), (500_000, 100_000));
    }
}
