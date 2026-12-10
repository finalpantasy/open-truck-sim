//! The game's files as one read-only tree over memory-mapped HashFS v2
//! archives, plus loose folders (mods) in front of them.
//!
//! Format sources (public):
//! - HashFS v2 layout: the doc comment of `rw-hashfs` (Roadwright), which
//!   follows the open readers in sk-zk's TruckLib (`TruckLib.HashFs`, MIT)
//!   and the SCS modding wiki page "Game file system".
//! - Packed texture entries (image, sample and pixel chunks, GDeflate tiles):
//!   TruckLib's `HashFsV2Reader` and DirectStorage's GDeflate tile stream
//!   description (Microsoft DirectStorage, MIT).
//!
//! Lookup order (which archive wins when several hold one path) follows how
//! the game mounts them: DLC archives over the base ones, so DLC map sectors
//! replace the base copies at state borders. Within each group, later names
//! win. This is an assumption checked only by the pictures so far.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use memmap2::Mmap;

use crate::texture::{self, Texture};

const CHUNK_IMAGE: u8 = 0x01;
const CHUNK_SAMPLE: u8 = 0x02;
const CHUNK_PLAIN: u8 = 0x80;
const CHUNK_DIRECTORY: u8 = 0x81;
const CHUNK_MIP0: u8 = 0x82;
const CHUNK_MIP1: u8 = 0x83;
const CHUNK_MIPTAIL: u8 = 0x84;

#[derive(Clone, Copy)]
struct Entry {
    first: u32,
    count: u16,
}

struct Archive {
    name: String,
    map: Mmap,
    salt: u16,
    entries: HashMap<u64, Entry>,
    metadata: Vec<u32>,
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("4"))
}
fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("8"))
}

fn inflate(raw: &[u8], expected: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(expected);
    // One byte past `expected` is enough to see a stream that is too long; a damaged one cannot fill memory.
    flate2::read::ZlibDecoder::new(raw).take(expected as u64 + 1).read_to_end(&mut out)?;
    ensure!(out.len() == expected, "inflated {} bytes, expected {expected}", out.len());
    Ok(out)
}

/// Where a payload sits in its archive and how it is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Payload {
    pub compression: u8,
    pub stored: u32,
    pub size: u32,
    pub offset: u64,
}

impl Archive {
    fn open(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).with_context(|| path.display().to_string())?;
        // SAFETY: the game's archives are not written while we run.
        let map = unsafe { Mmap::map(&file)? };
        ensure!(map.len() >= 0x2c && &map[0..4] == b"SCS#", "{}: not a HashFS archive", path.display());
        ensure!(le16(&map, 4) == 2, "{}: HashFS version {} (only 2)", path.display(), le16(&map, 4));
        let salt = le16(&map, 6);
        let entry_count = le32(&map, 0x0c) as usize;
        let entry_len = le32(&map, 0x10) as usize;
        let words = le32(&map, 0x14) as usize;
        let meta_len = le32(&map, 0x18) as usize;
        // Offsets are u64 in the file: a damaged header must not wrap the range check.
        let span = |at: u64, len: usize| usize::try_from(at).ok().and_then(|at| map.get(at..at.checked_add(len)?));
        let entries_raw = span(le64(&map, 0x1c), entry_len).ok_or_else(|| anyhow!("{}: entry table out of range", path.display()))?;
        let meta_raw = span(le64(&map, 0x24), meta_len).ok_or_else(|| anyhow!("{}: metadata table out of range", path.display()))?;
        // Same cap as `rw-hashfs`: no table is over 256 MiB, so a damaged count cannot ask for gigabytes.
        const MAX_TABLE: usize = (1 << 28) - 1;
        ensure!(entry_count <= MAX_TABLE / 16 && words <= MAX_TABLE / 4, "{}: table sizes out of range", path.display());
        let table = inflate(entries_raw, entry_count * 16)?;
        let meta = inflate(meta_raw, words * 4)?;
        let metadata = meta.chunks_exact(4).map(|c| le32(c, 0)).collect();
        let entries = table
            .chunks_exact(16)
            .map(|e| (le64(e, 0), Entry { first: le32(e, 8), count: le16(e, 12) }))
            .collect();
        Ok(Archive {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            map,
            salt,
            entries,
            metadata,
        })
    }

    /// Checks that every stored payload lies inside the file. An archive that
    /// is still being downloaded has valid tables only by luck, and payloads
    /// past its end.
    fn complete(&self) -> Result<()> {
        for e in self.entries.values() {
            for (kind, at) in self.chunks(*e) {
                if kind < CHUNK_PLAIN {
                    continue;
                }
                let p = self.payload(at)?;
                let len = if p.compression == 0 { p.size } else { p.stored };
                ensure!(p.offset + u64::from(len) <= self.map.len() as u64, "incomplete archive: a payload ends at {:#x}, the file is {:#x} bytes", p.offset + u64::from(len), self.map.len());
            }
        }
        Ok(())
    }

    fn hash(&self, path: &str) -> u64 {
        let path = path.trim_matches('/');
        if self.salt == 0 {
            return rw_hashfs::city_hash64(path.as_bytes());
        }
        // The salt's decimal digits, then the path, in a stack buffer (lookups run on the frame thread).
        const CAP: usize = 512;
        let mut buf = [0u8; CAP];
        let mut digits = [0u8; 5];
        let mut d = digits.len();
        let mut s = self.salt;
        while s > 0 {
            d -= 1;
            digits[d] = b'0' + (s % 10) as u8;
            s /= 10;
        }
        let salt = &digits[d..];
        if salt.len() + path.len() > CAP {
            return rw_hashfs::city_hash64(format!("{}{path}", self.salt).as_bytes());
        }
        buf[..salt.len()].copy_from_slice(salt);
        buf[salt.len()..salt.len() + path.len()].copy_from_slice(path.as_bytes());
        rw_hashfs::city_hash64(&buf[..salt.len() + path.len()])
    }

    fn chunks(&self, e: Entry) -> impl Iterator<Item = (u8, usize)> + '_ {
        (0..usize::from(e.count))
            .filter_map(move |i| self.metadata.get(e.first as usize + i))
            .map(|&r| ((r >> 24) as u8, (r & 0x00ff_ffff) as usize))
    }

    fn payload(&self, at: usize) -> Result<Payload> {
        ensure!(at + 3 < self.metadata.len(), "metadata index out of range");
        let w0 = self.metadata[at];
        Ok(Payload {
            compression: (w0 >> 28) as u8,
            stored: w0 & 0x0fff_ffff,
            size: self.metadata[at + 1] & 0x0fff_ffff,
            offset: u64::from(self.metadata[at + 3]) * 16,
        })
    }

    fn raw(&self, p: Payload, len: u32) -> Result<&[u8]> {
        let at = p.offset as usize;
        self.map.get(at..at + len as usize).ok_or_else(|| anyhow!("{}: payload out of range", self.name))
    }

    /// A texture pixel chunk: GDeflate tiles when the low compression bit is set.
    fn packed(&self, p: Payload) -> Result<Vec<u8>> {
        if p.compression & 1 != 0 {
            texture::gdeflate_stream(self.raw(p, p.stored)?)
        } else {
            Ok(self.raw(p, p.size)?.to_vec())
        }
    }

    fn bytes(&self, p: Payload) -> Result<Vec<u8>> {
        let _load = wts_trace::load::scope("vfs read").values(p.offset, u64::from(p.stored), u64::from(p.size)).text(|| self.name.clone());
        match p.compression {
            0 => Ok(self.raw(p, p.size)?.to_vec()),
            1 => inflate(self.raw(p, p.stored)?, p.size as usize),
            k => bail!("compression {k} is not supported"),
        }
    }
}

/// Mount priority of an archive name (higher wins).
fn priority(name: &str) -> i32 {
    let n = name.to_ascii_lowercase();
    if n.starts_with("dlc_") {
        3
    } else if n == "def.scs" || n.starts_with("base_") {
        2
    } else if n == "base.scs" {
        1
    } else {
        0
    }
}

pub struct Vfs {
    /// Archives that could not be mounted: (file name, reason).
    skipped: Vec<(String, String)>,
    /// Loose folders first (mods).
    dirs: Vec<PathBuf>,
    /// Highest priority first.
    archives: Vec<Archive>,
}

/// A stable identity for a file's content, used by the cooker to see which
/// files changed after a game update: the archive it came from plus where and
/// how big it is there (a changed file moves or changes size), or the loose
/// file's length and time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Stamp(pub String);

impl Vfs {
    /// Opens every `.scs` archive in the game folder.
    pub fn open(game: &Path) -> Result<Self> {
        wts_trace::zone!("vfs open");
        let mut paths: Vec<PathBuf> = std::fs::read_dir(game)
            .with_context(|| game.display().to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "scs"))
            .collect();
        paths.sort();
        let mut archives = Vec::new();
        let mut skipped = Vec::new();
        // Each archive's header and entry table are read on their own thread (independent files); results are taken in
        // path order, so the archive list is the same as a sequential open.
        let opened: Vec<Result<Archive>> = std::thread::scope(|s| {
            let handles: Vec<_> = paths.iter().map(|p| s.spawn(move || Archive::open(p).and_then(|a| a.complete().map(|()| a)))).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(anyhow!("archive open panicked")))).collect()
        });
        for (p, r) in paths.iter().zip(opened) {
            match r {
                Ok(a) => archives.push(a),
                // Old HashFS v1 archives (none in current releases) and archives
                // still being downloaded are skipped and named.
                Err(e) => {
                    eprintln!("skipping {}: {e:#}", p.display());
                    skipped.push((p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), format!("{e:#}")));
                }
            }
        }
        ensure!(!archives.is_empty(), "no HashFS v2 archives in {}", game.display());
        // Stable sort: equal priority keeps name order; reverse so later names win.
        archives.reverse();
        archives.sort_by_key(|a| -priority(&a.name));
        // A map mod folder (`ots --map-mod DIR`, docs/testmap.md) sits in front of the archives.
        let dirs = std::env::var_os("OTS_MOD").map(|d| vec![PathBuf::from(d)]).unwrap_or_default();
        Ok(Vfs { skipped, dirs, archives })
    }

    /// A tree with no archives, for tests of the loose-folder rules.
    #[cfg(test)]
    pub(crate) fn loose_only() -> Self {
        Vfs { skipped: Vec::new(), dirs: Vec::new(), archives: Vec::new() }
    }

    /// One archive on its own (a mod's `.scs`).
    pub fn open_archive(path: &Path) -> Result<Self> {
        let archive = Archive::open(path).and_then(|a| a.complete().map(|()| a)).with_context(|| path.display().to_string())?;
        Ok(Vfs { skipped: Vec::new(), dirs: Vec::new(), archives: vec![archive] })
    }

    /// Puts a loose folder (a mod) in front of the archives.
    pub fn mount_dir(&mut self, dir: &Path) {
        self.dirs.insert(0, dir.to_path_buf());
    }

    /// Archives in the game folder that were not mounted, with the reason
    /// (not HashFS v2, or cut short: a download in progress).
    pub fn skipped_archives(&self) -> &[(String, String)] {
        &self.skipped
    }

    /// The archive a path is read from (`(loose)` for a mounted folder).
    pub fn archive_of(&self, path: &str) -> Option<&str> {
        if self.loose(path).is_some() {
            return Some("(loose)");
        }
        self.find(path).map(|(a, _)| a.name.as_str())
    }

    pub fn archive_names(&self) -> Vec<&str> {
        self.archives.iter().map(|a| a.name.as_str()).collect()
    }

    fn find(&self, path: &str) -> Option<(&Archive, Entry)> {
        self.archives.iter().find_map(|a| a.entries.get(&a.hash(path)).map(|e| (a, *e)))
    }

    fn loose(&self, path: &str) -> Option<PathBuf> {
        let rel = path.trim_matches('/');
        self.dirs.iter().map(|d| d.join(rel)).find(|p| p.is_file())
    }

    pub fn contains(&self, path: &str) -> bool {
        self.loose(path).is_some() || self.find(path).is_some()
    }

    /// See [`Stamp`]. None when the path is not found.
    pub fn stamp(&self, path: &str) -> Option<Stamp> {
        if let Some(p) = self.loose(path) {
            let m = std::fs::metadata(&p).ok()?;
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            return Some(Stamp(format!("loose:{}:{}", m.len(), t)));
        }
        let (a, e) = self.find(path)?;
        let mut s = a.name.clone();
        for (kind, at) in a.chunks(e) {
            if let Ok(p) = a.payload(at) {
                s += &format!(":{kind:x}@{:x}+{:x}/{:x}", p.offset, p.stored, p.size);
            }
        }
        Some(Stamp(s))
    }

    /// A plain file.
    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        if let Some(p) = self.loose(path) {
            return Ok(std::fs::read(p)?);
        }
        let (a, e) = self.find(path).ok_or_else(|| anyhow!("{path}: not found"))?;
        let at = a
            .chunks(e)
            .into_iter()
            .find(|(k, _)| *k == CHUNK_PLAIN || *k == CHUNK_DIRECTORY)
            .map(|(_, at)| at)
            .ok_or_else(|| anyhow!("{path}: not a plain file"))?;
        a.bytes(a.payload(at)?).with_context(|| path.to_string())
    }

    /// Names directly under `dir` (files, and subfolders without the leading
    /// slash), merged over all archives and loose folders.
    pub fn list(&self, dir: &str) -> (Vec<String>, Vec<String>) {
        let mut files = std::collections::BTreeSet::new();
        let mut dirs = std::collections::BTreeSet::new();
        for a in &self.archives {
            let Some(e) = a.entries.get(&a.hash(dir)) else { continue };
            let Some((_, at)) = a.chunks(*e).find(|(k, _)| *k == CHUNK_DIRECTORY) else { continue };
            let Ok(data) = a.payload(at).and_then(|p| a.bytes(p)) else { continue };
            if data.len() < 4 {
                continue;
            }
            let count = le32(&data, 0) as usize;
            let Some(lengths) = data.get(4..4 + count) else { continue };
            let mut pos = 4 + count;
            for &len in lengths {
                let Some(b) = data.get(pos..pos + usize::from(len)) else { break };
                pos += usize::from(len);
                let name = String::from_utf8_lossy(b).into_owned();
                match name.strip_prefix('/') {
                    Some(d) => {
                        dirs.insert(d.to_string());
                    }
                    None => {
                        files.insert(name);
                    }
                }
            }
        }
        for d in &self.dirs {
            if let Ok(rd) = std::fs::read_dir(d.join(dir.trim_matches('/'))) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if e.path().is_dir() {
                        dirs.insert(n);
                    } else {
                        files.insert(n);
                    }
                }
            }
        }
        (files.into_iter().collect(), dirs.into_iter().collect())
    }

    /// The texture a `.tobj` path stands for: a loose `.tobj` + `.dds`, or a
    /// packed archive entry. Top mips are skipped while the long side is over
    /// `max`, and split entries only decode the chunks needed.
    pub fn texture(&self, tobj: &str, max: u32) -> Result<Texture> {
        let from_dds = |b: &[u8]| -> Result<Texture> {
            let (dds, repeat) = texture::loose_tobj(b)?;
            let mut t = texture::dds(&self.read(&dds).with_context(|| dds.clone())?)?;
            t.repeat = repeat;
            t.cap(max);
            Ok(t)
        };
        if self.loose(tobj).is_some() {
            return from_dds(&self.read(tobj)?);
        }
        let (a, e) = self.find(tobj).ok_or_else(|| anyhow!("{tobj}: not found"))?;
        let chunks = || a.chunks(e);
        let at = |kind: u8| chunks().find(|(k, _)| *k == kind).map(|(_, at)| at);
        let Some(image) = at(CHUNK_IMAGE) else {
            return from_dds(&self.read(tobj)?);
        };
        ensure!(image + 1 < a.metadata.len(), "{tobj}: image chunk out of range");
        let meta = texture::ImageMeta::parse(a.metadata[image], a.metadata[image + 1]);
        let repeat = at(CHUNK_SAMPLE).and_then(|s| a.metadata.get(s)).map(|&w| texture::sample_repeat(w)).unwrap_or([true, true]);
        let mut skip = 0;
        while skip + 1 < meta.mips && (meta.width.max(meta.height) >> skip) > max {
            skip += 1;
        }
        let (blob, first) = if at(CHUNK_MIP0).is_some() {
            let (kind, first) = match skip {
                0 => (CHUNK_MIP0, 0),
                1 => (CHUNK_MIP1, 1),
                _ => (CHUNK_MIPTAIL, 2),
            };
            let p = a.payload(at(kind).ok_or_else(|| anyhow!("{tobj}: no chunk {kind:#x}"))?)?;
            let mut blob = a.packed(p)?;
            for k in [CHUNK_MIP1, CHUNK_MIPTAIL] {
                if k > kind {
                    if let Some(c) = at(k) {
                        let pad = blob.len().next_multiple_of(meta.image_align);
                        blob.resize(pad, 0);
                        blob.extend(a.packed(a.payload(c)?)?);
                    }
                }
            }
            (blob, first)
        } else {
            let c = at(CHUNK_MIPTAIL).or(at(CHUNK_PLAIN)).ok_or_else(|| anyhow!("{tobj}: no pixel chunk"))?;
            (a.packed(a.payload(c)?)?, 0)
        };
        let (format, srgb, mips, rg16) = texture::unpack_levels(&meta, &blob, first)?;
        let mut t = Texture {
            width: (meta.width >> first).max(1),
            height: (meta.height >> first).max(1),
            format,
            srgb,
            mips,
            repeat,
            rg16,
        };
        t.cap(max);
        Ok(t)
    }

    /// A packed cube texture (six faces) of the archives: the size, format, sRGB flag and, per face,
    /// the tight mip chain (top first). Face-major layout, each (face, mip) aligned as in a DDS array.
    pub fn cube(&self, tobj: &str) -> Result<texture::CubeTexture> {
        let (a, e) = self.find(tobj).ok_or_else(|| anyhow!("{tobj}: not found"))?;
        let chunks = || a.chunks(e);
        let at = |kind: u8| chunks().find(|(k, _)| *k == kind).map(|(_, at)| at);
        let image = at(CHUNK_IMAGE).ok_or_else(|| anyhow!("{tobj}: not a packed texture"))?;
        ensure!(image + 1 < a.metadata.len(), "{tobj}: image chunk out of range");
        let meta = texture::ImageMeta::parse(a.metadata[image], a.metadata[image + 1]);
        let skip = 0u32;
        let (blob, first) = if at(CHUNK_MIP0).is_some() {
            let (kind, first) = match skip {
                0 => (CHUNK_MIP0, 0),
                1 => (CHUNK_MIP1, 1),
                _ => (CHUNK_MIPTAIL, 2),
            };
            let p = a.payload(at(kind).ok_or_else(|| anyhow!("{tobj}: no chunk {kind:#x}"))?)?;
            let mut blob = a.packed(p)?;
            for k in [CHUNK_MIP1, CHUNK_MIPTAIL] {
                if k > kind {
                    if let Some(c) = at(k) {
                        let pad = blob.len().next_multiple_of(meta.image_align);
                        blob.resize(pad, 0);
                        blob.extend(a.packed(a.payload(c)?)?);
                    }
                }
            }
            (blob, first)
        } else {
            let c = at(CHUNK_MIPTAIL).or(at(CHUNK_PLAIN)).ok_or_else(|| anyhow!("{tobj}: no pixel chunk"))?;
            (a.packed(a.payload(c)?)?, 0)
        };
        ensure!(meta.faces == 6, "{tobj}: not a cube texture");
        texture::unpack_cube(&meta, &blob, first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(name: &str, edit: impl FnOnce(&mut Vec<u8>)) -> PathBuf {
        let mut b = vec![0u8; 0x2c];
        b[0..4].copy_from_slice(b"SCS#");
        b[4..6].copy_from_slice(&2u16.to_le_bytes());
        b[8..12].copy_from_slice(b"CITY");
        edit(&mut b);
        let p = std::env::temp_dir().join(format!("wts-vfs-{}-{name}.scs", std::process::id()));
        std::fs::write(&p, &b).unwrap();
        p
    }

    /// A table offset near `u64::MAX` must be an error (a skipped archive), not a slice panic.
    #[test]
    fn table_offset_overflow_is_an_error() {
        let p = archive("offset", |b| {
            b[0x10..0x14].copy_from_slice(&1u32.to_le_bytes());
            b[0x1c..0x24].copy_from_slice(&u64::MAX.to_le_bytes());
        });
        let r = std::panic::catch_unwind(|| Archive::open(&p).is_err());
        std::fs::remove_file(&p).ok();
        assert_eq!(r.ok(), Some(true));
    }

    /// An entry count no archive could hold is an error, not a giant allocation.
    #[test]
    fn huge_entry_count_is_an_error() {
        let p = archive("count", |b| {
            b[0x0c..0x10].copy_from_slice(&u32::MAX.to_le_bytes());
            b[0x14..0x18].copy_from_slice(&u32::MAX.to_le_bytes());
        });
        let r = Archive::open(&p).is_err();
        std::fs::remove_file(&p).ok();
        assert!(r);
    }

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// Counts this thread's heap calls, to prove the lookup paths do not allocate.
    struct Counting;
    thread_local! { static COUNT: Cell<usize> = const { Cell::new(0) }; }
    // SAFETY: forwards to the system allocator unchanged.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            COUNT.with(|c| c.set(c.get() + 1));
            unsafe { System.alloc(l) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            COUNT.with(|c| c.set(c.get() + 1));
            unsafe { System.dealloc(p, l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            COUNT.with(|c| c.set(c.get() + 1));
            unsafe { System.realloc(p, l, n) }
        }
    }
    #[global_allocator]
    static A: Counting = Counting;

    fn mapped(name: &str) -> Mmap {
        let p = std::env::temp_dir().join(format!("wts-vfs-{}-{name}.bin", std::process::id()));
        std::fs::write(&p, [0u8; 64]).unwrap();
        let f = std::fs::File::open(&p).unwrap();
        // SAFETY: a private temp file nobody writes while mapped.
        let m = unsafe { Mmap::map(&f).unwrap() };
        std::fs::remove_file(&p).ok();
        m
    }

    #[test]
    fn lookups_do_not_allocate_and_hash_like_the_reference() {
        for salt in [0u16, 7, 65535] {
            let mut a = Archive { name: "x".into(), map: mapped(&format!("alloc{salt}")), salt, entries: HashMap::new(), metadata: vec![(1 << 24) | 5, (2 << 24) | 6, 9] };
            let reference = |p: &str| {
                let p = p.trim_matches('/');
                if salt == 0 { rw_hashfs::city_hash64(p.as_bytes()) } else { rw_hashfs::city_hash64(format!("{salt}{p}").as_bytes()) }
            };
            let long = format!("/{}", "d/".repeat(300));
            for p in ["/def/world/sector.def", "def", "", "/", "//a//", long.as_str()] {
                assert_eq!(a.hash(p), reference(p), "salt {salt} {p:?}");
            }
            a.entries.insert(a.hash("/def/world/sector.def"), Entry { first: 0, count: 3 });
            let vfs = Vfs { skipped: Vec::new(), dirs: Vec::new(), archives: vec![a] };
            let mut seen = 0usize;
            let before = COUNT.with(Cell::get);
            for _ in 0..100 {
                assert!(vfs.contains("/def/world/sector.def"));
                assert!(!vfs.contains("/def/world/missing.def"));
                let (a, e) = vfs.find("def/world/sector.def").unwrap();
                seen += a.chunks(e).count();
            }
            let n = COUNT.with(Cell::get) - before;
            assert_eq!(seen, 300);
            assert_eq!(n, 0, "salt {salt}: {n} heap calls in lookups");
        }
    }
}
