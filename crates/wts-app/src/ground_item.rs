//! The map item the truck stands on, as stock's GPS reads it (gps-complete.md 15.1).
//!
//! Stock keeps the item on the vehicle and refreshes it on a timer (every 0.1 s and on placement): one ray from 1.0 m
//! above the vehicle origin, 4.0 m along the vehicle's own down axis, against the static collision of map items. The
//! drive runs that ray (`wts_drive::Truck`, [`TruckState::ground_item`], [`TruckState::ground_hit`]). Here, on each
//! new test:
//! - no hit: the item stays as it was (pass 15: stock writes nothing);
//! - a hit road or prefab that is not hidden on the UI map (road item flag bit 25, prefab item flag bit 17) is the item;
//! - else (other ground, or a hidden road or prefab) a nearest-item query around the physics body origin over the items
//!   that pass the same check, with stock's nearest-lane-point visitor (nearest lane point, kept below 4.0 m squared
//!   distance), gives the item, kept only when its road look or prefab model has `invisible: true`
//!   (`def/world/road_look*.sii`, `def/world/prefab*.sii`);
//! - else there is none.
//!
//! Ours, noted: the query is centered on our physics body origin, which is the truck origin (stock's body offset C for
//! the player truck is not read). Our collision tags only road and prefab ground with an item, so an untagged hit
//! stands for "another map item" and goes to the query; stock's rare hit on a body with no map item keeps the item.
//! Not built (no spec number for them): the visitor's other branch ("or under a slope limit") and whether the 3.0 m
//! query size is the box's full edge or half of it; the 2 m distance limit lies inside either box.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use wts_drive::TruckState;
use wts_formats::vfs::Vfs;
use wts_freight::gps_locate::Under;
use wts_nav::{Graph, kind};

/// Road header flag: hidden on the UI map (15.1, 15.3).
const ROAD_HIDDEN: u32 = 1 << 25;
/// Prefab header flag: hidden on the UI map (15.1, 15.3).
const PREFAB_HIDDEN: u32 = 1 << 17;
/// The fallback's nearest-lane-point visitor keeps a point below this squared distance, m² (15.1, pass 4).
const NEAR_D2: f32 = 4.0;

/// The road looks and prefab models with `invisible: true`, by map token.
#[derive(Default)]
struct Invisible {
    looks: HashSet<String>,
    prefabs: HashSet<String>,
}

static INVISIBLE: OnceLock<Invisible> = OnceLock::new();

/// Units of every `def/world/<stem>*.sii` whose bool `invisible` is true, by token.
fn invisible_units(vfs: &Vfs, stem: &str) -> HashSet<String> {
    let (files, _) = vfs.list("def/world");
    let mut out = HashSet::new();
    for f in files.iter().filter(|f| f.starts_with(stem) && f.ends_with(".sii")) {
        for u in wts_formats::defs::units(vfs, &format!("def/world/{f}")) {
            if u.get("invisible").is_some_and(|v| v.trim() == "true") {
                out.insert(u.short_name().to_string());
            }
        }
    }
    out
}

/// Reads the `invisible` flags once (a few hundred definition files).
pub fn prepare(vfs: &Vfs) {
    INVISIBLE.get_or_init(|| Invisible { looks: invisible_units(vfs, "road_look"), prefabs: invisible_units(vfs, "prefab") });
}

/// What the rule needs of one road or prefab item of the lane graph.
#[derive(Clone, Copy)]
struct Info {
    prefab: bool,
    hidden: bool,
    invisible: bool,
}

/// The lane graph's road and prefab items by uid.
fn infos(graph: &Graph) -> HashMap<u64, Info> {
    let inv = INVISIBLE.get();
    let name = |i: u32| graph.names.get(i as usize).map_or("", String::as_str);
    let mut out = HashMap::new();
    for e in graph.edges.iter() {
        let Some(item) = graph.items.get(e.item as usize) else { continue };
        let info = match e.kind {
            kind::ROAD => Info {
                prefab: false,
                hidden: item.aux & ROAD_HIDDEN != 0,
                invisible: inv.is_some_and(|v| graph.looks.get(usize::from(e.def)).is_some_and(|l| v.looks.contains(name(l.name)))),
            },
            kind::PREFAB => Info { prefab: true, hidden: item.flags & PREFAB_HIDDEN != 0, invisible: inv.is_some_and(|v| v.prefabs.contains(name(u32::from(e.def)))) },
            _ => continue,
        };
        out.entry(item.uid).or_insert(info);
    }
    out
}

/// The item under the truck, refreshed when the drive has made a new ground test.
#[derive(Default)]
pub struct GroundItem {
    infos: Option<HashMap<u64, Info>>,
    checks: Option<u32>,
    under: Option<Under>,
}

impl GroundItem {
    /// The item under the truck as of the drive's last ground test.
    pub fn under(&mut self, graph: &Graph, truck: &TruckState) -> Option<Under> {
        if self.checks == Some(truck.ground_checks) {
            return self.under;
        }
        self.checks = Some(truck.ground_checks);
        if !truck.ground_hit {
            return self.under;
        }
        let infos = self.infos.get_or_insert_with(|| infos(graph));
        let hit = infos.get(&truck.ground_item).filter(|i| truck.ground_item != 0 && !i.hidden);
        self.under = match hit {
            Some(i) => Some(Under { uid: truck.ground_item, prefab: i.prefab }),
            None => {
                let shown = |uid: u64| infos.get(&uid).is_some_and(|i| !i.hidden);
                graph
                    .nearest_by(truck.position, 1.0, |e| (e.kind == kind::ROAD || e.kind == kind::PREFAB) && graph.items.get(e.item as usize).is_some_and(|it| shown(it.uid)))
                    .filter(|h| h.distance * h.distance < NEAR_D2)
                    .and_then(|h| {
                        let uid = graph.items[graph.edges[h.edge as usize].item as usize].uid;
                        let i = infos.get(&uid)?;
                        i.invisible.then_some(Under { uid, prefab: i.prefab })
                    })
            }
        };
        self.under
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s15_1_one_answer_per_ground_test() {
        // No lane graph and no item: none, and the answer stays until the drive tests again.
        let g = Graph::default();
        let mut gi = GroundItem::default();
        let mut t = TruckState { ground_checks: 1, ground_item: 0x60372D312A0B0015, ground_hit: true, ..TruckState::default() };
        assert!(gi.under(&g, &t).is_none(), "an item the lane graph does not have is not the item");
        t.ground_checks = 1;
        gi.under = Some(Under { uid: 7, prefab: false });
        assert_eq!(gi.under(&g, &t).map(|u| u.uid), Some(7), "same test, same answer");
        t.ground_checks = 2;
        t.ground_hit = false;
        assert_eq!(gi.under(&g, &t).map(|u| u.uid), Some(7), "a miss keeps the item (pass 15)");
        t.ground_checks = 3;
        t.ground_hit = true;
        assert!(gi.under(&g, &t).is_none(), "a new hit answers again");
    }
}
