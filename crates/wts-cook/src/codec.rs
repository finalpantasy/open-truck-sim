//! The mesh filter the pack files use before zstd ([`crate::store::CODEC_MESH`]).
//!
//! A mesh blob's index sections go through meshoptimizer's codecs
//! (zeux/meshoptimizer, MIT; `meshopt` crate): the triangle list through the
//! index codec, meshlet vertex lists through the index sequence codec (the
//! vertex codec exists behind a mask bit but is off, see [`MASK_DEFAULT`]).
//! Everything else (header, vertices, meshlet triangles, meshlets, submeshes,
//! names) is copied. The result is a byte stream that zstd then shrinks
//! further.

//!
//! ```text
//! u32 vertex bytes, u32 index bytes, u32 meshlet-vertex bytes, u32 mask
//! blob[..vertices.offset]            header and padding
//! vertices, indices, meshlet vertices: encoded where the mask bit (1, 2, 4)
//!                                    is set, else the section's own bytes
//! blob[meshlet_triangles.offset..]   the rest, as it is
//! ```
//!
//! Unpacking gives back the flat blob byte for byte, with one condition: the
//! index codec may rotate the three corners of a triangle (same triangle, same
//! winding, another first corner). [`canonical_mesh`] applies that rotation
//! once at cook time, so what the cooker calls "the blob" is already the form
//! the codec returns.

use std::mem::size_of;

use anyhow::{Result, ensure};
use meshopt::ffi;

use crate::blob::{MESH_MAGIC, MeshHeader, Sec, TEXTURE_MAGIC, TextureHeader};
use crate::mesh::Vertex;

const PREFIX: usize = 16;

struct Layout {
    v: Sec,
    i: Sec,
    m: Sec,
    tail: usize,
}

fn end(s: Sec, size: usize) -> usize {
    (s.offset as usize + s.count as usize * size).next_multiple_of(16)
}

/// The section layout this filter understands, read from a blob's first bytes.
fn layout(head: &[u8], raw_len: usize) -> Option<Layout> {
    let h: MeshHeader = bytemuck::try_pod_read_unaligned(head.get(..size_of::<MeshHeader>())?).ok()?;
    let (v, i, m, t) = (h.vertices, h.indices, h.meshlet_vertices, h.meshlet_triangles.offset as usize);
    let ok = h.magic == MESH_MAGIC
        && v.offset as usize >= size_of::<MeshHeader>()
        && end(v, size_of::<Vertex>()) == i.offset as usize
        && end(i, 4) == m.offset as usize
        && end(m, 4) == t
        && t <= raw_len
        && i.count.is_multiple_of(3);
    ok.then_some(Layout { v, i, m, tail: t })
}

fn words(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// The filtered stream of a mesh blob; None when the bytes are not a mesh
/// blob in the expected layout (the caller then stores them with plain zstd).
pub fn mesh_pack(blob: &[u8]) -> Option<Vec<u8>> {
    mesh_pack_with(blob, MASK_DEFAULT)
}

/// Sections the cooker's default sends through a meshopt codec.
/// Vertices stay out: on the sample of 500 ATS meshes the vertex codec made
/// the zstd result larger (float positions and UVs), while the two index
/// filters took the ratio from 3.04 to 4.46 (docs/bench-cook.md).
pub const MASK_DEFAULT: u32 = 6;

/// [`mesh_pack`] with a choice of which sections are encoded (bit 0 vertices,
/// bit 1 indices, bit 2 meshlet vertices).
pub fn mesh_pack_with(blob: &[u8], mask: u32) -> Option<Vec<u8>> {
    let l = layout(blob, blob.len())?;
    let vs = size_of::<Vertex>();
    let (vn, inn, mn) = (l.v.count as usize, l.i.count as usize, l.m.count as usize);
    let vertices = &blob[l.v.offset as usize..l.v.offset as usize + vn * vs];
    let indices = words(&blob[l.i.offset as usize..l.i.offset as usize + inn * 4]);
    let meshlet = words(&blob[l.m.offset as usize..l.m.offset as usize + mn * 4]);
    // SAFETY (all calls below): each encoder reads `count` elements of the
    // slice passed with it and writes at most `bound` bytes into `buf`.
    let mut enc: [Vec<u8>; 3] = Default::default();
    unsafe {
        if vn > 0 && mask & 1 != 0 {
            let bound = ffi::meshopt_encodeVertexBufferBound(vn, vs);
            enc[0] = vec![0; bound];
            let n = ffi::meshopt_encodeVertexBuffer(enc[0].as_mut_ptr(), bound, vertices.as_ptr().cast(), vn, vs);
            enc[0].truncate(n);
        }
        if inn > 0 && mask & 2 != 0 {
            let bound = ffi::meshopt_encodeIndexBufferBound(inn, vn.max(1));
            enc[1] = vec![0; bound];
            let n = ffi::meshopt_encodeIndexBuffer(enc[1].as_mut_ptr(), bound, indices.as_ptr(), inn);
            enc[1].truncate(n);
        }
        if mn > 0 && mask & 4 != 0 {
            let bound = ffi::meshopt_encodeIndexSequenceBound(mn, vn.max(1));
            enc[2] = vec![0; bound];
            let n = ffi::meshopt_encodeIndexSequence(enc[2].as_mut_ptr(), bound, meshlet.as_ptr(), mn);
            enc[2].truncate(n);
        }
    }
    if (vn > 0 && mask & 1 != 0 && enc[0].is_empty()) || (inn > 0 && mask & 2 != 0 && enc[1].is_empty()) || (mn > 0 && mask & 4 != 0 && enc[2].is_empty()) {
        return None;
    }
    if mask & 1 == 0 {
        enc[0] = vertices.to_vec();
    }
    if mask & 2 == 0 {
        enc[1] = blob[l.i.offset as usize..l.i.offset as usize + inn * 4].to_vec();
    }
    if mask & 4 == 0 {
        enc[2] = blob[l.m.offset as usize..l.m.offset as usize + mn * 4].to_vec();
    }
    let head = &blob[..l.v.offset as usize];
    let tail = &blob[l.tail..];
    let mut out = Vec::with_capacity(PREFIX + head.len() + enc.iter().map(Vec::len).sum::<usize>() + tail.len());
    for e in &enc {
        out.extend_from_slice(&(e.len() as u32).to_le_bytes());
    }
    out.extend_from_slice(&mask.to_le_bytes());
    out.extend_from_slice(head);
    for e in &enc {
        out.extend_from_slice(e);
    }
    out.extend_from_slice(tail);
    Some(out)
}

/// Rebuilds the flat blob from a [`mesh_pack`] stream. `out` is the whole
/// blob (its length comes from the index) and must be 4-byte aligned.
pub fn mesh_unpack(stream: &[u8], out: &mut [u8]) -> Result<()> {
    ensure!(stream.len() >= PREFIX + size_of::<MeshHeader>() && (out.as_ptr() as usize).is_multiple_of(4), "mesh stream cut short or output not aligned");
    let u = |at: usize| u32::from_le_bytes([stream[at], stream[at + 1], stream[at + 2], stream[at + 3]]) as usize;
    let lens = [u(0), u(4), u(8)];
    let mask = u(12);
    let l = layout(&stream[PREFIX..], out.len()).ok_or_else(|| anyhow::anyhow!("mesh stream header is not a mesh blob"))?;
    let head = l.v.offset as usize;
    let tail_len = out.len() - l.tail;
    ensure!(stream.len() == PREFIX + head + lens[0] + lens[1] + lens[2] + tail_len, "mesh stream length does not match its header");
    out[..head].copy_from_slice(&stream[PREFIX..PREFIX + head]);
    let mut at = PREFIX + head;
    let vs = size_of::<Vertex>();
    let parts = [(l.v, vs, l.i.offset as usize), (l.i, 4, l.m.offset as usize), (l.m, 4, l.tail)];
    for (k, (sec, size, next)) in parts.into_iter().enumerate() {
        let (from, n) = (sec.offset as usize, sec.count as usize);
        let src = &stream[at..at + lens[k]];
        at += lens[k];
        out[from + n * size..next].fill(0);
        if n == 0 {
            continue;
        }
        if mask & (1 << k) == 0 {
            ensure!(src.len() == n * size, "mesh stream section {k} has the wrong length");
            out[from..from + n * size].copy_from_slice(src);
            continue;
        }

        let dst = out[from..from + n * size].as_mut_ptr().cast();
        // SAFETY: `dst` has room for `n` elements of `size` bytes and is
        // 4-byte aligned (checked above; section offsets are multiples of 16).
        let rc = unsafe {
            match k {
                0 => ffi::meshopt_decodeVertexBuffer(dst, n, size, src.as_ptr(), src.len()),
                1 => ffi::meshopt_decodeIndexBuffer(dst, n, size, src.as_ptr(), src.len()),
                _ => ffi::meshopt_decodeIndexSequence(dst, n, size, src.as_ptr(), src.len()),
            }
        };
        ensure!(rc == 0, "meshopt decode of section {k} failed ({rc})");
    }
    out[l.tail..].copy_from_slice(&stream[at..]);
    Ok(())
}

/// A zeroed, 16-byte aligned buffer of `len` bytes (as `u128` words).
pub fn aligned(len: usize) -> Vec<u128> {
    vec![0u128; len.div_ceil(16)]
}

/// The blob in the form [`mesh_unpack`] returns it: triangle corners rotated
/// the way the index codec stores them. Blobs the filter does not take come
/// back unchanged.
pub fn canonical_mesh(blob: Vec<u8>) -> Vec<u8> {
    let Some(stream) = mesh_pack(&blob) else { return blob };
    let mut buf = aligned(blob.len());
    let out = &mut bytemuck::cast_slice_mut::<u128, u8>(&mut buf)[..blob.len()];
    match mesh_unpack(&stream, out) {
        Ok(()) => out.to_vec(),
        Err(_) => blob,
    }
}

// ---------------------------------------------------------------- textures

/// Field layout of one block: (offset, length) pairs covering the block.
/// Layouts are the public BC1 to BC5 block definitions (Microsoft, "Texture
/// Block Compression in Direct3D 11"): endpoints first, then index bits.
fn block_fields(format: u32) -> Option<(usize, &'static [(usize, usize)])> {
    use wts_formats::texture::Format;
    Some(match Format::from_code(format)? {
        Format::Bc1 => (8, &[(0, 2), (2, 2), (4, 4)]),
        Format::Bc4 => (8, &[(0, 1), (1, 1), (2, 6)]),
        Format::Bc2 => (16, &[(0, 8), (8, 2), (10, 2), (12, 4)]),
        Format::Bc3 => (16, &[(0, 1), (1, 1), (2, 6), (8, 2), (10, 2), (12, 4)]),
        Format::Bc5 => (16, &[(0, 1), (1, 1), (2, 6), (8, 1), (9, 1), (10, 6)]),
        _ => return None,
    })
}

/// The mip byte ranges of a texture blob that hold whole blocks, with the
/// block layout; None when the blob is not a block-compressed texture this
/// filter knows.
fn tex_layout(head: &[u8], len: usize) -> Option<(usize, &'static [(usize, usize)], Vec<(usize, usize)>)> {
    let h: TextureHeader = bytemuck::try_pod_read_unaligned(head.get(..size_of::<TextureHeader>())?).ok()?;
    if h.magic != TEXTURE_MAGIC {
        return None;
    }
    let (block, fields) = block_fields(h.format)?;
    let mut mips = Vec::new();
    for s in h.mips.iter().take(h.mip_count as usize) {
        let (at, n) = (s.offset as usize, s.count as usize);
        if at < size_of::<TextureHeader>() || at.checked_add(n)? > len {
            return None;
        }
        if n >= block * 2 && n % block == 0 {
            mips.push((at, n));
        }
    }
    Some((block, fields, mips))
}

/// The texture filter the pack files can use before zstd
/// ([`crate::store::CODEC_TEX`]): inside every mip level the block fields
/// are regrouped, all first endpoints together, then all second endpoints,
/// then all index bits (and the same for the second half of BC3 and BC5
/// blocks). Same bytes, same length, another order; zstd finds more repeats
/// in the grouped form. Lossless.
///
/// The idea and the BC1/BC3/BC4/BC5 groupings follow the "shuffle" step of
/// Microsoft's Game Asset Conditioning Library (MIT,
/// github.com/microsoft/Game-Asset-Conditioning-Library, `Lib/shuffle`, its
/// version 1 layouts); this is our own code.
pub fn tex_shuffle(blob: &[u8]) -> Option<Vec<u8>> {
    let (block, fields, mips) = tex_layout(blob, blob.len())?;
    let mut out = blob.to_vec();
    for (at, n) in mips {
        let (src, dst) = (&blob[at..at + n], &mut out[at..at + n]);
        let mut to = 0;
        for &(o, l) in fields {
            for b in src.chunks_exact(block) {
                dst[to..to + l].copy_from_slice(&b[o..o + l]);
                to += l;
            }
        }
    }
    Some(out)
}

/// Undoes [`tex_shuffle`]: `stream` is the shuffled blob, `out` gets the blob.
pub fn tex_unshuffle(stream: &[u8], out: &mut [u8]) -> Result<()> {
    ensure!(stream.len() == out.len(), "texture stream length does not match the index");
    let (block, fields, mips) = tex_layout(stream, stream.len()).ok_or_else(|| anyhow::anyhow!("texture stream header is not a block-compressed texture"))?;
    // Everything outside the regrouped levels is copied; each regrouped
    // level is written once, block by block, from its field streams.
    let mut done = 0;
    for (at, n) in mips {
        ensure!(at >= done, "texture levels overlap");
        out[done..at].copy_from_slice(&stream[done..at]);
        ungroup(block, fields, &stream[at..at + n], &mut out[at..at + n]);
        done = at + n;
    }
    out[done..].copy_from_slice(&stream[done..]);
    Ok(())
}

/// [`tex_unshuffle`] and the texture blob parse in one step: the unshuffled mip levels, each in its own vector,
/// written once. Same bytes as `tex_unshuffle` into a blob followed by copying each level out of it. Errors when the
/// stream is not a block-compressed texture blob or its levels are out of order or overlap (the caller then takes the
/// slow path, which decides what to do with such a blob).
pub fn tex_unshuffle_levels(stream: &[u8]) -> Result<crate::texture::CookedTexture> {
    use crate::blob::{BLOB_VERSION, TextureHeader};
    let (block, fields, regrouped) = tex_layout(stream, stream.len()).ok_or_else(|| anyhow::anyhow!("texture stream header is not a block-compressed texture"))?;
    let h: TextureHeader = bytemuck::try_pod_read_unaligned(&stream[..size_of::<TextureHeader>()]).map_err(|_| anyhow::anyhow!("texture header"))?;
    ensure!(h.version == BLOB_VERSION, "texture blob version");
    let format = wts_formats::texture::Format::from_code(h.format).ok_or_else(|| anyhow::anyhow!("texture format"))?;
    let mut mips = Vec::with_capacity(h.mip_count as usize);
    let mut end = 0usize;
    for l in 0..h.mip_count as usize {
        let Some(s) = h.mips.get(l) else {
            mips.push(Vec::new());
            continue;
        };
        let (at, n) = (s.offset as usize, s.count as usize);
        ensure!(at >= end && at + n <= stream.len(), "texture levels out of order");
        end = at + n;
        if regrouped.contains(&(at, n)) {
            let mut level = vec![0u8; n];
            ungroup(block, fields, &stream[at..at + n], &mut level);
            mips.push(level);
        } else {
            mips.push(stream[at..at + n].to_vec());
        }
    }
    Ok(crate::texture::CookedTexture { width: h.width, height: h.height, format, srgb: h.flags & 1 != 0, repeat: [h.flags & 2 != 0, h.flags & 4 != 0], mips })
}

/// One level back from field streams to blocks. The two block sizes get
/// their own loops with fixed-size copies, which the compiler turns into
/// plain loads and stores.
fn ungroup(block: usize, fields: &[(usize, usize)], src: &[u8], dst: &mut [u8]) {
    let n = dst.len() / block;
    // Where each field's stream starts in `src`.
    let mut starts = [0usize; 6];
    let mut at = 0;
    for (k, &(_, l)) in fields.iter().enumerate() {
        starts[k] = at;
        at += l * n;
    }
    let s = |k: usize| &src[starts[k]..starts[k] + fields[k].1 * n];
    match (block, fields) {
        // BC1 and BC4: two endpoints of `e` bytes, then the index bits.
        (8, &[(0, e), _, _]) if e == 2 => {
            for (((d, a), b), c) in dst.chunks_exact_mut(8).zip(s(0).chunks_exact(2)).zip(s(1).chunks_exact(2)).zip(s(2).chunks_exact(4)) {
                d[0..2].copy_from_slice(a);
                d[2..4].copy_from_slice(b);
                d[4..8].copy_from_slice(c);
            }
        }
        (8, &[(0, 1), _, _]) => {
            for (((d, a), b), c) in dst.chunks_exact_mut(8).zip(s(0)).zip(s(1)).zip(s(2).chunks_exact(6)) {
                d[0] = *a;
                d[1] = *b;
                d[2..8].copy_from_slice(c);
            }
        }
        // BC3: a BC4 half, then a BC1 half.
        (16, &[(0, 1), _, _, (8, 2), _, _]) => {
            let it = dst.chunks_exact_mut(16).zip(s(0)).zip(s(1)).zip(s(2).chunks_exact(6)).zip(s(3).chunks_exact(2)).zip(s(4).chunks_exact(2)).zip(s(5).chunks_exact(4));
            for ((((((d, a), b), c), e), f), g) in it {
                d[0] = *a;
                d[1] = *b;
                d[2..8].copy_from_slice(c);
                d[8..10].copy_from_slice(e);
                d[10..12].copy_from_slice(f);
                d[12..16].copy_from_slice(g);
            }
        }
        // BC5: two BC4 halves.
        (16, &[(0, 1), _, _, (8, 1), _, _]) => {
            let it = dst.chunks_exact_mut(16).zip(s(0)).zip(s(1)).zip(s(2).chunks_exact(6)).zip(s(3)).zip(s(4)).zip(s(5).chunks_exact(6));
            for ((((((d, a), b), c), e), f), g) in it {
                d[0] = *a;
                d[1] = *b;
                d[2..8].copy_from_slice(c);
                d[8] = *e;
                d[9] = *f;
                d[10..16].copy_from_slice(g);
            }
        }
        // Anything else (BC2): the plain loop.
        _ => {
            let mut from = 0;
            for &(o, l) in fields {
                for b in dst.chunks_exact_mut(block) {
                    b[o..o + l].copy_from_slice(&src[from..from + l]);
                    from += l;
                }
            }
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob::{MeshView, ModelMeta, mesh_blob};
    use crate::mesh::{MeshInput, cook_mesh};

    /// A generated grid mesh survives every mask, and the canonical form is
    /// stable: packing it again gives the same blob back.
    #[test]
    fn mesh_filter_round_trip() {
        let n = 24usize;
        let p: Vec<[f32; 3]> = (0..n * n).map(|i| [(i % n) as f32, ((i * 7) % 5) as f32 * 0.1, (i / n) as f32]).collect();
        let nrm = vec![[0.0, 1.0, 0.0]; n * n];
        let uv: Vec<[f32; 2]> = (0..n * n).map(|i| [(i % n) as f32 / n as f32, (i / n) as f32 / n as f32]).collect();
        let mut idx = Vec::new();
        for z in 0..n - 1 {
            for x in 0..n - 1 {
                let a = (z * n + x) as u32;
                idx.extend([a + 1, a, a + n as u32, a + 1, a + n as u32, a + n as u32 + 1]);
            }
        }
        let mesh = cook_mesh(&[MeshInput { material: 0, part: 0, positions: &p, normals: &nrm, uvs: &uv, indices: &idx }]);
        let meta = ModelMeta { looks: vec![1], variants: vec![2], part_names: vec![3], visible: vec![vec![true]], materials: vec![vec!["/a/b.mat".into()]] };
        let canon = canonical_mesh(mesh_blob(&mesh, &meta));
        for mask in 0..8 {
            let stream = mesh_pack_with(&canon, mask).expect("layout");
            let mut buf = aligned(canon.len());
            let out = &mut bytemuck::cast_slice_mut::<u128, u8>(&mut buf)[..canon.len()];
            mesh_unpack(&stream, out).expect("unpack");
            assert!(out == &canon[..], "mask {mask} changed the blob");
            let view = MeshView::new(out).expect("view");
            assert_eq!(view.vertices().len(), mesh.vertices.len());
        }
        assert!(mesh_pack(&canon).expect("layout").len() < canon.len());
    }

    /// Every block format with a layout goes through the shuffle and back.
    #[test]
    fn texture_shuffle_round_trip() {
        use crate::texture::CookedTexture;
        use wts_formats::texture::Format;
        for format in [Format::Bc1, Format::Bc2, Format::Bc3, Format::Bc4, Format::Bc5] {
            let bb = format.block_bytes();
            let mips: Vec<Vec<u8>> = [16usize, 8, 4].iter().map(|s| (0..(s / 4) * (s / 4) * bb).map(|i| (i * 31 % 251) as u8).collect()).collect();
            let blob = crate::blob::texture_blob(&CookedTexture { width: 16, height: 16, format, srgb: false, repeat: [true, true], mips });
            let stream = tex_shuffle(&blob).expect("layout");
            assert!(stream != blob, "{format:?} was not regrouped");
            let mut out = vec![0u8; blob.len()];
            tex_unshuffle(&stream, &mut out).expect("unshuffle");
            assert!(out == blob, "{format:?} did not come back");
        }
        let plain = crate::blob::texture_blob(&CookedTexture { width: 4, height: 4, format: Format::Rgba8, srgb: false, repeat: [true, true], mips: vec![vec![7; 64]] });
        assert!(tex_shuffle(&plain).is_none());
    }
}
