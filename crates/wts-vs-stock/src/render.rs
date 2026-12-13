//! `vs-stock render`: stills of ours at the Barstow seat and chase poses at 13:00, 20:00 and 23:00, measured in the fixed boxes of
//! `run/lanes/render-boxes.md` (Rec.709 luma of 8-bit sRGB, mean over the box, boxes given at 1280 wide and scaled to the picture).
//! One release `ots play --still-list` per clock and stock sky entry (hidden, muted, clear weather; `OTS_SKY_VARIANT` and `OTS_SKY_KF` pinned to the entries the stock launch drew), side by side.
//! Spot column of the reference file = `<clock>@<kf>:<entry>,<kf>:<entry>` (clock `1300`, `2000`, `2300`), metric = `<cam>_<box>`, unit `luma`; the table shows the worst entry per clock and box.

use std::path::Path;

use crate::table::Ref;
use crate::{Row, heavy};

/// (clock label, `--time` value).
pub const CLOCKS: [(&str, &str); 3] = [("1300", "13:00"), ("2000", "20:00"), ("2300", "23:00")];
const STAND: &str = "stand=-95851.8,12555.4,lane";
const TRUCK: [&str; 4] = [
    "--truck",
    "peterbilt.389",
    "--truck-preset",
    "def/vehicle/truck_desktop/peterbilt_389.sii",
];
/// Fixed boxes (x0, y0, x1, y1; end exclusive) at 1280x720: (camera, name, box).
/// A box is one or more rects pooled by pixel count (a mask is the rects around the excluded region).
pub const BOXES: [(&str, &str, &[[u32; 4]]); 7] = [
    ("seat", "sky", &[[500, 248, 640, 268]]),
    ("seat", "headliner", &[[480, 165, 780, 190]]),
    // Roof minus the fatigue toast (x 520-760, y 30-90 in the stock 13:00 and 20:00 stills): left and right of it, both sides.
    ("seat", "roof", &[[420, 30, 510, 80], [770, 30, 860, 80]]),
    // Left side window (mirror arm, ground, trees), not the A-pillar: follows outside light, so info only in the ref file.
    ("seat", "window_left", &[[110, 200, 170, 400]]),
    ("seat", "road_left", &[[380, 375, 540, 415]]),
    ("chase", "sky_corner", &[[0, 0, 160, 80]]),
    ("chase", "road", &[[200, 420, 400, 520]]),
];

/// Box scaled to a picture `width` wide (round half to even, as the python tool did).
fn scaled(b: [u32; 4], width: u32) -> [usize; 4] {
    let s = f64::from(width) / 1280.0;
    b.map(|v| (f64::from(v) * s).round_ties_even() as usize)
}

/// Mean Rec.709 luma and mean (R, G, B) of a box of an RGB or RGBA picture. None when the box is empty or outside.
pub fn measure(
    px: &[u8],
    w: usize,
    h: usize,
    chans: usize,
    b: [u32; 4],
) -> Option<(f64, [f64; 3])> {
    measure_rects(px, w, h, chans, &[b])
}

/// Same over several rects pooled by pixel count (keep them apart: overlaps count twice). None when a rect is empty or outside, or there are none.
pub fn measure_rects(
    px: &[u8],
    w: usize,
    h: usize,
    chans: usize,
    rects: &[[u32; 4]],
) -> Option<(f64, [f64; 3])> {
    if rects.is_empty() || px.len() < w * h * chans {
        return None;
    }
    let mut sum = [0.0f64; 3];
    let mut n = 0.0;
    for b in rects {
        let [x0, y0, x1, y1] = scaled(*b, w as u32);
        if x1 > w || y1 > h || x0 >= x1 || y0 >= y1 {
            return None;
        }
        for y in y0..y1 {
            for x in x0..x1 {
                let p = (y * w + x) * chans;
                for c in 0..3 {
                    sum[c] += f64::from(px[p + c]);
                }
            }
        }
        n += ((x1 - x0) * (y1 - y0)) as f64;
    }
    let m = sum.map(|v| v / n);
    Some((0.2126 * m[0] + 0.7152 * m[1] + 0.0722 * m[2], m))
}

pub fn read_png(path: &Path) -> Result<(Vec<u8>, usize, usize, usize), String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut d = png::Decoder::new(std::io::BufReader::new(f));
    d.set_transformations(png::Transformations::EXPAND);
    let mut r = d
        .read_info()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("png too large")?];
    let info = r
        .next_frame(&mut buf)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let chans = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        t => {
            return Err(format!(
                "{}: color type {t:?} not supported",
                path.display()
            ));
        }
    };
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!("{}: not 8 bit", path.display()));
    }
    buf.truncate(info.buffer_size());
    Ok((buf, info.width as usize, info.height as usize, chans))
}

/// One measured box: clock label, `<cam>_<box>`, luma of each repeat, mean RGB over the repeats.
pub type Got = (String, String, Vec<f64>, [f64; 3]);

/// Run-to-run spread above which a box is shown but not judged (owner note 12-12: the same pose gave 25.0 to 33.0 across runs).
pub const SPREAD_PCT: f64 = 2.0;
/// ... and the spread must also be more than this many luma steps (a 0.1 step in a near-black box is not a failure to repeat).
pub const SPREAD_MIN_LUMA: f64 = 0.3;

/// Rows of the reference file for the measured values. With more than one repeat a box whose max-min spread is over
/// `SPREAD_PCT` of the mean (and over `SPREAD_MIN_LUMA`) is info only: its range is dropped and the detail says why.
pub fn rows(refs: &[Ref], got: &[Got]) -> Vec<Row> {
    refs.iter()
        .map(|r| {
            let Some(g) = got.iter().find(|g| g.0 == r.spot && g.1 == r.metric) else {
                return Row {
                    label: format!("{} {}", r.spot, r.metric),
                    ours: f64::NAN,
                    detail: "no such box or clock measured".into(),
                    r: r.clone(),
                };
            };
            let n = g.2.len() as f64;
            let mean = g.2.iter().sum::<f64>() / n;
            let (lo, hi) =
                g.2.iter()
                    .fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            let pct = if mean > 0.0 {
                (hi - lo) / mean * 100.0
            } else {
                0.0
            };
            let unstable = g.2.len() > 1 && pct > SPREAD_PCT && hi - lo > SPREAD_MIN_LUMA;
            let mut r = r.clone();
            let mut detail = format!("rgb {:.0},{:.0},{:.0}", g.3[0], g.3[1], g.3[2]);
            if g.2.len() > 1 {
                detail += &format!("; {} shots {lo:.1}..{hi:.1} spread {pct:.1}%", g.2.len());
                if unstable {
                    (r.lo, r.hi) = (None, None);
                    detail += " > 2%: info only";
                }
            }
            Row {
                label: format!("{} {}", r.spot, r.metric),
                ours: mean,
                detail,
                r,
            }
        })
        .collect()
}

/// Shots per pose and clock: `OTS_VS_RENDER_REPEAT` (default 1; 3 checks repeatability and demotes unstable boxes to info).
fn repeats() -> usize {
    std::env::var("OTS_VS_RENDER_REPEAT")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n| (1..=9).contains(n))
        .unwrap_or(1)
}

/// The stock stills must come from engine-default graphics: the launch recorded `r_setup_done=1` (else the game's first-run
/// auto setup picks values per GPU, FLi) and the config the game left holds the engine defaults of the cvars that setup changes.
pub fn stock_launch_ok(launch: &str, config: &str) -> Result<(), String> {
    if !launch.lines().any(|l| l.trim() == "r_setup_done=1") {
        return Err("launch-cvars.txt missing or without r_setup_done=1 (first-run auto setup makes stills GPU dependent)".into());
    }
    for (k, v) in [
        ("r_interior_shadow", "1"),
        ("r_ssao", "2"),
        ("r_aa", "6"),
        ("r_sun_shadow_quality", "3"),
    ] {
        let want = format!("uset {k} \"{v}\"");
        if !config.lines().any(|l| l.trim() == want) {
            return Err(format!(
                "config.cfg missing or without {want} (engine default)"
            ));
        }
    }
    Ok(())
}

/// `vs-stock measure seat|chase PNG...`: the harness's own box luma and RGB per picture (to remeasure stock refs).
pub fn measure_cli(cam: &str, files: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for f in files {
        let (px, w, h, ch) = read_png(Path::new(f))?;
        let mut line = f.clone();
        for (_, bn, b) in BOXES.iter().filter(|b| b.0 == cam) {
            let (l, c) = measure_rects(&px, w, h, ch, b)
                .ok_or_else(|| format!("{f} is {w}x{h}: box {bn} does not fit"))?;
            line.push_str(&format!(
                " {bn} {l:.1} ({:.0},{:.0},{:.0})",
                c[0], c[1], c[2]
            ));
        }
        out.push(line);
    }
    Ok(out)
}

/// Spot column of a per-entry row: `<clock>@<kf>:<entry>,<kf>:<entry>` (the entries the stock launch drew, `vs-stock render-refs`).
fn split_spot(spot: &str) -> (&str, &str) {
    spot.split_once('@').unwrap_or((spot, ""))
}

/// `--time` value of a spot's clock (`1300` is `13:00`).
fn clock_arg(spot: &str) -> String {
    let c = split_spot(spot).0;
    CLOCKS
        .iter()
        .find(|x| x.0 == c)
        .map_or(c.to_string(), |x| x.1.to_string())
}

/// Per-entry launches per clock: `OTS_VS_RENDER_ENTRIES` (default 2, `all` = every entry in the file). Each ours launch costs one queue slot,
/// so the default covers the first and the last entry key of each clock (sorted by key).
fn max_entries() -> usize {
    match std::env::var("OTS_VS_RENDER_ENTRIES") {
        Ok(v) if v == "all" => usize::MAX,
        Ok(v) => v.parse().ok().filter(|n| *n >= 1).unwrap_or(2),
        Err(_) => 2,
    }
}

/// The distinct spots (`clock@key`) of the file, at most `max` per clock: the first and last of the sorted keys, then evenly between.
pub fn entry_spots(refs: &[Ref], max: usize) -> Vec<String> {
    let mut all: Vec<String> = refs
        .iter()
        .filter(|r| r.spot.contains('@'))
        .map(|r| r.spot.clone())
        .collect();
    all.sort();
    all.dedup();
    // A spot whose rows are all info (stock's drawn entry unknown, spec FMa) is run only when its clock has no judged spot.
    let judged = |s: &String| refs.iter().any(|r| &r.spot == s && r.lo.is_some() && r.hi.is_some());
    let all: Vec<String> = all
        .iter()
        .filter(|s| judged(s) || !all.iter().any(|o| split_spot(o).0 == split_spot(s).0 && judged(o)))
        .cloned()
        .collect();
    let mut out = Vec::new();
    for (clock, _) in CLOCKS {
        let ks: Vec<&String> = all.iter().filter(|s| split_spot(s).0 == clock).collect();
        let n = ks.len().min(max);
        for i in 0..n {
            let at = if n == 1 {
                0
            } else {
                i * (ks.len() - 1) / (n - 1)
            };
            out.push(ks[at].clone());
        }
    }
    out
}

/// The `render/<folder>/` directories of the stills the rows came from, named in the source column (`..: entry-1300-s1 ...`).
fn stock_ref_dirs(refs: &[Ref]) -> Vec<std::path::PathBuf> {
    let root = Path::new(&crate::table::root()).join("render");
    let mut v: Vec<std::path::PathBuf> = refs
        .iter()
        .flat_map(|r| {
            r.source
                .split_whitespace()
                .filter(|w| w.starts_with("entry-"))
                .map(|w| root.join(w))
                .collect::<Vec<_>>()
        })
        .collect();
    v.sort();
    v.dedup();
    v
}

/// One row per clock and box for the table: of the entries run, the one furthest from its stock range wins (a failing entry always).
/// The detail names the entry and how many were compared.
pub fn collapse(rows: Vec<Row>) -> Vec<Row> {
    let miss = |r: &Row| -> f64 {
        if r.ours.is_nan() {
            return f64::INFINITY;
        }
        match (r.r.lo, r.r.hi) {
            (Some(lo), Some(hi)) => ((r.ours - (lo + hi) / 2.0) / ((hi - lo) / 2.0)).abs(),
            _ => r.r.stock.map_or(0.0, |s| (r.ours - s).abs() / s.max(1.0)),
        }
    };
    let mut out: Vec<(String, String, usize, Row)> = Vec::new();
    for r in rows {
        let (clock, key) = (
            split_spot(&r.r.spot).0.to_string(),
            split_spot(&r.r.spot).1.to_string(),
        );
        let metric = r.r.metric.clone();
        match out
            .iter_mut()
            .find(|o| o.0 == clock && o.3.r.metric == metric)
        {
            Some(o) => {
                o.2 += 1;
                if miss(&r) > miss(&o.3) {
                    o.1 = key;
                    o.3 = r;
                }
            }
            None => out.push((clock, key, 1, r)),
        }
    }
    out.into_iter()
        .map(|(clock, key, n, mut r)| {
            r.label = format!("{clock} {}", r.r.metric);
            r.detail = format!("worst of {n} @{key}; {}", r.detail);
            r
        })
        .collect()
}

/// Owner order 12-13: no guesses. open: RUN cloud-axis, the axis order and sign of the cloud picture are not read (spec FPc), so the sun-lit rows of a clouded spot stay
/// info until the order is read from stock code or measured in stock; then set this true (the recovered phase already goes to ours).
pub const CLOUD_AXIS_SETTLED: bool = false;

/// Boxes lit by the sun term, the only ones a cloud shadow darkens (the sky, headliner and window boxes do not follow it).
pub const SUN_LIT: [&str; 3] = ["seat_roof", "seat_road_left", "chase_road"];

/// The stock scroll phase of a spot: the real seconds from its cloud keys' first frame to the screenshot, the same for every stock still of
/// the spot (their spread must stay within a second), or the reason it cannot be recovered (`refs::cloud_phase_s`).
pub fn spot_phase(refs: &[Ref], spot: &str) -> Result<f64, String> {
    let root = Path::new(&crate::table::root()).join("render");
    let clock = split_spot(spot).0;
    let mut dirs: Vec<String> = refs
        .iter()
        .filter(|r| r.spot == spot)
        .flat_map(|r| r.source.split_whitespace().filter(|w| w.starts_with("entry-")).map(String::from).collect::<Vec<_>>())
        .collect();
    dirs.sort();
    dirs.dedup();
    if dirs.is_empty() {
        return Err("no stock ref folder named for the spot".into());
    }
    let mut ph = Vec::new();
    for d in &dirs {
        let json = std::fs::read_to_string(root.join(d).join("barstow.game.json")).map_err(|e| format!("{d}: {e}"))?;
        ph.push(crate::refs::cloud_phase_s(&json, clock)?);
    }
    let (lo, hi) = ph.iter().fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
    if hi - lo > 1.0 {
        return Err(format!("the stock stills of the spot disagree on the phase ({lo:.1} to {hi:.1} s)"));
    }
    Ok(ph.iter().sum::<f64>() / ph.len() as f64)
}

/// The largest `cloud shadow layers: N` of an ours launch log (0 when none).
pub fn cloud_layers_in_log(log: &str) -> usize {
    log.lines().filter_map(|l| l.trim().strip_prefix("cloud shadow layers: ")).filter_map(|n| n.trim().parse().ok()).max().unwrap_or(0)
}

/// Rows whose stock still has a cloud scroll phase nobody recorded: the sun-lit boxes of a spot with cloud layers become info, with the reason.
/// `unknown` is (spot, reason) for those spots.
pub fn demote_cloud(rows: &mut [Row], unknown: &[(String, String)]) {
    for r in rows.iter_mut() {
        let metric = r.r.metric.as_str();
        if !SUN_LIT.contains(&metric) {
            continue;
        }
        if let Some((_, why)) = unknown.iter().find(|u| u.0 == r.r.spot) {
            r.r.lo = None;
            r.r.hi = None;
            r.detail += &format!("; info only: cloud shadow phase of the stock still unknown ({why})");
        }
    }
}

pub fn run(refs: &[Ref], exe: &Path, dir: &Path) -> Result<Vec<Row>, String> {
    for d in stock_ref_dirs(refs) {
        let read = |f: &str| std::fs::read_to_string(d.join(f)).unwrap_or_default();
        stock_launch_ok(&read("launch-cvars.txt"), &read("config.cfg"))
            .map_err(|e| format!("stock refs {}: {e}", d.display()))?;
    }
    let reps = repeats();
    let spots = entry_spots(refs, max_entries());
    if spots.is_empty() {
        return Err("render.tsv has no per-entry rows (spot <clock>@<kf>:<entry>,...)".into());
    }
    // Every spot (clock + the sky entries stock drew) and repeat is its own launch, side by side: spira-tool's queue admits as many as the
    // GPU and CPU budget allows. Ours takes the same entries per keyframe (OTS_SKY_KF) and the first as the pinned variant.
    let runs: Vec<(String, usize)> = spots
        .iter()
        .flat_map(|s| (0..reps).map(move |k| (s.clone(), k)))
        .collect();
    let name = |spot: &str, k: usize| {
        let l = spot.replace(['@', ':', ','], "_");
        if reps == 1 { l } else { format!("{l}-r{k}") }
    };
    let jobs: Vec<_> = runs
        .iter()
        .map(|(spot, k)| {
            let (dir, exe, tag) = (dir.to_path_buf(), exe.to_path_buf(), name(spot, *k));
            let time = clock_arg(spot);
            let key = split_spot(spot).1.to_string();
            let phase = spot_phase(refs, spot).ok().map(|p| format!("{p:.2}"));
            let variant = key
                .split(',')
                .next()
                .and_then(|p| p.split_once(':'))
                .map_or("1".to_string(), |p| p.1.to_string());
            std::thread::spawn(move || -> Result<(), String> {
                let list = dir.join(format!("{tag}.list"));
                let out = |cam: &str| dir.join(format!("{tag}-{cam}.png")).display().to_string();
                std::fs::write(
                    &list,
                    format!(
                        "{STAND} cam=seat out={}\n{STAND} cam=chase out={}\n",
                        out("seat"),
                        out("chase")
                    ),
                )
                .map_err(|e| e.to_string())?;
                let list_s = list.display().to_string();
                let mut args = vec![
                    "play",
                    "--still-list",
                    &list_s,
                    "--hidden",
                    "--mute",
                    "--time",
                    &time,
                    "--weather",
                    "clear",
                    "--settle",
                    "15",
                    "--frame",
                    "1280x720",
                ];
                args.extend(TRUCK);
                let mut env = vec![("OTS_SKY_VARIANT", variant.as_str())];
                if !key.is_empty() {
                    env.push(("OTS_SKY_KF", key.as_str()));
                }
                if let Some(p) = phase.as_deref() {
                    env.push(("OTS_CLOUD_PHASE_S", p));
                }
                heavy(
                    &format!("vs-stock-render-{tag}"),
                    "--gpu",
                    580,
                    &exe,
                    &args,
                    &env,
                    &dir.join(format!("{tag}.log")),
                )
            })
        })
        .collect();
    let mut errs = Vec::new();
    for (j, (spot, k)) in jobs.into_iter().zip(&runs) {
        match j.join() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => errs.push(format!("{}: {e}", name(spot, *k))),
            Err(_) => errs.push(format!("{spot}: thread panicked")),
        }
    }
    if !errs.is_empty() {
        return Err(errs.join("; "));
    }
    let mut got: Vec<Got> = Vec::new();
    for spot in &spots {
        for cam in ["seat", "chase"] {
            let mut per: Vec<(String, Vec<f64>, [f64; 3])> = Vec::new();
            for k in 0..reps {
                let tag = name(spot, k);
                let (px, w, h, ch) = read_png(&dir.join(format!("{tag}-{cam}.png")))?;
                for (i, (_, bn, b)) in BOXES.iter().filter(|b| b.0 == cam).enumerate() {
                    let (l, rgb) = measure_rects(&px, w, h, ch, b).ok_or_else(|| {
                        format!("{tag}-{cam}.png is {w}x{h}: box {bn} does not fit")
                    })?;
                    if per.len() <= i {
                        per.push((format!("{cam}_{bn}"), Vec::new(), [0.0; 3]));
                    }
                    per[i].1.push(l);
                    for c in 0..3 {
                        per[i].2[c] += rgb[c] / reps as f64;
                    }
                }
            }
            got.extend(per.into_iter().map(|(m, l, rgb)| (spot.clone(), m, l, rgb)));
        }
    }
    // Only the entries that were run are judged; the rest of the file is the pool they were chosen from.
    let run_refs: Vec<Ref> = refs
        .iter()
        .filter(|r| spots.contains(&r.spot))
        .cloned()
        .collect();
    let mut rs = rows(&run_refs, &got);
    let unknown: Vec<(String, String)> = spots
        .iter()
        .filter_map(|s| {
            let why = if CLOUD_AXIS_SETTLED {
                spot_phase(refs, s).err()?
            } else {
                "the cloud picture's axis order and sign are not read yet (open: RUN cloud-axis, spec FPc); no picture fit may settle them".to_string()
            };
            let log = std::fs::read_to_string(dir.join(format!("{}.log", name(s, 0)))).unwrap_or_default();
            (cloud_layers_in_log(&log) > 0).then(|| (s.clone(), why))
        })
        .collect();
    demote_cloud(&mut rs, &unknown);
    Ok(collapse(rs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_refs_must_come_from_engine_default_graphics() {
        let cfg = "uset r_interior_shadow \"1\"\nuset r_ssao \"2\"\nuset r_aa \"6\"\nuset r_sun_shadow_quality \"3\"\n";
        assert!(stock_launch_ok("g_traffic=0\nr_setup_done=1\n", cfg).is_ok());
        assert!(
            stock_launch_ok("g_traffic=0\n", cfg).is_err(),
            "no r_setup_done"
        );
        assert!(stock_launch_ok("", cfg).is_err(), "no launch record");
        let auto = cfg.replace("r_interior_shadow \"1\"", "r_interior_shadow \"0\"");
        assert!(
            stock_launch_ok("r_setup_done=1\n", &auto).is_err(),
            "auto-setup value in the config"
        );
    }

    #[test]
    fn unknown_cloud_phase_makes_only_the_sun_lit_rows_of_a_clouded_spot_info() {
        let t = "r\t1300@16:6,17:5\tseat_roof\t39.3\t31.5\t47.2\tluma\tx\td\nr\t1300@16:6,17:5\tseat_sky\t203.7\t162.9\t244.4\tluma\tx\td\nr\t1300@16:1,17:2\tseat_roof\t50.2\t40.1\t60.2\tluma\tx\td\n";
        let refs = crate::table::parse(t).unwrap();
        let got: Vec<Got> = refs.iter().map(|r| (r.spot.clone(), r.metric.clone(), vec![100.0], [1.0; 3])).collect();
        let mut rs = rows(&refs, &got);
        assert!(rs.iter().all(|r| r.verdict().name() == "FAIL"));
        demote_cloud(&mut rs, &[("1300@16:6,17:5".into(), "launch pair".into())]);
        assert_eq!(rs[0].verdict().name(), "info");
        assert!(rs[0].detail.contains("launch pair"), "{}", rs[0].detail);
        assert_eq!(rs[1].verdict().name(), "FAIL", "the sky box does not follow cloud shadows");
        assert_eq!(rs[2].verdict().name(), "FAIL", "a spot without cloud layers stays judged");
    }

    #[test]
    fn cloud_layer_count_is_read_from_the_ours_log() {
        assert_eq!(cloud_layers_in_log("x\ncloud shadow layers: 0\ncloud shadow layers: 2\ny\n"), 2);
        assert_eq!(cloud_layers_in_log("nothing here"), 0);
    }

    #[test]
    fn boxes_scale_with_width_and_round_half_to_even() {
        assert_eq!(scaled([500, 248, 640, 268], 1280), [500, 248, 640, 268]);
        assert_eq!(scaled([500, 248, 640, 268], 1920), [750, 372, 960, 402]);
        // 165 * 1.5 = 247.5 and 45 * 1.5 = 67.5 round to the even neighbour, as the python tool's round() did
        assert_eq!(scaled([165, 45, 0, 0], 1920)[..2], [248, 68]);
    }

    #[test]
    fn luma_is_rec709_of_the_box_mean() {
        // 1280x720 picture, left half (255,0,0), right half (0,0,255); box 600..680 straddles the split at 640.
        let (w, h) = (1280usize, 720usize);
        let mut px = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 3;
                if x < 640 {
                    px[p] = 255;
                } else {
                    px[p + 2] = 255;
                }
            }
        }
        let (l, m) = measure(&px, w, h, 3, [600, 10, 680, 20]).unwrap();
        assert_eq!(m, [127.5, 0.0, 127.5]);
        assert!((l - (0.2126 * 127.5 + 0.0722 * 127.5)).abs() < 1e-9);
        assert!(measure(&px, w, h, 3, [1200, 10, 1300, 20]).is_none());
    }

    #[test]
    fn rows_pair_by_clock_and_box_and_name_a_missing_one() {
        let t =
            "r\t2300\tseat_sky\t6.1\t1.1\t11.1\tluma\tx\td\nr\t2300\tnope\t1\t0\t2\tluma\tx\td\n";
        let refs = crate::table::parse(t).unwrap();
        let got = vec![(
            "2300".to_string(),
            "seat_sky".to_string(),
            vec![5.0],
            [5.0, 5.0, 5.0],
        )];
        let r = rows(&refs, &got);
        assert_eq!(r[0].verdict().name(), "PASS");
        assert!(r[1].ours.is_nan() && r[1].verdict().name() == "FAIL");
    }

    #[test]
    fn a_box_that_does_not_repeat_is_info_only() {
        let t = "r\t1300\tseat_headliner\t20.9\t16.7\t25.1\tluma\tx\td\nr\t1300\tchase_road\t139.9\t111.9\t167.9\tluma\tx\td\n";
        let refs = crate::table::parse(t).unwrap();
        let rgb = [1.0; 3];
        let got = vec![
            (
                "1300".to_string(),
                "seat_headliner".to_string(),
                vec![25.0, 31.0, 33.0],
                rgb,
            ),
            (
                "1300".to_string(),
                "chase_road".to_string(),
                vec![137.0, 137.5, 138.0],
                rgb,
            ),
        ];
        let r = rows(&refs, &got);
        assert_eq!(r[0].verdict().name(), "info");
        assert!(r[0].detail.contains("info only"), "{}", r[0].detail);
        assert_eq!(r[1].verdict().name(), "PASS"); // spread 0.7%
    }

    #[test]
    fn masked_box_pools_only_its_rects_and_skips_the_toast() {
        // 1280x720, grey 100 everywhere, the toast (x 520..760, y 30..90) white: the roof box must not see it.
        let (w, h) = (1280usize, 720usize);
        let mut px = vec![100u8; w * h * 3];
        for y in 30..90 {
            for x in 520..760 {
                let p = (y * w + x) * 3;
                px[p..p + 3].fill(255);
            }
        }
        let roof = BOXES.iter().find(|b| b.1 == "roof").unwrap().2;
        let (l, m) = measure_rects(&px, w, h, 3, roof).unwrap();
        assert_eq!(m, [100.0; 3]);
        assert!((l - 100.0).abs() < 1e-9);
        // the unmasked box would have been lifted by it
        let (l0, _) = measure(&px, w, h, 3, [420, 30, 860, 80]).unwrap();
        assert!(l0 > 120.0);
        // pooled by pixel count, not by rect: a 10x10 rect of 0 and a 30x10 rect of 200 give 150
        let mut q = vec![0u8; w * h * 3];
        for y in 0..10 {
            for x in 20..50 {
                q[(y * w + x) * 3..(y * w + x) * 3 + 3].fill(200);
            }
        }
        let (_, m) = measure_rects(&q, w, h, 3, &[[0, 0, 10, 10], [20, 0, 50, 10]]).unwrap();
        assert_eq!(m, [150.0; 3]);
        assert!(measure_rects(&q, w, h, 3, &[]).is_none());
    }

    fn ref_row(spot: &str, metric: &str, stock: f64) -> Ref {
        let (lo, hi) = crate::refs::tolerance(stock);
        Ref {
            id: "render".into(),
            spot: spot.into(),
            metric: metric.into(),
            stock: Some(stock),
            lo: Some(lo),
            hi: Some(hi),
            unit: "luma".into(),
            source: "s".into(),
            date: "d".into(),
        }
    }

    #[test]
    fn entry_spots_take_first_and_last_key_per_clock() {
        let refs: Vec<Ref> = [
            "1300@16:2,17:8",
            "1300@16:0,17:10",
            "1300@16:6,17:5",
            "2300@33:0,32:0",
        ]
        .iter()
        .map(|s| ref_row(s, "seat_sky", 50.0))
        .collect();
        assert_eq!(
            entry_spots(&refs, 2),
            vec!["1300@16:0,17:10", "1300@16:6,17:5", "2300@33:0,32:0"]
        );
        assert_eq!(entry_spots(&refs, usize::MAX).len(), 4);
        assert_eq!(clock_arg("1300@16:2,17:8"), "13:00");
    }

    #[test]
    fn info_only_entries_are_run_only_when_a_clock_has_no_judged_one() {
        let mut refs: Vec<Ref> = ["2000@8:9,9:9", "2000@26:0,25:0", "2300@33:0,32:0"]
            .iter()
            .map(|s| ref_row(s, "seat_sky", 50.0))
            .collect();
        for r in refs.iter_mut().filter(|r| r.spot != "2000@8:9,9:9") {
            r.lo = None;
            r.hi = None;
        }
        // 20:00 keeps its drawn-entry spot only; 23:00 has nothing judged, so its info spot still runs once info rows show
        assert_eq!(entry_spots(&refs, 2), vec!["2000@8:9,9:9", "2300@33:0,32:0"]);
    }

    #[test]
    fn compare_is_per_entry_and_the_table_shows_the_worst() {
        // Two stock entries of one clock: 50 and 100. Ours matches both (50, 100): both pass. Against the mean (75) neither would.
        let refs = vec![
            ref_row("1300@a", "seat_roof", 50.0),
            ref_row("1300@b", "seat_roof", 100.0),
        ];
        let rgb = [1.0; 3];
        let got = vec![
            (
                "1300@a".to_string(),
                "seat_roof".to_string(),
                vec![52.0],
                rgb,
            ),
            (
                "1300@b".to_string(),
                "seat_roof".to_string(),
                vec![95.0],
                rgb,
            ),
        ];
        let r = collapse(rows(&refs, &got));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].verdict().name(), "PASS");
        assert!(r[0].detail.starts_with("worst of 2 @b"), "{}", r[0].detail);
        // one entry out of range fails the row
        let got = vec![
            (
                "1300@a".to_string(),
                "seat_roof".to_string(),
                vec![52.0],
                rgb,
            ),
            (
                "1300@b".to_string(),
                "seat_roof".to_string(),
                vec![70.0],
                rgb,
            ),
        ];
        let r = collapse(rows(&refs, &got));
        assert_eq!(r[0].verdict().name(), "FAIL");
        assert_eq!(r[0].label, "1300 seat_roof");
    }
    #[test]
    fn side_window_is_named_for_its_content_and_pillar_is_gone() {
        assert!(
            BOXES
                .iter()
                .any(|b| b.0 == "seat" && b.1 == "window_left" && b.2 == [[110, 200, 170, 400]])
        );
        assert!(!BOXES.iter().any(|b| b.1 == "pillar"));
    }
}
