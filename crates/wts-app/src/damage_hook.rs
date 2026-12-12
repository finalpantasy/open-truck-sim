//! Collision damage on the live truck: the obstacle contact step's closing speed goes through the landed
//! `wts-damage` rules and the HUD truck damage value follows (damage-complete DC-01 steps 1, 3, 7, 8 and DC-03).
//! Wear (DC-07) runs on driven distance times the game time scale. Truck hits spill into an attached trailer and its active cargo (DC-01, DC-03, DC-06). Separate trailer contacts remain unwired because the live contact callback reports truck obstacles only. Stubs: the light-object
//! flag and the soft-vehicle count (DC-04, DC-05: the contact report carries no body class), and lifted wheels.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use wts_damage::{Data, TrailerDamage, TruckDamage};

/// Largest speed taken out of the truck in one obstacle tick since the last frame, m/s (f32 bits, never negative).
static PENDING: AtomicU32 = AtomicU32::new(0);

/// Simulation thread: one tick's hardest contact.
pub fn note(v: f32) {
    if v > 0.0 {
        PENDING.fetch_max(v.to_bits(), Relaxed); // non-negative f32 bits order like the values
    }
}

pub struct Hook {
    damage: TruckDamage,
    trailer: TrailerDamage,
    cargo_damage: f32,
    job_active: bool,
    data: Data,
    timer: f32,
    /// Separate integrity odometers, including the fractional game km from the save.
    truck_km: f64, trailer_km: f64,
}

impl Default for Hook {
    fn default() -> Hook {
        Hook { damage: TruckDamage::default(), trailer: TrailerDamage::default(), cargo_damage: 0.0, job_active: false, data: Data::default(), timer: wts_damage::HIT_TIMER_SPAWN, truck_km: 0.0, trailer_km: 0.0 }
    }
}

impl Hook {
    /// damage-complete DC-03, DC-06, DC-07. Restore the driven pair before the first contact.
    pub fn restore(&mut self, saved: &wts_rules::damage::DamageState, active_job: bool) {
        use wts_rules::damage::{CABIN, CHASSIS, ENGINE, TRANSMISSION, WHEELS, T_BODY, T_CHASSIS, T_WHEELS};
        let truck = |i: usize| wts_damage::Part { damage: saved.truck[i], unfixable: saved.truck_unfixable[i] };
        let trailer = |i: usize| wts_damage::Part { damage: saved.trailer[i], unfixable: saved.trailer_unfixable[i] };
        self.damage = TruckDamage { cabin: truck(CABIN), chassis: truck(CHASSIS), engine: truck(ENGINE), transmission: truck(TRANSMISSION), wheels: truck(WHEELS) };
        self.trailer = TrailerDamage { body: trailer(T_BODY), chassis: trailer(T_CHASSIS), wheels: trailer(T_WHEELS), ..Default::default() };
        self.truck_km = saved.odometer_km;
        self.trailer_km = saved.trailer_odometer_km;
        self.job_active = active_job;
        self.cargo_damage = if active_job { saved.cargo } else { 0.0 };
    }

    /// Hit damage `d` for a contact of closing speed `v` and truck up-axis vertical part `h`; spreads it and starts the timer.
    fn hit(&mut self, v: f32, h: f32, trailer_attached: bool, cargo_fragility: Option<f32>, trailer_g: f32) -> Option<f32> {
        if wts_damage::contact_skipped(false, self.timer, [0, 0], false) {
            return None;
        }
        let d = wts_damage::truck_contact_damage(&self.data, v, h, false, 0)?;
        self.damage.spread_with(d, wts_damage::integrity_factor(self.truck_km as f32), &self.data);
        if trailer_attached {
            let trailer_d = wts_damage::spillover(&self.data, d);
            self.trailer.spread_with(trailer_d, trailer_g, &self.data);
            if let Some(fragility) = cargo_fragility {
                self.cargo_damage = wts_damage::add_cargo(
                    self.cargo_damage,
                    wts_damage::cargo_damage_gain(&self.data, fragility, d, self.trailer.body.value()),
                );
            }
        }
        self.timer = wts_damage::TRUCK_HIT_TIMER;
        Some(d)
    }

    /// damage-complete DC-07. Each vehicle crosses its own whole-km boundaries.
    /// No lift state is supplied by the drive yet, so all wheel positions wear.
    fn drive(&mut self, step_m: f32, scale: f32, coupled: bool) {
        let km = f64::from(step_m) * f64::from(scale) / 1000.0;
        let advance = |total: &mut f64| {
            let before = total.floor();
            *total += km;
            (total.floor() - before) as f32
        };
        let n = advance(&mut self.truck_km);
        if n > 0.0 {
            self.damage.wear_with(n, wts_damage::integrity_factor(self.truck_km as f32), 1.0, &self.data);
        }
        if coupled {
            let n = advance(&mut self.trailer_km);
            if n > 0.0 {
                self.trailer.wear_with(n, wts_damage::integrity_factor(self.trailer_km as f32), &self.data);
            }
        }
    }

    fn set_job_cargo(&mut self, cargo_fragility: Option<f32>) {
        let job_active = cargo_fragility.is_some();
        if job_active != self.job_active || !job_active {
            self.cargo_damage = 0.0;
        }
        self.job_active = job_active;
    }

    /// Per frame:`orientation` is the truck's quaternion (x, y, z, w), `real_dt` real seconds.
    pub fn frame(&mut self, orientation: [f32; 4], real_dt: f32, step_m: f32, scale: f32, trailer_attached: bool, cargo_fragility: Option<f32>) {
        self.drive(step_m, scale, trailer_attached);
        self.set_job_cargo(cargo_fragility);
        self.timer = wts_damage::hit_timer_step(self.timer, real_dt);
        let v = f32::from_bits(PENDING.swap(0, Relaxed));
        let [x, _, z, _] = orientation;
        if let Some(d) = self.hit(v, 1.0 - 2.0 * (x * x + z * z), trailer_attached, cargo_fragility, wts_damage::integrity_factor(self.trailer_km as f32)) {
            println!("damage: hit at {v:.2} m/s, d {d:.4}, truck core {:.4}", self.damage.core());
        }
        crate::hud_stock::feed::damage(self.damage.core(), self.trailer.core(), self.cargo_damage);
    }

    pub fn truck_damage(&self) -> f32 { self.damage.core() }

    /// The live truck's wear rows (service_repair.rs prices them).
    pub fn truck(&self) -> &TruckDamage { &self.damage }

    /// DC-11 step 4: every repair row's damage goes to 0, the unfixable wear stays.
    pub fn repair_all(&mut self) {
        for p in [&mut self.damage.cabin, &mut self.damage.chassis, &mut self.damage.engine, &mut self.damage.transmission, &mut self.damage.wheels] {
            p.damage = 0.0;
        }
    }

    /// Test only (`--service-repair-script`, fires once, logged by the caller): damage on every truck part.
    pub fn shortcut_raise_damage(&mut self, d: f32) {
        for p in [&mut self.damage.cabin, &mut self.damage.chassis, &mut self.damage.engine, &mut self.damage.transmission, &mut self.damage.wheels] {
            p.damage = p.damage.max(d);
        }
    }

    pub fn cargo_damage(&self) -> f32 {
        self.cargo_damage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DC-01 acceptance: a level side hit at 10 m/s on an upright truck gives d 0.42 and chassis 0.441.
    #[test]
    fn side_hit_at_ten_gives_the_spec_numbers_and_the_timer_gates_the_next() {
        let mut h = Hook::default();
        let d = h.hit(10.0, 0.0, false, None, 1.0).unwrap();
        assert!((d - 0.42).abs() < 1e-5, "{d}");
        assert!((h.damage.chassis.damage - 0.42).abs() < 1e-5 && (h.damage.chassis.unfixable - 0.021).abs() < 1e-5);
        assert!(h.hit(10.0, 0.0, false, None, 1.0).is_none(), "inside the 0.4 s timer");
        h.timer = -1.0;
        assert!(h.hit(1.0, 0.0, false, None, 1.0).is_none(), "under 1.38 m/s");
    }

    #[test]
    fn truck_hit_spills_to_attached_trailer_and_damageable_cargo() {
        let mut h = Hook::default();
        let d = h.hit(10.0, 1.0, true, Some(0.5), 1.0).unwrap();
        assert!((h.damage.chassis.damage - d).abs() < 1e-6);
        assert!((h.trailer.chassis.damage - d * 0.2).abs() < 1e-6);
        let expected = wts_damage::cargo_damage_gain(&h.data, 0.5, d, h.trailer.body.value());
        assert!((h.cargo_damage - expected).abs() < 1e-7);
        assert!(h.hit(10.0, 1.0, true, Some(0.5), 1.0).is_none(), "inside the 0.4 s timer");
    }

    #[test]
    fn truck_hit_without_coupled_trailer_does_not_damage_trailer_or_job_cargo() {
        let mut h = Hook::default();
        h.hit(10.0, 1.0, false, Some(0.5), 1.0).unwrap();
        assert_eq!(h.trailer.core(), 0.0);
        assert_eq!(h.cargo_damage(), 0.0);
    }

    #[test]
    fn explicit_zero_fragility_and_new_job_reset() {
        let mut h = Hook::default();
        h.set_job_cargo(Some(0.0));
        h.hit(10.0, 1.0, true, Some(0.0), 1.0).unwrap();
        assert_eq!(h.cargo_damage(), 0.0, "explicit zero fragility contributes no cargo damage");
        h.cargo_damage = 0.25;
        h.set_job_cargo(None);
        assert_eq!(h.cargo_damage(), 0.0, "cargo damage clears when the job ends");
        h.cargo_damage = 0.25;
        h.set_job_cargo(Some(0.5));
        assert_eq!(h.cargo_damage(), 0.0, "cargo damage starts at zero for the next job");
    }

    /// DC-07: wear applies whole game km at g 1; 1,200 game km give 1200 x 2e-6 on engine and wheel.
    #[test]
    fn wear_applies_whole_game_km_at_the_open_road_scale() {
        let mut h = Hook::default();
        h.drive(40.0, 20.0, false); // 0.8 game km: not yet a whole km
        assert_eq!(h.damage.engine.damage, 0.0);
        for _ in 0..24 { h.drive(2500.0, 20.0, false); } // 24 x 50 game km
        assert!((h.damage.engine.damage - 1200.0 * 2e-6).abs() < 1e-5, "{}", h.damage.engine.damage);
        assert!((h.damage.wheels.damage - h.damage.engine.damage).abs() < 1e-6);
    }
    /// damage-complete DC-03, DC-06 and DC-07, rules-complete R5F-6.
    #[test]
    fn loaded_pair_keeps_separate_odometer_boundaries_and_cargo() {
        let mut h = Hook::default();
        let mut save = wts_rules::damage::DamageState::default(); save.odometer_km = 309164.75; save.trailer_odometer_km = 300.25; save.cargo = 0.125;
        h.restore(&save, true);
        h.set_job_cargo(Some(0.5));
        assert_eq!(h.cargo_damage(), 0.125);
        h.drive(50.0, 3.0, true);
        assert_eq!(h.damage.engine.damage, 0.0);
        h.drive(10.0, 20.0, false);
        assert!((h.damage.engine.damage - 2e-6 * 1.309165).abs() < 1e-10);
        assert_eq!(h.trailer.wheels.damage, 0.0);
        assert!((h.trailer_km - 300.4).abs() < 1e-8);
        h.drive(31.0, 20.0, true);
        assert!(h.trailer.wheels.damage > 0.0);
        let d = h.hit(10.0, 0.0, true, None, wts_damage::integrity_factor(h.trailer_km as f32)).unwrap();
        assert!((h.damage.chassis.damage - d * 1.309165).abs() < 1e-6);
        assert!((h.trailer.chassis.damage - d * 0.2 * 1.000301).abs() < 1e-6);
    }
}
