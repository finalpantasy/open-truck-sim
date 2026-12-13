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
    let mut groups: Vec<(String, String, Vec<String>, Vec<(String, Vec<f64>)>)> = Vec::new();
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
        let key = key_of(
            &parse_entries(line)
                .ok_or_else(|| format!("{}: no sky entries logged", d.display()))?,
        );
        let name = d
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let i = groups
            .iter()
            .position(|g| g.0 == clock && g.1 == key)
            .unwrap_or_else(|| {
                groups.push((clock.clone(), key.clone(), Vec::new(), Vec::new()));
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
    for (clock, key, names, metrics) in groups {
        for (m, v) in metrics {
            let mean = v.iter().sum::<f64>() / v.len() as f64;
            let (lo, hi) = tolerance(mean);
            let (lo, hi) = if judged(&clock, &m) {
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
                "render\t{clock}@{key}\t{m}\t{mean:.1}\t{lo}\t{hi}\tluma\tr_setup_done=1, {} launch(es) ({runs}): {}\t2026-12-13",
                v.len(),
                names.join(" ")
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
    fn clock_label_and_tolerance_follow_the_harness_rule() {
        assert_eq!(clock_of("{\n  \"time\": \"13 0\",\n").unwrap(), "1300");
        let (lo, hi) = tolerance(43.7);
        assert!((lo - 34.96).abs() < 1e-9 && (hi - 52.44).abs() < 1e-9);
        let (lo, hi) = tolerance(6.1);
        assert!((lo - 1.1).abs() < 1e-9 && (hi - 11.1).abs() < 1e-9);
    }
}
