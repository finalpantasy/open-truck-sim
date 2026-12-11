//! The stock HUD mirror (slice row 13): a picture of the cab's right (passenger, "far") mirror pinned to the
//! right edge of the screen, drawn over the 3D view in the seat and the outside views at any speed.
//!
//! Behaviour from `specs/hud-mirrors.md` (wts-re): `g_mirrors` 0 none, 1 right window only, 2 both, 3 left
//! window (the driver's, "close") only; default 1. `g_mirrors_visibility_setup` default 5 = 0b0101: bits 0-1
//! hold the mode for the interior-class cameras, bits 2-3 the mode for every other camera. The key steps the
//! mode of the camera class in use, 1, 2, 3, 0, 1 ...; shown and hidden at once, no fade.
//!
//! Layout: a 1440 x 900 design space (y up) scaled by screen height / 900, the right window pinned to the
//! right edge and the left one to the left. Group box 200 x 263 units, top at y 829; the picture sits 4 units
//! inside it and the white frame (tinted) is the 4 units around it. At 1280 x 720 the right picture is
//! x 1110 to 1264, y 60 to 264.
//!
//! The picture is the cab's own mirror camera for the same slot (slot 2 right, slot 0 left), read from the
//! mirror sheet the renderer already draws (`Renderer::mirror_sheet`), so it costs no extra view;
//! `force_mirror_views` keeps that view drawn while the glass is out of sight.
//!
//! Measured (specs/hud-mirrors.md 4, 6): the HUD view is the cab main-mirror camera itself, 30 x 56.37 degrees, near
//! 0.1 m, far 80 m; the box shows v 0.15 to 0.85 of the target at full width; frame BF191817 (near-black, 75% alpha).
//! Still open: the tonemap on the target, the FOV formula per truck, and the key (stock F2 is the city list here, F4).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

use wts_render::overlay::{AtlasId, Overlay};
use wts_render::Renderer;

/// `g_mirrors_visibility_setup` default.
pub(crate) const DEFAULT_SETUP: u8 = 5;
/// Design space of the stock UI, units.
const DESIGN_H: f32 = 900.0;
const DESIGN_W: f32 = 1440.0;
/// The 1 x 2 group: width and height, the top (y up) and the picture's inset, units.
const GROUP: [f32; 2] = [200.0, 263.0];
const GROUP_TOP: f32 = 829.0;
const INSET: f32 = 4.0;
/// Left edge of the right window's group in the design space (pinned to the right edge) and of the left one's.
const RIGHT_X: f32 = 1224.0;
const LEFT_X: f32 = 15.0;
/// The frame: `clr_mirror_frame` = BF191817 (ABGR: near-black, 75% alpha; specs/hud-driving.md). The 78, 97, 128 seen in
/// a stock picture is that over the scene.
const FRAME_TINT: [u8; 4] = [0x17, 0x18, 0x19, 0xBF];
/// The part of the target the 1 x 2 group shows, v from 0.15 to 0.85 at full width (specs/hud-mirrors.md 4).
const V_SHOWN: [f32; 2] = [0.15, 0.85];

static SETUP: AtomicU8 = AtomicU8::new(DEFAULT_SETUP);

/// What the mirror code published this frame: the camera class and the sheet rectangle of each window's view.
#[derive(Clone, Copy, Default)]
struct Published {
    interior: bool,
    /// `[left, right]`: the view's part of the mirror sheet (x, y, w, h in 0..1), when the truck has one.
    rect: [Option<[f32; 4]>; 2],
}

static PUBLISHED: Mutex<Published> = Mutex::new(Published { interior: true, rect: [None, None] });

/// The mode of one camera class in a setup value.
pub(crate) fn mode_of(setup: u8, interior: bool) -> u8 {
    (setup >> if interior { 0 } else { 2 }) & 3
}

/// The setup value with that class's mode replaced.
pub(crate) fn with_mode(setup: u8, interior: bool, mode: u8) -> u8 {
    let shift = if interior { 0 } else { 2 };
    (setup & !(3 << shift)) | ((mode & 3) << shift)
}

/// The next mode: 1, 2, 3, 0, 1 ...
pub(crate) fn next_mode(mode: u8) -> u8 {
    (mode + 1) & 3
}

/// Which windows a mode shows: `[left, right]`.
pub(crate) fn windows(mode: u8) -> [bool; 2] {
    [matches!(mode, 2 | 3), matches!(mode, 1 | 2)]
}

/// `g_mirrors_keep_hidden` nonzero hides both windows whatever the mode (cameras-mirrors-complete R37 [code], section 6).
#[allow(dead_code)]
pub(crate) fn windows_kept(shown: [bool; 2], keep_hidden: bool) -> [bool; 2] {
    if keep_hidden { [false, false] } else { shown }
}

/// With the vehicle camera's mirrored-view flag the HUD windows swap sides (cameras-mirrors-complete R36 [code]; whether a
/// stock ATS truck sets it is RUN CM-3, expected none).
#[allow(dead_code)]
pub(crate) fn windows_sided(shown: [bool; 2], mirrored_view: bool) -> [bool; 2] {
    if mirrored_view { [shown[1], shown[0]] } else { shown }
}

/// The key: step the mode of the camera class in use.
pub(crate) fn cycle() {
    let interior = PUBLISHED.lock().map_or(true, |p| p.interior);
    let _ = SETUP.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |s| Some(with_mode(s, interior, next_mode(mode_of(s, interior)))));
}

/// Called by the mirror code each frame: the camera class, and the sheet rectangle of the left and right main
/// views. Returns which windows are shown and have a view: those views stay drawn.
pub(crate) fn publish(interior: bool, rect: [Option<[f32; 4]>; 2]) -> [bool; 2] {
    if let Ok(mut p) = PUBLISHED.lock() {
        *p = Published { interior, rect };
    }
    let shown = windows(mode_of(SETUP.load(Ordering::Relaxed), interior));
    [shown[0] && rect[0].is_some(), shown[1] && rect[1].is_some()]
}

/// Picture box of a window on screen, pixels: x, y (from the top), w, h. `right` picks the right window.
pub(crate) fn picture_box(right: bool, screen: (f32, f32)) -> [f32; 4] {
    let s = screen.1 / DESIGN_H;
    let x = if right { screen.0 - (DESIGN_W - RIGHT_X - INSET) * s } else { (LEFT_X + INSET) * s };
    [x.round(), ((DESIGN_H - GROUP_TOP + INSET) * s).round(), ((GROUP[0] - 2.0 * INSET) * s).round(), ((GROUP[1] - 2.0 * INSET) * s).round()]
}

/// The shown part of a view's sheet rectangle (x, y, w, h in 0..1) as u0, v0, u1, v1, inset half a texel against
/// bleed from the next view.
pub(crate) fn crop(rect: [f32; 4], sheet: [u32; 2]) -> [f32; 4] {
    let [x, y, w, h] = rect;
    let (hx, hy) = (0.5 / sheet[0] as f32, 0.5 / sheet[1] as f32);
    [x + hx, y + h * V_SHOWN[0] + hy, x + w - hx, y + h * V_SHOWN[1] - hy]
}

/// The overlay half: the sheet as an atlas of the HUD's overlay.
#[derive(Default)]
pub(crate) struct Picture {
    atlas: Option<(AtlasId, [u32; 2])>,
}

impl Picture {
    /// Before the frame's overlay is built: registers the sheet once the renderer has made it.
    pub(crate) fn prepare(&mut self, r: &Renderer, o: &mut Overlay) {
        if self.atlas.is_none()
            && let Some((view, size)) = r.mirror_sheet()
            && let Ok(id) = o.add_view(r, view, size)
        {
            self.atlas = Some((id, size));
        }
    }

    /// Adds the windows the mode shows to the overlay frame (after `begin`).
    pub(crate) fn draw(&self, o: &mut Overlay, screen: (f32, f32)) {
        let Some((atlas, size)) = self.atlas else { return };
        let p = PUBLISHED.lock().map_or_else(|_| Published::default(), |p| *p);
        let shown = windows(mode_of(SETUP.load(Ordering::Relaxed), p.interior));
        let s = screen.1 / DESIGN_H;
        for right in [false, true] {
            let side = usize::from(right);
            let (Some(rect), true) = (p.rect[side], shown[side]) else { continue };
            let [x, y, w, h] = picture_box(right, screen);
            let frame = (INSET * s).round().max(1.0);
            o.rect(x - frame, y - frame, w + 2.0 * frame, h + 2.0 * frame, FRAME_TINT);
            // The sheet holds the camera's own picture; the glass mirrors it through its UV, so a HUD box turns it too
            // (stock shows the truck's side on the left of the right window).
            let [u0, v0, u1, v1] = crop(rect, size);
            o.image(atlas, x, y, w, h, [u1, v0, u0, v1], [255; 4]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_setup_is_mode_one_in_every_camera() {
        assert_eq!(DEFAULT_SETUP, 0b0101);
        assert_eq!((mode_of(DEFAULT_SETUP, true), mode_of(DEFAULT_SETUP, false)), (1, 1));
        assert_eq!(windows(1), [false, true], "mode 1 is the right (passenger) window only");
    }

    #[test]
    fn the_key_steps_one_two_three_zero() {
        let mut m = 1;
        let seen: Vec<u8> = (0..5)
            .map(|_| {
                let k = m;
                m = next_mode(m);
                k
            })
            .collect();
        assert_eq!(seen, [1, 2, 3, 0, 1]);
        assert_eq!([windows(0), windows(2), windows(3)], [[false, false], [true, true], [true, false]]);
    }

    #[test]
    fn a_class_keeps_its_own_bits() {
        let s = with_mode(DEFAULT_SETUP, true, 3);
        assert_eq!((mode_of(s, true), mode_of(s, false)), (3, 1));
        let s = with_mode(s, false, 0);
        assert_eq!((mode_of(s, true), mode_of(s, false)), (3, 0));
    }

    #[test]
    fn right_box_at_720p_is_the_stock_picture() {
        let b = picture_box(true, (1280.0, 720.0));
        assert_eq!(b, [1110.0, 60.0, 154.0, 204.0]);
        assert_eq!((b[0] + b[2], b[1] + b[3]), (1264.0, 264.0));
        assert_eq!(picture_box(false, (1280.0, 720.0))[0], 15.0);
    }

    #[test]
    fn the_crop_is_the_middle_seventy_percent_at_full_width() {
        let rect = [0.5, 0.0, 0.5, 512.0 / 896.0];
        let uv = crop(rect, [768, 896]);
        assert!((uv[0] - 0.5).abs() < 0.001 && (uv[2] - 1.0).abs() < 0.001);
        let (v0, v1) = (uv[1] / rect[3], uv[3] / rect[3]);
        assert!((v0 - 0.15).abs() < 0.01 && (v1 - 0.85).abs() < 0.01, "{v0} {v1}");
        // 256 x 512 target, 0.7 of its height: 0.71 aspect against the 0.75 box.
        assert!((256.0_f32 / (512.0 * 0.7) - 0.714).abs() < 0.01);
    }

    #[test]
    // cameras-mirrors-complete R36, R37
    fn keep_hidden_hides_both_and_mirrored_view_swaps_the_sides() {
        assert_eq!(windows_kept(windows(2), true), [false, false]);
        assert_eq!(windows_kept(windows(3), false), [true, false]);
        assert_eq!(windows_sided(windows(3), true), [false, true]);
        assert_eq!(windows_sided(windows(3), false), [true, false]);
    }
}
