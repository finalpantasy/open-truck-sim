//! `vs-stock traffic`: headless `wts-traffic run` with `OTS_TRAFFIC_LC_TRACE` at each spot of the reference file,
//! counted per rule and per km, next to stock's rate and accepted range at that spot.

use crate::table::Ref;
use crate::{Row, heavy};
use std::path::Path;

/// Counts from the lane change trace lines of one run.
#[derive(Debug, Default, PartialEq)]
pub struct Counts {
    pub keep_right: u32,
    pub join: u32,
    pub route: u32,
    /// overtake, junction pair, oncoming return and every other reason (stock's "other left").
    pub other: u32,
    pub lines: u32,
}

/// What the run's summary lines say.
#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub changes: u32,
    pub km: f64,
    /// Window km of lanes of 80 m or more of any kind (stock definition, 27.77 item 5); 0 when the line is missing.
    pub lane_km: f64,
    pub stuck: u32,
    pub min_gap: Option<f64>,
}

/// Stock's window: vehicles within this many meters of the spot (27.20 method, `memwatch lanetrack --r 400`).
pub const WINDOW_M: f64 = 400.0;

/// The `x,z` after " at " of a trace line (where the vehicle was when it changed lane).
fn trace_xz(l: &str) -> Option<[f64; 2]> {
    let r = l.split(" at ").nth(1)?.split_whitespace().next()?;
    let (x, z) = r.split_once(',')?;
    Some([x.parse().ok()?, z.parse().ok()?])
}

/// Stock's join zone (27.20: the on-ramp merge and the 2-lane piece after it), a fixed box in world meters.
pub const JOIN_ZONE: [f64; 4] = [-96000.0, -95780.0, 12380.0, 12490.0];

fn in_join_zone(p: [f64; 2]) -> bool {
    p[0] >= JOIN_ZONE[0] && p[0] <= JOIN_ZONE[1] && p[1] >= JOIN_ZONE[2] && p[1] <= JOIN_ZONE[3]
}

/// Lane count Q of the lane left, from "P1/Q2 -> P0/Q2".
fn lane_q(l: &str) -> Option<u32> {
    let a = l.split_once(" -> P")?.0;
    a.rsplit_once("/Q")?.1.parse().ok()
}

/// Lane index P before and after, from "P1/Q2 -> P0/Q2".
fn lane_p(l: &str) -> Option<(u32, u32)> {
    let (a, b) = l.split_once(" -> P")?;
    let from = a.rsplit_once(" P")?.1.split('/').next()?.parse().ok()?;
    let to = b.split('/').next()?.parse().ok()?;
    Some((from, to))
}

/// Counts the real lateral changes (every trace line is one `lc_switch`) that happened within `WINDOW_M` of `spot`.
pub fn count_trace(text: &str, spot: [f64; 2]) -> Counts {
    let mut c = Counts::default();
    for l in text.lines().filter(|l| l.starts_with("lc trace")) {
        match trace_xz(l) {
            Some(p) if (p[0] - spot[0]).hypot(p[1] - spot[1]) <= WINDOW_M => {}
            _ => continue,
        }
        c.lines += 1;
        let why = l
            .split(" why ")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .unwrap_or("other");
        // Stock's rule (27.20 / 27.24): record held = route; else P rises = keep right; else P falls inside the
        // join zone = join; else other. Ours' reason code only decides "record held"; the rest is lane geometry.
        if why.starts_with("route_") {
            c.route += 1;
            continue;
        }
        match (lane_p(l), trace_xz(l)) {
            (Some((from, to)), _) if to > from => c.keep_right += 1,
            (Some((from, to)), Some(p)) if to < from && (in_join_zone(p) || lane_q(l) >= Some(3)) => c.join += 1,
            _ => c.other += 1,
        }
    }
    c
}

fn after<'a>(l: &'a str, key: &str) -> Option<&'a str> {
    l.split(key).nth(1).and_then(|r| {
        r.split(|ch: char| ch.is_whitespace() || ch == ',' || ch == ';')
            .next()
    })
}

pub fn parse_summary(text: &str) -> Summary {
    let mut s = Summary::default();
    for l in text.lines() {
        if let Some(r) = l.strip_prefix("window lane changes ") {
            s.changes = r
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            s.km = after(l, " over ")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0);
        }
        if l.starts_with("window lane km ") {
            s.lane_km = after(l, "window lane km ").and_then(|v| v.parse().ok()).unwrap_or(0.0);
        }
        if l.starts_with("spawned ") {
            s.stuck = after(l, "stuck ").and_then(|v| v.parse().ok()).unwrap_or(0);
            s.min_gap = after(l, "smallest bumper gap ").and_then(|v| v.parse().ok());
        }
    }
    s
}

/// Length of each run, seconds (the window km row is normalized to this).
pub const RUN_SECONDS: f64 = 300.0;

/// Seeds per spot (`--seed 0..SEEDS`, 0 = the default stream): the rows rest on pooled runs, not one Poisson draw.
pub const SEEDS: u32 = 8;

/// Pooled runs of one spot: counts, km and stuck add; the smallest gap is the smallest of all.
#[derive(Debug, Default, PartialEq)]
pub struct Pooled {
    pub counts: Counts,
    pub summary: Summary,
    pub runs: u32,
}

pub fn pool(runs: &[(Counts, Summary)]) -> Pooled {
    let mut p = Pooled { runs: runs.len() as u32, ..Pooled::default() };
    for (c, s) in runs {
        p.counts.keep_right += c.keep_right;
        p.counts.join += c.join;
        p.counts.route += c.route;
        p.counts.other += c.other;
        p.counts.lines += c.lines;
        p.summary.changes += s.changes;
        p.summary.km += s.km;
        p.summary.lane_km += s.lane_km;
        p.summary.stuck += s.stuck;
        p.summary.min_gap = match (p.summary.min_gap, s.min_gap) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    p
}

/// Arguments of one spot headless run. `--heading 0` keeps the standing player where it is: without it the player snaps
/// onto the nearest main lane and blocks it (spec 27.25 item 3: queue of 25 behind the player, window km 15.9 instead of 32).
pub fn run_args(at: &str) -> Vec<String> {
    let secs = format!("{RUN_SECONDS}");
    ["run", "--at", at, "--heading", "0", "--stock-pose", "--seconds", &secs]
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn per_km(n: u32, km: f64) -> f64 {
    f64::from(n) / km.max(1e-9)
}

/// The table rows of one spot: one per reference metric, ours measured from the counts and summary.
pub fn spot_rows(refs: &[&Ref], p: &Pooled) -> Vec<Row> {
    let (c, s) = (&p.counts, &p.summary);
    refs.iter()
        .map(|r| {
            let (ours, detail) = match r.metric.as_str() {
                "changes_per_km" => (
                    per_km(s.changes, s.km),
                    format!("{} in {:.0} km, {} runs", s.changes, s.km, p.runs),
                ),
                "keep_right_per_km" => (per_km(c.keep_right, s.km), format!("{}", c.keep_right)),
                "join_per_km" => (per_km(c.join, s.km), format!("{}", c.join)),
                "route_per_km" => (per_km(c.route, s.km), format!("{}", c.route)),
                "other_per_km" => (per_km(c.other, s.km), format!("{}", c.other)),
                // Window km of a 300 s run, stock definition exactly (spec 27.77 item 5): "Stock's row counts lane objects
                // >= 80 m of any kind: these include prefab lanes of 100 to 120 m and exclude the road pieces under 80 m."
                // Ours counts every lane (edge) of 80 m or more, road or prefab, whatever its lane count.
                "window_km_per_300s" => (s.lane_km * 300.0 / (RUN_SECONDS * f64::from(p.runs.max(1))), format!("{:.1} km in {} runs", s.lane_km, p.runs)),
                "stuck" => (f64::from(s.stuck), String::new()),
                "min_gap_m" => (s.min_gap.unwrap_or(f64::NAN), String::new()),
                m => (f64::NAN, format!("unknown metric {m}")),
            };
            Row {
                label: format!("{} {}", r.spot, r.metric),
                ours,
                detail,
                r: (*r).clone(),
            }
        })
        .collect()
}

/// One seeded run of one spot, read back: its trace counts and summary.
fn one_run(
    exe: &Path,
    dir: &Path,
    n: usize,
    seed: u32,
    spot: &str,
    xz: [f64; 2],
) -> Result<(Counts, Summary), String> {
    let log = dir.join(format!("spot{n}-seed{seed}.txt"));
    let at = format!("{},30,{}", xz[0], xz[1]);
    let mut args = run_args(&at);
    args.splice(args.len() - 2..args.len() - 2, ["--seed".to_string(), seed.to_string()]);
    heavy(
        &format!("vs-stock-traffic-{n}-{seed}"),
        "--cpu",
        580,
        exe,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        &[("OTS_TRAFFIC_LC_TRACE", "1")],
        &log,
    )?;
    let text = std::fs::read_to_string(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let (c, s) = (count_trace(&text, xz), parse_summary(&text));
    if s.km <= 0.0 {
        return Err(format!(
            "{spot}: no 'window lane changes ... over N km' line (run failed? see {})",
            log.display()
        ));
    }
    Ok((c, s))
}

/// Runs every spot of the reference file `SEEDS` times (all runs in parallel processes, the queue limits them);
/// returns the rows of the pooled runs, or the first failure.
pub fn run(refs: &[Ref], exe: &Path, dir: &Path) -> Result<Vec<Row>, String> {
    let mut spots: Vec<&str> = Vec::new();
    for r in refs {
        if !spots.contains(&r.spot.as_str()) {
            spots.push(&r.spot);
        }
    }
    let mut xzs = Vec::new();
    for spot in &spots {
        let xz: Vec<&str> = spot.split(',').collect();
        if xz.len() != 2 {
            return Err(format!("spot '{spot}' is not X,Z"));
        }
        let p = |v: &str| v.trim().parse::<f64>().map_err(|e| format!("spot '{spot}': {e}"));
        xzs.push([p(xz[0])?, p(xz[1])?]);
    }
    let results: Vec<Vec<Result<(Counts, Summary), String>>> = std::thread::scope(|sc| {
        let handles: Vec<Vec<_>> = spots
            .iter()
            .enumerate()
            .map(|(i, spot)| {
                (0..SEEDS)
                    .map(|seed| {
                        let xz = xzs[i];
                        sc.spawn(move || one_run(exe, dir, i + 1, seed, spot, xz))
                    })
                    .collect()
            })
            .collect();
        handles
            .into_iter()
            .map(|hs| {
                hs.into_iter()
                    .map(|h| h.join().unwrap_or_else(|_| Err("run thread panicked".into())))
                    .collect()
            })
            .collect()
    });
    let mut rows = Vec::new();
    for (spot, rs) in spots.iter().zip(results) {
        let runs = rs.into_iter().collect::<Result<Vec<_>, _>>()?;
        let mine: Vec<&Ref> = refs.iter().filter(|r| r.spot == *spot).collect();
        rows.extend(spot_rows(&mine, &pool(&runs)));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table;

    fn one(counts: Counts, summary: Summary) -> Pooled {
        Pooled { counts, summary, runs: 1 }
    }

    const SPOT: [f64; 2] = [-95700.0, 12500.0];

    const TRACE: &str = "lc trace t 3.0: slot 1 at -95700.0,12500.0 v 20.0 age 5.0 P0/Q2 -> P1/Q2 edge 4 -> 5 item 9 why keep_right fx 0.10 left 50\n\
lc trace t 4.0: slot 2 at -95900.0,12440.0 v 20.0 age 5.0 P1/Q2 -> P0/Q2 edge 4 -> 5 item 9 why lane_join fx 0.10 left 50\n\
lc trace t 5.0: slot 3 at -95600.0,12600.0 v 20.0 age 5.0 P1/Q2 -> P0/Q2 edge 4 -> 5 item 9 why route_record fx 0.10 left 50\n\
lc trace t 6.0: slot 3 at -95600.0,12600.0 v 20.0 age 5.0 P1/Q2 -> P0/Q2 edge 4 -> 5 item 9 why overtake_pull fx 0.10 left 50\n\
lc trace t 7.0: slot 3 at -95600.0,12600.0 v 20.0 age 5.0 P1/Q2 -> P0/Q2 edge 4 -> 5 item 9 why other fx 0.10 left 50\n\
lc trace t 8.0: slot 4 at -95000.0,12500.0 v 20.0 age 5.0 P1/Q2 -> P0/Q2 edge 4 -> 5 item 9 why keep_right fx 0.10 left 50\n\
t 10.0 s: 5 alive\n\
spawned 378, taken out: far 293, lane end 38, stuck 2; most alive 47; smallest bumper gap 0.66 m; vehicle-steps moving 5\n\
lane changes 99 over 300.0 km on lanes of roads with 2 or more lanes: 0.33 per km\n\
window lane changes 5 within 400 m of -95700.0,12500.0 over 80.0 km on lanes of roads with 2 or more lanes: 0.06 per km\n";

    #[test]
    fn pools_runs_and_normalizes_window_km() {
        let run = |kr, join, changes, km, stuck, gap| {
            (
                Counts { keep_right: kr, join, route: 0, other: 1, lines: kr + join + 1 },
                Summary { changes, km, lane_km: km, stuck, min_gap: gap },
            )
        };
        let p = pool(&[run(1, 2, 4, 30.0, 1, Some(0.8)), run(0, 1, 2, 34.0, 2, Some(0.5)), run(2, 0, 3, 36.0, 0, None)]);
        assert_eq!(p.runs, 3);
        assert_eq!(p.counts, Counts { keep_right: 3, join: 3, route: 0, other: 3, lines: 9 });
        assert_eq!(p.summary, Summary { changes: 9, km: 100.0, lane_km: 100.0, stuck: 3, min_gap: Some(0.5) });
        // Rates are pooled events over pooled km; the window row is km per 300 s run.
        let r = table::parse("id\tspot\tmetric\tstock\tlo\thi\tunit\tsource\tdate\ntraffic\t1,2\tchanges_per_km\t0.1\t0.05\t0.2\t/km\tx\td\ntraffic\t1,2\twindow_km_per_300s\t30\t20\t40\tkm\tx\td\n").unwrap();
        let rows = spot_rows(&r.iter().collect::<Vec<_>>(), &p);
        assert!((rows[0].ours - 0.09).abs() < 1e-9, "{}", rows[0].ours);
        assert!(rows[0].detail.contains("9 in 100 km"), "{}", rows[0].detail);
        assert!((rows[1].ours - 100.0 / 3.0).abs() < 1e-9, "{}", rows[1].ours);
    }

    #[test]
    fn counts_trace_by_rule() {
        assert_eq!(
            count_trace(TRACE, SPOT),
            Counts {
                keep_right: 1,
                join: 1,
                route: 1,
                other: 2,
                lines: 5
            }
        );
    }

    #[test]
    fn classifies_by_lane_geometry_like_stock_not_by_reason_code() {
        let l = |x: &str, from: u32, to: u32, why: &str| {
            format!("lc trace t 1.0: slot 1 at {x} v 20.0 age 5.0 P{from}/Q2 -> P{to}/Q2 edge 4 -> 5 item 9 why {why} fx 0.10 left 50\n")
        };
        let l3 = |x: &str, from: u32, to: u32, why: &str| l(x, from, to, why).replace("/Q2", "/Q3");
        let t = [
            l("-95900.0,12440.0", 2, 1, "junction_pair"),   // left inside the zone: join
            l("-95900.0,12440.0", 1, 2, "overtake_return"), // P rises: keep right
            l("-95900.0,12440.0", 2, 1, "route_record"),    // record held: route
            l("-95500.0,12440.0", 2, 1, "lane_join"),       // left outside the zone: other
            // 3-lane lane, P falls outside the box: join (27.22 item 4)
            l3("-95900.0,12560.0", 3, 2, "lane_join"),
            l("-95900.0,12440.0", 1, 2, "keep_right"),
        ]
        .concat();
        let c = count_trace(&t, [-95900.0, 12440.0]);
        assert_eq!(c, Counts { keep_right: 2, join: 2, route: 1, other: 1, lines: 6 });
    }

    #[test]
    fn reads_summary() {
        assert_eq!(
            parse_summary(TRACE),
            Summary {
                changes: 5,
                km: 80.0,
                lane_km: 0.0,
                stuck: 2,
                min_gap: Some(0.66)
            }
        );
    }

    fn refs() -> Vec<Ref> {
        let t = "a\ts\tchanges_per_km\t0.29\t0.07\t0.51\t/km\tx\td\na\ts\troute_per_km\t0.08\t0.01\t0.19\t/km\tx\td\na\ts\tmin_gap_m\t-\t0\t\tm\tx\td\na\ts\tstuck\t-\t\t\tn\tx\td\n";
        table::parse(t).unwrap()
    }

    #[test]
    fn rows_judge_per_km_against_the_range() {
        let r = refs();
        let all: Vec<&Ref> = r.iter().collect();
        let rows = spot_rows(&all, &one(count_trace(TRACE, SPOT), parse_summary(TRACE)));
        let v: Vec<_> = rows.iter().map(|x| x.verdict().name()).collect();
        // 5/80 = 0.0625 < 0.07 FAIL; route 1/80 = 0.0125 in 0.01..0.19 PASS; gap 0.66 >= 0 PASS; stuck info.
        assert_eq!(v, ["FAIL", "PASS", "PASS", "info"]);
    }

    #[test]
    fn the_run_does_not_snap_the_player_onto_a_lane() {
        let a = run_args("-95700,30,12500");
        let i = a.iter().position(|x| x == "--heading").expect("--heading given");
        assert_eq!(a[i + 1], "0");
        assert!(a.iter().any(|x| x == "--stock-pose"), "the camera zone sits at the measured cab camera, not the truck origin (27.41)");
        assert_eq!(&a[..3], ["run", "--at", "-95700,30,12500"]);
        assert_eq!(a.last().map(String::as_str), Some("300"));
    }

    #[test]
    fn window_km_row_is_per_300_s_against_the_like_for_like_range() {
        let t = "a\ts\twindow_km_per_300s\t57.2\t56.5\t57.8\tkm\tx\td\n";
        let r = table::parse(t).unwrap();
        let all: Vec<&Ref> = r.iter().collect();
        let km = |k: f64| {
            let s = Summary { lane_km: k, km: 999.0, ..Summary::default() };
            spot_rows(&all, &one(Counts::default(), s))[0].verdict().name()
        };
        // ours 31.4 km in a 300 s run is below stock's 56.5..57.8 (FAIL-low until RT-DENS-A-CENSUS); 57 is inside.
        assert_eq!(km(31.4), "FAIL");
        assert_eq!(km(57.0), "PASS");
    }

    #[test]
    fn parses_the_window_lane_km_of_lanes_of_80_m_or_more() {
        let s = parse_summary("window lane changes 5 within 400 m of 1.0,2.0 over 12.0 km on lanes of roads with 2 or more lanes: 0.4 per km\nwindow lane km 61.5 within 400 m over lanes of 80 m or more of any kind\n");
        assert_eq!((s.km, s.lane_km), (12.0, 61.5));
    }

    #[test]
    fn a_missing_gap_fails_instead_of_passing() {
        let r = refs();
        let rows = spot_rows(&[&r[2]], &one(Counts::default(), Summary { km: 1.0, ..Summary::default() }));
        assert_eq!(rows[0].verdict().name(), "FAIL");
    }
}
