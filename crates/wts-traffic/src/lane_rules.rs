//! Rules per point (spec `traffic-complete.md` sections 2.3, 3.3 to 3.6.1, [code]): which lanes a new point keeps, the area
//! records of one lane, the overlap pass between areas and the merge of lane and area rules for one vehicle type.
//! Pure functions; the callers supply the world queries (octagon query, polygon test, access sets). traffic-complete 3.

/// Most lane spawn densities per lane (log "Too many lane spawn densities"). traffic-complete 3.3.
pub const MAX_LANE_RULES: usize = 40;
/// Most area records per lane ("Too many area spawn densities"). traffic-complete 3.4.
pub const MAX_AREA_RECS: usize = 40;
/// Most rules per vehicle type ("Too many spawn sources for vehicle type"). traffic-complete 3.6 step 4.
pub const MAX_PER_TYPE: usize = 10;

/// A successor lane of a lane that has 15 m or less left (2.3 step 3).
#[derive(Clone, Copy, Debug)]
pub struct Successor {
    pub length: f32,
    pub spawnable: bool,
    /// Flagged stop or terminal [meaning inferred in the spec].
    pub stop: bool,
}

/// What a lane contributes at a new point. traffic-complete 2.3 steps 2 and 3. `rest` is the length past the point;
/// `same_item_successors` the successors on the same item. Returns the kept lane (`Own`), the successor indices used instead,
/// or nothing. The successor flagged stop ends the scan and is not itself used [reading of "the scan stops at the first
/// successor flagged stop/terminal"].
#[derive(Clone, Debug, PartialEq)]
pub enum LaneUse {
    Own,
    Successors(Vec<usize>),
    None,
}

pub fn lane_use(rest: f32, successors: &[Successor]) -> LaneUse {
    if rest > 15.0 {
        return LaneUse::Own;
    }
    if let [one] = successors {
        return if rest + one.length > 15.0 { LaneUse::Own } else { LaneUse::None };
    }
    let mut used = Vec::new();
    for (i, s) in successors.iter().enumerate() {
        if s.stop {
            break;
        }
        if s.spawnable && s.length >= 30.0 {
            used.push(i);
        }
    }
    if used.is_empty() { LaneUse::None } else { LaneUse::Successors(used) }
}

/// Lanes sorted by lane number ascending; an empty result means no point ("this traffic item is too short").
/// traffic-complete 2.3 steps 4 and 5.
pub fn sort_lanes(mut lanes: Vec<u32>) -> Option<Vec<u32>> {
    lanes.sort_unstable();
    if lanes.is_empty() { None } else { Some(lanes) }
}

/// Height window of an area's polygon test: when the area's height value is > 0 the spot must lie between the first node's
/// height and that height plus the value. traffic-complete 3.4.
pub fn in_height_window(spot_y: f32, first_node_y: f32, value: f32) -> bool {
    value <= 0.0 || (spot_y >= first_node_y && spot_y <= first_node_y + value)
}

/// One area record of a lane for one rule. traffic-complete 3.4: inside, the rule's `context` flag and the ground box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaRec {
    pub rule: u32,
    pub inside: bool,
    pub context: bool,
    /// min x, min z, max x, max z.
    pub bbox: [f32; 4],
    pub exclusive: bool,
}

/// An area record is made when the spot is inside, or the rule is `ranged: true`. traffic-complete 3.4.
pub fn area_record(rule: u32, inside: bool, ranged: bool, context: bool, exclusive: bool, bbox: [f32; 4]) -> Option<AreaRec> {
    (inside || ranged).then_some(AreaRec { rule, inside, context, bbox, exclusive })
}

fn within(n: &[f32; 4], e: &[f32; 4]) -> bool {
    n[0] >= e[0] && n[1] >= e[1] && n[2] <= e[2] && n[3] <= e[3]
}

/// Overlap pass: the new record `n` against every kept record. Returns true when `n` was added. traffic-complete 3.5 (rules 1
/// to 4, in order, per kept record). "Same class" is not a separate test (RQ-T1): rule 4 runs for every inside N that rules
/// 1 and 3 left alone.
pub fn add_area(kept: &mut Vec<AreaRec>, n: AreaRec) -> bool {
    let mut i = 0;
    while i < kept.len() {
        let e = kept[i];
        // 1
        if e.inside && e.context && !(n.inside && n.context) {
            return false;
        }
        // 2: a ranged-only N skips rules 3 and 4 for this E; the next E can still drop it by rule 1.
        if !n.inside {
            i += 1;
            continue;
        }
        // 3
        if n.context && !(e.inside && e.context) {
            kept.remove(i);
            continue;
        }
        // 4: every pair that reaches it (no separate "same class" test, RQ-T1; the `context` flag alone is never compared).
        if within(&n.bbox, &e.bbox) {
            kept.remove(i);
            continue;
        }
        let (nb, eb) = (n.bbox, e.bbox);
        let larger = nb[2] > eb[2] || (nb[2] == eb[2] && (nb[3] > eb[3] || (nb[3] == eb[3] && e.inside)));
        if nb[0] <= eb[0] && nb[1] <= eb[1] && larger {
            return false;
        }
        i += 1;
    }
    if kept.len() >= MAX_AREA_RECS {
        return false;
    }
    kept.push(n);
    true
}

/// The exclusive check of one rule on one lane. traffic-complete 3.6.1: an exclusive lane keeps any rule; elsewhere an
/// `exclusive: true` rule is dropped, and a non-exclusive rule is dropped when its type is in the item exclusive set.
pub fn exclusive_keeps(rule_exclusive: bool, lane_exclusive: bool, type_in_item_set: bool) -> bool {
    lane_exclusive || (!rule_exclusive && !type_in_item_set)
}

/// A lane rule of one type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneRule {
    pub rule: u32,
    pub exclusive: bool,
    /// The table has a triple with n > 0 at some hour.
    pub has_n: bool,
}

/// Merge of lane and area rules for one vehicle type. traffic-complete 3.6 steps 1 to 4 and the final n > 0 filter.
/// `lane_exclusive` and `type_in_item_set` feed 3.6.1. Returns the rule ids kept, in order.
pub fn merge_type(lane: &[LaneRule], areas: &[AreaRec], has_n: impl Fn(u32) -> bool, lane_exclusive: bool, type_in_item_set: bool) -> Vec<u32> {
    let mut out: Vec<LaneRule> = Vec::new();
    let mut lane_count = 0usize;
    for r in lane {
        if exclusive_keeps(r.exclusive, lane_exclusive, type_in_item_set) && out.len() < MAX_PER_TYPE {
            out.push(*r);
            lane_count += 1;
        }
    }
    let mut cleared = false;
    let mut have_exclusive = out.iter().any(|r| r.exclusive);
    for a in areas {
        // 1: already in the list, or non-exclusive while an exclusive rule of the type is in.
        if out.iter().skip(if cleared { 0 } else { lane_count }).any(|r| r.rule == a.rule) || (!a.exclusive && have_exclusive) {
            continue;
        }
        // 2: an inside area rule removes every lane rule of the type, once.
        if a.inside && !cleared {
            out.drain(..lane_count);
            lane_count = 0;
            cleared = true;
            have_exclusive = out.iter().any(|r| r.exclusive);
        }
        // 3: the exclusive check for inside area rules (not ranged-only ones).
        if a.inside && !exclusive_keeps(a.exclusive, lane_exclusive, type_in_item_set) {
            continue;
        }
        // 4.
        if out.len() >= MAX_PER_TYPE {
            continue;
        }
        out.push(LaneRule { rule: a.rule, exclusive: a.exclusive, has_n: has_n(a.rule) });
        have_exclusive |= a.exclusive;
    }
    out.into_iter().filter(|r| r.has_n).map(|r| r.rule).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(rule: u32, inside: bool, context: bool, b: [f32; 4]) -> AreaRec {
        AreaRec { rule, inside, context, bbox: b, exclusive: false }
    }

    #[test]
    fn lanes_at_a_point_2_3() {
        // traffic-complete 2.3
        assert_eq!(lane_use(15.1, &[]), LaneUse::Own);
        assert_eq!(lane_use(10.0, &[Successor { length: 6.0, spawnable: true, stop: false }]), LaneUse::Own);
        assert_eq!(lane_use(10.0, &[Successor { length: 5.0, spawnable: true, stop: false }]), LaneUse::None);
        let s = |length, spawnable, stop| Successor { length, spawnable, stop };
        assert_eq!(lane_use(5.0, &[s(40.0, true, false), s(29.0, true, false), s(30.0, true, false)]), LaneUse::Successors(vec![0, 2]));
        assert_eq!(lane_use(5.0, &[s(40.0, true, true), s(50.0, true, false)]), LaneUse::None);
        assert_eq!(sort_lanes(vec![3, 1, 2]), Some(vec![1, 2, 3]));
        assert_eq!(sort_lanes(vec![]), None);
    }

    #[test]
    fn area_records_3_4() {
        // traffic-complete 3.4
        assert!(area_record(1, false, false, false, false, [0.0; 4]).is_none());
        assert!(area_record(1, false, true, false, false, [0.0; 4]).is_some());
        assert!(in_height_window(5.0, 0.0, 0.0) && in_height_window(5.0, 0.0, 6.0) && !in_height_window(7.0, 0.0, 6.0));
        assert_eq!(MAX_AREA_RECS, 40);
        assert_eq!(MAX_LANE_RULES, 40);
    }

    #[test]
    fn overlaps_3_5() {
        // traffic-complete 3.5: the nested (smaller) area wins.
        let big = rec(1, true, false, [0.0, 0.0, 100.0, 100.0]);
        let small = rec(2, true, false, [10.0, 10.0, 20.0, 20.0]);
        let mut k = vec![big];
        assert!(add_area(&mut k, small));
        assert_eq!(k.iter().map(|r| r.rule).collect::<Vec<_>>(), vec![2]);
        let mut k = vec![small];
        assert!(!add_area(&mut k, big), "N contains E: N dropped");
        // Rule 1: an inside context record beats a non-context newcomer.
        let ctx = rec(3, true, true, [0.0, 0.0, 1.0, 1.0]);
        let mut k = vec![ctx];
        assert!(!add_area(&mut k, rec(4, true, false, [50.0, 50.0, 60.0, 60.0])));
        // Rule 3: an inside context newcomer removes a non-context record.
        let mut k = vec![rec(5, true, false, [50.0, 50.0, 60.0, 60.0])];
        assert!(add_area(&mut k, ctx));
        assert_eq!(k, vec![ctx]);
        // Rule 2: a ranged-only newcomer is kept without comparing further.
        let mut k = vec![small];
        assert!(add_area(&mut k, rec(6, false, false, [0.0, 0.0, 100.0, 100.0])));
        assert_eq!(k.len(), 2);
        // RQ-T1: E ranged-only with context true against N inside with context false runs rule 4 (no context comparison):
        // N's box within E's removes E.
        let e = rec(7, false, true, [0.0, 0.0, 100.0, 100.0]);
        let mut k = vec![e];
        assert!(add_area(&mut k, small));
        assert_eq!(k.iter().map(|r| r.rule).collect::<Vec<_>>(), vec![2]);
        // Rule 2 goes on to the next E: a ranged-only N after a non-context E still meets an inside context E (rule 1).
        let mut k = vec![rec(5, true, false, [50.0, 50.0, 60.0, 60.0]), ctx];
        assert!(!add_area(&mut k, rec(6, false, false, [0.0, 0.0, 100.0, 100.0])));
    }

    #[test]
    fn exclusive_3_6_1() {
        // traffic-complete 3.6.1
        assert!(exclusive_keeps(true, true, true), "an exclusive lane keeps any rule");
        assert!(!exclusive_keeps(true, false, false), "exclusive rule off an exclusive lane");
        assert!(!exclusive_keeps(false, false, true), "type in the item exclusive set");
        assert!(exclusive_keeps(false, false, false));
    }

    #[test]
    fn merge_3_6() {
        // traffic-complete 3.6
        let lane = [LaneRule { rule: 1, exclusive: false, has_n: true }, LaneRule { rule: 2, exclusive: false, has_n: true }];
        let inside = AreaRec { rule: 9, inside: true, context: false, bbox: [0.0; 4], exclusive: false };
        let ranged = AreaRec { rule: 8, inside: false, context: false, bbox: [0.0; 4], exclusive: false };
        assert_eq!(merge_type(&lane, &[ranged], |_| true, false, false), vec![1, 2, 8], "ranged-only keeps the lane rules");
        assert_eq!(merge_type(&lane, &[inside], |_| true, false, false), vec![9], "inside clears the lane rules");
        assert_eq!(merge_type(&lane, &[inside, inside], |_| true, false, false), vec![9], "same rule unit once");
        assert_eq!(merge_type(&lane, &[inside], |_| false, false, false), Vec::<u32>::new(), "a rule with n = 0 at every hour goes");
        // Step 2 runs before step 3: an inside rule dropped by the exclusive check still clears the lane rules.
        let ex = AreaRec { exclusive: true, ..inside };
        assert_eq!(merge_type(&lane, &[ex], |_| true, false, false), Vec::<u32>::new());
        // Cap of 10 per type.
        let many: Vec<AreaRec> = (0..12).map(|i| AreaRec { rule: 100 + i, inside: false, ..inside }).collect();
        assert_eq!(merge_type(&[], &many, |_| true, false, false).len(), MAX_PER_TYPE);
    }
}
