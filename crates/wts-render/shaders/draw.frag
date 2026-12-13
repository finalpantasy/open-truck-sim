#version 460
#include "common.glsl"
// 0 opaque, 1 cut-out (alpha test), 2 blended (decals, glass), 3 cut-out after a
// depth pre-pass (the depth test is "equal", so nothing is discarded here), 4 that
// pre-pass itself (the cut-out discard rule, then nothing), 5 the SSAO pre-pass (src/ssao.rs): depth, and
// the shading normal and the view distance in the colour target, for opaque and cut-out draws.
layout(constant_id = 0) const uint PASS = 0u;
#ifdef WTS_EARLY
// The opaque pass has no discard (see main), so depth is tested and written before shading.
layout(early_fragment_tests) in;
#endif

// Relative to the main camera, and to the eye of the view being drawn (the camera, or a mirror's).
layout(location = 0) in vec3 i_cam;
vec3 i_rel;
layout(location = 1) in vec3 i_nrm;
layout(location = 2) in vec2 i_uv;
layout(location = 3) flat in uint i_mat;
layout(location = 4) in vec4 i_col;
layout(location = 5) in vec4 i_uv12;
layout(location = 0) out vec4 o_color;

// One include per effect family; each has one owner per round (AGENTS.md, "Worker chats").
#include "fx_base.glsl"
#include "fx_layered.glsl"
#include "fx_mult.glsl"
#include "fx_glass.glsl"
#include "fx_water.glsl"
#include "fx_ao.glsl"
#include "fx_lamps.glsl"
#include "fx_veg.glsl"

// Colour and alpha of the surface before lighting: the effect's texture layers,
// the material's diffuse colour and the vertex colour times 2.
// Formulas: docs/materials.md section 4, from SCS Blender Tools (GPL-2.0-or-later)
// eut2/dif/__init__.py, eut2/dif_spec_mult_dif_spec/__init__.py,
// eut2/dif_spec_mult_dif_spec_iamod_dif_spec/__init__.py, eut2/dif_weight_dif/__init__.py,
// eut2/dif_spec_over_dif_opac/__init__.py, eut2/dif_spec_oclu/__init__.py and
// eut2/std_node_groups/vcolor_input_ng.py; `amod` has no public graph and follows
// our behaviour spec of the stock frame (layer by mask times vertex alpha).
// Truck paint mask alpha: scales the highlight and the reflection (docs/materials.md, spec paint-and-lift-axle 1.2).
float g_paint_a = 1.0;
// FX_GROUND2: the layer-B amount and B's texture alpha (its specular mask), for the highlight below.
float g_ground_m = 0.0, g_over_a = 0.0;
// A paint mask colour packed by `pack_paint` (gpu_types.rs): 10 bits a channel, square root coded.
vec3 unpack_paint(uint w) {
    vec3 q = vec3(w & 1023u, (w >> 10u) & 1023u, (w >> 20u) & 1023u) * (1.0 / 1023.0);
    return q * q;
}

vec4 surface(Material M, bool extras, out float base_a, out vec3 vc2, out float env_strength) {
    vec4 base = tex_or_white(M.m.x, i_uv);
    vc2 = extras ? 2.0 * i_col.rgb : vec3(1.0);
    env_strength = 1.0;
    float va = extras ? i_col.a : 0.5;
    // A mesh with no second UV set or colour draws the base layer of any effect.
    uint kind = extras || M.k.x >= FX_LEAVES ? M.k.x : FX_DIF;
    vec4 c = base;
    base_a = base.a;
    c.rgb *= M.tint.rgb;
    if (kind == FX_AMOD) {
        c = amod_layer(M, base, c, va);
    } else if (kind == FX_MULT) {
        c *= mult_layer(M);
    } else if (kind == FX_MULT_IAMOD) {
        c *= mult_iamod_layer(M, va);
    } else if (kind == FX_WEIGHT) {
        c.rgb = weight_layer(M, base, extras ? va : 1.0);
    } else if (kind == FX_WEIGHT_TG) {
        c.rgb = weight_tg_layer(M, extras, base_a).rgb;
    } else if (kind == FX_GROUND2) {
        // Two-layer ground (terrain-transition-placeholder.md 4, heightmap.md 4 without `heightmap`):
        // mix(A x diffuse, B x diffuse_secondary, vertex alpha); the vertex rgb (x2) tints both, below.
        // A mesh without colour shows A.
        g_ground_m = extras ? clamp(i_col.a, 0.0, 1.0) : 0.0;
        vec4 over = tex_or_white(M.m.z, i_uv);
        g_over_a = over.a;
        c.rgb = mix(c.rgb, over.rgb * unpack_paint(M.k.y), g_ground_m);
    } else if (kind == FX_OCLU) {
        env_strength = oclu_layer(M);
        c.rgb *= env_strength;
    } else if (kind == FX_MSDF) {
        // Sign text: the font page is a multi-channel signed distance field (the effect is
        // named `ui.font.msdf`). Coverage is the median channel against one half, scaled by
        // how many screen pixels the field's range spans (Chlumsky, "Shape Decomposition for
        // Multi-channel Distance Fields", 2015). The colour is the text colour alone.
        float sd = max(min(base.r, base.g), min(max(base.r, base.g), base.b));
        vec2 texels = vec2(textureSize(sampler2D(textures[nonuniformEXT(M.m.x)], samp), 0));
        float px = max(0.5 * dot(M.spec.a / texels, 1.0 / max(fwidth(i_uv), vec2(1e-6))), 1.0);
        // The cut is MSDF_CUT, not one half: stock strokes are about 1.3 times as wide as the
        // half contour of the same page (docs/signs.md, "Letter weight"; fitted to a stock picture).
        c = vec4(M.tint.rgb, clamp((sd - MSDF_CUT) * px + 0.5, 0.0, 1.0));
        base_a = 0.0;
        return c;
    } else if (kind == FX_SIGN) {
        // Sign images and frames: texture times colour, alpha as stored.
        base_a = 0.0;
        return c;
    } else if (kind == FX_GLASS) {
        c.rgb = glass_base(M);
    } else if (kind == FX_PAINT && (M.k.y & ENV_FLIP) != 0u) {
        // Flip-flake paint (behaviour spec of the stock game): the paint colour facing the eye leans to
        // the flip colour at grazing angles, by flip_strength s. The flake highlight layer is off: the
        // engine's per-object `flake_light` is (0, 1, 0, 0) unless set, which leaves the clear coat.
        vec4 flip = unpackUnorm4x8(M.k.w);
        vec3 nn = normalize(i_nrm);
        if (dot(nn, i_rel) > 0.0) nn = -nn;
        float cf = clamp(dot(nn, -normalize(i_rel)), 0.0, 1.0), g = 1.0 - cf, s = flip.a;
        vec3 p = (cf + s * (cf * cf - cf)) * M.tint.rgb + (g + s * (g * g - g)) * flip.rgb;
        // Airbrush with flip-flake (spec effects/truckpaint.md 4): the airbrush mask is mixed in after the flip colour.
        if ((M.m.y & MAT_PAINTMASK) != 0u && (M.m.y & MAT_AIRBRUSH) != 0u && M.m.z != 0xFFFFFFFFu) {
            vec4 pm = tex(M.m.z, extras ? ((M.m.y & MAT_ALTUV) != 0u ? i_uv12.zw : i_uv12.xy) : i_uv);
            p += pm.a * (pm.rgb - p);
        }
        c.rgb = base.rgb * p;
    } else if (kind == FX_PAINT && (M.m.y & MAT_PAINTMASK) != 0u && M.m.z != 0xFFFFFFFFu) {
        // Paint mask sheet (spec paint-and-lift-axle 1.2, 1.3), on UV set 1 (i_uv12.xy), or 2 (i_uv12.zw) with MAT_ALTUV. Colormask: blue, then
        // green, then red blend from the base (tint, the colours are premultiplied by the diffuse). Airbrush: the
        // mask rgb is the colour, its alpha the weight.
        vec4 pm = tex(M.m.z, extras ? ((M.m.y & MAT_ALTUV) != 0u ? i_uv12.zw : i_uv12.xy) : i_uv);
        vec3 p = M.tint.rgb;
        if ((M.m.y & MAT_AIRBRUSH) != 0u) {
            p += pm.a * (pm.rgb - p);
        } else {
            p += pm.b * (unpack_paint(M.k.w) - p);
            p += pm.g * (unpack_paint(M.n.w) - p);
            p += pm.r * (unpack_paint(M.n.z) - p);
            g_paint_a = pm.a;
        }
        c.rgb = base.rgb * p;
    }
    // Plants keep wind sway weights in green, blue and alpha (behaviour spec of the stock
    // frame); only red is baked shade.
    // `unlit.tex` has no vertex colour (docs/materials.md 4.26, from SCS Blender Tools eut2/unlit_tex/__init__.py).
    // Detail tufts (effects/leaves.md 7, yard-rows-14-17.md 11.1): the instance tint I is the vertex rgb, V.r rides in alpha;
    // colour handed on is C = 2 I V.r and the albedo is texture x diffuse x 2C. Other leaves use 2 V.r on all three channels.
    if (kind == FX_LEAVES && extras && (M.m.y & MAT_DETAIL) != 0u) c.rgb *= 4.0 * i_col.rgb * i_col.a;
    else if (kind != FX_UNLIT) c.rgb *= kind == FX_LEAVES || kind == FX_GRASS ? vec3(vc2.r) : vc2;
    // Alpha is base alpha times vertex alpha times 2 where the effect uses alpha at all.
    // `decal.over` has no vertex alpha: the blend weight is the base texture's alpha alone (behaviour spec yard-rows-14-17.md 2).
    if (kind == FX_DIF) c.a = PASS == 2u && (M.m.y & MAT_DECAL) != 0u ? base.a * (extras ? i_col.a : 1.0) : base.a * clamp(2.0 * va, 0.0, 1.0);
    return c;
}

// Normal maps (`tsnmap`, `tsnmapuv`, `tsnmapcalc`; behaviour specs effects/tsnmap.md, tsnmapuv.md):
// only red and green are read, x = 2.00787 r - 1.00787 (byte 128 is 0), likewise y, z = sqrt(sat(1 - x² - y²)),
// N' = normalize(T x + Bt y + N z), no green flip. Stock keeps a tangent per vertex; ours has none yet, so T
// and Bt come from the screen-space derivatives of the position and the map's UV (cotangent frame): T along +u,
// Bt along +v. Returns z for the albedo darkening sat(0.4 z + 0.6) that every normal-map flavour applies.
// Single-layer `heightmap` ground (behaviour spec effects/heightmap.md 6 and 7): n.z the height texture, n.w the
// height step (range max - min) over the world-to-uv scale, as float bits; 0 when the material has none.
bool has_height(Material M) {
    return M.k.x != FX_PAINT && M.n.w != 0u && M.n.z != 0xFFFFFFFFu;
}

bool bumped(Material M) {
    return M.n.x != 0xFFFFFFFFu || has_height(M);
}

float normal_map(Material M, bool extras, inout vec3 n) {
    // `tsnmapuv` needs its own UV set: a draw without those streams (world meshes keep them only for layered
    // materials) cannot sample it, so it keeps the vertex normal.
    if (M.n.y != 0u && !extras) return 1.0;
    vec2 uv = !extras || M.n.y == 0u ? i_uv : M.n.y == 1u ? i_uv12.xy : i_uv12.zw;
    if (M.k.x == FX_WEIGHT_TG) uv = tg_uv(uintBitsToFloat(M.k.z)); // the first layer's map follows its world tiling
    vec3 t;
    if (has_height(M)) {
        // dh = (h(uv) - h(uv + 1 texel in x), h(uv) - h(uv - 1 texel in y)) x (max - min); eps = scale / size x
        // max(1, 0.5 x footprint), footprint in mip-0 texels; tangent normal = normalize(dh / eps, 1).
        vec2 size = vec2(textureSize(sampler2D(textures[nonuniformEXT(M.n.z)], samp), 0));
        vec2 st = 1.0 / size;
        float h0 = texture(sampler2D(textures[nonuniformEXT(M.n.z)], samp), uv).r;
        float hx = texture(sampler2D(textures[nonuniformEXT(M.n.z)], samp), uv + vec2(st.x, 0.0)).r;
        float hy = texture(sampler2D(textures[nonuniformEXT(M.n.z)], samp), uv - vec2(0.0, st.y)).r;
        vec2 fx = dFdx(uv) * size, fy = dFdy(uv) * size;
        float footprint = exp2(max(0.0, 0.5 * log2(max(max(dot(fx, fx), dot(fy, fy)), 1e-20))));
        vec2 k = uintBitsToFloat(M.n.w) * size / max(1.0, 0.5 * footprint);
        t = normalize(vec3(vec2(h0 - hx, h0 - hy) * k, 1.0));
    } else {
        vec2 rg = texture(sampler2D(textures[nonuniformEXT(M.n.x)], samp), uv).rg;
        t = vec3(rg * 2.00787 - 1.00787, 0.0);
        t.z = sqrt(clamp(1.0 - dot(t.xy, t.xy), 0.0, 1.0));
    }
    vec3 dp1 = dFdx(i_rel), dp2 = dFdy(i_rel);
    vec2 du1 = dFdx(uv), du2 = dFdy(uv);
    vec3 p2 = cross(dp2, n), p1 = cross(n, dp1);
    vec3 T = p2 * du1.x + p1 * du2.x;
    vec3 B = p2 * du1.y + p1 * du2.y;
    float m = max(dot(T, T), dot(B, B));
    if (m > 1e-20) n = normalize((T * t.x + B * t.y) * inversesqrt(m) + n * t.z);
    return t.z;
}

// The SSAO pre-pass: the cut-out rules of passes 1 and 4, then the shading normal in world axes and the
// distance along the view axis (behaviour spec effects/ssao.md 1.3: the G-buffer's normal and depth).
void ao_prepass(Material M, bool extras) {
    if (pc.bucket == 1u) {
        float base_a;
        vec3 vc2;
        float env_strength;
        vec4 c = surface(M, extras, base_a, vc2, env_strength);
        if (c.a < (M.k.x == FX_SIGN ? 0.5 : 0.05)) discard;
        if ((M.m.y & MAT_VEG) != 0u) veg_fade(M.k.x, extras);
        if ((M.k.x == FX_SIGN || M.k.x == FX_MSDF) && dot(i_nrm, i_rel) > 0.0) discard;
        glass_one_sided(M);
    }
    vec3 n = normalize(i_nrm);
    if (dot(n, i_rel) > 0.0) n = -n;
    if (bumped(M)) normal_map(M, extras, n);
    if (M.k.x == FX_GRASS) n = vec3(0.0, 1.0, 0.0);
    // Leaf normals stay the mesh's here as in the lit pass: leaves.md 3 bends them only for card types with the
    // bend flag, and our cook drops the card type (see the lit pass), so GTAO sees the normal the lighting uses.
    o_color = vec4(n, (F.view_proj * vec4(i_rel, 1.0)).w);
}

void main() {
    bool extras = (i_mat & HAS_EXTRAS) != 0u;
    uint mat = i_mat & ~HAS_EXTRAS;
    Material M = mats[mat];
    i_rel = i_cam - view_eye();
    if (PASS == 5u) {
        ao_prepass(M, extras);
        return;
    }
    if ((M.m.y & MAT_MIRROR) != 0u) {
        // Behaviour spec of the stock game: the glass adds 2 x vertex colour x the mirror's picture.
        o_color = vec4(mirror_color(M.k.y & 1u, i_uv, i_cam) * (extras ? 2.0 * i_col.rgb : vec3(1.0)), 1.0);
        return;
    }
    float base_a;
    vec3 vc2;
    float env_strength;
    vec4 c = surface(M, extras, base_a, vc2, env_strength);
    // Cut-outs keep every pixel with alpha of 0.05 or more (docs/materials.md section 4.1
    if (PASS == 1u || PASS == 4u) {
        // Sign images are cut at half alpha: their soft edges would otherwise draw as a dark rim.
        if (c.a < (M.k.x == FX_SIGN ? 0.5 : 0.05)) discard;
        if ((M.m.y & MAT_VEG) != 0u) veg_fade(M.k.x, extras);
    }
    // Board sheets (text, images, frames) face the reader only; from behind the panel shows.
    if ((M.k.x == FX_SIGN || M.k.x == FX_MSDF) && dot(i_nrm, i_rel) > 0.0) discard;
    glass_one_sided(M);
    // The depth pre-pass ends here: it needs the cut-out, board and glass rules above and nothing else.
    if (PASS == 4u) {
        o_color = vec4(0.0);
        return;
    }
    if (PASS == 2u && c.a < 0.02 && M.k.x != FX_GLASS && (M.m.y & MAT_LIGHT) == 0u) discard;
#ifndef WTS_OLD
    // Unlit, so it leaves before the lighting (by day the culling pass does not emit these draws at all).
    if (PASS == 2u && (M.m.y & MAT_LIGHT) != 0u) {
        night_light_quad(c);
        return;
    }
#endif
    if (PASS == 2u && (M.m.y & MAT_MULT) != 0u) {
        o_color = mult_blend(c);
        return;
    }
    if ((M.m.y & MAT_WATER) != 0u) c = WATER_COLOR;
    vec3 n = normalize(i_nrm);
    // Two-sided: light the side that faces the camera. Not gl_FrontFacing, because
    // the generated road strips and the terrain wind opposite ways.
    if (dot(n, i_rel) > 0.0) n = -n;
    if (bumped(M)) c.rgb *= clamp(0.4 * normal_map(M, extras, n) + 0.6, 0.0, 1.0);
    vec3 L = F.sun.xyz;
    vec3 V = -normalize(i_rel);
    float dist = length(i_rel);
    if (F.ao_info.x != 0u && pc.bucket < MIRROR_BUCKET && PASS != 2u) ao_read();
    // Highlight colour: the material's specular times the base alpha (docs/materials.md
    // sections 3.6 and 4.2, from SCS Blender Tools eut2/dif_spec/__init__.py); zero on
    // effects with no `spec` part.
    vec3 spec_c = M.spec.rgb * base_a;
    // Two-layer ground: specular mix(A.a x specular, B.a x specular_secondary, m) x vertex rgb (terrain-transition-placeholder.md 4).
    if (M.k.x == FX_GROUND2) spec_c = mix(spec_c, unpack_paint(M.k.z) * g_over_a, g_ground_m) * vc2;
    // A cube face is lit by ambient + sun x sat(N.L) alone: additional ambient and sun specular are 0 in its
    // light block, and no directional ambient factors apply (behaviour spec effects/ssao.md section 3).
    float add_amb = is_cube_view() ? 0.0 : M.tint.a;
    float graze = 1.0;
    if (M.k.x == FX_GRASS) n = vec3(0.0, 1.0, 0.0);
    // effects/leaves.md 3 bends the normal to the camera only on vertices whose card type (UV2) has the bend flag; the
    // cook spreads clumps into fixed cards and keeps no card type, so the stored normal stays (giving every leaf pixel
    // the camera normal, 6eac015, darkened shrubs on 42 of 54 census poses).
    if (M.k.x == FX_LEAVES) leaves_shading(M, L, dist, n, spec_c, add_amb, graze);
    float d = dot(n, L);
    // Far vegetation takes one filtered shadow tap instead of four.
    bool soft = (M.m.y & MAT_VEG) == 0u || dot(i_rel, i_rel) < F.veg.w * F.veg.w;
    // The vehicle cube's faces have no shadows (behaviour spec of the stock game: sun, ambient and fog only).
    bool sun_active = F.shadow_ctrl.x == 0u || max(F.sun_color.r, max(F.sun_color.g, F.sun_color.b)) > 0.002;
    float sh = (d <= 0.0 || !sun_active) ? 0.0 : is_cube_view() ? 1.0 : sun_shadow(i_cam, n, soft);
    if (graze < 1.0 && d > 0.0 && sun_active && !is_cube_view()) sh = mix(sun_shadow(i_cam + L * LEAF_LIFT, n, false), sh, graze);
    if (F.shadow_ctrl.z != 0u && d > 0.0 && pc.bucket < MIRROR_BUCKET && PASS != 2u) {
        float sss = texelFetch(sampler2D(sss_tex, samp), ivec2(gl_FragCoord.xy), 0).r;
        sh = min(sh, sss);
    }
    sh = mix(1.0, sh, F.weather2.y);
    if (g_ao_on) sh = min(sh, 1.0 + F.weather2.y * (ao_light(L) - 1.0));
    // Cloud shadows (spec render-frame.md FPg): the sun diffuse and sun specular terms (sh), after shadow and occlusion, never the ambient.
    if (d > 0.0 && !is_cube_view()) sh *= cloud_shadow_factor(i_cam);
    float wet, wet_puddle;
    float spec_exp = M.k.x == FX_GROUND2 ? mix(M.spec.a, max(uintBitsToFloat(M.k.w), 1.0), g_ground_m) : M.spec.a;
    wet_surface(M, n, c, spec_c, spec_exp, wet, wet_puddle);
    // Ambient weight (behaviour spec of the stock frame): less on faces that look down or
    // away from the sun, less on near faces seen head-on. The stock frame also multiplies
    // by screen-space occlusion, which we do not have yet (taken as 1).
    // Screen-space occlusion (behaviour spec effects/ssao.md 2): camera passes of opaque and cut-out draws only.
    // The directional ambient terms read the bent normal, the ambient also the occlusion itself.
    vec3 bn = n;
    float ao_amb = 1.0;
    if (g_ao_on) {
        bn = g_bent;
        ao_amb = clamp(F.ao_apply.w + (1.0 - F.ao_apply.w) * pow(g_ao, F.ao_apply.x), 0.0, 1.0);
    }
    float c0 = 0.6 + 0.4 * min(dist * dist * 0.000044, 1.0);
    float A = (1.0 - 0.75 * clamp(-bn.y, 0.0, 1.0)) * (1.0 - 0.27 * clamp(0.5 - 0.5 * dot(bn, L), 0.0, 1.0))
        * min(c0 + (1.0 - c0) * pow(1.0 - clamp(dot(n, V), 0.0, 1.0), 5.0), 1.0) * ao_amb;
    if (is_cube_view()) A = 1.0;
    vec3 diffuse = F.sun_color.rgb * max(d, 0.0) * sh + (F.sky_amb.rgb + F.lamp_fill.rgb) * A;
    vec3 H = normalize(L + V);
    vec3 specular = is_cube_view() ? vec3(0.0) : F.sun_spec.rgb * pow(clamp(dot(n, H), 0.0, 1.0), spec_exp) * min(10.0 * max(d, 0.0), 1.0) * sh;
    // Truck paint: the highlight is also scaled by the vertex colour (docs/materials.md
    // section 4.19, from SCS Blender Tools eut2/truckpaint/__init__.py).
    if (M.k.x == FX_PAINT) spec_c *= vc2 * g_paint_a;
    vec3 body = c.rgb * (diffuse + add_amb * (F.sky_amb.rgb + F.lamp_fill.rgb));
    vec3 shine = spec_c * specular;
    if (wet > 0.001) shine += wet_sheen(n, V, wet, wet_puddle);
    // Nor lamps: headlights and street lamps leave the cube's faces out.
    vec3 lamp_ground = vec3(0.0);
    if (!is_cube_view()) {
        headlights(n, V, c, spec_c, spec_exp, body, shine);
        lamp_ground = map_lights(n, V, c, spec_c, spec_exp, dist, body, shine);
    }
    night_glow(M, c, base_a, i_uv, body);
#ifdef WTS_OLD
    if ((M.m.y & MAT_LIGHT) != 0u) {
        night_light_quad(c);
        return;
    }
#endif
    // Environment reflection (docs/materials.md section 3.4, from SCS Blender Tools (GPL-2.0-or-later)
    // eut2/std_passes/add_env.py, eut2/std_node_groups/add_env_ng.py, fresnel_legacy_ng.py and
    // fresnel_schlick_ng.py): what lies along the mirrored view ray, times env_factor, the
    // specular colour, the base alpha and a Fresnel term. The stock cube map is not read yet;
    // env_radiance (common.glsl) is the sky this renderer draws over a flat ground.
    vec3 dbg_env = vec3(0.0), dbg_look = vec3(0.0), dbg_n = vec3(0.0), dbg_rd = vec3(0.0);
    uint ek = M.k.y;
    if ((ek & ENV_ON) != 0u) {
        vec3 ef = vec3(ek & 255u, (ek >> 8u) & 255u, (ek >> 16u) & 255u) * (2.0 / 255.0);
        vec2 fr = vec2(M.k.z & 0xFFFFu, M.k.z >> 16u) * (4.0 / 65535.0);
        float nv = clamp(dot(n, V), 0.0, 1.0);
        float fk = (ek & ENV_NOFRESNEL) != 0u ? 1.0
            : (ek & ENV_SCHLICK) != 0u ? clamp(pow(1.0 - nv, 5.0) * (1.0 - fr.x) + fr.x, 0.0, 1.0)
            : clamp((1.0 - nv) * fr.y + fr.x, 0.0, 1.0);
        vec3 w = (ek & ENV_WEIGHT) != 0u ? vc2 : vec3(1.0);
        vec3 rd = reflect(-V, n);
        // The live cube (src/cube.rs) once every face holds a picture: HDR, not clipped (behaviour spec of
        // the stock game: the cube is float scene radiance). Not inside the cube's own faces, which it is
        // being drawn from. Blurred maps (ENV_SOFT) keep the stand-in: stock keeps their own static cubes.
        // Quality 1 binds the game's static cube (cube_info.y bit 31), which stock samples for paint only.
        bool static_cube = (F.cube_info.y & 0x80000000u) != 0u;
        bool cube = (ek & (ENV_VEHICLE | ENV_SOFT)) == ENV_VEHICLE && F.cube_info.z != 0u && !is_cube_view();
        vec3 env = cube ? cube_env(rd, dist) : (ek & ENV_VEHICLE) != 0u ? env_vehicle(rd, (ek & ENV_SOFT) != 0u) : env_radiance(rd);
        // At night the road under the truck is lit by street lamps, and the stock cube map shows it.
        // `env_vehicle` knows only sun and sky, so the lamp-lit road (its albedo there, 0.07) is added here.
        if ((ek & ENV_VEHICLE) != 0u && !cube) env +=vec3(0.07, 0.068, 0.064) * lamp_ground * smoothstep(0.0, (ek & ENV_SOFT) != 0u ? 0.3 : 0.06, -rd.y);
        // Truck paint (behaviour spec of the stock game): cube x 2 x vertex colour x Schlick Fresnel x base
        // alpha; no env_factor and no specular colour.
        // The paint's reflection strength rides in cube_info.w (cube.rs): 4.377 static, 0.761 live.
        // Live cube: the stock paint's reflection is dimmed by m = sat(reflection occlusion x occl x ambient_env.w)
        // (specs vehicle-reflection-numbers.md 5, effects/ssao.md 2.4). The occlusion is the SSAO result's blue
        // channel; occl is 1 in sun without cloud shadow. Without SSAO the constant 0.761 measured at b12 stands in.
        float paint_gain = cube ? (g_ao_on ? clamp(g_ro, 0.0, 1.0) : 1.0) * (static_cube ? uintBitsToFloat(F.cube_info.w) : (g_ao_on ? 1.0 : uintBitsToFloat(F.cube_info.w))) : 1.0;
        if (M.k.x == FX_PAINT) shine += env * paint_gain * vc2 * fk * base_a * g_paint_a;
        // Every `add.env` reflection is dimmed by the reflection occlusion in the stock compose (spec effects/add_env.md 2, flag 4).
        else shine += env * ef * M.spec.rgb * base_a * w * fk * env_strength * (cube && static_cube ? uintBitsToFloat(F.cube_info.w) : 1.0) * (g_ao_on ? clamp(g_ro, 0.0, 1.0) : 1.0);
        dbg_env = vec3(fk, clamp(rd.y, 0.0, 1.0), nv);
        dbg_n = n * 0.5 + 0.5;
        dbg_rd = rd * 0.5 + 0.5;
        dbg_look = cube ? tonemap(env) : vec3(0.5, 0.0, 0.5);
    }
    if (M.k.x == FX_LAMP && M.m.z != 0xFFFFFFFFu) shine += vehicle_lamps(M, vc2);
    vec3 col = tonemap(apply_fog(body + shine, i_rel));
    float alpha = c.a;
    if (M.k.x == FX_GLASS) glass_blend(M, extras, vc2, body, shine, col, alpha);
    if ((M.m.y & MAT_LAMP) != 0u) col = M.tint.rgb;
    // Debug views (env WTS_DEBUG): 1 = UV fract, 2 = unlit texture, 3 = material id hash,
    // 4 = sun shadow term, 5 = vertex normal, 6 = facing (green front, red back).
    if (F.flags.y == 1u) col = vec3(fract(i_uv), 0.0);
    if (F.flags.y == 2u) col = c.rgb;
    if (F.flags.y == 3u) col = vec3(float(mat % 7u) / 6.0, float(mat % 5u) / 4.0, float(mat % 3u) / 2.0);
    if (F.flags.y == 4u) col = vec3(sh);
    if (F.flags.y == 5u) col = normalize(i_nrm) * 0.5 + 0.5;
    if (F.flags.y == 6u) col = gl_FrontFacing ? vec3(0.0, 1.0, 0.0) : vec3(1.0, 0.0, 0.0);
    // 7 = vertex colour as stored, 8 = vertex alpha, 9 = UV set 1, 10 = effect kind.
    if (F.flags.y == 7u) col = i_col.rgb;
    if (F.flags.y == 8u) col = vec3(i_col.a);
    if (F.flags.y == 9u) col = vec3(fract(i_uv12.xy), extras ? 1.0 : 0.0);
    if (F.flags.y == 10u) col = vec3(float(M.k.x % 3u) / 2.0, float(M.k.x % 4u) / 3.0, float(M.k.x) / 8.0);
    // 11 = lamps: red the UV1.x tile / 5, green and blue the mask's green and alpha; 12 = the mask's rgb.
    if (F.flags.y == 11u || F.flags.y == 12u) {
        vec4 m = M.k.x == FX_LAMP && M.m.z != 0xFFFFFFFFu ? tex(M.m.z, i_uv12.xy) : vec4(0.0);
        col = M.k.x != FX_LAMP ? vec3(0.1) : F.flags.y == 11u ? vec3(floor(i_uv12.x) / 5.0, m.g, m.a) : m.rgb;
    }
    // 15 = the pass: blue opaque, red cut-out, green blended, yellow cut-out after pre-pass.
    if (F.flags.y == 15u) col = PASS == 0u ? vec3(0.0, 0.0, 1.0) : PASS == 1u ? vec3(1.0, 0.0, 0.0) : PASS == 2u ? vec3(0.0, 1.0, 0.0) : vec3(1.0, 1.0, 0.0);
    // 13 = the lit diffuse part alone, 14 = highlight and reflection alone (both tone-mapped).
    // 30 = the scene light before the curve times the exposure (with `WTS_EXPOSURE=1e5` a pixel is HDR x 1e5; RD3-NIGHT-CAB-3 read).
    if (F.flags.y == 30u) col = clamp(apply_fog(body + shine, i_rel) * F.sun_color.w, 0.0, 1.0);
    if (F.flags.y == 13u) col = tonemap(body);
    if (F.flags.y == 14u) col = tonemap(shine);
    // 17 = ids (`ots parity --ids`): red and green the material index, blue the effect kind. A blended
    // surface counts from half alpha up, so decals and panes get their own id.
    if (F.flags.y == 17u) {
        if (PASS == 2u && alpha < 0.5) discard;
        alpha = 1.0;
        col = id_bytes(uvec3(mat & 255u, (mat >> 8u) & 255u, M.k.x & 255u));
    }
    // 16 = environment reflection terms: red the Fresnel factor, green the mirrored ray height, blue n.v.
    if (F.flags.y == 16u) col = dbg_env;
    // 20 = what the reflection looks up, purple where the live cube is not read.
    if (F.flags.y == 20u) col = dbg_look;
    // 18 = base alpha; 19 = the live vehicle cube along the view ray (as a sky box: checks its faces).
    if (F.flags.y == 18u) col = vec3(base_a);
    // 21: the shading normal of a reflecting surface, 22: its reflected view ray (world, x 0.5 + 0.5).
    if (F.flags.y >= 21u && F.flags.y <= 22u && PASS == 2u) discard; // glass and other blended draws would cover the numbers
    if (F.flags.y == 21u) col = dbg_n;
    if (F.flags.y == 22u) col = dbg_rd;
    // 23 = screen-space occlusion (1 open), 24 = its reflection occlusion, 25 = the bent normal (world, x 0.5 + 0.5).
    if (F.flags.y == 23u) col = vec3(g_ao_on ? g_ao : 1.0);
    if (F.flags.y == 24u) col = vec3(g_ao_on ? g_ro : 1.0);
    if (F.flags.y == 25u) col = g_ao_on ? g_bent * 0.5 + 0.5 : vec3(0.5);
    if (F.flags.y == 19u && F.cube_info.z != 0u && !is_cube_view()) col = tonemap(texture(samplerCube(env_cube, samp), normalize(i_rel)).rgb);
    o_color = vec4(col, PASS == 2u ? alpha : 1.0);
}
