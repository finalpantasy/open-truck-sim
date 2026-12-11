//! The asset cooker.
//!
//! Game models become [`CookedMesh`]: compact 24-byte vertices, per-piece
//! submeshes, up to four automatic LODs (meshoptimizer simplification, each
//! with its world-space error so the GPU can pick a LOD by projected size) and
//! meshlets of at most 64 vertices and 124 triangles for each LOD, with
//! bounding spheres and normal cones for GPU culling. The same function cooks
//! meshes the world builds at load (bent road templates, terrain).
//!
//! Textures become [`CookedTexture`]: block-compressed textures stay exactly as
//! the game ships them (re-encoding lossy blocks only loses quality), and
//! uncompressed ones are encoded to BC7.
//!
//! Everything is cached under `cache/` keyed by the source path; each file
//! records the source's [`wts_formats::vfs::Stamp`] and the cooker version, so
//! after a game update only files whose stamp changed are cooked again.
//!
//! The whole-map cook ([`all`], the `wts-cook` binary) fills a second, persistent
//! cache outside the repository: flat blobs ([`blob`]) in zstd-wrapped pack
//! files with a memory-mapped index, read through [`store::Store`].

pub mod all;
pub mod billboard;
pub mod blob;
pub mod cache;
pub mod codec;
pub mod mesh;
pub mod posed;
pub mod store;
pub mod texture;

pub use cache::Cache;
pub use store::{Decoder, Reader, Store, open};
pub use mesh::{CookedMesh, GpuMeshlet, Lod, MAX_LODS, MeshInput, PieceExtra, Submesh, Vertex, VertexExtra, cook_mesh, cook_mesh_ex};
pub use texture::{CookedTexture, cook_texture};

/// Bumped whenever a cooked layout or the cooking itself changes.
///
/// 2: with the mesh filter on, mesh blobs carry their triangle corners in the
/// order the index codec stores them ([`codec::canonical_mesh`]); two-channel 16-bit textures narrow
/// to 8 bits by rounding before BC7; pack entries may use `store::CODEC_MESH`.
///
/// 3: materials and blobs of at most 4 KiB live in their own pack
/// (`store::SMALL_PACK`); textures that are not block-compressed are stored
/// as they are, no BC7; pack entries may use `store::CODEC_TEX`.
///
/// 4: cooked materials carry the parse-time setter clamps (`material_clamps`, material-constants
/// sections 2 to 4); a cache cooked at 3 holds the unclamped values.
pub const COOK_VERSION: u32 = 4;


