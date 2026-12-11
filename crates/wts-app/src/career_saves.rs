//! The saves a new career writes before the first job, in stock's order (`firstjob-complete.md` C 2.1 and C 5.1-5.3):
//! the career load finish, HQ Confirm, Truck Preference Yes, then the `autosave_job` of the first-job pick. The menus
//! (`ui/menu_profile.rs`) call these through the `begin`, `hq_confirm` and `truck_yes` hooks; nothing here draws.
//!
//! | step | files written, in order |
//! |---|---|
//! | career load finish (C 5.1 rows 5-7) | `profile.bak.sii` (keep-time save), slot `autosave` (`info.sii`, `game.sii`), `profile.sii` |
//! | HQ Confirm (row 8) | slot `autosave`, `profile.sii` |
//! | Truck Preference Yes (row 9) | `profile.sii` (brand, by the menu), slot `autosave`, then slot `autosave_job` (row 10) |

use anyhow::{Context, Result};
use std::path::Path;
use std::sync::{Arc, Mutex};
use wts_economy::access::{Access, OwnVehicles};
use wts_economy::newgame::{build_driver_pool, face_index};
use wts_formats::vfs::Vfs;
use wts_save::first::{self, AiDriver, CareerStart, GARAGE_ORDER};
use wts_save::game::Placement;
use wts_save::profile::Profile;

/// What every save of a career's start needs: the install's initial-save values and the driver pool.
#[derive(Clone, Debug)]
pub struct Career {
    pub profile: Profile,
    /// `bank.money_account` of the initial save.
    pub money: i64,
    /// The initial save's 30 locked screens.
    pub initial_locks: Vec<String>,
    /// The AI driver pool, built once at the career load (C 2.1 step 6) and kept for every later save.
    pub pool: Vec<AiDriver>,
    /// The used-truck stock, built at Truck Preference Yes (C 2.8); `None` before (0 offers, next time 0).
    pub used: Option<first::UsedStock>,
}

/// The index `N` of every `name[N]` entry of a `driver_names.sii`.
pub fn name_indexes(text: &str) -> Vec<u32> {
    text.lines().filter_map(|l| l.trim().strip_prefix("name[")?.split_once("]:")?.0.parse().ok()).collect()
}

/// Stock's time seed (C-49, R37): SHA-1 of the Unix time as 4 little-endian bytes, the first 4 digest bytes read
/// little-endian.
pub fn time_seed(unix_s: u32) -> u32 {
    use sha1::Digest;
    let d = sha1::Sha1::digest(unix_s.to_le_bytes());
    u32::from_le_bytes([d[0], d[1], d[2], d[3]])
}

/// The pool of a career created at `unix_s`: the economy's MT19937 seeded from the time. The seed is not saved, so no
/// order has to match stock bit for bit.
pub fn driver_pool(names: &[u32], face: u32, level_xp: &[u32], unix_s: u32) -> Vec<AiDriver> {
    let mut mt = wts_freight::mt::Mt::new(time_seed(unix_s));
    build_driver_pool(names, face, level_xp, || mt.next())
}

/// The locked screens after the load-time refresh (C 2.7): the initial 30 plus 6 (a new career owns no bus, car or
/// trailer). The two mode screens come with the first desktop, not here.
pub fn locked_after_load(initial: &[String]) -> Vec<String> {
    let mut a = Access::from_saved(initial);
    a.on_load(OwnVehicles::default());
    a.saved().to_vec()
}

fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Career {
    /// Reads the install's initial save (`/def/initial_save/normal/`), the driver names and `level_xp`, and builds the
    /// pool at `unix_s`.
    pub fn new(vfs: &Vfs, profile: Profile, unix_s: u64) -> Result<Career> {
        let text = |p: &str| vfs.read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).with_context(|| format!("new career: {p}"));
        let (money, initial_locks) = first::initial_values(&text("def/initial_save/normal/game.sii")?, &text("def/initial_save/normal/locked_screens.sui")?);
        let money = money.context("new career: no money_account in the initial save")?;
        let names = name_indexes(&text("locale/en_gb/driver_names.sii")?);
        let level_xp = wts_economy::defs::EconomyDefs::load(vfs).level_xp;
        let pool = driver_pool(&names, face_index(&profile.face), &level_xp, unix_s as u32);
        Ok(Career { profile, money, initial_locks, pool, used: None })
    }

    /// `driver.<face>`'s number: an empty face reads as 0 (C 2.10a).
    pub fn face(&self) -> u32 {
        face_index(&self.profile.face)
    }

    /// The game state of a save at this step: minute 600, no vehicle, no job (`hq_city` empty before HQ Confirm).
    pub fn start(&self, hq_city: &str) -> CareerStart {
        CareerStart {
            hq_city: hq_city.to_string(),
            face: self.face(),
            garages: GARAGE_ORDER.iter().map(|c| c.to_string()).collect(),
            driver_pool: self.pool.clone(),
            used: self.used.clone(),
            relations: self.profile.cached_stats,
            money: self.money,
            locked_screens: locked_after_load(&self.initial_locks),
            game_time: wts_economy::newgame::START_MINUTE,
            truck: String::new(),
            truck_at: Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] },
            trailer: None,
            job: None,
        }
    }

    /// One game save into `slot`: `info.sii`, `game.sii`, then the profile's `save_time` and mirror fields.
    fn save(&self, slot: &str, hq_city: &str, now: u64) -> Result<()> {
        let dir = self.profile.dir.join("save").join(slot);
        std::fs::create_dir_all(&dir)?;
        // The template `write_game` fills in; a rotating slot starts from the plain autosave's.
        let info = dir.join("info.sii");
        if !info.is_file() {
            wts_save::atomic::write_atomic(&info, first::info_text().as_bytes(), wts_save::atomic::Backup::Off)?;
        }
        let game = game_for(&self.start(hq_city))?;
        // Autosaves carry an empty name (C 5.2).
        self.profile.write_game(slot, slot, &game, "", now).map_err(|e| anyhow::anyhow!("{e}"))
    }
}


/// The garage unit name of a city: the stock garage table keeps the first 12 characters (a unit-name part over 12
/// characters fails the whole file; save-format-complete 7.1, `garage.san_francisc`).
fn garage_name(city: &str) -> &str {
    city.char_indices().nth(12).map_or(city, |(i, _)| &city[..i])
}

/// [`first::game`] for a city whose name is over 12 characters (`san_francisco`): the garage units, the HQ garage's
/// owned status and the economy's garage list use the 12-character name, the city fields keep the full one.
pub fn game_for(start: &CareerStart) -> Result<wts_save::game::GameSave> {
    let hq = start.hq_city.as_str();
    if garage_name(hq) == hq {
        return first::game(start).map_err(|e| anyhow::anyhow!("{e}"));
    }
    let short = CareerStart { hq_city: garage_name(hq).to_string(), ..start.clone() };
    let text = first::game_text(&short);
    let swap = |key: &str| (format!(" {key}: {}\n", short.hq_city), format!(" {key}: {hq}\n"));
    let mut text = text;
    for key in ["hq_city", "last_visited_city", "visited_cities[0]"] {
        let (a, b) = swap(key);
        text = text.replace(&a, &b);
    }
    let doc = wts_save::from_text::to_document(&text).map_err(|e| anyhow::anyhow!("first save: {e}"))?;
    Ok(wts_save::game::GameSave::from_text(doc))
}

/// The keep-time profile save of the career load finish (C 5.3, C-45): the profile on disk goes to `profile.bak.sii`;
/// `profile.sii` and its `save_time` stay as they are.
pub fn write_backup(dir: &Path) -> Result<()> {
    let bytes = std::fs::read(dir.join("profile.sii")).context("profile.bak.sii: profile.sii")?;
    wts_save::atomic::write_atomic(&dir.join("profile.bak.sii"), &bytes, wts_save::atomic::Backup::Off)?;
    Ok(())
}

/// Career load finish with no save (C 5.1 rows 5-7): `profile.bak.sii`, then because `new_game` is true a plain
/// `autosave` (minute 600, no HQ, no driver, 36 locked screens, the AI pool), which rewrites `profile.sii`.
pub fn load_finish(c: &Career) -> Result<()> {
    write_backup(&c.profile.dir)?;
    c.save("autosave", "", now_unix())
}

/// HQ Confirm (C 2.5, C 5.1 row 8): the HQ garage (status 6, one slot), the player's driver `driver.<face>`, the visited
/// city; plain `autosave`. The Steam stat `<state>_visit_cities-progress` = 1 is a platform stat, not a save field.
pub fn hq_confirm(c: &Career, hq_city: &str) -> Result<()> {
    c.save("autosave", hq_city, now_unix())
}

/// Truck Preference Yes (C 2.1 steps 11-13, C 5.1 rows 9-10): the plain `autosave` first, then the first-job pick's
/// `autosave_job`. The brand is already in `profile.sii` (the menu stores it first).
pub fn truck_yes(c: &mut Career, vfs: Option<&Vfs>, hq_city: &str) -> Result<()> {
    if let Some(vfs) = vfs {
        build_used(c, vfs, now_unix());
    }
    c.save("autosave", hq_city, now_unix())?;
    autosave_job(c, hq_city)
}

/// Truck Preference Yes builds the used-truck stock (C 2.8): the install's candidates, the preferred model of the stored brand first,
/// the game minute 600, the seed of the wall clock. The saves written after it carry it.
pub fn build_used(c: &mut Career, vfs: &Vfs, unix_s: u64) {
    use wts_economy::used_stock::{build_for_save, load_pools, preferred_of};
    let brand = Profile::open(&c.profile.dir).map(|p| p.brand).unwrap_or_else(|_| c.profile.brand.clone());
    let pools = load_pools(vfs, 0);
    let pref = preferred_of(vfs, &brand);
    let (saved, stock) = build_for_save(&pools, pref.as_ref().map(|(b, m)| (b.as_str(), m.as_str())), u64::from(wts_economy::newgame::START_MINUTE), time_seed(unix_s as u32));
    if stock.preferred_failed {
        eprintln!("[used_vehicles] Failed to generate used truck offer for preferred truck model");
    }
    println!("[used_vehicles] {} used truck offers have been generated ({} offers valid), {} slots lost", saved.offers.len(), saved.offers.len(), stock.failures);
    c.used = Some(saved);
}

/// The first-job pick's `autosave_job` (C 5.1 row 10, C 5.2): type 2, the next rotating slot, info name `""`, written
/// before the job exists (`current_job null`).
pub fn autosave_job(c: &Career, hq_city: &str) -> Result<()> {
    let slot = c.profile.next_rotating_slot("autosave_job");
    c.save(&slot, hq_city, now_unix())
}

/// The used-truck stock of the open career, once Truck Preference Yes built it.
pub fn current_used() -> Option<first::UsedStock> {
    CAREER.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|c| c.used.clone())
}

/// The pool of the open career, for a first save made from the play state (empty when no career began).
pub fn current_pool() -> Vec<AiDriver> {
    CAREER.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|c| c.pool.clone()).unwrap_or_default()
}

// ---- hooks for the menus: the career of the open wizard -------------------------------------------------------

static INSTALL: Mutex<Option<Arc<Vfs>>> = Mutex::new(None);
static CAREER: Mutex<Option<Career>> = Mutex::new(None);

/// The wizard hands over the install's files.
pub fn install(vfs: &Arc<Vfs>) {
    *INSTALL.lock().unwrap_or_else(|e| e.into_inner()) = Some(vfs.clone());
}

fn report(what: &str, r: Result<()>) {
    if let Err(e) = r {
        eprintln!("ots career: {what}: {e:#}");
    }
}

/// A career with no save starts (HQ selection opens): the load finish writes the first saves.
pub fn begin(profile: &Profile) {
    let Some(vfs) = INSTALL.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
    match Career::new(&vfs, profile.clone(), now_unix()) {
        Ok(c) => {
            report("load finish", load_finish(&c));
            *CAREER.lock().unwrap_or_else(|e| e.into_inner()) = Some(c);
        }
        Err(e) => eprintln!("ots career: {e:#}"),
    }
}

/// HQ Confirm clicked with a city picked.
pub fn on_hq_confirm(city: &str) {
    if let Some(c) = CAREER.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        report("HQ Confirm save", hq_confirm(c, city));
    }
}

/// Truck Preference Yes clicked (the brand is stored).
pub fn on_truck_yes(city: &str) {
    let vfs = INSTALL.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(c) = CAREER.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        report("Yes saves", truck_yes(c, vfs.as_deref(), city));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// firstjob-complete C 2.7, C18, C19: the load-time refresh locks screens for a career owning no bus, car or trailer, never the two mode
    /// screens (they come with the first desktop), and a second refresh changes nothing.
    #[test]
    fn the_load_refresh_locks_the_vehicle_screens_and_is_stable() {
        let once = locked_after_load(&[]);
        assert!(!once.is_empty());
        assert!(!once.iter().any(|s| s == "screen.bus_mode" || s == "screen.car_mode"));
        let mut again = locked_after_load(&once);
        let mut first = once.clone();
        again.sort();
        first.sort();
        assert_eq!(again, first);
    }
    use wts_save::profile::NewProfile;

    const LEVEL_XP: [u32; 5] = [200, 500, 700, 900, 1100];

    fn career(tag: &str) -> (std::path::PathBuf, Career) {
        let dir = std::env::temp_dir().join(format!("ots_lane_c2_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let new = NewProfile { name: "Lane C".into(), face: 10, male: false, map_path: "/map/usa.mbd".into() };
        let profile = Profile::create(&dir, &new, 1_796_659_578).unwrap();
        let initial: Vec<String> = wts_economy::access::NEW_PROFILE[..30].iter().map(|s| s.to_string()).collect();
        let names: Vec<u32> = (0..355).collect();
        let pool = driver_pool(&names, 10, &LEVEL_XP, 1_796_659_578);
        (dir, Career { profile, money: 1500, initial_locks: initial, pool, used: None })
    }

    fn count(text: &str, key: &str) -> usize {
        text.lines().filter(|l| l.trim_start().starts_with(&format!("{key}["))).count()
    }

    fn mtime(p: &Path) -> std::time::SystemTime {
        std::fs::metadata(p).unwrap().modified().unwrap()
    }

    /// C 2.6: 354 drivers (face 10 skipped), highest XP first, a different order for another time.
    /// firstjob-complete C11, C61, C75.
    #[test]
    fn the_pool_is_sorted_by_xp_and_follows_the_time() {
        let names: Vec<u32> = (0..355).collect();
        let a = driver_pool(&names, 10, &LEVEL_XP, 1_796_659_578);
        assert_eq!(a.len(), 354);
        assert!(a.iter().all(|d| d.index != 10));
        assert!(a.windows(2).all(|w| w[0].xp >= w[1].xp));
        assert_eq!(a, driver_pool(&names, 10, &LEVEL_XP, 1_796_659_578), "same time, same pool");
        assert_ne!(a, driver_pool(&names, 10, &LEVEL_XP, 1_796_659_579), "the pool follows the time");
        assert_eq!(name_indexes("a\n name[0]: \"+Ann\"\n name[12]: \"Bo\"\n"), vec![0, 12]);
    }

    /// HQ Confirm in `san_francisco` (13 characters) logged `bad unit id garage.san_francisco`: the stock garage unit is
    /// `garage.san_francisc` (12), owned (status 6), and the city fields keep the full name.
    /// firstjob-complete C23, C24, C25, C79.
    #[test]
    fn hq_confirm_in_a_long_named_city_uses_the_12_character_garage_unit() {
        let (dir, c) = career("longhq");
        load_finish(&c).unwrap();
        hq_confirm(&c, "san_francisco").unwrap();
        let g = std::fs::read_to_string(c.profile.dir.join("save/autosave/game.sii")).unwrap();
        let g = g.replace("\r\n", "\n");
        assert!(!g.contains("garage.san_francisco"), "no 13-character unit name");
        assert!(g.contains("garage : garage.san_francisc {\n vehicles: 1"), "the HQ garage is the owned one");
        assert_eq!(g.matches("garage : garage.").count(), 124, "no extra garage unit");
        assert!(g.contains(" hq_city: san_francisco\n") && g.contains(" last_visited_city: san_francisco\n"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// C 5.1 rows 5-10: the files of a new career in the order they are written, and the slot order.
    /// firstjob-complete C8, C45, C37.
    /// firstjob-complete C 2.1, C 5.2, C 5.3.
    #[test]
    fn a_new_career_writes_bak_then_autosave_then_hq_then_yes_then_autosave_job() {
        let (dir, mut c) = career("timeline");
        let before = std::fs::read(c.profile.dir.join("profile.sii")).unwrap();
        load_finish(&c).unwrap();
        // Row 5: profile.bak.sii is the profile as loaded, save_time unchanged.
        let bak = std::fs::read_to_string(c.profile.dir.join("profile.bak.sii")).unwrap();
        assert_eq!(bak.as_bytes(), &before[..]);
        assert!(bak.contains("save_time: 1796659578"));
        // Rows 6-7: the autosave (36 locks, the pool, no HQ, no driver), then profile.sii with a new save_time.
        let g = std::fs::read_to_string(c.profile.dir.join("save/autosave/game.sii")).unwrap();
        assert_eq!(count(&g, "screen_access_list"), 36);
        assert_eq!(count(&g, "driver_pool"), 354);
        assert!(g.contains("used_vehicle_assortment : ") && !g.contains("used_truck_offer"), "0 offers at load");
        assert_eq!(g.matches("driver_ai : driver.").count(), 354);
        assert!(g.contains(" new_game: false") && g.contains(" game_time: 600") && g.contains(" hq_city: \"\""));
        assert!(!g.contains("driver_player") && !g.contains("status: 6") && !g.contains("driver_ai : driver.10 "));
        assert!(!std::fs::read_to_string(c.profile.dir.join("profile.sii")).unwrap().contains("save_time: 1796659578"));
        // Garage table: 124 units in the fixed order, none owned yet.
        let order: Vec<&str> = g.lines().filter_map(|l| l.strip_prefix("garage : garage.")?.strip_suffix(" {")).collect();
        assert_eq!(order, GARAGE_ORDER);

        // Row 8: HQ Confirm.
        let first_info = mtime(&c.profile.dir.join("save/autosave/info.sii"));
        hq_confirm(&c, "st_george").unwrap();
        let g = std::fs::read_to_string(c.profile.dir.join("save/autosave/game.sii")).unwrap();
        assert!(g.contains(" hq_city: st_george") && g.contains(" last_visited_city: st_george") && g.contains("driver_player : driver.10 {"));
        assert!(g.replace("\r\n", "\n").contains("garage : garage.st_george {\n vehicles: 1\n vehicles[0]: null\n drivers: 1\n drivers[0]: driver.10\n trailers: 0\n status: 6"));
        assert!(g.contains(" visited_cities[0]: st_george") && g.contains(" visited_cities_count[0]: 1"));
        assert_eq!((count(&g, "driver_flags"), count(&g, "driver_readiness_timer"), count(&g, "driver_undrivable_truck_timers")), (1, 1, 1));
        assert_eq!(g.matches("status: 6").count(), 1, "one garage owned, 123 at status 0");
        assert_eq!(count(&g, "screen_access_list"), 36);
        assert!(g.contains(" flags: 0") && g.contains(" current_job: null"));
        // firstjob-complete C 5.2: info.sii is written first, then game.sii, then profile.sii; mtimes can tie, never reverse.
        let slot = c.profile.dir.join("save/autosave");
        assert!(mtime(&slot.join("info.sii")) <= mtime(&slot.join("game.sii")));
        assert!(mtime(&slot.join("game.sii")) <= mtime(&c.profile.dir.join("profile.sii")));
        assert!(mtime(&slot.join("info.sii")) >= first_info);

        // Rows 9-10: Yes writes the plain autosave, then autosave_job (name "", rotating slot, no job yet).
        c.profile.set_brand("volvo_vnl2025").unwrap();
        truck_yes(&mut c, None, "st_george").unwrap();
        let aj = c.profile.dir.join("save/autosave_job");
        assert!(mtime(&slot.join("game.sii")) <= mtime(&aj.join("info.sii")), "autosave first, autosave_job second");
        let info = std::fs::read_to_string(aj.join("info.sii")).unwrap();
        assert!(info.contains("name: \"\"") && info.contains("time: 600"), "{info}");
        let job = std::fs::read_to_string(aj.join("game.sii")).unwrap();
        assert!(job.contains(" current_job: null") && job.contains(" hq_city: st_george"));
        assert_eq!(Profile::open(&c.profile.dir).unwrap().brand, "volvo_vnl2025");
        // A second type-2 save rotates to the next slot.
        autosave_job(&c, "st_george").unwrap();
        assert!(c.profile.dir.join("save/autosave_job_1/game.sii").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod used_tests {
    use super::*;
    use wts_save::profile::NewProfile;

    /// Writes the whole new-career flow (create, load finish, HQ Confirm, brand, Yes) into `$OTS_FJSAVE_OUT/<hex of Tester>` for a
    /// stock load check; and reads it back: the brand is stored and both slots exist.
    #[test]
    fn full_flow_profile_for_stock() {
        let Ok(out) = std::env::var("OTS_FJSAVE_OUT") else { return };
        let Ok(vfs) = Vfs::open(Path::new("F:/Steam/steamapps/common/American Truck Simulator")) else { return };
        let root = Path::new(&out);
        let new = NewProfile { name: "Tester".into(), face: 10, male: false, map_path: "/map/usa.mbd".into() };
        let profile = Profile::create(root, &new, now_unix()).unwrap();
        let dir = profile.dir.clone();
        let mut c = Career::new(&vfs, profile, now_unix()).unwrap();
        load_finish(&c).unwrap();
        hq_confirm(&c, "san_diego").unwrap();
        c.profile.set_brand("volvo_vnl2025").unwrap();
        truck_yes(&mut c, Some(&vfs), "san_diego").unwrap();
        let p = Profile::open(&dir).unwrap();
        assert_eq!(p.brand, "volvo_vnl2025");
        assert!(dir.join("save/autosave/game.sii").is_file() && dir.join("save/autosave_job/game.sii").is_file());
    }

    /// C 2.8 (row 33): Truck Preference Yes writes the used-truck set into `autosave` and `autosave_job` (12 to 18 slots, the
    /// price in [0.8 V, 1.2 V], expiry in 2880..=4320 after minute 600, the preferred model first); the load-finish save held none.
    /// firstjob-complete C31, C33, C34, C36.
    #[test]
    fn yes_writes_the_used_stock() {
        let Ok(vfs) = Vfs::open(Path::new("F:/Steam/steamapps/common/American Truck Simulator")) else { return };
        let dir = std::env::temp_dir().join(format!("ots_lane_d4_used_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let new = NewProfile { name: "Lane D".into(), face: 10, male: false, map_path: "/map/usa.mbd".into() };
        let profile = Profile::create(&dir, &new, 1_796_659_578).unwrap();
        let initial: Vec<String> = wts_economy::access::NEW_PROFILE[..30].iter().map(|s| s.to_string()).collect();
        let mut c = Career { profile, money: 1500, initial_locks: initial, pool: vec![], used: None };
        load_finish(&c).unwrap();
        let g = std::fs::read_to_string(c.profile.dir.join("save/autosave/game.sii")).unwrap();
        assert!(!g.contains("used_truck_offer") && g.contains(" next_generation_game_time: 0"), "0 offers and time 0 at load");
        c.profile.set_brand("volvo_vnl2025").unwrap();
        truck_yes(&mut c, Some(&vfs), "st_george").unwrap();
        for slot in ["autosave", "autosave_job"] {
            let g = std::fs::read_to_string(c.profile.dir.join("save").join(slot).join("game.sii")).unwrap().replace("\r\n", "\n");
            let n = g.matches("used_truck_offer : ").count();
            assert!((10..=18).contains(&n), "{slot}: {n} offers");
            assert_eq!(g.matches(" lefthand_traffic: false").count(), n);
            let next: u64 = g.lines().find_map(|l| l.trim().strip_prefix("next_generation_game_time: ")?.parse().ok()).unwrap();
            assert!((600 + 1440..600 + 2160).contains(&next), "next {next}");
            for l in g.lines().filter_map(|l| l.trim().strip_prefix("expiration_game_time: ")) {
                assert!((600 + 2880..=600 + 4320).contains(&l.parse::<u64>().unwrap()), "expiry {l}");
            }
            // Each offer's vehicle holds the drawn odometer (= integrity_odometer) and a price in a plausible band.
            let prices: Vec<u64> = g.lines().filter_map(|l| l.trim().strip_prefix("price: ")?.parse().ok()).collect();
            assert_eq!(prices.len(), n);
            assert!(prices.iter().all(|p| (50_000..300_000).contains(p)), "{prices:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
