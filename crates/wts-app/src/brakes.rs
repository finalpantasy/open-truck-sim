//! Engine brake and retarder keys, on the stock defaults: B held is the engine brake, `;` and `'`
//! step the retarder up and down (key names from the game's `/def/default_input_setup.sii`, read
//! as data). The keys set a few atomics; the simulation thread reads them once a step
//! ([`apply`]) and the sound reads [`sound`]. Nothing here allocates.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

static ENGINE: AtomicBool = AtomicBool::new(false);
static RETARDER: AtomicU8 = AtomicU8::new(0);
/// Retarder levels of the truck in the simulation (0: it has none), written by [`apply`].
static LEVELS: AtomicU8 = AtomicU8::new(0);

/// The engine brake key went down or up.
pub fn engine_brake(down: bool) {
    if ENGINE.swap(down, Relaxed) != down {
        println!("engine brake: {}", if down { "on" } else { "off" });
    }
}

/// A retarder key: one level up or down.
pub fn retarder(up: bool) {
    let levels = LEVELS.load(Relaxed);
    if levels == 0 {
        println!("retarder: this truck's transmission has none");
        return;
    }
    let now = RETARDER.load(Relaxed);
    let next = if up { (now + 1).min(levels) } else { now.saturating_sub(1) };
    RETARDER.store(next, Relaxed);
    println!("retarder: level {next} of {levels}");
}

/// The retarder level and the truck's level count, for a dash or HUD lamp.
#[allow(dead_code)] // read by the HUD when it gets a retarder lamp
pub fn retarder_level() -> (u8, u8) {
    (RETARDER.load(Relaxed), LEVELS.load(Relaxed))
}

/// Once a simulation step: hands the keys' state to the truck.
pub fn apply(truck: &mut wts_drive::Truck) {
    let levels = truck.spec().gearbox.retarder.min(255) as u8;
    LEVELS.store(levels, Relaxed);
    engine(truck);
    // truck-physics GA-3 [code]: hold control gives b = 1; the retarder position gives r = n / retarder, or the transmission's
    // `auxiliary_brakes` entry (retarder level and an engine-brake part).
    let (r, b_aux) = wts_drive::phys_partial::retarder_held_levels(u32::from(RETARDER.load(Relaxed)), u32::from(levels), &truck.spec().gearbox.aux_brakes);
    truck.set_engine_brake(if ENGINE.load(Relaxed) { 1.0 } else { b_aux });
    truck.set_retarder(r);
}

/// Engine brake level for the sound, 0 to 1: it only works off the throttle.
pub fn sound(throttle: f32) -> f32 {
    if ENGINE.load(Relaxed) && throttle <= 0.01 { 1.0 } else { 0.0 }
}

// ---- engine key (stock E) ---------------------------------------------------------

static TOGGLE: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(true);
static CRANKING: AtomicBool = AtomicBool::new(false);

/// The engine key: switches the engine off when it runs, cranks it when it does not.
pub fn engine_key() {
    TOGGLE.store(true, Relaxed);
}

/// Once a simulation step, after [`apply`]'s caller has the truck: carries out the engine key and
/// publishes the engine state for the sound and the dash.
pub fn engine(truck: &mut wts_drive::Truck) {
    if TOGGLE.swap(false, Relaxed) {
        if truck.engine_running() {
            truck.set_engine(false);
            println!("engine: off");
        } else if !truck.cranking() {
            truck.set_engine(true);
            println!("engine: cranking for {:.1} s", wts_drive::truck::CRANK_SECONDS);
        }
    }
    let running = truck.engine_running();
    if RUNNING.swap(running, Relaxed) != running && running {
        println!("engine: running");
    }
    CRANKING.store(truck.cranking(), Relaxed);
}

/// The engine is running: for the sound's `engine_on` and a dash that goes dark when it is off.
pub fn engine_running() -> bool {
    RUNNING.load(Relaxed)
}

/// The starter is turning: a dash lamp or starter sound would read this.
#[allow(dead_code)]
pub fn cranking() -> bool {
    CRANKING.load(Relaxed)
}

/// The engine brake level 0 or 1 (key held): the third brake source of the brake lamp (lamp-wiring 3, `[inferred]`).
pub fn engine_brake_level() -> f32 {
    f32::from(u8::from(ENGINE.load(Relaxed)))
}
