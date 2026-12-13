//! What each effect-name flag means, how the renderer treats it today, and the public source of its
//! meaning. Read by `ots effects --md` (`effect_cov.rs`) to write docs/effect-coverage.md. Update a
//! row the day the renderer changes; the statuses are checked by reading `wts-render` (`scene.rs`
//! `effect_kind` / `material_info_of`, `draw.frag`, `fx_*.glsl`, `cull.comp`), not by running it.
//!
//! Sources are public only: "BT" is SCS Blender Tools (GPL-2.0-or-later, published by SCS), file
//! `eut2/<dir>/__init__.py` or `flavors/<name>.py`; "Wiki" is the SCS modding wiki page "Supported
//! shaders". `docs/materials.md` section numbers restate the formulas (our own words).

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Done,
    Partial,
    Missing,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Done => "Done",
            Status::Partial => "Partial",
            Status::Missing => "Missing",
        }
    }
}

pub struct Flag {
    pub token: &'static str,
    pub status: Status,
    /// What the flag does (public meaning), one line.
    pub means: &'static str,
    /// How we draw it, including "hidden", "fallback" and "flag ignored".
    pub ours: &'static str,
    /// What of it we leave out.
    pub ignored: &'static str,
    /// Public source.
    pub source: &'static str,
}

use Status::*;

macro_rules! f {
    ($t:expr, $s:expr, $m:expr, $o:expr, $i:expr, $src:expr) => {
        Flag { token: $t, status: $s, means: $m, ours: $o, ignored: $i, source: $src }
    };
}

pub const FLAGS: &[Flag] = &[
    f!("dif", Done, "base colour times diffuse, vertex colour x2, alpha = base x vertex alpha x2", "FX_DIF", "-", "BT eut2/dif (docs/materials.md 4.1)"),
    f!("spec", Done, "specular highlight from `specular`, `shininess`, scaled by base alpha", "Blinn highlight in draw.frag, effects with a `spec` part only", "-", "BT eut2/dif_spec (4.2)"),
    f!("a", Done, "alpha test (cut-out)", "cut-out pass, discard below alpha 0.05 (stock value unknown)", "the exact stock cut value", "BT flavors/alpha_test.py; Wiki"),
    f!("asafew", Partial, "alpha below 0.125 is cut out, the rest feeds the highlight (needs `a`)", "treated as nothing: the cut comes from `a` at 0.05. `billboard.asafew` has no `a`, so its cards are not cut out at all (class veg only)", "the 0.125 cut; cut-out by asafew alone", "BT flavors/asafew.py (3.6)"),
    f!("over", Done, "normal alpha blend", "blend pass, alpha blend", "-", "BT flavors/blend_over.py"),
    f!("decal", Done, "drawn after opaque geometry, in a fixed order among decals", "blend pass (or cut-out with `a`) with a depth pull towards the eye (MAT_DECAL)", "`queue_bias` order between decals", "Wiki; BT preset DEPTH (5)"),
    f!("mult", Done, "multiply blend (`dst * src`) when it is a blend flavor; a texture layer when followed by `dif`", "blend flavor: MAT_MULT, `mult_blend` in draw.frag (on main since 2026-12-06); layer: FX_MULT", "-", "BT flavors/blend_mult.py; eut2/dif_spec_mult_dif_spec (4.12)"),
    f!("mult_dif", Done, "second `dif.spec` layer multiplied onto the base", "FX_MULT / FX_MULT_IAMOD (`texture_mult`, `texture_iamod`)", "-", "BT eut2/dif_spec_mult_dif_spec, ..._iamod_dif_spec (4.12, 4.13)"),
    f!("iamod", Done, "third layer, weighted by vertex alpha", "FX_MULT_IAMOD", "-", "BT eut2/dif_spec_mult_dif_spec_iamod_dif_spec (4.13)"),
    f!("add", Missing, "additive blend (`dst + src`)", "drawn as an ordinary alpha blend (only lamp flares use the additive pipeline)", "the additive blend", "BT flavors/blend_add.py"),
    f!("add_env", Missing, "adds an environment reflection from `texture_reflection`, weighted by `env_factor`, specular and a Fresnel term", "vehicles: the live cube for the measured truck, no reflection for others; world models: reflection off, `texture_reflection` not bound", "world reflection; the reflection cube map", "BT eut2/dif_spec_add_env, std_passes/add_env.py (3.4, 4.4)"),
    f!("nofresnel", Missing, "reflection without the Fresnel term (F = 1)", "same as `add_env`: vehicles only", "world reflection", "BT eut2/dif_spec_add_env/nofresnel.py (4.4)"),
    f!("indenv", Missing, "reflection not scaled by `specular`", "flag ignored", "the flavor", "BT std_passes/add_env.py (5)"),
    f!("tsnmap", Missing, "tangent-space normal map `texture_nmap` on the base UV", "flag ignored: `texture_nmap` is not bound, lighting uses the vertex normal", "all normal mapping", "BT flavors/nmap (5)"),
    f!("tsnmapuv", Missing, "normal map on its own UV set", "flag ignored: as `tsnmap`", "all normal mapping", "BT flavors/nmap (5)"),
    f!("tsnmapcalc", Missing, "tangents computed in the shader (no public graph)", "flag ignored: as `tsnmap`", "all normal mapping", "name only; no public graph (5)"),
    f!("weight", Partial, "vertex colour weights the highlight (`dif.spec.weight`) or blends layers (`weight.dif`)", "single `dif.spec.weight`: FX_DIF with the x2 vertex colour on the diffuse; `weight.dif` layers: FX_WEIGHT", "vertex colour on the highlight", "BT eut2/dif_spec_weight, dif_weight_dif (4.3, 4.15)"),
    f!("tg0", Missing, "UV of texture 1 comes from the world position divided by `aux[0]` (tiled terrain)", "flag ignored: the mesh UV is used", "world-space tiling", "BT flavors/tg0.py (5)"),
    f!("tg1", Missing, "same for texture 2", "`weight.weight` with `tg0` and `tg1`: FX_WEIGHT_TG (both layers tiled by `texgen_0_gen` and `texgen_1_gen` from the world position, mixed by vertex alpha); other `tg1` effects draw their base layer only (scene.rs)", "second layer of the other effects", "BT flavors/tg1.py (5)"),
    f!("heightmap", Missing, "height texture for terrain layer blending", "flag ignored: `texture_heightmap` not bound", "height blending", "name only; no public graph (5)"),
    f!("amod", Partial, "two layers blended by a mask and vertex alpha", "FX_AMOD from our behavior spec of the stock frame", "the stock formula is a fit, not a public graph", "no public graph (4.31)"),
    f!("oclu", Done, "occlusion texture scales colour and reflection", "FX_OCLU", "-", "BT eut2/dif_spec_oclu (4.17)"),
    f!("over_dif", Done, "`texture_over` laid over the base by its alpha", "FX_OVER_OPAC", "-", "BT eut2/dif_spec_over_dif_opac (4.16)"),
    f!("opasrc01", Missing, "opacity source variant of the mult layer (no public meaning)", "flag ignored", "unknown", "name only (7)"),
    f!("fade", Missing, "`dif.spec.fade.dif.spec`: second layer faded in by distance or vertex data", "drawn as the base layer", "second layer", "BT eut2/dif_spec_fade_dif_spec (4.29)"),
    f!("leaves", Partial, "foliage cards: cut-out, lit from both sides, mask texture", "FX_LEAVES: mask green weights the highlight, mask red adds ambient, vertex red is shade, dithered distance fade, grazing-card shadow lift", "wind sway (vertex G, B, A), normal map", "no public graph (4.31); wiki lists `leaves`"),
    f!("billboard", Partial, "camera-facing distant tree, cut-out", "FX_DIF with MAT_VEG; no cut-out unless the name has `a`", "alpha cut-out, camera facing is the cooker's", "no public graph (4.31)"),
    f!("grass", Done, "grass blades", "FX_GRASS (normal straight up)", "-", "BT eut2/grass (4.23)"),
    f!("shadow", Partial, "the surface is drawn into the sun shadow map", "the flag is not read: opaque and cut-out draws cast, blended draws never do", "which materials cast (rule is by blend class); the picture effect is not measured", "BT preset SHADOW (5)"),
    f!("shadowonly", Missing, "drawn into the shadow map only", "class hidden: the draw is dropped, so it casts no shadow either", "its shadow", "BT eut2/shadowonly (4.28)"),
    f!("none", Done, "draws nothing", "hidden", "-", "BT eut2/none (4.28)"),
    f!("glass", Partial, "tinted, Fresnel-weighted pane with a reflection cube", "FX_GLASS blend: tint, opacity, Fresnel; the measured truck gets the live cube, others none", "world reflection cube (`texture_reflection`)", "BT eut2/glass (4.18)"),
    f!("lamp", Partial, "vehicle lamp mask: lit lamps add their colour", "vehicles: FX_LAMP (truck_model.rs); static world and traffic models: plain FX_DIF", "lamps on world models", "BT eut2/lamp (4.7)"),
    f!("paint", Partial, "diffuse multiplied by the vehicle's base paint colour", "truck and trailer: painted (truck_model.rs); world and traffic models: diffuse tint only", "paint colour on world vehicles", "BT flavors/paint.py (5)"),
    f!("truckpaint", Partial, "truck paint with flake, mask and clear coat", "truck: FX_PAINT in truck_paint.rs; world models: FX_DIF", "`flipflake`, paint-job mask, clear coat (docs/truck-model.md)", "BT eut2/truckpaint (4.19)"),
    f!("altuv", Missing, "truck paint option (second UV set)", "flag ignored", "the option", "BT eut2/truckpaint (4.19)"),
    f!("airbrush", Missing, "truck paint option", "flag ignored", "the option", "BT eut2/truckpaint (4.19)"),
    f!("lum", Partial, "texture glows by itself at night where its alpha says", "MAT_GLOW: night only, strength is ours (alpha squared); nothing by day", "stock light scale (`aux[5]`)", "BT std_passes/lum.py (4.5)"),
    f!("lvcol", Missing, "the glow is multiplied by vertex colour", "flag ignored: glow is not weighted by vertex colour", "vertex weight of the glow", "BT std_passes/lum.py (5)"),
    f!("building", Partial, "building material with a day and a night twin", "FX_DIF plus MAT_GLOW; the day material is drawn, the twin swap is the game's", "stock night swap", "BT eut2/building (4.10)"),
    f!("day", Done, "day twin of a day/night pair", "drawn by day (the slice is daylight)", "-", "Wiki"),
    f!("night", Partial, "night twin of a day/night pair", "`window.night` hidden; `lightmap.night` drawn only at night as a light quad; `building.night` as dif plus glow", "stock night look (night work waits, AGENTS.md)", "BT eut2/building, window (4.10, 4.11)"),
    f!("lightmap", Done, "`lightmap.night` adds light by its alpha at night", "light quad (MAT_LIGHT), not emitted by day", "-", "BT eut2/lightmap (4.9)"),
    f!("window", Partial, "window with lit and unlit twins", "`window.day`: plain FX_DIF; `window.night`: hidden", "`texture_reflection`, lit windows", "BT eut2/window (4.11)"),
    f!("retroreflective", Partial, "road sign and marker material that returns light", "FX_DIF with the diffuse tint (BT skips the diffuse attribute here)", "retro-reflection of headlights", "BT eut2/retroreflective (4.24)"),
    f!("piko", Missing, "retroreflective headlight-response variant (no public graph)", "flag ignored", "headlight response", "BT notes it is not modeled (4.24)"),
    f!("alldir", Missing, "retroreflective variant, all directions (no public graph)", "flag ignored", "headlight response", "BT notes it is not modeled (4.24)"),
    f!("dim", Missing, "retroreflective variant, dim (no public graph)", "flag ignored", "headlight response", "BT notes it is not modeled (4.24)"),
    f!("reflective", Missing, "additive surface that lights up in the player's headlights", "drawn as an opaque FX_DIF", "the whole effect", "Wiki; BT eut2/reflective (4.25)"),
    f!("unlit", Partial, "no lighting: base times diffuse (and vertex colour for `unlit.vcol.tex`)", "`unlit.tex`: FX_UNLIT; `unlit.vcol.tex` falls to lit FX_DIF (the name test is `unlit.tex`)", "unlit vertex-colour variant", "BT eut2/unlit_tex, unlit_vcol_tex (4.26)"),
    f!("awhite", Missing, "alpha-white mix of an unlit overlay", "`awhite.decal.mult` is hidden (its multiply grime washed boards white); other uses ignore it", "the flavor", "BT flavors/awhite.py (4.26)"),
    f!("flipsheet", Missing, "sprite sheet animation, frame flips", "static first frame", "animation", "BT (4.22)"),
    f!("fadesheet", Missing, "sprite sheet animation, frames cross-fade", "static first frame", "animation", "BT (4.22)"),
    f!("anim", Missing, "animated texture material (`dif.anim`)", "static first frame", "animation", "BT eut2/dif_anim (4.22)"),
    f!("water", Partial, "water surface", "MAT_WATER: one constant colour (WATER_COLOR); `texture_reflection` not bound", "reflection, flow (`stream`), shore blend", "BT eut2/water (4.20)"),
    f!("stream", Missing, "flowing-water variant", "flag ignored", "flow", "BT eut2/water (4.20)"),
    f!("baked", Missing, "lighting baked into `texture_lightmap`", "base texture only; lightmap and over layers not bound", "baked light", "no public graph (4.31)"),
    f!("interior", Missing, "window with a curtain and lit rooms behind it (`interior.curtain.lit`)", "base texture only; seven slots, six unread", "everything beyond the base", "no public graph (4.31)"),
    f!("flat", Missing, "no N dot L term, no highlight", "flag ignored: lit as normal", "flat lighting", "BT eut2 lighting (3.2)"),
    f!("nocull", Done, "both faces drawn", "every material is drawn two-sided", "-", "BT preset NOCULL (5)"),
    f!("ui", Done, "sign board text and images", "FX_SIGN and FX_MSDF (`ui.font.msdf`, `ui.font.sdf`, `ui.*`)", "-", "BT eut2/sign (4.6)"),
    f!("light", Done, "`light.tex`: a quad that only adds light at night", "hidden by day, light quad at night", "-", "BT eut2/light_tex (4.8)"),
    f!("lslucent", Done, "light.tex variant (translucent)", "as `light`", "-", "BT eut2/light_tex (4.8)"),
    f!("flare", Done, "lamp flare, drawn additive", "hidden here; flares are their own pass (flares.rs)", "-", "BT eut2/flare (4.26)"),
    f!("shadowmap", Done, "painted contact shadow", "hidden here", "-", "BT eut2/shadowmap (4.27)"),
];

/// Tokens that carry no information of their own.
pub const SKIP: &[&str] = &["eut2", "rfx", "tex", "vcol", "env", "lit", "curtain"];

pub fn find(token: &str) -> Option<&'static Flag> {
    FLAGS.iter().find(|f| f.token == token)
}

/// The tokens of an effect name, with the two-part flags joined (`add.env`, `mult.dif`, `over.dif`,
/// `unlit.tex`) and the normal map family folded to `tsnmap`, `tsnmapuv`, `tsnmapcalc`.
pub fn tokens(effect: &str) -> Vec<String> {
    let p: Vec<&str> = effect.split('.').collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < p.len() {
        let t = p[i];
        let next = p.get(i + 1).copied();
        let tok = match (t, next) {
            ("add", Some("env")) => {
                i += 1;
                "add_env".to_string()
            }
            ("mult", Some("dif")) => "mult_dif".to_string(),
            ("over", Some("dif")) => "over_dif".to_string(),
            ("unlit", Some("tex" | "vcol")) => "unlit".to_string(),
            ("sdf" | "msdf" | "font", _) => "ui".to_string(),
            _ if t.contains("tsnmapcalc") => "tsnmapcalc".to_string(),
            _ if t.contains("tsnmapuv") => "tsnmapuv".to_string(),
            _ if t.contains("tsnmap") => "tsnmap".to_string(),
            _ => t.to_string(),
        };
        i += 1;
        if SKIP.contains(&tok.as_str()) || out.contains(&tok) {
            continue;
        }
        out.push(tok);
    }
    out
}
