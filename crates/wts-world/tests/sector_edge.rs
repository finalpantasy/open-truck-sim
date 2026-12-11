//! Two neighboring sectors built separately must give, along their shared
//! edge, exactly what the old whole-area build gives: every vertex and every
//! placed object once (no seam, no duplicate).
//!
//! Reads the local game install (`WTS_GAME`, else the default Steam path),
//! the cooked store (`WTS_COOK`, else `A:/dev/cache/wts-cook`) and the gate
//! route; skipped with a message when the game or the store is not there.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::DVec3;
use wts_bench::route::Route;
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::map::{self, MapIndex};
use wts_world::{Area, SectorBuilder, SectorPackage};

const DEFAULT_GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
/// Radius of the whole-area build around the crossing, metres. It builds an item when its anchor is inside,
/// and a flat ground sheet near the window is anchored 1,000 m out, so 900 m left one of its corners out.
const RADIUS: f64 = 1400.0;
/// The compared window: this far along the edge each way from the crossing, and this far across it.
const ALONG: f64 = 450.0;
const ACROSS: f64 = 80.0;
/// Two positions this close are the same vertex (sector-local `f32` at 4 km has 0.25 mm steps).
const TOLERANCE: f64 = 0.002;

/// Points in buckets of 1 cm, each usable once.
#[derive(Default)]
struct Bag(HashMap<(i64, i64, i64), Vec<DVec3>>);

impl Bag {
    fn cell(p: DVec3) -> (i64, i64, i64) {
        ((p.x * 100.0).floor() as i64, (p.y * 100.0).floor() as i64, (p.z * 100.0).floor() as i64)
    }
    fn of(points: &[DVec3]) -> Self {
        let mut b = Bag::default();
        for p in points {
            b.0.entry(Self::cell(*p)).or_default().push(*p);
        }
        b
    }
    /// Removes one point within `tolerance` of `p`.
    fn take(&mut self, p: DVec3, tolerance: f64) -> bool {
        let (cx, cy, cz) = Self::cell(p);
        for x in cx - 1..=cx + 1 {
            for y in cy - 1..=cy + 1 {
                for z in cz - 1..=cz + 1 {
                    if let Some(v) = self.0.get_mut(&(x, y, z)) {
                        if let Some(i) = v.iter().position(|q| q.distance(p) <= tolerance) {
                            v.swap_remove(i);
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
}

/// A box on the ground around the crossing, `grow` metres larger each way.
#[derive(Clone, Copy)]
struct Window {
    center: DVec3,
    /// Half sizes on X and Z.
    half: [f64; 2],
}

impl Window {
    fn holds(&self, p: DVec3, grow: f64) -> bool {
        (p.x - self.center.x).abs() <= self.half[0] + grow && (p.z - self.center.z).abs() <= self.half[1] + grow
    }
}

/// Every point of `a` inside the window must be in `b` (searched in a window 1 m larger), once.
fn unmatched(a: &[DVec3], b: &[DVec3], w: Window) -> (usize, usize) {
    let near: Vec<DVec3> = b.iter().copied().filter(|p| w.holds(*p, 1.0)).collect();
    let inside: Vec<DVec3> = a.iter().copied().filter(|p| w.holds(*p, 0.0)).collect();
    let mut bag = Bag::of(&b.iter().copied().filter(|p| w.holds(*p, 1.0)).collect::<Vec<_>>());
    // Exact partners first, so that two vertices a millimetre apart cannot take each other's partner.
    let rest: Vec<DVec3> = inside.iter().copied().filter(|p| !bag.take(*p, TOLERANCE / 20.0)).collect();
    let lost: Vec<DVec3> = rest.iter().copied().filter(|p| !bag.take(*p, TOLERANCE)).collect();
    for p in lost.iter().take(8) {
        let d = near.iter().map(|q| q.distance(*p)).fold(f64::INFINITY, f64::min);
        println!("  unmatched {:.4} {:.4} {:.4}: nearest in the other build {d:.4} m away", p.x, p.y, p.z);
    }
    (lost.len(), inside.len())
}

fn package_points(p: &SectorPackage) -> (Vec<DVec3>, Vec<DVec3>, usize) {
    // Placed objects are the instances that draw a model. The anchors of generated meshes are not
    // objects: a mesh grid cell on the edge has one anchor per sector, each with that sector's part.
    let placed: std::collections::BTreeSet<u32> = p.draws.iter().filter(|d| p.generated_index(d.mesh).is_none()).map(|d| d.instance).collect();
    let instances: Vec<DVec3> = placed.iter().map(|i| p.world(&p.instances[*i as usize])).collect();
    let mut vertices = Vec::new();
    let mut crossing = 0;
    let mut seen = std::collections::HashSet::new();
    let (x0, z0) = (p.origin[0], p.origin[2]);
    let mut mesh = wts_cook::CookedMesh::default();
    for d in &p.draws {
        let Some(gi) = p.generated_index(d.mesh) else { continue };
        if !seen.insert((d.mesh, d.instance)) {
            continue;
        }
        p.decode_mesh(gi, &mut mesh);
        let at = p.world(&p.instances[d.instance as usize]);
        let first = vertices.len();
        vertices.extend(mesh.vertices.iter().map(|v| at + DVec3::new(f64::from(v.pos[0]), f64::from(v.pos[1]), f64::from(v.pos[2]))));
        let inside = |q: &DVec3| q.x >= x0 && q.x < x0 + 4000.0 && q.z >= z0 && q.z < z0 + 4000.0;
        let n_in = vertices[first..].iter().filter(|q| inside(q)).count();
        if n_in > 0 && n_in < vertices.len() - first {
            crossing += 1;
        }
    }
    (instances, vertices, crossing)
}

#[test]
fn neighbors_match_the_whole_area_build_along_their_edge() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| DEFAULT_GAME.into());
    let cook = PathBuf::from(std::env::var("WTS_COOK").unwrap_or_else(|_| wts_cook::all::cache_dir().display().to_string())).join("index.wtsi");
    if !Path::new(&game).is_dir() || !cook.is_file() {
        eprintln!("skipped: needs the game at {game} and the cooked store at {}", cook.display());
        return;
    }
    wts_trace::init("test");
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let route = Route::load(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bench/route-ats-gate.json")).expect("gate route");
    // Where the route (which follows roads) first crosses from one sector into a side neighbor.
    let sector = |p: &[f64; 3]| SectorId::new((p[0] / 4000.0).floor() as i32, (p[2] / 4000.0).floor() as i32);
    let (a, b, center) = route
        .points
        .windows(2)
        .find_map(|w| {
            let (a, b) = (sector(&w[0]), sector(&w[1]));
            ((a.x - b.x).abs() + (a.z - b.z).abs() == 1).then(|| (a, b, (DVec3::from(w[0]) + DVec3::from(w[1])) * 0.5))
        })
        .expect("the route crosses a sector edge");
    // The window is long along the shared edge and thin across it.
    let half = if a.x != b.x { [ACROSS, ALONG] } else { [ALONG, ACROSS] };
    let window = Window { center, half };

    let vfs = Arc::new(Vfs::open(game.as_ref()).expect("game archives"));
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);

    // The old way: one area around the crossing, on this thread.
    let index = MapIndex::open(&vfs, &route.map);
    let area = Area { center: center.to_array(), radius: RADIUS };
    let m = RADIUS + 200.0;
    let sectors = index.sectors_in([center.x - m, center.z - m, center.x + m, center.z + m]);
    let loaded = map::load(&vfs, &jobs, &route.map, &sectors).expect("sectors load");
    let cache = wts_cook::Cache::new(&tmp.join("cook")).expect("cook cache");
    // No plant limit: the plain build stops at 20,000 plants, which this area passes.
    let scene = wts_world::build::build_with_plant_cap(&vfs, &jobs, &cache, &defs, &loaded, area, usize::MAX);
    println!("whole-area build: {} plants, {} models", scene.stats.vegetation, scene.stats.models);
    let placed: std::collections::BTreeSet<u32> = scene.draws.iter().filter(|d| d.mesh < scene.first_generated_mesh).map(|d| d.instance).collect();
    let old_instances: Vec<DVec3> = placed.iter().map(|i| DVec3::from(scene.instances[*i as usize].position)).collect();

    // The new way: each sector on its own, as background jobs would.
    let _ = std::fs::remove_dir_all(tmp.join("sectors"));
    let builder = SectorBuilder::new(vfs.clone(), defs.clone(), &cook, &jobs, &route.map, &tmp.join("sectors")).expect("builder");
    let (pa, pb) = (builder.build_cold(a).expect("sector a"), builder.build_cold(b).expect("sector b"));

    // Grass tufts are not part of the comparison (detail.rs): the whole-area build grows them as
    // one generated mesh around its centre, a sector only lists its plants and the app draws the
    // ones near the camera. The whole-area tuft mesh is the generated mesh whose draws all use
    // tuft materials; the sectors name those materials through their own ring at the crossing.
    let sets: Vec<(DVec3, &wts_world::detail::DetailSet)> = [&pa, &pb].iter().map(|p| (DVec3::from(p.origin), &p.detail)).collect();
    let (_, tuft_materials, tufts) = wts_world::detail::ring(&sets, center).expect("the sectors list no small plants at the crossing");
    let tuft_materials: std::collections::HashSet<&str> = tuft_materials.iter().map(String::as_str).collect();
    // A generated mesh is the tuft mesh when nearly all of its draws use tuft materials: the sectors' ring at the crossing
    // does not name every tuft material of the whole area (road roll moved a strip and added one more).
    let mut tuft_draws: HashMap<u32, (usize, usize)> = HashMap::new();
    for d in scene.draws.iter().filter(|d| d.mesh >= scene.first_generated_mesh) {
        let e = tuft_draws.entry(d.mesh).or_default();
        e.0 += 1;
        e.1 += usize::from(tuft_materials.contains(scene.materials[d.material as usize].as_str()));
    }
    let tuft_mesh: HashMap<u32, bool> = tuft_draws.into_iter().map(|(m, (all, tuft))| (m, tuft * 10 >= all * 9)).collect();
    let skipped: usize = tuft_mesh.iter().filter(|(_, t)| **t).map(|(m, _)| scene.meshes[*m as usize].vertices.len()).sum();
    println!("small plants: {tufts} in the sectors' ring at the crossing; {skipped} whole-area tuft vertices left out of the comparison");
    assert!(skipped > 0, "the whole-area build grew no tufts here: the rule above would hide nothing and should go");

    let mut old_vertices = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for d in scene.draws.iter().filter(|d| d.mesh >= scene.first_generated_mesh && !tuft_mesh[&d.mesh]) {
        if seen.insert((d.mesh, d.instance)) {
            let at = DVec3::from(scene.instances[d.instance as usize].position);
            old_vertices.extend(scene.meshes[d.mesh as usize].vertices.iter().map(|v| at + DVec3::new(f64::from(v.pos[0]), f64::from(v.pos[1]), f64::from(v.pos[2]))));
        }
    }

    let (mut new_instances, mut new_vertices, mut crossing) = package_points(&pa);
    let (i, v, c) = package_points(&pb);
    new_instances.extend(i);
    new_vertices.extend(v);
    crossing += c;

    let (v_missing, v_old) = unmatched(&old_vertices, &new_vertices, window);
    let (v_extra, v_new) = unmatched(&new_vertices, &old_vertices, window);
    let (i_missing, i_old) = unmatched(&old_instances, &new_instances, window);
    let (i_extra, i_new) = unmatched(&new_instances, &old_instances, window);
    println!(
        "sectors ({}, {}) and ({}, {}), crossing at {:.1} {:.1}; window {:.0} x {:.0} m",
        a.x, a.z, b.x, b.z, center.x, center.z, half[0] * 2.0, half[1] * 2.0
    );
    println!("generated meshes that cross a sector edge: {crossing}");
    println!("generated vertices in the window: whole-area {v_old}, per-sector {v_new}; missing {v_missing}, extra {v_extra}");
    println!("placed objects in the window:     whole-area {i_old}, per-sector {i_new}; missing {i_missing}, extra {i_extra}");
    assert!(crossing > 0, "no generated mesh crosses a sector edge: the test would prove nothing");
    assert!(v_old > 1000, "only {v_old} vertices in the window");
    assert_eq!((v_missing, v_extra), (0, 0), "vertices differ along the shared edge");
    assert_eq!((i_missing, i_extra), (0, 0), "placed objects differ along the shared edge");

    // No absolute position in the package: everything is within reach of its sector.
    for p in [&pa, &pb] {
        for i in &p.instances {
            assert!(i.local.iter().all(|c| c.abs() < 8000.0), "instance {i:?} is not sector-local");
        }
        let mut m = wts_cook::CookedMesh::default();
        for mi in 0..p.mesh_count() {
            p.decode_mesh(mi, &mut m);
            assert!(m.vertices.iter().all(|v| v.pos.iter().all(|c| c.abs() < 4000.0) && v.uv.iter().all(|c| c.abs() < 1000.0)), "a generated vertex is not local");
        }
    }

    // The disk cache: the second visit only reads, and reads the same package.
    let first = builder.build(a).expect("cold through the cache");
    let second = builder.build(a).expect("cached");
    assert!(!first.info.cached && second.info.cached);
    assert_eq!((&first.models, &first.materials, &first.instances, &first.draws), (&second.models, &second.materials, &second.instances, &second.draws));
    assert_eq!(first.mesh_count(), second.mesh_count());
    let (mut x, mut y) = (wts_cook::CookedMesh::default(), wts_cook::CookedMesh::default());
    for mi in 0..first.mesh_count() {
        first.decode_mesh(mi, &mut x);
        second.decode_mesh(mi, &mut y);
        assert_eq!(bytemuck::cast_slice::<_, u8>(&x.vertices), bytemuck::cast_slice::<_, u8>(&y.vertices));
        assert_eq!((&x.indices, x.meshlets.len(), x.submeshes.len()), (&y.indices, y.meshlets.len(), y.submeshes.len()));
    }
    println!("sector ({}, {}): cold {:.1} ms, cached {:.1} ms, {:.1} MiB", a.x, a.z, first.info.ms, second.info.ms, first.bytes() as f64 / 1048576.0);
    let _ = std::fs::remove_dir_all(tmp.join("sectors"));
    jobs.shutdown();
}
