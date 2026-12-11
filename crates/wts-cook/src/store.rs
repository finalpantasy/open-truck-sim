//! The whole-map cache on disk and the read API the runtime uses.
//!
//! ```text
//! <cache>/index.wtsi            flat index, memory-mapped
//! <cache>/packs/pack-0000.wtsp  cooked blobs, appended, each on a 16-byte boundary
//! <cache>/packs/pack-small.wtsp materials and blobs of at most 4 KiB, same form
//! <cache>/report.txt            what the last cook skipped or failed on
//! ```
//!
//! The index is an [`IndexHeader`], then [`IndexEntry`]s sorted by path hash,
//! then the path strings. An entry names a source path, the content key of
//! what was cooked (xxh3-128 of the source bytes and the cooker version), the
//! source's stamp when it was cooked, and where the blob sits. Blobs with the
//! same content key are stored once.
//!
//! A blob is stored raw, as one zstd frame ([`CODEC_ZSTD`]: textures and
//! materials) or, for meshes, as a zstd frame of the index-filtered stream
//! ([`CODEC_MESH`], [`crate::codec`]); tech-plan 2.3 has the numbers behind
//! that choice. Raw blobs cast straight out of the pack mapping. The others
//! are decoded into a caller-owned [`Decoder`] buffer, which is 16-byte
//! aligned and reused, so reading allocates nothing once its buffers have
//! grown to the largest blob. Either way the bytes that come back are a flat
//! blob for [`crate::blob`]'s views.


use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use bytemuck::{Pod, Zeroable};
use memmap2::Mmap;

use crate::blob::{normalize, path_hash};

pub const INDEX_MAGIC: [u8; 4] = *b"WTSI";
pub const INDEX_VERSION: u32 = 1;
/// The cooker version the cache keys carry: cooking and blob layouts.
pub const CACHE_VERSION: u32 = crate::COOK_VERSION * 1000 + crate::blob::BLOB_VERSION;

pub const KIND_MESH: u8 = 1;
pub const KIND_TEXTURE: u8 = 2;
pub const KIND_MATERIAL: u8 = 3;

pub const CODEC_RAW: u8 = 0;
pub const CODEC_ZSTD: u8 = 1;
/// Mesh blobs: `u32` stream length, then one zstd frame of the
/// [`crate::codec::mesh_pack`] stream.
pub const CODEC_MESH: u8 = 2;
/// zstd over a block-compressed texture blob whose block fields were
/// regrouped ([`crate::codec::tex_shuffle`]).
pub const CODEC_TEX: u8 = 3;

pub const STATUS_OK: u8 = 0;
/// The source did not parse or cook; kept so an unchanged source is not retried.
pub const STATUS_FAILED: u8 = 1;

/// A pack file is closed and the next one started past this size.
pub const PACK_ROLL: u64 = 4 << 30;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct IndexHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub cache_version: u32,
    pub entry_count: u32,
    pub strings_offset: u64,
    pub strings_len: u64,
    pub pack_count: u32,
    /// 1 when the cook that wrote this index got through every asset.
    pub complete: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct IndexEntry {
    pub path_hash: u64,
    pub key: [u64; 2],
    /// Hash of the source's `Vfs` stamp when it was cooked.
    pub stamp: u64,
    pub offset: u64,
    pub stored_len: u32,
    pub raw_len: u32,
    pub path_offset: u32,
    pub path_len: u16,
    pub pack: u16,
    pub kind: u8,
    pub codec: u8,
    pub status: u8,
    /// Textures: source format code | sRGB << 4, then the cooked format code.
    pub aux: [u8; 2],
    pub _pad: [u8; 3],
}

pub fn index_path(cache: &Path) -> PathBuf {
    cache.join("index.wtsi")
}

/// The pack number of the small-blob pack: every material and every other
/// blob of at most [`SMALL_MAX`] stored bytes. Kept apart so that the
/// thousands of tiny blobs a sector names sit close together and a loader
/// gets them with a few reads ([`read_plan`]).
pub const SMALL_PACK: u16 = u16::MAX;
pub const SMALL_MAX: usize = 4096;

pub fn pack_path(cache: &Path, pack: u16) -> PathBuf {
    if pack == SMALL_PACK {
        return cache.join("packs").join("pack-small.wtsp");
    }
    cache.join("packs").join(format!("pack-{pack:04}.wtsp"))
}

/// One read of a pack file that covers several blobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadGroup {
    pub pack: u16,
    /// Start and length of the read, both multiples of 4096.
    pub offset: u64,
    pub len: usize,
    /// (position in the entry list, byte offset of the stored blob in the read).
    pub items: Vec<(usize, usize)>,
}

/// Groups the stored blobs of `entries` into reads. Blobs of one pack whose
/// 4 KiB-aligned ranges lie within `gap` bytes of each other share a read, up
/// to `max_len` bytes per read; the bytes between them are read and ignored.
/// A read costs a fixed amount however small it is, so one read over a
/// region of small blobs beats one read per blob (docs/bench-cook.md).
pub fn read_plan(entries: &[IndexEntry], gap: u64, max_len: usize) -> Vec<ReadGroup> {
    let mut order: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].status == STATUS_OK).collect();
    order.sort_by_key(|&i| (entries[i].pack, entries[i].offset));
    let mut groups: Vec<ReadGroup> = Vec::new();
    for i in order {
        let e = &entries[i];
        let start = e.offset / 4096 * 4096;
        let end = (e.offset + u64::from(e.stored_len)).next_multiple_of(4096);
        if let Some(g) = groups.last_mut() {
            let g_end = g.offset + g.len as u64;
            if g.pack == e.pack && start <= g_end + gap && (end.max(g_end) - g.offset) as usize <= max_len {
                g.len = (end.max(g_end) - g.offset) as usize;
                g.items.push((i, (e.offset - g.offset) as usize));
                continue;
            }
        }
        groups.push(ReadGroup { pack: e.pack, offset: start, len: (end - start) as usize, items: vec![(i, (e.offset - start) as usize)] });
    }
    groups
}

/// What the runtime passes to [`read_plan`] ([`Store::read_many`]): blobs
/// within 64 KiB of each other share a read of at most 4 MiB. The reads are
/// buffered, so a read costs a system call and a copy; 64 KiB of gap copies in
/// about the time one more call takes.
pub const READ_GAP: u64 = 64 << 10;
pub const READ_MAX: usize = 4 << 20;

/// The buffer and the file handles one thread reads packs with
/// ([`Store::read_many`]). Kept per thread like a [`Decoder`]: a handle of
/// its own lets every thread read at once (Windows runs the reads of one
/// plain handle one after another).
#[derive(Default)]
pub struct Reader {
    /// 16-byte aligned, as blobs are in the packs.
    buf: Vec<u128>,
    files: Vec<(PathBuf, File)>,
}

impl Reader {
    pub fn new() -> Self {
        Self::default()
    }

    fn file(&mut self, path: PathBuf) -> Result<usize> {
        if let Some(i) = self.files.iter().position(|f| f.0 == path) {
            return Ok(i);
        }
        let file = File::open(&path).with_context(|| path.display().to_string())?;
        self.files.push((path, file));
        Ok(self.files.len() - 1)
    }
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], at: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, at)
}

#[cfg(not(windows))]
fn read_at(f: &File, buf: &mut [u8], at: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, at)
}

/// Writes the index atomically (temporary file, then rename).
pub fn write_index(cache: &Path, entries: &HashMap<String, IndexEntry>, pack_count: u32, complete: bool) -> Result<()> {
    wts_trace::span!("write_index");
    let mut list: Vec<(&String, IndexEntry)> = entries.iter().map(|(p, e)| (p, *e)).collect();
    list.sort_by(|a, b| (a.1.path_hash, a.0).cmp(&(b.1.path_hash, b.0)));
    let mut strings = Vec::new();
    for (p, e) in &mut list {
        e.path_offset = strings.len() as u32;
        e.path_len = p.len() as u16;
        strings.extend_from_slice(p.as_bytes());
    }
    let head = IndexHeader {
        magic: INDEX_MAGIC,
        version: INDEX_VERSION,
        cache_version: CACHE_VERSION,
        entry_count: list.len() as u32,
        strings_offset: (std::mem::size_of::<IndexHeader>() + list.len() * std::mem::size_of::<IndexEntry>()) as u64,
        strings_len: strings.len() as u64,
        pack_count,
        complete: u32::from(complete),
    };
    let mut out = Vec::with_capacity(head.strings_offset as usize + strings.len());
    out.extend_from_slice(bytemuck::bytes_of(&head));
    for (_, e) in &list {
        out.extend_from_slice(bytemuck::bytes_of(e));
    }
    out.extend_from_slice(&strings);
    let path = index_path(cache);
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, &out).with_context(|| tmp.display().to_string())?;
    std::fs::rename(&tmp, &path).with_context(|| path.display().to_string())?;
    Ok(())
}

/// A reusable zstd context and a 16-byte aligned output buffer.
pub struct Decoder {
    ctx: zstd::bulk::Decompressor<'static>,
    buf: Vec<u128>,
    /// The filtered stream of a [`CODEC_MESH`] blob, between zstd and meshopt.
    tmp: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Result<Self> {
        Ok(Decoder { ctx: zstd::bulk::Decompressor::new()?, buf: Vec::new(), tmp: Vec::new() })
    }

    /// Decodes stored bytes of `codec` ([`CODEC_ZSTD`] or [`CODEC_MESH`]) into
    /// the buffer: the flat blob, `raw_len` bytes, 16-byte aligned.
    pub fn decode(&mut self, codec: u8, src: &[u8], raw_len: usize) -> Result<&[u8]> {
        wts_trace::span!("cache decode");
        let _load = wts_trace::load::scope("zstd").values(src.len() as u64, raw_len as u64, 0);
        let words = raw_len.div_ceil(16);
        if self.buf.len() < words {
            self.buf.resize(words, 0);
        }
        let out = &mut bytemuck::cast_slice_mut::<u128, u8>(&mut self.buf)[..raw_len];
        match codec {
            CODEC_ZSTD => {
                let n = self.ctx.decompress_to_buffer(src, out)?;
                ensure!(n == raw_len, "decoded {n} bytes, index says {raw_len}");
            }
            CODEC_MESH => {
                ensure!(src.len() >= 4, "mesh entry cut short");
                let stream_len = u32::from_le_bytes([src[0], src[1], src[2], src[3]]) as usize;
                if self.tmp.len() < stream_len {
                    self.tmp.resize(stream_len, 0);
                }
                let n = self.ctx.decompress_to_buffer(&src[4..], &mut self.tmp[..stream_len])?;
                ensure!(n == stream_len, "decoded {n} stream bytes, entry says {stream_len}");
                crate::codec::mesh_unpack(&self.tmp[..stream_len], out)?;
            }
            CODEC_TEX => {
                if self.tmp.len() < raw_len {
                    self.tmp.resize(raw_len, 0);
                }
                let n = self.ctx.decompress_to_buffer(src, &mut self.tmp[..raw_len])?;
                ensure!(n == raw_len, "decoded {n} bytes, index says {raw_len}");
                crate::codec::tex_unshuffle(&self.tmp[..raw_len], out)?;
            }
            c => bail!("codec {c} is not known"),
        }
        Ok(&bytemuck::cast_slice::<u128, u8>(&self.buf)[..raw_len])
    }

    /// A [`CODEC_TEX`] entry decoded straight into a [`crate::texture::CookedTexture`]: zstd into the scratch
    /// stream, then each mip level unshuffled once into its own vector. Same texture as
    /// [`Decoder::decode`] followed by reading the blob; errors for anything else (use `decode` then).
    pub fn decode_texture(&mut self, src: &[u8], raw_len: usize) -> Result<crate::texture::CookedTexture> {
        wts_trace::span!("cache decode");
        let _load = wts_trace::load::scope("zstd").values(src.len() as u64, raw_len as u64, 0);
        if self.tmp.len() < raw_len {
            self.tmp.resize(raw_len, 0);
        }
        let n = self.ctx.decompress_to_buffer(src, &mut self.tmp[..raw_len])?;
        ensure!(n == raw_len, "decoded {n} bytes, index says {raw_len}");
        crate::codec::tex_unshuffle_levels(&self.tmp[..raw_len])
    }
}

/// The cache, opened for reading: the index and every pack memory-mapped.
pub struct Store {
    index: Mmap,
    packs: Vec<Option<Mmap>>,
    small: Option<Mmap>,
    /// The cache folder, for the pack handles of [`Reader`]s.
    cache: PathBuf,
}

/// Opens the cache whose index file is `index` (`<cache>/index.wtsi`).
pub fn open(index: &Path) -> Result<Store> {
    Store::open(index)
}

impl Store {
    pub fn open(index: &Path) -> Result<Store> {
        Self::open_with(index, true)
    }

    /// Opens a cache written by any cooker version that shares this blob
    /// layout ([`crate::blob::BLOB_VERSION`]). For tools that measure or
    /// compare caches; the runtime uses [`Store::open`], because an older
    /// cooker's blobs can differ in content though not in layout.
    pub fn open_layout(index: &Path) -> Result<Store> {
        Self::open_with(index, false)
    }

    fn open_with(index: &Path, strict: bool) -> Result<Store> {
        wts_trace::zone!("cache open");
        wts_trace::load_zone!("store open");
        let cache = index.parent().unwrap_or(Path::new("."));
        let file = File::open(index).with_context(|| index.display().to_string())?;
        // SAFETY: the cooker replaces the index by rename and only appends to
        // packs, so a mapping never sees bytes change under it.
        let map = unsafe { Mmap::map(&file)? };
        let size = std::mem::size_of::<IndexHeader>();
        ensure!(map.len() >= size, "{}: too short", index.display());
        let head: IndexHeader = bytemuck::pod_read_unaligned(&map[..size]);
        ensure!(head.magic == INDEX_MAGIC && head.version == INDEX_VERSION, "{}: not a cache index", index.display());
        let same = if strict { head.cache_version == CACHE_VERSION } else { head.cache_version % 1000 == crate::blob::BLOB_VERSION && head.cache_version <= CACHE_VERSION };
        ensure!(same, "{}: cooked by cooker version {} (this is {CACHE_VERSION})", index.display(), head.cache_version);
        let end = head.strings_offset.checked_add(head.strings_len).filter(|&e| e <= map.len() as u64);
        ensure!(end.is_some() && size + head.entry_count as usize * std::mem::size_of::<IndexEntry>() <= head.strings_offset as usize, "{}: cut short", index.display());
        let mut packs = Vec::new();
        for i in 0..head.pack_count {
            let p = pack_path(cache, i as u16);
            packs.push(match File::open(&p) {
                // SAFETY: as above; packs are append-only.
                Ok(f) if f.metadata().map(|m| m.len()).unwrap_or(0) > 0 => Some(unsafe { Mmap::map(&f)? }),
                _ => None,
            });
        }
        let small = match File::open(pack_path(cache, SMALL_PACK)) {
            // SAFETY: as above.
            Ok(f) if f.metadata().map(|m| m.len()).unwrap_or(0) > 0 => Some(unsafe { Mmap::map(&f)? }),
            _ => None,
        };
        Ok(Store { index: map, packs, small, cache: cache.to_path_buf() })
    }

    pub fn header(&self) -> IndexHeader {
        bytemuck::pod_read_unaligned(&self.index[..std::mem::size_of::<IndexHeader>()])
    }

    /// Every entry, sorted by path hash.
    pub fn entries(&self) -> &[IndexEntry] {
        let size = std::mem::size_of::<IndexHeader>();
        let n = self.header().entry_count as usize * std::mem::size_of::<IndexEntry>();
        bytemuck::cast_slice(&self.index[size..size + n])
    }

    pub fn path(&self, e: &IndexEntry) -> &str {
        let at = self.header().strings_offset as usize + e.path_offset as usize;
        self.index.get(at..at + usize::from(e.path_len)).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("")
    }

    /// The entry of a source path (any case, with or without the leading slash).
    pub fn find(&self, path: &str) -> Option<&IndexEntry> {
        let path = normalize(path);
        let hash = path_hash(&path);
        let all = self.entries();
        let first = all.partition_point(|e| e.path_hash < hash);
        all[first..].iter().take_while(|e| e.path_hash == hash).find(|e| self.path(e) == path)
    }

    /// The entry of a path by its hash alone (what blobs store for the paths
    /// they refer to).
    pub fn find_hash(&self, hash: u64) -> Option<&IndexEntry> {
        let all = self.entries();
        all.get(all.partition_point(|e| e.path_hash < hash)).filter(|e| e.path_hash == hash)
    }

    /// The stored bytes of an entry, straight from the pack mapping: the flat
    /// blob itself for [`CODEC_RAW`], one zstd frame for [`CODEC_ZSTD`].
    pub fn stored(&self, e: &IndexEntry) -> Option<&[u8]> {
        if e.status != STATUS_OK {
            return None;
        }
        let pack = if e.pack == SMALL_PACK { self.small.as_ref()? } else { self.packs.get(usize::from(e.pack))?.as_ref()? };
        pack.get(e.offset as usize..e.offset as usize + e.stored_len as usize)
    }

    /// The flat blob of an entry: the pack mapping itself when it is stored
    /// raw, else decoded into `dec`.
    pub fn blob<'a>(&'a self, e: &IndexEntry, dec: &'a mut Decoder) -> Result<&'a [u8]> {
        let stored = self.stored(e).with_context(|| format!("{}: no stored bytes", self.path(e)))?;
        wts_trace::load::mapped(if e.kind == KIND_TEXTURE { "store texture" } else { "store mesh" }, u64::from(e.pack), e.offset, stored, u64::from(e.raw_len), e.path_hash);
        match e.codec {
            CODEC_RAW => Ok(stored),
            c => dec.decode(c, stored, e.raw_len as usize),
        }
    }

    /// The stored bytes of every entry of `entries`, fetched with the grouped
    /// reads of [`read_plan`] ([`READ_GAP`], [`READ_MAX`]) instead of one page
    /// fault after another on the mappings. `each(i, stored)` gets entry `i`
    /// of the list with its stored bytes, 16-byte aligned, valid for the
    /// call; [`Store::decode`] turns them into the flat blob. Entries that
    /// did not cook are left out. Returns the number of reads made. Blocks
    /// on the reads: for jobs, never the main thread.
    pub fn read_many(&self, entries: &[IndexEntry], reader: &mut Reader, mut each: impl FnMut(usize, &[u8])) -> Result<usize> {
        let groups = read_plan(entries, READ_GAP, READ_MAX);
        for g in &groups {
            let kind = entries[g.items[0].0].kind;
            let mut load = wts_trace::load::scope("pack read").values(u64::from(g.pack), g.offset, g.len as u64).text(|| match kind {
                KIND_TEXTURE => "texture".into(),
                KIND_MATERIAL => "material".into(),
                _ => "model".into(),
            });
            load.set(3, g.items.len() as u64);
            let file = reader.file(pack_path(&self.cache, g.pack))?;
            let words = g.len.div_ceil(16);
            if reader.buf.len() < words {
                reader.buf.resize(words, 0);
            }
            let buf = &mut bytemuck::cast_slice_mut::<u128, u8>(&mut reader.buf)[..g.len];
            // The last read of a pack may reach past its end: it is rounded up to 4 KiB.
            let mut got = 0;
            while got < g.len {
                match read_at(&reader.files[file].1, &mut buf[got..], g.offset + got as u64) {
                    Ok(0) => break,
                    Ok(n) => got += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e).with_context(|| reader.files[file].0.display().to_string()),
                }
            }
            drop(load);
            for &(i, at) in &g.items {
                let e = &entries[i];
                let stored = buf.get(at..at + e.stored_len as usize).filter(|_| at + e.stored_len as usize <= got);
                let stored = stored.with_context(|| format!("{}: pack {} ends before its blob", self.path(e), g.pack))?;
                let name = match e.kind {
                    KIND_TEXTURE => "store texture",
                    KIND_MATERIAL => "store material",
                    _ => "store mesh",
                };
                wts_trace::load::mapped(name, u64::from(e.pack), e.offset, stored, u64::from(e.raw_len), e.path_hash);
                each(i, stored);
            }
        }
        // One large blob must not keep every thread's buffer large for good.
        if reader.buf.len() * 16 > 2 * READ_MAX {
            reader.buf = Vec::new();
        }
        Ok(groups.len())
    }

    /// The flat blob of an entry from its stored bytes ([`Store::read_many`]):
    /// the bytes themselves when it is stored raw, else decoded into `dec`.
    pub fn decode<'a>(&self, e: &IndexEntry, stored: &'a [u8], dec: &'a mut Decoder) -> Result<&'a [u8]> {
        match e.codec {
            CODEC_RAW => Ok(stored),
            c => dec.decode(c, stored, e.raw_len as usize),
        }
    }

    fn of_kind<'a>(&'a self, path: &str, kind: u8, dec: &'a mut Decoder) -> Option<&'a [u8]> {
        let e = *self.find(path).filter(|e| e.kind == kind)?;
        self.blob(&e, dec).ok()
    }

    /// The mesh blob cooked from a `.pmd` path ([`crate::blob::MeshView`]).
    pub fn mesh<'a>(&'a self, pmd: &str, dec: &'a mut Decoder) -> Option<&'a [u8]> {
        self.of_kind(pmd, KIND_MESH, dec)
    }

    /// The texture blob cooked from a `.tobj` path ([`crate::blob::TextureView`]).
    pub fn texture<'a>(&'a self, tobj: &str, dec: &'a mut Decoder) -> Option<&'a [u8]> {
        self.of_kind(tobj, KIND_TEXTURE, dec)
    }

    /// The material blob cooked from a `.mat` path ([`crate::blob::MaterialView`]).
    pub fn material<'a>(&'a self, mat: &str, dec: &'a mut Decoder) -> Option<&'a [u8]> {
        self.of_kind(mat, KIND_MATERIAL, dec)
    }
}

/// Appends blobs to the pack files.
pub struct PackWriter {
    cache: PathBuf,
    pack: u16,
    file: std::io::BufWriter<File>,
    offset: u64,
}

impl PackWriter {
    /// Continues after `used`: the highest (pack, end offset) the index knows.
    /// Anything a killed run left past that point is overwritten.
    pub fn open(cache: &Path, used: Option<(u16, u64)>) -> Result<Self> {
        std::fs::create_dir_all(cache.join("packs")).with_context(|| cache.display().to_string())?;
        let (pack, end) = used.unwrap_or((0, 0));
        let path = pack_path(cache, pack);
        let file = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&path).with_context(|| path.display().to_string())?;
        let offset = end.next_multiple_of(16);
        file.set_len(offset)?;
        let mut w = PackWriter { cache: cache.to_path_buf(), pack, file: std::io::BufWriter::with_capacity(1 << 20, file), offset };
        std::io::Seek::seek(&mut w.file, std::io::SeekFrom::Start(offset))?;
        Ok(w)
    }

    /// The writer of the small-blob pack ([`SMALL_PACK`]), continuing at `end`.
    pub fn open_small(cache: &Path, end: u64) -> Result<Self> {
        Self::open(cache, Some((SMALL_PACK, end)))
    }

    pub fn pack_count(&self) -> u32 {
        u32::from(self.pack) + 1
    }

    /// Writes one blob; returns (pack, offset).
    pub fn append(&mut self, bytes: &[u8]) -> Result<(u16, u64)> {
        if self.pack != SMALL_PACK && self.offset > 0 && self.offset + bytes.len() as u64 > PACK_ROLL {

            self.file.flush()?;
            self.pack += 1;
            let path = pack_path(&self.cache, self.pack);
            self.file = std::io::BufWriter::with_capacity(1 << 20, File::create(&path).with_context(|| path.display().to_string())?);
            self.offset = 0;
        }
        let at = (self.pack, self.offset);
        self.file.write_all(bytes)?;
        let end = self.offset + bytes.len() as u64;
        let padded = end.next_multiple_of(16);
        self.file.write_all(&[0u8; 16][..(padded - end) as usize])?;
        self.offset = padded;
        Ok(at)
    }

    pub fn flush(&mut self) -> Result<()> {
        Ok(self.file.flush()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob::{MeshView, ModelMeta, mesh_blob};
    use crate::mesh::{MeshInput, cook_mesh};

    #[test]
    fn layout_sizes() {
        assert_eq!(std::mem::size_of::<IndexHeader>(), 40);
        assert_eq!(std::mem::size_of::<IndexEntry>(), 64);
    }

    /// A generated mesh goes through pack + index and comes back byte-equal,
    /// both zstd-wrapped and raw, and casts in place.
    #[test]
    fn pack_index_round_trip() {
        let dir = std::env::temp_dir().join(format!("wts-cook-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p: Vec<[f32; 3]> = (0..9).map(|i| [(i % 3) as f32, 0.0, (i / 3) as f32]).collect();
        let n = vec![[0.0, 1.0, 0.0]; 9];
        let uv = vec![[0.0; 2]; 9];
        let idx = [0u32, 3, 1, 1, 3, 4, 1, 4, 2, 2, 4, 5, 3, 6, 4, 4, 6, 7, 4, 7, 5, 5, 7, 8];
        let mesh = cook_mesh(&[MeshInput { material: 0, part: 0, positions: &p, normals: &n, uvs: &uv, indices: &idx }]);
        let meta = ModelMeta { looks: vec![1], variants: vec![2], part_names: vec![3], visible: vec![vec![true]], materials: vec![vec!["/a/b.mat".into()]] };
        let blob = mesh_blob(&mesh, &meta);
        let packed = zstd::bulk::compress(&blob, 3).unwrap();

        let mut w = PackWriter::open(&dir, None).unwrap();
        let mut entries = HashMap::new();
        for (path, codec, bytes) in [("/m/zstd.pmd", CODEC_ZSTD, &packed), ("/m/raw.pmd", CODEC_RAW, &blob)] {
            let (pack, offset) = w.append(bytes).unwrap();
            entries.insert(
                path.to_string(),
                IndexEntry { path_hash: path_hash(path), offset, pack, stored_len: bytes.len() as u32, raw_len: blob.len() as u32, kind: KIND_MESH, codec, ..Default::default() },
            );
        }
        w.flush().unwrap();
        write_index(&dir, &entries, w.pack_count(), true).unwrap();
        drop(w);

        {
            let store = open(&index_path(&dir)).unwrap();
            let mut dec = Decoder::new().unwrap();
            assert_eq!(store.mesh("M/Zstd.pmd", &mut dec).unwrap(), &blob[..]);
            let raw = store.mesh("/m/raw.pmd", &mut dec).unwrap();
            assert_eq!(raw, &blob[..]);
            let view = MeshView::new(raw).expect("raw blob casts out of the mapping");
            assert_eq!(view.vertices().len(), 9);
            assert_eq!(view.indices(), &mesh.indices[..]);
            assert_eq!(view.material(0, 0).1, "/a/b.mat");
            assert_eq!(store.find_hash(view.material(0, 0).0), None);
            assert!(store.texture("/m/raw.pmd", &mut dec).is_none(), "kind is checked");
            assert!(store.mesh("/m/none.pmd", &mut dec).is_none());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
