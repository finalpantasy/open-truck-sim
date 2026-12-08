// Base family of draw.frag: texture lookups and the sun shadow, used by every other family.
// Included by draw.frag only (after its inputs); not a shader on its own.
vec4 tex(uint id, vec2 uv) { return texture(sampler2D(textures[nonuniformEXT(id)], samp), uv); }
vec4 tex_or_white(uint id, vec2 uv) { return id != 0xFFFFFFFFu ? tex(id, uv) : vec4(1.0); }

// Fraction of sunlight reaching the point. The atlas holds the four 2048 cascades as a 2x2 block in
// its left half and the 4096 far view (100-2000 m) in its right half (src/lib.rs, render-frame
// spec section 3). One comparison tap, or four bilinear taps three quarters of a texel out.
float shadow_tap(uint v, vec4 q, bool soft) {
    vec2 uv = v == FAR_VIEW ? vec2(0.5 + (q.x * 0.5 + 0.5) * 0.5, q.y * 0.5 + 0.5)
                            : (q.xy * 0.5 + 0.5 + vec2(float(v & 1u), float(v >> 1u))) * vec2(0.25, 0.5);
    float z = q.z + 0.00002;
    if (!soft) return texture(shadow_map, vec3(uv, z));
    // One atlas texel is 1/8192 across and 1/4096 down for both map sizes.
    vec2 o = vec2(0.75 / 8192.0, 0.75 / 4096.0);
    return 0.25 * (texture(shadow_map, vec3(uv + o, z)) + texture(shadow_map, vec3(uv - o, z))
                 + texture(shadow_map, vec3(uv + vec2(o.x, -o.y), z)) + texture(shadow_map, vec3(uv + vec2(-o.x, o.y), z)));
}

// The far view. Receiver offset from the spec: along the normal by 0.51 (1 - (N.L)^2) and 1.02 m
// towards the camera. Fades out at its edge.
float far_shadow(vec3 rel, vec3 n, bool soft) {
    if (F.shadow_info[FAR_VIEW].w < 0.5) return 1.0;
    float nl = dot(n, F.sun.xyz);
    vec3 p = rel + n * (0.51 * (1.0 - nl * nl)) - normalize(rel) * 1.02;
    vec4 q = F.shadow_vp[FAR_VIEW] * vec4(p, 1.0);
    float e = max(abs(q.x), abs(q.y));
    if (e > 0.985) return 1.0;
    return mix(shadow_tap(FAR_VIEW, q, soft), 1.0, smoothstep(0.8, 0.985, e));
}

// The first cascade that holds the point (its lookup moved along the normal by a texel and a half,
// which removes acne without a large depth bias); the last cascade fades into the far view at its
// edge, and points past every cascade read the far view.
float sun_shadow(vec3 rel, vec3 n, bool soft) {
    uint near = uint(F.shadow_info[FAR_VIEW].z);
    for (uint k = 0u; k < near; ++k) {
        float texel = F.shadow_info[k].y;
        vec4 q = F.shadow_vp[k] * vec4(rel + n * texel * 1.5, 1.0);
        float e = max(abs(q.x), abs(q.y));
        if (e > 0.985) continue;
        float s = shadow_tap(k, q, soft);
        if (k + 1u == near && e > 0.8) s = mix(s, far_shadow(rel, n, soft), smoothstep(0.8, 0.985, e));
        return s;
    }
    return far_shadow(rel, n, soft);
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
