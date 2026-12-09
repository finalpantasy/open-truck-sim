//! A stock save's current job as an `ots` freight job (save hook, saves lane).
//!
//! The save names the cargo, the source and target companies (`company.volatile.<company>.<city>`)
//! and the trailer definition. The offer is built from those with the same steps the offer list
//! uses (`wts_freight::offers`: the way out of the source yard, the way into the target, the
//! road distance, the load and the pay), then handed to [`Job::from_loaded`] as the one offer.

use std::sync::Arc;

use anyhow::{Context, Result};
use wts_drive::TruckSpec;
use wts_formats::vfs::Vfs;
use wts_freight::offers::{self, Offer};
use wts_jobs::Jobs;
use wts_nav::Graph;

use super::freight::{self, Args, Job};
use crate::Common;
use crate::save::SaveState;

/// The freight job for `s`'s stock job, or `None` when the save has no job.
pub(super) fn job(s: &SaveState, c: &Common, vfs: &Vfs, jobs: &Jobs, graph: &Arc<Graph>, truck: &TruckSpec, script: bool) -> Result<Option<Job>> {
    let Some(sj) = s.stock_job.as_ref() else { return Ok(None) };
    let city = &sj.source.1;
    let mut l = freight::load(c, vfs, jobs, Some(graph.clone()), city, 0)?;
    let site = |(company, city): &(String, String)| l.sites.iter().position(|x| &x.company == company && &x.city == city);
    let source = site(&sj.source).with_context(|| format!("save job: no {} yard in {} on this map", sj.source.0, sj.source.1))?;
    let dest = site(&sj.target).with_context(|| format!("save job: no {} yard in {} on this map", sj.target.0, sj.target.1))?;
    let cargo = l.defs.cargoes.get(&sj.cargo).with_context(|| format!("save job: cargo {} not in this install", sj.cargo))?;
    // The save's own trailer; the cargo's usual one when the save has none we know.
    let saved = s.trailer.as_ref().and_then(|t| t.definition.as_deref());
    let trailer = saved
        .and_then(|n| l.defs.trailers.iter().position(|t| t.name == n))
        .or_else(|| l.defs.trailer_for(cargo))
        .with_context(|| format!("save job: no trailer for {}", sj.cargo))?;
    let (units, kg) = l.defs.load_of(cargo, &l.defs.trailers[trailer]);
    let (from, pickup) = offers::leave(graph, &l.sites[source], l.defs.trailers[trailer].length, 0).context("save job: no way out of the source yard")?;
    let (to, unload) = offers::arrive(graph, &l.sites[dest]).context("save job: no way into the target yard")?;
    let road_m = offers::road_m(graph, from, to).context("save job: no road between the yards")?;
    // The pay counts the planned distance the save holds (economy.md `D`); ours when it has none.
    let ours = road_m * freight::map_units(&c.map).0 / 1000.0;
    let map_km = if sj.planned_km > 0 { f64::from(sj.planned_km) } else { ours };
    let offer = Offer {
        cargo: sj.cargo.clone(),
        source,
        dest,
        trailer,
        units,
        cargo_kg: if sj.cargo_kg > 0.0 { sj.cargo_kg } else { kg },
        road_m,
        map_km,
        pay: l.defs.pay(cargo, units, map_km),
        // The ticket takes these from the saved job at its first frame (econ_hook.rs).
        urgency: 0,
        ferry_time: 0,
        ferry_price: 0,
        drawn: l.defs.drawable(trailer),
        from,
        to,
        pickup,
        unload,
    };
    println!("save job: {} from {} ({}) to {} ({}), {:.0} km, trailer {}", sj.cargo, sj.source.0, sj.source.1, sj.target.0, sj.target.1, map_km, l.defs.trailers[trailer].name);
    l.offers = vec![offer];
    let mut job = Job::from_loaded(&l, Args::from_save(city.clone(), 0, 1), &c.map, vfs, jobs, graph, truck, script)?;
    if let (Some(t), Some(left)) = (job.econ.as_mut(), sj.minutes_left) {
        t.set_minutes_left(left);
    }
    Ok(Some(job))
}
