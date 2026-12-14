//! Cargo jobs from the player's own game files (`docs/jobs.md`).
//!
//! - [`defs`]: cargoes, trailer definitions, companies and the economy values.
//! - [`sites`]: the company yards of the map and their trailer places.
//! - [`offers`]: the jobs a city's yards offer.
//! - [`market`]: stock job-offer generation (`job-offers.md`), on [`mt`].
//! - [`route`]: the route as a line for the map and the distance left on it.
//! - [`delivery`]: the parking check and the stages of a delivery.

pub mod arrows;
pub mod assets;
pub mod backing;
pub mod defs;
pub mod delivery;
pub mod dynamic_cargo;
pub mod first_job;
pub mod market;
pub mod market_input;
pub mod market_km;
pub mod mode0;
pub mod mt;
pub mod offers;
pub mod roadworks;
pub mod gps_locate;
pub mod route;
pub mod sites;
pub mod yard;
