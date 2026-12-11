//! The truck's state at a tick, as plain data, and the replay hash.

use xxhash_rust::xxh3::xxh3_64_with_seed;

/// Most wheel positions a truck has here (an axle side is one wheel; dual
/// tires count once).
pub const MAX_WHEELS: usize = 8;

/// The truck after a tick. Plain values only (`repr(C)`, fixed arrays), so it
/// can be published as a `wts-bus` telemetry record as it is. SI units.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TruckState {
    /// Ticks simulated so far (the first tick produces 1).
    pub tick: u64,
    /// Chassis origin (on the ground under the truck at rest), world frame, metres.
    pub position: [f64; 3],
    /// Chassis rotation as a quaternion (x, y, z, w). The chassis frame is +X right, +Y up, -Z forward.
    pub orientation: [f32; 4],
    /// Velocity of the centre of mass, world frame, m/s.
    pub velocity: [f32; 3],
    /// Angular velocity, world frame, rad/s.
    pub angular_velocity: [f32; 3],
    /// Wheel spin, rad/s, positive rolling forward. Order: axles front to back, left then right.
    pub wheel_speed: [f32; MAX_WHEELS],
    /// Suspension compression from full droop, metres.
    pub suspension: [f32; MAX_WHEELS],
    /// Load each wheel carries, newtons (0 in the air).
    pub wheel_load: [f32; MAX_WHEELS],
    pub wheel_count: u32,
    /// Selected gear: -1 reverse, 0 neutral, 1.. forward.
    pub gear: i32,
    /// Engine speed, rev/min.
    pub rpm: f32,
    /// Speed along the chassis forward axis, m/s (negative in reverse).
    pub speed: f32,
    /// Inputs as the simulation used them this tick.
    pub throttle: f32,
    pub brake: f32,
    pub steer: f32,
    /// Road-wheel steering angle at the axle centre, radians, positive right.
    pub steer_angle: f32,
    /// Torque through the clutch, N m (positive drives the wheels).
    pub clutch_torque: f32,
    /// Bit 0: a shift is in progress. Bit 1: parking brake. Bit 2: the body touched the ground.
    pub flags: u32,
    /// Ground-item tests made so far ([`TruckState::ground_item`]); a reader redoes its own part of the test when this
    /// changes. Not in the replay hash: nothing in the physics reads it.
    pub ground_checks: u32,
    /// The map item under the truck by the downward ray of gps-complete.md 15.1, as of the last test (every 0.1 s and
    /// on placement): the uid of the road or prefab whose ground the ray hit, 0 when it hit other ground or nothing.
    /// Not in the replay hash.
    pub ground_item: u64,
    /// Whether the last ground-item ray hit anything ([`TruckState::ground_item`]). On a miss stock writes nothing and
    /// keeps the item it had (15.1 pass 15). Not in the replay hash.
    pub ground_hit: bool,
    /// Transmission output (drive shaft) angular speed, rad/s, signed: final drive times the driven wheels' mean spin; the field the
    /// gearbox rpm match and the retarder sound read (sound-complete RQ-SF-1). Not in the replay hash.
    pub shaft_omega: f32,
}

impl TruckState {
    /// Folds this state into a running hash: every field, bit for bit.
    pub fn hash_into(&self, seed: u64) -> u64 {
        let mut b = [0u8; 256];
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            b[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        put(&self.tick.to_le_bytes());
        for v in self.position {
            put(&v.to_bits().to_le_bytes());
        }
        let f32s = self
            .orientation
            .iter()
            .chain(&self.velocity)
            .chain(&self.angular_velocity)
            .chain(&self.wheel_speed)
            .chain(&self.suspension)
            .chain(&self.wheel_load)
            .chain([&self.rpm, &self.speed, &self.throttle, &self.brake, &self.steer, &self.steer_angle, &self.clutch_torque]);
        for v in f32s {
            put(&v.to_bits().to_le_bytes());
        }
        put(&self.wheel_count.to_le_bytes());
        put(&self.gear.to_le_bytes());
        put(&self.flags.to_le_bytes());
        xxh3_64_with_seed(&b[..at], seed)
    }
}

/// The replay hash of a run: each tick's state folded in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplayHash(pub u64);

impl ReplayHash {
    pub fn push(&mut self, state: &TruckState) {
        self.0 = state.hash_into(self.0);
    }

    /// Folds a coupled trailer's state in, after the truck's of the same tick.
    pub fn push_trailer(&mut self, state: &TrailerState) {
        self.0 = state.hash_into(self.0);
    }
}

/// A coupled trailer after a tick. Plain values, as [`TruckState`]. SI units.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TrailerState {
    /// Trailer model origin, world frame, metres.
    pub position: [f64; 3],
    /// Rotation as a quaternion (x, y, z, w); the same axes as the truck's.
    pub orientation: [f32; 4],
    /// Velocity of the centre of mass, world frame, m/s.
    pub velocity: [f32; 3],
    /// Angular velocity, world frame, rad/s.
    pub angular_velocity: [f32; 3],
    /// Wheel spin, rad/s. Order: axles front to back, left then right.
    pub wheel_speed: [f32; MAX_WHEELS],
    /// Suspension compression from full droop, metres.
    pub suspension: [f32; MAX_WHEELS],
    /// Load each wheel carries, newtons.
    pub wheel_load: [f32; MAX_WHEELS],
    pub wheel_count: u32,
    /// Yaw, pitch and roll of the trailer against the truck, radians (yaw
    /// positive with the trailer's nose to the truck's left).
    pub articulation: [f32; 3],
    /// Distance between the truck's fifth wheel and the trailer's coupling point, metres.
    pub pivot_gap: f32,
    /// Bit 0: the trailer body touched the ground.
    pub flags: u32,
}

impl TrailerState {
    /// Folds this state into a running hash: every field, bit for bit.
    pub fn hash_into(&self, seed: u64) -> u64 {
        let mut b = [0u8; 256];
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            b[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        for v in self.position {
            put(&v.to_bits().to_le_bytes());
        }
        let f32s = self
            .orientation
            .iter()
            .chain(&self.velocity)
            .chain(&self.angular_velocity)
            .chain(&self.wheel_speed)
            .chain(&self.suspension)
            .chain(&self.wheel_load)
            .chain(&self.articulation)
            .chain([&self.pivot_gap]);
        for v in f32s {
            put(&v.to_bits().to_le_bytes());
        }
        put(&self.wheel_count.to_le_bytes());
        put(&self.flags.to_le_bytes());
        xxh3_64_with_seed(&b[..at], seed)
    }
}
