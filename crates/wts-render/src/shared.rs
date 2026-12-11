//! Shared, reference-counted GPU resources for streamed chunks.
//!
//! A sector's models, materials and textures are mostly the same ones its
//! neighbours use. [`Renderer::add_chunk_shared`] takes a [`SharedChunk`]
//! whose meshes, materials and textures carry a 64-bit key (a path hash):
//! each is uploaded once, counted per chunk that uses it, and freed when the
//! last such chunk leaves. The chunk itself owns only its instances and draws.
//!
//! Nothing here does its work in one go on the render thread:
//! - taking a chunk in (looking up or placing every mesh and material) and
//!   giving one back are spread over frames, `RenderConfig::stream_ms_per_frame`
//!   each;
//! - instance and draw records are pointed at the shared arrays while they are
//!   copied into the staging buffer, inside the per-frame upload slice;
//! - spent payloads go to [`Renderer::take_garbage`] so the caller frees them
//!   on another thread (`RenderConfig::defer_drops`).
//!
//! Textures stream their mips by distance: a texture keeps on the GPU only the
//! mips from a first level on, chosen from the ground distance of the nearest
//! sector that uses it, and one level coarser everywhere for as long as the
//! total is over the texture budget of the view step. A change uploads a new
//! image in the normal upload slices and swaps it in between two frames.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, bail};
use wts_cook::{CookedMesh, CookedTexture};
use wts_stream::{SectorId, WorldPos};

use crate::chunks::ChunkId;
use crate::gpu_types::{DrawItem, Instance, MAT_VEG, MAX_CHUNKS, Material, NO_TEXTURE};
use crate::scene::Flat;
use crate::{A_DRAW, A_INDEX, A_INST, A_MAT, A_MESHLET, A_MTRI, A_MVERT, A_VERT, Chunk, ELEM, JobKind, NO_CHUNK, Renderer, flat_info};

/// The geometry arrays of a mesh, in upload order.
pub(crate) const MESH_ARENAS: [usize; 5] = [A_VERT, A_INDEX, A_MESHLET, A_MVERT, A_MTRI];
/// Upload parts of a mesh: its five arrays, then the vertex extras (see [`mesh_part`]).
pub(crate) const MESH_PARTS: usize = 6;
/// Meshes below this size are placed from the end of the arrays (see `Ranges::alloc_back`).
const SMALL_MESH_BYTES: u64 = 4 << 20;
/// A texture is full size while its nearest sector is closer than this, metres.
/// Each doubling of the distance from half of it on drops one mip.
const FULL_MIPS_M: f32 = 400.0;
/// The most steps the budget may take (see `mip_level`).
const MAX_BIAS: u32 = 8;
/// Budget steps that pull the full-size distance in (400, 200, 100, 50 m)
/// before any level is dropped next to the camera.
const NEAR_STEPS: u32 = 3;
/// A texture is made coarser only when it would still be coarser this much closer.
const COARSEN_MARGIN: f32 = 0.75;
/// Measuring only: env `WTS_TEX_MARGIN` replaces [`COARSEN_MARGIN`]. At 1 a texture's first mip
/// depends on the camera position alone, not on what was loaded before, so two runs that
/// streamed in a different order show the same textures.
fn coarsen_margin() -> f32 {
    static M: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *M.get_or_init(|| std::env::var("WTS_TEX_MARGIN").ok().and_then(|v| v.parse().ok()).unwrap_or(COARSEN_MARGIN))
}
/// Texture changes started per evaluation.
const RESTREAMS_PER_PASS: u32 = 8;
/// With more than this waiting for upload, textures are not made coarser (sectors go first).
const BUSY_BYTES: u64 = 64 << 20;

/// Where a shared mesh's arrays come from. The renderer keeps the handle for
/// as long as the mesh is on the GPU.
pub trait MeshData: Send + Sync {
    fn mesh(&self) -> &CookedMesh;
}

impl MeshData for CookedMesh {
    fn mesh(&self) -> &CookedMesh {
        self
    }
}

#[derive(Clone)]
pub struct SharedMesh {
    /// The same key means the same mesh (a hash of the model path, or of the
    /// sector and index for a generated mesh).
    pub key: u64,
    pub data: Arc<dyn MeshData>,
}

#[derive(Clone)]
pub struct SharedTexture {
    pub key: u64,
    pub tex: Arc<CookedTexture>,
}

/// Where the renderer reads a streamed texture's pixels again after it dropped its CPU copy
/// (cooked textures in the store). Loads run on the source's own thread.
pub trait TextureSource: Send + Sync {
    /// True when `key` can be loaded again, so its pixels may be dropped after upload.
    fn has(&self, key: u64) -> bool;
    /// Asks for `key`. Must not block or allocate. False when the queue is full (asked again later).
    fn request(&self, key: u64) -> bool;
    /// Moves finished loads into `out` without growing it past [`TEX_READY_CAP`].
    fn take_ready(&self, out: &mut Vec<(u64, Arc<CookedTexture>)>);
}

/// Most finished texture loads handed over at once.
pub const TEX_READY_CAP: usize = 256;

/// `t` without its pixels: the same size, format and mip count, every mip empty.
pub(crate) fn shell_of(t: &CookedTexture) -> Arc<CookedTexture> {
    Arc::new(CookedTexture { width: t.width, height: t.height, format: t.format, srgb: t.srgb, repeat: t.repeat, mips: vec![Vec::new(); t.mips.len()] })
}

fn has_pixels(t: &CookedTexture) -> bool {
    t.mips.first().is_some_and(|m| !m.is_empty())
}

#[derive(Clone)]
pub struct SharedMaterial {
    pub key: u64,
    /// `MAT_*` bits.
    pub flags: u32,
    pub tint: [f32; 3],
    pub texture: Option<SharedTexture>,
    /// Draws with this material are left out.
    pub hidden: bool,
    /// What the light needs beyond the base texture.
    pub shading: SharedShading,
}

/// `scene::Shading` with keyed textures: the effect's formula, its second and
/// third texture layer and the light attributes. Built from the same
/// [`crate::scene::MaterialInfo`] as the static scene's materials.
#[derive(Clone)]
pub struct SharedShading {
    /// `FX_*`, already settled with [`crate::scene::MaterialInfo::settled_kind`].
    pub kind: u32,
    /// Second and third layer, then the normal map (`tsnmap` family).
    pub layers: [Option<SharedTexture>; 3],
    /// UV set of the normal map: 0, or 1 and 2 for `tsnmapuv` (its own set).
    pub nmap_uv: u32,
    pub add_ambient: f32,
    pub specular: [f32; 3],
    pub shininess: f32,
    /// `Material::k[1..4]`: reflection, Fresnel and glass tint (`gpu_types::pack_env`), or zeros.
    pub k: [u32; 3],
    /// `Material::n[2..4]`: the paint mask colours red and green ([`crate::gpu_types::pack_paint`]), or zeros.
    pub n: [u32; 2],
}

impl Default for SharedShading {
    fn default() -> Self {
        SharedShading { kind: crate::gpu_types::FX_DIF, layers: [None, None, None], nmap_uv: 0, add_ambient: 0.0, specular: [0.0; 3], shininess: 1.0, k: [0; 3], n: [0; 2] }
    }
}

/// A curve for [`SharedChunk::bend_curve`]: a Hermite curve in 32-bit from
/// its mesh's centre, and how a model is laid along it (the fields of
/// `wts_world::bent::BendParams`).
#[derive(Debug, Clone, Copy, Default)]
pub struct BendCurve {
    /// The curve's start, from the mesh centre.
    pub start: [f32; 3],
    /// End minus start.
    pub span: [f32; 3],
    pub tangent0: [f32; 3],
    pub tangent1: [f32; 3],
    /// 0 curve model, 1 road template on the right, 2 on the left.
    pub kind: u32,
    /// Copies along the whole curve.
    pub copies: u32,
    /// The part of the curve one copy covers, times `copies`.
    pub cover_copies: f32,
    pub z_hi: f32,
    pub div: f32,
    pub scale: f32,
    pub offset: f32,
    pub start_off: [f32; 2],
    pub end_off: [f32; 2],
    /// Roll at the start and the end (radians).
    pub roll: [f32; 2],
}

/// One draw for [`SharedChunk::draw_bent`]: every copy of one straight
/// submesh with one material.
#[derive(Debug, Clone, Copy)]
pub struct BentDraw<'a> {
    /// The straight mesh and submesh; the mesh's meshlet-vertex list also
    /// holds the copy list (`copy number | curve << 12` each, sorted).
    pub mesh: u32,
    pub submesh: u32,
    /// From [`SharedChunk::bend_bounds`].
    pub bounds: u32,
    pub material: u32,
    /// The copy list: first entry in the mesh's meshlet-vertex list, and how many.
    pub first_copy: u32,
    pub copies: u32,
    /// Every bent vertex is within this of the bounds' centre.
    pub radius: f32,
    /// Copies of the submesh's largest meshlet that fit one mesh-shader
    /// group (64 vertices, 124 triangles).
    pub batch: u32,
    /// The LODs to switch between: ranges inside the mesh, errors in metres.
    pub lods: &'a [wts_cook::Lod],
}

/// One sector's content for [`Renderer::add_chunk_shared`]. Build it off the
/// render thread: [`SharedChunk::new`], then every instance and draw.
pub struct SharedChunk {
    pub(crate) meshes: Vec<SharedMesh>,
    pub(crate) materials: Vec<SharedMaterial>,
    /// Instances and draws only; the draws still hold chunk-local numbers.
    pub(crate) flat: Arc<Flat>,
    // Set aside here so the render thread allocates nothing.
    pub(crate) mesh_slots: Vec<u32>,
    pub(crate) mat_slots: Vec<u32>,
    pub(crate) bases: Vec<[u32; 5]>,
    pub(crate) mat_index: Vec<u32>,
    /// The counts of `flat`, set by [`SharedChunk::seal`].
    pub(crate) info: Option<crate::SceneInfo>,
}

/// The bytes of a mesh's CPU arrays (for memory reports).
fn cpu_mesh_bytes(m: &CookedMesh) -> u64 {
    (std::mem::size_of_val(&m.vertices[..]) + std::mem::size_of_val(&m.extras[..]) + std::mem::size_of_val(&m.indices[..]) + std::mem::size_of_val(&m.meshlets[..]) + std::mem::size_of_val(&m.meshlet_vertices[..]) + std::mem::size_of_val(&m.meshlet_triangles[..])) as u64
}

impl SharedChunk {
    /// The CPU bytes of the meshes this chunk holds.
    pub fn cpu_bytes(&self) -> u64 {
        self.meshes.iter().map(|m| cpu_mesh_bytes(m.data.mesh())).sum()
    }

    pub fn new(meshes: Vec<SharedMesh>, materials: Vec<SharedMaterial>, instances: usize, draws: usize) -> Self {
        let flat = Flat { instances: Vec::with_capacity(instances), draws: Vec::with_capacity(draws), missing_textures: materials.iter().filter(|m| !m.hidden && m.texture.is_none()).count(), ..Default::default() };
        SharedChunk {
            mesh_slots: Vec::with_capacity(meshes.len()),
            mat_slots: Vec::with_capacity(materials.len()),
            bases: Vec::with_capacity(meshes.len()),
            mat_index: Vec::with_capacity(materials.len()),
            meshes,
            materials,
            flat: Arc::new(flat),
            info: None,
        }
    }

    /// Call last, on the thread that built the chunk: counts what it holds, so the render
    /// thread does not walk the draws when the chunk is added (0.7 ms a chunk at Los Angeles).
    pub fn seal(&mut self) {
        self.info = Some(crate::flat_info(&self.flat));
    }

    fn flat_mut(&mut self) -> &mut Flat {
        self.info = None;
        Arc::get_mut(&mut self.flat).expect("a chunk is built before it is added")
    }

    /// Adds an instance: translation from the sector origin and the columns of
    /// rotation times scale. Returns its number for [`SharedChunk::draw`].
    pub fn instance(&mut self, local: [f32; 3], basis: [[f32; 3]; 3]) -> u32 {
        let len = |c: [f32; 3]| (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
        let scale = len(basis[0]).max(len(basis[1])).max(len(basis[2]));
        let f = self.flat_mut();
        f.instances.push(Instance {
            hi: [local[0], local[1], local[2], scale],
            lo: [0.0; 4],
            c0: [basis[0][0], basis[0][1], basis[0][2], 0.0],
            c1: [basis[1][0], basis[1][1], basis[1][2], 0.0],
            c2: [basis[2][0], basis[2][1], basis[2][2], 0.0],
        });
        f.instances.len() as u32 - 1
    }

    /// Gives instance `i` a plant grey tint `g` (vegetation-complete R30, hi word 0 colour): the shader multiplies the vertex red of
    /// leaf and grass materials by `2 g / 255` (leaves-vertex-colour.md E). Stored in `c1.w`, which only a bent copy reads.
    pub fn set_instance_grey(&mut self, i: u32, g: u8) {
        if let Some(x) = self.flat_mut().instances.get_mut(i as usize) {
            x.c1[3] = f32::from(g) / 255.0;
        }
    }

    /// Adds a draw of one submesh of mesh `mesh` (index into the meshes given
    /// to `new`) at an instance with a material (index into the materials).
    /// False when it is left out: hidden material, or a number out of range.
    pub fn draw(&mut self, mesh: u32, submesh: u32, instance: u32, material: u32) -> bool {
        let Some(mat) = self.materials.get(material as usize) else { return false };
        let (hidden, veg) = (mat.hidden, mat.flags & MAT_VEG != 0);
        let Some(data) = self.meshes.get(mesh as usize).map(|m| m.data.mesh()) else { return false };
        let Some(s) = data.submeshes.get(submesh as usize).copied() else { return false };
        // Vertex extras sit this many elements after their vertex (see `mesh_part`); 0 = none.
        let extras = extras_bits(data, submesh as usize);
        let f = self.flat_mut();
        if instance as usize >= f.instances.len() {
            return false;
        }
        if hidden {
            f.hidden_draws += 1;
            return false;
        }
        if veg {
            f.vegetation_draws += 1;
        }
        // a[3] holds the chunk's mesh number until the draw is copied to the GPU.
        let mut item = DrawItem { a: [instance, material, s.vertex_base, mesh], b: [0, 0, 0, s.lod_count.max(1) | extras], sphere: [s.center[0], s.center[1], s.center[2], s.radius], ..Default::default() };
        for (l, lod) in s.lods.iter().enumerate().take(4) {
            item.lods[l] = [lod.first_index, lod.index_count, lod.first_meshlet, lod.meshlet_count];
            item.lod_error[l] = lod.error;
        }
        f.draws.push(item);
        true
    }

    /// [`SharedChunk::draw`] for a mesh whose `vertices` hold its vertex extras
    /// (colour, UV sets 1 and 2 as `wts_cook::mesh::VertexExtra`) after the
    /// `extras` real vertices, the way `scene::assemble` lays them out.
    pub fn draw_extras(&mut self, mesh: u32, submesh: u32, instance: u32, material: u32, extras: u32) -> bool {
        let drawn = self.draw(mesh, submesh, instance, material);
        if let (true, Some(d)) = (drawn, self.flat_mut().draws.last_mut()) {
            d.b[3] |= extras << 3;
        }
        drawn
    }

    /// Starts a mesh bent in the vertex stage (`shaders/common.glsl`, "models
    /// bent along a curve"): the point its curves are measured from. Its
    /// curves follow at once, in order, with [`SharedChunk::bend_curve`].
    /// Returns the instance number for [`SharedChunk::bend_bounds`].
    pub fn bend_mesh(&mut self, center: [f32; 3]) -> u32 {
        self.instance(center, [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]])
    }

    /// Adds the next curve of the mesh started last. Two instance slots, 160 bytes.
    pub fn bend_curve(&mut self, b: &BendCurve) {
        let f = self.flat_mut();
        f.instances.push(Instance {
            hi: [b.start[0], b.start[1], b.start[2], b.copies as f32],
            lo: [0.0; 4],
            c0: [b.span[0], b.span[1], b.span[2], b.kind as f32],
            c1: [b.tangent0[0], b.tangent0[1], b.tangent0[2], b.cover_copies],
            c2: [b.tangent1[0], b.tangent1[1], b.tangent1[2], b.z_hi],
        });
        f.instances.push(Instance { hi: [b.div, b.scale, b.offset, 0.0], lo: [0.0; 4], c0: [b.start_off[0], b.start_off[1], b.end_off[0], b.end_off[1]], c1: [b.roll[0], 0.0, 0.0, 0.0], c2: [b.roll[1], 0.0, 0.0, 0.0] });
    }

    /// Adds the middle of the bounds of bent draws of the mesh at instance
    /// `mesh` (from [`SharedChunk::bend_mesh`]), from the sector origin.
    /// One instance slot; returns its number for [`BentDraw::bounds`].
    pub fn bend_bounds(&mut self, mesh: u32, center: [f32; 3]) -> u32 {
        let f = self.flat_mut();
        let back = (f.instances.len() as u32).saturating_sub(mesh);
        f.instances.push(Instance { hi: [center[0], center[1], center[2], 1.0], lo: [0.0; 4], c0: [0.0, 0.0, 0.0, back as f32], c1: [0.0; 4], c2: [0.0; 4] });
        f.instances.len() as u32 - 1
    }

    /// Adds a draw of copies of one straight submesh, each bent along its
    /// curve in the vertex stage. False when left out.
    pub fn draw_bent(&mut self, b: &BentDraw) -> bool {
        // The list offset and the copy count travel as floats: whole numbers under 2^24.
        if b.copies == 0 || b.copies >= 1 << 24 || b.first_copy >= 1 << 24 || b.lods.is_empty() {
            return false;
        }
        if !self.draw(b.mesh, b.submesh, b.bounds, b.material) {
            return false;
        }
        let item = self.flat_mut().draws.last_mut().expect("just pushed");
        item.sphere = [b.first_copy as f32, b.copies as f32, b.batch.clamp(1, 31) as f32, b.radius];
        let lods = &b.lods[..b.lods.len().min(4)];
        item.lods = [[0; 4]; 4];
        item.lod_error = [0.0; 4];
        for (l, lod) in lods.iter().enumerate() {
            item.lods[l] = [lod.first_index, lod.index_count, lod.first_meshlet, lod.meshlet_count];
            item.lod_error[l] = lod.error;
        }
        // Bits 0..3 hold the LOD count; the vertex extras bits that `draw` set stay
        // (draw.vert and draw.mesh fetch them for bent copies too).
        item.b[3] = (item.b[3] & !7) | lods.len() as u32;
        true
    }

    /// Moves everything of `other` to the end of this chunk (a second model
    /// set in one moving object: the trailer behind the truck). Returns the
    /// number its first instance has here; its instances keep their order.
    /// Both chunks are still being built. Bent draws are not carried over.
    pub fn append(&mut self, other: SharedChunk) -> u32 {
        let (mesh0, mat0) = (self.meshes.len() as u32, self.materials.len() as u32);
        let theirs = Arc::try_unwrap(other.flat).unwrap_or_else(|_| panic!("a chunk is built before it is added"));
        self.meshes.extend(other.meshes);
        self.materials.extend(other.materials);
        self.mesh_slots.reserve(self.meshes.len());
        self.bases.reserve(self.meshes.len());
        self.mat_slots.reserve(self.materials.len());
        self.mat_index.reserve(self.materials.len());
        let f = self.flat_mut();
        let inst0 = f.instances.len() as u32;
        f.instances.extend(theirs.instances);
        f.draws.extend(theirs.draws.into_iter().map(|mut d| {
            d.a[0] += inst0;
            d.a[1] += mat0;
            d.a[3] += mesh0;
            d
        }));
        f.hidden_draws += theirs.hidden_draws;
        f.missing_textures += theirs.missing_textures;
        f.vegetation_draws += theirs.vegetation_draws;
        inst0
    }

    /// A second copy of a chunk that is still being built (the truck's, kept so
    /// the moving object can be put together again with another trailer).
    /// Mesh and texture data are shared, the instances and draws are copied.
    pub fn duplicate(&self) -> SharedChunk {
        SharedChunk {
            meshes: self.meshes.clone(),
            materials: self.materials.clone(),
            flat: Arc::new((*self.flat).clone()),
            info: None,
            mesh_slots: Vec::with_capacity(self.mesh_slots.capacity()),
            mat_slots: Vec::with_capacity(self.mat_slots.capacity()),
            bases: Vec::with_capacity(self.bases.capacity()),
            mat_index: Vec::with_capacity(self.mat_index.capacity()),
        }
    }

    pub fn draw_count(&self) -> usize {
        self.flat.draws.len()
    }

    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    pub fn material_count(&self) -> usize {
        self.materials.len()
    }
}

/// Spent payloads, handed out by [`Renderer::take_garbage`] to be dropped off
/// the render thread.
pub enum Garbage {
    Flat(Arc<Flat>),
    Mesh(Arc<dyn MeshData>),
    Texture(Arc<CookedTexture>),
    Spent(SharedChunk),
    Tables(Vec<[u32; 5]>, Vec<u32>),
    Slots(Vec<u32>, Vec<u32>),
}

/// Streamed textures, as of the last evaluation.
#[derive(Debug, Default, Clone, Copy)]
pub struct TextureStats {
    pub textures: u32,
    /// Bytes of mips on the GPU.
    pub resident_bytes: u64,
    /// Bytes the same textures take with every mip.
    pub full_bytes: u64,
    pub budget_bytes: u64,
    /// Mip levels dropped everywhere to fit the budget.
    pub bias: u32,
    /// Images replaced by a finer or coarser one so far.
    pub restreams: u64,
    /// Replacements being uploaded now.
    pub pending: u32,
    /// Bytes of pixels the CPU still holds for these textures: the ones the texture source cannot
    /// load again, and uploads under way. Each uploaded texture used to keep its whole mip chain here.
    pub cpu_bytes: u64,
}

pub(crate) struct MeshEntry {
    pub key: u64,
    pub refs: u32,
    /// (first element, count) in each of `MESH_ARENAS`.
    pub ranges: [(u32, u32); 5],
    /// The CPU arrays, until the upload job has copied them to the GPU; then `None` (they were the largest
    /// memory the process held, a second copy of every resident mesh).
    pub data: Option<Arc<dyn MeshData>>,
    /// Sequence number of its upload job.
    pub seq: u64,
}

pub(crate) struct MatEntry {
    pub key: u64,
    pub refs: u32,
    /// Its element in the material array.
    pub element: u32,
    /// Texture slot it holds a reference to, or `NO_TEXTURE`.
    pub tex: u32,
    /// The same for the second and third layer.
    pub layers: [u32; 3],
    pub value: Material,
    pub seq: u64,
}

pub(crate) struct Incoming {
    pub slot: u32,
    pub payload: SharedChunk,
    pub next_mesh: usize,
    pub next_mat: usize,
    /// True once the chunk has been set aside because a scene array was full.
    pub waited: bool,
}

pub(crate) struct Outgoing {
    pub meshes: Vec<u32>,
    pub mats: Vec<u32>,
}

/// Upload part `part` of a mesh: `MESH_ARENAS` in order, then (part 5) the
/// vertex extras, which go into the vertex array right after the vertices.
pub(crate) fn mesh_part(m: &CookedMesh, part: usize) -> &[u8] {
    match part {
        0 => bytemuck::cast_slice(&m.vertices),
        1 => bytemuck::cast_slice(&m.indices),
        2 => bytemuck::cast_slice(&m.meshlets),
        3 => bytemuck::cast_slice(&m.meshlet_vertices),
        4 => bytemuck::cast_slice(&m.meshlet_triangles),
        _ if extras_rows(m) != 0 => bytemuck::cast_slice(&m.extras),
        _ => &[],
    }
}

/// How many vertex-array elements after a vertex its extra sits (the mesh's
/// vertex count), or 0 when the mesh has no extras. The same layout as
/// `scene::assemble`; `DrawItem.b[3]` carries it shifted left by 3.
pub(crate) fn extras_offset(m: &CookedMesh) -> u32 {
    if m.extras_subs.is_empty() && !m.vertices.is_empty() && m.extras.len() == m.vertices.len() && m.vertices.len() < 1 << 26 { m.vertices.len() as u32 } else { 0 }
}

/// Vertex-array elements the mesh's extras take after its vertices: one per vertex, or
/// fewer when they are packed (`CookedMesh::extras_subs`).
pub(crate) fn extras_rows(m: &CookedMesh) -> usize {
    if m.extras_subs.is_empty() {
        extras_offset(m) as usize
    } else if m.extras_subs.len() == m.submeshes.len() && m.vertices.len() < 1 << 25 && m.extras.len() < 1 << 25 && m.extras_subs.iter().all(|s| (1..8).contains(&s[0]) && (s[1] as usize) < m.extras.len()) {
        m.extras.len()
    } else {
        0
    }
}

/// The extras part of `DrawItem.b[3]` for one submesh: bits 3..29 hold how many elements
/// after the submesh's first vertex its extras start, bits 29..32 the packed form (0: one
/// row per vertex, where the same number is the distance from any vertex to its extra).
pub(crate) fn extras_bits(m: &CookedMesh, submesh: usize) -> u32 {
    if m.extras_subs.is_empty() {
        return extras_offset(m) << 3;
    }
    if extras_rows(m) == 0 {
        return 0;
    }
    let [form, row] = m.extras_subs[submesh];
    (m.vertices.len() as u32 + row - m.submeshes[submesh].vertex_base) << 3 | form << 29
}

/// The coarsest first mip a texture may be cut down to: its top stays at least 32 texels.
pub(crate) fn max_base(t: &CookedTexture) -> u32 {
    let side = t.width.max(t.height);
    let mut l = 0;
    while (l + 1) < t.mips.len() as u32 && (side >> (l + 1)) >= 32 {
        l += 1;
    }
    l
}

pub(crate) fn mip_bytes(t: &CookedTexture, base: u32) -> u64 {
    t.mips.iter().skip(base as usize).map(|m| m.len() as u64).sum()
}

/// First mip wanted at `dist` metres with the budget `bias` steps over. Each of
/// the first `NEAR_STEPS` steps halves the full-size distance (one level less
/// beyond it, the nearest sectors stay sharp); every further step drops one
/// level everywhere.
fn mip_level(dist: f32, bias: u32) -> u32 {
    let near = bias.min(NEAR_STEPS);
    let full = FULL_MIPS_M / (1u32 << near) as f32;
    let l = if dist < full { 0 } else { (dist / (full * 0.5)).log2().floor() as u32 };
    l + (bias - near)
}

enum Step {
    Paused,
    Done,
    Failed(anyhow::Error),
}

impl Renderer {
    /// Adds one sector's content whose meshes, materials and textures are
    /// shared with other chunks by key. Returns at once; the chunk appears
    /// when everything it uses is on the GPU ([`Renderer::chunk_ready`]).
    pub fn add_chunk_shared(&mut self, sector: SectorId, mut c: SharedChunk) -> Result<ChunkId> {
        wts_trace::zone!("add shared chunk");
        let _load = wts_trace::load::scope("add chunk").text(|| format!("{},{}", sector.x, sector.z));
        let slot = match self.chunk_free.pop() {
            Some(s) => s,
            None => {
                if self.chunks.len() as u32 >= MAX_CHUNKS {
                    bail!("more than {MAX_CHUNKS} chunks");
                }
                self.chunks.push(None);
                self.chunks.len() as u32 - 1
            }
        };
        self.ctx.sparse_expect(); // sparse.rs: spare pages are made before the chunk is placed
        let info = c.info.take().unwrap_or_else(|| flat_info(&c.flat));
        self.generation += 1;
        self.chunks[slot as usize] = Some(Chunk {
            generation: self.generation,
            sector: Some(sector),
            ranges: [(0, 0); 8],
            textures: Vec::new(),
            meshes: std::mem::take(&mut c.mesh_slots),
            mats: std::mem::take(&mut c.mat_slots),
            bases: std::mem::take(&mut c.bases),
            mat_index: std::mem::take(&mut c.mat_index),
            ready_seq: u64::MAX,
            visible: false,
            info,
        });
        self.incoming.push_back(Incoming { slot, payload: c, next_mesh: 0, next_mat: 0, waited: false });
        Ok(ChunkId { slot, generation: self.generation })
    }

    /// True while a shared chunk is not placed because a scene array is full. It waits and is
    /// tried again when other chunks give space back ([`Renderer::chunks_waiting`]).
    pub fn chunk_failed(&self, id: ChunkId) -> bool {
        self.chunks.get(id.slot as usize).and_then(|c| c.as_ref()).is_some_and(|c| c.generation == id.generation && c.ready_seq == u64::MAX && !self.incoming.iter().any(|i| i.slot == id.slot))
    }

    /// Moves the spent payloads into `out`. Drop them on another thread.
    pub fn take_garbage(&mut self, out: &mut Vec<Garbage>) {
        out.append(&mut self.garbage);
    }

    /// Bytes of every GPU buffer and image the renderer holds. Cheap.
    pub fn gpu_bytes(&self) -> u64 {
        self.ctx.live_bytes
    }

    /// How often a scene array had to grow after the reserve (each grow copies the array).
    pub fn arena_grows(&self) -> u32 {
        self.arena_grows
    }

    /// How often a chunk could not be placed and was set aside (a scene array was full).
    pub fn stream_errors(&self) -> u32 {
        self.stream_errors
    }

    /// Chunks set aside right now: not drawn until space frees.
    pub fn chunks_waiting(&self) -> usize {
        self.parked.len()
    }

    /// Elements in use and one past the last used element, per scene array
    /// (vertices, indices, meshlets, meshlet vertices, meshlet triangles, draws, instances, materials).
    pub fn arena_usage_now(&self) -> [(u32, u32); 8] {
        std::array::from_fn(|a| (self.arenas[a].ranges.used(), self.arenas[a].ranges.high_water()))
    }

    /// Meshes whose CPU arrays the renderer still holds (waiting for upload), and their bytes.
    pub fn mesh_cpu_held(&self) -> (usize, u64) {
        let mut out = (0, 0);
        for d in self.meshes.iter().flatten().filter_map(|e| e.data.as_ref()) {
            out.0 += 1;
            out.1 += cpu_mesh_bytes(d.mesh());
        }
        out
    }

    /// Chunks taken in but not yet placed, and the CPU bytes of their meshes.
    pub fn incoming_cpu_held(&self) -> (usize, u64) {
        (self.incoming.len(), self.incoming.iter().map(|i| i.payload.cpu_bytes()).sum())
    }

    /// Shared meshes and materials on the GPU.
    pub fn shared_counts(&self) -> (usize, usize) {
        (self.mesh_ids.len(), self.mat_ids.len())
    }

    /// True when no chunk is being taken in or given back, nothing waits for
    /// upload and no texture is changing its mips.
    pub fn streaming_idle(&self) -> bool {
        self.incoming.is_empty() && self.outgoing.is_empty() && self.queue.is_empty() && self.tex_swaps.is_empty() && !self.tex.iter().flatten().any(|e| e.pending.is_some())
    }

    /// Lets the renderer drop the CPU pixels of streamed textures `source` can load again, and
    /// read them back from it when a texture changes its mips. Set before the first chunk.
    pub fn set_texture_source(&mut self, source: Arc<dyn TextureSource>) {
        self.tex_source = Some(source);
    }

    /// Finished loads from the texture source start the mip change they were asked for.
    fn take_reloads(&mut self) {
        let Some(src) = self.tex_source.clone() else { return };
        src.take_ready(&mut self.tex_ready);
        while let Some((key, t)) = self.tex_ready.pop() {
            let slot = self.tex_ids.get(&key).copied();
            let want = slot.and_then(|s| self.tex[s as usize].as_mut()).and_then(|e| {
                let fits = e.tex.width == t.width && e.tex.height == t.height && e.tex.mips.len() == t.mips.len() && has_pixels(&t);
                e.want.take().filter(|_| fits && e.pending.is_none())
            });
            match (slot, want) {
                (Some(slot), Some(base)) => {
                    if let Err(e) = self.restream_as(slot, base, t) {
                        eprintln!("wts-render: texture not restreamed: {e:#}");
                    }
                }
                _ => self.trash(Garbage::Texture(t)),
            }
        }
    }

    /// Where the camera will be, before the first frame: new textures pick their mips from it.
    pub fn set_camera_hint(&mut self, position: [f64; 3]) {
        self.cam_pos = glam::DVec3::from_array(position);
    }

    pub fn texture_budget(&self) -> u64 {
        self.config.texture_budget.unwrap_or_else(|| self.config.view.texture_budget())
    }

    pub fn texture_stats(&self) -> TextureStats {
        let mut s = TextureStats { budget_bytes: self.texture_budget(), bias: self.tex_bias, restreams: self.tex_restreams, ..Default::default() };
        for e in self.tex.iter().flatten().filter(|e| !e.pinned) {
            s.textures += 1;
            s.resident_bytes += e.bytes;
            s.full_bytes += e.full;
            s.pending += u32::from(e.pending.is_some());
            s.cpu_bytes += e.tex.mips.iter().map(|m| m.len() as u64).sum::<u64>();
        }
        s
    }

    fn mesh_acquire(&mut self, m: &SharedMesh) -> Result<(u32, [u32; 5])> {
        if let Some(&slot) = self.mesh_ids.get(&m.key) {
            let e = self.meshes[slot as usize].as_mut().unwrap();
            e.refs += 1;
            return Ok((slot, e.ranges.map(|r| r.0)));
        }
        let mesh = m.data.mesh();
        let counts = [mesh.vertices.len() + extras_rows(mesh), mesh.indices.len(), mesh.meshlets.len(), mesh.meshlet_vertices.len(), mesh.meshlet_triangles.len()];
        let bytes: u64 = (0..5).map(|i| counts[i] as u64 * ELEM[MESH_ARENAS[i]]).sum();
        let back = bytes < SMALL_MESH_BYTES;
        let reserve = self.config.reserve.unwrap_or_default().as_array();
        let mut ranges = [(0u32, 0u32); 5];
        for i in 0..5 {
            let a = MESH_ARENAS[i];
            if counts[i] > u32::MAX as usize {
                bail!("a mesh has more than 2^32 elements");
            }
            match self.alloc_range_at(a, counts[i] as u32, reserve[a], back) {
                Ok(start) => ranges[i] = (start, counts[i] as u32),
                Err(e) => {
                    for j in 0..i {
                        self.arenas[MESH_ARENAS[j]].ranges.free(ranges[j].0, ranges[j].1);
                    }
                    return Err(e);
                }
            }
        }
        let slot = self.mesh_free.pop().unwrap_or_else(|| {
            self.meshes.push(None);
            self.meshes.len() as u32 - 1
        });
        self.meshes[slot as usize] = Some(MeshEntry { key: m.key, refs: 1, ranges, data: Some(m.data.clone()), seq: self.next_seq });
        self.mesh_ids.insert(m.key, slot);
        self.push_job(NO_CHUNK, bytes, JobKind::Mesh { slot, part: 0, done: 0 });
        Ok((slot, ranges.map(|r| r.0)))
    }

    fn mesh_release(&mut self, slot: u32) {
        let e = self.meshes[slot as usize].as_mut().unwrap();
        e.refs -= 1;
        if e.refs > 0 {
            return;
        }
        let e = self.meshes[slot as usize].take().unwrap();
        self.mesh_ids.remove(&e.key);
        if e.seq > self.done_seq {
            self.cancel_jobs(|j| matches!(&j.kind, JobKind::Mesh { slot: s, .. } if *s == slot));
        }
        for i in 0..5 {
            self.arenas[MESH_ARENAS[i]].ranges.free(e.ranges[i].0, e.ranges[i].1);
        }
        if let Some(d) = e.data {
            self.trash(Garbage::Mesh(d));
        }
        self.mesh_free.push(slot);
    }

    /// The registry slot and the material-array element of a material.
    /// `level` is the first mip for a texture that is new.
    fn mat_acquire(&mut self, m: &SharedMaterial, level: u32) -> Result<(u32, u32)> {
        if let Some(&slot) = self.mat_ids.get(&m.key) {
            let e = self.mats[slot as usize].as_mut().unwrap();
            e.refs += 1;
            return Ok((slot, e.element));
        }
        let tex = match &m.texture {
            Some(t) => self.tex_acquire(t.key, &t.tex, Some(level))?,
            None => NO_TEXTURE,
        };
        let mut layers = [NO_TEXTURE; 3];
        for l in 0..3 {
            let Some(t) = &m.shading.layers[l] else { continue };
            match self.tex_acquire(t.key, &t.tex, Some(level)) {
                Ok(s) => layers[l] = s,
                Err(e) => {
                    for t in [tex, layers[0], layers[1]] {
                        if t != NO_TEXTURE {
                            self.tex_release(t);
                        }
                    }
                    return Err(e);
                }
            }
        }
        let reserve = self.config.reserve.unwrap_or_default().as_array();
        let element = match self.alloc_range_at(A_MAT, 1, reserve[A_MAT], false) {
            Ok(e) => e,
            Err(e) => {
                for t in [tex, layers[0], layers[1], layers[2]] {
                    if t != NO_TEXTURE {
                        self.tex_release(t);
                    }
                }
                return Err(e);
            }
        };
        let slot = self.mat_free.pop().unwrap_or_else(|| {
            self.mats.push(None);
            self.mats.len() as u32 - 1
        });
        // The same record `scene::assemble` writes for the static scene.
        let s = &m.shading;
        let value = Material {
            m: [tex, m.flags, layers[0], layers[1]],
            tint: [m.tint[0], m.tint[1], m.tint[2], s.add_ambient],
            k: [s.kind, s.k[0], s.k[1], s.k[2]],
            spec: [s.specular[0], s.specular[1], s.specular[2], s.shininess.max(1.0)],
            n: [layers[2], s.nmap_uv, s.n[0], s.n[1]],
        };
        self.mats[slot as usize] = Some(MatEntry { key: m.key, refs: 1, element, tex, layers, value, seq: self.next_seq });
        self.mat_ids.insert(m.key, slot);
        self.push_job(NO_CHUNK, ELEM[A_MAT], JobKind::Mat { slot });
        Ok((slot, element))
    }

    fn mat_release(&mut self, slot: u32) {
        let e = self.mats[slot as usize].as_mut().unwrap();
        e.refs -= 1;
        if e.refs > 0 {
            return;
        }
        let e = self.mats[slot as usize].take().unwrap();
        self.mat_ids.remove(&e.key);
        if e.seq > self.done_seq {
            self.cancel_jobs(|j| matches!(&j.kind, JobKind::Mat { slot: s } if *s == slot));
        }
        self.arenas[A_MAT].ranges.free(e.element, 1);
        for t in [e.tex, e.layers[0], e.layers[1], e.layers[2]] {
            if t != NO_TEXTURE {
                self.tex_release(t);
            }
        }
        self.mat_free.push(slot);
    }

    /// Gives back what removed chunks held, then takes waiting chunks in, for
    /// at most `budget_ms` (checked every few items).
    pub(crate) fn pump_streaming(&mut self, budget_ms: f32) {
        if self.outgoing.is_empty() && self.incoming.is_empty() && !(self.space_freed && !self.parked.is_empty()) {
            return;
        }
        wts_trace::zone!("stream chunks");
        wts_trace::load_zone!("place chunks (pump)");
        let started = Instant::now();
        let mut items = 0u32;
        let mut over = move || {
            items += 1;
            items.is_multiple_of(8) && started.elapsed().as_secs_f32() * 1e3 > budget_ms
        };
        loop {
            let next = match self.outgoing.front_mut() {
                None => break,
                Some(o) => o.mats.pop().map(|m| (true, m)).or_else(|| o.meshes.pop().map(|m| (false, m))),
            };
            match next {
                Some((true, m)) => self.mat_release(m),
                Some((false, m)) => self.mesh_release(m),
                None => {
                    let o = self.outgoing.pop_front().unwrap();
                    self.space_freed = true;
                    self.trash(Garbage::Slots(o.meshes, o.mats));
                    continue;
                }
            }
            if over() {
                return;
            }
        }
        // Everything removed has given its space back: chunks that did not fit get another try.
        if self.space_freed {
            self.space_freed = false;
            self.incoming.extend(self.parked.drain(..));
        }
        loop {
            // Nearest sector first, so when the arrays run full it is a far one that waits.
            let cam = WorldPos(self.cam_pos);
            let moving = self.dynamic_slot();
            let dist_of = |r: &Renderer, i: &Incoming| if moving == Some(i.slot) { 0.0 } else { r.chunks[i.slot as usize].as_ref().and_then(|c| c.sector).map_or(0.0, |s| s.ground_distance(cam)) };
            let Some(first) = (0..self.incoming.len()).min_by(|&a, &b| dist_of(self, &self.incoming[a]).total_cmp(&dist_of(self, &self.incoming[b]))) else { break };
            let mut inc = self.incoming.remove(first).unwrap();
            let slot = inc.slot as usize;
            // The moving object is at the camera, whatever its stand-in sector says.
            let moving = self.dynamic_slot() == Some(inc.slot);
            let dist = self.chunks[slot].as_ref().and_then(|c| c.sector).filter(|_| !moving).map_or(0.0, |s| s.ground_distance(WorldPos(self.cam_pos)) as f32);
            let level = mip_level(dist, self.tex_bias);
            let step = loop {
                if inc.next_mesh < inc.payload.meshes.len() {
                    let r = self.mesh_acquire(&inc.payload.meshes[inc.next_mesh]);
                    inc.next_mesh += 1;
                    match r {
                        Ok((id, bases)) => {
                            let c = self.chunks[slot].as_mut().unwrap();
                            c.meshes.push(id);
                            c.bases.push(bases);
                        }
                        Err(e) => {
                            inc.next_mesh -= 1;
                            break Step::Failed(e);
                        }
                    }
                } else if inc.next_mat < inc.payload.materials.len() {
                    let m = &inc.payload.materials[inc.next_mat];
                    inc.next_mat += 1;
                    if m.hidden {
                        self.chunks[slot].as_mut().unwrap().mat_index.push(0);
                    } else {
                        match self.mat_acquire(m, level) {
                            Ok((id, element)) => {
                                let c = self.chunks[slot].as_mut().unwrap();
                                c.mats.push(id);
                                c.mat_index.push(element);
                            }
                            Err(e) => {
                                inc.next_mat -= 1;
                                break Step::Failed(e);
                            }
                        }
                    }
                } else {
                    break match self.place_chunk(inc.slot, &inc.payload.flat) {
                        Ok(()) => Step::Done,
                        Err(e) => Step::Failed(e),
                    };
                }
                if over() {
                    break Step::Paused;
                }
            };
            match step {
                Step::Paused => {
                    self.incoming.push_front(inc);
                    return;
                }
                Step::Done => {
                    if inc.waited {
                        eprintln!("wts-render: chunk {:?} placed after waiting for space", self.chunks[slot].as_ref().and_then(|c| c.sector));
                    }
                }
                Step::Failed(e) => {
                    // Keeps what it took so far and waits: tried again when space is given back.
                    if !inc.waited {
                        self.stream_errors += 1;
                        eprintln!("wts-render: chunk {:?} not placed, waiting for space: {e:#}", self.chunks[slot].as_ref().and_then(|c| c.sector));
                    }
                    inc.waited = true;
                    self.parked.push(inc);
                    if over() {
                        return;
                    }
                    continue;
                }
            }
            self.trash(Garbage::Spent(inc.payload));
            if over() {
                return;
            }
        }
    }

    /// The last step of taking a chunk in: ranges for its instances and draws, and their upload.
    fn place_chunk(&mut self, slot: u32, flat: &Arc<Flat>) -> Result<()> {
        let reserve = self.config.reserve.unwrap_or_default().as_array();
        let (ni, nd) = (flat.instances.len() as u32, flat.draws.len() as u32);
        let inst = self.alloc_range_at(A_INST, ni, reserve[A_INST], false)?;
        let draws = match self.alloc_range_at(A_DRAW, nd, reserve[A_DRAW], false) {
            Ok(d) => d,
            Err(e) => {
                self.arenas[A_INST].ranges.free(inst, ni);
                return Err(e);
            }
        };
        if ni > 0 {
            self.push_job(slot, u64::from(ni) * ELEM[A_INST], JobKind::Inst { chunk: slot, data: flat.clone(), done: 0 });
        }
        if nd > 0 {
            self.push_job(slot, u64::from(nd) * ELEM[A_DRAW], JobKind::Draws { chunk: slot, data: flat.clone(), done: 0 });
        }
        let ready = self.next_seq - 1;
        let c = self.chunks[slot as usize].as_mut().unwrap();
        c.ranges[A_INST] = (inst, ni);
        c.ranges[A_DRAW] = (draws, nd);
        c.ready_seq = ready;
        Ok(())
    }

    /// Picks each streamed texture's first mip from the distance of the
    /// nearest sector using it and the budget, and starts a few changes.
    pub(crate) fn stream_textures(&mut self) {
        self.take_reloads();
        if self.mat_ids.is_empty() {
            return;
        }
        wts_trace::zone!("texture streaming");
        wts_trace::load_zone!("texture streaming");
        let cam = WorldPos(self.cam_pos);
        for e in self.tex.iter_mut().flatten() {
            e.dist = f32::INFINITY;
        }
        let moving = self.dynamic_slot();
        for (slot, c) in self.chunks.iter().enumerate() {
            let Some(c) = c else { continue };
            let Some(sector) = c.sector else { continue };
            if c.mats.is_empty() {
                continue;
            }
            // The moving object (the truck) is always next to the camera: every mip.
            let d = if moving == Some(slot as u32) { 0.0 } else { sector.ground_distance(cam) as f32 };
            for &m in &c.mats {
                let entry = self.mats[m as usize].as_ref().unwrap();
                for t in [entry.tex, entry.layers[0], entry.layers[1], entry.layers[2]] {
                    if t != NO_TEXTURE {
                        let e = self.tex[t as usize].as_mut().unwrap();
                        e.dist = e.dist.min(d);
                    }
                }
            }
        }
        let budget = self.texture_budget();
        let mut bias = 0;
        loop {
            let total: u64 = self.tex.iter().flatten().filter(|e| !e.pinned && e.dist.is_finite()).map(|e| e.full >> (2 * mip_level(e.dist, bias).min(e.max_base))).sum();
            if total <= budget || bias >= MAX_BIAS {
                break;
            }
            bias += 1;
        }
        self.tex_bias = bias;
        let busy = self.queued_bytes > BUSY_BYTES;
        let n = self.tex.len();
        let first = (self.frame_no / 16) as usize * 257;
        let mut started = 0;
        for i in 0..n {
            let slot = (first + i) % n;
            let Some(e) = self.tex[slot].as_ref() else { continue };
            if e.pinned || e.pending.is_some() || e.want.is_some() || !e.dist.is_finite() {
                continue;
            }
            let want = mip_level(e.dist, bias).min(e.max_base);
            let target = if want < e.base {
                want
            } else {
                let far = mip_level(e.dist * coarsen_margin(), bias).min(e.max_base);
                if far <= e.base || busy {
                    continue;
                }
                far
            };
            if let Err(e) = self.restream(slot as u32, target) {
                eprintln!("wts-render: texture not restreamed: {e:#}");
                break;
            }
            started += 1;
            if started == RESTREAMS_PER_PASS {
                break;
            }
        }
    }

    /// Swaps the picture of the texture stored under `key` for `t` (same size and format), for a
    /// screen the game draws live (docs/truck-model.md, dash screens). Uploaded like a streamed
    /// mip change, so the old picture shows until the new one is complete. False when the key is
    /// not on the GPU (yet), the previous swap is still uploading, or the shape differs.
    pub fn replace_texture(&mut self, key: u64, t: &Arc<CookedTexture>) -> bool {
        let Some(&slot) = self.tex_ids.get(&key) else { return false };
        let Some(e) = self.tex[slot as usize].as_mut() else { return false };
        if e.pending.is_some() || e.tex.width != t.width || e.tex.height != t.height || e.tex.mips.len() != t.mips.len() {
            return false;
        }
        let base = e.base;
        // The new picture becomes the texture only once its upload has started: a failed start
        // (no memory for the image) leaves the old picture in place on both sides.
        if let Err(e) = self.restream_as(slot, base, t.clone()) {
            eprintln!("wts-render: texture not replaced: {e:#}");
            return false;
        }
        let e = self.tex[slot as usize].as_mut().unwrap();
        let old = std::mem::replace(&mut e.tex, t.clone());
        // A live picture: the source's copy is not it, so this one stays.
        e.shell = None;
        self.trash(Garbage::Texture(old));
        true
    }

    /// Starts the upload of a replacement image holding mips `base..`.
    fn restream(&mut self, slot: u32, base: u32) -> Result<()> {
        let e = self.tex[slot as usize].as_mut().unwrap();
        if !has_pixels(&e.tex) {
            // Pixels dropped after upload: ask the source; `take_reloads` starts the change.
            if let Some(src) = &self.tex_source
                && src.request(e.key)
            {
                e.want = Some(base);
            }
            return Ok(());
        }
        let tex = e.tex.clone();
        self.restream_as(slot, base, tex)
    }

    /// [`Self::restream`] with the picture given: mips `base..` of `tex` replace the slot's image.
    fn restream_as(&mut self, slot: u32, base: u32, tex: Arc<CookedTexture>) -> Result<()> {
        let img = self.tex_image(&tex, base)?;
        let image = img.image;
        let bytes = mip_bytes(&tex, base);
        let seq = self.next_seq;
        let e = self.tex[slot as usize].as_mut().unwrap();
        e.pending = Some((img, base, bytes));
        e.seq = seq;
        self.tex_restreams += 1;
        self.push_job(NO_CHUNK, bytes, JobKind::Tex { slot, tex, image, base, mip: base, row: 0, started: false, swap: true });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mips_drop_with_distance() {
        assert_eq!(mip_level(0.0, 0), 0);
        assert_eq!(mip_level(399.0, 0), 0);
        assert_eq!(mip_level(400.0, 0), 1);
        assert_eq!(mip_level(800.0, 0), 2);
        assert_eq!(mip_level(3200.0, 1), 5);
        // The first budget steps leave the nearest sectors at full size.
        assert_eq!(mip_level(150.0, 1), 0);
        assert_eq!(mip_level(300.0, 1), 1);
        assert_eq!(mip_level(40.0, 3), 0);
        assert_eq!(mip_level(40.0, 4), 1);
    }

    #[test]
    fn small_textures_keep_their_top() {
        let t = |side: u32, mips: usize| CookedTexture { width: side, height: side, format: wts_formats::texture::Format::Bc1, srgb: true, repeat: [true; 2], mips: vec![vec![0; 8]; mips] };
        assert_eq!(max_base(&t(2048, 12)), 6);
        assert_eq!(max_base(&t(16, 5)), 0);
        assert_eq!(max_base(&t(2048, 3)), 2);
        assert_eq!(mip_bytes(&t(64, 4), 1), 24);
    }

    #[test]
    fn bent_draws_keep_their_vertex_extras() {
        let sub = wts_cook::mesh::Submesh { vertex_count: 4, lod_count: 1, ..Default::default() };
        let mesh = CookedMesh {
            vertices: vec![wts_cook::mesh::Vertex::default(); 4],
            extras: vec![bytemuck::Zeroable::zeroed(); 4],
            submeshes: vec![sub],
            ..Default::default()
        };
        let material = SharedMaterial { key: 1, flags: 0, tint: [1.0; 3], texture: None, hidden: false, shading: SharedShading::default() };
        let mut c = SharedChunk::new(vec![SharedMesh { key: 1, data: Arc::new(mesh) }], vec![material], 4, 2);
        let inst = c.bend_mesh([0.0; 3]);
        c.bend_curve(&BendCurve { copies: 3, ..Default::default() });
        let bounds = c.bend_bounds(inst, [0.0; 3]);
        assert!(c.draw(0, 0, inst, 0));
        let lods = [wts_cook::Lod::default(); 2];
        assert!(c.draw_bent(&BentDraw { mesh: 0, submesh: 0, bounds, material: 0, first_copy: 0, copies: 3, radius: 1.0, batch: 1, lods: &lods }));
        let (plain, bent) = (c.flat.draws[0].b[3], c.flat.draws[1].b[3]);
        // The extras start 4 elements after the vertices (one per vertex): bits 3.. hold 4.
        assert_eq!(plain >> 3, 4);
        assert_eq!((bent & 7, bent >> 3), (2, 4), "a bent draw lost its extras offset");
    }
}
