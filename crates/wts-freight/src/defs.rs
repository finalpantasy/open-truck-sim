//! The job definitions of the player's install.
//!
//! Sources for the layout and the meaning of the fields (public):
//! - SCS modding wiki, "Documentation/Engine/Units/cargo_data" (`volume` and
//!   `mass` of one unit of cargo, `unit_reward_per_km`, `body_types[]`),
//!   ".../trailer_def" (`volume`, `chassis_mass`, `body_mass`,
//!   `gross_trailer_weight_limit`, `body_type`, `chain_type`) and
//!   ".../company_permanent";
//! - the wiki's "Documentation/Engine/Game data" page for the folders:
//!   `/def/cargo.sii` (one `cargo_data` per cargo), `/def/vehicle/trailer_defs/`
//!   (one `trailer_def` per file), `/def/company.sii` and
//!   `/def/company/<company>/{in,out}/<cargo>.sii` (a `cargo_def` naming the
//!   cargo the company takes or ships), `/def/economy_data.sii`;
//! - the comments SCS wrote inside `/def/economy_data.sii`.

use std::collections::BTreeMap;

use wts_formats::defs::{definitions, units};
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;

use crate::assets::TrailerAssets;

/// Stock default when a cargo definition has no `fragility` value (damage-complete DC-06).
pub const DEFAULT_CARGO_FRAGILITY: f32 = 0.001;

/// One `cargo_data` unit.
#[derive(Clone, Debug)]
pub struct Cargo {
    pub token: String,
    /// Cubic metres of one unit of the cargo.
    pub volume: f32,
    /// Kilograms of one unit.
    pub mass: f32,
    pub unit_reward_per_km: f32,
    pub fragility: f32,
    /// `valuable: true` (pay and XP bonus with the valuable-cargo skill).
    pub valuable: bool,
    /// `adr_class` (0 = not dangerous goods).
    pub adr_class: u32,
    pub body_types: Vec<String>,
    /// `prob_coef`: the weight of the offer cargo draw; no base-game cargo sets it, so 1.
    pub prob_coef: f32,
    /// `minimum_distance` and `maximum_distance`, km; 0 for none.
    pub min_km: u32,
    pub max_km: u32,
    /// `overweight`: no country weight limit on a load, and a heavy company truck.
    pub overweight: bool,
    /// `oversize`: only oversize trailer variants, and a heavy company truck.
    pub oversize: bool,
}

/// One trailer of `/def/vehicle/trailer_storage*.sii`, in the file's include order (economy-complete A 4.8).
#[derive(Clone, Debug)]
pub struct Variant {
    /// `trailer.<name>`.
    pub name: String,
    /// The definition's [`TrailerDef::name`].
    pub def: String,
    pub oversize: bool,
}

/// One `trailer_def` unit.
#[derive(Clone, Debug)]
pub struct TrailerDef {
    /// The unit's name after `trailer_def.` (`scs.box.single_53.dryvan`).
    pub name: String,
    /// The definition file name inside `/def/vehicle/trailer_defs/` (a DLC adds a part).
    pub file: String,
    pub body_type: String,
    pub chain_type: String,
    pub volume: f32,
    pub chassis_mass: f32,
    pub body_mass: f32,
    pub gross_limit: f32,
    pub axles: u32,
    /// `length`, metres.
    pub length: f32,
    /// Entries of `mass_ratio[]`: one per trailer body or dolly, so more than one is a multi-trailer (first-job.md P3.1).
    pub mass_ratios: u32,
    /// `country_validity[]`; empty for no limit.
    pub countries: Vec<String>,
}

/// One company: its `company_permanent` unit and the cargo files in its folder.
#[derive(Clone, Debug, Default)]
pub struct Company {
    pub token: String,
    pub name: String,
    /// Cargo tokens it ships (`out/`) and takes (`in/`), sorted.
    pub cargo_out: Vec<String>,
    pub cargo_in: Vec<String>,
}

/// The values of `/def/economy_data.sii` a job's pay is made of.
#[derive(Clone, Copy, Debug)]
pub struct Economy {
    /// `fixed_revenue`, in the game's currency.
    pub fixed_revenue: f64,
    /// `revenue_coef_per_km` ("used during freight market jobs").
    pub revenue_coef_per_km: f64,
    /// `revenue_per_km_base` ("base revenue per km"); printed, not used in the pay yet.
    pub revenue_per_km_base: f64,
    /// `simulation_avg_speed`, km/h.
    pub avg_speed_kph: f64,
    /// False when the file was not found and the values above are ours.
    pub from_game: bool,
}

pub struct Defs {
    pub cargoes: BTreeMap<String, Cargo>,
    /// Sorted by name.
    pub trailers: Vec<TrailerDef>,
    /// The files the engine loads to draw each trailer, parallel to `trailers`; none where the data names no frame or body.
    pub assets: Vec<Option<TrailerAssets>>,
    /// The install's stock dry van ([`crate::assets::STOCK`]): the trailer a cargo that allows its body is put on. Index into `trailers`.
    pub stock: Option<usize>,
    pub companies: BTreeMap<String, Company>,
    pub economy: Economy,
    /// What pay is made of (`economy_data.sii`, read by `wts-economy`).
    pub money: wts_economy::EconomyDefs,
    pub variants: Vec<Variant>,
    /// Per cargo, the (variant, definition) names of its own folder `/def/cargo/<name>/`.
    pub cargo_trailers: BTreeMap<String, Vec<(String, String)>>,
    /// `mass_limit_per_axle_count[]` of each country (state), kg.
    pub mass_limits: BTreeMap<String, Vec<f32>>,
}

fn number(u: &Unit, key: &str) -> f32 {
    u.get(key).and_then(|v| v.trim().trim_matches('"').parse().ok()).unwrap_or(0.0)
}

fn cargo_fragility(u: &Unit) -> f32 {
    u.get("fragility").map_or(DEFAULT_CARGO_FRAGILITY, |_| number(u, "fragility"))
}

fn word(v: &str) -> String {
    v.trim().trim_matches('"').to_string()
}

impl TrailerDef {
    /// The `trailer_def` units of one file of `/def/vehicle/trailer_defs/`.
    pub fn read(vfs: &Vfs, file: &str) -> Vec<TrailerDef> {
        units(vfs, &format!("/def/vehicle/trailer_defs/{file}")).into_iter().filter(|u| u.kind == "trailer_def").map(|u| TrailerDef::of(&u, file)).collect()
    }

    fn of(u: &Unit, file: &str) -> TrailerDef {
        TrailerDef {
            file: file.to_string(),
            name: u.name.strip_prefix("trailer_def.").unwrap_or(&u.name).to_string(),
            body_type: u.get("body_type").map(word).unwrap_or_default(),
            chain_type: u.get("chain_type").map(word).unwrap_or_default(),
            volume: number(u, "volume"),
            chassis_mass: number(u, "chassis_mass"),
            body_mass: number(u, "body_mass"),
            gross_limit: number(u, "gross_trailer_weight_limit"),
            axles: number(u, "axles") as u32,
            length: number(u, "length"),
            mass_ratios: u.all("mass_ratio").count() as u32,
            countries: u.all("country_validity").map(word).filter(|c| c.parse::<u32>().is_err()).collect(),
        }
    }
}

impl Defs {
    pub fn load(vfs: &Vfs) -> Defs {
        let cargoes: BTreeMap<String, Cargo> = definitions(vfs, "/def", "cargo")
            .into_iter()
            .filter(|(_, u)| u.kind == "cargo_data")
            .map(|(token, u)| (token.clone(), Cargo { token, volume: number(&u, "volume"), mass: number(&u, "mass"), unit_reward_per_km: number(&u, "unit_reward_per_km"), fragility: cargo_fragility(&u), valuable: u.get("valuable").is_some_and(|v| word(v) == "true"), adr_class: number(&u, "adr_class") as u32, body_types: u.all("body_types").map(word).collect(), prob_coef: u.get("prob_coef").map_or(1.0, |_| number(&u, "prob_coef")), min_km: number(&u, "minimum_distance") as u32, max_km: number(&u, "maximum_distance") as u32, overweight: u.get("overweight").is_some_and(|v| word(v) == "true"), oversize: u.get("oversize").is_some_and(|v| word(v) == "true") }))
            .collect();

        let mut trailers = Vec::new();
        let (files, _) = vfs.list("/def/vehicle/trailer_defs");
        for f in files.iter().filter(|f| f.ends_with(".sii")) {
            trailers.extend(TrailerDef::read(vfs, f));
        }
        // A cargo's own folder: each file is a `trailer_def` naming its variant in `trailer:`.
        let mut cargo_trailers: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for token in cargoes.keys() {
            let folder = format!("/def/cargo/{token}");
            let (mut files, _) = vfs.list(&folder);
            files.sort();
            for f in files.iter().filter(|f| f.ends_with(".sii") && !f.starts_with("model_")) {
                for u in units(vfs, &format!("{folder}/{f}")).into_iter().filter(|u| u.kind == "trailer_def") {
                    let Some(variant) = u.get("trailer").map(word) else { continue };
                    let def = TrailerDef::of(&u, f);
                    cargo_trailers.entry(token.clone()).or_default().push((variant, def.name.clone()));
                    trailers.push(def);
                }
            }
        }
        trailers.sort_by(|a, b| a.name.cmp(&b.name));
        trailers.dedup_by(|a, b| a.name == b.name);

        let (mut storage, _) = vfs.list("/def/vehicle");
        storage.retain(|f| f.starts_with("trailer_storage") && f.ends_with(".sii"));
        // The base file first, then the DLC and mod files by name.
        storage.sort_by_key(|f| (f != "trailer_storage.sii", f.clone()));
        let variants = storage
            .iter()
            .flat_map(|f| units(vfs, &format!("/def/vehicle/{f}")))
            .filter(|u| u.kind == "trailer")
            .filter_map(|u| {
                let def = word(u.get("trailer_definition")?);
                Some(Variant { name: u.name.clone(), def: def.strip_prefix("trailer_def.").unwrap_or(&def).to_string(), oversize: u.get("oversize").is_some_and(|v| word(v) == "true") })
            })
            .collect();

        let mass_limits = definitions(vfs, "/def", "country")
            .into_iter()
            .filter(|(_, u)| u.kind == "country_data")
            .map(|(token, u)| (token.rsplit('.').next().unwrap_or(&token).to_string(), u.all("mass_limit_per_axle_count").filter_map(|v| word(v).parse::<f32>().ok()).filter(|&v| v >= 100.0).collect()))
            .collect();

        let mut companies: BTreeMap<String, Company> = definitions(vfs, "/def", "company")
            .into_iter()
            .filter(|(_, u)| u.kind == "company_permanent")
            .map(|(short, u)| {
                // `company.permanent.42p_print`: the token is the last part.
                let token = short.rsplit('.').next().unwrap_or(&short).to_string();
                (token.clone(), Company { token, name: u.get("name").map(word).unwrap_or_default(), ..Company::default() })
            })
            .collect();
        for c in companies.values_mut() {
            for (dir, list) in [("out", &mut c.cargo_out), ("in", &mut c.cargo_in)] {
                let folder = format!("/def/company/{}/{dir}", c.token);
                let (files, _) = vfs.list(&folder);
                for f in files.iter().filter(|f| f.ends_with(".sii")) {
                    for u in units(vfs, &format!("{folder}/{f}")).into_iter().filter(|u| u.kind == "cargo_def") {
                        if let Some(cargo) = u.get("cargo").map(word) {
                            list.push(cargo.strip_prefix("cargo.").unwrap_or(&cargo).to_string());
                        }
                    }
                }
                list.sort();
                list.dedup();
            }
        }

        let mut economy = Economy { fixed_revenue: 600.0, revenue_coef_per_km: 0.9, revenue_per_km_base: 15.0, avg_speed_kph: 62.0, from_game: false };
        if let Some(u) = units(vfs, "/def/economy_data.sii").into_iter().find(|u| u.kind == "economy_data") {
            let n = |key: &str, default: f64| u.get(key).and_then(|v| v.trim().parse().ok()).unwrap_or(default);
            economy = Economy { fixed_revenue: n("fixed_revenue", economy.fixed_revenue), revenue_coef_per_km: n("revenue_coef_per_km", economy.revenue_coef_per_km), revenue_per_km_base: n("revenue_per_km_base", economy.revenue_per_km_base), avg_speed_kph: n("simulation_avg_speed", economy.avg_speed_kph), from_game: true };
        }
        let assets = crate::assets::resolve_all(vfs, &trailers);
        let stock = crate::assets::STOCK.iter().find_map(|name| trailers.iter().position(|t| t.name == *name).filter(|&i| assets[i].is_some()));
        Defs { cargoes, trailers, assets, stock, companies, economy, money: wts_economy::EconomyDefs::load(vfs), variants, cargo_trailers, mass_limits }
    }

    /// The trailer a cargo goes on: the dry van `ots play` draws when the
    /// cargo allows that body, else the first single trailer (by name) whose
    /// body type the cargo lists. Index into [`Defs::trailers`].
    pub fn trailer_for(&self, cargo: &Cargo) -> Option<usize> {
        let fits = |t: &TrailerDef| cargo.body_types.contains(&t.body_type);
        // A single trailer of a body type the cargo lists, with its files found (so the
        // engine can draw it): the dry van first, then the base game's own (not a
        // DLC brand's), then the longer ones (48 ft and up), then by name.
        let drawable = (0..self.trailers.len())
            .filter(|&i| self.assets[i].is_some() && self.trailers[i].chain_type == "single" && fits(&self.trailers[i]))
            .min_by_key(|&i| {
                let t = &self.trailers[i];
                (Some(i) != self.stock,!t.name.starts_with("scs."), t.length < 14.0, i)
            });
        drawable.or_else(|| self.trailers.iter().position(|t| t.chain_type == "single" && fits(t)))
    }

    /// True when the engine can draw trailer `i` (its files were found).
    pub fn drawable(&self, i: usize) -> bool {
        self.assets.get(i).is_some_and(Option::is_some)
    }

    /// Units of `cargo` loaded on `trailer`, and their mass in kilograms: as
    /// many whole units as the trailer's volume holds, fewer when their mass
    /// would pass what the trailer may weigh over its own mass.
    pub fn load_of(&self, cargo: &Cargo, trailer: &TrailerDef) -> (u32, f32) {
        let by_volume = if cargo.volume > 0.0 { (trailer.volume / cargo.volume).floor() } else { 1.0 };
        let room = trailer.gross_limit - trailer.chassis_mass - trailer.body_mass;
        let by_mass = if cargo.mass > 0.0 && room > 0.0 { (room / cargo.mass).floor() } else { by_volume };
        let n = by_volume.min(by_mass).max(1.0);
        (n as u32, n * cargo.mass)
    }

    /// The Quick Jobs price of `units` of `cargo` over `km` whole kilometres, easy urgency, no ferry,
    /// for a level-0 driver without skills: the seven-part pay of economy-complete 0.3 item 1. A new
    /// career takes its job from Quick Jobs, not from the freight market.
    pub fn pay(&self, cargo: &Cargo, units: u32, km: f64) -> f64 {
        let job = wts_economy::JobInputs {
            kind: wts_economy::JobKind::Quick,
            units,
            distance_km: km.max(0.0).trunc() as u32,
            urgency: 0,
            ferry_price: 0,
            cargo: wts_economy::CargoPay { unit_reward_per_km: cargo.unit_reward_per_km, fragility: cargo.fragility, valuable: cargo.valuable, adr_class: cargo.adr_class },
        };
        wts_economy::pay(&self.money, &job, 0, &wts_economy::Skills::default()).total() as f64
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn defs() -> Defs {
        let economy = Economy { fixed_revenue: 600.0, revenue_coef_per_km: 0.9, revenue_per_km_base: 15.0, avg_speed_kph: 62.0, from_game: false };
        let money = wts_economy::EconomyDefs { fixed_revenue: 600.0, revenue_coef_per_km: 0.9, driver_revenue_coef_per_km: 0.67, minimal_driver_salary: 350.0, ..Default::default() };
        Defs { cargoes: BTreeMap::new(), trailers: Vec::new(), assets: Vec::new(), stock: None, companies: BTreeMap::new(), economy, money, variants: Vec::new(), cargo_trailers: BTreeMap::new(), mass_limits: BTreeMap::new() }
    }

    fn cargo(unit_reward_per_km: f32) -> Cargo {
        Cargo { token: String::new(), volume: 1.0, mass: 1.0, unit_reward_per_km, fragility: 0.0, body_types: Vec::new(), valuable: false, adr_class: 0, prob_coef: 1.0, min_km: 0, max_km: 0, overweight: false, oversize: false }
    }

    #[test]
    fn cargo_fragility_defaults_only_when_absent() {
        let missing = Unit::default();
        let explicit_zero = Unit { attributes: vec![("fragility".into(), "0".into())], ..Unit::default() };
        let explicit_value = Unit { attributes: vec![("fragility".into(), "0.5".into())], ..Unit::default() };
        assert_eq!(cargo_fragility(&missing), DEFAULT_CARGO_FRAGILITY);
        assert_eq!(cargo_fragility(&explicit_zero), 0.0);
        assert_eq!(cargo_fragility(&explicit_value), 0.5);
    }

    #[test]
    fn pay_is_whole_dollars_over_whole_km() {
        // economy-complete 0.3 item 1, Quick Jobs (kind 0): P0 = the minimal driver salary 350,
        // P1 = trunc(16 * 0.7 * 500 * 0.67) = 3752 over D = 500 whole km.
        let d = defs();
        assert_eq!(d.pay(&cargo(0.7), 16, 500.7), 4102.0);
        // A fraction of a dollar is cut, not kept: 3 * 0.33 * 7 * 0.67 = 4.6431 -> 4.
        assert_eq!(d.pay(&cargo(0.33), 3, 7.9), 354.0);
        // Under one whole kilometre the distance part is zero.
        assert_eq!(d.pay(&cargo(0.7), 16, 0.6), 350.0);
    }
}
