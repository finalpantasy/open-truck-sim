// Base family of draw.frag: texture lookups and the sun shadow, used by every other family.
// Included by draw.frag only (after its inputs); not a shader on its own.
vec4 tex(uint id, vec2 uv) { return texture(sampler2D(textures[nonuniformEXT(id)], samp), uv); }
vec4 tex_or_white(uint id, vec2 uv) { return id != 0xFFFFFFFFu ? tex(id, uv) : vec4(1.0); }

// Fraction of sunlight reaching the point. The atlas holds the four cascades as a 2x2 block in
// its left part and the far view (100-2000 m) in its right part (src/lib.rs, render-frame
// spec section 3). Mode 0 (`stock`) keeps the exact stock 1/4-tap path; modes 1..3 add
// IGN-rotated Vogel-disk PCF, all-cascade blending, and contact-hardening PCSS.

float shadow_ign(vec2 px, uint frame) {
    vec3 magic = vec3(0.06711056, 0.00583715, 52.9829189);
    vec2 p = px + vec2(float(frame & 63u) * 5.588238);
    return fract(magic.z * fract(dot(p, magic.xy)));
}

vec2 shadow_vogel(int i, int n, float phi) {
    float r = sqrt((float(i) + 0.5) / float(n));
    float theta = float(i) * 2.39996323 + phi;
    return vec2(cos(theta), sin(theta)) * r;
}

void shadow_atlas_rect(uint v, out vec2 uv_org, out vec2 uv_scale, out float side_res) {
    vec2 inv_atlas = F.shadow_cfg.yz;
    if (v == FAR_VIEW) {
        side_res = float(F.shadow_ctrl.w);
        uv_scale = vec2(side_res) * inv_atlas;
        uv_org = vec2(2.0 * F.shadow_cfg.w * inv_atlas.x, 0.0);
    } else {
        side_res = F.shadow_cfg.w;
        uv_scale = vec2(side_res) * inv_atlas;
        uv_org = vec2(float(v & 1u), float(v >> 1u)) * uv_scale;
    }
}

float shadow_tap(uint v, vec4 q, bool soft) {
    vec2 uv_org, uv_scale;
    float side_res;
    shadow_atlas_rect(v, uv_org, uv_scale, side_res);
    vec2 uv = uv_org + (q.xy * 0.5 + 0.5) * uv_scale;
    float z = q.z + 0.00002;
    if (!soft) return texture(shadow_map, vec3(uv, z));
    vec2 o = 0.75 * F.shadow_cfg.yz;
    return 0.25 * (texture(shadow_map, vec3(uv + o, z)) + texture(shadow_map, vec3(uv - o, z))
                 + texture(shadow_map, vec3(uv + vec2(o.x, -o.y), z)) + texture(shadow_map, vec3(uv + vec2(-o.x, o.y), z)));
}

float shadow_vogel_pcf(uint v, vec4 q, float nl, float radius_texels, int taps, float phi) {
    vec2 uv_org, uv_scale;
    float side_res;
    shadow_atlas_rect(v, uv_org, uv_scale, side_res);
    vec2 base_uv = uv_org + (q.xy * 0.5 + 0.5) * uv_scale;
    vec2 texel_uv = F.shadow_cfg.yz;
    vec2 uv_min = uv_org + 0.5 * texel_uv;
    vec2 uv_max = uv_org + uv_scale - 0.5 * texel_uv;
    float depth_span = v == FAR_VIEW ? 5000.0 : max(F.shadow_info[v].z, 1.0);
    float slope = sqrt(max(1.0 - nl * nl, 0.0)) / max(nl, 0.2);
    float bias = 0.00002 + (radius_texels * F.shadow_info[v].y * 0.25 * slope) / depth_span;
    float z = q.z + bias;
    vec2 step_uv = radius_texels * texel_uv;
    float sum = 0.0;
    for (int i = 0; i < taps; ++i) {
        vec2 suv = clamp(base_uv + shadow_vogel(i, taps, phi) * step_uv, uv_min, uv_max);
        sum += texture(shadow_map, vec3(suv, z));
    }
    return sum / float(taps);
}

float shadow_pcss(uint v, vec4 q, float nl, float phi) {
    vec2 uv_org, uv_scale;
    float side_res;
    shadow_atlas_rect(v, uv_org, uv_scale, side_res);
    vec2 base_uv = uv_org + (q.xy * 0.5 + 0.5) * uv_scale;
    vec2 texel_uv = F.shadow_cfg.yz;
    vec2 uv_min = uv_org + 0.5 * texel_uv;
    vec2 uv_max = uv_org + uv_scale - 0.5 * texel_uv;
    float depth_span = max(F.shadow_info[v].z, 1.0);
    float texel_m = F.shadow_info[v].y;

    // Step 1: Blocker search (8 Vogel-disk taps on raw depth).
    float search_texels = clamp(0.45 / max(texel_m, 0.001), 2.5, 14.0);
    vec2 search_uv = search_texels * texel_uv;
    float z_search = q.z + 0.00004;
    float blocker_sum = 0.0;
    int blocker_n = 0;
    for (int i = 0; i < 8; ++i) {
        vec2 suv = clamp(base_uv + shadow_vogel(i, 8, phi) * search_uv, uv_min, uv_max);
        float d = textureLod(shadow_depth, suv, 0.0).r;
        if (d > z_search) {
            blocker_sum += d;
            blocker_n += 1;
        }
    }
    if (blocker_n == 0) return 1.0;

    // Step 2: Contact-hardening penumbra width from blocker-to-receiver distance.
    float avg_blocker = blocker_sum / float(blocker_n);
    float dist_m = max(avg_blocker - q.z, 0.0) * depth_span;
    float penumbra_texels = clamp((dist_m * F.shadow_cfg.x) / max(texel_m, 0.001), 0.75, 12.0);

    // Step 3: Variable-radius 16-tap Vogel-disk PCF.
    float slope = sqrt(max(1.0 - nl * nl, 0.0)) / max(nl, 0.2);
    float bias = 0.00002 + (penumbra_texels * texel_m * 0.25 * slope) / depth_span;
    float z = q.z + bias;
    vec2 filter_uv = penumbra_texels * texel_uv;
    float sum = 0.0;
    for (int i = 0; i < 16; ++i) {
        vec2 suv = clamp(base_uv + shadow_vogel(i, 16, phi) * filter_uv, uv_min, uv_max);
        sum += texture(shadow_map, vec3(suv, z));
    }
    return sum / 16.0;
}

float sample_cascade(uint v, vec4 q, float nl, bool soft, float phi) {
    uint mode = F.shadow_ctrl.x;
    if (mode == 0u) return shadow_tap(v, q, soft);
    if (v == FAR_VIEW) return shadow_vogel_pcf(v, q, nl, 1.5, 4, phi);
    if (mode >= 2u && v < 2u && soft) return shadow_pcss(v, q, nl, phi);
    int taps = (v < 2u && soft) ? 8 : 4;
    float rad = v < 2u ? 1.75 : 2.0;
    return shadow_vogel_pcf(v, q, nl, rad, taps, phi);
}

// The far view. Receiver offset from the spec: along the normal by 0.51 (1 - (N.L)^2) and 1.02 m
// towards the camera. Fades out at its edge.
float far_shadow(vec3 rel, vec3 n, bool soft, float phi) {
    if (F.shadow_info[FAR_VIEW].w < 0.5) return 1.0;
    float nl = clamp(dot(n, F.sun.xyz), 0.0, 1.0);
    vec3 p = rel + n * (0.51 * (1.0 - nl * nl)) - normalize(rel) * 1.02;
    vec4 q = F.shadow_vp[FAR_VIEW] * vec4(p, 1.0);
    float e = max(abs(q.x), abs(q.y));
    if (e > 0.985) return 1.0;
    return mix(sample_cascade(FAR_VIEW, q, nl, soft, phi), 1.0, smoothstep(0.8, 0.985, e));
}

// The first cascade that holds the point; in `stock` mode only the last cascade blends into
// the far view; in `stable`/`soft`/`ultra` every cascade blends smoothly into the next.
float sun_shadow(vec3 rel, vec3 n, bool soft) {
    uint near = uint(F.shadow_info[FAR_VIEW].z);
    uint mode = F.shadow_ctrl.x;
    float nl = clamp(dot(n, F.sun.xyz), 0.0, 1.0);
    float phi = mode == 0u ? 0.0 : shadow_ign(gl_FragCoord.xy, F.shadow_ctrl.y) * 6.2831853;
    float bias_scale = mode == 0u ? 1.5 : (1.35 - 0.45 * nl);
    float blend_start = mode == 0u ? 0.8 : 0.86;

    for (uint k = 0u; k < near; ++k) {
        float texel = F.shadow_info[k].y;
        vec4 q = F.shadow_vp[k] * vec4(rel + n * texel * bias_scale, 1.0);
        float e = max(abs(q.x), abs(q.y));
        if (e > 0.985) continue;
        float s = sample_cascade(k, q, nl, soft, phi);
        if (e > blend_start) {
            float w = smoothstep(blend_start, 0.985, e);
            if (k + 1u == near) {
                s = mix(s, far_shadow(rel, n, soft, phi), w);
            } else if (mode != 0u) {
                float next_texel = F.shadow_info[k + 1u].y;
                vec4 qn = F.shadow_vp[k + 1u] * vec4(rel + n * next_texel * bias_scale, 1.0);
                if (max(abs(qn.x), abs(qn.y)) <= 0.985) {
                    s = mix(s, sample_cascade(k + 1u, qn, nl, soft, phi), w);
                }
            }
        }
        return s;
    }
    return far_shadow(rel, n, soft, phi);
}

// The `mult` blend flavor (docs/materials.md section 5, from SCS Blender Tools flavors/blend_mult.py):
// the layer's colour multiplies what is behind it; unlit, where its alpha is 0 it changes nothing.
// The blended pass has one blend state (source over), so the product is written as a source-over
// pair: cover = 1 - the smallest channel, colour = what is left of the factor above that. That is
// the exact product for a grey factor or a white surface behind, and close on the pale panels
// these layers lie on; on a dark surface a coloured factor comes out a little too bright.
vec4 mult_blend(vec4 c) {
    vec3 s = mix(vec3(1.0), clamp(c.rgb, 0.0, 1.0), c.a);
    float lo = min(s.r, min(s.g, s.b));
    float a = 1.0 - lo;
    return vec4((s - lo) / max(a, 0.001), a);
}

// The live vehicle cube (src/cube.rs) along the mirrored view ray `rd` of a point `d` metres from
// the eye. Behaviour spec of the stock game: the ray's height is stretched with distance,
// 1 + 20 x sat((d^2 - 1) / 90000) (1.2 at 30 m, 21 from 300 m), so far surfaces mirror almost
// straight up or down; the mip level is the hardware's own pick from the screen derivatives.
vec3 cube_env(vec3 rd, float d) {
    rd.y *= 1.0 + 20.0 * clamp((d * d - 1.0) / 90000.0, 0.0, 1.0);
    return texture(samplerCube(env_cube, samp), rd).rgb;
}
