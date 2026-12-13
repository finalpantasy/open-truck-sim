//! The weather's road wetness and air temperature, handed to the truck on the simulation thread. The frame thread
//! publishes the two numbers once a frame ([`publish`]); the simulation reads them once a step ([`apply`]), the way
//! `brakes.rs` hands its keys over. Nothing here allocates.
//!
//! - Wetness feeds the tire grip rule (truck-physics GA-7.5a, `weather_grip`).
//! - The air temperature is `T_air` of the brake fade (truck-physics GA-8 item 1): the brakes start at it, cool toward it
//!   (less the height term) and fade with their heat.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

static WETNESS: AtomicU32 = AtomicU32::new(0);
/// Air temperature bits; NaN while no climate keyframes gave one (brake fade stays off).
static AIR: AtomicU32 = AtomicU32::new(f32::NAN.to_bits());

/// Frame thread: this frame's road wetness 0..1 and the air temperature in degrees C, if the climate gave one.
pub fn publish(wetness: f32, air_c: Option<f32>) {
    WETNESS.store(wetness.to_bits(), Relaxed);
    AIR.store(air_c.unwrap_or(f32::NAN).to_bits(), Relaxed);
}

/// Simulation thread, once a step.
pub fn apply(truck: &mut wts_drive::Truck) {
    truck.set_wetness(f32::from_bits(WETNESS.load(Relaxed)));
    let air = f32::from_bits(AIR.load(Relaxed));
    if air.is_finite() {
        let first = truck.engine_temperature().is_none();
        truck.set_air_temperature(air);
        if first {
            // Brake temperature starts at the ambient value (brake-torque 3.1): 0 is clamped up to it.
            truck.set_brake_temperature(0.0);
        }
    }
}
