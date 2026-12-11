//! Engine-brake level and retarder lever fed to the truck sound (`sound-complete.md` SC-25 and SC-2, rules from
//! `sound-rules.md` ocv-snd2). Pure functions. The cruise-control branch of the level is not built here.

use crate::engine_feed::RPM_PER_RAD;

/// The engine-brake sources a truck sound state can carry (SC-2): the enable flag, the toggle mode and the two key axes.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct EbInputs {
    pub enabled: bool,
    pub toggle: bool,
    pub axis1: f32,
    pub axis2: f32,
}

/// The retarder sources (SC-2): the transmission's retarder count, the two lever values, the second shaft speed (rad/s).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RetarderInputs {
    pub count: i32,
    pub lever1: f32,
    pub lever2: f32,
    pub shaft_omega: f32,
}

/// sound-complete SC-2: the engine-brake level B without cruise. 0 when the truck's engine-brake enable flag is clear;
/// 1 when the brake is in toggle mode; else the larger of the two key axes.
pub fn brake_level(enabled: bool, toggle: bool, axis1: f32, axis2: f32) -> f32 {
    if !enabled {
        0.0
    } else if toggle {
        1.0
    } else {
        axis1.max(axis2)
    }
}

/// sound-complete SC-2: the `brake` parameter, clamp((1 - throttle) x B, 0, 1).
pub fn brake_param(throttle: f32, level: f32) -> f32 {
    ((1.0 - throttle) * level).clamp(0.0, 1.0)
}

/// sound-complete SC-2: the retarder value, the larger of the two lever values when the transmission has a retarder
/// (count not 0), else 0; independent of the engine-brake flag.
pub fn retarder_value(retarder_count: i32, lever1: f32, lever2: f32) -> f32 {
    if retarder_count != 0 { lever1.max(lever2) } else { 0.0 }
}

/// sound-complete SC-2: the retarder rpm written when the retarder value is not 0 (second shaft omega, rad/s).
pub fn retarder_rpm(value: f32, shaft_omega: f32) -> Option<f32> {
    (value != 0.0).then(|| shaft_omega * RPM_PER_RAD)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(name: &str) -> Vec<Vec<f32>> {
        let p = format!("{}/tests/data/{name}.tsv", env!("CARGO_MANIFEST_DIR"));
        let t = std::fs::read_to_string(p).unwrap();
        t.lines().skip(1).map(|l| l.split('\t').map(|c| c.parse::<f32>().unwrap()).collect()).collect()
    }

    // sound-complete SC-2: every row of the ebrake oracle table. The enable flag is the swept input the table does not print;
    // its case sweeps it last ([0, 1]) so rows alternate flag 0, 1.
    #[test]
    fn sc2_brake_level_matches_the_table() {
        let t = rows("snd2-live-ebrake");
        assert_eq!(t.len(), 24);
        for (i, r) in t.iter().enumerate() {
            let b = brake_level(i % 2 == 1, r[2] != 0.0, r[0], r[1]);
            assert!((b - r[4]).abs() < 1e-6, "row {i}: got {b}, want {}", r[4]);
        }
    }

    // sound-complete SC-2: every row of the retarder oracle table (retarder count is the d column, levers r1, r2).
    #[test]
    fn sc2_retarder_matches_the_table() {
        let t = rows("snd2-live-retarder");
        assert_eq!(t.len(), 36);
        for (i, r) in t.iter().enumerate() {
            let v = retarder_value(r[5] as i32, r[3], r[4]);
            assert!((v - r[9]).abs() < 1e-6, "row {i}: got {v}, want {}", r[9]);
            let b = brake_level(true, r[2] != 0.0, r[0], r[1]);
            assert!((b - r[7]).abs() < 1e-6, "row {i}: B got {b}, want {}", r[7]);
        }
    }

    // sound-complete SC-2: the live-object confirmations (B 1 with throttle 0 gives 1.0, throttle 0.5 gives 0.5, B 0 gives 0).
    #[test]
    fn sc2_brake_param_and_retarder_rpm() {
        assert_eq!(brake_param(0.0, 1.0), 1.0);
        assert_eq!(brake_param(0.5, 1.0), 0.5);
        assert_eq!(brake_param(0.0, 0.0), 0.0);
        assert_eq!(retarder_rpm(0.0, 100.0), None);
        assert!((retarder_rpm(0.5, 100.0).unwrap() - 954.9296).abs() < 1e-3);
    }
}
