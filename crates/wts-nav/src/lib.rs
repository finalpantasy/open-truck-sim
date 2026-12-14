//! Lane-level navigation graph of a whole map, built from the player's install.
//!
//! An [`Edge`] is one drivable lane segment: a road item's lane between its two
//! nodes, or one navigation curve of a prefab. Ferry and train links are edges
//! without drivable geometry. Each edge lists what may follow it: lane
//! continuations and prefab turns, and the neighbor lane of the same road
//! ([`link`]).
//!
//! Storage: edges are grouped by the 4,000 m sector their first point falls in
//! ([`SectorInfo`] gives each sector's edge and point ranges), and points are
//! `f32` offsets from that sector's corner, so a world position is an `f64`
//! sector origin plus a small offset and keeps its precision anywhere on the
//! map. The file written by [`cache`] stores the same arrays.
//!
//! Sources of the format knowledge (see `build.rs` for the details):
//! the SCS modding wiki (map format, prefab descriptor, unit files),
//! ts-map (MIT), ConverterPIX (LGPL-3.0) and truckermudgeon/maps (GPL-3.0).

pub mod alt;
pub mod build;
pub mod cache;
pub mod mapshape;
pub mod gps;
pub mod query;
pub mod svg;
pub mod table;
pub use table::Table;

use bytemuck::{Pod, Zeroable};

/// Sector edge in meters.
pub const SECTOR_SIZE: f64 = 4000.0;
/// Cells of the nearest-lane grid along one sector edge.
pub const CELLS: i32 = 64;
/// Edge of one grid cell in meters.
pub const CELL_SIZE: f64 = SECTOR_SIZE / CELLS as f64;
pub const NONE: u32 = u32::MAX;

/// [`Edge::kind`] values.
pub mod kind {
    /// A lane of a road item.
    pub const ROAD: u8 = 0;
    /// A navigation curve of a prefab.
    pub const PREFAB: u8 = 1;
    /// A ferry link between two ports; no drivable geometry.
    pub const FERRY: u8 = 2;
    /// A train link between two terminals; no drivable geometry.
    pub const TRAIN: u8 = 3;
}

/// [`Edge::flags`] bits.
pub mod eflag {
    /// Road lane that runs from the item's second node to its first.
    pub const REVERSE: u16 = 1;
    /// Road lane of a left-hand-traffic road.
    pub const LEFT_HAND: u16 = 2;
    /// The road has lanes in one direction only.
    pub const ONE_WAY: u16 = 4;
    /// The lane's type is not one road vehicles use (rails, trams and such).
    pub const NOT_ROAD_LANE: u16 = 8;
    /// Nothing continues this lane.
    pub const DEAD_END: u16 = 16;
    /// Nothing leads into this lane.
    pub const NO_PREDECESSOR: u16 = 32;
    /// A continuation of this lane was matched by the wide tolerance (a merge
    /// or a lane that starts beside the road), not end to start.
    pub const LOOSE_LINK: u16 = 64;
    /// The lane's item is not joined to the main network by the map's own
    /// node topology (scenery roads, closed-off areas).
    pub const OFF_NETWORK: u16 = 128;
    /// The lane is in the largest group of lanes that can all reach each other
    /// driving forward (ferry and train links included): the drivable network.
    pub const MAIN: u16 = 256;
    /// Driving forward from the drivable network gets to this lane.
    pub const FROM_MAIN: u16 = 512;
    /// Driving forward from this lane gets to the drivable network.
    pub const TO_MAIN: u16 = 1024;
    /// Stock's route planner never enters this lane: its road is hidden from the UI map (item flag bit 25) or
    /// secret (bit 16), or its prefab is hidden (bit 17) or secret (bit 5). Spec world-content-2.md section 22.1.
    pub const HIDDEN: u16 = 2048;
    /// The lane's map item is slow-time: its node 0 has flag bit 25 (cities). Spec route-advisor.md 1.5.
    pub const SLOW_TIME: u16 = 4096;
    /// The start node's vehicle restriction field closes the lane to trucks (job-offers-answers.md 11.2).
    pub const TRUCK_CLOSED: u16 = 8192;
    /// Slow-time and in a city (job-offers-answers.md 11.8 (1)): the route planner takes the urban speed limit.
    pub const IN_CITY: u16 = 16384;
    /// A roundabout prefab (prefab item header bit 3, 11.8 (4)): the planner's cost x2.
    pub const ROUNDABOUT: u16 = 32768;
}

/// The time compression of a lane by its flags (route-advisor.md): 3 on slow-time items, else 19.
/// A length shown to the player (and the job distance) is this times the map metres.
pub fn time_compression(edge_flags: u16) -> f64 {
    if edge_flags & eflag::SLOW_TIME != 0 { 3.0 } else { 19.0 }
}

/// Successor entries pack an edge id (low 30 bits) with how it is reached.
pub mod link {
    pub const CONTINUE: u32 = 0;
    /// The neighbor lane to the left in the direction of travel.
    pub const CHANGE_LEFT: u32 = 1;
    /// The neighbor lane to the right in the direction of travel.
    pub const CHANGE_RIGHT: u32 = 2;
    pub const SHIFT: u32 = 30;
    pub const MASK: u32 = (1 << SHIFT) - 1;
    pub fn edge(v: u32) -> u32 {
        v & MASK
    }
    pub fn kind(v: u32) -> u32 {
        v >> SHIFT
    }
}

/// Prefab navigation curve flag bits, as named by SCS Blender Tools
/// (`io_scs_tools/consts.py`, class `PNCF`) and ConverterPIX. Bits not listed
/// here stay available raw in [`Edge::curve_flags`].
pub mod curve {
    pub const FORCE_NO_BLINKER: u32 = 0x0000_0004;
    pub const RIGHT_BLINKER: u32 = 0x0000_0008;
    pub const LEFT_BLINKER: u32 = 0x0000_0010;
    pub const SMALL_VEHICLES: u32 = 0x0000_0020;
    pub const LARGE_VEHICLES: u32 = 0x0000_0040;
    pub const PRIORITY_MASK: u32 = 0x000F_0000;
    pub const PRIORITY_SHIFT: u32 = 16;
    pub const LOW_PROBABILITY: u32 = 0x0000_2000;
    pub const LIMIT_DISPLACEMENT: u32 = 0x0000_4000;
    pub const ADDITIVE_PRIORITY: u32 = 0x0000_8000;
}

/// One lane segment. 44 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Edge {
    /// First point in [`Graph::points`].
    pub first_point: u32,
    /// First entry in [`Graph::succ`].
    pub succ_start: u32,
    /// Centerline length in meters. For ferry and train links: the crossing's
    /// distance, never less than the straight line between the ports.
    pub length: f32,
    /// Index into [`Graph::items`]: the road, prefab or ferry map item.
    pub item: u32,
    /// Raw flag word of the prefab curve ([`curve`]); 0 for other kinds.
    pub curve_flags: u32,
    /// Index into [`Graph::sectors`]; points are relative to its corner.
    pub sector: u32,
    pub point_count: u16,
    /// [`eflag`] bits.
    pub flags: u16,
    /// Road: index into [`Graph::looks`]. Prefab: name index of the prefab
    /// model token. Ferry: name index of the destination port.
    pub def: u16,
    /// Road: name index of the lane type (`traffic_lane...`), else `u16::MAX`.
    pub lane_type: u16,
    /// Prefab curve: name index of its traffic rule token, `u16::MAX` for none.
    pub traffic_rule: u16,
    /// Road: lane number counted from the road's center line, 0 innermost.
    /// Prefab: the curve's index in the descriptor.
    pub lane: i16,
    pub succ_count: u8,
    /// [`kind`].
    pub kind: u8,
    /// Speed limit for cars in km/h, 0 where the data gives none.
    pub speed_kph: u8,
    /// Prefab curve: slot in the prefab's semaphore table, -1 for none.
    pub semaphore: i8,
    /// Speed limit for trucks in km/h, 0 where the data gives none.
    pub truck_kph: u8,
    /// Country id from the map node the lane starts at (`country_id` in
    /// `def/country`), 0 for none.
    pub country: u8,
    /// `reserved[0]` holds the [`nlink`] bits (stock's node-link flags); `reserved[1]` the [`mflag`] bits.
    pub reserved: [u8; 2],
}

/// [`Edge::node_links`] bits: whether the map item the lane belongs to has an item beyond its
/// end nodes. The map stores, for each node, the item on its backward side and the item on its
/// forward side (`backward_item_uid`, `forward_item_uid`; SCS modding wiki, map format `.base`
/// node record; read the same way by ts-map and the SCS Blender Tools map importers). One of
/// the two is the lane's own item; "unlinked" means the other one is 0.
pub mod nlink {
    /// The node the lane starts at has no item beyond the lane's own item.
    pub const START_UNLINKED: u8 = 1;
    /// The node the lane ends at has no item beyond the lane's own item.
    pub const END_UNLINKED: u8 = 2;
}

/// What the UI map needs of the lane's map item header flags (`Edge::reserved[1]`).
pub mod mflag {
    /// Road item header bit 16, "secret" (TruckLib `RoadFlags`): the map draws it in dash blocks
    /// (spec gps-map-draw.md R1).
    pub const ROAD_SECRET: u8 = 1;
    /// Road item header bit 25 or prefab bit 17, "hidden on the UI map".
    pub const UI_HIDDEN: u8 = 2;
    /// Prefab item header bit 5, "secret".
    pub const PREFAB_SECRET: u8 = 4;
}

impl Edge {
    /// The [`mflag`] bits.
    pub fn map_flags(&self) -> u8 {
        self.reserved[1]
    }
    /// The [`nlink`] bits.
    pub fn node_links(&self) -> u8 {
        self.reserved[0]
    }
    /// The start node has no item beyond the lane's own (stock's "unlinked" lane start).
    pub fn start_unlinked(&self) -> bool {
        self.reserved[0] & nlink::START_UNLINKED != 0
    }
    /// The end node has no item beyond the lane's own.
    pub fn end_unlinked(&self) -> bool {
        self.reserved[0] & nlink::END_UNLINKED != 0
    }
    /// Priority value of a prefab curve (the four `PRIORITY_MASK` bits).
    pub fn priority(&self) -> u32 {
        (self.curve_flags & curve::PRIORITY_MASK) >> curve::PRIORITY_SHIFT
    }
    /// Blinker hint of a prefab curve: -1 left, 1 right, 0 none.
    pub fn blinker(&self) -> i32 {
        if self.curve_flags & curve::LEFT_BLINKER != 0 {
            -1
        } else if self.curve_flags & curve::RIGHT_BLINKER != 0 {
            1
        } else {
            0
        }
    }
    pub fn has_signal(&self) -> bool {
        self.semaphore >= 0
    }
}

/// The map item an edge belongs to.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ItemInfo {
    pub uid: u64,
    /// Road: the road's own flag word, raw. Prefab and ferry: the item header's
    /// flag word, raw.
    pub flags: u32,
    /// Road: the item header's flag word, raw. Prefab: name index of the map
    /// item's semaphore profile (`u32::MAX` for none). Ferry: name index of the port.
    pub aux: u32,
    /// The item's stored bounding volume from the map file (`ItemHeader.kdop`; SCS modding wiki, map format item header; read
    /// the same way by ts-map and the SCS Blender Tools importers): five minimums then five maximums on the axes
    /// x, y, z, (x+z)/2 and (x-z)/2, world metres. All zero for an item without one.
    pub kdop: [f32; 10],
}

impl ItemInfo {
    /// The stored box on the four horizontal axes (x, z, (x+z)/2, (x-z)/2) as [min, max] pairs, the layout the gather tests use;
    /// `None` when the item stores no box (all zero).
    pub fn horizontal_bound(&self) -> Option<[f64; 8]> {
        let k = self.kdop.map(f64::from);
        if k.iter().all(|&v| v == 0.0) {
            return None;
        }
        Some([k[0], k[5], k[2], k[7], k[3], k[8], k[4], k[9]])
    }
}

/// A prefab exit map point (nav flag 0x400) in world space (job-offers-answers.md 11.9).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Exit {
    /// Uid of the prefab item.
    pub prefab: u64,
    pub pos: [f64; 3],
}

/// No road look ([`MapLine::looks`]).
pub const NO_MAP_LOOK: u16 = u16::MAX;

/// One stroke of a prefab's UI-map shape: two neighbouring map points of the prefab's `.ppd`
/// (record layout: SCS Blender Tools `exp/pip/map_point.py`, ts-map `TsPrefab.cs`) placed in world
/// space like its exits (spec gps-map-draw.md P1). Each end keeps what its half width is made of
/// (P2): the visual flags (road size bits 8-11, road offset bits 12-15, bit 16 "over") after the
/// auto-size rule, and for an auto-size point at a road the looks of the road items at its node.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct MapLine {
    pub a: [f64; 2],
    pub b: [f64; 2],
    /// Map item index, as [`Edge::item`].
    pub item: u32,
    pub visual: [u32; 2],
    /// Per end: up to two road look indices ([`Graph::looks`]), [`NO_MAP_LOOK`] for none.
    pub looks: [[u16; 2]; 2],
    /// The prefab item's header flags (bit 5 secret, bit 17 hidden on the UI map).
    pub item_flags: u32,
}

/// A filled prefab map-point polygon (spec gps-map-draw.md P3): `count` corners from `first` in
/// [`Graph::map_poly_pts`], in walk order; `visual` the flags of its first point (kind bits 17-19,
/// bit 16 "over").
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct MapPoly {
    pub item: u32,
    pub first: u32,
    pub count: u32,
    pub visual: u32,
}

/// A map node of a prefab item in world space (traffic-complete 2.2 other lane items, 27.55): the candidate a spawn point sits on. Map
/// node positions are the SCS map format's item node list (SCS wiki "Map" format: a prefab item stores its node uids; `.base`
/// nodes hold world positions).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PrefabNode {
    /// Uid of the prefab item.
    pub prefab: u64,
    pub pos: [f64; 3],
    /// The node's own forward direction in the ground plane (x, z), unit length (27.74 item 3).
    pub dir: [f32; 2],
}

/// Road look of a road item (`def/world/road_look*.sii`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct LookInfo {
    /// Name index of the look token.
    pub name: u32,
    pub lanes_left: u16,
    pub lanes_right: u16,
    /// `road_offset`: gap between the two directions, meters.
    pub offset: f32,
    /// `shoulder_size_left` / `shoulder_size_right`, -1 when absent.
    pub shoulder_left: f32,
    pub shoulder_right: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SectorInfo {
    pub x: i32,
    pub z: i32,
    pub edge_start: u32,
    pub edge_count: u32,
    pub point_start: u32,
    pub point_count: u32,
}

/// One slot of the nearest-lane hash grid (open addressing, `count == 0` is empty).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Cell {
    pub key: u64,
    pub start: u32,
    pub count: u32,
}

/// A centerline segment as the grid stores it: both ends relative to the
/// corner of the sector the cell lies in.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Seg {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub edge: u32,
    /// Distance along the edge at `a`.
    pub s0: f32,
}

#[derive(Default)]
pub struct Graph {
    pub map: String,
    /// Sorted by (x, z).
    pub sectors: Table<SectorInfo>,
    pub edges: Table<Edge>,
    pub succ: Table<u32>,
    pub points: Table<[f32; 3]>,
    pub items: Table<ItemInfo>,
    pub looks: Table<LookInfo>,
    pub names: Vec<String>,
    pub cells: Table<Cell>,
    pub segs: Table<Seg>,
    /// Landmark distances, [`alt::WIDTH`] per edge; empty when not built.
    pub alt: Table<f32>,
    /// Per edge: the item curve length the route advisor sums (route-advisor 2.2): road, the
    /// centre line node to node; prefab, the stored nav-curve length. Empty: use [`Edge::length`].
    pub curve_len: Table<f32>,
    /// Map nodes an offer route may start or end at (job-offers-answers.md 11.7 (3)), world position.
    pub snap_nodes: Table<[f64; 3]>,
    /// Per edge: index into [`Graph::snap_nodes`] of its start and end map node, `u32::MAX` for none.
    pub edge_snap: Table<[u32; 2]>,
    /// Per edge: slot position + 1 of a prefab curve in its start node's input slots and its end node's output slots (0 = none, or a road-connected node).
    pub edge_slot: Table<[u8; 2]>,
    /// Prefab exit points, by prefab uid, each prefab's in file order.
    pub exits: Table<Exit>,
    /// Map node positions of each prefab item, by prefab uid, each prefab's in the item's node order (file order).
    pub prefab_nodes: Table<PrefabNode>,
    /// Strokes between neighbouring prefab map points (what the UI map draws of a prefab), by item.
    pub map_lines: Table<MapLine>,
    /// Filled prefab map-point polygons, by item; their corners are in [`Graph::map_poly_pts`].
    pub map_polys: Table<MapPoly>,
    pub map_poly_pts: Table<[f64; 2]>,
    /// The build's table, as `wts-nav stats` prints it.
    pub report: String,
}

impl Graph {
    /// The map nodes of one prefab item (file order); empty when the uid is unknown.
    pub fn prefab_nodes_of(&self, uid: u64) -> &[PrefabNode] {
        let lo = self.prefab_nodes.partition_point(|n| n.prefab < uid);
        let hi = lo + self.prefab_nodes[lo..].partition_point(|n| n.prefab == uid);
        &self.prefab_nodes[lo..hi]
    }

    /// Bytes of the arrays held in the heap (built, or copied out of the mapped cache file by a change).
    pub fn heap_bytes(&self) -> u64 {
        fn b<T: bytemuck::Pod>(t: &Table<T>) -> u64 {
            if t.is_mapped() { 0 } else { std::mem::size_of_val(&t[..]) as u64 }
        }
        b(&self.sectors) + b(&self.edges) + b(&self.succ) + b(&self.points) + b(&self.items) + b(&self.looks) + b(&self.cells) + b(&self.segs) + b(&self.alt) + b(&self.curve_len) + b(&self.snap_nodes) + b(&self.edge_slot) + b(&self.edge_snap) + b(&self.exits) + b(&self.prefab_nodes)
            + b(&self.map_lines) + b(&self.map_polys) + b(&self.map_poly_pts)
    }

    /// The map lines of item `item` ([`Graph::map_lines`] is sorted by item).
    pub fn map_lines_of(&self, item: u32) -> &[MapLine] {
        let lo = self.map_lines.partition_point(|l| l.item < item);
        let hi = lo + self.map_lines[lo..].partition_point(|l| l.item == item);
        &self.map_lines[lo..hi]
    }

    /// The map polygons of item `item` ([`Graph::map_polys`] is sorted by item).
    pub fn map_polys_of(&self, item: u32) -> &[MapPoly] {
        let lo = self.map_polys.partition_point(|l| l.item < item);
        let hi = lo + self.map_polys[lo..].partition_point(|l| l.item == item);
        &self.map_polys[lo..hi]
    }

    /// World position of a sector's corner (x, z).
    #[inline]
    pub fn origin(&self, sector: u32) -> [f64; 2] {
        let s = &self.sectors[sector as usize];
        [f64::from(s.x) * SECTOR_SIZE, f64::from(s.z) * SECTOR_SIZE]
    }

    /// The edge's centerline, relative to its sector's corner.
    #[inline]
    pub fn local_points(&self, edge: u32) -> &[[f32; 3]] {
        let e = &self.edges[edge as usize];
        &self.points[e.first_point as usize..e.first_point as usize + e.point_count as usize]
    }

    /// World position of point `i` of an edge.
    #[inline]
    pub fn point(&self, edge: u32, i: usize) -> [f64; 3] {
        let e = &self.edges[edge as usize];
        let o = self.origin(e.sector);
        let p = self.points[e.first_point as usize + i];
        [o[0] + f64::from(p[0]), f64::from(p[1]), o[1] + f64::from(p[2])]
    }

    /// Packed successor entries of an edge ([`link`]).
    #[inline]
    pub fn successors(&self, edge: u32) -> &[u32] {
        let e = &self.edges[edge as usize];
        &self.succ[e.succ_start as usize..e.succ_start as usize + e.succ_count as usize]
    }

    pub fn name(&self, index: u32) -> &str {
        self.names.get(index as usize).map_or("", String::as_str)
    }

    /// Bytes held by the arrays.
    pub fn bytes(&self) -> usize {
        use std::mem::size_of_val as sz;
        sz(&self.sectors[..]) + sz(&self.edges[..]) + sz(&self.succ[..]) + sz(&self.points[..]) + sz(&self.items[..]) + sz(&self.looks[..]) + sz(&self.cells[..]) + sz(&self.segs[..]) + sz(&self.alt[..])
    }
}
