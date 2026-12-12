//! A desktop Quick Job take in the stock saves (save-job-take.md 6, 12.2 company-truck take;
//! menus-and-autosave.md 4.14 autosave_drive, 4.15 autosave_job). The job menu records the take
//! (company, offer slot, economy minute); every stock write then starts from the save as loaded,
//! tears down the job the save still holds (save-delivery.md 1.3) and takes the offer into it, so
//! the autosave, the quicksave and the exit save hold the job the player drives.
//! Open (not stated by a spec, left at a stand-in): the tank size when the truck parts name none.

use anyhow::{Context, Result};
use std::sync::{Arc, Mutex};
use wts_formats::vfs::Vfs;
use wts_save::game::{GameSave, Placement};

/// An unload spot as the job menu knows it: the map node's position and the horizontal facing the site reader keeps (`Spot::heading`).
pub type Spot = ([f64; 3], [f64; 2]);

/// The stored `target_placement` of a spawn node (save-job-take.md QJ-4a): the node's position and its pure yaw rotation,
/// copied unchanged (no added yaw, no 180 degree turn, no trailer box shift). The site reader keeps the node's facing
/// as `heading` = (sin yaw, cos yaw), so the quaternion is (cos yaw/2; 0, sin yaw/2, 0) with yaw in (-pi, pi].
pub fn node_placement(pos: [f64; 3], heading: [f64; 2]) -> Placement {
    let yaw = heading[0].atan2(heading[1]);
    Placement { pos, rot: [(yaw / 2.0).cos() as f32, 0.0, (yaw / 2.0).sin() as f32, 0.0] }
}

/// Litres when the company truck's parts name no tank (save-job-take.md 6 step 5 fallback); not measured.
const TANK_FALLBACK_L: f32 = 400.0;

pub(crate) struct Taken {
    vfs: Arc<Vfs>,
    /// `company.volatile.<company>.<city>` and the offer's index in its `job_offer[]`.
    company: String,
    slot: usize,
    now: u32,
    /// The job's cargo, source and target company: what [`crate::save::JobSave`] carries.
    key: (String, String, String),
    /// The offer itself: the save has no record of a generated market (a new career's save has `job_offer: 0`).
    offer: crate::save::stock_take::OfferIn,
    ferry_price: u32,
    targets: [Option<Spot>; 3],
}

static TAKEN: Mutex<Option<Arc<Taken>>> = Mutex::new(None);

/// The job menu calls this when a desktop take is made: `company` is `<company>.<city>` of the slot.
/// `ferry_price` is the offer's (QJ-3); `targets` the target company's easy, medium and hard unload spot positions (QJ-4, none = empty).
pub fn record(vfs: &Arc<Vfs>, company: &str, slot: usize, now: u32, job: &wts_save::first::FirstJob, offer: crate::save::stock_take::OfferIn, ferry_price: u32, targets: [Option<Spot>; 3]) {
    let t = Taken { ferry_price, targets, vfs: vfs.clone(), company: format!("company.volatile.{company}"), slot, now, key: (job.cargo.clone(), job.source.0.clone(), job.target.0.clone()), offer };
    *TAKEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(t));
}

/// Retains the immutable take for the job being saved, even if the next job is taken before the write.
pub(crate) fn for_job(job: &crate::save::JobSave) -> Option<Arc<Taken>> {
    retain_for_job(&TAKEN, job)
}

fn retain_for_job(takes: &Mutex<Option<Arc<Taken>>>, job: &crate::save::JobSave) -> Option<Arc<Taken>> {
    let (j, _) = job.stock.as_ref()?;
    let taken = takes.lock().unwrap_or_else(|e| e.into_inner());
    taken.as_ref().filter(|t| t.key.0 == j.cargo && t.key.1 == j.source.0 && t.key.2 == j.target.0).cloned()
}

/// The cargo's trailer list, pairs of (variant unit, definition without `trailer_def.`), in file order
/// (save-job-take.md 14 QJ-1, economy-complete.md 4.8): each `/def/cargo/<cargo>/*.sii` `trailer_def` names its variant.
fn cargo_pairs(vfs: &Vfs, cargo: &str) -> Vec<(String, String)> {
    let word = |v: &str| v.trim().trim_matches('"').to_string();
    let folder = format!("/def/cargo/{}", cargo.strip_prefix("cargo.").unwrap_or(cargo));
    let (mut files, _) = vfs.list(&folder);
    files.sort();
    let mut out = Vec::new();
    for f in files.iter().filter(|f| f.ends_with(".sii") && !f.starts_with("model_")) {
        for u in wts_formats::defs::units(vfs, &format!("{folder}/{f}")).into_iter().filter(|u| u.kind == "trailer_def") {
            if let Some(variant) = u.get("trailer").map(word) {
                out.push((variant, u.name.strip_prefix("trailer_def.").unwrap_or(&u.name).to_string()));
            }
        }
    }
    out
}

/// QJ-1: the variant drawn from the cargo's list with the draw's tries. The stream of the economy's generator is
/// not in a spec, so the draw uses the take seed (a stand-in, still uniform); the offer's definition stays what the
/// menu showed (the accept test). `None` = the caller falls back to the first variant of the definition.
fn draw_variant(vfs: &Vfs, o: &crate::save::stock_take::OfferIn, seed: u32) -> Option<String> {
    let pairs = cargo_pairs(vfs, &o.cargo);
    let want = o.trailer_definition.strip_prefix("trailer_def.").unwrap_or(&o.trailer_definition);
    let mut x = seed | 1;
    let rng = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    wts_save::game::draw_trailer_pair(pairs.len(), false, rng, |i| pairs[i].1 == want).map(|i| pairs[i].0.clone())
}

/// Takes the recorded offer into `game`. `tear_down` clears the job the save still holds first.
pub(crate) fn apply(t: &Taken, game: &mut GameSave, tear_down: impl FnOnce(&mut GameSave) -> Result<()>, trailer: Option<Placement>, coupled: bool) -> Result<()> {
    let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
    let player = game.first("player").map_err(err)?;
    let rules = wts_freight::market::Rules::default();
    let inp = crate::save::stock_take::TakeIn {
        company: &t.company,
        slot: t.slot,
        now: t.now,
        first_job_truck: None,
        targets: t.targets.map(|p| p.map(|(pos, heading)| node_placement(pos, heading))),
        truck_pose: None,
        trailer_pose: trailer.unwrap_or(Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] }),
        trailer_attached: coupled,
        tank_liters: TANK_FALLBACK_L,
        freight_market: false,
    };
    // The save's own offer slot when it has one; else the offer the market made (save-job-take.md 2, 5.1).
    let from_save = crate::save::stock_take::build(&t.vfs, &rules, game, &inp);
    let (take, runtime) = match from_save {
        Ok(take) => (take, None),
        Err(e) => {
            println!("save: the offer is not in the save ({e:#}); taking it from the market's values");
            let mut o = t.offer.clone();
            let h = wts_save::game::take_seed(&[o.cargo.strip_prefix("cargo.").unwrap_or(&o.cargo), &o.company_truck, t.company.strip_prefix("company.volatile.").unwrap_or(&t.company), &o.target]);
            o.variant = match draw_variant(&t.vfs, &o, h) {
                Some(v) => v,
                None => crate::save::stock_take::variant_of_def(&t.vfs, &o.trailer_definition)?,
            };
            // QJ-2: no fill-ratio entry in the stock economy (A-R8): 1.0, units = trunc(units x 1.0).
            let fill = wts_save::game::quick_fill_ratio(None, || 1.0);
            o.units = wts_save::game::quick_units(o.units, fill);
            o.trailer_definition = format!("trailer_def.{}", o.trailer_definition.strip_prefix("trailer_def.").unwrap_or(&o.trailer_definition));
            let take = crate::save::stock_take::build_runtime(&t.vfs, &rules, game, &inp, o.clone()).with_context(|| format!("quick take of {} slot {}", t.company, t.slot))?;
            let rt = wts_save::game::RuntimeOffer { cargo: o.cargo, target: o.target, shortest_distance_km: o.km, ferry_time: o.ferry, ferry_price: t.ferry_price, urgency: o.urgency, units_count: o.units, fill_ratio: fill };
            (take, Some(rt))
        }
    };
    if game.id(player, "current_job").map_err(err)?.is_some() {
        tear_down(game)?;
    }
    match runtime {
        Some(rt) => game.take_job_offer(&take, &rt),
        None => game.take_job(&take),
    }
    .map_err(err)?;
    println!("save: the desktop take is in the save: {} slot {}", t.company, t.slot);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_snapshot_keeps_take_after_same_route_is_taken_again() {
        // A generated HashFS v2 header with two empty tables, following the VFS parser's layout.
        let archive = std::env::temp_dir().join(format!("ots-take-snapshot-{}.scs", std::process::id()));
        let mut bytes = [0u8; 0x34];
        bytes[..4].copy_from_slice(b"SCS#");
        bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
        bytes[0x10..0x14].copy_from_slice(&8u32.to_le_bytes());
        bytes[0x18..0x1c].copy_from_slice(&8u32.to_le_bytes());
        bytes[0x1c..0x24].copy_from_slice(&0x2cu64.to_le_bytes());
        bytes[0x24..0x2c].copy_from_slice(&0x2cu64.to_le_bytes());
        bytes[0x2c..].copy_from_slice(&[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]); // Empty zlib stream.
        std::fs::write(&archive, bytes).unwrap();
        let vfs = Arc::new(Vfs::open_archive(&archive).unwrap());
        let job = wts_save::first::FirstJob {
            cargo: "test_cargo".into(), source: ("source".into(), "test_city".into()), target: ("target".into(), "other_city".into()),
            cargo_kg: 1_000.0, planned_km: 20, target_at: [0.0; 3],
        };
        let saved = crate::save::JobSave { city: job.source.1.clone(), seed: 1, offer: 0, stage: "driving".into(), driven_m: 0.0, stock: Some((job.clone(), "test_trailer".into())), gps: None };
        let offer = crate::save::stock_take::OfferIn { cargo: "cargo.test_cargo".into(), target: "target.other_city".into(), units: 1, km: 20, ferry: 0, urgency: 0, variant: String::new(), trailer_definition: "test_trailer".into(), company_truck: "test_truck".into(), expiration: 800 };
        let take = |slot, now| Arc::new(Taken {
            vfs: vfs.clone(), company: "company.volatile.source.test_city".into(), slot, now,
            key: (job.cargo.clone(), job.source.0.clone(), job.target.0.clone()), offer: offer.clone(), ferry_price: 0, targets: [None; 3],
        });
        let takes = Mutex::new(Some(take(0, 600)));
        let captured = retain_for_job(&takes, &saved).unwrap();
        *takes.lock().unwrap() = Some(take(1, 650));
        let next = retain_for_job(&takes, &saved).unwrap();
        assert_eq!((captured.slot, captured.now), (0, 600));
        assert_eq!((next.slot, next.now), (1, 650));
        drop((takes, next, captured, vfs));
        std::fs::remove_file(archive).unwrap();
    }

    /// save-job-take.md QJ-4c: GPW spawn node 4, stored rotation (0.382082; -2.5e-9, -0.924128, -6.1e-9), yaw 3.92569 rad.
    #[test]
    fn unload_spot_keeps_the_node_yaw() {
        let yaw = 3.92569f64;
        let p = node_placement([-100608.109, 3.969, 23894.348], [yaw.sin(), yaw.cos()]);
        assert_eq!(p.pos, [-100608.109, 3.969, 23894.348]);
        for (got, want) in p.rot.iter().zip([0.382082f32, 0.0, -0.924128, 0.0]) {
            assert!((got - want).abs() < 1e-4, "{:?}", p.rot);
        }
    }
}
