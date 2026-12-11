//! Load-time conversions of `.mat` attributes (specs/effects/material-constants.md sections 2 to 4): the stock
//! parser clamps or converts each input as it stores it. Applied by `Material::parse` to the named attributes;
//! `aux` rows stay raw (section 6: the conversion round-trips there).
//! Source (public): the SCS modding wiki page "Material" for the attribute names; the clamp and conversion
//! rules are stock behavior from specs/effects/material-constants.md, not from a public parser.

/// Descriptor start values for attributes a `.mat` omits (material-constants.md section 3, [code]).
/// PENDING game check (fix-batch-1210 "Materials"): the effect-file defaults (`common-inputs.md` 7: specular
/// (1, 1, 1), shininess 4) differ from these descriptor values; which one a stock draw ends up with is not settled.
/// The renderer keeps its own default (wts-render/src/scene.rs, the render owner's); nothing here feeds it yet.
pub const DESCRIPTOR_DEFAULT_SPECULAR: [f32; 3] = [0.0; 3];
/// See [`DESCRIPTOR_DEFAULT_SPECULAR`]: pending game check.
pub const DESCRIPTOR_DEFAULT_SHININESS: f32 = 100.0;

pub const SHININESS_RANGE: (f32, f32) = (1.0, 8192.0);
pub const COLOR_COMPONENT_MAX: f32 = 5.0;
/// `lod_switch_distance` is stored times this (section 2).
pub const LOD_SWITCH_SCALE: f32 = 0.04;
/// `heightmap_height_range` components are stored times this (section 3).
pub const HEIGHT_RANGE_SCALE: f32 = 0.01;
pub const FEATHER_MIN: f32 = 0.01;

/// Apply the setter conversion for the attribute named `key` to its values in place. Unknown keys are untouched.
pub fn convert_attribute(key: &str, vals: &mut [f32]) {
    match key {
        "shininess" | "shininess_secondary" => vals.iter_mut().for_each(|v| *v = v.clamp(SHININESS_RANGE.0, SHININESS_RANGE.1)),
        "reflection" | "reflection_secondary" | "glass_tint_opacity" => vals.iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0)),
        "diffuse" | "diffuse_secondary" | "specular" | "specular_secondary" | "env_factor" => {
            vals.iter_mut().for_each(|v| *v = v.clamp(0.0, COLOR_COMPONENT_MAX))
        }
        "queue_bias" => vals.iter_mut().for_each(|v| *v = ((*v as i64) & 0xFF) as f32),
        "lod_switch_distance" => vals.iter_mut().for_each(|v| *v *= LOD_SWITCH_SCALE),
        "heightmap_feather_size" | "heightmap_feather_size_secondary" => vals.iter_mut().for_each(|v| *v = v.max(FEATHER_MIN)),
        "heightmap_height_range" | "heightmap_height_range_secondary" => vals.iter_mut().for_each(|v| *v *= HEIGHT_RANGE_SCALE),
        "heightmap_transition_shape_type" | "heightmap_transition_shape_type_secondary" => {
            vals.iter_mut().for_each(|v| if !(0.0..=3.0).contains(v) { *v = 0.0 })
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(key: &str, v: &[f32]) -> Vec<f32> {
        let mut x = v.to_vec();
        convert_attribute(key, &mut x);
        x
    }

    #[test]
    fn s2_shininess_clamp() {
        assert_eq!(conv("shininess", &[-1.0, 0.5, 100.0, 9000.0]), [1.0, 1.0, 100.0, 8192.0]);
    }
    #[test]
    fn s2_reflection_and_glass_opacity_clamp() {
        for k in ["reflection", "reflection_secondary", "glass_tint_opacity"] {
            assert_eq!(conv(k, &[-1.0, 0.5, 6.0]), [0.0, 0.5, 1.0]);
        }
    }
    #[test]
    fn s3_color_components_clamp_0_5() {
        assert_eq!(conv("diffuse", &[-2.0, 0.25, 7.0]), [0.0, 0.25, 5.0]);
        assert_eq!(conv("specular", &[7.0, 5.0, -0.1]), [5.0, 5.0, 0.0]);
    }
    #[test]
    fn s4_queue_bias_low_byte() {
        assert_eq!(conv("queue_bias", &[3.0, 256.0 + 7.0, 255.0]), [3.0, 7.0, 255.0]);
    }
    #[test]
    fn s2_lod_switch_distance_x004() {
        assert_eq!(conv("lod_switch_distance", &[100.0]), [4.0]);
    }
    #[test]
    fn s2_s3_s4_heightmap_conversions() {
        assert_eq!(conv("heightmap_feather_size", &[0.0, 0.5]), [0.01, 0.5]);
        assert_eq!(conv("heightmap_height_range", &[100.0, 200.0]), [1.0, 2.0]);
        assert_eq!(conv("heightmap_transition_shape_type", &[2.0, 4.0]), [2.0, 0.0]);
        // NG-13, material-constants.md section 4 [measured] RUN ng-matp-neg: negatives store 0.
        assert_eq!(conv("heightmap_transition_shape_type_secondary", &[-1.0, -2.0, 3.0]), [0.0, 0.0, 3.0]);
    }
    #[test]
    fn unlisted_inputs_stay_raw() {
        assert_eq!(conv("additional_ambient", &[-3.0]), [-3.0]);
        assert_eq!(conv("fresnel", &[9.0, -1.0]), [9.0, -1.0]);
    }
    #[test]
    fn s3_descriptor_defaults_named() {
        assert_eq!(DESCRIPTOR_DEFAULT_SHININESS, 100.0);
        assert_eq!(DESCRIPTOR_DEFAULT_SPECULAR, [0.0; 3]);
    }

    fn rows(text: &str) -> Vec<Vec<&str>> {
        text.lines().skip(1).filter(|l| !l.contains("ERR")).map(|l| l.split('\t').collect()).collect()
    }
    fn num(s: &str) -> f32 {
        s.parse().unwrap()
    }

    /// matp-float: every input id x 10 values. Each id's stored column must follow one of the spec's conversions;
    /// the number of ids per conversion matches section 2 (2 shininess, 3 unit clamps, 2 feather, 1 lod x0.04,
    /// 1 store-nothing (geometry_expansion; the other tabled ids are ERR rows)).
    #[test]
    fn s2_oracle_matp_float_every_row() {
        let text = include_str!("../tests/data/matp-float.tsv");
        let all = rows(text);
        let mut ids: Vec<u32> = all.iter().filter(|r| r[1] != "ERR").map(|r| r[0].parse().unwrap()).collect();
        ids.dedup();
        let mut counts = [0usize; 6]; // raw, shininess, unit, feather, lod, none
        for id in ids {
            let mine: Vec<&Vec<&str>> = all.iter().filter(|r| r[0].parse::<u32>().unwrap() == id).collect();
            let fits = |f: &dyn Fn(f32) -> Option<f32>| {
                mine.iter().all(|r| {
                    let v = num(r[1]);
                    let stored: Vec<f32> = r[4..].iter().map(|s| num(s)).filter(|x| *x != 0.0).collect();
                    match f(v) {
                        None => stored.is_empty(),
                        Some(e) => match stored.as_slice() {
                            [] => e == 0.0,
                            [x] => (x - e).abs() <= 1e-6 * e.abs().max(1.0),
                            _ => false,
                        },
                    }
                })
            };
            let classes: [(&dyn Fn(f32) -> Option<f32>, usize); 5] = [
                (&|v| Some(v), 0),
                (&|v| { let mut x = [v]; convert_attribute("shininess", &mut x); Some(x[0]) }, 1),
                (&|v| { let mut x = [v]; convert_attribute("reflection", &mut x); Some(x[0]) }, 2),
                (&|v| { let mut x = [v]; convert_attribute("heightmap_feather_size", &mut x); Some(x[0]) }, 3),
                (&|v| { let mut x = [v]; convert_attribute("lod_switch_distance", &mut x); Some(x[0]) }, 4),
            ];
            let mut hit = None;
            for (f, c) in classes.iter() {
                if fits(*f) {
                    hit = Some(*c);
                    break;
                }
            }
            if hit.is_none() && fits(&|_| None) {
                hit = Some(5);
            }
            counts[hit.unwrap_or_else(|| panic!("matp-float id {id} fits no spec conversion"))] += 1;
        }
        assert_eq!(&counts[1..], &[2, 3, 2, 1, 1], "ids per conversion {counts:?}");
    }

    /// matp-float3: ids whose three stored values equal the input clamped to [0, 5] are the colour inputs; every id
    /// must be raw or clamped, never anything else.
    #[test]
    fn s3_oracle_matp_float3_every_row() {
        let text = include_str!("../tests/data/matp-float3.tsv");
        let all = rows(text);
        let mut ids: Vec<u32> = all.iter().filter(|r| r[1] != "ERR").map(|r| r[0].parse().unwrap()).collect();
        ids.dedup();
        let mut clamped_ids = 0;
        for id in ids {
            let mine: Vec<_> = all.iter().filter(|r| r[0].parse::<u32>().unwrap() == id).collect();
            let fit = |clamp: bool| {
                mine.iter().all(|r| {
                    let mut v = [num(r[1]), num(r[2]), num(r[3])];
                    if clamp {
                        convert_attribute("diffuse", &mut v);
                    }
                    let out: Vec<f32> = r[4..].iter().map(|s| num(s)).collect();
                    out.windows(3).any(|w| w == v)
                })
            };
            if fit(false) {
                continue;
            }
            assert!(fit(true), "matp-float3 id {id} is neither raw nor clamp [0,5]");
            clamped_ids += 1;
        }
        assert_eq!(clamped_ids, 5, "spec section 3 lists 5 clamped colour inputs");
    }

    /// matp-int: id 1 is queue_bias; for the tabled values 0..7 the low byte is the value itself.
    #[test]
    fn s4_oracle_matp_int_queue_bias_values() {
        let text = include_str!("../tests/data/matp-int.tsv");
        for r in rows(text).iter().filter(|r| r[0] == "1") {
            let v = num(r[1]);
            let bits = r[4..].iter().map(|s| num(s)).find(|x| *x != 0.0).map_or(0u32, |x| x.to_bits());
            assert_eq!(bits as f32, conv("queue_bias", &[v])[0], "queue_bias {v}");
        }
    }
}
