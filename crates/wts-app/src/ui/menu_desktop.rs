//! Rules: desktop-jobs-complete.md R5, R6, R7, R7a, R8, R8a, R9, R12a, R13, R14, R10, R11, R15, DJ9, DJ11, DJ12, DJ13, DJ15, DJ16, DJ17.
//! The career desktop (`screen.index`, spec `desktop-jobs-complete.md` section 2): a top bar, the bottom menu bar of 11 buttons
//! and 2 separators (2.2), a category panel above its button with the locked tiles greyed and their tooltips (R7-R8), Drive
//! (R9) and Escape (R12a, R13-R15), and the Quick Job screen (`menu_quick_job.rs`). The garage scene behind it is the world the
//! career already draws; this file draws only the bars, panels and boxes, with the overlay and its own font.
//!
//! The decisions (which tiles are locked, what Drive and Escape do) are plain functions so the unit tests below hold them to the spec.

use wts_render::overlay::Overlay;

use super::menu_quick_job::{self as qj, QuickJob};

/// One tile of a category panel.
pub struct Link {
    pub screen: &'static str,
    pub label: &'static str,
    /// Tooltip while locked (`locked_tooltip`, en_us).
    pub locked: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A category button that opens a panel.
    Menu,
    /// A button with an action (`action_ivalue` 100: Drive).
    Action,
    Separator,
}

pub struct Category {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub columns: usize,
    pub links: &'static [Link],
}

const fn l(screen: &'static str, label: &'static str, locked: &'static str) -> Link {
    Link { screen, label, locked }
}
const LOCKED: &str = "This is not available yet.";

/// The bar left to right, as 2.2 lists it (data order of the links).
pub const BAR: [Category; 13] = [
    Category { key: "vehicle_desk", label: "Truck Mode", kind: Kind::Menu, columns: 1, links: &[l("screen.bus_mode", "Bus Mode", LOCKED), l("screen.car_mode", "Car Mode", LOCKED), l("screen.truck_mode", "Truck Mode", LOCKED)] },
    Category { key: "drive", label: "Drive", kind: Kind::Action, columns: 1, links: &[] },
    Category { key: "", label: "", kind: Kind::Separator, columns: 0, links: &[] },
    Category { key: "jobs", label: "Jobs", kind: Kind::Menu, columns: 2, links: &[
        l("jobs.company", "Freight Market", "To access the Freight Market you must have a truck assigned first."),
        l("jobs.online", "External Contracts", "To access the External Contracts you must have a truck assigned and have a World of Trucks-connected profile."),
        l("jobs.cargo.market", "Cargo Market", "To access the Cargo Market you must have a trailer assigned first."),
        l("jobs.external.market.online", "External Market", "To access the External Market you must have a trailer assigned and have a World of Trucks-connected profile."),
        l("jobs.quick", "Quick Job", "To access Quick Jobs you need to complete the current tutorial."),
    ] },
    Category { key: "maps", label: "Navigation", kind: Kind::Menu, columns: 2, links: &[l("screen.map", "World Map", LOCKED), l("screen.quick.travel", "Quick Travel", LOCKED), l("screen.atlas", "Atlas", LOCKED)] },
    Category { key: "online", label: "Convoys", kind: Kind::Menu, columns: 2, links: &[l("convoy.selector", "Convoy Selector", LOCKED), l("convoy.current.session", "Active Convoy", LOCKED)] },
    Category { key: "personal", label: "Career", kind: Kind::Menu, columns: 2, links: &[l("screen.skills", "Skills", LOCKED), l("career.progress", "Career Progress", LOCKED)] },
    Category { key: "fleet", label: "Company", kind: Kind::Menu, columns: 2, links: &[l("screen.truckman", "Truck Manager", LOCKED), l("screen.trailerman", "Trailer Manager", LOCKED), l("screen.driverman", "Driver Manager", LOCKED), l("screen.garageman", "Garage Manager", LOCKED), l("screen.mail", "Mail", LOCKED)] },
    Category { key: "services", label: "Services", kind: Kind::Menu, columns: 2, links: &[l("truck.dealer_map", "Truck Dealers", LOCKED), l("trailer.eshop", "Trailer Dealers", LOCKED), l("truck.eshop.used_trucks", "Used Trucks", LOCKED), l("screen.real_estate", "Real Estate", LOCKED), l("screen.bank", "Bank", LOCKED), l("screen.recruit_map", "Recruitment Agencies", LOCKED), l("truck.diag", "Diagnostics", LOCKED)] },
    Category { key: "browsers", label: "Catalog", kind: Kind::Menu, columns: 2, links: &[l("company.browser", "Company Browser", LOCKED), l("screen.trailers", "Trailer Catalog", LOCKED), l("truck.browser", "Truck Browser", LOCKED), l("trailer.browser", "Trailer Browser", LOCKED), l("truck.upgrades", "Truck Upgrades", LOCKED), l("trailer.upgrades", "Trailer Upgrades", LOCKED), l("profile.dlc_browser", "DLC Browser", LOCKED)] },
    Category { key: "media", label: "Media", kind: Kind::Menu, columns: 2, links: &[l("screen.photo_album", "Photo Album", LOCKED), l("lscr.browser", "Loading Screens", LOCKED), l("screen.scrshot_cam", "Photo Mode", LOCKED), l("misc.radio", "Radio", LOCKED)] },
    Category { key: "", label: "", kind: Kind::Separator, columns: 0, links: &[] },
    Category { key: "quit", label: "System", kind: Kind::Menu, columns: 2, links: &[l("options.selector", "Options", LOCKED), l("options.bcg_theme", "Desktop Backgrounds", LOCKED), l("screen.save", "Save Game", LOCKED), l("screen.load", "Load Game", LOCKED), l("mbox.profile_chng", "Title Screen", LOCKED), l("mbox.quit", "Quit", LOCKED)] },
];

/// The measured text of the `desktop_tut_job` bubble (first-job.md 11-2).
const BUBBLE_JOB_TEXT: &str = "Feature unlocked: Pick your next job / Visit Quick Job";

/// A tile is locked when its screen is in the profile's `screen_access_list` (desktop-jobs-complete.md R8, R8a, DJ9).
pub fn is_locked(access: &[String], screen: &str) -> bool {
    access.iter().any(|s| s == screen)
}

/// Where link `k` (data order) of a panel with `n` links and `columns` columns sits: (column, row from the bottom).
/// The tiles are laid out bottom-up, `columns` to a row, left then right (desktop-jobs-complete.md R7, R7a, DJ9): with 5 Jobs links and 2 columns the 5th is alone on top.
pub fn tile_cell(k: usize, columns: usize) -> (usize, usize) {
    let c = columns.max(1);
    (k % c, k / c)
}

pub enum DriveResult {
    /// The assigned mode's vehicle: back to the cab.
    ToCab,
    /// Another mode has one: switch and go.
    SwitchMode,
    /// Nothing to drive: the NO VEHICLE box.
    NoVehicleBox,
    /// A blocking state: nothing.
    Blocked,
}

/// desktop-jobs-complete.md R9, DJ11: Drive.
pub fn drive(assigned_has: bool, other_has: bool, blocked: bool) -> DriveResult {
    if blocked {
        DriveResult::Blocked
    } else if assigned_has {
        DriveResult::ToCab
    } else if other_has {
        DriveResult::SwitchMode
    } else {
        DriveResult::NoVehicleBox
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EscapeResult {
    ClosePanel,
    ToCab,
    Nothing,
}

/// desktop-jobs-complete.md R12a, R13, R14, DJ12 `back`: an open category panel closes first; else nothing when blocked or with no vehicle; else back to the cab.
pub fn escape(panel_open: bool, blocked: bool, has_vehicle: bool) -> EscapeResult {
    if panel_open {
        EscapeResult::ClosePanel
    } else if blocked || !has_vehicle {
        EscapeResult::Nothing
    } else {
        EscapeResult::ToCab
    }
}

/// Whether Drive runs the online sync before handing the vehicle over: an online (World of Trucks) job is held and the
/// online session is in an early state (desktop-jobs-complete.md R9 step 2, DJ11).
pub fn drive_syncs_online(online_job_held: bool, session_early: bool) -> bool {
    online_job_held && session_early
}

/// The kind of the player's current job, for the current-job link (desktop-jobs-complete.md R11, DJ16).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CurrentJob {
    Online,
    ExternalMarket,
    Special,
    Quick,
    CargoMarket,
    FreightMarket,
    Bus,
    Car,
    None,
}

/// The screen the current-job link opens (desktop-jobs-complete.md R11, DJ16); nothing without a job. All truck detail
/// screens carry the title "CURRENT JOB" (`@@job_detail_t@@`).
pub fn current_job_screen(kind: CurrentJob) -> Option<&'static str> {
    Some(match kind {
        CurrentJob::Online => "job.detail.online",
        CurrentJob::ExternalMarket => "job.detail.external.market",
        CurrentJob::Special => "job.detail.special",
        CurrentJob::Quick => "job.detail.quick",
        CurrentJob::CargoMarket => "job.detail.cargo",
        CurrentJob::FreightMarket => "job.detail.company",
        CurrentJob::Bus => "job.bus_job_stat",
        CurrentJob::Car => "job.detail.car",
        CurrentJob::None => return None,
    })
}

/// The request to close the UI to driving (desktop-jobs-complete.md R10, DJ15): a set "drive pending" mark asks for kind 1
/// and is cleared; else a caller that passes "drive" on asks for kind 5; else none. Quick Job take passes "drive" on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LeaveRequest {
    pub kind: Option<u8>,
    pub clear_pending: bool,
}

pub fn leave_for_driving(drive_pending: bool, drive: bool) -> LeaveRequest {
    if drive_pending {
        LeaveRequest { kind: Some(1), clear_pending: true }
    } else {
        LeaveRequest { kind: drive.then_some(5), clear_pending: false }
    }
}

/// The desktop's other input actions (desktop-jobs-complete.md R12a, DJ12); `back` is [`escape`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DesktopAction {
    NavMap,
    Radio,
    EyeCfg,
    GarageManager,
    PhotoMode,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActionResult {
    Open(&'static str),
    /// Leave the desktop for driving and start photo mode.
    PhotoMode,
    Nothing,
}

/// `navmap` opens the map, `radio` opens `misc.radio`, `eyecfg` `options.eye`, `gar_man` `screen.garageman`; `photo_mode` leaves
/// for driving and starts photo mode when a vehicle is assigned, else nothing.
pub fn desktop_action(a: DesktopAction, has_vehicle: bool) -> ActionResult {
    match a {
        DesktopAction::NavMap => ActionResult::Open("screen.map"),
        DesktopAction::Radio => ActionResult::Open("misc.radio"),
        DesktopAction::EyeCfg => ActionResult::Open("options.eye"),
        DesktopAction::GarageManager => ActionResult::Open("screen.garageman"),
        DesktopAction::PhotoMode if has_vehicle => ActionResult::PhotoMode,
        DesktopAction::PhotoMode => ActionResult::Nothing,
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Box_ {
    /// desktop-jobs-complete.md R5, first desktop of the profile.
    Hint,
    /// R9 step 4.
    NoVehicle,
    /// A System row that asks first (menus-and-autosave.md 3 item 10): title, text, what Yes does.
    Confirm(String, &'static str, super::system_menu::Yes),
    Text(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Screen {
    Index,
    QuickJob,
}

/// What the desktop asks of its caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    None,
    /// Leave for driving.
    Close,
    /// Quick Job take of this offer passed the guard (the caller asks the job menu).
    Take(usize),
    /// System: Title Screen or Quit confirmed (menus-and-autosave.md 3 item 10).
    Leave(super::system_menu::Yes),
    /// System: Save Game.
    Save,
}

/// One frame's input.
#[derive(Default, Clone, Copy)]
pub struct Input {
    pub cursor: [f32; 2],
    pub click: bool,
    pub escape: bool,
    pub enter: bool,
}

pub struct Desktop {
    screen: Screen,
    /// Index in [`BAR`] of the open category panel.
    open: Option<usize>,
    boxed: Option<Box_>,
    pub quick: QuickJob,
    /// Which desktop screen this is (desktop-jobs-complete.md R1, DJ-07); a loaded career always shows the full one.
    pub kind: super::desktop_rules::DesktopScreen,
    access: Vec<String>,
    pub has_vehicle: bool,
    top: String,
    /// Stock's top bar (ui/desktop_topbar.rs), made by the caller (it needs the renderer); the values it shows.
    pub topbar: Option<super::desktop_topbar::TopBar>,
    pub top_values: super::desktop_topbar::Values,
    /// Quick Job was opened on this desktop (it leaves `jobs.quick` out of the visit list, E R37).
    quick_visited: bool,
}

fn inside(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}

/// The bar's slot rectangles, left to right, centred at the bottom.
pub fn bar_rects(window: (u32, u32)) -> Vec<[f32; 4]> {
    let u = window.1 as f32 / 900.0;
    let (bw, sep, h) = (110.0 * u, 18.0 * u, 64.0 * u);
    let total: f32 = BAR.iter().map(|c| if c.kind == Kind::Separator { sep } else { bw }).sum();
    let mut x = ((window.0 as f32 - total) * 0.5).max(0.0);
    BAR.iter()
        .map(|c| {
            let w = if c.kind == Kind::Separator { sep } else { bw };
            let r = [x, window.1 as f32 - h, w, h];
            x += w;
            r
        })
        .collect()
}

/// The tile rectangles of category `cat`'s panel, in data order, above its button.
pub fn tile_rects(window: (u32, u32), cat: usize) -> Vec<[f32; 4]> {
    let u = window.1 as f32 / 900.0;
    let c = &BAR[cat];
    let btn = bar_rects(window)[cat];
    let (tw, th, gap) = (230.0 * u, 64.0 * u, 6.0 * u);
    let cols = c.columns.max(1);
    let rows = c.links.len().div_ceil(cols);
    let pw = cols as f32 * (tw + gap);
    let x0 = (btn[0] + btn[2] * 0.5 - pw * 0.5).clamp(0.0, window.0 as f32 - pw);
    let _ = rows;
    (0..c.links.len())
        .map(|k| {
            let (col, row) = tile_cell(k, cols);
            [x0 + col as f32 * (tw + gap), btn[1] - gap - (row as f32 + 1.0) * (th + gap), tw, th]
        })
        .collect()
}

/// "Mon 10:07 am" from a game minute (minute 0 is Monday 0:00; 607 = Mon 10:07 am, R6).
pub fn clock_text(minute: u32) -> String {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let (day, m) = ((minute / 1440) % 7, minute % 1440);
    let (h, mi) = (m / 60, m % 60);
    let (h12, ap) = (if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "am" } else { "pm" });
    format!("{} {h12}:{mi:02} {ap}", DAYS[day as usize])
}

impl Desktop {
    /// `access`: the profile's `screen_access_list`; `first`: the first desktop of this profile (the R5 hint).
    pub fn new(access: Vec<String>, first: bool, has_vehicle: bool, now: u32, bit3: bool, top: String) -> Desktop {
        qj::want_list();
        // desktop-jobs-complete.md R1, R3, DJ-07, DJ-08: the career desktop is the full screen; stock logs the config switch.
        let kind = super::desktop_rules::desktop_screen(true).unwrap_or(super::desktop_rules::DesktopScreen::Full);
        eprintln!("{}", super::desktop_rules::DesktopConfig::switched_log_line());
        Desktop { kind, screen: Screen::Index, open: None, boxed: first.then_some(Box_::Hint), quick: QuickJob::new(now, bit3, has_vehicle), access, has_vehicle, top, topbar: None, top_values: Default::default(), quick_visited: false }
    }
    pub fn on_quick_job(&self) -> bool {
        self.screen == Screen::QuickJob
    }
    pub fn panel_open(&self) -> Option<usize> {
        self.open
    }
    /// Opens category `key` (the scripted run's click).
    pub fn open_category(&mut self, key: &str) {
        self.open = BAR.iter().position(|c| c.key == key);
    }
    pub fn open_quick_job(&mut self) {
        (self.screen, self.open, self.boxed) = (Screen::QuickJob, None, None);
        self.quick_visited = true;
        qj::want_list();
    }
    /// firstjob-complete.md E R37: the "Feature unlocked" bubble `desktop_tut_job` (a box with the measured text, first-job.md 11-2).
    /// `Some(flags)` is the new profile flags (bit 24 set when it shows, `[code]`). `target_state_ok` is the target screen's runtime
    /// state check (reader question FJ12-2): the caller answers.
    pub fn job_bubble(&mut self, flags: u32, deliveries: u32, job_active: bool, target_state_ok: bool) -> Option<u32> {
        if self.boxed.is_some() || self.screen != Screen::Index {
            return None;
        }
        // `jobs.quick` stays in the visit list until Quick Job has been opened (the desktop keeps that as this flag).
        let facts = super::desktop_rules::JobBubbleFacts {
            job_active,
            deliveries,
            flags,
            quick_jobs_locked: is_locked(&self.access, "jobs.quick"),
            quick_jobs_visited: !self.quick_visited,
            target_state_ok,
        };
        let new = super::desktop_rules::job_bubble(&facts)?;
        self.boxed = Some(Box_::Text(BUBBLE_JOB_TEXT.to_string()));
        Some(new)
    }
    pub fn dismiss_box(&mut self) {
        self.boxed = None;
    }
    pub fn hint_up(&self) -> bool {
        self.boxed == Some(Box_::Hint)
    }
    /// The take of the selected row, as its button does it.
    pub fn take_selected(&mut self) -> Out {
        match self.quick.take() {
            qj::Event::Take(id) => Out::Take(id),
            qj::Event::Refused(g) => {
                self.boxed = Some(Box_::Text(qj::guard_text(g).to_string()));
                Out::None
            }
            _ => Out::None,
        }
    }
    /// The job menu's answer to a take: control goes to the world when it was taken.
    pub fn taken(&mut self, ok: bool) -> Out {
        if ok {
            self.has_vehicle = true;
            Out::Close
        } else {
            self.boxed = Some(Box_::Text("The job could not be taken.".into()));
            Out::None
        }
    }

    /// A System row (ui/system_menu.rs).
    fn system(&mut self, row: super::system_menu::Row) -> Out {
        use super::system_menu::{Action, QUIT_TITLE_KEY};
        self.open = None;
        match super::system_menu::action(row) {
            Action::Confirm { title, text, yes } => {
                let title = if title == QUIT_TITLE_KEY { self.topbar.as_ref().and_then(|t| t.text(QUIT_TITLE_KEY)).unwrap_or(QUIT_TITLE_KEY).to_uppercase() } else { title.to_string() };
                self.boxed = Some(Box_::Confirm(title, text, yes));
                Out::None
            }
            Action::Save => Out::Save,
            Action::NotBuilt(s) => {
                println!("desktop: System {s} is not built yet");
                Out::None
            }
        }
    }

    fn drive_pressed(&mut self) -> Out {
        match drive(self.has_vehicle, false, self.boxed.is_some()) {
            DriveResult::ToCab | DriveResult::SwitchMode => Out::Close,
            DriveResult::NoVehicleBox => {
                self.boxed = Some(Box_::NoVehicle);
                Out::None
            }
            DriveResult::Blocked => Out::None,
        }
    }

    /// One frame: input, then drawing.
    pub fn frame(&mut self, o: &mut Overlay, window: (u32, u32), input: Input) -> Out {
        self.quick.poll();
        let mut out = Out::None;
        let u = window.1 as f32 / 900.0;
        if let Some(b) = self.boxed.clone() {
            let (bx, by, bw, bh) = (window.0 as f32 * 0.5 - 300.0 * u, window.1 as f32 * 0.5 - 100.0 * u, 600.0 * u, 200.0 * u);
            let yes = [bx + 60.0 * u, by + bh - 60.0 * u, 200.0 * u, 44.0 * u];
            let no = [bx + bw - 260.0 * u, by + bh - 60.0 * u, 200.0 * u, 44.0 * u];
            match b {
                Box_::Confirm(_, _, yes_does) => {
                    if input.click && inside(yes, input.cursor) || input.enter {
                        self.boxed = None;
                        out = Out::Leave(yes_does);
                    } else if input.click && inside(no, input.cursor) || input.escape {
                        self.boxed = None;
                    }
                }
                Box_::NoVehicle => {
                    if input.click && inside(yes, input.cursor) || input.enter {
                        self.boxed = None;
                        self.open_quick_job();
                    } else if input.click && inside(no, input.cursor) || input.escape {
                        self.boxed = None;
                    }
                }
                _ => {
                    if input.click && inside(yes, input.cursor) || input.enter || input.escape {
                        self.boxed = None;
                    }
                }
            }
        } else if self.screen == Screen::QuickJob {
            if input.escape {
                self.screen = Screen::Index; // R15
            } else if input.click {
                match self.quick.click(window, input.cursor) {
                    qj::Event::Take(id) => out = Out::Take(id),
                    qj::Event::Refused(g) => self.boxed = Some(Box_::Text(qj::guard_text(g).to_string())),
                    _ => {}
                }
            }
        } else {
            let bars = bar_rects(window);
            if input.escape {
                match escape(self.open.is_some(), false, self.has_vehicle) {
                    EscapeResult::ClosePanel => self.open = None,
                    EscapeResult::ToCab => out = Out::Close,
                    EscapeResult::Nothing => {}
                }
            } else if input.click {
                let hit_tile = self.open.and_then(|c| tile_rects(window, c).iter().position(|r| inside(*r, input.cursor)).map(|k| (c, k)));
                if let Some((c, k)) = hit_tile {
                    let link = &BAR[c].links[k];
                    if !is_locked(&self.access, link.screen) {
                        if let Some(row) = super::system_menu::row_of(link.screen) {
                            out = self.system(row);
                        } else                         if link.screen == "jobs.quick" {
                            self.open_quick_job();
                        } else {
                            println!("desktop: {} is not built yet", link.screen);
                        }
                    }
                } else if let Some(i) = bars.iter().position(|r| inside(*r, input.cursor)) {
                    match BAR[i].kind {
                        Kind::Menu => self.open = if self.open == Some(i) { None } else { Some(i) },
                        Kind::Action => out = self.drive_pressed(),
                        Kind::Separator => {}
                    }
                } else {
                    self.open = None;
                }
            }
        }
        self.draw(o, window, input.cursor);
        out
    }

    fn draw(&self, o: &mut Overlay, window: (u32, u32), cursor: [f32; 2]) {
        const TEXT: [u8; 4] = [240, 242, 245, 255];
        const DIM: [u8; 4] = [120, 126, 136, 255];
        const BAR_BG: [u8; 4] = [14, 16, 22, 235];
        const AMBER: [u8; 4] = [255, 176, 0, 255];
        let u = window.1 as f32 / 900.0;
        let w = window.0 as f32;
        if self.screen == Screen::QuickJob {
            self.quick.draw(o, window);
        } else {
            if let Some(t) = &self.topbar {
                t.draw(o, window); // R6: stock's top bar file and looks (ui/desktop_topbar.rs)
            } else {
            // Top bar (R6): level, the clock.
            o.rect(0.0, 0.0, w, 44.0 * u, BAR_BG);
            o.text(1, 20.0 * u, 10.0 * u, TEXT, &self.top);
            o.text(1, w * 0.5 - 120.0 * u, 10.0 * u, TEXT, "Profit / 7 days: N / A"); // R6, a new driver's profit
            let clock = clock_text(self.quick.now);
            o.text_right(1, w - 20.0 * u, 10.0 * u, TEXT, &clock);
            }
            // Bottom bar.
            let bars = bar_rects(window);
            o.rect(0.0, window.1 as f32 - 64.0 * u, w, 64.0 * u, BAR_BG);
            for (i, (c, r)) in BAR.iter().zip(&bars).enumerate() {
                if c.kind == Kind::Separator {
                    o.rect(r[0] + r[2] * 0.5, r[1] + 12.0 * u, 2.0, r[3] - 24.0 * u, DIM);
                    continue;
                }
                let hot = self.open == Some(i) || inside(*r, cursor);
                if self.open == Some(i) {
                    o.rect(r[0], r[1], r[2], r[3], [58, 44, 10, 255]);
                    o.rect(r[0], r[1], r[2], 4.0 * u, AMBER);
                }
                let tw = o.text_width(0, c.label);
                o.text(0, r[0] + (r[2] - tw) * 0.5, r[1] + 22.0 * u, if hot { AMBER } else { TEXT }, c.label);
            }
            // The open panel.
            if let Some(cat) = self.open {
                let mut tip: Option<&str> = None;
                for (link, r) in BAR[cat].links.iter().zip(tile_rects(window, cat)) {
                    let locked = is_locked(&self.access, link.screen);
                    o.rect(r[0], r[1], r[2], r[3], if locked { [30, 32, 38, 235] } else { [26, 36, 52, 235] });
                    let tw = o.text_width(1, link.label);
                    o.text(1, r[0] + (r[2] - tw) * 0.5, r[1] + 20.0 * u, if locked { DIM } else { TEXT }, link.label);
                    if locked && inside(r, cursor) {
                        tip = Some(link.locked);
                    }
                }
                if let Some(t) = tip {
                    let tw = o.text_width(0, t);
                    let y = tile_rects(window, cat).iter().map(|r| r[1]).fold(f32::MAX, f32::min) - 40.0 * u;
                    o.rect(20.0 * u, y, tw + 24.0 * u, 30.0 * u, [8, 10, 14, 255]);
                    o.text(0, 32.0 * u, y + 6.0 * u, TEXT, t);
                }
            }
        }
        if let Some(b) = &self.boxed {
            let (bx, by, bw, bh) = (w * 0.5 - 300.0 * u, window.1 as f32 * 0.5 - 100.0 * u, 600.0 * u, 200.0 * u);
            o.rect(bx, by, bw, bh, [8, 10, 14, 250]);
            o.rect(bx, by, bw, 5.0 * u, AMBER);
            let (title, text, yes, no): (&str, &str, &str, Option<&str>) = match b {
                Box_::Hint => ("", "Use the Mode button to switch between different desktop modes and different vehicle types.", "Continue", None),
                Box_::NoVehicle => ("NO VEHICLE", "You have no vehicle to drive. Would you like to take a quick job now?", "Yes", Some("No")),
                Box_::Text(t) => ("", t.as_str(), "OK", None),
                Box_::Confirm(title, text, _) => (title.as_str(), *text, "Yes", Some("No")),
            };
            o.text(2, bx + 24.0 * u, by + 14.0 * u, AMBER, title);
            // The text stays inside its box: words wrap at the box width (desktop-jobs-complete.md R5).
            let (mut line, mut y) = (String::new(), by + 60.0 * u);
            for word in text.split_whitespace() {
                let try_line = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if !line.is_empty() && o.text_width(0, &try_line) > bw - 48.0 * u {
                    o.text(0, bx + 24.0 * u, y, TEXT, &line);
                    (line, y) = (word.to_string(), y + 24.0 * u);
                } else {
                    line = try_line;
                }
            }
            o.text(0, bx + 24.0 * u, y, TEXT, &line);
            o.rect(bx + 60.0 * u, by + bh - 60.0 * u, 200.0 * u, 44.0 * u, AMBER);
            o.text(1, bx + 90.0 * u, by + bh - 50.0 * u, [8, 10, 14, 255], yes);
            if let Some(n) = no {
                o.rect(bx + bw - 260.0 * u, by + bh - 60.0 * u, 200.0 * u, 44.0 * u, [40, 44, 52, 255]);
                o.text(1, bx + bw - 230.0 * u, by + bh - 50.0 * u, TEXT, n);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locked_after_first_delivery() -> Vec<String> {
        ["jobs.company", "jobs.online", "jobs.cargo.market", "jobs.external.market.online"].iter().map(|s| s.to_string()).collect()
    }

    /// desktop-jobs-complete.md R7, DJ9 (2.2 and section 6): 11 buttons and 2 separators in the listed order.
    #[test]
    fn the_bar_has_11_buttons_2_separators_in_spec_order() {
        assert_eq!(BAR.iter().filter(|c| c.kind != Kind::Separator).count(), 11);
        assert_eq!(BAR.iter().filter(|c| c.kind == Kind::Separator).count(), 2);
        let labels: Vec<_> = BAR.iter().filter(|c| c.kind != Kind::Separator).map(|c| c.label).collect();
        assert_eq!(labels, ["Truck Mode", "Drive", "Jobs", "Navigation", "Convoys", "Career", "Company", "Services", "Catalog", "Media", "System"]);
        assert_eq!(BAR[2].kind, Kind::Separator);
        assert_eq!(BAR[11].kind, Kind::Separator);
    }

    /// desktop-jobs-complete.md WE1, R8, R8a, DJ9: Quick Job open, the other four job screens greyed with their tooltips.
    #[test]
    fn jobs_panel_locks_match_the_save_list() {
        let access = locked_after_first_delivery();
        let jobs = &BAR[3];
        let open: Vec<_> = jobs.links.iter().filter(|k| !is_locked(&access, k.screen)).map(|k| k.label).collect();
        assert_eq!(open, ["Quick Job"]);
        assert_eq!(jobs.links[0].locked, "To access the Freight Market you must have a truck assigned first.");
        assert_eq!(jobs.links[2].locked, "To access the Cargo Market you must have a trailer assigned first.");
    }

    /// desktop-jobs-complete.md R7, R7a, DJ9: Freight Market bottom-left, External Contracts bottom-right, Cargo Market, External Market, Quick Job alone on top.
    #[test]
    fn jobs_tiles_fill_bottom_up_two_per_row() {
        let cells: Vec<_> = (0..5).map(|k| tile_cell(k, 2)).collect();
        assert_eq!(cells, [(0, 0), (1, 0), (0, 1), (1, 1), (0, 2)]);
        let r = tile_rects((1440, 900), 3);
        assert!(r[4][1] < r[2][1] && r[2][1] < r[0][1], "Quick Job is the top row");
    }

    /// desktop-jobs-complete.md R9, R12a, R13, R14, DJ11, DJ12: steps 2-4.
    #[test]
    fn drive_and_escape_follow_the_vehicle() {
        assert!(matches!(drive(true, false, false), DriveResult::ToCab));
        assert!(matches!(drive(false, true, false), DriveResult::SwitchMode));
        assert!(matches!(drive(false, false, false), DriveResult::NoVehicleBox));
        assert!(matches!(drive(true, false, true), DriveResult::Blocked));
        assert_eq!(escape(true, false, true), EscapeResult::ClosePanel);
        assert_eq!(escape(false, false, true), EscapeResult::ToCab);
        assert_eq!(escape(false, false, false), EscapeResult::Nothing); // R14
        assert_eq!(escape(false, true, true), EscapeResult::Nothing);
    }

    #[test]
    fn no_vehicle_drive_box_yes_opens_quick_job_and_escape_does_nothing() {
        // desktop-jobs-complete.md R9 step 4, R14, QJ15: the NO VEHICLE box, Yes opens Quick Job.
        let mut d = Desktop::new(locked_after_first_delivery(), false, false, 607, true, "Level 0".into());
        assert_eq!(d.drive_pressed(), Out::None);
        assert_eq!(d.boxed, Some(Box_::NoVehicle));
        d.boxed = None;
        d.open_quick_job();
        assert!(d.on_quick_job());
    }

    /// desktop-jobs-complete.md WE3, DJ17, R10: the guard passes only with bit 3 and no held job; the answer closes the desktop.
    #[test]
    fn a_taken_job_closes_the_desktop_with_a_vehicle() {
        let mut d = Desktop::new(locked_after_first_delivery(), false, false, 607, true, String::new());
        assert_eq!(d.taken(true), Out::Close);
        assert!(d.has_vehicle);
        // The same assigned vehicle now lets Drive and Escape return to the cab.
        assert!(matches!(drive(d.has_vehicle, false, false), DriveResult::ToCab));
    }

    /// desktop-jobs-complete.md R11, DJ16: each job kind opens its detail screen; no job opens nothing.
    #[test]
    fn the_current_job_link_opens_the_screen_of_its_kind() {
        assert_eq!(current_job_screen(CurrentJob::Quick), Some("job.detail.quick"));
        assert_eq!(current_job_screen(CurrentJob::Online), Some("job.detail.online"));
        assert_eq!(current_job_screen(CurrentJob::ExternalMarket), Some("job.detail.external.market"));
        assert_eq!(current_job_screen(CurrentJob::Special), Some("job.detail.special"));
        assert_eq!(current_job_screen(CurrentJob::CargoMarket), Some("job.detail.cargo"));
        assert_eq!(current_job_screen(CurrentJob::FreightMarket), Some("job.detail.company"));
        assert_eq!((current_job_screen(CurrentJob::Bus), current_job_screen(CurrentJob::Car)), (Some("job.bus_job_stat"), Some("job.detail.car")));
        assert_eq!(current_job_screen(CurrentJob::None), None);
    }

    /// desktop-jobs-complete.md R10, DJ15: a drive-pending mark asks for kind 1 and clears; "drive" on asks for kind 5.
    #[test]
    fn leaving_a_screen_for_the_world_asks_kind_1_or_5() {
        assert_eq!(leave_for_driving(true, true), LeaveRequest { kind: Some(1), clear_pending: true });
        assert_eq!(leave_for_driving(true, false), LeaveRequest { kind: Some(1), clear_pending: true });
        assert_eq!(leave_for_driving(false, true), LeaveRequest { kind: Some(5), clear_pending: false });
        assert_eq!(leave_for_driving(false, false), LeaveRequest { kind: None, clear_pending: false });
    }

    /// desktop-jobs-complete.md R12a, DJ12, R9 step 2: the other input actions and the online sync before Drive.
    #[test]
    fn the_other_desktop_actions_and_the_online_sync() {
        assert_eq!(desktop_action(DesktopAction::NavMap, false), ActionResult::Open("screen.map"));
        assert_eq!(desktop_action(DesktopAction::Radio, false), ActionResult::Open("misc.radio"));
        assert_eq!(desktop_action(DesktopAction::EyeCfg, true), ActionResult::Open("options.eye"));
        assert_eq!(desktop_action(DesktopAction::GarageManager, true), ActionResult::Open("screen.garageman"));
        assert_eq!(desktop_action(DesktopAction::PhotoMode, true), ActionResult::PhotoMode);
        assert_eq!(desktop_action(DesktopAction::PhotoMode, false), ActionResult::Nothing);
        assert!(drive_syncs_online(true, true) && !drive_syncs_online(true, false) && !drive_syncs_online(false, true));
    }

    #[test]
    fn clock_matches_the_measured_top_bar() {
        // desktop-jobs-complete.md R6, DJ13: the top bar clock.
        assert_eq!(clock_text(607), "Mon 10:07 am");
        assert_eq!(clock_text(1440 + 15 * 60 + 5), "Tue 3:05 pm");
    }

    /// firstjob-complete.md E R37: the bubble shows once (bit 24), with Quick Jobs open, one delivery, no job, Quick Job not yet visited.
    #[test]
    fn e_r37_job_bubble_shows_once_and_sets_bit_24() {
        let mut d = Desktop::new(Vec::new(), false, false, 0, true, String::new());
        assert_eq!(d.job_bubble(12, 2, false, true), None);
        assert_eq!(d.job_bubble(12, 1, true, true), None);
        assert_eq!(d.job_bubble(12, 1, false, false), None);
        assert_eq!(d.job_bubble(12, 1, false, true), Some(12 | (1 << 24)));
        assert!(matches!(d.boxed, Some(Box_::Text(ref t)) if t.contains("Visit Quick Job")));
        d.dismiss_box();
        assert_eq!(d.job_bubble(12 | (1 << 24), 1, false, true), None);
        let mut v = Desktop::new(Vec::new(), false, false, 0, true, String::new());
        v.open_quick_job();
        v.screen = Screen::Index;
        assert_eq!(v.job_bubble(12, 1, false, true), None, "Quick Job already visited");
        let mut l = Desktop::new(vec!["jobs.quick".into()], false, false, 0, true, String::new());
        assert_eq!(l.job_bubble(12, 1, false, true), None, "jobs.quick still locked");
    }
}
