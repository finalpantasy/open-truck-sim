//! Train spawning tables (`train-spawning`): composition generator, rule table, live count limit, group draw, spawn timer.

use wts_traffic::train_rules::*;

fn triples(r: &wts_oracle::TableRow) -> Vec<(f32, f32, f32)> {
    let n = r.int("n") as usize;
    (0..n).map(|i| (r.get(&format!("h{i}")) as f32, r.get(&format!("f{i}")) as f32, r.get(&format!("l{i}")) as f32)).collect()
}

/// TR-TAB: columns h/f/l of n triples, min (game minute), col 1 = frequency, 2 = limit -> v.
#[test]
fn rule_table_tr_tab() {
    wts_oracle::check_table("train-spawning", "train-ruletable", |r| {
        let (f, l) = rule_table(&triples(r), r.int("min") as u32);
        vec![("v", if r.int("col") == 1 { f } else { l } as f64)]
    }, 1e-5);
}

/// TR-LIM: triples, min, G (global spawn count), calm, D, cap -> limit.
#[test]
fn count_limit_tr_lim() {
    wts_oracle::check_table("train-spawning", "train-countlimit", |r| {
        let (_, l) = rule_table(&triples(r), r.int("min") as u32);
        vec![("limit", count_limit(l, r.int("G") as u32, r.get("calm") as f32, r.get("D") as f32, r.get("cap") as f32) as f64)]
    }, 0.0);
}

/// TR-GRP: mn, mx, r (32-bit draw), flag (random-look mark), L (look list length), look0 (look already set, 0 none) -> look;
/// the oracle's look list holds the tokens index + 1000.
fn group_look_row(r: &wts_oracle::TableRow) -> f64 {
    let looks: Vec<u32> = (0..r.int("L") as u32).map(|i| 1000 + i).collect();
    let cur = if r.int("look0") != 0 { Some(r.int("look0") as u32) } else { None };
    group_look(r.int("flag") != 0, &looks, cur, r.int("r") as u32).unwrap_or(0) as f64
}

#[test]
fn group_draw_tr_grp() {
    wts_oracle::check_table("train-spawning", "train-groupdraw", |r| vec![("look", group_look_row(r))], 0.0);
}

#[test]
fn group_draw_count_tr_grp() {
    wts_oracle::check_table("train-spawning", "train-groupdraw-count", |r| {
        vec![("look", group_look_row(r)), ("count", group_count(r.int("mn") as u32, r.int("mx") as u32, r.int("r") as u32) as f64)]
    }, 0.0);
}

/// Section 7 timer (TR-TMR): columns r (15-bit draw), f, M, D, cap, K, timer0, dt, plo, phi, cnt, lim -> timer.
#[test]
fn spawn_timer_section_7() {
    wts_oracle::check_table("train-spawning", "road-train-timer", |r| {
        let t = spawn_timer(r.get("timer0") as f32, r.get("dt") as f32, r.int("r") as u32, r.get("f") as f32, r.get("M") as f32, r.get("D") as f32, r.get("cap") as f32, r.get("K") as f32, r.get("plo") as f32, r.get("phi") as f32, r.int("cnt") as u32, r.int("lim") as u32);
        vec![("timer", t as f64)]
    }, 1e-4);
}

fn word_name(k: usize) -> String {
    let c = k + 3;
    if c < 103 { format!("w{k}") } else { format!("w_c{}", c + 1) }
}

/// TR-RNG1: seed -> select, index, and all 1248 words (buffer 1 stays zero).
#[test]
fn rng_seed_tr_rng1() {
    wts_oracle::check_table("train-spawning", "train-rng-seed", |r| {
        let g = CompRng::seeded(r.int("seed") as u32);
        let mut out = vec![("sel", g.sel as f64), ("idx", g.idx as f64)];
        for k in 0..1248 {
            let name: &'static str = Box::leak(word_name(k).into_boxed_str());
            out.push((name, g.buf[k / 624][k % 624] as f64));
        }
        out
    }, 0.0);
}

/// TR-RNG2: buffer 0 = state after seeding with 5489, buffer 1 = the same words reversed (case file); sel0, idx0 -> one draw.
#[test]
fn rng_next_tr_rng2() {
    wts_oracle::check_table("train-spawning", "train-rng-next", |r| {
        let mut g = CompRng::seeded(5489);
        let b0 = g.buf[0];
        for i in 0..624 {
            g.buf[1][i] = b0[623 - i];
        }
        g.sel = r.int("sel0") as usize;
        g.idx = r.int("idx0") as usize;
        let out = g.next();
        let at = [0usize, 1, 2, 226, 227, 228, 396, 397, 398, 622, 623];
        let mut v = vec![("out", out as f64), ("sel", g.sel as f64), ("idx", g.idx as f64)];
        for (b, p) in [("b0_", 0usize), ("b1_", 1)] {
            for i in at {
                let name: &'static str = Box::leak(format!("{b}{i}").into_boxed_str());
                v.push((name, g.buf[p][i] as f64));
            }
        }
        v
    }, 0.0);
}
