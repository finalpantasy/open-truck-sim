// Vegetation family of draw.frag: the distance fade of plants and the lighting of leaf cards.
// Included by draw.frag only.

// Metres a sun-grazing leaf card's shadow lookup is lifted towards the sun (a look choice,
// not measured from the stock frame).
const float LEAF_LIFT = 4.0;

// Leaves fade per vertex (specs/vegetation-complete.md R59, R61 [code, shader]): only vertices with a fade
// flag fade. fade_out vertices are collapsed beyond 308 m, fade_in vertices nearer than 232 m; the dither
// factor is sat(d/60 - 4) against a per-pixel hash. Unflagged vertices never fade. The flags come from the
// vertex colour (R59 packed mode: g and b >= 0.5, band = floor((255g - 128)/42), 1 = fade_in, 2 = fade_out;
// plain mode: fade_in = g >= 0.5, fade_out = b >= 0.5). Other plants keep the fifth of their view range.
// Sides (RQ-1211-VEGFADE-IN, [code]): fade_in draws where hash < factor, fade_out where hash > factor (one shared hash);
// the collapse is at the vertex stage, inclusive bounds.
void veg_fade(uint kind, bool extras) {
    float d = length(i_rel);
    // Interleaved gradient noise (Jorge Jimenez, 2014).
    float h = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
    if (kind == FX_LEAVES) {
        if (!extras) return;
        bool fade_in, fade_out;
        if (i_col.g >= 0.5 && i_col.b >= 0.5) {
            float band = floor((255.0 * i_col.g - 128.0) / 42.0);
            fade_in = band == 1.0;
            fade_out = band == 2.0;
        } else {
            fade_in = i_col.g >= 0.5;
            fade_out = i_col.b >= 0.5;
        }
        float f = clamp(d / 60.0 - 4.0, 0.0, 1.0);
        if (fade_out && (d >= 308.0 || f >= h)) discard;
        if (fade_in && (d <= 232.0 || f <= h)) discard;
        return;
    }
    float fade = clamp(5.0 - 5.0 * d / F.view.y, 0.0, 1.0);
    if (fade <= h) discard;
}

void leaves_shading(Material M, vec3 L, float dist, inout vec3 n, inout vec3 spec_c, inout float add_amb, inout float graze) {
    // Leaves (behaviour spec of the stock frame): mask green weights the highlight,
    // mask red adds ambient, and near leaves are lit as if they faced up or the sun.
    vec4 mask = tex_or_white(M.m.z, i_uv);
    if (M.m.z == 0xFFFFFFFFu) mask = vec4(0.0, 1.0, 0.0, 1.0);
    spec_c = M.spec.rgb * mask.g;
    // effects/leaves.md 5: add ambient = mask.r != 0 ? 2 mask.r : the material additional_ambient (kept in add_amb).
    if (mask.r != 0.0) add_amb = 2.0 * mask.r;
    // A leaf card that lies almost along the sun's rays cannot be resolved by the shadow
    // map: every point on a line along the rays reads the same texel, so the leaves just
    // above it draw long streaks down the card. Such a card takes its shadow from a point
    // lifted towards the sun past its own twig instead (LEAF_LIFT).
    // The card's own plane comes from screen derivatives: tree vertex normals are
    // rounded over the crown and say nothing about how the card lies.
    graze = smoothstep(0.25, 0.7, abs(dot(normalize(cross(dFdx(i_rel), dFdy(i_rel))), L)));
    float k = pow(0.5 + 0.5 * dot(n, L), 4.0);
    vec3 Fv = normalize(mix(vec3(0.0, 1.0, 0.0), L, k));
    float w = mask.r != 0.0 ? 1.0 - 0.75 * (1.0 - clamp((dist - 50.0) / 400.0, 0.0, 1.0)) : 1.0;
    n = normalize(Fv + w * (n - Fv));
}
