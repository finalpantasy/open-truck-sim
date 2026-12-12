// Lamps and night family of draw.frag: night light quads, headlights, map lights, night glow and
// vehicle lamps (docs/day-night.md, docs/materials.md sections 4.5 and 4.7 to 4.10). Included by draw.frag only.

// Radiance of a texture that shines at night, per unit of texture colour (fitted, see main).
const float GLOW_LUM = 0.6;
const float GLOW_LIGHT = 1.0;
const float LIGHT_COVER = 16.0;
// Dashboard backlight: display brightness of a full-white backlit texel, before the tone curve (fitted).
const float GLOW_CAB = 1.0;
// The same per unit of the material's `luminance_night` (fitted: the W900's gauges carry 10).
const float GLOW_CAB_LUM = 0.35;
// How much brighter than the ground under it a lamp head shines (fitted; the flare is drawn over it).
const float LAMP_HEAD = 8.0;
// Share of a street lamp's light that fills the cab from the seat (fitted, see the map lights loop).
const float CAB_FILL = 0.3;

// `light.tex` and `lightmap.night` (docs/materials.md 4.8 and 4.9, from SCS Blender
// Tools eut2/light_tex/__init__.py): unlit, blended by the luminance of the texture.
// Drawn at night only here; the wiki has `light.tex` on by day too. Writes the fragment.
void night_light_quad(vec4 c) {
#ifdef WTS_OLD
    float a = clamp(dot(c.rgb, vec3(0.2126, 0.7152, 0.0722)), 0.0, 1.0) * F.sun.w;
    if (a < 0.02) discard;
    o_color = vec4(tonemap(apply_fog(c.rgb * GLOW_LIGHT, i_rel)), a);
#else
    // leaves before the lighting (by day the culling pass does not emit these draws at all).
    // LIGHT_COVER is fitted: the lit panes of the Los Angeles houses are dim texels (about 0.07
    // linear), and with their plain luminance as cover they kept a fourteenth of that over the
    // dark wall. The stock panes show the texture at its own brightness, as adding it would.
    float a = clamp(dot(c.rgb, vec3(0.2126, 0.7152, 0.0722)) * LIGHT_COVER, 0.0, 1.0) * F.sun.w;
    if (a < 0.02) discard;
    o_color = vec4(tonemap(apply_fog(c.rgb * GLOW_LIGHT, i_rel)), a);
#endif
}

// Headlights: up to two spot lights (docs/day-night.md). Range, colour and beam size
// are the truck's own (`accessory_head_lights_data`); the falloff with distance and
// the shape inside the beam stand in for the game's beam mask texture. No shadows.
void headlights(vec3 n, vec3 V, vec4 c, vec3 spec_c, float spec_exp, inout vec3 body, inout vec3 shine) {
    for (int s = 0; s < 2; ++s) {
        float range = F.spot_pos[s].w;
        if (range <= 0.0) continue;
        vec3 to = F.spot_pos[s].xyz - i_cam;
        float dl = length(to);
        if (dl >= range) continue;
        vec3 Ls = to / dl;
        vec3 fwd = F.spot_dir[s].xyz, right = F.spot_right[s].xyz;
        float z = dot(-Ls, fwd);
        if (z <= 0.0) continue;
        vec2 q = vec2(dot(-Ls, right) / (z * F.spot_dir[s].w), dot(-Ls, cross(right, fwd)) / (z * F.spot_right[s].w));
        // Full inside 60% of the beam, gone at its edge; a low beam is cut down above its axis.
        float beam = (1.0 - smoothstep(0.6, 1.0, length(q))) * mix(1.0, 0.2, smoothstep(-0.1, 0.35, q.y));
        float fall = 1.0 - dl / range;
        float w = beam * fall * fall;
        // A quarter of the beam reaches a surface at any angle: plain cosine shading leaves
        // the road ahead (lit at 2 degrees) near black, and stock low beams light it. A guess.
        float nl = dot(n, Ls);
        float ds = (0.25 + 0.75 * max(nl, 0.0)) * smoothstep(-0.1, 0.05, nl);
        vec3 Hs = normalize(Ls + V);
        float ao = ao_light(Ls); // the occlusion of this light's direction (effects/ssao.md 2.3)
        body += F.spot_col[s].rgb * w * c.rgb * ds * ao;
        shine += F.spot_col[s].rgb * w * spec_c * F.spot_col[s].w * pow(clamp(dot(n, Hs), 0.0, 1.0), spec_exp) * min(10.0 * ds, 1.0) * ao;
    }
}

// Map lights (docs/day-night.md): the nearest street lamps and other `light_source`
// units of the map, at night only (the count is 0 by day). Colour, range, cut range
// and the two cone angles are the game's own numbers; how they combine is ours: full
// strength out to the cut range, then a fade to nothing at the range; the cone fades from the inner to the outer angle.
// No shadows. Geometry within a metre of the light (the lamp head) shines by itself.
// There are no shadows from these lights, so a lamp over the truck would light the cab's
// inside through its roof. Surfaces within arm's reach of the camera take none of it: that
// keeps the cab dark from the driver's seat, as in the stock picture.
// The lamps' `ambient_color` has no direction and reaches the cab too: the stock cab under a
// Returns the lamp light falling on level ground at this point.
vec3 map_lights(vec3 n, vec3 V, vec4 c, vec3 spec_c, float spec_exp, float dist, inout vec3 body, inout vec3 shine) {
    // street lamp is lit evenly and warm, the roof lining included.
    float lamp_reach = smoothstep(1.2, 2.6, dist);
    // Lamp light falling on level ground at this point, for what a vehicle's shiny parts reflect.
    vec3 lamp_ground = vec3(0.0);
    for (uint i = 0u; i < F.lamp_n.x; ++i) {
        vec3 to = F.lamp_pos[i].xyz - i_cam;
        float d2 = dot(to, to), r2 = F.lamp_pos[i].w * F.lamp_pos[i].w;
        if (d2 >= r2) continue;
        vec3 Ll = to * inversesqrt(max(d2, 1e-6));
        float co = F.lamp_col[i].w;
        // w of the ambient row: a vehicle lamp's negative cut range, or a map light's cut range plus 1024 x its falloff flags.
        float cut = F.lamp_amb[i].w;
        uint fl = cut < 0.0 ? 0u : uint(cut * (1.0 / 1024.0));
        cut -= 1024.0 * float(fl);
        float cone, fall;
        if (cut < 0.0) {
            // A vehicle lamp (negative cut range, ours): the colour is the light one metre away, and it
            // thins with the square of the distance, fading out over the range past the cut.
            cone = co < -1.5 ? 1.0 : smoothstep(co, max(F.lamp_dir[i].w, co + 0.01), dot(-Ll, F.lamp_dir[i].xyz));
            fall = (1.0 - smoothstep(abs(cut), F.lamp_pos[i].w, sqrt(d2))) * min(1.0 / max(d2, 0.01), 16.0);
        } else {
            // A map light follows the stock light pass (spec render-frame.md L1): inverse-square 1 / (d^2 + 1) or the linear
            // ramp, times the window (1 - min(1, (D / range)^4))^2, where D is the distance along the cone axis for a
            // light flagged so and the plain distance otherwise; the cone is a linear ramp from the outer cosine over
            // `cone_scale`. The cone scale 1 / (inner - outer cosine) is inferred (the upload step is unread).
            // Flag 4 (a lux spot): no distance term inside the light volume. A linear omni light ramps (range - D) / range (start 0).
            float rng = F.lamp_pos[i].w;
            float Dd = (fl & 2u) != 0u ? max(dot(-to, F.lamp_dir[i].xyz), 0.0) : sqrt(d2);
            float u2 = (fl & 4u) != 0u ? 0.0 : Dd / rng; u2 *= u2;
            float win = 1.0 - min(1.0, u2 * u2);
            fall = ((fl & 4u) != 0u ? 1.0 : (fl & 1u) != 0u ? 1.0 / (d2 + 1.0) : clamp(1.0 - Dd / rng, 0.0, 1.0)) * win * win;
            cone = co < -1.5 ? 1.0 : clamp((dot(-Ll, F.lamp_dir[i].xyz) - co) / max(F.lamp_dir[i].w - co, 1e-3), 0.0, 1.0);
        }
        float nl = max(dot(n, Ll), 0.0);
        if (cut > 0.0) lamp_ground += (F.lamp_col[i].rgb * max(Ll.y, 0.0) * cone + F.lamp_amb[i].rgb) * fall;
        body += c.rgb * F.lamp_amb[i].rgb * fall;
        // Within arm's reach of the camera (the cab from the seat) a street lamp's light comes in
        // through the windows and off the cab's own surfaces: CAB_FILL of it from no direction,
        // fitted to the stock 10:00 pm cab picture at Barstow (dashboard top against the road).
        if (cut > 0.0) body += c.rgb * F.lamp_col[i].rgb * (cone * fall * (1.0 - lamp_reach) * CAB_FILL);
        fall *= lamp_reach;
        vec3 lit = F.lamp_col[i].rgb * (cone * fall) * ao_light(Ll);
        body += c.rgb * lit * nl;
        shine += lit * spec_c * pow(clamp(dot(n, normalize(Ll + V)), 0.0, 1.0), spec_exp) * min(10.0 * nl, 1.0);
// The glowing part is as wide as the light is big: a metre for a tall street lamp, a
        // hand's width for a signal lamp.
        float head = clamp(cut * 0.12, 0.12, 1.0);
        if (cut > 0.0) body += (F.lamp_col[i].rgb + F.lamp_amb[i].rgb) * ((1.0 - smoothstep(0.35 * head, head, sqrt(d2))) * LAMP_HEAD);
    }
    return lamp_ground;
}

// Night glow (F.sun.w is 1 when lamps are on). `dif.lum` and `building.*`: the texture
// shines by itself where its alpha says so (docs/materials.md 4.5 and 4.10, from SCS
// Blender Tools eut2/std_passes/lum.py). The strength stands in for `aux[5]`, whose
// mapping to light units is not known.
void night_glow(Material M, vec4 c, float base_a, vec2 uv, inout vec3 body) {
    if ((M.m.y & MAT_CABGLOW) != 0u) {
        // Bits 16 and up of the flags: the material's `luminance_night`, when the loader read one.
        float lum = float((M.m.y >> 16u) & 255u);
        // The dash backlight (wts-re spec dash-backlight.md): a vertex's slot is U + 4V of its raw first UV set,
        // each part cut to an unsigned integer (a negative one is 0), at most 15. Slots 0..7 carry the interior's
        // `dashboard_color[]` while the engine runs or the lights are on (a truck with `backlight_with_lights:
        // false` waits for the engine alone); slot 14 is always lit; slot 15 is the screens, blank glass with the
        // engine off. Every surface keeps its normal lit layer; the glow is added on top.
        vec2 t = max(uv, 0.0);
        uint slot = min(uint(t.x) + 4u * uint(t.y), 15u);
        float eng = 1.0 - F.signals.w;
        float lit = (M.m.y & MAT_GLOW_ENG) != 0u ? eng : max(F.lamps.x, eng);
        vec3 sc = slot < 8u ? F.dash[slot].rgb * lit : slot == 14u ? vec3(1.0) : slot == 15u ? vec3(eng) : vec3(0.0);
        if (slot == 15u) body *= 1.0 - F.signals.w; // the screen's picture is diffuse as well as glow
        // By day the material's `luminance_output` (nits, stored over 10 in bits 24 and up), taking
        // sunlit white paper (about 30,000 nits) as 21 scene units. The game's own scale is not known.
        float day = float(M.m.y >> 24u) * (10.0 / 1400.0);
        body += c.rgb * base_a * sc * mix(day, (lum > 0.0 ? lum * GLOW_CAB_LUM : GLOW_CAB) / F.sun_color.w, F.sun.w);
    }
    else if ((M.m.y & MAT_GLOW) != 0u) body += c.rgb * base_a * base_a * (GLOW_LUM * F.sun.w);
}

// Lamps (docs/materials.md section 4.7, from SCS Blender Tools eut2/lamp/__init__.py,
// eut2/std_node_groups/lampmask_mixer_ng.py and the wiki's lamp system page): the mask
// (UV 1) says which lamp a texel belongs to, the whole part of UV1.x which corner of the
// vehicle. A lit lamp adds its base colour; the gain is ours (4 at display exposure),
// BT's preview has none and the game's HDR scale is not known.
// Returns what the lit lamps add to the highlight.
// The lit lens takes the vertex colour like the unlit one: the trailer's round lamps are painted
// red or amber there on a paint-coloured base texture, and lit without it they came out white.
vec3 vehicle_lamps(Material M, vec3 vc2) {
    vec4 m = tex(M.m.z, i_uv12.xy);
    float tile = floor(i_uv12.x);
    float on = F.lamps.x * m.a;
    if (tile < 2.0 || tile >= 4.0) on += F.lamps.y * m.b;
    else on += F.lamps.z * m.g + F.lamps.w * m.b;
    // Turn signals: the mask's red on the tiles of that side (0 and 2 left, 1 and 3 right), and the
    // high beam: the mask's green on the front tiles (mask channels table, docs/materials.md 4.7).
    if (tile < 4.0) on += (mod(tile, 2.0) < 0.5 ? F.signals.x : F.signals.y) * m.r;
    if (tile < 2.0) on += F.signals.z * m.g;
    return tex_or_white(M.m.x, i_uv).rgb * vc2 * on * (20.0 / F.sun_color.w);
}
