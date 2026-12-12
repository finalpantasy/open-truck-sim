//! A new career after its first delivery, behind `--career HQ_CITY` (spec `first-job.md` 4, 9.7, 9.8):
//! the results screen (`ui/menu_results.rs`), Continue sets `player.flags` bit 3, then Company Branding
//! (`ui/menu_branding.rs`) writes `company_name` and `logo` to `--career-profile DIR`, then a loading screen
//! while the world streams around the HQ city's garage item, then the garage intro (`ui/menu_garage_intro.rs`,
//! its camera about the garage item), and at its end `player.flags` bit 5 and the Garage and Driver Managers
//! unlock ([`flags`], [`access`] for the save writer).
//!
//! `--career-auto` clicks through every screen (for hidden test runs) and takes pictures into `--shots`;
//! `--career-deliver-at S` (tests only) books the taken job as delivered after S seconds, without the yard driver.
//!
//! Hooks in `play.rs`: `take` (arguments), `begin` (the garage lookup), `frame` (with the HUD overlay), `key`
//! and `event` (window events), `camera` (the cutscene camera), `shot` (pictures), `holding` (keeps a scripted
//! run going after the delivery). `econ_hook::frame` calls [`delivered`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glam::{DVec3, Quat, Vec3};
use winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};
use wts_economy::access::{self, Access};
use wts_economy::events::{self, LoadRoute, SpecialEvent, SpecialFacts, SPECIAL_ORDER};
use wts_economy::delivery::{Delivered, DeliveryResult};
use wts_economy::newgame::{self, Start};
use wts_economy::pay::Skills;
use wts_economy::save::EconomyState;
use wts_economy::EconomyDefs;
use wts_formats::map::ItemData;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_render::overlay::Overlay;
use wts_render::Renderer;
use wts_world::map::{self, MapIndex};

use crate::ui::menu_desktop::{self, Desktop};
use crate::ui::menu_quick_job;
use crate::ui::menu_branding::{self, Branding};
use crate::ui::menu_garage_intro::{self, GarageIntro, Shot};
use crate::ui::menu_results::{self, Action, Results, View};

static WANT: AtomicBool = AtomicBool::new(false);
static AUTO: AtomicBool = AtomicBool::new(false);
/// A loaded career whose save flags could not be read: the flow writes none.
static FLAGS_UNKNOWN: AtomicBool = AtomicBool::new(false);
/// Test only (`--career-deliver-at S`): the taken job counts as delivered at this many seconds of play.
static DELIVER_AT: Mutex<Option<f64>> = Mutex::new(None);
/// Test only (`--career-deliver-after S[,S2..]`): the k-th taken job is booked as delivered S seconds of play after its ticket starts; each fires once.
static AFTER: Mutex<After> = Mutex::new(After { offsets: Vec::new(), next: 0, armed: false, due: None, booked: false, taken: 0 });
/// Test only (`--playcheck`): print the `playcheck:` checkpoint lines `just play-check` reads.
static PLAYCHECK: AtomicBool = AtomicBool::new(false);
/// A loaded career (`--career` without `--first-job`): the desktop opens once the world is up (desktop-jobs-complete.md 0.1).
static RELOAD: AtomicBool = AtomicBool::new(false);
static RELOAD_FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<Option<Flow>> = Mutex::new(None);
static INPUT: Mutex<Input> = Mutex::new(Input { cursor: [0.0; 2], click: false, keys: Vec::new(), text: String::new() });
/// The HQ garage item's node: map position and rotation (scalar first), once the lookup is done.
static GARAGE: Mutex<Option<Option<([f64; 3], [f32; 4])>>> = Mutex::new(None);
static SHOT: Mutex<Option<String>> = Mutex::new(None);
/// The HQ city's name, set once by `--career` (the job menu lists its companies).
static HQ: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
/// The player has a vehicle to drive (a taken job's company truck): Drive and Escape on the desktop go back to the cab.
static VEHICLE: AtomicBool = AtomicBool::new(false);
/// The desktop is asked for in the world (Escape, play.rs).
static WANT_DESKTOP: AtomicBool = AtomicBool::new(false);
/// The scripted run after the take: 1 driving the company truck, 2 the desktop opened again from driving, 3 System shown.
static AFTER_TAKE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The per-job booked-delivery shortcut (`--career-deliver-after`).
struct After {
    offsets: Vec<f64>,
    /// Index of the offset the next ticket takes.
    next: usize,
    /// A ticket started; the next frame reads the clock.
    armed: bool,
    due: Option<f64>,
    /// The last delivery was booked by the shortcut, not driven.
    booked: bool,
    taken: u32,
}

struct Input {
    cursor: [f32; 2],
    click: bool,
    keys: Vec<KeyCode>,
    text: String,
}

/// What the delivery booked, kept until the results screen is built.
struct Booked {
    defs: EconomyDefs,
    delivered: Delivered,
    result: DeliveryResult,
    levels: (u32, u32),
    xp: u64,
    skills: Skills,
    minute: u32,
    /// The take minute, when the app knows it (E R7: the time taken is the delivery minute less the job's `start_time`).
    taken_min: Option<u32>,
}

enum Phase {
    Driving,
    Results(Box<Results>, Box<Booked>),
    Branding(Box<Branding>),
    Loading,
    Intro(Box<GarageIntro>),
    /// The career desktop (`ui/menu_desktop.rs`, spec desktop-jobs-complete.md 2).
    Desktop(Box<Desktop>),
    Done,
}

struct Flow {
    hq: String,
    profile: Option<PathBuf>,
    flags: u32,
    access: Access,
    phase: Phase,
    since: Instant,
    shots: Vec<Shot>,
    /// Auto clicks done on the current phase.
    step: u32,
    /// The last intro text was pictured.
    marked: bool,
    /// The job card while driving (the delivery clears it before the results screen opens).
    card: Option<crate::ui::route::JobCard>,
    card_gen: u64,
    level: u32,
    /// A desktop take is being made in the world (the truck coupled at the pick-up): the desktop closes when it stands there.
    placing: Option<Instant>,
    /// The desktop was opened from driving (Escape, R12): the world about the truck stays drawn behind it, not the HQ
    /// garage (which is not streamed when the truck is away). TODO(desktop-jobs-complete.md R4): stock draws the
    /// Desktop Background scene (`def/desktop/config.*.sii`, the garage hall) behind the desktop; not built.
    from_world: bool,
    /// Deliveries booked (the R37 bubble needs exactly 1).
    deliveries: u32,
    /// R44 countdown left in seconds; None until the real-estate event runs.
    real_estate_left: Option<f64>,
}

/// The arguments: `--career HQ_CITY`, `--career-profile DIR`, `--career-auto`.
pub fn take(args: &mut Vec<String>) {
    first_job_truck(args);
    let mut value = |name: &str| args.iter().position(|a| a == name).map(|i| {
        args.remove(i);
        (i < args.len()).then(|| args.remove(i))
    });
    let hq = value("--career").flatten();
    let profile = value("--career-profile").flatten().map(PathBuf::from);
    if let Some(s) = value("--career-deliver-at").flatten().and_then(|s| s.parse().ok()) && let Ok(mut d) = DELIVER_AT.lock() {
        *d = Some(s);
    }
    if let Some(list) = value("--career-deliver-after").flatten() && let Ok(mut a) = AFTER.lock() {
        a.offsets = list.split(',').filter_map(|s| s.trim().parse().ok()).collect();
    }
    if let Some(n) = value("--career-fine").flatten().and_then(|s| s.parse().ok()) {
        crate::fly::play::econ_hook::set_fine_shortcut(n);
    }
    if let Some(i) = args.iter().position(|a| a == "--playcheck") {
        args.remove(i);
        PLAYCHECK.store(true, Ordering::Relaxed);
    }
    if let Some(i) = args.iter().position(|a| a == "--career-auto") {
        args.remove(i);
        AUTO.store(true, Ordering::Relaxed);
    }
    let Some(hq) = hq else { return };
    let _ = HQ.set(Box::leak(hq.clone().into_boxed_str()));
    WANT.store(true, Ordering::Relaxed);
    // A new career: flags 4 after the game intro (first-job.md 9.9), the starter lock list.
    let mut flow = Flow { hq, profile, flags: access::FLAG_INTRO_DONE, access: Access::after_load(), phase: Phase::Driving, since: Instant::now(), shots: Vec::new(), step: 0, marked: false, card: None, card_gen: 0, level: 0, placing: None, from_world: false, deliveries: 0, real_estate_left: None };
    // A loaded career (Continue Career passes `--career` with the save but no `--first-job`): the flags, the locked
    // screens and the delivery count come from the save, as a load does (job-offers.md 5a.3 rule 1 re-locks 12 ids).
    let want_load = !args.iter().any(|a| a == "--first-job");
    let loaded = if want_load { loaded_state(args) } else { None };
    if want_load && loaded.is_none() && args.iter().any(|a| a == "--profile") {
        // The save could not be read: the new-career flags must never be written over the career's own.
        eprintln!("career: loaded career: the save's flags could not be read; the flow will not write flags");
        FLAGS_UNKNOWN.store(true, Ordering::Relaxed);
    }
    if let Some(save) = loaded {

        flow.flags = save.0;
        flow.access = Access::from_saved(&save.1);
        flow.access.on_load(access::OwnVehicles::default());
        flow.deliveries = save.2;
        let job = args.iter().position(|a| a == "--profile").and_then(|i| args.get(i + 1)).and_then(|d| crate::save::profile_facts(std::path::Path::new(d), &args.iter().position(|a| a == "--save-slot").and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| "autosave".into()))).is_some_and(|p| p.truck_job);
        if !job {
            flow.phase = Phase::Done; // no job in the save: the desktop opens once the world is up
            RELOAD.store(true, Ordering::Relaxed);
        }
    }
    if let Ok(mut s) = STATE.lock() {
        *s = Some(flow);
    }
}

/// The flags, locked screens and transport count of the save a loaded career starts from (`--profile`, `--save-slot`).
fn loaded_state(args: &[String]) -> Option<(u32, Vec<String>, u32)> {
    let at = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let dir = at("--profile")?;
    let slot = at("--save-slot").unwrap_or_else(|| "autosave".into());
    let profile = wts_save::profile::Profile::open(std::path::Path::new(&dir)).ok()?;
    let game = profile.load_game(&slot).ok()?;
    let e = EconomyState::read(&game).ok()?;
    Some((e.flags, e.screen_access, game.transports_total().max(game.profile_mirror().map_or(0, |m| u64::from(m.deliveries))) as u32))
}

/// A first job started from a profile with no `--truck` drives the profile's brand (economy-complete B08, the Truck Preference
/// pick): the same two arguments the menu's finish passes, the folder as the brand with its first `_` a `.`.
fn first_job_truck(args: &mut Vec<String>) {
    if !args.iter().any(|a| a == "--first-job") || args.iter().any(|a| a == "--truck") {
        return;
    }
    let dir = ["--profile", "--career-profile"].iter().find_map(|f| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)));
    let Some(brand) = dir.and_then(|d| wts_save::profile::Profile::open(std::path::Path::new(d)).ok()).filter(|p| p.saves().is_empty()).map(|p| p.brand.clone()) else { return };
    push_brand_truck(args, &brand);
}

fn push_brand_truck(args: &mut Vec<String>, brand: &str) {
    if brand.is_empty() {
        return;
    }
    args.extend(["--truck".to_string(), brand.replacen('_', ".", 1)]);
    if !args.iter().any(|a| a == "--truck-preset") {
        args.extend(["--truck-preset".to_string(), format!("def/vehicle/truck_desktop/{brand}.sii")]);
    }
}

/// The `--career` HQ city (a site city token), for the job menu.
pub fn hq_city() -> Option<&'static str> {
    HQ.get().copied()
}

/// `--career` is on: the job menu exists after the first delivery too (play.rs).
pub fn wants() -> bool {
    WANT.load(Ordering::Relaxed)
}

/// Escape in the world opens the desktop (spec R12): asked here, opened on the next frame.
pub fn open_desktop() -> bool {
    if !WANT.load(Ordering::Relaxed) {
        return false;
    }
    if active() {
        // A screen is up already (a scripted Escape reaches the controls, not the window handler): it is the screen's key.
        if let Ok(mut i) = INPUT.lock() {
            i.keys.push(KeyCode::Escape);
        }
        return true;
    }
    let free = STATE.lock().ok().is_some_and(|s| s.as_ref().is_some_and(|f| matches!(f.phase, Phase::Done)));
    if free {
        WANT_DESKTOP.store(true, Ordering::Relaxed);
    }
    free
}

/// A screen covers the world, or its results are booked and open on this frame: the job prompt is not drawn (the frame the
/// results open on had the prompt drawn under the translucent panel before `active` turned on).
pub fn covers_world() -> bool {
    active() || PENDING.lock().is_ok_and(|p| p.is_some())
}

/// A screen of the flow is up: the driving keys do not reach the truck.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Test only: `--career-deliver-at S` has passed (the screens are checked without the yard driver).
pub fn deliver_now(time_s: f64) -> bool {
    if let Ok(mut a) = AFTER.lock() {
        if let Some(fire) = after_step(&mut a, time_s) {
            return fire;
        }
    }
    let Ok(mut deliver_at) = DELIVER_AT.lock() else {
        return false;
    };
    let fire = consume_deliver_at_if_due(&mut deliver_at, time_s);
    if fire && let Ok(mut a) = AFTER.lock() {
        a.booked = true;
    }
    fire
}

/// One frame of the per-job shortcut: a started ticket reads its offset, the due offset fires once.
/// `Some(true)` fires, `None` leaves the frame to `--career-deliver-at`.
fn after_step(a: &mut After, time_s: f64) -> Option<bool> {
    if std::mem::take(&mut a.armed) {
        a.due = a.offsets.get(a.next).filter(|s| **s >= 0.0).map(|s| time_s + s);
        a.next += 1;
    }
    if a.due.is_some_and(|d| time_s >= d) {
        a.due = None;
        a.booked = true;
        return Some(true);
    }
    None
}

/// A job's ticket started (the take): arms the per-job shortcut and prints the checkpoint.
pub fn job_started() {
    if let Ok(mut a) = AFTER.lock() {
        a.armed = true;
        a.booked = false;
        a.taken += 1;
        if PLAYCHECK.load(Ordering::Relaxed) {
            println!("playcheck: taken {}", a.taken);
        }
    }
}

/// How the delivery being booked now came about: `booked` by a shortcut, `driven` by the yard driver or a player.
pub fn delivery_label() -> &'static str {
    if AFTER.lock().is_ok_and(|a| a.booked) { "booked" } else { "driven" }
}

fn consume_deliver_at_if_due(deliver_at: &mut Option<f64>, time_s: f64) -> bool {
    if deliver_at.is_some_and(|s| time_s >= s) {
        *deliver_at = None;
        true
    } else {
        false
    }
}

/// The career's game clock rate in game hours per real second (firstjob-complete C 2.9): stopped (0) until the
/// first control (the intro boxes are up), in the pause menu and on the screens after the delivery; else the game
/// time scale of rules.md 1.3 (3 standing or in a city, 20 moving on open road) over 3600. `None` without `--career`
/// or without `--rules` (no time scale): the clock keeps its own rate.
pub fn clock_rate(menu_open: bool) -> Option<f32> {
    if !WANT.load(Ordering::Relaxed) {
        return None;
    }
    let scale = crate::fly::play::rules_hook::time_scale()?;
    let stopped = menu_open || crate::intro_hook::active() || holding() || cinematic();
    Some(if stopped { 0.0 } else { scale / 3600.0 })
}

/// The results header distance (firstjob-complete E R6), imperial units: the driven km clamped to at least 1 (R4),
/// below 1610 m in yards (m x 1.0936133, grouped digits), else miles.
pub fn distance_text(driven_km: f32) -> String {
    let m = f64::from(driven_km.max(1.0)) * 1000.0;
    if m < 1610.0 { format!("{} yd", menu_results::grouped((m * 1.093_613_3) as i64)) } else { format!("{:.1} mi", m / 1000.0 * 0.621_371) }
}

/// The engine fuel type of the player's truck (rules.md 1.1 `type`; anything but petrol and electric is diesel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuelKind {
    Diesel,
    Petrol,
    Electric,
}

/// Ecodriving factor `e(r) = (1 - d[r]) / (1 - d_last)` (skills.md 2.5), `d` = 0 at rank 0 then 0.10 .. 0.35.
pub fn eco_factor(rank: usize) -> f64 {
    const D: [f64; 6] = [0.10, 0.15, 0.20, 0.25, 0.30, 0.35];
    let d = if rank == 0 { 0.0 } else { D[(rank - 1).min(5)] };
    (1.0 - d) / (1.0 - 0.35)
}

/// The truck's live per-km rate (skills.md 2.5, E R8): `base x 0.01 x e(rank)`; electric in kWh per km. Diesel at rank 0, coupled: 0.4923.
pub fn fuel_rate(kind: FuelKind, coupled: bool, rank: usize) -> f64 {
    let base = match (kind, coupled) {
        (FuelKind::Diesel, false) => 23.0,
        (FuelKind::Diesel, true) => 32.0,
        (FuelKind::Petrol, false) => 9.3,
        (FuelKind::Petrol, true) => 11.0,
        (FuelKind::Electric, false) => 72.0,
        (FuelKind::Electric, true) => 100.0,
    };
    base * 0.01 * eco_factor(rank)
}

/// The results header fuel (E R8), US gallons (unit setting 1: litres x 0.26417205), one decimal truncated. Below 0.1 l stock
/// shows the planned whole km x the truck's per-km rate (`fallback`), taken AFTER the unit conversion (stock quirk: not converted).
pub fn fuel_text(liters: f32, fallback: f64) -> String {
    let g = if liters < 0.1 { fallback } else { f64::from(liters) * 0.264_172_05 };
    format!("{}.{} gal", g.trunc() as i64, (g.fract() * 10.0).trunc() as i64)
}

/// A scripted run keeps going after the delivery until the flow is done (a run that never delivers ends as before).
pub fn holding() -> bool {
    WANT.load(Ordering::Relaxed) && (PENDING.lock().ok().is_some_and(|p| p.is_some()) || STATE.lock().ok().is_some_and(|s| s.as_ref().is_some_and(|f| !matches!(f.phase, Phase::Driving | Phase::Done))))
}

/// The garage intro (or its loading screen) is on: stock refuses saves while a cinematic plays (firstjob-complete E R41).
pub fn cinematic() -> bool {
    WANT.load(Ordering::Relaxed) && STATE.lock().ok().is_some_and(|s| s.as_ref().is_some_and(|f| matches!(f.phase, Phase::Loading | Phase::Intro(_))))
}

/// The full-screen loading cover is up: frames under it are not world frames and are not late frames (firstjob-complete R29b, R29c).
pub fn loading() -> bool {
    WANT.load(Ordering::Relaxed) && STATE.lock().ok().is_some_and(|s| s.as_ref().is_some_and(|f| matches!(f.phase, Phase::Loading)))
}

/// `player.flags` bits the flow has set (2, 3, 5, 6), for the save writer; `None` without `--career`. Bit 2 only
/// once the intro boxes are done (C 2.4: 0 at minute 600, 4 after the intro), or once bit 3 is set (it follows them).
pub fn flags() -> Option<u32> {
    if FLAGS_UNKNOWN.load(Ordering::Relaxed) {
        return None;
    }
    let f = STATE.lock().ok()?.as_ref().map(|f| f.flags)?;
    Some(saved_flags(f, crate::intro_hook::finished()))
}

fn saved_flags(flow: u32, intro_finished: bool) -> u32 {
    let intro = intro_finished || flow & access::FLAG_FIRST_JOB_PAST != 0;
    if intro { flow } else { flow & !access::FLAG_INTRO_DONE }
}

/// `economy.screen_access_list` as the flow leaves it, for the save writer (C 2.7: 36 until the first desktop is built, then 38).
pub fn access() -> Option<Vec<String>> {
    STATE.lock().ok()?.as_ref().map(|f| f.access.saved().to_vec())
}

/// A picture the flow asks for this frame (a file name under `--shots`).
pub fn shot() -> Option<String> {
    SHOT.lock().ok()?.take()
}

fn ask_shot(name: &str) {
    if AUTO.load(Ordering::Relaxed) && let Ok(mut s) = SHOT.lock() {
        *s = Some(name.to_string());
    }
}

/// The HQ garage lookup, on a worker: the `Garage` map items of the sectors around the HQ city.
pub fn begin(vfs: &Arc<Vfs>, jobs: &Jobs, map_name: &str, city_at: impl Fn(&str) -> Option<[f64; 3]>) {
    let Some(hq) = STATE.lock().ok().and_then(|s| s.as_ref().map(|f| f.hq.clone())) else { return };
    let city_at = city_at(&hq);
    let (vfs, jobs, map_name) = (vfs.clone(), jobs.clone(), map_name.to_string());
    let shots = vfs.read(menu_garage_intro::CAMERA_FILE).map(|b| menu_garage_intro::parse_shots(&String::from_utf8_lossy(&b))).unwrap_or_default();
    if shots.is_empty() {
        eprintln!("career: {} has no camera shots", menu_garage_intro::CAMERA_FILE);
    }
    if let Ok(mut s) = STATE.lock()
        && let Some(f) = s.as_mut()
    {
        f.shots = shots;
    }
    std::thread::Builder::new()
        .name("career garage".into())
        .spawn(move || {
            let found = find_garage(&vfs, &jobs, &map_name, &hq, city_at);
            match found {
                Some((p, _)) => println!("career: HQ garage of {hq} at {:.1} {:.1} {:.1}", p[0], p[1], p[2]),
                None => eprintln!("Unable to find garage item for city '{hq}'"),
            }
            if let Ok(mut g) = GARAGE.lock() {
                *g = Some(found);
            }
        })
        .ok();
}

fn find_garage(vfs: &Vfs, jobs: &Jobs, map_name: &str, hq: &str, city_at: Option<[f64; 3]>) -> Option<([f64; 3], [f32; 4])> {
    let index = MapIndex::open(vfs, map_name);
    // The city's sectors first (the city item's place, 8 km about it); the whole map when that finds none.
    let near: Vec<&map::SectorName> = city_at.map(|c| index.sectors_in([c[0] - 8000.0, c[2] - 8000.0, c[0] + 8000.0, c[2] + 8000.0])).unwrap_or_default();
    let all: Vec<&map::SectorName> = index.sectors.iter().collect();
    for set in [near, all] {
        if set.is_empty() {
            continue;
        }
        let loaded = map::load(vfs, jobs, map_name, &set).ok()?;
        for item in &loaded.items {
            if let ItemData::Garage(g) = &item.data
                && g.city.to_string() == hq
                && let Some(n) = loaded.node(g.node_uid)
            {
                return Some((n.position.map(|c| c.to_f64()), n.rotation));
            }
        }
    }
    None
}

/// `econ_hook::frame`: a delivery was booked. The first one opens the results screen.
/// Returns true when the results screen will open (its XP is then credited by Continue, not by the caller).
pub fn delivered(defs: &EconomyDefs, d: &Delivered, r: &DeliveryResult, levels: (u32, u32), xp: u64, skills: Skills, minute: u32, taken_min: Option<u32>) -> bool {
    if !WANT.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(mut s) = STATE.lock() else { return false };
    let Some(f) = s.as_mut() else { return false };
    f.deliveries += 1;
    if let Ok(mut a) = AFTER.lock() {
        a.due = None; // a driven delivery must not leave a due shortcut that books the next job in its take frame
    }
    if PLAYCHECK.load(Ordering::Relaxed) {
        let c = f.card.as_ref().map(|c| format!("cargo {} city {} company {}", c.cargo, c.city, c.company)).unwrap_or_default();
        println!("playcheck: delivered {} {} payout {} xp {} xp_before {} | {c}", f.deliveries, delivery_label(), r.payout, r.xp.gained(), xp);
    }
    if matches!(f.phase, Phase::Driving | Phase::Done) {
        // Every delivery opens the results screen (desktop-jobs-complete.md 2, first-job.md 4): the first goes on to Branding, later ones to the desktop.
        return PENDING.lock().map(|mut p| *p = Some(Booked { defs: defs.clone(), delivered: *d, result: r.clone(), levels, xp, skills, minute, taken_min })).is_ok();
    }
    false
}

static PENDING: Mutex<Option<Booked>> = Mutex::new(None);

fn city_name(vfs: &Vfs, token: &str) -> String {
    let text = vfs.read(&format!("/def/city/{token}.sui")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    text.lines().filter_map(|l| l.trim().strip_prefix("city_name:")).map(|v| v.trim().trim_matches('"').to_string()).find(|v| !v.is_empty()).unwrap_or_else(|| token.replace('_', " "))
}

/// The results screen's "Time taken" (firstjob-complete E R7): the delivery minute less the job's own take minute; a job the app did not take
/// itself (from a save) falls back to the career start, as the first job's take is there.
fn minutes_taken(delivered: u32, taken: Option<u32>) -> u32 {
    delivered.saturating_sub(taken.unwrap_or(newgame::START_MINUTE))
}

fn open_results(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, f: &Flow, b: Booked) -> Option<Phase> {
    let card = f.card.clone();
    let cargo = card.as_ref().map(|c| crate::intro_hook::cargo_name(vfs, &c.cargo)).unwrap_or_default();
    let dest = card.as_ref().map(|c| city_name(vfs, &c.city)).unwrap_or_default();
    let origin = city_name(vfs, &f.hq);
    let view = View {
        defs: &b.defs,
        delivered: &b.delivered,
        result: &b.result,
        level: b.levels.0,
        xp: b.xp,
        cargo: &cargo,
        origin: &origin,
        destination: &dest,
        distance: distance_text(b.delivered.distance_xp_km),
        fuel: fuel_text(crate::fly::play::rules_hook::used_liters().unwrap_or(0.0), f64::from(b.delivered.job.distance_km) * fuel_rate(if crate::first_hints::electric() { FuelKind::Electric } else { FuelKind::Diesel }, true, 0)), // E R8 (no --rules: planned-km fallback): rank 0 (ots has no skills screen)
        minutes_taken: minutes_taken(b.minute, b.taken_min),
        late: b.result.late,
        level_name: "",
        next_level_name: "",
        skills: b.skills,
    };
    match Results::new(vfs, o, r, &view) {
        Ok(mut res) => {
            res.hide_offers(); // the flow runs only on the first delivery (bit 3 clear)
            Some(Phase::Results(Box::new(res), Box::new(b)))
        }
        Err(e) => {
            eprintln!("career: results screen: {e:#}");
            None
        }
    }
}

fn continue_on_results_failure<T>(
    screen: Option<T>,
    levels: (u32, u32),
    on_failure: impl FnOnce((u32, u32)),
) -> Option<T> {
    match screen {
        Some(screen) => Some(screen),
        None => {
            on_failure(levels);
            None
        }
    }
}

fn discard_pending_actions(input: &mut Input) {
    input.click = false;
    input.keys.clear();
    input.text.clear();
}

fn discard_input() {
    if let Ok(mut input) = INPUT.lock() {
        discard_pending_actions(&mut input);
    }
}

/// The start router's view of the flow (the profile's name and logo from `--career-profile`).
fn router(f: &Flow) -> Start {
    let p = f.profile.as_deref().and_then(|d| wts_save::profile::Profile::open(d).ok());
    let seen = newgame::Profile {
        hq_city: f.hq.clone(),
        brand: p.as_ref().map_or_else(|| "picked".to_string(), |p| if p.brand.is_empty() { "picked".into() } else { p.brand.clone() }),
        flags: f.flags,
        company_name: p.as_ref().map(|p| p.company_name.clone()).unwrap_or_default(),
        company_logo: p.as_ref().map(|p| p.logo.clone()).unwrap_or_default(),
    };
    newgame::start_router(&seen)
}

fn go(f: &mut Flow, phase: Phase) {
    f.phase = phase;
    f.since = Instant::now();
    f.step = 0;
}

/// Results Continue (spec 4.3, 9.7 steps 1-2): bit 3, then Company Branding when the profile still lacks a name or
/// logo, else straight to the garage intro.
fn results_continue(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, f: &mut Flow, levels: (u32, u32)) {
    crate::fly::play::econ_hook::credit_xp(); // E R20: the screen's XP total is credited on Continue
    let later = f.flags & access::FLAG_FIRST_JOB_PAST != 0;
    if PLAYCHECK.load(Ordering::Relaxed) {
        println!("playcheck: continued {}", f.deliveries);
    }
    f.flags = f.access.continue_results(f.flags);
    f.level = levels.1;
    crate::save::want_continue_save(); // E R46: the Continue save is the last step; the writer refuses it while a cinematic plays (R41)
    crate::first_gate::set_open(false); // bit 3 is set: the first job is past, taking another offer is allowed (D R25)
    // EconomyDefs does not read skill_data max_rank yet and ots has no skills screen: a new career has 0 ranks, so
    // "every skill at max rank" is false and only the level change decides (economy-complete C 2.7 step 8).
    let next = menu_results::next_screen(levels.0, levels.1, 0, 1, router(f));
    println!("career: results Continue: flags {} -> {:?}", f.flags, next);
    if next == menu_results::Next::Skills {
        // No skills screen in ots yet; Branding opens on top of it in stock ([inferred], spec 9.7 step 2).
        println!("career: level up: the skills screen is not built; Company Branding opens on top");
    }
    if later {
        // A later delivery: Continue opens the desktop (desktop-jobs-complete.md 2, `screen.index`), over the world.
        AFTER_TAKE.store(3, Ordering::Relaxed); // the scripted take-and-System run is a first-career run only
        f.from_world = true;
        let d = new_desktop(f, false);
        go(f, Phase::Desktop(Box::new(d)));
        return;
    }
    match router(f) {
        Start::CompanyBranding => match Branding::new(vfs, o, r, &profile_name(f)) {
            Ok(b) => go(f, Phase::Branding(Box::new(b))),
            Err(e) => {
                eprintln!("career: Company Branding: {e:#}");
                go(f, Phase::Done);
            }
        },
        Start::GarageIntro => go(f, Phase::Loading),
        _ => go(f, Phase::Done),
    }
}

/// The profile name, the Branding name field's first text (firstjob-complete E 2.11, measured); empty without a profile.
fn profile_name(f: &Flow) -> String {
    f.profile.as_deref().and_then(|d| wts_save::profile::Profile::open(d).ok()).map(|p| branding_prefill(&p.company_name, &p.name)).unwrap_or_default()
}

/// A profile that has a company name keeps it in the Branding field; else the profile name (measured first text).
fn branding_prefill(company: &str, profile: &str) -> String {
    if company.trim().is_empty() { profile.to_string() } else { company.to_string() }
}

fn branding_done(f: &mut Flow, name: &str, logo: &str) {
    match f.profile.as_deref().map(|d| wts_save::profile::Profile::open(d).and_then(|p| p.set_company(name, logo))) {
        Some(Ok(())) => println!("career: Company Branding: company_name \"{name}\", logo {logo} written to the profile"),
        Some(Err(e)) => eprintln!("career: Company Branding not saved: {e}"),
        None => println!("career: Company Branding: \"{name}\", {logo} (no --career-profile, not written)"),
    }
    go(f, Phase::Loading);
}

/// R44 inputs the spec does not give (reader question RQ-1211-FJ-B12 FJ12-1): the player threshold field for the owned-garage
/// count and the countdown start in seconds. None keeps the real-estate event from running.
const GARAGE_THRESHOLD: Option<u32> = None;
const REAL_ESTATE_START: Option<f64> = None;

/// The facts the special-event checks read (firstjob-complete.md E R27-R31, R42-R45).
fn special_facts(f: &Flow, branding_open: bool) -> SpecialFacts {
    let p = f.profile.as_deref().and_then(|d| wts_save::profile::Profile::open(d).ok());
    SpecialFacts {
        flags: f.flags,
        has_name: p.as_ref().is_some_and(|p| !p.company_name.is_empty()),
        has_logo: p.as_ref().is_some_and(|p| !p.logo.is_empty()),
        screen_is_branding: branding_open,
        level: f.level,
        trailers_unlock_level: TRAILERS_UNLOCK_LEVEL,
        garageman_locked: f.access.is_locked("screen.garageman"),
        owned_garages: 0, // ots has no garage purchases yet
        garage_threshold: GARAGE_THRESHOLD.unwrap_or(u32::MAX),
        desktop_free: true,
        real_estate_locked: f.access.is_locked("screen.real_estate"),
        owns_truck: false, // the company truck is not in an owned-truck store (E R45: not reached on the first job)
        trailer_screens_locked: f.access.trailer_screens_locked(),
        truckman_or_recruit_map_locked: f.access.is_locked("screen.truckman") || f.access.is_locked("screen.recruit_map"),
        ..Default::default()
    }
}

/// `trailers_unlock_level` of `special_event_data.sii` (E R42 `[data]`).
const TRAILERS_UNLOCK_LEVEL: u32 = 5;

/// E R27 runner for the events whose effect is a list change or a countdown: each event in list order is dropped when its pending
/// test is false and runs when its check is true. The Branding, garage intro and after-intro events are the flow's phases.
/// Returns the events that ran.
fn run_special_events(f: &mut Flow) -> Vec<SpecialEvent> {
    let mut ran = Vec::new();
    for ev in SPECIAL_ORDER {
        let facts = special_facts(f, matches!(f.phase, Phase::Branding(_)));
        if !ev.pending(&facts) || !ev.check(&facts) {
            continue;
        }
        match ev {
            SpecialEvent::TrailerLock => f.access.trailer_lock(),
            SpecialEvent::TrailerUnlock => f.access.trailer_unlock(),
            SpecialEvent::TruckManager => f.access.truck_acquired(),
            SpecialEvent::RealEstate => {
                if GARAGE_THRESHOLD.is_none() {
                    continue; // FJ12-1: no threshold given, the check cannot be decided
                }
                if f.real_estate_left.is_none() {
                    f.real_estate_left = REAL_ESTATE_START;
                }
            }
            SpecialEvent::GarageIntro | SpecialEvent::AfterIntro | SpecialEvent::CompanyBranding => continue,
        }
        ran.push(ev);
    }
    ran
}

/// E R44 run: one frame of the countdown; at 0 `screen.real_estate` opens (the mail `mail.real_estate` has no mailbox in ots yet).
fn real_estate_tick(left: &mut Option<f64>, access: &mut Access, frame_seconds: f64) {
    if let Some(l) = left.as_mut() && events::real_estate_countdown(l, frame_seconds) {
        *left = None;
        access.real_estate_open();
        println!("career: real-estate countdown ended: screen.real_estate unlocked");
    }
}

/// Seconds since the previous call (frame time for the R44 countdown).
fn frame_seconds() -> f64 {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    let Ok(mut l) = LAST.lock() else { return 0.0 };
    l.replace(now).map_or(0.0, |p| now.duration_since(p).as_secs_f64())
}

/// FJ12-2 input: the target screen's runtime state check is not read; the measured run showed the bubble, so it passes.
const BUBBLE_TARGET_STATE_OK: bool = true;

/// E R31 for a career profile: the route a loaded save takes. Called by the save loader's career entry (none in ots yet).
#[allow(dead_code)]
pub fn load_route_of(flags: u32, profile: &std::path::Path) -> LoadRoute {
    let p = wts_save::profile::Profile::open(profile).ok();
    events::load_route(flags, p.as_ref().is_some_and(|p| !p.company_name.is_empty()), p.as_ref().is_some_and(|p| !p.logo.is_empty()))
}

fn new_desktop(f: &mut Flow, first: bool) -> Desktop {
    run_special_events(f); // E R27: the special events refresh the list before the desktop is built
    let top = format!("{} / Level {}", profile_name(f), f.level);
    let bit3 = f.flags & access::FLAG_FIRST_JOB_PAST != 0;
    // C 2.7: building the desktop's vehicle-mode bar adds the two mode locks (36 to 38 with bit 3 clear); ots has no bus or car mode.
    f.access.desktop_built(bit3, false, false);
    let mut d = Desktop::new(f.access.saved().to_vec(), first, VEHICLE.load(Ordering::Relaxed), crate::fly::play::econ_hook::minute(), bit3, top);
    // desktop-jobs-complete.md R6: the profile's part of the top bar (name, face, company name and logo).
    if let Some(p) = f.profile.as_deref().and_then(|dir| wts_save::profile::Profile::open(dir).ok()) {
        (d.top_values.name, d.top_values.face, d.top_values.company, d.top_values.logo) = (p.name, p.face, p.company_name, p.logo);
    }
    d
}

fn intro_done(f: &mut Flow) {
    // R29 phase 1: bit 5, the two managers unlocked.
    f.flags |= newgame::FLAG_BRANDING_DONE;
    f.access.garage_intro_done();
    let open = !f.access.saved().iter().any(|s| s == "screen.garageman" || s == "screen.driverman");
    // R30 after-intro event: bits 3 and 5, name and logo set -> home screen (not built in ots), bit 6.
    f.flags |= newgame::FLAG_AFTER_INTRO;
    println!("career: garage intro done: flags {} (bits 5 and 6 set), Garage and Driver Managers unlocked: {open}; the career desktop opens", f.flags);
    f.from_world = false;
    let d = new_desktop(f, true);
    go(f, Phase::Desktop(Box::new(d)));
}

/// `--career-auto` on the desktop: pictures of the desktop, the Jobs panel and the Quick Job list, row 1 selected, then Take Job.
fn desktop_script(d: &mut Desktop, t: f64, step: u32, next: &mut u32, out: menu_desktop::Out) -> menu_desktop::Out {
    if AFTER_TAKE.load(Ordering::Relaxed) >= 2 {
        // The desktop again, from driving: the System category (menus-and-autosave.md 3).
        match step {
            0 if t > 1.5 => {
                d.open_category("quit");
                *next = 1;
            }
            1 if t > 2.5 => {
                ask_shot("career-15-system.png");
                AFTER_TAKE.store(3, Ordering::Relaxed);
                *next = 2;
            }
            _ => {}
        }
        return out;
    }
    match step {
        0 if t > 1.5 => {
            ask_shot("career-10-desktop.png");
            *next = 1;
        }
        1 if t > 2.5 => {
            d.dismiss_box();
            d.open_category("jobs");
            *next = 2;
        }
        2 if t > 3.5 => {
            ask_shot("career-11-jobs.png");
            *next = 3;
        }
        3 if t > 4.5 => {
            d.open_quick_job();
            *next = 4;
        }
        4 if !d.quick.offers().is_empty() || t > 150.0 => {
            ask_shot("career-12-quickjob.png");
            *next = 5;
        }
        5 => {
            d.quick.select(0);
            *next = 6;
        }
        6 => {
            ask_shot("career-13-row.png");
            *next = 7;
        }
        7 => {
            println!("career: desktop script: Take Job on row 1");
            *next = 8;
            return d.take_selected();
        }
        _ => {}
    }
    out
}

/// One frame: opens, draws and drives the flow's screens. `streamed`: the world around the camera is drawn.
pub fn frame(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, window: (u32, u32), streamed: bool) {
    if !WANT.load(Ordering::Relaxed) {
        return;
    }
    let Ok(mut state) = STATE.lock() else { return };
    let Some(f) = state.as_mut() else { return };
    if matches!(f.phase, Phase::Driving | Phase::Done) && crate::ui::route::job_generation() != f.card_gen {
        f.card_gen = crate::ui::route::job_generation();
        if let Some(c) = crate::ui::route::job() {
            f.card = Some(c);
        }
    }
    let pending = if matches!(f.phase, Phase::Driving | Phase::Done) {
        PENDING.lock().ok().and_then(|mut p| p.take())
    } else {
        None
    };
    if let Some(b) = pending {
        let levels = b.levels;
        let screen = continue_on_results_failure(
            open_results(vfs, o, r, f, b),
            levels,
            |levels| {
                discard_input();
                results_continue(vfs, o, r, f, levels);
            },
        );
        if let Some(p) = screen {
            go(f, p);
            if PLAYCHECK.load(Ordering::Relaxed) {
                println!("playcheck: results {}", f.deliveries);
            }
            ask_shot(&if f.deliveries <= 1 { "career-1-results.png".to_string() } else { format!("career-1-results-{}.png", f.deliveries) });
        } else {
            ACTIVE.store(!matches!(f.phase, Phase::Driving | Phase::Done), Ordering::Relaxed);
            return;
        }
    }
    if matches!(f.phase, Phase::Done) && RELOAD.load(Ordering::Relaxed) && RELOAD_FRAMES.fetch_add(1, Ordering::Relaxed) >= 60 && RELOAD.swap(false, Ordering::Relaxed) {
        // A loaded career (desktop-jobs-complete.md 0.1): Company Branding first when the profile lacks a logo (firstjob-complete E R31), else the desktop.
        f.level = crate::fly::play::econ_hook::level_bar().map_or(0, |b| b.0);
        println!("career: loaded career: flags {} locked {} router {:?}", f.flags, f.access.saved().len(), router(f));
        if PLAYCHECK.load(Ordering::Relaxed) {
            println!("playcheck: reload opens {}", if matches!(router(f), Start::CompanyBranding) { "branding" } else { "desktop" });
        }
        match router(f) {
            Start::CompanyBranding => match Branding::new(vfs, o, r, &profile_name(f)) {
                Ok(b) => go(f, Phase::Branding(Box::new(b))),
                Err(e) => eprintln!("career: Company Branding: {e:#}"),
            },
            _ => WANT_DESKTOP.store(true, Ordering::Relaxed),
        }
    }
    if WANT_DESKTOP.swap(false, Ordering::Relaxed) && matches!(f.phase, Phase::Done) {
        f.from_world = true;
        let d = new_desktop(f, false);
        if PLAYCHECK.load(Ordering::Relaxed) {
            println!("playcheck: desktop opened");
        }
        go(f, Phase::Desktop(Box::new(d)));
    }
    let (cursor, click, keys, text) = {
        let Ok(mut i) = INPUT.lock() else { return };
        (i.cursor, std::mem::take(&mut i.click), std::mem::take(&mut i.keys), std::mem::take(&mut i.text))
    };
    let auto = AUTO.load(Ordering::Relaxed);
    let t = f.since.elapsed().as_secs_f64();
    let enter = keys.iter().any(|k| matches!(k, KeyCode::Enter | KeyCode::NumpadEnter));
    let black = pose(f).map_or(0.0, |p| p.black);
    let step = f.step;
    let mut next_step = step;
    let mut then = Then::Stay;
    if matches!(f.phase, Phase::Desktop(_)) {
        // desktop-jobs-complete.md R2: the desktop and Quick Job stand alone; the world HUD (dash, map, job card, boxes) is not drawn under them.
        o.begin(window.0 as f32, window.1 as f32);
    }
    match &mut f.phase {
        Phase::Done if auto && AFTER_TAKE.load(Ordering::Relaxed) == 1 => {
            // The scripted run: a picture in the company truck (R26), then Escape's desktop from driving (R12) for the System rows.
            if step == 0 && t > 4.0 {
                ask_shot("career-14-company-truck.png");
                next_step = 1;
            } else if step == 1 && t > 6.0 {
                println!("career: desktop script: Escape while driving");
                AFTER_TAKE.store(2, Ordering::Relaxed);
                WANT_DESKTOP.store(true, Ordering::Relaxed);
                next_step = 2;
            }
        }
        Phase::Driving | Phase::Done => {}
        Phase::Results(res, b) => {
            res.draw(o, window, Some(Action::Continue));
            // Escape presses Continue (desktop-jobs-complete.md R16, 2.7).
            let escape = keys.contains(&KeyCode::Escape) && Results::escape_action() == Action::Continue;
            let pressed = (click && res.action_at(window, cursor) == Some(Action::Continue)) || enter || escape || (auto && t > 2.0);
            if pressed {
                then = Then::ResultsContinue(b.levels);
            }
        }
        Phase::Branding(b) => {
            for k in &keys {
                match k {
                    KeyCode::Backspace => b.backspace(),
                    KeyCode::Escape => b.escape(),
                    _ => {}
                }
            }
            b.type_text(&text);
            let mut event = menu_branding::Event::None;
            if click {
                event = b.click(window, cursor);
            } else if enter {
                event = b.confirm();
            }
            // The scripted clicks: Confirm with nothing (the logo warning), close it, a logo, a padded name, Confirm.
            if auto && t > 1.5 + f64::from(step) {
                match step {
                    0 => ask_shot("career-2-branding.png"),
                    1 => event = b.confirm(),
                    2 => ask_shot("career-3-branding-warning.png"),
                    3 => b.escape(),
                    4 => {
                        b.pick(0);
                        while !b.name.is_empty() {
                            b.backspace();
                        }
                        b.type_text(" Open Freight ");
                    }
                    5 => ask_shot("career-4-branding-filled.png"),
                    _ => event = b.confirm(),
                }
                next_step = step + 1;
            }
            b.draw(o, window);
            if let menu_branding::Event::Done { name, logo } = event {
                then = Then::Branded(name, logo);
            }
        }
        Phase::Loading => {
            let (w, h) = (window.0 as f32, window.1 as f32);
            o.rect(0.0, 0.0, w, h, [0, 0, 0, 255]);
            o.text(0, w * 0.5 - 40.0, h * 0.5, [200, 200, 200, 255], "Loading");
            let garage = GARAGE.lock().ok().and_then(|g| *g);
            if step == 0 && t > 0.5 {
                ask_shot("career-5-loading.png");
                next_step = 1;
            }
            // The world is drawn about the garage (the camera is there already), or the lookup failed.
            let ready = match garage {
                Some(Some(_)) => streamed && t > 1.0,
                Some(None) => true,
                None => false,
            };
            if ready {
                then = match GarageIntro::new(vfs, o, r) {
                    Ok(g) => Then::Go(Phase::Intro(Box::new(g))),
                    Err(e) => {
                        eprintln!("career: garage intro box: {e:#}");
                        Then::IntroDone
                    }
                };
            }
        }
        Phase::Desktop(d) => {
            // desktop-jobs-complete.md R6 (menus-and-autosave.md 5): stock's top bar, made once, its values each frame (rebuilt on change).
            if d.topbar.is_none() {
                d.topbar = crate::ui::desktop_topbar::TopBar::new(vfs, o, r).map_err(|e| eprintln!("career: desktop top bar: {e:#}")).ok();
            }
            let (level, bar) = crate::fly::play::econ_hook::level_bar().unwrap_or((f.level, 0.0));
            (d.top_values.level, d.top_values.bar, d.top_values.bank, d.top_values.minute) = (level, bar, crate::ui::status::balance(), crate::fly::play::econ_hook::minute());
            if let Some(t) = d.topbar.as_mut() {
                t.update(vfs, o, r, &d.top_values);
            }
            let input = menu_desktop::Input { cursor, click, escape: keys.contains(&KeyCode::Escape), enter };
            let mut out = d.frame(o, window, input);
            real_estate_tick(&mut f.real_estate_left, &mut f.access, frame_seconds());
            if let Some(nf) = d.job_bubble(f.flags, f.deliveries, crate::ui::route::job().is_some(), BUBBLE_TARGET_STATE_OK) {
                println!("career: desktop bubble desktop_tut_job shown: flags {} -> {nf}", f.flags);
                f.flags = nf;
            }
            if auto {
                out = desktop_script(d, t, step, &mut next_step, out);
            }
            if let Some(ok) = menu_quick_job::take_answer() {
                println!("career: desktop: Quick Job take answered {ok}");
                if ok {
                    // desktop-jobs-complete.md R25-R26: the world makes the company truck at the trailer; the desktop closes when it stands.
                    VEHICLE.store(true, Ordering::Relaxed);
                    f.placing = Some(Instant::now());
                } else if auto && (8..13).contains(&step) {
                    // The scripted run: the stock refusal (a vehicle in the trailer box) leaves the offer listed; try the next row.
                    d.dismiss_box();
                    d.quick.select((step - 7) as usize);
                    next_step = step + 1;
                    out = d.take_selected();
                } else {
                    out = d.taken(ok);
                }
            }
            if f.placing.is_some() && crate::fly::play::job_menu::company_building() {
                // R25-R26: the desktop stays up while the company truck is built off the main thread; the
                // safety close below counts only from the end of the build, so it never drops the swap.
                f.placing = Some(Instant::now());
            }
            if let Some(since) = f.placing
                && (crate::fly::play::job_menu::career_placed() || since.elapsed().as_secs_f64() > 12.0)
            {
                // The truck stands: the desktop closes now. desktop-jobs-complete R26, correction 12-10 (ocv-dkw): the take
                // is one pass with no wait for sectors, so the world about the truck is drawn on the next frame and streams on.
                println!("career: desktop: the truck stands coupled at the pick-up after {:.1} s", since.elapsed().as_secs_f64());
                f.placing = None;
                out = d.taken(true);
            }
            match out {
                menu_desktop::Out::None => {}
                menu_desktop::Out::Take(id) => {
                    println!("career: desktop: Take Job, offer {id}");
                    menu_quick_job::request_take(id);
                }
                menu_desktop::Out::Save => {
                    println!("career: desktop: System Save Game");
                    crate::controls::inject(crate::controls::Act::QuickSave); // TODO(menus-and-autosave.md 3 item 10): the SAVE GAME slot list
                }
                menu_desktop::Out::Leave(yes) => {
                    println!("career: desktop: System {yes:?} confirmed; the exit writes the autosave");
                    crate::controls::inject(crate::controls::Act::Quit);
                }
                menu_desktop::Out::Close => {
                    println!("career: desktop: closed, driving (vehicle {})", d.has_vehicle);
                    if auto && step >= 8 && AFTER_TAKE.load(Ordering::Relaxed) == 0 {
                        AFTER_TAKE.store(1, Ordering::Relaxed);
                    }
                    f.placing = None;
                    then = Then::Go(Phase::Done);
                }
            }
        }
        Phase::Intro(g) => {
            g.tick(t);
            let mut end = false;
            if click {
                end |= g.click(window, cursor, t);
            }
            if enter {
                end |= g.cont(t);
            }
            // The scripted run: pictures at the first and second text, then Continue once a second; a picture of
            // the last text before the Continue that ends the box.
            let due = match step {
                0 => 4.0,
                1 => 9.0,
                s => 9.0 + f64::from(s),
            };
            if auto && t > due {
                match step {
                    0 => ask_shot("career-6-intro-1.png"),
                    1 => ask_shot("career-7-intro-2.png"),
                    _ if g.messages.at + 1 == menu_garage_intro::TEXTS.len() && !f.marked => {
                        ask_shot("career-8-intro-last.png");
                        f.marked = true;
                    }
                    _ => end |= g.cont(t),
                }
                next_step = step + 1;
            }
            g.draw(o, window, t, black);
            if end {
                then = Then::IntroDone;
            }
        }
    }
    f.step = next_step;
    match then {
        Then::Stay => {}
        Then::ResultsContinue(levels) => results_continue(vfs, o, r, f, levels),
        Then::Branded(name, logo) => branding_done(f, &name, &logo),
        Then::Go(p) => go(f, p),
        Then::IntroDone => {
            intro_done(f);
            ask_shot("career-9-after.png");
        }
    }
    ACTIVE.store(!matches!(f.phase, Phase::Driving | Phase::Done), Ordering::Relaxed);
}

/// What a frame's input asks of the flow, done after the screen is drawn.
enum Then {
    Stay,
    ResultsContinue((u32, u32)),
    Branded(String, String),
    Go(Phase),
    IntroDone,
}

fn pose(f: &Flow) -> Option<menu_garage_intro::Pose> {
    match f.phase {
        Phase::Intro(_) => menu_garage_intro::pose(&f.shots, f.since.elapsed().as_secs_f64()),
        // While loading, the first shot's start: the world streams about where the cutscene begins.
        Phase::Loading => menu_garage_intro::pose(&f.shots, 0.0),
        Phase::Desktop(_) if f.from_world => None,
        Phase::Desktop(_) => menu_garage_intro::pose(&f.shots, 2.0).map(|p| menu_garage_intro::Pose { black: 0.0, ..p }),
        _ => None,
    }
}

/// The cutscene camera about the HQ garage (loading and intro), in map coordinates.
pub fn camera() -> Option<wts_render::Camera> {
    if !active() {
        return None;
    }
    let (at, rot) = GARAGE.lock().ok().and_then(|g| *g)??;
    let p = pose(STATE.lock().ok()?.as_ref()?)?;
    Some(world_camera(at, rot, p))
}

/// Garage-local pose to a world camera: rotated by the item node's rotation (scalar first), moved to its place.
pub fn world_camera(at: [f64; 3], rot: [f32; 4], p: menu_garage_intro::Pose) -> wts_render::Camera {
    let q = Quat::from_xyzw(rot[1], rot[2], rot[3], rot[0]).normalize();
    let to_world = |v: [f32; 3]| DVec3::from(at) + (q * Vec3::from(v)).as_dvec3();
    let (eye, aim) = (to_world(p.position), to_world(p.aim));
    let d = (aim - eye).normalize_or(DVec3::NEG_Z);
    let yaw = d.x.atan2(-d.z).to_degrees();
    let pitch = (-d.y).clamp(-1.0, 1.0).asin().to_degrees();
    wts_render::Camera { position: eye.to_array(), yaw, pitch, fov_y: p.fov, near: 0.2, roll: 0.0 }
}

/// A key while a flow screen is up (the caller then keeps it from the truck).
pub fn key(event: &KeyEvent) {
    if event.state != ElementState::Pressed {
        return;
    }
    let Ok(mut i) = INPUT.lock() else { return };
    if let PhysicalKey::Code(k) = event.physical_key {
        i.keys.push(k);
        if matches!(k, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Backspace | KeyCode::Escape) {
            return;
        }
    }
    if let Some(t) = &event.text {
        i.text.push_str(t);
    }
}

/// The mouse.
pub fn event(e: &WindowEvent) {
    if !active() {
        return;
    }
    let Ok(mut p) = INPUT.lock() else { return };
    match e {
        WindowEvent::CursorMoved { position, .. } => p.cursor = [position.x as f32, position.y as f32],
        WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => p.click = true,
        _ => {}
    }
}

/// The first job's truck of a Truck Preference pick (`/def/vehicle/truck_desktop/<stem>.sii`, spec 9.8 gap 1):
/// the truck folder its accessories name (`/def/vehicle/truck/<truck>/...`) and the file to pass as the preset.
pub fn desktop_truck(vfs: &Vfs, stem: &str) -> Option<(String, String)> {
    let file = format!("def/vehicle/truck_desktop/{stem}.sii");
    let text = String::from_utf8_lossy(&vfs.read(&file).ok()?).into_owned();
    let truck = truck_of(&text)?;
    Some((truck, file))
}

/// The truck folder named by the first `data_path` under `/def/vehicle/truck/`.
pub fn truck_of(text: &str) -> Option<String> {
    text.lines().filter_map(|l| l.trim().strip_prefix("data_path:")).find_map(|v| {
        let v = v.trim().trim_matches('"');
        let rest = v.trim_start_matches('/').strip_prefix("def/vehicle/truck/")?;
        rest.split('/').next().filter(|s| !s.is_empty()).map(str::to_string)
    })
}


#[cfg(test)]
mod tests {
    #[test]
    fn branding_keeps_an_existing_company_name() {
        assert_eq!(super::branding_prefill("Acme Haul", "Dana"), "Acme Haul");
        assert_eq!(super::branding_prefill("  ", "Dana"), "Dana");
    }

    /// A second job taken at game minute 900 and delivered at 960 took 60 min, not 360 (the career start is not its start_time).
    #[test]
    fn time_taken_counts_from_the_jobs_own_take() {
        assert_eq!(super::minutes_taken(960, Some(900)), 60);
        assert_eq!(super::minutes_taken(1741 + 600, None), 1741);
    }

    use super::*;

    #[test]
    fn results_screen_failure_continues_with_original_levels_and_drops_stale_actions() {
        let levels = (2, 5);
        let mut callback_count = 0;
        let mut continued_levels = None;
        let screen = continue_on_results_failure(None::<()>, levels, |carried| {
            callback_count += 1;
            continued_levels = Some(carried);
        });
        assert!(screen.is_none());
        assert_eq!(callback_count, 1);
        assert_eq!(continued_levels, Some(levels));

        let mut input = Input {
            cursor: [12.0, 34.0],
            click: true,
            keys: vec![KeyCode::Enter],
            text: "stale".into(),
        };
        discard_pending_actions(&mut input);
        assert!(!input.click);
        assert!(input.keys.is_empty());
        assert!(input.text.is_empty());
    }

    #[test]
    fn results_screen_success_keeps_the_normal_screen_path() {
        let mut callback_count = 0;
        assert_eq!(
            continue_on_results_failure(Some(()), (2, 5), |_| callback_count += 1),
            Some(())
        );
        assert_eq!(callback_count, 0);
    }

    /// `--career-deliver-after 20,5`: each taken job fires its own offset once, measured from its own take, never before a take.
    #[test]
    fn career_deliver_after_fires_once_per_taken_job() {
        let mut a = After { offsets: vec![20.0, 5.0], next: 0, armed: false, due: None, booked: false, taken: 0 };
        assert_eq!(after_step(&mut a, 100.0), None, "no ticket yet: nothing fires");
        a.armed = true; // job 1 taken at 100 s
        assert_eq!(after_step(&mut a, 100.0), None);
        assert_eq!(after_step(&mut a, 119.9), None);
        assert_eq!(after_step(&mut a, 120.0), Some(true));
        assert_eq!(after_step(&mut a, 121.0), None, "fires once");
        assert_eq!(after_step(&mut a, 500.0), None, "and not again with no new take");
        a.armed = true; // job 2 taken at 600 s
        assert_eq!(after_step(&mut a, 600.0), None);
        assert_eq!(after_step(&mut a, 605.0), Some(true));
        a.armed = true; // a third take has no offset: it is never booked
        assert_eq!(after_step(&mut a, 700.0), None);
        assert_eq!(after_step(&mut a, 10_000.0), None);
    }

    #[test]
    fn career_deliver_at_is_consumed_once_when_due() {
        let mut deliver_at = Some(20.0);
        assert!(!consume_deliver_at_if_due(&mut deliver_at, 19.0));
        assert_eq!(deliver_at, Some(20.0));
        assert!(consume_deliver_at_if_due(&mut deliver_at, 20.0));
        assert_eq!(deliver_at, None);
        assert!(!consume_deliver_at_if_due(&mut deliver_at, 21.0));
    }

    #[test]
    fn first_job_brand_truck_args() {
        let mut a = vec!["--first-job".to_string()];
        push_brand_truck(&mut a, "peterbilt_389");
        assert_eq!(a[1..], ["--truck", "peterbilt.389", "--truck-preset", "def/vehicle/truck_desktop/peterbilt_389.sii"]);
        let mut b = Vec::new();
        push_brand_truck(&mut b, "");
        assert!(b.is_empty());
    }

    /// C 2.4 / E 2.11 measured: 0 before the intro ends, 4 after it, 12 at Continue, 108 after the garage intro.
    #[test]
    fn saved_flags_hold_bit_2_only_after_the_intro() {
        assert_eq!(saved_flags(4, false), 0);
        assert_eq!(saved_flags(4, true), 4);
        assert_eq!(saved_flags(12, false), 12);
        assert_eq!(saved_flags(4 | 8 | 32 | 64, true), 108);
    }

    /// firstjob-complete E R6 / E 4.1: a sub-1 km drive shows 1,093 yd (clamped to 1 km).
    /// firstjob-complete E 2.3, E 4.1.
    #[test]
    fn results_distance_is_yards_below_1610_m_and_clamped_to_1_km() {
        assert_eq!(distance_text(0.3), "1,093 yd");
        assert_eq!(distance_text(1.2), "1,312 yd");
        assert_eq!(distance_text(24.0), "14.9 mi");
    }

    /// E R8: US gallons, one decimal truncated; "1.5 gal" measured on the first job; below 0.1 l nothing.
    /// firstjob-complete E 2.3.
    #[test]
    fn results_fuel_is_us_gallons_truncated_to_one_decimal() {
        assert_eq!(fuel_text(5.9, 0.0), "1.5 gal");
        assert_eq!(fuel_text(5.67, 0.0), "1.4 gal");
        assert_eq!(fuel_text(0.05, 24.0 * fuel_rate(FuelKind::Diesel, true, 0)), "11.8 gal", "fallback is litres shown as is");
        assert!((fuel_rate(FuelKind::Diesel, true, 0) - 0.4923).abs() < 1e-4);
        assert!((fuel_rate(FuelKind::Diesel, false, 6) - 0.23).abs() < 1e-9);
        assert!((fuel_rate(FuelKind::Electric, true, 0) - 1.5385).abs() < 1e-4 && fuel_rate(FuelKind::Petrol, false, 0) > 0.14);
    }

    #[test]
    fn the_desktop_file_names_the_truck_folder() {
        let text = "SiiNunit\n{\nvehicle : x.v\n{\n accessories[]: x.a\n}\naccessory_chassis_data : x.a\n{\n data_path: \"/def/vehicle/truck/volvo.vnl2014/chassis/4x2.sii\"\n}\n}";
        assert_eq!(truck_of(text).as_deref(), Some("volvo.vnl2014"));
        assert_eq!(truck_of("data_path: \"/def/vehicle/trailer/x/y.sii\""), None);
    }

    #[test]
    fn a_garage_local_pose_turns_with_the_item() {
        let p = menu_garage_intro::Pose { position: [0.0, 2.0, 10.0], aim: [0.0, 2.0, 0.0], fov: 50.0, black: 0.0 };
        // No rotation: 10 m south of the item, looking north.
        let c = world_camera([100.0, 0.0, 100.0], [1.0, 0.0, 0.0, 0.0], p);
        assert_eq!(c.position, [100.0, 2.0, 110.0]);
        assert!(c.yaw.abs() < 1e-9 && c.pitch.abs() < 1e-9);
        // A quarter turn about +Y: local +Z becomes +X, so the camera stands east and looks west.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let c = world_camera([0.0; 3], [h, 0.0, h, 0.0], p);
        assert!((c.position[0] - 10.0).abs() < 1e-5 && c.position[2].abs() < 1e-5);
        assert!((c.yaw + 90.0).abs() < 1e-4, "yaw {}", c.yaw);
    }

    fn test_flow(level: u32) -> Flow {
        Flow { hq: "barstow".into(), profile: None, flags: 12, access: Access::after_load(), phase: Phase::Done, since: Instant::now(), shots: Vec::new(), step: 0, marked: false, card: None, card_gen: 0, level, placing: None, from_world: false, deliveries: 1, real_estate_left: None }
    }

    /// firstjob-complete.md E R42, R43: the trailer events change the list by level; a fresh career (level 0) already holds both locks.
    #[test]
    fn e_r42_r43_trailer_events_follow_the_level() {
        let mut f = test_flow(0);
        assert!(run_special_events(&mut f).is_empty(), "both screens already locked: pending is false");
        f.access.unlock("trailer.eshop");
        assert_eq!(run_special_events(&mut f), vec![SpecialEvent::TrailerLock]);
        assert_eq!(f.access.trailer_screens_locked(), [true, true]);
        let mut g = test_flow(5);
        assert_eq!(run_special_events(&mut g), vec![SpecialEvent::TrailerUnlock]);
        assert_eq!(g.access.trailer_screens_locked(), [false, false]);
    }

    /// E R44 / R45 stay stubs: the threshold (FJ12-1) is not given and ots has no owned-truck store.
    #[test]
    fn e_r44_r45_do_not_run_without_their_inputs() {
        let mut f = test_flow(0);
        f.access.garage_intro_done();
        assert!(!run_special_events(&mut f).contains(&SpecialEvent::RealEstate));
        assert!(!run_special_events(&mut f).contains(&SpecialEvent::TruckManager));
        assert!(f.access.is_locked("screen.real_estate") && f.access.is_locked("screen.truckman"));
    }

    /// E R44: the countdown unlocks `screen.real_estate` once it reaches 0.
    #[test]
    fn e_r44_countdown_unlocks_real_estate() {
        let mut a = Access::after_load();
        let mut left = Some(1.0);
        real_estate_tick(&mut left, &mut a, 0.4);
        assert!(a.is_locked("screen.real_estate") && left.is_some());
        real_estate_tick(&mut left, &mut a, 0.7);
        assert!(!a.is_locked("screen.real_estate") && left.is_none());
    }

    /// E R31: no profile means no name and logo.
    #[test]
    fn e_r31_loaded_route() {
        let none = std::path::Path::new("A:/no-such-profile-dir");
        assert_eq!(load_route_of(12, none), LoadRoute::Branding);
        assert_eq!(load_route_of(44, none), LoadRoute::HomeScreen);
        assert_eq!(load_route_of(4, none), LoadRoute::Resume);
    }
}
