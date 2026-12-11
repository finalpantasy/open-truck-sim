//! Rules: economy-complete.md D 2, D 2.1, D 2.2, D 2.3, D21, D22, D24, D25, D29, D30, D31, D32, D33, D35, D37, D42, D43, D44.
//! The skills screen as a state machine: pending ranks, the point pool, apply and undo (spec
//! `economy-complete.md` D 2.1 and D 2.2). Nothing here draws.

/// Skill points available: derived, never stored (economy-complete.md D 2.1): `max(0, min(level, sum of max ranks)
/// - sum of applied ranks)`. ADR counts its applied bits.
pub fn points_available(level: u32, max_ranks: &[u32], applied: &[u32]) -> u32 {
    level.min(max_ranks.iter().sum()).saturating_sub(applied.iter().sum())
}

/// One ladder skill (long distance, high value, fragile, urgent, ecodriving) or the ADR bit set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ladder {
    pub max: u32,
    pub applied: u32,
    pub pending: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adr {
    pub max: u32,
    pub applied: u32,
    pub pending: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillsScreen {
    pub ladders: Vec<Ladder>,
    pub adr: Adr,
    pub available: u32,
    pub pool: u32,
}

impl SkillsScreen {
    /// On open (economy-complete.md D 2.2): pool = available less the pending costs; on load every value clamps to its
    /// max and pending = applied.
    pub fn open(level: u32, mut ladders: Vec<Ladder>, mut adr: Adr) -> Self {
        for l in &mut ladders {
            l.applied = l.applied.min(l.max);
            l.pending = l.applied;
        }
        adr.applied &= bits(adr.max);
        adr.pending = adr.applied;
        let applied: Vec<u32> = ladders.iter().map(|l| l.applied).chain([adr.applied.count_ones()]).collect();
        let max: Vec<u32> = ladders.iter().map(|l| l.max).chain([adr.max]).collect();
        let available = points_available(level, &max, &applied);
        SkillsScreen { ladders, adr, available, pool: available }
    }

    /// Ladder click on rank `r` of skill `i` (economy-complete.md D 2.2): allowed when `r <= max`, `r` is not already
    /// applied and `r <= pending + pool`. A click on the current pending rank lowers it to `r - 1`, else it becomes
    /// `r`; the pool changes by the pending difference. Returns whether the click was taken.
    pub fn click_ladder(&mut self, i: usize, r: u32) -> bool {
        let Some(l) = self.ladders.get_mut(i) else { return false };
        if r == 0 || r > l.max || r <= l.applied || r > l.pending + self.pool {
            return false;
        }
        let new = if r == l.pending { r - 1 } else { r };
        self.pool = (self.pool + l.pending) - new;
        l.pending = new;
        true
    }

    /// ADR click on slot `r` (1..max): not applied, and (pending bit + pool) not zero. A set pending bit clears and
    /// the pool grows by 1; a clear bit sets and the pool shrinks by 1 (economy-complete.md D 2.2).
    pub fn click_adr(&mut self, r: u32) -> bool {
        if r == 0 || r > self.adr.max {
            return false;
        }
        let bit = 1u32 << (r - 1);
        if self.adr.applied & bit != 0 {
            return false;
        }
        let set = self.adr.pending & bit != 0;
        if !set && self.pool == 0 {
            return false;
        }
        self.adr.pending ^= bit;
        if set {
            self.pool += 1;
        } else {
            self.pool -= 1;
        }
        true
    }

    /// Whether anything is pending: Apply and Undo All work only then.
    pub fn anything_pending(&self) -> bool {
        self.ladders.iter().any(|l| l.pending != l.applied) || self.adr.pending != self.adr.applied
    }

    /// Points the confirm dialog counts: `available - pool`; 1 shows the single text, 2 or more the "all $POINTS$"
    /// text.
    pub fn confirm_points(&self) -> u32 {
        self.available - self.pool
    }

    /// Apply (economy-complete.md D 2.2): only when something is pending; every skill commits, `available = pool`.
    pub fn apply(&mut self) -> bool {
        if !self.anything_pending() {
            return false;
        }
        for l in &mut self.ladders {
            l.applied = l.pending;
        }
        self.adr.applied = self.adr.pending;
        self.available = self.pool;
        true
    }

    /// Undo All: every pending becomes applied and the pool equals `available`; works only if something is pending.
    pub fn undo_all(&mut self) -> bool {
        if !self.anything_pending() {
            return false;
        }
        for l in &mut self.ladders {
            l.pending = l.applied;
        }
        self.adr.pending = self.adr.applied;
        self.pool = self.available;
        true
    }

    /// Every skill at its max rank: the subtitle shows the max text, and Continue skips this screen.
    pub fn all_maxed(&self) -> bool {
        self.ladders.iter().all(|l| l.applied >= l.max) && self.adr.applied.count_ones() >= self.adr.max
    }
}

/// Engine type for the fuel-rate setters (economy-complete.md D 2.3 ecodriving, D43).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Diesel,
    Petrol,
    Electric,
}

/// Ecodriving factor (economy-complete.md D 2.3, D42): `(1 - d[r]) / (1 - d_last)`, `d[r]` = 0 at rank 0, the index
/// clamped to the list. The rate reads the applied rank.
pub fn eco_factor(d: &[f32], rank: u32) -> f32 {
    let Some(&last) = d.last() else { return 1.0 };
    let dr = if rank == 0 { 0.0 } else { d[(rank as usize - 1).min(d.len() - 1)] };
    (1.0 - dr) / (1.0 - last)
}

/// Per-km fuel rate set at actor create, trailer couple or decouple, player swap and cheats (economy-complete.md D 2.3,
/// D43): diesel 23 (no trailer) or 32 (coupled), petrol 9.3 or 11, electric 72 or 100, times 0.01 times the factor.
/// Applying on the skills screen changes nothing until the next set call.
pub fn fuel_rate(engine: Engine, trailer: bool, factor: f32) -> f32 {
    let base = match (engine, trailer) {
        (Engine::Diesel, false) => 23.0,
        (Engine::Diesel, true) => 32.0,
        (Engine::Petrol, false) => 9.3,
        (Engine::Petrol, true) => 11.0,
        (Engine::Electric, false) => 72.0,
        (Engine::Electric, true) => 100.0,
    };
    base * 0.01 * factor
}

/// Idle rate, no skill factor (economy-complete.md D 2.3, D43): diesel 2.1, petrol 1.3, electric 0.
pub fn idle_rate(engine: Engine) -> f32 {
    match engine {
        Engine::Diesel => 2.1,
        Engine::Petrol => 1.3,
        Engine::Electric => 0.0,
    }
}

/// Fuel drained over `km` (economy-complete.md D44): `km x rate / capacity constant`, only when the fuel simulation
/// console variable is 0.
pub fn fuel_drain(km: f32, rate: f32, capacity_constant: f32, fuel_simulation: bool) -> f32 {
    if fuel_simulation || capacity_constant <= 0.0 { 0.0 } else { km * rate / capacity_constant }
}

fn bits(n: u32) -> u32 {
    if n >= 32 { u32::MAX } else { (1 << n) - 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(level: u32) -> SkillsScreen {
        let ladder = |max| Ladder { max, applied: 0, pending: 0 };
        SkillsScreen::open(level, vec![ladder(6), ladder(3), ladder(3), ladder(3), ladder(6)], Adr { max: 6, applied: 0, pending: 0 })
    }

    /// economy-complete.md D 2, D 2.1, D24: one point per level, capped by the sum of max ranks, less applied ranks.
    #[test]
    fn d2_1_points_are_derived() {
        assert_eq!(points_available(5, &[6, 3, 3, 3, 6, 6], &[1, 0, 0, 0, 0, 0]), 4);
        assert_eq!(points_available(60, &[6, 3, 3, 3, 6, 6], &[0; 6]), 27);
        assert_eq!(points_available(1, &[6], &[3]), 0);
    }

    /// economy-complete.md D 2.2, D29, D30, D31: a ladder click sets the rank and takes the pool down; a second click on the same
    /// rank lowers it to `r - 1`; ranks above `pending + pool` and above max are refused.
    #[test]
    fn d2_2_ladder_clicks_move_the_pool() {
        let mut s = screen(3);
        assert_eq!(s.pool, 3);
        assert!(s.click_ladder(0, 2));
        assert_eq!((s.ladders[0].pending, s.pool), (2, 1));
        assert!(!s.click_ladder(0, 4), "needs 2 more points than the pool holds");
        assert!(s.click_ladder(0, 2));
        assert_eq!((s.ladders[0].pending, s.pool), (1, 2));
        assert!(!s.click_ladder(0, 7) && !s.click_ladder(1, 0));
        assert!(s.click_ladder(1, 2));
        assert_eq!((s.ladders[1].pending, s.pool), (2, 0));
    }

    /// economy-complete.md D22, D32: ADR slots toggle, applied slots stay, an empty pool refuses a new bit.
    #[test]
    fn d2_2_adr_clicks_toggle_bits() {
        let mut s = screen(1);
        assert!(s.click_adr(3));
        assert_eq!((s.adr.pending, s.pool), (0b100, 0));
        assert!(!s.click_adr(1), "pool is empty");
        assert!(s.click_adr(3));
        assert_eq!((s.adr.pending, s.pool), (0, 1));
        assert!(!s.click_adr(7) && !s.click_adr(0));
        s.click_adr(2);
        assert!(s.apply());
        assert!(!s.click_adr(2), "applied bits stay");
    }

    /// economy-complete.md D33, D34, D35: Apply works only with something pending, copies pending to applied and sets
    /// `available = pool`; Undo All restores the pool.
    #[test]
    fn d2_2_apply_and_undo_all() {
        let mut s = screen(4);
        assert!(!s.apply() && !s.undo_all());
        s.click_ladder(0, 2);
        s.click_adr(1);
        assert_eq!(s.confirm_points(), 3);
        assert!(s.undo_all());
        assert_eq!((s.pool, s.ladders[0].pending, s.adr.pending), (4, 0, 0));
        s.click_ladder(0, 2);
        assert!(s.apply());
        assert_eq!((s.available, s.pool, s.ladders[0].applied), (2, 2, 2));
        assert!(!s.anything_pending());
    }

    /// economy-complete.md D 2.3, D42, D43, D44: the ecodriving factor and the fuel rates.
    #[test]
    fn d2_3_ecodriving_factor_and_rates() {
        let d = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6];
        assert!((eco_factor(&d, 0) - 2.5).abs() < 1e-5);
        assert_eq!(eco_factor(&d, 6), 1.0);
        assert_eq!(eco_factor(&d, 99), 1.0, "index clamps");
        assert_eq!(eco_factor(&[], 3), 1.0);
        assert!((fuel_rate(Engine::Diesel, false, 1.0) - 0.23).abs() < 1e-6);
        assert!((fuel_rate(Engine::Diesel, true, 2.0) - 0.64).abs() < 1e-6);
        assert!((fuel_rate(Engine::Petrol, true, 1.0) - 0.11).abs() < 1e-6 && (fuel_rate(Engine::Electric, false, 1.0) - 0.72).abs() < 1e-6);
        assert_eq!((idle_rate(Engine::Diesel), idle_rate(Engine::Petrol), idle_rate(Engine::Electric)), (2.1, 1.3, 0.0));
        assert_eq!(fuel_drain(10.0, 0.23, 2.0, false), 1.15);
        assert_eq!(fuel_drain(10.0, 0.23, 2.0, true), 0.0);
    }

    /// economy-complete.md D21, D25, D37: on open every value clamps to its max and pending equals applied; all maxed
    /// shows the max subtitle.
    #[test]
    fn d2_2_open_clamps_and_all_maxed() {
        let s = SkillsScreen::open(99, vec![Ladder { max: 3, applied: 9, pending: 0 }], Adr { max: 2, applied: 0b111, pending: 0 });
        assert_eq!((s.ladders[0].applied, s.ladders[0].pending, s.adr.applied, s.adr.pending), (3, 3, 0b11, 0b11));
        assert!(s.all_maxed());
        assert!(!screen(5).all_maxed());
    }
}
