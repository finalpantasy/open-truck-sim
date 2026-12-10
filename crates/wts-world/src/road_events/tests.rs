//! Tests named after the spec sections of `road-events.md`.

use std::collections::HashMap;

use wts_formats::sii::Unit;

use super::data::*;
use super::filter::*;
use super::generate::*;
use super::roll::*;
use super::*;

/// Scripted generator: returns the listed draws and panics when they run out, so a test also
/// pins how many draws a path makes.
struct Seq(Vec<u32>, usize);
impl Seq {
    fn new(v: &[u32]) -> Seq {
        Seq(v.to_vec(), 0)
    }
}
impl Rng32 for Seq {
    fn next_u32(&mut self) -> u32 {
        let v = self.0[self.1];
        self.1 += 1;
        v
    }
}

/// A straight road item with knobs.
struct Fake {
    len: f32,
    fwd_lanes: u32,
    back_lanes: u32,
    f1: u32,
    f2: u32,
    country: String,
    look: String,
    neighbor: Option<String>,
    heights: [f32; 2],
    blocked: bool,
    shoulder: f32,
    edge: f32,
    swapped: bool,
    first_offset: f32,
    lane_type: String,
    /// Points reachable between `-reach` and `len + reach`.
    reach: f32,
    center_reach: f32,
    curvature: f32,
    heading: f32,
}
impl Default for Fake {
    fn default() -> Self {
        Fake {
            len: 100.0,
            fwd_lanes: 1,
            back_lanes: 1,
            f1: 0,
            f2: 0,
            country: "us".into(),
            look: "look_a".into(),
            neighbor: None,
            heights: [0.0; 2],
            blocked: false,
            shoulder: 2.0,
            edge: 0.5,
            swapped: false,
            first_offset: 0.0,
            lane_type: "traffic_lane.road".into(),
            reach: 1000.0,
            center_reach: 1000.0,
            curvature: 0.0,
            heading: 1.0,
        }
    }
}
impl RoadItem for Fake {
    fn flags1(&self) -> u32 {
        self.f1
    }
    fn flags2(&self) -> u32 {
        self.f2
    }
    fn country(&self) -> &str {
        &self.country
    }
    fn has_area_tag(&self, tag: &str) -> bool {
        tag == "urban"
    }
    fn height_offsets(&self) -> [f32; 2] {
        self.heights
    }
    fn road_look(&self) -> &str {
        &self.look
    }
    fn neighbor_road_look(&self) -> Option<&str> {
        self.neighbor.as_deref()
    }
    fn item_length(&self) -> f32 {
        self.len
    }
    fn shoulder_blocked(&self, _f: bool) -> bool {
        self.blocked
    }
    fn shoulder_width(&self, _f: bool) -> f32 {
        self.shoulder
    }
    fn edge_width(&self, _f: bool) -> f32 {
        self.edge
    }
    fn lane_count(&self, f: bool) -> u32 {
        if f { self.fwd_lanes } else { self.back_lanes }
    }
    fn lane_order_swapped(&self, _f: bool) -> bool {
        self.swapped
    }
    fn first_lane_offset(&self, _f: bool) -> f32 {
        self.first_offset
    }
    fn lane_types(&self, _f: bool, _l: u32) -> Vec<String> {
        vec![self.lane_type.clone()]
    }
    fn lane_length(&self, _f: bool, _l: u32) -> f32 {
        self.len
    }
    fn lane_reachable(&self, _f: bool, _l: u32, at: f32) -> bool {
        at >= -self.reach && at <= self.len + self.reach
    }
    fn center_reachable(&self, _f: bool, at: f32) -> bool {
        at >= -self.center_reach && at <= self.len + self.center_reach
    }
    fn lane1_curvature(&self, _f: bool, _at: f32) -> f32 {
        self.curvature
    }
    fn heading_cos(&self, _f: bool, _l: u32, _a: f32, _b: f32) -> f32 {
        self.heading
    }
}

fn ok_def() -> RoadEventDef {
    let mut d = RoadEventDef { name: "ok".into(), outer_lane_allowed: true, ..Default::default() };
    d.fix_up();
    d
}

fn run(def: &RoadEventDef, item: &Fake, mode: Mode) -> (Vec<Placement>, Vec<Reject>) {
    let mut out = Vec::new();
    let mut why = Vec::new();
    let mut rng = Seq::new(&[0x8000_0000; 64]);
    filter(def, item, mode, &mut rng, &mut out, &mut |r| why.push(r));
    (out, why)
}

const FWD: Mode = Mode::Forward { log: true };

fn cut(name: &str, l: f32, r: f32, tokens: usize) -> Cutscene {
    Cutscene { name: name.into(), left_width: l, right_width: r, token_count: tokens, ..Default::default() }
}

// ---- oracle tables ----

fn rows(text: &str) -> Vec<HashMap<String, String>> {
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap().split('\t').collect();
    lines
        .filter(|l| !l.is_empty())
        .map(|l| head.iter().zip(l.split('\t')).map(|(h, v)| (h.to_string(), v.to_string())).collect())
        .collect()
}
fn f(r: &HashMap<String, String>, k: &str) -> f32 {
    r[k].parse().unwrap()
}
fn u(r: &HashMap<String, String>, k: &str) -> u32 {
    r[k].parse().unwrap()
}

fn assert_close(a: f32, b: f32, tol: f32, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a} vs {b}");
}

#[test]
fn s1_3_fix_up_oracle_rows() {
    let t = include_str!("../../tests/data/road_events/fable-roadevt-loader.tsv");
    let rs = rows(t);
    assert_eq!(rs.len(), 480);
    for r in &rs {
        let nl = u(r, "nl") as usize;
        let mut d = RoadEventDef {
            layer_cutscenes: vec![cut("l0", f(r, "la"), f(r, "ra"), 1), cut("l1", 12.5, 0.0, 1)],
            layer_min_curve: vec![f(r, "dmin"), f(r, "dmin")],
            layer_max_curve: vec![f(r, "dmax"), 5.0],
            min_length: f(r, "minlen"),
            max_length: f(r, "maxlen"),
            ..Default::default()
        };
        d.layer_cutscenes.truncate(nl);
        d.layer_min_curve.truncate(nl);
        d.layer_max_curve.truncate(nl);
        d.fix_up();
        assert_close(d.layer_min_curve[0], f(r, "min_curve_stored"), 1e-6, "min curve");
        assert_close(d.layer_max_curve[0], f(r, "max_curve_stored"), 1e-6, "max curve");
        if nl == 2 {
            assert_close(d.layer_max_curve[1], f(r, "max_curve2_stored"), 1e-6, "max curve 2");
        }
        assert_close(d.min_length, f(r, "min_length_stored"), 1e-4, "min length");
        assert_close(d.max_length, f(r, "max_length_stored"), 1e-1, "max length");
        assert_close(d.layer_step, f(r, "layer_step"), 1e-6, "step");
    }
}

/// Definition A (weight wa) carries the tested keys; B (weight wb) is plain.
fn pair(r: &HashMap<String, String>, a_set: u32, b_set: u32) -> Vec<RoadEventDef> {
    let a = RoadEventDef {
        name: "a".into(),
        weight: f(r, "wa"),
        set_idx: a_set,
        min_time_constraint: u(r, "tmin"),
        max_time_constraint: u(r, "tmax"),
        ..Default::default()
    };
    let b = RoadEventDef { name: "b".into(), weight: f(r, "wb"), set_idx: b_set, ..Default::default() };
    vec![a, b]
}

fn check_candidates(r: &HashMap<String, String>, defs: &[RoadEventDef], country: &str, flags2: u32) {
    let c = build_candidates(defs, u(r, "set"), u(r, "t"), country, flags2, &|_| true, &mut |_| {
        Some(Placement { offset: 0.0, lane: 1, forward: true })
    });
    assert_eq!(c.list.len() as u32, u(r, "count"), "{r:?}");
    assert_close(c.total, f(r, "total"), 1e-6, "total");
    assert_close(c.list[0].cumulative, f(r, "cum0"), 1e-6, "cum0");
    if c.list.len() == 2 {
        assert_close(c.list[1].cumulative, f(r, "cum1"), 1e-6, "cum1");
    }
}

#[test]
fn s3_fable_candidates_oracle_rows() {
    let rs = rows(include_str!("../../tests/data/road_events/fable-roadevt-candidates.tsv"));
    assert_eq!(rs.len(), 1024);
    for r in &rs {
        let mut defs = pair(r, u(r, "sa"), u(r, "sb"));
        defs[0].bridge_forbidden = u(r, "fbridge") == 1;
        defs[0].tunnel_forbidden = u(r, "ftunnel") == 1;
        if u(r, "cn") == 1 {
            defs[0].countries = vec!["0".into()];
        }
        if u(r, "xn") == 1 {
            defs[0].excluded_countries = vec!["0".into()];
        }
        check_candidates(r, &defs, &r["cin"], u(r, "itemflags"));
    }
}

#[test]
fn s3_round4_candidates_and_flags_oracle_rows() {
    for t in [
        include_str!("../../tests/data/road_events/roadevt-candidates.tsv"),
        include_str!("../../tests/data/road_events/roadevt-flags.tsv"),
    ] {
        for r in &rows(t) {
            let mut defs = pair(r, u(r, "sa"), u(r, "sb"));
            defs[0].bridge_forbidden = u(r, "fa") == 1;
            defs[0].tunnel_forbidden = u(r, "fb") == 1;
            check_candidates(r, &defs, "", u(r, "itemflags"));
        }
    }
}

// ---- section 1 ----

#[test]
fn s1_2_defaults() {
    let d = RoadEventDef::default();
    assert_eq!((d.set_idx, d.min_length, d.max_length), (0, -1.0, 100000.0));
    assert_eq!((d.min_shoulder_space, d.max_shoulder_space, d.weight), (-1.0, 100.0, 1.0));
    assert_eq!((d.min_time_constraint, d.max_time_constraint, d.min_duration), (0, 1440, 0.0));
    assert!(d.forward_allowed && d.backward_allowed);
    assert!(!d.traffic_block && !d.bridge_forbidden && !d.outer_lane_allowed);
    let c = Cutscene::default();
    assert_eq!((c.left_width, c.right_width, c.lane_height), (-1.0, -1.0, -1.0));
}

fn sii(kind: &str, name: &str, kv: &[(&str, &str)]) -> Unit {
    Unit { kind: kind.into(), name: name.into(), attributes: kv.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
}

#[test]
fn s1_2_keys_and_parent_inheritance() {
    let parent = sii("journey_events_road_event", "j_re.super_parent", &[("excluded_lane_types", "rail"), ("excluded_lane_types", "tram"), ("weight", "4")]);
    let me = sii(
        "journey_events_road_event",
        "j_re.crash",
        &[
            ("parents", "j_re.super_parent"),
            ("set_idx", "1"),
            ("min_length", "31"),
            ("traffic_block", "true"),
            ("layer_cutscenes", "j_cut.a"),
            ("layer_max_curve", "5"),
            ("signs_cutscenes_outer", "j_cut.s"),
            ("signs_distances_outer", "150"),
            ("signs_cutscenes_outer", "j_cut.s2"),
        ],
    );
    let all = [parent.clone(), me.clone()];
    let units = |n: &str| all.iter().find(|u| u.name == n);
    let cuts = |n: &str| Some(cut(n, 15.0, 15.0, 3));
    let d = RoadEventDef::from_unit(&me, &units, &cuts);
    assert_eq!(d.name, "crash");
    // The child lists nothing for excluded_lane_types: the parent's whole array comes over.
    assert_eq!(d.excluded_lane_types, ["rail", "tram"]);
    assert_eq!((d.weight, d.set_idx, d.min_length), (4.0, 1, 31.0));
    assert!(d.traffic_block);
    assert_eq!(d.layer_cutscenes.len(), 1);
    assert_eq!(d.signs_outer.len(), 2);
    // R2: missing sign distances are padded with 0.
    assert_eq!((d.signs_outer[0].distance, d.signs_outer[1].distance), (150.0, 0.0));
}

#[test]
fn s1_2_parent_cycle_stops_at_16_levels() {
    let a = sii("journey_events_road_event", "x.a", &[("parents", "x.a"), ("weight", "2")]);
    let units = |n: &str| (n == "x.a").then_some(&a);
    let d = RoadEventDef::from_unit(&a, &units, &|_| None);
    assert_eq!(d.weight, 2.0);
}

#[test]
fn s1_1_master_and_set_range() {
    let m = Master::stock();
    assert_eq!(m.set_count(), 2);
    let parsed = Master::from_unit(&sii(
        "journey_road_event_master",
        "m",
        &[("max_road_events_count", "100"), ("max_road_events_count", "100"), ("min_road_events_distance", "1500.0"), ("min_road_events_distance", "30.0"), ("probability", "0.017"), ("probability", "0.5")],
    ));
    assert_eq!(parsed, m);
    let d = RoadEventDef { set_idx: 2, ..Default::default() };
    assert!(!d.set_in_range(&m));
    let mgr = Manager::new(m, vec![d, RoadEventDef { set_idx: 1, ..Default::default() }], Mt19937::new(1));
    assert_eq!(mgr.defs.len(), 1);
}

#[test]
fn s1_3_r1_r2_r3_r4_example_1() {
    let mut d = RoadEventDef {
        layer_cutscenes: vec![cut("crash_in", 15.0, 15.0, 1), cut("b", 2.0, 2.0, 1)],
        layer_min_curve: vec![0.0],
        layer_max_curve: vec![5.0],
        min_length: 31.0,
        max_length: 31.0,
        ..Default::default()
    };
    d.fix_up();
    assert_close(d.layer_max_curve[0], 0.9961947, 1e-7, "R1 5 deg");
    assert_eq!(d.layer_min_curve[0], 1.0);
    // R2 padding of the second layer: min 1.0, max the 90 degree cosine.
    assert_eq!(d.layer_min_curve[1], 1.0);
    assert_close(d.layer_max_curve[1], -4.371139e-8, 1e-12, "R2 pad");
    assert_eq!(d.layer_step, 30.0);
    assert_close(d.min_length, 31.1, 1e-5, "R4");
    // R3: a layer with default widths contributes -2 and the step stays 0.
    let mut e = RoadEventDef { layer_cutscenes: vec![Cutscene::default()], ..Default::default() };
    e.fix_up();
    assert_eq!(e.layer_step, 0.0);
}

// ---- section 2 ----

fn mgr(defs: Vec<RoadEventDef>, draws: &[u32]) -> Manager<Seq> {
    // Manager<R> takes any Rng32; Seq is a test generator.
    Manager::new(Master::stock(), defs, Seq::new(draws))
}

fn ctx() -> RollContext {
    RollContext { disabled: false, game_state: 1, slider: 1.0 / 0.03, special_session: false, camera_dist_sq: Some(1.0e6), minute: 600 }
}

fn item<'a>(id: u64, road: &'a Fake, x: i32) -> ItemRef<'a> {
    ItemRef { id, nodes: [[x * 256, 0, 0], [(x + 100) * 256, 0, 0]], road }
}

/// Draws of a successful roll: chance, direction bit, sign, magnitude, pick, seed.
const GOOD: [u32; 6] = [0, 0x8000_0000, 0, 0, 0, 0xFFFF_FFFF];

#[test]
fn s2_r5_r9_r13_r14_roll_creates_record() {
    let road = Fake::default();
    let mut m = mgr(vec![ok_def()], &GOOD);
    let o = m.roll(&item(1, &road, 0), 0, &ctx());
    assert_eq!(o, RollOutcome::Created(0));
    let r = &m.records[0];
    assert_eq!(r.placement, Placement { offset: 0.0, lane: 1, forward: true });
    assert_eq!((r.set, r.serial, r.flags, r.remaining), (0, 0, 0, 0.0));
    assert_eq!(r.seed, 0xFFFF_FFFE);
    assert_eq!(m.serial, 1);
}

#[test]
fn s2_r5_one_roll_per_set() {
    let road = Fake::default();
    let mut d1 = ok_def();
    d1.set_idx = 1;
    // Set 0: chance fails (r = 1 - eps > 0.017); set 1 (0.5): chance passes.
    let mut m = mgr(vec![ok_def(), d1], &[0xFFFF_FFFF, 0, 0x8000_0000, 0, 0, 0, 0xFFFF_FFFF]);
    let o = m.item_entered(&item(1, &road, 0), &ctx());
    assert_eq!(o, [RollOutcome::Ended(Gate::Chance), RollOutcome::Created(0)]);
    assert_eq!(m.records[0].set, 1);
}

#[test]
fn s2_r7_gates() {
    let road = Fake::default();
    let it = item(1, &road, 0);
    let end = |c: RollContext| mgr(vec![ok_def()], &[]).roll(&it, 0, &c);
    assert_eq!(end(RollContext { disabled: true, ..ctx() }), RollOutcome::Ended(Gate::Disabled));
    assert_eq!(end(RollContext { game_state: 6, ..ctx() }), RollOutcome::Ended(Gate::GameState));
    assert_eq!(end(RollContext { slider: 0.0, ..ctx() }), RollOutcome::Ended(Gate::DensityZero));
    assert_eq!(end(RollContext { special_session: true, ..ctx() }), RollOutcome::Ended(Gate::SpecialSession));
}

#[test]
fn s2_options12_slider_scale_is_0_03() {
    assert_eq!(slider_to_scale(1.0), 0.03);
    assert_close(slider_to_scale(100.0), 3.0, 1e-5, "x100");
    assert_close(slider_to_scale(1.0 / 0.03), 1.0, 1e-6, "s");
}

#[test]
fn s2_r5_special_session_restores_only_all_sets() {
    let road = Fake::default();
    let mut m = mgr(vec![ok_def()], &GOOD);
    m.roll(&item(1, &road, 0), 0, &ctx());
    let c = RollContext { special_session: true, ..ctx() };
    let o = m.item_entered(&item(1, &road, 0), &c);
    assert_eq!(o, [RollOutcome::Restored(0), RollOutcome::Ended(Gate::SpecialSession)]);
    assert_eq!(m.records.len(), 1);
}

#[test]
fn s2_r8_camera_distance() {
    let road = Fake::default();
    let it = item(1, &road, 0);
    let end = |d| mgr(vec![ok_def()], &GOOD).roll(&it, 0, &RollContext { camera_dist_sq: d, ..ctx() });
    assert_eq!(end(None), RollOutcome::Ended(Gate::NoCamera));
    assert_eq!(end(Some(302_499.0)), RollOutcome::Ended(Gate::CameraTooClose));
    assert_eq!(end(Some(302_500.0)), RollOutcome::Created(0));
}

#[test]
fn s2_r9_chance_probability_times_scale() {
    // 0.017 x s vs r = (v >> 9) x 2^-23: v = 0x0900_0000 gives r = 0.0703125.
    let road = Fake::default();
    let it = item(1, &road, 0);
    let draws = [0x0900_0000, 0x8000_0000, 0, 0, 0, 0];
    let mut m = mgr(vec![ok_def()], &draws);
    assert_eq!(m.roll(&it, 0, &ctx()), RollOutcome::Ended(Gate::Chance));
    // Set 1 has probability 0.5: 0.5 x 1 >= 0.0703 passes the gate (the roll then needs a set 1 def).
    let mut m = mgr(vec![ok_def()], &[0x0900_0000]);
    assert_eq!(m.roll(&it, 1, &ctx()), RollOutcome::Ended(Gate::NoCandidates));
    // Scale 5 lifts set 0 to 0.085: passes.
    let mut m = mgr(vec![ok_def()], &draws);
    let c = RollContext { slider: 5.0 / 0.03, ..ctx() };
    assert_eq!(m.roll(&it, 0, &c), RollOutcome::Created(0));
}

#[test]
fn s2_r10_cap() {
    let road = Fake::default();
    let mut m = mgr(vec![ok_def()], &[0]);
    m.master.max_count[0] = 1;
    m.records.push(Record { item: 9, nodes: [[0; 3]; 2], placement: Placement { offset: 0.0, lane: 1, forward: true }, def: 0, remaining: 0.0, set: 0, seed: 1, serial: 0, flags: 0 });
    assert_eq!(m.roll(&item(1, &road, 1_000_000), 0, &ctx()), RollOutcome::Ended(Gate::Cap));
}

#[test]
fn s2_r11_spacing_uses_all_four_node_pairs() {
    let road = Fake::default();
    let rec = |x: i32| Record { item: 9, nodes: [[x * 256, 0, 0], [(x + 1) * 256, 0, 0]], placement: Placement { offset: 0.0, lane: 1, forward: true }, def: 0, remaining: 0.0, set: 0, seed: 1, serial: 0, flags: 0 };
    // Set 0 spacing 1500 m: a record's node 1 at 1000 m from our node 0 is too near.
    let mut m = mgr(vec![ok_def()], &[0]);
    m.records.push(rec(1000));
    assert_eq!(m.roll(&item(1, &road, 0), 0, &ctx()), RollOutcome::Ended(Gate::Spacing));
    // Everything at least 1500 m away passes the gate (item nodes are at 0 and 100).
    let mut m = mgr(vec![ok_def()], &GOOD);
    m.records.push(rec(1700));
    assert_eq!(m.roll(&item(1, &road, 0), 0, &ctx()), RollOutcome::Created(1));
    // Scale 0.5 doubles the spacing: 1700 m is now too near.
    let mut m = mgr(vec![ok_def()], &[0]);
    m.records.push(rec(1700));
    let c = RollContext { slider: 0.5 / 0.03, ..ctx() };
    // Chance with s = 0.5 is 0.0085: r = 0 passes.
    assert_eq!(m.roll(&item(1, &road, 0), 0, &c), RollOutcome::Ended(Gate::Spacing));
}

#[test]
fn s2_r6_restore_pass_and_fail() {
    let road = Fake::default();
    let mut m = mgr(vec![ok_def()], &GOOD);
    m.roll(&item(1, &road, 0), 0, &ctx());
    // Same item again: restored, no draws (the script is exhausted).
    assert_eq!(m.roll(&item(1, &road, 0), 0, &ctx()), RollOutcome::Restored(0));
    // The item changed so the placement fails: record deleted.
    let narrow = Fake { f1: F1_SECRET, ..Default::default() };
    assert_eq!(m.roll(&item(1, &narrow, 0), 0, &ctx()), RollOutcome::Dropped);
    assert!(m.records.is_empty());
}

#[test]
fn s2_r6_special_session_keeps_failed_record() {
    let road = Fake::default();
    let mut m = mgr(vec![ok_def()], &GOOD);
    m.roll(&item(1, &road, 0), 0, &ctx());
    let bad = Fake { f1: F1_SECRET, ..Default::default() };
    let c = RollContext { special_session: true, ..ctx() };
    assert_eq!(m.roll(&item(1, &bad, 0), 0, &c), RollOutcome::Dropped);
    assert_eq!(m.records.len(), 1);
}

#[test]
fn s2_r13_pick_first_cumulative_at_or_above() {
    let c = Candidates {
        list: vec![
            Candidate { def: 0, placement: Placement { offset: 0.0, lane: 1, forward: true }, cumulative: 6.0 },
            Candidate { def: 1, placement: Placement { offset: 0.0, lane: 1, forward: true }, cumulative: 12.0 },
        ],
        total: 12.0,
    };
    assert_eq!(c.pick(0.4 * 12.0).unwrap().def, 0);
    assert_eq!(c.pick(6.0).unwrap().def, 0);
    assert_eq!(c.pick(6.1).unwrap().def, 1);
}

// ---- section 3 ----

#[test]
fn s3_r17_time_window() {
    assert!(!time_window_passes(480, 1080, 479));
    assert!(time_window_passes(480, 1080, 480));
    assert!(time_window_passes(480, 1080, 1080));
    assert!(!time_window_passes(480, 1080, 1081));
    // Wrap, and min = max counts as a wrap.
    assert!(time_window_passes(1200, 100, 1300) && time_window_passes(1200, 100, 50) && !time_window_passes(1200, 100, 600));
    assert!(time_window_passes(500, 500, 0));
    assert!(time_window_passes(0, 1440, 1439));
}

#[test]
fn s3_r18_area_tag_and_r16_countries() {
    let mut d = ok_def();
    d.area_tag = Some("urban".into());
    assert!(def_passes_static(&d, 0, 0, "us", 0, |t| t == "urban"));
    assert!(!def_passes_static(&d, 0, 0, "us", 0, |_| false));
    d.area_tag = None;
    d.countries = vec!["us".into()];
    assert!(def_passes_static(&d, 0, 0, "us", 0, |_| true));
    assert!(!def_passes_static(&d, 0, 0, "ca", 0, |_| true));
    d.countries.clear();
    d.excluded_countries = vec!["us".into()];
    assert!(!def_passes_static(&d, 0, 0, "us", 0, |_| true));
}

#[test]
fn s3_r19_bridge_bit_29_tunnel_bit_16() {
    let mut d = ok_def();
    d.bridge_forbidden = true;
    d.tunnel_forbidden = true;
    assert!(!def_passes_static(&d, 0, 0, "", 1 << 29, |_| true));
    assert!(!def_passes_static(&d, 0, 0, "", 1 << 16, |_| true));
    assert!(def_passes_static(&d, 0, 0, "", 1 << 28, |_| true));
}

#[test]
fn s3_r20_r21_candidates_use_road_filter_and_cumulative_weights() {
    let road = Fake::default();
    let mut a = ok_def();
    a.weight = 3.0;
    let mut b = ok_def();
    b.weight = 5.0;
    b.min_length = 500.0; // does not fit on a 100 m lane
    let mut c = ok_def();
    c.weight = 2.0;
    let defs = [a, b, c];
    let mut rng = Seq::new(&[0x8000_0000, 0, 0, 0x8000_0000, 0, 0, 0x8000_0000, 0, 0, 0x8000_0000, 0, 0]);
    let cs = candidates_for_item(&defs, 0, 0, &road, &mut rng);
    assert_eq!(cs.list.iter().map(|c| (c.def, c.cumulative)).collect::<Vec<_>>(), [(0, 3.0), (2, 5.0)]);
    assert_eq!(cs.total, 5.0);
}

// ---- section 4: item checks ----

#[test]
fn s4_modes() {
    let road = Fake { back_lanes: 1, ..Default::default() };
    let d = ok_def();
    assert_eq!(run(&d, &road, Mode::Forward { log: false }).0, [Placement { offset: 0.0, lane: 1, forward: true }]);
    assert_eq!(run(&d, &road, Mode::Backward { log: false }).0, [Placement { offset: 0.0, lane: 1, forward: false }]);
}

#[test]
fn s4_r22_item_flags_reject() {
    for bit in [F1_NOT_IN_UI_MAP, F1_WITHOUT_AI, F1_SECRET] {
        let road = Fake { f1: bit, ..Default::default() };
        let (o, why) = run(&ok_def(), &road, FWD);
        assert!(o.is_empty());
        assert_eq!(why, [Reject::ItemFlags]);
    }
}

#[test]
fn s4_r23_road_look_height_and_neighbor() {
    let mut d = ok_def();
    d.allowed_road_looks = vec!["look_a".into()];
    assert_eq!(run(&d, &Fake { heights: [0.0, 0.2], ..Default::default() }, FWD).1, [Reject::HeightOffsetConflict]);
    assert_eq!(run(&d, &Fake { neighbor: Some("look_b".into()), ..Default::default() }, FWD).1, [Reject::NeighborRoadLookConflict]);
    assert_eq!(run(&d, &Fake { neighbor: Some("look_a".into()), ..Default::default() }, FWD).0.len(), 1);
    // Only checked when allowed_road_looks is set.
    assert_eq!(run(&ok_def(), &Fake { heights: [1.0, 0.0], ..Default::default() }, FWD).0.len(), 1);
}

#[test]
fn s4_r24_shoulder_blocked_bits() {
    assert_eq!(run(&ok_def(), &Fake { blocked: true, ..Default::default() }, FWD).1, [Reject::ShoulderBlocked]);
    assert_eq!((F2_SHOULDER_BLOCKED_A, F2_SHOULDER_BLOCKED_B), (1 << 22, 1 << 23));
}

#[test]
fn s4_r25_direction_allowed() {
    let mut d = ok_def();
    d.forward_allowed = false;
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::DirectionNotAllowed]);
    assert_eq!(run(&d, &Fake::default(), Mode::Backward { log: true }).0.len(), 1);
}

#[test]
fn s4_r26_allowed_and_excluded_looks() {
    let mut d = ok_def();
    d.allowed_road_looks = vec!["look_b".into()];
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::RoadLook]);
    d.allowed_road_looks.clear();
    d.excluded_road_looks = vec!["look_a".into()];
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::RoadLook]);
}

#[test]
fn s4_r27_left_hand_must_match() {
    let mut d = ok_def();
    assert_eq!(run(&d, &Fake { f1: F1_LEFT_HAND, ..Default::default() }, FWD).1, [Reject::Handedness]);
    d.left_hand_traffic = true;
    assert_eq!(run(&d, &Fake { f1: F1_LEFT_HAND, ..Default::default() }, FWD).0.len(), 1);
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::Handedness]);
}

#[test]
fn s4_r28_max_below_min_length() {
    let mut d = ok_def();
    d.min_length = 50.0;
    d.max_length = 40.0;
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::MaxBelowMinLength]);
}

#[test]
fn s4_r29_shoulder_space_bounds() {
    let mut d = ok_def();
    d.min_shoulder_space = 3.0;
    // 2.0 + 0.5 = 2.5 < 3: too narrow; with the side blocked the edge counts 0 (blocked rejects first).
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::ShoulderTooNarrow]);
    d.min_shoulder_space = 2.5;
    d.max_shoulder_space = 2.5;
    assert_eq!(run(&d, &Fake::default(), FWD).0.len(), 1);
    d.max_shoulder_space = 2.4;
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::ShoulderTooWide]);
}

#[test]
fn s4_r30_zero_lanes_reject() {
    assert_eq!(run(&ok_def(), &Fake { fwd_lanes: 0, ..Default::default() }, FWD).1, [Reject::NoLanes]);
}

#[test]
fn s4_r31_allowed_lane_numbers() {
    let road = Fake { fwd_lanes: 3, ..Default::default() };
    let lanes = |d: &RoadEventDef, r: &Fake| run(d, r, Mode::Enumerate).0.iter().filter(|p| p.forward).map(|p| p.lane).collect::<Vec<_>>();
    let mut d = RoadEventDef { inner_lane_allowed: true, ..Default::default() };
    d.fix_up();
    assert_eq!(lanes(&d, &road), [1]);
    let mut d = RoadEventDef { outer_lane_allowed: true, center_lane_allowed: true, ..Default::default() };
    d.fix_up();
    assert_eq!(lanes(&d, &road), [2, 3]);
    // Swapped on a one-sided look: lane 1 takes the outer flag.
    let swapped = Fake { fwd_lanes: 3, swapped: true, ..Default::default() };
    assert_eq!(lanes(&d, &swapped), [1, 2]);
    // n = 1: inner or outer allows lane 1; center alone does not.
    let one = Fake::default();
    let mut c = RoadEventDef { center_lane_allowed: true, ..Default::default() };
    c.fix_up();
    assert_eq!(run(&c, &one, FWD).1, [Reject::NoAllowedLane]);
    let mut i = RoadEventDef { inner_lane_allowed: true, ..Default::default() };
    i.fix_up();
    assert_eq!(lanes(&i, &one), [1]);
    // allowed_lanes_count must contain n; traffic_block needs n > 1.
    let mut d = ok_def();
    d.allowed_lanes_count = vec![2];
    assert_eq!(run(&d, &one, FWD).1, [Reject::LaneCount]);
    let mut d = ok_def();
    d.traffic_block = true;
    assert_eq!(run(&d, &one, FWD).1, [Reject::TrafficBlockSingleLane]);
}

#[test]
fn s4_r32_semaphore_profile() {
    let mut d = ok_def();
    d.semaphore_profile_1x1 = Some("prof".into());
    assert_eq!(run(&d, &Fake::default(), FWD).0.len(), 1);
    assert_eq!(run(&d, &Fake { fwd_lanes: 2, ..Default::default() }, FWD).1, [Reject::Semaphore]);
    assert_eq!(run(&d, &Fake { back_lanes: 2, ..Default::default() }, FWD).1, [Reject::Semaphore]);
    assert_eq!(run(&d, &Fake { first_offset: 0.2, ..Default::default() }, FWD).1, [Reject::Semaphore]);
    // R35: a semaphore needs a lane of at least 50 m.
    assert_eq!(run(&d, &Fake { len: 49.0, ..Default::default() }, FWD).1, [Reject::TooShort]);
}

#[test]
fn s4_r33_lane_shuffle_draws() {
    // 3 allowed lanes: floor(3/2) = 1 swap, two draws; Mode 0 then draws sign and magnitude.
    let road = Fake { fwd_lanes: 3, back_lanes: 0, ..Default::default() };
    let mut d = RoadEventDef { inner_lane_allowed: true, outer_lane_allowed: true, center_lane_allowed: true, ..Default::default() };
    d.fix_up();
    // Direction bit forward; swap positions floor(0 x 3 / 2^32) = 0 and floor(0.99 x 3) = 2: lanes [3, 2, 1].
    let mut rng = Seq::new(&[0x8000_0000, 0, 0xFFFF_FFFF, 0, 0]);
    let mut out = Vec::new();
    filter(&d, &road, Mode::Random, &mut rng, &mut out, &mut |_| {});
    assert_eq!(out, [Placement { offset: 0.0, lane: 3, forward: true }]);
}

// ---- section 4.2 ----

#[test]
fn s4_r34_lane_types() {
    let mut d = ok_def();
    d.excluded_lane_types = vec!["traffic_lane.road".into()];
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::LaneType]);
    d.excluded_lane_types.clear();
    d.allowed_lane_types = vec!["traffic_lane.rail".into()];
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::LaneType]);
    d.allowed_lane_types = vec!["traffic_lane.road".into()];
    assert_eq!(run(&d, &Fake::default(), FWD).0.len(), 1);
}

/// `j_re.crash_in`-like definition of worked example 2.
fn crash_in() -> RoadEventDef {
    let mut d = RoadEventDef {
        outer_lane_allowed: true,
        min_length: 31.0,
        max_length: 31.0,
        layer_cutscenes: vec![cut("crash_in", 15.0, 15.0, 4)],
        layer_min_curve: vec![0.0],
        layer_max_curve: vec![5.0],
        ..Default::default()
    };
    d.fix_up();
    d
}

#[test]
fn s4_r35_geometry_worked_example_2() {
    let d = crash_in();
    let g = Geometry::new(&d, 100.0).unwrap().with_step(&d, 100.0).unwrap();
    assert_close(g.half, 34.99999, 1e-4, "half");
    assert_close(g.middle(100.0), 30.00002, 1e-3, "middle");
    let (s, e) = g.start_end(0.0);
    assert_close(s, 34.99999, 1e-4, "start");
    assert_close(e, 65.00001, 1e-4, "end");
}

#[test]
fn s4_r35_short_lane_and_middle_space() {
    let d = crash_in();
    // min_length 31.1: a 31 m lane rejects.
    assert_eq!(run(&d, &Fake { len: 31.0, ..Default::default() }, FWD).1, [Reject::TooShort]);
    // A start cutscene whose left width exceeds the capped length leaves no middle space.
    let mut wide = d.clone();
    wide.start_cutscene = Some(cut("s", 40.0, 0.0, 1));
    assert_eq!(run(&wide, &Fake { len: 100.0, ..Default::default() }, FWD).1, [Reject::NotEnoughMiddleSpace]);
}

#[test]
fn s4_r35_slack_with_start_and_end_cutscenes() {
    let mut d = ok_def();
    d.max_length = 60.1;
    d.start_cutscene = Some(cut("s", 2.0, 4.0, 1));
    d.end_cutscene = Some(cut("e", 6.0, 8.0, 1));
    let g = Geometry::new(&d, 100.0).unwrap();
    // slack = 100 + S_r(4) + E_l(6) - min(100, 60.1) = 49.9
    assert_close(g.half, 24.95, 1e-4, "half");
}

#[test]
fn s4_r35_mode_0_offset_is_integer_with_sign() {
    let d = crash_in();
    let road = Fake::default();
    let go = |sign: u32, mag: u32| {
        let mut rng = Seq::new(&[0x8000_0000, sign, mag]);
        let mut out = Vec::new();
        filter(&d, &road, Mode::Random, &mut rng, &mut out, &mut |_| {});
        out[0].offset
    };
    // trunc(half) + 1 = 35 values: floor(0.5 x 35) = 17.
    assert_eq!(go(0, 0x8000_0000), -17.0);
    assert_eq!(go(0x8000_0000, 0x8000_0000), 17.0);
    assert_eq!(go(0x7FFF_FFFF, 0), 0.0);
    assert_eq!(go(0x8000_0000, 0xFFFF_FFFF), 34.0);
}

#[test]
fn s4_r35_mode_5_enumerates_offsets() {
    let d = crash_in();
    let (p, _) = run(&d, &Fake::default(), Mode::Enumerate);
    let fwd: Vec<f32> = p.iter().filter(|p| p.forward).map(|p| p.offset).collect();
    // half = 34.99999, step 30: +-34.99999, +-4.99999, then 0 (offsets that keep the middle > 0
    // and the curvature pass; all do on a straight road).
    assert_eq!(fwd.len(), 5);
    assert_close(fwd[0], 34.99999, 1e-4, "f0");
    assert_close(fwd[2], 4.99999, 1e-4, "f1");
    assert_eq!(fwd[4], 0.0);
    assert_eq!(p.len(), 10); // forward then backward
}

#[test]
fn s4_r36_middle_must_be_positive() {
    // Item longer than the lane by nothing: a start cutscene wider than the item.
    let mut d = ok_def();
    d.start_cutscene = Some(cut("s", 150.0, 1.0, 1));
    assert_eq!(run(&d, &Fake::default(), FWD).1, [Reject::MiddleNotPositive]);
}

#[test]
fn s4_r37_traffic_block_35_m() {
    let mut d = ok_def();
    d.traffic_block = true;
    let road = Fake { fwd_lanes: 2, back_lanes: 1, reach: 34.0, ..Default::default() };
    let mut d2 = d.clone();
    d2.inner_lane_allowed = true;
    // half = 0: start 0, end 100; needs -35 and 135.
    assert_eq!(run(&d2, &road, FWD).1, [Reject::NotEnoughSpaceForTrafficBlock]);
    let road = Fake { reach: 35.0, ..road };
    assert_eq!(run(&d2, &road, FWD).0.len(), 1);
    // Semaphore: 50 m.
    let mut s = ok_def();
    s.semaphore_profile_1x1 = Some("p".into());
    assert_eq!(run(&s, &Fake { reach: 49.0, ..Default::default() }, FWD).1, [Reject::NotEnoughSpaceForTrafficBlock]);
    assert_eq!(run(&s, &Fake { reach: 50.0, ..Default::default() }, FWD).0.len(), 1);
}

#[test]
fn s4_r38_centerline_displacement() {
    let mut d = ok_def();
    d.centerline_displacement = true;
    assert_eq!(run(&d, &Fake { f2: F2_CENTER_BLOCKED, ..Default::default() }, FWD).1, [Reject::CenterBlocked]);
    assert_eq!(run(&d, &Fake { back_lanes: 2, ..Default::default() }, FWD).1, [Reject::OppositeLanes]);
    assert_eq!(run(&d, &Fake { center_reach: 23.0, ..Default::default() }, FWD).1, [Reject::NotEnoughSpaceForCenterlane]);
    assert_eq!(run(&d, &Fake { curvature: 0.016, ..Default::default() }, FWD).1, [Reject::CurvatureAround]);
    assert_eq!(run(&d, &Fake { curvature: -0.015, center_reach: 24.0, ..Default::default() }, FWD).0.len(), 1);
}

#[test]
fn s4_r39_layer_curvature_cosines() {
    let d = crash_in();
    // Limits [0.9961947 - 1e-5, 1.0 + 1e-5].
    assert_eq!(run(&d, &Fake { heading: 0.9962, ..Default::default() }, FWD).0.len(), 1);
    assert_eq!(run(&d, &Fake { heading: 0.99, ..Default::default() }, FWD).1, [Reject::CurvatureCheck]);
    // A tighter heading than min_curve (cos above 1 + eps) also rejects.
    assert_eq!(run(&d, &Fake { heading: 1.01, ..Default::default() }, FWD).1, [Reject::CurvatureCheck]);
}

#[test]
fn s4_r40_signage_reach() {
    let mut d = ok_def();
    d.signs_outer = vec![SignSet { cutscene: cut("s", 0.0, 0.0, 2), distance: 500.0 }, SignSet { cutscene: cut("s", 0.0, 0.0, 2), distance: -30.0 }];
    assert_eq!(sign_extent(&d), (500.0, -30.0));
    assert_eq!(run(&d, &Fake { reach: 499.0, ..Default::default() }, FWD).1, [Reject::NotEnoughSpaceForSignage]);
    assert_eq!(run(&d, &Fake { reach: 500.0, ..Default::default() }, FWD).0.len(), 1);
}

#[test]
fn s4_r41_mirror_event() {
    let mut d = ok_def();
    d.mirror_active = true;
    // Both directions have a lane: the mirrored placement passes in mode 7.
    assert_eq!(run(&d, &Fake::default(), FWD).0.len(), 1);
    // The opposite side has no lane: "Mirror event is not allowed".
    let road = Fake { back_lanes: 0, ..Default::default() };
    assert_eq!(run(&d, &road, FWD).1, [Reject::MirrorNotAllowed]);
}

#[test]
fn s4_mode_0_tries_other_direction_only_if_first_gives_nothing() {
    let mut d = ok_def();
    d.forward_allowed = false;
    let mut rng = Seq::new(&[0x8000_0000, 0x8000_0000, 0, 0]);
    let mut out = Vec::new();
    let mut why = vec![];
    // First bit says forward, which is not allowed; backward is tried and works.
    filter(&d, &Fake::default(), Mode::Random, &mut rng, &mut out, &mut |r| why.push(r));
    assert_eq!(why, [Reject::DirectionNotAllowed]);
    assert!(!out[0].forward);
}

#[test]
fn s4_mode_6_verifies_the_given_placement() {
    let d = crash_in();
    let road = Fake::default();
    let p = Placement { offset: 12.0, lane: 1, forward: true };
    assert_eq!(run(&d, &road, Mode::Verify(p)).0, [p]);
    let bad = Placement { lane: 2, ..p };
    assert!(run(&d, &road, Mode::Verify(bad)).0.is_empty());
}

// ---- section 5 ----

fn gin() -> GenInput {
    GenInput { lane_length: 100.0, lane_count: 2, opposite_lanes: 1, shoulder_space: 2.5 }
}

#[test]
fn s5_r43_to_r49_pieces_and_order() {
    let mut d = crash_in();
    d.start_cutscene = Some(cut("s", 0.0, 0.0, 5));
    d.end_cutscene = Some(cut("e", 0.0, 0.0, 5));
    d.layer_cutscenes = vec![cut("crash_in", 15.0, 15.0, 4)];
    d.layer_step = 30.0;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(7), true);
    assert_eq!(g.pieces.iter().map(|p| (p.kind, p.order)).collect::<Vec<_>>(), [(PieceKind::Start, 0), (PieceKind::Layer, 1), (PieceKind::End, 2)]);
    // R45: start and end share a token count, so they share the index.
    assert_eq!(g.pieces[0].token, g.pieces[2].token);
    // Layer origin: start piece at the event start; layer piece at base + left_width.
    assert!(g.pieces[0].at > 0.0);
    // Regenerates identically from the same seed (R6).
    assert_eq!(generate(&d, p, &gin(), &mut Mt19937::new(7), true), g);
}

#[test]
fn s5_r47_layer_piece_positions_example_2() {
    let d = crash_in();
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(1), true);
    // One piece of 30 m: origin at 50.0 + offset.
    assert_eq!(g.pieces.len(), 1);
    assert_close(g.pieces[0].at, 50.0, 1e-3, "piece origin");
}

#[test]
fn s5_r47_sequence_modes() {
    let mut d = ok_def();
    let mut c = cut("l", 5.0, 5.0, 4);
    c.sequence_mode = SequenceMode::Fixed;
    d.layer_cutscenes = vec![c.clone()];
    d.layer_step = 10.0;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), false);
    assert_eq!(g.pieces.len(), 10);
    assert!(g.pieces.iter().all(|x| x.token == g.pieces[0].token), "fixed: one token for all pieces");
    c.sequence_mode = SequenceMode::Pseudo;
    d.layer_cutscenes = vec![c];
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), false);
    // Pseudo: each run of `count` pieces takes every token once.
    let mut first: Vec<usize> = g.pieces[..4].iter().map(|x| x.token).collect();
    first.sort();
    assert_eq!(first, [0, 1, 2, 3]);
}

#[test]
fn s5_r48_lane_height_shift_range() {
    let mut d = ok_def();
    let mut c = cut("l", 5.0, 5.0, 4);
    c.lane_height = 2.5;
    c.align_buildings = true;
    d.layer_cutscenes = vec![c];
    d.layer_step = 10.0;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), false);
    // w = 1.5, shoulder 2.5: shift in [-0.75, 3.25).
    assert!(g.pieces.iter().all(|x| x.shift >= -0.75 && x.shift < 3.25 && x.align_buildings));
    assert!(g.pieces.iter().any(|x| x.shift != 0.0));
}

#[test]
fn s5_r50_signs_before_and_after() {
    let mut d = ok_def();
    let sc = |n| SignSet { cutscene: cut("s", 0.0, 0.0, 3), distance: n };
    d.signs_outer = vec![sc(150.0), sc(300.0), sc(500.0), sc(-30.0)];
    d.signs_inner = vec![sc(50.0)];
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), true);
    // half = 0 here: event start 0, end 100.
    let at: Vec<f32> = g.signs.iter().map(|s| s.at).collect();
    assert_eq!(at, [-150.0, -300.0, -500.0, 130.0, -50.0]);
    assert!(g.signs[..4].iter().all(|s| s.outer) && !g.signs[4].outer);
    assert!(g.signs.iter().all(|s| s.token < 3));
}

#[test]
fn s5_r51_map_sign_removal_ranges() {
    let mut d = ok_def();
    d.remove_map_sign = true;
    let sc = |n| SignSet { cutscene: cut("s", 0.0, 0.0, 3), distance: n };
    d.signs_outer = vec![sc(150.0), sc(-30.0)];
    d.signs_inner = vec![sc(40.0)];
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), true);
    assert_eq!(g.removals, [SignRemoval { from: -150.0, to: 130.0, outer: true }, SignRemoval { from: -40.0, to: 100.0, outer: false }]);
    // Only the with-traffic variant removes map signs.
    assert!(generate(&d, p, &gin(), &mut Mt19937::new(3), false).removals.is_empty());
}

#[test]
fn s5_r44_traffic_objects() {
    let mut d = ok_def();
    d.traffic_block = true;
    d.slow_down_passing = true;
    d.start_cutscene = Some(cut("s", 0.0, 5.0, 2));
    d.end_cutscene = Some(cut("e", 3.0, 0.0, 2));
    d.max_length = 60.1;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), true);
    // half = (100 + 5 + 3 - 60.1) / 2 = 23.95; B = 108 - 47.9 = 60.1; start = 23.95, at = 18.95.
    let TrafficObject::LaneBlock { lane, at, len, side } = g.traffic[0] else { panic!() };
    assert_eq!((lane, side), (1, 1));
    assert_close(at, 18.95, 1e-3, "block at");
    assert_close(len, 60.1, 1e-3, "block len");
    // With traffic_block the slow-down rule lies on the passing lane: lane 2 for an event on lane 1.
    assert!(matches!(g.traffic[1], TrafficObject::Rule { code: 24, lane: 2, .. }));
    // Not in the without-traffic variant.
    assert!(generate(&d, p, &gin(), &mut Mt19937::new(3), false).traffic.is_empty());
    // Lane 2: side -1; rule on the neighbor toward the center (lane 1).
    let g = generate(&d, Placement { lane: 2, ..p }, &gin(), &mut Mt19937::new(3), true);
    assert!(matches!(g.traffic[0], TrafficObject::LaneBlock { lane: 2, side: -1, .. }));
    assert!(matches!(g.traffic[1], TrafficObject::Rule { code: 24, lane: 1, .. }));
}

#[test]
fn s5_r44_slow_down_without_block_and_centerline_rules() {
    let mut d = ok_def();
    d.slow_down_passing = true;
    d.centerline_displacement = true;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), true);
    assert!(matches!(g.traffic[0], TrafficObject::Rule { code: 24, lane: 1, .. }));
    assert!(matches!(g.traffic[1], TrafficObject::Rule { code: 26, lane: 1, .. }));
    // Rule 26 on lane 1: rule 29 on the first opposing lane at start - S_r + B.
    assert!(matches!(g.traffic[2], TrafficObject::Rule { code: 29, opposing: true, .. }));
    let g = generate(&d, Placement { lane: 2, ..p }, &gin(), &mut Mt19937::new(3), true);
    assert!(matches!(g.traffic[1], TrafficObject::Rule { code: 26, lane: 2, .. }));
    assert!(matches!(g.traffic[2], TrafficObject::Rule { code: 28, lane: 1, opposing: false, .. }));
}

#[test]
fn s5_r44_negative_length_is_unlimited() {
    let mut d = ok_def();
    d.slow_down_passing = true;
    // B < 0 (half longer than the lane): stored as unlimited.
    let g = Geometry { length: 10.0, half: 20.0, s_l: 0.0, s_r: 0.0, e_l: 0.0, e_r: 0.0 };
    let mut out = Vec::new();
    super::generate::traffic_objects(&d, Placement { offset: 0.0, lane: 1, forward: true }, 1, &g, 0.0, &mut out);
    let TrafficObject::Rule { len, .. } = out[0] else { panic!() };
    assert_eq!(len, None);
}

#[test]
fn s5_r44_semaphore_replaces_the_three_objects() {
    let mut d = ok_def();
    d.semaphore_profile_1x1 = Some("prof".into());
    d.traffic_block = true;
    d.slow_down_passing = true;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), true);
    // half = 0, B = 100.
    assert_eq!(g.traffic.len(), 3);
    assert!(matches!(&g.traffic[0], TrafficObject::Semaphore { parameter, at, len, opposing: false, .. } if *parameter == 20.0 && *at == -15.0 && *len == 120.0));
    assert!(matches!(&g.traffic[1], TrafficObject::Semaphore { at, len, opposing: true, .. } if *at == 75.0 && *len == 140.0));
    assert!(matches!(g.traffic[2], TrafficObject::Rule { code: 2, .. }));
}

#[test]
fn s5_r52_piece_seeds_and_mirror_half_first() {
    let mut d = ok_def();
    d.layer_cutscenes = vec![cut("l", 5.0, 5.0, 2)];
    d.mirror_cutscenes = vec![cut("m", 5.0, 5.0, 2)];
    d.layer_step = 10.0;
    d.mirror_active = true;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(5), false);
    // Mirror half (10 layer pieces, assumption roadevt-mirror) then the event itself (10 pieces).
    assert_eq!(g.pieces.len(), 20);
    let mut seeds: Vec<u32> = g.pieces.iter().map(|x| x.seed).collect();
    seeds.sort();
    seeds.dedup();
    assert_eq!(seeds.len(), 20, "every piece has its own seed");
}

#[test]
fn s1_4_mt19937_reference_values() {
    let mut m = Mt19937::new(5489);
    assert_eq!(m.next_u32(), 3_499_211_612);
    assert_eq!(m.next_u32(), 581_869_302);
    assert_eq!(seed_from(0xFFFF_FFFF), 0xFFFF_FFFE);
    assert_eq!(seed_from(0), 0);
}

// ---- expiry and persistence ----

fn rec(item: u64, remaining: f32) -> Record {
    Record { item, nodes: [[0; 3]; 2], placement: Placement { offset: 0.0, lane: 1, forward: true }, def: 0, remaining, set: 0, seed: 9, serial: 0, flags: 0 }
}

#[test]
fn s5_r54_expiry() {
    let mut m = mgr(vec![ok_def()], &[]);
    m.records = vec![rec(1, 100.0), rec(2, 10.0), rec(3, 0.0), rec(4, 10.0)];
    let live = |i: u64| i == 4;
    m.tick(10.0, &live);
    // 1: 100 > 10 -> 90. 2: 10 is not > 10 -> 0 and deleted. 3: 0 and not live -> deleted.
    // 4: reaches 0 but its item is generated: stays at 0.
    let left: Vec<(u64, f32)> = m.records.iter().map(|r| (r.item, r.remaining)).collect();
    assert_eq!(left, [(1, 90.0), (4, 0.0)]);
    // The item left: the next tick removes it.
    m.tick(1.0, &|_| false);
    assert_eq!(m.records.len(), 1);
}

#[test]
fn s5_r54_zero_duration_lives_while_item_is_live() {
    let road = Fake::default();
    let mut m = mgr(vec![ok_def()], &GOOD);
    m.roll(&item(1, &road, 0), 0, &ctx());
    assert_eq!(m.records[0].remaining, 0.0);
    m.tick(1.0, &|_| true);
    assert_eq!(m.records.len(), 1);
    m.tick(1.0, &|_| false);
    assert!(m.records.is_empty());
}

#[test]
fn s5_r53_save_and_load_drops_stale() {
    let mut m = mgr(vec![ok_def()], &[]);
    m.records = vec![rec(1, 5.0), rec(2, 6.0)];
    let saves = m.save();
    let mut n = mgr(vec![ok_def()], &[]);
    let dropped = n.load(&saves, &|i| (i == 1).then_some([[0; 3]; 2]));
    assert_eq!((dropped, n.records.len()), (1, 1));
    assert_eq!((n.records[0].seed, n.records[0].remaining), (9, 5.0));
    // An unknown definition name is stale too.
    let mut stale = saves.clone();
    stale[0].def = "gone".into();
    let mut o = mgr(vec![ok_def()], &[]);
    assert_eq!(o.load(&stale, &|_| Some([[0; 3]; 2])), 1);
}

#[test]
fn s5_r55_remove_deletes_record() {
    let mut m = mgr(vec![ok_def()], &[]);
    m.records = vec![rec(1, 5.0), rec(2, 6.0)];
    assert_eq!(m.remove(0).item, 1);
    assert_eq!(m.records.len(), 1);
}


#[test]
fn s4_r24_shoulder_blocked_oracle_rows() {
    let rs = rows(include_str!("../../tests/data/road_events/ocv-rev2-sh-blocked.tsv"));
    assert_eq!(rs.len(), 576);
    for r in &rs {
        let got = shoulder_blocked_from_bits(u(r, "f1"), u(r, "f2"), [u(r, "c260"), u(r, "c288")], u(r, "one"), u(r, "dir") == 1);
        assert_eq!(got as u32, u(r, "ret"), "{r:?}");
    }
}

#[test]
fn s1_2_inheritance_queue_first_non_default_parent_wins() {
    let gp = sii("t", "j_re.gp", &[("set_idx", "1"), ("min_duration", "60")]);
    let p1 = sii("t", "j_re.p1", &[("parents", "j_re.gp"), ("excluded_lane_types", "rail"), ("excluded_lane_types", "tram"), ("weight", "4")]);
    let p2 = sii("t", "j_re.p2", &[("weight", "9"), ("min_length", "12"), ("set_idx", "0")]);
    let me = sii("t", "j_re.me", &[("parents", "j_re.p1"), ("parents", "j_re.p2"), ("excluded_lane_types", "freeway"), ("weight", "1.0")]);
    let all = [gp, p1, p2, me.clone()];
    let units = |n: &str| all.iter().find(|u| u.name == n);
    let d = RoadEventDef::from_unit(&me, &units, &|_| None);
    // Arrays are replaced whole: no extension by the parent.
    assert_eq!(d.excluded_lane_types, ["freeway"]);
    // A child value equal to the default counts as unset; p1 comes first in the queue.
    assert_eq!(d.weight, 4.0);
    assert_eq!(d.min_length, 12.0);
    // The grandparent is queued after both parents: set_idx comes from it.
    assert_eq!((d.set_idx, d.min_duration), (1, 60.0));
}

#[test]
fn s1_2_inheritance_queue_stops_at_17_entries() {
    // A chain of 19 units: unit n has parent n+1; only 17 queue entries are read.
    let mut us = Vec::new();
    for i in 0..19 {
        let mut kv = vec![];
        let nm;
        if i < 18 {
            nm = format!("j_re.u{}", i + 1);
            kv.push(("parents", nm.as_str()));
        }
        let w = if i == 18 { "7" } else { "1.0" };
        kv.push(("weight", w));
        us.push(sii("t", &format!("j_re.u{i}"), &kv));
    }
    let units = |n: &str| us.iter().find(|u| u.name == n);
    let d = RoadEventDef::from_unit(&us[0], &units, &|_| None);
    // u18 would be the 18th queue entry: its weight 7 is never read.
    assert_eq!(d.weight, 1.0);
    let mut us2 = us.clone();
    us2[17].attributes.retain(|(k, _)| k != "weight");
    us2[17].attributes.push(("weight".into(), "5".into()));
    let units2 = |n: &str| us2.iter().find(|u| u.name == n);
    assert_eq!(RoadEventDef::from_unit(&us2[0], &units2, &|_| None).weight, 5.0);
}

#[test]
fn s5_r43_mirror_half_is_the_whole_routine() {
    let mut d = ok_def();
    d.mirror_active = true;
    d.layer_cutscenes = vec![cut("l", 5.0, 5.0, 2)];
    d.layer_step = 10.0;
    d.start_cutscene = Some(cut("s", 0.0, 0.0, 2));
    d.end_cutscene = Some(cut("e", 0.0, 0.0, 2));
    d.traffic_block = true;
    d.signs_outer = vec![SignSet { cutscene: cut("g", 0.0, 0.0, 2), distance: 50.0 }];
    d.remove_map_sign = true;
    // mirror_cutscenes is empty: the half still runs, with no layer pieces.
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(5), true);
    let count = |k| g.pieces.iter().filter(|x| x.kind == k).count();
    assert_eq!((count(PieceKind::Start), count(PieceKind::End), count(PieceKind::Layer)), (2, 2, 10));
    assert_eq!((g.signs.len(), g.removals.len() / 2), (2, 2));
    assert_eq!(g.traffic.iter().filter(|t| matches!(t, TrafficObject::LaneBlock { .. })).count(), 2);
    // With mirror_cutscenes the half uses that list.
    d.mirror_cutscenes = vec![cut("m", 10.0, 10.0, 2)];
    let g = generate(&d, p, &gin(), &mut Mt19937::new(5), true);
    assert_eq!(g.pieces.iter().filter(|x| x.kind == PieceKind::Layer).count(), 5 + 10);
    // The half comes first: its draws precede the event's.
    assert_eq!(g.pieces[0].kind, PieceKind::Start);
}

#[test]
fn s5_r52_draw_order_and_order_indices() {
    let mut d = crash_in();
    d.start_cutscene = Some(cut("s", 0.0, 0.0, 3));
    d.end_cutscene = Some(cut("e", 0.0, 0.0, 5));
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    // start token, start seed, layer extra token, layer token, layer seed, end seed, end token.
    let v = [0x1000_0000u32, 0x2000_0000, 0x3000_0000, 0x4000_0000, 0x5000_0000, 0x6000_0000, 0x7000_0000];
    let g = generate(&d, p, &gin(), &mut Seq::new(&v), true);
    assert_eq!(g.pieces.len(), 3);
    assert_eq!((g.pieces[0].token, g.pieces[0].seed), (index_from(v[0], 3), seed_from(v[1])));
    assert_eq!((g.pieces[1].token, g.pieces[1].seed), (index_from(v[3], 4), seed_from(v[4])));
    assert_eq!((g.pieces[2].seed, g.pieces[2].token), (seed_from(v[5]), index_from(v[6], 5)));
    assert_eq!(g.pieces.iter().map(|p| p.order).collect::<Vec<_>>(), [0, 1, 2]);
}

#[test]
fn s5_r52_layer_order_restarts_per_cutscene_and_end_uses_largest() {
    let mut d = ok_def();
    d.layer_cutscenes = vec![cut("a", 5.0, 5.0, 2), cut("b", 10.0, 10.0, 2)];
    d.layer_step = 20.0;
    d.end_cutscene = Some(cut("e", 0.0, 0.0, 2));
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(2), false);
    let orders: Vec<u32> = g.pieces.iter().filter(|x| x.kind == PieceKind::Layer).map(|x| x.order).collect();
    assert_eq!(orders, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 1, 2, 3, 4, 5]);
    assert_eq!(g.pieces.last().unwrap().order, 11);
}

#[test]
fn s5_r52_pseudo_and_fixed_draw_one_extra_token_per_layer() {
    // Fixed with 2 pieces: extra draw, then seeds only (no per-piece token draw).
    let mut d = ok_def();
    let mut c = cut("l", 25.0, 25.0, 4);
    c.sequence_mode = SequenceMode::Fixed;
    d.layer_cutscenes = vec![c];
    d.layer_step = 50.0;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let v = [0x8000_0000u32, 0x1000_0000, 0x2000_0000];
    let g = generate(&d, p, &gin(), &mut Seq::new(&v), false);
    assert_eq!(g.pieces.len(), 2);
    assert!(g.pieces.iter().all(|x| x.token == index_from(v[0], 4)));
    assert_eq!((g.pieces[0].seed, g.pieces[1].seed), (seed_from(v[1]), seed_from(v[2])));
}

#[test]
fn s5_r44_codes_28_and_29_carry_length_b() {
    let mut d = ok_def();
    d.centerline_displacement = true;
    let p = Placement { offset: 0.0, lane: 1, forward: true };
    let g = generate(&d, p, &gin(), &mut Mt19937::new(3), true);
    assert!(matches!(g.traffic[1], TrafficObject::Rule { code: 29, len: Some(l), .. } if l == 100.0));
    let g = generate(&d, Placement { lane: 2, ..p }, &gin(), &mut Mt19937::new(3), true);
    assert!(matches!(g.traffic[1], TrafficObject::Rule { code: 28, len: Some(l), .. } if l == 100.0));
    // Negative B: unlimited; no opposing lane: no rule 29.
    let geo = Geometry { length: 10.0, half: 20.0, s_l: 0.0, s_r: 0.0, e_l: 0.0, e_r: 0.0 };
    let mut out = Vec::new();
    traffic_objects(&d, p, 1, &geo, 0.0, &mut out);
    assert!(matches!(out[1], TrafficObject::Rule { code: 29, len: None, .. }));
    out.clear();
    traffic_objects(&d, p, 0, &geo, 0.0, &mut out);
    assert_eq!(out.len(), 1);
}

#[test]
fn s4_r33_verify_lane_must_be_in_allowed_list_with_no_log() {
    let mut d = ok_def();
    d.outer_lane_allowed = false;
    d.inner_lane_allowed = true;
    let road = Fake { fwd_lanes: 3, ..Default::default() };
    let p = Placement { offset: 0.0, lane: 2, forward: true };
    let (o, why) = run(&d, &road, Mode::Verify(p));
    assert!(o.is_empty() && why.is_empty());
    assert_eq!(run(&d, &road, Mode::Verify(Placement { lane: 1, ..p })).0.len(), 1);
}

#[test]
fn s1_2_obsolete_parent_key_is_the_last_parent() {
    let a = sii("t", "j_re.a", &[("weight", "3")]);
    let b = sii("t", "j_re.b", &[("weight", "8"), ("min_length", "5")]);
    // `parent` is queued after every `parents[]` entry, so `a` wins the weight.
    let me = sii("t", "j_re.me", &[("parent", "j_re.b"), ("parents", "j_re.a")]);
    let all = [a, b, me.clone()];
    let units = |n: &str| all.iter().find(|u| u.name == n);
    let d = RoadEventDef::from_unit(&me, &units, &|_| None);
    assert_eq!((d.weight, d.min_length), (3.0, 5.0));
}
