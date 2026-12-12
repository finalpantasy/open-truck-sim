//! Sound for a running game: the one object `ots play` holds.
//!
//! [`Session::start`] opens the sound card (or goes on without one), builds
//! the truck's sound and starts a loader thread for the real samples.
//! [`Session::frame`] is called once per game frame with the truck's state.
//! [`Session::finish`] prints how the audio thread ran.
//!
//! The audio thread is the device's own callback thread. It only reads the
//! command queue, so a game frame that takes a second (a dragged window, a
//! sector load) leaves every loop playing at its last pitch and level: no
//! stutter, no gap.
//!
//! With `--sound-wav FILE` a second, offline mixer gets the same states and
//! renders exactly the play time of every frame into memory; `finish` writes
//! it as a WAV and prints the measurements of [`crate::measure`]. That copy
//! ignores mute, volume and focus, so the file is the same whatever the
//! speakers did.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result, bail};

use crate::measure::{self, RpmPoint};
use crate::mixer::{self, Config, Handle, Mixer};
use crate::truck_sound::{TruckSound, TruckSoundState, TurnSignal};
use crate::truck_synth::{RATE, RealSamples, SynthBank};

/// The longest run `--sound-wav` keeps, seconds (its buffer is made at start-up).
pub const TAPE_SECONDS: usize = 130;

/// What the command line asked for.
#[derive(Debug, Clone)]
pub struct Options {
    /// Start muted. `Session::toggle_mute` (F11 in `ots play`) toggles it.
    pub mute: bool,
    /// Master level, 0 to 2.
    pub volume: f32,
    /// Render the run to this WAV file and measure it.
    pub wav: Option<PathBuf>,
    /// Go quiet while the window is not in front.
    pub pause_unfocused: bool,
    /// Use the game's authored FMOD events (`--sound events`, the default) instead of the synthesized loops (`--sound synth`).
    pub events: bool,
    /// Read the sound's own keys (M mute, H horn, [ and ] turn signals). `ots play` turns it off: its controls own those keys.
    pub keys: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { mute: false, volume: 1.0, wav: None, pause_unfocused: true, events: true, keys: true }
    }
}

impl Options {
    /// The flags' help text, for the caller's `--help`.
    pub const HELP: &'static str = "\
--mute           starts with the sound off (F11 turns it on and off)
--volume X       master level, 0 to 2 (default 1)
--sound MODE     events (default: the truck's own FMOD banks) or synth (synthesized loops)
--sound-wav FILE renders the run's sound (up to 130 s) to a WAV file and prints its measurements
Sound keys when the session reads them itself: M mute, H horn, [ and ] turn signals. In ots play: F11 mute.
";

    /// Takes `--mute`, `--volume X` and `--sound-wav FILE` out of `args`.
    pub fn take(args: &mut Vec<String>) -> Result<Options> {
        let mut o = Options::default();
        if let Some(i) = args.iter().position(|a| a == "--mute") {
            args.remove(i);
            o.mute = true;
        }
        let mut value = |name: &str| -> Result<Option<String>> {
            let Some(i) = args.iter().position(|a| a == name) else { return Ok(None) };
            if i + 1 >= args.len() {
                bail!("{name} needs a value");
            }
            args.remove(i);
            Ok(Some(args.remove(i)))
        };
        if let Some(v) = value("--volume")? {
            let x: f32 = v.parse().ok().filter(|x: &f32| x.is_finite()).with_context(|| format!("--volume {v}: not a number"))?;
            o.volume = x.clamp(0.0, 2.0);
        }
        if let Some(mode) = value("--sound")? {
            match mode.as_str() {
                "synth" => o.events = false,
                "events" => o.events = true,
                other => bail!("--sound {other}: expected synth or events"),
            }
        }
        o.wav = value("--sound-wav")?.map(PathBuf::from);
        Ok(o)
    }
}

/// A truck sound and the queue it writes to.
struct Sink {
    audio: Handle,
    truck: Box<dyn TruckSound>,
}

#[cfg(feature = "device")]
struct Live {
    sink: Sink,
    output: crate::device::Output,
    /// Master level last sent, and the one being moved toward.
    level: f32,
}

/// The offline copy for `--sound-wav`.
struct Tape {
    sink: Sink,
    mixer: Mixer,
    path: PathBuf,
    pcm: Vec<f32>,
    /// Samples of `pcm` filled, and the fraction of a frame carried over.
    at: usize,
    carry: f64,
    rpm: Vec<RpmPoint>,
    /// Per frame: seconds, the state's torque x and A (`sound-rules` section 7), then the sent engine event parameters.
    params: Vec<[f32; 9]>,
}

pub struct Session {
    options: Options,
    #[cfg(feature = "device")]
    live: Option<Live>,
    tape: Option<Tape>,
    muted: bool,
    keys: keys::Keys,
    signal: TurnSignal,
    firings: f32,
}

fn zone() -> &'static tracy_client::SpanLocation {
    tracy_client::span_location!("truck sound")
}

impl Session {
    /// Starts sound for one truck. Never fails: with no usable sound card it
    /// says so once and the game goes on silent.
    ///
    /// - `truck`: the truck's name as the game spells it (`kenworth.w900`);
    ///   its bank is `sound/truck/kenworth_w900.bank`.
    /// - `cylinders`: of the engine (6 for every stock truck engine).
    /// - `read`: reads one file of the game's archives by path; used on a
    ///   loader thread to find the real one-shot samples.
    pub fn start(options: Options, truck: &str, cylinders: u32, read: impl Fn(&str) -> Option<Vec<u8>> + Send + 'static) -> Session {
        zone();
        let t = std::time::Instant::now();
        let bank = Arc::new(SynthBank::new(cylinders));
        let real: Arc<OnceLock<RealSamples>> = Arc::new(OnceLock::new());
        let events: Option<Arc<OnceLock<crate::truck_events::LoadedEvents>>> = options.events.then(|| Arc::new(OnceLock::new()));
        let synth_ms = t.elapsed().as_secs_f64() * 1e3;
        {
            let real = real.clone();
            let events_slot = events.clone();
            let truck_bank = format!("sound/truck/{}.bank", truck.replace('.', "_"));
            let truck_name = truck.to_string();
            let spawned = std::thread::Builder::new().name("sound-load".into()).spawn(move || {
                let t = std::time::Instant::now();
                let samples = RealSamples::load(&read, &truck_bank);
                println!("sound: {} ({:.0} ms on the loader thread)", samples.summary, t.elapsed().as_secs_f64() * 1e3);
                let _ = real.set(samples);
                if let Some(slot) = events_slot {
                    if let Some(ev) = crate::truck_events::load_event_data_with(&read, &truck_bank, profile_faders()).map(|e| e.with_slots(&read, &truck_name)) {
                        println!("sound: FMOD events loaded ({:.0} ms total)", t.elapsed().as_secs_f64() * 1e3);
                        let _ = slot.set(ev);
                    } else {
                        println!("sound: FMOD event load failed; keeping synth");
                    }
                }
            });
            if let Err(e) = spawned {
                eprintln!("sound: no loader thread ({e}); every one-shot is synthesized");
            }
        }
        // The interface the real-event implementation plugs into: build it
        // here instead and nothing else changes.
        let make = || crate::truck_events::make_truck(bank.clone(), real.clone(), events.clone());

        #[cfg(feature = "device")]
        let live = match crate::device::open(Config::default()) {
            Ok((mut audio, output)) => {
                println!("sound: {} at {} Hz, {} channels; truck sound \"{}\" ({cylinders} cylinders, loops made in {synth_ms:.0} ms); volume {:.2}{}", output.device_name, output.rate, output.channels, make().name(), options.volume, if options.mute { ", muted" } else { "" });
                // Silent until the first frame says otherwise.
                audio.master_gain(0.0).ok();
                Some(Live { sink: Sink { audio, truck: make() }, output, level: 0.0 })
            }
            Err(e) => {
                println!("sound: no sound card output ({e:#}); the game runs without sound");
                None
            }
        };
        let tape = options.wav.clone().map(|path| {
            let (audio, mixer) = mixer::new(Config { rate: RATE, ..Config::default() });
            Tape { sink: Sink { audio, truck: make() }, mixer, path, pcm: vec![0.0; TAPE_SECONDS * RATE as usize * 2], at: 0, carry: 0.0, rpm: Vec::with_capacity(1 << 20), params: Vec::with_capacity(1 << 18) }
        });
        Session {
            muted: options.mute,
            options,
            #[cfg(feature = "device")]
            live,
            tape,
            keys: keys::Keys::default(),
            signal: TurnSignal::Off,
            firings: SynthBank::firings_per_turn(cylinders),
        }
    }

    /// Turns the sound off or on (the game binds F11 to this). Takes effect on the next `frame`, with a 40 ms fade.
    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
    }

    /// Runs `f` on the live audio handle (map sounds start their own voices there). Does nothing without a sound card
    /// or when muted by `--mute` at the device (the master gain already silences it).
    pub fn with_audio(&mut self, f: impl FnOnce(&mut crate::mixer::Handle)) {
        #[cfg(feature = "device")]
        if let Some(live) = self.live.as_mut() {
            f(&mut live.sink.audio);
        }
        #[cfg(not(feature = "device"))]
        let _ = f;
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    /// One game frame. `focused`: the game's window is in front (the sound
    /// keys are read only then). `dt`: seconds since the last call. Never
    /// blocks, never allocates.
    pub fn frame(&mut self, state: &TruckSoundState, focused: bool, dt: f32) {
        let _zone = tracy_client::Client::running().map(|c| c.span(zone(), 0));
        let mut state = *state;
        if focused && self.options.keys {
            let pressed = self.keys.poll();
            if pressed.mute {
                self.muted = !self.muted;
            }
            for (hit, side) in [(pressed.left, TurnSignal::Left), (pressed.right, TurnSignal::Right)] {
                if hit {
                    self.signal = if self.signal == side { TurnSignal::Off } else { side };
                }
            }
            state.horn |= self.keys.horn;
        }
        if state.turn_signal == TurnSignal::Off {
            state.turn_signal = self.signal;
        }
        #[cfg(feature = "device")]
        if let Some(live) = self.live.as_mut() {
            let quiet = self.muted || (self.options.pause_unfocused && !focused);
            let target = if quiet { 0.0 } else { self.options.volume };
            // 40 ms to most of the way: a mute or a pause does not click.
            let mut level = live.level + (target - live.level) * (1.0 - (-dt.clamp(0.0, 0.25) / 0.04).exp());
            if (target - level).abs() < 1e-3 {
                level = target;
            }
            if level != live.level && live.sink.audio.master_gain(level).is_ok() {
                live.level = level;
            }
            live.sink.truck.update(&mut live.sink.audio, &state, dt);
            live.sink.audio.collect();
        }
        if let Some(tape) = self.tape.as_mut() {
            tape.sink.truck.update(&mut tape.sink.audio, &state, dt);
            if let Some(p) = tape.sink.truck.params()
                && tape.params.len() < tape.params.capacity()
            {
                let t = tape.at as f32 / 2.0 / RATE as f32;
                tape.params.push([t, state.torque_x, state.torque_zero, p[0], p[1], p[2], p[3], p[4], p[5]]);
            }
            if tape.rpm.len() < tape.rpm.capacity() {
                tape.rpm.push(RpmPoint { frame: (tape.at / 2) as u64, rpm: state.rpm });
            }
            tape.carry += f64::from(dt.clamp(0.0, 0.25)) * f64::from(RATE);
            let frames = (tape.carry as usize).min((tape.pcm.len() - tape.at) / 2);
            tape.carry -= tape.carry.floor();
            tape.mixer.render(&mut tape.pcm[tape.at..tape.at + frames * 2]);
            tape.at += frames * 2;
            tape.sink.audio.collect();
        }
    }

    /// Ends the sound: prints how the audio thread ran, and for
    /// `--sound-wav` writes the file and prints its measurements. Returns
    /// whether those measurements passed (`None` without `--sound-wav`).
    pub fn finish(mut self) -> Option<bool> {
        #[cfg(feature = "device")]
        if let Some(mut live) = self.live.take() {
            let stats = live.sink.audio.stats().clone();
            println!("sound thread: {}", live.output.timing);
            println!("sound thread: {}", live.output.timing.stall_report());
            println!("sound thread: {:.1} s rendered, {} commands applied, {} voices at the end, {}", stats.frames() as f64 / f64::from(live.output.rate), stats.commands(), stats.voices(), live.sink.truck.report());
            live.sink.truck.stop(&mut live.sink.audio);
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        let tape = self.tape.take()?;
        let pcm = &tape.pcm[..tape.at];
        let result = (|| -> Result<measure::Report> {
            if let Some(dir) = tape.path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&tape.path, crate::decode::wav_bytes(RATE, 2, pcm))?;
            // Measure the file, not the buffer.
            let back = crate::decode::wav(&std::fs::read(&tape.path)?)?;
            // The pitch rows test the synth's rule (loudest partial at the firing rate). Recorded engine samples put
            // their loudest partial elsewhere (stock idle in the cab peaks near 122 Hz), so the events mode has none;
            // its pitch follows the bank's auto-pitch numbers, which `fev_engine` checks.
            let checks = if tape.sink.truck.name() == "synth" { 5 } else { 0 };
            Ok(measure::analyze(&back.data, back.rate, &tape.rpm, self.firings, tape.mixer.latency_frames(), checks))
        })();
        match result {
            Ok(report) => {
                println!("sound: wrote {} ({})", tape.path.display(), tape.sink.truck.report());
                if !tape.params.is_empty() {
                    let mut csv = String::from("seconds,torque_x,torque_zero,rpm,load,brake,turbo,play,cab\n");
                    for r in &tape.params {
                        csv.push_str(&r.iter().map(|v| format!("{v:.4}")).collect::<Vec<_>>().join(","));
                        csv.push('\n');
                    }
                    let path = tape.path.with_extension("params.csv");
                    match std::fs::write(&path, csv) {
                        Ok(()) => println!("sound: engine event parameters per frame in {}", path.display()),
                        Err(e) => println!("sound: {} not written: {e}", path.display()),
                    }
                }
                println!("{report}");
                Some(report.pass())
            }
            Err(e) => {
                println!("sound: {} not written: {e:#}", tape.path.display());
                println!("SOUND FAIL");
                Some(false)
            }
        }
    }
}

/// The sound keys, read from the keyboard's state while the window is in
/// front. A stand-in until `wts-input` has actions for them.
mod keys {
    #[derive(Default, Clone, Copy)]
    pub struct Pressed {
        pub mute: bool,
        pub left: bool,
        pub right: bool,
    }

    #[derive(Default)]
    pub struct Keys {
        down: [bool; 3],
        pub horn: bool,
    }

    impl Keys {
        /// Keys that went down since the last call; also refreshes `horn`.
        #[cfg(windows)]
        pub fn poll(&mut self) -> Pressed {
            #[link(name = "user32")]
            unsafe extern "system" {
                fn GetAsyncKeyState(key: i32) -> i16;
            }
            // SAFETY: GetAsyncKeyState takes any virtual-key code and has no other preconditions.
            let down = |key: i32| unsafe { GetAsyncKeyState(key) } < 0;
            // M, [ and ] on a US layout.
            let now = [down(0x4D), down(0xDB), down(0xDD)];
            let hit = [now[0] && !self.down[0], now[1] && !self.down[1], now[2] && !self.down[2]];
            self.down = now;
            self.horn = down(0x48);
            Pressed { mute: hit[0], left: hit[1], right: hit[2] }
        }

        #[cfg(not(windows))]
        pub fn poll(&mut self) -> Pressed {
            let _ = self.down;
            Pressed::default()
        }
    }
}

/// The player's own volumes: `s_master_volume` and the per-bus `s_*_volume` of the profile given by `--profile DIR` (the
/// profile's `config_local.cfg`, then `config.cfg`); the registration defaults when there is no profile or no line.
fn profile_faders() -> crate::mixer_bus::Faders {
    let args: Vec<String> = std::env::args().collect();
    let Some(dir) = args.iter().position(|a| a == "--profile").and_then(|i| args.get(i + 1)) else { return crate::mixer_bus::Faders::default() };
    let dir = std::path::Path::new(dir);
    let text = [crate::radio::game_radio::GLOBAL_CONFIG_FILE, crate::radio::game_radio::PROFILE_CONFIG_FILE].iter().map(|n| std::fs::read_to_string(dir.join(n)).unwrap_or_default()).collect::<Vec<_>>().join("\n");
    let f = crate::mixer_bus::Faders::from_config(&text);
    println!("sound: faders from {} (engine {:.3}, effects {:.3}, interior {:.3})", dir.display(), f.engine, f.effects, f.interior);
    f
}
