//! `ots probe route-signs N`: every Sign item a driver passes on the route of job `N`
//! (`ots jobs --city barstow --seed 1`), with what of it draws, and camera spots on the route
//! for the side-by-side pictures (docs/signs.md, "Signs on the job routes").

use anyhow::{Context, Result};
use glam::{DQuat, DVec3};
use wts_formats::map::ItemData;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_world::map::{self, MapIndex};

use crate::{Common, take};

/// Metres between route points.
const STEP: f64 = 5.0;

pub fn probe(c: &Common, args: &[String]) -> Result<()> {
    let mut args = args.to_vec();
    let city = take(&mut args, "--city").unwrap_or_else(|| "barstow".into());
    let seed: u64 = take(&mut args, "--seed").map(|s| s.parse()).transpose().context("--seed")?.unwrap_or(1);
    let reach: f64 = take(&mut args, "--r").map(|s| s.parse()).transpose().context("--r")?.unwrap_or(40.0);
    let back: f64 = take(&mut args, "--back").map(|s| s.parse()).transpose().context("--back")?.unwrap_or(30.0);
    let gap: f64 = take(&mut args, "--gap").map(|s| s.parse()).transpose().context("--gap")?.unwrap_or(20.0);
    let spots = take(&mut args, "--spots");
    let n: usize = args.first().context("route-signs N [--city C] [--seed S] [--r M] [--back M] [--gap M] [--spots FILE]")?.parse().context("N")?;
    let route = crate::fly::play::freight::route_points(c, &city, seed, n, STEP)?;
    anyhow::ensure!(route.len() > 2, "the route has no length");
    let (lo, hi) = route.iter().fold(([f64::MAX; 2], [f64::MIN; 2]), |(lo, hi), p| ([lo[0].min(p[0]), lo[1].min(p[2])], [hi[0].max(p[0]), hi[1].max(p[2])]));
    let vfs = Vfs::open(&c.game)?;
    let jobs = Jobs::new(c.jobs);
    let index = MapIndex::open(&vfs, &c.map);
    let defs = wts_formats::defs::WorldDefs::load(&vfs);
    let loaded = map::load(&vfs, &jobs, &c.map, &index.sectors_in([lo[0] - reach, lo[1] - reach, hi[0] + reach, hi[1] + reach]))?;
    // (route point, metres off the route, faces the driver, whole, line)
    let mut rows: Vec<(usize, f64, bool, bool, String)> = Vec::new();
    for item in &loaded.items {
        let ItemData::Sign(s) = &item.data else { continue };
        let (Some(p), Some(node)) = (loaded.node_pos(s.node_uid), loaded.node(s.node_uid)) else { continue };
        let Some((i, off)) = route.iter().enumerate().map(|(i, r)| (i, (r[0] - p[0]).hypot(r[2] - p[2]))).min_by(|a, b| a.1.total_cmp(&b.1)) else { continue };
        if off > reach {
            continue;
        }
        let q = DQuat::from_xyzw(f64::from(node.rotation[1]), f64::from(node.rotation[2]), f64::from(node.rotation[3]), f64::from(node.rotation[0])).normalize();
        let front = q * DVec3::Z;
        let (a, b) = (route[i.saturating_sub(1)], route[(i + 1).min(route.len() - 1)]);
        let dir = DVec3::new(b[0] - a[0], 0.0, b[2] - a[2]).normalize_or_zero();
        let faces = front.dot(dir) < -0.3;
        let model = s.model.to_string();
        let pmd = defs.signs.get(&model).and_then(|u| u.get("model_desc")).filter(|p| vfs.contains(p.trim_start_matches('/')));
        let (whole, what) = match pmd {
            None => (false, "model not found".to_string()),
            Some(pmd) => {
                let res = wts_world::signs::resolve(&vfs, s, pmd);
                let whole = res.drawn == res.wanted && res.problems.iter().all(|p| p.contains(" has no area "));
                (whole, format!("{} of {} items{}", res.drawn, res.wanted, res.problems.iter().map(|p| format!("; {p}")).collect::<String>()))
            }
        };
        rows.push((i, off, faces, whole, format!("{model} {} at {:.1} {:.1} {:.1}: {what}", s.override_template.to_string_lossy(), p[0], p[1], p[2])));
    }
    rows.sort_by_key(|a| a.0);
    for (i, off, faces, whole, line) in &rows {
        println!("{:6.0} m, {off:4.1} m off, {} {} {line}", *i as f64 * STEP, if *faces { "faces " } else { "behind" }, if *whole { "full   " } else { "partial" });
    }
    let facing = rows.iter().filter(|r| r.2).count();
    println!("job {n}: route {:.0} m, {} sign items within {reach} m, {facing} face the driver, {} not whole", route.len() as f64 * STEP, rows.len(), rows.iter().filter(|r| !r.3).count());
    if let Some(path) = spots {
        // One truck pose `back` metres before each sign that faces the driver; poses         // than `--gap` metres to the one before are left out (the earlier picture shows that sign too).
        let mut at: Vec<usize> = Vec::new();
        for r in rows.iter().filter(|r| r.2) {
            let i = r.0.saturating_sub((back / STEP) as usize).max(1);
            if at.last().is_none_or(|l| (i - l) as f64 * STEP >= gap) {
                at.push(i);
            }
        }
        let head = std::fs::read_to_string("bench/sign-spots3.json").context("bench/sign-spots3.json (its header is reused)")?;
        let head = head.split("\"spots\": [").next().context("spots header")?;
        let list: Vec<String> = at
            .iter()
            .map(|&i| {
                let (a, b, p) = (route[i - 1], route[(i + 1).min(route.len() - 1)], route[i]);
                let d = DVec3::new(b[0] - a[0], 0.0, b[2] - a[2]).normalize_or_zero();
                format!(
                    "    {{ \"id\": \"j{n}_{:04}\", \"name\": \"Barstow job {n}: route at {} m\", \"kind\": \"sign\", \"pos\": [{:.1}, {:.1}, {:.1}], \"forward\": [{:.3}, {:.3}],\n      \"regions\": {{ \"sky\": [], \"road\": [], \"terrain\": [], \"vegetation\": [], \"buildings\": [] }} }}",
                    (i as f64 * STEP) as u32,
                    (i as f64 * STEP) as u32,
                    p[0],
                    p[1],
                    p[2],
                    d.x,
                    d.z
                )
            })
            .collect();
        std::fs::write(&path, format!("{head}\"spots\": [\n{}\n  ]\n}}\n", list.join(",\n")))?;
        println!("{} spots written to {path}", at.len());
    }
    jobs.shutdown();
    Ok(())
}
