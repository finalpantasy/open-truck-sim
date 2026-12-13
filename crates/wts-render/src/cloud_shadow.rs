//! Cloud shadows on the sun term (behaviour spec render-frame.md FP, build rule FPg; sun-profile-post.md S4).
//!
//! Per keyframe pair the sky update builds at most two layers (weight, picture, area in metres, scroll speed in metres
//! per second). A sun pixel's light is multiplied by `min_i(1 + W_i (c_i - 1))`, clamped to 0..1, with `c_i` the red channel
//! of layer i's picture at `world(horizontal) / area + offset`. The offsets scroll by `speed / area x real dt` per frame
//! and wrap; each (picture, area) key starts at 0 the first time it is in the layer list.
//!
//! The factor is applied in `draw.frag` (sun diffuse and sun specular, after shadow and ambient occlusion; never the
//! ambient). This file holds the CPU side: the layer list, the scroll state and the factor arithmetic the shader repeats.

use std::sync::Arc;

use crate::daylight::{Climate, Profile};

/// The layer frame (spec render-frame.md FPj-1, FPj-7, read from code and measured): the environment orientation is `Qy(h) x Qx(-80 deg)`,
/// `h = 0` for a map origin latitude above 0 (both stock maps). A = q (1,0,0) = world +x and B = q (0,1,0) = (0, cos 80, -sin 80),
/// world axes, not the camera's. The picture coordinate is `u = frac(p.A / area_x - offset_u)`, `v = frac(p.B / area_y - offset_v)`
/// for the absolute world position `p` (height included), the lattice pinned to the world origin and the offset subtracted.
pub const AXIS_A: [f64; 3] = [1.0, 0.0, 0.0];
/// See [`AXIS_A`]: cos 80 deg, -sin 80 deg.
pub const AXIS_B: [f64; 3] = [0.0, 0.173_648_177_666_930_36, -0.984_807_753_012_208];

/// One cloud shadow layer.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// Weight `W` (the keyframe's `cloud_shadow_weight`, already scaled by `1 - t` / `t` in the two-layer case).
    pub weight: f32,
    /// Archive path of the 512x512 one-channel picture (`cloud_shadow_texture`); `None` for the empty string.
    pub texture: Option<Arc<str>>,
    /// Picture size in world metres (x, z).
    pub area: [f32; 2],
    /// Scroll speed in metres per second (x, z).
    pub speed: [f32; 2],
}

/// The layer list of one frame: none (a clear entry or `r_cloud_shadows 0`), one or two.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layers {
    pub list: Vec<Layer>,
}

fn layer_of(p: &Profile, entry: usize, weight_scale: f32) -> Layer {
    Layer {
        weight: p.get::<1>("cloud_shadow_weight", entry)[0] * weight_scale,
        texture: p.get_arc("cloud_shadow_texture", entry),
        area: p.get::<2>("cloud_shadow_area_size", entry),
        speed: p.get::<2>("cloud_shadow_speed", entry),
    }
}

/// S4 / S4a: one layer when both keyframes name the same picture and area, else one per keyframe, weighted `1 - t` and `t`.
/// A layer with weight 0 or no area is dropped (it can darken nothing).
pub fn layers_between(a: &Layer, b: &Layer, t: f32) -> Layers {
    let t = t.clamp(0.0, 1.0);
    let mut list = Vec::with_capacity(2);
    if a.texture == b.texture && a.area == b.area {
        let mix = |x: f32, y: f32| x + (y - x) * t;
        list.push(Layer { weight: mix(a.weight, b.weight), texture: a.texture.clone(), area: a.area, speed: [mix(a.speed[0], b.speed[0]), mix(a.speed[1], b.speed[1])] });
    } else {
        list.push(Layer { weight: a.weight * (1.0 - t), ..a.clone() });
        list.push(Layer { weight: b.weight * t, ..b.clone() });
    }
    list.retain(|l| l.weight > 0.0 && l.area[0] > 1e-5 && l.area[1] > 1e-5);
    Layers { list }
}

impl Climate {
    /// The cloud shadow layers at a clock hour (spec S4), each keyframe at its own sky entry.
    pub fn cloud_layers(&self, hours: f32) -> Layers {
        let hours = hours.rem_euclid(24.0);
        let (_, el) = crate::daylight::sun_angles(hours);
        let Some((a, b, w)) = self.around(el, self.rising_at(hours)) else { return Layers::default() };
        layers_between(&layer_of(a, self.entry_of(a), 1.0), &layer_of(b, self.entry_of(b), 1.0), w)
    }
}

/// `f = sat(1 + W (c - 1))` for one layer (FPa).
pub fn layer_factor(weight: f32, c: f32) -> f32 {
    (1.0 + weight * (c - 1.0)).clamp(0.0, 1.0)
}

/// The sun term's factor over a layer list and the picture values read for each: the smallest layer factor (two layers: `min`, not a
/// product), 1 for an empty list.
pub fn sun_factor(weights: &[f32], c: &[f32]) -> f32 {
    weights.iter().zip(c).map(|(&w, &c)| layer_factor(w, c)).fold(1.0, f32::min)
}

/// Offset change per second of one layer, picture fractions (FPj-3): the wind velocity `(speed_x, 0, speed_y)` in world (x, z) dotted
/// with each axis over its picture size. With h = 0: du = speed_x / area_x, dv = -0.9848 speed_y / area_y.
pub fn scroll_step(l: &Layer) -> [f32; 2] {
    let v = [f64::from(l.speed[0]), 0.0, f64::from(l.speed[1])];
    let dot = |a: [f64; 3]| a[0] * v[0] + a[1] * v[1] + a[2] * v[2];
    let q = |d: f64, area: f32| if area > 1e-5 { (d / f64::from(area)) as f32 } else { 0.0 };
    [q(dot(AXIS_A), l.area[0]), q(dot(AXIS_B), l.area[1])]
}

/// The scroll offsets, in picture fractions, keyed by (picture, area) (FPd).
#[derive(Debug, Default)]
pub struct Scroll {
    keys: Vec<(Option<Arc<str>>, [f32; 2], [f32; 2])>,
    /// `OTS_CLOUD_PHASE_S`: every offset is held at `speed / area x phase` (wrapped) instead of accumulating, so a still can be taken at the
    /// scroll position stock had that many real seconds after its key first appeared.
    phase: Option<f32>,
}

impl Scroll {
    /// A scroll held at the offsets reached `seconds` after the keys first appeared (see the `phase` field).
    pub fn at_phase(seconds: f32) -> Scroll {
        Scroll { keys: Vec::new(), phase: Some(seconds) }
    }

    /// One frame: a key not seen before is added at offset 0, then every layer in the list advances by `speed / area x dt`
    /// (`dt` in real seconds, not scaled by the game's time rate) and wraps into 0..1.
    pub fn advance(&mut self, layers: &Layers, dt: f32) {
        if self.phase.is_some() {
            return;
        }
        for l in &layers.list {
            let i = match self.keys.iter().position(|k| k.0 == l.texture && k.1 == l.area) {
                Some(i) => i,
                None => {
                    self.keys.push((l.texture.clone(), l.area, [0.0; 2]));
                    self.keys.len() - 1
                }
            };
            let off = &mut self.keys[i].2;
            // A degenerate area does not move (the stock rule: min(area) <= 1e-5).
            if l.area[0].min(l.area[1]) > 1e-5 {
                let d = scroll_step(l);
                for k in 0..2 {
                    off[k] = (off[k] + d[k] * dt).rem_euclid(1.0);
                }
            }
        }
    }

    /// The offset of a layer's key (0 until the key has been advanced once).
    pub fn offset(&self, l: &Layer) -> [f32; 2] {
        if let Some(s) = self.phase {
            let d = scroll_step(l);
            let o = |rate: f32, area: f32| if area > 1e-5 { f64::from(rate * s).rem_euclid(1.0) as f32 } else { 0.0 };
            return [o(d[0], l.area[0]), o(d[1], l.area[1])];
        }
        self.keys.iter().find(|k| k.0 == l.texture && k.1 == l.area).map_or([0.0; 2], |k| k.2)
    }
}

/// What the renderer draws a frame with: per layer the picture's texture slot, its weight and the picture mapping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct State {
    /// Bindless slots of the pictures (`NO_TEXTURE` for an unused or unloaded layer).
    pub slot: [u32; 2],
    pub weight: [f32; 2],
    /// Picture size in metres per layer (x, z); 0 for an unused layer.
    pub area: [[f32; 2]; 2],
    /// Scroll offsets in picture fractions per layer.
    pub offset: [[f32; 2]; 2],
}

impl Default for State {
    fn default() -> Self {
        State { slot: [crate::gpu_types::NO_TEXTURE; 2], weight: [0.0; 2], area: [[0.0; 2]; 2], offset: [[0.0; 2]; 2] }
    }
}

/// The picture coordinate of the camera's absolute world position for one layer, wrapped to 0..1 in f64 so the shader works in metres
/// relative to the camera (`uv = (rel.A / area_x, rel.B / area_y) + base`) without losing precision far from the origin:
/// `base = frac(cam.A / area - offset)` (FPj-4, FPj-7).
pub fn camera_base(cam: [f64; 3], area: [f32; 2], offset: [f32; 2]) -> [f32; 2] {
    let dot = |a: [f64; 3]| a[0] * cam[0] + a[1] * cam[1] + a[2] * cam[2];
    let f = |p: f64, a: f32, o: f32| if a > 0.0 { (p / f64::from(a) - f64::from(o)).rem_euclid(1.0) as f32 } else { 0.0 };
    [f(dot(AXIS_A), area[0], offset[0]), f(dot(AXIS_B), area[1], offset[1])]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(w: f32, tex: &str, area: f32, speed: [f32; 2]) -> Layer {
        Layer { weight: w, texture: (!tex.is_empty()).then(|| Arc::from(tex)), area: [area, area * 0.8], speed }
    }

    #[test]
    fn fpa_one_layer_factor_is_one_plus_w_times_c_minus_one() {
        // W 0.727 (the day capture): c 0 gives 1 - W = 0.273, c 1 gives 1.
        assert!((layer_factor(0.727, 0.0) - 0.273).abs() < 1e-6);
        assert_eq!(layer_factor(0.727, 1.0), 1.0);
        assert!((layer_factor(0.727, 0.5) - 0.6365).abs() < 1e-6);
        // Clamped to 0..1 (a weight above 1 or a c above 1).
        assert_eq!(layer_factor(1.2, 0.0), 0.0);
        assert_eq!(layer_factor(0.5, 1.5), 1.0);
    }

    #[test]
    fn fpa_two_layers_take_the_min_not_the_product() {
        let f = sun_factor(&[0.5, 0.4], &[0.2, 0.5]); // f1 = 0.6, f2 = 0.8
        assert!((f - 0.6).abs() < 1e-6);
        assert!(f > 0.6 * 0.8);
        assert_eq!(sun_factor(&[], &[]), 1.0);
    }

    #[test]
    fn fpa_factor_stays_inside_one_minus_w_and_one() {
        for i in 0..=10 {
            let f = layer_factor(0.82, i as f32 / 10.0);
            assert!(f >= 1.0 - 0.82 - 1e-6 && f <= 1.0);
        }
    }

    #[test]
    fn s4_same_picture_and_area_is_one_mixed_layer() {
        let a = layer(0.6, "cl_n05", 954.0, [4.0, 2.0]);
        let b = layer(0.8, "cl_n05", 954.0, [6.0, 4.0]);
        let l = layers_between(&a, &b, 0.25).list;
        assert_eq!(l.len(), 1);
        assert!((l[0].weight - 0.65).abs() < 1e-6);
        assert!((l[0].speed[0] - 4.5).abs() < 1e-6 && (l[0].speed[1] - 2.5).abs() < 1e-6);
    }

    #[test]
    fn s4a_different_pictures_are_two_layers_weighted_by_the_blend() {
        let a = layer(0.7, "cl_n05", 954.0, [5.0, 5.0]);
        let b = layer(1.0, "cl_n06", 600.0, [10.0, 14.0]);
        let l = layers_between(&a, &b, 0.26).list;
        assert_eq!(l.len(), 2);
        assert!((l[0].weight - 0.7 * 0.74).abs() < 1e-6 && (l[1].weight - 0.26).abs() < 1e-6);
        assert_eq!(l[1].speed, [10.0, 14.0]);
    }

    #[test]
    fn s4a_a_clear_keyframe_leaves_one_layer_and_two_clear_none() {
        let clear = layer(0.0, "", 0.0, [0.0; 2]);
        let cloud = layer(0.8, "cl_n05", 954.0, [5.0; 2]);
        assert_eq!(layers_between(&clear, &cloud, 0.5).list.len(), 1);
        assert!(layers_between(&clear, &clear, 0.5).list.is_empty());
        // Weight 0 at t = 0 drops the second layer of a mixed pair.
        assert_eq!(layers_between(&cloud, &layer(0.9, "cl_n06", 500.0, [1.0; 2]), 0.0).list.len(), 1);
    }

    #[test]
    fn fpd_offset_starts_at_zero_and_moves_by_speed_over_area_times_dt() {
        let l = layer(0.7, "cl_n05", 954.0, [5.17, 5.63]);
        let layers = Layers { list: vec![l.clone()] };
        let mut s = Scroll::default();
        assert_eq!(s.offset(&l), [0.0; 2]);
        s.advance(&layers, 1.0);
        let o = s.offset(&l);
        let dv = (-0.984_807_75 * 5.63 / (954.0f64 * 0.8)).rem_euclid(1.0) as f32;
        assert!((o[0] - 5.17 / 954.0).abs() < 1e-7 && (o[1] - dv).abs() < 1e-6, "{o:?} {dv}");
        s.advance(&layers, 2.0);
        assert!((s.offset(&l)[0] - 3.0 * 5.17 / 954.0).abs() < 1e-6);
    }

    #[test]
    fn fpd_offset_wraps_and_negative_speed_wraps_up() {
        let l = layer(0.7, "t", 100.0, [-10.0, 10.0]);
        let layers = Layers { list: vec![l.clone()] };
        let mut s = Scroll::default();
        s.advance(&layers, 15.0); // u: -1.5 -> 0.5; v: -0.9848 x 10 / 80 x 15 = -1.8465 -> 0.1535
        let o = s.offset(&l);
        let dv = (-0.984_807_75f64 * 10.0 / 80.0 * 15.0).rem_euclid(1.0) as f32;
        assert!((o[0] - 0.5).abs() < 1e-5 && (o[1] - dv).abs() < 1e-5, "{o:?}");
    }

    #[test]
    fn fpd_a_key_that_enters_later_starts_at_zero_and_keys_are_independent() {
        let a = layer(0.7, "a", 500.0, [5.0; 2]);
        let b = layer(0.7, "b", 500.0, [5.0; 2]);
        let mut s = Scroll::default();
        s.advance(&Layers { list: vec![a.clone()] }, 10.0);
        s.advance(&Layers { list: vec![a.clone(), b.clone()] }, 1.0);
        assert!((s.offset(&a)[0] - 11.0 * 5.0 / 500.0).abs() < 1e-6);
        assert!((s.offset(&b)[0] - 5.0 / 500.0).abs() < 1e-6);
        // Same picture at another area is another key.
        let a2 = layer(0.7, "a", 400.0, [5.0; 2]);
        assert_eq!(s.offset(&a2), [0.0; 2]);
    }

    #[test]
    fn fpd_a_degenerate_area_does_not_move() {
        let l = Layer { weight: 0.5, texture: None, area: [0.0, 100.0], speed: [5.0, 5.0] };
        let mut s = Scroll::default();
        s.advance(&Layers { list: vec![l.clone()] }, 1.0);
        assert_eq!(s.offset(&l), [0.0; 2]);
    }

    #[test]
    fn camera_base_wraps_in_f64_far_from_the_origin() {
        let b = camera_base([1.0e6 + 477.0, 0.0, -3.0e5 - 391.0], [954.0, 782.0], [0.25, 0.5]);
        let want_u = ((1.0e6 + 477.0) / 954.0 - 0.25f64).rem_euclid(1.0);
        let want_v = ((3.0e5 + 391.0) * 0.984_807_753_012_208 / 782.0 - 0.5f64).rem_euclid(1.0);
        assert!((f64::from(b[0]) - want_u).abs() < 1e-5 && (f64::from(b[1]) - want_v).abs() < 1e-5, "{b:?}");
    }

    #[test]
    fn a_held_phase_gives_speed_over_area_times_seconds_and_ignores_frames() {
        let l = layer(0.7, "cl_n05", 954.0, [5.17, 5.63]);
        let layers = Layers { list: vec![l.clone()] };
        let mut s = Scroll::at_phase(17.0);
        s.advance(&layers, 3.0);
        let o = s.offset(&l);
        let dv = (-0.984_807_75f64 * 17.0 * 5.63 / (954.0 * 0.8)).rem_euclid(1.0) as f32;
        assert!((o[0] - 17.0 * 5.17 / 954.0).abs() < 1e-6 && (o[1] - dv).abs() < 1e-5, "{o:?}");
        // Same offsets as a free-running scroll fed the same real seconds.
        let mut free = Scroll::default();
        for _ in 0..17 {
            free.advance(&layers, 1.0);
        }
        assert!((free.offset(&l)[0] - o[0]).abs() < 1e-5);
        // Phase 0 is offset 0; a long phase wraps.
        assert_eq!(Scroll::at_phase(0.0).offset(&l), [0.0; 2]);
        assert!(Scroll::at_phase(1.0e6).offset(&l)[0] < 1.0);
    }

    /// Spec FPj-7 (measured in two stock captures): the picture rows are world +x and (0, 0.1735, -0.9848), areas 954.5 and 782.2, and the
    /// offset enters with a minus sign (FPj-4); the picture coordinate uses the camera's height (one metre up is 0.174 m along v).
    #[test]
    fn the_picture_frame_is_the_measured_one() {
        assert_eq!(AXIS_A, [1.0, 0.0, 0.0]);
        assert!((AXIS_B[1] - 0.1735).abs() < 1e-3 && (AXIS_B[2] + 0.9848).abs() < 1e-3 && AXIS_B[0] == 0.0);
        let n: f64 = AXIS_B.iter().map(|c| c * c).sum();
        assert!((n - 1.0).abs() < 1e-12);
        let area = [954.5f32, 782.2];
        // 100 m up moves v by 17.36 m / 782.2; 100 m north (-z) moves it by 98.48 m / 782.2; x does not touch v.
        let b0 = camera_base([0.0, 0.0, 0.0], area, [0.0; 2]);
        let up = camera_base([0.0, 100.0, 0.0], area, [0.0; 2]);
        let north = camera_base([0.0, 0.0, -100.0], area, [0.0; 2]);
        let east = camera_base([100.0, 0.0, 0.0], area, [0.0; 2]);
        assert!((up[1] - b0[1] - 17.364_818 / 782.2).abs() < 1e-5 && (up[0] - b0[0]).abs() < 1e-6);
        assert!((north[1] - b0[1] - 98.480_775 / 782.2).abs() < 1e-5);
        assert!((east[0] - b0[0] - 100.0 / 954.5).abs() < 1e-5 && (east[1] - b0[1]).abs() < 1e-6);
        // The offset is subtracted: an offset of 0.25 moves the base back by a quarter picture.
        let o = camera_base([0.0, 0.0, 0.0], area, [0.25, 0.25]);
        assert!((o[0] - 0.75).abs() < 1e-6 && (o[1] - 0.75).abs() < 1e-6, "{o:?}");
    }

    /// FPj-3, FPj-7: a picture feature drifts downwind, along (+speed_x, +speed_y) in world (x, z). A feature at picture coordinate `u0` sits
    /// where `p.A / area_x - offset_u = u0`, so its world position changes with the offset: dp.A = area_x x d_offset_u.
    #[test]
    fn the_picture_scrolls_downwind() {
        let l = Layer { weight: 0.7, texture: None, area: [954.5, 782.2], speed: [3.0, 4.0] };
        let mut s = Scroll::default();
        s.advance(&Layers { list: vec![l.clone()] }, 1.0);
        let o = s.offset(&l);
        let signed = |v: f32| f64::from(if v > 0.5 { v - 1.0 } else { v }); // the offset wraps into 0..1
        let (dx, db) = (signed(o[0]) * 954.5, signed(o[1]) * 782.2);
        assert!((dx - 3.0).abs() < 1e-3, "x moves along +speed_x: {dx}");
        // The feature's B coordinate moved by speed.B = -0.9848 x speed_y: along world +z for positive speed_y.
        assert!((db - -0.984_807_75 * 4.0).abs() < 1e-3, "{db}");
        assert!(AXIS_B[2] < 0.0 && db < 0.0, "a negative B step is a positive z step");
    }
}
