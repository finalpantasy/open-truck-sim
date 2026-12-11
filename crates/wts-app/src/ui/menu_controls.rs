//! The Input Wizard (`/ui/options/input_wizard.sii`): the control-method page, the controller type and gearbox
//! pages and the closing page, as `specs/new-game.md` section 3.2 lists them. It opens by itself the first time a
//! career starts (the saved input mode is still 0) and records the player's choice in the settings.
//! Built from `specs/firstjob-complete.md` section B 2.3 (R24-R33): the page stack, the gearbox page after every method, the
//! summary page 100000 for Keyboard and Mouse, Skip only on the method page, Esc and Back as R32 states.
//! Not built (stubs, reader questions FJ-5 to FJ-7): the axes and bind pages 60000-90000 (R48, R49), the Steam page 110000,
//! device detection (R50, R51; Controls always asks for the controller type) and the template-ready test (R29).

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
const SUMMARY_FINISH: i32 = 100100;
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
const GROUPS: [&str; 6] = [
    "_nameless._.control.method.selection",
    "_nameless._.controller.type.selection",
    "_nameless._.gearbox.selection",
    "_nameless._.hshifter.layout.selection",
    "_nameless._.auto.cfg.done",
    "_nameless._.cfg.done",
];

/// Groups of pages that are not built here (the axes pages, the per-gearbox key setup, the controller API page).
const HIDDEN: [&str; 5] = [
    "_nameless._.axes.setup",
    "_nameless._.hshifter.gb.setup",
    "_nameless._.automatic.gb.setup",
    "_nameless._.sequential.gb.setup",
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

/// The wizard's pages, in the order of `GROUPS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    /// 10000
    Method,
    /// 20000
    Type,
    /// 30000
    Gearbox,
    /// 40000
    Layout,
    /// 50000 (controller template ready)
    Template,
    /// 100000 (summary)
    Summary,
}

/// R26, R27: the steering method numbers (0 keyboard, 1 mouse, 2 wheel, 3 gamepad or joystick).
const METHOD_KEYBOARD: u32 = 0;
const METHOD_MOUSE: u32 = 1;
const METHOD_WHEEL: u32 = 2;
const METHOD_GAMEPAD: u32 = 3;

/// R28: the page after the gearbox choice (and, for the H-shifter, after the layout page: the spec states the route only
/// for gearbox 0, 1 and 3; reader question FJ-5). Methods 2, 3 and 4 go to 50000 when the template is ready and to the
/// axes page 60000 when not; 60000 is not built and R29's readiness needs the stock config files, so those methods
/// stop at 50000 (stub, FJ-6). Every other method goes to the summary 100000.
fn after_gearbox(method: u32) -> Page {
    if matches!(method, 2..=4) { Page::Template } else { Page::Summary }
}

/// R26: the page a method button leads to. `CONTROLLER` is detection-dependent (R26, R50, R51; not built, FJ-7): the
/// controller type is asked on page 20000.
#[cfg_attr(not(test), allow(dead_code))]
fn page_after(page: Page, id: i32, method: u32) -> Option<Page> {
    match (page, id) {
        (Page::Method, KEYBOARD | MOUSE) => Some(Page::Gearbox),
        (Page::Method, CONTROLLER) => Some(Page::Type),
        (Page::Type, WHEEL | GAMEPAD) => Some(Page::Gearbox),
        (Page::Gearbox, SIMPLE | AUTOMATIC | SEQUENTIAL) => Some(after_gearbox(method)),
        (Page::Gearbox, HSHIFTER) => Some(Page::Layout),
        (Page::Layout, LAYOUT_RANGE | LAYOUT_SPLITTER | LAYOUT_RANGE_SPLITTER) => Some(after_gearbox(method)),
        _ => None,
    }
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
    /// R32: the pages left behind, newest last.
    stack: Vec<Page>,
    /// R23: opened over the launchpad with the input-configured cvar 0; the only way `front_end` opens it today.
    forced: bool,
    asking: bool,
    method: u32,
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
        let mut c = Controls { screen, boxes, page: Page::Method, stack: Vec::new(), forced: true, asking: false, method: METHOD_KEYBOARD, mode: MODE_KEYBOARD, gearbox: 3, layout: DEFAULT_LAYOUT, locale };
        c.begin();
        Ok(c)
    }

    /// R24: starts over on the first page, gearbox 3 (automatic), forced (R23: opened over the launchpad).
    pub fn begin(&mut self) {
        self.asking = false;
        self.forced = true;
        self.stack.clear();
        self.method = METHOD_KEYBOARD;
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

    /// Moves forward: the page left is pushed on the stack (R32).
    fn go(&mut self, page: Page) {
        self.stack.push(self.page);
        self.show(page);
    }

    fn show(&mut self, page: Page) {
        self.page = page;
        for g in HIDDEN {
            self.screen.show_under(g, false);
        }
        for (n, g) in GROUPS.iter().enumerate() {
            self.screen.show_under(g, n == page as usize);
        }
        // The `picture` group hangs under the H-shifter key page (90000, not built) in the script, not under a page built here.
        self.screen.show_under("_nameless._.picture", false);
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
        // 10010 is a child of the method group in the script: Skip exists on page 10000 only.
        self.screen.show(SKIP, page == Page::Method);
        let text = |k: &str, d: &str| self.locale.get(k).unwrap_or(d).to_string();
        let (title, body) = (text("cancel_wizard_t", "CONFIRMATION"), text("cancel_wizard", "Do you want to cancel the input wizard?"));
        self.boxes.set_label(BOX_TITLE, &title);
        self.boxes.set_label(BOX_TEXT, &body);
    }

    fn finish(&self) -> Event {
        Event::Finish { mode: self.mode, gearbox: self.gearbox }
    }

    /// R32 Back (widget 20 or the back action): pops the page stack; on page 10000 with an empty stack a forced wizard hands
    /// over to the shared screen handler (`Cancel`: back to the title, reader question NG-6) and a wizard opened from
    /// Options asks `@@cancel_wizard@@` first.
    fn back(&mut self) -> Event {
        match self.stack.pop() {
            Some(p) => {
                self.show(p);
                Event::None
            }
            None if self.forced => Event::Cancel,
            None => {
                self.asking = true;
                Event::None
            }
        }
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
            // R32 measured (B6.2): Esc on page 10000 of the forced wizard does nothing. Elsewhere it is the back action.
            (Page::Method, ESCAPE) if self.forced => {}
            (_, ESCAPE | BACK) => return self.back(),
            // R26 Skip: log "Wizard skipped.", method 0 (keyboard), gearbox 0 (simple), apply, close.
            (Page::Method, SKIP) => {
                self.method = METHOD_KEYBOARD;
                self.mode = MODE_KEYBOARD;
                self.gearbox = 0;
                return self.finish();
            }
            (Page::Method, KEYBOARD | MOUSE) => {
                (self.method, self.mode) = if id == KEYBOARD { (METHOD_KEYBOARD, MODE_KEYBOARD) } else { (METHOD_MOUSE, MODE_MOUSE) };
                self.go(Page::Gearbox); // R26: Keyboard and Mouse go to the gearbox page (30000)
            }
            (Page::Method, CONTROLLER) => {
                self.mode = MODE_CONTROLLER;
                self.go(Page::Type);
            }
            // R27: wheel is method 2, gamepad or joystick method 3.
            (Page::Type, WHEEL | GAMEPAD) => {
                self.method = if id == WHEEL { METHOD_WHEEL } else { METHOD_GAMEPAD };
                self.go(Page::Gearbox);
            }
            // R28: 0 simple, 3 automatic, 1 sequential.
            (Page::Gearbox, SIMPLE | AUTOMATIC | SEQUENTIAL) => {
                self.gearbox = match id {
                    SIMPLE => 0,
                    SEQUENTIAL => 1,
                    _ => 3,
                };
                self.go(after_gearbox(self.method));
            }
            (Page::Gearbox, HSHIFTER) => {
                self.gearbox = 2;
                self.go(Page::Layout);
            }
            (Page::Layout, LAYOUT_RANGE | LAYOUT_SPLITTER | LAYOUT_RANGE_SPLITTER) => {
                self.layout = layout_name(id);
                self.go(after_gearbox(self.method));
            }
            // R30: 50100 and 100100 Finish apply and close; 50110 Advanced would open the axes page 60000 (not built: finishes).
            (Page::Template, FINISH | ADVANCED) | (Page::Summary, SUMMARY_FINISH) => return self.finish(),
            // R30: 100110 opens the Steam overlay (no Steam here): nothing.
            _ => {}
        }
        Event::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// firstjob-complete B 2.3 R26, R28.
    #[test]
    fn keyboard_goes_method_gearbox_summary() {
        assert_eq!(page_after(Page::Method, KEYBOARD, 0), Some(Page::Gearbox));
        assert_eq!(page_after(Page::Method, MOUSE, 1), Some(Page::Gearbox));
        assert_eq!(page_after(Page::Gearbox, AUTOMATIC, 0), Some(Page::Summary));
        assert_eq!(page_after(Page::Gearbox, SEQUENTIAL, 1), Some(Page::Summary));
        assert_eq!(page_after(Page::Gearbox, HSHIFTER, 0), Some(Page::Layout));
        assert_eq!(page_after(Page::Method, CONTROLLER, 0), Some(Page::Type));
    }

    /// R28: methods 2, 3 and 4 do not go to the summary; R27: wheel is method 2, gamepad 3.
    #[test]
    fn controller_methods_leave_the_summary_route() {
        assert_eq!(after_gearbox(METHOD_WHEEL), Page::Template);
        assert_eq!(after_gearbox(METHOD_GAMEPAD), Page::Template);
        assert_eq!(after_gearbox(METHOD_KEYBOARD), Page::Summary);
        assert_eq!(after_gearbox(METHOD_MOUSE), Page::Summary);
    }
}
