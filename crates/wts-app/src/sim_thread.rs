//! The simulation thread and its shared box. Moved out of play.rs unchanged (split-hot).

use std::sync::{Condvar, Mutex};
use std::time::Instant;

use glam::{Quat, Vec3};
use wts_drive::{CollisionView, SteeringMode, TrailerState, Truck, TruckSpec, TruckState, Tuning};
use wts_input::Controls;

use super::{collide_view, job_menu, lift_axle, rules_hook, trailer_model};

pub(super) struct SimBox {
    // Frame thread to simulation.
    pub(super) steps: u32,
    pub(super) controls: Controls,
    pub(super) view: Option<CollisionView>,
    /// A new start: position and heading (x, z).
    pub(super) reset: Option<([f64; 3], [f64; 2])>,
    pub(super) quit: bool,
    // Simulation to frame thread.
    pub(super) prev: TruckState,
    pub(super) cur: TruckState,
    /// Steps run since the last start.
    pub(super) done: u64,
    pub(super) ticks: u64,
    pub(super) tick_us_sum: u64,
    pub(super) tick_us_max: u64,
    // Trailer hook: a couple / uncouple request in; the two latest trailer states and whether it is coupled out.
    pub(super) hitch: bool,
    /// Job menu hook 4 of 9: another trailer, to stand uncoupled where it was saved to.
    pub(super) new_hitch: Option<trailer_model::Hitch>,
    pub(super) tprev: TrailerState,
    pub(super) tcur: TrailerState,
    pub(super) coupled: bool,
    pub(super) resume: wts_drive::ResumeState,
}

pub(super) struct Sim {
    pub(super) state: Mutex<SimBox>,
    pub(super) wake: Condvar,
}

pub(super) fn standing(position: [f64; 3], heading: [f64; 2]) -> TruckState {
    let yaw = (-heading[0] as f32).atan2(-heading[1] as f32);
    TruckState { position, orientation: Quat::from_rotation_y(yaw).to_array(), ..TruckState::default() }
}

pub(super) fn sim_thread(sim: &Sim, mut spec: TruckSpec, mode: SteeringMode, mut hitch: Option<trailer_model::Hitch>, mut resume_init: Option<wts_drive::ResumeState>) {
    wts_trace::thread_name("play sim");
    let mut truck: Option<Truck> = None;
    loop {
        let (n, controls, view, toggle) = {
            let mut b = sim.state.lock().unwrap();
            loop {
                if b.quit {
                    return;
                }
                if let Some((position, heading)) = b.reset.take() {
                    if let Some(s) = job_menu::company_truck::take_sim_spec() { spec = s; } // company truck hook (company_truck.rs): a desktop take drives the offer's truck
                    b.prev = standing(position, heading);
                    b.cur = b.prev;
                    b.done = 0;
                    b.steps = 0;
                    drop(b);
                    // Built outside the lock: the frame thread never waits for it.
                    let mut t = Truck::new(spec.clone(), Tuning::default(), position, heading);
                    t.set_steering_mode(mode);
                    let restored = resume_init.take().inspect(|r| { t.restore(r); if r.stalled { t.set_engine(false) } }).is_some(); // save hook: saved with the engine off, it stays off until E
                    let trailer = hitch.as_mut().map(|h| h.start(&mut t));
                    let rs = t.resume_state();
                    truck = Some(t);
                    b = sim.state.lock().unwrap();
                    if restored {
                        let q = Quat::from_array(rs.orientation);
                        let spd = Vec3::from(rs.velocity).dot(q * Vec3::NEG_Z);
                        (b.cur.orientation, b.cur.velocity, b.cur.angular_velocity, b.cur.gear, b.cur.rpm, b.cur.speed) =
                            (rs.orientation, rs.velocity, rs.angular_velocity, rs.gear, rs.rpm, spd);
                        b.prev = b.cur;
                    }
                    b.resume = rs;
                    if let Some((s, coupled)) = trailer {
                        (b.tprev, b.tcur, b.coupled) = (s, s, coupled);
                    }
                    continue;
                }
                if let Some(mut h) = b.new_hitch.take() {
                    if let Some(t) = truck.as_mut() {
                        t.detach_trailer();
                        let (s, coupled) = h.start(t);
                        (b.tprev, b.tcur, b.coupled) = (s, s, coupled);
                    }
                    hitch = Some(h);
                }
                if b.steps > 0 && truck.is_some() {
                    if let Some(view) = b.view.clone() {
                        let out = (b.steps, b.controls, view, std::mem::take(&mut b.hitch));
                        b.steps = 0;
                        b.controls.gear_up = false;
                        b.controls.gear_down = false;
                        break out;
                    }
                }
                b = sim.wake.wait(b).unwrap();
            }
        };
        let Some(truck) = truck.as_mut() else { continue };
        for i in 0..n {
            let _alloc_guard = crate::perf_guard::Guard::new("simulation tick");
            let mut c = controls;
            if i > 0 {
                (c.gear_up, c.gear_down) = (false, false);
            }
            if let Some(h) = hitch.as_mut() {
                h.hold(&mut c); // trailer hook: the truck stands after an uncouple
            }
            let t = Instant::now();
            crate::brakes::apply(truck); // engine brake and retarder keys (brakes.rs)
            lift_axle::apply(truck); // trailer lift axles (lift_axle.rs)
            truck.set_wetness(crate::weather::wetness()); // weather hook: road wetness for the tire grip (GA-7.5)
            let state = collide_view::tick(truck, c, &view); // collision hook
            rules_hook::sim_tick(truck); // rules hook
            crate::sound_extra::sim_tick(truck); // engine load from its own torque (sound-rules 1.3)
            let us = t.elapsed().as_micros() as u64;
            let rs = truck.resume_state();
            let trailer = hitch.as_mut().map(|h| h.tick(truck, &state, toggle && i == 0));
            let mut b = sim.state.lock().unwrap();
            if b.reset.is_some() {
                break;
            }
            b.prev = b.cur;
            b.cur = state;
            b.resume = rs;
            if let Some((s, coupled)) = trailer {
                (b.tprev, b.tcur, b.coupled) = (b.tcur, s, coupled);
            }
            b.done += 1;
            b.ticks += 1;
            b.tick_us_sum += us;
            b.tick_us_max = b.tick_us_max.max(us);
        }
    }
}

/// For `--fixed-step`: returns once the simulation has run every step issued so far, so the next frame's controls
/// come from the same state in every run.
pub(super) fn sim_settled(sim: &Sim, issued: u64) {
    loop {
        let b = sim.state.lock().unwrap();
        if b.done >= issued || b.reset.is_some() || b.quit {
            return;
        }
        drop(b);
        std::thread::yield_now();
    }
}
