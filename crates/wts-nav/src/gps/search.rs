//! Search (spec `gps-complete.md` 5): A* over states with the stock heap rules, and the navcache flood.
//!
//! Open list: a binary min-heap keyed by f with no secondary key. Push and decrease-key sift up while the
//! parent is strictly greater; pop sifts down taking the right child only when strictly smaller and
//! stops when the key is ≤ the child. Relaxation needs a strictly lower g; a closed state is not
//! reopened; the search stops when a target state is popped. Values are `f32` like the stored costs.

use super::{GEdge, GpsGraph, NONE, ekind, vehicle};

/// The heap of section 5 over state ids, keyed by an external `f32` array.
#[derive(Default)]
pub struct Heap {
    pub items: Vec<u32>,
}

impl Heap {
    fn sift_up(&mut self, mut i: usize, key: &[f32], pos: &mut [u32]) {
        while i > 0 {
            let parent = (i - 1) / 2;
            if key[self.items[parent] as usize] > key[self.items[i] as usize] {
                self.items.swap(parent, i);
                pos[self.items[i] as usize] = i as u32;
                pos[self.items[parent] as usize] = parent as u32;
                i = parent;
            } else {
                break;
            }
        }
    }

    fn sift_down(&mut self, mut i: usize, key: &[f32], pos: &mut [u32]) {
        let n = self.items.len();
        loop {
            let l = 2 * i + 1;
            if l >= n {
                break;
            }
            let r = l + 1;
            let c = if r < n && key[self.items[r] as usize] < key[self.items[l] as usize] { r } else { l };
            if key[self.items[i] as usize] <= key[self.items[c] as usize] {
                break;
            }
            self.items.swap(i, c);
            pos[self.items[i] as usize] = i as u32;
            pos[self.items[c] as usize] = c as u32;
            i = c;
        }
    }

    pub fn push(&mut self, s: u32, key: &[f32], pos: &mut [u32]) {
        self.items.push(s);
        let i = self.items.len() - 1;
        pos[s as usize] = i as u32;
        self.sift_up(i, key, pos);
    }

    /// After `key[s]` decreased.
    pub fn decrease(&mut self, s: u32, key: &[f32], pos: &mut [u32]) {
        self.sift_up(pos[s as usize] as usize, key, pos);
    }

    pub fn pop(&mut self, key: &[f32], pos: &mut [u32]) -> Option<u32> {
        let top = *self.items.first()?;
        let last = self.items.pop()?;
        if !self.items.is_empty() {
            self.items[0] = last;
            pos[last as usize] = 0;
            self.sift_down(0, key, pos);
        }
        pos[top as usize] = NONE;
        Some(top)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

const NEW: u8 = 0;
const OPEN: u8 = 1;
const CLOSED: u8 = 2;

/// Per-search arrays, reused between searches.
#[derive(Default)]
pub struct SearchScratch {
    g: Vec<f32>,
    f: Vec<f32>,
    parent: Vec<u32>,
    pos: Vec<u32>,
    state: Vec<u8>,
    dist: Vec<f64>,
    touched: Vec<u32>,
    heap: Heap,
}

impl SearchScratch {
    pub fn new(states: usize) -> SearchScratch {
        let mut s = SearchScratch::default();
        s.fit(states);
        s
    }

    fn fit(&mut self, states: usize) {
        if self.g.len() != states {
            self.g = vec![f32::INFINITY; states];
            self.f = vec![f32::INFINITY; states];
            self.parent = vec![NONE; states];
            self.pos = vec![NONE; states];
            self.state = vec![NEW; states];
            self.dist = vec![0.0; states];
            self.touched.clear();
        }
    }

    fn reset(&mut self) {
        for &s in &self.touched {
            let s = s as usize;
            self.g[s] = f32::INFINITY;
            self.f[s] = f32::INFINITY;
            self.parent[s] = NONE;
            self.pos[s] = NONE;
            self.state[s] = NEW;
            self.dist[s] = 0.0;
        }
        self.touched.clear();
        self.heap.items.clear();
    }

    fn touch(&mut self, s: u32) {
        if self.state[s as usize] == NEW && self.g[s as usize] == f32::INFINITY {
            self.touched.push(s);
        }
    }
}

/// A found path.
#[derive(Debug, Clone)]
pub struct GPath {
    pub edges: Vec<GEdge>,
    /// Search cost at the target (the f32 g).
    pub cost: f64,
    pub pops: usize,
}

impl GPath {
    /// Σ entry distance.
    pub fn distance(&self) -> f64 {
        self.edges.iter().map(|e| e.dist).sum()
    }
    /// Σ entry time.
    pub fn time(&self) -> f64 {
        self.edges.iter().map(|e| e.time).sum()
    }
}

/// Cost of taking `e` in a live search (truck): × the prohibited-vehicle factor on an edge closed to
/// trucks (route-advisor 10.3, spec 4).
fn live_cost(g: &GpsGraph, e: &GEdge) -> f32 {
    if e.closed & (1 << vehicle::TRUCK) != 0 { e.cost * g.params.prohibited } else { e.cost }
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A* (spec 5). `starts` and `targets` are states. h = straight 3D distance in metres to the nearest
/// target node.
pub fn astar(g: &GpsGraph, starts: &[u32], targets: &[u32], sc: &mut SearchScratch) -> Option<GPath> {
    sc.fit(g.states());
    sc.reset();
    let goal_pos: Vec<[f64; 3]> = targets.iter().map(|&t| g.node_pos(GpsGraph::node_of(t))).collect();
    let h = |s: u32| -> f32 {
        let p = g.node_pos(GpsGraph::node_of(s));
        goal_pos.iter().map(|&q| dist3(p, q)).fold(f64::INFINITY, f64::min) as f32
    };
    let is_target = |s: u32| targets.contains(&s);
    for &s in starts {
        if (s as usize) >= g.states() || sc.state[s as usize] != NEW {
            continue;
        }
        sc.touch(s);
        sc.g[s as usize] = 0.0;
        sc.f[s as usize] = h(s);
        sc.state[s as usize] = OPEN;
        let SearchScratch { heap, f, pos, .. } = sc;
        heap.push(s, f, pos);
    }
    let mut pops = 0usize;
    loop {
        let s = {
            let SearchScratch { heap, f, pos, .. } = sc;
            heap.pop(f, pos)?
        };
        pops += 1;
        sc.state[s as usize] = CLOSED;
        if is_target(s) {
            let mut edges = Vec::new();
            let mut at = s;
            while sc.parent[at as usize] != NONE {
                let e = &g.edges[sc.parent[at as usize] as usize];
                edges.push(e.clone());
                at = e.from;
            }
            edges.reverse();
            return Some(GPath { edges, cost: f64::from(sc.g[s as usize]), pops });
        }
        let gs = sc.g[s as usize];
        let base = g.edge_base(s);
        for (k, e) in g.edges_from(s).iter().enumerate() {
            let t = e.to as usize;
            if sc.state[t] == CLOSED {
                continue;
            }
            let ng = gs + live_cost(g, e);
            if ng < sc.g[t] {
                sc.touch(e.to);
                sc.g[t] = ng;
                sc.f[t] = ng + h(e.to);
                sc.parent[t] = base + k as u32;
                let SearchScratch { heap, f, pos, state, .. } = sc;
                if state[t] == OPEN {
                    heap.decrease(e.to, f, pos);
                } else {
                    state[t] = OPEN;
                    heap.push(e.to, f, pos);
                }
            }
        }
    }
}

/// Navcache flood (spec 5, 9): plain Dijkstra in mode 0 from both states of every source node; no
/// U-turns (no reversal through the same item), edges closed to trucks skipped. For each target node
/// the km of the cheapest arrival: trunc((Σ entry distance − ferry crossings) / 1000), minimum 1.
pub fn flood_km(g: &GpsGraph, sources: &[u32], targets: &[u32]) -> Vec<Option<u32>> {
    let mut sc = SearchScratch::new(g.states());
    flood(g, sources, targets, &mut sc).into_iter().map(|d| d.map(|m| ((m / 1000.0).trunc() as u32).max(1))).collect()
}

/// The flood itself: Σ entry distance without ferry crossings, per target node.
pub fn flood(g: &GpsGraph, sources: &[u32], targets: &[u32], sc: &mut SearchScratch) -> Vec<Option<f64>> {
    sc.fit(g.states());
    sc.reset();
    let mut out: Vec<Option<f64>> = vec![None; targets.len()];
    let mut left = targets.len();
    for &n in sources {
        for s in GpsGraph::states_of(n) {
            if (s as usize) >= g.states() || sc.state[s as usize] != NEW {
                continue;
            }
            sc.touch(s);
            sc.g[s as usize] = 0.0;
            sc.f[s as usize] = 0.0;
            sc.state[s as usize] = OPEN;
            let SearchScratch { heap, f, pos, .. } = sc;
            heap.push(s, f, pos);
        }
    }
    while left > 0 {
        let s = {
            let SearchScratch { heap, f, pos, .. } = sc;
            match heap.pop(f, pos) {
                Some(s) => s,
                None => break,
            }
        };
        sc.state[s as usize] = CLOSED;
        let node = GpsGraph::node_of(s);
        for (i, &t) in targets.iter().enumerate() {
            if t == node && out[i].is_none() {
                out[i] = Some(sc.dist[s as usize]);
                left -= 1;
            }
        }
        let gs = sc.g[s as usize];
        let ds = sc.dist[s as usize];
        for e in g.edges_from(s) {
            if e.kind == ekind::UTURN || e.closed & (1 << vehicle::TRUCK) != 0 {
                continue;
            }
            let t = e.to as usize;
            if sc.state[t] == CLOSED {
                continue;
            }
            let ng = gs + e.cost;
            if ng < sc.g[t] {
                sc.touch(e.to);
                sc.g[t] = ng;
                sc.f[t] = ng;
                sc.dist[t] = ds + if e.ferry { 0.0 } else { e.dist };
                let SearchScratch { heap, f, pos, state, .. } = sc;
                if state[t] == OPEN {
                    heap.decrease(e.to, f, pos);
                } else {
                    state[t] = OPEN;
                    heap.push(e.to, f, pos);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s5_heap_ties_pop_by_array_position() {
        let key = vec![5.0f32; 8];
        let mut pos = vec![NONE; 8];
        let mut h = Heap::default();
        for s in [3u32, 1, 6, 0, 7] {
            h.push(s, &key, &mut pos);
        }
        // Equal keys never move on push (strictly greater parent needed), so the array is the push order
        // and pops take the root, then refill from the last element.
        assert_eq!(h.pop(&key, &mut pos), Some(3));
        assert_eq!(h.pop(&key, &mut pos), Some(7), "the last element moved to the root stays: key <= children");
    }

    #[test]
    fn s5_heap_ties_pop_in_push_order() {
        let key = vec![11_805.58f32; 2];
        let mut pos = vec![NONE; 2];
        let mut h = Heap::default();
        h.push(0, &key, &mut pos);
        h.push(1, &key, &mut pos);
        assert_eq!(h.pop(&key, &mut pos), Some(0));
        assert_eq!(h.pop(&key, &mut pos), Some(1));
    }

    #[test]
    fn s5_heap_sift_down_takes_right_only_when_strictly_smaller() {
        // root 9, left 2, right 2 → left goes up.
        let key = vec![9.0f32, 2.0, 2.0, 1.0];
        let mut pos = vec![NONE; 4];
        let mut h = Heap { items: vec![3, 1, 2, 0] };
        for (i, &s) in h.items.iter().enumerate() {
            pos[s as usize] = i as u32;
        }
        assert_eq!(h.pop(&key, &mut pos), Some(3));
        assert_eq!(h.items, vec![1, 0, 2]);
        let key2 = vec![9.0f32, 2.0, 1.5, 1.0];
        let mut h = Heap { items: vec![3, 1, 2, 0] };
        assert_eq!(h.pop(&key2, &mut pos), Some(3));
        assert_eq!(h.items, vec![2, 1, 0], "right strictly smaller");
    }

    #[test]
    fn s5_heap_orders_by_key() {
        let key = vec![4.0f32, 1.0, 3.0, 2.0, 0.5];
        let mut pos = vec![NONE; 5];
        let mut h = Heap::default();
        for s in 0..5 {
            h.push(s, &key, &mut pos);
        }
        let mut out = Vec::new();
        while let Some(s) = h.pop(&key, &mut pos) {
            out.push(s);
        }
        assert_eq!(out, vec![4, 1, 3, 2, 0]);
    }

    #[test]
    fn s5_heap_decrease_key_sifts_up() {
        let mut key = vec![4.0f32, 3.0, 2.0];
        let mut pos = vec![NONE; 3];
        let mut h = Heap::default();
        for s in 0..3 {
            h.push(s, &key, &mut pos);
        }
        key[0] = 1.0;
        h.decrease(0, &key, &mut pos);
        assert_eq!(h.pop(&key, &mut pos), Some(0));
    }
}
