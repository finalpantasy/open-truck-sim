//! Oracle rows for `train-spawning.md` (TR-RNG1, TR-RNG2, TR-TAB, TR-LIM, TR-GRP): every row of each table.
use wts_world::train_rng::*;

fn rows(name: &str) -> Vec<Vec<String>> {
    let p = format!("{}/tests/data/{name}.tsv", env!("CARGO_MANIFEST_DIR"));
    let t = std::fs::read_to_string(p).unwrap();
    t.lines().skip(1).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

fn u(s: &str) -> u32 { s.parse().unwrap() }
fn f(s: &str) -> f64 { s.parse().unwrap() }

#[test]
fn tr_rng1_seed_all_words() {
    let r = rows("train-rng-seed");
    assert_eq!(r.len(), 6);
    for row in &r {
        let g = ConsistGen::seed(u(&row[0]));
        assert_eq!((g.sel, g.idx), (u(&row[1]) as usize, u(&row[2]) as usize));
        for i in 0..624 {
            assert_eq!(g.buf[0][i], u(&row[3 + i]), "seed {} word {i}", row[0]);
            assert_eq!(g.buf[1][i], u(&row[3 + 624 + i]), "seed {} buffer 1 word {i}", row[0]);
        }
    }
}

#[test]
fn tr_rng2_draw_buffer_write_wrap_swap() {
    // header: sel0 idx0 out sel idx then b0 at 0 1 2 226 227 228 396 397 398 622 623, then b1 the same.
    let at = [0usize, 1, 2, 226, 227, 228, 396, 397, 398, 622, 623];
    let r = rows("train-rng-next");
    assert_eq!(r.len(), 22);
    for row in &r {
        let mut g = ConsistGen::seed(5489);
        g.buf[1] = { let mut b = g.buf[0]; b.reverse(); b };
        g.sel = u(&row[0]) as usize;
        g.idx = u(&row[1]) as usize;
        let out = g.next();
        assert_eq!(out, u(&row[2]), "out {row:?}");
        assert_eq!((g.sel, g.idx), (u(&row[3]) as usize, u(&row[4]) as usize));
        for (k, &i) in at.iter().enumerate() {
            assert_eq!(g.buf[0][i], u(&row[5 + k]), "b0[{i}] {}:{}", row[0], row[1]);
            assert_eq!(g.buf[1][i], u(&row[5 + at.len() + k]), "b1[{i}] {}:{}", row[0], row[1]);
        }
    }
}

#[test]
fn tr_rng2_first_outputs_are_textbook() {
    let mut g = ConsistGen::seed(5489);
    let v: Vec<u32> = (0..5).map(|_| g.next()).collect();
    assert_eq!(v, [3499211612, 581869302, 3890346734, 3586334585, 545404204]);
}

#[test]
fn tr_tab_rule_table_every_row() {
    let r = rows("train-ruletable");
    assert_eq!(r.len(), 123);
    for row in &r {
        let all = [(f(&row[0]), f(&row[1]), f(&row[2])), (f(&row[3]), f(&row[4]), f(&row[5])), (f(&row[6]), f(&row[7]), f(&row[8]))];
        let n = u(&row[9]) as usize;
        let (m, col, want) = (row[10].parse::<i64>().unwrap(), row[11].parse::<usize>().unwrap(), f(&row[12]));
        let got = table_value(&all[..n], m, col);
        assert!((got - want).abs() < 1e-5, "{row:?}: {got}");
    }
}

#[test]
fn tr_lim_count_limit_every_row() {
    let r = rows("train-countlimit");
    assert_eq!(r.len(), 2268);
    for row in &r {
        let all = [(f(&row[0]), f(&row[1]), f(&row[2])), (f(&row[3]), f(&row[4]), f(&row[5])), (f(&row[6]), f(&row[7]), f(&row[8]))];
        let n = u(&row[9]) as usize;
        let m: i64 = row[10].parse().unwrap();
        let l = table_value(&all[..n], m, 2);
        let got = count_limit(l, row[11].parse().unwrap(), f(&row[12]), f(&row[13]), f(&row[14]));
        assert_eq!(got, row[15].parse::<i64>().unwrap(), "{row:?} (L {l})");
    }
}

#[test]
fn tr_grp_count_and_look_every_row() {
    let r = rows("train-groupdraw.count");
    assert_eq!(r.len(), 147);
    for row in &r {
        let (mn, mx, rr) = (u(&row[0]) as usize, u(&row[1]) as usize, u(&row[2]));
        let (flag, l, look0, want_look, want_count) = (u(&row[3]) != 0, u(&row[4]) as usize, u(&row[5]), u(&row[6]), u(&row[7]) as usize);
        // The oracle's count is the number of cars built, with the draw r; max below min is raised to min first.
        assert_eq!(group_count(mn, mx.max(mn), rr), want_count, "count {row:?}");
        // The look is stored as index + 1000; an existing look token (77) is reused.
        let cur = if look0 != 0 { Some(look0 as usize) } else { None };
        let (got, _) = consist_look(flag, l, cur, || rr);
        let tok = match got { Some(v) if look0 != 0 => v as u32, Some(v) => v as u32 + 1000, None => 0 };
        assert_eq!(tok, want_look, "look {row:?}");
    }
}

#[test]
fn tr_rng3_pick_is_multiply_high() {
    assert_eq!(pick(u32::MAX, 3), 2);
    assert_eq!(pick(1431655765, 3), 0);
    assert_eq!(pick(1431655766, 3), 1);
}
