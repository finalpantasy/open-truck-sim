//! Job offers of a city.
//!
//! What comes from the game's files: which cargoes a company ships and takes,
//! where its yards are, a cargo's unit volume, unit mass and reward per
//! kilometre, the trailer's volume and weight limit, the economy values.
//!
//! What is ours (the game's own rules are not in a public source):
//! - which offers a yard has: [`PER_YARD`] of its cargoes, picked by a hash of
//!   the seed, the first half to one of the [`NEAR`] nearest yards that take
//!   the cargo and the rest to any yard that takes it;
//! - the load: whole units up to the trailer's volume and weight limit
//!   ([`Defs::load_of`]);
//! - the pay ([`Defs::pay`]), over the road distance times the map's scale.

use std::cell::RefCell;

use wts_jobs::Jobs;
use wts_nav::query::{Hit, RouteScratch};
use wts_nav::{Graph, eflag};

use crate::defs::Defs;
use crate::sites::{Site, Spot, spot};

/// Offers generated per yard.
pub const PER_YARD: usize = 8;
/// A short haul goes to one of this many nearest yards that take the cargo.
pub const NEAR: usize = 4;
/// How far along an unloading place's axis, either way, the road is looked for, metres.
pub const APPROACH_M: f64 = 34.0;
/// How far in front of the waiting trailer the road is looked for, metres.
pub const LEAVE_M: f64 = 20.0;

#[derive(Clone, Debug)]
pub struct Offer {
    pub cargo: String,
    /// Indices into the site list.
    pub source: usize,
    pub dest: usize,
    /// Index into [`Defs::trailers`].
    pub trailer: usize,
    pub units: u32,
    pub cargo_kg: f32,
    /// Metres over the lane graph from the source's road to the destination's.
    pub road_m: f64,
    /// `road_m` times the map's scale, kilometres: what the pay counts.
    pub map_km: f64,
    pub pay: f64,
    /// 0 to 2, and the offer's ferry minutes and price: what the delivery window and pay read.
    pub urgency: u8,
    pub ferry_time: u32,
    pub ferry_price: u32,
    /// The trailer is the one `ots play` can draw.
    pub drawn: bool,
    /// Where the route starts and ends on the lane graph.
    pub from: Hit,
    pub to: Hit,
    /// The pick-up place of the source and the unloading place the route
    /// leads to (indices into the sites' `spots`), where the yard has them.
    pub pickup: Option<usize>,
    pub unload: Option<usize>,
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn before(s: &Spot, m: f64) -> [f64; 3] {
    [s.position[0] - s.heading[0] * m, s.position[1], s.position[2] - s.heading[1] * m]
}

/// Pick-ups at load points, on by default since the correction of 2026-12-07 (the trailer ahead of the
/// node) delivered all 14 job rows; `OTS_LOAD_POINTS=0` turns them off, and the trailer waits at the
/// yard's first easy unloading place.
pub fn load_points_on() -> bool {
    std::env::var_os("OTS_LOAD_POINTS").is_none_or(|v| v != "0")
}

/// The load point a trailer `length_m` long waits at, by the parking spec's load-point section
/// (`trailer-parking.md`, "Load points", L1): of the yard's places with the load bit whose length
/// code plus 14 m covers the trailer (or that take any length), any difficulty, one drawn by `draw`.
/// The spec keeps only the best trailer-type rank (a place that names no type, one that names
/// another type, one that names type 6); which type number takes which trailer is not known, so
/// the places that name no type, which take every trailer, come first and typed places are used
/// only where a yard has no other. `None`: no load point fits (the game refuses such a job).
pub fn load_point(site: &Site, length_m: f32, draw: u64) -> Option<usize> {
    let fits = |s: &Spot| s.is_load() && s.length_m().is_none_or(|l| l >= length_m);
    let untyped: Vec<usize> = site.spots.iter().enumerate().filter(|(_, s)| fits(s) && s.group() == 0).map(|(i, _)| i).collect();
    let pool = if untyped.is_empty() { site.spots.iter().enumerate().filter(|(_, s)| fits(s)).map(|(i, _)| i).collect() } else { untyped };
    (!pool.is_empty()).then(|| pool[(mix(draw) % pool.len() as u64) as usize])
}

/// Where a truck leaving `site` with a trailer joins the road: the lane of
/// the drivable network nearest to a point [`LEAVE_M`] in front of the waiting
/// trailer. The trailer waits at a load point ([`load_point`]); it faces the
/// way the node faces ([`Spot::axis`]: the spec copies the node's rotation onto
/// the trailer), so in front of it is along the axis. A yard without a fitting
/// load point: its first easy unloading place, the trailer facing `heading`
/// as before the spec, where the road is looked for behind the node.
pub fn leave(graph: &Graph, site: &Site, length_m: f32, draw: u64) -> Option<(Hit, Option<usize>)> {
    let (pickup, p) = match load_points_on().then(|| load_point(site, length_m, draw)).flatten() {
        Some(i) => (Some(i), before(&site.spots[i], LEAVE_M)),
        None => {
            let i = site.spots.iter().position(|s| s.is_unload() && s.difficulty() == spot::EASY);
            (i, i.map_or(site.position, |i| before(&site.spots[i], -LEAVE_M)))
        }
    };
    Some((graph.nearest_with(p, 1.0, eflag::TO_MAIN)?, pickup))
}

/// True for the places a trailer is delivered to.
pub fn is_unload(s: &Spot) -> bool {
    s.is_unload()
}

/// The difficulty of the places a route leads to: medium where the yard has
/// one, else easy, else hard. In the game the player picks the class; the live
/// job measured for the parking spec offered medium.
pub fn class(site: &Site, group: u8) -> u8 {
    [spot::MEDIUM, spot::EASY, spot::HARD].into_iter().find(|d| site.spots.iter().any(|s| s.is_unload() && s.group() == group && s.difficulty() == *d)).unwrap_or(spot::MEDIUM)
}

/// Where a truck bound for `site` leaves the road: the lane at the yard's gate
/// ([`Site::gates`]) and the unloading place nearest to it. A yard without a
/// gate the lane graph reaches: of its unloading places, the one with a lane
/// nearest to it or to a point [`APPROACH_M`] along its axis, in front of it or
/// behind it, which is where a truck turns off the road to it.
pub fn arrive(graph: &Graph, site: &Site) -> Option<(Hit, Option<usize>)> {
    /// A gate node lies on the joining road's end; its lane passes about 2 m to the side.
    const GATE_LANE_M: f32 = 8.0;
    // A yard's second unloading place carries a number in bits 16 to 19 of its
    // flag word (`Spot::group`; 672 of the 2186 ATS yards have such places): the
    // trailer type the place is for, by the spec, without which type is which. At Barstow those places
    // lie apart from the yard's own lot (Bitumen's is behind its fence, on
    // another street), and taking them by lane distance sent every job to
    // such a yard to the wrong place. So the places with the lowest number
    // (0: none) are the ones a route leads to.
    let group = site.spots.iter().filter(|s| is_unload(s)).map(Spot::group).min().unwrap_or(0);
    let class = class(site, group);
    let fits = |s: &Spot| s.is_unload() && s.group() == group && s.difficulty() == class;
    // The yard's gate first: the lane where a road joins the company's prefab, and of the places
    // the one nearest to that gate. Of the nine Barstow-route yards first driven on 12-07, five
    // have a street along their back fence that lies nearer to the places than the gate does
    // (HMS Machinery, Bakersfield: 30 m behind the fence against 80 m to the gate).
    let mut gate: Option<(Hit, Option<usize>, f64)> = None;
    for g in &site.gates {
        let Some(hit) = graph.nearest_with(*g, 1.0, eflag::FROM_MAIN).filter(|h| h.distance < GATE_LANE_M) else { continue };
        let away = |s: &Spot| (s.position[0] - g[0]).hypot(s.position[2] - g[2]);
        let place = site.spots.iter().enumerate().filter(|(_, s)| fits(s)).min_by(|a, b| away(a.1).total_cmp(&away(b.1)));
        let d = place.map_or(0.0, |(_, s)| away(s));
        if gate.as_ref().is_none_or(|b| d < b.2) {
            gate = Some((hit, place.map(|(i, _)| i), d));
        }
    }
    if let Some((hit, place, _)) = gate {
        return Some((hit, place));
    }
    let mut best: Option<(Hit, Option<usize>)> = None;
    for (i, s) in site.spots.iter().enumerate().filter(|(_, s)| fits(s)) {
        // Both sides: the open side is where a trailer is backed in from, but the road to it may be closed by something the lane graph does not know (Barstow's American Lines has a construction fence across the road to its open side).
        // The place itself as well: where a yard's gate lane passes nearer to the place than to either end of its axis (Barstow's Bitumen: 46 m against 54 m to a street behind the fence), the gate lane is the way in.
        for m in [-APPROACH_M, 0.0, APPROACH_M] {
            if let Some(hit) = graph.nearest_with(before(s, m), 1.0, eflag::FROM_MAIN)
                && best.is_none_or(|b| hit.distance < b.0.distance)
            {
                best = Some((hit, Some(i)));
            }
        }
    }
    best.or_else(|| Some((graph.nearest_with(site.position, 1.0, eflag::MAIN)?, None)))
}

// The drive of an offer starts at a load place inside the yard, on the yard's own roads, which are hidden
// from the map; the hidden-item rule (world-content-2.md 22.1) is for routes between gates, and how stock
// routes from inside a yard is not in the specs yet (asked). The offer distance is `market_km`'s.
thread_local! {
    static SCRATCH: RefCell<(RouteScratch, Vec<u32>)> = RefCell::new((RouteScratch::allowing_hidden(), Vec::new()));
}

/// Road metres between two lane positions, on the calling thread's own working memory.
pub fn road_m(graph: &Graph, from: Hit, to: Hit) -> Option<f64> {
    SCRATCH.with(|s| {
        let (scratch, path) = &mut *s.borrow_mut();
        graph.route(from, to, scratch, path).map(|r| r.length)
    })
}

/// The offers of every yard of `city`, sorted by source company and road
/// distance. `scale` is the map's scale (metres of the real world per metre
/// of map: 20 for ATS, 19 for ETS2, as SCS states them).
pub fn offers(defs: &Defs, sites: &[Site], graph: &Graph, jobs: &Jobs, city: &str, seed: u64, scale: f64) -> Vec<Offer> {
    struct Pick {
        cargo: String,
        source: usize,
        dest: usize,
    }
    let takes = |site: &Site, cargo: &str| defs.companies.get(&site.company).is_some_and(|c| c.cargo_in.iter().any(|x| x == cargo));
    let mut picks: Vec<Pick> = Vec::new();
    for (si, site) in sites.iter().enumerate().filter(|(_, s)| s.city == city) {
        let Some(company) = defs.companies.get(&site.company) else { continue };
        // The yard's cargoes in an order the seed decides.
        let mut cargoes: Vec<&String> = company.cargo_out.iter().filter(|c| defs.cargoes.get(*c).is_some_and(|c| defs.trailer_for(c).is_some())).collect();
        cargoes.sort_by_key(|c| mix(seed ^ mix(si as u64) ^ c.bytes().fold(0u64, |h, b| mix(h ^ u64::from(b)))));
        let mut made = 0;
        for cargo in cargoes {
            if made == PER_YARD {
                break;
            }
            let away = |i: usize| (sites[i].position[0] - site.position[0]).hypot(sites[i].position[2] - site.position[2]);
            let mut to: Vec<usize> = (0..sites.len()).filter(|&i| i != si && takes(&sites[i], cargo)).collect();
            if to.is_empty() {
                continue;
            }
            to.sort_by(|&a, &b| away(a).total_cmp(&away(b)));
            let among = if made < PER_YARD / 2 { to.len().min(NEAR) } else { to.len() };
            let dest = to[(mix(seed ^ mix(si as u64 + 1) ^ made as u64) % among as u64) as usize];
            picks.push(Pick { cargo: cargo.clone(), source: si, dest });
            made += 1;
        }
    }
    let made: Vec<Option<Offer>> = jobs.map(&picks, 1, &|p: &Pick| {
        let cargo = defs.cargoes.get(&p.cargo)?;
        let trailer = defs.trailer_for(cargo)?;
        let (units, cargo_kg) = defs.load_of(cargo, &defs.trailers[trailer]);
        // The game draws the load point from its running random state; ours is a hash of the job.
        let draw = mix(seed ^ mix(p.source as u64 + 2) ^ p.cargo.bytes().fold(0u64, |h, b| mix(h ^ u64::from(b))));
        let (from, pickup) = leave(graph, &sites[p.source], defs.trailers[trailer].length, draw)?;
        let (to, unload) = arrive(graph, &sites[p.dest])?;
        let road_m = road_m(graph, from, to)?;
        let map_km = road_m * scale / 1000.0;
        Some(Offer { cargo: p.cargo.clone(), source: p.source, dest: p.dest, trailer, units, cargo_kg, road_m, map_km, pay: defs.pay(cargo, units, map_km), urgency: 0, ferry_time: 0, ferry_price: 0, drawn: defs.drawable(trailer), from, to, pickup, unload })
    });
    let mut out: Vec<Offer> = made.into_iter().flatten().collect();
    out.sort_by(|a, b| (&sites[a.source].company, a.source).cmp(&(&sites[b.source].company, b.source)).then(a.road_m.total_cmp(&b.road_m)).then(a.cargo.cmp(&b.cargo)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(flags: &[u32]) -> Site {
        let spots = flags.iter().map(|&flags| Spot { position: [0.0; 3], heading: [0.0, 1.0], flags }).collect();
        Site { company: String::new(), city: String::new(), position: [0.0; 3], spots, gates: Vec::new(), prefab: 0, uid: 0, timed: false }
    }

    #[test]
    fn load_points_by_the_spec() {
        // Load bit 0x4, length code in bits 4 to 7 (14 m plus the code, 15 any), type in bits 16 to 19.
        let (unload, short, long, any, typed) = (0x1, 0x4 | 0x10, 0x4 | 0x50, 0x4 | 0xF0, 0x4 | 0xF0 | 0x6_0000);
        // A 16.2 m trailer: 15 m is too short, 19 m and any length fit, the unloading place never does.
        let s = site(&[unload, short, long, any]);
        let picked: Vec<usize> = (0..64).filter_map(|d| load_point(&s, 16.2, d)).collect();
        assert!(picked.iter().all(|&i| i == 2 || i == 3) && picked.contains(&2) && picked.contains(&3));
        // Difficulty bits do not matter for a load point.
        assert_eq!(load_point(&site(&[0x4 | 0x3 | 0xF0]), 16.2, 0), Some(0));
        // Places that name no type first; a typed place only where there is no other.
        assert!((0..32).all(|d| load_point(&site(&[typed, any]), 16.2, d) == Some(1)));
        assert_eq!(load_point(&site(&[typed]), 16.2, 0), Some(0));
        assert_eq!(load_point(&site(&[unload, short]), 16.2, 0), None);
    }
}
