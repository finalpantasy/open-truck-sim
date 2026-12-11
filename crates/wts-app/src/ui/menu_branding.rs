//! Company Branding (`/ui/profile_company.sii`), the screen after the first delivery: a company name of at most
//! 20 characters and one of the player logos, none chosen at first.
//!
//! Spec `first-job.md` 9.7 (section 12): the logos are every file of `/material/ui/player_logo` in listing order,
//! skipping names that end in `empty.mat` (8 in stock, `logo_0` .. `logo_7`); the name box starts with the profile
//! name (grey "Type..." when empty); Confirm checks the logo first ("Choose a logo for your company!"), then the name
//! trimmed of outer whitespace ("You need to name your company!"); a valid Confirm writes `company_name` and
//! `logo` to the profile and closes the screen. Back / Escape does nothing while the profile has no name or logo.

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::screen::{Fit, Locale, Screen, Templates};
use super::Assets;

const NAME_TEMPLATE: &str = "ots.branding.name";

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

/// The normal look (`n_pml`) of an input-line template of `/ui/template/inputline.sii`, its lines joined.
pub fn inputline_markup(vfs: &Vfs, name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(&vfs.read("/ui/template/inputline.sii").ok()?).into_owned();
    n_pml_of(&text, name)
}

fn n_pml_of(text: &str, name: &str) -> Option<String> {
    let start = text.find(&format!(": {name} "))?;
    let rest = &text[start..];
    let body = &rest[rest.find("n_pml:")? + "n_pml:".len()..];
    let open = body.find('"')? + 1;
    let close = body[open..].find('"')?;
    Some(body[open..open + close].lines().map(str::trim_end).collect::<Vec<_>>().join("\n"))
}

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
    // R32: space, tab, newlines and form feed only.
    let name = name.trim_matches(|c: char| matches!(c as u32, 9 | 10 | 12 | 13 | 32)); // tab, LF, FF, CR, space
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
    /// Each logo's picture: normal and selected.
    marks: Vec<[super::Markup; 2]>,
    pub logo: Option<usize>,
    pub name: String,
    warning: Option<Refusal>,
}

impl Branding {
    /// `name`: the profile name, the name field's first text (measured, firstjob-complete E 2.11).
    pub fn new(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, name: &str) -> anyhow::Result<Branding> {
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
        // The name box (id 100, look `inp.input0`): our screen loader does not draw input lines, so the look's
        // normal markup is drawn as a text in the box, the name in its `%s`.
        let input = inputline_markup(vfs, "inp.input0").unwrap_or_else(|| "<align hstyle=center vstyle=center><font face=/font/normal.font><color value=@@clr_txt@@>%s</font></align>".into());
        assets.set_template(NAME_TEMPLATE, input.replace("%s", "%0"));
        screen.add_text(vfs, &mut assets, &locale, o, r, NAME_TEXT, NAME_TEMPLATE, &[""], [575.0, 865.0, 690.0, 660.0], 30);
        // The logo items (`btn.profile.company`): the template draws the tile; its `<img src=%0>` is drawn here,
        // because our markup compiler resolves image sources when it compiles.
        let mut marks = Vec::with_capacity(logos.len());
        for (i, l) in logos.iter().enumerate() {
            screen.add_button(vfs, &mut assets, &locale, &templates, o, r, LOGO_BASE + i as i32, "btn.profile.company", "", logo_box(i), 30);
            let normal = assets.compile(vfs, o, r, &format!("<offset hshift=29 vshift=29><img src={LOGO_DIR}/{l}.mat width=128 height=128>"));
            let selected = assets.compile(vfs, o, r, &format!("<offset hshift=21 vshift=21><img src={LOGO_DIR}/{l}.mat width=144 height=144>"));
            marks.push([normal, selected]);
        }
        let mut boxes = Screen::load(vfs, "/ui/message_box.sii", &mut assets, &locale, &templates, o, r)?;
        boxes.add_text(vfs, &mut assets, &locale, o, r, BOX_TEXT, "txt.normal.center", &[""], [430.0, 1010.0, 560.0, 470.0], 30);
        boxes.add_button(vfs, &mut assets, &locale, &templates, o, r, BOX_OK, "btn.normal", "@@ok@@", [585.0, 855.0, 372.0, 342.0], 30);
        let mut b = Branding { assets, screen, boxes, locale, logos, marks, logo: None, name: name.chars().take(NAME_LIMIT).collect(), warning: None };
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
        for (i, m) in self.marks.iter().enumerate() {
            let sel = usize::from(self.logo == Some(i));
            self.assets.draw(o, &m[sel], &[], fit.rect(logo_box(i)), fit.u, 1.0);
        }
        if self.warning.is_some() {
            o.rect(0.0, 0.0, w, h, [0, 0, 0, 120]);
            self.boxes.draw(o, &self.assets, fit, Some(BOX_OK), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// firstjob-complete E52.
    /// firstjob-complete E 2.10.
    #[test]
    fn eight_stock_logos_in_listing_order_without_empty() {
        let files: Vec<String> = ["logo_0.mat", "logo_0.tobj", "logo_1.mat", "logo_empty.mat", "logo_2.mat"].iter().map(|s| s.to_string()).collect();
        assert_eq!(logos(&files), ["logo_0", "logo_1", "logo_2"]);
    }

    /// firstjob-complete E48.
    /// firstjob-complete E 2.10.
    #[test]
    fn confirm_checks_the_logo_first_then_the_trimmed_name() {
        assert_eq!(confirm(None, ""), Err(Refusal::NoLogo));
        assert_eq!(confirm(None, "Acme"), Err(Refusal::NoLogo));
        assert_eq!(confirm(Some(0), "   "), Err(Refusal::NoName));
        assert_eq!(confirm(Some(0), " Acme "), Ok("Acme".to_string()));
        // R32: tab, newlines and form feed are trimmed; a no-break space (not in the set) stays.
        assert_eq!(confirm(Some(1), &format!("{}{}Acme{}", char::from(9), char::from(12), char::from(10))), Ok("Acme".to_string()));
        assert_eq!(confirm(Some(1), &format!("{}Acme", char::from(0xa0))), Ok(format!("{}Acme", char::from(0xa0))));
    }

    #[test]
    fn the_input_line_look_is_read_across_lines() {
        let text = "ui::inputline_template : inp.other {\n n_pml: \"x\"\n}\nui::inputline_template : inp.input0 {\n\tname: \"Input\"\n\tn_pml: \"<img a>\n<ret><b>%s</b>\"\n\ts_pml: \"y\"\n}";
        assert_eq!(n_pml_of(text, "inp.input0").as_deref(), Some("<img a>\n<ret><b>%s</b>"));
        assert_eq!(n_pml_of(text, "inp.none"), None);
    }

    #[test]
    fn logos_sit_six_to_a_row() {
        assert_eq!(logo_box(0), [161.0, 347.0, 620.0, 434.0]);
        assert_eq!(logo_box(5)[0], 161.0 + 5.0 * 190.0);
        assert_eq!(logo_box(6), [161.0, 347.0, 430.0, 244.0]);
        assert_eq!(logo_box(7)[0], 351.0);
    }
}
