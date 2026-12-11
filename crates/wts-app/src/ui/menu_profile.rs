//! New Career and the start of a first career, in stock's order (new-game spec 2 and 4):
//!
//! 1. `profile_create.sii` page "driver": name, gender, face, Continue.
//! 2. the same screen's page "settings": the profile card and the career settings, Confirm writes the profile.
//! 3. its page "connectivity": World of Trucks, Connect or Connect Later (back to the title screen).
//!
//! Later, Continue Career on a profile with no save runs the start: the "YOUR HEADQUARTERS" message,
//! `hq_selection.sii`, `truck_preference.sii` and the box "Ready to start your first job?".
//!
//! Not drawn or not read yet (spec open questions): which faces belong to which gender (both genders list
//! every face), the cities the HQ map offers (every city file is offered), the 3D truck and the HQ map, the
//! language and map droplists (they show their script text and do not open), the Steam cloud box.

use std::path::PathBuf;

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;
use wts_save::profile::{NewProfile, Profile};

use super::menu_faces::Faces;
use super::menu_form_bar;
use super::menu_hq::HqMap;
use super::screen::{Fit, Locale, Screen, Templates};
use super::Assets;

/// What the player chose; play writes the first save from it (save.rs).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewCareer {
    pub name: String,
    pub male: bool,
    /// File name (number) of the chosen face picture.
    pub face: Option<u32>,
    /// City token of the home garage (`/def/city/<token>.sui`).
    pub hq_city: String,
    /// Truck file stem under `/def/vehicle/truck_desktop/`.
    pub truck: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Driver,
    Settings,
    Connect,
    /// A message box: its text and where OK goes are in `Wizard::notice`.
    Notice,
    /// "QUIT GAME": Yes leaves the program, No closes the box.
    Quit,
    Hq,
    Truck,
    Ready,
}

/// Where Escape on page 1 goes (R20): the screen manager closes to the return screen when it has one, else the quit box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscRoute {
    Careers,
    QuitBox,
}

/// R20: Career Selection button 101 opens `profile.new` with return screen `screen.profiles`; the start-up check and the
/// last-profile delete open `profile.new.first` with none.
pub fn driver_escape(from_careers: bool) -> EscRoute {
    if from_careers { EscRoute::Careers } else { EscRoute::QuitBox }
}

/// What a click or key did to the wizard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// Back out to the main menu.
    Cancel,
    /// Page 1 Escape with a return screen: back to Career Selection (R20).
    BackCareers,
    /// Quit the program.
    Quit,
    /// The profile was written and the connectivity page is done: back to the title screen.
    Created,
    /// The Mods button (1950 on page 1, 2950 on page 2, R18): the mod manager opens over the form.
    Mods,
    /// Every start step is confirmed: the career starts.
    Done,
}

const NAME_CONTINUE: i32 = 1400;
const MALE: i32 = 1201;
const FEMALE: i32 = 1202;
const EDIT_DRIVER: i32 = 2401;
const CONFIRM: i32 = 2402;
const CONNECT_LATER: i32 = 3200;
const HQ_CONFIRM: i32 = 200;
const TRUCK_LEFT: i32 = 200;
const TRUCK_CONFIRM: i32 = 210;
const TRUCK_RIGHT: i32 = 220;
const TRUCK_BRAND: i32 = 610;
const TRUCK_RANDOM: i32 = 300;
const BOX_CLOSE: i32 = 20;
const YES: i32 = 9101;
const NO: i32 = 9102;
const OK: i32 = 9103;
const NAME_TEXT: i32 = 9202;
/// The form top bar (R20a): background, then two variants of five items (ids ours; the script has none).
const BAR_BG_ID: i32 = 9300;
const BAR_ITEMS: i32 = 9310;
const BAR_HOME: i32 = BAR_ITEMS;
const BAR_PREV: i32 = BAR_ITEMS + 2;
const CARD_NAME: i32 = 2100;
/// Items the screen script has no kind for (inputline, button rows, droplists), made here at the script's places.
const MALE_B: i32 = MALE;
const FEMALE_B: i32 = FEMALE;
const EDIT_DRIVER_B: i32 = EDIT_DRIVER;
const CONFIRM_B: i32 = CONFIRM;
const LANGUAGE_B: i32 = 2501;
const MAP_B: i32 = 2302;
const HQ_TEXT: i32 = 9301;
const TRUCK_TEXT: i32 = 110;
const BOX_TEXT: i32 = 9401;
const BOX_TITLE: i32 = 10;
const BACK: i32 = 9001;
const CLOUD: i32 = 2201;
/// `profile_create.sii` limit of the name box.
const NAME_LIMIT: usize = 20;

/// The three pages of `profile_create.sii` are groups of one screen.
const PAGES: [&str; 3] = ["_nameless._.avatar.selection", "_nameless._.additional.profile.fields", "_nameless._.connectivity"];
/// The face portal (id 1300): its left edge and the rows and columns the tiles fall in, in design units.
const FACE_LEFT: f32 = 61.0;
const FACE_TOP: f32 = 653.0;
const FACE_SIZE: f32 = 170.0;
/// B R8: used only when the layout files cannot be read (the stock layout gives these numbers).
const FACE_GAP: f32 = 4.0;
const FACE_ROWS: usize = 3;
pub struct Wizard {
    pub choices: NewCareer,
    pub step: Step,
    /// The profile the driver and settings pages wrote.
    pub created: Option<Profile>,
    profiles: Option<PathBuf>,
    create: Screen,
    /// For each item of `create`, the page it belongs to when it starts visible.
    page_items: Vec<(usize, usize)>,
    /// Items made here and the page they show on.
    extra: Vec<(i32, usize)>,
    hq: Screen,
    truck: Screen,
    boxes: Screen,
    faces: Faces,
    /// First visible face row.
    scroll: usize,
    /// Positions in `faces.ids` of the faces of the chosen gender, in the order the strip shows them.
    strip: Vec<usize>,
    /// The first-run form: no profile exists yet (Escape on page 1 asks to quit).
    first: bool,
    /// Opened from Career Selection (return screen `screen.profiles`).
    from_careers: bool,
    /// The faces scroll bar handle (R20a).
    handle: super::Markup,
    cities: Vec<String>,
    hq_map: HqMap,
    trucks: Vec<String>,
    main_trucks: Vec<String>,
    extra_trucks: Vec<String>,
    rng: prefs::Xor128,
    brands: Vec<(String, usize)>,
    brand_open: bool,
    fade: prefs::Fade,
    /// B R8: columns and tile pitch of the face strip, from the layout files.
    columns: usize,
    face_step: f32,
    vfs: std::sync::Arc<Vfs>,
    /// R58: the description rows of the shown truck (the 8 values of widget 110) and which truck they are for.
    rows_for: String,
    last_tick: Option<std::time::Instant>,
    /// R7: the Steam Cloud box (2201), checked at the start.
    cloud: bool,
    /// B R10: the gender when the face was clicked; a tile is checked only while it equals the current gender (R8).
    face_male: bool,
    /// R12: the maps of the install (`/map/*.mbd`), `usa.mbd` selected.
    maps: Vec<String>,
    /// R6: the prefilled name is replaced by the first typing, like a selected box.
    prefilled: bool,
    city: usize,
    truck_at: usize,
    notice: (String, String, Step),
    /// The page a message box sits over.
    behind: Step,
    locale: Locale,
    /// The card of the settings page (widget 2100, `txt.profile.slot`): "Level 0", the level name and the distance of a new career.
    card_lines: [String; 3],
    /// The card values waiting to be compiled into widget 2100 (`apply`).
    card: [String; 7],
    card_dirty: bool,
}

fn title_case(token: &str) -> String {
    token.split(['_', '.']).map(|w| w.chars().next().map(|c| c.to_uppercase().collect::<String>() + &w[c.len_utf8()..]).unwrap_or_default()).collect::<Vec<_>>().join(" ")
}

impl Wizard {
    pub fn new(vfs: &std::sync::Arc<Vfs>, game: PathBuf, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer, profiles: Option<PathBuf>) -> anyhow::Result<Wizard> {
        crate::career_saves::install(vfs);
        let (locale, templates) = (Locale::load(vfs), Templates::load(vfs));
        let load = |p: &str, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer| Screen::load(vfs, p, assets, &locale, &templates, o, r);

        // A new career is level 0 with 0 distance (A 3.5.1: level from the XP table, name from `def/economy_data_xp.sii`, distance in the unit of `g_mph`; ATS default miles).
        let names = vfs.read("/def/economy_data_xp.sii").map(|b| super::profile_rules::parse_level_names(&String::from_utf8_lossy(&b))).unwrap_or_default();
        let card_lines = [format!("{} 0", locale.get("profile_level").unwrap_or("Level")), locale.expand(super::profile_rules::level_name(&names, 0)), super::profile_rules::distance_text(0, true, locale.get("dg").unwrap_or(","), locale.get("mi").unwrap_or("mi"))];
        let mut create = load("/ui/profile_create.sii", assets, o, r)?;
        // The scan page and the mod manager links (the mod manager opens from the title screen).
        create.hide_ids(&[4001, 29, 900]);
        // The droplists' popup lists start closed.
        for name in ["_nameless.2fe.eff0", "_nameless._.ui.comp.list"] {
            create.show_under(name, false);
        }
        create.add_text(vfs, assets, &locale, o, r, NAME_TEXT, "txt.normal.left", &[""], [583.0, 873.0, 770.0, 740.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, MALE_B, "btn.normal", "<img src=/material/ui/male_icon.mat>", [610.0, 715.0, 700.0, 665.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, FEMALE_B, "btn.normal", "<img src=/material/ui/female_icon.mat>", [725.0, 830.0, 700.0, 665.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, EDIT_DRIVER_B, "btn.normal", "@@change_avatar@@", [308.0, 715.0, 67.0, 37.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, CONFIRM_B, "btn.normal", "@@confirm@@", [725.0, 1132.0, 67.0, 37.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, LANGUAGE_B, "btn.normal", "@@lang_name@@", [868.0, 1141.0, 229.0, 199.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, MAP_B, "btn.normal", "@@usa.mbd@@", [868.0, 1141.0, 149.0, 119.0], 30);

        // R20a: the launchpad top bar above the form (`ui/launchpad_top_bar.sii`): background, home, separators and the history.
        // Both variants are built; `begin_new` shows the one that matches the return screen.
        let bar_font = assets.load_font(vfs, o, r, "/font/small_bold.font");
        let text_w = |assets: &Assets, s: &str| bar_font.map_or(0.0, |f| { let f = assets.font(f); f.width(f.scale, s) });
        let (prev_s, cur_s) = (locale.expand("@@profile_sel_t@@"), locale.expand("@@profile_create_t@@"));
        let (prev_w, cur_w) = (text_w(assets, &prev_s), text_w(assets, &cur_s));
        create.add_text(vfs, assets, &locale, o, r, BAR_BG_ID, "txt.window.bcg_rect4", &["@@clr_desktop_bg_main@@"], menu_form_bar::BAR_BG, 5);
        for (variant, from_careers) in [(0, true), (1, false)] {
            let l = menu_form_bar::bar_layout(from_careers, prev_w, cur_w);
            let base = BAR_ITEMS + variant * 10;
            if let Some(h) = l.home {
                create.add_button(vfs, assets, &locale, &templates, o, r, base, "btn.launcher.top_bar.home", "", menu_form_bar::bar_rect(h), 6);
            }
            create.add_text(vfs, assets, &locale, o, r, base + 1, "txt.desktop.top_bar.separator", &[], menu_form_bar::bar_rect(l.sep_first), 6);
            if let Some(p) = l.prev {
                create.add_button(vfs, assets, &locale, &templates, o, r, base + 2, "btn.desktop.top_bar.screen_hist", "@@profile_sel_t@@", menu_form_bar::bar_rect(p), 6);
            }
            if let Some(s) = l.sep_second {
                create.add_text(vfs, assets, &locale, o, r, base + 3, "txt.desktop.top_bar.separator", &[], menu_form_bar::bar_rect(s), 6);
            }
            create.add_text(vfs, assets, &locale, o, r, base + 4, "txt.desktop.top_bar.screen_hist", &["@@profile_create_t@@"], menu_form_bar::bar_rect(l.current), 6);
        }
        let handle = assets.compile(vfs, o, r, "<img src=/material/ui/slider/slider_v2.mat left=p3 right=p21 xscale=stretch yscale=stretch>");
        let hq = load("/ui/hq_selection.sii", assets, o, r)?;
        let mut truck = load("/ui/truck_preference.sii", assets, o, r)?;
        truck.add_button(vfs, assets, &locale, &templates, o, r, TRUCK_RANDOM, "btn.generic", "<img src=/material/ui/random.mat width=42 height=42>", [1342.0, 1390.0, 96.0, 48.0], 30);
        truck.add_text(vfs, assets, &locale, o, r, 310, "txt.normal.right", &["@@random_truck@@"], [1000.0, 1330.0, 96.0, 48.0], 30);
        truck.add_button(vfs, assets, &locale, &templates, o, r, TRUCK_BRAND, "btn.normal", "all", [50.0, 230.0, 112.0, 78.0], 30);

        let mut boxes = load("/ui/message_box.sii", assets, o, r)?;
        boxes.add_text(vfs, assets, &locale, o, r, BOX_TEXT, "txt.normal.center", &[""], [430.0, 1010.0, 560.0, 470.0], 30);
        boxes.add_button(vfs, assets, &locale, &templates, o, r, YES, "btn.normal", "@@yes@@", [470.0, 700.0, 372.0, 342.0], 30);
        boxes.add_button(vfs, assets, &locale, &templates, o, r, NO, "btn.normal", "@@no@@", [740.0, 970.0, 372.0, 342.0], 30);
        boxes.add_button(vfs, assets, &locale, &templates, o, r, OK, "btn.normal", "@@ok@@", [585.0, 855.0, 372.0, 342.0], 30);

        let (files, _) = vfs.list("/def/city");
        let mut cities: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".sui")).filter(|c| !c.starts_with("common")).map(str::to_string).collect();
        cities.sort();
        // The 19 trucks of Truck Preference are the files of `/def/vehicle/truck_desktop/` (spec 4.3).
        let (files, _) = vfs.list("/def/vehicle/truck_desktop");
        let trucks: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".sii")).filter(|t| info::package_available(vfs, t)).map(str::to_string).collect();
        // R41, R53, R54: the list sorted by brand key then value, the main list apart from the extra group.
        let sorted = prefs::sort(trucks.iter().map(|t| (t.clone(), truck_value(vfs, t))).collect());
        let (main_trucks, extra_trucks) = prefs::split(sorted);
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32);
        let mut rng = prefs::Xor128::new(super::menu_hq::time_seed(seed));
        let drawn = rng.index(main_trucks.len());
        let (trucks, truck_at) = prefs::shown(&main_trucks, &extra_trucks, drawn);
        let brands = prefs::brands(&trucks);
        let (mbd, _) = vfs.list("/map");
        let mut maps: Vec<String> = mbd.iter().filter(|f| f.ends_with(".mbd")).map(|f| format!("/map/{f}")).collect();
        maps.sort();
        for (i, b) in brands.iter().enumerate() {
            let y = 112.0 - 44.0 * (i as f32 + 1.0);
            truck.add_button(vfs, assets, &locale, &templates, o, r, 711 + i as i32, "btn.normal", &title_case(&b.0), [50.0, 230.0, y + 40.0, y], 40);
            truck.show(711 + i as i32, false);
        }
        let faces = Faces::load(vfs, o, r);
        let (face_columns, face_step) = info::face_grid(vfs);

        // Every add above re-sorts the items, so the indices are taken last.
        let page_items: Vec<(usize, usize)> = create
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.visible)
            .filter_map(|(n, i)| PAGES.iter().position(|p| i.ancestors.iter().any(|a| a == p)).map(|page| (n, page)))
            .collect();
        let hq_map = HqMap::new(vfs, game, assets, o, r, &cities);
        let mut w = Wizard {
            choices: NewCareer { male: true, ..NewCareer::default() },
            step: Step::Driver,
            created: None,
            profiles,
            create,
            page_items,
            extra: vec![(NAME_TEXT, 0), (MALE_B, 0), (FEMALE_B, 0), (EDIT_DRIVER_B, 1), (CONFIRM_B, 1), (LANGUAGE_B, 1), (MAP_B, 1)],
            hq,
            truck,
            boxes,
            faces,
            scroll: 0,
            strip: Vec::new(),
            first: false,
            from_careers: false,
            handle,
            cities,
            hq_map,
            trucks,
            main_trucks,
            extra_trucks,
            rng,
            brands,
            brand_open: false,
            fade: prefs::Fade::open(),
            columns: face_columns,
            face_step,
            vfs: vfs.clone(),
            rows_for: String::new(),
            last_tick: None,
            cloud: true,
            face_male: false,
            maps,
            prefilled: false,
            city: 0,
            truck_at,
            notice: (String::new(), String::new(), Step::Driver),
            behind: Step::Driver,
            card_lines,
            card: Default::default(),
            card_dirty: false,
            locale,
        };
        w.begin_new(false, false);
        Ok(w)
    }

    /// Lists the faces of the chosen gender (`faces.female` is the driver-name table of the language).
    fn refresh_strip(&mut self) {
        let male = self.choices.male;
        self.strip = (0..self.faces.ids.len()).filter(|&p| super::menu_faces::shown_for(self.faces.female[p], male)).collect();
        self.scroll = 0;
        // B R9: the selected face is kept; it is just not drawn checked under the other gender (R8).
    }

    /// New Career, from page 1.
    /// Whether this is the first-run form (no profile existed).
    pub fn is_first(&self) -> bool {
        self.first
    }

    /// `from_careers`: opened from Career Selection button 101 with return screen `screen.profiles` (R20); otherwise `profile.new.first`, no return screen.
    pub fn begin_new(&mut self, first: bool, from_careers: bool) {
        self.from_careers = from_careers;
        for variant in 0..2 {
            for k in 0..5 {
                self.create.show(BAR_ITEMS + variant * 10 + k, (variant == 0) == from_careers);
            }
        }
        self.first = first;
        // R4: a coin flip per form; R6: the platform user name, the first free of name, name1 .. name999.
        self.choices = NewCareer { male: coin(), ..NewCareer::default() };
        let user: String = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default().chars().take(NAME_LIMIT).collect();
        let have: Vec<String> = self.profiles.as_deref().map(Profile::list).unwrap_or_default().into_iter().map(|p| p.name).collect();
        self.choices.name = free_name(&user, &have);
        self.prefilled = !self.choices.name.is_empty();
        self.cloud = true;
        self.face_male = false;
        self.created = None;
        self.scroll = 0;
        self.refresh_strip();
        self.go(Step::Driver);
    }

    /// The start of a career that has no save: "YOUR HEADQUARTERS" first.
    pub fn begin_start(&mut self, profile: &Profile) {
        // firstjob-complete C 2.10a (DELTA row 16): the profile's face and gender, not "no face".
        self.choices = NewCareer { name: profile.name.clone(), male: profile.male, face: profile.face.parse().ok(), ..NewCareer::default() };
        self.created = Some(profile.clone());
        crate::career_saves::begin(profile); // C 5.1 rows 5-7: profile.bak.sii and the first autosave
        let (title, text) = (self.text("hq_msg_t", "YOUR HEADQUARTERS"), self.text("hq_msg", "Select the city you want to start in."));
        self.say(&title, &text, Step::Hq);
    }

    fn text(&self, key: &str, fallback: &str) -> String {
        self.locale.get(key).unwrap_or(fallback).to_string()
    }

    /// Shows a message box with OK, which goes on to `next`.
    fn say(&mut self, title: &str, text: &str, next: Step) {
        self.notice = (title.to_string(), text.to_string(), next);
        self.go(Step::Notice);
    }

    pub fn screen(&self) -> &Screen {
        self.screen_of(self.step)
    }

    /// The page under a message box, which dims it.
    pub fn behind(&self) -> Option<&Screen> {
        matches!(self.step, Step::Notice | Step::Ready | Step::Quit).then(|| self.screen_of(self.behind))
    }

    fn screen_of(&self, step: Step) -> &Screen {
        match step {
            Step::Driver | Step::Settings | Step::Connect => &self.create,
            Step::Notice | Step::Ready | Step::Quit => &self.boxes,
            Step::Hq => &self.hq,
            Step::Truck => &self.truck,
        }
    }

    /// The HQ map and Truck Preference draw their own full-screen look: no picture behind them.
    pub fn solid(&self) -> bool {
        matches!(self.step, Step::Hq | Step::Truck)
    }

    pub fn type_text(&mut self, text: &str) {
        if self.step != Step::Driver {
            return;
        }
        if std::mem::take(&mut self.prefilled) {
            self.choices.name.clear();
        }
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.choices.name.chars().count() < NAME_LIMIT {
                self.choices.name.push(c);
            }
        }
        self.sync();
    }

    pub fn backspace(&mut self) {
        if self.step == Step::Driver {
            self.prefilled = false;
            self.choices.name.pop();
            self.sync();
        }
    }

    pub fn wheel(&mut self, rows: i32) {
        if self.step == Step::Driver {
            let last = self.strip.len().div_ceil(self.columns).saturating_sub(FACE_ROWS);
            self.scroll = (self.scroll as i32 + rows).clamp(0, last as i32) as usize;
        }
    }

    /// Left and right: the city, the truck.
    pub fn arrow(&mut self, dir: i32) {
        let step = |i: usize, n: usize| if n == 0 { 0 } else { (i as i32 + dir).rem_euclid(n as i32) as usize };
        match self.step {
            Step::Hq => {
                self.city = step(self.city, self.cities.len());
                if let Some(t) = self.cities.get(self.city).cloned() {
                    self.hq_map.choose(&t);
                }
            }
            Step::Truck if self.fade.idle() => {
                self.truck_at = step(self.truck_at, self.trucks.len());
                self.fade.change();
            }
            Step::Truck => {}
            _ => {}
        }
        self.sync();
    }

    /// Sets the HQ city by token.
    fn pick_city(&mut self, token: &str) {
        if let Some(i) = self.cities.iter().position(|c| c == token) {
            self.city = i;
            self.sync();
        }
    }

    /// Per frame on the HQ page: the map's drag (design units), hover and the first random pick.
    pub fn tick(&mut self, at: [f32; 2], drag: [f32; 2]) {
        if self.step == Step::Truck {
            let now = std::time::Instant::now();
            let dt = self.last_tick.replace(now).map_or(0, |t| now.duration_since(t).as_micros() as i64);
            self.fade.advance(dt, true); // R55: no 3D model yet, so it is loaded at once
        }
        if self.step == Step::Hq
            && let Some(t) = self.hq_map.tick(at, drag)
        {
            self.pick_city(&t);
        }
    }

    /// Scripted pictures: picks the face at `index` of the strip.
    pub fn pick_face(&mut self, index: usize) {
        self.choices.face = self.strip.get(index).map(|&p| self.faces.ids[p]);
        self.face_male = self.choices.male;
    }

    /// A click on a design point: a face of the strip.
    pub fn click(&mut self, at: [f32; 2]) -> bool {
        if self.step == Step::Hq {
            return match self.hq_map.click(at) {
                Some(t) => {
                    self.pick_city(&t);
                    true
                }
                None => false,
            };
        }
        if self.step != Step::Driver {
            return false;
        }
        for row in 0..FACE_ROWS {
            for col in 0..self.columns {
                let (x, y) = (FACE_LEFT + col as f32 * self.face_step, FACE_TOP - row as f32 * self.face_step);
                let index = (self.scroll + row) * self.columns + col;
                if at[0] >= x && at[0] < x + FACE_SIZE && at[1] <= y && at[1] > y - FACE_SIZE && index < self.strip.len() {
                    self.choices.face = Some(self.faces.ids[self.strip[index]]);
                    self.face_male = self.choices.male; // B R10: the gender at the time of the click
                    return true;
                }
            }
        }
        false
    }

    /// The faces on top of the screen (the screen draws everything else).
    pub fn draw_extra(&self, o: &mut Overlay, fit: Fit, assets: &Assets) {
        match if matches!(self.step, Step::Notice | Step::Ready | Step::Quit) { self.behind } else { self.step } {
            Step::Driver => {
                let t = (2.0 * fit.u).max(1.0);
                frame(o, fit.rect([583.0, 873.0, 770.0, 740.0]), t, [120, 120, 120, 255]);
                let on = if self.choices.male { [610.0, 715.0] } else { [725.0, 830.0] };
                frame(o, fit.rect([on[0], on[1], 700.0, 665.0]), t, [255, 168, 0, 255]);
                // R20a: the faces scroll bar: a 2-unit track and a fixed-size handle, drawn only when the faces need scrolling.
                let rows = self.strip.len().div_ceil(self.columns.max(1));
                if menu_form_bar::slider_shown(rows, FACE_ROWS) {
                    let tr = fit.rect([menu_form_bar::SLIDER[0] + (menu_form_bar::SLIDER[1] - menu_form_bar::SLIDER[0] - menu_form_bar::TRACK_W) * 0.5, menu_form_bar::SLIDER[0] + (menu_form_bar::SLIDER[1] - menu_form_bar::SLIDER[0] + menu_form_bar::TRACK_W) * 0.5, menu_form_bar::SLIDER[2], menu_form_bar::SLIDER[3]]);
                    o.rect(tr[0], tr[1], tr[2], tr[3], menu_form_bar::TRACK_COLOR);
                    let h = fit.rect(menu_form_bar::handle_rect(self.scroll, rows - FACE_ROWS));
                    assets.draw(o, &self.handle, &[], h, fit.u, 1.0);
                }
                for row in 0..FACE_ROWS {
                    for col in 0..self.columns {
                        let index = (self.scroll + row) * self.columns + col;
                        let Some(&pos) = self.strip.get(index) else { return };
                        let id = self.faces.ids[pos];
                        let (x, y) = (FACE_LEFT + col as f32 * self.face_step, FACE_TOP - row as f32 * self.face_step);
                        let rect = fit.rect([x, x + FACE_SIZE, y, y - FACE_SIZE]);
                        o.rect(rect[0], rect[1], rect[2], rect[3], [58, 58, 58, 255]);
                        self.faces.draw(o, pos, rect);
                        if self.choices.face == Some(id) && self.face_male == self.choices.male {
                            frame(o, rect, (3.0 * fit.u).max(2.0), [255, 168, 0, 255]);
                        }
                    }
                }
            }
            Step::Hq => {
                let hint = format!("{}: {}", self.text("right_button", "Right button"), self.text("overlay_map_move", "Move map"));
                self.hq_map.draw(o, assets, fit, &hint, &|s| self.locale.get(s).map_or_else(|| title_case(s), str::to_string));
            }
            Step::Settings => {
                // R7: the Steam Cloud box (2201) starts checked.
                if self.cloud
                    && let Some(i) = self.create.items.iter().find(|i| i.id == CLOUD)
                {
                    let r = fit.rect(i.coords);
                    let m = r[2] * 0.25;
                    o.rect(r[0] + m, r[1] + m, r[2] - 2.0 * m, r[3] - 2.0 * m, [255, 168, 0, 255]);
                }
            }
            _ => {}
        }
    }

    fn sync(&mut self) {
        let city = self.cities.get(self.city).map(|c| self.locale.get(c).map_or_else(|| title_case(c), str::to_string)).unwrap_or_default();
        self.choices.hq_city = self.cities.get(self.city).cloned().unwrap_or_default();
        self.choices.truck = self.trucks.get(self.truck_at).cloned().unwrap_or_default();
        let name = if self.choices.name.is_empty() { self.text("enter_name_default", "Type...") } else { format!("{}_", self.choices.name) };
        self.create.set_label(NAME_TEXT, &name);
        // %5 is the square behind the picture (`FF5C5C5C`, the data of `btn.profile.slot`), %6 the alpha of the empty-slot cross (hidden under a picture).
        let (lvl, lname, dist) = (&self.card_lines[0], &self.card_lines[1], &self.card_lines[2]);
        let face = self.choices.face.map(|f| super::profile_rules::avatar(&f.to_string())).unwrap_or_else(|| "/material/ui/driver/empty".into());
        self.card = [self.choices.name.clone(), face, lvl.clone(), lname.clone(), dist.clone(), "FF5C5C5C".into(), "00".into()];
        self.card_dirty = true;
        self.hq.set_label(HQ_TEXT, &city);
        self.sync_truck_rows();
        let brand = self.trucks.get(self.truck_at).map(|t| t.split('_').next().unwrap_or("")).unwrap_or("");
        self.truck.set_label(TRUCK_BRAND, &title_case(brand));
        let (yes_no, text, title) = match self.step {
            Step::Quit => (true, self.text("wanna_quit", "Do you really want to quit?").rsplit("<br><br>").next().unwrap_or("").trim().to_string(), self.text("quit_game_t", "QUIT GAME")),
            Step::Ready => (true, self.text("confirm_truck_preference", "Ready to start your first job?"), self.text("confirmation_t", "CONFIRMATION")),
            _ => (false, self.notice.1.clone(), self.notice.0.clone()),
        };
        self.boxes.set_label(BOX_TEXT, &text);
        self.boxes.set_label(BOX_TITLE, &title);
        self.boxes.show(YES, yes_no);
        self.boxes.show(NO, yes_no);
        self.boxes.show(OK, !yes_no);
    }

    /// R58: the eight description rows (widget 110) of the shown truck, read from its accessory files.
    fn sync_truck_rows(&mut self) {
        let Some(stem) = self.trucks.get(self.truck_at).cloned() else { return };
        if self.rows_for == stem {
            return;
        }
        let gallon = self.created.as_ref().and_then(|p| p.cvar("g_gallon")).and_then(|v| v.parse().ok()).unwrap_or(1);
        let rows = info::rows(&self.vfs, &self.locale, &stem, gallon);
        self.truck.set_args(TRUCK_TEXT, &rows.iter().map(String::as_str).collect::<Vec<_>>());
        self.rows_for = stem;
    }

    /// Compiles the waiting card values into widget 2100 (the picture is a texture, so it needs the assets).
    pub fn apply(&mut self, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer) {
        if std::mem::take(&mut self.card_dirty) {
            let v: Vec<&str> = self.card.iter().map(String::as_str).collect();
            self.create.set_value(&self.vfs, assets, o, r, CARD_NAME, &v);
        }
    }

    /// R44: 610 opens the brand list, 710 and the jumps close it.
    fn brand_list(&mut self, open: bool) {
        self.brand_open = open;
        for i in 0..self.brands.len() {
            self.truck.show(711 + i as i32, open);
        }
        self.sync();
    }

    /// R43: opening Truck Preference draws the start truck over the main list (R42), then rebuilds the shown list.
    fn open_truck(&mut self) {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32);
        self.rng = prefs::Xor128::new(super::menu_hq::time_seed(seed));
        let drawn = self.rng.index(self.main_trucks.len());
        (self.trucks, self.truck_at) = prefs::shown(&self.main_trucks, &self.extra_trucks, drawn);
        self.fade = prefs::Fade::open();
        self.last_tick = None;
        self.brands = prefs::brands(&self.trucks);
        for (i, b) in self.brands.clone().iter().enumerate() {
            self.truck.set_label(711 + i as i32, &title_case(&b.0));
        }
        self.brand_list(false);
    }

    fn go(&mut self, step: Step) {
        if matches!(step, Step::Notice | Step::Ready | Step::Quit) {
            if !matches!(self.step, Step::Notice | Step::Ready | Step::Quit) {
                self.behind = self.step;
            }
            self.step = step;
            self.sync();
            return;
        }
        if step == Step::Hq {
            self.hq_map.reset();
        }
        self.step = step;
        let page = match step {
            Step::Driver => 0,
            Step::Settings => 1,
            Step::Connect => 2,
            _ => usize::MAX,
        };
        for &(n, p) in &self.page_items {
            self.create.items[n].visible = p == page;
        }
        for &(id, p) in &self.extra {
            self.create.show(id, p == page);
        }
        self.sync();
    }

    /// The driver page's Continue: the checks stock makes, in its order (spec 2.2).
    fn driver_done(&mut self) {
        if self.choices.name.is_empty() {
            let (t, m) = (self.text("warning", "WARNING"), self.text("enter_name", "You have to enter your name!"));
            self.say(&t, &m, Step::Driver);
        } else if self.choices.face.is_none() {
            let (t, m) = (self.text("warning", "WARNING"), self.text("select_face", "Select your picture!"));
            self.say(&t, &m, Step::Driver);
        } else {
            self.go(Step::Settings);
        }
    }

    /// The settings page's Confirm: writes the profile (spec 2.3, 2.5).
    fn settings_done(&mut self) {
        let Some(dir) = self.profiles.clone() else {
            let (t, m) = (self.text("warning", "WARNING"), self.text("profile_create_failed", "Cannot create the profile."));
            self.say(&t, &m, Step::Settings);
            return;
        };
        // R14: the duplicate check comes first; the box depends on the cloud box.
        if Profile::list(&dir).iter().any(|p| p.name.as_bytes() == self.choices.name.as_bytes()) {
            let (tk, mk) = clash_box(self.cloud);
            let (t, m) = (self.text(tk, "WARNING"), self.text(mk, "Cannot create profile with the given name because there is already a profile with that name."));
            self.say(&t, &m, Step::Settings);
            return;
        }
        let map_path = self.maps.iter().find(|m| m.as_str() == "/map/usa.mbd").or(self.maps.first()).cloned().unwrap_or_else(|| "/map/usa.mbd".into());
        let new = NewProfile { name: self.choices.name.clone(), face: self.choices.face.unwrap_or(0), male: self.choices.male, map_path };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        match Profile::create(&dir, &new, now) {
            Ok(p) => {
                self.created = Some(p);
                self.go(Step::Connect);
            }
            Err(wts_save::profile::Error::Exists(_)) => {
                let (t, m) = (self.text("warning", "WARNING"), self.text("profile_already_exists", "Cannot create profile with the given name because there is already a profile with that name."));
                self.say(&t, &m, Step::Settings);
            }
            Err(_) => {
                let (t, m) = (self.text("warning", "WARNING"), self.text("profile_create_failed", "Cannot create the profile."));
                self.say(&t, &m, Step::Settings);
            }
        }
    }

    /// A button was taken.
    pub fn act(&mut self, id: i32) -> Event {
        // R20a: the bar's home button goes to the title, the previous screen back to Career Selection.
        if self.step == Step::Driver && id == BAR_HOME {
            return Event::Cancel;
        }
        if self.step == Step::Driver && id == BAR_PREV {
            return Event::BackCareers;
        }
        if id == BACK || id == BOX_CLOSE || id == NO {
            match self.step {
                Step::Driver => return Event::Cancel,
                Step::Notice => {
                    let next = self.notice.2;
                    self.go(next);
                }
                // firstjob-complete B R40: Back and Esc on HQ selection are not handled.
                Step::Hq => {
                    if super::menu_hq::back_acts() {
                        return Event::Cancel;
                    }
                }
                Step::Truck => self.go(Step::Hq),
                Step::Ready => self.go(Step::Truck),
                Step::Quit => {
                    let back = self.behind;
                    self.go(back);
                }
                Step::Settings | Step::Connect => {}
            }
            return Event::None;
        }
        match (self.step, id) {
            (Step::Driver, MALE) => {
                self.choices.male = true;
                self.refresh_strip();
            }
            (Step::Driver, FEMALE) => {
                self.choices.male = false;
                self.refresh_strip();
            }
            (Step::Driver, 1950) | (Step::Settings, 2950) => return Event::Mods,
            (Step::Driver, NAME_CONTINUE) => self.driver_done(),
            (Step::Settings, EDIT_DRIVER) => self.go(Step::Driver),
            (Step::Settings, CLOUD) => {
                self.cloud = !self.cloud;
            }
            (Step::Settings, CONFIRM) => self.settings_done(),
            (Step::Connect, CONNECT_LATER) => return Event::Created,
            (Step::Notice, OK) => {
                let next = self.notice.2;
                self.go(next);
            }
            (Step::Hq, HQ_CONFIRM) => {
                // With no city picked Confirm does nothing (spec 4.2).
                if self.hq_map.chosen.is_some() {
                    crate::career_saves::on_hq_confirm(&self.choices.hq_city); // C 2.5 step 8: the plain autosave
                    // The start router: a profile that already has a brand skips Truck Preference (new-game.md 4.1).
                    let brand = self.created.as_ref().map(|p| p.brand.clone()).unwrap_or_default();
                    let seen = wts_economy::newgame::Profile { hq_city: self.choices.hq_city.clone(), brand: brand.clone(), ..Default::default() };
                    match wts_economy::newgame::start_router(&seen) {
                        wts_economy::newgame::Start::TruckPreference | wts_economy::newgame::Start::SelectHq => {
                            self.open_truck();
                            self.go(Step::Truck)
                        }
                        _ => {
                            if let Some(i) = self.trucks.iter().position(|t| *t == brand) {
                                self.truck_at = i;
                                self.sync();
                            }
                            return Event::Done;
                        }
                    }
                }
            }
            (Step::Truck, TRUCK_LEFT) => self.arrow(-1),
            (Step::Truck, TRUCK_RIGHT) => self.arrow(1),
            (Step::Truck, TRUCK_RANDOM) if self.brand_open || !self.fade.idle() => {}
            (Step::Truck, TRUCK_RANDOM) => {
                // R44: redraw (R42) until the index differs from the current truck.
                let n = self.main_trucks.len();
                if n > 1 {
                    let mut i = self.rng.index(n);
                    while i == self.truck_at {
                        i = self.rng.index(n);
                    }
                    self.truck_at = i;
                    self.fade.change();
                    self.sync();
                }
            }
            (Step::Truck, TRUCK_BRAND) => self.brand_list(true),
            (Step::Truck, 710) => self.brand_list(false),
            (Step::Truck, b) if (711..711 + self.brands.len() as i32).contains(&b) => {
                // R44: jump to the brand's first truck; no-op on the current brand.
                let first = self.brands[(b - 711) as usize].1;
                if first != self.truck_at && self.fade.idle() {
                    self.truck_at = first;
                    self.fade.change();
                }
                self.brand_list(false);
            }
            (Step::Truck, TRUCK_CONFIRM) if self.fade.idle() => self.go(Step::Ready),
            (Step::Ready, YES) => {
                // Confirming Truck Preference stores the brand in the profile (new-game.md 4.3).
                if let Some(p) = &self.created
                    && let Err(e) = p.set_brand(&self.choices.truck)
                {
                    eprintln!("ots menu: brand not saved: {e}");
                }
                crate::career_saves::on_truck_yes(&self.choices.hq_city); // C 2.1 steps 11-13: autosave, then autosave_job
                return Event::Done;
            }
            (Step::Quit, YES) => return Event::Quit,
            _ => {}
        }
        Event::None
    }

    /// Escape: HQ selection and Truck Preference ignore it; boxes close; the first page backs out.
    pub fn escape(&mut self) -> Event {
        match self.step {
            Step::Hq => Event::None,
            // R44 (firstjob-complete B): back closes the brand list when it is open, else it is not handled.
            Step::Truck => {
                if prefs::back_closes_list(self.brand_open) {
                    self.brand_list(false);
                }
                Event::None
            }
            Step::Settings => {
                self.go(Step::Driver);
                Event::None
            }
            Step::Connect => {
                if self.created.is_some() {
                    Event::Created
                } else {
                    Event::Cancel
                }
            }
            Step::Driver => match driver_escape(self.from_careers) {
                EscRoute::Careers => Event::BackCareers,
                EscRoute::QuitBox => {
                    self.go(Step::Quit);
                    Event::None
                }
            },
            Step::Quit => self.act(NO),
            Step::Notice => self.act(OK),
            Step::Ready => self.act(NO),
        }
    }

    /// Enter on the keyboard: the step's own confirm.
    pub fn enter(&mut self) -> Event {
        let id = match self.step {
            Step::Driver => NAME_CONTINUE,
            Step::Settings => CONFIRM,
            Step::Connect => CONNECT_LATER,
            Step::Notice => OK,
            Step::Hq => HQ_CONFIRM,
            Step::Truck => TRUCK_CONFIRM,
            Step::Ready | Step::Quit => YES,
        };
        self.act(id)
    }
}

fn frame(o: &mut Overlay, rect: [f32; 4], t: f32, c: [u8; 4]) {
    o.rect(rect[0], rect[1], rect[2], t, c);
    o.rect(rect[0], rect[1] + rect[3] - t, rect[2], t, c);
    o.rect(rect[0], rect[1], t, rect[3], c);
    o.rect(rect[0] + rect[2] - t, rect[1], t, rect[3], c);
}

/// Truck Preference list logic (firstjob-complete B 2.5, R41-R44, R53-R55).
pub mod prefs {
    /// R54: the base brand keys of ATS (`intnational` is SCS's own spelling of International).
    pub const BASE_BRANDS: [&str; 7] = ["freightliner", "intnational", "kenworth", "mack", "peterbilt", "volvo", "westernstar"];

    /// R53: a file's brand key is its name up to the first `_`.
    pub fn brand_key(stem: &str) -> &str {
        stem.split('_').next().unwrap_or("")
    }

    /// R53: ascending by brand key (bytes), within a key descending by value; swaps only on strict greater,
    /// so equal values keep file-listing order (a stable sort gives the same result).
    pub fn sort(mut entries: Vec<(String, u64)>) -> Vec<String> {
        entries.sort_by(|a, b| brand_key(&a.0).as_bytes().cmp(brand_key(&b.0).as_bytes()).then(b.1.cmp(&a.1)));
        entries.into_iter().map(|e| e.0).collect()
    }

    /// R54: the main list (base brands) and the extra group (any other brand key), each in sorted order.
    pub fn split(sorted: Vec<String>) -> (Vec<String>, Vec<String>) {
        sorted.into_iter().partition(|t| BASE_BRANDS.contains(&brand_key(t)))
    }

    /// R42: xorshift128 on 32-bit words.
    pub struct Xor128 {
        x: u32,
        y: u32,
        z: u32,
        w: u32,
    }

    impl Xor128 {
        pub fn new(seed: u32) -> Xor128 {
            let s = if seed == 0 { 0x2E35_D5FF } else { seed };
            Xor128 { x: s, y: s.wrapping_add(s >> 3), z: s.wrapping_add(s >> 5), w: s.wrapping_mul(129) }
        }

        /// One step; the index over `n` is `(w * n) >> 32`.
        pub fn index(&mut self, n: usize) -> usize {
            let t = self.x ^ (self.x << 11);
            (self.x, self.y, self.z) = (self.y, self.z, self.w);
            self.w = self.w ^ (self.w >> 19) ^ t ^ (t >> 8);
            ((u64::from(self.w) * n as u64) >> 32) as usize
        }
    }

    /// R43: the shown list: the main list read cyclically from the first truck of the drawn truck's brand, then the
    /// extra group. Returns the list and the current entry (drawn index minus that brand's first index).
    pub fn shown(main: &[String], extra: &[String], drawn: usize) -> (Vec<String>, usize) {
        if main.is_empty() {
            return (extra.to_vec(), 0);
        }
        let key = brand_key(&main[drawn.min(main.len() - 1)]);
        let first = main.iter().position(|t| brand_key(t) == key).unwrap_or(0);
        let mut list: Vec<String> = main[first..].iter().chain(main[..first].iter()).cloned().collect();
        list.extend(extra.iter().cloned());
        (list, drawn.saturating_sub(first))
    }

    /// R43: a new brand group wherever the key changes: (key, first index in the shown list).
    pub fn brands(shown: &[String]) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        for (i, t) in shown.iter().enumerate() {
            if out.last().is_none_or(|b| b.0 != brand_key(t)) {
                out.push((brand_key(t).to_string(), i));
            }
        }
        out
    }

    /// R44: back closes the brand list when it is open (true), else it is not handled (false).
    pub fn back_closes_list(brand_open: bool) -> bool {
        brand_open
    }

    /// R44: previous and next, wrapping.
    pub fn step(index: usize, dir: i32, n: usize) -> usize {
        if n == 0 { 0 } else { (index as i32 + dir).rem_euclid(n as i32) as usize }
    }

    /// R55: each fade lasts 0.3 s; the wait lasts at least 0.4 s and then until the model is loaded.
    pub const FADE_US: i64 = 300_000;
    pub const WAIT_US: i64 = 400_000;
    /// The longest piece of one frame's time [`Fade::advance`] feeds the state machine at once.
    pub const SLICE_US: i64 = 10_000;

    /// R55: the fade state machine. 0 idle, 1 fading out, 2 waiting for the model then fading in, 3 fading in.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Fade {
        pub state: u8,
        timer: i64,
    }

    impl Fade {
        /// Opening starts in state 2.
        pub fn open() -> Fade {
            Fade { state: 2, timer: 0 }
        }
        /// Every model change fades out first.
        pub fn change(&mut self) {
            *self = Fade { state: 1, timer: 0 };
        }
        /// One update of `dt` microseconds: out -> (swap at alpha 0) wait -> in -> idle. `loaded`: the model is ready.
        pub fn step(&mut self, dt: i64, loaded: bool) {
            self.timer += dt;
            let next = match self.state {
                1 if self.timer >= FADE_US => 2,
                2 if self.timer >= WAIT_US && loaded => 3,
                3 if self.timer >= FADE_US => 0,
                s => s,
            };
            if next != self.state {
                self.state = next;
                self.timer = 0;
            }
        }
        /// A long frame (a scripted `wait:MS` runs one frame after a sleep) crosses several phases: `dt` goes in as
        /// slices of at most [`SLICE_US`], so out, wait and in all complete when the time has really passed.
        pub fn advance(&mut self, mut dt: i64, loaded: bool) {
            loop {
                let slice = dt.min(SLICE_US);
                self.step(slice, loaded);
                dt -= slice;
                if dt <= 0 {
                    break;
                }
            }
        }
        #[allow(dead_code)] // drawn once a 3D model view exists (R55)
        /// The alpha of the black fader (widget 500): the timer progress, clamped to [0, 1].
        pub fn alpha(self) -> f32 {
            let p = (self.timer as f32 / FADE_US as f32).clamp(0.0, 1.0);
            match self.state {
                1 => p,
                2 => 1.0,
                3 => 1.0 - p,
                _ => 0.0,
            }
        }
        /// Arrows, Random and Confirm work only when idle.
        pub fn idle(self) -> bool {
            self.state == 0
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn v(s: &[&str]) -> Vec<String> {
            s.iter().map(|x| x.to_string()).collect()
        }

        /// firstjob-complete B 2.5, B77.
        #[test]
        fn worked_example_10_truck_order() {
            let sorted = sort(vec![("peterbilt_389".into(), 1), ("kenworth_w900".into(), 100), ("kenworth_t680_2022".into(), 200), ("intnational_lonestar".into(), 5), ("zz_odd".into(), 9), ("freightliner_cascadia".into(), 7)]);
            assert_eq!(sorted, v(&["freightliner_cascadia", "intnational_lonestar", "kenworth_t680_2022", "kenworth_w900", "peterbilt_389", "zz_odd"]));
            let (main, extra) = split(sorted);
            assert_eq!(main.len(), 5);
            assert_eq!(extra, v(&["zz_odd"]));
        }

        /// firstjob-complete B77.
        #[test]
        fn equal_values_keep_listing_order() {
            assert_eq!(sort(vec![("mack_b".into(), 3), ("mack_a".into(), 3)]), v(&["mack_b", "mack_a"]));
        }

        /// firstjob-complete B60, B63.
        #[test]
        fn worked_example_7_xorshift() {
            let g = Xor128::new(0x1234_5678);
            assert_eq!((g.x, g.y, g.z, g.w), (0x1234_5678, 0x147A_E147, 0x12C5_F92B, 0x2C5F_9278));
            let mut g = g;
            assert_eq!(g.index(12), 7);
            assert_eq!(g.w, 0x9C68_861D);
        }

        #[test]
        fn shown_list_starts_at_the_drawn_brand() {
            let main = v(&["f_1", "f_2", "k_1", "k_2", "k_3", "m_1"]);
            let (list, cur) = shown(&main, &[], 4);
            assert_eq!(list, v(&["k_1", "k_2", "k_3", "m_1", "f_1", "f_2"]));
            assert_eq!(cur, 2);
            assert_eq!(brands(&list), vec![("k".into(), 0), ("m".into(), 3), ("f".into(), 4)]);
        }

        /// firstjob-complete B62.
        #[test]
        fn back_closes_only_an_open_brand_list() {
            assert!(back_closes_list(true));
            assert!(!back_closes_list(false));
        }

        #[test]
        fn step_wraps_worked_example_8() {
            assert_eq!(step(0, -1, 12), 11);
            assert_eq!(step(11, 1, 12), 0);
        }

        /// firstjob-complete B71.
        #[test]
        fn fade_runs_0_3_s_out_0_4_s_wait_0_3_s_in() {
            let mut f = Fade::open();
            assert_eq!((f.state, f.alpha()), (2, 1.0));
            f.step(399_999, true);
            assert_eq!(f.state, 2, "the wait lasts at least 0.4 s");
            f.step(1, false);
            assert_eq!(f.state, 2, "and until the model is loaded");
            f.step(0, true);
            assert_eq!(f.state, 3);
            f.step(150_000, true);
            assert!((f.alpha() - 0.5).abs() < 1e-6);
            f.step(150_000, true);
            assert!(f.idle());
            f.change();
            assert_eq!(f.state, 1);
            f.step(299_999, true);
            assert_eq!(f.state, 1);
            f.step(1, true);
            assert_eq!(f.state, 2);
        }

        /// Scripted `--do wait:MS`: the page opens in the wait phase, one slept frame must reach idle so Truck Confirm
        /// (step 210) is accepted; before, one frame moved one phase and the click that followed was ignored.
        #[test]
        fn one_long_frame_crosses_every_phase_to_idle() {
            let mut f = Fade::open();
            f.advance(1_000_000, true);
            assert!(f.idle(), "0.4 s wait + 0.3 s in are over after 1 s: {f:?}");
            f.change();
            f.advance(1_000_000, true);
            assert!(f.idle(), "a model change: 0.3 out, 0.4 wait, 0.3 in");
            let mut g = Fade::open();
            g.advance(690_000, true);
            assert!(!g.idle(), "0.7 s is not over yet");
            g.advance(20_000, true);
            assert!(g.idle());
            let mut h = Fade::open();
            h.advance(5_000_000, false);
            assert_eq!(h.state, 2, "still waits for an unloaded model");
        }
    }
}

/// R6: the first free of `name`, `name1` .. `name999` among the existing names (byte-equal); `name999` when all clash.
pub fn free_name(base: &str, existing: &[String]) -> String {
    if base.is_empty() || !existing.iter().any(|e| e == base) {
        return base.to_string();
    }
    (1..=999).map(|n| format!("{base}{n}")).find(|c| !existing.iter().any(|e| e == c)).unwrap_or_else(|| format!("{base}999"))
}

/// R4: `(rand() * 2) >> 15`: 0 male, 1 female, even odds.
fn coin() -> bool {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos());
    ((n >> 7) & 0x7fff) * 2 >> 15 == 0
}

/// R14: which box a name clash shows: (title key, text key).
pub fn clash_box(cloud: bool) -> (&'static str, &'static str) {
    if cloud { ("warning", "steam_profile_already_exists") } else { ("confirmation_t", "profile_already_exists") }
}

/// R41, R53: the value of a `truck_desktop` file, the sum of the `price` of every accessory file it names.
fn truck_value(vfs: &Vfs, stem: &str) -> u64 {
    let Ok(bytes) = vfs.read(&format!("def/vehicle/truck_desktop/{stem}.sii")) else { return 0 };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("data_path:"))
        .filter_map(|p| vfs.read(p.trim().trim_matches('"').trim_start_matches('/')).ok())
        .filter_map(|b| String::from_utf8_lossy(&b).lines().find_map(|l| l.trim().strip_prefix("price:").and_then(|v| v.trim().parse::<u64>().ok())))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// firstjob-complete B 2.1.
    #[test]
    fn prefill_takes_the_first_free_suffix() {
        let have: Vec<String> = ["Trucker", "Trucker1"].iter().map(|s| s.to_string()).collect();
        assert_eq!(free_name("Trucker", &have), "Trucker2"); // worked example 3
        assert_eq!(free_name("Other", &have), "Other");
        let all: Vec<String> = std::iter::once("a".to_string()).chain((1..=999).map(|n| format!("a{n}"))).collect();
        assert_eq!(free_name("a", &all), "a999");
    }

    /// firstjob-complete B 2.1, B15.
    #[test]
    fn clash_boxes_have_the_stock_titles() {
        assert_eq!(clash_box(false), ("confirmation_t", "profile_already_exists"));
        assert_eq!(clash_box(true), ("warning", "steam_profile_already_exists"));
    }

    /// firstjob-complete B 2.1.
    #[test]
    fn gender_formula() {
        assert_eq!(40000u32 * 1 >> 15, 1); // rand 20000 -> female
        assert_eq!(32766u32 >> 15, 0);
    }
}

/// Layout and data numbers read from the game files: the face strip grid (R8), the truck package filter (R54)
/// and the description rows of Truck Preference (R58).
pub mod info {
    use super::{FACE_GAP, Vfs};
    use crate::ui::screen::Locale;

    /// R8: columns = floor((strip width + gap) / (tile width + gap)).
    pub fn columns(strip_width: f32, gap: f32, tile_width: f32) -> usize {
        (((strip_width + gap) / (tile_width + gap)).floor() as usize).max(1)
    }

    fn number(block: &str, key: &str) -> Option<f32> {
        block.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':')?.trim().parse().ok())
    }

    /// The columns and the tile pitch of the face strip: the width of portal 1300 of `profile_create.sii` and the
    /// width of the template `btn.profile.avatar` (the stock layout gives 1326 and 186, so 7 columns).
    pub fn face_grid(vfs: &Vfs) -> (usize, f32) {
        let read = |p: &str| vfs.read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let layout = read("/ui/profile_create.sii");
        let strip = layout.split("\n}").find(|b| b.contains("\n id: 1300\n")).and_then(|b| Some(number(b, "coords_r")? - number(b, "coords_l")?));
        let template = read("/ui/template/button.sii");
        let tile = template.split_once("btn.profile.avatar").and_then(|(_, rest)| number(rest.split("\n}").next()?, "width"));
        match (strip, tile) {
            (Some(s), Some(t)) => (columns(s, FACE_GAP, t), t + FACE_GAP),
            _ => (7, 190.0),
        }
    }

    /// R54: the package a truck file lives in: `dlc_<file name>.scs`, the International files spelled
    /// `international_*` in the package name.
    pub fn package_name(stem: &str) -> String {
        format!("dlc_{}.scs", stem.replacen("intnational", "international", 1))
    }

    /// R54: a truck is listed exactly when its own package is mounted; there is no brand rule. (A truck file that
    /// sits in a base archive or a mounted folder counts as available.)
    pub fn package_available(vfs: &Vfs, stem: &str) -> bool {
        let want = package_name(stem);
        if vfs.archive_names().iter().any(|a| a.eq_ignore_ascii_case(&want)) {
            return true;
        }
        vfs.archive_of(&format!("/def/vehicle/truck_desktop/{stem}.sii")).is_some_and(|a| !a.to_ascii_lowercase().starts_with("dlc_"))
    }

    /// R58: the fuel tank text: litres `n` by `g_gallon` (1 US, 2 imperial, else litres), truncated to an integer.
    pub fn tank_value(litres: f64, gallon: u32) -> (i64, &'static str) {
        tank_amount(litres, gallon, false)
    }

    /// The tank row value and unit key: an electric truck shows its capacity as kWh, unconverted (spec B question 11).
    pub fn tank_amount(litres: f64, gallon: u32, electric: bool) -> (i64, &'static str) {
        if electric {
            return (litres as i64, "@@kwh@@");
        }
        match gallon {
            1 => ((litres * 0.264_172_05) as i64, "@@gal@@"),
            2 => ((litres * 0.219_969_15) as i64, "@@gal@@"),
            _ => (litres as i64, "@@unit_l@@"),
        }
    }

    pub fn tank_text(litres: f64, gallon: u32, electric: bool, locale: &Locale) -> String {
        let (n, unit) = tank_amount(litres, gallon, electric);
        locale.expand(&format!("{n} {unit}"))
    }

    /// The `data_path` of each accessory unit of a `truck_desktop` file, by class (the unit name after the dot).
    fn accessories(text: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut class = String::new();
        for l in text.lines() {
            let l = l.trim();
            if let Some((head, name)) = l.split_once(" : .") {
                if head.starts_with("vehicle") {
                    class = name.trim_end_matches('{').trim().to_string();
                }
            } else if let Some(p) = l.strip_prefix("data_path:") {
                out.push((class.clone(), p.trim().trim_matches('"').to_string()));
            }
        }
        out
    }

    /// `@@key@@` of the accessory strings (`/locale/en_us/accessories.sui`, which the shared locale does not load).
    fn accessory_text(vfs: &Vfs, s: &str) -> String {
        let Ok(bytes) = vfs.read("locale/en_us/accessories.sui") else { return s.to_string() };
        let text = String::from_utf8_lossy(&bytes);
        let quoted = |l: &str, k: &str| Some(l.trim().strip_prefix(k)?.strip_prefix(':')?.trim().trim_matches('"').to_string());
        let (mut keys, mut vals) = (Vec::new(), Vec::new());
        for l in text.lines() {
            if let Some(k) = quoted(l, "key[]") {
                keys.push(k);
            } else if let Some(v) = quoted(l, "val[]") {
                vals.push(v);
            }
        }
        let mut out = s.to_string();
        for (k, v) in keys.iter().zip(vals.iter()) {
            let tag = format!("@@{k}@@");
            let v = &v.replace("\\\"", "\"");
            if out.contains(&tag) {
                out = out.replace(&tag, v);
            }
        }
        out
    }

    fn value(text: &str, key: &str) -> Option<String> {
        text.lines().find_map(|l| Some(l.trim().strip_prefix(key)?.strip_prefix(':')?.split('#').next()?.trim().trim_matches('"').to_string()))
    }

    fn list(text: &str, key: &str) -> Vec<String> {
        let k = format!("{key}[]");
        text.lines().filter_map(|l| Some(l.trim().strip_prefix(&k)?.strip_prefix(':')?.trim().trim_matches('"').to_string())).collect()
    }

    /// R58: the eight values `%0`..`%7` of widget 110, from the accessory files the unit names. Every stock screen
    /// measured shows Left-hand (the file field behind the steering side was not identified).
    pub fn rows(vfs: &Vfs, locale: &Locale, stem: &str, gallon: u32) -> Vec<String> {
        let Ok(bytes) = vfs.read(&format!("def/vehicle/truck_desktop/{stem}.sii")) else { return vec![String::new(); 8] };
        let files: Vec<(String, String)> = accessories(&String::from_utf8_lossy(&bytes))
            .into_iter()
            .filter_map(|(c, p)| Some((c, String::from_utf8_lossy(&vfs.read(p.trim_start_matches('/')).ok()?).into_owned())))
            .collect();
        let of = |class: &str| files.iter().find(|(c, _)| c == class).map(|(_, t)| t.as_str()).unwrap_or("");
        let nth = |v: Vec<String>, i: usize| v.get(i).cloned().unwrap_or_default();
        let engine = of("engine");
        let torque = [nth(list(engine, "info"), 1), nth(list(engine, "info"), 2)].join(" / ");
        // The chassis tank_size, replaced by the sum of fuel_tank_size over the fuel-tank accessories when that is > 0.
        let mut litres: f64 = value(of("chassis"), "tank_size").and_then(|v| v.parse().ok()).unwrap_or(0.0);
        let sum: f64 = files.iter().filter_map(|(_, t)| value(t, "fuel_tank_size")?.parse::<f64>().ok()).sum();
        if sum > 0.0 {
            litres = sum;
        }
        vec![
            nth(list(of("data"), "info"), 1),
            nth(list(of("chassis"), "info"), 0),
            value(of("cabin"), "name").unwrap_or_default(),
            "@@td_info_steering_left@@".to_string(),
            nth(list(engine, "info"), 0),
            torque,
            value(of("transmission"), "name").unwrap_or_default(),
            tank_text(litres, gallon, value(engine, "type").as_deref() == Some("electric"), locale),
        ]
        .into_iter()
        .map(|s| locale.expand(&accessory_text(vfs, &s)))
        .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// firstjob-complete B 2.1, B8.
        #[test]
        fn face_columns_follow_the_layout_widths() {
            assert_eq!(columns(1326.0, 4.0, 186.0), 7); // floor(1330 / 190)
            assert_eq!(columns(1326.0, 4.0, 200.0), 6);
            assert_eq!(columns(10.0, 4.0, 186.0), 1);
        }

        /// firstjob-complete B 2.5.
        #[test]
        fn tank_1041_litres_is_275_gal() {
            assert_eq!(tank_value(1041.0, 1).0, 275);
            assert_eq!(tank_value(1041.0, 0).0, 1041);
            assert_eq!(tank_value(1041.0, 2).0, 228);
            assert_eq!(tank_amount(565.0, 1, true), (565, "@@kwh@@"));
            assert_eq!(tank_amount(565.0, 2, true), (565, "@@kwh@@"));
        }

        /// firstjob-complete B 2.5.
        #[test]
        fn packages_are_per_truck() {
            assert_eq!(package_name("kenworth_w900"), "dlc_kenworth_w900.scs");
            assert_eq!(package_name("intnational_lonestar"), "dlc_international_lonestar.scs");
        }

        /// firstjob-complete B 2.5.
        #[test]
        fn accessory_classes_and_fields_parse() {
            let t = "SiiNunit\n{\nvehicle : .truck\n{\n\taccessories[]: .data\n}\n\nvehicle_accessory : .data {\n\tdata_path: \"/def/a/data.sii\"\n}\n\nvehicle_addon_accessory : .tank {\n\tdata_path: \"/def/a/tank.sii\"\n}\n}\n";
            assert_eq!(accessories(t), vec![("data".to_string(), "/def/a/data.sii".to_string()), ("tank".to_string(), "/def/a/tank.sii".to_string())]);
            assert_eq!(value("\tfuel_tank_size: 1041.0\n", "fuel_tank_size").as_deref(), Some("1041.0"));
            assert_eq!(list("\tinfo[]: \"a\"\n\tinfo[]: \"b\"\n", "info"), vec!["a", "b"]);
        }
    }
}

#[cfg(test)]
mod escape_tests {
    use super::*;

    /// R20: Esc on page 1 returns to Career Selection when the form came from button 101; on the first-run form (start-up check
    /// or last profile deleted) there is no return screen, so Esc opens the quit box.
    /// firstjob-complete B18.
    #[test]
    fn page_one_escape_follows_the_return_screen() {
        assert_eq!(driver_escape(true), EscRoute::Careers);
        assert_eq!(driver_escape(false), EscRoute::QuitBox);
    }
}
