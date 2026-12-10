//! Recovery (plan §3.8): a vehicle stuck for a set time is removed when unseen or revived when seen;
//! an AI-AI crash clears once both are out of view. Stock never revives a stuck vehicle (TC 9).
//!
//! WORKER: recover. Keep these signatures; add private helpers and tests freely.

/// Below this speed a vehicle that wants to move counts as stuck (m/s). Default source for
/// `RecoverParams::stuck_speed`.
pub const STUCK_SPEED: f32 = 0.5;

/// Tunables of this model (data, mod-overridable through `params.rs`). Defaults = the research values the
/// doc comments cite. WORKER: put every constant of this file here, each with its source in a comment.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RecoverParams {
    /// m/s. Below this speed a vehicle that wants to move is stuck. Chosen (plan §3.8); equals `STUCK_SPEED`.
    pub stuck_speed: f32,
    /// s. A stuck vehicle that nobody sees is removed after this long. Chosen (plan §3.8: "stuck for a
    /// set time"); no public source fixes a value.
    pub stuck_timeout_s: f32,
    /// s. A stuck vehicle that is seen is revived after this long (must be >= `stuck_timeout_s` to matter).
    /// Chosen (plan §3.8, e.g. 120 s).
    pub revive_timeout_s: f32,
    /// Remove crashed vehicles once unseen (plan §3.8). When false, crashed vehicles fall through to the
    /// stuck rules.
    pub crash_clear: bool,
}

impl Default for RecoverParams {
    fn default() -> Self {
        Self {
            stuck_speed: STUCK_SPEED,
            stuck_timeout_s: 60.0,
            revive_timeout_s: 120.0,
            crash_clear: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Recovery {
    None,
    /// Remove the vehicle (unseen).
    Remove,
    /// Seen: nudge it free (clear its blockers' wait, release from the deadlock breaker, allow a forced
    /// lane change), and remove it once unseen.
    Revive,
}

/// Update the stuck timer for one vehicle; `wants_to_move` is false at red lights, stop lines with a
/// legitimate wait, and in queues behind a moving leader.
pub fn update_stuck(cfg: &RecoverParams, stuck_t: f32, v: f32, wants_to_move: bool, dt: f32) -> f32 {
    if wants_to_move && v < cfg.stuck_speed {
        stuck_t + dt
    } else {
        0.0
    }
}

/// What to do about a vehicle stuck for `stuck_t` s.
pub fn action(cfg: &RecoverParams, stuck_t: f32, seen: bool, crashed: bool) -> Recovery {
    if crashed && cfg.crash_clear {
        return if seen { Recovery::None } else { Recovery::Remove };
    }
    if stuck_t < cfg.stuck_timeout_s {
        Recovery::None
    } else if !seen {
        Recovery::Remove
    } else if stuck_t >= cfg.revive_timeout_s {
        Recovery::Revive
    } else {
        Recovery::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn default_values_match_plan() {
        let c = RecoverParams::default();
        assert!(near(c.stuck_speed, STUCK_SPEED));
        assert!(near(c.stuck_timeout_s, 60.0));
        assert!(near(c.revive_timeout_s, 120.0));
        assert!(c.crash_clear);
    }

    #[test]
    fn empty_json_gives_defaults() {
        let c: RecoverParams = serde_json::from_str("{}").unwrap();
        assert!(near(c.stuck_speed, STUCK_SPEED));
        assert!(near(c.stuck_timeout_s, 60.0));
        let o: RecoverParams = serde_json::from_str(r#"{"stuck_timeout_s": 30.0}"#).unwrap();
        assert!(near(o.stuck_timeout_s, 30.0));
        assert!(near(o.revive_timeout_s, 120.0));
    }

    #[test]
    fn timer_accumulates_when_slow_and_wanting() {
        let c = RecoverParams::default();
        let t = update_stuck(&c, 0.0, 0.0, true, 0.5);
        assert!(near(t, 0.5));
        let t = update_stuck(&c, t, 0.2, true, 0.5);
        assert!(near(t, 1.0));
    }

    #[test]
    fn timer_resets_when_moving_fast() {
        let c = RecoverParams::default();
        assert!(near(update_stuck(&c, 42.0, 5.0, true, 0.5), 0.0));
    }

    #[test]
    fn timer_resets_at_speed_threshold() {
        // strict "<": exactly stuck_speed counts as moving
        let c = RecoverParams::default();
        assert!(near(update_stuck(&c, 10.0, STUCK_SPEED, true, 0.5), 0.0));
        assert!(near(update_stuck(&c, 10.0, STUCK_SPEED - 0.01, true, 0.5), 10.5));
    }

    #[test]
    fn timer_resets_when_not_wanting_to_move() {
        // red light: slow and not wanting to move must not accumulate
        let c = RecoverParams::default();
        assert!(near(update_stuck(&c, 30.0, 0.0, false, 0.5), 0.0));
        assert!(near(update_stuck(&c, 30.0, 0.0, false, 1.0), 0.0));
    }

    #[test]
    fn custom_stuck_speed_is_used() {
        let c = RecoverParams { stuck_speed: 2.0, ..RecoverParams::default() };
        assert!(near(update_stuck(&c, 0.0, 1.5, true, 0.5), 0.5));
        assert!(near(update_stuck(&c, 0.0, 2.5, true, 0.5), 0.0));
    }

    #[test]
    fn crashed_unseen_is_removed() {
        let c = RecoverParams::default();
        assert_eq!(action(&c, 0.0, false, true), Recovery::Remove);
    }

    #[test]
    fn crashed_seen_waits() {
        let c = RecoverParams::default();
        assert_eq!(action(&c, 0.0, true, true), Recovery::None);
        assert_eq!(action(&c, 1000.0, true, true), Recovery::None);
    }

    #[test]
    fn crash_clear_off_falls_through_to_stuck_rules() {
        let c = RecoverParams { crash_clear: false, ..RecoverParams::default() };
        assert_eq!(action(&c, 0.0, false, true), Recovery::None);
        assert_eq!(action(&c, 60.0, false, true), Recovery::Remove);
    }

    #[test]
    fn not_stuck_long_enough_does_nothing() {
        let c = RecoverParams::default();
        assert_eq!(action(&c, 0.0, false, false), Recovery::None);
        assert_eq!(action(&c, 59.9, false, false), Recovery::None);
        assert_eq!(action(&c, 59.9, true, false), Recovery::None);
    }

    #[test]
    fn stuck_unseen_at_timeout_is_removed() {
        let c = RecoverParams::default();
        assert_eq!(action(&c, 60.0, false, false), Recovery::Remove);
        assert_eq!(action(&c, 500.0, false, false), Recovery::Remove);
    }

    #[test]
    fn stuck_seen_between_timeouts_waits() {
        let c = RecoverParams::default();
        assert_eq!(action(&c, 60.0, true, false), Recovery::None);
        assert_eq!(action(&c, 119.9, true, false), Recovery::None);
    }

    #[test]
    fn stuck_seen_at_revive_timeout_is_revived() {
        let c = RecoverParams::default();
        assert_eq!(action(&c, 120.0, true, false), Recovery::Revive);
        assert_eq!(action(&c, 300.0, true, false), Recovery::Revive);
    }

    #[test]
    fn reset_timer_gives_no_action() {
        // a vehicle that moved or stopped at a red light has stuck_t = 0 and must not be removed
        let c = RecoverParams::default();
        let t = update_stuck(&c, 59.0, 3.0, true, 0.5);
        assert_eq!(action(&c, t, false, false), Recovery::None);
        let t = update_stuck(&c, 500.0, 0.0, false, 0.5);
        assert_eq!(action(&c, t, true, false), Recovery::None);
    }
}
