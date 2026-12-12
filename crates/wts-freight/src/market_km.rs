//! Road km between yards for the offer generator (job-offers.md 3.10, job-offers-answers.md 11): one
//! search from each yard over the whole lane graph by the mode-0 ("Best", truck) cost of
//! [`crate::mode0`], summing each lane's length times the time compression of its map item
//! (3 where the item's first node is a city node, 19 elsewhere: `wts_nav::time_compression`).
//! km = floor(scaled metres / 1000), at least 1. Ferries are not in the lane graph, so no ferry
//! metres are taken off.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use wts_jobs::Jobs;
use wts_nav::query::Hit;
use wts_nav::{Graph, eflag, link};

use crate::offers::{arrive, leave};
use crate::sites::Site;

/// No road from one yard to the other.
pub const NONE: u32 = u32::MAX;
/// The trailer length the start lane is picked for (a 53 ft box; the place only moves the start a few metres).
const START_TRAILER_M: f32 = 16.2;
/// Bump the last byte when the search changes.
const MAGIC: &[u8; 8] = b"OTSKM\0\0\x0c";

/// km from every yard to every yard, a row a source.
pub struct KmTable {
    pub n: usize,
    pub km: Vec<u32>,
}

impl KmTable {
    pub fn get(&self, a: usize, b: usize) -> Option<u32> {
        let k = *self.km.get(a * self.n + b)?;
        (k != NONE).then_some(k)
    }

    /// Scaled road metres as the generator counts them: floor(m / 1000), at least 1.
    pub fn km_of(scaled_m: f64) -> u32 {
        ((scaled_m * 0.001).trunc() as u32).max(1)
    }
}

thread_local! {
    static SCRATCH: RefCell<(Vec<(f32, f32)>, BinaryHeap<Reverse<(u32, u32)>>)> = const { RefCell::new((Vec::new(), BinaryHeap::new())) };
}

/// Scaled metres (the sum of D = tc x L) along the cheapest route by `cost` (per edge: the search cost
/// and D, [`crate::mode0::costs`]) from `from` to every target lane position (`f64::INFINITY` where none
/// leads). D is summed as f32, as stock sums it (job-offers-answers.md 11.3).
pub fn scaled_from(graph: &Graph, cost: &[(f32, f32)], from: Hit, targets: &[Option<Hit>]) -> Vec<f64> {
    let part = |e: u32, s: f32| {
        let (c, d) = cost[e as usize];
        let f = if graph.edges[e as usize].length > 0.0 { s / graph.edges[e as usize].length } else { 0.0 };
        (c * f, d * f)
    };
    SCRATCH.with(|sc| {
        let (best, heap) = &mut *sc.borrow_mut();
        best.clear();
        best.resize(graph.edges.len(), (f32::INFINITY, 0.0));
        heap.clear();
        // Costs and lengths are kept from the start of `from`'s lane (costs never negative, so their f32
        // bits order as the numbers do); `off` is the part of it behind the truck.
        let off = part(from.edge, from.s);
        best[from.edge as usize] = (0.0, 0.0);
        heap.push(Reverse((0f32.to_bits(), from.edge)));
        while let Some(Reverse((bits, e))) = heap.pop() {
            let g = f32::from_bits(bits);
            let (have, len) = best[e as usize];
            if g > have {
                continue;
            }
            let edge = &graph.edges[e as usize];
            let (c, d) = cost[e as usize];
            for &v in &graph.succ[edge.succ_start as usize..edge.succ_start as usize + edge.succ_count as usize] {
                let t = link::edge(v);
                // A lane change is not a step of stock's item graph: no cost, no length.
                let (ng, nd) = if link::kind(v) == link::CONTINUE { (g + c, len + d) } else { (g, len) };
                if ng < best[t as usize].0 {
                    best[t as usize] = (ng, nd);
                    // A hidden or secret item is never driven through (job-offers-answers.md 11.4); a
                    // route may still end on one, as `Graph::route` lets it.
                    // Lanes closed to trucks are skipped the same way (11.2).
                    if graph.edges[t as usize].flags & (eflag::HIDDEN | eflag::TRUCK_CLOSED) == 0 {
                        heap.push(Reverse((ng.to_bits(), t)));
                    }
                }
            }
        }
        targets
            .iter()
            .map(|t| match t {
                Some(t) if t.edge == from.edge && t.s >= from.s => f64::from(part(t.edge, t.s).1 - off.1),
                Some(t) if best[t.edge as usize].0.is_finite() => f64::from(best[t.edge as usize].1 - off.1 + part(t.edge, t.s).1),
                _ => f64::INFINITY,
            })
            .collect()
    })
}

/// Where a source's search starts: the company's gate, not a place inside the yard (the stock search
/// starts at the company's node, job-offers-answers.md 11.2, and the yard's own roads are hidden from
/// the map, so a route from inside the yard would be blocked). The gate nearest the yard's first easy
/// unloading place (as route-advisor.md 10 picks the end gate), its lane out within 8 m; a yard
/// without such a gate starts at its load place ([`leave`]).
fn start(graph: &Graph, site: &Site) -> Option<Hit> {
    let place = site.spots.iter().find(|s| s.is_unload() && s.difficulty() == crate::sites::spot::EASY).map_or(site.position, |s| s.position);
    let away = |g: &[f64; 3]| (g[0] - place[0]).hypot(g[2] - place[2]);
    let gate = site.gates.iter().min_by(|a, b| away(a).total_cmp(&away(b)));
    gate.and_then(|g| graph.nearest_with(*g, 1.0, eflag::TO_MAIN).filter(|h| h.distance < 8.0)).or_else(|| leave(graph, site, START_TRAILER_M, 0).map(|l| l.0))
}

/// P of 11.7 (3) steps 1-2 and 11.9: the company item's node, moved to the company prefab's nearest
/// exit map point by 3D distance (the first in file order on a tie); a prefab with no exit point uses
/// its nearest map node with an item on both sides (the site's gates); with neither, P stays.
pub fn start_point(graph: &Graph, site: &Site) -> [f64; 3] {
    let p = site.position;
    let d2 = |q: &[f64; 3]| (0..3).map(|i| (q[i] - p[i]).powi(2)).sum::<f64>();
    let from = graph.exits.partition_point(|x| x.prefab < site.prefab);
    let exits = graph.exits[from..].iter().take_while(|x| x.prefab == site.prefab && site.prefab != 0).map(|x| &x.pos);
    // min_by keeps the first of equal elements.
    let nearest = |it: &mut dyn Iterator<Item = &[f64; 3]>| it.min_by(|a, b| d2(a).total_cmp(&d2(b))).copied();
    nearest(&mut exits.into_iter()).or_else(|| nearest(&mut site.gates.iter())).unwrap_or(p)
}

/// Half the side of the box a company record snaps in (job-offers-answers.md 11.7 (3) step 3).
const SNAP_BOX_M: f64 = 200.125;

/// The snap node of a company record (11.7 (3)): the nearest [`Graph::snap_nodes`] entry by 3D
/// distance in a box of 200 m (+0.125) around P (see [`start_point`]).
pub fn snap(graph: &Graph, site: &Site) -> Option<u32> {
    let p = start_point(graph, site);
    let inside = |q: &[f64; 3]| (0..3).all(|i| (q[i] - p[i]).abs() <= SNAP_BOX_M);
    let d2 = |q: &[f64; 3]| (0..3).map(|i| (q[i] - p[i]).powi(2)).sum::<f64>();
    graph.snap_nodes.iter().enumerate().filter(|(_, q)| inside(q)).min_by(|a, b| d2(a.1).total_cmp(&d2(b.1))).map(|(i, _)| i as u32)
}

/// The lanes leaving (side 0) or reaching (side 1) each snap node, compressed: `starts[n]..starts[n + 1]` index `lanes`.
pub struct Leaving {
    starts: Vec<u32>,
    lanes: Vec<u32>,
}

impl Leaving {
    pub fn new(graph: &Graph, side: usize) -> Leaving {
        let mut pairs: Vec<(u32, u32)> = graph.edge_snap.iter().enumerate().filter(|(_, s)| s[side] != u32::MAX).map(|(e, s)| (s[side], e as u32)).collect();
        pairs.sort_unstable();
        let mut starts = vec![0u32; graph.snap_nodes.len() + 1];
        for &(n, _) in &pairs {
            starts[n as usize + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        Leaving { starts, lanes: pairs.into_iter().map(|p| p.1).collect() }
    }

    pub fn of(&self, n: u32) -> &[u32] {
        let n = n as usize;
        self.starts.get(n..n + 2).map_or(&[], |s| &self.lanes[s[0] as usize..s[1] as usize])
    }
}

/// Scaled metres from snap node `from` to each target snap node by the cheapest mode-0 route
/// (11.2: every lane leaving `from` starts at cost 0, whichever direction; a target is reached at the end
/// of any lane ending at its node, the cheapest such arrival counting). Hidden and
/// truck-closed lanes are never driven.
pub fn scaled_between(graph: &Graph, cost: &[(f32, f32)], leaving: &Leaving, arriving: &Leaving, from: u32, targets: &[Option<u32>]) -> Vec<f64> {
    SCRATCH.with(|sc| {
        let (best, heap) = &mut *sc.borrow_mut();
        best.clear();
        best.resize(graph.edges.len(), (f32::INFINITY, 0.0));
        heap.clear();
        let blocked = |e: u32| graph.edges[e as usize].flags & (eflag::HIDDEN | eflag::TRUCK_CLOSED) != 0;
        for &e in leaving.of(from) {
            if !blocked(e) {
                best[e as usize] = (0.0, 0.0);
                heap.push(Reverse((0f32.to_bits(), e)));
            }
        }
        while let Some(Reverse((bits, e))) = heap.pop() {
            let g = f32::from_bits(bits);
            let (have, len) = best[e as usize];
            if g > have {
                continue;
            }
            let edge = &graph.edges[e as usize];
            let (c, d) = cost[e as usize];
            for &v in &graph.succ[edge.succ_start as usize..edge.succ_start as usize + edge.succ_count as usize] {
                let t = link::edge(v);
                let (ng, nd) = if link::kind(v) == link::CONTINUE { (g + c, len + d) } else { (g, len) };
                if ng < best[t as usize].0 {
                    best[t as usize] = (ng, nd);
                    if !blocked(t) {
                        heap.push(Reverse((ng.to_bits(), t)));
                    }
                }
            }
        }
        targets
            .iter()
            .map(|t| match t {
                Some(t) if *t == from => 0.0,
                Some(t) => arriving.of(*t).iter().map(|&e| (best[e as usize].0 + cost[e as usize].0, best[e as usize].1 + cost[e as usize].1)).filter(|b| b.0.is_finite()).min_by(|a, b| a.0.total_cmp(&b.0)).map_or(f64::INFINITY, |b| f64::from(b.1)),
                None => f64::INFINITY,
            })
            .collect()
    })
}

/// The lanes of the cheapest way from snap node `from` to snap node `to`, as [`scaled_between`] finds
/// it (for tracing a km difference).
pub fn path_between(graph: &Graph, cost: &[(f32, f32)], leaving: &Leaving, arriving: &Leaving, from: u32, to: u32) -> Vec<u32> {
    let mut best = vec![f32::INFINITY; graph.edges.len()];
    let mut prev = vec![u32::MAX; graph.edges.len()];
    let mut heap = std::collections::BinaryHeap::new();
    let blocked = |e: u32| graph.edges[e as usize].flags & (eflag::HIDDEN | eflag::TRUCK_CLOSED) != 0;
    for &e in leaving.of(from) {
        if !blocked(e) {
            best[e as usize] = 0.0;
            heap.push(Reverse((0f32.to_bits(), e)));
        }
    }
    while let Some(Reverse((bits, e))) = heap.pop() {
        let g = f32::from_bits(bits);
        if g > best[e as usize] {
            continue;
        }
        let edge = &graph.edges[e as usize];
        for &v in &graph.succ[edge.succ_start as usize..edge.succ_start as usize + edge.succ_count as usize] {
            let t = link::edge(v);
            let ng = if link::kind(v) == link::CONTINUE { g + cost[e as usize].0 } else { g };
            if ng < best[t as usize] {
                best[t as usize] = ng;
                prev[t as usize] = e;
                if !blocked(t) {
                    heap.push(Reverse((ng.to_bits(), t)));
                }
            }
        }
    }
    let Some(mut e) = arriving.of(to).iter().copied().filter(|&e| best[e as usize].is_finite()).min_by(|&a, &b| (best[a as usize] + cost[a as usize].0).total_cmp(&(best[b as usize] + cost[b as usize].0))) else {
        return Vec::new();
    };
    let mut out = vec![e];
    while prev[e as usize] != u32::MAX && out.len() < 1_000_000 {
        e = prev[e as usize];
        out.push(e);
    }
    out.reverse();
    out
}

/// The table for every yard, one search a yard on the pool: snap node to snap node (11.7 (3)). A graph
/// without snap nodes (an old cache) falls back to gate-lane starts and arrive targets.
pub fn build(graph: &Graph, cost: &[(f32, f32)], sites: &[Site], jobs: &Jobs) -> KmTable {
    let ids: Vec<usize> = (0..sites.len()).collect();
    let row = |m: Vec<f64>| m.into_iter().map(|m| if m.is_finite() { KmTable::km_of(m) } else { NONE }).collect::<Vec<u32>>();
    if !graph.snap_nodes.is_empty() {
        let (leaving, arriving) = (Leaving::new(graph, 0), Leaving::new(graph, 1));
        let nodes: Vec<Option<u32>> = sites.iter().map(|s| snap(graph, s)).collect();
        let rows = jobs.map(&ids, 1, &|&a: &usize| match nodes[a] {
            Some(from) => row(scaled_between(graph, cost, &leaving, &arriving, from, &nodes)),
            None => vec![NONE; sites.len()],
        });
        return KmTable { n: sites.len(), km: rows.concat() };
    }
    let targets: Vec<Option<Hit>> = sites.iter().map(|s| arrive(graph, s).map(|a| a.0)).collect();
    let rows = jobs.map(&ids, 1, &|&a: &usize| {
        let Some(from) = start(graph, &sites[a]) else { return vec![NONE; sites.len()] };
        row(scaled_from(graph, cost, from, &targets))
    });
    KmTable { n: sites.len(), km: rows.concat() }
}

/// Bump the last byte when the GPS offer flood changes (gps-complete 12 item 17: a new key for the item-graph km).
const GPS_MAGIC: &[u8; 8] = b"OTSKMG\0\x03";

/// Exact f32 ties across items at these companies are decided by the query's item-tree visit order, whose build
/// is deferred in the spec; the spec gives the traced picks as data for ATS 1.62.2.2s (gps-complete 9.3c, pass 13
/// table): (company, city, node uid used). The pick applies only when that node is one of the exact ties.
pub const TIE_PICKS: [(&str, &str, u64); 4] = [
    ("blo_frm_str", "albuquerque", 0x595B_9151_371A_145B),
    ("und_str", "chicago", 0x6037_FAF5_6782_0004),
    ("stc_car_pln", "st_joseph", 0x5717_9D73_8DA6_0004),
    ("wld_frm_str", "ardmore", 0x4971_3C24_D191_E6B7),
];

/// The navcache node of a company (gps-complete 3.5, 9.3c): the company point P (the f32-placed exit nearest the
/// item, else the nearest gate, else the item), on the 1/256 m grid as f32, then the nearest-node query (200 m, map
/// nodes only, the item and point tests); an exact tie listed in [`TIE_PICKS`] takes the traced node.
pub fn offer_node(gps: &wts_nav::gps::GpsGraph, site: &Site) -> Option<u32> {
    use wts_nav::gps::company;
    let p = company::company_point(gps, site.position, site.prefab, &site.gates);
    let q = gps.company.query(company::p32(p))?;
    let pick = TIE_PICKS.iter().find(|t| t.0 == site.company && t.1 == site.city).and_then(|t| q.ties.iter().copied().find(|&n| gps.node_uid(n).0 == t.2));
    Some(pick.unwrap_or(q.node))
}

/// The table for every yard from the stock GPS item graph (gps-complete 3.5, 5 navcache, 9, 9.3b): both ends are
/// the company's [`offer_node`]; the flood runs on the reduced graph (protected = both states of every company
/// node, in navcache company order: [`protected`]) with f32 costs and U-turns allowed; km = trunc((Σ entry distance
/// - ferry) x 0.001), at least 1.
pub fn build_gps(gps: &wts_nav::gps::GpsGraph, sites: &[Site], jobs: &Jobs) -> KmTable {
    use wts_nav::gps::navcache;
    let nodes: Vec<Option<u32>> = sites.iter().map(|s| offer_node(gps, s)).collect();
    let fg = navcache::flood_graph(gps, &protected(sites, &nodes));
    build_on(&fg, &nodes, jobs)
}

/// The protected list of 9.3b step 1: both states of every company node in the navcache company order, which is
/// ascending company item uid (the stock navcache's 2,186 sources are in that order).
pub fn protected(sites: &[Site], nodes: &[Option<u32>]) -> Vec<u32> {
    let mut order: Vec<usize> = (0..sites.len()).filter(|&i| nodes[i].is_some()).collect();
    order.sort_by_key(|&i| sites[i].uid);
    wts_nav::gps::navcache::protected_of(order.into_iter().filter_map(|i| nodes[i]))
}

/// The rows of [`build_gps`] on a built flood graph: `nodes[i]` is site i's company node.
pub fn build_on(fg: &wts_nav::gps::navcache::FloodGraph, nodes: &[Option<u32>], jobs: &Jobs) -> KmTable {
    use wts_nav::gps::navcache;
    let ids: Vec<usize> = (0..nodes.len()).collect();
    let (slots, targets): (Vec<usize>, Vec<u32>) = nodes.iter().enumerate().filter_map(|(i, t)| t.map(|n| (i, n))).unzip();
    thread_local! {
        static FLOOD: RefCell<navcache::Scratch> = RefCell::new(navcache::Scratch::default());
    }
    let rows = jobs.map(&ids, 1, &|&a: &usize| {
        let mut row = vec![NONE; nodes.len()];
        let Some(src) = nodes[a] else { return row };
        let got = FLOOD.with(|sc| navcache::flood(fg, src, &targets, &mut sc.borrow_mut()));
        for (k, km) in got.into_iter().enumerate() {
            if let Some(km) = km {
                row[slots[k]] = km;
            }
        }
        row
    });
    KmTable { n: nodes.len(), km: rows.concat() }
}

/// [`build_gps`] cached at `path` under its own key, else built and saved.
pub fn load_or_build_gps(gps: &wts_nav::gps::GpsGraph, sites: &[Site], jobs: &Jobs, path: &Path) -> Result<KmTable> {
    if let Ok(t) = load_magic(path, sites.len(), GPS_MAGIC) {
        return Ok(t);
    }
    let t = build_gps(gps, sites, jobs);
    save(&t, path, GPS_MAGIC);
    Ok(t)
}

fn save(t: &KmTable, path: &Path, magic: &[u8; 8]) {
    let mut bytes = Vec::with_capacity(16 + t.km.len() * 4);
    bytes.extend_from_slice(magic);
    bytes.extend_from_slice(&(t.n as u64).to_le_bytes());
    for k in &t.km {
        bytes.extend_from_slice(&k.to_le_bytes());
    }
    let part = path.with_extension("part");
    if std::fs::write(&part, &bytes).and_then(|()| std::fs::rename(&part, path)).is_err() {
        eprintln!("yard km table not cached at {}", path.display());
    }
}

/// The table cached at `path` (next to the lane graph's file), else built and saved.
pub fn load_or_build(graph: &Graph, cost: &[(f32, f32)], sites: &[Site], jobs: &Jobs, path: &Path) -> Result<KmTable> {
    if let Ok(t) = load_magic(path, sites.len(), MAGIC) {
        return Ok(t);
    }
    let t = build(graph, cost, sites, jobs);
    save(&t, path, MAGIC);
    Ok(t)
}

fn load_magic(path: &Path, n: usize, magic: &[u8; 8]) -> Result<KmTable> {
    let b = std::fs::read(path).with_context(|| path.display().to_string())?;
    ensure!(b.len() >= 16 && &b[..8] == magic, "not a yard km table");
    let stored = u64::from_le_bytes(b[8..16].try_into()?) as usize;
    ensure!(stored == n && b.len() == 16 + n * n * 4, "yard km table for {stored} yards, the map has {n}");
    let km = b[16..].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    Ok(KmTable { n, km })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn km_floor_and_minimum() {
        assert_eq!(KmTable::km_of(0.0), 1);
        assert_eq!(KmTable::km_of(1999.9), 1);
        assert_eq!(KmTable::km_of(66_000.0), 66);
        let t = KmTable { n: 2, km: vec![NONE, 5, 7, NONE] };
        assert_eq!((t.get(0, 1), t.get(1, 0), t.get(0, 0)), (Some(5), Some(7), None));
    }
}
