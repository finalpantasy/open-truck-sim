//! The truck configuration of a recording: read from the stock save (accessory data paths), the game's definition
//! files (engine, transmission, chassis) and the running game (state, `g_trans` cvar). Our side's configuration is
//! worked out the way `ots play` picks its parts, and the two are compared so a mismatch is printed, never hidden.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use wts_drive::{TruckChoice, TruckSpec};
use wts_formats::vfs::Vfs;
use wts_save::{bsii, container, text};

pub const GAME_DIR: &str = "F:/Steam/steamapps/common/American Truck Simulator";

/// A save unit: kind, id, `key: value` lines (array lines keep their `key[n]` name).
pub struct SaveUnit {
    pub kind: String,
    pub id: String,
    pub kv: Vec<(String, String)>,
}

impl SaveUnit {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.kv.iter().find(|(a, _)| a == k).map(|(_, v)| v.trim().trim_matches('"'))
    }
    pub fn array(&self, k: &str) -> Vec<&str> {
        self.kv.iter().filter(|(a, _)| a.split_once('[').is_some_and(|(n, _)| n == k)).map(|(_, v)| v.trim().trim_matches('"')).collect()
    }
}

/// A save file (ScsC, BSII or text) as game text.
pub fn save_text(path: &Path) -> Result<String> {
    let raw = std::fs::read(path).with_context(|| path.display().to_string())?;
    let d = container::decode(&raw).map_err(|e| anyhow::anyhow!("{}: {e:?}", path.display()))?;
    Ok(if d.bytes.starts_with(b"BSII") {
        let doc = bsii::Document::parse(&d.bytes).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        text::to_text(&doc)
    } else {
        String::from_utf8_lossy(&d.bytes).into_owned()
    })
}

pub fn units_of(text: &str) -> Vec<SaveUnit> {
    let mut out: Vec<SaveUnit> = vec![];
    let mut cur: Option<SaveUnit> = None;
    for l in text.lines() {
        let t = l.trim();
        if let Some(u) = cur.as_mut() {
            if t == "}" {
                out.extend(cur.take());
            } else if let Some((k, v)) = t.split_once(':') {
                u.kv.push((k.trim().to_string(), v.trim().to_string()));
            }
        } else if let Some(head) = t.strip_suffix('{')
            && let Some((kind, id)) = head.split_once(" : ")
        {
            cur = Some(SaveUnit { kind: kind.trim().to_string(), id: id.trim().to_string(), kv: vec![] });
        }
    }
    out
}

/// The player's truck in a save: (truck folder, chassis, engine, transmission file stems, every accessory path).
pub fn save_truck(text: &str) -> Result<(String, String, String, String, Vec<String>)> {
    let units = units_of(text);
    let player = units.iter().find(|u| u.kind == "player").context("no player unit")?;
    let ids: Vec<&str> = ["my_truck", "assigned_truck"].iter().filter_map(|k| player.get(k)).filter(|v| *v != "null").collect();
    let mut veh = ids.iter().find_map(|id| units.iter().find(|u| u.kind == "vehicle" && u.id == *id));
    // A quick job's truck is not listed under the player: the first vehicle with truck accessories.
    if veh.is_none() {
        veh = units.iter().find(|u| u.kind == "vehicle" && u.array("accessories").iter().any(|a| units.iter().any(|x| x.id == *a && x.get("data_path").is_some_and(|p| p.contains("/def/vehicle/truck/")))));
    }
    let veh = veh.context("no truck vehicle in the save")?;
    let paths: Vec<String> = veh.array("accessories").iter().filter_map(|a| units.iter().find(|x| x.id == *a)).filter_map(|x| x.get("data_path")).map(str::to_string).collect();
    let data = paths.iter().find(|p| p.ends_with("/data.sii")).context("no truck data.sii accessory")?;
    let folder = data.trim_start_matches("/def/vehicle/truck/").trim_end_matches("/data.sii").to_string();
    let part = |slot: &str| paths.iter().find_map(|p| p.rsplit_once(&format!("/{slot}/")).map(|(_, f)| f.trim_end_matches(".sii").to_string())).unwrap_or_default();
    Ok((folder, part("chassis"), part("engine"), part("transmission"), paths))
}

/// Powertrain numbers of a truck from the game's definition files.
pub fn spec_json(vfs: &Vfs, truck: &str, chassis: Option<&str>, engine: Option<&str>, trans: Option<&str>) -> Result<Value> {
    let s = TruckSpec::load(vfs, &TruckChoice { truck, chassis, engine, transmission: trans })?;
    let wheel_r = s.axles.iter().map(|a| a.radius).fold(0.0, f32::max);
    Ok(json!({
        "truck": s.truck, "chassis": s.chassis, "kerb_kg": s.mass_kg, "wheel_radius_m": wheel_r, "axles": s.axles.len(),
        "engine": { "name": s.engine.name, "torque_nm": s.engine.torque_nm, "rpm_idle": s.engine.rpm_idle, "rpm_limit": s.engine.rpm_limit, "volume_l": s.engine.volume },
        "transmission": { "name": s.gearbox.name, "forward": s.gearbox.forward, "reverse": s.gearbox.reverse, "differential_ratio": s.gearbox.final_drive, "retarder_steps": s.gearbox.retarder, "shift_time": s.gearbox.shift_time },
    }))
}


/// The header of a stock recording. `state` is the game's `state` JSON, `cvars` the values read back from the log.
pub fn stock_header(game_sii: &Path, state: &Value, cvars: &[(String, String)], extra: Value) -> Result<Value> {
    let text = save_text(game_sii)?;
    let (folder, chassis, engine, trans, _paths) = save_truck(&text)?;
    let vfs = Vfs::open(Path::new(GAME_DIR))?;
    let def = spec_json(&vfs, &folder, Some(&chassis), Some(&engine), Some(&trans))?;
    let job = |k: &str| state.get("job").and_then(Value::as_array).and_then(|a| a.iter().find(|p| p.get(0).and_then(Value::as_str) == Some(k))).and_then(|p| p.get(1)).and_then(Value::as_str).map(str::to_string);
    let tr = |k: &str| state.get("trailer").and_then(Value::as_array).and_then(|a| a.iter().find(|p| p.get(0).and_then(Value::as_str) == Some(k))).and_then(|p| p.get(1)).and_then(Value::as_str).map(str::to_string);
    let coupled = state.get("trailer_connected").and_then(Value::as_bool).unwrap_or(false);
    let mut v = json!({
        "brand": state.pointer("/truck/brand"), "model": state.pointer("/truck/name"),
        "truck_def": folder, "chassis": chassis, "engine": engine, "transmission": trans, "def": def,
        "trailer": if coupled { json!({ "id": tr("id"), "cargo_kg": job("cargo.mass").and_then(|m| m.parse::<f64>().ok()), "cargo": job("cargo.id"), "wheel_radius_m": tr("wheel.radius[0]") }) } else { Value::Null },
        "trailer_coupled": coupled,
        "cvars": cvars.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<_, _>>(),
    });
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    Ok(v)
}

/// What `ots play --profile P --save-slot S` loads for that save's truck (the part choice of play.rs: the default part names, else the truck's own fallbacks).
pub fn ours_config(stock: &Value) -> Result<Value> {
    let vfs = Vfs::open(Path::new(GAME_DIR))?;
    let folder = stock["truck_def"].as_str().context("no truck_def")?;
    let v = match spec_json(&vfs, folder, Some("6x4_mid"), Some("isx15_550"), Some("18_speed_retarder")) {
        Ok(v) => v,
        Err(_) => spec_json(&vfs, folder, None, None, None)?,
    };
    Ok(v)
}

/// Differences between the stock and our configuration, one line each. Empty = same truck, engine, transmission.
/// Compared by the numbers both sides read from the same definition files (a part's file name differs from its unit name).
pub fn mismatches(stock: &Value, ours: &Value) -> Vec<String> {
    let mut out = vec![];
    let d = &stock["def"];
    let f = |v: &Value, p: &str| v.pointer(p).and_then(Value::as_f64).unwrap_or(f64::NAN);
    let name = |v: &Value, p: &str| v.pointer(p).and_then(Value::as_str).unwrap_or("?").to_string();
    let differs = |p: &str| (f(d, p) - f(ours, p)).abs() > 1e-3 * f(d, p).abs().max(1.0);
    if differs("/axles") || differs("/kerb_kg") || differs("/wheel_radius_m") {
        out.push(format!("chassis: stock {} ({} axles, {:.0} kg, wheel r {:.3} m), ours {} ({} axles, {:.0} kg, r {:.3} m)", stock["chassis"].as_str().unwrap_or("?"), f(d, "/axles"), f(d, "/kerb_kg"), f(d, "/wheel_radius_m"), name(ours, "/chassis"), f(ours, "/axles"), f(ours, "/kerb_kg"), f(ours, "/wheel_radius_m")));
    }
    if ["/engine/torque_nm", "/engine/rpm_idle", "/engine/rpm_limit", "/engine/volume_l"].iter().any(|p| differs(p)) {
        out.push(format!("engine: stock {} ({} N m, {}-{} rpm), ours {} ({} N m, {}-{} rpm)", stock["engine"].as_str().unwrap_or("?"), f(d, "/engine/torque_nm"), f(d, "/engine/rpm_idle"), f(d, "/engine/rpm_limit"), name(ours, "/engine/name"), f(ours, "/engine/torque_nm"), f(ours, "/engine/rpm_idle"), f(ours, "/engine/rpm_limit")));
    }
    let (sf, of) = (d.pointer("/transmission/forward").and_then(Value::as_array), ours.pointer("/transmission/forward").and_then(Value::as_array));
    let ratios_differ = sf.map(Vec::len) != of.map(Vec::len) || sf.zip(of).is_some_and(|(a, b)| a.iter().zip(b).any(|(x, y)| (x.as_f64().unwrap_or(0.0) - y.as_f64().unwrap_or(0.0)).abs() > 1e-3));
    if ratios_differ || differs("/transmission/differential_ratio") || differs("/transmission/retarder_steps") {
        out.push(format!("transmission: stock {} ({} gears, diff {:.2}, retarder {}), ours {} ({} gears, diff {:.2}, retarder {})", stock["transmission"].as_str().unwrap_or("?"), sf.map_or(0, Vec::len), f(d, "/transmission/differential_ratio"), f(d, "/transmission/retarder_steps"), name(ours, "/transmission/name"), of.map_or(0, Vec::len), f(ours, "/transmission/differential_ratio"), f(ours, "/transmission/retarder_steps")));
    }
    let mode = stock.pointer("/cvars/g_trans").and_then(Value::as_str).unwrap_or("?");
    if !matches!(mode, "0" | "3") {
        out.push(format!("transmission mode g_trans {mode} ({}): our sim has only an automatic gearbox and is driven as automatic", mode_name(mode)));
    }
    if let Some(n) = stock["events"].as_array().map(Vec::len).filter(|n| *n > 0) {
        out.push(format!("{n} stock gear presses are not replayed (no manual gearbox in our sim)"));
    }
    out
}

pub fn mode_name(m: &str) -> &'static str {
    match m {
        "0" => "simple automatic",
        "1" => "sequential",
        "2" => "H-shifter",
        "3" => "real automatic",
        _ => "unknown",
    }
}

/// Swaps accessory data paths of the truck in a save (`engine`, `transmission`) and writes the ScsC file back.
pub fn variant(game_sii: &Path, out: &Path, swaps: &[(String, String)]) -> Result<()> {
    let raw = std::fs::read(game_sii)?;
    let d = container::decode(&raw).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut t = save_text(game_sii)?;
    let (folder, ..) = save_truck(&t)?;
    for (slot, to) in swaps {
        let units = units_of(&t);
        let (_, _, _, _, paths) = save_truck(&t)?;
        let old = paths.iter().find(|p| p.contains(&format!("/{slot}/"))).with_context(|| format!("no {slot} accessory"))?.clone();
        let new = format!("/def/vehicle/truck/{folder}/{slot}/{to}.sii");
        if !t.contains(&old) {
            bail!("{old} not in the text ({} units)", units.len());
        }
        t = t.replace(&old, &new);
    }
    let header = d.scsc_header.context("the save is not a ScsC file")?;
    std::fs::write(out, container::encode_scsc(t.as_bytes(), &header, 6))?;
    Ok(())
}

/// `parts TRUCK`: every engine and transmission file of a truck with its gear count, retarder and ratios (to choose variants).
pub fn parts(truck: &str) -> Result<()> {
    let vfs = Vfs::open(Path::new(GAME_DIR))?;
    let base = format!("def/vehicle/truck/{truck}");
    let (e, _) = vfs.list(&format!("{base}/engine"));
    let (t, _) = vfs.list(&format!("{base}/transmission"));
    for en in e.iter().filter(|f| f.ends_with(".sii")) {
        for tr in t.iter().filter(|f| f.ends_with(".sii")).take(1) {
            if let Ok(v) = spec_json(&vfs, truck, None, Some(en.trim_end_matches(".sii")), Some(tr.trim_end_matches(".sii"))) {
                println!("engine {} torque {} rpm {}..{}", en, v["engine"]["torque_nm"], v["engine"]["rpm_idle"], v["engine"]["rpm_limit"]);
            }
        }
    }
    for tr in t.iter().filter(|f| f.ends_with(".sii")) {
        if let Ok(v) = spec_json(&vfs, truck, None, None, Some(tr.trim_end_matches(".sii"))) {
            println!("transmission {} forward {} retarder {} diff {}", tr, v["transmission"]["forward"].as_array().map_or(0, Vec::len), v["transmission"]["retarder_steps"], v["transmission"]["differential_ratio"]);
        }
    }
    Ok(())
}
