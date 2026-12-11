//! `ots load-bench --spot barstow [--radius M] [--runs N]`: the CPU side of a warm start at a spot, no window, no GPU.
//!
//! Does what `ots play` does between "game archives" and "upload": opens the game archives and the cooked store, reads and
//! decodes the sector packages around the spot from the sector cache (read only; a missing file is an error, nothing is built
//! or written), then reads and decodes what those sectors' chunks would send to the renderer: baked models, generated meshes
//! (the curve recipes bent on the CPU), material blobs and their textures. It stops where the renderer's copy to staging
//! begins. The phases run one after another so each has its own wall time; in the game they overlap on the same job pool.
//! The checksum is a sum over assets of a hash of the bytes each one produced, so it does not depend on job order.
//! See docs/bench-load.md.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use glam::DVec3;
use wts_cook::blob::{MaterialView, MeshView, TextureView, path_hash};
use wts_cook::store::{IndexEntry, KIND_MATERIAL, KIND_MESH, KIND_TEXTURE};
use wts_cook::{Decoder, Reader, Store};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::{Jobs, Priority};
use wts_stream::{SectorId, WorldPos};
use wts_world::{SectorBuilder, SectorPackage};

use crate::Common;

/// What the start's spot is (`ots play --spot barstow`), world x and z.
const SPOT_BARSTOW: [f64; 2] = [-95851.8, 12555.4];

thread_local! {
    static DECODER: std::cell::RefCell<Option<(Decoder, Reader)>> = const { std::cell::RefCell::new(None) };
}

fn with_decoder<R>(f: impl FnOnce(&mut Decoder, &mut Reader) -> R) -> Option<R> {
    DECODER.with(|d| {
        let mut d = d.borrow_mut();
        if d.is_none() {
            *d = Decoder::new().ok().map(|dec| (dec, Reader::new()));
        }
        d.as_mut().map(|(dec, reader)| f(dec, reader))
    })
}

/// A fast 64-bit hash of bytes (multiply and xor over words), for the checksum only.
fn hash_bytes(mut h: u64, b: &[u8]) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut chunks = b.chunks_exact(8);
    for c in &mut chunks {
        h = (h ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(K);
        h ^= h >> 29;
    }
    for &x in chunks.remainder() {
        h = (h ^ u64::from(x)).wrapping_mul(K);
    }
    h ^ (b.len() as u64)
}

fn hash_pod<T: bytemuck::Pod>(h: u64, v: &[T]) -> u64 {
    hash_bytes(h, bytemuck::cast_slice(v))
}

#[derive(Default)]
struct Sum {
    /// Wrapping sum over assets of (asset hash mixed with the asset's key).
    sum: AtomicU64,
    bytes: AtomicU64,
    count: AtomicU64,
    /// Thread-summed nanoseconds spent hashing (the checksum's own cost).
    hash_ns: AtomicU64,
}

impl Sum {
    fn add(&self, key: u64, bytes: u64, f: impl FnOnce() -> u64) {
        let t = Instant::now();
        let h = f();
        self.hash_ns.fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.sum.fetch_add(hash_bytes(h, &key.to_le_bytes()), Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
    }
}

/// Reads and decodes `entries` in claims of a few neighbouring blobs on the workers; `each(i, bytes)` gets entry `i`'s blob.
fn read_all(jobs: &Jobs, store: &Store, entries: &[IndexEntry], each: &(dyn Fn(usize, &[u8]) + Sync)) {
    const CLAIM_BYTES: u64 = 4 << 20;
    const CLAIM_BLOBS: usize = 64;
    let mut pieces: Vec<std::ops::Range<usize>> = Vec::new();
    let (mut from, mut bytes) = (0, 0u64);
    for (n, e) in entries.iter().enumerate() {
        if n > from && (bytes >= CLAIM_BYTES || n - from >= CLAIM_BLOBS) {
            pieces.push(from..n);
            (from, bytes) = (n, 0);
        }
        bytes += u64::from(e.stored_len);
    }
    if from < entries.len() {
        pieces.push(from..entries.len());
    }
    jobs.par_for_at(Priority::Streaming, "asset reads", 0..pieces.len(), 1, |r| {
        for n in r {
            let piece = pieces[n].clone();
            let ents = &entries[piece.clone()];
            let res = with_decoder(|dec, reader| {
                store.read_many(ents, reader, |k, stored| {
                    if let Ok(b) = store.decode(&ents[k], stored, dec) {
                        each(piece.start + k, b);
                    }
                })
            });
            if let Some(Err(e)) = res {
                eprintln!("load-bench: cooked cache read failed: {e:#}");
            }
        }
    });
}

/// Entries of `paths` of one kind (each path once), in pack order.
fn entries_of<'a>(store: &Store, paths: impl IntoIterator<Item = &'a str>, kind: u8) -> (Vec<IndexEntry>, Vec<&'a str>) {
    let mut seen = std::collections::HashSet::new();
    let mut v: Vec<(IndexEntry, &str)> = Vec::new();
    for p in paths {
        if seen.insert(path_hash(p))
            && let Some(e) = store.find(p).filter(|e| e.kind == kind)
        {
            v.push((*e, p));
        }
    }
    v.sort_by_key(|(e, _)| (e.pack, e.offset));
    v.into_iter().unzip()
}

struct Run {
    phases: Vec<(&'static str, f64, String)>,
    total_ms: f64,
    checksum: u64,
    hash_cpu_ms: f64,
}

fn run_once(c: &Common, jobs: &Jobs, spot: DVec3, radius: f64, cook: &std::path::Path, cache: &std::path::Path) -> Result<Run> {
    let mut phases: Vec<(&'static str, f64, String)> = Vec::new();
    let t_all = Instant::now();
    let mut t = Instant::now();
    let mut lap = |name: &'static str, note: String, t: &mut Instant| {
        phases.push((name, t.elapsed().as_secs_f64() * 1000.0, note));
        *t = Instant::now();
    };

    let vfs = Arc::new(Vfs::open(&c.game).with_context(|| c.game.display().to_string())?);
    lap("game archives", String::new(), &mut t);
    let defs = Arc::new(WorldDefs::load(&vfs));
    lap("world defs", String::new(), &mut t);
    let store_index = cook.join("index.wtsi");
    let builder = SectorBuilder::new(vfs.clone(), defs, &store_index, jobs, &c.map, cache)?;
    let store = Store::open(&store_index)?;
    lap("store + builder open", String::new(), &mut t);

    let wp = WorldPos(spot);
    let mut ids: Vec<SectorId> = builder.sectors().filter(|s| s.ground_distance(wp) <= radius).collect();
    ids.sort_by_key(|s| (s.x, s.z));
    if ids.is_empty() {
        bail!("no sector within {radius} m of the spot");
    }
    // Sector cache files: the bytes (read) and the package (decode).
    let files: Vec<Option<Vec<u8>>> = jobs.map(&ids, 1, &|&id| std::fs::read(builder.cache_path(id)).ok());
    let file_bytes: usize = files.iter().flatten().map(Vec::len).sum();
    if let Some(i) = files.iter().position(Option::is_none) {
        bail!("sector {},{} is not in the sector cache {} (load-bench reads it, never builds)", ids[i].x, ids[i].z, cache.display());
    }
    lap("sector files read", format!("{} files, {:.0} MiB", ids.len(), file_bytes as f64 / 1048576.0), &mut t);
    let work: Vec<(SectorId, Vec<u8>)> = ids.iter().copied().zip(files.into_iter().flatten()).collect();
    let pkgs: Vec<Option<Arc<SectorPackage>>> = jobs.map(&work, 1, &|(id, bytes)| builder.decode(bytes, builder.key(*id), Instant::now()).map(Arc::new));
    drop(work);
    if let Some(i) = pkgs.iter().position(Option::is_none) {
        bail!("sector {},{} in the cache did not decode (stale cache version?)", ids[i].x, ids[i].z);
    }
    let pkgs: Vec<Arc<SectorPackage>> = pkgs.into_iter().flatten().collect();
    lap("sector packages decoded", format!("{} packages", pkgs.len()), &mut t);

    let (models_sum, gen_sum, mat_sum, tex_sum) = (Sum::default(), Sum::default(), Sum::default(), Sum::default());

    // Baked models: copied out of the blob, as `Assets::models` does.
    let model_paths: Vec<&str> = pkgs.iter().flat_map(|p| p.models.iter().map(String::as_str)).collect();
    let (ents, paths) = entries_of(&store, model_paths, KIND_MESH);
    read_all(jobs, &store, &ents, &|i, blob| {
        let Some(v) = MeshView::new(blob) else { return };
        models_sum.add(path_hash(paths[i]), blob.len() as u64, || {
            let mut h = 0;
            h = hash_pod(h, v.vertices());
            h = hash_pod(h, v.indices());
            h = hash_pod(h, v.meshlet_vertices());
            h = hash_pod(h, v.meshlet_triangles());
            h = hash_pod(h, v.meshlets());
            hash_pod(h, v.extras())
        });
        // The copies the chunk makes.
        let copy = (v.vertices().to_vec(), v.indices().to_vec(), v.meshlet_vertices().to_vec(), v.meshlet_triangles().to_vec(), v.meshlets().to_vec(), v.submeshes().to_vec(), v.extras().to_vec());
        std::hint::black_box(&copy);
    });
    lap("models read+decode", format!("{} models, {:.0} MiB raw", models_sum.count.load(Ordering::Relaxed), models_sum.bytes.load(Ordering::Relaxed) as f64 / 1048576.0), &mut t);

    // Generated meshes: baked copies and recipes bent on the CPU.
    let jobs_list: Vec<(usize, usize)> = pkgs.iter().enumerate().flat_map(|(p, pkg)| (0..pkg.mesh_count()).map(move |i| (p, i))).collect();
    let recipes = AtomicU64::new(0);
    jobs.par_for_at(Priority::Streaming, "generated meshes", 0..jobs_list.len(), 1, |r| {
        for k in r {
            let (p, i) = jobs_list[k];
            let pkg = &pkgs[p];
            let m = pkg.shared_mesh(i);
            if pkg.mesh_is_recipe(i) {
                recipes.fetch_add(1, Ordering::Relaxed);
            }
            let key = path_hash(&format!("/generated/{}/{}/{i}", pkg.id.x, pkg.id.z));
            gen_sum.add(key, (m.vertices.len() * 24 + m.indices.len() * 4) as u64, || {
                let mut h = 0;
                h = hash_pod(h, &m.vertices);
                h = hash_pod(h, &m.indices);
                h = hash_pod(h, &m.meshlet_vertices);
                h = hash_pod(h, &m.meshlet_triangles);
                h = hash_pod(h, &m.meshlets);
                hash_pod(h, &m.extras)
            });
        }
    });
    lap("generated meshes (bend)", format!("{} meshes, {} recipes, {:.0} MiB vertices+indices", jobs_list.len(), recipes.load(Ordering::Relaxed), gen_sum.bytes.load(Ordering::Relaxed) as f64 / 1048576.0), &mut t);

    // Materials, then their textures.
    let mat_names: Vec<&str> = pkgs.iter().flat_map(|p| p.materials.iter().map(String::as_str)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut want: Vec<(usize, u8, &str, Option<&str>, IndexEntry)> = Vec::new();
    let mut uniq: Vec<&str> = Vec::new();
    for n in mat_names {
        if !seen.insert(path_hash(n)) {
            continue;
        }
        let i = uniq.len();
        uniq.push(n);
        fn split(n: &str) -> (&str, Option<&str>) {
            n.rsplit_once('#').map_or((n, None), |(p, h)| (p, Some(h)))
        }
        let reads: Vec<(u8, &str, Option<&str>)> = match wts_render::scene::ground_pair(n) {
            Some((a, b)) => [(1, a), (2, b)].map(|(h, n)| (h, split(n).0, split(n).1)).to_vec(),
            None => vec![(0, split(n).0, split(n).1)],
        };
        for (half, f, h) in reads {
            if let Some(e) = store.find(f).filter(|e| e.kind == KIND_MATERIAL) {
                want.push((i, half, f, h, *e));
            }
        }
    }
    want.sort_by_key(|w| (w.4.pack, w.4.offset));
    let ents: Vec<IndexEntry> = want.iter().map(|w| w.4).collect();
    let halves: Mutex<HashMap<usize, [Option<wts_render::scene::MaterialInfo>; 2]>> = Mutex::new(HashMap::new());
    let infos: Mutex<HashMap<usize, wts_render::scene::MaterialInfo>> = Mutex::new(HashMap::new());
    read_all(jobs, &store, &ents, &|n, blob| {
        let (i, half, file, hex, _) = &want[n];
        if let Some(v) = MaterialView::new(blob) {
            let info = wts_render::scene::material_info_of(&v.to_material(file), *hex);
            mat_sum.add(path_hash(file) ^ u64::from(*half), blob.len() as u64, || hash_bytes(0, blob));
            match half {
                0 => {
                    infos.lock().unwrap().insert(*i, info);
                }
                h => halves.lock().unwrap().entry(*i).or_default()[usize::from(*h - 1)] = Some(info),
            }
        }
    });
    let mut infos = infos.into_inner().unwrap();
    for (i, [a, b]) in halves.into_inner().unwrap() {
        if let Some(a) = a {
            infos.insert(i, match b {
                Some(b) => wts_render::scene::ground_pair_info(a, &b),
                None => a,
            });
        }
    }
    lap("materials read+parse", format!("{} blobs", mat_sum.count.load(Ordering::Relaxed)), &mut t);

    let mut tobjs: Vec<&str> = Vec::new();
    for info in infos.values().filter(|i| !i.hidden) {
        tobjs.extend(info.texture.as_deref());
        tobjs.extend(info.layers.iter().flatten().map(String::as_str));
        tobjs.extend(info.nmap.as_deref());
    }
    let (ents, paths) = entries_of(&store, tobjs, KIND_TEXTURE);
    read_all(jobs, &store, &ents, &|i, blob| {
        let Some(v) = TextureView::new(blob) else { return };
        let Some(fmt) = v.format() else { return };
        // The copies the chunk makes: every mip level.
        let mips: Vec<Vec<u8>> = (0..v.header.mip_count as usize).map(|l| v.mip(l).to_vec()).collect();
        tex_sum.add(path_hash(paths[i]), mips.iter().map(|m| m.len() as u64).sum(), || {
            let mut h = u64::from(v.header.width) << 32 | u64::from(v.header.height);
            h ^= (fmt as u64).wrapping_mul(31) ^ u64::from(v.srgb());
            mips.iter().fold(h, |h, m| hash_bytes(h, m))
        });
    });
    lap("textures read+decode", format!("{} textures, {:.0} MiB mips", tex_sum.count.load(Ordering::Relaxed), tex_sum.bytes.load(Ordering::Relaxed) as f64 / 1048576.0), &mut t);

    let sums = [&models_sum, &gen_sum, &mat_sum, &tex_sum];
    let checksum = sums.iter().fold(0u64, |a, s| a.wrapping_add(s.sum.load(Ordering::Relaxed))) ^ (pkgs.len() as u64);
    let hash_cpu_ms = sums.iter().map(|s| s.hash_ns.load(Ordering::Relaxed)).sum::<u64>() as f64 / 1e6;
    Ok(Run { phases, total_ms: t_all.elapsed().as_secs_f64() * 1000.0, checksum, hash_cpu_ms })
}

pub fn load_bench(c: &Common, mut args: Vec<String>) -> Result<()> {
    let spot_name = crate::take(&mut args, "--spot").unwrap_or_else(|| "barstow".into());
    let radius: f64 = crate::take(&mut args, "--radius").map(|s| s.parse()).transpose().context("--radius")?.unwrap_or(5500.0);
    let runs: usize = crate::take(&mut args, "--runs").map(|s| s.parse()).transpose().context("--runs")?.unwrap_or(3);
    let ets2 = c.map == "europe";
    let cook = PathBuf::from(crate::take(&mut args, "--cook").unwrap_or_else(|| if ets2 { wts_cook::all::cache_dir_tagged("ets2drive").display().to_string() } else { wts_cook::all::cache_dir().display().to_string() }));
    let cache = PathBuf::from(crate::take(&mut args, "--sector-cache").unwrap_or_else(|| if ets2 { "A:/dev/cache/wts-world-ets2drive2" } else { "A:/dev/cache/wts-world" }.into()));
    if !args.is_empty() {
        bail!("unknown arguments {args:?}: ots load-bench --spot barstow [--radius M] [--runs N] [--cook DIR] [--sector-cache DIR]");
    }
    let spot = match spot_name.as_str() {
        "barstow" => DVec3::new(SPOT_BARSTOW[0], 0.0, SPOT_BARSTOW[1]),
        s => {
            let v = crate::floats(s, 2, "--spot x,z or barstow")?;
            DVec3::new(v[0], 0.0, v[1])
        }
    };
    let jobs = Jobs::new(c.jobs);
    println!("load-bench: spot {spot_name} ({:.1}, {:.1}), radius {radius} m, {} workers, {runs} runs", spot.x, spot.z, jobs.worker_count());
    let mut all: Vec<Run> = Vec::new();
    for r in 0..runs {
        let run = run_once(c, &jobs, spot, radius, &cook, &cache)?;
        println!("run {}: {:.0} ms, checksum {:016x}", r + 1, run.total_ms, run.checksum);
        all.push(run);
    }
    let first = &all[0];
    if let Some(bad) = all.iter().find(|r| r.checksum != first.checksum) {
        bail!("checksums differ between runs: {:016x} vs {:016x}", first.checksum, bad.checksum);
    }
    println!("\n{:<28} {:>9} {:>9} {:>9}  {}", "phase", "median ms", "min", "max", "what");
    let med = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        (v[v.len() / 2], v[0], v[v.len() - 1])
    };
    for (i, (name, _, note)) in first.phases.iter().enumerate() {
        let (m, lo, hi) = med(all.iter().map(|r| r.phases[i].1).collect());
        println!("{name:<28} {m:>9.1} {lo:>9.1} {hi:>9.1}  {note}");
    }
    let (m, lo, hi) = med(all.iter().map(|r| r.total_ms).collect());
    println!("{:<28} {m:>9.1} {lo:>9.1} {hi:>9.1}", "TOTAL");
    println!("checksum {:016x} (equal in all {runs} runs); hashing cost {:.0} ms of thread time per run", first.checksum, first.hash_cpu_ms);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_depends_on_every_byte_and_length() {
        let a: Vec<u8> = (0..37u8).collect();
        let base = hash_bytes(0, &a);
        assert_eq!(base, hash_bytes(0, &a));
        for i in 0..a.len() {
            let mut b = a.clone();
            b[i] ^= 1;
            assert_ne!(base, hash_bytes(0, &b), "byte {i}");
        }
        assert_ne!(hash_bytes(0, &a[..36]), base);
    }

    #[test]
    fn sum_does_not_depend_on_order() {
        let (x, y) = (Sum::default(), Sum::default());
        x.add(1, 1, || 11);
        x.add(2, 1, || 22);
        y.add(2, 1, || 22);
        y.add(1, 1, || 11);
        assert_eq!(x.sum.load(Ordering::Relaxed), y.sum.load(Ordering::Relaxed));
    }
}
