//! The options the player sets in the menus, kept in a small text file (`key=value` lines) and turned into
//! `ots play` flags. The graphics, audio and unit values are saved under their cvar names (`r_aa`, `r_vsync`,
//! `r_mode_width`, `s_master_volume`, `g_mph`, ...) as the apply and confirm steps of options-complete 2.1 write them
//! (`options_gfx`, `options_values`); the older keys (`vsync`, `size`, `volume`, `metric`) still load. Applied to
//! `ots play`: view distance (`--view`), vsync (`--vsync`), window size (`--size`), mute (`--mute`). The Units row also
//! writes `g_mph` to the selected profile's `config.cfg` on Apply, where the HUD reads it. Master volume and the remaining
//! graphics rows are stored but have no live consumer yet.

use std::path::Path;

use wts_save::options as nopt;

use super::options_gfx::{Cvars, Staged, vsync_choice};
use super::options_values::{rows, volume_load, volume_text};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Stock's view-distance step, 0..4 (`ots play --view`).
    pub view: u32,
    /// `r_vsync` entry: 0 off, 1 on, 2 economic (options-complete 2.2). Any value above 0 runs `--vsync`.
    pub vsync: i32,
    pub size: (u32, u32),
    pub mute: bool,
    /// 0..100 percent (`s_master_volume` x 100). Not applied yet.
    pub volume: u32,
    /// Metric units for speed and distance (`g_mph` 0).
    pub metric: bool,
    /// The Input Wizard choice (1 keyboard, 2 mouse, 3 controller); 0 until it has run.
    pub input_mode: u32,
    /// Gearbox type of that choice: 0 simple, 1 sequential, 2 H-shifter, 3 real automatic.
    pub gearbox: u32,
    /// The staged graphics rows (presets, anti-aliasing, shadows, ...).
    pub gfx: Staged,
}

impl Default for Settings {
    /// Code defaults of the cvar table: `r_vsync` 1, `s_master_volume` 0.75. New USA profiles default to miles
    /// (`g_mph` 1, new-game-options-complete NGO-F1).
    fn default() -> Self {
        let mut gfx = Staged::from_cvars(&Cvars::default());
        (gfx.display.width, gfx.display.height, gfx.display.vsync) = (1920, 1080, Some(1));
        Settings { view: 2, vsync: 1, size: (1920, 1080), mute: false, volume: 75, metric: false, input_mode: 0, gearbox: 3, gfx }
    }
}

/// Cvars the options write that the spec's cvar table (4.1) does not list: the preset stop and the four weather flags.
const EXTRA: [&str; 5] = ["g_gfx_quality", "g_rain_reflect_cache", "g_rain_reflect_traffic", "g_rain_reflect_actor", "g_rain_reflect_hookups"];

/// Window sizes the menu offers.
pub const SIZES: [(u32, u32); 5] = [(1280, 720), (1600, 900), (1920, 1080), (2560, 1440), (3840, 2160)];

impl Settings {
    /// The profile's length-unit cvar, falling back to the code default (options-complete 5).
    pub fn metric_from_g_mph(value: Option<&str>) -> bool {
        let default = nopt::find("g_mph").map_or("0", |c| c.2);
        value.unwrap_or(default) == "0"
    }

    /// Use the selected profile's units when the Options screen opens.
    pub fn load_profile_units(&mut self, value: Option<&str>) {
        self.metric = Self::metric_from_g_mph(value);
    }

    /// The cvars these settings write: Apply step, confirm step, then audio volume and the length unit
    /// (options-complete 2.1, 3, 5). The window size and vsync rows override the staged display.
    pub fn to_cvars(&self) -> Cvars {
        let mut st = self.gfx.clone();
        st.display.width = self.size.0 as i32;
        st.display.height = self.size.1 as i32;
        st.display.vsync = Some(self.vsync);
        st.quality = st.quality_now();
        let mut cv = Cvars::default();
        st.apply(&mut cv);
        st.confirm(&mut cv);
        cv.set("s_master_volume", volume_text(self.volume as i32));
        cv.set("g_gfx_quality", st.quality.to_string());
        cv.set("g_mph", rows::int_text(i64::from(!self.metric)));
        cv
    }

    pub fn load(path: &Path) -> Settings {
        let mut s = Settings::default();
        let Ok(text) = std::fs::read_to_string(path) else { return s };
        let mut cv = Cvars::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "view" => s.view = v.parse::<u32>().unwrap_or(s.view).min(4),
                "vsync" => s.vsync = i32::from(v == "1"),
                "size" => {
                    if let Some((w, h)) = v.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))) {
                        s.size = (w, h);
                    }
                }
                "mute" => s.mute = v == "1",
                "volume" => s.volume = v.parse::<u32>().unwrap_or(s.volume).min(100),
                "metric" => s.metric = v == "1",
                "input_mode" => s.input_mode = v.parse::<u32>().unwrap_or(0).min(3),
                "gearbox" => s.gearbox = v.parse::<u32>().unwrap_or(3).min(3),
                _ if nopt::find(k).is_some() || EXTRA.contains(&k) => cv.set(k, v),
                _ => {}
            }
        }
        s.gfx = Staged::from_cvars(&cv);
        if let Some(v) = cv.get("r_vsync").and_then(|v| v.parse().ok()).and_then(vsync_choice) {
            s.vsync = v;
        }
        let (w, h) = (s.gfx.display.width, s.gfx.display.height);
        if w > 0 && h > 0 {
            s.size = (w as u32, h as u32);
        }
        s.gfx.display.width = s.size.0 as i32;
        s.gfx.display.height = s.size.1 as i32;
        s.gfx.display.vsync = Some(s.vsync);
        if let Some(v) = cv.get("s_master_volume") {
            s.volume = (volume_load(v).clamp(0, 100)) as u32;
        }
        if let Some(v) = cv.get("g_mph") {
            s.load_profile_units(Some(v));
        }
        s
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut text = format!("view={}\nmute={}\ninput_mode={}\ngearbox={}\n", self.view, u8::from(self.mute), self.input_mode, self.gearbox);
        let cv = self.to_cvars();
        for n in EXTRA {
            if let Some(v) = cv.get(n) {
                text.push_str(&format!("{n}={v}\n"));
            }
        }
        for c in nopt::CVARS {
            if let Some(v) = cv.get(c.0) {
                text.push_str(&format!("{}={v}\n", c.0));
            }
        }
        wts_save::atomic::write_atomic(path, text.as_bytes(), wts_save::atomic::Backup::Off)
    }

    /// The user's own flags for `ots play` plus the settings' flags, each flag once: a flag the settings supply is dropped from `rest`.
    pub fn merge_args(rest: Vec<String>, extra: Vec<String>) -> Vec<String> {
        let mut out: Vec<String> = rest.into_iter().filter(|a| !(matches!(a.as_str(), "--vsync" | "--mute") && extra.contains(a))).collect();
        out.extend(extra);
        out
    }

    /// The flags `ots play` takes for these settings.
    pub fn play_args(&self) -> Vec<String> {
        let mut a = vec!["--view".to_string(), self.view.to_string(), "--size".to_string(), format!("{}x{}", self.size.0, self.size.1)];
        if self.vsync > 0 {
            a.push("--vsync".into());
        }
        if self.mute {
            a.push("--mute".into());
        }
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_flags() {
        let s = Settings { view: 3, vsync: 2, size: (1600, 900), mute: true, volume: 40, metric: true, input_mode: 2, gearbox: 1, ..Settings::default() };
        let mut s = s;
        (s.gfx.display.width, s.gfx.display.height, s.gfx.display.vsync) = (1600, 900, Some(2));
        let p = std::env::temp_dir().join("ots_settings_test.txt");
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        assert_eq!(s.play_args(), ["--view", "3", "--size", "1600x900", "--vsync", "--mute"]);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn handoff_has_each_flag_once() {
        let s = Settings { mute: true, vsync: 1, ..Settings::default() };
        let rest = vec!["--hidden".to_string(), "--mute".to_string()];
        let a = Settings::merge_args(rest, s.play_args());
        assert_eq!(a.iter().filter(|x| *x == "--mute").count(), 1);
        assert_eq!(a.iter().filter(|x| *x == "--vsync").count(), 1);
        assert!(a.contains(&"--hidden".to_string()));
    }

    #[test]
    fn graphics_rows_round_trip_under_cvar_names() {
        // options-complete 2.1 (apply and confirm cvars), 2.2 (value maps), 3 (volume), 5 (g_mph)
        let mut s = Settings { size: (2560, 1440), vsync: 2, volume: 53, metric: true, ..Settings::default() };
        s.gfx.choose_preset(3);
        s.gfx.looks.aa = 4;
        s.gfx.looks.shadow = 3;
        let p = std::env::temp_dir().join("ots_settings_gfx_test.txt");
        s.save(&p).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        for line in ["r_aa=4", "r_sun_shadow_quality=2", "r_sun_shadow_texture_size=2048", "r_mode_width=2560", "r_vsync=2", "s_master_volume=0.53", "g_mph=0", "g_gfx_quality=-1"] {
            assert!(text.lines().any(|l| l == line), "{line} missing in {text}");
        }
        // the four weather flags use the settled names (`actor` singular)
        assert!(!text.contains("g_rain_reflect_actors") && text.contains("g_rain_reflect_actor=") && text.contains("g_rain_reflect_traffic=") && text.contains("g_rain_reflect_hookups="));
        let back = Settings::load(&p);
        assert_eq!((back.size, back.vsync, back.metric, back.gfx.looks.aa, back.gfx.looks.shadow), ((2560, 1440), 2, true, 4, 3));
        assert_eq!(back.volume, 52); // load truncates float x 100 (options-complete 14.3)
        assert_eq!(back.gfx.quality, -1);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn defaults_are_the_code_defaults_and_old_keys_load() {
        let d = Settings::default();
        assert_eq!((d.vsync, d.volume, d.metric, d.gfx.looks.aa, d.gfx.looks.ssao), (1, 75, false, 6, 2));
        assert!(Settings::metric_from_g_mph(None));
        assert!(Settings::metric_from_g_mph(Some("0")));
        assert!(!Settings::metric_from_g_mph(Some("1")));
        let p = std::env::temp_dir().join("ots_settings_old_test.txt");
        std::fs::write(&p, "view=1\nvsync=1\nsize=1280x720\nvolume=40\nmetric=1\nr_aa=99\n").unwrap();
        let s = Settings::load(&p);
        assert_eq!((s.view, s.vsync, s.size, s.volume, s.metric, s.gfx.looks.aa), (1, 1, (1280, 720), 40, true, 6));
        let _ = std::fs::remove_file(p);
    }
}
