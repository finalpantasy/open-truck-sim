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

static ACTIVE: std::sync::Mutex<Option<(wts_save::bsii::Document, bool)>> = std::sync::Mutex::new(None);

/// The stock save the session started from (econ_hook::start): the Quick Job list loads its
/// `job_offer[]` slots instead of generating offers.
pub fn remember_save(game: &wts_save::game::GameSave) {
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some((game.doc.clone(), game.is_text()));
}

fn active_save() -> Option<wts_save::game::GameSave> {
    {
        let g = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((doc, text)) = g.as_ref() {
            return Some(if *text { wts_save::game::GameSave::from_text(doc.clone()) } else { wts_save::game::GameSave::new(doc.clone()) });
        }
    }
    // Test hook, explicit: `OTS_OFFER_SAVE=<game.sii>` lists that stock save's offers in a run that has no
    // profile (the menu script runs only without a loaded save).
    let path = std::env::var_os("OTS_OFFER_SAVE")?;
    wts_save::profile::load_game_file(Path::new(&path)).ok()
}

/// What the take records of a listed offer (`save_quick::record`): every field of the row, so the
/// save's own slot matches it (`save_quick::source_offer_matches`) and the take comes from that slot.
pub(super) fn row_offer_in(sites: &[sites::Site], defs: &Defs, o: &offers::Offer, truck: Option<&str>, expiry: u32) -> crate::save::stock_take::OfferIn {
    crate::save::stock_take::OfferIn { cargo: format!("cargo.{}", o.cargo), target: format!("{}.{}", sites[o.dest].company, sites[o.dest].city), units: o.units, km: o.map_km as u32, ferry: o.ferry_time, urgency: o.urgency, variant: String::new(), trailer_definition: defs.trailers[o.trailer].name.clone(), company_truck: truck.unwrap_or_default().to_string(), expiration: expiry }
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
    /// What [`StockMarket::from_save`] could not place (mod companies, cargoes, trailers).
    pub save_misses: Vec<String>,
    /// The save's `economy.visited_cities[]` names (empty for a new career).
    pub save_visited: Vec<String>,
    /// The save's visited-city count (names or `visited_cities_count`); `None` for a new career.
    pub save_visited_count: Option<u32>,
}

/// The visited-city count after a resume: the save's own count is kept; cities reached since only add to it.
pub(super) fn resumed_visited(saved: Option<u32>, now: usize) -> u32 {
    saved.map_or(now as u32, |s| s.max(now as u32))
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
        let mut s = Self::inputs(vfs, jobs, graph, fdefs, fsites, nav_path, skills)?;
        wts_freight::roadworks::assign(&mut s.companies, wts_freight::roadworks::START_MINUTE);
        let world = s.world();
        let mut m = market::Market::new(&world, seed as u32, 600);
        m.visited_cities = 1;
        m.start(&world);
        s.market = m;
        Ok(s)
    }

    /// The market a stock save holds (save-format.md 4.6: offers load, they are not regenerated).
    /// Each `company.volatile.<id>` keeps its `job_offer[]` slots in save order, so a [`SlotRow`]'s
    /// `slot` is the save's index (what `GameSave::take_job` takes). Per slot: the `job_offer_data`
    /// fields (job-offers.md 3.1; an empty slot has `cargo: null`), and the refill minute from the
    /// `economy_event` whose `unit_link` is the company and `param` the slot index; the company's
    /// `cargo_offer_seeds[]` and `state`, and its road-works flip (event `param` 2^31, 3.9). The clock
    /// is `economy.game_time`, the empty-slot count `visited_cities[]`. `seed` seeds the refills
    /// (stock's generator state is not in the save). What the install does not have (a company, cargo,
    /// target or trailer of a mod) is left out and listed in [`StockMarket::save_misses`].
    #[allow(clippy::too_many_arguments)]
    pub fn from_save(vfs: &Vfs, jobs: &Jobs, graph: &wts_nav::Graph, fdefs: &'d Defs, fsites: &[sites::Site], nav_path: &Path, save: &wts_save::game::GameSave, seed: u64, skills: market::Skills) -> anyhow::Result<Self> {
        let mut s = Self::inputs(vfs, jobs, graph, fdefs, fsites, nav_path, skills)?;
        let err = |e: wts_save::game::Error| anyhow::anyhow!("save: {e}");
        let econ = save.first("economy").map_err(err)?;
        let now = save.int(econ, "game_time").map_err(err)? as u32;
        let visited_names: Vec<String> = match save.get(econ, "visited_cities") {
            Ok(wts_save::bsii::Value::TokenArr(a)) => a.iter().map(|&t| wts_save::bsii::token_to_string(t)).collect(),
            Ok(wts_save::bsii::Value::StrArr(a)) => a.clone(),
            _ => Vec::new(),
        };
        let visited = if visited_names.is_empty() { save.int(econ, "visited_cities_count").unwrap_or(0).max(0) as usize } else { visited_names.len() } as u32;
        let unit_name = |b: usize| match &save.doc.blocks[b] {
            wts_save::bsii::Block::Unit(u) => u.id.to_string(),
            _ => String::new(),
        };
        let by_id: std::collections::HashMap<String, usize> = s.companies.iter().enumerate().map(|(i, c)| (market::company_id(c), i)).collect();
        // (company block, param) -> event minute.
        let mut events = std::collections::HashMap::new();
        for e in save.all("economy_event") {
            let (Ok(Some(link)), Ok(param), Ok(time)) = (save.id(e, "unit_link"), save.int(e, "param"), save.int(e, "time")) else { continue };
            if let Ok(b) = save.block_of(&link) {
                events.insert((b, param), time as u32);
            }
        }
        let n = s.companies.len();
        let (mut slots, mut seeds, mut state, mut flips) = (vec![Vec::new(); n], vec![Vec::new(); n], vec![None; n], Vec::new());
        let mut misses = Vec::new();
        for cb in save.all("company") {
            let name = unit_name(cb);
            let Some(&c) = name.strip_prefix("company.volatile.").and_then(|id| by_id.get(id)) else {
                misses.push(format!("company {name}"));
                continue;
            };
            let ids = save.ids(cb, "job_offer").map_err(err)?;
            for (k, oid) in ids.iter().enumerate() {
                let ob = save.block_of(oid).map_err(err)?;
                let due = events.get(&(cb, k as i64)).copied();
                let offer = match Self::saved_offer(save, ob, &mut s.cargoes, &by_id, fdefs) {
                    Ok(o) => o,
                    Err(m) => {
                        misses.push(format!("{name} slot {k}: {m}"));
                        if due.is_none() {
                            eprintln!("stock save: {name} slot {k} cannot be placed and has no refill event; it refills now ({m})");
                        }
                        None
                    }
                };
                // No event: a live offer refills at its expiry, an empty slot now.
                let due = due.unwrap_or_else(|| offer.as_ref().map_or(now, |o| o.expiry));
                slots[c].push(market::Slot { offer, due, kept: None });
            }
            seeds[c] = match save.get(cb, "cargo_offer_seeds") {
                Ok(wts_save::bsii::Value::U32Arr(a)) => a.clone(),
                Ok(wts_save::bsii::Value::I32Arr(a)) => a.iter().map(|&x| x as u32).collect(),
                Ok(wts_save::bsii::Value::U64Arr(a)) => a.iter().map(|&x| x as u32).collect(),
                Ok(wts_save::bsii::Value::I64Arr(a)) => a.iter().map(|&x| x as u32).collect(),
                _ => Vec::new(),
            };
            state[c] = save.int(cb, "state").ok().map(|x| x as u8);
            if let Some(&t) = events.get(&(cb, 1i64 << 31)) {
                flips.push((c, t));
            }
        }
        let world = s.world();
        let mut m = market::Market::restore(&world, seed as u32, now, slots, seeds);
        m.visited_cities = visited;
        for (c, st) in state.into_iter().enumerate() {
            if let Some(st) = st {
                m.state[c] = st;
            }
        }
        for (c, t) in flips {
            m.schedule_switch(c, t);
        }
        s.market = m;
        s.save_misses = misses;
        s.save_visited = visited_names;
        s.save_visited_count = Some(visited);
        Ok(s)
    }

    /// The market of the active stock save (`remember_save`), or `None` for a new career or a save
    /// whose companies hold no `job_offer[]` slots (a profile that never played: `job_offer: 0`).
    #[allow(clippy::too_many_arguments)]
    pub fn from_active(vfs: &Vfs, jobs: &Jobs, graph: &wts_nav::Graph, fdefs: &'d Defs, fsites: &[sites::Site], nav_path: &Path, seed: u64, skills: market::Skills) -> anyhow::Result<Option<Self>> {
        let Some(save) = active_save() else { return Ok(None) };
        let s = Self::from_save(vfs, jobs, graph, fdefs, fsites, nav_path, &save, seed, skills)?;
        Ok(s.market.slots.iter().any(|v| !v.is_empty()).then_some(s))
    }

    /// One `job_offer_data` unit: `Ok(None)` for an empty slot, `Err` for an offer the install cannot place.
    fn saved_offer(save: &wts_save::game::GameSave, ob: usize, cargoes: &mut [CargoIn], by_id: &std::collections::HashMap<String, usize>, fdefs: &Defs) -> Result<Option<market::Offer>, String> {
        let text = |f: &'static str| save.text(ob, f).unwrap_or_default();
        let int = |f: &'static str| save.int(ob, f).unwrap_or(0);
        let cargo = text("cargo");
        let cargo = cargo.strip_prefix("cargo.").unwrap_or(&cargo);
        if cargo.is_empty() || cargo == "null" {
            return Ok(None);
        }
        let ci = cargoes.iter().position(|c| c.token == cargo).ok_or_else(|| format!("cargo {cargo}"))?;
        let target = text("target");
        let ti = *by_id.get(target.as_str()).ok_or_else(|| format!("target {target}"))?;
        let tdef = text("trailer_definition");
        let tdef = tdef.strip_prefix("trailer_def.").unwrap_or(&tdef);
        // Matched by definition; a cargo listing one definition under two variants takes the first. A
        // definition our list lacks (market_input keeps single trailers; stock also offers doubles,
        // 3.3 step 9) is added to the cargo's list, so the row still names the save's trailer.
        let trailer = match cargoes[ci].trailers.iter().position(|t| fdefs.trailers[t.def].name == tdef) {
            Some(t) => t,
            None => {
                let d = fdefs.trailers.iter().position(|t| t.name == tdef).ok_or_else(|| format!("trailer {tdef} for {cargo}"))?;
                let t = &fdefs.trailers[d];
                cargoes[ci].trailers.push(market::TrailerOpt { def: d, length: t.length, countries: t.countries.clone(), body: t.body_type.clone(), oversize: false, short_haul: matches!(t.name.split('.').nth(1), Some("edryliner" | "ecoolliner")), multi: t.mass_ratios > 1 });
                cargoes[ci].trailers.len() - 1
            }
        };
        let truck = text("company_truck");
        Ok(Some(market::Offer {
            cargo: ci,
            target: ti,
            km: int("shortest_distance_km") as u32,
            ferry_time: int("ferry_time") as u32,
            ferry_price: int("ferry_price") as u32,
            trailer,
            units: int("units_count") as u32,
            truck: (!truck.is_empty()).then_some(truck),
            urgency: int("urgency") as u8,
            expiry: int("expiration_time") as u32,
            penalty: cargoes[ci].trailers[trailer].multi,
            no_trailer: false,
        }))
    }

    /// The install's companies (destination km from the GPS offer flood), cargoes, truck lists and
    /// economy data, with an empty market.
    fn inputs(vfs: &Vfs, jobs: &Jobs, graph: &wts_nav::Graph, fdefs: &'d Defs, fsites: &[sites::Site], nav_path: &Path, skills: market::Skills) -> anyhow::Result<Self> {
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
        let market = market::Market::new(&world, 0, 600);
        Ok(StockMarket { companies, cargoes, market, trucks, units, fdefs, econ: wts_economy::EconomyDefs::load(vfs), skills, save_misses: Vec::new(), save_visited: Vec::new(), save_visited_count: None })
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
        self.market.visited_cities = resumed_visited(self.save_visited_count, visited);
        self.advance(now.max(self.market.now));
    }

    /// The market as the save's company units hold it: every slot with its refill minute, the
    /// seeds and the road-works state. The trailer variant is the first storage variant of the
    /// offer's definition (which variant stock draws is an open reader question).
    pub fn snapshot(&self, vfs: &Vfs, visited: &[String]) -> wts_save::market_units::MarketSave {
        let variants = crate::save::stock_take::variants_by_def(vfs);
        let mut companies = Vec::with_capacity(self.companies.len());
        // Economy order = ascending map item uid (job-offers-answers 5, measured on S1: 2186 of 2186). Stock hashes `companies[]` in
        // this order (company_check_hash) and resets the economy ("company mismatch") on any other (measured 12-12).
        let mut order: Vec<usize> = (0..self.companies.len()).collect();
        order.sort_by_key(|&c| self.companies[c].uid);
        for c in order {
            let co = &self.companies[c];
            let mut offers = Vec::new();
            let mut due = Vec::new();
            for slot in &self.market.slots[c] {
                due.push(slot.due);
                offers.push(slot.offer.as_ref().map(|o| {
                    let def = self.cargoes[o.cargo].trailers[o.trailer].def;
                    let name = &self.fdefs.trailers[def].name;
                    let variant = variants.get(name.as_str()).cloned().unwrap_or_else(|| "null".into());
                    wts_save::market_units::OfferUnit {
                        target: market::company_id(&self.companies[o.target]),
                        expiration: o.expiry,
                        urgency: o.urgency,
                        km: o.km,
                        ferry_time: o.ferry_time,
                        ferry_price: o.ferry_price,
                        cargo: format!("cargo.{}", self.cargoes[o.cargo].token),
                        company_truck: o.truck.clone().unwrap_or_default(),
                        trailer_variant: variant,
                        trailer_definition: format!("trailer_def.{name}"),
                        units: o.units,
                    }
                }));
            }
            companies.push(wts_save::market_units::CompanyUnit { id: market::company_id(co), offers, due, seeds: self.market.seeds[c].clone(), state: self.market.state[c], discovered: visited.contains(&co.city), check_count: wts_save::load_rules::company_check_count(&co.nodes) });
        }
        wts_save::market_units::MarketSave { owner: String::new(), companies }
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

    /// Our save of the market, read back by ours: `OTS_MARKET_OUT=<dir>` gets `game.sii` (text) for the stock game.
    /// Run: `WTS_GAME=<ats> OTS_MARKET_OUT=run/saves-b2-out cargo test -p wts-app --release market_snapshot_round_trip_env -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn market_snapshot_round_trip_env() -> anyhow::Result<()> {
        use std::sync::Arc;
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "A:/dev/stock-game/ats".into());
        let vfs = Arc::new(Vfs::open(Path::new(&game))?);
        let jobs = Jobs::new(0);
        let nav_path = wts_nav::cache::path_for(Path::new(&game))?;
        let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
        let fdefs = Defs::load(&vfs);
        let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
        let mut s = StockMarket::new_career(&vfs, &jobs, &graph, &fdefs, &fsites, &nav_path, 1)?;
        s.advance(700);
        let snap = s.snapshot(&vfs, &["bakersfield".to_string()]);
        // save-format-complete R14, [measured] on this install: the stock saves' company_check_hash, rebuilt from our list and map-item counts.
        assert_eq!(wts_save::market_units::company_check_hash(&snap.companies), 15269969790096630293, "the economy hash of the generated company list");
        let filled = snap.companies.iter().flat_map(|c| &c.offers).filter(|o| o.is_some()).count();
        let at = wts_save::game::Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let start = wts_save::first::CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 700, truck: String::new(), truck_at: at, trailer: None, job: None, face: 10, garages: wts_save::first::GARAGE_ORDER.iter().map(|c| c.to_string()).collect(), driver_pool: vec![], used: None, relations: [0; 20] };
        let mut save = wts_save::first::game(&start).map_err(|e| anyhow::anyhow!("{e}"))?;
        if let Some(out) = std::env::var_os("OTS_MARKET_OUT") {
            std::fs::create_dir_all(&out)?;
            std::fs::write(Path::new(&out).join("game-nomarket.sii"), wts_save::text::to_text(&save.doc))?;
        }
        assert!(save.set_market(&snap).map_err(|e| anyhow::anyhow!("{e}"))?);
        let text = wts_save::text::to_text(&save.doc);
        if let Some(out) = std::env::var_os("OTS_MARKET_OUT") {
            std::fs::create_dir_all(&out)?;
            std::fs::write(Path::new(&out).join("game.sii"), &text)?;
        }
        // Reload: the market read from our own file lists the same slots.
        let back = wts_save::game::GameSave::from_text(wts_save::from_text::to_document(&text).map_err(|e| anyhow::anyhow!("{e}"))?);
        let r = StockMarket::from_save(&vfs, &jobs, &graph, &fdefs, &fsites, &nav_path, &back, 1, Default::default())?;
        let (mut same, mut diff) = (0, 0);
        for (c, co) in s.companies.iter().enumerate() {
            let ci = r.companies.iter().position(|x| market::company_id(x) == market::company_id(co)).expect("company in the reload");
            for (k, slot) in s.market.slots[c].iter().enumerate() {
                let (a, b) = (&slot.offer, &r.market.slots[ci][k].offer);
                let key = |m: &StockMarket, o: &Option<market::Offer>| o.as_ref().map(|o| (m.cargoes[o.cargo].token.clone(), market::company_id(&m.companies[o.target]), o.units, o.km, o.expiry, o.urgency, o.truck.clone()));
                if key(&s, a) == key(&r, b) && slot.due == r.market.slots[ci][k].due { same += 1 } else { diff += 1 }
            }
        }
        println!("MARKET filled {filled} slots; reload: {same} slots equal, {diff} different, {} misses {:?}", r.save_misses.len(), r.save_misses.iter().take(3).collect::<Vec<_>>());
        assert_eq!(diff, 0);
        assert!(filled > 100 && r.save_misses.is_empty());
        jobs.shutdown();
        Ok(())
    }

    #[test]
    fn resume_keeps_the_saved_visited_count() {
        assert_eq!(resumed_visited(Some(7), 1), 7);
        assert_eq!(resumed_visited(Some(7), 9), 9);
        assert_eq!(resumed_visited(None, 3), 3);
    }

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
