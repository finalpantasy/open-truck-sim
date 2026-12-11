//! Delivery result rules against stored stock tables (save-delivery.md D-1 to D-4, economy-complete.md C03 C13 C22 D16).

use wts_economy::bank::{Bank, Reason};
use wts_economy::delivery::chain_damage_pct;
use wts_economy::results::{medal_index, GameProgress};

const LEVELS: [f32; 7] = [0.5, 2.0, 5.0, 10.0, 20.0, 40.0, 100.0];

#[test]
fn medal_tables() {
    for (spec, rule) in [("save-delivery", "delivery-medal"), ("economy", "delivery-medal"), ("economy", "hud2-medal"), ("firstjob-parts-R-results", "hud2-medal")] {
        wts_oracle::check_table(spec, rule, |r| vec![("index", medal_index(&LEVELS[..r.int("nlev") as usize], r.int("nmed") as usize, r.get("d") as f32) as f64)], 0.0);
    }
}

/// D-1: truck mode (mode 0 here) with a live truck and lead trailer; the mean over the chain, 0 when not above 1 %.
#[test]
fn cargodamage_tables() {
    wts_oracle::check_table(
        "save-delivery",
        "delivery-cargodamage-1",
        |r| {
            let live = r.int("mode") == 0 && r.int("tflag") == 1 && r.int("t1flag") == 1;
            vec![("damage", if live { (chain_damage_pct(&[r.get("d1") as f32]) / 100.0) as f64 } else { 0.0 })]
        },
        1e-6,
    );
    wts_oracle::check_table("save-delivery", "delivery-cargodamage-2", |r| vec![("damage", (chain_damage_pct(&[r.get("d1") as f32, r.get("d2") as f32]) / 100.0) as f64)], 1e-6);
    wts_oracle::check_table("save-delivery", "delivery-cargodamage-3", |r| vec![("damage", (chain_damage_pct(&[r.get("d1") as f32, r.get("d2") as f32, r.get("d3") as f32]) / 100.0) as f64)], 1e-6);
}

#[test]
fn delivery_bank_table() {
    wts_oracle::check_table(
        "save-delivery",
        "delivery-bank",
        |r| {
            let mut b = Bank::new(r.int("bal"));
            (b.overdraft, b.overdraft_timer_s) = (r.int("od") == 1, 777.0);
            b.book(0, r.int("amt"), Reason::JobPay);
            vec![("money", b.balance as f64), ("overdraft", b.overdraft as u8 as f64), ("timer", b.overdraft_timer_s as f64)]
        },
        0.0,
    );
}

#[test]
fn delivery_progress_table() {
    wts_oracle::check_table(
        "save-delivery",
        "delivery-progress",
        |r| {
            let key = match r.int("key") {
                0x6161 => "aa",
                0x6262 => "bb",
                _ => "cc",
            };
            let mut g = GameProgress::default();
            for b in [&mut g.generic, &mut g.undamaged, &mut g.clean] {
                b.docks = vec![("aa".into(), 5), ("bb".into(), 9)];
            }
            g.record(r.int("money"), r.int("dist") as i32, r.int("time") as i32, r.int("adr") as u32, r.int("fines") as i32, r.get("dmg") as f32, key);
            // The bucket that took the delivery is the one whose ADR counts moved.
            let b = [&g.generic, &g.undamaged, &g.clean].into_iter().find(|b| b.count_per_adr.iter().sum::<u32>() > 0).unwrap();
            let mut counts: Vec<u32> = b.docks.iter().map(|d| d.1).collect();
            counts.resize(3, 0);
            vec![
                ("dam_money", g.generic.money as f64),
                ("fin_money", g.undamaged.money as f64),
                ("cln_money", g.clean.money as f64),
                ("dam_dist", g.generic.distance as f64),
                ("dam_time", g.generic.time as f64),
                ("dam_fines", g.generic.fines as f64),
                ("fin_fines", g.undamaged.fines as f64),
                ("adr0", b.count_per_adr[0] as f64),
                ("adr1", b.count_per_adr[1] as f64),
                ("adr2", b.count_per_adr[2] as f64),
                ("adr3", b.count_per_adr[3] as f64),
                ("dock0", counts[0] as f64),
                ("dock1", counts[1] as f64),
                ("dock2", counts[2] as f64),
            ]
        },
        0.0,
    );
}
