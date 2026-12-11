//! Saved options applied when `ots play` starts (options-complete batch 5: section 1 owners, new-game-options-complete
//! NGO-A6 change hooks, NGO-A7 rows without a hook, NGO-A10 read time). Pure functions plus one hook entry,
//! `apply_file`, that play.rs calls once before it reads its flags: `ots play --options FILE`.
//!
//! Only cvars our engine already has a consumer for are mapped (`target`). NGO-A6: a written cvar acts at once, so at
//! start the saved value is simply handed over. NGO-A7: rows without a hook are read by their consumer each time it
//! runs; whether a running system picks up a change waits for RUN NGO-2, so nothing here pushes a change later.
//! NGO-A10: the home `config.cfg` is read at program start (this file's `FILE`); a profile's own `config.cfg`
//! (g_mph, g_pounds, g_engine_start_auto) is read by play at profile load (`hud_stock::feed::profile_units`), not here.
//! Hardware default (options-complete 15.2): built as `options_gfx::hardware_default` (batch 1: once while `r_setup_done` is 0, safe-mode
//! set `SAFE_MODE_WRITES`). Not called from here yet: it needs the video adapter ids and memory and the def entry files, which play does not read.

use super::settings_store::Settings;

/// What a saved cvar sets in our engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// `ots play --vsync` (`r_vsync` 1 or 2).
    Vsync,
    /// `ots play --size WxH` (`r_mode_width`, `r_mode_height`).
    Size,
    /// `hud_stock::feed::transmission` (`g_trans`, gear-name prefix A.4).
    Transmission,
    /// `OTS_HINTS` read by hud_notice.rs (`g_show_tutorial_hints`).
    TutorialHints,
    /// `OTS_NOTICES` read by hud_notice.rs (`g_hud_notifications_keep_hidden`, inverted).
    NoticesHidden,
    /// Read from the profile's `config.cfg` at profile load (NGO-A10), not from the home file.
    ProfileUnits,
}

/// The engine parameter a cvar sets, for the cvars that have a consumer today.
pub fn target(cvar: &str) -> Option<Target> {
    Some(match cvar {
        "r_vsync" => Target::Vsync,
        "r_mode_width" | "r_mode_height" => Target::Size,
        "g_trans" => Target::Transmission,
        "g_show_tutorial_hints" => Target::TutorialHints,
        "g_hud_notifications_keep_hidden" => Target::NoticesHidden,
        "g_mph" | "g_pounds" => Target::ProfileUnits,
        _ => return None,
    })
}

/// Section 1 owners table: the spec that reads each cvar (cvars named by the spec's own lists, NGO-A6).
pub fn owner(cvar: &str) -> Option<&'static str> {
    Some(match cvar {
        "g_trans" | "g_hshifter_layout" => "truck-drivetrain.md, brakes-shifts-coupling.md",
        "g_trailer_cables_mode" | "g_trailer_advanced_coupling" => "hookup-conditions.md, brakes-shifts-coupling.md",
        "g_parking_difficulty" => "trailer-parking.md",
        "g_cam_physics" | "g_cam_physics_value" => "chase-camera.md, interior-camera.md",
        "g_mph" | "g_pounds" | "g_time_zones" | "g_speed_warning" => "hud-complete.md",
        "g_voice_navigation" => "gps-complete.md",
        "r_aa" | "r_ssao" | "r_vsync" | "r_scale_x" | "r_scale_y" | "r_sun_shadow_quality" | "r_sun_shadow_texture_size" => "render-frame.md",
        "r_mirror_scale_x" | "r_mirror_scale_y" => "mirror-cameras.md",
        _ if cvar.starts_with("s_") => "sound-rules.md",
        _ => return None,
    })
}

/// The value of `name` in a settings file text (`key=value` lines; the last one wins).
pub fn file_cvar<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().rev().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == name).map(|(_, v)| v.trim()))
}

/// Everything handed to play at start.
#[derive(Clone, Debug, PartialEq)]
pub struct StartApply {
    /// `--view`, `--size`, `--vsync`, `--mute` from the saved rows.
    pub args: Vec<String>,
    /// `g_trans` 0..3 (Input Wizard gearbox choice; `g_trans` in the file wins).
    pub trans: u32,
    /// `g_show_tutorial_hints` (default on).
    pub hints: bool,
    /// Notice cards shown (`g_hud_notifications_keep_hidden` 0, default).
    pub notices: bool,
}

/// Saved settings plus the file text to the start values.
pub fn from_saved(s: &Settings, text: &str) -> StartApply {
    let trans = file_cvar(text, "g_trans").and_then(|v| v.parse::<u32>().ok()).unwrap_or(s.gearbox).min(3);
    let hints = file_cvar(text, "g_show_tutorial_hints").is_none_or(|v| v != "0");
    let notices = file_cvar(text, "g_hud_notifications_keep_hidden").is_none_or(|v| v == "0");
    StartApply { args: s.play_args(), trans, hints, notices }
}

/// Flags the caller already gave win over the saved ones: a saved flag is dropped when its name is present.
pub fn merge_into(args: &mut Vec<String>, saved: &[String]) {
    let mut i = 0;
    while i < saved.len() {
        let name = &saved[i];
        let takes_value = matches!(name.as_str(), "--view" | "--size");
        if !args.contains(name) {
            args.push(name.clone());
            if takes_value {
                args.push(saved[i + 1].clone());
            }
        }
        i += if takes_value { 2 } else { 1 };
    }
}

/// The play hook: takes `--options FILE` out of `args`, loads the home settings file, adds the saved flags and sets the
/// consumers that are not flags. A missing file changes nothing.
pub fn apply_file(args: &mut Vec<String>) {
    let Some(i) = args.iter().position(|a| a == "--options") else { return };
    let Some(file) = args.get(i + 1).cloned() else { return };
    args.drain(i..i + 2);
    let path = std::path::Path::new(&file);
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let a = from_saved(&Settings::load(path), &text);
    merge_into(args, &a.args);
    crate::hud_stock::feed::transmission(a.trans);
    // SAFETY: runs first in `play`, before any thread starts; hud_notice.rs reads these once, later.
    unsafe {
        if !a.hints && std::env::var_os("OTS_HINTS").is_none() {
            std::env::set_var("OTS_HINTS", "0");
        }
        if !a.notices && std::env::var_os("OTS_NOTICES").is_none() {
            std::env::set_var("OTS_NOTICES", "0");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_target_and_owner_is_a_real_cvar() {
        for n in ["r_vsync", "r_mode_width", "r_mode_height", "g_trans", "g_show_tutorial_hints", "g_hud_notifications_keep_hidden", "g_mph", "g_pounds"] {
            assert!(target(n).is_some(), "{n}");
            assert!(wts_save::options::find(n).is_some(), "{n} not in the cvar table");
        }
        assert_eq!(target("g_currency"), None); // no consumer yet: no mapping
        assert_eq!(owner("s_master_volume"), Some("sound-rules.md"));
        assert_eq!(owner("g_mph"), Some("hud-complete.md"));
    }

    #[test]
    fn display_flags_come_from_the_saved_rows() {
        let mut s = Settings { view: 3, vsync: 2, size: (1600, 900), mute: true, ..Settings::default() };
        (s.gfx.display.width, s.gfx.display.height) = (1600, 900);
        let a = from_saved(&s, "");
        assert_eq!(a.args, ["--view", "3", "--size", "1600x900", "--vsync", "--mute"]);
        assert!(a.hints && a.notices);
    }

    #[test]
    fn transmission_hints_and_notices_read_the_file() {
        let s = Settings { gearbox: 1, ..Settings::default() };
        let a = from_saved(&s, "g_show_tutorial_hints=0\ng_hud_notifications_keep_hidden=1\n");
        assert_eq!((a.trans, a.hints, a.notices), (1, false, false));
        let a = from_saved(&s, "g_trans=2\ng_trans=9\n");
        assert_eq!(a.trans, 3, "last g_trans wins, clamped to 3");
    }

    #[test]
    fn caller_flags_win() {
        let mut args = vec!["--view".to_string(), "0".to_string(), "--mute".to_string()];
        merge_into(&mut args, &["--view".into(), "3".into(), "--size".into(), "1280x720".into(), "--vsync".into(), "--mute".into()]);
        assert_eq!(args, ["--view", "0", "--mute", "--size", "1280x720", "--vsync"]);
    }
}
