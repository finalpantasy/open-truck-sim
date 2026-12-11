//! Career desktop and job-list rules that are plain data or plain logic (spec desktop-jobs-complete.md).
//! Pure functions and constants; the UI crates read them. Rules still open stay with their RUN ids in the spec.

/// The two desktop screens `screen.index` selects between.
/// desktop-jobs-complete.md R1, DJ-07, 2.1: both run the same desktop script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopScreen {
    Full,
    Preview,
}

impl DesktopScreen {
    /// desktop-jobs-complete.md R1, DJ-07: screen ids `[data]`.
    pub fn id(self) -> &'static str {
        match self {
            DesktopScreen::Full => "screen.ind_full",
            DesktopScreen::Preview => "screen.ind_preview",
        }
    }
}

/// desktop-jobs-complete.md R1: both desktops run `/ui/desktop.sii` `[data]`.
pub const DESKTOP_SCRIPT: &str = "/ui/desktop.sii";

/// desktop-jobs-complete.md R1, DJ-07: a loaded career shows the full desktop `[measured]`. The rule for the other
/// cases was not read (accepted measured-only row), so they answer `None`.
pub fn desktop_screen(career_loaded: bool) -> Option<DesktopScreen> {
    career_loaded.then_some(DesktopScreen::Full)
}

/// Desktop screen config of the truck desktop `[data]`.
/// desktop-jobs-complete.md R3, DJ-08, 2.1.
pub struct DesktopConfig;

impl DesktopConfig {
    pub const NAME: &'static str = "truck";
    pub const BAR_FULL: &'static str = "/def/ui_desktop_ind_full.sii";
    pub const BAR_PREVIEW: &'static str = "/def/ui_desktop_ind_preview.sii";
    pub const NAVIGATION_BAR: &'static str = "/ui/!desc_navigation_bar.sii";
    pub const BACKGROUND: &'static str = "/ui/desktop_background.sii";
    pub const DISABLED_MAP_FLAGS: u32 = 0x0304_0000;

    /// The log line written when the desktop opens `[measured]`.
    pub fn switched_log_line() -> String {
        format!("Desktop screen config switched to '{}'", Self::NAME)
    }

    /// The bar file of a desktop screen.
    pub fn bar_file(screen: DesktopScreen) -> &'static str {
        match screen {
            DesktopScreen::Full => Self::BAR_FULL,
            DesktopScreen::Preview => Self::BAR_PREVIEW,
        }
    }
}

/// What a key or button does on the results screen. desktop-jobs-complete.md R16, 2.7 `[code]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultsAction {
    Continue,
}

/// desktop-jobs-complete.md R16: Escape on the results screen is Continue.
pub fn results_escape() -> ResultsAction {
    ResultsAction::Continue
}

/// The two market screens a new driver can see in the Jobs panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Market {
    Freight,
    Cargo,
}

impl Market {
    /// desktop-jobs-complete.md R19, 3.1 `[data]`: description file.
    pub fn desc_file(self) -> &'static str {
        match self {
            Market::Freight => "ui/company_job.sii",
            Market::Cargo => "ui/cargo_market.sii",
        }
    }
    /// desktop-jobs-complete.md R19, 3.1 `[data]`: screen title.
    pub fn title(self) -> &'static str {
        match self {
            Market::Freight => "FREIGHT MARKET",
            Market::Cargo => "CARGO MARKET",
        }
    }
}

/// desktop-jobs-complete.md R27, 4, QJ-12, QJ-13: after the first delivery both markets are locked (R8), so no take
/// path is reachable from the desktop.
pub fn market_take_reachable(_market: Market, first_delivery_done: bool) -> bool {
    !first_delivery_done
}

/// What the list's map has picked. desktop-jobs-complete.md QJ-06, QJ-01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MapPick {
    #[default]
    None,
    /// A city record index.
    City(u32),
    /// A company index.
    Company(u32),
}

/// One company as the collector sees it.
#[derive(Clone, Copy, Debug)]
pub struct CompanyFacts {
    pub index: u32,
    pub discovered: bool,
    /// State 2 is a closed road-works site.
    pub state: u8,
    pub city: u32,
    /// Non-empty city group id of the company's city, 0 when none.
    pub city_group: u32,
}

/// desktop-jobs-complete.md R20, QJ-02, QJ-06, 3.2; economy-complete 5.1 `[code+measured]` (settled 12-10, the reader
/// question in A:/dev/wts-re/notes/reader-questions.md; job-offers-answers 1 item 2 corrected): is the company used?
/// A picked company is the only one used, in any state. Otherwise it must not be in state 2, and it must be discovered
/// OR (a city is picked and the company is in that city or both cities share a non-empty group). With no city picked
/// (the default, and the only mode on the Freight Market) only discovered companies show.
/// `pick_city_group` is the picked city's group, 0 when it has none.
pub fn company_listed(c: &CompanyFacts, pick: MapPick, pick_city_group: u32) -> bool {
    match pick {
        MapPick::Company(i) => c.index == i,
        _ if c.state == 2 => false,
        MapPick::None => c.discovered,
        MapPick::City(city) => c.city == city || (c.city_group != 0 && c.city_group == pick_city_group),
    }
}

/// One offer slot as the collector sees it.
#[derive(Clone, Copy, Debug)]
pub struct OfferFacts {
    pub has_cargo: bool,
    pub expiration: u32,
    pub reserved_flag: u8,
    pub search_matches: bool,
    /// None when the destination is null.
    pub destination_state: Option<u8>,
}

/// desktop-jobs-complete.md QJ-02, QJ-01, 3.2: an offer is listed when the slot holds cargo, it expires after the minute
/// the list was started, the flag byte is 0, the search filter passes and the destination is null or not in state 2.
pub fn offer_listed(o: &OfferFacts, list_start_minute: u32) -> bool {
    o.has_cargo
        && o.expiration > list_start_minute
        && o.reserved_flag == 0
        && o.search_matches
        && o.destination_state != Some(2)
}

/// What the "Feature unlocked" bubble `desktop_tut_job` reads (firstjob-complete.md E R37).
#[derive(Clone, Copy, Debug)]
pub struct JobBubbleFacts {
    pub job_active: bool,
    /// Truck + bus + car delivery logs.
    pub deliveries: u32,
    /// Profile flag bit 24.
    pub flags: u32,
    pub quick_jobs_locked: bool,
    pub quick_jobs_visited: bool,
    /// The target screen's runtime state check (not read: the caller answers).
    pub target_state_ok: bool,
}

/// `player.flags` bit 24: the bubble was shown (R37).
pub const BUBBLE_JOB_SHOWN: u32 = 1 << 24;

/// R37: show the bubble linking `jobs.quick`. `Some(flags)` is the new flags (bit 24 set) when it shows. Where bit 24 is set
/// (on show or when Quick Job opens) is not separated in the spec; shown here on show.
#[allow(dead_code)] // the desktop bubble hook waits on FJ12-2
pub fn job_bubble(f: &JobBubbleFacts) -> Option<u32> {
    let show = !f.job_active && f.deliveries == 1 && f.flags & BUBBLE_JOB_SHOWN == 0 && !f.quick_jobs_locked && f.quick_jobs_visited && f.target_state_ok;
    show.then_some(f.flags | BUBBLE_JOB_SHOWN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn co(index: u32, discovered: bool, state: u8, city: u32, group: u32) -> CompanyFacts {
        CompanyFacts { index, discovered, state, city, city_group: group }
    }

    #[test]
    fn desktop_screen_ids_and_script() {
        // desktop-jobs-complete.md R1, DJ-07, 2.1
        assert_eq!(desktop_screen(true), Some(DesktopScreen::Full));
        assert_eq!(desktop_screen(false), None);
        assert_eq!(DesktopScreen::Full.id(), "screen.ind_full");
        assert_eq!(DesktopScreen::Preview.id(), "screen.ind_preview");
        assert_eq!(DESKTOP_SCRIPT, "/ui/desktop.sii");
    }

    #[test]
    fn desktop_config_files_and_log_line() {
        // desktop-jobs-complete.md R3, DJ-08
        assert_eq!(DesktopConfig::bar_file(DesktopScreen::Full), "/def/ui_desktop_ind_full.sii");
        assert_eq!(DesktopConfig::bar_file(DesktopScreen::Preview), "/def/ui_desktop_ind_preview.sii");
        assert_eq!(DesktopConfig::DISABLED_MAP_FLAGS, 0x03040000);
        assert_eq!(DesktopConfig::switched_log_line(), "Desktop screen config switched to 'truck'");
        assert_eq!(DesktopConfig::NAVIGATION_BAR, "/ui/!desc_navigation_bar.sii");
        assert_eq!(DesktopConfig::BACKGROUND, "/ui/desktop_background.sii");
    }

    #[test]
    fn results_escape_is_continue() {
        // desktop-jobs-complete.md R16
        assert_eq!(results_escape(), ResultsAction::Continue);
    }

    #[test]
    fn market_descs() {
        // desktop-jobs-complete.md R19, 3.1
        assert_eq!(Market::Freight.desc_file(), "ui/company_job.sii");
        assert_eq!(Market::Freight.title(), "FREIGHT MARKET");
        assert_eq!(Market::Cargo.desc_file(), "ui/cargo_market.sii");
        assert_eq!(Market::Cargo.title(), "CARGO MARKET");
    }

    #[test]
    fn markets_are_not_reachable_after_the_first_delivery() {
        // desktop-jobs-complete.md R27, QJ-12, QJ-13
        for m in [Market::Freight, Market::Cargo] {
            assert!(!market_take_reachable(m, true));
        }
    }

    #[test]
    fn a_new_driver_sees_discovered_companies_only() {
        // desktop-jobs-complete.md R20, QJ-02, 3.2: HQ city discovered, the rest not.
        let hq = co(0, true, 0, 7, 0);
        let far = co(1, false, 0, 9, 0);
        assert!(company_listed(&hq, MapPick::None, 0));
        assert!(!company_listed(&far, MapPick::None, 0));
        // a closed road-works site is never listed without a company pick
        assert!(!company_listed(&co(2, true, 2, 7, 0), MapPick::None, 0));
    }

    #[test]
    fn map_pick_filters_companies() {
        // desktop-jobs-complete.md QJ-06, R20
        let a = co(0, true, 0, 7, 0);
        let twin = co(1, true, 0, 8, 5);
        let other = co(2, true, 0, 9, 0);
        let hidden = co(3, false, 2, 4, 0);
        // city pick: same city or same non-empty group
        assert!(company_listed(&a, MapPick::City(7), 0));
        assert!(!company_listed(&other, MapPick::City(7), 0));
        assert!(company_listed(&twin, MapPick::City(6), 5));
        assert!(!company_listed(&other, MapPick::City(6), 0), "group 0 is empty, not a shared group");
        // a picked city also lists its undiscovered companies (economy-complete 5.1); state 2 stays out
        assert!(!company_listed(&hidden, MapPick::City(4), 0));
        let unseen = co(4, false, 0, 4, 0);
        assert!(company_listed(&unseen, MapPick::City(4), 0));
        assert!(!company_listed(&unseen, MapPick::None, 0));
        assert!(!company_listed(&unseen, MapPick::City(7), 0));
        // company pick: that company only, any state
        assert!(company_listed(&hidden, MapPick::Company(3), 0));
        assert!(!company_listed(&a, MapPick::Company(3), 0));
    }

    #[test]
    fn e_r37_job_bubble() {
        // firstjob-complete.md E R37: exactly one delivery, no job, bit 24 clear, Quick Jobs unlocked and not yet visited.
        let ok = JobBubbleFacts { job_active: false, deliveries: 1, flags: 12, quick_jobs_locked: false, quick_jobs_visited: true, target_state_ok: true };
        assert_eq!(job_bubble(&ok), Some(12 | (1 << 24)));
        assert_eq!(job_bubble(&JobBubbleFacts { deliveries: 2, ..ok }), None);
        assert_eq!(job_bubble(&JobBubbleFacts { job_active: true, ..ok }), None);
        assert_eq!(job_bubble(&JobBubbleFacts { flags: 12 | (1 << 24), ..ok }), None);
        assert_eq!(job_bubble(&JobBubbleFacts { quick_jobs_locked: true, ..ok }), None);
        assert_eq!(job_bubble(&JobBubbleFacts { quick_jobs_visited: false, ..ok }), None);
        assert_eq!(job_bubble(&JobBubbleFacts { target_state_ok: false, ..ok }), None);
    }

    #[test]
    fn offer_collector_guards_in_order() {
        // desktop-jobs-complete.md QJ-02, QJ-01
        let ok = OfferFacts { has_cargo: true, expiration: 868, reserved_flag: 0, search_matches: true, destination_state: None };
        assert!(offer_listed(&ok, 607));
        assert!(!offer_listed(&OfferFacts { has_cargo: false, ..ok }, 607));
        assert!(!offer_listed(&OfferFacts { expiration: 607, ..ok }, 607), "expiry must be later than the start minute");
        assert!(!offer_listed(&OfferFacts { reserved_flag: 1, ..ok }, 607));
        assert!(!offer_listed(&OfferFacts { search_matches: false, ..ok }, 607));
        assert!(!offer_listed(&OfferFacts { destination_state: Some(2), ..ok }, 607));
        assert!(offer_listed(&OfferFacts { destination_state: Some(0), ..ok }, 607));
    }
}
