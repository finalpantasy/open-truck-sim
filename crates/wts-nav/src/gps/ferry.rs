//! Ferry edges (spec `gps-complete.md` 2.6 and 4, route-advisor 2.5).
//!
//! Each ferry item is a node. Ferry ↔ ferry: one edge per `conn.<from>.<to>` unit, L = straight distance
//! between the ferry nodes, cost = 60 × T × v_fast / 3 (612 T), entry distance km × 1000, entry time T × 60;
//! plus two self edges of L 0 and cost 0. Land ↔ ferry: straight line between the ferry node and each
//! land node of the ferry's port prefab, cost 0.36 × v_fast × tc × L / 3.

use std::collections::HashMap;

use super::cost::{self, Params};
use super::graph::{BACK, CLASS_UNKNOWN, FWD};
use super::load::Defs;
use super::{GEdge, GItem, GNode, NONE, ekind};
use super::place;
use crate::build::Raw;

#[allow(clippy::too_many_arguments)]
pub(crate) fn add(edges: &mut Vec<GEdge>, nodes: &[GNode], ferries: &[GItem], first_item: u32, raw: &Raw, defs: &Defs, p: &Params, raw_node: &HashMap<u64, u32>, gnode: &[u32]) {
    let port_of: HashMap<String, usize> = ferries.iter().enumerate().map(|(i, it)| (wts_formats::token_text(raw.ferries[it.raw as usize].port), i)).collect();
    let prefab_nodes: HashMap<u64, &Vec<u64>> = raw.prefabs.iter().map(|q| (q.uid, &q.nodes)).collect();
    let chord = |a: u32, b: u32| place::chord(place::to_fixed(nodes[a as usize].pos), place::to_fixed(nodes[b as usize].pos));
    let blank = |from, to, item, kind, l: f32, c: f32| GEdge { from, to, item, kind, flags: 0, closed: 0, class: CLASS_UNKNOWN, country: 0, tc: 0.0, s: l, l, cost: c, t: 0.0, dist: 0.0, time: 0.0, ferry: false };
    for (i, it) in ferries.iter().enumerate() {
        let f = &raw.ferries[it.raw as usize];
        let g = it.node0;
        let item = first_item + i as u32;
        // Section 4: tc of the land-side item that links to the ferry, the port prefab (its first node's flags).
        let port_tc = prefab_nodes.get(&f.prefab).and_then(|ns| ns.first()).and_then(|u| raw_node.get(u)).map_or(p.tc_normal, |&r| p.tc(raw.nodes[r as usize].flags));
        // Land nodes: the map nodes of the port prefab.
        let land: Vec<u32> = prefab_nodes.get(&f.prefab).map_or(Vec::new(), |ns| ns.iter().filter_map(|u| raw_node.get(u)).map(|&r| gnode[r as usize]).filter(|&x| x != NONE && x != g).collect());
        for &x in &land {
            let n = &nodes[x as usize];
            let l = chord(g, x);
            let tc = port_tc;
            let c = cost::land_ferry(p, 0, l, tc, tc);
            let dist = tc * l;
            // 2.6 (pass 11): ferry -> land enters the state that leaves away from the port prefab (backward when
            // the port prefab is the node's forward item, else forward); land -> ferry leaves from the state that
            // heads into the port prefab.
            let (arrive, board) = land_states(n.fwd, f.prefab);
            let mut e = blank(g * 2 + FWD, x * 2 + arrive, item, ekind::LAND_FERRY, l, c);
            e.tc = tc;
            e.dist = f64::from(dist);
            e.time = f64::from(dist / cost::V_NO_ITEM);
            edges.push(e.clone());
            e.from = x * 2 + board;
            e.to = g * 2 + FWD;
            edges.push(e);
        }
        for conn in defs.ferries.iter().filter(|c| port_of.get(&c.from) == Some(&i)) {
            let Some(&j) = port_of.get(&conn.to) else { continue };
            let h = ferries[j].node0;
            let l = chord(g, h);
            let mut e = blank(g * 2 + FWD, h * 2 + FWD, item, ekind::FERRY, l, cost::ferry(p, 0, l, conn.minutes));
            e.s = conn.km * 1000.0;
            e.dist = f64::from(conn.km) * 1000.0;
            e.time = f64::from(conn.minutes) * 60.0;
            e.ferry = true;
            edges.push(e);
        }
        for (a, b) in [(FWD, BACK), (BACK, FWD)] {
            edges.push(blank(g * 2 + a, g * 2 + b, item, ekind::FERRY, 0.0, 0.0));
        }
    }
}

/// The land node's states of a land <-> ferry pair (2.6): (state entered from the ferry, state boarding from).
/// `fwd`: the land node's forward item; `port`: the port prefab every land node of the ferry lists.
pub fn land_states(fwd: u64, port: u64) -> (u32, u32) {
    if fwd == port { (BACK, FWD) } else { (FWD, BACK) }
}
