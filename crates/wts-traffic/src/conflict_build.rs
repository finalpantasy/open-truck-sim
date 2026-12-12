//! Production builder of the junction conflict map: prefab descriptors of the prefabs near a spot to
//! [`ConflictMap`] (traffic-complete 22.10). Reads files; run it at start-up or in a job, never in a frame.

use std::collections::{BTreeSet, HashMap};

use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_nav::{Graph, kind};

use crate::conflict::{ConflictMap, IntersectionRecord, parse_intersections};

/// Every prefab edge of each item that has an edge starting within `radius` of `center` (x, z), by edge index.
pub fn prefab_edges_near(g: &Graph, center: [f64; 2], radius: f64) -> Vec<u32> {
    let mut items = BTreeSet::new();
    for e in 0..g.edges.len() as u32 {
        if g.edges[e as usize].kind == kind::PREFAB {
            let p = g.point(e, 0);
            if (p[0] - center[0]).hypot(p[2] - center[1]) <= radius {
                items.insert(g.edges[e as usize].item);
            }
        }
    }
    (0..g.edges.len() as u32).filter(|&e| g.edges[e as usize].kind == kind::PREFAB && items.contains(&g.edges[e as usize].item)).collect()
}

/// Intersection records of every prefab model the edges name, keyed by the graph's def (name index).
pub fn read_records(vfs: &Vfs, defs: &WorldDefs, g: &Graph, edges: &[u32]) -> HashMap<u16, Vec<IntersectionRecord>> {
    let wanted: BTreeSet<u16> = edges.iter().map(|&e| g.edges[e as usize].def).collect();
    let mut out = HashMap::new();
    for def in wanted {
        let Some(ppd) = defs.prefabs.get(g.name(u32::from(def))).and_then(|u| u.get("prefab_desc")) else { continue };
        let Ok(bytes) = vfs.read(ppd) else { continue };
        let recs = parse_intersections(&bytes);
        if !recs.is_empty() {
            out.insert(def, recs);
        }
    }
    out
}

/// The map of the prefabs within `radius` of `center`.
pub fn build_near(vfs: &Vfs, defs: &WorldDefs, g: &Graph, center: [f64; 2], radius: f64) -> ConflictMap {
    wts_trace::zone!("traffic conflict map");
    let edges = prefab_edges_near(g, center, radius);
    let recs = read_records(vfs, defs, g, &edges);
    ConflictMap::build_for(g, &edges, &|d| recs.get(&d).map(Vec::as_slice), &|e| g.edges[e as usize].priority() as u8)
}
