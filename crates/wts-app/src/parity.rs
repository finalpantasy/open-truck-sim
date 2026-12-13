//! `ots parity`: the stock-against-ours picture set (`docs/parity-set.md`).
//!
//! ```text
//! ots parity --spots bench/parity-spots.json --out DIR
//!            [--ours-only | --score-only] [--only ID,ID] [--sky N] [--no-truck] [--cameras slice-cameras.json]
//!            [--runner RW-RUN.EXE --repo ROADWRIGHT --mod START-MOD --run-dir DIR [--queue "WORDS"]]
//! ```
//!
//! Per spot of the list:
//! 1. the game's picture: `wts-baseline shots` (the program next to this one) drives the real
//!    game through `rw-run` and leaves `<id>.game.png` and `<id>.game.json` (where the truck
//!    stood) in DIR. Skipped with `--ours-only`, which reuses the files of an earlier run;
//! 2. our picture `<id>.ours.png`, from the chase camera worked out of the truck's pose.
//!    Skipped with `--score-only`;
//! 3. `<id>.side.png` (game left, ours right) and `<id>.score.json`.
//!
//! `scores.md` and `scores.tsv` in DIR hold the table of all spots.
//!
//! What the numbers are (all on pixels outside the mask: the truck, its shadow and the HUD):
//! - `de`: mean CIE76 colour difference of 8x8-pixel block means. 2.3 is about one just
//!   noticeable step. It mixes tone, missing objects and camera error; it cannot say which.
//! - per region (`sky`, `road`, `terrain`, `vegetation`, `buildings`): colour difference of the
//!   mean colour of hand-placed boxes. Tone of a surface only; blind to shape and texture.
//! - `dl`, `da`, `db`: ours minus game, mean L*, a*, b* (brightness; green-red; blue-yellow).
//!   `stops`: log2 of the mean linear luminance ratio (exposure).
//! - `edge_missing`: percent of the game's edges with no edge of ours within 8 pixels, after
//!   sliding our picture by the whole-picture shift (`shift_x`, `shift_y`, at most 48 pixels)
//!   that matches best. High = objects, markings or texture detail missing or in another place.
//!   `edge_extra`: the same from our side (things we draw that the game does not).
//!   Edges cannot tell a missing object from one drawn too flat to make an edge.
//! - `cells`: the picture as an 8x6 grid; the cells with the most unmatched game edges.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use wts_render::{Camera, Options, Renderer};
use wts_world::Area;

use crate::compare::{Rgba, lab, read, srgb_to_linear};
use crate::{Common, World, take};

/// The region names of the table, in order.
const REGIONS: [&str; 5] = ["sky", "road", "terrain", "vegetation", "buildings"];
/// Colour blocks are this many pixels square; edge cells this many.
pub(crate) const BLOCK: u32 = 8;
const CELL: u32 = 4;
/// An edge is matched by one within this many cells.
const NEAR: i32 = 2;
/// The whole-picture shift is searched this far, in cells.
const SHIFT: i32 = 12;
/// Sobel magnitude (0..255 luma, 3x3 kernel) above which a cell is an edge.
const EDGE: f32 = 48.0;
const GRID: (usize, usize) = (8, 6);

type Box4 = [f64; 4];

fn boxes(v: &Value) -> Result<Vec<Box4>> {
    let Some(list) = v.as_array() else { return Ok(Vec::new()) };
    list.iter()
        .map(|b| {
            let n: Vec<f64> = b.as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
            let b = <Box4>::try_from(n).map_err(|_| anyhow::anyhow!("box {b}: want [x0, y0, x1, y1] as fractions of the picture"))?;
            ensure!(b[0] < b[2] && b[1] < b[3] && b[0] >= 0.0 && b[3] <= 1.0 && b[2] <= 1.0 && b[1] >= 0.0, "box {b:?} is not inside the picture");
            Ok(b)
        })
        .collect()
}

fn pixels(b: Box4, w: u32, h: u32) -> [u32; 4] {
    let px = |v: f64, n: u32| ((v * f64::from(n)).round() as u32).min(n);
    [px(b[0], w), px(b[1], h), px(b[2], w).max(px(b[0], w) + 1).min(w), px(b[3], h).max(px(b[1], h) + 1).min(h)]
}

/// The game's own camera of a pose, from the measurement file (`slice-cameras.json`: position, forward and
/// vertical field of view as the game reported them; no offsets). `cam` is `cam1` (seat) or `cam2` (chase).
pub(crate) fn camera_exact(cams: &Value, id: &str, cam: &str) -> Result<Camera> {
    let e = cams["poses"].as_array().context("cameras file: no poses")?.iter().find(|p| p["id"] == id && p["camera"] == cam).with_context(|| format!("cameras file: no {cam} for {id}"))?;
    let v = |k: &str| -> Result<Vec<f64>> { Ok(e[k].as_array().with_context(|| k.to_string())?.iter().filter_map(Value::as_f64).collect()) };
    let (p, f) = (v("camera_position")?, v("camera_forward")?);
    ensure!(p.len() == 3 && f.len() == 3, "cameras file: {id} {cam} position or forward");
    Ok(Camera { position: [p[0], p[1], p[2]], yaw: f[0].atan2(-f[2]).to_degrees().rem_euclid(360.0), pitch: -f[1].clamp(-1.0, 1.0).asin().to_degrees(), fov_y: e["fov_v_deg"].as_f64().context("fov_v_deg")? as f32, near: e["near_m"].as_f64().unwrap_or(0.1) as f32, roll: 0.0 })
}

/// The chase camera of the game for a truck at `pos` heading `turns` (0 north, 0.25 west): the rest pose of the
/// unit's rig ([`crate::chase_cam`]), no fitted offsets. Pull-in is not applied (parity has no obstacle streamer).
pub(crate) fn camera(_file: &Value, _spot: &Value, pose: &Value) -> Result<Camera> {
    let p: Vec<f64> = pose["position"].as_array().context("pose without position")?.iter().filter_map(Value::as_f64).collect();
    ensure!(p.len() == 3, "pose position");
    let turns = |k: &str| pose[k].as_f64().unwrap_or(0.0) * std::f64::consts::TAU;
    // Heading about +Y (0 north, 0.25 west), nose-up pitch about X, roll about Z: the game's turns as the truck's own frame.
    let rot = glam::Quat::from_rotation_y(turns("heading_turns") as f32) * glam::Quat::from_rotation_x(turns("pitch_turns") as f32) * glam::Quat::from_rotation_z(turns("roll_turns") as f32);
    let heading = crate::fly::play::chase_cam::heading_of(glam::Quat::from_rotation_y(turns("heading_turns") as f32));
    let (position, yaw, pitch, fov_y) = crate::fly::play::chase_cam::rest_place(glam::DVec3::from_slice(&p), rot, heading, 18.0, 9.0);
    ensure!(pose["heading_turns"].as_f64().is_some(), "pose without heading");
    Ok(Camera { position, yaw: yaw.rem_euclid(360.0), pitch, fov_y, near: 0.1, roll: 0.0 })
}

fn render(c: &Common, world: &World, cam: &Camera, w: u32, h: u32, radius: f64, hours: Option<f32>, rain: bool, want_ids: bool, sky: Option<usize>, truck: Option<([f64; 3], f64, f64)>, cube_at: Option<[f64; 3]>) -> Result<(Vec<u8>, Option<crate::parity_ids::Ids>)> {
    let (scene, _) = world.scene(&c.map, Area { center: cam.position, radius })?;
    let flat = wts_render::scene::flatten(&scene, &world.vfs, &world.jobs, &world.cache);
    let flat_ids = want_ids.then(|| wts_render::scene::flatten_ids(&scene, &world.vfs, &world.jobs, &world.cache));
    let mut r = Renderer::new(Options { width: w, height: h, supersample: 2, mesh_shaders: None, lod_pixels: 1.0 })?;
    let mut climate = wts_render::daylight::Climate::load(&world.vfs, "default");
    // A still is one frame: an evening set pins the rising keyframes (G12-SKY-COLOR) and the w ramp reads 16 s after the set, the age of the
    // stock stills (spec 9.13 KS4e); `OTS_SKY_AGE` or `OTS_SKY_W` override.
    if let Some(h) = hours {
        climate.note_clock_set(h);
        climate.sky_age.get_or_insert(16.0);
    }
    if let Some(n) = sky {
        climate.variant = n; // the sky entry both sides are pinned to (docs/slice-defects.md, spec sky-weather §6)
    }
    let lamps = wts_render::daylight::lamps_on_elevation(&world.vfs);
    let mut sky_cache = wts_render::sky::SkyCache::new(2048);
    match hours {
        Some(h) => {
            let dl = wts_render::daylight::Daylight::at(&climate, h, lamps);
            let s = climate.sky_at(h);
            let sky = sky_cache.resolve(&world.vfs, &mut r, &s);
            r.set_daylight(Some(dl));
            r.set_sky(sky);
        }
        // As `ots play` without a clock (daynight.rs): the fixed 1:00 pm light under the game's
        // sky, with the exposure bounds and saturation the climate file gives for that hour.
        None if !climate.is_empty() => {
            let s = climate.sky_at(13.0);
            let sky = sky_cache.resolve(&world.vfs, &mut r, &s);
            r.set_sky(sky);
            r.set_fixed_grade(Some(wts_render::daylight::Daylight::at(&climate, 13.0, lamps).grade));
        }
        None => {}
    }
    let mut weather_args = if rain { vec!["--weather".into(), "rain".into()] } else { Vec::new() };
    let mut weather = crate::weather::Weather::take(&world.vfs, &mut weather_args)?;
    weather.init_gpu(&world.vfs, &mut r);
    weather.frame(&mut r, Some(hours.unwrap_or(13.0)), 0.25);
    r.set_scene(&flat)?;
    // The stock stills were taken at `g_reflection 1` (spec vehicle-reflection-numbers.md section 5): the static
    // cube, unless env WTS_REFLECTION_QUALITY says otherwise. The cube sits at the truck.
    if std::env::var_os("WTS_REFLECTION_QUALITY").is_none() {
        r.set_reflection_quality(1);
    }
    crate::reflection::ensure(&mut r, &world.vfs);
    if let Some(p) = cube_at {
        r.set_vehicle_cube(Some([p[0], p[1] + 3.5, p[2]]))?;
    }
    // Lit signal lamps at the stills' delay after the teleport (parity_signals.rs); `WTS_NO_SIGNALS` leaves them out.
    if std::env::var_os("WTS_NO_SIGNALS").is_none() {
        match crate::fly::play::parity_signals::add(world, &mut r, &c.map, glam::DVec3::from_array(cam.position)) {
            Ok(n) => println!("  signals: {n} lit lamps"),
            Err(e) => eprintln!("  signals not read: {e:#}"),
        }
    }
    // The preview truck, at the pose the game reported (parity_truck.rs); the pictures wait for its chunk.
    let truck_chunk = truck.map(|(p, hd, pt)| crate::fly::play::parity_truck::add(world, &mut r, p, hd, pt)).transpose()?;
    // The first frame warms the pipelines and drains pending skybox uploads.
    for _ in 0..if truck_chunk.is_some() { 600 } else { 4 } {
        r.render(cam)?;
        if r.sky_ready() && truck_chunk.is_none_or(|id| r.chunk_ready(id)) {
            break;
        }
    }
    // A still: the exposure settles on the picture at once (each frame metered from the one before).
    r.set_meter_snap(true);
    for _ in 0..4 {
        r.render(cam)?;
    }
    let (level, exposure) = r.metered();
    let (target, spec_e) = r.metered_spec();
    println!("  meter: level {level:.3}, exposure {exposure:.4}; stock metering: target {target:.4}, exposure {:.4}", spec_e.unwrap_or(0.0));
    if let Some(s) = r.cube_stats() {
        println!("  cube mean luminance +X -X +Y -Y +Z -Z: {:?}", s.map(|f| (f[0] * 1000.0).round() / 1000.0));
        if let Some(rgb) = r.cube_stats_rgb() {
            for (n, f) in ["+X", "-X", "+Y", "-Y", "+Z", "-Z"].iter().zip(rgb) {
                println!("  cube {n} lower half mean rgb {:.3} {:.3} {:.3}", f[0], f[1], f[2]);
            }
        }
    }
    let rgba = r.read_rgba()?;
    let ids = flat_ids.map(|(f, keys)| crate::parity_ids::capture(&mut r, cam, &scene, &flat, (&f, keys))).transpose()?;
    Ok((rgba, ids))
}

/// Where the game put its truck (`<id>.game.json`): position, heading and pitch in turns, for `parity_truck::add`.
fn truck_pose(pose: &Value, off: bool) -> Option<([f64; 3], f64, f64)> {
    let p: Vec<f64> = pose["position"].as_array()?.iter().filter_map(Value::as_f64).collect();
    (!off && p.len() == 3).then(|| ([p[0], p[1], p[2]], pose["heading_turns"].as_f64().unwrap_or(0.0), pose["pitch_turns"].as_f64().unwrap_or(0.0)))
}

// ---------------------------------------------------------------- scores

pub struct Score {
    pub de: f64,
    pub bad_area: f64,
    pub dl: f64,
    pub da: f64,
    pub db: f64,
    pub stops: f64,
    /// Region name, colour difference, L* difference (ours minus game), boxes.
    pub regions: Vec<(String, f64, f64, usize)>,
    pub edge_missing: f64,
    pub edge_extra: f64,
    pub shift: (i32, i32),
    /// Grid cell centre (fractions), percent of its game edges unmatched, game edges in it.
    pub cells: Vec<(f64, f64, f64, usize)>,
}

fn linear(img: &Rgba, i: usize) -> [f64; 3] {
    [0, 1, 2].map(|c| srgb_to_linear(f64::from(img.px[i * 4 + c]) / 255.0))
}

/// Mean linear colour of the unmasked pixels of a pixel box.
fn mean(img: &Rgba, mask: &[bool], b: [u32; 4]) -> Option<[f64; 3]> {
    let (mut sum, mut n) = ([0.0; 3], 0u32);
    for y in b[1]..b[3] {
        for x in b[0]..b[2] {
            let i = (y * img.w + x) as usize;
            if !mask[i] {
                let c = linear(img, i);
                sum = [sum[0] + c[0], sum[1] + c[1], sum[2] + c[2]];
                n += 1;
            }
        }
    }
    // A box that is mostly masked says nothing.
    (n * 2 >= (b[2] - b[0]) * (b[3] - b[1])).then(|| sum.map(|v| v / f64::from(n)))
}

fn luma(c: [f64; 3]) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Edge cells of a picture: Sobel on the mean sRGB luma of CELL-pixel cells.
fn edges(img: &Rgba, mask: &[bool]) -> (usize, usize, Vec<bool>, Vec<bool>) {
    let (w, h) = ((img.w / CELL) as usize, (img.h / CELL) as usize);
    let mut l = vec![0.0f32; w * h];
    let mut dead = vec![false; w * h];
    for cy in 0..h {
        for cx in 0..w {
            let mut s = 0.0f32;
            for y in 0..CELL as usize {
                for x in 0..CELL as usize {
                    let i = (cy * CELL as usize + y) * img.w as usize + cx * CELL as usize + x;
                    s += 0.2126 * f32::from(img.px[i * 4]) + 0.7152 * f32::from(img.px[i * 4 + 1]) + 0.0722 * f32::from(img.px[i * 4 + 2]);
                    dead[cy * w + cx] |= mask[i];
                }
            }
            l[cy * w + cx] = s / (CELL * CELL) as f32;
        }
    }
    let mut e = vec![false; w * h];
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let p = |dx: isize, dy: isize| l[(y as isize + dy) as usize * w + (x as isize + dx) as usize];
            let gx = p(1, -1) + 2.0 * p(1, 0) + p(1, 1) - p(-1, -1) - 2.0 * p(-1, 0) - p(-1, 1);
            let gy = p(-1, 1) + 2.0 * p(0, 1) + p(1, 1) - p(-1, -1) - 2.0 * p(0, -1) - p(1, -1);
            e[y * w + x] = gx.hypot(gy) > EDGE;
        }
    }
    (w, h, e, dead)
}

fn dilate(e: &[bool], w: usize, h: usize, r: i32) -> Vec<bool> {
    let mut row = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            row[y * w + x] = (-r..=r).any(|d| (x as i32 + d).clamp(0, w as i32 - 1) as usize == (x as i32 + d) as usize && e[y * w + (x as i32 + d) as usize]);
        }
    }
    let mut out = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            out[y * w + x] = (-r..=r).any(|d| (0..h as i32).contains(&(y as i32 + d)) && row[(y as i32 + d) as usize * w + x]);
        }
    }
    out
}

pub fn score(game: &Rgba, ours: &Rgba, mask: &[bool], regions: &[(String, Vec<Box4>)]) -> Result<Score> {
    ensure!((game.w, game.h) == (ours.w, ours.h), "the game picture is {}x{}, ours {}x{}", game.w, game.h, ours.w, ours.h);
    let (w, h) = (game.w, game.h);

    // Colour, on block means.
    let (mut de, mut bad, mut n) = (0.0, 0u32, 0u32);
    let (mut d, mut lg, mut lo) = ([0.0; 3], 0.0, 0.0);
    for by in 0..h / BLOCK {
        for bx in 0..w / BLOCK {
            let b = [bx * BLOCK, by * BLOCK, (bx + 1) * BLOCK, (by + 1) * BLOCK];
            let (Some(g), Some(o)) = (mean(game, mask, b), mean(ours, mask, b)) else { continue };
            let (a, c) = (lab(g), lab(o));
            let e = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let one = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
            de += one;
            bad += u32::from(one > 10.0);
            d = [d[0] + e[0], d[1] + e[1], d[2] + e[2]];
            lg += luma(g);
            lo += luma(o);
            n += 1;
        }
    }
    ensure!(n > 0, "the mask covers the whole picture");
    let nf = f64::from(n);

    let mut reg = Vec::new();
    for (name, list) in regions {
        let (mut sum, mut dl, mut k) = (0.0, 0.0, 0usize);
        for b in list {
            let b = pixels(*b, w, h);
            let (Some(g), Some(o)) = (mean(game, mask, b), mean(ours, mask, b)) else { continue };
            let (a, c) = (lab(g), lab(o));
            sum += ((c[0] - a[0]).powi(2) + (c[1] - a[1]).powi(2) + (c[2] - a[2]).powi(2)).sqrt();
            dl += c[0] - a[0];
            k += 1;
        }
        if k > 0 {
            reg.push((name.clone(), sum / k as f64, dl / k as f64, k));
        }
    }

    // Structure, on edge cells.
    let (ew, eh, eg, dead) = edges(game, mask);
    let (_, _, eo, _) = edges(ours, mask);
    let dead = dilate(&dead, ew, eh, NEAR);
    let eg: Vec<bool> = eg.iter().zip(&dead).map(|(e, d)| *e && !*d).collect();
    let eo: Vec<bool> = eo.iter().zip(&dead).map(|(e, d)| *e && !*d).collect();
    let (dg, dox) = (dilate(&eg, ew, eh, NEAR), dilate(&eo, ew, eh, NEAR));
    let (dg1, dox1) = (dilate(&eg, ew, eh, 1), dilate(&eo, ew, eh, 1));
    let (ng, no) = (eg.iter().filter(|e| **e).count(), eo.iter().filter(|e| **e).count());
    // Ours slid by (sx, sy) cells: game cell (x, y) meets our cell (x - sx, y - sy).
    let matched = |sx: i32, sy: i32, dg: &[bool], dox: &[bool]| -> (usize, usize) {
        let (mut hit_g, mut hit_o) = (0, 0);
        for y in 0..eh as i32 {
            let oy = y - sy;
            if oy < 0 || oy >= eh as i32 {
                continue;
            }
            for x in 0..ew as i32 {
                let ox = x - sx;
                if ox < 0 || ox >= ew as i32 {
                    continue;
                }
                let (g, o) = (y as usize * ew + x as usize, oy as usize * ew + ox as usize);
                hit_g += usize::from(eg[g] && dox[o]);
                hit_o += usize::from(eo[o] && dg[g]);
            }
        }
        (hit_g, hit_o)
    };
    // The shift is the one where exact and near-exact edge matches peak (the loose match of the
    // scores below is flat over a few cells and would leave the shift undecided).
    let f1 = |(hg, ho): (usize, usize)| {
        let (recall, precision) = (hg as f64 / ng.max(1) as f64, ho as f64 / no.max(1) as f64);
        2.0 * recall * precision / (recall + precision).max(1e-9)
    };
    let mut best = (0, 0, -1.0f64);
    for sy in -SHIFT..=SHIFT {
        for sx in -SHIFT..=SHIFT {
            // A small pull to zero, so a featureless pair does not wander.
            let v = f1(matched(sx, sy, &eg, &eo)) + f1(matched(sx, sy, &dg1, &dox1)) - 1e-4 * f64::from(sx.abs() + sy.abs());
            if v > best.2 {
                best = (sx, sy, v);
            }
        }
    }
    let (sx, sy, _) = best;
    let (hg, ho) = matched(sx, sy, &dg, &dox);
    let mut cells = Vec::new();
    for gy in 0..GRID.1 {
        for gx in 0..GRID.0 {
            let (mut total, mut miss) = (0usize, 0usize);
            for y in gy * eh / GRID.1..(gy + 1) * eh / GRID.1 {
                for x in gx * ew / GRID.0..(gx + 1) * ew / GRID.0 {
                    if !eg[y * ew + x] {
                        continue;
                    }
                    total += 1;
                    let (ox, oy) = (x as i32 - sx, y as i32 - sy);
                    let hit = ox >= 0 && oy >= 0 && ox < ew as i32 && oy < eh as i32 && dox[oy as usize * ew + ox as usize];
                    miss += usize::from(!hit);
                }
            }
            if total >= 40 {
                cells.push(((gx as f64 + 0.5) / GRID.0 as f64, (gy as f64 + 0.5) / GRID.1 as f64, 100.0 * miss as f64 / total as f64, miss));
            }
        }
    }
    cells.sort_by(|a, b| b.3.cmp(&a.3));
    cells.truncate(5);

    Ok(Score {
        de: de / nf,
        bad_area: 100.0 * f64::from(bad) / nf,
        dl: d[0] / nf,
        da: d[1] / nf,
        db: d[2] / nf,
        stops: (lo / lg.max(1e-9)).log2(),
        regions: reg,
        edge_missing: 100.0 * (1.0 - hg as f64 / ng.max(1) as f64),
        edge_extra: 100.0 * (1.0 - ho as f64 / no.max(1) as f64),
        shift: (sx * CELL as i32, sy * CELL as i32),
        cells,
    })
}

fn mask_of(w: u32, h: u32, list: &[Box4]) -> Vec<bool> {
    let mut m = vec![false; (w * h) as usize];
    for b in list {
        let b = pixels(*b, w, h);
        for y in b[1]..b[3] {
            m[(y * w + b[0]) as usize..(y * w + b[2]) as usize].fill(true);
        }
    }
    m
}

/// `OURS | GAME` with the masked parts greyed, so a reader sees what was scored.
fn side(game: &Rgba, ours: &Rgba, mask: &[bool], out: &Path) -> Result<()> {
    let gap = 8;
    let (w, h) = (game.w + gap + ours.w, game.h.max(ours.h));
    let mut px = vec![255u8; (w * h * 4) as usize];
    for (img, x0) in [(game, 0), (ours, game.w + gap)] {
        for y in 0..img.h {
            let at = ((y * w + x0) * 4) as usize;
            px[at..at + (img.w * 4) as usize].copy_from_slice(&img.px[(y * img.w * 4) as usize..((y + 1) * img.w * 4) as usize]);
        }
    }
    // A thin frame around each masked box of the game picture.
    for y in 0..game.h {
        for x in 0..game.w {
            let m = |x: u32, y: u32| mask[(y * game.w + x) as usize];
            if m(x, y) && (x == 0 || y == 0 || x + 1 == game.w || y + 1 == game.h || !m(x - 1, y) || !m(x + 1, y) || !m(x, y - 1) || !m(x, y + 1)) {
                let at = ((y * w + x) * 4) as usize;
                px[at..at + 3].copy_from_slice(&[255, 0, 255]);
            }
        }
    }
    crate::shot::write_png(out, w, h, &px)
}

fn score_json(id: &str, cam: &Camera, s: &Score) -> Value {
    let r1 = |v: f64| (v * 10.0).round() / 10.0;
    json!({
        "id": id,
        "camera": { "at": cam.position, "yaw": r1(cam.yaw), "pitch": r1(cam.pitch), "fov": cam.fov_y },
        "de": r1(s.de),
        "bad_area_pct": r1(s.bad_area),
        "regions": s.regions.iter().map(|(n, de, dl, k)| (n.clone(), json!({ "de": r1(*de), "dl": r1(*dl), "boxes": k }))).collect::<serde_json::Map<_, _>>(),
        "dl": r1(s.dl), "da": r1(s.da), "db": r1(s.db),
        "stops": (s.stops * 100.0).round() / 100.0,
        "edge_missing_pct": r1(s.edge_missing),
        "edge_extra_pct": r1(s.edge_extra),
        "shift_px": [s.shift.0, s.shift.1],
        "cells_with_most_unmatched_game_edges": s.cells.iter().map(|(x, y, pct, n)| json!({ "x": x, "y": y, "unmatched_pct": r1(*pct), "edge_cells": n })).collect::<Vec<_>>(),
    })
}

/// `ots parity --cab DIR --out OUT`: scores the cab pairs. Stock's seat view is `OUT/<id>.also1.game.png`, ours
/// `DIR/<id>.png` (`ots play --stand POSE --cam seat --preview-truck --still DIR --still-name ID`). The game's HUD
/// stands in the right of the still (x 0.62 to 1.0, y 0.1 to 0.65) and is left out of both sides; nothing else is masked.
fn cab_pairs(args: &mut Vec<String>, dir: &Path) -> Result<()> {
    let out = PathBuf::from(take(args, "--out").context("--out DIR (holds the <id>.also1.game.png stills)")?);
    let mut rows: Vec<(String, Score)> = Vec::new();
    let mut ids: Vec<String> = std::fs::read_dir(&out)?.filter_map(|e| e.ok()).filter_map(|e| e.file_name().to_str()?.strip_suffix(".also1.game.png").map(str::to_string)).collect();
    ids.sort();
    for id in ids {
        let ours = dir.join(format!("{id}.png"));
        if !ours.is_file() {
            continue;
        }
        let (game, o) = (read(&out.join(format!("{id}.also1.game.png")))?, read(&ours)?);
        let mask = mask_of(game.w, game.h, &[[0.62, 0.1, 1.0, 0.65]]);
        let s = score(&game, &o, &mask, &[])?;
        side(&game, &o, &mask, &out.join(format!("{id}.cab.side.png")))?;
        println!("{id}	de {:.1}	dL {:+.1}	db {:+.1}	stops {:+.2}	edges missing {:.0}%	extra {:.0}%	shift {},{}", s.de, s.dl, s.db, s.stops, s.edge_missing, s.edge_extra, s.shift.0, s.shift.1);
        rows.push((id, s));
    }
    ensure!(!rows.is_empty(), "no pairs: want {}/<id>.png next to {}/<id>.also1.game.png", dir.display(), out.display());
    let n = rows.len() as f64;
    println!("mean of {}	de {:.1}	edges missing {:.0}%	extra {:.0}%", rows.len(), rows.iter().map(|r| r.1.de).sum::<f64>() / n, rows.iter().map(|r| r.1.edge_missing).sum::<f64>() / n, rows.iter().map(|r| r.1.edge_extra).sum::<f64>() / n);
    Ok(())
}

/// `--camera-delta slice-cameras.json --out DIR [--only ID,ID]`: our default chase camera against the game's own, for
/// every `<id>.game.json` in DIR. Prints metres and degrees apart.
fn camera_delta(cams: &str, args: &mut Vec<String>) -> Result<()> {
    let cams: Value = serde_json::from_str(&std::fs::read_to_string(cams).with_context(|| cams.to_string())?)?;
    let dir = PathBuf::from(take(args, "--out").context("--out DIR with the <id>.game.json files")?);
    let only: Option<Vec<String>> = take(args, "--only").map(|s| s.split(',').map(str::to_string).collect());
    for e in std::fs::read_dir(&dir)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".game.json") else { continue };
        if only.as_ref().is_some_and(|o| !o.iter().any(|x| x == id)) {
            continue;
        }
        let Ok(game) = camera_exact(&cams, id, "cam2") else { continue };
        let pose: Value = serde_json::from_str(&std::fs::read_to_string(e.path())?)?;
        let ours = camera(&Value::Null, &Value::Null, &pose)?;
        let d: Vec<f64> = (0..3).map(|i| ours.position[i] - game.position[i]).collect();
        println!("{id}: position off {:.3} m (x {:+.3} y {:+.3} z {:+.3}), yaw {:+.3} deg, pitch {:+.3} deg, fov {:+.4}", d.iter().map(|v| v * v).sum::<f64>().sqrt(), d[0], d[1], d[2], (ours.yaw - game.yaw + 540.0).rem_euclid(360.0) - 180.0, ours.pitch - game.pitch, ours.fov_y - game.fov_y);
    }
    Ok(())
}

pub fn parity(c: &Common, mut args: Vec<String>) -> Result<()> {
    if let Some(dir) = take(&mut args, "--cab") {
        return cab_pairs(&mut args, Path::new(&dir));
    }
    if let Some(file) = take(&mut args, "--camera-delta") {
        return camera_delta(&file, &mut args);
    }
    let spots_path = take(&mut args, "--spots").unwrap_or_else(|| "bench/parity-spots.json".into());
    let out = PathBuf::from(take(&mut args, "--out").context("--out DIR (outside the repository: it holds game pictures)")?);
    let flag = |args: &mut Vec<String>, name: &str| args.iter().position(|a| a == name).map(|i| args.remove(i)).is_some();
    let score_only = flag(&mut args, "--score-only");
    let ours_only = flag(&mut args, "--ours-only") || score_only;
    let rain = take(&mut args, "--weather").as_deref() == Some("rain");
    let want_ids = flag(&mut args, "--ids");
    let cams: Option<Value> = take(&mut args, "--cameras").map(|p| -> Result<Value> { Ok(serde_json::from_str(&std::fs::read_to_string(&p).with_context(|| p.clone())?)?) }).transpose()?;
    let no_truck = flag(&mut args, "--no-truck");
    let only: Option<Vec<String>> = take(&mut args, "--only").map(|s| s.split(',').map(str::to_string).collect());
    let sky_all: Option<usize> = take(&mut args, "--sky").map(|s| s.parse().with_context(|| format!("--sky {s}: want a sky entry number"))).transpose()?;
    let hours = take(&mut args, "--time").map(|s| wts_render::daylight::Clock::parse(&s).with_context(|| format!("--time {s}: want HH:MM"))).transpose()?;
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&spots_path).with_context(|| spots_path.clone())?).with_context(|| spots_path.clone())?;
    if let Some(only) = &only {
        ensure!(!only.is_empty(), "--only needs at least one spot id");
        for id in only {
            ensure!(file["spots"].as_array().is_some_and(|spots| spots.iter().any(|spot| spot["id"].as_str() == Some(id))), "unknown spot id in --only: {id}");
        }
    }
    let size = file["size"].as_str().unwrap_or("1920x1080").to_string();
    let (w, h) = size.split_once('x').context("size WxH")?;
    let (w, h): (u32, u32) = (w.parse()?, h.parse()?);
    std::fs::create_dir_all(&out)?;

    if !ours_only {
        let exe = std::env::current_exe()?.with_file_name(if cfg!(windows) { "wts-baseline.exe" } else { "wts-baseline" });
        ensure!(exe.is_file(), "{} is not built (cargo build --release -p wts-baseline)", exe.display());
        let mut cmd = Command::new(&exe);
        cmd.args(["shots", "--spots", &spots_path, "--size", &size]).arg("--out").arg(&out);
        for name in ["--runner", "--repo", "--mod", "--run-dir"] {
            cmd.args([name, &take(&mut args, name).with_context(|| format!("{name} (or --ours-only)"))?]);
        }
        for (name, key) in [("--time", "time"), ("--weather", "weather")] {
            if let Some(v) = file[key].as_str() {
                cmd.args([name, v]);
            }
        }
        if let Some(o) = &only {
            cmd.args(["--only", &o.join(",")]);
        }
        if let Some(q) = take(&mut args, "--queue") {
            cmd.args(["--queue", &q]);
        }
        // More stock pictures of each spot from other cameras (`<id>.also<N>.game.png`), for
        // pairs made by hand: ours has no truck in these stills (`ots play --stand --cam seat` does).
        while let Some(a) = take(&mut args, "--also") {
            cmd.args(["--also", &a]);
        }
        let status = cmd.status().with_context(|| exe.display().to_string())?;
        if !status.success() {
            eprintln!("wts-baseline shots: {status}; scoring the spots that have a picture");
        }
    }
    let ids_doc = take(&mut args, "--ids-doc");
    ensure!(args.is_empty(), "unknown arguments {args:?}");

    // The sky entry per spot: the spot's own `"sky"`, else `--sky`, else the file's `"sky"`, else the
    // climate's clear pick. Pin the stock side to the same index (`g_set_weather 0 i`, `g_set_skybox N`).
    let sky_of = |spot: &Value| spot["sky"].as_u64().map(|n| n as usize).or(sky_all).or(file["sky"].as_u64().map(|n| n as usize));
    let world = if score_only { None } else { Some(World::open(c)?) };
    let file_mask = boxes(&file["mask"])?;
    let mut rows: Vec<(String, String, Option<Score>)> = Vec::new();
    for spot in file["spots"].as_array().context("spots")? {
        let id = spot["id"].as_str().context("spot id")?.to_string();
        if only.as_ref().is_some_and(|o| !o.contains(&id)) {
            continue;
        }
        let kind = spot["kind"].as_str().unwrap_or("").to_string();
        let path = |ext: &str| out.join(format!("{id}.{ext}"));
        let one = || -> Result<Score> {
            let mut id_pic = None;
            let pose: Value = serde_json::from_str(&std::fs::read_to_string(path("game.json")).with_context(|| format!("{} (run without --ours-only first)", path("game.json").display()))?)?;
            let cam = match &cams {
                Some(cams) => camera_exact(cams, &id, "cam2")?,
                None => camera(&file, spot, &pose)?,
            };
            if let Some(world) = &world {
                let t = Instant::now();
                let (rgba, ids) = render(c, world, &cam, w, h, spot["radius"].as_f64().or(file["radius"].as_f64()).unwrap_or(1500.0), hours, rain, want_ids, sky_of(spot), truck_pose(&pose, no_truck), truck_pose(&pose, false).map(|t| t.0))?;
                id_pic = ids;
                crate::shot::write_png(&path("ours.png"), w, h, &rgba)?;
                eprintln!("{id}: rendered in {:.1} s", t.elapsed().as_secs_f64());
            }
            let (game, ours) = (read(&path("game.png"))?, read(&path("ours.png"))?);
            let mut m = file_mask.clone();
            m.extend(boxes(&spot["mask"])?);
            let mask = mask_of(game.w, game.h, &m);
            let regions: Vec<(String, Vec<Box4>)> = REGIONS.iter().map(|r| Ok((r.to_string(), boxes(&spot["regions"][r])?))).collect::<Result<_>>()?;
            let s = score(&game, &ours, &mask, &regions)?;
            side(&game, &ours, &mask, &path("side.png"))?;
            if let (Some(ids), Some(world)) = (&id_pic, &world) {
                crate::parity_ids::attribute(&id, &game, &ours, &mask, ids, &world.vfs, &out)?;
            }
            std::fs::write(path("score.json"), serde_json::to_string_pretty(&score_json(&id, &cam, &s))?)?;
            Ok(s)
        };
        match one() {
            Ok(s) => rows.push((id, kind, Some(s))),
            Err(e) => {
                eprintln!("{id}: {e:#}");
                rows.push((id, kind, None));
            }
        }
    }

    let mut md = String::from("| Spot | Kind | dE all | sky | road | terrain | vegetation | buildings | dL | da | db | stops | edges missing % | edges extra % | shift px |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
    let mut tsv = String::from("id\tkind\tde\tsky\troad\tterrain\tvegetation\tbuildings\tdl\tda\tdb\tstops\tedge_missing\tedge_extra\tshift_x\tshift_y\n");
    for (id, kind, s) in &rows {
        let Some(s) = s else {
            md += &format!("| `{id}` | {kind} | no picture |\n");
            continue;
        };
        let reg: Vec<String> = REGIONS.iter().map(|r| s.regions.iter().find(|x| x.0 == *r).map_or("-".into(), |x| format!("{:.1}", x.1))).collect();
        md += &format!("| `{id}` | {kind} | {:.1} | {} | {:+.1} | {:+.1} | {:+.1} | {:+.2} | {:.0} | {:.0} | {},{} |\n", s.de, reg.join(" | "), s.dl, s.da, s.db, s.stops, s.edge_missing, s.edge_extra, s.shift.0, s.shift.1);
        tsv += &format!("{id}\t{kind}\t{:.1}\t{}\t{:.1}\t{:.1}\t{:.1}\t{:.2}\t{:.1}\t{:.1}\t{}\t{}\n", s.de, reg.join("\t"), s.dl, s.da, s.db, s.stops, s.edge_missing, s.edge_extra, s.shift.0, s.shift.1);
    }
    let have: Vec<&Score> = rows.iter().filter_map(|r| r.2.as_ref()).collect();
    if !have.is_empty() {
        let n = have.len() as f64;
        let avg = |f: &dyn Fn(&Score) -> f64| have.iter().map(|s| f(s)).sum::<f64>() / n;
        let reg: Vec<String> = REGIONS
            .iter()
            .map(|r| {
                let v: Vec<f64> = have.iter().filter_map(|s| s.regions.iter().find(|x| x.0 == *r).map(|x| x.1)).collect();
                if v.is_empty() { "-".into() } else { format!("{:.1}", v.iter().sum::<f64>() / v.len() as f64) }
            })
            .collect();
        md += &format!("| **mean of {}** | | {:.1} | {} | {:+.1} | {:+.1} | {:+.1} | {:+.2} | {:.0} | {:.0} | |\n", have.len(), avg(&|s| s.de), reg.join(" | "), avg(&|s| s.dl), avg(&|s| s.da), avg(&|s| s.db), avg(&|s| s.stops), avg(&|s| s.edge_missing), avg(&|s| s.edge_extra));
    }
    if only.is_none() {
        std::fs::write(out.join("scores.md"), &md)?;
        std::fs::write(out.join("scores.tsv"), &tsv)?;
    }
    print!("{md}");
    if want_ids {
        let doc = ids_doc.unwrap_or_else(|| "docs/parity-attribution.md".into());
        crate::parity_ids::write_doc(Path::new(&doc), &out)?;
    }
    if rows.iter().any(|r| r.2.is_none()) {
        bail!("some spots have no score");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: u32, h: u32, c: [u8; 3]) -> Rgba {
        Rgba { w, h, px: (0..w * h).flat_map(|_| [c[0], c[1], c[2], 255]).collect() }
    }

    fn square(img: &mut Rgba, x0: u32, y0: u32, n: u32, c: [u8; 3]) {
        for y in y0..y0 + n {
            for x in x0..x0 + n {
                let i = ((y * img.w + x) * 4) as usize;
                img.px[i..i + 3].copy_from_slice(&c);
            }
        }
    }

    #[test]
    fn same_picture_scores_zero() {
        let mut a = flat(320, 240, [90, 120, 60]);
        square(&mut a, 100, 80, 60, [230, 230, 230]);
        let s = score(&a, &a, &vec![false; 320 * 240], &[("road".into(), vec![[0.0, 0.5, 1.0, 1.0]])]).unwrap();
        assert!(s.de < 1e-9 && s.edge_missing < 1e-9 && s.edge_extra < 1e-9 && s.shift == (0, 0));
        assert!(s.regions[0].1 < 1e-9);
    }

    #[test]
    fn a_slid_object_is_found_by_the_shift_and_a_missing_one_by_the_edges() {
        let mut game = flat(320, 240, [90, 120, 60]);
        square(&mut game, 100, 80, 60, [230, 230, 230]);
        let mut slid = flat(320, 240, [90, 120, 60]);
        square(&mut slid, 116, 72, 60, [230, 230, 230]);
        let s = score(&game, &slid, &vec![false; 320 * 240], &[]).unwrap();
        assert_eq!(s.shift, (-16, 8));
        assert!(s.edge_missing < 1.0);
        let empty = flat(320, 240, [90, 120, 60]);
        let s = score(&game, &empty, &vec![false; 320 * 240], &[]).unwrap();
        assert!(s.edge_missing > 99.0);
    }

    #[test]
    fn brighter_ours_has_positive_dl_and_stops_and_masked_pixels_do_not_count() {
        let game = flat(64, 64, [100, 100, 100]);
        let mut ours = flat(64, 64, [140, 140, 140]);
        let s = score(&game, &ours, &vec![false; 64 * 64], &[]).unwrap();
        assert!(s.dl > 5.0 && s.stops > 0.3 && s.da.abs() < 0.5);
        ours = flat(64, 64, [100, 100, 100]);
        square(&mut ours, 0, 0, 32, [255, 0, 0]);
        let mask = mask_of(64, 64, &[[0.0, 0.0, 0.5, 0.5]]);
        let s = score(&game, &ours, &mask, &[]).unwrap();
        assert!(s.de < 1e-9);
    }
}
