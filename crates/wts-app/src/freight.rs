//! Cargo jobs in `ots`: the `ots jobs` listing and the job of `ots play --job N`
//! (`docs/jobs.md`). The data and the rules are in `wts-freight`; this file
//! is the part that needs the truck, the window and the frame loop.
//!
//! A frame does no search and allocates nothing: the route is searched by a
//! worker job ([`wts_freight::route::search`]) and arrives as a finished line;
//! the frame moves a tracker along it, measures the trailer against the
//! unloading places and formats the advisor's row into a fixed buffer.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use glam::{Quat, Vec3};
use wts_drive::{TrailerChoice, TrailerSpec, TrailerState, TruckSpec, TruckState};
use wts_formats::vfs::Vfs;
use wts_freight::backing::{Input as BackInput, Params as BackParams};
use wts_freight::yard::YardDriver;
use wts_freight::defs::Defs;
use wts_freight::delivery::{Fit, Stage, TOLERANCE, step};
use wts_freight::offers::{self, Offer};
use wts_freight::route::{GpsRequest, GpsRoute, GpsStart, GpsTarget, Line, Route, Tracker};
use wts_freight::gps_locate::{TruckIn, Under};
use wts_freight::sites::{self, Site, Spot};
use wts_input::Controls;
use wts_jobs::{Handle, Jobs};
use wts_nav::Graph;
use wts_nav::query::{Hit, RouteScratch};

use super::Autopilot;
use crate::ui::route as shown;
use crate::ui::{DESIGN_HEIGHT, DESIGN_WIDTH};
use crate::{Common, take};

/// The scripted run starts turning in to the unloading place this far before the route's end, metres.
const TURN_IN_M: f64 = 12.0;
/// A scripted run that stands this long against something gives up, seconds.
const STUCK_S: f64 = 15.0;
/// Off a pick-up place, standing this long with the throttle open is standing against something: the run
/// backs off `BACK_OFF_M` and plans its way out again from there, at most `BACK_OFFS` times, seconds.
const PUSH_S: f64 = 3.0;
const BACK_OFF_M: f64 = 4.0;
const BACK_OFFS: u8 = 3;
/// Ways out planned for the truck and trailer together (`rig_way`) per pick-up, at most.
const RIG_PLANS: u8 = 3;

#[path = "rig_way.rs"]
mod rig_way;
#[path = "rig_case.rs"]
mod rig_case;
#[path = "ground_item.rs"]
mod ground_item;

/// The scripted run's way out planned with the trailer (`rig_way::plan`).
enum RigWay {
    None,
    /// Wanted at the next frame the grid is ready.
    Want,
    Planning(std::thread::JoinHandle<Result<Vec<rig_way::WayPt>, String>>),
    /// The planned places, the one reached, and the range presses made and seconds to the next.
    Follow { pts: Vec<rig_way::WayPt>, at: usize, presses: u8, wait: f64 },
}

/// Top speed of the scripted run on the road, m/s (30 mph: streets). `OTS_JOB_MPH` in the environment sets another, so an offer over about 4 km fits a 10-minute run.
const SCRIPT_CRUISE: f32 = 13.4;
/// A truck this far from its route for [`OFF_ROUTE_S`] seconds gets a new one.
const OFF_ROUTE_M: f32 = 60.0;
const OFF_ROUTE_S: f64 = 3.0;

/// Metres of the real world per metre of map (SCS states 1:20 for ATS and 1:19 for ETS2), and whether distances read in kilometres.
pub(super) fn map_units(map: &str) -> (f64, bool) {
    if map == "usa" { (20.0, false) } else { (19.0, true) }
}

fn city_token(name: &str) -> String {
    name.trim().to_lowercase().replace([' ', '-'], "_")
}

pub(super) struct Loaded {
    pub defs: Defs,
    pub sites: Vec<Site>,
    graph: Arc<Graph>,
    pub offers: Vec<Offer>,
}

pub(super) fn load(c: &Common, vfs: &Vfs, jobs: &Jobs, graph: Option<Arc<Graph>>, city: &str, seed: u64) -> Result<Loaded> {
    let t = Instant::now();
    let defs = Defs::load(vfs);
    let nav_path = wts_nav::cache::path_for(&c.game)?;
    let fresh = sites::cached(&nav_path, &c.map).is_none();
    if fresh {
        println!("jobs: reading the map's companies (once per game version) ...");
    }
    let sites = sites::load(vfs, jobs, &c.map, &nav_path)?;
    let graph = match graph {
        Some(g) => g,
        None => Arc::new(wts_nav::cache::load(&nav_path).context("the lane graph (ots play builds it on its first start)")?),
    };
    let t_offers = Instant::now();
    let offers = offers::offers(&defs, &sites, &graph, jobs, city, seed, map_units(&c.map).0);
    println!(
        "jobs: {} cargoes, {} trailer definitions, {} companies, {} yards on the map; economy from {}: fixed revenue {:.0}, revenue per km coefficient {:.2}; {} offers in {city} routed in {:.2} s (everything {:.2} s)",
        defs.cargoes.len(),
        defs.trailers.len(),
        defs.companies.len(),
        sites.len(),
        if defs.economy.from_game { "the game's economy_data.sii" } else { "our defaults (the game's file did not load)" },
        defs.economy.fixed_revenue,
        defs.economy.revenue_coef_per_km,
        offers.len(),
        t_offers.elapsed().as_secs_f64(),
        t.elapsed().as_secs_f64()
    );
    Ok(Loaded { defs, sites, graph, offers })
}

pub(super) fn company_name<'a>(defs: &'a Defs, site: &'a Site) -> &'a str {
    defs.companies.get(&site.company).map(|c| c.name.as_str()).filter(|n| !n.is_empty()).unwrap_or(&site.company)
}

/// One offer as a line of text.
fn offer_line(l: &Loaded, o: &Offer, metric: bool) -> String {
    let (from, to) = (&l.sites[o.source], &l.sites[o.dest]);
    let (dist, unit, mass, mass_unit) = if metric { (o.map_km, "km", o.cargo_kg, "kg") } else { (o.map_km / 1.609_344, "mi", o.cargo_kg * 2.204_623, "lb") };
    format!(
        "{} x{} ({mass:.0} {mass_unit}) on {}{}, {} ({}) to {} in {} ({}): {dist:.1} {unit} ({:.2} km of road), pay {:.0}",
        o.cargo,
        o.units,
        l.defs.trailers[o.trailer].name,
        if o.drawn { "" } else { " [trailer not built yet]" },
        company_name(&l.defs, from),
        from.company,
        company_name(&l.defs, to),
        to.city,
        to.company,
        o.road_m / 1000.0,
        o.pay
    )
}

/// `ots jobs --city NAME [--seed S] [--spots]`: the offers of a city as text.
pub fn jobs(c: &Common, mut args: Vec<String>) -> Result<()> {
    let city = city_token(&take(&mut args, "--city").unwrap_or_else(|| "barstow".into()));
    let seed: u64 = take(&mut args, "--seed").map(|s| s.parse()).transpose().context("--seed")?.unwrap_or(0);
    let spots = super::flag(&mut args, "--spots");
    if !args.is_empty() {
        bail!("unknown arguments: {args:?} (ots jobs --city NAME [--seed S] [--spots])");
    }
    let vfs = Vfs::open(&c.game).with_context(|| c.game.display().to_string())?;
    let pool = Jobs::new(c.jobs);
    let l = load(c, &vfs, &pool, None, &city, seed)?;
    let metric = map_units(&c.map).1;
    if spots {
        for s in l.sites.iter().filter(|s| s.city == city) {
            println!("{} ({}) at {:.1}, {:.1}, {:.1}", s.company, company_name(&l.defs, s), s.position[0], s.position[1], s.position[2]);
            for p in &s.spots {
                let lane = l.graph.nearest_with(p.position, 1.0, wts_nav::eflag::MAIN);
                let side = |need: u16| l.graph.nearest_with(p.position, 1.0, need).map_or([0.0; 3], |h| [f64::from(h.distance), h.position[0], h.position[2]]);
                let (out, into) = (side(wts_nav::eflag::TO_MAIN), side(wts_nav::eflag::FROM_MAIN));
                println!(
                    "  place {} (flags {:#x}) at {:.1}, {:.1}, {:.1} facing {:.2}, {:.2}; nearest lane of the network {:.1} m, lane out {:.1} m at {:.1}, {:.1}, lane in {:.1} m at {:.1}, {:.1}",
                    p.name(),
                    p.flags,
                    p.position[0],
                    p.position[1],
                    p.position[2],
                    p.heading[0],
                    p.heading[1],
                    lane.map_or(-1.0, |h| h.distance),
                    out[0],
                    out[1],
                    out[2],
                    into[0],
                    into[1],
                    into[2]
                );
            }
            match offers::arrive(&l.graph, s) {
                Some((hit, Some(i))) => println!("  a route to this yard ends {:.1} m from the approach of place {} (flags {:#x}) at {:.1}, {:.1}", hit.distance, i + 1, s.spots[i].flags, hit.position[0], hit.position[2]),
                _ => println!("  a route to this yard ends at its nearest lane: no unloading place"),
            }
        }
    }
    if l.offers.is_empty() {
        let mut cities: Vec<&str> = l.sites.iter().map(|s| s.city.as_str()).collect();
        cities.dedup();
        bail!("no offers in {city}: no company yard of that city ships a cargo ({} cities have yards)", cities.len());
    }
    for (i, o) in l.offers.iter().enumerate() {
        println!("{:3}  {}", i + 1, offer_line(&l, o, metric));
    }
    pool.shutdown();
    Ok(())
}

/// The first-job selection found nothing (D R23) or the take failed (D R24): stock quits the game.
#[derive(Debug)]
pub struct FirstJobQuit;

impl std::fmt::Display for FirstJobQuit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Error generating first job!")
    }
}

impl std::error::Error for FirstJobQuit {}

// ---- the job of `ots play --job N` ---------------------------------------------

pub(super) struct Args {
    n: usize,
    city: String,
    seed: u64,
    /// `--first-job`: the stock market's first job of a new career in `city` (first-job.md 2.2), not offer `n`.
    first: bool,
}

impl Args {
    /// The first-job selection for the HQ `city` (D R7a: a load with no job and bit 3 clear).
    pub fn first_job(city: &str, seed: u64) -> Self {
        Self { n: 0, city: city_token(city), seed, first: true }
    }

    /// `--first-job`: the stock first-job selection, not offer `n`.
    pub fn is_first(&self) -> bool {
        self.first
    }

    /// The city whose offers the job is picked from.
    pub fn city(&self) -> &str {
        &self.city
    }

    /// Builds job selection from a loaded save file (`save` hook).
    pub fn from_save(city: String, seed: u64, offer: usize) -> Self {
        Self { n: offer, city: city_token(&city), seed, first: false }
    }

    /// Takes `--job N` and `--seed S`. With a job, `--city` names whose
    /// offers `N` counts in (Barstow without it) and no longer where the truck starts.
    pub fn take(args: &mut Vec<String>, city: Option<String>) -> Result<(Option<Args>, Option<String>)> {
        let first = crate::fly::flag(args, "--first-job");
        let seed: u64 = take(args, "--seed").map(|s| s.parse()).transpose().context("--seed")?.unwrap_or(0);
        match take(args, "--job").map(|s| s.parse::<usize>()).transpose().context("--job N")? {
            Some(n) => Ok((Some(Args { n, city: city_token(city.as_deref().unwrap_or("barstow")), seed, first: false }), None)),
            None if first => Ok((Some(Args { n: 0, city: city_token(city.as_deref().unwrap_or("barstow")), seed, first: true }), None)),
            None => Ok((None, city)),
        }
    }
}

/// The drive ground's steps for the way-out grid.
enum LeaveGround {
    /// Not yet handed a ground view (frames waited).
    Want(u32),
    /// Being cast on a thread.
    Casting(std::thread::JoinHandle<Vec<bool>>),
    /// Merged into the grid, or given up.
    Done,
}

/// What the scripted run is doing.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Leg {
    /// From the pick-up place to the route.
    Leave,
    Road,
    /// The route's last metres, slowly, to its very end.
    End,
    /// Turn round, line up on the place's axis and back the trailer's tail onto
    /// its node (`wts_freight::backing`).
    Back,
    Stop,
}

/// The game files of the trailer a job's cargo is on, owned so the job can hand out a `TrailerChoice`.
#[derive(Clone)]
struct TrailerFiles {
    chassis: String,
    definition: String,
    body: String,
}

/// The scripted run's straight reverse off a load point before it turns round (`Job::leave_back`).
struct LeaveBack {
    from: [f64; 2],
    f: [f64; 2],
    back: f64,
    presses: u8,
    wait: f64,
    /// Gone back far enough: now into drive again.
    backed: bool,
}

/// The stock GPS route's shown numbers (gps-complete.md 8): searched on a worker over the item graph (3, 5) and
/// matched to the truck each frame (7.3, 8.2). The lane route stays for driving and the drawn line.
pub(super) struct GpsStrip {
    gps: Arc<wts_nav::gps::GpsGraph>,
    /// The job's source and destination sites: `GpsStart::Yard(0)`, `GpsTarget::Site(1, ..)`.
    sites: Arc<Vec<Site>>,
    target: GpsTarget,
    scratch: Arc<Mutex<wts_nav::gps::SearchScratch>>,
    pending: Option<Handle<Option<GpsRoute>>>,
    route: Option<GpsRoute>,
    /// A search asked for, made on the next frame (the truck's item is known there).
    want: Option<GpsStart>,
    /// The item the truck stands on (15.1).
    ground: ground_item::GroundItem,
    /// The player's avoid pins as GPS states (gps-complete 3.2, 5, 6): closed to the search except as start or target.
    /// `set_avoid` replaces them; `OTS_GPS_AVOID=<state>,<state>` seeds them (the pin editor is not in the app yet).
    avoid: Arc<Vec<u32>>,
}

/// `OTS_GPS_AVOID`: comma-separated GPS states to close (gps-complete 3.2, 5); empty when unset.
fn avoid_from_env() -> Vec<u32> {
    std::env::var("OTS_GPS_AVOID").map(|v| v.split(',').filter_map(|s| s.trim().parse().ok()).collect()).unwrap_or_default()
}

/// A job that ends takes its route off the navigation channel (8.5: 0 / 0 with no route).
impl Drop for GpsStrip {
    fn drop(&mut self) {
        super::play_bus::set_navigation(None);
    }
}

impl GpsStrip {
    /// None when the item graph does not build (the strip then shows the lane route's numbers).
    pub fn new(vfs: &Vfs, jobs: &Jobs, source: &Site, dest: &Site, target: GpsTarget) -> Option<Self> {
        let gps = wts_freight::route::gps_graph(vfs, jobs)?;
        ground_item::prepare(vfs);
        Some(Self { gps, sites: Arc::new(vec![source.clone(), dest.clone()]), target, scratch: Arc::default(), pending: None, route: None, want: None, ground: Default::default(), avoid: Arc::new(avoid_from_env()) })
    }

    /// Asks for a new search (3.2), made on the next frame from where the truck is then; the route in use stays
    /// until it is in.
    pub fn search(&mut self, start: GpsStart) {
        self.want = Some(start);
    }

    /// The route as stock's save keeps it (LR7): the search start (entry 0 of the route) and the target (its last entry),
    /// as saved points. None while no route is in.
    pub fn saved_route(&self) -> Option<crate::save::GpsSave> {
        use wts_freight::route::{waypoint_of, SavedLists};
        let r = self.route.as_ref()?;
        let (first, last) = (r.entries.first()?, r.entries.last()?);
        let at = |s: u32| waypoint_of(&self.gps, wts_nav::gps::GpsGraph::node_of(s));
        Some(crate::save::GpsSave { kind: 1, lists: SavedLists { behind: vec![at(first.state)], ahead: vec![at(last.state)], ..SavedLists::default() } })
    }

    /// A save load (LR1-LR4, LR11): the saved lists become the route state's lists, and the first search starts from
    /// behind[0] as restored, not from the truck. Behind empty after the restore: the search starts from the truck's
    /// graph location (`GpsStart::Truck`, LR12). Route kind 0 clears the route.
    pub fn restore_lists(&mut self, saved: &crate::save::GpsSave, truck: [f64; 3]) {
        use wts_freight::route::LoadStart;
        let r = wts_freight::route::restore(&self.gps, saved.kind, &saved.lists);
        match r.start {
            LoadStart::None => {
                self.route = None;
                self.want = None;
            }
            LoadStart::Stored(s) => self.search(s),
            LoadStart::Truck => self.search(GpsStart::Truck(truck)),
        }
        if r.applied {
            println!("job: route restored from the save: {} behind, {} ahead, {} avoid, {} history (LR1-LR4); first search from {:?}", r.lists.behind.len(), r.lists.ahead.len(), r.lists.avoid.len(), r.lists.history.len(), r.start);
        }
    }

    /// Replaces the avoid pins (gps-complete 6) and asks for a new search (3.2: the avoid editor).
    #[allow(dead_code)] // the pin editor calls this once it exists
    pub fn set_avoid(&mut self, states: Vec<u32>, from: GpsStart) {
        self.avoid = Arc::new(states);
        self.search(from);
    }

    /// The truck as the GPS location rule reads it (7.8 step 3): the item under it (15.1: the drive's downward ray and
    /// the invisible-item fallback, `ground_item.rs`) and the signed speed. The location itself (curves, road side,
    /// nearest node) is read from the GPS graph (7.8 step 3).
    fn truck_in(&mut self, graph: &Graph, truck: &TruckState) -> TruckIn {
        let pos = truck.position;
        let under = self.ground.under(graph, truck);
        let f = Quat::from_array(truck.orientation) * Vec3::NEG_Z;
        TruckIn { pos, heading: [f64::from(f.x), f64::from(f.y), f64::from(f.z)], speed: f64::from(truck.speed), under, on_ferry: false }
    }

    /// The item under the truck as of the drive's last ground test (gps-complete.md 15.1; firstjob-complete.md LR19-LR21), for
    /// the route searches the callers start from the truck ([`wts_freight::route::search_from_under`]).
    pub fn under(&mut self, graph: &Graph, truck: &TruckState) -> Option<Under> {
        self.ground.under(graph, truck)
    }

    /// This frame's shown pair (game metres, seconds; 8.2), None until a route is in. A route the truck left
    /// (7.3) is dropped and searched again from the truck.
    pub fn frame(&mut self, jobs: &Jobs, graph: &Graph, truck: &TruckState, lockstep: bool) -> Option<[f64; 2]> {
        let pair = self.shown_pair(jobs, graph, truck, lockstep);
        super::play_bus::set_navigation(pair); // 8.5: the navigation channel's record (0 / 0 with no route)
        pair
    }

    fn shown_pair(&mut self, jobs: &Jobs, graph: &Graph, truck: &TruckState, lockstep: bool) -> Option<[f64; 2]> {
        let (tin, pos) = (self.truck_in(graph, truck), truck.position);
        let (item, prefab) = tin.under.map_or((0, false), |u| (u.uid, u.prefab));
        if let Some(start) = self.want.take() {
            let start = start_at_truck(start, tin); // 17.1, 17.4, Y1
            let (gps, sites, scratch, avoid) = (self.gps.clone(), self.sites.clone(), self.scratch.clone(), self.avoid.clone());
            let req = GpsRequest { start, target: self.target };
            // 7.3: the request stores the item under the truck, a prefab's only (0 for none or a road).
            let plan_item = if prefab { item } else { 0 };
            self.pending = Some(jobs.spawn(move || {
                let mut sc = scratch.lock().unwrap_or_else(|e| e.into_inner());
                let mut r = wts_freight::route::gps_search_avoid(&gps, &sites, &req, &avoid, &mut sc)?;
                r.plan_item = plan_item;
                Some(r)
            }));
        }
        if self.pending.as_ref().is_some_and(|h| lockstep || h.is_done()) {
            match self.pending.take().and_then(Handle::join) {
                Some(r) => {
                    let all = wts_nav::gps::shown::shown(&r.entries, wts_nav::gps::shown::Arm::A { next: 0, d: 0.0 }, false);
                    println!("job: GPS route of {:.2} km, {:.1} min over {} entries; searched on a worker in {:.1} ms ({} pops); planned on item {:#x}", all[0] / 1000.0, all[1] / 60.0, r.entries.len(), r.search_ms, r.pops, r.plan_item);
                    self.route = Some(r);
                }
                None => println!("job: no GPS route to the destination"),
            }
        }
        let r = self.route.as_mut()?;
        let (pair, drop) = r.frame(&self.gps, &tin);
        if drop {
            self.route = None;
            if self.pending.is_none() && self.want.is_none() {
                println!("job: off the GPS route (7.3): searching again from here");
                self.want = Some(GpsStart::Truck(pos));
            }
            return None;
        }
        Some(pair)
    }
}

pub(super) struct Job {
    graph: Arc<Graph>,
    city: String,
    seed: u64,
    offer: usize,
    pub cargo_kg: f32,
    /// Freight cargo fragility for the damage event (damage-complete DC-06).
    cargo_fragility: f32,
    /// Where the truck starts so the trailer stands in the pick-up place, and its direction.
    pub start: ([f64; 3], [f64; 2]),
    /// Job menu (job_menu.rs): the origin of the trailer standing in the pick-up place (Y is the place's node), and the kingpin's height above that origin.
    pub stand: ([f64; 3], f32),
    /// The trailer's model box (min, max; -z forward), for the test before it is made (spawn_sweep.rs).
    pub trailer_box: ([f32; 3], [f32; 3]),
    /// The pick-up place is a load point (`trailer-parking.md`, "Load points"): the rig starts at the node's height.
    at_load_point: bool,
    /// The sim harness: wait for the workers' results (route searches, the drive ground's steps) on the frame
    /// they are asked for, so a run does the same at every machine load. Play polls them (`set_lockstep`).
    lockstep: bool,
    summary: String,
    dest_name: String,
    dest_city: String,
    dest_company: String,
    /// Save hook: the job in stock's terms and its trailer definition.
    stock: (wts_save::first::FirstJob, String),
    first_save_offer: Option<(crate::save::stock_take::OfferIn, u32, [Option<crate::save_quick::Spot>; 3])>,
    pay: f64,
    /// Econ hook: the price to book when delivered; `None` without `--econ`.
    pub econ: Option<super::econ_hook::Ticket>,
    planned_m: f64,
    /// The destination's unloading places, and the one the route leads to.
    unload: Vec<Spot>,
    aim: Option<Spot>,
    /// trailer-parking.md 0.3, 0.4 (skip parking): the pose the rig is put at, asked for once by the scripted run.
    autopark_req: Option<([f64; 3], [f64; 2])>,
    autoparked: bool,
    /// Set by the window run (play.rs), which can put the rig on the spot; the job simulations back in as before.
    autopark_on: bool,
    /// Seconds the scripted run has driven on towards the spot to open the skip window.
    skip_drive_s: f64,
    /// Truck origin to the trailer's rear end along a straight rig (set while driving straight).
    straight_tail_d: f64,
    dest_at: [f64; 3],
    to: Hit,
    /// Z of the trailer's rear end in the trailer's own frame (the tail goes on a place's node).
    tail_z: f32,
    files: Option<TrailerFiles>,
    backing: Option<YardDriver>,
    /// What stands around the pick-up place (sampled once, when the scripted run first leaves).
    leave_grid: Option<Option<wts_freight::yard::YardGrid>>,
    /// The drive ground's steps for `leave_grid` (`collide_view::ground_steps`).
    leave_ground: LeaveGround,
    /// What stands around the delivery place, sampled at the route's end, and its drive ground's steps
    /// (a raised edge beside Angel City Airport's staging point stopped 3:3; the obstacles alone miss it).
    yard_grid: Option<Option<wts_freight::yard::YardGrid>>,
    yard_ground: LeaveGround,
    /// The point on the first lane's axis the scripted run goes to first, once looked for (None inside: straight to the lane).
    leave_stage: Option<Option<[f64; 2]>>,
    /// A turn round before leaving: where it began, the straight metres first, to the right, the swing, and the
    /// heading to turn on to when the plan turned on past the first heading facing the way out.
    leave_turn: Option<Option<([f64; 2], [f64; 2], f64, bool, f64, Option<[f64; 2]>)>>,
    /// A straight reverse before that turn round: where it began, its heading, the metres to go back,
    /// the range presses made and the seconds to the next one.
    leave_back: Option<LeaveBack>,
    /// How far the truck's rear axles stand behind its position, metres: a turn swings the position round them.
    rear_axle_m: f64,
    /// The truck's rear axles to the middle of the trailer's axles, along the rig in line, metres.
    trailer_turn_m: f64,
    /// How far the truck's chassis reaches ahead of its position, metres.
    front_m: f64,
    /// Seconds of the last frame.
    dt: f64,
    /// The trailer's tail (x, z) and nose direction, as of this frame.
    tail: [f64; 2],
    /// Frames the way out has waited for the trailer to be read (its tail is 0, 0 until it is).
    tail_wait: u16,
    /// A route start after a load waits for the drive's first ground test: the frames waited so far.
    load_wait: Option<u16>,
    nose: [f64; 2],
    /// Metres from the route's end to the unloading place's node: the part of the line the lanes do not cover.
    yard_m: f64,
    /// The GPS route behind the strip's numbers (gps-complete.md), when the item graph builds.
    gps: Option<GpsStrip>,
    scale: f64,
    metric: bool,
    avg_kph: f64,
    script: bool,

    scratch: Arc<Mutex<RouteScratch>>,
    pending: Option<Handle<Option<Route>>>,
    line: Option<Arc<Line>>,
    /// A fresh route's lanes, until the scripted driver has taken them.
    new_path: Option<Vec<u32>>,
    routes: u32,
    no_route: bool,
    tracker: Tracker,
    off_route_s: f64,

    stage: Stage,
    fit: Option<Fit>,
    hitch: bool,
    driven_m: f64,
    last_at: Option<[f64; 3]>,
    parked_s: Option<f64>,
    delivered_s: Option<f64>,

    leg: Leg,
    /// Seconds the scripted run has stood still while it meant to drive.
    stuck_s: f64,
    shots: u8,
    map_asked_s: Option<f64>,
    /// The way out planned with the trailer, and how many were asked for.
    rig_way: RigWay,
    rig_plans: u8,
    /// Seconds stood with the throttle open, back-offs made, and a back-off to plan again after.
    pushing_s: f64,
    backoffs: u8,
    replan_after_back: bool,
    /// At the delivery place: its grid for ways planned with the trailer, the yard driver's recoveries since the last
    /// plan, and the plans asked for.
    back_grid: Option<wts_freight::yard::YardGrid>,
    recovers: u8,
    back_plans: u8,
}
/// The scripted run's way off a pick-up place: the square of obstacles looked at (half its side) and its cell, metres.
const LEAVE_GRID_M: f64 = 50.0;
const LEAVE_CELL_M: f64 = 0.5;
/// The way-out grid holds this far ahead of the truck, metres.
const LEAVE_AHEAD_M: f64 = 35.0;
/// The way to the first lane is open when nothing stands within this of the line to it, metres.
const LEAVE_CLEAR_M: f64 = 2.0;
/// The same with less room, when no point has that much.
const LEAVE_TIGHT_M: f64 = 1.5;
/// Frames a route start after a load waits for the drive's first ground test (ours; stock tests at once on placement, 15.1).
const LOAD_RAY_FRAMES: u16 = 120;

/// Frames the scripted run waits for the drive ground before it leaves without it.
const LEAVE_GROUND_WAIT: u32 = 120;
/// The line is looked at from this far in front of the truck's position.
const LEAVE_NOSE_M: f64 = 3.0;
/// Points on the first lane's axis tried, metres before its start, nearest first.
const LEAVE_STAGES_M: [f64; 6] = [8.0, 12.0, 16.0, 20.0, 25.0, 30.0];
/// The truck turns up the axis this far from the point (about its turning radius).
const LEAVE_TURN_M: f64 = 6.0;
/// Over the route's first this many metres the truck takes the lane's turns wide by the trailer's off-tracking.
const WIDE_M: f64 = 40.0;
/// The point it steers for, this far along the line.
const WIDE_AHEAD_M: f64 = 6.0;
/// At most this far out from the line.
const WIDE_MAX_M: f64 = 2.5;
/// Its speed there, m/s.
const WIDE_SPEED: f32 = 4.0;

/// Cosine of the largest hitch angle a turn round holds full lock to (55 degrees).
const HITCH_COS: f64 = 0.57;
/// How near the truck's centre line anything may stand in a planned turn round: the body is drawn where it is every
/// half metre, so the sweep is in the line's positions (a forward turn does not swing the nose wider than its path).
const TURN_CLEAR_M: f64 = 1.0;
/// How far the planned way from a load point on to the lane keeps the trailer's centre line from any blocked
/// cell (the true distance, `blocked_within`): half its 2.6 m width. A cell is blocked by anything in it, so
/// that leaves up to 0.7 m more to the thing itself. Bitumen's 10:2 ground its side along a bollard 1.1 m
/// off the line, and 34:1 and 35:3 a post in Eddy's bay 1.24 m off it; a block that Bitumen's trailers pass
/// 1.1 to 1.5 m off the line of cells failed every way out with 1.5 m.
const TRAILER_CLEAR_M: f64 = 1.3;
/// The trailer's body behind its axles: the way-out checks turn it about a point this far short of its tail
/// (a 53 ft trailer's tandem stands about 12 m behind the kingpin), not about the tail, which would cut
/// every corner as a 15 m wheelbase does.
// ours: not a stock rule and not a parity claim (reader-questions NG-7): stock trailers always carry axle data, this is the fallback for one without.
const TRAILER_OVERHANG_M: f64 = 3.0;
/// The trailer test of `leave_way` without `strict`, the previous round's: a rod pulled from its tail and
/// every cell in a square of this half width (`YardGrid::clear_line`). It got Bitumen's 10:2 out by its
/// 20 m staging point; the turn-about-the-axles model with a true distance let the 16 m one through, and
/// the trailer met the bollard at -95877, 13126 as it swung on to the lane.
const TRAILER_LOOSE_M: f64 = 1.5;

fn forward_xz(q: [f32; 4]) -> [f64; 2] {
    let f = Quat::from_array(q) * Vec3::NEG_Z;
    [f64::from(f.x), f64::from(f.z)]
}

/// The rig's measurements the way-out checks use: rear axles behind the position, cab ahead of it,
/// wheelbase and full lock (radians).
#[derive(Clone, Copy)]
struct RigShape {
    rear: f64,
    front: f64,
    wb: f64,
    max_steer: f64,
    /// Rear axles to the middle of the trailer's axles (where it turns about), from the trailer's data; 0 when not known.
    turn: f64,
}

/// A rig in the way-out checks: the truck's position, its heading, the trailer's tail.
type Pose = ([f64; 2], [f64; 2], [f64; 2]);

/// True when a blocked cell of `g` comes within `r` m of `p` (the true distance to the cell's square;
/// `YardGrid::clear_line` tests a square of whole cells, up to 2.5 m on a diagonal for 1.5 m).
fn blocked_within(g: &wts_freight::yard::YardGrid, p: [f64; 2], r: f64) -> bool {
    let (gx, gz) = ((p[0] - g.origin_xz[0]) / g.step, (p[1] - g.origin_xz[1]) / g.step);
    let k = (r / g.step).ceil() as isize + 1;
    let (cx, cz) = (gx.floor() as isize, gz.floor() as isize);
    let n = g.n as isize;
    (cz - k..=cz + k).any(|z| {
        (cx - k..=cx + k).any(|x| {
            if x < 0 || z < 0 || x >= n || z >= n || !g.blocked[z as usize * g.n + x as usize] {
                return false;
            }
            let ex = (x as f64 - gx).max(gx - (x + 1) as f64).max(0.0);
            let ez = (z as f64 - gz).max(gz - (z + 1) as f64).max(0.0);
            ex.hypot(ez) * g.step < r
        })
    })
}

/// The scripted run's pursuit from `from`, aiming each half metre at the point `aim` gives for the truck's
/// position (the steering of `pursue`: the circle through the position, along the heading and through
/// the point, at most full lock), until `aim` gives none: the pose there, or `None` when the truck, from its
/// rear axles less 1 m to its cab's front, comes within `clear` m of anything in `g`, the trailer (a rod
/// from the axles to its tail, turning about its axles) within `trailer` m (with `None`, the old test of
/// [`TRAILER_LOOSE_M`]), or the way runs past
/// `limit_m`. Trailer cells within 1.5 m of the rod at `from` do not count (the trailer stands there). A
/// straight line from the nose to the point is not the path driven: just after a turn round the truck swings
/// wide of it towards its old heading (Bitumen's 10:2 ran its cab into two 0.7 m bollards 4 m beside the
/// line), and the turn from a staging point on to the lane swings the trailer's side into what stands
/// inside the curve (a 5.2 m post in Eddy's bay, 34:1 and 35:3).
fn pursuit_path(g: &wts_freight::yard::YardGrid, rig: RigShape, from: Pose, aim: &dyn Fn(Pose) -> Option<[f64; 2]>, (clear, trailer): (f64, Option<f64>), limit_m: f64) -> Option<Pose> {
    const STEP: f64 = 0.5;
    let RigShape { rear, front, wb, max_steer, .. } = rig;
    let (me, f, tail) = from;
    let mut q = [me[0] - f[0] * rear, me[1] - f[1] * rear];
    let len = (q[0] - tail[0]).hypot(q[1] - tail[1]).max(1.0);
    let pivot = if trailer.is_some() { (len - TRAILER_OVERHANG_M).max(len * 0.6) } else { len };
    let start = (q, tail);
    let at_start = |s: [f64; 2]| {
        let (sx, sz) = (start.1[0] - start.0[0], start.1[1] - start.0[1]);
        let k = (((s[0] - start.0[0]) * sx + (s[1] - start.0[1]) * sz) / (len * len)).clamp(0.0, 1.0);
        (s[0] - start.0[0] - sx * k).hypot(s[1] - start.0[1] - sz * k) < 1.5
    };
    let (mut h, mut t) = (f, tail);
    for _ in 0..(limit_m / STEP) as usize {
        let pos = [q[0] + h[0] * rear, q[1] + h[1] * rear];
        let Some(p) = aim((pos, h, t)) else { return Some((pos, h, t)) };
        let (dx, dz) = (p[0] - pos[0], p[1] - pos[1]);
        // Right of the heading (x, z) is (-z, x); the same angle as `pursue`.
        let (x, z) = (dx * -h[1] + dz * h[0], dx * h[0] + dz * h[1]);
        let angle = if z <= 0.5 { max_steer.copysign(x) } else { (wb * 2.0 * x / (x * x + z * z).max(1.0)).atan().clamp(-max_steer, max_steer) };
        let (sin, cos) = (STEP * angle.tan() / wb).sin_cos();
        h = [h[0] * cos - h[1] * sin, h[1] * cos + h[0] * sin];
        // The trailer turns about its axles, `pivot` m back, the rest of it running on behind them.
        let b = [q[0] + (t[0] - q[0]) / len * pivot, q[1] + (t[1] - q[1]) / len * pivot];
        q = [q[0] + h[0] * STEP, q[1] + h[1] * STEP];
        let (bx, bz) = (b[0] - q[0], b[1] - q[1]);
        let bl = bx.hypot(bz).max(1e-6);
        t = [q[0] + bx / bl * len, q[1] + bz / bl * len];
        if !g.clear_line([q[0] - h[0], q[1] - h[1]], [q[0] + h[0] * (rear + front), q[1] + h[1] * (rear + front)], clear) {
            return None;
        }
        let n = len.ceil() as usize;
        if (0..=n).any(|k| {
            let s = [q[0] + (t[0] - q[0]) * k as f64 / n as f64, q[1] + (t[1] - q[1]) * k as f64 / n as f64];
            !at_start(s) && trailer.map_or(!g.clear_line(s, s, TRAILER_LOOSE_M), |r| blocked_within(g, s, r))
        }) {
            return None;
        }
    }
    None
}

/// From a load point, the way to the first lane for a rig at `from`, the lane starting at `a` along (`dx`,
/// `dz`): `Some(None)` when the driver's pursuit of the lane (a point on its axis 5 to 10 m on from where
/// the truck is level with it) is clear until the rig stands in line on the axis (truck and tail within
/// 1 m of it, heading within 14 degrees) or reaches the start, and from there a straight line on to `a`;
/// `Some(Some(p))` for the first point on the axis [`LEAVE_STAGES_M`] short of `a` that the pursuit reaches
/// within [`LEAVE_TURN_M`] with the lane's way clear from there the same way (without `strict`, only a straight
/// line from the point to `a`, which misses what the trailer's side meets as it swings on to the lane: a post
/// in Eddy's bay, 34:1 and 35:3); `None` when neither is. The strict check finds no way at Bitumen's 10:2,
/// whose trailer passes a thin obstacle closer than it allows; the driver and the turn-round plan take a
/// strict way where there is one, else the other.
fn leave_way(g: &wts_freight::yard::YardGrid, rig: RigShape, from: Pose, a: [f64; 2], dx: f64, dz: f64, strict: bool) -> Option<Option<[f64; 2]>> {
    let beside = |p: [f64; 2]| ((p[0] - a[0]) * -dz + (p[1] - a[1]) * dx).abs();
    let lane = |(pos, h, tail): Pose| {
        let t = (pos[0] - a[0]) * dx + (pos[1] - a[1]) * dz;
        let in_line = beside(pos) < 1.0 && beside(tail) < 1.0 && h[0] * dx + h[1] * dz > 0.97;
        (t <= -1.0 && !in_line).then(|| {
            let ahead = t + (-t * 0.5).clamp(5.0, 10.0);
            [a[0] + dx * ahead, a[1] + dz * ahead]
        })
    };
    let room = |p: [f64; 2]| (p[0] - a[0]).hypot(p[1] - a[1]) * 2.0 + 40.0;
    let clear = |c: f64| c.min(TURN_CLEAR_M + 0.5);
    let on = |at: Pose, c: f64| pursuit_path(g, rig, at, &lane, (clear(c), Some(TRAILER_CLEAR_M)), room(at.0)).is_some_and(|(pos, _, _)| g.clear_line(pos, a, c));
    if on(from, LEAVE_CLEAR_M) {
        return Some(None);
    }
    [LEAVE_CLEAR_M, LEAVE_TIGHT_M]
        .iter()
        .find_map(|&c| {
            LEAVE_STAGES_M.iter().map(|m| [a[0] - dx * m, a[1] - dz * m]).find(|&p| {
                let to_stage = |(pos, _, _): Pose| ((p[0] - pos[0]).hypot(p[1] - pos[1]) >= LEAVE_TURN_M).then_some(p);
                pursuit_path(g, rig, from, &to_stage, (clear(c), strict.then_some(TRAILER_CLEAR_M)), (p[0] - from.0[0]).hypot(p[1] - from.0[1]) * 2.0 + 20.0).is_some_and(|at| if strict { on(at, c) } else { g.clear_line(p, a, c) })
            })
        })
        .map(Some)
}

/// True when a rig at `me` heading `f`, its trailer's tail at `tail`, can go `d` m straight on and turn at
/// full lock (its rear axles, `rear` m behind its position, on a circle of radius `r`; to the right when
/// `right`) until it faces `a` (the lane's start; within the driver's 37 degrees), with nothing in `g` near
/// the truck (from its rear axles less 1 m to `front` m ahead of its position, within [`TURN_CLEAR_M`]) or
/// within 1 m of the trailer, taken as a rod from the rear axles to the tail pulled along behind every half
/// metre, and `exit`, if given, holds for the end pose (position, heading, tail); without it, until it heads
/// along the line from `me` to `a` and 8 m on. With `exit`, where it fails at the first pose facing `a` the rig
/// turns on at full lock while it still faces `a`, testing `exit` every 2 m: Elegrid's 9:1 rig, turned round
/// to the right after a swing to the left, first faces the lane's start 35 degrees off the lane, a hole in the
/// lot's ground ahead, and is lined up with the lane's way between the hole and the islands only 3 to 4 m of
/// turn later. The end: the heading there, and whether the turn went on past the first pose. The trailer cuts the corner that
/// way, and the rows of posts beside load points are what it meets. Cells within 1.5 m of where the
/// trailer stands at the start do not count: the trailer waits wherever the load point puts it, over a
/// kerb or not; with `lenient`, nothing behind the truck's start counts for the trailer (it stands there
/// already). Past the hitch angle of [`HITCH_COS`] the wheels go straight, as they do when the truck
/// drives it. With `swing` (radians) the rig first swings out the other way at full lock until it has
/// turned that far, and the straight run starts there: a driver uses the far side of the lot for a turn
/// too wide to make from where the rig stands.
#[allow(clippy::too_many_arguments)]
fn turn_round_clear(g: &wts_freight::yard::YardGrid, me: [f64; 2], f: [f64; 2], tail: [f64; 2], rear: f64, front: f64, swing: f64, d: f64, r: f64, right: bool, a: [f64; 2], lenient: bool, exit: Option<&dyn Fn([f64; 2], [f64; 2], [f64; 2]) -> bool>, turn_on: bool) -> Option<TurnEnd> {
    const STEP: f64 = 0.5;
    let axle = [me[0] - f[0] * rear, me[1] - f[1] * rear];
    let len = (axle[0] - tail[0]).hypot(axle[1] - tail[1]).max(1.0);
    let at_start = |q: [f64; 2]| {
        let (sx, sz) = (tail[0] - axle[0], tail[1] - axle[1]);
        let k = (((q[0] - axle[0]) * sx + (q[1] - axle[1]) * sz) / (len * len)).clamp(0.0, 1.0);
        (q[0] - axle[0] - sx * k).hypot(q[1] - axle[1] - sz * k) < 1.5 || (lenient && (q[0] - me[0]) * f[0] + (q[1] - me[1]) * f[1] < 0.0)
    };
    let (sin, cos) = (if right { STEP / r } else { -STEP / r }).sin_cos();
    let (mut q, mut h, mut t, mut run, mut after, mut swinging) = (axle, f, tail, 0.0, 0.0, swing > 0.0);
    let (wx, wz) = (a[0] - me[0], a[1] - me[1]);
    let want = [wx / wx.hypot(wz).max(1e-6), wz / wx.hypot(wz).max(1e-6)];
    let swing_cos = swing.cos();
    for _ in 0..((d + 3.0 * std::f64::consts::TAU * r + 10.0) / STEP) as usize {
        if swinging {
            if h[0] * f[0] + h[1] * f[1] <= swing_cos {
                // Swung out: the straight run counts from here.
                (swinging, run) = (false, -STEP);
            } else if h[0] * (q[0] - t[0]) + h[1] * (q[1] - t[1]) > HITCH_COS * len {
                h = [h[0] * cos + h[1] * sin, h[1] * cos - h[0] * sin];
            }
        } else if run >= d {
            // With `exit`, done where the driver is: its position facing within 37 degrees of the lane's
            // start `a`, the way on from there clear too. Without, heading along the line from the start to
            // `a` (within 18 degrees) and 8 m on.
            let pos = [q[0] + h[0] * rear, q[1] + h[1] * rear];
            let (wx, wz) = (a[0] - pos[0], a[1] - pos[1]);
            let done = match exit {
                Some(_) => h[0] * wx + h[1] * wz > 0.8 * wx.hypot(wz),
                None => h[0] * want[0] + h[1] * want[1] > 0.95,
            };
            if done {
                match exit {
                    Some(exit) => {
                        // At the first pose facing `a`, then every 2 m of turning on at full lock.
                        if after % 2.0 < STEP * 0.5 && exit(pos, h, t) {
                            return Some((h, after > 0.0));
                        }
                        if !turn_on {
                            return None;
                        }
                        after += STEP;
                        if h[0] * (q[0] - t[0]) + h[1] * (q[1] - t[1]) > HITCH_COS * len {
                            h = [h[0] * cos - h[1] * sin, h[1] * cos + h[0] * sin];
                        }
                    }
                    None => {
                        after += STEP;
                        if after > 8.0 {
                            return Some((h, false));
                        }
                    }
                }
            } else if exit.is_some() && after > 0.0 {
                // Turned on past facing `a` with no way on found.
                return None;
            } else if h[0] * (q[0] - t[0]) + h[1] * (q[1] - t[1]) > HITCH_COS * len {
                // Towards the right of a direction (x, z) is (-z, x).
                h = [h[0] * cos - h[1] * sin, h[1] * cos + h[0] * sin];
            }
        }
        q = [q[0] + h[0] * STEP, q[1] + h[1] * STEP];
        run += STEP;
        let (bx, bz) = (t[0] - q[0], t[1] - q[1]);
        let bl = bx.hypot(bz).max(1e-6);
        t = [q[0] + bx / bl * len, q[1] + bz / bl * len];
        let (back, nose) = ([q[0] - h[0], q[1] - h[1]], [q[0] + h[0] * (rear + front), q[1] + h[1] * (rear + front)]);
        if !g.clear_line(back, nose, TURN_CLEAR_M) {
            return None;
        }
        let n = len.ceil() as usize;
        if (0..=n).any(|k| {
            let s = [q[0] + (t[0] - q[0]) * k as f64 / n as f64, q[1] + (t[1] - q[1]) * k as f64 / n as f64];
            !at_start(s) && !g.clear_line(s, s, 1.0)
        }) {
            return None;
        }
    }
    None
}

/// What the way out planned with the trailer has the driver do this frame.
enum RigStep {
    /// Stand while it is planned.
    Stand,
    Drive(Controls),
    /// At its end, on the lane's axis: the driver goes on as from any pose there.
    Done,
    /// None wanted or found: the driver's own ways.
    Off,
}

/// What a way planned with the trailer is asked for, given the rig's length from rear axles to tail: to where a
/// goal holds (a rig pose: position, heading, tail), heading for a point first, forwards only; or backing into a
/// place, given the rig parked in it ([`rig_way::plan_in`]).
enum Ask {
    Reach(Box<dyn Fn(&rig_way::Room, rig_way::Pose) -> bool + Send>, [f64; 2]),
    Park(rig_way::Pose),
}

/// Off a pick-up: in line on the axis of the lane starting at `a` along `d`, 2 to 40 m before its start, the
/// way on to `a` clear; the search heads for the axis 10 m before the start.
fn lane_goal(a: [f64; 2], (dx, dz): (f64, f64)) -> Ask {
    let beside = move |q: [f64; 2]| ((q[0] - a[0]) * -dz + (q[1] - a[1]) * dx).abs();
    let goal = move |room: &rig_way::Room, (p, h, t): rig_way::Pose| {
        let along = (p[0] - a[0]) * dx + (p[1] - a[1]) * dz;
        (-40.0..=-2.0).contains(&along) && beside(p) < 1.0 && beside(t) < 1.5 && h[0] * dx + h[1] * dz > 0.95 && room.line(p, a, TURN_CLEAR_M)
    };
    Ask::Reach(Box::new(goal), [a[0] - dx * 10.0, a[1] - dz * 10.0])
}

/// At a delivery place `n` facing out along `ax`: in line on its axis heading out, the tail 8 to 60 m out, and the
/// straight reverse from the tail to 2 m out clear for the trailer (the yard driver backs it from there); the
/// search heads for the axis 30 m out. The first way asked for at a place; the back-in (below) is the later one.
fn place_goal(n: [f64; 2], ax: [f64; 2]) -> Ask {
    let beside = move |q: [f64; 2]| ((q[0] - n[0]) * -ax[1] + (q[1] - n[1]) * ax[0]).abs();
    let goal = move |room: &rig_way::Room, (p, h, t): rig_way::Pose| {
        let out = (t[0] - n[0]) * ax[0] + (t[1] - n[1]) * ax[1];
        (8.0..=60.0).contains(&out) && beside(p) < 0.7 && beside(t) < 0.7 && h[0] * ax[0] + h[1] * ax[1] > 0.97 && room.line(t, [n[0] + ax[0] * 2.0, n[1] + ax[1] * 2.0], TRAILER_CLEAR_M)
    };
    Ask::Reach(Box::new(goal), [n[0] + ax[0] * 30.0, n[1] + ax[1] * 30.0])
}

/// The rig parked in a delivery place `n` facing out along `ax`: in line on its axis heading out, the tail 0.5 m
/// short of the node (the delivery takes 1.5 m past it to 3 m short, `TOLERANCE`). `rear`: the rear axles behind
/// the truck's position; `len`: rear axles to tail.
fn parked(n: [f64; 2], ax: [f64; 2], rear: f64, len: f64) -> rig_way::Pose {
    let t = [n[0] + ax[0] * 0.5, n[1] + ax[1] * 0.5];
    ([t[0] + ax[0] * (len + rear), t[1] + ax[1] * (len + rear)], ax, t)
}

/// A way planned with the trailer: asks for it on a thread when wanted (`ask`: forwards to where a goal holds, or
/// into a place, [`rig_way::plan_in`]), then follows it stretch by stretch. Between stretches the rig stops and
/// changes range at a standstill (two presses, as the yard driver does). Forwards: pure pursuit by the rear axles
/// of the point 4 m on along the planned axles' path, at walking pace. Backing: the yard driver's backing law
/// (`wts_freight::backing`) measured against the planned rig where the tail is, plus the plan's own angle between
/// truck and trailer and its own steering there, at 1 m/s (0.7 in the last 6 m).
#[allow(clippy::too_many_arguments)]
fn rig_way_step(way: &mut RigWay, lockstep: bool, g: &wts_freight::yard::YardGrid, rig: RigShape, at: Pose, s: &TruckState, dt: f64, ask: &dyn Fn(f64) -> Ask, pursue: &dyn Fn([f64; 2], f32) -> Controls) -> RigStep {
    const LOOK_M: f64 = 4.0;
    let (me, f, tail) = at;
    let axle = [me[0] - f[0] * rig.rear, me[1] - f[1] * rig.rear];
    let len = (axle[0] - tail[0]).hypot(axle[1] - tail[1]).max(1.0);
    // The trailer turns about the middle of its axles (its data); without them, a fallback short of its tail (open: reader question NG-7).
    let pivot = if rig.turn > 0.0 { rig.turn.min(len) } else { (len - TRAILER_OVERHANG_M).max(len * 0.6) };
    match std::mem::replace(way, RigWay::None) {
        RigWay::None => RigStep::Off,
        RigWay::Want => {
            let r = rig_way::Rig { rear: rig.rear, front: rig.front, wb: rig.wb, max_steer: rig.max_steer, pivot, truck_clear: TURN_CLEAR_M, trailer_clear: TRAILER_CLEAR_M, hitch_cos: HITCH_COS };
            let g = g.clone();
            let ask = ask(len);
            let started = Instant::now();
            *way = RigWay::Planning(std::thread::spawn(move || {
                let way = match ask {
                    Ask::Reach(goal, toward) => rig_way::plan(&g, r, at, toward, None, false, &*goal),
                    Ask::Park(parked) => rig_way::plan_in(&g, r, at, parked),
                };
                println!("job: the way with the trailer searched in {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
                way
            }));
            RigStep::Stand
        }
        RigWay::Planning(h) if !lockstep && !h.is_finished() => {
            *way = RigWay::Planning(h);
            RigStep::Stand
        }
        RigWay::Planning(h) => match h.join() {
            Ok(Ok(pts)) => {
                let back = pts.iter().skip(1).filter(|w| w.reverse).count();
                let turns = pts.windows(2).skip(1).filter(|w| w[0].reverse != w[1].reverse).count();
                let end = pts[pts.len() - 1].q;
                println!("job: a way with the trailer, {:.0} m forwards and {:.0} m backing in {} stretches, ends at {:.1}, {:.1}", (pts.len() - 1 - back) as f64 * 2.0, back as f64 * 2.0, turns + 1, end[0], end[1]);
                *way = RigWay::Follow { pts, at: 0, presses: 0, wait: 0.0 };
                RigStep::Stand
            }
            Ok(Err(e)) => {
                println!("job: no way with the trailer: {e}");
                RigStep::Off
            }
            Err(_) => RigStep::Off,
        },
        RigWay::Follow { pts, at, mut presses, mut wait } => {
            let last = pts.len() - 1;
            if at >= last {
                println!("job: at the end of the way with the trailer, {:.1}, {:.1}", me[0], me[1]);
                return RigStep::Done;
            }
            // This stretch: from `at` while the direction stays that of the step after it.
            let back = pts[at + 1].reverse;
            let end = (at + 1..=last).take_while(|&k| pts[k].reverse == back).last().unwrap_or(at + 1);
            let v = f64::from(s.speed.abs());
            let stand = Controls { brake: 1.0, ..Controls::default() };
            // Into the stretch's range at a standstill: two presses, then power puts the gear in.
            // Neutral counts as wrong only at a standstill: a moving gearbox passes 0 between gears.
            if (back && s.gear > 0) || (!back && s.gear < 0) || (s.gear == 0 && v < 0.3) {
                let mut c = stand;
                if v < 0.3 {
                    wait -= dt;
                    if presses < 2 && wait <= 0.0 {
                        (c.gear_up, c.gear_down, presses, wait) = (!back, back, presses + 1, 0.6);
                    } else if presses >= 2 && wait < -2.5 {
                        presses = 0;
                    } else if presses >= 2 {
                        (c.brake, c.throttle) = (0.0, 0.3);
                    }
                }
                *way = RigWay::Follow { pts, at, presses, wait };
                return RigStep::Drive(c);
            }
            let dist = |p: [f64; 2]| (p[0] - axle[0]).hypot(p[1] - axle[1]);
            let near = (at..=(at + 6).min(end)).min_by(|&i, &j| dist(pts[i].q).total_cmp(&dist(pts[j].q))).unwrap_or(at);
            if dist(pts[near].q) > 3.0 {
                println!("job: off the way with the trailer by {:.1} m at {:.1}, {:.1}", dist(pts[near].q), me[0], me[1]);
                return RigStep::Off;
            }
            if near == end || dist(pts[end].q) < 0.5 {
                // The stretch's end: stop there, then on to the next.
                let next = if v < 0.2 { end } else { near };
                *way = RigWay::Follow { pts, at: next, presses: 0, wait: 0.0 };
                return RigStep::Drive(stand);
            }
            let c = if !back {
                let target = pts[near..=end].iter().map(|w| w.q).find(|&p| dist(p) >= LOOK_M).unwrap_or_else(|| {
                    let (p, q) = (pts[end - 1].q, pts[end].q);
                    let l = (q[0] - p[0]).hypot(q[1] - p[1]).max(1e-6);
                    [q[0] + (q[0] - p[0]) / l * LOOK_M, q[1] + (q[1] - p[1]) / l * LOOK_M]
                });
                let (tx, tz) = (target[0] - axle[0], target[1] - axle[1]);
                // Right of the heading (x, z) is (-z, x).
                let (x, z) = (tx * -f[1] + tz * f[0], tx * f[0] + tz * f[1]);
                let angle = if z <= 0.5 { rig.max_steer.copysign(x) } else { (rig.wb * 2.0 * x / (x * x + z * z).max(1.0)).atan() };
                let mut c = pursue(target, 2.0);
                c.steer = (angle / rig.max_steer).clamp(-1.0, 1.0) as f32;
                c
            } else {
                // The yard driver's backing law (wts_freight::backing, Reverse) with the planned rig in place of the
                // place's axis: the tail's offset from the planned tail asks a trailer heading, the trailer heading
                // an angle between truck and trailer, that angle the steering. Angles are against the planned
                // trailer where the tail is (its nose, positive to the right), and the plan's own angle between
                // truck and trailer and its own steering there are added to what the law asks.
                let tdist = |i: usize| (pts[i].t[0] - tail[0]).hypot(pts[i].t[1] - tail[1]);
                let tn = (near..=(near + 4).min(end)).min_by(|&i, &j| tdist(i).total_cmp(&tdist(j))).unwrap_or(near);
                let (i, j) = if tn < end { (tn, tn + 1) } else { (tn - 1, tn) };
                let (a, b) = (pts[i].t, pts[j].t);
                let (sx, sz) = (b[0] - a[0], b[1] - a[1]);
                let u = (((tail[0] - a[0]) * sx + (tail[1] - a[1]) * sz) / (sx * sx + sz * sz).max(1e-9)).clamp(0.0, 1.0);
                let mix = |p: [f64; 2], r: [f64; 2]| [p[0] + (r[0] - p[0]) * u, p[1] + (r[1] - p[1]) * u];
                let (pq, ph, pt) = (mix(pts[i].q, pts[j].q), mix(pts[i].h, pts[j].h), mix(pts[i].t, pts[j].t));
                let dl = (pq[0] - pt[0]).hypot(pq[1] - pt[1]).max(1e-6);
                let axis = [(pq[0] - pt[0]) / dl, (pq[1] - pt[1]) / dl];
                let right = [-axis[1], axis[0]];
                let ang = |d: [f64; 2]| (d[0] * right[0] + d[1] * right[1]).atan2(d[0] * axis[0] + d[1] * axis[1]);
                let wrap = |x: f64| (x + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                // The tail's offset to the right of the planned tail, and how far it still has to go on this stretch.
                let v_tail = (tail[0] - pt[0]) * right[0] + (tail[1] - pt[1]) * right[1];
                let to_go = ((end - i) as f64 - u) * rig_way::SUB * 4.0;
                let nose = ang([axle[0] - tail[0], axle[1] - tail[1]]);
                let phi = wrap(ang(f) - nose);
                let phi_plan = ang(ph);
                // The plan's steering over this step: backing 2 m turns the truck by -2 tan(delta) / wheelbase.
                let turn = {
                    let (h0, h1) = (pts[i].h, pts[j].h);
                    (h0[0] * h1[1] - h0[1] * h1[0]).atan2(h0[0] * h1[0] + h0[1] * h1[1])
                };
                let step_m = rig_way::SUB * 4.0;
                let steer_plan = (-rig.wb * turn / step_m).atan();
                const PSI_MAX: f64 = 0.62;
                const PHI_MAX: f64 = 0.7;
                let hitch_max = HITCH_COS.acos();
                let look = (to_go * 0.6 + 4.0).clamp(6.0, 22.0);
                let psi_want = v_tail.atan2(look).clamp(-PSI_MAX, PSI_MAX);
                let phi_want = (phi_plan + (-2.0 * (psi_want - nose)).clamp(-PHI_MAX, PHI_MAX)).clamp(-hitch_max, hitch_max);
                let delta = (steer_plan + 1.6 * (phi - phi_want)).clamp(-rig.max_steer, rig.max_steer);
                if s.tick.is_multiple_of(30) && std::env::var_os("OTS_RIG_TRACE").is_some() {
                    println!(
                        "rig trace: {near}/{end} axles {:.2} m off, tail {:+.2} m right of its line, {:.0} m to go; nose {:+.1}, hitch {:+.1} wanted {:+.1} planned {:+.1}; plan steers {:+.1}; wheel {:+.1} asked {:+.1} degrees; {:.2} m/s",
                        dist(pts[near].q),
                        v_tail,
                        to_go,
                        nose.to_degrees(),
                        phi.to_degrees(),
                        phi_want.to_degrees(),
                        phi_plan.to_degrees(),
                        steer_plan.to_degrees(),
                        f64::from(s.steer_angle).to_degrees(),
                        delta.to_degrees(),
                        v
                    );
                }
                let mut c = Controls { steer: (delta / rig.max_steer) as f32, ..Controls::default() };
                let want = if to_go < 6.0 { 0.7 } else { 1.0 };
                if v > want + 0.5 {
                    c.brake = ((v - want) * 0.5).clamp(0.15, 0.8) as f32;
                } else {
                    c.throttle = ((want - v) * 0.35).clamp(0.0, 0.4) as f32;
                }
                c
            };
            *way = RigWay::Follow { pts, at: near, presses: 0, wait: 0.0 };
            RigStep::Drive(c)
        }
    }
}

/// Where a turn round ends ([`turn_round_clear`]): the heading there, and whether it turned on past the first
/// pose facing the lane's start (the driver then turns to that heading, not to the first pose).
type TurnEnd = ([f64; 2], bool);

impl Job {
    /// Reads the definitions, makes the city's offers, takes number `n` and starts the route search.
    pub fn setup(a: Args, c: &Common, vfs: &Vfs, jobs: &Jobs, graph: &Arc<Graph>, truck: &TruckSpec, script: bool) -> Result<Job> {
        let mut l = load(c, vfs, jobs, Some(graph.clone()), &a.city, a.seed)?;
        let mut a = a;
        if a.first {
            // first-job.md 2.2-2.3: the stock market at minute 600, the HQ offer with the nearest
            // destination, taken as a quick job (company truck and trailer, pay kind 0).
            let nav_path = wts_nav::cache::path_for(&c.game)?;
            let list = super::stock_jobs::stock_offers(vfs, jobs, graph, &l.defs, &l.sites, &nav_path, &a.city, a.seed)?;
            let Some(n) = list.iter().position(|o| o.2) else {
                // D R23: the two log lines, then the console command `quit`; `play` exits on [`FirstJobQuit`].
                println!("No valid offers found for player's HQ city '{}'", a.city);
                println!("Error generating first job!");
                return Err(FirstJobQuit.into());
            };
            println!("First job selected from: {}", list[n].1);
            l.offers = list.into_iter().map(|o| o.0).collect();
            a.n = n + 1;
        }
        Self::from_loaded(&l, a, &c.map, vfs, jobs, graph, truck, script)
    }

    /// [`Job::setup`] from offers that are loaded already (job_menu.rs: the list on screen).
    #[allow(clippy::too_many_arguments)]
    pub fn from_loaded(l: &Loaded, a: Args, map: &str, vfs: &Vfs, jobs: &Jobs, graph: &Arc<Graph>, truck: &TruckSpec, script: bool) -> Result<Job> {
        let (scale, metric) = map_units(map);
        let mut o = a.n.checked_sub(1).and_then(|i| l.offers.get(i)).with_context(|| format!("--job {}: {} has offers 1 to {} (ots jobs --city {})", a.n, a.city, l.offers.len(), a.city))?.clone();
        let econ = super::econ_hook::quote(vfs, l.defs.cargoes.get(&o.cargo), &o); // econ hook (econ_hook.rs): the stock pay and delivery window
        let cargo_fragility = l.defs.cargoes.get(&o.cargo).map_or(wts_freight::defs::DEFAULT_CARGO_FRAGILITY, |cargo| cargo.fragility);
        if let Some(t) = &econ { o.pay = t.pay as f64; }
        let summary = offer_line(l, &o, metric);
        // The trailer the cargo is on, from the definition's own files; the dry van stands in when they do not load.
        let wanted = l.defs.assets[o.trailer].as_ref().filter(|_| o.drawn).map(|a| TrailerFiles { chassis: a.chassis.clone(), definition: a.definition.clone(), body: a.body.clone() });
        let own = wanted.as_ref().and_then(|f| match TrailerSpec::load(vfs, &TrailerChoice { chassis: &f.chassis, definition: &f.definition, body: &f.body, tire: None }) {
            Ok(t) => Some(t),
            Err(e) => {
                println!("job: the files of {} did not load ({e:#})", l.defs.trailers[o.trailer].name);
                None
            }
        });
        let (trailer, files) = match own {
            Some(t) => {
                println!("job: trailer {}: frame {}, body {}", l.defs.trailers[o.trailer].name, wanted.as_ref().map_or("", |f| &f.chassis), wanted.as_ref().map_or("", |f| &f.body));
                (t, wanted)
            }
            None => {
                println!("job: {} is not built yet: the stock dry van stands in for it and carries the cargo's mass", l.defs.trailers[o.trailer].name);
                let (_, a) = wts_freight::assets::stock(vfs).context("this install has no stock dry van")?;
                (TrailerSpec::load(vfs, &TrailerChoice { chassis: &a.chassis, definition: &a.definition, body: &a.body, tire: None }).context("the stock dry van trailer")?, None)
            }
        };
        let (source, dest) = (&l.sites[o.source], &l.sites[o.dest]);
        let pickup = o.pickup.map(|i| source.spots[i]).with_context(|| format!("{} in {} has no pick-up place on the map", source.company, source.city))?;
        let center_z = (trailer.body_min[2] + trailer.body_max[2]) * 0.5;
        let tail_z = trailer.body_max[2];
        // The trailer's origin, as `origin_ahead` metres along its facing `f` from the node. A load point
        // (`trailer-parking.md`, "Load points", correction C1 and C4 of 2026-12-07, matched by a live read
        // at Elegrid's place 1): the node marks the rear end of the chain, which faces the node's forward
        // ([`Spot::axis`]) and lies ahead of it. For one trailer the origin is node + R·(0, 0, -zmax): the
        // trailer's +z is its rear, so the origin stands `tail_z` (its model box's largest z) ahead of the
        // node and the body runs from the node forward. A yard without a load point (the fall-back, an easy
        // unloading place): the middle of the body on the node, facing `heading`.
        let (f, origin_ahead) = if pickup.is_load() { (pickup.axis(), tail_z) } else { (pickup.heading, center_z) };
        // The truck in line with the trailer, fifth wheel on the kingpin (L4, a start at the load point).
        let ahead = f64::from(origin_ahead - trailer.kingpin[2] + truck.fifth_wheel[2]);
        let start = ([pickup.position[0] + f[0] * ahead, pickup.position[1], pickup.position[2] + f[1] * ahead], f);
        let stand_at = [pickup.position[0] + f[0] * f64::from(origin_ahead), pickup.position[1], pickup.position[2] + f[1] * f64::from(origin_ahead)];
        if pickup.is_load() {
            // D 2.9: the load node box (2.7 x 4.0 m x L, L = length code + 14 m) must hold the trailer's origin on the node's axis, facing the node's forward.
            let yaw = f[0].atan2(f[1]);
            let inside = crate::first_gate::in_node_box([pickup.position[0], pickup.position[2]], f, [stand_at[0], stand_at[2]], yaw, yaw, pickup.flags);
            println!("job: the trailer {} the load node box ({:.1} m long, flags {:#x})", if inside { "stands inside" } else { "is OUTSIDE" }, crate::first_gate::node_box_len(pickup.flags), pickup.flags);
        }
        let rear_z: Vec<f32> = truck.axles.iter().filter(|a| !a.steered).map(|a| a.z).collect();
        println!(
            "job: the coupling: fifth wheel {:.2} m and drive axles {:?} m behind the truck's position; the trailer's axles {:?} m and its tail {:.2} m behind its kingpin",
            truck.fifth_wheel[2],
            rear_z,
            trailer.axles.iter().map(|a| a.z - trailer.kingpin[2]).collect::<Vec<_>>(),
            trailer.body_max[2] - trailer.kingpin[2]
        );
        println!(
            "job: the trailer waits at {} place {:?}: its origin {:.1} m along its facing from the node, its body {:.1} to {:.1} m (kingpin {:.1} m)",
            if pickup.is_load() { "load" } else { "the fall-back unloading" },
            o.pickup,
            origin_ahead,
            origin_ahead - trailer.body_max[2],
            origin_ahead - trailer.body_min[2],
            origin_ahead - trailer.kingpin[2]
        );
        let cargo_kg = o.cargo_kg.min(trailer.max_cargo_kg());
        if let Ok(mut c) = super::trailer_model::CARGO.lock() {
            *c = Some((o.cargo.clone(), o.units));
        }
        if let Ok(mut c) = super::trailer_model::COMPANY.lock() {
            *c = Some(source.company.clone());
        }
        if let Ok(mut c) = super::trailer_model::DEST_COMPANY.lock() {
            *c = Some(dest.company.clone());
        }
        println!("job {}: {summary}", a.n);
        if cargo_kg < o.cargo_kg {
            println!("job: the load is cut to {cargo_kg:.0} kg, what the drawn trailer's own data allows");
        }
        let unload: Vec<Spot> = dest.spots.iter().copied().filter(offers::is_unload).collect();
        let aim = o.unload.map(|i| dest.spots[i]);
        println!(
            "job: pick-up place at {:.1}, {:.1}, {:.1} facing {:.2}, {:.2}; {} unloading places at {}, the route leads to the one at {}",
            pickup.position[0],
            pickup.position[1],
            pickup.position[2],
            pickup.heading[0],
            pickup.heading[1],
            unload.len(),
            dest.company,
            aim.map_or("none".into(), |s| format!("{:.1}, {:.1}, {:.1} facing {:.2}, {:.2}", s.position[0], s.position[1], s.position[2], s.heading[0], s.heading[1]))
        );
        // The advisor's job card (ui/route.rs, specs/hud-driving.md 2.3): up from the job's start until Continue.
        shown::set_job(Some(shown::JobCard { cargo: o.cargo.clone(), name: super::job_menu::cargo_title(vfs, &o.cargo), mass_kg: cargo_kg, pay: o.pay, city: dest.city.clone(), company: company_name(&l.defs, dest).to_string() }));
        let mut job = Job {
            graph: graph.clone(),
            city: a.city,
            seed: a.seed,
            offer: a.n,
            cargo_kg,
            cargo_fragility,
            start,
            stand: (stand_at, trailer.kingpin[1]),
            at_load_point: pickup.is_load(),
            trailer_box: (trailer.body_min, trailer.body_max),
            lockstep: false,
            summary,
            dest_name: company_name(&l.defs, dest).to_string(),
            dest_city: dest.city.clone(),
            dest_company: dest.company.clone(),
            stock: (
                wts_save::first::FirstJob {
                    cargo: o.cargo.clone(),
                    source: (source.company.clone(), source.city.clone()),
                    target: (dest.company.clone(), dest.city.clone()),
                    cargo_kg: o.cargo_kg,
                    planned_km: o.map_km as u32,
                    target_at: aim.map_or(dest.position, |s| s.position),
                },
                l.defs.trailers[o.trailer].name.clone(),
            ),
            first_save_offer: a.first.then(|| {
                let offer = crate::save::stock_take::OfferIn {
                    cargo: format!("cargo.{}", o.cargo), target: format!("{}.{}", dest.company, dest.city), units: o.units,
                    km: o.map_km as u32, ferry: o.ferry_time, urgency: o.urgency, variant: String::new(),
                    trailer_definition: l.defs.trailers[o.trailer].name.clone(), company_truck: String::new(), expiration: 0,
                };
                let spot = |d| dest.unload_of(d).next().map(|s| (s.position, s.heading));
                (offer, o.ferry_price, [spot(1), spot(2), spot(3)])
            }),
            pay: o.pay,
            econ,
            planned_m: o.road_m,
            dest_at: aim.map_or(dest.position, |s| s.position),
            unload,
            aim,
            to: o.to,
            tail_z,
            files,
            backing: None,
            leave_grid: None,
            // Behind the load-point switch: with it off the way out is planned on the obstacles alone, as before.
            leave_ground: if pickup.is_load() { LeaveGround::Want(0) } else { LeaveGround::Done },
            yard_grid: None,
            yard_ground: LeaveGround::Done,
            leave_stage: None,
            leave_turn: None,
            leave_back: None,
            rear_axle_m: { let rear: Vec<f32> = truck.axles.iter().filter(|a| !a.steered).map(|a| a.z).collect(); f64::from(rear.iter().sum::<f32>() / rear.len().max(1) as f32) },
            trailer_turn_m: {
                let mean = |z: Vec<f32>| f64::from(z.iter().sum::<f32>() / z.len().max(1) as f32);
                let rear = mean(truck.axles.iter().filter(|a| !a.steered).map(|a| a.z).collect());
                let axles = mean(trailer.axles.iter().map(|a| a.z).collect());
                if trailer.axles.is_empty() { 0.0 } else { f64::from(truck.fifth_wheel[2]) - rear + axles - f64::from(trailer.kingpin[2]) }
            },
            front_m: f64::from(-truck.body_min[2]).max(1.0),
            dt: 0.016,
            tail: [0.0; 2],
            tail_wait: 0,
            load_wait: None,
            nose: [0.0, -1.0],
            yard_m: 0.0,
            gps: GpsStrip::new(vfs, jobs, source, dest, GpsTarget::Site(1, true)),
            scale,
            metric,
            avg_kph: l.defs.economy.avg_speed_kph.max(1.0),
            script,
            autopark_req: None,
            autoparked: false,
            autopark_on: false,
            skip_drive_s: 0.0,
            straight_tail_d: 0.0,
            scratch: Arc::new(Mutex::new(RouteScratch::default())),
            pending: None,
            line: None,
            new_path: None,
            routes: 0,
            no_route: false,
            tracker: Tracker::default(),
            off_route_s: 0.0,
            stage: Stage::Driving,
            fit: None,
            hitch: false,
            driven_m: 0.0,
            last_at: None,
            parked_s: None,
            delivered_s: None,
            leg: Leg::Leave,
            stuck_s: 0.0,
            shots: 0,
            map_asked_s: None,
            rig_way: RigWay::None,
            rig_plans: 0,
            pushing_s: 0.0,
            backoffs: 0,
            replan_after_back: false,
            back_grid: None,
            recovers: 0,
            back_plans: 0,
        };
        job.search(jobs, Some(o.from), start.0, None);
        if let Some(g) = job.gps.as_mut() {
            g.search(GpsStart::Yard(0)); // 3.3, 7.1: the job starts in the source yard
        }
        Ok(job)
    }

    /// Starts a route search on a worker: from a lane position, or from the lane nearest to `position`.
    /// With no lane position the start is the item under the truck (`under`, LR21; none: LR22), never a lane picked by nearness.
    fn search(&mut self, jobs: &Jobs, from: Option<Hit>, position: [f64; 3], under: Option<Under>) {
        let (graph, scratch, to) = (self.graph.clone(), self.scratch.clone(), self.to);
        if from.is_none() {
            match under {
                Some(u) => println!("job: the route starts on the lane of the item under the truck ({} {:016x})", if u.prefab { "prefab" } else { "road" }, u.uid),
                None => println!("job: no item under the truck; the route starts at the nearest map node (LR22)"),
            }
        }
        self.pending = Some(jobs.spawn(move || {
            let mut scratch = scratch.lock().unwrap_or_else(|e| e.into_inner());
            match from {
                Some(from) => wts_freight::route::search(&graph, from, to, &mut scratch),
                None => wts_freight::route::search_from_under(&graph, position, under, to, &mut scratch),
            }
        }));
    }

    /// The files of the trailer the job's cargo is on, when the engine can draw it (else the dry van is used).
    pub fn trailer_choice(&self) -> Option<TrailerChoice<'_>> {
        self.files.as_ref().map(|f| TrailerChoice { chassis: &f.chassis, definition: &f.definition, body: &f.body, tire: None })
    }

    /// Job menu (job_menu.rs): the stage, the metres driven and the pay.
    pub fn progress(&self) -> (Stage, f64, f64) {
        (self.stage, self.driven_m, self.pay)
    }

    /// Fragility of the live job cargo. `None` means the delivery is already complete.
    pub fn damage_fragility(&self) -> Option<f32> {
        (self.stage != Stage::Delivered).then_some(self.cargo_fragility)
    }

    /// True once: the scripted run or the delivery asks for the trailer to be uncoupled.
    pub fn take_hitch(&mut self) -> bool {
        std::mem::take(&mut self.hitch)
    }

    pub(super) fn first_take_for_save(&mut self, vfs: &Arc<Vfs>, brand: String, minute: u32) -> Option<Arc<crate::save_quick::Taken>> {
        let (offer, ferry_price, spots) = self.first_save_offer.take()?;
        let (company, city) = &self.stock.0.source;
        Some(crate::save_quick::record_first(vfs, &format!("{company}.{city}"), minute, brand, offer, ferry_price, spots))
    }

    /// Snapshots active job & destination metadata for saving (`save` hook).
    pub fn save_info(&self) -> (crate::save::JobSave, crate::save::DestinationSave) {
        let stage = match self.stage {
            Stage::Driving => "driving",
            Stage::Arrived => "arrived",
            Stage::Parked => "parked",
            Stage::Delivered => "delivered",
        };
        (
            crate::save::JobSave {
                city: self.city.clone(),
                seed: self.seed,
                offer: self.offer,
                stage: stage.into(),
                driven_m: self.driven_m,
                stock: Some(self.stock.clone()),
                gps: self.gps.as_ref().and_then(|g| g.saved_route()),
            },
            crate::save::DestinationSave {
                name: self.dest_name.clone(),
                city: Some(self.dest_city.clone()),
                company: Some(self.dest_company.clone()),
                position: self.dest_at,
            },
        )
    }

    /// Restores job progress & re-routes from a loaded save's truck position (`save` hook).
    pub fn restore_from_save(&mut self, _jobs: &Jobs, truck_pos: [f64; 3], saved: &crate::save::JobSave) {
        self.stage = match saved.stage.as_str() {
            "arrived" => Stage::Arrived,
            "parked" => Stage::Parked,
            "delivered" => Stage::Delivered,
            _ => Stage::Driving,
        };
        self.driven_m = saved.driven_m;
        if let (Some(g), Some(s)) = (self.gps.as_mut(), saved.gps.as_ref()) {
            g.restore_lists(s, truck_pos); // LR1-LR4, LR11: the first GPS search starts at the restored behind[0]
        }
        self.last_at = Some(truck_pos);
        if self.stage == Stage::Driving {
            if self.script {
                self.leg = Leg::Road;
            }
            // The drive has not run yet: the route starts at its first ground test (`frame`), the stock order (LR21).
            self.load_wait = Some(0);
        } else {
            self.pending = None;
            self.line = None;
            shown::hide_line();
            if self.stage == Stage::Arrived {
                crate::hud::notice_fmt(format_args!("{}: park the trailer in the unloading place", self.dest_name));
            } else if self.stage == Stage::Parked {
                crate::hud::notice("Parked: uncouple the trailer (T)");
            }
        }
    }

    /// The height the rig starts at, given the ground's `ground` there: at a load point the node's own
    /// (`trailer-parking.md` L3: a spawn at a node does no terrain snap, the node's height is what puts the
    /// wheels on the ground), elsewhere the ground's.
    pub fn start_height(&self, ground: Option<f64>) -> Option<f64> {
        if self.at_load_point { Some(self.start.0[1]) } else { ground }
    }

    /// The sim harness turns this on: a route search or the drive ground's steps are waited for on the
    /// next frame instead of polled, so the truck starts and turns on the same frame at any machine load
    /// (35:3 stopped on the road in runs where the steps came back three frames later).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_lockstep(&mut self, on: bool) {
        self.lockstep = on;
    }

    /// Hands the job the drive ground around the truck at `at`. Play and the job test call this
    /// every frame; it is taken once, when the scripted run is about to leave its pick-up place,
    /// and its steps are cast on a thread of their own.
    pub fn give_ground(&mut self, view: Option<&wts_drive::CollisionView>, at: [f64; 3]) {
        // The same for the delivery yard, once the route's end has sampled its grid.
        if let (LeaveGround::Want(_), Leg::End, Some(Some(g)), Some(v)) = (&self.yard_ground, self.leg, &self.yard_grid, view) {
            let (v, origin, step, n) = (v.clone(), g.origin_xz, g.step, g.n);
            self.yard_ground = LeaveGround::Casting(std::thread::spawn(move || crate::fly::play::collide_view::ground_steps(&v, origin, step, n, at[1])));
            return;
        }
        let (LeaveGround::Want(_), Leg::Leave, Some(Some(g)), Some(v)) = (&self.leave_ground, self.leg, &self.leave_grid, view) else { return };
        let (v, origin, step, n) = (v.clone(), g.origin_xz, g.step, g.n);
        self.leave_ground = LeaveGround::Casting(std::thread::spawn(move || crate::fly::play::collide_view::ground_steps(&v, origin, step, n, at[1])));
    }

    /// The scripted run's controls for this frame.
    /// The pose (truck origin, heading) the scripted run asks the sim to put the rig at (autopark, trailer-parking.md 0.4).
    pub fn enable_autopark(&mut self) {
        self.autopark_on = true;
    }

    pub fn take_autopark(&mut self) -> Option<([f64; 3], [f64; 2])> {
        self.autopark_req.take()
    }

    pub fn drive(&mut self, graph: &Graph, s: &TruckState, ap: &mut Autopilot) -> Option<Controls> {
        // A job taken from the desktop leaves the engine off (desktop-jobs-complete.md R26): the scripted run turns the
        // key as a player does, and stands (no throttle, not pushing) until the engine runs. (`drive` is only called by a script.)
        if !crate::brakes::engine_running() {
            if !crate::brakes::cranking() {
                crate::brakes::engine_key();
            }
            self.pushing_s = 0.0;
            return self.drive_leg(graph, s, ap).map(|c| Controls { throttle: 0.0, ..c });
        }
        let c = self.drive_leg(graph, s, ap);
        self.pushing_s = if c.is_some_and(|c| c.throttle > 0.05) && s.speed.abs() < 0.2 { self.pushing_s + self.dt } else { 0.0 };
        c
    }

    fn drive_leg(&mut self, graph: &Graph, s: &TruckState, ap: &mut Autopilot) -> Option<Controls> {
        if let Some(path) = self.new_path.take() {
            (ap.route, ap.at, ap.edge, ap.by_curve, ap.cruise) = (path, 0, wts_nav::NONE, true, std::env::var("OTS_JOB_MPH").ok().and_then(|v| v.parse::<f32>().ok()).map_or(SCRIPT_CRUISE, |mph| mph * 0.447));
        }
        let stand = Controls { brake: 1.0, ..Controls::default() };
        let Some(line) = self.line.as_deref() else { return Some(stand) };
        let (wheelbase, max_steer) = (ap.wheelbase, ap.max_steer);
        let pursue = |target: [f64; 2], speed: f32| {
            let rot = Quat::from_array(s.orientation);
            let (fwd, right) = (rot * Vec3::NEG_Z, rot * Vec3::X);
            let to = Vec3::new((target[0] - s.position[0]) as f32, 0.0, (target[1] - s.position[2]) as f32);
            let (x, z) = (to.dot(right), to.dot(fwd));
            // A target beside or behind the truck: full lock towards it.
            let angle = if z <= 0.5 { max_steer.copysign(x) } else { (wheelbase * 2.0 * x / (x * x + z * z).max(1.0)).atan() };
            let mut c = Controls { steer: (angle / max_steer).clamp(-1.0, 1.0), ..Controls::default() };
            let v = s.speed.max(0.0);
            if v > speed + 0.8 {
                c.brake = ((v - speed) * 0.3).clamp(0.2, 0.8);
            } else {
                c.throttle = ((speed - v) * 0.4).clamp(0.0, 0.6);
            }
            c
        };
        match self.leg {
            Leg::Leave => {
                // Onto the first lane's own axis before its start: a yard's exit lane runs
                // close past gate posts and signs, so the truck has to be straight on it there.
                let (a, b) = (line.at(0.0)?, line.at(2.0)?);
                let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-6);
                let (dx, dz) = ((b[0] - a[0]) / len, (b[1] - a[1]) / len);
                let t = (s.position[0] - a[0]) * dx + (s.position[2] - a[1]) * dz;
                if t > -1.0 && self.tracker.off < 0.8 {
                    self.leg = Leg::Road;
                    println!("job: on the route's first lane after {:.0} m", self.driven_m);
                    return Some(ap.drive(graph, s, false));
                }
                let target = if t < 0.0 {
                    let ahead = t + (-t * 0.5).clamp(5.0, 10.0);
                    [a[0] + dx * ahead, a[1] + dz * ahead]
                } else {
                    line.at(self.tracker.along + 8.0)?
                };
                // The first lane can start round the end of a fence the pick-up place stands along, through
                // a gate at a right angle to it (Barstow's SellGoods): steering straight at the lane takes the
                // truck, or the trailer behind it, through the fence. So the truck first goes to a point on
                // the lane's axis well before its start, the furthest one the obstacles leave a straight way
                // to, and comes up the axis from there with the trailer behind it.
                if self.leave_grid.is_none() {
                    // The grid holds the truck and the lane's start with the staging points before it: Barstow's
                    // co_general warehouse (45:34) has its lane start 80 m from the truck past a pole, which a grid
                    // round the truck alone left out, so the plan took the way there for open.
                    // It holds the ground ahead of the truck too: Eddy's bay (34:1) has the only room to turn
                    // round 25 to 45 m ahead of the truck, with the lane's start 49 m behind it.
                    let f = forward_xz(s.orientation);
                    let ahead = [s.position[0] + f[0] * LEAVE_AHEAD_M, s.position[2] + f[1] * LEAVE_AHEAD_M];
                    let (lo, hi) = ([a[0].min(s.position[0]).min(ahead[0]), a[1].min(s.position[2]).min(ahead[1])], [a[0].max(s.position[0]).max(ahead[0]), a[1].max(s.position[2]).max(ahead[1])]);
                    let half = ((hi[0] - lo[0]).max(hi[1] - lo[1]) * 0.5 + LEAVE_STAGES_M[LEAVE_STAGES_M.len() - 1] + 2.0).max(LEAVE_GRID_M);
                    let center = [(lo[0] + hi[0]) * 0.5, s.position[1], (lo[1] + hi[1]) * 0.5];
                    self.leave_grid = Some(crate::fly::play::collide_view::yard_grid_fine(center, half, LEAVE_CELL_M));
                }
                // The drive ground's steps join the grid before the truck moves (`give_ground`).
                let lockstep = self.lockstep;
                match &mut self.leave_ground {
                    _ if matches!(self.leave_grid, Some(None)) => self.leave_ground = LeaveGround::Done,
                    LeaveGround::Want(waited) if *waited < LEAVE_GROUND_WAIT => {
                        *waited += 1;
                        return Some(stand);
                    }
                    LeaveGround::Want(_) => {
                        println!("job: no drive ground was handed over; the way out is planned on the obstacles alone");
                        self.leave_ground = LeaveGround::Done;
                    }
                    LeaveGround::Casting(h) if !lockstep && !h.is_finished() => return Some(stand),
                    LeaveGround::Casting(_) => {
                        if let (LeaveGround::Casting(h), Some(Some(g))) = (std::mem::replace(&mut self.leave_ground, LeaveGround::Done), self.leave_grid.as_mut()) {
                            let steps = h.join().unwrap_or_default();
                            let added = steps.iter().zip(g.blocked.iter_mut()).filter(|(step, cell)| **step && !**cell).map(|(_, cell)| *cell = true).count();
                            println!("job: {added} cells of drive-ground steps (posts, edges) added to the way-out grid");
                        }
                    }
                    LeaveGround::Done => {}
                }
                // The rig's trailer is read a frame or more after the first frame: its tail is (0, 0) until then, and a way
                // planned from that fails ("no way out", Bakersfield's American Lines yard, 2026-12-08). Stand until it is read.
                if self.tail == [0.0; 2] && self.tail_wait < 300 {
                    self.tail_wait += 1;
                    return Some(stand);
                }
                let grid = self.leave_grid.get_or_insert(None);
                if let Some(g) = grid.as_ref() {
                    let (me, f) = ([s.position[0], s.position[2]], forward_xz(s.orientation));
                    let rig = RigShape { rear: self.rear_axle_m, front: self.front_m, wb: f64::from(wheelbase), max_steer: f64::from(max_steer), turn: self.trailer_turn_m };
                    // A trailer waiting at a load point faces the node's forward, which at many yards points
                    // away from the exit (Barstow's Bitumen, Elegrid, Eddy's): the truck first turns round
                    // where the lot is open. Of a swing out (none first), a straight run of 0 to 45 m and a
                    // full-lock turn either way, the first whose sweep the yard grid (obstacles and the drive
                    // ground's steps) leaves clear; then on as below.
                    if self.leave_turn.is_none() {
                        let (wx, wz) = (a[0] - me[0], a[1] - me[1]);
                        let wl = wx.hypot(wz).max(1e-6);
                        let want = [wx / wl, wz / wl];
                        let behind = f[0] * want[0] + f[1] * want[1] < -0.17;
                        let (rear_axle_m, front_m) = (self.rear_axle_m, self.front_m);
                        // The rear axles' circle at (nearly) full lock.
                        let r = f64::from(wheelbase) / (f64::from(max_steer) * 0.95).tan().max(0.2);
                        // The short way round first: the side the lane lies on.
                        let right_first = f[0] * -want[1] + f[1] * want[0] < 0.0;
                        // Strictly first; then letting the trailer over what lies behind the truck's start
                        // (Bitumen's trailer stands across the raised edges of an island).
                        // Too wide a turn from where it stands: swing out the other way first, 15 to 45 degrees.
                        // At a load point the turn must end where the way on to the lane is clear (Bitumen's
                        // bollards stand where the truck comes round at 10:2): the same check the driver makes
                        // once turned round, from the end pose.
                        let a2 = [a[0], a[1]];
                        // A turn whose end has a strict way on (`leave_way`) first, then one with the looser way.
                        let strict = std::cell::Cell::new(true);
                        let exit = |pos: [f64; 2], h: [f64; 2], tail: [f64; 2]| leave_way(g, rig, (pos, h, tail), a2, dx, dz, strict.get()).is_some();
                        let search = |me: [f64; 2], tail: [f64; 2], turn_on: bool| {
                            [0.0_f64, 15.0, 30.0, 45.0].into_iter().find_map(|sw| {
                                let sw = sw.to_radians();
                                [false, true].into_iter().find_map(|lenient| {
                                    [0.0, 4.0, 8.0, 12.0, 16.0, 20.0, 25.0, 30.0, 35.0, 40.0, 45.0]
                                        .iter()
                                        .find_map(|&d| [right_first, !right_first].into_iter().find_map(|right| turn_round_clear(g, me, f, tail, rear_axle_m, front_m, sw, d, r, right, a2, lenient, self.at_load_point.then_some(&exit as &dyn Fn(_, _, _) -> _), turn_on).map(|end| (d, right, sw, end))))
                                })
                            })
                        };
                        // No turn from where the rig stands (the correction of 2026-12-07 puts the trailer ahead
                        // of the node, the truck 9 to 10 m further into Bitumen's lot at 10:2, too near the
                        // islands ahead for its 13 m circle): back straight up 5 to 15 m first, where the way
                        // behind the trailer's tail is clear (within 1 m of its line, as the turn's trailer test).
                        let (tl, tz) = (self.tail[0] - me[0], self.tail[1] - me[1]);
                        let tn = tl.hypot(tz).max(1e-6);
                        let back_dir = [tl / tn, tz / tn];
                        let plan = behind
                            .then(|| [false, true].into_iter().find_map(|turn_on| {
                                [0.0_f64, 5.0, 10.0, 15.0].into_iter().find_map(|back| {
                                    if back > 0.0 && !(self.at_load_point && g.clear_line([self.tail[0] + back_dir[0] * 1.5, self.tail[1] + back_dir[1] * 1.5], [self.tail[0] + back_dir[0] * back, self.tail[1] + back_dir[1] * back], 1.0)) {
                                        return None;
                                    }
                                    let (me, tail) = ([me[0] - f[0] * back, me[1] - f[1] * back], [self.tail[0] + back_dir[0] * back, self.tail[1] + back_dir[1] * back]);
                                    strict.set(true);
                                    search(me, tail, turn_on)
                                        .or_else(|| {
                                            self.at_load_point.then(|| {
                                                strict.set(false);
                                                search(me, tail, turn_on)
                                            })?
                                        })
                                        .map(|(d, right, sw, end)| (back, d, right, sw, end))
                                })
                            }))
                            .flatten();
                        if behind {
                            println!("job: the way out lies behind the truck; {}", plan.map_or("no clear turn round found, straight at it".to_string(), |(back, d, right, sw, end)| format!("{}{}{d:.0} m ahead, then round to the {}{}", if back > 0.0 { format!("{back:.0} m straight back, ") } else { String::new() }, if sw > 0.0 { format!("a {:.0} degree swing to the {}, ", sw.to_degrees(), if right { "left" } else { "right" }) } else { String::new() }, if right { "right" } else { "left" }, if end.1 { format!(", on to {:.2}, {:.2}", end.0[0], end.0[1]) } else { String::new() })));
                            if std::env::var_os("OTS_YARD_TRACE").is_some() {
                                // Rows ahead of the truck (T) down to behind it, the lane's start A.
                                println!("{}", g.text_uv(me, f, (-30.0, 50.0), 36.0, &[("T", [0.0, 0.0]), ("A", [(a[0] - me[0]) * f[0] + (a[1] - me[1]) * f[1], (a[0] - me[0]) * -f[1] + (a[1] - me[1]) * f[0]])]));
                            }
                        }
                        if let Some((back, ..)) = plan
                            && back > 0.0
                        {
                            self.leave_back = Some(LeaveBack { from: me, f, back, presses: 0, wait: 0.0, backed: false });
                        }
                        self.leave_turn = Some(plan.map(|(_, d, right, sw, end)| (me, f, d, right, sw, end.1.then_some(end.0))));
                        if behind && plan.is_none()
                            && self.rig_plans < RIG_PLANS {
                                (self.rig_plans, self.rig_way) = (self.rig_plans + 1, RigWay::Want);
                            }
                    }
                    // Standing against something with the throttle open: straight back a few metres, then the way
                    // out is planned again from where the rig stands.
                    if self.pushing_s > PUSH_S && self.backoffs < BACK_OFFS && self.leave_back.is_none() {
                        self.backoffs += 1;
                        println!("job: the rig stands against something at {:.1}, {:.1} on its way out; backing {BACK_OFF_M:.0} m to plan again ({} of {BACK_OFFS})", me[0], me[1], self.backoffs);
                        self.leave_back = Some(LeaveBack { from: me, f, back: BACK_OFF_M, presses: 0, wait: 0.0, backed: false });
                        (self.replan_after_back, self.rig_way, self.pushing_s) = (true, RigWay::None, 0.0);
                    }
                    // The straight reverse first: into reverse at a standstill (two presses, as the yard
                    // driver does), back at walking pace with the wheels straight, stop, into drive again;
                    // the turn round then counts its straight run from where the truck stopped.
                    if let Some(b) = self.leave_back.as_mut() {
                        let gone = (b.from[0] - me[0]) * b.f[0] + (b.from[1] - me[1]) * b.f[1];
                        let v = f64::from(s.speed.abs());
                        if !b.backed && s.gear < 0 && gone >= b.back {
                            (b.backed, b.presses, b.wait) = (true, 0, 0.0);
                        }
                        let in_range = if b.backed { s.gear > 0 } else { s.gear < 0 };
                        if in_range && b.backed {
                            println!("job: backed {gone:.1} m straight up");
                            self.leave_back = None;
                            if let Some(Some(t)) = self.leave_turn.as_mut() {
                                t.0 = me;
                            }
                            if self.replan_after_back {
                                (self.leave_turn, self.leave_stage, self.replan_after_back) = (None, None, false);
                                return Some(stand);
                            }
                        } else if in_range {
                            let want = 1.2_f64.min(0.4 + (b.back - gone) * 0.5);
                            let mut c = Controls::default();
                            if v > want + 0.5 {
                                c.brake = ((v - want) * 0.5).clamp(0.15, 0.8) as f32;
                            } else {
                                c.throttle = ((want - v) * 0.35).clamp(0.0, 0.4) as f32;
                            }
                            return Some(c);
                        } else {
                            let mut c = Controls { brake: 0.7, ..Controls::default() };
                            if v < 0.3 {
                                b.wait -= self.dt;
                                if b.presses < 2 && b.wait <= 0.0 {
                                    (c.gear_up, c.gear_down) = (b.backed, !b.backed);
                                    (b.presses, b.wait) = (b.presses + 1, 0.6);
                                } else if b.presses >= 2 && b.wait < -2.5 {
                                    b.presses = 0;
                                } else if b.presses >= 2 {
                                    // The box puts the gear in once the driver asks for power (the yard driver's way).
                                    (c.brake, c.throttle) = (0.0, 0.3);
                                }
                            }
                            return Some(c);
                        }
                    }
                    match rig_way_step(&mut self.rig_way, self.lockstep, g, rig, (me, f, self.tail), s, self.dt, &|_| lane_goal([a[0], a[1]], (dx, dz)), &pursue) {
                        RigStep::Stand => return Some(stand),
                        RigStep::Drive(c) => return Some(c),
                        RigStep::Done => (self.leave_turn, self.leave_stage) = (Some(None), None),
                        RigStep::Off => {}
                    }
                    if let Some(Some((_, f0, d, right, sw, on))) = self.leave_turn
                        && sw > 0.0
                    {
                        if f[0] * f0[0] + f[1] * f0[1] <= sw.cos() {
                            // Swung out: the straight run starts here, along this heading.
                            self.leave_turn = Some(Some((me, f, d, right, 0.0, on)));
                        } else {
                            let (tx, tz) = (me[0] - self.tail[0], me[1] - self.tail[1]);
                            let folded = f[0] * tx + f[1] * tz < HITCH_COS * tx.hypot(tz);
                            let mut c = pursue([me[0] + f[0] * 20.0, me[1] + f[1] * 20.0], 2.5);
                            c.steer = if folded { 0.0 } else if right { -1.0 } else { 1.0 };
                            return Some(c);
                        }
                    }
                    if let Some(Some((from, f0, d, right, _, on))) = self.leave_turn {
                        let (wx, wz) = (a[0] - me[0], a[1] - me[1]);
                        let wl = wx.hypot(wz).max(1e-6);
                        let facing = (f[0] * wx + f[1] * wz) / wl;
                        let run = (me[0] - from[0]) * f0[0] + (me[1] - from[1]) * f0[1];
                        // A plan that turned on past the first heading at the way out ends at its own heading
                        // (within 2 degrees, or past it): the turn still left to make, in the turn's sense.
                        let left_to_turn = |he: [f64; 2]| (f[0] * he[1] - f[1] * he[0]).atan2(f[0] * he[0] + f[1] * he[1]) * if right { 1.0 } else { -1.0 };
                        if facing > 0.8 && on.is_none_or(|he| left_to_turn(he) <= 0.035) {
                            // Pointing at the way out: look for the way to the lane again from here.
                            self.leave_turn = Some(None);
                            self.leave_stage = None;
                            println!("job: turned round after {:.0} m", self.driven_m);
                        } else {
                            // Straight until the run is done, then full lock to the end (d drops away so the
                            // run measured along the first heading, which falls again as the truck comes round, no longer counts).
                            if run >= d {
                                self.leave_turn = Some(Some((from, f0, f64::NEG_INFINITY, right, 0.0, on)));
                            }
                            // Past the hitch angle a long trailer would fold against the cab at full lock: wheels
                            // straight until it follows round.
                            let (tx, tz) = (me[0] - self.tail[0], me[1] - self.tail[1]);
                            let folded = f[0] * tx + f[1] * tz < HITCH_COS * tx.hypot(tz);
                            let steer = if run < d || folded { 0.0 } else if right { 1.0 } else { -1.0 };
                            let mut c = pursue([me[0] + f[0] * 20.0, me[1] + f[1] * 20.0], 2.5);
                            c.steer = steer;
                            return Some(c);
                        }
                    }
                    let nose = [me[0] + f[0] * LEAVE_NOSE_M, me[1] + f[1] * LEAVE_NOSE_M];
                    if self.leave_stage.is_none() {
                        // At a load point the way to a point is the path the pursuit drives (`leave_way`);
                        // elsewhere, as before, a straight line from the nose.
                        let (open, stage) = if self.at_load_point {
                            match leave_way(g, rig, (me, f, self.tail), [a[0], a[1]], dx, dz, true).or_else(|| leave_way(g, rig, (me, f, self.tail), [a[0], a[1]], dx, dz, false)) {
                                Some(None) => (true, None),
                                stage => (false, stage.flatten()),
                            }
                        } else {
                            let open = g.clear_line(nose, target, LEAVE_CLEAR_M) && g.clear_line(self.tail, target, LEAVE_CLEAR_M);
                            (open, (!open).then(|| [LEAVE_CLEAR_M, LEAVE_TIGHT_M].iter().find_map(|clear| LEAVE_STAGES_M.iter().map(|m| [a[0] - dx * m, a[1] - dz * m]).find(|p| g.clear_line(nose, *p, *clear) && g.clear_line(*p, [a[0], a[1]], *clear)))).flatten())
                        };
                        println!("job: the way to the first lane is {}", match (open, stage) {
                            (true, _) => "open".to_string(),
                            (false, Some(p)) => format!("not open; first to {:.1}, {:.1} on the lane's axis, {:.0} m before its start", p[0], p[1], (p[0] - a[0]).hypot(p[1] - a[1])),
                            (false, None) => "not open, and no point on the lane's axis before it is either".to_string(),
                        });
                        println!("job: the lane starts at {:.1}, {:.1} along {:.2}, {:.2}; the truck is at {:.1}, {:.1} facing {:.2}, {:.2}, its trailer's tail at {:.1}, {:.1}", a[0], a[1], dx, dz, me[0], me[1], f[0], f[1], self.tail[0], self.tail[1]);
                        if !open && stage.is_none()
                            && self.rig_plans < RIG_PLANS {
                                (self.rig_plans, self.rig_way) = (self.rig_plans + 1, RigWay::Want);
                            }
                        self.leave_stage = Some(stage);
                        if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                            println!("{}", g.text([a[0], a[1]], 36.0, &[("Truck", me), ("tail", self.tail), ("Lane", [a[0], a[1]]), ("2", [a[0] + dx * 6.0, a[1] + dz * 6.0]), ("Stage", stage.unwrap_or(me))]));
                            if std::env::var_os("OTS_JOB_DEBUG_WIDE").is_some() {
                                println!("{}", g.text([(a[0] + me[0]) * 0.5, (a[1] + me[1]) * 0.5], 48.0, &[("Truck", me), ("tail", self.tail), ("Lane", [a[0], a[1]]), ("2", [a[0] + dx * 6.0, a[1] + dz * 6.0])]));
                            }
                        }
                    }
                    if let Some(Some(p)) = self.leave_stage {
                        if (p[0] - me[0]).hypot(p[1] - me[1]) > LEAVE_TURN_M {
                            return Some(pursue(p, 3.0));
                        }
                        self.leave_stage = Some(None);
                    }
                }
                Some(pursue(target, 3.0))
            }
            Leg::Road => {
                let left = self.tracker.remaining(line);
                if left < TURN_IN_M && self.tracker.off < 20.0 {
                    self.leg = Leg::End;
                    println!("job: the lane follower hands over {left:.1} m before the route's end, {:.1} mph", f64::from(s.speed) * super::MPH);
                }
                // Out of the pick-up the first lanes can turn hard round a gate post (Elegrid's 38:2: the
                // trailer's side met the 1.2 m post at the power network yard's gate as the lane turned on to
                // the road). Over the route's first `WIDE_M` the truck takes the turn wide by the trailer's
                // off-tracking, as a driver does.
                if self.tracker.along < WIDE_M {
                    let me = [s.position[0], s.position[2]];
                    let lt = ((me[0] - self.tail[0]).hypot(me[1] - self.tail[1]) - TRAILER_OVERHANG_M).max(0.0);
                    let at = self.tracker.along + WIDE_AHEAD_M;
                    if let (Some(p0), Some(p1), Some(p2)) = (line.at(at - 5.0), line.at(at), line.at(at + 5.0)) {
                        // The circle through three points 5 m apart.
                        let (ax, az, bx, bz) = (p1[0] - p0[0], p1[1] - p0[1], p2[0] - p1[0], p2[1] - p1[1]);
                        let cross = ax * bz - az * bx;
                        let chord = (p2[0] - p0[0]).hypot(p2[1] - p0[1]);
                        let r = if cross.abs() < 1e-6 { f64::INFINITY } else { ax.hypot(az) * bx.hypot(bz) * chord / (2.0 * cross.abs()) };
                        let off = if r <= lt { lt } else { r - (r * r - lt * lt).sqrt() }.min(WIDE_MAX_M);
                        if off > 0.3
                            && let Some(Some(g)) = self.leave_grid.as_ref()
                        {
                            // Outwards: away from the side the line bends to.
                            let (tx, tz) = ((p2[0] - p0[0]) / chord.max(1e-6), (p2[1] - p0[1]) / chord.max(1e-6));
                            let side = if cross > 0.0 { -1.0 } else { 1.0 };
                            let out = |p: [f64; 2], m: f64| [p[0] - tz * m * side, p[1] + tx * m * side];
                            // Only where the trailer's axles, `off` inside the line, would meet something (the
                            // grid of the way out), and only as far out as the truck's way stays clear: at
                            // American Lines (1:1) a full swing put the truck's side on a bollard outside the turn.
                            let behind = line.at((self.tracker.along - 2.0).max(0.0)).unwrap_or(me);
                            if !g.clear_line(out(behind, -off), out(p1, -off), TRAILER_CLEAR_M)
                                && let Some(target) = [1.0, 0.75, 0.5].iter().map(|k| out(p1, off * k)).find(|t| g.clear_line(me, *t, TRAILER_CLEAR_M)) {
                                    return Some(pursue(target, WIDE_SPEED));
                                }
                        }
                    }
                }
                Some(ap.drive(graph, s, false))
            }
            Leg::End => {
                // The last lane leads through the yard's gate: stay on it to its end.
                if self.yard_grid.is_none() && self.aim.is_some() && (self.tracker.remaining(line) < 1.5 || self.tracker.off > 20.0) {
                    // Sample the yard, then stand while its drive ground's steps are cast (`give_ground`).
                    let spot = self.aim.as_ref()?;
                    self.yard_grid = Some(crate::fly::play::collide_view::yard_grid_fine(spot.position, 100.0, 0.5));
                    self.yard_ground = if matches!(self.yard_grid, Some(Some(_))) { LeaveGround::Want(0) } else { LeaveGround::Done };
                }
                match &mut self.yard_ground {
                    LeaveGround::Want(waited) if *waited < LEAVE_GROUND_WAIT => {
                        *waited += 1;
                        return Some(Controls { brake: 1.0, ..Controls::default() });
                    }
                    LeaveGround::Want(_) => {
                        println!("job: no drive ground was handed over at the delivery yard; the backing plans on the obstacles alone");
                        self.yard_ground = LeaveGround::Done;
                    }
                    LeaveGround::Casting(h) if !self.lockstep && !h.is_finished() => return Some(Controls { brake: 1.0, ..Controls::default() }),
                    LeaveGround::Casting(_) => {
                        if let (LeaveGround::Casting(h), Some(Some(g))) = (std::mem::replace(&mut self.yard_ground, LeaveGround::Done), self.yard_grid.as_mut()) {
                            let steps = h.join().unwrap_or_default();
                            let added = steps.iter().zip(g.blocked.iter_mut()).filter(|(step, cell)| **step && !**cell).map(|(_, cell)| *cell = true).count();
                            println!("job: {added} cells of drive-ground steps added to the delivery yard's grid");
                        }
                    }
                    LeaveGround::Done => {}
                }
                if self.yard_grid.is_some() || self.aim.is_none() && (self.tracker.remaining(line) < 1.5 || self.tracker.off > 20.0) {
                    self.leg = match self.aim {
                        Some(spot) => {
                            let grid = self.yard_grid.take().flatten();
                            if std::env::var_os("OTS_JOB_DEBUG").is_some()
                                && let Some(g) = crate::fly::play::collide_view::yard_grid_fine(spot.position, 50.0, 0.5) {
                                    let ax = spot.axis();
                                    println!("{}", g.text([spot.position[0], spot.position[2]], 40.0, &[("Truck", [s.position[0], s.position[2]]), ("tail", self.tail), ("Place", [spot.position[0], spot.position[2]]), ("axis", [spot.position[0] + ax[0] * 10.0, spot.position[2] + ax[1] * 10.0])]));
                                }
                            self.back_grid = grid.clone();
                            self.backing = Some(YardDriver::new([spot.position[0], spot.position[2]], spot.axis(), [s.position[0], s.position[2]], BackParams { wheelbase: f64::from(wheelbase), max_steer: f64::from(max_steer) }, grid));
                            Leg::Back
                        }
                        None => Leg::Stop,
                    };
                    println!("job: at the route's end, {:?}", self.leg);
                }
                line.at(self.tracker.along + 8.0).map(|t| pursue(t, 2.5))
            }
            Leg::Back => {
                if self.autoparked {
                    return Some(stand);
                }
                let spot = self.aim?;
                // The skip row shows within 35 m of the placement (trailer-parking.md 0.3 rule 4): the lane follower hands
                // over farther out, so the scripted run first drives on towards the spot until the window opens.
                // Only a short stretch, and not against something (the yard driver takes over from wherever it ends).
                if self.script && self.autopark_on && (s.position[0] - spot.position[0]).hypot(s.position[2] - spot.position[2]) >= 33.0 && self.skip_drive_s < 8.0 && !(self.skip_drive_s > 2.0 && s.speed.abs() < 0.3) {
                    self.skip_drive_s += self.dt;
                    return Some(pursue([spot.position[0], spot.position[2]], 2.5));
                }
                let (n, ax) = ([spot.position[0], spot.position[2]], spot.axis());
                let (me, f) = ([s.position[0], s.position[2]], forward_xz(s.orientation));
                let params = BackParams { wheelbase: f64::from(wheelbase), max_steer: f64::from(max_steer) };
                // A way planned with the trailer into the place (below): forwards and backing, with the range
                // changed at a standstill between stretches; the yard driver backs from where it ends if it ends outside.
                if !matches!(self.rig_way, RigWay::None)
                    && let Some(g) = self.back_grid.as_ref()
                {
                    let following = matches!(self.rig_way, RigWay::Follow { .. });
                    // Standing against something on the way (the planned way keeps the trailer's side on the
                    // nearest blocked cell's edge, so a follower a little off it touches): a new way from here.
                    if following && self.pushing_s > PUSH_S && self.back_plans < RIG_PLANS {
                        (self.back_plans, self.pushing_s, self.rig_way) = (self.back_plans + 1, 0.0, RigWay::Want);
                        println!("job: the rig stands against something at {:.1}, {:.1} on the way into the place; a new way from there ({} of {RIG_PLANS})", me[0], me[1], self.back_plans);
                    }
                    // Against something with no plans left: the planned way is given up and the yard driver backs from here
                    // (3:5 at Bitumen: the way plans 12 m of backing along a low object).
                    if following && self.pushing_s > PUSH_S && self.back_plans >= RIG_PLANS {
                        println!("job: the rig stands against something at {:.1}, {:.1} with no plans left; the yard driver backs from here", me[0], me[1]);
                        (self.rig_way, self.pushing_s, self.recovers) = (RigWay::None, 0.0, 0);
                        self.backing = Some(YardDriver::new(n, ax, me, params, Some(g.clone())));
                        return Some(stand);
                    }
                    let rig = RigShape { rear: self.rear_axle_m, front: self.front_m, wb: f64::from(wheelbase), max_steer: f64::from(max_steer), turn: self.trailer_turn_m };
                    // The first way asked for at a place goes forwards to its axis (the yard driver backs from its end);
                    // the later ones back in (plan_in), which a place the yard driver cannot reach needs (9:1, 3:4, 3:6).
                    let park = self.back_plans >= 2;
                    match rig_way_step(&mut self.rig_way, self.lockstep, g, rig, (me, f, self.tail), s, self.dt, &|len| if park { Ask::Park(parked(n, ax, rig.rear, len)) } else { place_goal(n, ax) }, &pursue) {
                        RigStep::Stand => return Some(stand),
                        RigStep::Drive(c) => return Some(c),
                        RigStep::Done if self.fit.is_some_and(|f| f.inside(&TOLERANCE)) => {
                            println!("job: the way with the trailer ends in the place");
                            self.leg = Leg::Stop;
                            return Some(stand);
                        }
                        // The way's end or off it, outside the place: from where the rig stands a new way in while
                        // plans are left (from near the place it pulls forward and backs in again), else the yard driver.
                        RigStep::Done | RigStep::Off if park && following && self.back_plans < RIG_PLANS => {
                            let fit = self.fit.unwrap_or_default();
                            println!("job: the way with the trailer ends outside the place ({:.2} m beside its axis, {:.2} m along it, {:.1} degrees off); a new way from {:.1}, {:.1} ({} of {RIG_PLANS})", fit.side, fit.along, fit.yaw_deg, me[0], me[1], self.back_plans + 1);
                            (self.back_plans, self.pushing_s, self.rig_way) = (self.back_plans + 1, 0.0, RigWay::Want);
                            return Some(stand);
                        }
                        RigStep::Done | RigStep::Off if following => {
                            { let fit = self.fit.unwrap_or_default(); println!("job: the yard driver backs from {:.1}, {:.1} (the trailer {:.2} m beside the axis, {:.2} m along it, {:.1} degrees off)", me[0], me[1], fit.side, fit.along, fit.yaw_deg); }
                            self.backing = Some(YardDriver::new(n, ax, me, params, Some(g.clone())));
                        }
                        RigStep::Done | RigStep::Off => {}
                    }
                }
                let b = self.backing.as_mut()?;
                let c = b.step(&BackInput { truck: me, heading: f, speed: s.speed, gear: s.gear, tail: self.tail, nose: self.nose, dt: self.dt });
                if let Some(l) = b.log.take() {
                    println!("job: {l}");
                    if l.contains("-> Recover") {
                        self.recovers += 1;
                    }
                    if (l.contains("-> Reverse") || l.contains("-> Hold") || l.contains("forward stall"))
                        && let Some(map) = b.trace_map() {
                            println!("{map}");
                        }
                }
                // The yard driver goes round the same recovery (American Lines, 9:1: blocked 48.8 m out every
                // time), or stands against something: a way with the trailer from where the rig stands.
                if (self.recovers >= 2 || self.pushing_s > PUSH_S) && self.back_plans < RIG_PLANS && self.back_grid.is_some() && !b.done() {
                    (self.back_plans, self.recovers, self.pushing_s, self.rig_way) = (self.back_plans + 1, 0, 0.0, RigWay::Want);
                    println!("job: the yard driver does not get the trailer in from {:.1}, {:.1}; a way with the trailer backing into the place ({} of {RIG_PLANS})", me[0], me[1], self.back_plans);
                    if let (Some(dir), Some(g)) = (std::env::var_os("OTS_RIG_DUMP"), self.back_grid.as_ref()) {
                        let rig = RigShape { rear: self.rear_axle_m, front: self.front_m, wb: f64::from(wheelbase), max_steer: f64::from(max_steer), turn: self.trailer_turn_m };
                        let path = std::path::Path::new(&dir).join(format!("rig-{:.0}-{:.0}-{}.txt", me[0], me[1], self.back_plans));
                        let _ = std::fs::write(&path, rig_case::text(n, ax, (me, f, self.tail), rig, g));
                    }
                    return Some(stand);
                }
                if b.done() {
                    self.leg = Leg::Stop;
                }
                Some(Controls { steer: c.steer, throttle: c.throttle, brake: c.brake, gear_up: c.gear_up, gear_down: c.gear_down, ..Controls::default() })
            }
            Leg::Stop => Some(stand),
        }
    }

    /// Once a frame, after the truck's and the trailer's states are known.
    /// Returns the name of a picture the scripted run wants of this frame.
    pub fn frame(&mut self, jobs: &Jobs, truck: &TruckState, trailer: &TrailerState, coupled: bool, time_s: f64, dt: f64) -> Option<&'static str> {
        self.dt = dt;
        if let Some(n) = self.load_wait {
            // Ours: a drive with no ground view never tests; the start then takes no item (LR22) after LOAD_RAY_FRAMES.
            if truck.ground_checks > 0 || n >= LOAD_RAY_FRAMES {
                self.load_wait = None;
                let under = self.gps.as_mut().and_then(|g| g.under(&self.graph, truck));
                self.search(jobs, None, truck.position, under);
            } else {
                self.load_wait = Some(n + 1);
            }
        }
        // ---- a finished search
        if self.pending.as_ref().is_some_and(|h| self.lockstep || h.is_done()) {
            match self.pending.take().and_then(Handle::join) {
                Some(route) => {
                    self.routes += 1;
                    println!(
                        "job: route {} of {:.2} km over {} lanes, a line of {} points; searched on a worker in {:.1} ms ({} lanes looked at)",
                        self.routes,
                        route.length / 1000.0,
                        route.path.len(),
                        route.line.pts.len(),
                        route.search_ms,
                        route.expanded
                    );
                    let Route { path, line, .. } = route;
                    // The maps' line runs on from the last lane to the unloading place, where the mark is.
                    let node = [self.dest_at[0] as f32, self.dest_at[2] as f32];
                    let shown_line = Arc::new(line.with_end(node));
                    self.yard_m = shown_line.length() - line.length();
                    let line = Arc::new(line);
                    shown::set(Some(shown_line), [self.dest_at[0], self.dest_at[2]]);
                    (self.line, self.new_path, self.tracker, self.off_route_s) = (Some(line), Some(path), Tracker::default(), 0.0);
                }
                None => {
                    println!("job: no route over the road graph to {}", self.dest_name);
                    self.no_route = true;
                }
            }
        }
        // ---- distance driven (a move to another place is not driving)
        if let Some(p) = self.last_at {
            let d = ((truck.position[0] - p[0]).powi(2) + (truck.position[1] - p[1]).powi(2) + (truck.position[2] - p[2]).powi(2)).sqrt();
            if d < 50.0 && self.stage != Stage::Delivered {
                self.driven_m += d;
            }
        }
        self.last_at = Some(truck.position);
        if let Some(t) = self.econ.as_mut() { t.set_driven_km((self.driven_m * self.scale / 1000.0) as f32); } // econ hook: the XP distance is the driven one
        let was_stuck = self.stuck_s > STUCK_S;
        // Standing for the drive ground's steps to be cast (a few seconds on a busy machine) is not being stuck.
        // Nor standing for a way with the trailer to be searched (up to about 10 s in a tight yard).
        let waiting = self.leg == Leg::Leave && matches!(self.leave_ground, LeaveGround::Want(_) | LeaveGround::Casting(_)) || self.leg == Leg::End && matches!(self.yard_ground, LeaveGround::Want(_) | LeaveGround::Casting(_)) || matches!(self.rig_way, RigWay::Want | RigWay::Planning(_));
        self.stuck_s = if self.script && self.line.is_some() && self.leg != Leg::Stop && !waiting && truck.speed.abs() < 0.2 { self.stuck_s + dt } else { 0.0 };
        if self.stuck_s > STUCK_S && !was_stuck {
            println!("job: the scripted run stands against something at {:.1}, {:.1}, {:.1} in its {:?} leg and gives up", truck.position[0], truck.position[1], truck.position[2], self.leg);
        }
        // ---- the route: where the truck is on it, the advisor's row, a new search when it was left
        let mut search_again = false;
        if let Some(line) = self.line.as_deref() {
            self.tracker.update(line, truck.position[0], truck.position[2]);
            // On the road: what is left of the line and the yard leg; in the yard: the straight way to the place.
            let left_m = if self.stage == Stage::Driving { self.tracker.remaining(line) + self.yard_m } else { (truck.position[0] - self.dest_at[0]).hypot(truck.position[2] - self.dest_at[2]) };
            let left_km = left_m * self.scale / 1000.0;
            // The strip shows the GPS route's pair (gps-complete.md 8.2); the lane route's numbers until it is in.
            let gps = self.gps.as_mut().and_then(|g| g.frame(jobs, &self.graph, truck, self.lockstep));
            let [metres, seconds] = gps.unwrap_or([left_km * 1000.0, left_km / self.avg_kph * 3600.0]);
            shown::progress(self.tracker.segment, seconds, metres, !self.metric, &self.dest_name);
            let off = self.stage == Stage::Driving && self.tracker.off > OFF_ROUTE_M && (!self.script || self.leg == Leg::Road);
            self.off_route_s = if off { self.off_route_s + dt } else { 0.0 };
            if self.off_route_s > OFF_ROUTE_S && self.pending.is_none() {
                println!("job: {:.0} m off the route: searching again from here", self.tracker.off);
                self.off_route_s = 0.0;
                search_again = true;
            }
        }
        if search_again {
            let under = self.gps.as_mut().and_then(|g| g.under(&self.graph, truck));
            self.search(jobs, None, truck.position, under);
        }
        // ---- the trailer against the unloading places
        let mut to_place = f64::MAX;
        for s in &self.unload {
            to_place = to_place.min((truck.position[0] - s.position[0]).hypot(truck.position[2] - s.position[2]));
        }
        if self.unload.is_empty() {
            to_place = (truck.position[0] - self.dest_at[0]).hypot(truck.position[2] - self.dest_at[2]);
        }
        let mut nearest_unload = None;
        if trailer.wheel_count > 0 {
            let f = forward_xz(trailer.orientation);
            let z = f64::from(self.tail_z);
            let tail = [trailer.position[0] - f[0] * z, trailer.position[2] - f[1] * z];
            (self.tail, self.nose) = (tail, f);
            let tf = forward_xz(truck.orientation);
            if tf[0] * f[0] + tf[1] * f[1] > 0.998 {
                self.straight_tail_d = (tail[0] - truck.position[0]).hypot(tail[1] - truck.position[2]);
            }
            nearest_unload = self.unload.iter().map(|s| (s, Fit::of(s, tail, f))).min_by(|(_, a), (_, b)| a.side.hypot(a.along).total_cmp(&b.side.hypot(b.along)));
        }
        self.fit = nearest_unload.map(|(_, fit)| fit);
        // trailer-parking.md 0.3 rule 4 (skip row only within 35 m of the placement, strictly less, 3D) and 0.4
        // (the autopark executor puts the rig straight onto the spot, the job is paid as normal): the scripted
        // run skips the parking after arriving instead of backing in.
        if self.script && self.autopark_on && self.stage == Stage::Arrived && !self.autoparked && coupled && self.straight_tail_d > 1.0
            && let Some(spot) = self.aim
        {
            let d2 = (truck.position[0] - spot.position[0]).powi(2) + (truck.position[2] - spot.position[2]).powi(2);
            if d2 < 1225.0 {
                let ax = spot.axis();
                let d = self.straight_tail_d;
                self.autopark_req = Some(([spot.position[0] + ax[0] * d, spot.position[1], spot.position[2] + ax[1] * d], ax));
                self.autoparked = true;
                println!("job: autopark (trailer-parking.md 0.3 skip window, 0.4 skip effect): the rig goes onto the spot, parking XP 0");
            }
        }
        let was = self.stage;
        self.stage = step(was, to_place, self.fit, coupled, truck.speed, &TOLERANCE);
        if self.stage != was {
            let fit = self.fit.unwrap_or_default();
            match self.stage {
                Stage::Arrived if was == Stage::Driving => {
                    println!("job: arrived at {} after {:.0} m ({time_s:.0} s)", self.dest_name, self.driven_m);
                    shown::hide_line(); // in the yard the lanes behind the truck are no longer the way; the mark stays
                    crate::hud::notice_fmt(format_args!("{}: park the trailer in the unloading place", self.dest_name));
                }
                Stage::Arrived => println!("job: the trailer left the unloading place before it was uncoupled"),
                Stage::Parked => {
                    println!("job: parked in the unloading place: {:.2} m beside its axis, {:.2} m along it, {:.1} degrees off its direction (allowed {:.1} m, {:.1} m, {:.0} degrees)", fit.side, fit.along, fit.yaw_deg, TOLERANCE.side_m, TOLERANCE.along_m, TOLERANCE.yaw_deg);
                    shown::hide_line(); // the lanes behind the truck are no longer the way
                    crate::hud::notice("Parked: uncouple the trailer (T)");
                    self.parked_s = Some(time_s);
                }
                Stage::Delivered => {
                    if let Some(ticket) = self.econ.as_mut() {
                        ticket.finish_parking(self.autoparked, nearest_unload.map(|(spot, _)| spot));
                    }
                    let (driven, planned, unit) = if self.metric { (self.driven_m / 1000.0, self.planned_m / 1000.0, "km") } else { (self.driven_m / 1609.344, self.planned_m / 1609.344, "mi") };
                    let whole_s = time_s.round(); // rounded first: 59.6 s reads "1 min 00 s", not "0 min 60 s"
                    let minutes = (whole_s / 60.0).floor();
                    println!("delivery complete: {}", self.summary);
                    println!(
                        "delivery complete: drove {driven:.2} {unit} (route {planned:.2} {unit}; {:.1} {unit} on the map's scale) in {minutes:.0} min {:02.0} s; trailer {:.2} m beside the place's axis, {:.2} m along it, {:.1} degrees off; pay {:.0}",
                        driven * self.scale,
                        whole_s - minutes * 60.0,
                        fit.side,
                        fit.along,
                        fit.yaw_deg,
                        self.pay
                    );
                    crate::hud::clear_notices(); // "Parked: uncouple the trailer" is stale now
                    crate::hud::notice_fmt(format_args!("Delivery complete: pay {:.0}", self.pay));
                    crate::ui::status::earned(self.pay); // status hook (ui/status.rs): the advisor's money row
                    shown::set(None, [0.0; 2]);
                    self.line = None;
                    self.delivered_s = Some(time_s);
                }
                Stage::Driving => {}
            }
        }
        if !self.script {
            return None;
        }
        // ---- the scripted run: uncouple a second after parking, and the pictures
        if self.stage == Stage::Parked && self.parked_s.is_some_and(|t| time_s > t + 1.0) {
            self.parked_s = None;
            self.hitch = true;
        }
        if self.stage != Stage::Driving && self.shots < 3 {
            // The yard was reached before the pictures of the road were due.
            self.shots = 3;
        }
        match self.shots {
            0 if time_s >= 3.0 && self.line.is_some() => {
                self.shots = 1;
                Some("job-start.png")
            }
            1 if self.leg == Leg::Road && self.tracker.along > 120.0 => {
                self.shots = 2;
                Some("job-minimap.png")
            }
            2 => {
                // The world map over the whole route, for one picture.
                let line = self.line.as_deref()?;
                match self.map_asked_s {
                    None => {
                        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
                        for p in &line.pts {
                            (lo, hi) = ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])]);
                        }
                        let fit = (f64::from(hi[0] - lo[0]) / f64::from(DESIGN_WIDTH * 0.6)).max(f64::from(hi[1] - lo[1]) / f64::from(DESIGN_HEIGHT * 0.6));
                        shown::ask_map(true, [f64::from(lo[0] + hi[0]) * 0.5, f64::from(lo[1] + hi[1]) * 0.5], fit.max(1.0));
                        self.map_asked_s = Some(time_s);
                        None
                    }
                    Some(t) if time_s > t + 0.3 => {
                        self.shots = 3;
                        self.map_asked_s = Some(time_s);
                        Some("job-worldmap.png")
                    }
                    Some(_) => None,
                }
            }
            3 => {
                shown::ask_map(false, [truck.position[0], truck.position[2]], 12.0);
                self.shots = 4;
                None
            }
            4 if self.stage == Stage::Parked => {
                self.shots = 5;
                Some("job-parked.png")
            }
            5 if self.delivered_s.is_some_and(|t| time_s > t + 1.0) => {
                self.shots = 6;
                Some("job-delivered.png")
            }
            _ => None,
        }
    }

    /// The scripted run ends here: delivered and pictured, or nothing left to wait for.
    pub fn over(&self, time_s: f64) -> bool {
        self.script && (self.no_route || self.stuck_s > STUCK_S || self.delivered_s.is_some_and(|t| time_s > t + 2.5))
    }

    /// The summary's line; a scripted run that did not deliver fails.
    pub fn report(&self, failures: &mut Vec<String>) {
        let fit = self.fit.unwrap_or_default();
        println!(
            "job: {:?}; driven {:.0} m of a {:.0} m route; routes searched {}; trailer against the nearest unloading place: {:.2} m beside its axis, {:.2} m along it, {:.1} degrees off",
            self.stage, self.driven_m, self.planned_m, self.routes, fit.side, fit.along, fit.yaw_deg
        );
        if self.script && self.stage != Stage::Delivered {
            failures.push(format!("the job was not delivered (it ended {:?}, the scripted run in its {:?} leg)", self.stage, self.leg));
        }
    }
}

/// Points of the route of offer `n` (counted from one, as `ots jobs` prints them), one every
/// `step` metres, each with the height of the lane under it. For `ots probe route-signs`.
pub(crate) fn route_points(c: &Common, city: &str, seed: u64, n: usize, step: f64) -> Result<Vec<[f64; 3]>> {
    let vfs = Vfs::open(&c.game).with_context(|| c.game.display().to_string())?;
    let pool = Jobs::new(c.jobs);
    let l = load(c, &vfs, &pool, None, &city_token(city), seed)?;
    let o = l.offers.get(n.wrapping_sub(1)).with_context(|| format!("no offer {n} ({} offers)", l.offers.len()))?;
    let route = wts_freight::route::search(&l.graph, o.from, o.to, &mut RouteScratch::default()).context("no route for the offer")?;
    let (pts, along) = (&route.line.pts, &route.line.along);
    let mut out = Vec::new();
    let mut want = 0.0;
    for i in 1..pts.len() {
        while want <= along[i] {
            let t = ((want - along[i - 1]) / (along[i] - along[i - 1]).max(1e-6)) as f32;
            let (x, z) = (f64::from(pts[i - 1][0] + (pts[i][0] - pts[i - 1][0]) * t), f64::from(pts[i - 1][1] + (pts[i][1] - pts[i - 1][1]) * t));
            let y = l.graph.nearest_with([x, 0.0, z], 0.0, wts_nav::eflag::MAIN).map_or(0.0, |h| h.position[1]);
            out.push([x, y, z]);
            want += step;
        }
    }
    pool.shutdown();
    Ok(out)
}

/// gps-complete.md 17.1, 17.4, Y1: a search that starts "from the truck" starts at the truck's graph location (the map item under it,
/// else the 200 m map-node snap), not at a bare 50 m snap. Other starts (a yard, a stored state or node) are kept.
fn start_at_truck(start: GpsStart, tin: TruckIn) -> GpsStart {
    match start {
        GpsStart::Truck(_) => GpsStart::Located(tin),
        other => other,
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;

    /// gps-complete.md 17.1, 17.4: only the bare-truck start becomes the located start.
    #[test]
    fn g_17_4_truck_start_becomes_located() {
        let tin = TruckIn { pos: [1.0, 2.0, 3.0], ..Default::default() };
        assert!(matches!(start_at_truck(GpsStart::Truck([0.0; 3]), tin), GpsStart::Located(t) if t.pos == [1.0, 2.0, 3.0]));
        assert!(matches!(start_at_truck(GpsStart::Yard(0), tin), GpsStart::Yard(0)));
        assert!(matches!(start_at_truck(GpsStart::State(4), tin), GpsStart::State(4)));
        assert!(matches!(start_at_truck(GpsStart::Node(2), tin), GpsStart::Node(2)));
    }
}
