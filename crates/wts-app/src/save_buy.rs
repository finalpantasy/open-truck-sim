//! Dealer vehicles built from stock offer files, for [`wts_save::game::GameSave::buy_first_truck`] and
//! [`wts_save::game::GameSave::buy_trailer`]. Spec: `save-dealer.md` 1 (steps 1, 2), 4 (the new
//! truck's fields), 5 (plates), 8 (trailers); `truck-dealer.md` 2.2 (price, level). Trailer fields
//! measured from a stock Dry Van 28 purchase (2026-12-08).

use anyhow::{bail, Context, Result};
use wts_formats::vfs::Vfs;
use wts_save::game::{read_units, TextUnit, TruckWear};

use super::{dealer_plate, def_unit, field, read_text, trailer_def_unit, wheel_count};

/// A stock truck offer, ready to buy.
#[derive(Clone, Debug)]
pub struct DealerTruck {
    /// The `vehicle` first, then its accessories in the offer's `accessories[]` order.
    pub units: Vec<TextUnit>,
    /// Sum of the accessories' `price` (truck-dealer.md 2.2).
    pub price: i64,
    /// The largest accessory `unlock`: the level the Purchase button needs.
    pub level: u32,
    /// `vehicle.<brand>.<model>` for `game_progress.owned_trucks`.
    pub owned: String,
}

/// A stock trailer offer, ready to buy.
#[derive(Clone, Debug)]
pub struct DealerTrailer {
    /// The `trailer` first, then its accessories in the offer's order; `trailer_definition` names
    /// `def`.
    pub units: Vec<TextUnit>,
    /// The player's copy of the trailer definition.
    pub def: TextUnit,
    pub price: i64,
    pub level: u32,
}

/// The offer's `root_kind` unit and its accessories in its `accessories[]` order (not the file's
/// unit order).
fn offer(vfs: &Vfs, path: &str, root_kind: &str) -> Result<Vec<TextUnit>> {
    let all = read_units(&read_text(vfs, path)?).map_err(anyhow::Error::msg).with_context(|| path.to_string())?;
    let Some(root) = all.iter().find(|u| u.kind == root_kind) else { bail!("{path}: no {root_kind} unit") };
    let mut units = vec![root.clone()];
    for name in root.get("accessories").unwrap_or_default() {
        let name = name.trim();
        let Some(a) = all.iter().find(|u| u.name == name) else { bail!("{path}: accessory {name} has no unit") };
        units.push(a.clone());
    }
    Ok(units)
}

/// truck-dealer-complete.md 4.1, 7, R23: one accessory unit per offer part, list price and required level.
/// Section 4 for every accessory: `refund` 0, white part colours, the paint job's masks and the paint
/// def's colours over the offer's (the trailer offer's own base colour loses to its def's locked one;
/// colours neither has are left to the save's defaults). Returns the summed price and the level.
fn parts(vfs: &Vfs, path: &str, accessories: &mut [TextUnit]) -> Result<(i64, u32)> {
    let (mut price, mut level) = (0i64, 0u32);
    for acc in accessories {
        let Some(def) = def_unit(vfs, acc) else { bail!("{path}: {} has no readable def", field(acc, "data_path").unwrap_or("?")) };
        // Missing `price` or `unlock` count as 0 (the addon parts carry neither). No stock part has a
        // `slot_hookup` sub-item (truck-dealer.md 2.2), so none is added.
        price += field(&def, "price").and_then(|p| p.parse::<i64>().ok()).unwrap_or(0);
        level = level.max(field(&def, "unlock").and_then(|p| p.parse().ok()).unwrap_or(0));
        acc.set("refund", "0");
        match acc.kind.as_str() {
            "vehicle_paint_job_accessory" => {
                acc.set("mask_r_color", "(1, 0, 0)");
                acc.set("mask_g_color", "(0, 1, 0)");
                acc.set("mask_b_color", "(0, 0, 1)");
                for k in ["flake_color", "flip_color", "base_color"] {
                    if let Some(v) = def.get(k).and_then(|v| v.first()) {
                        acc.set(k, v.trim());
                    }
                }
            }
            "vehicle_wheel_accessory" | "vehicle_addon_accessory" => acc.set("paint_color", "(1, 1, 1)"),
            _ => {}
        }
    }
    Ok((price, level))
}

/// truck-dealer-complete.md 7, R23 (the vehicle unit of a purchase).
/// Builds offer `<brand>/<offer>` as a new truck plated in `city` (the garage's city token, as in
/// `city.<token>`). `taken` says whether a plate text is already used.
pub fn dealer_truck(vfs: &Vfs, brand: &str, offer_name: &str, city: &str, taken: impl Fn(&str) -> bool) -> Result<DealerTruck> {
    let path = format!("def/vehicle/truck_dealer/{brand}/{offer_name}.sii");
    let mut units = offer(vfs, &path, "vehicle")?;
    let (price, level) = parts(vfs, &path, &mut units[1..])?;
    // `/def/vehicle/truck/<brand>.<model>/data.sii` names the model.
    let owned = units[1..]
        .iter()
        .filter_map(|a| field(a, "data_path"))
        .find_map(|p| p.trim_start_matches('/').strip_prefix("def/vehicle/truck/")?.strip_suffix("/data.sii").map(|m| format!("vehicle.{m}")));
    let Some(owned) = owned else { bail!("{path}: no truck data accessory") };

    let wheels = wheel_count(vfs, &units);
    let Some(plate) = dealer_plate(vfs, city, "truck", taken) else { bail!("no truck plate data for city {city}") };
    let v = &mut units[0];
    TruckWear::NEW.apply(v);
    v.set("rheostat_factor", "0.75");
    v.set_arr("user_mirror_rot", vec!["(1; 0, 0, 0)".into(); 9]);
    v.set("license_plate", format!("\"{plate}\""));
    v.set("license_plate_type", "truck");
    v.set_arr("wheels_wear", vec!["0".into(); wheels]);
    v.set_arr("wheels_wear_unfixable", vec!["0".into(); wheels]);
    Ok(DealerTruck { units, price, level, owned })
}

/// Builds trailer offer `<brand>/<offer>` (`def/vehicle/trailer_dealer/`) plated in `city`, the
/// chosen garage's city. Chains (`slave_trailer`) are refused: none was measured.
pub fn dealer_trailer(vfs: &Vfs, brand: &str, offer_name: &str, city: &str, taken: impl Fn(&str) -> bool) -> Result<DealerTrailer> {
    let path = format!("def/vehicle/trailer_dealer/{brand}/{offer_name}.sii");
    let mut units = offer(vfs, &path, "trailer")?;
    if units[0].get("slave_trailer").and_then(|v| v.first()).is_some_and(|s| !matches!(s.trim(), "" | "null")) {
        bail!("{path}: a trailer chain (slave_trailer); not built yet");
    }
    let (price, level) = parts(vfs, &path, &mut units[1..])?;

    // The player's copy of the def: its fields, `trailer: ""`, `source_name` = the def's name.
    let Some(def_name) = field(&units[0], "trailer_definition").map(str::to_string) else { bail!("{path}: no trailer_definition") };
    let mut def = trailer_def_unit(vfs, &def_name)?;
    def.name = "trailer_def.new".into();
    def.set("trailer", "\"\"");
    def.set("source_name", format!("\"{def_name}\""));

    let Some(plate) = dealer_plate(vfs, city, "trailer", taken) else { bail!("no trailer plate data for city {city}") };
    let t = &mut units[0];
    t.set("trailer_definition", def.name.clone());
    t.set("license_plate", format!("\"{plate}\""));
    t.set("license_plate_type", "trailer");
    // Measured: an owned trailer from the dealer has no wheel wear entries.
    t.set_arr("wheels_wear", vec![]);
    t.set_arr("wheels_wear_unfixable", vec![]);
    Ok(DealerTrailer { units, def, price, level })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use wts_save::bsii::Value;
    use wts_save::game::{unit_tree, Placement, Purchase};
    use wts_save::profile::load_game_file;

    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

    /// The measured purchase (save-dealer.md 0): offer `volvo_vnl2018_300` at a Steamboat Springs HQ,
    /// built from the install and bought into the pre-purchase save, gives stock's truck unit for unit.
    #[test]
    fn vnl2018_offer_matches_the_stock_purchase() {
        let Ok(dir) = std::env::var("OTS_TEST_BUY") else { return };
        let Ok(vfs) = Vfs::open(Path::new(GAME)) else { return };
        let dir = Path::new(&dir);
        let post = load_game_file(&dir.join("post.sii")).unwrap();
        let mut g = load_game_file(&dir.join("pre.sii")).unwrap();
        g.set_money(131_500).unwrap();

        let t = dealer_truck(&vfs, "volvo", "volvo_vnl2018_300", "steamboat_sp", |_| false).unwrap();
        assert_eq!(t.price, 126_705, "truck-dealer.md 2.2 measured debit");
        assert_eq!(t.level, 0);
        assert_eq!(t.owned, "vehicle.volvo.vnl2018");
        assert_eq!(t.units.len(), 42);
        // Section 5: a Colorado truck plate, `<color value=FF0601A2>` + 3 letters + 2 digits... as
        // the template draws; the text itself depends on the generator state.
        let plate = t.units[0].get("license_plate").unwrap()[0].clone();
        assert!(plate.starts_with("\"<color value=FF0601A2>") && plate.ends_with("|colorado\""), "{plate}");

        let pp = post.first("player").unwrap();
        let mine = post.block_of(&post.ids(pp, "my_vehicles").unwrap()[0]).unwrap();
        let Value::Place(sp) = post.get(mine, "stored_vehicle_placement").unwrap().clone() else { panic!() };
        let f = |i: usize| f32::from_bits(sp[i]);
        let spawn = Placement { pos: [f(0) as f64, f(1) as f64, f(2) as f64], rot: [f(3), f(4), f(5), f(6)] };
        let id = g
            .buy_first_truck(&Purchase { truck: t.units, price: t.price, garage: "garage.steamboat_sp".into(), city: "city.steamboat_sp".into(), spawn, owned: t.owned })
            .unwrap();
        let money = |s: &wts_save::game::GameSave| s.int(s.bank().unwrap(), "money_account").unwrap();
        assert_eq!(money(&g), 4_795);
        // For the in-game check: the bought save as a text game.sii.
        if let Ok(out) = std::env::var("OTS_BUY_OUT") {
            std::fs::write(out, wts_save::text::to_text(&g.doc)).unwrap();
        }

        let tree = |s: &wts_save::game::GameSave, id: &str| unit_tree(&read_units(&wts_save::text::to_text(&s.doc)).unwrap(), id).unwrap();
        let ours = tree(&g, &id.to_string());
        let stock = tree(&post, &post.ids(pp, "trucks").unwrap()[0].to_string());
        assert_eq!(ours.len(), stock.len());
        // Ids differ; the plate text is drawn; `*_float_part` is a tiny float stock leaves (section 4
        // says write 0).
        let skip = ["accessories", "license_plate", "odometer_float_part", "integrity_odometer_float_part"];
        for (a, b) in ours.iter().zip(&stock) {
            assert_eq!(a.kind, b.kind);
            let keep = |u: &TextUnit| u.fields.iter().filter(|f| !skip.contains(&f.0.as_str())).cloned().collect::<Vec<_>>();
            assert_eq!(keep(a), keep(b), "{} {:?}", a.kind, a.get("data_path"));
        }
    }

    /// The measured trailer purchase (save-dealer.md 8): offer `scs_dryvan_28` at the Steamboat
    /// Springs HQ, built from the install and bought into the pre save, gives stock's trailer.
    #[test]
    fn dryvan_offer_matches_the_stock_purchase() {
        let Ok(dir) = std::env::var("OTS_TRAILER_BUY") else { return };
        let Ok(vfs) = Vfs::open(Path::new(GAME)) else { return };
        let dir = Path::new(&dir);
        let post = load_game_file(&dir.join("post.sii")).unwrap();
        let mut g = load_game_file(&dir.join("pre.sii")).unwrap();

        let t = dealer_trailer(&vfs, "scs", "scs_dryvan_28", "steamboat_sp", |_| false).unwrap();
        assert_eq!(t.price, 41_380, "measured debit");
        assert_eq!(t.units.len(), 15, "trailer + 14 accessories");
        let plate = t.units[0].get("license_plate").unwrap()[0].clone();
        assert!(plate.ends_with("|colorado\""), "{plate}");

        let before = g.int(g.bank().unwrap(), "money_account").unwrap();
        let id = g
            .buy_trailer(&wts_save::game::TrailerPurchase { trailer: t.units, def: t.def, price: t.price, garage: "garage.steamboat_sp".into() })
            .unwrap();
        assert_eq!(before - g.int(g.bank().unwrap(), "money_account").unwrap(), 41_380);
        if let Ok(out) = std::env::var("OTS_TRAILER_OUT") {
            std::fs::write(out, wts_save::text::to_text(&g.doc)).unwrap();
        }

        let tree = |s: &wts_save::game::GameSave, id: &str| unit_tree(&read_units(&wts_save::text::to_text(&s.doc)).unwrap(), id).unwrap();
        let pp = post.first("player").unwrap();
        let ours = tree(&g, &id.to_string());
        let stock = tree(&post, &post.ids(pp, "trailers").unwrap().last().unwrap().to_string());
        assert_eq!(ours.len(), stock.len());
        let skip = ["accessories", "license_plate", "trailer_definition"];
        for (a, b) in ours.iter().zip(&stock) {
            assert_eq!(a.kind, b.kind);
            let keep = |u: &TextUnit| u.fields.iter().filter(|f| !skip.contains(&f.0.as_str())).cloned().collect::<Vec<_>>();
            assert_eq!(keep(a), keep(b), "{} {:?}", a.kind, a.get("data_path"));
        }
        // The def copy, compared to stock's newest one.
        let defs = |s: &wts_save::game::GameSave| s.ids(s.first("player").unwrap(), "trailer_defs").unwrap();
        let ours_def = tree(&g, &defs(&g).last().unwrap().to_string());
        let stock_def = tree(&post, &defs(&post).last().unwrap().to_string());
        assert_eq!(ours_def[0].fields, stock_def[0].fields);
    }

    /// A dealer trailer in use (save-dealer.md 8b) loads cargo through its def copy (12.5).
    #[test]
    fn used_dealer_trailer_takes_a_load() {
        let Ok(dir) = std::env::var("OTS_TRAILER_ASSIGN") else { return };
        let Ok(vfs) = Vfs::open(Path::new(GAME)) else { return };
        let g = load_game_file(&Path::new(&dir).join("assigned.sii")).unwrap();
        let loads = super::super::pickup_loads(&vfs, &g, "cargo.battery", 10, 3).unwrap();
        assert_eq!(loads.len(), 1);
        assert!(loads[0].0 > 0.0, "{loads:?}");
    }
}
