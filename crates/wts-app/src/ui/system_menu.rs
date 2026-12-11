//! The desktop's System category (`menus-and-autosave.md` 3 items 8-11, cited by `desktop-jobs-complete.md` 2.2 row 13):
//! six rows in two columns, filled from the bottom line upward (Options | Desktop Backgrounds, Save Game | Load Game,
//! Title Screen | Quit). From driving it is reached the stock way: Escape opens the desktop (R12), then System.
//!
//! What each row does here: Title Screen and Quit ask first with stock's box texts (item 10); Yes quits `ots play`, whose
//! exit writes the plain `autosave` slot (item 10: confirming writes it first). Save Game writes a save at once.
//! Not built (TODO): the OPTIONS overview, DESKTOP BACKGROUNDS, the SAVE GAME slot list and LOAD GAME screens, and the
//! Title Screen itself (play has no way back to the front end, so Title Screen ends the run like Quit).

/// A System row, by its link's screen id (item 8, file order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Options,
    Backgrounds,
    Save,
    Load,
    TitleScreen,
    Quit,
}

pub fn row_of(screen: &str) -> Option<Row> {
    Some(match screen {
        "options.selector" => Row::Options,
        "options.bcg_theme" => Row::Backgrounds,
        "screen.save" => Row::Save,
        "screen.load" => Row::Load,
        "mbox.profile_chng" => Row::TitleScreen,
        "mbox.quit" => Row::Quit,
        _ => return None,
    })
}

/// What a row asks of the desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A yes / no box: title, text, and what Yes does.
    Confirm { title: &'static str, text: &'static str, yes: Yes },
    /// Write a save now.
    Save,
    /// The screen is not built: nothing opens.
    NotBuilt(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Yes {
    TitleScreen,
    Quit,
}

/// Item 10, `mbox.profile_chng` (not in a convoy).
pub const LEAVE_TITLE: &str = "LEAVE CAREER";
pub const LEAVE_TEXT: &str = "Do you really want to leave to Title Screen? Your progress will be saved automatically.";
/// Item 10, `mbox.quit`: the title is the locale key `quit_game_t` (read from the game's locale by the caller).
pub const QUIT_TITLE_KEY: &str = "quit_game_t";
pub const QUIT_TEXT: &str = "Your progress will be saved automatically. Do you really want to quit?";

pub fn action(row: Row) -> Action {
    match row {
        Row::TitleScreen => Action::Confirm { title: LEAVE_TITLE, text: LEAVE_TEXT, yes: Yes::TitleScreen },
        Row::Quit => Action::Confirm { title: QUIT_TITLE_KEY, text: QUIT_TEXT, yes: Yes::Quit },
        Row::Save => Action::Save,
        Row::Options => Action::NotBuilt("options.selector"),
        Row::Backgrounds => Action::NotBuilt("options.bcg_theme"),
        Row::Load => Action::NotBuilt("screen.load"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 8: the six links in file order map to the six rows.
    #[test]
    fn the_six_links_in_file_order() {
        let links = ["options.selector", "options.bcg_theme", "screen.save", "screen.load", "mbox.profile_chng", "mbox.quit"];
        let rows: Vec<Row> = links.iter().filter_map(|l| row_of(l)).collect();
        assert_eq!(rows, [Row::Options, Row::Backgrounds, Row::Save, Row::Load, Row::TitleScreen, Row::Quit]);
        assert_eq!(row_of("jobs.quick"), None);
    }

    /// Item 10: Title Screen and Quit ask first, with stock's texts; Save writes.
    #[test]
    fn leave_and_quit_ask_first() {
        assert_eq!(action(Row::TitleScreen), Action::Confirm { title: "LEAVE CAREER", text: LEAVE_TEXT, yes: Yes::TitleScreen });
        assert!(matches!(action(Row::Quit), Action::Confirm { yes: Yes::Quit, .. }));
        assert_eq!(action(Row::Save), Action::Save);
    }

    /// Item 9: two columns filled from the bottom line up: the bottom line is Options | Desktop Backgrounds,
    /// the top line Title Screen | Quit (the desktop's shared tile rule, DJ-09).
    #[test]
    fn rows_fill_from_the_bottom_line() {
        let cell = |k| { let (c, r) = crate::ui::menu_desktop::tile_cell(k, 2); (r, c) };
        assert_eq!(cell(0).0, cell(1).0, "Options and Desktop Backgrounds share a line");
        assert_eq!(cell(4).0, cell(5).0, "Title Screen and Quit share a line");
        assert_ne!(cell(0).0, cell(4).0);
    }
}
