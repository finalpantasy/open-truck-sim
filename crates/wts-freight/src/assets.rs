//! Which game files make up a trailer definition: its frame (chassis), body
//! and the definition file itself, so that the engine can load and draw the
//! trailer a cargo is put on.
//!
//! Sources (public): the SCS modding wiki pages for `trailer_def`,
//! `accessory_chassis_data` and `accessory_trailer_body_data`, and the
//! install's own files. The link between them is in the data:
//! - `/def/vehicle/trailer_defs/<name>[.dlc_x].sii` holds `trailer_def.<name>`,
//!   a name of four dotted parts `<brand>.<series>.<chain>.<body set>`;
//! - `/def/vehicle/trailer_owned/<brand>.<series>/configurations/<chain>/<body set>[.dlc_x].sii`
//!   holds a `trailer_body_set` whose `trailer_definition` names that
//!   definition and whose `body[]` is the body file;
//! - `/def/vehicle/trailer_owned/<brand>.<series>/chassis/*.sii` holds the
//!   frames. No file says which frame a definition uses, so it is picked by
//!   the data they share: the frame's `trailer_mass` equals the definition's
//!   `chassis_mass`, the number of `residual_travel[]` entries equals the
//!   definition's `axles`, and among those the one whose file name starts
//!   like the chain part (`single_48_3` and `ch_48_3a`).

use std::collections::HashMap;

use wts_formats::defs::units;
use wts_formats::vfs::Vfs;

use crate::defs::TrailerDef;

/// Paths inside the game's file system, without a leading slash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrailerAssets {
    pub definition: String,
    pub chassis: String,
    pub body: String,
}

struct Frame {
    path: String,
    mass: f32,
    axles: u32,
    /// The file name without `ch_`, `.sii` and underscores.
    key: String,
}

fn word(v: &str) -> String {
    v.trim().trim_matches('"').trim_start_matches('/').to_string()
}

/// The digits and letters of a chain part after `single_`, joined.
fn chain_key(chain: &str) -> String {
    chain.trim_start_matches("single_").chars().filter(|c| *c != '_').collect()
}

fn frames_of(vfs: &Vfs, family: &str) -> Vec<Frame> {
    let dir = format!("def/vehicle/trailer_owned/{family}/chassis");
    let (files, _) = vfs.list(&dir);
    let mut out = Vec::new();
    for f in files.iter().filter(|f| f.ends_with(".sii")) {
        let path = format!("{dir}/{f}");
        if let Some(u) = units(vfs, &path).into_iter().find(|u| u.kind == "accessory_chassis_data") {
            let mass = u.get("trailer_mass").and_then(|v| v.trim().parse().ok()).unwrap_or(-1.0);
            let axles = u.all("residual_travel").count() as u32;
            let key = f.trim_end_matches(".sii").trim_start_matches("ch_").chars().filter(|c| *c != '_').collect();
            out.push(Frame { path, mass, axles, key });
        }
    }
    out
}

/// The dry van `ots play --trailer` starts with and a dry-van cargo is put on,
/// in order of preference: the 53 ft one of ATS, then the standard three-axle
/// European semi-trailer of ETS2. The first whose definition and files the
/// install has is taken.
pub const STOCK: [&str; 2] = ["scs.box.single_53.dryvan", "scs.box.single_3.dryvan"];

/// The files of the install's stock dry van ([`STOCK`]) and its name.
pub fn stock(vfs: &Vfs) -> Option<(String, TrailerAssets)> {
    // Env `OTS_TRAILER_DEF=<definition name>`: a check of another trailer (a 3-axle box with a lift axle, say) in place of the stock van.
    let wanted = std::env::var("OTS_TRAILER_DEF").ok().filter(|v| !v.trim().is_empty());
    wanted.iter().map(String::as_str).chain(STOCK).find_map(|name| {
        let defs: Vec<TrailerDef> = TrailerDef::read(vfs, &format!("{name}.sii")).into_iter().filter(|d| d.name == *name).collect();
        Some((name.to_string(), resolve_all(vfs, &defs).into_iter().next()??))
    })
}

/// Picks the frame for a definition among a family's frames (see the module doc).
fn pick<'a>(frames: &'a [Frame], def: &TrailerDef, chain: &str) -> Option<&'a Frame> {
    let key = chain_key(chain);
    frames
        .iter()
        .filter(|f| (f.mass - def.chassis_mass).abs() < 1.0 && (def.axles == 0 || f.axles == def.axles))
        .max_by_key(|f| {
            let common = f.key.chars().zip(key.chars()).take_while(|(a, b)| a == b).count();
            // The longest shared start wins; a shorter file name breaks a tie.
            (common, usize::MAX - f.key.len())
        })
}

/// The files of every definition that has a body set and a frame; `None` for
/// the rest. One entry per element of `defs`, in the same order.
pub fn resolve_all(vfs: &Vfs, defs: &[TrailerDef]) -> Vec<Option<TrailerAssets>> {
    let mut frames: HashMap<String, Vec<Frame>> = HashMap::new();
    let mut folders: HashMap<String, Vec<String>> = HashMap::new();
    defs.iter()
        .map(|def| {
            let parts: Vec<&str> = def.name.split('.').collect();
            let [brand, series, chain, set] = parts[..] else { return None };
            let family = format!("{brand}.{series}");
            let dir = format!("def/vehicle/trailer_owned/{family}/configurations/{chain}");
            let files = folders.entry(dir.clone()).or_insert_with(|| vfs.list(&dir).0);
            // `<set>.sii` or `<set>.dlc_<x>.sii`.
            let file = files.iter().find(|f| f.strip_prefix(set).is_some_and(|rest| rest == ".sii" || (rest.starts_with(".dlc") && rest.ends_with(".sii"))))?;
            let config = units(vfs, &format!("{dir}/{file}")).into_iter().find(|u| u.kind == "trailer_body_set")?;
            if config.get("trailer_definition").map(|v| word(v).trim_start_matches("trailer_def.").to_string()).as_deref() != Some(def.name.as_str()) {
                return None;
            }
            let body = word(config.all("body").next()?);
            let list = frames.entry(family.clone()).or_insert_with(|| frames_of(vfs, &family));
            let frame = pick(list, def, chain)?;
            Some(TrailerAssets { definition: format!("def/vehicle/trailer_defs/{}", def.file), chassis: frame.path.clone(), body })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(name: &str, mass: f32, axles: u32) -> Frame {
        Frame { path: name.into(), mass, axles, key: name.trim_start_matches("ch_").chars().filter(|c| *c != '_').collect() }
    }

    fn def(chassis_mass: f32, axles: u32) -> TrailerDef {
        TrailerDef { name: "x.y.single_48_3.z".into(), file: "x".into(), body_type: "flatbed".into(), chain_type: "single".into(), volume: 0.0, chassis_mass, body_mass: 0.0, gross_limit: 0.0, axles, length: 14.0, mass_ratios: 1, countries: Vec::new() }
    }

    #[test]
    fn the_frame_shares_mass_axles_and_name_start() {
        let frames = [frame("ch_48_2a_f", 6123.5, 2), frame("ch_48_3a", 6123.5, 3), frame("ch_53_3a", 6123.5, 3), frame("ch_45_3a", 5000.0, 3)];
        assert_eq!(pick(&frames, &def(6123.5, 3), "single_48_3").map(|f| f.path.as_str()), Some("ch_48_3a"));
        assert!(pick(&frames, &def(9999.0, 3), "single_48_3").is_none());
        assert_eq!(chain_key("single_48_3"), "483");
    }
}
