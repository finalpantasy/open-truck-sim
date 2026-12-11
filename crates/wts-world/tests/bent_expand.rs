//! Recipe meshes expand to the same bytes with and without the frame cache (`BendCache`): a hash of
//! every generated mesh of one sector from the install, expanded both ways in one process.
//!
//! Reads the local game install (`WTS_GAME`) and the cooked store (`WTS_COOK`); skipped when missing.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use wts_bench::route::Route;
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::SectorBuilder;

const DEFAULT_GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

fn fnv(h: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *h = (*h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// Hash of every generated mesh of the package, how many were recipes, and the seconds the expansion took.
fn expand_all(pkg: &wts_world::SectorPackage) -> (u64, usize, f64) {
    let (mut h, mut recipes, mut secs) = (0xcbf2_9ce4_8422_2325u64, 0, 0.0);
    let mut m = wts_cook::CookedMesh::default();
    for i in 0..pkg.mesh_count() {
        let t = Instant::now();
        pkg.decode_mesh(i, &mut m);
        secs += t.elapsed().as_secs_f64();
        recipes += usize::from(pkg.mesh_is_recipe(i));
        fnv(&mut h, bytemuck::cast_slice(&m.vertices));
        fnv(&mut h, bytemuck::cast_slice(&m.indices));
        fnv(&mut h, bytemuck::cast_slice(&m.meshlet_vertices));
        fnv(&mut h, bytemuck::cast_slice(&m.meshlet_triangles));
        fnv(&mut h, bytemuck::cast_slice(&m.meshlets));
        fnv(&mut h, bytemuck::cast_slice(&m.submeshes));
        fnv(&mut h, bytemuck::cast_slice(&m.extras));
        fnv(&mut h, bytemuck::cast_slice(&m.min));
        fnv(&mut h, bytemuck::cast_slice(&m.max));
    }
    (h, recipes, secs)
}

#[test]
fn expanded_recipe_meshes_keep_their_bytes() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| DEFAULT_GAME.into());
    let cook = PathBuf::from(std::env::var("WTS_COOK").unwrap_or_else(|_| wts_cook::all::cache_dir().display().to_string())).join("index.wtsi");
    if !Path::new(&game).is_dir() || !cook.is_file() {
        eprintln!("skipped: needs the game at {game} and the cooked store at {}", cook.display());
        return;
    }
    wts_trace::init("test");
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let route = Route::load(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bench/route-ats-gate.json")).expect("gate route");
    let p0 = route.points[0];
    let id = SectorId::new((p0[0] / 4000.0).floor() as i32, (p0[2] / 4000.0).floor() as i32);
    let vfs = Arc::new(Vfs::open(game.as_ref()).expect("game archives"));
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let _ = std::fs::remove_dir_all(tmp.join("sectors-bent"));
    let builder = SectorBuilder::new(vfs, defs, &cook, &jobs, &route.map, &tmp.join("sectors-bent")).expect("builder");
    let pkg = builder.build_cold(id).expect("sector");
    wts_world::bent::set_frame_cache(false);
    let (plain, recipes, plain_s) = expand_all(&pkg);
    wts_world::bent::set_frame_cache(true);
    let (cached, _, cached_s) = expand_all(&pkg);
    println!("BENT sector ({}, {}): {} meshes, {recipes} recipes; expand without cache {:.0} ms, with {:.0} ms; hashes {plain:016x} {cached:016x}", id.x, id.z, pkg.mesh_count(), plain_s * 1e3, cached_s * 1e3);
    assert!(recipes > 0, "no recipe meshes in the sector: the test checks nothing");
    assert_eq!(plain, cached, "expanded recipe meshes changed with the frame cache");
}
