//! Offer km: the navcache flood graph and flood (spec `gps-complete.md` 5 navcache, 9, 9.3b).
//!
//! The flood runs on a reduced copy of the world graph (9.3b): mode-0 costs only, chains contracted by a
//! two-run depth-first walk from the protected list (both direction states of every company's 3.5 node, in
//! the navcache company order). A merged edge's cost and entry distance are f32 sums and its "closed to"
//! byte is the last edge's. The flood (9) is plain Dijkstra from both states of the source node with f32
//! costs, U-turn edges allowed, edges closed to the truck (byte bit 0) skipped; a target takes the cheaper
//! of its two reached states (forward on a tie), the path's entry distances are summed in f32 from the
//! target end back to the source, the ferry metres are subtracted and km = trunc((d - ferry) x 0.001) in
//! f32, at least 1.

use super::search::Heap;
use super::{GpsGraph, NONE};

/// One edge of the flood graph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct REdge {
    pub to: u32,
    /// Mode-0 cost (f32 sum for a merged edge).
    pub cost: f32,
    /// Entry distance, ferry metres included (f32 sum).
    pub dist: f32,
    /// The ferry part of `dist` (connection km x 1000).
    pub ferry: f32,
    /// "Closed to" class byte (of the last edge of a merged chain).
    pub closed: u8,
}

/// The reduced flood graph, one edge list per state.
#[derive(Debug, Clone, Default)]
pub struct FloodGraph {
    pub first: Vec<u32>,
    pub edges: Vec<REdge>,
}

impl FloodGraph {
    pub fn states(&self) -> usize {
        self.first.len().saturating_sub(1)
    }

    pub fn from(&self, s: u32) -> &[REdge] {
        &self.edges[self.first[s as usize] as usize..self.first[s as usize + 1] as usize]
    }

    fn of_lists(lists: Vec<Vec<REdge>>) -> FloodGraph {
        let mut first = Vec::with_capacity(lists.len() + 1);
        let mut edges = Vec::with_capacity(lists.iter().map(Vec::len).sum());
        first.push(0);
        for l in lists {
            edges.extend(l);
            first.push(edges.len() as u32);
        }
        FloodGraph { first, edges }
    }
}

/// The world graph's edges as flood edges, per state in stored order (9.3b step 1: mode 0 only).
pub fn copy(g: &GpsGraph) -> Vec<Vec<REdge>> {
    (0..g.states() as u32)
        .map(|s| {
            g.edges_from(s)
                .iter()
                .map(|e| REdge { to: e.to, cost: e.cost, dist: e.dist as f32, ferry: if e.ferry { e.dist as f32 } else { 0.0 }, closed: e.closed })
                .collect()
        })
        .collect()
}

/// The other direction state of the same node.
fn other(s: u32) -> u32 {
    s ^ 1
}

/// Merge of V (9.3b step 4-5), one hop, on the edges as they are now.
fn merge(lists: &mut [Vec<REdge>], protected: &[bool], v: u32) {
    let mut kept: Vec<REdge> = Vec::new();
    let mut merged: Vec<REdge> = Vec::new();
    for &e in &lists[v as usize] {
        let x = e.to;
        // Kept when X is protected or a state of V's own node (9.3b step 4, node = state / 2).
        if protected[x as usize] || x / 2 == v / 2 {
            kept.push(e);
            continue;
        }
        let mut best: Option<(REdge, f32)> = None;
        let mut fail = false;
        // The scan skips every edge that ends on X's own node: its U-turn and X -> X self edges.
        for f in lists[x as usize].iter().filter(|f| f.to / 2 != x / 2) {
            if let Some((b, _)) = best
                && (f.to != b.to || f.closed != b.closed)
            {
                fail = true;
                break;
            }
            let c = e.cost + f.cost;
            if best.is_none_or(|(_, bc)| c < bc) {
                best = Some((*f, c));
            }
        }
        match best {
            Some((f, c)) if !fail => merged.push(REdge { to: f.to, cost: c, dist: e.dist + f.dist, ferry: e.ferry + f.ferry, closed: f.closed }),
            _ => kept.push(e),
        }
    }
    // Merged edges sorted by target, only the cheapest per target (the first on equal cost).
    merged.sort_by_key(|e| e.to);
    let mut out = kept;
    let mut i = 0;
    while i < merged.len() {
        let mut j = i;
        let mut b = merged[i];
        while j < merged.len() && merged[j].to == merged[i].to {
            if merged[j].cost < b.cost {
                b = merged[j];
            }
            j += 1;
        }
        out.push(b);
        i = j;
    }
    lists[v as usize] = out;
}

/// The two-run depth-first reduction (gps-complete 9.3) of 9.3b on `lists` (in place), from the protected states in order.
pub fn reduce(lists: &mut [Vec<REdge>], protected: &[u32]) {
    let mut is_prot = vec![false; lists.len()];
    for &p in protected {
        if let Some(x) = is_prot.get_mut(p as usize) {
            *x = true;
        }
    }
    let mut visited = vec![false; lists.len()];
    let mut stack: Vec<u32> = Vec::new();
    for _run in 0..2 {
        visited.iter_mut().for_each(|v| *v = false);
        for &p in protected {
            if p as usize >= lists.len() || visited[p as usize] {
                continue;
            }
            stack.push(p);
            while let Some(&v) = stack.last() {
                if visited[v as usize] {
                    stack.pop();
                    merge(lists, &is_prot, v);
                    continue;
                }
                visited[v as usize] = true;
                let before = stack.len();
                for e in &lists[v as usize] {
                    if e.to != other(v) && !visited[e.to as usize] {
                        stack.push(e.to);
                    }
                }
                if stack.len() == before && lists[v as usize].iter().any(|e| e.to == other(v)) && !visited[other(v) as usize] {
                    stack.push(other(v));
                }
            }
        }
    }
}

/// The flood graph for `protected` (both states of every company node, in navcache company order).
pub fn flood_graph(g: &GpsGraph, protected: &[u32]) -> FloodGraph {
    let mut lists = copy(g);
    reduce(&mut lists, protected);
    FloodGraph::of_lists(lists)
}

/// Protected states of 9.3b step 1: both direction states of each node, in order.
pub fn protected_of(nodes: impl IntoIterator<Item = u32>) -> Vec<u32> {
    nodes.into_iter().flat_map(GpsGraph::states_of).collect()
}

/// Per-flood scratch.
#[derive(Default)]
pub struct Scratch {
    cost: Vec<f32>,
    pred: Vec<u32>,
    dist: Vec<f32>,
    ferry: Vec<f32>,
    closed: Vec<bool>,
    pos: Vec<u32>,
    touched: Vec<u32>,
    heap: Heap,
}

impl Scratch {
    fn fit(&mut self, n: usize) {
        if self.cost.len() != n {
            self.cost = vec![f32::INFINITY; n];
            self.pred = vec![NONE; n];
            self.dist = vec![0.0; n];
            self.ferry = vec![0.0; n];
            self.closed = vec![false; n];
            self.pos = vec![NONE; n];
            self.touched.clear();
        }
        for &s in &self.touched {
            let s = s as usize;
            self.cost[s] = f32::INFINITY;
            self.pred[s] = NONE;
            self.closed[s] = false;
            self.pos[s] = NONE;
        }
        self.touched.clear();
        self.heap.items.clear();
    }
}

/// Offer km (gps-complete 9): the integer part of the f32 product (d - ferry) x 0.001, at least 1 (9).
pub fn km(dist: f32, ferry: f32) -> u32 {
    (((dist - ferry) * 0.001f32).trunc() as u32).max(1)
}

/// The flood of 9 from both states of `source` node; km to each target node (`None`: not reached).
pub fn flood(fg: &FloodGraph, source: u32, targets: &[u32], sc: &mut Scratch) -> Vec<Option<u32>> {
    flood_metres(fg, source, targets, sc).into_iter().map(|m| m.map(|(d, fe)| km(d, fe))).collect()
}

/// The flood of 9: per target node the path's f32 entry-distance sum and its ferry part (`None`: not reached).
pub fn flood_metres(fg: &FloodGraph, source: u32, targets: &[u32], sc: &mut Scratch) -> Vec<Option<(f32, f32)>> {
    let n = fg.states();
    sc.fit(n);
    for s in GpsGraph::states_of(source) {
        if (s as usize) < n && sc.cost[s as usize] == f32::INFINITY {
            sc.cost[s as usize] = 0.0;
            sc.touched.push(s);
            let Scratch { heap, cost, pos, .. } = sc;
            heap.push(s, cost, pos);
        }
    }
    // Target states still open; the flood stops when every one is settled.
    let mut want = vec![false; n];
    let mut left = 0usize;
    for &t in targets {
        for s in GpsGraph::states_of(t) {
            if (s as usize) < n && !want[s as usize] {
                want[s as usize] = true;
                left += 1;
            }
        }
    }
    while left > 0 {
        let Some(s) = ({
            let Scratch { heap, cost, pos, .. } = sc;
            heap.pop(cost, pos)
        }) else {
            break;
        };
        sc.closed[s as usize] = true;
        if want[s as usize] {
            left -= 1;
        }
        let cs = sc.cost[s as usize];
        for e in fg.from(s) {
            let t = e.to as usize;
            if sc.closed[t] || e.closed & 1 != 0 {
                continue;
            }
            let nc = e.cost + cs;
            if nc < sc.cost[t] {
                if sc.cost[t] == f32::INFINITY {
                    sc.touched.push(e.to);
                }
                sc.cost[t] = nc;
                sc.pred[t] = s;
                sc.dist[t] = e.dist;
                sc.ferry[t] = e.ferry;
                let Scratch { heap, cost, pos, .. } = sc;
                if pos[t] != NONE {
                    heap.decrease(e.to, cost, pos);
                } else {
                    heap.push(e.to, cost, pos);
                }
            }
        }
    }
    targets
        .iter()
        .map(|&t| {
            let [f, b] = GpsGraph::states_of(t);
            let (cf, cb) = (sc.cost.get(f as usize).copied().unwrap_or(f32::INFINITY), sc.cost.get(b as usize).copied().unwrap_or(f32::INFINITY));
            if cf == f32::INFINITY && cb == f32::INFINITY {
                return None;
            }
            let mut s = if cb < cf { b } else { f };
            let (mut d, mut fe) = (0.0f32, 0.0f32);
            while sc.pred[s as usize] != NONE {
                d += sc.dist[s as usize];
                fe += sc.ferry[s as usize];
                s = sc.pred[s as usize];
            }
            Some((d, fe))
        })
        .collect()
}

/// A navcache file (5): per source company uid, its (target company uid, km, ferry index) rows.
#[derive(Debug, Default)]
pub struct NavCache {
    pub sources: Vec<(u64, Vec<(u64, u16, u16)>)>,
}

/// Reads a `.navcache` file: "NAVC", version 3, 32-byte digest, a u32-counted table of 6-byte records, the
/// u32 source count, then per source: uid u64, type u32 (6), count u32 and 12-byte rows (target uid u64, km
/// u16, ferry index u16), then a u32 0. The whole file must be consumed.
pub fn read_navcache(b: &[u8]) -> Option<NavCache> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let u64_at = |at: usize| Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?));
    let u16_at = |at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?));
    if b.get(..4)? != b"NAVC" || u32_at(4)? != 3 {
        return None;
    }
    let mut at = 0x28;
    let k = u32_at(at)? as usize;
    at += 4 + k * 6;
    let n = u32_at(at)? as usize;
    at += 4;
    let mut out = NavCache { sources: Vec::with_capacity(n) };
    for _ in 0..n {
        let (uid, count) = (u64_at(at)?, u32_at(at + 12)? as usize);
        at += 16;
        let mut rows = Vec::with_capacity(count);
        for _ in 0..count {
            rows.push((u64_at(at)?, u16_at(at + 8)?, u16_at(at + 10)?));
            at += 12;
        }
        out.sources.push((uid, rows));
    }
    // A trailing u32 follows the company sources (0 in stock `usa`, which has no bus stops: read as a second, empty table).
    (at + 4 == b.len() && u32_at(at)? == 0).then_some(out)
}

/// The entry distances along the path the last [`flood_metres`] call found to `target` node, target end first
/// (diagnostics: the order of the f32 sum).
pub fn path_entries(sc: &Scratch, target: u32) -> Vec<(u32, f32, f32)> {
    let [f, b] = GpsGraph::states_of(target);
    let (cf, cb) = (sc.cost.get(f as usize).copied().unwrap_or(f32::INFINITY), sc.cost.get(b as usize).copied().unwrap_or(f32::INFINITY));
    let mut s = if cb < cf { b } else { f };
    let mut out = Vec::new();
    while sc.pred.get(s as usize).is_some_and(|&p| p != NONE) {
        out.push((s, sc.dist[s as usize], sc.ferry[s as usize]));
        s = sc.pred[s as usize];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(to: u32, cost: f32, dist: f32, closed: u8) -> REdge {
        REdge { to, cost, dist, ferry: 0.0, closed }
    }

    #[test]
    fn s9_km_is_trunc_of_f32_product_at_least_1() {
        // gps-complete 11.5 (offers: km is the truncated f32 sum of section 9), 9.3
        // 9 worked rows: Glendive 389,165.01 -> 389, Barstow 328,926.19 -> 328.
        assert_eq!(km(389_165.01, 0.0), 389);
        assert_eq!(km(328_926.2, 0.0), 328);
        assert_eq!(km(400.0, 0.0), 1, "at least 1");
        // Ferry metres are counted and subtracted again.
        assert_eq!(km(17_067.3 + 3_000.0, 3_000.0), 17);
        // f32 product: 2,999.9999 x 0.001 rounds to 3.0 in f32 (trunc of the f64 product would give 2).
        assert_eq!(((2_999.999_8f32 * 0.001f32).trunc()) as u32, 3);
        assert_eq!(km(2_999.999_8, 0.0), 3);
    }

    /// Chain s0 -> 2 -> 4 -> 6 (protected 0, 6): states 2 and 4 have one non-U-turn exit each.
    fn chain() -> Vec<Vec<REdge>> {
        let mut l = vec![Vec::new(); 8];
        l[0] = vec![e(2, 1.0, 10.0, 0)];
        l[2] = vec![e(4, 2.0, 20.0, 0), e(3, 400_000.0, 0.0, 0)];
        l[4] = vec![e(6, 3.0, 30.0, 1), e(5, 400_000.0, 0.0, 0)];
        l
    }

    #[test]
    fn s9_3b_chain_merges_into_one_edge_with_the_last_edges_closed_byte() {
        // gps-complete 9.3 (offer-km gaps closed: chain merge)
        let mut l = chain();
        reduce(&mut l, &[0, 1, 6, 7]);
        assert_eq!(l[0], vec![e(6, 6.0, 60.0, 1)], "cost and entry distance summed, byte of the X -> Y edge");
        // The middle closure is dropped: a byte on 2 -> 4 alone is lost when 4 -> 6 is open.
        let mut l = chain();
        l[2][0].closed = 1;
        l[4][0].closed = 0;
        reduce(&mut l, &[0, 1, 6, 7]);
        assert_eq!(l[0], vec![e(6, 6.0, 60.0, 0)]);
    }

    #[test]
    fn s9_3b_protected_states_are_never_bypassed() {
        let mut l = chain();
        reduce(&mut l, &[0, 1, 4, 5, 6, 7]);
        assert_eq!(l[0], vec![e(4, 3.0, 30.0, 0)], "the chain stops at the protected state 4");
    }

    #[test]
    fn s9_3b_two_targets_or_two_bytes_stop_the_chain() {
        let mut l = vec![Vec::new(); 10];
        l[0] = vec![e(2, 1.0, 1.0, 0)];
        l[2] = vec![e(4, 1.0, 1.0, 0), e(6, 1.0, 1.0, 0)];
        reduce(&mut l, &[0, 1, 4, 5, 6, 7]);
        assert_eq!(l[0], vec![e(2, 1.0, 1.0, 0)], "two targets");
        let mut l = vec![Vec::new(); 10];
        l[0] = vec![e(2, 1.0, 1.0, 0)];
        l[2] = vec![e(4, 1.0, 1.0, 0), e(4, 0.5, 1.0, 6)];
        reduce(&mut l, &[0, 1, 4, 5]);
        assert_eq!(l[0], vec![e(2, 1.0, 1.0, 0)], "same target, two bytes");
        let mut l = vec![Vec::new(); 10];
        l[0] = vec![e(2, 1.0, 1.0, 0)];
        l[2] = vec![e(4, 2.0, 7.0, 0), e(4, 1.5, 9.0, 0)];
        reduce(&mut l, &[0, 1, 4, 5]);
        assert_eq!(l[0], vec![e(4, 2.5, 10.0, 0)], "same target, same byte: the cheaper X -> Y edge");
    }

    #[test]
    fn s9_3b_edges_on_the_own_node_are_kept_on_v_and_skipped_on_x() {
        // X = 2 has a self edge and its U-turn besides 2 -> 4: both are skipped, so 0 -> 2 merges to 0 -> 4.
        let mut l = vec![Vec::new(); 10];
        l[0] = vec![e(2, 1.0, 1.0, 0), e(0, 0.5, 0.5, 0)];
        l[2] = vec![e(2, 0.1, 0.1, 3), e(3, 0.2, 0.2, 0), e(4, 1.0, 1.0, 0)];
        reduce(&mut l, &[0, 1, 4, 5]);
        assert_eq!(l[0], vec![e(0, 0.5, 0.5, 0), e(4, 2.0, 2.0, 0)], "V -> V kept; X's same-node edges skipped");
    }

    #[test]
    fn s9_3b_kept_edges_first_then_merged_by_target_cheapest_only() {
        let mut l = vec![Vec::new(); 12];
        // From 0: to 8 (protected, kept), to 2 (-> 6) and to 4 (-> 6): two merges to 6, the cheaper stays.
        l[0] = vec![e(4, 5.0, 1.0, 0), e(8, 1.0, 1.0, 0), e(2, 1.0, 1.0, 0)];
        l[2] = vec![e(6, 1.0, 1.0, 0)];
        l[4] = vec![e(6, 1.0, 1.0, 0)];
        reduce(&mut l, &[0, 1, 6, 7, 8, 9]);
        assert_eq!(l[0], vec![e(8, 1.0, 1.0, 0), e(6, 2.0, 2.0, 0)]);
    }

    fn fg(l: Vec<Vec<REdge>>) -> FloodGraph {
        FloodGraph::of_lists(l)
    }

    #[test]
    fn s9_flood_uses_u_turns_skips_truck_closed_edges_and_sums_from_the_target() {
        // Node 0 (states 0, 1) is a dead end forward: only its U-turn leaves state 0 to state 1, then 1 -> node 1.
        let mut l = vec![Vec::new(); 6];
        l[0] = vec![e(1, 400_000.0, 0.0, 0)];
        l[1] = vec![e(2, 10.0, 1_500.0, 0), e(4, 1.0, 9_000.0, 1)];
        l[2] = vec![e(4, 10.0, 700.0, 0)];
        let g = fg(l);
        let mut sc = Scratch::default();
        assert_eq!(flood(&g, 0, &[1, 2], &mut sc), vec![Some(1), Some(2)], "1,500 m -> 1 km; closed shortcut skipped: 2,200 m");
    }

    #[test]
    fn s9_target_takes_the_cheaper_state_forward_on_a_tie() {
        let mut l = vec![Vec::new(); 4];
        l[0] = vec![e(2, 5.0, 3_000.0, 0), e(3, 5.0, 7_000.0, 0)];
        let mut sc = Scratch::default();
        assert_eq!(flood(&fg(l.clone()), 0, &[1], &mut sc), vec![Some(3)], "tie: forward state 2");
        l[0][1].cost = 4.0;
        assert_eq!(flood(&fg(l), 0, &[1], &mut sc), vec![Some(7)], "backward state cheaper");
    }

    #[test]
    fn s9_queued_state_updates_only_on_strictly_lower_cost() {
        let mut l = vec![Vec::new(); 6];
        l[0] = vec![e(2, 1.0, 1_000.0, 0), e(4, 1.0, 5_000.0, 0)];
        l[2] = vec![e(4, 0.0, 9_000.0, 0)];
        // State 4 is reached at cost 1 from 0 first; 2 -> 4 also gives 1: not strictly lower, kept.
        let mut sc = Scratch::default();
        assert_eq!(flood(&fg(l), 0, &[2], &mut sc), vec![Some(5)]);
    }

    // gps-complete 5.
    #[test]
    fn s5_navcache_file_layout() {
        let mut b = b"NAVC".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend([0u8; 32]);
        b.extend(1u32.to_le_bytes());
        b.extend([0u8; 6]);
        b.extend(1u32.to_le_bytes());
        b.extend(0x4FC2_6389_F312_0001u64.to_le_bytes());
        b.extend(6u32.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend(0x65E2_5A49_4085_4420u64.to_le_bytes());
        b.extend(8u16.to_le_bytes());
        b.extend(0xFFFFu16.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        let c = read_navcache(&b).unwrap();
        assert_eq!(c.sources, vec![(0x4FC2_6389_F312_0001, vec![(0x65E2_5A49_4085_4420, 8, 0xFFFF)])]);
        b.push(0);
        assert!(read_navcache(&b).is_none(), "trailing bytes");
    }
}
