//! Stock mixer rules: the 19 category buses, linear fader gains, mute-reason bits with fades,
//! focus and scene muting, reverb bypass switches, aero gate and audio-driver choice.
//! Spec: audio-mixer (MX-1 to MX-16). Pure functions plus the `BusMixer` state; no audio device here.
//!
//! MX-11 master zero (`MasterZero`, only the demo and driving-academy screens), MX-17 `s_init_*` (`SInit`, in
//! `config.cfg`, copied on every config store). MX-10: no sound routine reads the pause counter; nothing here takes it.
//! Open: which camera placements set the aero flag (MIX-4), `s_sound_debug` (OPEN-4).

/// Volume floor written to a bus (MX-2).
pub const FLOOR: f32 = 0.001;
/// Mute-reason bits (MX-5).
pub const BIT_USER: u32 = 0x1;
pub const BIT_SCENE: u32 = 0x10;
pub const BIT_WINDOW: u32 = 0x20;
pub const BIT_FOCUS: u32 = 0x100;
/// Fade times in seconds (MX-4).
// sound-complete SC-15: the category buses fade at 0.5 s on a user mute or world entry.
pub const FADE_USER: f32 = 0.5;
pub const FADE_SCENE: f32 = 1.0;
pub const FADE_FOCUS: f32 = 1.5;
/// Fade shorter than this is applied at once.
pub const FADE_INSTANT: f32 = 0.02;
/// Unmuting a stored volume below this skips the fade-up.
pub const UNMUTE_SKIP: f32 = 0.05;
/// Aero noise runs only at or above this speed (MX-15).
pub const AERO_MIN_SPEED: f32 = 3.0;
/// `aero_wnd` value when the sound-camera "no cab" byte is set (MX-15; the byte is the NOT of an interior-camera placement flag).
pub const AERO_WND_FLAGGED: f32 = 2.0;
/// Radio screen volume buttons, per second held (spec section 4).
pub const RADIO_RATE: f32 = 0.45;

/// One cvar record: index in `RECORDS` is the record number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub volume_cvar: &'static str,
    pub mute_cvar: &'static str,
    pub bus: u32,
    pub path: &'static str,
}

const fn rec(volume_cvar: &'static str, mute_cvar: &'static str, bus: u32, path: &'static str) -> Record {
    Record { volume_cvar, mute_cvar, bus, path }
}

/// The 19 records (MX-T). Record 0 is master.
pub const RECORDS: [Record; 19] = [
    rec("s_master_volume", "s_master_mute", 0, "bus:/"),
    rec("s_truck_engine_volume", "s_truck_engine_mute", 10, "outside/exterior/truck_engine"),
    rec("s_truck_exhaust_volume", "s_truck_exhaust_mute", 11, "outside/exterior/truck_exhaust"),
    rec("s_truck_turbo_volume", "s_truck_turbo_mute", 12, "outside/exterior/truck_turbo"),
    rec("s_truck_effects_volume", "s_truck_effects_mute", 13, "outside/exterior/truck_effects"),
    rec("s_truck_noise_volume", "s_truck_noise_mute", 14, "outside/exterior/truck_noise"),
    rec("s_trailer_volume", "s_trailer_mute", 15, "outside/exterior/trailer"),
    rec("s_traffic_volume", "s_traffic_mute", 16, "outside/exterior/traffic"),
    rec("s_world_volume", "s_world_mute", 17, "outside/exterior/world"),
    rec("s_ambient_volume", "s_ambient_mute", 8, "outside/unprocessed/ambient"),
    rec("s_interior_volume", "s_interior_mute", 5, "cabin/interior"),
    rec("s_radio_volume", "s_radio_mute", 26, "bus:/radio"),
    rec("s_navigation_volume", "s_navigation_mute", 22, "game/navigation"),
    rec("s_voiceover_volume", "s_voiceover_mute", 23, "game/voiceover/speaker"),
    rec("s_cbeffects_volume", "s_cbeffects_mute", 24, "game/voiceover/effects"),
    rec("s_music_volume", "s_music_mute", 19, "game/music"),
    rec("s_ui_volume", "s_ui_mute", 20, "game/ui"),
    rec("s_ui_music_volume", "s_ui_music_mute", 21, "game/ui_music"),
    rec("s_intro_music_volume", "s_intro_music_mute", 25, "game/intro"),
];

pub const BUS_MASTER: u32 = 0;
pub const BUS_UI_MUSIC: u32 = 21;
pub const BUS_INTRO: u32 = 25;
pub const BUS_RADIO: u32 = 26;
/// Scene 1 (world): 8 exterior buses, ambient, interior, music = 11.
pub const SCENE_WORLD_BUSES: [u32; 11] = [10, 11, 12, 13, 14, 15, 16, 17, 8, 5, 19];
/// Scene 2 (menu): ui_music only.
pub const SCENE_MENU_BUSES: [u32; 1] = [BUS_UI_MUSIC];

/// MX-T (gap6-mix, `[code]`): index-to-path map, 27 entries, entry n is bus index n.
pub const BUS_PATHS: [&str; 27] = [
    "bus:/",
    "cabin",
    "cabin/window_left",
    "cabin/window_right",
    "cabin/window_out",
    "cabin/interior",
    "outside",
    "outside/unprocessed",
    "outside/unprocessed/ambient",
    "outside/exterior",
    "outside/exterior/truck_engine",
    "outside/exterior/truck_exhaust",
    "outside/exterior/truck_turbo",
    "outside/exterior/truck_effects",
    "outside/exterior/truck_noise",
    "outside/exterior/trailer",
    "outside/exterior/traffic",
    "outside/exterior/world",
    "game",
    "game/music",
    "game/ui",
    "game/ui_music",
    "game/navigation",
    "game/voiceover/speaker",
    "game/voiceover/effects",
    "game/intro",
    "bus:/radio",
];

/// MX-11 (gap6-mix): the only two screens that zero the master volume. A loading screen, a movie or any
/// other state never does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZeroScreen {
    /// Not on either screen (includes loading screens).
    Other,
    /// Demo-playback screen; `media_running` = its media child exists and is in state 2. It also pauses the world.
    DemoPlayback { media_running: bool },
    /// Driving-academy scenario screen. All of: child in state 2, mode byte 3, 4, 5 or 7, the scenario's flag
    /// byte set, the world-state check false, world flag word & 0x3ff == 0.
    DrivingAcademy { child_running: bool, mode: u8, scenario_flag: bool, world_check: bool, world_flags: u32 },
}

/// MX-11: should the master volume read 0 right now?
pub fn master_zero_wanted(s: ZeroScreen) -> bool {
    match s {
        ZeroScreen::Other => false,
        ZeroScreen::DemoPlayback { media_running } => media_running,
        ZeroScreen::DrivingAcademy { child_running, mode, scenario_flag, world_check, world_flags } => {
            child_running && matches!(mode, 3 | 4 | 5 | 7) && scenario_flag && !world_check && (world_flags & 0x3ff) == 0
        }
    }
}

/// MX-11: the screen's own saved master value ("zeroed" flag). The zero is a cvar write that flows through
/// MX-2/MX-7; the saved value lives here, never in the profile.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct MasterZero {
    saved: Option<f32>,
}

impl MasterZero {
    pub fn zeroed(&self) -> bool {
        self.saved.is_some()
    }
    /// Run once per frame with the live `s_master_volume`; returns the value to write to the cvar, if any.
    /// Rising edge: save the live value, write 0 (once only). Falling edge: write the saved value back.
    pub fn update(&mut self, wanted: bool, live_master: f32) -> Option<f32> {
        match (wanted, self.saved) {
            (true, None) => {
                self.saved = Some(live_master);
                Some(0.0)
            }
            (false, Some(v)) => {
                self.saved = None;
                Some(v)
            }
            _ => None,
        }
    }
    /// The value a config store or profile save must persist: the saved value while zeroed (MX-11: our
    /// player must not persist the zero).
    pub fn persistable(&self, live_master: f32) -> f32 {
        self.saved.unwrap_or(live_master)
    }
}

/// MX-17 (gap6-mix): the six `s_init_*` cvars, stored in `config.cfg` (not the profile).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SInit {
    pub master_volume: f32,
    pub master_mute: bool,
    pub ui_music_volume: f32,
    pub ui_music_mute: bool,
    pub intro_music_volume: f32,
    pub intro_music_mute: bool,
}

impl Default for SInit {
    /// Registration defaults: volumes 0.75, 0.5, 0.5; mutes 0.
    fn default() -> Self {
        SInit {
            master_volume: 0.75,
            master_mute: false,
            ui_music_volume: 0.5,
            ui_music_mute: false,
            intro_music_volume: 0.5,
            intro_music_mute: false,
        }
    }
}

impl SInit {
    /// MX-17 (1) and (2): copy the live values (records 0, 17, 18) on every config store and after profile
    /// load. Pass `MasterZero::persistable` as `live_master` so a screen zero is not stored.
    pub fn store_from_live(&mut self, c: &MixerCvars, live_master: f32) {
        self.master_volume = live_master;
        self.master_mute = c.mute[0];
        self.ui_music_volume = c.volume[17];
        self.ui_music_mute = c.mute[17];
        self.intro_music_volume = c.volume[18];
        self.intro_music_mute = c.mute[18];
    }
    /// MX-17 (3): at program start-up the `s_init_*` values are written into the live cvars, before the
    /// profile loads and before the forced mixer pass.
    pub fn apply_startup(&self, c: &mut MixerCvars) {
        c.volume[0] = self.master_volume;
        c.mute[0] = self.master_mute;
        c.volume[17] = self.ui_music_volume;
        c.mute[17] = self.ui_music_mute;
        c.volume[18] = self.intro_music_volume;
        c.mute[18] = self.intro_music_mute;
    }
    /// MX-17 (4): buses 0, 21, 25 set directly with fade 0 when the sound system reaches state 2.
    pub fn apply_buses(&self, m: &mut BusMixer) {
        for (bus, v) in [(0, self.master_volume), (BUS_UI_MUSIC, self.ui_music_volume), (BUS_INTRO, self.intro_music_volume)] {
            if let Some(b) = m.bus_mut(bus) {
                b.set_volume(v);
            }
        }
    }
    /// `config.cfg` `uset` lines (MX-17: these live in `config.cfg`, next to `s_sound_debug`).
    pub fn config_lines(&self) -> [String; 6] {
        let m = |b: bool| if b { "1" } else { "0" };
        [
            format!("uset s_init_master_volume \"{}\"", self.master_volume),
            format!("uset s_init_master_mute \"{}\"", m(self.master_mute)),
            format!("uset s_init_ui_music_volume \"{}\"", self.ui_music_volume),
            format!("uset s_init_ui_music_mute \"{}\"", m(self.ui_music_mute)),
            format!("uset s_init_intro_music_volume \"{}\"", self.intro_music_volume),
            format!("uset s_init_intro_music_mute \"{}\"", m(self.intro_music_mute)),
        ]
    }
}

/// Record number of a bus index, if a cvar record drives it.
pub fn record_of_bus(bus: u32) -> Option<usize> {
    RECORDS.iter().position(|r| r.bus == bus)
}

/// MX-2: value written to a bus for a cvar value.
pub fn floor_volume(v: f32) -> f32 {
    if v > FLOOR { v } else { FLOOR }
}

/// MX-1: linear fader gain master x branch x category, no curve. `master` and `category` are cvar
/// values (floored); `branch` is the branch bus fader (cabin, outside, exterior, game) set by the camera routine.
pub fn fader_gain(master: f32, branch: f32, category: f32) -> f32 {
    floor_volume(master) * branch * floor_volume(category)
}

/// MX-1 at the registration defaults (`audio-mixer.md` 2: master 0.75, every category 0.5; the profile default the
/// stock capture of 12-12 ran with): the factor a truck category bus (engine, exhaust, turbo, noise) multiplies onto the
/// bank's own bus chain. Measured against stock 12-12: ours was 9 to 11 dB louder in the cab (idle, throttle) with
/// this factor missing; 0.75 x 0.5 is -8.5 dB.
pub fn registration_fader() -> f32 {
    fader_gain(SInit::default().master_volume, 1.0, 0.5)
}

/// The MX-1 factor (master x category, no curve) each truck bus carries, from the player's own settings.
/// `s_master_volume` and the per-bus `s_*_volume` live in the profile's `config_local.cfg`; a missing line keeps the
/// registration default (master 0.75, categories 0.5), and a `s_*_mute` of 1 silences the bus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Faders {
    pub engine: f32,
    pub exhaust: f32,
    pub turbo: f32,
    pub noise: f32,
    /// `s_trailer_volume`: the trailer bus (the trailer tire events, `sound-rules` E6-2).
    pub trailer: f32,
    pub effects: f32,
    pub interior: f32,
}

impl Default for Faders {
    fn default() -> Self {
        let f = registration_fader();
        Faders { engine: f, exhaust: f, turbo: f, noise: f, trailer: f, effects: f, interior: f }
    }
}

impl Faders {
    /// Reads the volumes and mutes out of config text (`uset s_master_volume "0.5"` lines; `seta` and `set` too).
    pub fn from_config(text: &str) -> Faders {
        let get = |name: &str| -> Option<f32> {
            text.lines().rev().find_map(|l| {
                let mut w = l.split_whitespace();
                matches!(w.next(), Some("uset" | "seta" | "set")).then_some(())?;
                (w.next()? == name).then_some(())?;
                w.next()?.trim_matches('"').parse::<f32>().ok()
            })
        };
        let muted = |name: &str| get(name).is_some_and(|m| m >= 0.5);
        let master = if muted("s_master_mute") { 0.0 } else { get("s_master_volume").unwrap_or(SInit::default().master_volume) };
        let cat = |vol: &str, mute: &str| if muted(mute) || master <= 0.0 { 0.0 } else { fader_gain(master, 1.0, get(vol).unwrap_or(0.5)) };
        Faders {
            engine: cat("s_truck_engine_volume", "s_truck_engine_mute"),
            exhaust: cat("s_truck_exhaust_volume", "s_truck_exhaust_mute"),
            turbo: cat("s_truck_turbo_volume", "s_truck_turbo_mute"),
            noise: cat("s_truck_noise_volume", "s_truck_noise_mute"),
            trailer: cat("s_trailer_volume", "s_trailer_mute"),
            effects: cat("s_truck_effects_volume", "s_truck_effects_mute"),
            interior: cat("s_interior_volume", "s_interior_mute"),
        }
    }

    /// The factor of a truck bus.
    pub fn of(&self, bus: crate::truck_buses::Bus) -> f32 {
        use crate::truck_buses::Bus;
        match bus {
            Bus::Engine => self.engine,
            Bus::Exhaust => self.exhaust,
            Bus::Turbo => self.turbo,
            Bus::Noise => self.noise,
            Bus::Effects => self.effects,
            Bus::Interior => self.interior,
        }
    }
}

/// MX-8 / MX-9 / radio screen helpers.
pub fn radio_volume_step(volume: f32, frame_seconds: f32, up: bool, down: bool) -> f32 {
    let d = RADIO_RATE * frame_seconds;
    let mut v = volume;
    if up {
        v += d;
    }
    if down {
        v -= d;
    }
    v.clamp(0.0, 1.0)
}

/// MX-7: "reset to default" test on a record: volume within 0.005 of default and mute 0.
pub fn is_default(volume: f32, default: f32, mute: bool) -> bool {
    (volume - default).abs() <= 0.005 && !mute
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Fade {
    end: f32,
    slope: f32,
    remaining: f32,
}

/// One bus: stored volume, current fader, mute-reason mask, fade state (MX-3 to MX-6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusState {
    stored: f32,
    fader: f32,
    mask: u32,
    bus_muted: bool,
    fade: Option<Fade>,
}

impl Default for BusState {
    fn default() -> Self {
        BusState { stored: 1.0, fader: 1.0, mask: 0, bus_muted: false, fade: None }
    }
}

impl BusState {
    pub fn stored(&self) -> f32 {
        self.stored
    }
    pub fn fader(&self) -> f32 {
        self.fader
    }
    pub fn mask(&self) -> u32 {
        self.mask
    }
    pub fn bus_muted(&self) -> bool {
        self.bus_muted
    }
    pub fn fading(&self) -> bool {
        self.fade.is_some()
    }
    /// Heard fader: 0 while the bus mute is set.
    pub fn output(&self) -> f32 {
        if self.bus_muted { 0.0 } else { self.fader }
    }

    /// MX-2 / MX-6: store the cvar value; write the fader only when idle and unmasked.
    pub fn set_volume(&mut self, cvar: f32) {
        self.stored = floor_volume(cvar);
        if self.fade.is_none() && self.mask == 0 {
            self.fader = self.stored;
        }
    }

    fn start_fade(&mut self, target: f32, seconds: f32) {
        if seconds < FADE_INSTANT {
            self.fader = target;
            self.fade = None;
            self.bus_muted = target == 0.0;
            return;
        }
        let slope = (target - self.fader) / seconds;
        self.fade = Some(Fade { end: target, slope, remaining: seconds });
    }

    /// MX-3 / MX-5: set or clear one reason bit. `seconds` is the fade time (0 when forced).
    pub fn mute_bit(&mut self, bit: u32, on: bool, seconds: f32) {
        let old = self.mask;
        if on {
            self.mask |= bit;
            if old == 0 && self.mask != 0 {
                self.start_fade(0.0, seconds);
            }
        } else {
            self.mask &= !bit;
            if old != 0 && self.mask == 0 {
                self.bus_muted = false;
                if self.stored < UNMUTE_SKIP {
                    self.fader = self.stored;
                    self.fade = None;
                } else {
                    self.start_fade(self.stored, seconds);
                }
            }
        }
    }

    /// MX-4: advance the fade by `dt` seconds (one audio frame).
    pub fn tick(&mut self, dt: f32) {
        if let Some(mut f) = self.fade {
            f.remaining -= dt;
            if f.remaining <= 0.0 {
                self.fader = f.end;
                if f.end == 0.0 {
                    self.bus_muted = true;
                }
                self.fade = None;
            } else {
                self.fader = (f.end - f.remaining * f.slope).clamp(0.0, 1.0);
                self.fade = Some(f);
            }
        }
    }
}

/// Cvar values the mixer reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixerCvars {
    pub volume: [f32; 19],
    pub mute: [bool; 19],
    pub reverb_cabin: i32,
    pub reverb_world: i32,
    pub suspend_sound: i32,
}

impl Default for MixerCvars {
    fn default() -> Self {
        MixerCvars { volume: [1.0; 19], mute: [false; 19], reverb_cabin: 1, reverb_world: 1, suspend_sound: 1 }
    }
}

/// Reverb bypass state of the two units (MX-13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ReverbBypass {
    /// Unit on bus 1 (`cabin`).
    pub cabin: bool,
    /// Unit on bus 9 (`outside/exterior`).
    pub world: bool,
}

/// Mixer state over all 19 buses plus scene, focus and reverb.
#[derive(Clone, Debug)]
pub struct BusMixer {
    pub buses: [BusState; 19],
    last_volume: [Option<f32>; 19],
    pub scene: u32,
    pub reverb: ReverbBypass,
    /// Reverb writes made on the last `apply` (only on change).
    pub reverb_writes: u32,
}

impl Default for BusMixer {
    fn default() -> Self {
        BusMixer { buses: [BusState::default(); 19], last_volume: [None; 19], scene: 0, reverb: ReverbBypass::default(), reverb_writes: 0 }
    }
}

impl BusMixer {
    pub fn bus_mut(&mut self, bus: u32) -> Option<&mut BusState> {
        record_of_bus(bus).map(move |i| &mut self.buses[i])
    }
    pub fn bus(&self, bus: u32) -> Option<&BusState> {
        record_of_bus(bus).map(|i| &self.buses[i])
    }

    /// MX-7: one dirty pass over all 19 records. `forced` (start-up) writes everything with fade 0.
    pub fn apply(&mut self, c: &MixerCvars, forced: bool) {
        for i in 0..19 {
            if forced || self.last_volume[i] != Some(c.volume[i]) {
                self.buses[i].set_volume(c.volume[i]);
                self.last_volume[i] = Some(c.volume[i]);
            }
            let fade = if forced { 0.0 } else { FADE_USER };
            self.buses[i].mute_bit(BIT_USER, c.mute[i], fade);
        }
        let want = ReverbBypass { cabin: c.reverb_cabin == 0, world: c.reverb_world == 0 };
        self.reverb_writes = 0;
        if want.cabin != self.reverb.cabin {
            self.reverb.cabin = want.cabin;
            self.reverb_writes += 1;
        }
        if want.world != self.reverb.world {
            self.reverb.world = want.world;
            self.reverb_writes += 1;
        }
    }

    /// MX-8: window focus changed. Master mute bit 0x100, 1.5 s, only when `s_suspend_sound` is set.
    pub fn set_focus(&mut self, active: bool, suspend_sound: i32) {
        if active {
            self.buses[0].mute_bit(BIT_FOCUS, false, FADE_FOCUS);
        } else if suspend_sound != 0 {
            self.buses[0].mute_bit(BIT_FOCUS, true, FADE_FOCUS);
        }
    }

    /// MX-9: switch scene (0 none, 1 world, 2 menu). Bit 0x10, 1.0 s, set on the mode left, cleared on the mode entered.
    pub fn set_scene(&mut self, mode: u32) {
        if mode == self.scene {
            return;
        }
        let left = self.scene;
        self.scene = mode;
        for b in scene_buses(left) {
            self.bus_mut(*b).unwrap().mute_bit(BIT_SCENE, true, FADE_SCENE);
        }
        for b in scene_buses(mode) {
            self.bus_mut(*b).unwrap().mute_bit(BIT_SCENE, false, FADE_SCENE);
        }
    }

    /// MX-5: exterior-camera window-bus mute (bit 0x20) on one bus index; `seconds` from the camera routine.
    pub fn set_window_mute(&mut self, bus: u32, on: bool, seconds: f32) {
        if let Some(b) = self.bus_mut(bus) {
            b.mute_bit(BIT_WINDOW, on, seconds);
        }
    }

    pub fn tick(&mut self, dt: f32) {
        for b in &mut self.buses {
            b.tick(dt);
        }
    }

    /// MX-1: heard gain of a category bus: master x branch x category.
    pub fn gain(&self, bus: u32, branch: f32) -> f32 {
        match record_of_bus(bus) {
            Some(i) if i != 0 => self.buses[0].output() * branch * self.buses[i].output(),
            Some(_) => self.buses[0].output(),
            None => 0.0,
        }
    }
}

/// Buses of a scene mode (MX-9).
pub fn scene_buses(mode: u32) -> &'static [u32] {
    match mode {
        1 => &SCENE_WORLD_BUSES,
        2 => &SCENE_MENU_BUSES,
        _ => &[],
    }
}

/// MX-15: do the two aero events run?
pub fn aero_runs(speed: f32, noise_aero: i32, noise_windows: i32, interior_view: bool) -> bool {
    speed >= AERO_MIN_SPEED && (noise_aero != 0 || (noise_windows != 0 && interior_view))
}

/// MX-15 (correction 12-10, gap6-mix): `aero_wnd` for one side, tests in order, first match wins: windows
/// noise off or exterior view -> 0; else `sound_cam_no_cab` -> 2.0; else the side's window opening.
/// `sound_cam_no_cab` is the sound-camera byte: the NOT of a placement flag on the active interior camera
/// (see `no_cab_from_placement`). It is NOT "truck has no cab model" (that reading is withdrawn). Which
/// placements set the flag is open (MIX-4), so the caller supplies it.
pub fn aero_wnd(noise_windows: i32, interior_view: bool, sound_cam_no_cab: bool, opening: f32) -> f32 {
    if noise_windows == 0 || !interior_view {
        0.0
    } else if sound_cam_no_cab {
        AERO_WND_FLAGGED
    } else {
        opening
    }
}

/// MX-15: the sound-camera "no cab" byte from the active interior camera's placement flag (NOT of it).
/// Which placements carry the flag is open (MIX-4): the caller decides.
pub fn no_cab_from_placement(placement_flag: bool) -> bool {
    !placement_flag
}

/// MX-16: row 306 shown state and enabled flag.
pub fn row_306(noise_aero: i32, noise_windows: i32) -> (bool, bool) {
    (noise_aero != 0 || noise_windows != 0, noise_windows != 0)
}

/// One FMOD output driver as listed by the system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Driver {
    pub guid: String,
    pub name: String,
    pub index: u32,
}

/// MX-12: pick the driver index from the `s_output_driver` text. Returns 0 for the default cases.
pub fn choose_driver(cvar: &str, drivers: &[Driver]) -> u32 {
    let chars: Vec<char> = cvar.chars().collect();
    if chars.len() < 38 {
        return 0;
    }
    let guid: String = chars[..38].iter().collect();
    let rest: String = chars[38..].iter().collect();
    let mut parts = rest.trim_start_matches('|').splitn(2, '|');
    let idx: Option<u32> = parts.next().and_then(|s| s.trim().parse().ok());
    let name = parts.next().unwrap_or("");
    let mut best: Option<(u32, u32)> = None;
    for d in drivers {
        let mut score = 0;
        if d.guid == guid {
            score += 100;
        }
        if d.name == name {
            score += 10;
        }
        if Some(d.index) == idx {
            score += 1;
        }
        if score > 2 && best.map_or(true, |(s, _)| score > s) {
            best = Some((score, d.index));
        }
    }
    best.map_or(0, |(_, i)| i)
}
