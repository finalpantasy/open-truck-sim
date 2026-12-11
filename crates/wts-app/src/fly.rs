//! `ots fly`: the engine flying a bench route, streaming and rendering together.
//!
//! ```text
//! ots fly [--route FILE] [--speed X] [--view 0..4] [--log FILE] [--shots DIR] [--bus]
//!         [--at x,y,z --look yaw,pitch --fov deg]   the extra shot after the flight (default: Barstow junction, view B)
//!         [--cook DIR] [--sector-cache DIR] [--budget-gib N] [--lookahead S]
//!         [--texture-mib N]     GPU budget of streamed textures (default: by view step)
//!         [--upload-mib N] [--reserve-scale F] [--max-seconds S] [--deadline S] [--no-shots]
//!         [--gpu-bend]          curve models and road templates are bent in the vertex stage, not on the CPU
//!         [--spots m,m,..]      after the flight, a settled shot at each of these route distances (metres)
//!         [--settle S]          longest wait for a parked spot to go calm (default 30 s)
//!         [--bend-audit]        check every sector's GPU bend against its CPU bend (positions, normals, bounds, LOD
//!                               tables) and replay the culling choices of both along the route; slows the load
//!         [--gpu-times FILE [--gpu-bands] [--gpu-spots m,m,.. [--gpu-frames N] [--gpu-shots DIR]]]
//! ```
//!
//! The camera follows the route exactly as `wts-bench fly` defines it (eye =
//! route point + camera height, looking at the point `look_ahead_m` further on,
//! realtime clock: a frame advances by the wall time of the frame before).
//! The `Streamer` asks the `wts-world` loader for sectors; every Ready package
//! is turned into a render chunk on a job and added with
//! `Renderer::add_chunk_shared`, and removed when the streamer unloads it.
//!
//! The log is a `wts-bench` frame log (`wts-bench gate LOG` reads it):
//! `total_ms` is the wall time of the whole frame, and the system columns are
//! - `cpu`: the frame without the wait for the GPU, ms
//! - `gpu`: the GPU's time for the frame from timestamp queries, ms
//! - `stream`: streamer update plus handing packages to jobs and chunks to the renderer, ms
//! - `upload`: copying upload slices and chunk bookkeeping inside the renderer, ms (part of `cpu`)
//! - `sectors_loaded`, `sectors_loading`: counts, not milliseconds
//!
//! `--gpu-times FILE` turns the renderer's per-pass GPU marks on and writes pass
//! times, draw counts and render-thread counters of the flight to FILE (rows as in
//! `gputimes.rs`; `wts gpu-report FILE` prints them as tables). `--gpu-bands`
//! makes every frame draw one distance band and material class in turn, for a
//! cost split over the route (the picture flickers). `--gpu-spots` skips the
//! flight and parks the camera at each given route distance instead: the same
//! split frame by frame at rest, the draws hidden behind the final depth buffer,
//! and the picture checks.
//!
//! Saving a shot is not part of any frame: it happens between two frames and
//! the flight clock does not advance over it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use glam::{DVec3, Quat};
use wts_bench::gate;
use wts_bench::route::{METERS_PER_MILE, Route};
use wts_bench::runner::{FrameLog, SystemLog};
use wts_cook::blob::{MaterialView, MeshView, TextureView, path_hash};
use wts_cook::store::{KIND_MATERIAL, KIND_MESH, KIND_TEXTURE};
use wts_cook::{CookedMesh, CookedTexture, Decoder, Reader, Store};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::io::Io;
use wts_jobs::{Jobs, Priority};
use wts_render::scene::{MaterialInfo, material_info_of};
use wts_render::{ArenaReserve, BendCurve, BentDraw, Camera, ChunkId, Garbage, Options, RenderConfig, Renderer, SharedChunk, SharedMaterial, SharedMesh, SharedShading, SharedTexture, ViewDistance};
use wts_stream::{SECTOR_SIZE, SectorId, SectorIndex, SectorState, RouteConfig, StreamConfig, Streamer, WorldPos};
use wts_world::bent_audit::{BendAudit, CullParams, GroupRecord, Pose};
use wts_world::MeshClass;
use wts_world::sector::SectorPackage;
use wts_world::{SectorBuilder, WorldLoader};

use crate::gputimes;
use crate::shot::write_png;
use crate::{Common, floats, take};

/// The picture size: 1920x1080 unless `ots play --hidden --size WxH` names another ([`set_frame`], before the renderer is made).
static FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new((1920 << 32) | 1080);
pub(crate) fn set_frame(w: u32, h: u32) { FRAME.store((u64::from(w) << 32) | u64::from(h), std::sync::atomic::Ordering::Relaxed); }
pub(crate) fn frame() -> (u32, u32) { let v = FRAME.load(std::sync::atomic::Ordering::Relaxed); ((v >> 32) as u32, v as u32) }
pub(crate) fn frame_w() -> u32 { frame().0 }
pub(crate) fn frame_h() -> u32 { frame().1 }
const FOV: f32 = 55.0;
/// Barstow junction, view B (docs/bench.md).
const VIEW_B: ([f64; 3], [f64; 2]) = ([-95859.92, 28.33, 12559.27], [66.5, 19.9]);
/// Sector load radius per view step, metres: the object distance of the step
/// plus 1500 m, as far as the streamer's 16 km window allows.
const LOAD_RADIUS: [f64; 5] = [2500.0, 3500.0, 5500.0, 7500.0, 8500.0];
const UNLOAD_RADIUS: [f64; 5] = [4500.0, 5500.0, 7500.0, 9500.0, 9500.0];
/// Scene array reserve at view step 2, elements: 1.5 times what the first
/// 5.5 km of the gate route had in use with 18 sectors loaded (measured 12-05).
/// Vertices stay under one page of the vertex array (178 M vertices, 4 GiB); the array
/// itself holds two pages and grows past the reserve without a copy.
/// About 8.2 GB.
const RESERVE_BASE: ArenaReserve = ArenaReserve { vertices: 170 << 20, indices: 490 << 20, meshlets: 4200 << 10, meshlet_vertices: 256 << 20, meshlet_triangles: 164 << 20, draws: 2 << 20, instances: 1600 << 10, materials: 64 << 10 };
/// Reserve per view step, relative to [`RESERVE_BASE`]. Steps 3 and 4 would
/// need about 1.9 and 2.4 by sector count; 1.3 is what a 24 GB card with
/// 10 GB in use by other programs has room for.
const RESERVE_SCALE: [f64; 5] = [0.8, 0.9, 1.0, 1.3, 1.3];
/// Room in the log, frames per second of flight.
const LOG_FPS: f64 = 4000.0;

pub(crate) fn flag(args: &mut Vec<String>, name: &str) -> bool {
    args.iter().position(|a| a == name).map(|i| args.remove(i)).is_some()
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        quota: [usize; 4],
        pagefile: usize,
        peak_pagefile: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, cb: u32) -> i32;
        fn GetProcessTimes(process: *mut c_void, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GetSystemTimeAsFileTime(now: *mut u64);
        fn GetCurrentThread() -> *mut c_void;
        fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
    }

    /// Peak working set of this process, bytes.
    pub fn peak_memory_bytes() -> u64 {
        let mut c = Counters { cb: std::mem::size_of::<Counters>() as u32, ..Default::default() };
        // SAFETY: the pseudo-handle is always valid and `c` is a valid out-pointer of the stated size.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        if ok != 0 { c.peak_working_set as u64 } else { 0 }
    }

    /// Raises the calling thread two steps inside the process's priority
    /// class. The process stays in the class it was started in (BelowNormal
    /// for bench runs); the frame thread then runs level with normal programs
    /// instead of losing whole 15 ms time slices to them.
    pub fn raise_frame_thread() {
        // SAFETY: the pseudo-handle of the calling thread is always valid; 2 is THREAD_PRIORITY_HIGHEST.
        unsafe { SetThreadPriority(GetCurrentThread(), 2) };
    }

    /// Seconds since the operating system created this process.
    pub fn seconds_since_process_start() -> f64 {
        let (mut created, mut exit, mut kernel, mut user, mut now) = (0u64, 0u64, 0u64, 0u64, 0u64);
        // SAFETY: FILETIME is two u32 with the layout of a little-endian u64; every pointer is a valid out-pointer.
        let ok = unsafe {
            GetSystemTimeAsFileTime(&mut now);
            GetProcessTimes(GetCurrentProcess(), &mut created, &mut exit, &mut kernel, &mut user)
        };
        if ok != 0 { now.saturating_sub(created) as f64 * 1e-7 } else { 0.0 }
    }
}

#[cfg(not(windows))]
mod os {
    pub fn peak_memory_bytes() -> u64 {
        0
    }
    pub fn raise_frame_thread() {}
    pub fn seconds_since_process_start() -> f64 {
        0.0
    }
}

// ---- package -> chunk --------------------------------------------------------

/// ADAPTER: the one place that reads a package's generated meshes
/// (`SectorPackage::mesh_count` / `decode_mesh`). Decoding bends recipe meshes
/// (tens of milliseconds for the largest), so this runs on a job only.
fn generated_mesh(pkg: &SectorPackage, index: usize) -> Arc<CookedMesh> {
    wts_trace::span!("decode generated mesh");
    let _load = wts_trace::load::scope("generated mesh").values(u64::from(pkg.mesh_is_recipe(index)), pkg.mesh_vertex_count(index) as u64, pkg.mesh_stored_bytes(index) as u64);
    // Shared with the ground build of the same sector: whoever comes second takes the first one's.
    pkg.shared_mesh(index)
}

struct MatRec {
    flags: u32,
    tint: [f32; 3],
    hidden: bool,
    texture: Option<String>,
    kind: u32,
    layers: [Option<String>; 2],
    nmap: Option<String>,
    nmap_uv: u32,
    add_ambient: f32,
    specular: [f32; 3],
    shininess: f32,
    k: [u32; 3],
}

impl MatRec {
    fn of(i: MaterialInfo) -> Self {
        MatRec { flags: i.flags, tint: i.tint, hidden: i.hidden, texture: i.texture, kind: i.kind, layers: i.layers, nmap: i.nmap, nmap_uv: i.nmap_uv, add_ambient: i.add_ambient, specular: i.specular, shininess: i.shininess, k: i.k }
    }
}

/// The assets of one kind that are in memory or on their way there.
struct Shelf<T> {
    slots: Mutex<HashMap<u64, Slot<T>>>,
    /// Signalled when a job has loaded an asset it claimed, or has given up.
    done: Condvar,
}

enum Slot<T> {
    /// Alive for as long as a chunk or the renderer holds it.
    Have(Weak<T>),
    /// A job is reading and decoding it.
    Loading,
}

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Shelf { slots: Mutex::new(HashMap::new()), done: Condvar::new() }
    }
}

/// The assets a job said it would load. Dropping it frees the ones still
/// marked as loading (not in the cache, would not decode, or the job
/// panicked), so no other job waits for them for ever.
struct Claims<'a, T> {
    shelf: &'a Shelf<T>,
    keys: Vec<u64>,
}

impl<T> Drop for Claims<'_, T> {
    fn drop(&mut self) {
        let mut slots = self.shelf.slots.lock().unwrap_or_else(|e| e.into_inner());
        for key in &self.keys {
            if matches!(slots.get(key), Some(Slot::Loading)) {
                slots.remove(key);
            }
        }
        drop(slots);
        self.shelf.done.notify_all();
    }
}

/// What the chunk jobs share: the cooked store and what is already in memory.
struct Assets {
    store: Store,
    materials: Mutex<HashMap<u64, Arc<MatRec>>>,
    textures: Shelf<CookedTexture>,
    models: Shelf<CookedMesh>,
    missing_models: AtomicU32,
    missing_textures: AtomicU32,
    /// Material names a sector used that the cooked cache does not hold (drawn hidden).
    missing_materials: AtomicU32,
    /// Their names, for the end-of-run report (filled only on a miss).
    missing_material_names: Mutex<std::collections::BTreeSet<String>>,
    /// `--gpu-bend`: recipes are drawn from their straight pieces.
    gpu_bend: bool,
    generated: Generated,
}

/// What turning packages' generated meshes into chunk meshes cost, summed
/// over every chunk job (they run on several workers at once).
#[derive(Default)]
struct Generated {
    /// `--bend-audit`: every package's GPU bend is checked against its CPU bend.
    bend_audit: Option<BendAuditState>,
    chunks: AtomicU64,
    /// Time inside `decode_mesh` and `gpu_bent`, nanoseconds, and the slowest sector.
    ns: AtomicU64,
    worst_ns: AtomicU64,
    /// Bytes of generated mesh data made for upload, and the largest sector.
    bytes: AtomicU64,
    worst_bytes: AtomicU64,
    /// The part of `bytes` that is recipes (bent meshes, or straight pieces and curve records).
    recipe_bytes: AtomicU64,
    /// Vertices bent on the CPU.
    cpu_bent_vertices: AtomicU64,
    /// `--gpu-bend`: vertices the CPU did not bend, copies, draws and curves.
    gpu_bent_vertices: AtomicU64,
    gpu_copies: AtomicU64,
    gpu_draws: AtomicU64,
    gpu_curves: AtomicU64,
    /// Recipe meshes left to the CPU with `--gpu-bend` (a run too long for the draw record).
    cpu_fallback: AtomicU64,
}

fn mesh_bytes(m: &CookedMesh) -> u64 {
    ((m.vertices.len() + m.extras.len()) * 24 + m.indices.len() * 4 + m.meshlets.len() * 48 + m.meshlet_vertices.len() * 4 + m.meshlet_triangles.len() * 4) as u64
}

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

/// Decodes and builds an asset in one step from the stored bytes; None falls back to decode, then `make`.
type Direct<T> = dyn Fn(&mut Decoder, &wts_cook::store::IndexEntry, &[u8]) -> Option<T> + Sync;

/// The names of one asset kind in the load trace.
struct Kind {
    kind: u8,
    used: &'static str,
    decode: &'static str,
}

const MODELS: Kind = Kind { kind: KIND_MESH, used: "model use", decode: "model decode" };
const TEXTURES: Kind = Kind { kind: KIND_TEXTURE, used: "texture use", decode: "texture decode" };

impl Assets {
    /// One asset per path, from memory or from the cooked cache. Everything
    /// the list needs from the cache comes in grouped reads
    /// (`Store::read_many`), each path once. `None` in: nothing asked for.
    /// `None` out: not in the cache, or its blob would not decode.
    fn fetch<T: Send + Sync>(&self, k: &Kind, paths: &[Option<&str>], shelf: &Shelf<T>, missing: &AtomicU32, jobs: Option<&Jobs>, make: impl Fn(&[u8]) -> Option<T> + Sync, direct: Option<&Direct<T>>) -> Vec<Option<Arc<T>>> {
        let out = self.load(k, paths, shelf, &make, direct, true, jobs);
        let lost = paths.iter().zip(&out).filter(|(p, v)| p.is_some() && v.is_none()).count();
        missing.fetch_add(lost as u32, Ordering::Relaxed);
        out
    }

    /// [`Assets::fetch`] without the count. Sector jobs run side by side and
    /// share most of their textures and models, so a job claims what it is
    /// about to load a few megabytes at a time: no asset is loaded twice, and
    /// no job sits on a long list while the others have nothing to do.
    ///
    /// With `jobs` the claims of one list are read and decoded side by side
    /// on the workers (streaming class): one sector's reads in a row on one
    /// worker were the longest chain left in a sector's load (docs/threads.md).
    /// A claim is taken, read, decoded and handed over inside one piece of
    /// that loop, so nothing waits for a claim whose owner is not running.
    fn load<T: Send + Sync>(&self, k: &Kind, paths: &[Option<&str>], shelf: &Shelf<T>, make: &(dyn Fn(&[u8]) -> Option<T> + Sync), direct: Option<&Direct<T>>, first_try: bool, jobs: Option<&Jobs>) -> Vec<Option<Arc<T>>> {
        /// One claim: at most this many stored bytes and blobs.
        const CLAIM_BYTES: u64 = 4 << 20;
        const CLAIM_BLOBS: usize = 64;
        let keys: Vec<u64> = paths.iter().map(|p| p.map_or(0, path_hash)).collect();
        let mut out: Vec<Option<Arc<T>>> = paths.iter().map(|_| None).collect();
        // Key -> the first place in the list that names it.
        let mut first: HashMap<u64, usize> = HashMap::new();
        // What is not in memory yet, in pack order, so that a claim is a few neighbouring reads.
        let mut todo = Vec::new();
        {
            let slots = shelf.slots.lock().unwrap();
            for (i, path) in paths.iter().enumerate() {
                let Some(path) = path else { continue };
                if first_try {
                    wts_trace::load::note(k.used, keys[i]);
                }
                if first.contains_key(&keys[i]) {
                    continue;
                }
                first.insert(keys[i], i);
                if let Some(Slot::Have(held)) = slots.get(&keys[i]) {
                    out[i] = held.upgrade();
                }
                if out[i].is_none()
                    && let Some(e) = self.store.find(path).filter(|e| e.kind == k.kind) {
                        todo.push((i, *e));
                    }
            }
        }
        todo.sort_by_key(|(_, e)| (e.pack, e.offset));
        // The list in pieces of one claim each (neighbours in the pack stay together).
        let mut pieces: Vec<std::ops::Range<usize>> = Vec::new();
        let (mut from, mut bytes) = (0, 0u64);
        for (n, (_, e)) in todo.iter().enumerate() {
            if n > from && (bytes >= CLAIM_BYTES || n - from >= CLAIM_BLOBS) {
                pieces.push(from..n);
                (from, bytes) = (n, 0);
            }
            bytes += u64::from(e.stored_len);
        }
        if from < todo.len() {
            pieces.push(from..todo.len());
        }
        // One piece: what it loaded (or found in memory), and what another job is loading.
        type Got<T> = (Vec<(usize, Arc<T>)>, Vec<usize>);
        let run = |piece: std::ops::Range<usize>| -> Got<T> {
            let (mut got, mut wait): Got<T> = (Vec::new(), Vec::new());
            let mut claims = Claims { shelf, keys: Vec::new() };
            let mut batch = Vec::new();
            let mut entries = Vec::new();
            {
                let mut slots = shelf.slots.lock().unwrap();
                for &(i, e) in &todo[piece] {
                    match slots.get(&keys[i]) {
                        Some(Slot::Loading) => {
                            wait.push(i);
                            continue;
                        }
                        Some(Slot::Have(held)) => {
                            if let Some(v) = held.upgrade() {
                                got.push((i, v));
                                continue;
                            }
                        }
                        None => {}
                    }
                    slots.insert(keys[i], Slot::Loading);
                    claims.keys.push(keys[i]);
                    batch.push(i);
                    entries.push(e);
                }
            }
            if !batch.is_empty() {
                let read = with_decoder(|dec, reader| {
                    self.store.read_many(&entries, reader, |n, stored| {
                        let i = batch[n];
                        let _load = wts_trace::load::scope(k.decode).text(|| paths[i].unwrap_or("").to_string());
                        // Handed over at once, for a job that waits for this one asset.
                        let made = direct.and_then(|d| d(dec, &entries[n], stored)).or_else(|| self.store.decode(&entries[n], stored, dec).ok().and_then(make));
                        if let Some(v) = made.map(Arc::new) {
                            shelf.slots.lock().unwrap().insert(keys[i], Slot::Have(Arc::downgrade(&v)));
                            shelf.done.notify_all();
                            got.push((i, v));
                        }
                    })
                });
                if let Some(Err(e)) = read {
                    eprintln!("ots: cooked cache read failed: {e:#}");
                }
            }
            // What did not load stops being claimed here.
            drop(claims);
            (got, wait)
        };
        let results: Vec<Got<T>> = match jobs {
            Some(jobs) if pieces.len() > 1 => {
                let slots: Vec<Mutex<Got<T>>> = pieces.iter().map(|_| Mutex::new((Vec::new(), Vec::new()))).collect();
                jobs.par_for_at(Priority::Streaming, "asset reads", 0..pieces.len(), 1, |r| {
                    for n in r {
                        *slots[n].lock().unwrap_or_else(|e| e.into_inner()) = run(pieces[n].clone());
                    }
                });
                slots.into_iter().map(|s| s.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
            }
            _ => pieces.iter().cloned().map(run).collect(),
        };
        let mut wait = Vec::new();
        for (got, waits) in results {
            for (i, v) in got {
                out[i] = Some(v);
            }
            wait.extend(waits);
        }
        if !wait.is_empty() {
            let mut left = wait.clone();
            let mut slots = shelf.slots.lock().unwrap();
            loop {
                left.retain(|i| matches!(slots.get(&keys[*i]), Some(Slot::Loading)));
                if left.is_empty() {
                    break;
                }
                slots = shelf.done.wait(slots).unwrap();
            }
            for i in &wait {
                if let Some(Slot::Have(held)) = slots.get(&keys[*i]) {
                    out[*i] = held.upgrade();
                }
            }
            drop(slots);
            // Rare: the other job could not load it, or has let go of it already.
            let again: Vec<usize> = wait.into_iter().filter(|i| out[*i].is_none()).collect();
            if !again.is_empty() && first_try {
                let retry: Vec<Option<&str>> = again.iter().map(|i| paths[*i]).collect();
                for (i, v) in again.iter().zip(self.load(k, &retry, shelf, make, direct, false, jobs)) {
                    out[*i] = v;
                }
            }
        }
        for i in 0..paths.len() {
            if paths[i].is_some() && out[i].is_none() {
                out[i] = first.get(&keys[i]).filter(|j| **j != i).and_then(|j| out[*j].clone());
            }
        }
        out
    }

    fn models(&self, pmds: &[String], jobs: Option<&Jobs>) -> Vec<Option<Arc<CookedMesh>>> {
        let paths: Vec<Option<&str>> = pmds.iter().map(|p| Some(p.as_str())).collect();
        self.fetch(&MODELS, &paths, &self.models, &self.missing_models, jobs, |blob| {
            wts_trace::span!("decode model");
            let v = MeshView::new(blob)?;
            Some(CookedMesh {
                extras_subs: Vec::new(),
                vertices: v.vertices().to_vec(),
                indices: v.indices().to_vec(),
                meshlet_vertices: v.meshlet_vertices().to_vec(),
                meshlet_triangles: v.meshlet_triangles().to_vec(),
                meshlets: v.meshlets().to_vec(),
                submeshes: v.submeshes().to_vec(),
                extras: v.extras().to_vec(),
                min: v.header.min,
                max: v.header.max,
                ..Default::default()
            })
        }, None)
    }

    fn textures(&self, tobjs: &[Option<&str>], jobs: Option<&Jobs>) -> Vec<Option<Arc<CookedTexture>>> {
        // A texture the cache holds shuffled (CODEC_TEX) is unshuffled straight into its mip vectors: no pass
        // through the decoder's buffer and no second copy (the bytes are the same).
        let direct = |dec: &mut Decoder, e: &wts_cook::store::IndexEntry, stored: &[u8]| -> Option<CookedTexture> {
            if e.codec != wts_cook::store::CODEC_TEX {
                return None;
            }
            wts_trace::span!("decode texture");
            dec.decode_texture(stored, e.raw_len as usize).ok()
        };
        self.fetch(&TEXTURES, tobjs, &self.textures, &self.missing_textures, jobs, |blob| {
            wts_trace::span!("decode texture");
            let v = TextureView::new(blob)?;
            Some(CookedTexture {
                width: v.header.width,
                height: v.header.height,
                format: v.format()?,
                srgb: v.srgb(),
                repeat: v.repeat(),
                mips: (0..v.header.mip_count as usize).map(|l| v.mip(l).to_vec()).collect(),
            })
        }, Some(&direct))
    }

    /// A sector's materials with their textures. Nothing here opens a game
    /// archive: a material is the blob the cook made of its `.mat`. A name
    /// may carry a `#rrggbb` suffix (a terrain colour), so several names can
    /// share one blob.
    fn materials(&self, names: &[String], jobs: Option<&Jobs>) -> Vec<SharedMaterial> {
        let split: Vec<(&str, Option<&str>)> = names.iter().map(|n| n.rsplit_once('#').map_or((n.as_str(), None), |(p, h)| (p, Some(h)))).collect();
        let keys: Vec<u64> = names.iter().map(|n| path_hash(n)).collect();
        let mut recs: Vec<Option<Arc<MatRec>>> = {
            let known = self.materials.lock().unwrap();
            keys.iter().map(|k| known.get(k).cloned()).collect()
        };
        // What to read: (name, half, file, hex); half 0 is a whole name, 1 and 2 the A and B of a two-layer ground pair
        // (`wts_render::scene::ground_pair`), joined after the read by `ground_pair_info`.
        fn half_split(n: &str) -> (&str, Option<&str>) {
            n.rsplit_once('#').map_or((n, None), |(p, h)| (p, Some(h)))
        }
        let mut want = Vec::new();
        for (i, (file, hex)) in split.iter().enumerate() {
            wts_trace::load::note("material use", path_hash(file));
            if recs[i].is_none() {
                let reads: Vec<(u8, &str, Option<&str>)> = match wts_render::scene::ground_pair(&names[i]) {
                    Some((a, b)) => [(1, a), (2, b)].map(|(h, n)| (h, half_split(n).0, half_split(n).1)).to_vec(),
                    None => vec![(0, *file, *hex)],
                };
                for (half, f, h) in reads {
                    if let Some(e) = self.store.find(f).filter(|e| e.kind == KIND_MATERIAL) {
                        want.push((i, half, f, h, *e));
                    }
                }
            }
        }
        let unknown = recs.iter().filter(|r| r.is_none()).count();
        if unknown > 0 {
            let _load = wts_trace::load::scope("material info").values(unknown as u64, want.len() as u64, 0);
            let entries: Vec<_> = want.iter().map(|w| w.4).collect();
            let mut halves: HashMap<usize, [Option<MaterialInfo>; 2]> = HashMap::new();
            let read = with_decoder(|dec, reader| {
                self.store.read_many(&entries, reader, |n, stored| {
                    let (i, half, file, hex, e) = &want[n];
                    if let Some(v) = self.store.decode(e, stored, dec).ok().and_then(MaterialView::new) {
                        let info = material_info_of(&v.to_material(file), *hex);
                        match half {
                            0 => recs[*i] = Some(Arc::new(MatRec::of(info))),
                            h => halves.entry(*i).or_default()[usize::from(*h - 1)] = Some(info),
                        }
                    }
                })
            });
            for (i, [a, b]) in halves {
                if let Some(a) = a {
                    recs[i] = Some(Arc::new(MatRec::of(match b {
                        Some(b) => wts_render::scene::ground_pair_info(a, &b),
                        None => a,
                    })));
                }
            }
            if let Some(Err(e)) = read {
                eprintln!("ots: cooked cache read failed: {e:#}");
            }
            let mut known = self.materials.lock().unwrap();
            for (i_missing, (rec, key)) in recs.iter_mut().zip(&keys).enumerate() {
                if rec.is_none() {
                    // Not in the cache, or its `.mat` did not parse: hidden, as a
                    // material that would not load from the archives was.
                    self.missing_materials.fetch_add(1, Ordering::Relaxed);
                    self.missing_material_names.lock().unwrap().insert(names[i_missing].clone());
                    *rec = Some(Arc::new(MatRec::of(MaterialInfo::hidden())));
                }
                known.entry(*key).or_insert_with(|| rec.clone().unwrap());
            }
        }
        let recs: Vec<Arc<MatRec>> = recs.into_iter().flatten().collect();
        // Base textures, then each layer, fetched as one batch.
        let n = recs.len();
        let mut tobjs: Vec<Option<&str>> = recs.iter().map(|r| r.texture.as_deref().filter(|_| !r.hidden)).collect();
        for l in 0..2 {
            tobjs.extend(recs.iter().map(|r| r.layers[l].as_deref().filter(|_| !r.hidden)));
        }
        tobjs.extend(recs.iter().map(|r| r.nmap.as_deref().filter(|_| !r.hidden)));
        let textures = self.textures(&tobjs, jobs);
        let shared = |i: usize| textures[i].clone().map(|tex| SharedTexture { key: tobjs[i].map_or(0, path_hash), tex });
        recs.iter()
            .zip(&keys)
            .enumerate()
            .map(|(i, (rec, key))| {
                // The layers and the kind, by the rules the static scene uses (`MaterialInfo::settled`).
                let layers = [shared(n + i), shared(2 * n + i), shared(3 * n + i)];
                let kind = MaterialInfo::settled(rec.kind, layers[0].is_some());
                let shading = SharedShading { kind, layers, nmap_uv: rec.nmap_uv, add_ambient: rec.add_ambient, specular: rec.specular, shininess: rec.shininess, k: rec.k, n: [0; 2] };
                SharedMaterial { key: *key, flags: rec.flags, tint: rec.tint, texture: shared(i), hidden: rec.hidden, shading }
            })
            .collect()
    }
}

/// One sector's package as a render chunk. Runs on a job.
fn prepare(pkg: &Arc<SectorPackage>, assets: &Assets, jobs: &Jobs) -> SharedChunk {
    wts_trace::span!("prepare chunk");
    let generated = pkg.mesh_count();
    let _load = wts_trace::load::scope("prepare chunk").values(pkg.models.len() as u64, generated as u64, pkg.materials.len() as u64).text(|| format!("{},{}", pkg.id.x, pkg.id.z));
    let mut meshes = Vec::with_capacity(pkg.models.len() + generated);
    // Package mesh number -> chunk mesh number.
    let mut map = Vec::with_capacity(pkg.models.len() + generated);
    for (path, mesh) in pkg.models.iter().zip(assets.models(&pkg.models, Some(jobs))) {
        let key = path_hash(path);
        match mesh {
            Some(mesh) => {
                map.push(meshes.len() as u32);
                meshes.push(SharedMesh { key, data: mesh });
            }
            None => map.push(u32::MAX),
        }
    }
    if let Some(state) = &assets.generated.bend_audit {
        let fresh = state.lock().unwrap_or_else(|e| e.into_inner()).0.insert((pkg.id.x, pkg.id.z));
        if fresh {
            let (audit, records) = pkg.audit_gpu_bent();
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.1.add(&audit);
            s.2.extend(records);
        }
    }
    let g = &assets.generated;
    let t = Instant::now();
    // With --gpu-bend the recipes are not decoded: their pieces go up straight, once.
    let bent = assets.gpu_bend.then(|| pkg.gpu_bent()).filter(|b| !b.draws.is_empty());
    let (mut bytes, mut recipe_bytes) = (0u64, 0u64);
    // The meshes are decoded side by side on the workers and taken in order below: one sector's
    // decode on one worker was the longest chain of the start-up (3 s at Barstow, docs/threads.md).
    let wanted: Vec<usize> = (0..generated).filter(|&i| !bent.as_ref().is_some_and(|b| b.on_gpu[i])).collect();
    let slots: Vec<Mutex<Option<Arc<CookedMesh>>>> = wanted.iter().map(|_| Mutex::new(None)).collect();
    jobs.par_for_at(Priority::Streaming, "generated meshes", 0..wanted.len(), 1, |r| {
        for k in r {
            *slots[k].lock().unwrap_or_else(|e| e.into_inner()) = Some(generated_mesh(pkg, wanted[k]));
        }
    });
    let mut decoded = slots.into_iter().map(|s| s.into_inner().unwrap_or_else(|e| e.into_inner()).expect("decoded above"));
    for index in 0..generated {
        if bent.as_ref().is_some_and(|b| b.on_gpu[index]) {
            map.push(u32::MAX);
            continue;
        }
        // Unique per sector and index; the same again when the sector comes back.
        let key = path_hash(&format!("/generated/{}/{}/{index}", pkg.id.x, pkg.id.z));
        map.push(meshes.len() as u32);
        let mesh = decoded.next().expect("one per wanted mesh");
        bytes += mesh_bytes(&mesh);
        if pkg.mesh_is_recipe(index) {
            recipe_bytes += mesh_bytes(&mesh);
            g.cpu_bent_vertices.fetch_add(mesh.vertices.len() as u64, Ordering::Relaxed);
            if assets.gpu_bend {
                g.cpu_fallback.fetch_add(1, Ordering::Relaxed);
            }
        }
        meshes.push(SharedMesh { key, data: mesh });
    }
    let mut piece_mesh = u32::MAX;
    let mut layout = None;
    if let Some(mut b) = bent {
        // Instance slots of 80 bytes: one a mesh, two a curve, one a group of draws; 96 a draw record.
        let slots = b.meshes.len() + 2 * b.curves.len() + b.groups.len();
        let own = mesh_bytes(&b.pieces) + slots as u64 * 80 + b.draws.len() as u64 * 96;
        bytes += own;
        recipe_bytes += own;
        g.gpu_bent_vertices.fetch_add(b.bent_vertices, Ordering::Relaxed);
        g.gpu_copies.fetch_add(b.copies, Ordering::Relaxed);
        g.gpu_draws.fetch_add(b.draws.len() as u64, Ordering::Relaxed);
        g.gpu_curves.fetch_add(b.curves.len() as u64, Ordering::Relaxed);
        piece_mesh = meshes.len() as u32;
        meshes.push(SharedMesh { key: path_hash(&format!("/pieces/{}/{}", pkg.id.x, pkg.id.z)), data: Arc::new(std::mem::take(&mut b.pieces)) });
        layout = Some((b, slots));
    }
    let ns = t.elapsed().as_nanos() as u64;
    g.chunks.fetch_add(1, Ordering::Relaxed);
    g.ns.fetch_add(ns, Ordering::Relaxed);
    g.worst_ns.fetch_max(ns, Ordering::Relaxed);
    g.bytes.fetch_add(bytes, Ordering::Relaxed);
    g.worst_bytes.fetch_max(bytes, Ordering::Relaxed);
    g.recipe_bytes.fetch_add(recipe_bytes, Ordering::Relaxed);
    let mut materials = assets.materials(&pkg.materials, Some(jobs));
    // Terrain, road and sidewalk ground casts no sun shadow (spec terrain-edges.md 4): a draw of such a mesh whose effect has
    // no `.shadow` token takes a copy of its material with MAT_NOCAST (cull.comp skips the cascades for it).
    let models = pkg.models.len();
    let mut nocast: HashMap<u32, u32> = HashMap::new();
    let draw_material: Vec<u32> = pkg
        .draws
        .iter()
        .map(|d| {
            let class = (d.mesh as usize).checked_sub(models).and_then(|g| pkg.mesh_classes.get(g));
            let ground = matches!(class, Some(MeshClass::Terrain | MeshClass::Road | MeshClass::Sidewalk | MeshClass::Patch));
            if !ground || materials.get(d.material as usize).is_none_or(|m| m.flags & wts_render::gpu_types::MAT_NO_SHADOW_FX == 0) {
                return d.material;
            }
            *nocast.entry(d.material).or_insert_with(|| {
                let mut v = materials[d.material as usize].clone();
                v.flags |= wts_render::gpu_types::MAT_NOCAST;
                v.key ^= 0x6e6f_6361_7374_0001;
                materials.push(v);
                (materials.len() - 1) as u32
            })
        })
        .collect();
    let (bent_slots, bent_draws) = layout.as_ref().map_or((0, 0), |(b, slots)| (*slots, b.draws.len()));
    let mut chunk = SharedChunk::new(meshes, materials, pkg.instances.len() + bent_slots, pkg.draws.len() + bent_draws);
    for i in &pkg.instances {
        chunk.instance(i.local, i.basis);
    }
    for &(i, g) in &pkg.plant_grey {
        chunk.set_instance_grey(i, g);
    }
    if layout.is_none() {
        for (di, d) in pkg.draws.iter().enumerate() {
            if let Some(&mesh) = map.get(d.mesh as usize).filter(|m| **m != u32::MAX) {
                chunk.draw(mesh, d.submesh, d.instance, draw_material[di]);
            }
        }
    }
    // ADAPTER: wts-world's layout to the renderer's instance slots and draws.
    if let Some((b, _)) = &layout {
        let mut bounds = Vec::with_capacity(b.groups.len());
        let mut mesh_at = Vec::with_capacity(b.meshes.len());
        for m in &b.meshes {
            mesh_at.push(chunk.bend_mesh(m.center));
            for c in &b.curves[m.first_curve as usize..][..m.curve_count as usize] {
                chunk.bend_curve(&BendCurve {
                    start: c.q0,
                    span: c.d,
                    tangent0: c.m0,
                    tangent1: c.m1,
                    kind: c.kind,
                    copies: c.copies,
                    cover_copies: c.cover_copies,
                    z_hi: c.z_hi,
                    div: c.div,
                    scale: c.scale,
                    offset: c.offset,
                    start_off: c.start_off,
                    end_off: c.end_off,
                    roll: c.roll,
                });
            }
        }
        for group in &b.groups {
            bounds.push(chunk.bend_bounds(mesh_at[group.mesh as usize], group.center));
        }
        // Draws in the package's order, a bent group in the place of its recipe draw: coplanar
        // layers that tie in depth (later draw wins) then resolve as on the CPU path.
        let mut next = 0;
        for (di, d) in pkg.draws.iter().enumerate() {
            if let Some(&mesh) = map.get(d.mesh as usize).filter(|m| **m != u32::MAX) {
                chunk.draw(mesh, d.submesh, d.instance, draw_material[di]);
            }
            while next < b.draws.len() && b.groups[b.draws[next].group as usize].draw as usize <= di {
                let d = &b.draws[next];
                next += 1;
                let group = &b.groups[d.group as usize];
                chunk.draw_bent(&BentDraw {
                mesh: piece_mesh,
                submesh: d.piece,
                bounds: bounds[d.group as usize],
                material: draw_material[group.draw as usize],
                first_copy: d.first_copy,
                copies: d.copies,
                radius: group.radius,
                batch: d.batch,
                    lods: &d.lods[..d.lod_count as usize],
                });
            }
        }
    }
    chunk.seal(); // counted here, on the job, not on the frame thread
    chunk
}

// ---- hand-offs without allocation on the main thread ---------------------------

/// A list one side fills and the other takes whole. Both sides keep their
/// vectors, so a hand-off allocates nothing once the capacities have settled.
struct Handoff<T> {
    list: Mutex<Vec<T>>,
    signal: Condvar,
}

impl<T> Handoff<T> {
    fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Handoff { list: Mutex::new(Vec::with_capacity(capacity)), signal: Condvar::new() })
    }
}

struct Prepared {
    id: SectorId,
    generation: u32,
    chunk: SharedChunk,
}

/// Chunks the renderer may hold unfinished at once while paced (one uploading, one behind it).
const HAND_OVER_AT_ONCE: usize = 2;

enum Tracked {
    /// The package is with a job, being turned into a chunk.
    Preparing(u32),
    Chunk(ChunkId),
}

/// Frees what the renderer and the main thread are done with, off the main thread.
enum Trash {
    Render(#[allow(dead_code)] Garbage),
    Chunk(#[allow(dead_code)] SharedChunk),
}

struct Flight {
    streamer: Streamer,
    loader: WorldLoader,
    renderer: Renderer,
    jobs: Jobs,
    assets: Arc<Assets>,
    cfg: StreamConfig,
    index: SectorIndex,
    tracked: HashMap<SectorId, Tracked>,
    /// The radii before the Loading cover widened them, and the square's last pending count (`square_pending`).
    cover_radii: Option<(f64, f64)>,
    cover_waiting: usize,
    generation: u32,
    prepared: Arc<Handoff<Prepared>>,
    trash: Arc<Handoff<Trash>>,
    // Scratch, sized once.
    fresh: Vec<SectorId>,
    gone: Vec<SectorId>,
    arrived: Vec<Prepared>,
    garbage: Vec<Garbage>,
    need: Vec<SectorId>,
    worst_update_ms: f64,
    /// Sectors needed and not drawn in a checked frame, one record each (`tally_late`); sized at start, never grows in a frame.
    late_tally: Vec<LateSector>,
    /// Per sector, the streamer clock when its package arrived, when its chunk went to the renderer, when the
    /// chunk was first seen drawn, and when the sector first came inside the load radius (NaN until it happens).
    stages: HashMap<SectorId, [f64; 4]>,
    /// While driving (`ots play`'s frame loop): prepared chunks go to the renderer nearest-first, a few at
    /// a time, so a far sector's upload never stands in front of a needed one. False while loading.
    pub(crate) paced: bool,
    /// The frame loop has begun: sectors coming into the load radius are timed (`head_start_line`).
    pub(crate) driving: bool,
    /// `ui::route::set_count` at the last [`Self::follow_shown_route`].
    route_seen: u64,
    /// Worst main-thread milliseconds of each part of `stream`: streamer update, new sectors and
    /// sectors that left, finished chunks, plant ring. Printed by `ots play` to name a late frame.
    pub(crate) stream_worst: [f64; 4],
    /// Small plants around the camera (see `detail_ring.rs`).
    ring: detail_ring::Ring,
    /// `ots play`: chunks prepared before the streamer asked (see `head_start.rs`).
    early: Option<Arc<head_start::HeadStart>>,
}

impl Flight {
    /// Sectors within the load radius of `cam`: the ones that must be drawn.
    fn needed(&mut self, cam: WorldPos) {
        self.need.clear();
        let c = cam.sector();
        let reach = (self.cfg.load_radius / SECTOR_SIZE).ceil() as i32 + 1;
        for z in c.z - reach..=c.z + reach {
            for x in c.x - reach..=c.x + reach {
                let id = SectorId::new(x, z);
                if self.index.contains(id) && id.ground_distance(cam) <= self.cfg.load_radius {
                    self.need.push(id);
                    if self.driving {
                        let now = self.streamer.now();
                        let stage = self.stages.entry(id).or_insert([f64::NAN; 4]);
                        if stage[3].is_nan() {
                            stage[3] = now;
                        }
                    }
                }
            }
        }
    }

    /// R29a (firstjob-complete): sectors overlapping the square of half-size `half` about `cam` that are not drawn yet.
    /// While `cover` (the full-screen Loading cover), the streamer reaches the square's corners (half x sqrt 2) so every one of
    /// them is asked for; the radii go back when the cover is gone. The load radius is only 2500 / 3500 m at the low view steps.
    pub(crate) fn square_pending(&mut self, cam: WorldPos, half: f64, cover: bool) -> usize {
        let (load, unload) = (self.streamer.config().load_radius, self.streamer.config().unload_radius);
        if cover {
            let want = (half * std::f64::consts::SQRT_2).ceil() + 1.0;
            if load < want {
                self.cover_radii = Some((load, unload));
                self.streamer.set_radii(want, unload.max(want + 2000.0));
                println!("career: loading: sector force started, square half {half:.0} m, load radius {load:.0} -> {want:.0} m");
            }
        } else if let Some((l, u)) = self.cover_radii.take() {
            self.streamer.set_radii(l, u);
        }
        let c = [cam.0.x, cam.0.z];
        let (x0, x1) = (((c[0] - half) / SECTOR_SIZE).floor() as i32, ((c[0] + half) / SECTOR_SIZE).floor() as i32);
        let (z0, z1) = (((c[1] - half) / SECTOR_SIZE).floor() as i32, ((c[1] + half) / SECTOR_SIZE).floor() as i32);
        let mut waiting = 0;
        for z in z0..=z1 {
            for x in x0..=x1 {
                let id = SectorId::new(x, z);
                if self.index.contains(id) && !matches!(self.tracked.get(&id), Some(Tracked::Chunk(k)) if self.renderer.chunk_ready(*k) || self.renderer.chunk_failed(*k)) {
                    waiting += 1;
                }
            }
        }
        if cover && waiting != self.cover_waiting {
            println!("career: loading: {waiting} sectors of the square still to load");
            self.cover_waiting = waiting;
        }
        if waiting == 0 && self.cover_waiting == 0 {
            println!("career: loading: sector force finished");
            self.cover_waiting = usize::MAX;
        }
        waiting
    }

    /// How many of the needed sectors are not drawn yet.
    fn not_drawn(&mut self, cam: WorldPos) -> usize {
        self.needed(cam);
        self.need.iter().filter(|id| !matches!(self.tracked.get(id), Some(Tracked::Chunk(c)) if self.renderer.chunk_ready(*c) || self.renderer.chunk_failed(*c))).count()
    }

    /// The needed sectors not drawn at the last [`Self::not_drawn`]: what each waits for and how far
    /// inside the load radius it is (the late-frame lines of `ots play`).
    pub(crate) fn late_detail(&self, cam: WorldPos) -> String {
        let mut s = String::new();
        for id in &self.need {
            let state = match self.tracked.get(id) {
                Some(Tracked::Chunk(c)) if self.renderer.chunk_ready(*c) || self.renderer.chunk_failed(*c) => continue,
                Some(Tracked::Chunk(_)) => "uploading",
                Some(Tracked::Preparing(_)) => "preparing",
                None => "not asked for",
            };
            s += &format!(" ({}, {}) {state}, {:.0} m inside the radius;", id.x, id.z, self.cfg.load_radius - id.ground_distance(cam));
            // Where the time went (streamer clock, seconds): queued, load began, package back, chunk handed to the renderer.
            let st = self.streamer.stamps(*id).unwrap_or([f64::NAN; 4]);
            let sg = self.stages.get(id).copied().unwrap_or([f64::NAN; 4]);
            let now = self.streamer.now();
            s += &format!(
                " [queued {:.2} s ago at {:.0} m from the camera, waited {:.2} s for a load slot, load {:.2} s, prepare {:.2} s, upload so far {:.2} s; {} loads in flight, {} queued, {:.1} MiB waiting for upload]",
                now - st[0], st[3], st[1] - st[0], st[2] - st[1], sg[1] - sg[0], now - sg[1], self.streamer.in_flight(), self.streamer.queued_count(), self.renderer.pending_upload_bytes() as f64 / 1048576.0
            );
        }
        s
    }

    /// Adds this checked frame to the late record of every needed sector not drawn (after [`Self::not_drawn`]).
    /// `span` is the run time this check stands for. Nothing is allocated unless a new sector turns up
    /// (the list is sized at the start; a full list drops the newcomers).
    pub(crate) fn tally_late(&mut self, time_s: f64, span: f64) {
        for id in &self.need {
            let state = match self.tracked.get(id) {
                Some(Tracked::Chunk(c)) if self.renderer.chunk_ready(*c) || self.renderer.chunk_failed(*c) => continue,
                Some(Tracked::Chunk(_)) => "uploading",
                Some(Tracked::Preparing(_)) => "preparing",
                None => "not asked for",
            };
            let stamps = self.streamer.stamps(*id).unwrap_or([f64::NAN; 4]);
            let mut stages = self.stages.get(id).copied().unwrap_or([f64::NAN; 4]);
            if stages[1].is_nan() {
                stages[1] = self.streamer.now(); // not handed over yet: prepare so far
            }
            if let Some(r) = self.late_tally.iter_mut().find(|r| r.id == *id) {
                (r.last_s, r.late_s, r.frames, r.stamps, r.stages, r.last_state) = (time_s, r.late_s + span, r.frames + 1, stamps, stages, state);
            } else if self.late_tally.len() < self.late_tally.capacity() {
                self.late_tally.push(LateSector { id: *id, first_s: time_s, last_s: time_s, late_s: span, frames: 1, stamps, stages, last_state: state });
            }
        }
    }

    /// The summary of every late sector of the run (the late-frame lines are capped at 16): count, first and
    /// last time, then each sector worst first, with where its time went (queue wait, load, prepare, upload).
    pub(crate) fn late_summary(&self) -> String {
        if self.late_tally.is_empty() {
            return "late sectors: none".into();
        }
        let mut v = self.late_tally.clone();
        v.sort_by(|a, b| b.late_s.total_cmp(&a.late_s));
        let first = v.iter().map(|r| r.first_s).fold(f64::INFINITY, f64::min);
        let last = v.iter().map(|r| r.last_s).fold(f64::NEG_INFINITY, f64::max);
        let mut s = format!("late sectors: {} sectors, first late at {first:.2} s, last at {last:.2} s; worst first (sector: seconds late over frames, first-last time, state at the end, queue wait / load / prepare s; last stamps):", v.len());
        for r in v.iter().take(24) {
            let (st, sg) = (r.stamps, r.stages);
            s += &format!("\n  ({}, {}): {:.2} s over {} frames, {:.2}-{:.2} s, {}, waited {:.2} / load {:.2} / prepare {:.2} s so far, {:.0} m from the camera", r.id.x, r.id.z, r.late_s, r.frames, r.first_s, r.last_s, r.last_state, st[1] - st[0], st[2] - st[1], sg[1] - sg[0], st[3]);
        }
        s
    }

    /// The line of the run's summary about head start: for every sector that came inside the load radius
    /// while driving, the seconds between its chunk being drawn and the sector being needed (negative:
    /// late), with the smallest few and the median.
    pub(crate) fn head_start_line(&self) -> String {
        // The sectors drawn in the very first frame were loaded before the drive began: they have no head start to measure.
        let first = self.stages.values().map(|s| s[2]).filter(|t| t.is_finite()).fold(f64::INFINITY, f64::min);
        let at_start = self.stages.values().filter(|s| s[2].is_finite() && s[2] <= first + 1e-9).count();
        let mut v: Vec<(f64, SectorId)> = self.stages.iter().filter(|(_, s)| s[3].is_finite() && s[2] > first + 1e-9).map(|(id, s)| (s[3] - s[2], *id)).collect();
        let waiting = self.stages.values().filter(|s| s[3].is_finite() && s[2].is_nan()).count();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        let low: Vec<String> = v.iter().take(3).map(|(h, id)| format!("({}, {}) {h:.1} s", id.x, id.z)).collect();
        format!(
            "head start of {} sectors that arrived after the first frame ({at_start} were drawn in it) (seconds drawn before needed, negative is late): smallest {}; median {:.1} s; {waiting} needed and never drawn",
            v.len(),
            low.join(", "),
            v.get(v.len() / 2).map_or(f64::NAN, |x| x.0)
        )
    }

    /// How many of the sectors of the last [`Self::not_drawn`] the renderer has set aside
    /// because a scene array is full: they are not drawn, and they are not late either.
    pub(crate) fn not_placed(&self) -> usize {
        self.need.iter().filter(|id| matches!(self.tracked.get(id), Some(Tracked::Chunk(c)) if self.renderer.chunk_failed(*c))).count()
    }

    /// The line and the failure for sectors the renderer could not place; `lost_frames` counts
    /// the checked frames with a needed sector set aside.
    pub(crate) fn placement_report(&self, lost_frames: u64, failures: &mut Vec<String>) {
        let (errors, waiting) = (self.renderer.stream_errors(), self.renderer.chunks_waiting());
        println!("sectors the renderer could not place (a scene array was full): {errors} set aside in all, {waiting} still waiting at the end; {lost_frames} checked frames had a needed sector missing");
        if lost_frames > 0 || waiting > 0 {
            failures.push(format!("{lost_frames} checked frames had a needed sector the renderer could not place ({errors} set aside, {waiting} still waiting)"));
        }
    }

    /// One step of streaming: the streamer decides, fresh packages go to jobs,
    /// finished chunks go to the renderer, unloaded sectors leave it.
    fn stream(&mut self, cam: WorldPos, velocity: DVec3, dt: f64) -> Result<()> {
        wts_trace::span!("fly stream");
        let t = Instant::now();
        self.streamer.update(cam, velocity, dt, &mut self.loader);
        self.worst_update_ms = self.worst_update_ms.max(t.elapsed().as_secs_f64() * 1e3);
        let mut part = t;
        let mut lap = |k: usize, worst: &mut [f64; 4]| {
            let now = Instant::now();
            worst[k] = worst[k].max((now - part).as_secs_f64() * 1e3);
            part = now;
        };
        lap(0, &mut self.stream_worst);

        self.fresh.extend(self.loader.take_fresh());
        for id in self.fresh.drain(..) {
            let Some(pkg) = self.loader.package(id) else { continue };
            // A sector that came back replaces what was there.
            if let Some(Tracked::Chunk(old)) = self.tracked.get(&id) {
                self.renderer.remove_chunk(*old);
            }
            self.generation += 1;
            let generation = self.generation;
            self.tracked.insert(id, Tracked::Preparing(generation));
            self.stages.insert(id, [self.streamer.now(), f64::NAN, f64::NAN, f64::NAN]);
            if self.early.as_ref().is_some_and(|e| e.claim(id, generation)) {
                continue;
            }
            let (pkg, assets, out) = (pkg.clone(), self.assets.clone(), self.prepared.clone());
            let jobs = self.jobs.clone();
            self.jobs.spawn_at(Priority::Streaming, "fly chunk", move || {
                let chunk = prepare(&pkg, &assets, &jobs);
                out.list.lock().unwrap().push(Prepared { id, generation, chunk });
            });
        }

        // Sectors the streamer no longer holds leave the renderer.
        for (id, _) in self.tracked.iter() {
            if self.streamer.state(*id) != Some(SectorState::Ready) {
                self.gone.push(*id);
            }
        }
        for id in self.gone.drain(..) {
            if let Some(Tracked::Chunk(c)) = self.tracked.remove(&id) {
                self.renderer.remove_chunk(c);
            }
        }

        lap(1, &mut self.stream_worst);
        // Chunks the jobs finished.
        if let Ok(mut list) = self.prepared.list.try_lock() {
            self.arrived.append(&mut list);
        }
        let mut stale = false;
        {
            wts_trace::span!("fly hand-over");
            // Chunks the renderer still has to upload. While paced, only a few are in its queue at once and
            // the nearest waiting one goes next: the renderer takes them in the order they come, so a
            // burst of sectors (a grid corner) would otherwise upload in arrival order, a needed one last.
            let mut in_renderer = if self.paced {
                self.tracked.values().filter(|t| matches!(t, Tracked::Chunk(c) if !self.renderer.chunk_ready(*c) && !self.renderer.chunk_failed(*c))).count()
            } else {
                0
            };
            loop {
                let mut best: Option<(usize, f64)> = None;
                let mut i = 0;
                while i < self.arrived.len() {
                    let (id, generation) = (self.arrived[i].id, self.arrived[i].generation);
                    if !matches!(self.tracked.get(&id), Some(Tracked::Preparing(g)) if *g == generation) {
                        let p = self.arrived.remove(i);
                        if let Ok(mut t) = self.trash.list.lock() {
                            t.push(Trash::Chunk(p.chunk));
                            stale = true;
                        }
                        continue;
                    }
                    let d = id.ground_distance(cam);
                    if !self.paced || best.is_none_or(|(_, b)| d < b) {
                        best = Some((i, d));
                        if !self.paced {
                            break;
                        }
                    }
                    i += 1;
                }
                let Some((i, _)) = best else { break };
                if self.paced && in_renderer >= HAND_OVER_AT_ONCE {
                    break;
                }
                let p = self.arrived.remove(i);
                let chunk = self.renderer.add_chunk_shared(p.id, p.chunk)?;
                self.tracked.insert(p.id, Tracked::Chunk(chunk));
                self.stages.entry(p.id).or_insert([f64::NAN; 4])[1] = self.streamer.now();
                in_renderer += 1;
            }
            let now = self.streamer.now();
            for (id, t) in &self.tracked {
                if let Tracked::Chunk(c) = t
                    && let Some(s) = self.stages.get_mut(id)
                    && s[2].is_nan()
                    && self.renderer.chunk_ready(*c)
                {
                    s[2] = now;
                }
            }
        }
        if stale {
            self.trash.signal.notify_one();
        }
        lap(2, &mut self.stream_worst);
        self.detail_ring(cam)?;
        lap(3, &mut self.stream_worst);
        Ok(())
    }

    /// Spent payloads go to the thread that frees them.
    /// The streamer plans along the route the maps show (the job's, or the player's): sectors on the next
    /// few km of it are requested long before the truck's heading would ask for them, so a turn in the
    /// road does not leave a sector to be built and uploaded in the last seconds. Cheap when the route
    /// has not changed; a new route is copied once (a few hundred points).
    pub(crate) fn follow_shown_route(&mut self) {
        let count = crate::ui::route::set_count();
        if count == self.route_seen {
            return;
        }
        wts_trace::span!("fly follow route");
        self.route_seen = count;
        let mut pts: Vec<[f64; 2]> = Vec::new();
        crate::ui::route::with_line(&mut |line, _, _| pts.extend(line.iter().map(|p| [f64::from(p[0]), f64::from(p[1])])));
        // The reach must keep every loaded sector within f32 render offsets of the camera (see `Streamer::set_route_config`).
        let fixed = RouteConfig::default();
        let room = wts_stream::pos::MAX_RENDER_OFFSET - fixed.corridor_m - self.cfg.load_radius - fixed.keep_margin_m - SECTOR_SIZE;
        if pts.len() < 2 || room < 1000.0 {
            self.streamer.clear_route();
            return;
        }
        self.streamer.set_route_config(RouteConfig { ahead_m: fixed.ahead_m.min(room), behind_m: fixed.behind_m.min(room), ..fixed });
        self.streamer.set_route(&pts);
    }

    /// Who holds decoded meshes on the CPU right now (the `mem-sites` report).
    #[cfg(feature = "mem-sites")]
    pub(crate) fn mem_holders(&self) -> String {
        let m = |b: u64| b as f64 / 1048576.0;
        let (rm, rb) = self.renderer.mesh_cpu_held();
        let (ic, ib) = self.renderer.incoming_cpu_held();
        let (pc, pb) = self.prepared.list.lock().map(|l| (l.len(), l.iter().map(|p| p.chunk.cpu_bytes()).sum::<u64>())).unwrap_or_default();
        let trash = self.trash.list.lock().map(|l| l.len()).unwrap_or_default();
        let (er, ed, eb) = self.early.as_ref().map(|e| e.held()).unwrap_or_default();
        format!("renderer meshes waiting {rm} ({:.0} MiB), incoming chunks {ic} ({:.0} MiB), prepared {pc} ({:.0} MiB), trash {trash}, garbage {}, head start running {er} done {ed} ({:.0} MiB), tracked {}", m(rb), m(ib), m(pb), self.garbage.len(), m(eb), self.tracked.len())
    }

    fn empty_garbage(&mut self) {
        self.renderer.take_garbage(&mut self.garbage);
        if self.garbage.is_empty() {
            return;
        }
        if let Ok(mut t) = self.trash.list.lock() {
            t.extend(self.garbage.drain(..).map(Trash::Render));
        }
        self.trash.signal.notify_one();
    }
}

fn camera(position: [f64; 3], yaw_deg: f64, pitch_down_deg: f64, fov: f32) -> Camera {
    Camera { position, yaw: yaw_deg, pitch: pitch_down_deg, fov_y: fov, near: 0.1, roll: 0.0 }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1048576.0
}

fn save_shot(jobs: &Jobs, renderer: &mut Renderer, path: PathBuf, wait: bool) -> Result<()> {
    let rgba = renderer.read_rgba()?;
    if wait {
        write_png(&path, frame_w(), frame_h(), &rgba)?;
        println!("shot {}", path.display());
    } else {
        jobs.spawn_at(Priority::Background, "fly shot", move || match write_png(&path, frame_w(), frame_h(), &rgba) {
            Ok(()) => println!("shot {}", path.display()),
            Err(e) => eprintln!("shot {}: {e:#}", path.display()),
        });
    }
    Ok(())
}

pub fn fly(c: &Common, mut args: Vec<String>) -> Result<()> {
    let main_entered = os::seconds_since_process_start();
    os::raise_frame_thread();
    let started = Instant::now();
    let since_start = |now: Instant| main_entered + now.duration_since(started).as_secs_f64();

    let route_path = PathBuf::from(take(&mut args, "--route").unwrap_or_else(|| "bench/route-ats-gate.json".into()));
    let speed: Option<f64> = take(&mut args, "--speed").map(|s| s.parse()).transpose().context("--speed")?;
    let view_step: u32 = take(&mut args, "--view").map(|s| s.parse()).transpose().context("--view")?.unwrap_or(2);
    if view_step > 4 {
        bail!("--view takes 0..4");
    }
    let log_path = PathBuf::from(take(&mut args, "--log").unwrap_or_else(|| format!("out/fly/view{view_step}.json")));
    let shots = PathBuf::from(take(&mut args, "--shots").unwrap_or_else(|| format!("out/fly/view{view_step}")));
    let no_shots = flag(&mut args, "--no-shots");
    let gpu_bend = flag(&mut args, "--gpu-bend");
    let bend_audit = flag(&mut args, "--bend-audit");
    let spots: Vec<f64> = take(&mut args, "--spots").map(|a| a.split(',').map(|m| m.trim().parse::<f64>()).collect::<Result<_, _>>()).transpose().context("--spots")?.unwrap_or_default();
    let with_bus = flag(&mut args, "--bus");
    let cook = take(&mut args, "--cook").map_or_else(|| wts_cook::all::cache_dir(), PathBuf::from);
    let sector_cache = take(&mut args, "--sector-cache").map_or_else(|| wts_formats::cache_root::dir("wts-world"), PathBuf::from);
    let budget_gib: f64 = take(&mut args, "--budget-gib").and_then(|a| a.parse().ok()).unwrap_or([2.0, 2.0, 2.0, 4.0, 5.0][view_step as usize]);
    let lookahead: f64 = take(&mut args, "--lookahead").and_then(|a| a.parse().ok()).unwrap_or(StreamConfig::default().lookahead_s);
    let upload_mib: u64 = take(&mut args, "--upload-mib").and_then(|a| a.parse().ok()).unwrap_or(4);
    // Measuring aid: the GPU budget of streamed textures, in place of the view step's own.
    let texture_mib: Option<u64> = take(&mut args, "--texture-mib").and_then(|a| a.parse().ok());
    let reserve_scale: f64 = take(&mut args, "--reserve-scale").and_then(|a| a.parse().ok()).unwrap_or(RESERVE_SCALE[view_step as usize]);
    let max_seconds: f64 = take(&mut args, "--max-seconds").and_then(|a| a.parse().ok()).unwrap_or(f64::INFINITY);
    let deadline: u64 = take(&mut args, "--deadline").and_then(|a| a.parse().ok()).unwrap_or(575);
    // Longest wait for a parked spot to go calm, seconds (a loaded PC needs more than 30).
    let settle: f64 = take(&mut args, "--settle").and_then(|a| a.parse().ok()).unwrap_or(30.0);
    let shot_at = take(&mut args, "--at").map(|a| floats(&a, 3, "--at")).transpose()?.map_or(VIEW_B.0, |v| [v[0], v[1], v[2]]);
    let shot_look = take(&mut args, "--look").map(|a| floats(&a, 2, "--look")).transpose()?.map_or(VIEW_B.1, |v| [v[0], v[1]]);
    let shot_fov: f32 = take(&mut args, "--fov").and_then(|a| a.parse().ok()).unwrap_or(FOV);
    let gpu_times = take(&mut args, "--gpu-times").map(PathBuf::from);
    let time_args: Vec<String> = ["--time", "--time-rate"].iter().filter_map(|n| take(&mut args, n).map(|v| [n.to_string(), v])).flatten().collect();
    let gpu_bands = flag(&mut args, "--gpu-bands");
    let gpu_spots: Vec<f64> = take(&mut args, "--gpu-spots").map(|a| a.split(',').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>()).transpose().context("--gpu-spots")?.unwrap_or_default();
    let gpu_frames: usize = take(&mut args, "--gpu-frames").and_then(|a| a.parse().ok()).unwrap_or(240);
    let gpu_shots = take(&mut args, "--gpu-shots").map(PathBuf::from);
    if gpu_times.is_none() && (gpu_bands || !gpu_spots.is_empty()) {
        bail!("--gpu-bands and --gpu-spots need --gpu-times FILE");
    }
    if !args.is_empty() {
        bail!("unknown arguments: {args:?}");
    }
    // The hard deadline: nothing below can keep the process alive past it.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(deadline));
        eprintln!("ots fly: hard deadline of {deadline} s reached, stopping");
        std::process::exit(3);
    });

    wts_trace::load::mark("args parsed");
    let mut route = Route::load(&route_path)?;
    wts_trace::load::mark("route loaded");
    if let Some(s) = speed {
        route.speed_scale = s;
    }
    let vfs = Arc::new(Vfs::open(&c.game).with_context(|| c.game.display().to_string())?);
    wts_trace::load::mark("game archives opened");
    let defs = Arc::new(WorldDefs::load(&vfs));
    wts_trace::load::mark("world defs loaded");
    let jobs = Jobs::new(c.jobs);
    let io = Io::new(&jobs, 0);
    wts_trace::load::mark("jobs + io started");
    let store_index = cook.join("index.wtsi");
    let builder = SectorBuilder::new(vfs.clone(), defs, &store_index, &jobs, &route.map, &sector_cache)?;
    wts_trace::load::mark("sector builder opened");
    let index = SectorIndex::from_ids(builder.sectors());
    let cfg = StreamConfig {
        load_radius: LOAD_RADIUS[view_step as usize],
        unload_radius: UNLOAD_RADIUS[view_step as usize],
        lookahead_s: lookahead,
        budget_bytes: (budget_gib * 1073741824.0) as u64,
        ..StreamConfig::default()
    };
    let streamer = Streamer::new(&index, cfg.clone());
    let loader = WorldLoader::new(builder, &jobs, Some(io.clone()));
    let assets = Arc::new(Assets {
        store: Store::open(&store_index)?,
        materials: Mutex::new(HashMap::new()),
        textures: Shelf::default(),
        models: Shelf::default(),
        missing_models: AtomicU32::new(0),
        missing_textures: AtomicU32::new(0),
        missing_materials: AtomicU32::new(0),
        missing_material_names: Default::default(),
        gpu_bend,
        generated: Generated { bend_audit: bend_audit.then(Default::default), ..Default::default() },
    });
    let setup_s = since_start(Instant::now());
    wts_trace::load::mark("streamer + loader + store ready");

    let view = ViewDistance::from_step(view_step);
    let d = RESERVE_BASE;
    let scale = |n: u32| (f64::from(n) * reserve_scale).min(f64::from(u32::MAX)) as u32;
    let reserve = ArenaReserve {
        vertices: scale(d.vertices),
        indices: scale(d.indices),
        meshlets: scale(d.meshlets),
        meshlet_vertices: scale(d.meshlet_vertices),
        meshlet_triangles: scale(d.meshlet_triangles),
        draws: scale(d.draws),
        instances: scale(d.instances),
        materials: d.materials,
    };
    let config = RenderConfig { view, upload_bytes_per_frame: upload_mib << 20, reserve: Some(reserve), defer_drops: true, texture_budget: texture_mib.map(|m| m << 20), ..RenderConfig::default() };
    let renderer = Renderer::with_config(Options { width: frame_w(), height: frame_h(), supersample: 1, mesh_shaders: None, lod_pixels: 1.0 }, config)?;
    let renderer_s = since_start(Instant::now());
    wts_trace::load::mark("renderer ready");
    println!(
        "ots fly: route {} ({:.1} km, {:.0} s at speed x{}), view step {} ({}), {}x{}, {} ({}), load radius {:.0} m, unload {:.0} m, look-ahead {:.0} s, package budget {:.0} GiB, texture budget {:.0} MiB, upload {} MiB per frame, {} workers",
        route.name,
        route.measured_m() / 1000.0,
        route.duration_s(),
        route.speed_scale,
        view_step,
        view.name(),
        frame_w(),
        frame_h(),
        renderer.device_name(),
        if renderer.mesh_shaders() { "mesh shaders" } else { "indexed draws" },
        cfg.load_radius,
        cfg.unload_radius,
        cfg.lookahead_s,
        budget_gib,
        mib(renderer.texture_budget()),
        upload_mib,
        jobs.worker_count(),
    );
    println!("curve models and road templates: {}", if gpu_bend { "bent in the vertex stage (--gpu-bend)" } else { "bent on the CPU when a sector's meshes are decoded" });

    // Data bus: the channels are always published; the server only with --bus.
    let bus = wts_bus::Bus::new();
    let mut pub_camera = bus.register::<wts_bus::Camera>(wts_bus::ChannelDesc::state(wts_bus::CAMERA.0, wts_bus::CAMERA.1)).map_err(|e| anyhow::anyhow!("bus: {e:?}"))?;
    let mut pub_frame = bus.register::<wts_bus::FrameStats>(wts_bus::ChannelDesc::state(wts_bus::FRAME_STATS.0, wts_bus::FRAME_STATS.1)).map_err(|e| anyhow::anyhow!("bus: {e:?}"))?;
    let mut pub_stream = bus.register::<wts_bus::StreamState>(wts_bus::ChannelDesc::state(wts_bus::STREAM_STATE.0, wts_bus::STREAM_STATE.1)).map_err(|e| anyhow::anyhow!("bus: {e:?}"))?;
    let _server = if with_bus { Some(wts_bus::Server::start(&bus, wts_bus::ServerConfig::default()).context("bus server")?) } else { None };

    // The thread that frees spent payloads.
    let trash: Arc<Handoff<Trash>> = Handoff::new(1 << 16);
    {
        let trash = trash.clone();
        std::thread::Builder::new().name("fly-free".into()).spawn(move || {
            let mut mine: Vec<Trash> = Vec::with_capacity(1 << 16);
            loop {
                {
                    let mut list = trash.list.lock().unwrap();
                    while list.is_empty() {
                        list = trash.signal.wait(list).unwrap();
                    }
                    std::mem::swap(&mut *list, &mut mine);
                }
                mine.clear();
            }
        })?;
    }

    // Time of day (--time HH:MM); without it the fixed 1:00 pm frame, as before.
    let mut renderer = renderer;
    crate::daynight::DayNight::new(&vfs, &mut time_args.clone(), None)?.frame(&mut renderer, 0.0, None);
    let mut f = Flight {
        streamer,
        loader,
        renderer,
        jobs,
        assets,
        cfg: cfg.clone(),
        index,
        tracked: HashMap::with_capacity(1024),
        cover_radii: None,
        cover_waiting: usize::MAX,
        generation: 0,
        prepared: Handoff::new(256),
        trash,
        fresh: Vec::with_capacity(256),
        gone: Vec::with_capacity(256),
        arrived: Vec::with_capacity(256),
        garbage: Vec::with_capacity(1 << 16),
        need: Vec::with_capacity(256),
        worst_update_ms: 0.0,
        late_tally: Vec::with_capacity(256),
        stages: HashMap::with_capacity(1024),
        paced: false,
        driving: false,
        route_seen: 0,
        stream_worst: [0.0; 4],
        ring: detail_ring::Ring::new(),
        early: None,
    };

    // ---- start-up: stand at the route start until everything around it is drawn
    let (mut cursor, mut look_cursor) = (0usize, 0usize);
    let (p0, _) = route.at(0.0, &mut cursor);
    let eye0 = [p0[0], p0[1] + route.camera_height_m, p0[2]];
    let start = WorldPos::new(eye0[0], eye0[1], eye0[2]);
    f.renderer.set_camera_hint(eye0);
    wts_trace::load::mark("first sector set requested");
    let mut drawable: std::collections::HashSet<SectorId> = std::collections::HashSet::new();
    loop {
        f.stream(start, DVec3::ZERO, 1.0 / 60.0)?;
        f.renderer.flush_uploads()?;
        f.empty_garbage();
        if wts_trace::load::enabled() {
            for (id, t) in f.tracked.iter() {
                if matches!(t, Tracked::Chunk(c) if f.renderer.chunk_ready(*c)) && drawable.insert(*id) {
                    let d = id.ground_distance(start);
                    wts_trace::load::span_since("chunk drawable", wts_trace::load::now(), [d as u64, 0, 0], || format!("{},{}", id.x, id.z));
                }
            }
        }
        if f.not_drawn(start) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let start_sectors = f.need.len();
    wts_trace::load::mark("all start sectors drawn");
    if wts_trace::load::enabled() {
        let tex = f.renderer.texture_stats();
        let mem = f.renderer.gpu_memory();
        wts_trace::load::span_since("texture stats", wts_trace::load::now(), [tex.resident_bytes, tex.full_bytes, u64::from(tex.textures)], String::new);
        wts_trace::load::span_since("gpu memory", wts_trace::load::now(), [mem.arena_used, mem.arena_capacity, mem.allocated], String::new);
        wts_trace::load::span_since("start", wts_trace::load::now(), [start_sectors as u64, cfg.load_radius as u64, 0], || format!("{},{}", start.sector().x, start.sector().z));
    }
    let cached_start = f.loader.log().iter().filter(|r| r.cached).count();
    let built_start = f.loader.log().len() - cached_start;
    let drawn_s = since_start(Instant::now());
    f.worst_update_ms = 0.0;

    // ---- measuring at parked spots instead of the flight
    if let (Some(path), false) = (&gpu_times, gpu_spots.is_empty()) {
        let mut out = format!(
            "info\trun\tdevice\t{} ({})\ninfo\trun\tpicture\t{}x{}, view step {view_step}, {gpu_frames} frames per config\n",
            f.renderer.device_name(),
            if f.renderer.mesh_shaders() { "mesh shaders" } else { "indexed draws" },
            frame_w(),
            frame_h(),
        );
        for &at in &gpu_spots {
            let (mut c0, mut c1) = (0usize, 0usize);
            let (p, _) = route.at(at, &mut c0);
            let (ahead, _) = route.at(at + route.look_ahead_m, &mut c1);
            let dv = DVec3::from(ahead) - DVec3::from(p);
            let fwd = dv.try_normalize().unwrap_or(DVec3::NEG_Z);
            let eye = [p[0], p[1] + route.camera_height_m, p[2]];
            let (yaw, pitch) = (fwd.x.atan2(-fwd.z).to_degrees(), -fwd.y.clamp(-1.0, 1.0).asin().to_degrees());
            let cam = camera(eye, yaw, pitch, FOV);
            let pos = WorldPos::new(eye[0], eye[1], eye[2]);
            let t = Instant::now();
            let (mut calm, mut frames) = (0u32, 0u32);
            while calm < 64 && t.elapsed().as_secs_f64() < 60.0 {
                f.stream(pos, DVec3::ZERO, 1.0 / 60.0)?;
                f.renderer.render(&cam)?;
                f.empty_garbage();
                frames += 1;
                calm = if f.not_drawn(pos) == 0 && f.streamer.in_flight() == 0 && f.renderer.streaming_idle() { calm + 1 } else { 0 };
            }
            let scope = format!("spot {at:.0} m");
            out += &format!("info\t{scope}\tcamera\teye {eye:?} yaw {yaw:.2} pitch {pitch:.2} fov {FOV}\n");
            out += &format!("info\t{scope}\tsettled\t{} after {frames} frames, {:.1} s; {} sectors in the load radius, {} not drawn\n", if calm >= 64 { "calm" } else { "NOT calm" }, t.elapsed().as_secs_f64(), f.need.len(), f.not_drawn(pos));
            out += &gputimes::measure_spot(&mut f.renderer, &cam, &scope, gpu_frames, gpu_shots.as_deref(), (frame_w(), frame_h()))?;
            println!("measured {scope} ({:.1} s since start)", since_start(Instant::now()));
            gputimes::save(path, &out)?;
        }
        println!("gpu times: {}", path.display());
        let Flight { renderer, jobs, .. } = f;
        drop(renderer);
        io.shutdown();
        jobs.shutdown();
        std::process::exit(0);
    }

    // ---- the flight
    let length = route.measured_m();
    let seconds = route.duration_s().min(max_seconds);
    let capacity = ((seconds * LOG_FPS) as usize + 4096).min(8 << 20);
    let mut total_ms: Vec<f32> = Vec::with_capacity(capacity);
    let mut route_m: Vec<f32> = Vec::with_capacity(capacity);
    const NAMES: [&str; 6] = ["cpu", "gpu", "stream", "upload", "sectors_loaded", "sectors_loading"];
    let mut columns: Vec<Vec<f32>> = NAMES.iter().map(|_| Vec::with_capacity(capacity)).collect();
    let mut dropped = 0u64;
    let mut recorder = match &gpu_times {
        Some(path) => Some(gputimes::Recorder::new(&mut f.renderer, path.clone(), gpu_bands, capacity)?),
        None => None,
    };

    let (mut s, mut time_s, mut dt) = (0.0f64, 0.0f64, 1.0 / 60.0);
    let mut forward = [0.0, 0.0, -1.0];
    let mut prev = p0;
    let mut n = 0u64;
    let mut next_shot = 60.0f64;
    let (mut peak_gpu, mut late_frames, mut late_checks, mut lost_frames) = (0u64, 0u64, 0u64, 0u64);
    let mut peak_usage = [0u32; 8];
    let mut late: Vec<SectorId> = Vec::with_capacity(256);
    let mut first_frame_s = 0.0;
    let mut peak_loaded = 0usize;
    while s < length && time_s < max_seconds {
        let frame_start = Instant::now();
        let frame_zone = wts_trace::tracy_client::span!("fly frame");
        // The pose, as `wts_bench::runner::fly` defines it.
        let (p, speed) = route.at(s, &mut cursor);
        let (ahead, _) = route.at(s + route.look_ahead_m, &mut look_cursor);
        let dv = [ahead[0] - p[0], ahead[1] - p[1], ahead[2] - p[2]];
        let l = (dv[0] * dv[0] + dv[1] * dv[1] + dv[2] * dv[2]).sqrt();
        if l > 0.5 {
            forward = [dv[0] / l, dv[1] / l, dv[2] / l];
        }
        let eye = [p[0], p[1] + route.camera_height_m, p[2]];
        let yaw = forward[0].atan2(-forward[2]);
        let pitch = forward[1].clamp(-1.0, 1.0).asin();
        let cam_pos = WorldPos::new(eye[0], eye[1], eye[2]);

        let t_stream = Instant::now();
        let dir = (DVec3::from(p) - DVec3::from(prev)).try_normalize().unwrap_or(DVec3::ZERO);
        prev = p;
        f.stream(cam_pos, dir * speed, dt)?;
        let stream_ms = t_stream.elapsed().as_secs_f64() * 1e3;

        if let Some(r) = &mut recorder {
            r.before_frame(&mut f.renderer, n);
        }
        let t_render = Instant::now();
        let times = f.renderer.render(&camera(eye, yaw.to_degrees(), -pitch.to_degrees(), FOV))?;
        let render_ms = t_render.elapsed().as_secs_f64() * 1e3;
        if let Some(r) = &mut recorder {
            r.after_frame(&f.renderer, s);
        }
        f.empty_garbage();

        let loaded = f.tracked.len();
        let loading = f.streamer.in_flight();
        peak_loaded = peak_loaded.max(loaded);
        peak_gpu = peak_gpu.max(f.renderer.gpu_bytes());
        if n.is_multiple_of(16) {
            for (peak, now) in peak_usage.iter_mut().zip(f.renderer.arena_usage_now()) {
                *peak = (*peak).max(now.0);
            }
            late_checks += 1;
            let late_now = f.not_drawn(cam_pos) > 0;
            lost_frames += u64::from(f.not_placed() > 0);
            if late_now {
                late_frames += 1;
                for i in 0..f.need.len() {
                    let id = f.need[i];
                    let drawn = matches!(f.tracked.get(&id), Some(Tracked::Chunk(c)) if f.renderer.chunk_ready(*c));
                    if !drawn && !late.contains(&id) && late.len() < late.capacity() {
                        late.push(id);
                    }
                }
            }
        }
        let stamp = wts_bus::Stamp { tick: n, time_ns: (time_s * 1e9) as u64 };
        let q = Quat::from_rotation_y(-yaw as f32) * Quat::from_rotation_x(pitch as f32);
        let _ = pub_camera.publish(stamp, &wts_bus::Camera { position: eye, orientation: q.to_array(), fov_y: FOV.to_radians(), aspect: frame_w() as f32 / frame_h() as f32 });
        let _ = pub_stream.publish(stamp, &wts_bus::StreamState { sectors_loaded: loaded as u32, sectors_loading: loading as u32, sectors_queued: 0, camera_sector: [cam_pos.sector().x, cam_pos.sector().z] });
        drop(frame_zone);
        if let Some(client) = wts_trace::tracy_client::Client::running() {
            client.frame_mark();
        }

        let took = frame_start.elapsed().as_secs_f64();
        let _ = pub_frame.publish(stamp, &wts_bus::FrameStats { frame: n, cpu_frame_ns: ((took * 1e3 - (render_ms - times.cpu_ms)).max(0.0) * 1e6) as u64, gpu_frame_ns: (times.total_ms * 1e6) as u64 });
        bus.end_tick();
        if total_ms.len() < capacity {
            total_ms.push((took * 1e3) as f32);
            route_m.push(s as f32);
            let cpu = (took * 1e3 - (render_ms - times.cpu_ms)).max(0.0);
            for (column, v) in columns.iter_mut().zip([cpu, times.total_ms, stream_ms, times.upload_ms, loaded as f64, loading as f64]) {
                column.push(v as f32);
            }
        } else {
            dropped += 1;
        }
        if n == 0 {
            first_frame_s = since_start(Instant::now());
            wts_trace::load::mark("first frame rendered");
        }
        if n == 30 {
            wts_trace::load::mark("frame 30 rendered");
            wts_trace::load::dump();
        }
        n += 1;
        dt = took.max(1e-6);
        time_s += dt;
        s += speed * dt;

        // Between frames, outside the flight clock: a shot every 60 s of flight.
        if !no_shots && time_s >= next_shot {
            save_shot(&f.jobs, &mut f.renderer, shots.join(format!("shot-{:03.0}s.png", next_shot)), false)?;
            next_shot += 60.0;
        }
    }
    let flight_wall_s = since_start(Instant::now()) - first_frame_s;
    if let Some(r) = &mut recorder {
        let rows = r.finish(&mut f.renderer, length);
        let head = format!(
            "info\trun\tdevice\t{} ({})\ninfo\trun\tpicture\t{}x{}, view step {view_step}, {n} frames in {flight_wall_s:.1} s{}\n",
            f.renderer.device_name(),
            if f.renderer.mesh_shaders() { "mesh shaders" } else { "indexed draws" },
            frame_w(),
            frame_h(),
            if gpu_bands { ", one band and class per frame in turn" } else { "" }
        );
        r.save(&(head + &rows))?;
        f.renderer.set_pass_timing(false)?;
    }
    let usage = peak_usage;
    let tex_flight = f.renderer.texture_stats();
    let stats = *f.streamer.stats();

    // ---- settled shots at fixed route distances: the same pose in every run
    let mut spot_notes: Vec<String> = Vec::new();
    for &m in &spots {
        let (mut c0, mut c1) = (0usize, 0usize);
        let (p, _) = route.at(m, &mut c0);
        let (ahead, _) = route.at(m + route.look_ahead_m, &mut c1);
        let dv = DVec3::from(ahead) - DVec3::from(p);
        let fwd = dv.try_normalize().unwrap_or(DVec3::NEG_Z);
        let eye = [p[0], p[1] + route.camera_height_m, p[2]];
        let (yaw, pitch) = (fwd.x.atan2(-fwd.z), fwd.y.clamp(-1.0, 1.0).asin());
        let cam = camera(eye, yaw.to_degrees(), -pitch.to_degrees(), FOV);
        let pos = WorldPos::new(eye[0], eye[1], eye[2]);
        f.renderer.set_camera_hint(eye);
        let t = Instant::now();
        let (mut calm, mut frames) = (0u32, 0u32);
        let cap = settle.min(deadline as f64 - 5.0 - os::seconds_since_process_start()).max(1.0);
        while calm < 64 && t.elapsed().as_secs_f64() < cap {
            f.stream(pos, DVec3::ZERO, 1.0 / 60.0)?;
            f.renderer.render(&cam)?;
            f.empty_garbage();
            frames += 1;
            calm = if f.not_drawn(pos) == 0 && f.streamer.in_flight() == 0 && f.renderer.streaming_idle() { calm + 1 } else { 0 };
        }
        // The GPU time of a still frame at this spot: the mean of 64 more.
        let mut gpu_ms = 0.0;
        for _ in 0..64 {
            gpu_ms += f.renderer.render(&cam)?.total_ms / 64.0;
        }
        let stats = f.renderer.frame_stats();
        spot_notes.push(format!(
            "spot {m:.0} m: eye {:.2?}, {} after {frames} frames; still-frame GPU {gpu_ms:.3} ms; camera draws {}, camera triangles {}, shadow triangles {}; textures {} MiB on the GPU",
            eye,
            if calm >= 64 { "calm" } else { "NOT calm, time ran out" },
            stats.camera_draws(),
            stats.camera_triangles(),
            stats.shadow_triangles(),
            f.renderer.texture_stats().resident_bytes >> 20
        ));
        // Whole metres keep the old name; a nudged spot (4930.0001) gets its own file.
        let name = if m.fract() == 0.0 { format!("spot-{m:.0}m.png") } else { format!("spot-{m}m.png") };
        save_shot(&f.jobs, &mut f.renderer, shots.join(name), true)?;
    }

    // ---- the extra shot, reached through streaming
    let mut shot_note = String::new();
    if !no_shots {
        let pos = WorldPos::new(shot_at[0], shot_at[1], shot_at[2]);
        let cam = camera(shot_at, shot_look[0], shot_look[1], shot_fov);
        let t = Instant::now();
        let (mut calm, mut frames) = (0u32, 0u32);
        // Calm for 64 frames: four texture evaluations found nothing to change.
        // At most 30 s, and never into the last 5 s before the hard deadline.
        let cap = 30.0_f64.min(deadline as f64 - 5.0 - os::seconds_since_process_start()).max(1.0);
        while calm < 64 && t.elapsed().as_secs_f64() < cap {
            f.stream(pos, DVec3::ZERO, 1.0 / 60.0)?;
            f.renderer.render(&cam)?;
            f.empty_garbage();
            peak_gpu = peak_gpu.max(f.renderer.gpu_bytes());
            frames += 1;
            calm = if f.not_drawn(pos) == 0 && f.streamer.in_flight() == 0 && f.renderer.streaming_idle() { calm + 1 } else { 0 };
        }
        let tex = f.renderer.texture_stats();
        shot_note = format!(
            "extra shot at {:?} look {:?} fov {shot_fov}: settled after {frames} frames, {:.2} s ({}); {} sectors within the load radius, {} of them not drawn; textures {:.0} MiB of {:.0} MiB full, bias {}",
            shot_at,
            shot_look,
            t.elapsed().as_secs_f64(),
            if calm >= 64 { "calm" } else { "NOT calm, time ran out" },
            f.need.len(),
            f.not_drawn(pos),
            mib(tex.resident_bytes),
            mib(tex.full_bytes),
            tex.bias
        );
        save_shot(&f.jobs, &mut f.renderer, shots.join("B_stream.png"), true)?;
    }

    // ---- the log and the report
    let frames = total_ms.len();
    let log = FrameLog {
        format: "wts-bench-log".into(),
        version: 1,
        route: route.name.clone(),
        clock: "realtime".into(),
        dt_s: 0.0,
        miles_per_m: 1.0 / METERS_PER_MILE,
        frames,
        dropped,
        total_ms,
        route_m,
        systems: NAMES.iter().zip(columns).map(|(name, ms)| SystemLog { name: (*name).into(), ms }).collect(),
    };
    log.save(&log_path)?;
    let mut verdict = gate::gate(&log, None);
    let mem = f.renderer.gpu_memory();
    let (shared_meshes, shared_mats) = f.renderer.shared_counts();
    println!();
    println!("flight: {time_s:.1} s of flight, {:.1} km, {frames} frames in {flight_wall_s:.1} s of wall clock ({:.0} fps mean); log {}", s.min(length) / 1000.0, frames as f64 / flight_wall_s.max(1e-9), log_path.display());
    print!("{}", verdict.table());
    println!("(sectors_loaded and sectors_loading are counts, not milliseconds)");
    println!();
    println!(
        "start-up: process start to first frame with all {start_sectors} sectors around the start drawn: {first_frame_s:.2} s  (main entered {main_entered:.2}, game files + store + loader {setup_s:.2}, renderer {renderer_s:.2}, sectors drawn {drawn_s:.2}; {built_start} packages built, {cached_start} read from the sector cache)"
    );
    println!("peak GPU memory (buffers + images held by the renderer): {:.0} MiB; at the end: {:.0} MiB allocated, {:.0} MiB reserved from the driver, scene arrays {:.0} MiB capacity", mib(peak_gpu), mib(mem.allocated), mib(mem.reserved), mib(mem.arena_capacity));
    println!("peak RAM (working set): {:.0} MiB", mib(os::peak_memory_bytes()));
    println!(
        "streaming: {} sector loads, {} unloaded, {} failed, most at once {peak_loaded}; packages in RAM at peak {:.0} MiB; thrash {}, budget evictions {}, over-budget frames {}; worst streamer update {:.3} ms",
        stats.loaded,
        stats.unloaded,
        stats.failed,
        mib(stats.peak_used_bytes),
        stats.thrash,
        stats.budget_evictions,
        stats.over_budget_frames,
        f.worst_update_ms
    );
    println!("needed sectors not drawn yet: {late_frames} of {late_checks} checked frames, {} sectors {:?}", late.len(), late.iter().map(|i| (i.x, i.z)).collect::<Vec<_>>());
    println!(
        "renderer at the end of the flight: {shared_meshes} shared meshes, {shared_mats} shared materials, {} textures at {:.0} MiB of {:.0} MiB full (budget {:.0} MiB, bias {}, {} mip changes); scene array grows after the reserve: {}; chunks not placed: {}; models not in the store: {}, textures not in the store: {}, materials not in the store: {}",
        tex_flight.textures,
        mib(tex_flight.resident_bytes),
        mib(tex_flight.full_bytes),
        mib(tex_flight.budget_bytes),
        tex_flight.bias,
        tex_flight.restreams,
        f.renderer.arena_grows(),
        f.renderer.stream_errors(),
        f.assets.missing_models.load(Ordering::Relaxed),
        f.assets.missing_textures.load(Ordering::Relaxed),
        f.assets.missing_materials.load(Ordering::Relaxed),
    );
    let names = ["vertices", "indices", "meshlets", "meshlet vertices", "meshlet triangles", "draws", "instances", "materials"];
    let reserved = [reserve.vertices.min(Renderer::arena_limit(0)), reserve.indices, reserve.meshlets, reserve.meshlet_vertices, reserve.meshlet_triangles, reserve.draws, reserve.instances, reserve.materials];
    let line: Vec<String> = (0..8).map(|a| format!("{} {}/{}", names[a], usage[a], reserved[a])).collect();
    println!("scene arrays (most elements in use during the flight / reserved): {}", line.join(", "));
    if !shot_note.is_empty() {
        println!("{shot_note}");
    }
    for note in &spot_notes {
        println!("{note}");
    }
    let elem = [24u64, 4, 48, 4, 4, 96, 80, 32];
    let in_use: u64 = (0..8).map(|a| u64::from(usage[a]) * elem[a]).sum();
    println!("scene arrays in use at their peaks: {:.0} MiB (vertices {:.0}, indices {:.0}, meshlet data {:.0}, draws {:.0}, instances {:.0})", mib(in_use), mib(u64::from(usage[0]) * 24), mib(u64::from(usage[1]) * 4), mib(u64::from(usage[2]) * 48 + u64::from(usage[3]) * 4 + u64::from(usage[4]) * 4), mib(u64::from(usage[5]) * 96), mib(u64::from(usage[6]) * 80));
    let g = &f.assets.generated;
    let ld = |a: &AtomicU64| a.load(Ordering::Relaxed);
    let chunks = ld(&g.chunks).max(1);
    println!(
        "generated meshes ({}): {} chunks prepared; decode {:.1} ms per sector (worst {:.1} ms, {:.1} s in all); mesh data made {:.1} MiB per sector (worst {:.0} MiB, {:.0} MiB in all, {:.0} MiB of it recipes); vertices bent on the CPU {}; on the GPU: {} vertices not built, {} copies in {} draws on {} curves; recipe meshes left to the CPU {}",
        if f.assets.gpu_bend { "gpu bend" } else { "cpu bend" },
        ld(&g.chunks),
        ld(&g.ns) as f64 / 1e6 / chunks as f64,
        ld(&g.worst_ns) as f64 / 1e6,
        ld(&g.ns) as f64 / 1e9,
        mib(ld(&g.bytes)) / chunks as f64,
        mib(ld(&g.worst_bytes)),
        mib(ld(&g.bytes)),
        mib(ld(&g.recipe_bytes)),
        ld(&g.cpu_bent_vertices),
        ld(&g.gpu_bent_vertices),
        ld(&g.gpu_copies),
        ld(&g.gpu_draws),
        ld(&g.gpu_curves),
        ld(&g.cpu_fallback),
    );
    if let Some(state) = &f.assets.generated.bend_audit {
        bend_audit_report(state, &route);
    }
    f.placement_report(lost_frames, &mut verdict.failures);
    for failure in &verdict.failures {
        println!("FAIL: {failure}");
    }
    println!("{}", if verdict.passed() { "GATE PASS" } else { "GATE FAIL" });

    let Flight { renderer, jobs, .. } = f;
    drop(renderer);
    io.shutdown();
    jobs.shutdown();
    let _ = Path::new(".");
    std::process::exit(i32::from(!verdict.passed()));
}

/// `ots play` builds on the streaming code above (a child module, so it can use it as it is).
#[path = "detail_ring.rs"]
mod detail_ring;
#[path = "head_start.rs"]
mod head_start;
#[path = "play.rs"]
pub(crate) mod play;

/// `--bend-audit`: what the chunk jobs counted (each sector once), printed after
/// the flight, then the culling shader's choices replayed for both bend paths
/// along the route, forwards and backwards, at view steps 0, 2 and 4.
type BendAuditState = Mutex<(std::collections::HashSet<(i32, i32)>, BendAudit, Vec<GroupRecord>)>;

fn bend_audit_report(state: &BendAuditState, route: &Route) {
    let state = state.lock().unwrap_or_else(|e| e.into_inner());
    let (a, records) = (&state.1, &state.2);
    println!(
        "bend audit: {} sectors, {} recipe submeshes in {} GPU draws, {} vertices",
        state.0.len(),
        a.groups,
        a.draws,
        a.vertices
    );
    println!(
        "bend audit positions: GPU against CPU at most {:.4} mm apart ({} vertices over 0.1 mm, {} over 1 mm); CPU path from the 64-bit bend at most {:.4} mm, GPU path {:.4} mm",
        a.pos_gpu_cpu * 1e3,
        a.pos_over_tenth_mm,
        a.pos_over_mm,
        a.pos_cpu_true * 1e3,
        a.pos_gpu_true * 1e3
    );
    println!("bend audit normals: largest difference {:.6} ({} vertices over 1/255)", a.normal_worst, a.normal_over_step);
    println!(
        "bend audit draw spheres: {} differ from the CPU draw's; LOD tables that differ {}; GPU-bent vertices outside their sphere {} (worst {:.4} mm), outside by more than the shader's 1 mm {}",
        a.sphere_differs,
        a.lods_differ,
        a.outside_sphere,
        a.outside_sphere_worst * 1e3,
        a.outside_padded_sphere
    );
    println!(
        "bend audit task-stage spheres: {} checked over {} vertices; vertices outside {} (worst {:.4} mm); radius {:.2} times the tightest on average",
        a.task_spheres,
        a.task_vertices,
        a.task_outside,
        a.task_outside_worst * 1e3,
        a.task_radius_ratio / a.task_spheres.max(1) as f64
    );
    // Poses every 2 m, as the flight camera looks; backwards: the same eyes in
    // reverse order, looking the other way.
    let aspect = frame_w() as f32 / frame_h() as f32;
    let planes = |fwd: DVec3| {
        let view = glam::camera::rh::view::look_to_mat4(glam::Vec3::ZERO, fwd.as_vec3(), glam::Vec3::Y);
        let proj = glam::camera::rh::proj::vulkan::perspective_infinite_reverse(FOV.to_radians(), aspect, 0.1);
        let vp = proj * view;
        let (r0, r1, r2, r3) = (vp.row(0), vp.row(1), vp.row(2), vp.row(3));
        let plane = |p: glam::Vec4| (p / p.truncate().length()).to_array();
        [plane(r3 + r0), plane(r3 - r0), plane(r3 + r1), plane(r3 - r1), plane(r3 - r2)]
    };
    let (mut forwards, mut backwards) = (Vec::new(), Vec::new());
    let (mut c0, mut c1) = (0usize, 0usize);
    let mut m = 0.0;
    while m <= route.length_m {
        let (p, _) = route.at(m, &mut c0);
        let (ahead, _) = route.at(m + route.look_ahead_m, &mut c1);
        let fwd = (DVec3::from(ahead) - DVec3::from(p)).try_normalize().unwrap_or(DVec3::NEG_Z);
        let eye = [p[0], p[1] + route.camera_height_m, p[2]];
        forwards.push(Pose { eye, planes: planes(fwd) });
        backwards.push(Pose { eye, planes: planes(-fwd) });
        m += 2.0;
    }
    backwards.reverse();
    let proj_scale = frame_h() as f32 / (2.0 * (FOV.to_radians() * 0.5).tan());
    // The six replays at once, one thread each; printed in order.
    let mut jobs = Vec::new();
    for step in [0usize, 2, 4] {
        let v = ViewDistance::ALL[step].params();
        let p = CullParams { proj_scale, lod_pixels: 1.0, object_m: v.object_m, min_pixels: v.min_pixels };
        for (name, poses) in [("forwards", &forwards), ("backwards", &backwards)] {
            jobs.push((step, name, poses, p));
        }
    }
    let results: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = jobs.iter().map(|(_, _, poses, p)| s.spawn(move || wts_world::bent_audit::replay(records, poses, p, 0.001))).collect();
        handles.into_iter().map(|h| h.join().expect("replay thread")).collect()
    });
    {
        for ((step, name, poses, _), r) in jobs.iter().zip(&results) {
            println!(
                "bend audit replay, view step {step}, {name}: {} poses, {} (pose, piece) pairs in reach, {} drawn; LOD differs {}; drawn by the CPU path only {}; by the GPU path only {}; LOD switches CPU {} GPU {}, at a different step {}",
                poses.len(),
                r.pairs,
                r.drawn,
                r.lod_differs,
                r.missing,
                r.extra,
                r.cpu_switches,
                r.gpu_switches,
                r.switch_differs
            );
        }
    }
}

/// One sector's late record for the run summary (`Fly::tally_late`).
#[derive(Clone, Copy)]
pub(crate) struct LateSector {
    id: SectorId,
    first_s: f64,
    last_s: f64,
    late_s: f64,
    frames: u64,
    /// Streamer stamps at the last late frame: queued, load began, package back, camera distance (streamer clock, m).
    stamps: [f64; 4],
    /// Stage stamps at the last late frame: package back, handed to the renderer, drawn, needed.
    stages: [f64; 4],
    last_state: &'static str,
}
