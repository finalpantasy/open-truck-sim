//! Head-light beams of the player truck (spec render-frame.md RA5, RA5-CALLER).
//!
//! The truck's `accessory_head_lights_data` unit becomes up to four projected-texture light records per frame: the beam of
//! each lamp (record A) and its refracted twin (record B). Every number is a spec row:
//! - RA5-2 block choice: high word bit selects `hi_beam_*`, else low, else parking only (the low block with every colour row
//!   and the range x 0.1; off when the unit says `no_parking_light`). Front/roof blocks stay off (open: RUN RA5-ROOF-FLAGS).
//! - RA5-3 cone `t = tan(angle / 2)`; RA5-4 rows (in the renderer, `SpotLight::rows`); RA5-5 colour rows: diffuse, specular
//!   and ambient of the block, times s (0.1 parking only), then times k at submit.
//! - RA5-ROT each lamp's rotation = generic `left_rot`/`right_rot` + the block's `*_beam_left_rot`/`*_beam_right_rot`, no flips.
//! - RA5-REFRACT record B: colours = `*_refracted_color_fraction` x record A's rows, the `*_refracted_*` cone and mask,
//!   position (side x, offset_yz), rotation = generic rotation with `*_refracted_pitch` added to the first component.
//! - RA5-GATE: submitted when k > 0, a record was built and its pyramid meets the frustum (the renderer tests the frustum).
//! - RA5-FADE: no distance fade on the player path; k = 1.0 in the main view (RA5-PASS).
//!
//! Nothing here allocates per frame after load.

use glam::{DVec3, Quat, Vec3};
use wts_formats::defs::units;
use wts_formats::vfs::Vfs;
use wts_render::daylight::SpotLight;

/// RA5-PASS: the per-frame scalar of the main camera view's pass.
pub const K_MAIN_VIEW: f32 = 1.0;
/// open: RUN RA5-ROOF-FLAGS (the option variable's stock value and the two entity flags). While false the front, roof and
/// front-roof blocks are never chosen.
pub const FRONT_ROOF_READ: bool = false;
/// open: RUN RA5-GOBO (the submit call's last argument). While false a record never carries the interior-fragment gobo bit.
pub const GOBO_READ: bool = false;
/// open: RUN RA5-PARK-TWIN (whether the refracted twin of a parking-only word is scaled, or built at all). While false the
/// twin is dropped (range 0) in parking-only mode.
pub const PARK_TWIN_READ: bool = false;

/// The mask a block without a mask name uses (RA5-8).
pub const NORM_MASK: &str = "/material/custom/trucklight_mask_norm.tobj";
/// Light word bits (RA5-1): parking, low, high.
pub const WORD_PARKING: u8 = 1;
pub const WORD_LOW: u8 = 2;
pub const WORD_HIGH: u8 = 4;

/// One parameter block of the unit (low or hi), with its refracted twin's numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub range: f32,
    pub angle: f32,
    pub aspect: f32,
    pub bias: f32,
    pub color: [f32; 3],
    pub specular: [f32; 3],
    pub ambient: [f32; 3],
    pub left_rot: [f32; 3],
    pub right_rot: [f32; 3],
    pub mask: String,
    pub ref_fraction: f32,
    pub ref_offset_yz: [f32; 2],
    pub ref_pitch: f32,
    pub ref_range: f32,
    pub ref_angle: f32,
    pub ref_aspect: f32,
    pub ref_bias: f32,
    pub ref_mask: String,
}

/// The unit's two blocks the beam object reads and the lamp layout (RA5-2, RA5-7, RA5-9).
#[derive(Debug, Clone, PartialEq)]
pub struct HeadUnit {
    pub offset: [f32; 3],
    pub distance: f32,
    pub left_rot: [f32; 3],
    pub right_rot: [f32; 3],
    pub no_parking_light: bool,
    pub low: Block,
    pub hi: Block,
}

fn floats<const N: usize>(s: &str) -> Option<[f32; N]> {
    let inner = s.trim().trim_start_matches('(').trim_end_matches(')');
    let v: Vec<f32> = inner.split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    v.try_into().ok()
}

/// Constructor defaults of a block when the file omits a field (RA5-9).
struct Defaults {
    range: f32,
    angle: f32,
    aspect: f32,
}

fn block(get: &dyn Fn(&str) -> Option<String>, p: &str, d: Defaults) -> Option<Block> {
    let one = |k: &str, def: f32| get(&format!("{p}{k}")).and_then(|s| s.trim().parse().ok()).unwrap_or(def);
    let v3 = |k: &str| get(&format!("{p}{k}")).and_then(|s| floats::<3>(&s));
    let text = |k: &str| get(&format!("{p}{k}")).map(|s| s.trim().trim_matches('"').to_string()).filter(|s| !s.is_empty());
    // A beam without a colour has no stock default: no block, no beam.
    let color = v3("color")?;
    Some(Block {
        range: one("range", d.range),
        angle: one("angle", d.angle),
        aspect: one("aspect", d.aspect),
        bias: one("bias", 0.0),
        color,
        // Rows the file does not carry have no read default: zero (nothing added).
        specular: v3("color_specular").unwrap_or([0.0; 3]),
        ambient: v3("color_ambient").unwrap_or([0.0; 3]),
        left_rot: v3("left_rot").unwrap_or([0.0; 3]),
        right_rot: v3("right_rot").unwrap_or([0.0; 3]),
        mask: text("mask").unwrap_or_else(|| NORM_MASK.to_string()),
        ref_fraction: one("refracted_color_fraction", 0.0478),
        ref_offset_yz: get(&format!("{p}refracted_offset_yz")).and_then(|s| floats::<2>(&s)).unwrap_or([0.0, -0.9]),
        ref_pitch: one("refracted_pitch", -60.0),
        ref_range: one("refracted_range", 4.2),
        ref_angle: one("refracted_angle", 140.0),
        ref_aspect: one("refracted_aspect", 1.0),
        ref_bias: one("refracted_bias", 0.0),
        ref_mask: text("refracted_mask").unwrap_or_else(|| NORM_MASK.to_string()),
    })
}

impl HeadUnit {
    /// Reads the unit from a key lookup (the unit's own `key: value` strings).
    pub fn parse(get: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        let v3 = |k: &str, def: [f32; 3]| get(k).and_then(|s| floats::<3>(&s)).unwrap_or(def);
        Some(HeadUnit {
            offset: v3("reflectors_offset", [0.0, 1.0, -2.0]),
            distance: get("reflectors_distance").and_then(|s| s.trim().parse().ok()).unwrap_or(0.9),
            left_rot: v3("left_rot", [0.0; 3]),
            right_rot: v3("right_rot", [0.0; 3]),
            no_parking_light: get("no_parking_light").is_some_and(|s| s.trim() == "true"),
            low: block(get, "low_beam_", Defaults { range: 80.0, angle: 40.0, aspect: 1.0 })?,
            hi: block(get, "hi_beam_", Defaults { range: 200.0, angle: 50.0, aspect: 1.0 })?,
        })
    }

    /// Reads one truck's head-light unit (`standard.sii` first, otherwise the first by name).
    pub fn load(vfs: &Vfs, truck: &str) -> Option<Self> {
        let dir = format!("def/vehicle/truck/{truck}/head_light");
        let (mut files, _) = vfs.list(&dir);
        files.sort_by_key(|f| (f != "standard.sii", f.clone()));
        let u = files.iter().flat_map(|f| units(vfs, &format!("{dir}/{f}"))).find(|u| u.kind == "accessory_head_lights_data")?;
        Self::parse(&|k| u.get(k).map(|s| s.to_string()))
    }
}

/// The light word (RA5-1) from the switch states: parking only, low beam, high beam on top of low.
pub fn word(lights_on: bool, parking_only: bool, high: bool) -> u8 {
    match (lights_on, parking_only) {
        (false, _) => 0,
        (true, true) => WORD_PARKING,
        (true, false) => WORD_LOW | if high { WORD_HIGH } else { 0 },
    }
}

/// RA5-2: the block the word selects and the factor s on its colour rows and range; `None` builds nothing.
/// Front and roof blocks are never chosen while [`FRONT_ROOF_READ`] is false.
pub fn choose(unit: &HeadUnit, word: u8) -> Option<(&Block, f32)> {
    if word & WORD_HIGH != 0 {
        Some((&unit.hi, 1.0))
    } else if word & WORD_LOW != 0 {
        Some((&unit.low, 1.0))
    } else if word & WORD_PARKING != 0 && !unit.no_parking_light {
        Some((&unit.low, 0.1))
    } else {
        None
    }
}

/// The engine's Euler triple (degrees) to a rotation: first input about X (pitch), second about Y (yaw), third about Z
/// (roll), composed roll * yaw * pitch (the oracle rows fix the order; spec RA5-ROT; oracle rows `headlight-rot`, pinned by a test below).
pub fn euler(deg: [f32; 3]) -> Quat {
    Quat::from_euler(glam::EulerRot::ZYX, deg[2].to_radians(), deg[1].to_radians(), deg[0].to_radians())
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// Record A and record B of one lamp side, in the truck frame (`side` -1 left, +1 right).
fn lamp(unit: &HeadUnit, b: &Block, s: f32, side: f32) -> [SpotLight; 2] {
    let generic = if side < 0.0 { unit.left_rot } else { unit.right_rot };
    let beam = if side < 0.0 { b.left_rot } else { b.right_rot };
    let half = unit.distance * 0.5 * side;
    let off = Vec3::from(unit.offset);
    let scale = |c: [f32; 3]| c.map(|x| x * s);
    let a = SpotLight {
        position: [0.0; 3],
        local: off + Vec3::new(half, 0.0, 0.0),
        turn: euler(add(generic, beam)),
        range: b.range * s,
        tan_h: (b.angle.to_radians() * 0.5).tan(),
        aspect: b.aspect,
        bias: b.bias,
        mirror: false,
        diffuse: scale(b.color),
        specular: scale(b.specular),
        ambient: scale(b.ambient),
        mask: 0,
        ..SpotLight::default()
    };
    // Record B: pitch added to the generic rotation's first component; colours the fraction of record A's rows.
    let pitched = [generic[0] + b.ref_pitch, generic[1], generic[2]];
    let f = b.ref_fraction;
    let t = SpotLight {
        local: off + Vec3::new(half, b.ref_offset_yz[0], b.ref_offset_yz[1]),
        turn: euler(pitched),
        range: b.ref_range,
        tan_h: (b.ref_angle.to_radians() * 0.5).tan(),
        aspect: b.ref_aspect,
        bias: b.ref_bias,
        diffuse: a.diffuse.map(|x| x * f),
        specular: a.specular.map(|x| x * f),
        ambient: a.ambient.map(|x| x * f),
        mask: 1,
        ..a
    };
    [a, t]
}

/// The mask each record uses: 0 = the block's beam mask, 1 = its refracted mask (resolved to texture slots by the caller).
pub fn mask_path(b: &Block, refracted: bool) -> &str {
    if refracted { &b.ref_mask } else { &b.mask }
}

/// Builds the four records (left A, left B, right A, right B) in the truck frame for a word; each colour row times `k`
/// (RA5-GATE: `k` <= 0 or no block builds nothing). `mask` in each record is 0 or 1 (see [`mask_path`]).
pub fn build(unit: &HeadUnit, word: u8, k: f32) -> Option<[SpotLight; 4]> {
    if k <= 0.0 {
        return None;
    }
    let (b, s) = choose(unit, word)?;
    let [la, mut lb] = lamp(unit, b, s, -1.0);
    let [ra, mut rb] = lamp(unit, b, s, 1.0);
    if s != 1.0 && !PARK_TWIN_READ {
        (lb.range, rb.range) = (0.0, 0.0);
    }
    let mut r = [la, lb, ra, rb];
    for l in &mut r {
        l.diffuse = l.diffuse.map(|x| x * k);
        l.specular = l.specular.map(|x| x * k);
        l.ambient = l.ambient.map(|x| x * k);
    }
    Some(r)
}

/// Puts a truck-frame record into the world: position from the truck's, rotation composed with the truck's.
pub fn place(local: &SpotLight, pos: DVec3, rot: Quat) -> SpotLight {
    let q = rot * local.turn;
    SpotLight { position: (pos + (rot * local.local).as_dvec3()).to_array(), forward: q * Vec3::NEG_Z, right: q * Vec3::X, up: q * Vec3::Y, ..*local }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_text(pairs: &[(&str, &str)]) -> HeadUnit {
        let get = |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        HeadUnit::parse(&get).expect("unit")
    }

    /// The stock W900 halogen unit (values copied from the player's file for the test; no game data is shipped).
    fn w900() -> HeadUnit {
        unit_text(&[
            ("reflectors_offset", "(0.000000, 1.0779, -4.7425)"),
            ("reflectors_distance", "1.86"),
            ("low_beam_left_rot", "(-3.5, 5.0, 0.0)"),
            ("low_beam_right_rot", "(-2.5, -2.0, 1.8)"),
            ("low_beam_color", "(6.000010, 5.416876, 3.229419)"),
            ("low_beam_color_specular", "(3.000001, 2.708435, 1.614708)"),
            ("low_beam_color_ambient", "(0.000450, 0.000406, 0.000242)"),
            ("low_beam_range", "80"),
            ("low_beam_angle", "65"),
            ("low_beam_aspect", "2"),
            ("low_beam_refracted_color_fraction", "0.01"),
            ("low_beam_refracted_offset_yz", "(0.0, -0.1)"),
            ("low_beam_refracted_pitch", "-26.3"),
            ("low_beam_refracted_range", "5"),
            ("low_beam_refracted_angle", "145"),
            ("low_beam_refracted_aspect", "4"),
            ("hi_beam_left_rot", "(-3.5, 5.0, 0.0)"),
            ("hi_beam_right_rot", "(-2.5, -2.0, 1.8)"),
            ("hi_beam_color", "(12.000005, 10.833737, 6.458830)"),
            ("hi_beam_color_specular", "(6.000002, 5.416868, 3.229415)"),
            ("hi_beam_color_ambient", "(0.000450, 0.000406, 0.000242)"),
            ("hi_beam_range", "180"),
            ("hi_beam_angle", "65"),
            ("hi_beam_aspect", "2"),
            ("hi_beam_refracted_color_fraction", "0.005"),
        ])
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 2e-6 + 1e-6 * b.abs()
    }

    /// RA5-1/2: the word picks the block; high replaces low; parking uses low at 0.1; no_parking_light turns parking off.
    #[test]
    fn the_word_picks_the_block() {
        let u = w900();
        assert_eq!(word(false, false, true), 0);
        assert_eq!(word(true, true, true), WORD_PARKING);
        assert_eq!(word(true, false, false), WORD_LOW);
        assert_eq!(word(true, false, true), WORD_LOW | WORD_HIGH);
        assert!(choose(&u, 0).is_none());
        assert_eq!(choose(&u, WORD_LOW).map(|(b, s)| (b.range, s)), Some((80.0, 1.0)));
        assert_eq!(choose(&u, WORD_LOW | WORD_HIGH).map(|(b, s)| (b.range, s)), Some((180.0, 1.0)));
        assert_eq!(choose(&u, WORD_PARKING).map(|(b, s)| (b.range, s)), Some((80.0, 0.1)));
        let mut np = u.clone();
        np.no_parking_light = true;
        assert!(choose(&np, WORD_PARKING).is_none());
        assert!(build(&np, WORD_PARKING, 1.0).is_none());
        // gate: k = 0 builds nothing
        assert!(build(&u, WORD_LOW, 0.0).is_none());
    }

    /// RA5-3, RA5-5, RA5-9: the low record from the file's numbers (W900 low: t 0.6370703, aspect 2, colour direct, rows as data).
    #[test]
    fn the_record_is_built_from_the_data() {
        let r = build(&w900(), WORD_LOW, K_MAIN_VIEW).unwrap();
        let a = &r[0];
        assert!(near(a.tan_h, 0.6370703));
        assert_eq!((a.range, a.aspect, a.bias), (80.0, 2.0, 0.0));
        assert_eq!(a.diffuse, [6.000010, 5.416876, 3.229419]);
        assert_eq!(a.specular, [3.000001, 2.708435, 1.614708]);
        assert_eq!(a.ambient, [0.000450, 0.000406, 0.000242]);
        // lamp at the offset, half the distance to each side
        assert!(near(r[0].local.x, -0.93) && near(r[2].local.x, 0.93));
        assert!(near(r[0].local.y, 1.0779) && near(r[0].local.z, -4.7425));
        // k scales every row
        let r2 = build(&w900(), WORD_LOW, 3.3).unwrap();
        assert!(near(r2[0].diffuse[0], 3.3 * 6.000010) && near(r2[0].specular[1], 3.3 * 2.708435) && near(r2[0].ambient[2], 3.3 * 0.000242));
        // bounding radius of the pyramid (RA5-3): 56.981 m
        let (hw, hh) = (a.tan_h * a.range, a.tan_h * a.range / a.aspect);
        assert!(((hw * hw + hh * hh).sqrt() - 56.981).abs() < 0.01);
    }

    /// RA5-PARK: colours and range times 0.1, the cone is the low block's.
    #[test]
    fn parking_is_a_tenth_of_low() {
        let low = build(&w900(), WORD_LOW, 1.0).unwrap();
        let park = build(&w900(), WORD_PARKING, 1.0).unwrap();
        assert!(near(park[0].range, 8.0));
        for i in 0..3 {
            assert!(near(park[0].diffuse[i], low[0].diffuse[i] * 0.1) && near(park[0].specular[i], low[0].specular[i] * 0.1) && near(park[0].ambient[i], low[0].ambient[i] * 0.1));
        }
        assert_eq!((park[0].tan_h, park[0].aspect), (low[0].tan_h, low[0].aspect));
        // the refracted twin is dropped in parking-only mode (open: RUN RA5-PARK-TWIN)
        assert_eq!((park[1].range, park[3].range), (0.0, 0.0));
        assert!(low[1].range > 0.0 && low[3].range > 0.0);
    }

    /// RA5-REFRACT: colours = fraction x A, own cone, position (side x, offset_yz), pitch added to the first rotation component.
    #[test]
    fn the_refracted_twin() {
        let r = build(&w900(), WORD_LOW, 1.0).unwrap();
        let (a, b) = (&r[0], &r[1]);
        for i in 0..3 {
            assert!(near(b.diffuse[i], a.diffuse[i] * 0.01) && near(b.specular[i], a.specular[i] * 0.01) && near(b.ambient[i], a.ambient[i] * 0.01));
        }
        assert_eq!((b.range, b.aspect, b.bias), (5.0, 4.0, 0.0));
        assert!(near(b.tan_h, (145.0f32.to_radians() * 0.5).tan()));
        assert!(near(b.local.x, -0.93) && near(b.local.y, 1.0779 - 0.0) && near(b.local.z, -4.7425 - 0.1));
        // pitch -26.3 degrees: quaternion w = cos(13.15 deg) = 0.9738 (measured stock VNL w 0.9738)
        assert!((b.turn.w - 0.9738).abs() < 1e-4);
        assert_eq!((a.mask, b.mask), (0, 1));
    }

    /// RA5-ROT: block rotation added to the generic one component by component, no flips on the right side.
    #[test]
    fn rotation_is_generic_plus_block() {
        let mut u = w900();
        u.left_rot = [1.0, 2.0, 3.0];
        u.right_rot = [0.5, 0.0, 0.0];
        let r = build(&u, WORD_LOW, 1.0).unwrap();
        assert!(r[0].turn.abs_diff_eq(euler([-2.5, 7.0, 3.0]), 1e-6));
        assert!(r[2].turn.abs_diff_eq(euler([-2.0, -2.0, 1.8]), 1e-6));
    }

    /// RA5-ROT oracle rows `headlight-rot.tsv` (a, b, c, then the stock function's four floats: w, then the 2nd, 1st and 3rd vector
    /// components in our x, y, z naming: q1 = yaw part = y, q2 = pitch part = x, q3 = z).
    #[test]
    fn rotation_matches_the_oracle_rows() {
        let rows: [([f32; 3], [f32; 4]); 6] = [
            ([-3.5, 5.0, 0.0], [0.99858207, 0.04359904, -0.030509446, 0.0013320713]),
            ([-2.5, -2.0, 1.8], [0.9994924, -0.0177887, -0.021534804, 0.015320511]),
            ([10.0, 0.0, 0.0], [0.9961947, 0.0, 0.08715574, 0.0]),
            ([0.0, 10.0, 0.0], [0.9961947, 0.08715574, 0.0, 0.0]),
            ([0.0, 0.0, 10.0], [0.9961947, 0.0, 0.0, 0.08715574]),
            ([20.0, 30.0, 40.0], [0.9092553, 0.2968829, 0.070439346, 0.28311402]),
        ];
        for (inp, o) in rows {
            let q = euler(inp);
            let (w, y, x, z) = (o[0], o[1], o[2], o[3]);
            let want = Quat::from_xyzw(x, y, z, w);
            assert!(q.abs_diff_eq(want, 2e-6) || q.abs_diff_eq(-want, 2e-6), "{inp:?}: {q:?} vs {want:?}");
        }
    }

    /// Reads the player's own W900 unit when the game is installed and checks the record against the file.
    #[test]
    fn the_install_unit_builds_a_record() {
        let game = std::env::var("OTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = Vfs::open(std::path::Path::new(&game)) else { return };
        let Some(u) = HeadUnit::load(&vfs, "kenworth.w900") else { return };
        let r = build(&u, WORD_LOW, 1.0).unwrap();
        assert!(r[0].range > 0.0 && r[0].diffuse[0] > 0.0 && r[1].range > 0.0);
        assert!(u.low.mask.ends_with(".tobj"));
    }
}
