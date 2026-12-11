//! Start camera slot rules (cameras-complete.md section 1 "Default camera", "Camera ids"). Pure; play.rs hooks in.

/// Slot of the interior camera (cam1).
pub const SLOT_INTERIOR: u32 = 2;
/// Slot of the chase camera (cam2).
pub const SLOT_CHASE: u32 = 1;

/// C1 (section 1 Default camera): stored slot 0, 11, 13, 14 or an unavailable camera loads as 2; any other loads as is.
pub fn normalize_slot(stored: u32, available: bool) -> u32 {
    // cam_look::load_slot holds the rule over u8 slots; a stored number above 255 is no slot and loads as is, as before.
    match u8::try_from(stored) {
        Ok(s) => u32::from(crate::cam_look::load_slot(s, |_| available)),
        Err(_) => if available { stored } else { SLOT_INTERIOR },
    }
}

/// C2: our save keeps a view string; the slot it stands for. Unknown strings give None (treated like no save, C5).
/// OPEN C2: the save should store the slot number itself so slots other than 1 and 2, and 14, round-trip (save.rs, not this round).
pub fn slot_of_view(view: &str) -> Option<u32> {
    match view {
        "interior" => Some(SLOT_INTERIOR),
        "chase" => Some(SLOT_CHASE),
        v => v.strip_prefix("cam").and_then(|n| n.parse::<u8>().ok()).and_then(crate::cam_look::slot_of_cam).map(u32::from),
    }
}

/// C3/C4/C5: true when the game starts on cam1. No save -> interior (economy reset writes 2). No first-job override (C4):
/// the first job's cam1 follows from the stored 2.
/// OPEN C3: `available` should be camera-exists + switch accepted in this game state + mask bit (which states clear bits: RUN CAM-K1).
/// OPEN C7: no tie between a failed eye lookup and availability.
pub fn start_is_interior(saved_slot: Option<u32>, available: bool) -> bool {
    saved_slot.is_none_or(|s| normalize_slot(s, available) == SLOT_INTERIOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    // C1: slots 0, 11, 13, 14 and an unavailable camera load as 2; others as is
    fn slots_0_11_13_14_and_unavailable_load_as_2() {
        for s in [0, 11, 13, 14] { assert_eq!(normalize_slot(s, true), 2); }
        assert_eq!(normalize_slot(1, false), 2);
        assert_eq!(normalize_slot(1, true), 1);
        assert_eq!(normalize_slot(7, true), 7);
    }
    #[test]
    // C2: cam1..cam8 slot ids
    fn slot_ids() {
        assert_eq!(slot_of_view("cam1"), Some(2));
        assert_eq!(slot_of_view("cam2"), Some(1));
        assert_eq!(slot_of_view("cam8"), Some(9));
        assert_eq!(slot_of_view("cam9"), None);
        assert_eq!(slot_of_view("interior"), Some(2));
        assert_eq!(slot_of_view("chase"), Some(1));
    }
    #[test]
    // C5: no save -> interior
    fn no_save_is_interior() { assert!(start_is_interior(None, true)); }
    #[test]
    // C6: 13, 14 and 0 load as interior; 1 stays chase
    fn rows_13_14_0_and_chase() {
        for s in [13, 14, 0] { assert!(start_is_interior(Some(s), true), "{s}"); }
        assert!(!start_is_interior(Some(1), true));
    }
    #[test]
    // C3/C4: an unavailable camera falls back to 2; the first job needs no override because it stores 2
    fn unavailable_and_stored_two() {
        assert!(start_is_interior(Some(1), false));
        assert!(start_is_interior(Some(2), true));
    }
}
