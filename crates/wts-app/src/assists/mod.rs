//! Driver assists from `driver-assists.md` (hill start, blinker auto off, adaptive cruise, lane
#![allow(dead_code)] // not wired into play.rs yet
//! assistant, emergency brake, blind spot). Pure functions and small state structs; nothing here is
//! wired into the game yet (hooks are listed in run/done/claude-q-assists.md). Plain cruise is `crate::cruise`.
//! Stock has no ESC (T3): none is added.

pub mod acc;
pub mod blind_spot;
pub mod blinker;
pub mod ebrake;
pub mod hill_start;
pub mod lane;
