//! Scenario `brakecheck` (plan §1 complaints 2 and 6, §3 reaction and IDM+): (a) a mixed platoon at 65 mph
//! whose leader brakes hard to a stop, (b) a cut-in 10-15 m ahead of a follower, (c) the player's truck as
//! leader brakes and AI followers must not crash. Preset::Realistic as shipped; nothing is tuned.

use crate::core::{flag, Rng, VehClass, VehId};
use crate::models::Registry;
use crate::params::Preset;
use crate::road::{self, MPH};
use crate::sim::{Config, Event, World};
use crate::stats::{Metric, Samples, Target};

const LIMIT: f32 = 65.0 * MPH;

fn metric(name: &str, value: f32, unit: &'static str, target: Target, source: &'static str) -> Metric {
    Metric { name: name.to_string(), value, unit, target, source }
}

fn world(road: road::Road, seed: u64) -> World {
    let prm = Preset::Realistic.params([]).expect("realistic preset parses");
    World::with_params(road, 256, seed, Config::default(), prm, &Registry::research()).expect("research models")
}

/// What one trial saw.
struct Trial {
    crashes: u32,
    /// Smallest bumper gap between any follower and its leader (m).
    min_gap: f32,
    /// Hardest AI deceleration (m/s2).
    peak_decel: f32,
    /// Reaction delays drawn during the trial (s).
    reactions: Vec<f32>,
}

impl Trial {
    fn new() -> Self {
        Trial { crashes: 0, min_gap: f32::INFINITY, peak_decel: 0.0, reactions: Vec::new() }
    }
}

fn count_crashes(w: &World) -> u32 {
    w.events.iter().filter(|e| matches!(e, Event::Crash { .. })).count() as u32
}

/// Watches `react_left` for new reaction delays: the model sets `react_left = delay - dt` the step a delay
/// starts, so a rise from <= 0 to > 0 gives the delay actually used.
struct ReactionWatch {
    prev: Vec<f32>,
}

impl ReactionWatch {
    fn new(w: &World) -> Self {
        Self { prev: w.fleet.react_left.clone() }
    }
    fn update(&mut self, w: &World, out: &mut Vec<f32>) {
        for i in 0..w.fleet.high {
            let now = w.fleet.react_left[i];
            if w.fleet.alive(i) && self.prev[i] <= 0.0 && now > 0.0 {
                out.push(now + w.cfg.dt);
            }
            self.prev[i] = now;
        }
    }
}

fn observe(w: &World, ids: &[VehId], t: &mut Trial) {
    t.crashes += count_crashes(w);
    for &id in ids {
        let i = id as usize;
        if !w.fleet.alive(i) {
            continue;
        }
        if w.fleet.flags[i] & flag::PLAYER == 0 {
            t.peak_decel = t.peak_decel.max(-w.fleet.a[i]);
        }
        if let Some(l) = w.leader(id) {
            t.min_gap = t.min_gap.min(l.gap);
        }
    }
}

/// AI leader forced to brake at `decel` m/s2 (to a stop), applied after the step that moved it freely: the
/// speed is lowered from its pre-step value and the position corrected by the same speed change.
fn override_brake(w: &mut World, id: VehId, decel: f32, dt: f32) {
    let i = id as usize;
    let v_pre = w.fleet.v[i] - w.fleet.a[i] * dt;
    let v_new = (v_pre - decel * dt).max(0.0);
    let dv = v_new - w.fleet.v[i];
    w.fleet.s[i] += 0.5 * dv * dt;
    w.fleet.v[i] = v_new;
    w.fleet.a[i] = if v_new > 0.0 { -decel } else { 0.0 };
}

/// Platoon of `n` mixed vehicles at 65 mph, front car at s = 2500, one lane, 2.2 s spacing (so the pool accepts it; IDM+ compresses it). With
/// `player_lead` the leader is the player's truck driven by `drive_player`; otherwise an AI vehicle whose
/// speed is overridden after each step (a scripted brake check).
fn platoon(seed: u64, n: usize, decel: f32, player_lead: bool) -> Trial {
    let mut w = world(road::freeway(1, 5000.0, LIMIT), seed);
    let mut rng = Rng::new(seed ^ 0xB4A4_ECC0);
    let mut ids: Vec<VehId> = Vec::new();
    let mut s = 2500.0;
    for k in 0..n {
        let class = if rng.chance(0.3) { VehClass::Truck } else { VehClass::Car };
        let id = if k == 0 && player_lead { w.spawn_player(0, s, LIMIT) } else { w.spawn(0, s, LIMIT, class) };
        ids.push(id.expect("platoon slot is free"));
        s -= LIMIT * 2.2;
    }
    let lead = ids[0];
    let mut t = Trial::new();
    let mut watch = ReactionWatch::new(&w);
    let dt = w.cfg.dt;
    let settle = 20.0;
    while w.t < settle + 30.0 {
        let braking = w.t >= settle;
        if player_lead {
            let v = w.fleet.v[lead as usize];
            let a = if braking {
                if v > 0.05 { -decel } else { 0.0 }
            } else {
                ((LIMIT - v) * 0.5).clamp(-1.0, 1.0)
            };
            w.drive_player(lead, a, None, false);
        }
        w.step();
        if braking && !player_lead {
            override_brake(&mut w, lead, decel, dt);
        }
        watch.update(&w, &mut t.reactions);
        observe(&w, &ids, &mut t);
    }
    t
}

/// Cut-in: a follower at 65 mph; a slower car appears `gap` m in front of its bumper at speed `v_cut`.
/// The cutter is spawned far ahead in the same lane and moved back, which keeps the lane order intact.
fn cut_in(seed: u64, gap: f32, v_cut: f32, follower_class: VehClass) -> Trial {
    let mut w = world(road::freeway(2, 5000.0, LIMIT), seed);
    let f = w.spawn(0, 1000.0, LIMIT, follower_class).expect("free");
    let far = w.spawn(0, 1300.0, v_cut, VehClass::Car).expect("free");
    let mut t = Trial::new();
    let mut watch = ReactionWatch::new(&w);
    for _ in 0..30 {
        w.step();
    }
    let sf = w.fleet.s[f as usize];
    w.fleet.s[far as usize] = sf + gap + w.fleet.length[far as usize];
    w.fleet.v[far as usize] = v_cut;
    for _ in 0..(20.0 / w.cfg.dt) as usize {
        w.step();
        watch.update(&w, &mut t.reactions);
        t.crashes += count_crashes(&w);
        if w.fleet.alive(f as usize) {
            t.peak_decel = t.peak_decel.max(-w.fleet.a[f as usize]);
            if let Some(l) = w.leader(f) {
                t.min_gap = t.min_gap.min(l.gap);
            }
        }
    }
    t
}

pub fn run(seed: u64, quick: bool) -> Vec<Metric> {
    let trials = if quick { 2 } else { 24 };
    let mut ms = Vec::new();

    // (a) AI leader brake check; platoon 10-20, decel 6-8 m/s2.
    let (mut crashes, mut min_gap, mut peak) = (0u32, f32::INFINITY, 0.0f32);
    let mut react = Samples::with_capacity(5000);
    for k in 0..trials {
        let n = 10 + (k * 3) % 11;
        let decel = 6.0 + (k % 3) as f32;
        let t = platoon(seed.wrapping_add(k as u64), n, decel, false);
        crashes += t.crashes;
        min_gap = min_gap.min(t.min_gap);
        peak = peak.max(t.peak_decel);
        for r in t.reactions {
            react.push(r);
        }
    }
    ms.push(metric("brake check (a) crashes", crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    ms.push(metric("brake check (a) minimum gap", min_gap, "m", Target::AtLeast(0.0), "no body contact"));
    ms.push(metric("brake check (a) hardest follower deceleration", peak, "m/s2", Target::Info, "vehicle limit 9 m/s2 (cars), 7 (trucks)"));
    ms.push(metric("brake check (a) reaction delays drawn", react.n as f32, "", Target::Info, "reported only"));
    ms.push(metric("brake check (a) reaction delay mean", react.mean(), "s", Target::Info, "Green 2000: 0.7 s expected, 1.25 s unexpected"));
    ms.push(metric("brake check (a) reaction delay 10th percentile", react.percentile(0.10), "s", Target::Info, "Green 2000"));
    ms.push(metric("brake check (a) reaction delay 90th percentile", react.percentile(0.90), "s", Target::Info, "Green 2000"));

    // (b) Cut-in 10-15 m ahead, cutter 0-4.5 m/s slower.
    let (mut crashes, mut worst, mut min_gap) = (0u32, 0.0f32, f32::INFINITY);
    let mut decels = Samples::with_capacity(1000);
    let n_cut = if quick { 3 } else { 24 };
    for k in 0..n_cut {
        let gap = 10.0 + (k % 6) as f32;
        let v_cut = LIMIT - (k % 4) as f32 * 1.5;
        let class = if k % 3 == 2 { VehClass::Truck } else { VehClass::Car };
        let t = cut_in(seed.wrapping_add(500 + k as u64), gap, v_cut, class);
        crashes += t.crashes;
        worst = worst.max(t.peak_decel);
        min_gap = min_gap.min(t.min_gap);
        decels.push(t.peak_decel);
    }
    ms.push(metric("cut-in (b) crashes", crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    ms.push(metric("cut-in (b) minimum gap", min_gap, "m", Target::AtLeast(0.0), "no body contact"));
    ms.push(metric("cut-in (b) follower peak decel (mean)", decels.mean(), "m/s2", Target::Info, "reported only"));
    ms.push(metric("cut-in (b) follower peak decel (95th percentile)", decels.percentile(0.95), "m/s2", Target::AtMost(4.0), "task brief: under about 4 m/s2 where physically possible (IDM+ CAH, Kesting 2010)"));
    ms.push(metric("cut-in (b) follower peak decel (worst)", worst, "m/s2", Target::Info, "reported only"));

    // (c) Player truck as leader brakes; AI followers behind.
    let (mut crashes, mut min_gap, mut peak) = (0u32, f32::INFINITY, 0.0f32);
    let n_c = if quick { 2 } else { 12 };
    for k in 0..n_c {
        let n = 8 + (k * 2) % 9;
        let decel = 6.0 + (k % 3) as f32 * 0.5;
        let t = platoon(seed.wrapping_add(900 + k as u64), n, decel, true);
        crashes += t.crashes;
        min_gap = min_gap.min(t.min_gap);
        peak = peak.max(t.peak_decel);
    }
    ms.push(metric("player brake (c) AI crashes", crashes as f32, "", Target::AtMost(0.0), "plan §4 complaint rule"));
    ms.push(metric("player brake (c) minimum gap", min_gap, "m", Target::AtLeast(0.0), "no body contact"));
    ms.push(metric("player brake (c) hardest AI deceleration", peak, "m/s2", Target::Info, "vehicle limit 9 m/s2 (cars), 7 (trucks)"));
    ms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(ms: &[Metric], name: &str) -> f32 {
        ms.iter().find(|m| m.name == name).unwrap_or_else(|| panic!("missing {name}")).value
    }

    #[test]
    fn quick_brake_check_and_player_brake_have_no_crashes() {
        let ms = run(1, true);
        assert_eq!(val(&ms, "brake check (a) crashes"), 0.0);
        assert_eq!(val(&ms, "player brake (c) AI crashes"), 0.0);
        assert!(val(&ms, "brake check (a) reaction delays drawn") > 0.0, "followers must draw reaction delays");
        assert!(val(&ms, "cut-in (b) minimum gap").is_finite());
    }
}
