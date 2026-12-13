//! Route extend and lane choice (traffic-complete 6.11 and 6.11a): the score of each candidate next lane, the look-ahead mask, the
//! highest-wins choice with the seeded tie break, and the forced-change test (a lane with no path while a sibling has one).
//!
//! Scored from our data: the class test (a proxy, see `Sim::route_class_ok`), the next-lane test, "not the current lane", the
//! occupancy term (15 - n) x 0x1000, the low-probability dice test, the 250 m dead-end look-ahead. Stubs, with the reader question in
//! docs/traffic.md: nav 0x80 and 0x8000 and info bit 60 (no bit in our lane data), nav 0x100 (needs an empty lane), nav 0x200 and 0x800
//! (look-ahead), nav 0x400, the size rule nav 0x20 and 0x40 (mapping of nav bits to prefab curve flags unread), the context-lane flag, the
//! item lane-link table (every candidate counts as continuing), the final route test, forced or excluded navigation (stock never sets them).

use wts_nav::{Graph, curve, eflag, kind, link};

/// The traffic-data value F of the dice test (6.11a), 0.2 in every sample.
const DICE_F: f32 = 0.2;
/// The look-ahead stops after this much lane length (6.11a item 6).
pub const LOOK_METERS: f32 = 250.0;

/// The dice test of 6.11a: the same seed and item always give the same answer; true for 20 % of (seed, item) pairs.
pub fn dice(uid: u32, seed: u32) -> bool {
    let h = (uid & 0xffff).wrapping_mul(0x4661).wrapping_add(seed.wrapping_mul(0x78b7_0000)).wrapping_add(seed & 0xffff_0000).wrapping_add(uid >> 16);
    h % 100 < (DICE_F * 100.0) as u32
}

/// Multiply-with-carry generator of the tie break (multipliers 30903 and 18017), seeded from the route seed and the item uid.
/// The state seeding of the stock generator is unread: both words start from the seed and the uid, zero replaced by a constant.
pub fn tie_draw(seed: u32, uid: u32) -> u32 {
    let (mut x, mut y) = (if seed == 0 { 0x9E37_79B9 } else { seed }, if uid == 0 { 0x85EB_CA6B } else { uid });
    x = 30903u32.wrapping_mul(x & 0xffff).wrapping_add(x >> 16);
    y = 18017u32.wrapping_mul(y & 0xffff).wrapping_add(y >> 16);
    (x << 16).wrapping_add(y)
}

/// A road or prefab lane vehicles drive on.
pub fn drivable(g: &Graph, e: u32) -> bool {
    let e = &g.edges[e as usize];
    e.kind <= kind::PREFAB && e.flags & eflag::NOT_ROAD_LANE == 0
}

/// Road lanes grouped into chains (traffic-complete 27.19 item 2): stock's road lane object is the whole run of road items between two
/// prefabs, so a lane's end node, its successors, its length and the position along it are those of the chain. A joint inside a chain is a
/// road lane with exactly one successor, a road lane, that has no other predecessor and the same lane count (stub for "no prefab, same
/// lane count": RT-CHAIN-BREAK, whether a look change or a sector edge also ends a chain, is unread).
#[derive(Default)]
pub struct Chains {
    last: Vec<u32>,
    offset: Vec<f32>,
    total: Vec<f32>,
}

impl Chains {
    /// `count` gives the lane count of an edge's road in its direction.
    pub fn build(g: &Graph, count: &dyn Fn(u32) -> u8) -> Chains {
        let n = g.edges.len();
        let mut last: Vec<u32> = (0..n as u32).collect();
        let mut offset = vec![0.0f32; n];
        let mut total: Vec<f32> = g.edges.iter().map(|e| e.length).collect();
        let mut preds = vec![0u8; n];
        for e in 0..n as u32 {
            for &v in g.successors(e) {
                let t = link::edge(v) as usize;
                if t < n && link::kind(v) == link::CONTINUE {
                    preds[t] = preds[t].saturating_add(1);
                }
            }
        }
        let road = |e: u32| g.edges[e as usize].kind == kind::ROAD && drivable(g, e);
        let mut next = vec![u32::MAX; n];
        let mut has_prev = vec![false; n];
        for e in 0..n as u32 {
            // Lateral links (change left / right) to the neighbor lane are not successors of the lane (27.22 item 1: the 182.2 m lane
            // is three road pieces, each linked to its neighbors).
            let mut cont = g.successors(e).iter().copied().filter(|&v| link::kind(v) == link::CONTINUE);
            let (Some(v), None) = (cont.next(), cont.next()) else { continue };
            if !road(e) {
                continue;
            }
            let t = link::edge(v);
            if link::kind(v) == link::CONTINUE && t != e && (t as usize) < n && road(t) && preds[t as usize] == 1 && count(e) == count(t) {
                next[e as usize] = t;
                has_prev[t as usize] = true;
            }
        }
        let mut members = Vec::new();
        for h in 0..n {
            if has_prev[h] || next[h] == u32::MAX {
                continue;
            }
            let (mut cur, mut sum) = (h as u32, 0.0f32);
            members.clear();
            loop {
                offset[cur as usize] = sum;
                sum += g.edges[cur as usize].length;
                members.push(cur);
                let nx = next[cur as usize];
                if nx == u32::MAX || members.len() > 4096 {
                    break;
                }
                cur = nx;
            }
            for &m in &members {
                last[m as usize] = cur;
                total[m as usize] = sum;
            }
        }
        Chains { last, offset, total }
    }

    /// The last piece of the chain `e` belongs to (the piece whose successors and end node are the chain's).
    pub fn last(&self, e: u32) -> u32 {
        self.last.get(e as usize).copied().unwrap_or(e)
    }

    /// The chain's whole length, meters; 0 when `e` is not in the table.
    pub fn total(&self, e: u32) -> f32 {
        self.total.get(e as usize).copied().unwrap_or(0.0)
    }

    /// Where the piece `e` starts along its chain, meters.
    pub fn offset(&self, e: u32) -> f32 {
        self.offset.get(e as usize).copied().unwrap_or(0.0)
    }
}

/// What the score needs from the sim: the vehicle's route seed, the class test and the vehicle count on a lane.
pub struct Ctx<'a> {
    pub g: &'a Graph,
    pub chains: &'a Chains,
    pub seed: u32,
    pub class_ok: &'a dyn Fn(u32) -> bool,
    pub occupants: &'a dyn Fn(u32) -> u32,
}

impl Ctx<'_> {
    fn nexts(&self, e: u32) -> impl Iterator<Item = u32> + '_ {
        self.g.successors(self.chains.last(e)).iter().filter(|&&v| link::kind(v) == link::CONTINUE).map(|&v| link::edge(v)).filter(|&n| drivable(self.g, n) && (self.class_ok)(n))
    }

    fn low_probability_fails(&self, e: u32) -> bool {
        let x = &self.g.edges[e as usize];
        x.curve_flags & curve::LOW_PROBABILITY != 0 && !dice(x.item, self.seed)
    }
}

/// The look-ahead of 6.11a item 6: whether the single-continuation chain from `start` ends within 250 m, and whether a lane on it
/// is low-probability with a false dice test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub dead_end: bool,
    pub low_probability: bool,
}

pub fn look(c: &Ctx, start: u32) -> Look {
    let mut out = Look { dead_end: false, low_probability: false };
    // 27.19: the start lane is its whole chain, so its remaining length counts first; a chain that ends in no lane is a dead end only when
    // fewer than 250 m of lane lie ahead.
    let remaining = |e: u32| c.chains.total(e).max(c.g.edges[e as usize].length) - c.chains.offset(e);
    let (mut cur, mut meters, mut first) = (start, remaining(start), true);
    for _ in 0..64 {
        if meters >= LOOK_METERS {
            break;
        }
        let (mut count, mut last) = (0u32, u32::MAX);
        for n in c.nexts(cur) {
            count += 1;
            last = n;
        }
        if count == 0 {
            out.dead_end = true;
            break;
        }
        // More than one allowed lane: go on only through nav 0x800 (no bit in our data): stop.
        if count > 1 || (first && c.g.edges[last as usize].item == c.g.edges[c.chains.last(cur) as usize].item) {
            break;
        }
        first = false;
        cur = last;
        out.low_probability |= c.low_probability_fails(cur);
        meters += remaining(cur);
    }
    out
}

/// Score of candidate `cand` after route lane `ctx_lane` for a vehicle on `current` (6.11a); 0 never chooses it.
pub fn score(c: &Ctx, cand: u32, current: u32) -> u32 {
    if !drivable(c.g, cand) || !(c.class_ok)(cand) {
        return 0;
    }
    // Item 3: a lane that reports next lanes of which none is allowed.
    let reports = c.g.successors(c.chains.last(cand)).iter().any(|&v| link::kind(v) == link::CONTINUE && drivable(c.g, link::edge(v)));
    if reports && c.nexts(cand).next().is_none() {
        return 0;
    }
    let x = &c.g.edges[cand as usize];
    let mut s = 0x0020_0000u32 | 0x0100_0000 | 0x0400_0000;
    if cand != current {
        s |= 0x0010_0000;
    }
    let n = (c.occupants)(cand);
    if n < 16 {
        s |= (15 - n) << 12;
    }
    if !(x.curve_flags & curve::LOW_PROBABILITY != 0 && !dice(x.item, c.seed)) {
        s |= 0x0040_0000;
    }
    let l = look(c, cand);
    if l.dead_end {
        s &= !0x0800_0000;
    } else {
        s |= 0x0800_0000;
    }
    if l.low_probability {
        s &= !0x0040_0000;
    }
    s | 0x1000_0000
}

/// The best next lane among `cands`: the highest unsigned score, ties by the seeded generator; None when every score is 0.
pub fn choose(c: &Ctx, cands: &[u32], current: u32, scratch: &mut [u32]) -> Option<u32> {
    let mut best = 0u32;
    for (k, &e) in cands.iter().enumerate() {
        scratch[k] = score(c, e, current);
        best = best.max(scratch[k]);
    }
    if best == 0 {
        return None;
    }
    let ties = scratch[..cands.len()].iter().filter(|&&s| s == best).count();
    let pick = if ties == 1 { 0 } else { (tie_draw(c.seed, c.g.edges[cands[0] as usize].item) >> 16) as usize % ties };
    cands.iter().zip(scratch.iter()).filter(|&(_, &s)| s == best).nth(pick).map(|(&e, _)| e)
}

/// A route-next record (27.3 item 4): the sibling lane the route goes through, and whether the vehicle must change at once
/// (the forced byte) rather than when the direction function reaches it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub target: u32,
    pub forced: bool,
}

/// The best path so far of one extend call (27.2): its score, tie value and the road item it ends on (our stand-in for the end node,
/// reader question RT-NODE). `state` is the call's generator.
struct Best {
    score: u32,
    tie: u32,
    end_item: u32,
    found: bool,
    state: u32,
    seed: u32,
    nodes: u32,
}

const SEARCH_DEPTH: usize = 12;
const SEARCH_NODES: u32 = 400;

/// A path ends here (27.2): a road lane at once; through a prefab at a curve with no further prefab curve after it (our data has no
/// exit table).
fn is_leaf(c: &Ctx, n: u32) -> bool {
    c.g.edges[n as usize].kind == kind::ROAD || !c.nexts(n).any(|m| c.g.edges[m as usize].kind == kind::PREFAB)
}

/// Where a finished path ends (27.3 item 4: "both paths end at the same node"): a road lane ends at its item (the road's end node, shared by its
/// lanes); a prefab lane is a leaf at one of the prefab's exits, and the exits are told apart by the road item the lane continues into, because
/// every lane of one prefab carries the prefab's item (RT-RECORD-CHECK: with the prefab's own item every exit looked the same and no sibling
/// path ever differed before a junction or ramp split).
fn end_key(c: &Ctx, n: u32) -> u32 {
    let e = &c.g.edges[n as usize];
    if e.kind == kind::ROAD {
        return c.g.edges[c.chains.last(n) as usize].item;
    }
    // Stub (RT-NODE: the exit node of a prefab lane is unread): the lowest item among the lane's drivable successors, so a forking leaf does not
    // depend on successor order; a dead-end prefab lane falls back to its own item.
    c.nexts(n).map(|m| c.g.edges[m as usize].item).min().unwrap_or(e.item)
}

/// Depth-first search from `lane` over its continue successors (27.2). Path score = lowest entry score (the OR-ed top bits of
/// the stock score have no counterpart in ours); a branch scoring under the best is not followed (RT-PRUNE stub: the item-flag
/// exception is unidentified); a lane on the path is never added again.
fn walk(c: &Ctx, from: u32, lane: u32, min: u32, path: &mut [u32; SEARCH_DEPTH], depth: usize, best: &mut Best) {
    let mut nexts = [0u32; 16];
    let mut count = 0;
    for n in c.nexts(lane) {
        if count < nexts.len() {
            nexts[count] = n;
            count += 1;
        }
    }
    for &n in &nexts[..count] {
        best.nodes += 1;
        if best.nodes > SEARCH_NODES || path[..depth].contains(&n) {
            continue;
        }
        let sc = score(c, n, from);
        if sc == 0 || sc < best.score {
            continue;
        }
        let total = min.min(sc);
        if is_leaf(c, n) || depth + 1 >= SEARCH_DEPTH {
            // Every leaf scoring >= the best advances the generator; equal score wins on t >= the stored tie.
            best.state = (best.state >> 16).wrapping_add((best.state & 0xffff).wrapping_mul(30903));
            let t = (best.state << 16).wrapping_add((best.seed & 0xffff).wrapping_mul(18017)).wrapping_add(best.seed >> 16);
            if total >= best.score && (total > best.score || t >= best.tie || !best.found) {
                (best.score, best.tie, best.end_item, best.found) = (total, t, end_key(c, n), true);
            }
        } else {
            path[depth] = n;
            walk(c, from, n, total, path, depth + 1, best);
        }
    }
}

/// The route extend of traffic-complete 27.2 and 27.3 from `start` over its `siblings` (the other lanes of its road in the same direction,
/// right then left): the start lane's search sets the best score and tie value, each sibling searches against that same best, and a
/// sibling that wins writes the record unless both paths end on the same item. Forced when the own path is empty.
pub fn extend(c: &Ctx, start: u32, siblings: &[u32]) -> Option<Record> {
    let uid = c.g.edges[start as usize].item;
    let seed = c.seed;
    let state = seed.wrapping_mul(0x78b7_0000).wrapping_add(seed & 0xffff_0000).wrapping_add((uid & 0xffff).wrapping_mul(18017)).wrapping_add((uid >> 16) & 0xffff);
    let mut best = Best { score: 0, tie: 0, end_item: u32::MAX, found: false, state, seed, nodes: 0 };
    let mut path = [0u32; SEARCH_DEPTH];
    walk(c, start, start, u32::MAX, &mut path, 0, &mut best);
    let own = best.found.then_some(best.end_item);
    let mut record = None;
    for &sib in siblings {
        let before = (best.score, best.tie);
        let was_found = best.found;
        walk(c, start, sib, u32::MAX, &mut path, 0, &mut best);
        if (best.score, best.tie) != before || (!was_found && best.found) {
            record = Some((sib, best.end_item));
        }
    }
    let (target, end) = record?;
    if own == Some(end) {
        return None;
    }
    Some(Record { target, forced: own.is_none() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_nav::{Edge, SectorInfo};

    fn edge(first_point: u32, succ_start: u32, succ_count: u8, item: u32, lane: i16, flags: u32, length: f32) -> Edge {
        Edge { first_point, succ_start, length, item, curve_flags: flags, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] }
    }

    /// Lane 0 continues into lanes 1 and 2 (items 5 and 6); lane 1 continues into lane 3 (dead end: no successor), lane 2 into lane 4 and 4 into 5.
    fn graph(f1: u32, f2: u32) -> Graph {
        let edges = vec![edge(0, 0, 2, 1, 0, 0, 100.0), edge(2, 2, 1, 5, 0, f1, 100.0), edge(4, 3, 1, 6, 0, f2, 100.0), edge(6, 4, 0, 7, 0, 0, 100.0), edge(8, 4, 1, 8, 0, 0, 100.0), edge(10, 5, 0, 9, 0, 0, 400.0)];
        Graph { sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 6, point_start: 0, point_count: 12 }].into(), points: vec![[0.0; 3]; 12].into(), edges: edges.into(), succ: vec![1u32, 2, 3, 4, 5].into(), ..Graph::default() }
    }

    fn ctx<'a>(g: &'a Graph, seed: u32, occ: &'a dyn Fn(u32) -> u32) -> Ctx<'a> {
        Ctx { g, chains: &NO_CHAINS, seed, class_ok: &|_| true, occupants: occ }
    }

    /// Lanes 0 (start) and 1 (its sibling) are on item 1. `own` and `sib` are the lanes they continue into, or None.
    fn sibling_graph(own: Option<u32>, sib: Option<u32>) -> Graph {
        // Lane 2: item 2, a dead end. Lane 3: item 3, continues into the long lane 4 (item 4), so it is no dead end.
        let (mut succ, mut starts) = (Vec::new(), [(0u32, 0u8); 2]);
        for (k, n) in [own, sib].into_iter().enumerate() {
            starts[k] = (succ.len() as u32, u8::from(n.is_some()));
            succ.extend(n);
        }
        let s3 = succ.len() as u32;
        succ.push(4);
        let edges = vec![edge(0, starts[0].0, starts[0].1, 1, 0, 0, 100.0), edge(2, starts[1].0, starts[1].1, 1, 1, 0, 100.0), edge(4, 0, 0, 2, 0, 0, 100.0), edge(6, s3, 1, 3, 0, 0, 100.0), edge(8, 0, 0, 4, 0, 0, 400.0)];
        Graph { sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 5, point_start: 0, point_count: 12 }].into(), points: vec![[0.0; 3]; 12].into(), edges: edges.into(), succ: succ.into(), ..Graph::default() }
    }

    #[test]
    fn a_sibling_path_that_beats_the_shared_best_and_ends_elsewhere_writes_the_record_27_3() {
        let none = |_: u32| 0;
        let rec = |own: Option<u32>, sib: Option<u32>| {
            let g = sibling_graph(own, sib);
            extend(&ctx(&g, 77, &none), 0, &[1])
        };
        // The own lane runs into a dead end (lower score), the sibling's into a long lane on another item: record, not forced.
        assert_eq!(rec(Some(2), Some(3)), Some(Record { target: 1, forced: false }));
        // The own lane has no path at all: forced.
        assert_eq!(rec(None, Some(3)), Some(Record { target: 1, forced: true }));
        // Both lanes end on the same item: nothing is written, whatever the scores.
        assert_eq!(rec(Some(3), Some(3)), None);
        // The sibling's path scores below the own one (a dead end against a long lane): nothing.
        assert_eq!(rec(Some(3), Some(2)), None);
        // No sibling path at all: nothing.
        assert_eq!(rec(Some(3), None), None);
    }

    /// Lanes 0 and 1 (road item 1, siblings) run into prefab lanes 2 and 3 (one prefab item, 10); lane 2 exits onto road item 20 (lane 4),
    /// lane 3 onto item `sib_exit` (lane 4 = item 20 again, or lane 5 = item 21).
    fn prefab_graph(sib_exit: u32) -> Graph {
        let succ = vec![2u32, 3, 4, sib_exit];
        let mut edges = vec![edge(0, 0, 1, 1, 0, 0, 100.0), edge(2, 1, 1, 1, 1, 0, 100.0), edge(4, 2, 1, 10, 0, 0, 30.0), edge(6, 3, 1, 10, 1, 0, 30.0), edge(8, 0, 0, 20, 0, 0, 400.0), edge(10, 0, 0, 21, 0, 0, 400.0)];
        edges[2].kind = kind::PREFAB;
        edges[3].kind = kind::PREFAB;
        Graph { sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 6, point_start: 0, point_count: 12 }].into(), points: vec![[0.0; 3]; 12].into(), edges: edges.into(), succ: succ.into(), ..Graph::default() }
    }

    /// RT-RECORD-CHECK (27.3 item 5, 27.15 item 3): before a prefab whose exits differ per lane the sibling's path ends at another exit, so a
    /// record is written for some seeds; where both lanes leave by the same exit, never. Before the fix every prefab lane ended at the prefab's
    /// own item, so no exit ever differed and ours held no record before a junction or ramp split (spots 1-3 of 27.17).
    #[test]
    fn a_sibling_that_leaves_a_prefab_by_another_exit_writes_the_record_27_3_item_5() {
        let none = |_: u32| 0;
        let seeds: Vec<u32> = (1..200u32).map(|k| k.wrapping_mul(2654435761)).collect();
        let (g_diff, g_same) = (prefab_graph(5), prefab_graph(4));
        let rec = |g: &Graph, s: u32| extend(&ctx(g, s, &none), 0, &[1]);
        let diff = seeds.iter().filter(|&&s| rec(&g_diff, s) == Some(Record { target: 1, forced: false })).count();
        assert!((40..160).contains(&diff), "about half the seeds pick the sibling's exit on a tie: {diff} of {}", seeds.len());
        assert!(seeds.iter().all(|&s| rec(&g_same, s).is_none()), "same exit: no record");
    }

    /// A prefab leaf with no successor (dead end) ends at its own item; a forking one at the lowest item beyond it, whatever the successor order.
    #[test]
    fn a_prefab_leaf_ends_at_the_lowest_exit_item_or_its_own_when_it_dead_ends() {
        let none = |_: u32| 0;
        let g = prefab_graph(5);
        let c = ctx(&g, 1, &none);
        assert_eq!(end_key(&c, 2), 20);
        assert_eq!(end_key(&c, 3), 21);
        assert_eq!(end_key(&c, 4), 20, "a road lane ends at its item");
        // Lane 2 forks to lanes 5 and 4 (items 21, 20): the lowest item, not the first listed.
        let mut fork = prefab_graph(5);
        fork.edges = { let mut e = fork.edges.to_vec(); e[2].succ_count = 2; e[2].succ_start = 1; e.into() };
        fork.succ = vec![2u32, 5, 4, 5].into();
        assert_eq!(end_key(&ctx(&fork, 1, &none), 2), 20);
        // No successor at all: its own prefab item.
        let mut dead = prefab_graph(5);
        dead.edges = { let mut e = dead.edges.to_vec(); e[2].succ_count = 0; e.into() };
        assert_eq!(end_key(&ctx(&dead, 1, &none), 2), 10);
    }

    #[test]
    fn the_dice_test_is_a_pure_hash_that_passes_about_a_fifth() {
        assert_eq!(dice(7, 12345), dice(7, 12345));
        let pass = (0..10_000u32).filter(|&k| dice(k * 3 + 1, k.wrapping_mul(2654435761))).count();
        assert!((1500..2500).contains(&pass), "about 20 %: {pass}");
        // h = (uid & 0xffff) x 0x4661 + seed x 0x78b70000 + (seed & 0xffff0000) + (uid >> 16), mod 100 < 20: uid 1, seed 0 gives 0x4661 + 0 = 18017, 17 < 20.
        assert!(dice(1, 0));
        assert!(!dice(2, 0), "2 x 0x4661 = 36034, 34");
    }

    #[test]
    fn a_lane_that_dead_ends_within_250_m_loses_to_one_that_does_not_and_a_free_lane_to_a_busy_one() {
        let g = graph(0, 0);
        let none = |_: u32| 0;
        let c = ctx(&g, 9, &none);
        assert!(score(&c, 1, 0) > 0 && score(&c, 2, 0) > 0);
        // lane 1 reports next lanes? it has one (lane 3 via succ 2... lane 3 is a dead end): its chain ends within 250 m.
        assert!(look(&c, 1).dead_end && !look(&c, 2).dead_end, "{:?} {:?}", look(&c, 1), look(&c, 2));
        assert!(score(&c, 2, 0) > score(&c, 1, 0));
        assert_eq!(choose(&c, &[1, 2], 0, &mut [0; 4]), Some(2));
        // Equal chains: the lane with fewer vehicles wins.
        let busy = |e: u32| if e == 2 { 3 } else { 0 };
        let c = ctx(&g, 9, &busy);
        assert_eq!(score(&c, 2, 0) & 0xf000, (15 - 3) << 12);
        assert_eq!(score(&ctx(&g, 9, &none), 2, 0) & 0xf000, 15 << 12);
    }

    #[test]
    fn a_low_probability_lane_is_chosen_only_where_the_dice_pass_and_never_a_disallowed_one() {
        let g = graph(curve::LOW_PROBABILITY, 0);
        let none = |_: u32| 0;
        let seeds: Vec<u32> = (1..400u32).map(|k| k.wrapping_mul(2654435761)).collect();
        let low_wins = seeds.iter().filter(|&&s| choose(&ctx(&g, s, &none), &[1, 2], 0, &mut [0; 4]) == Some(1)).count();
        // Lane 1 also dead-ends, so lane 2 wins whatever the dice say.
        assert_eq!(low_wins, 0);
        // With both chains alive: only the dice-passing seeds pick the low-probability lane 1 (item 5).
        let g = Graph { edges: { let mut e = g.edges.to_vec(); e[3].succ_count = 1; e[3].succ_start = 4; e[1].succ_start = 2; e.into() }, ..g };
        let mut wins = 0;
        for &s in &seeds {
            let c = ctx(&g, s, &none);
            let picked = choose(&c, &[1, 2], 0, &mut [0; 4]);
            if dice(5, s) {
                assert_eq!(score(&c, 1, 0), score(&c, 2, 0), "dice passes: an equal score, the tie break decides");
            } else {
                assert_eq!(picked, Some(2), "dice false: the other lane wins, seed {s}");
            }
            wins += usize::from(picked == Some(1));
        }
        assert!(wins > 0 && wins < seeds.len() / 2, "{wins}");
        let no = Ctx { g: &g, chains: &NO_CHAINS, seed: 1, class_ok: &|e| e != 2, occupants: &none };
        assert_eq!(score(&no, 2, 0), 0, "a lane the class test refuses is never chosen");
    }


    static NO_CHAINS: Chains = Chains { last: Vec::new(), offset: Vec::new(), total: Vec::new() };

    /// Two road lanes (items 1 then 2, joined piece to piece) run into prefab lanes 4 and 5 (one prefab, item 10), which exit onto road
    /// items 20 and 30. Edges 0, 1: item 1 (60 m); 2, 3: item 2 (300 m); 4, 5: prefab; 6, 7: the exits.
    fn chain_graph() -> Graph {
        let mut edges = vec![edge(0, 0, 1, 1, 0, 0, 60.0), edge(2, 1, 1, 1, 1, 0, 60.0), edge(4, 2, 1, 2, 0, 0, 300.0), edge(6, 3, 1, 2, 1, 0, 300.0), edge(8, 4, 1, 10, 0, 0, 70.0), edge(10, 5, 1, 10, 1, 0, 70.0), edge(12, 0, 0, 20, 0, 0, 200.0), edge(14, 0, 0, 30, 0, 0, 200.0)];
        edges[4].kind = kind::PREFAB;
        edges[5].kind = kind::PREFAB;
        Graph { sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 8, point_start: 0, point_count: 16 }].into(), points: vec![[0.0; 3]; 16].into(), edges: edges.into(), succ: vec![2u32, 3, 4, 5, 6, 7].into(), ..Graph::default() }
    }

    #[test]
    fn a_road_lane_is_its_whole_chain_end_key_and_successors_are_the_last_pieces_27_19() {
        let g = chain_graph();
        let chains = Chains::build(&g, &|_| 2);
        assert_eq!((chains.last(0), chains.last(2), chains.last(1), chains.last(4)), (2, 2, 3, 4), "pieces 0+2 are one chain, 1+3 another, a prefab lane is alone");
        assert_eq!((chains.total(0), chains.total(2), chains.offset(0), chains.offset(2)), (360.0, 360.0, 0.0, 60.0));
        let none = |_: u32| 0;
        let c = Ctx { g: &g, chains: &chains, seed: 77, class_ok: &|_| true, occupants: &none };
        assert_eq!(end_key(&c, 0), 2, "the chain's last item, not the first piece's");
        assert_eq!(end_key(&c, 1), 2);
        // Oracle rows: the two lanes of the chain reach different prefab exits, so the tail chain writes a record (stock: record lane = the tail
        // lane, target = the sibling).
        let seeds: Vec<u32> = (1..200u32).map(|k| k.wrapping_mul(2654435761)).collect();
        let with = |chains: &Chains, s: u32| extend(&Ctx { g: &g, chains, seed: s, class_ok: &|_| true, occupants: &none }, 0, &[1]);
        let n = seeds.iter().filter(|&&s| with(&chains, s) == Some(Record { target: 1, forced: false })).count();
        assert!((40..160).contains(&n), "about half the seeds pick the sibling exit on a tie: {n}");
        // Split into single pieces (the old model) the search ends at once on the same item: never a record.
        assert!(seeds.iter().all(|&s| with(&NO_CHAINS, s).is_none()));
    }

    #[test]
    fn a_merge_or_a_lane_count_change_ends_a_chain() {
        let g = chain_graph();
        let one_lane_after = |e: u32| if e >= 2 { 1 } else { 2 };
        let chains = Chains::build(&g, &one_lane_after);
        assert_eq!((chains.last(0), chains.total(0)), (0, 60.0), "lane count changes at the joint: two chains");
    }
    #[test]
    fn ties_follow_the_seeded_generator_and_repeat() {
        assert_eq!(tie_draw(5, 9), tie_draw(5, 9));
        assert_ne!(tie_draw(5, 9), tie_draw(6, 9));
    }
}
