//! Typed reader and writer for the SCS binary map format (American Truck
//! Simulator and Euro Truck Simulator 2), map format versions 900 to 907.
//!
//! Every file type parses into plain structs and writes back with `to_bytes`.
//! Fields nobody understands are kept as raw values, so an unchanged file is
//! reproduced byte for byte. Layouts for versions 905 to 907 follow the wiki
//! only; see `docs/format-notes.md`.

pub mod check;
pub mod common;
pub mod files;
pub mod items;
pub mod kdop;
pub mod primitives;
pub mod semaphore;
pub mod wire;

pub use common::{Header, Kdop, Node, MAX_VERSION, MIN_VERSION};
pub use files::{DataFile, DataPayload, Desc, LayerFile, Mbd, ParseError, Sector};
pub use items::{Item, ItemData};
pub use primitives::{Fixed, ScsString, Token};
