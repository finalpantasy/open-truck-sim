//! Career Selection (`/ui/profile_select.sii`, firstjob-complete.md A 3): item 0 is the "+" tile, items 1..n the profiles
//! (current first, then newest `save_time`), five items to a page, one row of 230 x 300 tiles centered on the portal.
//! Group 100 (New Career) or 200 (Edit, Select, Delete) follows the selection; the selected card draws its `s` state.
//! Arrows 380 / 390 step the page with wrap; previous / next keys move the selection. Delete asks first (A 3.6), then
//! removes the profile folder (A 3.7).

use std::collections::HashMap;
use std::path::PathBuf;

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;
use wts_save::profile::Profile;

use super::Assets;
use super::msgbox;
use super::profile_rules as rules;
use super::screen::{ButtonLook, Locale, Screen, Templates};

const PREV: i32 = 380;
const NEXT: i32 = 390;
const CREATE: i32 = 101;
const DELETE: i32 = 201;
const EDIT: i32 = 203;
const SELECT: i32 = 202;
const BACK: i32 = 9001;
/// The five tiles of a page: 10000..10004 (stock numbers its items 10000 + index; ours is the slot on the page).
const CARD: i32 = 10000;
/// The online-info row above each card (stock: 20000 + index).
const INFO: i32 = 20000;
/// The invalid overlays over the five tiles (A 3.5; the code only switches each on or off).
const INVALID: i32 = 30000;
/// Page row 310 (A 3.6): 19 fixed slots, ids 250..268, each 16 x 32 units, 3 apart, centered in x 540..900, y 266..298.
const SLOT: i32 = 250;
pub const SLOTS: usize = 19;
const SLOT_W: f32 = 16.0;
const SLOT_GAP: f32 = 3.0;
const ROW_LEFT: f32 = 541.0;
const ROW_TOP: f32 = 298.0;
const ROW_BOTTOM: f32 = 266.0;

/// The first slot holding a page square: floor((19 - pages) / 2), 0-based (A 3.6: 2 pages -> the 9th and 10th slot).
pub fn first_slot(pages: usize) -> usize {
    SLOTS.saturating_sub(pages) / 2
}

/// Left edge (design units) of slot `k`.
pub fn slot_left(k: usize) -> f32 {
    ROW_LEFT + k as f32 * (SLOT_W + SLOT_GAP)
}
/// The copy of the card inside the delete box.
const BOX_CARD: i32 = 9810;
/// The online-info row sits at the top of the portal, 26 units high (A 3.2.1).
const INFO_H: f32 = 26.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    None,
    Back,
    Create,
    /// The profile at this index of [`Careers::profiles`].
    Select(usize),
    /// Edit Career (outside this lane): the profile's index.
    Edit(usize),
    /// Delete confirmed for the profile at this index.
    Delete(usize),
}

/// What the cards need from the game's data (A 3.5).
pub struct Facts {
    pub level_xp: Vec<u32>,
    pub level_names: Vec<(u32, String)>,
    /// `g_mph`: miles when true, kilometers when false.
    pub mph: bool,
}

/// A card text waiting for [`Careers::apply`]: the pictures in it load when the text is set.
enum Pending {
    Card { id: i32, new: bool, selected: bool, value: String },
    Info { id: i32, icons: String, mods: String },
    Page { id: i32, current: bool },
    Box { values: [String; 6] },
}

pub struct Careers {
    base: Screen,
    boxes: Screen,
    /// The sorted list (A 3.2): the profile of item `i` is `profiles[i - 1]`.
    pub profiles: Vec<Profile>,
    /// The selected item, 0 the "+" tile.
    pub item: usize,
    /// The page shown; the arrows change it without moving the selection (A 3.6).
    pub page: usize,
    confirming: Option<usize>,
    pending: Vec<Pending>,
    facts: Facts,
    words: Words,
}

struct Words {
    level: String,
    mi: String,
    km: String,
    sep: String,
    na: String,
    names: Vec<(u32, String)>,
    remove: String,
}

impl Careers {
    /// `current` is C (the profile the title screen has), `remembered` the name set by Select or Edit.
    #[allow(clippy::too_many_arguments)]
    pub fn new(vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer, mut profiles: Vec<Profile>, current: Option<PathBuf>, remembered: Option<&str>, facts: Facts) -> anyhow::Result<Careers> {
        let mut base = Screen::load(vfs, "/ui/profile_select.sii", assets, locale, templates, o, r)?;
        rules::list_order(&mut profiles);
        rules::card_sort(&mut profiles, current.as_deref());
        for k in 0..rules::PER_PAGE as i32 {
            base.add_button(vfs, assets, locale, templates, o, r, CARD + k, "btn.profile.slot", "", [0.0, rules::TILE_W, rules::PORTAL[3] + rules::TILE_H, rules::PORTAL[3]], 20);
            base.add_text(vfs, assets, locale, o, r, INFO + k, "txt.profile.online.info", &["", ""], [0.0, rules::TILE_W, rules::PORTAL[2], rules::PORTAL[2] - INFO_H], 20);
        }
        for k in 0..rules::PER_PAGE as i32 {
            base.add_button(vfs, assets, locale, templates, o, r, INVALID + k, "btn.profile.slot.invalid", "", [0.0, rules::TILE_W, rules::PORTAL[3] + rules::TILE_H, rules::PORTAL[3]], 21);
        }
        for k in 0..SLOTS {
            let x = slot_left(k);
            let pt = page_templates(templates, false);
            base.add_button(vfs, assets, locale, &pt, o, r, SLOT + k as i32, "btn.page", "", [x, x + SLOT_W, ROW_TOP, ROW_BOTTOM], 20);
        }
        base.add_button(vfs, assets, locale, templates, o, r, BACK, "btn.normal", "@@back@@", [40.0, 240.0, 67.0, 37.0], 60);

        // The delete box (A 3.6): the message box stretched to 620 x 477.5 units, the card copy, Yes and No.
        let mut boxes = Screen::load(vfs, "/ui/message_box.sii", assets, locale, templates, o, r)?;
        for (id, c) in [(1, [410.0, 1030.0, 690.0, 212.5]), (msgbox::TITLE, [450.0, 990.0, 682.0, 650.0]), (msgbox::CLOSE, [995.0, 1025.0, 686.0, 656.0])] {
            if let Some(i) = boxes.item_mut(id) {
                i.coords = c;
            }
        }
        boxes.set_label(msgbox::TITLE, &locale.expand("@@confirmation_t@@"));
        boxes.add_text(vfs, assets, locale, o, r, BOX_CARD, "txt.msgbox.profile.slot", &["", "", "", "", "", ""], [605.0, 835.0, 630.0, 250.0], 30);
        boxes.add_button(vfs, assets, locale, templates, o, r, msgbox::YES, "btn.normal", "@@yes@@", [595.0, 695.0, 261.25, 231.25], 30);
        boxes.add_button(vfs, assets, locale, templates, o, r, msgbox::NO, "btn.normal", "@@no@@", [745.0, 845.0, 261.25, 231.25], 30);

        let words = Words { level: locale.get("profile_level").unwrap_or("Level").to_string(), mi: locale.get("mi").unwrap_or("mi").to_string(), km: locale.get("km").unwrap_or("km").to_string(), sep: locale.get("dg").unwrap_or(",").to_string(), na: locale.get("na").unwrap_or("N / A").to_string(), names: facts.level_names.iter().map(|(l, n)| (*l, locale.expand(n))).collect(), remove: locale.expand("@@wanna_remove_profile@@") };
        let item = rules::initial_selection(&profiles, current.as_deref(), remembered);
        let page = rules::page_of(item);
        let mut c = Careers { base, boxes, profiles, item, page, confirming: None, pending: Vec::new(), facts, words };
        c.sync();
        Ok(c)
    }

    /// The screen that is up: the delete box while it is open, else the cards.
    pub fn screen(&self) -> &Screen {
        if self.confirming.is_some() { &self.boxes } else { &self.base }
    }

    /// The cards under the delete box (drawn dimmed).
    pub fn behind(&self) -> Option<&Screen> {
        self.confirming.is_some().then_some(&self.base)
    }

    /// Writes the waiting card texts into the screen; the front end calls it each frame (the card pictures load here).
    #[allow(clippy::too_many_arguments)]
    pub fn apply(&mut self, vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer) {
        for p in std::mem::take(&mut self.pending) {
            match p {
                Pending::Card { id, new, selected, value } => {
                    let name = if new { "btn.profile.slot.new" } else { "btn.profile.slot" };
                    let Some(look) = templates.buttons.get(name) else { continue };
                    // The selected card simply draws its `s` state (A 3.2.1): the normal look is the selected one.
                    let mut shown: ButtonLook = look.clone();
                    if selected {
                        shown.n = shown.s.clone();
                    }
                    let t = Templates { buttons: HashMap::from([("card".to_string(), shown)]) };
                    self.base.set_card(vfs, assets, locale, &t, o, r, id, "card", &value);
                }
                Pending::Page { id, current } => {
                    let Some(look) = templates.buttons.get("btn.page") else { continue };
                    let t = Templates { buttons: HashMap::from([("page".to_string(), page_look(look, current))]) };
                    self.base.set_card(vfs, assets, locale, &t, o, r, id, "page", "");
                }
                Pending::Info { id, icons, mods } => self.base.set_value(vfs, assets, o, r, id, &[&icons, &mods]),
                Pending::Box { values } => {
                    let v: Vec<&str> = values.iter().map(String::as_str).collect();
                    self.boxes.set_value(vfs, assets, o, r, BOX_CARD, &v);
                }
            }
        }
    }

    fn item_count(&self) -> usize {
        self.profiles.len() + 1
    }

    /// The card values of profile `p` (A 3.5): name, face, "Level N", level name, distance.
    fn card_values(&self, p: &Profile) -> [String; 5] {
        let (level, name) = if self.facts.level_xp.is_empty() {
            (0, self.words.na.clone())
        } else {
            let (level, _) = rules::level_progress(&self.facts.level_xp, p.experience);
            (level, rules::level_name(&self.words.names, level).to_string())
        };
        let unit = if self.facts.mph { &self.words.mi } else { &self.words.km };
        [p.name.clone(), rules::avatar(&p.face), format!("{} {level}", self.words.level), name, rules::distance_text(p.distance_km, self.facts.mph, &self.words.sep, unit)]
    }

    /// Re-reads the page, the groups and the arrows after the list or the selection changed (A 3.2 step 4, 3.4).
    pub fn sync(&mut self) {
        let n = self.profiles.len();
        let pages = rules::pages(n);
        self.page = self.page.min(pages.saturating_sub(1));
        self.pending.clear();
        for k in 0..rules::PER_PAGE {
            let item = self.page * rules::PER_PAGE + k;
            let shown = item < self.item_count();
            let x = rules::tile_left(n, k);
            for (id, bottom_top) in [(CARD + k as i32, None), (INFO + k as i32, Some(()))] {
                if let Some(i) = self.base.item_mut(id) {
                    i.visible = shown && (bottom_top.is_none() || item > 0);
                    i.coords[0] = x;
                    i.coords[1] = x + rules::TILE_W;
                }
            }
            if let Some(i) = self.base.item_mut(INVALID + k as i32) {
                i.coords[0] = x;
                i.coords[1] = x + rules::TILE_W;
                i.visible = shown && item > 0 && self.profiles.get(item - 1).is_some_and(rules::invalid);
            }
            if !shown {
                continue;
            }
            let selected = item == self.item;
            if item == 0 {
                self.pending.push(Pending::Card { id: CARD + k as i32, new: true, selected, value: String::new() });
            } else if let Some(p) = self.profiles.get(item - 1) {
                let v = self.card_values(p);
                self.pending.push(Pending::Card { id: CARD + k as i32, new: false, selected, value: v.join("|") });
                let on = |b: bool| rules::icon_color(b);
                // The cloud (state 4, Steam cloud) is never on here: our profiles are plain folders.
                let icon = |name: &str, c: &str| format!("<img src=/material/ui/icon/{name}.mat color={c} width=20 height=20>");
                let icons = [icon("ico_globe", on(!p.online_user_name.is_empty())), icon("ico_cloud", on(false)), icon("ico_mod_manager", on(p.active_mods != 0))].join("<offset hshift=8>");
                let mods = if p.active_mods != 0 { p.active_mods.to_string() } else { String::new() };
                self.pending.push(Pending::Info { id: INFO + k as i32, icons, mods });
            }
        }
        let (new, profile, edit) = rules::groups(&self.profiles, self.item);
        self.base.show(CREATE, new);
        for id in [SELECT, DELETE, EDIT] {
            self.base.show(id, profile);
        }
        if let Some(i) = self.base.item_mut(EDIT) {
            i.enabled = edit;
        }
        for id in [PREV, NEXT] {
            self.base.show(id, pages > 1);
        }
        let first = first_slot(pages);
        for k in 0..SLOTS {
            let page = k >= first && k < first + pages;
            let id = SLOT + k as i32;
            self.base.show(id, pages > 1);
            if let Some(i) = self.base.item_mut(id) {
                i.enabled = page;
            }
            if page {
                self.pending.push(Pending::Page { id, current: k - first == self.page });
            }
        }
        if let Some(p) = self.confirming.and_then(|i| self.profiles.get(i)) {
            let v = self.card_values(p);
            self.pending.push(Pending::Box { values: [v[0].clone(), v[1].clone(), v[2].clone(), v[3].clone(), v[4].clone(), self.words.remove.clone()] });
        }
    }

    /// Previous / next over all n + 1 items, with wrap (A 3.6 keys); the page follows the selection.
    pub fn arrow(&mut self, dir: i32) {
        if self.confirming.is_some() {
            return;
        }
        let n = self.item_count() as i32;
        self.item = (self.item as i32 + dir).rem_euclid(n) as usize;
        self.page = rules::page_of(self.item);
        self.sync();
    }

    /// The page arrows and the wheel (A 3.6): both wrap; the selection stays.
    pub fn page_step(&mut self, dir: i32) {
        if self.confirming.is_some() {
            return;
        }
        self.page = rules::page_step(self.page, rules::pages(self.profiles.len()), dir);
        self.sync();
    }

    /// The profile card was deleted from disk: remove it, keep the slot, move back one when it was the last (A 3.7).
    /// True when no profile is left (then New Career opens in its first form).
    pub fn remove(&mut self, index: usize) -> bool {
        if index < self.profiles.len() {
            self.profiles.remove(index);
        }
        self.item = rules::after_delete(self.item, self.profiles.len());
        self.page = rules::page_of(self.item);
        self.confirming = None;
        self.sync();
        self.profiles.is_empty()
    }

    pub fn act(&mut self, id: i32) -> Event {
        if let Some(i) = self.confirming {
            return match id {
                msgbox::YES => Event::Delete(i),
                msgbox::NO | msgbox::CLOSE | BACK => {
                    self.confirming = None;
                    self.sync();
                    Event::None
                }
                _ => Event::None,
            };
        }
        let sel = self.item.checked_sub(1).filter(|i| *i < self.profiles.len());
        match id {
            BACK => Event::Back,
            CREATE => Event::Create,
            i if (SLOT..SLOT + SLOTS as i32).contains(&i) => {
                // A click on a page square jumps to that page (A 3.6).
                let first = first_slot(rules::pages(self.profiles.len()));
                let k = (i - SLOT) as usize;
                if k >= first && k - first < rules::pages(self.profiles.len()) {
                    self.page = k - first;
                    self.sync();
                }
                Event::None
            }
            i if (INVALID..INVALID + rules::PER_PAGE as i32).contains(&i) => self.act(CARD + (i - INVALID)),
            PREV => {
                self.page_step(-1);
                Event::None
            }
            NEXT => {
                self.page_step(1);
                Event::None
            }
            SELECT => sel.map_or(Event::None, Event::Select),
            EDIT => sel.map_or(Event::None, Event::Edit),
            DELETE => {
                self.confirming = sel;
                self.sync();
                Event::None
            }
            i if (CARD..CARD + rules::PER_PAGE as i32).contains(&i) => {
                // A click on a card selects it (A 3.2.1).
                let item = self.page * rules::PER_PAGE + (i - CARD) as usize;
                if item < self.item_count() {
                    self.item = item;
                    self.sync();
                }
                Event::None
            }
            _ => Event::None,
        }
    }

    pub fn enter(&mut self) -> Event {
        if self.confirming.is_some() {
            Event::None
        } else if self.item == 0 {
            self.act(CREATE)
        } else {
            self.act(SELECT)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3.6, A47, A64, measured: 2 pages -> slots 9 and 10 of 19; the squares are 16 wide with 3 between.
    /// firstjob-complete A 3.
    #[test]
    fn page_slots_are_centered() {
        assert_eq!(first_slot(2), 8);
        assert_eq!(first_slot(1), 9);
        assert_eq!(first_slot(19), 0);
        assert_eq!(slot_left(0), 541.0);
        assert_eq!(slot_left(18) + SLOT_W, 899.0);
    }
}

/// Square colors (A 3.6, measured; `AABBGGRR`): other page 3B454D, hovered 4B5963; current page B4810C, hovered AB7B1C; disabled opaque 2F2F2F.
const PAGE_OTHER: (&str, &str) = ("FF4D453B", "FF63594B");
const PAGE_CURRENT: (&str, &str) = ("FF0C81B4", "FF1C7BAB");
const PAGE_DISABLED: &str = "FF2F2F2F";

/// The page square look `base` with the A 3.6 colors for a current or other page.
fn page_look(base: &ButtonLook, current: bool) -> ButtonLook {
    let (n, s) = if current { PAGE_CURRENT } else { PAGE_OTHER };
    ButtonLook { n: recolor(&base.n, n), s: recolor(&base.s, s), s2: recolor(&base.s2, s), p: recolor(&base.p, s), d: recolor(&base.d, PAGE_DISABLED) }
}

/// A template set holding the page square look under "btn.page".
fn page_templates(templates: &Templates, current: bool) -> Templates {
    let look = templates.buttons.get("btn.page").map(|b| page_look(b, current)).unwrap_or_default();
    Templates { buttons: HashMap::from([("btn.page".to_string(), look)]) }
}

/// Sets the color of the first `<img` in `markup` to `color`, adding the attribute when the picture has none.
fn recolor(markup: &str, color: &str) -> String {
    let Some(at) = markup.find("<img") else { return markup.to_string() };
    let end = markup[at..].find('>').map_or(markup.len(), |e| at + e);
    let tag = &markup[at..end];
    match tag.find("color=") {
        Some(c) => {
            let v = at + c + 6;
            let stop = markup[v..end].find(' ').map_or(end, |s| v + s);
            format!("{}{color}{}", &markup[..v], &markup[stop..])
        }
        None => format!("{} color={color}{}", &markup[..end], &markup[end..]),
    }
}

#[cfg(test)]
mod page_color_tests {
    use super::*;

    /// A 3.6, A47: the square's picture takes the measured color, with or without one in the data.
    #[test]
    fn recolor_sets_or_adds_the_picture_color() {
        assert_eq!(recolor("<img src=/a.mat color=@@clr_page_n@@ xscale=stretch>", "FF2F2F2F"), "<img src=/a.mat color=FF2F2F2F xscale=stretch>");
        assert_eq!(recolor("<img src=/a.mat>", "FF2F2F2F"), "<img src=/a.mat color=FF2F2F2F>");
        assert_eq!(recolor("<img src=/a.mat color=@@x@@>", "FF2F2F2F"), "<img src=/a.mat color=FF2F2F2F>");
    }
}
