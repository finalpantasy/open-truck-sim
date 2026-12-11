//! Save and load rules that need no files: slot types and folder names, the autosave timer, the
//! refusals, the info version gate, the load-time version action and the Continue pick.
//! Spec `save-format-complete.md` (section numbers below); open rows stay out of this file:
//! L02 (Continue sort code, only its measured result is built), L17 (quick load, SFC-2) and S06
//! (special-transport checkpoints beyond N8 are not built).

/// Save format version stock writes and accepts without a reset (3, 4).
/// save-format-complete 9: version 105 in every slot we write.
pub const SAVE_VERSION: u32 = 105;
/// Real seconds of career time between `autosave_drive` writes (T1 `[code]` + `[measured]`).
pub const DRIVE_PERIOD_S: f64 = 300.0;
/// The same while a special-transport job is active (T1, N8).
pub const DRIVE_PERIOD_SPECIAL_S: f64 = 120.0;
/// A refused timer write tries again after this many seconds (T1).
pub const RETRY_S: f64 = 15.0;
/// Slots in each rotating set (1.5, 1.7).
pub const ROTATING_SLOTS: u32 = 10;

/// Slot type (1.5): the number stock gives each folder family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// save-format-complete 1, S2: slot types and their folder names, rotation of ten.
pub enum SlotType {
    Autosave = 0,
    /// Blocking type 1: the quit save (5, N6). Writes the plain `autosave` folder.
    Quit = 1,
    AutosaveJob = 2,
    AutosaveDrive = 3,
    MultiplayerBackup = 4,
    /// A numbered folder from the Save Game screen or the console `save` command (N6).
    Manual = 5,
    Quick = 6,
}

impl SlotType {
    /// Folder base name; `None` for manual saves (numbered).
    /// firstjob-complete E R40 `[code]` (row E-69, save slot names): kinds 0 and 1 write `autosave`, 2 `autosave_job`, 3 `autosave_drive` (rotating, `_1`, `_2`
    /// variants), 4 `multiplayer_backup`; this is the E 2.13 game-save writer's slot table.
    pub fn base(self) -> Option<&'static str> {
        match self {
            SlotType::Autosave | SlotType::Quit => Some("autosave"),
            SlotType::AutosaveJob => Some("autosave_job"),
            SlotType::AutosaveDrive => Some("autosave_drive"),
            SlotType::MultiplayerBackup => Some("multiplayer_backup"),
            SlotType::Manual => None,
            SlotType::Quick => Some("quicksave"),
        }
    }
    /// Slots in the family: ten for the rotating types, one for `autosave` and `quicksave`.
    pub fn slots(self) -> u32 {
        match self {
            SlotType::AutosaveJob | SlotType::AutosaveDrive | SlotType::MultiplayerBackup => ROTATING_SLOTS,
            _ => 1,
        }
    }
    /// The save runs in the background for types 0, 2, 3, 4, 5, 6; types 1 and above 6 block the
    /// game until it finishes (5, S 9.1).
    pub fn blocking(self) -> bool {
        self == SlotType::Quit
    }
    /// Folder name of write number `index` (0-based; the rotating sets use `base`, `base_1` .. `base_9`).
    pub fn folder(self, index: u32, manual_number: u32) -> String {
        match self.base() {
            None => manual_number.to_string(),
            Some(b) if index == 0 || self.slots() == 1 => b.to_string(),
            Some(b) => format!("{b}_{index}"),
        }
    }
}

/// Reads a folder name under `save/` back into its type and index; `None` is a name stock skips (1.6).
/// save-format-complete 1, L1: a folder name that does not parse as a slot is skipped.
pub fn parse_folder(name: &str) -> Option<(SlotType, u32)> {
    if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) {
        return name.parse().ok().map(|n| (SlotType::Manual, n));
    }
    for t in [SlotType::Autosave, SlotType::AutosaveJob, SlotType::AutosaveDrive, SlotType::MultiplayerBackup, SlotType::Quick] {
        let b = t.base()?;
        if name == b {
            return Some((t, 0));
        }
        if let Some(i) = name.strip_prefix(b).and_then(|r| r.strip_prefix('_')).and_then(|r| r.parse::<u32>().ok()) {
            if t.slots() > 1 && (1..ROTATING_SLOTS).contains(&i) && r_plain(name, b, i) {
                return Some((t, i));
            }
        }
    }
    None
}

/// The index text has no sign or leading zero (`_01`, `_+1` are not stock names).
fn r_plain(name: &str, base: &str, i: u32) -> bool {
    name == format!("{base}_{i}")
}

/// A trigger of section 5.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// save-format-complete S4, S5, S7, S8: take writes autosave_job, the plain autosave callers, the quicksave key, the Save Game screen.
pub enum Trigger {
    /// T1 timer.
    DriveTimer,
    /// T2 player takes a job, before the job exists.
    TakeJob,
    /// T3 results screen Continue, after the job is torn down.
    DeliveryContinue,
    /// T4 quit, or leaving to the title.
    Quit,
    /// T5 Truck Preference confirmed, or the first load of a new career.
    NewCareer,
    /// T6 paid service, dealer flow, purchase screen close.
    PaidService,
    /// T7 the quicksave key (the key only, N6).
    QuickKey,
    /// T8 Save Game screen (or console `save`), the typed name.
    SaveScreen,
    /// T9 before a convoy session.
    Convoy,
    /// Special-transport escort route built (N8): one extra drive write.
    SpecialCheckpoint,
}

impl Trigger {
    /// Slot kind of each trigger. firstjob-complete C 5.4 `[code]` leads: delivery results write the plain `autosave`, the drive
    /// timer `autosave_drive`, the take `autosave_job` (its fourth lead, a second `autosave_job` at the pickup, is replaced by
    /// save-format-complete S06b: see `load_rules::pickup_autosave_job`).
    pub fn slot_type(self) -> SlotType {
        match self {
            Trigger::DriveTimer | Trigger::SpecialCheckpoint => SlotType::AutosaveDrive,
            Trigger::TakeJob => SlotType::AutosaveJob,
            Trigger::Quit => SlotType::Quit,
            Trigger::DeliveryContinue | Trigger::NewCareer | Trigger::PaidService => SlotType::Autosave,
            Trigger::QuickKey => SlotType::Quick,
            Trigger::SaveScreen => SlotType::Manual,
            Trigger::Convoy => SlotType::MultiplayerBackup,
        }
    }
}

/// firstjob-complete D 5 (first job saves: the take writes `autosave_job` before the job exists; no second one at the pickup) and E 5.
/// A trigger's write in the order a first career meets them (firstjob-complete C 5.1 `[measured]`, rows 6, 8, 9, 10; the timeline of the
/// whole segment is firstjob-complete C 5): the load-time autosave of a new career, the HQ Confirm autosave, the Truck Preference Yes
/// autosave, then the take's `autosave_job`, which is requested before the job exists.
pub const FIRST_CAREER_SAVES: [Trigger; 4] = [Trigger::NewCareer, Trigger::NewCareer, Trigger::NewCareer, Trigger::TakeJob];

/// The request Continue makes on the results screen (firstjob-complete E R46 `[code]`, row E-64): one kind-0 save (`autosave`), the last
/// step of whichever exit Continue takes, on every delivery; `autosave_job` and `autosave_drive` are not written. Refused by
/// [`refusal`] (E R41): then no file and the error says why.
pub fn continue_save(c: SaveContext) -> Result<SlotType, Refusal> {
    match refusal(c) {
        Some(r) => Err(r),
        None => Ok(Trigger::DeliveryContinue.slot_type()),
    }
}

/// Events that cause no write (5, "none" row).
pub const NO_WRITE: &[&str] = &["load any slot", "paid quick travel", "service-screen repair", "sleep", "ferry", "train", "fuel stop outside the paid-service handler"];

/// Why a save request is refused with a log line and no file (5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// save-format-complete S1: a refused save writes no file.
pub enum Refusal {
    NoProfile,
    NoEconomy,
    Cutscene,
    BusStopTransition,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SaveContext {
    pub profile_selected: bool,
    pub economy_exists: bool,
    pub cutscene_playing: bool,
    pub bus_stop_transition: bool,
}

/// firstjob-complete E R41 `[code]` (row E-68, the game-save writer): a save request is refused (nothing written, log line "Game save refused (cinematic cutscene is
/// playing)") with no profile, no economy, a cinematic cutscene playing, or a bus-stop transition running; so no save holds the middle
/// of the garage intro.
pub fn refusal(c: SaveContext) -> Option<Refusal> {
    if !c.profile_selected {
        Some(Refusal::NoProfile)
    } else if !c.economy_exists {
        Some(Refusal::NoEconomy)
    } else if c.cutscene_playing {
        Some(Refusal::Cutscene)
    } else if c.bus_stop_transition {
        Some(Refusal::BusStopTransition)
    } else {
        None
    }
}

/// T1: real seconds accumulate while a career runs; at the period the timer asks for a write. A
/// refused write retries 15 s later; no option or cvar changes it.
#[derive(Clone, Copy, Debug, Default)]
/// save-format-complete S3: drive timer 300 s / 120 s, 15 s retry.
pub struct DriveTimer {
    acc: f64,
    retry_at: Option<f64>,
}

impl DriveTimer {
    /// Advances by `dt` real seconds; true when a write is due now. `career_running` false (menus,
    /// no career) adds nothing.
    pub fn tick(&mut self, dt: f64, career_running: bool, special_job: bool) -> bool {
        if !career_running {
            return false;
        }
        self.acc += dt;
        let due = match self.retry_at {
            Some(t) => self.acc >= t,
            None => self.acc >= if special_job { DRIVE_PERIOD_SPECIAL_S } else { DRIVE_PERIOD_S },
        };
        if due {
            self.retry_at = None;
        }
        due
    }
    /// The write was done: the period starts over.
    pub fn written(&mut self) {
        self.acc = 0.0;
        self.retry_at = None;
    }
    /// The write was refused (5): try again 15 s later, the accumulated time kept.
    pub fn refused(&mut self) {
        self.retry_at = Some(self.acc + RETRY_S);
    }
}

/// How the slot list shows an `info.sii` version (3): only versions above 105 are incompatible.
/// save-format-complete 3, L1: only a version above 105 is incompatible.
pub fn info_compatible(version: u32) -> bool {
    version <= SAVE_VERSION
}

/// What load step 4 does with `game.sii` `version` (7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionAction {
    /// 105: skip the upgrade steps; no reset by version.
    None,
    /// Below 105: every upgrade step in order, then always an economy reset.
    UpgradeThenReset,
    /// Above 105: the list greys the entry; no load.
    Refuse,
}

/// save-format-complete 7, 7.1: the load-time version step (equal skips, below upgrades then resets).
pub fn version_action(v: u32) -> VersionAction {
    match v.cmp(&SAVE_VERSION) {
        std::cmp::Ordering::Equal => VersionAction::None,
        std::cmp::Ordering::Less => VersionAction::UpgradeThenReset,
        std::cmp::Ordering::Greater => VersionAction::Refuse,
    }
}

/// Reasons for "Economy reset - <reason>" (7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetReason {
    VersionChanged,
    ReferencedObjectMissing,
    CompanyMismatch,
    IllegalTrailer,
    MissingHqGarage,
    Override,
}

/// Slot entry for the Continue pick and the load list.
#[derive(Clone, Debug)]
pub struct Entry {
    pub folder: String,
    pub file_time: u64,
    pub version: u32,
}

/// Continue takes the slot with the newest `file_time` (7.1 step 1, `[measured]` check 8).
/// `ignore_autosave` is `g_autoload_ignore_autosave` (N9): non-zero leaves the autosave families
/// (types 0, 2, 3, 4) out. Incompatible entries and folders stock skips are never picked.
/// Ties keep the earlier entry.
pub fn continue_pick(entries: &[Entry], ignore_autosave: bool) -> Option<&Entry> {
    let mut best: Option<&Entry> = None;
    for e in entries {
        let Some((t, _)) = parse_folder(&e.folder) else { continue };
        if !info_compatible(e.version) {
            continue;
        }
        if ignore_autosave && matches!(t, SlotType::Autosave | SlotType::AutosaveJob | SlotType::AutosaveDrive | SlotType::MultiplayerBackup) {
            continue;
        }
        if best.is_none_or(|b| e.file_time > b.file_time) {
            best = Some(e);
        }
    }
    best
}

/// Which index of a rotating set the next write takes (1.7): an unused slot first (lowest index),
/// else the one with the oldest `file_time`. `times[i]` is the slot's `file_time`, `None` unused.
/// save-format-complete S2: next rotating slot, unused first then oldest.
pub fn next_index(times: &[Option<u64>]) -> u32 {
    if let Some(i) = times.iter().position(Option::is_none) {
        return i as u32;
    }
    times.iter().enumerate().min_by_key(|(_, t)| t.unwrap_or(0)).map_or(0, |(i, _)| i as u32)
}

/// `info_money_account`-style mirrors of `info.sii` `info_players_experience` (3): car and truck
/// experience together.
/// save-format-complete 3, S11: info_players_experience = experience + bus experience.
pub fn info_experience(experience_points: i64, bus_experience_points: i64) -> i64 {
    experience_points + bus_experience_points
}

/// `profile.sii` `user_data[20]` (2): in-world play time in microseconds (155.6 s gives 155,437,234
/// measured; the counter is the program's own, so callers pass the microseconds they counted).
/// save-format-complete 2, S12: profile mirror fields (user_data[20], customization, user_data[4]).
pub fn play_time_field(micros: u64) -> String {
    micros.to_string()
}

/// `profile.sii` `customization` (2): the larger of the old value and the game time.
pub fn customization(old: u64, game_time: u64) -> u64 {
    old.max(game_time)
}

/// `user_data[4]` (2): the explored ratio as `%f` text.
pub fn explored_text(ratio: f64) -> String {
    format!("{ratio:.6}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // save-format-complete 1, S2, L1: folder names and the names stock skips.

    #[test]
    fn folders_round_trip() {
        for (t, n) in [(SlotType::AutosaveDrive, 0), (SlotType::AutosaveDrive, 9), (SlotType::AutosaveJob, 3), (SlotType::MultiplayerBackup, 1)] {
            let f = t.folder(n, 0);
            assert_eq!(parse_folder(&f), Some((t, n)), "{f}");
        }
        assert_eq!(SlotType::Autosave.folder(0, 0), "autosave");
        assert_eq!(SlotType::Quit.folder(0, 0), "autosave");
        assert_eq!(SlotType::Quick.folder(0, 0), "quicksave");
        assert_eq!(SlotType::Manual.folder(0, 7), "7");
        assert_eq!(parse_folder("12"), Some((SlotType::Manual, 12)));
        for bad in ["", "autosave_10", "autosave_01", "autosave_", "autosave_1x", "quicksave_1", "autosaves", "autosave_0"] {
            assert_eq!(parse_folder(bad), None, "{bad}");
        }
    }

    // save-format-complete 5, S2: slot types, type 1 blocks, ten rotating slots.

    #[test]
    fn types_and_blocking() {
        assert_eq!([SlotType::Autosave, SlotType::Quit, SlotType::AutosaveJob, SlotType::AutosaveDrive, SlotType::MultiplayerBackup, SlotType::Manual, SlotType::Quick].map(|t| t as u8), [0, 1, 2, 3, 4, 5, 6]);
        assert!(SlotType::Quit.blocking());
        assert!([SlotType::Autosave, SlotType::AutosaveJob, SlotType::AutosaveDrive, SlotType::MultiplayerBackup, SlotType::Manual, SlotType::Quick].iter().all(|t| !t.blocking()));
        assert_eq!(SlotType::AutosaveDrive.slots(), 10);
        assert_eq!(SlotType::Quick.slots(), 1);
    }

    // save-format-complete T1, T2, T3, T4, T5, T6, T7, T8, T9, S4, S5, S7, S8: each trigger writes its slot family.

    #[test]
    fn triggers_map_to_slots() {
        assert_eq!(Trigger::DriveTimer.slot_type().base(), Some("autosave_drive"));
        assert_eq!(Trigger::SpecialCheckpoint.slot_type().base(), Some("autosave_drive"));
        assert_eq!(Trigger::TakeJob.slot_type().base(), Some("autosave_job"));
        assert_eq!(Trigger::QuickKey.slot_type().base(), Some("quicksave"));
        for t in [Trigger::DeliveryContinue, Trigger::Quit, Trigger::NewCareer, Trigger::PaidService] {
            assert_eq!(t.slot_type().base(), Some("autosave"));
        }
        assert_eq!(Trigger::SaveScreen.slot_type().base(), None);
        assert_eq!(Trigger::Convoy.slot_type().base(), Some("multiplayer_backup"));
    }

    // save-format-complete T1, S3: 300 s, 120 s special, 15 s retry.

    #[test]
    fn timer_period_retry_and_special() {
        let mut t = DriveTimer::default();
        assert!(!t.tick(299.0, true, false));
        assert!(t.tick(1.0, true, false));
        t.written();
        assert!(!t.tick(119.0, true, true));
        assert!(t.tick(1.0, true, true));
        t.refused();
        assert!(!t.tick(14.0, true, true));
        assert!(t.tick(1.0, true, true));
        t.written();
        assert!(!t.tick(1000.0, false, false), "no career, no time");
    }

    // save-format-complete S1: no profile, no economy, cutscene, bus-stop transition.

    #[test]
    fn refusals_in_order() {
        let ok = SaveContext { profile_selected: true, economy_exists: true, ..Default::default() };
        assert_eq!(refusal(ok), None);
        assert_eq!(refusal(SaveContext { profile_selected: false, ..ok }), Some(Refusal::NoProfile));
        assert_eq!(refusal(SaveContext { economy_exists: false, ..ok }), Some(Refusal::NoEconomy));
        assert_eq!(refusal(SaveContext { cutscene_playing: true, ..ok }), Some(Refusal::Cutscene));
        assert_eq!(refusal(SaveContext { bus_stop_transition: true, ..ok }), Some(Refusal::BusStopTransition));
    }

    // save-format-complete 3, 7, 7.1, L1: version 105 equal, 104 upgrades, 106 refused.

    #[test]
    fn version_gate() {
        assert!(info_compatible(105) && info_compatible(104) && !info_compatible(106));
        assert_eq!(version_action(105), VersionAction::None);
        assert_eq!(version_action(104), VersionAction::UpgradeThenReset);
        assert_eq!(version_action(106), VersionAction::Refuse);
    }

    // save-format-complete L2, 7.1: Continue takes the newest file_time.

    #[test]
    fn continue_takes_newest_compatible() {
        let e = |f: &str, t, v| Entry { folder: f.into(), file_time: t, version: v };
        let l = [e("autosave", 10, 105), e("3", 20, 105), e("autosave_drive_6", 30, 105), e("junk", 99, 105), e("autosave_job", 40, 106)];
        assert_eq!(continue_pick(&l, false).unwrap().folder, "autosave_drive_6");
        assert_eq!(continue_pick(&l, true).unwrap().folder, "3");
        assert!(continue_pick(&[], false).is_none());
    }

    // save-format-complete S2: unused slot first, then the oldest.

    #[test]
    fn rotation_unused_then_oldest() {
        assert_eq!(next_index(&[Some(5), None, Some(3)]), 1);
        let t: Vec<Option<u64>> = [9, 8, 7, 6, 5, 4, 3, 2, 1, 10].iter().map(|x| Some(*x)).collect();
        assert_eq!(next_index(&t), 8);
    }

    // save-format-complete 2, 3, S11, S12: mirror field values.

    #[test]
    fn mirror_helpers() {
        assert_eq!(customization(607, 601), 607);
        assert_eq!(customization(601, 607), 607);
        assert_eq!(explored_text(0.000005), "0.000005");
        assert_eq!(info_experience(1, 0), 1);
        assert_eq!(play_time_field(155_437_234), "155437234");
    }

    /// firstjob-complete E R46 and E R41: Continue asks for the plain autosave and nothing else; the writer refuses it in a cutscene.
    #[test]
    fn continue_requests_the_plain_autosave_unless_refused() {
        let ok = SaveContext { profile_selected: true, economy_exists: true, ..Default::default() };
        let s = continue_save(ok).unwrap();
        assert_eq!(s, SlotType::Autosave);
        assert_eq!(s.base(), Some("autosave"));
        assert_eq!(continue_save(SaveContext { cutscene_playing: true, ..ok }), Err(Refusal::Cutscene));
        assert_eq!(continue_save(SaveContext { bus_stop_transition: true, ..ok }), Err(Refusal::BusStopTransition));
        assert_eq!(continue_save(SaveContext { economy_exists: false, ..ok }), Err(Refusal::NoEconomy));
        assert_eq!(continue_save(SaveContext { profile_selected: false, ..ok }), Err(Refusal::NoProfile));
    }

    /// firstjob-complete E R40: slot folder names by kind 0 to 4.
    #[test]
    fn slot_folders_by_kind() {
        let names: Vec<_> = [SlotType::Autosave, SlotType::Quit, SlotType::AutosaveJob, SlotType::AutosaveDrive, SlotType::MultiplayerBackup].iter().map(|t| t.base().unwrap()).collect();
        assert_eq!(names, ["autosave", "autosave", "autosave_job", "autosave_drive", "multiplayer_backup"]);
        assert_eq!(SlotType::AutosaveDrive.folder(2, 0), "autosave_drive_2");
    }

    /// firstjob-complete C 5.1: the first career writes `autosave` three times (load, HQ Confirm, Truck Preference Yes), then `autosave_job`.
    #[test]
    fn first_career_save_order() {
        let slots: Vec<_> = FIRST_CAREER_SAVES.iter().map(|t| t.slot_type().base().unwrap()).collect();
        assert_eq!(slots, ["autosave", "autosave", "autosave", "autosave_job"]);
    }
}
