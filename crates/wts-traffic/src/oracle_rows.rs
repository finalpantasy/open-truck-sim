//! Stock-oracle behavior rows for the lane-change start decision, the junction-slot plan event and the overtake pull-out gate.
//!
//! The rows in `oracle_rows/*.tsv` are inputs and outputs only (names, units, values; no addresses, symbols or code). Each came from
//! calling the stock decision with chosen inputs on a synthetic or snapshot vehicle (private oracle lane, 2026-12-12); the rule
//! each row checks is written up in traffic-complete 27.12, 27.28 and 27.31. A test feeds every row to our equivalent function and
//! compares the outputs; the input-name mapping is documented at each test.
//!
//! Plan-word bits are the rule-word bit numbers of 25.2 (38 to 45, plus 20, 30, 39 to 41, 46 for the slot event).
//!
//! UNREAD STUB INPUTS in our sim (the rows prove the decision, not these inputs; each is an [OPEN] line in run/lanes/backlog-traffic.md):
//! J5 "contested" answers (own and other) = true; J5 "other active" = true; participant count = vehicles whose chain reaches the object
//! within look-ahead; overtake leader rate = 1 (0 when the leader is itself held); lead side word = left, always; vehicle type scalar = -1
//! for every type; plan bits 0 and 29 never set; the ot rows compare child type and direction only (timer states unread).

use crate::lane_change::{
    direction, gate, pullout_child, slot_event, DirIn, GateIn, PullOutIn, Restrict, SlotEvent, ONCOMING,
};
use crate::sim::lane_wire::route_lane_applies;

const LC12_PLAN: &str = include_str!("oracle_rows/lc12_plan_rows.tsv");
const LC12_RULE1: &str = include_str!("oracle_rows/lc12_rule1_rows.tsv");
const J5_ROWS: &str = include_str!("oracle_rows/j5_plan_event_rows.tsv");
const OT_ROWS: &str = include_str!("oracle_rows/ot_pullout_rows.tsv");

/// One table: column name -> value, per row.
struct Table<'a> {
    cols: Vec<&'a str>,
    rows: Vec<Vec<&'a str>>,
}

impl<'a> Table<'a> {
    fn new(text: &'a str) -> Self {
        let mut lines = text.lines().filter(|l| !l.starts_with('#'));
        let cols = lines.next().unwrap().split('\t').collect();
        Table { cols, rows: lines.map(|l| l.split('\t').collect()).collect() }
    }
    fn idx(&self, name: &str) -> usize {
        self.cols.iter().position(|c| *c == name).unwrap_or_else(|| panic!("no column {name}"))
    }
}

struct Row<'a, 'b> {
    t: &'b Table<'a>,
    r: &'b [&'a str],
}

impl Row<'_, '_> {
    fn s(&self, name: &str) -> &str {
        self.r[self.t.idx(name)]
    }
    fn f(&self, name: &str) -> f32 {
        self.s(name).parse().unwrap_or_else(|_| panic!("{name} = {:?}", self.s(name)))
    }
    fn u(&self, name: &str) -> u32 {
        self.f(name) as u32
    }
    fn i(&self, name: &str) -> i32 {
        self.f(name) as i32
    }
    fn b(&self, name: &str) -> bool {
        self.f(name) != 0.0
    }
}

/// Run `check` on every row; returns (rows, failures, first failing row text).
fn run(text: &str, mut check: impl FnMut(&Row) -> Result<(), String>) -> (usize, usize, Option<String>) {
    let t = Table::new(text);
    let (mut bad, mut first) = (0, None);
    for r in &t.rows {
        if let Err(why) = check(&Row { t: &t, r }) {
            bad += 1;
            first.get_or_insert_with(|| format!("{} :: {why}", r.join("\t")));
        }
    }
    (t.rows.len(), bad, first)
}

fn report(name: &str, (n, bad, first): (usize, usize, Option<String>)) {
    println!("oracle rows {name}: {} of {n} pass", n - bad);
    assert_eq!(bad, 0, "{name}: {bad} of {n} rows differ; first: {first:?}");
}

/// Mapping of `lc12_plan_rows.tsv` (direction function with the real start gate, 27.12 / 27.31 item 1):
/// own_lane_p, lane_q -> own lane number P (1 = leftmost) and lane count Q; the keep-right test `pref_nibbles_differ` is P != Q.
/// lane_urban -> lane-flag bit 20; own_lane_oncoming -> ONCOMING; left_lane `oncoming_view_assumed` -> the left lookup finds the oncoming lane (leftmost lane, 27.31 addendum; valid only where stock has one); state_bits -> bit 0 = state_low5 (any of bits 0 to 4), bit 8 = state_bit8.
/// plan38..plan45 -> plan-word bits. lane_len_m -> lane length with the vehicle at its start (remaining = length).
/// move_score -> the gate's lane-change score. The stubs the oracle run used: speed 10 m/s, age 3 s, both lanes usable, route steps
/// pass, no route record, no obstruction. The gate sees a neighbor lane only where one exists (P > 1 for left, P < Q for right).
fn start_decision(row: &Row, p: u32, q: u32, urban: bool, oncoming: bool, state: u32, len: f32, remaining: f32, plan: Restrict,
    score: f32, record_any: bool, route_next: Option<(f32, i32)>, speed: f32, age: f32) -> i32 {
    let din = DirIn {
        state_low5: state & 0x1f != 0,
        state_bit8: state & 0x100 != 0,
        lane_flags: if oncoming { ONCOMING } else { 0 },
        restrict: plan,
        route_lane_applies: route_lane_applies(urban, len, remaining),
        route_next,
        record_any,
        speed,
        age,
        pref_nibbles_differ: p != q,
        route_no_obstruction: true,
        state_free: state == 0,
    };
    let mut g = |dir: i32| {
        gate(&plan, &GateIn {
            dir,
            score,
            state_bit29: false,
            speed,
            lane_found: if dir < 0 { p > 1 || row.s("left_lane") == "oncoming_view_assumed" } else { p < q },
            target_usable: true,
            own_usable: true,
            near_end: remaining < 400.0,
            route_target: true,
            route_own: true,
            route_next: route_next.is_some_and(|(_, delta)| delta == dir),
            route_next_other: route_next.is_some_and(|(_, delta)| delta != dir),
        })
    };
    direction(&din, &mut g)
}

fn plan_bits(row: &Row) -> Restrict {
    let mut w = 0u64;
    for b in [38, 39, 40, 41, 43, 44, 45] {
        if row.b(&format!("plan{b}")) {
            w |= 1 << b;
        }
    }
    Restrict(w)
}

#[test]
fn lc12_plan_rows_match() {
    report("lc12_plan_rows", run(LC12_PLAN, |r| {
        let len = r.f("lane_len_m");
        let got = start_decision(r, r.u("own_lane_p"), r.u("lane_q"), r.b("lane_urban"), r.b("own_lane_oncoming"), r.u("state_bits"), len, len,
            plan_bits(r), r.f("move_score"), false, None, 10.0, 3.0);
        let want = r.i("dir");
        if got == want { Ok(()) } else { Err(format!("got {got}")) }
    }));
}

/// Mapping of `lc12_rule1_rows.tsv` (27.12 rule 1, keep right and the route rule):
/// plan_bits is a list of bit numbers written as two-digit pairs ("3941" = bits 39 and 41), or `none`.
/// record `none` = no route record; `own` = a record lane is held: road_item 77 is the vehicle's own road item (the route rule reads
/// it: next = target_index - own_lane_p lanes over, with remaining_m left on the lane) and 78 another road item (record held, no route
/// step on the own item: keep right is off and the route rule has nothing to do).
/// lane_urban, lane_len_m, remaining_m feed the rule-1 applicability test (500 m / 100 m); s_m is only the position that gives remaining.
fn parse_pairs(s: &str) -> Restrict {
    let mut w = 0u64;
    if s != "none" {
        for pair in s.as_bytes().chunks(2) {
            let n: u32 = std::str::from_utf8(pair).unwrap().parse().unwrap();
            w |= 1 << n;
        }
    }
    Restrict(w)
}

#[test]
fn lc12_rule1_rows_match() {
    report("lc12_rule1_rows", run(LC12_RULE1, |r| {
        let (p, q) = (r.u("own_lane_p"), r.u("lane_q"));
        let own_item = r.s("record") == "own" && r.u("road_item") == 77;
        let record_any = r.s("record") == "own";
        let remaining = r.f("remaining_m");
        let route_next = own_item.then(|| (remaining, r.i("target_index") - p as i32));
        let got = start_decision(r, p, q, r.b("lane_urban"), false, 0, r.f("lane_len_m"), remaining, parse_pairs(r.s("plan_bits")),
            r.f("move_score"), record_any, route_next, r.f("speed_mps"), r.f("age_s"));
        let want = r.i("dir");
        if got == want { Ok(()) } else { Err(format!("got {got}")) }
    }));
}

/// Mapping of `j5_plan_event_rows.tsv` (conflict-slot plan event, 25.4 J1 to J7 with the 27.31 item 2 correction):
/// participants -> SlotEvent.participants; earlier_event 2 -> not first_contested (0 none, 1 an earlier `lane_join` property node,
/// which changes nothing); mode, dist_m -> mode and signed distance d; own_yes, other_yes -> "contested" answers;
/// own_p/own_q/other_p/other_q -> lane nibbles; turn_word, other_count, other_active, speed_mps as named; inNN/outNN = plan bit NN
/// before/after. own_order does not change any output and is not used. Rows with group `gate` use non-junction modes.
fn j5_row(r: &Row) -> Result<(), String> {
    let mut w = 0u64;
    let bits = [20, 30, 39, 40, 41, 43, 44, 45, 46];
    for b in bits {
        if r.b(&format!("in{b}")) {
            w |= 1 << b;
        }
    }
    let e = SlotEvent {
        participants: r.u("participants"),
        first_contested: r.u("earlier_event") != 2,
        mode: r.u("mode"),
        d: r.f("dist_m"),
        own_yes: r.b("own_yes"),
        other_yes: r.b("other_yes"),
        own: (r.u("own_p"), r.u("own_q")),
        other: (r.u("other_p"), r.u("other_q")),
        turn_word: r.u("turn_word"),
        other_count: r.u("other_count"),
        other_active: r.b("other_active"),
        speed: r.f("speed_mps"),
    };
    let got = slot_event(Restrict(w), &e);
    let mut diff = String::new();
    for b in bits {
        let want = r.b(&format!("out{b}"));
        if got.bit(b) != want {
            diff += &format!(" bit{b} got {} want {}", got.bit(b), want);
        }
    }
    if diff.is_empty() { Ok(()) } else { Err(diff) }
}

#[test]
fn j5_plan_event_rows_match() {
    report("j5_plan_event_rows", run(J5_ROWS, j5_row));
}

/// Mapping of `ot_pullout_rows.tsv` (held-up task state 2, the overtake pull-out gate, 27.31 item 3):
/// same_object, lead_rate, plan_b0, plan_b29, lead_side, type_scalar, lane_p -> the PullOutIn fields of the same name;
/// move_score -> score toward the leader side; same_obj_score -> own score of the route-record branch.
/// Outputs compared: child_type (none, 1 = lane change toward the leader side, 2 = route-record child) and child_dir. The columns
/// speed_mps, wait_s, lead_speed_mps, lane_q, lane_urban are swept in the table with no effect on the child decision. next_state,
/// task_ended and subtask are not compared: they depend on the held-up timer and the follow/wait states (27.11), which are
/// unread beyond "side word 0 goes to follow/wait".
#[test]
fn ot_pullout_rows_match() {
    report("ot_pullout_rows", run(OT_ROWS, |r| {
        let got = pullout_child(&PullOutIn {
            same_object: r.b("same_object"),
            lead_rate: r.f("lead_rate"),
            plan_bit0: r.b("plan_b0"),
            plan_bit29: r.b("plan_b29"),
            lead_side: r.i("lead_side"),
            type_scalar: r.f("type_scalar"),
            lane_p: r.u("lane_p"),
            score: r.f("move_score"),
            same_object_score: r.f("same_obj_score"),
        });
        let want = match r.s("child_type") {
            "none" => None,
            t => Some((t.parse::<u8>().unwrap(), r.i("child_dir"))),
        };
        if got == want { Ok(()) } else { Err(format!("got {got:?} want {want:?}")) }
    }));
}

const HORIZON_ROWS: &str = include_str!("oracle_rows/slot_register_horizon_rows.tsv");
const ENTRY_ROWS: &str = include_str!("oracle_rows/slot_entry_state_rows.tsv");

/// Mapping: item_param_m -> the item parameter p; register_horizon_m -> `slot_register_horizon(p)` (2p + 3 m).
#[test]
fn slot_register_horizon_rows_match() {
    report("slot_register_horizon_rows", run(HORIZON_ROWS, |r| {
        let got = crate::lane_change::slot_register_horizon(r.f("item_param_m"));
        if (got - r.f("register_horizon_m")).abs() < 1e-4 { Ok(()) } else { Err(format!("got {got}")) }
    }));
}

/// Mapping: path_distance_m -> d; accepted is always 1 (the method accepts every call); entry_state -> `slot_entry_approaching(d)`.
#[test]
fn slot_entry_state_rows_match() {
    report("slot_entry_state_rows", run(ENTRY_ROWS, |r| {
        let got = if crate::lane_change::slot_entry_approaching(r.f("path_distance_m")) { "approaching" } else { "inside" };
        if got == r.s("entry_state") { Ok(()) } else { Err(format!("got {got}")) }
    }));
}
