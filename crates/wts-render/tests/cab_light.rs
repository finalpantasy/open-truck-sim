//! RD3-S1b: lamp light inside the cab follows the map-light rows alone (spec render-frame.md L1, RD3-S1b).
//! A constant fitted to a stock picture (the old `CAB_FILL`) may not add light from no direction.

#[test]
fn map_lights_have_no_picture_fitted_cab_fill() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/fx_lamps.glsl")).unwrap();
    assert!(!src.contains("CAB_FILL"), "fx_lamps.glsl still carries a cab fill fitted to a stock picture");
}
