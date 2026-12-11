//! Toll pricing, override and pay rules (spec tolls-enforcement-complete T1 to T9, T12) plus the fine-paid
//! step and the report gates (O1, M1, M4). Pure functions; the app wires money, messages and telemetry.
//! Open and left out: T10 (RUN TE-R5), T11 (TE-R6), the id 13 log line of M1 (TE-R4).

use crate::fines::{COUNT, OffenceKind};
use crate::tollgate::{GateType, RouteRecord, toll_amount};

/// Toll Tag accessory price (tolls-enforcement-complete T12); it changes no toll.
pub const TOLL_TAG_PRICE: i32 = 250;

/// Map units to meters for a distance toll (tolls-enforcement-complete T6).
/// tolls-enforcement-complete.md A6 KS distance toll: ceil(D x 0.066 / 1000) with D the route length in map units times 20.
pub const MAP_SCALE: f32 = 20.0;

/// Stored-start sentinel the game reports once the start is cleared (T6, measured).
pub const NO_START: i32 = i32::MAX;

/// Price of one booth lane for a vehicle with `trailers` trailers (tolls-enforcement-complete T2). `prices` are the
/// three triggers (0, 1, 2 or more trailers); a lane whose trigger for that class is missing charges nothing.
pub fn price_for_trailers(prices: [Option<i32>; 3], trailers: u32) -> Option<i32> {
    prices[trailers.min(2) as usize]
}

/// A tollgate's type and toll (tolls-enforcement-complete T1, T3): `kind` None is the compiled default -1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gate {
    pub kind: Option<GateType>,
    pub toll: f32,
}

impl Default for Gate {
    fn default() -> Self {
        Gate { kind: None, toll: 0.0 }
    }
}

/// A map trigger action that overrides a gate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapAction {
    OneTime(f32),
    Start(f32),
    End(f32),
}

impl Gate {
    /// The first map action whose polygon holds the gate sets type and toll (tolls-enforcement-complete T3 step 2).
    /// An oversize gate is never overridden; a negative value is rejected and the gate keeps its type and toll.
    /// Returns whether the gate changed.
    pub fn override_with(&mut self, a: MapAction) -> bool {
        if self.kind == Some(GateType::Oversize) {
            return false;
        }
        let (kind, toll) = match a {
            MapAction::OneTime(t) => (GateType::OneTime, t),
            MapAction::Start(t) => (GateType::Start, t),
            MapAction::End(t) => (GateType::End, t),
        };
        if toll < 0.0 {
            return false;
        }
        *self = Gate { kind: Some(kind), toll };
        true
    }
}

/// What the activation key does (tolls-enforcement-complete T3 step 3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Activation {
    /// Type still -1: logs "Unknown tollgate type", charges nothing.
    Unknown,
    /// Pay this amount through the pay step; -1 is "Calculating toll" (nothing happens).
    Pay(i32),
    /// Store this gate as the toll start; `automatic` shows `toll_start_automatic`.
    StoreStart { automatic: bool },
    /// Oversize: nothing.
    Nothing,
}

/// Barrier semaphore profile found for a start gate (tolls-enforcement-complete T4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarrierProfile {
    /// `ab_toll_a`.
    Automatic,
    /// `ab_toll`, `ab_toll_n`.
    Manual,
}

/// A start is automatic for an oversize gate, a barrier_automatic barrier, or no barrier found
/// (tolls-enforcement-complete T4).
pub fn start_is_automatic(oversize: bool, barrier: Option<BarrierProfile>) -> bool {
    oversize || barrier != Some(BarrierProfile::Manual)
}

/// The stored toll start (T6): one node, a second start overwrites it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DistanceToll {
    pub start_node: Option<u64>,
}

impl DistanceToll {
    /// Run the key on `gate`. `barrier` and `oversize` only matter for a start. `route` is the planner answer for
    /// the stored start to this node. Returns the activation and updates the stored start
    /// (tolls-enforcement-complete T3, T6).
    pub fn activate(&mut self, gate: Gate, node: u64, oversize: bool, barrier: Option<BarrierProfile>, route: RouteRecord) -> Activation {
        match gate.kind {
            None => Activation::Unknown,
            Some(GateType::Oversize) => Activation::Nothing,
            Some(GateType::OneTime) => Activation::Pay(toll_amount(GateType::OneTime, gate.toll, route)),
            Some(GateType::Start) => {
                self.start_node = Some(node);
                Activation::StoreStart { automatic: start_is_automatic(oversize, barrier) }
            }
            Some(GateType::End) => {
                // No stored start: "Error computing toll! (start/end tollgate node is invalid)", A = 0.
                let a = if self.start_node.is_none() { 0 } else { toll_amount(GateType::End, gate.toll, route) };
                if a >= 0 {
                    self.start_node = None;
                }
                Activation::Pay(a)
            }
        }
    }

    /// What the save reads for the stored start position (T6 measured).
    pub fn reported_start(&self, pos: [i32; 3]) -> [i32; 3] {
        if self.start_node.is_some() { pos } else { [NO_START; 3] }
    }
}

/// The obsolete `pay_toll1` to `pay_toll6` presets (tolls-enforcement-complete T7): the fraction is dropped.
pub fn pay_preset(n: usize) -> Option<i32> {
    const P: [f32; 6] = [2.45, 7.05, 8.50, 3.65, 9.55, 11.40];
    n.checked_sub(1).and_then(|i| P.get(i)).map(|v| v.trunc() as i32)
}

/// Who is driving, for the pay step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobContext {
    NoJob,
    OwnTruck,
    OnlineJob,
    /// A quick job in a company truck.
    CompanyTruckJob,
}

/// tolls-enforcement-complete.md A5 toll 9 with its message and A7 employer-paid quick job toll.
/// Result of the pay step (tolls-enforcement-complete T5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payment {
    /// A < 0: log "Unable to pay toll!", nothing else.
    Unable,
    /// Bank expense of `amount` (the balance may go below 0); telemetry `player.tollgate.paid`;
    /// message "Toll of $MONEY$ paid.".
    Player { amount: i32 },
    /// Telemetry and message "Toll of $MONEY$ paid by your employer."; money unchanged.
    Employer { amount: i32 },
}

pub fn pay_step(amount: i32, job: JobContext) -> Payment {
    if amount < 0 {
        return Payment::Unable;
    }
    match job {
        JobContext::CompanyTruckJob => Payment::Employer { amount },
        _ => Payment::Player { amount },
    }
}

/// Where a reported offence goes first (tolls-enforcement-complete O1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportRoute {
    /// Dropped by a gate before anything happens.
    Dropped,
    /// Straight to the fine attempt, the hold ignored.
    Attempt,
    /// Becomes active with the given hold.
    Active,
}

/// Order of the report gates: `g_police` 0 drops; a special transport job drops ids 2 and 5; ids 0, 3, 5, 7, 9 to
/// 13 go straight to the attempt; ids 1, 2, 4, 6, 8 become active (tolls-enforcement-complete O1).
pub fn report_route(kind: OffenceKind, g_police: bool, special_transport: bool) -> ReportRoute {
    if !g_police || (special_transport && matches!(kind, OffenceKind::WrongWay | OffenceKind::RedLight)) {
        return ReportRoute::Dropped;
    }
    match kind.index() {
        1 | 2 | 4 | 6 | 8 => ReportRoute::Active,
        _ => ReportRoute::Attempt,
    }
}

/// The money side of a fine (tolls-enforcement-complete M1, M4).
#[derive(Clone, Debug)]
pub struct FineLedger {
    pub balance: i64,
    pub job_fines: i64,
    pub log: Vec<(u64, u8, i64)>,
    pub count: [u32; COUNT],
    pub sum: [i64; COUNT],
    /// The player's crash and red-light counters.
    pub crashes: u32,
    pub red_lights: u32,
}

impl Default for FineLedger {
    fn default() -> Self {
        FineLedger { balance: 0, job_fines: 0, log: Vec::new(), count: [0; COUNT], sum: [0; COUNT], crashes: 0, red_lights: 0 }
    }
}

/// Side results of paying a fine that the caller turns into records and messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinePaid {
    /// A finance transaction record exists for ids 0 to 12 (id 13 has none).
    pub transaction_record: bool,
    /// Bus jobs lose satisfaction for ids 0, 2 to 6.
    pub bus_penalty: bool,
}

impl FineLedger {
    /// Pay a fine: balance falls (may go below 0), the job total rises, the offence log gets an entry, the id's
    /// count and sum rise; a $0 fine runs all of it. A fined crash (0) or red light (5) bumps the player's counter.
    pub fn pay(&mut self, game_time: u64, kind: OffenceKind, amount: i64) -> FinePaid {
        let n = kind.index();
        self.balance -= amount;
        self.job_fines += amount;
        self.log.push((game_time, n as u8, amount));
        self.count[n] += 1;
        self.sum[n] += amount;
        match n {
            0 => self.crashes += 1,
            5 => self.red_lights += 1,
            _ => {}
        }
        FinePaid { transaction_record: n <= 12, bus_penalty: matches!(n, 0 | 2..=6) }
    }
}

/// A parked or AI police car for the attempt's police-near test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoliceCar {
    /// Region byte of the car's spawn source.
    pub region: u8,
    /// Whether its own restriction list (when it has one) accepts the position.
    pub accepts: bool,
}

/// Police near for the fine attempt (tolls-enforcement-complete O5). `item_region` is the region value of the map
/// item found at the player (`None` = no item): -1 means none and falls back to a non-empty list; otherwise some
/// listed car's region byte equals the item's region (0 with no item) and the car accepts the position.
pub fn police_near_for_attempt(item_region: Option<i32>, cars: &[PoliceCar]) -> bool {
    if item_region == Some(-1) {
        return !cars.is_empty();
    }
    let r = item_region.unwrap_or(0);
    cars.iter().any(|c| i32::from(c.region) == r && c.accepts)
}

/// Trailer legality 0, 1 or 2 (tolls-enforcement-complete O15). `country_validity` holds state tokens of the first
/// trailer; `axle_z_plus_hitch` is |axle z| + |hitch| for the axle the backward walk picks. Result 1 wins when the
/// list is non-empty and lacks the state; result 2 only in California with the per-trailer flag set and the
/// distance strictly over 40 ft (12.192 m).
pub fn trailer_legality(country_validity: &[&str], state: &str, california_flag: bool, axle_z_plus_hitch: f32) -> u8 {
    if !country_validity.is_empty() && !country_validity.contains(&state) {
        return 1;
    }
    if state == "california" && california_flag && axle_z_plus_hitch > 12.192 { 2 } else { 0 }
}

/// Barrier phase bits (tolls-enforcement-complete G11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarrierMessage {
    Open,
    Wait,
}

/// HUD text while registered at a barrier trigger: orange_to_red and green show `message_open`; red and
/// orange_to_green show `message_wait` (tolls-enforcement-complete G11). The solid is present exactly in the wait
/// phases (T11, tolls-enforcement-complete G6).
pub fn barrier_message(phase: crate::tollgate::BarrierPhase) -> BarrierMessage {
    use crate::tollgate::BarrierPhase as P;
    match phase {
        P::Closing | P::Green => BarrierMessage::Open,
        P::Red | P::Opening => BarrierMessage::Wait,
    }
}

/// `gate_item_trigger` interaction modes (tolls-enforcement-complete G7): ai_only 2, player_only 5, ai_and_player 11.
pub const INTERACTION_AI_ONLY: u32 = 2;
pub const INTERACTION_PLAYER_ONLY: u32 = 5;
pub const INTERACTION_AI_AND_PLAYER: u32 = 11;

/// Whether `mode` lets the player open the gate (tolls-enforcement-complete G7).
pub fn interaction_allows_player(mode: u32) -> bool {
    matches!(mode, INTERACTION_PLAYER_ONLY | INTERACTION_AI_AND_PLAYER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fines::KINDS;

    fn kind(i: usize) -> OffenceKind {
        KINDS[i]
    }

    #[test]
    fn price_follows_the_trailer_count_and_a_missing_class_charges_nothing() {
        // tolls-enforcement-complete T2: Golden Gate 26 / 44 / 53, Causeway 14 / 23 / none.
        let gg = [Some(26), Some(44), Some(53)];
        assert_eq!([0, 1, 2, 3].map(|t| price_for_trailers(gg, t)), [Some(26), Some(44), Some(53), Some(53)]);
        assert_eq!(price_for_trailers([Some(14), Some(23), None], 2), None);
        assert_eq!(price_for_trailers([Some(18); 3], 2), Some(18));
    }

    #[test]
    fn the_first_map_action_sets_type_and_toll_and_oversize_never_changes() {
        // tolls-enforcement-complete T1, T3: compiled default -1 / 0; negative rejected; oversize kept.
        let mut g = Gate::default();
        assert_eq!(g, Gate { kind: None, toll: 0.0 });
        assert!(!g.override_with(MapAction::OneTime(-1.0)));
        assert_eq!(g.kind, None);
        assert!(g.override_with(MapAction::OneTime(25.0)));
        assert_eq!(g, Gate { kind: Some(GateType::OneTime), toll: 25.0 });
        assert!(!g.override_with(MapAction::End(-0.5)), "rejected: type and toll stay");
        assert_eq!(g.toll, 25.0);
        let mut o = Gate { kind: Some(GateType::Oversize), toll: 0.0 };
        assert!(!o.override_with(MapAction::Start(3.0)));
        assert_eq!(o.kind, Some(GateType::Oversize));
    }

    #[test]
    fn activation_runs_by_type_and_an_unset_gate_charges_nothing() {
        // tolls-enforcement-complete.md A6 KS distance toll: D = 50000 map meters charges 4
        // tolls-enforcement-complete T3, T4, T6: start stores, end pays from the stored start and clears it.
        let mut dt = DistanceToll::default();
        let unset = Gate::default();
        assert_eq!(dt.activate(unset, 1, false, None, RouteRecord::NotReady), Activation::Unknown);
        let one = Gate { kind: Some(GateType::OneTime), toll: 9.9 };
        assert_eq!(dt.activate(one, 1, false, None, RouteRecord::NotReady), Activation::Pay(9), "fraction dropped");
        let os = Gate { kind: Some(GateType::Oversize), toll: 0.0 };
        assert_eq!(dt.activate(os, 1, true, None, RouteRecord::NotReady), Activation::Nothing);
        let start = Gate { kind: Some(GateType::Start), toll: 0.0 };
        assert_eq!(dt.activate(start, 7, false, Some(BarrierProfile::Manual), RouteRecord::NotReady), Activation::StoreStart { automatic: false });
        assert_eq!(dt.activate(start, 8, false, Some(BarrierProfile::Automatic), RouteRecord::NotReady), Activation::StoreStart { automatic: true });
        assert_eq!(dt.start_node, Some(8), "a second start overwrites");
        assert_eq!(dt.reported_start([1, 2, 3]), [1, 2, 3]);
        let end = Gate { kind: Some(GateType::End), toll: 0.066 };
        assert_eq!(dt.activate(end, 9, false, None, RouteRecord::NotReady), Activation::Pay(-1), "Calculating toll");
        assert!(dt.start_node.is_some(), "a pending route keeps the start");
        // D = 50000 map-scaled meters: ceil(50000 x 0.066 / 1000) = 4.
        assert_eq!(dt.activate(end, 9, false, None, RouteRecord::Ready(Some(2500.0 * MAP_SCALE))), Activation::Pay(4));
        assert_eq!(dt.reported_start([1, 2, 3]), [NO_START; 3]);
        assert_eq!(dt.activate(end, 9, false, None, RouteRecord::Ready(Some(1.0e6))), Activation::Pay(0), "no stored start");
        assert!(start_is_automatic(true, Some(BarrierProfile::Manual)) && start_is_automatic(false, None));
    }

    #[test]
    fn the_pay_step_names_who_pays() {
        // tolls-enforcement-complete T5 (measured: quick job in a company truck, $4 to the employer).
        assert_eq!(pay_step(-1, JobContext::NoJob), Payment::Unable);
        assert_eq!(pay_step(4, JobContext::CompanyTruckJob), Payment::Employer { amount: 4 });
        for j in [JobContext::NoJob, JobContext::OwnTruck, JobContext::OnlineJob] {
            assert_eq!(pay_step(4, j), Payment::Player { amount: 4 });
        }
        assert_eq!(pay_step(0, JobContext::NoJob), Payment::Player { amount: 0 }, "A = 0 still runs the step");
    }

    #[test]
    fn presets_drop_the_fraction_and_the_toll_tag_changes_no_toll() {
        // tolls-enforcement-complete T7, T12
        assert_eq!((1..=6).map(|n| pay_preset(n).unwrap()).collect::<Vec<_>>(), [2, 7, 8, 3, 9, 11]);
        assert_eq!(pay_preset(0), None);
        assert_eq!(pay_preset(7), None);
        assert_eq!(TOLL_TAG_PRICE, 250);
    }

    #[test]
    fn skipping_a_toll_is_never_an_offence() {
        // tolls-enforcement-complete T8: a start gate takes no money and no offence id is a toll offence.
        assert_eq!(toll_amount(GateType::Start, 0.255, RouteRecord::NotReady), 0);
        assert_eq!(KINDS.len(), 14);
    }

    #[test]
    fn report_gates_drop_route_and_hold() {
        // tolls-enforcement-complete O1
        let r = |i, p, s| report_route(kind(i), p, s);
        assert_eq!(r(3, false, false), ReportRoute::Dropped, "g_police 0");
        assert_eq!(r(2, true, true), ReportRoute::Dropped);
        assert_eq!(r(5, true, true), ReportRoute::Dropped);
        assert_eq!(r(0, true, true), ReportRoute::Attempt, "crash is not dropped by a special job");
        for i in [0, 3, 5, 7, 9, 10, 11, 12, 13] {
            assert_eq!(r(i, true, false), ReportRoute::Attempt, "id {i}");
        }
        for i in [1, 2, 4, 6, 8] {
            assert_eq!(r(i, true, false), ReportRoute::Active, "id {i}");
        }
    }

    #[test]
    fn a_fine_moves_money_log_and_counters() {
        // tolls-enforcement-complete M1, M4: balance may go below 0; a $0 fine still runs; id 13 has no record.
        let mut l = FineLedger { balance: 100, ..Default::default() };
        let p = l.pay(10, kind(0), 180);
        assert_eq!((l.balance, l.job_fines, l.crashes, l.count[0], l.sum[0]), (-80, 180, 1, 1, 180));
        assert_eq!(p, FinePaid { transaction_record: true, bus_penalty: true });
        l.pay(11, kind(5), 140);
        assert_eq!(l.red_lights, 1);
        let z = l.pay(12, kind(10), 0);
        assert_eq!((l.count[10], l.log.len(), z.transaction_record, z.bus_penalty), (1, 3, true, false));
        let t = l.pay(13, kind(13), 300);
        assert!(!t.transaction_record);
        assert_eq!(l.log[3], (13, 13, 300));
    }

    #[test]
    fn worked_examples_police_near_legality_and_barrier_text() {
        // tolls-enforcement-complete G9, A5, A7, O5, O15, G7, G11, T10, T11
        // Golden Gate, one trailer: the map trigger sets one_time 44, truck 0.2 m/s inside 3 m, A = 44.
        let mut g = Gate::default();
        g.override_with(MapAction::OneTime(price_for_trailers([Some(26), Some(44), Some(53)], 1).unwrap() as f32));
        let mut dt = DistanceToll::default();
        assert_eq!(dt.activate(g, 1, false, None, RouteRecord::NotReady), Activation::Pay(44));
        // Turner Turnpike, one trailer: 9. Kansas: D = 15152 at 0.066 gives 2, 100000 gives 7.
        assert_eq!(price_for_trailers([Some(3), Some(9), Some(11)], 1), Some(9));
        assert_eq!(toll_amount(GateType::End, 0.066, RouteRecord::Ready(Some(15152.0))), 2);
        assert_eq!(toll_amount(GateType::End, 0.066, RouteRecord::Ready(Some(100000.0))), 7);
        assert_eq!(pay_step(4, JobContext::CompanyTruckJob), Payment::Employer { amount: 4 });
        // O5
        let c = |region, accepts| PoliceCar { region, accepts };
        assert!(!police_near_for_attempt(Some(-1), &[]));
        assert!(police_near_for_attempt(Some(-1), &[c(9, false)]));
        assert!(police_near_for_attempt(Some(3), &[c(3, true)]));
        assert!(!police_near_for_attempt(Some(3), &[c(3, false), c(2, true)]));
        assert!(police_near_for_attempt(None, &[c(0, true)]), "no item: region 0");
        // O15
        assert_eq!(trailer_legality(&[], "texas", false, 0.0), 0);
        assert_eq!(trailer_legality(&["oregon"], "texas", false, 0.0), 1);
        assert_eq!(trailer_legality(&["california"], "california", true, 12.192), 0, "strict");
        assert_eq!(trailer_legality(&[], "california", true, 12.2), 2);
        assert_eq!(trailer_legality(&[], "california", false, 13.0), 0);
        // G11, T11
        use crate::tollgate::{BarrierPhase as P, barrier_solid};
        for p in [P::Green, P::Closing, P::Red, P::Opening] {
            assert_eq!(barrier_message(p) == BarrierMessage::Wait, barrier_solid(p), "{p:?}");
        }
        assert!(interaction_allows_player(INTERACTION_AI_AND_PLAYER) && !interaction_allows_player(INTERACTION_AI_ONLY));
    }
}
