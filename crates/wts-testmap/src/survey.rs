//! `wts-testmap survey`: where the stock map has steep roads, for choosing the grade piece.

use crate::SECTOR;
use anyhow::Result;
use rw_scsmap::files::Sector;
use rw_scsmap::items::ItemData;
use std::collections::HashMap;
use wts_formats::vfs::Vfs;

struct Row {
    stem: String,
    steep_m: f64,
    climb_m: f64,
    road_m: f64,
    prefabs: usize,
    signs: usize,
    fuel: usize,
}

fn row(vfs: &Vfs, map: &str, file: &str) -> Option<Row> {
    let stem = file.strip_suffix(".base")?;
    let s = Sector::parse(&vfs.read(&format!("map/{map}/{file}")).ok()?).ok()?;
    let pos: HashMap<u64, [f64; 3]> =
        s.nodes.iter().map(|n| (n.uid, [n.position[0].to_f64(), n.position[1].to_f64(), n.position[2].to_f64()])).collect();
    let mut r = Row { stem: stem.to_string(), steep_m: 0.0, climb_m: 0.0, road_m: 0.0, prefabs: 0, signs: 0, fuel: 0 };
    for i in &s.items {
        match &i.data {
            ItemData::Road(road) => {
                let (Some(a), Some(b)) = (pos.get(&road.node0_uid), pos.get(&road.node1_uid)) else { continue };
                let run = (b[0] - a[0]).hypot(b[2] - a[2]);
                if !(1.0..=SECTOR).contains(&run) {
                    continue;
                }
                r.road_m += run;
                let rise = (b[1] - a[1]).abs();
                if rise / run > 0.05 {
                    r.steep_m += run;
                    r.climb_m += rise;
                }
            }
            ItemData::Prefab(_) => r.prefabs += 1,
            ItemData::Sign(_) => r.signs += 1,
            ItemData::FuelPump(_) => r.fuel += 1,
            _ => {}
        }
    }
    Some(r)
}

pub fn survey(vfs: &Vfs, map: &str, top: usize, by_fuel: bool) -> Result<()> {
    let (files, _) = vfs.list(&format!("map/{map}"));
    let files: Vec<&String> = files.iter().filter(|f| f.ends_with(".base")).collect();
    let threads = std::thread::available_parallelism().map_or(8, |n| n.get());
    let mut rows: Vec<Row> = std::thread::scope(|sc| {
        let handles: Vec<_> = files
            .chunks(files.len().div_ceil(threads).max(1))
            .map(|chunk| sc.spawn(move || chunk.iter().filter_map(|f| row(vfs, map, f)).collect::<Vec<_>>()))
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    rows.sort_by(|a, b| b.steep_m.total_cmp(&a.steep_m));
    if by_fuel {
        // Truck stops outside towns: sectors with fuel pumps, fewest prefabs first.
        rows.retain(|r| r.fuel > 0);
        rows.sort_by_key(|r| r.prefabs);
    }
    println!("sector,road_m_over_5pct,climb_m,road_m,prefabs,signs,fuel_pumps");
    for r in rows.iter().take(top) {
        println!("{},{:.0},{:.0},{:.0},{},{},{}", r.stem, r.steep_m, r.climb_m, r.road_m, r.prefabs, r.signs, r.fuel);
    }
    Ok(())
}

/// `wts-testmap where X Z`: how one stock sector's items and nodes sit relative to its square
/// (which rule puts an item in a sector file).
pub fn where_rule(vfs: &Vfs, map: &str, x: i32, z: i32) -> Result<()> {
    let read = |x: i32, z: i32, ext: &str| -> Option<Sector> {
        Sector::parse(&vfs.read(&format!("map/{map}/sec{x:+05}{z:+05}.{ext}")).ok()?).ok()
    };
    let inside = |p: [f64; 2]| (p[0] / SECTOR).floor() as i32 == x && (p[1] / SECTOR).floor() as i32 == z;
    if let Ok(b) = vfs.read(&format!("map/{map}/sec{x:+05}{z:+05}.desc"))
        && let Ok(d) = rw_scsmap::files::Desc::parse(&b) {
            println!("desc: {d:?}");
        }
    for ext in ["base", "aux", "snd"] {
        let Some(s) = read(x, z, ext) else { continue };
        let pos: HashMap<u64, [f64; 2]> = s.nodes.iter().map(|n| (n.uid, [n.position[0].to_f64(), n.position[2].to_f64()])).collect();
        let nodes_in = pos.values().filter(|p| inside(**p)).count();
        let (mut first_in, mut centre_in, mut any_missing, mut all_in) = (0, 0, 0, 0);
        for i in &s.items {
            let uids = i.data.node_uids();
            if uids.iter().any(|u| *u != 0 && !pos.contains_key(u)) {
                any_missing += 1;
            }
            if uids.first().and_then(|u| pos.get(u)).is_some_and(|p| inside(*p)) {
                first_in += 1;
            }
            if uids.iter().all(|u| pos.get(u).is_none_or(|p| inside(*p))) {
                all_in += 1;
            }
            let k = &i.header.kdop;
            if inside([f64::from(k.minimums[0] + k.maximums[0]) / 2.0, f64::from(k.minimums[2] + k.maximums[2]) / 2.0]) {
                centre_in += 1;
            }
        }
        let mut dup = 0;
        for (nx, nz) in [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)] {
            if let Some(o) = read(nx, nz, ext) {
                dup += o.nodes.iter().filter(|n| pos.contains_key(&n.uid)).count();
            }
        }
        println!(
            "{ext}: items {} (first node inside {first_in}, all nodes inside {all_in}, box centre inside {centre_in}, a node not in this file {any_missing}) | nodes {} (inside {nodes_in}, also in a neighbour file {dup})",
            s.items.len(),
            s.nodes.len()
        );
    }
    Ok(())
}

/// The `.desc` of a written sector: the stock one's settings on the new square.
/// Stock bounds reach past the square by the size of the items on its edge (`wts-testmap where`
/// prints one); 1500 m is used here.
pub fn desc_for(stock: &rw_scsmap::files::Desc, x: i32, z: i32) -> rw_scsmap::files::Desc {
    let to = |v: f64| rw_scsmap::primitives::Coord::from_f64(v).unwrap_or_default();
    let mut d = stock.clone();
    d.min_boundary = [to(f64::from(x) * SECTOR - 1500.0), to(f64::from(z) * SECTOR - 1500.0)];
    d.max_boundary = [to(f64::from(x + 1) * SECTOR + 1500.0), to(f64::from(z + 1) * SECTOR + 1500.0)];
    d
}

/// Prints the painted grid and the moved vertices of every terrain item whose first node is
/// within `r` metres of `x`, `z` on the stock map: what to look at when a strip of ground is
/// drawn where the game shows none.
pub fn quads(vfs: &Vfs, map: &str, x: f64, z: f64, r: f64) -> Result<()> {
    let (sx, sz) = ((x / SECTOR).floor() as i32, (z / SECTOR).floor() as i32);
    for ext in ["base", "aux"] {
        let Some(s) = vfs.read(&format!("map/{map}/sec{sx:+05}{sz:+05}.{ext}")).ok().and_then(|b| Sector::parse(&b).ok()) else { continue };
        let pos: HashMap<u64, [f64; 3]> = s.nodes.iter().map(|n| (n.uid, crate::node_pos(n))).collect();
        if ext == "base" {
            let kinds = crate::data_kinds(&s);
            let data: HashMap<u64, rw_scsmap::files::DataPayload> = vfs
                .read(&format!("map/{map}/sec{sx:+05}{sz:+05}.data"))
                .ok()
                .and_then(|b| rw_scsmap::files::DataFile::parse(&b, &kinds).ok())
                .map(|d| d.entries.into_iter().collect())
                .unwrap_or_default();
            for i in &s.items {
                let rw_scsmap::items::ItemData::Road(road) = &i.data else { continue };
                let (Some(a), Some(b)) = (pos.get(&road.node0_uid), pos.get(&road.node1_uid)) else { continue };
                if (a[0] - x).hypot(a[2] - z) > r && (b[0] - x).hypot(b[2] - z) > r {
                    continue;
                }
                println!("road {:x} look {}: {:.1} {:.1} {:.1} to {:.1} {:.1} {:.1}, length {:.1}, flags {:#x}", i.header.uid, road.road_look, a[0], a[1], a[2], b[0], b[1], b[2], road.length, road.road_flags);
                println!("  profiles: right {} x{}, left {} x{}; road heights right {:?} left {:?}", road.right_profile, road.right_profile_coef, road.left_profile, road.left_profile_coef, road.right_road_height, road.left_road_height);
                let Some(rw_scsmap::files::DataPayload::Road(d)) = data.get(&i.header.uid) else { continue };
                for (name, side) in [("right", &d.right), ("left", &d.left)] {
                    let q = &side.terrain;
                    println!("  {name}: size {:?}, grid {} across x {} along, materials {:?}", side.terrain_size, q.size_x, q.size_y, q.materials.iter().map(|m| m.material.to_string()).collect::<Vec<_>>());
                    for (row, vals) in q.quads.chunks(usize::from(q.size_x).max(1)).enumerate() {
                        println!("    along {row}: {}", vals.iter().map(|v| format!("{v:x}")).collect::<Vec<_>>().join(" "));
                    }
                    for o in &q.offsets {
                        println!("    moved along {} across {}: {:.1} {:.1} {:.1} from the first node", o.x, o.y, o.value.x, o.value.y, o.value.z);
                    }
                }
            }
        }
        for i in &s.items {
            let rw_scsmap::items::ItemData::Terrain(t) = &i.data else { continue };
            let (Some(a), Some(b)) = (pos.get(&t.node0_uid), pos.get(&t.node1_uid)) else { continue };
            if (a[0] - x).hypot(a[2] - z) > r {
                continue;
            }
            println!("terrain {:x}: {:.1} {:.1} {:.1} to {:.1} {:.1} {:.1}, length {:.1}", i.header.uid, a[0], a[1], a[2], b[0], b[1], b[2], t.length);
            for (name, side, q) in [("right", &t.right, &t.right_terrain), ("left", &t.left, &t.left_terrain)] {
                println!(
                    "  {name}: size {:?} profile {} x{} (before it {} x{}), grid {} across x {} along, materials {:?}",
                    side.terrain_size, side.profile, side.profile_coef, side.previous_profile, side.previous_profile_coef, q.size_x, q.size_y, q.materials.iter().map(|m| m.material.to_string()).collect::<Vec<_>>()
                );
                for (row, vals) in q.quads.chunks(usize::from(q.size_x).max(1)).enumerate() {
                    println!("    row {row}: {}", vals.iter().map(|v| format!("{v:08x}")).collect::<Vec<_>>().join(" "));
                }
                for o in &q.offsets {
                    println!("    moved along {} across {}: {:.1} {:.1} {:.1} from the first node", o.x, o.y, o.value.x, o.value.y, o.value.z);
                }
            }
        }
    }
    Ok(())
}
