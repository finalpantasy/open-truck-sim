//! The company truck of a desktop Quick Job take (`desktop-jobs-complete.md` R25, R26; `economy-complete.md` B01 and
//! B 2.2 step 5; `save-job-take.md` 4): the take builds the truck the offer names (`company_truck`, drawn by the
//! generator from `/def/vehicle/truck_company/`, `job-offers.md` 3.3 step 11) and the player drives it from the pick-up.
//!
//! What is read here: the def file `/def/vehicle/truck_company/<company_truck>.sii` (the name may carry a subfolder,
//! `heavy/...`), a `vehicle` unit followed by its accessories. Its truck folder is the first `data_path` under
//! `/def/vehicle/truck/`; every accessory goes to the truck loader ahead of the truck's defaults, as a desktop preset does.
//!
//! The model is built on a thread of its own ([`spawn`]); the job menu places it with the trailer, the frame loop takes
//! the drawn parts in one frame (`play.rs` company truck hook) and the simulation builds its truck from [`take_sim_spec`] at
//! the take's reset. Not done (TODO, `save-job-take.md` 4): the quick-job wear, fuel and paint-list draw
//! (`TruckWear::quick_job`, `paint_from_list`); the def's own paint colour is used. The engine sound stays the first truck's.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::{Context, Result};
use wts_drive::{Truck, TruckChoice, TruckSpec, Tuning};
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use super::super::TruckDraw;
use super::super::truck_model::{self, Extra};

/// `save-job-take.md` 4: the def file of an offer's `company_truck` name.
pub fn def_path(name: &str) -> String {
    format!("def/vehicle/truck_company/{}.sii", name.trim().trim_matches('"').trim_start_matches('/'))
}

/// A company truck def read for the loader: the truck folder, the chassis / engine / transmission stems and the accessories.
#[derive(Debug, Default, PartialEq)]
pub struct Preset {
    pub truck: String,
    pub parts: Vec<(String, String)>,
    pub first: Vec<String>,
    pub paint: Option<[f32; 3]>,
}

impl Preset {
    fn part(&self, slot: &str) -> Option<&str> {
        self.parts.iter().find(|(s, _)| s == slot).map(|(_, f)| f.as_str())
    }
}

/// The def's units to a [`Preset`]: `None` when no accessory names a truck under `/def/vehicle/truck/`.
pub fn preset_of(units: &[Unit]) -> Option<Preset> {
    let mut p = Preset::default();
    for u in units {
        let Some(path) = u.get("data_path").map(|v| v.trim().trim_matches('"').trim_start_matches('/').to_string()) else { continue };
        if p.truck.is_empty()
            && let Some(rest) = path.strip_prefix("def/vehicle/truck/")
        {
            p.truck = rest.split('/').next().unwrap_or_default().to_string();
        }
        if path.ends_with("/data.sii") {
            continue;
        }
        if u.kind == "vehicle_paint_job_accessory" && p.paint.is_none() {
            p.paint = u.get("base_color").and_then(truck_model::triple).map(|c| c.to_array());
        }
        for slot in ["chassis", "engine", "transmission"] {
            if let Some(stem) = path.rsplit_once(&format!("/{slot}/")).map(|(_, f)| f.trim_end_matches(".sii")) {
                p.parts.push((slot.to_string(), stem.to_string()));
            }
        }
        p.first.push(path);
    }
    (!p.truck.is_empty()).then_some(p)
}

/// The built truck: its drawing (chunk and parts) and its data.
pub(in crate::fly::play) struct Built {
    pub name: String,
    pub draw: TruckDraw,
    pub spec: TruckSpec,
}

/// Reads `name`'s def and its truck data (cheap: a few files).
pub fn spec_of(vfs: &Vfs, name: &str) -> Result<(TruckSpec, Preset)> {
    let file = def_path(name);
    let units = wts_formats::defs::units(vfs, &file);
    let preset = preset_of(&units).with_context(|| format!("{file}: no truck accessory"))?;
    let choice = TruckChoice { truck: &preset.truck, chassis: preset.part("chassis"), engine: preset.part("engine"), transmission: preset.part("transmission") };
    let spec = TruckSpec::load(vfs, &choice).or_else(|_| TruckSpec::load(vfs, &TruckChoice { truck: &preset.truck, chassis: None, engine: None, transmission: None })).with_context(|| format!("truck {}", preset.truck))?;
    Ok((spec, preset))
}

/// Builds `name`'s truck on a thread (the model is file reads and cooking: never on the frame thread).
pub(in crate::fly::play) fn spawn(vfs: Arc<Vfs>, jobs: Jobs, name: String) -> Option<JoinHandle<Result<Built>>> {
    BUILDING.store(true, Ordering::Relaxed);
    let handle = std::thread::Builder::new()
        .name("company-truck".into())
        .spawn(move || {
            let _done = Done; // clears BUILDING however the build ends
            let t0 = std::time::Instant::now();
            // Where the time goes: how long a job waits in the shared pool before it runs (the model's
            // textures and normal maps are cooked there, behind the world's streaming work).
            let queue_s = {
                let t = std::time::Instant::now();
                jobs.spawn(|| ()).join();
                t.elapsed().as_secs_f64()
            };
            let (spec, preset) = {
                wts_trace::zone!("company truck data");
                spec_of(&vfs, &name)?
            };
            let t_data = t0.elapsed().as_secs_f64();
            // Suspension compression at the design load, where the wheel locators are (as play.rs does at the start).
            let rest: Vec<f32> = {
                let t = Truck::new(spec.clone(), Tuning::default(), [0.0; 3], [0.0, -1.0]);
                (0..spec.axles.len() * 2).map(|i| t.suspension_limits(i).0).collect()
            };
            let extra = Extra { foreign: false, first: preset.first.clone(), paint: preset.paint.map(glam::Vec3::from_array) };
            let draw = {
                wts_trace::zone!("company truck model");
                truck_model::load(&vfs, &jobs, &spec, preset.part("chassis"), &rest, &extra)?
            };
            println!(
                "company truck: {name} ({}, chassis {:?}, engine {:?}) built in {:.2} s (pool queue wait {queue_s:.2} s, data {t_data:.2} s, model {:.2} s)",
                preset.truck,
                preset.part("chassis"),
                preset.part("engine"),
                t0.elapsed().as_secs_f64(),
                t0.elapsed().as_secs_f64() - t_data
            );
            Ok(Built { name, draw, spec })
        })
        .ok();
    if handle.is_none() {
        BUILDING.store(false, Ordering::Relaxed);
    }
    handle
}

/// True from a take's [`spawn`] until its thread ends: the desktop stays open over the build (R25-R26), with no
/// timeout that would close it before the swap.
static BUILDING: AtomicBool = AtomicBool::new(false);

pub(in crate::fly::play) fn building() -> bool {
    BUILDING.load(Ordering::Relaxed)
}

struct Done;

impl Drop for Done {
    fn drop(&mut self) {
        BUILDING.store(false, Ordering::Relaxed);
    }
}

/// The simulation's truck data for its next reset (the take's reset at the pick-up).
static SIM_SPEC: Mutex<Option<TruckSpec>> = Mutex::new(None);

pub(in crate::fly::play) fn set_sim_spec(spec: TruckSpec) {
    if let Ok(mut s) = SIM_SPEC.lock() {
        *s = Some(spec);
    }
}

/// Taken by the simulation thread at a reset: the truck it builds from then on (`play.rs` sim hook).
pub(in crate::fly::play) fn take_sim_spec() -> Option<TruckSpec> {
    SIM_SPEC.lock().ok().and_then(|mut s| s.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<Unit> {
        wts_formats::sii::parse(text, &mut |_| None)
    }

    /// save-job-take.md 4: the offer's name is a file under truck_company, a subfolder kept.
    #[test]
    fn the_offer_name_is_a_truck_company_def() {
        assert_eq!(def_path("westernstar_49x_s72"), "def/vehicle/truck_company/westernstar_49x_s72.sii");
        assert_eq!(def_path("\"heavy/westernstar_49x_s72\""), "def/vehicle/truck_company/heavy/westernstar_49x_s72.sii");
    }

    /// desktop-jobs-complete.md R25 (economy B 2.2 step 5): the def's truck folder and its accessories in file order.
    #[test]
    fn a_company_def_gives_the_truck_folder_and_parts() {
        let text = "SiiNunit\n{\nvehicle : c.truck {\n accessories[]: .c.chassis\n}\n\
            vehicle_accessory : .c.data {\n data_path: \"/def/vehicle/truck/peterbilt.579/data.sii\"\n}\n\
            vehicle_accessory : .c.chassis {\n data_path: \"/def/vehicle/truck/peterbilt.579/chassis/6x4.sii\"\n}\n\
            vehicle_engine_accessory : .c.engine {\n data_path: \"/def/vehicle/truck/peterbilt.579/engine/mx13_455.sii\"\n}\n\
            vehicle_accessory : .c.tr {\n data_path: \"/def/vehicle/truck/peterbilt.579/transmission/18_speed.sii\"\n}\n}\n";
        let p = preset_of(&parse(text)).expect("a truck");
        assert_eq!(p.truck, "peterbilt.579");
        assert_eq!(p.part("chassis"), Some("6x4"));
        assert_eq!(p.part("engine"), Some("mx13_455"));
        assert_eq!(p.part("transmission"), Some("18_speed"));
        assert_eq!(p.first.len(), 3, "data.sii is not an accessory to load");
    }

    #[test]
    fn a_def_without_a_truck_is_refused() {
        assert_eq!(preset_of(&parse("SiiNunit\n{\nvehicle : c.truck {\n}\n}\n")), None);
    }
}
