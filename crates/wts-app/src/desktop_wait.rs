//! Keeps the desktop up after a Take Job until the sectors about the pick-up are drawn
//! (desktop-jobs-complete.md R25-R26: the desktop closes onto a finished scene).
//!
//! career_hook arms the wait when the truck stands coupled; the frame loop (`play.rs`, one hook line) reports how
//! many needed sectors are not drawn yet; the desktop closes after `CLEAR_FRAMES` frames in a row with none missing,
//! or after `MAX_WAIT_S` (the safety close, reported).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Frames in a row with no needed sector missing before the desktop may close.
pub const CLEAR_FRAMES: u32 = 3;
/// The longest the desktop waits for sectors (seconds) before it closes anyway.
pub const MAX_WAIT_S: f64 = 40.0;

static ARMED: AtomicBool = AtomicBool::new(false);
static CLEAR: AtomicU32 = AtomicU32::new(0);
static MISSING: AtomicU32 = AtomicU32::new(u32::MAX);

/// Starts a wait (the truck stands at the pick-up).
pub fn arm() {
    CLEAR.store(0, Ordering::Relaxed);
    MISSING.store(u32::MAX, Ordering::Relaxed);
    ARMED.store(true, Ordering::Relaxed);
}

/// The frame loop asks whether to measure this frame.
pub fn armed() -> bool {
    ARMED.load(Ordering::Relaxed)
}

/// The needed sectors not drawn this frame (frame loop).
pub fn report(missing: usize) {
    MISSING.store(u32::try_from(missing).unwrap_or(u32::MAX), Ordering::Relaxed);
    note(missing);
}

fn note(missing: usize) {
    if missing == 0 {
        CLEAR.fetch_add(1, Ordering::Relaxed);
    } else {
        CLEAR.store(0, Ordering::Relaxed);
    }
}

/// Sectors missing at the last report (`u32::MAX` before the first one).
pub fn missing() -> u32 {
    MISSING.load(Ordering::Relaxed)
}

/// The scene is drawn: enough clear frames in a row.
pub fn ready() -> bool {
    CLEAR.load(Ordering::Relaxed) >= CLEAR_FRAMES
}

/// Ends the wait.
pub fn disarm() {
    ARMED.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_needs_clear_frames_in_a_row() {
        arm();
        assert!(armed() && !ready());
        for _ in 0..CLEAR_FRAMES - 1 {
            report(0);
        }
        assert!(!ready());
        report(2); // a sector asked for again resets the count
        report(0);
        report(0);
        assert!(!ready());
        report(0);
        assert!(ready());
        disarm();
        assert!(!armed());
    }
}
