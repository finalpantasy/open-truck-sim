//! The route as stock's route elements, for the crossroad arrows (gps-map-draw.md 11.1, 12.5 AS7 to AS12).
//!
//! The shown route is a path of lanes. Here it is cut into the element list the arrow layer walks: node elements, path
//! elements (one per road or prefab traversal, with the path length `len`, the lane-change sign `lc`, the `short` flag and
//! `dist`, the running total of path lengths at its start) and markers (kind 3). Built once per search, on the worker.

use wts_nav::{Graph, eflag, kind, link};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A node entry (kind 0): takes the running total of path lengths at its place.
    Node,
    /// A road or prefab traversal (kind 1).
    Path,
    /// A kind 3 marker: draws nothing, adds no length, shortens the next path element.
    Marker,
}

#[derive(Clone, Debug)]
pub struct Element {
    pub kind: Kind,
    /// Cumulative path length at the element's start, metres.
    pub dist: f32,
    /// Path length of a path element, metres (0 for the others).
    pub len: f32,
    /// Lane change: +1 when the lane the element ends on lies further right of travel than the one it starts on, -1 further
    /// left, 0 none (AS9, AS11).
    pub lc: i8,
    /// The short spacing flag: a lane change (`lc` != 0) or the first path element after a marker (AS10).
    pub short: bool,
    /// The path's points (x east, z south), metres: the first lane's centerline.
    pub pts: Vec<[f32; 2]>,
}

fn change_of(graph: &Graph, a: u32, b: u32) -> Option<u32> {
    let ea = &graph.edges[a as usize];
    let eb = &graph.edges[b as usize];
    if ea.kind != kind::ROAD || eb.kind != kind::ROAD || ea.item != eb.item {
        return None;
    }
    let ks = graph
        .successors(a)
        .iter()
        .filter(|&&v| link::edge(v) == b)
        .map(|&v| link::kind(v));
    let mut change = None;
    for k in ks {
        if k == link::CONTINUE {
            return None;
        }
        change = Some(k);
    }
    change
}

fn points(graph: &Graph, e: u32) -> Vec<[f32; 2]> {
    (0..graph.edges[e as usize].point_count as usize)
        .map(|i| {
            let p = graph.point(e, i);
            [p[0] as f32, p[2] as f32]
        })
        .collect()
}

/// The elements of a lane `path` and, for each lane of the path, the index of the element it belongs to (`u32::MAX` for a
/// lane that makes none: ferry and train links, which stock reads as kind 2).
///
/// A lane change within one road item makes one path element on the first lane (AS8). An item with more than one lane
/// change is unread (open: RUN GPS-MULTI-LC): its element keeps the first lane's path with `lc` 0 and no short flag, so its
/// darts lie on the plain tangent.
pub fn build(graph: &Graph, path: &[u32]) -> (Vec<Element>, Vec<u32>) {
    let mut els: Vec<Element> = Vec::new();
    let mut of_lane = vec![u32::MAX; path.len()];
    let mut total = 0.0f32;
    let mut marker = false;
    let mut k = 0;
    while k < path.len() {
        let e = path[k];
        let edge = &graph.edges[e as usize];
        if edge.kind != kind::ROAD && edge.kind != kind::PREFAB {
            k += 1;
            continue;
        }
        // The stretch of lanes joined by lane changes.
        let (mut last, mut net, mut changes) = (k, 0i32, 0u32);
        while last + 1 < path.len() {
            match change_of(graph, path[last], path[last + 1]) {
                Some(link::CHANGE_RIGHT) => net += 1,
                Some(link::CHANGE_LEFT) => net -= 1,
                _ => break,
            }
            changes += 1;
            last += 1;
        }
        if els.is_empty() {
            els.push(Element {
                kind: Kind::Node,
                dist: 0.0,
                len: 0.0,
                lc: 0,
                short: false,
                pts: Vec::new(),
            });
        }
        let lc = if changes > 1 { 0 } else { net.signum() as i8 };
        let at = els.len() as u32;
        els.push(Element {
            kind: Kind::Path,
            dist: total,
            len: edge.length,
            lc,
            short: lc != 0 || marker,
            pts: points(graph, e),
        });
        marker = false;
        total += edge.length;
        of_lane[k..=last].fill(at);
        els.push(Element {
            kind: Kind::Node,
            dist: total,
            len: 0.0,
            lc: 0,
            short: false,
            pts: Vec::new(),
        });
        // Kind 3 (a): the road's end node has no item beyond it, yet the route goes on to another item (AS12).
        let end = &graph.edges[path[last] as usize];
        if end.kind == kind::ROAD
            && end.flags & eflag::NOT_ROAD_LANE == 0
            && end.end_unlinked()
            && last + 1 < path.len()
        {
            els.push(Element {
                kind: Kind::Marker,
                dist: total,
                len: 0.0,
                lc: 0,
                short: false,
                pts: Vec::new(),
            });
            els.push(Element {
                kind: Kind::Node,
                dist: total,
                len: 0.0,
                lc: 0,
                short: false,
                pts: Vec::new(),
            });
            marker = true;
        }
        k = last + 1;
    }
    (els, of_lane)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_nav::{Edge, SectorInfo};

    #[allow(clippy::too_many_arguments)]
    fn lane(first_point: u32, succ_start: u32, succ_count: u8, item: u32, kind: u8, length: f32, unlinked_end: bool) -> Edge {
        Edge {
            first_point,
            succ_start,
            length,
            item,
            curve_flags: 0,
            sector: 0,
            point_count: 2,
            flags: 0,
            def: 0,
            lane_type: 0,
            traffic_rule: u16::MAX,
            lane: 0,
            succ_count,
            kind,
            speed_kph: 0,
            semaphore: -1,
            truck_kph: 0,
            country: 0,
            reserved: [if unlinked_end { 2 } else { 0 }, 0],
        }
    }

    /// East at z 0 (lane A) and z 4 (lane B, right of travel) of road item 0, 100 m each, joined by lane changes;
    /// lane C continues B on road item 1 (its end node has no item beyond it); a prefab curve D follows on item 2; lane E
    /// continues D on road item 3.
    fn graph() -> Graph {
        let (change_right, change_left) = (link::CHANGE_RIGHT << link::SHIFT, link::CHANGE_LEFT << link::SHIFT);
        Graph {
            sectors: vec![SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 5, point_start: 0, point_count: 10 }].into(),
            points: vec![
                [0.0, 0.0, 0.0],
                [100.0, 0.0, 0.0],
                [0.0, 0.0, 4.0],
                [100.0, 0.0, 4.0],
                [100.0, 0.0, 4.0],
                [200.0, 0.0, 4.0],
                [200.0, 0.0, 4.0],
                [230.0, 0.0, 4.0],
                [230.0, 0.0, 4.0],
                [330.0, 0.0, 4.0],
            ]
            .into(),
            edges: vec![
                lane(0, 0, 1, 0, kind::ROAD, 100.0, false),
                lane(2, 1, 2, 0, kind::ROAD, 100.0, false),
                lane(4, 3, 1, 1, kind::ROAD, 100.0, true),
                lane(6, 4, 1, 2, kind::PREFAB, 30.0, false),
                lane(8, 0, 0, 3, kind::ROAD, 100.0, false),
            ]
            .into(),
            succ: vec![change_right | 1, change_left, 2, 3, 4].into(),
            ..Graph::default()
        }
    }

    fn kinds(els: &[Element]) -> Vec<Kind> {
        els.iter().map(|e| e.kind).collect()
    }

    #[test]
    fn a_lane_change_is_one_short_element_on_the_first_lane_with_the_sign_of_the_change() {
        let g = graph();
        let (els, of_lane) = build(&g, &[0, 1]);
        assert_eq!(kinds(&els), [Kind::Node, Kind::Path, Kind::Node]);
        assert_eq!((els[1].lc, els[1].short, els[1].len, els[1].dist), (1, true, 100.0, 0.0), "lane B lies right of lane A: lc +1");
        assert_eq!(els[1].pts, [[0.0, 0.0], [100.0, 0.0]], "the path of the first lane");
        assert_eq!(of_lane, [1, 1]);
        // The same stretch from B to A (AS9 -1).
        let (els, _) = build(&g, &[1, 0]);
        assert_eq!((els[1].lc, els[1].short), (-1, true));
        assert_eq!(els[1].pts, [[0.0, 4.0], [100.0, 4.0]]);
    }

    #[test]
    fn an_item_with_more_than_one_lane_change_stays_on_the_plain_tangent() {
        // open: RUN GPS-MULTI-LC. A to B to A is two changes on item 0: one element, lc 0, not short.
        let g = graph();
        let (els, of_lane) = build(&g, &[0, 1, 0]);
        assert_eq!(kinds(&els), [Kind::Node, Kind::Path, Kind::Node]);
        assert_eq!((els[1].lc, els[1].short), (0, false));
        assert_eq!(of_lane, [1, 1, 1]);
    }

    #[test]
    fn a_continuing_lane_has_no_change_and_dist_is_the_running_total_of_path_lengths() {
        let g = graph();
        let (els, of_lane) = build(&g, &[1, 2]);
        assert_eq!(kinds(&els), [Kind::Node, Kind::Path, Kind::Node, Kind::Path, Kind::Node]);
        assert_eq!(els.iter().map(|e| e.dist).collect::<Vec<_>>(), [0.0, 0.0, 100.0, 100.0, 200.0]);
        assert_eq!((els[1].lc, els[1].short, els[3].lc, els[3].short), (0, false, 0, false));
        assert_eq!(of_lane, [1, 3]);
    }

    #[test]
    fn a_road_end_with_no_item_beyond_it_makes_a_marker_and_the_next_path_element_is_short_once() {
        let g = graph();
        // C ends with no item beyond; the prefab curve D after it is short (AS10), the road E after D is not.
        let (els, _) = build(&g, &[2, 3, 4]);
        assert_eq!(kinds(&els), [Kind::Node, Kind::Path, Kind::Node, Kind::Marker, Kind::Node, Kind::Path, Kind::Node, Kind::Path, Kind::Node]);
        assert_eq!(els.iter().filter(|e| e.kind == Kind::Path).map(|e| e.short).collect::<Vec<_>>(), [false, true, false]);
        assert_eq!((els[3].dist, els[4].dist, els[5].dist), (100.0, 100.0, 100.0), "a marker adds no length");
        // A prefab curve is a path element with lc 0 (AS8).
        assert_eq!(els[5].lc, 0);
    }

    #[test]
    fn the_last_road_of_the_route_makes_no_marker() {
        let g = graph();
        let (els, _) = build(&g, &[2]);
        assert!(els.iter().all(|e| e.kind != Kind::Marker));
    }
}
