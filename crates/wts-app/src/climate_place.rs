//! The climate of the place (spec render-frame.md RA4-C2; climate-env.md C1; sky-weather-complete C1-C3, W6).
//!
//! The climate is the `climate` token of the `.desc` file of the 4000 m map sector under the camera. It is looked up
//! every 60 s, and at once after a load or a teleport; a name the install has no climate for keeps the current one.
//! `Climate::load` resolves the profiles that `copy` the default keyframes.
//! Open: the faded switch between two climates (W6) is not built; the switch is immediate. Stock keyframes are copies of
//! `default`, so only the sky entry weights and `bad_weather_factor` change at a switch.

use std::sync::Mutex;

use wts_formats::map::files::Desc;
use wts_formats::vfs::Vfs;
use wts_world::SECTOR_SIZE;

/// The lookup period, seconds (sky-weather-complete C1).
pub(crate) const PERIOD_S: f32 = 60.0;

static CURRENT: Mutex<String> = Mutex::new(String::new());

/// Name of the climate in force (`default` before the first lookup).
pub(crate) fn current() -> String {
    let c = CURRENT.lock().map(|c| c.clone()).unwrap_or_default();
    if c.is_empty() { "default".into() } else { c }
}

/// Sector indices of a map position (x east, z south, metres).
pub(crate) fn sector_of(x: f64, z: f64) -> (i32, i32) {
    ((x / SECTOR_SIZE).floor() as i32, (z / SECTOR_SIZE).floor() as i32)
}

/// Path of a sector's `.desc` (names carry signed five-digit coordinates, e.g. `sec-0012+0003`).
pub(crate) fn desc_path(map: &str, sector: (i32, i32)) -> String {
    format!("map/{map}/sec{:+05}{:+05}.desc", sector.0, sector.1)
}

/// The `climate` token of the sector's `.desc`.
pub(crate) fn sector_climate(vfs: &Vfs, map: &str, sector: (i32, i32)) -> Option<String> {
    let bytes = vfs.read(&desc_path(map, sector)).ok()?;
    let name = Desc::parse(&bytes).ok()?.climate.to_string();
    (!name.is_empty()).then_some(name)
}

/// The 60 s timer: when a lookup is due.
#[derive(Debug, Default)]
pub(crate) struct Timer {
    left: Option<f32>,
}

impl Timer {
    /// Advances by `dt`; true when the lookup runs now: the first call (a load), after `instant` (a teleport), or at expiry.
    pub(crate) fn due(&mut self, dt: f32, instant: bool) -> bool {
        let left = self.left.map_or(0.0, |l| l - dt);
        if instant || left <= 0.0 {
            self.left = Some(PERIOD_S);
            true
        } else {
            self.left = Some(left);
            false
        }
    }
}

/// What the app keeps per session.
#[derive(Debug, Default)]
pub(crate) struct Place {
    timer: Timer,
    teleported: bool,
    name: String,
}

impl Place {
    /// A teleport happened: the next lookup is immediate.
    pub(crate) fn note_teleport(&mut self) {
        self.teleported = true;
    }

    /// Once per frame. Returns the new climate name when it changed to one the install knows (`known`).
    pub(crate) fn frame(&mut self, vfs: &Vfs, map: &str, x: f64, z: f64, dt: f32, known: impl Fn(&str) -> bool) -> Option<String> {
        if !self.timer.due(dt, std::mem::take(&mut self.teleported)) {
            return None;
        }
        let name = sector_climate(vfs, map, sector_of(x, z))?;
        if name == self.name || !known(&name) {
            return None;
        }
        self.name = name.clone();
        if let Ok(mut c) = CURRENT.lock() {
            c.clone_from(&name);
        }
        Some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lookup_runs_at_load_every_60_seconds_and_after_a_teleport() {
        let mut t = Timer::default();
        assert!(t.due(0.016, false), "the first call is the load");
        assert!(!t.due(30.0, false));
        assert!(!t.due(29.0, false));
        assert!(t.due(1.5, false), "expiry at 60 s");
        assert!(!t.due(10.0, false));
        assert!(t.due(0.016, true), "a teleport looks up at once");
        assert!(!t.due(59.0, false), "and the period restarts");
    }

    #[test]
    fn sectors_are_4000_m_and_paths_carry_signed_five_digit_numbers() {
        // Barstow I-15 (-100230, 11081) and LA HQ (-102952, 16883), spec sky-weather-complete C1 (measured).
        assert_eq!(sector_of(-100230.0, 11081.0), (-26, 2));
        assert_eq!(sector_of(-102952.0, 16883.0), (-26, 4));
        assert_eq!(desc_path("usa", (-26, 2)), "map/usa/sec-0026+0002.desc");
        assert_eq!(desc_path("usa", (3, 0)), "map/usa/sec+0003+0000.desc");
    }
}
