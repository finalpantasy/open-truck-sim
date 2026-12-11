//! Profile rules of the title screen and Career Selection (firstjob-complete.md A 2.2, 2.4, 3.2-3.7): the start-up pick,
//! the card order and selection, the level and distance text, paging, and delete. Pure functions over [`Profile`].

use std::path::{Path, PathBuf};

use wts_save::profile::{Profile, folder_name};

use super::menu_results::grouped;

/// Items per Career Selection page (A 3.2 step 4).
pub const PER_PAGE: usize = 5;

/// Stock's profile list order (A 2.2, 3.9): the folder listing, ascending folder name (NTFS). Of two profiles with the
/// same newest `save_time` the start-up pick keeps the one whose folder sorts first (Kk `4B6B` before Ll `4C6C`).
pub fn list_order(list: &mut [Profile]) {
    list.sort_by(|a, b| a.dir.file_name().cmp(&b.dir.file_name()));
}

/// Invalid flag or `version` >= 7 (A 2.4 "Widget height", 3.5 overlay): both times missing is the loader's invalid flag.
pub fn invalid(p: &Profile) -> bool {
    p.version >= 7 || (p.save_time < 0 && p.creation_time < 0)
}

/// A 2.2 start-up pick over the list in list order: the current profile when there is one; else the first entry, replaced
/// by an entry whose `save_time` is strictly greater than the largest seen so far (start 0).
pub fn startup_pick(list: &[Profile], current: Option<&Path>) -> Option<usize> {
    if let Some(c) = current && let Some(i) = list.iter().position(|p| p.dir == c) {
        return Some(i);
    }
    let mut pick = None;
    let mut best = 0i64;
    for (i, p) in list.iter().enumerate() {
        if pick.is_none() {
            pick = Some(i);
        }
        if p.save_time > best {
            best = p.save_time;
            pick = Some(i);
        }
    }
    pick
}

/// A 3.2 step 2: the current profile first, then `save_time` newest first. Equal times: the later folder name first (the
/// game's sort is not stable; measured Ee `4565` before Dd `4464`, A 4).
pub fn card_sort(list: &mut [Profile], current: Option<&Path>) {
    list.sort_by(|a, b| {
        let (ac, bc) = (current == Some(a.dir.as_path()), current == Some(b.dir.as_path()));
        bc.cmp(&ac).then(b.save_time.cmp(&a.save_time)).then(b.dir.file_name().cmp(&a.dir.file_name()))
    });
}

/// A 3.3: the selected item (0 is the "+" tile, profiles start at 1) on the first update.
/// `cards` is the sorted list.
pub fn initial_selection(cards: &[Profile], current: Option<&Path>, remembered: Option<&str>) -> usize {
    let mut sel = if let Some(i) = current.and_then(|c| cards.iter().position(|p| p.dir == c)) {
        i + 1
    } else {
        // Largest `save_time`, strictly greater replaces, first wins.
        let mut best = None;
        let mut t = 0i64;
        for (i, p) in cards.iter().enumerate() {
            if p.save_time > t {
                t = p.save_time;
                best = Some(i);
            }
        }
        best.map_or(1, |i| i + 1)
    };
    if let Some(n) = remembered && let Some(i) = cards.iter().position(|p| p.name == n) {
        sel = i + 1;
    }
    sel
}

/// A 3.2 step 4: columns, pages.
pub fn columns(profiles: usize) -> usize {
    (profiles + 1).min(PER_PAGE)
}
pub fn pages(profiles: usize) -> usize {
    (profiles + 1).div_ceil(PER_PAGE)
}
pub fn page_of(item: usize) -> usize {
    item / PER_PAGE
}

/// A 3.2.1: a card tile is 230 x 300 design units, 40 apart, in one row.
pub const TILE_W: f32 = 230.0;
pub const TILE_H: f32 = 300.0;
pub const TILE_GAP: f32 = 40.0;
/// The card portal 1000 (A 3.1): x 65..1375, y 348..688. The row is centered on its center; the top and bottom stay.
pub const PORTAL: [f32; 4] = [65.0, 1375.0, 688.0, 348.0];

/// A 3.2.1: left edge of the row of `cols` tiles: (65 + 1375) / 2 - W / 2, W = cols x (230 + 40) - 40.
pub fn row_left(cols: usize) -> f32 {
    let w = cols as f32 * (TILE_W + TILE_GAP) - TILE_GAP;
    (PORTAL[0] + PORTAL[1]) / 2.0 - w / 2.0
}

/// A 3.2.1: left edge of the tile in column `k` of a grid with `profiles` profiles (a later page keeps the column positions).
pub fn tile_left(profiles: usize, k: usize) -> f32 {
    row_left(columns(profiles)) + k as f32 * (TILE_W + TILE_GAP)
}

/// A 3.6 page arrows: `dir` +1 (390) or -1 (380); both wrap.
pub fn page_step(page: usize, pages: usize, dir: i32) -> usize {
    if pages == 0 {
        return 0;
    }
    (page as i32 + dir).rem_euclid(pages as i32) as usize
}

/// A 2.3: sixty days in microseconds; the box needs strictly more (the game tests against 5,184,000,000,001).
const SIXTY_DAYS_US: i64 = 5_184_000_000_000;

/// A 2.3 returning-player box: `prompt` is `g_show_returning_player_prompt` (default 1), `last_hours` is
/// `g_last_played_hours` (default -1; whole hours since 1970), `now_us` the clock in microseconds since 1970.
/// A negative cvar counts as elapsed 0.
pub fn returning_player_box(prompt: i64, last_hours: i64, now_us: i64) -> bool {
    let elapsed = if last_hours < 0 { 0 } else { now_us - last_hours * 3_600_000_000 };
    prompt != 0 && elapsed > SIXTY_DAYS_US
}

/// A 2.3: the box test for a profile, from its `config.cfg` cvars.
pub fn returning_player(p: &Profile, now_us: i64) -> bool {
    let get = |name: &str, default: i64| p.cvar(name).and_then(|v| v.trim().parse::<f64>().ok()).map_or(default, |v| v as i64);
    returning_player_box(get("g_show_returning_player_prompt", 1), get("g_last_played_hours", -1), now_us)
}

/// A 2.3: the value the continue path writes into `g_last_played_hours`: floor(now / 3600).
pub fn hours_now(now_us: i64) -> i64 {
    now_us.div_euclid(3_600_000_000)
}

/// The clock in microseconds since 1970.
pub fn now_us() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as i64)
}

/// A 2.4 fields 7-9: the icon colors (ARGB), enabled `FAB003` and disabled `787878` (measured, A 2.4).
pub const ICON_ENABLED: &str = "FFFAB003";
pub const ICON_DISABLED: &str = "FF787878";
/// The mods icon of the title widget with no active mod: stock draws only the globe and the cloud (side-by-side s0, 2 icons), so the third has no color.
pub const ICON_ABSENT: &str = "00000000";
pub fn icon_color(on: bool) -> &'static str {
    if on { ICON_ENABLED } else { ICON_DISABLED }
}

/// A 3.4: which button group shows (100 New, 200 Edit/Select/Delete) and whether Edit (203) is enabled.
pub fn groups(cards: &[Profile], item: usize) -> (bool, bool, bool) {
    match item.checked_sub(1).and_then(|i| cards.get(i)) {
        Some(p) => (false, true, !invalid(p) && p.version <= 6),
        None => (true, false, false),
    }
}

/// A 3.7: where the selection goes after the card at `item` is deleted from a list now holding `left` profiles.
pub fn after_delete(item: usize, left: usize) -> usize {
    item.min(left)
}

/// A 3.7 task: the profile folder under `root` (name bytes as uppercase hex pairs). Missing: nothing to delete, ok.
pub fn delete_profile_dir(root: &Path, name: &str) -> Result<PathBuf, std::io::Error> {
    let dir = root.join(folder_name(name));
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(dir)
}

/// A 2.4: the Continue/Start label. "Start Career" only while `user_data[4]` is empty and `save_time` equals `creation_time`.
pub fn is_start(p: &Profile) -> bool {
    p.user_data4.is_empty() && p.save_time == p.creation_time
}

/// A 3.5.1: level names as (limit, name) in file order, from the lines `level_names[i]: "limit|name"`.
pub fn parse_level_names(text: &str) -> Vec<(u32, String)> {
    text.lines()
        .filter(|l| l.trim_start().starts_with("level_names["))
        .filter_map(|l| {
            let v = l.split_once(':')?.1.trim().trim_matches('"');
            let (limit, name) = v.split_once('|')?;
            Some((limit.trim().parse().ok()?, name.trim().to_string()))
        })
        .collect()
}

/// A 3.5.1: walk in file order, stop at the first limit above `level`; the name is the last one passed.
pub fn level_name(names: &[(u32, String)], level: u32) -> &str {
    let mut out = "";
    for (limit, name) in names {
        if *limit > level {
            break;
        }
        out = name;
    }
    out
}

/// A 3.5 distance: `cached_distance` x f (0.6213712 mi, 1.0 km), truncated toward zero, grouped digits, then the unit.
pub fn distance_text(distance_km: u64, mph: bool, separator: &str, unit: &str) -> String {
    let f = if mph { 0.6213712f64 } else { 1.0 };
    let v = (distance_km as f64 * f) as u64;
    format!("{} {unit}", grouped(v as i64).replace(',', separator))
}

/// A 3.5.1: level progress p = (xp - start(L)) / (start(L+1) - start(L)), clamped to >= 0.
pub fn level_progress(level_xp: &[u32], xp: u64) -> (u32, f32) {
    let level = wts_economy::level::level(level_xp, xp);
    let (a, b) = (wts_economy::level::xp_for(level_xp, level), wts_economy::level::xp_for(level_xp, level + 1));
    let p = if b > a { (xp.saturating_sub(a)) as f32 / (b - a) as f32 } else { 0.0 };
    (level, p.max(0.0))
}

/// A 2.4 field 5-6: the bar's full width and fill, int(195 p).
pub const BAR_WIDTH: f32 = 195.0;
pub fn bar_fill(p: f32) -> f32 {
    (BAR_WIDTH * p).floor()
}

/// A 3.5.2: the avatar picture path; an empty face is `unknown`.
pub fn avatar(face: &str) -> String {
    format!("/material/ui/driver/{}", if face.is_empty() { "unknown" } else { face })
}

/// A 2.4b "CAREER DETAILS" lines, in order, as (label, value). `tr` maps a locale key to its text; `ud(slot)` is
/// `user_data[slot]` (None when absent or empty, shown as `@@na@@`). Line 7 (`stats_time_game`, `user_data[9]`) is not
/// built: the spec marks it CONTRADICTED by a measurement (A6.9) and no other source field is identified.
pub fn tooltip_lines(p: &Profile, mph: bool, tr: &dyn Fn(&str) -> String, ud: &dyn Fn(usize) -> Option<String>) -> Vec<(String, String)> {
    let na = tr("na");
    let or_na = |v: Option<String>| v.unwrap_or_else(|| na.clone());
    let uint = |slot: usize| or_na(ud(slot).and_then(|v| v.trim().parse::<u32>().ok()).map(|v| v.to_string()));
    let roads = ud(4).and_then(|v| v.trim().parse::<f64>().ok()).map(|f| format!("{:.2}%", (f * 100.0).clamp(0.0, 100.0)));
    let garages = match (ud(7).and_then(|v| v.trim().parse::<u32>().ok()), ud(8).and_then(|v| v.trim().parse::<u32>().ok())) {
        (Some(s), Some(l)) => tr("owned_garages_value").replace("$SMALL$", &s.to_string()).replace("$LARGE$", &l.to_string()),
        _ => na.clone(),
    };
    let time = ud(10).and_then(|v| v.trim().parse::<u64>().ok()).map(|m| if m >= 60 { format!("{}{} {}{}", m / 60, tr("hours_short"), m % 60, tr("minutes_short")) } else { format!("{m}{}", tr("minutes_short")) });
    // State 4 (Steam cloud) never happens for a local profile, as on the title card (`profile_card` passes false).
    let (online, cloud) = (!p.online_user_name.is_empty(), false);
    vec![
        (tr("profile_distance"), distance_text(p.distance_km, mph, &tr("dg"), &tr(if mph { "mi" } else { "km" }))),
        (tr("stats_roads_explored"), or_na(roads)),
        (tr("stats_jobs_done"), uint(5)),
        (tr("owned_garages"), garages),
        (tr("owned_trucks"), uint(6)),
        (tr("owned_trailers"), uint(16)),
        (tr("stats_time_real"), or_na(time)),
        (tr("online_stat"), tr(if online { "conn" } else { "not_conn" })),
        (tr("steam_cloud_synchronization"), tr(if cloud { "enabled" } else { "disabled" })),
        (tr("mods_in_use"), p.active_mods.to_string()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prof(name: &str, save: i64) -> Profile {
        Profile { dir: PathBuf::from(folder_name(name)), name: name.into(), company_name: String::new(), logo: String::new(), male: true, map: "usa".into(), brand: String::new(), face: "10".into(), experience: 0, distance_km: 0, save_time: save, creation_time: save, version: 6, online_user_name: String::new(), user_data4: String::new(), active_mods: 0, cached_stats: [0; 20] }
    }

    /// A 5 example 1: the lone profile RW with `save_time` 1700000000 is picked.
    #[test]
    fn startup_pick_lone_profile() {
        assert_eq!(startup_pick(&[prof("RW", 1_700_000_000)], None), Some(0));
        assert_eq!(startup_pick(&[prof("RW", 0)], None), Some(0), "a valid profile with save_time <= 0 is still picked");
        assert_eq!(startup_pick(&[], None), None);
    }

    /// A 2.2, A20: newest wins, ties keep the earlier entry, the current profile wins over all.
    #[test]
    fn startup_pick_strictly_greater() {
        let l = [prof("A", 10), prof("B", 30), prof("C", 30), prof("D", 20)];
        assert_eq!(startup_pick(&l, None), Some(1));
        assert_eq!(startup_pick(&l, Some(l[3].dir.as_path())), Some(3));
    }

    /// A 4 / A 3.2, A27, A 3.9: C first, then newest; equal times keep list order (descending folder name).
    #[test]
    fn card_order() {
        let mut l = vec![prof("Dd", 1_796_750_000), prof("Ee", 1_796_750_000), prof("Aa", 1_796_750_760), prof("Hh", 1_796_750_730)];
        list_order(&mut l);
        card_sort(&mut l, None);
        let names: Vec<&str> = l.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Aa", "Hh", "Ee", "Dd"]);
        let c = l[3].dir.clone();
        card_sort(&mut l, Some(c.as_path()));
        assert_eq!(l[0].name, "Dd");
    }

    /// A 3.3, A32: C, else the newest, else item 1; a remembered name wins last.
    #[test]
    fn selection() {
        let l = [prof("A", 5), prof("B", 9), prof("C", 9)];
        assert_eq!(initial_selection(&l, None, None), 2);
        assert_eq!(initial_selection(&l, Some(l[0].dir.as_path()), None), 1);
        assert_eq!(initial_selection(&l, None, Some("C")), 3);
        assert_eq!(initial_selection(&[], None, None), 1);
    }

    /// A 3.2, A29, A31, A 5 example 3: n = 2 gives 3 columns and 1 page; n = 5 gives 5 columns, 2 pages, page 2 holds the 5th profile alone;
    /// 8 profiles give page 1 = "+" and 4, page 2 = 4.
    #[test]
    fn paging() {
        assert_eq!((columns(2), pages(2)), (3, 1));
        assert_eq!((columns(5), pages(5)), (5, 2));
        assert_eq!(page_of(5), 1);
        assert_eq!(page_of(4), 0);
        assert_eq!(pages(8), 2);
    }

    /// A 3.4, A33, A35: group 100 on the "+" tile, 200 on a profile; Edit only when valid and version <= 6.
    #[test]
    fn groups_follow_the_selection() {
        let mut bad = prof("B", 5);
        bad.version = 7;
        let l = [prof("A", 5), bad];
        assert_eq!(groups(&l, 0), (true, false, false));
        assert_eq!(groups(&l, 1), (false, true, true));
        assert_eq!(groups(&l, 2), (false, true, false));
        assert_eq!(groups(&[], 1), (true, false, false), "item 1 out of range: the New Career button shows");
    }

    /// A 3.7, A40, A 5 example 7: [+, A, B, C], B (item 2) deleted -> item 2 = C; then C (the last) deleted -> item 1 = A.
    #[test]
    fn delete_reselection() {
        assert_eq!(after_delete(2, 2), 2);
        assert_eq!(after_delete(2, 1), 1);
    }

    /// A 3.7, A24, A25: the folder is the hex of the name's bytes; "RW" -> 5257; a missing folder is skipped without error.
    #[test]
    fn delete_removes_the_hex_folder() {
        let root = std::env::temp_dir().join(format!("ots-del-{}", std::process::id()));
        let dir = root.join("5257");
        std::fs::create_dir_all(dir.join("save")).unwrap();
        std::fs::write(dir.join("profile.sii"), "x").unwrap();
        assert_eq!(delete_profile_dir(&root, "RW").unwrap(), dir);
        assert!(!dir.exists());
        assert!(delete_profile_dir(&root, "RW").is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A 2.4, A8 and A 6.3: Start Career only while `user_data[4]` is empty and the times are equal.
    #[test]
    fn start_label_rule() {
        let mut p = prof("A", 5);
        assert!(is_start(&p));
        p.save_time = 6;
        assert!(!is_start(&p));
        p.save_time = 5;
        p.user_data4 = "0.000000".into();
        assert!(!is_start(&p));
    }

    /// A 3.5.1, A49, A50, A51, A 5 examples 4, 5: level, progress, bar fill and level names ("Newbie" below limit 5, then the next name).
    #[test]
    fn level_examples() {
        let mut xp = vec![200, 500, 700, 900];
        xp.resize(30, 7300);
        assert_eq!(level_progress(&xp, 0), (0, 0.0));
        let (l, p) = level_progress(&xp, 650);
        assert_eq!(l, 1);
        assert!((p - 0.9).abs() < 1e-6);
        assert_eq!(bar_fill(p) as u32, 175);
        let names = parse_level_names("level_names[0]: \"0|Newbie\"\n level_names[1]: \"5|Enthusiast\"\n");
        assert_eq!(level_name(&names, 1), "Newbie");
        assert_eq!(level_name(&names, 5), "Enthusiast");
    }

    /// A 3.5.3, A54, A 5 example 6 and 3.5.3: distance x 0.6213712 truncated, grouped; km unit factor 1.
    #[test]
    fn distance_examples() {
        assert_eq!(distance_text(0, true, ",", "mi"), "0 mi");
        assert_eq!(distance_text(1000, true, ",", "mi"), "621 mi");
        assert_eq!(distance_text(1_234_567, true, ",", "mi"), "767,124 mi");
        assert_eq!(distance_text(1_234, false, ",", "km"), "1,234 km");
    }

    /// A53, A 5 example 10 and 3.5.2: the face number, or `unknown` for a blank face.
    #[test]
    fn avatar_path() {
        assert_eq!(avatar("10"), "/material/ui/driver/10");
        assert_eq!(avatar(""), "/material/ui/driver/unknown");
    }

    /// A 2.2: Kk (folder 4B6B) and Ll (4C6C) with the same newest `save_time`: the listing is ascending folder name, so
    /// the first one, Kk, is picked (measured "New profile selected: 'Kk'"); Career Selection puts the later folder first.
    #[test]
    fn tie_rule() {
        let mut l = vec![prof("Ll", 1_796_800_000), prof("Aa", 1_796_000_000), prof("Kk", 1_796_800_000), prof("Bb", 1_796_100_000)];
        list_order(&mut l);
        let i = startup_pick(&l, None).unwrap();
        assert_eq!(l[i].name, "Kk");
        card_sort(&mut l, None);
        let names: Vec<&str> = l.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Ll", "Kk", "Bb", "Aa"], "later folder name first on a tie");
    }

    /// A 3.1, A 3.2.1, A30: columns min(n + 1, 5), row centered on the portal (center 720), tiles 270 apart; 5 columns = the portal.
    #[test]
    fn grid_layout() {
        assert_eq!(row_left(5), 65.0);
        assert_eq!(row_left(1), 720.0 - 115.0);
        assert_eq!(row_left(3), 720.0 - 385.0);
        assert_eq!(tile_left(2, 0), 335.0);
        assert_eq!(tile_left(2, 2), 875.0);
        assert_eq!(tile_left(6, 4), 65.0 + 4.0 * 270.0);
        assert_eq!(tile_left(0, 0), 605.0);
        // Measured at 1280 x 720 with 7 items: tiles at x 116, 332, 548, 764, 980 (x 0.8 plus the 64 px side bar of a 16:10 layout on 16:9).
        assert_eq!((0..5).map(|k| (tile_left(6, k) * 0.8 + 64.0).round() as i32).collect::<Vec<_>>(), [116, 332, 548, 764, 980]);
    }

    /// A 3.6, A31: the page arrows wrap in both directions.
    #[test]
    fn page_wrap() {
        assert_eq!(page_step(0, 2, 1), 1);
        assert_eq!(page_step(1, 2, 1), 0);
        assert_eq!(page_step(0, 2, -1), 1);
        assert_eq!(page_step(1, 3, -1), 0);
        assert_eq!(page_step(0, 3, -1), 2);
        assert_eq!(page_step(0, 1, 1), 0);
    }

    /// A 2.3: more than 60 days and the prompt cvar on; exactly 60 days gives no box; -1 counts as elapsed 0;
    /// the worked example: hours 400000 against Unix 1796799231.
    #[test]
    fn returning_player_rule() {
        let now = 1_796_799_231i64 * 1_000_000;
        assert!(returning_player_box(1, 400_000, now));
        assert!(!returning_player_box(0, 400_000, now), "prompt cvar 0");
        assert!(!returning_player_box(1, -1, now), "a fresh profile");
        let h = 499_000i64;
        let exactly = h * 3_600_000_000 + 5_184_000_000_000;
        assert!(!returning_player_box(1, h, exactly), "exactly 60 days");
        assert!(returning_player_box(1, h, exactly + 1));
        assert!(!returning_player_box(1, h, exactly - 1));
        assert_eq!(hours_now(now), 499_110);
    }

    /// A 2.4, A69: orange when on, grey when off.
    #[test]
    fn icon_colors() {
        assert_eq!((icon_color(true), icon_color(false)), ("FFFAB003", "FF787878"));
    }
}

/// A 2.3: units in `/def/academy_book_meta_data.sii` (the academy book count).
pub fn academy_book_units(sii: &str) -> usize {
    sii.lines().filter(|l| l.trim_start().starts_with("academy_book_meta_data :")).count()
}

/// A 2.3 Driving Academy dot: shown while the unit count differs from the cvar `g_academy_book_count` (default 0).
pub fn academy_dot(units: usize, cvar: Option<i64>) -> bool {
    units as i64 != cvar.unwrap_or(0)
}

/// The Driving Academy label with the dot (A 2.3): the dot is part of the centered string.
pub const ACADEMY_DOT_LABEL: &str = "<img src=/material/ui/desktop/dot.mat color=@@clr_sel@@ width=10 height=10><offset hshift=5>@@driving_academy@@";

#[cfg(test)]
mod academy_tests {
    use super::*;

    /// A 2.3: stock has 3 book units and the cvar defaults to 0, so the dot shows; it goes once the count is written.
    #[test]
    fn academy_dot_follows_the_book_count() {
        let sii = "SiiNunit\n{\n\nacademy_book_meta_data : .a.book1\n{\n}\nacademy_book_meta_data : .a.book2\n{\n}\nacademy_book_meta_data : .a.book3\n{\n}\n}\n";
        assert_eq!(academy_book_units(sii), 3);
        assert!(academy_dot(3, None));
        assert!(academy_dot(3, Some(0)));
        assert!(!academy_dot(3, Some(3)));
        assert!(academy_dot(3, Some(2)));
    }
}

#[cfg(test)]
mod invalid_tests {
    use super::*;

    /// A 3.5, A35, A 2.4: the invalid overlay shows for version 7 or newer, or when both times are missing.
    #[test]
    fn invalid_overlay_rule() {
        let mut p = Profile { dir: PathBuf::from("4141"), name: "AA".into(), company_name: String::new(), logo: String::new(), male: true, map: "usa".into(), brand: String::new(), face: "10".into(), experience: 0, distance_km: 0, save_time: 5, creation_time: 5, version: 6, online_user_name: String::new(), user_data4: String::new(), active_mods: 0, cached_stats: [0; 20] };
        assert!(!invalid(&p));
        p.version = 7;
        assert!(invalid(&p));
        p.version = 6;
        p.save_time = -1;
        assert!(!invalid(&p), "one missing time is not invalid");
        p.creation_time = -1;
        assert!(invalid(&p));
    }
}

#[cfg(test)]
mod tooltip_tests {
    use super::*;

    fn tr(k: &str) -> String {
        match k {
            "na" => "N / A".into(),
            "dg" => ",".into(),
            "mi" => "mi".into(),
            "km" => "km".into(),
            "owned_garages_value" => "$SMALL$ / $LARGE$".into(),
            "hours_short" => "h".into(),
            "minutes_short" => "min".into(),
            "conn" => "Connected".into(),
            "not_conn" => "Not Connected!".into(),
            "enabled" => "Enabled".into(),
            "disabled" => "Disabled".into(),
            k => k.into(),
        }
    }

    fn profile() -> Profile {
        Profile { dir: PathBuf::from("4B6B"), name: "Kk".into(), company_name: String::new(), logo: String::new(), male: true, map: "usa".into(), brand: String::new(), face: "10".into(), experience: 0, distance_km: 100, save_time: 1, creation_time: 1, version: 6, online_user_name: String::new(), user_data4: String::new(), active_mods: 0, cached_stats: [0; 20] }
    }

    /// firstjob-complete A 2.4b measured (profile Vc, A6.9): roads 12.35%, jobs 11, garages 3 / 33, trucks 22, trailers 66,
    /// 55 minutes, Not Connected, cloud Disabled, mods 0; and the worked example P0 (missing slots show N / A).
    #[test]
    fn career_details_lines() {
        let vc = |s: usize| Some(match s { 4 => "0.123456", 5 => "11", 6 => "22", 7 => "3", 8 => "33", 10 => "55", 16 => "66", _ => return None }.to_string());
        let l = tooltip_lines(&profile(), true, &tr, &vc);
        let v: Vec<&str> = l.iter().map(|x| x.1.as_str()).collect();
        assert_eq!(v, ["62 mi", "12.35%", "11", "3 / 33", "22", "66", "55min", "Not Connected!", "Disabled", "0"]);
        let none = tooltip_lines(&profile(), false, &tr, &|_| None);
        assert_eq!(none[0].1, "100 km");
        assert_eq!((none[1].1.as_str(), none[3].1.as_str(), none[6].1.as_str()), ("N / A", "N / A", "N / A"));
        let hours = tooltip_lines(&profile(), true, &tr, &|s| (s == 10).then(|| "125".into()));
        assert_eq!(hours[6].1, "2h 5min");
        let big = tooltip_lines(&profile(), true, &tr, &|s| (s == 4).then(|| "7".into()));
        assert_eq!(big[1].1, "100.00%");
    }
}
