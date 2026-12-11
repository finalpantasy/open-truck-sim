//! Life of a traffic vehicle (spec `traffic-complete.md` 9.1, 9.2, 9.3, 9.5, [code]): what counts, the crash-calm trigger
//! tests, the collision handler's first decisions, and which events remove a vehicle. traffic-complete 9.

/// memwatch class token of a traffic vehicle type number (`def/vehicle/traffic_vehicle_type.sii` order). traffic-complete 9.1
/// [measured, C-A-1]: car = 0, 3, 4, 5; truck = 2, 6; bus 8; police 14; fire 15; medical 16; "?" 11 (train).
pub fn class_token(vehicle_type: u32) -> &'static str {
    match vehicle_type {
        0 | 3 | 4 | 5 => "car",
        2 | 6 => "truck",
        8 => "bus",
        14 => "police",
        15 => "fire",
        16 => "medical",
        11 => "?",
        _ => "other",
    }
}

/// The count compared with G: the main list length, one per traffic vehicle (trailers not counted), crashed, stuck,
/// reviving, waiting and protected vehicles included, trains included. traffic-complete 9.1.
pub fn global_count(vehicles_in_main_list: usize) -> usize {
    vehicles_in_main_list
}

/// Crash-calm trigger test at a junction slot. traffic-complete 9.2 [code; the wait-time meaning is inferred]: slot state 0, 1,
/// 3 or 5, once per vehicle, calm at rest (f_calm = 1); the vehicle waited more than 10 s, and either the slot's blocked time
/// exceeds 10 s or a lane query up to 30 m ahead finds an object closer than 10 m (`obstacle_ahead`).
pub fn calm_trigger(slot_state: u32, marked: bool, at_rest: bool, waited: f32, slot_blocked: f32, obstacle_ahead: Option<f32>) -> bool {
    matches!(slot_state, 0 | 1 | 3 | 5) && !marked && at_rest && waited > 10.0 && (slot_blocked > 10.0 || obstacle_ahead.is_some_and(|d| d < 10.0))
}

/// Crash-calm release test. traffic-complete 9.2: calm running, a vehicle in a slot moves faster than 5 m/s and s > 10.
pub fn calm_release(running: bool, speed: f32, s: f32) -> bool {
    running && speed > 5.0 && s > 10.0
}

/// What the collision handler does first. traffic-complete 9.3 steps 1 to 4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collision {
    /// Step 1 (debug only).
    KillFlag,
    /// Step 2: leave the lane (kill flag through the lane link), then the kill flag; removed at the next visit.
    LeaveLaneAndKill,
    /// Step 3: contact ignored.
    Ignored,
    /// Step 4: the physics handler, then the crash task for an unprotected vehicle.
    Physics,
}

pub fn collision(age: f32, other_is_ai: bool, other_age: f32, other_debug_paused_ai: bool) -> Collision {
    if other_debug_paused_ai {
        return Collision::KillFlag;
    }
    if age < 0.5 {
        return Collision::LeaveLaneAndKill;
    }
    if other_is_ai && other_age < 0.5 {
        return Collision::Ignored;
    }
    Collision::Physics
}

/// A crash never removes a vehicle older than 0.5 s: only `collision` of a young vehicle sets the kill flag. traffic-complete 9.3.
pub fn crash_can_remove(age: f32) -> bool {
    age < 0.5
}

/// Whether a new contact adds an entry to the crash task: the same object within 0.01 m of its kept position adds nothing.
/// traffic-complete 9.3 step 4.
pub fn contact_is_new(distance_to_kept: Option<f32>) -> bool {
    distance_to_kept.is_none_or(|d| d >= 0.01)
}

/// Time stamp advance after the protected-vehicle box test (multiplayer only): 5 s when clear, 1 s when blocked.
/// traffic-complete 9.3 step 4.
pub fn protected_stamp_advance(clear: bool) -> f32 {
    if clear { 5.0 } else { 1.0 }
}

/// Events that can end a vehicle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    JunctionWait,
    GivingWay,
    RedLight,
    Stall,
    LaneDrop,
    PrefabEntry,
    CountryBorder,
    MapBorder,
    Age,
    Hour,
    Weather,
    PoliceState,
    Crash,
    /// A lane end with no next lane (a road dead end included).
    NetworkBorder,
}

/// traffic-complete 9.5: only the network border is a removal in itself (9.5a); the rest only change a stay.
pub fn is_removal(c: Cause) -> bool {
    c == Cause::NetworkBorder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_count_9_1() {
        // traffic-complete 9.1; traffic-complete 9 (life of a vehicle)
        assert_eq!([class_token(0), class_token(4), class_token(6), class_token(8), class_token(11), class_token(14)], ["car", "car", "truck", "bus", "?", "police"]);
        assert_eq!(global_count(50), 50);
    }

    #[test]
    fn calm_9_2() {
        // traffic-complete 9.2
        assert!(calm_trigger(3, false, true, 10.5, 11.0, None));
        assert!(calm_trigger(0, false, true, 10.5, 0.0, Some(9.9)));
        assert!(!calm_trigger(0, false, true, 10.5, 0.0, Some(10.0)));
        assert!(!calm_trigger(2, false, true, 20.0, 20.0, None), "slot state 2 never triggers");
        assert!(!calm_trigger(1, true, true, 20.0, 20.0, None), "once per vehicle");
        assert!(!calm_trigger(1, false, false, 20.0, 20.0, None), "calm already running");
        assert!(!calm_trigger(1, false, true, 10.0, 20.0, None));
        assert!(calm_release(true, 5.1, 20.0) && !calm_release(true, 5.0, 20.0) && !calm_release(true, 6.0, 10.0) && !calm_release(false, 6.0, 20.0));
    }

    #[test]
    fn collision_9_3() {
        // traffic-complete 9.3
        assert_eq!(collision(5.0, true, 5.0, true), Collision::KillFlag);
        assert_eq!(collision(0.4, false, 5.0, false), Collision::LeaveLaneAndKill);
        assert_eq!(collision(0.5, true, 0.2, false), Collision::Ignored);
        assert_eq!(collision(0.5, false, 0.2, false), Collision::Physics);
        assert_eq!(collision(3.0, true, 3.0, false), Collision::Physics);
        assert!(crash_can_remove(0.49) && !crash_can_remove(0.5));
        assert!(!contact_is_new(Some(0.005)) && contact_is_new(Some(0.01)) && contact_is_new(None));
        assert_eq!((protected_stamp_advance(true), protected_stamp_advance(false)), (5.0, 1.0));
    }

    #[test]
    fn removals_9_5() {
        // traffic-complete 9.5
        let all = [Cause::JunctionWait, Cause::GivingWay, Cause::RedLight, Cause::Stall, Cause::LaneDrop, Cause::PrefabEntry, Cause::CountryBorder, Cause::MapBorder, Cause::Age, Cause::Hour, Cause::Weather, Cause::PoliceState, Cause::Crash];
        assert!(all.iter().all(|c| !is_removal(*c)));
        assert!(is_removal(Cause::NetworkBorder));
    }
}
