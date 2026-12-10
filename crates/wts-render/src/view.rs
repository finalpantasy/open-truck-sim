//! The view-distance setting: one step from "potato" to "ultra" that moves the
//! object draw distance, the sun-shadow distance and cascade count, and the
//! vegetation distances together.

/// Far edge of each sun-shadow cascade, metres from the camera: the fixed splits 0-12, 12-36,
/// 36-100 and 100-200 m (render-frame spec 3.1). Past them a far view covers 100-2000 m.
pub const CASCADE_FAR: [f32; 4] = [12.0, 36.0, 100.0, 200.0];
/// The alternate split table for close camera views (spec 3.1): 0-2, 2-27, 27-100, 100-200 m.
pub const CASCADE_FAR_CLOSE: [f32; 4] = [2.0, 27.0, 100.0, 200.0];
/// The far shadow view reaches this far at the steps that draw it (all four cascades).
pub const SHADOW_FAR_M: f32 = 2000.0;

/// Five steps. `Potato` draws less than the real game at its lowest settings,
/// `Ultra` more than at its highest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum ViewDistance {
    Potato = 0,
    Low = 1,
    #[default]
    Medium = 2,
    High = 3,
    Ultra = 4,
}

/// What one step means, in metres and pixels. Filled by [`ViewDistance::params`];
/// a caller may change single values before handing it to the renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewParams {
    /// Objects (everything that is not vegetation) are drawn up to here.
    pub object_m: f32,
    /// Anything whose bounding sphere is smaller than this radius on screen
    /// (output pixels) is skipped.
    pub min_pixels: f32,
    /// Sun-shadow cascades in use, 0..=4; shadows end at `CASCADE_FAR[cascades - 1]`
    /// unless the far view is on.
    pub cascades: u32,
    /// The far shadow view (100 to 2000 m, [`SHADOW_FAR_M`]) is drawn; it needs all four cascades.
    pub far_shadow: bool,
    /// Trees and bushes are drawn up to here.
    pub vegetation_m: f32,
    /// Trees cast sun shadows up to here.
    pub tree_shadow_m: f32,
    /// Small plants (bounding radius under `plant_radius_m`) cast sun shadows up to here.
    pub plant_shadow_m: f32,
    pub plant_radius_m: f32,
    /// Vegetation switches to a coarser LOD this many times sooner than other objects.
    pub veg_lod_scale: f32,
    /// Vegetation takes the 3x3 shadow filter up to here and one filtered tap beyond.
    pub veg_soft_shadow_m: f32,
}

impl ViewDistance {
    pub const ALL: [ViewDistance; 5] = [ViewDistance::Potato, ViewDistance::Low, ViewDistance::Medium, ViewDistance::High, ViewDistance::Ultra];

    /// Step 0..=4; larger values give `Ultra`.
    pub fn from_step(step: u32) -> Self {
        Self::ALL[step.min(4) as usize]
    }

    /// GPU memory for streamed textures at this step, bytes: 256 MiB at the
    /// lowest step, doubling up to 4 GiB.
    pub fn texture_budget(self) -> u64 {
        (256u64 << 20) << (self as u32)
    }

    pub fn step(self) -> u32 {
        self as u32
    }

    pub fn name(self) -> &'static str {
        ["potato", "low", "medium", "high", "ultra"][self as usize]
    }

    /// From env `WTS_VIEW=0..4` (or a step name), read once. `None` when unset or unreadable.
    pub fn from_env() -> Option<Self> {
        static V: std::sync::OnceLock<Option<ViewDistance>> = std::sync::OnceLock::new();
        *V.get_or_init(|| {
            let v = std::env::var("WTS_VIEW").ok()?;
            let v = v.trim().to_lowercase();
            v.parse::<u32>().ok().map(Self::from_step).or_else(|| Self::ALL.into_iter().find(|s| s.name() == v))
        })
    }

    pub fn params(self) -> ViewParams {
        //                                    object  px    casc  veg     tree   plant  lod  soft
        let (o, px, c, v, t, p, l, s) = match self {
            ViewDistance::Potato => (1000.0, 3.0, 2, 300.0, 50.0, 0.0, 4.0, 15.0),
            ViewDistance::Low => (2000.0, 1.5, 3, 600.0, 100.0, 15.0, 3.0, 30.0),
            ViewDistance::Medium => (4000.0, 0.5, 4, 1200.0, 250.0, 30.0, 2.0, 50.0),
            ViewDistance::High => (6000.0, 0.35, 4, 2500.0, 400.0, 60.0, 1.5, 80.0),
            ViewDistance::Ultra => (10000.0, 0.25, 4, 5000.0, 900.0, 120.0, 1.0, 150.0),
        };
        ViewParams { object_m: o, min_pixels: px, cascades: c, far_shadow: self >= ViewDistance::High, vegetation_m: v, tree_shadow_m: t, plant_shadow_m: p, plant_radius_m: 2.5, veg_lod_scale: l, veg_soft_shadow_m: s }
    }
}

impl ViewParams {
    /// Sun shadows reach this far, metres.
    pub fn shadow_m(&self) -> f32 {
        match self.cascades { 0 => 0.0, c if c >= 4 && self.far_shadow => SHADOW_FAR_M, c => CASCADE_FAR[c as usize - 1] }
    }

    /// Applies `key=value` pairs (comma separated) from env `WTS_VIEW_SET`, for
    /// tuning without a rebuild. Keys are the field names.
    pub fn with_env_overrides(mut self) -> Self {
        let Ok(set) = std::env::var("WTS_VIEW_SET") else { return self };
        for pair in set.split(',') {
            let Some((k, v)) = pair.split_once('=') else { continue };
            let Ok(v) = v.trim().parse::<f32>() else { continue };
            match k.trim() {
                "object_m" => self.object_m = v,
                "min_pixels" => self.min_pixels = v,
                "cascades" => self.cascades = (v as u32).min(4),
                "far_shadow" => self.far_shadow = v != 0.0,
                "vegetation_m" => self.vegetation_m = v,
                "tree_shadow_m" => self.tree_shadow_m = v,
                "plant_shadow_m" => self.plant_shadow_m = v,
                "plant_radius_m" => self.plant_radius_m = v,
                "veg_lod_scale" => self.veg_lod_scale = v,
                "veg_soft_shadow_m" => self.veg_soft_shadow_m = v,
                other => eprintln!("WTS_VIEW_SET: unknown key {other}"),
            }
        }
        self
    }
}

/// Item view range (world-items-complete.md V2.3): the pop distance of an item with view byte `b`, metres from the
/// camera to the item's bounds in the ground plane: `1.1 x (10 x b) + 0.125`.
pub fn item_view_range_m(view_byte: u8) -> f32 {
    1.1 * (10.0 * view_byte as f32) + 0.125
}

/// V2.4, the x and z axes of the range shape: false when the item's ground-plane bounds (`min`/`max` as `[x, z]`,
/// world metres) lie wholly outside the square of half-width [`item_view_range_m`] around the camera `cam` (`[x, z]`).
/// Height is ignored (the shape spans +-10,000 m vertically). The two diagonal axes of the octagon are not applied
/// yet: the units of the stored diagonal bounds are an open question (reader-questions.md, 2026-12-09), so this test
/// keeps a few more items than the game near the octagon corners and never drops one the game keeps.
pub fn item_in_view_range(cam: [f32; 2], min: [f32; 2], max: [f32; 2], view_byte: u8) -> bool {
    let r = item_view_range_m(view_byte);
    (0..2).all(|a| min[a] <= cam[a] + r && max[a] >= cam[a] - r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_grow_together() {
        for w in ViewDistance::ALL.windows(2) {
            let (a, b) = (w[0].params(), w[1].params());
            assert!(a.object_m < b.object_m && a.vegetation_m < b.vegetation_m);
            assert!(a.shadow_m() <= b.shadow_m() && a.cascades <= b.cascades);
            assert!(a.tree_shadow_m < b.tree_shadow_m && a.plant_shadow_m < b.plant_shadow_m);
            assert!(a.min_pixels > b.min_pixels && a.veg_lod_scale >= b.veg_lod_scale);
        }
        assert_eq!(ViewDistance::from_step(9), ViewDistance::Ultra);
        assert_eq!(ViewDistance::default().step(), 2);
    }

    // world-items-complete.md V2.3 and its table rows: byte 40 -> 440.125 m, byte 12 -> 132.125 m.
    #[test]
    fn item_range_matches_the_spec_rows() {
        assert!((item_view_range_m(40) - 440.125).abs() < 1e-3);
        assert!((item_view_range_m(12) - 132.125).abs() < 1e-3);
        assert!((item_view_range_m(90) - 990.125).abs() < 1e-3);
    }

    // V2.4: measured to the bounds, not the origin; height ignored.
    #[test]
    fn item_range_is_measured_to_the_bounds() {
        let (min, max) = ([1000.0, 0.0], [1100.0, 50.0]);
        assert!(item_in_view_range([1000.0 - 440.0, 10.0], min, max, 40));
        assert!(!item_in_view_range([1000.0 - 440.2, 10.0], min, max, 40));
        assert!(item_in_view_range([1100.0 + 440.0, 10.0], min, max, 40));
        assert!(!item_in_view_range([1100.0 + 440.2, 10.0], min, max, 40));
        assert!(item_in_view_range([1050.0, 25.0], min, max, 40));
        assert!(!item_in_view_range([1050.0, -441.0], min, max, 40));
    }
}
