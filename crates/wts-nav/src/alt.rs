//! Landmark lower bounds for the route search.
//!
//! The method is ALT (A*, landmarks, triangle inequality) from Goldberg and
//! Harrelson, "Computing the Shortest Path: A* Search Meets Graph Theory"
//! (SODA 2005): keep the exact distance from every edge to a few landmark
//! edges and back, and the triangle inequality turns those into a lower bound
//! on the distance between any two edges. Landmarks sit on the rim of the
//! main network, one per compass direction.
//!
//! All distances run between edge starts and use the route search's costs.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::ops::Range;

use crate::query::LANE_CHANGE_COST;
use crate::{Graph, eflag, link};

pub const LANDMARKS: usize = 8;
/// Numbers kept per edge: the distance to each landmark, then from each.
pub const WIDTH: usize = LANDMARKS * 2;

/// Distance from `source` to every edge (`forward`), or from every edge to
/// `source`, over the links `range` and `adjacent` describe.
fn search(g: &Graph, adjacent: &[u32], range: &(dyn Fn(usize) -> Range<usize> + Sync), source: u32, forward: bool) -> Vec<f32> {
    let mut dist = vec![f32::INFINITY; g.edges.len()];
    // The bits of floats that are not negative sort like the floats.
    let mut heap: BinaryHeap<Reverse<(u32, u32)>> = BinaryHeap::new();
    dist[source as usize] = 0.0;
    heap.push(Reverse((0, source)));
    while let Some(Reverse((bits, e))) = heap.pop() {
        let d = f32::from_bits(bits);
        if d > dist[e as usize] {
            continue;
        }
        for &v in &adjacent[range(e as usize)] {
            let t = link::edge(v);
            let tail = if forward { e } else { t };
            let step = if link::kind(v) == link::CONTINUE { g.edges[tail as usize].length.max(0.0) } else { LANE_CHANGE_COST };
            let nd = d + step;
            if nd < dist[t as usize] {
                dist[t as usize] = nd;
                heap.push(Reverse((nd.to_bits(), t)));
            }
        }
    }
    dist
}

/// Picks the landmarks and fills [`Graph::alt`]. Returns the landmark edges.
pub fn build(g: &mut Graph) -> Vec<u32> {
    wts_trace::zone!("nav landmarks");
    let n = g.edges.len();
    g.alt = Default::default();
    let main: Vec<u32> = (0..n as u32).filter(|&e| g.edges[e as usize].flags & eflag::MAIN != 0).collect();
    if main.is_empty() {
        return Vec::new();
    }
    let starts: Vec<[f64; 2]> = main.iter().map(|&e| g.point(e, 0)).map(|p| [p[0], p[2]]).collect();
    let center = starts.iter().fold([0.0; 2], |a, p| [a[0] + p[0] / starts.len() as f64, a[1] + p[1] / starts.len() as f64]);
    let landmarks: Vec<u32> = (0..LANDMARKS)
        .map(|k| {
            let (sin, cos) = (k as f64 * std::f64::consts::TAU / LANDMARKS as f64).sin_cos();
            let reach = |p: &[f64; 2]| (p[0] - center[0]) * cos + (p[1] - center[1]) * sin;
            let best = (0..main.len()).max_by(|&a, &b| reach(&starts[a]).total_cmp(&reach(&starts[b]))).unwrap_or(0);
            main[best]
        })
        .collect();

    // Links by their target, for the searches that run backward.
    let mut pred_start = vec![0u32; n + 1];
    for &v in &g.succ {
        pred_start[link::edge(v) as usize + 1] += 1;
    }
    for i in 0..n {
        pred_start[i + 1] += pred_start[i];
    }
    let mut cursor = pred_start.clone();
    let mut pred = vec![0u32; g.succ.len()];
    for e in 0..n as u32 {
        for &v in g.successors(e) {
            let slot = &mut cursor[link::edge(v) as usize];
            pred[*slot as usize] = link::kind(v) << link::SHIFT | e;
            *slot += 1;
        }
    }

    let shared: &Graph = g;
    let forward_range = |e: usize| {
        let edge = &shared.edges[e];
        edge.succ_start as usize..edge.succ_start as usize + usize::from(edge.succ_count)
    };
    let backward_range = |e: usize| pred_start[e] as usize..pred_start[e + 1] as usize;
    let (pred_ref, backward_ref, forward_ref) = (&pred[..], &backward_range, &forward_range);
    let tables: Vec<Vec<f32>> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(WIDTH);
        for &l in &landmarks {
            handles.push(scope.spawn(move || search(shared, pred_ref, backward_ref, l, false)));
        }
        for &l in &landmarks {
            handles.push(scope.spawn(move || search(shared, &shared.succ, forward_ref, l, true)));
        }
        handles.into_iter().map(|h| h.join().expect("landmark search")).collect()
    });
    let mut alt = vec![0.0f32; n * WIDTH];
    for (column, table) in tables.iter().enumerate() {
        for (e, &d) in table.iter().enumerate() {
            alt[e * WIDTH + column] = d;
        }
    }
    g.alt = alt.into();
    landmarks
}

/// Lower bound on the route cost from the start of edge `e` to the start of
/// the edge whose row is `goal`. Infinite when no route can exist.
#[inline]
pub fn bound(alt: &[f32], e: usize, goal: &[f32; WIDTH]) -> f32 {
    let row = &alt[e * WIDTH..e * WIDTH + WIDTH];
    let mut h = 0.0f32;
    for l in 0..LANDMARKS {
        // `max` drops the not-a-number an unreachable pair gives.
        h = h.max(row[l] - goal[l]).max(goal[LANDMARKS + l] - row[LANDMARKS + l]);
    }
    h
}
