//! One map sector built on its own, into a self-contained package.
//!
//! # Ownership at sector edges
//!
//! A sector is one square of the 4,000 m grid (`wts_stream::SectorId`),
//! half-open: `[x * 4000, (x + 1) * 4000)` on X and Z. Every map item is owned
//! by exactly one sector: the one whose square holds the item's anchor node.
//! The anchor is the item's first node: `node0` of a road or terrain item,
//! the first node of a building row or curve, the node of a model, sign or
//! bezier patch, the first map node of a prefab. The owner builds the whole
//! item, also the part that reaches over the edge (a road's far end, its
//! terrain strips, kerbs and plants), so nothing is cut at an edge and
//! nothing is built twice. Which file stores the item does not matter: a
//! sector reads its own files and its eight neighbors' and takes the items
//! whose anchor is in its square, with the nodes they name. Because of this
//! a package's coordinates can run a little below 0 or above 4,000 m.
//!
//! # No state shared between sector builds
//!
//! A build reads shared inputs that never change (the game files, the
//! definitions, the cooked-asset store) and writes only its own package. The
//! two tables builds share are memos of such inputs: parsed sector files (kept
//! only while some build still holds them) and the metadata of cooked models.
//! Builds of different sectors can run at the same time in any order and give
//! the same packages.
//!
//! # The package
//!
//! [`SectorPackage`] holds everything in `f32` relative to the sector origin
//! plus the origin in `f64`; the renderer adds `wts_stream::to_render_space`.
//! Models are named by `.pmd` path and read from the cooked store
//! (`wts_cook::Store::mesh`); nothing is cooked again here.
//!
//! Generated meshes are read through [`SectorPackage::mesh_count`] and
//! [`SectorPackage::decode_mesh`] and are stored in one of two forms:
//! - baked (terrain strips, patches, kerbs and sidewalks): the cooked mesh
//!   as it is;
//! - a recipe (road templates and curve models, see [`crate::bent`]): each
//!   model piece once, plus 12 bytes per copy; `decode_mesh` bends the
//!   vertices. In the densest gate-route sector this is 24.5 million
//!   vertices that are not stored (measured 2026-12-05).
//!
//! # The disk cache
//!
//! One file per sector under `<cache>/<map>/sec<x><z>.wsec`: the whole
//! package (generated meshes in their stored form, instances with the plant
//! placement, draws, material and model names). Its key is a hash of [`BUILDER_VERSION`], the
//! stamps (`wts_formats::vfs::Stamp`: archive, offset and sizes, which change
//! when the game updates the file) of the `.base`, `.aux` and `.data` files of
//! the sector and its eight neighbors, the stamps of every file in
//! `def/world`, and the identity of the cooked store. A second visit with the
//! same key only reads the file.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Instant;

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use glam::DVec3;
use wts_cook::blob::MeshView;
use wts_cook::{CookedMesh, Decoder, Store};
use wts_formats::defs::WorldDefs;
use wts_formats::map::files::DataPayload;
use wts_formats::map::kdop::node_position;
use wts_formats::map::{Item, Node};
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;

use crate::bent::{BendParams, BentMesh, PieceLod, PieceMemo, Segment, SourcePiece};
use crate::build::{MeshClass, Region, StageClock, gather};
use crate::map::{Loaded, SECTOR_SIZE};
use crate::sidewalk::GroundDefs;

/// Bumped whenever the build would give a different package from the same
/// files, or the cache file layout changes.
pub const BUILDER_VERSION: u32 = 113;

const MAGIC: [u8; 4] = *b"WSEC";

/// Items anchored up to this far outside the sector are read too, for the
/// vegetation spheres they carry (they clear plants near the edge). Metres.
const MARGIN: f64 = 600.0;

/// A placed object: translation from the sector origin and the columns of
/// rotation times scale.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct SectorInstance {
    pub local: [f32; 3],
    pub basis: [[f32; 3]; 3],
}

/// One submesh drawn at one instance with one material.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct SectorDraw {
    /// Below `models.len()`: that model. Otherwise generated mesh
    /// `mesh - models.len()`.
    pub mesh: u32,
    pub submesh: u32,
    pub instance: u32,
    pub material: u32,
}

/// How a package came to be.
#[derive(Debug, Clone, Default)]
pub struct BuildInfo {
    /// Read from the disk cache instead of built.
    pub cached: bool,
    /// Wall time of the build or of the cache read, milliseconds.
    pub ms: f32,
    /// Map items this sector owns.
    pub items: u32,
    /// Things the build could not find (definitions, models not in the store).
    pub missing: Vec<String>,
    /// Plants placed (cold builds only).
    pub plants: u32,
    /// Wall time of each build stage, milliseconds, in the order they ran
    /// (cold builds only).
    pub stages: Vec<(&'static str, f32)>,
}

/// How a generated mesh is kept in the package.
#[derive(Debug, Clone)]
pub(crate) enum StoredMesh {
    Baked(CookedMesh),
    Bent(BentMesh),
}

/// Everything one sector draws. No absolute `f32` world position is in here:
/// instance translations are relative to `origin`, mesh vertices are relative
/// to their instance.
#[derive(Debug, Clone, Default)]
pub struct SectorPackage {
    pub id: SectorId,
    /// The sector's minimum corner at height 0, world frame.
    pub origin: [f64; 3],
    /// `.pmd` paths of the cooked models drawn (`wts_cook::Store::mesh`).
    pub models: Vec<String>,
    /// Meshes generated from curves, in their stored form.
    pub(crate) meshes: Vec<StoredMesh>,
    /// Model pieces the recipes bend, each once.
    pub(crate) pieces: Vec<Arc<SourcePiece>>,
    /// What each generated mesh is.
    pub mesh_classes: Vec<MeshClass>,
    /// Material names, indexed by [`SectorDraw::material`]: a `.mat` path, plus
    /// a `#rrggbb` terrain colour on painted ground. Look paths up through
    /// [`crate::terrain::split_tint`].
    pub materials: Vec<String>,
    pub instances: Vec<SectorInstance>,
    /// Per instance: uid of the road or prefab map item it is ground of, 0 for anything else (gps-complete.md 15.1).
    pub instance_items: Vec<u64>,
    /// Instances that are free rigid bodies (`build::Body::Free` and `FreePart`), ascending: drawn, but given no fixed
    /// collision shape; the drive builds their bodies (spec world-content-2 22.4).
    pub free: Vec<u32>,
    /// Per `free` entry: the body's mass in kg, or 0 for a part of the body in the entry before it (a sign's stand).
    pub free_mass: Vec<f32>,
    /// Instances with no body at all, ascending: drawn only (road-side posts of a road look, signs with flag bit 30).
    pub bodiless: Vec<u32>,
    pub draws: Vec<SectorDraw>,
    /// Static collision of the curve items, sector-local (`curve_coll.rs`).
    pub curve_coll: crate::curve_coll::CollSet,
    /// Optional collision parts (`_col*`) the instances list, as (instance, part token), instance ascending: collide
    /// keeps them besides the parts the drawn variant shows (`wts_formats::optional_parts`).
    pub coll_parts: Vec<(u32, u64)>,
    /// Indices into `materials` of the terrain `invis.mat` (ascending): ground drawn with it is no wheel ground (open: RUN
    /// TERRAIN-INVIS-COLL, spec item-collision-and-curves 12.1.4: stock terrain entries leave triangles out and the reason, an
    /// `invis` quad material or no substance, was not read).
    pub body_only_materials: Vec<u32>,
    /// Scattered plants: (instance, grey byte), instance ascending. vegetation-complete R30 / R29 hi word 0 colour; the renderer
    /// multiplies the leaf vertex red by 2 g (leaves-vertex-colour.md E). Word 1 (normal x/y, frame angle) is unread (RUN VEG-R29w1).
    pub plant_grey: Vec<(u32, u8)>,
    /// The small plants that grow on the sector's ground (see `detail.rs`).
    pub detail: crate::detail::DetailSet,
    pub info: BuildInfo,
    /// Set by `measure` when the package is built or read.
    bytes: u64,
    /// Generated meshes some user holds decoded right now (see [`SectorPackage::shared_mesh`]).
    decoded: Decoded,
}

/// One slot per generated mesh: the decoded mesh while anything holds it.
/// A copy of a package starts with none.
#[derive(Default)]
struct Decoded(std::sync::OnceLock<Box<[Mutex<Weak<CookedMesh>>]>>);

impl Clone for Decoded {
    fn clone(&self) -> Self {
        Decoded::default()
    }
}

impl std::fmt::Debug for Decoded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Decoded")
    }
}

fn mesh_bytes(m: &CookedMesh) -> usize {
    use std::mem::size_of_val as s;
    s(&m.vertices[..]) + s(&m.indices[..]) + s(&m.meshlet_vertices[..]) + s(&m.meshlet_triangles[..]) + s(&m.meshlets[..]) + s(&m.submeshes[..])
}

impl SectorPackage {
    /// Memory the package holds, bytes: its stored meshes, pieces, instances,
    /// draws and names. Counted once when the package is made.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(crate) fn measure(&mut self) {
        use std::mem::size_of_val as s;
        let strings: usize = self.models.iter().chain(&self.materials).map(|x| x.len() + 24).sum();
        let meshes: usize = (0..self.meshes.len()).map(|i| self.mesh_stored_bytes(i)).sum();
        self.bytes = (meshes + self.piece_bytes() + s(&self.instances[..]) + s(&self.draws[..]) + strings + self.meshes.len() * std::mem::size_of::<StoredMesh>() + self.detail.bytes()) as u64;
    }

    /// The world position of an instance (for checks and tools; the renderer
    /// stays camera-relative).
    pub fn world(&self, instance: &SectorInstance) -> DVec3 {
        DVec3::from(self.origin) + DVec3::new(f64::from(instance.local[0]), f64::from(instance.local[1]), f64::from(instance.local[2]))
    }

    /// How many generated meshes the package holds. A draw whose `mesh` is
    /// `models.len() + i` uses generated mesh `i`.
    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    /// Writes generated mesh `i` into `out`, replacing what it held (its
    /// buffers are reused). Panics when `i >= mesh_count()`.
    ///
    /// A baked mesh is copied. A recipe is bent here, about 50 ns a vertex
    /// (the largest mesh on the gate route takes tens of milliseconds), so
    /// call this from a job, not from the frame thread.
    pub fn decode_mesh(&self, i: usize, out: &mut CookedMesh) {
        match &self.meshes[i] {
            StoredMesh::Baked(m) => out.clone_from(m),
            StoredMesh::Bent(b) => b.expand(&self.pieces, out),
        }
    }

    /// Generated mesh `i` decoded, shared with whoever else holds it: the
    /// drawing chunk and the ground build ask for the same meshes at the same
    /// time, and a mesh that one of them still holds is not decoded again
    /// (it was decoded once per user: docs/threads.md). Two callers that ask
    /// for the same mesh at once: one decodes, the other waits for it. The
    /// bytes are those of [`Self::decode_mesh`]. Call it from a job.
    pub fn shared_mesh(&self, i: usize) -> Arc<CookedMesh> {
        let slots = self.decoded.0.get_or_init(|| (0..self.meshes.len()).map(|_| Mutex::new(Weak::new())).collect());
        let mut slot = slots[i].lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = slot.upgrade() {
            return m;
        }
        let mut m = CookedMesh::default();
        self.decode_mesh(i, &mut m);
        let m = Arc::new(m);
        *slot = Arc::downgrade(&m);
        m
    }

    /// The number of the generated mesh a draw uses, if it is one.
    pub fn generated_index(&self, mesh: u32) -> Option<usize> {
        (mesh as usize).checked_sub(self.models.len()).filter(|i| *i < self.meshes.len())
    }

    /// Vertices generated mesh `i` has once decoded.
    pub fn mesh_vertex_count(&self, i: usize) -> usize {
        match &self.meshes[i] {
            StoredMesh::Baked(m) => m.vertices.len(),
            StoredMesh::Bent(b) => b.vertex_count(&self.pieces),
        }
    }

    /// Whether generated mesh `i` is stored as a recipe (see [`crate::bent`]).
    pub fn mesh_is_recipe(&self, i: usize) -> bool {
        matches!(self.meshes[i], StoredMesh::Bent(_))
    }

    /// Bytes generated mesh `i` takes in the package (not counting the pieces a recipe shares).
    pub fn mesh_stored_bytes(&self, i: usize) -> usize {
        match &self.meshes[i] {
            StoredMesh::Baked(m) => mesh_bytes(m),
            StoredMesh::Bent(b) => b.bytes(),
        }
    }

    /// Bytes of the model pieces the recipes share, and how many there are.
    pub fn piece_bytes(&self) -> usize {
        self.pieces.iter().map(|p| p.bytes()).sum()
    }

    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }

    fn to_bytes(&self, key: u128) -> Vec<u8> {
        let mut b = Vec::with_capacity(self.bytes as usize + 4096);
        b.extend_from_slice(&MAGIC);
        b.extend_from_slice(&BUILDER_VERSION.to_le_bytes());
        b.extend_from_slice(&key.to_le_bytes());
        b.extend_from_slice(&self.id.x.to_le_bytes());
        b.extend_from_slice(&self.id.z.to_le_bytes());
        b.extend_from_slice(bytemuck::cast_slice(&self.origin));
        b.extend_from_slice(&self.info.items.to_le_bytes());
        put_strs(&mut b, &self.models);
        put_strs(&mut b, &self.materials);
        put_strs(&mut b, &self.info.missing);
        put(&mut b, &self.instances);
        put(&mut b, &self.draws);
        put(&mut b, &self.mesh_classes.iter().map(|c| *c as u8).collect::<Vec<u8>>());
        b.extend_from_slice(&(self.pieces.len() as u32).to_le_bytes());
        for p in &self.pieces {
            put(&mut b, &p.pos);
            put(&mut b, &p.nrm);
            put(&mut b, &p.uv);
            put(&mut b, &p.ext);
            put(&mut b, &p.indices);
            put(&mut b, &p.meshlet_vertices);
            put(&mut b, &p.meshlet_triangles);
            put(&mut b, &p.meshlets);
            put(&mut b, &p.lods);
            b.extend_from_slice(&p.lod_count.to_le_bytes());
        }
        b.extend_from_slice(&(self.meshes.len() as u32).to_le_bytes());
        for m in &self.meshes {
            match m {
                StoredMesh::Baked(m) => {
                    b.push(0);
                    b.extend_from_slice(bytemuck::cast_slice(&m.min));
                    b.extend_from_slice(bytemuck::cast_slice(&m.max));
                    put(&mut b, &m.vertices);
                    put(&mut b, &m.indices);
                    put(&mut b, &m.meshlet_vertices);
                    put(&mut b, &m.meshlet_triangles);
                    put(&mut b, &m.meshlets);
                    put(&mut b, &m.submeshes);
                    put(&mut b, &m.extras);
                    put(&mut b, &m.extras_subs);
                }
                StoredMesh::Bent(m) => {
                    b.push(1);
                    b.extend_from_slice(bytemuck::cast_slice(&m.anchor));
                    put(&mut b, &m.params);
                    put(&mut b, &m.segments);
                    put(&mut b, &m.submeshes);
                    put(&mut b, &m.bounds);
                }
            }
        }
        put_strs(&mut b, &self.detail.materials);
        put(&mut b, &self.detail.ranges);
        put(&mut b, &self.detail.sprites);
        put(&mut b, &self.detail.plants);
        b.extend_from_slice(&self.detail.reach.to_le_bytes());
        put(&mut b, &self.free);
        put(&mut b, &self.free_mass);
        put(&mut b, &self.bodiless);
        put(&mut b, &self.curve_coll.points);
        put(&mut b, &self.curve_coll.tris);
        put(&mut b, &self.curve_coll.shapes);
        put(&mut b, &self.coll_parts.iter().map(|p| p.0).collect::<Vec<u32>>());
        put(&mut b, &self.coll_parts.iter().map(|p| p.1).collect::<Vec<u64>>());
        put(&mut b, &self.instance_items);
        put(&mut b, &self.body_only_materials);
        put(&mut b, &self.plant_grey.iter().map(|p| p.0).collect::<Vec<u32>>());
        put(&mut b, &self.plant_grey.iter().map(|p| p.1).collect::<Vec<u8>>());
        b
    }

    /// Reads a cache file. None when it is damaged, from another builder
    /// version, or built from other sources (`key`).
    pub(crate) fn from_bytes(b: &[u8], key: u128) -> Option<Self> {
        let mut r = Rd(b);
        if r.take(4)? != MAGIC || r.u32()? != BUILDER_VERSION || r.take(16)? != key.to_le_bytes() {
            return None;
        }
        let id = SectorId::new(r.u32()? as i32, r.u32()? as i32);
        let origin: Vec<f64> = bytemuck::pod_collect_to_vec(r.take(24)?);
        let items = r.u32()?;
        let (models, materials, missing) = (r.strs()?, r.strs()?, r.strs()?);
        let (instances, draws) = (r.pods()?, r.pods()?);
        let mesh_classes: Vec<MeshClass> = r.pods::<u8>()?.into_iter().map(MeshClass::from_u8).collect();
        let n = r.u32()? as usize;
        let mut pieces = Vec::with_capacity(n.min(1 << 20));
        for _ in 0..n {
            let mut p = SourcePiece { pos: r.pods()?, nrm: r.pods()?, uv: r.pods()?, ext: r.pods()?, indices: r.pods()?, meshlet_vertices: r.pods()?, meshlet_triangles: r.pods()?, meshlets: r.pods()?, ..Default::default() };
            let lods: Vec<PieceLod> = r.pods()?;
            p.lods = lods.try_into().ok()?;
            p.lod_count = r.u32()?;
            let whole = |l: &PieceLod| (l.first_index as usize + l.index_count as usize) <= p.indices.len() && (l.first_meshlet as usize + l.meshlet_count as usize) <= p.meshlets.len();
            if p.lod_count as usize > p.lods.len() || p.nrm.len() != p.pos.len() || p.uv.len() != p.pos.len() || (!p.ext.is_empty() && p.ext.len() != p.pos.len()) || !p.lods[..p.lod_count as usize].iter().all(whole) {
                return None;
            }
            pieces.push(Arc::new(p));
        }
        let n = r.u32()? as usize;
        let mut meshes = Vec::with_capacity(n.min(1 << 20));
        for _ in 0..n {
            match r.take(1)?[0] {
                0 => {
                    let min: Vec<f32> = bytemuck::pod_collect_to_vec(r.take(12)?);
                    let max: Vec<f32> = bytemuck::pod_collect_to_vec(r.take(12)?);
                    meshes.push(StoredMesh::Baked(CookedMesh {
                        min: [min[0], min[1], min[2]],
                        max: [max[0], max[1], max[2]],
                        vertices: r.pods()?,
                        indices: r.pods()?,
                        meshlet_vertices: r.pods()?,
                        meshlet_triangles: r.pods()?,
                        meshlets: r.pods()?,
                        submeshes: r.pods()?,
                        extras: r.pods()?,
                        extras_subs: r.pods()?,
                        ..Default::default()
                    }));
                }
                1 => {
                    let anchor: Vec<f64> = bytemuck::pod_collect_to_vec(r.take(24)?);
                    let m = BentMesh { anchor: [anchor[0], anchor[1], anchor[2]], params: r.pods::<BendParams>()?, segments: r.pods::<Segment>()?, submeshes: r.pods()?, bounds: r.pods()? };
                    let used = |s: &Segment| (s.params as usize) < m.params.len() && pieces.get(s.piece as usize).is_some_and(|p| p.lod_count > 0);
                    if m.bounds.len() != m.submeshes.len() || m.submeshes.iter().map(|c| *c as usize).sum::<usize>() != m.segments.len() || !m.segments.iter().all(used) {
                        return None;
                    }
                    meshes.push(StoredMesh::Bent(m));
                }
                _ => return None,
            }
        }
        if mesh_classes.len() != meshes.len() {
            return None;
        }
        let detail = crate::detail::DetailSet { materials: r.strs()?, ranges: r.pods()?, sprites: r.pods()?, plants: r.pods()?, reach: f32::from_le_bytes(r.take(4)?.try_into().ok()?) };
        if detail.ranges.len() != detail.materials.len() || detail.ranges.iter().any(|x| (x[0] as usize + x[1] as usize) > detail.sprites.len()) || detail.plants.iter().any(|p| p.model as usize >= detail.ranges.len()) {
            return None;
        }
        let free: Vec<u32> = r.pods()?;
        let free_mass: Vec<f32> = r.pods()?;
        let bodiless: Vec<u32> = r.pods()?;
        let curve_coll = crate::curve_coll::CollSet { points: r.pods()?, tris: r.pods()?, shapes: r.pods()? };
        let (cp_inst, cp_tok): (Vec<u32>, Vec<u64>) = (r.pods()?, r.pods()?);
        if cp_inst.len() != cp_tok.len() || cp_inst.iter().any(|&i| i as usize >= instances.len()) {
            return None;
        }
        let coll_parts: Vec<(u32, u64)> = cp_inst.into_iter().zip(cp_tok).collect();
        let instance_items: Vec<u64> = r.pods()?;
        let body_only_materials: Vec<u32> = r.pods()?;
        if body_only_materials.iter().any(|&m| m as usize >= materials.len()) || body_only_materials.windows(2).any(|w| w[0] >= w[1]) {
            return None;
        }
        let (pg_inst, pg_grey): (Vec<u32>, Vec<u8>) = (r.pods()?, r.pods()?);
        if pg_inst.len() != pg_grey.len() || pg_inst.iter().any(|&i| i as usize >= instances.len()) {
            return None;
        }
        let plant_grey: Vec<(u32, u8)> = pg_inst.into_iter().zip(pg_grey).collect();
        if instance_items.len() != instances.len() {
            return None;
        }
        if !curve_coll.whole() {
            return None;
        }
        if free_mass.len() != free.len() || free.iter().chain(&bodiless).any(|&i| i as usize >= instances.len()) {
            return None;
        }
        let mut p = SectorPackage {
            id,
            origin: [origin[0], origin[1], origin[2]],
            models,
            meshes,
            pieces,
            mesh_classes,
            materials,
            instances,
            instance_items,
            free,
            free_mass,
            bodiless,
            draws,
            curve_coll,
            coll_parts,
            body_only_materials,
            plant_grey,
            detail,
            info: BuildInfo { cached: true, ms: 0.0, items, missing, ..Default::default() },
            bytes: 0,
            decoded: Decoded::default(),
        };
        p.measure();
        Some(p)
    }
}

fn put<T: Pod>(b: &mut Vec<u8>, v: &[T]) {
    b.extend_from_slice(&(v.len() as u64).to_le_bytes());
    b.extend_from_slice(bytemuck::cast_slice(v));
}

fn put_strs(b: &mut Vec<u8>, v: &[String]) {
    b.extend_from_slice(&(v.len() as u32).to_le_bytes());
    for s in v {
        b.extend_from_slice(&(s.len() as u32).to_le_bytes());
        b.extend_from_slice(s.as_bytes());
    }
}

struct Rd<'a>(&'a [u8]);

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn pods<T: Pod>(&mut self) -> Option<Vec<T>> {
        let n = u64::from_le_bytes(self.take(8)?.try_into().ok()?) as usize;
        Some(bytemuck::pod_collect_to_vec(self.take(n.checked_mul(std::mem::size_of::<T>())?)?))
    }
    fn strs(&mut self) -> Option<Vec<String>> {
        let n = self.u32()? as usize;
        let mut v = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            let len = self.u32()? as usize;
            v.push(std::str::from_utf8(self.take(len)?).ok()?.to_string());
        }
        Some(v)
    }
}

/// One sector's files, parsed.
struct Parsed {
    items: Vec<Item>,
    nodes: HashMap<u64, Node>,
    data: HashMap<u64, DataPayload>,
}

/// What a draw needs to know about a cooked model, copied out of its blob.
struct ModelInfo {
    min: [f32; 3],
    max: [f32; 3],
    looks: Vec<u64>,
    variants: Vec<u64>,
    part_names: Vec<u64>,
    /// `variants x parts`, row per variant; empty rows mean shown.
    visible: Vec<bool>,
    /// (material slot, part) of each submesh.
    submeshes: Vec<(u32, u32)>,
    /// Row per look.
    materials: Vec<Vec<String>>,
}

impl ModelInfo {
    fn from_view(v: &MeshView<'_>) -> Self {
        let (looks, variants, part_names) = (v.looks().to_vec(), v.variants().to_vec(), v.part_names().to_vec());
        let parts = v.header.part_count as usize;
        let slots = v.header.material_slots as usize;
        let rows = if slots == 0 { 0 } else { v.header.materials.count as usize / slots };
        ModelInfo {
            min: v.header.min,
            max: v.header.max,
            visible: (0..variants.len()).flat_map(|var| (0..parts).map(move |p| (var, p))).map(|(var, p)| v.shows(var, p)).collect(),
            submeshes: v.submeshes().iter().map(|s| (s.material, s.part)).collect(),
            materials: (0..rows).map(|l| (0..slots).map(|s| v.material(l, s).1.to_string()).collect()).collect(),
            looks,
            variants,
            part_names,
        }
    }

    fn shows(&self, variant: usize, part: usize) -> bool {
        self.visible.get(variant * self.part_names.len() + part).copied().unwrap_or(true)
    }
}

thread_local! {
    static DECODER: RefCell<Option<Decoder>> = const { RefCell::new(None) };
}

struct Inner {
    vfs: Arc<Vfs>,
    defs: Arc<WorldDefs>,
    ground: GroundDefs,
    store: Arc<Store>,
    jobs: Jobs,
    map: String,
    dir: PathBuf,
    /// Hash of everything a package depends on besides the sector files.
    salt: u64,
    exists: HashSet<SectorId>,
    parsed: Mutex<HashMap<SectorId, Arc<Mutex<Weak<Parsed>>>>>,
    models: RwLock<HashMap<String, Option<Arc<ModelInfo>>>>,
    /// Cooked model pieces of the recipes, shared while a package holds them.
    pieces: PieceMemo,
}

/// Builds sector packages. Cloning gives another handle to the same builder.
#[derive(Clone)]
pub struct SectorBuilder {
    inner: Arc<Inner>,
}

/// The terrain `invis.mat` among `materials` (open: RUN TERRAIN-INVIS-COLL). Its `.mat` has no `substance` line (so by item
/// collision 11.2.1 it is wheel ground) and draws nothing; a strip of it lay 1.1 m over a carriageway at (-100940, 10456)
/// and held a truck's wheels up once the press and lid rules of our own were removed (world-g1 commit 1). Spec 12.1.4 says
/// stock terrain collision leaves triangles out and names an `invis` quad material as one candidate, not read; until it is,
/// this material alone is kept out of the wheel ground. A two-layer pair (`A+B`) is left as it was.
fn body_only_materials(materials: &[String]) -> Vec<u32> {
    let hit = |m: &String| crate::terrain::split_tint(m).0 == "/umatlib/legacy/terrain/invis.mat";
    materials.iter().enumerate().filter(|(_, m)| hit(m)).map(|(i, _)| i as u32).collect()
}

fn stem(id: SectorId) -> String {
    format!("sec{:+05}{:+05}", id.x, id.z)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SectorBuilder {
    /// `store_index` is the cooked store's `index.wtsi` (its length and time
    /// go into the cache key). `cache` is the folder for sector files, for
    /// example `A:/dev/cache/wts-world`.
    pub fn new(vfs: Arc<Vfs>, defs: Arc<WorldDefs>, store_index: &Path, jobs: &Jobs, map: &str, cache: &Path) -> Result<Self> {
        wts_trace::zone!("sector builder open");
        wts_trace::load_zone!("sector builder open");
        let store = Arc::new(Store::open(store_index).with_context(|| store_index.display().to_string())?);
        let dir = cache.join(map);
        std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
        let mut salt = Vec::new();
        salt.extend_from_slice(&wts_cook::store::CACHE_VERSION.to_le_bytes());
        salt.push(u8::from(crate::build::dynamic_gates())); // gates left out of the sectors for `ots play --trains`
        if let Ok(m) = std::fs::metadata(store_index) {
            salt.extend_from_slice(&m.len().to_le_bytes());
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
            salt.extend_from_slice(&t.to_le_bytes());
        }
        let (mut files, _) = vfs.list("def/world");
        files.sort();
        for f in &files {
            salt.extend_from_slice(f.as_bytes());
            if let Some(s) = vfs.stamp(&format!("def/world/{f}")) {
                salt.extend_from_slice(s.0.as_bytes());
            }
        }
        let (names, _) = vfs.list(&format!("map/{map}"));
        let exists = names.iter().filter(|n| n.ends_with(".base")).filter_map(|n| SectorId::parse(n)).collect();
        let ground = GroundDefs::load(&vfs);
        Ok(SectorBuilder {
            inner: Arc::new(Inner {
                vfs,
                defs,
                ground,
                store,
                jobs: jobs.clone(),
                map: map.to_string(),
                dir,
                salt: xxhash_rust::xxh3::xxh3_64(&salt),
                exists,
                parsed: Mutex::new(HashMap::new()),
                models: RwLock::new(HashMap::new()),
                pieces: PieceMemo::default(),
            }),
        })
    }

    /// Whether the map has this sector.
    pub fn exists(&self, id: SectorId) -> bool {
        self.inner.exists.contains(&id)
    }

    /// Every sector of the map.
    pub fn sectors(&self) -> impl Iterator<Item = SectorId> + '_ {
        self.inner.exists.iter().copied()
    }

    /// The cache file of a sector.
    pub fn cache_path(&self, id: SectorId) -> PathBuf {
        self.inner.dir.join(format!("{}.wsec", stem(id)))
    }

    /// The workers the builds run on.
    pub fn jobs(&self) -> &Jobs {
        &self.inner.jobs
    }

    /// The folder the sector files of this map are cached in.
    pub fn cache_dir(&self) -> &Path {
        &self.inner.dir
    }

    /// The cache key of a sector as its sources are now (see the module doc).
    pub fn key(&self, id: SectorId) -> u128 {
        let me = &*self.inner;
        let mut b = Vec::with_capacity(2048);
        b.extend_from_slice(&BUILDER_VERSION.to_le_bytes());
        b.extend_from_slice(&me.salt.to_le_bytes());
        b.extend_from_slice(&id.x.to_le_bytes());
        b.extend_from_slice(&id.z.to_le_bytes());
        for n in neighborhood(id) {
            if !me.exists.contains(&n) {
                b.push(0);
                continue;
            }
            for ext in ["base", "aux", "data"] {
                match me.vfs.stamp(&format!("map/{}/{}.{ext}", me.map, stem(n))) {
                    Some(s) => b.extend_from_slice(s.0.as_bytes()),
                    None => b.push(1),
                }
                b.push(b'|');
            }
        }
        xxhash_rust::xxh3::xxh3_128(&b)
    }

    /// The package of a sector: read from the disk cache when its key
    /// matches, else built and written there. Blocks; call it from a job.
    pub fn build(&self, id: SectorId) -> Result<SectorPackage> {
        let t = Instant::now();
        let key = self.key(id);
        if let Ok(bytes) = std::fs::read(self.cache_path(id)) {
            if let Some(p) = self.decode(&bytes, key, t) {
                return Ok(p);
            }
        }
        self.build_and_store(id, key, t)
    }

    /// Turns the bytes of a cache file into a package; None when they do not
    /// match `key`. `started` is when the load began, for [`BuildInfo::ms`].
    pub fn decode(&self, bytes: &[u8], key: u128, started: Instant) -> Option<SectorPackage> {
        wts_trace::span!("sector cached");
        let _load = wts_trace::load::scope("sector decode").values(bytes.len() as u64, 0, 0);
        let mut p = SectorPackage::from_bytes(bytes, key)?;
        p.info.ms = started.elapsed().as_secs_f32() * 1000.0;
        Some(p)
    }

    /// Builds from the game files and writes the cache file. A failed write
    /// is reported on stderr and the package is still returned.
    pub fn build_and_store(&self, id: SectorId, key: u128, started: Instant) -> Result<SectorPackage> {
        let mut p = self.build_cold(id)?;
        p.info.ms = started.elapsed().as_secs_f32() * 1000.0;
        if let Err(e) = self.store(&p, key) {
            eprintln!("sector cache {}: {e:#}", self.cache_path(id).display());
        }
        Ok(p)
    }

    fn store(&self, p: &SectorPackage, key: u128) -> Result<()> {
        wts_trace::span!("sector cache write");
        let path = self.cache_path(p.id);
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, p.to_bytes(key))?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    fn parsed(&self, id: SectorId) -> Option<Arc<Parsed>> {
        let me = &*self.inner;
        if !me.exists.contains(&id) {
            return None;
        }
        let slot = lock(&me.parsed).entry(id).or_default().clone();
        let mut slot = lock(&slot);
        if let Some(p) = slot.upgrade() {
            return Some(p);
        }
        let one = match crate::map::load_one(&me.vfs, &me.map, &stem(id)) {
            Ok(one) => one,
            Err(e) => {
                eprintln!("sector {}: {e:#}", stem(id));
                return None;
            }
        };
        let p = Arc::new(Parsed { items: one.items, nodes: one.nodes.into_iter().map(|n| (n.uid, n)).collect(), data: one.data.into_iter().collect() });
        *slot = Arc::downgrade(&p);
        Some(p)
    }

    /// The items this sector owns or needs (see [`MARGIN`]) with their nodes
    /// and payloads, from its own files and its neighbors'.
    fn load(&self, id: SectorId) -> Result<Loaded> {
        wts_trace::span!("sector load");
        // The nine files are parsed side by side (a build used to spend 250 to 500 ms here, one file after another).
        let parts: Vec<Arc<Parsed>> = self.inner.jobs.map(&neighborhood(id), 1, &|n| self.parsed(*n)).into_iter().flatten().collect();
        if !self.inner.exists.contains(&id) {
            anyhow::bail!("map {} has no sector {}", self.inner.map, stem(id));
        }
        let node = |uid: u64| parts.iter().find_map(|p| p.nodes.get(&uid));
        let o = id.origin();
        let (lo, hi) = (-MARGIN, SECTOR_SIZE + MARGIN);
        let mut out = Loaded { sectors: parts.len(), ..Default::default() };
        // Items a visibility area switches off for a viewer standing at them (see `visibility.rs`).
        let hidden = crate::visibility::hidden(parts.iter().flat_map(|p| p.items.iter()), &node);
        for part in &parts {
            for item in &part.items {
                if hidden.contains(&item.header.uid) {
                    continue;
                }
                let uids = item.data.node_uids();
                let Some(anchor) = uids.first().and_then(|u| node(*u)) else { continue };
                let p = node_position(anchor);
                let (x, z) = (p[0] - o.x, p[2] - o.z);
                if x < lo || x >= hi || z < lo || z >= hi {
                    continue;
                }
                for u in &uids {
                    if !out.nodes.contains_key(u) {
                        if let Some(n) = node(*u) {
                            out.nodes.insert(*u, n.clone());
                        }
                    }
                }
                let uid = item.header.uid;
                if let Some(d) = part.data.get(&uid).or_else(|| parts.iter().find_map(|q| q.data.get(&uid))) {
                    out.data.insert(uid, d.clone());
                }
                out.items.push(item.clone());
            }
        }
        Ok(out)
    }

    fn model(&self, pmd: &str) -> Option<Arc<ModelInfo>> {
        let me = &*self.inner;
        if let Some(m) = me.models.read().unwrap_or_else(|e| e.into_inner()).get(pmd) {
            return m.clone();
        }
        let info = DECODER.with(|d| {
            let mut d = d.borrow_mut();
            if d.is_none() {
                *d = Decoder::new().ok();
            }
            let blob = me.store.mesh(pmd, d.as_mut()?)?;
            Some(Arc::new(ModelInfo::from_view(&MeshView::new(blob)?)))
        });
        me.models.write().unwrap_or_else(|e| e.into_inner()).insert(pmd.to_string(), info.clone());
        info
    }

    /// Builds the sector from the game files, without the disk cache.
    ///
    /// The build runs in the streaming class whatever class the caller is in.
    /// A worker that waits for its own fan-out takes other jobs of its class
    /// or a more urgent one; when the build ran in the background class, that
    /// other job could be a whole second sector, and the first one finished
    /// only after it (the 8 to 12 s builds measured 2026-12-05). In the
    /// streaming class a waiting build only helps other builds' fan-out.
    pub fn build_cold(&self, id: SectorId) -> Result<SectorPackage> {
        let out: Mutex<Option<Result<SectorPackage>>> = Mutex::new(None);
        self.inner.jobs.par_for_at(wts_jobs::Priority::Streaming, "sector build", 0..1, 1, |_| {
            *lock(&out) = Some(self.build_cold_now(id));
        });
        out.into_inner().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(|| Err(anyhow::anyhow!("the build did not run")))
    }

    fn build_cold_now(&self, id: SectorId) -> Result<SectorPackage> {
        wts_trace::span!("sector build");
        wts_trace::load_zone!("sector build (not cached)");
        let me = &*self.inner;
        let mut clock = StageClock::new();
        let mut stages = Vec::new();
        let map = self.load(id)?;
        clock.mark(&mut stages, "load");
        let region = Region::sector(id.x, id.z);
        let owned = map.items.iter().filter(|i| i.data.node_uids().first().and_then(|u| map.node_pos(*u)).is_some_and(|p| region.holds(p))).count();
        let g = gather(&me.vfs, &me.jobs, &me.defs, &me.ground, &map, region, &|p| self.model(p).map(|m| (m.min, m.max)), crate::vegetation::MAX_SECTOR_PLACEMENTS, &me.pieces);
        drop(map);
        stages.extend(g.stats.stage_ms.iter().copied());
        let plants = g.stats.vegetation as u32;
        let mut clock = StageClock::new();
        let origin = id.origin();
        let local = |p: DVec3| (p - origin).as_vec3().to_array();
        let mut missing = g.missing;
        let mut pkg = SectorPackage { id, origin: origin.to_array(), ..Default::default() };
        // Cooked models: metadata from the store, each distinct model once.
        let paths: Vec<&str> = g.wants.iter().map(|w| w.pmd.as_str()).collect::<HashSet<_>>().into_iter().collect();
        let infos: HashMap<&str, Option<Arc<ModelInfo>>> = paths.iter().copied().zip(me.jobs.map(&paths, 8, &|p| self.model(p))).collect();
        let mut model_ids: HashMap<&str, u32> = HashMap::new();
        let mut mat_ids: HashMap<String, u32> = HashMap::new();
        let mut material = |materials: &mut Vec<String>, path: &str| -> u32 {
            if let Some(&i) = mat_ids.get(path) {
                return i;
            }
            materials.push(path.to_string());
            mat_ids.insert(path.to_string(), materials.len() as u32 - 1);
            materials.len() as u32 - 1
        };
        // Whether the last placed model began a free body, so a following `FreePart` joins it.
        let mut body_open = false;
        for w in &g.wants {
            let Some(Some(m)) = infos.get(w.pmd.as_str()) else {
                missing.insert(format!("model {}", w.pmd));
                if w.body != crate::build::Body::FreePart {
                    body_open = false;
                }
                continue;
            };
            let mesh = *model_ids.entry(w.pmd.as_str()).or_insert_with(|| {
                pkg.models.push(w.pmd.clone());
                pkg.models.len() as u32 - 1
            });
            let instance = pkg.instances.len() as u32;
            pkg.instances.push(SectorInstance { local: local(DVec3::from(w.instance.position)), basis: w.instance.basis });
            pkg.instance_items.push(w.item);
            if w.grey != 0 {
                pkg.plant_grey.push((instance, w.grey));
            }
            pkg.coll_parts.extend(w.parts.iter().filter(|&&t| wts_formats::token_text(t).starts_with("_col")).map(|&t| (instance, t)));
            match w.body {
                crate::build::Body::Static => body_open = false,
                crate::build::Body::None => {
                    pkg.bodiless.push(instance);
                    body_open = false;
                }
                crate::build::Body::Free(kg) => {
                    pkg.free.push(instance);
                    pkg.free_mass.push(kg);
                    body_open = true;
                }
                // A stand whose sign did not load starts its own body at the default mass (22.4 item 1.2).
                crate::build::Body::FreePart => {
                    pkg.free.push(instance);
                    pkg.free_mass.push(if body_open { 0.0 } else { crate::build::SIGN_DEFAULT_MASS });
                    body_open = true;
                }
            }
            let look = m.looks.iter().position(|&l| l == w.look).unwrap_or(0);
            let variant = m.variants.iter().position(|&v| v == w.variant).unwrap_or(0);
            for (si, &(slot, part)) in m.submeshes.iter().enumerate() {
                let part = part as usize;
                let extra = m.part_names.get(part).is_some_and(|name| w.parts.contains(name));
                if !((w.variant != crate::build::ONLY_PARTS && m.shows(variant, part)) || extra) {
                    continue;
                }
                if w.hide.contains(&u32::from(slot)) {
                    continue;
                }
                let Some(mat) = m.materials.get(look).and_then(|r| r.get(slot as usize)).filter(|s| !s.is_empty()) else { continue };
                let material = material(&mut pkg.materials, &crate::build::tinted(mat, m.part_names.get(part).copied().unwrap_or(0), &w.tints));
                pkg.draws.push(SectorDraw { mesh, submesh: si as u32, instance, material });
            }
        }
        clock.mark(&mut stages, "models");
        // Generated meshes: cooked here, once; the disk cache keeps them.
        // Baked meshes are cooked here, once; recipes only number their pieces.
        let cooked: Vec<Option<(CookedMesh, Vec<String>)>> = {
            wts_trace::span!("sector cook built");
            me.jobs.map(&g.builds, 1, &|b| b.bent.is_empty().then(|| b.cook()))
        };
        clock.mark(&mut stages, "cook");
        let first_generated = pkg.models.len() as u32;
        let mut piece_ids: HashMap<usize, u32> = HashMap::new();
        let mut pieces: Vec<Arc<SourcePiece>> = Vec::new();
        for (b, cooked) in g.builds.iter().zip(cooked) {
            let instance = pkg.instances.len() as u32;
            pkg.instances.push(SectorInstance { local: local(b.anchor), basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] });
            pkg.instance_items.push(b.item);
            let mesh_id = first_generated + pkg.meshes.len() as u32;
            // The material name of each submesh, in submesh order.
            let (stored, names): (StoredMesh, Vec<String>) = match cooked {
                Some((mesh, names)) => {
                    let of: Vec<String> = mesh.submeshes.iter().map(|s| names[s.material as usize].clone()).collect();
                    (StoredMesh::Baked(mesh), of)
                }
                None => {
                    let (mut mesh, names) = b.bent.finish(b.anchor, &mut |p| {
                        *piece_ids.entry(Arc::as_ptr(p) as usize).or_insert_with(|| {
                            pieces.push(p.clone());
                            pieces.len() as u32 - 1
                        })
                    });
                    mesh.bounds = mesh.measure(&pieces);
                    (StoredMesh::Bent(mesh), names)
                }
            };
            for (si, name) in names.iter().enumerate() {
                let material = material(&mut pkg.materials, name);
                pkg.draws.push(SectorDraw { mesh: mesh_id, submesh: si as u32, instance, material });
            }
            pkg.meshes.push(stored);
            pkg.mesh_classes.push(b.class);
        }
        pkg.pieces = pieces;
        pkg.detail = g.detail;
        pkg.curve_coll = crate::curve_coll::CollSet::of(g.curve_coll, origin);
        pkg.body_only_materials = body_only_materials(&pkg.materials);
        let mut missing: Vec<String> = missing.into_iter().collect();
        missing.sort();
        clock.mark(&mut stages, "assemble");
        pkg.info = BuildInfo { cached: false, ms: 0.0, items: owned as u32, missing, plants, stages };
        pkg.measure();
        Ok(pkg)
    }
}

/// The sector and its eight neighbors, the sector itself first.
fn neighborhood(id: SectorId) -> [SectorId; 9] {
    let mut out = [id; 9];
    let mut k = 1;
    for dz in -1..=1 {
        for dx in -1..=1 {
            if dx != 0 || dz != 0 {
                out[k] = SectorId::new(id.x + dx, id.z + dz);
                k += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_round_trips_through_the_cache_layout() {
        wts_trace::init("test");
        let extra = wts_cook::mesh::VertexExtra { color: [1, 2, 3, 4], uv1: [0.25, 0.5], uv2: [0.75, 1.0], spare: 9 };
        let mesh = CookedMesh { extras: vec![extra; 3], extras_subs: vec![[2, 0]], vertices: vec![Default::default(); 3], indices: vec![0, 1, 2], min: [-1.0, 0.0, -2.0], max: [1.0, 2.0, 3.0], ..Default::default() };
        // A recipe: one triangle strip piece, three copies along a straight 6 m curve.
        let piece = Arc::new(SourcePiece::cook(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -2.0], [1.0, 0.0, -2.0]], &[[0.0, 1.0, 0.0]; 4], &[[0.0; 2]; 4], &[0, 2, 1, 1, 2, 3]));
        let curve = crate::bent::CurveRec { p0: [-104_000.0, 0.0, 16_000.0], m0: [0.0, 0.0, -6.0], p1: [-104_000.0, 0.0, 15_994.0], m1: [0.0, 0.0, -6.0], r0: 0.0, r1: 0.0, f0: [0.0; 3], f1: [0.0; 3] };
        let bent = BentMesh {
            anchor: curve.p0,
            params: vec![BendParams { kind: crate::bent::KIND_TEMPLATE_RIGHT, copies: 3, z_hi: 0.0, div: 2.0, curve, ..Default::default() }],
            segments: (0..3).map(|k| Segment { params: 0, piece: 0, k }).collect(),
            submeshes: vec![3],
            bounds: Vec::new(),
        };
        let bent = BentMesh { bounds: bent.measure(std::slice::from_ref(&piece)), ..bent };
        let mut p = SectorPackage {
            id: SectorId::new(-26, 4),
            origin: [-104_000.0, 0.0, 16_000.0],
            models: vec!["/model/a.pmd".into()],
            meshes: vec![StoredMesh::Baked(mesh), StoredMesh::Bent(bent)],
            pieces: vec![piece],
            mesh_classes: vec![MeshClass::Terrain, MeshClass::Road],
            materials: vec!["/m/a.mat".into(), "/m/b.mat".into()],
            instances: vec![SectorInstance { local: [1.0, 2.0, 3.0], basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] }],
            instance_items: vec![0x1234],
            free: vec![0],
            free_mass: vec![150.0],
            bodiless: vec![0],
            draws: vec![SectorDraw { mesh: 1, submesh: 0, instance: 0, material: 1 }],
            curve_coll: crate::curve_coll::CollSet { points: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], tris: vec![[0, 1, 2]], shapes: vec![[0, 1, 0]] },
            coll_parts: vec![(0, 7)],
            body_only_materials: vec![1],
            plant_grey: vec![(0, 120)],
            detail: crate::detail::DetailSet { materials: vec!["/m/c.mat".into()], ranges: vec![[0, 1]], sprites: vec![Default::default()], plants: vec![crate::detail::Plant { local: [1.0, 2.0, 3.0], yaw: 0.5, scale: 1.1, model: 0, color: [10, 20, 30, 0] }], reach: 105.0 },
            info: BuildInfo { cached: false, ms: 5.0, items: 7, missing: vec!["x".into()], ..Default::default() },
            bytes: 0,
            decoded: Decoded::default(),
        };
        p.measure();
        let bytes = p.to_bytes(42);
        let q = SectorPackage::from_bytes(&bytes, 42).expect("reads back");
        assert_eq!(q.detail, p.detail);
        assert_eq!(q.free, p.free);
        assert_eq!(q.curve_coll, p.curve_coll);
        assert_eq!(q.coll_parts, p.coll_parts);
        assert_eq!(q.body_only_materials, p.body_only_materials);
        assert_eq!(q.plant_grey, p.plant_grey);
        assert_eq!(q.free_mass, p.free_mass);
        assert_eq!(q.bodiless, p.bodiless);
        assert_eq!(q.instance_items, p.instance_items);
        assert_eq!((q.id, q.origin, &q.models, &q.materials, &q.instances, &q.draws), (p.id, p.origin, &p.models, &p.materials, &p.instances, &p.draws));
        assert_eq!((q.mesh_count(), q.bytes(), &q.mesh_classes), (2, p.bytes(), &p.mesh_classes));
        assert_eq!((q.generated_index(0), q.generated_index(1), q.generated_index(2), q.generated_index(3)), (None, Some(0), Some(1), None));
        let (mut a, mut b) = (CookedMesh::default(), CookedMesh::default());
        q.decode_mesh(0, &mut a);
        assert_eq!((a.indices.clone(), a.vertices.len(), a.max), (vec![0, 1, 2], 3, [1.0, 2.0, 3.0]));
        assert_eq!((a.extras.clone(), a.extras_subs.clone()), (vec![extra; 3], vec![[2u32, 0]]), "extras survive the cache");
        // The recipe decodes to the same mesh before and after the cache, into a used buffer too.
        p.decode_mesh(1, &mut b);
        q.decode_mesh(1, &mut a);
        assert_eq!((a.vertices.len(), a.indices.len(), a.meshlets.len(), a.submeshes.len()), (12, 18, 1, 1));
        assert_eq!(bytemuck::cast_slice::<_, u8>(&a.vertices), bytemuck::cast_slice::<_, u8>(&b.vertices));
        // The road curve (road-node-roll 3.2) evaluates a cubic, so positions carry f64 rounding of about 1e-11 m.
        assert_eq!(&a.indices, &b.indices);
        assert!(a.min.iter().zip([0.0, 0.0, -6.0]).chain(a.max.iter().zip([1.0, 0.0, 0.0])).all(|(x, y)| (x - y).abs() < 1e-5), "{:?} {:?}", a.min, a.max);
        assert_eq!((q.mesh_vertex_count(0), q.mesh_vertex_count(1), q.mesh_is_recipe(1)), (3, 12, true));
        assert!(q.info.cached && q.info.items == 7 && q.info.missing == ["x"]);
        assert!(SectorPackage::from_bytes(&bytes, 43).is_none(), "another key");
        assert!(SectorPackage::from_bytes(&bytes[..bytes.len() - 1], 42).is_none(), "cut short");
        assert_eq!(q.world(&q.instances[0]), DVec3::new(-103_999.0, 2.0, 16_003.0));
    }

    #[test]
    fn neighbors_are_nine_distinct_sectors() {
        let n = neighborhood(SectorId::new(0, 0));
        assert_eq!(n[0], SectorId::new(0, 0));
        assert_eq!(n.iter().collect::<HashSet<_>>().len(), 9);
    }
}
