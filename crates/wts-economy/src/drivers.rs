//! Hired drivers: pool and offers, hire, quit timers, levels and skills, pay, urgency, garage slots and the
//! delivery arithmetic of a driver's job (spec `drivers-garages.md`, settled rules only; the spec is INCOMPLETE).
//!
//! Draws come from the economy generator through [`Words`]; the caller owns the generator and its seeding
//! (`offer_seed`). Nothing here reads the clock or a file.
//!
//! Open in the spec, kept as stubs: O2 income-per-day worked example, O3 scrap order confirmation, O4 seed replay,
//! O6 the truck wear getter (wear is an input), O7 offer-list colouring, O8 operation order of the delivery
//! (taken from 6.3 as written). Quirk of 6.2 after a no-truck dismissal: see [`quit_all`].

use crate::defs::EconomyDefs;
use crate::pay::{by_rank, long_distance_step, CargoPay, JobKind, PayParts, Skills, FRAGILE_ABOVE};

/// One 32-bit word of the economy generator per call.
pub trait Words {
    fn next_word(&mut self) -> u32;
}

/// Constants of `economy_data.sii` that the driver rules read (spec 1; stock values are the defaults).
#[derive(Clone, Debug, PartialEq)]
pub struct DriverDefs {
    pub hire_cost: i64,
    pub free_driver_level_cap: u32,
    pub offer_scrap_prob: f32,
    /// Days in the file, minutes here (x 1440).
    pub quitwarn_minutes: u32,
    pub quit_minutes: u32,
    pub max_cargo_damage: f32,
    pub maintenance_cost: (f32, f32),
    pub fuel_cost_per_km: (f32, f32),
    pub xp_scale: f32,
    pub max_rank: u32,
    pub heavy_cargo_limit: f32,
    pub undrivable_wear: f32,
    /// Training policy given at hire (`balanced`).
    pub default_training_policy: u8,
}

impl Default for DriverDefs {
    fn default() -> Self {
        DriverDefs {
            hire_cost: 1500,
            free_driver_level_cap: 30,
            offer_scrap_prob: 0.5,
            quitwarn_minutes: 3 * 1440,
            quit_minutes: 5 * 1440,
            max_cargo_damage: 6.0,
            maintenance_cost: (0.9, 1.5),
            fuel_cost_per_km: (0.6, 1.0),
            xp_scale: 2.0,
            max_rank: 6,
            heavy_cargo_limit: 25000.0,
            undrivable_wear: 0.2,
            default_training_policy: 1,
        }
    }
}

/// `[a, b)` from one word (spec 6.3): `(w >> 9) * 2^-23` scaled, in f32.
pub fn range_draw(w: u32, a: f32, b: f32) -> f32 {
    let frac = (w >> 9) as f32 * (1.0 / 8_388_608.0);
    a + frac * (b - a)
}

/// Index into `n` entries from one word: `(w * n) >> 32` (spec 3.3 step 2b, 4.4).
pub fn pick_index(w: u32, n: usize) -> usize {
    ((w as u64 * n as u64) >> 32) as usize
}

/// Seed of an offer refresh: Unix seconds plus the offer count on entry (spec 3.3 step 1).
pub fn offer_seed(unix_seconds: u64, offer_count: usize) -> u32 {
    (unix_seconds as u32).wrapping_add(offer_count as u32)
}

// ---------------------------------------------------------------- level (4.3)

/// Driver level: 0 for XP 0, else the first `i` with XP below the running total of
/// `trunc(level_xp[min(i, last)] * scale)` (spec 4.3).
pub fn driver_level(level_xp: &[u32], scale: f32, xp: u64) -> u32 {
    let Some(&last) = level_xp.last() else { return 0 };
    if xp == 0 {
        return 0;
    }
    let (mut total, mut i) = (0u64, 0usize);
    loop {
        let e = level_xp.get(i).copied().unwrap_or(last);
        total += (e as f32 * scale).trunc() as u64;
        if xp < total {
            return i as u32;
        }
        i += 1;
    }
}

/// XP of a pool driver (spec 4.1): `r` a float in [0, 2), range `xp_min..xp_max`.
pub fn pool_xp(r: f32, xp_min: u64, xp_max: u64) -> u64 {
    // Widths (spec 4.1, settled): r in f32; R unsigned 32-bit then widened; sqrt, 0.5 and 1.0 in f64; r - 1 in f32 then widened;
    // the draw truncates toward zero through 64 bits and is kept as 32 bits.
    let range = xp_max.wrapping_sub(xp_min) as u32 as f64;
    let d = if r < 1.0 { (r as f64).sqrt() * range * 0.5 } else { (1.0 - ((r - 1.0) as f64).sqrt()) * range };
    (d as i64 as u32).wrapping_add(xp_min as u32) as u64
}

/// Pool XP range of a new career (spec 4.1, oracle ocv-drv-tier, -tierlim, -xpsum). `limits` = the leading numbers of
/// `level_names` (stock 0, 5, 10, 15, 20, 25, 30, 40, 50, 100); the tier of player level `L` is the last entry whose limit
/// is <= L, `n = min(limit of the next entry, cap)` (the last tier's next entry is itself), `xp_min` = trunc(level_xp[0] x
/// scale), `xp_max` = trunc(float(sum of the first n level_xp, last entry repeating) x scale).
pub fn pool_xp_range(level_xp: &[u32], limits: &[u32], player_level: u32, scale: f32, cap: u32) -> (u64, u64) {
    let at = |i: usize| level_xp.get(i).or(level_xp.last()).copied().unwrap_or(0);
    let tier = limits.iter().rposition(|&l| l <= player_level).unwrap_or(0);
    let next = limits.get(tier + 1).or(limits.last()).copied().unwrap_or(cap);
    let n = next.min(cap) as usize;
    let sum: u64 = (0..n).map(|i| at(i) as u64).sum();
    // f32 products (scale, level_xp, level sum), truncated through 64 bits and kept as 32 bits (spec 4.1).
    let t = |v: f32| v.trunc() as i64 as u32 as u64;
    (t(at(0) as f32 * scale), t(sum as f32 * scale))
}

// ---------------------------------------------------------------- skills (4.4, 6.3)

/// The six driver skills in the spec's pick order.
pub const SKILL_ORDER: [Skill; 6] = [Skill::LongDist, Skill::Heavy, Skill::Fragile, Skill::Urgent, Skill::Mechanical, Skill::Adr];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skill {
    LongDist,
    Heavy,
    Fragile,
    Urgent,
    Mechanical,
    Adr,
}

/// Ranks in [`SKILL_ORDER`] order. ADR is a class bit set; its rank is the bit count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ranks(pub [u32; 6]);

impl Ranks {
    pub fn get(&self, s: Skill) -> u32 {
        self.0[s as usize]
    }
    /// ADR class mask: rank 1 is bit 1, rank 2 is 3 (spec 4.4).
    pub fn adr_mask(&self) -> u32 {
        (1u32 << self.get(Skill::Adr)) - 1
    }
    /// Pay skills (spec 6.3 step 3): the driver's ranks as plain inputs.
    pub fn pay_skills(&self) -> Skills {
        Skills { long_distance: self.get(Skill::LongDist), valuable: self.get(Skill::Heavy), fragile: self.get(Skill::Fragile), urgent: self.get(Skill::Urgent), adr: self.get(Skill::Adr) }
    }
}

/// Skill value `k` (D-K1): smallest and largest rank fraction, `clamp(5 * (min + max), 0, 10)`.
pub fn skill_value(ranks: &[u32], max_rank: u32) -> f32 {
    let mut it = ranks.iter().map(|&r| r as f32 / max_rank as f32);
    let Some(first) = it.next() else { return 0.0 };
    let (lo, hi) = it.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v)));
    (5.0 * (lo + hi)).clamp(0.0, 10.0)
}

/// Urgency of a driver job (spec 4.5): `u` in [0, 1) is the hour-seeded draw (caller).
pub fn urgency(rank: u32, max_rank: u32, u: f32) -> u32 {
    if rank == 0 {
        return 0;
    }
    let f = rank as f32 / max_rank as f32;
    if rank != 1 && u >= 0.95 - 0.25 * f {
        2
    } else if u >= 0.7 - 0.3 * f {
        1
    } else {
        0
    }
}

// ---------------------------------------------------------------- driver, pool, offers (3, 4)

#[derive(Clone, Debug, PartialEq)]
pub struct Driver {
    pub id: u32,
    pub xp: u64,
    pub ranks: Ranks,
    /// 0 pool and offered, 1 balanced, 2..7 a fixed skill (adr, long_dist, heavy, fragile, urgent, mechanical).
    pub training_policy: u8,
    /// The player's own entry (skipped by the quit timers).
    pub is_player: bool,
    pub timers: QuitTimers,
}

impl Driver {
    pub fn new(id: u32, xp: u64) -> Driver {
        Driver { id, xp, ranks: Ranks::default(), training_policy: 0, is_player: false, timers: QuitTimers::default() }
    }

    /// `add XP(n)` (spec 4.4): one skill rank per level gained, picked by the training policy.
    pub fn add_xp(&mut self, n: u64, level_xp: &[u32], d: &DriverDefs, rng: &mut impl Words) {
        let before = driver_level(level_xp, d.xp_scale, self.xp);
        self.xp += n;
        let after = driver_level(level_xp, d.xp_scale, self.xp);
        for _ in before..after {
            self.pick_skill(d.max_rank, rng);
        }
    }

    fn pick_skill(&mut self, max: u32, rng: &mut impl Words) {
        let below = |s: Skill, r: &Ranks| r.get(s) < max;
        let policy_skill = match self.training_policy {
            2 => Some(Skill::Adr),
            3 => Some(Skill::LongDist),
            4 => Some(Skill::Heavy),
            5 => Some(Skill::Fragile),
            6 => Some(Skill::Urgent),
            7 => Some(Skill::Mechanical),
            _ => None,
        };
        let chosen = if self.training_policy == 0 {
            let cand: Vec<Skill> = SKILL_ORDER.iter().copied().filter(|&s| below(s, &self.ranks)).collect();
            if cand.is_empty() {
                return;
            }
            Some(cand[pick_index(rng.next_word(), cand.len())])
        } else {
            policy_skill.filter(|&s| below(s, &self.ranks))
        };
        // Balanced, and a fixed policy whose skill is at max: the lowest rank below max, first in list order.
        let chosen = chosen.or_else(|| {
            SKILL_ORDER.iter().copied().filter(|&s| below(s, &self.ranks)).min_by_key(|&s| self.ranks.get(s))
        });
        if let Some(s) = chosen {
            self.ranks.0[s as usize] += 1;
        }
    }
}

/// The one way back into the pool (spec 3.3 step 3): training policy 0, then before the first entry with strictly more XP,
/// else at the end. Used for a scrapped offer, a driver let go by a hire, a quit dismissal and a failed job generation.
pub fn pool_insert(pool: &mut Vec<Driver>, mut driver: Driver) {
    driver.training_policy = 0;
    let at = pool.iter().position(|p| p.xp > driver.xp).unwrap_or(pool.len());
    pool.insert(at, driver);
}

/// The recruitment state: `pool` (highest XP first) and one offer slot per unlocked agency.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recruitment {
    pub pool: Vec<Driver>,
    pub offers: Vec<Option<Driver>>,
}

impl Recruitment {
    /// Offer refresh (spec 3.3). `unlocked` = agencies unlocked; the caller has seeded `rng` (`offer_seed`).
    /// Does nothing while the pool is empty. Scrap mode runs on a day change; no-scrap after a hire or unlock.
    pub fn refresh(&mut self, unlocked: usize, scrap: bool, d: &DriverDefs, rng: &mut impl Words) {
        if self.pool.is_empty() {
            return;
        }
        // The list is resized to the unlocked-agency count (spec 3.1); on a shrink the cut offers are destroyed, not pooled
        // (spec 3.3, settled). The count normally only grows.
        self.offers.resize(unlocked, None);
        let mut scrapped = Vec::new();
        for slot in 0..self.offers.len() {
            if scrap && self.offers[slot].is_some() {
                let u = range_draw(rng.next_word(), 0.0, 1.0);
                if u < d.offer_scrap_prob {
                    scrapped.push(self.offers[slot].take().unwrap());
                }
            }
            if self.offers[slot].is_none() && !self.pool.is_empty() {
                let at = pick_index(rng.next_word(), self.pool.len());
                self.offers[slot] = Some(self.pool.remove(at));
            }
        }
        for mut s in scrapped {
            s.training_policy = 0;
            pool_insert(&mut self.pool, s);
        }
    }

    /// Unlocking an agency refreshes without the scrap step (spec 3.2). `unlocked` counts the new agency.
    pub fn unlock_agency(&mut self, unlocked: usize, d: &DriverDefs, rng: &mut impl Words) {
        self.refresh(unlocked, false, d, rng);
    }
}

// ---------------------------------------------------------------- garages and hiring (3.4, 5)

/// A garage: `status` bits 2 owned, 4 tiny, 1 large (spec 5.1); one driver slot list.
#[derive(Clone, Debug, PartialEq)]
pub struct Garage {
    pub status: u8,
    pub drivers: Vec<Option<Driver>>,
}

/// Slots by size: tiny 1, small 3, large 5; large wins when both bits are set.
pub fn garage_capacity(status: u8) -> usize {
    if status & 1 != 0 {
        5
    } else if status & 4 != 0 {
        1
    } else {
        3
    }
}

/// Spec 5.2 / D-G1: an owned garage with fewer occupied driver slots than its capacity.
pub fn has_free_slot(status: u8, occupied: usize) -> bool {
    status & 2 != 0 && occupied < garage_capacity(status)
}

impl Garage {
    pub fn new(status: u8) -> Garage {
        Garage { status, drivers: vec![None; garage_capacity(status)] }
    }
    pub fn occupied(&self) -> usize {
        self.drivers.iter().flatten().count()
    }
    pub fn free_slot(&self) -> bool {
        has_free_slot(self.status, self.occupied())
    }
}

pub fn any_free_slot(garages: &[Garage]) -> bool {
    garages.iter().any(Garage::free_slot)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HireError {
    /// "There is not enough space in garages to hire new driver"; nothing changes.
    NoSpace,
    /// "Not enough money": balance below `driver_hire_cost` at the click (spec 3.4 / 5.5); no dialog, nothing changes.
    NotEnoughMoney,
    /// The offer slot is empty or out of range, or the garage slot is not a slot of an owned garage.
    BadChoice,
}

/// Hire click gate (spec 3.4 corrected, 5.5; oracle ocv-garage-afford, ocv-drv-hire): with a free slot, balance >= the def field
/// `driver_hire_cost` passes (equal passes), below refuses; the click takes no money. [`hire`] applies it.
pub fn hire_click_allowed(balance: i64, d: &DriverDefs) -> bool {
    balance >= d.hire_cost
}

/// Hire the offer in `offer_slot` into `garages[garage].drivers[slot]` (spec 3.4 step 3, after the confirmation).
/// The click gate runs first (free slot, then balance >= `hire_cost`); accepting debits `hire_cost` with no further test. A driver already in the
/// slot returns to the pool. Then the no-scrap refresh runs (the caller seeds `rng` first).
#[allow(clippy::too_many_arguments)]
pub fn hire(
    rec: &mut Recruitment, garages: &mut [Garage], garage: usize, slot: usize, offer_slot: usize, unlocked: usize, balance: &mut i64,
    d: &DriverDefs, rng: &mut impl Words,
) -> Result<(), HireError> {
    if !any_free_slot(garages) {
        return Err(HireError::NoSpace);
    }
    if !hire_click_allowed(*balance, d) {
        return Err(HireError::NotEnoughMoney);
    }
    let owned = garages.get(garage).is_some_and(|g| g.status & 2 != 0 && slot < g.drivers.len());
    if !owned || rec.offers.get(offer_slot).and_then(|o| o.as_ref()).is_none() {
        return Err(HireError::BadChoice);
    }
    let mut hired = rec.offers[offer_slot].take().unwrap();
    hired.training_policy = d.default_training_policy;
    if let Some(prev) = garages[garage].drivers[slot].replace(hired) {
        pool_insert(&mut rec.pool, prev);
    }
    *balance -= d.hire_cost;
    rec.refresh(unlocked, false, d, rng);
    Ok(())
}

// ---------------------------------------------------------------- quit timers (6.2)

/// No-truck timer, undrivable-truck timer (minutes) and flags (bit 1 no-truck warning, bit 2 truck warning).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuitTimers {
    pub no_truck: u32,
    pub undrivable: u32,
    pub flags: u8,
}

/// What one step did to one driver.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuitEvents {
    pub warn_no_truck: bool,
    pub quit_no_truck: bool,
    pub warn_truck: bool,
    pub quit_truck: bool,
}

impl QuitEvents {
    pub fn dismissed(&self) -> bool {
        self.quit_no_truck || self.quit_truck
    }
}

/// Spec 6.2 steps 2 and 3: the timers after one step of `m` minutes.
fn update_timers(t: &mut QuitTimers, has_truck: bool, wear: f32, m: u32, d: &DriverDefs) {
    if has_truck {
        t.no_truck = 0;
        t.flags &= !1;
        if wear > d.undrivable_wear {
            t.undrivable += m;
        } else {
            t.undrivable = 0;
            t.flags &= !2;
        }
    } else {
        t.no_truck += m;
        t.undrivable = 0;
        t.flags &= !2;
    }
}

/// One driver, one economy step of `m` minutes (spec 6.2 steps 2 to 5). `wear` is the truck's wear getter value.
pub fn quit_step(t: &mut QuitTimers, has_truck: bool, wear: f32, m: u32, d: &DriverDefs) -> QuitEvents {
    let mut e = QuitEvents::default();
    update_timers(t, has_truck, wear, m, d);
    if t.no_truck >= d.quitwarn_minutes {
        if t.flags & 1 == 0 {
            t.flags |= 1;
            e.warn_no_truck = true;
        } else if t.no_truck >= d.quit_minutes {
            e.quit_no_truck = true;
        }
    }
    if t.undrivable >= d.quitwarn_minutes {
        if t.flags & 2 == 0 {
            t.flags |= 2;
            e.warn_truck = true;
        } else if t.undrivable >= d.quit_minutes {
            e.quit_truck = true;
        }
    }
    e
}

/// The step for a hired-driver list in list order; player entries are skipped. A dismissed driver (policy 0) re-enters
/// `pool` by the XP-sorted insert (spec 3.3 step 3). `truck_of(driver)` gives (has truck, wear). Returns (driver id, events)
/// for every driver with an event.
/// Quirk of 6.2 (settled): after a no-truck dismissal the index steps back one, so the undrivable check that follows in the
/// same step reads the PREVIOUS entry's timer and flags (a warning sets that entry's flag; a quit dismisses it, and the index
/// steps back again), while any event is reported under the dismissed driver's handle. Entry 0 is the player, so the
/// previous entry always exists in stock lists; with none the check is skipped.
pub fn quit_all(list: &mut Vec<Driver>, pool: &mut Vec<Driver>, m: u32, d: &DriverDefs, mut truck_of: impl FnMut(&Driver) -> (bool, f32)) -> Vec<(u32, QuitEvents)> {
    let mut out = Vec::new();
    let mut i: isize = 0;
    while (i as usize) < list.len() {
        let at = i as usize;
        if list[at].is_player {
            i += 1;
            continue;
        }
        let handle = list[at].id;
        let (has, wear) = truck_of(&list[at]);
        let mut e = QuitEvents::default();
        update_timers(&mut list[at].timers, has, wear, m, d);
        // No-truck check (step 4).
        let t = &mut list[at].timers;
        if t.no_truck >= d.quitwarn_minutes {
            if t.flags & 1 == 0 {
                t.flags |= 1;
                e.warn_no_truck = true;
            } else if t.no_truck >= d.quit_minutes {
                e.quit_no_truck = true;
            }
        }
        let mut target = at;
        if e.quit_no_truck {
            let gone = list.remove(at);
            pool_insert(pool, gone);
            i -= 1;
            // The undrivable check now reads the entry the stepped-back index points at.
            if i < 0 {
                if e != QuitEvents::default() {
                    out.push((handle, e));
                }
                i += 1;
                continue;
            }
            target = i as usize;
        }
        // Undrivable check (step 5) on `target`.
        let t = &mut list[target].timers;
        let mut gone_truck = false;
        if t.undrivable >= d.quitwarn_minutes {
            if t.flags & 2 == 0 {
                t.flags |= 2;
                e.warn_truck = true;
            } else if t.undrivable >= d.quit_minutes {
                e.quit_truck = true;
                gone_truck = true;
            }
        }
        if gone_truck {
            let gone = list.remove(target);
            pool_insert(pool, gone);
            i = target as isize - 1;
        }
        if e != QuitEvents::default() {
            out.push((handle, e));
        }
        i += 1;
    }
    out
}

// ---------------------------------------------------------------- pay with an income factor (6.3 step 3)

/// The seven parts for one job, as `pay::pay` but with the income factor given (clamped to [0, 1]); the oracle
/// D-P1 rows vary it. `pay::pay` keeps the stock factor 1: a call site wanting the console factor needs this.
pub fn pay_with_income(d: &EconomyDefs, kind: JobKind, units: u32, km: u32, urgency: u32, ferry: i64, cargo: &CargoPay, level: u32, s: &Skills, income: f32) -> PayParts {
    let f = income.clamp(0.0, 1.0);
    let (c, fixed) = match kind {
        JobKind::Quick | JobKind::HiredFreight => (d.driver_revenue_coef_per_km, d.minimal_driver_salary * f),
        JobKind::HiredCargo => (d.driver_cargo_market_revenue_coef_per_km, d.minimal_driver_salary * f),
        JobKind::FreightMarket => (d.revenue_coef_per_km, d.fixed_revenue * f + ferry as f32),
        JobKind::CargoMarket => (d.cargo_market_revenue_coef_per_km, d.fixed_revenue * f + ferry as f32),
    };
    let t = |v: f32| v.trunc() as i64;
    let base = t(units as f32 * f * cargo.unit_reward_per_km * km as f32 * c);
    let p1 = base as f32;
    let level_part = t(p1 * (level as f32 * d.reward_bonus_level).clamp(0.0, 1.0));
    let j = long_distance_step(d, km, s.long_distance);
    let long_distance = if j > 0 { t(p1 * by_rank(&d.long_distance.revenue, j)) } else { 0 };
    let valuable = if cargo.valuable && s.valuable > 0 { t(p1 * by_rank(&d.valuable.revenue, s.valuable)) } else { 0 };
    let fragile = if cargo.fragility > FRAGILE_ABOVE && s.fragile > 0 { t(p1 * by_rank(&d.fragile.revenue, s.fragile)) } else { 0 };
    let b = by_rank(&d.urgent.revenue, s.urgent);
    let urgent = match urgency {
        1 => t(b * (p1 * d.important_job_revenue_bonus_coef)),
        2 => t(b * p1),
        _ => 0,
    };
    PayParts { fixed: t(fixed), base, level: level_part, long_distance, valuable, fragile, urgent }
}

// ---------------------------------------------------------------- delivery (6.1, 6.3)

/// A hired driver's job at its delivery minute.
#[derive(Clone, Debug)]
pub struct HiredJob {
    pub units: u32,
    pub km: u32,
    pub urgency: u32,
    pub ferry_price: i64,
    pub cargo: CargoPay,
    /// True for a freight-market job (company trailer): kinds 1 and 2; false with an assigned trailer: kinds 3 and 4.
    pub freight_market: bool,
    pub job_mass: f32,
    pub unit_mass: f32,
    /// The assigned truck's value, else the slot truck's.
    pub truck_efficiency: f32,
    /// Ecodriving rank (table at rank - 1 from `skill_data.sii`; see `eco_table`).
    pub eco_rank: u32,
    pub extra_maintenance: i64,
    pub income_factor: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HiredResult {
    pub units: u32,
    pub revenue: i64,
    pub wage: i64,
    pub maintenance: i64,
    pub fuel: i64,
    pub net: i64,
    pub damage_pct: f32,
}

/// Heavy-cargo cut (spec 6.3 step 1): freight-market jobs only, strict test, at least 1 unit.
pub fn heavy_cargo_units(units: u32, freight_market: bool, mass: f32, unit_mass: f32, limit: f32) -> u32 {
    if freight_market && mass > limit {
        (((0.5 / unit_mass) * limit).trunc() as i64).max(1) as u32
    } else {
        units
    }
}

/// Spec 6.3 in order: heavy cut, fuel draw, pay parts, damage draw, wage, maintenance draw, net. Draw order on the one
/// generator is fuel, damage (only when the bound is above 0), maintenance.
pub fn hired_delivery(d: &EconomyDefs, dd: &DriverDefs, job: &HiredJob, level: u32, ranks: &Ranks, eco_table: &[f32], rng: &mut impl Words) -> HiredResult {
    let units = heavy_cargo_units(job.units, job.freight_market, job.job_mass, job.unit_mass, dd.heavy_cargo_limit);
    let skills = ranks.pay_skills();
    let km = job.km as f32;

    let u1 = range_draw(rng.next_word(), dd.fuel_cost_per_km.0, dd.fuel_cost_per_km.1);
    let eco = by_rank(eco_table, job.eco_rank);
    let fuel = (u1 * (1.0 - eco) * km).trunc() as i64;

    let (rev_kind, wage_kind) = if job.freight_market { (JobKind::FreightMarket, JobKind::HiredFreight) } else { (JobKind::CargoMarket, JobKind::HiredCargo) };
    let rev_parts = pay_with_income(d, rev_kind, units, job.km, job.urgency, job.ferry_price, &job.cargo, level, &skills, job.income_factor);
    let mut revenue = (rev_parts.total() as f32 * job.truck_efficiency).trunc() as i64;

    let k = skill_value(&ranks.0, dd.max_rank);
    let bound = (1.0 - 0.1 * k) * dd.max_cargo_damage;
    let dmg = if bound > 0.0 { range_draw(rng.next_word(), 0.0, bound) } else { 0.0 };
    revenue -= (dmg * d.cargo_damage_cost * job.cargo.unit_reward_per_km).trunc() as i64;

    let wage_parts = pay_with_income(d, wage_kind, units, job.km, job.urgency, job.ferry_price, &job.cargo, level, &skills, job.income_factor);
    let wage = (wage_parts.total() as f32 * (1.0 - 0.01 * dmg).clamp(0.0, 1.0)).trunc() as i64;

    let u2 = range_draw(rng.next_word(), dd.maintenance_cost.0, dd.maintenance_cost.1);
    let maintenance = (u2 * km).trunc() as i64 + job.extra_maintenance;

    HiredResult { units, revenue, wage, maintenance, fuel, net: revenue - maintenance - wage - fuel, damage_pct: dmg }
}

/// Spec 6.1 step 5: net above 0 is added, below 0 withdrawn, 0 nothing; no bank message.
pub fn apply_net(balance: &mut i64, net: i64) {
    *balance += net;
}

/// Driver XP of a delivery (spec 6.1 step 4): sum of the first seven parts of the player XP routine (called with driven
/// distance = planned km, no late minutes, damage 0) minus its eighth and ninth (penalty) parts, never below 0. A cargo-market
/// job adds the market extra-XP line `market_extra`. The routine itself is `delivery::xp`; its parts come from the caller.
pub fn driver_xp_gain(parts: &[i64; 9], market_extra: i64) -> u64 {
    let gain: i64 = parts[..7].iter().sum::<i64>() - parts[7] - parts[8] + market_extra;
    gain.max(0) as u64
}

/// What a finished hired job changes besides the money (spec 6.1 steps 5 and 6).
pub struct DeliveryEffects<'a> {
    pub balance: &'a mut i64,
    /// Truck odometers (km), both the truck and the slot truck if the caller tracks two.
    pub odometers: &'a mut [f64],
    pub city: &'a mut String,
    /// Stored extra maintenance of the driver, zeroed once charged.
    pub extra_maintenance: &'a mut i64,
}

/// Steps 4 to 6 of spec 6.1: driver XP (with the level-up picks of 4.4), the net into the bank, odometers += km, the current
/// city = the target company's city, extra maintenance back to 0. The job truck, trailer and cargo release is the caller's.
/// Profit-log writing is the caller's (garage `profit_log`: revenue, wage, maintenance, fuel, day = minutes / 1440, km).
#[allow(clippy::too_many_arguments)]
pub fn apply_delivery(driver: &mut Driver, r: &HiredResult, xp_gain: u64, km: u32, target_city: &str, e: DeliveryEffects, level_xp: &[u32], dd: &DriverDefs, rng: &mut impl Words) {
    driver.add_xp(xp_gain, level_xp, dd, rng);
    apply_net(e.balance, r.net);
    for o in e.odometers.iter_mut() {
        *o += km as f64;
    }
    *e.city = target_city.to_string();
    *e.extra_maintenance = 0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::defs;

    /// Rows of an oracle table copied from the proof run: header names to cells.
    fn rows(text: &str) -> Vec<std::collections::HashMap<String, String>> {
        let mut l = text.lines();
        let head: Vec<&str> = l.next().unwrap().split('\t').collect();
        l.filter(|x| !x.is_empty()).map(|x| head.iter().zip(x.split('\t')).map(|(h, c)| (h.to_string(), c.to_string())).collect()).collect()
    }
    fn f(r: &std::collections::HashMap<String, String>, k: &str) -> f32 {
        r[k].parse().unwrap()
    }
    fn u(r: &std::collections::HashMap<String, String>, k: &str) -> u32 {
        r[k].parse::<f64>().unwrap() as u32
    }

    struct Seq(Vec<u32>, usize);
    impl Words for Seq {
        fn next_word(&mut self) -> u32 {
            let w = self.0[self.1 % self.0.len()];
            self.1 += 1;
            w
        }
    }

    /// Fixture holding only the five entries the oracle rows pin exactly (thresholds 400, 1400, 2800, 4600, 6800 at
    /// scale 2 give 200, 500, 700, 900, 1100). Nothing above level 5 is invented: rows past XP 6800 are asserted only
    /// by the install test below.
    fn install() -> Option<wts_formats::vfs::Vfs> {
        const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
        wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)).ok().or_else(|| std::env::var("OTS_GAME").ok().and_then(|g| wts_formats::vfs::Vfs::open(std::path::Path::new(&g)).ok()))
    }

    fn level_table() -> Vec<u32> {
        vec![200, 500, 700, 900, 1100]
    }

    #[test]
    fn s4_3_level_oracle_rows_on_the_pinned_thresholds() {
        let t = level_table();
        let mut n = 0;
        for r in rows(include_str!("../tests/data/drivers_level.tsv")) {
            let xp: u64 = r["xp"].parse().unwrap();
            if xp > 6800 {
                continue;
            }
            n += 1;
            assert_eq!(driver_level(&t, f(&r, "scale"), xp), u(&r, "level"), "xp {xp}");
        }
        assert_eq!(n, 18);
    }

    /// All 29 oracle rows against the install's own `level_xp[]`; skipped when no install is found.
    #[test]
    fn s4_3_level_oracle_rows_with_install_data() {
        const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
        let vfs = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME))
            .ok()
            .or_else(|| std::env::var("OTS_GAME").ok().and_then(|g| wts_formats::vfs::Vfs::open(std::path::Path::new(&g)).ok()));
        let Some(vfs) = vfs else { return };
        let t = EconomyDefs::load(&vfs).level_xp;
        assert_eq!(t.len(), 30);
        for r in rows(include_str!("../tests/data/drivers_level.tsv")) {
            assert_eq!(driver_level(&t, f(&r, "scale"), r["xp"].parse().unwrap()), u(&r, "level"), "xp {}", r["xp"]);
        }
    }


    #[test]
    fn s5_2_free_slot_oracle_rows() {
        let rs = rows(include_str!("../tests/data/drivers_slots.tsv"));
        assert_eq!(rs.len(), 256);
        for r in rs {
            let occ = (0..5).filter(|i| r[&format!("s{i}")] == "1").count();
            assert_eq!(has_free_slot(u(&r, "status") as u8, occ) as u32, u(&r, "free"), "{r:?}");
        }
    }

    #[test]
    fn s4_5_urgency_oracle_rows() {
        for r in rows(include_str!("../tests/data/drivers_urgency.tsv")) {
            assert_eq!(urgency(u(&r, "rank"), u(&r, "maxrank"), f(&r, "u")), u(&r, "urgency"), "{r:?}");
        }
    }

    #[test]
    fn s6_3_skill_value_oracle_rows() {
        for r in rows(include_str!("../tests/data/drivers_skillvalue.tsv")) {
            let ranks: Vec<u32> = (0..u(&r, "n") as usize).map(|i| u(&r, &format!("r{i}"))).collect();
            assert_eq!(skill_value(&ranks, 6), f(&r, "k"), "{r:?}");
        }
        assert_eq!(skill_value(&[], 6), 0.0);
    }

    #[test]
    fn s6_3_range_draw_oracle_rows() {
        for r in rows(include_str!("../tests/data/drivers_range.tsv")) {
            let w: u32 = r["u"].parse().unwrap();
            assert_eq!(range_draw(w, f(&r, "a"), f(&r, "b")), f(&r, "x"), "{r:?}");
        }
        assert!(range_draw(u32::MAX, 0.0, 6.0) < 6.0);
    }

    #[test]
    fn s6_3_consts_oracle_row() {
        // The data line starts with an empty cell; the six constants follow in header order.
        let line = include_str!("../tests/data/drivers_consts.tsv").lines().nth(1).unwrap();
        let v: Vec<f32> = line.split('\t').filter(|c| !c.is_empty()).map(|c| c.parse().unwrap()).collect();
        assert_eq!(v, [0.1, 0.01, 1.0, 0.5, 5.0, 10.0]);
        assert_eq!(skill_value(&[6, 6, 6, 6, 6, 6], 6), 10.0);
        assert_eq!(heavy_cargo_units(99, true, 30000.0, 1000.0, 25000.0), 12);
    }

    #[test]
    fn s6_3_pay_oracle_rows() {
        let d = defs();
        let kinds = [JobKind::FreightMarket, JobKind::HiredFreight, JobKind::CargoMarket, JobKind::HiredCargo];
        let rs = rows(include_str!("../tests/data/drivers_pay.tsv"));
        assert_eq!(rs.len(), 4608);
        for r in rs {
            let cargo = CargoPay { unit_reward_per_km: f(&r, "rpk"), fragility: f(&r, "fragility"), valuable: f(&r, "valuable") > 0.0, adr_class: 0 };
            let s = Skills { long_distance: u(&r, "rank_ld"), valuable: u(&r, "rank_val"), fragile: u(&r, "rank_frag"), urgent: u(&r, "rank_urg"), adr: 0 };
            let p = pay_with_income(&d, kinds[u(&r, "kind") as usize - 1], u(&r, "units"), u(&r, "km"), u(&r, "urgency"), u(&r, "ferry") as i64, &cargo, u(&r, "level"), &s, f(&r, "income"));
            let got = [p.fixed, p.base, p.level, p.long_distance, p.valuable, p.fragile, p.urgent, p.total()];
            let want = ["P0_fixed", "P1_base", "P2_level", "P3_longdist", "P4_valuable", "P5_fragile", "P6_urgent", "total"].map(|k| f(&r, k) as i64);
            assert_eq!(got, want, "{r:?}");
        }
    }

    #[test]
    fn s6_2_quit_timers_oracle_rows() {
        let dd = DriverDefs::default();
        let rs = rows(include_str!("../tests/data/drivers_quit.tsv"));
        assert_eq!(rs.len(), 1920);
        for r in rs {
            let mut t = QuitTimers { no_truck: u(&r, "ready"), undrivable: u(&r, "undr"), flags: u(&r, "flags") as u8 };
            let e = quit_step(&mut t, u(&r, "has_truck") == 1, f(&r, "wear"), u(&r, "m"), &dd);
            assert_eq!((t.no_truck, t.undrivable, t.flags as u32), (u(&r, "ready_after"), u(&r, "undr_after"), u(&r, "flags_after")), "{r:?}");
            let fired = |k: &str| r[k] != "-";
            assert_eq!(e.warn_no_truck, fired("warn_notruck.rdx"), "{r:?}");
            assert_eq!(e.quit_no_truck, fired("quit_notruck.rdx"), "{r:?}");
            assert_eq!(e.warn_truck, fired("warn_truck.rdx"), "{r:?}");
            assert_eq!(e.quit_truck, fired("quit_truck.rdx"), "{r:?}");
            assert_eq!(e.dismissed(), fired("dismiss.rdx"), "{r:?}");
        }
    }

    #[test]
    fn s6_2_warning_never_in_quit_step() {
        let dd = DriverDefs::default();
        let mut t = QuitTimers::default();
        let e = quit_step(&mut t, false, 0.0, 9000, &dd);
        assert!(e.warn_no_truck && !e.quit_no_truck);
        let e = quit_step(&mut t, false, 0.0, 1, &dd);
        assert!(e.quit_no_truck);
        assert_eq!((dd.quitwarn_minutes, dd.quit_minutes), (4320, 7200));
    }

    #[test]
    fn s6_2_wear_limit_is_strict_and_list_skips_player() {
        let dd = DriverDefs::default();
        let mut t = QuitTimers { undrivable: 5, ..Default::default() };
        quit_step(&mut t, true, 0.2, 1, &dd);
        assert_eq!(t.undrivable, 0);
        quit_step(&mut t, true, 0.25, 1, &dd);
        assert_eq!(t.undrivable, 1);
        let mut p = Driver::new(0, 0);
        p.is_player = true;
        let mut q = Driver::new(1, 0);
        q.timers.no_truck = 7200;
        q.timers.flags = 1;
        let mut list = vec![p, q];
        let mut pool = vec![];
        let ev = quit_all(&mut list, &mut pool, 1, &dd, |_| (false, 0.0));
        assert_eq!(pool.len(), 1);
        assert_eq!(list.len(), 1);
        assert_eq!(ev[0].0, 1);
        assert_eq!(list[0].timers, QuitTimers::default());
    }

    #[test]
    fn s3_3_scrap_returns_before_first_higher_xp_else_end() {
        let mut pool = vec![Driver::new(1, 900), Driver::new(2, 500), Driver::new(3, 100)];
        pool_insert(&mut pool, Driver::new(9, 300));
        assert_eq!(pool.iter().map(|p| p.id).collect::<Vec<_>>(), vec![9, 1, 2, 3]);
        pool_insert(&mut pool, Driver::new(8, 1000));
        assert_eq!(pool.last().unwrap().id, 8);
    }

    #[test]
    fn s3_3_refresh_fills_slots_with_pool_index_draw_and_no_scrap_keeps_drivers() {
        let dd = DriverDefs::default();
        let mut rec = Recruitment { pool: (0..10).map(|i| Driver::new(i, 1000 - i as u64)).collect(), offers: vec![] };
        // Word 0 picks index 0, word u32::MAX picks the last remaining entry.
        rec.refresh(2, false, &dd, &mut Seq(vec![0, u32::MAX], 0));
        assert_eq!(rec.offers.iter().map(|o| o.as_ref().unwrap().id).collect::<Vec<_>>(), vec![0, 9]);
        assert_eq!(rec.pool.len(), 8);
        rec.refresh(2, false, &dd, &mut Seq(vec![5], 0));
        assert_eq!(rec.pool.len(), 8);
        let mut empty = Recruitment::default();
        empty.refresh(3, true, &dd, &mut Seq(vec![0], 0));
        assert!(empty.offers.is_empty());
    }

    #[test]
    fn s3_3_scrap_mode_draws_float_then_pool_and_scrapped_cannot_return_to_its_slot() {
        let dd = DriverDefs::default();
        let mut rec = Recruitment { pool: vec![Driver::new(1, 800), Driver::new(2, 600)], offers: vec![Some(Driver::new(7, 500))] };
        rec.offers[0].as_mut().unwrap().training_policy = 4;
        // First word 0 gives u = 0 < 0.5: scrapped; second word 0 takes pool index 0 (driver 1).
        rec.refresh(1, true, &dd, &mut Seq(vec![0, 0], 0));
        assert_eq!(rec.offers[0].as_ref().unwrap().id, 1);
        assert_eq!(rec.pool.iter().map(|p| p.id).collect::<Vec<_>>(), vec![7, 2]);
        assert_eq!(rec.pool[0].training_policy, 0);
        // u = 0.99 is kept: only the one draw is consumed.
        let mut rng = Seq(vec![u32::MAX, 0], 0);
        rec.refresh(1, true, &dd, &mut rng);
        assert_eq!(rng.1, 1);
        assert_eq!(rec.offers[0].as_ref().unwrap().id, 1);
    }

    #[test]
    fn s3_3_offer_seed_is_seconds_plus_count() {
        assert_eq!(offer_seed(1_700_000_000, 2), 1_700_000_002);
    }

    #[test]
    fn s3_4_hire_pays_cost_and_refills_offer() {
        let dd = DriverDefs::default();
        let mut rec = Recruitment { pool: vec![Driver::new(5, 700)], offers: vec![Some(Driver::new(1, 400))] };
        let mut gs = vec![Garage::new(2 | 4)];
        let mut bal = 1500;
        hire(&mut rec, &mut gs, 0, 0, 0, 1, &mut bal, &dd, &mut Seq(vec![0], 0)).unwrap();
        assert_eq!(bal, 0);
        let h = gs[0].drivers[0].as_ref().unwrap();
        assert_eq!((h.id, h.training_policy), (1, 1));
        assert_eq!(rec.offers[0].as_ref().unwrap().id, 5);
        // A tiny garage holds one driver: the next hire has no space and changes nothing.
        let before = (rec.clone(), bal);
        assert_eq!(hire(&mut rec, &mut gs, 0, 0, 0, 1, &mut bal, &dd, &mut Seq(vec![0], 0)), Err(HireError::NoSpace));
        assert_eq!((rec, bal), before);
    }

    #[test]
    fn s3_4_hire_into_occupied_slot_returns_old_driver_to_pool() {
        let dd = DriverDefs::default();
        let mut rec = Recruitment { pool: vec![], offers: vec![Some(Driver::new(1, 400))] };
        let mut gs = vec![Garage::new(2), Garage::new(2 | 4)];
        gs[0].drivers[0] = Some(Driver::new(3, 450));
        let mut bal = 5000;
        hire(&mut rec, &mut gs, 0, 0, 0, 1, &mut bal, &dd, &mut Seq(vec![0], 0)).unwrap();
        // The let-go driver re-enters the pool first, so the no-scrap refresh offers it again at once.
        assert!(rec.pool.is_empty());
        assert_eq!(rec.offers[0].as_ref().unwrap().id, 3);
        assert_eq!(gs[0].drivers[0].as_ref().unwrap().id, 1);
        assert_eq!(bal, 3500);
    }

    #[test]
    fn s5_1_capacity_by_size_bits() {
        assert_eq!([garage_capacity(2), garage_capacity(6), garage_capacity(3), garage_capacity(7)], [3, 1, 5, 5]);
        assert!(!any_free_slot(&[Garage::new(0)]));
    }

    #[test]
    fn s4_4_level_up_picks_by_policy() {
        let dd = DriverDefs::default();
        let t = level_table();
        // Balanced: lowest rank, ties to the first in list order (long_dist), then heavy.
        let mut a = Driver::new(1, 0);
        a.training_policy = 1;
        a.add_xp(1400, &t, &dd, &mut Seq(vec![0], 0));
        assert_eq!(a.ranks.0, [1, 1, 0, 0, 0, 0]);
        // Fixed policy 7 picks mechanical; at max it falls back to the lowest rank.
        let mut b = Driver::new(2, 0);
        b.training_policy = 7;
        b.ranks.0[Skill::Mechanical as usize] = 6;
        b.add_xp(400, &t, &dd, &mut Seq(vec![0], 0));
        assert_eq!(b.ranks.get(Skill::LongDist), 1);
        // Policy 0: draw (r * count) >> 32 over the candidates in order; the top word gives the last (adr).
        let mut c = Driver::new(3, 0);
        c.add_xp(400, &t, &dd, &mut Seq(vec![u32::MAX], 0));
        assert_eq!(c.ranks.get(Skill::Adr), 1);
        assert_eq!(c.ranks.adr_mask(), 1);
        c.ranks.0[Skill::Adr as usize] = 2;
        assert_eq!(c.ranks.adr_mask(), 3);
        // All six at max: the point is lost.
        let mut e = Driver::new(4, 0);
        e.training_policy = 1;
        e.ranks.0 = [6; 6];
        e.add_xp(400, &t, &dd, &mut Seq(vec![0], 0));
        assert_eq!(e.ranks.0, [6; 6]);
    }

    #[test]
    fn s4_1_pool_xp_draw_ranges() {
        let t = level_table();
        let limits = [0, 5, 10, 15, 20, 25, 30, 40, 50, 100];
        // Only n = 5 can be fed from the pinned fixture (levels 0 to 4); the other tiers need the install list.
        let (lo, hi) = pool_xp_range(&t, &limits, 0, 2.0, 30);
        assert_eq!((lo, hi), (400, 6800));
        assert_eq!(pool_xp(0.0, lo, hi), 400);
        assert!(pool_xp(1.999999, lo, hi) < 6800);
    }

    #[test]
    fn s4_1_tier_sums_with_install_data() {
        let Some(vfs) = install() else { return };
        let t = EconomyDefs::load(&vfs).level_xp;
        let limits = [0, 5, 10, 15, 20, 25, 30, 40, 50, 100];
        let want = [(0, 6800), (5, 23800), (10, 50800), (15, 88400), (20, 140400), (25, 207400), (30, 207400), (40, 207400), (50, 207400), (100, 207400)];
        for (l, hi) in want {
            assert_eq!(pool_xp_range(&t, &limits, l, 2.0, 30), (400, hi), "player level {l}");
        }
        let sum = |n: usize| (0..n).map(|i| t.get(i).or(t.last()).copied().unwrap() as u64).sum::<u64>();
        assert_eq!([5, 10, 15, 20, 25, 30].map(sum), [3400, 11900, 25400, 44200, 70200, 103700]);
    }

    #[test]
    fn s6_1_driver_xp_gain_parts_minus_penalties_never_below_zero() {
        assert_eq!(driver_xp_gain(&[10, 5, 0, 0, 0, 0, 0, 3, 2], 0), 10);
        assert_eq!(driver_xp_gain(&[1, 0, 0, 0, 0, 0, 0, 3, 2], 0), 0);
        assert_eq!(driver_xp_gain(&[10, 0, 0, 0, 0, 0, 0, 0, 0], 4), 14);
    }

    #[test]
    fn s6_1_apply_delivery_pays_levels_moves_and_zeroes_extra_maintenance() {
        let dd = DriverDefs::default();
        let mut drv = Driver::new(1, 390);
        drv.training_policy = 1;
        let r = HiredResult { net: -40, ..Default::default() };
        let (mut bal, mut odo, mut city, mut extra) = (100i64, [10.0f64, 20.0], String::from("a"), 7i64);
        apply_delivery(&mut drv, &r, 20, 41, "b", DeliveryEffects { balance: &mut bal, odometers: &mut odo, city: &mut city, extra_maintenance: &mut extra }, &level_table(), &dd, &mut Seq(vec![0], 0));
        assert_eq!((bal, odo, city.as_str(), extra), (60, [51.0, 61.0], "b", 0));
        assert_eq!((drv.xp, drv.ranks.0), (410, [1, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn s6_3_heavy_cut_is_freight_market_only_strict_and_at_least_one() {
        assert_eq!(heavy_cargo_units(40, true, 25000.0, 1000.0, 25000.0), 40);
        assert_eq!(heavy_cargo_units(40, true, 25001.0, 1000.0, 25000.0), 12);
        assert_eq!(heavy_cargo_units(40, false, 90000.0, 1000.0, 25000.0), 40);
        assert_eq!(heavy_cargo_units(40, true, 90000.0, 100000.0, 25000.0), 1);
    }

    #[test]
    fn s6_3_delivery_draw_order_fuel_damage_maintenance_and_net() {
        let d = defs();
        let dd = DriverDefs::default();
        let job = HiredJob {
            units: 7,
            km: 41,
            urgency: 0,
            ferry_price: 0,
            cargo: CargoPay { unit_reward_per_km: 0.75, ..Default::default() },
            freight_market: true,
            job_mass: 1000.0,
            unit_mass: 100.0,
            truck_efficiency: 1.0,
            eco_rank: 0,
            extra_maintenance: 3,
            income_factor: 0.5,
        };
        // Distinct words: fuel 0.25 of (0.6, 1.0) = 0.7; damage 0.5 of (0, 6) = 3.0; maintenance 0.75 of (0.9, 1.5) = 1.35.
        let mut rng = Seq(vec![0x4000_0000, 0x8000_0000, 0xC000_0000], 0);
        let r = hired_delivery(&d, &dd, &job, 0, &Ranks::default(), &[], &mut rng);
        assert_eq!(rng.1, 3);
        assert_eq!(r.damage_pct, 3.0);
        assert_eq!(r.fuel, 28); // trunc(0.7 x 41)
        assert_eq!(r.maintenance, 55 + 3); // trunc(1.35 x 41) + extra
        // Revenue kind 1: fixed 300 + base 96 = 396, minus trunc(3.0 x 5 x 0.75) = 11.
        assert_eq!(r.revenue, 396 - 11);
        // Wage kind 2: (175 + 72) x (1 - 0.03) = 239.59.
        assert_eq!(r.wage, 239);
        assert_eq!(r.net, 385 - 58 - 239 - 28);
        // Skill value 10 (all ranks 6): bound 0, the damage draw is skipped; the next word goes to maintenance.
        let mut rng = Seq(vec![0x4000_0000, 0xC000_0000], 0);
        let r = hired_delivery(&d, &dd, &job, 0, &Ranks([6; 6]), &[0.1], &mut rng);
        assert_eq!((rng.1, r.damage_pct, r.wage, r.maintenance), (2, 0.0, 247, 58));
        // Ecodriving rank 1 reads the table at index 0: fuel = trunc(0.7 x (1 - 0.1) x 41) = 25.
        let mut job2 = job.clone();
        job2.eco_rank = 1;
        let r = hired_delivery(&d, &dd, &job2, 0, &Ranks([6; 6]), &[0.1], &mut Seq(vec![0x4000_0000, 0xC000_0000], 0));
        assert_eq!(r.fuel, 25);
        let mut bal = 10;
        apply_net(&mut bal, r.net);
        assert_eq!(bal, 10 + r.net);
    }

    #[test]
    fn s3_3_tie_re_entry_goes_after_equal_xp() {
        let mut pool = vec![Driver::new(1, 100), Driver::new(2, 500), Driver::new(3, 900)];
        pool_insert(&mut pool, Driver::new(7, 500));
        assert_eq!(pool.iter().map(|p| p.id).collect::<Vec<_>>(), vec![1, 2, 7, 3]);
    }

    #[test]
    fn s3_1_offer_list_shrinks_to_unlocked_count() {
        let dd = DriverDefs::default();
        let mut rec = Recruitment { pool: vec![Driver::new(1, 100)], offers: vec![Some(Driver::new(2, 200)), None, Some(Driver::new(3, 300))] };
        rec.refresh(1, false, &dd, &mut Seq(vec![0], 0));
        assert_eq!(rec.offers.len(), 1);
        assert_eq!(rec.pool.iter().map(|p| p.id).collect::<Vec<_>>(), vec![1]); // the cut offer is destroyed, not pooled
    }

    #[test]
    fn s3_4_hire_click_gate_oracle_rows() {
        let dd = DriverDefs::default();
        let rs = rows(include_str!("../tests/data/drivers_hire.tsv"));
        assert_eq!(rs.len(), 13);
        for r in rs {
            let bal: i64 = r["bal"].parse().unwrap();
            assert_eq!(dd.hire_cost, r["price"].parse::<i64>().unwrap());
            assert_eq!(hire_click_allowed(bal, &dd) as u32, u(&r, "ok"), "{r:?}");
            // Below the price hire() refuses and changes nothing; at or above it hires and takes the cost.
            let mut rec = Recruitment { pool: vec![], offers: vec![Some(Driver::new(1, 400))] };
            let mut gs = vec![Garage::new(2)];
            let mut b = bal;
            let res = hire(&mut rec, &mut gs, 0, 0, 0, 1, &mut b, &dd, &mut Seq(vec![0], 0));
            assert_eq!(res.is_ok() as u32, u(&r, "ok"), "{r:?}");
            assert_eq!(b, if res.is_ok() { bal - 1500 } else { bal });
        }
    }

    #[test]
    fn s3_4_click_gate_equal_passes() {
        let dd = DriverDefs::default();
        assert!(!hire_click_allowed(1499, &dd) && hire_click_allowed(1500, &dd));
    }

    #[test]
    fn s6_2_no_truck_quit_then_undrivable_check_reads_previous_entry() {
        let dd = DriverDefs::default();
        let mut p = Driver::new(0, 0);
        p.is_player = true;
        // A: has a truck, undrivable timer already at the warn limit, flag clear.
        let mut a = Driver::new(1, 100);
        a.timers.undrivable = 4320;
        // B: no truck, warned, timer at the quit limit: quits this step.
        let mut b = Driver::new(2, 900);
        b.timers.no_truck = 7200;
        b.timers.flags = 1;
        b.training_policy = 4;
        let mut list = vec![p, a, b];
        let mut pool = vec![];
        let ev = quit_all(&mut list, &mut pool, 1, &dd, |dr| if dr.id == 1 { (true, 0.25) } else { (false, 0.0) });
        // B is dismissed to the pool (policy 0). A's own turn ran first and warned it (event under A's handle). B's step-5
        // check then read A's entry again (stepped-back index): timer 4321 is below the quit limit and the flag is set, so no
        // second event; the quit is reported under B.
        assert_eq!(list.iter().map(|x| x.id).collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!((pool[0].id, pool[0].training_policy), (2, 0));
        assert_eq!(ev.len(), 2);
        assert!(ev[0].0 == 1 && ev[0].1.warn_truck && !ev[0].1.quit_truck);
        assert!(ev[1].0 == 2 && ev[1].1.quit_no_truck && !ev[1].1.warn_truck);
    }

    #[test]
    fn s4_1_pool_xp_widths() {
        // r < 1: f64 sqrt: r = 0.25 gives sqrt 0.5; R = 6400; d = 0.5 x 6400 x 0.5 = 1600.
        assert_eq!(pool_xp(0.25, 400, 6800), 2000);
        // r >= 1: (1 - sqrt(r - 1)) x R with r - 1 in f32: r = 1.25 gives 0.5 x 6400 = 3200.
        assert_eq!(pool_xp(1.25, 400, 6800), 3600);
    }
}
