//! The truck and trailer a take adds, from the game's defs (spec `save-job-take.md` 3 and 4).
//!
//! A trailer variant (`trailer.bottom_dump`, named by the offer's `trailer_variant`) is a ready
//! `trailer` unit in a `/def/vehicle/trailer*/*.sui` file, listing its accessories the same way a
//! truck def does; the take uses those parts as they are, then sets the job's load and plate.

use super::take::TextUnit;

/// `root` and the accessories it lists, in its order, from units read out of one def file.
/// `None` when `root` is not there or an accessory is missing.
pub fn unit_tree(units: &[TextUnit], root: &str) -> Option<Vec<TextUnit>> {
    let r = units.iter().find(|u| u.name == root)?;
    let mut out = vec![r.clone()];
    for a in r.get("accessories").unwrap_or(&[]) {
        out.push(units.iter().find(|u| &u.name == a)?.clone());
    }
    Some(out)
}

/// The job trailer from its variant's units (3): the variant's parts, `cargo_mass`, a plate of the
/// source company's country with an empty plate type, and zero wear for each wheel accessory
/// (stock p2: three axle accessories, three `wheels_wear` entries). A variant that pulls a second
/// trailer (`slave_trailer` set) is refused: chains are not built yet.
pub fn job_trailer(mut variant: Vec<TextUnit>, cargo_mass: f32, plate: &str) -> Result<Vec<TextUnit>, String> {
    let wheels = variant.iter().filter(|u| u.kind == "vehicle_wheel_accessory").count();
    let t = variant.first_mut().filter(|u| u.kind == "trailer").ok_or("the variant's first unit is not a trailer")?;
    if t.get("slave_trailer").is_some_and(|s| s.first().is_some_and(|s| s != "null")) {
        return Err(format!("{}: trailer chains are not built yet", t.name));
    }
    t.set("cargo_mass", format!("{cargo_mass}"));
    t.set("license_plate", format!("\"{plate}\""));
    t.set("license_plate_type", "\"\"");
    t.set_arr("wheels_wear", vec!["0".into(); wheels]);
    t.set_arr("wheels_wear_unfixable", vec!["0".into(); wheels]);
    Ok(variant)
}


/// A trailer variant's chain (7.2): the head `trailer` and each `slave_trailer` after it, each
/// member with exactly its own accessories, in the variant's order.
pub fn chain_members(units: &[TextUnit], root: &str) -> Result<Vec<Vec<TextUnit>>, String> {
    let mut out = vec![];
    let mut name = root.to_string();
    loop {
        let m = unit_tree(units, &name).ok_or_else(|| format!("{name}: missing in the variant file or lists a missing part"))?;
        if m[0].kind != "trailer" {
            return Err(format!("{name} is not a trailer"));
        }
        let next = m[0].get("slave_trailer").and_then(|s| s.first()).filter(|s| s.as_str() != "null").cloned();
        out.push(m);
        if out.len() > 8 {
            return Err(format!("{root}: chain longer than 8"));
        }
        match next {
            Some(n) => name = n,
            None => return Ok(out),
        }
    }
}

/// One chain member's job fields (7.2): load share and plate.
pub struct MemberJob {
    pub cargo_mass: f32,
    pub plate: String,
    pub wheels: usize,
}

/// Sets each member's job fields: `trailer_definition` on the head only (`null` on slaves),
/// `slave_trailer` to the next member (`null` on the last), load, plate, empty plate type, and zero
/// wear for its tires.
pub fn fill_chain(members: &mut [Vec<TextUnit>], trailer_definition: &str, jobs: &[MemberJob]) -> Result<(), String> {
    if members.len() != jobs.len() {
        return Err(format!("{} members, {} member jobs", members.len(), jobs.len()));
    }
    let names: Vec<String> = members.iter().map(|m| m[0].name.clone()).collect();
    for (i, (m, j)) in members.iter_mut().zip(jobs).enumerate() {
        let t = &mut m[0];
        t.set("trailer_definition", if i == 0 { trailer_definition.to_string() } else { "null".into() });
        t.set("slave_trailer", names.get(i + 1).cloned().unwrap_or_else(|| "null".into()));
        t.set("cargo_mass", format!("{}", j.cargo_mass));
        t.set("license_plate", format!("\"{}\"", j.plate));
        t.set("license_plate_type", "\"\"");
        t.set_arr("wheels_wear", vec!["0".into(); j.wheels]);
        t.set_arr("wheels_wear_unfixable", vec!["0".into(); j.wheels]);
    }
    Ok(())
}

/// The save's order for a chain (7.2): every member's `trailer` unit head first, then the last
/// member's accessories, then the one before it, ..., the head's accessories last.
pub fn flatten_chain(members: Vec<Vec<TextUnit>>) -> Vec<TextUnit> {
    let mut heads = vec![];
    let mut parts = vec![];
    for mut m in members {
        let rest = m.split_off(1);
        heads.extend(m);
        parts.push(rest);
    }
    heads.extend(parts.into_iter().rev().flatten());
    heads
}
/// A company truck's wear at take (4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TruckWear {
    pub odometer: u32,
    pub integrity_odometer: u32,
    pub fuel_relative: f32,
}

impl TruckWear {
    /// The first-job truck (desktop folder): new, full tank.
    pub const NEW: TruckWear = TruckWear { odometer: 0, integrity_odometer: 0, fuel_relative: 1.0 };

    /// A quick-job truck from its 32-bit seed `h` ([`seed`]): 60,000 to 960,000 km, integrity
    /// odometer that mod 475,000, fuel 0.4 to 0.9. Electric trucks divide the odometer by 100 and
    /// get a full battery.
    pub fn quick_job(h: u32, electric: bool) -> TruckWear {
        let h = if h == 0 { 0x2E35_D5FF } else { h };
        let x = h ^ (h << 11);
        let m = h.wrapping_mul(129);
        let y = (((m >> 11) ^ x) >> 8) ^ x ^ m;
        let odometer = 60_000 + ((u64::from(y) * 900_000) >> 32) as u32;
        let s = h.wrapping_add(h >> 3);
        let z = s ^ (s << 11);
        let fuel = 0.4 + f64::from((z ^ (((y >> 11) ^ z) >> 8) ^ y) & 0xFF_FFFF) / f64::from(1u32 << 25);
        if electric {
            let odometer = odometer / 100;
            return TruckWear { odometer, integrity_odometer: odometer % 475_000, fuel_relative: 1.0 };
        }
        TruckWear { odometer, integrity_odometer: odometer % 475_000, fuel_relative: fuel as f32 }
    }

    /// Writes the wear into the truck's `vehicle` unit (the first unit of a truck def).
    pub fn apply(&self, truck: &mut TextUnit) {
        truck.set("odometer", self.odometer.to_string());
        truck.set("integrity_odometer", self.integrity_odometer.to_string());
        truck.set("fuel_relative", format!("{}", self.fuel_relative));
    }
}

/// The game's string hash for the quick-job seed (4): `h = h * 31 + byte` over the strings in
/// turn, 32-bit wrap. Stock feeds, with no separator, the cargo name without `cargo.`, the offer's
/// `company_truck`, the source company as `<base>.<city>` and the offer's `target` (found by matching
/// both p1 quick-job trucks: odometers 552907 and 560318 at take, see the test).
pub fn seed(parts: &[&str]) -> u32 {
    parts.iter().flat_map(|p| p.bytes()).fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)))
}

// ---- Quick Job offer fields when ours generates the offer (save-job-take.md 14, RUN SAVE-QJ1) ----

/// QJ-1 (save-job-take.md 14 QJ-1, job-offers.md 9): the trailer draw. Each try draws one index
/// uniformly from the cargo's trailer list (`floor(r * len / 2^32)`, job-offers.md 8) and keeps the
/// first pair `accept` allows. Up to 9 tries, 19 with trailer-type rules. Returns the list index
/// (the pair's variant is `trailer_variant`, its definition `trailer_definition`); `None` = no
/// offer in the slot. It is not "the first variant of the definition".
pub fn draw_trailer_pair(len: usize, trailer_type_rules: bool, mut rng: impl FnMut() -> u32, mut accept: impl FnMut(usize) -> bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let tries = if trailer_type_rules { 19 } else { 9 };
    (0..tries).find_map(|_| {
        let i = ((u64::from(rng()) * len as u64) >> 32) as usize;
        accept(i).then_some(i)
    })
}

/// QJ-2 (save-job-take.md 14 QJ-2, economy-complete.md 4.11 step 5, f = 0): the fill ratio from the
/// economy's fill-ratio entry for the definition's body type. `entry` = (min, max); `draw` is the
/// economy fill generator's value in [0, 1). min < max: a draw in [min, max); min >= max: min;
/// no entry: 1.0 (the stock list is empty, A-R8: stock offers carry 1.0).
pub fn quick_fill_ratio(entry: Option<(f32, f32)>, draw: impl FnOnce() -> f32) -> f32 {
    match entry {
        Some((min, max)) if min < max => min + (max - min) * draw(),
        Some((min, _)) => min,
        None => 1.0,
    }
}

/// QJ-2: units = trunc(units x fill_ratio) (economy-complete.md 4.11 step 5).
pub fn quick_units(units: u32, fill_ratio: f32) -> u32 {
    (units as f32 * fill_ratio) as u32
}

/// One entry of the economy ferry table in the navigation cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FerryEntry {
    pub time_min: u32,
    pub price_usd: u32,
    pub distance_km: u32,
}

/// QJ-3 (save-job-take.md 14 QJ-3): the ferry table of a `.navcache` file (magic `NAVC`, version 3,
/// 32-byte digest at 8, then at 40 the entry count and 6 bytes per entry, three 16-bit numbers,
/// before the per-source lists; job-offers-answers.md 12). Field order measured on a stock 1.62
/// file: price, time, distance (entry 1 = 5 USD / 15 min = Cameron - Holly Beach; entry 4 = 5 USD /
/// 25 min = the Houma -> Lake Charles pair of economy-complete.md B-R6). Section 14 lists time
/// first: reader-questions 2026-12-10 asks which is meant; the measured order is built.
/// SAVE-QJ1b (how a route's several ferries sum into one entry) stays open: a stub, no summing here.
pub fn ferry_table(navcache: &[u8]) -> Option<Vec<FerryEntry>> {
    if navcache.get(0..4)? != b"NAVC" || u32::from_le_bytes(navcache.get(4..8)?.try_into().ok()?) != 3 {
        return None;
    }
    let n = u32::from_le_bytes(navcache.get(40..44)?.try_into().ok()?) as usize;
    let body = navcache.get(44..44usize.checked_add(n.checked_mul(6)?)?)?;
    let u = |b: &[u8]| u32::from(u16::from_le_bytes([b[0], b[1]]));
    Some(body.chunks_exact(6).map(|c| FerryEntry { price_usd: u(&c[0..2]), time_min: u(&c[2..4]), distance_km: u(&c[4..6]) }).collect())
}

/// QJ-3: (ferry_time, ferry_price) of the chosen destination's ferry index. 0xFFFF, an index past
/// the table, or no table (no cache) gives (0, 0).
pub fn ferry_time_price(table: Option<&[FerryEntry]>, index: u16) -> (u32, u32) {
    match (index, table.and_then(|t| t.get(usize::from(index)))) {
        (0xFFFF, _) | (_, None) => (0, 0),
        (_, Some(e)) => (e.time_min, e.price_usd),
    }
}

/// QJ-4 (save-job-take.md 14 QJ-4, 12.3): the unload spot written to `target_placement` at take
/// time: the target company's easy unload spot; with none, the easy load spot (simple-parking
/// fallback); with neither `None` = the empty form (0, 1e20, 0).
pub fn unload_spot(easy_unload: Option<super::Placement>, easy_load: Option<super::Placement>) -> Option<super::Placement> {
    easy_unload.or(easy_load)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qj1_draw_is_uniform_with_nine_or_nineteen_tries() {
        let mut calls = 0;
        assert_eq!(draw_trailer_pair(4, false, || { calls += 1; 0x8000_0000 }, |_| false), None);
        assert_eq!(calls, 9);
        calls = 0;
        assert_eq!(draw_trailer_pair(4, true, || { calls += 1; 0 }, |_| false), None);
        assert_eq!(calls, 19);
        // floor(r * 4 / 2^32): r = 0xC000_0000 -> 3, not the first variant.
        assert_eq!(draw_trailer_pair(4, false, || 0xC000_0000, |i| i == 3), Some(3));
        let mut seq = [0u32, 0x4000_0000].into_iter();
        assert_eq!(draw_trailer_pair(4, false, || seq.next().unwrap(), |i| i == 1), Some(1));
        assert_eq!(draw_trailer_pair(0, false, || 0, |_| true), None);
    }

    #[test]
    fn qj2_fill_ratio() {
        assert_eq!(quick_fill_ratio(None, || unreachable!()), 1.0);
        assert_eq!(quick_fill_ratio(Some((0.5, 0.5)), || unreachable!()), 0.5);
        assert_eq!(quick_fill_ratio(Some((0.6, 0.4)), || unreachable!()), 0.6);
        assert!((quick_fill_ratio(Some((0.5, 1.0)), || 0.5) - 0.75).abs() < 1e-6);
        assert_eq!(quick_units(33, 1.0), 33);
        assert_eq!(quick_units(33, 0.5), 16);
    }

    fn navcache(entries: &[[u16; 3]]) -> Vec<u8> {
        let mut v = b"NAVC".to_vec();
        v.extend(3u32.to_le_bytes());
        v.extend([7u8; 32]);
        v.extend((entries.len() as u32).to_le_bytes());
        for e in entries {
            e.iter().for_each(|n| v.extend(n.to_le_bytes()));
        }
        v.extend(0u32.to_le_bytes());
        v
    }

    #[test]
    fn qj3_ferry_pair_from_the_table() {
        // Entries 1 and 4 of the stock file (measured): 5 USD / 15 min and 5 USD / 25 min.
        let t = ferry_table(&navcache(&[[0, 10, 0], [5, 15, 0], [0, 18, 4], [0, 18, 1], [5, 25, 1]])).unwrap();
        assert_eq!(ferry_time_price(Some(&t), 4), (25, 5));
        assert_eq!(ferry_time_price(Some(&t), 1), (15, 5));
        assert_eq!(ferry_time_price(Some(&t), 0xFFFF), (0, 0));
        assert_eq!(ferry_time_price(Some(&t), 99), (0, 0));
        assert_eq!(ferry_time_price(None, 4), (0, 0));
        assert!(ferry_table(b"NAVD").is_none() && ferry_table(&navcache(&[])[..43]).is_none());
    }

    #[test]
    fn qj4_unload_spot_falls_back_to_the_load_spot() {
        let a = super::super::Placement { pos: [1.0, 2.0, 3.0], rot: [1.0, 0.0, 0.0, 0.0] };
        let b = super::super::Placement { pos: [4.0, 5.0, 6.0], rot: [1.0, 0.0, 0.0, 0.0] };
        assert_eq!(unload_spot(Some(a), Some(b)).unwrap().pos, a.pos);
        assert_eq!(unload_spot(None, Some(b)).unwrap().pos, b.pos);
        assert!(unload_spot(None, None).is_none());
    }

    use crate::game::read_units;

    /// p1's two quick jobs: the trucks were saved 11 km and 1 km into the job with odometers
    /// 552918 and 560319 and fuel 0.859 and 0.766 (a little burnt).
    #[test]
    fn quick_job_seed_matches_the_p1_trucks() {
        let a = TruckWear::quick_job(seed(&["potatoes", "double/kenworth_k100of_a", "ven_whs.ramosar", "gal_oil_ref.torreon"]), false);
        let b = TruckWear::quick_job(seed(&["const_house", "freightliner_cascadia2019_a", "frd_epw_svc.torreon", "tay_con_sit1.monclova"]), false);
        assert_eq!((a.odometer, a.integrity_odometer), (552907, 77907));
        assert_eq!((b.odometer, b.integrity_odometer), (560318, 85318));
        assert!((a.fuel_relative - 0.8681).abs() < 1e-3 && (b.fuel_relative - 0.7669).abs() < 1e-3);
    }

    #[test]
    fn quick_job_wear_stays_in_the_stock_ranges() {
        for h in [0u32, 1, 7, 0xDEAD_BEEF, u32::MAX, seed(&["cargo.stones", "aml_rail_str", "bakersfield"])] {
            let w = TruckWear::quick_job(h, false);
            assert!((60_000..960_000).contains(&w.odometer), "{w:?}");
            assert_eq!(w.integrity_odometer, w.odometer % 475_000);
            assert!((0.4..=0.9).contains(&w.fuel_relative), "{w:?}");
            assert_eq!(TruckWear::quick_job(h, true).fuel_relative, 1.0);
        }
        assert_eq!(TruckWear::quick_job(0, false), TruckWear::quick_job(0x2E35_D5FF, false));
    }

    #[test]
    fn job_trailer_from_a_variant() {
        let t = "trailer : trailer.x\n{\n\ttrailer_definition: trailer_def.a\n\taccessories[]: .x.c\n\taccessories[]: .x.w0\n\taccessories[]: .x.w1\n}\nvehicle_accessory: .x.c\n{\n\tdata_path: \"/c.sii\"\n}\nvehicle_wheel_accessory: .x.w0\n{\n\toffset: 0\n\tdata_path: \"/w.sii\"\n}\nvehicle_wheel_accessory: .x.w1\n{\n\toffset: 2\n\tdata_path: \"/w.sii\"\n}\nvehicle_accessory: .other\n{\n}\n";
        let u = read_units(t).unwrap();
        let tree = unit_tree(&u, "trailer.x").unwrap();
        assert_eq!(tree.len(), 4);
        let j = job_trailer(tree, 16100.0, "1LD9503|california").unwrap();
        assert_eq!(j[0].get("cargo_mass").unwrap(), &["16100".to_string()]);
        assert_eq!(j[0].get("wheels_wear").unwrap().len(), 2);
        assert_eq!(j[0].get("license_plate").unwrap(), &["\"1LD9503|california\"".to_string()]);
        assert!(unit_tree(&u, "trailer.y").is_none());
    }
}
