//! The game's own AI vehicles, read from the player's install.
//!
//! Layout (SCS modding wiki, "Documentation/Engine/Units": `traffic_vehicle`,
//! `vehicle_accessory`, `vehicle_wheel_accessory`, `accessory_chassis_data`,
//! `accessory_wheel_data`): the `def/vehicle/traffic_storage_*.sii` files
//! include one `.sui` per vehicle. A `traffic_vehicle` lists accessories by
//! unit name; a `vehicle_accessory` points at the chassis definition (model,
//! variant, look), a `vehicle_wheel_accessory` at a wheel definition (model)
//! with an `offset`: the first rear wheel pair it is used from.

use wts_formats::defs::units;
use wts_formats::vfs::Vfs;

use crate::params::TypeDefaults;

#[derive(Clone, Debug)]
pub struct VehicleDef {
    /// `traffic.accord` gives `accord`.
    pub name: String,
    pub truck: bool,
    pub chassis: String,
    pub variant: String,
    pub look: String,
    pub front_wheel: Option<String>,
    /// (first rear axle it is used from, model), sorted by axle.
    pub rear_wheels: Vec<(usize, String)>,
    /// `color[]`: the paint colours the game picks from.
    pub colors: Vec<[f32; 3]>,
    /// `max_speed`, km/h (the type default when the file leaves it unset).
    pub max_speed_kph: f32,
    /// `vehicle_mass`, kg.
    pub mass: f32,
    /// `engine_power` (about hp; 700 W per unit in the mover).
    pub engine_power: f32,
    /// `deceleration_limit`, m/s2.
    pub deceleration_limit: f32,
    /// `safe_distance`, m: room followers keep behind it.
    pub safe_distance: f32,
    /// It lists `trailer_chains[]`: it spawns pulling trailers.
    pub trailer: bool,
    /// `displacement_limit`, m; -1 when the file leaves it out (spec 18.14.2).
    pub displacement_limit: f32,
    /// `virtual_rear_wheels_offset`, m (0 when left out): added to the steer drag length (27.84w item 1).
    pub virtual_rear_wheels_offset: f32,
}

/// A mover field the file sets: unset is <= 0, or negative where 0 is a value (`safe_distance`).
fn num(v: Option<&str>, zero_is_set: bool) -> Option<f32> {
    v.and_then(|s| s.trim().parse::<f32>().ok()).filter(|x| if zero_is_set { *x >= 0.0 } else { *x > 0.0 })
}

fn clean(v: &str) -> String {
    v.trim().trim_matches('"').trim_start_matches('/').to_string()
}

/// Every vehicle of one storage file that has a chassis model.
pub fn load(vfs: &Vfs, storage: &str, truck: bool) -> Vec<VehicleDef> {
    let all = units(vfs, storage);
    // The car and truck types leave every mover field unset: their speed-class defaults apply.
    let d = if truck { TypeDefaults::TRUCK } else { TypeDefaults::OTHER };
    let global = car_colors(vfs);
    let mut out = Vec::new();
    for v in all.iter().filter(|u| u.kind == "traffic_vehicle") {
        let mut def = VehicleDef { name: v.short_name().to_string(), truck, chassis: String::new(), variant: "default".into(), look: "default".into(), front_wheel: None, rear_wheels: Vec::new(), colors: Vec::new(), max_speed_kph: num(v.get("max_speed"), false).unwrap_or(d.max_speed * 3.6), mass: num(v.get("vehicle_mass"), false).unwrap_or(d.mass), engine_power: num(v.get("engine_power"), false).unwrap_or(d.engine_power), deceleration_limit: num(v.get("deceleration_limit"), false).unwrap_or(d.deceleration_limit), safe_distance: num(v.get("safe_distance"), true).unwrap_or(d.safe_distance), trailer: v.all("trailer_chains").next().is_some(), virtual_rear_wheels_offset: v.get("virtual_rear_wheels_offset").and_then(|x| x.split('#').next()?.trim().parse().ok()).unwrap_or(0.0), displacement_limit: v.get("displacement_limit").and_then(|x| x.split('#').next()?.trim().parse().ok()).unwrap_or(-1.0) };
        for c in v.all("color") {
            let f: Vec<f32> = c.trim().trim_start_matches('(').trim_end_matches(')').split(',').filter_map(|x| x.trim().parse().ok()).collect();
            if f.len() == 3 {
                def.colors.push([f[0], f[1], f[2]]);
            }
        }
        if def.colors.is_empty() {
            def.colors = global.clone(); // spec 19.1: an empty color[] takes the global list
        }
        for name in v.all("accessories") {
            let name = name.trim();
            let Some(acc) = all.iter().find(|u| u.name == name) else { continue };
            let Some(path) = acc.get("data_path").map(clean) else { continue };
            let Some(data) = units(vfs, &path).into_iter().find(|u| u.kind.starts_with("accessory_")) else { continue };
            let Some(model) = data.get("model").map(clean).filter(|m| !m.is_empty()) else { continue };
            match (acc.kind.as_str(), data.kind.as_str()) {
                ("vehicle_accessory", "accessory_chassis_data") => {
                    def.chassis = model;
                    def.variant = data.get("variant").map_or("default".into(), clean);
                    def.look = data.get("look").map_or("default".into(), clean);
                }
                ("vehicle_wheel_accessory", _) => {
                    let offset = acc.get("offset").and_then(|o| o.trim().parse::<usize>().ok()).unwrap_or(0);
                    // Front or rear by the accessory's own name (`.accord.fwheel`, `.kw_t680_a.rwheel2`).
                    if name.rsplit('.').next().is_some_and(|n| n.starts_with('f')) {
                        def.front_wheel = Some(model);
                    } else {
                        def.rear_wheels.push((offset / 2, model));
                    }
                }
                _ => {}
            }
        }
        def.rear_wheels.sort();
        if !def.chassis.is_empty() {
            out.push(def);
        }
    }
    out
}

/// The `stop` rule's two numbers from `def/world/traffic_rules.sii`: seconds
/// to stand, and the speed in m/s that counts as standing.
pub fn stop_rule_params(vfs: &Vfs) -> Option<(f32, f32)> {
    let rule = units(vfs, "def/world/traffic_rules.sii").into_iter().find(|u| u.kind == "traffic_rule_data" && u.short_name() == "stop")?;
    let mut n = rule.all("num_params").filter_map(|v| v.trim().parse::<f32>().ok());
    Some((n.next()?, n.next()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_mover_fields_follow_the_spec() {
        assert_eq!(num(None, false), None);
        assert_eq!(num(Some("0"), false), None, "0 engine_power is unset");
        assert_eq!(num(Some("0"), true), Some(0.0), "0 safe_distance is a value");
        assert_eq!(num(Some("-1"), true), None);
        assert_eq!(num(Some(" 336 "), false), Some(336.0));
        assert_eq!(TypeDefaults::OTHER.engine_power, 70.0);
        assert_eq!((TypeDefaults::TRUCK.deceleration_limit, TypeDefaults::OTHER.deceleration_limit), (7.0, 9.0));
    }

    /// Reads the player's install (skips when it is not there): 20 global colours, and a vehicle with an empty `color[]` gets them.
    #[test]
    fn empty_color_array_takes_the_global_list_tq5() {
        let game = std::path::PathBuf::from(std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into()));
        let Ok(vfs) = Vfs::open(&game) else { return };
        let global = car_colors(&vfs);
        assert!(global.len() >= 2, "def/car_colors.sii gave {} colours", global.len());
        let cars = load(&vfs, "def/vehicle/traffic_storage_car.sii", false);
        assert!(!cars.is_empty() && cars.iter().all(|c| !c.colors.is_empty()), "a car kept an empty colour list");
        let distinct: std::collections::HashSet<[u32; 3]> = cars.iter().flat_map(|c| c.colors.iter().map(|x| x.map(f32::to_bits))).collect();
        assert!(distinct.len() > 5, "only {} distinct colours", distinct.len());
    }

}

/// The global paint list `/def/car_colors.sii` (traffic.md TQ-5, spec 19.1 [code]+[data]: the program names the file; stock 1.62.2 holds 20 `color[]`
/// entries). A `traffic_vehicle` with an empty `color[]` takes index round((n - 1) r) of it. Empty when the file is missing.
pub fn car_colors(vfs: &Vfs) -> Vec<[f32; 3]> {
    let Some(u) = units(vfs, "def/car_colors.sii").into_iter().find(|u| u.all("color").next().is_some()) else { return Vec::new() };
    u.all("color").filter_map(|c| match crate::signals::floats(c)[..] { [r, g, b] => Some([r, g, b]), _ => None }).collect()
}

/// The paint entry a vehicle takes from a `color[]` list of `n` entries: `round((n - 1) r)` for the vehicle's number `r` in [0, 1)
/// (spec 18.9 [code]; `r` is a 23-bit uniform draw of the vehicle's own generator), so the first and last entries get half the weight.
pub fn paint_index(n: usize, r: f32) -> usize {
    if n == 0 { 0 } else { (((n - 1) as f32) * r.clamp(0.0, 1.0)).round() as usize }
}

/// One 23-bit uniform in [0, 1) from a xorshift state (the draw shape of spec 7.2.1 step 4; the generator itself is ours).
pub fn uniform23(state: &mut u64) -> f32 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    ((*state >> 40) & 0x7F_FFFF) as f32 / 8_388_608.0
}

#[cfg(test)]
mod paint_tests {
    use super::*;

    #[test]
    fn ends_get_half_weight() {
        let n = 20;
        let mut hist = vec![0u32; n];
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..190_000 {
            hist[paint_index(n, uniform23(&mut s))] += 1;
        }
        let mid = hist[1..n - 1].iter().sum::<u32>() as f32 / (n - 2) as f32;
        for e in [hist[0], hist[n - 1]] {
            assert!((e as f32 / mid - 0.5).abs() < 0.08, "end {e} vs middle {mid}");
        }
    }
}
