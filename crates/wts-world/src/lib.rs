//! The world: map sectors around a spot, built into instances and meshes.
//!
//! Two ways in:
//! - [`build`]: one area around a spot, on the calling thread (`wts shot`).
//! - [`sector`] and [`loader`]: one 4,000 m sector at a time as background
//!   jobs, cached on disk, fed to `wts_stream::Streamer` (streaming).

pub mod area_blend;
pub mod bent;
pub mod bld_place;
pub mod bent_audit;
pub mod bent_gpu;
pub mod build;
pub mod detail;
pub mod collide;
pub mod content;
pub mod items;
pub(crate) mod legacy_road;
pub mod loader;
pub mod rail;
pub mod train_rng;
pub mod road_events;
mod road_posts;
mod road_rail;
pub mod prefab_corner;
pub mod road_look_parts;
pub(crate) mod road_parts;
pub mod road_rules;
pub mod curve_coll;
pub mod item_curve;
pub mod map;
pub mod movers;
pub mod access_word;
pub mod trajectory;
pub mod sector;
pub mod tollgate;
pub mod sidewalk;
mod trans_piece;
mod veg_lattice_table;
mod veg_pool;
pub mod signs;
pub mod terrain;
pub mod terrain_rules;
pub mod vegetation;
pub mod air_temperature;
pub mod sun;
pub mod visibility;
pub mod weather;

pub use build::{Area, Draw, Instance, MeshClass, Scene, build};
pub use loader::WorldLoader;
pub use map::{Loaded, MapIndex, SECTOR_SIZE};
pub use sector::{BuildInfo, SectorBuilder, SectorDraw, SectorInstance, SectorPackage};
