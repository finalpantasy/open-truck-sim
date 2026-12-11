#version 460
// Rain streak pixel stage (sky-weather-complete P1): alpha = vertex alpha x texture alpha,
// rgb = texture rgb x diffuse x (2 x vertex colour) x light, then the fog mix.
// Stubs (RUN SW-11, P7): vertex colour taken as 0.5 (so 2 x colour = 1), diffuse 1, and `light` is
// our ambient sky light, not the stock forward-light sum.
#include "common.glsl"

layout(location = 0) in vec2 i_uv;
layout(location = 1) in vec3 i_rel;
layout(location = 0) out vec4 o_color;

void main() {
    uint slot = floatBitsToUint(F.weather2.z);
    if (slot == 0xFFFFFFFFu) discard;
    vec4 t = texture(sampler2D(textures[nonuniformEXT(slot)], samp), i_uv);
    vec3 light = tonemap(F.sky_amb.rgb);
    vec3 col = apply_fog(t.rgb * light, i_rel);
    float alpha = t.a;
    if (alpha < 0.004) discard;
    o_color = vec4(col, alpha);
}
