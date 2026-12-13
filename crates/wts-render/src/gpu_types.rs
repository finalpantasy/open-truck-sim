//! The Rust side of the structs in `shaders/common.glsl`.

use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub struct DrawItem {
    /// instance, material, vertex base, index base
    pub a: [u32; 4],
    /// meshlet base, meshlet-vertex base, meshlet-triangle base, lod count
    pub b: [u32; 4],
    pub sphere: [f32; 4],
    /// first index, index count, first meshlet, meshlet count
    pub lods: [[u32; 4]; 4],
    pub lod_error: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub struct Instance {
    /// Position (high part, or the sector-local position for a chunk instance); w: largest axis scale.
    pub hi: [f32; 4],
    /// Position, low part; w: chunk slot + 1, or 0 for a whole-scene instance.
    pub lo: [f32; 4],
    pub c0: [f32; 4],
    pub c1: [f32; 4],
    pub c2: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub struct Material {
    /// base texture (`NO_TEXTURE` = none), `MAT_*` flags, second layer, third layer
    pub m: [u32; 4],
    /// diffuse colour; a: `add_ambient`
    pub tint: [f32; 4],
    /// effect kind (`FX_*`), -, -, -
    pub k: [u32; 4],
    /// specular colour; a: shininess
    pub spec: [f32; 4],
    /// normal map texture (`NO_TEXTURE` = none), its UV set (0, 1 or 2), -, -
    pub n: [u32; 4],
}

impl Material {
    /// A plain one-texture material (`FX_DIF`), no specular.
    pub fn plain(texture: u32, flags: u32, tint: [f32; 3]) -> Self {
        Material {
            m: [texture, flags, NO_TEXTURE, NO_TEXTURE],
            tint: [tint[0], tint[1], tint[2], 0.0],
            k: [FX_DIF, 0, 0, 0],
            spec: [0.0, 0.0, 0.0, 1.0],
            n: [NO_TEXTURE, 0, 0, 0],
        }
    }
}

/// What the surface shader computes (docs/materials.md section 4). Keep in step with common.glsl.
pub const FX_DIF: u32 = 0;
/// `dif.spec.amod.dif.spec`: over (UV 1) laid on the base through mask (UV 1) and vertex alpha.
pub const FX_AMOD: u32 = 1;
/// `dif.spec.mult.dif.spec`: base times mult (UV 1).
pub const FX_MULT: u32 = 2;
/// `dif.spec.mult.dif.spec.iamod.dif.spec`: base times mult (UV 1) times iamod (UV 2), faded by vertex alpha.
pub const FX_MULT_IAMOD: u32 = 3;
/// `dif.weight.dif`, `dif.spec.weight.weight.dif.spec.weight`: base to over (UV 1) by vertex alpha.
pub const FX_WEIGHT: u32 = 4;
/// `dif.spec.over.dif.opac`: over (UV 1) laid on by its own alpha.
pub const FX_OVER_OPAC: u32 = 5;
/// `dif.spec.oclu`: base times the red of oclu (UV 1).
pub const FX_OCLU: u32 = 6;
/// `leaves`.
pub const FX_LEAVES: u32 = 7;
/// `grass`: lit as the ground under it (normal straight up).
pub const FX_GRASS: u32 = 8;

/// `dif.spec.weight.weight.dif.spec.weight...tg0.tg1`: both layers tiled from the world position (`k[1]`, `k[2]` hold the tile sizes in metres as f32 bits), mixed by vertex alpha.
pub const FX_WEIGHT_TG: u32 = 15;
/// Generated two-layer ground, for a terrain quad whose materials A and B differ (spec format-unknowns, answers
/// 2026-12-07 (b); terrain-transition-placeholder.md 4): A's base to B's base (`m[2]`), both on UV 0, mixed by vertex
/// alpha. `k[1]` B's diffuse, `k[2]` B's specular (both `pack_paint`), `k[3]` B's shininess (f32 bits). See
/// `scene::ground_pair_info`.
pub const FX_GROUND2: u32 = 16;
/// `glass`: see-through, tinted, with the environment reflection (always has `ENV_ON`).
pub const FX_GLASS: u32 = 9;
/// `truckpaint`: base times vertex colour times the paint colour (already in `tint`).
pub const FX_PAINT: u32 = 10;
/// `lamp`: `dif.spec` plus the base colour where the mask (second layer, UV 1) says a lamp is lit.
pub const FX_LAMP: u32 = 11;
/// `ui.rfx` on a sign board: an atlas image or frame, cut out at half alpha, casts no shadow (wts-world signs.rs).
pub const FX_SIGN: u32 = 12;
/// `ui.font.msdf.rfx` on a sign board: text out of a multi-channel distance field, `spec.a` holds the field's range in texels.
pub const FX_MSDF: u32 = 13;
/// `unlit.tex` (docs/materials.md 4.26): the texture times the diffuse colour, no vertex colour.
pub const FX_UNLIT: u32 = 14;

/// Bits 24.. of `Material::k[1]`: the material reflects the environment.
pub const ENV_ON: u32 = 1 << 24;
/// No Fresnel term (`nofresnel` effects).
pub const ENV_NOFRESNEL: u32 = 2 << 24;
/// Schlick's Fresnel from the bias alone (glass, truckpaint) instead of bias + scale * (1 - cos).
pub const ENV_SCHLICK: u32 = 4 << 24;
/// The reflection is multiplied by the vertex colour times 2 (`weight` effects, truckpaint).
pub const ENV_WEIGHT: u32 = 8 << 24;
/// A vehicle part: it reflects the vehicle environment (`env_vehicle` in `common.glsl`), and its glass is
/// one-sided with a multiplying tint.
pub const ENV_VEHICLE: u32 = 16 << 24;
/// The material names a blurred reflection map (`fuzzy`, `soft`, `brushed`): no cloud shapes, a wide horizon.
pub const ENV_SOFT: u32 = 32 << 24;
/// Flip-flake truck paint: `k[3]` holds the flip colour (rgb, times diffuse) and flip_strength (a), 0..1 bytes.
pub const ENV_FLIP: u32 = 64 << 24;

/// `Material::k[1..4]` of a material that reflects the environment or is glass:
/// `[env_factor as 3 bytes of 0..2 | flags, Fresnel bias and scale as 16 bits of 0..4 each,
/// glass tint and opacity as 4 bytes of 0..1]`. Unpacked in `shaders/draw.frag`.
pub fn pack_env(env_factor: [f32; 3], flags: u32, fresnel: [f32; 2], tint: [f32; 4]) -> [u32; 3] {
    let b = |v: f32, top: f32, max: f32| ((v / top).clamp(0.0, 1.0) * max).round() as u32;
    [
        b(env_factor[0], 2.0, 255.0)
            | b(env_factor[1], 2.0, 255.0) << 8
            | b(env_factor[2], 2.0, 255.0) << 16
            | flags,
        b(fresnel[0], 4.0, 65535.0) | b(fresnel[1], 4.0, 65535.0) << 16,
        b(tint[0], 1.0, 255.0)
            | b(tint[1], 1.0, 255.0) << 8
            | b(tint[2], 1.0, 255.0) << 16
            | b(tint[3], 1.0, 255.0) << 24,
    ]
}

pub const MAT_CUTOUT: u32 = 1;
pub const MAT_BLEND: u32 = 2;
pub const MAT_WATER: u32 = 4;
/// Trees, bushes and grass: own draw distance, LOD scale and shadow range.
pub const MAT_VEG: u32 = 8;
/// Shines by itself at night where the base alpha says so (`dif.lum`, `building.*`).
pub const MAT_GLOW: u32 = 16;
/// A quad that only adds light, at night (`light.tex`, `lightmap.night`).
pub const MAT_LIGHT: u32 = 32;
/// A lit signal lamp: drawn in its tint colour as it is, no sun, shadow, fog or tone curve.
pub const MAT_LAMP: u32 = 64;
/// A `decal` effect: lies in the plane under it, so its vertices are pulled toward the eye in the vertex stage (common.glsl `view_clip_mat`, docs/road-paint.md).
pub const MAT_DECAL: u32 = 1024;
/// The `mult` blend flavor: the layer multiplies what is behind it (docs/materials.md section 5).
pub const MAT_MULT: u32 = 2048;
/// Truck paint with a mask sheet (second layer); colours in `n[2]`, `n[3]`, `k[3]` ([`pack_paint`]).
pub const MAT_PAINTMASK: u32 = 65536;
/// With `MAT_PAINTMASK`: airbrush flavor.
pub const MAT_AIRBRUSH: u32 = 131072;
/// With `MAT_PAINTMASK`: the mask sheet is on UV set 2.
pub const MAT_ALTUV: u32 = 262144;

/// A paint mask colour in 10 bits a channel, square root coded so dark paints keep their steps (`unpack_paint` in common.glsl).
pub fn pack_paint(c: [f32; 3]) -> u32 {
    let q = |v: f32| (v.clamp(0.0, 1.0).sqrt() * 1023.0).round() as u32;
    q(c[0]) | q(c[1]) << 10 | q(c[2]) << 20
}
/// Cast no sun shadow: terrain, road and sidewalk ground (spec terrain-edges.md 4). Set per draw by the sector loader.
pub const MAT_NOCAST: u32 = 8192;
/// The effect name has no `.shadow` token: the stock effect has no shadow-map program, so it cannot cast.
pub const MAT_NO_SHADOW_FX: u32 = 16384;
/// A detail-vegetation tuft (`eut2.leaves.instanced.detveg`): the vertex colour is the instance tint in rgb and the model's vertex red in alpha (spec yard-rows-14-17 11.1).
pub const MAT_DETAIL: u32 = 32768;
/// Chunk slots (matches MAX_CHUNKS in common.glsl).
pub const MAX_CHUNKS: u32 = 1024;
pub const NO_TEXTURE: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Frame {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub cam_hi: [f32; 4],
    pub cam_lo: [f32; 4],
    pub planes: [[f32; 4]; 5],
    pub sun: [f32; 4],
    pub fog: [f32; 4],
    pub horizon: [f32; 4],
    pub zenith: [f32; 4],
    pub params: [f32; 4],
    pub flags: [u32; 4],
    pub shadow_vp: [[[f32; 4]; 4]; 5],
    pub shadow_info: [[f32; 4]; 5],
    pub sun_color: [f32; 4],
    pub sky_amb: [f32; 4],
    /// Lamp states of the moving object, 0 to 1: parking lights, low beam, brake, reverse.
    pub lamps: [f32; 4],
    /// Signal lamps of the moving object, 0 to 1: left arrow lit, right arrow lit, high beam.
    pub signals: [f32; 4],
    /// The dash backlight's slot colours (rgb, w unused), slots 0 to 7: the interior's `dashboard_color[]`.
    pub dash: [[f32; 4]; 8],
    /// object draw distance, vegetation draw distance, smallest radius drawn (px), vegetation LOD scale
    pub view: [f32; 4],
    /// tree shadow distance, small-plant shadow distance, small-plant radius, soft-shadow distance
    pub veg: [f32; 4],
    /// Measuring filter for culling: min distance, max distance (0 = off), class.
    pub band: [f32; 4],
    /// xyz towards the sun itself (the disc), w star brightness
    pub sun_disc: [f32; 4],
    /// rgb sun disc radiance
    pub disc_color: [f32; 4],
    /// rgb specular light colour of the directional light
    pub sun_spec: [f32; 4],
    /// rgb sky colour added towards the zenith
    pub sky_top: [f32; 4],
    /// Head-light records (RA5): xyz lamp position relative to the camera, w range in metres (0 = off)
    pub spot_pos: [[f32; 4]; MAX_SPOTS],
    /// The four projection rows (`SpotLight::rows`) over the offset from the lamp; r3 is `2 x forward`
    pub spot_r0: [[f32; 4]; MAX_SPOTS],
    pub spot_r1: [[f32; 4]; MAX_SPOTS],
    pub spot_r2: [[f32; 4]; MAX_SPOTS],
    pub spot_r3: [[f32; 4]; MAX_SPOTS],
    /// rgb diffuse row
    pub spot_col: [[f32; 4]; MAX_SPOTS],
    /// rgb specular row
    pub spot_spec: [[f32; 4]; MAX_SPOTS],
    /// rgb ambient row (recorded; the shader does not use it yet, RA5-5)
    pub spot_amb: [[f32; 4]; MAX_SPOTS],
    /// x: mask texture slot
    pub spot_mask: [[u32; 4]; MAX_SPOTS],
    /// rgb added to the ambient light on surfaces at night.
    pub lamp_fill: [f32; 4],
    /// x: map lights in use (0 by day)
    pub lamp_n: [u32; 4],
    /// Map lights (street lamps): xyz position relative to the camera, w range in metres
    pub lamp_pos: [[f32; 4]; MAX_LAMPS],
    /// rgb colour of the cone; w cosine of the half outer angle (-2 = shines all round)
    pub lamp_col: [[f32; 4]; MAX_LAMPS],
    /// xyz unit direction of the cone; w cosine of the half inner angle
    pub lamp_dir: [[f32; 4]; MAX_LAMPS],
    /// rgb colour sent all round, at any surface angle; w cut range (m) plus 1024 x the falloff flags of a map light (bit 0 inverse-square, 1 distance along the cone axis, 2 no distance term); negative for a vehicle lamp
    pub lamp_amb: [[f32; 4]; MAX_LAMPS],
    /// Mirror views (`mirrors.rs`). x: views, y: texture slot of the picture sheet, z: commands per mirror bucket, w: bit v = view v is drawn this frame
    pub mirror_n: [u32; 4],
    /// x: draw distance in metres, y: smallest radius drawn (px)
    pub mirror_view: [f32; 4],
    /// Relative to the main camera, to each view's clip space.
    pub mirror_vp: [[[f32; 4]; 4]; MAX_MIRRORS],
    pub mirror_inv_vp: [[[f32; 4]; 4]; MAX_MIRRORS],
    /// Five frustum planes per view.
    pub mirror_planes: [[f32; 4]; 5 * MAX_MIRRORS],
    /// xyz: the view's eye relative to the main camera; w: projection scale (px per unit at 1 m)
    pub mirror_eye: [[f32; 4]; MAX_MIRRORS],
    /// xyz: centre of the mirror glass relative to the main camera; w: 0 the far mirror, 1 the driver's
    pub mirror_face: [[f32; 4]; MAX_MIRRORS],
    /// Mesh UV to the picture sheet: xy scale, zw offset.
    pub mirror_uv: [[f32; 4]; MAX_MIRRORS],
    /// The view's part of the sheet, half a texel in: min xy, max zw.
    pub mirror_rect: [[f32; 4]; MAX_MIRRORS],
    /// x: flares drawn this frame
    pub flare_n: [u32; 4],
    /// Flares (docs/day-night.md): xyz centre relative to the camera, w texture slot
    pub flare_pos: [[f32; 4]; MAX_FLARES],
    /// xy the quad's centre on the flare's plane, zw its half size, metres
    pub flare_rect: [[f32; 4]; MAX_FLARES],
    /// Texture coordinates at the quad's left bottom (xy) and right top (zw)
    pub flare_uv: [[f32; 4]; MAX_FLARES],
    /// rgb colour added at full texture, display units; w metres the quad is pulled towards the camera
    pub flare_col: [[f32; 4]; MAX_FLARES],
    /// x: sky_a slot (NO_TEXTURE = none), y: sky_b slot, z: stars slot, w: floatBitsToUint(blend)
    pub sky_tex: [u32; 4],
    /// x: nice mask A slot, y: nice mask B, z: bad colour A, w: bad colour B (NO_TEXTURE = none)
    pub sky_tex2: [u32; 4],
    /// x: bad mask A slot, y: bad mask B, z: floatBitsToUint(nice-to-bad weight w), w: floatBitsToUint(night_weight)
    pub sky_tex3: [u32; 4],
    /// rgb: sky_color; w: sun_opacity
    pub sky_col: [f32; 4],
    /// rgb: sky_bottom_color; w: stars_color
    pub sky_bot: [f32; 4],
    /// rgb: sun_halo_color; w: moon_halo_scale
    pub sun_halo: [f32; 4],
    /// xyz: moon_dir; w: night_boost
    pub moon_dir: [f32; 4],
    /// rgb: moon_color
    pub moon_col: [f32; 4],
    /// rgb: moon_halo_color
    pub moon_halo: [f32; 4],
    /// rgb: starmap_color
    pub starmap_col: [f32; 4],
    /// Weather (weather.rs): x wetness 0..1, y rain_intensity 0..1, z specular_strength, w env_strength.
    pub weather: [f32; 4],
    /// Weather2: x time_s, y shadow_strength, z rain_tex slot (as f32), w rain_alpha.
    pub weather2: [f32; 4],
    /// The live vehicle reflection cube (`cube.rs`): each face's view-projection relative to the main
    /// camera (faces +X, -X, +Y, -Y, +Z, -Z: the Vulkan cube layers), and its inverse.
    pub cube_vp: [[[f32; 4]; 4]; 6],
    pub cube_inv_vp: [[[f32; 4]; 4]; 6],
    /// xyz: the cube's centre relative to the main camera; w: its far plane (m)
    pub cube_eye: [f32; 4],
    /// x: the mirror view slot that culls for the cube (~0 = none this frame), y: bit f = face f is
    /// drawn this frame, z: 1 once every face holds a picture, w: -
    pub cube_info: [u32; 4],
    /// Screen-space occlusion (`ssao.rs`): x = 1 when the camera passes read the SSAO texture, y -, z -, w -.
    pub ao_info: [u32; 4],
    /// The camera's right, up and forward in world axes (xyz), to turn the bent normal from view space.
    pub ao_cam: [[f32; 4]; 3],
    /// `deferred_param_ao_apply_params`: power, direction strength, reflection strength, floor.
    pub ao_apply: [f32; 4],
    /// The tone curve (`tone.rs`, spec render-frame.md 2.7): (xt, xb, xs, xe), (black, yb, ys, white), (slope, toe exponent, shoulder exponent, -).
    pub tone: [[f32; 4]; 3],
    /// Shadow config (`shadows.rs`): sun_angular_radius, inv_atlas_w, inv_atlas_h, cascade_res.
    pub shadow_cfg: [f32; 4],
    /// Shadow control: mode (0..3), frame_no, contact_active (0/1), far_res.
    pub shadow_ctrl: [u32; 4],
    /// The tone-map pass's low-light desaturation (spec render-frame.md 9.13 SS2b): (minimum, 1 / range, 0, 0), then the low colour.
    pub low_light: [[f32; 4]; 2],
    /// Cloud shadows (`cloud_shadow.rs`, spec render-frame.md FPg): x, y the two layers' texture slots (NO_TEXTURE = none), z, w unused.
    pub cloud_info: [u32; 4],
    /// Cloud shadow weights W of layers 0 and 1 (x, y).
    pub cloud_w: [f32; 4],
    /// Per layer: xy 1 / area (1/m), zw the camera's picture coordinate (wrapped, scroll offset included).
    pub cloud_uv: [[f32; 4]; 2],
}

/// Head-light records: the player truck four (two lamps, each with a refracted twin), then AI traffic (matches common.glsl).
pub const MAX_SPOTS: usize = 16;
/// The records the player truck owns (the first of `MAX_SPOTS`); AI traffic beams follow, two per vehicle.
pub const PLAYER_SPOTS: usize = 4;

/// Mirror views drawn per frame at most (matches common.glsl).
pub const MAX_MIRRORS: usize = 5;
/// Mirror glass: shows the picture of its mirror view (`mirrors.rs`). `Material::k[1]` bit 0: 1 = the mirror on the driver's side.
pub const MAT_MIRROR: u32 = 256;

/// Map lights the shader takes per frame (the nearest ones).
// OPEN (spec render-frame.md 9.8c G3): the stock per-view cap is 480; the stock shader loop bound
// is not read, so it is not invented here. The GLSL pass shades the first 96 of these.
pub const MAX_LAMPS: usize = 480;
/// Flare quads the frame takes (the nearest ones).
pub const MAX_FLARES: usize = 256;
/// Lamp slots the vehicles' own lamp lights may take.
pub const MAX_VEHICLE_LIGHTS: usize = 16;

impl Default for Frame {
    fn default() -> Self {
        Zeroable::zeroed()
    }
}

/// Glow that follows the vehicle's light switch, not the hour (dashboard backlight).
pub const MAT_CABGLOW: u32 = 128;

/// A 64-bit coordinate as two floats whose sum is the value to about 1e-7 m.
pub fn split(v: f64) -> (f32, f32) {
    let hi = v as f32;
    (hi, (v - f64::from(hi)) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_match_std430() {
        assert_eq!(size_of::<DrawItem>(), 128);
        assert_eq!(size_of::<Instance>(), 80);
        assert_eq!(size_of::<Material>(), 80);
        // `16 * 13`: the rows from `view` to `lamp_fill` that this sum had not followed (it failed on main).
        // `16 * 10`: sky_tex..starmap_col skybox rows; `+ 32`: weather + weather2.
        // `+ 32`: shadow_cfg + shadow_ctrl.
        assert_eq!(
            size_of::<Frame>(),
            64 * 2
                + 16 * 2
                + 16 * 5
                + 16 * 6
                + 64 * 5
                + 16 * 5
                + 16 * 6
                + 16
                + 64 * MAX_LAMPS
                + 16 * 14
                // `+ 16 * (9 * MAX_SPOTS - 8)`: head-light records, 9 rows each (was 8 rows before RA5) (RA5: projection rows, three colour rows, mask slot).
                + 16 * (9 * MAX_SPOTS - 8)
                + 16 * 10
                + 16
                + 64 * MAX_FLARES
                + 32
                + (128 + 80 + 64) * MAX_MIRRORS
                + 16 * 8
                + 32
                + 64 * 12
                + 32
                + 16 * 5
                + 16 * 3
                + 32
                // `+ 32`: low_light (the tone-map desaturation rows, d14).
                + 32
                // `+ 64`: cloud_info, cloud_w and the two cloud_uv rows (cloud shadows).
                + 64
        );
    }

    #[test]
    fn split_keeps_precision_far_out() {
        let v = -1_234_567.891_234_f64;
        let (hi, lo) = split(v);
        assert!((f64::from(hi) + f64::from(lo) - v).abs() < 1e-6);
    }
}
