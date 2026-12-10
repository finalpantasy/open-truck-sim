//! Stubs for open rules of radio.md section 10. Nothing here changes behavior.

/// O1 (GAP5R-1, GAP5R-2): pause / menu / on-foot behavior of each player. Open: keeps playing.
pub fn pauses_in_menu(_mode: super::RadioMode) -> bool {
    false
}

/// O2 (GAP5R-3): favorites storage place and format. Open: nothing is stored.
pub fn favorites_storage_path() -> Option<&'static str> {
    None
}

/// O3 (GAP5R-4): online list reply format and its effect on `live_streams.sii`. Open: reply ignored.
pub fn parse_online_reply(_body: &str) -> Vec<super::sources::LiveStream> {
    Vec::new()
}

/// O4: game-radio track picker (history fraction clamp, artist spacing, iteration cap). Open: the
/// caller keeps the station's track order; the first track is the only pick.
pub fn pick_track(track_count: usize) -> Option<usize> {
    if track_count == 0 { None } else { Some(0) }
}

/// O4: crossfade shape. Open: the station's `music_crossfade_duration_ms` is read but no curve is
/// defined; returns 1.0 (no fade).
pub fn crossfade_gain(_t: f32, _duration_ms: u32) -> f32 {
    1.0
}

/// O7: which control mode 3 hides. Open: none hidden.
pub fn hidden_control_in_mode3() -> Option<&'static str> {
    None
}
