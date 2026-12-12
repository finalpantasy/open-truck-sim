//! The player's truck limit L, each frame (enforcement.md 3.2, 9.13, 9.19.2, 9.23, 9.27.2; rules-complete.md b.8).
//!
//! Three inputs meet here: the stored lane limit S (a latch set by the speed rules the truck passes on its lanes,
//! 9.23.1), the country table of the lane (`limit` or `urban_limit` when S is none, then `max_limit` as a cap,
//! 9.19.2), and the HUD option and special transport cap ([`crate::enforcement::enforced_limit`]). Nothing here
//! knows the lane graph: the caller hands in the lane, the position along it and the rule entries on it.

use crate::enforcement::{HudLimit, enforced_limit};

/// One speed-rule entry on a lane (enforcement.md 9.27.2 items 3 and 10): its position along the lane and its
/// limit in m/s (0 = `limit_end`, back to the lane lookup), already filtered by the player's class mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub s: f32,
    pub limit_mps: f32,
    /// The rule's class mask holds the player's class (9.28.1 pass 15 item (2)).
    pub applies: bool,
}

/// Class tokens of the player's truck for a rule's `str_params` (9.28.1 pass 15: a token flips every class whose
/// name list holds it). OPEN (enforcement.md 9.28.1 pass 16 step 2, RUN EN-P1): the player class's name list is not
/// read; `truck` and `truck_all` are the two tokens the speed rules use for trucks as a whole.
pub const PLAYER_CLASS_TOKENS: [&str; 2] = ["truck", "truck_all"];

/// Whether a speed rule's class mask holds the player (9.28.1 pass 15 item (2)): no `str_params` = every class;
/// else start from every class when `num_params[1]` is non-zero ("exclude"), none otherwise, and flip the player's
/// class when any listed token is one of its names. `implicit` is a separate bit, not a class.
pub fn rule_applies(str_params: &[&str], exclude: bool) -> bool {
    let listed: Vec<&str> = str_params.iter().map(|s| s.trim().trim_matches('"')).filter(|s| !s.is_empty() && *s != "implicit").collect();
    if str_params.iter().all(|s| s.trim().trim_matches('"').is_empty()) {
        return true;
    }
    let hit = listed.iter().any(|t| PLAYER_CLASS_TOKENS.contains(t));
    exclude ^ hit
}

/// The stored lane limit S and the lane position it was last updated at (9.23.1).
#[derive(Clone, Copy, Debug)]
pub struct Latch {
    /// S in m/s; -1 = none (the country table decides).
    pub stored: f32,
    lane: u32,
    s: f32,
    held: bool,
    /// S came from the lane lookup (re-snap or `limit_end`), not from a rule passed: data that arrives later may
    /// change it ([`Latch::relookup`]).
    pub from_lookup: bool,
}

impl Default for Latch {
    fn default() -> Latch {
        Latch { stored: -1.0, lane: u32::MAX, s: 0.0, held: false, from_lookup: true }
    }
}

/// How the truck reached this frame's lane (9.23.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// Same lane as last frame, further along (or back).
    Along,
    /// The next lane of its path (a successor of the held lane): S is kept.
    Next,
    /// Re-snap by the nearest-lane search (lane change off the path, teleport, start): S is rebuilt from the
    /// lane lookup.
    Resnap,
}

impl Latch {
    /// One frame. `entries` are the rule entries on `lane`, sorted by `s`; `lookup` is the lane speed-rule lookup of
    /// 9.23.2 at the current position (m/s, -1 for none), run only when S must be rebuilt.
    pub fn step(&mut self, lane: u32, s: f32, how: Move, entries: &[Entry], lookup: impl Fn() -> f32) -> f32 {
        let how = if self.held { how } else { Move::Resnap };
        let from = match how {
            Move::Resnap => {
                // 9.23.1 items 1 and 2: re-snap clears S, the context rebuild sets it from the lookup.
                self.stored = lookup();
                self.from_lookup = true;
                None
            }
            Move::Along if lane == self.lane => Some(self.s),
            // Entering the next lane of the path: every entry from its start up to the truck is passed.
            _ => Some(f32::NEG_INFINITY),
        };
        if let Some(from) = from {
            // 9.23.1 item 3: each entry with d = rule distance - vehicle distance <= 0 passed this frame.
            for e in entries.iter().filter(|e| e.s > from && e.s <= s) {
                if !e.applies {
                    continue;
                }
                let sign = e.limit_mps > 0.0 && e.limit_mps < f32::MAX;
                self.stored = if sign { e.limit_mps } else { lookup() };
                self.from_lookup = !sign;
            }
        }
        self.lane = lane;
        self.s = s;
        self.held = true;
        self.stored
    }

    /// The rule entries or the lanes behind arrived after S was looked up (the map data is read off the frame):
    /// run the 9.23.2 lookup again at the held position, as the context rebuild would have with the data present.
    /// A rule already passed keeps its S.
    pub fn relookup(&mut self, lookup: impl Fn(u32, f32) -> f32) {
        if self.held && self.from_lookup {
            self.stored = lookup(self.lane, self.s);
        }
    }

    /// The lane held since the last frame, if any.
    pub fn lane(&self) -> Option<u32> {
        self.held.then_some(self.lane)
    }

    /// Off every lane: the latch keeps S (moving off the path is a re-snap only once a lane is found again).
    pub fn lost(&mut self) {
        self.held = false;
    }
}

/// The lane speed-rule lookup of 9.23.2 over one lane: the nearest entry at or behind `s` whose class mask holds the
/// player, as m/s (-1 none; 0 for `limit_end`, which the L writer treats as none).
pub fn lookup_on_lane(entries: &[Entry], s: f32) -> Option<f32> {
    entries.iter().rev().find(|e| e.s <= s && e.applies).map(|e| e.limit_mps)
}

/// The country table entry of the lane for the player's class (9.13, 9.19.2), m/s; `INFINITY` = none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CountryLimit {
    pub rural: f32,
    pub urban: f32,
    pub max: f32,
}

/// L for this frame (3.2 steps 3 to 7): S when it is set, else the country posted value (`urban_limit` on urban
/// lanes, else `limit`), then capped by the country `max_limit`; the HUD option and the special transport cap last.
pub fn truck_limit(stored: f32, country: Option<CountryLimit>, urban: bool, hud: HudLimit, special_transport: bool) -> f32 {
    let none = |v: f32| v <= 0.0 || !v.is_finite() || v >= f32::MAX;
    let (posted, max) = match country {
        Some(c) => (if urban { c.urban } else { c.rural }, c.max),
        None => (f32::INFINITY, f32::INFINITY),
    };
    let lane = if !none(stored) { stored } else if none(posted) { 0.0 } else { posted };
    enforced_limit(lane, if none(max) { 0.0 } else { max }, hud, special_transport)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MPH: f32 = 0.447_04;
    /// Iowa freeway, truck class (`def/country/iowa/speed_limits.sii`): limit 70, urban_limit 65, max_limit 70 mph.
    const IOWA_FREEWAY: CountryLimit = CountryLimit { rural: 70.0 * MPH, urban: 65.0 * MPH, max: 70.0 * MPH };
    /// California freeway, truck class: limit 55, max_limit 55 mph (enforcement.md 9.19.2).
    const CA_FREEWAY: CountryLimit = CountryLimit { rural: 55.0 * MPH, urban: 55.0 * MPH, max: 55.0 * MPH };

    #[test]
    fn rule_mask_9_28_1_pass_15() {
        assert!(rule_applies(&[], false)); // limit_55: every class
        assert!(rule_applies(&["truck_all"], false)); // limit_55_t
        assert!(!rule_applies(&["truck_all"], true)); // limit_70_65: all but trucks
        assert!(!rule_applies(&["car_all"], false));
        assert!(rule_applies(&["bus_all"], true));
    }

    /// CHK-FINE-02 13c camera (17441, -19270): `traffic_rule.limit_55` signs 38 to 42 m before it, Iowa freeway.
    #[test]
    fn iowa_camera_sign_55_beats_freeway_70() {
        let mut l = Latch::default();
        let signs = [Entry { s: 12.0, limit_mps: 55.0 * MPH, applies: true }];
        let country = || -1.0;
        assert_eq!(l.step(1, 0.0, Move::Resnap, &[], country), -1.0);
        assert!((truck_limit(l.stored, Some(IOWA_FREEWAY), false, HudLimit::Automatic, false) - 31.2928).abs() < 1e-4);
        l.step(1, 10.0, Move::Along, &signs, country);
        assert_eq!(l.stored, -1.0); // sign not reached yet
        l.step(1, 20.0, Move::Along, &signs, country);
        // The next lane (the camera's road item) keeps S.
        l.step(2, 5.0, Move::Next, &[], country);
        let lim = truck_limit(l.stored, Some(IOWA_FREEWAY), false, HudLimit::Automatic, false);
        assert!((lim - 24.5872).abs() < 1e-4, "{lim}");
    }

    #[test]
    fn country_max_caps_a_higher_sign_9_19_2() {
        assert!((truck_limit(70.0 * MPH, Some(CA_FREEWAY), false, HudLimit::Automatic, false) - 24.5872).abs() < 1e-4);
        assert!((truck_limit(-1.0, Some(IOWA_FREEWAY), true, HudLimit::Automatic, false) - 65.0 * MPH).abs() < 1e-4);
        assert_eq!(truck_limit(-1.0, None, false, HudLimit::Automatic, false), 0.0);
        assert_eq!(truck_limit(24.0, Some(IOWA_FREEWAY), false, HudLimit::Hide, false), 0.0);
    }

    #[test]
    fn car_only_rule_leaves_the_truck_on_its_own_rule() {
        // limit_70_65: 70 for all but truck_all, plus limit_65_t at the same spot.
        let e = [Entry { s: 5.0, limit_mps: 70.0 * MPH, applies: rule_applies(&["truck_all"], true) }, Entry { s: 5.0, limit_mps: 65.0 * MPH, applies: rule_applies(&["truck_all"], false) }];
        let mut l = Latch::default();
        l.step(1, 0.0, Move::Resnap, &e, || -1.0);
        l.step(1, 6.0, Move::Along, &e, || -1.0);
        assert!((l.stored - 65.0 * MPH).abs() < 1e-4);
    }

    #[test]
    fn limit_end_and_resnap_use_the_lane_lookup() {
        let e = [Entry { s: 5.0, limit_mps: 55.0 * MPH, applies: true }, Entry { s: 50.0, limit_mps: 0.0, applies: true }];
        let mut l = Latch::default();
        l.step(1, 0.0, Move::Resnap, &e, || lookup_on_lane(&e, 0.0).unwrap_or(-1.0));
        l.step(1, 10.0, Move::Along, &e, || -1.0);
        assert!((l.stored - 55.0 * MPH).abs() < 1e-4);
        l.step(1, 60.0, Move::Along, &e, || -1.0);
        assert_eq!(l.stored, -1.0);
        // A re-snap halfway finds the 55 behind the truck again (9.23.2).
        l.step(1, 20.0, Move::Resnap, &e, || lookup_on_lane(&e, 20.0).unwrap_or(-1.0));
        assert!((l.stored - 55.0 * MPH).abs() < 1e-4);
    }
}

#[cfg(test)]
mod late_data {
    use super::*;

    /// Reviewer 52e7587c item 1: a re-snap before the sector's signs are read gives S = -1; when the entries arrive
    /// the lookup runs again and finds the 55 behind the truck.
    #[test]
    fn entries_arriving_after_the_resnap_still_set_55() {
        let mph55 = 55.0 * 0.447_04;
        let late = [Entry { s: 10.0, limit_mps: mph55, applies: true }];
        let mut l = Latch::default();
        l.step(7, 40.0, Move::Resnap, &[], || -1.0);
        assert_eq!(l.stored, -1.0);
        l.relookup(|lane, s| if lane == 7 { lookup_on_lane(&late, s).unwrap_or(-1.0) } else { -1.0 });
        assert!((l.stored - mph55).abs() < 1e-5);
        // A sign passed afterwards is not undone by a later relookup.
        let ahead = [Entry { s: 60.0, limit_mps: 70.0 * 0.447_04, applies: true }];
        l.step(7, 61.0, Move::Along, &ahead, || -1.0);
        l.relookup(|_, _| -1.0);
        assert!((l.stored - 70.0 * 0.447_04).abs() < 1e-4);
    }
}
