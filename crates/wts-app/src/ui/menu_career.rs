//! Career Selection (`/ui/profile_select.sii`, firstjob spec A 3): item 0 is the "+" tile, items 1..n the profiles
//! (current first, then newest `save_time`), five items to a page; group 100 (New Career) or 200 (Edit, Select, Delete)
//! follows the selection. Select makes the profile current; Delete asks first, then removes the profile folder.

use std::path::PathBuf;

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;
use wts_save::profile::Profile;

use super::Assets;
use super::profile_rules as rules;
use super::screen::{Locale, Screen, Templates};

const PREV: i32 = 380;
const NEXT: i32 = 390;
const CREATE: i32 = 101;
const DELETE: i32 = 201;
const EDIT: i32 = 203;
const SELECT: i32 = 202;
const BACK: i32 = 9001;
/// The five card slots of a page: 9701..9705; the delete box: 9801 text, 9802 Yes, 9803 No.
const CARD: i32 = 9701;
const BOX_TEXT: i32 = 9801;
const BOX_YES: i32 = 9802;
const BOX_NO: i32 = 9803;
/// The card portal (A 3.1): x 65..1375, y 348..688.
const PORTAL: [f32; 4] = [65.0, 1375.0, 688.0, 348.0];
/// Width of one card slot (`txt.profile.slot` is 230 wide).
const SLOT_W: f32 = 230.0;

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

pub struct Careers {
    pub screen: Screen,
    /// The sorted list (A 3.2): the profile of item `i` is `profiles[i - 1]`.
    pub profiles: Vec<Profile>,
    /// The selected item, 0 the "+" tile.
    pub item: usize,
    confirming: Option<usize>,
    /// Card texts waiting for [`Careers::apply`] (the pictures in them load when the text is set).
    pending: Vec<(i32, Vec<String>)>,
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
        let mut screen = Screen::load(vfs, "/ui/profile_select.sii", assets, locale, templates, o, r)?;
        rules::list_order(&mut profiles);
        rules::card_sort(&mut profiles, current.as_deref());
        for k in 0..rules::PER_PAGE {
            screen.add_text(vfs, assets, locale, o, r, CARD + k as i32, "txt.profile.slot", &["", "/material/ui/driver/empty", "", "", "", "FF808080"], [0.0, SLOT_W, PORTAL[2], PORTAL[3]], 40);
        }
        screen.add_button(vfs, assets, locale, templates, o, r, BACK, "btn.normal", "@@back@@", [40.0, 240.0, 67.0, 37.0], 60);
        screen.add_text(vfs, assets, locale, o, r, BOX_TEXT, "txt.profile.slot", &["", "", "", "", "", "FF808080"], [470.0, 970.0, 600.0, 400.0], 80);
        screen.add_button(vfs, assets, locale, templates, o, r, BOX_YES, "btn.normal", "@@yes@@", [570.0, 700.0, 440.0, 400.0], 90);
        screen.add_button(vfs, assets, locale, templates, o, r, BOX_NO, "btn.normal", "@@no@@", [740.0, 870.0, 440.0, 400.0], 90);
        let words = Words { level: locale.get("profile_level").unwrap_or("Level").to_string(), mi: locale.get("mi").unwrap_or("mi").to_string(), km: locale.get("km").unwrap_or("km").to_string(), sep: locale.get("dg").unwrap_or(",").to_string(), na: locale.get("na").unwrap_or("N / A").to_string(), names: facts.level_names.iter().map(|(l, n)| (*l, locale.expand(n))).collect(), remove: locale.expand("@@wanna_remove_profile@@") };
        let item = rules::initial_selection(&profiles, current.as_deref(), remembered);
        let mut c = Careers { screen, profiles, item, confirming: None, pending: Vec::new(), facts, words };
        c.sync();
        Ok(c)
    }

    /// Writes the waiting card texts into the screen; the front end calls it each frame (the card pictures load here).
    pub fn apply(&mut self, vfs: &Vfs, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer) {
        for (id, args) in std::mem::take(&mut self.pending) {
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            self.screen.set_value(vfs, assets, o, r, id, &a);
        }
    }

    fn item_count(&self) -> usize {
        self.profiles.len() + 1
    }

    /// The card text of profile `p` (A 3.5): name, face, "Level N", level name, distance.
    fn card_args(&self, p: &Profile) -> [String; 6] {
        let (level, name) = if self.facts.level_xp.is_empty() {
            (u32::MAX, self.words.na.clone())
        } else {
            let (level, _) = rules::level_progress(&self.facts.level_xp, p.experience);
            (level, rules::level_name(&self.words.names, level).to_string())
        };
        let unit = if self.facts.mph { &self.words.mi } else { &self.words.km };
        [p.name.clone(), rules::avatar(&p.face), format!("{} {level}", self.words.level), name, rules::distance_text(p.distance_km, self.facts.mph, &self.words.sep, unit), "FF808080".into()]
    }

    /// Re-reads the page, the groups and the arrows after the list or the selection changed (A 3.2 step 4, 3.4).
    pub fn sync(&mut self) {
        let n = self.profiles.len();
        let page = rules::page_of(self.item);
        let cols = rules::columns(n);
        let col_w = (PORTAL[1] - PORTAL[0]) / cols as f32;
        for k in 0..rules::PER_PAGE {
            let item = page * rules::PER_PAGE + k;
            let args: Option<[String; 6]> = if item == 0 { Some(["+".into(), "/material/ui/driver/empty".into(), String::new(), String::new(), String::new(), "FF808080".into()]) } else { self.profiles.get(item - 1).map(|p| self.card_args(p)) };
            let id = CARD + k as i32;
            if let Some(i) = self.screen.item_mut(id) {
                i.visible = args.is_some() && k < cols;
                let x = PORTAL[0] + col_w * k as f32 + (col_w - SLOT_W) * 0.5;
                i.coords[0] = x;
                i.coords[1] = x + SLOT_W;
            }
            if let Some(a) = args {
                self.pending.push((id, a.to_vec()));
            }
        }
        let (new, profile, edit) = rules::groups(&self.profiles, self.item);
        self.screen.show(CREATE, new);
        for id in [SELECT, DELETE] {
            self.screen.show(id, profile);
        }
        self.screen.show(EDIT, profile);
        if let Some(i) = self.screen.item_mut(EDIT) {
            i.enabled = edit;
        }
        let many = rules::pages(n) > 1;
        for id in [PREV, NEXT] {
            self.screen.show(id, many);
        }
        let boxed = self.confirming.is_some();
        for id in [BOX_TEXT, BOX_YES, BOX_NO] {
            self.screen.show(id, boxed);
        }
        if let Some(i) = self.confirming.and_then(|i| self.profiles.get(i)) {
            let a = self.card_args(i);
            let q = self.words.remove.clone();
            self.pending.push((BOX_TEXT, vec![a[0].clone(), a[1].clone(), a[2].clone(), a[3].clone(), a[4].clone(), q]));
        }
    }

    /// Previous / next over all n + 1 items, with wrap (A 3.6 keys).
    pub fn arrow(&mut self, dir: i32) {
        let n = self.item_count() as i32;
        self.item = (self.item as i32 + dir).rem_euclid(n) as usize;
        self.confirming = None;
        self.sync();
    }

    /// The profile card was deleted from disk: remove it, keep the slot, move back one when it was the last (A 3.7).
    /// True when no profile is left (then New Career opens in its first form).
    pub fn remove(&mut self, index: usize) -> bool {
        if index < self.profiles.len() {
            self.profiles.remove(index);
        }
        self.item = rules::after_delete(self.item, self.profiles.len());
        self.confirming = None;
        self.sync();
        self.profiles.is_empty()
    }

    pub fn act(&mut self, id: i32) -> Event {
        if let Some(i) = self.confirming {
            return match id {
                BOX_YES => Event::Delete(i),
                BOX_NO => {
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
            PREV => {
                self.arrow(-1);
                Event::None
            }
            NEXT => {
                self.arrow(1);
                Event::None
            }
            SELECT => sel.map_or(Event::None, Event::Select),
            EDIT => sel.map_or(Event::None, Event::Edit),
            DELETE => {
                self.confirming = sel;
                self.sync();
                Event::None
            }
            i if (CARD..CARD + rules::PER_PAGE as i32).contains(&i) => Event::None,
            _ => Event::None,
        }
    }

    pub fn enter(&mut self) -> Event {
        if self.item == 0 { self.act(CREATE) } else { self.act(SELECT) }
    }
}
