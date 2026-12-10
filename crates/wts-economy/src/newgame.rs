//! Rules: economy-complete.md A63, D 3.1, D01 (new career money and bank defaults).
//! The economy side of a new career (spec `new-game.md` 4, `first-job.md` 1): the starting state and the router
//! that decides which screen a loaded profile goes to. Numbers come from the player's install
//! (`/def/initial_save/normal/game.sii`), never from here.

use crate::access::{self, Access};
use crate::Economy;
use crate::bank::Bank;
use crate::pay::Skills;
pub use wts_save::first::AiDriver;

/// Game minute a new career starts at (`game_time` of the initial save, spec `first-job.md` 2.3).
pub const START_MINUTE: u32 = 600;

/// `player.flags` bit 5 (value 32): set at the end of the garage intro after Company Branding (`new-game.md` 4.1).
pub const FLAG_BRANDING_DONE: u32 = 32;

/// `player.flags` bit 6 (value 64): set by the after-intro event that opens the home screen (firstjob-complete E R30).
pub const FLAG_AFTER_INTRO: u32 = 64;

/// The first value of `field` in a text save (`bank.money_account: 1500`), as a whole number.
pub fn text_field(text: &str, field: &str) -> Option<i64> {
    text.lines().find_map(|l| {
        let (k, v) = l.trim().split_once(':')?;
        (k.trim() == field).then(|| v.trim().parse().ok()).flatten()
    })
}

/// A new career before anything is bought: the initial save's money, no XP, no loans, the starter lock list.
pub fn new_career(initial_money: i64) -> (Economy, Access) {
    let econ = Economy { bank: Bank::new(initial_money), xp: 0, skills: Skills::default() };
    // firstjob-complete C 2.7: the initial save lists 30; the load refresh and the desktop add the rest.
    (econ, Access::initial())
}

/// `driver_xp_scale` of `economy_data_xp.sii` (C 2.6).
pub const DRIVER_XP_SCALE: f64 = 2.0;
/// Level cap of a new career's driver pool: the next level tier's minimum level (C 2.6).
pub const DRIVER_LEVEL_CAP: usize = 5;
/// `max_rank` of `skill_data.sii` (C 2.6).
pub const SKILL_MAX_RANK: u32 = 6;

/// The profile `face` as the driver unit number: read as a decimal integer, a non-numeric value such as `empty` is 0
/// (C 2.6 step 1, strtol rule).
pub fn face_index(face: &str) -> u32 {
    let t = face.trim_start();
    let t = t.strip_prefix('+').unwrap_or(t);
    let digits: String = t.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

/// The cumulative XP thresholds of the driver levels, `trunc(level_xp[k] x scale)` summed over the first `cap` entries
/// (400, 1400, 2800, 4600, 6800 for 200, 500, 700, 900, 1100).
pub fn driver_thresholds(level_xp: &[u32], scale: f64, cap: usize) -> Vec<u32> {
    let mut sum = 0u32;
    level_xp.iter().take(cap).map(|&x| {
        sum += (f64::from(x) * scale) as u32;
        sum
    }).collect()
}

/// A driver's XP from one 32-bit draw (C 2.6): the range is `xpMin = trunc(level_xp[0] x scale)` to
/// `xpMax` (the last threshold), `R = xpMax - xpMin`; `r = (u >> 9) x 2^-23 x 2` in [0, 2); below 1 `d = sqrt(r) R / 2`,
/// else `d = (1 - sqrt(r - 1)) R`; XP = xpMin + trunc(d).
pub fn driver_xp(u: u32, thresholds: &[u32]) -> u32 {
    let (min, max) = (thresholds.first().copied().unwrap_or(0), thresholds.last().copied().unwrap_or(0));
    let range = f64::from(max - min);
    let r = f64::from(u >> 9) * (1.0 / 8_388_608.0) * 2.0;
    let d = if r < 1.0 { r.sqrt() * range * 0.5 } else { (1.0 - (r - 1.0).sqrt()) * range };
    min + d as u32
}

/// The level of an XP value: how many thresholds it has reached.
pub fn driver_level(xp: u32, thresholds: &[u32]) -> u32 {
    thresholds.iter().filter(|&&t| xp >= t).count() as u32
}

/// The AI driver pool of a new career (C 2.6): one driver per name index except the player's face, in ascending
/// order; each takes one draw for the XP, then one draw per level for a skill. Training policy 0: the candidates are
/// the skills below `SKILL_MAX_RANK`, in the order long_dist, heavy, fragile, urgent, mechanical, adr; the pick is
/// `(next x count) >> 32`; an ADR pick sets the next bit of the class mask (1, 3, 7...), whose rank is its bit count.
/// The pool is then sorted by XP, highest first (ties by index; any order is allowed).
/// `next` is the economy's MT19937, seeded once from the time (the seed is not saved).
pub fn build_driver_pool(names: &[u32], face: u32, level_xp: &[u32], mut next: impl FnMut() -> u32) -> Vec<AiDriver> {
    let thresholds = driver_thresholds(level_xp, DRIVER_XP_SCALE, DRIVER_LEVEL_CAP);
    let mut pool = Vec::with_capacity(names.len());
    for &index in names.iter().filter(|&&n| n != face) {
        let xp = driver_xp(next(), &thresholds);
        // [adr, long_dist, heavy, fragile, urgent, mechanical]
        let mut skills = [0u32; 6];
        const ORDER: [usize; 6] = [1, 2, 3, 4, 5, 0];
        let rank = |skills: &[u32; 6], k: usize| if k == 0 { skills[0].count_ones() } else { skills[k] };
        for _ in 0..driver_level(xp, &thresholds) {
            let open: Vec<usize> = ORDER.iter().copied().filter(|&k| rank(&skills, k) < SKILL_MAX_RANK).collect();
            if open.is_empty() {
                break;
            }
            let k = open[((u64::from(next()) * open.len() as u64) >> 32) as usize];
            skills[k] = if k == 0 { (skills[0] << 1) | 1 } else { skills[k] + 1 };
        }
        pool.push(AiDriver { index, xp, skills });
    }
    pool.sort_by(|a, b| b.xp.cmp(&a.xp).then(a.index.cmp(&b.index)));
    pool
}

/// What the start router sees of a loaded profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// `player.hq_city`; empty when none is chosen or the saved one no longer exists.
    pub hq_city: String,
    /// Profile `brand` (the Truck Preference's `truck_desktop` file name, e.g. `volvo_vnr_e`).
    pub brand: String,
    pub flags: u32,
    pub company_name: String,
    pub company_logo: String,
}

/// The screen a load goes to, checked in this order after every load (`new-game.md` 4.1 step 3). The re-park
/// check does not apply to a new career.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    SelectHq,
    TruckPreference,
    CompanyBranding,
    /// Bit 3 set, bit 5 clear, name and logo set (quit during the garage intro): the intro plays again
    /// (`first-job.md` 9.7 step 4, 9.8 gap 6).
    GarageIntro,
    Enter,
}

pub fn start_router(p: &Profile) -> Start {
    if p.hq_city.is_empty() {
        Start::SelectHq
    } else if p.brand.is_empty() {
        Start::TruckPreference
    } else if p.flags & access::FLAG_FIRST_JOB_PAST != 0 && p.flags & FLAG_BRANDING_DONE == 0 && (p.company_name.is_empty() || p.company_logo.is_empty()) {
        Start::CompanyBranding
    } else if p.flags & access::FLAG_FIRST_JOB_PAST != 0 && p.flags & FLAG_BRANDING_DONE == 0 {
        Start::GarageIntro
    } else {
        Start::Enter
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVEL_XP: [u32; 5] = [200, 500, 700, 900, 1100];

    /// C 2.6: the field table values (thresholds, range, face rule).
    #[test]
    fn driver_field_table_values() {
        assert_eq!(driver_thresholds(&LEVEL_XP, DRIVER_XP_SCALE, DRIVER_LEVEL_CAP), [400, 1400, 2800, 4600, 6800]);
        let t = driver_thresholds(&LEVEL_XP, DRIVER_XP_SCALE, DRIVER_LEVEL_CAP);
        assert_eq!(driver_xp(0, &t), 400, "r = 0 gives xpMin");
        assert_eq!(driver_xp(u32::MAX, &t), 400, "r just under 2: d = (1 - sqrt(1 - eps)) R is under 1");
        assert_eq!(driver_xp(1 << 30, &t), 400 + 2262, "r = 0.5: d = sqrt(0.5) x 6400 / 2");
        // u >> 9 = 2^22 -> r = 1 -> second branch: d = R
        assert_eq!(driver_xp(1 << 31, &t), 6800);
        assert_eq!(driver_level(399, &t), 0);
        assert_eq!(driver_level(400, &t), 1);
        assert_eq!(driver_level(6569, &t), 4);
        assert_eq!((face_index("10"), face_index("empty"), face_index("0"), face_index("123")), (10, 0, 0, 123));
    }

    /// economy-complete.md A63: new-game driver pool. 354 drivers for 355 names, the face skipped, sorted by XP highest first, one skill rank per level.
    #[test]
    fn the_pool_is_sorted_by_xp_and_skills_match_levels() {
        let names: Vec<u32> = (0..355).collect();
        let mut state = 0x1234_5678u32;
        let next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let pool = build_driver_pool(&names, 10, &LEVEL_XP, next);
        assert_eq!(pool.len(), 354);
        assert!(pool.iter().all(|d| d.index != 10));
        assert!(pool.windows(2).all(|w| w[0].xp >= w[1].xp), "highest XP first");
        let t = driver_thresholds(&LEVEL_XP, DRIVER_XP_SCALE, DRIVER_LEVEL_CAP);
        for d in &pool {
            assert!((400..=6800).contains(&d.xp));
            let sum = d.skills[0].count_ones() + d.skills[1..].iter().sum::<u32>();
            assert_eq!(sum, driver_level(d.xp, &t), "one rank per level: {d:?}");
            assert!(matches!(d.skills[0], 0 | 1 | 3 | 7 | 15 | 31 | 63));
        }
        // face empty reads as 0: indices 1..=354 remain
        let pool = build_driver_pool(&names, face_index("empty"), &LEVEL_XP, || 0);
        assert!(pool.iter().all(|d| d.index != 0) && pool.len() == 354);
    }

    #[test]
    fn a_new_career_starts_with_the_initial_save_money_and_the_starter_locks() {
        // economy-complete.md D 3.1, D01: money 1500 [data], no loans, overdraft false.
        let money = text_field("SiiNunit\n{\nbank : _nameless.1 {\n money_account: 1500\n}\n}", "money_account").unwrap();
        let (e, a) = new_career(money);
        assert_eq!((e.bank.balance, e.xp), (1500, 0));
        assert_eq!(a.saved().len(), 30, "row 26: the initial save lists 30; 36 after the load refresh, 38 after the first desktop");
        assert_eq!(START_MINUTE, 600);
    }

    #[test]
    fn the_router_asks_for_hq_then_truck_then_branding() {
        let mut p = Profile::default();
        assert_eq!(start_router(&p), Start::SelectHq);
        p.hq_city = "san_diego".into();
        assert_eq!(start_router(&p), Start::TruckPreference);
        p.brand = "volvo_vnr_e".into();
        assert_eq!(start_router(&p), Start::Enter);
        // branding only after the first job (bit 3), until bit 5 is set
        p.flags = access::FLAG_FIRST_JOB_PAST;
        assert_eq!(start_router(&p), Start::CompanyBranding);
        p.company_name = "Acme".into();
        p.company_logo = "logo_1".into();
        assert_eq!(start_router(&p), Start::GarageIntro);
        p.flags |= FLAG_BRANDING_DONE;
        assert_eq!(start_router(&p), Start::Enter);
        p.flags &= !FLAG_BRANDING_DONE;
        p.company_name.clear();
        p.flags |= FLAG_BRANDING_DONE;
        assert_eq!(start_router(&p), Start::Enter);
    }
}
