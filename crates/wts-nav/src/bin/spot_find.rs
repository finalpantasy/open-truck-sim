//! `spot_find`: lists test spots for the route-advisor game checks 5, 6, 17, 20, 21 and 23, with the route
//! cost sums from the GPS graph, so a check can pick its start and destination straight from a table.
//!
//! ```text
//! spot_find [--game DIR] [--check avoid|roundabout|closed|pin|all] [--rows N] [--max-items N] [--max-pins N]
//!           [--bands A,B,..] [--roundabout-penalty N] [--avoid-penalty N] [--out FILE]
//! ```
//!
//! Cost rules: `route-advisor.md` 2.2 (cost = max(L, (D x m + A) / 3), roundabout m x2, GPS-avoid A = 20000,
//! truck-closed edge not taken from an unmarked state, route-advisor 10.3), the graph and edge costs of
//! `wts-nav::gps`. Every sum below is in cost units (the stored edge `cost`, about map metres on a freeway at
//! r = 1; the GPS-avoid penalty is 20000 / 3 = 6666.7 of them).
//!
//! Method (all three item checks): for a flagged item X, take one of its edges, search backward from its entry
//! and forward from its exit, and pick map nodes S and D at the given cost bands. For each pair:
//! `via` = best route through X (forward distances from S, backward from D, X's edge cost in between),
//! `alt` = best route with every flagged edge of X removed, `via_plain` = `via` with X's penalty removed.
//! Stock picks `alt` when alt < via; a game that ignored the penalty would pick `alt` only when alt < via_plain.
//! A row where the two answers differ is a discriminating spot (`flips` = yes).
//! Every sum is a bounded search: `alt` above the bound prints `>lim`.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_nav::gps::{GEdge, GpsGraph, NONE, flag, ikind};

const INF: f32 = f32::INFINITY;
const DEFAULT_GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

/// The penalty values one set of searches uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ctx {
    /// Roundabout multiplier (stock 2.0).
    pub ra: f32,
    /// GPS-avoid additive penalty (stock 20000).
    pub av: f32,
    /// Factor on an edge closed to trucks (stock 2.0).
    pub pr: f32,
    /// A truck-closed edge is not taken from an unmarked state (route-advisor 10.3, measured round 11; stock true).
    pub skip: bool,
}

impl Ctx {
    pub fn stock(g: &GpsGraph) -> Ctx {
        Ctx { ra: g.params.roundabout, av: g.params.gps_avoid, pr: g.params.prohibited, skip: true }
    }
    /// Every flagged penalty removed.
    pub fn plain() -> Ctx {
        Ctx { ra: 1.0, av: 0.0, pr: 1.0, skip: false }
    }
}

/// Edge cost under `c`: the stored cost with the roundabout, GPS-avoid and prohibited parts replaced.
pub fn ec(g: &GpsGraph, e: &GEdge, c: &Ctx) -> f32 {
    let p = &g.params;
    let mut x = e.cost;
    if e.flags & flag::GPS_AVOID != 0 {
        if c.av != p.gps_avoid {
            x = e.l.max(x - p.gps_avoid.max(0.0) / 3.0 + c.av.max(0.0) / 3.0);
        }
    } else if e.flags & flag::ROUNDABOUT != 0 && c.ra != p.roundabout {
        x = e.l.max(x / p.roundabout.max(1.0) * c.ra.max(1.0));
    }
    if e.closed & 1 != 0 {
        if c.skip {
            return f32::INFINITY;
        }
        x *= c.pr;
    }
    x
}

/// The graph with its reverse edge index.
pub struct World<'a> {
    pub g: &'a GpsGraph,
    rfirst: Vec<u32>,
    redges: Vec<u32>,
}

impl<'a> World<'a> {
    pub fn new(g: &'a GpsGraph) -> World<'a> {
        let n = g.states();
        let mut rfirst = vec![0u32; n + 1];
        for e in &g.edges {
            rfirst[e.to as usize + 1] += 1;
        }
        for k in 0..n {
            rfirst[k + 1] += rfirst[k];
        }
        let mut fill = rfirst.clone();
        let mut redges = vec![0u32; g.edges.len()];
        for (i, e) in g.edges.iter().enumerate() {
            redges[fill[e.to as usize] as usize] = i as u32;
            fill[e.to as usize] += 1;
        }
        World { g, rfirst, redges }
    }
}

/// Bounded Dijkstra scratch: distances by state, reset by the touched list.
pub struct Sc {
    pub dist: Vec<f32>,
    pub touched: Vec<u32>,
}

impl Sc {
    pub fn new(states: usize) -> Sc {
        Sc { dist: vec![INF; states], touched: Vec::new() }
    }

    fn reset(&mut self) {
        for &t in &self.touched {
            self.dist[t as usize] = INF;
        }
        self.touched.clear();
    }

    /// Forward (`rev` false: distance from `starts`) or backward (distance to `starts`) search up to `lim`.
    /// `ban_edges` (sorted edge indices) and `ban_states` are not used, except a banned start state.
    pub fn run(&mut self, w: &World, starts: &[u32], rev: bool, lim: f32, c: &Ctx, ban_edges: &[u32], ban_states: &[u32]) {
        self.reset();
        let g = w.g;
        let mut heap: BinaryHeap<Reverse<(u32, u32)>> = BinaryHeap::new();
        for &s in starts {
            if self.dist[s as usize] == INF {
                self.dist[s as usize] = 0.0;
                self.touched.push(s);
                heap.push(Reverse((0f32.to_bits(), s)));
            }
        }
        while let Some(Reverse((bits, s))) = heap.pop() {
            let d = f32::from_bits(bits);
            if d > self.dist[s as usize] {
                continue;
            }
            let relax = |ei: u32, next: u32, this: &mut Sc, heap: &mut BinaryHeap<Reverse<(u32, u32)>>| {
                if ban_edges.binary_search(&ei).is_ok() || ban_states.contains(&next) {
                    return;
                }
                let nd = d + ec(g, &g.edges[ei as usize], c);
                if nd <= lim && nd < this.dist[next as usize] {
                    if this.dist[next as usize] == INF {
                        this.touched.push(next);
                    }
                    this.dist[next as usize] = nd;
                    heap.push(Reverse((nd.to_bits(), next)));
                }
            };
            if rev {
                for k in w.rfirst[s as usize]..w.rfirst[s as usize + 1] {
                    let ei = w.redges[k as usize];
                    relax(ei, g.edges[ei as usize].from, self, &mut heap);
                }
            } else {
                let base = g.edge_base(s);
                for k in 0..g.edges_from(s).len() as u32 {
                    relax(base + k, g.edges[(base + k) as usize].to, self, &mut heap);
                }
            }
        }
    }

    pub fn at(&self, s: u32) -> f32 {
        self.dist[s as usize]
    }

    /// Smallest distance over the two states of `node`.
    pub fn node(&self, node: u32) -> f32 {
        let [a, b] = GpsGraph::states_of(node);
        self.at(a).min(self.at(b))
    }
}

/// Sums of one pair.
#[derive(Clone, Copy, Debug)]
pub struct Sums {
    pub via: f32,
    pub alt: f32,
}

/// Best route through `x` (edge indices) and best route without them, from node `s` to node `d`, under `c`.
pub fn pair_sums(w: &World, sc: &mut [Sc; 3], s: u32, d: u32, x: &[u32], c: &Ctx, lim: f32) -> Sums {
    let g = w.g;
    let [fw, bw, al] = sc;
    fw.run(w, &GpsGraph::states_of(s), false, lim, c, &[], &[]);
    bw.run(w, &GpsGraph::states_of(d), true, lim, c, &[], &[]);
    let mut via = INF;
    for &ei in x {
        let e = &g.edges[ei as usize];
        via = via.min(fw.at(e.from) + ec(g, e, c) + bw.at(e.to));
    }
    al.run(w, &GpsGraph::states_of(s), false, lim, c, x, &[]);
    Sums { via, alt: al.node(d) }
}

/// Which check a row belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Avoid,
    Roundabout,
    Closed,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Avoid => "avoid",
            Kind::Roundabout => "roundabout",
            Kind::Closed => "closed",
        }
    }
    fn has(self, e: &GEdge, g: &GpsGraph) -> bool {
        if e.item == NONE {
            return false;
        }
        match self {
            Kind::Avoid => e.flags & flag::GPS_AVOID != 0 && g.items[e.item as usize].kind == ikind::PREFAB,
            Kind::Roundabout => e.flags & flag::ROUNDABOUT != 0 && e.flags & flag::GPS_AVOID == 0,
            Kind::Closed => e.closed & 1 != 0 && e.kind != wts_nav::gps::ekind::FERRY && e.kind != wts_nav::gps::ekind::LAND_FERRY,
        }
    }
}

/// A flagged item and its flagged edges (sorted indices).
pub struct Flagged {
    pub item: u32,
    pub edges: Vec<u32>,
}

pub fn flagged_items(g: &GpsGraph, kind: Kind) -> Vec<Flagged> {
    let mut out: Vec<Flagged> = Vec::new();
    for (i, e) in g.edges.iter().enumerate() {
        if !kind.has(e, g) {
            continue;
        }
        out.push(Flagged { item: e.item, edges: vec![i as u32] });
    }
    // Edges are sorted by `from` state, so one item's edges are not contiguous: merge by item.
    out.sort_by_key(|f| f.item);
    let mut merged: Vec<Flagged> = Vec::new();
    for f in out {
        match merged.last_mut() {
            Some(m) if m.item == f.item => m.edges.extend(f.edges),
            _ => merged.push(f),
        }
    }
    for m in &mut merged {
        m.edges.sort_unstable();
        m.edges.dedup();
    }
    merged
}

/// One output row.
#[derive(Clone, Debug)]
pub struct Row {
    pub kind: &'static str,
    pub item: u64,
    pub item_pos: [f64; 3],
    pub s: u32,
    pub d: u32,
    pub stock: Sums,
    pub plain: Sums,
    pub modded: Option<Sums>,
}

impl Row {
    /// Stock picks the detour (alt cheaper than via)?
    pub fn stock_alt(&self) -> bool {
        self.stock.alt < self.stock.via
    }
    pub fn plain_alt(&self) -> bool {
        self.plain.alt < self.plain.via
    }
    /// The penalty changes the chosen route: a discriminating spot.
    pub fn flips(&self) -> bool {
        if self.kind == "closed" {
            // Check 21 expects the closed edge never used: the cost model (x2) uses it here, the game must not.
            return !self.stock_alt() && self.stock.alt.is_finite();
        }
        self.stock_alt() != self.plain_alt()
    }
    /// alt - via under stock costs: how close the two routes are (negative: the detour wins).
    pub fn gap(&self) -> f32 {
        self.stock.alt - self.stock.via
    }
}

/// Least straight-line distance (m) between a start or destination node and the flagged item.
pub const MIN_ITEM_DIST: f64 = 150.0;

/// Node positions that stand for a flagged item: both ends of each flagged edge.
pub fn item_points(g: &GpsGraph, edges: &[u32]) -> Vec<[f64; 3]> {
    edges
        .iter()
        .flat_map(|&e| {
            let ed = &g.edges[e as usize];
            [g.node_pos(ed.from >> 1), g.node_pos(ed.to >> 1)]
        })
        .collect()
}

/// `p` is at least `min` m (ground plane) from every point.
pub fn far_from(p: [f64; 3], pts: &[[f64; 3]], min: f64) -> bool {
    pts.iter().all(|q| (p[0] - q[0]).hypot(p[2] - q[2]) >= min)
}

/// A usable start or destination: a drawn road on one side of the node and far enough from the item.
pub fn usable_spot(g: &GpsGraph, n: u32, pts: &[[f64; 3]], min: f64) -> bool {
    let nd = &g.nodes[n as usize];
    let road = |uid: u64| uid != 0 && g.item_by_uid(uid).is_some_and(|i| g.items[i as usize].kind == ikind::ROAD);
    (road(nd.fwd) || road(nd.back)) && far_from(g.node_pos(n), pts, min)
}

/// Map node whose cost in `sc` is nearest `target`, among usable map nodes (not prefab vnodes), not in `not`.
fn pick_near(g: &GpsGraph, sc: &Sc, target: f32, not: &[u32], pts: &[[f64; 3]]) -> Option<u32> {
    let mut best: Option<(f32, u32)> = None;
    for &t in &sc.touched {
        let n = t >> 1;
        if (n as usize) >= g.map_nodes || g.nodes[n as usize].vnode != u16::MAX || not.contains(&n) || !usable_spot(g, n, pts, MIN_ITEM_DIST) {
            continue;
        }
        let diff = (sc.at(t) - target).abs();
        if best.is_none_or(|(b, bn)| diff < b || (diff == b && n < bn)) {
            best = Some((diff, n));
        }
    }
    best.map(|b| b.1)
}

pub struct Opts {
    pub bands: Vec<f32>,
    pub max_items: usize,
    pub max_pins: usize,
    pub modded: Option<Ctx>,
}

/// Candidate rows for one check kind.
pub fn find_rows(w: &World, kind: Kind, o: &Opts) -> Vec<Row> {
    let g = w.g;
    let stock = Ctx::stock(g);
    let plain = Ctx::plain();
    let items = flagged_items(g, kind);
    let step = items.len().div_ceil(o.max_items.max(1)).max(1);
    let top = o.bands.iter().cloned().fold(0f32, f32::max);
    let mut sc = [Sc::new(g.states()), Sc::new(g.states()), Sc::new(g.states())];
    let (mut back, mut fwd) = (Sc::new(g.states()), Sc::new(g.states()));
    let mut rows = Vec::new();
    for f in items.iter().step_by(step) {
        let pts = item_points(g, &f.edges);
        // Up to three flagged edges stand for the item (first, middle, last: a roundabout prefab has one per arm pair).
        let mut picks = vec![0, f.edges.len() / 2, f.edges.len() - 1];
        picks.dedup();
        for pi in picks {
        let e0 = &g.edges[f.edges[pi] as usize];
        back.run(w, &[e0.from], true, top * 1.5, &stock, &[], &[]);
        fwd.run(w, &[e0.to], false, top * 1.5, &stock, &[], &[]);
        for &band in &o.bands {
            let Some(s) = pick_near(g, &back, band, &[], &pts) else { continue };
            let Some(d) = pick_near(g, &fwd, band, &[s], &pts) else { continue };
            let lim = band * 6.0 + g.params.gps_avoid + 20000.0;
            let st = pair_sums(w, &mut sc, s, d, &f.edges, &stock, lim);
            if !st.via.is_finite() {
                continue;
            }
            let pl = pair_sums(w, &mut sc, s, d, &f.edges, &plain, lim);
            let modded = o.modded.map(|m| pair_sums(w, &mut sc, s, d, &f.edges, &m, lim));
            rows.push(Row { kind: kind.name(), item: g.item_uid(f.item), item_pos: g.node_pos(e0.from >> 1), s, d, stock: st, plain: pl, modded });
        }
        }
    }
    rows
}

/// A pin row (check 23).
#[derive(Clone, Debug)]
pub struct PinRow {
    pub n: u32,
    pub s: u32,
    pub d: u32,
    pub best: f32,
    pub alt: f32,
}

/// Map nodes with a road item on both sides, S and D on either side at the bands, the pinned alternative.
pub fn find_pins(w: &World, o: &Opts) -> Vec<PinRow> {
    let g = w.g;
    let stock = Ctx::stock(g);
    let mut cands: Vec<u32> = (0..g.map_nodes as u32)
        .filter(|&n| {
            let nd = &g.nodes[n as usize];
            let road = |uid: u64| uid != 0 && g.item_by_uid(uid).is_some_and(|i| g.items[i as usize].kind == ikind::ROAD);
            nd.vnode == u16::MAX && road(nd.fwd) && road(nd.back)
        })
        .collect();
    let step = cands.len().div_ceil(o.max_pins.max(1)).max(1);
    cands = cands.into_iter().step_by(step).collect();
    let top = o.bands.iter().cloned().fold(0f32, f32::max);
    let mut sc = [Sc::new(g.states()), Sc::new(g.states()), Sc::new(g.states())];
    let (mut back, mut fwd) = (Sc::new(g.states()), Sc::new(g.states()));
    let mut rows = Vec::new();
    for n in cands {
        let ns = GpsGraph::states_of(n);
        let pin = [g.node_pos(n)];
        back.run(w, &ns, true, top * 1.5, &stock, &[], &[]);
        fwd.run(w, &ns, false, top * 1.5, &stock, &[], &[]);
        for &band in &o.bands {
            let Some(s) = pick_near(g, &back, band, &[n], &pin) else { continue };
            let Some(d) = pick_near(g, &fwd, band, &[n, s], &pin) else { continue };
            let lim = band * 8.0 + 20000.0;
            let [fw, bw, al] = &mut sc;
            fw.run(w, &GpsGraph::states_of(s), false, lim, &stock, &[], &[]);
            bw.run(w, &GpsGraph::states_of(d), true, lim, &stock, &[], &[]);
            let best = fw.node(d);
            let via = ns.iter().map(|&q| fw.at(q) + bw.at(q)).fold(INF, f32::min);
            // The pinned node must lie on the best route (equal sums within float noise).
            if !best.is_finite() || via - best > 0.5 {
                continue;
            }
            al.run(w, &GpsGraph::states_of(s), false, INF, &stock, &[], &ns);
            rows.push(PinRow { n, s, d, best, alt: al.node(d) });
        }
    }
    rows
}

fn xyz(g: &GpsGraph, node: u32) -> String {
    let p = g.node_pos(node);
    format!("{:.1}\t{:.1}\t{:.1}", p[0], p[1], p[2])
}

fn uidv(g: &GpsGraph, node: u32) -> String {
    format!("{:#x}", g.node_uid(node).0)
}

fn num(v: f32, lim: bool) -> String {
    if v.is_finite() { format!("{v:.1}") } else if lim { ">lim".into() } else { "none".into() }
}

/// Table text of `rows` for one kind: the discriminating rows first, then the nearest non-flipping ones.
pub fn table(g: &GpsGraph, kind: Kind, mut rows: Vec<Row>, n: usize, has_mod: bool) -> String {
    let mut seen = std::collections::HashSet::new();
    rows.retain(|r| seen.insert((r.item, r.s, r.d)));
    let mut out = String::new();
    let which = match kind {
        Kind::Avoid => "checks 5 and 17 (GPS-avoid prefab, penalty +20000/3 per edge)",
        Kind::Roundabout => "checks 6 and 20 (roundabout prefab, x2)",
        Kind::Closed => "check 21 (edge closed to trucks, x2 in the cost, spec says never used)",
    };
    let _ = writeln!(out, "# {which}");
    let _ = writeln!(out, "# via = best route through the flagged item, alt = best route without it, plain = penalty removed. flips=yes: stock and a penalty-ignoring game choose differently.");
    let mut head = String::from("kind\titem_uid\titem_x\titem_y\titem_z\tS_uid\tS_x\tS_y\tS_z\tD_uid\tD_x\tD_y\tD_z\tvia\talt\tgap(alt-via)\tstock_picks\tvia_plain\talt_plain\tplain_picks\tflips");
    if has_mod {
        head.push_str("\tvia_mod\talt_mod\tmod_picks");
    }
    let _ = writeln!(out, "{head}");
    rows.sort_by(|a, b| (!a.flips(), a.gap().abs()).partial_cmp(&(!b.flips(), b.gap().abs())).unwrap_or(std::cmp::Ordering::Equal));
    let (mut flips, mut rest) = (0, 0);
    for r in &rows {
        if r.flips() {
            flips += 1;
            if flips > n {
                continue;
            }
        } else {
            rest += 1;
            if rest > n / 2 {
                continue;
            }
        }
        let ip = r.item_pos;
        let pick = |alt: bool| if alt { "alt" } else { "via" };
        let _ = write!(
            out,
            "{}\t{:#x}\t{:.1}\t{:.1}\t{:.1}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.kind, r.item, ip[0], ip[1], ip[2], uidv(g, r.s), xyz(g, r.s), uidv(g, r.d), xyz(g, r.d), num(r.stock.via, false), num(r.stock.alt, true),
            if r.gap().is_finite() { format!("{:.1}", r.gap()) } else { "inf".into() }, pick(r.stock_alt()), num(r.plain.via, false), num(r.plain.alt, true), pick(r.plain_alt()),
            if r.flips() { "yes" } else { "no" }
        );
        if has_mod {
            if let Some(m) = r.modded {
                let _ = write!(out, "\t{}\t{}\t{}", num(m.via, false), num(m.alt, true), pick(m.alt < m.via));
            }
        }
        out.push('\n');
    }
    let _ = writeln!(out, "# {} candidate rows, {} flip, shown up to {} flipping and {} others", rows.len(), rows.iter().filter(|r| r.flips()).count(), n, n / 2);
    out
}

pub fn pin_table(g: &GpsGraph, mut rows: Vec<PinRow>, n: usize) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# check 23 (pin on a map node between two road items; both states of the node closed, start and target never blocked)");
    let _ = writeln!(out, "# best = best route S to D (passes through the pin node), pinned = best route with the node closed ('none' = the only way, expect no route)");
    let _ = writeln!(out, "pin_uid\tpin_x\tpin_y\tpin_z\tS_uid\tS_x\tS_y\tS_z\tD_uid\tD_x\tD_y\tD_z\tbest\tpinned\textra");
    // The only-way spots first, then the smallest finite extra cost.
    rows.sort_by(|a, b| {
        let key = |r: &PinRow| (r.alt.is_finite(), if r.alt.is_finite() { r.alt - r.best } else { 0.0 });
        key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
    let none = rows.iter().filter(|r| !r.alt.is_finite()).count();
    let take_none = n.div_ceil(2).min(none);
    let mut shown = 0;
    let mut nn = 0;
    for r in &rows {
        if !r.alt.is_finite() {
            nn += 1;
            if nn > take_none {
                continue;
            }
        } else {
            shown += 1;
            if shown > n.saturating_sub(take_none) {
                continue;
            }
        }
        let extra = if r.alt.is_finite() { format!("{:.1}", r.alt - r.best) } else { "no route".into() };
        let _ = writeln!(out, "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", uidv(g, r.n), xyz(g, r.n), uidv(g, r.s), xyz(g, r.s), uidv(g, r.d), xyz(g, r.d), num(r.best, false), num(r.alt, false), extra);
    }
    let _ = writeln!(out, "# {} candidate pins, {} with no route when pinned", rows.len(), none);
    out
}

fn take(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn run() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = PathBuf::from(take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| DEFAULT_GAME.into()));
    let check = take(&mut args, "--check").unwrap_or_else(|| "all".into());
    let rows_n: usize = take(&mut args, "--rows").and_then(|v| v.parse().ok()).unwrap_or(20);
    let max_items: usize = take(&mut args, "--max-items").and_then(|v| v.parse().ok()).unwrap_or(300);
    let max_pins: usize = take(&mut args, "--max-pins").and_then(|v| v.parse().ok()).unwrap_or(120);
    let bands: Vec<f32> = take(&mut args, "--bands").map(|b| b.split(',').filter_map(|v| v.parse().ok()).collect()).unwrap_or_else(|| vec![1000.0, 2000.0, 4000.0, 8000.0, 15000.0, 25000.0]);
    let ra: Option<f32> = take(&mut args, "--roundabout-penalty").and_then(|v| v.parse().ok());
    let av: Option<f32> = take(&mut args, "--avoid-penalty").and_then(|v| v.parse().ok());
    let out_path = take(&mut args, "--out");
    if !args.is_empty() {
        bail!("unknown arguments {args:?}; usage: spot_find [--game DIR] [--check avoid|roundabout|closed|pin|all] [--rows N] [--max-items N] [--max-pins N] [--bands A,B] [--roundabout-penalty N] [--avoid-penalty N] [--out FILE]");
    }
    let vfs = Vfs::open(&game).with_context(|| format!("open {}", game.display()))?;
    let pool = Jobs::new(0);
    let g = GpsGraph::build(&vfs, &pool)?;
    pool.shutdown();
    let w = World::new(&g);
    let stock = Ctx::stock(&g);
    let modded = (ra.is_some() || av.is_some()).then(|| Ctx { ra: ra.unwrap_or(stock.ra), av: av.unwrap_or(stock.av), pr: stock.pr, skip: stock.skip });
    let o = Opts { bands, max_items, max_pins, modded };
    let mut text = format!("# gps graph: {} nodes, {} edges; costs in graph cost units; GPS-avoid penalty {:.1}, roundabout x{}, prohibited x{}\n", g.nodes.len(), g.edges.len(), g.params.gps_avoid / 3.0, g.params.roundabout, g.params.prohibited);
    for (name, kind) in [("avoid", Kind::Avoid), ("roundabout", Kind::Roundabout), ("closed", Kind::Closed)] {
        if check == "all" || check == name {
            let items = flagged_items(&g, kind).len();
            let _ = writeln!(text, "# {name}: {items} flagged items");
            let rows = find_rows(&w, kind, &o);
            text.push_str(&table(&g, kind, rows, rows_n, o.modded.is_some()));
        }
    }
    if check == "all" || check == "pin" {
        text.push_str(&pin_table(&g, find_pins(&w, &o), rows_n));
    }
    match out_path {
        Some(p) => std::fs::write(&p, &text).with_context(|| format!("write {p}"))?,
        None => print!("{text}"),
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("spot_find: {e:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use wts_nav::gps::GNode;

    fn edge(from: u32, to: u32, item: u32, cost: f32, flags: u32, closed: u8) -> GEdge {
        GEdge { from, to, item, kind: 0, flags, closed, class: 0xff, country: 0, tc: 1.0, s: cost, l: cost, cost, t: cost, dist: f64::from(cost), time: f64::from(cost), ferry: false }
    }

    /// Nodes 0..4, route 0 -> 1 -> 3 through item 0 (cost 10 + 10, flagged), detour 0 -> 2 -> 3 (cost `detour` each half).
    fn diamond(flags: u32, closed: u8, detour: f32) -> GpsGraph {
        let nodes: Vec<GNode> = (0..4u32).map(|i| GNode { pos: [f64::from(i) * 10.0, 0.0, 0.0], uid: u64::from(i) + 1, vnode: u16::MAX, flags: 0, fwd: 0, back: 0, rot: [1.0, 0.0, 0.0, 0.0] }).collect();
        // States: node * 2 (dir 0). Edges: (0 -> 1), (1 -> 3) on item 0; (0 -> 2), (2 -> 3) on item 1.
        let mut es = vec![edge(0, 2, 0, 10.0, flags, closed), edge(2, 6, 0, 10.0, flags, closed), edge(0, 4, 1, detour, 0, 0), edge(4, 6, 1, detour, 0, 0)];
        es.sort_by_key(|e| e.from);
        let mut first = vec![0u32; 9];
        for e in &es {
            first[e.from as usize + 1] += 1;
        }
        for k in 0..8 {
            first[k + 1] += first[k];
        }
        let items = vec![
            wts_nav::gps::GItem { uid: 100, kind: ikind::PREFAB, raw: 0, node0: 1, node1: 1 },
            wts_nav::gps::GItem { uid: 101, kind: ikind::PREFAB, raw: 1, node0: 2, node1: 2 },
        ];
        GpsGraph { nodes, edges: es, first, items, node_by_uid: HashMap::new(), params: Default::default(), map_nodes: 4, side_misses: 0, snap: Default::default(), exits: HashMap::new(), navs: HashMap::new(), sides: Vec::new(), company: Default::default() }
    }

    fn sums(g: &GpsGraph, c: &Ctx) -> Sums {
        let w = World::new(g);
        let mut sc = [Sc::new(8), Sc::new(8), Sc::new(8)];
        let x: Vec<u32> = g.edges.iter().enumerate().filter(|(_, e)| e.item == 0).map(|(i, _)| i as u32).collect();
        pair_sums(&w, &mut sc, 0, 3, &x, c, 1e9)
    }

    #[test]
    fn avoid_penalty_is_removed_in_plain_costs() {
        // Each flagged edge carries A/3 = 6666.67 on top of its plain cost 10; the detour is 2 x 6000.
        let pen = 20000.0f32 / 3.0;
        let g = diamond(flag::GPS_AVOID, 0, 6000.0);
        let mut g2 = g;
        for e in &mut g2.edges {
            if e.item == 0 {
                e.cost += pen;
            }
        }
        let st = sums(&g2, &Ctx::stock(&g2));
        let pl = sums(&g2, &Ctx::plain());
        assert!((st.via - (20.0 + 2.0 * pen)).abs() < 0.01, "{st:?}");
        assert!((pl.via - 20.0).abs() < 0.01, "{pl:?}");
        assert_eq!(st.alt, 12000.0);
        assert_eq!(pl.alt, 12000.0);
        // Stock: via 13353 > alt 12000 -> detour; ignoring the penalty: via 20 < alt -> through.
        let r = Row { kind: "avoid", item: 100, item_pos: [0.0; 3], s: 0, d: 3, stock: st, plain: pl, modded: None };
        assert!(r.stock_alt() && !r.plain_alt() && r.flips());
    }

    #[test]
    fn roundabout_factor_can_be_replaced() {
        let mut g = diamond(flag::ROUNDABOUT, 0, 5000.0);
        for e in &mut g.edges {
            if e.item == 0 {
                e.cost = 20.0; // plain 10, x2
            }
        }
        let stock = Ctx::stock(&g);
        assert_eq!(sums(&g, &stock).via, 40.0);
        assert_eq!(sums(&g, &Ctx::plain()).via, 20.0);
        let mod50 = Ctx { ra: 50.0, ..stock };
        assert_eq!(sums(&g, &mod50).via, 1000.0);
    }

    #[test]
    fn closed_edges_cost_the_prohibited_factor_and_alt_skips_them() {
        let g = diamond(0, 1, 30.0);
        let st = sums(&g, &Ctx::stock(&g));
        // route-advisor 10.3 (measured 2026-12-11, round 11): an unmarked search never opens a truck-closed edge.
        assert_eq!(st.via, f32::INFINITY, "closed edges are skipped");
        assert_eq!(st.alt, 60.0);
        assert_eq!(sums(&g, &Ctx::plain()).via, 20.0);
    }

    #[test]
    fn flagged_items_groups_edges_of_one_item() {
        let g = diamond(flag::GPS_AVOID, 0, 5.0);
        let f = flagged_items(&g, Kind::Avoid);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].edges.len(), 2);
    }

    #[test]
    fn bounded_search_stops_at_the_limit() {
        let g = diamond(0, 0, 30.0);
        let w = World::new(&g);
        let mut sc = Sc::new(8);
        sc.run(&w, &[0], false, 25.0, &Ctx::stock(&g), &[], &[]);
        assert_eq!(sc.at(2), 10.0);
        assert_eq!(sc.at(6), 20.0);
        sc.run(&w, &[0], false, 15.0, &Ctx::stock(&g), &[], &[]);
        assert_eq!(sc.at(6), INF);
        assert_eq!(sc.at(0), 0.0);
    }

    #[test]
    fn spots_keep_150_m_from_the_item() {
        let g = diamond(0, 0, 10.0);
        let pts = item_points(&g, &[0, 1]);
        assert!(!far_from(g.node_pos(1), &pts, MIN_ITEM_DIST));
        assert!(far_from([1000.0, 0.0, 0.0], &pts, MIN_ITEM_DIST));
        assert!(far_from([0.0, 0.0, 150.0], &[[0.0, 0.0, 0.0]], MIN_ITEM_DIST));
        assert!(!far_from([0.0, 0.0, 149.9], &[[0.0, 0.0, 0.0]], MIN_ITEM_DIST));
    }
}
