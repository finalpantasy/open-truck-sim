//! Company Branding (`/ui/profile_company.sii`), the screen after the first delivery: a company name of at most
//! 20 characters and one of the player logos, none chosen at first.
//!
//! Spec `first-job.md` 9.7 (section 12): the logos are every file of `/material/ui/player_logo` in listing order,
//! skipping names that end in `empty.mat` (8 in stock, `logo_0` .. `logo_7`); the name box starts empty with the
//! grey "Type..." placeholder; Confirm checks the logo first ("Choose a logo for your company!"), then the name
//! trimmed of outer whitespace ("You need to name your company!"); a valid Confirm writes `company_name` and
//! `logo` to the profile and closes the screen. Back / Escape does nothing while the profile has no name or logo.

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::screen::{Fit, Locale, Screen, Templates};
use super::Assets;

/// The logo folder (the only player-logo path the game uses).
pub const LOGO_DIR: &str = "/material/ui/player_logo";
/// `limit: 20` of the name box, in characters.
pub const NAME_LIMIT: usize = 20;

const CONTENT: i32 = 500;
const LOADING: i32 = 600;
const CONFIRM: i32 = 1000;
const NAME_TEXT: i32 = 9501;
const LOGO_BASE: i32 = 9600;
const BOX_TEXT: i32 = 9401;
const BOX_TITLE: i32 = 10;
const BOX_OK: i32 = 9402;
const BOX_CLOSE: i32 = 20;

/// The logo list box (161 1297 620 244) holds 186 x 186 items with a gap of 4.
const LIST: [f32; 4] = [161.0, 1297.0, 620.0, 244.0];
const ITEM: f32 = 186.0;
const PITCH: f32 = 190.0;

/// The logo names (`logo_0`), in the folder's listing order, `*empty.mat` skipped.
pub fn logos(files: &[String]) -> Vec<String> {
    files.iter().filter(|f| !f.ends_with("empty.mat")).filter_map(|f| f.strip_suffix(".mat")).map(str::to_string).collect()
}

/// Why Confirm refused, in the order the game checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `select_logo`.
    NoLogo,
    /// `enter_comp_name`.
    NoName,
}

/// Confirm: the logo first, then the trimmed name. Ok is the name to store.
pub fn confirm(logo: Option<usize>, name: &str) -> Result<String, Refusal> {
    if logo.is_none() {
        return Err(Refusal::NoLogo);
    }
    let name = name.trim();
    if name.is_empty() { Err(Refusal::NoName) } else { Ok(name.to_string()) }
}

/// The box of logo `i` (l r t b, y up): 6 to a row in the 1136 wide list.
pub fn logo_box(i: usize) -> [f32; 4] {
    let per_row = (((LIST[1] - LIST[0]) + (PITCH - ITEM)) / PITCH).floor().max(1.0) as usize;
    let (col, row) = ((i % per_row) as f32, (i / per_row) as f32);
    let (l, t) = (LIST[0] + col * PITCH, LIST[2] - row * PITCH);
    [l, l + ITEM, t, t - ITEM]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// A valid Confirm: the name (trimmed) and the logo name.
    Done { name: String, logo: String },
}

pub struct Branding {
    pub assets: Assets,
    screen: Screen,
    boxes: Screen,
    locale: Locale,
    pub logos: Vec<String>,
    pub logo: Option<usize>,
    pub name: String,
    warning: Option<Refusal>,
}

impl Branding {
    pub fn new(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer) -> anyhow::Result<Branding> {
        let mut assets = Assets::new(vfs)?;
        super::screen::fix_text_templates(vfs, &mut assets);
        let (locale, templates) = (Locale::load(vfs), Templates::load(vfs));
        let mut screen = Screen::load(vfs, "/ui/profile_company.sii", &mut assets, &locale, &templates, o, r)?;
        let (files, _) = vfs.list(LOGO_DIR.trim_start_matches('/'));
        let logos = logos(&files);
        if logos.is_empty() {
            eprintln!("Can't find the directory with logos for player's company ({LOGO_DIR})");
        }
        // The list loads at once here, so the content shows and "Loading" does not.
        screen.show(LOADING, false);
        screen.show(CONTENT, true);
        screen.add_text(vfs, &mut assets, &locale, o, r, NAME_TEXT, "txt.normal", &[""], [583.0, 865.0, 690.0, 660.0], 30);
        for (i, l) in logos.iter().enumerate() {
            let value = format!("<img src={LOGO_DIR}/{l}.mat width=170 height=170 ka=center>");
            screen.add_button(vfs, &mut assets, &locale, &templates, o, r, LOGO_BASE + i as i32, "btn.profile.company", &value, logo_box(i), 30);
        }
        let mut boxes = Screen::load(vfs, "/ui/message_box.sii", &mut assets, &locale, &templates, o, r)?;
        boxes.add_text(vfs, &mut assets, &locale, o, r, BOX_TEXT, "txt.normal.center", &[""], [430.0, 1010.0, 560.0, 470.0], 30);
        boxes.add_button(vfs, &mut assets, &locale, &templates, o, r, BOX_OK, "btn.normal", "@@ok@@", [585.0, 855.0, 372.0, 342.0], 30);
        let mut b = Branding { assets, screen, boxes, locale, logos, logo: None, name: String::new(), warning: None };
        b.sync();
        Ok(b)
    }

    fn text(&self, key: &str, or: &str) -> String {
        self.locale.get(key).unwrap_or(or).to_string()
    }

    fn sync(&mut self) {
        let shown = if self.name.is_empty() { self.text("enter_comp_name_default", "Type...") } else { format!("{}_", self.name) };
        self.screen.set_label(NAME_TEXT, &shown);
        if let Some(w) = self.warning {
            let text = match w {
                Refusal::NoLogo => self.text("select_logo", "Choose a logo for your company!"),
                Refusal::NoName => self.text("enter_comp_name", "You need to name your company!"),
            };
            let title = self.text("warning", "WARNING");
            self.boxes.set_label(BOX_TEXT, &text);
            self.boxes.set_label(BOX_TITLE, &title);
        }
    }

    pub fn type_text(&mut self, text: &str) {
        if self.warning.is_some() {
            return;
        }
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.name.chars().count() < NAME_LIMIT {
                self.name.push(c);
            }
        }
        self.sync();
    }

    pub fn backspace(&mut self) {
        if self.warning.is_none() {
            self.name.pop();
            self.sync();
        }
    }

    pub fn pick(&mut self, i: usize) {
        if i < self.logos.len() && self.warning.is_none() {
            self.logo = Some(i);
        }
    }

    /// Confirm (the button or Enter); Enter on the warning closes it.
    pub fn confirm(&mut self) -> Event {
        if self.warning.take().is_some() {
            return Event::None;
        }
        match confirm(self.logo, &self.name) {
            Ok(name) => Event::Done { name, logo: self.logo.and_then(|i| self.logos.get(i)).cloned().unwrap_or_default() },
            Err(w) => {
                self.warning = Some(w);
                self.sync();
                Event::None
            }
        }
    }

    /// Escape: closes a warning; the first Branding itself cannot be left.
    pub fn escape(&mut self) {
        self.warning = None;
    }

    pub fn click(&mut self, window: (u32, u32), p: [f32; 2]) -> Event {
        let fit = Fit::new((window.0 as f32, window.1 as f32));
        let at = fit.design(p);
        if self.warning.is_some() {
            if matches!(self.boxes.hit(at), Some(BOX_OK | BOX_CLOSE)) {
                self.warning = None;
            }
            return Event::None;
        }
        match self.screen.hit(at) {
            Some(CONFIRM) => self.confirm(),
            Some(id) if id >= LOGO_BASE && ((id - LOGO_BASE) as usize) < self.logos.len() => {
                self.pick((id - LOGO_BASE) as usize);
                Event::None
            }
            _ => Event::None,
        }
    }

    pub fn draw(&self, o: &mut Overlay, window: (u32, u32)) {
        let (w, h) = (window.0 as f32, window.1 as f32);
        o.rect(0.0, 0.0, w, h, [0, 0, 0, 255]);
        let fit = Fit::new((w, h));
        self.screen.draw(o, &self.assets, fit, self.logo.map(|i| LOGO_BASE + i as i32), None);
        if self.warning.is_some() {
            o.rect(0.0, 0.0, w, h, [0, 0, 0, 120]);
            self.boxes.draw(o, &self.assets, fit, Some(BOX_OK), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eight_stock_logos_in_listing_order_without_empty() {
        let files: Vec<String> = ["logo_0.mat", "logo_0.tobj", "logo_1.mat", "logo_empty.mat", "logo_2.mat"].iter().map(|s| s.to_string()).collect();
        assert_eq!(logos(&files), ["logo_0", "logo_1", "logo_2"]);
    }

    #[test]
    fn confirm_checks_the_logo_first_then_the_trimmed_name() {
        assert_eq!(confirm(None, ""), Err(Refusal::NoLogo));
        assert_eq!(confirm(None, "Acme"), Err(Refusal::NoLogo));
        assert_eq!(confirm(Some(0), "   "), Err(Refusal::NoName));
        assert_eq!(confirm(Some(0), " Acme "), Ok("Acme".to_string()));
    }

    #[test]
    fn logos_sit_six_to_a_row() {
        assert_eq!(logo_box(0), [161.0, 347.0, 620.0, 434.0]);
        assert_eq!(logo_box(5)[0], 161.0 + 5.0 * 190.0);
        assert_eq!(logo_box(6), [161.0, 347.0, 430.0, 244.0]);
        assert_eq!(logo_box(7)[0], 351.0);
    }
}
