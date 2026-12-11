//! Rules: economy-complete.md B 1.4, B 4, B 4.1, B 4.2, B 4.3, B80, B81, B82, B83, B84, B85, B86, B87, B90, B91.
//! Abandoning a truck job (not online): the fine, the bank charge, the profit entry, the clock advance and what is
//! left of the job. Pure state in, state out; the caller owns the world side (actors, route, autosave).

use crate::bank::{Bank, Reason};

/// `abandoned_job_fine` of `economy_data` (economy-complete.md B 4.1 step 2, `[data]`).
pub const ABANDONED_JOB_FINE: i64 = 12000;
/// Game minutes the abandon screens add to the clock (economy-complete.md B 4.2 step 4).
pub const CLOCK_ADVANCE_MIN: u32 = 120;

/// What kind of job is cancelled (economy-complete.md B84).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JobClass {
    /// No job at all: no charge.
    None,
    /// Car job: the car data's fine.
    Car { fine: i64 },
    /// Bus job: the bus data's fine.
    Bus { fine: i64 },
    /// Truck job with `special` set: the special transport's cost, truncated to whole money.
    Special { cost: f32 },
    /// Any other truck job.
    Truck,
}

/// The fine F (economy-complete.md B84, B 4.1 step 2).
pub fn fine(c: JobClass) -> i64 {
    match c {
        JobClass::None => 0,
        JobClass::Car { fine } | JobClass::Bus { fine } => fine,
        JobClass::Special { cost } => cost as i64,
        JobClass::Truck => ABANDONED_JOB_FINE,
    }
}

/// One profit log entry (economy-complete.md B86, B 4.1 step 6): revenue -F, `distance` = trunc(`job_distance`),
/// on-job true, cargo count not set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProfitEntry {
    pub revenue: i64,
    pub distance: u32,
    pub on_job: bool,
    pub cargo_count: u32,
}

/// The player's clocks the advance moves (economy-complete.md B91, kind "other").
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clocks {
    pub game_time: u32,
    pub driving_time: u32,
    pub last_sleep_time: u32,
}

/// Advance by `minutes` (economy-complete.md B90, B91, B 4.2 step 4): `game_time += n`; `driving_time += n` unless
/// the unnamed game-state test (B-R4) is false and `driving_time` is already above 120; when it ends above 120,
/// `last_sleep_time` = 0.
pub fn advance_clock(c: &mut Clocks, minutes: u32, state_test: bool) {
    c.game_time += minutes;
    if state_test || c.driving_time <= 120 {
        c.driving_time += minutes;
    }
    if c.driving_time > 120 {
        c.last_sleep_time = 0;
    }
}

/// Result of the cancel (economy-complete.md B83).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cancelled {
    pub fine: i64,
    pub profit: ProfitEntry,
    /// Telemetry `job.cancelled` `cancel.penalty`.
    pub penalty: i64,
}

/// B83 / B 4.1: needs the player's truck actor, otherwise nothing happens (`None`). The charge goes through the bank
/// (B85: below zero starts the overdraft), `cancelled_job_count` rises, the profit entry is returned.
pub fn cancel(bank: &mut Bank, has_actor: bool, class: JobClass, job_distance: f32, game_min: u32, cancelled_count: &mut u32) -> Option<Cancelled> {
    if !has_actor {
        return None;
    }
    let f = fine(class);
    if f != 0 {
        bank.book(game_min, -f, Reason::AbandonedJob);
    }
    *cancelled_count += 1;
    Some(Cancelled { fine: f, profit: ProfitEntry { revenue: -f, distance: job_distance as u32, on_job: true, cargo_count: 0 }, penalty: f })
}

/// B80 / B81 / B 4.2: the cancel, then the clock +120 (the plain autosave and the HQ flag are the caller's).
pub fn abandon_screen(bank: &mut Bank, clocks: &mut Clocks, has_actor: bool, class: JobClass, job_distance: f32, state_test: bool, cancelled_count: &mut u32) -> Option<Cancelled> {
    let c = cancel(bank, has_actor, class, job_distance, clocks.game_time, cancelled_count)?;
    advance_clock(clocks, CLOCK_ADVANCE_MIN, state_test);
    Some(c)
}

/// B 4.3: the first job cannot be abandoned while `player.flags` bit 3 is clear.
pub fn abandon_allowed(player_flags: u64) -> bool {
    player_flags & 8 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    // economy-complete.md B84, B 4.1 step 2: the fine by job class.
    #[test]
    fn b84_fine_by_class() {
        assert_eq!(fine(JobClass::None), 0);
        assert_eq!(fine(JobClass::Truck), 12000);
        assert_eq!(fine(JobClass::Special { cost: 4321.9 }), 4321);
        assert_eq!(fine(JobClass::Car { fine: 700 }), 700);
        assert_eq!(fine(JobClass::Bus { fine: 900 }), 900);
    }

    // economy-complete.md B 1.4, B 4, B 4.1, B82, B83, B85, B86, B 4.1 steps 3 and 6, 8 (the HQ transfer runs this same cancel): money goes below 0 and starts the overdraft.
    #[test]
    fn b83_cancel_charges_below_zero_and_starts_overdraft() {
        let mut bank = Bank::new(5000);
        let mut n = 0;
        let c = cancel(&mut bank, true, JobClass::Truck, 12.7, 700, &mut n).unwrap();
        assert_eq!((bank.balance, bank.overdraft, bank.overdraft_warn_count, n), (-7000, true, 0, 1));
        assert_eq!(c.profit, ProfitEntry { revenue: -12000, distance: 12, on_job: true, cargo_count: 0 });
        assert_eq!(c.penalty, 12000);
    }

    // economy-complete.md B83 step 1, B 4.1: no truck actor, nothing happens; F 0 (no job), no charge.
    #[test]
    fn b83_no_actor_or_no_job_changes_nothing() {
        let mut bank = Bank::new(100);
        let mut n = 0;
        assert!(cancel(&mut bank, false, JobClass::Truck, 1.0, 5, &mut n).is_none());
        let c = cancel(&mut bank, true, JobClass::None, 1.0, 5, &mut n).unwrap();
        assert_eq!((c.fine, bank.balance, bank.history.len(), bank.overdraft), (0, 100, 0, false));
    }

    // economy-complete.md B90, B91, B 4.2 step 4: +120 on both clocks; above 120 with the test false driving_time stays.
    #[test]
    fn b91_clock_advance_kind_other() {
        let mut c = Clocks { game_time: 600, driving_time: 30, last_sleep_time: 9 };
        advance_clock(&mut c, 120, false);
        assert_eq!((c.game_time, c.driving_time, c.last_sleep_time), (720, 150, 0));
        advance_clock(&mut c, 120, false);
        assert_eq!((c.game_time, c.driving_time), (840, 150));
        advance_clock(&mut c, 120, true);
        assert_eq!(c.driving_time, 270);
    }

    // economy-complete.md B80, B81, B 4.2: the abandon screen cancels and then moves the clock by 120.
    #[test]
    fn b80_abandon_screen_cancels_then_advances() {
        let mut bank = Bank::new(20000);
        let mut clocks = Clocks { game_time: 1000, driving_time: 0, last_sleep_time: 0 };
        let mut n = 3;
        abandon_screen(&mut bank, &mut clocks, true, JobClass::Truck, 0.0, true, &mut n).unwrap();
        assert_eq!((bank.balance, clocks.game_time, clocks.driving_time, n), (8000, 1120, 120, 4));
        assert_eq!(bank.history[0].game_min, 1000);
    }

    // economy-complete.md B 4.3: bit 3 of player.flags guards the first job.
    #[test]
    fn b4_3_guard() {
        assert!(!abandon_allowed(0));
        assert!(abandon_allowed(8));
    }
}
