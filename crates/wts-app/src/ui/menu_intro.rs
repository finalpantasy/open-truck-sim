//! The intro boxes of a new career: `/ui/cutscene_msg.sii`, one box at the bottom of the screen with the
//! text of `intro_1` .. `intro_3` and a fourth with the first job's brief (`intro_4`), button "Continue (Enter)".
//!
//! Spec `new-game.md` 10.9: the cutscene starts after the second loading screen when the game is in truck
//! mode, the HQ is set, the profile has a brand and `player.flags` bit 2 is clear; it plays even with
//! `g_cutscenes` 0 (only its camera part is skipped). Each button or Enter ends the current box, Escape ends
//! the whole cutscene. When it ends the caller sets `player.flags` bit 2. The world and the camera are the
//! caller's: this is the box.

use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::screen::{Locale, Screen, Templates};
use super::Assets;

const CONTINUE: i32 = 210;
const CLOSE: i32 = 500;
const MESSAGE: i32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// The last box was taken, or Escape ended the cutscene.
    Done,
}

pub struct Intro {
    screen: Screen,
    locale: Locale,
    texts: Vec<String>,
    pager: Pager,
}

impl Intro {
    pub fn new(vfs: &wts_formats::vfs::Vfs, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer) -> anyhow::Result<Intro> {
        let (locale, templates) = (Locale::load(vfs), Templates::load(vfs));
        let screen = Screen::load(vfs, "/ui/cutscene_msg.sii", assets, &locale, &templates, o, r)?;
        Ok(Intro { screen, locale, texts: Vec::new(), pager: Pager::new(0) })
    }

    /// Starts the boxes. `cargo`, `company` and `city` fill the first job's brief (`$JOB_CARGO$`,
    /// `$JOB_TARGET_COMPANY$`, `$JOB_TARGET_CITY$`).
    pub fn begin(&mut self, cargo: &str, company: &str, city: &str) {
        self.texts = ["intro_1", "intro_2", "intro_3", "intro_4"]
            .iter()
            .map(|k| self.locale.get(k).unwrap_or("").replace("$JOB_CARGO$", cargo).replace("$JOB_TARGET_COMPANY$", company).replace("$JOB_TARGET_CITY$", city))
            .collect();
        self.pager = Pager::new(self.texts.len());
        self.show();
    }

    fn show(&mut self) {
        let text = self.texts.get(self.pager.at).cloned().unwrap_or_default();
        self.screen.set_label(MESSAGE, &text);
        let label = self.locale.get("intro_continue").unwrap_or("Continue ($KEY$)").replace("$KEY$", "Enter");
        self.screen.set_label(CONTINUE, &label);
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// Time passes (C 2.1 step 15a: page 1 shows 2.0 s after the box is created).
    pub fn tick(&mut self, dt: f64) {
        self.pager.tick(dt);
    }

    /// Page 1 has been shown (`ui_show`): the box is drawn from here.
    pub fn visible(&self) -> bool {
        self.pager.shown()
    }

    /// A click: the Continue button is the next page (the last page closes), the X (id 500) closes at once.
    pub fn act(&mut self, id: i32) -> Event {
        let ev = match id {
            CONTINUE => self.pager.next(),
            CLOSE => self.pager.close(),
            _ => return Event::None,
        };
        self.after(ev)
    }

    /// Enter or numpad Enter (`selectfcs`): the next page, with the 0.1 s repeat guard.
    pub fn enter(&mut self) -> Event {
        let ev = self.pager.select();
        self.after(ev)
    }

    /// Escape (`back`) closes the box at once.
    pub fn escape(&mut self) -> Event {
        self.pager.close()
    }

    fn after(&mut self, ev: Event) -> Event {
        if ev == Event::None {
            self.show();
        }
        ev
    }
}

/// When page 1 shows, in seconds after the box is created (`ui_show` of the cutscene, C 2.1 step 15a).
pub const SHOW_AT: f64 = 2.0;
/// A second `selectfcs` within this many seconds of the last one is ignored (100,000 microseconds).
pub const REPEAT_GUARD: f64 = 0.1;

/// The box's paging (C 2.1 step 15b): page 1 at [`SHOW_AT`]; pages advance only on input, never on a timer.
#[derive(Clone, Debug)]
pub struct Pager {
    pub at: usize,
    pages: usize,
    t: f64,
    last_select: Option<f64>,
}

impl Pager {
    pub fn new(pages: usize) -> Self {
        Self { at: 0, pages, t: 0.0, last_select: None }
    }

    pub fn tick(&mut self, dt: f64) {
        self.t += dt;
    }

    pub fn shown(&self) -> bool {
        self.t >= SHOW_AT
    }

    /// Enter: ignored before page 1 shows (nothing is up to take) and within the repeat guard.
    pub fn select(&mut self) -> Event {
        if !self.shown() || self.last_select.is_some_and(|l| self.t - l < REPEAT_GUARD) {
            return Event::None;
        }
        self.last_select = Some(self.t);
        self.next()
    }

    /// The Continue button: the next page, or the end after the last.
    pub fn next(&mut self) -> Event {
        if !self.shown() {
            return Event::None;
        }
        self.at += 1;
        if self.at >= self.pages { Event::Done } else { Event::None }
    }

    /// Escape or the X: closes at once.
    pub fn close(&mut self) -> Event {
        Event::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(pages: usize) -> Pager {
        let mut p = Pager::new(pages);
        p.tick(SHOW_AT);
        p
    }

    /// C 2.1 15a: page 1 shows 2.0 s after the box is created, not before.
    /// firstjob-complete C43.
    #[test]
    fn page_one_shows_at_two_seconds() {
        let mut p = Pager::new(4);
        p.tick(1.99);
        assert!(!p.shown());
        p.tick(0.01);
        assert!(p.shown());
        assert_eq!(p.at, 0);
    }

    /// C 2.1 15b: no timer ever advances or closes the box (496 s measured with no input).
    /// firstjob-complete C43.
    #[test]
    fn no_timer_advances_or_closes() {
        let mut p = up(4);
        for _ in 0..5000 {
            p.tick(0.1);
        }
        assert_eq!(p.at, 0);
        assert!(p.shown());
    }

    /// Pages 2, 3, 4 on Enter; after page 4 the next Enter closes; the repeat guard ignores a second Enter within 0.1 s.
    /// firstjob-complete C43.
    #[test]
    fn enter_pages_through_four_and_closes() {
        let mut p = up(4);
        for want in 1..4 {
            assert_eq!(p.select(), Event::None);
            assert_eq!(p.at, want);
            p.tick(0.05);
            assert_eq!(p.select(), Event::None, "inside the 0.1 s guard");
            assert_eq!(p.at, want);
            p.tick(0.1);
        }
        assert_eq!(p.select(), Event::Done);
    }

    /// Enter before page 1 shows does nothing; Escape and the X close at once, from any page.
    #[test]
    fn escape_and_x_close_at_once() {
        let mut p = Pager::new(4);
        assert_eq!(p.select(), Event::None);
        assert_eq!(p.at, 0);
        assert_eq!(p.close(), Event::Done);
        let mut p = up(4);
        p.select();
        assert_eq!(p.close(), Event::Done);
    }
}
