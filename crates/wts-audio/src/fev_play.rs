//! Plays one event read by [`crate::fev`] on the mixer: which samples sound,
//! and at what gain and pitch, for the current parameter values and timeline
//! position. Everything is laid out when the instance is made; [`EventInstance::advance`]
//! and [`EventInstance::apply`] do not allocate.
//!
//! What is applied, and how sure each rule is, is in `docs/audio-bank-format.md`
//! ("How an event is played"). Not applied: effects, modulators, 3D placement
//! (the caller places the voices), the mixer buses above the event.

use std::sync::Arc;

use anyhow::{Result, bail};

use crate::fev::{EFFECT_THREE_EQ, Bank, Curve, Event, Guid, InstrumentKind, Mapping, autopitch_factor, db_to_gain, eval_curve};
use crate::mixer::{Handle, Sound, VoiceId, VoiceParams};

/// Timeline positions are in samples at this rate.
pub const TIMELINE_RATE: f64 = 48_000.0;
/// Mapped volume at or below this is silence (the bottom of the fader table).
const SILENT_DB: f32 = -79.9;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Driver {
    Timeline,
    Parameter(usize),
}

/// One automation curve acting on a property.
#[derive(Debug, Clone)]
struct Auto {
    driver: Driver,
    curve: Curve,
    mapping: Option<Mapping>,
}

#[derive(Debug, Clone, Copy)]
struct Test {
    parameter: usize,
    min: f32,
    max: f32,
    max_exclusive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Trigger {
    /// On a parameter sheet: sounds while its conditions hold.
    Sheet,
    /// On the timeline: starts when the cursor reaches `start`.
    Timeline { start: u32, length: u32 },
}

#[derive(Debug, Clone, Copy)]
struct AutoPitch {
    parameter: usize,
    root: f32,
    at_min: f32,
}

/// One instrument of the event, resolved.
#[derive(Clone)]
struct Player {
    /// The samples it may play: one for a wave instrument, the playlist for a multi instrument.
    sounds: Vec<(u32, Arc<Sound>, f32)>,
    /// A multi instrument's playlist: each entry's play percentage and its index in `sounds` (None: an entry that
    /// plays nothing, such as a silence instrument or a sample that did not load). Empty for a wave instrument.
    pick: Vec<(f32, Option<usize>)>,
    looping: bool,
    gain_db: f32,
    pitch_semitones: f32,
    autopitch: Option<AutoPitch>,
    tests: Vec<Test>,
    fades: Vec<Auto>,
    volume: Vec<Auto>,
    pitch: Vec<Auto>,
    track: Option<usize>,
    trigger: Trigger,
    /// A command instrument that ends the event when the cursor reaches it.
    stops_event: bool,
    // State.
    voice: Option<VoiceId>,
    active: bool,
    start_now: bool,
    /// A one-shot on a parameter sheet that has played out; it plays again after its conditions stop holding.
    spent: bool,
    choice: usize,
    gain: f32,
    rate: f32,
}

#[derive(Clone)]
struct Track {
    volume_db: f32,
    volume: Vec<Auto>,
    gain: f32,
}

#[derive(Clone)]
struct Param {
    guid: Guid,
    name: String,
    min: f32,
    max: f32,
    value: f32,
}

#[derive(Clone)]
struct Jump {
    /// Where the cursor must be for the jump to be taken.
    at: u32,
    /// Where it lands: the start of the region the transition belongs to.
    to: u32,
    tests: Vec<Test>,
}

/// What one instrument is doing after [`EventInstance::advance`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sounding {
    /// FSB5 sample index.
    pub sample: u32,
    /// Linear gain, with the track and master track included.
    pub gain: f32,
    /// Playback speed factor.
    pub pitch: f32,
}

#[derive(Clone)]
pub struct EventInstance {
    params: Vec<Param>,
    players: Vec<Player>,
    tracks: Vec<Track>,
    master: Track,
    jumps: Vec<Jump>,
    cursor: f64,
    finished: bool,
    seed: u64,
    pub min_distance: f32,
    pub max_distance: f32,
    /// The spatializer's roll-off type (FMOD numbering: 0 linear-squared, 3 inverse-tapered) read from the event's 3D panner, else 3; the distances stay the event header's (`sound-rules` E6-4, E6-7: FMOD takes only the type from the panner).
    pub rolloff: u32,
    /// The event's three-band EQ (FMOD effect 28) automation, low, mid, high (properties 1000 to 1002), in dB. Empty when
    /// the event carries no such EQ. The group number its voices play in ([`VoiceParams::group`]) is the caller's.
    eq: [Vec<Auto>; 3],
}

fn eval_mapping(m: &Mapping, x: f32) -> f32 {
    let Some(first) = m.points.first() else { return x };
    if x <= first.0 {
        return first.1;
    }
    for w in m.points.windows(2) {
        if x <= w[1].0 {
            let span = w[1].0 - w[0].0;
            return if span > 0.0 { w[0].1 + (w[1].1 - w[0].1) * (x - w[0].0) / span } else { w[1].1 };
        }
    }
    m.points.last().unwrap().1
}

impl EventInstance {
    /// Lays the event out for playing. `sound` returns the decoded sample with
    /// the given FSB5 index of the same bank; instruments whose sample it does
    /// not return are left silent.
    pub fn new(bank: &Bank, event: &Event, sound: &mut dyn FnMut(u32) -> Option<Arc<Sound>>) -> Result<EventInstance> {
        let Some(timeline) = bank.timelines.get(&event.timeline) else { bail!("the event's timeline is not in the bank") };
        let mut params: Vec<Param> = Vec::new();
        let mut param = |g: &Guid| -> usize {
            if let Some(i) = params.iter().position(|p| p.guid == *g) {
                return i;
            }
            let p = bank.parameters.get(g);
            params.push(Param {
                guid: *g,
                name: p.map(|p| p.name.clone()).unwrap_or_default(),
                min: p.map_or(0.0, |p| p.min),
                max: p.map_or(1.0, |p| p.max),
                value: p.map_or(0.0, |p| p.default),
            });
            params.len() - 1
        };
        // Which driver each controller has: the timeline or the sheet that lists it.
        let mut drivers: Vec<(Guid, Driver)> = timeline.controllers.iter().map(|c| (*c, Driver::Timeline)).collect();
        let mut sheet_instruments: Vec<Guid> = Vec::new();
        for l in &event.layouts {
            let Some(l) = bank.layouts.get(l) else { continue };
            let p = param(&l.parameter);
            drivers.extend(l.controllers.iter().map(|c| (*c, Driver::Parameter(p))));
            sheet_instruments.extend(l.instruments.iter().copied());
        }
        // Automation on `property` of `target`, with the mapping its PROP names.
        let autos = |target: &Guid, property: u32, mapping: Option<Guid>| -> Vec<Auto> {
            drivers
                .iter()
                .filter_map(|(c, driver)| {
                    let c = bank.controllers.get(c)?;
                    (c.target == *target && c.property == property).then_some(())?;
                    Some(Auto { driver: *driver, curve: bank.curves.get(&c.curve)?.clone(), mapping: mapping.and_then(|m| bank.mappings.get(&m).cloned()) })
                })
                .collect()
        };
        let track_of = |g: &Guid| -> Track {
            let bus = bank.buses.get(g);
            let map = bus.and_then(|b| b.properties.iter().find(|p| p.id == 0)).map(|p| p.mapping);
            Track { volume_db: bus.map_or(0.0, |b| b.volume_db), volume: autos(g, 0, map), gain: 1.0 }
        };
        let tracks: Vec<Track> = event.tracks.iter().map(track_of).collect();
        let master = track_of(&event.master_bus);

        let tests_of = |conds: &[crate::fev::Condition], param: &mut dyn FnMut(&Guid) -> usize| -> Vec<Test> {
            conds.iter().map(|c| Test { parameter: param(&c.parameter), min: c.min, max: c.max, max_exclusive: c.flags & 0x200 != 0 }).collect()
        };

        let mut players = Vec::new();
        let placed = timeline.boxes.iter().map(|b| (b.instrument, Trigger::Timeline { start: b.start, length: b.length })).chain(sheet_instruments.iter().map(|g| (*g, Trigger::Sheet)));
        for (g, trigger) in placed {
            let Some(ins) = bank.instruments.get(&g) else { continue };
            let b = &ins.body;
            let mut sounds = Vec::new();
            let mut pick = Vec::new();
            let mut stops_event = false;
            match &ins.kind {
                InstrumentKind::Wave { .. } => {
                    if let Some(i) = bank.sample_of(&g)
                        && let Some(s) = sound(i)
                    {
                        sounds.push((i, s, 0.0));
                    }
                }
                InstrumentKind::Multi { entries, .. } => {
                    for (e, percent) in entries {
                        let at = if let Some(i) = bank.sample_of(e)
                            && let Some(s) = sound(i)
                        {
                            sounds.push((i, s, bank.instruments.get(e).map_or(0.0, |x| x.body.volume_db)));
                            Some(sounds.len() - 1)
                        } else {
                            None
                        };
                        pick.push((*percent, at));
                    }
                }
                InstrumentKind::Command { kind: 0, target } if *target == event.guid => stops_event = true,
                _ => {}
            }
            let prop = |id: u32| ins.properties.iter().find(|p| p.id == id).map(|p| p.mapping);
            players.push(Player {
                sounds,
                pick,
                looping: b.loop_count == -1,
                gain_db: b.volume_db,
                pitch_semitones: b.pitch_semitones,
                autopitch: (!b.autopitch_parameter.is_zero()).then(|| AutoPitch { parameter: param(&b.autopitch_parameter), root: b.autopitch_root, at_min: b.autopitch_at_min }),
                tests: tests_of(&b.conditions, &mut param),
                fades: autos(&g, 4, prop(4)),
                volume: autos(&g, 0, prop(0)),
                pitch: autos(&g, 1, prop(1)),
                track: event.tracks.iter().position(|t| *t == b.routing.output),
                trigger,
                stops_event,
                voice: None,
                active: false,
                start_now: false,
                spent: false,
                choice: 0,
                gain: 0.0,
                rate: 1.0,
            });
        }
        let mut jumps = Vec::new();
        for t in &timeline.transitions {
            let Some(region) = timeline.regions.iter().find(|r| r.guid == t.region) else { continue };
            jumps.push(Jump { at: t.destination[0], to: region.start, tests: tests_of(&t.conditions, &mut param) });
        }
        jumps.sort_by_key(|j| j.at);
        let mut eq: [Vec<Auto>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for g in event.tracks.iter().chain([&event.master_bus]) {
            if let Some(bu) = bank.buses.get(g) {
                for fx in bu.pre_effects.iter().chain(&bu.effect_chain) {
                    if bank.effects.get(fx) == Some(&EFFECT_THREE_EQ) {
                        for (i, band) in eq.iter_mut().enumerate() {
                            band.extend(autos(fx, 1000 + i as u32, None));
                        }
                    }
                }
            }
        }
        let rolloff = bank.spatializer(event).map_or(3, |s| s.rolloff);
        Ok(EventInstance { params, players, tracks, master, jumps, eq, cursor: 0.0, finished: false, seed: 0x9e37_79b9_7f4a_7c15, min_distance: event.min_distance, max_distance: event.max_distance, rolloff })
    }

    /// Sets a parameter by its name inside the event (`rpm`, `load`, `play`, ...). False when the event has no such parameter.
    pub fn set_parameter(&mut self, name: &str, value: f32) -> bool {
        let mut any = false;
        for p in self.params.iter_mut().filter(|p| p.name == name) {
            p.value = value.clamp(p.min.min(p.max), p.max.max(p.min));
            any = true;
        }
        any
    }

    /// The event's three-band EQ gains (low, mid, high dB) for the current parameters, or None when the event has no
    /// automated EQ. The curves are the bank's; the angle parameter ("Event Cone Angle") is the caller's to set.
    pub fn eq_db(&self) -> Option<[f32; 3]> {
        if self.eq.iter().all(|b| b.is_empty()) {
            return None;
        }
        let mut out = [0.0f32; 3];
        for (o, band) in out.iter_mut().zip(&self.eq) {
            *o = band.iter().map(|a| Self::auto(&self.params, self.cursor, a)).sum();
        }
        Some(out)
    }

    /// The parameters the event reads: name, min, max, current value.
    pub fn parameters(&self) -> impl Iterator<Item = (&str, f32, f32, f32)> {
        self.params.iter().map(|p| (p.name.as_str(), p.min, p.max, p.value))
    }

    /// Timeline position in samples at 48 kHz.
    pub fn cursor(&self) -> f64 {
        self.cursor
    }

    /// True once a command on the timeline has ended the event.
    pub fn finished(&self) -> bool {
        self.finished
    }

    fn holds(params: &[Param], tests: &[Test]) -> bool {
        tests.iter().all(|t| {
            let v = params[t.parameter].value;
            v >= t.min && (v < t.max || (v <= t.max && !t.max_exclusive))
        })
    }

    fn auto(params: &[Param], cursor: f64, a: &Auto) -> f32 {
        let y = match a.driver {
            Driver::Timeline => eval_curve(&a.curve, cursor as f32, true),
            Driver::Parameter(p) => eval_curve(&a.curve, params[p].value, false),
        };
        a.mapping.as_ref().map_or(y, |m| eval_mapping(m, y))
    }

    fn track_gain(params: &[Param], cursor: f64, t: &Track) -> f32 {
        let db = t.volume.iter().fold(t.volume_db, |db, a| db + Self::auto(params, cursor, a));
        if db <= SILENT_DB { 0.0 } else { db_to_gain(db) }
    }

    /// Moves the timeline on by `seconds` and works out what every instrument should be doing.
    pub fn advance(&mut self, seconds: f32) {
        if self.finished {
            return;
        }
        // Timeline: walk to the new position, taking jumps whose tests hold on the way.
        let mut from = self.cursor;
        let mut left = f64::from(seconds.max(0.0)) * TIMELINE_RATE;
        for _ in 0..8 {
            let to = from + left;
            let jump = self.jumps.iter().find(|j| f64::from(j.at) >= from && f64::from(j.at) < to && j.to != j.at && Self::holds(&self.params, &j.tests));
            let stop = jump.map_or(to, |j| f64::from(j.at));
            for p in &mut self.players {
                if let Trigger::Timeline { start, .. } = p.trigger {
                    let s = f64::from(start);
                    if s >= from && (s < stop || (jump.is_none() && s < to)) {
                        if p.stops_event {
                            self.finished = true;
                        }
                        p.start_now = true;
                    }
                }
            }
            match jump {
                Some(j) => {
                    left = to - f64::from(j.at);
                    from = f64::from(j.to);
                }
                None => {
                    from = to;
                    break;
                }
            }
        }
        self.cursor = from;
        for t in &mut self.tracks {
            t.gain = Self::track_gain(&self.params, self.cursor, t);
        }
        self.master.gain = Self::track_gain(&self.params, self.cursor, &self.master);
        for p in &mut self.players {
            let inside = match p.trigger {
                Trigger::Sheet => true,
                Trigger::Timeline { start, length } => self.cursor >= f64::from(start) && self.cursor < f64::from(start) + f64::from(length),
            };
            let was = p.active;
            let holds = Self::holds(&self.params, &p.tests);
            if !holds {
                p.spent = false;
            }
            p.active = !self.finished
                && holds
                && match p.trigger {
                    Trigger::Sheet => p.looping || !p.spent,
                    // A looping instrument sounds while the cursor is on it; a one-shot plays out once started.
                    Trigger::Timeline { .. } => if p.looping { inside } else { was || p.start_now },
                };
            if matches!(p.trigger, Trigger::Sheet) {
                p.start_now = p.active && !was;
            } else if !p.active {
                p.start_now = false;
            }
            if p.start_now && !p.pick.is_empty() {
                self.seed ^= self.seed << 13;
                self.seed ^= self.seed >> 7;
                self.seed ^= self.seed << 17;
                p.choice = pick_entry(&p.pick, (self.seed >> 40) as f32 / (1u64 << 24) as f32);
            }
            let entry_db = p.sounds.get(p.choice).map_or(0.0, |s| s.2);
            let db = p.volume.iter().fold(p.gain_db + entry_db, |db, a| db + Self::auto(&self.params, self.cursor, a));
            let fade = p.fades.iter().fold(1.0f32, |f, a| f * Self::auto(&self.params, self.cursor, a).clamp(0.0, 1.0));
            let track = p.track.map_or(1.0, |t| self.tracks[t].gain);
            p.gain = if db <= SILENT_DB { 0.0 } else { db_to_gain(db) * fade * track * self.master.gain };
            let semis = p.pitch.iter().fold(p.pitch_semitones, |s, a| s + Self::auto(&self.params, self.cursor, a));
            let auto = p.autopitch.map_or(1.0, |a| autopitch_factor(a.root, a.at_min, self.params[a.parameter].min, self.params[a.parameter].value));
            p.rate = (2f32.powf(semis / 12.0) * auto).max(0.0);
        }
    }

    /// The instruments that sound after the last [`EventInstance::advance`].
    pub fn sounding(&self) -> impl Iterator<Item = Sounding> + '_ {
        self.players.iter().filter(|p| p.active).filter_map(|p| p.sounds.get(p.choice).map(|s| Sounding { sample: s.0, gain: p.gain, pitch: p.rate }))
    }

    /// Sends the state worked out by `advance` to the mixer. `place` turns a
    /// gain and pitch into voice parameters (pan or 3D position are the caller's).
    pub fn apply(&mut self, audio: &mut Handle, place: &dyn Fn(f32, f32) -> VoiceParams) {
        for p in &mut self.players {
            if let Some(v) = p.voice
                && !audio.is_live(v)
            {
                p.voice = None;
                if !p.looping {
                    p.spent = true;
                    p.active = false;
                }
            }
            if !p.active {
                if let Some(v) = p.voice.take() {
                    audio.stop(v, 0.01).ok();
                }
                p.start_now = false;
                continue;
            }
            let params = place(p.gain, p.rate.max(1.0 / 64.0));
            if p.start_now {
                p.start_now = false;
                if let Some(v) = p.voice.take() {
                    audio.stop(v, 0.01).ok();
                }
                if let Some((_, s, _)) = p.sounds.get(p.choice) {
                    p.voice = audio.play(s, params, p.looping);
                }
            } else if let Some(v) = p.voice {
                audio.set(v, params).ok();
            }
        }
    }

    /// A copy with its own random stream (stream `k` of the same event), for the rig's further instances of one event.
    pub fn reseeded(&self, k: u64) -> EventInstance {
        let mut c = self.clone();
        c.seed ^= 0xd1b5_4a32_d192_ed03u64.wrapping_mul(k + 1);
        c
    }

    /// Debug: (sample id, gain, rate) of every active player.
    pub fn layer_dump(&self) -> Vec<(u32, f32, f32)> {
        self.players.iter().filter(|p| p.active).map(|p| (p.sounds.get(p.choice).map_or(0, |s| s.0), p.gain, p.rate)).collect()
    }

    /// Starts the instance again from the top of its timeline, as FMOD's start on a stopped instance does. Voices
    /// still sounding are stopped by the next [`EventInstance::apply`] (their players are no longer active).
    pub fn restart(&mut self) {
        self.cursor = 0.0;
        self.finished = false;
        for p in &mut self.players {
            p.active = false;
            p.spent = false;
            p.start_now = false;
        }
    }

    /// A silent event with no instruments, for tests that check which instance is stopped or started.
    #[cfg(test)]
    pub(crate) fn blank() -> EventInstance {
        EventInstance {
            params: Vec::new(),
            players: Vec::new(),
            tracks: Vec::new(),
            master: Track { volume_db: 0.0, volume: Vec::new(), gain: 1.0 },
            jumps: Vec::new(),
            cursor: 0.0,
            finished: false,
            seed: 1,
            min_distance: 4.0,
            max_distance: 55.0,
            rolloff: 3,
            eq: [Vec::new(), Vec::new(), Vec::new()],
        }
    }

    /// Whether [`EventInstance::stop`] ran and no [`EventInstance::restart`] followed.
    #[cfg(test)]
    pub(crate) fn is_stopped(&self) -> bool {
        self.finished
    }

    /// Stops every voice of the event.
    pub fn stop(&mut self, audio: &mut Handle, fade: f32) {
        for p in &mut self.players {
            if let Some(v) = p.voice.take() {
                audio.stop(v, fade).ok();
            }
            p.active = false;
        }
        self.finished = true;
    }
}

/// Reads a bank file's event data and sample table and lays out the event with
/// the given path (`event:/engine/engine`), decoding only the samples the event
/// uses. `guids` is the text of the `.bank.guids` file that names the events.
pub fn load_event(bank_bytes: &[u8], guids: &str, path: &str) -> Result<(Bank, EventInstance)> {
    let mut bank = Bank::parse(bank_bytes)?;
    bank.apply_guids(guids);
    let Some(event) = bank.event_by_path(path).cloned() else { bail!("no event {path} in the bank") };
    let image = crate::fsb5::bank_fsb5(bank_bytes)?.into_iter().next();
    let fsb = match &image {
        Some(r) => Some(crate::fsb5::Fsb5::parse(&bank_bytes[r.clone()])?),
        None => None,
    };
    let mut sound = |i: u32| -> Option<Arc<Sound>> {
        let (r, fsb) = (image.as_ref()?, fsb.as_ref()?);
        crate::decode::fsb5_sample(&bank_bytes[r.clone()], fsb, i as usize).ok().map(Arc::new)
    };
    let instance = EventInstance::new(&bank, &event, &mut sound)?;
    Ok((bank, instance))
}

/// sound-complete SC-31: the interior/noise event is silence 100 %.
/// The `sounds` index a multi instrument plays for a draw `u` in 0..1 (`sound-rules` 4, "Interior noise playback
/// rule"): each playlist entry's f32 is its play percentage, so an entry at 0 is never picked and one at 100 always
/// is. Entries that play nothing (silence, a sample not loaded) give `usize::MAX`, which plays no voice. A playlist
/// whose percentages sum to 0 or less falls back to an equal chance per entry. Modes 1 and 2 (random, shuffle; which
/// is which is not decoded) both pick by percentage here; shuffle's no-repeat order is not applied.
fn pick_entry(pick: &[(f32, Option<usize>)], u: f32) -> usize {
    let total: f32 = pick.iter().map(|e| e.0.max(0.0)).sum();
    let at = |i: usize| pick.get(i).and_then(|e| e.1).unwrap_or(usize::MAX);
    if total <= 0.0 {
        return at(((u.clamp(0.0, 1.0) * pick.len() as f32) as usize).min(pick.len().saturating_sub(1)));
    }
    let mut left = u.clamp(0.0, 1.0) * total;
    for (i, e) in pick.iter().enumerate() {
        let w = e.0.max(0.0);
        if w > 0.0 && left < w {
            return at(i);
        }
        left -= w;
    }
    // Rounding at u = 1: the last entry with a share.
    pick.iter().rposition(|e| e.0 > 0.0).map_or(usize::MAX, at)
}

#[cfg(test)]
mod pick_tests {
    use super::pick_entry;

    // sound-complete SC-31
    #[test]
    fn playlist_percentages_decide_the_entry() {
        // interior/noise: silence 100 %, three waves 0 % each: always silence, at any draw.
        let noise = [(100.0, None), (0.0, Some(0)), (0.0, Some(1)), (0.0, Some(2))];
        for u in [0.0, 0.3, 0.999, 1.0] {
            assert_eq!(pick_entry(&noise, u), usize::MAX);
        }
        // Even split stored resolved: 50/50.
        let even = [(50.0, Some(0)), (50.0, Some(1))];
        assert_eq!(pick_entry(&even, 0.25), 0);
        assert_eq!(pick_entry(&even, 0.75), 1);
        assert_eq!(pick_entry(&even, 1.0), 1);
        // Uneven: 80/20, and an entry at 0 between them is skipped.
        let uneven = [(80.0, Some(0)), (0.0, Some(1)), (20.0, Some(2))];
        assert_eq!(pick_entry(&uneven, 0.79), 0);
        assert_eq!(pick_entry(&uneven, 0.81), 2);
        // The one stock playlist that sums to 94: scaled to its own total.
        let short = [(47.0, Some(0)), (47.0, Some(1))];
        assert_eq!(pick_entry(&short, 0.4), 0);
        assert_eq!(pick_entry(&short, 0.6), 1);
    }
}
