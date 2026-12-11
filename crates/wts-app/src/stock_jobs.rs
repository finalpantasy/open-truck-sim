//! The job list from the stock offer generator (`wts_freight::market`, job-offers.md), behind
//! `OTS_STOCK_OFFERS=1` (job_menu.rs reads it; `freight_yard.rs` `stock_offers_env` prints it).
//! [`StockMarket`] keeps the companies' job_offer[] slots so a list row names its real company and
//! slot (the save's `company.volatile.<company_id>` and slot index) and a take empties that slot.

use std::path::Path;

use wts_formats::vfs::Vfs;
use wts_freight::defs::Defs;
use crate::ui::desktop_rules::{company_listed, CompanyFacts, MapPick};
use wts_freight::market::{self, CargoIn, CompanyIn};
use wts_freight::{market_input, market_km, offers, sites};
use wts_jobs::Jobs;

/// Map account ranks to market ranks. Ladder ranks stop at six (skills.md section 2, [data]).
pub(super) fn market_skills(skills: wts_economy::Skills) -> market::Skills {
    let rank = |value: u32| value.min(6) as u8;
    market::Skills { long_distance: rank(skills.long_distance), valuable: rank(skills.valuable), fragile: rank(skills.fragile), urgent: rank(skills.urgent), adr: skills.adr as u8 }
}

/// The picker takes its list from [`stock_offers`] (`OTS_STOCK_OFFERS=1`) instead of `offers::offers`.
pub(super) fn stock_wanted() -> bool {
    std::env::var_os("OTS_STOCK_OFFERS").is_some_and(|v| v != "0")
}

/// One live offer of a company slot, as the job list shows it.
#[allow(dead_code)] // the job menu (economy lane) reads company, slot and company_id
pub(super) struct SlotRow {
    /// Index into [`StockMarket::companies`] (and the site list).
    pub company: usize,
    /// The slot index: the save's job_offer[] index of that company.
    pub slot: usize,
    /// `<token>.<city>` (`market::company_id`); the save unit is `company.volatile.<company_id>`.
    pub company_id: String,
    /// The slot's offer as the generator drew it.
    pub offer: market::Offer,
    /// The drive and quick-job pay view of the offer.
    pub row: offers::Offer,
    /// What the generator drew, one line.
    pub line: String,
    /// `market::first_job`: the offer a new career in this city starts with.
    pub first_job: bool,
}

/// The stock market of every company: inputs read from the install and the slots the generator filled.
pub(super) struct StockMarket<'d> {
    pub companies: Vec<CompanyIn>,
    pub cargoes: Vec<CargoIn>,
    pub market: market::Market,
    trucks: market::Trucks,
    units: market_input::DefsUnits<'d>,
    fdefs: &'d Defs,
    econ: wts_economy::EconomyDefs,
    skills: market::Skills,
}

impl<'d> StockMarket<'d> {
    /// A new career at minute 600 (one visited city, skills at rank 0, `seed` low 32 bits seeding the
    /// shared generator): road-works states (`roadworks::assign`), then every company's slots filled
    /// (job-offers.md 1.3). Destination km is the yard km table (`market_km`, the GPS offer flood).
    #[allow(clippy::too_many_arguments)]
    pub fn new_career(vfs: &Vfs, jobs: &Jobs, graph: &wts_nav::Graph, fdefs: &'d Defs, fsites: &[sites::Site], nav_path: &Path, seed: u64) -> anyhow::Result<Self> {
        Self::new_career_with_skills(vfs, jobs, graph, fdefs, fsites, nav_path, seed, market::Skills::default())
    }

    /// Build the offer market with the player's applied skill ranks from the active save.
    #[allow(clippy::too_many_arguments)]
    pub fn new_career_with_skills(vfs: &Vfs, jobs: &Jobs, graph: &wts_nav::Graph, fdefs: &'d Defs, fsites: &[sites::Site], nav_path: &Path, seed: u64, skills: market::Skills) -> anyhow::Result<Self> {
        // gps-complete 12 item 17: km from the stock GPS item graph; the lane-graph table only when that graph fails.
        let table = match wts_freight::route::gps_graph(vfs, jobs) {
            Some(gps) => market_km::load_or_build_gps(&gps, fsites, jobs, &nav_path.with_extension("yardkmg"))?,
            None => {
                let cost = wts_freight::mode0::costs(graph, &wts_freight::mode0::Limits::load(vfs), &wts_freight::mode0::lane_classes(vfs), &wts_freight::mode0::Params::default());
                market_km::load_or_build(graph, &cost, fsites, jobs, &nav_path.with_extension("yardkm"))?
            }
        };
        let cargoes = market_input::cargoes(fdefs);
        let mut companies = market_input::companies(fdefs, fsites, &|a, b| table.get(a, b));
        wts_freight::roadworks::assign(&mut companies, wts_freight::roadworks::START_MINUTE);
        // The country (state) of each company's city, for trailer variants with a country list (3.3 step 9).
        let country: std::collections::HashMap<String, String> = wts_formats::defs::definitions(vfs, "/def", "city")
            .into_values()
            .map(|u| (u.short_name().rsplit('.').next().unwrap_or("").to_string(), u.get("country").unwrap_or("").trim().to_string()))
            .collect();
        for c in &mut companies {
            c.country = country.get(&c.city).cloned().unwrap_or_default();
        }
        let (trucks, units) = (market_input::trucks(vfs), market_input::DefsUnits::new(fdefs));
        let world = market::World { companies: &companies, cargoes: &cargoes, trucks: trucks.clone(), units: &units, rules: market::Rules::default(), skills };
        let mut m = market::Market::new(&world, seed as u32, 600);
        m.visited_cities = 1;
        m.start(&world);
        Ok(StockMarket { companies, cargoes, market: m, trucks, units, fdefs, econ: wts_economy::EconomyDefs::load(vfs), skills })
    }

    /// A career under way: the slots taken so far (company id, slot, minute of the take), the number
    /// of visited cities, and the minute now.
    pub fn resume(&mut self, taken: &[(String, usize, u32)], visited: usize, now: u32) {
        for (id, slot, minute) in taken {
            self.advance(*minute);
            if let Some(c) = self.companies.iter().position(|c| market::company_id(c) == *id) {
                self.take(c, *slot);
            }
        }
        self.market.visited_cities = visited as u32;
        self.advance(now.max(self.market.now));
    }

    /// The generator's view of the inputs.
    pub fn world(&self) -> market::World<'_> {
        market::World { companies: &self.companies, cargoes: &self.cargoes, trucks: self.trucks.clone(), units: &self.units, rules: market::Rules::default(), skills: self.skills }
    }

    /// Run the economy to game minute `minute`: slot refills and road-works flips due by then.
    pub fn advance(&mut self, minute: u32) {
        let world = market::World { companies: &self.companies, cargoes: &self.cargoes, trucks: self.trucks.clone(), units: &self.units, rules: market::Rules::default(), skills: self.skills };
        self.market.advance(&world, minute);
    }

    /// The player takes slot `slot` of company `company`: the slot empties and its own event refills
    /// it later. The save is not touched here (GameSave::take_job does that).
    pub fn take(&mut self, company: usize, slot: usize) -> Option<market::Offer> {
        self.market.take(company, slot)
    }

    /// The live offers of the companies in the `visited` cities, as Quick Jobs lists them
    /// (economy-complete A 5.1 and 7; sorted by pay high to low, then destination city A-Z, then the
    /// soonest expiry), priced at level 0. Expired offers and road-works sites in state 2, as source
    /// or target, are left out (12.2, 14.2). Ours, not stock: the drive starts from the source's first
    /// load place a 53 ft trailer fits (`offers::leave`, draw 0).
    pub fn quick_jobs(&self, graph: &wts_nav::Graph, fsites: &[sites::Site], visited: &[String]) -> Vec<SlotRow> {
        let world = self.world();
        let (m, fdefs, companies, cargoes) = (&self.market, self.fdefs, &self.companies, &self.cargoes);
        // The first job is looked for in the city the career starts in.
        let first = visited.first().and_then(|city| market::first_job(&world, m, city));
        let mut rows: Vec<(i64, String, u32, SlotRow)> = Vec::new();
        // desktop-jobs R20 / economy A-R5: a company in a visited city is discovered; state 2 (closed) is out; no map pick.
        let listed = |c: usize, co: &CompanyIn| {
            let facts = CompanyFacts { index: c as u32, discovered: visited.contains(&co.city), state: m.state[c], city: 0, city_group: 0 };
            company_listed(&facts, MapPick::None, 0)
        };
        for (c, comp) in companies.iter().enumerate().filter(|&(c, co)| listed(c, co)) {
            for (s, slot) in m.slots[c].iter().enumerate() {
                let Some(o) = &slot.offer else { continue };
                let target = &companies[o.target];
                if o.expiry <= m.now || m.state[o.target] == 2 {
                    continue;
                }
                let cg = &cargoes[o.cargo];
                let Some(fc) = fdefs.cargoes.get(&cg.token) else { continue };
                let trailer = cg.trailers[o.trailer].def;
                let pay = |kind| {
                    let job = wts_economy::JobInputs { kind, units: o.units, distance_km: o.km, urgency: u32::from(o.urgency), ferry_price: i64::from(o.ferry_price), cargo: wts_economy::CargoPay { unit_reward_per_km: fc.unit_reward_per_km, fragility: fc.fragility, valuable: fc.valuable, adr_class: fc.adr_class } };
                    wts_economy::pay(&self.econ, &job, 0, &wts_economy::Skills::default()).total()
                };
                let (Some((from, pickup)), Some((to, unload))) = (offers::leave(graph, &fsites[c], fdefs.trailers[trailer].length, 0), offers::arrive(graph, &fsites[o.target])) else { continue };
                let Some(road_m) = offers::road_m(graph, from, to) else { continue };
                let quick = pay(wts_economy::JobKind::Quick);
                let is_first = first == Some((c, s));
                let line = format!(
                    "{}@{} slot {s}{}: {} -> {}@{}, {} km, x{} ({:.0} kg) on {}, truck {}, urgency {}, expires {}, freight market pay {}",
                    comp.token,
                    comp.city,
                    if is_first { " (first job)" } else { "" },
                    cg.token,
                    target.token,
                    target.city,
                    o.km,
                    o.units,
                    o.units as f32 * fc.mass,
                    fdefs.trailers[trailer].name,
                    o.truck.as_deref().unwrap_or("-"),
                    o.urgency,
                    o.expiry,
                    pay(wts_economy::JobKind::FreightMarket)
                );
                let row = offers::Offer { cargo: cg.token.clone(), source: c, dest: o.target, trailer, units: o.units, cargo_kg: o.units as f32 * fc.mass, road_m, map_km: f64::from(o.km), pay: quick as f64, urgency: o.urgency, ferry_time: o.ferry_time, ferry_price: o.ferry_price, drawn: fdefs.drawable(trailer), from, to, pickup, unload };
                rows.push((quick, target.city.clone(), o.expiry, SlotRow { company: c, slot: s, company_id: market::company_id(comp), offer: o.clone(), row, line, first_job: is_first }));
            }
        }
        rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        rows.into_iter().map(|r| r.3).collect()
    }
}

/// [`StockMarket::new_career`] and [`StockMarket::quick_jobs`] of `city`, as (drive view, line, first job).
#[allow(clippy::too_many_arguments)]
pub(super) fn stock_offers(vfs: &Vfs, jobs: &Jobs, graph: &wts_nav::Graph, fdefs: &Defs, fsites: &[sites::Site], nav_path: &Path, city: &str, seed: u64) -> anyhow::Result<Vec<(offers::Offer, String, bool)>> {
    let s = StockMarket::new_career(vfs, jobs, graph, fdefs, fsites, nav_path, seed)?;
    Ok(s.quick_jobs(graph, fsites, &[city.to_string()]).into_iter().map(|r| (r.row, r.line, r.first_job)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_skill_ranks_and_adr_bits_reach_the_market() {
        let saved = wts_economy::Skills { long_distance: 5, valuable: 1, fragile: 2, urgent: 3, adr: 0b10_0101 };
        let market = market_skills(saved);
        assert_eq!(market.long_distance, 5);
        assert_eq!(market.valuable, 1);
        assert_eq!(market.fragile, 2);
        assert_eq!(market.urgent, 3);
        assert_eq!(market.adr, 0b10_0101);
        let excessive = market_skills(wts_economy::Skills { long_distance: 7, valuable: 7, fragile: 7, urgent: 7, adr: 0 });
        assert_eq!((excessive.long_distance, excessive.valuable, excessive.fragile, excessive.urgent), (6, 6, 6, 6));
    }
}
