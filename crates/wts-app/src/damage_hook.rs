//! Collision damage on the live truck: the obstacle contact step's closing speed goes through the landed
//! `wts-damage` rules and the HUD truck damage value follows (damage-complete DC-01 steps 1, 3, 7, 8 and DC-03).
//! Wear (DC-07) runs on driven distance times the game time scale. Not wired yet: trailer and cargo (DC-02, DC-06). Stubs: the light-object
//! flag and the soft-vehicle count (DC-04, DC-05: the contact report carries no body class), the integrity odometer
//! (`g` = 1, no odometer in play). Runs only without `--rules`, whose own damage state feeds the HUD instead.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use wts_damage::{Data, TruckDamage};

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
    data: Data,
    timer: f32,
    /// Game km driven since the last whole km was applied as wear.
    game_km: f64,
}

impl Default for Hook {
    fn default() -> Hook {
        Hook { damage: TruckDamage::default(), data: Data::default(), timer: wts_damage::HIT_TIMER_SPAWN, game_km: 0.0 }
    }
}

impl Hook {
    /// Hit damage `d` for a contact of closing speed `v` and truck up-axis vertical part `h`; spreads it and starts the timer.
    fn hit(&mut self, v: f32, h: f32) -> Option<f32> {
        if wts_damage::contact_skipped(false, self.timer, [0, 0], false) {
            return None;
        }
        let d = wts_damage::truck_contact_damage(&self.data, v, h, false, 0)?;
        self.damage.spread_with(d, 1.0, &self.data);
        self.timer = wts_damage::TRUCK_HIT_TIMER;
        Some(d)
    }

    /// DC-07: `step_m` driven this frame at `speed` m/s. The odometer counts game km (driven km times the game time scale,
    /// 20 moving on the open road, wts-rules time_scale; stub: never in a city, see reader-questions DC-wear-city); each
    /// whole km is one wear call. Stubs: `g` = 1 (no integrity odometer in play), no lifted wheel (worn fraction 1).
    fn drive(&mut self, step_m: f32, speed: f32) {
        self.game_km += f64::from(step_m) / 1000.0 * f64::from(wts_rules::fuel::time_scale(speed, false, true));
        let n = self.game_km.floor();
        if n >= 1.0 {
            self.game_km -= n;
            self.damage.wear_with(n as f32, 1.0, 1.0, &self.data);
        }
    }

    /// Per frame:`orientation` is the truck's quaternion (x, y, z, w), `real_dt` real seconds.
    pub fn frame(&mut self, orientation: [f32; 4], real_dt: f32, step_m: f32, speed: f32) {
        self.drive(step_m, speed);
        self.timer = wts_damage::hit_timer_step(self.timer, real_dt);
        let v = f32::from_bits(PENDING.swap(0, Relaxed));
        let [x, _, z, _] = orientation;
        if let Some(d) = self.hit(v, 1.0 - 2.0 * (x * x + z * z)) {
            println!("damage: hit at {v:.2} m/s, d {d:.4}, truck core {:.4}", self.damage.core());
            crate::hud_stock::feed::damage(self.damage.core(), 0.0, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DC-01 acceptance: a level side hit at 10 m/s on an upright truck gives d 0.42 and chassis 0.441.
    #[test]
    fn side_hit_at_ten_gives_the_spec_numbers_and_the_timer_gates_the_next() {
        let mut h = Hook::default();
        let d = h.hit(10.0, 0.0).unwrap();
        assert!((d - 0.42).abs() < 1e-5, "{d}");
        assert!((h.damage.chassis.damage - 0.42).abs() < 1e-5 && (h.damage.chassis.unfixable - 0.021).abs() < 1e-5);
        assert!(h.hit(10.0, 0.0).is_none(), "inside the 0.4 s timer");
        h.timer = -1.0;
        assert!(h.hit(1.0, 0.0).is_none(), "under 1.38 m/s");
    }

    /// DC-07: wear applies whole game km at g 1; 1,200 game km give 1200 x 2e-6 on engine and wheel.
    #[test]
    fn wear_applies_whole_game_km_at_the_open_road_scale() {
        let mut h = Hook::default();
        h.drive(40.0, 20.0); // 0.8 game km: not yet a whole km
        assert_eq!(h.damage.engine.damage, 0.0);
        for _ in 0..24 { h.drive(2500.0, 20.0); } // 24 x 50 game km
        assert!((h.damage.engine.damage - 1200.0 * 2e-6).abs() < 1e-5, "{}", h.damage.engine.damage);
        assert!((h.damage.wheels.damage - h.damage.engine.damage).abs() < 1e-6);
    }
}
