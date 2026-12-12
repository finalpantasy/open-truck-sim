//! Which trucks the install can build, and what to do with a truck the profile names but the install lacks.
//!
//! Rule (spec `truck-defs-availability`): a truck is present when `def/vehicle/truck/<name>/data.sii` opens. A save or profile can
//! name a truck whose DLC files are not installed (the folder then holds only shared `paint_job` units, or nothing); stock logs
//! `load_unit() - Failed to open file` for each of the truck's units and `Truck data is missing! Trying to use a fallback truck`
//! and keeps running. Ours does the same: say so, and keep the default truck.

use wts_drive::{TruckChoice, TruckSpec};
use wts_formats::vfs::Vfs;

/// True when the install holds the truck's definition.
pub fn installed(vfs: &Vfs, truck: &str) -> bool {
    vfs.contains(&format!("def/vehicle/truck/{truck}/data.sii"))
}

/// `wanted` when the install has it, else `default` (with a line saying why).
pub fn or_default<'a>(vfs: &Vfs, wanted: &'a str, default: &'a str) -> &'a str {
    if installed(vfs, wanted) {
        return wanted;
    }
    eprintln!("ots play: truck '{wanted}' has no data in this install (its DLC is not installed); stock logs 'Truck data is missing' and uses a fallback truck, so ots drives '{default}'");
    default
}

/// Every truck folder: `(name, result)`, result `Ok(summary)` or `Err(reason)`.
#[cfg(test)]
pub fn scan(vfs: &Vfs, jobs: &wts_jobs::Jobs) -> Vec<(String, Result<String, String>)> {
    let (_, dirs) = vfs.list("def/vehicle/truck");
    dirs.into_iter()
        .map(|name| {
            let r = if installed(vfs, &name) { check(vfs, jobs, &name) } else { Err("not installed: no data.sii (DLC absent; stock fails the same way)".to_string()) };
            (name, r)
        })
        .collect()
}

#[cfg(test)]
fn check(vfs: &Vfs, jobs: &wts_jobs::Jobs, name: &str) -> Result<String, String> {
    let spec = TruckSpec::load(vfs, &TruckChoice { truck: name, chassis: None, engine: None, transmission: None }).map_err(|e| format!("data: {e:#}"))?;
    let rest = vec![0.0f32; spec.axles.len() * 2];
    let draw = super::truck_model::load(vfs, jobs, &spec, None, &rest, &super::truck_model::Extra::default()).map_err(|e| format!("model: {e:#}"))?;
    drop(draw);
    Ok(format!("{} axles", spec.axles.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> Option<Vfs> {
        let game = std::env::var("OTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        Vfs::open(std::path::Path::new(&game)).ok()
    }

    /// Every truck the install holds loads (data and model); the ones it does not hold are named as such.
    #[test]
    fn every_installed_truck_loads() {
        let Some(vfs) = game() else { return };
        let jobs = wts_jobs::Jobs::new(2);
        let rows = scan(&vfs, &jobs);
        let (mut ok, mut absent, mut fail) = (0, 0, 0);
        for (name, r) in &rows {
            match r {
                Ok(s) => {
                    ok += 1;
                    println!("PASS {name}: {s}");
                }
                Err(e) if e.starts_with("not installed") => {
                    absent += 1;
                    println!("ABSENT {name}: {e}");
                }
                Err(e) => {
                    fail += 1;
                    println!("FAIL {name}: {e}");
                }
            }
        }
        println!("trucks: {ok} pass, {absent} absent, {fail} fail");
        assert_eq!(fail, 0);
    }

    #[test]
    fn missing_truck_falls_back() {
        let Some(vfs) = game() else { return };
        assert_eq!(or_default(&vfs, "peterbilt.362", "kenworth.w900"), "kenworth.w900");
        assert_eq!(or_default(&vfs, "peterbilt.579", "kenworth.w900"), "peterbilt.579");
    }
}
