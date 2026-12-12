//! Sun-shadow quality modes, atlas sizing, and cascade update helpers.
//!
//! Modes:
//! - `stock`: exact stock look (2048 cascades + 4096 far view, 1/4-tap hardware PCF).
//! - `stable`: 2048 cascades, 8-tap IGN-rotated Vogel-disk PCF, receiver-plane bias, all-cascade blending.
//! - `soft`: `stable` + contact-hardening PCSS (blocker search + variable-radius Vogel PCF).
//! - `ultra`: `soft` + 4096x4096 cascades + Bend-style Screen-Space Contact Shadows.

use glam::Vec3;

/// Default apparent angular radius of the sun disc in radians (~0.53 deg diameter).
pub const DEFAULT_SUN_RADIUS_RAD: f32 = 0.0093;
/// Cosine of ~0.25 degrees: sun directions closer than this do not invalidate all cascades.
pub const SUN_MOVE_COS_THRESHOLD: f32 = 0.999_990_5;
/// Direct sun/moon radiance below this threshold produces negligible shadow contrast.
pub const SUN_ACTIVE_THRESHOLD: f32 = 0.002;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
#[repr(u32)]
pub enum ShadowMode {
    #[default]
    Stock = 0,
    Stable = 1,
    Soft = 2,
    Ultra = 3,
}

impl ShadowMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stock" | "0" => Some(Self::Stock),
            "stable" | "1" => Some(Self::Stable),
            "soft" | "pcss" | "2" => Some(Self::Soft),
            "ultra" | "3" => Some(Self::Ultra),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Stock => "stock",
            Self::Stable => "stable",
            Self::Soft => "soft",
            Self::Ultra => "ultra",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowConfig {
    pub mode: ShadowMode,
    /// Side length of each of the 4 near cascades in texels (1024..=4096).
    pub cascade_res: u32,
    /// Side length of the far shadow view in texels (default 4096).
    pub far_res: u32,
    /// Enables Bend-style screen-space contact shadows when the G-buffer pre-pass is active.
    pub contact_shadows: bool,
    /// Apparent angular radius of the sun in radians (controls PCSS penumbra growth).
    pub sun_angular_radius: f32,
}

impl Default for ShadowConfig {
    fn default() -> Self {
        Self::for_mode(ShadowMode::Stock)
    }
}

impl ShadowConfig {
    pub fn for_mode(mode: ShadowMode) -> Self {
        let cascade_res = match mode {
            ShadowMode::Ultra => 4096,
            _ => 2048,
        };
        Self {
            mode,
            cascade_res,
            far_res: 4096,
            contact_shadows: mode == ShadowMode::Ultra,
            sun_angular_radius: DEFAULT_SUN_RADIUS_RAD,
        }
    }

    /// Reads `WTS_SHADOW_MODE` (`stock|stable|soft|ultra`), and optional overrides
    /// `WTS_SHADOW_RES`, `WTS_CONTACT_SHADOWS`, `WTS_SUN_RADIUS`.
    pub fn from_env() -> Self {
        let mode = std::env::var("WTS_SHADOW_MODE")
            .ok()
            .and_then(|v| ShadowMode::parse(&v))
            .unwrap_or_default();
        let mut cfg = Self::for_mode(mode);
        if let Some(res) = std::env::var("WTS_SHADOW_RES")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
        {
            cfg.cascade_res = res.clamp(512, 4096);
        }
        if let Some(cs) = std::env::var("WTS_CONTACT_SHADOWS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
        {
            cfg.contact_shadows = cs != 0;
        }
        if let Some(r) = std::env::var("WTS_SUN_RADIUS")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
        {
            cfg.sun_angular_radius = r.clamp(0.0005, 0.1);
        }
        cfg
    }

    /// Clamps `cascade_res` and `far_res` so the atlas (`2 * cascade_res + far_res` x `max(2 * cascade_res, far_res)`)
    /// fits within the device's `maxImageDimension2D`.
    pub fn clamped_for_device(mut self, max_dim: u32) -> Self {
        let max_casc = max_dim.saturating_sub(self.far_res) / 2;
        if max_casc >= 512 && self.cascade_res > max_casc {
            self.cascade_res = (max_casc / 256).max(2) * 256;
        }
        if self.cascade_res * 2 > max_dim {
            self.cascade_res = (max_dim / 2).max(512);
        }
        self
    }

    /// Atlas width and height in texels: 2x2 near cascades on the left, far view on the right.
    pub fn atlas_extent(self) -> (u32, u32) {
        let w = self.cascade_res * 2 + self.far_res;
        let h = (self.cascade_res * 2).max(self.far_res);
        (w, h)
    }
}

/// Returns true when the sun direction changed by more than ~0.25 degrees, preventing
/// unnecessary full-cascade invalidation on every 1-game-second clock tick.
pub fn sun_moved_enough(prev: Vec3, next: Vec3) -> bool {
    prev.dot(next) < SUN_MOVE_COS_THRESHOLD
}

/// Returns true when direct sun/moon radiance is strong enough to cast visible shadows.
pub fn sun_is_active(sun_color: [f32; 3]) -> bool {
    sun_color[0].max(sun_color[1]).max(sun_color[2]) > SUN_ACTIVE_THRESHOLD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_stock() {
        let cfg = ShadowConfig::default();
        assert_eq!(cfg.mode, ShadowMode::Stock);
        assert_eq!(cfg.cascade_res, 2048);
        assert_eq!(cfg.far_res, 4096);
        assert!(!cfg.contact_shadows);
        assert_eq!(cfg.atlas_extent(), (8192, 4096));
    }

    #[test]
    fn ultra_defaults_and_atlas_dimensions() {
        let cfg = ShadowConfig::for_mode(ShadowMode::Ultra);
        assert_eq!(cfg.mode, ShadowMode::Ultra);
        assert_eq!(cfg.cascade_res, 4096);
        assert!(cfg.contact_shadows);
        assert_eq!(cfg.atlas_extent(), (12288, 8192));
        // Device with 16384 limit keeps 4096; 8192 limit clamps cleanly.
        assert_eq!(cfg.clamped_for_device(16384).cascade_res, 4096);
        let clamped = cfg.clamped_for_device(8192);
        assert!(clamped.atlas_extent().0 <= 8192);
    }

    #[test]
    fn mode_parsing() {
        assert_eq!(ShadowMode::parse("stock"), Some(ShadowMode::Stock));
        assert_eq!(ShadowMode::parse("STABLE"), Some(ShadowMode::Stable));
        assert_eq!(ShadowMode::parse("pcss"), Some(ShadowMode::Soft));
        assert_eq!(ShadowMode::parse("soft"), Some(ShadowMode::Soft));
        assert_eq!(ShadowMode::parse("ultra"), Some(ShadowMode::Ultra));
        assert_eq!(ShadowMode::parse("unknown"), None);
    }

    #[test]
    fn sun_moved_hysteresis() {
        let a = Vec3::new(0.0, 0.5, 0.866_025_4).normalize();
        // 0.05 degrees -> should not invalidate.
        let small = (a + Vec3::new(0.0008, 0.0, 0.0)).normalize();
        assert!(!sun_moved_enough(a, small));
        // 0.5 degrees -> should invalidate.
        let big = (a + Vec3::new(0.01, 0.0, 0.0)).normalize();
        assert!(sun_moved_enough(a, big));
    }

    #[test]
    fn sun_active_threshold() {
        assert!(!sun_is_active([0.0, 0.0, 0.0]));
        assert!(!sun_is_active([0.001, 0.0015, 0.002]));
        assert!(sun_is_active([0.0021, 0.0, 0.0]));
        assert!(sun_is_active([1.0, 0.95, 0.9]));
    }
}
