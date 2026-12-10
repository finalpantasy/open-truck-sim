//! Junctions (plan §3.5-3.6): HCM critical gaps and follow-up headways per driver, gap acceptance that
//! eases slowly with waiting time, do-not-block-the-box, all-way stop first come first served, a deadlock
//! breaker, and the yellow-light stop/go decision with rare red runners.

use crate::core::{DriverParams, Rng, VehId, NONE};
use crate::road::Movement;

/// How a yellow onset is decided.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YellowRule {
    /// Per-driver logistic curve (NCHRP 3-95 style).
    #[default]
    Logistic,
    /// Stock behavior: yellow is treated as red, stop unless physically impossible.
    TreatAsRed,
}

/// Tunables of this model (data, mod-overridable through `params.rs`). Defaults = the research values the
/// doc comments cite.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ConflictParams {
    /// Yellow decision rule.
    pub yellow_rule: YellowRule,
    /// Major road has four lanes (HCM uses different base gaps and heavy-vehicle adjustments).
    pub four_lane: bool,
    /// Base critical headways (s), two-lane major road. HCM 7th ed. two-way stop control, Exhibit 20-12
    /// (HCM 6th ed. Exhibit 20-11): major left 4.1, minor right 6.2, minor through 6.5, minor left 7.1.
    pub tc_major_left: f32,
    pub tc_minor_right: f32,
    pub tc_minor_through: f32,
    pub tc_minor_left: f32,
    /// Four-lane major road variants, same exhibit: major left 4.1, minor right 6.9, through 6.5, left 7.5.
    pub tc4_major_left: f32,
    pub tc4_minor_right: f32,
    pub tc4_minor_through: f32,
    pub tc4_minor_left: f32,
    /// Heavy-vehicle critical-gap adjustment (s), same exhibit: +1.0 two-lane, +2.0 four-lane.
    pub heavy_tc: f32,
    pub heavy_tc4: f32,
    /// Grade adjustment per percent of upgrade (s/%), same exhibit: 0.1 minor right, 0.2 minor through and left.
    pub grade_right: f32,
    pub grade_through_left: f32,
    /// Base follow-up headways tf (s), same exhibit: major left 2.2, minor right 3.3, through 4.0, left 3.5.
    pub tf_major_left: f32,
    pub tf_minor_right: f32,
    pub tf_minor_through: f32,
    pub tf_minor_left: f32,
    /// Heavy-vehicle follow-up adjustment (s), same exhibit: +0.9 major left, +1.0 minor movements.
    pub heavy_tf_major: f32,
    pub heavy_tf_minor: f32,
    /// Roundabout entry, single lane: critical headway 5.19 s, follow-up 3.19 s (HCM 6th ed. Chapter 22,
    /// single-lane entry calibration).
    pub tc_roundabout: f32,
    pub tf_roundabout: f32,
    /// Heavy-vehicle roundabout adjustments (s). CHOSEN: same size as the two-way stop minor adjustments.
    pub heavy_tc_roundabout: f32,
    pub heavy_tf_roundabout: f32,
    /// Waiting eases the critical gap: fraction lost per 10 s waited. CHOSEN (plan: "shrinking slowly with
    /// waiting time"; drivers accept shorter gaps after long delays, e.g. Mahmassani and Sheffi 1981).
    pub ease_per_10s: f32,
    /// Floor of the easing multiplier. CHOSEN.
    pub ease_floor: f32,
    /// Red-runner entry probability decay time constant (s). CHOSEN: most red entries fall in the
    /// first second of red (red-light running field studies, e.g. Bonneson and Zimmerman, TTI 2004).
    pub red_decay_s: f32,
    /// After this many seconds of red nobody enters. CHOSEN.
    pub red_cutoff_s: f32,
    /// Scale on red entries when `red_runner` is set. 1.0 = the runner enters with the decay curve; the
    /// runner fraction itself (~0.1 %, US range 0.05-0.6 %) lives in the driver sampler.
    pub red_scale: f32,
}

impl Default for ConflictParams {
    fn default() -> Self {
        Self {
            yellow_rule: YellowRule::Logistic,
            four_lane: false,
            tc_major_left: 4.1,
            tc_minor_right: 6.2,
            tc_minor_through: 6.5,
            tc_minor_left: 7.1,
            tc4_major_left: 4.1,
            tc4_minor_right: 6.9,
            tc4_minor_through: 6.5,
            tc4_minor_left: 7.5,
            heavy_tc: 1.0,
            heavy_tc4: 2.0,
            grade_right: 0.1,
            grade_through_left: 0.2,
            tf_major_left: 2.2,
            tf_minor_right: 3.3,
            tf_minor_through: 4.0,
            tf_minor_left: 3.5,
            heavy_tf_major: 0.9,
            heavy_tf_minor: 1.0,
            tc_roundabout: 5.19,
            tf_roundabout: 3.19,
            heavy_tc_roundabout: 1.0,
            heavy_tf_roundabout: 1.0,
            ease_per_10s: 0.03,
            ease_floor: 0.8,
            red_decay_s: 0.7,
            red_cutoff_s: 3.0,
            red_scale: 1.0,
        }
    }
}

/// Base critical gap (s) for a movement, before adjustments (two-lane or four-lane per `cfg.four_lane`).
pub fn base_critical_gap(cfg: &ConflictParams, m: Movement) -> f32 {
    let f = cfg.four_lane;
    match m {
        Movement::MajorLeft => if f { cfg.tc4_major_left } else { cfg.tc_major_left },
        Movement::MinorRight => if f { cfg.tc4_minor_right } else { cfg.tc_minor_right },
        Movement::MinorThrough => if f { cfg.tc4_minor_through } else { cfg.tc_minor_through },
        Movement::MinorLeft => if f { cfg.tc4_minor_left } else { cfg.tc_minor_left },
        Movement::RoundaboutEntry => cfg.tc_roundabout,
        // Major through and right turns have the right of way: no gap needed.
        Movement::MajorThrough | Movement::MajorRight => 0.0,
    }
}

/// Multiplier on the critical gap after waiting `wait_s` seconds: 1 at no wait, falling by `ease_per_10s`
/// per 10 s to `ease_floor`.
pub fn wait_easing(cfg: &ConflictParams, wait_s: f32) -> f32 {
    (1.0 - cfg.ease_per_10s * wait_s.max(0.0) / 10.0).max(cfg.ease_floor)
}

/// Critical gap (s) for this driver: base + heavy vehicle + grade, times the driver's gap multiplier,
/// shrinking slowly with `wait_s` to a floor.
pub fn critical_gap(cfg: &ConflictParams, m: Movement, heavy: bool, grade_pct: f32, p: &DriverParams, wait_s: f32) -> f32 {
    let base = base_critical_gap(cfg, m);
    if base <= 0.0 {
        return 0.0;
    }
    let heavy_adj = if !heavy {
        0.0
    } else if m == Movement::RoundaboutEntry {
        cfg.heavy_tc_roundabout
    } else if cfg.four_lane {
        cfg.heavy_tc4
    } else {
        cfg.heavy_tc
    };
    // HCM grade term: only upgrades lengthen the gap; applies to minor movements.
    let grade_adj = grade_pct.max(0.0)
        * match m {
            Movement::MinorRight => cfg.grade_right,
            Movement::MinorThrough | Movement::MinorLeft => cfg.grade_through_left,
            _ => 0.0,
        };
    (base + heavy_adj + grade_adj) * p.gap_mult * wait_easing(cfg, wait_s)
}

/// Follow-up headway (s) for this driver.
pub fn follow_up(cfg: &ConflictParams, m: Movement, heavy: bool, p: &DriverParams) -> f32 {
    let (base, hv) = match m {
        Movement::MajorLeft => (cfg.tf_major_left, cfg.heavy_tf_major),
        Movement::MinorRight => (cfg.tf_minor_right, cfg.heavy_tf_minor),
        Movement::MinorThrough => (cfg.tf_minor_through, cfg.heavy_tf_minor),
        Movement::MinorLeft => (cfg.tf_minor_left, cfg.heavy_tf_minor),
        Movement::RoundaboutEntry => (cfg.tf_roundabout, cfg.heavy_tf_roundabout),
        Movement::MajorThrough | Movement::MajorRight => return 0.0,
    };
    (base + if heavy { hv } else { 0.0 }) * p.gap_mult
}

/// Accept a gap: time until the next conflicting vehicle reaches the crossing, versus the critical gap.
pub fn accept(gap_s: f32, crit_s: f32) -> bool {
    gap_s >= crit_s
}

/// All-way stop: arrival-ordered queue of vehicles waiting at their stop lines (fixed capacity).
#[derive(Clone, Debug)]
pub struct AllWayStop {
    pub queue: Vec<VehId>,
    pub len: usize,
}

impl AllWayStop {
    pub fn with_capacity(n: usize) -> Self {
        Self { queue: vec![0; n], len: 0 }
    }
    /// Record arrival at the stop line (ignored if already queued, or if full).
    pub fn arrive(&mut self, id: VehId) {
        if self.queue[..self.len].contains(&id) || self.len >= self.queue.len() {
            return;
        }
        self.queue[self.len] = id;
        self.len += 1;
    }
    /// Whether `id` may go now (it is first, or nobody conflicting is ahead of it in the queue).
    pub fn may_go(&self, id: VehId, conflicts_with: impl Fn(VehId) -> bool) -> bool {
        for &q in &self.queue[..self.len] {
            if q == id {
                return true;
            }
            if conflicts_with(q) {
                return false;
            }
        }
        false // not queued
    }
    pub fn leave(&mut self, id: VehId) {
        if let Some(i) = self.queue[..self.len].iter().position(|&q| q == id) {
            self.queue.copy_within(i + 1..self.len, i);
            self.len -= 1;
        }
    }
}

/// Deadlock breaker: a wait-for relation (who waits for whom) over vehicles waiting at junctions. When a
/// cycle persists longer than `timeout_s`, the vehicle that has waited longest is told to go.
#[derive(Clone, Debug)]
pub struct DeadlockBreaker {
    /// waits_for[i] = the vehicle i waits for, NONE if none.
    pub waits_for: Vec<u32>,
    pub cycle_t: f32,
    pub timeout_s: f32,
    /// Scratch visit marks for cycle search (sized at construction, no per-tick allocation).
    mark: Vec<u32>,
}

impl DeadlockBreaker {
    pub fn with_capacity(n: usize, timeout_s: f32) -> Self {
        Self { waits_for: vec![NONE; n], cycle_t: 0.0, timeout_s, mark: vec![0; n] }
    }
    pub fn set_wait(&mut self, who: VehId, on: VehId) {
        self.waits_for[who as usize] = on;
    }
    pub fn clear_wait(&mut self, who: VehId) {
        self.waits_for[who as usize] = NONE;
    }

    /// Some vehicle on a wait-for cycle, if any. Each vehicle waits for at most one other, so every
    /// component has at most one cycle: walk from each unvisited start with a per-start stamp. O(n).
    fn find_cycle_node(&mut self) -> Option<usize> {
        let n = self.waits_for.len();
        self.mark.iter_mut().for_each(|m| *m = 0);
        for s in 0..n {
            if self.mark[s] != 0 {
                continue;
            }
            let stamp = s as u32 + 1;
            let mut cur = s;
            loop {
                if self.mark[cur] == stamp {
                    return Some(cur);
                }
                if self.mark[cur] != 0 {
                    break; // joins an earlier, cycle-free walk
                }
                self.mark[cur] = stamp;
                let nx = self.waits_for[cur];
                if nx == NONE || nx as usize >= n {
                    break;
                }
                cur = nx as usize;
            }
        }
        None
    }

    /// Advance; returns the vehicle to release when a cycle has lasted past the timeout.
    pub fn tick(&mut self, dt: f32, wait_t: &[f32]) -> Option<VehId> {
        let Some(start) = self.find_cycle_node() else {
            self.cycle_t = 0.0;
            return None;
        };
        self.cycle_t += dt;
        if self.cycle_t <= self.timeout_s {
            return None;
        }
        let w = |i: usize| wait_t.get(i).copied().unwrap_or(0.0);
        let mut best = start;
        let mut cur = self.waits_for[start] as usize;
        while cur != start {
            if w(cur) > w(best) {
                best = cur;
            }
            cur = self.waits_for[cur] as usize;
        }
        self.cycle_t = 0.0;
        Some(best as VehId)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum YellowChoice {
    Stop,
    Go,
}

/// Yellow onset decision from time to the stop line (s) and the driver's logistic curve
/// P(stop) = 1 / (1 + exp(-slope (t_to_line - t50))) (NCHRP 3-95 style). A stop that would need more than
/// the class emergency deceleration is always Go.
pub fn yellow_decision(cfg: &ConflictParams, rng: &mut Rng, p: &DriverParams, t_to_line: f32, v: f32, max_decel: f32) -> YellowChoice {
    if t_to_line <= 0.0 {
        return YellowChoice::Go;
    }
    // Constant deceleration to rest at the line: d = v t, decel = v^2 / (2 d) = v / (2 t).
    if v / (2.0 * t_to_line) > max_decel {
        return YellowChoice::Go;
    }
    if cfg.yellow_rule == YellowRule::TreatAsRed {
        return YellowChoice::Stop;
    }
    let p_stop = 1.0 / (1.0 + (-p.yellow_slope * (t_to_line - p.yellow_t50)).exp());
    if rng.f32() < p_stop { YellowChoice::Stop } else { YellowChoice::Go }
}

/// Whether a red-runner driver enters on red `t_into_red` s after the change (mostly in the first second).
pub fn runs_red(cfg: &ConflictParams, rng: &mut Rng, p: &DriverParams, t_into_red: f32) -> bool {
    if !p.red_runner || t_into_red < 0.0 || t_into_red >= cfg.red_cutoff_s {
        return false;
    }
    rng.f32() < cfg.red_scale * (-t_into_red / cfg.red_decay_s).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drv() -> DriverParams {
        DriverParams {
            latent: 0.0, v0_factor: 1.0, governed: f32::INFINITY, t_headway: 1.5, s0: 2.0, a_max: 1.5,
            b_comf: 2.0, politeness: 0.2, lc_threshold: 0.2, reaction: 1.0, gap_mult: 1.0,
            yellow_t50: 2.5, yellow_slope: 2.0, red_runner: false,
        }
    }

    #[test]
    fn hcm_base_values() {
        let mut c = ConflictParams::default();
        let p = drv();
        let g = |c: &ConflictParams, m| critical_gap(c, m, false, 0.0, &p, 0.0);
        assert_eq!(g(&c, Movement::MajorLeft), 4.1);
        assert_eq!(g(&c, Movement::MinorRight), 6.2);
        assert_eq!(g(&c, Movement::MinorThrough), 6.5);
        assert_eq!(g(&c, Movement::MinorLeft), 7.1);
        assert_eq!(g(&c, Movement::RoundaboutEntry), 5.19);
        assert_eq!(g(&c, Movement::MajorThrough), 0.0);
        c.four_lane = true;
        assert_eq!(g(&c, Movement::MinorRight), 6.9);
        assert_eq!(g(&c, Movement::MinorLeft), 7.5);
        let c = ConflictParams::default();
        assert_eq!(follow_up(&c, Movement::MajorLeft, false, &p), 2.2);
        assert_eq!(follow_up(&c, Movement::MinorRight, false, &p), 3.3);
        assert_eq!(follow_up(&c, Movement::MinorThrough, false, &p), 4.0);
        assert_eq!(follow_up(&c, Movement::MinorLeft, false, &p), 3.5);
        assert_eq!(follow_up(&c, Movement::RoundaboutEntry, false, &p), 3.19);
    }

    #[test]
    fn heavy_and_grade_adjustments() {
        let mut c = ConflictParams::default();
        let p = drv();
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        assert!(near(critical_gap(&c, Movement::MinorThrough, true, 0.0, &p, 0.0), 7.5));
        assert!(near(critical_gap(&c, Movement::MinorThrough, false, 5.0, &p, 0.0), 7.5));
        assert!(near(critical_gap(&c, Movement::MinorRight, false, 5.0, &p, 0.0), 6.7));
        assert!(near(critical_gap(&c, Movement::MinorLeft, true, 2.0, &p, 0.0), 7.1 + 1.0 + 0.4));
        assert!(near(critical_gap(&c, Movement::MajorLeft, false, 5.0, &p, 0.0), 4.1)); // no grade term
        // downgrade does not shorten
        assert!(near(critical_gap(&c, Movement::MinorThrough, false, -4.0, &p, 0.0), 6.5));
        c.four_lane = true;
        assert!(near(critical_gap(&c, Movement::MinorThrough, true, 0.0, &p, 0.0), 8.5));
        assert!(near(follow_up(&c, Movement::MajorLeft, true, &p), 3.1));
        assert!(near(follow_up(&c, Movement::MinorThrough, true, &p), 5.0));
    }

    #[test]
    fn easing_monotone_with_floor_and_gap_mult() {
        let c = ConflictParams::default();
        let mut p = drv();
        let mut last = f32::MAX;
        for w in 0..300 {
            let g = critical_gap(&c, Movement::MinorLeft, false, 0.0, &p, w as f32);
            assert!(g <= last + 1e-6);
            last = g;
        }
        assert!((last - 7.1 * c.ease_floor).abs() < 1e-4, "floor reached: {last}");
        assert!(critical_gap(&c, Movement::MinorLeft, false, 0.0, &p, 10.0) < 7.1);
        let base = critical_gap(&c, Movement::MinorThrough, true, 1.0, &p, 12.0);
        p.gap_mult = 1.3;
        let scaled = critical_gap(&c, Movement::MinorThrough, true, 1.0, &p, 12.0);
        assert!((scaled - 1.3 * base).abs() < 1e-4);
        assert!((follow_up(&c, Movement::MinorLeft, false, &p) - 3.5 * 1.3).abs() < 1e-4);
        assert!(accept(6.5, 6.5) && !accept(6.4, 6.5));
    }

    #[test]
    fn aws_fcfs() {
        let mut a = AllWayStop::with_capacity(3);
        a.arrive(10);
        a.arrive(11);
        a.arrive(10); // dedupe
        a.arrive(12);
        a.arrive(13); // full: ignored
        assert_eq!(a.len, 3);
        assert!(a.may_go(10, |_| true));
        assert!(!a.may_go(11, |o| o == 10));
        assert!(a.may_go(11, |_| false)); // non-conflicting concurrent go
        assert!(!a.may_go(12, |o| o == 11));
        assert!(a.may_go(12, |o| o == 99));
        assert!(!a.may_go(77, |_| false)); // not queued
        a.leave(10);
        assert_eq!(a.len, 2);
        assert!(a.may_go(11, |_| true));
        assert!(!a.may_go(12, |_| true));
        assert_eq!(&a.queue[..2], &[11, 12]);
        a.leave(5); // absent: no-op
        assert_eq!(a.len, 2);
    }

    #[test]
    fn deadlock_cycle_broken_after_timeout() {
        let mut d = DeadlockBreaker::with_capacity(6, 5.0);
        let waits = [1.0, 9.0, 3.0, 2.0, 50.0, 0.0];
        // 0 -> 1 -> 2 -> 3 -> 0 cycle; 4 waits on 0 (tail, longest wait but not on the cycle)
        d.set_wait(0, 1);
        d.set_wait(1, 2);
        d.set_wait(2, 3);
        d.set_wait(3, 0);
        d.set_wait(4, 0);
        for _ in 0..10 {
            assert_eq!(d.tick(0.5, &waits), None); // 5.0 s total: not past the timeout yet
        }
        assert_eq!(d.tick(0.5, &waits), Some(1));
        assert_eq!(d.cycle_t, 0.0);
        // resolved: remove an edge -> no cycle, timer stays zero
        d.clear_wait(3);
        assert_eq!(d.tick(10.0, &waits), None);
        assert_eq!(d.cycle_t, 0.0);
    }

    #[test]
    fn deadlock_none_without_cycle() {
        let mut d = DeadlockBreaker::with_capacity(4, 1.0);
        d.set_wait(0, 1);
        d.set_wait(1, 2);
        d.set_wait(3, 2);
        for _ in 0..10 {
            assert_eq!(d.tick(1.0, &[5.0; 4]), None);
        }
        assert_eq!(d.cycle_t, 0.0);
        // a self-wait counts as a cycle
        d.set_wait(2, 2);
        assert_eq!(d.tick(2.0, &[5.0; 4]), Some(2));
    }

    fn stop_rate(t: f32, v: f32, max_decel: f32) -> f32 {
        let c = ConflictParams::default();
        let p = drv();
        let mut rng = Rng::new(42);
        let n = 20000;
        let s = (0..n).filter(|_| yellow_decision(&c, &mut rng, &p, t, v, max_decel) == YellowChoice::Stop).count();
        s as f32 / n as f32
    }

    #[test]
    fn yellow_logistic() {
        let r50 = stop_rate(2.5, 10.0, 9.0);
        assert!((r50 - 0.5).abs() < 0.03, "t50 rate {r50}");
        assert!(stop_rate(4.5, 10.0, 9.0) > 0.95);
        assert!(stop_rate(0.8, 10.0, 9.0) < 0.1);
        assert!(stop_rate(1.0, 10.0, 9.0) < stop_rate(3.0, 10.0, 9.0));
        // impossible stop: v/(2t) = 25/2 = 12.5 > 9 -> always Go
        assert_eq!(stop_rate(1.0, 25.0, 9.0), 0.0);
        assert_eq!(stop_rate(0.0, 10.0, 9.0), 0.0);
    }

    #[test]
    fn yellow_treat_as_red() {
        let c = ConflictParams { yellow_rule: YellowRule::TreatAsRed, ..Default::default() };
        let p = drv();
        let mut rng = Rng::new(3);
        for _ in 0..1000 {
            let t = 1.2 + rng.f32() * 6.0;
            assert_eq!(yellow_decision(&c, &mut rng, &p, t, 10.0, 9.0), YellowChoice::Stop);
        }
        assert_eq!(yellow_decision(&c, &mut rng, &p, 1.0, 25.0, 9.0), YellowChoice::Go);
    }

    #[test]
    fn red_runner_rules() {
        let c = ConflictParams::default();
        let mut p = drv();
        let mut rng = Rng::new(7);
        for _ in 0..5000 {
            assert!(!runs_red(&c, &mut rng, &p, 0.0));
        }
        p.red_runner = true;
        let rate = |t: f32, rng: &mut Rng| (0..5000).filter(|_| runs_red(&c, rng, &p, t)).count();
        let early = rate(0.1, &mut rng);
        let mid = rate(1.5, &mut rng);
        assert!(early > mid && mid > 0, "early {early} mid {mid}");
        assert_eq!(rate(3.0, &mut rng), 0);
        assert_eq!(rate(8.0, &mut rng), 0);
    }
}
