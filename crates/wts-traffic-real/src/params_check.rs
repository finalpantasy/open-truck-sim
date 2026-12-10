//! Checked loading of traffic parameter layers (docs/traffic-modding.md, "Versioning and invalid files").
//!
//! `Params::from_layers` ignores keys it does not know, so a misspelled key in a mod silently does
//! nothing. `load_layers` takes each layer with a name (file path or "preset:<name>") and:
//! - refuses a layer whose `version` is newer than `PARAMS_VERSION` (written for a newer game);
//! - returns one warning per key the schema does not have, naming the layer and the key path.
//!
//! The caller (the game hook) prints the warnings to the log. Unknown keys are still ignored, so a
//! file written for an older or newer minor schema keeps loading.

use serde_json::Value;

use crate::params::{Params, Preset};

/// Schema version this build reads. A layer with a higher `version` is refused.
pub const PARAMS_VERSION: u64 = 1;

/// Parameters plus the warnings found while reading the layers.
#[derive(Debug)]
pub struct Loaded {
    pub params: Params,
    pub warnings: Vec<String>,
}

/// Parse and check named layers (name, JSON text) in order, then build the parameters.
pub fn load_layers<'a>(layers: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Loaded, String> {
    let schema = serde_json::to_value(Params::default()).map_err(|e| e.to_string())?;
    let mut texts = Vec::new();
    let mut warnings = Vec::new();
    for (name, text) in layers {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("traffic params {name}: {e}"))?;
        check_version(name, &v)?;
        unknown_keys(name, &schema, &v, &mut String::new(), &mut warnings);
        texts.push(text);
    }
    let params = Params::from_layers(texts).map_err(|e| format!("traffic params: {e}"))?;
    Ok(Loaded { params, warnings })
}

/// A preset followed by named mod layers.
pub fn load_preset<'a>(preset: Preset, mods: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Loaded, String> {
    let name = match preset {
        Preset::Stock => "preset:stock",
        Preset::Realistic => "preset:realistic",
        Preset::Busy => "preset:busy",
    };
    load_layers(std::iter::once((name, preset.layer())).chain(mods))
}

fn check_version(name: &str, v: &Value) -> Result<(), String> {
    match v.get("version") {
        None => Ok(()),
        Some(Value::Number(n)) => match n.as_u64() {
            Some(x) if x <= PARAMS_VERSION => Ok(()),
            Some(x) => Err(format!(
                "traffic params {name}: version {x} is newer than this game reads ({PARAMS_VERSION}); update the game or use a file for version {PARAMS_VERSION}"
            )),
            None => Err(format!("traffic params {name}: version must be a whole number, got {n}")),
        },
        Some(other) => Err(format!("traffic params {name}: version must be a whole number, got {other}")),
    }
}

/// Walk `layer` against the default `schema`; push a warning for each key the schema lacks.
/// Arrays of objects are checked element by element against the schema's first element.
fn unknown_keys(name: &str, schema: &Value, layer: &Value, path: &mut String, out: &mut Vec<String>) {
    match (schema, layer) {
        (Value::Object(s), Value::Object(l)) => {
            for (k, v) in l {
                let len = path.len();
                if !path.is_empty() {
                    path.push('.');
                }
                path.push_str(k);
                match s.get(k) {
                    Some(sv) => unknown_keys(name, sv, v, path, out),
                    None => out.push(format!("traffic params {name}: unknown key `{path}` (ignored)")),
                }
                path.truncate(len);
            }
        }
        (Value::Array(s), Value::Array(l)) => {
            if let Some(first) = s.first() {
                for (i, v) in l.iter().enumerate() {
                    let len = path.len();
                    path.push_str(&format!("[{i}]"));
                    unknown_keys(name, first, v, path, out);
                    path.truncate(len);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_load_without_warnings() {
        for p in [Preset::Stock, Preset::Realistic, Preset::Busy] {
            let l = load_preset(p, []).unwrap();
            assert!(l.warnings.is_empty(), "{p:?}: {:?}", l.warnings);
        }
    }

    #[test]
    fn misspelled_key_warns_with_file_and_path() {
        let m = r#"{ "idm": { "lookahead_weigth": 0.5 }, "speling": 1 }"#;
        let l = load_layers([("mods/fast.json", m)]).unwrap();
        assert_eq!(l.warnings.len(), 2, "{:?}", l.warnings);
        assert!(l.warnings.iter().any(|w| w.contains("mods/fast.json") && w.contains("`idm.lookahead_weigth`")));
        assert!(l.warnings.iter().any(|w| w.contains("`speling`")));
    }

    #[test]
    fn known_keys_and_array_elements_checked() {
        let d = Params::default_json();
        let l = load_layers([("full.json", d.as_str())]).unwrap();
        assert!(l.warnings.is_empty(), "{:?}", l.warnings);
        let v: Value = serde_json::from_str(&d).unwrap();
        let first = v["drivers"]["car"]["profiles"][0].clone();
        let mut bad = first.clone();
        bad.as_object_mut().unwrap().insert("shaer".into(), Value::from(0.1));
        let m = serde_json::json!({ "drivers": { "car": { "profiles": [first, bad] } } }).to_string();
        let l = load_layers([("p.json", m.as_str())]).unwrap();
        assert_eq!(l.warnings.len(), 1, "{:?}", l.warnings);
        assert!(l.warnings[0].contains("drivers.car.profiles[1].shaer"));
    }

    #[test]
    fn newer_version_refused_older_and_missing_accepted() {
        let e = load_layers([("new.json", r#"{ "version": 2 }"#)]).unwrap_err();
        assert!(e.contains("new.json") && e.contains("version 2") && e.contains("newer"), "{e}");
        assert!(load_layers([("old.json", r#"{ "version": 1 }"#)]).is_ok());
        assert!(load_layers([("none.json", r#"{ "density_scale": 1.2 }"#)]).is_ok());
        assert!(load_layers([("bad.json", r#"{ "version": "1" }"#)]).is_err());
    }
}
