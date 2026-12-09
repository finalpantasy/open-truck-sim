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

/// What a click or key did to the wizard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// Back out to the main menu.
    Cancel,
    /// Quit the program.
    Quit,
    /// The profile was written and the connectivity page is done: back to the title screen.
    Created,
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
const FACE_STEP: f32 = 190.0;
const FACE_COLUMNS: usize = 7;
const FACE_ROWS: usize = 3;
/// The face on the profile card of the settings page.
const CARD_FACE: [f32; 3] = [635.0, 544.0, 170.0];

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
    cities: Vec<String>,
    hq_map: HqMap,
    trucks: Vec<String>,
    main_trucks: Vec<String>,
    extra_trucks: Vec<String>,
    rng: prefs::Xor128,
    brands: Vec<(String, usize)>,
    brand_open: bool,
    fade: prefs::Fade,
    /// R7: the Steam Cloud box (2201), checked at the start.
    cloud: bool,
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
}

fn title_case(token: &str) -> String {
    token.split(['_', '.']).map(|w| w.chars().next().map(|c| c.to_uppercase().collect::<String>() + &w[c.len_utf8()..]).unwrap_or_default()).collect::<Vec<_>>().join(" ")
}

impl Wizard {
    pub fn new(vfs: &std::sync::Arc<Vfs>, game: PathBuf, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer, profiles: Option<PathBuf>) -> anyhow::Result<Wizard> {
        crate::career_saves::install(vfs);
        let (locale, templates) = (Locale::load(vfs), Templates::load(vfs));
        let load = |p: &str, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer| Screen::load(vfs, p, assets, &locale, &templates, o, r);

        let mut create = load("/ui/profile_create.sii", assets, o, r)?;
        // The scan page and the mod manager links (the mod manager opens from the title screen).
        create.hide_ids(&[4001, 1950, 2950, 29, 900]);
        // The droplists' popup lists start closed.
        for name in ["_nameless.2fe.eff0", "_nameless._.ui.comp.list"] {
            create.show_under(name, false);
        }
        create.add_text(vfs, assets, &locale, o, r, NAME_TEXT, "txt.normal.left", &[""], [583.0, 873.0, 770.0, 740.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, MALE_B, "btn.normal", "<img src=/material/ui/male_icon.mat>", [610.0, 715.0, 700.0, 665.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, FEMALE_B, "btn.normal", "<img src=/material/ui/female_icon.mat>", [725.0, 830.0, 700.0, 665.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, EDIT_DRIVER_B, "btn.normal", "@@change_avatar@@", [308.0, 715.0, 67.0, 37.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, CONFIRM_B, "btn.normal", "@@confirm@@", [725.0, 1132.0, 67.0, 37.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, LANGUAGE_B, "btn.normal", "en_us", [868.0, 1141.0, 229.0, 199.0], 30);
        create.add_button(vfs, assets, &locale, &templates, o, r, MAP_B, "btn.normal", "usa", [868.0, 1141.0, 149.0, 119.0], 30);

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
        create.add_button(vfs, assets, &locale, &templates, o, r, BACK, "btn.normal", "@@back@@", [40.0, 240.0, 67.0, 37.0], 60);

        let (files, _) = vfs.list("/def/city");
        let mut cities: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".sui")).filter(|c| !c.starts_with("common")).map(str::to_string).collect();
        cities.sort();
        // The 19 trucks of Truck Preference are the files of `/def/vehicle/truck_desktop/` (spec 4.3).
        let (files, _) = vfs.list("/def/vehicle/truck_desktop");
        let trucks: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".sii")).map(str::to_string).collect();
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
            cities,
            hq_map,
            trucks,
            main_trucks,
            extra_trucks,
            rng,
            brands,
            brand_open: false,
            fade: prefs::Fade::open(),
            cloud: true,
            maps,
            prefilled: false,
            city: 0,
            truck_at,
            notice: (String::new(), String::new(), Step::Driver),
            behind: Step::Driver,
            locale,
        };
        w.begin_new(false);
        Ok(w)
    }

    /// Lists the faces of the chosen gender (`faces.female` is the driver-name table of the language).
    fn refresh_strip(&mut self) {
        let male = self.choices.male;
        self.strip = (0..self.faces.ids.len()).filter(|&p| self.faces.female[p] != male).collect();
        self.scroll = 0;
        if self.choices.face.is_some_and(|f| !self.strip.iter().any(|&p| self.faces.ids[p] == f)) {
            self.choices.face = None;
        }
    }

    /// New Career, from page 1.
    /// Whether this is the first-run form (no profile existed).
    pub fn is_first(&self) -> bool {
        self.first
    }

    pub fn begin_new(&mut self, first: bool) {
        self.first = first;
        // R4: a coin flip per form; R6: the platform user name, the first free of name, name1 .. name999.
        self.choices = NewCareer { male: coin(), ..NewCareer::default() };
        let user: String = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default().chars().take(NAME_LIMIT).collect();
        let have: Vec<String> = self.profiles.as_deref().map(Profile::list).unwrap_or_default().into_iter().map(|p| p.name).collect();
        self.choices.name = free_name(&user, &have);
        self.prefilled = !self.choices.name.is_empty();
        self.cloud = true;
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
            let last = self.strip.len().div_ceil(FACE_COLUMNS).saturating_sub(FACE_ROWS);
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
            Step::Truck => self.truck_at = step(self.truck_at, self.trucks.len()),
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
        self.fade.step(true); // R55: no 3D model yet, so it is loaded at once
        if self.step == Step::Hq
            && let Some(t) = self.hq_map.tick(at, drag)
        {
            self.pick_city(&t);
        }
    }

    /// Scripted pictures: picks the face at `index` of the strip.
    pub fn pick_face(&mut self, index: usize) {
        self.choices.face = self.strip.get(index).map(|&p| self.faces.ids[p]);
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
            for col in 0..FACE_COLUMNS {
                let (x, y) = (FACE_LEFT + col as f32 * FACE_STEP, FACE_TOP - row as f32 * FACE_STEP);
                let index = (self.scroll + row) * FACE_COLUMNS + col;
                if at[0] >= x && at[0] < x + FACE_SIZE && at[1] <= y && at[1] > y - FACE_SIZE && index < self.strip.len() {
                    self.choices.face = Some(self.faces.ids[self.strip[index]]);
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
                for row in 0..FACE_ROWS {
                    for col in 0..FACE_COLUMNS {
                        let index = (self.scroll + row) * FACE_COLUMNS + col;
                        let Some(&pos) = self.strip.get(index) else { return };
                        let id = self.faces.ids[pos];
                        let (x, y) = (FACE_LEFT + col as f32 * FACE_STEP, FACE_TOP - row as f32 * FACE_STEP);
                        let rect = fit.rect([x, x + FACE_SIZE, y, y - FACE_SIZE]);
                        o.rect(rect[0], rect[1], rect[2], rect[3], [58, 58, 58, 255]);
                        self.faces.draw(o, pos, rect);
                        if self.choices.face == Some(id) {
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
                if let Some(index) = self.choices.face.and_then(|f| self.faces.ids.iter().position(|&i| i == f)) {
                    let [x, y, s] = CARD_FACE;
                    self.faces.draw(o, index, fit.rect([x, x + s, y, y - s]));
                }
            }
            _ => {}
        }
    }

    fn sync(&mut self) {
        let city = self.cities.get(self.city).map(|c| self.locale.get(c).map_or_else(|| title_case(c), str::to_string)).unwrap_or_default();
        let truck = self.trucks.get(self.truck_at).map(|t| title_case(t)).unwrap_or_default();
        self.choices.hq_city = self.cities.get(self.city).cloned().unwrap_or_default();
        self.choices.truck = self.trucks.get(self.truck_at).cloned().unwrap_or_default();
        let name = if self.choices.name.is_empty() { self.text("enter_name_default", "Type...") } else { format!("{}_", self.choices.name) };
        self.create.set_label(NAME_TEXT, &name);
        self.create.set_label(CARD_NAME, &self.choices.name);
        self.hq.set_label(HQ_TEXT, &city);
        self.truck.set_label(TRUCK_TEXT, &truck);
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
        // The back button shows on the driver page only (the settings page has Edit Driver).
        self.create.show(BACK, step == Step::Driver);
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
        if id == BACK || id == BOX_CLOSE || id == NO {
            match self.step {
                Step::Driver => return Event::Cancel,
                Step::Notice => {
                    let next = self.notice.2;
                    self.go(next);
                }
                Step::Hq => return Event::Cancel,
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
            (Step::Truck, TRUCK_RANDOM) if self.brand_open => {}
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
                if first != self.truck_at {
                    self.truck_at = first;
                    self.fade.change();
                }
                self.brand_list(false);
            }
            (Step::Truck, TRUCK_CONFIRM) => self.go(Step::Ready),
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
            Step::Hq | Step::Truck => Event::None,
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
            Step::Driver if self.first => {
                self.go(Step::Quit);
                Event::None
            }
            Step::Driver => self.act(BACK),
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

    /// R44: previous and next, wrapping.
    pub fn step(index: usize, dir: i32, n: usize) -> usize {
        if n == 0 { 0 } else { (index as i32 + dir).rem_euclid(n as i32) as usize }
    }

    /// R55: the fade state machine. 0 idle, 1 fading out, 2 waiting for the model then fading in, 3 fading in.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Fade(pub u8);

    impl Fade {
        /// Opening starts in state 2.
        pub fn open() -> Fade {
            Fade(2)
        }
        /// Every model change fades out first.
        pub fn change(&mut self) {
            self.0 = 1;
        }
        /// One update: out -> (swap at alpha 0) wait -> in -> idle. `loaded`: the new model is ready.
        pub fn step(&mut self, loaded: bool) {
            self.0 = match self.0 {
                1 => 2,
                2 if loaded => 3,
                3 => 0,
                s => s,
            };
        }
        /// Arrows, Random and Confirm work only when idle.
        pub fn idle(self) -> bool {
            self.0 == 0
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn v(s: &[&str]) -> Vec<String> {
            s.iter().map(|x| x.to_string()).collect()
        }

        #[test]
        fn worked_example_10_truck_order() {
            let sorted = sort(vec![("peterbilt_389".into(), 1), ("kenworth_w900".into(), 100), ("kenworth_t680_2022".into(), 200), ("intnational_lonestar".into(), 5), ("zz_odd".into(), 9), ("freightliner_cascadia".into(), 7)]);
            assert_eq!(sorted, v(&["freightliner_cascadia", "intnational_lonestar", "kenworth_t680_2022", "kenworth_w900", "peterbilt_389", "zz_odd"]));
            let (main, extra) = split(sorted);
            assert_eq!(main.len(), 5);
            assert_eq!(extra, v(&["zz_odd"]));
        }

        #[test]
        fn equal_values_keep_listing_order() {
            assert_eq!(sort(vec![("mack_b".into(), 3), ("mack_a".into(), 3)]), v(&["mack_b", "mack_a"]));
        }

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

        #[test]
        fn step_wraps_worked_example_8() {
            assert_eq!(step(0, -1, 12), 11);
            assert_eq!(step(11, 1, 12), 0);
        }

        #[test]
        fn fade_gates_until_the_model_is_in() {
            let mut f = Fade::open();
            assert!(!f.idle());
            f.step(false);
            assert_eq!(f.0, 2);
            f.step(true);
            f.step(true);
            assert!(f.idle());
            f.change();
            assert!(!f.idle());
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

    #[test]
    fn prefill_takes_the_first_free_suffix() {
        let have: Vec<String> = ["Trucker", "Trucker1"].iter().map(|s| s.to_string()).collect();
        assert_eq!(free_name("Trucker", &have), "Trucker2"); // worked example 3
        assert_eq!(free_name("Other", &have), "Other");
        let all: Vec<String> = std::iter::once("a".to_string()).chain((1..=999).map(|n| format!("a{n}"))).collect();
        assert_eq!(free_name("a", &all), "a999");
    }

    #[test]
    fn clash_boxes_have_the_stock_titles() {
        assert_eq!(clash_box(false), ("confirmation_t", "profile_already_exists"));
        assert_eq!(clash_box(true), ("warning", "steam_profile_already_exists"));
    }

    #[test]
    fn gender_formula() {
        assert_eq!(40000u32 * 1 >> 15, 1); // rand 20000 -> female
        assert_eq!(32766u32 >> 15, 0);
    }
}
