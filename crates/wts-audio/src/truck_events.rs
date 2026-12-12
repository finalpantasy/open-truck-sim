//! Plays the game's authored FMOD Studio events (`engine`, `exhaust`, `turbo`,
//! `tires`, and `aero_noise`) scaled by the `master.bank` mixer bus hierarchy
//! and, in the cab view, the truck's window filters ([`crate::cab_eq`]; stock applies no `interior_sound_volume`
//! or `interior_sound_pitch` to them, `sound-rules` 7).
//!
//! Public sources:
//! - FMOD Studio User Manual 2.03 (events, parameters, buses, auto-pitch).
//! - vgmstream `src/meta/fsb5_fev.c` (RIFF/FEV + FSB5 layout).
//! - SCS Modding Wiki (`Documentation/Engine/Sound`).

use std::sync::{Arc, OnceLock};

use crate::decode;
use crate::fev::{Bank, db_to_gain};
use crate::fev_play::EventInstance;
use crate::fsb5::{Fsb5, bank_fsb5};
use crate::cab_eq::{CabUnits, cab_paths};
use crate::mixer::{Filter, Handle, Sound, VoiceParams};
use crate::truck_buses::{cone_angle_deg, listener_rolloff};
use crate::truck_slots::{SlotEvents, SlotProto};
use crate::truck_sound::{Surface, TruckSound, TruckSoundState};
use crate::truck_synth::{OneShots, RealSamples, SynthBank, SynthTruck};

/// sound-complete SC-30: `speed` is the road speed in km/h.
/// Speed conversion: `speed` in `tires.bank` and `noise.bank` is km/h (`0..200`).
const KMH: f32 = 3.6;
/// Speed (km/h) above which the truck counts as rolling for the aero and cab noise (ours: `sound-rules` 3.3 says "a
/// few km/h", not measured).
pub const ROLLING_KMH: f32 = 0.5;

/// audio-mixer MX-15 [code]: the aero events run at `aero_speed` (km/h) >= 3.0 with `s_noise_aero` nonzero. Both noise cvars are at their
/// registration default 1 (the cvars are not read here yet), so the gate is the speed.
pub fn wind_runs(kmh: f32, interior_view: bool) -> bool {
    crate::mixer_bus::aero_runs(kmh, 1, 1, interior_view)
}

/// Selectable layers for offline measurement (`level_compare`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventLayer {
    Engine,
    Tire,
    Wind,
}

/// Bus linear gains loaded from `sound/master/master.bank`.
#[derive(Debug, Clone, Copy)]
pub struct BusGains {
    pub engine: f32,
    pub exhaust: f32,
    pub turbo: f32,
    pub noise: f32,
}

impl Default for BusGains {
    fn default() -> Self {
        Self { engine: 1.0, exhaust: 1.0, turbo: 1.0, noise: 1.0 }
    }
}

/// Events laid out with their samples decoded (on the loader thread), and bus gains: an [`EventTruck`] clones them,
/// so nothing is parsed or decoded on the game thread.
pub struct LoadedEvents {
    /// `engine/engine`, `engine/exhaust`, `engine/turbo` of the truck's bank.
    pub engine: [Option<EventInstance>; 3],
    /// The master x category faders of the player's settings (one-shot buses use them; the engine buses carry them in `buses`).
    pub faders: crate::mixer_bus::Faders,
    /// `asphalt`, `gravel`, `grass`, `rumble` of `tires.bank`.
    pub tires: [Option<EventInstance>; 4],
    /// `noise/aero_noise` of `noise.bank`.
    pub wind: Option<EventInstance>,
    /// The truck's own sound slots ([`crate::truck_slots`]); empty until [`LoadedEvents::with_slots`].
    pub slots: Vec<SlotProto>,
    pub buses: BusGains,
    /// The truck's cab window filters ([`crate::cab_eq`]); flat until [`LoadedEvents::with_slots`].
    pub cab: CabUnits,
}

impl LoadedEvents {
    /// Adds the truck's sound slots (`truck` as the game spells it, `kenworth.w900`) that the one-shot player drives.
    pub fn with_slots(mut self, read: &dyn Fn(&str) -> Option<Vec<u8>>, truck: &str) -> LoadedEvents {
        let refs = crate::truck_slots::resolve(read, truck);
        self.slots = crate::truck_slots::load_slots(read, &refs, crate::truck_slots::ONE_SHOT_SLOTS);
        self.cab = CabUnits::load(read, truck);
        self
    }
}

fn three<const N: usize>(v: Option<Vec<Option<EventInstance>>>) -> [Option<EventInstance>; N] {
    let mut v = v.unwrap_or_default();
    std::array::from_fn(|i| v.get_mut(i).and_then(Option::take))
}

/// Loads event bank bytes and `master.bank` bus gains off-thread.
pub fn load_event_data(read: &dyn Fn(&str) -> Option<Vec<u8>>, truck_bank: &str) -> Option<LoadedEvents> {
    load_event_data_with(read, truck_bank, crate::mixer_bus::Faders::default())
}

/// [`load_event_data`] with the faders the player set (`mixer_bus::Faders::from_config`).
pub fn load_event_data_with(read: &dyn Fn(&str) -> Option<Vec<u8>>, truck_bank: &str, faders: crate::mixer_bus::Faders) -> Option<LoadedEvents> {
    let bank_bytes = read(truck_bank)?;
    let bank_guids = String::from_utf8_lossy(&read(&format!("{truck_bank}.guids"))?).into_owned();
    let tire_bytes = read("sound/tires/tires.bank")?;
    let tire_guids = String::from_utf8_lossy(&read("sound/tires/tires.bank.guids")?).into_owned();
    let noise_bytes = read("sound/truck/noise.bank")?;
    let noise_guids = String::from_utf8_lossy(&read("sound/truck/noise.bank.guids")?).into_owned();
    let engine = three(Some(parse_bank_with_cache(&bank_bytes, &bank_guids, &["event:/engine/engine", "event:/engine/exhaust", "event:/engine/turbo"])?));
    let tires = three(parse_bank_with_cache(&tire_bytes, &tire_guids, &["event:/asphalt", "event:/gravel", "event:/grass", "event:/rumble"]));
    let [wind] = three(parse_bank_with_cache(&noise_bytes, &noise_guids, &["event:/noise/aero_noise"]));

    let mut buses = BusGains::default();
    if let (Some(mb), Some(mg)) = (read("sound/master/master.bank"), read("sound/master/master.bank.guids"))
        && let Ok(mut master) = Bank::parse(&mb)
    {
        master.apply_guids(&String::from_utf8_lossy(&mg));
        if let Some(db) = master.bus_chain_db("bus:/outside/exterior/truck_engine") {
            buses.engine = db_to_gain(db) * faders.engine;
        }
        if let Some(db) = master.bus_chain_db("bus:/outside/exterior/truck_exhaust") {
            buses.exhaust = db_to_gain(db) * faders.exhaust;
        }
        if let Some(db) = master.bus_chain_db("bus:/outside/exterior/truck_turbo") {
            buses.turbo = db_to_gain(db) * faders.turbo;
        }
        if let Some(db) = master.bus_chain_db("bus:/outside/exterior/truck_noise") {
            buses.noise = db_to_gain(db) * faders.noise;
        }
    }
    Some(LoadedEvents { engine, tires, wind, slots: Vec::new(), buses, cab: CabUnits::default(), faders })
}

fn parse_bank_with_cache(bytes: &[u8], guids: &str, paths: &[&str]) -> Option<Vec<Option<EventInstance>>> {
    let mut bank = Bank::parse(bytes).ok()?;
    bank.apply_guids(guids);
    let image = bank_fsb5(bytes).ok()?.into_iter().next()?;
    let fsb = Fsb5::parse(&bytes[image.clone()]).ok()?;
    let mut cache: Vec<Option<Option<Arc<Sound>>>> = vec![None; fsb.samples.len()];
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let inst = bank.event_by_path(p).cloned().and_then(|ev| {
            let mut loader = |i: u32| -> Option<Arc<Sound>> {
                let slot = cache.get_mut(i as usize)?;
                if slot.is_none() {
                    *slot = Some(decode::fsb5_sample(&bytes[image.clone()], &fsb, i as usize).ok().map(Arc::new));
                }
                slot.as_ref().and_then(|s| s.clone())
            };
            EventInstance::new(&bank, &ev, &mut loader).ok()
        });
        out.push(inst);
    }
    Some(out)
}

/// The engine events' `play` (`sound-rules` section 7, `[code]`): the engine sound is on in the states starting and
/// running, and stops by `play` falling. 1 while the starter turns or the engine runs, else 0.
pub fn engine_play(engine_on: bool, cranking: bool) -> f32 {
    if engine_on || cranking { 1.0 } else { 0.0 }
}

/// Whether an engine event instance is running, and the `play` it last had. The bank's engine, exhaust and turbo
/// events hold their loop region while `play` is above 0.1, then play their run-down; the engine and turbo end
/// themselves with a stop command, the exhaust just falls silent past its loop. Each start of the engine (`play`
/// rising from 0) starts the instance again from the top, as a new FMOD start does.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Life {
    pub playing: bool,
    pub last_play: f32,
}

/// One update of [`Life`]: the new state, and whether the instance must restart from the top now.
pub fn life_step(life: Life, play: f32, finished: bool) -> (Life, bool) {
    let rising = play > 0.0 && life.last_play <= 0.0;
    let playing = rising || (life.playing && !finished);
    (Life { playing, last_play: play }, rising)
}

/// RQ-SND-CONE1 (`[data]` curves, `[inferred]` angle): the event's own three-band EQ follows its "Event Cone Angle", the
/// angle between the event's forward vector and the direction to the listener. The filter goes to mixer group `group`
/// and is sent only when a gain changed.
fn cone_eq(audio: &mut Handle, ev: &mut EventInstance, path: &str, listener: [f32; 3], group: u8, sent: &mut Option<[f32; 3]>) {
    // Off by default: the cone angle is [inferred] and moved the cab 4 kHz band away from stock (sound-e4); `OTS_CONE_EQ=1` turns it on.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("OTS_CONE_EQ").map_or(false, |v| v == "1")) {
        return;
    }
    ev.set_parameter("Event Cone Angle", cone_angle_deg(path, listener));
    let Some(db) = ev.eq_db() else { return };
    if sent.is_some_and(|s| s.iter().zip(&db).all(|(a, b)| (a - b).abs() < 0.05)) {
        return;
    }
    // FMOD's three-band EQ has its crossovers at 400 and 4000 Hz by default (`fev::EFFECT_THREE_EQ`).
    let set = crate::cab_eq::EqSet { low_db: db[0], mid_db: db[1], high_db: db[2], low_hz: 400.0, high_hz: 4000.0, ..crate::cab_eq::EqSet::FLAT };
    if audio.group_eq(group, crate::cab_eq::filter(&set, 1.0, audio.rate())).is_ok() {
        *sent = Some(db);
    }
}

/// Drives one engine event for a frame: lifecycle, then advance. False while it is idle (nothing to apply).
fn drive_life(ev: &mut EventInstance, life: &mut Life, play: f32, dt: f32) -> bool {
    let (next, restart) = life_step(*life, play, ev.finished());
    *life = next;
    if restart {
        ev.restart();
    }
    if !life.playing {
        return false;
    }
    ev.set_parameter("play", play);
    ev.advance(dt);
    true
}

/// Real-event truck sound player implementing [`TruckSound`]. Zero heap allocation in `update`.
pub struct EventTruck {
    engine: Option<EventInstance>,
    exhaust: Option<EventInstance>,
    turbo: Option<EventInstance>,
    tire_asphalt: Option<EventInstance>,
    tire_gravel: Option<EventInstance>,
    tire_grass: Option<EventInstance>,
    tire_rumble: Option<EventInstance>,
    wind: Option<EventInstance>,
    /// `sound-rules` 6.2 measured: four `tires/asphalt` instances (one per wheel group) and two aero_noise instances (one per side) run at once; these are the instances beyond the first of each.
    tire_more: Vec<(Surface, EventInstance)>,
    wind_more: Vec<EventInstance>,
    buses: BusGains,
    oneshots: OneShots,
    load: f32,
    /// The smoothed normalized torque the `load` parameter is made from (`sound-rules` section 7).
    torque_smooth: f32,
    /// Fraction of a 60 Hz load step carried to the next update.
    load_step_carry: f32,
    last_throttle: f32,
    cab: f32,
    spool: f32,
    started: bool,
    solo: Option<EventLayer>,
    /// Lifecycle of the engine, exhaust and turbo instances.
    life: [Life; 3],
    /// rpm, load, brake, turbo, play, cab as last sent (`TruckSound::params`).
    sent: [f32; 6],
    /// The three-band EQ gains last sent for the engine, exhaust and turbo groups (mixer groups 1 to 3).
    cone_sent: [Option<[f32; 3]>; 3],
    cab_units: CabUnits,
    /// The cab path last sent to the mixer.
    paths: Option<[Filter; 3]>,
}

impl EventTruck {
    /// Clones the loaded instances (no parsing or decoding here: `load_event_data` did that on the loader thread).
    pub fn from_loaded(data: &LoadedEvents, synth: Arc<SynthBank>, real: Arc<OnceLock<RealSamples>>) -> Option<Self> {
        let mut eng = data.engine.clone();
        let mut tires = data.tires.clone();
        let mut wind = [data.wind.clone()];
        let mut oneshots = OneShots::new(synth, real);
        oneshots.faders = Some(data.faders);
        // The engine event plays its own start and stop parts (E2, E4 in the sound audit): no one-shot copies.
        oneshots.engine_shots = eng[0].is_none();
        // The truck's own slots play the effects their bank events define (audit F1 to F5).
        if !data.slots.is_empty() {
            oneshots.slots = Some(SlotEvents::new(&data.slots));
        }
        let (tire_more, wind_more) = extra_instances(&tires, &wind);
        Some(Self {
            life: [Life::default(); 3],
            cab_units: data.cab,
            paths: None,
            sent: [0.0; 6],
            cone_sent: [None; 3],
            engine: eng[0].take(),
            exhaust: eng[1].take(),
            turbo: eng[2].take(),
            tire_asphalt: tires[0].take(),
            tire_gravel: tires[1].take(),
            tire_grass: tires[2].take(),
            tire_rumble: tires[3].take(),
            tire_more,
            wind_more,
            wind: wind[0].take(),
            buses: data.buses,
            oneshots,
            load: 0.0,
            torque_smooth: 0.0,
            load_step_carry: 0.0,
            last_throttle: 0.0,
            cab: 0.0,
            spool: 0.0,
            started: false,
            solo: None,
        })
    }

    pub fn buses(&self) -> BusGains {
        self.buses
    }

    /// Running instances of the asphalt tire event and of the aero event (`sound-rules` 6.2: four and two for a rig).
    pub fn instance_counts(&self) -> (usize, usize) {
        let n = |s: Surface| usize::from(self.tire_asphalt.is_some() && s == Surface::Asphalt) + self.tire_more.iter().filter(|(t, _)| *t == s).count();
        (n(Surface::Asphalt), usize::from(self.wind.is_some()) + self.wind_more.len())
    }

    pub fn set_solo(&mut self, solo: Option<EventLayer>) {
        self.solo = solo;
    }

    /// Advances timeline past the initial engine start-up clip for steady-state benching.
    pub fn settle_steady(&mut self, rpm: f32, load: f32, kmh: f32) {
        self.life = [Life { playing: true, last_play: 1.0 }; 3];
        for ev in [&mut self.engine, &mut self.exhaust, &mut self.turbo].into_iter().flatten() {
            ev.set_parameter("play", 1.0);
            ev.set_parameter("rpm", rpm);
            ev.set_parameter("load", load);
            ev.set_parameter("brake", 0.0);
        }
        // sound-rules 1.3 turbo rule at steady state (the old fit is gone): converge the field from 0 at the def default rpm_limit.
        self.spool = crate::engine_feed::turbo_step(0.0, load, rpm, 2500.0, true, 10.0);
        if let Some(t) = &mut self.turbo {
            t.set_parameter("turbo", self.spool);
        }
        for ev in [&mut self.engine, &mut self.exhaust, &mut self.turbo].into_iter().flatten() {
            ev.advance(1.5);
        }
        if let Some(t) = &mut self.tire_asphalt {
            t.set_parameter("speed", kmh);
            t.advance(0.1);
        }
        if let Some(w) = &mut self.wind {
            w.set_parameter("aero_speed", kmh);
            w.advance(0.1);
        }
    }
}

impl TruckSound for EventTruck {
    fn name(&self) -> &'static str {
        "events"
    }

    fn update(&mut self, audio: &mut Handle, s: &TruckSoundState, dt: f32) {
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.25) } else { 0.0 };
        let toward = |tau: f32| 1.0 - (-dt / tau).exp();
        let rpm = if s.rpm.is_finite() { s.rpm.clamp(350.0, 3000.0) } else { 350.0 };
        let load_now = s.engine_load.clamp(0.0, 1.0);
        let cab_now = f32::from(u8::from(s.in_cab));
        if !self.started {
            self.started = true;
            (self.load, self.cab) = (load_now, cab_now);
            self.torque_smooth = s.torque_x.max(0.0);
            self.last_throttle = s.throttle;
        }
        if s.torque_x >= 0.0 {
            // `load` (`sound-rules` section 7, `[code]`): smooth the normalized engine torque x per update, running
            // `s = 0.8 s + 0.2 x`, shutting down `s = 0.07 x + 0.93 s`; with A the zero-load torque level, s >= A gives
            // `(s - A) / (1 - A) * 0.95 + 0.05` and s < A gives `s / A * 0.05`. The game's update has no dt; ours runs
            // the step at 60 Hz (`[inferred]` rate), as many times as the frame holds. The normalization of x is `[inferred]`.
            let (keep, take) = if s.engine_on || s.cranking { (0.8, 0.2) } else { (0.93, 0.07) };
            let x = s.torque_x.clamp(0.0, 1.0);
            let a = s.torque_zero.clamp(0.001, 0.999);
            for _ in 0..load_steps(&mut self.load_step_carry, dt) {
                self.torque_smooth = keep * self.torque_smooth + take * x;
            }
            let t = self.torque_smooth;
            self.load = if t >= a { (t - a) / (1.0 - a) * 0.95 + 0.05 } else { t / a * 0.05 };
        } else {
            self.load += (load_now - self.load) * toward(0.15);
        }
        // `brake` (`[inferred]`): (1 - throttle) times the engine brake level. `thr_change` (`[inferred]`): the rate of
        // change of the throttle per second. This truck's engine and exhaust events have no `thr_change` input (the
        // bank lists rpm, load, brake, turbo and play), so it is set for banks that do.
        let brake = s.brake_param(); // sound-complete SC-2
        let thr_change = if dt > 1e-4 { ((s.throttle - self.last_throttle) / dt).clamp(-1.0, 1.0) } else { 0.0 };
        self.last_throttle = s.throttle;
        self.cab += (cab_now - self.cab) * toward(0.12);
        // `sound-rules` 1.3 turbo rule (no outside source): 0.6 x torque fraction + 0.2 rpm / rpm_limit, 0.2 s half-life.
        let torque = if s.torque_x >= 0.0 { s.torque_x } else { s.engine_load };
        self.spool = crate::engine_feed::turbo_step(self.spool, torque, s.rpm, s.rpm_limit, s.engine_on, dt);

        // sound-complete SC-10 (buses by view), SC-14 (no interior pitch or volume applied below).
        // Cab view (`sound-rules` 2.3, 2.4): the outside buses reach the listener only through the mixer's cab path (the
        // window returns with the truck's own EQ), so their voices go there at bus level; outside the cab the path
        // passes them unchanged. The camera change is immediate. Each event rolls off with its own bank distances from its emitter (`sound-rules` 6).
        // `sound-rules` 2.3 night pass: driver-side ramp only, shut window caps at 0.5, w = -1.8275 rad (VNL 2014; per-cab angle open).
        let co = crate::engine_feed::cabin_out(s.in_cab, true, s.cabin_rot, crate::engine_feed::WINDOW_DIR_VNL, s.wnd_left, s.wnd_right);
        let paths = cab_paths(&self.cab_units, s.in_cab, co, s.wnd_left, s.wnd_right, audio.rate());
        if self.paths != Some(paths) && audio.cab_paths(paths).is_ok() {
            self.paths = Some(paths);
        }
        let dry = if s.in_cab { self.cab_units.dry((s.wnd_left + s.wnd_right).clamp(0.0, 2.0) * 0.5) } else { 1.0 };
        self.oneshots.cab_route = Some(dry);
        let cab_gain = 1.0;
        let listener = s.listener;
        let far = |ev: &EventInstance, event: &str| listener_rolloff(event, ev.min_distance, ev.max_distance, listener);
        // No pitch change in the cab: stock applies no `interior_sound_pitch` to the truck (`sound-rules` 7; audit E6).
        let kmh = (s.speed.abs() * KMH).min(200.0);
        let play = engine_play(s.engine_on, s.cranking);

        let en_on = matches!(self.solo, None | Some(EventLayer::Engine));
        let ti_on = matches!(self.solo, None | Some(EventLayer::Tire));
        let wi_on = matches!(self.solo, None | Some(EventLayer::Wind));
        let en_gain = f32::from(u8::from(en_on));
        self.sent = [rpm, self.load, brake, self.spool, play, self.cab];

        // The events play their own start when `play` rises and their own run-down when it falls (audit E1 to E4), so
        // the bus gain does not follow `play`.
        if let Some(ev) = &mut self.engine {
            ev.set_parameter("rpm", rpm);
            ev.set_parameter("load", self.load);
            ev.set_parameter("brake", brake);
            ev.set_parameter("thr_change", thr_change);
            if drive_life(ev, &mut self.life[0], play, dt) {
                let bus = self.buses.engine * cab_gain * far(ev, "engine/engine") * en_gain;
                cone_eq(audio, ev, "engine/engine", listener, 1, &mut self.cone_sent[0]);
                ev.apply(audio, &|gain, pitch| VoiceParams { gain: gain * bus, pitch, cab: true, group: 1, ..VoiceParams::default() });
            }
        }
        if let Some(ev) = &mut self.exhaust {
            ev.set_parameter("rpm", rpm);
            ev.set_parameter("load", self.load);
            ev.set_parameter("thr_change", thr_change);
            if drive_life(ev, &mut self.life[1], play, dt) {
                let bus = self.buses.exhaust * cab_gain * far(ev, "engine/exhaust") * en_gain;
                cone_eq(audio, ev, "engine/exhaust", listener, 2, &mut self.cone_sent[1]);
                ev.apply(audio, &|gain, pitch| VoiceParams { gain: gain * bus, pitch, cab: true, group: 2, ..VoiceParams::default() });
            }
        }
        if let Some(ev) = &mut self.turbo {
            ev.set_parameter("turbo", self.spool);
            ev.set_parameter("load", self.load);
            if drive_life(ev, &mut self.life[2], play, dt) {
                let bus = self.buses.turbo * cab_gain * far(ev, "engine/turbo") * en_gain;
                cone_eq(audio, ev, "engine/turbo", listener, 3, &mut self.cone_sent[2]);
                ev.apply(audio, &|gain, pitch| VoiceParams { gain: gain * bus, pitch, cab: true, group: 3, ..VoiceParams::default() });
            }
        }

        let tires = [
            (Surface::Asphalt, &mut self.tire_asphalt),
            (Surface::Gravel, &mut self.tire_gravel),
            (Surface::Grass, &mut self.tire_grass),
            (Surface::Rumble, &mut self.tire_rumble),
        ];
        for (surf, slot) in tires {
            if let Some(ev) = slot {
                ev.set_parameter("speed", if s.surface == surf { kmh } else { 0.0 });
                ev.set_parameter("skid_speed", 0.0);
                ev.set_parameter("wetness", 0.0);
                ev.set_parameter("note", 1.0);
                ev.advance(dt);
                let active = f32::from(u8::from(ti_on && s.surface == surf && kmh > 0.2));
                let bus = self.buses.noise * cab_gain * far(ev, "tires/asphalt") * active;
                ev.apply(audio, &|gain, pitch| VoiceParams { gain: gain * bus, pitch, cab: true, ..VoiceParams::default() });
            }
        }

        for (surf, ev) in &mut self.tire_more {
            ev.set_parameter("speed", if s.surface == *surf { kmh } else { 0.0 });
            ev.set_parameter("skid_speed", 0.0);
            ev.set_parameter("wetness", 0.0);
            ev.set_parameter("note", 1.0);
            ev.advance(dt);
            let active = f32::from(u8::from(ti_on && s.surface == *surf && kmh > 0.2));
            let bus = self.buses.noise * cab_gain * far(ev, "tires/asphalt") * active;
            ev.apply(audio, &|gain, pitch| VoiceParams { gain: gain * bus, pitch, cab: true, ..VoiceParams::default() });
        }

        if let Some(ev) = &mut self.wind {
            ev.set_parameter("aero_speed", kmh);
            ev.set_parameter("aero_wnd", 0.0);
            ev.advance(dt);
            // audio-mixer MX-15 [code]: the aero events run at aero_speed >= 3.0 with s_noise_aero nonzero (registration default 1; the cvar is not read here yet).
            let active = f32::from(u8::from(wi_on && wind_runs(kmh, s.in_cab)));
            let bus = self.buses.noise * cab_gain * far(ev, "noise/aero_noise") * active;
            ev.apply(audio, &|gain, pitch| VoiceParams { gain: gain * bus, pitch, cab: true, ..VoiceParams::default() });
        }

        for ev in &mut self.wind_more {
            ev.set_parameter("aero_speed", kmh);
            ev.set_parameter("aero_wnd", 0.0);
            ev.advance(dt);
            let active = f32::from(u8::from(wi_on && wind_runs(kmh, s.in_cab)));
            let bus = self.buses.noise * cab_gain * far(ev, "noise/aero_noise") * active;
            ev.apply(audio, &|gain, pitch| VoiceParams { gain: gain * bus, pitch, cab: true, ..VoiceParams::default() });
        }

        if self.solo.is_none() {
            self.oneshots.update(audio, s, dt, self.cab);
        }
    }

    fn params(&self) -> Option<[f32; 6]> {
        Some(self.sent)
    }

    fn report(&self) -> String {
        format!("FMOD events (engine/exhaust/turbo + tires + aero_noise); {}", self.oneshots.report())
    }

    fn stop(&mut self, audio: &mut Handle) {
        for ev in [
            &mut self.engine,
            &mut self.exhaust,
            &mut self.turbo,
            &mut self.tire_asphalt,
            &mut self.tire_gravel,
            &mut self.tire_grass,
            &mut self.tire_rumble,
            &mut self.wind,
        ]
        .into_iter()
        .flatten()
        {
            ev.stop(audio, 0.05);
        }
        for ev in self.tire_more.iter_mut().map(|(_, e)| e).chain(self.wind_more.iter_mut()) {
            ev.stop(audio, 0.05);
        }
        self.oneshots.stop(audio);
    }
}

/// Starts with `SynthTruck` immediately and swaps seamlessly to `EventTruck`
/// once background bank decoding finishes (zero main-thread blocking).
pub struct SwitchTruck {
    synth_bank: Arc<SynthBank>,
    real: Arc<OnceLock<RealSamples>>,
    loaded: Arc<OnceLock<LoadedEvents>>,
    synth: Option<SynthTruck>,
    events: Option<EventTruck>,
}

impl TruckSound for SwitchTruck {
    fn name(&self) -> &'static str {
        if self.events.is_some() { "events" } else { "synth" }
    }

    fn update(&mut self, audio: &mut Handle, state: &TruckSoundState, dt: f32) {
        if self.events.is_none()
            && let Some(data) = self.loaded.get()
            && let Some(ev) = EventTruck::from_loaded(data, self.synth_bank.clone(), self.real.clone())
        {
            if let Some(mut s) = self.synth.take() {
                s.stop(audio);
            }
            self.events = Some(ev);
        }
        if let Some(ev) = &mut self.events {
            ev.update(audio, state, dt);
        } else if let Some(s) = &mut self.synth {
            s.update(audio, state, dt);
        }
    }

    fn params(&self) -> Option<[f32; 6]> {
        self.events.as_ref().and_then(TruckSound::params)
    }

    fn report(&self) -> String {
        if let Some(ev) = &self.events {
            ev.report()
        } else if let Some(s) = &self.synth {
            s.report()
        } else {
            String::new()
        }
    }

    fn stop(&mut self, audio: &mut Handle) {
        if let Some(ev) = &mut self.events {
            ev.stop(audio);
        }
        if let Some(s) = &mut self.synth {
            s.stop(audio);
        }
    }
}

/// Builds either the calibrated procedural truck or a background-upgrading FMOD event player.
pub fn make_truck(synth: Arc<SynthBank>, real: Arc<OnceLock<RealSamples>>, events: Option<Arc<OnceLock<LoadedEvents>>>) -> Box<dyn TruckSound> {
    let s = SynthTruck::new(synth.clone(), real.clone());
    match events {
        Some(loaded) => Box::new(SwitchTruck { synth_bank: synth, real, loaded, synth: Some(s), events: None }),
        None => Box::new(s),
    }
}

/// Whole 60 Hz steps of the `load` smoother inside a frame of `dt` seconds; the remainder carries to the next frame,
/// so the step rate is 60 Hz at any frame rate (rounding each frame on its own ran one step per frame above 120 fps).
fn load_steps(carry: &mut f32, dt: f32) -> usize {
    let total = *carry + dt.max(0.0) * 60.0;
    let n = total.floor().min(15.0);
    *carry = (total - n).min(1.0);
    n as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fev::{Bus, BusKind, Guid, Routing};

    #[test]
    fn mx15_wind_runs_from_3_kmh() {
        assert!(!wind_runs(2.9, true) && wind_runs(3.0, false));
    }

    // sound-complete SC-23
// sound-complete 9, SC-23: play 1 on start, 0 on stop (measured trace of the FMOD parameter writes).
    #[test]
    fn play_is_on_while_starting_and_running() {
        // `sound-rules` section 7 `[code]`: on in the states starting and running.
        assert_eq!(engine_play(false, true), 1.0);
        assert_eq!(engine_play(true, false), 1.0);
        assert_eq!(engine_play(false, false), 0.0);
    }

// sound-complete 9, SC-23: the same instances restart.
    #[test]
    fn an_ended_engine_event_starts_again_on_the_next_start() {
        let idle = Life::default();
        let on = |p: f32| Life { playing: true, last_play: p };
        // Off at spawn: nothing runs.
        assert_eq!(life_step(idle, 0.0, false), (idle, false));
        // The starter turns: the instance starts from the top (the start part plays).
        assert_eq!(life_step(idle, 1.0, false), (on(1.0), true));
        // Running, then switched off: it keeps playing its run-down until its stop command ends it.
        assert_eq!(life_step(on(1.0), 1.0, false), (on(1.0), false));
        assert_eq!(life_step(on(1.0), 0.0, false), (on(0.0), false));
        assert_eq!(life_step(on(0.0), 0.0, true), (Life { playing: false, last_play: 0.0 }, false));
        // Started again, after the end or during a run-down that never ends (the exhaust): a fresh start (audit E3).
        assert_eq!(life_step(Life { playing: false, last_play: 0.0 }, 1.0, false), (on(1.0), true));
        assert_eq!(life_step(on(0.0), 1.0, false), (on(1.0), true));
    }

    #[test]
    fn load_smoother_steps_at_60_hz_at_any_frame_rate() {
        for fps in [30.0f32, 60.0, 90.0, 144.0, 240.0] {
            let mut carry = 0.0;
            let steps: usize = (0..(fps as usize * 10)).map(|_| load_steps(&mut carry, 1.0 / fps)).sum();
            assert!((steps as i64 - 600).abs() <= 1, "{fps} fps: {steps} steps in 10 s");
        }
    }

    #[test]
    fn bus_chain_sums_parent_volumes() {
        let mut bank = Bank::default();
        let root = Guid([1; 16]);
        let mid = Guid([2; 16]);
        let leaf = Guid([3; 16]);
        bank.names.insert(root, "bus:/".into());
        bank.names.insert(mid, "bus:/outside".into());
        bank.names.insert(leaf, "bus:/outside/exterior/truck_noise".into());
        bank.buses.insert(root, Bus { guid: root, kind: BusKind::Master, routing: Routing::default(), volume_db: -2.0, unknown_f: 0.0, unknown_head: [0; 2], unknown: Vec::new(), properties: Vec::new(), pre_effects: Vec::new(), effect_chain: Vec::new() });
        bank.buses.insert(mid, Bus { guid: mid, kind: BusKind::Group, routing: Routing { output: root, unknown: [0; 2] }, volume_db: -3.0, unknown_f: 0.0, unknown_head: [0; 2], unknown: Vec::new(), properties: Vec::new(), pre_effects: Vec::new(), effect_chain: Vec::new() });
        bank.buses.insert(leaf, Bus { guid: leaf, kind: BusKind::Group, routing: Routing { output: mid, unknown: [0; 2] }, volume_db: -6.0, unknown_f: 0.0, unknown_head: [0; 2], unknown: Vec::new(), properties: Vec::new(), pre_effects: Vec::new(), effect_chain: Vec::new() });
        let db = bank.bus_chain_db("bus:/outside/exterior/truck_noise").unwrap();
        assert!((db - (-11.0)).abs() < 1e-5, "{db}");
    }
}

/// Instances of the rig's tire and aero events (`sound-rules` 6.2 `[measured]`): four `tires/asphalt` (one per wheel group, each
/// at event volume 1.0; the other surface events are kept the same way) and two `aero_noise` (one per side) run at once.
/// Returns the instances beyond the first of each, with their own random streams so the samples they pick differ.
pub const TIRE_INSTANCES: usize = 4;
pub const WIND_INSTANCES: usize = 2;

fn extra_instances(tires: &[Option<EventInstance>; 4], wind: &[Option<EventInstance>; 1]) -> (Vec<(Surface, EventInstance)>, Vec<EventInstance>) {
    let surfaces = [Surface::Asphalt, Surface::Gravel, Surface::Grass, Surface::Rumble];
    let mut more = Vec::new();
    for (surf, t) in surfaces.into_iter().zip(tires) {
        for k in 1..TIRE_INSTANCES {
            if let Some(t) = t {
                more.push((surf, t.reseeded(k as u64)));
            }
        }
    }
    let wind_more = wind[0].iter().flat_map(|w| (1..WIND_INSTANCES).map(|k| w.reseeded(k as u64))).collect();
    (more, wind_more)
}
