//! RD3-S1b: lamp light inside the cab follows the map-light rows alone (spec render-frame.md L1, RD3-S1b).
//! A constant fitted to a stock picture (the old `CAB_FILL`) may not add light from no direction.

#[test]
fn map_lights_have_no_picture_fitted_cab_fill() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/fx_lamps.glsl")).unwrap();
    assert!(!src.contains("CAB_FILL"), "fx_lamps.glsl still carries a cab fill fitted to a stock picture");
}

/// RD3-NIGHT-CAB (spec render-frame.md 9.12 NC2/NC5): a map light's ambient colour is added with the window and the cone
/// only: no distance term, no arm's-reach fade. The `1/(d^2+1)` belongs to the diffuse and specular factors.
#[test]
fn map_light_ambient_has_no_distance_term() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/fx_lamps.glsl")).unwrap();
    let line = src.lines().find(|l| l.trim_start().starts_with("body += c.rgb * F.lamp_amb[i].rgb")).expect("ambient body line");
    assert!(line.contains("amb_fall"), "ambient line must use its own factor: {line}");
    assert!(!line.contains("fall *") && !line.contains("* fall"), "ambient takes the distance-bearing `fall`: {line}");
    let def = src.lines().find(|l| l.contains("amb_fall =") && l.contains("win")).expect("map-light amb_fall defined");
    assert!(def.contains("win") && def.contains("cone") && !def.contains("d2"), "amb_fall must be window x cone only: {def}");
}

/// RD3-NIGHT-CAB-3 (spec render-frame.md 9.12 NC7e): the headliner is checked on the light before the curve and the
/// exposure, never on the byte value. `WTS_DEBUG=30` with `WTS_EXPOSURE=100000` writes scene light x 1e5 into the picture;
/// without that view the pre-exposure luma cannot be read from the app and the exposure-free check has no instrument.
#[test]
fn pre_exposure_light_view_exists() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/draw.frag")).unwrap();
    let line = src.lines().find(|l| l.contains("F.flags.y == 30u")).expect("debug view 30 (scene light x exposure, no curve)");
    assert!(line.contains("F.sun_color.w") && !line.contains("tonemap("), "view 30 must be light x exposure with no tone curve: {line}");
}
