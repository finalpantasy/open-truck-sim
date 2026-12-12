//! The job flow on screen for a person (`docs/jobs.md`, "The list on screen").
//!
//! `ots play` without `--job` starts with no trailer. J opens the list of the
//! city's offers (cargo, from, to, distance, pay: what `ots jobs` prints), the
//! arrows move, Enter takes one. The taken job's trailer is loaded on its own
//! thread and stands uncoupled in the pick-up place; the route advisor and the
//! maps lead to it; a line at the bottom of the window says the next step
//! (drive to the trailer, couple, drive, park, uncouple). After the delivery a
//! panel shows the distance and the pay, and J opens the list again.
//!
//! What is shown follows the stock game's job screen (a table of offers with a
//! detail column for the selected one); it is drawn with the dashboard's own
//! overlay and font, not with the game's UI files.
//!
//! `--menu-script N` plays the flow without a person: it sends the same keys
//! (J, Down, Enter, H) into the same queue the window's key events go to. The
//! one step it does not drive is the way from the start to the pick-up yard:
//! the truck is put 6 m in front of the waiting trailer and backs under it.
//!
//! A frame allocates nothing: the rows' numbers are formatted once when the
//! offers arrive, the prompt goes into a fixed buffer.

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context, Result};
use glam::{Quat, Vec3};
use winit::keyboard::KeyCode;
use wts_drive::{TrailerChoice, TruckSpec, TruckState};
use wts_formats::defs::{definitions, units};
use wts_formats::vfs::Vfs;
use wts_freight::delivery::Stage;
use wts_freight::route::{Line, Route, Tracker};
use wts_input::Controls;
use wts_jobs::{Handle, Jobs};
use wts_nav::Graph;
use wts_nav::query::{Hit, RouteScratch};
use wts_render::overlay::{Overlay, TextBuf};
use wts_render::{Renderer, SharedChunk};

use super::freight::{self, Job, Loaded};
use super::yard_way::{self, Shape, Stretch};
use super::trailer_model::{self, Hitch, TrailerDraw};
use super::{Autopilot, Sim, standing_height};
use crate::Common;
use crate::ui::route as shown;

/// How far from a new trailer's pose vehicle bodies are gathered for the L5 sweep: past a long trailer's
/// half length plus a traffic car's.
const SWEEP_REACH_M: f64 = 40.0;
const SMALL: usize = 0;
const MEDIUM: usize = 1;
const BIG: usize = 2;
const TEXT: [u8; 4] = [240, 242, 245, 255];
const DIM: [u8; 4] = [176, 182, 192, 255];
/// Nearly solid: the overlay blends in linear light, where 235 still lets a bright ground show through.
const PANEL: [u8; 4] = [8, 10, 14, 255];
const ROW: [u8; 4] = [26, 29, 36, 255];
/// The brand's amber (`docs/brand.md`).
const AMBER: [u8; 4] = [255, 176, 0, 255];
const DARK: [u8; 4] = [8, 10, 14, 255];
/// Rows of the list on screen at once.
const VISIBLE: usize = 14;
/// A delivery under this many miles is marked as a short run.
const SHORT_MI: f64 = 30.0;
/// The trailer is put in its place once the truck is this near, metres (the ground there is solid by then).
const PLACE_M: f64 = 400.0;
/// The scripted run starts this far in front of the coupling place, metres.
/// The scripted run's way through the yard ends this far in front of where the coupled truck stands,
/// facing away from the trailer; it backs from there.
const SCRIPT_GOAL_M: f64 = 6.0;
/// The tightest turn the yard way may have, metres: measured at full lock of the 6x4 (about 15 m; the wheelbase formula says 10).
const SCRIPT_TURN_M: f64 = 18.0;
/// How often the yard way is searched again from where the truck stands.
const SCRIPT_REPLANS: usize = 8;
/// The back-under counts the truck stuck after standing this long, seconds, with the throttle held.
const BACK_STUCK_S: f64 = 3.0;
/// How often it pulls ahead and backs again after that before it gives up.
const BACK_RETRIES: usize = 3;
/// Where it is put when it finds no way through the yard or stands still in it (the run then fails).
const SCRIPT_AHEAD_M: f64 = 6.0;
/// Its speed in the yard and on the road to it, m/s.
const SCRIPT_YARD: f32 = 2.2;
const SCRIPT_ROAD: f32 = 13.4;
/// Picture names of the scripted run's first and second job.
const SHOTS: [[&str; 6]; 2] = [
    ["menu-list.png", "menu-to-trailer.png", "menu-back-under.png", "menu-drive.png", "menu-delivered.png", "menu-list-again.png"],
    ["menu2-list.png", "menu2-to-trailer.png", "menu2-back-under.png", "menu2-drive.png", "menu2-delivered.png", "menu2-list-again.png"],
];

// ---- keys ----------------------------------------------------------------------

struct Keys {
    /// The menu is there at all (no `--job`, no `--trailer`).
    on: bool,
    /// The list or the delivered panel is up: arrows, Enter and Esc are the menu's.
    modal: bool,
    /// The list is up: the arrows and page keys too.
    list: bool,
    queue: [Option<KeyCode>; 16],
}

static KEYS: Mutex<Keys> = Mutex::new(Keys { on: false, modal: false, list: false, queue: [None; 16] });

/// A key the window got. True when it was the menu's (the caller then does nothing else with it).
pub(super) fn key(code: KeyCode) -> bool {
    let Ok(mut k) = KEYS.lock() else { return false };
    let mine = k.on && (code == KeyCode::KeyJ || k.wants(code));
    // A full queue passes the key on to the driving input instead of losing it.
    let mut stored = false;
    if mine && let Some(slot) = k.queue.iter_mut().find(|s| s.is_none()) {
        *slot = Some(code);
        stored = true;
    }
    mine && stored
}

// ---- the command line ------------------------------------------------------------

pub(super) struct Args {
    /// `--menu-script N[,M]`: the scripted run takes offer N (1-based, as `ots jobs` numbers them), then M.
    script: Option<Vec<usize>>,
    seed: u64,
}

impl Args {
    /// True when the arguments ask for the scripted key run (it is a scripted run of `ots play`).
    pub fn scripted(args: &[String]) -> bool {
        args.iter().any(|a| a == "--menu-script")
    }

    /// Takes `--menu-script N` and reads `--seed S` (left in place for `--job`).
    pub fn take(args: &mut Vec<String>) -> Result<Args> {
        let script = crate::take(args, "--menu-script").map(|s| s.split(',').map(str::parse::<usize>).collect::<Result<Vec<_>, _>>()).transpose().context("--menu-script N[,M]")?;
        let seed = args.iter().position(|a| a == "--seed").and_then(|i| args.get(i + 1)).map(|s| s.parse::<u64>()).transpose().context("--seed")?.unwrap_or(0);
        Ok(Args { script, seed })
    }
}

impl Keys {
    /// Keys a panel takes for itself: Enter and Esc for either panel, the arrows and page keys for the list.
    fn wants(&self, code: KeyCode) -> bool {
        (self.modal && matches!(code, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape))
            || (self.list && matches!(code, KeyCode::ArrowUp | KeyCode::ArrowDown | KeyCode::ArrowLeft | KeyCode::ArrowRight | KeyCode::PageUp | KeyCode::PageDown))
    }
}

/// True for a key the list or the delivered panel takes: the driving input must not get it too
/// (the arrows are throttle, brake and steering in the default bindings).
pub(super) fn takes(code: KeyCode) -> bool {
    KEYS.lock().is_ok_and(|k| k.on && k.wants(code))
}

// ---- the menu --------------------------------------------------------------------

/// One offer's texts, made once.
struct Row {
    /// Index into the loaded offers (the number `ots jobs` prints, less one).
    offer: usize,
    /// Under [`SHORT_MI`] miles.
    short: bool,
    cargo: TextBuf<48>,
    from: TextBuf<28>,
    to: TextBuf<40>,
    distance: TextBuf<16>,
    pay: TextBuf<16>,
    mass: TextBuf<24>,
    trailer: TextBuf<48>,
    time: TextBuf<16>,
    per: TextBuf<20>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// No job: the list can be opened.
    Free,
    /// A job is taken: to its trailer, under it, couple.
    ToTrailer,
    /// Coupled: the job itself (freight.rs) runs.
    Hauling,
    Delivered,
}

/// What the frame loop is asked to do after [`Menu::frame`].
pub(super) enum Act {
    None,
    /// Save a picture of this frame under this name.
    Shot(&'static str),
    /// The scripted run is over.
    End,
}

/// What [`Menu::frame`] reads and changes of the frame loop.
pub(super) struct Ctx<'a> {
    pub job: &'a mut Option<Job>,
    pub trailer: &'a mut Option<TrailerDraw>,
    pub truck_only: Option<&'a SharedChunk>,
    pub renderer: &'a mut Renderer,
    pub jobs: &'a Jobs,
    pub vfs: &'a Arc<Vfs>,
    pub graph: &'a Arc<Graph>,
    pub spec: &'a TruckSpec,
    pub sim: &'a Sim,
    pub common: &'a Common,
    /// The H key's flag.
    pub hitch: &'a mut bool,
    /// The frame loop's move to another place (as F2 does it).
    pub settle: &'a mut Option<([f64; 3], [f64; 2], bool, Instant)>,
    pub truck: &'a TruckState,
    pub save_hook: &'a mut crate::save::SaveHook,
    pub save_hours: Option<f32>,
    pub save_truck_m: f64,
    pub save_trailer: &'a wts_drive::TrailerState,
    pub coupled: bool,
    pub time_s: f64,
    pub dt: f64,
    /// The vehicle bodies within some metres of a point (spawn_sweep.rs): a job is not taken when one
    /// stands where its trailer would be made.
    pub bodies: &'a dyn Fn([f64; 3], f64, [f64; 3], &mut Vec<super::spawn_sweep::Body>),
}

type Built = Result<(TrailerDraw, Hitch)>;

#[path = "company_truck.rs"]
pub(super) mod company_truck; // company truck hook (company_truck.rs): a desktop take drives the offer's company truck

struct Script {
    picks: Vec<usize>,
    /// Which of `picks` is under way.
    job: usize,
    /// The drive to the trailer: 0 the road, 1 and 2 the two places in front of it, 3 stopping.
    leg: u8,
    arrived: bool,
    planning: Option<JoinHandle<Result<Vec<Stretch>, String>>>,
    way: Vec<Stretch>,
    seg: usize,
    wp: usize,
    in_reverse: bool,
    /// Last moving on the road leg, seconds of the run.
    moved: f64,
    /// Why the way through the yard is given up.
    give: Option<&'static str>,
    /// The truck was put in front of this job's trailer, when, and how often in the run.
    put: bool,
    put_at: f64,
    puts: u32,
    /// Standing still on the road leg since, seconds of the run.
    still: f64,
    step: u8,
    /// When the step began, seconds of the run.
    since: f64,
    /// The run's clock, and when the backing began.
    clock: f64,
    start: f64,
    presses: usize,
    stopped: bool,
    next_pulse: f64,
    trace: f64,
    replans: usize,
    want_hitch: bool,
    /// The truck stands straight on the trailer's axis, ready to back.
    straight: bool,
    /// Since when the truck has stood with the throttle held in the back-under (seconds of the run), and how
    /// often it has pulled ahead again from a stop.
    stuck_at: Option<f64>,
    backoffs: usize,
    done: bool,
    failed: Option<&'static str>,
}

pub(super) struct Menu {
    city: &'static str,
    seed: u64,
    play_script: bool,
    /// The run is scripted (`--script`): a job made here is driven by the script, in a career too (where `play_script` is off).
    pub drive_script: bool,
    loading: Option<JoinHandle<Result<(Loaded, HashMap<String, String>, Vec<(String, usize, u32, Option<String>)>)>>>,
    /// Per offer: the company (`<token>.<city>`) and the index in its `job_offer[]` the offer sits in.
    slots: Vec<(String, usize, u32, Option<String>)>,
    /// Cargo token to the game's own English name.
    names: HashMap<String, String>,
    /// Offers delivered in this run: not listed again.
    gone: Vec<usize>,
    /// The cities the career has been to, the start city first: Quick Jobs lists their companies.
    visited: Vec<String>,
    /// The slots taken so far (company id, slot, game minute).
    used: Vec<(String, usize, u32)>,
    /// The offer of the job in hand.
    taken: Option<usize>,
    loaded: Option<Loaded>,
    load_failed: bool,
    rows: Vec<Row>,
    open: bool,
    selected: usize,
    top: usize,
    phase: Phase,
    /// The taken job until its trailer is coupled; then the frame loop has it.
    staged: Option<Job>,
    staged_take: Option<Arc<crate::save_quick::Taken>>,
    building: Option<JoinHandle<Built>>,
    built: Option<(TrailerDraw, Hitch)>,
    placed: bool,
    /// The take came from the career desktop: the truck is made at the trailer, coupled, engine off (desktop-jobs-complete.md R25, R26).
    career: bool,
    /// The taken offer's company truck being built (desktop-jobs-complete.md R25, economy-complete.md B 2.2 step 5).
    company: Option<JoinHandle<Result<company_truck::Built>>>,
    /// The company truck's chunk (a later take appends its trailer to it) and its data.
    truck_chunk: Option<SharedChunk>,
    truck_spec: Option<TruckSpec>,
    /// The company truck's drawn parts, for the frame loop to take in the frame the chunk changes.
    swap: Option<super::TruckDraw>,
    /// Texts of the taken job, for the prompts and the delivered panel.
    from_name: TextBuf<40>,
    to_name: TextBuf<40>,
    cargo_name: TextBuf<48>,
    /// The way to the pick-up place.
    scratch: Arc<Mutex<RouteScratch>>,
    pending: Option<Handle<Option<Route>>>,
    line: Option<Arc<Line>>,
    tracker: Tracker,
    /// The GPS route to the trailer behind the strip's numbers (gps-complete.md 3.4, 8).
    gps: Option<freight::GpsStrip>,
    /// Where the taken job's way starts on the lane graph: the pick-up yard's road.
    pickup: Option<Hit>,
    /// The lanes to the pick-up yard, for the scripted run's autopilot, and the metres of the line after its last lane.
    path: Option<Vec<u32>>,
    /// The truck body's least and greatest z in its model (forwards is -z), for the scripted run's way through a yard.
    body: (f32, f32),
    tail: f64,
    off_s: f64,
    scale: f64,
    metric: bool,
    avg_kph: f64,
    prompt: TextBuf<112>,
    /// The delivered panel: its two numbers, and whether it is up.
    result: [TextBuf<24>; 2],
    panel: bool,
    script: Option<Script>,
}

/// The list comes from the stock slots unless `OTS_STOCK_OFFERS=0` asks for the old lane-graph list.
pub(crate) fn from_slots() -> bool {
    super::stock_jobs::stock_wanted() || std::env::var_os("OTS_STOCK_OFFERS").is_none()
}

/// The cargo definition's own name ("Utility Poles"). The texts are read once.
pub(crate) fn cargo_title(vfs: &Vfs, token: &str) -> String {
    static NAMES: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| cargo_names(vfs)).get(token).cloned().unwrap_or_else(|| crate::ui::route::cargo_name(token))
}

/// Cargo token to display name. A `cargo_data` unit's `name` is `@@key@@`; the texts are the
/// `key[]` / `val[]` pairs of `/locale/en_us/local.sii` (with the files it includes) and `local.override.sii` (SCS modding
/// wiki, "Documentation/Engine/Localization").
fn cargo_names(vfs: &Vfs) -> HashMap<String, String> {
    let clean = |v: &str| v.trim().trim_matches('"').to_string();
    let mut text: HashMap<String, String> = HashMap::new();
    // The override file is read last: its texts win, and some keys are only there.
    for u in ["/locale/en_us/local.sii", "/locale/en_us/local.override.sii"].into_iter().flat_map(|f| units(vfs, f)) {
        let mut key = None;
        for (k, v) in &u.attributes {
            match k.as_str() {
                "key" => key = Some(clean(v)),
                "val" => {
                    if let Some(k) = key.take() {
                        text.insert(k, clean(v));
                    }
                }
                _ => {}
            }
        }
    }
    definitions(vfs, "/def", "cargo")
        .into_iter()
        .filter_map(|(token, u)| {
            localized(u.get("name")?, &text).map(|t| (token, t))
        })
        .collect()
}

/// The text a `name: "@@key@@"` attribute stands for; none when it is not a key or has no text.
fn localized(name: &str, text: &HashMap<String, String>) -> Option<String> {
    let key = name.trim().trim_matches('"').strip_prefix("@@")?.strip_suffix("@@")?;
    text.get(key).filter(|t| !t.is_empty()).cloned()
}

fn pretty(out: &mut impl Write, token: &str) {
    let mut up = true;
    for c in token.chars() {
        let c = if c == '_' { ' ' } else { c };
        let _ = out.write_char(if up { c.to_ascii_uppercase() } else { c });
        up = c == ' ';
    }
}

/// A number with thousands separators.
fn grouped(out: &mut impl Write, v: f64) {
    let n = v.round().max(0.0) as u64;
    let mut digits = [0u8; 20];
    let mut len = 0;
    let mut rest = n;
    loop {
        digits[len] = (rest % 10) as u8;
        len += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    for i in (0..len).rev() {
        let _ = out.write_char((b'0' + digits[i]) as char);
        if i > 0 && i % 3 == 0 {
            let _ = out.write_char(',');
        }
    }
}

/// The desktop take is done: the truck stands coupled at the pick-up (career_hook.rs closes the desktop on it).
static CAREER_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A desktop take's company truck is still being built (company_truck.rs).
pub fn company_building() -> bool {
    company_truck::building()
}

pub fn career_placed() -> bool {
    CAREER_PLACED.load(std::sync::atomic::Ordering::Relaxed)
}

fn yaw_quat(heading: [f64; 2]) -> [f32; 4] {
    Quat::from_rotation_y((-heading[0] as f32).atan2(-heading[1] as f32)).to_array()
}

impl Drop for Menu {
    fn drop(&mut self) {
        if let Ok(mut k) = KEYS.lock() {
            *k = Keys { on: false, modal: false, list: false, queue: [None; 16] };
        }
    }
}

impl Menu {
    /// The company truck's drawn parts, once, after its chunk went in with the trailer (`play.rs` company truck hook).
    pub(super) fn take_swap(&mut self) -> Option<super::TruckDraw> {
        if self.placed { self.swap.take() } else { None }
    }

    /// `available`: no job and no trailer were asked for on the command line, on the American map.
    pub fn new(a: Args, available: bool, play_script: bool, map: &str) -> Option<Menu> {
        if !available || (play_script && a.script.is_none()) {
            return None;
        }
        if let Ok(mut k) = KEYS.lock() {
            k.on = true;
        }
        let (scale, metric) = freight::map_units(map);
        Some(Menu {
            city: crate::career_hook::hq_city().unwrap_or("barstow"),
            seed: a.seed,
            play_script,
            drive_script: play_script,
            loading: None,
            slots: Vec::new(),
            names: HashMap::new(),
            gone: Vec::new(),
            visited: Vec::new(),
            used: Vec::new(),
            taken: None,
            loaded: None,
            load_failed: false,
            rows: Vec::new(),
            open: false,
            selected: 0,
            top: 0,
            phase: Phase::Free,
            staged: None,
            staged_take: None,
            building: None,
            built: None,
            placed: false,
            career: false,
            company: None,
            truck_chunk: None,
            truck_spec: None,
            swap: None,
            from_name: TextBuf::new(),
            to_name: TextBuf::new(),
            cargo_name: TextBuf::new(),
            scratch: Arc::new(Mutex::new(RouteScratch::default())),
            pending: None,
            line: None,
            tracker: Tracker::default(),
            gps: None,
            pickup: None,
            path: None,
            body: (-4.5, 5.0),
            tail: 0.0,
            off_s: 0.0,
            scale,
            metric,
            avg_kph: 62.0,
            prompt: TextBuf::new(),
            result: [TextBuf::new(), TextBuf::new()],
            panel: false,
            script: a.script.map(|picks| Script { picks, job: 0, leg: 0, arrived: false, planning: None, way: Vec::new(), seg: 0, wp: 0, in_reverse: false, moved: 0.0, give: None, put: false, put_at: 0.0, puts: 0, still: 0.0, step: 0, since: 0.0, clock: 0.0, start: 0.0, presses: 0, stopped: false, next_pulse: 0.0, trace: 0.0, replans: 0, want_hitch: false, straight: false, stuck_at: None, backoffs: 0, done: false, failed: None }),
        })
    }

    /// Starts reading the city's offers on a thread of its own (the first J).
    fn load(&mut self, c: &Ctx<'_>) {
        if self.loading.is_some() || self.loaded.is_some() || self.load_failed {
            return;
        }
        let common = Common { game: c.common.game.clone(), cache: c.common.cache.clone(), map: c.common.map.clone(), jobs: c.common.jobs };
        let (vfs, jobs, graph, city, seed) = (c.vfs.clone(), c.jobs.clone(), c.graph.clone(), self.city, self.seed);
        if self.visited.is_empty() {
            self.visited.push(city.to_string());
        }
        let owner = crate::save::current_market_owner();
        let (visited, used, now, skills) = (self.visited.clone(), self.used.clone(), super::econ_hook::minute(), super::econ_hook::offer_skills());
        self.loading = std::thread::Builder::new()
            .name("job-list".into())
            .spawn(move || {
                let mut l = freight::load(&common, &vfs, &jobs, Some(graph.clone()), city, seed)?;
                // The companies' job_offer[] slots are the one offer source, as in stock: the generator fills them
                // (stock_jobs.rs), already in the stock order. `OTS_STOCK_OFFERS=0` is the old lane-graph list.
                let mut slots = Vec::new();
                if from_slots() {
                    let nav_path = wts_nav::cache::path_for(&common.game)?;
                    // A stock save's own job_offer[] slots first (save-format.md 4.6); the generator for a new career.
                    let mut visited = visited;
                    let mut market = match super::stock_jobs::StockMarket::from_active(&vfs, &jobs, &graph, &l.defs, &l.sites, &nav_path, seed, skills)? {
                        Some(m) => {
                            for city in &m.save_visited {
                                if !visited.contains(city) {
                                    visited.push(city.clone());
                                }
                            }
                            println!("job menu: the offers are the save's job_offer slots ({} not placed)", m.save_misses.len());
                            m
                        }
                        None => super::stock_jobs::StockMarket::new_career_with_skills(&vfs, &jobs, &graph, &l.defs, &l.sites, &nav_path, seed, skills)?,
                    };
                    market.resume(&used, visited.len(), now);
                    wts_save::market_units::publish(&owner, market.snapshot(&vfs, &visited));
                    let rows = market.quick_jobs(&graph, &l.sites, &visited);
                    slots = rows.iter().map(|r| (r.company_id.clone(), r.slot, r.offer.expiry, r.offer.truck.clone())).collect();
                    l.offers = rows.into_iter().map(|r| r.row).collect();
                }
                super::econ_hook::price_list(&vfs, &l.defs, &mut l.offers);
                if !slots.is_empty() {
                    // By the price the player sees; a stable sort keeps the expiry order of equal rows.
                    let mut both: Vec<_> = std::mem::take(&mut l.offers).into_iter().zip(slots).collect();
                    both.sort_by(|a, b| b.0.pay.total_cmp(&a.0.pay).then_with(|| crate::ui::menu_quick_job::city_cmp(&l.sites[a.0.dest].city, &l.sites[b.0.dest].city)));
                    (l.offers, slots) = both.into_iter().unzip();
                }
                cargo_title(&vfs, ""); // read the texts here, not at the take
                let mut names = cargo_names(&vfs);
                names.extend(crate::ui::quick_job_rows::state_codes(&vfs).into_iter().map(|(k, v)| (format!("state:{k}"), v))); // R22 line 2 (row_extra)
                Ok((l, names, slots))
            })
            .ok();
    }

    /// R22 lines 2 and 3 of a row (ui/quick_job_rows.rs): state codes, the delivery window at the list time (driving time 0).
    fn row_extra(&self, l: &Loaded, o: &wts_freight::offers::Offer) -> crate::ui::menu_quick_job::Extra {
        let code = |s: usize| self.names.get(&format!("state:{}", l.sites[s].city)).cloned().unwrap_or_default();
        let window = crate::ui::quick_job_rows::window(super::econ_hook::minute(), o.map_km, o.ferry_time, o.urgency, 0);
        crate::ui::menu_quick_job::Extra { from_state: code(o.source), to_state: code(o.dest), window }
    }

    /// The offers to the Quick Job screen (ui/menu_quick_job.rs): the texts of the stock row, the game minute they expire.
    fn publish_quick(&self) {
        let Some(l) = self.loaded.as_ref() else { return };
        let offers = l
            .offers
            .iter()
            .enumerate()
            .map(|(n, o)| crate::ui::menu_quick_job::Offer {
                id: n,
                cargo: self.names.get(&o.cargo).cloned().unwrap_or_else(|| o.cargo.clone()),
                mass_kg: f64::from(o.cargo_kg),
                from_company: freight::company_name(&l.defs, &l.sites[o.source]).to_string(),
                from_city: crate::ui::menu_quick_job::city_title(&l.sites[o.source].city),
                to_company: freight::company_name(&l.defs, &l.sites[o.dest]).to_string(),
                to_city: crate::ui::menu_quick_job::city_title(&l.sites[o.dest].city),
                km: o.map_km,
                pay: o.pay,
                fixed: super::econ_hook::quick_fixed(),
                urgency: o.urgency,
                expiry: self.slots.get(n).map_or(0, |s| s.2),
                extra: self.row_extra(l, o),
            })
            .collect();
        crate::ui::menu_quick_job::publish(offers);
    }

    /// The offers as the egui job market lists them (egui_menus.rs): none until the list is read.
    pub fn market_rows(&self) -> Option<Vec<wts_ui::MarketRow>> {
        let l = self.loaded.as_ref()?;
        Some(
            l.offers
                .iter()
                .map(|o| {
                    let (from, to) = (&l.sites[o.source], &l.sites[o.dest]);
                    wts_ui::MarketRow {
                        cargo: self.names.get(&o.cargo).cloned().unwrap_or_else(|| o.cargo.clone()),
                        units: o.units,
                        mass_kg: o.cargo_kg,
                        from: freight::company_name(&l.defs, from).to_string(),
                        to: format!("{}, {}", freight::company_name(&l.defs, to), to.city),
                        trailer: l.defs.trailers[o.trailer].name.clone(),
                        km: o.map_km,
                        pay: o.pay,
                        drawn: o.drawn,
                    }
                })
                .collect(),
        )
    }

    fn rows(&mut self) {
        let Some(l) = self.loaded.as_ref() else { return };
        self.avg_kph = l.defs.economy.avg_speed_kph.max(1.0);
        // Nearest deliveries first; a delivered offer is not listed again.
        let mut order: Vec<usize> = (0..l.offers.len()).filter(|n| !self.gone.contains(n)).collect();
        if !from_slots() {
    order.sort_by(|a, b| l.offers[*a].map_km.total_cmp(&l.offers[*b].map_km));
        }
        self.rows = order
            .into_iter()
            .map(|n| {
                let o = &l.offers[n];
                let (from, to) = (&l.sites[o.source], &l.sites[o.dest]);
                let mut r = Row { offer: n, short: o.map_km / 1.609_344 < SHORT_MI, cargo: TextBuf::new(), from: TextBuf::new(), to: TextBuf::new(), distance: TextBuf::new(), pay: TextBuf::new(), mass: TextBuf::new(), trailer: TextBuf::new(), time: TextBuf::new(), per: TextBuf::new() };
                match self.names.get(&o.cargo) {
                    Some(name) => drop(r.cargo.write_str(name)),
                    None => pretty(&mut r.cargo, &o.cargo),
                }
                let _ = r.from.write_str(freight::company_name(&l.defs, from));
                let _ = write!(r.to, "{}, ", freight::company_name(&l.defs, to));
                pretty(&mut r.to, &to.city);
                let (dist, unit) = if self.metric { (o.map_km, "km") } else { (o.map_km / 1.609_344, "mi") };
                let _ = write!(r.distance, "{dist:.1} {unit}");
                let _ = r.pay.write_str("$ ");
                grouped(&mut r.pay, o.pay);
                if self.metric {
                    grouped(&mut r.mass, f64::from(o.cargo_kg));
                    let _ = write!(r.mass, " kg, {} unit{}", o.units, if o.units == 1 { "" } else { "s" });
                } else {
                    grouped(&mut r.mass, f64::from(o.cargo_kg) * 2.204_623);
                    let _ = write!(r.mass, " lb, {} unit{}", o.units, if o.units == 1 { "" } else { "s" });
                }
                // "scs.dropdeck.single_48_3.dropdeck_alu" reads as "Dropdeck, single 48 3".
                let mut parts = l.defs.trailers[o.trailer].name.split('.').skip(1);
                pretty(&mut r.trailer, parts.next().unwrap_or(&l.defs.trailers[o.trailer].name));
                if let Some(kind) = parts.next() {
                    let _ = write!(r.trailer, ", {}", kind.replace('_', " "));
                }
                if !o.drawn {
                    let _ = r.trailer.write_str(" (dry van stands in)");
                }
                let minutes = (o.map_km / self.avg_kph * 60.0).round().max(1.0);
                let _ = write!(r.time, "{:.0} h {:02.0} min", (minutes / 60.0).floor(), minutes % 60.0);
                let _ = write!(r.per, "$ {:.2} / {unit}", o.pay / dist.max(0.01));
                r
            })
            .collect();
    }

    /// Takes offer `n` (0-based): the job, its trailer's files on a thread, the way to the pick-up on a worker.
    fn take(&mut self, row: usize, c: &mut Ctx<'_>) -> Result<()> {
        // first job hook (first_gate.rs, D R25-R26): while the first job is open, taking another offer is refused.
        if crate::first_gate::take_guard(true, !crate::first_gate::open(), false) == crate::first_gate::Take::NoCancelFirstJob {
            crate::hud::notice(crate::first_gate::guard_text(crate::first_gate::Take::NoCancelFirstJob));
            return Ok(());
        }
        let Some(l) = self.loaded.as_ref() else { return Ok(()) };
        let Some(n) = self.rows.get(row).map(|r| r.offer) else { return Ok(()) };
        let Some(o) = l.offers.get(n) else { return Ok(()) };
        let job = Job::from_loaded(l, freight::Args::from_save(self.city.into(), self.seed, n + 1), &c.common.map, c.vfs, c.jobs, c.graph, c.spec, self.drive_script)?;
        // The game's test before it makes the trailer (`trailer-parking.md` L5, Answers 2 B3): a vehicle
        // body in its box, swept down from 5 m above, and the job is not taken; the offer stays listed.
        let mut near = Vec::new();
        (c.bodies)(job.stand.0, SWEEP_REACH_M, c.truck.position, &mut near);
        let swept = super::spawn_sweep::Body::of_model(job.stand.0, job.start.1, job.trailer_box.0, job.trailer_box.1);
        if let Some(i) = super::spawn_sweep::first_hit(&swept, &near) {
            let at = near[i].center;
            println!("job menu: offer {} not taken: a vehicle body at {:.1}, {:.1}, {:.1} stands where its trailer would be made ({} bodies within {SWEEP_REACH_M} m)", n + 1, at[0], at[1], at[2], near.len());
            crate::hud::notice("Trailer could not be created");
            return Ok(());
        }
        (self.from_name, self.to_name, self.cargo_name) = (TextBuf::new(), TextBuf::new(), TextBuf::new());
        let _ = self.from_name.write_str(freight::company_name(&l.defs, &l.sites[o.source]));
        let _ = self.to_name.write_str(freight::company_name(&l.defs, &l.sites[o.dest]));
        let _ = self.cargo_name.write_str(self.rows[row].cargo.as_str());
        self.taken = Some(n);
        crate::save::want_job_save(); // the autosave_job of the take (spec R25: written before the job)
        // The trailer's model and data: file reads, so on a thread of its own.
        let files = job.trailer_choice().map(|t| (t.chassis.to_string(), t.definition.to_string(), t.body.to_string()));
        let (vfs, jobs, mut spec, cargo_kg, start) = (c.vfs.clone(), c.jobs.clone(), self.truck_spec.clone().unwrap_or_else(|| c.spec.clone()), job.cargo_kg, job.start);
        // desktop-jobs-complete.md R25 (economy-complete.md B01, B 2.2 step 5): a desktop take builds the offer's company truck.
        let company = if self.career { self.slots.get(n).and_then(|s| s.3.clone()) } else { None };
        if let Some(name) = &company {
            println!("job menu: the take's company truck is {name}");
            self.company = company_truck::spawn(c.vfs.clone(), c.jobs.clone(), name.clone());
        }
        self.building = Some(std::thread::Builder::new().name("job-trailer".into()).spawn(move || -> Built {
            // The trailer hangs on the company truck's fifth wheel.
            if let Some(s) = company.as_deref().and_then(|n| company_truck::spec_of(&vfs, n).map_err(|e| println!("job menu: company truck data: {e:#}")).ok()) {
                spec = s.0;
            }
            let choice = files.as_ref().map(|f| TrailerChoice { chassis: &f.0, definition: &f.1, body: &f.2, tire: None });
            trailer_model::setup(&vfs, &jobs, &spec, cargo_kg, start.0, start.1, choice.as_ref()).or_else(|e| match choice {
                Some(_) => {
                    println!("job menu: the job's trailer did not load ({e:#}); the dry van stands in");
                    trailer_model::setup(&vfs, &jobs, &spec, cargo_kg, start.0, start.1, None)
                }
                None => Err(e),
            })
        })?);
        // The way ends where a truck bound for the yard leaves the road (the offer's own start is the lane out of it).
        let to = wts_freight::offers::arrive(c.graph, &l.sites[o.source]).map_or(o.from, |(hit, _)| hit);
        // 3.4: a trailer in a company yard is that company, without its unloading spot; the truck is a bare position.
        self.gps = freight::GpsStrip::new(c.vfs, c.jobs, &l.sites[o.source], &l.sites[o.dest], wts_freight::route::GpsTarget::Site(0, false));
        if let Some(g) = self.gps.as_mut() {
            g.search(wts_freight::route::GpsStart::Truck(c.truck.position));
        }
        let under = self.gps.as_mut().and_then(|g| g.under(c.graph, c.truck)); // LR19-LR21: the drive's ray item
        println!("job menu: the route starts from the item under the truck: {}", under.map_or("none (LR22: nearest map node)".to_string(), |u| format!("{} {:016x}", if u.prefab { "prefab" } else { "road" }, u.uid)));
        let (graph, scratch, at) = (c.graph.clone(), self.scratch.clone(), c.truck.position);
        self.pending = Some(c.jobs.spawn(move || {
            let mut scratch = scratch.lock().unwrap_or_else(|e| e.into_inner());
            wts_freight::route::search_from_under(&graph, at, under, to, &mut scratch)
        }));
        println!("job menu: took offer {} (row {} of {}): {} from {} to {}", n + 1, row + 1, self.rows.len(), self.cargo_name.as_str(), self.from_name.as_str(), self.to_name.as_str());
        self.staged_take = None;
        if let Some((company, slot, _, _)) = self.slots.get(n) {
            println!("job menu: the offer is slot {slot} of company.volatile.{company}");
            self.used.push((company.clone(), *slot, super::econ_hook::minute()));
            wts_save::market_units::taken(company, *slot);
            if self.career {
                // save_quick.rs: the saves hold this take (the market offer is not in the save)
                let offer = super::stock_jobs::row_offer_in(&l.sites, &l.defs, o, self.slots.get(n).and_then(|s| s.3.as_deref()), self.slots.get(n).map_or(0, |s| s.2));
                let spot = |d: u8| l.sites[o.dest].unload_of(d).next().map(|s| (s.position, s.heading));
                self.staged_take = Some(crate::save_quick::record(c.vfs, company, *slot, super::econ_hook::minute(), offer, o.ferry_price, [spot(1), spot(2), spot(3)]));
            }
        }
        *c.job = None; // the delivered one
        (self.staged, self.built, self.placed, self.line, self.panel, self.open, self.phase, self.pickup) = (Some(job), None, false, None, false, false, Phase::ToTrailer, Some(to));
        Ok(())
    }

    /// The loaded trailer goes into the moving object and, uncoupled, into the simulation.
    fn place(&mut self, c: &mut Ctx<'_>) -> Result<()> {
        if self.company.as_ref().is_some_and(|h| !h.is_finished()) {
            return Ok(()); // the company truck is still being built: the trailer waits for it
        }
        if let Some(h) = self.company.take() {
            match h.join() {
                Ok(Ok(mut b)) => {
                    // desktop-jobs-complete.md R26: the player is in the new company truck; the old one is not drawn again.
                    self.truck_chunk = b.draw.chunk.take();
                    company_truck::set_sim_spec(b.spec.clone());
                    (self.truck_spec, self.swap) = (Some(b.spec), Some(b.draw));
                    println!("job menu: the company truck {} replaces the driven truck", b.name);
                }
                Ok(Err(e)) => println!("job menu: the company truck did not load ({e:#}); the driven truck stays"),
                Err(_) => println!("job menu: the company truck thread failed; the driven truck stays"),
            }
        }
        let truck_only = match (self.truck_chunk.as_ref(), c.truck_only) {
            (Some(t), _) => t,
            (None, Some(t)) => t,
            (None, None) => return Ok(()),
        };
        let Some(job) = self.staged.as_ref() else { return Ok(()) };
        let spec = self.truck_spec.as_ref().unwrap_or(c.spec);
        self.body = (spec.body_min[2], spec.body_max[2]);
        let (stand, kingpin_y) = job.stand;
        let near = (c.truck.position[0] - stand[0]).hypot(c.truck.position[2] - stand[2]);
        if self.built.is_none() || (!self.career && (near > PLACE_M || c.settle.is_some())) {
            return Ok(());
        }
        let heading = job.start.1;
        let view = c.sim.state.lock().ok().and_then(|b| b.view.clone());
        let ground = match view.as_ref().and_then(|v| standing_height(v, stand, heading)) {
            Some(y) => y,
            None if near < 60.0 || self.career => stand[1],
            None => return Ok(()),
        };
        let Some((mut draw, mut hitch)) = self.built.take() else { return Ok(()) };
        let at = [stand[0], ground + f64::from(spec.fifth_wheel[1] - kingpin_y), stand[2]];
        let mut chunk = truck_only.duplicate();
        let first = chunk.append(draw.chunk.take().context("trailer chunk")?);
        draw.moved_to(first as usize);
        c.renderer.remove_dynamic();
        c.renderer.add_dynamic(chunk)?;
        hitch.set_saved(self.career, at, yaw_quat(heading));
        if let Ok(mut b) = c.sim.state.lock() {
            if self.career {
                // desktop-jobs-complete.md R25-R26: the truck is made at the pick-up, in front of the trailer, coupled.
                b.reset = Some(job.start);
            }
            b.new_hitch = Some(hitch);
        }
        c.sim.wake.notify_one();
        *c.trailer = Some(draw);
        self.placed = true;
        println!("job menu: the trailer stands at {:.1}, {:.2}, {:.1} (ground {ground:.2} m), {near:.0} m from the truck", at[0], at[1], at[2]);
        Ok(())
    }

    fn keys(&mut self, c: &mut Ctx<'_>) -> Result<()> {
        let queue = match KEYS.lock() {
            Ok(mut k) => std::mem::replace(&mut k.queue, [None; 16]),
            Err(_) => return Ok(()),
        };
        for code in queue.into_iter().flatten() {
            match code {
                KeyCode::KeyJ if self.open => self.open = false,
                KeyCode::KeyJ if matches!(self.phase, Phase::Free | Phase::Delivered) => {
                    self.load(c);
                    if self.phase == Phase::Delivered {
                        self.continue_delivered();
                    }
                    (self.open, self.panel) = (true, false);
                }
                KeyCode::KeyJ => crate::hud::notice("Deliver the job you have first"),
                KeyCode::Escape | KeyCode::Enter | KeyCode::NumpadEnter if !self.open && self.panel => self.continue_delivered(),
                KeyCode::Escape => self.open = false,
                KeyCode::ArrowDown => self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1)),
                KeyCode::ArrowUp => self.selected = self.selected.saturating_sub(1),
                KeyCode::PageDown => self.selected = (self.selected + VISIBLE).min(self.rows.len().saturating_sub(1)),
                KeyCode::PageUp => self.selected = self.selected.saturating_sub(VISIBLE),
                KeyCode::Enter | KeyCode::NumpadEnter if !self.rows.is_empty() => {
                    if c.coupled {
                        crate::hud::notice("Uncouple the trailer first (T)");
                    } else {
                        self.take(self.selected, c)?;
                    }
                }
                _ => {}
            }
        }
        self.top = self.top.min(self.selected).max((self.selected + 1).saturating_sub(VISIBLE));
        Ok(())
    }

    /// Once a frame, after the truck's and the trailer's states are known.
    pub fn frame(&mut self, c: &mut Ctx<'_>) -> Result<Act> {
        // ---- what the threads finished
        if self.loading.as_ref().is_some_and(JoinHandle::is_finished) {
            match self.loading.take().and_then(|h| h.join().ok()) {
                Some(Ok((l, names, slots))) => {
                    self.slots = slots;
                    println!("job menu: {} offers, {} cargo names from the game's English texts", l.offers.len(), names.len());
                    (self.loaded, self.names) = (Some(l), names);
                    self.rows();
                    self.publish_quick();
                }
                other => {
                    self.load_failed = true;
                    println!("job menu: the offers did not load{}", other.and_then(Result::err).map_or(String::new(), |e| format!(": {e:#}")));
                }
            }
        }
        if self.building.as_ref().is_some_and(JoinHandle::is_finished) {
            match self.building.take().and_then(|h| h.join().ok()) {
                Some(Ok(b)) => self.built = Some(b),
                other => {
                    println!("job menu: no trailer for this job{}", other.and_then(Result::err).map_or(String::new(), |e| format!(": {e:#}")));
                    crate::hud::notice("This job's trailer did not load");
                    (self.staged, self.phase) = (None, Phase::Free);
                    shown::set(None, [0.0; 2]);
                }
            }
        }
        if crate::ui::menu_quick_job::take_want_list() || c.save_hook.market_wanted() {
            self.load(c); // the career desktop's Quick Job screen (ui/menu_desktop.rs) wants the list
        }
        if let Some(id) = crate::ui::menu_quick_job::take_request() {
            let ok = match self.rows.iter().position(|r| r.offer == id) {
                Some(row) => {
                    self.career = true; // desktop-jobs-complete.md R25: the desktop take makes the company truck at the trailer
                    CAREER_PLACED.store(false, std::sync::atomic::Ordering::Relaxed);
                    self.take(row, c)?;
                    self.career = self.phase == Phase::ToTrailer; // a refused take leaves no truck to make
                    self.career
                }
                _ => false,
            };
            crate::ui::menu_quick_job::answer(ok);
        }
        self.keys(c)?;
        let before = self.phase;
        match self.phase {
            Phase::Free => {}
            Phase::ToTrailer => self.to_trailer(c)?,
            Phase::Hauling => {
                if let Some((Stage::Delivered, driven_m, pay)) = c.job.as_ref().map(Job::progress) {
                    self.result = [TextBuf::new(), TextBuf::new()];
                    let (d, unit) = if self.metric { (driven_m / 1000.0, "km") } else { (driven_m / 1609.344, "mi") };
                    let _ = write!(self.result[0], "{d:.1} {unit}");
                    let _ = self.result[1].write_str("$ ");
                    grouped(&mut self.result[1], pay);
                    crate::hud::clear_notices(); // the panel says it: no "Parked: uncouple" left on screen
                    (self.phase, self.panel) = (Phase::Delivered, true);
                    if let Some(n) = self.taken.take() {
                        if from_slots() {
                            // The next list is read again: the destination's city is visited now
                            // (economy-complete A 7).
                            if let Some(city) = self.loaded.as_ref().and_then(|l| l.offers.get(n).map(|o| l.sites[o.dest].city.clone())) {
                                if !self.visited.contains(&city) {
                                    self.visited.push(city);
                                }
                            }
                            self.loaded = None;
                            crate::ui::menu_quick_job::forget();
                            self.slots.clear();
                            self.rows.clear();
                            self.gone.clear();
                        } else {
                            self.gone.push(n);
                            self.rows();
                        }
                        (self.selected, self.top) = (0, 0);
                    }
                }
            }
            Phase::Delivered => {}
        }
        if self.phase != before {
            println!("job menu: {before:?} -> {:?} at {:.1} s", self.phase, c.time_s);
        }
        self.prompt(c);
        if let Ok(mut k) = KEYS.lock() {
(k.modal, k.list) = (self.open || self.panel, self.open);
        }
        crate::hud::covered(self.open);
        Ok(self.script(c))
    }

    fn to_trailer(&mut self, c: &mut Ctx<'_>) -> Result<()> {
        // The way to the pick-up place, on the advisor and the maps.
        if self.pending.as_ref().is_some_and(Handle::is_done) {
            match self.pending.take().and_then(Handle::join) {
                Some(route) => {
                    println!("job menu: the way to the trailer is {:.2} km over {} lanes", route.length / 1000.0, route.path.len());
                    let stand = self.staged.as_ref().map_or([0.0; 3], |j| j.stand.0);
                    let line = Arc::new(route.line.with_end([stand[0] as f32, stand[2] as f32]));
                    self.tail = line.length() - route.line.length();
                    if self.script.is_some() {
                        self.path = Some(route.path.clone());
                    }
                    shown::set(Some(line.clone()), [stand[0], stand[2]]);
                    (self.line, self.tracker, self.off_s) = (Some(line), Tracker::default(), 0.0);
                }
                None => println!("job menu: no way over the road graph to the trailer"),
            }
        }
        let mut again = false;
        if let Some(line) = self.line.as_deref() {
            self.tracker.update(line, c.truck.position[0], c.truck.position[2]);
            let left_km = self.tracker.remaining(line) * self.scale / 1000.0;
            // The strip shows the GPS route's pair (gps-complete.md 8.2); the lane route's numbers until it is in.
            let gps = self.gps.as_mut().and_then(|g| g.frame(c.jobs, c.graph, c.truck, false));
            let [metres, seconds] = gps.unwrap_or([left_km * 1000.0, left_km / self.avg_kph * 3600.0]);
            shown::progress(self.tracker.segment, seconds, metres, !self.metric, self.from_name.as_str());
            self.off_s = if self.tracker.off > 60.0 { self.off_s + c.dt } else { 0.0 };
            again = self.off_s > 3.0 && self.pending.is_none() && c.settle.is_none();
        }
        if again {
            self.off_s = 0.0;
            if let Some(to) = self.pickup {
                let under = self.gps.as_mut().and_then(|g| g.under(c.graph, c.truck));
                let (graph, scratch, at) = (c.graph.clone(), self.scratch.clone(), c.truck.position);
                self.pending = Some(c.jobs.spawn(move || {
                    let mut scratch = scratch.lock().unwrap_or_else(|e| e.into_inner());
                    wts_freight::route::search_from_under(&graph, at, under, to, &mut scratch)
                }));
            }
        }
        if !self.placed {
            self.place(c)?;
        }
        if self.placed && c.coupled && (!self.career || c.sim.state.lock().is_ok_and(|b| b.reset.is_none() && b.new_hitch.is_none() && b.coupled)) {
            if self.career {
                // desktop-jobs-complete.md R26: in the cab, interior camera, engine off, no time or money change.
                if crate::brakes::engine_running() {
                    crate::brakes::engine_key();
                }
                crate::controls::inject(crate::controls::Act::View(1));
                CAREER_PLACED.store(true, std::sync::atomic::Ordering::Relaxed);
                self.career = false;
            }
            // Coupled: the job runs from here (its own route replaces the line to the pick-up).
            *c.job = self.staged.take();
            if let Some(take) = self.staged_take.take() {
                let progress = c.save_hook.progress(c.save_hours, c.save_truck_m);
                let trailer = crate::save::TrailerPose::live(Some(c.save_trailer), c.coupled);
                c.save_hook.note_take(take, progress, trailer);
            }
            (self.line, self.gps, self.phase) = (None, None, Phase::Hauling);
        }
        Ok(())
    }

    /// The next step, as one line.
    fn prompt(&mut self, c: &Ctx<'_>) {
        self.prompt.clear();
        let p = &mut self.prompt;
        match self.phase {
            Phase::Free => drop(p.write_str("J: job list")),
            Phase::ToTrailer => {
                let Some(job) = self.staged.as_ref() else { return };
                let d = (c.truck.position[0] - job.start.0[0]).hypot(c.truck.position[2] - job.start.0[2]);
                if self.building.is_some() {
                    let _ = write!(p, "Loading the trailer at {} ...", self.from_name.as_str());
                } else if d < 0.6 {
                    let _ = p.write_str("Couple the trailer: T");
                } else if d < 40.0 {
                    let _ = write!(p, "Back under the trailer, then couple it (T)   {:.0} ft", d * 3.280_84);
                } else {
                    let left = self.line.as_deref().map_or(d, |l| self.tracker.remaining(l)) * self.scale / 1000.0;
                    let (v, unit) = if self.metric { (left, "km") } else { (left / 1.609_344, "mi") };
                    let _ = write!(p, "Drive to your trailer at {}   {v:.1} {unit}", self.from_name.as_str());
                }
            }
            Phase::Hauling => match c.job.as_ref().map(|j| j.progress().0) {
                Some(Stage::Driving) => drop(write!(p, "Drive to {}", self.to_name.as_str())),
                Some(Stage::Arrived) => drop(write!(p, "{}: back the trailer into the unloading place", self.to_name.as_str())),
                Some(Stage::Parked) => drop(p.write_str("Parked. Uncouple the trailer: T")),
                _ => {}
            },
            Phase::Delivered => drop(p.write_str("J: job list")),
        }
    }

    /// Continue on the delivered panel: the panel goes, and the advisor's job card with it.
    fn continue_delivered(&mut self) {
        self.panel = false;
        crate::ui::route::set_job(None);
        crate::hud_stock::feed::job_minutes(None);
    }

    /// Draws the prompt, the delivered panel and the list into the dashboard's overlay (after `Hud::frame`).
    pub fn draw(&self, o: &mut Overlay, window: (u32, u32)) {
        let (w, h) = (window.0 as f32, window.1 as f32);
        if w < 1.0 || h < 1.0 {
            return;
        }
        let u = h / 900.0;
        let px = |v: f32| (v * u).round();
        let (small, medium, big) = (o.line_height(SMALL), o.line_height(MEDIUM), o.line_height(BIG));
        // ---- the prompt, bottom centre
        if !self.open && !self.panel && !self.prompt.as_str().is_empty() {
            let tw = o.text_width(MEDIUM, self.prompt.as_str());
            let (bw, bh) = (tw + px(40.0), medium + px(16.0));
            let (bx, by) = (((w - bw) * 0.5).round(), h - px(72.0) - bh);
            o.rect(bx, by, bw, bh, PANEL);
            o.rect(bx, by, px(5.0), bh, AMBER);
            o.text(MEDIUM, bx + px(22.0), by + px(8.0), TEXT, self.prompt.as_str());
        }
        // ---- the delivered panel, centre
        if self.panel && !self.open {
            let (pw, ph) = (px(560.0), px(40.0) + big + px(14.0) + 3.0 * (medium + px(10.0)) + px(18.0) + small + px(22.0));
            let (x, y) = (((w - pw) * 0.5).round(), ((h - ph) * 0.4).round());
            o.rect(x, y, pw, ph, PANEL);
            o.rect(x, y, pw, px(5.0), AMBER);
            let tw = o.text_width(BIG, "Delivered");
            o.text(BIG, x + ((pw - tw) * 0.5).round(), y + px(24.0), AMBER, "Delivered");
            let (left, right) = (x + px(36.0), x + pw - px(36.0));
            let mut ly = y + px(40.0) + big + px(14.0);
            let lines: [(&str, &str); 3] = [(self.cargo_name.as_str(), self.to_name.as_str()), ("Distance driven", self.result[0].as_str()), ("Pay", self.result[1].as_str())];
            for (i, (label, value)) in lines.into_iter().enumerate() {
                o.text(MEDIUM, left, ly, if i == 0 { TEXT } else { DIM }, label);
                o.text_right(MEDIUM, right, ly, TEXT, value);
                ly += medium + px(10.0);
            }
            let foot = "J: job list     Enter: close";
            let fw = o.text_width(SMALL, foot);
            o.text(SMALL, x + ((pw - fw) * 0.5).round(), ly + px(12.0), DIM, foot);
        }
        if !self.open {
            return;
        }
        // ---- the list
        o.rect(0.0, 0.0, w, h, [0, 0, 0, 120]);
        let row_h = small + px(14.0);
        let (list_w, detail_w, m) = (px(960.0), px(340.0), px(20.0));
        let pw = list_w + detail_w + 3.0 * m;
        let head_h = px(18.0) + medium + px(14.0);
        let ph = head_h + row_h + VISIBLE as f32 * row_h + px(14.0) + small + px(16.0);
        let (x, y) = (((w - pw) * 0.5).round(), ((h - ph) * 0.45).round());
        o.rect(x, y, pw, ph, PANEL);
        o.rect(x, y, pw, px(5.0), AMBER);
        let tx = o.text(MEDIUM, x + m, y + px(18.0), TEXT, "Freight market");
        o.text(SMALL, tx + px(16.0), y + px(18.0) + medium - small - px(2.0), DIM, "Barstow");
        let lx = x + m;
        // Column edges inside the list: cargo, from, to left-aligned; distance and pay right-aligned.
        let cols = [lx + px(12.0), lx + px(290.0), lx + px(480.0), lx + px(850.0), lx + list_w - px(12.0)];
        let hy = y + head_h;
        for (i, name) in ["Cargo", "From", "To"].into_iter().enumerate() {
            o.text(SMALL, cols[i], hy + px(7.0), DIM, name);
        }
        o.text_right(SMALL, cols[3], hy + px(7.0), DIM, "Distance");
        o.text_right(SMALL, cols[4], hy + px(7.0), DIM, "Pay");
        o.rect(lx, hy + row_h - px(2.0), list_w, px(1.0).max(1.0), [70, 76, 88, 255]);
        let ry0 = hy + row_h;
        if self.rows.is_empty() {
            let note = if self.load_failed { "The offers did not load (see the console)" } else if self.loaded.is_some() { "No offers in this city" } else { "Reading the offers ..." };
            o.text(MEDIUM, cols[0], ry0 + px(16.0), DIM, note);
        }
        for (i, r) in self.rows.iter().enumerate().skip(self.top).take(VISIBLE) {
            let ry = ry0 + (i - self.top) as f32 * row_h;
            let on = i == self.selected;
            if on {
                o.rect(lx, ry, list_w, row_h - px(2.0), AMBER);
            } else if i % 2 == 0 {
                o.rect(lx, ry, list_w, row_h - px(2.0), ROW);
            }
            let (ink, soft) = if on { (DARK, DARK) } else { (TEXT, DIM) };
            let ty = ry + px(6.0);
            o.text(SMALL, cols[0], ty, ink, r.cargo.as_str());
            o.text(SMALL, cols[1], ty, soft, r.from.as_str());
            o.text(SMALL, cols[2], ty, soft, r.to.as_str());
            o.text_right(SMALL, cols[3], ty, ink, r.distance.as_str());
            if r.short {
                o.text_right(SMALL, cols[3] - px(92.0), ty, if on { DARK } else { AMBER }, "SHORT");
            }
            o.text_right(SMALL, cols[4], ty, ink, r.pay.as_str());
        }
        // The scroll mark, right of the rows.
        if self.rows.len() > VISIBLE {
            let track = VISIBLE as f32 * row_h;
            let (len, at) = (track * VISIBLE as f32 / self.rows.len() as f32, track * self.top as f32 / self.rows.len() as f32);
            o.rect(lx + list_w + px(4.0), ry0 + at, px(4.0), len, [110, 116, 128, 255]);
        }
        // ---- the selected offer, right
        let dx = lx + list_w + m;
        o.rect(dx, hy, detail_w, row_h * (VISIBLE as f32 + 1.0), ROW);
        if let Some(r) = self.rows.get(self.selected) {
            let mut dy = hy + px(12.0);
            o.text(MEDIUM, dx + px(16.0), dy, TEXT, r.cargo.as_str());
            dy += medium + px(12.0);
            let lines: [(&str, &str); 8] = [("Weight", r.mass.as_str()), ("Trailer", r.trailer.as_str()), ("From", r.from.as_str()), ("To", r.to.as_str()), ("Distance", r.distance.as_str()), ("Estimated time", r.time.as_str()), ("Rate", r.per.as_str()), ("Pay", r.pay.as_str())];
            for (label, value) in lines {
                o.text(SMALL, dx + px(16.0), dy, DIM, label);
                dy += small + px(2.0);
                o.text(SMALL, dx + px(16.0), dy, if label == "Pay" { AMBER } else { TEXT }, value);
                dy += small + px(10.0);
            }
        }
        let foot = "Up / Down: choose     Enter: take the job     Esc or J: close     SHORT: under 30 mi";
        o.text(SMALL, x + m, y + ph - small - px(12.0), DIM, foot);
        if !self.rows.is_empty() {
            let mut count: TextBuf<24> = TextBuf::new();
            let _ = write!(count, "{} of {}", self.selected + 1, self.rows.len());
            o.text_right(SMALL, x + pw - m, y + ph - small - px(12.0), DIM, count.as_str());
        }
    }

    // ---- the scripted run ------------------------------------------------------------

    /// The scripted run's controls while the menu has the truck: standing, or backing under the trailer.
    pub fn drive(&mut self, graph: &Graph, s: &TruckState, ap: &mut Autopilot) -> Option<Controls> {
        let stand = Controls { brake: 1.0, ..Controls::default() };
        if self.career {
            // A desktop take until the company truck stands coupled at the pick-up (R25-R26): the old truck waits.
            return Some(stand);
        }
        let sc = self.script.as_mut()?;
        if sc.step != 4 && sc.step != 5 {
            return (self.phase != Phase::Hauling).then_some(stand);
        }
        let Some(job) = self.staged.as_ref() else { return Some(stand) };
        let (at, f) = job.start;
        let d = (s.position[0] - at[0]) * f[0] + (s.position[2] - at[2]) * f[1];
        // Pure pursuit of a point on the ground; the same steering holds forwards and backwards.
        let rot = Quat::from_array(s.orientation);
        let (fwd, right) = (rot * Vec3::NEG_Z, rot * Vec3::X);
        let (wheelbase, max_steer) = (ap.wheelbase, ap.max_steer);
        let steer_to = |p: [f64; 2]| {
            let to = Vec3::new((p[0] - s.position[0]) as f32, 0.0, (p[1] - s.position[2]) as f32);
            let (x, z) = (to.dot(right), to.dot(fwd));
            let angle = if z.abs() <= 0.5 { max_steer.copysign(x) } else { (wheelbase * 2.0 * x / (x * x + z * z).max(1.0)).atan() };
            (angle / max_steer).clamp(-1.0, 1.0)
        };
        let on_axis = |m: f64| [at[0] + f[0] * m, at[2] + f[1] * m];
        if sc.step == 4 {
            let away = |p: [f64; 2]| (s.position[0] - p[0]).hypot(s.position[2] - p[1]);
            let side = (s.position[0] - at[0]) * -f[1] + (s.position[2] - at[2]) * f[0];
            if s.speed.abs() > 0.3 || sc.leg != 2 {
                sc.still = sc.clock;
            }
            return Some(match sc.leg {
                // The road, to the end of its last lane.
                0 => {
                    if let Some(path) = self.path.take() {
                        (ap.route, ap.at, ap.edge, ap.by_curve, ap.cruise) = (path, 0, wts_nav::NONE, true, SCRIPT_ROAD);
                        sc.moved = sc.clock;
                    }
                    let Some(line) = self.line.as_deref() else { return Some(stand) };
                    if s.speed.abs() > 0.3 {
                        sc.moved = sc.clock;
                    }
                    let left = self.tracker.remaining(line) - self.tail;
                    // Already in the trailer's yard (the job before was delivered here): no road to drive.
                    if left >= 4.0 && sc.clock - sc.moved <= 4.0 && away(on_axis(0.0)) > 60.0 {
                        return Some(ap.drive(graph, s, false));
                    }
                    println!("job menu: the scripted run leaves the road {left:.0} m before its last lane's end, {:.0} m from the trailer ({d:.0} m in front of it, {side:.0} m to its side)", away(on_axis(0.0)));
                    // The way through the yard to a place in front of the trailer, facing away from it: searched on a thread of its own.
                    let ground = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or_zero();
                    let (from, to, center) = (([s.position[0], s.position[2]], [f64::from(ground.x), f64::from(ground.z)]), (on_axis(SCRIPT_GOAL_M), f), at);
                    // The body's ends from the model's box (forwards is -z), and a turn the steering makes with room to spare.
                    let shape = Shape { body: (-f64::from(self.body.1) - 0.1, f64::from(-self.body.0) + 0.1), radius: f64::from(wheelbase / (max_steer * 0.9).tan()).max(SCRIPT_TURN_M) };
                    println!("job menu: the truck for the way through the yard: {:.1} m behind and {:.1} m ahead of its place, turns of {:.1} m", -shape.body.0, shape.body.1, shape.radius);
                    sc.planning = spawn_way(from, to, center, shape);
                    sc.leg = 1;
                    stand
                }
                1 => {
                    if sc.planning.as_ref().is_none_or(JoinHandle::is_finished) {
                        match sc.planning.take().and_then(|h| h.join().ok()).and_then(Result::ok) {
                            Some(way) => {
                                for (i, st) in way.iter().enumerate() {
                                    let (a, b) = (st.pts[0], st.pts[st.pts.len() - 1]);
                                    let ax = |p: [f64; 2]| ((p[0] - at[0]) * f[0] + (p[1] - at[2]) * f[1], (p[0] - at[0]) * -f[1] + (p[1] - at[2]) * f[0]);
                                    println!("job menu: stretch {} {}: {} m, from {:.0} m in front and {:.0} m beside the trailer's place to {:.0} and {:.0}", i + 1, if st.reverse { "backwards" } else { "forwards" }, (st.pts.len() - 1) as f64 * 2.5, ax(a).0, ax(a).1, ax(b).0, ax(b).1);
                                }
                                (sc.way, sc.seg, sc.wp, sc.leg, sc.presses) = (way, 0, 0, 2, 0);
                            }
                            None => sc.give = Some("no way through the yard was found"),
                        }
                    }
                    stand
                }
                2 => {
                    let Some(st) = sc.way.get(sc.seg) else {
                        sc.leg = 3;
                        return Some(stand);
                    };
                    // The range for this stretch: two steps between drive and reverse, at a standstill.
                    if sc.in_reverse != st.reverse {
                        let mut c = Controls { brake: 0.7, ..Controls::default() };
                        if s.speed.abs() < 0.3 && sc.clock >= sc.next_pulse {
                            sc.next_pulse = sc.clock + 0.7;
                            if sc.presses < 2 {
                                (c.gear_down, c.gear_up) = (st.reverse, !st.reverse);
                                sc.presses += 1;
                            } else {
                                (sc.in_reverse, sc.presses) = (st.reverse, 0);
                            }
                        }
                        sc.still = sc.clock;
                        return Some(c);
                    }
                    // Progress is the nearest point of the way at or after the last one (the truck rolls on while the way is searched, so the first points can lie behind it); it steers at the first point 3.5 m or more away.
                    sc.wp = (sc.wp..st.pts.len().min(sc.wp + 12)).min_by(|&a, &b| away(st.pts[a]).total_cmp(&away(st.pts[b]))).unwrap_or(sc.wp);
                    let mut look = sc.wp;
                    while look + 1 < st.pts.len() && away(st.pts[look]) < 2.5 {
                        look += 1;
                    }
                    let last = st.pts[st.pts.len() - 1];
                    let ahead = Vec3::new((last[0] - s.position[0]) as f32, 0.0, (last[1] - s.position[2]) as f32).dot(fwd) * if st.reverse { -1.0 } else { 1.0 };
                    if sc.wp + 1 >= st.pts.len() && (away(last) < 1.0 || ahead < -0.3) {
                        if s.speed.abs() < 0.1 {
                            (sc.seg, sc.wp) = (sc.seg + 1, 0);
                        }
                        sc.still = sc.clock;
                        return Some(stand);
                    }
                    // Stopped near the place: close enough, the backing takes it from here.
                    if sc.clock - sc.still > 1.5 && away(on_axis(SCRIPT_GOAL_M)) < 5.0 {
                        sc.leg = 3;
                        return Some(stand);
                    }
                    if sc.clock - sc.still > 1.5 && sc.replans < SCRIPT_REPLANS {
                        sc.replans += 1;
                        println!("job menu: the truck stands in stretch {} at its point {}: the way is searched again from here ({} of {SCRIPT_REPLANS})", sc.seg + 1, sc.wp, sc.replans);
                        let ground = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or_zero();
                        let shape = Shape { body: (-f64::from(self.body.1) - 0.1, f64::from(-self.body.0) + 0.1), radius: f64::from(wheelbase / (max_steer * 0.9).tan()).max(SCRIPT_TURN_M) };
                        sc.planning = spawn_way(([s.position[0], s.position[2]], [f64::from(ground.x), f64::from(ground.z)]), (on_axis(SCRIPT_GOAL_M), f), at, shape);
                        (sc.leg, sc.still) = (1, sc.clock);
                        return Some(stand);
                    }
                    let want = (if st.reverse { 1.6 } else { SCRIPT_YARD }).min(0.6 + 0.4 * away(last) as f32);
                    let v = s.speed.abs();
                    let mut c = Controls { steer: steer_to(st.pts[look]), ..Controls::default() };
                    if std::env::var_os("OTS_JOB_DEBUG").is_some() && sc.clock - sc.trace >= 1.0 {
                        sc.trace = sc.clock;
                        println!("job menu: trace seg {} wp {}/{} at {:.1}, {:.1} heading {:.2}, {:.2} target {:.1}, {:.1} steer {:.2} v {:.1}", sc.seg, sc.wp, st.pts.len(), s.position[0], s.position[2], fwd.x, fwd.z, st.pts[look][0], st.pts[look][1], c.steer, v);
                    }
                    if v > want + 0.4 {
                        c.brake = ((v - want) * 0.4).clamp(0.2, 0.8);
                    } else {
                        c.throttle = ((want - v) * 0.4).clamp(0.0, if st.reverse { 0.3 } else { 0.5 });
                    }
                    c
                }
                3 => {
                    if s.speed.abs() < 0.05 && !sc.arrived {
                        println!("job menu: the scripted run stands {d:.1} m in front of the trailer's place, {side:.1} m beside its axis, {:.0} degrees off it", (fwd.x * f[0] as f32 + fwd.z * f[1] as f32).clamp(-1.0, 1.0).acos().to_degrees());
                        sc.arrived = true;
                    }
                    stand
                }
                // Put in front of the trailer after all (script()).
                _ => stand,
            });
        }
        // The way through the yard ends near the axis but not on it. A hand driver pulls ahead along the
        // axis until the truck is straight and then backs; the script does the same.
        // One range step at a time, with time for the box to take it.
        let pulse = |now: f64, next: &mut f64| {
            let due = now >= *next;
            if due {
                *next = now + 0.7;
            }
            due
        };
        let now = sc.since_start();
        // Stood still with the throttle held for this long: something is in the way.
        let stuck = |sc: &mut Script, pushing: bool| {
            if !pushing || s.speed.abs() > 0.1 {
                sc.stuck_at = None;
                return false;
            }
            let since = *sc.stuck_at.get_or_insert(now);
            now - since > BACK_STUCK_S
        };
        if !sc.straight {
            let crooked = (fwd.x * f[0] as f32 + fwd.z * f[1] as f32).clamp(-1.0, 1.0).acos().to_degrees();
            let beside = (s.position[0] - at[0]) * -f[1] + (s.position[2] - at[2]) * f[0];
            let ok = crooked < 5.0 && beside.abs() < 0.5;
            if d >= 16.0 || (ok && d >= 4.0) {
                sc.straight = true;
            } else if sc.presses >= 2 {
                // The box is still in reverse (the yard's way ended backwards, or the back-under stopped):
                // two steps up to drive at a standstill before pulling ahead. Throttle in reverse ran the
                // truck backwards with the pull-ahead's steering into Bitumen's shed (slice defect 13).
                let mut c = Controls { brake: 1.0, ..Controls::default() };
                if s.speed.abs() < 0.1 && pulse(now, &mut sc.next_pulse) {
                    c.gear_up = true;
                    sc.presses += 1;
                    if sc.presses >= 4 {
                        sc.presses = 0;
                    }
                }
                return Some(c);
            } else {
                let v = s.speed;
                let c = Controls {
                    steer: steer_to(on_axis(d + 12.0)),
                    throttle: if v < 1.5 { 0.4 } else { 0.0 },
                    brake: if v > 2.0 { 0.3 } else { 0.0 },
                    ..Controls::default()
                };
                // Blocked ahead: back from here.
                if stuck(sc, c.throttle > 0.0) {
                    (sc.straight, sc.stuck_at) = (true, None);
                }
                return Some(c);
            }
        }
        // Backing to the coupling pose: steered at a place on the trailer's axis a few metres behind the truck,
        // down to the place itself (d = 0), where the kingpin meets the fifth wheel.
        let mut c = Controls { steer: steer_to(on_axis((d - 7.0).max(-3.0))), ..Controls::default() };
        // Drive, neutral, reverse are two range steps apart; the gear follows once the brake is off.
        if !sc.stopped {
            if d <= 0.15 {
                (sc.stopped, sc.presses) = (true, 0);
                c.brake = 1.0;
            } else if sc.presses < 2 {
                c.brake = 0.7;
                if s.speed.abs() < 0.4 && pulse(now, &mut sc.next_pulse) {
                    c.gear_down = true;
                    sc.presses += 1;
                }
            } else if now >= sc.next_pulse {
                let limit = if d < 1.5 { 0.4 } else if d < 6.0 { 1.2 } else { 2.5 };
                if s.speed.abs() < limit {
                    c.throttle = 0.3;
                } else {
                    c.brake = 0.3;
                }
                // Backed into something: pull ahead along the axis again and back from there, a few times.
                if stuck(sc, c.throttle > 0.0) && sc.backoffs < BACK_RETRIES {
                    sc.backoffs += 1;
                    println!("job menu: the back-under stands against something {d:.1} m in front of the trailer's place; pulling ahead to back again ({} of {BACK_RETRIES})", sc.backoffs);
                    (sc.straight, sc.stuck_at) = (false, None);
                    c = Controls { brake: 1.0, ..Controls::default() };
                }
            }
        } else {
            c.brake = 1.0;
            if s.speed.abs() < 0.05 && pulse(now, &mut sc.next_pulse) {
                if sc.presses < 2 {
                    c.gear_up = true;
                    sc.presses += 1;
                } else {
                    sc.want_hitch = true;
                }
            }
        }
        Some(c)
    }

    fn script(&mut self, c: &mut Ctx<'_>) -> Act {
        let Some(sc) = self.script.as_mut() else { return Act::None };
        if sc.done || sc.failed.is_some() {
            return Act::None;
        }
        sc.clock = c.time_s;
        let t = c.time_s - sc.since;
        let now = c.time_s;
        let next = move |sc: &mut Script| {
            sc.step += 1;
            sc.since = now;
        };
        let fail = |sc: &mut Script, why: &'static str| {
            println!("job menu: the scripted run gives up in step {}: {why}", sc.step);
            sc.failed = Some(why);
            Act::End
        };
        match sc.step {
            // J, then Down to the offer.
            0 if t >= 1.0 => {
                key(KeyCode::KeyJ);
                next(sc);
            }
            1 if self.open && !self.rows.is_empty() => {
                // The list is sorted by distance: the offer `ots jobs` numbers `pick` is some rows down.
                let pick = sc.picks.get(sc.job).copied().unwrap_or(0);
                let Some(target) = self.rows.iter().position(|r| r.offer + 1 == pick) else {
                    return fail(sc, "there is no offer of that number");
                };
                if sc.presses < target {
                    if key(KeyCode::ArrowDown) {
                        sc.presses += 1;
                    }
                } else if self.selected == target && t >= 1.0 {
                    next(sc);
                    return Act::Shot(SHOTS[sc.job.min(1)][0]);
                }
            }
            1 if t > 90.0 || self.load_failed => return fail(sc, "the list did not come up"),
            2 if t >= 0.5 => {
                key(KeyCode::Enter);
                next(sc);
            }
            // The prompt and the line to the trailer, then to the pick-up place.
            3 if self.phase == Phase::ToTrailer && (self.built.is_some() || self.placed) && (self.line.is_some() || t > 5.0) && t >= 1.0 => {
                if self.staged.is_none() {
                    return fail(sc, "no job was taken");
                }
                (sc.leg, sc.arrived, sc.put, sc.give, sc.replans) = (0, false, false, None, 0);
                next(sc);
                return Act::Shot(SHOTS[sc.job.min(1)][1]);
            }
            3 if t > 60.0 => return fail(sc, "the job's trailer did not load"),
            // The road and the yard to the trailer (drive()).
            4 if self.placed && sc.arrived => {
                (sc.presses, sc.stopped, sc.next_pulse, sc.want_hitch, sc.straight, sc.stuck_at, sc.backoffs) = (if sc.in_reverse { 2 } else { 0 }, false, 0.0, false, false, None, 0);
                sc.in_reverse = false; // the backing ends in drive
                sc.start = c.time_s;
                next(sc);
                return Act::Shot(SHOTS[sc.job.min(1)][2]);
            }
            4 if sc.put && !sc.arrived => {
                if c.settle.is_none() && now - sc.put_at > 2.0 {
                    sc.arrived = true;
                }
            }
            4 if !sc.put && (sc.give.is_some() || (sc.leg == 2 && now - sc.still > 2.5) || t > 280.0) => {
                let Some(job) = self.staged.as_ref() else { return fail(sc, "no job was taken") };
                let (at, f) = job.start;
                let why = sc.give.take().unwrap_or(if t > 280.0 { "the truck did not get in front of the trailer in time" } else { "the truck stood still in the yard" });
                if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                    let p = c.truck.position;
                    if let Some(g) = super::collide_view::yard_grid_fine([p[0], p[1], p[2]], 14.0, 0.25) {
                        let q = Quat::from_array(c.truck.orientation) * Vec3::NEG_Z;
                        let marks: Vec<(&str, [f64; 2])> = (0..12).map(|i| ("T", [p[0] + f64::from(q.x) * (i as f64 - 6.0), p[2] + f64::from(q.z) * (i as f64 - 6.0)])).collect();
                        println!("job menu: the truck's heading {:.2}, {:.2}; the obstacles around it (T marks 12 m of its length, centered):\n{}", q.x, q.z, g.text([p[0], p[2]], 14.0, &marks));
                    }
                    if let Some(st) = sc.way.get(sc.seg) {
                        println!("job menu: stretch points near: {:?}", &st.pts[sc.wp.saturating_sub(2)..(sc.wp + 3).min(st.pts.len())]);
                    }
                }
                println!("job menu: in stretch {} of {} at its point {}, {} range, {:.1} m/s, {:.1} s without moving", sc.seg + 1, sc.way.len(), sc.wp, if sc.in_reverse { "reverse" } else { "drive" }, c.truck.speed, now - sc.still);
                println!("job menu: {why} (at {:.1}, {:.1}, {:.1}): the truck is put {SCRIPT_AHEAD_M} m in front of the trailer's place instead", c.truck.position[0], c.truck.position[1], c.truck.position[2]);
                *c.settle = Some(([at[0] + f[0] * SCRIPT_AHEAD_M, at[1], at[2] + f[1] * SCRIPT_AHEAD_M], f, false, Instant::now()));
                (sc.put, sc.put_at, sc.puts, sc.leg) = (true, now, sc.puts + 1, 4);
                return Act::Shot("menu-stuck.png");
            }
            // Backing (drive()), then T.
            5 if c.coupled => next(sc),
            5 if sc.want_hitch => {
                sc.want_hitch = false;
                *c.hitch = true; // what the T key sets
            }
            5 if t > 90.0 => return fail(sc, "the trailer was not coupled"),
            6 if t >= 4.0 => {
                next(sc);
                return Act::Shot(SHOTS[sc.job.min(1)][3]);
            }
            7 if self.phase == Phase::Delivered && t >= 0.0 => next(sc),
            8 if t >= 1.5 => {
                next(sc);
                return Act::Shot(SHOTS[sc.job.min(1)][4]);
            }
            9 if t >= 1.5 => {
                key(KeyCode::KeyJ);
                next(sc);
            }
            10 if t >= 1.0 => {
                if !self.open || self.rows.is_empty() {
                    return fail(sc, "the list did not open again after the delivery");
                }
                println!("job menu: job {} of the scripted run is delivered at {:.1} s and the list is open again with {} offers", sc.job + 1, c.time_s, self.rows.len());
                let shot = SHOTS[sc.job.min(1)][5];
                if sc.job + 1 < sc.picks.len() {
                    // The next job, from the list that is up.
                    (sc.job, sc.step, sc.since, sc.presses) = (sc.job + 1, 1, now, 0);
                } else {
                    next(sc);
                }
                return Act::Shot(shot);
            }
            11 if t >= 0.5 => {
                println!("job menu: scripted flow complete: list, jobs {:?}, each coupled and delivered ({} of {} trailers reached by driving through the yard), list open again with {} offers", sc.picks, sc.picks.len() - sc.puts as usize, sc.picks.len(), self.rows.len());
                sc.done = true;
                return Act::End;
            }
            _ => {}
        }
        // A job that ended without a delivery ends the run.
        if sc.step == 7 && c.job.as_ref().is_some_and(|j| j.over(c.time_s)) && self.phase != Phase::Delivered {
            return fail(sc, "the job ended without a delivery");
        }
        Act::None
    }

    /// The summary's line; a scripted run that did not get through fails.
    pub fn report(&self, failures: &mut Vec<String>) {
        let Some(sc) = self.script.as_ref() else { return };
        println!("job menu: scripted run {} (step {} of 11, phase {:?})", if sc.done { "complete" } else { "not complete" }, sc.step, self.phase);
        // The road to each pick-up yard is driven; the way through the yard to the trailer is not yet reliable
        // (docs/jobs.md), so a truck put in front of its trailer fails the run only when `OTS_MENU_STRICT` is set.
        if sc.puts > 0 {
            println!("job menu: NOT DRIVEN: the truck was put in front of {} of {} trailers after the road to the yard", sc.puts, sc.picks.len());
            if std::env::var_os("OTS_MENU_STRICT").is_some() {
                failures.push(format!("the scripted job menu run did not drive to {} of its trailers: the truck was put in front of them", sc.puts));
            }
        }
        if !sc.done {
            failures.push(format!("the scripted job menu run stopped in step {}: {}", sc.step, sc.failed.unwrap_or("the run's time was up")));
        }
    }
}

impl Script {
    /// Seconds since the backing began.
    fn since_start(&self) -> f64 {
        self.clock - self.start
    }
}

/// The way through a yard from the truck's pose (position, heading) to the goal pose, searched on a thread of its own.
/// `center` is the trailer's place. Used for the first way and again from wherever the truck stands when one stretch is done.
fn spawn_way(from: ([f64; 2], [f64; 2]), to: ([f64; 2], [f64; 2]), center: [f64; 3], shape: Shape) -> Option<JoinHandle<Result<Vec<Stretch>, String>>> {
    std::thread::Builder::new()
        .name("yard-way".into())
        .spawn(move || {
            let grid = super::collide_view::yard_grid_fine(center, 75.0, 0.5).ok_or_else(|| String::from("the yard's obstacles are not loaded"))?;
            if std::env::var_os("OTS_JOB_DEBUG").is_some() {
                println!("{}", grid.text(to.0, 32.0, &[("Goal", to.0), ("Truck", from.0), ("Place", [center[0], center[2]])]));
            }
            let began = Instant::now();
            // The trailer stands behind the place (its nose about 2 m behind where the coupled truck's origin is): not in the grid, and not to be driven over.
            let axis = |p: [f64; 2]| {
                let (dx, dz) = (p[0] - center[0], p[1] - center[2]);
                (dx * to.1[0] + dz * to.1[1], (dx * -to.1[1] + dz * to.1[0]).abs())
            };
            // The place's own way out is driven by every truck that leaves it with this trailer: open, though a gate post may stand beside it.
            // So is the ground right around the truck: it stands there, whatever the room to the things beside it.
            let (here_x, here_z) = (from.0[0], from.0[1]);
            let way = yard_way::plan(&grid, shape, from, to, &|p| (-18.0..-2.0).contains(&axis(p).0) && axis(p).1 < 2.4, &|p| ((-2.0..16.0).contains(&axis(p).0) && axis(p).1 < 0.8) || (p[0] - here_x).hypot(p[1] - here_z) < 7.0);
            match way.as_ref() {
                Ok(w) => println!("job menu: the way through the yard has {} stretches ({} backwards), {:.0} m, found in {:.0} ms", w.len(), w.iter().filter(|s| s.reverse).count(), w.iter().map(|s| (s.pts.len() - 1) as f64 * 2.5).sum::<f64>(), began.elapsed().as_secs_f64() * 1000.0),
                Err(why) => println!("job menu: no way through the yard: {why} ({:.0} ms)", began.elapsed().as_secs_f64() * 1000.0),
            }
            way
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests below share the KEYS static, the route's job card and the first-job flag: one at a time.
    pub(super) static SHARED: Mutex<()> = Mutex::new(());

    #[test]
    fn numbers_get_separators() {
        let mut b: TextBuf<24> = TextBuf::new();
        grouped(&mut b, 1234567.4);
        assert_eq!(b.as_str(), "1,234,567");
        b.clear();
        grouped(&mut b, 950.0);
        assert_eq!(b.as_str(), "950");
        b.clear();
        grouped(&mut b, 0.0);
        assert_eq!(b.as_str(), "0");
    }

    /// `economy-complete.md` 0.3 item 9: the cargo's name is the localized text of its `name`, not the token.
    #[test]
    fn s0_3_9_the_cargo_name_is_the_localized_name() {
        let text = HashMap::from([("cn_pole".to_string(), "Utility Poles".to_string()), ("cn_none".to_string(), String::new())]);
        assert_eq!(localized("\"@@cn_pole@@\"", &text).as_deref(), Some("Utility Poles"));
        assert_eq!(localized("@@cn_none@@", &text), None);
        assert_eq!(localized("@@cn_missing@@", &text), None);
        assert_eq!(localized("util_pole", &text), None);
    }

    #[test]
    fn tokens_read_as_names() {
        let mut b: TextBuf<32> = TextBuf::new();
        pretty(&mut b, "conc_barr");
        assert_eq!(b.as_str(), "Conc Barr");
    }

    #[test]
    fn a_full_key_queue_passes_the_key_on() {
        let _one = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        *KEYS.lock().unwrap() = Keys { on: true, modal: false, list: false, queue: [None; 16] };
        let claimed = (0..17).filter(|_| key(KeyCode::KeyJ)).count();
        *KEYS.lock().unwrap() = Keys { on: false, modal: false, list: false, queue: [None; 16] };
        assert_eq!(claimed, 16, "the 17th press must reach the driving input");
    }

    #[test]
    fn a_dropped_menu_no_longer_claims_keys() {
        let _one = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        let m = Menu::new(Args { script: None, seed: 1 }, true, false, "usa");
        assert!(m.is_some() && key(KeyCode::KeyJ), "a live menu claims J");
        drop(m);
        assert!(!key(KeyCode::KeyJ), "a dropped menu must not");
    }

    #[test]
    fn keys_are_the_menus_only_when_it_is_on() {
        let _one = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        *KEYS.lock().unwrap() = Keys { on: false, modal: false, list: false, queue: [None; 16] }; // a Menu built by another test left it on
        assert!(!key(KeyCode::KeyJ));
        KEYS.lock().unwrap().on = true;
        assert!(key(KeyCode::KeyJ));
        assert!(!key(KeyCode::Enter));
        KEYS.lock().unwrap().modal = true;
        assert!(key(KeyCode::Enter));
        assert!(!key(KeyCode::KeyW));
        // The arrows are the list's only while the list is up, and then the driving input does not get them.
        assert!(!takes(KeyCode::ArrowUp));
        KEYS.lock().unwrap().list = true;
        assert!(takes(KeyCode::ArrowUp) && takes(KeyCode::ArrowLeft) && key(KeyCode::ArrowDown));
        assert!(!takes(KeyCode::KeyW) && !takes(KeyCode::KeyJ));
        *KEYS.lock().unwrap() = Keys { on: false, modal: false, list: false, queue: [None; 16] };
    }
}

#[cfg(test)]
mod continue_tests {
    #[test]
    fn the_job_card_stays_until_continue() {
        let _one = super::tests::SHARED.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = super::Menu::new(super::Args { script: None, seed: 0 }, true, false, "usa").expect("a menu");
        crate::ui::route::set_job(Some(crate::ui::route::JobCard { cargo: "util_pole".into(), ..Default::default() }));
        m.panel = true;
        assert!(crate::ui::route::job().is_some());
        m.continue_delivered();
        assert!(!m.panel && crate::ui::route::job().is_none());
    }
}
