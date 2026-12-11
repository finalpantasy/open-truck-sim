//! Options: four tabs (Graphics, Audio, Gameplay, Keys & Buttons) over the stock option screens' windows
//! (`/ui/options/display.sii`, `audio.sii`, `gameplay.sii`, `keyboard.sii`). The scripts hold the window and
//! Apply; their sliders and list boxes are stock's own widgets, which `screen.rs` does not draw, so every value is
//! a button that steps through its choices. Tab names, Master volume, Apply and Mute use the game's strings; the
//! other row names are ours (re-questions.md). Keys & Buttons lists the bindings, read only.

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::Assets;
use super::screen::{Locale, Screen, Templates};
use super::options_gfx::{AA_LABELS, SHADOWS};
use super::settings_store::{SIZES, Settings};

const APPLY: i32 = 1000;
const BACK: i32 = 9001;
const TAB0: i32 = 9910;
const ROW0: i32 = 9920;
const LABEL0: i32 = 9940;
/// (script, locale key of the tab name, fallback)
const TABS: [(&str, &str, &str); 4] = [("display", "graphics", "Graphics"), ("audio", "audio", "Audio"), ("gameplay", "gameplay", "Gameplay"), ("keyboard", "keyboard_ico", "Keys & Buttons")];
/// `r_vsync` entries (options-complete 2.2); the quality row's "custom" is index 0 (`g_gfx_quality` -1).
const VSYNC_LABELS: [&str; 3] = ["Off", "On", "Economic"];
const PRESET_LABELS: [&str; 5] = ["Custom", "Low", "Medium", "High", "Ultra"];
const TAB_LEFT: f32 = 300.0;
const TAB_STEP: f32 = 210.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// Leave the options; true when Apply was pressed (the settings changed and were saved).
    Close(bool),
}

pub struct Options {
    screens: Vec<Screen>,
    pub tab: usize,
    pub settings: Settings,
    /// The bindings shown on the last tab.
    bindings: Vec<(String, String)>,
}

impl Options {
    #[allow(clippy::too_many_arguments)]
    pub fn new(vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer, settings: Settings) -> anyhow::Result<Options> {
        let mut screens = Vec::new();
        for (script, _, _) in TABS {
            let mut s = Screen::load(vfs, &format!("/ui/options/{script}.sii"), assets, locale, templates, o, r)?;
            // The script's own widgets are not drawn; keep its window and Apply.
            s.hide_below(780.0, &[APPLY]);
            for (n, (_, key, fallback)) in TABS.iter().enumerate() {
                let x = TAB_LEFT + n as f32 * TAB_STEP;
                s.add_button(vfs, assets, locale, templates, o, r, TAB0 + n as i32, "btn.tab", locale.get(key).unwrap_or(fallback), [x, x + TAB_STEP - 8.0, 840.0, 798.0], 60);
            }
            for n in 0..6 {
                let top = 740.0 - n as f32 * 64.0;
                s.add_text(vfs, assets, locale, o, r, LABEL0 + n, "txt.normal.right", &[""], [300.0, 760.0, top, top - 40.0], 50);
                s.add_button(vfs, assets, locale, templates, o, r, ROW0 + n, "btn.normal", "", [780.0, 1100.0, top, top - 40.0], 50);
            }
            s.add_button(vfs, assets, locale, templates, o, r, BACK, "btn.normal", "@@back@@", [40.0, 240.0, 67.0, 37.0], 60);
            screens.push(s);
        }
        let bindings = crate::controls::BINDINGS.lines().filter_map(|l| l.split_once(" = ").map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))).filter(|(a, _)| !a.is_empty()).collect();
        let mut o = Options { screens, tab: 0, settings, bindings };
        o.sync(locale);
        Ok(o)
    }

    pub fn screen(&self) -> &Screen {
        &self.screens[self.tab]
    }

    /// (label, value) of the rows of the current tab; empty strings hide a row.
    fn rows(&self, locale: &Locale) -> Vec<(String, String)> {
        let s = &self.settings;
        let on = |b: bool| if b { "On" } else { "Off" }.to_string();
        match self.tab {
            0 => vec![
                ("View distance".into(), format!("{} of 4", s.view)),
                ("Window size".into(), format!("{} x {}", s.size.0, s.size.1)),
                ("Vertical sync".into(), VSYNC_LABELS[s.vsync.clamp(0, 2) as usize].to_string()),
                ("Quality preset".into(), PRESET_LABELS[(s.gfx.quality_now() + 1) as usize].to_string()),
                ("Anti-aliasing".into(), AA_LABELS[s.gfx.looks.aa.clamp(0, 6) as usize].to_string()),
                ("Shadows".into(), SHADOWS[s.gfx.looks.shadow.min(5)].0.to_string()),
            ],
            1 => vec![(locale.get("master_volume").unwrap_or("Master volume").to_string(), format!("{}% (not applied yet)", s.volume)), (locale.get("mute_player").unwrap_or("Mute").to_string(), on(s.mute))],
            2 => vec![("Units".into(), if s.metric { "Metric" } else { "Imperial" }.to_string())],
            _ => self.bindings.iter().take(6).cloned().collect(),
        }
    }

    pub fn sync(&mut self, locale: &Locale) {
        let rows = self.rows(locale);
        let editable = self.tab != 3;
        for (n, screen) in self.screens.iter_mut().enumerate() {
            let current = n == self.tab;
            for k in 0..6usize {
                let row = if current { rows.get(k) } else { None };
                if let Some(i) = screen.item_mut(ROW0 + k as i32) {
                    i.visible = row.is_some();
                    i.enabled = editable;
                }
                if let Some(i) = screen.item_mut(LABEL0 + k as i32) {
                    i.visible = row.is_some();
                }
                screen.set_label(ROW0 + k as i32, row.map_or("", |r| r.1.as_str()));
                screen.set_label(LABEL0 + k as i32, row.map_or("", |r| r.0.as_str()));
            }
        }
    }

    /// Steps the value of row `k` of the current tab.
    fn step(&mut self, k: usize) {
        step_settings(&mut self.settings, self.tab, k);
    }

    pub fn act(&mut self, id: i32, locale: &Locale) -> Event {
        match id {
            BACK => return Event::Close(false),
            APPLY => return Event::Close(true),
            t if (TAB0..TAB0 + TABS.len() as i32).contains(&t) => self.tab = (t - TAB0) as usize,
            r if (ROW0..ROW0 + 6).contains(&r) => self.step((r - ROW0) as usize),
            _ => return Event::None,
        }
        self.sync(locale);
        Event::None
    }
}

/// Steps the value of row `k` of tab `tab` (pure, so the wiring is testable).
fn step_settings(s: &mut Settings, tab: usize, k: usize) {
    match (tab, k) {
        (0, 0) => s.view = (s.view + 1) % 5,
        (0, 1) => s.size = SIZES[(SIZES.iter().position(|&z| z == s.size).map_or(0, |i| i + 1)) % SIZES.len()],
        (0, 2) => s.vsync = (s.vsync + 1) % 3,
        // options-complete 2.3 (OP-04): a preset stop writes the staged looks; 2.2 value lists for the rows below
        (0, 3) => s.gfx.choose_preset((s.gfx.quality_now() + 1).rem_euclid(4) as usize),
        (0, 4) => {
            s.gfx.looks.aa = (s.gfx.looks.aa + 1) % AA_LABELS.len() as i32;
            s.gfx.quality = s.gfx.quality_now();
        }
        (0, 5) => {
            s.gfx.looks.shadow = (s.gfx.looks.shadow + 1) % SHADOWS.len();
            s.gfx.quality = s.gfx.quality_now();
        }
        (1, 0) => s.volume = if s.volume >= 100 { 0 } else { (s.volume / 10 * 10 + 10).min(100) },
        (1, 1) => s.mute = !s.mute,
        (2, 0) => s.metric = !s.metric, // options-complete 5, 0.1: write the selected profile's g_mph on Apply
        _ => {}
    }
}


// ---------------------------------------------------------------------------------------------------------------
// Options overview, sub-screens and Apply state (options-complete 0 rule 3, 2.5, 12.4, 12.6, 14.2, 14.5, 15.3, 15.5).
// Pure rules; the four drawn tabs adopt them as the screens that use them are added. Stubs (open): the HDR percent-to-value
// table and the HDR light and dark ranges (RUN OC-4c/4d), eye choice id 100 entries and slider id 110 scale (RUN OC-4e),
// the roles of Brightness ids 300, 305, 400 and HDR ids 211, 10200, 20000, 20200 (not stated).
// ---------------------------------------------------------------------------------------------------------------

/// The eight tabs of the Options overview (options.md 0 rule 1), in order.
pub const OVERVIEW_TABS: [&str; 8] = ["options.gfx", "audio", "gameplay", "interface", "keyboard", "controller", "online", "access"];
/// Id of the "Reset to defaults" button per tab (15.3): controller, audio and eye 1100; keyboard 1000; online 1103.
pub fn reset_button_id(tab: &str) -> Option<i32> {
    match tab {
        "controller" | "audio" | "eye" => Some(1100),
        "keyboard" => Some(1000),
        "online" => Some(1103),
        _ => None,
    }
}
/// Sub-screen ids (2.5).
pub const BRIGHTNESS_IDS: [i32; 6] = [200, 210, 220, 300, 305, 400];
pub const BRIGHTNESS_RESET: i32 = 200;
pub const BRIGHTNESS_OPEN_HDR: i32 = 210;
pub const BRIGHTNESS_CONFIRM: i32 = 220;
pub const HDR_IDS: [i32; 8] = [200, 210, 211, 220, 10000, 10200, 20000, 20200];
pub const HDR_BACK: i32 = 200;
pub const HDR_RESET: i32 = 210;
pub const HDR_CONTINUE: i32 = 220;
pub const HDR_LIGHT_SLIDER: i32 = 10000;
/// Eye tracking screen ids (15.5).
pub const EYE_RESET: i32 = 1100;
pub const EYE_PORTAL: i32 = 667;
pub const EYE_SLIDER_FIXED: i32 = 666;
pub const EYE_HINT_IDS: [i32; 2] = [2000, 2001];
pub const EYE_TEXT_IDS: [i32; 7] = [8000, 8010, 8020, 8021, 8022, 8023, 8200];
pub const EYE_INPUT_LINE: i32 = 8100;
pub const EYE_BUTTON: i32 = 8110;
/// Eye choice 100 and slider 110 (15.5): the slider is enabled only while `g_eye_pause` is above 1 and runs 0..300.
pub const EYE_CHOICE_PAUSE: i32 = 100;
pub const EYE_SLIDER_GAZE: i32 = 110;
pub const EYE_GAZE_RANGE: (i32, i32) = (0, 300);
pub fn eye_gaze_slider_enabled(g_eye_pause: i32) -> bool {
    g_eye_pause > 1
}
/// Eye Reset (15.5): the default texts of `g_eye_pause` and `g_eye_pause_gaze` (whether it clears the presets is open, RUN OC-4e).
pub const EYE_RESET_WRITES: [(&str, &str); 2] = [("g_eye_pause", "0"), ("g_eye_pause_gaze", "3000")];

/// Brightness Setup (12.6, 14.5 measured): slider 0..100 default 50, reset id 200 sets 50.
#[derive(Clone, Debug, PartialEq)]
pub struct Brightness {
    pub slider: i32,
    /// (white, black) handed over by the HDR screen's Continue; applied on this screen's Confirm.
    pub pending_hdr: Option<(f64, f64)>,
}
impl Default for Brightness {
    fn default() -> Brightness {
        Brightness { slider: 50, pending_hdr: None }
    }
}
impl Brightness {
    pub fn set(&mut self, s: i32) {
        self.slider = s.clamp(0, 100);
    }
    pub fn reset(&mut self) {
        self.slider = 50;
    }
    /// HDR Continue hands both values to Brightness; Back (`hdr_back`) returns without them.
    pub fn hdr_continue(&mut self, white: f64, black: f64) {
        self.pending_hdr = Some((white, black));
    }
    pub fn hdr_back(&mut self) {}
    /// Confirm (measured 14.5): `r_sdr_display_gray_offset` = (value - 50) x 0.04 (`r_hdr_...` on an HDR display); then, when handed over and the
    /// white value is nonzero, the black and white cvars (`r_sdr_display_black`/`white`, HDR pair on an HDR display). Then the config is saved.
    pub fn confirm(&self, hdr_display: bool) -> Vec<(&'static str, String)> {
        let p = if hdr_display { "r_hdr_display_" } else { "r_sdr_display_" };
        let gray = if hdr_display { "r_hdr_display_gray_offset" } else { "r_sdr_display_gray_offset" };
        let mut out = vec![(gray, super::options_gfx::fmt_g(f64::from(self.slider - 50) * 0.04))];
        if let Some((w, b)) = self.pending_hdr {
            if w != 0.0 {
                out.push((if p.starts_with("r_hdr") { "r_hdr_display_black" } else { "r_sdr_display_black" }, super::options_gfx::fmt_g(b)));
                out.push((if p.starts_with("r_hdr") { "r_hdr_display_white" } else { "r_sdr_display_white" }, super::options_gfx::fmt_g(w)));
            }
        }
        out
    }
}
/// Percent mapping on screen open (14.2): v clamped to 1e-20, log (identity open: RUN OC-4c, so the caller
/// passes the log value), clamped to [lo, hi], percent = (x - lo) / (hi - lo) x 100 clamped 0..100. White lo 7 hi 13; black lo -14 hi 1.
pub const HDR_WHITE_RANGE: (f64, f64) = (7.0, 13.0);
pub const HDR_BLACK_RANGE: (f64, f64) = (-14.0, 1.0);
pub fn hdr_percent(logged: f64, range: (f64, f64)) -> f64 {
    ((logged.clamp(range.0, range.1) - range.0) / (range.1 - range.0) * 100.0).clamp(0.0, 100.0)
}

/// Apply button (0 rule 3, measured): greyed until a staged change; resolution, refresh rate and fullscreen changes raise the keep-settings
/// prompt ("Reverting in N seconds", N = 20, `options_gfx::KeepPrompt`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplyState {
    dirty: bool,
    display_changed: bool,
}
impl ApplyState {
    pub fn changed(&mut self, display_mode: bool) {
        self.dirty = true;
        self.display_changed |= display_mode;
    }
    pub fn enabled(&self) -> bool {
        self.dirty
    }
    /// Pressing Apply: the prompt opens only when a display mode value changed; the state is clean afterwards.
    pub fn apply(&mut self) -> Option<super::options_gfx::KeepPrompt> {
        let p = self.display_changed.then(super::options_gfx::KeepPrompt::open);
        *self = ApplyState::default();
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_step_through_the_spec_lists() {
        // options-complete 2.2 (vsync 0..2, aa 0..6, shadows 6 entries), 2.3 (preset stops), 3 (volume 0..100)
        let mut s = Settings::default();
        for want in [2, 0, 1] {
            step_settings(&mut s, 0, 2);
            assert_eq!(s.vsync, want);
        }
        s.gfx.looks.aa = 6;
        step_settings(&mut s, 0, 4);
        assert_eq!((s.gfx.looks.aa, s.gfx.quality), (0, -1));
        step_settings(&mut s, 0, 3);
        assert_eq!((s.gfx.quality, s.gfx.quality_now()), (0, 0));
        step_settings(&mut s, 0, 4);
        assert_eq!(s.gfx.quality, -1);
        s.gfx.choose_preset(3);
        step_settings(&mut s, 0, 3);
        assert_eq!(s.gfx.quality, 0);
        s.gfx.looks.shadow = 5;
        step_settings(&mut s, 0, 5);
        assert_eq!(s.gfx.looks.shadow, 0);
        s.volume = 95;
        step_settings(&mut s, 1, 0);
        assert_eq!(s.volume, 100);
        step_settings(&mut s, 1, 0);
        assert_eq!(s.volume, 0);
    }

    #[test]
    fn overview_subscreens_brightness_and_apply_state() {
        // options-complete 2.5, 12.4, 12.6, 14.5, 15.3, 15.5
        assert_eq!(OVERVIEW_TABS.len(), 8);
        assert_eq!([reset_button_id("controller"), reset_button_id("keyboard"), reset_button_id("online"), reset_button_id("eye"), reset_button_id("access")], [Some(1100), Some(1000), Some(1103), Some(1100), None]);
        assert_eq!((BRIGHTNESS_IDS, HDR_IDS[4]), ([200, 210, 220, 300, 305, 400], 10000));
        // Brightness: default 50, SDR gray offset (value - 50) x 0.04 after Confirm (measured: 38 -> -0.48, 44 -> -0.24)
        let mut b = Brightness::default();
        assert_eq!(b.confirm(false), vec![("r_sdr_display_gray_offset", "0".to_string())]);
        b.set(38);
        assert_eq!(b.confirm(false)[0].1, "-0.48");
        b.set(44);
        assert_eq!(b.confirm(false)[0].1, "-0.24");
        b.reset();
        assert_eq!(b.slider, 50);
        // HDR Back hands nothing; Continue hands both values, applied on Confirm only when white is nonzero
        b.hdr_back();
        assert_eq!(b.confirm(true).len(), 1);
        b.hdr_continue(0.0, 1.0);
        assert_eq!(b.confirm(true).len(), 1);
        b.hdr_continue(80.0, 0.5);
        assert_eq!(b.confirm(true).iter().map(|c| c.0).collect::<Vec<_>>(), ["r_hdr_display_gray_offset", "r_hdr_display_black", "r_hdr_display_white"]);
        // 14.2 percent mapping ends
        assert_eq!((hdr_percent(7.0, HDR_WHITE_RANGE), hdr_percent(13.0, HDR_WHITE_RANGE), hdr_percent(-20.0, HDR_BLACK_RANGE)), (0.0, 100.0, 0.0));
        // Apply: greyed until a change, keep prompt only for a display mode change, N = 20
        let mut a = ApplyState::default();
        assert!(!a.enabled());
        a.changed(false);
        assert!(a.enabled() && a.apply().is_none() && !a.enabled());
        a.changed(true);
        assert_eq!(a.apply().map(|p| p.seconds()), Some(20));
        // eye screen (15.5)
        assert_eq!((eye_gaze_slider_enabled(1), eye_gaze_slider_enabled(2), EYE_GAZE_RANGE, EYE_RESET_WRITES[1]), (false, true, (0, 300), ("g_eye_pause_gaze", "3000")));
    }
}
