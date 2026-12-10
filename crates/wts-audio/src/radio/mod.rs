//! In-cab audio player ("radio"): mode and saved-state logic, keys, volume, step rules.
//! Spec: radio.md sections 2, 4, 5, 6. Pure functions only; no playback, no files.
//! Open (not built, see the stubs in `open`): pause/menu/on-foot behavior (O1), favorites
//! storage (O2), online list reply (O3), track picker and crossfade (O4), stream engine (O5).

pub mod game_radio;
pub mod open;
pub mod sources;

/// Section 2.1: `g_radio_mode` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioMode {
    Music = 1,
    Stream = 2,
    GameRadio = 3,
}

/// Default of `g_radio_mode` (2.1).
pub const DEFAULT_MODE: i32 = 3;
/// Default of `s_radio_volume` (7.1).
pub const DEFAULT_VOLUME: f32 = 0.5;
/// Default of `g_stream_exts` (3.2).
pub const DEFAULT_STREAM_EXTS: &str = ".ogg;.mp3";
/// Held volume key rate per second (5.3).
pub const VOLUME_RATE_PER_SEC: f32 = 0.33;

/// Saved-state bits (6.1).
pub const BIT_STREAM_FAVORITES_ONLY: i32 = 1;
pub const BIT_GAME_FAVORITES_ONLY: i32 = 2;
pub const BIT_MUSIC_SHUFFLE: i32 = 4;

impl RadioMode {
    /// 2.1: anything but 1, 2, 3 is invalid; the caller logs and does nothing.
    pub fn from_cvar(v: i32) -> Option<RadioMode> {
        match v {
            1 => Some(RadioMode::Music),
            2 => Some(RadioMode::Stream),
            3 => Some(RadioMode::GameRadio),
            _ => None,
        }
    }
    pub fn cvar(self) -> i32 {
        self as i32
    }
}

/// 2.2: joystick cycle order stream -> game radio -> music -> stream; previous reverses.
/// Acts only while stream-safe is off (returns the current mode otherwise).
pub fn joystick_cycle(current: RadioMode, forward: bool, stream_safe: bool) -> RadioMode {
    if stream_safe {
        return current;
    }
    use RadioMode::*;
    match (current, forward) {
        (Stream, true) => GameRadio,
        (GameRadio, true) => Music,
        (Music, true) => Stream,
        (Stream, false) => Music,
        (Music, false) => GameRadio,
        (GameRadio, false) => Stream,
    }
}

/// 4.1/4.2: the mode actually used. Stream-safe forces mode 3.
pub fn effective_mode(requested: RadioMode, stream_safe: bool) -> RadioMode {
    if stream_safe { RadioMode::GameRadio } else { requested }
}

/// 4.1: mode buttons 1 and 2 are greyed while stream-safe is on.
pub fn mode_button_enabled(mode: RadioMode, stream_safe: bool) -> bool {
    !stream_safe || mode == RadioMode::GameRadio
}

/// 2.2: pressing a mode button. Returns the new mode, or None when the button is disabled.
pub fn press_mode_button(mode: RadioMode, stream_safe: bool) -> Option<RadioMode> {
    mode_button_enabled(mode, stream_safe).then_some(mode)
}

/// 2.3: control states after a mode switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenState {
    pub shuffle_enabled: bool,
    pub favorites_cycle_enabled: bool,
}

/// 2.3: shuffle only in mode 1 with at least one music track; favorites cycle only in
/// modes 2/3 with at least one favorite. (The control hidden in mode 3 is open: O7.)
pub fn screen_state(mode: RadioMode, music_tracks: usize, favorites_in_mode: usize) -> ScreenState {
    ScreenState {
        shuffle_enabled: mode == RadioMode::Music && music_tracks > 0,
        favorites_cycle_enabled: mode != RadioMode::Music && favorites_in_mode > 0,
    }
}

/// 6.1: `g_radio_saved_state` bit field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SavedState(pub i32);

impl SavedState {
    pub fn has(self, bit: i32) -> bool {
        self.0 & bit != 0
    }
    pub fn with(self, bit: i32, on: bool) -> SavedState {
        SavedState(if on { self.0 | bit } else { self.0 & !bit })
    }
    pub fn flipped(self, bit: i32) -> SavedState {
        SavedState(self.0 ^ bit)
    }
    /// Stored as decimal text.
    pub fn to_text(self) -> String {
        self.0.to_string()
    }
    pub fn from_text(s: &str) -> SavedState {
        SavedState(s.trim().parse().unwrap_or(0))
    }
    /// 5.7/5.8: favorites-only bit of a mode (None for music).
    pub fn favorites_only(self, mode: RadioMode) -> bool {
        match mode {
            RadioMode::Stream => self.has(BIT_STREAM_FAVORITES_ONLY),
            RadioMode::GameRadio => self.has(BIT_GAME_FAVORITES_ONLY),
            RadioMode::Music => false,
        }
    }
    /// 5.8(b): the "cycle favorites only" button flips bit 1 (mode 2) or bit 2 (mode 3).
    pub fn cycle_favorites_button(self, mode: RadioMode) -> SavedState {
        match mode {
            RadioMode::Stream => self.flipped(BIT_STREAM_FAVORITES_ONLY),
            RadioMode::GameRadio => self.flipped(BIT_GAME_FAVORITES_ONLY),
            RadioMode::Music => self,
        }
    }
    pub fn shuffle(self) -> bool {
        self.has(BIT_MUSIC_SHUFFLE)
    }
    /// 6.1 shuffle toggle.
    pub fn toggle_shuffle(self) -> SavedState {
        self.flipped(BIT_MUSIC_SHUFFLE)
    }
}

/// 5.8(b) label text key.
pub fn favorites_label(only_favorites: bool) -> &'static str {
    if only_favorites { "Cycling only favorites" } else { "Cycling all" }
}

/// 5.3: one frame of a held volume key. `dir` is +1 (radioup) or -1 (radiodown).
pub fn volume_step(volume: f32, dir: i32, frame_secs: f32) -> f32 {
    (volume + dir as f32 * frame_secs * VOLUME_RATE_PER_SEC).clamp(0.0, 1.0)
}

/// 5.3: the value written to `s_radio_volume` as text.
pub fn volume_text(v: f32) -> String {
    format!("{v}")
}

/// 5.5/5.6: the toggle, next and previous keys write `s_radio_mute` = 0 if it was nonzero.
pub fn clear_mute(mute: i32) -> i32 {
    if mute != 0 { 0 } else { mute }
}

/// The five in-truck key events, in handling order (5.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioKey {
    OpenScreen,
    Toggle,
    Next,
    Prev,
    Volume,
}
pub const KEY_ORDER: [RadioKey; 5] =
    [RadioKey::OpenScreen, RadioKey::Toggle, RadioKey::Next, RadioKey::Prev, RadioKey::Volume];

/// 5.1/5.2/5.3 default bindings (O6: toggle and favorites have none).
pub const DEFAULT_KEYS: [(&str, &str); 5] = [
    ("radio", "R"),
    ("radionext", "PageDown"),
    ("radioprev", "PageUp"),
    ("radioup", ""),
    ("radiodown", ""),
];

/// 5.5: what the toggle key does after the mute clear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToggleAction {
    Start,
    Pause,
}
pub fn toggle_action(playing: bool) -> ToggleAction {
    if playing { ToggleAction::Pause } else { ToggleAction::Start }
}

/// 5.5/5.6: modes 1 and 2 load their list first when it is empty.
pub fn needs_list_load(mode: RadioMode, list_len: usize) -> bool {
    mode != RadioMode::GameRadio && list_len == 0
}

/// One item of a station or stream list for the step rule.
#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub favorite: bool,
    pub stream_safe: bool,
}

/// 5.7 modes 2/3: step through `items` by one in `next` direction, wrapping; repeat until the target
/// passes the filters (favorites-only when set; stream-safe skip only when stream-safe is on).
/// `current` None means a fresh load (6.2): first favorite when favorites-only, else index 0.
/// Returns None when the list is empty or nothing passes the filters.
pub fn step_station(
    items: &[Item],
    current: Option<usize>,
    next: bool,
    favorites_only: bool,
    stream_safe: bool,
) -> Option<usize> {
    let n = items.len();
    if n == 0 {
        return None;
    }
    let ok = |i: usize| (!favorites_only || items[i].favorite) && (!stream_safe || items[i].stream_safe);
    match current {
        None => (0..n).find(|&i| ok(i)),
        Some(c) => {
            let c = c.min(n - 1);
            let d: isize = if next { 1 } else { -1 };
            let mut i = c;
            for _ in 0..n {
                i = (((i as isize + d) + n as isize) % n as isize) as usize;
                if ok(i) {
                    return Some(i);
                }
            }
            None
        }
    }
}

/// 3.3: first track after load: the saved index if valid, else the first.
pub fn first_index(saved: Option<usize>, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(match saved {
        Some(i) if i < count => i,
        _ => 0,
    })
}

/// 5.7 [code] mode 1: +/-1 through the play order (the order is shuffled when bit 4 is set; see
/// `sources::shuffle_order`). Wraps at the ends. Returns the position within `order_len`.
pub fn step_music(pos: usize, order_len: usize, next: bool) -> Option<usize> {
    if order_len == 0 {
        return None;
    }
    let d: isize = if next { 1 } else { -1 };
    Some((((pos as isize + d) + order_len as isize) % order_len as isize) as usize)
}

/// Result of a music step (5.7 mode 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicStep {
    /// Play the track at this index of the scan list.
    Play(usize),
    /// Empty folder: the player stops.
    Stop,
}

/// 5.7 [code] mode 1 player position. `order` is the play order (identity, or shuffled when bit 4 is
/// set). `walk_start` is the position that, once walked back to, triggers a new shuffle.
/// Open (radio.md 5.7, caveat): the reader traced only the shuffle toggle's write of `walk_start`;
/// other writers of it are not known.
#[derive(Clone, Debug, Default)]
pub struct MusicCursor {
    pub order: Vec<usize>,
    pub pos: usize,
    pub walk_start: i32,
}

impl MusicCursor {
    /// First start or rebuild: order for the shuffle bit, position 0, walk_start 0.
    pub fn load(count: usize, shuffle: bool, seed: u64) -> Self {
        MusicCursor { order: sources::music_order(count, shuffle, seed), pos: 0, walk_start: 0 }
    }
    pub fn current(&self) -> MusicStep {
        match self.order.get(self.pos) {
            Some(&t) => MusicStep::Play(t),
            None => MusicStep::Stop,
        }
    }
    /// Shuffle switched on while `playing` (a track index) plays: a fresh shuffled order of `count`
    /// tracks; `walk_start` = the playing track's position in it, or -1 when it is not in the order.
    pub fn shuffle_on(&mut self, count: usize, playing: Option<usize>, seed: u64) {
        self.order = sources::shuffle_order(count, seed);
        let at = playing.and_then(|t| self.order.iter().position(|&x| x == t));
        self.walk_start = at.map_or(-1, |p| p as i32);
        self.pos = at.unwrap_or(0);
    }
    /// Next / previous key, or a track that ends on its own (`next = true`). Both directions wrap
    /// (last -> 0, 0 -> last). With shuffle on, after the move, a new position equal to `walk_start`
    /// builds a new shuffled order and sets position and `walk_start` to 0. Empty folder: Stop.
    pub fn step(&mut self, next: bool, shuffle: bool, seed: u64) -> MusicStep {
        let n = self.order.len();
        if n == 0 {
            return MusicStep::Stop;
        }
        self.pos = step_music(self.pos, n, next).unwrap_or(0);
        if shuffle && self.pos as i32 == self.walk_start {
            self.order = sources::shuffle_order(n, seed);
            self.pos = 0;
            self.walk_start = 0;
        }
        self.current()
    }
    /// A track that ends on its own acts like next.
    pub fn track_ended(&mut self, shuffle: bool, seed: u64) -> MusicStep {
        self.step(true, shuffle, seed)
    }
}
