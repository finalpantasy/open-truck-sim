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

/// Picture-to-world mapping of a layer: INFERRED (spec FPc leaves the axis order, signs and origin unread; they do not change
/// the statistics of `c`). Ours: u runs along world x and v along world z (the horizontal plane), both positive, origin at the
/// world origin: `uv = (x / area_x, z / area_y) + offset`.
pub const UV_AXES_INFERRED: &str = "u = world x / area_x + offset_u, v = world z / area_y + offset_v";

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

/// The scroll offsets, in picture fractions, keyed by (picture, area) (FPd).
#[derive(Debug, Default)]
pub struct Scroll {
    keys: Vec<(Option<Arc<str>>, [f32; 2], [f32; 2])>,
}

impl Scroll {
    /// One frame: a key not seen before is added at offset 0, then every layer in the list advances by `speed / area x dt`
    /// (`dt` in real seconds, not scaled by the game's time rate) and wraps into 0..1.
    pub fn advance(&mut self, layers: &Layers, dt: f32) {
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
                for k in 0..2 {
                    off[k] = (off[k] + l.speed[k] / l.area[k] * dt).rem_euclid(1.0);
                }
            }
        }
    }

    /// The offset of a layer's key (0 until the key has been advanced once).
    pub fn offset(&self, l: &Layer) -> [f32; 2] {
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

/// The picture coordinate of the camera's world position for one layer, wrapped to 0..1 in f64 so the shader works in metres
/// relative to the camera (`uv = rel / area + base`) without losing precision far from the origin.
pub fn camera_base(cam_x: f64, cam_z: f64, area: [f32; 2], offset: [f32; 2]) -> [f32; 2] {
    let f = |p: f64, a: f32, o: f32| if a > 0.0 { (p / f64::from(a) + f64::from(o)).rem_euclid(1.0) as f32 } else { 0.0 };
    [f(cam_x, area[0], offset[0]), f(cam_z, area[1], offset[1])]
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
        assert!((o[0] - 5.17 / 954.0).abs() < 1e-7 && (o[1] - 5.63 / (954.0 * 0.8)).abs() < 1e-7);
        s.advance(&layers, 2.0);
        assert!((s.offset(&l)[0] - 3.0 * 5.17 / 954.0).abs() < 1e-6);
    }

    #[test]
    fn fpd_offset_wraps_and_negative_speed_wraps_up() {
        let l = layer(0.7, "t", 100.0, [-10.0, 10.0]);
        let layers = Layers { list: vec![l.clone()] };
        let mut s = Scroll::default();
        s.advance(&layers, 15.0); // u: -1.5 -> 0.5; v: 10/80 x 15 = 1.875 -> 0.875
        let o = s.offset(&l);
        assert!((o[0] - 0.5).abs() < 1e-5 && (o[1] - 0.875).abs() < 1e-5, "{o:?}");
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
        let b = camera_base(1.0e6 + 477.0, -3.0e5 - 391.0, [954.0, 782.0], [0.25, 0.5]);
        let want_u = ((1.0e6 + 477.0) / 954.0 + 0.25f64).rem_euclid(1.0);
        let want_v = ((-3.0e5 - 391.0) / 782.0 + 0.5f64).rem_euclid(1.0);
        assert!((f64::from(b[0]) - want_u).abs() < 1e-5 && (f64::from(b[1]) - want_v).abs() < 1e-5, "{b:?}");
    }
}
