//! `wts-nav`: build, inspect and query the lane graph of an installed game.
//!
//! ```text
//! wts-nav build  --game DIR [--force]
//! wts-nav stats  --game DIR
//! wts-nav route  --game DIR --from x,z --to x,z [--compare-nodes] [--runs N]
//! wts-nav svg    --game DIR --around x,z --radius R --out FILE [--list]
//! wts-nav probe  --game DIR        what the lane model rests on, measured
//! wts-nav cities --game DIR [--name PART]   city area positions
//! wts-nav cat    --game DIR --path FILE      wts-nav ls --game DIR --path DIR
//! ```
//! `--game` defaults to env `WTS_GAME`, else the Steam ATS folder. Positions
//! are `x,z` (height ignored) or `x,y,z`. The graph is cached under
//! `wts-nav` under the cache root (env `WTS_NAV_CACHE`), keyed by the game's archives.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_nav::query::{Hit, LanePoint, RouteScratch};
use wts_nav::{Graph, build, cache, kind, link, svg};

const DEFAULT_GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

fn take(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn has(args: &mut Vec<String>, flag: &str) -> bool {
    args.iter().position(|a| a == flag).map(|i| args.remove(i)).is_some()
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

/// `x,z` or `x,y,z`; the flag says whether a height was given.
fn position(text: &str) -> Result<([f64; 3], bool)> {
    let v: Vec<f64> = text.split(',').map(|p| p.trim().parse::<f64>()).collect::<Result<_, _>>().with_context(|| format!("position '{text}'"))?;
    match v[..] {
        [x, z] => Ok(([x, 0.0, z], false)),
        [x, y, z] => Ok(([x, y, z], true)),
        _ => bail!("position '{text}' is not x,z or x,y,z"),
    }
}

/// The graph for a game folder: from the cache, or built and then cached.
fn open(game: &Path, jobs: usize, force: bool) -> Result<(Graph, String)> {
    let path = cache::path_for(game)?;
    if !force && path.is_file() {
        let t = Instant::now();
        match cache::load(&path) {
            Ok(g) => return Ok((g, format!("loaded from {} in {:.0} ms", path.display(), ms(t)))),
            Err(e) => eprintln!("cache not usable, building again: {e:#}"),
        }
    }
    let t = Instant::now();
    let vfs = Vfs::open(game).with_context(|| game.display().to_string())?;
    let open_ms = ms(t);
    let jobs = Jobs::new(jobs);
    let g = build::build(&vfs, &jobs)?;
    jobs.shutdown();
    let build_ms = ms(t);
    cache::save(&g, &path)?;
    Ok((g, format!("built in {build_ms:.0} ms (archives opened in {open_ms:.0} ms), saved to {} in {:.0} ms more", path.display(), ms(t) - build_ms)))
}

fn hit(g: &Graph, text: &str) -> Result<Hit> {
    let (p, height) = position(text)?;
    // WTS_NAV_ANY: any lane, for a map whose route is not on its largest network (the test map loop).
    let need = if std::env::var_os("WTS_NAV_ANY").is_some() { 0 } else { wts_nav::eflag::MAIN };
    g.nearest_with(p, if height { 1.0 } else { 0.0 }, need).with_context(|| format!("no lane of the drivable network within 2 km of {text}"))
}

/// Times the per-tick queries on positions spread over the whole graph.
fn time_queries(g: &Graph) {
    let lanes: Vec<u32> = (0..g.edges.len() as u32).filter(|&e| g.edges[e as usize].kind < kind::FERRY).collect();
    if lanes.is_empty() {
        return;
    }
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let samples = 200_000;
    let queries: Vec<[f64; 3]> = (0..samples)
        .map(|_| {
            let e = lanes[(next() % lanes.len() as u64) as usize];
            let p = g.point(e, (next() % u64::from(g.edges[e as usize].point_count)) as usize);
            let jitter = |r: u64| (r % 6000) as f64 / 1000.0 - 3.0;
            [p[0] + jitter(next()), p[1], p[2] + jitter(next())]
        })
        .collect();
    let mut ns: Vec<u64> = Vec::with_capacity(samples);
    let mut found = 0usize;
    let mut far = 0.0f32;
    for q in &queries {
        let t = Instant::now();
        let h = std::hint::black_box(g.nearest(std::hint::black_box(*q), 1.0));
        ns.push(t.elapsed().as_nanos() as u64);
        if let Some(h) = h {
            found += 1;
            far = far.max(h.distance);
        }
    }
    let t = Instant::now();
    for q in &queries {
        std::hint::black_box(g.nearest(std::hint::black_box(*q), 1.0));
    }
    let batch = t.elapsed().as_nanos() as f64 / samples as f64;
    ns.sort_unstable();
    println!("nearest lane              median {} ns, 99th percentile {} ns, mean {batch:.0} ns over {samples} positions within 3 m of a lane ({found} found, farthest {far:.2} m)", ns[samples / 2], ns[samples * 99 / 100]);

    let mut out = [LanePoint::default(); 64];
    let mut points = 0usize;
    let t = Instant::now();
    for i in 0..samples {
        let e = lanes[(i * 7919) % lanes.len()];
        points += g.ahead(e, 0.0, 200.0, &mut |g, e| g.first_continuation(e), &mut out);
    }
    println!("next 200 m of lane        mean {:.0} ns, {:.1} points per call", t.elapsed().as_nanos() as f64 / samples as f64, points as f64 / samples as f64);
}

fn run() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let command = if args.is_empty() { String::new() } else { args.remove(0) };
    let game = PathBuf::from(take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| DEFAULT_GAME.into()));
    let jobs = take(&mut args, "--jobs").and_then(|j| j.parse().ok()).unwrap_or(0);
    wts_trace::init("main");
    match command.as_str() {
        "build" | "stats" => {
            let (g, how) = open(&game, jobs, command == "build" && has(&mut args, "--force"))?;
            println!("{how}");
            print!("{}", g.report);
            if command == "stats" {
                time_queries(&g);
            }
        }
        "route" => {
            let (g, how) = open(&game, jobs, false)?;
            println!("{how}");
            let from_text = take(&mut args, "--from").context("--from x,z")?;
            let to_text = take(&mut args, "--to").context("--to x,z")?;
            let runs: usize = take(&mut args, "--runs").and_then(|r| r.parse().ok()).unwrap_or(9);
            let (from, to) = (hit(&g, &from_text)?, hit(&g, &to_text)?);
            for (name, h) in [("from", &from), ("to  ", &to)] {
                println!("{name} lane {} at {:.1} m along it, {:.2} m from the position, x {:.1} z {:.1}", h.edge, h.s, h.distance, h.position[0], h.position[2]);
            }
            let mut scratch = if std::env::var_os("WTS_NAV_HIDDEN").is_some() { RouteScratch::allowing_hidden() } else { RouteScratch::default() };
            let mut path = Vec::new();
            let t = Instant::now();
            let mut found = g.route(from, to, &mut scratch, &mut path);
            let first_ms = ms(t);
            let (mut from, mut to) = (from, to);
            if found.is_none() {
                // The position may sit on a road's middle line: try the lanes beside.
                let with_beside = |h: Hit| std::iter::once(h).chain(g.beside(h, 0.0).into_iter().flatten()).collect::<Vec<Hit>>();
                'search: for f in with_beside(from) {
                    for t in with_beside(to) {
                        found = g.route(f, t, &mut scratch, &mut path);
                        if found.is_some() {
                            println!("no route between the nearest lanes; using lane {} -> lane {} beside them", f.edge, t.edge);
                            (from, to) = (f, t);
                            break 'search;
                        }
                    }
                }
            }
            let Some(info) = found else { bail!("no route: the two lanes are not connected in driving direction") };
            let mut times: Vec<f64> = (0..runs.max(1))
                .map(|_| {
                    let t = Instant::now();
                    std::hint::black_box(g.route(from, to, &mut scratch, &mut path));
                    ms(t)
                })
                .collect();
            times.sort_by(f64::total_cmp);
            let changes = path.windows(2).filter(|w| g.successors(w[0]).iter().any(|&v| link::edge(v) == w[1] && link::kind(v) != link::CONTINUE) && !g.successors(w[0]).iter().any(|&v| link::edge(v) == w[1] && link::kind(v) == link::CONTINUE)).count();
            println!("route length              {:.1} m ({:.3} km of map), {} lane edges, {changes} lane changes", info.length, info.length / 1000.0, path.len());
            println!("route search              {} edges expanded; first call {first_ms:.2} ms (scratch allocated), median of {} more {:.2} ms, slowest {:.2} ms", info.expanded, times.len(), times[times.len() / 2], times[times.len() - 1]);
            let mut links = 0;
            for &e in &path {
                let edge = &g.edges[e as usize];
                if edge.kind >= kind::FERRY {
                    links += 1;
                    println!("  {} link {} -> {} ({:.0} m)", if edge.kind == kind::TRAIN { "train" } else { "ferry" }, g.name(g.items[edge.item as usize].aux), g.name(u32::from(edge.def)), edge.length);
                }
            }
            if links == 0 {
                println!("  no ferry or train link on the route");
            }
            if has(&mut args, "--compare-nodes") {
                let vfs = Vfs::open(&game)?;
                let pool = Jobs::new(jobs);
                let (node_m, hops) = build::node_route(&vfs, &pool, [from.position[0], from.position[2]], [to.position[0], to.position[2]])?;
                pool.shutdown();
                println!("road-node route           {node_m:.1} m over {hops} node hops; lane route / node route = {:.4}", info.length / node_m);
            }
        }
        "svg" => {
            let (g, how) = open(&game, jobs, false)?;
            println!("{how}");
            let (center, _) = position(&take(&mut args, "--around").context("--around x,z")?)?;
            let radius: f64 = take(&mut args, "--radius").context("--radius R")?.parse()?;
            let out = PathBuf::from(take(&mut args, "--out").context("--out FILE")?);
            if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&out, svg::draw(&g, [center[0], center[2]], radius)).with_context(|| out.display().to_string())?;
            println!("wrote {}", out.display());
            if has(&mut args, "--list") {
                print!("{}", svg::listing(&g, [center[0], center[2]], radius));
            }
        }
        "gps" => gps_command(&game, jobs, &mut args)?,
        "probe" => {
            let vfs = Vfs::open(&game)?;
            let pool = Jobs::new(jobs);
            print!("{}", build::probe(&vfs, &pool)?);
            pool.shutdown();
        }
        "reach" => {
            // Where driving forward from the nearest lane (any lane) ends up.
            let (g, _) = open(&game, jobs, false)?;
            let (p, height) = position(&take(&mut args, "--from").context("--from x,z")?)?;
            let start = g.nearest(p, if height { 1.0 } else { 0.0 }).context("no lane near")?;
            let mut seen = vec![false; g.edges.len()];
            let mut queue = vec![start.edge];
            seen[start.edge as usize] = true;
            let (mut count, mut main) = (0usize, 0usize);
            let mut ends: Vec<(i64, u32)> = Vec::new();
            while let Some(e) = queue.pop() {
                count += 1;
                main += usize::from(g.edges[e as usize].flags & wts_nav::eflag::MAIN != 0);
                if !g.successors(e).iter().any(|&v| link::kind(v) == link::CONTINUE) {
                    let q = g.point(e, usize::from(g.edges[e as usize].point_count) - 1);
                    ends.push(((((q[0] - p[0]).powi(2) + (q[2] - p[2]).powi(2)).sqrt()) as i64, e));
                }
                for &v in g.successors(e) {
                    let t = link::edge(v);
                    if !seen[t as usize] {
                        seen[t as usize] = true;
                        queue.push(t);
                    }
                }
            }
            println!("from lane {}: {count} lanes reached, {main} of them on the drivable network, {} ends", start.edge, ends.len());
            ends.sort_unstable();
            for (d, e) in ends.iter().rev().take(12) {
                let q = g.point(*e, usize::from(g.edges[*e as usize].point_count) - 1);
                println!("  end of lane {e} at x,z {:.0},{:.0}, {d} m away", q[0], q[2]);
            }
        }
        "cities" => {
            let vfs = Vfs::open(&game)?;
            let pool = Jobs::new(jobs);
            for (name, p) in build::cities(&vfs, &pool, &take(&mut args, "--name").unwrap_or_default())? {
                println!("{name}  {:.1},{:.1},{:.1}", p[0], p[1], p[2]);
            }
            pool.shutdown();
        }
        "rails" => {
            // Rail lanes and prefab curves with a rail or train rule: totals by name, and those near x,z within r.
            let (g, _) = open(&game, jobs, false)?;
            let (p, _) = position(&take(&mut args, "--near").unwrap_or_else(|| "0,0".into()))?;
            let r: f64 = take(&mut args, "--r").and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let mut totals = std::collections::BTreeMap::<String, usize>::new();
            for (i, e) in g.edges.iter().enumerate() {
                let lane = if e.lane_type == u16::MAX { "" } else { g.name(u32::from(e.lane_type)) };
                let rule = if e.traffic_rule == u16::MAX { "" } else { g.name(u32::from(e.traffic_rule)) };
                if !(lane.contains("rail") || rule.contains("rail") || rule.contains("train")) {
                    continue;
                }
                *totals.entry(format!("kind {} lane {lane} rule {rule}", e.kind)).or_default() += 1;
                let (a, b) = (g.point(i as u32, 0), g.point(i as u32, usize::from(e.point_count) - 1));
                if r > 0.0 && (a[0] - p[0]).hypot(a[2] - p[2]) < r {
                    println!("edge {i} kind {} lane {lane} rule {rule} item {} len {:.1} from {:.1},{:.1},{:.1} to {:.1},{:.1},{:.1} succ {}", e.kind, e.item, e.length, a[0], a[1], a[2], b[0], b[1], b[2], g.successors(i as u32).len());
                }
            }
            for (k, n) in totals {
                println!("{n:6}  {k}");
            }
        }
        "cat" => {
            let vfs = Vfs::open(&game)?;
            let path = take(&mut args, "--path").context("--path FILE")?;
            print!("{}", String::from_utf8_lossy(&vfs.read(&path)?));
        }
        "ls" => {
            let vfs = Vfs::open(&game)?;
            let (files, dirs) = vfs.list(&take(&mut args, "--path").context("--path DIR")?);
            for d in dirs {
                println!("{d}/");
            }
            for f in files {
                println!("{f}");
            }
        }
        _ => {
            eprintln!("usage: wts-nav build|stats|route|svg|probe|cities|cat|ls --game DIR ... (see the crate docs)");
            std::process::exit(2);
        }
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

/// `wts-nav gps navtable --prefab TOKEN`: the prefab's nav-node table, parsed and raw.
fn gps_command(game: &Path, _jobs: usize, args: &mut Vec<String>) -> Result<()> {
    let what = if args.is_empty() { String::new() } else { args.remove(0) };
    let vfs = Vfs::open(game)?;
    match what.as_str() {
        "navtable" => {
            let token = take(args, "--prefab").context("--prefab TOKEN")?;
            let defs = wts_formats::defs::definitions(&vfs, "def/world", "prefab");
            let path = defs.get(&token).and_then(|u| u.get("prefab_desc")).context("no such prefab")?.trim().trim_matches('"').to_string();
            let bytes = vfs.read(&path)?;
            let desc = wts_formats::ppd::parse(&bytes).map_err(|e| anyhow::anyhow!("{e:?}"))?;
            let extras = wts_formats::ppd::curve_extras(&bytes).map_err(|e| anyhow::anyhow!("{e:?}"))?;
            println!("{path}: {} nodes, {} curves, header {:?}", desc.nodes.len(), desc.curves.len(), wts_nav::gps::ppdnav::header(&bytes));
            for (i, n) in desc.nodes.iter().enumerate() {
                println!("node {i} pos {:?} dir {:?} in {:?} out {:?}", n.position, n.direction, n.input_lanes, n.output_lanes);
            }
            for (i, c) in desc.curves.iter().enumerate() {
                let x = &extras[i];
                println!("curve {i} flags {:#x} leads {:#x} start {:?} end {:?} len {} next {:?} prev {:?} sem {} rule '{}' navidx {}", c.flags, x.leads_to_nodes, c.start, c.end, c.length, c.next, c.previous, x.semaphore_id, x.traffic_rule, x.nav_node_index);
            }
            let (n, _) = wts_nav::gps::ppdnav::header(&bytes).context("header")?;
            for i in 0..n {
                let r = wts_nav::gps::ppdnav::record(&bytes, i).context("record")?;
                println!("nav {i} {:?}", wts_nav::gps::ppdnav::parse_record(r));
                let hex: Vec<String> = r.iter().map(|b| format!("{b:02x}")).collect();
                println!("  raw {}", hex.join(""));
            }
        }
        "item" => {
            let pool = Jobs::new(_jobs);
            let u = u64::from_str_radix(take(args, "--uid").context("--uid")?.trim_start_matches("0x"), 16)?;
            print!("{}", wts_nav::gps::graph::describe_item(&vfs, &pool, u)?);
            pool.shutdown();
        }
        "compare" | "node" | "route" | "km" => {
            let pool = Jobs::new(_jobs);
            let t = Instant::now();
            let g = wts_nav::gps::GpsGraph::build(&vfs, &pool)?;
            pool.shutdown();
            println!("gps graph: {} nodes ({} map), {} states, {} edges, {} items, built in {:.0} ms, {:.1} MB, {} item ends on no node side", g.nodes.len(), g.map_nodes, g.states(), g.edges.len(), g.items.len(), ms(t), g.bytes() as f64 / 1e6, g.side_misses);
            let uid = |s: &str| u64::from_str_radix(s.trim_start_matches("0x"), 16).context("uid");
            match what.as_str() {
                "compare" => {
                    let log = PathBuf::from(take(args, "--log").context("--log FILE")?);
                    let examples = take(args, "--examples").and_then(|v| v.parse().ok()).unwrap_or(5);
                    let t = Instant::now();
                    let dump = wts_nav::gps::check::parse_navgen(&log)?;
                    println!("{} dump connections read in {:.0} ms", dump.len(), ms(t));
                    print!("{}", wts_nav::gps::check::compare(&g, &dump, examples).text);
                }
                "node" => {
                    let u = uid(&take(args, "--uid").context("--uid X")?)?;
                    let v = take(args, "--vnode").and_then(|v| v.parse().ok()).unwrap_or(u16::MAX);
                    let n = g.find_node(u, v).context("no such node")?;
                    println!("{:?}", g.nodes[n as usize]);
                    for s in wts_nav::gps::GpsGraph::states_of(n) {
                        for e in g.edges_from(s) {
                            let to = g.node_uid(wts_nav::gps::GpsGraph::node_of(e.to));
                            println!("  state {s} → {:#x}/{} ({}) item {:#x} {:?}", to.0, to.1, e.to, g.item_uid(e.item), e);
                        }
                    }
                }
                "route" => {
                    let a = g.find_node(uid(&take(args, "--from").context("--from")?)?, u16::MAX).context("from")?;
                    let b = g.find_node(uid(&take(args, "--to").context("--to")?)?, u16::MAX).context("to")?;
                    let mut sc = wts_nav::gps::SearchScratch::new(g.states());
                    let t = Instant::now();
                    let p = g.search(&wts_nav::gps::GpsGraph::states_of(a), &wts_nav::gps::GpsGraph::states_of(b), &mut sc).context("no route")?;
                    println!("route: {} edges, cost {:.3}, pops {}, distance {:.3}, time {:.3}, {:.1} ms", p.edges.len(), p.cost, p.pops, p.distance(), p.time(), ms(t));
                    if has(args, "--list") {
                        for (i, e) in p.edges.iter().enumerate() {
                            let (f, to) = (g.node_uid(e.from >> 1), g.node_uid(e.to >> 1));
                            println!("{}\t{:#x}/{}\t{:#x}/{}\t{:#x}\t{}\t{:.6}\t{:.6}\t{:.4}\t{:.4}\t{:.4}\t{:#x}", i + 1, f.0, f.1, to.0, to.1, g.item_uid(e.item), e.kind, e.l, e.cost, e.s, e.dist, e.time, e.flags);
                        }
                    }
                }
                _ => {
                    let a = g.find_node(uid(&take(args, "--from").context("--from")?)?, u16::MAX).context("from")?;
                    let b = g.find_node(uid(&take(args, "--to").context("--to")?)?, u16::MAX).context("to")?;
                    // The flood of 9 on the unreduced graph (the reduction needs every company's node: see wts-freight market_km).
                    let fg = wts_nav::gps::navcache::flood_graph(&g, &[]);
                    let d = wts_nav::gps::navcache::flood(&fg, a, &[b], &mut wts_nav::gps::navcache::Scratch::default());
                    println!("flood km: {d:?}");
                }
            }
        }
        _ => bail!("usage: wts-nav gps navtable --prefab TOKEN | compare --log FILE | node --uid X [--vnode N] | route --from X --to Y [--list] | km --from X --to Y"),
    }
    Ok(())
}
