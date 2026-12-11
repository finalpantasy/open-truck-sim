//! Option files on disk: where one option is written or read, the creation-time `config_local.cfg` and the
//! `controls.sii` constants. The cvar table itself is `options.rs` (one table); this module only uses it.
//!
//! Spec `new-game-options-complete.md`: NGO-F1/F2 (one file per cvar), NGO-F3 (line format, header), NGO-F4
//! (`constant c_*` lines of `controls.sii`), NGO-D4 (first write of a new profile), NGO-D5 / table 4.1b (the 69
//! local-file cvars written at creation), NGO-D6 (`g_input_configured` stays "0" until the Input Wizard ends).
//! NGO-A10/A11 and options-complete 0.1: [`Session`] (files read at launch and profile selection, written on save).

use std::path::{Path, PathBuf};

use crate::atomic::{write_atomic, Backup};
use crate::options::{self, File};

/// Header of every config file (NGO-F3).
const HEADER: &str = "# prism3d variable config data\n\n";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("`{0}` is not a saved option cvar")]
    Unknown(String),
    #[error("`{0}` lives in controls.sii, not in a cvar file")]
    Controls(String),
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
}

/// Sets `uset <name> "<value>"` in a config file: the line is replaced in place or appended; a missing file gets the
/// header first (NGO-F3).
pub fn set_line(path: &Path, name: &str, value: &str) -> std::io::Result<()> {
    let old = std::fs::read_to_string(path).unwrap_or_else(|_| HEADER.to_string());
    let line = format!("uset {name} \"{value}\"");
    let mut found = false;
    let mut text = String::new();
    for l in old.lines() {
        let mut w = l.split_whitespace();
        if w.next() == Some("uset") && w.next() == Some(name) {
            if !found {
                text.push_str(&line);
                text.push('\n');
            }
            found = true;
        } else {
            text.push_str(l);
            text.push('\n');
        }
    }
    if !found {
        text.push_str(&line);
        text.push('\n');
    }
    write_atomic(path, text.as_bytes(), Backup::Off)
}

fn path_of(file: File, home: &Path, profile: &Path) -> Option<PathBuf> {
    match file {
        File::Home => Some(home.join("config.cfg")),
        File::Profile => Some(profile.join("config.cfg")),
        File::Local => Some(profile.join("config_local.cfg")),
        File::Controls => None,
    }
}

/// Writes one option to the file its cvar belongs to (NGO-F1/F2, NGO-A5): `home` is the folder of the shared
/// `config.cfg`, `profile` the career folder. Returns the file written.
pub fn set_option(home: &Path, profile: &Path, name: &str, value: &str) -> Result<PathBuf, Error> {
    let file = options::file_of(name).ok_or_else(|| Error::Unknown(name.into()))?;
    let path = path_of(file, home, profile).ok_or_else(|| Error::Controls(name.into()))?;
    set_line(&path, name, value).map_err(|e| Error::Io(path.clone(), e))?;
    Ok(path)
}

/// The value of a cvar in its own file (last line wins), or the code default when the file has none.
pub fn get_option(home: &Path, profile: &Path, name: &str) -> Option<String> {
    let cvar = options::find(name)?;
    let path = path_of(cvar.3, home, profile)?;
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let found = text.lines().rev().find_map(|l| {
        let mut w = l.split_whitespace();
        (w.next()? == "uset" && w.next()? == name).then(|| w.next().map(|v| v.trim_matches('"').to_string()))?
    });
    found.or_else(|| Some(cvar.2.to_string()))
}

/// The cvars of a running game (NGO-A10, A11; options-complete 0.1). A row never writes a file: `set` changes the
/// value in memory only. The files are written by `save`, which the game calls on leaving Options, on exit and with
/// every profile save. The home `config.cfg` is read at launch (`launch`); the profile `config.cfg` and
/// `config_local.cfg` are read when a profile is selected (`select_profile`).
pub struct Session {
    home: PathBuf,
    profile: Option<PathBuf>,
    values: std::collections::BTreeMap<String, String>,
    dirty: std::collections::BTreeSet<String>,
}

impl Session {
    /// NGO-A10: launch reads the home `config.cfg` (a missing file leaves the code defaults).
    pub fn launch(home: &Path) -> Session {
        let mut s = Session { home: home.to_path_buf(), profile: None, values: Default::default(), dirty: Default::default() };
        s.read(&home.join("config.cfg"), File::Home);
        s
    }

    /// NGO-A10: selecting a profile reads its `config.cfg` and `config_local.cfg`.
    pub fn select_profile(&mut self, profile: &Path) {
        self.profile = Some(profile.to_path_buf());
        self.read(&profile.join("config.cfg"), File::Profile);
        self.read(&profile.join("config_local.cfg"), File::Local);
    }

    fn read(&mut self, path: &Path, file: File) {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for l in text.lines() {
            let mut w = l.split_whitespace();
            if w.next() == Some("uset") {
                if let (Some(n), Some(v)) = (w.next(), w.next()) {
                    if options::file_of(n) == Some(file) {
                        self.values.insert(n.to_string(), v.trim_matches('"').to_string());
                    }
                }
            }
        }
    }

    /// Sets a cvar in memory (options-complete 0.1: no file is touched).
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), Error> {
        match options::file_of(name) {
            None => return Err(Error::Unknown(name.into())),
            Some(File::Controls) => return Err(Error::Controls(name.into())),
            Some(_) => {}
        }
        self.values.insert(name.to_string(), value.to_string());
        self.dirty.insert(name.to_string());
        Ok(())
    }

    /// The value now: the one set or read, else the code default (None for a name not in the options table).
    pub fn get(&self, name: &str) -> Option<String> {
        self.values.get(name).cloned().or_else(|| options::find(name).map(|c| c.2.to_string()))
    }

    /// NGO-A11: leaving Options, exit, profile save. Writes only the changed cvars, each into its own file.
    pub fn save(&mut self) -> Result<(), Error> {
        let Some(profile) = self.profile.clone() else { return Ok(()) };
        for name in std::mem::take(&mut self.dirty) {
            let value = self.values[&name].clone();
            set_option(&self.home, &profile, &name, &value)?;
        }
        Ok(())
    }
}

/// NGO-D5: the `config_local.cfg` of a new profile: header, then all 69 local-file cvars at their creation values
/// (4.1b); `g_input_configured` is "0" until the Input Wizard ends (NGO-D6).
pub fn new_profile_local_cfg() -> String {
    options::config_text(LOCAL_AT_CREATION)
}

/// NGO-F4: the stock value of a `constant c_*` line of `controls.sii` (None: not a known constant).
pub fn controls_constant(name: &str) -> Option<&'static str> {
    CONTROLS_CONSTANTS.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

/// The `constant c_*` names and stock values to write into a new profile's `controls.sii`.
pub fn controls_constants() -> &'static [(&'static str, &'static str)] {
    CONTROLS_CONSTANTS
}

/// NGO-D5: `config_local.cfg` of a new profile, all 69 cvars in file order (4.1b "written at creation").
pub const LOCAL_AT_CREATION: &[(&str, &str)] = &[
    ("s_cbeffects_mute", "0"),
    ("s_voiceover_mute", "0"),
    ("s_intro_music_mute", "0"),
    ("s_ui_music_mute", "0"),
    ("s_ui_mute", "0"),
    ("s_navigation_mute", "0"),
    ("s_music_mute", "0"),
    ("s_radio_mute", "0"),
    ("s_interior_mute", "0"),
    ("s_ambient_mute", "0"),
    ("s_world_mute", "0"),
    ("s_traffic_mute", "0"),
    ("s_trailer_mute", "0"),
    ("s_truck_noise_mute", "0"),
    ("s_truck_effects_mute", "0"),
    ("s_truck_turbo_mute", "0"),
    ("s_truck_exhaust_mute", "0"),
    ("s_truck_engine_mute", "0"),
    ("s_master_mute", "0"),
    ("s_cbeffects_volume", "0.5"),
    ("s_voiceover_volume", "0.5"),
    ("s_intro_music_volume", "0.5"),
    ("s_ui_music_volume", "0.5"),
    ("s_ui_volume", "0.5"),
    ("s_navigation_volume", "0.5"),
    ("s_music_volume", "0.5"),
    ("s_radio_volume", "0.5"),
    ("s_interior_volume", "0.5"),
    ("s_ambient_volume", "0.5"),
    ("s_world_volume", "0.5"),
    ("s_traffic_volume", "0.5"),
    ("s_trailer_volume", "0.5"),
    ("s_truck_noise_volume", "0.5"),
    ("s_truck_effects_volume", "0.5"),
    ("s_truck_turbo_volume", "0.5"),
    ("s_truck_exhaust_volume", "0.5"),
    ("s_truck_engine_volume", "0.5"),
    ("s_master_volume", "0.75"),
    ("r_interior", "1"),
    ("r_steering_wheel", "1"),
    ("g_eye_preset_5", ""),
    ("g_eye_preset_4", ""),
    ("g_eye_preset_3", ""),
    ("g_eye_preset_2", ""),
    ("g_eye_preset_1", ""),
    ("g_eye_enable", "0"),
    ("g_cam_parking", "1"),
    ("g_cam_interior_zoom", "0"),
    ("g_cam_window_block", "0.0"),
    ("g_toy_physics", "1"),
    ("g_cam_auto_move_interior_mult", "1.6"),
    ("g_cam_auto_move_speed", "0.0"),
    ("g_cam_auto_center_delay", "0.0"),
    ("g_cam_steering_reverse", "1"),
    ("g_cam_steering_value", "1.0"),
    ("g_cam_steering", "0"),
    ("g_pedal_clutch_range", "1.0"),
    ("g_brake_intensity", "1.0"),
    ("g_steer_anim_range", "900"),
    ("g_steer_autocenter", "1"),
    ("g_clutch_brake", "0.0"),
    ("g_hshifter_synchronized", "1"),
    ("g_hshifter_split", "3"),
    ("g_hshifter_layout_shifting", "1"),
    ("g_hshifter_layout", "splitter"),
    ("g_trans", "0"),
    ("g_baked_vehicle", "1"),
    ("g_force_economy_reset", "0"),
    ("g_input_configured", "0"),
];

/// NGO-F4: `constant c_*` lines of the profile `controls.sii` with the stock value (spec rows, `[data]`/`[measured]`).
pub const CONTROLS_CONSTANTS: &[(&str, &str)] = &[
    ("c_minvert", "0.0"),
    ("c_asteersens", "2.4"),
    ("c_rsteersens", "0.4"),
    ("c_steer_func", "0.0"),
    ("c_ff_enabled", "1.0"),
    ("c_ff_gain", "5.0"),
    ("c_ff_hi_spd", "1.0"),
    ("c_ff_lo_spd", "0.5"),
    ("c_ff_fricton", "0.5"),
    ("c_ff_engine", "0.0"),
    ("c_ff_surface", "0.2"),
    ("c_ff_bumps", "1.0"),
    ("c_ff_collis", "1.0"),
    ("c_ff_gearbox", "0.32"),
    ("c_ff_undrstr", "0.5"),
    ("c_ff_assist", "0.5"),
    ("c_vff_surfac", "1.0"),
    ("c_vff_bumps", "1.0"),
    ("c_vff_collis", "1.0"),
    ("c_steer_dz", "0.0"),
    ("c_throt_dz", "0.1"),
    ("c_brake_dz", "0.1"),
    ("c_clutch_dz", "0.1"),
    ("c_ud_dz", "0.1"),
    ("c_lr_dz", "0.1"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{folder_name, NewProfile, Profile};

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wts-optf-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ngo_f3_line_format_and_header() {
        let d = tmp("f3");
        let p = d.join("config.cfg");
        set_line(&p, "g_mph", "1").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "# prism3d variable config data\n\nuset g_mph \"1\"\n");
        set_line(&p, "g_mph", "0").unwrap();
        set_line(&p, "g_kmh", "1").unwrap();
        let t = std::fs::read_to_string(&p).unwrap();
        assert_eq!(t.matches("g_mph").count(), 1);
        assert!(t.contains("uset g_mph \"0\""));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn ngo_a10_a11_files_read_at_launch_written_on_save() {
        let d = tmp("a10");
        let (home, prof) = (d.join("home"), d.join("prof"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&prof).unwrap();
        set_line(&home.join("config.cfg"), "t_limit_fps", "60").unwrap();
        set_line(&prof.join("config.cfg"), "g_mph", "1").unwrap();
        let mut s = Session::launch(&home);
        assert_eq!(s.get("t_limit_fps").as_deref(), Some("60"), "A10: home read at launch");
        assert_eq!(s.get("g_mph").as_deref(), Some("0"), "profile not read yet: code default");
        s.select_profile(&prof);
        assert_eq!(s.get("g_mph").as_deref(), Some("1"), "A10: profile read at selection");
        let before = std::fs::read(prof.join("config.cfg")).unwrap();
        s.set("g_mph", "0").unwrap();
        s.set("s_master_volume", "0.5").unwrap();
        assert_eq!(std::fs::read(prof.join("config.cfg")).unwrap(), before, "0.1: a row never writes a file");
        assert!(!prof.join("config_local.cfg").exists());
        s.save().unwrap();
        assert_eq!(get_option(&home, &prof, "g_mph").as_deref(), Some("0"), "A11");
        assert_eq!(get_option(&home, &prof, "s_master_volume").as_deref(), Some("0.5"));
        assert_eq!(std::fs::read_to_string(home.join("config.cfg")).unwrap().matches("uset").count(), 1, "home untouched");
        assert!(matches!(s.set("c_asteersens", "1"), Err(Error::Controls(_))));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn ngo_acceptance_8_3_and_8_4_only_one_file_changes() {
        let d = tmp("acc");
        let (home, prof) = (d.join("home"), d.join("prof"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&prof).unwrap();
        let snap = || (std::fs::read(home.join("config.cfg")).ok(), std::fs::read(prof.join("config.cfg")).ok(), std::fs::read(prof.join("config_local.cfg")).ok());
        let s0 = snap();
        assert_eq!(set_option(&home, &prof, "g_mph", "1").unwrap(), prof.join("config.cfg"));
        let s1 = snap();
        assert!(s1.0 == s0.0 && s1.1 != s0.1 && s1.2 == s0.2, "8.3: profile config.cfg only");
        set_option(&home, &prof, "s_interior_volume", "0.5").unwrap();
        let s2 = snap();
        assert!(s2.0 == s1.0 && s2.1 == s1.1 && s2.2 != s1.2, "8.4: config_local.cfg only");
        set_option(&home, &prof, "t_limit_fps", "60").unwrap();
        let s3 = snap();
        assert!(s3.0 != s2.0 && s3.1 == s2.1 && s3.2 == s2.2, "8.4: home config.cfg only");
        assert_eq!(get_option(&home, &prof, "t_limit_fps").as_deref(), Some("60"));
        assert!(matches!(set_option(&home, &prof, "no_such_cvar", "1"), Err(Error::Unknown(_))));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn ngo_d1_d2_d4_new_profile_files() {
        assert_eq!(folder_name("Final Pantasy"), "46696E616C2050616E74617379");
        let d = tmp("d1");
        let p = Profile::create(&d, &NewProfile { name: "Final Pantasy".into(), male: true, face: 10, map_path: "/map/usa.mbd".into() }, 1_700_000_000).unwrap();
        let sii = std::fs::read_to_string(p.dir.join("profile.sii")).unwrap();
        for want in ["map_path: \"/map/usa.mbd\"", "male: true", "version: 6", "active_mods: 0", "brand: \"\"", "cached_experience: 0"] {
            assert!(sii.contains(want), "NGO-D2 {want}");
        }
        let cfg = std::fs::read_to_string(p.dir.join("config.cfg")).unwrap();
        assert!(cfg.starts_with("# prism3d variable config data\n\n"));
        for want in ["g_show_tutorial_hints \"1\"", "g_desktop_tutorial \"1\"", "g_input_configured \"0\"", "g_park_brake_init \"0\""] {
            assert!(cfg.contains(want), "NGO-D4 {want}");
        }
        assert!(p.dir.join("config_local.cfg").exists() && p.dir.join("save").is_dir(), "NGO-D3/D8");
        assert!(matches!(Profile::create(&d, &NewProfile { name: "Final Pantasy".into(), male: true, face: 10, map_path: "/map/usa.mbd".into() }, 1), Err(crate::profile::Error::Exists(_))), "NGO-P4");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn ngo_d5_local_cfg_has_all_69() {
        let t = new_profile_local_cfg();
        assert!(t.starts_with("# prism3d variable config data\n\n"));
        assert_eq!(t.lines().filter(|l| l.starts_with("uset ")).count(), 69);
        for want in ["uset s_master_volume \"0.75\"", "uset s_master_mute \"0\"", "uset s_interior_volume \"0.5\"", "uset g_input_configured \"0\"", "uset g_hshifter_layout \"splitter\"", "uset g_eye_preset_1 \"\"", "uset g_steer_anim_range \"900\""] {
            assert!(t.contains(want), "{want}");
        }
        for (k, _) in LOCAL_AT_CREATION {
            assert_eq!(options::file_of(k), Some(File::Local), "{k}");
        }
    }

    #[test]
    fn ngo_f4_controls_constants() {
        assert_eq!(controls_constants().len(), 25);
        assert_eq!(controls_constant("c_asteersens"), Some("2.4"));
        assert_eq!(controls_constant("c_rsteersens"), Some("0.4"));
        assert_eq!(controls_constant("c_throt_dz"), Some("0.1"));
        assert_eq!(controls_constant("c_ff_gearbox"), Some("0.32"));
        assert_eq!(options::file_of("c_ff_gain"), Some(File::Controls), "constants are Controls rows of options.rs");
    }

    #[test]
    fn local_at_creation_same_names_as_options_defaults() {
        let d = options::defaults(File::Local);
        let mut a: Vec<&str> = LOCAL_AT_CREATION.iter().map(|x| x.0).collect();
        let mut b: Vec<&str> = d.iter().map(|x| x.0).collect();
        assert_eq!((a.len(), b.len()), (69, 69), "row counts");
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b, "same 69 names");
    }

    // The two tables come from different spec sections: LOCAL_AT_CREATION in 4.1b file order (NGO-D5), CVARS in
    // Options-row order (4.1). Same 69 names, and every creation value equals the code default (4.1b: every default
    // text equals the written value; g_input_configured is "0" at fresh creation).
    #[test]
    fn local_at_creation_matches_options_defaults() {
        let mut d = options::defaults(File::Local);
        let mut c = LOCAL_AT_CREATION.to_vec();
        assert_eq!(c.len(), 69);
        d.sort();
        c.sort();
        assert_eq!(c, d, "names and values");
    }
}
