//! The options the player sets in the menus, kept in a small text file (`key=value` lines) and turned into
//! `ots play` flags. Applied: view distance (`--view`), vsync (`--vsync`), window size (`--size`), mute
//! (`--mute`). Stored, not applied yet: master volume and units (`play` has no flag for them).

use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Stock's view-distance step, 0..4 (`ots play --view`).
    pub view: u32,
    pub vsync: bool,
    pub size: (u32, u32),
    pub mute: bool,
    /// 0..100, in steps of 10. Not applied yet.
    pub volume: u32,
    /// Metric units for speed and distance. Not applied yet.
    pub metric: bool,
    /// The Input Wizard choice (1 keyboard, 2 mouse, 3 controller); 0 until it has run.
    pub input_mode: u32,
    /// Gearbox type of that choice: 0 simple, 1 sequential, 2 H-shifter, 3 real automatic.
    pub gearbox: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { view: 2, vsync: false, size: (1920, 1080), mute: false, volume: 100, metric: false, input_mode: 0, gearbox: 3 }
    }
}

/// Window sizes the menu offers.
pub const SIZES: [(u32, u32); 5] = [(1280, 720), (1600, 900), (1920, 1080), (2560, 1440), (3840, 2160)];

impl Settings {
    pub fn load(path: &Path) -> Settings {
        let mut s = Settings::default();
        let Ok(text) = std::fs::read_to_string(path) else { return s };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "view" => s.view = v.parse::<u32>().unwrap_or(s.view).min(4),
                "vsync" => s.vsync = v == "1",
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
                _ => {}
            }
        }
        s
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = format!("view={}\nvsync={}\nsize={}x{}\nmute={}\nvolume={}\nmetric={}\ninput_mode={}\ngearbox={}\n", self.view, u8::from(self.vsync), self.size.0, self.size.1, u8::from(self.mute), self.volume, u8::from(self.metric), self.input_mode, self.gearbox);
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
        if self.vsync {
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
        let s = Settings { view: 3, vsync: true, size: (1600, 900), mute: true, volume: 40, metric: true, input_mode: 2, gearbox: 1 };
        let p = std::env::temp_dir().join("ots_settings_test.txt");
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        assert_eq!(s.play_args(), ["--view", "3", "--size", "1600x900", "--vsync", "--mute"]);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn handoff_has_each_flag_once() {
        let s = Settings { mute: true, vsync: true, ..Settings::default() };
        let rest = vec!["--hidden".to_string(), "--mute".to_string()];
        let a = Settings::merge_args(rest, s.play_args());
        assert_eq!(a.iter().filter(|x| *x == "--mute").count(), 1);
        assert_eq!(a.iter().filter(|x| *x == "--vsync").count(), 1);
        assert!(a.contains(&"--hidden".to_string()));
    }
}
