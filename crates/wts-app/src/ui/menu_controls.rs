//! The Input Wizard (`/ui/options/input_wizard.sii`): the control-method page, the controller type and gearbox
//! pages and the closing page, as `specs/new-game.md` section 3.2 lists them. It opens by itself the first time a
//! career starts (the saved input mode is still 0) and records the player's choice in the settings.
//! Not built: the axes pages behind "Advanced" (Advanced finishes like Finish), the key summary page of
//! Keyboard and Mouse, and device detection (Controls always asks for the controller type).

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::Assets;
use super::screen::{Locale, Screen, Templates};

const BACK: i32 = 20;
const INSTRUCTION: i32 = 10600;
const SKIP: i32 = 10010;
const KEYBOARD: i32 = 10100;
const MOUSE: i32 = 10110;
const CONTROLLER: i32 = 10120;
const WHEEL: i32 = 20100;
const GAMEPAD: i32 = 20110;
const SIMPLE: i32 = 30100;
const AUTOMATIC: i32 = 30110;
const SEQUENTIAL: i32 = 30120;
const HSHIFTER: i32 = 30130;
const LAYOUT_RANGE: i32 = 40100;
const LAYOUT_SPLITTER: i32 = 40110;
const LAYOUT_RANGE_SPLITTER: i32 = 40120;
const ADVANCED: i32 = 50110;
const FINISH: i32 = 50100;
const ESCAPE: i32 = 9001;
const YES: i32 = 9101;
const NO: i32 = 9102;
const BOX_TEXT: i32 = 9401;
const BOX_TITLE: i32 = 10;

/// The input mode the settings keep: 0 means the wizard has not run.
pub const MODE_KEYBOARD: u32 = 1;
pub const MODE_MOUSE: u32 = 2;
pub const MODE_CONTROLLER: u32 = 3;

/// The groups of the script, one per page.
const GROUPS: [&str; 5] = [
    "_nameless._.control.method.selection",
    "_nameless._.controller.type.selection",
    "_nameless._.gearbox.selection",
    "_nameless._.hshifter.layout.selection",
    "_nameless._.auto.cfg.done",
];

/// Groups of pages that are not built here (the axes pages, the per-gearbox key setup, the controller API page).
const HIDDEN: [&str; 6] = [
    "_nameless._.axes.setup",
    "_nameless._.hshifter.gb.setup",
    "_nameless._.automatic.gb.setup",
    "_nameless._.sequential.gb.setup",
    "_nameless._.cfg.done",
    "_nameless._.controller.api.selection",
];

/// R31: the stock default layout name.
const DEFAULT_LAYOUT: &str = "splitter";

/// R25: page 40000 buttons to the layout names.
fn layout_name(id: i32) -> &'static str {
    match id {
        LAYOUT_RANGE => "range",
        LAYOUT_RANGE_SPLITTER => "range_splitter",
        _ => DEFAULT_LAYOUT,
    }
}

/// R26, R28: the page a method button or the gearbox choice leads to (a keyboard career: method, gearbox, summary).
#[cfg_attr(not(test), allow(dead_code))]
fn page_after(page: Page, id: i32) -> Option<Page> {
    match (page, id) {
        (Page::Method, KEYBOARD | MOUSE) => Some(Page::Gearbox),
        (Page::Method, CONTROLLER) => Some(Page::Type),
        (Page::Gearbox, SIMPLE | AUTOMATIC | SEQUENTIAL) => Some(Page::Done),
        (Page::Gearbox, HSHIFTER) => Some(Page::Layout),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Method,
    Type,
    Gearbox,
    Layout,
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    None,
    /// The player backed out: nothing is recorded.
    Cancel,
    /// Finished or skipped: the input mode and the gearbox type (0 simple, 1 sequential, 2 H-shifter, 3 real automatic).
    Finish { mode: u32, gearbox: u32 },
}

pub struct Controls {
    pub screen: Screen,
    boxes: Screen,
    page: Page,
    asking: bool,
    mode: u32,
    gearbox: u32,
    layout: &'static str,
    locale: Locale,
}

impl Controls {
    pub fn new(vfs: &Vfs, assets: &mut Assets, o: &mut Overlay, r: &mut Renderer) -> anyhow::Result<Controls> {
        let (locale, templates) = (Locale::load(vfs), Templates::load(vfs));
        let mut screen = Screen::load(vfs, "/ui/options/input_wizard.sii", assets, &locale, &templates, o, r)?;
        // The two instruction lines carry markup (`<br>`, `<color>`) in their value, so they go into the template before it is compiled.
        if let Some(i) = screen.items.iter_mut().find(|i| i.name == "_nameless.21b.ee40") {
            i.id = INSTRUCTION;
        }
        screen.set_value(vfs, assets, o, r, INSTRUCTION, &[&locale.expand("@@wiz_control_steam_instruction@@")]);
        let mut boxes = Screen::load(vfs, "/ui/message_box.sii", assets, &locale, &templates, o, r)?;
        boxes.add_text(vfs, assets, &locale, o, r, BOX_TEXT, "txt.normal.center", &[""], [430.0, 1010.0, 560.0, 470.0], 30);
        boxes.add_button(vfs, assets, &locale, &templates, o, r, YES, "btn.normal", "@@yes@@", [470.0, 700.0, 372.0, 342.0], 30);
        boxes.add_button(vfs, assets, &locale, &templates, o, r, NO, "btn.normal", "@@no@@", [740.0, 970.0, 372.0, 342.0], 30);
        let mut c = Controls { screen, boxes, page: Page::Method, asking: false, mode: MODE_KEYBOARD, gearbox: 3, layout: DEFAULT_LAYOUT, locale };
        c.begin();
        Ok(c)
    }

    /// Starts over on the first page.
    pub fn begin(&mut self) {
        self.asking = false;
        self.mode = MODE_KEYBOARD;
        self.gearbox = 3;
        self.layout = DEFAULT_LAYOUT;
        self.show(Page::Method);
    }

    /// R31: the H-shifter layout name Apply writes.
    pub fn layout(&self) -> &str {
        if self.gearbox == 2 { self.layout } else { DEFAULT_LAYOUT }
    }

    pub fn screen(&self) -> &Screen {
        if self.asking { &self.boxes } else { &self.screen }
    }

    /// The page under the cancel question, which dims it.
    pub fn behind(&self) -> Option<&Screen> {
        self.asking.then_some(&self.screen)
    }

    fn show(&mut self, page: Page) {
        self.page = page;
        for g in HIDDEN {
            self.screen.show_under(g, false);
        }
        for (n, g) in GROUPS.iter().enumerate() {
            self.screen.show_under(g, n == page as usize);
        }
        self.screen.show_under("_nameless._.picture", page == Page::Done);
        // The hand-shifter row of the gearbox page keeps a status line the wizard fills only with a device.
        if page == Page::Gearbox {
            self.screen.show(30500, false);
            self.screen.show(30501, false);
        }
        // The instruction lines under the heading (`wiz_control_steam_instruction`, widget id 0 of the method group) are part of
        // the page the stock run shows (side-by-side z2); the script gives no condition for them.
        self.screen.show(10500, false);
        self.screen.show(10501, false);
        self.screen.show(BACK, true); // B6.2: stock page 10000 lists Back and Skip wizard
        self.screen.show(SKIP, page != Page::Done);
        let text = |k: &str, d: &str| self.locale.get(k).unwrap_or(d).to_string();
        let (title, body) = (text("cancel_wizard_t", "CONFIRMATION"), text("cancel_wizard", "Do you want to cancel the input wizard?"));
        self.boxes.set_label(BOX_TITLE, &title);
        self.boxes.set_label(BOX_TEXT, &body);
    }

    fn finish(&self) -> Event {
        Event::Finish { mode: self.mode, gearbox: self.gearbox }
    }

    pub fn act(&mut self, id: i32) -> Event {
        if self.asking {
            match id {
                YES => {
                    self.asking = false;
                    return Event::Cancel;
                }
                NO | ESCAPE => self.asking = false,
                _ => {}
            }
            return Event::None;
        }
        match (self.page, id) {
            (_, ESCAPE) => self.asking = true,
            // Skip logs "Wizard skipped.", sets the method to Keyboard and applies.
            (_, SKIP) => {
                // R26: method 0 (keyboard), gearbox 0 (simple).
                self.mode = MODE_KEYBOARD;
                self.gearbox = 0;
                return self.finish();
            }
            (Page::Method, KEYBOARD) => {
                self.mode = MODE_KEYBOARD;
                self.show(Page::Gearbox); // R26: Keyboard and Mouse go to the gearbox page (30000)
            }
            (Page::Method, MOUSE) => {
                self.mode = MODE_MOUSE;
                self.show(Page::Gearbox);
            }
            (Page::Method, CONTROLLER) => {
                self.mode = MODE_CONTROLLER;
                self.show(Page::Type);
            }
            (Page::Type, WHEEL | GAMEPAD) => self.show(Page::Gearbox),
            (Page::Gearbox, SIMPLE | AUTOMATIC | SEQUENTIAL) => {
                self.gearbox = match id {
                    SIMPLE => 0,
                    SEQUENTIAL => 1,
                    _ => 3,
                };
                self.show(Page::Done);
            }
            (Page::Gearbox, HSHIFTER) => {
                self.gearbox = 2;
                self.show(Page::Layout);
            }
            (Page::Layout, id @ (LAYOUT_RANGE | LAYOUT_SPLITTER | LAYOUT_RANGE_SPLITTER)) => {
                self.layout = layout_name(id);
                self.show(Page::Done);
            }
            (Page::Done, FINISH | ADVANCED) => return self.finish(),
            (_, BACK) => match self.page {
                Page::Done if self.mode == MODE_CONTROLLER => self.show(Page::Gearbox),
                Page::Done if self.mode != MODE_CONTROLLER => self.show(Page::Gearbox),
                Page::Type | Page::Done => self.show(Page::Method),
                Page::Gearbox if self.mode != MODE_CONTROLLER => self.show(Page::Method),
                Page::Gearbox => self.show(Page::Type),
                Page::Layout => self.show(Page::Gearbox),
                Page::Method => return Event::Cancel, // R32: forced wizard, the shared screen handler (back to the title is open: reader question NG-6)
            },
            _ => {}
        }
        Event::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// firstjob-complete B 2.3.
    #[test]
    fn keyboard_goes_method_gearbox_summary() {
        assert_eq!(page_after(Page::Method, KEYBOARD), Some(Page::Gearbox));
        assert_eq!(page_after(Page::Method, MOUSE), Some(Page::Gearbox));
        assert_eq!(page_after(Page::Gearbox, AUTOMATIC), Some(Page::Done));
        assert_eq!(page_after(Page::Gearbox, HSHIFTER), Some(Page::Layout));
        assert_eq!(page_after(Page::Method, CONTROLLER), Some(Page::Type));
    }
}
