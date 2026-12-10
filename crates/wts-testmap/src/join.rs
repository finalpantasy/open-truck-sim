//! Places the cut pieces and joins them with one loop of road.
//!
//! Each piece is crossed along a chain of its own roads and prefabs, from a road end where the
//! stock road came in to one where it left. A piece is put down so that its way in lies a short
//! distance ahead of the previous piece's way out, at the same height, and the gap is filled
//! with copies of the road item at the way out, bent along a smooth curve. The last gap closes
//! the loop. Roads are always driven from their first node to their second, which is legal on
//! one-way and two-way looks alike.

use crate::{move_item, move_node, node_pos, Cut, End, MapOut, PieceReport, Pose};
use anyhow::{bail, Context, Result};
use rw_scsmap::files::DataPayload;
use rw_scsmap::items::ItemData;
use rw_scsmap::primitives::Coord;
use rw_scsmap::Node;
use std::collections::{HashMap, HashSet, VecDeque};

pub struct Joined {
    pub reports: Vec<PieceReport>,
    pub start: Option<Pose>,
    pub poses: Vec<Pose>,
    pub loop_length: f64,
    pub connector_roads: usize,
}

/// Longest node spacing of a connector road, metres.
const STEP: f64 = 50.0;
/// Clear ground kept between pieces and around connectors, metres.
const MARGIN: f64 = 40.0;

type Rect = [f64; 4];

fn hits(r: &Rect, p: [f64; 2], margin: f64) -> bool {
    p[0] > r[0] - margin && p[0] < r[2] + margin && p[1] > r[1] - margin && p[1] < r[3] + margin
}

fn overlap(a: &Rect, b: &Rect, margin: f64) -> bool {
    a[0] < b[2] + margin && b[0] < a[2] + margin && a[1] < b[3] + margin && b[1] < a[3] + margin
}

/// The way through a piece: the pair of open ends joined by its own roads that lie farthest apart.
pub fn through(cut: &Cut) -> Vec<(End, End, f64)> {
    let mut road: HashMap<u64, (u64, u64, f64)> = HashMap::new();
    let mut prefab: HashMap<u64, Vec<u64>> = HashMap::new();
    for (e, i) in &cut.items {
        if *e != 0 {
            continue;
        }
        match &i.data {
            ItemData::Road(r) if cut.drivable.contains(&i.header.uid) => {
                road.insert(i.header.uid, (r.node0_uid, r.node1_uid, f64::from(r.length)));
            }
            ItemData::Prefab(p) => {
                prefab.insert(i.header.uid, p.head.node_uids.clone());
            }
            _ => {}
        }
    }
    let outs: HashMap<u64, &End> = cut.outs.iter().map(|e| (e.node, e)).collect();
    let pos = |u: u64| cut.nodes.get(&u).map(node_pos);
    let mut found: Vec<(End, End, f64, f64)> = Vec::new();
    for start in &cut.ins {
        let mut dist: HashMap<u64, f64> = HashMap::from([(start.node, 0.0)]);
        let mut queue = VecDeque::from([start.node]);
        while let Some(n) = queue.pop_front() {
            let d = dist[&n];
            let Some(node) = cut.nodes.get(&n) else { continue };
            for item in [node.forward_item_uid, node.backward_item_uid] {
                let mut next: Vec<(u64, f64)> = Vec::new();
                if let Some(&(a, b, len)) = road.get(&item) {
                    if a == n {
                        next.push((b, len));
                    }
                } else if let Some(nodes) = prefab.get(&item) {
                    for &m in nodes {
                        if m != n
                            && let (Some(p), Some(q)) = (pos(n), pos(m))
                        {
                            next.push((m, (p[0] - q[0]).hypot(p[2] - q[2])));
                        }
                    }
                }
                for (m, len) in next {
                    if let std::collections::hash_map::Entry::Vacant(e) = dist.entry(m) {
                        e.insert(d + len);
                        queue.push_back(m);
                    }
                }
            }
        }
        for (node, end) in &outs {
            if let Some(&len) = dist.get(node) {
                let apart = (end.pos[0] - start.pos[0]).hypot(end.pos[2] - start.pos[2]);
                {
                    found.push((*start, **end, len, apart));
                }
            }
        }
    }
    // Only ways that cross a good part of the piece count, and on the grade piece only ones that climb or drop.
    let r = cut.piece.src;
    let need = 0.4 * (r[2] - r[0]).min(r[3] - r[1]);
    let rise = if cut.piece.climb { 12.0 } else { 0.0 };
    found.into_iter().filter(|w| w.3 >= need && (w.1.pos[1] - w.0.pos[1]).abs() >= rise).map(|w| (w.0, w.1, w.2)).collect()
}

fn shifted(e: &End, s: [f64; 3]) -> End {
    End { pos: [e.pos[0] + s[0], e.pos[1] + s[1], e.pos[2] + s[2]], ..*e }
}

/// Points of the curve from `a` to `b`, leaving along `a.dir` and arriving along `b.dir`,
/// evenly spaced no more than `STEP` apart. Height eases from one end to the other.
fn curve(a: &End, b: &End, handle: f64) -> Vec<[f64; 3]> {
    let (p0, p3) = ([a.pos[0], a.pos[2]], [b.pos[0], b.pos[2]]);
    let h = (p3[0] - p0[0]).hypot(p3[1] - p0[1]) * handle;
    let p1 = [p0[0] + a.dir[0] * h, p0[1] + a.dir[1] * h];
    let p2 = [p3[0] - b.dir[0] * h, p3[1] - b.dir[1] * h];
    let at = |t: f64| {
        let u = 1.0 - t;
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        [w[0] * p0[0] + w[1] * p1[0] + w[2] * p2[0] + w[3] * p3[0], w[0] * p0[1] + w[1] * p1[1] + w[2] * p2[1] + w[3] * p3[1]]
    };
    let fine: Vec<[f64; 2]> = (0..=400).map(|i| at(f64::from(i) / 400.0)).collect();
    let mut acc = vec![0.0];
    for w in fine.windows(2) {
        acc.push(acc[acc.len() - 1] + (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]));
    }
    let total = acc[acc.len() - 1];
    let n = ((total / STEP).ceil() as usize).max(2);
    let mut out = Vec::with_capacity(n + 1);
    let mut j = 0;
    for k in 0..=n {
        let want = total * k as f64 / n as f64;
        while j + 2 < acc.len() && acc[j + 1] < want {
            j += 1;
        }
        let f = if acc[j + 1] > acc[j] { ((want - acc[j]) / (acc[j + 1] - acc[j])).clamp(0.0, 1.0) } else { 0.0 };
        let (x, z) = (fine[j][0] + (fine[j + 1][0] - fine[j][0]) * f, fine[j][1] + (fine[j + 1][1] - fine[j][1]) * f);
        let t = k as f64 / n as f64;
        let ease = t * t * (3.0 - 2.0 * t);
        out.push([x, a.pos[1] + (b.pos[1] - a.pos[1]) * ease, z]);
    }
    out[0] = a.pos;
    out[n] = b.pos;
    out
}

fn length(points: &[[f64; 3]]) -> f64 {
    points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][2] - w[0][2])).sum()
}

/// Node rotation (scalar first) that faces along `t`: yaw about Y, then pitch. Forward is -Z.
fn rotation(t: [f64; 3]) -> [f32; 4] {
    let yaw = (-t[0]).atan2(-t[2]);
    let pitch = t[1].atan2(t[0].hypot(t[2]));
    let ((sy, cy), (sp, cp)) = ((yaw / 2.0).sin_cos(), (pitch / 2.0).sin_cos());
    [(cy * cp) as f32, (cy * sp) as f32, (sy * cp) as f32, (-sy * sp) as f32]
}

struct Ids {
    next: u64,
    used: HashSet<u64>,
}

impl Ids {
    fn new(world: &MapOut) -> Self {
        let mut used: HashSet<u64> = world.nodes.keys().copied().collect();
        used.extend(world.items.iter().map(|(_, i)| i.header.uid));
        Ids { next: 0x7E57_0000_0000_0001, used }
    }
    fn take(&mut self) -> u64 {
        while !self.used.insert(self.next) {
            self.next += 1;
        }
        self.next
    }
}

/// Fills the gap from `a` (a way out) to `b` (a way in) with copies of the road at `a`.
fn connect(world: &mut MapOut, ids: &mut Ids, a: &End, b: &End, points: &[[f64; 3]]) -> Result<usize> {
    let (_, template) = world.items.iter().find(|(_, i)| i.header.uid == a.road).context("connector template road")?.clone();
    let template_data = world.data.get(&a.road).cloned();
    let flags = world.nodes.get(&a.node).map_or(0, |n| n.flags);
    let n = points.len() - 1;
    let mut node_ids = vec![a.node];
    node_ids.extend((1..n).map(|_| ids.take()));
    node_ids.push(b.node);
    let road_ids: Vec<u64> = (0..n).map(|_| ids.take()).collect();
    let coord = |v: f64| Coord::from_f64(v).unwrap_or_default();
    for k in 1..n {
        let (p, q) = (points[k - 1], points[k + 1]);
        world.nodes.insert(
            node_ids[k],
            Node {
                uid: node_ids[k],
                position: [coord(points[k][0]), coord(points[k][1]), coord(points[k][2])],
                rotation: rotation([q[0] - p[0], q[1] - p[1], q[2] - p[2]]),
                backward_item_uid: road_ids[k - 1],
                forward_item_uid: road_ids[k],
                flags,
            },
        );
    }
    world.nodes.get_mut(&a.node).context("connector start node")?.forward_item_uid = road_ids[0];
    world.nodes.get_mut(&b.node).context("connector end node")?.backward_item_uid = road_ids[n - 1];
    for k in 0..n {
        let mut item = template.clone();
        item.header.uid = road_ids[k];
        let (p, q) = (points[k], points[k + 1]);
        let mid = [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0, (p[2] + q[2]) / 2.0];
        let boxed = rw_scsmap::kdop::from_points([p, q, mid]).context("connector box")?;
        item.header.kdop = rw_scsmap::kdop::pad(boxed, 30.0);
        if let ItemData::Road(r) = &mut item.data {
            r.node0_uid = node_ids[k];
            r.node1_uid = node_ids[k + 1];
            r.length = ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2) + (q[2] - p[2]).powi(2)).sqrt() as f32;
        }
        if let Some(DataPayload::Road(d)) = &template_data {
            // Per-position overrides belong to the stock road's own length, not to a copy.
            let mut d = d.clone();
            d.vegetation_spheres.clear();
            d.left_edge_overrides.clear();
            d.right_edge_overrides.clear();
            d.left_variant_overrides.clear();
            d.right_variant_overrides.clear();
            // Hand-moved terrain vertices too: on a copy they stand up as walls beside the road.
            for side in [&mut d.left, &mut d.right] {
                side.terrain.offsets.clear();
                side.terrain.normals.clear();
            }
            world.data.insert(road_ids[k], DataPayload::Road(d));
        }
        world.items.push((0, item));
    }
    Ok(n)
}

fn commit(world: &mut MapOut, cut: Cut, shift: [f64; 3]) -> PieceReport {
    let mut rep = cut.report;
    rep.shift_m = shift;
    for (e, mut item) in cut.items {
        move_item(&mut item, shift);
        world.items.push((e, item));
    }
    for (uid, mut n) in cut.nodes {
        move_node(&mut n, shift);
        world.nodes.insert(uid, n);
    }
    world.data.extend(cut.data);
    world.layer.extend(cut.layer);
    world.vis_children.extend(cut.vis_children);
    rep
}

fn quarter(v: f64) -> f64 {
    (v * 4.0).round() / 4.0
}

pub fn place_and_join(cuts: Vec<Cut>, world: &mut MapOut, make_loop: bool) -> Result<Joined> {
    let mut joined = Joined { reports: Vec::new(), start: None, poses: Vec::new(), loop_length: 0.0, connector_roads: 0 };
    if !make_loop {
        for cut in cuts {
            let r = cut.piece.src;
            let to = cut.piece.dst.unwrap_or([r[0], r[1]]);
            let shift = [to[0] - r[0], 0.0, to[1] - r[1]];
            // Start pose: the road end nearest the middle of the piece.
            let mid = [(r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0];
            let mut best: Option<(f64, Pose)> = None;
            for (_, i) in &cut.items {
                if let ItemData::Road(road) = &i.data
                    && let (Some(a), Some(b)) = (cut.nodes.get(&road.node0_uid), cut.nodes.get(&road.node1_uid))
                {
                    let (pa, pb) = (node_pos(a), node_pos(b));
                    let d = (pa[0] - mid[0]).hypot(pa[2] - mid[1]);
                    let (dx, dz) = (pb[0] - pa[0], pb[2] - pa[2]);
                    let len = dx.hypot(dz).max(1e-6);
                    if best.as_ref().is_none_or(|b| d < b.0) {
                        let position = [pa[0] + shift[0], pa[1], pa[2] + shift[2]];
                        best = Some((d, Pose { name: cut.piece.name.clone(), position, facing: [dx / len, dz / len] }));
                    }
                }
            }
            joined.poses.extend(best.map(|b| b.1));
            joined.reports.push(commit(world, cut, shift));
        }
        joined.start = joined.poses.first().cloned();
        return Ok(joined);
    }

    if std::env::var_os("WTS_TESTMAP_SIGS").is_some() {
        for cut in &cuts {
            let mut pairs: Vec<String> = through(cut).iter().map(|w| format!("{:016x}>{:016x}", w.0.sig, w.1.sig)).collect();
            pairs.sort();
            pairs.dedup();
            eprintln!("ways {} {pairs:?}", cut.piece.name);
        }
    }
    // The way through each piece.
    let mut ways = Vec::new();
    for cut in &cuts {
        let w = through(cut);
        if w.is_empty() {
            bail!("piece {}: no road crosses it from a cut end to a cut end ({} ways in, {} ways out)", cut.piece.name, cut.ins.len(), cut.outs.len());
        }
        ways.push(w);
    }
    let Layout { shifts, ends, mut gaps, closing, through_m, crossed, unmatched } =
        search(&cuts, &ways).context("no layout: a piece found no free place ahead of the one before it")?;
    joined.loop_length += through_m;
    if crossed {
        eprintln!("warning: the closing road crosses a piece; no clear curve was found");
    }
    if unmatched > 0 {
        eprintln!("warning: {unmatched} joins link roads with different lane layouts; lanes will not meet there");
    }
    gaps.push(closing);

    let rects: Vec<Rect> = cuts
        .iter()
        .zip(&shifts)
        .map(|(c, s)| {
            let r = c.piece.src;
            [r[0] + s[0], r[1] + s[2], r[2] + s[0], r[3] + s[2]]
        })
        .collect();
    for (cut, shift) in cuts.into_iter().zip(&shifts) {
        joined.reports.push(commit(world, cut, *shift));
    }
    let cleared = clear_corridor(world, &gaps, &rects);
    eprintln!("cleared {cleared} stock items out of the joining roads' way");
    let mut ids = Ids::new(world);
    let count = ends.len();
    for (i, points) in gaps.iter().enumerate() {
        let (from, to) = (ends[i].1, ends[(i + 1) % count].0);
        if count == 1 && from.node == to.node {
            bail!("a one-piece loop needs two different road ends");
        }
        joined.connector_roads += connect(world, &mut ids, &from, &to, points)?;
        eprintln!("joining road {i}: {:.0} m, tightest bend radius {:.0} m", length(points), min_radius(points));

        joined.loop_length += length(points);
    }
    for (i, rep) in joined.reports.iter_mut().enumerate() {
        rep.loop_in = Some(ends[i].0.pos);
        rep.loop_out = Some(ends[i].1.pos);
        joined.poses.push(Pose { name: rep.name.clone(), position: ends[i].0.pos, facing: ends[i].0.dir });
    }
    joined.start = joined.poses.first().cloned();
    Ok(joined)
}

struct Layout {
    shifts: Vec<[f64; 3]>,
    ends: Vec<(End, End)>,
    gaps: Vec<Vec<[f64; 3]>>,
    closing: Vec<[f64; 3]>,
    through_m: f64,
    crossed: bool,
    /// Joins whose two road ends have different lane layouts (their lanes do not meet).
    unmatched: usize,
}

impl Layout {
    fn total(&self) -> f64 {
        // A closing road through a piece costs more than any detour.
        self.through_m + self.gaps.iter().map(|g| length(g)).sum::<f64>() + length(&self.closing) + if self.crossed { 1.0e6 } else { 0.0 } + 1.0e5 * self.unmatched as f64
    }
}

type Way = (End, End, f64);

/// How good a way through a piece is on its own, lower is better: it should cross the piece,
/// start and end near the piece's edge, not wander, and on the grade piece climb.
fn way_cost(cut: &Cut, w: &Way) -> f64 {
    let r = cut.piece.src;
    let size = (r[2] - r[0]).min(r[3] - r[1]);
    let apart = (w.1.pos[0] - w.0.pos[0]).hypot(w.1.pos[2] - w.0.pos[2]);
    let depth = |e: &End| (e.pos[0] - r[0]).min(r[2] - e.pos[0]).min(e.pos[2] - r[1]).min(r[3] - e.pos[2]).max(0.0);
    let climb = if cut.piece.climb { ((w.1.pos[1] - w.0.pos[1]).abs() / 40.0).min(1.0) * 3.0 } else { 0.0 };
    (w.2 / apart.max(1.0)).min(4.0) + 4.0 * (depth(&w.0) + depth(&w.1)) / size - (apart / size).min(1.0) - climb
}

/// The shortest clear loop over the best few ways through each piece.
fn search(cuts: &[Cut], ways: &[Vec<Way>]) -> Option<Layout> {
    // The best two ways for each pair of lane layouts, so that joins can find ends that match.
    const KEEP: usize = 8;
    let best: Vec<Vec<Way>> = cuts
        .iter()
        .zip(ways)
        .map(|(cut, w)| {
            let mut w = w.clone();
            w.sort_by(|a, b| way_cost(cut, a).total_cmp(&way_cost(cut, b)));
            let mut seen: std::collections::HashMap<(u64, u64), usize> = std::collections::HashMap::new();
            w.retain(|x| {
                let n = seen.entry((x.0.sig, x.1.sig)).or_insert(0);
                *n += 1;
                *n <= 2
            });
            w.truncate(KEEP);
            w
        })
        .collect();
    let mut pick = vec![0usize; cuts.len()];
    let mut found: Option<Layout> = None;
    loop {
        let chosen: Vec<Way> = pick.iter().enumerate().map(|(i, &k)| best[i][k]).collect();
        if let Some(l) = layout(cuts, &chosen)
            && found.as_ref().is_none_or(|f| l.total() < f.total())
        {
            found = Some(l);
        }
        // Next combination.
        let mut i = 0;
        loop {
            if i == pick.len() {
                return found;
            }
            pick[i] += 1;
            if pick[i] < best[i].len() {
                break;
            }
            pick[i] = 0;
            i += 1;
        }
    }
}

/// Puts the pieces down one after another, each a short way ahead of the one before.
fn layout(cuts: &[Cut], ways: &[Way]) -> Option<Layout> {
    let mut rects: Vec<Rect> = Vec::new();
    let mut out = Layout { shifts: Vec::new(), ends: Vec::new(), gaps: Vec::new(), closing: Vec::new(), through_m: 0.0, crossed: false, unmatched: 0 };
    for (i, cut) in cuts.iter().enumerate() {
        let r = cut.piece.src;
        let w = &ways[i];
        out.through_m += w.2;
        if i == 0 {
            let shift = [quarter(-r[0]), 0.0, quarter(-r[1])];
            rects.push([0.0, 0.0, r[2] - r[0], r[3] - r[1]]);
            out.ends.push((shifted(&w.0, shift), shifted(&w.1, shift)));
            out.shifts.push(shift);
            continue;
        }
        let from = out.ends[i - 1].1;
        let a = w.0;
        let mut placed = None;
        let mut widest: Option<f64> = None;
        // The next piece goes ahead of the way out and before its own way in; when the two face
        // each other it is also set to one side, either side.
        'gap: for gap in [90.0, 130.0, 180.0, 250.0, 350.0, 500.0, 700.0, 1000.0, 1400.0] {
            for hand in [1.0, -1.0] {
                let back = (-(from.dir[0] * a.dir[0] + from.dir[1] * a.dir[1])).max(0.0);
                let side = [-from.dir[1] * hand, from.dir[0] * hand];
                let target = [
                    from.pos[0] + (from.dir[0] + a.dir[0]) * gap + side[0] * gap * back,
                    from.pos[2] + (from.dir[1] + a.dir[1]) * gap + side[1] * gap * back,
                ];
                let shift = [quarter(target[0] - a.pos[0]), quarter(from.pos[1] - a.pos[1]), quarter(target[1] - a.pos[2])];
                let rect = [r[0] + shift[0], r[1] + shift[2], r[2] + shift[0], r[3] + shift[2]];
                if rects.iter().any(|o| overlap(o, &rect, MARGIN)) {
                    continue;
                }
                let to = shifted(&a, shift);
                let points = joining(&from, &rects[i - 1], &to, &rect, 0.4);
                // The two pieces it joins are left out: its ends lie just inside them.
                if points.iter().any(|p| rects[..i - 1].iter().any(|o| hits(o, [p[0], p[2]], MARGIN))) || inside_joined(&points, &from, &to, &[rects[i - 1], rect]) {
                    continue;
                }
                // The first place whose joining road a truck takes at speed; failing that, the
                // place with the widest tightest bend.
                let radius = min_radius(&points);
                if widest.is_none_or(|w| radius > w) {
                    widest = Some(radius);
                    placed = Some((shift, rect, points));
                }
                if radius >= 100.0 {
                    break 'gap;
                }
            }
        }
        let (shift, rect, points) = placed?;
        rects.push(rect);
        out.ends.push((shifted(&w.0, shift), shifted(&w.1, shift)));
        out.gaps.push(points);
        out.shifts.push(shift);
    }
    // Close the loop: the gentlest curve that stays clear of the pieces in between.
    let (last, first) = (out.ends[out.ends.len() - 1].1, out.ends[0].0);
    let others = &rects[1..rects.len().max(2) - 1];
    let joined = [rects[rects.len() - 1], rects[0]];
    let clear = |points: &[[f64; 3]]| !points.iter().any(|p| others.iter().any(|o| hits(o, [p[0], p[2]], MARGIN))) && !inside_joined(points, &last, &first, &joined);
    // Of the clear curves, the shortest whose tightest bend a truck takes at speed (100 m); when
    // none has one, the curve with the widest tightest bend.
    let cands: Vec<Vec<[f64; 3]>> = [0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.15, 1.3, 1.5, 1.7, 2.0, 2.2, 2.6, 3.0]
        .into_iter()
        .map(|h| joining(&last, &joined[0], &first, &joined[1], h))
        .filter(|p| clear(p))
        .collect();
    let found = cands
        .iter()
        .filter(|p| min_radius(p) >= 100.0)
        .min_by_key(|p| p.len())
        .or_else(|| cands.iter().max_by(|a, b| min_radius(a).total_cmp(&min_radius(b))))
        .cloned();
    out.crossed = found.is_none();
    let n = ways.len();
    out.unmatched = (0..n).filter(|&i| ways[i].1.sig != ways[(i + 1) % n].0.sig).count();
    out.closing = found.unwrap_or_else(|| joining(&last, &joined[0], &first, &joined[1], 1.0));
    Some(out)
}

/// How far past a piece's edge a joining road still runs straight, in metres.
const LEAD_OUT: f64 = 15.0;

/// Distance from `p` along `d` to the edge of `r` (0 when `p` is outside), plus `LEAD_OUT`.
fn lead(p: [f64; 3], d: [f64; 2], r: &Rect) -> f64 {
    if !hits(r, [p[0], p[2]], 0.0) {
        return 0.0;
    }
    let along = |p: f64, d: f64, lo: f64, hi: f64| if d > 1e-9 { (hi - p) / d } else if d < -1e-9 { (lo - p) / d } else { f64::INFINITY };
    along(p[0], d[0], r[0], r[2]).min(along(p[2], d[1], r[1], r[3])) + LEAD_OUT
}

/// The joining road from `a` (a way out of the piece in `ra`) to `b` (a way in to the piece in
/// `rb`). A road end lies inside its piece's square, where the stock road went on and was cut
/// off. So the joining road first runs straight on along the end's direction until it is out of
/// the square, curves only between the squares, and comes in straight the same way: a curve that
/// starts at the end itself sweeps across the piece's other streets (the truck hit a kerb there).
fn joining(a: &End, ra: &Rect, b: &End, rb: &Rect, handle: f64) -> Vec<[f64; 3]> {
    let (la, lb) = (lead(a.pos, a.dir, ra), lead(b.pos, [-b.dir[0], -b.dir[1]], rb));
    let a2 = End { pos: [a.pos[0] + a.dir[0] * la, a.pos[1], a.pos[2] + a.dir[1] * la], ..*a };
    let b2 = End { pos: [b.pos[0] - b.dir[0] * lb, b.pos[1], b.pos[2] - b.dir[1] * lb], ..*b };
    let mut out = Vec::new();
    let na = (la / STEP).ceil() as usize;
    out.extend((0..na).map(|k| {
        let t = la * k as f64 / na as f64;
        [a.pos[0] + a.dir[0] * t, a.pos[1], a.pos[2] + a.dir[1] * t]
    }));
    out.extend(curve(&a2, &b2, handle));
    let nb = (lb / STEP).ceil() as usize;
    out.extend((1..=nb).map(|k| {
        let t = lb * (nb - k) as f64 / nb as f64;
        [b.pos[0] - b.dir[0] * t, b.pos[1], b.pos[2] - b.dir[1] * t]
    }));
    out
}

/// True when a joining road runs through one of the two pieces it joins beyond its straight
/// leads: there it would cross that piece's roads and buildings.
fn inside_joined(points: &[[f64; 3]], a: &End, b: &End, joined: &[Rect; 2]) -> bool {
    let (la, lb) = (lead(a.pos, a.dir, &joined[0]) + 1.0, lead(b.pos, [-b.dir[0], -b.dir[1]], &joined[1]) + 1.0);
    let far = |p: &[f64; 3], e: &[f64; 3], l: f64| (p[0] - e[0]).hypot(p[2] - e[2]) > l;
    points.iter().any(|p| far(p, &a.pos, la) && far(p, &b.pos, lb) && joined.iter().any(|r| hits(r, [p[0], p[2]], 0.0)))
}

/// Half the width of the strip kept clear along a joining road, in metres.
const CLEAR: f64 = 9.0;

/// Half the width of the strip cleared where a joining road runs inside a piece, in metres.
const INSIDE_CLEAR: f64 = 45.0;

/// A joining road keeps the narrow strip this close to its own ends, in metres.
const END_KEEP: f64 = 60.0;

/// Takes out the stock scenery a joining road runs through. A road leaves a piece along the
/// stock road's last direction, but the stock road went on its own way from there, so what stood
/// beside it (rails, rocks, signs, a strip of terrain) can lie across the new road. Returns the
/// number of items removed.
fn clear_corridor(world: &mut MapOut, gaps: &[Vec<[f64; 3]>], rects: &[Rect]) -> usize {
    // The joining roads' centre lines, a point every 4 m or less, each with the extra width to
    // clear there. Inside a piece's square the road runs through that piece's own streets, yards
    // and junction ground (Oakland: 555 m of them, 0.6 m above the road), so the strip is
    // `INSIDE_CLEAR` wide there, except near the road's ends, where the loop's own way lies.
    let ends: Vec<[f64; 2]> = gaps.iter().flat_map(|g| [g[0], g[g.len() - 1]]).map(|p| [p[0], p[2]]).collect();
    let extra = |p: [f64; 2]| {
        let inside = rects.iter().any(|r| hits(r, p, 0.0));
        let by_end = ends.iter().any(|e| (e[0] - p[0]).hypot(e[1] - p[1]) < END_KEEP);
        if inside && !by_end { INSIDE_CLEAR - CLEAR } else { 0.0 }
    };
    let mut line: Vec<([f64; 2], f64)> = Vec::new();
    for g in gaps {
        for w in g.windows(2) {
            let n = ((w[1][0] - w[0][0]).hypot(w[1][2] - w[0][2]) / 4.0).ceil().max(1.0) as usize;
            line.extend((0..=n).map(|k| {
                let t = k as f64 / n as f64;
                let p = [w[0][0] + (w[1][0] - w[0][0]) * t, w[0][2] + (w[1][2] - w[0][2]) * t];
                (p, extra(p))
            }));
        }
    }
    // Looked up by 32 m cell.
    let cell = |p: [f64; 2]| ((p[0] / 32.0).floor() as i64, (p[1] / 32.0).floor() as i64);
    let mut grid: HashMap<(i64, i64), Vec<([f64; 2], f64)>> = HashMap::new();
    for p in &line {
        grid.entry(cell(p.0)).or_default().push(*p);
    }
    // Within `reach` metres of the path (plus the path's extra width there).
    let within = |p: [f64; 2], reach: f64| {
        let (cx, cz) = cell(p);
        let c = ((reach + INSIDE_CLEAR) / 32.0).ceil() as i64;
        (-c..=c).any(|dx| (-c..=c).any(|dz| grid.get(&(cx + dx, cz + dz)).is_some_and(|v| v.iter().any(|(q, more)| (q[0] - p[0]).hypot(q[1] - p[1]) < reach + more))))
    };
    let near = |p: [f64; 2]| within(p, CLEAR);
    let mut gone: HashSet<u64> = HashSet::new();
    for (_, item) in &world.items {
        let scenery = matches!(
            item.data,
            ItemData::Model(_) | ItemData::Buildings(_) | ItemData::Curve(_) | ItemData::Sign(_) | ItemData::Terrain(_) | ItemData::BezierPatch(_) | ItemData::Compound(_) | ItemData::Hookup(_) | ItemData::Mover(_) | ItemData::Walker(_) | ItemData::AnimatedModel(_) | ItemData::Hinge(_)
        );
        if !scenery {
            continue;
        }
        let at: Vec<[f64; 2]> = item.data.node_uids().iter().filter_map(|u| world.nodes.get(u)).map(|n| [node_pos(n)[0], node_pos(n)[2]]).collect();
        // A terrain strip reaches as far as its wider side: one 30 m beside the way into Oakland
        // put 3 m of ground over the joining road.
        let reach = match &item.data {
            ItemData::Terrain(t) => CLEAR + t.right.terrain_size.to_f64().max(t.left.terrain_size.to_f64()),
            _ => CLEAR,
        };
        // Its nodes, and the straight lines between them: a rail or a terrain strip runs from node to node.
        let hit = at.iter().any(|p| within(*p, reach))
            || at.windows(2).any(|w| {
                let n = ((w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) / 4.0).ceil().max(1.0) as usize;
                (1..n).any(|k| {
                    let t = k as f64 / n as f64;
                    within([w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t], reach)
                })
            });
        if hit {
            gone.insert(item.header.uid);
        }
    }
    // A piece's own road, rail or junction in the path goes too: the straight run into Oakland
    // crossed a rail yard and the truck rolled on the rail beds. The roads at the joining roads'
    // own ends stay (they have a node on the line's end). This runs before the joining roads are added.
    for (_, item) in &world.items {
        if !matches!(item.data, ItemData::Road(_) | ItemData::Prefab(_)) {
            continue;
        }
        let at: Vec<[f64; 2]> = item.data.node_uids().iter().filter_map(|u| world.nodes.get(u)).map(|n| [node_pos(n)[0], node_pos(n)[2]]).collect();
        if at.iter().any(|p| ends.iter().any(|e| (e[0] - p[0]).hypot(e[1] - p[1]) < 1.0)) {
            continue;
        }
        // Its nodes and the line between them: a rail 90 m long crosses the path between its nodes.
        let hit = at.iter().any(|p| near(*p))
            || at.windows(2).any(|w| {
                let n = ((w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) / 4.0).ceil().max(1.0) as usize;
                (1..n).any(|k| {
                    let t = k as f64 / n as f64;
                    near([w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t])
                })
            });
        if hit {
            gone.insert(item.header.uid);
        }
    }
    for n in world.nodes.values_mut() {
        if gone.contains(&n.backward_item_uid) {
            n.backward_item_uid = 0;
        }
        if gone.contains(&n.forward_item_uid) {
            n.forward_item_uid = 0;
        }
    }
    world.items.retain(|(_, i)| !gone.contains(&i.header.uid));
    for (_, item) in &mut world.items {
        match &mut item.data {
            ItemData::FarModel(f) => f.child_uids.retain(|u| !gone.contains(u)),
            ItemData::VisibilityArea(v) => v.child_uids.retain(|u| !gone.contains(u)),
            _ => {}
        }
    }
    world.vis_children.retain(|u| !gone.contains(u));
    for uid in &gone {
        world.data.remove(uid);
        world.layer.remove(uid);
    }
    gone.len()
}

/// The smallest radius of the circle through three neighbouring points, in metres.
fn min_radius(points: &[[f64; 3]]) -> f64 {
    points
        .windows(3)
        .map(|w| {
            let (a, b, c) = ([w[0][0], w[0][2]], [w[1][0], w[1][2]], [w[2][0], w[2][2]]);
            let (ab, bc, ca) = ((b[0] - a[0]).hypot(b[1] - a[1]), (c[0] - b[0]).hypot(c[1] - b[1]), (a[0] - c[0]).hypot(a[1] - c[1]));
            let area2 = ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
            if area2 < 1e-9 { f64::INFINITY } else { ab * bc * ca / (2.0 * area2) }
        })
        .fold(f64::INFINITY, f64::min)
}
