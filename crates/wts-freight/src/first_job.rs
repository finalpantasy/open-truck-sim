//! Rules of the stock first job's take that need no world or UI (firstjob-complete.md section 5, lane D): which
//! truck, where the slot trailer stands, where the truck is put, which route starts, the journey timer, the refusal
//! guards and the log lines. The pool and the score are `market::first_job`.

/// What the first job is driven with (firstjob-complete D R15, D-26).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobTruck {
    /// `/def/vehicle/truck_desktop/<brand>.sii`: odometer 0, wear 0, fuel full (D R20 step 4).
    Desktop(String),
    /// `/def/vehicle/truck_company/<name>.sii`: the offer's own truck, seeded like a Freight Market job.
    Company(String),
}

/// firstjob-complete D R15: a non-empty profile `brand` gives the desktop truck, else the offer's `company_truck`.
pub fn job_truck(brand: &str, company_truck: &str) -> Option<JobTruck> {
    if !brand.is_empty() {
        Some(JobTruck::Desktop(brand.to_string()))
    } else if !company_truck.is_empty() {
        Some(JobTruck::Company(company_truck.to_string()))
    } else {
        None
    }
}

/// firstjob-complete D R20 step 6, D-30: `last_reported_fuel` is the tank size times the fuel fraction.
pub fn last_reported_fuel(tank_size: f32, fraction: f32) -> f32 {
    tank_size * fraction
}

/// A position and rotation (`[w, x, y, z]`, the save's order).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: [f64; 3],
    pub rotation: [f64; 4],
}

/// firstjob-complete D R33, D-52, trailer-parking.md L2: the slot trailer stands at the offer's saved `trailer_place`
/// when that list is not empty (its first entry), else at the company load node stored for the slot index with the
/// node's position and rotation unchanged. `None` (no node for that slot): placing fails and the offer gets the "no
/// trailer" mark, which takes it out of the first-job pool (D R10).
pub fn slot_trailer_pose(trailer_place: &[Pose], load_nodes: &[Pose], slot: usize) -> Option<Pose> {
    trailer_place.first().or_else(|| load_nodes.get(slot)).copied()
}

fn rotate(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let (w, qv) = (q[0], [q[1], q[2], q[3]]);
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross(qv, v).map(|x| 2.0 * x);
    let u = cross(qv, t);
    [v[0] + w * t[0] + u[0], v[1] + w * t[1] + u[1], v[2] + w * t[2] + u[2]]
}

/// firstjob-complete D R20 step 5, D-27, D-29, R36: the truck's pose so its fifth wheel (`fifth_wheel`, truck space)
/// sits on the trailer's kingpin (`kingpin`, trailer space), with the trailer's rotation and no gap. The trailer
/// does not move.
pub fn truck_pose_on_trailer(trailer: Pose, kingpin: [f64; 3], fifth_wheel: [f64; 3]) -> Pose {
    let k = rotate(trailer.rotation, kingpin);
    let f = rotate(trailer.rotation, fifth_wheel);
    Pose { position: [trailer.position[0] + k[0] - f[0], trailer.position[1] + k[1] - f[1], trailer.position[2] + k[2] - f[2]], rotation: trailer.rotation }
}

/// Where the first GPS route leads (firstjob-complete D R21, D-40).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteTo {
    TargetCompany,
    Trailer,
}

/// firstjob-complete D R21, D-40, D R34: with a company truck (the truck is hitched at once) the route goes to the
/// target company; without a truck string the trailer stays unhitched at the node and the route leads to it.
pub fn route_to(truck: Option<&JobTruck>) -> RouteTo {
    if truck.is_some() { RouteTo::TargetCompany } else { RouteTo::Trailer }
}

/// firstjob-complete D R35, D-36: the journey-event (detour) timer is armed with the minutes left to the deadline only
/// when the player's level is at least `journey_events_detour_data.minimal_level` (2 in stock); a new career is level 0.
pub fn journey_timer(level: u32, minimal_level: u32, minutes_to_deadline: u32) -> Option<u32> {
    (level >= minimal_level).then_some(minutes_to_deadline)
}

/// What a click on an offer of a job screen does while the first job is not done (firstjob-complete D R25, D R26, D-45).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeGuard {
    Nothing,
    /// `no_cancel_first_job`
    NoCancelFirstJob,
    /// "You have got a delivery pending!" with a "View Current Job" button.
    FinishCurrentJobFirst,
    Proceed,
}

/// The guard order of D R26: no offer selected, then `player.flags` bit 3 clear, then an existing truck, bus or car job.
pub fn take_guard(offer_selected: bool, first_job_done: bool, has_job: bool) -> TakeGuard {
    if !offer_selected {
        TakeGuard::Nothing
    } else if !first_job_done {
        TakeGuard::NoCancelFirstJob
    } else if has_job {
        TakeGuard::FinishCurrentJobFirst
    } else {
        TakeGuard::Proceed
    }
}

/// firstjob-complete D R16: "First job selected from: <source> to <target>", the source without its
/// `company.volatile.` prefix.
pub fn selected_line(source: &str, target: &str) -> String {
    format!("First job selected from: {} to {}", source.strip_prefix("company.volatile.").unwrap_or(source), target)
}

/// firstjob-complete D R23: the two log lines of an empty pool; stock then runs `quit`.
pub fn empty_pool_lines(hq_city: &str) -> [String; 2] {
    [format!("No valid offers found for player's HQ city '{hq_city}'"), "Error generating first job!".to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: [f64; 4] = [1.0, 0.0, 0.0, 0.0];

    #[test]
    fn d_r15_brand_wins_over_the_company_truck() {
        assert_eq!(job_truck("kenworth_t680", "x"), Some(JobTruck::Desktop("kenworth_t680".into())));
        assert_eq!(job_truck("", "volvo_vnl"), Some(JobTruck::Company("volvo_vnl".into())));
        assert_eq!(job_truck("", ""), None);
    }

    #[test]
    fn d_r20_fuel_is_tank_times_fraction() {
        assert_eq!(last_reported_fuel(1000.0, 1.0), 1000.0);
        assert_eq!(last_reported_fuel(400.0, 0.5), 200.0);
    }

    #[test]
    fn d_r33_slot_trailer_takes_the_saved_place_then_the_slot_node() {
        let a = Pose { position: [1.0, 2.0, 3.0], rotation: ID };
        let n0 = Pose { position: [10.0, 0.0, 0.0], rotation: ID };
        let n1 = Pose { position: [20.0, 0.0, 0.0], rotation: ID };
        assert_eq!(slot_trailer_pose(&[], &[n0, n1], 1), Some(n1));
        assert_eq!(slot_trailer_pose(&[a], &[n0, n1], 1), Some(a));
        // D-52: no node for the slot: placing fails, the offer is marked "no trailer".
        assert_eq!(slot_trailer_pose(&[], &[n0], 3), None);
    }

    #[test]
    fn d_r20_5_truck_fifth_wheel_lands_on_the_kingpin_with_the_trailer_rotation() {
        // Trailer turned 90 degrees about +y: its local -z axis points along world -x.
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let t = Pose { position: [100.0, 5.0, 50.0], rotation: [h, 0.0, h, 0.0] };
        let truck = truck_pose_on_trailer(t, [0.0, 1.2, -1.0], [0.0, 1.0, 7.0]);
        assert_eq!(truck.rotation, t.rotation);
        // Fifth wheel in world space must equal the kingpin in world space.
        let fw = rotate(truck.rotation, [0.0, 1.0, 7.0]);
        let kp = rotate(t.rotation, [0.0, 1.2, -1.0]);
        for i in 0..3 {
            assert!((truck.position[i] + fw[i] - (t.position[i] + kp[i])).abs() < 1e-9);
        }
        // R36: with an unrotated trailer the truck stands ahead of it, about 8 m (kingpin 1 m from the origin, 7 m of cab).
        let flat = truck_pose_on_trailer(Pose { position: [0.0; 3], rotation: ID }, [0.0, 1.2, 1.0], [0.0, 1.0, -7.0]);
        assert!((flat.position[1] - 0.2).abs() < 1e-9 && flat.position[0] == 0.0 && flat.position[2] == 8.0);
    }

    #[test]
    fn d_r21_route_goes_to_the_target_with_a_truck_else_to_the_trailer() {
        assert_eq!(route_to(job_truck("k", "").as_ref()), RouteTo::TargetCompany);
        assert_eq!(route_to(None), RouteTo::Trailer);
    }

    #[test]
    fn d_r35_journey_timer_is_not_armed_on_a_new_career() {
        assert_eq!(journey_timer(0, 2, 90), None);
        assert_eq!(journey_timer(1, 2, 90), None);
        assert_eq!(journey_timer(2, 2, 90), Some(90));
    }

    #[test]
    fn d_r26_guard_order() {
        assert_eq!(take_guard(false, false, true), TakeGuard::Nothing);
        assert_eq!(take_guard(true, false, true), TakeGuard::NoCancelFirstJob);
        assert_eq!(take_guard(true, true, true), TakeGuard::FinishCurrentJobFirst);
        assert_eq!(take_guard(true, true, false), TakeGuard::Proceed);
    }

    #[test]
    fn d_r16_r23_log_lines() {
        assert_eq!(selected_line("company.volatile.ent_whs.san_diego", "hs_mkt.san_diego"), "First job selected from: ent_whs.san_diego to hs_mkt.san_diego");
        assert_eq!(empty_pool_lines("barstow")[0], "No valid offers found for player's HQ city 'barstow'");
        assert_eq!(empty_pool_lines("barstow")[1], "Error generating first job!");
    }
}

/// What the first-job event checks to be ready (firstjob-complete D 2.1 R3, D-01).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventReady<'a> {
    /// Session kind: 2 is a normal career game, 7 the preview or editor.
    pub session_kind: u32,
    /// The game transition word; 0 means none in progress.
    pub transition: u32,
    pub economy_exists: bool,
    pub hq_city: &'a str,
    /// The "HQ missing" mark.
    pub hq_missing: u32,
    pub brand: &'a str,
}

/// firstjob-complete D 2.1 R3, D-01: all six must hold.
pub fn event_ready(e: &EventReady) -> bool {
    e.session_kind == 2 && e.transition == 0 && e.economy_exists && !e.hq_city.is_empty() && e.hq_missing == 0 && !e.brand.is_empty()
}

/// firstjob-complete D-07: the transport counter sum adds every `count_per_dock` entry.
pub fn transport_sum(count_per_dock: &[u32]) -> u32 {
    count_per_dock.iter().sum()
}

/// firstjob-complete D 2.1 R4, D-02: relevant while there is no truck job, `player.flags` bit 3 is clear and the
/// generic, undamaged and clean transport counters all sum to 0. Not relevant: the event is removed from the list.
pub fn event_relevant(has_truck_job: bool, first_job_done: bool, generic: &[u32], undamaged: &[u32], clean: &[u32]) -> bool {
    !has_truck_job && !first_job_done && transport_sum(generic) + transport_sum(undamaged) + transport_sum(clean) == 0
}

/// What one pass over the event list does with the first-job event (firstjob-complete D-04, D-03, D-05).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventStep {
    /// Not relevant: removed from the list.
    Remove,
    /// Relevant and ready: the action (the selection, D-18) runs and the event stays.
    RunAndKeep,
    Keep,
}

/// firstjob-complete D-04, D-05: the list update runs only once the load state machine is past loading (`running`).
pub fn event_step(running: bool, relevant: bool, ready: bool) -> Option<EventStep> {
    if !running {
        None
    } else if !relevant {
        Some(EventStep::Remove)
    } else if ready {
        Some(EventStep::RunAndKeep)
    } else {
        Some(EventStep::Keep)
    }
}

/// firstjob-complete D 2.1 R7a, D-08: at the end of a career load the selection runs when the economy's "first job
/// done" byte is 0, the HQ-missing mark is 0, bit 3 is clear and there is no truck job and no bus job.
pub fn selection_on_load_end(done_byte: u8, hq_missing: u32, first_job_done: bool, truck_job: bool, bus_job: bool) -> bool {
    done_byte == 0 && hq_missing == 0 && !first_job_done && !truck_job && !bus_job
}

/// firstjob-complete D 2.1 R7b, D-09: after the player confirms a new HQ because the old one was missing, the
/// selection runs if bit 3 is clear and there is no truck, bus or car job.
pub fn selection_after_hq_confirm(first_job_done: bool, truck_job: bool, bus_job: bool, car_job: bool) -> bool {
    !first_job_done && !truck_job && !bus_job && !car_job
}

/// What the selection does (firstjob-complete D 2.4 R18, R19, D-18, D-23).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Pool empty: the two log lines of [`empty_pool_lines`], then `quit`.
    EmptyPool,
    /// The take returned false (company or its map item missing): a log line, then `quit`.
    TakeFailed,
    /// Taken: the crash-detection marker is cleared; the job truck follows D R15.
    Taken(Option<JobTruck>),
}

/// firstjob-complete D-18: pool empty -> logs and quit; take false -> log and quit; take true -> clear the marker.
pub fn selection_result(pool_empty: bool, take: Option<bool>, brand: &str, company_truck: &str) -> Selection {
    if pool_empty {
        Selection::EmptyPool
    } else if take != Some(true) {
        Selection::TakeFailed
    } else {
        Selection::Taken(job_truck(brand, company_truck))
    }
}

/// What the take of the first job returns and leaves (firstjob-complete D 2.4 R19, R20 step 1, D-23, D-24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeResult {
    /// Company or map item missing: false.
    Refused,
    /// Trailer extraction failed ("[take job] Failed to extract trailer!"): slot cleared, true, no job, no save.
    NoTrailer,
    /// Full setup, true.
    Job,
}

/// firstjob-complete D-23, D-24: a null company or item is false; a slot with no trailer fails extraction.
pub fn take_result(company_found: bool, item_found: bool, slot_has_trailer: bool) -> TakeResult {
    if !company_found || !item_found {
        TakeResult::Refused
    } else if !slot_has_trailer {
        TakeResult::NoTrailer
    } else {
        TakeResult::Job
    }
}

/// firstjob-complete D-19: a candidate whose company token is not found is skipped.
pub fn candidates_with_company<'a, T>(tokens: &'a [T], found: impl Fn(&T) -> bool + 'a) -> impl Iterator<Item = &'a T> + 'a {
    tokens.iter().filter(move |t| found(t))
}

/// firstjob-complete D-31: the company look is written into every trailer of the chain only when the company look
/// exists and is not plain.
pub fn writes_company_look(look: Option<&str>) -> bool {
    look.is_some_and(|l| !l.is_empty() && l != "plain")
}

/// firstjob-complete D-32: a trailer that exists is flagged coupled.
pub fn couple_flag(trailer_exists: bool) -> bool {
    trailer_exists
}

/// firstjob-complete D-33: only a company truck is hitched at once (instant attach).
pub fn hitches_at_once(truck: Option<&JobTruck>) -> bool {
    matches!(truck, Some(JobTruck::Company(_)))
}

/// firstjob-complete D-37: when the player drives their own assigned vehicle the route setup is skipped.
pub fn route_setup_runs(own_vehicle: bool) -> bool {
    !own_vehicle
}

/// firstjob-complete D-46, D-47: the cancel button and the job-in-progress screens show "no_cancel_first_job" while
/// bit 3 is clear.
pub fn cancel_shows_no_cancel_box(first_job_done: bool) -> bool {
    !first_job_done
}

#[cfg(test)]
mod event_tests {
    use super::*;

    fn ready() -> EventReady<'static> {
        EventReady { session_kind: 2, transition: 0, economy_exists: true, hq_city: "barstow", hq_missing: 0, brand: "kenworth_t680" }
    }

    #[test]
    fn d_01_ready_needs_all_six() {
        // firstjob-complete D-01 D 2.1 R3
        assert!(event_ready(&ready()));
        assert!(!event_ready(&EventReady { session_kind: 7, ..ready() }));
        assert!(!event_ready(&EventReady { transition: 1, ..ready() }));
        assert!(!event_ready(&EventReady { economy_exists: false, ..ready() }));
        assert!(!event_ready(&EventReady { hq_city: "", ..ready() }));
        assert!(!event_ready(&EventReady { hq_missing: 1, ..ready() }));
        assert!(!event_ready(&EventReady { brand: "", ..ready() }));
    }

    #[test]
    fn d_02_d_07_relevant_until_a_job_flag_or_transport() {
        // firstjob-complete D-02 D-07 D 2.1 R4
        assert_eq!(transport_sum(&[1, 2, 3]), 6);
        assert!(event_relevant(false, false, &[0, 0], &[], &[0]));
        assert!(!event_relevant(true, false, &[], &[], &[]));
        assert!(!event_relevant(false, true, &[], &[], &[]));
        assert!(!event_relevant(false, false, &[0, 1], &[], &[]));
        assert!(!event_relevant(false, false, &[], &[1], &[]));
        assert!(!event_relevant(false, false, &[], &[], &[2]));
    }

    #[test]
    fn d_03_d_04_d_05_list_update() {
        // firstjob-complete D-03 D-04 D-05
        assert_eq!(event_step(false, true, true), None);
        assert_eq!(event_step(true, false, true), Some(EventStep::Remove));
        assert_eq!(event_step(true, true, true), Some(EventStep::RunAndKeep));
        assert_eq!(event_step(true, true, false), Some(EventStep::Keep));
    }

    #[test]
    fn d_08_d_09_other_paths_to_the_selection() {
        // firstjob-complete D-08 D-09 D 2.1 R7
        assert!(selection_on_load_end(0, 0, false, false, false));
        assert!(!selection_on_load_end(1, 0, false, false, false));
        assert!(!selection_on_load_end(0, 1, false, false, false));
        assert!(!selection_on_load_end(0, 0, true, false, false));
        assert!(!selection_on_load_end(0, 0, false, true, false));
        assert!(!selection_on_load_end(0, 0, false, false, true));
        assert!(selection_after_hq_confirm(false, false, false, false));
        assert!(!selection_after_hq_confirm(false, false, false, true));
        assert!(!selection_after_hq_confirm(true, false, false, false));
    }

    #[test]
    fn d_18_d_23_d_24_selection_and_take() {
        // firstjob-complete D-18 D-23 D-24 D 2.4 R18 D 2.4 R19
        assert_eq!(selection_result(true, None, "k", ""), Selection::EmptyPool);
        assert_eq!(selection_result(false, Some(false), "k", ""), Selection::TakeFailed);
        assert_eq!(selection_result(false, Some(true), "", "volvo"), Selection::Taken(Some(JobTruck::Company("volvo".into()))));
        assert_eq!(take_result(false, true, true), TakeResult::Refused);
        assert_eq!(take_result(true, false, true), TakeResult::Refused);
        assert_eq!(take_result(true, true, false), TakeResult::NoTrailer);
        assert_eq!(take_result(true, true, true), TakeResult::Job);
    }

    #[test]
    fn d_19_candidate_with_unknown_company_is_skipped() {
        // firstjob-complete D-19
        let c = ["a", "b", "c"];
        let kept: Vec<_> = candidates_with_company(&c, |t| *t != "b").collect();
        assert_eq!(kept, [&"a", &"c"]);
    }

    #[test]
    fn d_30_d_31_d_32_d_33_d_37_trailer_and_route_setup() {
        // firstjob-complete D-30 D-31 D-32 D-33 D-37 D-40 D-45 D-46 D-47 D 2.1 D 2.8
        assert_eq!(last_reported_fuel(300.0, 0.5), 150.0);
        assert!(!writes_company_look(None));
        assert!(!writes_company_look(Some("plain")));
        assert!(writes_company_look(Some("red")));
        assert!(couple_flag(true) && !couple_flag(false));
        assert!(hitches_at_once(Some(&JobTruck::Company("v".into()))));
        assert!(!hitches_at_once(Some(&JobTruck::Desktop("k".into()))));
        assert!(!route_setup_runs(true) && route_setup_runs(false));
        assert_eq!(route_to(Some(&JobTruck::Company("v".into()))), RouteTo::TargetCompany);
        assert_eq!(route_to(None), RouteTo::Trailer);
        assert_eq!(take_guard(true, false, false), TakeGuard::NoCancelFirstJob);
        assert!(cancel_shows_no_cancel_box(false) && !cancel_shows_no_cancel_box(true));
        assert_eq!(journey_timer(2, 2, 90), Some(90));
    }
}

/// What the GPS routes to after the take (firstjob-complete D-41, D-42: not on the stock first-job path).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobRoute {
    /// No player truck: the job trailer's map position.
    TrailerPosition,
    /// Truck with the trailer attached: the end of the trailer's route.
    TrailerRouteEnd,
    /// Truck without the trailer, cargo not loaded: the source company.
    SourceCompany,
    /// Cargo loaded: the target company.
    TargetCompany,
}

/// firstjob-complete D-42: truck mode with a truck job and no player-set target.
pub fn job_route(has_player_truck: bool, trailer_attached: bool, cargo_loaded: bool) -> JobRoute {
    if !has_player_truck {
        JobRoute::TrailerPosition
    } else if trailer_attached {
        JobRoute::TrailerRouteEnd
    } else if cargo_loaded {
        JobRoute::TargetCompany
    } else {
        JobRoute::SourceCompany
    }
}

/// firstjob-complete D-42: the route is replaced only when its end differs from the current last waypoint.
pub fn route_replaced(current_last: Option<[i64; 3]>, new_end: [i64; 3]) -> bool {
    current_last != Some(new_end)
}

/// firstjob-complete D-44, D 2.4 R20 step 11: clearing the offer slot empties it; its trailer is rebuilt unless the
/// item is flagged not to.
pub fn after_take_slot(rebuild_flagged_off: bool) -> (bool, bool) {
    (true, !rebuild_flagged_off)
}

/// firstjob-complete D-51, D-24: one slot trailer per offer slot, built when the company map item is built.
pub fn slot_trailer_count(offer_slots: usize) -> usize {
    offer_slots
}

/// firstjob-complete D-17, D 2.4 R18: the crash-detection marker is set at selection start and cleared only after a
/// successful take; the empty pool and a failed take leave it set (D 2.5 R23).
pub fn marker_after(sel: &Selection) -> bool {
    !matches!(sel, Selection::Taken(_))
}

/// firstjob-complete D 2.5 R24: a failed take logs this line, then quits.
pub const TAKE_FAILED_LINE: &str = "Error generating first job!";

/// firstjob-complete D-48: the four quick travel screens refuse like the cancel button while bit 3 is clear.
pub fn quick_travel_refused(first_job_done: bool) -> bool {
    !first_job_done
}

#[cfg(test)]
mod route_tests {
    use super::*;

    #[test]
    fn d_41_d_42_gps_target_by_state() {
        // firstjob-complete D-41 D-42
        assert_eq!(job_route(false, false, false), JobRoute::TrailerPosition);
        assert_eq!(job_route(true, true, false), JobRoute::TrailerRouteEnd);
        assert_eq!(job_route(true, false, false), JobRoute::SourceCompany);
        assert_eq!(job_route(true, false, true), JobRoute::TargetCompany);
        assert!(!route_replaced(Some([1, 2, 3]), [1, 2, 3]));
        assert!(route_replaced(Some([1, 2, 3]), [1, 2, 4]));
        assert!(route_replaced(None, [1, 2, 3]));
    }

    #[test]
    fn d_44_d_51_slots_and_marker() {
        // firstjob-complete D-44 D-51 D-17 D 2.4 D 2.5 R23 R24
        assert_eq!(after_take_slot(false), (true, true));
        assert_eq!(after_take_slot(true), (true, false));
        assert_eq!(slot_trailer_count(3), 3);
        assert!(marker_after(&Selection::EmptyPool) && marker_after(&Selection::TakeFailed));
        assert!(!marker_after(&Selection::Taken(None)));
        assert_eq!(TAKE_FAILED_LINE, empty_pool_lines("x")[1]);
    }

    #[test]
    fn d_48_d_26_d_27_d_29_quick_travel_and_truck_build() {
        // firstjob-complete D-48 D-26 D-27 D-28 D-29 D 2.6 R25
        assert!(quick_travel_refused(false) && !quick_travel_refused(true));
        assert_eq!(job_truck("b", "c"), Some(JobTruck::Desktop("b".into())));
        let t = Pose { position: [0.0; 3], rotation: [1.0, 0.0, 0.0, 0.0] };
        let p = truck_pose_on_trailer(t, [0.0, 1.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(p.position, [0.0; 3]);
    }
}
