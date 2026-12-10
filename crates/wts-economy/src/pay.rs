//! Job pay as the offer shows it (spec `economy.md` section 1).
//! Rules: economy-complete.md E01, E02, E03, E04, E05, E06, C06, C07, D38.
//!
//! The spec says the game computes in 32-bit floats, multiplies in the written order and turns
//! each money part into whole dollars by truncation; that is kept here so pay matches to the dollar.

use crate::defs::EconomyDefs;

/// `fragility` above this counts as fragile cargo (spec 1.3 step 6).
pub const FRAGILE_ABOVE: f32 = 0.7;

/// The console income factor `g_income_factor` at its default (spec 1.1).
pub const INCOME_FACTOR: f32 = 1.0;

/// Which pay table a job uses (spec 1.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    /// Company truck and trailer.
    Quick,
    /// Own truck, company trailer.
    FreightMarket,
    HiredFreight,
    /// Own truck and trailer.
    CargoMarket,
    HiredCargo,
}

/// The kind an offer row is priced with, by the list it stands in (economy-complete.md E06).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum List {
    QuickJobs,
    FreightMarket,
    CargoMarket,
}

pub fn offer_kind(list: List) -> JobKind {
    match list {
        List::QuickJobs => JobKind::Quick,
        List::FreightMarket => JobKind::FreightMarket,
        List::CargoMarket => JobKind::CargoMarket,
    }
}

/// The kind of a running job (economy-complete.md E03): the quick-job table unless the truck the job uses is the player's
/// own; then freight market, or cargo market when the trailer is own too.
pub fn running_kind(own_truck: bool, own_trailer: bool) -> JobKind {
    match (own_truck, own_trailer) {
        (false, _) => JobKind::Quick,
        (true, false) => JobKind::FreightMarket,
        (true, true) => JobKind::CargoMarket,
    }
}

/// Skill ranks, 0 = not learned. ADR is stored by the game as a class bit set; any bit counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skills {
    pub long_distance: u32,
    pub valuable: u32,
    pub fragile: u32,
    pub urgent: u32,
    pub adr: u32,
}

/// The cargo numbers pay reads (`cargo_data`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CargoPay {
    pub unit_reward_per_km: f32,
    pub fragility: f32,
    pub valuable: bool,
    pub adr_class: u32,
}

/// One job's pay inputs (save fields `units_count`, `shortest_distance_km`, `urgency`, `ferry_price`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JobInputs {
    pub kind: JobKind,
    pub units: u32,
    /// Whole kilometers of the planned shortest route.
    pub distance_km: u32,
    /// 0 easy, 1 important, 2 urgent.
    pub urgency: u32,
    pub ferry_price: i64,
    pub cargo: CargoPay,
}

/// The seven parts, whole dollars.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PayParts {
    pub fixed: i64,
    pub base: i64,
    pub level: i64,
    pub long_distance: i64,
    pub valuable: i64,
    pub fragile: i64,
    pub urgent: i64,
}

impl PayParts {
    pub fn total(&self) -> i64 {
        self.fixed + self.base + self.level + self.long_distance + self.valuable + self.fragile + self.urgent
    }
}

/// Rank-indexed value; past the table's end the last entry holds; rank 0 gives 0.
pub(crate) fn by_rank(table: &[f32], rank: u32) -> f32 {
    if rank == 0 || table.is_empty() {
        return 0.0;
    }
    table[(rank as usize - 1).min(table.len() - 1)]
}

/// Long-distance step: entries of `max_distance_per_rank[]` below `km`, capped by the rank.
pub(crate) fn long_distance_step(d: &EconomyDefs, km: u32, rank: u32) -> u32 {
    let k = d.long_distance_km.iter().filter(|&&m| m < km as f32).count() as u32;
    k.min(rank)
}

fn trunc(v: f32) -> i64 {
    v.trunc() as i64
}

/// Pay at the stock income factor. Every kind, hired jobs included, goes through
/// `drivers::pay_with_income` so there is one copy of the seven-part formula (drivers-garages 6.3 step 3;
/// the hired-delivery revenue and wage calls in 6.1 use the same routine).
pub fn pay(d: &EconomyDefs, job: &JobInputs, level: u32, skills: &Skills) -> PayParts {
    crate::drivers::pay_with_income(d, job.kind, job.units, job.distance_km, job.urgency, job.ferry_price, &job.cargo, level, skills, INCOME_FACTOR)
}

/// Pay of a hired-driver job (kinds `HiredFreight`, `HiredCargo`) with the console income factor given
/// (drivers-garages 6.3 step 3; the factor is the job's `income_factor`, clamped to [0, 1]).
pub fn pay_hired(d: &EconomyDefs, job: &JobInputs, level: u32, skills: &Skills, income: f32) -> PayParts {
    debug_assert!(matches!(job.kind, JobKind::HiredFreight | JobKind::HiredCargo), "pay_hired is for hired kinds");
    crate::drivers::pay_with_income(d, job.kind, job.units, job.distance_km, job.urgency, job.ferry_price, &job.cargo, level, skills, income)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::defs;

    fn cement(units: u32, km: u32) -> JobInputs {
        JobInputs { kind: JobKind::Quick, units, distance_km: km, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 0.7, ..Default::default() } }
    }

    /// Spec 1.4 worked example.
    #[test]
    fn spec_example_quick_cement() {
        let p = pay(&defs(), &cement(16, 500), 3, &Skills::default());
        assert_eq!((p.fixed, p.base, p.level), (350, 3752, 112));
        assert_eq!(p.total(), 4214);
    }

    /// economy-complete.md E03, E04, E05, E06, the Barstow example (E worked examples): kind 0 is $4,166, kind 1 would be $5,727.
    #[test]
    fn e2_e3_barstow_quick_job_pays_4166_not_the_freight_market_5727() {
        let mut j = JobInputs { kind: running_kind(false, false), units: 52, distance_km: 328, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 0.334, ..Default::default() } };
        assert_eq!(pay(&defs(), &j, 0, &Skills::default()).total(), 4166);
        j.kind = offer_kind(List::FreightMarket);
        assert_eq!(pay(&defs(), &j, 0, &Skills::default()).total(), 5727);
        assert_eq!(offer_kind(List::QuickJobs), JobKind::Quick);
        assert_eq!(offer_kind(List::CargoMarket), JobKind::CargoMarket);
        assert_eq!(running_kind(true, false), JobKind::FreightMarket);
        assert_eq!(running_kind(true, true), JobKind::CargoMarket);
        assert_eq!(running_kind(false, true), JobKind::Quick);
    }

    #[test]
    fn freight_market_adds_ferry_and_uses_its_coef() {
        let mut j = cement(10, 100);
        j.kind = JobKind::FreightMarket;
        j.ferry_price = 120;
        let p = pay(&defs(), &j, 0, &Skills::default());
        assert_eq!(p.fixed, 720);
        assert_eq!(p.base, (10.0f32 * 1.0 * 0.7 * 100.0 * 0.9).trunc() as i64);
    }

    #[test]
    fn long_distance_needs_both_distance_and_rank() {
        let d = defs();
        let s = Skills { long_distance: 6, ..Default::default() };
        assert_eq!(pay(&d, &cement(10, 403), 0, &s).long_distance, 0);
        let p = pay(&d, &cement(10, 650), 0, &s);
        // 650 km passes 403 and 644: step 2, 10 %.
        assert_eq!(p.long_distance, (p.base as f32 * 0.10).trunc() as i64);
        let one = Skills { long_distance: 1, ..Default::default() };
        let p = pay(&d, &cement(10, 5000), 0, &one);
        assert_eq!(p.long_distance, (p.base as f32 * 0.05).trunc() as i64);
    }

    /// economy-complete.md E01, C07: trunc(P1 x min(level x 0.01, 1)).
    #[test]
    fn e1_level_part_is_one_percent_of_the_base_per_level_capped_at_the_base() {
        let p = pay(&defs(), &cement(10, 100), 7, &Skills::default());
        assert_eq!(p.level, (p.base as f32 * (7.0f32 * 0.01)).trunc() as i64);
        assert_eq!(pay(&defs(), &cement(10, 100), 0, &Skills::default()).level, 0);
        let p = pay(&defs(), &cement(10, 100), 150, &Skills::default());
        assert_eq!(p.level, p.base);
    }

    #[test]
    fn urgent_and_cargo_skills() {
        let d = defs();
        let s = Skills { valuable: 2, fragile: 1, urgent: 3, ..Default::default() };
        let mut j = cement(10, 100);
        j.cargo.valuable = true;
        j.cargo.fragility = 0.8;
        j.urgency = 1;
        let p = pay(&d, &j, 0, &s);
        let p1 = p.base as f32;
        assert_eq!(p.valuable, (p1 * 0.10).trunc() as i64);
        assert_eq!(p.fragile, (p1 * 0.05).trunc() as i64);
        assert_eq!(p.urgent, (0.15f32 * (p1 * 0.6)).trunc() as i64);
        j.cargo.fragility = 0.7;
        assert_eq!(pay(&d, &j, 0, &s).fragile, 0);
        j.urgency = 2;
        assert_eq!(pay(&d, &j, 0, &s).urgent, (0.15f32 * p1).trunc() as i64);
    }
}

/// Oracle vectors: the stock pay function over a grid (`tests/data/*.tsv`, economy-complete.md E01 and economy.md 1.3).
#[cfg(test)]
mod oracle_vectors {
    use super::*;
    use crate::defs::fixture::defs;

    fn rows(text: &str) -> Vec<Vec<&str>> {
        text.lines().filter(|l| !l.starts_with('#')).skip(1).map(|l| l.split('\t').collect()).collect()
    }

    /// economy-complete.md E06, E01, C07, D38 (economy.md 1.3): 50 quick-job rows, every part and the total to the dollar.
    #[test]
    fn economy_1_3_quick_job_grid_matches_stock_to_the_dollar() {
        let d = defs();
        let mut n = 0;
        for r in rows(include_str!("../tests/data/pay_stock.tsv")) {
            let p = |i: usize| r[i].parse::<f64>().unwrap();
            let job = JobInputs { kind: JobKind::Quick, units: p(2) as u32, distance_km: p(3) as u32, urgency: p(5) as u32, ferry_price: 0,
                cargo: CargoPay { unit_reward_per_km: p(4) as f32, ..Default::default() } };
            let s = Skills { long_distance: p(6) as u32, urgent: p(7) as u32, ..Default::default() };
            let got = pay(&d, &job, p(1) as u32, &s);
            let want = [p(8), p(9), p(10), p(11), p(12), p(13), p(14)].map(|v| v as i64);
            let have = [got.fixed, got.base, got.level, got.long_distance, got.valuable, got.fragile, got.urgent];
            assert_eq!(have, want, "row {r:?}");
            assert_eq!(got.total(), p(15) as i64, "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 50);
    }

    /// economy-complete.md E01, E07, D38: level part is trunc(base x min(level x 0.01, 1)) in 32-bit float (one dollar low at many
    /// levels, not the wiki's 0.015); also the skill terms, over 132 rows.
    #[test]
    fn e1_level_and_skill_grid_matches_stock_to_the_dollar() {
        let d = defs();
        let mut n = 0;
        for r in rows(include_str!("../tests/data/pay_wiki_grid.tsv")) {
            let p = |i: usize| r[i].parse::<f64>().unwrap();
            let job = JobInputs { kind: JobKind::Quick, units: p(1) as u32, distance_km: p(2) as u32, urgency: p(6) as u32, ferry_price: 0,
                cargo: CargoPay { unit_reward_per_km: p(3) as f32, fragility: p(5) as f32, valuable: p(4) != 0.0, adr_class: 0 } };
            let s = Skills { long_distance: p(7) as u32, valuable: p(8) as u32, fragile: p(9) as u32, urgent: p(10) as u32, adr: 0 };
            let got = pay(&d, &job, p(0) as u32, &s);
            let want = [p(11), p(12), p(13), p(14), p(15), p(16), p(17)].map(|v| v as i64);
            let have = [got.fixed, got.base, got.level, got.long_distance, got.valuable, got.fragile, got.urgent];
            assert_eq!(have, want, "row {r:?}");
            assert_eq!(got.total(), p(18) as i64, "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 132);
    }

    /// Drivers-garages 6.3 step 3: a hired job's pay is `pay_with_income`, income factor included.
    #[test]
    fn hired_job_pay_goes_through_pay_with_income() {
        let d = defs();
        let cargo = CargoPay { unit_reward_per_km: 0.7, ..Default::default() };
        for kind in [JobKind::HiredFreight, JobKind::HiredCargo] {
            let j = JobInputs { kind, units: 16, distance_km: 500, urgency: 0, ferry_price: 0, cargo };
            let s = Skills::default();
            // Stock factor: `pay` and `pay_hired` both equal the shared routine.
            let direct = crate::drivers::pay_with_income(&d, kind, 16, 500, 0, 0, &cargo, 3, &s, INCOME_FACTOR);
            assert_eq!(pay(&d, &j, 3, &s), direct);
            assert_eq!(pay_hired(&d, &j, 3, &s, INCOME_FACTOR), direct);
            // A non-stock factor reaches the routine and changes the pay.
            let half = crate::drivers::pay_with_income(&d, kind, 16, 500, 0, 0, &cargo, 3, &s, 0.5);
            assert_eq!(pay_hired(&d, &j, 3, &s, 0.5), half);
            assert!(half.total() < direct.total());
            // Out-of-range factors clamp to [0, 1] inside the routine.
            assert_eq!(pay_hired(&d, &j, 3, &s, 7.0), direct);
            assert_eq!(pay_hired(&d, &j, 3, &s, -1.0).total(), 0);
        }
    }
}
