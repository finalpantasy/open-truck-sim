//! Rules: economy-complete.md A25 (A 4.4). The destination list of one cargo for the offer generator. The soft cap
//! (A22) and the skill cap (A23) are inputs here: the spec text of A22 is flagged as disagreeing with job-offers.md
//! (economy-complete.md coordinator note 12-09) and the A23 rank-to-cap index is not stated, so neither is built
//! (see A:/dev/wts-re/notes/reader-questions.md).

/// One entry of a company's precomputed destination list (economy-complete.md A 4.4: destination company, km, ferry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DestEntry {
    pub company: u32,
    pub km: u16,
    /// Ferry index, -1 = none.
    pub ferry: i16,
    /// False for a dead destination or one with no item or no permanent data (4.4 step 1).
    pub usable: bool,
    /// The destination's `in_cargo` contains the cargo (4.4 step 6).
    pub accepts_cargo: bool,
    /// Country validity for the given def (4.4 step 6; the caller passes true when the path does not check it).
    pub country_valid: bool,
}

/// Cargo and caps of one destination walk (economy-complete.md A 4.4).
#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    /// `cargo.minimum_distance`; applies only when > 0.
    pub min: u32,
    /// `cargo.maximum_distance`; applies only when > 0.
    pub max: u32,
    /// Soft cap in km, none = no soft cap.
    pub soft_cap: Option<u32>,
    /// Skill cap in km, none = no cap (rank 6).
    pub skill_cap: Option<u32>,
}

/// Destination list for one cargo (economy-complete.md A25, A 4.4 steps 1 to 6): the kept entries in stored order and
/// N, the number of kept entries before the first entry with km above the soft cap (N = the count when there is none).
pub fn destinations_for_cargo(list: &[DestEntry], lim: &Limits) -> (Vec<DestEntry>, usize) {
    let mut kept = Vec::new();
    let mut n: Option<usize> = None;
    for e in list {
        if !e.usable {
            continue;
        }
        let km = u32::from(e.km);
        if lim.min > 0 && km < lim.min {
            continue;
        }
        if lim.max > 0 && km > lim.max {
            break;
        }
        if n.is_none() && lim.soft_cap.is_some_and(|c| km > c) {
            n = Some(kept.len());
        }
        if lim.skill_cap.is_some_and(|c| km > c) {
            break;
        }
        if e.accepts_cargo && e.country_valid {
            kept.push(*e);
        }
    }
    let n = n.unwrap_or(kept.len());
    (kept, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(company: u32, km: u16) -> DestEntry {
        DestEntry { company, km, ferry: -1, usable: true, accepts_cargo: true, country_valid: true }
    }

    /// economy-complete.md A25: dead entries and entries below the minimum are skipped; the first km above the maximum
    /// stops the walk (4.4 steps 1 to 3).
    #[test]
    fn a25_dead_min_and_max() {
        let mut dead = e(2, 150);
        dead.usable = false;
        let list = [e(1, 50), dead, e(3, 200), e(4, 400), e(5, 600)];
        let lim = Limits { min: 100, max: 500, ..Default::default() };
        let (kept, n) = destinations_for_cargo(&list, &lim);
        assert_eq!(kept.iter().map(|k| k.company).collect::<Vec<_>>(), [3, 4]);
        assert_eq!(n, 2);
    }

    /// economy-complete.md A25: N counts kept entries before the first km above the soft cap, over the kept list
    /// (4.4 step 4, section 8 row "soft cap N"); the skill cap stops the walk (step 5); in_cargo and validity filter
    /// (step 6).
    #[test]
    fn a25_soft_cap_count_skill_cap_and_filters() {
        let mut other = e(2, 120);
        other.accepts_cargo = false;
        let mut bad = e(3, 130);
        bad.country_valid = false;
        let list = [e(1, 100), other, bad, e(4, 300), e(5, 500), e(6, 900)];
        let lim = Limits { soft_cap: Some(250), skill_cap: Some(600), ..Default::default() };
        let (kept, n) = destinations_for_cargo(&list, &lim);
        assert_eq!(kept.iter().map(|k| k.company).collect::<Vec<_>>(), [1, 4, 5]);
        assert_eq!(n, 1);
        // No soft cap: N is the count (section 8, "Soft cap none").
        let (kept, n) = destinations_for_cargo(&list, &Limits { skill_cap: Some(600), ..Default::default() });
        assert_eq!((kept.len(), n), (3, 3));
    }
}
