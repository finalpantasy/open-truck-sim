//! Where each option is saved (spec `new-game-options-complete.md` 4, rules NGO-F1..F5, NGO-A5, NGO-A11).
//! Every Options row is one cvar; a cvar belongs to exactly one of three files. The table is generated from the
//! spec (`options_table.rs`); a cvar that is not listed (the 84 never-saved ones, rows the spec lacks) is refused.

use std::path::{Path, PathBuf};

use crate::atomic::{write_atomic, Backup};

/// The file a cvar is written to (NGO-F1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CfgFile {
    /// `<home>/config.cfg`: machine rows (graphics, display, some assists).
    Home,
    /// `<profile>/config.cfg`: career rules, units, HUD, most gameplay.
    Profile,
    /// `<profile>/config_local.cfg`: volumes, transmission, camera feel.
    Local,
    /// `<profile>/controls.sii`: bindings and `c_*` constants, not cvar lines (NGO-F4).
    Controls,
}

/// One table row of 4.1.
#[derive(Debug, Clone, Copy)]
pub struct Opt {
    pub name: &'static str,
    pub file: CfgFile,
    /// "int", "float" or "text".
    pub ty: &'static str,
    pub default: Option<&'static str>,
    pub stock: Option<&'static str>,
    /// The cvar has a change hook (NGO-A6); `None` for the second cvar of a paired row (type and hook not in the spec).
    pub hook: Option<bool>,
}


/// The table row of a cvar (None: a cvar that is not an Options row or a local-file cvar, NGO-F1).
pub fn lookup(name: &str) -> Option<Opt> {
    crate::options_table::TABLE.iter().find(|o| o.name == name).copied()
}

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

/// Writes one option to the file its cvar belongs to (NGO-F1/F2, NGO-A5): `home` is the folder of the shared
/// `config.cfg`, `profile` the career folder. Returns the file written.
pub fn set_option(home: &Path, profile: &Path, name: &str, value: &str) -> Result<PathBuf, Error> {
    let o = lookup(name).ok_or_else(|| Error::Unknown(name.into()))?;
    let path = match o.file {
        CfgFile::Home => home.join("config.cfg"),
        CfgFile::Profile => profile.join("config.cfg"),
        CfgFile::Local => profile.join("config_local.cfg"),
        CfgFile::Controls => return Err(Error::Controls(name.into())),
    };
    set_line(&path, name, value).map_err(|e| Error::Io(path.clone(), e))?;
    Ok(path)
}

/// The value of a cvar in its own file (last line wins), or the code default when the file has none.
pub fn get_option(home: &Path, profile: &Path, name: &str) -> Option<String> {
    let o = lookup(name)?;
    let path = match o.file {
        CfgFile::Home => home.join("config.cfg"),
        CfgFile::Profile => profile.join("config.cfg"),
        CfgFile::Local => profile.join("config_local.cfg"),
        CfgFile::Controls => return None,
    };
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let found = text.lines().rev().find_map(|l| {
        let mut w = l.split_whitespace();
        (w.next()? == "uset" && w.next()? == name).then(|| w.next().map(|v| v.trim_matches('"').to_string()))?
    });
    found.or_else(|| o.default.map(String::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{folder_name, NewProfile, Profile};

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wts-opt-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ngo_f1_worked_example_files() {
        // section 7 example 2
        assert_eq!(lookup("g_mph").unwrap().file, CfgFile::Profile);
        assert_eq!(lookup("g_mph").unwrap().default, Some("0"));
        assert_eq!(lookup("g_mph").unwrap().stock, Some("1"));
        let mv = lookup("s_master_volume").unwrap();
        assert_eq!((mv.file, mv.hook, mv.default, mv.stock), (CfgFile::Local, Some(true), Some("0.75"), Some("0.75")));
        assert_eq!(lookup("s_master_mute").unwrap().default, Some("0"));
        let m = lookup("s_interior_volume").unwrap();
        assert_eq!((m.file, m.default), (CfgFile::Local, Some("0.5")));
        assert_eq!(lookup("r_mode_width").unwrap().file, CfgFile::Home);
    }

    #[test]
    fn ngo_f1_f2_each_cvar_has_one_file() {
        let t = crate::options_table::TABLE;
        assert_eq!(t.len(), 209, "row count of 4.1 plus 4.1b");
        for (i, a) in t.iter().enumerate() {
            assert!(t[i + 1..].iter().all(|b| b.name != a.name), "{} twice", a.name);
            assert_ne!(a.file, CfgFile::Controls, "{} is a controls.sii row", a.name);
        }
        // F1: the name limit of the cvar table is 32 bytes
        assert!(t.iter().all(|o| o.name.len() <= 32));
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
        // NGO-D1 / section 7 example 4: "Final Pantasy" -> hex folder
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
}

/// NGO-D5: the `config_local.cfg` of a new profile: header, then all 69 local-file cvars at their creation values
/// (4.1b); `g_input_configured` is "0" until the Input Wizard ends (NGO-D6).
pub fn new_profile_local_cfg() -> String {
    let mut t = String::from(HEADER);
    for (k, v) in crate::options_table::LOCAL_AT_CREATION {
        t.push_str(&format!("uset {k} \"{v}\"\n"));
    }
    t
}

/// NGO-F4: the stock value of a `constant c_*` line of `controls.sii` (None: not a known constant).
pub fn controls_constant(name: &str) -> Option<&'static str> {
    crate::options_table::CONTROLS_CONSTANTS.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

/// The `constant c_*` names and stock values to write into a new profile's `controls.sii`.
pub fn controls_constants() -> &'static [(&'static str, &'static str)] {
    crate::options_table::CONTROLS_CONSTANTS
}

#[cfg(test)]
mod creation_tests {
    use super::*;

    #[test]
    fn ngo_d5_local_cfg_has_all_69() {
        let t = new_profile_local_cfg();
        assert!(t.starts_with("# prism3d variable config data\n\n"));
        assert_eq!(t.lines().filter(|l| l.starts_with("uset ")).count(), 69);
        for want in ["uset s_master_volume \"0.75\"", "uset s_master_mute \"0\"", "uset s_interior_volume \"0.5\"", "uset g_input_configured \"0\"", "uset g_hshifter_layout \"splitter\"", "uset g_eye_preset_1 \"\"", "uset g_steer_anim_range \"900\""] {
            assert!(t.contains(want), "{want}");
        }
        // every line's cvar is a local-file cvar (NGO-F2)
        for (k, _) in crate::options_table::LOCAL_AT_CREATION {
            assert_eq!(lookup(k).unwrap().file, CfgFile::Local, "{k}");
        }
    }

    #[test]
    fn ngo_f4_controls_constants() {
        assert_eq!(controls_constants().len(), 25);
        assert_eq!(controls_constant("c_asteersens"), Some("2.4"));
        assert_eq!(controls_constant("c_rsteersens"), Some("0.4"));
        assert_eq!(controls_constant("c_throt_dz"), Some("0.1"));
        assert_eq!(controls_constant("c_ff_gearbox"), Some("0.32"));
        assert!(lookup("c_ff_gain").is_none(), "constants are not cvars");
    }
}

#[cfg(test)]
mod pair_tests {
    use super::*;

    #[test]
    fn paired_row_extras_are_unknown_and_empty_defaults_are_empty() {
        for n in ["r_scale_y", "r_mode_height", "g_job_distance_limit"] {
            let o = lookup(n).unwrap();
            assert_eq!((o.ty, o.hook, o.default), ("unknown", None, None), "{n}");
        }
        assert_eq!(lookup("g_lang").unwrap().default, Some(""));
        assert!(crate::options_table::TABLE.iter().all(|o| o.default != Some("(empty)") && o.stock != Some("(empty)")));
    }
}
