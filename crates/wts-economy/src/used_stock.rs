//! The candidates of the used-truck stock from the player's install, and the stock written into the save at Truck Preference Yes
//! (firstjob-complete C 2.8, truck-dealer.md 2.5).
//!
//! Dealer pool: `def/vehicle/truck_dealer/<brand>/*.sii`; regular used pool: `def/vehicle/truck_used/<brand>/*.sii` (right-hand traffic,
//! ATS). Each file is one `vehicle` unit and its accessories in `accessories[]` order; the part prices and levels come from the accessory defs
//! named by `data_path`. Stored order: brand directories, then files, both sorted by name (the pool is then ordered by brand list and list price, see `order_pool`).
//! Gaps: the content-availability check (only entries whose files are missing are dropped, its body was not read), the tie order of equal list prices (unread) and the level above 3 (the config
//! table is only for level <= 3; a new career is level 0).

use wts_formats::vfs::Vfs;
use wts_save::first::{UsedOffer, UsedStock};
use wts_save::game::{read_units, TextUnit};

use crate::used::{build_at_yes, Candidate, Component, Config, Part, Rng, Stock};

/// A candidate and the units its offer copies.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The `vehicle` unit first, then its accessories in `accessories[]` order.
    pub units: Vec<TextUnit>,
    pub candidate: Candidate,
    /// One `wheels_wear` entry per wheel accessory whose def is `accessory_wheel_data` (save-dealer.md 4, like a bought truck).
    pub wheels: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Pools {
    /// The `color[]` list of `/def/car_colors.sii` (stock 20 entries, repeats kept); empty when it cannot be read.
    pub colors: Vec<String>,
    pub dealer: Vec<Entry>,
    pub used: Vec<Entry>,
}

fn field<'a>(u: &'a TextUnit, key: &str) -> Option<&'a str> {
    u.get(key).and_then(|v| v.first()).map(|s| s.trim().trim_matches('"'))
}

/// The units of a def file with its `@include` lines left out.
fn read_def(vfs: &Vfs, path: &str) -> Option<Vec<TextUnit>> {
    let text = String::from_utf8_lossy(&vfs.read(path.trim_start_matches('/')).ok()?).into_owned();
    let kept: String = text.lines().filter(|l| !l.trim_start().starts_with('@')).flat_map(|l| [l, "\n"]).collect();
    read_units(&kept).ok()
}

/// One offer file as an [`Entry`]; `None` when a part has no readable def or the truck has no data accessory.
fn entry(vfs: &Vfs, path: &str, name: &str) -> Option<(Entry, u32)> {
    let all = read_def(vfs, path)?;
    let root = all.iter().find(|u| u.kind == "vehicle")?;
    let mut units = vec![root.clone()];
    for n in root.get("accessories").unwrap_or_default() {
        units.push(all.iter().find(|u| u.name == n.trim())?.clone());
    }
    let (mut parts, mut level, mut wheels, mut list_price, mut paint_unlocked) = (Vec::new(), 0u32, 0usize, 0u64, false);
    let (mut brand, mut model) = (None, None);
    for acc in &units[1..] {
        let def = read_def(vfs, field(acc, "data_path")?)?.into_iter().next()?;
        let price = field(&def, "price").and_then(|p| p.parse::<u64>().ok()).unwrap_or(0);
        level = level.max(field(&def, "unlock").and_then(|p| p.parse().ok()).unwrap_or(0));
        let component = match def.kind.as_str() {
            "accessory_engine_data" => Component::Engine,
            "accessory_transmission_data" => Component::Transmission,
            "accessory_cabin_data" => Component::Cabin,
            "accessory_chassis_data" => Component::Chassis,
            _ if acc.kind == "vehicle_wheel_accessory" => Component::Wheels,
            _ => Component::Other,
        };
        if acc.kind == "vehicle_wheel_accessory" && def.kind == "accessory_wheel_data" {
            wheels += 1;
        }
        parts.push(Part { price, component });
        list_price += price + if acc.kind == "vehicle_addon_accessory" { hookup_price(vfs, &def) } else { 0 };
        if acc.kind == "vehicle_paint_job_accessory" {
            paint_unlocked = field(&def, "base_color_locked") == Some("false");
        }
        if brand.is_none() {
            let p = field(acc, "data_path")?.trim_start_matches('/');
            if let Some(m) = p.strip_prefix("def/vehicle/truck/").and_then(|r| r.strip_suffix("/data.sii")) {
                let (b, mo) = m.split_once('.')?;
                (brand, model) = (Some(b.to_string()), Some(mo.to_string()));
            }
        }
    }
    let template_odometer = field(root, "odometer").and_then(|o| o.parse().ok()).unwrap_or(0);
    Some((Entry { units, candidate: Candidate { name: name.to_string(), brand: brand?, model: model?, template_odometer, parts, list_price, paint_unlocked }, wheels }, level))
}

/// The `price` of every `slot_hookup` item an addon part names (truck-dealer 2.2). Stock parts name none (the field reads 0).
fn hookup_price(vfs: &Vfs, def: &TextUnit) -> u64 {
    let names: Vec<&String> = def.get("slot_hookup").unwrap_or_default().iter().filter(|n| n.trim().parse::<u64>().is_err()).collect();
    if names.is_empty() {
        return 0;
    }
    let (files, _) = vfs.list("def/vehicle/addon_hookups");
    let mut sum = 0;
    for f in files.iter().filter(|f| f.ends_with(".sui") || f.ends_with(".sii")) {
        for u in read_def(vfs, &format!("def/vehicle/addon_hookups/{f}")).unwrap_or_default() {
            if names.iter().any(|n| n.trim() == u.name) {
                sum += field(&u, "price").and_then(|p| p.parse::<u64>().ok()).unwrap_or(0);
            }
        }
    }
    sum
}

/// Candidate order of one pool (truck-dealer 2.5 step 2): brands in the brand-list order, each brand ascending by list price. Entries must
/// already be filtered by content availability. The tie order was not read (truck-dealer 2.5): the sort is stable on the current order
/// (brand directory, then file name). A brand missing from the list goes after the listed ones.
pub fn order_pool(entries: &mut [Entry]) {
    let rank = |e: &Entry| crate::used::BRAND_ORDER.iter().position(|b| *b == e.candidate.brand).unwrap_or(crate::used::BRAND_ORDER.len());
    entries.sort_by_key(|e| (rank(e), e.candidate.list_price));
}

fn pool(vfs: &Vfs, dir: &str, level: u32) -> Vec<Entry> {
    let (_, mut brands) = vfs.list(dir);
    brands.sort();
    let mut out = Vec::new();
    for b in brands {
        let (mut files, _) = vfs.list(&format!("{dir}/{b}"));
        files.sort();
        for f in files.iter().filter(|f| f.ends_with(".sii")) {
            if let Some((e, need)) = entry(vfs, &format!("{dir}/{b}/{f}"), &format!("{b}/{f}")) && need <= level {
                out.push(e);
            }
        }
    }
    order_pool(&mut out);
    out
}

/// Both pools for a player of `level` (a candidate is eligible when its largest part `unlock` is at most the level).
pub fn load_pools(vfs: &Vfs, level: u32) -> Pools {
    let colors = read_def(vfs, "def/car_colors.sii").and_then(|u| u.into_iter().find(|u| u.kind == "color_array")).and_then(|u| u.get("color").map(<[String]>::to_vec)).unwrap_or_default();
    Pools { colors, dealer: pool(vfs, "def/vehicle/truck_dealer", level), used: pool(vfs, "def/vehicle/truck_used", level) }
}

/// Brand and model tokens of `def/vehicle/truck_desktop/<stem>.sii` (C 2.8 step 1): the first truck `data_path` it names.
pub fn preferred_of(vfs: &Vfs, stem: &str) -> Option<(String, String)> {
    let units = read_def(vfs, &format!("def/vehicle/truck_desktop/{stem}.sii"))?;
    units.iter().find_map(|u| {
        let p = field(u, "data_path")?.trim_start_matches('/').strip_prefix("def/vehicle/truck/")?.strip_suffix("/data.sii")?.to_string();
        p.split_once('.').map(|(b, m)| (b.to_string(), m.to_string()))
    })
}

/// A saved float: the shortest decimal that reads back to the same f32.
fn f(v: f64) -> String {
    format!("{}", v as f32)
}

/// The offer's `vehicle` unit: the candidate's units with the drawn odometer, wear and fuel (truck-dealer.md 2.5 steps 3, 5, 6).
fn offer_units(e: &Entry, o: &crate::used::Offer, colors: &[String]) -> Vec<TextUnit> {
    let mut units = e.units.clone();
    let v = &mut units[0];
    v.set("odometer", o.odometer.to_string());
    v.set("integrity_odometer", o.odometer.to_string());
    v.set("odometer_float_part", "0");
    v.set("integrity_odometer_float_part", "0");
    v.set("fuel_relative", f(o.fuel_relative));
    // The generator sets no plate (truck-dealer 2.5 step 4, measured on every saved offer): both fields are empty strings.
    v.set("license_plate", "\"\"");
    v.set("license_plate_type", "\"\"");
    // Order of the ten draws: chassis, wheels, engine, transmission, cabin (fixable, then unfixable).
    for (i, c) in ["chassis", "wheels", "engine", "transmission", "cabin"].iter().enumerate() {
        if *c == "wheels" {
            v.set_arr("wheels_wear", vec![f(o.wear[i]); e.wheels]);
            v.set_arr("wheels_wear_unfixable", vec![f(o.wear_unfixable[i]); e.wheels]);
        } else {
            v.set(&format!("{c}_wear"), f(o.wear[i]));
            v.set(&format!("{c}_wear_unfixable"), f(o.wear_unfixable[i]));
        }
    }
    for acc in &mut units[1..] {
        if let (Some(i), "vehicle_paint_job_accessory") = (o.color, acc.kind.as_str()) {
            acc.set("base_color", colors[i].clone());
        }
        acc.set("refund", "0");
    }
    units
}

/// The stock of a new career at Truck Preference Yes, ready for the save: the draws of `used::build_at_yes` over the install's candidates,
/// with the brand's model taking the first slot. `now` is the game minute (600 at the start). `seed` is `career_saves::time_seed`.
pub fn build_for_save(pools: &Pools, preferred: Option<(&str, &str)>, now: u64, seed: u32) -> (UsedStock, Stock) {
    let cfg = Config { color_count: pools.colors.len() as u64, ..Config::stock_low_level() };
    let mut rng = Rng::new(seed);
    let dealer: Vec<Candidate> = pools.dealer.iter().map(|e| e.candidate.clone()).collect();
    let used: Vec<Candidate> = pools.used.iter().map(|e| e.candidate.clone()).collect();
    let stock = build_at_yes(&cfg, &mut rng, &dealer, &used, now, preferred);
    let offers = stock
        .offers
        .iter()
        .map(|o| {
            let e = if o.dealer { &pools.dealer[o.candidate] } else { &pools.used[o.candidate] };
            UsedOffer { truck: offer_units(e, o, &pools.colors), price: o.price, expiration: o.expiration }
        })
        .collect();
    (UsedStock { next_generation: stock.next_generation, offers }, stock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn cand(brand: &str, name: &str, list_price: u64) -> Entry {
        let c = Candidate { name: name.into(), brand: brand.into(), model: "m".into(), template_odometer: 0, parts: vec![], list_price, paint_unlocked: false };
        let mut v = TextUnit { kind: String::new(), name: String::new(), fields: vec![] };
        v.kind = "vehicle".into();
        Entry { units: vec![v], candidate: c, wheels: 0 }
    }

    /// 2.5 step 2: brands in list order, ascending list price within a brand, ties keep the current order.
    #[test]
    fn pool_order_by_brand_then_price() {
        let mut p = vec![cand("mack", "m1", 90), cand("volvo", "v2", 50), cand("volvo", "v1", 20), cand("mack", "m0", 10), cand("volvo", "v3", 50)];
        order_pool(&mut p);
        let names: Vec<&str> = p.iter().map(|e| e.candidate.name.as_str()).collect();
        assert_eq!(names, ["v1", "v2", "v3", "m0", "m1"]);
    }

    /// Offers carry no plate, and the drawn color goes to the paint part's `base_color` only.
    #[test]
    fn offer_has_empty_plate_and_drawn_color() {
        let mut e = cand("volvo", "v", 1);
        let mut paint = TextUnit { kind: String::new(), name: String::new(), fields: vec![] };
        paint.kind = "vehicle_paint_job_accessory".into();
        paint.set("base_color", "(0, 0, 0)");
        paint.set("mask_r_color", "(1, 1, 1)");
        e.units.push(paint);
        e.units[0].set("license_plate", "\"X|utah\"");
        let o = crate::used::Offer { dealer: true, candidate: 0, odometer: 1, color: Some(1), wear: [0.0; 5], wear_unfixable: [0.0; 5], fuel_relative: 0.5, value: 1, price: 1, expiration: 1 };
        let u = offer_units(&e, &o, &["(0.1, 0.1, 0.1)".to_string(), "(0.2, 0.2, 0.2)".to_string()]);
        assert_eq!(u[0].get("license_plate").unwrap(), &["\"\"".to_string()]);
        assert_eq!(u[0].get("license_plate_type").unwrap(), &["\"\"".to_string()]);
        assert_eq!(u[1].get("base_color").unwrap(), &["(0.2, 0.2, 0.2)".to_string()]);
        assert_eq!(u[1].get("mask_r_color").unwrap(), &["(1, 1, 1)".to_string()]);
    }

    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

    fn vfs() -> Option<Vfs> {
        Vfs::open(Path::new(GAME)).ok().or_else(|| std::env::var("OTS_GAME").ok().and_then(|g| Vfs::open(Path::new(&g)).ok()))
    }

    /// C 2.8: at Yes a new career gets N in [12, 18] offers (made + lost slots), each price in [trunc(0.8 V), trunc(1.2 V)], expiry in
    /// now + [2880, 4320], next time in now + [1440, 2160); the preferred model's slot is first.
    #[test]
    fn install_candidates_make_the_stock() {
        let Some(vfs) = vfs() else { return };
        let pools = load_pools(&vfs, 0);
        assert!(!pools.dealer.is_empty(), "no dealer candidates read");
        let pref = preferred_of(&vfs, "volvo_vnl2025").or_else(|| preferred_of(&vfs, "kenworth_t680"));
        let pref = pref.as_ref().map(|(b, m)| (b.as_str(), m.as_str()));
        for seed in [1u32, 7, 99, 4242] {
            let (saved, stock) = build_for_save(&pools, pref, 600, seed);
            assert!((12..=18).contains(&stock.target));
            assert_eq!(saved.offers.len() as u64 + stock.failures, stock.target);
            assert!((600 + 1440..600 + 2160).contains(&saved.next_generation));
            if let (Some((b, m)), false) = (pref, stock.preferred_failed) {
                let first = &stock.offers[0];
                let c = if first.dealer { &pools.dealer[first.candidate] } else { &pools.used[first.candidate] }.candidate.clone();
                assert_eq!((c.brand.as_str(), c.model.as_str()), (b, m), "the preferred model takes the first slot");
            }
            for (s, o) in saved.offers.iter().zip(&stock.offers) {
                assert!((o.value as f64 * 0.8).trunc() as u64 <= s.price && s.price <= (o.value as f64 * 1.2).trunc() as u64);
                assert!((600 + 2880..=600 + 4320).contains(&s.expiration));
                assert_eq!(s.truck[0].kind, "vehicle");
            }
        }
    }
}
