//! Stock job-offer generation: the freight market's offer slots and the cargo market, by the
//! behavior spec `job-offers.md` (sections 1 to 4) as corrected by `economy-complete.md` part A
//! (the "A 4.x" numbers below). The slot rules follow part A; bare numbers are job-offers.md's.
//!
//! The spec in short: every company has one offer slot per spawn node of its map item. A slot is
//! filled by draws from one shared MT19937, in company order and slot order at economy start, and
//! refilled at its own expiry minute. Urgency has its own generator seeded from the cargo token and
//! the hour; each cargo market offer has one seeded by a stored number.
//!
//! Stock seeds the shared generator from the wall clock, so its exact list can't be rebuilt; ours
//! is seeded by the caller (from the save it loads, or a given seed). Rules, draw order and
//! distributions follow the spec.
//!
//! Ferry time and price of a destination are the caller's; the cargo market is not brought up to
//! part A (economy-complete leaves it off the slice path).

use std::collections::BTreeSet;

use crate::mt::{self, Mt};
use crate::roadworks;

/// `def/economy_data.sii`, `def/skill_data.sii` and the two console variables the spec names.
#[derive(Clone, Debug)]
pub struct Rules {
    /// `cargo_validity_min` and `cargo_validity_max`, minutes.
    pub validity: (u32, u32),
    pub no_cargo_prob: f32,
    /// `simulation_avg_speed`, km/h.
    pub avg_speed: f32,
    /// `maximum_driving_time` and `sleeping_time`, minutes.
    pub max_driving: u32,
    pub sleeping: u32,
    /// `delivery_window[]` by urgency (easy, medium, urgent), minutes.
    pub delivery_window: [u32; 3],
    /// Long distance `max_distance_per_rank[]`, km (ranks 0 to 5; rank 6 has no cap).
    pub max_distance_per_rank: Vec<f32>,
    /// ADR `rank_classes[]`: the class each ADR skill bit allows.
    pub adr_rank_classes: Vec<u32>,
    /// `g_job_distance` (an exponent, floored at 0.0001) and `g_job_distance_limit` (off at <= 0).
    pub job_distance: f32,
    pub job_distance_limit: f32,
}

impl Default for Rules {
    /// The stock values the spec quotes (3.2).
    fn default() -> Rules {
        Rules {
            validity: (180, 1800),
            no_cargo_prob: 0.1,
            avg_speed: 62.0,
            max_driving: 840,
            sleeping: 600,
            delivery_window: [400, 250, 90],
            max_distance_per_rank: vec![403.0, 644.0, 1047.0, 1610.0, 2575.0, 4024.0],
            adr_rank_classes: vec![1, 2, 3, 4, 6, 8],
            job_distance: 1.0,
            job_distance_limit: -1.0,
        }
    }
}

/// The player's skills, as the save keeps them (`economy.long_dist`, `heavy` (valuable), `fragile`,
/// `urgent`, and `adr` as a bit set over ranks 1 to 6).
#[derive(Clone, Copy, Debug, Default)]
pub struct Skills {
    pub long_distance: u8,
    pub valuable: u8,
    pub fragile: u8,
    pub urgent: u8,
    pub adr: u8,
}

/// One trailer of a cargo's trailer list.
#[derive(Clone, Debug)]
pub struct TrailerOpt {
    /// The caller's trailer index (for us, into [`crate::defs::Defs::trailers`]).
    pub def: usize,
    /// The definition's length, metres (A 4.3 step 11.2: not the variant's).
    pub length: f32,
    /// The definition's `country_validity`; empty for none.
    pub countries: Vec<String>,
    /// The definition's `body_type`, matched against a node's trailer type ([`accepts`]).
    pub body: String,
    /// The variant's `oversize` flag.
    pub oversize: bool,
    /// The definition's second name part is `edryliner` or `ecoolliner`: no jobs over 350 km.
    pub short_haul: bool,
    /// The trailer definition lists more than one `mass_ratio[]` entry (doubles, triples, B-trains):
    /// the first job's 1,000,000 m penalty (first-job.md P3.1).
    pub multi: bool,
}

#[derive(Clone, Debug)]
pub struct CargoIn {
    pub token: String,
    /// `prob_coef`: the weight of the cargo draw.
    pub weight: f32,
    pub valuable: bool,
    pub fragility: f32,
    pub adr_class: u32,
    pub overweight: bool,
    pub oversize: bool,
    /// `minimum_distance` and `maximum_distance`, km; 0 for none.
    pub min_km: u32,
    pub max_km: u32,
    pub trailers: Vec<TrailerOpt>,
}

/// One entry of a company's destination list.
#[derive(Clone, Copy, Debug)]
pub struct Dest {
    pub company: usize,
    /// Road distance, whole km.
    pub km: u32,
    pub ferry_time: u32,
    pub ferry_price: u32,
}

#[derive(Clone, Debug, Default)]
pub struct CompanyIn {
    pub token: String,
    pub city: String,
    /// Country or state of the city.
    pub country: String,
    /// Where the company item stands, map metres (the first job's straight-line distance).
    pub position: [f64; 3],
    /// The flag words of the spawn nodes of its map item. Only the load points (bit 2) are offer slots, see [`CompanyIn::load_nodes`]. Empty without an item.
    pub nodes: Vec<u32>,
    /// Indices into [`World::cargoes`], in definition order.
    pub cargo_out: Vec<usize>,
    pub cargo_in: Vec<usize>,
    /// Other companies by road distance, nearest first (2 step 7).
    pub dests: Vec<Dest>,
    /// The company definition is live.
    pub live: bool,
    /// The item flag of 3.3a: offers keep their cargo and trailer across refills.
    pub keeps_trailer: bool,
    /// A two-state item (save `state` 1 or 2, 1.3 step 2): the switch duration of each state, minutes.
    pub switch: Option<(u8, [u32; 2])>,
    /// Map-item uid of the company item (the walk order of 12.13.1).
    pub uid: u64,
    /// The prefab has a `disabled_depot` link (a road-works site).
    pub timed: bool,
    /// Road-works state: 0 no timer, 1 running, 2 disabled (`roadworks::assign`).
    pub state: u8,
    /// Game minute of the first flip of a timed company.
    pub first_flip: u32,
}

impl CompanyIn {
    /// The load-point spawn nodes (flag bit 2), in item order: one offer slot each. Measured 12-12 on the stock save S1:
    /// per company the slot count equals the count of load-flagged spawn nodes, 2186 of 2186 companies, 6837 slots in all
    /// (every spawn node would give 14920).
    pub fn load_nodes(&self) -> impl Iterator<Item = u32> + '_ {
        self.nodes.iter().copied().filter(|&n| n & crate::sites::spot::LOAD != 0)
    }
}

/// The units calculator (A 4.11).
pub trait Units {
    /// Units of the cargo that fit the trailer with no country limit (the candidate check).
    fn capacity(&self, cargo: usize, trailer: &TrailerOpt) -> u32;
    /// Units of a job between the two countries (states). 0 refuses the job.
    fn units(&self, cargo: usize, trailer: &TrailerOpt, from: &str, to: &str) -> u32;
}

pub struct World<'a> {
    pub companies: &'a [CompanyIn],
    pub cargoes: &'a [CargoIn],
    /// The company truck lists of 3.3 step 11.
    pub trucks: Trucks,
    pub units: &'a dyn Units,
    pub rules: Rules,
    pub skills: Skills,
}

/// One freight market offer (save `job_offer_data`).
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub cargo: usize,
    pub target: usize,
    pub km: u32,
    pub ferry_time: u32,
    pub ferry_price: u32,
    /// Index into the cargo's [`CargoIn::trailers`].
    pub trailer: usize,
    pub units: u32,
    pub truck: Option<String>,
    pub urgency: u8,
    pub expiry: u32,
    /// D R13, D-21: set at creation when the trailer choice is a multi-trailer chain; first-job scoring adds 1,000,000 m. Runtime only.
    pub penalty: bool,
    /// D R10, D-52: the slot trailer could not be placed; the offer is out of the first-job pool. Runtime only.
    pub no_trailer: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Slot {
    pub offer: Option<Offer>,
    /// The minute this slot refills.
    pub due: u32,
    /// A 4.5: what a kept-trailer slot keeps over a refill.
    pub kept: Option<Kept>,
}

/// A 4.5: only the destination is redrawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub cargo: usize,
    /// Index into the cargo's [`CargoIn::trailers`].
    pub trailer: usize,
    pub units: u32,
    pub truck: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    Slot(usize, usize),
    Switch(usize),
}

/// The offer state of every company.
pub struct Market {
    pub mt: Mt,
    pub now: u32,
    /// `slots[company][node]`.
    pub slots: Vec<Vec<Slot>>,
    /// `cargo_offer_seeds` per company (4.1).
    pub seeds: Vec<Vec<u32>>,
    /// The length of the economy's `visited_cities` list (3.3 step 3: the empty-slot chance).
    pub visited_cities: u32,
    /// The player's driving minutes since the last sleep (3.6 P).
    pub driving: u32,
    /// Save `state` of the two-state companies.
    pub state: Vec<u8>,
    queue: BTreeSet<(u32, u64, Event)>,
    seq: u64,
}

/// Seeds in a company's cargo market queue.
pub const SEEDS: usize = 10;

/// A 4.9: the node takes a trailer of `length` metres (length code + 14 m; 29 is any).
fn length_ok(node: u32, length: f32) -> bool {
    wts_economy::offernode::length_fits(node, length)
}

/// A 4.9: the node's trailer type is the whole high half of its flag word.
fn node_type(node: u32) -> u32 {
    wts_economy::offernode::node_trailer_type(node)
}

/// A 4.9: whether a node of this trailer type takes a trailer of this `body_type`.
pub fn accepts(node_type: u32, body: &str) -> bool {
    wts_economy::offernode::type_accepts_body(node_type, body)
}

/// Urgency (3.5): one draw of an MT19937 seeded with the low 32 bits of the cargo's token plus
/// the hour of day.
pub fn urgency(cargo_token: &str, game_time: u32, urgent_rank: u8) -> u8 {
    let seed = (wts_formats::token(cargo_token) as u32).wrapping_add((game_time % 1440) / 60);
    urgency_of(Mt::new(seed).uniform(), urgent_rank)
}

/// The thresholds of 3.5 for a draw `u`.
pub fn urgency_of(u: f32, rank: u8) -> u8 {
    if rank == 0 {
        return 0;
    }
    let f = f32::from(rank) / 6.0;
    let (t2, t1) = (0.95 - 0.25 * f, 0.7 - 0.299_999_98 * f);
    if rank >= 2 && u >= t2 {
        2
    } else if u >= t1 {
        1
    } else {
        0
    }
}

/// Trip minutes, the sleep stops and the job's earliest start (`time_lower_limit`) for a job
/// started at `now` (3.6).
pub fn earliest_start(rules: &Rules, now: u32, km: u32, ferry_time: u32, urgency: u8, driving: u32) -> i64 {
    let t = (km as f32 / rules.avg_speed * 60.0) as u32 + ferry_time;
    let mut d = driving.min(rules.max_driving) + t;
    let mut sleeps = 0;
    while d > rules.max_driving {
        sleeps += rules.sleeping;
        d -= rules.max_driving;
    }
    let b = i64::from(now) + i64::from(t) + i64::from(sleeps);
    b - i64::from(rules.delivery_window[usize::from(urgency.min(2))] / 4)
}

/// 3.3 step 13: the expiry `exp` of an offer made at `now`, clamped to the job's earliest start.
pub fn clamp_expiry(exp: u32, now: u32, earliest: i64) -> u32 {
    if earliest < i64::from(exp) {
        (i64::from(now) + 5).max(earliest) as u32
    } else {
        exp
    }
}

impl World<'_> {
    /// economy-complete.md A20, A21: the skill gates of the cargo draw.
    pub fn skill_ok(&self, c: &CargoIn) -> bool {
        let cargo = wts_economy::gates::CargoTraits { valuable: c.valuable, fragility: c.fragility, adr_class: c.adr_class };
        let ranks = wts_economy::gates::Ranks { heavy: u32::from(self.skills.valuable), fragile: u32::from(self.skills.fragile), adr_bits: u32::from(self.skills.adr) };
        wts_economy::gates::cargo_allowed(&cargo, &ranks, &self.rules.adr_rank_classes, self.rules.adr_rank_classes.len() as u32)
    }

    fn skill_cap(&self) -> Option<f32> {
        self.rules.max_distance_per_rank.get(usize::from(self.skills.long_distance)).copied()
    }

    /// 3.3 step 4: one draw, the soft distance cap.
    fn soft_cap(&self, u: f32) -> Option<f32> {
        soft_cap_of(u, self.rules.job_distance, self.rules.job_distance_limit, u32::from(self.skills.long_distance), &self.rules.max_distance_per_rank)
    }

    /// A 4.3 step 8: weighted cargo draw from `list` (each with its weight); `None` if empty.
    fn draw_cargo(mt: &mut Mt, list: &[(usize, f32)]) -> Option<usize> {
        if list.is_empty() {
            return None;
        }
        let sum: f32 = list.iter().map(|p| p.1).sum();
        let mut x = mt.uniform() * sum;
        for &(c, w) in list {
            x -= w;
            if x < 0.0 {
                return Some(c);
            }
        }
        list.last().map(|p| p.0)
    }

    /// 3.3 step 7: the kept destinations of `cargo` from `source`, and the soft-cap count N.
    fn dests(&self, source: usize, cargo: usize, soft: Option<f32>, trailer: Option<&TrailerOpt>) -> (Vec<Dest>, usize) {
        let c = &self.cargoes[cargo];
        let cap = self.skill_cap();
        let mut out = Vec::new();
        let mut n = None;
        for d in &self.companies[source].dests {
            let to = &self.companies[d.company];
            if to.nodes.is_empty() || !to.live {
                continue;
            }
            let km = d.km as f32;
            if c.min_km > 0 && d.km < c.min_km {
                continue;
            }
            if (c.max_km > 0 && d.km > c.max_km) || cap.is_some_and(|cap| km > cap) {
                break;
            }
            if n.is_none() && soft.is_some_and(|s| km > s) {
                n = Some(out.len());
            }
            if to.cargo_in.contains(&cargo) && trailer.is_none_or(|t| self.country_valid(t, source, d.company, false)) {
                out.push(*d);
            }
        }
        let n = n.unwrap_or(out.len());
        (out, n)
    }

    /// A 4.10: the definition's country list, then a place of each yard long enough for it
    /// (the freight fill skips the source yard).
    pub fn country_valid(&self, t: &TrailerOpt, source: usize, dest: usize, skip_source: bool) -> bool {
        let (from, to) = (&self.companies[source], &self.companies[dest]);
        let list: Vec<&str> = t.countries.iter().map(String::as_str).collect();
        let nodes = |c: &CompanyIn, load: bool| c.nodes.iter().copied().filter(|&n| (n & crate::sites::spot::LOAD != 0) == load).collect::<Vec<u32>>();
        wts_economy::offernode::def_valid(&list, &from.country, &to.country, t.length, &nodes(from, true), &nodes(to, false), skip_source)
    }

    /// A 4.3 step 13: the heavy, double, root or long list, one draw.
    fn truck(&self, mt: &mut Mt, cargo: &CargoIn, multi: bool, km: u32) -> Option<String> {
        let t = &self.trucks;
        let list = if (cargo.overweight || cargo.oversize) && !t.heavy.is_empty() {
            &t.heavy
        } else if multi && !t.double.is_empty() {
            &t.double
        } else if km < 351 || t.long.is_empty() {
            &t.root
        } else {
            &t.long
        };
        (!list.is_empty()).then(|| list[mt.pick(list.len() as u32) as usize].clone())
    }
}

impl Market {
    /// An empty market; `seed` seeds the shared generator.
    pub fn new(world: &World, seed: u32, now: u32) -> Market {
        let companies = world.companies;
        Market {
            mt: Mt::new(seed),
            now,
            slots: companies.iter().map(|c| vec![Slot::default(); c.load_nodes().count()]).collect(),
            seeds: vec![Vec::new(); companies.len()],
            visited_cities: 0,
            driving: 0,
            state: companies.iter().map(|c| if c.state != 0 { c.state } else { c.switch.map_or(0, |s| s.0) }).collect(),
            queue: BTreeSet::new(),
            seq: 0,
        }
    }

    /// A market read from a save (`save-format.md` 5: offers load, they are not regenerated):
    /// `slots[company][node]` with each slot's refill minute (its `economy_event` time), and the
    /// cargo market seeds. Each slot refills at its `due` minute; `seed` seeds the shared
    /// generator for those refills (stock seeds it from the clock, ours from the caller).
    pub fn restore(world: &World, seed: u32, now: u32, slots: Vec<Vec<Slot>>, seeds: Vec<Vec<u32>>) -> Market {
        let mut m = Market::new(world, seed, now);
        assert_eq!(slots.len(), world.companies.len(), "one slot list per company");
        m.slots = slots;
        m.seeds = seeds;
        for c in 0..m.slots.len() {
            for s in 0..m.slots[c].len() {
                let due = m.slots[c][s].due;
                m.schedule(due, Event::Slot(c, s));
            }
        }
        m
    }

    /// Each slot's refill minute: what a save writes as the slot's `economy_event`.
    pub fn events(&self) -> impl Iterator<Item = (u32, usize, usize)> + '_ {
        self.queue.iter().filter_map(|&(at, _, e)| match e {
            Event::Slot(c, s) => Some((at, c, s)),
            Event::Switch(_) => None,
        })
    }

    /// Queue company `c`'s next road-works flip at `minute` (a save's company event, `param` 2^31,
    /// save-format.md 4.6), for a market from [`Market::restore`].
    pub fn schedule_switch(&mut self, c: usize, minute: u32) {
        self.schedule(minute, Event::Switch(c));
    }

    fn schedule(&mut self, at: u32, e: Event) {
        self.seq += 1;
        self.queue.insert((at, self.seq, e));
    }

    fn unschedule(&mut self, company: usize) {
        self.queue.retain(|&(_, _, e)| match e {
            Event::Slot(c, _) | Event::Switch(c) => c != company,
        });
    }

    /// Economy start (1.3): every company in order, its switch timer, then its slots in order.
    pub fn start(&mut self, world: &World) {
        for c in 0..world.companies.len() {
            self.start_company(world, c);
        }
    }

    fn start_company(&mut self, world: &World, c: usize) {
        let co = &world.companies[c];
        // A road-works company keeps the flip it already has (12.11 step 3: nothing is scheduled
        // when the queue holds the company's state event).
        let has_flip = co.timed && self.queue.iter().any(|&(_, _, e)| e == Event::Switch(c));
        if has_flip {
            self.queue.retain(|&(_, _, e)| !matches!(e, Event::Slot(x, _) if x == c));
        } else {
            self.unschedule(c);
        }
        for s in &mut self.slots[c] {
            *s = Slot::default();
        }
        let st = self.state[c];
        if (st == 1 || st == 2) && !has_flip {
            if co.timed {
                // 12.13.1: the first flip comes from the local generator (roadworks::start), no draw here.
                self.schedule(co.first_flip, Event::Switch(c));
            } else if let Some((_, durations)) = co.switch {
                let d = durations[usize::from(st - 1)];
                let at = self.now + mt::pick(self.mt.next(), 2 * d);
                self.schedule(at, Event::Switch(c));
            }
        }
        for s in 0..self.slots[c].len() {
            self.fill(world, c, s, self.now, true);
        }
    }

    /// Regenerate-all (A 4.12): every company loses its slots and all its events, a two-state one
    /// draws its next switch, the slots are made again, and the cargo market seeds are redrawn.
    pub fn regenerate(&mut self, world: &World) {
        for c in 0..world.companies.len() {
            self.unschedule(c);
            self.slots[c].fill(Slot::default());
            let co = &world.companies[c];
            let st = self.state[c];
            let durations = if co.timed { Some([roadworks::ON, roadworks::OFF]) } else { co.switch.map(|s| s.1) };
            if let (1 | 2, Some(durations)) = (st, durations) {
                let at = self.now + mt::pick(self.mt.next(), 2 * durations[usize::from(st - 1)]);
                self.schedule(at, Event::Switch(c));
            }
            for s in 0..self.slots[c].len() {
                self.fill(world, c, s, self.now, true);
            }
        }
        for s in &mut self.seeds {
            s.clear();
        }
        self.refill_seeds();
    }

    /// Run the economy to minute `to`: every slot refill and switch due by then, in time order. The
    /// game minute is `to` throughout, while each event draws from its own time, so after a jump a
    /// slot refills again until it expires later than `to` (A 4.2, 4.6.4).
    pub fn advance(&mut self, world: &World, to: u32) {
        self.now = to;
        while let Some(&(at, seq, e)) = self.queue.first() {
            if at > to {
                break;
            }
            self.queue.remove(&(at, seq, e));
            match e {
                Event::Slot(c, s) => self.fill(world, c, s, at, false),
                Event::Switch(c) => {
                    // 12.2 and 12.11: a flip at t schedules the next at t + floor(2T u / 2^32), T = ON
                    // for the new state 1 and OFF for 2, u from the shared stream (`self.mt`).
                    // spec open: 12.2 the refused flip (retry after 30 minutes) needs the
                    // "player near or using the site" check, which the spec did not read.
                    let st = if self.state[c] == 1 { 2 } else { 1 };
                    self.state[c] = st;
                    let co = &world.companies[c];
                    let durations = if co.timed { Some([roadworks::ON, roadworks::OFF]) } else { co.switch.map(|s| s.1) };
                    if let Some(durations) = durations {
                        let d = durations[usize::from(st - 1)];
                        let at = at + mt::pick(self.mt.next(), 2 * d);
                        self.schedule(at, Event::Switch(c));
                    }
                }
            }
        }
    }

    /// The job-list filter of 10.14 / 12.2: a company in state 2 is not a source, and an offer whose
    /// target is in state 2 is hidden. Offers are still held and still drawn with state-2 targets.
    pub fn listed(&self, source: usize, offer: &Offer) -> bool {
        self.state[source] != 2 && self.state[offer.target] != 2
    }

    /// The offers of company `c` the job lists show, with their slot index; allocates nothing.
    pub fn listed_offers(&self, c: usize) -> impl Iterator<Item = (usize, &Offer)> + '_ {
        self.slots[c].iter().enumerate().filter_map(move |(s, x)| x.offer.as_ref().filter(|o| self.listed(c, o)).map(|o| (s, o)))
    }

    /// The player takes the offer of slot `s` (B 2.4): the slot is cleared and its kept trailer goes
    /// with the job; the take adds no event, so the old expiry event refills it.
    pub fn take(&mut self, c: usize, s: usize) -> Option<Offer> {
        self.slots[c][s].kept = None;
        self.slots[c][s].offer.take()
    }

    /// A 4.3: fill slot `s` of company `c` for the event time `t`. `creation` is the first fill of a
    /// new slot, which counts the empty slots differently from a refill.
    fn fill(&mut self, world: &World, c: usize, s: usize, t: u32, creation: bool) {
        // Step 4's skip flag, read before this slot is cleared: a company whose slots all stand empty
        // does not draw the empty chance. A new slot sees only the slots made so far.
        let made = if creation { &self.slots[c][..=s] } else { &self.slots[c][..] };
        let skip = made.len() > 1 && made.iter().all(|x| x.offer.is_none());
        self.queue.retain(|&(_, _, e)| e != Event::Slot(c, s));
        self.slots[c][s].offer = None;
        // Step 1.
        let mut exp = self.mt.between(t + world.rules.validity.0, t + world.rules.validity.1);
        // Step 2: a company that ships nothing gets no event.
        if world.companies[c].cargo_out.is_empty() {
            self.slots[c][s].due = exp;
            return;
        }
        let offer = self.make(world, c, s, skip, &mut exp);
        self.slots[c][s].offer = offer;
        self.slots[c][s].due = exp;
        self.schedule(exp, Event::Slot(c, s));
    }

    fn make(&mut self, world: &World, c: usize, s: usize, skip: bool, exp: &mut u32) -> Option<Offer> {
        let co = &world.companies[c];
        let node = co.load_nodes().nth(s).unwrap_or(0);

        // Step 3: a kept-trailer slot redraws only the destination.
        if let Some(k) = self.slots[c][s].kept.clone() {
            let soft = world.soft_cap(self.mt.uniform());
            let (dests, n) = world.dests(c, k.cargo, soft, Some(&world.cargoes[k.cargo].trailers[k.trailer]));
            if dests.is_empty() {
                self.slots[c][s].kept = None;
                return None;
            }
            let d = self.pick_dest(&dests, n);
            return Some(self.finish(world, k, d, exp));
        }

        // Step 4.
        if !skip {
            let p = match self.visited_cities {
                0 | 1 => 0.0,
                2 => 0.5 * world.rules.no_cargo_prob,
                _ => world.rules.no_cargo_prob,
            };
            if p > self.mt.uniform() {
                return None;
            }
        }
        // Step 5.
        let list: Vec<(usize, f32)> = co
            .cargo_out
            .iter()
            .map(|&k| (k, &world.cargoes[k]))
            .filter(|&(k, cg)| cg.weight > 0.0 && world.skill_ok(cg) && cg.trailers.iter().any(|tr| world.units.capacity(k, tr) >= 1))
            .map(|(k, cg)| (k, cg.weight))
            .collect();
        if list.is_empty() {
            return None;
        }
        // Step 7: once per fill.
        let soft = world.soft_cap(self.mt.uniform());
        let mut slot_type = node_type(node);
        let mut typed = slot_type != 0 || co.nodes.iter().any(|&n| node_type(n) != 0);
        // Steps 6, 8 and 9: at most 9 attempts.
        for _ in 0..9 {
            let mut weights = Vec::with_capacity(list.len());
            for &(k, w) in &list {
                let trailers = &world.cargoes[k].trailers;
                let takes = |kind: u32| trailers.iter().any(|tr| accepts(kind, &tr.body));
                let w = if takes(slot_type) {
                    w
                } else if trailers.iter().any(|tr| tr.body.is_empty()) || co.nodes.iter().any(|&n| n & crate::sites::spot::LOAD != 0 && takes(node_type(n))) {
                    0.0
                } else {
                    // No load place of the yard takes it: type rules are off for the rest of the fill.
                    (slot_type, typed) = (0, false);
                    w
                };
                weights.push((k, w));
            }
            if weights.iter().all(|p| p.1 <= 0.0) {
                weights.clone_from(&list);
            }
            let cargo = World::draw_cargo(&mut self.mt, &weights)?;
            if self.slots[c].iter().enumerate().any(|(i, x)| i != s && x.offer.as_ref().is_some_and(|o| o.cargo == cargo)) {
                continue;
            }
            let (dests, n) = world.dests(c, cargo, soft, None);
            if dests.is_empty() {
                continue;
            }
            // Step 10.
            let d = self.pick_dest(&dests, n);
            // Step 11.
            let cg = &world.cargoes[cargo];
            for _ in 0..if typed { 19 } else { 9 } {
                let i = self.mt.pick(cg.trailers.len() as u32) as usize;
                let tr = &cg.trailers[i];
                if cg.oversize != tr.oversize || !length_ok(node, tr.length) || (typed && !accepts(slot_type, &tr.body)) || (d.km > 350 && tr.short_haul) || !world.country_valid(tr, c, d.company, true) {
                    continue;
                }
                let units = world.units.units(cargo, tr, &co.country, &world.companies[d.company].country);
                if units == 0 {
                    return None;
                }
                // Steps 13 and 14.
                let truck = world.truck(&mut self.mt, cg, tr.multi, d.km);
                let kept = Kept { cargo, trailer: i, units, truck };
                if co.keeps_trailer {
                    self.slots[c][s].kept = Some(kept.clone());
                }
                return Some(self.finish(world, kept, d, exp));
            }
            return None;
        }
        None
    }

    /// A 4.3 step 10: uniform among the first N when the soft cap leaves some out, else among all.
    fn pick_dest(&mut self, dests: &[Dest], n: usize) -> Dest {
        let m = if n >= 1 { dests.len().min(n) } else { dests.len() };
        dests[self.mt.pick(m as u32) as usize]
    }

    /// A 4.3 steps 15 to 17: urgency, the time limits at the current game minute and the clamp.
    fn finish(&mut self, world: &World, job: Kept, d: Dest, exp: &mut u32) -> Offer {
        let urgency = urgency(&world.cargoes[job.cargo].token, self.now, world.skills.urgent);
        let earliest = earliest_start(&world.rules, self.now, d.km, d.ferry_time, urgency, self.driving);
        *exp = clamp_expiry(*exp, self.now, earliest);
        Offer { cargo: job.cargo, target: d.company, km: d.km, ferry_time: d.ferry_time, ferry_price: d.ferry_price, trailer: job.trailer, units: job.units, truck: job.truck, urgency, expiry: *exp, penalty: world.cargoes[job.cargo].trailers.get(job.trailer).is_some_and(|t| t.multi), no_trailer: false }
    }

    /// 4.1: drop the expired cargo market seeds (keeping the order) and append new ones up to
    /// [`SEEDS`], each `now + 180 + floor(1620 * r / 2^32)`.
    pub fn refill_seeds(&mut self) {
        let now = self.now;
        for seeds in &mut self.seeds {
            refill(seeds, now, &mut self.mt, (180, 1800));
        }
    }

    /// 4.2: the cargo market offers of company `c` for the player's trailer `trailer` (as one
    /// [`TrailerOpt`] of the trailer list of each cargo it can carry, by `fits`). One per seed;
    /// `None` where nothing fits.
    pub fn cargo_market(&self, world: &World, c: usize, fits: &dyn Fn(usize) -> Option<TrailerOpt>) -> Vec<Option<CargoOffer>> {
        let co = &world.companies[c];
        if self.state[c] == 2 {
            return vec![None; self.seeds[c].len()];
        }
        let list: Vec<(usize, f32, TrailerOpt)> = co
            .cargo_out
            .iter()
            .filter_map(|&k| {
                let cg = &world.cargoes[k];
                let t = fits(k)?;
                (cg.weight > 0.0 && world.skill_ok(cg) && world.units.capacity(k, &t) >= 1).then_some((k, cg.weight, t))
            })
            .collect();
        let weights: Vec<(usize, f32)> = list.iter().map(|p| (p.0, p.1)).collect();
        self.seeds[c]
            .iter()
            .map(|&seed| {
                let mut mt = Mt::new(seed);
                let cargo = World::draw_cargo(&mut mt, &weights)?;
                let t = &list.iter().find(|p| p.0 == cargo)?.2;
                let soft = world.soft_cap(mt.uniform());
                let (dests, n) = world.dests(c, cargo, soft, Some(t));
                let m = if n >= 1 { dests.len().min(n) } else { dests.len() };
                if m == 0 {
                    return None;
                }
                let d = dests[mt.pick(m as u32) as usize];
                let units = world.units.units(cargo, t, &co.country, &world.companies[d.company].country);
                if units == 0 {
                    return None;
                }
                let urgency = urgency_of(mt.uniform(), world.skills.urgent);
                (self.state[d.company] != 2).then_some(CargoOffer { cargo, target: d.company, km: d.km, units, urgency, expiry: seed })
            })
            .collect()
    }
}

/// The company's id in a save: `<token>.<city>` (the unit is `company.volatile.<id>`).
pub fn company_id(c: &CompanyIn) -> String {
    format!("{}.{}", c.token, c.city)
}

/// The first job of a new career (`first-job.md` 2.2 step 1): of the unexpired offers of every company in
/// `hq_city`, the one whose destination company stands nearest in a straight line
/// (`first_job_preferred_radius` 0), an offer on a multi-trailer definition or from a source named
/// `trs_whs` scored 1,000,000 m further (P3.1); ties go
/// to the earlier company and slot (firstjob-complete D R9, D R10, D R11, D R12, D R13, D R14, D-18, D-19, D-20, D-21).
/// `None`: stock logs "Error generating first job!" and quits (D R23).
pub fn first_job(world: &World, market: &Market, hq_city: &str) -> Option<(usize, usize)> {
    let mut best: Option<(f64, usize, usize)> = None;
    for (c, co) in world.companies.iter().enumerate() {
        if co.city != hq_city || market.state[c] == 2 {
            continue;
        }
        for (s, slot) in market.slots[c].iter().enumerate() {
            let Some(o) = &slot.offer else { continue };
            let to = &world.companies[o.target];
            if o.expiry <= market.now || o.no_trailer || market.state[o.target] == 2 {
                continue;
            }
            let (a, b) = (co.position, to.position);
            let d = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
            let score = d + if o.penalty || co.token == "trs_whs" { 1_000_000.0 } else { 0.0 };
            if best.is_none_or(|b| score < b.0) {
                best = Some((score, c, s));
            }
        }
    }
    best.map(|b| (b.1, b.2))
}

/// 4.1 on one company's queue.
pub fn refill(seeds: &mut Vec<u32>, now: u32, mt: &mut Mt, validity: (u32, u32)) {
    // A seed at the current minute has expired too (S2: seed 7988 gone in the save at 7988).
    seeds.retain(|&s| s > now);
    while seeds.len() < SEEDS {
        seeds.push(mt.between(now + validity.0, now + validity.1));
    }
}

/// The company truck names of 3.3 step 11: file stems of `/def/vehicle/truck_company/*.sii`
/// (root), its `heavy/` and `double/` folders (named `heavy/<stem>`, `double/<stem>`), and the
/// long list: root without the electric trucks.
#[derive(Clone, Debug, Default)]
pub struct Trucks {
    pub root: Vec<String>,
    pub heavy: Vec<String>,
    pub double: Vec<String>,
    pub long: Vec<String>,
}

/// Names the long list leaves out (3.3 step 11).
pub const ELECTRIC: [&str; 4] = ["daf_xf_electric", "renault_etech_t", "scania_s_2024e", "volvo_vnr_e"];

impl Trucks {
    pub fn new(root: Vec<String>, heavy: Vec<String>, double: Vec<String>) -> Trucks {
        let long = root.iter().filter(|n| !ELECTRIC.iter().any(|e| n.contains(e))).cloned().collect();
        Trucks { root, heavy, double, long }
    }
}

/// One cargo market offer (4.2).
#[derive(Clone, Debug, PartialEq)]
pub struct CargoOffer {
    pub cargo: usize,
    pub target: usize,
    pub km: u32,
    pub units: u32,
    pub urgency: u8,
    /// The seed: also the minute the offer expires.
    pub expiry: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Units by trailer volume only: 10 a trailer.
    struct Ten;
    impl Units for Ten {
        fn capacity(&self, _: usize, _: &TrailerOpt) -> u32 {
            10
        }
        fn units(&self, _: usize, _: &TrailerOpt, _: &str, _: &str) -> u32 {
            10
        }
    }

    fn cargo(token: &str) -> CargoIn {
        CargoIn { token: token.into(), weight: 1.0, overweight: false, oversize: false, valuable: false, fragility: 0.3, adr_class: 0, min_km: 0, max_km: 0, trailers: vec![trailer("dryvan", 16.0)] }
    }

    fn trailer(body: &str, length: f32) -> TrailerOpt {
        TrailerOpt { def: 0, length, countries: Vec::new(), body: body.into(), oversize: false, short_haul: false, multi: false }
    }

    /// 40 companies on a line 30 km apart; each ships and takes every cargo.
    fn world(cargoes: &[CargoIn]) -> Vec<CompanyIn> {
        let n = 40usize;
        (0..n)
            .map(|i| {
                let mut dests: Vec<Dest> = (0..n).filter(|&j| j != i).map(|j| Dest { company: j, km: (i.abs_diff(j) * 30) as u32, ferry_time: 0, ferry_price: 0 }).collect();
                dests.sort_by_key(|d| (d.km, d.company));
                CompanyIn { token: format!("c{i}"), city: format!("t{i}"), country: "nevada".into(), nodes: vec![0xF5, 0xF5, 0xF1, 0x52], cargo_out: (0..cargoes.len()).collect(), cargo_in: (0..cargoes.len()).collect(), dests, live: true, ..CompanyIn::default() }
            })
            .collect()
    }

    fn run(cargoes: &[CargoIn], companies: &[CompanyIn], skills: Skills, seed: u32) -> Market {
        let w = World { companies, cargoes, trucks: Default::default(), units: &Ten, rules: Rules::default(), skills };
        let mut m = Market::new(&w, seed, 600);
        m.start(&w);
        m.refill_seeds();
        m.advance(&w, 600 + 3 * 1440);
        m
    }

    #[test]
    fn rank_zero_caps_at_403_km_and_one_cargo_each() {
        let cargoes: Vec<CargoIn> = (0..6).map(|i| cargo(&format!("k{i}"))).collect();
        let cos = world(&cargoes);
        let m = run(&cargoes, &cos, Skills::default(), 7);
        let offers: Vec<&Offer> = m.slots.iter().flatten().filter_map(|s| s.offer.as_ref()).collect();
        // 160 slots; a refill that draws a cargo another slot of the company holds stays empty
        // (3.3 step 6), so with 6 cargoes and 4 slots many are empty.
        assert!(offers.len() > 40, "{} offers", offers.len());
        assert!(offers.iter().all(|o| o.km <= 403));
        assert!(offers.iter().any(|o| o.km > 300));
        for c in &m.slots {
            let ks: Vec<usize> = c.iter().filter_map(|s| s.offer.as_ref().map(|o| o.cargo)).collect();
            let set: BTreeSet<usize> = ks.iter().copied().collect();
            assert_eq!(set.len(), ks.len());
        }
        // Slots refill: none is due before now.
        assert!(m.slots.iter().flatten().all(|s| s.due >= m.now));
        // Rank 6 has no cap.
        let far = run(&cargoes, &cos, Skills { long_distance: 6, ..Skills::default() }, 7);
        assert!(far.slots.iter().flatten().filter_map(|s| s.offer.as_ref()).any(|o| o.km > 403));
    }

    /// Rules: economy-complete.md A20, A21.
    #[test]
    fn skill_gates() {
        let mut cargoes: Vec<CargoIn> = (0..4).map(|i| cargo(&format!("k{i}"))).collect();
        cargoes[0].valuable = true;
        cargoes[1].fragility = 0.8;
        cargoes[2].adr_class = 3;
        let cos = world(&cargoes);
        let m = run(&cargoes, &cos, Skills::default(), 3);
        assert!(m.slots.iter().flatten().filter_map(|s| s.offer.as_ref()).all(|o| o.cargo == 3));
        // ADR class 3 is skill bit 2 (rank_classes 1, 2, 3, ...).
        let m = run(&cargoes, &cos, Skills { valuable: 1, fragile: 1, adr: 0b100, ..Skills::default() }, 3);
        let seen: BTreeSet<usize> = m.slots.iter().flatten().filter_map(|s| s.offer.as_ref().map(|o| o.cargo)).collect();
        assert_eq!(seen.len(), 4);
    }

    #[test]
    fn same_seed_same_market() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let cos = world(&cargoes);
        let (a, b) = (run(&cargoes, &cos, Skills::default(), 11), run(&cargoes, &cos, Skills::default(), 11));
        let offers = |m: &Market| m.slots.iter().flatten().map(|s| s.offer.clone()).collect::<Vec<_>>();
        assert_eq!(offers(&a), offers(&b));
        assert_eq!(a.seeds, b.seeds);
        assert_ne!(offers(&a), offers(&run(&cargoes, &cos, Skills::default(), 12)));
    }

    #[test]
    fn restore_keeps_offers_and_refills_on_time() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let cos = world(&cargoes);
        let w = World { companies: &cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
        let mut a = Market::new(&w, 5, 600);
        a.start(&w);
        let mut b = Market::restore(&w, 9, 600, a.slots.clone(), a.seeds.clone());
        assert_eq!(b.events().count(), a.events().count());
        // Loaded offers stay until their own minute.
        let first = b.events().map(|e| e.0).min().unwrap();
        b.advance(&w, first - 1);
        assert_eq!(b.slots.iter().flatten().map(|s| s.offer.clone()).collect::<Vec<_>>(), a.slots.iter().flatten().map(|s| s.offer.clone()).collect::<Vec<_>>());
        b.advance(&w, first);
        assert!(b.slots.iter().flatten().all(|s| s.due > first));
    }

    fn flip_at(m: &Market, c: usize) -> Option<u32> {
        m.queue.iter().find(|&&(_, _, e)| e == Event::Switch(c)).map(|&(at, _, _)| at)
    }

    #[test]
    fn a_road_works_company_flips_at_its_minute_and_schedules_the_next() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        for (state, to_state, t) in [(1u8, 2u8, roadworks::OFF), (2, 1, roadworks::ON)] {
            let mut cos = world(&cargoes);
            // Company 0 holds the first queue sequence number, so its flip precedes any refill at 700.
            cos[0].timed = true;
            cos[0].state = state;
            cos[0].first_flip = 700;
            let w = World { companies: &cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
            let mut m = Market::new(&w, 5, 600);
            m.start(&w);
            assert_eq!(flip_at(&m, 0), Some(700));
            m.advance(&w, 699);
            assert_eq!((m.state[0], flip_at(&m, 0)), (state, Some(700)));
            let mut probe = m.mt.clone();
            m.advance(&w, 700);
            assert_eq!(m.state[0], to_state);
            // The next flip: now + floor(2T u / 2^32), T of the new state.
            assert_eq!(flip_at(&m, 0), Some(700 + mt::pick(probe.next(), 2 * t)));
            // A restart of the economy keeps the pending flip.
            let at = flip_at(&m, 0);
            m.start(&w);
            assert_eq!(flip_at(&m, 0), at);
        }
    }

    #[test]
    fn state_2_is_hidden_as_source_and_as_target_in_the_job_lists() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let cos = world(&cargoes);
        let w = World { companies: &cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        m.refill_seeds();
        let all: Vec<(usize, usize)> = (0..cos.len()).flat_map(|c| m.listed_offers(c).map(move |(s, _)| (c, s)).collect::<Vec<_>>()).collect();
        let held = m.slots.iter().flatten().filter(|s| s.offer.is_some()).count();
        assert_eq!(all.len(), held);
        // Source in state 2: none of its offers is listed, and its cargo market is empty.
        let src = (0..cos.len()).find(|&c| m.slots[c].iter().any(|s| s.offer.is_some())).unwrap();
        let target = m.slots[src].iter().find_map(|s| s.offer.as_ref()).unwrap().target;
        m.state[src] = 2;
        assert_eq!(m.listed_offers(src).count(), 0);
        assert!(m.slots[src].iter().any(|s| s.offer.is_some()), "the offers are still held");
        assert!(m.cargo_market(&w, src, &|_| Some(w.cargoes[0].trailers[0].clone())).iter().all(Option::is_none));
        m.state[src] = 0;
        // Target in state 2: offers aimed at it are hidden, the rest stay listed.
        m.state[target] = 2;
        for c in 0..cos.len() {
            let want = m.slots[c].iter().filter_map(|s| s.offer.as_ref()).filter(|o| o.target != target).count();
            assert_eq!(m.listed_offers(c).count(), if c == target { 0 } else { want }, "company {c}");
        }
        assert!(m.slots.iter().flatten().filter_map(|s| s.offer.as_ref()).any(|o| o.target == target));
        // Cargo market offers never aim at a state-2 company.
        for c in 0..cos.len() {
            for o in m.cargo_market(&w, c, &|_| Some(w.cargoes[0].trailers[0].clone())).into_iter().flatten() {
                assert_ne!(o.target, target);
            }
        }
    }

    #[test]
    fn first_job_skips_state_2_companies() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let mut cos = world(&cargoes);
        for (i, c) in cos.iter_mut().enumerate() {
            c.position = [i as f64 * 1000.0, 0.0, 0.0];
            c.city = if i < 4 { "hq".into() } else { format!("t{i}") };
        }
        let pick = |cos: &[CompanyIn]| {
            let w = World { companies: cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
            let mut m = Market::new(&w, 5, 600);
            m.start(&w);
            first_job(&w, &m, "hq").map(|(c, s)| (c, m.slots[c][s].offer.as_ref().unwrap().target))
        };
        let (c, t) = pick(&cos).unwrap();
        cos[c].state = 2;
        assert!(pick(&cos).is_none_or(|(c2, _)| c2 != c));
        cos[c].state = 0;
        cos[t].state = 2;
        assert!(pick(&cos).is_none_or(|(_, t2)| t2 != t));
    }

    #[test]
    fn first_job_keeps_companies_our_data_calls_dead_or_nodeless() {
        // first-job.md 2.2 step 1: stock filters only on existence and state 2, not on live defs or load nodes.
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let mut cos = world(&cargoes);
        for (i, c) in cos.iter_mut().enumerate() {
            c.position = [i as f64 * 1000.0, 0.0, 0.0];
            c.city = if i < 4 { "hq".into() } else { format!("t{i}") };
        }
        let w = World { companies: &cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        let first = first_job(&w, &m, "hq").unwrap();
        let t = m.slots[first.0][first.1].offer.as_ref().unwrap().target;
        let mut cos2 = cos.clone();
        cos2[first.0].live = false;
        cos2[t].live = false;
        cos2[t].nodes.clear();
        let w2 = World { companies: &cos2, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
        assert_eq!(first_job(&w2, &m, "hq"), Some(first));
    }

    #[test]
    // firstjob-complete D R11, D R14: straight-line distance, the earlier candidate wins a tie.
    fn first_job_is_the_nearest_destination_in_the_hq_city() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let mut cos = world(&cargoes);
        for (i, c) in cos.iter_mut().enumerate() {
            c.position = [i as f64 * 1000.0, 0.0, 0.0];
            c.city = if i < 4 { "hq".into() } else { format!("t{i}") };
        }
        let w = World { companies: &cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        let (c, s) = first_job(&w, &m, "hq").unwrap();
        assert!(c < 4);
        let pick = m.slots[c][s].offer.as_ref().unwrap();
        let d = |c: usize, t: usize| (cos[c].position[0] - cos[t].position[0]).abs();
        for c2 in 0..4 {
            for x in m.slots[c2].iter().filter_map(|s| s.offer.as_ref()) {
                assert!(d(c, pick.target) <= d(c2, x.target));
            }
        }
        assert_eq!(first_job(&w, &m, "nowhere"), None);
    }

    #[test]
    fn first_job_skips_a_no_trailer_offer_and_scores_the_per_offer_penalty_flag() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let mut cos = world(&cargoes);
        for (i, c) in cos.iter_mut().enumerate() {
            c.position = [i as f64 * 1000.0, 0.0, 0.0];
            c.city = if i < 4 { "hq".into() } else { format!("t{i}") };
        }
        let w = World { companies: &cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        let (c, s) = first_job(&w, &m, "hq").unwrap();
        // firstjob-complete D-20 D-21 D 2.2 D 2.3 D R10: the "no trailer" mark takes it out of the pool.
        m.slots[c][s].offer.as_mut().unwrap().no_trailer = true;
        assert_ne!(first_job(&w, &m, "hq"), Some((c, s)));
        m.slots[c][s].offer.as_mut().unwrap().no_trailer = false;
        assert_eq!(first_job(&w, &m, "hq"), Some((c, s)));
        // D R13: the flag on the offer (not the cargo definition) is what scores 1,000,000 m.
        m.slots[c][s].offer.as_mut().unwrap().penalty = true;
        assert_ne!(first_job(&w, &m, "hq"), Some((c, s)));
    }

    #[test]
    fn first_job_passes_over_multi_trailer_offers() {
        let mut cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let mut cos = world(&cargoes);
        for (i, c) in cos.iter_mut().enumerate() {
            c.position = [i as f64 * 1000.0, 0.0, 0.0];
            c.city = if i < 4 { "hq".into() } else { format!("t{i}") };
        }
        let pick = {
            let w = World { companies: &cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
            let mut m = Market::new(&w, 5, 600);
            m.start(&w);
            let (c, s) = first_job(&w, &m, "hq").unwrap();
            m.slots[c][s].offer.as_ref().unwrap().cargo
        };
        cargoes[pick].trailers[0].multi = true;
        let w = World { companies: &cos, cargoes: &cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() };
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        let (c, s) = first_job(&w, &m, "hq").unwrap();
        let other = m.slots.iter().take(4).flatten().filter_map(|s| s.offer.as_ref()).any(|o| o.cargo != pick);
        assert!(!other || m.slots[c][s].offer.as_ref().unwrap().cargo != pick);
    }

    #[test]
    fn truck_lists() {
        let t = Trucks::new(vec!["volvo_vnr_e".into(), "westernstar_49x_s72".into()], vec!["heavy/westernstar_49x_s72".into()], vec!["double/x".into()]);
        assert_eq!(t.long, vec!["westernstar_49x_s72".to_string()]);
        let cargoes = vec![cargo("k0")];
        let cos = world(&cargoes);
        let w = World { companies: &cos, cargoes: &cargoes, trucks: t, units: &Ten, rules: Rules::default(), skills: Skills::default() };
        let mut mt = Mt::new(1);
        // A 4.3 step 13: long from 351 km (no electric truck), root below, heavy before double.
        assert_eq!(w.truck(&mut mt, &cargoes[0], false, 351).as_deref(), Some("westernstar_49x_s72"));
        let heavy = CargoIn { oversize: true, ..cargo("k1") };
        assert_eq!(w.truck(&mut mt, &heavy, true, 10).as_deref(), Some("heavy/westernstar_49x_s72"));
        assert_eq!(w.truck(&mut mt, &cargoes[0], true, 10).as_deref(), Some("double/x"));
        let seen: BTreeSet<String> = (0..60).filter_map(|_| w.truck(&mut mt, &cargoes[0], false, 350)).collect();
        assert_eq!(seen.len(), 2, "root, with the electric truck");
    }

    #[test]
    fn delivery_window_example() {
        // The spec's check (3.6): start 600, 41 km, urgency 0: trip 39, earliest start 539.
        let r = Rules::default();
        assert_eq!(earliest_start(&r, 600, 41, 0, 0, 0), 539);
        // An offer drawn to expire later is clamped to it, never below now + 5.
        assert_eq!(clamp_expiry(1500, 600, 539), 605);
        assert_eq!(clamp_expiry(1500, 600, 900), 900);
        assert_eq!(clamp_expiry(700, 600, 900), 700);
        // A long trip adds a sleep: 900 km is 870 minutes, past 840 of driving.
        assert_eq!(earliest_start(&r, 0, 900, 0, 0, 0), 870 + 600 - 100);
    }

    #[test]
    fn urgency_thresholds() {
        assert_eq!(urgency_of(0.99, 0), 0);
        // Rank 6: t2 = 0.7, t1 = 0.4.
        assert_eq!(urgency_of(0.71, 6), 2);
        assert_eq!(urgency_of(0.5, 6), 1);
        assert_eq!(urgency_of(0.3, 6), 0);
        // Rank 1 has no urgency 2.
        assert_eq!(urgency_of(0.99, 1), 1);
        // The urgency of a cargo is fixed within the hour.
        assert_eq!(urgency("flour", 600, 6), urgency("flour", 659, 6));
    }

    #[test]
    fn a4_9_node_length_codes_and_the_trailer_type_table() {
        // A 20 m trailer never goes in a 15 m slot (code 1); "any" (15) takes it.
        assert!(!length_ok(0x10, 20.0));
        assert!(length_ok(0xF0, 20.0));
        assert!(length_ok(0x60, 20.0));
        // The type is the whole high half, not its low nibble (correction C8).
        assert_eq!(node_type(0x0011_0000), 0x11);
        for (kind, yes, no) in [(1, "refrigerated", "flatbed"), (2, "gastank", "silo"), (3, "silo", "gastank"), (4, "log", "dryvan"), (5, "livestock", "log"), (6, "log", "flatbed")] {
            assert!(accepts(kind, yes) && !accepts(kind, no), "{kind}");
        }
        assert!(accepts(0, "anything") && !accepts(0x11, "dryvan"));
    }

    fn small<'a>(companies: &'a [CompanyIn], cargoes: &'a [CargoIn]) -> World<'a> {
        World { companies, cargoes, trucks: Trucks::default(), units: &Ten, rules: Rules::default(), skills: Skills::default() }
    }

    #[test]
    fn a4_3_step_2_a_company_that_ships_nothing_gets_no_event() {
        let cargoes = vec![cargo("k0")];
        let mut cos = world(&cargoes);
        cos[0].cargo_out.clear();
        let w = small(&cos, &cargoes);
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        assert!(m.events().all(|e| e.1 != 0));
        assert!(m.slots[0].iter().all(|s| s.offer.is_none()));
        assert!(m.events().any(|e| e.1 == 1));
    }

    #[test]
    fn a4_3_step_9_a_duplicate_cargo_is_drawn_again() {
        // Two slots and six cargoes, one visited city: no empty chance, and a duplicate is redrawn.
        let cargoes: Vec<CargoIn> = (0..6).map(|i| cargo(&format!("k{i}"))).collect();
        let mut cos = world(&cargoes);
        for c in &mut cos {
            c.nodes = vec![0xF5, 0xF5, 0xF1];
        }
        let w = small(&cos, &cargoes);
        let mut m = Market::new(&w, 5, 600);
        m.visited_cities = 1;
        m.start(&w);
        // A slot may stay empty (the nine attempts of step 9 can all fail); two filled slots never repeat a cargo.
        let mut pairs = 0;
        for c in &m.slots {
            if let (Some(a), Some(b)) = (c[0].offer.as_ref(), c[1].offer.as_ref()) {
                assert_ne!(a.cargo, b.cargo);
                pairs += 1;
            }
        }
        assert!(pairs >= 20, "only {pairs} companies filled both slots");
    }

    /// Measured 12-12 on the stock save S1: a company's offer slots are its load-point spawn nodes, not every spawn node.
    #[test]
    fn slots_are_the_load_point_spawn_nodes() {
        let cargoes = vec![cargo("k0")];
        let mut cos = world(&cargoes);
        cos[0].nodes = vec![0xF5, 0xF1, 0xF2, 0xF5, 0xF3];
        cos[1].nodes = vec![0xF1, 0xF2];
        let w = small(&cos, &cargoes);
        let m = Market::new(&w, 5, 600);
        assert_eq!((m.slots[0].len(), m.slots[1].len()), (2, 0));
    }

    #[test]
    fn a4_3_step_8_a_cargo_no_load_place_takes_turns_the_type_rules_off() {
        let mut cargoes = vec![cargo("k0")];
        cargoes[0].trailers = vec![trailer("flatbed", 16.0)];
        // The one load place is type 1 (vans): no load place takes the flatbed, so it is offered anyway.
        let mut cos = world(&cargoes);
        for c in &mut cos {
            c.nodes = vec![0x0001_00F5, 0xF1];
        }
        let w = small(&cos, &cargoes);
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        assert!(m.slots[0][0].offer.is_some());
        // With a second load place of type 4 the van place leaves it to that one.
        let mut cargoes = vec![cargo("k0"), cargo("k1")];
        cargoes[0].trailers = vec![trailer("flatbed", 16.0)];
        let mut cos = world(&cargoes);
        for c in &mut cos {
            c.nodes = vec![0x0001_00F5, 0x0004_00F5, 0xF1];
        }
        let w = small(&cos, &cargoes);
        for seed in 0..20 {
            let mut m = Market::new(&w, seed, 600);
            m.start(&w);
            assert!(m.slots[0][0].offer.as_ref().is_none_or(|o| o.cargo == 1), "seed {seed}");
        }
    }

    #[test]
    fn a4_6_a_jump_refills_a_slot_until_it_expires_later_than_now() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let cos = world(&cargoes);
        let w = small(&cos, &cargoes);
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        m.advance(&w, 600 + 10 * 1440);
        assert_eq!(m.now, 15000);
        assert!(m.events().count() == 80 && m.events().all(|e| e.0 > 15000));
    }

    #[test]
    fn b2_4_a_take_clears_the_slot_and_leaves_its_event() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let cos = world(&cargoes);
        let w = small(&cos, &cargoes);
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        let before: Vec<(u32, usize, usize)> = m.events().collect();
        let due = m.slots[0][0].due;
        assert!(m.take(0, 0).is_some() && m.slots[0][0].offer.is_none());
        assert_eq!(m.events().collect::<Vec<_>>(), before);
        m.advance(&w, due - 1);
        assert!(m.slots[0][0].offer.is_none());
        m.advance(&w, due);
        assert!(m.slots[0][0].due > due);
    }

    #[test]
    fn a4_5_a_kept_slot_redraws_only_the_destination() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let mut cos = world(&cargoes);
        cos[0].keeps_trailer = true;
        let w = World { trucks: Trucks::new(vec!["a".into(), "b".into(), "c".into()], Vec::new(), Vec::new()), ..small(&cos, &cargoes) };
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        let first = m.slots[0][0].offer.clone().unwrap();
        let mut targets = BTreeSet::new();
        for _ in 0..30 {
            let due = m.slots[0][0].due;
            m.advance(&w, due);
            let o = m.slots[0][0].offer.as_ref().unwrap();
            assert_eq!((o.cargo, o.trailer, o.units, &o.truck), (first.cargo, first.trailer, first.units, &first.truck));
            targets.insert(o.target);
        }
        assert!(targets.len() > 1);
    }

    #[test]
    fn a4_10_country_list_oklahoma_and_a_place_long_enough() {
        let cargoes = vec![cargo("k0")];
        let mut cos = world(&cargoes);
        cos[1].country = "utah".into();
        cos[2].country = "oklahoma".into();
        let listed = TrailerOpt { countries: vec!["nevada".into(), "oklahoma".into()], ..trailer("dryvan", 16.0) };
        let w = small(&cos, &cargoes);
        assert!(w.country_valid(&listed, 0, 3, false));
        assert!(!w.country_valid(&listed, 0, 1, false), "utah is not listed");
        assert!(!w.country_valid(&listed, 0, 2, false), "oklahoma only with oklahoma");
        // No unloading place long enough at the destination, or no load place at the source.
        cos[3].nodes = vec![0xF5, 0x11];
        cos[4].nodes = vec![0xF1];
        let w = small(&cos, &cargoes);
        let long = trailer("dryvan", 16.0);
        assert!(!w.country_valid(&long, 0, 3, false));
        assert!(!w.country_valid(&long, 4, 0, false));
        assert!(w.country_valid(&long, 4, 0, true), "the freight fill skips the source places");
    }

    #[test]
    fn a4_12_regenerate_drops_every_event_and_draws_the_next_switch() {
        let cargoes: Vec<CargoIn> = (0..5).map(|i| cargo(&format!("k{i}"))).collect();
        let mut cos = world(&cargoes);
        cos[0].timed = true;
        cos[0].state = 1;
        cos[0].first_flip = 700;
        let w = small(&cos, &cargoes);
        let mut m = Market::new(&w, 5, 600);
        m.start(&w);
        let mut probe = m.mt.clone();
        m.regenerate(&w);
        assert_eq!(flip_at(&m, 0), Some(600 + mt::pick(probe.next(), 2 * roadworks::ON)));
        assert_eq!(m.events().count(), 80);
    }
}

/// The soft distance draw (job-offers.md 3.3 step 4, oracle `ocv-jobs-softdraw`): `v = u ^ max(exponent, 0.0001)`,
/// `i = floor(v x (n + 1))`; with `i < n` the cap is `caps[i]`, else none; a limit above 0 replaces a cap above it or no cap.
/// `n` is the skill's rank count (0 never caps); `u` is `(r >> 9) x 2^-23`.
pub fn soft_cap_of(u: f32, exponent: f32, limit: f32, n: u32, caps: &[f32]) -> Option<f32> {
    let v = u.powf(exponent.max(0.0001));
    let i = (v * (n + 1) as f32) as u32;
    let cap = if i < n { caps.get(i as usize).copied() } else { None };
    if limit > 0.0 && cap.is_none_or(|c| c > limit) { Some(limit) } else { cap }
}
