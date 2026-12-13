//! Spawn timers per density rule (spec `traffic-complete.md` sections 5.1 to 5.3 [code]). traffic-complete 5 (all of 5.1 to 5.3).
//!
//! One [`RuleTimer`] per rule: its points held in groups by lane count, tokens per group, lane-draw thresholds, the
//! 0.1 s tick with its re-arm, and one expiry (a walk over the groups, highest first). The spawn attempt itself
//! (section 6) is the caller's closure; this file owns only the counting. Randoms are 15-bit values (0..32768) from
//! the caller, so a test can script them.

/// Group capacity C for every rule (5.1 [measured, C-P1-2]).
pub const GROUP_CAP: usize = 3;
/// The timer tick in seconds (5.2).
pub const TICK: f32 = 0.1;
/// Timer after "model not ready" (5.2, 5.3 step 4): exactly 1.0 s.
pub const MODEL_WAIT: f32 = 1.0;
/// spawn_frequency_bias (5.2 [measured, tc1]).
pub const BIAS: [f32; 2] = [0.5, 1.5];

/// Result of one spawn attempt at a point (5.3 step 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    /// A vehicle was created.
    Create,
    /// The model is not ready (6.2).
    ModelNotReady,
    /// Plain failure or retry class: try the next point.
    Fail,
}

/// How one expiry ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expiry {
    Created,
    ModelWait,
    /// Every group walk failed (or the rule's lanes are `1 0 0`).
    Failed,
}

#[derive(Clone, Debug, Default)]
struct Group {
    /// Lane count k of each point for this rule (ascending lane list length).
    points: Vec<u8>,
    tokens: u32,
    t: [f32; 2],
}

/// The timer and groups of one rule.
#[derive(Clone, Debug)]
pub struct RuleTimer {
    groups: [Group; GROUP_CAP],
    total: u32,
    pub timer: f32,
    /// `lanes: p0 p1 p2` of the rule (reset value of the thresholds).
    lanes: [f32; 3],
}

/// R = f(h) x M x Dr x K (5.2 step 3). `m` is 0 when traffic is off, paused or g_traffic <= 0.
pub fn spawn_rate(f: f32, m: f32, dr: f32, k: f32) -> f32 {
    f * m * dr * k
}

/// u = r / 32767 for a 15-bit random (5.2 step 3, 5.3 step 3).
fn unit(r: u16) -> f32 {
    r as f32 / 32767.0
}

impl Default for RuleTimer {
    fn default() -> Self {
        RuleTimer::new([1.0, 0.0, 0.0])
    }
}

impl RuleTimer {
    /// Forgets every point and token (the caller registers the points again after the player moved on); the timer
    /// keeps running.
    pub fn clear_points(&mut self) {
        for g in &mut self.groups {
            g.points.clear();
            g.tokens = 0;
        }
        self.total = 0;
        self.reset_thresholds();
    }

    pub fn new(lanes: [f32; 3]) -> RuleTimer {
        let mut t = RuleTimer { groups: Default::default(), total: 0, timer: 0.0, lanes };
        t.reset_thresholds();
        t
    }

    /// 5.1 thresholds: reset t0 = p0, t1 = p0 + p1 (group 1 has none, group 2 t0, group 3 both).
    fn reset_thresholds(&mut self) {
        for g in &mut self.groups {
            g.t = [self.lanes[0], self.lanes[0] + self.lanes[1]];
        }
    }

    /// 5.1: a point with k lanes for the rule goes into group min(k, C) (1-based); returns the group number.
    pub fn add_point(&mut self, k: u8) -> usize {
        let g = (k as usize).clamp(1, GROUP_CAP);
        self.groups[g - 1].points.push(k.max(1));
        g
    }

    /// 27.73 item 1: the point at `index` of `group` (1-based) is released; the last entry moves into its hole. A group left
    /// with no point gives up its tokens (ours: with no list nothing can spend them, and the refill waits for the total to reach 0).
    pub fn remove_point(&mut self, group: usize, index: usize) {
        let g = &mut self.groups[group - 1];
        g.points.swap_remove(index);
        if g.points.is_empty() {
            self.total -= g.tokens;
            g.tokens = 0;
        }
    }

    /// 5.2 step 1: skipped unless the rule has at least one group.
    pub fn has_points(&self) -> bool {
        self.groups.iter().any(|g| !g.points.is_empty())
    }

    pub fn group_points(&self, group: usize) -> usize {
        self.groups[group - 1].points.len()
    }

    pub fn tokens(&self) -> u32 {
        self.total
    }

    pub fn thresholds(&self, group: usize) -> [f32; 2] {
        self.groups[group - 1].t
    }

    /// 5.2: one 0.1 s tick. `gate`: the live count of the rule's type is below L and spawning is on (the global count
    /// does not gate the timer). `rate` is called only when the timer needs a re-arm; `rng` gives 15-bit randoms.
    /// Returns true when the timer expired this tick (then call [`RuleTimer::expire`]).
    pub fn tick(&mut self, gate: bool, rate: impl FnOnce() -> f32, rng: &mut impl FnMut() -> u16) -> bool {
        if !self.has_points() || !gate {
            return false;
        }
        if self.timer <= 0.0 {
            let r = rate();
            if r <= 0.0 {
                self.timer = 0.0;
                return false;
            }
            let u = unit(rng());
            self.timer += (BIAS[0] + (BIAS[1] - BIAS[0]) * u) / r;
        }
        self.timer -= TICK;
        self.timer <= 0.0
    }

    /// 5.3: one expiry. `attempt(group, point, lane_index)` runs section 6 for the point (`point` indexes the group's
    /// points in registration order; `lane_index` 0 is the outermost lane) and also returns Fail when the chosen lane's
    /// access set lacks the rule's type.
    pub fn expire(&mut self, rng: &mut impl FnMut() -> u16, mut attempt: impl FnMut(usize, usize, u8) -> Attempt) -> Expiry {
        // Step 1: refill when the total is 0.
        if self.total == 0 {
            for (i, g) in self.groups.iter_mut().enumerate() {
                if !g.points.is_empty() {
                    g.tokens = i as u32 + 1;
                }
            }
            self.total = self.groups.iter().map(|g| g.tokens).sum();
        }
        // Step 2: groups from the highest number down, 0 tokens skipped.
        for gi in (0..GROUP_CAP).rev() {
            if self.groups[gi].tokens == 0 || self.groups[gi].points.is_empty() {
                continue;
            }
            let m = self.groups[gi].points.len();
            // Step 3: start at floor(m r / 32768), walk all m points once, wrapping.
            let start = m * rng() as usize / 32768;
            for j in 0..m {
                let pi = (start + j) % m;
                let k = self.groups[gi].points[pi];
                let u = unit(rng());
                let t = self.groups[gi].t;
                let index = if k == 1 {
                    0
                } else if u < t[0] {
                    0
                } else if k == 2 {
                    1
                } else if u < t[1] {
                    1
                } else if k == 3 {
                    2
                } else {
                    2 + ((k as usize - 2) * rng() as usize / 32768) as u8
                };
                // Step 4 outcomes.
                match attempt(gi + 1, pi, index) {
                    Attempt::Create => {
                        self.groups[gi].tokens -= 1;
                        self.total -= 1;
                        self.reset_thresholds();
                        return Expiry::Created;
                    }
                    Attempt::ModelNotReady => {
                        self.timer = MODEL_WAIT;
                        return Expiry::ModelWait;
                    }
                    Attempt::Fail => {}
                }
            }
            // Step 5: lanes exactly 1 0 0 end the expiry; else the thresholds drop by 0.1 and the next group is tried.
            if self.lanes == [1.0, 0.0, 0.0] {
                return Expiry::Failed;
            }
            let g = &mut self.groups[gi];
            g.t[0] = (g.t[0] - 0.1).max(0.0);
            g.t[1] = (g.t[1] - 0.1).max(0.0).max(g.t[0]);
        }
        Expiry::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scripted(v: Vec<u16>) -> impl FnMut() -> u16 {
        let mut i = 0;
        move || {
            let x = v[i % v.len()];
            i += 1;
            x
        }
    }

    /// s_car_u at Barstow: 3 groups of 8, 6 and 4 points (5.1 [measured, tc1]).
    fn barstow() -> RuleTimer {
        let mut t = RuleTimer::new([0.65, 0.30, 0.05]);
        for _ in 0..8 {
            t.add_point(1);
        }
        for _ in 0..6 {
            t.add_point(2);
        }
        for _ in 0..4 {
            t.add_point(3);
        }
        t
    }

    #[test]
    fn groups_by_lane_count_capped_at_three() {
        // 5.1: a point with k lanes goes into group min(k, C).
        let mut t = RuleTimer::new([0.65, 0.30, 0.05]);
        assert_eq!(t.add_point(1), 1);
        assert_eq!(t.add_point(2), 2);
        assert_eq!(t.add_point(3), 3);
        assert_eq!(t.add_point(5), 3);
        assert_eq!(t.group_points(3), 2);
        let b = barstow();
        assert_eq!((b.group_points(1), b.group_points(2), b.group_points(3)), (8, 6, 4));
    }

    #[test]
    fn thresholds_reset_to_p0_and_p0_plus_p1() {
        // 5.1: group 3 read (0.65, 0.95), group 2 (0.65) [measured, tc1].
        let t = barstow();
        let th = t.thresholds(3);
        assert!((th[0] - 0.65).abs() < 1e-6 && (th[1] - 0.95).abs() < 1e-6);
        assert!((t.thresholds(2)[0] - 0.65).abs() < 1e-6);
    }

    #[test]
    fn rule_without_points_never_expires() {
        // 5.2 step 1.
        let mut t = RuleTimer::new([0.65, 0.30, 0.05]);
        assert!(!t.tick(true, || 1.0, &mut scripted(vec![0])));
    }

    #[test]
    fn gate_leaves_the_timer_unchanged() {
        // 5.2 step 2: at the limit the timer is left unchanged.
        let mut t = barstow();
        t.timer = 0.5;
        assert!(!t.tick(false, || 1.0, &mut scripted(vec![0])));
        assert_eq!(t.timer, 0.5);
    }

    #[test]
    fn rearm_adds_lerp_over_rate_then_ticks() {
        // 5.2 step 3 and 4: R = 0.6, u = 0 -> adds 0.5 / 0.6; then minus 0.1.
        let mut t = barstow();
        assert!(!t.tick(true, || 0.6, &mut scripted(vec![0])));
        assert!((t.timer - (0.5 / 0.6 - 0.1)).abs() < 1e-6, "{}", t.timer);
        // u = 1 (r = 32767) adds 1.5 / R: 0.833 to 2.5 s range for R = 0.6 [measured range, 5.2].
        let mut t = barstow();
        t.tick(true, || 0.6, &mut scripted(vec![32767]));
        assert!((t.timer - (2.5 - 0.1)).abs() < 1e-5, "{}", t.timer);
    }

    #[test]
    fn zero_rate_sets_timer_to_zero_and_does_nothing_else() {
        // 5.2 step 3: R <= 0: timer = 0, nothing else this tick.
        let mut t = barstow();
        t.timer = -0.05;
        assert!(!t.tick(true, || 0.0, &mut scripted(vec![0])));
        assert_eq!(t.timer, 0.0);
    }

    #[test]
    fn rate_is_the_product_and_zero_when_m_is_zero() {
        assert!((spawn_rate(0.6, 1.0, 1.0, 1.0) - 0.6).abs() < 1e-6);
        assert_eq!(spawn_rate(0.6, 0.0, 1.0, 1.0), 0.0);
    }

    #[test]
    fn model_wait_is_exactly_one_second_after_ten_ticks() {
        // 5.2: timer 1.0 minus 0.1 ten times in f32 is about -7.5e-8 (<= 0 on the tenth tick, not the ninth).
        let mut t = RuleTimer::new([0.65, 0.30, 0.05]);
        t.add_point(1);
        t.timer = MODEL_WAIT;
        let mut r = scripted(vec![0]);
        for i in 1..=10 {
            let fired = t.tick(true, || 1.0, &mut r);
            assert_eq!(fired, i == 10, "tick {i} timer {}", t.timer);
        }
        assert!(t.timer < 0.0 && t.timer > -1e-6);
    }

    #[test]
    fn expiry_refills_tokens_one_two_three() {
        // 5.3 step 1 and 5.2 measured: tokens refill to 6 = 3 + 2 + 1 when 0.
        let mut t = barstow();
        let mut r = scripted(vec![0]);
        assert_eq!(t.expire(&mut r, |_, _, _| Attempt::Create), Expiry::Created);
        assert_eq!(t.tokens(), 5, "refilled to 6, one create spent");
    }

    #[test]
    fn highest_group_is_tried_first_and_a_create_spends_its_token() {
        let mut t = barstow();
        let mut seen = vec![];
        t.expire(&mut scripted(vec![0]), |g, _, _| {
            seen.push(g);
            Attempt::Create
        });
        assert_eq!(seen, vec![3]);
        // Group 3 now has 2 tokens, group 2 has 2, group 1 has 1.
        assert_eq!(t.tokens(), 5);
    }

    #[test]
    fn walk_starts_at_floor_m_r_over_32768_and_wraps() {
        // 5.3 step 3: m = 4 points in group 3, r = 24576 -> start 3, then 0, 1, 2.
        let mut t = barstow();
        let mut order = vec![];
        let mut rng = scripted(vec![24576, 0]);
        t.expire(&mut rng, |g, p, _| {
            if g == 3 {
                order.push(p);
            }
            Attempt::Fail
        });
        assert_eq!(order, vec![3, 0, 1, 2]);
    }

    #[test]
    fn lane_draw_uses_thresholds_and_counts_from_the_outside() {
        // 5.3 step 3: k = 1 -> 0; k = 2: u < t0 -> 0 else 1; k = 3: u < t1 -> 1 else 2; k >= 4: 2 + floor((k-2) r2 / 32768).
        let draw = |k: u8, u: u16, r2: u16| {
            let mut t = RuleTimer::new([0.65, 0.30, 0.05]);
            t.add_point(k);
            let mut out = 99;
            // randoms: start, u, r2
            t.expire(&mut scripted(vec![0, u, r2]), |_, _, i| {
                out = i;
                Attempt::Create
            });
            out
        };
        assert_eq!(draw(1, 30000, 0), 0);
        assert_eq!(draw(2, 10000, 0), 0);
        assert_eq!(draw(2, 30000, 0), 1);
        assert_eq!(draw(3, 10000, 0), 0);
        assert_eq!(draw(3, 25000, 0), 1);
        assert_eq!(draw(3, 32000, 0), 2);
        assert_eq!(draw(4, 32000, 0), 2);
        assert_eq!(draw(4, 32000, 20000), 3);
        assert_eq!(draw(5, 32000, 32767), 4);
    }

    /// 27.73 item 2: a create ends the walk and the points after it are not visited.
    #[test]
    fn a_create_ends_the_walk_27_73() {
        let mut t = barstow();
        let mut seen = vec![];
        let mut rng = scripted(vec![0]);
        let r = t.expire(&mut rng, |g, p, _| {
            seen.push((g, p));
            if seen.len() == 3 { Attempt::Create } else { Attempt::Fail }
        });
        assert_eq!(r, Expiry::Created);
        assert_eq!(seen, vec![(3, 0), (3, 1), (3, 2)]);
    }

    /// 27.73 item 2: model not ready ends the walk too (timer 1.0 s); plain failures go on to the next point and group.
    #[test]
    fn model_not_ready_ends_the_walk_and_failures_go_on_27_73() {
        let mut t = barstow();
        let mut seen = vec![];
        let mut rng = scripted(vec![0]);
        let r = t.expire(&mut rng, |g, p, _| {
            seen.push((g, p));
            if g == 2 && p == 1 { Attempt::ModelNotReady } else { Attempt::Fail }
        });
        assert_eq!(r, Expiry::ModelWait);
        assert_eq!(seen.len(), 4 + 2, "all 4 points of group 3 fail, then group 2 points 0 and 1");
        assert_eq!(t.timer, 1.0);
    }

    /// 27.73 item 1 with 5.3: a released point is gone from the walk, the moved last entry takes its place in the order.
    #[test]
    fn a_released_point_leaves_the_walk_by_swap_remove_27_73() {
        let mut t = barstow();
        t.remove_point(3, 1);
        let mut order = vec![];
        t.expire(&mut scripted(vec![0]), |g, p, _| {
            if g == 3 {
                order.push(p);
            }
            Attempt::Fail
        });
        assert_eq!(order, vec![0, 1, 2], "three points left");
        assert_eq!(t.group_points(3), 3);
        for _ in 0..3 {
            t.remove_point(3, 0);
        }
        assert_eq!(t.group_points(3), 0);
        assert_eq!(t.tokens(), 3, "group 3's tokens left with its last point");
    }

    #[test]
    fn model_not_ready_sets_timer_to_one_second_and_spends_no_token() {
        // 5.3 step 4.
        let mut t = barstow();
        t.timer = -0.04;
        assert_eq!(t.expire(&mut scripted(vec![0]), |_, _, _| Attempt::ModelNotReady), Expiry::ModelWait);
        assert_eq!(t.timer, 1.0);
        assert_eq!(t.tokens(), 6);
    }

    #[test]
    fn failed_walks_lower_thresholds_by_tenth_and_try_lower_groups() {
        // 5.3 step 5: thresholds drop 0.1 (not below 0; t1 raised to t0); next lower group with tokens is tried.
        let mut t = barstow();
        let mut groups = vec![];
        let out = t.expire(&mut scripted(vec![0]), |g, _, _| {
            groups.push(g);
            Attempt::Fail
        });
        assert_eq!(out, Expiry::Failed);
        assert_eq!(groups.iter().copied().filter(|&g| g == 3).count(), 4);
        assert_eq!(groups.iter().copied().filter(|&g| g == 1).count(), 8);
        let th = t.thresholds(3);
        assert!((th[0] - 0.55).abs() < 1e-5 && (th[1] - 0.85).abs() < 1e-5, "{th:?}");
        // A success resets the thresholds (C-P1-3: snaps back on its next success).
        t.expire(&mut scripted(vec![0]), |_, _, _| Attempt::Create);
        assert!((t.thresholds(3)[0] - 0.65).abs() < 1e-6);
    }

    #[test]
    fn thresholds_never_go_below_zero_and_t1_stays_above_t0() {
        let mut t = RuleTimer::new([0.05, 0.02, 0.93]);
        t.add_point(3);
        t.expire(&mut scripted(vec![0]), |_, _, _| Attempt::Fail);
        let th = t.thresholds(3);
        assert_eq!(th[0], 0.0);
        assert!(th[1] >= th[0] && th[1] == 0.0, "{th:?}");
    }

    #[test]
    fn lanes_one_zero_zero_end_the_expiry_after_the_first_group() {
        // 5.3 step 5: lanes exactly 1 0 0: the expiry ends, lower groups are not tried.
        let mut t = RuleTimer::new([1.0, 0.0, 0.0]);
        t.add_point(1);
        t.add_point(2);
        let mut groups = vec![];
        t.expire(&mut scripted(vec![0]), |g, _, _| {
            groups.push(g);
            Attempt::Fail
        });
        assert_eq!(groups, vec![2]);
        assert_eq!(t.thresholds(2), [1.0, 1.0], "no decay for 1 0 0");
    }
}
