//! Graph build (spec `gps-complete.md` section 2).
//!
//! Items in: kept roads and prefabs (hidden or secret items are dropped before anything is made, 2.1),
//! ferries. Nodes: the map nodes of kept items, one vnode per prefab nav node that is a curve end (not a
//! control node), one node per ferry item. States: 2 per node. Edges: per road direction that has lanes,
//! per prefab nav-node connection, land ↔ ferry, ferry ↔ ferry, and the U-turn of every map node.

use std::collections::HashMap;

use anyhow::Result;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use super::cost::{self, Params, flag};
use super::load::{self, Defs};
use super::place;
use super::{GEdge, GItem, GNode, GpsGraph, NONE, ekind, ikind};
use crate::build::{self as raw_build, P3, Raw, add, q64, qmul, qrot, sub};

/// Road header flags: secret (bit 16), hidden on the UI map (bit 25), city (bit 23), left-hand (bit 15).
pub const ROAD_SECRET: u32 = 1 << 16;
pub const ROAD_HIDDEN: u32 = 1 << 25;
pub const ROAD_CITY: u32 = 1 << 23;
pub const ROAD_LEFT_HAND: u32 = 1 << 15;
/// Road flag word: GPS avoid (bit 28).
pub const ROAD_GPS_AVOID: u32 = 1 << 28;
/// Prefab header flags: roundabout (3), secret (5), hidden (17), lights count (19), city (20), sides swapped (22).
pub const PREFAB_ROUNDABOUT: u32 = 1 << 3;
pub const PREFAB_SECRET: u32 = 1 << 5;
pub const PREFAB_HIDDEN: u32 = 1 << 17;
pub const PREFAB_LIGHTS: u32 = 1 << 19;
pub const PREFAB_CITY: u32 = 1 << 20;
pub const PREFAB_SWAP_SIDES: u32 = 1 << 22;
/// Nav curve flags: right and left blinker (PNCF, SCS Blender Tools).
pub const CURVE_RIGHT_BLINKER: u32 = 0x08;
pub const CURVE_LEFT_BLINKER: u32 = 0x10;

/// Direction of a state: leaving the node along its forward item (0) or its backward item (1).
pub const FWD: u32 = 0;
pub const BACK: u32 = 1;

/// Position rounded to the 1/256 m grid, half away from zero (2.2).
pub fn fixed(p: P3) -> P3 {
    p.map(|c| (c * 256.0).round() / 256.0)
}

/// Road kept (2.1; gps-complete 15.3: the hide-in-UI-map bit 25 drops a road from the GPS graph).
pub fn road_kept(hflags: u32) -> bool {
    hflags & (ROAD_SECRET | ROAD_HIDDEN) == 0
}
/// Prefab kept (2.1).
pub fn prefab_kept(hflags: u32) -> bool {
    hflags & (PREFAB_SECRET | PREFAB_HIDDEN) == 0
}

/// The newest DLC guard id the game's table knows (ATS 1.62, 14.3): with every map DLC owned a guard passes when 0 or 1-57.
pub const MAX_GUARD: u8 = 57;
/// DLC guard (14.3): byte 1 of the road flag word or of the prefab's item flag word.
pub fn guard_ok(flag_word: u32) -> bool {
    (flag_word >> 8) as u8 <= MAX_GUARD
}

/// Cost length L = max(S, chord) (2.5).
pub fn road_cost_length(s: f32, chord: f32) -> f32 {
    s.max(chord)
}

/// The "closed to" mask of a node side (route-advisor 12.1): bits 5-7 leaving along the forward item,
/// 28-30 along the backward item.
pub fn closed_mask(node_flags: u32, dir: u32) -> u8 {
    (if dir == FWD { node_flags >> 5 } else { node_flags >> 28 } & 7) as u8
}

/// The country byte of a node side: byte 1 forward, byte 2 backward.
pub fn country(node_flags: u32, dir: u32) -> u8 {
    (if dir == FWD { node_flags >> 8 } else { node_flags >> 16 }) as u8
}

/// The four event flags of a prefab connection: OR over the curves of its chain (route-advisor 12.3).
pub fn chain_events(curves: &[load::Curve], chain: &[u16], prefab_flags: u32) -> u32 {
    let mut f = 0;
    for &c in chain {
        let Some(c) = curves.get(usize::from(c)) else { continue };
        if prefab_flags & PREFAB_LIGHTS != 0 && c.semaphore != -1 {
            f |= flag::SEMAPHORE;
        }
        if c.stop {
            f |= flag::STOP;
        }
        let swap = prefab_flags & PREFAB_SWAP_SIDES != 0;
        if c.flags & CURVE_RIGHT_BLINKER != 0 {
            f |= if swap { flag::OPP_TURN } else { flag::OWN_TURN };
        }
        if c.flags & CURVE_LEFT_BLINKER != 0 {
            f |= if swap { flag::OWN_TURN } else { flag::OPP_TURN };
        }
    }
    f
}

/// The world transform of a prefab item: its first map node carries the descriptor's origin node
/// (as `wts-world` places the prefab model). Returns (rotation, translation).
pub fn placement(origin: ([f32; 3], [f32; 3]), node_pos: P3, node_rot: [f32; 4]) -> ([f64; 4], P3) {
    let dir = origin.1.map(f64::from);
    let yaw = (-dir[0]).atan2(-dir[2]);
    let rot = qmul(q64(node_rot), [(-yaw * 0.5).cos(), 0.0, (-yaw * 0.5).sin(), 0.0]);
    let at = sub(node_pos, qrot(rot, origin.0.map(f64::from)));
    (rot, at)
}

struct Builder<'a> {
    raw: &'a Raw,
    defs: &'a Defs,
    p: Params,
    raw_node: HashMap<u64, u32>,
    /// Raw node index → graph node.
    gnode: Vec<u32>,
    nodes: Vec<GNode>,
    edges: Vec<GEdge>,
    /// Counters for the report.
    side_misses: usize,
}

impl Builder<'_> {
    fn node(&self, g: u32) -> &GNode {
        &self.nodes[g as usize]
    }

    /// Which side of map node `g` item `uid` is on; `fallback` when the node lists it on neither.
    fn side(&mut self, g: u32, uid: u64, fallback: u32) -> u32 {
        let n = &self.nodes[g as usize];
        if n.fwd == uid {
            FWD
        } else if n.back == uid {
            BACK
        } else {
            self.side_misses += 1;
            fallback
        }
    }

    fn chord(&self, a: u32, b: u32) -> f32 {
        place::chord(place::to_fixed(self.node(a).pos), place::to_fixed(self.node(b).pos))
    }

    fn push(&mut self, e: GEdge) {
        self.edges.push(e);
    }

    fn road(&mut self, item: u32, r: &crate::build::RawRoad) {
        let (Some(&ra), Some(&rb)) = (self.raw_node.get(&r.n0), self.raw_node.get(&r.n1)) else { return };
        let (a, b) = (self.gnode[ra as usize], self.gnode[rb as usize]);
        let Some(look) = self.defs.looks.get(&r.look) else { return };
        let na = &self.raw.nodes[ra as usize];
        // 14.2: the stored length is the item's `length` field, unchanged.
        let s = r.length;
        let chord = self.chord(a, b);
        let l = road_cost_length(s, chord);
        let item_vars = ItemVariants { rvar: r.rvar, lvar: r.lvar, rtv: r.rtv, ltv: r.ltv };
        // Section 4: the country is byte 1 of the first node's flags, for both directions.
        let ctry = (na.flags >> 8) as u8;
        let tc = self.p.tc(na.flags);
        let slow = na.flags & cost::NODE_SLOW != 0;
        let left_hand = road_mirrored(r.hflags, 0);
        for forward in [true, false] {
            // route-advisor 1.3: lanes_right run first node → second in right-hand traffic.
            let right = forward != left_hand;
            let lanes = side_lanes(look, item_vars, right);
            if lanes.is_empty() {
                continue;
            }
            let (from, to) = if forward { (a, b) } else { (b, a) };
            let d_from = self.side(from, r.uid, if forward { FWD } else { BACK });
            let d_to_item = self.side(to, r.uid, if forward { BACK } else { FWD });
            let (ff, tf) = (self.node(from).flags, self.node(to).flags);
            let mut flags = 0;
            if slow {
                flags |= flag::SLOW;
                if (ff | tf) & cost::NODE_CITY != 0 || r.hflags & ROAD_CITY != 0 {
                    flags |= flag::CITY;
                }
            }
            if lanes.len() < 2 {
                flags |= flag::NARROW;
            }
            if r.rflags & ROAD_GPS_AVOID != 0 {
                flags |= flag::GPS_AVOID;
            }
            let class = self.defs.classes.get(&lanes[0]).cloned();
            let city = flags & flag::CITY != 0;
            let v0 = match &class {
                Some(c) => {
                    flags |= flag::KNOWN_CLASS;
                    cost::base_speed(true, self.defs.limits.limit(ctry, c, city), None, self.p.v_fast)
                }
                None => cost::base_speed(false, None, self.defs.limits.lowest(ctry, city), self.p.v_fast),
            };
            let g = cost::ground(&self.p, l, tc, v0, flags);
            let dist = tc * s;
            self.push(GEdge {
                from: from * 2 + d_from,
                to: to * 2 + (1 - d_to_item),
                item,
                kind: ekind::ROAD,
                flags,
                closed: closed_mask(ff, d_from),
                class: class_code(class.as_deref()),
                country: ctry,
                tc,
                s,
                l,
                cost: g.cost,
                t: g.t,
                dist: f64::from(dist),
                time: f64::from(cost::entry_time(&self.p, dist, v0, flags)),
                ferry: false,
            });
        }
    }

    fn prefab(&mut self, item: u32, pi: usize, first_vnode: u32) {
        let p = &self.raw.prefabs[pi];
        let Some(def) = self.defs.prefabs.get(&p.model) else { return };
        let n = def.nodes.len();
        if n == 0 || p.nodes.is_empty() {
            return;
        }
        let origin = usize::from(p.origin) % n;
        let map_node = |desc: usize| -> u32 {
            let slot = (desc + n - origin) % n;
            p.nodes.get(slot).and_then(|u| self.raw_node.get(u)).map_or(NONE, |&r| self.gnode[r as usize])
        };
        // The graph node of each nav index: a map node for a control node, else a vnode.
        let mut vcount = 0;
        let gn: Vec<u32> = def
            .nav
            .iter()
            .map(|nn| {
                if nn.kind == 0 {
                    map_node(usize::from(nn.index))
                } else {
                    vcount += 1;
                    first_vnode + vcount - 1
                }
            })
            .collect();
        let node0 = p.nodes.first().and_then(|u| self.raw_node.get(u)).map(|&r| r as usize);
        let Some(node0) = node0 else { return };
        let n0flags = self.raw.nodes[node0].flags;
        let n0g = self.gnode[node0];
        let tc = self.p.tc(n0flags);
        let slow = n0flags & cost::NODE_SLOW != 0;
        let n0side = if n0g == NONE { FWD } else { self.side(n0g, p.uid, FWD) };
        let ctry0 = (n0flags >> 8) as u8;
        let closed0 = closed_mask(n0flags, n0side);
        for (a, nn) in def.nav.iter().enumerate() {
            let ga = gn[a];
            if ga == NONE {
                continue;
            }
            let mut seen: Vec<u16> = Vec::new();
            for c in &nn.connections {
                if seen.contains(&c.to) {
                    continue;
                }
                seen.push(c.to);
                let Some(&gb) = gn.get(usize::from(c.to)) else { continue };
                if gb == NONE {
                    continue;
                }
                // The shortest of the connections listed for this pair; file order wins ties (12.2).
                let best = nn.connections.iter().filter(|x| x.to == c.to).fold(c, |m, x| if x.length < m.length { x } else { m });
                let a_map = def.nav[a].kind == 0;
                let b_map = def.nav[usize::from(c.to)].kind == 0;
                let d_from = if a_map { self.side(ga, p.uid, FWD) } else { FWD };
                let d_to = if b_map { 1 - self.side(gb, p.uid, FWD) } else { FWD };
                let (ff, tf) = (if a_map { self.node(ga).flags } else { 0 }, if b_map { self.node(gb).flags } else { 0 });
                let mut flags = chain_events(&def.curves, &best.curves, p.hflags);
                if slow {
                    flags |= flag::SLOW;
                    if (ff | tf) & cost::NODE_CITY != 0 || p.hflags & PREFAB_CITY != 0 {
                        flags |= flag::CITY;
                    }
                }
                if p.hflags & PREFAB_ROUNDABOUT != 0 {
                    flags |= flag::ROUNDABOUT;
                }
                if def.avoid {
                    flags |= flag::GPS_AVOID;
                }
                if def.special && !def.avoid {
                    flags |= flag::SPECIAL;
                }
                let s = best.length;
                let l = s.max(self.chord(ga, gb));
                let closed = if a_map { closed_mask(ff, d_from) } else { closed0 };
                let ctry = ctry0;
                let v0 = cost::base_speed(false, None, self.defs.limits.lowest(ctry, flags & flag::CITY != 0), self.p.v_fast);
                let g = cost::ground(&self.p, l, tc, v0, flags);
                let dist = tc * s;
                self.push(GEdge {
                    from: ga * 2 + d_from,
                    to: gb * 2 + d_to,
                    item,
                    kind: ekind::PREFAB,
                    flags,
                    closed,
                    class: CLASS_UNKNOWN,
                    country: ctry,
                    tc,
                    s,
                    l,
                    cost: g.cost,
                    t: g.t,
                    dist: f64::from(dist),
                    time: f64::from(cost::entry_time(&self.p, dist, v0, flags)),
                    ferry: false,
                });
            }
        }
    }
}

/// Speed class codes of [`GEdge::class`].
pub const CLASS_UNKNOWN: u8 = 0xff;
pub fn class_code(class: Option<&str>) -> u8 {
    match class {
        Some("freeway") => 0,
        Some("local_road") => 2,
        Some("divided_road") => 4,
        Some("rail_train") => 5,
        Some("rail_tram") => 6,
        Some(_) => 7,
        None => CLASS_UNKNOWN,
    }
}

/// Builds the graph.
pub fn build(vfs: &Vfs, jobs: &Jobs) -> Result<GpsGraph> {
    wts_trace::zone!("gps build");
    let map = raw_build::map_name(vfs)?;
    let raw = raw_build::load_raw(vfs, jobs, &map)?;
    let mut models: Vec<u64> = raw.prefabs.iter().filter(|p| prefab_kept(p.hflags)).map(|p| p.model).collect();
    models.sort_unstable();
    models.dedup();
    let defs = load::load(vfs, jobs, &map, &models);
    Ok(build_from(&raw, &defs))
}

/// Builds the graph from loaded items and definitions (gps-complete 2, graph build; 14.4, a node stored twice is read from the first copy loaded).
pub(crate) fn build_from(raw: &Raw, defs: &Defs) -> GpsGraph {
    // gps-complete 14.4: a node stored in both .base and .aux is read from the first copy loaded (the .base one).
    let mut raw_node: HashMap<u64, u32> = HashMap::with_capacity(raw.nodes.len());
    for (i, n) in raw.nodes.iter().enumerate() {
        raw_node.entry(n.uid).or_insert(i as u32);
    }
    let roads: Vec<usize> = (0..raw.roads.len()).filter(|&i| road_kept(raw.roads[i].hflags) && guard_ok(raw.roads[i].rflags)).collect();
    let prefabs: Vec<usize> = (0..raw.prefabs.len()).filter(|&i| prefab_kept(raw.prefabs[i].hflags) && guard_ok(raw.prefabs[i].hflags) && defs.prefabs.contains_key(&raw.prefabs[i].model)).collect();
    // Map nodes used by a kept item, in file order.
    let mut used = vec![false; raw.nodes.len()];
    let mut mark = |u: &u64| {
        if let Some(&i) = raw_node.get(u) {
            used[i as usize] = true;
        }
    };
    for &i in &roads {
        mark(&raw.roads[i].n0);
        mark(&raw.roads[i].n1);
    }
    for &i in &prefabs {
        raw.prefabs[i].nodes.iter().for_each(&mut mark);
    }
    let ferries: Vec<usize> = (0..raw.ferries.len()).filter(|&i| raw_node.contains_key(&raw.ferries[i].node)).collect();
    for &i in &ferries {
        mark(&raw.ferries[i].node);
    }
    let mut gnode = vec![NONE; raw.nodes.len()];
    let mut nodes: Vec<GNode> = Vec::new();
    for (i, n) in raw.nodes.iter().enumerate() {
        if used[i] {
            gnode[i] = nodes.len() as u32;
            nodes.push(GNode { pos: n.pos, uid: n.uid, vnode: u16::MAX, flags: n.flags, fwd: n.fwd, back: n.back, rot: n.rot });
        }
    }
    let map_nodes = nodes.len();
    // Vnodes: per kept prefab, its curve-end nav nodes, placed in the world.
    let mut first_vnode = vec![NONE; raw.prefabs.len()];
    for &pi in &prefabs {
        let p = &raw.prefabs[pi];
        let def = &defs.prefabs[&p.model];
        let n = def.nodes.len();
        let Some(&r0) = p.nodes.first().and_then(|u| raw_node.get(u)) else { continue };
        if n == 0 {
            continue;
        }
        let node0 = &raw.nodes[r0 as usize];
        let (opos, odir) = def.nodes[usize::from(p.origin) % n];
        let pl = place::placement(opos, odir, place::to_fixed(node0.pos), node0.rot);
        first_vnode[pi] = nodes.len() as u32;
        for (vi, nn) in def.nav.iter().enumerate() {
            if nn.kind == 0 {
                continue;
            }
            let end = def.curves.get(usize::from(nn.index)).map_or([0.0; 3], |c| c.end);
            let f = pl.vnode_fixed(end);
            let pos = [f[0] as f64 / 256.0, f[1] as f64 / 256.0, f[2] as f64 / 256.0];
            nodes.push(GNode { pos, uid: p.uid, vnode: vi as u16, flags: 0, fwd: 0, back: 0, rot: [1.0, 0.0, 0.0, 0.0] });
        }
    }
    let mut items: Vec<GItem> = Vec::with_capacity(roads.len() + prefabs.len() + ferries.len());
    let mut b = Builder { raw, defs, p: defs.params, raw_node, gnode, nodes, edges: Vec::new(), side_misses: 0 };
    for &ri in &roads {
        let item = items.len() as u32;
        let r = &raw.roads[ri];
        items.push(GItem { uid: r.uid, kind: ikind::ROAD, raw: ri as u32, node0: b.raw_node.get(&r.n0).map_or(NONE, |&x| b.gnode[x as usize]), node1: b.raw_node.get(&r.n1).map_or(NONE, |&x| b.gnode[x as usize]) });
        b.road(item, r);
    }
    for &pi in &prefabs {
        let item = items.len() as u32;
        let p = &raw.prefabs[pi];
        items.push(GItem { uid: p.uid, kind: ikind::PREFAB, raw: pi as u32, node0: p.nodes.first().and_then(|u| b.raw_node.get(u)).map_or(NONE, |&x| b.gnode[x as usize]), node1: NONE });
        if first_vnode[pi] != NONE {
            b.prefab(item, pi, first_vnode[pi]);
        }
    }
    let first_ferry_item = items.len();
    for &fi in &ferries {
        let f = &raw.ferries[fi];
        let g = b.gnode[b.raw_node[&f.node] as usize];
        items.push(GItem { uid: f.uid, kind: ikind::FERRY, raw: fi as u32, node0: g, node1: NONE });
    }
    super::ferry::add(&mut b.edges, &b.nodes, &items[first_ferry_item..], first_ferry_item as u32, raw, defs, &b.p, &b.raw_node, &b.gnode);
    // U-turn of every map node (2.2 step 1): the last neighbour of each state.
    // A ferry node gets no U-turn: its two self-edges are its reversal (2.6).
    let ferry_nodes: std::collections::HashSet<u32> = items[first_ferry_item..].iter().map(|it| it.node0).collect();
    for g in (0..map_nodes as u32).filter(|g| !ferry_nodes.contains(g)) {
        for d in [FWD, BACK] {
            let t = b.p.turn_back;
            b.edges.push(GEdge { from: g * 2 + d, to: g * 2 + (1 - d), item: NONE, kind: ekind::UTURN, flags: flag::UTURN, closed: 0, class: CLASS_UNKNOWN, country: 0, tc: 0.0, s: 0.0, l: 0.0, cost: t, t: 0.0, dist: 0.0, time: 0.0, ferry: false });
        }
    }
    let Builder { nodes, mut edges, side_misses, p, .. } = b;
    // Stored order: per state, in generation order (stable sort).
    edges.sort_by_key(|e| e.from);
    let states = nodes.len() * 2;
    let mut first = vec![0u32; states + 1];
    for e in &edges {
        first[e.from as usize + 1] += 1;
    }
    for i in 0..states {
        first[i + 1] += first[i];
    }
    let node_by_uid = nodes.iter().enumerate().map(|(i, n)| ((n.uid, n.vnode), i as u32)).collect();
    let mut g = GpsGraph { nodes, edges, first, items, node_by_uid, params: p, map_nodes, side_misses, snap: Default::default(), exits: HashMap::new(), navs: HashMap::new(), sides: Vec::new(), company: Default::default() };
    g.exits = raw_exits(raw, defs, &g);
    g.navs = raw_navs(raw, defs, &g);
    g.sides = road_sides(raw, defs, &g);
    g.snap = super::snap::Index::build(&g);
    g.company = super::company::Index::build(raw, defs, &g);
    g
}

/// Lane sides of every road item (7.8 step 2c), parallel to the items.
fn road_sides(raw: &Raw, defs: &Defs, g: &GpsGraph) -> Vec<Option<super::RoadSides>> {
    g.items
        .iter()
        .map(|it| {
            if it.kind != ikind::ROAD {
                return None;
            }
            let r = &raw.roads[it.raw as usize];
            let look = defs.looks.get(&r.look)?;
            let vars = ItemVariants { rvar: r.rvar, lvar: r.lvar, rtv: r.rtv, ltv: r.ltv };
            let left_hand = road_mirrored(r.hflags, 0);
            Some(super::RoadSides { left_hand, fwd_lanes: !side_lanes(look, vars, !left_hand).is_empty(), back_lanes: !side_lanes(look, vars, left_hand).is_empty() })
        })
        .collect()
}

/// The navigation curves of every kept prefab in world space with their target navigation nodes (7.8 step 3): the
/// curve's own vnode (the nav node of type 1 that indexes it), else the map node of the descriptor node the curve runs into.
fn raw_navs(raw: &Raw, defs: &Defs, g: &GpsGraph) -> HashMap<u64, Vec<super::GeoCurve>> {
    let raw_node: HashMap<u64, usize> = raw.nodes.iter().enumerate().rev().map(|(i, n)| (n.uid, i)).collect();
    let mut out = HashMap::new();
    for it in g.items.iter().filter(|it| it.kind == ikind::PREFAB) {
        let p = &raw.prefabs[it.raw as usize];
        let Some(def) = defs.prefabs.get(&p.model) else { continue };
        let Some(&r0) = p.nodes.first().and_then(|u| raw_node.get(u)) else { continue };
        let n = def.nodes.len();
        if n == 0 || def.curves.is_empty() {
            continue;
        }
        let origin = usize::from(p.origin) % n;
        let (rot, at) = placement(def.nodes[origin], raw.nodes[r0].pos, raw.nodes[r0].rot);
        let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let vote: f64 = def.curves.iter().map(|c| dot(qrot(q64(c.start_rot), raw_build::FORWARD), sub(c.end.map(f64::from), c.start.map(f64::from)))).sum();
        let facing = if vote < 0.0 { -1.0 } else { 1.0 };
        let curves = def
            .curves
            .iter()
            .enumerate()
            .map(|(ci, c)| {
                let (p0, p1) = (add(at, qrot(rot, c.start.map(f64::from))), add(at, qrot(rot, c.end.map(f64::from))));
                let dir = |q: [f32; 4]| qrot(rot, qrot(q64(q), raw_build::FORWARD.map(|v| v * facing)));
                let vnode = def.nav.iter().position(|nn| nn.kind != 0 && usize::from(nn.index) == ci).and_then(|vi| g.node_by_uid.get(&(p.uid, vi as u16)).copied());
                let map = || {
                    let ni = def.outputs.iter().position(|o| o.contains(&(ci as u32)))?;
                    let uid = p.nodes.get((ni + n - origin) % n)?;
                    g.node_by_uid.get(&(*uid, u16::MAX)).copied()
                };
                super::GeoCurve { p0, p1, d0: dir(c.start_rot), d1: dir(c.end_rot), target: vnode.or_else(map).unwrap_or(NONE) }
            })
            .collect();
        out.insert(p.uid, curves);
    }
    out
}

/// Prefab exit points (map points with nav flag 0x400) in world space, per prefab uid.
fn raw_exits(raw: &Raw, defs: &Defs, g: &GpsGraph) -> HashMap<u64, Vec<[f64; 3]>> {
    let raw_node: HashMap<u64, usize> = raw.nodes.iter().enumerate().map(|(i, n)| (n.uid, i)).collect();
    let mut out = HashMap::new();
    for it in g.items.iter().filter(|it| it.kind == ikind::PREFAB) {
        let p = &raw.prefabs[it.raw as usize];
        let Some(def) = defs.prefabs.get(&p.model) else { continue };
        let Some(&r0) = p.nodes.first().and_then(|u| raw_node.get(u)) else { continue };
        if def.exits.is_empty() || def.nodes.is_empty() {
            continue;
        }
        // 9.3c (pass 13): the exit is placed by the item placement of 14.1 in f32 and read as double cell x 512 + local.
        let (opos, odir) = def.nodes[usize::from(p.origin) % def.nodes.len()];
        let pl = place::placement(opos, odir, place::to_fixed(raw.nodes[r0].pos), raw.nodes[r0].rot);
        let world = |e: &[f32; 3]| {
            let w = place::cell_add(pl.at, place::split(place::rotate1(*e, pl.q_item)));
            [f64::from(w.cx) * 512.0 + f64::from(w.x), f64::from(w.y), f64::from(w.cz) * 512.0 + f64::from(w.z)]
        };
        out.insert(p.uid, def.exits.iter().map(world).collect());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s2_1_hidden_and_secret_items_dropped() {
        // gps-complete 1, 12 (graph-build role; item 2: drop hidden and secret items before the build)
        // gps-complete 2: hidden and secret items are dropped. gps-complete 15.3: the "hide in UI map" flag is road bit 25 and prefab bit 17, the same bits as 3.5 step 3.
        assert!(road_kept(0));
        assert!(!road_kept(ROAD_HIDDEN));
        assert!(!road_kept(ROAD_SECRET));
        assert!(prefab_kept(PREFAB_ROUNDABOUT));
        assert!(!prefab_kept(PREFAB_HIDDEN));
        assert!(!prefab_kept(PREFAB_SECRET));
    }

    #[test]
    fn s2_2_positions_fixed_point_half_away_from_zero() {
        assert_eq!(fixed([1.0 / 512.0, -1.0 / 512.0, 0.001]), [1.0 / 256.0, -1.0 / 256.0, 0.0]);
        assert_eq!(fixed([10.5 / 256.0, -10.5 / 256.0, 3.0]), [11.0 / 256.0, -11.0 / 256.0, 3.0]);
    }

    #[test]
    fn s12_3_closed_mask_by_side() {
        let f = 0b001 << 5 | 0b110 << 28;
        assert_eq!(closed_mask(f, FWD), 1);
        assert_eq!(closed_mask(f, BACK), 6);
    }

    #[test]
    fn s12_3_chain_events_or_over_curves() {
        let c = |flags, semaphore, stop| load::Curve { start: [0.0; 3], end: [0.0; 3], start_rot: [1.0, 0.0, 0.0, 0.0], end_rot: [1.0, 0.0, 0.0, 0.0], flags, semaphore, stop };
        let curves = vec![c(CURVE_RIGHT_BLINKER, -1, false), c(0, 2, false), c(CURVE_LEFT_BLINKER, -1, true)];
        assert_eq!(chain_events(&curves, &[0], 0), flag::OWN_TURN);
        assert_eq!(chain_events(&curves, &[1], 0), 0, "semaphore needs prefab bit 19");
        assert_eq!(chain_events(&curves, &[1], PREFAB_LIGHTS), flag::SEMAPHORE);
        assert_eq!(chain_events(&curves, &[0, 1, 2], PREFAB_LIGHTS), flag::OWN_TURN | flag::SEMAPHORE | flag::OPP_TURN | flag::STOP);
        assert_eq!(chain_events(&curves, &[0], PREFAB_SWAP_SIDES), flag::OPP_TURN, "bit 22 swaps the sides");
        assert_eq!(chain_events(&curves, &[2], PREFAB_SWAP_SIDES), flag::OWN_TURN | flag::STOP);
    }

    #[test]
    fn s2_4_country_by_side() {
        let f = 7 << 8 | 9 << 16;
        assert_eq!(country(f, FWD), 7);
        assert_eq!(country(f, BACK), 9);
    }

    // ---- items 21-27 of spec section 12 (gps-complete.md 14.x) ----

    use crate::build::{RawFerry, RawNode, RawPrefab, RawRoad};

    fn rnode(uid: u64, x: f64, flags: u32, fwd: u64) -> RawNode {
        RawNode { uid, pos: [x, 0.0, 0.0], rot: [1.0, 0.0, 0.0, 0.0], back: 0, fwd, flags }
    }
    fn rroad(uid: u64, n0: u64, n1: u64, rflags: u32, length: f32) -> RawRoad {
        RawRoad { uid, kdop: [0.0; 10], hflags: 0, rflags, look: 1, n0, n1, rvar: 0, lvar: 0, rtv: 0, ltv: 0, length }
    }
    fn test_defs() -> Defs {
        let mut looks = HashMap::new();
        looks.insert(1, load::LookLanes { right: vec!["lane.r".into(), "lane.r2".into()], left: vec!["lane.l".into(), "lane.l2".into()], ..Default::default() });
        Defs { prefabs: HashMap::new(), looks, classes: HashMap::new(), limits: Default::default(), ferries: Vec::new(), params: Params::default() }
    }

    #[test]
    fn s14_3_dlc_guard_passes_zero_and_one_to_57() {
        // gps-complete 14.3
        // Example: road 0x5c2f54524ac1000a, road flag word 0xd23b80 -> guard 0x3b = 59 -> left out.
        assert!(guard_ok(0));
        assert!(guard_ok(57 << 8 | 0x80));
        assert!(!guard_ok(0xd23b80));
        assert!(!guard_ok(58 << 8) && !guard_ok(65 << 8));
    }

    #[test]
    fn s14_3_failing_guard_road_left_out_of_the_graph() {
        // gps-complete 14.3
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, 0, 7), rnode(2, 100.0, 0, 0)];
        raw.roads = vec![rroad(7, 1, 2, 0xd23b80, 100.0)];
        let g = build_from(&raw, &test_defs());
        assert!(g.edges.iter().all(|e| e.kind != ekind::ROAD), "guard 59 road kept");
        raw.roads = vec![rroad(7, 1, 2, 0x3880, 100.0)];
        let g = build_from(&raw, &test_defs());
        assert_eq!(g.edges.iter().filter(|e| e.kind == ekind::ROAD).count(), 2);
    }

    #[test]
    fn s14_4_repeated_node_id_reads_the_first_copy() {
        // gps-complete 14.7 (read only from the dump: first node copy)
        // gps-complete 14.4
        // .base copy flags 0x121205 (no slow), .aux copy 0x3121204 (slow + city); the first one is used.
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, 0x121205, 7), rnode(2, 100.0, 0, 0), rnode(1, 0.0, 0x3121204, 7)];
        raw.roads = vec![rroad(7, 1, 2, 0, 100.0)];
        let g = build_from(&raw, &test_defs());
        assert_eq!(g.nodes.len(), 2);
        let e = g.edges.iter().find(|e| e.kind == ekind::ROAD).unwrap();
        assert_eq!(e.tc, 20.0, "the .aux copy would be slow time (tc 3)");
        assert_eq!(e.flags & (flag::SLOW | flag::CITY), 0);
    }

    #[test]
    fn s4_country_is_byte_one_of_the_first_node_for_both_directions() {
        // Log line 2087060: node 0 country 0 while the other end says 25 -> both directions use node 0.
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, 7 << 8 | 9 << 16, 7), rnode(2, 100.0, 25 << 8 | 25 << 16, 7)];
        raw.roads = vec![rroad(7, 1, 2, 0, 100.0)];
        let g = build_from(&raw, &test_defs());
        let roads: Vec<_> = g.edges.iter().filter(|e| e.kind == ekind::ROAD).collect();
        assert_eq!(roads.len(), 4 - 2);
        assert!(roads.iter().all(|e| e.country == 7));
    }

    // gps-complete 14.2.
    #[test]
    fn s14_2_stored_length_is_the_file_value_and_cost_length_the_f32_chord() {
        // gps-complete 14.5 (road file length and f32 chord rows of the full-dump check)
        // Log line 280037, road 0x5a8df9a11bb90001: file 48.238197, chord 53.542469 -> L = 53.54247.
        let a = place::to_fixed([2_913_651.0 / 256.0, 0.0, -3_546_212.0 / 256.0]);
        let b = place::to_fixed([2_900_022.0 / 256.0, 0.0, -3_547_671.0 / 256.0]);
        assert_eq!(a, [2_913_651, 0, -3_546_212]);
        let chord = place::chord(a, b);
        assert!((chord - 53.542_47).abs() < 1e-5, "{chord}");
        assert_eq!(road_cost_length(48.238_197, chord), chord);
        // A file length above the chord is kept as L.
        assert_eq!(road_cost_length(60.0, chord), 60.0);
        // The graph stores S unchanged.
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, 0, 7), rnode(2, 100.0, 0, 0)];
        raw.roads = vec![rroad(7, 1, 2, 0, 48.238_197)];
        let g = build_from(&raw, &test_defs());
        let e = g.edges.iter().find(|e| e.kind == ekind::ROAD).unwrap();
        assert_eq!(e.s, 48.238_197);
        assert_eq!(e.l, 100.0);
    }

    #[test]
    fn s2_6_ferry_node_has_two_self_edges_and_no_uturn_and_land_ferry_uses_port_prefab_tc() {
        // Log line 794564: port prefab tc 3 -> 0.36 x 30.6 x 3 x L / 3 (897.844 for L 81.503654).
        let l = 81.503_654f32;
        assert!((0.36 * 30.6 * 3.0 * l / 3.0 - 897.844).abs() < 0.01);
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, cost::NODE_SLOW, 7), rnode(2, 50.0, 0, 0), rnode(3, 0.0, 0, 0)];
        raw.nodes[2].pos = [0.0, 0.0, 80.0];
        raw.roads = vec![rroad(7, 1, 2, 0, 50.0)];
        raw.prefabs = vec![RawPrefab { uid: 9, kdop: [0.0; 10], hflags: 0, model: 0, nodes: vec![1], origin: 0, profile: 0 }];
        raw.ferries = vec![RawFerry { uid: 5, kdop: [0.0; 10], hflags: 0, port: 0, prefab: 9, node: 3 }];
        let g = build_from(&raw, &test_defs());
        let f = g.find_node(3, u16::MAX).unwrap();
        let from_ferry: Vec<_> = g.edges.iter().filter(|e| e.from / 2 == f).collect();
        assert!(from_ferry.iter().all(|e| e.kind != ekind::UTURN));
        assert_eq!(from_ferry.iter().filter(|e| e.kind == ekind::FERRY && e.to / 2 == f && e.l == 0.0 && e.cost == 0.0).count(), 2);
        let lf = g.edges.iter().find(|e| e.kind == ekind::LAND_FERRY).unwrap();
        assert_eq!(lf.tc, 3.0, "tc of the port prefab's first node (slow), not 20");
        assert!((lf.cost - 0.36 * 30.6 * 3.0 * lf.l / 3.0).abs() < 1e-3);
    }

    #[test]
    fn s2_6_land_ferry_states_follow_the_port_prefab_side() {
        // Worked example: land node 0x48E15DA0474B0003, forward item = the port prefab -> enters backward.
        assert_eq!(super::super::ferry::land_states(0x45DA_49E8_528D_1193, 0x45DA_49E8_528D_1193), (BACK, FWD));
        assert_eq!(super::super::ferry::land_states(0x1234, 0x45DA_49E8_528D_1193), (FWD, BACK));
        // In the graph: node 1 lists the port prefab 9 forward and the road 7 backward.
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, 0, 9), rnode(2, 50.0, 0, 0), rnode(3, 0.0, 0, 0)];
        raw.nodes[0].back = 7;
        raw.nodes[1].back = 0;
        raw.nodes[1].fwd = 7;
        raw.nodes[2].pos = [0.0, 0.0, 80.0];
        raw.roads = vec![rroad(7, 2, 1, 0, 50.0)];
        raw.prefabs = vec![RawPrefab { uid: 9, kdop: [0.0; 10], hflags: 0, model: 0, nodes: vec![1], origin: 0, profile: 0 }];
        raw.ferries = vec![RawFerry { uid: 5, kdop: [0.0; 10], hflags: 0, port: 0, prefab: 9, node: 3 }];
        let g = build_from(&raw, &test_defs());
        let (land, f) = (g.find_node(1, u16::MAX).unwrap(), g.find_node(3, u16::MAX).unwrap());
        let lf: Vec<_> = g.edges.iter().filter(|e| e.kind == ekind::LAND_FERRY).collect();
        assert!(lf.iter().any(|e| e.from == f * 2 + FWD && e.to == land * 2 + BACK), "ferry -> land enters the state leaving along the road");
        assert!(lf.iter().any(|e| e.from == land * 2 + FWD && e.to == f * 2 + FWD), "land -> ferry boards from the state heading into the port prefab");
        // The entered state has a way on: the road out of node 1 (the old rule entered the U-turn-only state).
        assert!(g.edges_from(land * 2 + BACK).iter().any(|e| e.kind == ekind::ROAD));
    }

    fn one_way_defs() -> Defs {
        let mut d = test_defs();
        d.looks.insert(2, load::LookLanes { right: vec!["lane.r".into()], left: vec![], ..Default::default() });
        d
    }

    #[test]
    fn s3_5_road_points_pass_by_lane_list_direction_or_through_the_other_item() {
        // Road 7 (1 -> 2) one-way: point 0 has a forward lane list, point 1 has no backward one.
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, 0, 7), rnode(2, 50.0, 0, 0), rnode(3, 100.0, 0, 0)];
        raw.nodes[1].back = 7;
        raw.roads = vec![RawRoad { look: 2, ..rroad(7, 1, 2, 0, 50.0) }];
        let g = build_from(&raw, &one_way_defs());
        let it = &g.company.items[0];
        assert_eq!(it.points.iter().map(|p| (p.own, p.pass)).collect::<Vec<_>>(), vec![(true, true), (false, false)]);
        // A second road 8 (2 -> 3) with lanes both ways gives node 2 a way out: road 7's point 1 passes through it.
        raw.nodes[1].fwd = 8;
        raw.roads.push(rroad(8, 2, 3, 0, 50.0));
        raw.nodes[2].back = 8;
        let g = build_from(&raw, &one_way_defs());
        assert!(g.company.items[0].points[1].pass);
        let n2 = g.find_node(2, u16::MAX).unwrap();
        let q = g.company.query(super::super::company::p32([49.0, 0.0, 0.0])).unwrap();
        assert_eq!(q.node, n2);
    }

    #[test]
    fn s3_5_a_hidden_item_at_the_node_fails_it_and_a_truck_closed_item_is_skipped() {
        // Node 2 joins road 7 and a hidden road 8 (dropped at 2.1): node 2 never counts.
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, 0, 7), rnode(2, 50.0, 0, 8), rnode(3, 100.0, 0, 0)];
        raw.nodes[1].back = 7;
        raw.nodes[2].back = 8;
        raw.roads = vec![rroad(7, 1, 2, 0, 50.0), RawRoad { hflags: ROAD_HIDDEN, ..rroad(8, 2, 3, 0, 50.0) }];
        let g = build_from(&raw, &test_defs());
        let n1 = g.find_node(1, u16::MAX).unwrap();
        assert_eq!(g.company.query(super::super::company::p32([49.0, 0.0, 0.0])).map(|q| q.node), Some(n1));
        // Node 0's forward "closed to" bits (5-7) hold the truck bit: road 7 is skipped before its points.
        raw.nodes[0].flags = 1 << 5;
        let g = build_from(&raw, &test_defs());
        assert!(g.company.items[0].skip);
        assert_eq!(g.company.query(super::super::company::p32([49.0, 0.0, 0.0])), None);
    }

    fn two_node_prefab(conns: [usize; 2]) -> load::PrefabNav {
        use super::super::ppdnav::{Connection, NavNode};
        let rec = |i: u16, k: usize| NavNode { kind: 0, index: i, connections: (0..k).map(|_| Connection { to: 1 - i, length: 10.0, curves: vec![] }).collect() };
        load::PrefabNav {
            nodes: vec![([0.0, 0.0, 0.0], [0.0, 0.0, -1.0]), ([0.0, 0.0, -10.0], [0.0, 0.0, -1.0])],
            outputs: vec![vec![], vec![]],
            curves: vec![],
            nav: vec![rec(0, conns[0]), rec(1, conns[1])],
            exits: vec![],
            avoid: false,
            special: false,
        }
    }

    #[test]
    fn s3_5_prefab_points_are_control_records_and_an_isolated_prefab_never_gives_a_node() {
        let mut defs = test_defs();
        defs.prefabs.insert(40, two_node_prefab([1, 0]));
        let mut raw = Raw::default();
        raw.nodes = vec![rnode(1, 0.0, 0, 9), rnode(2, 0.0, 0, 9)];
        raw.nodes[1].pos = [0.0, 0.0, -10.0];
        raw.prefabs = vec![RawPrefab { uid: 9, kdop: [0.0; 10], hflags: 0, model: 40, nodes: vec![1, 2], origin: 0, profile: 0 }];
        let g = build_from(&raw, &defs);
        let pi = g.items.iter().position(|it| it.uid == 9).unwrap();
        assert!(g.company.items[pi].skip, "no neighbour on any node: isolated");
        // A road joins node 2 from behind: no longer isolated. Record 0 has a connection, record 1 none.
        raw.nodes.push(rnode(3, 0.0, 0, 0));
        raw.nodes[2].pos = [0.0, 0.0, -60.0];
        raw.nodes[1].back = 7;
        raw.nodes[2].fwd = 0;
        raw.nodes[2].back = 0;
        raw.roads = vec![RawRoad { look: 2, ..rroad(7, 3, 2, 0, 50.0) }];
        raw.nodes[2].fwd = 7;
        let mut defs2 = one_way_defs();
        defs2.prefabs.insert(40, two_node_prefab([1, 0]));
        let g = build_from(&raw, &defs2);
        let pi = g.items.iter().position(|it| it.uid == 9).unwrap();
        let it = &g.company.items[pi];
        assert!(!it.skip);
        assert_eq!(it.points.iter().map(|p| p.own).collect::<Vec<_>>(), vec![true, false]);
        // Record 1 (node 2) fails by itself and the road 3 -> 2 has no lane leaving node 2 (its point 1): node 2 fails.
        assert!(!it.points[1].pass);
        // The prefab point position is the placed control node: node 0 at the origin, node 1 10 m along -z.
        assert_eq!(it.points[1].pos, [0.0, 0.0, -10.0]);
    }

    fn variant(token: u64, names: &[u64], right: &[&str], left: &[&str]) -> load::Variant {
        load::Variant { token, names: names.to_vec(), right: right.iter().map(|s| s.to_string()).collect(), left: left.iter().map(|s| s.to_string()).collect() }
    }
    fn tmpl_look() -> load::LookLanes {
        load::LookLanes {
            right: vec!["own.r".into()],
            left: vec!["own.l".into()],
            template_right: true,
            template_left: false,
            variants: vec![variant(0, &[10], &["first.r"], &[]), variant(0, &[10, 11], &["last.r"], &["last.l"]), variant(0, &[12], &[], &["x.l"]), variant(5, &[], &["tok5.r"], &[])],
        }
    }

    #[test]
    fn s14_6_variants_searched_last_to_first_by_token_and_name() {
        // gps-complete 14.6
        let look = tmpl_look();
        // Token 0, name 10: the later of the two matching variants wins.
        let it = ItemVariants { rvar: 0, lvar: 0, rtv: 10, ltv: 0 };
        assert_eq!(side_lanes(&look, it, true), &vec!["last.r".to_string()]);
        // An empty name list matches any name; token 5.
        assert_eq!(side_lanes(&look, ItemVariants { rvar: 5, rtv: 99, ..Default::default() }, true), &vec!["tok5.r".to_string()]);
        // No hit keeps the look's own lanes.
        assert_eq!(side_lanes(&look, ItemVariants { rvar: 0, rtv: 99, ..Default::default() }, true), &vec!["own.r".to_string()]);
        // The token's top bit is ignored.
        assert_eq!(side_lanes(&look, ItemVariants { rvar: 5 | 1 << 63, ..Default::default() }, true), &vec!["tok5.r".to_string()]);
    }

    #[test]
    fn s14_6_left_side_without_template_left_uses_right_token_and_name() {
        let look = tmpl_look();
        let it = ItemVariants { rvar: 0, lvar: 77, rtv: 11, ltv: 99 };
        assert_eq!(side_lanes(&look, it, false), &vec!["last.l".to_string()]);
        // With a template_left the left token and left name are used (no hit -> own lanes).
        let with_left = load::LookLanes { template_left: true, ..tmpl_look() };
        assert_eq!(side_lanes(&with_left, it, false), &vec!["own.l".to_string()]);
    }

    #[test]
    fn s14_6_hit_without_lanes_for_the_side_keeps_the_looks_lanes() {
        // Variant named 12 lists left lanes only: the right side keeps the look's own lanes (step 5, 743 dump edges).
        let look = tmpl_look();
        let it = ItemVariants { rvar: 0, lvar: 0, rtv: 12, ltv: 0 };
        assert_eq!(side_lanes(&look, it, true), &vec!["own.r".to_string()]);
    }

    #[test]
    fn s14_6_utah_ful_brk_brk_local_road_time() {
        // Utah 0x2A250A5CFCCE0001: local_road, truck limit 65 mph = 29.0576 m/s, tc 20, L 67.9692 -> time 51.980434.
        let p = Params::default();
        let v0 = cost::base_speed(true, Some(65.0 * load::MPH), None, p.v_fast);
        let g = cost::ground(&p, 67.9692, 20.0, v0, flag::KNOWN_CLASS);
        assert!((g.t - 51.980_434).abs() < 2e-3, "{}", g.t);
    }
}

/// A text description of one road or prefab item and its definitions (diagnostics for `wts-nav gps item`).
pub fn describe_item(vfs: &Vfs, jobs: &Jobs, uid: u64) -> Result<String> {
    let map = raw_build::map_name(vfs)?;
    let raw = raw_build::load_raw(vfs, jobs, &map)?;
    let mut out = String::new();
    let node = |u: u64| raw.nodes.iter().find(|n| n.uid == u).map(|n| format!("{u:#x} pos {:?} flags {:#x} fwd {:#x} back {:#x}", n.pos, n.flags, n.fwd, n.back)).unwrap_or_default();
    if let Some(r) = raw.roads.iter().find(|r| r.uid == uid) {
        let defs = load::load(vfs, jobs, &map, &[]);
        let look = defs.looks.get(&r.look);
        out += &format!("road {uid:#x} hflags {:#x} rflags {:#x} look {} lanes {:?}\n", r.hflags, r.rflags, wts_formats::token_text(r.look), look);
        if let Some(l) = look {
            for lane in l.right.iter().chain(&l.left) {
                out += &format!("  lane {lane} class {:?}\n", defs.classes.get(lane));
            }
        }
        out += &format!("  n0 {}\n  n1 {}\n", node(r.n0), node(r.n1));
    }
    if let Some(p) = raw.prefabs.iter().find(|p| p.uid == uid) {
        out += &format!("prefab {uid:#x} hflags {:#x} model {} origin {}\n", p.hflags, wts_formats::token_text(p.model), p.origin);
        for u in &p.nodes {
            out += &format!("  node {}\n", node(*u));
        }
    }
    Ok(out)
}

/// The road item's variant fields that pick lanes (gps-complete 14.6 step 3).
#[derive(Debug, Clone, Copy, Default)]
pub struct ItemVariants {
    pub rvar: u64,
    pub lvar: u64,
    pub rtv: u64,
    pub ltv: u64,
}

/// The lanes of one side of a road with template variants (spec 14.6): token and name by the side's rule,
/// variants searched last to first for the token with an empty or matching name list; a hit that lists no
/// lanes for the side, and no hit, keep the look's own lanes.
pub fn side_lanes(look: &load::LookLanes, item: ItemVariants, right: bool) -> &Vec<String> {
    let (token, name) = if right {
        (item.rvar, if look.template_right { Some(item.rtv) } else { None })
    } else if look.template_left {
        (item.lvar, Some(item.ltv))
    } else {
        (item.rvar, if look.template_right { Some(item.rtv) } else { None })
    };
    const TOP: u64 = 1 << 63;
    let (token, own) = (token & !TOP, if right { &look.right } else { &look.left });
    for v in look.variants.iter().rev() {
        if v.token & !TOP == token && (v.names.is_empty() || name.is_some_and(|n| v.names.contains(&n))) {
            let lanes = if right { &v.right } else { &v.left };
            return if lanes.is_empty() { own } else { lanes };
        }
    }
    own
}

/// Whether a road is mirrored (left-hand traffic), gps-complete 15.2: header flag bit 15, unless the road look carries
/// an override integer (1 forces not mirrored, 2 forces mirrored; 0 or absent keeps the flag). Which look field holds
/// the override is not identified, so callers pass 0 today; stock `usa` has no road with bit 15 set.
pub fn road_mirrored(hflags: u32, look_override: u32) -> bool {
    match look_override {
        1 => false,
        2 => true,
        _ => hflags & ROAD_LEFT_HAND != 0,
    }
}

#[cfg(test)]
mod mirrored_tests {
    use super::*;

    #[test]
    fn s15_2_mirrored_is_bit_15_unless_the_look_overrides() {
        // gps-complete 15 (data gaps closed: mirrored road)
        // gps-complete 15.2
        assert!(!road_mirrored(0, 0));
        assert!(road_mirrored(ROAD_LEFT_HAND, 0));
        assert!(!road_mirrored(ROAD_LEFT_HAND, 1), "1 forces not mirrored");
        assert!(road_mirrored(0, 2), "2 forces mirrored");
    }
}
