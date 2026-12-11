//! Rules: economy-complete.md B 1, B 1.1, B 1.2, B 1.3, B01, B02, B03, B04, B05, B06, B08, B09, B10, B11, B12, B13, B14, B35, B36, B37, B38, B39, B40, B54, B55, B58, B59, B60, B87.
//! What the take screens decide and what the take leaves in the player's records (economy-complete.md B 1). Pure
//! decisions and record updates; the screens, the world and the autosave belong to the caller.

use crate::take::Source;

/// What a "take" click leads to (economy-complete.md B01, B02, B05, B06, B07).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    /// No selection, or the guard refused: nothing.
    Nothing,
    /// A special-transport entry: its own take (boundary).
    SpecialTake,
    /// The three UI target slots are empty: select the offer for a route preview (B06), no job.
    NonTake,
    /// Freight Market with the own trailer coupled: the warning dialog first (`company_job_own_trailer_warning`).
    OwnTrailerWarning,
    /// A heavy cargo with `g_heavy_cargo_popup` on: the confirmation popup first (B03).
    HeavyPopup,
    /// Run the take of this source.
    Take(Source),
}

/// The state a click reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClickState {
    pub guard_ok: bool,
    pub special: bool,
    pub target_slots_empty: bool,
    pub own_trailer_coupled: bool,
    pub heavy_popup_cvar: bool,
    pub heavy_cargo: bool,
}

/// Quick Job "take" button (economy-complete.md B01).
pub fn quick_click(s: &ClickState) -> Click {
    if !s.guard_ok {
        Click::Nothing
    } else if s.special {
        Click::SpecialTake
    } else {
        Click::Take(Source::Quick)
    }
}

/// Freight Market "take" click (economy-complete.md B02, B03, B04): guard, non-take branch, own-trailer warning, then
/// the dispatcher's heavy-cargo popup.
pub fn freight_click(s: &ClickState) -> Click {
    if !s.guard_ok {
        Click::Nothing
    } else if s.target_slots_empty {
        Click::NonTake
    } else if s.own_trailer_coupled {
        Click::OwnTrailerWarning
    } else if s.heavy_popup_cvar && s.heavy_cargo {
        Click::HeavyPopup
    } else if s.special {
        Click::SpecialTake
    } else {
        Click::Take(Source::FreightMarket)
    }
}

/// Cargo Market "take" click (economy-complete.md B05).
pub fn cargo_click(s: &ClickState) -> Click {
    if !s.guard_ok {
        Click::Nothing
    } else if s.target_slots_empty {
        Click::NonTake
    } else {
        Click::Take(Source::CargoMarket)
    }
}

/// What the screen does after a successful take (economy-complete.md B01, B04, B05, B09 to B13).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct After {
    pub leave_screen: bool,
    pub clear_selection: bool,
    pub refresh_list: bool,
    pub reset_take_button_text: bool,
    pub notice: Option<&'static str>,
}

/// B01 leaves only when the assigned mode is truck and the record holds a live truck; B04 and B05 always leave and
/// clear and refresh; B09 and B10 queue the notice when the game object is present.
pub fn after_take(src: Source, assigned_truck_mode: bool, record_live_truck: bool, game_object: bool) -> After {
    match src {
        Source::Quick => {
            let leave = assigned_truck_mode && record_live_truck;
            After { leave_screen: leave, clear_selection: leave, refresh_list: leave, reset_take_button_text: leave, notice: None }
        }
        Source::FreightMarket => After { leave_screen: true, clear_selection: true, refresh_list: true, reset_take_button_text: true, notice: game_object.then_some("cargo_waiting") },
        Source::CargoMarket => After { leave_screen: true, clear_selection: true, refresh_list: true, reset_take_button_text: true, notice: game_object.then_some("cargo_load_waiting") },
    }
}

/// First-job start (economy-complete.md B08): the Truck Preference truck when the profile stores one, else the offer's.
pub fn first_job_truck<'a>(preference: Option<&'a str>, offer_truck: &'a str) -> &'a str {
    preference.unwrap_or(offer_truck)
}

/// B08, B14: a profile write follows a successful first job when a profile counter is negative.
pub fn first_job_writes_profile(profile_counter: i32) -> bool {
    profile_counter < 0
}

/// One `my_vehicles` record (economy-complete.md B36 to B39).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    pub vehicle: Option<String>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub pose: Option<[f32; 7]>,
    pub trailer: Option<String>,
    pub trailer_placements: Vec<[f32; 7]>,
    pub trailer_attached: bool,
}

/// B37: clear a vehicle record (vehicle, city, country links).
pub fn clear_record(r: &mut Record) {
    r.vehicle = None;
    r.city = None;
    r.country = None;
}

/// B36, B38: park the player's own truck where it stands. The record keeps the truck, gets the live pose and the city
/// and country (the latter unless in a special session); a record with no live truck is cleared (B37).
pub fn park_own_truck(r: &mut Record, live_truck: bool, pose: [f32; 7], city: &str, country: &str, special_session: bool) {
    if !live_truck {
        clear_record(r);
        return;
    }
    r.pose = Some(pose);
    if !special_session {
        r.city = Some(city.to_string());
        r.country = Some(country.to_string());
    }
}

/// B39: unlink the assigned record's trailer: link null, placements empty, attached false.
pub fn unlink_trailer(r: &mut Record) {
    r.trailer = None;
    r.trailer_placements.clear();
    r.trailer_attached = false;
}

/// B40, economy-complete.md B 2.2 step 6d: the economy's stored actor state after the assigned mode passes through none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StoredActor {
    pub camera_mode: u32,
    pub actor_state: u32,
    pub high_beam_style: u32,
    pub windows_state: (u32, u32),
    pub wiper_mode: u32,
    pub retarder: u32,
    pub display_mode_on_dashboard: u32,
    pub display_mode_on_gps: u32,
    pub dashboard_map_mode: u32,
}

impl StoredActor {
    pub const RESET: StoredActor = StoredActor { camera_mode: 2, actor_state: 0, high_beam_style: 0, windows_state: (0, 0), wiper_mode: 0, retarder: 0, display_mode_on_dashboard: 0, display_mode_on_gps: 0, dashboard_map_mode: 1 };
}

/// Assigned mode values (economy-complete.md B 2.2 step 6d): truck 0, none 3.
pub const MODE_TRUCK: u32 = 0;
pub const MODE_NONE: u32 = 3;

/// B35, B40: the assigned mode passes through none and ends at truck; the stored actor state is reset.
pub fn assign_company_truck(mode: &mut u32, stored: &mut StoredActor) {
    *mode = MODE_NONE;
    *stored = StoredActor::RESET;
    *mode = MODE_TRUCK;
}

/// B54: the minutes allowed handed to the road-events planner, only when the level reaches the feature's unlock level.
pub fn road_events_minutes(level: u32, unlock_level: u32, upper: u32, now: u32) -> Option<u32> {
    (level >= unlock_level).then(|| upper.wrapping_sub(now))
}

/// B58: the telemetry job-start record's `job.market`.
pub fn job_market(src: Source, external: bool) -> &'static str {
    if external {
        "external_contracts"
    } else {
        match src {
            Source::Quick => "quick_job",
            Source::FreightMarket => "freight_market",
            Source::CargoMarket => "cargo_market",
        }
    }
}

/// B59: the assigned record's trailer is an own trailer.
pub fn trailer_is_own(record_trailer_owned: bool) -> bool {
    record_trailer_owned
}

/// What making the job current does (economy-complete.md B55, B60).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MakeCurrent {
    pub hurry_up_cleared: bool,
    pub online_sync: bool,
    pub start_route: bool,
}

/// B55: clears the one-shot hurry-up flag, syncs an online job id, and starts the route (B60) unless the record's
/// trailer is an own trailer. B60 with no actor logs and stops.
pub fn make_current(online_job_id_set: bool, trailer_own: bool, has_actor: bool) -> MakeCurrent {
    MakeCurrent { hurry_up_cleared: true, online_sync: online_job_id_set, start_route: !trailer_own && has_actor }
}

/// B87: clear the job. No actor: log only. An own trailer keeps its record, the company trailer is released, and a company
/// truck resets through B40.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cleared {
    pub job_cleared: bool,
    pub trailer_released: bool,
    pub own_trailer_kept: bool,
    pub stored_reset: bool,
}

pub fn clear_job(has_actor: bool, own_trailer: bool, company_truck: bool) -> Cleared {
    if !has_actor {
        return Cleared { job_cleared: false, trailer_released: false, own_trailer_kept: false, stored_reset: false };
    }
    Cleared { job_cleared: true, trailer_released: !own_trailer, own_trailer_kept: own_trailer, stored_reset: company_truck }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> ClickState {
        ClickState { guard_ok: true, ..Default::default() }
    }

    // economy-complete.md B 1, B 1.2, B01: guard first, special take, else the Quick Job take.
    #[test]
    fn b01_quick_click() {
        assert_eq!(quick_click(&ClickState::default()), Click::Nothing);
        assert_eq!(quick_click(&ClickState { special: true, ..st() }), Click::SpecialTake);
        assert_eq!(quick_click(&st()), Click::Take(Source::Quick));
    }

    // economy-complete.md B 1.2, B02, B03, B04, B06: order of the Freight Market branches.
    #[test]
    fn b02_freight_click_order() {
        assert_eq!(freight_click(&ClickState::default()), Click::Nothing);
        assert_eq!(freight_click(&ClickState { target_slots_empty: true, own_trailer_coupled: true, ..st() }), Click::NonTake);
        assert_eq!(freight_click(&ClickState { own_trailer_coupled: true, heavy_popup_cvar: true, heavy_cargo: true, ..st() }), Click::OwnTrailerWarning);
        assert_eq!(freight_click(&ClickState { heavy_popup_cvar: true, heavy_cargo: true, ..st() }), Click::HeavyPopup);
        assert_eq!(freight_click(&ClickState { heavy_popup_cvar: false, heavy_cargo: true, ..st() }), Click::Take(Source::FreightMarket));
        assert_eq!(freight_click(&ClickState { special: true, ..st() }), Click::SpecialTake);
    }

    // economy-complete.md B 1.3, B05, B06: the Cargo Market click.
    #[test]
    fn b05_cargo_click() {
        assert_eq!(cargo_click(&st()), Click::Take(Source::CargoMarket));
        assert_eq!(cargo_click(&ClickState { target_slots_empty: true, ..st() }), Click::NonTake);
        assert_eq!(cargo_click(&ClickState::default()), Click::Nothing);
    }

    // economy-complete.md B 1.1, B09 to B13: what each screen does after a take.
    #[test]
    fn b09_after_take() {
        let f = after_take(Source::FreightMarket, false, false, true);
        assert!(f.leave_screen && f.clear_selection && f.refresh_list && f.reset_take_button_text);
        assert_eq!(f.notice, Some("cargo_waiting"));
        assert_eq!(after_take(Source::CargoMarket, false, false, true).notice, Some("cargo_load_waiting"));
        assert_eq!(after_take(Source::CargoMarket, false, false, false).notice, None);
        assert!(after_take(Source::Quick, true, true, true).leave_screen);
        assert!(!after_take(Source::Quick, true, false, true).leave_screen);
        assert!(!after_take(Source::Quick, false, true, true).clear_selection);
    }

    // economy-complete.md B08, B14: the first-job truck and the profile write.
    #[test]
    fn b08_first_job() {
        assert_eq!(first_job_truck(Some("pref"), "company"), "pref");
        assert_eq!(first_job_truck(None, "company"), "company");
        assert!(first_job_writes_profile(-1));
        assert!(!first_job_writes_profile(0));
    }

    // economy-complete.md B35, B36, B37, B38: park the own truck; no live truck clears the record; a special session skips
    // the city and country.
    #[test]
    fn b36_park_own_truck() {
        let mut r = Record { vehicle: Some("t1".into()), city: Some("x".into()), country: Some("y".into()), ..Default::default() };
        park_own_truck(&mut r, true, [1.0; 7], "barstow", "california", false);
        assert_eq!((r.city.as_deref(), r.country.as_deref(), r.pose), (Some("barstow"), Some("california"), Some([1.0; 7])));
        let mut s = Record { vehicle: Some("t1".into()), ..Default::default() };
        park_own_truck(&mut s, true, [2.0; 7], "a", "b", true);
        assert_eq!((s.city.as_deref(), s.pose.is_some()), (None, true));
        park_own_truck(&mut r, false, [0.0; 7], "", "", false);
        assert_eq!((r.vehicle, r.city, r.country), (None, None, None));
    }

    // economy-complete.md B39, B40, B 2.2 step 6c and 6d.
    #[test]
    fn b39_b40_unlink_and_reset() {
        let mut r = Record { trailer: Some("tr".into()), trailer_placements: vec![[0.0; 7]], trailer_attached: true, ..Default::default() };
        unlink_trailer(&mut r);
        assert_eq!((r.trailer, r.trailer_placements.len(), r.trailer_attached), (None, 0, false));
        let mut mode = 1;
        let mut s = StoredActor { camera_mode: 0, actor_state: 5, high_beam_style: 1, windows_state: (1, 1), wiper_mode: 2, retarder: 3, display_mode_on_dashboard: 4, display_mode_on_gps: 5, dashboard_map_mode: 0 };
        assign_company_truck(&mut mode, &mut s);
        assert_eq!(mode, MODE_TRUCK);
        assert_eq!((s.camera_mode, s.dashboard_map_mode, s.actor_state, s.windows_state), (2, 1, 0, (0, 0)));
        assert_eq!(s, StoredActor::RESET);
    }

    // economy-complete.md B54, B 2.2 step 10: minutes allowed only from the unlock level.
    #[test]
    fn b54_road_events() {
        assert_eq!(road_events_minutes(5, 5, 939, 600), Some(339));
        assert_eq!(road_events_minutes(4, 5, 939, 600), None);
    }

    // economy-complete.md B58, B59: the job.market tag.
    #[test]
    fn b58_market_tags() {
        assert_eq!(job_market(Source::Quick, false), "quick_job");
        assert_eq!(job_market(Source::FreightMarket, false), "freight_market");
        assert_eq!(job_market(Source::CargoMarket, false), "cargo_market");
        assert_eq!(job_market(Source::Quick, true), "external_contracts");
        assert!(trailer_is_own(true) && !trailer_is_own(false));
    }

    // economy-complete.md B55, B60, B 2.2 step 11: hurry-up cleared; route unless own trailer; no actor stops the route.
    #[test]
    fn b55_make_current() {
        assert_eq!(make_current(false, false, true), MakeCurrent { hurry_up_cleared: true, online_sync: false, start_route: true });
        assert!(!make_current(false, true, true).start_route);
        assert!(!make_current(false, false, false).start_route);
        assert!(make_current(true, false, true).online_sync);
    }

    // economy-complete.md B87, B 4.1 step 7: clear the job.
    #[test]
    fn b87_clear_job() {
        assert!(!clear_job(false, false, true).job_cleared);
        let own = clear_job(true, true, false);
        assert!(own.own_trailer_kept && !own.trailer_released && !own.stored_reset);
        let co = clear_job(true, false, true);
        assert!(co.trailer_released && co.stored_reset);
    }
}
