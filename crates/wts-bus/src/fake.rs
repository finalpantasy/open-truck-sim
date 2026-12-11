//! A fake engine for examples, tests and benches: registers the three M1
//! channels and publishes values that are a pure function of the tick.

use crate::bus::{Bus, BusError, ChannelDesc, Publisher, Stamp};
use crate::schema::{CAMERA, Camera, FRAME_STATS, FrameStats, STREAM_STATE, StreamState};

/// Sim tick rate of the fake engine.
pub const TICK_HZ: u64 = 60;

/// Stamp of tick `tick` at 60 Hz. Integer math only.
pub fn stamp(tick: u64) -> Stamp {
    Stamp { tick, time_ns: tick * 1_000_000_000 / TICK_HZ }
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The values the fake engine publishes at `tick`. They include floats with
/// arbitrary bit patterns, so a transport that rounds anything shows up.
pub fn values(tick: u64) -> (Camera, FrameStats, StreamState) {
    let r = mix(tick);
    let wild = f64::from_bits(r);
    let wild32 = f32::from_bits(r as u32);
    let camera = Camera {
        position: [tick as f64 * 0.1 + 1.0e7 / 3.0, if wild.is_finite() { wild } else { 0.5 }, (tick as f64 * 0.01).sin() * 1.0e-9],
        orientation: [if wild32.is_finite() { wild32 } else { 0.25 }, 0.1 * tick as f32, -0.0, 1.0 / 3.0],
        fov_y: std::f32::consts::FRAC_PI_3,
        aspect: 16.0 / 9.0,
    };
    let frame = FrameStats { frame: tick, cpu_frame_ns: 2_000_000 + r % 1_000_003, gpu_frame_ns: u64::MAX - r % 977 };
    let stream = StreamState {
        sectors_loaded: 40 + (tick % 9) as u32,
        sectors_loading: (r % 5) as u32,
        sectors_queued: (r % 17) as u32,
        camera_sector: [-24 + (tick / 600) as i32, i32::MIN + (r % 3) as i32],
    };
    (camera, frame, stream)
}

/// The fake engine's publishers.
pub struct FakeWorld {
    pub camera: Publisher<Camera>,
    pub frame_stats: Publisher<FrameStats>,
    pub stream_state: Publisher<StreamState>,
}

impl FakeWorld {
    /// Registers `camera` (replaceable), `frame_stats` and `stream_state`.
    pub fn register(bus: &Bus) -> Result<FakeWorld, BusError> {
        Ok(FakeWorld {
            camera: bus.register(ChannelDesc::state(CAMERA.0, CAMERA.1).replaceable())?,
            frame_stats: bus.register(ChannelDesc::state(FRAME_STATS.0, FRAME_STATS.1))?,
            stream_state: bus.register(ChannelDesc::state(STREAM_STATE.0, STREAM_STATE.1))?,
        })
    }

    /// Publishes all three channels for `tick`.
    pub fn step(&mut self, tick: u64) -> Result<(), BusError> {
        let (camera, frame, stream) = values(tick);
        let at = stamp(tick);
        self.camera.publish(at, &camera)?;
        self.frame_stats.publish(at, &frame)?;
        self.stream_state.publish(at, &stream)?;
        Ok(())
    }
}
