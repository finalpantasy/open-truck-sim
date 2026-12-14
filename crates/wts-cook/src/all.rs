//! The whole-map cook: finds every model, material and texture the map's
//! definitions can name and cooks each into the cache ([`crate::store`]).
//!
//! What is cooked:
//! 1. every `.pmd`, `.mat` and `.tobj` path quoted anywhere under `def/world`
//!    (models, prefabs, road looks, terrain, vegetation, signs, buildings,
//!    curves, semaphores: sector items name these definitions by token, so the
//!    definitions are the full set a sector can reach);
//! 2. every material the looks of those models use;
//! 3. every texture those materials use.
//!
//! Each source is skipped when its `Vfs` stamp matches the index (nothing is
//! read), re-used when its bytes hash to a content key already in the cache,
//! and cooked otherwise. A run stops taking new work at its time budget and
//! writes a valid index; the next run carries on from there.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use rayon::prelude::*;
use wts_formats::material::Material;
use wts_formats::model::Descriptor;
use wts_formats::texture::Format;
use wts_formats::vfs::Vfs;
use xxhash_rust::xxh3::{Xxh3, xxh3_64};

use crate::blob::{self, normalize, path_hash};
use crate::store::{self, CACHE_VERSION, CODEC_MESH, CODEC_RAW, CODEC_ZSTD, IndexEntry, KIND_MATERIAL, KIND_MESH, KIND_TEXTURE, PackWriter, STATUS_FAILED, STATUS_OK};
use crate::texture::cook_texture;

/// Bumped when a reader learns a format. A failure recorded by an older
/// revision is tried again; cooked entries are untouched, so the cache stays.
pub const READER_REVISION: u64 = 3;

fn still_valid(e: &IndexEntry) -> bool {
    e.status == STATUS_OK || e.key[0] == READER_REVISION
}

/// The cooked store folder under the shared cache root: `wts-cook-<cache version>` (`store::CACHE_VERSION`), so
/// a cooker bump moves every tool to a fresh folder instead of opening a store it cannot read.
pub fn cache_dir() -> PathBuf {
    wts_formats::cache_root::dir(&format!("wts-cook-{}", crate::store::CACHE_VERSION))
}

/// A side store next to the main one: `wts-cook-<cache version>-<tag>` (plants, ets2drive, ...), so a version bump moves it too.
pub fn cache_dir_tagged(tag: &str) -> PathBuf {
    wts_formats::cache_root::dir(&format!("wts-cook-{}-{tag}", crate::store::CACHE_VERSION))
}

/// [`cache_dir`] as a string, for examples with a `--cache` flag.
pub fn default_cache() -> String {
    cache_dir().display().to_string()
}

/// Source-format code in a texture entry's `aux[0]` for a two-channel 16-bit
/// source (R16G16), which has no [`Format`] of its own.
pub const AUX_RG16: u8 = 8;

#[derive(Debug, Clone)]
pub struct Options {
    pub cache: PathBuf,
    /// Stop taking new work after this long; the run is then incomplete and
    /// the next one carries on.
    pub budget: Duration,
    /// zstd level for textures and materials; 0 stores every blob raw.
    pub level: i32,
    /// zstd level for meshes.
    pub mesh_level: i32,
    /// Meshes go through the index filter ([`crate::codec`]) before zstd.
    pub mesh_filter: bool,
    /// Block-compressed textures go through the block-field shuffle
    /// ([`crate::codec::tex_shuffle`]) before zstd: 7.5% off the ATS cache
    /// for no cook time (docs/bench-cook.md).

    pub tex_shuffle: bool,
    /// Sources that are not block-compressed are stored as they are (RGBA8 or
    /// BGRA8, every level). Off: they are encoded to BC7, which is lossy.
    pub exact_textures: bool,
    /// Two-channel 16-bit sources are stored as they are ([`Format::Rg16`]).
    /// Off: narrowed to 8 bits a channel.
    pub rg16_exact: bool,
    /// Long-side cap for textures (top mips above it are dropped).
    pub texture_max: u32,
}

impl Default for Options {
    fn default() -> Self {
        // The fast setting: cold cook time counts for more than disk (owner
        // 2026-12-05). `small()` is the measured smaller one.
        Options {
            cache: cache_dir(),
            budget: Duration::from_secs(540),
            level: 3,
            mesh_level: 3,
            mesh_filter: false,
            tex_shuffle: true,
            exact_textures: true,
            rg16_exact: true,
            texture_max: 16384,
        }
    }
}

impl Options {
    /// The smaller cache at about three times the cold cook time
    /// (docs/bench-cook.md): zstd 9, and for meshes the index filter + zstd 19.
    pub fn small(mut self) -> Self {
        (self.level, self.mesh_level, self.mesh_filter) = (9, 19, true);
        self
    }
}

/// What happened to one source path.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Stamp unchanged: nothing read, nothing cooked.
    Hit,
    /// Bytes read, but the same content was already in the cache.
    Reused,
    Cooked { raw: u64, stored: u64 },
    /// The path is named but no archive holds it.
    Missing,
    Failed(String),
    /// Out of time budget; the next run takes it.
    Deferred,
}

#[derive(Debug, Default, Clone)]
pub struct KindStats {
    pub total: usize,
    pub hit: usize,
    pub reused: usize,
    pub cooked: usize,
    pub missing: usize,
    pub failed: usize,
    pub deferred: usize,
    pub raw_bytes: u64,
    pub stored_bytes: u64,
    pub seconds: f64,
}

/// One archive's row of the report: assets in the cache by kind, then the
/// ones missing or failed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ArchiveStats {
    pub models: usize,
    pub materials: usize,
    pub textures: usize,
    pub missing: usize,
    pub failed: usize,
}

#[derive(Debug, Default, Clone)]
pub struct Summary {
    pub models: KindStats,
    pub materials: KindStats,
    pub textures: KindStats,
    pub enumerate_seconds: f64,
    pub total_seconds: f64,
    /// (path, reason), sorted.
    pub failures: Vec<(String, String)>,
    pub missing: Vec<String>,
    /// (path, cause, first definition file that names it), in `missing` order.
    pub missing_causes: Vec<(String, String, String)>,
    /// Assets by the archive they were read from. A missing asset counts for
    /// the archive of the definition file that names it.
    pub by_archive: BTreeMap<String, ArchiveStats>,
    /// Archives in the game folder that were not mounted: (name, reason).
    pub skipped_archives: Vec<(String, String)>,
    pub complete: bool,
}

impl Summary {
    pub fn cooked(&self) -> usize {
        self.models.cooked + self.materials.cooked + self.textures.cooked
    }
}

/// Every `.pmd`, `.mat` and `.tobj` path quoted in the text files under `dir`.
#[derive(Debug, Default)]
pub struct Named {
    pub models: BTreeSet<String>,
    pub materials: BTreeSet<String>,
    pub textures: BTreeSet<String>,
    pub files_read: usize,
    /// Quoted asset names with no leading slash (not resolvable from a
    /// definition file, so not cooked); counted to show the scan's blind spot.
    pub relative: usize,
    /// The first definition file (by name order) that names each path.
    pub named_in: HashMap<String, String>,
}

/// Every quoted string in a definition file that is not inside a comment.
/// Comments follow the SII text format on the SCS modding wiki
/// ("Documentation/Engine/Units"): `#` and `//` run to the end of the line,
/// `/* */` spans lines. The stock files keep many retired models as
/// commented-out lines, so skipping them matters.
fn quoted(text: &str, mut each: impl FnMut(&str)) {
    let b = text.as_bytes();
    let line_end = |from: usize| b[from..].iter().position(|&c| c == b'\n').map_or(b.len(), |n| from + n);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let Some(len) = b[i + 1..].iter().position(|&c| c == b'"' || c == b'\n') else { break };
                let end = i + 1 + len;
                if b[end] == b'"' {
                    // Both ends are ASCII quotes, so the slice is on char boundaries.
                    each(&text[i + 1..end]);
                }
                i = end + 1;
            }
            b'#' => i = line_end(i),
            b'/' if b.get(i + 1) == Some(&b'/') => i = line_end(i),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = text[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
            }
            _ => i += 1,
        }
    }
}

/// The definition folders a map needs: the world's models; the sign
/// boards' atlases, frames and fonts (`wts-world/src/signs.rs` draws them, and
/// no model names their materials); and what `wts-world/src/content.rs` places
/// at hookups: hookup models, parked AI vehicles and their wheels.
pub const MAP_ROOTS: [&str; 10] = [
    "def/world",
    "def/sign",
    "font/sign",
    "unit/hookup",
    // Chassis of the trailers parked at docks (`parked_trailer` hookups).
    "def/vehicle/trailer",
    "def/vehicle/ai",
    "def/vehicle/ai_wheel",
    "def/vehicle/f_wheel",
    "def/vehicle/r_wheel",
    "def/vehicle/t_wheel",
];

/// The page materials of a `.font` file: its `image:` lines name them
/// unquoted (`image:/font/sign/big_0.mat, 256, 128, ...`), as the comment
/// header of the game's own font files lays out.
fn font_pages(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.split('#').next()?.trim().strip_prefix("image:")?.split(',').next().map(|p| p.trim().to_ascii_lowercase()))
        .filter(|p| p.starts_with('/') && p.ends_with(".mat"))
        .map(|p| normalize(&p))
        .collect()
}

pub fn enumerate_defs(vfs: &Vfs, dir: &str) -> Named {
    wts_trace::zone!("cook enumerate");
    let mut files = Vec::new();
    let mut stack = vec![dir.trim_matches('/').to_string()];
    while let Some(d) = stack.pop() {
        let (f, sub) = vfs.list(&d);
        files.extend(f.into_iter().map(|n| format!("{d}/{n}")));
        stack.extend(sub.into_iter().map(|n| format!("{d}/{n}")));
    }
    let found: Vec<(Vec<String>, usize)> = files
        .par_iter()
        .map(|f| {
            let mut paths = Vec::new();
            let mut relative = 0;
            if let Ok(bytes) = vfs.read(f) {
                let text = String::from_utf8_lossy(&bytes);
                if f.ends_with(".font") {
                    paths.extend(font_pages(&text));
                }
                quoted(&text, |s| {
                    let low = s.to_ascii_lowercase();
                    // A sign text names its font in quotes (`"/font/lcd_italic.font"`), and
                    // that file can lie outside the folders walked: its pages are read below.
                    if low.ends_with(".pmd") || low.ends_with(".mat") || low.ends_with(".tobj") || low.ends_with(".font") {
                        if low.starts_with('/') { paths.push(normalize(&low)) } else { relative += 1 }
                    }
                });
            }
            (paths, relative)
        })
        .collect();
    // Quoted fonts: swap each for its page materials (once per font).
    let mut found = found;
    let mut fonts_read = std::collections::HashSet::new();
    for (paths, _) in &mut found {
        let fonts: Vec<String> = paths.iter().filter(|p| p.ends_with(".font")).cloned().collect();
        paths.retain(|p| !p.ends_with(".font"));
        for font in fonts {
            if fonts_read.insert(font.clone())
                && let Ok(bytes) = vfs.read(font.trim_start_matches('/'))
            {
                paths.extend(font_pages(&String::from_utf8_lossy(&bytes)));
            }
        }
    }
    let mut named_in = HashMap::new();
    for (f, (paths, _)) in files.iter().zip(&found) {
        for p in paths {
            named_in.entry(p.clone()).or_insert_with(|| f.clone());
        }
    }
    let mut named = Named { files_read: files.len(), named_in, ..Default::default() };
    for (paths, relative) in found {
        named.relative += relative;
        for p in paths {
            match p.rsplit_once('.').map(|x| x.1) {
                Some("pmd") => named.models.insert(p),
                Some("mat") => named.materials.insert(p),
                _ => named.textures.insert(p),
            };
        }
    }
    // The stock missing-source material: no map data names it, but the world falls back to it
    // (`wts-world` `build::NOTFOUND`), so the store must always hold it.
    named.materials.insert(wts_formats::material::NOTFOUND.to_string());
    named
}

struct State {
    entries: HashMap<String, IndexEntry>,
    /// Content key to the entry that holds its blob.
    by_key: HashMap<[u64; 2], IndexEntry>,
    packs: PackWriter,
    small: PackWriter,
    saved: Instant,
}

pub struct Cooker<'a> {
    vfs: &'a Vfs,
    opts: Options,
    state: Mutex<State>,
    deadline: Instant,
    /// What each worker thread is on and since when (for the watchdog).
    flight: Mutex<Vec<Option<(String, Instant)>>>,
    done: AtomicUsize,
    stage: Mutex<&'static str>,
}

fn stamp_hash(parts: &[Option<wts_formats::vfs::Stamp>]) -> Option<u64> {
    let mut text = String::new();
    for p in parts {
        text += &p.as_ref()?.0;
        text.push('|');
    }
    Some(xxh3_64(text.as_bytes()))
}

fn key_of(kind: u8, params: u32, parts: &[&[u8]]) -> [u64; 2] {
    let mut h = Xxh3::new();
    h.update(&[kind]);
    h.update(&CACHE_VERSION.to_le_bytes());
    h.update(&params.to_le_bytes());
    for p in parts {
        h.update(&(p.len() as u64).to_le_bytes());
        h.update(p);
    }
    let d = h.digest128();
    [d as u64, (d >> 64) as u64]
}

/// Runs a cook step, turning a panic in a parser (malformed input) into an error.
fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|p| {
        let msg = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        Err(anyhow!("panic: {msg}"))
    })
}

impl<'a> Cooker<'a> {
    /// Opens (or starts) the cache. An index from another cooker version is
    /// discarded along with its packs.
    pub fn new(vfs: &'a Vfs, opts: Options) -> Result<Self> {
        wts_trace::zone!("cook open cache");
        std::fs::create_dir_all(&opts.cache).with_context(|| opts.cache.display().to_string())?;
        let mut entries = HashMap::new();
        match store::open(&store::index_path(&opts.cache)) {
            Ok(old) => {
                for e in old.entries() {
                    entries.insert(old.path(e).to_string(), *e);
                }
            }
            Err(_) => {
                let _ = std::fs::remove_file(store::index_path(&opts.cache));
                let _ = std::fs::remove_dir_all(opts.cache.join("packs"));
            }
        }
        let ends = |small: bool| entries.values().filter(move |e| e.status == STATUS_OK && (e.pack == store::SMALL_PACK) == small).map(|e| (e.pack, e.offset + u64::from(e.stored_len))).max();
        let used = ends(false);
        let small = PackWriter::open_small(&opts.cache, ends(true).map_or(0, |(_, end)| end))?;
        let by_key = entries.values().filter(|e| e.status == STATUS_OK).map(|e| (e.key, *e)).collect();
        let packs = PackWriter::open(&opts.cache, used)?;
        let deadline = Instant::now() + opts.budget;
        Ok(Cooker { vfs, opts, state: Mutex::new(State { entries, by_key, packs, small, saved: Instant::now() }),
            deadline,
            flight: Mutex::new(vec![None; rayon::current_num_threads() + 1]),
            done: AtomicUsize::new(0),
            stage: Mutex::new("start"),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn known(&self, path: &str) -> Option<IndexEntry> {
        self.lock().entries.get(path).copied()
    }

    fn save(&self, s: &mut State, complete: bool) -> Result<()> {
        s.packs.flush()?;
        s.small.flush()?;
        store::write_index(&self.opts.cache, &s.entries, s.packs.pack_count(), complete)?;
        s.saved = Instant::now();
        Ok(())
    }

    /// Records a source that failed, so the same bytes are not retried.
    fn fail(&self, path: &str, kind: u8, stamp: u64, reason: String) -> Outcome {
        let e = IndexEntry { path_hash: path_hash(path), stamp, kind, status: STATUS_FAILED, key: [READER_REVISION, 0], ..Default::default() };
        self.lock().entries.insert(path.to_string(), e);
        Outcome::Failed(reason)
    }

    /// Stores a blob under `key` unless the cache already holds that content,
    /// and points `path` at it.
    fn put(&self, path: &str, kind: u8, stamp: u64, key: [u64; 2], aux: [u8; 2], make: impl FnOnce() -> Result<Vec<u8>>) -> Outcome {
        // The guard must be gone before the next lock: held in the `if let`
        // scrutinee it lives through the block and the second lock never returns.
        let have = self.lock().by_key.get(&key).copied();
        if let Some(have) = have {
            let e = IndexEntry { path_hash: path_hash(path), stamp, ..have };
            self.lock().entries.insert(path.to_string(), e);
            return Outcome::Reused;
        }
        let packed = guarded(make).and_then(|raw| {
            anyhow::ensure!(raw.len() < u32::MAX as usize, "cooked blob is over 4 GiB");
            if self.opts.level == 0 {
                return Ok((raw.len(), CODEC_RAW, raw));
            }
            wts_trace::span!("cook zstd");
            if kind == KIND_MESH {
                // The filter stores triangle corners in its own order, so
                // the blob takes that order first; a cache without the
                // filter keeps the cooker's order and skips the work.
                let raw = if self.opts.mesh_filter { crate::codec::canonical_mesh(raw) } else { raw };
                if let Some(packed) = self.opts.mesh_filter.then(|| self.pack_mesh(&raw)).flatten() {

                    return Ok((raw.len(), CODEC_MESH, packed));
                }
                return Ok((raw.len(), CODEC_ZSTD, zstd::bulk::compress(&raw, self.opts.mesh_level)?));
            }
            if kind == KIND_TEXTURE && self.opts.tex_shuffle
                && let Some(stream) = crate::codec::tex_shuffle(&raw) {
                    return Ok((raw.len(), store::CODEC_TEX, zstd::bulk::compress(&stream, self.opts.level)?));
                }
            Ok((raw.len(), CODEC_ZSTD, zstd::bulk::compress(&raw, self.opts.level)?))
        });
        let (raw_len, codec, bytes) = match packed {
            Ok(x) => x,
            Err(e) => return self.fail(path, kind, stamp, format!("{e:#}")),
        };
        let mut s = self.lock();
        let tiny = kind == KIND_MATERIAL || bytes.len() <= store::SMALL_MAX;
        let (pack, offset) = match if tiny { s.small.append(&bytes) } else { s.packs.append(&bytes) } {
            Ok(x) => x,
            Err(e) => return Outcome::Failed(format!("cache write: {e:#}")),
        };
        let e = IndexEntry {
            path_hash: path_hash(path),
            key,
            stamp,
            offset,
            stored_len: bytes.len() as u32,
            raw_len: raw_len as u32,
            pack,
            kind,
            codec,
            status: STATUS_OK,
            aux,
            ..Default::default()
        };
        s.entries.insert(path.to_string(), e);
        s.by_key.insert(key, e);
        if s.saved.elapsed() > Duration::from_secs(5) {
            // A killed run loses at most the last few seconds of work.
            let _ = self.save(&mut s, false);
        }
        Outcome::Cooked { raw: raw_len as u64, stored: bytes.len() as u64 }
    }

    /// A mesh blob as a [`CODEC_MESH`] entry, checked: None unless decoding
    /// the entry gives the blob back byte for byte.
    fn pack_mesh(&self, raw: &[u8]) -> Option<Vec<u8>> {
        let stream = crate::codec::mesh_pack(raw)?;
        let mut check = crate::codec::aligned(raw.len());
        let out = &mut bytemuck::cast_slice_mut::<u128, u8>(&mut check)[..raw.len()];
        crate::codec::mesh_unpack(&stream, out).ok()?;
        if out != raw {
            return None;
        }
        let mut packed = (stream.len() as u32).to_le_bytes().to_vec();
        packed.extend(zstd::bulk::compress(&stream, self.opts.mesh_level).ok()?);
        Some(packed)
    }

    /// Runs one item with its path on the watchdog's board.
    fn track<T>(&self, path: &str, f: impl FnOnce() -> T) -> T {
        let slot = rayon::current_thread_index().map_or(0, |i| i + 1);
        let set = |v: Option<(String, Instant)>| {
            if let Some(s) = self.flight.lock().unwrap_or_else(|e| e.into_inner()).get_mut(slot) {
                *s = v;
            }
        };
        set(Some((path.to_string(), Instant::now())));
        let out = f();
        set(None);
        self.done.fetch_add(1, Ordering::Relaxed);
        out
    }

    fn set_stage(&self, name: &'static str) {
        *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = name;
        self.done.store(0, Ordering::Relaxed);
    }

    /// Items in flight, slowest first.
    fn in_flight(&self) -> Vec<(String, f64)> {
        let mut v: Vec<(String, f64)> = self.flight.lock().unwrap_or_else(|e| e.into_inner()).iter().flatten().map(|(p, t)| (p.clone(), t.elapsed().as_secs_f64())).collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v
    }

    /// Watches the run from its own thread: a progress line every 10 s, a
    /// warning for any item over 60 s, and past the hard deadline (budget plus
    /// 30 s) it names what is stuck and ends the process with exit code 3.
    /// The index on disk is at most a few seconds old, so the next run carries on.
    fn watchdog(&self, stop: &AtomicBool, progress: bool) {
        let hard = self.deadline + Duration::from_secs(30);
        let mut last = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(250));
            if Instant::now() >= hard {
                let stage = *self.stage.lock().unwrap_or_else(|e| e.into_inner());
                eprintln!("wts-cook: HARD DEADLINE in stage {stage} after {} items; stuck items:", self.done.load(Ordering::Relaxed));
                for (p, s) in self.in_flight() {
                    eprintln!("  {s:>7.1} s  {p}");
                }
                if let Ok(mut s) = self.state.try_lock() {
                    let _ = self.save(&mut s, false);
                } else {
                    eprintln!("  (the cache lock is held: index not saved now)");
                }
                std::process::exit(3);
            }
            if progress && last.elapsed() >= Duration::from_secs(10) {
                last = Instant::now();
                let stage = *self.stage.lock().unwrap_or_else(|e| e.into_inner());
                let slow: Vec<String> = self.in_flight().into_iter().filter(|(_, s)| *s > 60.0).map(|(p, s)| format!("{p} ({s:.0} s)")).collect();
                eprintln!("progress: {stage} {} done{}{}", self.done.load(Ordering::Relaxed), if slow.is_empty() { "" } else { "; over 60 s: " }, slow.join(", "));
            }
        }
    }

    fn late(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// One model. Also returns the materials its looks use (read from the
    /// `.pmd` even when the mesh itself is a cache hit).
    pub fn model(&self, name: &str) -> (Outcome, Vec<String>) {
        wts_trace::span!("cook model");
        // A posed model (`crate::posed`): the body, with one frame of the clip baked in.
        let (pmd_path, clip_path) = crate::posed::split(name);
        let pmg_path = format!("{}.pmg", pmd_path.trim_end_matches(".pmd"));
        let Some(stamp) = stamp_hash(&[self.vfs.stamp(pmd_path), self.vfs.stamp(&pmg_path)])
            .and_then(|s| match clip_path {
                Some(c) => stamp_hash(&[self.vfs.stamp(c)]).map(|c| s ^ c.rotate_left(17) ^ u64::from(crate::posed::REV)),
                None => Some(s),
            }).map(|s| s ^ (u64::from(crate::billboard::REV) << 40)) else {
            return (Outcome::Missing, Vec::new());
        };
        let pmd = match self.vfs.read(pmd_path) {
            Ok(b) => b,
            Err(e) => return (self.fail(name, KIND_MESH, stamp, format!("{e:#}")), Vec::new()),
        };
        let materials: Vec<String> = match guarded(|| Descriptor::parse(&pmd)) {
            Ok(d) => {
                let set: BTreeSet<String> = d.materials.iter().flatten().filter(|m| !m.is_empty()).map(|m| normalize(&blob::resolve_material(pmd_path, m))).collect();
                set.into_iter().collect()
            }
            Err(e) => return (self.fail(name, KIND_MESH, stamp, format!("pmd: {e:#}")), Vec::new()),
        };
        if let Some(e) = self.known(name).filter(|e| e.stamp == stamp && e.kind == KIND_MESH && still_valid(e)) {
            let out = if e.status == STATUS_OK { Outcome::Hit } else { Outcome::Failed("failed in an earlier run (source unchanged)".into()) };
            return (out, materials);
        }
        if self.late() {
            return (Outcome::Deferred, materials);
        }
        let pmg = match self.vfs.read(&pmg_path) {
            Ok(b) => b,
            Err(e) => return (self.fail(name, KIND_MESH, stamp, format!("{e:#}")), materials),
        };
        // The model's own path is part of the key: material paths in the blob
        // are resolved against it.
        let clip = match clip_path.map(|c| self.vfs.read(c)) {
            Some(Ok(b)) => Some(b),
            Some(Err(e)) => return (self.fail(name, KIND_MESH, stamp, format!("{e:#}")), materials),
            None => None,
        };
        let key = key_of(KIND_MESH, crate::billboard::REV, &[name.as_bytes(), &pmd, &pmg, clip.as_deref().unwrap_or(&[]), &if clip.is_some() { crate::posed::REV.to_le_bytes().to_vec() } else { Vec::new() }]);
        (self.put(name, KIND_MESH, stamp, key, [0; 2], || blob::cook_model_blob(pmd_path, &pmd, &pmg, clip.as_deref(), &|m| wts_formats::material::Material::load(self.vfs, &blob::resolve_material(pmd_path, m)).is_ok_and(|m| crate::billboard::is_leaf_effect(&m.effect)))), materials)
    }

    /// One material. Also returns the textures it uses.
    pub fn material(&self, path: &str) -> (Outcome, Vec<String>) {
        wts_trace::span!("cook material");
        let Some(stamp) = stamp_hash(&[self.vfs.stamp(path)]) else {
            return (Outcome::Missing, Vec::new());
        };
        let parsed = self.vfs.read(path).and_then(|b| guarded(|| Material::parse(&String::from_utf8_lossy(&b), path)).map(|m| (b, m)));
        let (bytes, mat) = match parsed {
            Ok(x) => x,
            Err(e) => return (self.fail(path, KIND_MATERIAL, stamp, format!("{e:#}")), Vec::new()),
        };
        let textures: BTreeSet<String> = mat.textures.iter().map(|(_, p)| normalize(p)).filter(|p| p.ends_with(".tobj")).collect();
        let textures: Vec<String> = textures.into_iter().collect();
        if self.known(path).is_some_and(|e| e.stamp == stamp && e.kind == KIND_MATERIAL && e.status == STATUS_OK) {
            return (Outcome::Hit, textures);
        }
        let key = key_of(KIND_MATERIAL, 0, &[path.as_bytes(), &bytes]);
        (self.put(path, KIND_MATERIAL, stamp, key, [0; 2], || Ok(blob::material_blob(&mat))), textures)
    }

    /// One texture.
    pub fn texture(&self, tobj: &str) -> Outcome {
        wts_trace::span!("cook texture");
        let mut stamps = vec![self.vfs.stamp(tobj)];
        if stamps[0].is_none() {
            return Outcome::Missing;
        }
        // A plain `.tobj` points at a `.dds`, whose stamp counts too. (Packed
        // textures have no plain chunk, so this read fails at once for them.)
        if let Ok((dds, _)) = self.vfs.read(tobj).and_then(|b| wts_formats::texture::loose_tobj(&b)) {
            stamps.push(self.vfs.stamp(&dds));
            if stamps[1].is_none() {
                return Outcome::Failed(format!("{dds}: not found"));
            }
        }
        let stamp = stamp_hash(&stamps).unwrap_or(0) ^ u64::from(self.opts.texture_max);
        if let Some(e) = self.known(tobj).filter(|e| e.stamp == stamp && e.kind == KIND_TEXTURE && still_valid(e)) {
            return if e.status == STATUS_OK { Outcome::Hit } else { Outcome::Failed("failed in an earlier run (source unchanged)".into()) };
        }
        if self.late() {
            return Outcome::Deferred;
        }
        let source = match guarded(|| self.vfs.texture(tobj, self.opts.texture_max)) {
            Ok(t) => t,
            Err(e) => return self.fail(tobj, KIND_TEXTURE, stamp, format!("{e:#}")),
        };
        let two_channel = !source.rg16.is_empty();
        // How a source that is not block-compressed is stored: 0 BC7, 1 as it
        // is, 2 as its 16-bit two-channel levels.
        let mode = match (source.format.is_bc(), two_channel && self.opts.rg16_exact, self.opts.exact_textures) {
            (true, ..) => 1u32,
            (_, true, _) => 2,
            (_, _, exact) => u32::from(exact),
        };
        let head = [source.width, source.height, source.format.code(), u32::from(source.srgb), u32::from(source.repeat[0]), u32::from(source.repeat[1]), mode];
        let mut parts: Vec<&[u8]> = vec![bytemuck::cast_slice(&head)];
        parts.extend(source.mips.iter().map(Vec::as_slice));
        parts.extend(source.rg16.iter().map(Vec::as_slice));
        let key = key_of(KIND_TEXTURE, 0, &parts);
        let cooked_code = match mode {
            0 => Format::Bc7.code(),
            2 => Format::Rg16.code(),
            _ => source.format.code(),
        };

        let source_code = if two_channel { AUX_RG16 } else { source.format.code() as u8 };
        let aux = [source_code | u8::from(source.srgb) << 4, cooked_code as u8];
        self.put(tobj, KIND_TEXTURE, stamp, key, aux, || {
            Ok(match mode {
                0 => blob::texture_blob(&cook_texture(&source)?),
                2 => blob::texture_blob(&crate::texture::rg16_as_it_is(&source)),

                _ => blob::texture_blob(&crate::texture::as_it_is(&source)),
            })
        })

    }

    /// Writes the index. Call once when the cook is over.
    pub fn finish(&self, complete: bool) -> Result<()> {
        wts_trace::zone!("cook write index");
        let mut s = self.lock();
        self.save(&mut s, complete)
    }

    pub fn cache(&self) -> &Path {
        &self.opts.cache
    }
}

/// Adds one asset to its archive's row.
fn note(by: &mut BTreeMap<String, ArchiveStats>, vfs: &Vfs, named: &Named, kind: u8, path: &str, o: &Outcome) {
    let archive = match o {
        Outcome::Missing => named.named_in.get(path).and_then(|def| vfs.archive_of(def)).unwrap_or("(named by a model or a material)"),
        _ => vfs.archive_of(path).unwrap_or("(none)"),
    };
    let row = by.entry(archive.to_string()).or_default();
    match o {
        Outcome::Missing => row.missing += 1,
        Outcome::Failed(_) => row.failed += 1,
        Outcome::Deferred => {}
        _ => match kind {
            KIND_MESH => row.models += 1,
            KIND_MATERIAL => row.materials += 1,
            _ => row.textures += 1,
        },
    }
}

fn tally(stats: &mut KindStats, summary_failures: &mut Vec<(String, String)>, missing: &mut Vec<String>, path: &str, o: Outcome) {
    stats.total += 1;
    match o {
        Outcome::Hit => stats.hit += 1,
        Outcome::Reused => stats.reused += 1,
        Outcome::Cooked { raw, stored } => {
            stats.cooked += 1;
            stats.raw_bytes += raw;
            stats.stored_bytes += stored;
        }
        Outcome::Missing => {
            stats.missing += 1;
            missing.push(path.to_string());
        }
        Outcome::Failed(why) => {
            stats.failed += 1;
            summary_failures.push((path.to_string(), why));
        }
        Outcome::Deferred => stats.deferred += 1,
    }
}

/// Cooks everything the map definitions under `def/world` can reach.
pub fn cook_all(vfs: &Vfs, opts: Options, progress: bool) -> Result<Summary> {
    cook_all_roots(vfs, opts, &MAP_ROOTS.map(str::to_string), progress)
}

/// [`cook_all`] over several definition folders (`def/vehicle` adds trucks,
/// trailers, coaches, cars and traffic).
pub fn cook_all_roots(vfs: &Vfs, opts: Options, roots: &[String], progress: bool) -> Result<Summary> {
    wts_trace::zone!("cook all");
    let start = Instant::now();
    let cooker = Cooker::new(vfs, opts)?;
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| cooker.watchdog(&stop, progress));
        let out = cook_stages(vfs, &cooker, roots, start, progress);
        stop.store(true, Ordering::Relaxed);
        out
    })
}

fn cook_stages(vfs: &Vfs, cooker: &Cooker, roots: &[String], start: Instant, progress: bool) -> Result<Summary> {
    let mut sum = Summary { skipped_archives: vfs.skipped_archives().to_vec(), ..Default::default() };
    let mut named = Named::default();
    for root in roots {
        let n = enumerate_defs(vfs, root);
        named.models.extend(n.models);
        named.materials.extend(n.materials);
        named.textures.extend(n.textures);
        named.files_read += n.files_read;
        named.relative += n.relative;
        for (k, v) in n.named_in {
            named.named_in.entry(k).or_insert(v);
        }
    }
    // Standing people, each body in the pose of its idle clip (`crate::posed`); their materials are
    // the body's own, already named by `def/world`.
    named.models.extend(crate::posed::People::load(vfs).names());
    sum.enumerate_seconds = start.elapsed().as_secs_f64();
    if progress {
        eprintln!(
            "definitions: {} files name {} models, {} materials, {} textures ({} relative names ignored), {:.1} s",
            named.files_read,
            named.models.len(),
            named.materials.len(),
            named.textures.len(),
            named.relative,
            sum.enumerate_seconds
        );
    }

    cooker.set_stage("models");
    let t = Instant::now();
    let models: Vec<&String> = named.models.iter().collect();
    let done: Vec<(Outcome, Vec<String>)> = models.par_iter().map(|p| cooker.track(p, || cooker.model(p))).collect();
    let mut materials = named.materials.clone();
    for (p, (o, mats)) in models.iter().zip(done) {
        materials.extend(mats);
        note(&mut sum.by_archive, vfs, &named, KIND_MESH, p, &o);
        tally(&mut sum.models, &mut sum.failures, &mut sum.missing, p, o);
    }
    sum.models.seconds = t.elapsed().as_secs_f64();
    if progress {
        eprintln!("models: {:?}", sum.models);
    }

    cooker.set_stage("materials");
    let t = Instant::now();
    let materials: Vec<String> = materials.into_iter().collect();
    let done: Vec<(Outcome, Vec<String>)> = materials.par_iter().map(|p| cooker.track(p, || cooker.material(p))).collect();
    let mut textures = named.textures.clone();
    for (p, (o, tex)) in materials.iter().zip(done) {
        textures.extend(tex);
        note(&mut sum.by_archive, vfs, &named, KIND_MATERIAL, p, &o);
        tally(&mut sum.materials, &mut sum.failures, &mut sum.missing, p, o);
    }
    sum.materials.seconds = t.elapsed().as_secs_f64();
    if progress {
        eprintln!("materials: {:?}", sum.materials);
    }

    cooker.set_stage("textures");
    let t = Instant::now();
    let textures: Vec<String> = textures.into_iter().collect();
    let done: Vec<Outcome> = textures.par_iter().map(|p| cooker.track(p, || cooker.texture(p))).collect();
    for (p, o) in textures.iter().zip(done) {
        note(&mut sum.by_archive, vfs, &named, KIND_TEXTURE, p, &o);
        tally(&mut sum.textures, &mut sum.failures, &mut sum.missing, p, o);
    }
    sum.textures.seconds = t.elapsed().as_secs_f64();
    if progress {
        eprintln!("textures: {:?}", sum.textures);
    }

    sum.complete = sum.models.deferred + sum.materials.deferred + sum.textures.deferred == 0;
    cooker.finish(sum.complete)?;
    sum.failures.sort();
    sum.missing.sort();
    sum.missing_causes = sum
        .missing
        .iter()
        .map(|p| (p.clone(), missing_cause(vfs, p), named.named_in.get(p).cloned().unwrap_or_else(|| "(a model look or a material)".into())))
        .collect();
    sum.total_seconds = start.elapsed().as_secs_f64();
    write_report(cooker.cache(), &sum)?;
    Ok(sum)
}

/// Why a named path is not in the tree, from what the archives' own folder
/// listings hold next to it. Nothing about the file itself is invented.
pub fn missing_cause(vfs: &Vfs, path: &str) -> String {
    let (dir, name) = path.trim_start_matches('/').rsplit_once('/').unwrap_or(("", path));
    let (files, dirs) = vfs.list(dir);
    if files.is_empty() && dirs.is_empty() {
        // Walk up to the deepest folder that does exist.
        let mut up = dir;
        while let Some((parent, _)) = up.rsplit_once('/') {
            let (f, d) = vfs.list(parent);
            if !f.is_empty() || !d.is_empty() {
                return format!("folder absent (deepest folder present: /{parent})");
            }
            up = parent;
        }
        return "folder absent".into();
    }
    let has = |n: &str| files.iter().any(|f| f == n);
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    if ext == "pmd" {
        return match (has(name), has(&format!("{stem}.pmg"))) {
            (true, false) => "descriptor (.pmd) present, geometry (.pmg) absent".into(),
            (false, true) => "geometry (.pmg) present, descriptor (.pmd) absent".into(),
            (true, true) => "both files listed but not readable by path".into(),
            (false, false) => {
                if let Some(f) = files.iter().find(|f| f.eq_ignore_ascii_case(name)) {
                    format!("name differs in case in the archive ({f})")
                } else if files.iter().any(|f| f.starts_with(stem.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches("_lod"))) {
                    "folder present, model absent (other files of the same base name exist)".into()
                } else {
                    "folder present, model absent".into()
                }
            }
        };
    }
    if has(name) {
        "listed but not readable by path".into()
    } else if let Some(f) = files.iter().find(|f| f.eq_ignore_ascii_case(name)) {
        format!("name differs in case in the archive ({f})")
    } else if files.iter().any(|f| f.rsplit_once('.').is_some_and(|(s, _)| s == stem)) {
        "folder present, file absent (another file of the same stem exists)".into()
    } else {
        "folder present, file absent".into()
    }
}

/// `<cache>/report.txt`: the counts, then every failed and missing path.
pub fn write_report(cache: &Path, sum: &Summary) -> Result<()> {
    let mut s = String::new();
    s += &format!("complete: {}\n", sum.complete);
    for (name, k) in [("models", &sum.models), ("materials", &sum.materials), ("textures", &sum.textures)] {
        s += &format!(
            "{name}: total {} cooked {} reused {} hit {} missing {} failed {} deferred {}\n",
            k.total, k.cooked, k.reused, k.hit, k.missing, k.failed, k.deferred
        );
    }
    let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
    for (_, why) in &sum.failures {
        // Group by the reason without the path it starts with.
        *reasons.entry(why.rsplit(": ").next().unwrap_or(why).to_string()).or_default() += 1;
    }
    s += &format!("\nfailure reasons ({}):\n", sum.failures.len());
    for (why, n) in &reasons {
        s += &format!("{n}\t{why}\n");
    }
    s += "\nfailed:\n";
    for (p, why) in &sum.failures {
        s += &format!("{p}\t{why}\n");
    }
    s += &format!("\nmissing ({}):\n", sum.missing.len());
    for p in &sum.missing {
        s += &format!("{p}\n");
    }
    let mut causes: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, why, _) in &sum.missing_causes {
        *causes.entry(why).or_default() += 1;
    }
    s += &format!("\nmissing by cause ({}):\n", sum.missing_causes.len());
    for (why, n) in &causes {
        s += &format!("{n}\t{why}\n");
    }
    s += "\nmissing, with cause and the first definition file that names it:\n";
    for (p, why, def) in &sum.missing_causes {
        s += &format!("{p}\t{why}\t{def}\n");
    }
    s += &format!("
by archive ({}): models, materials, textures in the cache, then missing and failed
", sum.by_archive.len());
    for (name, a) in &sum.by_archive {
        s += &format!("{name}	{}	{}	{}	{}	{}
", a.models, a.materials, a.textures, a.missing, a.failed);
    }
    s += &format!("
archives not mounted ({}):
", sum.skipped_archives.len());
    for (name, why) in &sum.skipped_archives {
        s += &format!("{name}	{why}
");
    }
    let path = cache.join("report.txt");
    std::fs::write(&path, s).with_context(|| path.display().to_string())
}

/// Texture formats in the cache: (source format, sRGB, cooked format) to count.
pub fn texture_formats(store: &store::Store) -> BTreeMap<(String, bool, String), usize> {
    let name = |c: u8| if c == AUX_RG16 { "Rg16".to_string() } else { Format::from_code(u32::from(c)).map_or_else(|| format!("code {c}"), |f| format!("{f:?}")) };

    let mut out = BTreeMap::new();
    for e in store.entries().iter().filter(|e| e.kind == KIND_TEXTURE && e.status == STATUS_OK) {
        *out.entry((name(e.aux[0] & 15), e.aux[0] & 16 != 0, name(e.aux[1]))).or_default() += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_pages_are_named() {
        let text = "# image:/drop/a.mat, 1, 1\nvert_span:50\nimage:/Font/Sign/big_0.mat,  256,  128, 0.9\nimage:rel.mat, 1\nx41, 0, 0";
        assert_eq!(font_pages(text), ["/font/sign/big_0.mat"]);
    }

    #[test]
    fn quoted_strings() {
        let mut got = Vec::new();
        quoted("a: \"/x/y.pmd\"\n b: \"broken\n c: \"z.mat\" \"\"", |s| got.push(s.to_string()));
        assert_eq!(got, ["/x/y.pmd", "z.mat", ""]);
    }

    #[test]
    fn quoted_strings_skip_comments() {
        let text = "a: \"/keep/1.pmd\" # b: \"/drop/1.pmd\"\n#\tc: \"/drop/2.pmd\"\n// d: \"/drop/3.pmd\"\n/* e: \"/drop/4.pmd\"\n f: \"/drop/5.pmd\" */ g: \"/keep/2#x.pmd\"\nh: \"/keep/3.pmd\"";
        let mut got = Vec::new();
        quoted(text, |s| got.push(s.to_string()));
        assert_eq!(got, ["/keep/1.pmd", "/keep/2#x.pmd", "/keep/3.pmd"]);
    }

    #[test]
    fn keys_depend_on_every_part() {
        let a = key_of(1, 0, &[b"ab", b"c"]);
        assert_ne!(a, key_of(1, 0, &[b"a", b"bc"]));
        assert_ne!(a, key_of(2, 0, &[b"ab", b"c"]));
        assert_eq!(a, key_of(1, 0, &[b"ab", b"c"]));
    }
}
