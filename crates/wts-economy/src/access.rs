//! Which desktop screens are locked: `economy.screen_access_list` of a save (spec `job-offers.md` 5a).
//! Rules: economy-complete.md A 7, C39, C44, C 2.7.
//!
//! The list holds the locked screen ids. A new profile starts with 38 locked ids; every save load locks
//! 12 of them again and then reapplies the own-vehicle rules; closing the results screen after a
//! delivery unlocks Quick Jobs. Nothing here draws: the menus read [`Access::is_locked`].

/// Screen ids locked on a new profile, in the order the stock starter save lists them (5a.1).
pub const NEW_PROFILE: [&str; 38] = [
    "screen.bank", "screen.mail", "jobs.company", "jobs.quick", "screen.skills", "overview.compman_w", "screen.garageman",
    "screen.truckman", "screen.trailerman", "screen.driverman", "screen.recruit", "screen.recruit_map", "screen.real_estate",
    "truck.dealer_map", "truck.eshop", "truck.eshop.used_trucks", "trailer.dealer", "trailer.eshop", "jobs.online",
    "screen.quick.travel", "jobs.cargo.market", "jobs.cargo.market.company_s", "jobs.external.market.online",
    "jobs.external.market.online_s", "convoy.selector", "convoy.init.access", "convoy.sessions", "convoy.current.session",
    "truck.upgrades", "trailer.upgrades", "jobs.bus.company", "jobs.bus.tourist.company", "jobs.car_dispatch", "bus.garage",
    "car.garage", "trailer.config", "screen.bus_mode", "screen.car_mode",
];

/// The screens the trailer lock and unlock events move (E R42, R43).
pub const TRAILER_SCREENS: [&str; 2] = ["trailer.dealer", "trailer.eshop"];

/// How many of [`NEW_PROFILE`] the install's initial save lists (C 2.7); the load-time refresh adds 6, the first desktop 2.
pub const INITIAL_COUNT: usize = 30;

/// The ids every save load locks again before the vehicle rules run (5a.3 rule 1).
pub const RELOCKED_ON_LOAD: [&str; 12] = [
    "jobs.online", "screen.quick.travel", "jobs.cargo.market", "jobs.cargo.market.company_s", "jobs.external.market.online",
    "jobs.external.market.online_s", "convoy.selector", "convoy.init.access", "convoy.sessions", "convoy.current.session",
    "truck.upgrades", "trailer.upgrades",
];

/// `player.flags` bit 3 (value 8): set once the first job is past; while clear and without a job, a load makes
/// the first job (5a.3 rule 7).
pub const FLAG_FIRST_JOB_PAST: u32 = 8;

/// Deliveries before the bank screen opens.
pub const BANK_AFTER_DELIVERIES: u32 = 2;

/// `player.flags` bit 2 (value 4): set at the end of the intro cutscene.
pub const FLAG_INTRO_DONE: u32 = 4;

/// The player's own vehicle slots, `player.my_vehicles` (5a.2). Only what the lock rules read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnVehicles {
    /// `my_vehicles[0].vehicle` is set (and carries its truck data).
    pub truck: bool,
    /// `my_vehicles[0].trailer` is set.
    pub trailer: bool,
    /// `my_vehicles[1].vehicle` (bus).
    pub bus: bool,
    /// `my_vehicles[2].vehicle` (car).
    pub car: bool,
}

/// The locked screen ids, in save order, without duplicates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    locked: Vec<String>,
}

impl Access {
    /// The initial save's 30 locked ids (firstjob-complete C 2.7), before any load refresh.
    pub fn initial() -> Access {
        Access::from_saved(&NEW_PROFILE[..INITIAL_COUNT].iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    /// A new career after the load-time refresh and before any desktop: the initial 30 plus the 6 a career with no own bus, car
    /// or trailer gets (36, firstjob-complete C 2.7 table: first-load autosave, HQ Confirm, `autosave_job`, first control).
    pub fn after_load() -> Access {
        let mut a = Access::initial();
        a.on_load(OwnVehicles::default());
        a
    }

    /// A new career at its first desktop: the initial 30, the 6 the load refresh adds (no own bus, car or trailer),
    /// then the 2 mode screens the desktop build adds with bit 3 clear: 38 ids.
    pub fn new_profile() -> Access {
        Access { locked: NEW_PROFILE.iter().map(|s| s.to_string()).collect() }
    }

    /// The list a save stored. Duplicates are dropped, order is kept.
    pub fn from_saved(list: &[String]) -> Access {
        let mut a = Access { locked: Vec::with_capacity(list.len()) };
        for id in list {
            a.lock(id);
        }
        a
    }

    /// The list to write back to `economy.screen_access_list`.
    pub fn saved(&self) -> &[String] {
        &self.locked
    }

    pub fn is_locked(&self, id: &str) -> bool {
        self.locked.iter().any(|l| l == id)
    }

    pub fn lock(&mut self, id: &str) {
        if !self.is_locked(id) {
            self.locked.push(id.to_string());
        }
    }

    pub fn unlock(&mut self, id: &str) {
        self.locked.retain(|l| l != id);
    }

    fn set(&mut self, ids: &[&str], locked: bool) {
        for id in ids {
            if locked {
                self.lock(id);
            } else {
                self.unlock(id);
            }
        }
    }

    /// Rules 2 and 3: the own truck opens Freight Market and External Contracts (bus and car slots their own
    /// links), the own trailer opens Cargo Market and External Market. Runs on every load and whenever the own
    /// vehicle changes (buying, "Drive it", swapping, selling).
    pub fn own_vehicles(&mut self, own: OwnVehicles) {
        self.set(&["jobs.company", "jobs.online"], !own.truck);
        self.set(&["jobs.bus.company", "jobs.bus.tourist.company"], !own.bus);
        self.set(&["jobs.car_dispatch"], !own.car);
        self.set(&["bus.garage"], !own.bus);
        self.set(&["car.garage"], !own.car);
        self.set(&["jobs.cargo.market", "jobs.cargo.market.company_s", "jobs.external.market.online", "jobs.external.market.online_s", "trailer.config"], !own.trailer);
    }

    /// A save was loaded: re-lock the 12 ids, then run rules 2 and 3 (rule 1). Upgrades stay locked: the check that
    /// opens them is not decoded (rule 4).
    pub fn on_load(&mut self, own: OwnVehicles) {
        self.set(&RELOCKED_ON_LOAD, true);
        self.own_vehicles(own);
    }

    /// The desktop's vehicle-mode bar was built (C-48): with bit 3 clear both mode screens are locked; with it set each is
    /// locked unless its mode (`bus`, `car`) is available.
    pub fn desktop_built(&mut self, bit3: bool, bus_available: bool, car_available: bool) {
        self.set(&["screen.bus_mode"], !bit3 || !bus_available);
        self.set(&["screen.car_mode"], !bit3 || !car_available);
    }

    /// The player got an own truck: Truck Manager and the recruitment map open (rule 8). The Garage and Driver
    /// Managers open on `player.flags` bit 5 instead ([`Access::garage_intro_done`]).
    pub fn truck_acquired(&mut self) {
        self.set(&["screen.truckman", "screen.recruit_map"], false);
    }

    /// `player.flags` bit 5 was set (the garage intro after Company Branding): Garage and Driver Managers open
    /// (spec `truck-dealer.md` 7).
    pub fn garage_intro_done(&mut self) {
        self.set(&["screen.garageman", "screen.driverman"], false);
    }

    /// Trailer lock event run (firstjob-complete E R42): `trailer.dealer` and `trailer.eshop` are added, each only if absent.
    pub fn trailer_lock(&mut self) {
        self.set(&TRAILER_SCREENS, true);
    }

    /// Trailer unlock event run (E R43): both screens leave the list.
    pub fn trailer_unlock(&mut self) {
        self.set(&TRAILER_SCREENS, false);
    }

    /// Real-estate countdown ended (E R44): `screen.real_estate` opens (the caller sends `mail.real_estate`).
    pub fn real_estate_open(&mut self) {
        self.unlock("screen.real_estate");
    }

    /// The two trailer screens' locked state, for the special-event tests (R42, R43).
    pub fn trailer_screens_locked(&self) -> [bool; 2] {
        [self.is_locked(TRAILER_SCREENS[0]), self.is_locked(TRAILER_SCREENS[1])]
    }

    /// The bank opens after exactly this many deliveries (spec `truck-dealer.md` 7, `economy.md` 7.4a).
    pub fn deliveries_done(&mut self, count: u32) {
        if count >= BANK_AFTER_DELIVERIES {
            self.unlock("screen.bank");
        }
    }

    /// The results screen after a delivery was closed: Quick Jobs open (rule 6).
    pub fn results_closed(&mut self) {
        self.unlock("jobs.quick");
    }

    /// Continue on a results screen: Quick Jobs open and the first job is past (`flags` bit 3, so the next load
    /// makes no new first job). Returns the new flags.
    pub fn continue_results(&mut self, flags: u32) -> u32 {
        self.results_closed();
        first_job_past(flags)
    }
}

/// Rule 7: a load makes the first job when the player has no job and the flag bit is clear.
pub fn first_job_due(flags: u32, has_job: bool) -> bool {
    !has_job && flags & FLAG_FIRST_JOB_PAST == 0
}

/// The flags after the first delivery (`[inferred]` in the spec: where stock sets the bit).
pub fn first_job_past(flags: u32) -> u32 {
    flags | FLAG_FIRST_JOB_PAST
}

#[cfg(test)]
mod tests {
    use super::*;

    /// economy-complete.md C39, C44: 30 in the initial save, 36 after the load refresh (the 6 in stock order), 38 after the first desktop.
    #[test]
    fn locks_count_30_then_36_then_38() {
        let mut a = Access::initial();
        assert_eq!(a.saved().len(), 30);
        a.on_load(OwnVehicles::default());
        assert_eq!(a.saved().len(), 36);
        let added: Vec<&str> = a.saved()[30..].iter().map(String::as_str).collect();
        assert_eq!(added, ["jobs.bus.company", "jobs.bus.tourist.company", "jobs.car_dispatch", "bus.garage", "car.garage", "trailer.config"]);
        a.desktop_built(false, false, false);
        assert_eq!(a.saved().len(), 38);
        assert_eq!(a.saved()[36..], ["screen.bus_mode", "screen.car_mode"]);
        assert_eq!(a, Access::new_profile());
        assert_eq!(Access::after_load().saved().len(), 36);
        // bit 3 set: a mode is locked only when unavailable (Ford car DLC installed, no bus).
        let mut b = Access::initial();
        b.desktop_built(true, false, true);
        assert!(b.is_locked("screen.bus_mode") && !b.is_locked("screen.car_mode"));
    }

    #[test]
    fn a_new_profile_has_38_distinct_locked_ids() {
        let a = Access::new_profile();
        assert_eq!(a.saved().len(), 38);
        assert_eq!(Access::from_saved(a.saved()), a, "no duplicates in the starter list");
        assert!(a.is_locked("jobs.quick") && a.is_locked("jobs.company") && a.is_locked("jobs.cargo.market"));
    }

    /// economy-complete.md A 7, C39: after the first delivery the second job comes from Quick Jobs only.
    #[test]
    fn a7_after_the_first_delivery_only_quick_jobs_is_open() {
        let mut a = Access::new_profile();
        a.on_load(OwnVehicles::default());
        let flags = a.continue_results(0);
        let open: Vec<&str> = NEW_PROFILE.iter().copied().filter(|id| id.starts_with("jobs.") && !a.is_locked(id)).collect();
        assert_eq!(open, ["jobs.quick"]);
        assert!(!first_job_due(flags, false));
    }

    #[test]
    fn loading_without_a_truck_keeps_the_freight_screens_locked() {
        let mut a = Access::new_profile();
        a.on_load(OwnVehicles::default());
        for id in ["jobs.company", "jobs.online", "jobs.cargo.market", "jobs.quick"] {
            assert!(a.is_locked(id), "{id}");
        }
        assert_eq!(a.saved().len(), 38);
    }

    #[test]
    fn own_truck_opens_freight_market_and_own_trailer_opens_cargo_market() {
        let mut a = Access::new_profile();
        a.on_load(OwnVehicles { truck: true, ..Default::default() });
        assert!(!a.is_locked("jobs.company") && !a.is_locked("jobs.online"));
        assert!(a.is_locked("jobs.cargo.market") && a.is_locked("trailer.config"));
        a.on_load(OwnVehicles { truck: true, trailer: true, ..Default::default() });
        for id in ["jobs.cargo.market", "jobs.cargo.market.company_s", "jobs.external.market.online", "jobs.external.market.online_s", "trailer.config"] {
            assert!(!a.is_locked(id), "{id}");
        }
        // selling the truck locks them again
        a.own_vehicles(OwnVehicles::default());
        assert!(a.is_locked("jobs.company") && a.is_locked("jobs.cargo.market"));
    }

    #[test]
    fn a_load_locks_the_twelve_again_but_leaves_other_ids_as_saved() {
        let mut a = Access::new_profile();
        a.results_closed();
        a.unlock("screen.bank");
        a.unlock("screen.quick.travel");
        a.on_load(OwnVehicles::default());
        assert!(a.is_locked("screen.quick.travel"), "re-locked on load");
        assert!(!a.is_locked("screen.bank") && !a.is_locked("jobs.quick"), "kept as saved");
    }

    #[test]
    fn results_unlock_quick_jobs_and_the_truck_opens_its_managers() {
        let mut a = Access::new_profile();
        a.results_closed();
        assert!(!a.is_locked("jobs.quick"));
        a.truck_acquired();
        assert!(!a.is_locked("screen.truckman") && !a.is_locked("screen.recruit_map") && a.is_locked("screen.bank"));
        assert!(a.is_locked("screen.garageman") && a.is_locked("screen.driverman"), "those wait for flag bit 5");
        a.garage_intro_done();
        assert!(!a.is_locked("screen.garageman") && !a.is_locked("screen.driverman"));
        a.deliveries_done(1);
        assert!(a.is_locked("screen.bank"));
        a.deliveries_done(2);
        assert!(!a.is_locked("screen.bank"));
        assert_eq!(a.saved().len(), 38 - 6);
    }

    #[test]
    fn continue_unlocks_quick_jobs_and_sets_bit_three() {
        let mut a = Access::new_profile();
        let flags = a.continue_results(FLAG_INTRO_DONE);
        assert!(!a.is_locked("jobs.quick"));
        assert_eq!(flags, FLAG_INTRO_DONE | FLAG_FIRST_JOB_PAST);
        assert!(!first_job_due(flags, false));
    }

    /// firstjob-complete.md E R42, R43, R44: the trailer events move both screens, a second lock adds nothing.
    #[test]
    fn e_trailer_events_and_real_estate() {
        let mut a = Access::new_profile();
        a.trailer_unlock();
        assert_eq!(a.trailer_screens_locked(), [false, false]);
        a.trailer_lock();
        a.trailer_lock();
        assert_eq!(a.trailer_screens_locked(), [true, true]);
        assert_eq!(a.saved().iter().filter(|s| *s == "trailer.dealer" || *s == "trailer.eshop").count(), 2);
        assert!(a.is_locked("screen.real_estate"));
        a.real_estate_open();
        assert!(!a.is_locked("screen.real_estate"));
    }

    #[test]
    fn the_first_job_starts_until_bit_three_is_set() {
        assert!(first_job_due(0, false));
        assert!(!first_job_due(0, true));
        assert!(!first_job_due(first_job_past(0), false));
        assert_eq!(first_job_past(3), 11);
    }
}
