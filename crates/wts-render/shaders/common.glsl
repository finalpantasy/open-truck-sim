// Shared layout of the renderer's one descriptor set. Keep in step with
// src/gpu_types.rs (the Rust side of every struct here).
#extension GL_EXT_nonuniform_qualifier : require

struct DrawItem {
    uvec4 a;        // instance, material, vertex base, index base (global)
    uvec4 b;        // meshlet base, meshlet-vertex base, meshlet-triangle base, lod count (low 3 bits) | extras offset << 3
    vec4 sphere;    // bounds in model space: centre, radius
    uvec4 lods[4];  // first index, index count, first meshlet, meshlet count
    vec4 lod_error; // per LOD, model units
};

struct Instance {
    vec4 hi;        // position, high part; w: largest axis scale
    vec4 lo;        // position, low part (64-bit position = hi + lo); w: chunk slot + 1, or 0
                    // for a whole-scene instance. A chunk instance keeps its sector-local
                    // position in hi and the chunk's offset from the camera comes per frame.
    vec4 c0;        // basis columns (rotation times scale)
    vec4 c1;
    vec4 c2;
};

struct Material {
    uvec4 m;        // base texture (~0 = none), flags, second layer, third layer
    vec4 tint;      // diffuse colour; a: add_ambient
    uvec4 k;        // effect kind (FX_*); y, z, w: reflection, Fresnel and glass tint (gpu_types.rs, pack_env)
    vec4 spec;      // specular colour; a: shininess
    uvec4 n;        // normal map texture (~0 = none), its UV set (0, 1, 2), -, -
};

struct Meshlet {
    uvec4 m;        // vertex offset, triangle offset, counts (v | t << 8), -
    vec4 sphere;
    vec4 cone;
};

const uint MAT_CUTOUT = 1u;
const uint MAT_BLEND = 2u;
const uint MAT_WATER = 4u;
const uint MAT_VEG = 8u;
const uint MAT_GLOW = 16u;
const uint MAT_LIGHT = 32u;
const uint MAT_CABGLOW = 128u; // glow that follows the vehicle light switch (dashboard backlight)
const uint MAT_GLOW_ON = 512u; // with MAT_CABGLOW: glows whatever the light switch says (screens, `backlight_with_lights: false`)
const uint MAT_LAMP = 64u;
const uint MAT_DECAL = 1024u; // `decal` effects (road paint, cracks, signs on walls): drawn a little toward the camera (view_clip_mat)
const uint MAT_MIRROR = 256u; // mirror glass: shows the picture of its mirror view (src/mirrors.rs)
const uint MAT_GLOW_ENG = 4096u; // with MAT_CABGLOW: glows with the engine only, not the light switch (`backlight_with_lights: false`)
const uint MAT_MULT = 2048u; // the `mult` blend flavor: the layer multiplies what is behind it
const uint MAT_PAINTMASK = 65536u; // truck paint with a mask sheet in the second layer (m.z); colours packed in n.z (red), n.w (green), k.w (blue), see unpack_paint
const uint MAT_AIRBRUSH = 131072u; // with MAT_PAINTMASK: airbrush flavor (mask rgb is the colour, mask alpha the weight)
const uint MAT_ALTUV = 262144u; // with MAT_PAINTMASK: the mask sheet is on UV set 2
const uint MAT_DETAIL = 32768u; // detail tuft: vertex rgb = instance tint I, alpha = model vertex red V.r
const uint MAT_NOCAST = 8192u; // casts no sun shadow (terrain, road and sidewalk ground)
const uint MAX_CHUNKS = 1024u;
// Effect kinds: keep in step with gpu_types.rs.
const uint FX_DIF = 0u, FX_AMOD = 1u, FX_MULT = 2u, FX_MULT_IAMOD = 3u, FX_WEIGHT = 4u, FX_OVER_OPAC = 5u, FX_OCLU = 6u, FX_LEAVES = 7u, FX_GRASS = 8u, FX_GLASS = 9u, FX_PAINT = 10u, FX_LAMP = 11u, FX_SIGN = 12u, FX_MSDF = 13u, FX_UNLIT = 14u, FX_WEIGHT_TG = 15u, FX_GROUND2 = 16u;
// Where sign text is cut in its distance field (0.5 is the drawn outline). Fitted: see docs/signs.md.
const float MSDF_CUT = 0.33;
// Bits of Material.k.y above the three env_factor bytes (gpu_types.rs, pack_env).
const uint ENV_ON = 1u << 24, ENV_NOFRESNEL = 2u << 24, ENV_SCHLICK = 4u << 24, ENV_WEIGHT = 8u << 24, ENV_VEHICLE = 16u << 24, ENV_SOFT = 32u << 24, ENV_FLIP = 64u << 24;
// Set on the material index a vertex stage hands on: the mesh has colour and UV sets 1 and 2.
const uint HAS_EXTRAS = 0x80000000u;

layout(set = 0, binding = 0, std140) uniform Frame {
    mat4 view_proj;     // camera-relative
    mat4 inv_view_proj;
    vec4 cam_hi;
    vec4 cam_lo;
    vec4 planes[5];     // camera-relative, inside when dot(n, p) + d >= 0
    vec4 sun;           // xyz towards the directional light (sun, or moon stand-in); w 1 when lamps are on (night)
    vec4 fog;           // rgb fog colour away from the sun; w clear distance (m)
    vec4 horizon;       // rgb fog colour towards the sun; w halvings per metre
    vec4 zenith;        // x fog height offset (m), y halvings of fog density per metre up
    vec4 params;        // x projection scale (px per unit at 1 m), y LOD pixel error, z draw count, w max draws
    uvec4 flags;        // x: 1 = mesh-shader commands, y: debug view, z: shadow buckets in use (0 or 4),
                        // w: bit k set = bucket k is redrawn this frame; bit 4: bucket 3 draws the far view
    mat4 shadow_vp[5];  // camera-relative to shadow clip (xy -1..1, z reverse: 1 nearest the sun);
                        // 0..3 the cascades, 4 the far view, each as it was last drawn
    vec4 shadow_info[5]; // x: 1 / radius, y: texel size in metres; [4].z cascades in use, [4].w far view drawn
    vec4 sun_color;     // rgb sun radiance; w exposure
    vec4 sky_amb;       // rgb flat ambient light
    vec4 lamps;         // the moving object's lamps, 0..1: x parking lights, y low beam, z brake, w reverse
    vec4 signals;       // the moving object's signal lamps, 0..1: x left arrow lit, y right arrow lit, z high beam, w engine off (screens dark)
    vec4 dash[8];       // dash backlight slot colours 0..7 (`dashboard_color[]`, padded with white)
    vec4 view;          // x object draw distance, y vegetation draw distance, z smallest radius drawn (px), w vegetation LOD scale
    vec4 veg;           // x tree shadow distance, y small-plant shadow distance, z small-plant radius, w soft-shadow distance
    vec4 band;          // measuring filter for culling: x min distance, y max distance (0 = off), z 1 plants only / 2 no plants
    vec4 sun_disc;      // xyz towards the sun itself (the disc); w star brightness
    vec4 disc_color;    // rgb sun disc radiance
    vec4 sun_spec;      // rgb specular colour of the directional light
    vec4 sky_top;       // rgb sky colour added towards the zenith
    vec4 spot_pos[2];   // spot lights: xyz relative to the camera; w range (m), 0 = off
    vec4 spot_dir[2];   // xyz forward; w tangent of the half angle across
    vec4 spot_right[2]; // xyz right; w tangent of the half angle up and down
    vec4 spot_col[2];   // rgb diffuse colour; w specular over diffuse
    vec4 lamp_fill;     // rgb added to the ambient light on surfaces at night (stands in for street lamp pools)
    uvec4 lamp_n;       // x: map lights in use (0 by day)
    vec4 lamp_pos[480];  // map lights (street lamps): xyz relative to the camera; w range (m)
    vec4 lamp_col[480];  // rgb colour of the cone; w cosine of the half outer angle (-2 = all round)
    vec4 lamp_dir[480];  // xyz direction of the cone; w cosine of the half inner angle
    vec4 lamp_amb[480];  // rgb colour sent all round; w cut range: full strength out to it (m)
    // Mirror views (src/mirrors.rs): up to four, each with three command buckets after the cascades.
    uvec4 mirror_n;         // x: views, y: texture slot of the mirror picture sheet, z: commands per mirror bucket,
                            // w: bit v set = view v is drawn this frame
    vec4 mirror_view;       // x: draw distance (m), y: smallest radius drawn (px)
    mat4 mirror_vp[5];      // relative to the main camera, to the view's clip space
    mat4 mirror_inv_vp[5];
    vec4 mirror_planes[25]; // five per view, as `planes`
    vec4 mirror_eye[5];     // xyz: the view's eye relative to the main camera; w: projection scale (px per unit at 1 m)
    vec4 mirror_face[5];    // xyz: centre of the mirror glass relative to the main camera; w: 0 the far mirror, 1 the driver's
    vec4 mirror_uv[5];      // mesh UV to the picture sheet: xy scale, zw offset
    vec4 mirror_rect[5];    // the view's part of the sheet, half a texel in: min xy, max zw
    uvec4 flare_n;      // x: flares drawn this frame
    vec4 flare_pos[256];  // lamp flares: xyz centre relative to the camera; w texture slot
    vec4 flare_rect[256]; // xy the quad's centre on the flare's plane, zw its half size (m)
    vec4 flare_uv[256];   // texture coordinates at the left bottom (xy) and right top (zw)
    vec4 flare_col[256];  // rgb colour added at full texture; w pull towards the camera (m)
    uvec4 sky_tex;        // x: sky_a slot (~0 = none), y: sky_b slot, z: stars slot, w: floatBitsToUint(blend)
    uvec4 sky_tex2;       // x: nice mask A slot, y: nice mask B, z: bad colour A, w: bad colour B
    uvec4 sky_tex3;       // x: bad mask A, y: bad mask B, z: floatBitsToUint(nice-to-bad weight), w: floatBitsToUint(night_weight)
    vec4 sky_col;         // rgb: sky_color; w: sun_opacity
    vec4 sky_bot;         // rgb: sky_bottom_color; w: stars_color
    vec4 sun_halo;        // rgb: sun_halo_color; w: moon_halo_scale
    vec4 moon_dir;        // xyz: toward moon; w unused
    vec4 moon_col;        // rgb: moon_color
    vec4 moon_halo;       // rgb: moon_halo_color
    vec4 starmap_col;     // rgb: starmap_color
    vec4 weather;         // x wetness 0..1, y rain_intensity 0..1, z specular_strength, w env_strength
    vec4 weather2;        // x time_s, y shadow_strength, z rain_tex slot, w rain_alpha
    // The live vehicle reflection cube (src/cube.rs): faces +X, -X, +Y, -Y, +Z, -Z (Vulkan cube layers).
    mat4 cube_vp[6];      // relative to the main camera, to each face's clip space
    mat4 cube_inv_vp[6];
    vec4 cube_eye;        // xyz: the cube's centre relative to the main camera; w: its far plane (m)
    uvec4 cube_info;      // x: the mirror view slot that culls for the cube (~0 = none), y: bit f = face f
                          // drawn this frame, z: 1 once every face holds a picture
    uvec4 ao_info;        // x: 1 when the camera passes read the SSAO texture (src/ssao.rs)
    vec4 ao_cam[3];       // camera right, up, forward in world axes
    vec4 ao_apply;        // SSAO constants: power, direction strength, reflection strength, floor
    vec4 tone[3];         // tone curve (src/tone.rs): (xt, xb, xs, xe), (black, yb, ys, white), (slope, toe exp, shoulder exp, -)
    vec4 shadow_cfg;      // x: sun angular radius, y: 1 / atlas_w, z: 1 / atlas_h, w: cascade_res
    uvec4 shadow_ctrl;    // x: mode (0=stock,1=stable,2=soft,3=ultra), y: frame_no, z: contact_active, w: far_res
    vec4 low_light[2];    // tone-map low-light desaturation: (min luma, 1 / range, -, -), low colour (spec render-frame.md 9.13 SS2b)
    uvec4 cloud_info;     // cloud shadows (src/cloud_shadow.rs, spec render-frame.md FPg): x, y texture slots of the two layers (NO_TEXTURE = none)
    vec4 cloud_w;         // x, y: layer weights W
    vec4 cloud_uv[2];     // per layer: xy 1 / area (1/m), zw the camera's picture coordinate (wrapped, scroll included)
} F;

layout(set = 0, binding = 1, std430) readonly buffer Draws { DrawItem draws[]; };
layout(set = 0, binding = 2, std430) readonly buffer Instances { Instance inst[]; };
layout(set = 0, binding = 3, std430) readonly buffer Materials { Material mats[]; };
// The vertex array, as two pages of VERT_PAGE vertices of one buffer: one binding cannot span
// more than 4 GiB. VERT_PAGE is the same number as in src/lib.rs.
const uint VERT_PAGE = 178954240u;
layout(set = 0, binding = 4, std430) readonly buffer Verts { float v[]; } vpage[2];
layout(set = 0, binding = 5, std430) readonly buffer Meshlets { Meshlet meshlets[]; };
layout(set = 0, binding = 6, std430) readonly buffer MeshletVerts { uint mverts[]; };
layout(set = 0, binding = 7, std430) readonly buffer MeshletTris { uint mtris[]; };
layout(set = 0, binding = 8, std430) buffer Commands { uint cmds[]; };
layout(set = 0, binding = 9, std430) buffer Counts { uint counts[]; };
layout(set = 0, binding = 10) uniform sampler samp;
layout(set = 0, binding = 11) uniform sampler2DShadow shadow_map;
struct GlassDrop {
    vec4 pos_radius;
    vec4 right_stretch;
    vec4 up_alpha;
    uvec4 meta;
};

layout(set = 0, binding = 12, std430) readonly buffer Chunks { vec4 chunk_off[]; }; // xyz: chunk origin - camera; w: 1 when visible
layout(set = 0, binding = 13, std430) readonly buffer GlassDrops { GlassDrop glass_drops[]; };
// The live vehicle reflection cube (src/cube.rs): scene-linear radiance before exposure, HDR.
layout(set = 0, binding = 14) uniform textureCube env_cube;
layout(set = 0, binding = 15) uniform texture2D ssao_tex; // RGBA8: bent normal rg, reflection occlusion b, AO a (src/ssao.rs)
layout(set = 0, binding = 16) uniform sampler2D shadow_depth; // raw shadow depth for PCSS blocker search
layout(set = 0, binding = 17) uniform texture2D sss_tex; // R8: screen-space contact shadows (src/contact_shadows.rs)
layout(set = 0, binding = 18) uniform texture2D textures[];

layout(push_constant) uniform Push { uint bucket; } pc;

// 1 in the pipelines that draw the vehicle cube's faces: colour leaves as scene-linear radiance,
// before exposure and tone curve (see `tonemap`).
layout(constant_id = 1) const uint HDR_OUT = 0u;

mat3 basis(Instance i) { return mat3(i.c0.xyz, i.c1.xyz, i.c2.xyz); }

// The instance origin relative to the camera. A chunk instance adds its sector-local
// position to the chunk offset the CPU computed in 64-bit this frame; a whole-scene
// instance subtracts the camera from two 32-bit halves each.
vec3 origin_rel(Instance i) {
    uint c = min(uint(i.lo.w), MAX_CHUNKS);
    if (c != 0u) return chunk_off[c - 1u].xyz + i.hi.xyz;
    return (i.hi.xyz - F.cam_hi.xyz) + (i.lo.xyz - F.cam_lo.xyz);
}

bool chunk_visible(Instance i) {
    uint c = min(uint(i.lo.w), MAX_CHUNKS);
    return c == 0u || chunk_off[c - 1u].w != 0.0;
}

bool sphere_visible(vec3 c, float r) {
    for (int p = 0; p < 5; ++p) {
        if (dot(F.planes[p].xyz, c) + F.planes[p].w < -r) return false;
    }
    return true;
}

// Buckets 0..2 are the camera passes; 3..6 are the sun-shadow cascades.
const uint SHADOW_BUCKET = 3u;
const uint CASCADES = 4u;
const float SHADOW_RES = 2048.0;
const uint FAR_VIEW = 4u;
const float FAR_RES = 4096.0;

// The shadow view a bucket draws this frame: its cascade, or the far view for the last bucket.
uint shadow_view(uint k) { return k == CASCADES - 1u && (F.flags.w & 16u) != 0u ? FAR_VIEW : k; }

bool shadow_visible(uint k, vec3 c, float r) {
    uint v = shadow_view(k);
    float s = r * F.shadow_info[v].x;
    // Under about six texels across: its shadow would be a smudge, not worth a draw.
    float res = v == FAR_VIEW ? float(F.shadow_ctrl.w) : F.shadow_cfg.w;
    if (s * res < 6.0) return false;
    vec4 p = F.shadow_vp[v] * vec4(c, 1.0);
    return all(lessThanEqual(abs(p.xy), vec2(1.0 + s)));
}

// Buckets 7.. are the mirror views: opaque, cut-out and blended for each.
const uint MIRROR_BUCKET = 7u;
const uint MIRROR_PASSES = 3u;
uint mirror_of(uint bucket) { return (bucket - MIRROR_BUCKET) / MIRROR_PASSES; }
// Push values 19.. draw a face of the vehicle cube (src/cube.rs): 19 + 3 x face + pass. They have no
// commands of their own: every face drawn in a frame reads the buckets of the one mirror view slot
// that culled for the cube (F.cube_info.x), with the face's own view.
const uint CUBE_BUCKET = MIRROR_BUCKET + 5u * MIRROR_PASSES;
bool is_cube_view() { return pc.bucket >= CUBE_BUCKET; }

// Cloud shadow factor on the sun term (spec render-frame.md FPg): per layer 1 + W (c - 1), c the picture's red at world(x, z) / area + scroll
// (F.cloud_uv holds 1 / area and the camera's wrapped coordinate; `rel` is the position relative to the main camera). Two layers: the smaller.
// The axis order and signs are INFERRED (src/cloud_shadow.rs UV_AXES_INFERRED): u from world x, v from world z, unless OTS_CLOUD_AXES says otherwise
// (F.cloud_info.z = 1 swaps them; the sign is in the sign of F.cloud_uv.xy).
float cloud_shadow_factor(vec3 rel) {
    float f = 1.0;
    for (uint i = 0u; i < 2u; i++) {
        uint slot = F.cloud_info[i];
        if (slot == 0xFFFFFFFFu) continue;
        vec2 uv = (F.cloud_info.z == 1u ? rel.zx : rel.xz) * F.cloud_uv[i].xy + F.cloud_uv[i].zw;
        float c = textureLod(sampler2D(textures[nonuniformEXT(slot)], samp), uv, 0.0).r;
        f = min(f, clamp(1.0 + F.cloud_w[i] * (c - 1.0), 0.0, 1.0));
    }
    return f;
}
uint cube_face_of(uint bucket) { return (bucket - CUBE_BUCKET) / MIRROR_PASSES; }

// First command of a bucket. The mirror buckets are short (F.mirror_n.z commands each).
uint cmd_base(uint bucket) {
    if (bucket >= CUBE_BUCKET) bucket = MIRROR_BUCKET + F.cube_info.x * MIRROR_PASSES + (bucket - CUBE_BUCKET) % MIRROR_PASSES;
    return bucket < MIRROR_BUCKET ? bucket * floatBitsToUint(F.params.w) : MIRROR_BUCKET * floatBitsToUint(F.params.w) + (bucket - MIRROR_BUCKET) * F.mirror_n.z;
}

// Unit look direction and the two side axes of cube face f (+X, -X, +Y, -Y, +Z, -Z).
vec3 cube_axis(uint f) {
    vec3 a = vec3(0.0);
    a[f >> 1u] = (f & 1u) == 0u ? 1.0 : -1.0;
    return a;
}

// A sphere at `p` (relative to the cube's centre), radius r, inside the 90 degree view of face f
// out to the far plane. Each side plane of such a view has the normal (axis -+ side axis) / sqrt 2.
bool cube_face_visible(uint f, vec3 p, float r) {
    uint k = f >> 1u;
    float along = (f & 1u) == 0u ? p[k] : -p[k];
    float s = r * 1.41422;
    return along + s >= abs(p[(k + 1u) % 3u]) && along + s >= abs(p[(k + 2u) % 3u]) && along - r <= F.cube_eye.w;
}

bool mirror_visible(uint v, vec3 c, float r) {
    for (uint p = 0u; p < 5u; ++p) {
        vec4 pl = F.mirror_planes[v * 5u + p];
        if (dot(pl.xyz, c) + pl.w < -r) return false;
    }
    return true;
}

// The eye of the view being drawn, relative to the main camera.
vec3 view_eye() { return pc.bucket < MIRROR_BUCKET ? vec3(0.0) : is_cube_view() ? F.cube_eye.xyz : F.mirror_eye[mirror_of(pc.bucket)].xyz; }

bool view_visible(vec3 c, float r) {
    if (is_cube_view()) return cube_face_visible(cube_face_of(pc.bucket), c - F.cube_eye.xyz, r);
    if (pc.bucket >= MIRROR_BUCKET) return mirror_visible(mirror_of(pc.bucket), c, r);
    return pc.bucket < SHADOW_BUCKET ? sphere_visible(c, r) : shadow_visible(pc.bucket - SHADOW_BUCKET, c, r);
}

vec4 view_clip(vec3 rel) {
    if (is_cube_view()) return F.cube_vp[cube_face_of(pc.bucket)] * vec4(rel, 1.0);
    if (pc.bucket >= MIRROR_BUCKET) return F.mirror_vp[mirror_of(pc.bucket)] * vec4(rel, 1.0);
    if (pc.bucket < SHADOW_BUCKET) return F.view_proj * vec4(rel, 1.0);
    return F.shadow_vp[shadow_view(pc.bucket - SHADOW_BUCKET)] * vec4(rel, 1.0);
}

// Clip position of a vertex of material `mat`. Decals lie in the plane of the surface under them,
// so their depth ties with it and the draw order picks the winner. The `decal` flavor (SCS Blender
// Tools `eut2/*` presets with a DEPTH type; docs/road-paint.md) is drawn "after opaque geometry in
// the same spot": here the vertex is moved toward the eye by DECAL_PULL of its distance, which
// moves it in depth only (the screen position stays). Camera views only. The same shift in the
// depth pre-pass and the colour pass, so the equal test of the cut-out pass still holds.
const float DECAL_PULL = 6.0e-4;
vec4 view_clip_mat(vec3 rel, uint mat) {
    if ((mats[mat & 0x7FFFFFFFu].m.y & MAT_DECAL) != 0u && pc.bucket < SHADOW_BUCKET) rel *= 1.0 - DECAL_PULL;
    return view_clip(rel);
}

// What a piece of mirror glass shows: the picture of the nearest mirror view of its kind
// (0 far side, 1 driver's side), looked up through the mesh UV. `rel` is relative to the main
// camera. Dark glass when there is no such view, and inside a mirror's own picture.
vec3 mirror_color(uint kind, vec2 uv, vec3 rel) {
    int best = -1;
    float nearest = 1e30;
    if (pc.bucket < MIRROR_BUCKET) {
        for (uint v = 0u; v < F.mirror_n.x; ++v) {
            vec3 to = F.mirror_face[v].xyz - rel;
            float d2 = dot(to, to);
            if (uint(F.mirror_face[v].w) == kind && d2 < nearest) {
                nearest = d2;
                best = int(v);
            }
        }
    }
    if (best < 0) return vec3(0.02);
    vec2 at = clamp(uv * F.mirror_uv[best].xy + F.mirror_uv[best].zw, F.mirror_rect[best].xy, F.mirror_rect[best].zw);
    return textureLod(sampler2D(textures[nonuniformEXT(F.mirror_n.y)], samp), at, 0.0).rgb;
}

// Distance fog of the stock game's clear day (behaviour spec of the stock frame): none for
// the first F.fog.w metres, then the light let through halves every 1 / F.horizon.w
// metres, thinner with height above the camera. The fog colour leans from F.fog.rgb to
// F.horizon.rgb as the view turns to the sun. The sky dome shows the fog colour itself.
vec3 fog_color(vec3 dir) {
    float s = clamp(dot(dir, F.sun.xyz), 0.0, 1.0);
    return mix(F.fog.rgb, F.horizon.rgb, s * s);
}

vec3 apply_fog(vec3 col, vec3 rel) {
    float dist = length(rel);
    float thin = min(exp2(-F.zenith.y * (rel.y + F.zenith.x)), 1.0);
    float t = min(exp2(-F.horizon.w * max(dist - F.fog.w, 0.0) * thin), 1.0);
    return mix(fog_color(rel / max(dist, 1e-4)), col, t);
}

float sky_hash(vec2 p) {
    p = fract(p * vec2(0.1031, 0.1030));
    p += dot(p, p.yx + 33.33);
    return fract((p.x + p.y) * p.x);
}

float sky_noise(vec2 p) {
    vec2 i = floor(p), f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(mix(sky_hash(i), sky_hash(i + vec2(1, 0)), f.x), mix(sky_hash(i + vec2(0, 1)), sky_hash(i + vec2(1, 1)), f.x), f.y);
}

float sky_fbm(vec2 p) {
    float a = 0.5, s = 0.0;
    for (int i = 0; i < 4; ++i) {
        s += a * sky_noise(p);
        p = p * 2.03 + vec2(17.0, 5.0);
        a *= 0.5;
    }
    return s;
}

// Forward fog of the sky layers (spec render-frame.md 9.9 S3): the distance is the model radius of the skybox part taken as metres,
// `t = 2^-(density x max(r - start, 0) x h)`, `h = min(1, 2^-((r x up + offset) x gradient))`. The climate's own density (F.zenith.z,
// not the world pass's capped one), start F.fog.w, offset F.zenith.x, gradient F.zenith.y. CPU reference: `sky_fog_t` in sky.rs.
float sky_fog_t(float r, float up) {
    float h = min(exp2(-(r * up + F.zenith.x) * F.zenith.y), 1.0);
    return min(exp2(-F.zenith.z * max(r - F.fog.w, 0.0) * h), 1.0);
}
// `out = fog + t x (colour - fog)` for the skybox part of radius `r`.
vec3 sky_fogged(vec3 c, float r, float up, vec3 fog) {
    return fog + sky_fog_t(r, up) * (c - fog);
}

// Fog distance of the `bottom` part towards sine of elevation `s` (<= 0): the interpolated model-space length of its vertex rows (spec
// render-frame.md 9.11 B2; the same rows are `BOTTOM_RADIUS_ROWS` in sky.rs, pole first).
float sky_bottom_radius(float s) {
    const float S[11] = float[11](-1.0, -0.9911, -0.8044, -0.4813, -0.2928, -0.2298, -0.1793, -0.1585, -0.0933, -0.0324, -0.0005);
    const float R[11] = float[11](10.101, 10.137, 12.225, 19.251, 27.826, 31.671, 33.408, 33.7, 33.775, 33.822, 33.836);
    if (s <= S[0]) return R[0];
    for (int i = 1; i < 11; ++i) {
        if (s <= S[i]) return mix(R[i - 1], R[i], (s - S[i - 1]) / (S[i] - S[i - 1]));
    }
    return R[10];
}

// The skybox parts below the horizon (`bottom`, then `bottom_ring`, both of material eut2.sky.bottom
// with diffuse 1): colour = sky_bottom_color x diffuse x 2 x vertex colour, alpha = vertex alpha,
// blended over what is behind. Rows are the vertex rows of the stock mesh by sine of the elevation
// (`s` = dir.y); the same numbers are `BOTTOM_ALPHA_ROWS` and `RING_COLOUR_ROWS` in sky.rs.
// Fogged by the radius of the part: `bottom` by its interpolated vertex length (`sky_bottom_radius`), `bottom_ring` still by 33.8 (its rows are not read).
vec3 sky_bottom_layer(vec3 behind, float s, vec3 fog) {
    if (s >= 0.0) return behind;
    float a = s > -0.032 ? mix(0.0, 133.0 / 255.0, s / -0.032) : mix(133.0 / 255.0, 1.0, clamp((s + 0.032) / (-0.093 + 0.032), 0.0, 1.0));
    float ring = (128.0 / 255.0) * clamp((s + 0.293) / (0.293 - 0.230), 0.0, 1.0);
    vec3 base = F.sky_bot.rgb * 2.0;
    vec3 c = mix(behind, sky_fogged(base * (128.0 / 255.0), sky_bottom_radius(s), s, fog), a);
    return mix(c, sky_fogged(base * ring, 33.8, s, fog), a);
}

// The sky towards `dir`, scene-linear. When `F.sky_tex.x != 0xFFFFFFFFu`, samples the game's
// panoramic skybox texture (`skybox.pmd` `part=sky` UV) and star map (`stars.tobj` when night),
// shaded by `sky_color`, `sun_halo_color`, sun disc, and moon. Otherwise falls back to `fog_color`
// plus the procedural cloud layer. Used by sky.frag, mirrors, and vehicle reflections.
vec3 sky_radiance(vec3 dir, float disc) {
    float rain = clamp(F.weather.y, 0.0, 1.0);
    float clear_sun = 1.0 - 0.92 * rain;
    float sd = max(dot(dir, F.sun_disc.xyz), 0.0);
    if (F.sky_tex.x != 0xFFFFFFFFu) {
        const float PI = 3.14159265359;
        const float TAU = 6.28318530718;
        float u = atan(dir.z, dir.x) / TAU;
        if (u < 0.0) u += 1.0;
        float polar = acos(clamp(dir.y, -1.0, 1.0));
        // Matches asset/skybox/skybox.pmd `part=sky`: v=0 at zenith (+90 deg), v=1 at -1.65 deg.
        float v = clamp(polar / (0.5 * PI + 0.029), 0.001, 0.999);
        vec3 tex_col = textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex.x)], samp), vec2(u, v), 0.0).rgb;
        if (F.sky_tex.y != 0xFFFFFFFFu && F.sky_tex.y != F.sky_tex.x) {
            vec3 tex_b = textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex.y)], samp), vec2(u, v), 0.0).rgb;
            tex_col = mix(tex_col, tex_b, uintBitsToFloat(F.sky_tex.w));
        }
        // Spec 9.10 W1, M1: the bad file's pictures mix in by w; the layer's alpha is the nice mask pair mixed with the bad mask pair by w (red channel, same UV).
        float sky_w = uintBitsToFloat(F.sky_tex3.z);
        float p_blend = uintBitsToFloat(F.sky_tex.w);
        if (sky_w > 0.0 && F.sky_tex2.z != 0xFFFFFFFFu) {
            vec3 bad = textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex2.z)], samp), vec2(u, v), 0.0).rgb;
            if (F.sky_tex2.w != 0xFFFFFFFFu && F.sky_tex2.w != F.sky_tex2.z) {
                bad = mix(bad, textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex2.w)], samp), vec2(u, v), 0.0).rgb, p_blend);
            }
            tex_col = mix(tex_col, bad, sky_w);
        }
        float layer_alpha = 1.0;
        if (F.sky_tex2.x != 0xFFFFFFFFu) {
            layer_alpha = textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex2.x)], samp), vec2(u, v), 0.0).r;
            if (F.sky_tex2.y != 0xFFFFFFFFu && F.sky_tex2.y != F.sky_tex2.x) {
                layer_alpha = mix(layer_alpha, textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex2.y)], samp), vec2(u, v), 0.0).r, p_blend);
            }
            if (sky_w > 0.0 && F.sky_tex3.x != 0xFFFFFFFFu) {
                float bad_alpha = textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex3.x)], samp), vec2(u, v), 0.0).r;
                if (F.sky_tex3.y != 0xFFFFFFFFu && F.sky_tex3.y != F.sky_tex3.x) {
                    bad_alpha = mix(bad_alpha, textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex3.y)], samp), vec2(u, v), 0.0).r, p_blend);
                }
                layer_alpha = mix(layer_alpha, bad_alpha, sky_w);
            }
        }
        // Spec 9.9 S1-S3: the starmap dome (picture x starmap_color, opaque) under the sky layer (picture x sky_color x mask alpha), each
        // fogged by its own radius; nothing else (no night term, no boost). Alpha is the mask picture (spec 9.10 M1; 1 when the climate names none).
        vec3 fogc = fog_color(dir);
        vec3 dome = sky_fogged(tex_col * F.starmap_col.rgb, 35.7, dir.y, fogc);
        vec3 layer = sky_fogged(tex_col * F.sky_col.rgb, 34.0, dir.y, fogc);
        // Spec FOb/FOe: the layer composites premultiplied, `out = layer + (1 - alpha) x behind`. The layer colour is not scaled by the mask; the mask
        // dims only what is behind it (dome, star points, moon). By day the dome is black, so the layer shows whole and no day stub is needed.
        vec3 sky = layer + (1.0 - layer_alpha) * dome;
        // Blend smoothly to fog below the sky dome bottom (-1 deg) for reflections/seams.
        if (dir.y < 0.015) {
            sky = mix(fog_color(dir), sky, smoothstep(-0.02, 0.015, dir.y));
        }
        // Star map at night (`stars.tobj` equirectangular; subtract 0.0165 canvas floor).
        if (F.sky_tex.z != 0xFFFFFFFFu && F.sky_bot.w > 0.0 && dir.y > 0.0) {
            float vs = clamp(polar / PI, 0.001, 0.999);
            vec3 st = max(textureLod(sampler2D(textures[nonuniformEXT(F.sky_tex.z)], samp), vec2(u, vs), 0.0).rgb - vec3(0.0165), vec3(0.0));
            sky += (1.0 - layer_alpha) * st * (F.sky_bot.w * 20.0 * smoothstep(0.0, 0.12, dir.y) / max(F.sun_color.w, 0.05)) * (1.0 - rain);
        } else if (F.sun_disc.w > 0.0 && dir.y > 0.0) {
            vec3 g = dir * 190.0, cell = floor(g);
            float h = sky_hash(cell.xy + cell.z * 37.0);
            float dot_ = 1.0 - smoothstep(0.0, 0.3, length(fract(g) - 0.5));
            sky += vec3(F.sun_disc.w) * dot_ * smoothstep(0.985, 1.0, h) * (0.3 + 0.7 * sky_hash(cell.zy)) * smoothstep(0.0, 0.15, dir.y) * (1.0 - rain);
        }
        sky += F.disc_color.rgb * (pow(sd, 2000.0) * 8.0 * disc * F.sky_col.w) * clear_sun;
        sky += F.sun_halo.rgb * (pow(sd, 24.0) * 0.10) * clear_sun;
        if (F.sun.w > 0.0 && dot(F.moon_col.rgb, vec3(1.0)) > 0.0) {
            float md = max(dot(dir, F.moon_dir.xyz), 0.0);
            sky += (F.moon_col.rgb * (pow(md, 4000.0) * 12.0 * disc) + F.moon_halo.rgb * (pow(md, 64.0) * 2.0)) * (1.0 - rain) * (1.0 - layer_alpha);
        }
        if (rain > 0.001) {
            sky = mix(sky, max(sky * 0.55, F.sky_amb.rgb * 0.95), rain * smoothstep(-0.02, 0.25, dir.y));
        }
        return sky_bottom_layer(sky, dir.y, fog_color(dir));
    }

    vec3 sky = mix(fog_color(dir), max(fog_color(dir), F.sky_amb.rgb * 0.95), rain * smoothstep(-0.02, 0.25, dir.y));
    // With a clock: the game's night sky colour towards the zenith, and stars. Both stand in
    // for the game's sky and star textures (docs/day-night.md).
    sky += F.sky_top.rgb * smoothstep(0.0, 0.6, dir.y);
    if (F.sun_disc.w > 0.0 && dir.y > 0.0) {
        vec3 g = dir * 190.0, cell = floor(g);
        float h = sky_hash(cell.xy + cell.z * 37.0);
        float dot_ = 1.0 - smoothstep(0.0, 0.3, length(fract(g) - 0.5));
        sky += vec3(F.sun_disc.w) * dot_ * smoothstep(0.985, 1.0, h) * (0.3 + 0.7 * sky_hash(cell.zy)) * smoothstep(0.0, 0.15, dir.y) * (1.0 - rain);
    }
    sky += F.disc_color.rgb * (pow(sd, 2000.0) * 8.0 * disc + pow(sd, 24.0) * 0.06) * clear_sun;
    if (dir.y > 0.01) {
        // A sheet 2 km up; the world position keeps clouds fixed as the camera moves.
        vec2 at = (F.cam_hi.xz + F.cam_lo.xz + dir.xz * (2000.0 / dir.y)) * 0.00022;
        float v = sky_fbm(at);
        float cover = mix(smoothstep(0.50, 0.66, v), smoothstep(0.20, 0.62, v), rain);
        // Thick middles are brighter than thin edges; one noise lookup serves both.
        float lit = 0.7 + 0.3 * smoothstep(0.55, 0.80, v);
        vec3 cloud_clear = (F.sun_color.rgb * 0.55 + F.sky_amb.rgb * 0.7) * lit;
        vec3 cloud_rain = max(F.sky_amb.rgb * 0.90, F.fog.rgb * 1.15) * (0.78 + 0.22 * lit);
        vec3 cloud = mix(cloud_clear, cloud_rain, rain);
        sky = mix(sky, cloud, cover * smoothstep(0.01, 0.12, dir.y));
    }
    return sky;
}

// What a shiny surface sees towards `dir`: the sky above the horizon and a flat sunlit
// ground of albedo 0.12 below it, fogged towards the horizon. It stands in for the stock
// `texture_reflection` cube map, which is not read yet.
vec3 env_radiance(vec3 dir) {
    vec3 sky = sky_radiance(normalize(vec3(dir.x, max(dir.y, 0.0), dir.z)), 0.0);
    vec3 ground = vec3(0.13, 0.12, 0.11) * (F.sun_color.rgb * max(F.sun.y, 0.0) + F.sky_amb.rgb);
    ground = mix(fog_color(dir), ground, clamp(-dir.y * 8.0, 0.0, 1.0));
    return mix(sky, ground, smoothstep(-0.01, 0.01, -dir.y));
}

// What a vehicle's shiny surface sees towards `dir` (materials with ENV_VEHICLE). The stock
// game renders a cube map of the scene around the truck; this stands in for it and is ours:
// the sky, a band of far scenery over the horizon (darker than the haze, as hills, trees and
// buildings are), and the road surface below. A flat chrome face that looks at the horizon
// then shows scenery, not haze, and a rounded one shows the sky over a dark ground.
// `soft` is a blurred map (the game's `fuzzy`, `soft` and `brushed` cubes): no cloud shapes
// and a wide change from sky to ground.
vec3 env_vehicle(vec3 dir, bool soft) {
    vec3 up = normalize(vec3(dir.x, max(dir.y, 0.0), dir.z));
    vec3 light = F.sun_color.rgb * max(F.sun.y, 0.0) + F.sky_amb.rgb;
    vec3 sky;
    if (soft) {
        sky = fog_color(up) + F.sky_top.rgb * smoothstep(0.0, 0.6, up.y);
        sky = mix(sky, F.sun_color.rgb * 0.47 + F.sky_amb.rgb * 0.6, 0.25 * smoothstep(0.0, 0.3, up.y));
    } else {
        sky = sky_radiance(up, 0.0);
    }
    vec3 scenery = mix(vec3(0.045, 0.043, 0.036) * light, fog_color(up), 0.3);
    vec3 ground = vec3(0.07, 0.068, 0.064) * light;
    float w = soft ? 0.30 : 0.02;
    sky = mix(sky, scenery, 0.85 * (1.0 - smoothstep(soft ? 0.05 : 0.035, soft ? 0.35 : 0.09, dir.y)));
    return mix(sky, ground, smoothstep(-w, w, -dir.y - (soft ? 0.0 : 0.02)));
}

// Scene-linear radiance to display-linear (the target is sRGB-encoded): the stock game's
// tone curve, from our behaviour spec of its day frame. It works on the luminance of the
// exposed colour in log2 steps (toe, straight middle, shoulder reaching white at 11.52; built
// per hour from the climate file in src/tone.rs) and scales the colour by the result, so hue is kept.
// The ID view (`F.flags.y == 17`): the linear colour the sRGB target stores as exactly the bytes `b`.
vec3 id_bytes(uvec3 b) {
    vec3 s = vec3(b) / 255.0;
    return mix(s / 12.92, pow((s + 0.055) / 1.055, vec3(2.4)), step(0.04045, s));
}

vec3 tonemap(vec3 c) {
    // The vehicle cube keeps scene-linear radiance, not clipped (specs: the cube is HDR float).
    if (HDR_OUT == 1u) return max(c, vec3(0.0));
    // Low-light desaturation on the pre-exposure colour (spec render-frame.md 9.13 SS2b): luminance-gated, only under about 1e-4.
    float lum0 = dot(c, vec3(0.2126, 0.7152, 0.0722));
    float lo_t = clamp((lum0 - F.low_light[0].x) * F.low_light[0].y, 0.0, 1.0);
    c = lum0 * F.low_light[1].rgb + lo_t * (c - lum0 * F.low_light[1].rgb);
    c *= F.sun_color.w;
    float lum = dot(c, vec3(0.2126, 0.7152, 0.0722));
    if (lum <= 1e-8) return vec3(0.0);
    // The curve of this hour (src/tone.rs, spec render-frame.md 2.7): toe, middle line of slope 2^contrast through
    // the 0.18 anchor, shoulder to white at 11.52; toe and shoulder slopes equal the middle's where they join.
    float x = log2(lum), y;
    vec4 tx = F.tone[0], ty = F.tone[1], tk = F.tone[2];
    if (x < tx.y && tk.y > 0.0) y = ty.x + (ty.y - ty.x) * pow(max(x - tx.x, 0.0) / (tx.y - tx.x), tk.y);
    else if (x > tx.z && tk.z > 0.0) y = ty.w - (ty.w - ty.z) * pow(max(tx.w - x, 0.0) / (tx.w - tx.z), tk.z);
    else y = min(ty.y + tk.x * (x - tx.y), ty.w);
    // `color_saturation` of the climate file (F.sky_amb.w), round the shown luminance.
    float shown = exp2(y);
    // Hue handling (behaviour spec effects/tonemap.md 3, peak W = 1): where scaling the colour to the shown luminance
    // would push its largest channel past 1, the colour bends toward a hue-dependent near-white instead of clipping.
    float mx = max(c.r, max(c.g, c.b)), mn = min(c.r, min(c.g, c.b));
    vec3 hued = c * (shown / lum);
    float lr = lum / mx;
    if (lr < shown) {
        float s = clamp((shown - lr) / (1.0 - lr), 0.0, 1.0);
        float nf = mix(s, pow(s, 8.0), clamp(lr, 0.0, 1.0));
        float sat_ = clamp((mx - mn) / mx, 0.0, 1.0);
        float k = nf * clamp(1.0 - 0.65 * sat_ * sat_, 0.0, 1.0);
        vec3 ch = (c - mn) / mx;
        float red = clamp(ch.r - ch.g - ch.b, 0.0, 1.0), green = clamp(ch.g - ch.r - ch.b, 0.0, 1.0);
        vec3 tint = red > 0.0 ? vec3(1.0, 0.4, 0.35) : vec3(0.6, 1.0, 0.4);
        vec3 target = mix(vec3(1.0), tint, red > 0.0 ? red : green);
        hued = mix(c / mx, target, k);
    }
    return clamp(mix(vec3(shown), hued, F.sky_amb.w), 0.0, 1.0);
}

vec3 oct_decode(uint n) {
    vec2 e = unpackSnorm2x16(n);
    vec3 v = vec3(e, 1.0 - abs(e.x) - abs(e.y));
    if (v.z < 0.0) {
        vec2 s = mix(vec2(-1.0), vec2(1.0), greaterThanEqual(v.xy, vec2(0.0)));
        v.xy = (1.0 - abs(v.yx)) * s;
    }
    return normalize(v);
}

// Where element `i` of the vertex array is: its page and its first word there. The page is
// picked by index, not by a branch: at Barstow the branch cost 0.036 ms of GPU time a frame
// and the index nothing that could be measured (2026-12-06).
#define VERT_AT(i, p, o) uint p = uint(i >= VERT_PAGE); uint o = (i - p * VERT_PAGE) * 6u;

void fetch_vertex(uint i, out vec3 pos, out vec3 nrm, out vec2 uv) {
    VERT_AT(i, p, o)
    pos = vec3(vpage[nonuniformEXT(p)].v[o], vpage[nonuniformEXT(p)].v[o + 1u], vpage[nonuniformEXT(p)].v[o + 2u]);
    nrm = oct_decode(floatBitsToUint(vpage[nonuniformEXT(p)].v[o + 3u]));
    uv = vec2(vpage[nonuniformEXT(p)].v[o + 4u], vpage[nonuniformEXT(p)].v[o + 5u]);
}

// ---- models bent along a curve in the vertex stage (--gpu-bend) ----------------
// A bent draw is every copy of one straight piece (a submesh) with one
// material in one recipe mesh. Its instance marks it (c0.w not zero) and its
// sphere keeps, as whole numbers, x: where its copy list starts, y: the number
// of copies, z: the copies per mesh-shader group (w is the radius as ever).
// Each copy is one entry of a list in mverts, at b.y + uint(sphere.x):
// copy number k in bits 0..11, the curve's number within its mesh above;
// the list is sorted. Instances:
//   the draw's (a.x): hi = middle of its bounds (sector-local), 1; basis zero;
//           c0.w = how many instances before it the mesh's instance sits
//   the mesh's: hi = mesh centre (sector-local), 1; then two per curve:
//   curve 0: hi = start - mesh centre, copies along the curve;  c0 = end - start, kind;
//           c1 = start tangent, cover * copies;  c2 = end tangent, z_hi
//   curve 1: hi = div, scale, offset, -;  c0 = start offset, end offset;  c1.x, c2.x = roll at the start, the end
// The math is wts-world/src/bent.rs (BendParams::bend) in 32-bit, relative to
// the mesh centre; wts-world/src/bent_gpu.rs (bend_f32) is its Rust twin.
// Copies of a bent draw; 0 for every other draw.
uint bent_copies(DrawItem d) { return inst[d.a.x].c0.w != 0.0 ? uint(d.sphere.y) : 0u; }
uint bent_batch(DrawItem d) { return max(uint(d.sphere.z), 1u); }
// The instance of a bent draw's mesh, and entry `i` of its copy list.
uint bent_mesh(DrawItem d) { return d.a.x - uint(inst[d.a.x].c0.w); }
uint bent_entry(DrawItem d, uint i) { return mverts[d.b.y + uint(d.sphere.x) + i]; }

// Position (relative to the mesh centre) and normal of straight vertex `v`,
// normal `n`, in the copy of list entry `e` of the mesh at instance `mesh`.
void bend_vertex(uint mesh, uint e, vec3 v, vec3 n, out vec3 pos, out vec3 nrm) {
    Instance A = inst[mesh + 1u + 2u * (e >> 12u)];
    Instance B = inst[mesh + 2u + 2u * (e >> 12u)];
    float k = float(e & 0xFFFu);
    float copies = A.hi.w;
    float along = clamp((A.c2.w - v.z) / B.hi.x, 0.0, 1.0);
    // A GPU division may be an ulp short of 1; the end of a copy must be exactly the start of the next.
    if (along > 0.999999) along = 1.0;
    float t, x, y;
    vec3 nn = n;
    if (A.c0.w == 0.0) {
        t = min((k + along * A.c1.w) / copies, 1.0);
        x = v.x * B.hi.y + B.c0.x * (1.0 - t) + B.c0.z * t;
        y = v.y * B.hi.y + B.c0.y * (1.0 - t) + B.c0.w * t;
    } else {
        x = v.x + B.hi.z;
        if (A.c0.w == 2.0) {
            along = 1.0 - along;
            x = -x;
            nn.xz = -n.xz;
        }
        t = (k + along) / copies;
        y = v.y;
    }
    float t2 = t * t, t3 = t2 * t;
    vec3 p = A.hi.xyz + (3.0 * t2 - 2.0 * t3) * A.c0.xyz + (t3 - 2.0 * t2 + t) * A.c1.xyz + (t3 - t2) * A.c2.xyz;
    vec3 dv = (6.0 * t - 6.0 * t2) * A.c0.xyz + (3.0 * t2 - 4.0 * t + 1.0) * A.c1.xyz + (3.0 * t2 - 2.0 * t) * A.c2.xyz;
    float fl = length(dv.xz);
    vec2 flat2 = fl > 1e-12 ? dv.xz / fl : vec2(0.0, -1.0);
    vec3 right = vec3(-flat2.y, 0.0, flat2.x);
    float dl = length(dv);
    vec3 fwd = dl > 1e-12 ? dv / dl : vec3(0.0, 0.0, -1.0);
    vec3 up = cross(right, fwd);
    float ul = length(up);
    up = ul > 1e-12 ? up / ul : vec3(0.0, 1.0, 0.0);
    if (B.c1.x != 0.0 || B.c2.x != 0.0) {
        // Roll eased by 3t^2 - 2t^3, positive = right side up (spec road-node-roll 3.2). Roads and templates
        // keep their heights on the unrolled up; curve items use the rolled one.
        float rl = mix(B.c1.x, B.c2.x, t * t * (3.0 - 2.0 * t));
        float sr = sin(rl), cr = cos(rl);
        vec3 r2 = right * cr + up * sr;
        if (A.c0.w == 0.0) up = up * cr - right * sr;
        right = r2;
    }
    pos = p + right * x + up * y;
    nrm = right * nn.x + up * nn.y - fwd * nn.z;
}

// A sphere (relative to the mesh centre) around the copies from list entry
// `e0` to `e1` (same curve, e0 <= e1) of a straight meshlet with bounds
// `sphere`: the middle of their stretch of the curve, half the stretch at the
// curve's top speed, and the cross-section.
vec4 bent_bounds(uint mesh, uint e0, uint e1, vec4 sphere) {
    Instance A = inst[mesh + 1u + 2u * (e0 >> 12u)];
    Instance B = inst[mesh + 2u + 2u * (e0 >> 12u)];
    float copies = A.hi.w;
    float ta = float(e0 & 0xFFFu) / copies, tb = min(float((e1 & 0xFFFu) + 1u) / copies, 1.0);
    float t = 0.5 * (ta + tb);
    float t2 = t * t, t3 = t2 * t;
    vec3 p = A.hi.xyz + (3.0 * t2 - 2.0 * t3) * A.c0.xyz + (t3 - 2.0 * t2 + t) * A.c1.xyz + (t3 - t2) * A.c2.xyz;
    // The derivative is a quadratic Bezier of these three: none of it is faster.
    float top = max(length(A.c1.xyz), max(length(A.c2.xyz), length(3.0 * A.c0.xyz - A.c1.xyz - A.c2.xyz)));
    vec2 e = abs(sphere.xy) + sphere.w;
    if (A.c0.w == 0.0) {
        e = e * abs(B.hi.y) + max(abs(B.c0.xy), abs(B.c0.zw));
    } else {
        e.x += abs(B.hi.z);
    }
    return vec4(p, 0.5 * (tb - ta) * top * 1.001 + length(e) + 0.01);
}

// Colour (as stored, 0..1) and UV sets 1 and 2 of vertex `i`. `offset` is the
// draw's extras offset (DrawItem.b.w >> 3): the extras of a mesh follow its
// vertices in the same array, 6 words each. Zero means the mesh has none; the
// result is then colour 0.5 (times 2 = unchanged) and UV set 0 three times.
// Bits 29..32 of b.w pick a packed form (1: colour only, 2: colour and UV set 1, 3: all):
// the offset then counts from the draw's first vertex `base` (DrawItem.a.z) to its first
// Plant grey (vegetation-complete R30, leaves-vertex-colour.md E): a plant instance carries g in c1.w; leaf and grass vertex red
// (the term the pixel stage doubles) is multiplied by 2 g, so albedo = base x diffuse x 4 g V.r.
vec4 plant_grey(Instance I, DrawItem d, vec4 col) {
    uint k = mats[d.a.y & 0x7FFFFFFFu].k.x;
    if (I.c1.w > 0.0 && (k == FX_LEAVES || k == FX_GRASS)) col.r *= 2.0 * I.c1.w;
    return col;
}

// extra, and each vertex takes 1, 3 or 6 words. With 4 added the rows start with one word
// per vertex, the word offset of its extra, so repeated pieces share one copy.
void fetch_extra(uint i, uint base, uint bw, vec2 uv0, out vec4 col, out vec4 uv12) {
    uint offset = (bw >> 3u) & 0x3FFFFFFu;
    uint form = bw >> 29u;
    uint kind = form & 3u;
    if (offset == 0u) {
        col = vec4(0.5);
        uv12 = vec4(uv0, uv0);
        return;
    }
    uint row = i + offset;
    uint word = 0u;
    if (form != 0u) {
        uint k = (i - base) * (kind == 1u ? 1u : kind == 2u ? 3u : 6u);
        if ((form & 4u) != 0u) {
            uint at = base + offset + (i - base) / 6u;
            VERT_AT(at, q, n)
            k = floatBitsToUint(vpage[nonuniformEXT(q)].v[n + (i - base) % 6u]);
        }
        row = base + offset + k / 6u;
        word = k % 6u;
    }
    VERT_AT(row, p, o)
    o += word;
    col = unpackUnorm4x8(floatBitsToUint(vpage[nonuniformEXT(p)].v[o]));
    if (kind == 1u) {
        uv12 = vec4(uv0, uv0);
        return;
    }
    if (kind == 2u) {
        uv12 = vec4(vpage[nonuniformEXT(p)].v[o + 1u], vpage[nonuniformEXT(p)].v[o + 2u], vpage[nonuniformEXT(p)].v[o + 1u], vpage[nonuniformEXT(p)].v[o + 2u]);
        return;
    }
    uv12 = vec4(vpage[nonuniformEXT(p)].v[o + 1u], vpage[nonuniformEXT(p)].v[o + 2u], vpage[nonuniformEXT(p)].v[o + 3u], vpage[nonuniformEXT(p)].v[o + 4u]);
}
