#version 460
// The overlay's line set (src/overlay.rs, Overlay::lines): one instance per
// segment, six vertices made here. Ends are in metres; the push block places,
// turns and zooms them onto the window, flat or seen from a tilted eye.
//
// The band is built on the ground (pixels from the origin before the tilt, x
// right, y down) and each corner is then projected, so a band keeps its width
// in metres under the tilt: it narrows with distance and a road across the
// view is thinner than one along it. The position is given with its depth, so
// the GPU cuts what lies behind the eye and interpolates across the band
// correctly. The quad reaches half a window pixel past the band on each side
// for the fragment shader to smooth the edge.

layout(push_constant) uniform Push {
    vec2 scale;   // 2 / window size
    vec2 origin;  // window pixel where `center` lands
    vec2 center;  // metres
    vec2 rot;     // cos, sin of the turn
    float zoom;   // pixels per metre at `center`
    float width_scale;
    float min_half_px;
    float grow_px;
    vec4 over;    // linear rgb, and how much it replaces the segment's colour
    vec2 tilt;    // x: depth gained per ground pixel up the window (0 is flat); y: how much the up axis is squeezed (1 is flat)
    float far;    // the tilted eye's far plane as a depth: segments are cut there
    float end_reach; // how far a segment reaches past its ends, in half widths
} pc;

layout(location = 0) in vec4 in_ends;       // a.xy, b.xy
layout(location = 1) in vec2 in_half_width; // metres, at a and at b
layout(location = 2) in vec4 in_color;      // sRGB-encoded

layout(location = 0) out vec4 out_color;
layout(location = 1) out vec2 out_across; // x: place across the band, -1 and 1 at its edges

// A segment nearer the eye than this depth is cut there (1 is the depth at `center`).
const float NEAR = 0.2;

vec2 ground(vec2 m) {
    vec2 d = (m - pc.center) * pc.zoom;
    return vec2(d.x * pc.rot.x - d.y * pc.rot.y, d.x * pc.rot.y + d.y * pc.rot.x);
}

float depth(vec2 g) {
    return 1.0 - g.y * pc.tilt.x;
}

void main() {
    const vec2 corner[6] = vec2[6](vec2(0, -1), vec2(1, -1), vec2(0, 1), vec2(0, 1), vec2(1, -1), vec2(1, 1));
    vec2 c = corner[gl_VertexIndex];
    vec2 a = ground(in_ends.xy);
    vec2 b = ground(in_ends.zw);
    float wa = depth(a);
    float wb = depth(b);
    vec3 s = in_color.rgb;
    vec3 lin = mix(s / 12.92, pow((s + 0.055) / 1.055, vec3(2.4)), step(vec3(0.04045), s));
    out_color = vec4(mix(lin, pc.over.rgb, pc.over.a), in_color.a);
    out_across = vec2(0.0);
    if (wa < NEAR && wb < NEAR) {
        // Wholly behind the eye: no triangle.
        gl_Position = vec4(2.0, 2.0, 0.0, 1.0);
        return;
    }
    if (wa < NEAR) {
        a = mix(a, b, (NEAR - wa) / (wb - wa));
    } else if (wb < NEAR) {
        b = mix(b, a, (NEAR - wb) / (wa - wb));
    }
    // The same at the far plane.
    wa = depth(a);
    wb = depth(b);
    if (wa > pc.far && wb > pc.far) {
        gl_Position = vec4(2.0, 2.0, 0.0, 1.0);
        return;
    }
    if (wa > pc.far) {
        a = mix(a, b, (wa - pc.far) / (wa - wb));
    } else if (wb > pc.far) {
        b = mix(b, a, (wb - pc.far) / (wb - wa));
    }
    vec2 along = b - a;
    float len = length(along);
    along = len > 1e-5 ? along / len : vec2(1.0, 0.0);
    vec2 normal = vec2(-along.y, along.x);
    vec2 e = c.x < 0.5 ? a : b;
    float w = max(depth(e), NEAR);
    // Window pixels per ground pixel at this end: across the band, and the smaller of sideways and up the window.
    float across = max(length(vec2(normal.x / w + normal.y * e.x * pc.tilt.x / (w * w), normal.y * pc.tilt.y / (w * w))), 1e-4);
    float least = max(min(1.0 / w, pc.tilt.y / (w * w)), 1e-4);
    float half_g = max((c.x < 0.5 ? in_half_width.x : in_half_width.y) * pc.width_scale * pc.zoom, pc.min_half_px / across) + pc.grow_px / across;
    float reach = half_g + 0.5 / least;
    // Ends reach past the joint so a bend has no notch (none for dashed roads, whose blocks end where they end).
    vec2 g = e + along * (c.x < 0.5 ? -pc.end_reach : pc.end_reach) * half_g + normal * c.y * reach;
    out_across = vec2(c.y * reach / half_g, 0.0);
    float gw = depth(g);
    gl_Position = vec4((pc.origin * gw + vec2(g.x, g.y * pc.tilt.y)) * pc.scale - gw, 0.0, gw);
}
