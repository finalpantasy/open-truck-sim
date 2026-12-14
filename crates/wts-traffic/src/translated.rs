//! One switch point per translated stock function of the AI driving rules. When `wts-translated` was built from the
//! player's own executable (`ROADWRIGHT_GAME_DIR` at build time) the simulation runs the translated stock function;
//! without a game, or when the translated function stops (`Trap`, counted per function in
//! `wts_translated::live::traps`), our clean rule answers that call. The clean rules stay the tested reference
//! (`aidrive::collision_time_clean`, `lane_change::a_eng_clean`).

use wts_translated::live;

/// True when the translated stock functions run.
pub const fn stock_live() -> bool {
    wts_translated::available()
}

/// Which path runs, for the startup log.
pub fn path() -> String {
    if stock_live() {
        "AI driving: stock functions translated from the player's executable (collision time, engine acceleration)".into()
    } else {
        format!("AI driving: clean implementations (no translation: {})", wts_translated::STATUS.trim())
    }
}

/// Collision time 21.3. Clean: `aidrive::collision_time_clean`.
pub fn collision_time(a_o: f32, v: f32, a_l: f32, v_l: f32, gap: f32) -> f32 {
    live::collision_time(a_o, v, a_l, v_l, gap).unwrap_or_else(|| crate::aidrive::collision_time_clean(a_o, v, a_l, v_l, gap))
}

/// Engine acceleration 22.2. Clean: `lane_change::a_eng_clean`.
pub fn a_eng(engine_power: f32, mass: f32, v: f32) -> f32 {
    live::engine_acceleration(engine_power, mass, v).unwrap_or_else(|| crate::lane_change::a_eng_clean(engine_power, mass, v))
}
