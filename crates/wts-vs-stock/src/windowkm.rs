//! `vs-stock window-km [--write]`: the stock window km range of `traffic.tsv`, counted from the stored stock sessions.
//!
//! Sessions are listed in `vs-stock/traffic-window-sessions.tsv` (`session spot_x,z radius_m file`, file relative to the refs
//! root; `.gz` is read as gzip). Each file is a stock lane track or lane decision log: one JSON object per line with `t` (ms),
//! `veh`, `x`, `z`, `len` (lane object length, m) and `w` (hex lane word). The km definition is the like-for-like one of
//! spec 27.77 item 5: displacement of a vehicle between consecutive samples (at most 1.2 s apart, under 25 m), counted at the
//! later sample when it is within the radius of the spot on a lane object of 80 m or more of any kind, no lane-count filter.
//! The row range comes out of the session numbers (lo = lowest, hi = highest, stock = mean), never typed by hand.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

/// Lane objects shorter than this are not counted (stock's row, 27.24 item 1).
pub const MIN_LANE_M: f64 = 80.0;
/// Samples further apart than this (ms) or moving more than [`MAX_STEP_M`] are not one step of one vehicle.
const MAX_GAP_MS: f64 = 1200.0;
const MAX_STEP_M: f64 = 25.0;
/// The length every session is normalized to (the row is km per 300 s).
const NORM_S: f64 = 300.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub t: f64,
    pub veh: String,
    pub x: f64,
    pub z: f64,
    pub len: f64,
    pub q: u32,
}

/// One log line, or None when it is not a vehicle position row (header, `x2` rows, bad text).
pub fn parse_sample(l: &str) -> Option<Sample> {
    let v: serde_json::Value = serde_json::from_str(l).ok()?;
    let w = u32::from_str_radix(v.get("w")?.as_str()?, 16).ok()?;
    Some(Sample {
        t: v.get("t")?.as_f64()?,
        veh: v.get("veh")?.as_str()?.to_string(),
        x: v.get("x")?.as_f64()?,
        z: v.get("z")?.as_f64()?,
        len: v.get("len")?.as_f64()?,
        q: (w >> 8) & 0xf,
    })
}

/// Km driven inside `r` meters of `at` on lane objects of at least `min_len` m with lane count at least `min_q`
/// (0 = any kind), and the time the samples span in seconds.
pub fn window_km(rows: &[Sample], at: [f64; 2], r: f64, min_len: f64, min_q: u32) -> (f64, f64) {
    let mut by: HashMap<&str, Vec<&Sample>> = HashMap::new();
    for s in rows {
        by.entry(s.veh.as_str()).or_default().push(s);
    }
    let mut m = 0.0;
    for rs in by.values_mut() {
        rs.sort_by(|a, b| a.t.total_cmp(&b.t));
        for p in rs.windows(2) {
            let (a, b) = (p[0], p[1]);
            let d = (a.x - b.x).hypot(a.z - b.z);
            if b.t - a.t > MAX_GAP_MS || d >= MAX_STEP_M {
                continue;
            }
            if (b.x - at[0]).hypot(b.z - at[1]) <= r && b.len >= min_len && b.q >= min_q {
                m += d;
            }
        }
    }
    let t0 = rows.iter().map(|s| s.t).fold(f64::INFINITY, f64::min);
    let t1 = rows.iter().map(|s| s.t).fold(f64::NEG_INFINITY, f64::max);
    (m / 1000.0, ((t1 - t0) / 1000.0).max(0.0))
}

/// Km per 300 s of one session text (plain lines).
pub fn per_300s(lines: impl Iterator<Item = String>, at: [f64; 2], r: f64, min_q: u32) -> Option<f64> {
    let rows: Vec<Sample> = lines.filter_map(|l| parse_sample(&l)).collect();
    let (km, span) = window_km(&rows, at, r, MIN_LANE_M, min_q);
    (span > 0.0).then(|| km * NORM_S / span)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub name: String,
    pub at: [f64; 2],
    pub r: f64,
    pub file: String,
}

pub fn parse_sessions(text: &str) -> Result<Vec<Session>, String> {
    let mut out = Vec::new();
    for (n, l) in text.lines().enumerate() {
        if l.trim().is_empty() || l.starts_with('#') {
            continue;
        }
        let c: Vec<&str> = l.split('\t').collect();
        let bad = || format!("line {}: need session, x,z, radius, file", n + 1);
        if c.len() < 4 {
            return Err(bad());
        }
        let (x, z) = c[1].split_once(',').ok_or_else(bad)?;
        out.push(Session {
            name: c[0].into(),
            at: [x.trim().parse().map_err(|_| bad())?, z.trim().parse().map_err(|_| bad())?],
            r: c[2].trim().parse().map_err(|_| bad())?,
            file: c[3].trim().into(),
        });
    }
    Ok(out)
}

/// (lowest, mean, highest) of the session values.
pub fn range(v: &[f64]) -> Option<(f64, f64, f64)> {
    (!v.is_empty()).then(|| {
        (
            v.iter().copied().fold(f64::INFINITY, f64::min),
            v.iter().sum::<f64>() / v.len() as f64,
            v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        )
    })
}

/// The `window_km_per_300s` row of `text` for `spot` with stock, lo, hi, source and date replaced; other lines untouched.
pub fn rewrite_row(text: &str, spot: &str, stock: f64, lo: f64, hi: f64, source: &str, date: &str) -> Option<String> {
    let mut hit = false;
    let mut out = String::new();
    for l in text.split_inclusive('\n') {
        let c: Vec<&str> = l.trim_end_matches(['\n', '\r']).split('\t').collect();
        if !hit && c.len() >= 9 && c[1] == spot && c[2] == "window_km_per_300s" {
            hit = true;
            out.push_str(&format!(
                "{}\t{}\t{}\t{:.1}\t{:.1}\t{:.1}\t{}\t{}\t{}\n",
                c[0], c[1], c[2], stock, lo, hi, c[6], source, date
            ));
        } else {
            out.push_str(l);
        }
    }
    hit.then_some(out)
}

fn read_lines(path: &Path) -> Result<Vec<String>, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let r: Box<dyn Read> = if path.extension().is_some_and(|e| e == "gz") {
        Box::new(flate2::read::GzDecoder::new(f))
    } else {
        Box::new(f)
    };
    BufReader::new(r).lines().collect::<Result<_, _>>().map_err(|e| format!("{}: {e}", path.display()))
}

/// `window-km [--write] [--min-q N]` (N = lane count filter, default 0 = any kind, 2 = the old 27.24 cross-check): prints each session and the range; with `--write` rewrites the traffic.tsv row.
pub fn cli(write: bool, min_q: u32) -> Result<Vec<String>, String> {
    let root = crate::table::root();
    let sess_path = Path::new(&root).join("vs-stock/traffic-window-sessions.tsv");
    let sessions = parse_sessions(&std::fs::read_to_string(&sess_path).map_err(|e| format!("{}: {e}", sess_path.display()))?)?;
    let mut out = Vec::new();
    let mut vals = Vec::new();
    let mut spot = String::new();
    for s in &sessions {
        let lines = read_lines(&Path::new(&root).join(&s.file))?;
        let v = per_300s(lines.into_iter(), s.at, s.r, min_q).ok_or_else(|| format!("{}: no samples", s.name))?;
        out.push(format!("{} {:.1} km per 300 s ({})", s.name, v, s.file));
        spot = format!("{:.0},{:.0}", s.at[0], s.at[1]);
        vals.push(v);
    }
    let (lo, mean, hi) = range(&vals).ok_or("no sessions")?;
    let names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
    out.push(format!("range {lo:.1} to {hi:.1}, mean {mean:.1}, {} sessions", vals.len()));
    if write {
        let tsv = Path::new(&root).join("vs-stock/traffic.tsv");
        let text = std::fs::read_to_string(&tsv).map_err(|e| format!("{}: {e}", tsv.display()))?;
        let src = format!(
            "counted by `vs-stock window-km` from {} ({} sessions, lanes of 80 m or more of any kind within 400 m, displacement, per 300 s; spec 27.77 item 5)",
            names.join(", "),
            names.len()
        );
        let new = rewrite_row(&text, &spot, mean, lo, hi, &src, "2026-12-13").ok_or("no window_km_per_300s row for the spot")?;
        std::fs::write(&tsv, new).map_err(|e| format!("{}: {e}", tsv.display()))?;
        out.push(format!("wrote {}", tsv.display()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(t: u32, veh: &str, x: f64, len: f64, w: &str) -> String {
        format!("{{\"t\":{t},\"veh\":\"{veh}\",\"c\":\"car\",\"x\":{x},\"z\":0.0,\"lane\":\"l\",\"w\":\"{w}\",\"cp\":\"{w}\",\"len\":{len}}}")
    }

    #[test]
    fn counts_displacement_on_lanes_of_80_m_or_more_of_any_kind() {
        // Vehicle A: three samples 0.25 s apart, 5 m each, on a 120 m lane with lane count 1 (a prefab lane): 10 km/1000 = 0.010.
        // Vehicle B: 5 m on a 60 m lane (under 80 m, skipped). Vehicle C: 5 m outside the window.
        let mut l = vec![];
        for (i, x) in [0.0, 5.0, 10.0].iter().enumerate() {
            l.push(row(i as u32 * 250, "A", *x, 120.0, "111110"));
            l.push(row(i as u32 * 250, "B", *x, 60.0, "212210"));
            l.push(row(i as u32 * 250, "C", 900.0 + *x, 120.0, "212210"));
        }
        l.push("{\"x2\":1,\"t\":1}".into());
        let (km, span) = window_km(&l.iter().filter_map(|s| parse_sample(s)).collect::<Vec<_>>(), [0.0, 0.0], 400.0, MIN_LANE_M, 0);
        assert!((km - 0.010).abs() < 1e-9, "{km}");
        assert!((span - 0.5).abs() < 1e-9);
        // With a Q >= 2 filter the one-lane prefab lane drops out.
        let rows: Vec<Sample> = l.iter().filter_map(|s| parse_sample(s)).collect();
        assert_eq!(window_km(&rows, [0.0, 0.0], 400.0, MIN_LANE_M, 2).0, 0.0);
    }

    #[test]
    fn jumps_and_gaps_are_not_driving() {
        let l = [row(0, "A", 0.0, 120.0, "212210"), row(1500, "A", 5.0, 120.0, "212210"), row(1600, "A", 40.0, 120.0, "212210")];
        let rows: Vec<Sample> = l.iter().filter_map(|s| parse_sample(s)).collect();
        assert_eq!(window_km(&rows, [0.0, 0.0], 400.0, MIN_LANE_M, 0).0, 0.0);
    }

    #[test]
    fn a_session_is_normalized_to_300_s() {
        // 10 m in 0.5 s of data is 0.010 km in 0.5 s: 6 km per 300 s.
        let l: Vec<String> = [0.0, 5.0, 10.0].iter().enumerate().map(|(i, x)| row(i as u32 * 250, "A", *x, 120.0, "212210")).collect();
        assert!((per_300s(l.into_iter(), [0.0, 0.0], 400.0, 0).unwrap() - 6.0).abs() < 1e-9);
    }

    #[test]
    fn range_comes_from_the_sessions_and_the_row_is_rewritten() {
        let (lo, mean, hi) = range(&[57.8, 56.5, 61.6]).unwrap();
        assert_eq!((lo, hi), (56.5, 61.6));
        assert!((mean - 58.633).abs() < 0.01);
        let t = "# c\ntraffic\t-95700,12500\tchanges_per_km\t0.4\t0.3\t0.6\t/km\ts\td\ntraffic\t-95700,12500\twindow_km_per_300s\t57.2\t56.5\t57.8\tkm/300s\told\t2026-12-12\n";
        let n = rewrite_row(t, "-95700,12500", mean, lo, hi, "new", "2026-12-13").unwrap();
        assert!(n.contains("window_km_per_300s\t58.6\t56.5\t61.6\tkm/300s\tnew\t2026-12-13\n"));
        assert!(n.contains("changes_per_km\t0.4\t0.3\t0.6\t/km\ts\td\n") && n.starts_with("# c\n"));
        assert_eq!(rewrite_row(t, "1,2", 1.0, 1.0, 1.0, "s", "d"), None);
    }

    #[test]
    fn session_list_parses() {
        let s = parse_sessions("# h\na-1\t-95700,12500\t400\trt/a1.jsonl.gz\n").unwrap();
        assert_eq!(s, vec![Session { name: "a-1".into(), at: [-95700.0, 12500.0], r: 400.0, file: "rt/a1.jsonl.gz".into() }]);
        assert!(parse_sessions("a-1\tbad\t400\tf\n").is_err());
    }
}
