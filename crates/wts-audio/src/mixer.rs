//! The mixer: voices in, one stereo stream out.
//!
//! Two halves, joined by two wait-free rings:
//! - [`Handle`] lives on the game thread. It starts, changes and stops voices
//!   by pushing [`Command`]s. It never blocks and never waits for the mixer.
//! - [`Mixer`] lives on the audio thread (the device callback, or any thread
//!   that calls [`Mixer::render`] for an offline render). It owns every voice.
//!
//! Nothing here allocates after [`new`]: voices sit in a fixed table, a sound's
//! samples are shared through an `Arc` that travels inside the command, and
//! when a voice ends the `Arc` travels back through the second ring so that it
//! is dropped on the game thread, never in the callback.
//!
//! A voice plays one [`Sound`] at a gain and a pitch, once or looping. With a
//! position it is placed in the world: distance sets its level, the direction
//! from the listener sets its pan, and the two velocities bend its pitch
//! (Doppler). Gain, pan and pitch move in straight lines across each block of
//! [`BLOCK`] frames, so a change never clicks.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::limiter::Limiter;

/// Voices that can sound at once.
pub const MAX_VOICES: usize = 512;
/// Voices that are mixed at once; the rest of the live voices are virtual (silent, still advancing).
/// Sound-complete.md VL-1 [code]: 128 real voices, 512 in all. Fixed, not options.
pub const REAL_VOICES: usize = 128;
/// A voice whose audibility (gain after distance roll-off) is under this is virtual, whatever else plays.
/// sound-complete VL-2, VL-3 [code]: 0.001 linear.
pub const VIRTUAL_THRESHOLD: f32 = 0.001;
/// Channel priority when none is set: lower numbers win (0..=256). VL-4.
pub const PRIORITY_DEFAULT: u16 = 128;

/// Priority of a core sound by its sound class (20 classes). VL-6 [code]; the class names are unread.
pub const CORE_CLASS_PRIORITY: [u16; 20] = [256, 70, 50, 55, 60, 55, 100, 100, 150, 120, 120, 70, 10, 70, 10, 20, 15, 50, 200, 10];

/// The priority a core sound gets: its own field when it is 0 or more, else its class's table value. VL-6.
pub fn core_priority(class: usize, own: i32) -> u16 {
    if own >= 0 { own.min(256) as u16 } else { CORE_CLASS_PRIORITY[class.min(19)] }
}

/// Frames between parameter updates inside one render call.
pub const BLOCK: usize = 128;
/// Metres per second, dry air at 20 °C.
pub const SPEED_OF_SOUND: f32 = 343.0;
/// A voice's pitch (with Doppler) is kept inside this range.
pub const PITCH_RANGE: (f32, f32) = (1.0 / 64.0, 16.0);

/// Decoded samples, shared between the game thread and the mixer.
#[derive(Debug)]
pub struct Sound {
    /// Frames per second of `data`.
    pub rate: u32,
    /// 1 or 2. Sounds with more channels are folded down when they are decoded.
    pub channels: u32,
    /// Interleaved samples, full scale is ±1.
    pub data: Box<[f32]>,
    /// The frames a looping voice repeats: `[start, end)`.
    pub loop_frames: (u32, u32),
}

impl Sound {
    /// A sound whose loop is the whole of it.
    pub fn new(rate: u32, channels: u32, data: Vec<f32>) -> Sound {
        assert!(channels == 1 || channels == 2, "a Sound has 1 or 2 channels");
        assert!(rate > 0);
        let frames = (data.len() / channels as usize) as u32;
        Sound { rate, channels, data: data.into_boxed_slice(), loop_frames: (0, frames) }
    }

    pub fn frames(&self) -> u32 {
        (self.data.len() / self.channels as usize) as u32
    }

    pub fn seconds(&self) -> f64 {
        f64::from(self.frames()) / f64::from(self.rate)
    }
}

/// Where a voice is in the world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spatial {
    /// World position, metres (64-bit: the world is large).
    pub position: [f64; 3],
    /// World velocity, m/s. Only used for Doppler.
    pub velocity: [f32; 3],
    /// Full level up to this distance; beyond it the level falls as `min_distance / distance`.
    pub min_distance: f32,
    /// The level stops falling here.
    pub max_distance: f32,
    /// 0 turns Doppler off for this voice, 1 is physical.
    pub doppler: f32,
}

impl Default for Spatial {
    fn default() -> Self {
        Spatial { position: [0.0; 3], velocity: [0.0; 3], min_distance: 1.0, max_distance: 500.0, doppler: 1.0 }
    }
}

/// Everything about a voice that can change while it plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceParams {
    /// Linear gain. 1 leaves the sound as decoded.
    pub gain: f32,
    /// Playback speed. 2 is an octave up and twice as fast.
    pub pitch: f32,
    /// -1 left, 0 centre, +1 right. Ignored when `spatial` is set and for stereo sounds.
    pub pan: f32,
    pub spatial: Option<Spatial>,
    /// Mixed into the cab path ([`Handle::cab_paths`]) instead of straight to the output: the truck's outside-bus
    /// sounds, which the cab view hears only through the window return buses.
    pub cab: bool,
    /// Channel priority, 0..=256, lower is more important ([`PRIORITY_DEFAULT`]). Decides which voices are real
    /// when more than [`REAL_VOICES`] play (VL-4).
    pub priority: u16,
    /// Event group, 0 for none, 1..=EVENT_GROUPS: voices of one group are summed and run through the group's EQ
    /// ([`Handle::group_eq`]) before they reach the cab path or the output (an event's own three-band EQ, RQ-SND-CONE1).
    pub group: u8,
}

impl Default for VoiceParams {
    fn default() -> Self {
        VoiceParams { gain: 1.0, pitch: 1.0, pan: 0.0, spatial: None, cab: false, priority: PRIORITY_DEFAULT, group: 0 }
    }
}

/// Second-order sections a [`Filter`] holds at most.
pub const FILTER_SECTIONS: usize = 8;
/// Event groups with their own EQ ([`VoiceParams::group`]).
pub const EVENT_GROUPS: usize = 3;

/// A cascade of second-order sections, each `[b0, b1, b2, a1, a2]` (a0 = 1), then a gain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Filter {
    pub sections: [[f32; 5]; FILTER_SECTIONS],
    pub count: u8,
    pub gain: f32,
}

impl Filter {
    /// Passes the sound unchanged.
    pub const PASS: Filter = Filter { sections: [[1.0, 0.0, 0.0, 0.0, 0.0]; FILTER_SECTIONS], count: 0, gain: 1.0 };
    /// Silent.
    pub const OFF: Filter = Filter { gain: 0.0, ..Filter::PASS };
}

/// Filter memory for one [`Filter`]: per section, (z1, z2) of the left and the right channel.
type FilterState = [[f32; 4]; FILTER_SECTIONS];

/// Runs `f` over one stereo frame `(l, r)` (transposed direct form II).
#[inline]
fn run_filter(f: &Filter, z: &mut FilterState, mut l: f32, mut r: f32) -> (f32, f32) {
    for (c, s) in f.sections.iter().zip(z.iter_mut()).take(usize::from(f.count)) {
        let yl = c[0] * l + s[0];
        s[0] = c[1] * l - c[3] * yl + s[1];
        s[1] = c[2] * l - c[4] * yl;
        let yr = c[0] * r + s[2];
        s[2] = c[1] * r - c[3] * yr + s[3];
        s[3] = c[2] * r - c[4] * yr;
        (l, r) = (yl, yr);
    }
    (l * f.gain, r * f.gain)
}

/// The ears.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Listener {
    pub position: [f64; 3],
    pub velocity: [f32; 3],
    /// Unit vector to the listener's right, world frame.
    pub right: [f32; 3],
}

impl Default for Listener {
    fn default() -> Self {
        Listener { position: [0.0; 3], velocity: [0.0; 3], right: [1.0, 0.0, 0.0] }
    }
}

/// Names one started voice. A stale id (its voice ended) is ignored everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VoiceId {
    index: u16,
    generation: u32,
}

/// What the game thread sends. Applied at the start of the next render call, in order.
#[derive(Debug)]
pub enum Command {
    Play { voice: VoiceId, sound: Arc<Sound>, params: VoiceParams, looping: bool, start_frame: u32 },
    Set { voice: VoiceId, params: VoiceParams },
    /// Fades out over `fade` seconds, then ends the voice.
    Stop { voice: VoiceId, fade: f32 },
    Listener(Listener),
    MasterGain(f32),
    /// The cab path's three parallel filters (central return, left window, right window).
    CabPaths([Filter; 3]),
    /// One event group's EQ filter (group 1..=EVENT_GROUPS).
    GroupEq(u8, Filter),
}

/// What the mixer sends back.
#[derive(Debug)]
enum Event {
    /// The voice ended. Its sound comes back to be dropped on the game thread.
    Finished { voice: VoiceId, sound: Arc<Sound> },
}

/// Numbers the mixer publishes after every render call. Read from any thread.
#[derive(Debug, Default)]
pub struct Stats {
    frames: AtomicU64,
    voices: AtomicU32,
    peak: AtomicU32,
    limiter_gain: AtomicU32,
    commands: AtomicU64,
}

impl Stats {
    /// Frames rendered since the start.
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    /// Voices sounding in the last render call.
    pub fn voices(&self) -> u32 {
        self.voices.load(Ordering::Relaxed)
    }

    /// Largest output sample of the last render call.
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::Relaxed))
    }

    /// Lowest limiter gain of the last render call (1 means it did nothing).
    pub fn limiter_gain(&self) -> f32 {
        f32::from_bits(self.limiter_gain.load(Ordering::Relaxed))
    }

    /// Commands applied since the start.
    pub fn commands(&self) -> u64 {
        self.commands.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Output frames per second.
    pub rate: u32,
    /// Commands the queue holds. A full queue makes [`Handle`] calls fail, never block.
    pub queue: usize,
    /// The limiter keeps the output at or under this.
    pub ceiling: f32,
}

impl Default for Config {
    fn default() -> Self {
        Config { rate: 48_000, queue: 4096, ceiling: 0.98 }
    }
}

/// The command queue was full; nothing was sent. Try again next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueFull;

impl std::fmt::Display for QueueFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the audio command queue is full")
    }
}

impl std::error::Error for QueueFull {}

/// The game thread's side.
pub struct Handle {
    commands: Producer<Command>,
    events: Consumer<Event>,
    /// Voice slots not in use, and each slot's current generation.
    free: Vec<u16>,
    generations: Box<[u32]>,
    stats: Arc<Stats>,
    rate: u32,
}

impl Handle {
    /// Output frames per second of the mixer this handle feeds.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }

    /// Voice slots free right now (call [`Handle::collect`] first to count ended voices).
    pub fn free_voices(&self) -> usize {
        self.free.len()
    }

    /// Starts a voice. `None` when every voice slot is taken or the queue is full.
    pub fn play(&mut self, sound: &Arc<Sound>, params: VoiceParams, looping: bool) -> Option<VoiceId> {
        self.play_from(sound, params, looping, 0)
    }

    /// Starts a voice at `start_frame` of its sound.
    pub fn play_from(&mut self, sound: &Arc<Sound>, params: VoiceParams, looping: bool, start_frame: u32) -> Option<VoiceId> {
        if self.commands.is_full() {
            return None;
        }
        let index = self.free.pop()?;
        let voice = VoiceId { index, generation: self.generations[usize::from(index)] };
        match self.commands.push(Command::Play { voice, sound: sound.clone(), params, looping, start_frame }) {
            Ok(()) => Some(voice),
            Err(_) => {
                self.free.push(index);
                None
            }
        }
    }

    /// Replaces a voice's gain, pitch, pan and position.
    pub fn set(&mut self, voice: VoiceId, params: VoiceParams) -> Result<(), QueueFull> {
        self.send(Command::Set { voice, params })
    }

    /// Fades a voice out over `fade` seconds and ends it.
    pub fn stop(&mut self, voice: VoiceId, fade: f32) -> Result<(), QueueFull> {
        self.send(Command::Stop { voice, fade })
    }

    pub fn listener(&mut self, listener: Listener) -> Result<(), QueueFull> {
        self.send(Command::Listener(listener))
    }

    pub fn master_gain(&mut self, gain: f32) -> Result<(), QueueFull> {
        self.send(Command::MasterGain(gain))
    }

    /// Sets the cab path: voices with [`VoiceParams::cab`] are summed, the sum runs through each of the three
    /// filters, and the three results are added to the output. Starts as `[PASS, OFF, OFF]` (no change).
    pub fn cab_paths(&mut self, paths: [Filter; 3]) -> Result<(), QueueFull> {
        self.send(Command::CabPaths(paths))
    }

    /// Sets the EQ of event group `group` (1..=[`EVENT_GROUPS`]); voices with [`VoiceParams::group`] set to it run through it.
    pub fn group_eq(&mut self, group: u8, filter: Filter) -> Result<(), QueueFull> {
        self.send(Command::GroupEq(group, filter))
    }

    fn send(&mut self, c: Command) -> Result<(), QueueFull> {
        self.commands.push(c).map_err(|_| QueueFull)
    }

    /// Takes back the voices that ended since the last call: their slots become
    /// free and their sounds are released here. Call once per frame. Returns
    /// how many ended.
    pub fn collect(&mut self) -> usize {
        let mut n = 0;
        while let Ok(Event::Finished { voice, sound }) = self.events.pop() {
            let i = usize::from(voice.index);
            self.generations[i] = self.generations[i].wrapping_add(1);
            self.free.push(voice.index);
            drop(sound);
            n += 1;
        }
        n
    }

    /// True while `voice` has not been collected as ended.
    pub fn is_live(&self, voice: VoiceId) -> bool {
        self.generations[usize::from(voice.index)] == voice.generation
    }
}

struct Voice {
    /// `Some` while the slot is in use.
    sound: Option<Arc<Sound>>,
    id: VoiceId,
    params: VoiceParams,
    looping: bool,
    /// Read position in the sound, frames.
    position: f64,
    /// The read position has passed the loop end at least once.
    wrapped: bool,
    /// False until the first block: the first block starts at its targets.
    started: bool,
    /// Left and right gain and frames-per-output-frame at the end of the last block.
    gain: [f32; 2],
    step: f32,
    /// 1 while playing; falls to 0 after a stop.
    fade: f32,
    /// Fade change per output frame (0 while playing).
    fade_step: f32,
    /// Ended; waiting for room in the event ring.
    done: bool,
    /// Virtual: silent in the mix, position still advancing (VL-3, VL-4).
    virt: bool,
}

impl Voice {
    fn empty() -> Voice {
        Voice {
            sound: None,
            id: VoiceId { index: 0, generation: u32::MAX },
            params: VoiceParams::default(),
            looping: false,
            position: 0.0,
            wrapped: false,
            started: false,
            gain: [0.0; 2],
            step: 1.0,
            fade: 1.0,
            fade_step: 0.0,
            done: false,
            virt: false,
        }
    }
}

/// The audio thread's side.
pub struct Mixer {
    commands: Consumer<Command>,
    events: Producer<Event>,
    voices: Box<[Voice]>,
    /// Scratch for choosing the real voices: (priority and audibility key, slot). Never grows.
    rank: Vec<(u64, u16)>,
    listener: Listener,
    master: f32,
    master_now: f32,
    limiter: Limiter,
    stats: Arc<Stats>,
    rate: u32,
    /// The cab path (`Handle::cab_paths`), its filter memory and the block its voices are summed into.
    cab_paths: [Filter; 3],
    cab_state: [FilterState; 3],
    cab_block: Box<[f32]>,
    /// Per event group: the EQ, its memory for the cab and the direct sum, and the two blocks the voices are summed into.
    group_eq: [Filter; EVENT_GROUPS],
    group_state: [[FilterState; 2]; EVENT_GROUPS],
    group_block: [[Box<[f32]>; 2]; EVENT_GROUPS],
}

/// The Tracy zone of [`Mixer::render`]. Its record is made on first use, which
/// allocates once, so [`new`] asks for it before the audio thread ever does.
fn mix_zone() -> &'static tracy_client::SpanLocation {
    tracy_client::span_location!("audio mix")
}

/// Makes a mixer and the handle that feeds it. Allocates everything both will ever need.
pub fn new(config: Config) -> (Handle, Mixer) {
    assert!(config.rate > 0);
    mix_zone();
    let (command_tx, command_rx) = RingBuffer::new(config.queue.max(16));
    // Every voice can end in the same block, and each sends one event.
    let (event_tx, event_rx) = RingBuffer::new(MAX_VOICES * 2);
    let stats = Arc::new(Stats::default());
    stats.limiter_gain.store(1.0f32.to_bits(), Ordering::Relaxed);
    let handle = Handle {
        commands: command_tx,
        events: event_rx,
        free: (0..MAX_VOICES as u16).rev().collect(),
        generations: vec![0; MAX_VOICES].into_boxed_slice(),
        stats: stats.clone(),
        rate: config.rate,
    };
    let mixer = Mixer {
        commands: command_rx,
        events: event_tx,
        voices: (0..MAX_VOICES).map(|_| Voice::empty()).collect(),
        rank: Vec::with_capacity(MAX_VOICES),
        listener: Listener::default(),
        master: 1.0,
        master_now: 1.0,
        limiter: Limiter::new(config.rate, config.ceiling),
        stats,
        rate: config.rate,
        cab_paths: [Filter::PASS, Filter::OFF, Filter::OFF],
        cab_state: [[[0.0; 4]; FILTER_SECTIONS]; 3],
        cab_block: vec![0.0; BLOCK * 2].into_boxed_slice(),
        group_eq: [Filter::PASS; EVENT_GROUPS],
        group_state: [[[[0.0; 4]; FILTER_SECTIONS]; 2]; EVENT_GROUPS],
        group_block: std::array::from_fn(|_| std::array::from_fn(|_| vec![0.0; BLOCK * 2].into_boxed_slice())),
    };
    (handle, mixer)
}

/// Left and right gain of a centre-panned mono source at gain 1: equal power.
pub const CENTRE: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Equal-power pan: `pan` -1 is all left, +1 all right; the two squares add to 1.
pub fn pan_gains(pan: f32) -> [f32; 2] {
    let a = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    [a.cos(), a.sin()]
}

/// What a position does to a voice: (level, pan, pitch factor).
///
/// Level is 1 inside `min_distance` and `min_distance / distance` out to
/// `max_distance`. Pan is the direction to the source projected on the
/// listener's right. The pitch factor is the Doppler shift
/// `(c + listener speed toward the source) / (c + source speed away from the listener)`.
pub fn spatialize(listener: &Listener, s: &Spatial) -> (f32, f32, f32) {
    let d = [(s.position[0] - listener.position[0]) as f32, (s.position[1] - listener.position[1]) as f32, (s.position[2] - listener.position[2]) as f32];
    let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let min = s.min_distance.max(1e-3);
    let level = min / dist.clamp(min, s.max_distance.max(min));
    if dist < 1e-4 {
        return (level, 0.0, 1.0);
    }
    let n = [d[0] / dist, d[1] / dist, d[2] / dist];
    let dot = |a: &[f32; 3], b: &[f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let pan = dot(&n, &listener.right).clamp(-1.0, 1.0);
    // Speeds along the line are capped below the speed of sound.
    let cap = SPEED_OF_SOUND * 0.9;
    let toward = dot(&listener.velocity, &n).clamp(-cap, cap);
    let away = dot(&s.velocity, &n).clamp(-cap, cap);
    let physical = (SPEED_OF_SOUND + toward) / (SPEED_OF_SOUND + away);
    let pitch = 1.0 + (physical - 1.0) * s.doppler.clamp(0.0, 1.0);
    (level, pan, pitch)
}

/// Four-point, third-order Hermite interpolation (Catmull-Rom) between `b` and `c`.
#[inline]
pub fn hermite(a: f32, b: f32, c: f32, d: f32, t: f32) -> f32 {
    let c0 = b;
    let c1 = 0.5 * (c - a);
    let c2 = a - 2.5 * b + 2.0 * c - 0.5 * d;
    let c3 = 0.5 * (d - a) + 1.5 * (b - c);
    ((c3 * t + c2) * t + c1) * t + c0
}

impl Mixer {
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Frames the limiter holds back (its look-ahead).
    pub fn latency_frames(&self) -> usize {
        self.limiter.delay()
    }

    fn apply(&mut self, c: Command) {
        match c {
            Command::Play { voice, sound, params, looping, start_frame } => {
                let v = &mut self.voices[usize::from(voice.index) % MAX_VOICES];
                if v.sound.is_some() || sound.frames() == 0 {
                    // The slot is still held (never by a correct Handle) or there is
                    // nothing to play: hand the sound straight back.
                    let _ = self.events.push(Event::Finished { voice, sound }).map_err(std::mem::forget);
                    return;
                }
                *v = Voice { sound: Some(sound), id: voice, params, looping, position: f64::from(start_frame), ..Voice::empty() };
            }
            Command::Set { voice, params } => {
                let v = &mut self.voices[usize::from(voice.index) % MAX_VOICES];
                if v.sound.is_some() && v.id == voice {
                    v.params = params;
                }
            }
            Command::Stop { voice, fade } => {
                let v = &mut self.voices[usize::from(voice.index) % MAX_VOICES];
                if v.sound.is_some() && v.id == voice && v.fade_step == 0.0 {
                    let frames = (fade.max(0.0) * self.rate as f32).max(1.0);
                    v.fade_step = -1.0 / frames;
                }
            }
            Command::Listener(l) => self.listener = l,
            Command::MasterGain(g) => self.master = if g.is_finite() { g.max(0.0) } else { 0.0 },
            Command::CabPaths(p) => self.cab_paths = p,
            Command::GroupEq(g, f) => {
                if let Some(slot) = usize::from(g).checked_sub(1).and_then(|i| self.group_eq.get_mut(i)) {
                    *slot = f;
                }
            }
        }
    }

    /// Chooses which voices are real for this call. VL-3: under the threshold a voice is virtual. VL-4: when more
    /// than [`REAL_VOICES`] remain, the lowest priority number wins, then the highest audibility; the others are
    /// virtual (not dropped) and come back when a real voice frees up. No allocation.
    fn assign_real(&mut self) {
        self.rank.clear();
        for (i, v) in self.voices.iter_mut().enumerate() {
            v.virt = false;
            if v.sound.is_none() || v.done {
                continue;
            }
            let a = audibility(v, &self.listener);
            if a < VIRTUAL_THRESHOLD {
                v.virt = true;
            } else {
                // Audibility is positive, so its bits order like the number; inverted, loud sorts first.
                let key = (u64::from(v.params.priority) << 32) | u64::from(!a.to_bits());
                self.rank.push((key, i as u16));
            }
        }
        if self.rank.len() > REAL_VOICES {
            self.rank.select_nth_unstable(REAL_VOICES);
            for &(_, i) in &self.rank[REAL_VOICES..] {
                self.voices[usize::from(i)].virt = true;
            }
        }
    }

    /// Fills `out` (interleaved stereo, `out.len() / 2` frames). Never
    /// allocates, locks or blocks.
    pub fn render(&mut self, out: &mut [f32]) {
        let _zone = tracy_client::Client::running().map(|c| c.span(mix_zone(), 0));
        let mut applied = 0u64;
        while let Ok(c) = self.commands.pop() {
            self.apply(c);
            applied += 1;
        }
        let out = &mut out[..];
        let frames = out.len() / 2;
        out.fill(0.0);
        self.assign_real();
        let mut active = 0u32;
        let mut done_at = 0;
        while done_at < frames {
            let n = BLOCK.min(frames - done_at);
            let block = &mut out[done_at * 2..(done_at + n) * 2];
            active = 0;
            let cab = &mut self.cab_block[..n * 2];
            cab.fill(0.0);
            for gb in self.group_block.iter_mut() {
                gb[0][..n * 2].fill(0.0);
                gb[1][..n * 2].fill(0.0);
            }
            for v in self.voices.iter_mut() {
                if v.sound.is_some() && !v.done {
                    active += u32::from(!v.virt);
                    let group = usize::from(v.params.group).checked_sub(1).filter(|g| *g < EVENT_GROUPS);
                    if let Some(g) = group {
                        let dst = &mut self.group_block[g][usize::from(!v.params.cab)][..n * 2];
                        mix_voice(v, &self.listener, self.rate, dst);
                    } else if v.params.cab {
                        mix_voice(v, &self.listener, self.rate, cab);
                    } else {
                        mix_voice(v, &self.listener, self.rate, block);
                    }
                }
            }
            // Event groups: each group's EQ runs on its summed voices (also on silence, so the memory decays), and the
            // result joins the cab sum or the direct sum.
            for g in 0..EVENT_GROUPS {
                for (k, dst) in [(0usize, &mut *cab), (1usize, &mut *block)] {
                    let f = &self.group_eq[g];
                    let z = &mut self.group_state[g][k];
                    for (o, i) in dst.chunks_exact_mut(2).zip(self.group_block[g][k][..n * 2].chunks_exact(2)) {
                        let (l, r) = run_filter(f, z, i[0], i[1]);
                        o[0] += l;
                        o[1] += r;
                    }
                }
            }
            // The cab path: each filter runs on the summed cab voices, also on silence, so its memory decays the
            // same way whether or not a cab voice plays.
            for (f, z) in self.cab_paths.iter().zip(self.cab_state.iter_mut()) {
                if f.gain == 0.0 {
                    continue;
                }
                for (o, i) in block.chunks_exact_mut(2).zip(cab.chunks_exact(2)) {
                    let (l, r) = run_filter(f, z, i[0], i[1]);
                    o[0] += l;
                    o[1] += r;
                }
            }
            // Master gain, ramped the same way.
            let (g0, g1) = (self.master_now, self.master);
            if g0 != 1.0 || g1 != 1.0 {
                let dg = (g1 - g0) / n as f32;
                for (i, f) in block.chunks_exact_mut(2).enumerate() {
                    let g = g0 + dg * (i + 1) as f32;
                    f[0] *= g;
                    f[1] *= g;
                }
            }
            self.master_now = g1;
            done_at += n;
        }
        // Ended voices go back to the game thread; one that does not fit waits.
        for v in self.voices.iter_mut() {
            if v.done
                && let Some(sound) = v.sound.take()
                    && let Err(rtrb::PushError::Full(Event::Finished { sound, .. })) = self.events.push(Event::Finished { voice: v.id, sound }) {
                        v.sound = Some(sound);
                    }
        }
        let floor = self.limiter.process(out);
        let mut peak = 0.0f32;
        for s in out.iter() {
            peak = peak.max(s.abs());
        }
        self.stats.frames.fetch_add(frames as u64, Ordering::Relaxed);
        self.stats.voices.store(active, Ordering::Relaxed);
        self.stats.peak.store(peak.to_bits(), Ordering::Relaxed);
        self.stats.limiter_gain.store(floor.to_bits(), Ordering::Relaxed);
        self.stats.commands.fetch_add(applied, Ordering::Relaxed);
    }
}

/// What a voice would sound like: its gain after distance roll-off and any fade.
fn audibility(v: &Voice, listener: &Listener) -> f32 {
    let p = &v.params;
    let gain = if p.gain.is_finite() { p.gain.max(0.0) } else { 0.0 };
    let level = p.spatial.as_ref().map_or(1.0, |s| spatialize(listener, s).0);
    gain * level * v.fade
}

/// Adds one block of one voice to `block` (interleaved stereo).
fn mix_voice(v: &mut Voice, listener: &Listener, out_rate: u32, block: &mut [f32]) {
    let Some(sound) = v.sound.as_deref() else { return };
    let n = block.len() / 2;
    let stereo = sound.channels == 2;
    let p = &v.params;
    let gain = if p.gain.is_finite() { p.gain.max(0.0) } else { 0.0 };
    let pitch = if p.pitch.is_finite() { p.pitch } else { 1.0 };

    // Targets for the end of this block.
    let (mut target, doppler, fold) = match &p.spatial {
        Some(s) => {
            let (level, pan, shift) = spatialize(listener, s);
            let g = pan_gains(pan);
            ([g[0] * gain * level, g[1] * gain * level], shift, stereo)
        }
        None if stereo => ([gain, gain], 1.0, false),
        None => {
            let g = pan_gains(p.pan);
            ([g[0] * gain, g[1] * gain], 1.0, false)
        }
    };
    let step_target = ((pitch * doppler).clamp(PITCH_RANGE.0, PITCH_RANGE.1) * sound.rate as f32 / out_rate as f32).max(1e-6);
    if v.virt {
        target = [0.0; 2];
    }
    let fade0 = v.fade;
    let fade1 = (v.fade + v.fade_step * n as f32).max(0.0);
    target[0] *= fade1;
    target[1] *= fade1;
    if !v.started {
        v.started = true;
        v.gain = [target[0] / fade1.max(1e-9) * fade0, target[1] / fade1.max(1e-9) * fade0];
        v.step = step_target;
    }
    let inv = 1.0 / n as f32;
    let dg = [(target[0] - v.gain[0]) * inv, (target[1] - v.gain[1]) * inv];
    let dstep = (step_target - v.step) * inv;

    let data = &sound.data[..];
    let frames = i64::from(sound.frames());
    let (loop_start, loop_end) = if v.looping {
        let e = i64::from(sound.loop_frames.1).clamp(1, frames);
        (i64::from(sound.loop_frames.0).clamp(0, e - 1), e)
    } else {
        (0, frames)
    };
    let loop_len = (loop_end - loop_start) as f64;
    let looping = v.looping;
    if v.virt && v.gain == [0.0; 2] {
        // A virtual voice costs no mixing: its position moves on, nothing is read or added (VL-4).
        let mut pos = v.position + f64::from(step_target) * n as f64;
        if pos >= loop_end as f64 {
            if looping {
                pos -= loop_len * ((pos - loop_start as f64) / loop_len).floor();
                v.wrapped = true;
            } else {
                v.done = true;
            }
        }
        v.position = pos;
        v.step = step_target;
        v.fade = fade1;
        if v.fade_step < 0.0 && fade1 <= 0.0 {
            v.done = true;
        }
        return;
    }
    let mut wrapped = v.wrapped;
    // One source frame as (left, right); outside the sound it is silence, and
    // around a loop seam it is the frame the loop continues with.
    let fetch = |mut i: i64, wrapped: bool| -> (f32, f32) {
        if looping {
            if i >= loop_end {
                i -= loop_end - loop_start;
            } else if i < loop_start && wrapped {
                i += loop_end - loop_start;
            }
        }
        if i < 0 || i >= frames {
            return (0.0, 0.0);
        }
        let i = i as usize;
        if stereo {
            let (l, r) = (data[i * 2], data[i * 2 + 1]);
            if fold {
                let m = (l + r) * 0.5;
                (m, m)
            } else {
                (l, r)
            }
        } else {
            (data[i], data[i])
        }
    };

    let mut pos = v.position;
    let mut g = v.gain;
    let mut step = v.step;
    let mut ended = false;
    for f in block.chunks_exact_mut(2) {
        g[0] += dg[0];
        g[1] += dg[1];
        step += dstep;
        if pos >= loop_end as f64 {
            if looping {
                pos -= loop_len * ((pos - loop_start as f64) / loop_len).floor();
                wrapped = true;
            } else {
                ended = true;
                break;
            }
        }
        let i = pos.floor();
        let t = (pos - i) as f32;
        let i = i as i64;
        let (a, b, c, d) = (fetch(i - 1, wrapped), fetch(i, wrapped), fetch(i + 1, wrapped), fetch(i + 2, wrapped));
        f[0] += hermite(a.0, b.0, c.0, d.0, t) * g[0];
        f[1] += hermite(a.1, b.1, c.1, d.1, t) * g[1];
        pos += f64::from(step);
    }
    v.position = pos;
    v.wrapped = wrapped;
    v.gain = target;
    v.step = step_target;
    v.fade = fade1;
    if ended || (v.fade_step < 0.0 && fade1 <= 0.0) {
        v.done = true;
    }
}
