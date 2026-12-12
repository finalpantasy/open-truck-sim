//! Save and load `ots play` state behind `--save <file>` and `--load <file>` (docs/saves.md).
//!
//! Saves the truck (`name`, `position`, `orientation`, `heading`, `velocity`,
//! `angular_velocity`, `gear`, `range`, `rpm`, `engine_running`, `brake_temp`,
//! `steer`, `parking_brake`, `odometer_m`), optional trailer (`cargo_kg`,
//! `coupled`, `position`, `orientation`), clock (`hours`, `rate`), weather,
//! active freight job & destination, headlights, and camera view to JSON.
//!
//! Quick-save (`F6`) spawns a detached writer thread so the main frame thread
//! never blocks on disk I/O; steady frames do zero work and allocate nothing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use wts_drive::{Range, ResumeState, TrailerState, TruckState};

use crate::take;
#[path = "save_take.rs"]
pub mod stock_take; // a stock take from the install (save-job-take.md)
#[path = "save_history.rs"]
mod history;
pub(crate) use history::{Progress, TrailerPose};

/// On-disk save schema version.
pub const SAVE_VERSION: u32 = 2;

fn default_range() -> String {
    "D".into()
}

fn default_true() -> bool {
    true
}

/// Default path for `F6` quick-save when `--save` was not passed.
pub const DEFAULT_SAVE: &str = "run/quicksave.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveState {
    pub version: u32,
    pub map: String,
    pub truck: TruckSave,
    pub trailer: Option<TrailerSave>,
    pub clock: ClockSave,
    pub headlights: bool,
    pub view: String,
    #[serde(default)]
    pub weather: Option<String>,
    #[serde(default)]
    pub job: Option<JobSave>,
    #[serde(default)]
    pub destination: Option<DestinationSave>,
    /// A stock save's current job (not in our JSON saves; `stock_job.rs` makes the freight job).
    #[serde(skip)]
    pub stock_job: Option<StockJob>,
    /// Real seconds played since the stock save was loaded ([`SaveHook`] fills it in for stock writes).
    #[serde(skip)]
    pub real_s: f64,
    /// Map metres the trailer moved coupled since the stock save was loaded ([`SaveHook`] fills it in).
    #[serde(skip)]
    pub trailer_m: f64,
    #[serde(skip)]
    pub drive_sample: Option<DriveSample>,
}

/// A stock save's `player_job`, in the names our freight data uses.
#[derive(Debug, Clone, PartialEq)]
pub struct StockJob {
    /// Cargo name without `cargo.`.
    pub cargo: String,
    /// (company, city) of `company.volatile.<company>.<city>`.
    pub source: (String, String),
    pub target: (String, String),
    pub cargo_kg: f32,
    /// `planned_distance_km`: the distance the pay counts (economy.md `D`).
    pub planned_km: u32,
    /// `time_upper_limit` less the save's game minute: negative when late, `None` without a limit.
    pub minutes_left: Option<i64>,
    /// The save's route lists and kind (LR1, LR16): the first search after the load starts from them.
    pub gps: Option<GpsSave>,
}

fn company_city(token: &str) -> (String, String) {
    let mut parts = token.rsplit('.');
    let city = parts.next().unwrap_or_default().to_string();
    (parts.next().unwrap_or_default().to_string(), city)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TruckSave {
    pub name: String,
    pub position: [f64; 3],
    pub orientation: [f32; 4],
    pub heading: [f64; 2],
    pub velocity: [f32; 3],
    #[serde(default)]
    pub angular_velocity: [f32; 3],
    pub gear: i32,
    #[serde(default = "default_range")]
    pub range: String,
    pub rpm: f32,
    #[serde(default = "default_true")]
    pub engine_running: bool,
    #[serde(default)]
    pub brake_temp: Option<f32>,
    #[serde(default)]
    pub steer: f32,
    pub parking_brake: bool,
    pub odometer_m: f64,
}

impl TruckSave {
    /// Builds a [`ResumeState`] for [`wts_drive::Truck::restore`].
    pub fn to_resume_state(&self) -> ResumeState {
        ResumeState {
            orientation: self.orientation,
            velocity: self.velocity,
            angular_velocity: self.angular_velocity,
            gear: self.gear,
            range: parse_range(&self.range),
            rpm: self.rpm,
            stalled: !self.engine_running,
            brake_temp: self.brake_temp.unwrap_or(30.0),
            steer: self.steer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobSave {
    pub city: String,
    pub seed: u64,
    pub offer: usize,
    pub stage: String,
    pub driven_m: f64,
    /// The job in stock's terms and its trailer definition: a new career's first save writes them.
    #[serde(skip)]
    pub stock: Option<(wts_save::first::FirstJob, String)>,
    /// The route lists: what a save writes (LR7).
    #[serde(skip)]
    pub gps: Option<GpsSave>,
}


/// The route state of a save (firstjob-complete.md LR1-LR4, LR7): the route kind and the four lists.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GpsSave {
    pub kind: i32,
    pub lists: wts_freight::route::SavedLists,
}

impl GpsSave {
    /// The lists the save holds, with the words of `direction` read (a word the route state does not know drops its point).
    pub fn from_game(game: &wts_save::game::GameSave) -> Option<GpsSave> {
        use wts_freight::route::{SavedLists, Waypoint, WpDir};
        let l = game.gps_lists().ok()?;
        let map = |v: &[wts_save::game::GpsPoint]| v.iter().filter_map(|p| Some(Waypoint { pos: p.pos, dir: WpDir::parse(&p.direction)? })).collect::<Vec<_>>();
        Some(GpsSave { kind: game.route_kind(), lists: SavedLists { behind: map(&l.behind), ahead: map(&l.ahead), avoid: map(&l.avoid), history: map(&l.history) } })
    }

    /// The points a save writes for `list` (LR7: direction `any`).
    pub fn points(list: &[wts_freight::route::Waypoint]) -> Vec<wts_save::game::GpsPoint> {
        list.iter().map(|w| wts_save::game::GpsPoint::any(w.pos)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DestinationSave {
    pub name: String,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
    pub position: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrailerSave {
    pub cargo_kg: f32,
    pub coupled: bool,
    pub position: [f64; 3],
    pub orientation: [f32; 4],
    /// A stock save's trailer definition name (`scs.bottomdumper.single_45_3.horizontal`);
    /// `None` takes the stock dry van.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClockSave {
    pub hours: Option<f32>,
    pub rate: f32,
}

pub struct SaveHook {
    pub save_path: Option<PathBuf>,
    pub loaded: Option<SaveState>,
    /// Stock profile folder and slot the play started from: `F6`, the drive timer and exit also
    /// write stock-format saves into its `quicksave`, `autosave_drive_N` and `autosave` slots.
    pub stock: Option<(PathBuf, String)>,
    /// Real seconds since the last `autosave_drive` write (stock's timer, menus-and-autosave.md 4.14).
    pub drive: wts_save::rules::DriveTimer,
    /// When the save was loaded: stock writes add the real minutes since then to the career.
    pub loaded_at: std::time::Instant,
    /// One plain autosave is due when a delivery completes outside the Results Continue flow.
    delivery_save_due: bool,
    /// Map metres the trailer moved while coupled (save-delivery.md 8.1: its own odometer).
    pub trailer_m: f64,
    /// A profile with no save yet: its first `autosave` is due on the first frame (save-format.md 5.2).
    pub first_save_due: bool,
    source: Arc<StockSource>,
    history: history::History,
    new_source: bool,
}

/// Which stock slot a write goes to (menus-and-autosave.md 4): `F6` the `quicksave` slot, leaving
/// the plain `autosave` slot, the 300 s timer the next of the ten `autosave_drive` slots, a delivery the
/// plain `autosave` slot too (save-delivery.md 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StockSlot {
    Quick,
    Exit,
    Drive,
    Delivery,
    /// `autosave_job`: written when a job is taken, before the job exists (menus-and-autosave.md 4.15;
    /// save-job-take.md 6 step 2). The job menu calls it with the pre-take state.
    #[allow(dead_code)] // the job-menu lane calls it before `save_take::build`
    Job,
    /// The second `autosave_job` write, when the cargo is loaded at the pickup (save-job-take.md 12.5
    /// step 5): the job exists and the live camera is kept.
    #[allow(dead_code)] // the rules lane calls it after `load_own_trailer`
    JobLoaded,
}


impl StockSlot {
    /// The rules trigger of the write (save-format-complete.md 5): the slot family and its rotation come from `rules`.
    fn trigger(self) -> wts_save::rules::Trigger {
        use wts_save::rules::Trigger;
        match self {
            StockSlot::Quick => Trigger::QuickKey,
            StockSlot::Exit => Trigger::Quit,
            StockSlot::Drive => Trigger::DriveTimer,
            StockSlot::Delivery => Trigger::DeliveryContinue,
            StockSlot::Job | StockSlot::JobLoaded => Trigger::TakeJob,
        }
    }

    fn target(self, profile: &wts_save::profile::Profile) -> (String, &'static str) {
        let ty = self.trigger().slot_type();
        let base = ty.base().unwrap_or("autosave");
        let folder = if ty.slots() > 1 { profile.next_rotating_slot(base) } else { ty.folder(0, 0) };
        // Autosaves carry an empty name; the load list shows "- Autosave -" (4.13).
        (folder, if self == StockSlot::Quick { "OTS quick save" } else { "" })
    }
}

/// Live values that accompany the drive state across the save queue.
struct StockSaveContext {
    source: Arc<StockSource>,
    history: Arc<Vec<history::Event>>,
    first_state: Option<Arc<SaveState>>,
    balance: i64,
    money: Option<crate::fly::play::econ_hook::SaveMoney>,
    flags: Option<u32>,
    cutscene: bool,
}

impl StockSaveContext {
    fn capture(hook: &SaveHook, cutscene: bool) -> Self {
        Self {
            source: hook.source.clone(),
            history: hook.history.snapshot(),
            first_state: hook.history.first_state.clone(),
            balance: crate::ui::status::balance(),
            money: crate::fly::play::econ_hook::save_money(),
            flags: crate::career_hook::flags(),
            cutscene,
        }
    }
}

/// Captured with the truck pose, before the asynchronous slot write.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriveSample {
    pub litres: f32,
    pub tank: f32,
    pub driving: u32,
    pub break_timer: u32,
}

impl DriveSample {
    /// save-delivery 11.2, rules-complete R5F-1. Preserve absent fields in older slots.
    pub fn apply(self, game: &mut wts_save::game::GameSave) -> Result<()> {
        let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
        if self.tank > 0.0 {
            game.set_fuel(self.litres / self.tank, self.tank).map_err(err)?;
        }
        let player = game.first("player").map_err(err)?;
        game.set_number(player, "driving_time", f64::from(self.driving)).map_err(err)?;
        game.set_number(player, "time_since_mandatory_break", f64::from(self.break_timer)).map_err(err)?;
        Ok(())
    }
}

/// A session's immutable source document and whether it was a text save. A fresh session after
/// reload gets a new source, even when it uses the same profile and slot.
#[derive(Default)]
struct StockSource(Mutex<Option<(wts_save::bsii::Document, bool)>>);

impl StockSource {
    fn from_game(mut game: wts_save::game::GameSave) -> Self {
        let _ = game.fold_truck_profit_logs(); // save-delivery.md 11.1: once per load.
        let text = game.is_text();
        Self(Mutex::new(Some((game.doc, text))))
    }

    fn game(&self, profile: &wts_save::profile::Profile, slot_dir: &Path, slot: &str, first: &SaveState) -> Result<wts_save::game::GameSave> {
        use wts_save::game::GameSave;
        let mut cached = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((doc, text)) = cached.as_ref() {
            return Ok(if *text { GameSave::from_text(doc.clone()) } else { GameSave::new(doc.clone()) });
        }
        let mut game = if slot_dir.join("game.sii").is_file() {
            profile.load_game(slot).map_err(|e| anyhow::anyhow!("{e}"))?
        } else {
            first_game(profile, slot_dir, first)?
        };
        let _ = game.fold_truck_profit_logs();
        *cached = Some((game.doc.clone(), game.is_text()));
        Ok(game)
    }
}

/// The key a published market is tied to: the profile folder, so a market built for one profile is never written into another's save.
pub fn market_owner(dir: &Path) -> String {
    dir.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase()
}

static OWNER: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn set_market_owner(dir: &Path) {
    *OWNER.lock().unwrap_or_else(|e| e.into_inner()) = market_owner(dir);
}

/// The owner key the running career publishes its market under (empty without `--profile`).
pub fn current_market_owner() -> String {
    OWNER.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// `bank.money_account` and the locked screens of the install's initial save, for a new career's
/// first write ([`set_initial`]).
static INITIAL: std::sync::Mutex<Option<(i64, Vec<String>)>> = std::sync::Mutex::new(None);

pub fn set_initial(money: i64, locked_screens: Vec<String>) {
    *INITIAL.lock().unwrap_or_else(|e| e.into_inner()) = Some((money, locked_screens));
}

/// The first save of a new career, from the play state; also puts the `info.sii` beside it that
/// [`wts_save::profile::Profile::write_game`] fills in.
fn first_game(profile: &wts_save::profile::Profile, slot_dir: &Path, state: &SaveState) -> Result<wts_save::game::GameSave> {
    use wts_save::first::{self, CareerStart};
    use wts_save::game::Placement;
    let (money, locked_screens) = INITIAL.lock().unwrap_or_else(|e| e.into_inner()).clone().context("new career: no initial save values (run with --econ)")?;
    let job = state.job.as_ref().context("new career: no first job to save")?;
    let stock = job.stock.clone();
    let rig = stock.as_ref().map(|(j, def)| (def.clone(), j.cargo.clone(), j.cargo_kg));
    let place = |p: [f64; 3], r: [f32; 4]| Placement { pos: p, rot: [r[3], r[0], r[1], r[2]] };
    let start = CareerStart {
        // The first job is picked in the HQ city.
        hq_city: job.city.clone(),
        money,
        locked_screens: crate::career_hook::access().unwrap_or_else(|| crate::career_saves::locked_after_load(&locked_screens)), // C 2.7: 36 until the first desktop, then 38
        game_time: 600,
        truck: state.truck.name.clone(),
        truck_at: place(state.truck.position, state.truck.orientation),
        trailer: state.trailer.as_ref().zip(stock.as_ref()).map(|(t, (_, def))| (def.clone(), place(t.position, t.orientation), t.coupled)),
        job: stock.map(|(j, _)| j),
        // C 2.5 step 4: `driver.<face>`; `face: empty` reads as 0.
        face: wts_economy::newgame::face_index(&profile.face),
        garages: wts_save::first::GARAGE_ORDER.iter().map(|c| c.to_string()).collect(),
        driver_pool: crate::career_saves::current_pool(),
        used: crate::career_saves::current_used(),
        relations: profile.ensure_cached_stats().map_err(|e| anyhow::anyhow!("the first save needs the profile's cached_stats: {e}"))?,
    };
    std::fs::create_dir_all(slot_dir)?;
    wts_save::atomic::write_atomic(&slot_dir.join("info.sii"), first::info_text().as_bytes(), wts_save::atomic::Backup::Off)?;
    println!("save: new career \"{}\": first save", profile.name);
    // The truck's own units (first-job take: the Truck Preference file, new wear), so stock finds its engine, transmission, chassis and cabin.
    let vfs = FIRST_VFS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut fuel = None;
    let parts = vfs.clone().and_then(|vfs| {
        let brand = if profile.brand.is_empty() { state.truck.name.replacen('.', "_", 1) } else { profile.brand.clone() };
        match stock_take::first_job_truck_units(&vfs, &brand, &job.city) {
            Ok((units, rel)) => {
                fuel = stock_take::first_job_tank_liters(&vfs, &units).map(|tank| (rel, tank));
                Some(units)
            }
            Err(e) => {
                println!("save: no truck units for the first save ({e:#}); a lone data.sii accessory is written");
                None
            }
        }
    });
    let trailer_parts = FIRST_VFS.lock().unwrap_or_else(|e| e.into_inner()).clone().zip(rig).and_then(|(vfs, (def, cargo, kg))| match stock_take::first_job_trailer_units(&vfs, &def, &cargo, kg, &job.city) {
        Ok(units) => Some(units),
        Err(e) => {
            println!("save: no trailer units for the first save ({e:#}); a bare trailer is written");
            None
        }
    });
    let mut game = first::game_with_units(&start, parts.as_deref().unwrap_or(&[]), trailer_parts.as_deref().unwrap_or(&[])).map_err(|e| anyhow::anyhow!("{e}"))?;
    // The job's `last_reported_fuel` is tank x fuel at the take (firstjob-complete D 2.9 step 6): what the truck holds now.
    if let Some((rel, tank)) = fuel {
        game.set_fuel(rel, tank).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    Ok(game)
}

static FIRST_VFS: Mutex<Option<Arc<wts_formats::vfs::Vfs>>> = Mutex::new(None);

/// The game archives, for the first save's truck units.
pub fn set_vfs(vfs: Arc<wts_formats::vfs::Vfs>) {
    *FIRST_VFS.lock().unwrap_or_else(|e| e.into_inner()) = Some(vfs);
}

/// Captures and writes immediately for tests that don't use the play loop.
#[cfg(test)]
fn write_stock(dir: &Path, source_slot: &str, state: &SaveState, kind: StockSlot) -> Result<PathBuf> {
    write_stock_in(dir, source_slot, state, kind, test_context(dir, source_slot))
}

#[cfg(test)]
fn test_context(dir: &Path, source_slot: &str) -> StockSaveContext {
    use std::collections::HashMap;
    static SOURCES: Mutex<Option<HashMap<PathBuf, Arc<StockSource>>>> = Mutex::new(None);
    let mut sources = SOURCES.lock().unwrap();
    let source = sources.get_or_insert_with(HashMap::new).entry(dir.join("save").join(source_slot)).or_default().clone();
    StockSaveContext { source, history: Arc::default(), first_state: None, balance: crate::ui::status::balance(), money: None, flags: None, cutscene: false }
}

#[cfg(test)]
fn test_deliver(context: &mut StockSaveContext, state: &SaveState, result: wts_save::game::DeliveryResult) {
    let trailer = state.trailer.as_ref();
    let placement = trailer.map(|t| {
        let [x, y, z, w] = t.orientation;
        wts_save::game::Placement { pos: t.position, rot: [w, x, y, z] }
    });
    let trailer = TrailerPose { placement, coupled: trailer.is_some_and(|t| t.coupled) };
    Arc::make_mut(&mut context.history).push(history::Event::Delivery { result: Some(result), at: Progress::from_state(state), trailer, loaded_job: None });
}

/// Writes a request with its live state and cutscene status already captured by the caller.
fn write_stock_in(dir: &Path, source_slot: &str, state: &SaveState, kind: StockSlot, captured: StockSaveContext) -> Result<PathBuf> {
    use wts_save::game::Placement;
    let profile = wts_save::profile::Profile::open(dir).map_err(|e| anyhow::anyhow!("{e}"))?;
    // save-format-complete.md 5: a refused request writes no file, only a log line.
    if let Some(r) = wts_save::rules::refusal(wts_save::rules::SaveContext { profile_selected: true, economy_exists: true, cutscene_playing: captured.cutscene, bus_stop_transition: false }) {
        anyhow::bail!("save refused: {r:?}");
    }
    let mut game = captured.source.game(&profile, &dir.join("save").join(source_slot), source_slot, captured.first_state.as_deref().unwrap_or(state))?;
    let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
    // Ours are glam (x, y, z, w); the save's are (w, x, y, z).
    let q = |r: [f32; 4]| [r[3], r[0], r[1], r[2]];
    let coupled = state.trailer.as_ref().is_some_and(|t| t.coupled);
    let scale = if state.map == "usa" { 20.0 } else { 19.0 };
    let events = match captured.history.as_slice() {
        [history::Event::Take { offer, .. }] if kind == StockSlot::Job && state.job.is_none() && offer.is_first() => &[],
        events => events,
    };
    let replay = history::Replay::start(&mut game, events, scale)?;
    // The pre-take `autosave_job`: the job does not exist yet, `current_job` is null (save-job-take.md 6 step 2). The save
    // as loaded may still hold the job just delivered: tear it down as stock's Continue did.
    if events.is_empty() && kind == StockSlot::Job && state.job.is_none() && game.id(game.first("player").map_err(err)?, "current_job").map_err(err)?.is_some() {
        tear_down_delivered(&mut game, coupled, None)?;
    }
    game.move_truck(Placement { pos: state.truck.position, rot: q(state.truck.orientation) }).map_err(err)?;
    if let Some(t) = &state.trailer {
        game.set_trailer(Placement { pos: t.position, rot: q(t.orientation) }, coupled).map_err(err)?;
    }
    game.set_money(captured.balance).map_err(err)?;
    // The live camera (save-delivery.md 10.2): ots has interior (2) and chase (1).
    // `autosave_job` is written from the job screen: stock records its UI camera, 14 (save-job-take.md 5).
    let camera = if kind == StockSlot::Job { 14 } else if state.view == "chase" { 1 } else { 2 };
    if !replay.finished_company_job || kind == StockSlot::Job {
        game.set_camera_mode(camera).map_err(err)?;
    }
    // career hook: the player.flags bits the first-job flow has set (firstjob-complete C 2.4, DELTA row 29).
    if let Some(bits) = captured.flags {
        game.or_player_flags(bits).map_err(err)?;
    }
    if let Some(sample) = state.drive_sample && !replay.active_quick_job { sample.apply(&mut game)?; }
    // A delivered stock job is torn down as stock does (save-delivery.md 1.3): the trailer goes to
    // the target company unless still coupled, a quick job's truck leaves, the job is cleared. Only
    // the save's own job: ots drove it when the job's source city is the save job's source city.
    replay.finish(&mut game, state, scale)?;
    if let Some(j) = state.job.as_ref().filter(|j| events.is_empty() && j.stage == "delivered") {
        let same = game.summary().ok().and_then(|s| s.job).is_some_and(|sj| company_city(&sj.source_company).1 == j.city);
        if same {
            tear_down_delivered(&mut game, coupled, None)?;
        }
    }
    // firstjob-complete.md LR17-LR18: every save writes the route kind (1 with a job route, 0 with none) into registry key 2.
    game.set_route_kind().map_err(err)?;
    // LR7: the route in stock's two arrays (the search start, the target); a state with no job route writes nothing.
    if let Some(g) = state.job.as_ref().and_then(|j| j.gps.as_ref()) {
        game.set_gps_route(&GpsSave::points(&g.lists.behind), &GpsSave::points(&g.lists.ahead)).map_err(err)?;
    }
    if let Some(money) = captured.money {
        money.apply(&mut game)?;
    }
    // The Quick Job market the player saw (job_menu.rs publishes it): a save without company offers gets them, so a reload lists the same.
    if let Some(m) = wts_save::market_units::current_for(&market_owner(dir)) {
        game.set_market(&m).map_err(err)?;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (slot, name) = kind.target(&profile);
    profile.write_game(&slot, source_slot, &game, name, now).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(dir.join("save").join(slot))
}

/// The save's game time (minutes) for the clock at `hours`, on the day of `saved_min`, or the next
/// day when the clock passed midnight. The hour is rounded to the minute: `load_stock` gives
/// `minute / 60` as an `f32`, and truncating its product with 60 can land one minute short
/// (26 of the 1440 minutes of a day), which read as "passed midnight" and added a whole day.
fn stock_minutes(saved_min: u32, hours: f32) -> u32 {
    let day = saved_min - saved_min % 1440;
    let mut minutes = day + (f64::from(hours).rem_euclid(24.0) * 60.0).round() as u32;
    if minutes < saved_min {
        minutes += 1440; // the clock passed midnight
    }
    minutes
}

/// The newest quick-save writer. Each new writer first waits for the one before it, so F6 pressed
/// twice, or just before quitting, never has two threads on one temp file (the frame loop never waits).
static LAST_WRITER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

fn queue_write(name: &str, job: impl FnOnce() + Send + 'static) {
    let mut last = LAST_WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let before = last.take();
    *last = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            if let Some(b) = before {
                let _ = b.join();
            }
            job();
        })
        .ok();
}

/// Waits for the quick-save writers still running.
fn finish_quick_saves() {
    let last = LAST_WRITER.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(h) = last {
        let _ = h.join();
    }
}

impl SaveHook {
    /// `--script` from a stock save: the truck starts idling in D with the parking brake
    /// off, so the scripted drive moves (a stock load is parked with the engine off).
    pub fn script_start(&mut self) {
        if let (Some(_), Some(s)) = (&self.stock, &mut self.loaded) {
            let t = &mut s.truck;
            (t.gear, t.range, t.rpm, t.engine_running, t.parking_brake) = (1, "D".into(), 600.0, true, false);
        }
    }

    pub const HELP: &'static str = "\
--save FILE      save play state on exit (and with F6) to FILE (e.g. run/save.json)
--load FILE      restore truck, trailer, position and clock from FILE
--profile DIR    start from a stock ATS/ETS2 profile folder (with --save-slot N, default autosave)
";

    /// Takes `--save FILE`, `--load FILE` and `--profile DIR [--save-slot N]` out of `args`,
    /// reading the save immediately.
    pub fn take(args: &mut Vec<String>) -> Result<Self> {
        let save_path = take(args, "--save").map(PathBuf::from);
        let mut loaded = take(args, "--load").map(|p| load_file(Path::new(&p))).transpose()?;
        let mut stock = None;
        let mut source = StockSource::default();
        let mut first_save_due = false;
        if let Some(dir) = take(args, "--profile") {
            let slot = take(args, "--save-slot").unwrap_or_else(|| "autosave".into());
            // A profile with no save at all is a new career: nothing to load, the first write makes it.
            first_save_due = wts_save::profile::Profile::open(Path::new(&dir)).is_ok_and(|p| p.saves().is_empty());
            if !first_save_due {
                let (state, game) = load_stock_game(Path::new(&dir), &slot)?;
                loaded = Some(state);
                source = StockSource::from_game(game);
            }
            set_market_owner(Path::new(&dir));
            stock = Some((PathBuf::from(dir), slot));
        }
        Ok(Self { save_path, loaded, stock, drive: Default::default(), loaded_at: std::time::Instant::now(), delivery_save_due: false, trailer_m: 0.0, first_save_due, source: Arc::new(source), history: history::History::default(), new_source: first_save_due })
    }

    pub(crate) fn progress(&self, hours: Option<f32>, truck_m: f64) -> Progress {
        Progress { hours, truck_m, trailer_m: self.trailer_m, real_s: self.real_s() }
    }

    pub(crate) fn accepts_delivery(&self) -> bool {
        self.stock.is_some() && self.history.accepts_delivery()
    }

    pub(crate) fn first_take_brand(&self) -> Option<String> {
        let (dir, _) = self.stock.as_ref()?;
        if !self.loaded.as_ref().is_some_and(|state| state.stock_job.is_none()) {
            return None;
        }
        let brand = wts_save::profile::Profile::open(dir).ok()?.brand;
        (!brand.is_empty()).then_some(brand)
    }

    /// A take enters the history when its truck and trailer replace the previous rig.
    pub(crate) fn note_take(&mut self, take: Arc<crate::save_quick::Taken>, progress: Progress, trailer: TrailerPose) {
        if self.stock.is_some() {
            self.history.take(take, progress, trailer);
        }
    }

    pub(crate) fn note_delivery(&mut self, result: Option<wts_save::game::DeliveryResult>, results_own_save: bool, progress: Progress, trailer: TrailerPose, first: impl FnOnce() -> SaveState) {
        if self.accepts_delivery() {
            let loaded_job = if self.history.initial_job() {
                let first = first();
                let identity = first.job.as_ref().and_then(|j| j.stock.as_ref()).map(|(j, _)| Arc::new(j.clone()));
                if self.new_source {
                    self.history.first_state = Some(Arc::new(first));
                }
                identity
            } else {
                None
            };
            self.history.deliver(result, progress, trailer, loaded_job);
            self.delivery_save_due |= !results_own_save;
        }
    }

    /// Writes `state` synchronously (used once on exit).
    pub fn save_on_exit(&self, state: &SaveState) {
        let real_s = self.real_s();
        let captured = self.stock.as_ref().map(|_| StockSaveContext::capture(self, crate::career_hook::cinematic()));
        finish_quick_saves(); // an F6 write in flight finishes first: two writers must not share a temp file
        if let Some(((dir, slot), captured)) = self.stock.as_ref().zip(captured) {
            match write_stock_in(dir, slot, &SaveState { real_s, trailer_m: self.trailer_m, ..state.clone() }, StockSlot::Exit, captured) {
                Ok(p) => println!("save: wrote stock save {}", p.display()),
                Err(e) => eprintln!("save: stock save failed: {e:#}"),
            }
        }
        let Some(path) = &self.save_path else { return };
        match write_atomic(path, state) {
            Ok(()) => println!("save: wrote {}", path.display()),
            Err(e) => eprintln!("save: failed to write {}: {e:#}", path.display()),
        }
    }

    /// True while a new career's first save is due, the desktop list would build the market and none is published yet.
    pub fn market_wanted(&self) -> bool {
        self.first_save_due
            && self.stock.is_some()
            && crate::career_hook::wants()
            && crate::fly::play::job_menu::from_slots()
            && wts_save::market_units::current_for(&current_market_owner()).is_none()
    }

    /// Real seconds since the save was loaded.
    fn real_s(&self) -> f64 {
        self.loaded_at.elapsed().as_secs_f64()
    }

    /// Adds a frame's real seconds to the drive timer; true when an `autosave_drive` is due
    /// (stock profiles only). The caller then hands a snapshot to [`Self::spawn_drive_autosave`].
    pub fn drive_timer(&mut self, dt: f64) -> bool {
        if self.stock.is_none() {
            return false;
        }
        if self.first_save_due {
            // The first save holds the whole market (R14): wait for the career's list to publish it, but not forever.
            if self.market_wanted() && self.loaded_at.elapsed().as_secs() < 120 {
                return false;
            }
            if self.market_wanted() {
                eprintln!("save: the first save is written without the full market (it was not built in 120 s): stock will reset the economy on load");
            }
            self.first_save_due = false;
            return true;
        }
        if self.drive.tick(dt, true, false) {
            self.drive.written();
            return true;
        }
        false
    }

    /// Consumes the plain autosave request for a recorded completion.
    pub fn delivery_due(&mut self) -> bool {
        std::mem::take(&mut self.delivery_save_due)
    }

    /// Writes the next `autosave_drive` slot on a background thread.
    pub fn spawn_drive_autosave(&self, state: SaveState) {
        self.spawn_autosave(state, StockSlot::Drive);
    }

    /// Writes an autosave (`kind` Drive or Delivery) on a background thread.
    pub fn spawn_autosave(&self, state: SaveState, kind: StockSlot) {
        self.spawn_autosave_at(state, kind, crate::career_hook::cinematic());
    }

    /// Results Continue (firstjob-complete E R46): requested before the garage intro starts, so not refused (R41 asks at request time).
    pub fn spawn_continue_autosave(&self, state: SaveState) {
        self.spawn_autosave_at(state, StockSlot::Delivery, false);
    }

    fn spawn_autosave_at(&self, mut state: SaveState, kind: StockSlot, cutscene: bool) {
        (state.real_s, state.trailer_m) = (self.real_s(), self.trailer_m);
        let Some((dir, slot)) = self.stock.clone() else { return };
        let captured = StockSaveContext::capture(self, cutscene);
        // A new career's first write is the plain `autosave`.
        let kind = if dir.join("save").join(&slot).join("game.sii").is_file() { kind } else { StockSlot::Exit };
        queue_write("play-autosave", move || match write_stock_in(&dir, &slot, &state, kind, captured) {
            Ok(p) => println!("save: autosaved stock {}", p.display()),
            Err(e) => eprintln!("save: stock autosave failed: {e:#}"),
        });
    }

    /// Spawns a background thread for `F6` quick-save so the frame loop never blocks.
    pub fn spawn_quick_save(&self, mut state: SaveState) {
        (state.real_s, state.trailer_m) = (self.real_s(), self.trailer_m);
        if let Some((dir, slot)) = self.stock.clone() {
            let st = state.clone();
            let captured = StockSaveContext::capture(self, crate::career_hook::cinematic());
            queue_write("play-save-stock", move || match write_stock_in(&dir, &slot, &st, StockSlot::Quick, captured) {
                Ok(p) => println!("save: quick-saved stock {}", p.display()),
                Err(e) => eprintln!("save: stock quick-save failed: {e:#}"),
            });
        }
        let path = self.save_path.clone().unwrap_or_else(|| PathBuf::from(DEFAULT_SAVE));
        queue_write("play-save", move || match write_atomic(&path, &state) {
            Ok(()) => println!("save: quick-saved {}", path.display()),
            Err(e) => eprintln!("save: quick-save {} failed: {e:#}", path.display()),
        });
    }
}

/// Extracts the unit XZ forward heading `(x, z)` from a chassis quaternion.
pub fn heading_from_orientation(q: [f32; 4]) -> [f64; 2] {
    let fwd = Quat::from_array(q) * Vec3::NEG_Z;
    let len = f64::from(fwd.x).hypot(f64::from(fwd.z));
    if len > 1e-6 {
        [f64::from(fwd.x) / len, f64::from(fwd.z) / len]
    } else {
        [0.0, -1.0]
    }
}

pub fn range_str(r: Range) -> &'static str {
    match r {
        Range::Reverse => "R",
        Range::Neutral => "N",
        Range::Drive => "D",
    }
}

pub fn parse_range(s: &str) -> Range {
    match s.trim() {
        "R" | "r" => Range::Reverse,
        "N" | "n" => Range::Neutral,
        _ => Range::Drive,
    }
}

/// Captures a [`SaveState`] snapshot from the current simulation state.
#[allow(clippy::too_many_arguments)]
pub fn snapshot(
    map: &str,
    truck_name: &str,
    cur: &TruckState,
    resume: &ResumeState,
    odometer_m: f64,
    trailer: Option<(f32, &TrailerState, bool)>,
    hours: Option<f32>,
    clock_rate: f32,
    headlights: bool,
    interior: bool,
    weather: &str,
    job_dest: Option<(JobSave, DestinationSave)>,
) -> SaveState {
    let (job, destination) = match job_dest {
        Some((j, d)) => (Some(j), Some(d)),
        None => (None, None),
    };
    SaveState {
        version: SAVE_VERSION,
        map: map.to_string(),
        truck: TruckSave {
            name: truck_name.to_string(),
            position: cur.position,
            orientation: cur.orientation,
            heading: heading_from_orientation(cur.orientation),
            velocity: cur.velocity,
            angular_velocity: cur.angular_velocity,
            gear: cur.gear,
            range: range_str(resume.range).into(),
            rpm: cur.rpm,
            engine_running: !resume.stalled,
            brake_temp: Some(resume.brake_temp),
            steer: resume.steer,
            parking_brake: cur.flags & 2 != 0,
            odometer_m,
        },
        trailer: trailer.map(|(cargo_kg, ts, coupled)| TrailerSave {
            cargo_kg,
            coupled,
            position: ts.position,
            orientation: ts.orientation,
            definition: None,
        }),
        clock: ClockSave { hours, rate: clock_rate },
        headlights,
        view: if interior { "interior".into() } else { "chase".into() },
        weather: Some(weather.to_string()),
        job,
        destination,
        stock_job: None,
        real_s: 0.0,
        trailer_m: 0.0,
        drive_sample: None,
    }
}

/// DELTA row 34: the `autosave_job` of a first job picked outside the menus (a load with no job, D R7a) is due once, before
/// the job exists (D R20 step 2). The menu path writes it at Truck Preference Yes (`career_saves::truck_yes`).
static JOB_SAVE_DUE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn want_job_save() {
    JOB_SAVE_DUE.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// True once after [`want_job_save`]: the caller then hands a state with no job to [`SaveHook::spawn_autosave`] with [`StockSlot::Job`].
pub fn take_job_save() -> bool {
    JOB_SAVE_DUE.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// firstjob-complete E R46: Results Continue requests one plain `autosave` in the same frame, on every delivery.
static CONTINUE_SAVE_DUE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn want_continue_save() {
    CONTINUE_SAVE_DUE.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// True once after [`want_continue_save`]: the caller hands a snapshot to [`SaveHook::spawn_continue_autosave`].
pub fn take_continue_save() -> bool {
    CONTINUE_SAVE_DUE.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// The profile's brand when a loaded save had no truck of its own (DELTA row 33), set by [`load_stock`], taken once.
static BRAND_FALLBACK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The brand [`load_stock`] fell back to, once: `play` resolves it through `truck_desktop/<brand>.sii` (it has the Vfs).
pub fn take_brand_fallback() -> Option<String> {
    BRAND_FALLBACK.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// What the first-job event reads from a stock profile and its save slot (firstjob-complete D R3-R4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileFacts {
    pub hq_city: String,
    pub brand: String,
    pub truck_job: bool,
    pub bit3: bool,
    pub transports: u64,
}

/// Reads [`ProfileFacts`] from `dir` and `slot`; `None` when the profile or the slot cannot be read.
pub fn profile_facts(dir: &Path, slot: &str) -> Option<ProfileFacts> {
    let profile = wts_save::profile::Profile::open(dir).ok()?;
    let game = profile.load_game(slot).ok()?;
    let player = game.first("player").ok()?;
    Some(ProfileFacts {
        hq_city: game.text(player, "hq_city").unwrap_or_default().trim_matches('"').to_string(),
        brand: profile.brand.clone(),
        truck_job: game.id(player, "current_job").ok().flatten().is_some(),
        bit3: !game.first_job_open(),
        transports: game.transports_total(),
    })
}

/// Reads a stock profile's save slot (via `wts-save`) into the state `ots play` starts from:
/// truck model and pose, trailer and coupling, job destination, time of day. The truck starts
/// idling in D (see the comment on `gear`).
pub fn load_stock(dir: &Path, slot: &str) -> Result<SaveState> {
    load_stock_game(dir, slot).map(|(state, _)| state)
}

fn load_stock_game(dir: &Path, slot: &str) -> Result<(SaveState, wts_save::game::GameSave)> {
    let profile = wts_save::profile::Profile::open(dir).map_err(|e| anyhow::anyhow!("{e}"))?;
    let game = profile.load_game(slot).map_err(|e| anyhow::anyhow!("{e}"))?;
    let s = game.summary().map_err(|e| anyhow::anyhow!("{}/save/{slot}: {e}", dir.display()))?;
    let truck = s.truck.context("save has no assigned truck")?;
    // Save rotations are (w, x, y, z); ours are glam (x, y, z, w).
    let q = |r: [f32; 4]| [r[1], r[2], r[3], r[0]];
    let name = s
        .truck_def
        .as_deref()
        .and_then(|p| p.strip_prefix("/def/vehicle/truck/")?.strip_suffix("/data.sii"))
        .map(str::to_string)
        // After a quick job the company truck has left: the profile's preferred truck.
        .or_else(|| {
            (!profile.brand.is_empty()).then(|| {
                // DELTA row 33: `play` resolves the brand through truck_desktop (it has a Vfs); this string swap is the fallback.
                *BRAND_FALLBACK.lock().unwrap_or_else(|e| e.into_inner()) = Some(profile.brand.clone());
                profile.brand.replacen('_', ".", 1)
            })
        })
        .unwrap_or_else(|| "kenworth.w900".into());
    let cargo_kg = s.job.as_ref().map_or(0.0, |j| j.cargo_mass_kg);
    println!(
        "save: stock profile \"{}\" slot {slot}: {name}, money {}, xp {}, day minute {}, job {}",
        profile.name,
        s.money,
        s.xp,
        s.game_time_min % 1440,
        s.job.as_ref().map_or("none".into(), |j| format!("{} {} -> {}", j.cargo, j.source_company, j.target_company))
    );
    crate::ui::status::set_balance(s.money); // the HUD money row starts from the save's bank
    let state = SaveState {
        version: SAVE_VERSION,
        map: profile.map,
        truck: TruckSave {
            name,
            position: truck.pos,
            orientation: q(truck.rot),
            heading: heading_from_orientation(q(truck.rot)),
            velocity: [0.0; 3],
            angular_velocity: [0.0; 3],
            // Parked as stock loads it: neutral, engine off (E starts it), parking brake on.
            // `--script` drives off instead ([`SaveHook::script_start`]).
            gear: 0,
            range: "N".into(),
            rpm: 0.0,
            engine_running: false,
            brake_temp: None,
            steer: 0.0,
            parking_brake: true,
            odometer_m: 0.0,
        },
        trailer: s.trailer.map(|t| TrailerSave { cargo_kg, coupled: s.trailer_attached, position: t.pos, orientation: q(t.rot), definition: s.trailer_def.as_deref().map(|d| d.trim_start_matches("trailer_def.").to_string()) }),
        clock: ClockSave { hours: Some((s.game_time_min % 1440) as f32 / 60.0), rate: 0.1 },
        headlights: false,
        // Stock loads 1 as the chase camera; 0, 11, 13, 14 as interior (save-delivery.md 10.2). ots has
        // those two, so the other stock cameras start in the cab.
        view: if game.camera_mode() == Some(1) { "chase".into() } else { "interior".into() },
        weather: None,
        job: None,
        destination: s.job.as_ref().map(|j| {
            let (company, city) = company_city(&j.target_company);
            DestinationSave { name: company.clone(), city: Some(city), company: Some(company), position: j.target.pos }
        }),
        stock_job: s.job.map(|j| StockJob {
            cargo: j.cargo.trim_start_matches("cargo.").to_string(),
            source: company_city(&j.source_company),
            target: company_city(&j.target_company),
            cargo_kg: j.cargo_mass_kg,
            planned_km: j.planned_km,
            minutes_left: Some(j.time_upper_limit).filter(|&t| t > 0).map(|t| i64::from(t) - i64::from(s.game_time_min)),
            gps: GpsSave::from_game(&game),
        }),
        real_s: 0.0,
        trailer_m: 0.0,
        drive_sample: None,
    };
    Ok((state, game))
}

/// Reads and validates a saved state file (supports v1 and v2).
pub fn load_file(path: &Path) -> Result<SaveState> {
    let bytes = std::fs::read(path).with_context(|| format!("read save {}", path.display()))?;
    let s: SaveState = serde_json::from_slice(&bytes).with_context(|| format!("parse save {}", path.display()))?;
    if s.version != 1 && s.version != SAVE_VERSION {
        bail!("save {}: unsupported version {} (want 1 or {})", path.display(), s.version, SAVE_VERSION);
    }
    if !s.truck.position.iter().all(|v| v.is_finite()) {
        bail!("save {}: invalid truck position", path.display());
    }
    Ok(s)
}

/// Writes `state` to a temporary sibling file and renames it atomically into place.
pub fn write_atomic(path: &Path, state: &SaveState) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    // One temporary file per write: F6 quick-saves run on detached threads and can overlap each
    // other or the exit save; a shared `.json.tmp` let one writer rename (or truncate) the file
    // another was still writing. The rename replaces the old save in one step (no delete first,
    // which left no save at all if the process died between the two).
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{n}.tmp", std::process::id()));
    let json = serde_json::to_vec_pretty(state)?;
    std::fs::write(&tmp, &json).with_context(|| format!("write {}", tmp.display()))?;
    // Windows refuses a rename onto a file another writer just replaced or a reader still has open
    // (access denied, sharing violation) for a few milliseconds: try again before giving up.
    let mut tries = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if tries < 200 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e).with_context(|| format!("rename {} -> {}", tmp.display(), path.display()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_timer_fires_every_300_s_on_stock_profiles_only() {
        let mut h = SaveHook::take(&mut Vec::new()).unwrap();
        assert!(!(0..20_000).any(|_| h.drive_timer(1.0 / 60.0)));
        h.stock = Some((PathBuf::from("p"), "autosave".into()));
        let fired: Vec<usize> = (1..=40_000).filter(|_| h.drive_timer(1.0 / 60.0)).collect();
        assert_eq!(fired.len(), 2); // 40,000 frames at 60 fps = 667 s
    }

    fn copy_dir(a: &Path, b: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(b)?;
        for e in std::fs::read_dir(a)? {
            let e = e?;
            if e.file_type()?.is_dir() { copy_dir(&e.path(), &b.join(e.file_name()))? } else { std::fs::copy(e.path(), b.join(e.file_name())).map(|_| ())? }
        }
        Ok(())
    }

    /// A profile whose saves are text (`g_save_format 2`): ots reads the slot and writes text back.
    /// `OTS_TEST_PROFILE` as above; its `autosave` is turned into text in a temp copy first.
    #[test]
    fn text_saves_are_read_and_written_as_text() {
        let Ok(src) = std::env::var("OTS_TEST_PROFILE") else { return };
        let dir = temp_path("text-slots");
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(Path::new(&src), &dir).unwrap();
        let profile = wts_save::profile::Profile::open(&dir).unwrap();
        let bin = profile.load_game("autosave").unwrap();
        std::fs::write(dir.join("save/autosave/game.sii"), wts_save::text::to_text(&bin.doc)).unwrap();
        assert!(profile.load_game("autosave").unwrap().is_text());
        let state = load_stock(&dir, "autosave").unwrap();
        let p = write_stock(&dir, "autosave", &state, StockSlot::Drive).unwrap();
        let written = std::fs::read(p.join("game.sii")).unwrap();
        assert!(written.starts_with(b"SiiNunit"), "written save is not text");
        let back = load_stock(&dir, p.file_name().unwrap().to_str().unwrap()).unwrap();
        assert!((back.truck.position[0] - state.truck.position[0]).abs() < 0.01);
        assert_eq!(back.stock_job.is_some(), state.stock_job.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The pre-take `autosave_job` (menus-and-autosave.md 4.15): the next rotating job slot, the job
    /// screen camera (14), no job. `OTS_TEST_PROFILE` as below.
    #[test]
    fn pre_take_autosave_job_lands_in_the_job_slot() {
        let Ok(src) = std::env::var("OTS_TEST_PROFILE") else { return };
        let dir = temp_path("job-slot");
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(Path::new(&src), &dir).unwrap();
        let profile = wts_save::profile::Profile::open(&dir).unwrap();
        let expect = profile.next_rotating_slot("autosave_job");
        let state = load_stock(&dir, "autosave").unwrap();
        let p = write_stock(&dir, "autosave", &state, StockSlot::Job).unwrap();
        assert!(p.ends_with(&expect), "{} vs {expect}", p.display());
        let g = profile.load_game(&expect).unwrap();
        assert_eq!(g.camera_mode(), Some(14));
        // save-job-take.md 6 step 2: the job does not exist yet, so `autosave_job` has `current_job: null`,
        // also when the save as loaded still holds the job that was just delivered.
        let player = g.first("player").unwrap();
        assert!(g.id(player, "current_job").unwrap().is_none(), "the pre-take autosave_job still holds the earlier job");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Needs a stock profile copied from a player's install: `OTS_TEST_PROFILE=<folder>`
    /// (skipped when unset). Writes into a temp copy, never into the folder itself.
    #[test]
    fn stock_writes_land_in_stock_slots() {
        let Ok(src) = std::env::var("OTS_TEST_PROFILE") else { return };
        let dir = temp_path("stock-slots");
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(Path::new(&src), &dir).unwrap();
        let profile = wts_save::profile::Profile::open(&dir).unwrap();
        let expect = profile.next_rotating_slot("autosave_drive");
        println!("next autosave_drive slot: {expect}");
        let state = load_stock(&dir, "autosave").unwrap();
        let p = write_stock(&dir, "autosave", &state, StockSlot::Drive).unwrap();
        assert!(p.ends_with(&expect));
        let newest = &profile.saves()[0];
        assert_eq!((newest.slot.as_str(), newest.name.as_str()), (expect.as_str(), ""));
        assert_ne!(profile.next_rotating_slot("autosave_drive"), expect);
        let back = load_stock(&dir, &expect).unwrap();
        assert!((back.truck.position[0] - state.truck.position[0]).abs() < 0.01);
        // 2.5 km of map (50 game km) and 130 s since the load: the career gains 50 km, 2 real minutes.
        let km_before = wts_save::profile::Profile::open(&dir).unwrap().distance_km;
        // Older saves have no `*_by_mode` totals, so no mirror (the profile keeps its values).
        let mirrors = |slot: &str| profile.load_game(slot).unwrap().profile_mirror().ok();
        let before = mirrors("autosave");
        let mut driven = state.clone();
        (driven.truck.odometer_m, driven.real_s) = (2500.0, 130.0);
        write_stock(&dir, "autosave", &driven, StockSlot::Exit).unwrap();
        assert_eq!(profile.saves()[0].slot, "autosave");
        let km_after = wts_save::profile::Profile::open(&dir).unwrap().distance_km;
        if let (Some(b), Some(a)) = (before, mirrors("autosave")) {
            // 2.5 km of map at 1:20; an odometer starting at a whole km holds the last one back.
            assert!((b.distance + 49..=b.distance + 50).contains(&a.distance), "{}", a.distance);
            assert_eq!(a.real_minutes, b.real_minutes + 2);
            assert_eq!(km_after, a.distance);
            // Writing into the source slot again starts from the loaded save: no double count.
            write_stock(&dir, "autosave", &driven, StockSlot::Delivery).unwrap();
            assert_eq!(mirrors("autosave").unwrap().distance, a.distance);
        }
        println!("cached_distance {km_before} -> {km_after}");
        // Delivering the save's own job (trailer left at the target) clears it in the written save.
        if let Some(sj) = state.stock_job.clone() {
            let mut done = state.clone();
            done.job = Some(JobSave { city: sj.source.1.clone(), seed: 0, offer: 0, stage: "delivered".into(), driven_m: 0.0, stock: None, gps: None });
            if let Some(t) = done.trailer.as_mut() {
                t.coupled = false;
            }
            let entries = |p: &wts_save::profile::Profile| {
                let g = p.load_game("autosave").unwrap();
                g.first("delivery_log").ok().map(|l| match g.get(l, "entries").unwrap() { wts_save::bsii::Value::IdArr(a) => a.len(), _ => 0 })
            };
            let n0 = entries(&profile);
            let mut context = test_context(&dir, "autosave");
            test_deliver(&mut context, &done, wts_save::game::DeliveryResult { xp: 50, pay: 877, pay_before: 877, cargo_damage: 0.0, parking: 1, teleported: false });
            write_stock_in(&dir, "autosave", &done, StockSlot::Exit, context).unwrap();
            let after = load_stock(&dir, "autosave").unwrap();
            if let (Some(a), Some(b)) = (n0, entries(&profile)) {
                assert_eq!(b, a + 1, "job delivery_log entry");
            }
            assert!(after.stock_job.is_none(), "job still in the save after delivery");
            assert!(after.trailer.is_none() || state.trailer.is_none(), "trailer still in the player's record");
            println!("delivered {} -> {}: job cleared", sj.source.1, sj.target.1);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes a copy of `OTS_TEST_PROFILE` into `OTS_CHECK_OUT` with ots saves in it, for loading in
    /// the real game: `autosave_drive_N` (truck moved 2.5 km, job kept) and `autosave` (job
    /// delivered, trailer left). `cargo test ... make_check_profile -- --ignored`. With `OTS_CHECK_TEXT`
    /// set the saves are text.
    #[test]
    #[ignore]
    fn make_check_profile() {
        let (Ok(src), Ok(out)) = (std::env::var("OTS_TEST_PROFILE"), std::env::var("OTS_CHECK_OUT")) else { return };
        let out = PathBuf::from(out);
        let _ = std::fs::remove_dir_all(&out);
        copy_dir(Path::new(&src), &out).unwrap();
        // OTS_CHECK_TEXT=1: the source slot as a text save first (g_save_format 2), so the written
        // saves are text too.
        if std::env::var("OTS_CHECK_TEXT").is_ok() {
            let g = wts_save::profile::Profile::open(&out).unwrap().load_game("autosave").unwrap();
            std::fs::write(out.join("save/autosave/game.sii"), wts_save::text::to_text(&g.doc)).unwrap();
        }
        let state = load_stock(&out, "autosave").unwrap();
        let mut driven = state.clone();
        driven.truck.position[0] += 30.0;
        if let Some(t) = driven.trailer.as_mut() { t.position[0] += 30.0; }
        (driven.truck.odometer_m, driven.real_s, driven.trailer_m) = (2500.0, 130.0, 2500.0);
        println!("drive: {}", write_stock(&out, "autosave", &driven, StockSlot::Drive).unwrap().display());
        if let Some(sj) = state.stock_job.clone() {
            driven.job = Some(JobSave { city: sj.source.1.clone(), seed: 0, offer: 0, stage: "delivered".into(), driven_m: 2500.0, stock: None, gps: None });
            if let Some(t) = driven.trailer.as_mut() { t.coupled = false; }
            let mut context = test_context(&out, "autosave");
            test_deliver(&mut context, &driven, wts_save::game::DeliveryResult { xp: 250, pay: 1320, pay_before: 1320, cargo_damage: 0.0, parking: 1, teleported: false });
            println!("delivered: {}", write_stock_in(&out, "autosave", &driven, StockSlot::Delivery, context).unwrap().display());
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("ots_save_test_{}_{name}.json", std::process::id()));
        p
    }

    #[test]
    fn round_trip_with_coupled_and_uncoupled_trailer() {
        let p = temp_path("rt");
        let cur = TruckState {
            position: [-95851.8, 23.5, 12555.4],
            orientation: Quat::from_rotation_y(-1.1).to_array(),
            velocity: [11.5, 0.0, -5.7],
            angular_velocity: [0.0, 0.04, 0.0],
            gear: 11,
            rpm: 1420.0,
            flags: 2,
            ..TruckState::default()
        };
        let resume = ResumeState {
            orientation: cur.orientation,
            velocity: cur.velocity,
            angular_velocity: cur.angular_velocity,
            gear: cur.gear,
            range: Range::Drive,
            rpm: cur.rpm,
            stalled: false,
            brake_temp: 44.5,
            steer: -0.18,
        };
        let ts = TrailerState {
            position: [-95860.0, 23.5, 12560.0],
            orientation: Quat::from_rotation_y(-1.05).to_array(),
            ..TrailerState::default()
        };
        let job = (
            JobSave { city: "barstow".into(), seed: 0, offer: 9, stage: "driving".into(), driven_m: 312.0, stock: None, gps: None },
            DestinationSave { name: "American Lines".into(), city: Some("barstow".into()), company: Some("aml_rail_wrk".into()), position: [-95200.0, 23.0, 12100.0] },
        );
        let s1 = snapshot("usa", "kenworth.w900", &cur, &resume, 421.5, Some((12_000.0, &ts, false)), Some(18.5), 0.1, true, true, "rain", Some(job));
        write_atomic(&p, &s1).unwrap();
        let s2 = load_file(&p).unwrap();
        assert_eq!(s1, s2);
        assert_eq!(s2.trailer.as_ref().map(|t| t.coupled), Some(false));
        assert_eq!(s2.clock.hours, Some(18.5));
        assert_eq!(s2.weather.as_deref(), Some("rain"));
        assert_eq!(s2.job.as_ref().map(|j| j.offer), Some(9));
        let r2 = s2.truck.to_resume_state();
        assert_eq!(r2.gear, 11);
        assert!((r2.brake_temp - 44.5).abs() < 1e-4);
        assert!((r2.steer + 0.18).abs() < 1e-4);

        // Overwrite atomically with coupled trailer, no job, stalled engine, and no clock.
        let stalled = ResumeState { range: Range::Reverse, stalled: true, ..resume };
        let s3 = snapshot("usa", "kenworth.w900", &cur, &stalled, 500.0, Some((0.0, &ts, true)), None, 0.1, false, false, "clear", None);
        write_atomic(&p, &s3).unwrap();
        let s4 = load_file(&p).unwrap();
        assert_eq!(s3, s4);
        assert!(!s4.truck.engine_running);
        assert_eq!(s4.truck.to_resume_state().range, Range::Reverse);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn loads_v1_save_with_defaults() {
        let p = temp_path("v1");
        let v1_json = r#"{
          "version": 1,
          "map": "usa",
          "truck": {
            "name": "kenworth.w900",
            "position": [-95850.0, 23.5, 12557.0],
            "orientation": [0.0, 0.0, 0.0, 1.0],
            "heading": [0.9, -0.4],
            "velocity": [0.0, 0.0, 0.0],
            "gear": 0,
            "rpm": 600.0,
            "parking_brake": false,
            "odometer_m": 12.0
          },
          "trailer": null,
          "clock": { "hours": 13.0, "rate": 0.0 },
          "headlights": false,
          "view": "chase"
        }"#;
        std::fs::write(&p, v1_json).unwrap();
        let s = load_file(&p).unwrap();
        assert_eq!(s.version, 1);
        assert!(s.truck.engine_running);
        assert_eq!(s.truck.range, "D");
        assert!(s.weather.is_none());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn rejects_missing_or_wrong_version_save() {
        let missing = temp_path("missing");
        assert!(load_file(&missing).is_err());

        let bad_ver = temp_path("badver");
        let cur = TruckState::default();
        let mut s = snapshot("usa", "kenworth.w900", &cur, &ResumeState::default(), 0.0, None, None, 0.1, false, false, "clear", None);
        s.version = 99;
        write_atomic(&bad_ver, &s).unwrap();
        assert!(load_file(&bad_ver).is_err());
        let _ = std::fs::remove_file(&bad_ver);
    }

    #[test]
    fn quick_save_writers_run_one_after_another() {
        use std::sync::{Arc, Mutex};
        let log = Arc::new(Mutex::new(Vec::new()));
        for i in 0..4u32 {
            let log = log.clone();
            queue_write("test-save", move || {
                log.lock().unwrap().push((i, 'a'));
                std::thread::sleep(std::time::Duration::from_millis(20 * u64::from(4 - i)));
                log.lock().unwrap().push((i, 'b'));
            });
        }
        finish_quick_saves();
        let want: Vec<_> = (0..4).flat_map(|i| [(i, 'a'), (i, 'b')]).collect();
        assert_eq!(*log.lock().unwrap(), want);
    }

    #[test]
    fn heading_matches_yaw_convention() {
        // Heading (0.903, -0.430) -> standing yaw = (-hx).atan2(-hz)
        let hx = 0.903_f64;
        let hz = -0.430_f64;
        let len = hx.hypot(hz);
        let (ux, uz) = (hx / len, hz / len);
        let yaw = (-ux as f32).atan2(-uz as f32);
        let q = Quat::from_rotation_y(yaw).to_array();
        let out = heading_from_orientation(q);
        assert!((out[0] - ux).abs() < 1e-5 && (out[1] - uz).abs() < 1e-5);
    }

    /// A stock save read and written back with the clock not moved keeps its day: every minute of
    /// the day goes through `load_stock`'s `minute / 60` and back.
    #[test]
    fn stock_clock_round_trip_keeps_the_day() {
        let day = 3 * 1440;
        let mut old_wrong = 0;
        for m in 0..1440u32 {
            let saved = day + m;
            let hours = (saved % 1440) as f32 / 60.0;
            assert_eq!(stock_minutes(saved, hours), saved, "minute {m}");
            // The formula before the fix (truncation), for the record of how many minutes it moved a day on.
            let mut old = day + (hours.rem_euclid(24.0) * 60.0) as u32;
            if old < saved {
                old += 1440;
            }
            old_wrong += u32::from(old != saved);
        }
        println!("stock clock: the truncating formula moved {old_wrong} of 1440 minutes");
        // Past midnight goes to the next day.
        assert_eq!(stock_minutes(day + 1430, 0.5), day + 1440 + 30);
    }

    /// Quick-saves overlap (each F6 is its own thread, the exit save runs beside them): every write
    /// must succeed and leave a whole save.
    #[test]
    fn overlapping_writes_all_succeed() {
        let p = temp_path("overlap");
        let cur = TruckState::default();
        let s = snapshot("usa", "kenworth.w900", &cur, &ResumeState::default(), 0.0, None, Some(13.0), 0.1, false, false, "clear", None);
        let errors: usize = std::thread::scope(|sc| {
            let handles: Vec<_> = (0..8).map(|_| sc.spawn(|| (0..25).filter(|_| write_atomic(&p, &s).is_err()).count())).collect();
            handles.into_iter().map(|h| h.join().unwrap()).sum()
        });
        assert_eq!(errors, 0, "failed writes");
        assert_eq!(load_file(&p).unwrap(), s);
        let _ = std::fs::remove_file(&p);
    }
}

/// The files of a stock save's trailer ([`TrailerSave::definition`]), found the
/// way wts-freight finds a job's trailer; `None` without a definition or when
/// the install lacks one of its files (the stock dry van stands in).
pub fn trailer_assets(vfs: &wts_formats::vfs::Vfs, s: &SaveState) -> Option<wts_freight::assets::TrailerAssets> {
    let name = s.trailer.as_ref()?.definition.as_deref()?;
    let defs = definition_files(vfs, name); // `<name>.sii`, or `<name>.dlc_<x>.sii` for a DLC trailer (the save warned "not found" for those)
    let found = wts_freight::assets::resolve_all(vfs, &defs).into_iter().next().flatten();
    if found.is_none() {
        println!("save: trailer {name} not found in this install; the stock dry van stands in");
    }
    found
}

/// The `trailer_def` named `name` from `trailer_defs/<name>.sii` or a DLC's `<name>.dlc_<x>.sii` (the way `resolve_all` finds
/// body sets); empty when the install has neither.
fn definition_files(vfs: &wts_formats::vfs::Vfs, name: &str) -> Vec<wts_freight::defs::TrailerDef> {
    let (files, _) = vfs.list("/def/vehicle/trailer_defs");
    let mut out = Vec::new();
    for f in files.iter().filter(|f| f.strip_prefix(name).is_some_and(|r| r == ".sii" || (r.starts_with(".dlc") && r.ends_with(".sii")))) {
        out.extend(wts_freight::defs::TrailerDef::read(vfs, f).into_iter().filter(|d| d.name == name));
    }
    out
}

#[cfg(test)]
mod career_tests {
    use super::*;
    use wts_save::profile::{NewProfile, Profile};

    #[test]
    fn first_job_truck_units_round_trip_through_the_first_save() {
        use wts_save::first::{self, CareerStart};
        use wts_save::game::Placement;
        let dir = std::env::temp_dir().join(format!("ots_first_truck_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("def/vehicle/truck_desktop")).unwrap();
        std::fs::write(dir.join("def/city.sii"), "SiiNunit\n{\ncity_data : city.barstow {\n country: california\n}\n}").unwrap();
        let preset = "vehicle : .truck {\n accessories[]: .data\n accessories[]: .engine\n accessories[]: .gear\n accessories[]: .chassis\n accessories[]: .cabin\n accessories[]: .paint\n}\n\
vehicle_accessory : .data {\n data_path: \"/def/vehicle/truck/volvo.vnr_e/data.sii\"\n}\n\
vehicle_accessory : .engine {\n data_path: \"/def/vehicle/truck/volvo.vnr_e/engine/e.sii\"\n}\n\
vehicle_accessory : .gear {\n data_path: \"/def/vehicle/truck/volvo.vnr_e/transmission/t.sii\"\n}\n\
vehicle_accessory : .chassis {\n data_path: \"/def/vehicle/truck/volvo.vnr_e/chassis/c.sii\"\n}\n\
vehicle_accessory : .cabin {\n data_path: \"/def/vehicle/truck/volvo.vnr_e/cabin/b.sii\"\n}\n\
vehicle_paint_job_accessory : .paint {\n base_color: (1, 0, 0)\n data_path: \"/def/vehicle/truck/volvo.vnr_e/paint_job/p.sii\"\n}\n";
        std::fs::write(dir.join("def/vehicle/truck_desktop/volvo_vnr_e.sii"), preset).unwrap();
        let vfs = crate::save_quick::test_vfs(&dir);
        let (units, fuel) = stock_take::first_job_truck_units(&vfs, "volvo_vnr_e", "barstow").unwrap();
        assert_eq!(fuel, 1.0);
        assert_eq!(units.len(), 7, "the vehicle and its six accessories");
        let at = Placement { pos: [1.0, 2.0, 3.0], rot: [1.0, 0.0, 0.0, 0.0] };
        let start = CareerStart { hq_city: "barstow".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "volvo.vnr_e".into(), truck_at: at, trailer: None, job: None, face: 1, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let game = first::game_with_truck(&start, &units).unwrap();
        let (_, paths) = game.driven_truck_fuel().unwrap().unwrap();
        for part in ["/engine/e.sii", "/transmission/t.sii", "/chassis/c.sii", "/cabin/b.sii", "/paint_job/p.sii"] {
            assert!(paths.iter().any(|p| p.ends_with(part)), "{part} missing in {paths:?}");
        }
        assert_eq!(game.summary().unwrap().truck_def.as_deref(), Some("/def/vehicle/truck/volvo.vnr_e/data.sii"));
        drop(vfs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// firstjob-complete D 2.9 step 6: the first job's `last_reported_fuel` is the tank x the fuel fraction, not 0.
    #[test]
    fn first_job_last_reported_fuel_is_the_tank_content() {
        use wts_save::first::{self, CareerStart, FirstJob};
        use wts_save::game::Placement;
        let dir = std::env::temp_dir().join(format!("ots_first_fuel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("def/vehicle/truck_desktop")).unwrap();
        std::fs::create_dir_all(dir.join("def/vehicle/truck/volvo.vnl/tank")).unwrap();
        std::fs::write(dir.join("def/city.sii"), "SiiNunit\n{\ncity_data : city.barstow {\n country: california\n}\n}").unwrap();
        std::fs::write(dir.join("def/vehicle/truck/volvo.vnl/tank/t.sii"), "SiiNunit\n{\naccessory_fuel_tank_data : t.volvo.vnl.tank {\n fuel_tank_size: 624.5\n}\n}").unwrap();
        let preset = "vehicle : .truck {\n accessories[]: .data\n accessories[]: .tank\n}\n\
vehicle_accessory : .data {\n data_path: \"/def/vehicle/truck/volvo.vnl/data.sii\"\n}\n\
vehicle_accessory : .tank {\n data_path: \"/def/vehicle/truck/volvo.vnl/tank/t.sii\"\n}\n";
        std::fs::write(dir.join("def/vehicle/truck_desktop/volvo_vnl.sii"), preset).unwrap();
        let vfs = crate::save_quick::test_vfs(&dir);
        let (units, rel) = stock_take::first_job_truck_units(&vfs, "volvo_vnl", "barstow").unwrap();
        let tank = stock_take::first_job_tank_liters(&vfs, &units).expect("the tank part's size");
        assert_eq!(tank, 624.5);
        // No tank accessory: the chassis `tank_size`.
        std::fs::create_dir_all(dir.join("def/vehicle/truck/volvo.vnl/chassis")).unwrap();
        std::fs::write(dir.join("def/vehicle/truck/volvo.vnl/chassis/c.sii"), "SiiNunit\n{\naccessory_chassis_data : c.volvo.vnl {\n tank_size: 700\n}\n}").unwrap();
        let mut chassis_only = units.clone();
        chassis_only.retain(|u| !u.get("data_path").is_some_and(|d| d.iter().any(|v| v.contains("/tank/"))));
        let mut c = wts_save::game::TextUnit { kind: "vehicle_accessory".into(), name: ".c".into(), fields: vec![] };
        c.set("data_path", "\"/def/vehicle/truck/volvo.vnl/chassis/c.sii\"");
        chassis_only.push(c);
        assert_eq!(stock_take::first_job_tank_liters(&vfs, &chassis_only), Some(700.0));
        let at = Placement { pos: [1.0, 2.0, 3.0], rot: [1.0, 0.0, 0.0, 0.0] };
        let job = FirstJob { cargo: "big_tyres".into(), source: ("bit_rd_wrk".into(), "barstow".into()), target: ("ai_car_whs".into(), "barstow".into()), cargo_kg: 1000.0, planned_km: 1, target_at: [5.0, 0.0, 5.0] };
        let start = CareerStart { hq_city: "barstow".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "volvo.vnl".into(), truck_at: at, trailer: Some(("scs.box.single_45f".into(), at, true)), job: Some(job), face: 1, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let mut game = first::game_with_truck(&start, &units).unwrap();
        let last = |g: &wts_save::game::GameSave| {
            let player = g.first("player").unwrap();
            let job = g.id(player, "current_job").unwrap().unwrap();
            let jb = g.block_of(&job).unwrap();
            let f = |k: &'static str| match g.get(jb, k).unwrap() {
                wts_save::bsii::Value::F32(b) => f32::from_bits(*b),
                wts_save::bsii::Value::U32(x) => *x as f32,
                wts_save::bsii::Value::I32(x) => *x as f32,
                v => panic!("{k}: {v:?}"),
            };
            (f("last_reported_fuel"), f("fuel_consumed"))
        };
        assert_eq!(last(&game), (0.0, 0.0), "before: the first save wrote 0");
        game.set_fuel(rel, tank).unwrap();
        assert_eq!(last(&game), (624.5 * rel, 0.0), "after: the tank's content, nothing consumed");
        drop(vfs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The install's own first-job trailer chain (OTS needs the game files): the `trailer` unit first, plated for the HQ's
    /// country, every accessory it names present, its load, and unique names.
    #[test]
    #[ignore = "needs the installed game"]
    fn first_job_trailer_units_from_the_install() {
        let vfs = wts_formats::vfs::Vfs::open(std::path::Path::new("F:/Steam/steamapps/common/American Truck Simulator")).expect("the install");
        let units = stock_take::first_job_trailer_units(&vfs, "trailer_def.lodeking.force_drop.single_48_3.dropdeck_f", "cargo.scaffolding", 9000.0, "bakersfield").unwrap();
        assert_eq!(units[0].kind, "trailer");
        assert!(units[0].get("license_plate").and_then(|p| p.first()).is_some_and(|p| p.trim_matches('"').ends_with("|california")), "{:?}", units[0].get("license_plate"));
        let mut names: Vec<&str> = units.iter().map(|u| u.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), units.len(), "unit names are unique");
        for u in units.iter().filter(|u| u.kind == "trailer") {
            for a in u.get("accessories").unwrap_or_default() {
                assert!(units.iter().any(|x| x.name == a.trim()), "accessory {a} of {} has no unit", u.name);
            }
        }
        assert!(units.iter().any(|u| u.kind.contains("cargo")), "the visible load");
        assert!(units.iter().any(|u| u.kind == "vehicle_wheel_accessory"), "wheels");
        let (truck, rel) = stock_take::first_job_truck_units(&vfs, "volvo_vnl", "bakersfield").unwrap();
        let tank = stock_take::first_job_tank_liters(&vfs, &truck).expect("the install's tank part");
        assert!(tank > 100.0 && rel > 0.0, "tank {tank} fuel {rel}");
    }

    #[test]
    fn career_history_replays_two_same_route_deliveries_and_reloads() {
        use wts_save::bsii::Value;
        use wts_save::first::{self, CareerStart, FirstJob};
        use wts_save::game::{DeliveryResult, Placement};

        let dir = std::env::temp_dir().join(format!("ots_career_history_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = Profile::create(&dir, &NewProfile { name: "Two Deliveries".into(), face: 1, male: true, map_path: "/map/usa.mbd".into() }, 1_796_659_578).unwrap();
        p.set_brand("volvo_vnr_e").unwrap();
        let pose = Placement { pos: [1.0, 2.0, 3.0], rot: [1.0, 0.0, 0.0, 0.0] };
        let trailer_name = "testbox";
        let job = FirstJob { cargo: "testcargo".into(), source: ("testsource".into(), "barstow".into()), target: ("testtarget".into(), "bakersfield".into()), cargo_kg: 1200.0, planned_km: 90, target_at: pose.pos };
        let source_game = first::game(&CareerStart { hq_city: "barstow".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "volvo.vnr_e".into(), truck_at: pose, trailer: None, job: None, face: 1, garages: vec!["barstow".into()], driver_pool: vec![], used: None, relations: [0; 20] }).unwrap();
        let slot = p.dir.join("save/autosave");
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(slot.join("info.sii"), first::info_text()).unwrap();
        p.write_game("autosave", "autosave", &source_game, "", 1_796_659_578).unwrap();

        // Just the generated definitions necessary for the second desktop take to use the real builder.
        for (file, body) in [
            ("def/city.sii", "SiiNunit\n{\ncity_data : city.barstow {\n country: california\n}\n}"),
            ("def/cargo/testcargo.sui", "cargo_data : cargo.testcargo {\n mass: 100\n}"),
            ("def/vehicle/trailer_storage.sii", "@include \"testbox.sii\""),
            ("def/vehicle/testbox.sii", "trailer : trailer.testbox {\n trailer_definition: trailer_def.testbox\n accessories[]: .part\n odometer: 0\n odometer_float_part: 0.0\n}\nvehicle_accessory : .part {\n data_path: \"/def/vehicle/trailer/testbox/data.sii\"\n}"),
            ("def/vehicle/trailer_defs/testbox.sii", "trailer_def : trailer_def.testbox {\n volume: 1\n}"),
            ("def/vehicle/truck_company/testtruck.sii", "vehicle : .truck {\n accessories[]: .part\n}\nvehicle_accessory : .part {\n data_path: \"/def/vehicle/truck/volvo.vnr_e/data.sii\"\n}"),
            ("def/vehicle/truck_desktop/volvo_vnr_e.sii", "vehicle : .truck {\n accessories[]: .part\n}\nvehicle_accessory : .part {\n data_path: \"/def/vehicle/truck/volvo.vnr_e/data.sii\"\n}"),
        ] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        let vfs = Arc::new(crate::save_quick::test_vfs(&dir));
        let offer = stock_take::OfferIn { cargo: "cargo.testcargo".into(), target: "testtarget.bakersfield".into(), units: 7, km: 95, ferry: 0, urgency: 0, variant: String::new(), trailer_definition: trailer_name.into(), company_truck: "testtruck".into(), expiration: 900 };
        let first_offer = stock_take::OfferIn { units: 2, km: 90, ..offer.clone() };
        let take = crate::save_quick::record(&vfs, "testsource.barstow", 3, 650, offer, 0, [None; 3]);

        let args = || vec!["--profile".into(), p.dir.display().to_string()];
        let mut hook = SaveHook::take(&mut args()).unwrap();
        let mut state = hook.loaded.clone().unwrap();
        let initial_take = crate::save_quick::record_first(&vfs, "testsource.barstow", 600, hook.first_take_brand().unwrap(), first_offer, 0, [None; 3]);
        let coupled = TrailerPose { placement: Some(pose), coupled: true };
        hook.note_take(initial_take, Progress::default(), coupled);
        let pre_take = write_stock_in(&p.dir, "autosave", &state, StockSlot::Job, StockSaveContext::capture(&hook, false)).unwrap();
        assert!(p.load_game(pre_take.file_name().unwrap().to_str().unwrap()).unwrap().summary().unwrap().job.is_none());
        state.job = Some(JobSave { city: "barstow".into(), seed: 0, offer: 0, stage: "driving".into(), driven_m: 0.0, stock: Some((job, trailer_name.into())), gps: None });
        let trailer = TrailerPose { placement: Some(pose), coupled: false };
        let progress = |minute, truck_m, trailer_m, real_s| Progress { hours: Some(minute as f32 / 60.0), truck_m, trailer_m, real_s };
        let a = progress(630, 525.0, 515.0, 61.0);
        let result = |pay, xp, parking| DeliveryResult { xp, pay, pay_before: pay, cargo_damage: 0.0, parking, teleported: false };
        hook.note_delivery(Some(result(406, 11, 1)), true, a, trailer, || unreachable!("the first take is recorded"));
        assert!(!hook.delivery_due(), "the first result saves on Continue");
        let mut delayed = StockSaveContext::capture(&hook, false);
        delayed.balance = 1906;
        delayed.money = Some(crate::fly::play::econ_hook::SaveMoney::fixture(1906, 11));
        let state_at = |mut state: SaveState, at: Progress| {
            (state.clock.hours, state.truck.odometer_m, state.trailer_m, state.real_s) = (at.hours, at.truck_m, at.trailer_m, at.real_s);
            state
        };
        let state_a = state_at(state.clone(), a);

        // No write of any kind occurs between the first delivery, the next take and its delivery.
        hook.note_take(take, progress(650, 525.0, 515.0, 95.0), coupled);
        let mut underway = StockSaveContext::capture(&hook, false);
        underway.balance = 1906;
        underway.money = Some(crate::fly::play::econ_hook::SaveMoney::fixture(1906, 11));
        let state_underway = state_at(state.clone(), progress(660, 825.0, 700.0, 115.0));
        let b = progress(682, 1530.0, 1505.0, 129.0);
        hook.note_delivery(Some(result(5100, 65, 3)), false, b, trailer, || unreachable!("source already loaded"));
        assert!(hook.delivery_due());
        hook.note_delivery(Some(result(9999, 99, 2)), false, b, trailer, || unreachable!("already delivered"));
        assert!(!hook.delivery_due(), "no duplicate autosave after delivery");
        state = state_at(state, b);

        let log = |g: &wts_save::game::GameSave| {
            let list = g.first("delivery_log").unwrap();
            g.ids(list, "entries").unwrap().into_iter().map(|id| {
                let Value::StrArr(fields) = g.get(g.block_of(&id).unwrap(), "params").unwrap() else { panic!("missing delivery params") };
                [0, 4, 5, 6, 11, 15, 23].map(|i| fields[i].parse::<i64>().unwrap())
            }).collect::<Vec<_>>()
        };
        write_stock_in(&p.dir, "autosave", &state_a, StockSlot::Quick, delayed).unwrap();
        let quick = p.load_game("quicksave").unwrap();
        assert_eq!(log(&quick).len(), 1);
        assert_eq!(&log(&quick)[0][..5], &[630, 11, 406, 10, 1]);
        assert_eq!(quick.summary().unwrap().money, 1906);

        let drive = write_stock_in(&p.dir, "autosave", &state_underway, StockSlot::Drive, underway).unwrap();
        let drive = p.load_game(drive.file_name().unwrap().to_str().unwrap()).unwrap();
        assert_eq!(log(&drive), log(&quick));
        let player = drive.first("player").unwrap();
        let active = drive.block_of(&drive.id(player, "current_job").unwrap().unwrap()).unwrap();
        assert_eq!((drive.int(active, "start_time").unwrap(), drive.int(active, "units_count").unwrap()), (650, 7));

        let check_final = |g: &wts_save::game::GameSave| {
            let logs = log(g);
            assert_eq!(logs.len(), 2);
            assert_eq!(&logs[0][..5], &[630, 11, 406, 10, 1]);
            assert_eq!(logs[1], [682, 65, 5100, 20, 3, 650, 7]);
            let company = g.block_of(&wts_save::text::parse_id("company.volatile.testtarget.bakersfield").unwrap()).unwrap();
            assert!(g.id(company, "delivered_trailer").unwrap().and_then(|id| g.block_of(&id).ok()).is_some());
            let totals = g.profile_mirror().unwrap();
            assert_eq!((totals.deliveries, totals.distance, totals.game_minutes, totals.real_minutes), (2, 30, 82, 2));
            let summary = g.summary().unwrap();
            assert_eq!((summary.job.is_none(), summary.money, summary.xp), (true, 7006, 76));
            let driver = g.first("driver_player").unwrap();
            let garage = g.block_of(&wts_save::text::parse_id("garage.barstow").unwrap()).unwrap();
            for owner in [driver, garage] {
                let profit = g.block_of(&g.id(owner, "profit_log").unwrap().unwrap()).unwrap();
                let data = g.ids(profit, "stats_data").unwrap();
                let revenues: Vec<_> = data.iter().map(|id| g.int(g.block_of(id).unwrap(), "revenue").unwrap()).collect();
                assert_eq!(revenues, [406, 5100]);
            }
        };
        let final_context = |run: &SaveHook| {
            let mut context = StockSaveContext::capture(run, false);
            context.balance = 7006;
            context.money = Some(crate::fly::play::econ_hook::SaveMoney::fixture(7006, 76));
            context
        };
        for _ in 0..2 {
            write_stock_in(&p.dir, "autosave", &state, StockSlot::Exit, final_context(&hook)).unwrap();
            check_final(&p.load_game("autosave").unwrap());
        }
        let reload = SaveHook::take(&mut args()).unwrap();
        assert!(reload.loaded.as_ref().unwrap().stock_job.is_none());
        write_stock_in(&p.dir, "autosave", reload.loaded.as_ref().unwrap(), StockSlot::Exit, final_context(&reload)).unwrap();
        check_final(&p.load_game("autosave").unwrap());
        drop((hook, vfs));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A new career written by `ots`, read back, delivered and read back again. Everything is made here.
    #[test]
    fn save_snapshot_survives_a_reload_and_later_delivery() {
        let dir = std::env::temp_dir().join(format!("ots_career_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let new = NewProfile { name: "Round Trip".into(), face: 1, male: true, map_path: "/map/usa.mbd".into() };
        let profile = Profile::create(&dir, &new, 1_796_659_578).unwrap();
        profile.set_brand("volvo_vnr_e").unwrap();
        set_initial(1500, vec!["jobs.quick".into(), "screen.bank".into()]);
        let source = Arc::new(StockSource::default());
        let context = |balance| StockSaveContext { source: source.clone(), history: Arc::default(), first_state: None, balance, money: None, flags: None, cutscene: false };

        let mut args = vec!["--profile".to_string(), profile.dir.display().to_string()];
        let mut hook = SaveHook::take(&mut args).unwrap();
        assert!(hook.loaded.is_none() && hook.first_save_due);
        assert!(hook.drive_timer(0.016), "first save is due on the first frame");
        assert!(!hook.drive_timer(0.016));

        let at = [-95851.0, 23.5, 12555.0];
        let cur = TruckState { position: at, orientation: Quat::from_rotation_y(-1.1).to_array(), ..TruckState::default() };
        let behind = TrailerState { position: [at[0] + 8.0, at[1], at[2] + 3.0], orientation: cur.orientation, ..TrailerState::default() };
        let first = wts_save::first::FirstJob {
            cargo: "dry_goods".into(),
            source: ("aml_rail_wrk".into(), "barstow".into()),
            target: ("wal_mkt".into(), "bakersfield".into()),
            cargo_kg: 12_000.0,
            planned_km: 208,
            target_at: [-100_000.0, 30.0, 9_000.0],
        };
        let trailer_def = "scs.box.single_53_3.dryvan".to_string();
        let job = |stage: &str| {
            (
                JobSave { city: "barstow".into(), seed: 7, offer: 2, stage: stage.into(), driven_m: 0.0, stock: Some((first.clone(), trailer_def.clone())), gps: None },
                DestinationSave { name: "w".into(), city: Some("bakersfield".into()), company: Some("wal_mkt".into()), position: first.target_at },
            )
        };
        let state = snapshot("usa", "volvo.vnr_e", &cur, &ResumeState::default(), 0.0, Some((12_000.0, &behind, true)), Some(10.0), 0.1, false, true, "clear", Some(job("driving")));
        let written = write_stock_in(&profile.dir, "autosave", &state, StockSlot::Exit, context(1500)).unwrap();
        for f in ["game.sii", "info.sii"] {
            assert!(written.join(f).is_file(), "{f}");
        }

        let back = load_stock(&profile.dir, "autosave").unwrap();
        assert_eq!(back.truck.name, "volvo.vnr_e");
        for i in 0..3 {
            assert!((back.truck.position[i] - at[i]).abs() < 0.05, "truck {i}");
        }
        for i in 0..4 {
            assert!((back.truck.orientation[i] - cur.orientation[i]).abs() < 1e-5, "rotation {i}");
        }
        let t = back.trailer.clone().unwrap();
        assert!(t.coupled && (t.position[0] - behind.position[0]).abs() < 0.05);
        assert_eq!(t.definition.as_deref(), Some(trailer_def.as_str()));
        let j = back.stock_job.clone().unwrap();
        assert_eq!((j.cargo, j.source, j.target, j.cargo_kg, j.planned_km), (first.cargo.clone(), first.source.clone(), first.target.clone(), 12_000.0, 208));
        assert_eq!(back.clock.hours, Some(10.0));
        let p = Profile::open(&profile.dir).unwrap();
        let game = p.load_game("autosave").unwrap();
        let sum = game.summary().unwrap();
        assert_eq!((sum.money, sum.xp, sum.game_time_min, sum.hq_city.as_str()), (1500, 0, 600, "barstow"));
        assert_eq!(p.saves()[0].slot, "autosave");

        // Delivered, trailer left: money kept, job gone, the log entry counted, the profile mirrored.
        let earlier = wts_save::game::DeliveryResult { xp: 50, pay: 877, pay_before: 877, cargo_damage: 0.0, parking: 1, teleported: false };
        let mut done = snapshot("usa", "volvo.vnr_e", &cur, &ResumeState::default(), 1000.0, Some((12_000.0, &behind, false)), Some(14.5), 0.1, false, false, "clear", Some(job("delivered")));
        done.real_s = 120.0;
        let mut pending = context(2377);
        test_deliver(&mut pending, &done, earlier);
        // A second delivery is requested before the first request is consumed.
        let later = wts_save::game::DeliveryResult { xp: 90, pay: 1320, pay_before: 1320, cargo_damage: 0.0, parking: 3, teleported: false };
        let mut next = context(3697);
        test_deliver(&mut next, &done, later);
        let captured = std::mem::replace(&mut pending, next);
        write_stock_in(&profile.dir, "autosave", &done, StockSlot::Delivery, captured).unwrap();
        assert_eq!(pending.balance, 3697);
        assert!(matches!(&pending.history[0], history::Event::Delivery { result: Some(r), .. } if r.pay == 1320));
        let after = load_stock(&profile.dir, "autosave").unwrap();
        assert!(after.stock_job.is_none() && after.trailer.is_none());
        assert_eq!(after.truck.name, "volvo.vnr_e", "the profile's truck after the company truck left");
        assert_eq!((after.clock.hours, after.view.as_str()), (Some(14.5), "interior"));
        let g = p.load_game("autosave").unwrap();
        assert_eq!(g.summary().unwrap().money, 2377);
        let log = g.first("delivery_log").unwrap();
        let entries = g.ids(log, "entries").unwrap();
        assert_eq!(entries.len(), 1);
        let entry = g.block_of(&entries[0]).unwrap();
        let wts_save::bsii::Value::StrArr(params) = g.get(entry, "params").unwrap() else { panic!("missing delivery log params") };
        assert_eq!((&*params[4], &*params[5], &*params[11]), ("50", "877", "1"));
        let m = g.profile_mirror().unwrap();
        assert_eq!((m.deliveries, m.distance, m.real_minutes, m.garages_small), (1, 19, 2, 1)); // the odometer carries a km only above 1.0
        assert_eq!(Profile::open(&profile.dir).unwrap().distance_km, 19);

        // menus-and-autosave.md 4.16 (round 9) and save-format-complete.md 5: loading writes no save, and a quit writes the
        // plain `autosave` whichever slot was loaded. A rotating slot stands for the numbered saves.
        let drive = write_stock_in(&profile.dir, "autosave", &done, StockSlot::Drive, context(2377)).unwrap();
        let slot = drive.file_name().unwrap().to_string_lossy().to_string();
        let stamp = |p: &Profile| p.saves().iter().map(|s| (s.slot.clone(), s.file_time)).collect::<Vec<_>>();
        let before = stamp(&Profile::open(&profile.dir).unwrap());
        for s in [slot.as_str(), "autosave"] {
            let mut args = vec!["--profile".to_string(), profile.dir.display().to_string(), "--save-slot".to_string(), s.to_string()];
            let mut hook = SaveHook::take(&mut args).unwrap();
            assert!(hook.loaded.is_some() && !hook.first_save_due, "{s}: a load of an existing save writes nothing at its finish");
            assert!(!hook.drive_timer(0.016), "{s}: no autosave on the first frame after a load");
            assert!(!hook.delivery_due(), "{s}");
        }
        assert_eq!(stamp(&Profile::open(&profile.dir).unwrap()), before, "loading changed a save");
        let mut args = vec!["--profile".to_string(), profile.dir.display().to_string(), "--save-slot".to_string(), slot.clone()];
        let hook = SaveHook::take(&mut args).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        hook.save_on_exit(&done);
        let after = Profile::open(&profile.dir).unwrap();
        let t = |name: &str| after.saves().iter().find(|s| s.slot == name).map(|s| s.file_time);
        assert_eq!(t(&slot), before.iter().find(|b| b.0 == slot).map(|b| b.1), "the loaded slot was rewritten by the quit");
        assert!(t("autosave") > before.iter().find(|b| b.0 == "autosave").map(|b| b.1), "quit did not write the plain autosave");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Tears down the save's job as stock does on a delivery (save-delivery.md 1.3): the delivery_log entry the
/// economy booked, then the job cleared and its trailer handed over. Each write starts from the save as loaded.
fn tear_down_delivered(game: &mut wts_save::game::GameSave, coupled: bool, noted: Option<wts_save::game::DeliveryResult>) -> Result<()> {
    let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
    if let Some(r) = noted {
        match game.job_log_entry(&r) {
            Ok(Some(e)) => {
                game.add_delivery_log_entry(e.0.clone(), true).map_err(err)?;
                if let Some(p) = wts_save::game::ProfitEntry::delivery(&e) {
                    game.add_profit_entry(p).map_err(err)?;
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("save: no delivery_log entry for this job: {e}"),
        }
    }
    game.finish_delivered_job(coupled).map_err(err)?;
    Ok(())
}

static DEADLINE_NEAR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The hard deadline is close (`play.rs`): the frame loop ends and the exit save is written.
pub fn set_deadline_near() {
    DEADLINE_NEAR.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn deadline_near() -> bool {
    DEADLINE_NEAR.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod trailer_lookup_tests {
    use super::*;

    /// A save trailer of a DLC (definition file `<name>.dlc_<x>.sii`) resolves to
    /// its files, so the "not found, the dry van stands in" warning is not printed for it. Skipped
    /// without the game install.
    #[test]
    fn save_trailer_in_a_dlc_definition_file_resolves() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new("F:/Steam/steamapps/common/American Truck Simulator")) else { return };
        let name = "lodeking.bril_flat.single_48_3.flatbed_alw";
        assert!(wts_freight::defs::TrailerDef::read(&vfs, &format!("{name}.sii")).is_empty(), "`<name>.sii` alone does not exist (the old lookup missed it)");
        let found = definition_files(&vfs, name);
        assert_eq!(found.len(), 1, "definition lookup");
        println!("definition file {:?}", found[0].file);
        let a = wts_freight::assets::resolve_all(&vfs, &found).into_iter().next().flatten().expect("files of the definition");
        println!("{a:?}");
        assert!(a.chassis.ends_with("ch_48_3a.sii") && a.body.ends_with("flat_48_aluwood.sii"), "{a:?}");
    }
}
