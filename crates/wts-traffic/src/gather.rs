//! The rule gather of one lane spot (spec `traffic-complete.md` 3.3 to 3.6.1, [code]): the lane's rules, the Traffic Area
//! records of the areas found near the spot, the overlap pass per vehicle type and the merge. Wires [`crate::lane_rules`].
//! Rules are bits of a `u32` mask (rule index = bit), `type_masks[t]` the rules of vehicle type `t`.

use crate::lane_rules::{AreaRec, LaneRule, add_area, area_record, merge_type};

/// Octagon half-width of the area query (traffic-complete 3.4): 250 m plus the 0.125 m query margin and the 0.125 m item
/// padding.
pub const AREA_QUERY: f32 = 250.25;

/// Per rule: the rule-string flags that matter here (3.2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RuleFlags {
    pub exclusive: bool,
    pub ranged: bool,
}

/// One Traffic Area found by the query, in query order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaHit {
    /// The density rules the area's rule token carries.
    pub rules: u32,
    /// The spot is inside the area's polygon (3.4).
    pub inside: bool,
    /// The area's ground box: min x, min z, max x, max z.
    pub bbox: [f32; 4],
}

/// A box lies within the octagon of half-width `reach` around `p` (same reach on both axes and both diagonals).
/// traffic-complete 3.4.
pub fn octagon_meets(p: [f64; 2], b: [f64; 4], reach: f32) -> bool {
    let dx = (b[0] - p[0]).max(p[0] - b[2]).max(0.0);
    let dz = (b[1] - p[1]).max(p[1] - b[3]).max(0.0);
    let r = f64::from(reach);
    dx <= r && dz <= r && dx + dz <= r * std::f64::consts::SQRT_2
}

/// The rules a lane spot keeps: for each vehicle type the lane rules of the type (3.3, at most 40 per lane), the kept area
/// records after the overlap pass (3.4, 3.5), merged (3.6). Exclusive data (lane flag, item set) is not available to the sim,
/// so 3.6.1 runs with an inclusive lane and an empty item set. Every loaded rule has a triple with n > 0 (`Rule::active`).
pub fn gather(lane: u32, type_masks: &[u32], flags: &[RuleFlags], hits: &[AreaHit]) -> u32 {
    let mut out = 0u32;
    // 3.3: at most 40 lane rules per lane; the 32-bit mask cannot hold more, so the cap needs no code here.
    for &tm in type_masks {
        let lane_rules: Vec<LaneRule> = (0..32u32).filter(|r| (lane & tm) >> r & 1 == 1).map(|r| LaneRule { rule: r, exclusive: flags.get(r as usize).is_some_and(|f| f.exclusive), has_n: true }).collect();
        let mut kept: Vec<AreaRec> = Vec::new();
        for h in hits {
            for r in 0..32u32 {
                if (h.rules & tm) >> r & 1 == 0 {
                    continue;
                }
                let f = flags.get(r as usize).copied().unwrap_or_default();
                if let Some(rec) = area_record(r, h.inside, f.ranged, false, f.exclusive, h.bbox) {
                    add_area(&mut kept, rec);
                }
            }
        }
        for r in merge_type(&lane_rules, &kept, |_| true, false, false) {
            out |= 1 << r;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOX: [f32; 4] = [0.0, 0.0, 10.0, 10.0];

    #[test]
    fn an_inside_area_rule_replaces_the_lane_rules_of_its_type_only() {
        // 3.6 step 2: types 0 = rules 0,1 ; type 1 = rule 2. Area carries rule 1 (type 0), inside.
        let tm = [0b011, 0b100];
        let hit = AreaHit { rules: 0b010, inside: true, bbox: BOX };
        assert_eq!(gather(0b101, &tm, &[RuleFlags::default(); 3], &[hit]), 0b110);
    }

    #[test]
    fn a_ranged_only_area_rule_adds_and_keeps_the_lane_rules() {
        // 3.6 step 2: a ranged-only (not inside) rule does not clear the lane rules; 3.4: a record needs `ranged: true`.
        let tm = [0b011];
        let hit = AreaHit { rules: 0b010, inside: false, bbox: BOX };
        let ranged = [RuleFlags::default(), RuleFlags { exclusive: false, ranged: true }];
        assert_eq!(gather(0b001, &tm, &ranged, &[hit]), 0b011);
        // without `ranged: true` the outside area makes no record
        assert_eq!(gather(0b001, &tm, &[RuleFlags::default(); 2], &[hit]), 0b001);
    }

    #[test]
    fn a_nested_inside_area_beats_the_larger_one_of_the_same_type() {
        // 3.5 rule 4: N within E's box removes E: the smaller area's rule 1 stands, the larger one's rule 0 is gone.
        let tm = [0b11];
        let big = AreaHit { rules: 0b01, inside: true, bbox: [0.0, 0.0, 100.0, 100.0] };
        let small = AreaHit { rules: 0b10, inside: true, bbox: [10.0, 10.0, 20.0, 20.0] };
        assert_eq!(gather(0, &tm, &[RuleFlags::default(); 2], &[big, small]), 0b10);
    }

    #[test]
    fn one_type_keeps_at_most_ten_sources() {
        // traffic-complete 3.3 (lane rules through the gather); traffic-complete 3 (rules per point)
        // 3.6 step 4: at most 10 per type ("Too many spawn sources for vehicle type"), in list order.
        assert_eq!(gather(u32::MAX, &[u32::MAX], &[RuleFlags::default(); 32], &[]), 0x3FF);
    }

    #[test]
    fn the_area_query_is_an_octagon() {
        // 3.4: reach 250.25 on the axes; the diagonal corner of a box at (200, 200) is out (400 > 250.25 x 1.41421).
        assert!(octagon_meets([0.0, 0.0], [250.0, -1.0, 300.0, 1.0], AREA_QUERY));
        assert!(!octagon_meets([0.0, 0.0], [251.0, -1.0, 300.0, 1.0], AREA_QUERY));
        assert!(!octagon_meets([0.0, 0.0], [200.0, 200.0, 210.0, 210.0], AREA_QUERY));
        assert!(octagon_meets([0.0, 0.0], [-5.0, -5.0, 5.0, 5.0], AREA_QUERY));
    }
}
