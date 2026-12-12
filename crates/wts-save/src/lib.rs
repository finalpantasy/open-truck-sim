//! Stock profiles and saves (`profile.sii`, `game.sii`, `info.sii`).
//!
//! Sources, per part (cited, no code copied):
//! - Container (`ScsC`): AES-256-CBC + zlib, key and header layout as published by the open
//!   SII_Decrypt tool (TheLazyTomcat) and the SCS modding wiki page "Save file format".
//! - Text form (`SiiNunit`): SCS modding wiki "Unit (SII) format".
//! - Binary form (`BSII`): SII_Decrypt's format notes (structure blocks, value type ids).
//! - Text saves read into the binary model: types from the spellings of text.rs (from_text.rs).
//! - Field meanings: leonlarsson/truck-save-editor (MIT) schema notes and the game's own saves.

pub mod atomic;
pub mod bsii;
pub mod container;
pub mod cvar_table;
pub mod first;
pub mod market_units;
pub mod from_text;
pub mod option_files;
pub mod options;
pub mod game;
pub mod load_rules;
pub mod profile;
pub mod rules;
pub mod text;

pub use container::{decode, Encoding, Error};
