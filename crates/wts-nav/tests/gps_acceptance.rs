//! GPS graph acceptance against stock measurements (specs gps-complete sections 2, 4, 8.1, 9, 11.1).
//! Every test needs the game install and the measured logs, so all are `#[ignore]` and skip
//! cleanly when a file is missing. Run: `cargo test -p wts-nav --release --test gps_acceptance -- --ignored --nocapture`.
//! Paths: env `WTS_GAME` (install), `OTS_GPS_NAVGEN_LOG` (stock-navgen-full.log), `OTS_GPS_E232` (e232.tsv).

use std::path::PathBuf;
use std::sync::OnceLock;

use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_nav::gps::{GpsGraph, SearchScratch, check, navcache};

const DEFAULT_GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
const DEFAULT_LOG: &str = "A:/dev/wts-re/memwatch/runs/nav/stock-navgen-full.log";
const DEFAULT_E232: &str = "A:/dev/world-truck-sim/run/stock-kit/gpsB/notes/e232.tsv";

fn path(env: &str, default: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var(env).unwrap_or_else(|_| default.into()));
    if p.exists() {
        Some(p)
    } else {
        eprintln!("skip: {} not found", p.display());
        None
    }
}

/// The graph, built once per test binary. None when the install is missing.
fn graph() -> Option<&'static GpsGraph> {
    static G: OnceLock<Option<GpsGraph>> = OnceLock::new();
    G.get_or_init(|| {
        let game = path("WTS_GAME", DEFAULT_GAME)?;
        let vfs = Vfs::open(&game).ok()?;
        let jobs = Jobs::new(std::thread::available_parallelism().map_or(4, |n| n.get()));
        let t = std::time::Instant::now();
        let g = GpsGraph::build(&vfs, &jobs).expect("gps graph build");
        eprintln!("gps graph: {} nodes, {} edges, built in {:.0} ms, {:.1} MB", g.nodes.len(), g.edges.len(), t.elapsed().as_secs_f64() * 1e3, g.bytes() as f64 / 1e6);
        Some(g)
    })
    .as_ref()
}

fn node(g: &GpsGraph, uid: u64) -> u32 {
    g.find_node(uid, u16::MAX).unwrap_or_else(|| panic!("node {uid:#x} not in the graph"))
}

/// (a) Every edge of the stock navgen dump that our graph has: cost within 0.008 (spec 4).
#[test]
#[ignore]
fn a_s4_every_dump_edge_cost_within_0008() {
    let (Some(g), Some(log)) = (graph(), path("OTS_GPS_NAVGEN_LOG", DEFAULT_LOG)) else { return };
    let dump = check::parse_navgen(&log).expect("read the navgen log");
    let r = check::compare(g, &dump, 0);
    eprintln!(
        "(a) dump edges {}, matched {}, within 0.008 {}, off {}, max error {:.4}, missing {}, extra {} by kind {:?}",
        r.dump_edges, r.matched, r.within, r.cost_mismatch, r.max_cost_error, r.missing_edge, r.extra, r.extra_by_kind
    );
    eprintln!("{}", r.text);
    assert_eq!(r.within, r.matched, "edges off by more than 0.008");
}

/// (b) Barstow b_road → GPW San Diego (spec 11.1): 232 edges, cost 193,634.53, Σ distance and time,
/// each entry as in e232.tsv.
#[test]
#[ignore]
fn b_s11_1_barstow_to_gpw_route() {
    let (Some(g), Some(e232)) = (graph(), path("OTS_GPS_E232", DEFAULT_E232)) else { return };
    let a = node(g, 0x5371_F032_E21A_2DB8);
    let b = node(g, 0x5371_E47C_559A_3453);
    let mut sc = SearchScratch::new(g.states());
    let p = g.search(&GpsGraph::states_of(a), &GpsGraph::states_of(b), &mut sc).expect("a route");
    eprintln!("(b) edges 232 / {}, cost 193634.53 / {:.2}, distance 333627.66 / {:.2}, time 15837.74 / {:.2}, pops {}", p.edges.len(), p.cost, p.distance(), p.time(), p.pops);
    let want: Vec<(f64, f64)> = std::fs::read_to_string(&e232)
        .expect("read e232")
        .lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            Some((c.get(2)?.parse().ok()?, c.get(3)?.parse().ok()?))
        })
        .collect();
    let mut bad = 0;
    for (i, (e, w)) in p.edges.iter().zip(&want).enumerate() {
        if (e.dist - w.0).abs() > 0.01 || (e.time - w.1).abs() > 0.01 {
            bad += 1;
            if bad <= 10 {
                eprintln!("  entry {}: dist {} / {:.4}, time {} / {:.4}, item {:#x} kind {}", i + 1, w.0, e.dist, w.1, e.time, g.item_uid(e.item), e.kind);
            }
        }
    }
    eprintln!("(b) entries off: {bad} of {}", want.len());
    assert_eq!(p.edges.len(), 232);
    assert!((p.cost - 193_634.53).abs() < 0.5, "cost {}", p.cost);
    assert!((p.distance() - 333_627.66).abs() < 0.5, "distance {}", p.distance());
    assert!((p.time() - 15_837.74).abs() < 0.5, "time {}", p.time());
    assert_eq!(bad, 0, "entries off");
}

/// (c) The 7 offer pairs of spec section 9 via the flood of 9 (f32, U-turns allowed) on the unreduced graph; the
/// reduced graph with every company protected is checked in wts-freight `gps_route` and `navcache_whole`.
#[test]
#[ignore]
fn c_s9_offer_km_seven_pairs() {
    let Some(g) = graph() else { return };
    let pairs: [(u64, u64, u32, &str); 7] = [
        (0x3A5C_079C_C5D1_FC70, 0x5D3F_0F85_2901_0C14, 307, "Gillette st_met_wrk -> Buffalo SD"),
        (0x3A5C_079C_C5D1_FC70, 0x3A5C_07A0_0AD1_91BF, 244, "Gillette st_met_wrk -> Casper"),
        (0x3A5C_079C_C5D1_FC70, 0x3A5C_079C_1951_CB1A, 194, "Gillette st_met_wrk -> Sheridan"),
        (0x3A5C_079C_C5D1_FC70, 0x42DD_66C0_E151_590A, 389, "Gillette st_met_wrk -> Glendive"),
        (0x5D3F_0F8A_2781_4F69, 0x5D3F_0F85_2901_0C14, 210, "Rapid City flv_food_str -> Buffalo SD"),
        (0x5D3F_0F8A_2781_4F69, 0x3A5C_07A0_5211_084D, 236, "Rapid City flv_food_str -> Gillette fb_farm_mkt"),
        (0x5371_F030_561A_35AC, 0x5371_E47C_559A_3453, 328, "Barstow ele_epw_svc -> GPW"),
    ];
    let fg = navcache::flood_graph(g, &[]);
    let mut sc = navcache::Scratch::default();
    let mut off = 0;
    for (s, t, km, name) in pairs {
        let got = navcache::flood(&fg, node(g, s), &[node(g, t)], &mut sc)[0];
        eprintln!("(c) {name}: {km} / {got:?}");
        if got != Some(km) {
            off += 1;
        }
    }
    assert_eq!(off, 0, "offer km off");
}

/// (d) a_pickup: the Elegrid company node exists and is not hidden (spec 3.3, 3.4).
#[test]
#[ignore]
fn d_s3_4_a_pickup_company_node_present() {
    let Some(g) = graph() else { return };
    let n = g.find_node(0x5371_F030_561A_35AC, u16::MAX);
    eprintln!("(d) node 0x5371F030561A35AC: {n:?}, out edges {}", n.map_or(0, |n| GpsGraph::states_of(n).iter().map(|&s| g.edges_from(s).len()).sum::<usize>()));
    let n = n.expect("node present");
    assert!(GpsGraph::states_of(n).iter().any(|&s| !g.edges_from(s).is_empty()), "node has no edges (hidden)");
}
