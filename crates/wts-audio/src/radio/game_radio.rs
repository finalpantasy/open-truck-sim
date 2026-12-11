//! Game-radio picker, timeline and pause rule, radio.md 3.8, 7.5 and 9.1 (GAP6 radio).
//! Pure functions; the random source is injected so tests are deterministic.
//! Open items stay out: defaults of f and X (GAP6R-1), gain-rate source (GAP6R-3).

/// Config scope (radio.md 7.1 and fix-batch-1210 gap6-radio): `s_radio_*` are per profile
/// (`config_local.cfg`), `g_radio_*` are global (`config.cfg`).
pub const PROFILE_CONFIG_FILE: &str = "config_local.cfg";
pub const GLOBAL_CONFIG_FILE: &str = "config.cfg";
pub const PROFILE_KEYS: [&str; 2] = ["s_radio_mute", "s_radio_volume"];
pub const SUSPEND_SOUND_KEY: &str = "s_suspend_sound";

/// Which file a radio config key lives in (per-profile `s_radio_*`, global `g_radio_*`).
pub fn config_file_for(key: &str) -> Option<&'static str> {
    if key.starts_with("s_radio_") {
        Some(PROFILE_CONFIG_FILE)
    } else if key.starts_with("g_radio_") {
        Some(GLOBAL_CONFIG_FILE)
    } else {
        None
    }
}

/// Uniform random 32-bit source. One stream per player, shared by all stations (3.8.3).
pub trait Rng32 {
    fn next_u32(&mut self) -> u32;
}
impl<F: FnMut() -> u32> Rng32 for F {
    fn next_u32(&mut self) -> u32 {
        self()
    }
}

pub const MAX_PICK_ATTEMPTS: usize = 50;
pub const MAX_SEGMENTS: usize = 4;
pub const QUEUE_AHEAD_US: i64 = 2_500_000;
pub const RELEASE_AFTER_END_US: i64 = 1_000_000;
/// 3.8.7: the title switches at this fraction of the next segment's fade-in.
pub const TITLE_SWITCH_FRACTION: f32 = 0.33;

/// 3.8.1: clamp `recently_played_history_size_fraction` (N = 0 gives 0; below 0 gives 0; cap (N-1)/N).
pub fn clamp_history_fraction(n: usize, f: f32) -> f32 {
    if n == 0 || f < 0.0 {
        0.0
    } else {
        f.min((n - 1) as f32 / n as f32)
    }
}

/// 3.8.2: H = trunc(N x f) on the clamped fraction.
pub fn history_len(n: usize, f: f32) -> usize {
    (n as f32 * clamp_history_fraction(n, f)) as usize
}

/// 3.8.2: ring of H track indexes, empty at start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRing {
    slots: Vec<Option<usize>>,
    write: usize,
}
impl HistoryRing {
    pub fn new(h: usize) -> Self {
        HistoryRing { slots: vec![None; h], write: 0 }
    }
    /// Rebuilt empty whenever H differs from the ring size.
    pub fn resize_if_needed(&mut self, h: usize) {
        if self.slots.len() != h {
            *self = HistoryRing::new(h);
        }
    }
    pub fn len(&self) -> usize {
        self.slots.len()
    }
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
    pub fn contains(&self, idx: usize) -> bool {
        self.slots.contains(&Some(idx))
    }
    /// Newest first; an empty slot ends the scan; at most `m` entries.
    pub fn recent(&self, m: usize) -> impl Iterator<Item = usize> + '_ {
        let h = self.slots.len();
        (1..=h.min(m)).map_while(move |k| self.slots[(self.write + h - k) % h])
    }
    /// Write at the write position, advance by one modulo H; nothing when H = 0.
    pub fn push(&mut self, idx: usize) {
        let h = self.slots.len();
        if h == 0 {
            return;
        }
        self.slots[self.write] = Some(idx);
        self.write = (self.write + 1) % h;
    }
}

/// 3.8.3: candidate index = floor(N x r / 2^32).
pub fn candidate_index(n: usize, r: u32) -> usize {
    ((n as u64 * r as u64) >> 32) as usize
}

/// 3.8.3 select_new_track. `artists[i]` is the artist text of track i, `m` is
/// `min_num_tracks_between_same_artist`. Returns None when N = 0. The taken index is
/// pushed into the ring. The 50th candidate is kept whether or not it passed.
pub fn pick_track(artists: &[&str], m: usize, ring: &mut HistoryRing, rng: &mut dyn Rng32) -> Option<usize> {
    let n = artists.len();
    if n == 0 {
        return None;
    }
    let mut cand = 0;
    for _ in 0..MAX_PICK_ATTEMPTS {
        cand = candidate_index(n, rng.next_u32());
        let art = artists[cand];
        let artist_hit = !art.is_empty() && ring.recent(m).any(|e| artists[e].as_bytes() == art.as_bytes());
        if !artist_hit && !ring.contains(cand) {
            break;
        }
    }
    ring.push(cand);
    Some(cand)
}

/// 3.8.4 segment, times in microseconds on the radio clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub track: usize,
    pub start_us: i64,
    pub end_us: i64,
    pub fade_in_us: i64,
    pub fade_out_us: i64,
}
impl Segment {
    /// End minus fade-out.
    pub fn next_start_us(&self) -> i64 {
        self.end_us - self.fade_out_us
    }
}

/// 3.8.4: queue when the newest segment's next-start is at or before now + 2.5 s.
/// No segment at all also queues (fresh join).
pub fn should_queue(newest: Option<&Segment>, now_us: i64) -> bool {
    newest.map_or(true, |s| s.next_start_us() <= now_us + QUEUE_AHEAD_US)
}

/// 3.8.5: plan the start of a new segment. `len_ms` is the track length (0 drops the
/// segment: None), `x_ms` the crossfade. Continuation starts at the previous next-start;
/// a fresh join draws a random offset.
pub fn plan_segment(
    prev: Option<&Segment>,
    now_us: i64,
    track: usize,
    len_ms: i64,
    x_ms: i64,
    rng: &mut dyn Rng32,
) -> Option<Segment> {
    if len_ms <= 0 {
        return None;
    }
    let fade = x_ms * 1000;
    let len_us = len_ms * 1000;
    let start_us = match prev.filter(|p| p.next_start_us() + len_us > now_us) {
        Some(p) => p.next_start_us(),
        None => {
            let a = len_ms + 2500 - 2 * x_ms;
            let offset = if a > 0 {
                let a2 = if a < 5001 { a } else { a - 5000 };
                ((a2 as u64 * rng.next_u32() as u64) >> 32) as i64
            } else {
                0
            };
            (now_us / 1000 - x_ms - offset) * 1000
        }
    };
    Some(Segment { track, start_us, end_us: start_us + len_us, fade_in_us: fade, fade_out_us: fade })
}

/// 3.8.4: at most 4 kept, oldest dropped first.
pub fn push_segment(list: &mut Vec<Segment>, seg: Segment) {
    list.push(seg);
    while list.len() > MAX_SEGMENTS {
        list.remove(0);
    }
}

/// 3.8.6: the stream is created (paused) once S <= now + 2.5 s and now < E.
pub fn should_create_stream(s: &Segment, now_us: i64) -> bool {
    s.start_us <= now_us + QUEUE_AHEAD_US && now_us < s.end_us
}
/// 3.8.6: started when S <= now; seek position (now - S) / 1000 ms on the first start.
pub fn should_start_stream(s: &Segment, now_us: i64) -> bool {
    s.start_us <= now_us
}
pub fn start_seek_ms(s: &Segment, now_us: i64) -> i64 {
    (now_us - s.start_us) / 1000
}
/// 3.8.6: released at E + 1 s.
pub fn should_release(s: &Segment, now_us: i64) -> bool {
    now_us >= s.end_us + RELEASE_AFTER_END_US
}

/// 3.8.6: linear gain. 1 in the plateau, ramps over the first and last X ms, 0 after E
/// (and before S).
pub fn segment_gain(s: &Segment, now_us: i64) -> f32 {
    if now_us > s.end_us || now_us < s.start_us {
        0.0
    } else if now_us >= s.start_us + s.fade_in_us && now_us <= s.end_us - s.fade_out_us {
        1.0
    } else if now_us < s.start_us + s.fade_in_us {
        (now_us - s.start_us) as f32 / s.fade_in_us as f32
    } else {
        (s.end_us - now_us) as f32 / s.fade_out_us as f32
    }
}

/// 7.5: player gain g in 0..1 (start 1), ramped by signed rate r per second.
/// The rate source is open (GAP6R-3).
pub fn ramp_player_gain(g: f32, rate_per_s: f32, dt_us: i64) -> f32 {
    if rate_per_s == 0.0 {
        return g;
    }
    let g = g + dt_us as f32 * 1e-6 * rate_per_s;
    if rate_per_s >= 0.0 { g.min(1.0) } else { g.max(0.0) }
}

/// 9.1: paused only when the window is inactive AND `s_suspend_sound` is nonzero.
pub fn radio_paused(window_active: bool, s_suspend_sound: i32) -> bool {
    !window_active && s_suspend_sound != 0
}

/// 9.1: the radio clock advances by the frame time only while not paused.
pub fn advance_clock(clock_us: i64, dt_us: i64, paused: bool) -> i64 {
    if paused { clock_us } else { clock_us + dt_us }
}
