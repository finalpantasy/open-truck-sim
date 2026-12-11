//! The stock notice cards (specs/hud-driving.md section 1, slice row 14 and 15).
//!
//! Left: the tutorial hint card ("Start the ignition"), 376 x 180 at x 7, y 680 (design units, 1440 x 900).
//! Centre: the HUD notification card ("Engine off." / "Press E to start the engine."), 300 x 68 at x 570, y 792,
//! with an amber 4 px line at the bottom. Boxes, texts and triggers are from the spec; the open items are
//! placeholders: fade 0.25 s in and 0.5 s out (unmeasured), the bar fills over the 5 s fade-out delay (direction
//! unknown), no priority queue (one notice kind), the key letter is our engine key (not looked up from the bindings),
//! and texts are the English `hint_ignition_*` and `engine_off_*` strings written here, not read from the locale files.
//! `OTS_HINTS=0` is `g_show_tutorial_hints 0`, `OTS_NOTICES=0` is `g_hud_notifications_keep_hidden 1`.

use std::sync::atomic::{AtomicBool, Ordering};
use wts_render::overlay::Overlay;

const BG_MAIN: [u8; 4] = [0x1E, 0x20, 0x22, 0xFF];
const BG_DARK: [u8; 4] = [0x17, 0x18, 0x19, 0xBF];
const TEXT: [u8; 4] = [0xE6, 0xE6, 0xE6, 0xFF];
const AMBER: [u8; 4] = [0xFF, 0xAE, 0x00, 0xFF];
const FADE_IN: f32 = 0.25;
const FADE_OUT: f32 = 0.5;
/// `complete_fadeout_delay` of the driving hints.
const LINGER: f64 = 5.0;

static JOB_ON: AtomicBool = AtomicBool::new(false);

/// The advisor says whether a job is active (the ignition hint starts only with one).
pub fn job(on: bool) {
    JOB_ON.store(on, Ordering::Relaxed);
}

#[derive(Default)]
pub struct Notices {
    centre: f32,
    tutorial: f32,
    /// The hint is up (first_hints.rs says which card) and how long the engine has run since (None while waiting).
    active: bool,
    done_for: Option<f64>,
    /// Index of the card in the driver and its (title, body); read again only when the card changes.
    idx: Option<usize>,
    card: Option<(String, String)>,
}

fn blend(a: [u8; 4], k: f32) -> [u8; 4] {
    [a[0], a[1], a[2], (f32::from(a[3]) * k.clamp(0.0, 1.0)).round() as u8]
}

fn step(v: f32, on: bool, dt: f32) -> f32 {
    if on { (v + dt / FADE_IN).min(1.0) } else { (v - dt / FADE_OUT).max(0.0) }
}

/// Lines a wrapped text has at most; the rest joins the last line.
const MAX_LINES: usize = 8;

/// Greedy word wrap of `text` (words split by single spaces) without allocation: the byte ranges
/// of its lines and their count. `too_wide` says whether a candidate line overflows; a single
/// word that overflows still gets its own line.
pub(crate) fn wrap(text: &str, mut too_wide: impl FnMut(&str) -> bool) -> ([(usize, usize); MAX_LINES], usize) {
    let mut lines = [(0, 0); MAX_LINES];
    let (mut n, mut start, mut end) = (0, 0, 0);
    let mut at = 0;
    for word in text.split(' ') {
        let word_end = at + word.len();
        if end > start && n + 1 < MAX_LINES && too_wide(&text[start..word_end]) {
            lines[n] = (start, end);
            n += 1;
            start = at;
        }
        end = word_end;
        at = word_end + 1;
    }
    lines[n] = (start, end);
    (lines, n + 1)
}

impl Notices {
    /// Advances the cards. `engine` is the engine running; the ignition hint is "engine off with a job active, once".
    pub fn update(&mut self, dt: f64, engine: bool) {
        // The two settings, read once: this runs every frame, and `var_os` allocates on Windows.
        static SETTINGS: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
        let (hints, notices) = *SETTINGS.get_or_init(|| (std::env::var_os("OTS_HINTS").is_none_or(|v| v != "0"), std::env::var_os("OTS_NOTICES").is_none_or(|v| v != "0")));
        // The card is the install's hint data run by first_hints.rs (D 2.7 R27-R31): which hint, when it starts, completes or cancels.
        let idx = crate::first_hints::tick(dt, engine, JOB_ON.load(Ordering::Relaxed), hints);
        if idx != self.idx {
            self.idx = idx;
            self.card = idx.and_then(crate::first_hints::card);
            self.done_for = None;
        }
        self.active = self.card.is_some();
        if self.active && engine {
            *self.done_for.get_or_insert(0.0) += dt;
        }
        let f = dt as f32;
        self.centre = step(self.centre, !engine && notices, f);
        self.tutorial = step(self.tutorial, self.active, f);
    }

    pub fn draw(&self, o: &mut Overlay, (w, h): (f32, f32), small: usize, medium: usize) {
        let u = h / 900.0;
        if self.centre > 0.0 {
            // Anchored at the window centre: x 570..870 of the 1440 design width.
            let x = w / 2.0 - 150.0 * u;
            let (ww, hh) = (300.0 * u, 68.0 * u);
            let y = 40.0 * u;
            o.rect(x, y, ww, hh, blend(BG_DARK, self.centre));
            o.rect(x, y + hh - 4.0 * u, ww, 4.0 * u, blend(AMBER, self.centre));
            for (i, line) in ["Engine off.", "Press E to start the engine."].iter().enumerate() {
                let face = if i == 0 { medium } else { small };
                let tw = o.text_width(face, line);
                o.text(face, x + (ww - tw) / 2.0, y + 8.0 * u + i as f32 * 26.0 * u, blend(TEXT, self.centre), line);
            }
        }
        if self.tutorial > 0.0 {
            let k = self.tutorial;
            let (x, ww) = (7.0 * u, 376.0 * u);
            let top = 40.0 * u;
            o.rect(x, top, ww, 66.0 * u, blend(BG_MAIN, k));
            o.rect(x, top + 66.0 * u, ww, 114.0 * u, blend(BG_DARK, k));
            // The hint icon: a placeholder disc with an "i" (the real icon is a texture), amber as in the stock shot.
            o.rect(27.0 * u, top + 15.0 * u, 36.0 * u, 36.0 * u, blend(AMBER, k));
            let iw = o.text_width(medium, "i");
            o.text(medium, 27.0 * u + (36.0 * u - iw) / 2.0, top + 15.0 * u + 4.0 * u, blend(BG_MAIN, k), "i");
            let (title, body) = self.card.as_ref().map_or(("", ""), |(t, b)| (t.as_str(), b.as_str()));
            o.text(medium, 73.0 * u, top + 20.0 * u, blend(TEXT, k), title);
            // Body: wrapped to 336 design units.
            let mut y = top + 80.0 * u;
            let (lines, n) = wrap(body, |s| o.text_width(small, s) > 336.0 * u);
            for &(a, b) in &lines[..n] {
                o.text(small, 27.0 * u, y, blend(TEXT, k), &body[a..b]);
                y += 22.0 * u;
            }
            // Progress bar on the seam: fills over the fade-out delay (direction is a placeholder).
            let fill = self.done_for.map_or(0.0, |t| (t / LINGER) as f32).clamp(0.0, 1.0);
            o.rect(x, top + 65.0 * u, ww * fill, 2.0 * u, blend([255, 255, 255, 255], k));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::wrap;

    fn lines(text: &str, width: usize) -> Vec<&str> {
        let (l, n) = wrap(text, |s| s.len() > width);
        l[..n].iter().map(|&(a, b)| &text[a..b]).collect()
    }

    /// The tutorial body wraps word by word into fixed ranges (it used to build Strings every frame).
    #[test]
    fn wrap_breaks_between_words() {
        assert_eq!(lines("Use E to start the ignition.", 100), ["Use E to start the ignition."]);
        assert_eq!(lines("Use E to start the ignition.", 12), ["Use E to", "start the", "ignition."]);
        assert_eq!(lines("overlong word", 3), ["overlong", "word"]);
        assert_eq!(lines("", 10), [""]);
    }
}
