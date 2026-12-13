//! `ots`: the Open Truck Sim binary.
//!
//! ```text
//! ots probe cities                 every City item of the map, with its position
//! ots probe near X Z R             items, prefabs and their node ground within R metres
//! ots probe cover X Z              roads, terrain, patches and prefab nodes whose ground should reach a point
//! ots probe ppd PATH|TOKEN         a prefab descriptor's ground outlines and semaphores
//! ots probe ls DIR | cat PATH      the game's virtual file system
//! ots probe model PATH.pmd        parts, variants, looks, materials and locators of one model
//! ots probe extract PATH OUT       copy one game file out (for local test homes only)
//! ots build X Z R                  load and build the world around a spot, print stats
//! ots shot --at x,y,z --look yaw,pitch [--size WxH] [--fov deg] [--radius m] [--out png]
//! ots bench [shot opts] [--frames N]
//! ots compare GAME.png OURS.png OUT.png   side by side, game left
//! ots diff A.png B.png [OUT.png [x,y,w,h]]   pixel differences of two same-sized pictures
//! ots diff3 A.png B.png CONTROL.png [T]   A-B differences that a control (A again, camera nudged) does not explain
//! ots fly [--route FILE] [--speed X] [--view 0..4] [--log FILE] [--shots DIR] [--bus]
//!                                  fly a bench route with streaming, write the frame log (see fly.rs)
//! ots parity --ids ...                       also rank the meshes behind the worst-differing tiles (see parity_ids.rs)
//! ots pick --out DIR --id SPOT --px X,Y   what is drawn at a pixel of a parity picture (see pick.rs)
//! ots play [--spot barstow] [--script]   the streamed world in a window with a truck to drive (ots play --help)
//! ots telemetry [fly opts]                dev-only Rerun view of a scripted fly run (feature `telemetry`)
//! ots census [--game ats|ets2] [--radius M] [--top N] [--csv PATH]   CPU-only count of triangles, instances and textures around every city and over the map (docs/census.md)
//! ots jobs --city NAME [--seed S] [--spots]   the cargo offers of a city as text (docs/jobs.md); take one with ots play --job N
//! ots econ SAVE/game.sii [--city CITY]   bank, XP, skills and our pay for the current job and every job-market offer of a stock save (lane B1)
//!
//! common: --game DIR (default: env WTS_GAME, else the Steam ATS folder)
//!         --cache DIR (default: cache)  --map NAME (default: usa)  --jobs N
//! ```
//! Yaw 0 looks north (-Z), 90 east (+X). Pitch is degrees down.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use wts_cook::Cache;
use wts_formats::defs::WorldDefs;
use wts_formats::map::ItemData;
use wts_formats::map::kdop::node_position;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_world::map::{self, MapIndex};
use wts_world::{Area, SECTOR_SIZE, Scene};

mod career_saves;
mod census;
mod load_bench;
mod city_names;
mod econ; // lane B1: ots econ SAVE
mod mods_cmd;
mod effect_cov;
mod effect_flags;
mod compare;
mod brakes;
mod weather_feed; // road wetness and air temperature to the truck (weather_feed.rs)
mod cam_look_hook; // --cam-physics: driver-body head movement of the cab view (cameras-complete IC-P1)
mod cam_hook; // horizon lock in the cab view, look presets, auto-center
mod toll_hook; // --toll-gate: toll gate activation and payment (wts-rules tollgate, tolls)
mod hud_toll; // toll HUD message text (tolls-enforcement-complete T5)
mod cam_look; // pure camera rules from cameras-complete (look clamp, range blend, auto-center, horizon lock), wired by cam_hook.rs and cam_look_hook.rs where settled
mod cameras;
mod cab_start; // start camera slot rules (cameras-complete section 1)
mod controls;
mod assists;
mod cruise;
mod sound_extra;
mod items_hook; // live callers of the world-items rules (V2 range; C7 and C1/T14 pinned by tests)
mod lamp_hook; // brake and reverse lamp inputs (lamp-wiring 3)
mod service_repair; // truck repair at a service point (damage-complete DC-10, DC-11)
mod damage_hook; // collision damage on the live truck (damage-complete DC-01, DC-03)
mod truck_lights;
mod lamp_wiring; // specs/lamp-wiring.md settled rules
mod cloud_hook;
mod climate_place;
mod daynight;
mod meter_hook; // G12 metering c per frame
mod diag; // session log and panic report (docs/diagnostics.md)
mod fly;
mod gfx_rules; // specs/graphics-effects.md CPU rules
mod gputimes;
mod hud;
mod profile_truck; // first job truck from the profile brand (economy-complete B08)
mod career_hook; // new career after the first delivery: results, Company Branding, garage intro
mod first_gate;
mod jobs_popup;
mod first_hints;
// run by first_hints.rs (the card driver)
mod tutorial_hints;
mod intro_hook;
mod hud_mirror; // the stock HUD mirror (row 13)
mod hud_notice; // the stock notice cards (rows 14, 15)
mod hud_stock; // stock driving-HUD rules (specs/hud-driving.md)
#[allow(dead_code)] // pure rules pinned by the oracle tables; hooks follow
mod hud_format; // oracle-checked HUD text rules (specs/hud-complete.md, oracle tables)
mod drive_port; // OTS_DRIVE_PORT: a check drives from outside, closed loop
mod flares;
mod beams; // head-light beam records (render-frame.md RA5)
mod ai_beams; // AI traffic head-light beams (render-frame.md RA5-AI)
mod maplights;
mod parity;
mod perf_guard;
#[cfg(all(test, not(any(feature = "alloc-guard", feature = "dhat-heap", feature = "mem-sites"))))]
mod alloc_free_tests; // per-frame functions under a counting allocator
mod tex_reload;
#[cfg(feature = "mem-sites")]
mod mem_sites;
mod reflection;
mod parity_ids;
mod pick;
mod save;
mod save_quick;
mod shot;
mod sign_route;
mod cost_hook;
mod spikes;
#[cfg(feature = "telemetry")]
mod telemetry;
mod ui;
mod pure_mode; // -pure: no mods (specs/mod-loading.md 2.5)
mod logo;
mod weather;
mod cab_toys; // cab toys (specs/cab-toys.md), gated by g_toy_physics
mod worldmap;
mod beacon_rules; // beacons (specs/beacons.md), not wired in
mod wheel_particle_rules; // tire smoke and spray (specs/wheel-particles.md), not wired in

const DEFAULT_GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

#[cfg(all(feature = "alloc-guard", feature = "dhat-heap"))]
compile_error!("alloc-guard and dhat-heap each install a global allocator; build one at a time");
#[cfg(feature = "alloc-guard")]
#[global_allocator]
static ALLOCATOR: perf_guard::Allocator = perf_guard::Allocator;
#[cfg(feature = "dhat-heap")]
#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;
#[cfg(all(feature = "mem-sites", any(feature = "alloc-guard", feature = "dhat-heap")))]
compile_error!("mem-sites installs its own global allocator; build it alone");
#[cfg(feature = "mem-sites")]
#[global_allocator]
static ALLOCATOR: mem_sites::Allocator = mem_sites::Allocator;

pub struct Common {
    pub game: PathBuf,
    pub cache: PathBuf,
    pub map: String,
    pub jobs: usize,
}

/// The drive after the menu runs in a new process: winit makes one event loop per process, and the menu has
/// used it.
fn start_drive(c: &Common, rest: Vec<String>) -> anyhow::Result<()> {
    let status = std::process::Command::new(std::env::current_exe()?).arg("play").arg("--game").arg(&c.game).args(["--map", &c.map]).arg("--cache").arg(&c.cache).args(rest).status()?;
    anyhow::ensure!(status.success(), "the drive ended with {status}");
    Ok(())
}

/// Takes `--name value` out of `args`.
pub fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    if i + 1 >= args.len() {
        return None;
    }
    let v = args.remove(i + 1);
    args.remove(i);
    Some(v)
}

pub fn floats(text: &str, n: usize, what: &str) -> Result<Vec<f64>> {
    let v: Vec<f64> = text.split(',').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>().with_context(|| format!("{what}: {text}"))?;
    if v.len() != n {
        bail!("{what} wants {n} comma-separated numbers, got {text}");
    }
    Ok(v)
}

impl Common {
    fn parse(args: &mut Vec<String>) -> Self {
        if let Some(m) = take(args, "--map-mod") {
            unsafe { std::env::set_var("OTS_MOD", m) }; // before any thread starts; a loose mod folder in front of the archives (docs/testmap.md)
        }
        let game = take(args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| DEFAULT_GAME.into());
        let map = take(args, "--map").unwrap_or_else(|| "usa".into());
        if std::env::var_os("OTS_MOD").is_some() {
            unsafe { std::env::set_var("OTS_MAP", &map) }; // the lane graph is built from the mod's map
        }
        Common {
            game: game.into(),
            cache: take(args, "--cache").unwrap_or_else(|| "cache".into()).into(),
            map,
            jobs: take(args, "--workers").or_else(|| take(args, "--jobs")).and_then(|j| j.parse().ok()).unwrap_or(0), // job workers; 0 = one per logical core minus one (docs/threads.md, scaling curve)
        }
    }
}

/// Everything loaded once per run.
pub struct World {
    pub vfs: Vfs,
    pub jobs: Jobs,
    pub cache: Cache,
    pub defs: WorldDefs,
    pub index: MapIndex,
}

impl World {
    pub fn open(c: &Common) -> Result<Self> {
        wts_trace::zone!("world open");
        let vfs = Vfs::open(&c.game).with_context(|| c.game.display().to_string())?;
        let jobs = Jobs::new(c.jobs);
        let cache = Cache::new(&c.cache)?;
        let defs = WorldDefs::load(&vfs);
        let index = MapIndex::open(&vfs, &c.map);
        if index.sectors.is_empty() {
            bail!("map {} has no sectors", c.map);
        }
        Ok(World { vfs, jobs, cache, defs, index })
    }

    /// Loads the sectors around `area` (plus one sector of margin for items
    /// whose nodes sit across a border) and builds the scene.
    pub fn scene(&self, map: &str, area: Area) -> Result<(Scene, map::Loaded)> {
        let m = area.radius + 200.0;
        let (x, z) = (area.center[0], area.center[2]);
        let sectors = self.index.sectors_in([x - m, z - m, x + m, z + m]);
        let loaded = map::load(&self.vfs, &self.jobs, map, &sectors)?;
        let scene = wts_world::build(&self.vfs, &self.jobs, &self.cache, &self.defs, &loaded, area);
        Ok((scene, loaded))
    }
}

fn probe(c: &Common, mut args: Vec<String>) -> Result<()> {
    let what = if args.is_empty() { String::new() } else { args.remove(0) };
    match what.as_str() {
        "ls" => {
            let vfs = Vfs::open(&c.game)?;
            let (files, dirs) = vfs.list(args.first().map_or("", String::as_str));
            for d in dirs {
                println!("{d}/");
            }
            for f in files {
                println!("{f}");
            }
        }
        "cube" => {
            // A packed cube texture: size, format and the mean linear colour of each face's top and bottom half.
            let vfs = Vfs::open(&c.game)?;
            let t = vfs.cube(args.first().context("cube PATH.tobj")?)?;
            println!("{}x{} {:?} srgb {} mips {}", t.size, t.size, t.format, t.srgb, t.faces[0].len());
            for (f, mips) in t.faces.iter().enumerate() {
                let n = t.size as usize;
                let mut out = vec![0u8; n * n * 4];
                for (i, b) in mips[0].chunks(8).enumerate() {
                    let (bx, by) = (i % (n / 4), i / (n / 4));
                    let mut blk = [0u8; 64];
                    bcdec_rs::bc1(b, &mut blk, 16);
                    for y in 0..4 {
                        out[((by * 4 + y) * n + bx * 4) * 4..][..16].copy_from_slice(&blk[y * 16..y * 16 + 16]);
                    }
                }
                let lin = |v: u8| if t.srgb { (f32::from(v) / 255.0).powf(2.2) } else { f32::from(v) / 255.0 };
                let mean = |rows: std::ops::Range<usize>| {
                    let mut s = [0.0f32; 3];
                    for y in rows.clone() {
                        for x in 0..n {
                            for k in 0..3 {
                                s[k] += lin(out[(y * n + x) * 4 + k]);
                            }
                        }
                    }
                    let c = (rows.len() * n) as f32;
                    s.map(|v| (v / c * 1000.0).round() / 1000.0)
                };
                println!("face {f}: top {:?} bottom {:?}", mean(0..n / 2), mean(n / 2..n));
            }
        }
        "cat" => {
            let vfs = Vfs::open(&c.game)?;
            let b = vfs.read(args.first().context("cat PATH")?)?;
            println!("{}", String::from_utf8_lossy(&b));
        }
        "model" => {
            // Parts, variants, looks, materials and locators of one model.
            let vfs = Vfs::open(&c.game)?;
            let pmd = args.first().context("model PATH.pmd")?.trim_start_matches('/');
            let m = wts_formats::model::Model::load(&vfs, pmd)?;
            let names = |v: &[u64]| v.iter().map(|t| wts_formats::token_text(*t)).collect::<Vec<_>>().join(" ");
            println!("{pmd}: box {:?} .. {:?}, {} pieces, {} triangles", m.min, m.max, m.pieces.len(), m.pieces.iter().map(|p| p.indices.len() / 3).sum::<usize>());
            println!("parts: {}", names(&m.part_names));
            println!("variants: {}", names(&m.desc.variants));
            println!("looks: {}", names(&m.desc.looks));
            // Where each piece lies: a model whose parts follow one another along Z is laid part by part.
            for p in &m.pieces {
                let (lo, hi) = p.positions.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), v| (std::array::from_fn(|k| lo[k].min(v[k])), std::array::from_fn(|k| hi[k].max(v[k]))));
                println!("  piece of part {}: material {}, {} triangles, box {lo:.2?} .. {hi:.2?}", wts_formats::token_text(m.part_names[p.part]), p.material, p.indices.len() / 3);
                if !p.colors.is_empty() {
                    let (lo, hi) = p.colors.iter().fold(([255u8; 4], [0u8; 4]), |(lo, hi), c| (std::array::from_fn(|k| lo[k].min(c[k])), std::array::from_fn(|k| hi[k].max(c[k]))));
                    println!("    vertex colour rgba min {lo:?} max {hi:?}");
                }
            }
            if std::env::var_os("WTS_PROBE_VERTS").is_some() {
                for p in m.pieces.iter().filter(|p| p.positions.len() <= 64) {
                    for i in 0..p.positions.len() {
                        println!("  v{i} pos {:?} nrm {:?} uv {:?} uv1 {:?} uv2 {:?} col {:?}", p.positions[i], p.normals.get(i), p.uvs.get(i), p.uv1.get(i), p.uv2.get(i), p.colors.get(i));
                    }
                    println!("  idx {:?}", p.indices);
                }
            }
            for (v, row) in m.desc.visible.iter().enumerate() {
                println!("  variant {} shows: {}", wts_formats::token_text(m.desc.variants[v]), row.iter().map(|b| if *b { '1' } else { '0' }).collect::<String>());
            }
            // The materials of one look (second argument; the first look without it), as the renderer reads them.
            let look = args.get(1).map_or(0, |l| m.look_index(wts_formats::token(l)));
            for (index, mat) in m.desc.materials.get(look).into_iter().flatten().enumerate() {
                // Mean vertex colour of the pieces that use it (128 is neutral in the game's files).
                let (mut sum, mut n) = ([0u64; 4], 0u64);
                for c in m.pieces.iter().filter(|p| p.material == index).flat_map(|p| &p.colors) {
                    (0..4).for_each(|k| sum[k] += c[k] as u64);
                    n += 1;
                }
                let mean = sum.map(|s| s.checked_div(n).unwrap_or(0));
                // UV sets of the pieces with this material: the mask and the span of each set.
                for p in m.pieces.iter().filter(|p| p.material == index) {
                    let span = |v: &[[f32; 2]]| v.iter().fold([f32::MAX, f32::MIN, f32::MAX, f32::MIN], |a, u| [a[0].min(u[0]), a[1].max(u[0]), a[2].min(u[1]), a[3].max(u[1])]);
                    println!("  uv mask {:#x}; uv0 {:.2?} uv1 {:.2?} ({}) uv2 {:.2?} ({}); red {:?}", p.uv_mask, span(&p.uvs), span(&p.uv1), p.uv1.len(), span(&p.uv2), p.uv2.len(), p.colors.iter().fold([255u8, 0], |a, c| [a[0].min(c[0]), a[1].max(c[0])]));
                }
                print!("  vertex colour mean {mean:?} of {n};");
                let path = wts_cook::blob::resolve_material(&format!("/{pmd}"), mat);
                match wts_formats::material::Material::load(&vfs, &path) {
                    Ok(x) => println!("  material {path}: {} diffuse {:?} class {:?} base {}", x.effect, x.diffuse(), x.class(), x.base_texture().unwrap_or("-")),
                    Err(e) => println!("  material {path}: {e:#}"),
                }
            }
            for l in wts_formats::locator::load(&vfs, pmd)? {
                println!("  locator {:<14} part {:<12} at {:8.3} {:8.3} {:8.3}  rot {:6.3} {:6.3} {:6.3} {:6.3}  scale {:.2}", l.name, m.part_names.get(l.part).map(|t| wts_formats::token_text(*t)).unwrap_or_default(), l.position[0], l.position[1], l.position[2], l.rotation[0], l.rotation[1], l.rotation[2], l.rotation[3], l.scale);
            }
            if let Ok(names) = vfs.read(&format!("{}.pmg", pmd.trim_start_matches('/').trim_end_matches(".pmd"))).and_then(|b| wts_formats::locator::hookups(&b)) {
                names.iter().enumerate().filter_map(|(i, n)| n.as_ref().map(|n| (i, n))).for_each(|(i, n)| println!("  hookup of locator {i}: {n}"));
            }
        }
        "cab" => fly::play::cab_anim::probe(&Vfs::open(&c.game)?, &args)?,
        "tex" => {
            // A game texture's top level (long side at most 1024) written as a DDS with a DX10
            // header, to a local test folder (never into the repo), so a viewer can show it.
            use wts_formats::texture::Format as F;
            let (Some(src), Some(dst)) = (args.first(), args.get(1)) else { bail!("tex PATH.tobj OUT.dds") };
            let t = Vfs::open(&c.game)?.texture(src, 1024)?;
            let (dxgi, block) = match (t.format, t.srgb) {
                (F::Bc1, s) => (71 + u32::from(s), true),
                (F::Bc2, s) => (74 + u32::from(s), true),
                (F::Bc3, s) => (77 + u32::from(s), true),
                (F::Bc4, _) => (80, true),
                (F::Bc5, _) => (83, true),
                (F::Bc7, s) => (98 + u32::from(s), true),
                (F::Rgba8 | F::Rg16, s) => (28 + u32::from(s), false),
                (F::Bgra8, s) => (87 + 4 * u32::from(s), false),
                (F::Rgb9e5, _) => (67, false),
            };
            let top = t.mips.first().context("no levels")?;
            let mut h = [0u32; 31];
            (h[0], h[1], h[2], h[3], h[6]) = (124, 0x1007 | if block { 0x80000 } else { 0x8 }, t.height, t.width, 1);
            h[4] = if block { top.len() as u32 } else { t.width * 4 };
            (h[18], h[19], h[20], h[26]) = (32, 4, u32::from_le_bytes(*b"DX10"), 0x1000);
            let mut out = b"DDS ".to_vec();
            h.iter().chain(&[dxgi, 3, 0, 1, 0]).for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
            out.extend_from_slice(top);
            std::fs::write(dst, &out)?;
            println!("{src}: {}x{} {:?} srgb {} repeat {:?}, {} levels, to {dst}", t.width, t.height, t.format, t.srgb, t.repeat, t.mips.len());
        }
        "extract" => {
            // A game file copied out to a local test folder (never into the repo).
            let (Some(src), Some(dst)) = (args.first(), args.get(1)) else { bail!("extract PATH OUT") };
            let vfs = Vfs::open(&c.game)?;
            let b = vfs.read(src)?;
            if let Some(dir) = std::path::Path::new(dst).parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(dst, &b)?;
            println!("{src}: {} bytes to {dst}", b.len());
        }
        "cities" => {
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
            for s in &index.sectors {
                (x0, z0, x1, z1) = (x0.min(s.x), z0.min(s.z), x1.max(s.x), z1.max(s.z));
            }
            println!("{} sectors, x {x0}..{x1}, z {z0}..{z1}", index.sectors.len());
            let t = Instant::now();
            let all: Vec<&map::SectorName> = index.sectors.iter().collect();
            let loaded = map::load(&vfs, &jobs, &c.map, &all)?;
            println!("loaded {} items, {} nodes in {:.1} s", loaded.items.len(), loaded.nodes.len(), t.elapsed().as_secs_f64());
            // Check the sector size: every node should sit in or near its sector.
            let mut cities = Vec::new();
            for item in &loaded.items {
                if let ItemData::City(city) = &item.data
                    && let Some(n) = loaded.node(city.node_uid)
                {
                    let p = node_position(n);
                    cities.push((city.city.to_string(), p, city.width, city.height));
                }
            }
            cities.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, p, w, h) in cities {
                println!("{name:14} {:10.1} {:7.1} {:10.1}  {w:.0}x{h:.0}  sector {},{}", p[0], p[1], p[2], (p[0] / SECTOR_SIZE).floor(), (p[2] / SECTOR_SIZE).floor());
            }
        }
        "route-signs" => sign_route::probe(c, &args)?,
        "signs" => {
            // Every Sign item within R of X Z: what of it draws (docs/signs.md). `-v` lists each.
            let verbose = args.iter().any(|a| a == "-v");
            let v: Vec<f64> = args.iter().filter(|a| *a != "-v").take(3).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("signs X Z R [-v]")?;
            let [x, z, r] = v[..] else { bail!("signs X Z R [-v]") };
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let sectors = index.sectors_in([x - r, z - r, x + r, z + r]);
            let defs = wts_formats::defs::WorldDefs::load(&vfs);
            let loaded = map::load(&vfs, &jobs, &c.map, &sectors)?;
            // (fully, partly, not at all) before boards were built and now.
            let (mut before, mut after) = ([0usize; 3], [0usize; 3]);
            let (mut templated, mut legacy) = (0, 0);
            let mut problems = std::collections::BTreeMap::<String, usize>::new();
            for item in &loaded.items {
                let ItemData::Sign(s) = &item.data else { continue };
                let Some(p) = loaded.node_pos(s.node_uid) else { continue };
                if (p[0] - x).hypot(p[2] - z) > r {
                    continue;
                }
                let pmd = defs.signs.get(&s.model.to_string()).and_then(|u| u.get("model_desc")).filter(|p| vfs.contains(p.trim_start_matches('/')));
                let Some(pmd) = pmd else {
                    before[2] += 1;
                    after[2] += 1;
                    *problems.entry(format!("sign model {} not found", s.model)).or_default() += 1;
                    continue;
                };
                let res = wts_world::signs::resolve(&vfs, s, pmd);
                legacy += usize::from(!s.boards.is_empty());
                if !res.templated {
                    before[0] += 1;
                    after[0] += 1;
                    continue;
                }
                templated += 1;
                // A templated sign with nothing to show on its boards was whole before too.
                before[if res.wanted == 0 { 0 } else { 1 }] += 1;
                // A template may name more areas than its model has (the small Aron totem's names
                // `ml7` to `ml10`, the model stops at `ml6`): there is nothing to draw on those.
                let whole = res.drawn == res.wanted && res.problems.iter().all(|p| p.contains(" has no area "));
                after[if whole { 0 } else { 1 }] += 1;
                if verbose || !whole {
                    println!("{} {pmd} {} at {:.1} {:.1} {:.1}: {} of {} items, {} quads", if whole { "full   " } else { "partial" }, s.override_template.to_string_lossy(), p[0], p[1], p[2], res.drawn, res.wanted, res.quads.len());
                }
                if verbose && let Some(n) = loaded.node(s.node_uid) {
                    // A camera 40 ft in front of the sign, looking at it (for `ots shot`).
                    let q = glam::DQuat::from_xyzw(f64::from(n.rotation[1]), f64::from(n.rotation[2]), f64::from(n.rotation[3]), f64::from(n.rotation[0])).normalize();
                    let f = q * glam::DVec3::Z;
                    println!("    shot --at {:.1},{:.1},{:.1} --look {:.1},0", p[0] + f.x * 12.0, p[1] + 3.0, p[2] + f.z * 12.0, (-f.x).atan2(f.z).to_degrees());
                }
                for q in res.problems {
                    if verbose {
                        println!("    {q}");
                    }
                    let key = q.split(" of item ").next().unwrap_or(&q).split(" characters of ").next().unwrap_or(&q).to_string();
                    *problems.entry(key).or_default() += 1;
                }
            }
            println!("sign items within {r} m of {x} {z}: {} ({} with a template, {} with legacy boards)", before.iter().sum::<usize>(), templated, legacy);
            println!("before: fully {} partly {} not at all {}", before[0], before[1], before[2]);
            println!("after:  fully {} partly {} not at all {}", after[0], after[1], after[2]);
            for (p, n) in problems {
                println!("  x{n:<5} {p}");
            }
        }
        "route" => {
            // Poses along the lane route between two places, one every STEP metres, as entries
            // of a parity spots file (docs/slice-defects.md): `route X1 Z1 X2 Z2 STEP PREFIX`.
            let v: Vec<f64> = args.iter().take(5).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("route X1 Z1 X2 Z2 STEP PREFIX")?;
            let [x1, z1, x2, z2, step] = v[..] else { bail!("route X1 Z1 X2 Z2 STEP PREFIX") };
            let prefix = args.get(5).map_or("r", String::as_str);
            let graph = wts_nav::cache::load(&wts_nav::cache::path_for(&c.game)?).context("lane graph cache (run ots play once)")?;
            let hit = |x: f64, z: f64| graph.nearest([x, 0.0, z], 0.0).context("no lane near the place");
            let (from, to) = (hit(x1, z1)?, graph.nearest_with([x2, 0.0, z2], 0.0, wts_nav::eflag::FROM_MAIN).map_or_else(|| hit(x2, z2), Ok)?);
            let mut path = Vec::new();
            let info = graph.route(from, to, &mut wts_nav::query::RouteScratch::default(), &mut path).context("no route")?;
            eprintln!("route: {} lanes, {info:?}", path.len());
            let pts: Vec<[f64; 3]> = path.iter().flat_map(|&e| (0..graph.local_points(wts_nav::link::edge(e)).len()).map(move |i| (wts_nav::link::edge(e), i))).map(|(e, i)| graph.point(e, i)).collect();
            let (mut run, mut next, mut n) = (0.0, 0.0, 0);
            for w in pts.windows(2) {
                let d = [w[1][0] - w[0][0], w[1][2] - w[0][2]];
                let len = d[0].hypot(d[1]);
                // A lane change joins two lanes with a sideways jump: no pose on it.
                if len > 1e-3 && len < 30.0 && run + len >= next {
                    println!("    {{ \"id\": \"{prefix}{n:02}\", \"kind\": \"{:.0} m along\", \"place\": \"{prefix} route\", \"pos\": [{:.1}, {:.1}, {:.1}], \"forward\": [{:.3}, {:.3}] }},", next, w[0][0], w[0][1], w[0][2], d[0] / len, d[1] / len);
                    next += step;
                    n += 1;
                }
                run += len;
            }
        }
        "near" => {
            let v: Vec<f64> = args.iter().take(3).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("near X Z R")?;
            let [x, z, r] = v[..] else { bail!("near X Z R") };
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let sectors = index.sectors_in([x - r, z - r, x + r, z + r]);
            println!("sectors: {}", sectors.iter().map(|s| s.stem.as_str()).collect::<Vec<_>>().join(" "));
            let defs = wts_formats::defs::WorldDefs::load(&vfs);
            let loaded = map::load(&vfs, &jobs, &c.map, &sectors)?;
            let mut counts = std::collections::BTreeMap::<&str, usize>::new();
            let mut prefabs = std::collections::BTreeMap::<String, (usize, [f64; 3])>::new();
            for item in &loaded.items {
                let Some(p) = item.data.node_uids().first().and_then(|u| loaded.node_pos(*u)) else { continue };
                if (p[0] - x).hypot(p[2] - z) > r {
                    continue;
                }
                *counts.entry(item.data.name()).or_default() += 1;
                match &item.data {
                    ItemData::Prefab(pf) => {
                        println!("prefab {} variant {} parts {:?} semaphore profile {} origin {} flags {:#x}", pf.head.model, pf.head.variant, pf.head.additional_parts.iter().map(ToString::to_string).collect::<Vec<_>>(), pf.semaphore_profile, pf.head.origin_index, item.header.flags);
                        // Corner model and ground strip of each node (what sidewalk.rs builds from).
                        if let Some(wts_formats::map::files::DataPayload::Prefab(d)) = loaded.data.get(&item.header.uid) {
                            println!("  look {}", d.look);
                            for (i, u) in pf.head.node_uids.iter().enumerate() {
                                let np = loaded.node_pos(*u).unwrap_or([0.0; 3]);
                                let corner = d.corners.get(i).map_or(String::new(), |c| format!("{} variant {} look {}", c.model, c.variant, c.look));
                                let ground = d.node_terrain.get(i).map_or(0.0, |t| t.terrain_size.to_f64());
                                let quads = d.quads.get(i).map_or(String::new(), |q| format!("{:?} grid {}x{} moved {}", q.materials.iter().map(|m| m.material.to_string()).collect::<Vec<_>>(), q.size_x, q.size_y, q.offsets.len()));
                                println!("  node {i} at {:.1} {:.1} {:.1} | corner [{corner}] | ground {ground:.1} m {quads}", np[0], np[1], np[2]);
                            }
                        }
                        // The descriptor's ground outlines (points per variant) of each of its nodes.
                        if let Some(u) = defs.prefabs.get(&pf.head.model.to_string())
                            && let Some(desc) = u.get("prefab_desc").and_then(|ppd| vfs.read(ppd).ok()).and_then(|b| wts_formats::ppd::parse(&b).ok())
                        {
                            let variants = u.get("model_desc").and_then(|pmd| wts_formats::model::Model::load(&vfs, pmd).ok()).map_or(String::new(), |m| m.desc.variants.iter().map(|t| wts_formats::token_text(*t)).collect::<Vec<_>>().join(" "));
                            println!("  model variants: {variants}");
                            for (k, n) in desc.nodes.iter().enumerate() {
                                println!("  ppd node {k} at {:.1} {:.1} {:.1} dir {:.2} {:.2}: outline points per variant {:?}", n.position[0], n.position[1], n.position[2], n.direction[0], n.direction[2], n.terrain_points.iter().map(Vec::len).collect::<Vec<_>>());
                            }
                        }
                        let e = prefabs.entry(pf.head.model.to_string()).or_insert((0, p));
                        e.0 += 1;
                    }
                    ItemData::Model(m) => println!("model {} look {} variant {} flags {:#x} parts {:?} at {:.1} {:.1} {:.1} scale {:.2} terrain {} color {:08x} rot {}", defs.model_lods(&m.model.to_string()).map_or(m.model.to_string(), |l| l[0].1.clone()), m.look, m.variant, item.header.flags, m.additional_parts.iter().map(|t| t.to_string()).collect::<Vec<_>>(), p[0], p[1], p[2], m.scale.x, m.terrain_material, m.terrain_color, m.terrain_rotation),
                    ItemData::Terrain(t) => {
                        let e = item.data.node_uids().get(1).and_then(|u| loaded.node_pos(*u)).unwrap_or(p);
                        println!("  terrain end {:.1} {:.1} {:.1} offsets {:.2} {:.2} {:.2} | {:.2} {:.2} {:.2}", e[0], e[1], e[2], t.node0_offset.x, t.node0_offset.y, t.node0_offset.z, t.node1_offset.x, t.node1_offset.y, t.node1_offset.z);
                        println!("terrain at {:.1} {:.1} {:.1} len {:.1} seed {} spheres {} flags {:#x}", p[0], p[1], p[2], t.length, t.random_seed, t.vegetation_spheres.len(), item.header.flags);
                        for (name, s, q) in [("right", &t.right, &t.right_terrain), ("left", &t.left, &t.left_terrain)] {
                            let mut vals = q.quads.clone();
                            vals.sort_unstable();
                            vals.dedup();
                            println!("  {name}: {:.1} m profile {} x{} detail {}..{} mats {:?} colors {:08x?} grid {}x{} distinct {:x?}", s.terrain_size.to_f64(), s.profile, s.profile_coef, s.detail_vegetation_min, s.detail_vegetation_max, q.materials.iter().map(|m| m.material.to_string()).collect::<Vec<_>>(), q.colors, q.size_x, q.size_y, vals);
                            if std::env::var_os("WTS_PROBE_OFFSETS").is_some() {
                                for o in &q.offsets {
                                    println!("    moved along {} across {} to {:.1} {:.1} {:.1}", o.x, o.y, o.value.x, o.value.y, o.value.z);
                                }
                            }
                            for v in &s.vegetation {
                                println!("    veg {} density {} hi {} scale {} from {} to {}", v.name, v.density.to_f64(), v.high_poly_distance.to_f64(), v.scale_type, v.start.to_f64(), v.end.to_f64());
                            }
                        }
                    }
                    ItemData::City(city) => println!("city {} at {:.1} {:.1} {:.1}", city.city, p[0], p[1], p[2]),
                    ItemData::Buildings(b) => {
                        let end = loaded.node_pos(b.node_uids[1]).unwrap_or(p);
                        println!("buildings {} look {} at {:.1} {:.1} {:.1} to {:.1} {:.1} {:.1} len {:.1} stretch {} heights {:?}", b.scheme, b.look, p[0], p[1], p[2], end[0], end[1], end[2], b.length, b.stretch_coef, b.height_offsets);
                    }
                    ItemData::BezierPatch(b) => {
                        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                        for c in &b.control_points {
                            for (k, v) in [c.x, c.y, c.z].into_iter().enumerate() {
                                lo[k] = lo[k].min(v);
                                hi[k] = hi[k].max(v);
                            }
                        }
                        let mut vals = b.terrain.quads.clone();
                        vals.sort_unstable();
                        vals.dedup();
                        println!("patch at {:.1} {:.1} {:.1} box {lo:.0?}..{hi:.0?} tess {}x{} mats {:?} grid {}x{} distinct {vals:x?} flags {:#x}", p[0], p[1], p[2], b.x_tessellation, b.z_tessellation, b.terrain.materials.iter().map(|m| m.material.to_string()).collect::<Vec<_>>(), b.terrain.size_x, b.terrain.size_y, item.header.flags);
                    }
                    ItemData::Curve(c) => match &**c {
                        wts_formats::map::items::Curve::Multi(m) => println!("curve {:x} item flags {:#x} view {:?} at {:.1} {:.1} {:.1} to {:.1?} (node rotations {:.3?}, flags {:x?}) len {:.1}: {}", item.header.uid, item.header.flags, item.header.view_distance, p[0], p[1], p[2], loaded.node_pos(m.node_uids[1]), m.node_uids.iter().filter_map(|u| loaded.node(*u)).map(|n| n.rotation).collect::<Vec<_>>(), m.node_uids.iter().filter_map(|u| loaded.node(*u)).map(|n| n.flags).collect::<Vec<_>>(), m.length, m.subcurves.iter().map(|s| format!("{} terrain {} flags {:#x}", s.model, s.terrain_material, s.flags) + &format!(" scale {} stretch {} step {} look {} first part {} last part {} centre {} heights {:?} first {:.2} offsets {:?} {:?}", s.scale, s.stretch_coef, s.fixed_step, s.look, s.first_part, s.last_part, s.center_part_variation, s.height_offsets, s.initial_height_offset, s.start_offset, s.end_offset)).collect::<Vec<_>>().join(" | ") + &format!(" item flags {:#x} mask {:#x}", item.header.flags, m.subcurve_mask)),
                        wts_formats::map::items::Curve::Single(s) => println!("curve (single) at {:.1} {:.1} {:.1} len {:.1}: {} terrain {}", p[0], p[1], p[2], s.length, s.model, s.terrain_material),
                    },
                    ItemData::Road(r) => println!(
                        "road {} at {:.1} {:.1} {:.1} len {:.1} flags {:#x} item flags {:#x} material {} | uid {:016x} template variants {} / {} looks {} / {} heights {} / {} edges {} {} {} {}",
                        r.road_look,
                        p[0],
                        p[1],
                        p[2],
                        r.length,
                        r.road_flags,
                        item.header.flags,
                        r.road_material,
                        item.header.uid,
                        r.right_template_variant,
                        r.left_template_variant,
                        r.right_template_look,
                        r.left_template_look,
                        r.right_road_height.to_f64(),
                        r.left_road_height.to_f64(),
                        r.right_edge_right,
                        r.right_edge_left,
                        r.left_edge_right,
                        r.left_edge_left
                    ),
                    ItemData::Sign(s) => {
                        let u = defs.signs.get(&s.model.to_string());
                        println!("Sign {} [{}] at {:.1} {:.1} {:.1} look {} variant {} template {:?} flags {:#x}", s.model, u.and_then(|u| u.get("model_desc")).unwrap_or("?"), p[0], p[1], p[2], s.look, s.variant, s.override_template.to_string_lossy(), item.header.flags);
                        for b in &s.boards {
                            println!("  legacy board road {} city {} {}", b.road, b.city1, b.city2);
                        }
                        for b in s.board_overrides.0.iter().flatten() {
                            println!("  board override area {} offset {:?} board {:?}", b.area_name, b.offset, b.board.map(|t| t.to_string()));
                        }
                        for o in &s.overrides {
                            println!("  override id {} area {}: {:?}", o.id, o.area_name, o.attributes);
                        }
                    }
                    ItemData::FarModel(f) => {
                        println!("FarModel at {:.1} {:.1} {:.1} flags {:#x} half size {:.0} x {:.0}, {} models, {} nodes, {} child items", p[0], p[1], p[2], item.header.flags, f.half_size[0], f.half_size[1], f.models.len(), f.node_uids.len(), f.child_uids.len());
                        for (i, e) in f.models.iter().enumerate() {
                            let at = f.node_uids.get(i + usize::from(f.node_uids.len() > f.models.len())).and_then(|u| loaded.node_pos(*u)).unwrap_or(p);
                            let desc = defs.far_models.get(&e.model.to_string()).and_then(|u| u.get("model_desc")).unwrap_or("?").to_string();
                            println!("  {} [{desc}] at {:.1} {:.1} {:.1} scale {:.2} {:.2} {:.2}", e.model, at[0], at[1], at[2], e.scale.x, e.scale.y, e.scale.z);
                        }
                    }
                    // Kinds the world build does not place yet (docs/parity-defects.md row 11).
                    ItemData::Hookup(h) => println!("Hookup {:?} at {:.1} {:.1} {:.1} flags {:#x}", h.name.to_string_lossy(), p[0], p[1], p[2], item.header.flags),
                    ItemData::Mover(m) => println!("Mover model {} look {} variant {} count {} speed {} nodes {} at {:.1} {:.1} {:.1} flags {:#x}", m.model, m.look, m.variant, m.count, m.speed, m.node_uids.len(), p[0], p[1], p[2], item.header.flags),
                    ItemData::AnimatedModel(a) => println!("AnimatedModel {} at {:.1} {:.1} {:.1} flags {:#x}", a.model, p[0], p[1], p[2], item.header.flags),
                    other => println!("{} at {:.1} {:.1} {:.1} flags {:#x}{}", other.name(), p[0], p[1], p[2], item.header.flags, wts_world::content::describe(other)),
                }
            }
            println!("{counts:?}");
            for (m, (n, p)) in prefabs {
                println!("prefab {m:14} x{n:<3} first at {:.1} {:.1} {:.1}", p[0], p[1], p[2]);
            }
        }
        "find" => {
            // Every model and prefab of the whole map whose file path holds one of the words.
            if args.is_empty() {
                bail!("find WORD [WORD ...]");
            }
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let defs = wts_formats::defs::WorldDefs::load(&vfs);
            let all: Vec<&map::SectorName> = index.sectors.iter().collect();
            let loaded = map::load(&vfs, &jobs, &c.map, &all)?;
            let mut found = std::collections::BTreeMap::<String, (usize, [f64; 3], f32)>::new();
            for item in &loaded.items {
                let Some(p) = item.data.node_uids().first().and_then(|u| loaded.node_pos(*u)) else { continue };
                let (path, scale) = match &item.data {
                    ItemData::Model(m) => (defs.model_lods(&m.model.to_string()).map_or(m.model.to_string(), |l| l[0].1.clone()), m.scale.x),
                    ItemData::Prefab(pf) => (defs.prefabs.get(&pf.head.model.to_string()).and_then(|u| u.get("model_desc")).map_or(pf.head.model.to_string(), str::to_string), 1.0),
                    _ => continue,
                };
                if args.iter().any(|w| path.contains(w.as_str())) {
                    let e = found.entry(path).or_insert((0, p, scale));
                    e.0 += 1;
                }
            }
            for (path, (n, p, scale)) in found {
                println!("{path}  x{n}  first at {:.1} {:.1} {:.1}  scale {scale:.2}", p[0], p[1], p[2]);
            }
        }
        "mats" => {
            // Every terrain material token painted within R of a point, with the
            // material it resolves to and how many grids list it.
            let v: Vec<f64> = args.iter().take(3).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("mats X Z R")?;
            let [x, z, r] = v[..] else { bail!("mats X Z R") };
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let sectors = index.sectors_in([x - r, z - r, x + r, z + r]);
            let defs = wts_formats::defs::WorldDefs::load(&vfs);
            let loaded = map::load(&vfs, &jobs, &c.map, &sectors)?;
            let mut seen = std::collections::BTreeMap::<String, (usize, &str)>::new();
            let mut add = |q: &wts_formats::map::common::QuadInfo, kind: &'static str| {
                for m in &q.materials {
                    seen.entry(m.material.to_string()).or_insert((0, kind)).0 += 1;
                }
            };
            for item in &loaded.items {
                let Some(p) = item.data.node_uids().first().and_then(|u| loaded.node_pos(*u)) else { continue };
                if (p[0] - x).hypot(p[2] - z) > r {
                    continue;
                }
                match (&item.data, loaded.data.get(&item.header.uid)) {
                    (ItemData::Terrain(t), _) => {
                        add(&t.right_terrain, "terrain");
                        add(&t.left_terrain, "terrain");
                    }
                    (ItemData::BezierPatch(b), _) => add(&b.terrain, "patch"),
                    (ItemData::Road(_), Some(wts_formats::map::files::DataPayload::Road(d))) => {
                        add(&d.right.terrain, "road");
                        add(&d.left.terrain, "road");
                    }
                    (ItemData::Prefab(_), Some(wts_formats::map::files::DataPayload::Prefab(d))) => d.quads.iter().for_each(|q| add(q, "prefab")),
                    _ => {}
                }
            }
            for (token, (n, kind)) in seen {
                let path = defs.terrain_materials.get(&token).and_then(|u| u.get("path")).unwrap_or("NOT DEFINED");
                println!("{token:12} x{n:<5} first in {kind:8} {path}");
            }
        }
        "cover" => {
            // Which road or terrain item's side ground should reach a point: every
            // item whose curve passes the point within its side's terrain size.
            let v: Vec<f64> = args.iter().take(2).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("cover X Z")?;
            let [x, z] = v[..] else { bail!("cover X Z") };
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let r = 4500.0;
            let sectors = index.sectors_in([x - r, z - r, x + r, z + r]);
            let loaded = map::load(&vfs, &jobs, &c.map, &sectors)?;
            // Closest point of the curve: (t, signed distance to the right, height there).
            let closest = |a: &wts_formats::map::Node, b: &wts_formats::map::Node| {
                let mut best = (0.0, f64::MAX, 0.0);
                for i in 0..=200 {
                    let t = f64::from(i) / 200.0;
                    let (p, d) = wts_world::build::hermite(a, b, t);
                    let dist = (p.x - x).hypot(p.z - z);
                    if dist < f64::abs(best.1) {
                        let f = glam::DVec2::new(d.x, d.z).normalize_or_zero();
                        let lat = (x - p.x) * -f.y + (z - p.z) * f.x;
                        best = (t, if lat < 0.0 { -dist } else { dist }, p.y);
                    }
                }
                best
            };
            for item in &loaded.items {
                let quad = |q: &wts_formats::map::common::QuadInfo| {
                    let mut vals = q.quads.clone();
                    vals.sort_unstable();
                    vals.dedup();
                    format!("mats {:?} grid {}x{} values {} distinct {:x?} moved {}", q.materials.iter().map(|m| m.material.to_string()).collect::<Vec<_>>(), q.size_x, q.size_y, q.quads.len(), &vals[..vals.len().min(8)], q.offsets.len())
                };
                match &item.data {
                    ItemData::Road(road) => {
                        let (Some(a), Some(b)) = (loaded.node(road.node0_uid), loaded.node(road.node1_uid)) else { continue };
                        let Some(wts_formats::map::files::DataPayload::Road(d)) = loaded.data.get(&item.header.uid) else { continue };
                        let (t, lat, y) = closest(a, b);
                        let (side, s, prof, coef) = if lat >= 0.0 { ("right", &d.right, road.right_profile, road.right_profile_coef) } else { ("left", &d.left, road.left_profile, road.left_profile_coef) };
                        if t > 0.0 && t < 1.0 && lat.abs() <= s.terrain_size.to_f64() + 30.0 {
                            let pa = node_position(a);
                            println!("road {:016x} look {} from {:.1} {:.1} {:.1} len {:.1} flags {:#x} item flags {:#x}: point at t {t:.2}, {:.1} m {side}, road height {y:.1} | terrain {:.1} m profile {prof} x{coef} {}", item.header.uid, road.road_look, pa[0], pa[1], pa[2], road.length, road.road_flags, item.header.flags, lat.abs(), s.terrain_size.to_f64(), quad(&s.terrain));
                        }
                    }
                    ItemData::Terrain(ter) => {
                        let (Some(a), Some(b)) = (loaded.node(ter.node0_uid), loaded.node(ter.node1_uid)) else { continue };
                        let (t, lat, y) = closest(a, b);
                        let (side, s, q) = if lat >= 0.0 { ("right", &ter.right, &ter.right_terrain) } else { ("left", &ter.left, &ter.left_terrain) };
                        if t > 0.0 && t < 1.0 && lat.abs() <= s.terrain_size.to_f64() + 30.0 {
                            let pa = node_position(a);
                            println!("terrain {:016x} from {:.1} {:.1} {:.1} len {:.1} item flags {:#x}: point at t {t:.2}, {:.1} m {side}, height {y:.1} | terrain {:.1} m profile {} x{} {}", item.header.uid, pa[0], pa[1], pa[2], ter.length, item.header.flags, lat.abs(), s.terrain_size.to_f64(), s.profile, s.profile_coef, quad(q));
                        }
                    }
                    ItemData::BezierPatch(bp) => {
                        let Some(n) = loaded.node(bp.node_uid) else { continue };
                        let o = node_position(n);
                        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
                        let q = n.rotation;
                        let rot = glam::DQuat::from_xyzw(q[1].into(), q[2].into(), q[3].into(), q[0].into()).normalize();
                        for cp in &bp.control_points {
                            let w = rot * glam::DVec3::new(cp.x.into(), cp.y.into(), cp.z.into());
                            lo = [lo[0].min(o[0] + w.x), lo[1].min(o[2] + w.z)];
                            hi = [hi[0].max(o[0] + w.x), hi[1].max(o[2] + w.z)];
                        }
                        if x >= lo[0] && x <= hi[0] && z >= lo[1] && z <= hi[1] {
                            println!("patch {:016x} at {:.1} {:.1} {:.1} item flags {:#x} tess {}x{} {}", item.header.uid, o[0], o[1], o[2], item.header.flags, bp.x_tessellation, bp.z_tessellation, quad(&bp.terrain));
                        }
                    }
                    ItemData::Prefab(pf) => {
                        let Some(wts_formats::map::files::DataPayload::Prefab(d)) = loaded.data.get(&item.header.uid) else { continue };
                        for (i, u) in pf.head.node_uids.iter().enumerate() {
                            let Some(np) = loaded.node_pos(*u) else { continue };
                            let size = d.node_terrain.get(i).map_or(0.0, |t| t.terrain_size.to_f64());
                            if size > 0.0 && (np[0] - x).hypot(np[2] - z) <= size + 60.0 {
                                println!("prefab {:016x} {} node {i} at {:.1} {:.1} {:.1} ({:.1} m away) item flags {:#x} | ground {size:.1} m {}", item.header.uid, pf.head.model, np[0], np[1], np[2], (np[0] - x).hypot(np[2] - z), item.header.flags, d.quads.get(i).map_or(String::new(), quad));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "vis" => {
            // Visibility areas around a point: where each is, how big, its flags and what it lists.
            let v: Vec<f64> = args.iter().take(3).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("vis X Z R")?;
            let [x, z, r] = v[..] else { bail!("vis X Z R") };
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let sectors = index.sectors_in([x - r - 4000.0, z - r - 4000.0, x + r + 4000.0, z + r + 4000.0]);
            let loaded = map::load(&vfs, &jobs, &c.map, &sectors)?;
            let by_uid: std::collections::HashMap<u64, &wts_formats::map::Item> = loaded.items.iter().map(|i| (i.header.uid, i)).collect();
            for item in &loaded.items {
                let ItemData::VisibilityArea(a) = &item.data else { continue };
                let Some(n) = loaded.node(a.node_uid) else { continue };
                let p = wts_formats::map::kdop::node_position(n);
                if (p[0] - x).hypot(p[2] - z) > r {
                    continue;
                }
                let mut kinds = std::collections::BTreeMap::<(&str, bool), usize>::new();
                let mut missing = 0;
                for u in &a.child_uids {
                    match by_uid.get(u) {
                        Some(i) => {
                            let within = i.data.node_uids().first().and_then(|u| loaded.node_pos(*u)).is_some_and(|cp| wts_world::visibility::inside(n, a.half_size, cp));
                            *kinds.entry((i.data.name(), within)).or_default() += 1;
                        }
                        None => missing += 1,
                    }
                }
                println!("area at {:.1} {:.1} {:.1} half size {:.1} x {:.1} rotation {:?} flags {:#x} view {:?} | {} children {kinds:?}, {missing} not loaded", p[0], p[1], p[2], a.half_size[0], a.half_size[1], n.rotation, item.header.flags, item.header.view_distance, a.child_uids.len());
                if !args.iter().any(|a| a == "children") {
                    continue;
                }
                for u in &a.child_uids {
                    let Some(i) = by_uid.get(u) else { continue };
                    let Some(cp) = i.data.node_uids().first().and_then(|u| loaded.node_pos(*u)) else { continue };
                    let what = match &i.data {
                        ItemData::Curve(c) => match &**c {
                            wts_formats::map::items::Curve::Multi(m) => m.subcurves.iter().map(|s| s.model.to_string()).collect::<Vec<_>>().join(","),
                            wts_formats::map::items::Curve::Single(s) => s.model.to_string(),
                        },
                        ItemData::Model(m) => m.model.to_string(),
                        _ => String::new(),
                    };
                    println!("  {} {what} at {:.1} {:.1} {:.1} flags {:#x}", i.data.name(), cp[0], cp[1], cp[2], i.header.flags);
                }
            }
        }
        "crossings" => {
            // Prefabs whose descriptor carries a crossing signal (or a rail curve) near a spot: where the gates and the rails are.
            let v: Vec<f64> = args.iter().take(3).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("crossings X Z R")?;
            let [x, z, r] = v[..] else { bail!("crossings X Z R") };
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let sectors = index.sectors_in([x - r, z - r, x + r, z + r]);
            let defs = wts_formats::defs::WorldDefs::load(&vfs);
            let loaded = map::load(&vfs, &jobs, &c.map, &sectors)?;
            let mut n = 0;
            for item in &loaded.items {
                let ItemData::Prefab(p) = &item.data else { continue };
                let Some(node) = p.head.node_uids.first().and_then(|u| loaded.node(*u)) else { continue };
                let at = node_position(node);
                if (at[0] - x).hypot(at[2] - z) > r {
                    continue;
                }
                let token = p.head.model.to_string();
                let Some(ppd) = defs.prefabs.get(&token).and_then(|u| u.get("prefab_desc")) else { continue };
                let Ok(bytes) = vfs.read(ppd) else { continue };
                let Ok(desc) = wts_formats::ppd::parse(&bytes) else { continue };
                let extras = wts_formats::ppd::curve_extras(&bytes).unwrap_or_default();
                let crossing = desc.semaphores.iter().any(|s| s.profile.contains("crossing")) || p.semaphore_profile.to_string().contains("crossing") || extras.iter().any(|e| e.traffic_rule.contains("rail"));
                if !crossing && std::env::var_os("WTS_ALL_PREFABS").is_none() {
                    continue;
                }
                n += 1;
                println!("prefab {:016x} {token} at {:.1},{:.1},{:.1} flags {:#x} own profile '{}' ppd {ppd} exits {:?}", item.header.uid, at[0], at[1], at[2], item.header.flags, p.semaphore_profile, desc.exits);
                for s in &desc.semaphores {
                    let prof = if p.semaphore_profile.to_string().is_empty() { s.profile.clone() } else { p.semaphore_profile.to_string() };
                    let models: Vec<String> = defs.semaphore_profiles.get(&prof).map(|u| u.all("model").take(6).map(|m| m.to_string()).collect()).unwrap_or_default();
                    println!("  signal id {} profile '{}' local {:?} -> model {:?} (profile '{prof}' first model lines {models:?})", s.id, s.profile, s.position, defs.semaphore_pmd(&prof, s.id, ""));
                }
                let mut rules: std::collections::BTreeMap<String, usize> = Default::default();
                for e in &extras {
                    *rules.entry(e.traffic_rule.clone()).or_default() += 1;
                }
                println!("  {} curves, rules {rules:?}, nodes {}", desc.curves.len(), desc.nodes.len());
                if std::env::var_os("WTS_CROSS_DETAIL").is_some() {
                    for (i, nd) in desc.nodes.iter().enumerate() {
                        println!("   node {i} at {:?} dir {:?} in {:?} out {:?}", nd.position, nd.direction, nd.input_lanes, nd.output_lanes);
                    }
                    for (i, cv) in desc.curves.iter().enumerate() {
                        let e = extras.get(i);
                        println!("   curve {i} flags {:#x} {:?} -> {:?} len {:.1} next {:?} prev {:?} name '{}' sem {} rule '{}'", cv.flags, cv.start, cv.end, cv.length, cv.next, cv.previous, e.map_or("", |e| e.name.as_str()), e.map_or(-9, |e| e.semaphore_id), e.map_or("", |e| e.traffic_rule.as_str()));
                    }
                }
            }
            println!("{n} crossing prefabs");
        }
        "gate" => {
            // A crossing gate model posed at frames of its clips: the box of each piece, to see which piece moves.
            let vfs = Vfs::open(&c.game)?;
            let pmd = args.first().context("gate MODEL.pmd CLIP.pma ...")?.trim_start_matches('/').to_string();
            let rest = wts_formats::model::Model::load(&vfs, &pmd)?;
            let boxes = |m: &wts_formats::model::Model| {
                m.pieces.iter().map(|p| {
                    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                    for q in &p.positions {
                        for k in 0..3 {
                            lo[k] = lo[k].min(q[k]);
                            hi[k] = hi[k].max(q[k]);
                        }
                    }
                    format!("[{:.2},{:.2},{:.2}..{:.2},{:.2},{:.2}]", lo[0], lo[1], lo[2], hi[0], hi[1], hi[2])
                }).collect::<Vec<_>>().join(" ")
            };
            println!("bones {:?}", rest.bones.iter().map(|b| (b.name.clone(), b.parent)).collect::<Vec<_>>());
            println!("rest      {}", boxes(&rest));
            for clip_path in &args[1..] {
                let clip = wts_formats::anim::Clip::load(&vfs, clip_path.trim_start_matches('/'))?;
                println!("clip {clip_path}: {} frames, length {:.2} s, bones {:?}", clip.frames(), clip.length, clip.bones);
                for f in [0, clip.frames() / 4, clip.frames() / 2, clip.frames() * 3 / 4, clip.frames() - 1] {
                    let mut m = rest.clone();
                    wts_cook::posed::pose(&mut m, &clip, f);
                    println!("frame {f:3}  {}", boxes(&m));
                }
            }
        }
        "rails" => {
            // Train lanes of the roads near a spot: type, length, first and last point.
            let v: Vec<f64> = args.iter().take(3).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("rails X Z R")?;
            let [x, z, r] = v[..] else { bail!("rails X Z R") };
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let sectors = index.sectors_in([x - r, z - r, x + r, z + r]);
            let defs = wts_formats::defs::WorldDefs::load(&vfs);
            let loaded = map::load(&vfs, &jobs, &c.map, &sectors)?;
            let lanes = wts_world::rail::rail_lanes(&defs, &loaded);
            let mut n = 0;
            for l in &lanes {
                let (a, b) = (l.points[0], *l.points.last().unwrap());
                if (a.x - x).hypot(a.z - z) > r && (b.x - x).hypot(b.z - z) > r {
                    continue;
                }
                n += 1;
                println!("rail road {:016x} {} {:?} len {:.1} | {:.1},{:.1},{:.1} -> {:.1},{:.1},{:.1}", l.item, l.lane_type, l.kind, l.length, a.x, a.y, a.z, b.x, b.y, b.z);
            }
            println!("{n} rail lanes of {} in the loaded sectors", lanes.len());
        }
        "roads" => {
            // Road items near a spot: both nodes, each node's forward (x, z) and the look,
            // so a start pose can sit on a road facing along it.
            let v: Vec<f64> = args.iter().take(3).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("roads X Z R")?;
            let [x, z, r] = v[..] else { bail!("roads X Z R") };
            let vfs = Vfs::open(&c.game)?;
            let jobs = Jobs::new(c.jobs);
            let index = MapIndex::open(&vfs, &c.map);
            let sectors = index.sectors_in([x - r, z - r, x + r, z + r]);
            let loaded = map::load(&vfs, &jobs, &c.map, &sectors)?;
            let fwd = |n: &wts_formats::map::Node| {
                let q = n.rotation; // scalar first
                let rot = glam::DQuat::from_xyzw(q[1].into(), q[2].into(), q[3].into(), q[0].into()).normalize();
                rot * glam::DVec3::NEG_Z
            };
            for item in &loaded.items {
                let ItemData::Road(road) = &item.data else { continue };
                let (Some(a), Some(b)) = (loaded.node(road.node0_uid), loaded.node(road.node1_uid)) else { continue };
                let (pa, pb) = (node_position(a), node_position(b));
                if (pa[0] - x).hypot(pa[2] - z) > r && (pb[0] - x).hypot(pb[2] - z) > r {
                    continue;
                }
                let (fa, fb) = (fwd(a), fwd(b));
                println!(
                    "nf {:08x}/{:08x} hf {:08x} road {:016x} look {:10} template look {} variant {} / {} {} len {:6.1} | a {:.1},{:.1},{:.1} f {:.3},{:.3} | b {:.1},{:.1},{:.1} f {:.3},{:.3}",
                    a.flags, b.flags, item.header.flags,
                    item.header.uid,
                    road.road_look.to_string(),
                    road.right_template_look,
                    road.right_template_variant,
                    road.left_template_look,
                    road.left_template_variant,
                    road.length,
                    pa[0],
                    pa[1],
                    pa[2],
                    fa.x,
                    fa.z,
                    pb[0],
                    pb[1],
                    pb[2],
                    fb.x,
                    fb.z
                );
                println!("  edges rr {} rl {} lr {} ll {} flags {:08x}", road.right_edge_right, road.right_edge_left, road.left_edge_right, road.left_edge_left, item.header.flags);
                if let Some(wts_formats::map::files::DataPayload::Road(d)) = loaded.data.get(&item.header.uid) {
                    println!("  seed {} profiles {} x{} / {} x{} spheres {:?}", d.random_seed, road.right_profile, road.right_profile_coef, road.left_profile, road.left_profile_coef, d.vegetation_spheres.iter().map(|s| (s.center.x, s.center.z, s.radius, s.kind)).collect::<Vec<_>>());
                    fn names<T: ToString>(v: &[T]) -> Vec<String> {
                        v.iter().map(ToString::to_string).collect()
                    }
                    println!(
                        "  overlay {} added parts right {:?} left {:?} | variant overrides right {:?} left {:?} | edge overrides right {:?} left {:?}",
                        d.overlay_scheme,
                        names(&d.right_additional_parts),
                        names(&d.left_additional_parts),
                        d.right_variant_overrides.iter().map(|o| (o.position, o.count, o.variant.to_string())).collect::<Vec<_>>(),
                        d.left_variant_overrides.iter().map(|o| (o.position, o.count, o.variant.to_string())).collect::<Vec<_>>(),
                        d.right_edge_overrides.iter().map(|o| (o.position, o.count, o.edge.to_string())).collect::<Vec<_>>(),
                        d.left_edge_overrides.iter().map(|o| (o.position, o.count, o.edge.to_string())).collect::<Vec<_>>()
                    );
                    for (name, s) in [("right", &d.right), ("left", &d.left)] {
                        let mut vals: Vec<u32> = s.terrain.quads.clone();
                        vals.sort_unstable();
                        vals.dedup();
                        println!("  {name}: terrain {:.1} m, sidewalk {}, mats {:?}, colors {:08x?}, grid {}x{} ({} values, distinct {:x?}), moved {}", s.terrain_size.to_f64(), s.sidewalk, s.terrain.materials.iter().map(|m| (m.material.to_string(), m.rotation)).collect::<Vec<_>>(), s.terrain.colors, s.terrain.size_x, s.terrain.size_y, s.terrain.quads.len(), vals, s.terrain.offsets.len());
                        for v in &s.vegetation {
                            println!("    veg {} density {} hi {} scale {} from {} to {}", v.name, v.density.to_f64(), v.high_poly_distance.to_f64(), v.scale_type, v.start.to_f64(), v.end.to_f64());
                        }
                    }
                }
            }
        }
        "ppd" => {
            // Raw semaphore records of a prefab descriptor: 84 bytes each, as hex words and floats.
            let vfs = Vfs::open(&c.game)?;
            // PATH may also be a prefab token (`dlc_it_148`), looked up in the definitions.
            let arg = args.first().context("ppd PATH|TOKEN")?;
            let path = if arg.contains('/') { arg.clone() } else {
                let defs = wts_formats::defs::WorldDefs::load(&vfs);
                let p = defs.prefabs.get(arg).and_then(|u| u.get("prefab_desc")).with_context(|| format!("no prefab {arg}"))?.to_string();
                println!("{p}");
                p
            };
            let b = vfs.read(&path)?;
            let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
            let (count, at) = (u(0x10) as usize, u(0x3c) as usize);
            // Ground outlines: every node's points (position, normal) per variant.
            if let Ok(desc) = wts_formats::ppd::parse(&b) {
                println!("map points {}, exits {:?}", desc.map_point_count, desc.exits);
                for (k, n) in desc.nodes.iter().enumerate() {
                    println!("node {k} at {:.2} {:.2} {:.2} dir {:.2} {:.2} {:.2}", n.position[0], n.position[1], n.position[2], n.direction[0], n.direction[1], n.direction[2]);
                    for (v, list) in n.terrain_points.iter().enumerate() {
                        println!("  variant {v}: {}", list.iter().map(|p| format!("({:.1} {:.1} {:.1} n {:.2} {:.2} {:.2})", p.position[0], p.position[1], p.position[2], p.normal[0], p.normal[1], p.normal[2])).collect::<Vec<_>>().join(" "));
                    }
                }
            }
            println!("{count} semaphores at {at:#x}");
            for i in 0..count {
                let o = at + i * 84;
                let words: Vec<String> = (0..21).map(|k| { let w = u(o + k * 4); let f = f32::from_bits(w); if f.abs() > 1e-4 && f.abs() < 1e5 { format!("{f:.3}") } else { format!("{w:#x}") } }).collect();
                println!("{i}: {} | profile token {:?}", words.join(" "), wts_formats::token_text(u64::from(u(o + 56)) | u64::from(u(o + 60)) << 32));
            }
        }
        _ => bail!("probe cities | near X Z R | roads X Z R | ls DIR | cat PATH | extract PATH OUT"),
    }
    Ok(())
}

fn build(c: &Common, args: Vec<String>) -> Result<()> {
    let v: Vec<f64> = args.iter().take(3).map(|a| a.parse::<f64>()).collect::<Result<_, _>>().context("build X Z R")?;
    let [x, z, r] = v[..] else { bail!("build X Z R") };
    let t = Instant::now();
    let world = World::open(c)?;
    let t_open = t.elapsed();
    let (scene, loaded) = world.scene(&c.map, Area { center: [x, 0.0, z], radius: r })?;
    let t_build = t.elapsed() - t_open;
    println!("open {:.2} s, load+build {:.2} s", t_open.as_secs_f64(), t_build.as_secs_f64());
    println!("{} sectors, {} items, {} nodes", loaded.sectors, loaded.items.len(), loaded.nodes.len());
    let s = &scene.stats;
    println!("items in area: {:?}", s.items);
    println!("drawn items (buildings, curves, signs, far): {:?}", s.drawn);
    println!(
        "models {} prefabs {} roads {} terrain {} patches {} vegetation {} | meshes {} instances {} draws {} materials {} triangles {}",
        s.models,
        s.prefabs,
        s.roads,
        s.terrain_strips,
        s.patches,
        s.vegetation,
        scene.meshes.len(),
        scene.instances.len(),
        scene.draws.len(),
        scene.materials.len(),
        scene.triangle_count()
    );
    println!("cache {:?}", world.cache.stats());
    if std::env::var_os("WTS_LIST_MATERIALS").is_some() {
        // One row per material of the scene: draws, generated or model, what the renderer reads from it.
        let mut uses = vec![(0usize, false); scene.materials.len()];
        for d in &scene.draws {
            uses[d.material as usize].0 += 1;
            uses[d.material as usize].1 |= d.mesh >= scene.first_generated_mesh;
        }
        for (m, (n, generated)) in scene.materials.iter().zip(uses) {
            let i = wts_render::scene::material_info(&world.vfs, m);
            let effect = wts_formats::material::Material::load(&world.vfs, m.split('#').next().unwrap_or(m)).map_or_else(|e| format!("does not load: {e:#}"), |x| x.effect);
            println!("material\t{n} draws\t{}\t{m}\t{effect}\ttexture {:?}\ttint {:?}\thidden {}", if generated { "generated" } else { "model" }, i.texture, i.tint, i.hidden);
        }
    }
    for m in s.missing.iter().take(40) {
        println!("missing {m}");
    }
    if s.missing.len() > 40 {
        println!("... {} more missing", s.missing.len() - 40);
    }
    // One frame mark so the one-off load and build zones show in the table.
    wts_trace::frame_mark();
    print!("{}", wts_trace::report_table());
    Ok(())
}

fn main() -> Result<()> {
    perf_guard::init_dhat();
    wts_trace::load::start_from_env();
    wts_trace::init("main");
    wts_trace::load::mark("tracy client started");
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `ots census --game ats|ets2` names the game by its short name.
    if args.iter().any(|a| a == "census")
        && let Some(i) = args.iter().position(|a| a == "--game")
        && let Some(v) = args.get(i + 1).cloned()
        && matches!(v.as_str(), "ats" | "ets2")
    {
        let (dir, map) = if v == "ats" { (DEFAULT_GAME, "usa") } else { ("F:/Steam/steamapps/common/Euro Truck Simulator 2", "europe") };
        args[i + 1] = dir.to_string();
        if !args.iter().any(|a| a == "--map") {
            args.extend(["--map".to_string(), map.to_string()]);
        }
    }
    let c = Common::parse(&mut args);
    diag::start(&mut args, &c.game);
    let cmd = if args.is_empty() { String::new() } else { args.remove(0) };
    let result = match cmd.as_str() {
        "probe" => probe(&c, args),
        "build" => build(&c, args),
        "shot" => shot::shot(&c, args),
        "bench" => shot::bench(&c, args),
        "compare" => compare::compare(&args),
        "fly" => fly::fly(&c, args),
        "diff" => compare::diff(&args),
        "diff3" => compare::diff3(&args),
        "play" => fly::play::play(&c, args),
        #[cfg(feature = "telemetry")]
        "telemetry" => telemetry::run(&c, args),
        "gpu-report" => gputimes::report(args),
        "cost-diff" => cost_hook::cost_diff(args),
        "px" => compare::px(&args),
        "regions" => compare::regions(&args),
        "parity" => parity::parity(&c, args),
        "pick" => pick::pick(&c, args),
        "worldmap" => worldmap::worldmap(args),
        "jobs" => fly::play::freight::jobs(&c, args),
        "econ" => econ::econ(&c, args),
        "mods" => mods_cmd::mods(&c, args),
        "results-shot" => ui::results_shot::results_shot(&c, args),
        "census" => census::census(&c, args),
        "load-bench" => load_bench::load_bench(&c, args),
        "effects" => effect_cov::effects(&c, args),
        "logo" => logo::logo(args),
        "menu" => {
            // The stock front end (ui/front_end.rs); Continue Career and Load Game hand over to `ots play` with
            // the same flags plus `--profile DIR --save-slot SLOT`.
            let mut rest: Vec<String> = Vec::new();
            let mut skip = false;
            for a in &args {
                if std::mem::take(&mut skip) {
                    continue;
                }
                if matches!(a.as_str(), "--shot" | "--profiles" | "--settings" | "--do" | "--pause" | "--size" | "--view") {
                    skip = true;
                } else {
                    rest.push(a.clone());
                }
            }
            let shot = args.iter().any(|a| a == "--shot");
            match ui::front_end::run(&c, args)? {
                ui::front_end::Outcome::Drive(from, extra) if shot => {
                    println!("ots menu: would drive {from:?}");
                    println!("ots menu: drive-args\t{}", from.iter().flat_map(|(d, s)| ["--profile".to_string(), d.display().to_string(), "--save-slot".to_string(), s.clone()]).chain(extra.iter().cloned()).collect::<Vec<_>>().join("\t")); // play-check starts `ots play` with the arguments Continue Career builds
                    Ok(())
                }
                ui::front_end::Outcome::Drive(from, extra) => {
                    let mut rest = ui::settings_store::Settings::merge_args(rest, extra);
                    if let Some((dir, slot)) = from {
                        rest.extend(["--profile".to_string(), dir.display().to_string(), "--save-slot".to_string(), slot]);
                    }
                    start_drive(&c, rest)
                }
                ui::front_end::Outcome::Quit => Ok(()),
            }
        }
        _ => {
            eprintln!("usage: ots probe|build|shot|bench ... (see the doc comment in crates/wts-app/src/main.rs)");
            std::process::exit(2);
        }
    };
    result?;
    perf_guard::finish()
}
