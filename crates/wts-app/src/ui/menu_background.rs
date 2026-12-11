//! The picture slideshow behind the menus before a career is loaded (firstjob-complete.md A 2.5): stock draws no 3D scene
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

    /// The next picture, from its fade-in (A 2.5 "Pick next"). Called only when a fade-out ends (A 2.5 "Tick" 2). Stock also picks
    /// on a backdrop refresh, but the spec names no refresh point past the first show (reader-questions.md, fj-b2), so no page
    /// change advances the picture.
    fn pick_next(&mut self) {
        self.index = next_index(self.index, self.names.len());
        self.slide = Slide::new(self.names.len());
    }

    pub fn draw(&mut self, o: &mut Overlay, r: &mut Renderer, vfs: &Vfs, window: (f32, f32)) {
        let now = Instant::now();
        let dt = (now - self.last).as_micros() as i64;
        self.last = now;
        if self.names.is_empty() {
            return;
        }
        if self.slide.tick(dt) {
            self.pick_next();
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
        let [x, y, rw, rh] = picture_rect(window, self.slide.size, o.atlas_size(atlas));
        o.image(atlas, x, y, rw, rh, PICTURE_UV,[255, 255, 255, (self.slide.opacity * 255.0) as u8]);
    }
}

/// A 2.5 "Pick next": index = (index + 1) mod n; one picture stays itself.
fn next_index(index: usize, n: usize) -> usize {
    if n > 1 { (index + 1) % n } else { index }
}

/// Only texels 0..3277 x 0..2048 of the 4096 x 2048 texture are drawn: `txt.launcher.image` has `right=p3277 bottom=p2048` (A 2.5 "Picture fit" 2).
const PICTURE_UV: [f32; 4] = [0.0, 0.0, 3277.0 / 4096.0, 1.0];

/// The picture rectangle in window pixels (x, y, w, h) (A 2.5 "Picture fit"): the background window is stretched to the whole
/// window (x by W/1440, y by H/900); its box (`size` design units, left edge 0, centered vertically) holds the drawn part of the
/// texture at its own aspect, fitted inside (`ka=center`) and centered. `tex` is the whole texture's size.
pub fn picture_rect(window: (f32, f32), size: [f32; 2], tex: [u32; 2]) -> [f32; 4] {
    let (sx, sy) = (window.0 / 1440.0, window.1 / 900.0);
    let (bw, bh) = (size[0] * sx, size[1] * sy);
    let by = (900.0 - size[1]) * 0.5 * sy;
    let aspect = tex[0].max(1) as f32 * (PICTURE_UV[2] - PICTURE_UV[0]) / (tex[1].max(1) as f32 * (PICTURE_UV[3] - PICTURE_UV[1]));
    let pw = bw.min(bh * aspect);
    let ph = pw / aspect;
    [(bw - pw) * 0.5, by + (bh - ph) * 0.5, pw, ph]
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

    /// A 2.5, A56, A60: the MT19937 seed 1953781 and the swap shuffle give the stock order of the 14 pictures.
    #[test]
    fn shuffled_order_is_the_specs() {
        let mut names: Vec<String> = (1..=14).map(|i| i.to_string()).collect();
        super::shuffle(&mut names);
        let got: Vec<u32> = names.iter().map(|n| n.parse().unwrap()).collect();
        assert_eq!(got, [12, 8, 7, 10, 1, 9, 11, 4, 5, 13, 3, 14, 2, 6]);
    }

    /// A 2.5 picture fit 3-4, A57: at the start box the image is 1152 x 720 px at 1280 x 720 (columns 0..63 black); at s = 1.047 the
    /// left edge is 67 px (stock: columns 0..66 exactly 0, 67 onward not).
    #[test]
    fn picture_fit_leaves_the_black_band() {
        let r = picture_rect((1280.0, 720.0), [1440.0, 900.0], [4096, 2048]);
        // 3277 of 4096 texels is 0.80005 of the width: 63.96 px, not exactly 64.
        assert!((r[0] - 64.0).abs() < 0.1 && r[1] == 0.0 && (r[2] - 1152.0).abs() < 0.2 && r[3] == 720.0, "{r:?}");
        let s = 1.047;
        let r = picture_rect((1280.0, 720.0), [1440.0 * s, 900.0 * s], [4096, 2048]);
        assert!((r[0] - 67.0).abs() < 0.1 && (r[2] - 1152.0 * s).abs() < 0.1, "{r:?}");
        // A 16:10 window: the picture fills the box exactly (item 5).
        let r = picture_rect((1440.0, 900.0), [1440.0, 900.0], [4096, 2048]);
        assert!(r[0] == 0.0 && r[2] == 1440.0 && (r[3] - 900.0).abs() < 0.1, "{r:?}");
    }

    const FRAME: i64 = 16_667;

    /// Runs frames until `us` microseconds have passed; returns the slide.
    fn run(s: &mut Slide, us: i64) {
        for _ in 0..us / FRAME {
            s.tick(FRAME);
        }
    }

    /// A 2.5, A57, A 5 worked example 9: opacity 0.5 at 1.5 s, 1 at 3 s.
    #[test]
    fn fade_in_follows_the_worked_example() {
        let mut s = Slide::new(14);
        run(&mut s, 1_500_000);
        assert!((s.opacity - 0.5).abs() < 0.01, "{}", s.opacity);
        run(&mut s, 1_520_000);
        assert_eq!(s.opacity, 1.0);
    }

    /// A 2.5, A57, A 5 worked example 9: the box at t = 10 s is p = 10/21, size 1514.1 x 946.3, y = -23.1.
    #[test]
    fn box_at_ten_seconds_is_the_specs() {
        let mut s = Slide::new(14);
        run(&mut s, 10_000_000);
        assert!((s.size[0] - 1514.1).abs() < 0.2 && (s.size[1] - 946.3).abs() < 0.2, "{:?}", s.size);
        assert!((s.box_y() + 23.1).abs() < 0.2, "{}", s.box_y());
    }

    /// A 2.5, A57, A58, A 5 worked example 9: the fade-out starts just over 17 s, 0.5 at 18.5 s, and the next picture is due at about 20 s.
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

    /// A 2.5 "Pick next": the index wraps at n, a lone picture stays.
    #[test]
    fn next_index_wraps() {
        assert_eq!(next_index(13, 14), 0);
        assert_eq!(next_index(3, 14), 4);
        assert_eq!(next_index(0, 1), 0);
    }

    /// A 2.5, A55, A57: the zoom target is 1440 x 900 x 1.108 and a lone picture never ends.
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
