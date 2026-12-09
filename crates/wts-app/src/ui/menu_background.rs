//! The picture slideshow behind the menus before a career is loaded (new-game spec 1.5): stock draws no 3D scene
//! there, only the stills of `/material/ui/launcher/backgrounds`, each fading through black and growing slowly.
//! The pictures are read from the player's install.

use std::time::Instant;

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::{AtlasId, Overlay, TexKind};

use super::screen::Fit;

const FOLDER: &str = "/material/ui/launcher/backgrounds";
const SEED: u32 = 1_953_781;
/// Seconds one picture is up, its fade at each end, and the zoom period.
const SHOW: f32 = 20.0;
const FADE: f32 = 3.0;
const ZOOM: f32 = 21.0;
/// The size the picture grows towards (the layout's box, 1.2 times the screen; not confirmed in the game).
const GROWN: [f32; 2] = [1728.0, 1080.0];

pub struct Background {
    names: Vec<String>,
    /// Loaded pictures by position in `names`: `None` not tried, `Some(None)` failed.
    loaded: Vec<Option<Option<AtlasId>>>,
    index: usize,
    since: Instant,
}

impl Background {
    pub fn new(vfs: &Vfs) -> Background {
        let (files, _) = vfs.list(FOLDER);
        let mut names: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".mat")).map(str::to_string).collect();
        names.sort();
        shuffle(&mut names);
        let n = names.len();
        Background { loaded: vec![None; n], index: 0, names, since: Instant::now() }
    }

    /// The next picture, from its fade-in (also on a change of screen).
    pub fn next(&mut self) {
        if self.names.len() > 1 {
            self.index = (self.index + 1) % self.names.len();
            self.since = Instant::now();
        }
    }

    pub fn draw(&mut self, o: &mut Overlay, r: &mut Renderer, vfs: &Vfs, fit: Fit) {
        if self.names.is_empty() {
            return;
        }
        if self.names.len() > 1 && self.since.elapsed().as_secs_f32() >= SHOW {
            self.next();
        }
        let i = self.index;
        let atlas = *self.loaded[i].get_or_insert_with(|| {
            let path = format!("{FOLDER}/{}.tobj", self.names[i]);
            let t = vfs.texture(&path, 2048).map_err(|e| eprintln!("ots menu: {path}: {e}")).ok()?;
            o.add_texture(r, &t, TexKind::Color).map_err(|e| eprintln!("ots menu: {path}: {e}")).ok()
        });
        let Some(atlas) = atlas else { return };
        // Loading may have taken a while: the fade starts from the frame the picture is first drawn.
        let t = self.since.elapsed().as_secs_f32();
        let alpha = (t / FADE).min((SHOW - t) / FADE).clamp(0.0, 1.0);
        let p = (t / ZOOM).clamp(0.0, 1.0);
        let (w, h) = (1440.0 + (GROWN[0] - 1440.0) * p, 900.0 + (GROWN[1] - 900.0) * p);
        // The box keeps its left edge and stays vertically centred; the picture keeps its aspect inside it.
        let [iw, ih] = o.atlas_size(atlas);
        let k = (w / iw.max(1) as f32).min(h / ih.max(1) as f32);
        let (pw, ph) = (iw as f32 * k, ih as f32 * k);
        let (left, top) = ((w - pw) * 0.5, 450.0 + ph * 0.5);
        let [x, y, rw, rh] = fit.rect([left, left + pw, top, top - ph]);
        o.image(atlas, x, y, rw, rh, [0.0, 0.0, 1.0, 1.0], [255, 255, 255, (alpha * 255.0) as u8]);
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
    #[test]
    fn shuffled_order_is_the_specs() {
        let mut names: Vec<String> = (1..=14).map(|i| i.to_string()).collect();
        super::shuffle(&mut names);
        let got: Vec<u32> = names.iter().map(|n| n.parse().unwrap()).collect();
        assert_eq!(got, [12, 8, 7, 10, 1, 9, 11, 4, 5, 13, 3, 14, 2, 6]);
    }
}
