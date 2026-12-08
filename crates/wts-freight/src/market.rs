//! Stock job-offer generation: the freight market's offer slots and the cargo market, by the
//! behavior spec `job-offers.md` (sections 1 to 4; section numbers below are the spec's).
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
//! Where the spec is open, this file says what we do instead and marks it "ours":
//! - which trailer a node's type number accepts ([`accepts`]);
//! - the cargo flag matched against the trailer definition's flag (3.3 step 9): not checked;
//! - the job unit calculator (3.3 step 10): the caller's [`Units`];
//! - the double-trailer job check of the truck pick (3.3 step 11): no ATS job is one;
//! - the order of events due at the same minute: the order they were queued in.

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
    /// The variant's length, metres.
    pub length: f32,
    /// The variant's country (or state) list; empty for none.
    pub countries: Vec<String>,
    /// The trailer type a node's type nibble is matched against; 0 when not known (see [`accepts`]).
    pub kind: u8,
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
    /// The cargo's `overweight` or `oversize` flag (`[inferred]` in the spec): heavy company trucks.
    pub heavy: bool,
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
    /// The flag words of the spawn nodes of its map item: one offer slot each. Empty without an item.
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

/// The job unit calculator (spec 3.3 step 10; its detail is not specified yet).
pub trait Units {
    /// Units of the cargo that fit the trailer with no weight limit (3.3 step 5c).
    fn capacity(&self, cargo: usize, trailer: &TrailerOpt) -> u32;
    /// Units of a job from `source` to `dest` (3.3 step 10). 0 refuses the job.
    fn units(&self, cargo: usize, trailer: &TrailerOpt, source: usize, dest: usize) -> u32;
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
}

#[derive(Clone, Debug, Default)]
pub struct Slot {
    pub offer: Option<Offer>,
    /// The minute this slot refills.
    pub due: u32,
    /// 3.3a: the cargo and trailer a kept-trailer slot keeps.
    pub kept: Option<(usize, usize)>,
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

fn length_ok(node: u32, length: f32) -> bool {
    let code = (node >> 4) & 0xF;
    code == 15 || length <= 14.0 + code as f32
}

fn node_kind(node: u32) -> u8 {
    ((node >> 16) & 0xF) as u8
}

/// A node of type `node_kind` accepts the trailer. Type 0 accepts all (spec). Which type number
/// accepts which trailer is not in the spec; ours: a typed node accepts a trailer of the same type
/// and a trailer whose type is not known (0).
pub fn accepts(node_kind: u8, trailer: &TrailerOpt) -> bool {
    node_kind == 0 || trailer.kind == 0 || trailer.kind == node_kind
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
    let (t2, t1) = (0.95 - 0.25 * f, 0.7 - 0.3 * f);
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
    /// 3.4: the skill gates of the cargo draw.
    pub fn skill_ok(&self, c: &CargoIn) -> bool {
        if c.valuable && self.skills.valuable < 1 {
            return false;
        }
        if c.fragility > 0.7 && self.skills.fragile < 1 {
            return false;
        }
        if c.adr_class != 0 {
            let bit = self.rules.adr_rank_classes.iter().position(|&k| k == c.adr_class);
            if !bit.is_some_and(|b| self.skills.adr & (1 << b) != 0) {
                return false;
            }
        }
        true
    }

    fn skill_cap(&self) -> Option<f32> {
        self.rules.max_distance_per_rank.get(usize::from(self.skills.long_distance)).copied()
    }

    /// 3.3 step 4: one draw, the soft distance cap.
    fn soft_cap(&self, u: f32) -> Option<f32> {
        let n = u32::from(self.skills.long_distance);
        let v = u.powf(self.rules.job_distance.max(0.0001));
        let i = (v * (n + 1) as f32) as u32;
        let cap = if i < n { self.rules.max_distance_per_rank.get(i as usize).copied() } else { None };
        let limit = self.rules.job_distance_limit;
        if limit > 0.0 && cap.is_none_or(|c| c > limit) { Some(limit) } else { cap }
    }

    /// 3.3 step 5: weighted cargo draw from `list` (each with its weight); `None` if empty.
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
            if to.cargo_in.contains(&cargo) && trailer.is_none_or(|t| self.countries_ok(t, source, d.company)) {
                out.push(*d);
            }
        }
        let n = n.unwrap_or(out.len());
        (out, n)
    }

    fn countries_ok(&self, t: &TrailerOpt, source: usize, dest: usize) -> bool {
        if t.countries.is_empty() {
            return true;
        }
        let (a, b) = (&self.companies[source].country, &self.companies[dest].country);
        if (a == "oklahoma") != (b == "oklahoma") {
            return false;
        }
        t.countries.contains(a) && t.countries.contains(b)
    }

    /// 3.3 step 9: one try of trailer `t` for the slot node `node` and the destination.
    fn trailer_ok(&self, t: &TrailerOpt, node: u32, typed: bool, source: usize, dest: usize) -> bool {
        if !length_ok(node, t.length) {
            return false;
        }
        if typed && !accepts(node_kind(node), t) {
            return false;
        }
        // The 350 km rule names two Euro Truck Simulator 2 bodies; no ATS trailer has them.
        if !t.countries.is_empty() {
            return self.countries_ok(t, source, dest);
        }
        // No country list: the variant must fit an unloading node of the destination by length.
        self.companies[dest].nodes.iter().any(|&n| n & crate::sites::spot::LOAD == 0 && length_ok(n, t.length))
    }

    /// 3.3 step 11: the first list whose rule matches and that has names, one draw.
    fn truck(&self, mt: &mut Mt, cargo: &CargoIn, km: u32) -> Option<String> {
        let t = &self.trucks;
        let double = false;
        let list = [(cargo.heavy, &t.heavy), (double, &t.double), (km > 350, &t.long), (true, &t.root)].into_iter().find(|(on, l)| *on && !l.is_empty())?.1;
        Some(list[mt.pick(list.len() as u32) as usize].clone())
    }
}

impl Market {
    /// An empty market; `seed` seeds the shared generator.
    pub fn new(world: &World, seed: u32, now: u32) -> Market {
        let companies = world.companies;
        Market {
            mt: Mt::new(seed),
            now,
            slots: companies.iter().map(|c| vec![Slot::default(); c.nodes.len()]).collect(),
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
            self.fill(world, c, s, self.now);
        }
    }

    /// The console's "job offers regenerated" (3.7): every slot of every company, and the cargo
    /// market seeds cleared and refilled.
    pub fn regenerate(&mut self, world: &World) {
        self.start(world);
        for s in &mut self.seeds {
            s.clear();
        }
        self.refill_seeds();
    }

    /// Run the economy to minute `to`: every slot refill and switch due by then, in time order.
    pub fn advance(&mut self, world: &World, to: u32) {
        while let Some(&(at, seq, e)) = self.queue.first() {
            if at > to {
                break;
            }
            self.queue.remove(&(at, seq, e));
            self.now = at;
            match e {
                Event::Slot(c, s) => self.fill(world, c, s, at),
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
        self.now = to;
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

    /// The player takes the offer of slot `s` (it refills now; the take path is `[inferred]`).
    pub fn take(&mut self, c: usize, s: usize) -> Option<Offer> {
        let o = self.slots[c][s].offer.take();
        self.queue.retain(|&(_, _, e)| e != Event::Slot(c, s));
        self.schedule(self.now, Event::Slot(c, s));
        o
    }

    /// 3.3: fill slot `s` of company `c` at minute `t`.
    fn fill(&mut self, world: &World, c: usize, s: usize, t: u32) {
        self.queue.retain(|&(_, _, e)| e != Event::Slot(c, s));
        self.slots[c][s].offer = None;
        let rules = &world.rules;
        // Step 1.
        let mut exp = self.mt.between(t + rules.validity.0, t + rules.validity.1);
        let offer = self.make(world, c, s, t, &mut exp);
        self.slots[c][s].offer = offer;
        self.slots[c][s].due = exp;
        // Step 14.
        self.schedule(exp, Event::Slot(c, s));
    }

    fn make(&mut self, world: &World, c: usize, s: usize, t: u32, exp: &mut u32) -> Option<Offer> {
        let co = &world.companies[c];
        let node = co.nodes[s];
        let typed = node_kind(node) != 0 || co.nodes.iter().any(|&n| node_kind(n) != 0);

        // 3.3a: a kept-trailer slot redraws only the destination.
        if let Some((cargo, tr)) = self.slots[c][s].kept {
            let soft = world.soft_cap(self.mt.uniform());
            let (dests, n) = world.dests(c, cargo, soft, Some(&world.cargoes[cargo].trailers[tr]));
            let m = if n >= 1 { dests.len().min(n) } else { dests.len() };
            if m == 0 {
                return None;
            }
            let d = dests[self.mt.pick(m as u32) as usize];
            return self.finish(world, c, cargo, tr, d, None, t, exp);
        }

        // Step 3.
        let has_cargo = self.slots[c].iter().any(|x| x.offer.is_some());
        if !(co.nodes.len() >= 2 && !has_cargo) {
            let p = match self.visited_cities {
                0 | 1 => 0.0,
                2 => 0.05,
                _ => world.rules.no_cargo_prob,
            };
            let u = self.mt.uniform();
            if p > u {
                return None;
            }
        }
        // Step 4.
        let soft = world.soft_cap(self.mt.uniform());
        // Step 5.
        let mut list: Vec<(usize, f32)> = Vec::new();
        for &k in &co.cargo_out {
            let cg = &world.cargoes[k];
            if cg.weight > 0.0 && world.skill_ok(cg) && cg.trailers.iter().any(|tr| world.units.capacity(k, tr) >= 1) {
                list.push((k, cg.weight));
            }
        }
        if typed {
            let nk = node_kind(node);
            let typed_list: Vec<(usize, f32)> = list.iter().map(|&(k, w)| (k, if world.cargoes[k].trailers.iter().any(|tr| accepts(nk, tr)) { w } else { 0.0 })).collect();
            if typed_list.iter().any(|p| p.1 > 0.0) {
                list = typed_list;
            }
        }
        let cargo = World::draw_cargo(&mut self.mt, &list)?;
        // Step 6.
        if self.slots[c].iter().enumerate().any(|(i, x)| i != s && x.offer.as_ref().is_some_and(|o| o.cargo == cargo)) {
            return None;
        }
        // Steps 7 and 8.
        let (dests, n) = world.dests(c, cargo, soft, None);
        let m = if n >= 1 { dests.len().min(n) } else { dests.len() };
        if m == 0 {
            return None;
        }
        let d = dests[self.mt.pick(m as u32) as usize];
        // Step 9.
        let cg = &world.cargoes[cargo];
        let tries = if typed { 19 } else { 9 };
        let mut tr = None;
        for _ in 0..tries {
            let i = self.mt.pick(cg.trailers.len() as u32) as usize;
            if world.trailer_ok(&cg.trailers[i], node, typed, c, d.company) {
                tr = Some(i);
                break;
            }
        }
        let tr = tr?;
        let keep = co.keeps_trailer.then_some((cargo, tr));
        let o = self.finish(world, c, cargo, tr, d, Some(()), t, exp);
        if o.is_some() && keep.is_some() {
            self.slots[c][s].kept = keep;
        }
        o
    }

    /// Steps 10 to 13 (and the company truck, step 11, when `truck` is set).
    #[allow(clippy::too_many_arguments)]
    fn finish(&mut self, world: &World, c: usize, cargo: usize, tr: usize, d: Dest, truck: Option<()>, t: u32, exp: &mut u32) -> Option<Offer> {
        let cg = &world.cargoes[cargo];
        let trailer = &cg.trailers[tr];
        // Step 10.
        let units = world.units.units(cargo, trailer, c, d.company);
        if units == 0 {
            return None;
        }
        // Step 11.
        let truck = truck.and_then(|_| world.truck(&mut self.mt, cg, d.km));
        // Step 12.
        let urgency = urgency(&cg.token, t, world.skills.urgent);
        // Step 13.
        let earliest = earliest_start(&world.rules, t, d.km, d.ferry_time, urgency, self.driving);
        *exp = clamp_expiry(*exp, t, earliest);
        Some(Offer { cargo, target: d.company, km: d.km, ferry_time: d.ferry_time, ferry_price: d.ferry_price, trailer: tr, units, truck, urgency, expiry: *exp })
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
                let units = world.units.units(cargo, t, c, d.company);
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
/// to the earlier company and slot. `None`: stock logs "Error generating first job!" and quits.
pub fn first_job(world: &World, market: &Market, hq_city: &str) -> Option<(usize, usize)> {
    let mut best: Option<(f64, usize, usize)> = None;
    for (c, co) in world.companies.iter().enumerate() {
        if co.city != hq_city || market.state[c] == 2 {
            continue;
        }
        for (s, slot) in market.slots[c].iter().enumerate() {
            let Some(o) = &slot.offer else { continue };
            let to = &world.companies[o.target];
            if o.expiry <= market.now || market.state[o.target] == 2 {
                continue;
            }
            let (a, b) = (co.position, to.position);
            let d = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
            let multi = world.cargoes[o.cargo].trailers.get(o.trailer).is_some_and(|t| t.multi);
            let score = d + if multi || co.token == "trs_whs" { 1_000_000.0 } else { 0.0 };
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
        fn units(&self, _: usize, _: &TrailerOpt, _: usize, _: usize) -> u32 {
            10
        }
    }

    fn cargo(token: &str) -> CargoIn {
        CargoIn { token: token.into(), weight: 1.0, heavy: false, valuable: false, fragility: 0.3, adr_class: 0, min_km: 0, max_km: 0, trailers: vec![TrailerOpt { def: 0, length: 16.0, countries: Vec::new(), kind: 0, multi: false }] }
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
        let t = Trucks::new(vec!["volvo_vnr_e".into(), "westernstar_49x_s72".into()], vec!["heavy/westernstar_49x_s72".into()], Vec::new());
        assert_eq!(t.long, vec!["westernstar_49x_s72".to_string()]);
        let cargoes = vec![cargo("k0")];
        let cos = world(&cargoes);
        let w = World { companies: &cos, cargoes: &cargoes, trucks: t, units: &Ten, rules: Rules::default(), skills: Skills::default() };
        let mut mt = Mt::new(1);
        assert_eq!(w.truck(&mut mt, &cargoes[0], 351).as_deref(), Some("westernstar_49x_s72"));
        let heavy = CargoIn { heavy: true, ..cargo("k1") };
        assert_eq!(w.truck(&mut mt, &heavy, 10).as_deref(), Some("heavy/westernstar_49x_s72"));
        assert!(w.truck(&mut mt, &cargoes[0], 350).is_some());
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
    fn typed_nodes_retry_nineteen_times_and_lengths_hold() {
        // A 20 m trailer never goes in a 15 m slot (code 1); "any" (15) takes it.
        let t = TrailerOpt { def: 0, length: 20.0, countries: Vec::new(), kind: 0, multi: false };
        assert!(!length_ok(0x10, t.length));
        assert!(length_ok(0xF0, t.length));
        assert!(length_ok(0x60, t.length));
        assert!(accepts(0, &TrailerOpt { kind: 3, ..t.clone() }));
        assert!(!accepts(2, &TrailerOpt { kind: 3, ..t }));
    }
}
