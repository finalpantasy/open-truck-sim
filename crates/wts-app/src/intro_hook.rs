//! The game intro boxes in the world (`ui/menu_intro.rs`), behind `--intro`: after the load the four boxes
//! of `intro_1` .. `intro_4` show over the world, the first job's cargo, company and city fill the fourth,
//! and the driving keys are held back until the last page is taken (Enter or the button) or Escape or the X closes
//! the box (firstjob-complete C 2.1 step 15a-15c): page 1 shows 2.0 s after the box is created, and no timer ever closes it. When they end, [`finished`] is true: the save writer sets `player.flags` bit 2.
//! It plays whatever `g_cutscenes` says: only the camera part of the stock cutscene is skipped here.
//!
//! Hooks in `play.rs`: `want`, `frame` (drawn with the HUD overlay), `key` and `event` (window events).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::KeyCode;

use crate::ui::menu_intro::{Event, Intro};
use crate::ui::screen::Fit;
use crate::ui::Assets;

/// `--script`: the scripted driver presses Enter on each shown page, a second apart, the way a player takes the pages.
static SCRIPT: AtomicBool = AtomicBool::new(false);
static WANT: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static FINISHED: AtomicBool = AtomicBool::new(false);
static POINTER: Mutex<([f32; 2], bool)> = Mutex::new(([0.0; 2], false));

struct Boxes {
    intro: Intro,
    assets: Assets,
    /// Seconds the current page has been up (the scripted driver's pacing).
    page_s: f64,
}

static STATE: Mutex<Option<Boxes>> = Mutex::new(None);
static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// `--intro` was given: the boxes open as soon as the first job's card is known.
pub fn want(on: bool) {
    WANT.store(on, Ordering::Relaxed);
}

/// A scripted run takes the pages with Enter (C 2.1 step 15b), it does not skip the rule.
pub fn script(on: bool) {
    SCRIPT.store(on, Ordering::Relaxed);
}

/// The scripted driver's pacing: Enter once a page has been up for this long.
pub(crate) const SCRIPT_PAGE_S: f64 = 1.0;

/// The boxes are up: the driving keys do not reach the truck.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// The boxes have been taken or skipped: the save writer sets `player.flags` bit 2.
pub fn finished() -> bool {
    FINISHED.load(Ordering::Relaxed)
}

/// The cargo's shown name from `/def/cargo/<token>.sii` (`name: "Bitumen"`), the token's words without it.
/// The cargo's shown name ("Big Tires"): the locale text of the definition's `name`, the same as the job card.
pub(crate) fn cargo_name(vfs: &Vfs, token: &str) -> String {
    crate::fly::play::job_menu::cargo_title(vfs, token)
}
/// One frame: opens the boxes when wanted and the job is known, draws them, takes a click on the button.
pub fn frame(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, window: (u32, u32)) {
    if !WANT.load(Ordering::Relaxed) {
        return;
    }
    let Ok(mut state) = STATE.lock() else { return };
    if state.is_none() && !FINISHED.load(Ordering::Relaxed) {
        let Some(card) = crate::ui::route::job() else { return };
        let Ok(mut assets) = Assets::new(vfs) else { return };
        crate::ui::screen::fix_text_templates(vfs, &mut assets);
        let Ok(mut intro) = Intro::new(vfs, &mut assets, o, r) else {
            FINISHED.store(true, Ordering::Relaxed);
            return;
        };
        intro.begin(&cargo_name(vfs, &card.cargo), &card.company, &card.city);
        *state = Some(Boxes { intro, assets, page_s: 0.0 });
        ACTIVE.store(true, Ordering::Relaxed);
    }
    let Some(b) = state.as_mut() else { return };
    // C 2.1 step 15a-15c: the box exists at once, page 1 shows 2.0 s later, and nothing ever advances it by time.
    let now = std::time::Instant::now();
    let mut dt = 0.0;
    if let Ok(mut last) = LAST.lock() {
        dt = last.replace(now).map_or(0.0, |l| now.duration_since(l).as_secs_f64().min(0.25));
        b.intro.tick(dt);
    }
    if !b.intro.visible() {
        return;
    }
    if SCRIPT.load(Ordering::Relaxed) && script_due(&mut b.page_s, dt) {
        if b.intro.enter() == Event::Done {
            end(&mut state);
            return;
        }
    }
    let fit = Fit::new((window.0 as f32, window.1 as f32));
    let (cursor, click) = {
        let Ok(mut p) = POINTER.lock() else { return };
        (p.0, std::mem::take(&mut p.1))
    };
    b.intro.screen().draw(o, &b.assets, fit, None, None);
    if click {
        let at = fit.design(cursor);
        let hit = b.intro.screen().items.iter().find(|i| i.visible && i.is_button() && at[0] >= i.coords[0] && at[0] <= i.coords[1] && at[1] <= i.coords[2] && at[1] >= i.coords[3]).map(|i| i.id);
        if let Some(id) = hit
            && b.intro.act(id) == Event::Done
        {
            end(&mut state);
        }
    }
}

fn end(state: &mut Option<Boxes>) {
    println!("intro: boxes closed (page keys, the button or Escape); control handed over");
    *state = None;
    ACTIVE.store(false, Ordering::Relaxed);
    FINISHED.store(true, Ordering::Relaxed);
    WANT.store(false, Ordering::Relaxed);
}

/// The scripted driver presses Enter once the page has been up `SCRIPT_PAGE_S`; true when it does.
fn script_due(page_s: &mut f64, dt: f64) -> bool {
    *page_s += dt;
    if *page_s < SCRIPT_PAGE_S {
        return false;
    }
    *page_s = 0.0;
    true
}

/// A key press while the boxes are up: Enter or numpad Enter (0.1 s repeat guard) takes the page, Escape ends the box. True when taken.
pub fn key(code: KeyCode) -> bool {
    if !active() {
        return false;
    }
    let Ok(mut state) = STATE.lock() else { return true };
    let done = match (state.as_mut(), code) {
        (Some(b), KeyCode::Enter | KeyCode::NumpadEnter) => b.intro.enter() == Event::Done,
        (Some(b), KeyCode::Escape) => b.intro.escape() == Event::Done,
        _ => false,
    };
    if done {
        end(&mut state);
    }
    true
}

/// The mouse for the button.
pub fn event(e: &WindowEvent) {
    if !active() {
        return;
    }
    let Ok(mut p) = POINTER.lock() else { return };
    match e {
        WindowEvent::CursorMoved { position, .. } => p.0 = [position.x as f32, position.y as f32],
        WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => p.1 = true,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_presses_once_per_second() {
        let mut t = 0.0;
        assert!(!script_due(&mut t, 0.5));
        assert!(script_due(&mut t, 0.6));
        assert!(!script_due(&mut t, 0.9));
        assert!(script_due(&mut t, 0.2));
    }
}
