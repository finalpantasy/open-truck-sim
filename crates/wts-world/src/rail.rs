//! Rail lanes: where trains can run.
//!
//! Stock trains are ordinary AI traffic on lanes whose type starts `traffic_lane.rail` (see
//! `docs/world-content.md`, "Trains"). In the shipped maps those lanes belong to `Road` items whose
//! look (`def/world/road_look*.sii`, `lanes_left[]` / `lanes_right[]`) names a rail lane type; prefabs
//! carry only tram curves. The lane layout is the navigation graph's (`wts_nav::build::road_lanes`).

use glam::DVec3;
use wts_formats::defs::WorldDefs;
use wts_formats::map::items::ItemData;
use wts_formats::map::kdop::node_position;

use crate::map::Loaded;

/// What a rail lane carries, from its type name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `traffic_lane.rail.train.cargo` and its low-density variants.
    Cargo,
    /// `traffic_lane.rail.train.passenger`.
    Passenger,
    /// `traffic_lane.rail.train_wire...` (electric lines).
    Wire,
    /// Trams, metro and anything else on rails: not a train.
    Other,
}

impl Kind {
    pub fn of(lane_type: &str) -> Option<Kind> {
        let rest = lane_type.strip_prefix("traffic_lane.rail")?;
        Some(if rest.starts_with(".train_wire") {
            Kind::Wire
        } else if rest.starts_with(".train.passenger") {
            Kind::Passenger
        } else if rest.starts_with(".train") {
            Kind::Cargo
        } else {
            Kind::Other
        })
    }
}

/// One rail lane of a road, in the direction trains run on it.
pub struct RailLane {
    /// The road item.
    pub item: u64,
    pub lane_type: String,
    pub kind: Kind,
    pub points: Vec<DVec3>,
    pub length: f64,
}

impl RailLane {
    /// Point and unit direction at `s` meters from the start (clamped to the lane).
    pub fn at(&self, s: f64) -> (DVec3, DVec3) {
        let mut left = s.max(0.0);
        let last = self.points.len().saturating_sub(2);
        for (i, w) in self.points.windows(2).enumerate() {
            let seg = w[1] - w[0];
            let l = seg.length();
            if left <= l || i == last {
                let d = if l > 1e-9 { seg / l } else { DVec3::NEG_Z };
                return (w[0] + d * left.min(l), d);
            }
            left -= l;
        }
        (self.points.first().copied().unwrap_or_default(), DVec3::NEG_Z)
    }
}

/// Header flag of a road item: left-hand traffic.
const ROAD_LEFT_HAND: u32 = 1 << 15;

/// Every train lane of the roads in `map` (trams and other rails left out).
pub fn rail_lanes(defs: &WorldDefs, map: &Loaded) -> Vec<RailLane> {
    let mut out = Vec::new();
    for item in &map.items {
        let ItemData::Road(r) = &item.data else { continue };
        let Some(look) = defs.road_looks.get(&r.road_look.to_string()) else { continue };
        if !look.all("lanes_left").chain(look.all("lanes_right")).any(|l| Kind::of(l).is_some_and(|k| k != Kind::Other)) {
            continue;
        }
        let (Some(a), Some(b)) = (map.node(r.node0_uid), map.node(r.node1_uid)) else { continue };
        let lanes = wts_nav::build::road_lanes(look, item.header.flags & ROAD_LEFT_HAND != 0, (node_position(a), a.rotation), (node_position(b), b.rotation));
        for l in lanes {
            let Some(kind) = Kind::of(&l.lane_type).filter(|k| *k != Kind::Other) else { continue };
            let points: Vec<DVec3> = l.points.iter().map(|p| DVec3::from_array(*p)).collect();
            let length = points.windows(2).map(|w| (w[1] - w[0]).length()).sum();
            out.push(RailLane { item: item.header.uid, lane_type: l.lane_type, kind, points, length });
        }
    }
    out
}

/// Partial build of `world-items-complete.md` T2 to T11: the train rule table, count limit, attempt timer, chain
/// order, group counts, area patterns, crossing shift and consist layout. Pure rules.
pub mod train_rules {
    /// T2: a rule's (hour, frequency, limit) triples interpolated linearly around 24 h; `minute` wraps at 1440.
    /// Returns (frequency, limit). One triple is constant.
    pub fn rule_at(triples: &[(f32, f32, f32)], minute: u32) -> (f32, f32) {
        let mut t: Vec<(f32, f32, f32)> = triples.to_vec();
        t.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some(&first) = t.first() else { return (0.0, 0.0) };
        if t.len() == 1 {
            return (first.1, first.2);
        }
        let h = (minute % 1440) as f32 / 60.0;
        let n = t.len();
        // the segment whose start hour is the last one <= h, wrapping from the last triple to the first + 24
        let i = t.iter().rposition(|x| x.0 <= h).unwrap_or(n - 1);
        let (a, mut b) = (t[i], t[(i + 1) % n]);
        let mut h = h;
        if h < a.0 {
            h += 24.0;
        }
        if b.0 <= a.0 {
            b.0 += 24.0;
        }
        let f = (h - a.0) / (b.0 - a.0);
        (a.1 + (b.1 - a.1) * f, a.2 + (b.2 - a.2) * f)
    }

    /// T3: `limit = min(G', trunc(max(1, min(D, cap)) x L(t)))` for one vehicle type.
    pub fn count_limit(g: u32, density: f32, cap: f32, l: f32) -> u32 {
        g.min((density.min(cap).max(1.0) * l) as u32)
    }

    /// T4: the wait until the next attempt, `lerp(0.5, 1.5, u) / (f x M x D' x K)` seconds, `u = rand() / 32767`.
    /// `d` is the density already capped (1 for trains); a zero denominator gives 0.
    pub fn attempt_interval(u: f32, f: f32, m: f32, d: f32, k: f32) -> f32 {
        let den = f * m * d * k;
        if den == 0.0 { 0.0 } else { (0.5 + u) / den }
    }

    /// T4: a failed attempt retries after this many seconds.
    pub const RETRY_SECONDS: f32 = 1.0;

    /// T5: the order in which a chain list is tried: first `floor(r x n / 2^32)`, then the others in order with wrap.
    pub fn chain_order(n: usize, r: u32) -> Vec<usize> {
        if n == 0 {
            return Vec::new();
        }
        let start = ((n as u64 * u64::from(r)) >> 32) as usize;
        (0..n).map(|k| (start + k) % n).collect()
    }

    /// T6: a group's car count, `min + floor(r x (max - min + 1) / 2^32)`; `min` when `min >= max`.
    pub fn group_count(min: u32, max: u32, r: u32) -> u32 {
        if min >= max { min } else { min + ((u64::from(max - min + 1) * u64::from(r)) >> 32) as u32 }
    }

    /// T7: a `*`/`?` pattern against a tag, case-sensitive.
    pub fn pattern_matches(pattern: &str, tag: &str) -> bool {
        fn go(p: &[u8], t: &[u8]) -> bool {
            match p.split_first() {
                None => t.is_empty(),
                Some((b'*', rest)) => (0..=t.len()).any(|i| go(rest, &t[i..])),
                Some((b'?', rest)) => !t.is_empty() && go(rest, &t[1..]),
                Some((c, rest)) => t.first() == Some(c) && go(rest, &t[1..]),
            }
        }
        go(pattern.as_bytes(), tag.as_bytes())
    }

    /// T7 `area` condition: any pattern matching any tag passes; an empty list fails; a first parameter `!` passes
    /// iff none of the rest matches; no position passes.
    pub fn area_condition(params: &[String], tags: &[String], has_position: bool) -> bool {
        if !has_position {
            return true;
        }
        let hit = |ps: &[String]| ps.iter().any(|p| tags.iter().any(|t| pattern_matches(p, t)));
        match params.split_first() {
            None => false,
            Some((first, rest)) if first == "!" => !hit(rest),
            _ => hit(params),
        }
    }

    /// T7: radius of a `ranged` condition, meters.
    pub const RANGED_RADIUS: f64 = 250.0;

    /// T8: one lane after the start lane on the walk.
    pub struct Step {
        pub length: f64,
        /// The lane's item has a light or sign-group rule in state 0 or 1.
        pub crossing: bool,
    }

    /// T8: walk forward from the spawn point; `d` starts at (lane length - position) and adds each next lane's full
    /// length; entering a crossing lane gives shortfall `c - d`; once `d > c` there is no crossing. The start lane's
    /// own item is never checked.
    pub fn crossing_shortfall(start_remaining: f64, next: &[Step], c: f64) -> Option<f64> {
        let mut d = start_remaining;
        for s in next {
            if d > c {
                return None;
            }
            if s.crossing {
                return Some(c - d);
            }
            d += s.length;
        }
        None
    }

    /// T8: where the point sits after moving back by `shortfall`: still on its lane at `pos`, or on the single
    /// predecessor lane at `pos` meters from its start, or clamped to 0 with no predecessor.
    #[derive(Debug, PartialEq)]
    pub enum Shifted {
        Lane(f64),
        Predecessor(f64),
    }

    pub fn shift_back(pos: f64, shortfall: f64, predecessor_length: Option<f64>) -> Shifted {
        let p = pos - shortfall;
        if p >= 0.0 {
            return Shifted::Lane(p);
        }
        match predecessor_length {
            Some(len) => Shifted::Predecessor((len + p).max(0.0)),
            None => Shifted::Lane(0.0),
        }
    }

    /// T9 meters: spawn at least this far ahead, behind, or unseen.
    pub const SPAWN_AHEAD: f64 = 600.0;
    pub const SPAWN_BEHIND: f64 = 200.0;
    pub const SPAWN_UNSEEN: f64 = 80.0;
    /// T9: keep zones, meters (ahead, behind, unseen).
    pub const KEEP_ZONES: (f64, f64, f64) = (800.0, 250.0, 150.0);
    /// T9: global AI vehicle limit, trains included.
    pub const AI_LIMIT: u32 = 50;

    /// T10: pitch between cars hook to hook, `|hook_f z| + s_hook z`.
    pub fn car_pitch(hook_f_z: f64, s_hook_z: f64) -> f64 {
        hook_f_z.abs() + s_hook_z
    }

    /// T10: first car center along the track from the locomotive center.
    pub fn first_car_offset(hook_f_z: f64) -> f64 {
        9.945 + hook_f_z.abs()
    }

    /// T11: stop durations from map rules `train_stop_v/s/l/f`, seconds.
    pub const STOP_SECONDS: [(&str, f64); 4] = [("train_stop_v", 4.0), ("train_stop_s", 10.0), ("train_stop_l", 60.0), ("train_stop_f", 1_000_000.0)];

    #[cfg(test)]
    mod tests {
        use super::*;

        const METRO: [(f32, f32, f32); 3] = [(0.0, 0.1, 1.0), (7.0, 0.8, 2.0), (17.0, 0.8, 2.0)];

        #[test]
        fn t2_t3_metro_at_18h() {
            let (f, l) = rule_at(&METRO, 18 * 60);
            assert!((f - 0.7).abs() < 1e-5 && (l - 1.857).abs() < 1e-3, "{f} {l}");
            assert_eq!(count_limit(2, 1.0, 1.0, l), 1);
            assert_eq!(count_limit(2, 1.0, 1.0, 2.0), 2);
            assert_eq!(rule_at(&[(0.0, 0.015, 1.0)], 700), (0.015, 1.0));
            let (f, _) = rule_at(&METRO, 25 * 60 % 1440);
            assert!((f - 0.2).abs() < 1e-5, "01:00 wraps from 17:00 to 24:00");
        }

        #[test]
        fn t4_expected_wait() {
            let mean = attempt_interval(0.5, 0.015, 1.0, 1.0, 1.0);
            assert!((mean - 66.67).abs() < 0.01);
            assert_eq!(attempt_interval(0.5, 0.015, 0.0, 1.0, 1.0), 0.0);
        }

        #[test]
        fn t5_t6_orders_and_counts() {
            assert_eq!(chain_order(5, 0), [0, 1, 2, 3, 4]);
            assert_eq!(chain_order(5, u32::MAX), [4, 0, 1, 2, 3]);
            assert_eq!(group_count(5, 16, 0), 5);
            assert_eq!(group_count(5, 16, u32::MAX), 16);
            assert_eq!(group_count(4, 4, 123), 4);
            assert_eq!(group_count(7, 3, 123), 7);
        }

        #[test]
        fn t7_patterns_and_area_condition() {
            assert!(pattern_matches("city *", "city oakland") && pattern_matches("c?ty*", "city oakland"));
            assert!(!pattern_matches("City*", "city oakland"), "case-sensitive");
            let tags = vec!["city oakland".to_string()];
            let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            assert!(area_condition(&p(&["city oakland"]), &tags, true));
            assert!(!area_condition(&p(&["!", "city oakland"]), &tags, true));
            assert!(area_condition(&p(&["!", "other"]), &tags, true));
            assert!(!area_condition(&[], &tags, true) && area_condition(&[], &tags, false));
        }

        #[test]
        fn t8_worked_example_moves_150_m_back() {
            let walk = [Step { length: 100.0, crossing: false }, Step { length: 200.0, crossing: true }];
            // start lane has 200 m left; the first lane adds 100 -> the crossing lane is entered at d = 300
            let s = crossing_shortfall(200.0, &walk, 450.0).unwrap();
            assert_eq!(s, 150.0);
            assert_eq!(shift_back(400.0, s, None), Shifted::Lane(250.0));
            assert_eq!(shift_back(100.0, s, Some(80.0)), Shifted::Predecessor(30.0));
            assert_eq!(shift_back(100.0, s, None), Shifted::Lane(0.0));
            assert_eq!(crossing_shortfall(500.0, &walk, 450.0), None, "beyond c: no crossing");
        }

        #[test]
        fn t10_layout_formulas() {
            assert_eq!(car_pitch(-1.5, 2.0), 3.5);
            assert!((first_car_offset(-1.5) - 11.445).abs() < 1e-12);
        }
    }
}
