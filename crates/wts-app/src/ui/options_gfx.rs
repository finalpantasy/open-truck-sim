//! Options, Graphics tab: the cvar store, the value maps, the presets and the Apply / keep-prompt write order,
//! from `options-complete.md` (ATS 1.62.2.2) and `new-game-options-complete.md`. Pure data and functions; the menu
//! screens call these. Float cvar text is the `%g` form (`fmt_g`), as the spec's acceptance numbers print it.
//! The four weather flag cvars are `g_rain_reflect_cache`, `_traffic`, `_actor` (singular) and `_hookups` (reader answer: exe strings and stock config.cfg).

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
    #[allow(dead_code)]
    pub fn file_text(&self, file: File) -> String {
        let entries: Vec<(&str, &str)> = nopt::CVARS.iter().filter(|c| c.3 == file).filter_map(|c| self.map.get(c.0).map(|v| (c.0, v.as_str()))).collect();
        nopt::config_text(&entries)
    }
    /// "Reset to defaults": each listed cvar gets its default text (options-complete 0 rule 5).
    #[allow(dead_code)]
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
#[allow(dead_code)]
pub const SSAO_LABELS: [&str; 4] = ["Disabled", "Low", "Medium", "High"];
/// TAA tuning (2.2): out-of-range clamps to 0..2.
#[allow(dead_code)]
pub const TAA_TUNING_LABELS: [&str; 3] = ["Adaptive clarity", "Always soft", "Always sharp"];
pub fn taa_tuning_load(v: i32) -> i32 {
    v.clamp(0, 2)
}
/// TAA luma sharpening: integer slider 0..20, value = slider / 10 (12.1).
#[allow(dead_code)]
pub fn taa_sharp_text(slider: i32) -> String {
    fmt_g(f64::from(slider.clamp(0, 20)) / 10.0)
}
/// A negative stored value loads as 0 (12.1).
#[allow(dead_code)]
pub fn taa_sharp_load(v: f64) -> i32 {
    ((v.max(0.0) * 10.0).round() as i32).min(20)
}
/// FPS limit sliders run 0..400 (12.1).
pub const FPS_RANGE: (i32, i32) = (0, 400);

/// options-complete 2.2: scaling list, nine entries; the cvar pair.
#[allow(dead_code)]
pub const SCALES: [(f32, f32); 9] = [(0.5, 0.5), (0.75, 0.75), (0.75, 1.0), (1.0, 1.0), (1.0, 1.25), (1.25, 1.25), (1.0, 2.0), (1.5, 2.0), (2.0, 2.0)];
/// Entry of a pair, `None` = the tenth "custom" state.
#[allow(dead_code)]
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
#[allow(dead_code)]
pub fn reflection_scale(entry: i32) -> i32 {
    entry - 1
}
/// Reflection detail entry to `g_reflection`: 0, 1, 3 (2.2).
#[allow(dead_code)]
pub const REFLECTION_DETAIL: [i32; 3] = [0, 1, 3];
/// Mirror resolution entries to `r_mirror_scale_x` = `_y` (2.2).
#[allow(dead_code)]
pub const MIRROR_SCALE: [f32; 3] = [0.5, 1.0, 2.0];
/// Mirror distance entries to `r_mirror_view_distance` (2.2).
#[allow(dead_code)]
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
#[allow(dead_code)]
pub enum When {
    /// Written by the Apply button.
    Apply,
    /// Written after the keep-settings prompt is confirmed.
    Confirm,
    /// Every other tab: the cvar is written the moment the control changes.
    AtOnce,
}

/// The group of `cvar`: Apply group first (`r_aa` .. `r_taa_luma_sharpen`), then the confirm group, else at once.
#[allow(dead_code)]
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

#[allow(dead_code)]
fn preset_staged(k: usize) -> Staged {
    let mut s = Staged { looks: preset(0, 1920), display: Display { width: 1920, height: 1080, refresh: 60, fullscreen: true, vsync: Some(1), fps: 300, fps_inactive: 30 }, quality: -1 };
    s.choose_preset(k);
    s
}

/// options-complete 2.4: the Simple/Advanced switch writes `g_gfx_advanced` at once.
#[allow(dead_code)]
pub fn set_advanced(cv: &mut Cvars, advanced: bool) {
    cv.set("g_gfx_advanced", u8::from(advanced).to_string());
}

/// options-complete 12.4: the keep-settings prompt (section 0 rule 3): a float counted down by frame time, shown as whole seconds.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct KeepPrompt {
    left: f32,
}
impl KeepPrompt {
    /// Start value 20 seconds, set when the prompt opens.
    #[allow(dead_code)]
    pub fn open() -> KeepPrompt {
        KeepPrompt { left: 20.0 }
    }
    #[allow(dead_code)]
    pub fn tick(&mut self, dt: f32) {
        if self.left < 1.0e8 {
            self.left -= dt;
        }
    }
    /// "Reverting in N sec.": the remaining time rounded up (measured 16 at 4.5 s, 6 at 14.4 s, 3 at 17.5 s).
    #[allow(dead_code)]
    pub fn seconds(&self) -> i32 {
        self.left.max(0.0).ceil() as i32
    }
    /// True when the time ran out unanswered: the old mode is restored.
    #[allow(dead_code)]
    pub fn expired(&self) -> bool {
        self.left <= 0.0
    }
    /// Answering replaces the timer by a large sentinel.
    #[allow(dead_code)]
    pub fn answer(&mut self) {
        self.left = 1.0e9;
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Hardware default (options-complete 13.1-13.5, 15.1, 15.2)
// ---------------------------------------------------------------------------------------------------------------

/// options-complete 15.2 (PR-5, closed 12-10, [code]): the 38 cvars the safe-mode routine writes, in this order, at every safe-mode
/// start. Integers print as `%d`, floats as float text (`%g`, the form `config.cfg` holds: `80`, `0.75`). Nothing else is written
/// after `r_scale_y`. What starts the routine (`-safe` or the crash guard) was not read; the caller decides.
#[allow(dead_code)]
pub const SAFE_MODE_WRITES: [(&str, &str); 38] = [
    ("r_deferred", "1"),
    ("r_deferred_mirrors", "0"),
    ("r_mirror_scale_x", "1"),
    ("r_mirror_scale_y", "1"),
    ("r_mirror_view_distance", "80"),
    ("r_aa", "0"),
    ("r_ssao", "0"),
    ("r_sun_shadow_quality", "0"),
    ("r_sun_shadow_texture_size", "2048"),
    ("r_fake_shadows", "1"),
    ("r_interior_shadow", "0"),
    ("r_far_shadow_disable", "1"),
    ("r_dof", "0"),
    ("r_color_correction", "0"),
    ("r_sunshafts", "0"),
    ("r_normal_maps", "0"),
    ("g_auto_traffic_headlights", "0"),
    ("g_vehicle_flare_lights", "0"),
    ("g_light_distance_factor", "0"),
    ("g_light_span_factor", "0"),
    ("g_rain_reflection", "0"),
    ("g_rain_reflect_cache", "0"),
    ("g_rain_reflect_traffic", "0"),
    ("g_rain_reflect_actor", "0"),
    ("g_rain_reflect_hookups", "0"),
    ("r_anisotropy_factor", "0"),
    ("r_texture_detail", "2"),
    ("g_veg_detail", "0"),
    ("g_grass_density", "0"),
    ("g_reflection", "0"),
    ("g_pedestrian", "0"),
    ("g_lod_factor_pedestrian", "1"),
    ("g_lod_factor_traffic", "1"),
    ("g_lod_factor_parked", "1"),
    ("g_menu_aa_limit", "8"),
    ("g_gfx_quality", "-1"),
    ("r_scale_x", "0.75"),
    ("r_scale_y", "0.75"),
];

/// options-complete 15.2 safe-mode branch: write the fixed reduced set (the hardware step is skipped; `r_setup_done` is not touched).
#[allow(dead_code)]
pub fn apply_safe_mode(cv: &mut Cvars) {
    for (n, v) in SAFE_MODE_WRITES {
        cv.set(n, v);
    }
}

/// One `default_setup_config` unit (13.4). Fields hold the unit's values; `None` is "unset" / nil in the table.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)]
pub struct HwConfig {
    pub deferred: bool,
    pub deferred_mirrors: bool,
    /// Unit built-in default 80.0 [measured] when the table shows `-`.
    pub mirror_view_distance: f32,
    pub mlaa: bool,
    pub ssao_quality: i32,
    pub shadows_quality: i32,
    pub anisotropy: f32,
    /// Inverted scale: the cvar's own value (`r_texture_detail`), higher = lower detail.
    pub texture_quality: i32,
    pub vegetation: i32,
    pub grass: i32,
    pub reflection: i32,
    pub pedestrian: bool,
    pub depth_of_field: bool,
    pub color_correction: bool,
    pub sunshafts: bool,
    pub traffic_headlights: bool,
    pub vehicle_flare_lights: bool,
    pub light_distance: f32,
    pub light_span: f32,
    pub rain_reflection_type: i32,
    /// cache, traffic, actor, hookups; `None` = "unset" in the table.
    pub rain_flags: Option<[bool; 4]>,
    /// `None` = nil.
    pub optimal: Option<(i32, i32)>,
    pub can_supersample: bool,
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
const fn cfg(
    deferred_mirrors: bool,
    mirror_view_distance: f32,
    mlaa: bool,
    ssao: i32,
    shadows: i32,
    aniso: f32,
    texture: i32,
    veg: i32,
    reflection: i32,
    pedestrian: bool,
    dof: bool,
    sunshafts: bool,
    headlights: bool,
    flare: bool,
    rain: i32,
    flags: Option<[bool; 4]>,
    optimal: Option<(i32, i32)>,
) -> HwConfig {
    // 13.4 table: `color_correction` and both light factors (1/1 or 0/0) equal the `pedestrian` column in every config; `grass` equals vegetation.
    let on = pedestrian;
    HwConfig {
        deferred: true,
        deferred_mirrors,
        mirror_view_distance,
        mlaa,
        ssao_quality: ssao,
        shadows_quality: shadows,
        anisotropy: aniso,
        texture_quality: texture,
        vegetation: veg,
        grass: veg,
        reflection,
        pedestrian,
        depth_of_field: dof,
        color_correction: on,
        sunshafts,
        traffic_headlights: headlights,
        vehicle_flare_lights: flare,
        light_distance: if on { 1.0 } else { 0.0 },
        light_span: if on { 1.0 } else { 0.0 },
        rain_reflection_type: rain,
        rain_flags: flags,
        optimal,
        can_supersample: false,
    }
}

#[allow(dead_code)]
const OFF4: Option<[bool; 4]> = Some([false; 4]);
#[allow(dead_code)]
const ON4: Option<[bool; 4]> = Some([true; 4]);

/// options-complete 13.4 config table [data], by unit name. `ati.hd.4850`, `nv.gtx.285` and `nv.gtx.250` equal `nv.gtx.460`.
/// Argument order: mirrors, mirror distance, mlaa, ssao, shadows, aniso, texture, veg/grass, reflection, pedestrian, dof, sunshafts,
/// headlights, flare, rain type, rain flags, optimal.
#[allow(dead_code)]
pub fn hw_config(name: &str) -> Option<HwConfig> {
    Some(match name {
        "default" => cfg(true, 80.0, false, 1, 2, 0.2, 1, 1, 1, true, true, true, true, true, 1, None, None),
        "minimum" => cfg(false, 80.0, false, 0, 0, 0.0, 2, 0, 0, false, false, false, false, false, 0, OFF4, Some((960, 540))),
        "deferred.lower" => cfg(true, 80.0, false, 0, 2, 0.2, 0, 1, 1, true, false, false, true, true, 1, None, Some((1240, 800))),
        "deferred.medium" => cfg(true, 80.0, false, 1, 2, 0.2, 0, 2, 1, true, true, true, true, true, 1, OFF4, Some((1600, 900))),
        "nv.gtx.460" | "nv.gtx.285" | "nv.gtx.250" | "ati.hd.4850" => cfg(true, 160.0, true, 2, 5, 1.0, 0, 2, 3, true, true, true, true, true, 3, ON4, None),
        "nv.gt.220" => cfg(true, 80.0, false, 1, 2, 0.2, 0, 2, 1, true, true, true, true, true, 1, OFF4, Some((1600, 900))),
        "nv.gtx.7800" => cfg(true, 80.0, false, 0, 0, 0.2, 0, 1, 1, true, false, false, true, true, 1, OFF4, Some((1280, 720))),
        "nv.gt.7600" => cfg(false, 80.0, false, 0, 0, 0.2, 0, 1, 1, true, false, false, true, false, 0, OFF4, Some((1280, 720))),
        "ati.hd.4550" => cfg(true, 80.0, false, 0, 0, 0.2, 0, 1, 1, true, false, false, true, false, 1, OFF4, Some((1280, 720))),
        "nv.gs.8400" => cfg(false, 80.0, false, 0, 0, 0.2, 0, 1, 1, true, false, false, false, false, 0, OFF4, Some((1024, 580))),
        _ => return None,
    })
}

impl HwConfig {
    /// options-complete 15.1 [code]: keep the worse value of the two, field by field. On/off keys AND, numbers minimum,
    /// `texture_quality` maximum (inverted scale), `reflection` bitwise AND, nil `optimal` loses (stored as the largest unsigned).
    /// An unset rain-flag set against a set one keeps the set one: the spec does not say and no stock tie pairs them (RQ-1211-OB1).
    #[allow(dead_code)]
    pub fn merge(&self, o: &HwConfig) -> HwConfig {
        let opt = |a: Option<(i32, i32)>| a.map_or((u32::MAX, u32::MAX), |(x, y)| (x as u32, y as u32));
        let (ax, ay) = opt(self.optimal);
        let (bx, by) = opt(o.optimal);
        let (mx, my) = (ax.min(bx), ay.min(by));
        HwConfig {
            deferred: self.deferred && o.deferred,
            deferred_mirrors: self.deferred_mirrors && o.deferred_mirrors,
            mirror_view_distance: self.mirror_view_distance.min(o.mirror_view_distance),
            mlaa: self.mlaa && o.mlaa,
            ssao_quality: self.ssao_quality.min(o.ssao_quality),
            shadows_quality: self.shadows_quality.min(o.shadows_quality),
            anisotropy: self.anisotropy.min(o.anisotropy),
            texture_quality: self.texture_quality.max(o.texture_quality),
            vegetation: self.vegetation.min(o.vegetation),
            grass: self.grass.min(o.grass),
            reflection: self.reflection & o.reflection,
            pedestrian: self.pedestrian && o.pedestrian,
            depth_of_field: self.depth_of_field && o.depth_of_field,
            color_correction: self.color_correction && o.color_correction,
            sunshafts: self.sunshafts && o.sunshafts,
            traffic_headlights: self.traffic_headlights && o.traffic_headlights,
            vehicle_flare_lights: self.vehicle_flare_lights && o.vehicle_flare_lights,
            light_distance: self.light_distance.min(o.light_distance),
            light_span: self.light_span.min(o.light_span),
            rain_reflection_type: self.rain_reflection_type.min(o.rain_reflection_type),
            rain_flags: match (self.rain_flags, o.rain_flags) {
                (Some(a), Some(b)) => Some([a[0] && b[0], a[1] && b[1], a[2] && b[2], a[3] && b[3]]),
                (a, None) => a,
                (None, b) => b,
            },
            optimal: if mx == u32::MAX { None } else { Some((mx as i32, my as i32)) },
            can_supersample: self.can_supersample && o.can_supersample,
        }
    }
}

/// One `default_setup_entry` (13.3). Ids and memory bounds are `None` when the entry does not set them.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)]
pub struct HwEntry {
    pub weight: u32,
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub memory_min: Option<u32>,
    pub memory_max: Option<u32>,
    pub config: HwConfig,
}

/// The four generic memory entries (13.3 text): `Default`, `<200MB`, `<300MB`, `>300MB`. The 1,651 card entries come from the player's
/// install (`def/default_gfx_setup.sii` and its two included files); no parser here.
#[allow(dead_code)]
pub fn generic_entries() -> [HwEntry; 4] {
    let e = |weight, memory_min, memory_max, name: &str| HwEntry { weight, vendor_id: None, device_id: None, memory_min, memory_max, config: hw_config(name).unwrap() };
    [e(0, None, None, "default"), e(1000, None, Some(200), "minimum"), e(10, Some(201), Some(300), "deferred.lower"), e(10, Some(301), None, "deferred.medium")]
}

/// What the video device reports (13.2): adapter ids and dedicated memory in MB, `None` = unknown (-1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[allow(dead_code)]
pub struct Adapter {
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub memory_mb: Option<u32>,
}

/// options-complete 13.2 [code]: does an entry match the adapter.
#[allow(dead_code)]
pub fn entry_matches(e: &HwEntry, a: &Adapter) -> bool {
    if a.memory_mb.is_none() && (e.memory_min.is_some() || e.memory_max.is_some()) {
        return false;
    }
    let entry_has_id = e.vendor_id.is_some() || e.device_id.is_some();
    if a.vendor_id.is_none() && a.device_id.is_none() && entry_has_id {
        return false; // "adapter ids all unknown matches only entries with no ids"
    }
    let differs = |x: Option<u32>, y: Option<u32>| matches!((x, y), (Some(p), Some(q)) if p != q);
    if differs(e.vendor_id, a.vendor_id) || differs(e.device_id, a.device_id) {
        return false;
    }
    if let Some(m) = a.memory_mb {
        if e.memory_min.is_some_and(|lo| m < lo) || e.memory_max.is_some_and(|hi| m > hi) {
            return false;
        }
    }
    true
}

/// options-complete 13.2 + 15.1 [code]: matches in file order; the pick starts as the first match's config; a strictly higher weight
/// replaces it (earlier merges dropped), an equal weight merges, a lower one is skipped.
#[allow(dead_code)]
pub fn select_config(entries: &[HwEntry], a: &Adapter) -> Option<HwConfig> {
    let mut pick: Option<(u32, HwConfig)> = None;
    for e in entries.iter().filter(|e| entry_matches(e, a)) {
        pick = Some(match pick {
            None => (e.weight, e.config),
            Some((w, _)) if e.weight > w => (e.weight, e.config),
            Some((w, c)) if e.weight == w => (w, c.merge(&e.config)),
            Some(p) => p,
        });
    }
    pick.map(|p| p.1)
}

/// options-complete 13.4 scale rule [code]: `r_scale` for one axis. 1.0 when optimal is nil, the screen size is 0 or `deferred` is off.
#[allow(dead_code)]
pub fn hw_scale(optimal: Option<i32>, screen: i32, deferred: bool, can_supersample: bool) -> f32 {
    match optimal {
        Some(o) if screen > 0 && deferred => {
            let cap = if can_supersample { 2.0 } else { 1.0 };
            (o as f32 / screen as f32).clamp(0.5, cap)
        }
        _ => 1.0,
    }
}

impl HwConfig {
    /// options-complete 13.4 [code]: the cvars written, in order. `r_normal_maps` is not written: 13.4 lists no config key for it
    /// (reader question RQ-1211-OB1), so it keeps the saved or default value.
    #[allow(dead_code)]
    pub fn write(&self, cv: &mut Cvars, width: i32, height: i32) {
        let b = |v: bool| u8::from(v).to_string();
        let sh = if (0..6).contains(&self.shadows_quality) { self.shadows_quality as usize } else { 0 };
        cv.set("r_deferred", b(self.deferred));
        cv.set("r_deferred_mirrors", b(self.deferred_mirrors));
        cv.set("r_mirror_scale_x", "1");
        cv.set("r_mirror_scale_y", "1");
        cv.set("r_mirror_view_distance", fmt_g(f64::from(self.mirror_view_distance)));
        cv.set("r_aa", b(self.mlaa));
        cv.set("r_ssao", self.ssao_quality.to_string());
        cv.set("r_sun_shadow_quality", SHADOWS[sh].1.to_string());
        cv.set("r_sun_shadow_texture_size", SHADOWS[sh].2.to_string());
        cv.set("r_fake_shadows", (u8::from(self.shadows_quality != 0) + 1).to_string());
        cv.set("r_interior_shadow", b(self.shadows_quality > 2));
        cv.set("r_far_shadow_disable", b(self.shadows_quality < 2));
        cv.set("r_dof", b(self.depth_of_field));
        cv.set("r_color_correction", b(self.color_correction));
        cv.set("r_sunshafts", b(self.sunshafts));
        cv.set("g_auto_traffic_headlights", b(self.traffic_headlights));
        cv.set("g_vehicle_flare_lights", b(self.vehicle_flare_lights));
        cv.set("g_light_distance_factor", fmt_g(f64::from(self.light_distance)));
        cv.set("g_light_span_factor", fmt_g(f64::from(self.light_span)));
        cv.set("g_rain_reflection", self.rain_reflection_type.to_string());
        if let Some(f) = self.rain_flags {
            for (n, v) in WEATHER_FLAG_CVARS.iter().zip(f) {
                cv.set(n, b(v));
            }
        }
        cv.set("r_anisotropy_factor", fmt_g(f64::from(self.anisotropy)));
        cv.set("r_texture_detail", self.texture_quality.to_string());
        cv.set("g_veg_detail", self.vegetation.to_string());
        cv.set("g_grass_density", self.grass.to_string());
        cv.set("g_reflection", self.reflection.to_string());
        cv.set("g_pedestrian", b(self.pedestrian));
        cv.set("g_gfx_quality", "-1");
        let (ox, oy) = (self.optimal.map(|p| p.0), self.optimal.map(|p| p.1));
        cv.set("r_scale_x", fmt_g(f64::from(hw_scale(ox, width, self.deferred, self.can_supersample))));
        cv.set("r_scale_y", fmt_g(f64::from(hw_scale(oy, height, self.deferred, self.can_supersample))));
    }
}

/// options-complete 15.2 [code]: the start-up step. In safe mode the reduced set is written and `r_setup_done` is left alone; otherwise
/// the hardware default runs only while `r_setup_done` reads 0 (its built-in default), then writes `r_setup_done` 1. `width` and `height`
/// are the size the video device reports at that moment. Returns true when anything was written.
#[allow(dead_code)]
pub fn hardware_default(cv: &mut Cvars, safe_mode: bool, entries: &[HwEntry], adapter: &Adapter, width: i32, height: i32) -> bool {
    if safe_mode {
        apply_safe_mode(cv);
        return true;
    }
    if cv.get("r_setup_done").map_or(0, |t| t.trim().parse::<i32>().unwrap_or(0)) != 0 {
        return false;
    }
    if let Some(c) = select_config(entries, adapter) {
        c.write(cv, width, height);
    }
    cv.set("r_setup_done", "1");
    true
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

    fn card(vendor: u32, device: u32, weight: u32, config: &str) -> HwEntry {
        HwEntry { weight, vendor_id: Some(vendor), device_id: Some(device), memory_min: None, memory_max: None, config: hw_config(config).unwrap() }
    }

    fn got(cv: &Cvars, names: &[&str]) -> Vec<String> {
        names.iter().map(|n| cv.get(n).unwrap_or("<unset>").to_string()).collect()
    }

    #[test]
    fn hw_13_5_worked_example_fresh_home_4090() {
        // options-complete 13.5: RTX 4090, 24138 MB, vendor 0x10DE, device not in the table: Default (w0) + Generic >300MB (w10) -> deferred.medium.
        let mut entries = generic_entries().to_vec();
        entries.push(card(0x10DE, 0x0E22, 120, "nv.gtx.460"));
        let a = Adapter { vendor_id: Some(0x10DE), device_id: Some(0x2684), memory_mb: Some(24138) };
        let mut cv = Cvars::default();
        assert!(hardware_default(&mut cv, false, &entries, &a, 0, 0));
        let names = [
            "r_deferred_mirrors", "r_ssao", "r_aa", "r_sun_shadow_quality", "r_sun_shadow_texture_size", "r_fake_shadows", "r_interior_shadow",
            "r_far_shadow_disable", "r_dof", "r_color_correction", "r_sunshafts", "g_auto_traffic_headlights", "g_vehicle_flare_lights",
            "g_light_distance_factor", "g_light_span_factor", "g_rain_reflection", "g_rain_reflect_cache", "g_rain_reflect_traffic",
            "g_rain_reflect_actor", "g_rain_reflect_hookups", "r_anisotropy_factor", "r_texture_detail", "g_veg_detail", "g_grass_density",
            "g_reflection", "g_pedestrian", "r_mirror_view_distance", "g_gfx_quality", "r_scale_x", "r_scale_y", "r_setup_done",
        ];
        let want = [
            "1", "1", "0", "1", "4096", "2", "0", "0", "1", "1", "1", "1", "1", "1", "1", "1", "0", "0", "0", "0", "0.2", "0", "2", "2", "1", "1", "80", "-1",
            "1", "1", "1",
        ];
        assert_eq!(got(&cv, &names), want);
        // second start in the same home: nothing runs (15.2).
        let before = cv.log.len();
        assert!(!hardware_default(&mut cv, false, &entries, &a, 1920, 1080));
        assert_eq!(cv.log.len(), before);
    }

    #[test]
    fn hw_13_5_second_example_gtx460_1gb() {
        let mut entries = generic_entries().to_vec();
        entries.push(card(0x10DE, 0x0E22, 120, "nv.gtx.460"));
        let a = Adapter { vendor_id: Some(0x10DE), device_id: Some(0x0E22), memory_mb: Some(1024) };
        let mut cv = Cvars::default();
        hardware_default(&mut cv, false, &entries, &a, 0, 0);
        let names = ["r_ssao", "r_sun_shadow_quality", "r_sun_shadow_texture_size", "r_far_shadow_disable", "r_interior_shadow", "r_aa", "r_anisotropy_factor", "r_mirror_view_distance", "g_rain_reflection", "g_rain_reflect_hookups", "g_reflection"];
        assert_eq!(got(&cv, &names), ["2", "3", "4096", "0", "1", "1", "1", "160", "3", "1", "3"]);
        // the memory entry `<200MB` does not match 1 GB; 100 MB picks `minimum` (weight 1000 beats the card).
        let low = Adapter { memory_mb: Some(100), ..a };
        assert_eq!(select_config(&entries, &low), hw_config("minimum"));
    }

    #[test]
    fn hw_13_2_match_rule_and_scale() {
        let e = card(0x10DE, 1, 5, "minimum");
        assert!(!entry_matches(&e, &Adapter::default()));
        assert!(entry_matches(&generic_entries()[0], &Adapter::default()));
        assert!(!entry_matches(&generic_entries()[3], &Adapter::default())); // memory unknown, entry has memory_min
        assert!(!entry_matches(&card(0x1002, 1, 5, "minimum"), &Adapter { vendor_id: Some(0x10DE), device_id: None, memory_mb: Some(512) }));
        // 13.4 scale rule: clamp(optimal / size, 0.5, cap); 1.0 for nil optimal, size 0 or deferred off.
        assert_eq!(hw_scale(Some(1600), 1920, true, false), 1600.0 / 1920.0);
        assert_eq!(hw_scale(Some(1600), 800, true, false), 1.0);
        assert_eq!(hw_scale(Some(1600), 800, true, true), 2.0);
        assert_eq!(hw_scale(Some(960), 3840, true, false), 0.5);
        assert_eq!((hw_scale(None, 1920, true, false), hw_scale(Some(900), 0, true, false), hw_scale(Some(900), 1080, false, false)), (1.0, 1.0, 1.0));
        // shadows index above 5 reads entry 0.
        let mut c = hw_config("deferred.medium").unwrap();
        c.shadows_quality = 9;
        let mut cv = Cvars::default();
        c.write(&mut cv, 1920, 1080);
        assert_eq!(got(&cv, &["r_sun_shadow_quality", "r_sun_shadow_texture_size"]), ["0", "2048"]);
    }

    #[test]
    fn hw_15_1_tie_merges_worse_value_and_higher_weight_replaces() {
        // 15.1 stock case: device 0x683D, weight 110: ati.hd.4550 twice, ati.hd.4850 21 times: the merge equals ati.hd.4550 on every key.
        let mut entries = generic_entries().to_vec();
        entries.push(card(0x1002, 0x683D, 110, "ati.hd.4550"));
        for _ in 0..21 {
            entries.push(card(0x1002, 0x683D, 110, "ati.hd.4850"));
        }
        entries.push(card(0x1002, 0x683D, 110, "ati.hd.4550"));
        let a = Adapter { vendor_id: Some(0x1002), device_id: Some(0x683D), memory_mb: Some(1024) };
        assert_eq!(select_config(&entries, &a), hw_config("ati.hd.4550"));
        // rules per field: texture takes the maximum, reflection ANDs, nil optimal loses.
        let (x, y) = (hw_config("minimum").unwrap(), hw_config("nv.gtx.460").unwrap());
        let m = x.merge(&y);
        assert_eq!((m.texture_quality, m.reflection, m.optimal, m.ssao_quality, m.mlaa), (2, 0, Some((960, 540)), 0, false));
        // a strictly higher weight replaces the earlier merges.
        let two = [card(1, 1, 110, "ati.hd.4550"), card(1, 1, 110, "nv.gtx.460"), card(1, 1, 120, "nv.gt.220")];
        assert_eq!(select_config(&two, &Adapter { vendor_id: Some(1), device_id: Some(1), memory_mb: Some(512) }), hw_config("nv.gt.220"));
        // a lower weight is skipped.
        let low = [card(1, 1, 120, "nv.gt.220"), card(1, 1, 110, "nv.gtx.460")];
        assert_eq!(select_config(&low, &Adapter { vendor_id: Some(1), device_id: Some(1), memory_mb: Some(512) }), hw_config("nv.gt.220"));
    }

    #[test]
    fn hw_15_2_safe_mode_order_and_values() {
        assert_eq!(SAFE_MODE_WRITES.len(), 38);
        assert_eq!(SAFE_MODE_WRITES[0], ("r_deferred", "1"));
        assert_eq!(SAFE_MODE_WRITES[4], ("r_mirror_view_distance", "80"));
        assert_eq!(SAFE_MODE_WRITES[8], ("r_sun_shadow_texture_size", "2048"));
        assert_eq!(SAFE_MODE_WRITES[26], ("r_texture_detail", "2"));
        assert_eq!(SAFE_MODE_WRITES[34], ("g_menu_aa_limit", "8"));
        assert_eq!(SAFE_MODE_WRITES[35], ("g_gfx_quality", "-1"));
        assert_eq!(SAFE_MODE_WRITES[36], ("r_scale_x", "0.75"));
        assert_eq!(SAFE_MODE_WRITES[37], ("r_scale_y", "0.75"));
        let mut cv = Cvars::default();
        // safe mode writes at every start, even when `r_setup_done` is already 1, and leaves it alone.
        cv.set("r_setup_done", "1");
        cv.log.clear();
        assert!(hardware_default(&mut cv, true, &generic_entries(), &Adapter::default(), 1920, 1080));
        let names: Vec<&str> = SAFE_MODE_WRITES.iter().map(|w| w.0).collect();
        assert_eq!(cv.log.iter().map(String::as_str).collect::<Vec<_>>(), names);
        assert_eq!(cv.get("r_setup_done"), Some("1"));
        assert_eq!(cv.get("r_aa"), Some("0"));
        // each name appears once.
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 38);
    }
}
