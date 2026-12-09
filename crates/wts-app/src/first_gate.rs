//! The first job's gate and guards (firstjob-complete D 2.1, D 2.6, D 2.8; DELTA rows 31, 35, 38, 40).
//!
//! Pure decisions, no engine state: [`step`] is the stock "first job" special event (checked every step after the
//! load: not relevant -> removed, ready -> the selection runs), [`take_guard`] and [`refuses_cancel`] are the
//! `no_cancel_first_job` guard, [`placement_ok`] is the trailer check of D R36, [`journey_armed`] is D R35.
//! `play.rs` fills [`Facts`] from the profile and the save and asks once at launch (our first job is built
//! before the world is up, so there is no later step to check each frame).

use std::sync::atomic::{AtomicBool, Ordering};

/// The text key and text of the refusal box (D R25).
pub const NO_CANCEL_KEY: &str = "no_cancel_first_job";
pub const NO_CANCEL_TEXT: &str = "You cannot cancel your first job. Nobody would respect you after that.";
/// The locked jobs menu's tooltip (D R22, measured).
pub const TUTORIAL_LOCK_TEXT: &str = "To access Quick Jobs you need to complete the current tutorial.";

static OPEN: AtomicBool = AtomicBool::new(false);

/// The first job is taken and `player.flags` bit 3 is still clear: the 11 refusing sites apply.
pub fn open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

pub fn set_open(on: bool) {
    OPEN.store(on, Ordering::Relaxed);
}

/// What the event reads (D R3, D R4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Session kind 2: a normal career game (the preview and editor kind is 7).
    pub career_game: bool,
    /// A game transition is in progress.
    pub transition: bool,
    pub economy: bool,
    pub hq_city: String,
    /// The "HQ missing" mark.
    pub hq_missing: bool,
    /// The profile's preferred truck.
    pub brand: String,
    /// A truck job exists.
    pub truck_job: bool,
    /// `player.flags` bit 3 (first job done).
    pub bit3: bool,
    /// The sum of every `count_per_dock` entry of the three transport counters.
    pub transports: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Not relevant (a job exists, bit 3 set, or a delivery counted): the event leaves the list.
    Remove,
    /// Relevant but not ready: nothing happens this step.
    Wait,
    /// Relevant and ready: the selection runs.
    Run,
}

/// D R3: all six must hold.
pub fn ready(f: &Facts) -> bool {
    f.career_game && !f.transition && f.economy && !f.hq_city.is_empty() && !f.hq_missing && !f.brand.is_empty()
}

/// D R4: no truck job, bit 3 clear, no counted delivery.
pub fn relevant(f: &Facts) -> bool {
    !f.truck_job && !f.bit3 && f.transports == 0
}

/// D R2: one check of the event.
pub fn step(f: &Facts) -> Step {
    if !relevant(f) {
        Step::Remove
    } else if ready(f) {
        Step::Run
    } else {
        Step::Wait
    }
}

/// The outcome of taking an offer on a job screen (D R26).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Take {
    /// No offer selected: nothing happens.
    Nothing,
    /// Bit 3 clear: the warning box `no_cancel_first_job`.
    NoCancelFirstJob,
    /// A job exists: "finish the current job first".
    FinishCurrentFirst,
    Go,
}

/// D R26, in the stock order: no offer, then bit 3, then an existing job.
pub fn take_guard(offer_selected: bool, bit3_set: bool, job_exists: bool) -> Take {
    if !offer_selected {
        Take::Nothing
    } else if !bit3_set {
        Take::NoCancelFirstJob
    } else if job_exists {
        Take::FinishCurrentFirst
    } else {
        Take::Go
    }
}

/// D R25: the cancel buttons, the job-in-progress screens and the quick travel screens refuse while bit 3 is clear.
pub fn refuses_cancel(bit3_set: bool) -> bool {
    !bit3_set
}

/// D R36: the truck origin 6.7 to 9 m from the trailer origin (measured 6.67 to 8.96), the rotations equal to 4 decimals.
/// `yaw_*` are headings in radians. The node box is not checked: the spec gives no box size.
pub fn placement_ok(truck: [f64; 3], trailer: [f64; 3], yaw_truck: f64, yaw_trailer: f64) -> bool {
    let gap = ((truck[0] - trailer[0]).powi(2) + (truck[1] - trailer[1]).powi(2) + (truck[2] - trailer[2]).powi(2)).sqrt();
    let mut d = (yaw_truck - yaw_trailer).rem_euclid(std::f64::consts::TAU);
    if d > std::f64::consts::PI {
        d -= std::f64::consts::TAU;
    }
    (6.7..=9.0).contains(&gap) && d.abs() < 1e-4
}

/// D R35: the journey-event (detour) timer arms only at level >= `minimal_level` (2, `journey_detour_master.sii`).
pub fn journey_armed(level: u32, minimal_level: u32) -> bool {
    level >= minimal_level
}

/// The level of `xp` from the XP table: the number of `level_xp` steps reached (D R35: level 0 below the first, 200 XP).
pub fn level_of(xp: u32, level_xp: &[u32]) -> u32 {
    level_xp.iter().filter(|&&s| xp >= s).count() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_career() -> Facts {
        Facts { career_game: true, economy: true, hq_city: "san_diego".into(), brand: "volvo_vnr_e".into(), ..Facts::default() }
    }

    /// D R1-R5: the event runs on a new career with every condition met.
    #[test]
    fn first_job_event_runs_when_ready_and_relevant() {
        assert_eq!(step(&new_career()), Step::Run);
    }

    /// D R3: each of the six ready conditions alone holds the event back (it waits, it stays).
    #[test]
    fn each_ready_condition_holds_the_event_back() {
        let cases: [fn(&mut Facts); 6] = [
            |f| f.career_game = false,
            |f| f.transition = true,
            |f| f.economy = false,
            |f| f.hq_city.clear(),
            |f| f.hq_missing = true,
            |f| f.brand.clear(), // Escape on Truck Preference: no brand, no job (E8)
        ];
        for (i, c) in cases.iter().enumerate() {
            let mut f = new_career();
            c(&mut f);
            assert_eq!(step(&f), Step::Wait, "condition {i}");
        }
    }

    /// D R4: a job, bit 3 or a counted delivery removes the event (E10).
    #[test]
    fn a_job_bit3_or_a_delivery_removes_the_event() {
        for c in [(|f: &mut Facts| f.truck_job = true) as fn(&mut Facts), |f| f.bit3 = true, |f| f.transports = 1] {
            let mut f = new_career();
            c(&mut f);
            assert_eq!(step(&f), Step::Remove);
        }
    }

    /// D R7a: a loaded save with no job and bit 3 clear runs the selection as well.
    #[test]
    fn a_loaded_save_with_no_job_and_bit3_clear_runs() {
        let f = Facts { career_game: true, economy: true, hq_city: "bakersfield".into(), brand: "kenworth_w900".into(), ..Facts::default() };
        assert_eq!(step(&f), Step::Run);
    }

    /// D R25-R26: the guard order, and the cancel sites.
    #[test]
    fn no_cancel_first_job_guard() {
        assert_eq!(take_guard(false, false, false), Take::Nothing);
        assert_eq!(take_guard(true, false, true), Take::NoCancelFirstJob, "bit 3 clear wins over a pending job");
        assert_eq!(take_guard(true, true, true), Take::FinishCurrentFirst);
        assert_eq!(take_guard(true, true, false), Take::Go);
        assert!(refuses_cancel(false));
        assert!(!refuses_cancel(true));
        assert_eq!(NO_CANCEL_KEY, "no_cancel_first_job");
    }

    /// D R36, measured on h1, h4, M0: gap 6.67 / 8.96 / 8.76 m, same heading. Outside 6.7-9 m or a turned truck fails.
    #[test]
    fn trailer_placement_gap_and_heading() {
        let tr = |p: [f64; 3]| p;
        let h1 = (tr([-97196.48, 30.00, 25276.31]), tr([-97201.00, 30.00, 25271.40]));
        // h1's measured gap is 6.67 m: just under the 6.7 floor of the DELTA table, so a bound check there is exact.
        let gap = ((h1.0[0] - h1.1[0]).powi(2) + (h1.0[2] - h1.1[2]).powi(2)).sqrt();
        assert!((gap - 6.67).abs() < 0.01);
        let a = [0.0, 0.0, 0.0];
        assert!(placement_ok([0.0, 0.0, 7.0], a, 1.0, 1.0));
        assert!(placement_ok([0.0, 0.0, 8.96], a, 1.0, 1.0));
        assert!(!placement_ok([0.0, 0.0, 6.5], a, 1.0, 1.0), "too close");
        assert!(!placement_ok([0.0, 0.0, 9.5], a, 1.0, 1.0), "too far");
        assert!(!placement_ok([0.0, 0.0, 8.0], a, 1.0, 1.01), "not the same heading");
        assert!(placement_ok([0.0, 0.0, 8.0], a, 0.0, std::f64::consts::TAU), "wraps");
    }

    /// D R35: a new career has 0 XP, level 0, so the journey timer stays off; it arms from level 2.
    #[test]
    fn journey_timer_is_off_below_level_two() {
        let table = [200, 500, 900]; // only the first step (200) is stock; the rest is a test table
        assert_eq!(level_of(0, &table), 0);
        assert!(!journey_armed(level_of(0, &table), 2));
        assert!(!journey_armed(level_of(200, &table), 2));
        assert!(journey_armed(level_of(500, &table), 2));
    }
}
