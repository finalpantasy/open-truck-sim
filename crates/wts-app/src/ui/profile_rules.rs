//! Profile rules of the title screen and Career Selection (firstjob spec A 2.2, 2.4, 3.2-3.7): the start-up pick,
//! the card order and selection, the level and distance text, paging, and delete. Pure functions over [`Profile`].

use std::path::{Path, PathBuf};

use wts_save::profile::{Profile, folder_name};

use super::menu_results::grouped;

/// Items per Career Selection page (A 3.2 step 4).
pub const PER_PAGE: usize = 5;

/// Stock's profile list order: the folder listing runs in the reverse direction (A 4: Ee, folder 4565, before Dd, folder
/// 4464, at the same `save_time`), so descending folder name.
pub fn list_order(list: &mut [Profile]) {
    list.sort_by(|a, b| b.dir.file_name().cmp(&a.dir.file_name()));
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

/// A 3.2 step 2: the current profile first, then `save_time` newest first; equal times keep list order.
pub fn card_sort(list: &mut [Profile], current: Option<&Path>) {
    list.sort_by(|a, b| {
        let (ac, bc) = (current == Some(a.dir.as_path()), current == Some(b.dir.as_path()));
        bc.cmp(&ac).then(b.save_time.cmp(&a.save_time))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn prof(name: &str, save: i64) -> Profile {
        Profile { dir: PathBuf::from(folder_name(name)), name: name.into(), company_name: String::new(), map: "usa".into(), brand: String::new(), face: "10".into(), experience: 0, distance_km: 0, save_time: save, creation_time: save, version: 6, online_user_name: String::new(), user_data4: String::new(), active_mods: 0 }
    }

    /// A 5 example 1: the lone profile RW with `save_time` 1700000000 is picked.
    #[test]
    fn startup_pick_lone_profile() {
        assert_eq!(startup_pick(&[prof("RW", 1_700_000_000)], None), Some(0));
        assert_eq!(startup_pick(&[prof("RW", 0)], None), Some(0), "a valid profile with save_time <= 0 is still picked");
        assert_eq!(startup_pick(&[], None), None);
    }

    /// A 2.2: newest wins, ties keep the earlier entry, the current profile wins over all.
    #[test]
    fn startup_pick_strictly_greater() {
        let l = [prof("A", 10), prof("B", 30), prof("C", 30), prof("D", 20)];
        assert_eq!(startup_pick(&l, None), Some(1));
        assert_eq!(startup_pick(&l, Some(l[3].dir.as_path())), Some(3));
    }

    /// A 4 / A 3.2: C first, then newest; equal times keep list order (descending folder name).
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

    /// A 3.3: C, else the newest, else item 1; a remembered name wins last.
    #[test]
    fn selection() {
        let l = [prof("A", 5), prof("B", 9), prof("C", 9)];
        assert_eq!(initial_selection(&l, None, None), 2);
        assert_eq!(initial_selection(&l, Some(l[0].dir.as_path()), None), 1);
        assert_eq!(initial_selection(&l, None, Some("C")), 3);
        assert_eq!(initial_selection(&[], None, None), 1);
    }

    /// A 5 example 3: n = 2 gives 3 columns and 1 page; n = 5 gives 5 columns, 2 pages, page 2 holds the 5th profile alone;
    /// 8 profiles give page 1 = "+" and 4, page 2 = 4.
    #[test]
    fn paging() {
        assert_eq!((columns(2), pages(2)), (3, 1));
        assert_eq!((columns(5), pages(5)), (5, 2));
        assert_eq!(page_of(5), 1);
        assert_eq!(page_of(4), 0);
        assert_eq!(pages(8), 2);
    }

    /// A 3.4: group 100 on the "+" tile, 200 on a profile; Edit only when valid and version <= 6.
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

    /// A 5 example 7: [+, A, B, C], B (item 2) deleted -> item 2 = C; then C (the last) deleted -> item 1 = A.
    #[test]
    fn delete_reselection() {
        assert_eq!(after_delete(2, 2), 2);
        assert_eq!(after_delete(2, 1), 1);
    }

    /// A 3.7: the folder is the hex of the name's bytes; "RW" -> 5257; a missing folder is skipped without error.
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

    /// A 2.4 and A 6.3: Start Career only while `user_data[4]` is empty and the times are equal.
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

    /// A 5 examples 4, 5: level, progress, bar fill and level names ("Newbie" below limit 5, then the next name).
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

    /// A 5 example 6 and 3.5.3: distance x 0.6213712 truncated, grouped; km unit factor 1.
    #[test]
    fn distance_examples() {
        assert_eq!(distance_text(0, true, ",", "mi"), "0 mi");
        assert_eq!(distance_text(1000, true, ",", "mi"), "621 mi");
        assert_eq!(distance_text(1_234_567, true, ",", "mi"), "767,124 mi");
        assert_eq!(distance_text(1_234, false, ",", "km"), "1,234 km");
    }

    /// A 5 example 10 and 3.5.2: the face number, or `unknown` for a blank face.
    #[test]
    fn avatar_path() {
        assert_eq!(avatar("10"), "/material/ui/driver/10");
        assert_eq!(avatar(""), "/material/ui/driver/unknown");
    }
}
