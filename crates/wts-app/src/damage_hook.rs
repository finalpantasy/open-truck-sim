//! Collision damage on the live truck: the obstacle contact step's closing speed goes through the landed
//! `wts-damage` rules and the HUD truck damage value follows (damage-complete DC-01 steps 1, 3, 7, 8 and DC-03).
//! Not wired yet: wear (DC-07, needs the integrity odometer), trailer and cargo (DC-02, DC-06). Stubs: the light-object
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
}

impl Default for Hook {
    fn default() -> Hook {
        Hook { damage: TruckDamage::default(), data: Data::default(), timer: wts_damage::HIT_TIMER_SPAWN }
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

    /// Per frame: `orientation` is the truck's quaternion (x, y, z, w), `real_dt` real seconds.
    pub fn frame(&mut self, orientation: [f32; 4], real_dt: f32) {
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
}
