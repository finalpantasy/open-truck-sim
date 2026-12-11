//! Rules: economy-complete.md A 4.6, A 4.7, A20, A21, A38, D 2.3, D40, D41.
//! Offer gates from the applied skills (valuable, fragile, ADR class) and the slot expiry clamp.

/// The cargo traits a gate reads.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CargoTraits {
    pub valuable: bool,
    pub fragility: f32,
    pub adr_class: u32,
}

/// Applied skill ranks the gates read; `adr_bits` is the applied ADR bit set.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ranks {
    /// The save field `heavy` (high-value cargo).
    pub heavy: u32,
    pub fragile: u32,
    pub adr_bits: u32,
}

/// ADR class gate (economy-complete.md A21, A 4.7): find the rank r in 1..max with `rank_classes[r - 1] == class`; a
/// missing entry counts as class = r (the game logs a warning). Then ADR bit r - 1 must be set; no match rejects.
pub fn adr_class_ok(rank_classes: &[u32], max_rank: u32, class: u32, adr_bits: u32) -> bool {
    for r in 1..=max_rank {
        let c = rank_classes.get(r as usize - 1).copied().unwrap_or(r);
        if c == class {
            return adr_bits >> (r - 1) & 1 == 1;
        }
    }
    false
}

/// Skill gate (economy-complete.md A20, A 4.7, D40, D 2.3): valuable cargo needs `heavy` >= 1, fragility above 0.7 needs
/// `fragile` >= 1, a nonzero ADR class needs its bit.
pub fn cargo_allowed(c: &CargoTraits, r: &Ranks, rank_classes: &[u32], adr_max_rank: u32) -> bool {
    if c.valuable && r.heavy < 1 {
        return false;
    }
    if c.fragility > 0.7 && r.fragile < 1 {
        return false;
    }
    c.adr_class == 0 || adr_class_ok(rank_classes, adr_max_rank, c.adr_class, r.adr_bits)
}

/// Urgency from the urgent rank (economy-complete.md A38, A 4.6 step 1, D41): rank 0 gives 0; `f = R / max`,
/// `t2 = 0.95 - 0.25 f`, `t1 = 0.7 - 0.29999998 f`; `u` maps to 2 (not when R is 1), 1 or 0.
pub fn urgency_from_u(rank: u32, max_rank: u32, u: f32) -> u32 {
    if rank == 0 {
        return 0;
    }
    let f = rank as f32 / max_rank as f32;
    let (t2, t1) = (0.95 - 0.25 * f, 0.7 - 0.29999998 * f);
    if rank != 1 && u >= t2 {
        2
    } else if u >= t1 {
        1
    } else {
        0
    }
}

/// The slot expiry clamp (economy-complete.md A 4.6 step 3): when `lower < exp`, `exp = max(now + 5, lower)`.
pub fn clamp_expiry(exp: u32, lower: u32, now: u32) -> u32 {
    if lower < exp { (now + 5).max(lower) } else { exp }
}

/// Car and Coach Mode gate (firstjob-complete.md E R38): the feature mask from the mounted DLC feature tokens;
/// token `bus` allows Coach Mode, `car` allows Car Mode. Returns (bus allowed, car allowed). Feed it to `Access::desktop_built`.
pub fn mode_features<S: AsRef<str>>(tokens: &[S]) -> (bool, bool) {
    (tokens.iter().any(|t| t.as_ref() == "bus"), tokens.iter().any(|t| t.as_ref() == "car"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // economy-complete.md A20, A 4.7, D40: valuable needs heavy, fragile above 0.7 needs fragile.
    #[test]
    fn a4_7_valuable_and_fragile_gates() {
        let v = CargoTraits { valuable: true, ..Default::default() };
        let f = CargoTraits { fragility: 0.71, ..Default::default() };
        let edge = CargoTraits { fragility: 0.7, ..Default::default() };
        assert!(!cargo_allowed(&v, &Ranks::default(), &[], 6));
        assert!(cargo_allowed(&v, &Ranks { heavy: 1, ..Default::default() }, &[], 6));
        assert!(!cargo_allowed(&f, &Ranks::default(), &[], 6));
        assert!(cargo_allowed(&f, &Ranks { fragile: 1, ..Default::default() }, &[], 6));
        assert!(cargo_allowed(&edge, &Ranks::default(), &[], 6));
    }

    // economy-complete.md A21, A 4.7: class found with bit set, bit clear, class missing, and the fallback class = r.
    #[test]
    fn a21_adr_class_gate() {
        let classes = [1, 3, 6, 8];
        assert!(adr_class_ok(&classes, 4, 3, 0b10));
        assert!(!adr_class_ok(&classes, 4, 3, 0b01));
        assert!(!adr_class_ok(&classes, 4, 7, 0b1111));
        // Short list: entry 3 is missing, so it counts as class 3.
        assert!(adr_class_ok(&[1, 2], 3, 3, 0b100));
        let c = CargoTraits { adr_class: 6, ..Default::default() };
        assert!(cargo_allowed(&c, &Ranks { adr_bits: 0b100, ..Default::default() }, &classes, 4));
        assert!(!cargo_allowed(&c, &Ranks::default(), &classes, 4));
    }

    // economy-complete.md A38, A 4.6 step 1, D41: thresholds for rank 0, 1 and above (max rank 6).
    #[test]
    fn a38_urgency_thresholds() {
        assert_eq!(urgency_from_u(0, 6, 0.99), 0);
        // Rank 1: f = 1/6, t1 = 0.65, never urgency 2.
        assert_eq!(urgency_from_u(1, 6, 0.99), 1);
        assert_eq!(urgency_from_u(1, 6, 0.6), 0);
        // Rank 6: f = 1, t2 = 0.7, t1 = 0.4.
        assert_eq!(urgency_from_u(6, 6, 0.7), 2);
        assert_eq!(urgency_from_u(6, 6, 0.5), 1);
        assert_eq!(urgency_from_u(6, 6, 0.3), 0);
    }

    /// firstjob-complete.md E R38: stock install, only the Ford DLC declares `car`; bit 3 set unlocks Car Mode, Coach Mode stays locked.
    #[test]
    fn e_r38_mode_gate_from_dlc_tokens() {
        use crate::access::Access;
        assert_eq!(mode_features(&["car"]), (false, true));
        assert_eq!(mode_features::<&str>(&[]), (false, false));
        let (bus, car) = mode_features(&["car"]);
        let mut a = Access::new_profile();
        a.desktop_built(true, bus, car);
        assert!(a.is_locked("screen.bus_mode") && !a.is_locked("screen.car_mode"));
        a.desktop_built(false, bus, car);
        assert!(a.is_locked("screen.bus_mode") && a.is_locked("screen.car_mode"));
        assert!(!a.is_locked("screen.truck_mode"));
    }

    // economy-complete.md A 4.6 step 3: the clamp applies only when lower < exp.
    #[test]
    fn a4_6_expiry_clamp() {
        assert_eq!(clamp_expiry(2000, 1500, 1000), 1500);
        assert_eq!(clamp_expiry(2000, 1002, 1000), 1005);
        assert_eq!(clamp_expiry(1400, 1500, 1000), 1400);
    }
}
