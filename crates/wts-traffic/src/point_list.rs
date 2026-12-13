//! The persistent spawn-point lists of one rule (traffic-complete 5.1, 27.73 items 1 and 2 [code]).
//!
//! Stock keeps each group's list across rebuilds: a point is appended once, at the tail, when it is first seen; the 1 s rebuild
//! matches every new point against the old ones (within 10 m and 30 degrees) and a match keeps its slot and its group; an old
//! point with no match is released by moving the list's last entry into its hole. Nothing sorts the list and nothing clears it
//! when the set changes. [`PointLists::update`] does that bookkeeping and reports it as [`Op`]s, in order, for the timer's own
//! per-group counts ([`crate::timers::RuleTimer`]).

/// A matched point is within this many meters of the old one (27.73 item 1, 5.1).
pub const SAME_M: f64 = 10.0;
/// ... and within this many radians of its heading (30 degrees).
pub const SAME_ANGLE: f64 = std::f64::consts::PI / 6.0;

/// One registered point: the key the attempt resolves (candidate or prefab index, flags), where it is and which way it faces.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: u32,
    pub pos: [f64; 2],
    /// Heading in radians (any origin; only differences are used).
    pub heading: f64,
    /// Source flags of the key (prefab, second source): two points only match within the same source.
    pub src: u32,
}

/// A change to the timer's group lists, to apply in order; groups are 1-based like [`crate::timers::RuleTimer::add_point`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// The last entry of `group` moves into `index`, the list gets one shorter.
    Remove { group: usize, index: usize },
    /// A new point with `k` lanes goes to the tail of group min(k, 3).
    Add { k: u8 },
}

#[derive(Clone, Debug, Default)]
pub struct PointLists {
    pub groups: [Vec<Entry>; 3],
}

fn same_point(a: &Entry, b: &Entry) -> bool {
    if a.src != b.src || (a.pos[0] - b.pos[0]).hypot(a.pos[1] - b.pos[1]) > SAME_M {
        return false;
    }
    let d = a.heading - b.heading;
    d.sin().atan2(d.cos()).abs() <= SAME_ANGLE
}

impl PointLists {
    /// Takes the point set of this rebuild (`new`: entry and its lane count k, in gather order). A new point that matches an old
    /// one (nearest first, each old point once) keeps the old slot and group and takes the new key; unmatched old points are
    /// released by swap-remove, scanning each group from its first slot; unmatched new points are appended to the tail of group
    /// min(k, 3). Returns the list operations in the order they happened.
    pub fn update(&mut self, new: &[(Entry, u8)]) -> Vec<Op> {
        let mut kept: [Vec<bool>; 3] = std::array::from_fn(|g| vec![false; self.groups[g].len()]);
        let mut fresh: Vec<&(Entry, u8)> = Vec::new();
        for n in new {
            let mut best: Option<(usize, usize, f64)> = None;
            for g in 0..3 {
                for (i, old) in self.groups[g].iter().enumerate() {
                    if kept[g][i] || !same_point(old, &n.0) {
                        continue;
                    }
                    let d = (old.pos[0] - n.0.pos[0]).hypot(old.pos[1] - n.0.pos[1]);
                    if best.is_none_or(|b| d < b.2) {
                        best = Some((g, i, d));
                    }
                }
            }
            match best {
                Some((g, i, _)) => {
                    kept[g][i] = true;
                    self.groups[g][i].key = n.0.key;
                }
                None => fresh.push(n),
            }
        }
        let mut ops = Vec::new();
        for g in 0..3 {
            let mut i = 0;
            while i < self.groups[g].len() {
                if kept[g][i] {
                    i += 1;
                } else {
                    self.groups[g].swap_remove(i);
                    kept[g].swap_remove(i);
                    ops.push(Op::Remove { group: g + 1, index: i });
                }
            }
        }
        for (e, k) in fresh {
            self.groups[usize::from(*k).clamp(1, 3) - 1].push(e.clone());
            ops.push(Op::Add { k: *k });
        }
        ops
    }

    pub fn keys(&self, group: usize) -> Vec<u32> {
        self.groups[group - 1].iter().map(|e| e.key).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(key: u32, x: f64) -> (Entry, u8) {
        (Entry { key, pos: [x, 0.0], heading: 0.0, src: 0 }, 3)
    }

    /// 27.73 item 1: a new point lands at the tail of its group, in the order it is first seen.
    #[test]
    fn a_new_point_is_appended_at_the_tail_27_73() {
        let mut l = PointLists::default();
        l.update(&[e(10, 0.0), e(11, 100.0), e(12, 200.0)]);
        assert_eq!(l.keys(3), [10, 11, 12]);
        let ops = l.update(&[e(10, 0.0), e(11, 100.0), e(12, 200.0), e(13, 50.0)]);
        assert_eq!(l.keys(3), [10, 11, 12, 13], "the new point is last whatever its place");
        assert_eq!(ops, [Op::Add { k: 3 }]);
    }

    /// 27.73 item 1: a reused point keeps its slot even when the new set lists it in another order; only its key follows.
    #[test]
    fn a_reused_point_keeps_its_slot_27_73() {
        let mut l = PointLists::default();
        l.update(&[e(0, 0.0), e(1, 100.0), e(2, 200.0)]);
        let ops = l.update(&[e(5, 205.0), e(6, 3.0), e(7, 95.0)]);
        assert!(ops.is_empty(), "same three points within 10 m: no change to the list {ops:?}");
        assert_eq!(l.keys(3), [6, 7, 5], "slots 0, 1, 2 hold the points near 0, 100 and 200 with their new keys");
        let far = l.update(&[e(6, 0.0), e(7, 100.0), e(5, 211.0)]);
        assert_eq!(far, [Op::Remove { group: 3, index: 2 }, Op::Add { k: 3 }], "211 m is 11 m from the old point: released and seen again as new");
        assert_eq!(l.keys(3), [6, 7, 5]);
    }

    /// 27.73 item 1: a released point leaves by moving the last entry into the hole; nothing is sorted or rebuilt.
    #[test]
    fn a_released_point_is_swap_removed_27_73() {
        let mut l = PointLists::default();
        l.update(&[e(0, 0.0), e(1, 100.0), e(2, 200.0), e(3, 300.0)]);
        let ops = l.update(&[e(0, 0.0), e(2, 200.0), e(3, 300.0)]);
        assert_eq!(ops, [Op::Remove { group: 3, index: 1 }]);
        assert_eq!(l.keys(3), [0, 3, 2], "the last entry (300 m) took the hole of the released 100 m point");
        let ops = l.update(&[e(0, 0.0), e(3, 300.0), e(2, 200.0)]);
        assert!(ops.is_empty(), "set unchanged, order untouched: no sort");
        assert_eq!(l.keys(3), [0, 3, 2]);
    }

    /// 27.73 item 1: two releases in one rebuild keep the swap rule in turn, and the entry moved into a hole is still tested.
    #[test]
    fn two_releases_in_one_rebuild_move_the_tail_twice_27_73() {
        let mut l = PointLists::default();
        l.update(&[e(0, 0.0), e(1, 100.0), e(2, 200.0), e(3, 300.0), e(4, 400.0)]);
        let ops = l.update(&[e(0, 0.0), e(2, 200.0), e(4, 400.0)]);
        assert_eq!(ops, [Op::Remove { group: 3, index: 1 }, Op::Remove { group: 3, index: 3 }]);
        assert_eq!(l.keys(3), [0, 4, 2]);
    }

    /// 5.1: a reused point keeps its group when its lane count changes; a point of the same place and another source is new.
    #[test]
    fn a_reused_point_keeps_its_group_and_the_source_must_match_27_73() {
        let mut l = PointLists::default();
        l.update(&[(Entry { key: 0, pos: [0.0, 0.0], heading: 0.0, src: 0 }, 2)]);
        let ops = l.update(&[(Entry { key: 0, pos: [1.0, 0.0], heading: 0.2, src: 0 }, 3)]);
        assert!(ops.is_empty());
        assert_eq!(l.keys(2), [0], "still group 2");
        let ops = l.update(&[(Entry { key: 0, pos: [1.0, 0.0], heading: 0.2, src: 0 }, 2), (Entry { key: 9, pos: [1.0, 0.0], heading: 0.2, src: 1 }, 1)]);
        assert_eq!(ops, [Op::Add { k: 1 }]);
        let turned = l.update(&[(Entry { key: 0, pos: [1.0, 0.0], heading: 0.2 + 0.6, src: 0 }, 2), (Entry { key: 9, pos: [1.0, 0.0], heading: 0.2, src: 1 }, 1)]);
        assert_eq!(turned, [Op::Remove { group: 2, index: 0 }, Op::Add { k: 2 }], "34 degrees apart is not the same point");
    }
}

/// Most items in a leaf of the map manager's item tree (27.75 item 6).
const LEAF: usize = 8;

/// 27.75 items 5 and 6: the order in which the gather's tree walk hands items to the point builder. `centres` are the item bound
/// centres (x, y, z) in item array order; the tree is built flat over all of them: a range of at most 8 items is a leaf, a larger one is
/// split on the axis of the largest sum of squared deviations from the mean (ties go to the lower axis) at the mean, items strictly above
/// it to the right by a two-pointer swap partition, falling back to the middle when everything lands on one side; the walk is first
/// child, then second. Returns each item's rank (its place in the final array order).
pub fn tree_rank(centres: &[[f32; 3]]) -> Vec<u32> {
    let mut idx: Vec<u32> = (0..centres.len() as u32).collect();
    split(centres, &mut idx);
    let mut rank = vec![0u32; centres.len()];
    for (r, &i) in idx.iter().enumerate() {
        rank[i as usize] = r as u32;
    }
    rank
}

fn split(c: &[[f32; 3]], idx: &mut [u32]) {
    let n = idx.len();
    if n <= LEAF {
        return;
    }
    let mut mean = [0.0f64; 3];
    for &i in idx.iter() {
        (0..3).for_each(|a| mean[a] += f64::from(c[i as usize][a]));
    }
    mean.iter_mut().for_each(|m| *m /= n as f64);
    let mut var = [0.0f64; 3];
    for &i in idx.iter() {
        (0..3).for_each(|a| var[a] += (f64::from(c[i as usize][a]) - mean[a]).powi(2));
    }
    let mut axis = 0;
    for a in 1..3 {
        if var[a] > var[axis] {
            axis = a;
        }
    }
    let t = mean[axis] as f32;
    let (mut i, mut j) = (0, n);
    loop {
        while i < j && c[idx[i] as usize][axis] <= t {
            i += 1;
        }
        while i < j && c[idx[j - 1] as usize][axis] > t {
            j -= 1;
        }
        if i >= j {
            break;
        }
        idx.swap(i, j - 1);
        i += 1;
        j -= 1;
    }
    let mid = if i == 0 || i == n { n / 2 } else { i };
    let (left, right) = idx.split_at_mut(mid);
    split(c, left);
    split(c, right);
}

#[cfg(test)]
mod tree_tests {
    use super::*;

    /// 27.75 item 6: 12 items on a line in scrambled order: the mean (5.5) splits them 6 and 6, the items above it go right, and each
    /// 6-item side is a leaf (at most 8), so the walk is left side then right side.
    #[test]
    fn a_split_puts_items_above_the_mean_to_the_right_and_each_leaf_keeps_stored_order() {
        let xs = [9.0f32, 1.0, 10.0, 2.0, 11.0, 3.0, 0.0, 8.0, 4.0, 7.0, 5.0, 6.0];
        let c: Vec<[f32; 3]> = xs.iter().map(|&x| [x, 0.0, 0.0]).collect();
        let rank = tree_rank(&c);
        let mut order: Vec<usize> = (0..c.len()).collect();
        order.sort_by_key(|&i| rank[i]);
        let walked: Vec<f32> = order.iter().map(|&i| xs[i]).collect();
        assert!(walked[..6].iter().all(|&x| x <= 5.5) && walked[6..].iter().all(|&x| x > 5.5), "left side holds the items at or below the mean: {walked:?}");
        let mut seen = rank.clone();
        seen.sort();
        assert_eq!(seen, (0..12).collect::<Vec<u32>>(), "a permutation");
    }

    /// 27.75 item 6: the axis with the larger spread splits first (ties to the lower axis); at most 8 items stay in one leaf unchanged;
    /// identical centres fall back to the middle without looping.
    #[test]
    fn the_wider_axis_splits_a_leaf_stays_whole_and_ties_halve() {
        let few: Vec<[f32; 3]> = (0..8).map(|i| [(7 - i) as f32, 0.0, 0.0]).collect();
        assert_eq!(tree_rank(&few), (0..8).collect::<Vec<u32>>(), "8 items are one leaf: stored order");
        let wide: Vec<[f32; 3]> = (0..10).map(|i| [(i % 2) as f32, 0.0, (9 - i) as f32 * 10.0]).collect();
        let rank = tree_rank(&wide);
        let first_half: Vec<usize> = (0..10).filter(|&i| rank[i] < 5).collect();
        assert!(first_half.iter().all(|&i| wide[i][2] <= 40.0), "z (the wider axis) splits: low z first {first_half:?}");
        let same = vec![[1.0f32; 3]; 20];
        assert_eq!(tree_rank(&same), (0..20).collect::<Vec<u32>>(), "no split possible: the middle, order kept");
    }
}
