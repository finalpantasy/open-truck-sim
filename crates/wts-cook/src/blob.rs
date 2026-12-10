//! The flat cooked layouts the whole-map cache stores.
//!
//! Every blob is a `repr(C)` header followed by sections of plain values. A
//! section is named by a [`Sec`] (byte offset from the blob start, element
//! count) and starts on a 16-byte boundary, so when the blob itself sits on a
//! 16-byte boundary (a pack file mapping, or a [`crate::store::Decoder`]
//! buffer) every section casts in place with `bytemuck`: no parse step.
//!
//! - mesh blob: what [`cook_mesh`](crate::cook_mesh) makes (vertices, indices,
//!   meshlets, submeshes with their LOD chain) plus the model's looks,
//!   variants, part names, per-variant visibility and material paths.
//! - texture blob: size, format, flags and up to 16 tight mip levels.
//! - material blob: effect name, texture slots and numeric attributes.

use bytemuck::{Pod, Zeroable};
use wts_formats::material::Material;
use wts_formats::model::Model;
use wts_formats::texture::Format;
use xxhash_rust::xxh3::xxh3_64;

use crate::mesh::{CookedMesh, GpuMeshlet, MeshInput, PieceExtra, Submesh, Vertex, VertexExtra, cook_mesh_ex};
use crate::texture::CookedTexture;

/// Bumped when a blob layout changes.
pub const BLOB_VERSION: u32 = 2;
pub const MESH_MAGIC: [u8; 4] = *b"WCMS";
pub const TEXTURE_MAGIC: [u8; 4] = *b"WCTX";
pub const MATERIAL_MAGIC: [u8; 4] = *b"WCMT";
pub const MAX_MIPS: usize = 16;

/// A section: byte offset from the blob start and element count.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct Sec {
    pub offset: u32,
    pub count: u32,
}

/// A string inside a blob's string section, with the hash of the path it
/// names (0 for strings that are not paths).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct StrRef {
    pub hash: u64,
    pub offset: u32,
    pub len: u32,
}

/// The form every cache path is keyed by: lower case, forward slashes, one
/// leading slash.
pub fn normalize(path: &str) -> String {
    let p = path.trim().replace('\\', "/").to_ascii_lowercase();
    format!("/{}", p.trim_start_matches('/'))
}

/// Hash of a normalized path; the index is sorted by it. Paths up to 511
/// bytes are normalized in a stack buffer (no heap allocation: material,
/// mesh and texture keys are hashed on the frame thread).
pub fn path_hash(path: &str) -> u64 {
    const CAP: usize = 512;
    let p = path.trim().as_bytes();
    let mut buf = [0u8; CAP];
    buf[0] = b'/';
    let mut n = 1;
    let mut lead = true;
    for &b in p {
        let b = if b == b'\\' { b'/' } else { b.to_ascii_lowercase() };
        if lead && b == b'/' {
            continue;
        }
        lead = false;
        if n == CAP {
            return xxh3_64(normalize(path).as_bytes());
        }
        buf[n] = b;
        n += 1;
    }
    xxh3_64(&buf[..n])
}

struct Flat(Vec<u8>);

impl Flat {
    fn new<H: Pod>() -> Self {
        Flat(vec![0; std::mem::size_of::<H>()])
    }
    fn sec<T: Pod>(&mut self, v: &[T]) -> Sec {
        self.0.resize(self.0.len().next_multiple_of(16), 0);
        let s = Sec { offset: self.0.len() as u32, count: v.len() as u32 };
        self.0.extend_from_slice(bytemuck::cast_slice(v));
        s
    }
    fn finish<H: Pod>(mut self, header: &H) -> Vec<u8> {
        self.0[..std::mem::size_of::<H>()].copy_from_slice(bytemuck::bytes_of(header));
        self.0.resize(self.0.len().next_multiple_of(16), 0);
        self.0
    }
}

#[derive(Default)]
struct Strings(Vec<u8>);

impl Strings {
    fn add(&mut self, s: &str, is_path: bool) -> StrRef {
        let r = StrRef { hash: if is_path && !s.is_empty() { path_hash(s) } else { 0 }, offset: self.0.len() as u32, len: s.len() as u32 };
        self.0.extend_from_slice(s.as_bytes());
        r
    }
}

fn header<H: Pod>(b: &[u8], magic: [u8; 4]) -> Option<&H> {
    let h = b.get(..std::mem::size_of::<H>())?;
    (h[0..4] == magic && h[4..8] == BLOB_VERSION.to_le_bytes()).then(|| bytemuck::try_from_bytes(h).ok()).flatten()
}

fn sec<T: Pod>(b: &[u8], s: Sec) -> &[T] {
    let len = s.count as usize * std::mem::size_of::<T>();
    b.get(s.offset as usize..s.offset as usize + len).and_then(|x| bytemuck::try_cast_slice(x).ok()).unwrap_or(&[])
}

fn text(strings: &[u8], r: StrRef) -> &str {
    strings.get(r.offset as usize..(r.offset + r.len) as usize).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("")
}

// ---------------------------------------------------------------- mesh

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct MeshHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub vertices: Sec,
    pub indices: Sec,
    pub meshlet_vertices: Sec,
    pub meshlet_triangles: Sec,
    pub meshlets: Sec,
    pub submeshes: Sec,
    pub looks: Sec,
    pub variants: Sec,
    pub part_names: Sec,
    /// `variants x parts` bytes, row per variant; 1 = shown.
    pub visible: Sec,
    /// `looks x material_slots` [`StrRef`]s, row per look.
    pub materials: Sec,
    pub strings: Sec,
    pub material_slots: u32,
    pub part_count: u32,
    /// One [`VertexExtra`] per vertex (colour, UV sets 1 and 2), or empty when
    /// the model has neither. Written after every other section, so the mesh
    /// codec carries it in the part it copies.
    pub extras: Sec,
}

/// The model metadata a mesh blob carries next to the geometry.
#[derive(Debug, Clone, Default)]
pub struct ModelMeta {
    pub looks: Vec<u64>,
    pub variants: Vec<u64>,
    pub part_names: Vec<u64>,
    pub visible: Vec<Vec<bool>>,
    pub materials: Vec<Vec<String>>,
}

/// A material path as a model stores it, made absolute.
pub fn resolve_material(model: &str, mat: &str) -> String {
    // A posed model (body plus clip, see `crate::posed`) keeps its materials beside the body.
    let model = crate::posed::split(model).0;
    if mat.is_empty() || mat.starts_with('/') {
        mat.to_string()
    } else {
        format!("{}/{mat}", model.rsplit_once('/').map_or("", |(d, _)| d))
    }
}

pub fn mesh_blob(mesh: &CookedMesh, meta: &ModelMeta) -> Vec<u8> {
    let mut f = Flat::new::<MeshHeader>();
    let mut strings = Strings::default();
    let slots = meta.materials.iter().map(Vec::len).max().unwrap_or(0);
    let mut refs = Vec::with_capacity(slots * meta.materials.len());
    for row in &meta.materials {
        for i in 0..slots {
            refs.push(strings.add(row.get(i).map_or("", String::as_str), true));
        }
    }
    let parts = meta.part_names.len();
    let mut visible = Vec::with_capacity(parts * meta.variants.len());
    for v in 0..meta.variants.len() {
        for p in 0..parts {
            visible.push(u8::from(meta.visible.get(v).and_then(|r| r.get(p)).copied().unwrap_or(true)));
        }
    }
    let h = MeshHeader {
        magic: MESH_MAGIC,
        version: BLOB_VERSION,
        min: mesh.min,
        max: mesh.max,
        vertices: f.sec(&mesh.vertices),
        indices: f.sec(&mesh.indices),
        meshlet_vertices: f.sec(&mesh.meshlet_vertices),
        meshlet_triangles: f.sec(&mesh.meshlet_triangles),
        meshlets: f.sec(&mesh.meshlets),
        submeshes: f.sec(&mesh.submeshes),
        looks: f.sec(&meta.looks),
        variants: f.sec(&meta.variants),
        part_names: f.sec(&meta.part_names),
        visible: f.sec(&visible),
        materials: f.sec(&refs),
        strings: f.sec(&strings.0),
        material_slots: slots as u32,
        part_count: parts as u32,
        extras: f.sec(if mesh.extras.len() == mesh.vertices.len() { &mesh.extras } else { &[] }),
    };
    f.finish(&h)
}

/// Cooks a model from its source bytes into a mesh blob. This is the one
/// function both the cache writer and the byte-equality test call.
pub fn cook_model_blob(path: &str, pmd: &[u8], pmg: &[u8], clip: Option<&[u8]>, leaf: &dyn Fn(&str) -> bool) -> anyhow::Result<Vec<u8>> {
    wts_trace::span!("cook_model_blob");
    let mut model = Model::parse(path, pmd, pmg)?;
    // A posed model (`crate::posed`): the first frame of its clip is baked into the vertices.
    if let Some(c) = clip {
        crate::posed::pose(&mut model, &wts_formats::anim::Clip::parse(c)?, 0);
    }
    crate::billboard::expand_model(&mut model, leaf);
    let inputs: Vec<MeshInput<'_>> = model
        .pieces
        .iter()
        .map(|p| MeshInput { material: p.material as u32, part: p.part as u32, positions: &p.positions, normals: &p.normals, uvs: &p.uvs, indices: &p.indices })
        .collect();
    // Vertex colour and UV sets 1 and 2 go with the mesh, as `Cache::model` cooks them.
    let extras: Vec<PieceExtra<'_>> = model.pieces.iter().map(|p| PieceExtra { colors: &p.colors, uv1: &p.uv1, uv2: &p.uv2 }).collect();
    let mesh = cook_mesh_ex(&inputs, &extras);
    let meta = ModelMeta {
        looks: model.desc.looks.clone(),
        variants: model.desc.variants.clone(),
        part_names: model.part_names.clone(),
        visible: model.desc.visible.clone(),
        materials: model.desc.materials.iter().map(|row| row.iter().map(|m| resolve_material(path, m)).collect()).collect(),
    };
    Ok(mesh_blob(&mesh, &meta))
}

/// A mesh blob read in place.
#[derive(Clone, Copy)]
pub struct MeshView<'a> {
    b: &'a [u8],
    pub header: &'a MeshHeader,
}

impl<'a> MeshView<'a> {
    /// None when the bytes are not a mesh blob of this version, or are not
    /// aligned for casting.
    pub fn new(b: &'a [u8]) -> Option<Self> {
        Some(MeshView { b, header: header(b, MESH_MAGIC)? })
    }
    pub fn vertices(&self) -> &'a [Vertex] {
        sec(self.b, self.header.vertices)
    }
    pub fn indices(&self) -> &'a [u32] {
        sec(self.b, self.header.indices)
    }
    pub fn meshlet_vertices(&self) -> &'a [u32] {
        sec(self.b, self.header.meshlet_vertices)
    }
    pub fn meshlet_triangles(&self) -> &'a [u32] {
        sec(self.b, self.header.meshlet_triangles)
    }
    pub fn meshlets(&self) -> &'a [GpuMeshlet] {
        sec(self.b, self.header.meshlets)
    }
    pub fn submeshes(&self) -> &'a [Submesh] {
        sec(self.b, self.header.submeshes)
    }
    /// Empty, or one per vertex.
    pub fn extras(&self) -> &'a [VertexExtra] {
        sec(self.b, self.header.extras)
    }
    pub fn looks(&self) -> &'a [u64] {
        sec(self.b, self.header.looks)
    }
    pub fn variants(&self) -> &'a [u64] {
        sec(self.b, self.header.variants)
    }
    pub fn part_names(&self) -> &'a [u64] {
        sec(self.b, self.header.part_names)
    }
    pub fn shows(&self, variant: usize, part: usize) -> bool {
        let v: &[u8] = sec(self.b, self.header.visible);
        v.get(variant * self.header.part_count as usize + part).is_none_or(|&x| x != 0)
    }
    /// The material of `slot` under `look`: (path hash, path). Empty when the
    /// slot is unused.
    pub fn material(&self, look: usize, slot: usize) -> (u64, &'a str) {
        let refs: &[StrRef] = sec(self.b, self.header.materials);
        let slots = self.header.material_slots as usize;
        match refs.get(look * slots + slot) {
            Some(r) if slot < slots => (r.hash, text(sec(self.b, self.header.strings), *r)),
            _ => (0, ""),
        }
    }
}

// ---------------------------------------------------------------- texture

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct TextureHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub width: u32,
    pub height: u32,
    /// [`Format::code`].
    pub format: u32,
    /// bit 0 sRGB, bit 1 repeat u, bit 2 repeat v.
    pub flags: u32,
    pub mip_count: u32,
    pub _pad: u32,
    /// Byte ranges of the tight mip levels, top first (`count` is bytes).
    pub mips: [Sec; MAX_MIPS],
}

pub fn texture_blob(t: &CookedTexture) -> Vec<u8> {
    let mut f = Flat::new::<TextureHeader>();
    let mut h = TextureHeader {
        magic: TEXTURE_MAGIC,
        version: BLOB_VERSION,
        width: t.width,
        height: t.height,
        format: t.format.code(),
        flags: u32::from(t.srgb) | u32::from(t.repeat[0]) << 1 | u32::from(t.repeat[1]) << 2,
        mip_count: t.mips.len().min(MAX_MIPS) as u32,
        ..Default::default()
    };
    for (i, m) in t.mips.iter().take(MAX_MIPS).enumerate() {
        h.mips[i] = f.sec(m);
    }
    f.finish(&h)
}

#[derive(Clone, Copy)]
pub struct TextureView<'a> {
    b: &'a [u8],
    pub header: &'a TextureHeader,
}

impl<'a> TextureView<'a> {
    pub fn new(b: &'a [u8]) -> Option<Self> {
        Some(TextureView { b, header: header(b, TEXTURE_MAGIC)? })
    }
    pub fn format(&self) -> Option<Format> {
        Format::from_code(self.header.format)
    }
    pub fn srgb(&self) -> bool {


        self.header.flags & 1 != 0
    }
    pub fn repeat(&self) -> [bool; 2] {
        [self.header.flags & 2 != 0, self.header.flags & 4 != 0]
    }
    pub fn mip(&self, level: usize) -> &'a [u8] {
        match self.header.mips.get(level) {
            Some(s) if level < self.header.mip_count as usize => sec(self.b, *s),
            _ => &[],
        }
    }
}

// ---------------------------------------------------------------- material

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct MaterialHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub effect: StrRef,
    /// [`TextureSlot`]s in file order.
    pub textures: Sec,
    /// [`Attribute`]s in file order.
    pub attributes: Sec,
    pub values: Sec,
    pub strings: Sec,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct TextureSlot {
    pub name: StrRef,
    /// The `.tobj` path; `hash` finds it in the index.
    pub path: StrRef,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct Attribute {
    pub name: StrRef,
    pub first_value: u32,
    pub value_count: u32,
}

pub fn material_blob(m: &Material) -> Vec<u8> {
    let mut f = Flat::new::<MaterialHeader>();
    let mut strings = Strings::default();
    let effect = strings.add(&m.effect, false);
    let textures: Vec<TextureSlot> = m.textures.iter().map(|(n, p)| TextureSlot { name: strings.add(n, false), path: strings.add(p, true) }).collect();
    let mut values = Vec::new();
    let attributes: Vec<Attribute> = m
        .attributes
        .iter()
        .map(|(n, v)| {
            let a = Attribute { name: strings.add(n, false), first_value: values.len() as u32, value_count: v.len() as u32 };
            values.extend_from_slice(v);
            a
        })
        .collect();
    let h = MaterialHeader {
        magic: MATERIAL_MAGIC,
        version: BLOB_VERSION,
        effect,
        textures: f.sec(&textures),
        attributes: f.sec(&attributes),
        values: f.sec(&values),
        strings: f.sec(&strings.0),
    };
    f.finish(&h)
}

#[derive(Clone, Copy)]
pub struct MaterialView<'a> {
    b: &'a [u8],
    pub header: &'a MaterialHeader,
}

impl<'a> MaterialView<'a> {
    pub fn new(b: &'a [u8]) -> Option<Self> {
        Some(MaterialView { b, header: header(b, MATERIAL_MAGIC)? })
    }
    fn text(&self, r: StrRef) -> &'a str {
        text(sec(self.b, self.header.strings), r)
    }
    pub fn effect(&self) -> &'a str {
        self.text(self.header.effect)
    }
    /// (slot name, `.tobj` path hash, `.tobj` path) in file order.
    pub fn textures(&self) -> impl Iterator<Item = (&'a str, u64, &'a str)> + 'a {
        let me = *self;
        sec::<TextureSlot>(self.b, self.header.textures).iter().map(move |s| (me.text(s.name), s.path.hash, me.text(s.path)))
    }
    /// The material as [`Material::parse`] gave it to the cooker: the same
    /// effect, textures and attributes in the same order, so everything
    /// derived from a parsed `.mat` (class, tint, base texture) comes out
    /// the same from the cache.
    pub fn to_material(&self, path: &str) -> Material {
        let values: &[f32] = sec(self.b, self.header.values);
        Material {
            path: path.to_string(),
            effect: self.effect().to_string(),
            textures: self.textures().map(|(name, _, tobj)| (name.to_string(), tobj.to_string())).collect(),
            attributes: sec::<Attribute>(self.b, self.header.attributes)
                .iter()
                .map(|a| (self.text(a.name).to_string(), values.get(a.first_value as usize..(a.first_value + a.value_count) as usize).unwrap_or(&[]).to_vec()))
                .collect(),
            // Not cooked: collision reads a `coll` piece's substance from the `.mat` itself.
            substance: None,
        }
    }
    pub fn attribute(&self, key: &str) -> Option<&'a [f32]> {
        let values: &[f32] = sec(self.b, self.header.values);
        sec::<Attribute>(self.b, self.header.attributes)
            .iter()
            .find(|a| self.text(a.name) == key)
            .and_then(|a| values.get(a.first_value as usize..(a.first_value + a.value_count) as usize))
    }
}
