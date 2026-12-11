//! Sound for Open Truck Sim. `docs/audio.md` has the survey of the game's
//! sound data and the plan; this crate is the part that does not depend on it.
//!
//! - [`mixer`]: voices (gain, pitch, looping, 3D position, Doppler) mixed to
//!   stereo on the audio thread, fed from the game thread through a wait-free
//!   command queue. No allocation, lock or system call in the callback.
//! - [`limiter`]: the look-ahead limiter on the mixer's output.
//! - [`device`]: sound card output (feature `device`, on by default).
//! - [`decode`]: WAV, Ogg Vorbis and FSB5 sample decoders.
//! - [`fsb5`]: the sample table of an FMOD Studio `.bank` file.
//! - [`vorbis_setup`]: the Vorbis setup headers those samples need.
//! - [`truck_sound`]: the state a truck hands to sound each frame, and the trait that turns it into voices.
//! - [`cab_eq`]: the cab window filters and level (the truck's `interior/sound_effects_units.sui`).
//! - [`truck_slots`]: the truck's own sound slots (its `sound.sui` lists), played as the bank events they name.
//! - [`truck_synth`]: the implementation that works today (synthesized loops, real one-shots by name).
//! - [`session`]: what a running game holds: device, truck sound, mute, volume, the WAV check.
//! - [`measure`]: level, clipping, gap and pitch checks of a rendered run.
//!
//! ```no_run
//! use std::sync::Arc;
//! use wts_audio::{Config, Sound, VoiceParams};
//! let (mut audio, _output) = wts_audio::device::open(Config::default()).unwrap();
//! let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.2).collect();
//! let tone = Arc::new(Sound::new(48_000, 1, tone));
//! let voice = audio.play(&tone, VoiceParams::default(), true).unwrap();
//! // Each game frame: move it, then take back the voices that ended.
//! audio.set(voice, VoiceParams { pitch: 1.5, ..VoiceParams::default() }).ok();
//! audio.collect();
//! ```

pub mod bindings;
pub mod cab_eq;
pub mod cab_triggers;
pub mod decode;
pub mod engine_brake;
pub mod engine_feed;
pub mod event_cap;
#[cfg(feature = "device")]
pub mod device;
pub mod fev;
pub mod fev_play;
pub mod fsb5;
pub mod limiter;
pub mod map_sound;
pub mod measure;
pub mod radio;
pub mod mixer;
pub mod mixer_bus;
pub mod session;
pub mod truck_buses;
pub mod truck_events;
pub mod truck_slots;
pub mod truck_sound;
pub mod truck_synth;
pub mod vorbis_setup;

pub use mixer::{Command, Config, Handle, Listener, Mixer, QueueFull, Sound, Spatial, Stats, VoiceId, VoiceParams};
