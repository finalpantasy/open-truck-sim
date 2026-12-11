//! Level from XP (spec `economy.md` section 4, `level_xp[]` of `economy_data_xp.sii`).
//! Rules: economy-complete.md C 4.1, C11, C12, E07, B53.

/// Number of thresholds reached: each level costs the next `level_xp` entry, past the end the last.
pub fn level(level_xp: &[u32], xp: u64) -> u32 {
    let Some(&last) = level_xp.last() else { return 0 };
    let cost = |l: u32| level_xp.get(l as usize).copied().unwrap_or(last).max(1) as u64;
    let (mut t, mut l) = (cost(0), 0u32);
    while xp >= t {
        l += 1;
        t += cost(l);
    }
    l
}

/// XP needed to reach `lvl`.
pub fn xp_for(level_xp: &[u32], lvl: u32) -> u64 {
    let Some(&last) = level_xp.last() else { return 0 };
    (0..lvl).map(|l| level_xp.get(l as usize).copied().unwrap_or(last) as u64).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds() {
        // economy-complete.md C 4.1, C11, C12, E07, B53: thresholds, past the table each level costs the last entry.
        let t = [200, 500, 700];
        assert_eq!(level(&t, 0), 0);
        assert_eq!(level(&t, 199), 0);
        assert_eq!(level(&t, 200), 1);
        assert_eq!(level(&t, 699), 1);
        assert_eq!(level(&t, 700), 2);
        assert_eq!(level(&t, 1400), 3);
        // past the table every level costs the last entry
        assert_eq!(level(&t, 2100), 4);
        assert_eq!(xp_for(&t, 4), 2100);
        assert_eq!(level(&[], 5000), 0);
    }
}
