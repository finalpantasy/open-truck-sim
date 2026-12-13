//! What the simulation tells the rules each frame. Plain numbers: no engine types, so the rules
//! test without a truck.

/// One frame of truck state. Metres, seconds, kg, m/s unless a name says otherwise. A field the
/// simulation cannot fill yet stays at its default, which raises nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RulesInput {
    /// Frame time, seconds of real time.
    pub dt: f32,
    /// Game seconds per real second (`fuel::time_scale`): fuel, wear and fatigue run on game time.
    pub time_scale: f32,
    pub speed_mps: f32,
    /// The truck speed limit L at this frame, m/s (rules-complete.md b.8; not the lane-graph limit); 0 when unknown.
    pub speed_limit_mps: f32,
    pub rpm: f32,
    /// Torque the cylinders make before friction, N m (spec `rules.md` 1.2).
    pub gross_torque_nm: f32,
    pub engine_running: bool,
    /// The truck drives itself (autopilot, cutscene): no offence is detected.
    pub autopilot: bool,
    pub low_beams_on: bool,
    /// Night or tunnel: the law wants low beams here.
    pub lights_required: bool,
    /// Drives against the lane's direction.
    pub wrong_way: bool,
    /// The truck's front passed a stop line on red this frame.
    pub crossed_red: bool,
    /// `g_police` is 0: every fine is refused (enforcement.md 9.6).
    pub fines_off: bool,
    /// A special transport job is active: no wrong-way or red-light fine.
    pub special_transport: bool,
    /// A map trigger or console reported an offence this frame (camera 3, weighing 7, inspection 9,
    /// border 10, shoulder 11): the id and how long it stays active.
    pub reported: Reports,
    /// The police list is non-empty (FINE-45 a): gates the timer early check.
    pub police_listed: bool,
    /// Police near at an attempt (FINE-45 b): probability and fine factor. Set it with `set_police`
    /// (region test, FINE-45/50); parked cars use `ListedPolice::parked()` (byte 0), so they are not near inside a state.
    pub police_near_attempt: bool,
    /// The player drives a car: no break rule (R5F-4).
    pub car_mode: bool,
    /// A cutscene is playing (R5F-4).
    pub cutscene: bool,
    /// The pause-like flag is set (R5F-4).
    pub paused: bool,
    /// The country's `driving_tired_offence` flag.
    pub break_checked_here: bool,
    /// Player level (the economy lane's), for the fine factor.
    pub player_level: u32,
    /// A contact of the truck or its trailer this frame, for damage.
    pub contact: Option<Contact>,
    /// A contact with an AI traffic vehicle this frame, for the crash offence.
    pub car_contact: Option<CarContact>,
    pub trailer_attached: bool,
    /// The coupled cargo's `fragility`; 0 when the trailer has no cargo record.
    pub cargo_fragility: f32,
    /// The truck is resting (a rest the game recognizes), so the break timer does not run.
    pub resting: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Report {
    pub offence: u8,
    pub hold_s: f32,
    /// FINE-47: the overspeed (m/s) resolved at the enter event (|v| - L for L > 0, else the stored one), when the report is sent in a
    /// later frame. The fine amount reads it instead of the sending frame's. `None`: the sending frame is the entry.
    pub latched: Option<f32>,
}

/// Most reports one frame carries (no allocation: a fixed buffer; the overflow is latched by the caller and sent on later frames).
pub const MAX_REPORTS: usize = 4;

/// The offence reports of one frame, in site order (rules-complete FINE-47: no per-frame limit, each runs its own attempt).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reports {
    items: [Report; MAX_REPORTS],
    len: u8,
}

impl RulesInput {
    /// None-region shortcut only: the attempt value equals the list value (FINE-45 none-region branch). For real cars,
    /// including parked ones (`ListedPolice::parked()`), use `set_police`, which applies the region test.
    pub fn set_police_listed(&mut self, listed: bool) {
        self.police_listed = listed;
        self.police_near_attempt = listed;
    }
}

impl Reports {
    /// Adds one; false when the buffer is full.
    pub fn push(&mut self, r: Report) -> bool {
        if usize::from(self.len) >= MAX_REPORTS {
            return false;
        }
        self.items[usize::from(self.len)] = r;
        self.len += 1;
        true
    }
    pub fn as_slice(&self) -> &[Report] {
        &self.items[..usize::from(self.len)]
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl From<Option<Report>> for Reports {
    fn from(r: Option<Report>) -> Reports {
        let mut s = Reports::default();
        if let Some(r) = r {
            s.push(r);
        }
        s
    }
}

/// One contact (damage-effects.md 15.1 rules 1 to 3).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Contact {
    /// `|vA - vB|` along the contact normal, m/s.
    pub normal_speed_mps: f32,
    /// The truck body's rotation quaternion x and z parts (roll and pitch; yaw does not matter). Both 0 is upright.
    pub quat_x: f32,
    pub quat_z: f32,
    pub a: ContactBody,
    pub b: ContactBody,
    /// The contact's ignore flag: skipped.
    pub ignore: bool,
    /// The scripted-group test (15.1 rule 1e) is true.
    pub script_test: bool,
    /// Flag byte of the script record; `None` when no record exists.
    pub script_flag: Option<u8>,
    /// The contact is on the trailer, not the truck.
    pub on_trailer: bool,
    /// A dragged, badly coupled trailer: the drag contact speed term, m/s.
    pub drag_speed_mps: Option<f32>,
}

/// One body of a contact pair (15.1 rules 1 and 2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ContactBody {
    /// Physics group.
    pub group: u8,
    /// The body's mass value (a static body is 0).
    pub mass: f32,
    /// Body value of an AI traffic vehicle; `None` when the body is not one.
    pub ai_vehicle_value: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CarContact {
    pub vehicle: u64,
    pub other_speed_mps: f32,
    /// The truck's velocity toward the other vehicle, and the other's toward the truck.
    pub truck_toward_mps: f32,
    pub other_toward_mps: f32,
}

/// One police car of the list (rules-complete FINE-45, FINE-49).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ListedPolice {
    /// The car's region byte.
    pub region_byte: u8,
    /// The car's own `region` restriction entries accept the player's position.
    pub restriction_ok: bool,
}

/// Region value of an item whose country record is the none-region.
pub const NONE_REGION: i32 = -1;

/// FINE-45 (b), FINE-49, FINE-50: police near at an attempt. `item_region` is the region of the nearest road or prefab
/// found within 60 m, else 250 m: `Some(NONE_REGION)` is the none-region (list non-empty), `Some(r)` needs a listed car
/// whose region byte equals `r` and whose restrictions accept the position, and `None` (no item, or an item without a
/// country record) counts as region 0 (FINE-50), so only a car with byte 0 passes. An empty list is never near.
pub fn police_near(listed: &[ListedPolice], item_region: Option<i32>) -> bool {
    if listed.is_empty() {
        return false;
    }
    if item_region == Some(NONE_REGION) {
        return true;
    }
    let r = item_region.unwrap_or(0);
    listed.iter().any(|c| i32::from(c.region_byte) == r && c.restriction_ok)
}

impl ListedPolice {
    /// A parked police car (hookup `traffic.parked.police`, `.patrol` or a police model): its region byte is never
    /// written, so it stays 0 (FINE-50), and it carries no restriction list.
    pub const fn parked() -> Self {
        Self { region_byte: 0, restriction_ok: true }
    }
}

impl RulesInput {
    /// Sets both police values from the list and the nearest item's region (FINE-45): the timer follows the list, the
    /// attempt follows `police_near`.
    pub fn set_police(&mut self, listed: &[ListedPolice], item_region: Option<i32>) {
        self.police_listed = !listed.is_empty();
        self.police_near_attempt = police_near(listed, item_region);
    }
}

#[cfg(test)]
mod police_near_tests {
    use super::*;

    #[test]
    // FINE-POLICE-REGION: FINE-45 (b) / FINE-49 region match
    fn near_follows_the_items_region() {
        let car = |b, ok| ListedPolice { region_byte: b, restriction_ok: ok };
        let l = [car(3, true)];
        assert!(police_near(&l, Some(NONE_REGION)));
        assert!(!police_near(&l, Some(5)));
        assert!(police_near(&l, Some(3)));
        assert!(!police_near(&l, None), "no item counts as region 0: byte 3 fails");
        assert!(police_near(&[car(0, true)], None));
        assert!(!police_near(&[car(3, false)], Some(3)), "restriction rejects the position");
        for r in [None, Some(NONE_REGION), Some(0), Some(3)] {
            assert!(!police_near(&[], r), "empty list is never near");
        }
        let mut i = RulesInput::default();
        i.set_police(&[car(3, true)], Some(5));
        assert!(i.police_listed && !i.police_near_attempt);
        i.set_police(&[car(3, true)], Some(3));
        assert!(i.police_listed && i.police_near_attempt);
        i.set_police(&[car(3, true)], None);
        assert!(i.police_listed && !i.police_near_attempt);
    }

    #[test]
    // FINE-POLICE-CAR: FINE-50 parked cars carry region byte 0
    fn parked_car_is_never_near_inside_a_state() {
        let parked = ListedPolice::parked();
        assert_eq!(parked.region_byte, 0);
        assert!(!police_near(&[parked], Some(1)), "item region 1 (a state record)");
        assert!(!police_near(&[parked], Some(3)));
        assert!(police_near(&[parked], Some(NONE_REGION)), "none-region: list non-empty");
        assert!(police_near(&[parked], None), "no item counts as 0");
        let other = ListedPolice { region_byte: 1, restriction_ok: true };
        assert!(police_near(&[parked, other], Some(1)), "second car with byte 1");
        // stock F-POLICE-NEAR-NEG: parked car inside California (id 1): attempt not near, so the fine stays 140 (no x2)
        let mut i = RulesInput::default();
        i.set_police(&[parked], Some(1));
        assert!(i.police_listed && !i.police_near_attempt);
    }
}
