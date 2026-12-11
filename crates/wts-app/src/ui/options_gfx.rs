//! Options, Graphics tab: the cvar store, the value maps, the presets and the Apply / keep-prompt write order,
//! from `options-complete.md` (ATS 1.62.2.2) and `new-game-options-complete.md`. Pure data and functions; the menu
//! screens call these. Float cvar text is the `%g` form (`fmt_g`), as the spec's acceptance numbers print it.
//! The four weather flag cvars are `g_rain_reflect_cache`, `_traffic`, `_actor` (singular) and `_hookups` (reader answer: exe strings and stock config.cfg).

#![allow(dead_code)] // some rows (mirrors, lights) have no menu row yet

use std::collections::BTreeMap;

use wts_save::options::{self as nopt, File};

/// `%g` text of a float: six significant digits, no trailing zeros (options-complete 4: brake intensity "printed `%g`").
pub fn fmt_g(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let e = v.abs().log10().floor() as i32;
    let d = (5 - e).max(0) as usize;
    let s = format!("{v:.d$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

/// The console variables: a cvar holds text, a row sets it, the config files are written from the cvars.
/// Cites: options-complete 0, new-game-options-complete 4, NGO-F3 (each cvar belongs to one file).
#[derive(Clone, Debug, Default)]
pub struct Cvars {
    map: BTreeMap<String, String>,
    /// Names in the order they were written (the apply order is observable).
    pub log: Vec<String>,
}

impl Cvars {
    pub fn set(&mut self, name: &str, text: impl Into<String>) {
        self.map.insert(name.to_string(), text.into());
        self.log.push(name.to_string());
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.map.get(name).map(String::as_str)
    }
    /// The text of one config file (home, profile or local) as the game would write it now: header, blank line,
    /// `uset` lines for the cvars that file owns, in the cvar table's order.
    pub fn file_text(&self, file: File) -> String {
        let entries: Vec<(&str, &str)> = nopt::CVARS.iter().filter(|c| c.3 == file).filter_map(|c| self.map.get(c.0).map(|v| (c.0, v.as_str()))).collect();
        nopt::config_text(&entries)
    }
    /// "Reset to defaults": each listed cvar gets its default text (options-complete 0 rule 5).
    pub fn reset(&mut self, names: &[&str]) {
        for n in names {
            if let Some(c) = nopt::find(n) {
                self.set(n, c.2);
            }
        }
        if names.iter().any(|n| n.starts_with("r_") || n.starts_with("g_gfx")) {
            self.set("g_gfx_quality", "-1");
        }
    }
}

/// options-complete 12.1: anti-aliasing list, index = `r_aa`. A stored value above 6 loads as 6.
pub const AA_LABELS: [&str; 7] = ["Disabled", "SMAA Low", "SMAA Medium", "SMAA High", "SMAA Ultra", "TAA", "SMAA + TAA"];
pub fn aa_load(v: i32) -> i32 {
    v.clamp(0, 6)
}
/// SSAO list, index = `r_ssao` (12.1).
pub const SSAO_LABELS: [&str; 4] = ["Disabled", "Low", "Medium", "High"];
/// TAA tuning (2.2): out-of-range clamps to 0..2.
pub const TAA_TUNING_LABELS: [&str; 3] = ["Adaptive clarity", "Always soft", "Always sharp"];
pub fn taa_tuning_load(v: i32) -> i32 {
    v.clamp(0, 2)
}
/// TAA luma sharpening: integer slider 0..20, value = slider / 10 (12.1).
pub fn taa_sharp_text(slider: i32) -> String {
    fmt_g(f64::from(slider.clamp(0, 20)) / 10.0)
}
/// A negative stored value loads as 0 (12.1).
pub fn taa_sharp_load(v: f64) -> i32 {
    ((v.max(0.0) * 10.0).round() as i32).min(20)
}
/// FPS limit sliders run 0..400 (12.1).
pub const FPS_RANGE: (i32, i32) = (0, 400);

/// options-complete 2.2: scaling list, nine entries; the cvar pair.
pub const SCALES: [(f32, f32); 9] = [(0.5, 0.5), (0.75, 0.75), (0.75, 1.0), (1.0, 1.0), (1.0, 1.25), (1.25, 1.25), (1.0, 2.0), (1.5, 2.0), (2.0, 2.0)];
/// Entry of a pair, `None` = the tenth "custom" state.
pub fn scale_index(p: (f32, f32)) -> Option<usize> {
    SCALES.iter().position(|&s| s == p)
}
/// Shadow quality list (2.2): (name, `r_sun_shadow_quality`, `r_sun_shadow_texture_size`).
pub const SHADOWS: [(&str, i32, i32); 6] = [("Disabled", 0, 2048), ("Very low", 1, 2048), ("Low", 1, 4096), ("Medium", 2, 2048), ("High", 2, 4096), ("Ultra", 3, 4096)];
/// Vertical sync (2.2): entries 0, 1, 2 (the third "Economic"); any other value is no selection.
pub fn vsync_choice(v: i32) -> Option<i32> {
    (0..=2).contains(&v).then_some(v)
}
/// Texture quality entry (Low, Medium, High) to `r_texture_detail` = 2 - index (2.2).
pub fn texture_detail(entry: i32) -> i32 {
    2 - entry
}
/// Reflection scaling entry to `g_reflection_scale` = index - 1 (2.2).
pub fn reflection_scale(entry: i32) -> i32 {
    entry - 1
}
/// Reflection detail entry to `g_reflection`: 0, 1, 3 (2.2).
pub const REFLECTION_DETAIL: [i32; 3] = [0, 1, 3];
/// Mirror resolution entries to `r_mirror_scale_x` = `_y` (2.2).
pub const MIRROR_SCALE: [f32; 3] = [0.5, 1.0, 2.0];
/// Mirror distance entries to `r_mirror_view_distance` (2.2).
pub const MIRROR_DISTANCE: [f32; 4] = [80.0, 120.0, 200.0, 400.0];
/// Light ranges entries (`g_light_distance_factor`, `g_light_span_factor`) (2.2).
pub const LIGHT_RANGES: [(f32, f32); 4] = [(0.0, 0.0), (0.25, 0.25), (0.5, 0.5), (1.0, 1.0)];

/// Weather quality (2.2): `g_rain_reflection` and the flags (cache, traffic, actors, hookups).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Weather {
    pub reflection: i32,
    pub flags: [bool; 4],
}
pub const WEATHER: [Weather; 4] = [
    Weather { reflection: 0, flags: [false; 4] },
    Weather { reflection: 1, flags: [false; 4] },
    Weather { reflection: 3, flags: [false, true, true, true] },
    Weather { reflection: 3, flags: [true; 4] },
];
/// options-complete 2.2 weather flags in order; `actor` is singular (reader answer).
const WEATHER_FLAG_CVARS: [&str; 4] = ["g_rain_reflect_cache", "g_rain_reflect_traffic", "g_rain_reflect_actor", "g_rain_reflect_hookups"];

/// What a preset (and the Advanced rows) fix. Cvar-valued, not list indexes.
#[derive(Clone, Debug, PartialEq)]
pub struct Looks {
    pub aa: i32,
    pub taa_tuning: i32,
    pub taa_sharp: f32,
    pub ssao: i32,
    pub shadow: usize,
    pub scale: (f32, f32),
    pub weather: Weather,
    pub texture_entry: i32,
    pub aniso: f32,
    pub normal_maps: bool,
    pub reflection_scale: i32,
    pub reflection_detail: i32,
    pub mirrors: i32,
    pub mirror_scale: f32,
    pub mirror_distance: f32,
    pub far_shadow_disable: bool,
    pub interior_shadow: bool,
    pub lights: (f32, f32),
    pub veg: i32,
    pub grass: i32,
    pub tire_smoke: i32,
    pub toggles: bool,
}

/// Display rows and limits, not part of a preset.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub width: i32,
    pub height: i32,
    pub refresh: i32,
    pub fullscreen: bool,
    pub vsync: Option<i32>,
    pub fps: i32,
    pub fps_inactive: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Staged {
    pub looks: Looks,
    pub display: Display,
    /// `g_gfx_quality`: 0..3 a preset, -1 none.
    pub quality: i32,
}

/// The preset table (options-complete 2.3, OP-04), stop 0 Low .. 3 Ultra. `width` = the staged width: Ultra scales (1,2) above 1920.
pub fn preset(k: usize, width: i32) -> Looks {
    let k = k.min(3);
    let pick = |a: [i32; 4]| a[k];
    let on = k > 0;
    Looks {
        aa: pick([0, 1, 5, 6]),
        taa_tuning: 0,
        taa_sharp: 1.0,
        ssao: pick([0, 1, 2, 3]),
        shadow: [0, 2, 3, 5][k],
        scale: [(0.75, 0.75), (0.75, 1.0), (1.0, 1.25), if width > 1920 { (1.0, 2.0) } else { (2.0, 2.0) }][k],
        weather: WEATHER[k],
        texture_entry: pick([0, 1, 2, 2]),
        aniso: [0.0, 0.1875, 0.5, 1.0][k],
        normal_maps: k >= 2,
        reflection_scale: pick([-1, -1, 0, 1]),
        reflection_detail: pick([0, 1, 1, 3]),
        mirrors: pick([0, 0, 1, 2]),
        mirror_scale: [0.5, 1.0, 1.0, 2.0][k],
        mirror_distance: [80.0, 80.0, 120.0, 400.0][k],
        far_shadow_disable: k < 3,
        interior_shadow: k == 3,
        lights: LIGHT_RANGES[k],
        veg: pick([0, 0, 1, 2]),
        grass: pick([0, 0, 1, 2]),
        tire_smoke: pick([0, 1, 2, 3]),
        toggles: on,
    }
}

/// The cvar's text, or its code default from the cvar table (new-game-options-complete 4.1).
fn text_or_default(cv: &Cvars, name: &str) -> String {
    cv.get(name).map(str::to_string).unwrap_or_else(|| nopt::find(name).map_or(String::new(), |c| c.2.to_string()))
}

impl Staged {
    /// The staged state a cvar store holds (the load path of the options screen; an absent cvar reads its code default).
    /// options-complete 2.2 value maps read backwards: texture entry = 2 - `r_texture_detail`, shadow entry by
    /// (`r_sun_shadow_quality`, `r_sun_shadow_texture_size`), scaling by the `r_scale_x`/`_y` pair, weather entry by
    /// `g_rain_reflection`. Rows with no cvar here keep the Medium preset's values.
    pub fn from_cvars(cv: &Cvars) -> Staged {
        let i = |n: &str, fb: i32| text_or_default(cv, n).parse::<i32>().unwrap_or(fb);
        let f = |n: &str, fb: f32| text_or_default(cv, n).parse::<f32>().unwrap_or(fb);
        let mut l = preset(2, 1920);
        l.aa = aa_load(i("r_aa", l.aa));
        l.taa_tuning = taa_tuning_load(i("r_taa_tuning", 0));
        l.taa_sharp = f("r_taa_luma_sharpen", 1.0).max(0.0);
        l.ssao = i("r_ssao", l.ssao).clamp(0, 3);
        let (sq, ss) = (i("r_sun_shadow_quality", 2), i("r_sun_shadow_texture_size", 2048));
        l.shadow = SHADOWS.iter().position(|e| e.1 == sq && e.2 == ss).or_else(|| SHADOWS.iter().rposition(|e| e.1 == sq)).unwrap_or(l.shadow);
        l.scale = (f("r_scale_x", l.scale.0), f("r_scale_y", l.scale.1));
        let reflection = i("g_rain_reflection", l.weather.reflection);
        l.weather = WEATHER.iter().copied().find(|w| w.reflection == reflection).unwrap_or(l.weather);
        for (n, f) in WEATHER_FLAG_CVARS.iter().zip(l.weather.flags.iter_mut()) {
            if let Some(c) = cv.get(n) {
                *f = c == "1";
            }
        }
        l.normal_maps = i("r_normal_maps", 1) != 0;
        l.aniso = f("r_anisotropy_factor", l.aniso);
        l.texture_entry = (2 - i("r_texture_detail", 0)).clamp(0, 2);
        l.reflection_scale = i("g_reflection_scale", l.reflection_scale);
        l.reflection_detail = i("g_reflection", l.reflection_detail);
        l.mirrors = i("r_deferred_mirrors", l.mirrors);
        l.mirror_scale = f("r_mirror_scale_x", l.mirror_scale);
        l.mirror_distance = f("r_mirror_view_distance", l.mirror_distance);
        l.far_shadow_disable = i("r_far_shadow_disable", 0) != 0;
        l.interior_shadow = i("r_interior_shadow", 0) != 0;
        l.lights = (f("g_light_distance_factor", l.lights.0), f("g_light_span_factor", l.lights.1));
        l.veg = i("g_veg_detail", l.veg);
        l.grass = i("g_grass_density", l.grass);
        l.tire_smoke = i("g_tire_smoke", l.tire_smoke);
        l.toggles = i("r_dof", 1) != 0;
        let display = Display {
            width: i("r_mode_width", 0),
            height: i("r_mode_height", 0),
            refresh: i("r_mode_refresh", 0),
            fullscreen: i("r_fullscreen", 1) != 0,
            vsync: Some(i("r_vsync", 1)),
            fps: i("t_limit_fps", 0),
            fps_inactive: i("t_limit_fps_inactive", 0),
        };
        Staged { looks: l, display, quality: i("g_gfx_quality", -1) }
    }

    /// The preset stop the staged looks equal, else -1 "custom" (OP-05).
    pub fn quality_now(&self) -> i32 {
        (0..4).find(|&k| self.matches_preset(k)).map_or(-1, |k| k as i32)
    }

    /// Simple mode: choosing stop `k` writes the pending values from the preset (2.3); the display rows stay.
    pub fn choose_preset(&mut self, k: usize) {
        self.looks = preset(k, self.display.width);
        self.quality = k.min(3) as i32;
    }

    /// Does the staged state still equal preset `k`? options-complete OP-05 (the "CUSTOM SETTINGS APPLIED" test).
    pub fn matches_preset(&self, k: usize) -> bool {
        self.looks == preset(k, self.display.width)
    }

    /// options-complete 2.1, OP-02: step 2, the cvars written when Apply is pressed, in order.
    pub fn apply(&self, cv: &mut Cvars) {
        let l = &self.looks;
        let (sq, ss) = {
            let s = SHADOWS[l.shadow.min(5)];
            (s.1, s.2)
        };
        cv.set("r_aa", l.aa.to_string());
        cv.set("r_ssao", l.ssao.to_string());
        if let Some(v) = self.display.vsync.and_then(vsync_choice) {
            cv.set("r_vsync", v.to_string());
        }
        cv.set("r_sun_shadow_quality", sq.to_string());
        cv.set("r_sun_shadow_texture_size", ss.to_string());
        cv.set("r_fake_shadows", if sq != 0 { "2" } else { "1" });
        cv.set("r_scale_x", fmt_g(f64::from(l.scale.0)));
        cv.set("r_scale_y", fmt_g(f64::from(l.scale.1)));
        cv.set("g_rain_reflection", l.weather.reflection.to_string());
        for (n, f) in WEATHER_FLAG_CVARS.iter().zip(l.weather.flags) {
            cv.set(n, u8::from(f).to_string());
        }
        cv.set("r_normal_maps", u8::from(l.normal_maps).to_string());
        cv.set("r_anisotropy_factor", fmt_g(f64::from(l.aniso)));
        cv.set("r_texture_detail", texture_detail(l.texture_entry).to_string());
        cv.set("g_reflection_scale", l.reflection_scale.to_string());
        cv.set("r_taa_tuning", taa_tuning_load(l.taa_tuning).to_string());
        cv.set("r_taa_luma_sharpen", fmt_g(f64::from(l.taa_sharp)));
    }

    /// options-complete 2.1, OP-03: step 4, the cvars written once the keep prompt is confirmed, in order. Returns true when vegetation
    /// streaming must restart (vegetation detail or grass density changed against the cvars before).
    pub fn confirm(&self, cv: &mut Cvars) -> bool {
        let (l, d) = (&self.looks, &self.display);
        let restart = cv.get("g_veg_detail") != Some(&l.veg.to_string()) || cv.get("g_grass_density") != Some(&l.grass.to_string());
        let b = |x: bool| u8::from(x).to_string();
        cv.set("r_mode_width", d.width.to_string());
        cv.set("r_mode_height", d.height.to_string());
        cv.set("r_mode_refresh", d.refresh.to_string());
        cv.set("r_fullscreen", b(d.fullscreen));
        cv.set("g_reflection", l.reflection_detail.to_string());
        cv.set("g_veg_detail", l.veg.to_string());
        cv.set("g_grass_density", l.grass.to_string());
        cv.set("g_tire_smoke", l.tire_smoke.to_string());
        cv.set("t_limit_fps", d.fps.clamp(FPS_RANGE.0, FPS_RANGE.1).to_string());
        cv.set("t_limit_fps_inactive", d.fps_inactive.clamp(FPS_RANGE.0, FPS_RANGE.1).to_string());
        cv.set("r_dof", b(l.toggles));
        cv.set("r_sunshafts", b(l.toggles));
        cv.set("r_far_shadow_disable", b(l.far_shadow_disable));
        cv.set("r_interior_shadow", b(l.interior_shadow));
        cv.set("r_deferred_mirrors", l.mirrors.to_string());
        cv.set("r_mirror_scale_x", fmt_g(f64::from(l.mirror_scale)));
        cv.set("r_mirror_scale_y", fmt_g(f64::from(l.mirror_scale)));
        cv.set("r_mirror_view_distance", fmt_g(f64::from(l.mirror_distance)));
        cv.set("g_pedestrian", b(l.toggles));
        cv.set("g_auto_traffic_headlights", b(l.toggles));
        cv.set("g_vehicle_flare_lights", b(l.toggles));
        cv.set("g_light_distance_factor", fmt_g(f64::from(l.lights.0)));
        cv.set("g_light_span_factor", fmt_g(f64::from(l.lights.1)));
        cv.set("r_taa_tuning", taa_tuning_load(l.taa_tuning).to_string());
        cv.set("r_taa_luma_sharpen", fmt_g(f64::from(l.taa_sharp)));
        cv.set("g_gfx_quality", self.quality.to_string());
        restart
    }
}

/// When a graphics cvar takes effect (new-game-options-complete 5, NGO-A1, NGO-A3, NGO-A4, NGO-A5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// Written by the Apply button.
    Apply,
    /// Written after the keep-settings prompt is confirmed.
    Confirm,
    /// Every other tab: the cvar is written the moment the control changes.
    AtOnce,
}

/// The group of `cvar`: Apply group first (`r_aa` .. `r_taa_luma_sharpen`), then the confirm group, else at once.
pub fn takes_effect(cvar: &str) -> When {
    let s = preset_staged(1);
    let (mut a, mut c) = (Cvars::default(), Cvars::default());
    s.apply(&mut a);
    s.confirm(&mut c);
    if a.log.iter().any(|n| n == cvar) {
        When::Apply
    } else if c.log.iter().any(|n| n == cvar) {
        When::Confirm
    } else {
        When::AtOnce
    }
}

fn preset_staged(k: usize) -> Staged {
    let mut s = Staged { looks: preset(0, 1920), display: Display { width: 1920, height: 1080, refresh: 60, fullscreen: true, vsync: Some(1), fps: 300, fps_inactive: 30 }, quality: -1 };
    s.choose_preset(k);
    s
}

/// options-complete 2.4: the Simple/Advanced switch writes `g_gfx_advanced` at once.
pub fn set_advanced(cv: &mut Cvars, advanced: bool) {
    cv.set("g_gfx_advanced", u8::from(advanced).to_string());
}

/// options-complete 12.4: the keep-settings prompt (section 0 rule 3): a float counted down by frame time, shown as whole seconds.
#[derive(Clone, Copy, Debug)]
pub struct KeepPrompt {
    left: f32,
}
impl KeepPrompt {
    /// Start value 20 seconds, set when the prompt opens.
    pub fn open() -> KeepPrompt {
        KeepPrompt { left: 20.0 }
    }
    pub fn tick(&mut self, dt: f32) {
        if self.left < 1.0e8 {
            self.left -= dt;
        }
    }
    /// "Reverting in N sec.": the remaining time rounded up (measured 16 at 4.5 s, 6 at 14.4 s, 3 at 17.5 s).
    pub fn seconds(&self) -> i32 {
        self.left.max(0.0).ceil() as i32
    }
    /// True when the time ran out unanswered: the old mode is restored.
    pub fn expired(&self) -> bool {
        self.left <= 0.0
    }
    /// Answering replaces the timer by a large sentinel.
    pub fn answer(&mut self) {
        self.left = 1.0e9;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staged(k: usize, width: i32) -> Staged {
        let mut s = Staged { looks: preset(0, width), display: Display { width, height: 1080, refresh: 60, fullscreen: true, vsync: Some(1), fps: 300, fps_inactive: 30 }, quality: -1 };
        s.choose_preset(k);
        s
    }

    #[test]
    fn rule0_cvars_text_files_reset() {
        // options-complete 0 and new-game-options-complete 4, NGO-F3, NGO-F6, 8: files per cvar, reset to defaults, preset -1
        let mut cv = Cvars::default();
        cv.set("t_limit_fps", "144");
        cv.set("g_mph", "1");
        cv.set("s_master_volume", "0.5");
        assert!(cv.file_text(File::Home).contains("uset t_limit_fps \"144\"\n") && !cv.file_text(File::Home).contains("g_mph"));
        assert!(cv.file_text(File::Profile).contains("uset g_mph \"1\"") && cv.file_text(File::Local).contains("s_master_volume"));
        assert!(cv.file_text(File::Home).starts_with("# prism3d variable config data\n\n"));
        cv.reset(&["t_limit_fps", "r_aa"]);
        assert_eq!(cv.get("t_limit_fps"), Some("300"));
        assert_eq!(cv.get("g_gfx_quality"), Some("-1"));
        assert_eq!(fmt_g(1.0 / 3.0), "0.333333");
        assert_eq!(fmt_g(0.1875), "0.1875");
        assert_eq!(fmt_g(3.0), "3");
    }

    #[test]
    fn rule2_1_apply_order_and_group2() {
        // options-complete 2.1, OP-02, OP-03: apply order, confirm group
        let s = staged(1, 1920);
        let mut cv = Cvars::default();
        s.apply(&mut cv);
        let names: Vec<&str> = cv.log.iter().map(String::as_str).collect();
        assert_eq!(&names[..9], ["r_aa", "r_ssao", "r_vsync", "r_sun_shadow_quality", "r_sun_shadow_texture_size", "r_fake_shadows", "r_scale_x", "r_scale_y", "g_rain_reflection"]);
        assert_eq!(*names.last().unwrap(), "r_taa_luma_sharpen");
        assert_eq!(names.len(), 19);
        let mut cv2 = Cvars::default();
        let restart = s.confirm(&mut cv2);
        assert!(restart, "first write counts as a change");
        assert_eq!(cv2.log.first().unwrap(), "r_mode_width");
        assert_eq!(cv2.log.last().unwrap(), "g_gfx_quality");
        assert!(!s.confirm(&mut cv2), "same vegetation: no restart");
        let mut no_vsync = s.clone();
        no_vsync.display.vsync = Some(7);
        let mut cv3 = Cvars::default();
        no_vsync.apply(&mut cv3);
        assert!(cv3.get("r_vsync").is_none(), "vsync only if a value 0..2 is selected");
    }

    #[test]
    fn rule2_3_presets_and_rule7_acceptance() {
        // options-complete 2.3, OP-04, OP-05, 7: presets and acceptance numbers 1 to 3
        let s = staged(1, 1920);
        let (mut a, mut b) = (Cvars::default(), Cvars::default());
        s.apply(&mut a);
        s.confirm(&mut b);
        for (k, v) in [("r_aa", "1"), ("r_ssao", "1"), ("r_sun_shadow_quality", "1"), ("r_sun_shadow_texture_size", "4096"), ("r_scale_x", "0.75"), ("r_scale_y", "1"), ("r_anisotropy_factor", "0.1875"), ("g_rain_reflection", "1"), ("r_texture_detail", "1")] {
            assert_eq!(a.get(k), Some(v), "{k}");
        }
        assert_eq!(b.get("g_gfx_quality"), Some("1"));
        assert!(s.matches_preset(1) && !s.matches_preset(2));
        let mut custom = s.clone();
        custom.looks.aa = 3;
        assert!(!custom.matches_preset(1));
        // Ultra scaling depends on the staged width
        assert_eq!(preset(3, 1920).scale, (2.0, 2.0));
        assert_eq!(preset(3, 2560).scale, (1.0, 2.0));
        // acceptance 2: weather High and Ultra
        let h = staged(2, 1920);
        h.apply(&mut a);
        assert_eq!((a.get("g_rain_reflection"), a.get("g_rain_reflect_cache"), a.get("g_rain_reflect_traffic")), (Some("3"), Some("0"), Some("1")));
        let u = staged(3, 1920);
        u.apply(&mut a);
        assert_eq!(a.get("g_rain_reflect_cache"), Some("1"));
        // acceptance 3: far shadows checked = r_far_shadow_disable 0; mirror distance third entry 200
        assert_eq!(MIRROR_DISTANCE[2], 200.0);
        u.confirm(&mut b);
        assert_eq!(b.get("r_far_shadow_disable"), Some("0"));
        let low = staged(0, 1920);
        low.confirm(&mut b);
        assert_eq!((b.get("r_far_shadow_disable"), b.get("r_dof"), b.get("r_mirror_view_distance")), (Some("1"), Some("0"), Some("80")));
    }

    #[test]
    fn rule2_2_value_maps_and_12_1_ranges() {
        // options-complete 2.2, 12.1: value maps, row ranges and labels
        assert_eq!((texture_detail(0), texture_detail(2)), (2, 0));
        assert_eq!((reflection_scale(0), reflection_scale(2)), (-1, 1));
        assert_eq!(REFLECTION_DETAIL, [0, 1, 3]);
        assert_eq!(scale_index((0.75, 1.0)), Some(2));
        assert_eq!(scale_index((0.8, 1.0)), None);
        assert_eq!(vsync_choice(2), Some(2));
        assert_eq!(vsync_choice(3), None);
        assert_eq!(SHADOWS[2], ("Low", 1, 4096));
        assert_eq!((AA_LABELS[5], AA_LABELS[6], aa_load(9)), ("TAA", "SMAA + TAA", 6));
        assert_eq!((SSAO_LABELS[3], taa_tuning_load(-4), taa_tuning_load(7)), ("High", 0, 2));
        assert_eq!((taa_sharp_text(10), taa_sharp_text(25), taa_sharp_load(-1.0), taa_sharp_load(0.7)), ("1".into(), "2".into(), 0, 7));
        assert_eq!(FPS_RANGE, (0, 400));
        let mut s = staged(2, 1920);
        s.display.fps = 999;
        let mut cv = Cvars::default();
        s.confirm(&mut cv);
        assert_eq!(cv.get("t_limit_fps"), Some("400"));
        assert_eq!(MIRROR_SCALE, [0.5, 1.0, 2.0]);
        assert_eq!(LIGHT_RANGES[3], (1.0, 1.0));
    }

    #[test]
    fn new_game_5_effect_groups() {
        // new-game-options-complete 5, NGO-A1, NGO-A3, NGO-A4, NGO-A5
        assert_eq!(takes_effect("r_aa"), When::Apply);
        assert_eq!(takes_effect("r_scale_x"), When::Apply);
        assert_eq!(takes_effect("r_mode_width"), When::Confirm);
        assert_eq!(takes_effect("t_limit_fps"), When::Confirm);
        assert_eq!(takes_effect("g_mph"), When::AtOnce);
    }

    #[test]
    fn rule2_4_advanced_switch_and_12_4_keep_prompt() {
        // options-complete 2.4, 12.4: g_gfx_advanced at once; keep prompt from 20 s, measured readings
        let mut cv = Cvars::default();
        set_advanced(&mut cv, true);
        assert_eq!(cv.get("g_gfx_advanced"), Some("1"));
        let mut p = KeepPrompt::open();
        assert_eq!(p.seconds(), 20);
        p.tick(4.5);
        assert_eq!(p.seconds(), 16);
        p.tick(9.9);
        assert_eq!(p.seconds(), 6);
        p.tick(3.1);
        assert_eq!(p.seconds(), 3);
        assert!(!p.expired());
        p.tick(3.0);
        assert!(p.expired());
        let mut q = KeepPrompt::open();
        q.answer();
        q.tick(100.0);
        assert!(!q.expired());
    }
}
