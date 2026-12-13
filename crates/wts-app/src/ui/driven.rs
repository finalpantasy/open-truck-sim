//! Roads the truck has driven, painted over the map's gray in the game's
//! `road_discovered_color` (`/def/map_data.sii`): stock shows a road or a junction in that
//! color from the moment the truck is on it.
//!
//! There is no profile, so a run starts with nothing driven. The advisor looks up the lane under
//! the truck four times a second; the first time a map item (a road or a junction) comes up, its
//! lanes are built as the map builds them and appended to the overlay's second line set, which
//! the maps draw over the first. Marking an item allocates nothing once the two scratch lists
//! have grown to the largest item met.
//!
//! Limits: the second line set holds `wts_render::overlay::MAX_ADDED_LINES` segments; after
//! that, newly driven roads stay gray. Nothing is saved between runs.

use wts_nav::Graph;
use wts_render::overlay::{MapSeg, Overlay};

pub struct Driven {
    /// One bit per map item: already painted.
    seen: Vec<u64>,
    segs: Vec<MapSeg>,
    pts: Vec<[f32; 2]>,
    scratch: Vec<[f32; 2]>,
    color: [u8; 4],
    /// What the road bands are built from (map.rs).
    roads: std::sync::Arc<super::map::RoadMap>,
    /// The second line set is full.
    full: bool,
}

impl Driven {
    pub fn new(graph: &Graph, color: [u8; 4], roads: std::sync::Arc<super::map::RoadMap>) -> Driven {
        let items = graph.edges.iter().map(|e| e.item).max().map_or(0, |m| m as usize + 1);
        Driven { seen: vec![0; items.div_ceil(64)], segs: Vec::with_capacity(512), pts: Vec::with_capacity(256), scratch: Vec::with_capacity(256), color, roads, full: false }
    }

    /// What the map is built from.
    pub fn roads(&self) -> &super::map::RoadMap {
        &self.roads
    }

    /// The truck has been on map item `item`.
    pub fn seen(&self, item: u32) -> bool {
        self.seen.get((item / 64) as usize).is_some_and(|w| w >> (item % 64) & 1 != 0)
    }

    /// The truck is on lane `edge`: paints the lane's item if it is new.
    pub fn visit(&mut self, o: &mut Overlay, graph: &Graph, edge: u32) {
        let Some(e) = graph.edges.get(edge as usize) else { return };
        let (word, bit) = ((e.item / 64) as usize, 1u64 << (e.item % 64));
        if self.full || self.seen.get(word).is_none_or(|w| w & bit != 0) {
            return;
        }
        self.seen[word] |= bit;
        // An item's lanes lie side by side in the edge list.
        let same = |i: u32| graph.edges.get(i as usize).is_some_and(|x| x.item == e.item && x.sector == e.sector);
        let (mut lo, mut hi) = (edge, edge);
        while lo > 0 && same(lo - 1) {
            lo -= 1;
        }
        while same(hi + 1) {
            hi += 1;
        }
        self.segs.clear();
        for i in lo..=hi {
            super::map::item_segments(graph, &self.roads, i, self.color, &mut self.segs, &mut self.pts, &mut self.scratch);
        }
        // A prefab is drawn from its map points (map.rs prefab_segments); its polygons take the
        // discovered colours through [`Driven::seen`].
        if e.kind == wts_nav::kind::PREFAB {
            super::map::prefab_segments(graph, &self.roads, e.item, self.color, &mut self.segs);
        }
        self.full = !o.add_lines(&self.segs);
    }
}
