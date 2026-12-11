#version 460
// Classic path: indexed indirect draws, vertices pulled from the storage buffer.
#include "common.glsl"

layout(location = 0) out vec3 o_rel;
layout(location = 1) out vec3 o_nrm;
layout(location = 2) out vec2 o_uv;
layout(location = 3) flat out uint o_mat;
layout(location = 4) out vec4 o_col;
layout(location = 5) out vec4 o_uv12;

void main() {
    uint at = cmd_base(pc.bucket) + uint(gl_DrawID);
    DrawItem d = draws[cmds[at * 6u + 5u]];
    Instance I = inst[d.a.x];
    vec3 pos, nrm;
    vec2 uv;
    fetch_vertex(uint(gl_VertexIndex), pos, nrm, uv);
    fetch_extra(uint(gl_VertexIndex), d.a.z, d.b.w, uv, o_col, o_uv12);
    if (bent_copies(d) != 0u) {
        // A model bent along a curve: the instance number picks the copy.
        vec3 bp, bn;
        uint mesh = bent_mesh(d);
        bend_vertex(mesh, bent_entry(d, uint(gl_InstanceIndex)), pos, nrm, bp, bn);
        o_rel = origin_rel(inst[mesh]) + bp;
        o_nrm = bn;
    } else {
        o_col = plant_grey(I, d, o_col);
        mat3 B = basis(I);
        o_rel = origin_rel(I) + B * pos;
        o_nrm = B * nrm;
    }
    o_uv = uv;
    o_mat = d.a.y | ((d.b.w & 0x1FFFFFF8u) != 0u ? HAS_EXTRAS : 0u);
    gl_Position = view_clip_mat(o_rel, d.a.y);
}
