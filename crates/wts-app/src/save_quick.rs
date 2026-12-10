//! A desktop Quick Job take in the stock saves (save-job-take.md 6, 12.2 company-truck take;
//! menus-and-autosave.md 4.14 autosave_drive, 4.15 autosave_job). The job menu records the take
//! (company, offer slot, economy minute); every stock write then starts from the save as loaded,
//! tears down the job the save still holds (save-delivery.md 1.3) and takes the offer into it, so
//! the autosave, the quicksave and the exit save hold the job the player drives.
//! Open (not stated by a spec, left empty or at a stand-in): the target's unload spots (targets None),
//! the tank size when the truck parts name none.

use anyhow::{Context, Result};
use std::sync::{Arc, Mutex};
use wts_formats::vfs::Vfs;
use wts_save::game::{GameSave, Placement};

/// Litres when the company truck's parts name no tank (save-job-take.md 6 step 5 fallback); not measured.
const TANK_FALLBACK_L: f32 = 400.0;

struct Taken {
    vfs: Arc<Vfs>,
    /// `company.volatile.<company>.<city>` and the offer's index in its `job_offer[]`.
    company: String,
    slot: usize,
    now: u32,
    /// The job's cargo, source and target company: what [`crate::save::JobSave`] carries.
    key: (String, String, String),
    /// The offer itself: the save has no record of a generated market (a new career's save has `job_offer: 0`).
    offer: crate::save::stock_take::OfferIn,
}

static TAKEN: Mutex<Option<Taken>> = Mutex::new(None);

/// The job menu calls this when a desktop take is made: `company` is `<company>.<city>` of the slot.
pub fn record(vfs: &Arc<Vfs>, company: &str, slot: usize, now: u32, job: &wts_save::first::FirstJob, offer: crate::save::stock_take::OfferIn) {
    let t = Taken { vfs: vfs.clone(), company: format!("company.volatile.{company}"), slot, now, key: (job.cargo.clone(), job.source.0.clone(), job.target.0.clone()), offer };
    *TAKEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
}

/// True when the state's job is the recorded take.
pub fn is_taken(job: &crate::save::JobSave) -> bool {
    let g = TAKEN.lock().unwrap_or_else(|e| e.into_inner());
    match (g.as_ref(), job.stock.as_ref()) {
        (Some(t), Some((j, _))) => t.key == (j.cargo.clone(), j.source.0.clone(), j.target.0.clone()),
        _ => false,
    }
}

/// Takes the recorded offer into `game`. `tear_down` clears the job the save still holds first.
pub fn apply(game: &mut GameSave, tear_down: impl FnOnce(&mut GameSave) -> Result<()>, trailer: Option<Placement>, coupled: bool) -> Result<()> {
    let g = TAKEN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = g.as_ref() else { return Ok(()) };
    let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
    let player = game.first("player").map_err(err)?;
    let rules = wts_freight::market::Rules::default();
    let inp = crate::save::stock_take::TakeIn {
        company: &t.company,
        slot: t.slot,
        now: t.now,
        first_job_truck: None,
        targets: [None, None, None],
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
            o.variant = crate::save::stock_take::variant_of_def(&t.vfs, &o.trailer_definition)?;
            o.trailer_definition = format!("trailer_def.{}", o.trailer_definition.strip_prefix("trailer_def.").unwrap_or(&o.trailer_definition));
            let take = crate::save::stock_take::build_runtime(&t.vfs, &rules, game, &inp, o.clone()).with_context(|| format!("quick take of {} slot {}", t.company, t.slot))?;
            let rt = wts_save::game::RuntimeOffer { cargo: o.cargo, target: o.target, shortest_distance_km: o.km, ferry_time: o.ferry, ferry_price: 0, urgency: o.urgency, units_count: o.units, fill_ratio: 1.0 };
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
