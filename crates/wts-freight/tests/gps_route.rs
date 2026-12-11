//! Acceptance of the stock GPS route (A:/dev/wts-re/specs/gps-complete.md, header and section 11) on the Barstow
//! saves in `run/saves-in/barstow`: the truck's start, the company rule end, the shown pair, the strip and the map
//! panel. Needs the install (WTS_GAME) and the saves (OTS_BARSTOW_SAVES); skips when either is missing.
//! `cargo test -p wts-freight --release --test gps_route -- --ignored --nocapture`

use std::path::PathBuf;

use wts_formats::vfs::Vfs;
use wts_freight::gps_locate::{TruckIn, Under};
use wts_freight::route::{self, GpsRequest, GpsStart, GpsTarget};
use wts_freight::sites::{self, Site};
use wts_jobs::Jobs;
use wts_nav::gps::shown::{self, PanelUnit};
use wts_nav::gps::{GpsGraph, SearchScratch};

fn game() -> PathBuf {
    PathBuf::from(std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into()))
}

fn saves() -> PathBuf {
    std::env::var_os("OTS_BARSTOW_SAVES").map_or_else(|| PathBuf::from("A:/dev/world-truck-sim/run/saves-in/barstow"), PathBuf::from)
}

/// The truck's position in a save slot (`player.truck_placement`).
fn truck_at(save: &str, slot: &str) -> Option<[f64; 3]> {
    let g = wts_save::profile::load_game_file(&saves().join(save).join("save").join(slot).join("game.sii")).ok()?;
    Some(g.summary().ok()?.truck?.pos)
}

struct World {
    gps: std::sync::Arc<GpsGraph>,
    sites: Vec<Site>,
}

fn world() -> Option<World> {
    let game = game();
    if !game.exists() {
        eprintln!("skipped: no install at {}", game.display());
        return None;
    }
    let vfs = Vfs::open(&game).ok()?;
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(&game).ok()?;
    let sites = sites::load(&vfs, &jobs, "usa", &nav_path).ok()?;
    Some(World { gps: route::gps_graph(&vfs, &jobs)?, sites })
}

fn site(w: &World, company: &str, city: &str) -> usize {
    w.sites.iter().position(|s| s.company == company && s.city == city).unwrap_or_else(|| panic!("{company} in {city}"))
}

fn uid(w: &World, node: u32) -> u64 {
    w.gps.node_uid(node).0
}

/// 11.1, 12 items 1, 4, 6, 15, 16: b_road slot 4 (truck on the start node) to GPW San Diego.
#[test]
#[ignore]
fn s11_1_barstow_to_gpw_san_diego() {
    let (Some(w), Some(truck)) = (world(), truck_at("b_road", "4")) else { return eprintln!("skipped: no install or save") };
    // 3.2: the start is the truck's node, both directions.
    let (start, _) = w.gps.snap(truck, route::SNAP_BARE_M, 0).expect("a start node");
    assert_eq!(uid(&w, start), 0x5371_F032_E21A_2DB8, "start node");
    // 3.3 / 12 item 3: GPW's end state lies 4.5 m from the company item.
    let gpw = site(&w, "gpw_rd_grg", "san_diego");
    let (end, _) = route::company_node(&w.gps, &w.sites[gpw], true).expect("GPW node");
    assert_eq!(uid(&w, end), 0x5371_E47C_559A_3453, "end node");
    let gap = (0..3).map(|i| (w.gps.node_pos(end)[i] - w.sites[gpw].position[i]).powi(2)).sum::<f64>().sqrt();
    println!("GPW end node {gap:.1} m from the company item (stock 4.5)");

    let req = GpsRequest { start: GpsStart::Truck(truck), target: GpsTarget::Site(gpw, true) };
    let mut r = route::gps_search(&w.gps, &w.sites, &req, &mut SearchScratch::default()).expect("a route");
    let pair = r.frame(&w.gps, &TruckIn { pos: w.gps.node_pos(start), ..TruckIn::default() }).0;
    let (dist_mi, min) = (shown::strip_distance(pair[0], true), shown::minutes(pair[1]));
    println!(
        "{} edges, cost {:.2}, {} pops, {:.0} ms; shown {:.1} m / {:.1} s; strip \"{} h {} min; {dist_mi} mi\"; panel {:?}",
        r.entries.len() - 1,
        r.cost,
        r.pops,
        r.search_ms,
        pair[0],
        pair[1],
        min / 60,
        min % 60,
        shown::panel_distance(pair[0], true)
    );
    assert_eq!(r.entries.len() - 1, 232, "edges");
    assert!((r.cost - 193_634.53).abs() < 1.0, "cost {}", r.cost);
    assert!((pair[0] - 333_627.0).abs() < 1.0 && (pair[1] - 15_837.7).abs() < 0.1, "shown {pair:?}");
    assert_eq!((dist_mi, min), (207, 264), "strip 4 h 24 min; 207 mi");
    assert_eq!(shown::panel_distance(pair[0], true), (207, PanelUnit::Miles));
}

/// 11.3, 3.4, 12 items 2, 5: a_pickup, the truck in the Elegrid yard and its trailer there: start and target are both
/// the company node 0x5371F030561A35AC; the shown pair is arm A from the truck: 256.21 m / 14.9 s.
#[test]
#[ignore]
fn s11_3_a_pickup_truck_to_trailer_in_the_yard() {
    let (Some(w), Some(truck)) = (world(), truck_at("a_pickup", "1")) else { return eprintln!("skipped: no install or save") };
    let elegrid = site(&w, "ele_epw_svc", "barstow");
    let (node, _) = route::company_node(&w.gps, &w.sites[elegrid], false).expect("Elegrid node");
    assert_eq!(uid(&w, node), 0x5371_F030_561A_35AC, "company rule node");
    // 12 item 2: the start is not a hidden lane near the truck but the company node, 85.4 m away.
    let d = (0..3).map(|i| (w.gps.node_pos(node)[i] - truck[i]).powi(2)).sum::<f64>().sqrt();
    let req = GpsRequest { start: GpsStart::Yard(elegrid), target: GpsTarget::Site(elegrid, false) };
    let mut r = route::gps_search(&w.gps, &w.sites, &req, &mut SearchScratch::default()).expect("a route");
    let pair = r.frame(&w.gps, &TruckIn { pos: truck, ..TruckIn::default() }).0;
    println!("truck {d:.2} m from the node; shown {:.2} m / {:.1} s; panel {:?}", pair[0], pair[1], shown::panel_distance(pair[0], true));
    assert!((d - 85.40).abs() < 0.05, "truck to node {d}");
    assert!((pair[0] - 256.21).abs() < 0.05 && (pair[1] - 14.9).abs() < 0.05, "shown {pair:?}");
    assert_eq!((shown::strip_distance(pair[0], true), shown::minutes(pair[1])), (0, 0), "strip 0 min; 0 mi");
    assert_eq!(shown::panel_distance(pair[0], true), (279, PanelUnit::Yards), "panel 279 yd");
}

/// 3.4 [inferred] arm (spec: does not occur in the stock freight flow): a trailer outside any company yard is a bare
/// position snapped with the 50 m box. A target on the b_road start node itself gives a route of no edges there.
#[test]
#[ignore]
fn s3_4_inferred_trailer_outside_a_yard_snaps_with_the_50_m_box() {
    let (Some(w), Some(truck)) = (world(), truck_at("b_road", "4")) else { return eprintln!("skipped: no install or save") };
    let req = GpsRequest { start: GpsStart::Truck(truck), target: GpsTarget::Position(truck) };
    let r = route::gps_search(&w.gps, &w.sites, &req, &mut SearchScratch::default()).expect("a route");
    assert_eq!(r.entries.len(), 1, "start and target on one node");
    assert_eq!(uid(&w, GpsGraph::node_of(r.entries[0].state)), 0x5371_F032_E21A_2DB8);
    // Far from any kept item (2 km above the map) the 50 m box finds nothing: no route.
    let req = GpsRequest { start: GpsStart::Truck(truck), target: GpsTarget::Position([truck[0], truck[1] + 2000.0, truck[2]]) };
    assert!(route::gps_search(&w.gps, &w.sites, &req, &mut SearchScratch::default()).is_none());
}

/// 9, 12 item 17: the offer km table (`market_km::build_gps`) for the 7 measured pairs. Sources are company rule
/// nodes (3.5); a target city's company is the one whose nearest node is the measured target node (spec 9 runs).
#[test]
#[ignore]
fn s9_offer_km_seven_pairs() {
    let Some(w) = world() else { return };
    let pairs = [
        (("st_met_wrk", "gillette"), 0x5D3F_0F85_2901_0C14u64, 307),
        (("st_met_wrk", "gillette"), 0x3A5C_07A0_0AD1_91BF, 244),
        (("st_met_wrk", "gillette"), 0x3A5C_079C_1951_CB1A, 194),
        (("st_met_wrk", "gillette"), 0x42DD_66C0_E151_590A, 389),
        (("flv_food_str", "rapid_city"), 0x5D3F_0F85_2901_0C14, 210),
        (("flv_food_str", "rapid_city"), 0x3A5C_07A0_5211_084D, 236),
        (("ele_epw_svc", "barstow"), 0x5371_E47C_559A_3453, 328),
    ];
    let t = std::time::Instant::now();
    let table = wts_freight::market_km::build_gps(&w.gps, &w.sites, &Jobs::new(0));
    println!("offer km table: {} yards in {:.1} s", table.n, t.elapsed().as_secs_f64());
    let mut bad = Vec::new();
    for ((company, city), target, km) in pairs {
        let from = site(&w, company, city);
        let (src, _) = route::company_node(&w.gps, &w.sites[from], true).expect("source node");
        let to = (0..w.sites.len()).find(|&i| w.gps.snap(w.sites[i].position, route::SNAP_ITEM_M, 0).is_some_and(|n| uid(&w, n.0) == target)).expect("target site");
        let got = table.get(from, to);
        println!("{company} {city} (node {:#X}) -> {} {}: stock {km}, ours {got:?}", uid(&w, src), w.sites[to].company, w.sites[to].city);
        if got != Some(km) {
            bad.push((company, w.sites[to].city.clone()));
        }
    }
    assert!(bad.is_empty(), "pairs off: {bad:?}");
}
/// The prefab the Barstow yard job was planned on (7.8 worked example: the item under the standing truck).
const PLAN_PREFAB: u64 = 0x5371_F033_AB1A_11BE;

/// 7.8 worked example: Barstow Elegrid yard, quick job to GPW San Diego, searched once from the company node (3.3).
fn yard_route(w: &World) -> route::GpsRoute {
    let (elegrid, gpw) = (site(w, "ele_epw_svc", "barstow"), site(w, "gpw_rd_grg", "san_diego"));
    let req = GpsRequest { start: GpsStart::Yard(elegrid), target: GpsTarget::Site(gpw, true) };
    let mut r = route::gps_search(&w.gps, &w.sites, &req, &mut SearchScratch::default()).expect("a route");
    assert_eq!(uid(w, GpsGraph::node_of(r.entries[0].state)), 0x5371_F030_561A_35AC, "company node");
    r.plan_item = PLAN_PREFAB;
    r
}

fn node_at(w: &World, r: &route::GpsRoute, entry: usize) -> [f64; 3] {
    w.gps.node_pos(GpsGraph::node_of(r.entries[entry].state))
}

fn low16(w: &World, r: &route::GpsRoute, entry: usize) -> u64 {
    uid(w, GpsGraph::node_of(r.entries[entry].state)) & 0xFFFF
}

fn truck(pos: [f64; 3], speed: f64, under: Option<Under>) -> TruckIn {
    TruckIn { pos, heading: [0.0, 0.0, -1.0], speed, under, on_ferry: false }
}

fn prefab(uid: u64) -> Option<Under> {
    Some(Under { uid, prefab: true })
}

#[test]
fn s7_8_route_entries_of_the_yard_job() {
    let Some(w) = world() else { return eprintln!("skipped: no install") };
    let r = yard_route(&w);
    // 8.1: the rule's sums; the spec's live suffixes are about 0.09 m lower (8.1's float-rounding residual), so 0.15.
    assert!((r.entries[0].suffix[0] - 328_925.81).abs() < 0.15, "suffix(0) {}", r.entries[0].suffix[0]);
    assert_eq!([low16(&w, &r, 1), low16(&w, &r, 2), low16(&w, &r, 4)], [0x35AB, 0x35AF, 0x35AD]);
    assert!((r.entries[1].suffix[0] - 328_883.31).abs() < 0.15 && (r.entries[2].suffix[0] - 328_811.31).abs() < 0.15, "suffixes");
    assert!((r.entries[4].own[0] - 90.00).abs() < 0.01 && (r.entries[4].suffix[0] - 328_645.94).abs() < 0.15, "entry 4");
}

/// 7.3 planning-item exemption, 7.8 steps 4 and 6: at rest 32.03 m from the company node on the planning prefab, entry
/// 0 stays current and the shown distance is arm A from it: 328,925.81 + 3 x 32.03 = 329,021.9. Ours sums to 329,022.00
/// (the 0.09 m of 8.1's float-rounding residual), so the check is within 0.15.
#[test]
fn s7_8_standing_on_the_planning_prefab_keeps_entry_0() {
    let Some(w) = world() else { return eprintln!("skipped: no install") };
    let mut r = yard_route(&w);
    let n0 = node_at(&w, &r, 0);
    let at = [n0[0] + 32.03, n0[1], n0[2]];
    let (pair, drop) = r.frame(&w.gps, &truck(at, 0.0, prefab(PLAN_PREFAB)));
    println!("standing: current {:?}, shown {:.2}", r.cur, pair[0]);
    assert!(!drop && r.cur == Some(0), "current {:?} drop {drop}", r.cur);
    assert!((pair[0] - 329_021.9).abs() < 0.15, "shown {}", pair[0]);
}

/// 7.3: on the planning prefab the route is kept however far the truck is, and nothing searches again.
#[test]
fn s7_3_planning_item_exemption_keeps_the_route_far_away() {
    let Some(w) = world() else { return eprintln!("skipped: no install") };
    let mut r = yard_route(&w);
    let n0 = node_at(&w, &r, 0);
    let far = [n0[0] + 400.0, n0[1], n0[2]];
    let (_, drop) = r.frame(&w.gps, &truck(far, 0.0, prefab(PLAN_PREFAB)));
    assert!(!drop && r.cur.is_some());
}

/// 7.8 step 2b: standing at the nearest map node ...35B2 (off the route, back item ...C21A11BD), the item match picks
/// entry 1 (its node's back item is that prefab); then the lane's end at ...35AF gives the state match on entry 2.
/// Entry 2 current, truck at (-95,874.96; 13,363.67): arm B, f 0.4606, shown 328,844.47 (spec; ours within 0.15).
#[test]
fn s7_8_creeping_onto_the_next_prefab_steps_entries_0_1_2() {
    let Some(w) = world() else { return eprintln!("skipped: no install") };
    let mut r = yard_route(&w);
    // Prefab 0x...C21A11BD: entry 2's reaching item, the one the creeping truck drives onto.
    let c21a = w.gps.item_uid(r.entries[2].item);
    assert_eq!(c21a & 0xFFFF_FFFF, 0xC21A_11BD, "entry 2 item");
    let at = [-95_874.96, node_at(&w, &r, 2)[1], 13_363.67];
    // Update 1: 2.25 m from the map node ...35B2 (a node of the prefab, off the route); no lane known, so the
    // fallback position and its nearest map node decide.
    let b2 = w.gps.item_nodes(w.gps.item_by_uid(c21a).expect("prefab")).iter().copied().find(|&n| uid(&w, n) & 0xFFFF == 0x35B2).expect("node 35B2");
    let p2 = w.gps.node_pos(b2);
    let (_, drop) = r.frame(&w.gps, &truck([p2[0] + 2.25, p2[1], p2[2]], 0.5, prefab(c21a)));
    println!("current {:?}", r.cur);
    assert!(!drop && r.cur == Some(1), "after update 1: current {:?}", r.cur);
    // Update 2: the prefab's curve under the truck ends at ...35AF (entry 2's node).
    let (pair, drop) = r.frame(&w.gps, &truck(at, 0.5, prefab(c21a)));
    assert!(!drop && r.cur == Some(2), "after update 2: current {:?}", r.cur);
    let (d1, d2) = (dist3(at, node_at(&w, &r, 1)), dist3(at, node_at(&w, &r, 2)));
    println!("f {:.4}, shown {:.2}", d2 / (d1 + d2), pair[0]);
    assert!((d2 / (d1 + d2) - 0.4606).abs() < 5e-4, "f {}", d2 / (d1 + d2));
    assert!((pair[0] - 328_844.47).abs() < 0.15, "shown {}", pair[0]);
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

/// 7.8 step 2a: teleported 88.8 m from ...35AC (trailer attached, nothing under the truck): the nearest map node is
/// ...E69A35AD (31.66 m), the state match lands on entry 4, arm A = 328,645.94 + 3 x 31.66 = 328,740.92.
#[test]
fn s7_8_teleport_matches_entry_4_by_state() {
    let Some(w) = world() else { return eprintln!("skipped: no install") };
    let mut r = yard_route(&w);
    let (n0, n4) = (node_at(&w, &r, 0), node_at(&w, &r, 4));
    // The spec gives only the two distances: scan the circle of 31.66 m round entry 4's node for the point 88.8 m from
    // the company node (the nearer of the two on the side where ...E69A35AD is the nearest map node).
    let p = (0..3600)
        .map(|k| f64::from(k) * std::f64::consts::TAU / 3600.0)
        .map(|a| [n4[0] + 31.66 * a.cos(), n4[1], n4[2] + 31.66 * a.sin()])
        .filter(|p| w.gps.nearest_map_node(*p, 200.0, 0).is_some_and(|n| uid(&w, n) == 0x5371_F032_E69A_35AD))
        .min_by(|a, b| (dist3(*a, n0) - 88.8).abs().total_cmp(&(dist3(*b, n0) - 88.8).abs()))
        .expect("a point on the circle");
    println!("teleport point {:.2} m from the company node", dist3(p, n0));
    assert!((dist3(p, n0) - 88.8).abs() < 0.5);
    let (pair, drop) = r.frame(&w.gps, &truck(p, 0.0, None));
    println!("current {:?} shown {:.2}", r.cur, pair[0]);
    assert!(!drop && r.cur == Some(4), "current {:?}", r.cur);
    assert!((pair[0] - 328_740.92).abs() < 0.15 + 0.1, "shown {}", pair[0]);
}

/// 7.3 / 7.8 step 4: an item under the truck that no entry has, with the truck nowhere near a graph node (no location,
/// full locate finds nothing): the route is dropped and searched again from the truck.
#[test]
fn s7_3_off_route_with_no_location_drops_the_route() {
    let Some(w) = world() else { return eprintln!("skipped: no install") };
    let mut r = yard_route(&w);
    let away = [5_000_000.0, 0.0, 5_000_000.0];
    let (_, drop) = r.frame(&w.gps, &truck(away, 10.0, Some(Under { uid: 0xDEAD_BEEF, prefab: false })));
    assert!(drop && r.cur.is_none());
    // With no item under the truck at all the route is kept (7.8 step 4).
    let mut r = yard_route(&w);
    assert!(!r.frame(&w.gps, &truck(away, 10.0, None)).1);
}

/// 7.3, 7.8 step 4, 12 item 26: Barstow job 3 (`ots play --city barstow --job 3 --seed 1`), planned from its source
/// yard (3.3) with the truck at its start (-96,452.2; 20.1; 11,877.7), 39 m from any lane, so no item is under it
/// (this test gives no item, as the old lane stand-in did 39 m from a lane; the app now reads the item by 15.1, the drive's downward ray, which in the yard can name the planning prefab 7.8 expects: not checked here). With no current map item the route is kept
/// on the first frame and while the truck stands; before this rule our app dropped it and re-searched (77.50 km ->
/// 78.76 km).
#[test]
#[ignore]
fn s7_8_barstow_job_3_keeps_its_first_frame_route() {
    let Some(w) = world() else { return eprintln!("skipped: no install") };
    let near = |p: [f64; 2], company: Option<&str>| {
        (0..w.sites.len())
            .filter(|&i| w.sites[i].city == "barstow" && company.is_none_or(|c| w.sites[i].company == c))
            .min_by(|&a, &b| {
                let d = |i: usize| (w.sites[i].position[0] - p[0]).hypot(w.sites[i].position[2] - p[1]);
                d(a).total_cmp(&d(b))
            })
            .expect("a site")
    };
    let (source, dest) = (near([-96_436.3, 11_883.1], None), near([-98_037.2, 9_790.0], Some("cm_brx_pln")));
    let req = GpsRequest { start: GpsStart::Yard(source), target: GpsTarget::Site(dest, true) };
    let mut r = route::gps_search(&w.gps, &w.sites, &req, &mut SearchScratch::default()).expect("a route");
    let at = [-96_452.2, 20.1, 11_877.7];
    let first = r.frame(&w.gps, &truck(at, 0.0, None));
    println!("{} at {}: {} entries, first frame {:.2} m, dropped {}", w.sites[source].company, w.sites[source].city, r.entries.len(), first.0[0], first.1);
    assert!(!first.1, "the first frame keeps the route");
    assert!((first.0[0] / 1000.0 - 77.50).abs() < 0.2, "the route planned from the yard, not a re-search ({:.2} km)", first.0[0] / 1000.0);
    for _ in 0..60 {
        assert!(!r.frame(&w.gps, &truck(at, 0.0, None)).1, "kept while standing");
    }
}

/// gps-complete 17.3 Check Y1 (RUN Y1, stock measured): on the Aberdeen SD yard prefab the start is the exit point nearest the
/// TRUCK snapped to a map node in 200 m, not the company rule's node. The three measured truck spots and start nodes.
#[test]
#[ignore]
fn s17_3_y1_aberdeen_start_follows_the_truck_not_the_company() {
    let Some(w) = world() else { return eprintln!("skipped: no install") };
    // (truck x, z, expected start node x, y, z): the spec's census values, 0.1 m.
    let cases = [(-10916.9, -37116.2, -10938.1, 23.87, -37153.3), (-10920.0, -36988.2, -10920.0, 23.87, -36988.2), (-10801.4, -36944.1, -10920.0, 23.87, -36988.2)];
    for (tx, tz, nx, ny, nz) in cases {
        // The prefab is the one whose exit point lies at the truck spot (the first two spots are exits).
        let near = |p: &[f64; 3], x: f64, z: f64| (p[0] - x).hypot(p[2] - z) < 150.0;
        let Some((&uid, exits)) = w.gps.exits.iter().find(|(_, v)| v.iter().any(|p| near(p, -10920.0, -36988.2)) && v.iter().any(|p| near(p, -10916.9, -37116.2))) else { return eprintln!("skipped: no Aberdeen prefab") };
        let y = exits.iter().map(|p| p[1]).fold(f64::NAN, f64::min);
        let t = TruckIn { pos: [tx, y, tz], under: Some(Under { uid, prefab: true }), ..TruckIn::default() };
        let req = GpsRequest { start: GpsStart::Located(t), target: GpsTarget::Position([nx, ny, nz]) };
        let mut scratch = SearchScratch::default();
        let r = route::gps_search(&w.gps, &w.sites, &req, &mut scratch).expect("a route (the target is the stock start node)");
        let at = w.gps.node_pos(wts_nav::gps::GpsGraph::node_of(r.entries[0].state));
        assert!((at[0] - nx).abs() < 0.2 && (at[1] - ny).abs() < 0.2 && (at[2] - nz).abs() < 0.2, "truck ({tx}, {tz}): start node {at:?}, stock ({nx}, {ny}, {nz})");
    }
}
