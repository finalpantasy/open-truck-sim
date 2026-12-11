//! The inputs of [`crate::market`] from the player's install: cargoes, companies (one per map
//! item, so per [`Site`]), their slots, destination lists, the company truck names and the units.
//!
//! From the spec `job-offers.md`: slots are the item's spawn nodes (2); the destination list
//! (3.10) holds every other company whose definition takes something the source ships (all of
//! them when none does), by whole road km, sorted by km; the truck lists are file stems (3.3
//! step 11). A cargo's trailer list and the units are `economy-complete.md` A 4.8 and 4.11.
//! Ours: equal-km destinations keep site order, and a destination has no ferry time or price
//! (the km table gives none).

use std::collections::BTreeMap;

use wts_formats::vfs::Vfs;

use crate::defs::{Cargo, Defs, TrailerDef, Variant};
use crate::market::{CargoIn, CompanyIn, Dest, TrailerOpt, Trucks, Units};
use crate::sites::Site;

/// Cargo tokens in [`Defs::cargoes`] order, as indices for the market.
pub fn cargo_index(defs: &Defs) -> BTreeMap<String, usize> {
    defs.cargoes.keys().enumerate().map(|(i, k)| (k.clone(), i)).collect()
}

/// Every cargo of the install with its trailer list (A 4.8): the variants its own folder names, then
/// for each of its body types in order every variant of that body that one unit fits, doubles too.
pub fn cargoes(defs: &Defs) -> Vec<CargoIn> {
    let by_def: BTreeMap<&str, usize> = defs.trailers.iter().enumerate().map(|(i, t)| (t.name.as_str(), i)).collect();
    let by_variant: BTreeMap<&str, &Variant> = defs.variants.iter().map(|v| (v.name.as_str(), v)).collect();
    let opt = |i: usize, oversize: bool| {
        let t = &defs.trailers[i];
        let short_haul = matches!(t.name.split('.').nth(1), Some("edryliner" | "ecoolliner"));
        TrailerOpt { def: i, length: t.length, countries: t.countries.clone(), body: t.body_type.clone(), oversize, short_haul, multi: t.mass_ratios > 1 }
    };
    defs.cargoes
        .values()
        .map(|c| {
            let mut trailers: Vec<TrailerOpt> = defs
                .cargo_trailers
                .get(&c.token)
                .into_iter()
                .flatten()
                .filter_map(|(variant, def)| Some(opt(*by_def.get(def.as_str())?, by_variant.get(variant.as_str())?.oversize)))
                .collect();
            for body in &c.body_types {
                for v in &defs.variants {
                    let Some(&i) = by_def.get(v.def.as_str()) else { continue };
                    let t = &defs.trailers[i];
                    if t.body_type == *body && c.volume <= t.volume && t.chassis_mass + t.body_mass + c.mass <= t.gross_limit {
                        trailers.push(opt(i, v.oversize));
                    }
                }
            }
            CargoIn { token: c.token.clone(), weight: c.prob_coef, overweight: c.overweight, oversize: c.oversize, valuable: c.valuable, fragility: c.fragility, adr_class: c.adr_class, min_km: c.min_km, max_km: c.max_km, trailers }
        })
        .collect()
}

/// One company per site, with its slots and cargo lists; `km(a, b)` is the whole road km from
/// site `a` to site `b` (`None` with no route). Sites that share no cargo are left out of each
/// other's lists unless the source has no taker at all (3.10).
pub fn companies(defs: &Defs, sites: &[Site], km: &dyn Fn(usize, usize) -> Option<u32>) -> Vec<CompanyIn> {
    let index = cargo_index(defs);
    let ids = |list: &[String]| list.iter().filter_map(|t| index.get(t).copied()).collect::<Vec<usize>>();
    let out_in: Vec<(Vec<usize>, Vec<usize>, bool)> = sites
        .iter()
        .map(|s| match defs.companies.get(&s.company) {
            Some(c) => (ids(&c.cargo_out), ids(&c.cargo_in), true),
            None => (Vec::new(), Vec::new(), false),
        })
        .collect();
    sites
        .iter()
        .enumerate()
        .map(|(a, s)| {
            let takes = |b: usize| out_in[b].1.iter().any(|k| out_in[a].0.contains(k));
            let any = (0..sites.len()).any(|b| b != a && takes(b));
            let mut dests: Vec<Dest> = (0..sites.len())
                .filter(|&b| b != a && (!any || takes(b)))
                .filter_map(|b| km(a, b).filter(|&k| k > 0).map(|k| Dest { company: b, km: k, ferry_time: 0, ferry_price: 0 }))
                .collect();
            dests.sort_by_key(|d| d.km);
            CompanyIn {
                token: s.company.clone(),
                city: s.city.clone(),
                position: s.position,
                nodes: s.spots.iter().map(|p| p.flags).collect(),
                cargo_out: out_in[a].0.clone(),
                cargo_in: out_in[a].1.clone(),
                dests,
                live: out_in[a].2,
                uid: s.uid,
                timed: s.timed,
                ..CompanyIn::default()
            }
        })
        .collect()
}

/// The company truck names: the `.sii` file stems of `/def/vehicle/truck_company/`, `heavy/` and
/// `double/` over all archives.
pub fn trucks(vfs: &Vfs) -> Trucks {
    let stems = |dir: &str, prefix: &str| {
        let (files, _) = vfs.list(dir);
        let mut v: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".sii")).map(|s| format!("{prefix}{s}")).collect();
        v.sort();
        v.dedup();
        v
    };
    let root = "/def/vehicle/truck_company";
    Trucks::new(stems(root, ""), stems(&format!("{root}/heavy"), "heavy/"), stems(&format!("{root}/double"), "double/"))
}

/// Kilograms a load leaves for the truck, and its axles, in the freight fill (A 4.11 step 6).
const TRUCK_KG: f32 = 10_000.0;
const TRUCK_AXLES: u32 = 2;

/// A 4.11 with fill 1.0 (stock lists no fill ratio): whole units by volume and by mass, then the
/// lower of the two countries' weight limits for the axle count. `limits` is `None` for the
/// candidate check and when a country is unknown.
pub fn calc_units(cargo: &Cargo, trailer: &TrailerDef, limits: Option<(&[f32], &[f32])>) -> u32 {
    calc_units_ctx(cargo, trailer, limits, false, 1.0)
}

/// The unit calculator of `job-offers-answers.md` 10.13 steps 1 to 6. `exempt_single` is the "single unit exempt" flag (freight
/// 0, cargo market 1); `fill` is the fill ratio already resolved by [`fill_ratio`]. Step 5 divides by the raw cargo mass
/// (correction 12-10): a mass of 0 or less under a country limit gives 0 units.
pub fn calc_units_ctx(cargo: &Cargo, trailer: &TrailerDef, limits: Option<(&[f32], &[f32])>, exempt_single: bool, fill: f32) -> u32 {
    if !cargo.body_types.contains(&trailer.body_type) {
        return 0;
    }
    let one = |v: f32| if v <= 0.0 { 1.0 } else { v };
    let (volume, mass) = (one(cargo.volume), one(cargo.mass));
    let own = trailer.body_mass + trailer.chassis_mass;
    let whole = |room: f32, unit: f32| if room < unit { 0 } else { (room / unit) as u32 };
    let mut units = whole(trailer.volume, volume).min(whole(trailer.gross_limit - own, mass));
    if let Some((a, b)) = limits.filter(|_| !cargo.overweight && !(exempt_single && units == 1)) {
        let at = |list: &[f32]| list.get((trailer.axles + TRUCK_AXLES).saturating_sub(2).min(list.len().saturating_sub(1) as u32) as usize).copied();
        if let Some(limit) = [at(a), at(b)].into_iter().flatten().reduce(f32::min) {
            units = units.min(if cargo.mass <= 0.0 { 0 } else { whole(limit - (own + TRUCK_KG), cargo.mass) });
        }
    }
    (units as f32 * fill) as u32
}

/// Step 6 of 10.13: the preset when above 0; else the trailer body's `economy_trailers_data` entry `(min, max)`: `min` when
/// `min >= max`, else `min + (raw >> 9) x 2^-23 x (max - min)` from the generator's raw word; else 1.0. `None`: min < max
/// and no generator word (the economy's own fill draw is not specified; reader question).
pub fn fill_ratio(preset: f32, entry: Option<(f32, f32)>, generator_raw: Option<u32>) -> Option<f32> {
    if preset > 0.0 {
        return Some(preset);
    }
    let Some((min, max)) = entry else { return Some(1.0) };
    if min >= max {
        return Some(min);
    }
    generator_raw.map(|r| min + (r >> 9) as f32 * (1.0 / 8_388_608.0) * (max - min))
}

/// [`calc_units`] over the install's cargoes, trailers and country limits.
pub struct DefsUnits<'a> {
    pub defs: &'a Defs,
    /// Cargo tokens in market index order.
    pub tokens: Vec<&'a str>,
}

impl<'a> DefsUnits<'a> {
    pub fn new(defs: &'a Defs) -> Self {
        DefsUnits { defs, tokens: defs.cargoes.keys().map(String::as_str).collect() }
    }
}

impl Units for DefsUnits<'_> {
    fn capacity(&self, cargo: usize, t: &TrailerOpt) -> u32 {
        calc_units(&self.defs.cargoes[self.tokens[cargo]], &self.defs.trailers[t.def], None)
    }
    fn units(&self, cargo: usize, t: &TrailerOpt, from: &str, to: &str) -> u32 {
        let limits = self.defs.mass_limits.get(from).zip(self.defs.mass_limits.get(to)).map(|(a, b)| (a.as_slice(), b.as_slice()));
        calc_units(&self.defs.cargoes[self.tokens[cargo]], &self.defs.trailers[t.def], limits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cargo() -> Cargo {
        Cargo { token: "k".into(), volume: 1.0, mass: 1000.0, unit_reward_per_km: 1.0, fragility: 0.0, valuable: false, adr_class: 0, body_types: vec!["dryvan".into()], prob_coef: 1.0, min_km: 0, max_km: 0, overweight: false, oversize: false }
    }

    fn van() -> TrailerDef {
        TrailerDef { name: "scs.box.single_53.dryvan".into(), file: String::new(), body_type: "dryvan".into(), chain_type: "single".into(), volume: 100.0, chassis_mass: 5000.0, body_mass: 1000.0, gross_limit: 36_000.0, axles: 2, length: 16.0, mass_ratios: 1, countries: Vec::new() }
    }

    #[test]
    fn a4_11_units_by_volume_mass_and_the_lower_country_limit() {
        let (c, t) = (cargo(), van());
        assert_eq!(calc_units(&c, &t, None), 30, "mass: (36000 - 6000) / 1000");
        assert_eq!(calc_units(&Cargo { mass: 10.0, ..cargo() }, &t, None), 100, "volume");
        assert_eq!(calc_units(&Cargo { body_types: vec!["flatbed".into()], ..cargo() }, &t, None), 0);
        // 2 trailer axles + 2: the third entry; the lower of the two states.
        let (ca, nv) = ([18_143.7f32, 27_215.6, 36_287.4], [18_143.7f32, 27_215.6, 30_000.0]);
        assert_eq!(calc_units(&c, &t, Some((&ca, &nv))), 14, "(30000 - 16000) / 1000");
        assert_eq!(calc_units(&c, &t, Some((&ca, &[]))), 20, "an empty list is no limit");
        assert_eq!(calc_units(&Cargo { overweight: true, ..cargo() }, &t, Some((&ca, &nv))), 30);
    }

    #[test]
    fn a4_8_the_folder_variants_come_first_then_body_types_in_variant_order() {
        let mut defs = crate::defs::tests::defs();
        let tanker = TrailerDef { name: "own.tank".into(), body_type: "own".into(), ..van() };
        let double = TrailerDef { name: "b.double".into(), chain_type: "double".into(), mass_ratios: 3, ..van() };
        let small = TrailerDef { name: "c.small".into(), volume: 0.5, ..van() };
        defs.trailers = vec![double, small, tanker, van()];
        let v = |name: &str, def: &str| Variant { name: name.into(), def: def.into(), oversize: false };
        defs.variants = vec![v("trailer.v", "scs.box.single_53.dryvan"), v("trailer.s", "c.small"), v("trailer.d", "b.double"), v("trailer.t", "own.tank")];
        defs.cargoes.insert("k".into(), cargo());
        defs.cargo_trailers.insert("k".into(), vec![("trailer.t".into(), "own.tank".into()), ("trailer.gone".into(), "own.tank".into())]);
        let list: Vec<usize> = cargoes(&defs)[0].trailers.iter().map(|t| t.def).collect();
        assert_eq!(list, [2, 3, 0], "folder, then van and double; one unit does not fit the small one");
    }
}
