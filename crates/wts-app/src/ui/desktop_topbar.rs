//! The desktop top bar (`desktop-jobs-complete.md` R6, which cites `menus-and-autosave.md` 5): stock's own layout file
//! `/ui/desktop_top_bar.sii` (1440 x 900, the strip x 7-1433, 40 high) and its button looks, with the values the program
//! writes into them (items 19-25): menu button, home, personal (avatar, name, XP bar, level), company (logo, name, profit),
//! country flag, bank money, weekday and clock. On the index desktop the breadcrumb section (140) is not shown (item 19).
//!
//! Not built (TODO, named in the spec): the country flag (item 22: the nearest road item's country token; hidden here as
//! when the lookup finds nothing), the 7-day profit after the first game day (item 21: the three garage expense
//! counters are not read; `N / A` is what a new career shows), the bank tooltip and the `.inactive` looks.
//! Values are re-set only when they change (the text is rebuilt per game minute, item 24), so a frame allocates nothing.

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::Assets;
use super::screen::{Fit, Locale, Screen, Templates};

const PERSONAL: i32 = 110;
const COMPANY: i32 = 120;
const HISTORY: i32 = 140;
const COUNTRY: i32 = 160;
const BANK: i32 = 170;
const DATE_TIME: i32 = 180;

/// What the bar shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Values {
    /// The profile's face string (`firstjob-complete.md` A 3.5.2); empty -> `unknown`.
    pub face: String,
    pub name: String,
    pub level: u32,
    /// XP bar fill, px of 192.
    pub bar: f32,
    /// Company Branding logo token and name; either empty hides the company section (item 25).
    pub logo: String,
    pub company: String,
    pub bank: i64,
    /// `economy.game_time`, minutes.
    pub minute: u32,
}

/// `firstjob-complete.md` A 3.5.2: the avatar material path (no `.mat`; the look adds it).
pub fn avatar_path(face: &str) -> String {
    let face = face.trim().trim_matches('"');
    format!("/material/ui/driver/{}", if face.is_empty() { "unknown" } else { face })
}

/// Item 20: the level and the bar fill, `192 x (XP - XP of the earlier levels) / level_xp[min(N, 29)]`.
pub fn level_bar(level_xp: &[u32], xp: u64) -> (u32, f32) {
    let n = wts_economy::level::level(level_xp, xp);
    let earlier = wts_economy::level::xp_for(level_xp, n);
    let cost = level_xp.get(n.min(29) as usize).or(level_xp.last()).copied().unwrap_or(1).max(1);
    (n, 192.0 * (xp.saturating_sub(earlier)) as f32 / cost as f32)
}

/// Item 23: the money text, USD (`g_currency` 0): `$1,320`, `-$1,320`; from 1,000,000 up one decimal and M / B / T.
pub fn bank_text(v: i64) -> String {
    let (minus, a) = (if v < 0 { "-" } else { "" }, v.unsigned_abs());
    if a < 1_000_000 {
        let mut digits = a.to_string();
        let mut out = String::new();
        while digits.len() > 3 {
            let tail = digits.split_off(digits.len() - 3);
            out = format!(",{tail}{out}");
        }
        return format!("{minus}${digits}{out}");
    }
    let (div, unit) = if a >= 1_000_000_000_000 { (1e12, "T") } else if a >= 1_000_000_000 { (1e9, "B") } else { (1e6, "M") };
    // Rounded half up to one decimal (item 23).
    let tenths = (a as f64 / div * 10.0 + 0.5).floor() / 10.0;
    format!("{minus}${tenths:.1}{unit}")
}

/// Item 24: weekday and 12-hour clock (`g_clock_24` 0), the two values of the date/time text.
pub fn date_time(minute: u32) -> (&'static str, String) {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let (h, m) = ((minute / 60) % 24, minute % 60);
    let h12 = if h % 12 == 0 { 12 } else { h % 12 };
    (DAYS[((minute / 1440) % 7) as usize], format!("{h12}:{m:02} {}", if h < 12 { "am" } else { "pm" }))
}

/// Item 24: the one text of the section, `<weekday> <clock>` (the look `txt.desktop.top_bar.date_time` has one slot, `%0`).
pub fn date_text(minute: u32) -> String {
    let (day, clock) = date_time(minute);
    format!("{day} {clock}")
}

/// Item 21: the profit text; `N / A` (`compman_na`) under one game day.
pub fn profit_text(minute: u32) -> &'static str {
    // TODO(menus-and-autosave.md 5 item 21): the garage sum after 1440 minutes; the counters are not read.
    let _ = minute;
    "N / A"
}

/// The `|` values of the personal button: avatar, name, bar width, level.
pub fn personal_value(v: &Values) -> String {
    format!("{}|{}|{:.0}|{}", avatar_path(&v.face), v.name.replace('|', ""), v.bar, v.level)
}

pub struct TopBar {
    assets: Assets,
    screen: Screen,
    locale: Locale,
    templates: Templates,
    shown: Option<Values>,
}

impl TopBar {
    pub fn new(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer) -> anyhow::Result<TopBar> {
        let mut assets = Assets::new(vfs)?;
        super::screen::fix_text_templates(vfs, &mut assets);
        let (locale, templates) = (Locale::load(vfs), Templates::load(vfs));
        let mut screen = Screen::load(vfs, "/ui/desktop_top_bar.sii", &mut assets, &locale, &templates, o, r)?;
        // Item 19: the index desktop's sections; the breadcrumb is for the other screens; the country lookup is not built.
        screen.show(HISTORY, false);
        screen.show(COUNTRY, false);
        Ok(TopBar { assets, screen, locale, templates, shown: None })
    }

    /// New values in; only what changed is rebuilt.
    pub fn update(&mut self, vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, v: &Values) {
        if self.shown.as_ref() == Some(v) {
            return;
        }
        let old = self.shown.take().unwrap_or_else(|| Values { minute: u32::MAX, bank: i64::MIN, level: u32::MAX, ..Values::default() });
        let (a, l, t) = (&mut self.assets, &self.locale, &self.templates);
        if (old.face != v.face || old.name != v.name || old.level != v.level || old.bar != v.bar) || old.minute == u32::MAX {
            self.screen.set_card(vfs, a, l, t, o, r, PERSONAL, "btn.desktop.top_bar.personal", &personal_value(v));
        }
        if old.logo != v.logo || old.company != v.company || old.minute / 1440 != v.minute / 1440 || old.minute == u32::MAX {
            let on = !v.logo.is_empty() && !v.company.is_empty(); // item 25
            self.screen.show(COMPANY, on);
            if on {
                let value = format!("{}|{}|{}", v.logo, v.company.replace('|', ""), profit_text(v.minute));
                self.screen.set_card(vfs, a, l, t, o, r, COMPANY, "btn.desktop.top_bar.company", &value);
            }
        }
        if old.bank != v.bank {
            self.screen.set_label(BANK, &bank_text(v.bank));
        }
        if old.minute != v.minute {
            self.screen.set_args(DATE_TIME, &[&date_text(v.minute)]);
        }
        self.shown = Some(v.clone());
    }

    pub fn draw(&self, o: &mut Overlay, window: (u32, u32)) {
        let fit = Fit::new((window.0 as f32, window.1 as f32));
        self.screen.draw(o, &self.assets, fit, None, None);
    }

    /// A string of the game's locale (a box title).
    pub fn text(&self, key: &str) -> Option<&str> {
        self.locale.get(key)
    }

    /// The design-space button under a window point (190 menu, 130 home, 110 personal ...).
    pub fn hit(&self, window: (u32, u32), p: [f32; 2]) -> Option<i32> {
        self.screen.hit(Fit::new((window.0 as f32, window.1 as f32)).design(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// menus-and-autosave.md 5 item 23 examples.
    #[test]
    fn bank_text_follows_the_formatter() {
        assert_eq!(bank_text(1320), "$1,320");
        assert_eq!(bank_text(-1320), "-$1,320");
        assert_eq!(bank_text(1878), "$1,878"); // desktop-jobs-complete.md R6 measured
        assert_eq!(bank_text(999_999), "$999,999");
        assert_eq!(bank_text(0), "$0");
        assert_eq!(bank_text(1_000_000), "$1.0M");
        assert_eq!(bank_text(1_250_000), "$1.3M");
        assert_eq!(bank_text(12_500_000), "$12.5M");
        assert_eq!(bank_text(-1_200_000), "-$1.2M");
        assert_eq!(bank_text(3_000_000_000), "$3.0B");
    }

    /// Item 24 examples and desktop-jobs-complete.md R6 ("Mon 10:07 am" at minute 607).
    #[test]
    fn date_time_is_the_12_hour_clock() {
        assert_eq!(date_time(607), ("Mon", "10:07 am".to_string()));
        assert_eq!(date_time(600), ("Mon", "10:00 am".to_string()));
        assert_eq!(date_time(12 * 60 + 5), ("Mon", "12:05 pm".to_string()));
        assert_eq!(date_time(30), ("Mon", "12:30 am".to_string()));
        assert_eq!(date_time(1440 * 8 + 694), ("Tue", "11:34 am".to_string()));
        assert_eq!(date_text(607), "Mon 10:07 am", "one text in the look's only slot");
    }

    /// Item 20: level 0 at 0 XP shows an empty bar; half the first level's cost fills half of 192 px.
    #[test]
    fn level_bar_is_192_px_of_the_level_cost() {
        let t = [200, 500, 700];
        assert_eq!(level_bar(&t, 0), (0, 0.0));
        assert_eq!(level_bar(&t, 100), (0, 96.0));
        assert_eq!(level_bar(&t, 450), (1, 192.0 * 250.0 / 500.0));
    }

    /// firstjob-complete.md A 3.5.2 and A 5 example 10: face `empty` is a material of its own; no face is `unknown`.
    #[test]
    fn avatar_path_rule() {
        assert_eq!(avatar_path("10"), "/material/ui/driver/10");
        assert_eq!(avatar_path("empty"), "/material/ui/driver/empty");
        assert_eq!(avatar_path(""), "/material/ui/driver/unknown");
    }

    #[test]
    fn personal_value_is_four_fields() {
        let v = Values { face: "".into(), name: "R|W".into(), level: 0, bar: 0.0, ..Values::default() };
        assert_eq!(personal_value(&v), "/material/ui/driver/unknown|RW|0|0");
        assert_eq!(profit_text(607), "N / A");
    }
}
