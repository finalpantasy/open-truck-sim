//! Search (spec `gps-complete.md` 5): A* over states with the stock heap rules; the navcache flood is in `navcache`.
//!
//! Open list: a binary min-heap keyed by f with no secondary key. Push and decrease-key sift up while the
//! parent is strictly greater; pop sifts down taking the right child only when strictly smaller and
//! stops when the key is ≤ the child. Relaxation needs a strictly lower g; a closed state is not
//! reopened; the search stops when a target state is popped. Values are `f32` like the stored costs.

use super::{GEdge, GpsGraph, NONE, vehicle};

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
    astar_avoid(g, starts, targets, &[], sc)
}

/// [`astar`] with avoid pins (gps-complete 3.2 and 5; route-advisor 11.2): each pinned state is closed to the search,
/// so no route enters or expands it, whatever the detour cost; a pin equal to a start state or a target is dropped
/// (an avoid pin never blocks a start state). A pin on the only way gives `None`.
pub fn astar_avoid(g: &GpsGraph, starts: &[u32], targets: &[u32], avoid: &[u32], sc: &mut SearchScratch) -> Option<GPath> {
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
            if sc.state[t] == CLOSED || (!avoid.is_empty() && avoid.contains(&e.to) && !starts.contains(&e.to) && !is_target(e.to)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s5_heap_ties_pop_by_array_position() {
        // gps-complete 13 (G5 heap ties)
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

#[cfg(test)]
mod avoid_tests {
    use super::super::toy::toy;
    use super::*;

    /// Diamond: 0 -> 1 -> 3 (cost 20 + 20), 0 -> 2 -> 3 (cost 50 + 50). States are node * 2.
    fn diamond() -> GpsGraph {
        let n = |x: f64, z: f64| ([x, 0.0, z], 0u32);
        toy(&[n(0.0, 0.0), n(50.0, 10.0), n(50.0, -40.0), n(100.0, 0.0)], &[(1, 0, 1), (2, 1, 3), (3, 0, 2), (4, 2, 3)], &[(0, 2, 0, 20.0), (2, 6, 1, 20.0), (0, 4, 2, 50.0), (4, 6, 3, 50.0)])
    }

    #[test]
    fn s5_avoid_pin_closes_a_state_whatever_the_detour() {
        // gps-complete 5, route-advisor 11.2: a pinned node's states are closed; the longer way is taken.
        let g = diamond();
        let mut sc = SearchScratch::new(g.states());
        let open = g.search_avoid(&[0], &[6], &[], &mut sc).unwrap();
        assert_eq!(open.cost, 40.0);
        let pinned = g.search_avoid(&[0], &[6], &[2], &mut sc).unwrap();
        assert_eq!(pinned.cost, 100.0, "detour through node 2");
        assert_eq!(pinned.edges.len(), 2);
    }

    #[test]
    fn s5_avoid_pin_on_the_only_way_gives_no_route() {
        // gps-complete 10 (edge cases: avoid pin on the only way is closed)
        let g = diamond();
        let mut sc = SearchScratch::new(g.states());
        assert!(g.search_avoid(&[0], &[6], &[2, 4], &mut sc).is_none());
    }

    #[test]
    fn s3_2_avoid_pin_never_blocks_a_start_state_or_a_target() {
        // gps-complete 10 (edge cases: an avoid pin at the start state is ignored)
        // gps-complete 3.2: "An avoid pin never blocks a start state"; route-advisor 11.2: pins equal to start or target are dropped.
        let g = diamond();
        let mut sc = SearchScratch::new(g.states());
        assert_eq!(g.search_avoid(&[0], &[6], &[0], &mut sc).unwrap().cost, 40.0);
        assert_eq!(g.search_avoid(&[0], &[6], &[6], &mut sc).unwrap().cost, 40.0);
    }
}
