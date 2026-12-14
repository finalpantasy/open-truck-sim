//! The graph on disk: the arrays as they are in memory, one after another,
//! in a file named by a hash of the game's archives (name, size and
//! modification time of every `.scs` in the game folder) and this crate's
//! format version. A game update or a DLC changes the hash; old files are
//! left for the owner to clear.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use bytemuck::Pod;
use memmap2::Mmap;

use crate::{Graph, Table};

/// Bump when the build's output or the file layout changes.
pub const FORMAT_VERSION: u32 = 18;
const MAGIC: &[u8; 8] = b"WTSNAV\0\0";


/// Cache folder: `WTS_NAV_CACHE`, else `wts-nav` under the cache root (`wts_formats::cache_root`).
pub fn dir() -> PathBuf {
    std::env::var_os("WTS_NAV_CACHE").map_or_else(|| wts_formats::cache_root::dir("wts-nav"), PathBuf::from)
}

/// The cache file for a game folder as it is now.
pub fn path_for(game: &Path) -> Result<PathBuf> {
    let mut stamps: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(game).with_context(|| game.display().to_string())? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "scs") {
            let meta = entry.metadata()?;
            let time = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
            stamps.push(format!("{}:{}:{time}", entry.file_name().to_string_lossy(), meta.len()));
        }
    }
    ensure!(!stamps.is_empty(), "no .scs archives in {}", game.display());
    stamps.sort();
    let mut text = format!("wts-nav {FORMAT_VERSION}\n");
    // A map mod (docs/testmap.md) gets its own graph: its map name and its root file as written.
    if let (Ok(map), Some(dir)) = (std::env::var("OTS_MAP"), std::env::var_os("OTS_MOD")) {
        let mbd = Path::new(&dir).join("map").join(format!("{map}.mbd"));
        let time = std::fs::metadata(&mbd).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        text.push_str(&format!("mod {map} {time}\n"));
    }
    for s in &stamps {
        text.push_str(s);
        text.push('\n');
    }
    Ok(dir().join(format!("{:016x}.nav", xxhash_rust::xxh3::xxh3_64(text.as_bytes()))))
}

/// Every array starts at a multiple of this in the file, so the mapped file can be read in place.
const ALIGN: u64 = 16;

/// A writer that knows its position, for the padding before each array.
struct Counted<W> {
    w: W,
    at: u64,
}

impl<W: Write> Counted<W> {
    fn bytes(&mut self, b: &[u8]) -> Result<()> {
        self.w.write_all(b)?;
        self.at += b.len() as u64;
        Ok(())
    }

    /// The element count, padding to [`ALIGN`], then the elements.
    fn put<T: Pod>(&mut self, data: &[T]) -> Result<()> {
        self.bytes(&(data.len() as u64).to_le_bytes())?;
        let pad = self.at.next_multiple_of(ALIGN) - self.at;
        self.bytes(&[0u8; ALIGN as usize][..pad as usize])?;
        self.bytes(bytemuck::cast_slice(data))
    }
}

/// Reads the sections of a mapped file in order.
struct Sections<'a> {
    map: &'a Arc<Mmap>,
    at: usize,
}

impl Sections<'_> {
    /// The count and byte position of the next section of `T`, and moves past it.
    fn next<T: Pod>(&mut self) -> Result<(usize, usize)> {
        let len = self.map.get(self.at..self.at + 8).context("cache file cut short")?;
        let len = u64::from_le_bytes(len.try_into()?);
        ensure!(len < 1 << 31, "section length {len} is not plausible");
        let start = (self.at + 8).next_multiple_of(ALIGN as usize);
        let end = start + len as usize * std::mem::size_of::<T>();
        ensure!(end <= self.map.len(), "cache file cut short");
        self.at = end;
        Ok((len as usize, start))
    }

    fn text(&mut self) -> Result<String> {
        let (len, at) = self.next::<u8>()?;
        Ok(String::from_utf8_lossy(&self.map[at..at + len]).into_owned())
    }

    fn table<T: Pod>(&mut self) -> Result<Table<T>> {
        let (len, at) = self.next::<T>()?;
        Table::mapped(self.map, at, len).context("cache section misaligned")
    }
}

pub fn save(graph: &Graph, path: &Path) -> Result<()> {
    wts_trace::zone!("nav cache save");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let part = path.with_extension("nav.part");
    {
        let mut w = Counted { w: BufWriter::with_capacity(1 << 20, File::create(&part).with_context(|| part.display().to_string())?), at: 0 };
        w.bytes(MAGIC)?;
        w.bytes(&FORMAT_VERSION.to_le_bytes())?;
        w.put(graph.map.as_bytes())?;
        w.put(graph.names.join("\n").as_bytes())?;
        w.put(graph.report.as_bytes())?;
        w.put(&graph.sectors)?;
        w.put(&graph.edges)?;
        w.put(&graph.succ)?;
        w.put(&graph.points)?;
        w.put(&graph.items)?;
        w.put(&graph.looks)?;
        w.put(&graph.cells)?;
        w.put(&graph.segs)?;
        w.put(&graph.alt)?;
        w.put(&graph.curve_len)?;
        w.put(&graph.snap_nodes)?;
        w.put(&graph.edge_snap)?;
        w.put(&graph.edge_slot)?;
        w.put(&graph.exits)?;
        w.put(&graph.prefab_nodes)?;
        w.put(&graph.map_lines)?;
        w.put(&graph.map_polys)?;
        w.put(&graph.map_poly_pts)?;
        w.w.flush()?;
    }
    std::fs::rename(&part, path).with_context(|| path.display().to_string())
}

/// The cached graph, or a fresh build saved for next time (a new game
/// version or a FORMAT_VERSION bump).
pub fn load_or_build(vfs: &wts_formats::vfs::Vfs, jobs: &wts_jobs::Jobs, path: &Path) -> Result<Graph> {
    if let Ok(g) = load(path) {
        return Ok(g);
    }
    let g = crate::build::build(vfs, jobs)?;
    if let Err(e) = save(&g, path) {
        eprintln!("lane graph not cached: {e:#}");
    }
    // Read back mapped: the arrays become file-backed instead of private heap.
    if let Ok(mapped) = load(path) {
        return Ok(mapped);
    }
    Ok(g)
}

/// The cached graph, its arrays read in place from the mapped file (file-backed memory, not
/// private: docs/process.md 2026-12-08). The file stays open while any array of it is alive.
pub fn load(path: &Path) -> Result<Graph> {
    wts_trace::zone!("nav cache load");
    let file = File::open(path).with_context(|| path.display().to_string())?;
    // SAFETY: the cache is written to a `.part` file and renamed into place, never changed after;
    // a changed file is a new name (the hash of the archives and FORMAT_VERSION).
    let map = Arc::new(unsafe { Mmap::map(&file) }.with_context(|| path.display().to_string())?);
    if map.len() < 12 || &map[..8] != MAGIC || map[8..12] != FORMAT_VERSION.to_le_bytes() {
        bail!("{}: not a wts-nav version {FORMAT_VERSION} file", path.display());
    }
    let mut s = Sections { map: &map, at: 12 };
    let map_name = s.text()?;
    let names = s.text()?.split('\n').map(str::to_string).collect();
    let report = s.text()?;
    Ok(Graph { map: map_name, names, report, sectors: s.table()?, edges: s.table()?, succ: s.table()?, points: s.table()?, items: s.table()?, looks: s.table()?, cells: s.table()?, segs: s.table()?, alt: s.table()?, curve_len: s.table()?, snap_nodes: s.table()?, edge_snap: s.table()?, edge_slot: s.table()?, exits: s.table()?, prefab_nodes: s.table()?, map_lines: s.table()?, map_polys: s.table()?, map_poly_pts: s.table()? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_then_load_maps_every_array() {
        let dir = std::env::temp_dir().join(format!("wts-nav-cache-{}", std::process::id()));
        let path = dir.join("g.nav");
        let g = Graph { map: "m".into(), names: vec!["a".into(), "b".into()], report: "r".into(), succ: vec![1u32, 2, 3].into(), points: vec![[1.0f32, 2.0, 3.0]].into(), alt: vec![0.5f32; 5].into(), snap_nodes: vec![[1.0f64, 2.0, 3.0]].into(), edge_snap: vec![[4u32, 5]].into(), edge_slot: vec![[1u8, 2]].into(), ..Graph::default() };
        save(&g, &path).unwrap();
        let back = load(&path).unwrap();
        assert_eq!((back.map.as_str(), back.names.len(), back.report.as_str()), ("m", 2, "r"));
        assert!(back.succ.is_mapped() && back.snap_nodes.is_mapped());
        assert_eq!((&back.succ[..], &back.points[..], &back.alt[..], &back.snap_nodes[..], &back.edge_snap[..], &back.edge_slot[..]), (&g.succ[..], &g.points[..], &g.alt[..], &g.snap_nodes[..], &g.edge_snap[..], &g.edge_slot[..]));
        drop(back);
        std::fs::remove_dir_all(&dir).ok();
    }
}
