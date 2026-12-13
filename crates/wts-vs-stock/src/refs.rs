//! `vs-stock render-refs DIR...`: prints the `render.tsv` rows of stock stills, grouped by clock and drawn sky entry.
//!
//! Each DIR is one `wts-baseline shots` launch (`barstow.game.png` seat, `barstow.also1.game.png` chase, `barstow.game.json` with the
//! clock and the `sky_entries` line the game logged, spec render-frame.md FHa). Launches with the same clock and the same pair of
//! entries are averaged. The spot column is `<clock>@<kf>:<entry>,<kf>:<entry>`, which is what `vs-stock render` pins ours to.

use std::path::Path;

use crate::render::{BOXES, measure_rects, read_png};

/// The two `(keyframe, entry)` pairs of a log line `... profile _desert.nice[16][7]/_desert.nice[17][9] mixed ...`.
pub fn parse_entries(line: &str) -> Option<Vec<(usize, usize)>> {
    let at = line.find("profile ")?;
    let mut out = Vec::new();
    let mut rest = &line[at..];
    while let Some(i) = rest.find('[') {
        let tail = &rest[i + 1..];
        let (a, after) = tail.split_once("][")?;
        let (b, next) = after.split_once(']')?;
        match (a.parse::<usize>(), b.parse::<usize>()) {
            (Ok(a), Ok(b)) => out.push((a, b)),
            _ => break,
        }
        rest = next;
        if out.len() == 2 {
            break;
        }
    }
    (out.len() == 2).then_some(out)
}

/// `16:7,17:9` (the spot suffix and the `OTS_SKY_KF` value).
pub fn key_of(pairs: &[(usize, usize)]) -> String {
    pairs
        .iter()
        .map(|(k, e)| format!("{k}:{e}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Clock label `1300` from the `"time": "13 0"` value of the game.json.
pub fn clock_of(json: &str) -> Option<String> {
    let v = json.split("\"time\":").nth(1)?.split('"').nth(1)?;
    let mut w = v.split_whitespace();
    let (h, m): (u32, u32) = (w.next()?.parse().ok()?, w.next()?.parse().ok()?);
    Some(format!("{h:02}{m:02}"))
}

/// The pair stock DREW after the clock set, from the first `Active change` line of the launch record (`env_log` in the game.json, spec
/// render-frame.md FMc): `Active change (t): profile OLD/OLD (mixed p) to profile NEW/NEW (mixed p)`; the old side is the one on screen.
/// At 23:00 the pair after "to" (the setting list the second clock set draws, INFERRED, spec FNc). None when the launch has no such line (older refs).
pub fn drawn_entries(json: &str, clock: &str) -> Option<Vec<(usize, usize)>> {
    let mut lines = json.lines().skip_while(|l| !l.contains("\"env_log\""));
    if lines.next()?.trim_end().ends_with("[]") {
        return None;
    }
    lines
        .take_while(|l| !l.trim_start().starts_with(']'))
        .find(|l| l.contains("Active change"))
        .and_then(|l| {
            // 23:00 [INFERRED, spec FNc]: the R-BAR recipe sets the clock twice, so the second set draws the setting list, the pair after
            // "to". The six 23:00 stills split by its keyframe-32 entry (5.2 at 11; 14.8 to 18.8 at 2, 0, 1), not by the old side.
            // Sorted by keyframe so the spot reads `32:e,33:e`.
            if clock == "2300" {
                let at = l.find(" to profile ")?;
                let mut p = parse_entries(&l[at + 4..])?;
                p.sort_unstable();
                Some(p)
            } else {
                parse_entries(l)
            }
        })
}

/// The `log_s` stamps of a launch record (game-log seconds since launch, `wts-baseline shots`): (second clock set, main screenshot line).
/// None for launches recorded before the stamps existed, or when either is null.
pub fn log_stamps(json: &str) -> Option<(f64, f64)> {
    let tail = json.split("\"log_s\":").nth(1)?;
    let tail = tail.split('}').next()?;
    let get = |k: &str| -> Option<f64> {
        let v = tail.split(&format!("\"{k}\":")).nth(1)?;
        v.split([',', '\n']).next()?.trim().parse().ok()
    };
    Some((get("set2")?, get("shot")?))
}

/// Real seconds from the first frame of the stock still's cloud-shadow keys to the screenshot, which is the scroll phase of the cloud
/// layers in the still (spec render-frame.md FPd: a key starts at offset 0 when it enters the layer list and advances by real time).
/// Recoverable only when the drawn pair entered the layer list at a clock set the log stamps:
/// - 13:00: no pair change happened (no Active change line), so the drawn pair's keys have run since the world loaded: phase = screenshot
///   stamp - `world` stamp (the player actor's creation, the last load step; open: RUN cloud-world-marker, whether it is the first sky frame). Older launches have no `world`.
/// - 20:00: the drawn pair is the OLD side of the fade (the launch pair), the same.
/// - 23:00: the drawn pair is the setting list the second clock set draws (INFERRED, spec FNc): phase = screenshot stamp - second set stamp.
pub fn cloud_phase_s(json: &str, clock: &str) -> Result<f64, String> {
    let (set2, shot) = log_stamps(json).ok_or("the launch has no log_s stamps (recorded before the cloud phase stamps)")?;
    if clock == "2300" {
        if shot < set2 {
            return Err(format!("log stamps out of order (set {set2}, shot {shot})"));
        }
        return Ok(shot - set2);
    }
    let world = log_world(json).ok_or("the launch has no log_s world stamp (the launch pair's keys have run since the world loaded)")?;
    if shot < world {
        return Err(format!("log stamps out of order (world {world}, shot {shot})"));
    }
    Ok(shot - world)
}

/// The `world` stamp of `log_s` (game-log seconds), None when absent or null.
pub fn log_world(json: &str) -> Option<f64> {
    let tail = json.split("\"log_s\":").nth(1)?.split('}').next()?;
    tail.split("\"world\":").nth(1)?.split([',', '\n']).next()?.trim().parse().ok()
}

/// After a clock set from the 10:00 start stock draws the side the flag held before it, but the old logs name only the target pair
/// (spec FMa): at 20:00 and 23:00 the drawn entry of those refs is unknown, so their rows are info only.
pub fn drawn_entry_unknown(clock: &str, drawn: bool) -> bool {
    !drawn && (clock == "2000" || clock == "2300")
}

/// Judged unless the box follows something the entry does not fix: cab geometry (headliner), outside light through the side window,
/// and the chase corner, which shows trees by day in the stock pictures.
fn judged(clock: &str, metric: &str) -> bool {
    !(metric == "seat_headliner"
        || metric == "seat_window_left"
        || (metric == "chase_sky_corner" && clock != "2300"))
}

/// Tolerance of the harness: +-20% of stock, at least +-5 luma.
pub fn tolerance(stock: f64) -> (f64, f64) {
    (
        (stock * 0.8).min(stock - 5.0),
        (stock * 1.2).max(stock + 5.0),
    )
}

pub fn run(dirs: &[String]) -> Result<Vec<String>, String> {
    // (clock, key) -> per metric luma sums and the source folders
    let mut groups: Vec<(String, String, Vec<String>, Vec<(String, Vec<f64>)>, bool)> = Vec::new();
    for d in dirs {
        let d = Path::new(d);
        let json = std::fs::read_to_string(d.join("barstow.game.json"))
            .map_err(|e| format!("{}: {e}", d.display()))?;
        let clock =
            clock_of(&json).ok_or_else(|| format!("{}: no time in game.json", d.display()))?;
        let line = json
            .lines()
            .find(|l| l.contains("\"sky_entries\""))
            .unwrap_or_default();
        // The pair on screen when the launch logged it (env_log), else the log line's own pair (the fade target after a clock set).
        let drawn = drawn_entries(&json, &clock);
        let key = key_of(
            &drawn
                .clone()
                .or_else(|| parse_entries(line))
                .ok_or_else(|| format!("{}: no sky entries logged", d.display()))?,
        );
        let drawn = drawn.is_some();
        let name = d
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let i = groups
            .iter()
            .position(|g| g.0 == clock && g.1 == key)
            .unwrap_or_else(|| {
                groups.push((clock.clone(), key.clone(), Vec::new(), Vec::new(), drawn));
                groups.len() - 1
            });
        groups[i].2.push(name);
        for (cam, file) in [
            ("seat", "barstow.game.png"),
            ("chase", "barstow.also1.game.png"),
        ] {
            let (px, w, h, ch) = read_png(&d.join(file))?;
            for (_, bn, b) in BOXES.iter().filter(|b| b.0 == cam) {
                let (l, _) = measure_rects(&px, w, h, ch, b)
                    .ok_or_else(|| format!("{file}: box {bn} does not fit"))?;
                let m = format!("{cam}_{bn}");
                match groups[i].3.iter_mut().find(|x| x.0 == m) {
                    Some(x) => x.1.push(l),
                    None => groups[i].3.push((m, vec![l])),
                }
            }
        }
    }
    groups.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut out = Vec::new();
    for (clock, key, names, metrics, drawn) in groups {
        let unknown = drawn_entry_unknown(&clock, drawn);
        for (m, v) in metrics {
            let mean = v.iter().sum::<f64>() / v.len() as f64;
            let (lo, hi) = tolerance(mean);
            let (lo, hi) = if judged(&clock, &m) && !unknown {
                (format!("{lo:.1}"), format!("{hi:.1}"))
            } else {
                (String::new(), String::new())
            };
            let runs = v
                .iter()
                .map(|x| format!("{x:.1}"))
                .collect::<Vec<_>>()
                .join(", ");
            out.push(format!(
                "render\t{clock}@{key}\t{m}\t{mean:.1}\t{lo}\t{hi}\tluma\tr_setup_done=1, {} launch(es) ({runs}): {}{}\t2026-12-13",
                v.len(),
                names.join(" "),
                if unknown { "; info only: the log names the fade target, not the entry stock drew (spec FMa)" } else { "" }
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_come_from_the_logged_profile_pair() {
        let l = "00:00:56.831 : [env] Regular weather: profile _desert.nice[16][7]/_desert.nice[17][9] mixed 0.26, weather 525600.0min";
        let p = parse_entries(l).unwrap();
        assert_eq!(p, vec![(16, 7), (17, 9)]);
        assert_eq!(key_of(&p), "16:7,17:9");
        assert!(parse_entries("no pair here").is_none());
    }

    #[test]
    fn the_drawn_pair_is_the_old_side_of_the_first_active_change() {
        let json = "{\n  \"env_log\": [\n    \"00:00:30.1 : [env] Active change (0.02): profile _desert.nice[8][9]/_desert.nice[9][9] (mixed 0.50) to profile _desert.nice[26][2]/_desert.nice[25][2] (mixed 0.33)\"\n  ],\n  \"sky_entries\": \"00:00:57.5 : [env] Regular weather: profile _desert.nice[26][2]/_desert.nice[25][2] mixed 0.33\"\n}";
        assert_eq!(drawn_entries(json, "2000").unwrap(), vec![(8, 9), (9, 9)]);
        // an empty or missing env_log never falls through to the sky_entries line (that one is the target)
        let none = json.replace("\"env_log\": [", "\"env_log\": []").lines().filter(|l| !l.contains("Active change") && l.trim() != "],").collect::<Vec<_>>().join("\n");
        assert!(drawn_entries(&none, "2000").is_none());
        assert!(drawn_entries("{\n  \"sky_entries\": \"Active change profile _a[1][2]/_a[2][3]\"\n}", "2000").is_none());
    }

    #[test]
    fn at_2300_the_drawn_pair_is_the_setting_list_after_to() {
        // entry-2300-d4: rising 1:8,2:2, setting 33:10,32:11 (stock sky 5.2, the dark class of kf32 entry 11)
        let json = "{\n  \"env_log\": [\n    \"00:00:36.569 : [env] Active change (0.02): profile _desert.nice[1][8]/_desert.nice[2][2] (mixed 0.99) to profile _desert.nice[33][10]/_desert.nice[32][11] (mixed 0.99)\"\n  ]\n}";
        let p = drawn_entries(json, "2300").unwrap();
        assert_eq!(p, vec![(32, 11), (33, 10)]);
        assert_eq!(key_of(&p), "32:11,33:10");
        assert_eq!(drawn_entries(json, "2000").unwrap(), vec![(1, 8), (2, 2)]);
    }

    #[test]
    fn evening_refs_without_the_drawn_pair_are_info_only() {
        assert!(drawn_entry_unknown("2000", false));
        assert!(drawn_entry_unknown("2300", false));
        assert!(!drawn_entry_unknown("2000", true), "a launch with env_log is judged at its own entry");
        assert!(!drawn_entry_unknown("1300", false), "13:00 draws the pair the log names (rising before the flag flips)");
    }

    #[test]
    fn cloud_phase_is_recoverable_only_when_the_log_stamps_the_key_start() {
        let new = "{\n  \"log_s\": {\n    \"set2\": 60.25,\n    \"shot\": 77.75\n  },\n  \"time\": \"23 0\"\n}";
        assert_eq!(log_stamps(new), Some((60.25, 77.75)));
        assert_eq!(cloud_phase_s(new, "2300").unwrap(), 17.5);
        // 13:00 and 20:00 draw the launch pair: they count from the world stamp, which a launch without it cannot give
        assert!(cloud_phase_s(new, "1300").unwrap_err().contains("world"));
        let w = new.replace("\"set2\"", "\"world\": 22.25,\n    \"set2\"");
        assert_eq!(log_world(&w), Some(22.25));
        assert_eq!(log_stamps(&w), Some((60.25, 77.75)));
        assert_eq!(cloud_phase_s(&w, "1300").unwrap(), 55.5);
        assert_eq!(cloud_phase_s(&w, "2000").unwrap(), 55.5);
        assert_eq!(cloud_phase_s(&w, "2300").unwrap(), 17.5);
        // old launches have no stamps; a null stamp is as good as none
        assert!(cloud_phase_s("{\n  \"time\": \"23 0\"\n}", "2300").unwrap_err().contains("no log_s"));
        let nul = new.replace("77.75", "null");
        assert!(log_stamps(&nul).is_none());
        assert!(cloud_phase_s(&nul, "2300").is_err());
        let back = new.replace("77.75", "50.0");
        assert!(cloud_phase_s(&back, "2300").unwrap_err().contains("out of order"));
    }

    #[test]
    fn clock_label_and_tolerance_follow_the_harness_rule() {
        assert_eq!(clock_of("{\n  \"time\": \"13 0\",\n").unwrap(), "1300");
        let (lo, hi) = tolerance(43.7);
        assert!((lo - 34.96).abs() < 1e-9 && (hi - 52.44).abs() < 1e-9);
        let (lo, hi) = tolerance(6.1);
        assert!((lo - 1.1).abs() < 1e-9 && (hi - 11.1).abs() < 1e-9);
    }
}
