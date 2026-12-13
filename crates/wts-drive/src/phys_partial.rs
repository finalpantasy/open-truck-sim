//! Settled rules of `truck-physics-complete.md` N1 to N4 and N6.1 to N6.4 as pure functions with tests
//! Parity: truck-physics-complete N6, 3.6.
//! (partial build: only rules tagged `[code]` or `[data]`). Open rules stay stubs below, each citing
//! its RUN id; they are not built.
//!
//! Coverage (spec rule -> where):
//! - N1 anti-slip throttle limit: [`antislip_target`], [`antislip_step`]; `truck.rs` calls them.
//! - N2 / N6.1 auto diff lock and spin test: [`AutoDiffLock`], [`diff_lock_spin`].
//! - N3 engine-brake level sources: [`engine_brake_sources`] (retarder level: `air_brake::retarder_level`).
//! - N6.2 positions and `auxiliary_brakes` tables: [`engine_brake_position_level`], [`AuxEntry`].
//!   The toggle, up and down controls are `controls::EngineBrake` and `controls::retarder_step`.
//! - N6.3 engine (oil) temperature: [`engine_temp_step`] (no consumer wired: the cold-idle boost
//!   reads it only when the truck carries the state; TP-03 is closed by reading).
//! - N6.4 wear term `d`: [`wear_term`]. N6.6: [`driveshaft_torque_scale`].
//! - N6.5 manual gearbox: not rebuilt here. `controls.rs` (driving-controls-complete 8.4) owns the
//!   H-shifter and its 0.95..1.05 / 0.97..1.03 and 0.8..1.2 windows (coordinator note 12-09); the
//!   requested-gear keep rule is `controls::hshifter_request`. Which handler is which: [`TP_11`].
//! - N6.7 trailer centre of mass: `mass::trailer_com`.

/// Open: which gearbox type uses the second H-shifter handler, what a grind shows and whether the gear
/// engages (N6.5). Not built until the stock check `TP-11` answers.
pub const TP_11: &str = "RUN TP-11";
/// Open: the size of the per-wheel carried torque `C` of N1 (read only in form). Measured by `TP-14`.
pub const TP_14: &str = "RUN TP-14";

/// N1: target `m* = clamp(C / T_d, 0.2, 1)` with a driven wheel spinning (speed ratio above 1.04), the
/// differential lock off and `g_anti_slip` on; otherwise 1. A drive torque of 0 or less gives 1.
pub fn antislip_target(anti_slip_on: bool, diff_locked: bool, driven_spin: bool, carried: f32, drive_torque: f32) -> f32 {
    if !anti_slip_on || diff_locked || !driven_spin || drive_torque <= 0.0 {
        return 1.0;
    }
    (carried / drive_torque).clamp(0.2, 1.0)
}

/// N1 update: a lower target applies at once; otherwise `m >= 0.99` goes to 1, else `0.05 m* + 0.95 m`.
pub fn antislip_step(m: f32, target: f32) -> f32 {
    if target < m {
        target
    } else if m >= 0.99 {
        1.0
    } else {
        0.05 * target + 0.95 * m
    }
}

/// N6.1: the automatic lock's spin test: truck at 1 km/h or less and the fastest and slowest driven wheel
/// speeds differ by more than 2 rad/s.
pub fn diff_lock_spin(speed_ms: f32, fastest: f32, slowest: f32) -> bool {
    speed_ms.abs() <= 1.0 / 3.6 && fastest - slowest > 2.0
}

/// N2: `g_auto_diff_lock` (default 0). While the accelerator is above 0.1 and the powertrain reports wheel
/// spin a timer adds the frame time; above 1.0 s the lock engages. A frame without both resets the timer.
/// An automatic lock releases once the speed exceeds 50 km/h.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AutoDiffLock {
    pub timer: f32,
    pub engaged_by_auto: bool,
}

/// What a frame of the automatic lock did (the HUD messages `auto_diff_lock_engaged` / `_disengaged`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoLockEvent {
    None,
    Engaged,
    Disengaged,
}

impl AutoDiffLock {
    /// `locked` is the truck's lock state, updated in place.
    pub fn step(&mut self, enabled: bool, accel: f32, spin: bool, speed_ms: f32, dt: f32, locked: &mut bool) -> AutoLockEvent {
        if !enabled {
            return AutoLockEvent::None;
        }
        if accel > 0.1 && spin {
            self.timer += dt;
        } else {
            self.timer = 0.0;
        }
        if self.timer > 1.0 && !*locked {
            *locked = true;
            self.engaged_by_auto = true;
            return AutoLockEvent::Engaged;
        }
        if self.engaged_by_auto && *locked && speed_ms.abs() * 3.6 > 50.0 {
            *locked = false;
            self.engaged_by_auto = false;
            return AutoLockEvent::Disengaged;
        }
        if !*locked {
            self.engaged_by_auto = false;
        }
        AutoLockEvent::None
    }
}

/// N3: engine-brake level `b`: the largest of the selected position's stored values (the larger of the two
/// stored; counts only in gear and with no accelerator input), `g_motor_brake_auto` (brake input above 0:
/// 1 with at most one engine-brake position, else the brake input) and the cruise request.
pub fn engine_brake_sources(stored: [f32; 2], in_gear: bool, accel: f32, auto_on: bool, brake_input: f32, positions: u32, cruise: f32) -> f32 {
    let selected = if in_gear && accel <= 0.0 { stored[0].max(stored[1]) } else { 0.0 };
    let auto = if auto_on && brake_input > 0.0 {
        if positions <= 1 { 1.0 } else { brake_input }
    } else {
        0.0
    };
    selected.max(auto).max(cruise).clamp(0.0, 1.0)
}

/// N6.2: level of position `n` without an `auxiliary_brakes` table: `n / count`, position clamped to the count.
pub fn engine_brake_position_level(n: u32, count: u32) -> f32 {
    if count == 0 { 0.0 } else { n.min(count) as f32 / count as f32 }
}

/// N6.2: one `auxiliary_brakes` entry: retarder level, engine-brake level, downshift flag (above 0 = on).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuxEntry {
    pub retarder: f32,
    pub engine_brake: f32,
    pub downshift: f32,
}

impl AuxEntry {
    pub fn downshift_on(&self) -> bool {
        self.downshift > 0.0
    }
}

/// N6.2: entry `n` of the table, the last entry past its end; `None` for an empty table.
pub fn aux_entry(table: &[AuxEntry], n: usize) -> Option<AuxEntry> {
    table.get(n).or_else(|| table.last()).copied()
}

/// N6.3: one step of the engine (oil) temperature `x`. Target with the engine running
/// `90 + 60 s_E + 0.005 u rpm`, engine off the ambient air; it moves by `(target - x)(1 - 2^(-dt/H))`,
/// `H` 360 s rising and 1500 s falling, only while 0.01 or more away. `dt` is frame time times time factor.
pub fn engine_temp_step(x: f32, running: bool, engine_damage: f32, throttle: f32, rpm: f32, ambient: f32, dt: f32) -> f32 {
    let target = if running { 90.0 + 60.0 * engine_damage.clamp(0.0, 1.0) + 0.005 * throttle * rpm } else { ambient };
    let d = target - x;
    if d.abs() < 0.01 {
        return x;
    }
    let h = if d > 0.0 { 360.0 } else { 1500.0 };
    x + d * (1.0 - (-dt / h).exp2())
}

/// N6.4: the wear term `d` of the torque: the engine's two damage values summed and clamped 0..1;
/// transmission damage does not enter.
pub fn wear_term(engine_damage_a: f32, engine_damage_b: f32) -> f32 {
    (engine_damage_a + engine_damage_b).clamp(0.0, 1.0)
}

/// N6.6: `g_driveshaft_torque` (default 0.0) scales the body torque from the averaged drive torque.
pub fn driveshaft_torque_scale(setting: f32, averaged_drive_torque: f32) -> f32 {
    setting * averaged_drive_torque
}

/// Truck-physics GA-3 [code]: the held levels of retarder position `n` (of `count`) as (retarder level, engine-brake level).
/// Without a transmission `auxiliary_brakes` table: `(n / count, 0)`. With one: entry `n - 1` (the last entry past the end)
/// gives the retarder level (first value) and an engine-brake part (second). Position 0 or no retarder gives (0, 0).
pub fn retarder_held_levels(n: u32, count: u32, table: &[[f32; 3]]) -> (f32, f32) {
    let n = n.min(count);
    if n == 0 || count == 0 {
        return (0.0, 0.0);
    }
    match table.get(n as usize - 1).or_else(|| table.last()) {
        Some(e) => (e[0], e[1]),
        None => (n as f32 / count as f32, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ga3_retarder_held_levels() {
        assert_eq!(retarder_held_levels(2, 3, &[]), (2.0 / 3.0, 0.0));
        assert_eq!(retarder_held_levels(0, 3, &[[0.5, 0.2, 0.0]]), (0.0, 0.0));
        assert_eq!(retarder_held_levels(1, 0, &[]), (0.0, 0.0));
        let t = [[0.5, 0.2, 0.0], [1.0, 0.4, 1.0]];
        assert_eq!(retarder_held_levels(1, 3, &t), (0.5, 0.2));
        assert_eq!(retarder_held_levels(3, 3, &t), (1.0, 0.4));
    }

    // truck-physics-complete N6, 3.6
    #[test]
    fn n1_target_and_update() {
        // truck-physics-complete N1, TP14
        assert_eq!(antislip_target(true, false, false, 100.0, 1000.0), 1.0);
        assert_eq!(antislip_target(true, true, true, 100.0, 1000.0), 1.0);
        assert_eq!(antislip_target(false, false, true, 100.0, 1000.0), 1.0);
        assert_eq!(antislip_target(true, false, true, 100.0, 1000.0), 0.2);
        assert_eq!(antislip_target(true, false, true, 500.0, 1000.0), 0.5);
        assert_eq!(antislip_step(0.8, 0.3), 0.3);
        assert_eq!(antislip_step(0.995, 0.999), 1.0);
        assert!((antislip_step(0.5, 1.0) - 0.525).abs() < 1e-6);
    }

    #[test]
    fn n2_auto_lock_timer_and_release() {
        // truck-physics-complete N2, 4.5, TP8
        let mut a = AutoDiffLock::default();
        let mut locked = false;
        for _ in 0..60 {
            assert_eq!(a.step(true, 0.5, true, 0.0, 1.0 / 60.0, &mut locked), AutoLockEvent::None);
        }
        assert!(!locked, "exactly 1.0 s is not above 1.0");
        assert_eq!(a.step(true, 0.5, true, 0.0, 1.0 / 60.0, &mut locked), AutoLockEvent::Engaged);
        assert!(locked);
        assert_eq!(a.step(true, 0.5, true, 40.0 / 3.6, 0.02, &mut locked), AutoLockEvent::None);
        assert_eq!(a.step(true, 0.5, true, 51.0 / 3.6, 0.02, &mut locked), AutoLockEvent::Disengaged);
        assert!(!locked);
        // a frame without both conditions resets the timer; disabled does nothing
        let mut b = AutoDiffLock { timer: 0.9, engaged_by_auto: false };
        b.step(true, 0.05, true, 0.0, 0.02, &mut locked);
        assert_eq!(b.timer, 0.0);
        let mut c = AutoDiffLock::default();
        assert_eq!(c.step(false, 1.0, true, 0.0, 5.0, &mut locked), AutoLockEvent::None);
    }

    #[test]
    fn n6_1_spin_test() {
        // truck-physics-complete 4.5
        assert!(diff_lock_spin(0.2, 5.0, 2.5));
        assert!(!diff_lock_spin(0.2, 5.0, 3.0));
        assert!(!diff_lock_spin(0.5, 9.0, 1.0));
    }

    #[test]
    fn n3_sources() {
        // truck-physics-complete N3, 4.9.2, TP6, TP10
        assert_eq!(engine_brake_sources([1.0 / 3.0, 2.0 / 3.0], true, 0.0, false, 0.0, 3, 0.0), 2.0 / 3.0);
        assert_eq!(engine_brake_sources([1.0, 1.0], true, 0.2, false, 0.0, 3, 0.0), 0.0);
        assert_eq!(engine_brake_sources([1.0, 1.0], false, 0.0, false, 0.0, 3, 0.0), 0.0);
        assert_eq!(engine_brake_sources([0.0; 2], true, 0.0, true, 0.4, 1, 0.0), 1.0);
        assert_eq!(engine_brake_sources([0.0; 2], true, 0.0, true, 0.4, 3, 0.0), 0.4);
        assert_eq!(engine_brake_sources([0.0; 2], true, 0.0, true, 0.0, 3, 0.25), 0.25);
    }

    #[test]
    fn n6_2_levels_and_tables() {
        // truck-physics-complete TP6, N3
        let l = [1, 2, 3].map(|n| engine_brake_position_level(n, 3));
        assert_eq!(l, [1.0 / 3.0, 2.0 / 3.0, 1.0]);
        assert_eq!(engine_brake_position_level(9, 3), 1.0);
        let t = [
            AuxEntry { retarder: 0.0, engine_brake: 0.0, downshift: 0.0 },
            AuxEntry { retarder: 0.5, engine_brake: 0.7, downshift: 1.0 },
        ];
        assert_eq!(aux_entry(&t, 5), Some(t[1]));
        assert!(aux_entry(&t, 1).unwrap().downshift_on());
        assert!(!aux_entry(&t, 0).unwrap().downshift_on());
        assert_eq!(aux_entry(&[], 0), None);
    }

    #[test]
    fn n6_3_engine_temperature() {
        // truck-physics-complete 3.4, N4, TP3
        // running, no damage, 0 throttle: target 90; one half-life of 360 s halves the gap
        let x = engine_temp_step(20.0, true, 0.0, 0.0, 800.0, 20.0, 360.0);
        assert!((x - 55.0).abs() < 1e-3, "{x}");
        // off: falls to ambient with H 1500
        let y = engine_temp_step(80.0, false, 0.0, 0.0, 0.0, 20.0, 1500.0);
        assert!((y - 50.0).abs() < 1e-3, "{y}");
        // within 0.01 of the target: unchanged
        assert_eq!(engine_temp_step(90.005, true, 0.0, 0.0, 0.0, 20.0, 10.0), 90.005);
        // throttle and rpm term and damage
        let z = engine_temp_step(0.0, true, 1.0, 1.0, 1000.0, 0.0, f32::INFINITY);
        assert!((z - 155.0).abs() < 1e-3, "{z}");
    }

    #[test]
    fn n6_4_and_n6_6() {
        // truck-physics-complete 3.6, TP5
        assert!((wear_term(0.4, 0.3) - 0.7).abs() < 1e-6);
        assert_eq!(wear_term(0.8, 0.9), 1.0);
        assert_eq!(driveshaft_torque_scale(0.0, 1234.0), 0.0);
    }
}
