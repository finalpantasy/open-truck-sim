//! Load-side and special-write rules of `save-format-complete.md` as pure functions (no files): the load
//! order of 7.1, the start router (L16), the reset cases (7.3, L11, L11b), the actor order after a reset
//! (L12), the reset reason order (L6, L15), the `company_check_hash` count (L9), the load finish (L13, L14),
//! quick load (L17), special-transport writes (S06, S06b, S05b), the write list (6.1, S23) and the profiles
//! backup (S16). Not built: the per-step effects of the version upgrades (L05, unread), the stored value after
//! an unknown-field warning (L15, unread) and the CityHash64 of the hash (only its count part).

use crate::rules::{ResetReason, SlotType};

/// One stage of a load, in stock's order (7.1 steps 2 to 10; L05 to L08, L13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadStep {
    MapLoaded,
    ReadGameSii,
    VersionCheck,
    ReferencedObjectCheck,
    RouteData,
    BusStopOfferCleanup,
    DriverPoolFix,
    CompanyAndGarageLinking,
    CompanyCheckHashTest,
    NavigationCache,
    LoadFinish,
    GarageUpdate,
    ActorCreated,
    ResetPopup,
}

/// The order of 7.1. The popup only exists when a reset happened; step 7 follows step 6 even after a reset.
pub fn load_steps(reset: bool) -> Vec<LoadStep> {
    use LoadStep::*;
    let mut v = vec![
        MapLoaded, ReadGameSii, VersionCheck, ReferencedObjectCheck, RouteData, BusStopOfferCleanup, DriverPoolFix,
        CompanyAndGarageLinking, CompanyCheckHashTest, NavigationCache, LoadFinish, GarageUpdate, ActorCreated,
    ];
    if reset {
        v.push(ResetPopup);
    }
    v
}

/// What the loader found; the first matching reason is logged as "Economy reset - <reason>" (7.1, L06).
#[derive(Clone, Copy, Debug, Default)]
pub struct Findings {
    pub version_below_current: bool,
    pub referenced_object_missing: bool,
    pub company_mismatch: bool,
    pub illegal_trailer: bool,
    pub missing_hq_garage: bool,
    pub forced: bool,
}

/// The reset reason, in the order of the load steps (version at 4, objects at 5, company and garage checks at 6).
pub fn reset_reason(f: Findings) -> Option<ResetReason> {
    if f.version_below_current {
        Some(ResetReason::VersionChanged)
    } else if f.referenced_object_missing {
        Some(ResetReason::ReferencedObjectMissing)
    } else if f.company_mismatch {
        Some(ResetReason::CompanyMismatch)
    } else if f.illegal_trailer {
        Some(ResetReason::IllegalTrailer)
    } else if f.missing_hq_garage {
        Some(ResetReason::MissingHqGarage)
    } else if f.forced {
        Some(ResetReason::Override)
    } else {
        None
    }
}

/// How a load treats a problem in the file (7.1 notes, L15).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadFault {
    /// A unit name part over 12 characters: the whole file fails, no reset.
    FileFails,
    /// A missing def or cargo: error and warning logged, then step 5 resets.
    DanglingPointer,
}

pub fn fault_outcome(f: LoadFault) -> (bool, Option<ResetReason>) {
    match f {
        LoadFault::FileFails => (false, None),
        LoadFault::DanglingPointer => (true, Some(ResetReason::ReferencedObjectMissing)),
    }
}

/// A unit name part longer than this fails the file (7.1).
pub const NAME_PART_MAX: usize = 12;

pub fn name_part_fault(part: &str) -> Option<LoadFault> {
    (part.len() > NAME_PART_MAX).then_some(LoadFault::FileFails)
}

/// `company_check_hash` count part (L09, measured): the company item's spawn nodes whose flag low nibble is 5.
/// The package part is the empty string on ATS; the hash over both is CityHash64 v1.0 (not built here).
pub fn company_check_count(spawn_node_flags: &[u32]) -> u32 {
    spawn_node_flags.iter().filter(|f| **f & 0xF == 5).count() as u32
}

/// Where the player lands after a reset (7.3 item 6; L11, L11b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetCase {
    /// Quick job, first delivery not done: a new first job with a fresh company truck and trailer.
    A,
    /// An owned vehicle exists: the Quick Travel screen.
    B,
    /// Quick job, first delivery done, no vehicle: the desktop, no truck.
    C,
}

pub fn reset_case(owned_vehicle: bool, first_delivery_done: bool) -> ResetCase {
    if owned_vehicle {
        ResetCase::B
    } else if first_delivery_done {
        ResetCase::C
    } else {
        ResetCase::A
    }
}

/// Case B Quick Travel (N2): $0, service points only; several service items in one prefab use the first in
/// sector order, which is the lowest uid (all 1,389 multi-service prefabs, `[measured]`).
pub const QUICK_TRAVEL_COST: u32 = 0;

pub fn quick_travel_node(service_uids: &[u64]) -> Option<u64> {
    service_uids.iter().copied().min()
}

/// Log lines of a reset load, in order (L12; N3). Quick-job careers place the job and truck, save, then warn;
/// owned-truck careers go to Quick Travel with no warning and no save.
pub fn reset_log_order(case: ResetCase) -> &'static [&'static str] {
    match case {
        ResetCase::B => &[
            "Economy reset", "Road network navigation caching", "Current profile saved.", "Garage update",
            "[actor] Initialized", "desktop truck", "Quick Travel",
        ],
        _ => &["First job selected", "[actor] Vehicle suspension class is heavy.", "[actor] Initialized", "Game save completed", "Incompatible save game loaded."],
    }
}

/// Player flag bits (7.3 items 2 and 4).
pub const FLAG_INTRO_SEEN: i64 = 1 << 2;
pub const FLAG_FIRST_DELIVERY: i64 = 1 << 3;
pub const FLAG_BIT_5: i64 = 1 << 5;
pub const FLAG_BIT_23: i64 = 1 << 23;

/// `player.flags` after a reset: bit 23 cleared; with a current job and bit 3 clear, bit 2 cleared too.
pub fn reset_player_flags(flags: i64, had_current_job: bool) -> i64 {
    let mut f = flags & !FLAG_BIT_23;
    if had_current_job && flags & FLAG_FIRST_DELIVERY == 0 {
        f &= !FLAG_INTRO_SEEN;
    }
    f
}

/// Stored cab and camera fields after a reset on a quick job (7.3 item 3).
pub const RESET_CAB_FIELDS: [(&str, i64); 8] = [
    ("stored_camera_mode", 2), ("stored_actor_state", 0), ("stored_high_beam_style", 0), ("stored_actor_wiper_mode", 0),
    ("stored_actor_retarder", 0), ("stored_display_mode_on_dashboard", 0), ("stored_display_mode_on_gps", 0), ("stored_dashboard_map_mode", 1),
];

/// What a load puts the player into (L16, N2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    ProfileHq,
    MissingHqError,
    QuickTravel,
    Cab,
    TruckPrefer,
    EscapeDesktop,
    CompanyCreation,
    Desktop,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StartInput {
    pub hq_city_empty: bool,
    pub hq_garage_found: bool,
    /// The re-park flag set by a reset with an owned vehicle; cleared first when no assigned truck exists.
    pub repark_needed: bool,
    pub assigned_truck: bool,
    pub g_start_in_truck: i64,
    pub g_cutscenes: i64,
    pub truck_brand_chosen: bool,
    pub flags: i64,
    pub company_name_or_logo_empty: bool,
}

/// The start router, in the order of N2 (L16, SFC-3).
pub fn start_router(i: StartInput) -> Start {
    if i.hq_city_empty {
        return Start::ProfileHq;
    }
    if !i.hq_garage_found {
        return Start::MissingHqError;
    }
    if i.repark_needed && i.assigned_truck {
        return Start::QuickTravel;
    }
    if i.g_start_in_truck != 0 && i.assigned_truck {
        return Start::Cab;
    }
    if !i.truck_brand_chosen {
        return Start::TruckPrefer;
    }
    if i.flags & FLAG_INTRO_SEEN != 0 || i.g_cutscenes == 0 {
        let b3 = i.flags & FLAG_FIRST_DELIVERY != 0;
        let b5 = i.flags & FLAG_BIT_5 != 0;
        if b3 && b5 {
            return Start::EscapeDesktop;
        }
        if b3 {
            if i.company_name_or_logo_empty {
                return Start::CompanyCreation;
            }
            return if i.g_cutscenes == 0 { Start::Desktop } else { Start::Cab };
        }
    }
    Start::Cab
}

/// What the load finish does (7.1 step 8; L13, L14): `profile.bak.sii` is the profile as loaded
/// (`save_time` unchanged); the plain `autosave` is requested only when `new_game` was true.
/// firstjob-complete C 5.3 `[code]` + `[measured]`: of the profile save's call sites only the career load finish keeps the time and
/// writes the bak, once per load; every other profile save writes `profile.sii`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadFinish {
    pub writes_profile_bak: bool,
    pub requests_autosave: bool,
    pub autosave_new_game_flag: bool,
}

pub fn load_finish(new_game: bool) -> LoadFinish {
    LoadFinish { writes_profile_bak: true, requests_autosave: new_game, autosave_new_game_flag: false }
}

/// Quick save and quick load (L17, S07, SFC-2): the key requests a type-6 save; quick load has no default
/// key and opens the Load Game screen (no automatic load, no save written).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuickLoad {
    pub opens_load_screen: bool,
    pub loads_automatically: bool,
    pub writes_save: bool,
}

pub const QUICKSAVE_DEFAULT_KEY: &str = "Scroll Lock";
pub const QUICKLOAD_DEFAULT_KEY: Option<&str> = None;

pub fn quick_load() -> QuickLoad {
    QuickLoad { opens_load_screen: true, loads_automatically: false, writes_save: false }
}

pub fn quicksave_key_slot() -> SlotType {
    SlotType::Quick
}

/// Special transport (S06, S06b, SFC-5; N8): the take writes `autosave_job` before the job exists; one
/// `autosave_drive` follows when the escort route is rebuilt after the cargo is prepared at the pickup; no
/// second `autosave_job` at the pickup.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpecialCheckpoint {
    pending: bool,
}

impl SpecialCheckpoint {
    /// The "preparing cargo" step at the pickup finished and the escort route is built.
    pub fn cargo_prepared(&mut self) {
        self.pending = true;
    }
    /// The manager's update: with the flag set and the route just rebuilt, write `autosave_drive` and clear it.
    pub fn update(&mut self, route_just_rebuilt: bool) -> Option<SlotType> {
        if self.pending && route_just_rebuilt {
            self.pending = false;
            Some(SlotType::AutosaveDrive)
        } else {
            None
        }
    }
}

pub const SPECIAL_TAKE_WRITE: SlotType = SlotType::AutosaveJob;

/// The pickup of a loaded cargo writes no `autosave_job` (row S06b).
pub fn pickup_autosave_job() -> Option<SlotType> {
    None
}

/// The job-cancel check screen ("close", S05b): cancel the job, then write the plain `autosave`.
pub fn close_screen_steps() -> [&'static str; 2] {
    ["cancel current job", "autosave"]
}

/// The files one save writes, in stock's list order (6.1, S23): `game_debug.sii` only for `g_save_format` 3, the
/// tutorial hint file only when its state changed, `preview.tga` only for manual slots.
pub fn write_list(g_save_format: i64, manual: bool, hint_changed: bool) -> Vec<&'static str> {
    let mut v = vec!["info.sii", "game.sii"];
    if g_save_format == 3 {
        v.push("game_debug.sii");
    }
    v.push("profile.sii");
    if hint_changed {
        v.push("tutorial_hint_data.sii");
    }
    if manual {
        v.push("preview.tga");
    }
    v
}

/// One slot as the Continue scan sees it (R7): folder name and the `file_time` of its `info.sii`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinueSlot {
    pub folder: String,
    pub file_time: i64,
}

/// save-format-complete.md L02 (R7) `[code]`: the slots Continue may pick, newest first. Folders that do not parse as a
/// slot are skipped (the caller drops folders with no `info.sii`); with `g_autoload_ignore_autosave` non-zero the
/// slot types 0 to 4 are left out, so only manual slots and `quicksave` remain. Sort: `file_time` descending (signed
/// 64-bit). Stock's sort is not stable; ties go by folder name here, which matches stock whenever `file_time` differs.
pub fn continue_list(slots: &[ContinueSlot], ignore_autosave_cvar: i64) -> Vec<ContinueSlot> {
    let mut v: Vec<ContinueSlot> = slots
        .iter()
        .filter(|s| match crate::rules::parse_folder(&s.folder) {
            None => false,
            Some((t, _)) => ignore_autosave_cvar == 0 || !matches!(t, SlotType::Autosave | SlotType::Quit | SlotType::AutosaveJob | SlotType::AutosaveDrive | SlotType::MultiplayerBackup),
        })
        .cloned()
        .collect();
    v.sort_by(|a, b| b.file_time.cmp(&a.file_time).then_with(|| a.folder.cmp(&b.folder)));
    v
}

/// L02: Continue takes element 0 of the list; `None` (no saves found) starts from the initial save.
pub fn continue_pick(slots: &[ContinueSlot], ignore_autosave_cvar: i64) -> Option<ContinueSlot> {
    continue_list(slots, ignore_autosave_cvar).into_iter().next()
}

/// D01 (R8) `[code]`: `info.sii` is always written as text, whatever `g_save_format` is (0 to 3 or any other value).
pub fn info_sii_is_text(_g_save_format: i64) -> bool {
    true
}

/// Profiles backup at the first start of a build (1.3, S16): `profiles(<build>).bak`, skipped when the build
/// is already listed in `backups.txt`.
pub fn profiles_backup(build: &str, listed: &[&str]) -> Option<String> {
    (!listed.contains(&build)).then(|| format!("profiles({build}).bak"))
}

#[cfg(test)]
mod tests {
    use super::*;


    fn cs(f: &str, t: i64) -> ContinueSlot {
        ContinueSlot { folder: f.into(), file_time: t }
    }

    // save-format-complete L02 (R7): newest file_time first; the autosave cvar drops types 0 to 4.
    #[test]
    fn continue_takes_the_newest_slot_and_the_cvar_hides_autosaves() {
        let s = [cs("autosave", 900), cs("8", 100), cs("quicksave", 500), cs("autosave_job_3", 700), cs("junk", 999), cs("autosave_job_01", 999)];
        assert_eq!(continue_pick(&s, 0).unwrap().folder, "autosave");
        assert_eq!(continue_pick(&s, 1).unwrap().folder, "quicksave");
        let names: Vec<_> = continue_list(&s, 5).into_iter().map(|x| x.folder).collect();
        assert_eq!(names, ["quicksave", "8"]);
        assert_eq!(continue_list(&s, 0).len(), 4, "unparsed folder names are skipped");
        assert_eq!(continue_pick(&[], 0), None);
        assert_eq!(continue_pick(&[cs("autosave", 1)], 1), None);
        // signed compare, ties by folder name
        let t = [cs("2", -5), cs("1", -5), cs("3", 0)];
        let names: Vec<_> = continue_list(&t, 0).into_iter().map(|x| x.folder).collect();
        assert_eq!(names, ["3", "1", "2"]);
    }

    // save-format-complete D01 (R8): info.sii is text under every g_save_format.
    #[test]
    fn info_sii_is_always_text() {
        assert!((0..=3).chain([-1, 9]).all(info_sii_is_text));
    }
    // save-format-complete 7.1, L5, L6, L7, L8: load order; the object check precedes the economy start, whose
    // cleanup and driver fix precede the hash test; the navigation cache follows even after a reset.
    #[test]
    fn load_runs_in_stock_order() {
        let v = load_steps(true);
        let at = |s| v.iter().position(|x| *x == s).unwrap();
        use LoadStep::*;
        assert!(at(VersionCheck) < at(ReferencedObjectCheck));
        assert!(at(ReferencedObjectCheck) < at(RouteData));
        assert!(at(RouteData) < at(BusStopOfferCleanup) && at(BusStopOfferCleanup) < at(DriverPoolFix));
        assert!(at(DriverPoolFix) < at(CompanyCheckHashTest) && at(CompanyCheckHashTest) < at(NavigationCache));
        assert!(at(LoadFinish) < at(ActorCreated) && at(ActorCreated) < at(ResetPopup));
        assert!(!load_steps(false).contains(&ResetPopup));
    }

    // save-format-complete L6, 7.1: the first finding is the logged reason.
    #[test]
    fn reset_reason_order() {
        assert_eq!(reset_reason(Findings::default()), None);
        let all = Findings { version_below_current: true, referenced_object_missing: true, company_mismatch: true, illegal_trailer: true, missing_hq_garage: true, forced: true };
        assert_eq!(reset_reason(all), Some(ResetReason::VersionChanged));
        assert_eq!(reset_reason(Findings { referenced_object_missing: true, forced: true, ..Default::default() }), Some(ResetReason::ReferencedObjectMissing));
        assert_eq!(reset_reason(Findings { forced: true, ..Default::default() }), Some(ResetReason::Override));
    }

    // save-format-complete L15, 7.1: a long name part fails the file with no reset; a dangling pointer resets at step 5.
    #[test]
    fn faults() {
        assert_eq!(name_part_fault("123456789012"), None);
        assert_eq!(name_part_fault("1234567890123"), Some(LoadFault::FileFails));
        assert_eq!(fault_outcome(LoadFault::FileFails), (false, None));
        assert_eq!(fault_outcome(LoadFault::DanglingPointer), (true, Some(ResetReason::ReferencedObjectMissing)));
    }

    // save-format-complete L9, L09: nodes with flag low nibble 5 are counted.
    #[test]
    fn check_count_uses_the_low_nibble() {
        assert_eq!(company_check_count(&[5, 0x15, 0x25, 4, 6, 0xF5, 0x50]), 4);
        assert_eq!(company_check_count(&[]), 0);
    }

    // save-format-complete L11, L11b, 7.3, SFC-1: case A, B and C; Quick Travel is free and takes the lowest uid.
    #[test]
    fn reset_cases() {
        assert_eq!(reset_case(false, false), ResetCase::A);
        assert_eq!(reset_case(true, false), ResetCase::B);
        assert_eq!(reset_case(true, true), ResetCase::B);
        assert_eq!(reset_case(false, true), ResetCase::C);
        assert_eq!(QUICK_TRAVEL_COST, 0);
        assert_eq!(quick_travel_node(&[900, 12, 450]), Some(12));
        assert_eq!(quick_travel_node(&[]), None);
    }

    // save-format-complete L12, SFC-4, N3: the popup follows the placed actors; an owned-truck reset has none and no save.
    #[test]
    fn actor_order_after_a_reset() {
        let a = reset_log_order(ResetCase::A);
        let pos = |k: &str| a.iter().position(|l| l.contains(k)).unwrap();
        assert!(pos("First job") < pos("Initialized") && pos("Initialized") < pos("Game save") && pos("Game save") < pos("Incompatible"));
        let b = reset_log_order(ResetCase::B);
        assert!(!b.iter().any(|l| l.contains("Incompatible") || l.contains("Game save")));
        assert_eq!(*b.last().unwrap(), "Quick Travel");
        assert_eq!(reset_log_order(ResetCase::C), a);
    }

    // save-format-complete 7.3, L10: flags and the stored cab and camera fields after a reset.
    #[test]
    fn reset_effects_on_flags() {
        let f = FLAG_INTRO_SEEN | FLAG_BIT_23 | 1;
        assert_eq!(reset_player_flags(f, true), 1, "bit 3 clear with a job clears bit 2, bit 23 always");
        assert_eq!(reset_player_flags(f | FLAG_FIRST_DELIVERY, true), 1 | FLAG_FIRST_DELIVERY | FLAG_INTRO_SEEN);
        assert_eq!(reset_player_flags(f, false), 1 | FLAG_INTRO_SEEN);
        assert_eq!(RESET_CAB_FIELDS[0], ("stored_camera_mode", 2));
        assert_eq!(RESET_CAB_FIELDS.iter().filter(|(_, v)| *v != 0).count(), 2);
    }

    fn base() -> StartInput {
        StartInput { hq_garage_found: true, truck_brand_chosen: true, ..Default::default() }
    }

    // save-format-complete L16, SFC-3, 7.2: g_start_in_truck only matters with an assigned truck; no truck lands on
    // the desktop path (flags 46 = bits 1, 2, 3, 5 with branding).
    #[test]
    fn start_router_follows_n2() {
        assert_eq!(start_router(StartInput { hq_city_empty: true, ..base() }), Start::ProfileHq);
        assert_eq!(start_router(StartInput { hq_garage_found: false, ..base() }), Start::MissingHqError);
        assert_eq!(start_router(StartInput { repark_needed: true, assigned_truck: true, g_start_in_truck: 1, ..base() }), Start::QuickTravel);
        assert_eq!(start_router(StartInput { assigned_truck: true, g_start_in_truck: 1, flags: 46, ..base() }), Start::Cab);
        for s in [0, 1] {
            assert_eq!(start_router(StartInput { g_start_in_truck: s, flags: 46, g_cutscenes: 1, ..base() }), Start::EscapeDesktop);
        }
        assert_eq!(start_router(StartInput { flags: 14, company_name_or_logo_empty: true, g_cutscenes: 1, ..base() }), Start::CompanyCreation);
        assert_eq!(start_router(StartInput { flags: 14, g_cutscenes: 0, ..base() }), Start::Desktop);
        assert_eq!(start_router(StartInput { flags: 14, g_cutscenes: 1, ..base() }), Start::Cab);
        assert_eq!(start_router(StartInput { flags: 0, g_cutscenes: 1, ..base() }), Start::Cab);
        assert_eq!(start_router(StartInput { truck_brand_chosen: false, ..base() }), Start::TruckPrefer);
    }

    // save-format-complete L13, L14, 7.1 step 8, T5; firstjob-complete C 5.3: profile.bak.sii every load; the autosave only for a new career.
    #[test]
    fn load_finish_writes_bak_and_only_a_new_career_saves() {
        assert!(load_finish(false).writes_profile_bak && !load_finish(false).requests_autosave);
        let n = load_finish(true);
        assert!(n.requests_autosave && !n.autosave_new_game_flag, "written with new_game false");
    }

    // save-format-complete L17, SFC-2, S07, N1: no default quick-load key; it opens the Load Game screen and writes nothing.
    #[test]
    fn quick_load_opens_the_screen() {
        assert_eq!(QUICKLOAD_DEFAULT_KEY, None);
        assert_eq!(QUICKSAVE_DEFAULT_KEY, "Scroll Lock");
        assert_eq!(quicksave_key_slot().base(), Some("quicksave"));
        let q = quick_load();
        assert!(q.opens_load_screen && !q.loads_automatically && !q.writes_save);
    }

    // save-format-complete S6, S06, S06b, SFC-5, S05b, N8, N7: one checkpoint after the cargo is prepared; none at the pickup.
    #[test]
    fn special_transport_writes() {
        let mut c = SpecialCheckpoint::default();
        assert_eq!(c.update(true), None, "flag not set yet");
        c.cargo_prepared();
        assert_eq!(c.update(false), None, "route not rebuilt");
        assert_eq!(c.update(true), Some(SlotType::AutosaveDrive));
        assert_eq!(c.update(true), None, "flag cleared");
        assert_eq!(SPECIAL_TAKE_WRITE, SlotType::AutosaveJob);
        assert_eq!(pickup_autosave_job(), None);
        assert_eq!(close_screen_steps(), ["cancel current job", "autosave"]);
    }

    // save-format-complete 6, S23, D1: what one save writes, in list order.
    #[test]
    fn write_list_follows_6_1() {
        assert_eq!(write_list(2, false, false), ["info.sii", "game.sii", "profile.sii"]);
        assert_eq!(write_list(3, false, true), ["info.sii", "game.sii", "game_debug.sii", "profile.sii", "tutorial_hint_data.sii"]);
        assert_eq!(write_list(0, true, false).last(), Some(&"preview.tga"));
    }

    // save-format-complete 1, S16: the version backup runs once per build.
    #[test]
    fn backup_once_per_build() {
        assert_eq!(profiles_backup("1.62.2.2s", &[]), Some("profiles(1.62.2.2s).bak".into()));
        assert_eq!(profiles_backup("1.62.2.2s", &["1.62.2.2s"]), None);
    }
}
