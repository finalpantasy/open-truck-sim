//! `ots menu`: the stock game's front end before the world, drawn from the player's own install.
//!
//! One window, one overlay, no world. A page (main menu, career selection, new career, ...) is a
//! stock layout script ([`super::screen`]) plus the bindings in `menu_*.rs`. Leaving through
//! "Start Career" hands over to `ots play` (`main.rs`), with the choices in [`Outcome`].
//!
//! ```text
//! ots menu [--size WxH] [--hidden]                          interactive
//! ots menu --shot FILE.png [--size WxH] [--do click:ID,...]  one picture, no window (the overlay on a cleared frame)
//! ```

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};
use wts_formats::vfs::Vfs;
use wts_render::overlay::{Overlay, system_font};
use wts_render::present::Presenter;
use wts_render::{Camera, Options, Renderer};

use super::menu_main::{self, MainAction, MainMenu};
use super::msgbox::{self, MsgBox};
use std::path::PathBuf;
use wts_save::profile::Profile;

use super::menu_career::{self, Careers};
use super::menu_controls::{self, Controls};
use super::menu_intro::{self, Intro};
use super::menu_load::{self, LoadGame};
use super::menu_mods::{self, ModManager};
use super::menu_options::{self, Options as OptionsPage};
use super::menu_profile::{self, Wizard};
use super::settings_store::Settings;
use super::screen::Screen;
use super::screen::{Fit, Locale, Templates};
use super::Assets;
use crate::{Common, take};

/// Line pitch of the offline notice text, design units (A 2.4).
const NOTICE_PITCH: f32 = 17.753;
/// A 2.4: the wrap width of the fit-to-text rule.
const NOTICE_WRAP: f32 = 250.0;

/// The USA profile default is miles (g_mph 1), even though the generic cvar default is 0.
/// options-complete 5 and new-game-options-complete NGO-F1.
fn profile_g_mph(profile: &Profile) -> Option<String> {
    profile.cvar("g_mph").or_else(|| (profile.map == "usa").then(|| "1".to_string()))
}

/// Lines of `text` word-wrapped at `room` units (`width` measures a string); an empty text has none.
fn wrap_lines(text: &str, room: f32, width: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(l) if width(&format!("{l} {word}")) <= room => {
                l.push(' ');
                l.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

/// A 2.4 fit-to-text height: H(message) + 14, plus H(rest) + 10 when the rest is not empty (H from `Font::block_height`).
fn notice_height(msg_h: f32, rest_h: Option<f32>) -> f32 {
    msg_h + 14.0 + rest_h.map_or(0.0, |h| h + 10.0)
}

/// Line count of `wrap_lines`.
#[cfg(test)]
fn wrap_count(text: &str, room: f32, width: impl Fn(&str) -> f32) -> usize {
    wrap_lines(text, room, width).len()
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    /// A 2.4: 3 message lines + 1 dismiss line is 90.716 units (quad bottoms from normal.font: p 16.835, M and C 14.375 at scale 0.83).
    #[test]
    fn notice_height_formula_and_3_plus_1_case() {
        let f = crate::ui::Font::for_test(21.389023, 0.83, &[('p', 16.835 / 0.83), ('M', 14.375 / 0.83), ('C', 14.375 / 0.83)]);
        let msg: Vec<String> = ["Current profile is not connected to", "World of Trucks or the game is running", "in offline mode. Edit profile to connect."].map(String::from).to_vec();
        let rest = vec!["Click to Dismiss".to_string()];
        let (mh, rh) = (f.block_height(&msg), f.block_height(&rest));
        assert!((mh - 52.341).abs() < 0.01, "{mh}");
        assert!((rh - 14.375).abs() < 0.01, "{rh}");
        let h = notice_height(mh, Some(rh));
        assert!((h - 90.716).abs() < 0.01, "{h}");
        assert_eq!(notice_height(20.0, None), 34.0);
        assert_eq!(wrap_count("aa bb cc dd", 5.0, |s| s.len() as f32), 2);
        assert_eq!(wrap_count("", 5.0, |s| s.len() as f32), 0);
    }

    #[test]
    fn fresh_usa_profile_keeps_the_stock_miles_default() {
        let root = std::env::temp_dir().join(format!("ots-units-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let p = Profile::create(
            &root,
            &wts_save::profile::NewProfile { name: "USA Units".into(), face: 1, male: true, map_path: "/map/usa.mbd".into() },
            1_700_000_000,
        ).unwrap();
        assert_eq!(profile_g_mph(&p).as_deref(), Some("1"));
        let _ = std::fs::remove_dir_all(root);
    }
}

/// How the front end ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Into the world (`ots play`), from this profile folder and save slot when there is one.
    Drive(Option<(PathBuf, String)>, Vec<String>),
    Quit,
}

/// What the mouse and keyboard did since the last frame.
#[derive(Default)]
struct Input {
    cursor: [f32; 2],
    down: bool,
    clicked: bool,
    keys: Vec<KeyCode>,
    text: String,
    /// Wheel rows since the last frame (positive: down).
    wheel: i32,
    quit: bool,
    resized: bool,
    /// The right button is down.
    right: bool,
    /// The cursor at the last frame, for the map drag.
    last: [f32; 2],
    /// F12: save a picture of the frame (`OTS_SHOT_DIR`, else the current folder).
    shot: bool,
}

impl Input {
    /// Between two `--do` steps: nothing a step set (keys, a click, typed text, wheel rows) carries into the next one.
    /// The cursor stays: the next step moves it.
    fn end_step(&mut self) {
        self.keys.clear();
        self.clicked = false;
        self.text.clear();
        self.wheel = 0;
    }
}

/// What the returning-player box (A 2.3) goes on to after Yes or No.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Resume {
    Drive,
    Load,
}

/// Which screen is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Main,
    Wizard,
    Input,
    /// The intro boxes (shown here by `--do intro` until the world draws them).
    Intro,
    Careers,
    Load,
    Options,
    Mods,
}

pub struct FrontEnd {
    assets: Assets,
    vfs: Arc<Vfs>,
    locale: Locale,
    templates: Templates,
    main: MainMenu,
    /// The still pictures behind the menus (new-game spec 1.5).
    background: super::menu_background::Background,
    /// The new-career steps.
    wizard: Wizard,
    controls: Controls,
    intro: Intro,
    careers: Option<Careers>,
    /// The returning-player box (A 2.3) over the title screen, and what Yes / No go on to.
    returning: Option<(MsgBox, Resume)>,
    load: Option<LoadGame>,
    options: Option<OptionsPage>,
    mods: Option<ModManager>,
    /// The mod manager's welcome dialog shows the first time only.
    mods_help_seen: bool,
    /// The mod manager was opened from the New Career form (R18): closing it returns there.
    mods_from_form: bool,
    settings: Settings,
    settings_path: PathBuf,
    page: Page,
    /// What the finished wizard chose.
    pub career: Option<menu_profile::NewCareer>,
    /// Profiles folder (`--profiles DIR`) and the profile Continue Career and Load Game use.
    profiles: Option<PathBuf>,
    current: Option<Profile>,
    selected: Option<i32>,
    pressed: Option<i32>,
    /// A notice for a button whose screen is not built (shown on stderr and in the log line).
    pub outcome: Option<Outcome>,
    card_dirty: bool,
    /// A 2.4b "CAREER DETAILS" lines of the current profile (label, value), rebuilt with the card.
    tip: Vec<(String, String)>,
    /// B R17: a created profile of a non-first career opens Career Selection (needs the overlay, so the frame does it).
    open_careers_next: bool,
    /// Profile names whose offline notice (1032) was dismissed this session (A 2.3); never saved.
    dismissed: std::collections::HashSet<String>,
    /// The name Select or Edit remembered for Career Selection (A 3.3 step 4); cleared by New and on closing.
    remembered: Option<String>,
    pub log: Vec<String>,
}

impl FrontEnd {
    pub fn new(vfs: &Arc<Vfs>, game: PathBuf, o: &mut Overlay, r: &mut Renderer, profiles: Option<PathBuf>, settings_path: PathBuf) -> Result<FrontEnd> {
        let mut assets = Assets::new(vfs)?;
        super::screen::fix_text_templates(vfs, &mut assets);
        let locale = Locale::load(vfs);
        let templates = Templates::load(vfs);
        // A 2.2: the newest `save_time` (strictly greater wins, ties keep the earlier entry in list order).
        let current = profiles.as_deref().and_then(|p| { let mut l = Profile::list(p); super::profile_rules::list_order(&mut l); super::profile_rules::startup_pick(&l, None).map(|i| l.swap_remove(i)) });
        let main = MainMenu::new(vfs, &mut assets, &locale, &templates, o, r, current.is_none())?;
        let wizard = Wizard::new(vfs, game, &mut assets, o, r, profiles.clone())?;
        let controls = Controls::new(vfs, &mut assets, o, r)?;
        let intro = Intro::new(vfs, &mut assets, o, r)?;
        let mut settings = Settings::load(&settings_path);
        if let Some(profile) = &current {
            settings.load_profile_units(profile_g_mph(profile).as_deref());
        }
        let mut fe = FrontEnd { background: super::menu_background::Background::new(vfs), assets, vfs: vfs.clone(), locale, templates, main, wizard, controls, intro, card_dirty: false, tip: Vec::new(), open_careers_next: false, dismissed: Default::default(), remembered: None, careers: None, returning: None, load: None, options: None, mods: None, mods_help_seen: false, mods_from_form: false, settings, settings_path, page: Page::Main, career: None, profiles, current, selected: None, pressed: None, outcome: None, log: Vec::new() };
        fe.backup();
        if let Some(p) = &fe.current { fe.log.push(format!("New profile selected: '{}'", p.name)); }
        fe.mods_label();
        fe.continue_label();
        fe.profile_card(o, r);
        Ok(fe)
    }

    /// The profile card of the title screen (id 1088): picture, name, level and XP bar of the chosen profile
    /// (the card's `%0`..`%9`, `button.sii` btn.widget.profile.launcher). No profile: no card.
    fn profile_card(&mut self, o: &mut Overlay, r: &mut Renderer) {
        use super::profile_rules as rules;
        // A 2.4 fields 7-9: enabled FAB003, disabled 787878 (measured).
        let (off, on) = (super::profile_rules::ICON_DISABLED, super::profile_rules::ICON_ENABLED);
        let v = match &self.current {
            // Without a profile it still shows: empty avatar, "Profile is not selected" in red, no level, bar 0.
            None => format!("/material/ui/driver/empty|@@no_profile@@|@@clr_red@@||0|0|{off}|{off}|{}|", rules::ICON_ABSENT),
            Some(p) => {
                let defs = wts_economy::EconomyDefs::load(&self.vfs);
                let (level, prog) = if defs.level_xp.is_empty() { (0, 0.0) } else { rules::level_progress(&defs.level_xp, p.experience) };
                let word = self.locale.get("profile_level").unwrap_or("Level");
                let c = |b: bool| if b { on } else { off };
                format!("{}|{}|@@clr_sel@@|{word} {level}|{}|{}|{}|{}|{}|", rules::avatar(&p.face), p.name, rules::BAR_WIDTH, rules::bar_fill(prog), c(!p.online_user_name.is_empty()), c(false), if p.active_mods != 0 { on } else { rules::ICON_ABSENT })
            }
        };
        self.tip = self.current.as_ref().map(|p| rules::tooltip_lines(p, !self.settings.metric, &|k| self.locale.expand(&format!("@@{k}@@")), &|s| p.user_data(s))).unwrap_or_default();
        self.main.screen.show(1088, true);
        self.main.screen.set_card(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, 1088, "btn.widget.profile.launcher", &v);
        // Notice 1032 (A 2.4): the text in a 250-unit word-wrapped box (margins 60 and 15 in 325), an 18-unit line pitch; `%1` is the dismiss hint.
        let notice = "@@online_content_connect_offline_profile@@|@@online_content_connect_offline_profile_dismiss_hint@@";
        self.main.screen.set_card_pitch(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, 1032, "btn.reminder.widget.launcher", notice, NOTICE_PITCH);
        self.fit_notice(notice, o, r);
        self.notice();
        self.academy_label(o, r);
    }

    /// A 2.4b: the CAREER DETAILS box under widget 1088 while the pointer is on it (title and one "label  value" row per line).
    /// The template `profile.tooltip` is not read, so the box layout is ours (right edge of the widget column, 10 units below it).
    fn draw_profile_tooltip(&mut self, o: &mut Overlay, r: &mut Renderer, fit: Fit) {
        let Some(font) = self.assets.load_font(&self.vfs, o, r, "/font/normal.font") else { return };
        let f = self.assets.font(font);
        let px = f.scale * fit.u;
        let line = f.vert_span * px;
        let title = self.locale.expand("@@launchpad_tt_profile_details@@");
        let rows: Vec<String> = self.tip.iter().map(|(a, b)| format!("{a}  {b}")).collect();
        let w = rows.iter().chain(std::iter::once(&title)).map(|s| f.width(px, s)).fold(0.0, f32::max) + 24.0 * fit.u;
        let h = line * (rows.len() + 1) as f32 + 20.0 * fit.u;
        let Some(i) = self.main.screen.item_mut(1088) else { return };
        let (right, bottom) = (i.coords[1], i.coords[3]);
        let [x, y, _, _] = fit.rect([right, right, bottom - 10.0, bottom - 10.0]);
        let (bx, by) = (x - w, y);
        o.rect(bx, by, w, h, [24, 24, 26, 240]);
        f.draw(o, bx + 12.0 * fit.u, by + 10.0 * fit.u, px, [255, 168, 0, 255], &title);
        for (k, t) in rows.iter().enumerate() {
            f.draw(o, bx + 12.0 * fit.u, by + 10.0 * fit.u + line * (k + 1) as f32, px, [236, 236, 236, 255], t);
        }
    }

    /// A 2.7: the profiles backup, run each time the title or Career Selection opens (the home is the profiles folder's parent).
    fn backup(&mut self) {
        let Some(home) = self.profiles.as_deref().and_then(|p| p.parent()) else { return };
        match wts_save::profile::backup_profiles(home, env!("CARGO_PKG_VERSION")) {
            Ok(lines) => self.log.extend(lines),
            Err(e) => self.log.push(format!("profiles backup: {e}")),
        }
    }

    /// A 2.4 fit-to-text: 1032 is resized to its text just before stacking (top edge kept, height from `notice_height`).
    fn fit_notice(&mut self, text: &str, o: &mut Overlay, r: &mut Renderer) {
        let Some(font) = self.assets.load_font(&self.vfs, o, r, "/font/normal.font") else { return };
        let f = self.assets.font(font);
        let expanded = self.locale.expand(text);
        let (msg, rest) = expanded.split_once('|').unwrap_or((&expanded, ""));
        let block = |t: &str| {
            let l = wrap_lines(t, NOTICE_WRAP, |s| f.width(f.scale, s));
            (l.len(), f.block_height(&l))
        };
        let (_, mh) = block(msg);
        let (rn, rh) = block(rest);
        let h = notice_height(mh, (rn > 0).then_some(rh));
        if let Some(i) = self.main.screen.item_mut(1032) {
            i.coords[3] = i.coords[2] - h;
        }
    }

    /// Offline notice 1032 (A 2.4): shown with a current profile that has no `online_user_name` and is not dismissed;
    /// then 1088, 1032, 1030 are stacked top-down with a gap of 10 (A 2.1 step 3.3).
    fn notice(&mut self) {
        let show = self.current.as_ref().is_some_and(|p| p.online_user_name.is_empty() && !self.dismissed.contains(&p.name));
        self.main.screen.show(1032, show);
        let invalid = self.current.as_ref().is_some_and(super::profile_rules::invalid);
        self.main.stack_widgets(invalid);
    }

    /// A 2.3: the Driving Academy dot (button 1040) shows while the academy book count differs from `g_academy_book_count`.
    fn academy_label(&mut self, o: &mut Overlay, r: &mut Renderer) {
        let units = self.vfs.read("/def/academy_book_meta_data.sii").map_or(0, |b| super::profile_rules::academy_book_units(&String::from_utf8_lossy(&b)));
        let cvar = self.current.as_ref().and_then(|p| p.cvar("g_academy_book_count")).and_then(|v| v.trim().parse::<f64>().ok()).map(|v| v as i64);
        let dot = super::profile_rules::academy_dot(units, cvar);
        let text = if dot { super::profile_rules::ACADEMY_DOT_LABEL } else { "@@driving_academy@@" };
        self.main.screen.set_inline(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, 1040, "btn.main.menu.item.launcher", text);
    }

    /// "Start Career" until the chosen profile has a save, then "Continue Career".
    fn continue_label(&mut self) {
        // A 2.4: "Start Career" only while `user_data[4]` is empty and `save_time` equals `creation_time`.
        let start = self.current.as_ref().is_none_or(super::profile_rules::is_start);
        let (key, fallback) = if start { ("start_game", "Start Career") } else { ("continue_game", "Continue Career") };
        self.main.screen.set_label(menu_main::CONTINUE, self.locale.get(key).unwrap_or(fallback));
    }

    /// The home's `mod/` folder, next to the profiles folder.
    fn mod_dir(&self) -> Option<PathBuf> {
        self.profiles.as_deref().and_then(|p| p.parent()).map(|h| h.join("mod"))
    }

    /// "Mods (N active)" on the main menu; plain "Mods" when the folder holds none.
    fn mods_label(&mut self) {
        let have = self.mod_dir().map_or(0, |d| wts_formats::modpack::scan(&d).len());
        let mut label = self.locale.get("mods").unwrap_or("Mods").to_string();
        if have > 0 {
            let active = self.current.as_ref().and_then(|p| p.active_mods().ok()).map_or(0, |m| m.len());
            let count = self.locale.get("mod_manager_active_count").unwrap_or("$ACTIVE_MODS_COUNT$ active").replace("$ACTIVE_MODS_COUNT$", &active.to_string());
            label = format!("{label} ({count})");
        }
        self.main.screen.set_label(menu_main::MODS, &label);
    }

    fn open_mods(&mut self, o: &mut Overlay, r: &mut Renderer) {
        let active = self.current.as_ref().and_then(|p| p.active_mods().ok()).unwrap_or_default();
        let name = self.current.as_ref().map(|p| p.name.clone()).unwrap_or_default();
        let dir = self.mod_dir();
        let first = !std::mem::replace(&mut self.mods_help_seen, true);
        match ModManager::new(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, dir.as_deref(), &active, &name, first) {
            Ok(m) => {
                self.mods = Some(m);
                self.go(Page::Mods);
            }
            Err(e) => {
                self.mods_from_form = false;
                self.log.push(format!("mod manager: {e:#}"));
            }
        }
    }

    fn mods_event(&mut self, ev: menu_mods::Event) {
        if std::mem::take(&mut self.mods_from_form) {
            // The form's profile is not written yet: nothing to save the list to (gap: R18 keeps the form state; the list is not carried over).
            if !matches!(ev, menu_mods::Event::None) {
                self.go(Page::Wizard);
            } else {
                self.mods_from_form = true;
            }
            return;
        }
        match ev {
            menu_mods::Event::Close => self.go(Page::Main),
            menu_mods::Event::Confirm(list) => {
                if let Some(p) = &self.current
                    && let Err(e) = p.set_active_mods(&list)
                {
                    self.log.push(format!("active mods not saved: {e}"));
                }
                self.mods_label();
                self.go(Page::Main);
            }
            menu_mods::Event::None => {}
        }
    }

    /// The button under a design point on the page that is up.
    fn hit(&self, at: [f32; 2]) -> Option<i32> {
        match (&self.page, &self.mods) {
            (Page::Mods, Some(m)) => m.hit(at),
            _ => self.current().hit(at),
        }
    }

    fn current(&self) -> &Screen {
        match self.page {
            Page::Main => self.returning.as_ref().map_or(&self.main.screen, |(b, _)| &b.screen),
            Page::Wizard => self.wizard.screen(),
            Page::Input => self.controls.screen(),
            Page::Intro => self.intro.screen(),
            Page::Careers => self.careers.as_ref().expect("careers page is built").screen(),
            Page::Load => &self.load.as_ref().expect("load page is built").screen,
            Page::Options => self.options.as_ref().expect("options page is built").screen(),
            Page::Mods => &self.mods.as_ref().expect("mods page is built").screen,
        }
    }

    fn go(&mut self, page: Page) {
        self.page = page;
        self.selected = None;
    }

    /// The flags a loaded career plays with.
    fn career_args(&self) -> Vec<String> {
        let mut a = self.settings.play_args();
        a.push("--econ".to_string());
        a
    }

    /// Buttons 1002 and 1003 (A 2.3): the returning-player test first; a box when the last play was over 60 days ago,
    /// else on at once.
    fn start(&mut self, then: Resume, o: &mut Overlay, r: &mut Renderer) {
        let ask = self.current.as_ref().is_some_and(|p| super::profile_rules::returning_player(p, super::profile_rules::now_us()));
        if ask && self.returning.is_none() {
            let title = self.locale.expand("@@returning_player_prompt_title@@");
            let text = self.locale.expand("@@returning_player_prompt_text@@");
            match MsgBox::new(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, &title, &text) {
                Ok(b) => self.returning = Some((b, then)),
                Err(e) => {
                    self.log.push(format!("returning player box: {e:#}"));
                    self.resume(then, o, r);
                }
            }
        } else if !ask {
            self.resume(then, o, r);
        }
    }

    /// A 2.3: buttons 1002 and 1003 share the continue path, which writes `g_last_played_hours` = floor(now / 3600) at once.
    fn touch_last_played(&mut self) {
        let Some(p) = self.current.clone() else { return };
        let hours = super::profile_rules::hours_now(super::profile_rules::now_us());
        if let Err(e) = p.set_cvar("g_last_played_hours", &hours.to_string()) {
            self.log.push(format!("g_last_played_hours not saved: {e}"));
        }
    }

    fn resume(&mut self, then: Resume, o: &mut Overlay, r: &mut Renderer) {
        match then {
            Resume::Drive => self.drive(),
            Resume::Load => {
                self.touch_last_played();
                self.open_load(o, r);
            }
        }
    }

    /// The returning-player box buttons: Yes resets the hint progress, then on; No goes on; X closes it and stays (A 2.3).
    fn returning_take(&mut self, id: i32, o: &mut Overlay, r: &mut Renderer) {
        let Some((_, then)) = self.returning.as_ref().map(|(b, t)| (b, *t)) else { return };
        match id {
            msgbox::YES | msgbox::NO => {
                self.returning = None;
                if id == msgbox::YES {
                    self.log.push("[THINT] Reset progress of all hints".into());
                }
                self.resume(then, o, r);
            }
            msgbox::CLOSE => self.returning = None,
            _ => {}
        }
    }

    /// Continue Career: the current profile's newest save, or the new-career steps when there is none.
    fn drive(&mut self) {
        let Some(p) = self.current.clone() else {
            self.new_career(false);
            return;
        };
        self.touch_last_played();
        match p.saves().first() {
            // B R18 / R22: the Input Wizard opens whenever the profile is not configured, before every start.
            _ if !p.input_configured() => {
                self.controls.begin();
                self.go(Page::Input);
            }
            Some(s) => {
                let mut args = self.career_args();
                // A career with an HQ continues through the career flow (results, desktop, next job), as the new career does (firstjob-complete E R31).
                if let Some(f) = crate::save::profile_facts(&p.dir, &s.slot).filter(|f| !f.hq_city.is_empty()) {
                    args.extend(["--career".to_string(), f.hq_city, "--rules".to_string(), "--career-profile".to_string(), p.dir.display().to_string()]);
                }
                self.outcome = Some(Outcome::Drive(Some((p.dir.clone(), s.slot.clone())), args));
            }
            None if false => {
                // The first career start: the Input Wizard comes before the loading steps.
                self.controls.begin();
                self.go(Page::Input);
            }
            None => {
                self.wizard.begin_start(&p);
                self.go(Page::Wizard);
            }
        }
    }

    /// `from_careers`: Career Selection button 101 (return screen `screen.profiles`); the others have no return screen (R20).
    fn new_career(&mut self, from_careers: bool) {
        let first = self.profiles.as_deref().map(Profile::list).unwrap_or_default().is_empty();
        self.wizard.begin_new(first, from_careers);
        self.go(Page::Wizard);
    }

    fn open_careers(&mut self, o: &mut Overlay, r: &mut Renderer) {
        self.backup();
        let list = self.profiles.as_deref().map(Profile::list).unwrap_or_default();
        let defs = wts_economy::EconomyDefs::load(&self.vfs);
        let names = self.vfs.read("/def/economy_data_xp.sii").map(|b| super::profile_rules::parse_level_names(&String::from_utf8_lossy(&b))).unwrap_or_default();
        let facts = menu_career::Facts { level_xp: defs.level_xp.clone(), level_names: names, mph: !self.settings.metric };
        let current = self.current.as_ref().map(|p| p.dir.clone());
        match Careers::new(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, list, current, self.remembered.as_deref(), facts) {
            Ok(c) => {
                self.careers = Some(c);
                self.go(Page::Careers);
            }
            Err(e) => self.log.push(format!("career selection: {e:#}")),
        }
    }

    fn open_options(&mut self, o: &mut Overlay, r: &mut Renderer) {
        let mut settings = self.settings.clone();
        let profile_units = self.current.as_ref().and_then(profile_g_mph);
        if self.current.is_some() {
            settings.load_profile_units(profile_units.as_deref());
        }
        match OptionsPage::new(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, settings) {
            Ok(op) => {
                self.options = Some(op);
                self.go(Page::Options);
            }
            Err(e) => self.log.push(format!("options: {e:#}")),
        }
    }

    /// Profile units are stored in that profile's `config.cfg` and read before the HUD starts (options-complete 5).
    fn save_profile_units(&mut self, profile: Option<&Profile>) {
        let cvars = self.settings.to_cvars();
        let value = cvars.get("g_mph").unwrap_or("0").to_owned();
        let result = profile.and_then(|p| {
            let default = wts_save::options::find("g_mph").map_or("0", |c| c.2);
            (p.cvar("g_mph").as_deref().unwrap_or(default) != value).then(|| p.set_cvar("g_mph", &value))
        });
        if let Some(Err(e)) = result {
            self.log.push(format!("profile units not saved: {e}"));
        }
    }

    fn open_load(&mut self, o: &mut Overlay, r: &mut Renderer) {
        let Some(p) = &self.current else {
            self.log.push("load game: no profile (pass --profiles DIR)".into());
            return;
        };
        match LoadGame::new(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, p.saves()) {
            Ok(l) => {
                self.load = Some(l);
                self.go(Page::Load);
            }
            Err(e) => self.log.push(format!("load game: {e:#}")),
        }
    }

    fn take(&mut self, id: i32, o: &mut Overlay, r: &mut Renderer) {
        if self.page == Page::Main && self.returning.is_some() {
            self.returning_take(id, o, r);
            self.selected = None;
            return;
        }
        match self.page {
            Page::Wizard => match self.wizard.act(id) {
                menu_profile::Event::Mods => {
                    self.mods_from_form = true;
                    self.open_mods(o, r);
                }
                ev => self.wizard_event(ev),
            },
            Page::Intro => {
                if self.intro.act(id) == menu_intro::Event::Done {
                    self.go(Page::Main);
                }
            }
            Page::Input => match self.controls.act(id) {
                menu_controls::Event::None => {}
                menu_controls::Event::Cancel => self.go(Page::Main),
                menu_controls::Event::Finish { mode, gearbox } => {
                    self.settings.input_mode = mode;
                    self.settings.gearbox = gearbox;
                    if let Err(e) = self.settings.save(&self.settings_path) {
                        self.log.push(format!("settings not saved: {e}"));
                    }
                    if let Err(e) = save_input(self.current.as_ref().or(self.wizard.created.as_ref()), gearbox, self.controls.layout()) {
                        self.log.push(format!("input flag not saved: {e}"));
                    }
                    self.drive();
                }
            },
            Page::Careers => {
                let ev = self.careers.as_mut().map(|c| c.act(id)).unwrap_or(menu_career::Event::None);
                self.career_event(ev);
            }
            Page::Load => {
                let ev = self.load.as_mut().map(|l| l.act(id)).unwrap_or(menu_load::Event::None);
                self.load_event(ev);
            }
            Page::Options => {
                let ev = self.options.as_mut().map(|op| op.act(id, &self.locale)).unwrap_or(menu_options::Event::None);
                match ev {
                    menu_options::Event::Close(apply) => {
                        if apply && let Some(op) = &self.options {
                            self.settings = op.settings.clone();
                            if let Err(e) = self.settings.save(&self.settings_path) {
                                self.log.push(format!("settings not saved: {e}"));
                            }
                            let current = self.current.clone();
                            self.save_profile_units(current.as_ref());
                        }
                        self.go(Page::Main);
                    }
                    menu_options::Event::None => {}
                }
            }
            Page::Mods => {
                let ev = self.mods.as_mut().map(|m| m.act(id)).unwrap_or(menu_mods::Event::None);
                self.mods_event(ev);
            }
            Page::Main => match MainMenu::act(id) {
                Some(MainAction::Mods) => self.open_mods(o, r),
                Some(MainAction::Drive) => self.start(Resume::Drive, o, r),
                Some(MainAction::Quit) => self.outcome = Some(Outcome::Quit),
                Some(MainAction::Careers) => self.open_careers(o, r),
                Some(MainAction::Load) => self.start(Resume::Load, o, r),
                Some(MainAction::Options) => self.open_options(o, r),
                Some(MainAction::Dismiss) => {
                    // A 2.3 button 1032: hide it for this profile name, kept for the session only.
                    if let Some(p) = &self.current {
                        self.dismissed.insert(p.name.clone());
                    }
                    self.notice();
                }
                Some(MainAction::Unbuilt(name)) => self.log.push(format!("{name}: not built yet")),
                None => {}
            },
        }
        self.selected = None;
    }

    fn career_event(&mut self, ev: menu_career::Event) {
        match ev {
            menu_career::Event::Back => {
                // A 3.8: closing clears the remembered name.
                self.remembered = None;
                self.go(Page::Main);
            }
            menu_career::Event::Create => {
                self.remembered = None;
                self.new_career(true);
            }
            menu_career::Event::Select(i) => {
                self.current = self.careers.as_ref().and_then(|c| c.profiles.get(i).cloned());
                if let Some(profile) = &self.current {
                    self.settings.load_profile_units(profile_g_mph(profile).as_deref());
                }
                self.remembered = None;
                self.continue_label();
                self.card_dirty = true;
                self.go(Page::Main);
            }
            menu_career::Event::Edit(i) => {
                // A 3.6: remember the name; the edit screen is outside this lane.
                self.remembered = self.careers.as_ref().and_then(|c| c.profiles.get(i)).map(|p| p.name.clone());
                self.log.push("Edit Career: not built yet".into());
            }
            menu_career::Event::Delete(i) => self.delete_profile(i),
            menu_career::Event::None => {}
        }
    }

    /// A 3.7: remove the confirmed profile's folder (the name's bytes as hex under the profiles root), then its card.
    fn delete_profile(&mut self, i: usize) {
        let Some(root) = self.profiles.clone() else { return };
        let Some(p) = self.careers.as_ref().and_then(|c| c.profiles.get(i)).cloned() else { return };
        self.log.push(format!("Sending request to delete profile: '{}'", p.name));
        if let Err(e) = super::profile_rules::delete_profile_dir(&root, &p.name) {
            self.log.push(format!("Error removing profile {}: {e}", wts_save::profile::folder_name(&p.name)));
            return;
        }
        self.log.push("Profile  deleted successfully".into());
        let empty = self.careers.as_mut().is_some_and(|c| c.remove(i));
        if self.current.as_ref().is_some_and(|c| c.dir == p.dir) {
            let mut l = Profile::list(&root);
            super::profile_rules::list_order(&mut l);
            self.current = super::profile_rules::startup_pick(&l, None).map(|k| l.swap_remove(k));
            if let Some(profile) = &self.current {
                self.settings.load_profile_units(profile_g_mph(profile).as_deref());
            }
            self.continue_label();
            self.card_dirty = true;
        }
        if empty {
            // No profile left: New Career in its first form.
            self.remembered = None;
            self.new_career(false);
        }
    }

    fn load_event(&mut self, ev: menu_load::Event) {
        match ev {
            menu_load::Event::Back => self.go(Page::Main),
            menu_load::Event::Load(slot) => {
                if let Some(p) = &self.current {
                    self.outcome = Some(Outcome::Drive(Some((p.dir.clone(), slot)), self.career_args()));
                }
            }
            menu_load::Event::None => {}
        }
    }

    fn wizard_event(&mut self, ev: menu_profile::Event) {
        match ev {
            menu_profile::Event::Cancel => self.go(Page::Main),
            menu_profile::Event::BackCareers => {
                self.go(Page::Main);
                self.open_careers_next = true;
            }
            menu_profile::Event::Quit => self.outcome = Some(Outcome::Quit),
            menu_profile::Event::Done => self.finish(),
            menu_profile::Event::Created => {
                if let Some(p) = self.wizard.created.clone() {
                    self.current = Some(p);
                    if let Some(profile) = &self.current {
                        self.settings.load_profile_units(profile_g_mph(profile).as_deref());
                    }
                    self.continue_label();
                    self.card_dirty = true;
                    self.mods_label();
                }
                self.go(Page::Main);
                // B R17: Connect Later goes to the title on the first run, to Career Selection otherwise.
                self.open_careers_next = !self.wizard.is_first();

            }
            menu_profile::Event::Mods | menu_profile::Event::None => {}
        }
    }

    fn finish(&mut self) {
        let career = self.wizard.choices.clone();
        self.log.push(format!("new career: {career:?}"));
        // first-job.md 2.1-2.2: the career starts on its first job, picked from the HQ city's offers of a
        // market seeded from the clock (stock's generator is wall-clock seeded, job-offers.md 1), at game
        // minute 600 (10:00, the career start, 2.3).
        let mut args = self.settings.play_args();
        // The profile has no save yet, so play writes the career's first one (save.rs).
        if let Some(p) = &self.wizard.created {
            args.extend(["--profile".to_string(), p.dir.display().to_string(), "--econ".to_string()]);
        }
        // career hook (career_hook.rs, first-job.md 9.8): the desktop preset of the picked truck when the install has one.
        if let Some((truck, preset)) = crate::career_hook::desktop_truck(&self.vfs, &career.truck) {
            args.extend(["--truck".to_string(), truck, "--truck-preset".to_string(), preset]);
        } else if !career.truck.is_empty() {
            args.extend(["--truck".to_string(), career.truck.replacen('_', ".", 1)]);
        }
        if !career.hq_city.is_empty() {
            let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() & 0xffff_ffff);
            args.push("--intro".to_string()); // intro_hook.rs: the intro boxes once the world is up
            args.extend(["--first-job".to_string(), "--city".to_string(), career.hq_city.clone(), "--seed".to_string(), seed.to_string(), "--time".to_string(), "10:00".to_string()]);
            // career hook (career_hook.rs, first-job.md 9.7): the screens after the first delivery.
            args.extend(["--career".to_string(), career.hq_city.clone(), "--rules".to_string()]); // --rules: the fuel burnt and the game time scale (rules.md 1.3) for the clock and the results
            if let Some(p) = self.wizard.created.as_ref().or(self.current.as_ref()) {
                args.extend(["--career-profile".to_string(), p.dir.display().to_string()]);
            }
        }
        self.career = Some(career);
        self.outcome = Some(Outcome::Drive(None, args));
    }

    /// Mouse and keys for one frame, then the frame's quads.
    fn frame(&mut self, o: &mut Overlay, r: &mut Renderer, window: (f32, f32), input: &mut Input) {
        if std::mem::take(&mut self.card_dirty) { self.profile_card(o, r); }
        if std::mem::take(&mut self.open_careers_next) { self.open_careers(o, r); }
        self.wizard.apply(&mut self.assets, o, r);
        if let Some(c) = self.careers.as_mut() {
            c.apply(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r);
        }
        let fit = Fit::new(window);
        let at = fit.design(input.cursor);
        let hover = self.hit(at);
        if hover.is_some() {
            self.selected = hover;
        }
        let order = self.current().focus_order();
        if self.page == Page::Wizard && !input.text.is_empty() {
            let t = std::mem::take(&mut input.text);
            self.wizard.type_text(&t);
        }
        if self.page == Page::Wizard {
            let drag = if input.right { [(input.cursor[0] - input.last[0]) / fit.u, (input.cursor[1] - input.last[1]) / fit.u] } else { [0.0, 0.0] };
            self.wizard.tick(at, drag);
        }
        input.last = input.cursor;
        if self.page == Page::Wizard {
            self.wizard.wheel(std::mem::take(&mut input.wheel));
            if input.clicked && self.wizard.click(at) {
                input.clicked = false;
            }
        }
        if self.page == Page::Careers {
            // A 3.6: the wheel over the row steps the page (down: next), with wrap.
            let w = std::mem::take(&mut input.wheel);
            if let Some(c) = self.careers.as_mut() {
                for _ in 0..w.abs() {
                    c.page_step(w.signum());
                }
            }
        }
        if self.page == Page::Mods {
            let t = std::mem::take(&mut input.text);
            if let Some(m) = self.mods.as_mut() {
                m.type_text(&t);
                m.wheel(std::mem::take(&mut input.wheel));
            }
        }
        input.text.clear();
        for k in std::mem::take(&mut input.keys) {
            let at = self.selected.and_then(|s| order.iter().position(|&i| i == s));
            let back = match self.page {
                Page::Load => 20,
                _ => 9001,
            };
            match (k, self.page) {
                (KeyCode::Escape, Page::Main) => {
                    if self.returning.is_some() {
                        self.returning_take(msgbox::CLOSE, o, r);
                    }
                }
                (KeyCode::Escape, Page::Mods) => self.mods.as_mut().map_or((), |m| m.escape()),
                (KeyCode::Backspace, Page::Mods) => self.mods.as_mut().map_or((), |m| m.backspace()),
                (KeyCode::Escape, Page::Intro) => {
                    if self.intro.escape() == menu_intro::Event::Done {
                        self.go(Page::Main);
                    }
                }
                (KeyCode::Escape, Page::Wizard) => {
                    let ev = self.wizard.escape();
                    self.wizard_event(ev);
                }
                (KeyCode::Escape, _) => self.take(back, o, r),
                (KeyCode::ArrowDown, Page::Load) => {
                    if let Some(l) = self.load.as_mut() {
                        l.step(1);
                        self.selected = l.selected_id();
                    }
                }
                (KeyCode::ArrowUp, Page::Load) => {
                    if let Some(l) = self.load.as_mut() {
                        l.step(-1);
                        self.selected = l.selected_id();
                    }
                }
                (KeyCode::ArrowDown | KeyCode::Tab, _) => self.selected = order.get(at.map_or(0, |i| (i + 1) % order.len())).copied(),
                (KeyCode::ArrowUp, _) => self.selected = order.get(at.map_or(0, |i| (i + order.len() - 1) % order.len())).copied(),
                (KeyCode::ArrowLeft, Page::Wizard) => self.wizard.arrow(-1),
                (KeyCode::ArrowRight, Page::Wizard) => self.wizard.arrow(1),
                (KeyCode::ArrowLeft, Page::Careers) => self.careers.as_mut().map_or((), |c| c.arrow(-1)),
                (KeyCode::ArrowRight, Page::Careers) => self.careers.as_mut().map_or((), |c| c.arrow(1)),
                (KeyCode::Backspace, Page::Wizard) => self.wizard.backspace(),
                (KeyCode::Enter | KeyCode::NumpadEnter, Page::Intro) => {
                    if self.intro.enter() == menu_intro::Event::Done {
                        self.go(Page::Main);
                    }
                }
                (KeyCode::Enter | KeyCode::NumpadEnter, Page::Wizard) => {
                    let ev = self.wizard.enter();
                    self.wizard_event(ev);
                    self.selected = None;
                }
                (KeyCode::Enter | KeyCode::NumpadEnter, Page::Careers) => {
                    let ev = self.careers.as_mut().map(|c| c.enter()).unwrap_or(menu_career::Event::None);
                    self.career_event(ev);
                }
                (KeyCode::Enter | KeyCode::NumpadEnter, Page::Load) => {
                    let ev = self.load.as_mut().map(|l| l.enter()).unwrap_or(menu_load::Event::None);
                    self.load_event(ev);
                }
                (KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space, _) => {
                    if let Some(s) = self.selected {
                        self.take(s, o, r);
                    }
                }
                _ => {}
            }
        }
        self.pressed = if input.down { hover } else { None };
        if std::mem::take(&mut input.clicked)
            && let Some(id) = hover
        {
            self.take(id, o, r);
        }
        o.begin(window.0, window.1);
        o.rect(0.0, 0.0, window.0, window.1, [0, 0, 0, 255]);
        if !(self.page == Page::Wizard && self.wizard.solid()) {
            self.background.draw(o, r, &self.vfs, window);
        }
        if self.page == Page::Input
            && let Some(under) = self.controls.behind()
        {
            under.draw(o, &self.assets, fit, None, None);
            o.rect(0.0, 0.0, window.0, window.1, [0, 0, 0, 170]);
        }
        if self.page == Page::Main && self.returning.is_some() {
            self.main.screen.draw(o, &self.assets, fit, None, None);
            o.rect(0.0, 0.0, window.0, window.1, [0, 0, 0, 170]);
        }
        if self.page == Page::Careers
            && let Some(under) = self.careers.as_ref().and_then(|c| c.behind())
        {
            under.draw(o, &self.assets, fit, None, None);
            o.rect(0.0, 0.0, window.0, window.1, [0, 0, 0, 170]);
        }
        if self.page == Page::Wizard
            && let Some(under) = self.wizard.behind()
        {
            under.draw(o, &self.assets, fit, None, None);
            self.wizard.draw_extra(o, fit, &self.assets);
            o.rect(0.0, 0.0, window.0, window.1, [0, 0, 0, 170]);
        }
        match (&self.page, &self.mods) {
            (Page::Mods, Some(m)) => m.draw(o, &self.assets, fit, self.selected, self.pressed),
            _ => self.current().draw(o, &self.assets, fit, self.selected, self.pressed),
        }
        if self.page == Page::Wizard && self.wizard.behind().is_none() {
            self.wizard.draw_extra(o, fit, &self.assets);
        }
        if self.page == Page::Main {
            // Our own small mark, in our own text: this is Open Truck Sim, not the stock game.
            o.text(0, fit.ox + 14.0 * fit.u, fit.oy + 872.0 * fit.u, [150, 150, 150, 255], "Open Truck Sim");
            if hover == Some(1088) && self.returning.is_none() && !self.tip.is_empty() {
                self.draw_profile_tooltip(o, r, fit);
            }
        }
    }
}

struct App {
    window: Option<Window>,
    size: (u32, u32),
    visible: bool,
    input: Input,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            let attributes = crate::logo::with_icon(Window::default_attributes().with_title("Open Truck Sim")).with_inner_size(PhysicalSize::new(self.size.0, self.size.1)).with_visible(self.visible);
            match event_loop.create_window(attributes) {
                Ok(w) => self.window = Some(w),
                Err(e) => {
                    eprintln!("ots menu: no window: {e}");
                    self.input.quit = true;
                }
            }
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.input.quit = true,
            WindowEvent::Resized(_) => self.input.resized = true,
            WindowEvent::MouseWheel { delta, .. } => {
                let rows = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                self.input.wheel -= rows.round() as i32;
            }
            WindowEvent::MouseInput { state, button: MouseButton::Right, .. } => self.input.right = state == ElementState::Pressed,
            WindowEvent::CursorMoved { position, .. } => self.input.cursor = [position.x as f32, position.y as f32],
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                self.input.down = state == ElementState::Pressed;
                if state == ElementState::Released {
                    self.input.clicked = true;
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if event.physical_key == PhysicalKey::Code(KeyCode::F12) {
                    self.input.shot = true;
                    return;
                }
                if let PhysicalKey::Code(k) = event.physical_key {
                    self.input.keys.push(k);
                }
                if let Some(t) = &event.text {
                    self.input.text.push_str(t.as_str());
                }
            }
            _ => {}
        }
    }
}

fn parse_size(s: &str) -> (u32, u32) {
    s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).unwrap_or((1920, 1080))
}

fn clear_frame(r: &mut Renderer) -> Result<()> {
    // No world: the frame is the sky-less clear colour, which the overlay's first rectangle covers.
    r.render(&Camera { position: [0.0, 0.0, 0.0], yaw: 0.0, pitch: 0.0, fov_y: 60.0, near: 0.1, roll: 0.0 })?;
    Ok(())
}

/// `ots menu`.

pub fn run(c: &Common, mut args: Vec<String>) -> Result<Outcome> {
    if let Some(i) = args.iter().position(|a| a == "--inventory") {
        let out = args.get(i + 1).cloned();
        inventory(c, out)?;
        return Ok(Outcome::Quit);
    }
    let shot = take(&mut args, "--shot");
    let size = take(&mut args, "--size").map_or((1920, 1080), |s| parse_size(&s));
    let hidden = args.iter().any(|a| a == "--hidden");
    let script = take(&mut args, "--do");
    let vfs = Arc::new(Vfs::open(&c.game).with_context(|| c.game.display().to_string())?);
    let mut r = Renderer::new(Options { width: size.0, height: size.1, supersample: 1, mesh_shaders: None, lod_pixels: 1.0 })?;
    let mut o = Overlay::new(&mut r, &system_font()?, &[16.0])?;
    let profiles = take(&mut args, "--profiles").map(PathBuf::from).or_else(default_profiles);
    if let Some(p) = &profiles {
        let _ = std::fs::create_dir_all(p);
    }
    let settings_path = take(&mut args, "--settings").map_or_else(|| profiles.as_deref().and_then(|p| p.parent()).unwrap_or(std::path::Path::new(".")).join("ots_settings.txt"), PathBuf::from);
    let mut fe = FrontEnd::new(&vfs, c.game.clone(), &mut o, &mut r, profiles, settings_path)?;
    let window = (size.0 as f32, size.1 as f32);
    if let (Some(path), Some(row)) = (&shot, take(&mut args, "--pause")) {
        // The in-game pause menu over black, row `row` highlighted (ui/menu_pause.rs): a picture without the world.
        let pause = super::menu_pause::Pause::new(&vfs, &mut o, &mut r)?;
        clear_frame(&mut r)?;
        o.begin(size.0 as f32, size.1 as f32);
        o.rect(0.0, 0.0, size.0 as f32, size.1 as f32, [40, 60, 90, 255]);
        pause.draw(&mut o, (size.0, size.1), row.parse().unwrap_or(0));
        o.draw_on_frame(&mut r)?;
        let rgba = r.read_rgba()?;
        crate::shot::write_png(std::path::Path::new(path), size.0, size.1, &rgba)?;
        println!("ots menu: wrote {path}");
        return Ok(Outcome::Quit);
    }
    if let Some(path) = shot {
        // A picture: the scripted clicks (`click:ID`, `hover:ID`), then one frame with the overlay on it.
        let mut input = Input::default();
        let fit = Fit::new(window);
        for step in script.unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
            // Nothing a step set (keys, a click, typed text) carries into the next one.
            input.end_step();
            let (verb, id) = step.split_once(':').unwrap_or((step, "0"));
            match verb {
                "type" => {
                    input.text = id.to_string();
                    fe.frame(&mut o, &mut r, window, &mut input);
                    continue;
                }
                "intro" => {
                    fe.intro.begin("Bitumen", "Sanbrix", "Barstow");
                    fe.go(Page::Intro);
                    continue;
                }
                "wait" => {
                    std::thread::sleep(Duration::from_millis(id.parse().context("--do wait:MS")?));
                    fe.frame(&mut o, &mut r, window, &mut input);
                    continue;
                }
                "px" => {
                    // `px:X/Y` puts the cursor on a pixel; `px:X/Y/click` clicks there.
                    let mut it = id.split('/');
                    let mut n = || it.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                    input.cursor = [n(), n()];
                    fe.frame(&mut o, &mut r, window, &mut input);
                    if id.ends_with("/click") {
                        input.clicked = true;
                        fe.frame(&mut o, &mut r, window, &mut input);
                    }
                    continue;
                }
                "face" => {
                    fe.wizard.pick_face(id.parse().context("--do face:N")?);
                    continue;
                }
                "key" => {
                    input.keys.push(match id {
                        "Enter" => KeyCode::Enter,
                        "Left" => KeyCode::ArrowLeft,
                        "Right" => KeyCode::ArrowRight,
                        _ => KeyCode::Escape,
                    });
                    fe.frame(&mut o, &mut r, window, &mut input);
                    continue;
                }
                _ => {}
            }
            let id: i32 = id.parse().context("--do ID")?;
            if let (Page::Mods, Some(c)) = (&fe.page, fe.mods.as_ref().and_then(|m| m.center(id))) {
                input.cursor = [fit.ox + c[0] * fit.u, fit.oy + (super::DESIGN_HEIGHT - c[1]) * fit.u];
            } else if let Some(e) = fe.current().items.iter().find(|i| i.id == id) {
                let rect = fit.rect(e.coords);
                input.cursor = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];
            } else {
                // The id is not on this page: say so instead of clicking wherever the cursor was left.
                println!("ots menu: --do {step}: no item {id} on page {:?} (wizard {:?}); step skipped", fe.page, fe.wizard.step);
                continue;
            }
            fe.frame(&mut o, &mut r, window, &mut input);
            if verb == "click" {
                input.clicked = true;
                fe.frame(&mut o, &mut r, window, &mut input);
            }
        }
        fe.frame(&mut o, &mut r, window, &mut input);
        clear_frame(&mut r)?;
        o.draw_on_frame(&mut r)?;
        let rgba = r.read_rgba()?;
        crate::shot::write_png(std::path::Path::new(&path), size.0, size.1, &rgba)?;
        for l in &fe.log {
            println!("ots menu: {l}");
        }
        println!("ots menu: wrote {path}");
        return Ok(fe.outcome.unwrap_or(Outcome::Quit));
    }
    if fe.current.is_none() && fe.profiles.is_some() {
        // Stock with no profile opens the profile creation at once (first run: Escape asks to quit).
        fe.new_career(false);
    }
    let mut event_loop = EventLoop::new().context("event loop")?;
    let mut app = App { window: None, size, visible: !hidden, input: Input::default() };
    for _ in 0..200 {
        if app.window.is_some() || app.input.quit {
            break;
        }
        let _ = event_loop.pump_app_events(Some(Duration::from_millis(5)), &mut app);
    }
    let window_ref = app.window.as_ref().context("the window did not open")?;
    let handle = window_ref.window_handle().map_err(|e| anyhow::anyhow!("window handle: {e}"))?;
    let RawWindowHandle::Win32(h) = handle.as_raw() else { anyhow::bail!("not a Win32 window") };
    let (hwnd, hinstance) = (h.hwnd.get(), h.hinstance.map_or(0, |i| i.get()));
    let mut presenter = Presenter::new(&r, hwnd, hinstance, size.0, size.1, true)?;
    let started = Instant::now();
    let outcome = loop {
        if matches!(event_loop.pump_app_events(Some(Duration::ZERO), &mut app), PumpStatus::Exit(_)) || app.input.quit {
            break Outcome::Quit;
        }
        let extent = presenter.extent();
        let window = (extent.0.max(1) as f32, extent.1.max(1) as f32);
        fe.frame(&mut o, &mut r, window, &mut app.input);
        for l in fe.log.drain(..) {
            println!("ots menu: {l}");
        }
        if let Some(out) = fe.outcome.take() {
            break out;
        }
        if std::mem::take(&mut app.input.shot) {
            clear_frame(&mut r)?;
            o.draw_on_frame(&mut r)?;
            let rgba = r.read_rgba()?;
            let dir = std::env::var_os("OTS_SHOT_DIR").map_or_else(|| PathBuf::from("."), PathBuf::from);
            let _ = std::fs::create_dir_all(&dir);
            let name = format!("menu-{}.png", started.elapsed().as_millis());
            crate::shot::write_png(&dir.join(&name), size.0, size.1, &rgba)?;
            println!("ots menu: wrote {name}");
        }
        clear_frame(&mut r)?;
        if app.input.resized || !presenter.present_with(&r, Some(&mut o))? {
            app.input.resized = false;
            let s = app.window.as_ref().map_or(PhysicalSize::new(size.0, size.1), Window::inner_size);
            presenter.resize(&r, s.width, s.height)?;
        }
        let _ = started;
    };
    presenter.destroy(&r);
    o.destroy(&mut r);
    let _ = menu_main::QUIT;
    Ok(outcome)
}

/// `ots menu --inventory [FILE]`: every layout script of the game's `/ui` (and `/ui/options`, `/ui/online`, ...)
/// as markdown: its buttons with id, label, look and place, and its text count. Which screen a button opens is
/// stock's code, not the script: the flow notes are written by hand next to this list.
pub fn inventory(c: &Common, out: Option<String>) -> Result<()> {
    use std::fmt::Write as _;
    let vfs = Vfs::open(&c.game).with_context(|| c.game.display().to_string())?;
    let locale = Locale::load(&vfs);
    let mut text = String::from("# Stock UI screens (layout scripts of the player's install)\n\nButton: id = label (look template) [left right top bottom].\n");
    let mut dirs = vec!["/ui".to_string()];
    let mut i = 0;
    while i < dirs.len() {
        let dir = dirs[i].clone();
        i += 1;
        let (files, subs) = vfs.list(&dir);
        for s in subs {
            let s = s.trim_end_matches('/');
            if !matches!(s, "template" | "editor" | "desc" | "dashboard" | "license_plate") {
                dirs.push(format!("{dir}/{s}"));
            }
        }
        let mut files: Vec<String> = files.into_iter().filter(|f| f.ends_with(".sii") && !f.starts_with("tpl_")).collect();
        files.sort();
        for f in files {
            let path = format!("{dir}/{f}");
            let Ok(script) = super::Script::load(&vfs, &path) else { continue };
            let buttons: Vec<_> = script.elements.iter().filter(|e| e.kind == "ui::button_common").collect();
            let texts = script.elements.iter().filter(|e| e.kind.starts_with("ui::text")).count();
            let _ = writeln!(text, "\n## {path}\n{} buttons, {texts} texts", buttons.len());
            for b in buttons {
                let label = locale.expand(b.unit.get("value").unwrap_or("")).replace('\n', " ");
                let label: String = label.chars().take(60).collect();
                let _ = writeln!(text, "- {} = {label} ({}) [{} {} {} {}]", b.id, b.unit.get("look_template").unwrap_or(""), b.coords[0], b.coords[1], b.coords[2], b.coords[3]);
            }
        }
    }
    match out {
        Some(p) => {
            std::fs::write(&p, &text)?;
            println!("ots menu: wrote {p} ({} lines)", text.lines().count());
        }
        None => print!("{text}"),
    }
    Ok(())
}

/// Our own profiles folder when `--profiles` is not given: `%LOCALAPPDATA%\OpenTruckSim\home\profiles`, never the
/// player's Documents folder (the stock game's profiles are not touched).
fn default_profiles() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("OpenTruckSim").join("home").join("profiles"))
}

/// Input Wizard Apply (B R31): `g_trans`, `g_hshifter_layout` and `g_input_configured 1` into the profile the career
/// belongs to (the chosen profile, or the one the New Career form just wrote). No profile at all is an error, never a silent skip.
fn save_input(profile: Option<&Profile>, gearbox: u32, layout: &str) -> Result<(), String> {
    let p = profile.ok_or("no profile to write the input settings to")?;
    p.apply_input(gearbox, layout).map_err(|e| e.to_string())
}

#[cfg(test)]
mod input_save_tests {
    use super::*;

    #[test]
    fn apply_writes_the_configured_flag_once() {
        let root = std::env::temp_dir().join(format!("ots-input-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let new = wts_save::profile::NewProfile { name: "Tester".into(), face: 1, male: true, map_path: "/map/usa.mbd".into() };
        let p = Profile::create(&root, &new, 1_700_000_000).unwrap();
        assert!(!p.input_configured());
        assert!(save_input(None, 0, "splitter").is_err());
        save_input(Some(&p), 0, "splitter").unwrap();
        assert!(p.input_configured());
        let text = std::fs::read_to_string(p.dir.join("config_local.cfg")).unwrap();
        assert_eq!(text.matches("g_input_configured").count(), 1);
        assert!(text.contains("uset g_trans \"0\"") && text.contains("uset g_hshifter_layout \"splitter\""));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod script_step_tests {
    use super::*;

    /// Playthrough blocker 5b: a `key:` or `click:` step left its key or click in the input, so the next step
    /// (a page later) fired it again and the chain fell back to an earlier screen.
    #[test]
    fn a_step_leaves_no_key_click_or_text_for_the_next() {
        let mut i = Input { cursor: [10.0, 20.0], clicked: true, text: "Al".into(), wheel: 3, ..Input::default() };
        i.keys.push(KeyCode::Enter);
        i.end_step();
        assert!(i.keys.is_empty() && !i.clicked && i.text.is_empty() && i.wheel == 0);
        assert_eq!(i.cursor, [10.0, 20.0]);
    }
}
