//! The tutorial hints of the first job's first segment (firstjob-complete D 2.7, DELTA row 39), as data conditions.
//!
//! `hint.engine.a`: the truck starts its engine without the electrics (`engine_ele.without`), the engine is off, any job;
//! done when the engine runs. `hint.ignition.a`: the truck needs the ignition first (`engine_ele.with`), the electrics are
//! off, any job; done when the electrics are on. Each shows once (`max_show_count 1`). Not built: `.b` and `.d`, lights, auto
//! gearbox, cameras (their timers are in the spec, the segment's first control does not reach them).
//!
//! Gap: which trucks are `engine_ele.without` is code in the stock game (the condition `can_start_engine_without_electronics`);
//! the spec measures two trucks (Volvo VNR Electric: without; Kenworth T680: with) and gives no rule. The caller passes the flag.

/// The two hints of the segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    Engine,
    Ignition,
}

impl Hint {
    #[allow(dead_code)] // the card in hud_notice.rs shows the ignition text only; the engine.a card is not wired (gap)
    /// The corner card's title (measured: "Start the engine", "Start the ignition").
    pub fn title(self) -> &'static str {
        match self {
            Hint::Engine => "Start the engine",
            Hint::Ignition => "Start the ignition",
        }
    }
}

/// What the conditions read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Inputs {
    /// `cond.engine_ele.without`: the truck can start its engine without switching the electrics on first.
    pub engine_ele_without: bool,
    pub engine_on: bool,
    pub electrics_on: bool,
    /// Any job (truck, bus or car) is active.
    pub job: bool,
}

/// The hint whose conditions hold now, if any.
pub fn wanted(i: &Inputs) -> Option<Hint> {
    if !i.job {
        return None;
    }
    if i.engine_ele_without {
        (!i.engine_on).then_some(Hint::Engine)
    } else {
        (!i.electrics_on).then_some(Hint::Ignition)
    }
}

/// Whether the hint has completed (its completion condition holds).
pub fn complete(h: Hint, i: &Inputs) -> bool {
    match h {
        Hint::Engine => i.engine_on,
        Hint::Ignition => i.electrics_on,
    }
}

/// The hint's run: shows once, stays until complete.
#[derive(Default)]
pub struct Run {
    shown: Option<Hint>,
    used: bool,
}

impl Run {
    /// One step: the hint to show now (`None` when none, or after the single show completed).
    pub fn update(&mut self, i: &Inputs) -> Option<Hint> {
        if let Some(h) = self.shown {
            if complete(h, i) {
                self.shown = None;
            }
            return self.shown;
        }
        if !self.used && let Some(h) = wanted(i) {
            self.used = true;
            self.shown = Some(h);
        }
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D R28, R31: M0 (engine without electrics) shows engine.a; h1 (needs the ignition) shows ignition.a; no job, no hint.
    #[test]
    fn the_truck_decides_which_hint() {
        let m0 = Inputs { engine_ele_without: true, job: true, ..Inputs::default() };
        let h1 = Inputs { engine_ele_without: false, job: true, ..Inputs::default() };
        assert_eq!(wanted(&m0), Some(Hint::Engine));
        assert_eq!(wanted(&h1), Some(Hint::Ignition));
        assert_eq!(wanted(&Inputs { job: false, ..m0 }), None);
    }

    /// Each hint completes on its own condition and shows once.
    #[test]
    fn shows_once_and_completes() {
        let mut r = Run::default();
        let off = Inputs { job: true, ..Inputs::default() };
        assert_eq!(r.update(&off), Some(Hint::Ignition));
        assert_eq!(r.update(&Inputs { electrics_on: true, ..off }), None);
        assert_eq!(r.update(&off), None, "max_show_count 1");
    }
}
