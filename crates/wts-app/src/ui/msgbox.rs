//! The message box of the title screen (firstjob-complete.md A 3.6, 2.3): `/ui/message_box.sii` with a title, a text and the
//! buttons Yes (210) and No (220); X is 20. The returning-player box uses it as it is; Career Selection's delete box
//! stretches it (`menu_career.rs`).

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::Assets;
use super::screen::{Locale, Screen, Templates};

pub const TITLE: i32 = 10;
pub const CLOSE: i32 = 20;
pub const YES: i32 = 210;
pub const NO: i32 = 220;
pub const TEXT: i32 = 9401;

/// Message box kind 5 (A 3.6): Yes / No and the X.
pub struct MsgBox {
    pub screen: Screen,
}

/// Breaks `text` into lines of at most `max` characters at spaces (the markup engine does not wrap).
pub fn wrap(text: &str, max: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(l) if l.chars().count() + 1 + word.chars().count() <= max => {
                l.push(' ');
                l.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines.join("<br>")
}

impl MsgBox {
    #[allow(clippy::too_many_arguments)]
    pub fn new(vfs: &Vfs, assets: &mut Assets, locale: &Locale, templates: &Templates, o: &mut Overlay, r: &mut Renderer, title: &str, text: &str) -> anyhow::Result<MsgBox> {
        let mut screen = Screen::load(vfs, "/ui/message_box.sii", assets, locale, templates, o, r)?;
        screen.set_label(TITLE, title);
        let template = if assets.template("txt.normal.center.top").is_some() { "txt.normal.center.top" } else { "txt.normal.center" };
        screen.add_text(vfs, assets, locale, o, r, TEXT, template, &[&wrap(text, 52)], [430.0, 1010.0, 560.0, 380.0], 30);
        screen.add_button(vfs, assets, locale, templates, o, r, YES, "btn.normal", "@@yes@@", [470.0, 700.0, 372.0, 342.0], 30);
        screen.add_button(vfs, assets, locale, templates, o, r, NO, "btn.normal", "@@no@@", [740.0, 970.0, 372.0, 342.0], 30);
        Ok(MsgBox { screen })
    }
}

#[cfg(test)]
mod tests {
    use super::wrap;

    #[test]
    fn wraps_at_spaces() {
        assert_eq!(wrap("aa bb cc", 5), "aa bb<br>cc");
        assert_eq!(wrap("toolongword x", 4), "toolongword<br>x");
    }
}
