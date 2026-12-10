//! Rules: desktop-jobs-complete.md R22, QJ4.
//! Quick Job row texts the first screens left out (desktop-jobs-complete.md R22): line 2 with the state codes and line 3
//! "Expected <day> <clock> - <day> <clock>" (the delivery window of job-offers.md 3.6a). Pure text, no drawing.
//!
//! Not built: the two company logos of line 1. No spec in `A:/dev/wts-re/specs` names the material that holds an AI
//! company's logo (question in `A:/dev/wts-re/notes/reader-questions.md`, 12-10 desktop-r4).

use std::collections::HashMap;

use wts_freight::market::{Rules, earliest_start};

/// The offer's window as the take stores it (job-offers.md 3.6a): `(time_lower_limit, time_upper_limit)` in game minutes.
/// `driving` = the player's minutes driven since the last sleep (a new driver: 0).
pub fn window(now: u32, km: f64, ferry: u32, urgency: u8, driving: u32) -> (u32, u32) {
    let rules = Rules::default();
    let lower = earliest_start(&rules, now, km.max(0.0) as u32, ferry, urgency, driving);
    let w = i64::from(rules.delivery_window[usize::from(urgency.min(2))]);
    (lower.max(0) as u32, (lower + w).max(0) as u32)
}

/// R22 line 3: "Expected Mon 2:35 pm - Mon 9:15 pm" (earliest and latest arrival).
pub fn expected_text(lower: u32, upper: u32) -> String {
    format!("Expected {} - {}", super::menu_desktop::clock_text(lower), super::menu_desktop::clock_text(upper))
}

/// R22 line 2 place: "St. George (UT)"; the bare city when its state has no code.
pub fn place_text(city: &str, code: &str) -> String {
    if code.is_empty() { city.to_string() } else { format!("{city} ({code})") }
}

/// City token -> state code (`country_code` of the city's `country` in `/def/country.sii`), read once per list.
pub fn state_codes(vfs: &wts_formats::vfs::Vfs) -> HashMap<String, String> {
    let q = |s: &str| s.trim().trim_matches('"').to_string();
    let codes: HashMap<String, String> = wts_formats::defs::units(vfs, "/def/country.sii")
        .iter()
        .filter_map(|u| Some((u.name.rsplit('.').next().unwrap_or("").to_string(), q(u.get("country_code")?))))
        .collect();
    wts_formats::defs::definitions(vfs, "/def", "city")
        .into_iter()
        .filter_map(|(token, u)| Some((token, codes.get(u.get("country")?.trim())?.clone())))
        .filter(|(_, c)| !c.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WE3: take at 607, 381 km, urgency 0, driving 0 -> upper 1275 ("Mon 9:15 pm"), lower 875 (spec 3.6a steps 1-4).
    #[test]
    fn the_window_of_the_measured_row() {
        // desktop-jobs-complete.md R22, QJ4: line 3, the delivery window of the measured row.
        assert_eq!(window(607, 381.0, 0, 0, 0), (875, 1275));
        assert_eq!(expected_text(875, 1275), "Expected Mon 2:35 pm - Mon 9:15 pm");
    }

    #[test]
    fn a_long_trip_adds_a_sleep_and_urgency_shortens_the_window() {
        // desktop-jobs-complete.md R22, QJ4: the window with a sleep and with urgency.
        // 1000 km: t = 967, d = 967 > 840 -> one sleep of 600; w = 250 for urgency 1, lower = B - 62.
        let (lo, hi) = window(0, 1000.0, 0, 1, 0);
        assert_eq!((lo, hi), (967 + 600 - 62, 967 + 600 - 62 + 250));
    }

    #[test]
    fn state_codes_follow_the_city() {
        // desktop-jobs-complete.md R22, QJ4: line 2 state codes.
        assert_eq!(place_text("St. George", "UT"), "St. George (UT)");
        assert_eq!(place_text("Nowhere", ""), "Nowhere");
    }
}
