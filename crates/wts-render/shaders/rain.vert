#version 460
// Rain streaks: one triangle per live particle (3 vertices), our own GLSL written from
// A:/dev/wts-re/specs/sky-weather-complete.md section 5b:
//  P3 box half-sizes 10 x 6 x 10 around the camera, start positions uniform in the box, camera motion
//     removed and positions wrapped by whole box sizes;
//  P4 fall along d accumulated on the CPU (F.cam_hi.w, wrapped by the box height);
//  P5 vertex 0 at P, vertices 1 and 2 at P + 2.0 d, UVs (0.5,0) (0,1) (1,1), eye-x offsets 0, -s, +s, s = 0.01.
// Stubs (RUN SW-11): d is world down (P6), vertex colour and offset unpack scale (P7, P5).
#include "common.glsl"

layout(location = 0) out vec2 o_uv;
layout(location = 1) out vec3 o_rel;

const vec3 HALF = vec3(10.0, 6.0, 10.0);
const float LENGTH = 2.0;
const float SIZE = 0.01;
const uint SEED = 0x1dcff5u;

// Uniform in [0,1) from a hash of the particle draw index (the spec fixes the seed and the
// distribution, not the generator).
float draw01(uint n) {
    uint s = (n ^ SEED) * 747796405u + 2891336453u;
    s = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    s = (s >> 22u) ^ s;
    return float(s >> 8u) * (1.0 / 16777216.0);
}

void main() {
    uint i = uint(gl_InstanceIndex);
    vec3 box = 2.0 * HALF;
    vec3 p0 = (2.0 * vec3(draw01(3u * i), draw01(3u * i + 1u), draw01(3u * i + 2u)) - 1.0) * HALF;

    vec3 d = vec3(0.0, -1.0, 0.0);
    // Camera position folded into the box (cam_hi is exact in float, so mod is exact).
    vec3 cam = mod(F.cam_hi.xyz, box) + F.cam_lo.xyz;
    vec3 rel = p0 + d * F.cam_hi.w - cam;
    rel = mod(rel + HALF, box) - HALF;

    vec3 pos = rel;
    float off = 0.0;
    uint v = uint(gl_VertexIndex);
    vec2 uv = vec2(0.5, 0.0);
    if (v == 1u) { pos += LENGTH * d; off = -SIZE; uv = vec2(0.0, 1.0); }
    if (v == 2u) { pos += LENGTH * d; off = SIZE; uv = vec2(1.0, 1.0); }

    // Eye x axis in camera-relative world space.
    vec4 a = F.inv_view_proj * vec4(-1.0, 0.0, 0.5, 1.0);
    vec4 b = F.inv_view_proj * vec4(1.0, 0.0, 0.5, 1.0);
    vec3 right = normalize(b.xyz / b.w - a.xyz / a.w);
    pos += right * off;

    gl_Position = F.view_proj * vec4(pos, 1.0);
    o_uv = uv;
    o_rel = pos;
}
