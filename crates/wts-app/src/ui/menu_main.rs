//! The stock main menu ("launchpad", firstjob-complete.md A 2.3): the game's `/ui/launchpad.sii`, its button ids and what each opens.
//!
//! Ids and strings are the script's own (`launchpad.sii`: 1002 continue / start career, 1004 change
//! career, 1003 load game, academy, DLC browser, mod manager, 1090 extras, 1045 options, 20 quit).
//! What a button does is bound here; stock's code is not read (`run/lanes/re-questions.md`).

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::Assets;
use super::screen::{Locale, Screen, Templates};

/// What the main menu asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainAction {
    /// Start or continue the career: into the world.
    Drive,
    Careers,
    Load,
    Options,
    Mods,
    Quit,
    /// Button 1032: dismiss the offline notice for this profile name.
    Dismiss,
    /// A button whose screen is not built yet (academy, DLC browser, mod manager, extras).
    Unbuilt(&'static str),
}

pub struct MainMenu {
    pub screen: Screen,
}

pub const CONTINUE: i32 = 1002;
pub const CAREERS: i32 = 1004;
pub const LOAD: i32 = 1003;
pub const OPTIONS: i32 = 1045;
pub const MODS: i32 = 1029;
pub const QUIT: i32 = 20;

impl MainMenu {
    pub fn new(vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer, fresh_profile: bool) -> anyhow::Result<MainMenu> {
        let mut screen = Screen::load(vfs, "/ui/launchpad.sii", assets, locale, templates, o, r)?;
        // The extras list opens from its button; it starts closed.
        screen.show_under("_nameless._.extras.menu", false);
        // The news panel needs online data, so only its disabled state shows (A 2.1 measured launchpad: "News currently disabled" with
        // "Click to Enable" at the bottom right; `g_news` is 0 in the stock runs): the bell button 10001 with `enable_news1`.
        screen.show_under("_nameless._.latest.news", false);
        screen.show(10001, true);
        screen.set_label(10001, locale.get("enable_news1").unwrap_or("Click to Enable"));
        screen.show(1030, false);
        // A 2.3 version text: widget 40 of `startup_screen_base_right.sii`, look `txt.country`, our own version + " (64-bit)".
        screen.add_text(vfs, assets, locale, o, r, 40, "txt.country", &[&version_text()], [68.0, 388.0, 87.0, 58.0], 16);
        // A profile that has not driven yet reads "Start Career" where the script's text says "Continue Career".
        if fresh_profile && let Some(t) = locale.get("start_career") {
            screen.set_label(CONTINUE, t);
        }
        Ok(MainMenu { screen })
    }

    pub fn act(id: i32) -> Option<MainAction> {
        Some(match id {
            CONTINUE => MainAction::Drive,
            CAREERS => MainAction::Careers,
            LOAD => MainAction::Load,
            OPTIONS => MainAction::Options,
            QUIT => MainAction::Quit,
            1088 => MainAction::Careers,
            1032 => MainAction::Dismiss,
            1040 => MainAction::Unbuilt("Driving Academy"),
            1027 => MainAction::Unbuilt("DLC Browser"),
            MODS => MainAction::Mods,
            1090 => MainAction::Unbuilt("Extras"),
            _ => return None,
        })
    }
}

/// A 2.3: the title's version text: the program's version and " (64-bit)".
pub fn version_text() -> String {
    format!("{} (64-bit)", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod version_tests {
    use super::*;

    /// A 2.3: widget 40 sits at px (109.6..365.6, 650.4..673.6) at 1280 x 720: center (246, 662).
    #[test]
    fn version_box_is_centered_at_246_662() {
        let fit = super::super::screen::Fit::new((1280.0, 720.0));
        let r = fit.rect([68.0, 388.0, 87.0, 58.0]);
        assert_eq!(((r[0] + r[2] * 0.5).round(), (r[1] + r[3] * 0.5).round()), (246.0, 662.0));
        assert!(version_text().ends_with(" (64-bit)"));
    }
}
