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

/// Which screen is up.
#[derive(Clone, Copy, PartialEq, Eq)]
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
    load: Option<LoadGame>,
    options: Option<OptionsPage>,
    mods: Option<ModManager>,
    /// The mod manager's welcome dialog shows the first time only.
    mods_help_seen: bool,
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
    pub log: Vec<String>,
}

impl FrontEnd {
    pub fn new(vfs: &Arc<Vfs>, game: PathBuf, o: &mut Overlay, r: &mut Renderer, profiles: Option<PathBuf>, settings_path: PathBuf) -> Result<FrontEnd> {
        let mut assets = Assets::new(vfs)?;
        super::screen::fix_text_templates(vfs, &mut assets);
        let locale = Locale::load(vfs);
        let templates = Templates::load(vfs);
        // The career saved last; with no saves, the first by name.
        let current = profiles.as_deref().and_then(|p| Profile::list(p).into_iter().rev().max_by_key(|p| p.saves().first().map_or(0, |s| s.file_time)));
        let main = MainMenu::new(vfs, &mut assets, &locale, &templates, o, r, current.is_none())?;
        let wizard = Wizard::new(vfs, game, &mut assets, o, r, profiles.clone())?;
        let controls = Controls::new(vfs, &mut assets, o, r)?;
        let intro = Intro::new(vfs, &mut assets, o, r)?;
        let mut fe = FrontEnd { background: super::menu_background::Background::new(vfs), assets, vfs: vfs.clone(), locale, templates, main, wizard, controls, intro, card_dirty: false, careers: None, load: None, options: None, mods: None, mods_help_seen: false, settings: Settings::load(&settings_path), settings_path, page: Page::Main, career: None, profiles, current, selected: None, pressed: None, outcome: None, log: Vec::new() };
        fe.mods_label();
        fe.continue_label();
        fe.profile_card(o, r);
        Ok(fe)
    }

    /// The profile card of the title screen (id 1088): picture, name, level and XP bar of the chosen profile
    /// (the card's `%0`..`%9`, `button.sii` btn.widget.profile.launcher). No profile: no card.
    fn profile_card(&mut self, o: &mut Overlay, r: &mut Renderer) {
        let Some(p) = &self.current else {
            self.main.screen.show(1088, false);
            return;
        };
        let defs = wts_economy::EconomyDefs::load(&self.vfs);
        let level = wts_economy::level::level(&defs.level_xp, p.experience);
        let (base, next) = (wts_economy::level::xp_for(&defs.level_xp, level), wts_economy::level::xp_for(&defs.level_xp, level + 1));
        let bar = 192.0;
        let fill = if next > base { (p.experience.saturating_sub(base) as f32 / (next - base) as f32).clamp(0.0, 1.0) * bar } else { 0.0 };
        let face = if p.face.is_empty() { "empty".to_string() } else { p.face.clone() };
        let v = format!("/material/ui/driver/{face}|{}|@@clr_sel@@|Level {level}|{bar}|{fill}|@@clr_txt_d@@|@@clr_txt_d@@|@@clr_txt_d@@|", p.name);
        self.main.screen.show(1088, true);
        self.main.screen.set_card(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, 1088, "btn.widget.profile.launcher", &v);
    }

    /// "Start Career" until the chosen profile has a save, then "Continue Career".
    fn continue_label(&mut self) {
        let saved = self.current.as_ref().is_some_and(|p| !p.saves().is_empty());
        let (key, fallback) = if saved { ("continue_career", "Continue Career") } else { ("start_game", "Start Career") };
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
            Err(e) => self.log.push(format!("mod manager: {e:#}")),
        }
    }

    fn mods_event(&mut self, ev: menu_mods::Event) {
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
            Page::Main => &self.main.screen,
            Page::Wizard => self.wizard.screen(),
            Page::Input => self.controls.screen(),
            Page::Intro => self.intro.screen(),
            Page::Careers => &self.careers.as_ref().expect("careers page is built").screen,
            Page::Load => &self.load.as_ref().expect("load page is built").screen,
            Page::Options => self.options.as_ref().expect("options page is built").screen(),
            Page::Mods => &self.mods.as_ref().expect("mods page is built").screen,
        }
    }

    fn go(&mut self, page: Page) {
        if self.page != page {
            self.background.next();
        }
        self.page = page;
        self.selected = None;
    }

    /// The flags a loaded career plays with.
    fn career_args(&self) -> Vec<String> {
        let mut a = self.settings.play_args();
        a.push("--econ".to_string());
        a
    }

    /// Continue Career: the current profile's newest save, or the new-career steps when there is none.
    fn drive(&mut self) {
        match &self.current {
            Some(p) => match p.saves().first() {
                Some(s) => self.outcome = Some(Outcome::Drive(Some((p.dir.clone(), s.slot.clone())), self.career_args())),
                None if !p.input_configured() => {
                    // The first career start: the Input Wizard comes before the loading steps.
                    self.controls.begin();
                    self.go(Page::Input);
                }
                None => {
                    self.wizard.begin_start(p);
                    self.go(Page::Wizard);
                }
            },
            None => self.new_career(),
        }
    }

    fn new_career(&mut self) {
        let first = self.profiles.as_deref().map(Profile::list).unwrap_or_default().is_empty();
        self.wizard.begin_new(first);
        self.go(Page::Wizard);
    }

    fn open_careers(&mut self, o: &mut Overlay, r: &mut Renderer) {
        let list = self.profiles.as_deref().map(Profile::list).unwrap_or_default();
        match Careers::new(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, list) {
            Ok(c) => {
                self.careers = Some(c);
                self.go(Page::Careers);
            }
            Err(e) => self.log.push(format!("career selection: {e:#}")),
        }
    }

    fn open_options(&mut self, o: &mut Overlay, r: &mut Renderer) {
        match OptionsPage::new(&self.vfs, &mut self.assets, &self.locale, &self.templates, o, r, self.settings.clone()) {
            Ok(op) => {
                self.options = Some(op);
                self.go(Page::Options);
            }
            Err(e) => self.log.push(format!("options: {e:#}")),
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
        match self.page {
            Page::Wizard => match self.wizard.act(id) {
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
                    if let Some(p) = &self.current {
                        if let Err(e) = p.set_input_configured() {
                            self.log.push(format!("input flag not saved: {e}"));
                        }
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
                if let menu_options::Event::Close(apply) = ev {
                    if apply && let Some(op) = &self.options {
                        self.settings = op.settings.clone();
                        if let Err(e) = self.settings.save(&self.settings_path) {
                            self.log.push(format!("settings not saved: {e}"));
                        }
                    }
                    self.go(Page::Main);
                }
            }
            Page::Mods => {
                let ev = self.mods.as_mut().map(|m| m.act(id)).unwrap_or(menu_mods::Event::None);
                self.mods_event(ev);
            }
            Page::Main => match MainMenu::act(id) {
                Some(MainAction::Mods) => self.open_mods(o, r),
                Some(MainAction::Drive) => self.drive(),
                Some(MainAction::Quit) => self.outcome = Some(Outcome::Quit),
                Some(MainAction::Careers) => self.open_careers(o, r),
                Some(MainAction::Load) => self.open_load(o, r),
                Some(MainAction::Options) => self.open_options(o, r),
                Some(MainAction::Unbuilt(name)) => self.log.push(format!("{name}: not built yet")),
                None => {}
            },
        }
        self.selected = None;
    }

    fn career_event(&mut self, ev: menu_career::Event) {
        match ev {
            menu_career::Event::Back => self.go(Page::Main),
            menu_career::Event::Create => self.new_career(),
            menu_career::Event::Select(i) => {
                self.current = self.careers.as_ref().and_then(|c| c.profiles.get(i).cloned());
                self.continue_label();
                self.card_dirty = true;
                self.go(Page::Main);
            }
            menu_career::Event::None => {}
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
            menu_profile::Event::Quit => self.outcome = Some(Outcome::Quit),
            menu_profile::Event::Done => self.finish(),
            menu_profile::Event::Created => {
                if let Some(p) = self.wizard.created.clone() {
                    self.current = Some(p);
                    self.continue_label();
                    self.card_dirty = true;
                    self.mods_label();
                }
                self.go(Page::Main);
            }
            menu_profile::Event::None => {}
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
                (KeyCode::Escape, Page::Main) => {}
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
            self.background.draw(o, r, &self.vfs, fit);
        }
        if self.page == Page::Input
            && let Some(under) = self.controls.behind()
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
    r.render(&Camera { position: [0.0, 0.0, 0.0], yaw: 0.0, pitch: 0.0, fov_y: 60.0, near: 0.1 })?;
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
    // Careers are kept in our own folder when none is named, never in the stock game's.
    let profiles = profiles.or_else(|| Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("OpenTruckSim").join("profiles")));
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
        fe.new_career();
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
