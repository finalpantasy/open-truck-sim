//! The picture slideshow behind the menus before a career is loaded (firstjob spec A 2.5): stock draws no 3D scene
//! there, only the stills of `/material/ui/launcher/backgrounds`, each fading in, growing slowly and fading out.
//! The pictures are read from the player's install.

use std::time::Instant;

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::{AtlasId, Overlay, TexKind};

use super::screen::Fit;

const FOLDER: &str = "/material/ui/launcher/backgrounds";
const SEED: u32 = 1_953_781;
/// Stock's slideshow timers in microseconds (A 2.5 "Create"): display length, zoom length, fade length.
const DISPLAY_US: i64 = 20_000_000;
const ZOOM_US: i64 = 21_000_000;
const FADE_US: i64 = 3_000_000;
/// A lone picture never ends (A 2.5 "Pick next").
const ENDLESS_US: i64 = 253_402_297_200_000_000;
/// The box the picture grows towards: 1440 x 900 x 1.108 (A 2.5 "Tick").
const GROWN: [f32; 2] = [1595.52, 997.2];
const START: [f32; 2] = [1440.0, 900.0];

/// Stock's per-picture timers (A 2.5 "Pick next" and "Tick"). Pure: the frame time goes in, the picture box and
/// opacity come out, and `tick` says when the next picture is due.
#[derive(Clone, Debug, PartialEq)]
pub struct Slide {
    display_left: i64,
    zoom_left: i64,
    fade_left: i64,
    zoom_out: bool,
    fade_out: bool,
    pub opacity: f32,
    /// Box size (width, height) in design units; the box's left edge is x = 0 and it is centered vertically.
    pub size: [f32; 2],
    several: bool,
}

fn progress(len: i64, left: i64) -> f32 {
    if left <= 0 { 1.0 } else { ((len - left) as f32 / len as f32).clamp(0.0, 1.0) }
}

impl Slide {
    /// A fresh picture: opacity 0, the start box, timers full (A 2.5 "Pick next").
    pub fn new(pictures: usize) -> Slide {
        Slide { display_left: if pictures == 1 { ENDLESS_US } else { DISPLAY_US }, zoom_left: ZOOM_US, fade_left: FADE_US, zoom_out: false, fade_out: false, opacity: 0.0, size: START, several: pictures != 1 }
    }

    /// One frame of `dt` microseconds. True when a fade-out just ended: pick the next picture.
    pub fn tick(&mut self, dt: i64) -> bool {
        if self.display_left >= 1 {
            self.display_left -= dt;
            self.zoom_left -= dt;
            let mut p = progress(ZOOM_US, self.zoom_left);
            if self.zoom_out {
                p = 1.0 - p;
            }
            self.size = [START[0] + (GROWN[0] - START[0]) * p, START[1] + (GROWN[1] - START[1]) * p];
            if self.zoom_left < 1 {
                self.zoom_out = !self.zoom_out;
                self.zoom_left = ZOOM_US;
            }
            if self.fade_left < 1 && self.display_left.max(0) < FADE_US {
                self.fade_out = true;
                self.fade_left = FADE_US;
            }
        }
        if self.fade_left > 0 {
            self.fade_left -= dt;
            let a = progress(FADE_US, self.fade_left);
            let a = if self.fade_out { 1.0 - a } else { a };
            self.opacity = a.clamp(0.0, 1.0);
            if self.fade_out && self.fade_left <= 0 {
                return self.several;
            }
        }
        false
    }

    /// The box's top edge in design units, y up: centered vertically (y = (900 - height) x 0.5 from the top).
    pub fn box_y(&self) -> f32 {
        (900.0 - self.size[1]) * 0.5
    }
}

pub struct Background {
    names: Vec<String>,
    /// Loaded pictures by position in `names`: `None` not tried, `Some(None)` failed.
    loaded: Vec<Option<Option<AtlasId>>>,
    index: usize,
    slide: Slide,
    last: Instant,
}

impl Background {
    pub fn new(vfs: &Vfs) -> Background {
        let (files, _) = vfs.list(FOLDER);
        let mut names: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".mat")).map(str::to_string).collect();
        names.sort();
        shuffle(&mut names);
        let n = names.len();
        Background { loaded: vec![None; n], index: 0, slide: Slide::new(n), names, last: Instant::now() }
    }

    /// The next picture, from its fade-in (a refresh of the menu background: every refresh advances).
    pub fn next(&mut self) {
        if self.names.len() > 1 {
            self.index = (self.index + 1) % self.names.len();
        }
        self.slide = Slide::new(self.names.len());
    }

    pub fn draw(&mut self, o: &mut Overlay, r: &mut Renderer, vfs: &Vfs, fit: Fit) {
        let now = Instant::now();
        let dt = (now - self.last).as_micros() as i64;
        self.last = now;
        if self.names.is_empty() {
            return;
        }
        if self.slide.tick(dt) {
            self.next();
        }
        let i = self.index;
        let fresh = self.loaded[i].is_none();
        let atlas = *self.loaded[i].get_or_insert_with(|| {
            let path = format!("{FOLDER}/{}.tobj", self.names[i]);
            let t = vfs.texture(&path, 2048).map_err(|e| eprintln!("ots menu: {path}: {e}")).ok()?;
            o.add_texture(r, &t, TexKind::Color).map_err(|e| eprintln!("ots menu: {path}: {e}")).ok()
        });
        if fresh {
            // Loading is not frame time: the fade starts from the frame the picture is first drawn.
            self.last = Instant::now();
        }
        let Some(atlas) = atlas else { return };
        let [w, h] = self.slide.size;
        // The picture is drawn centered (`ka=center`) in its box and keeps its aspect.
        let [iw, ih] = o.atlas_size(atlas);
        let k = (w / iw.max(1) as f32).min(h / ih.max(1) as f32);
        let (pw, ph) = (iw as f32 * k, ih as f32 * k);
        let (left, top) = ((w - pw) * 0.5, 450.0 + ph * 0.5);
        let [x, y, rw, rh] = fit.rect([left, left + pw, top, top - ph]);
        o.image(atlas, x, y, rw, rh, [0.0, 0.0, 1.0, 1.0], [255, 255, 255, (self.slide.opacity * 255.0) as u8]);
    }
}

/// Stock's shuffle: for every i, swap with j drawn over the whole list from one MT19937.
fn shuffle(names: &mut [String]) {
    let mut mt = wts_freight::mt::Mt::new(SEED);
    let n = names.len() as u64;
    for i in 0..names.len() {
        let j = ((n * u64::from(mt.next())) >> 32) as usize;
        names.swap(i, j);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shuffled_order_is_the_specs() {
        let mut names: Vec<String> = (1..=14).map(|i| i.to_string()).collect();
        super::shuffle(&mut names);
        let got: Vec<u32> = names.iter().map(|n| n.parse().unwrap()).collect();
        assert_eq!(got, [12, 8, 7, 10, 1, 9, 11, 4, 5, 13, 3, 14, 2, 6]);
    }

    const FRAME: i64 = 16_667;

    /// Runs frames until `us` microseconds have passed; returns the slide.
    fn run(s: &mut Slide, us: i64) {
        for _ in 0..us / FRAME {
            s.tick(FRAME);
        }
    }

    /// A 5 worked example 9: opacity 0.5 at 1.5 s, 1 at 3 s.
    #[test]
    fn fade_in_follows_the_worked_example() {
        let mut s = Slide::new(14);
        run(&mut s, 1_500_000);
        assert!((s.opacity - 0.5).abs() < 0.01, "{}", s.opacity);
        run(&mut s, 1_520_000);
        assert_eq!(s.opacity, 1.0);
    }

    /// A 5 worked example 9: the box at t = 10 s is p = 10/21, size 1514.1 x 946.3, y = -23.1.
    #[test]
    fn box_at_ten_seconds_is_the_specs() {
        let mut s = Slide::new(14);
        run(&mut s, 10_000_000);
        assert!((s.size[0] - 1514.1).abs() < 0.2 && (s.size[1] - 946.3).abs() < 0.2, "{:?}", s.size);
        assert!((s.box_y() + 23.1).abs() < 0.2, "{}", s.box_y());
    }

    /// A 5 worked example 9: the fade-out starts just over 17 s, 0.5 at 18.5 s, and the next picture is due at about 20 s.
    #[test]
    fn fade_out_and_advance_at_the_fade_end() {
        let mut s = Slide::new(14);
        run(&mut s, 16_900_000);
        assert_eq!(s.opacity, 1.0);
        run(&mut s, 1_600_000);
        assert!((s.opacity - 0.5).abs() < 0.05, "{}", s.opacity);
        let mut t = 18_500_000;
        let mut due = None;
        while due.is_none() && t < 21_000_000 {
            if s.tick(FRAME) {
                due = Some(t);
            }
            t += FRAME;
        }
        let at = due.expect("the picture ends");
        assert!((19_900_000..=20_100_000).contains(&at), "{at}");
    }

    /// The zoom target is 1440 x 900 x 1.108 and a lone picture never ends.
    #[test]
    fn zoom_target_and_endless_single_picture() {
        assert!((GROWN[0] - 1440.0 * 1.108).abs() < 0.01 && (GROWN[1] - 900.0 * 1.108).abs() < 0.01);
        let mut s = Slide::new(1);
        for _ in 0..3_000 {
            assert!(!s.tick(FRAME));
        }
        assert_eq!(s.opacity, 1.0);
    }
}
