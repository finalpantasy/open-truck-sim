//! save-delivery.md 11.1 (measured 2026-12-09): stock folds owned-truck profit-log entries older than
//! 8 days at load. `OTS_TEST_FOLD` = a folder with `in/game.sii` (a stock save of a profile that owns a
//! truck, three entries injected into the truck log and the clock moved to day 9) and `out/game.sii`
//! (stock's re-save after loading it).

use std::path::Path;

use wts_save::game::GameSave;
use wts_save::profile::load_game_file;

/// The first truck log: (acc_distance_on_job, acc_distance_free, [(distance, timestamp_day)]).
fn truck_log(g: &GameSave) -> (i64, i64, Vec<(i64, i64)>) {
    let p = g.first("player").unwrap();
    let log = g.block_of(&g.ids(p, "truck_profit_logs").unwrap()[0]).unwrap();
    let rows = g
        .ids(log, "stats_data")
        .unwrap()
        .iter()
        .map(|e| {
            let b = g.block_of(e).unwrap();
            (g.int(b, "distance").unwrap(), g.int(b, "timestamp_day").unwrap())
        })
        .collect();
    (g.int(log, "acc_distance_on_job").unwrap(), g.int(log, "acc_distance_free").unwrap(), rows)
}

#[test]
fn truck_log_fold_matches_stock() {
    let Ok(dir) = std::env::var("OTS_TEST_FOLD") else { return };
    let dir = Path::new(&dir);
    let stock = load_game_file(&dir.join("out/game.sii")).unwrap();
    let mut g = load_game_file(&dir.join("in/game.sii")).unwrap();
    assert_eq!(g.fold_truck_profit_logs().unwrap(), 2);
    let ours = truck_log(&g);
    assert_eq!(ours, truck_log(&stock));
    assert_eq!(ours, (120, 300, vec![(50, 5)]));
    assert_eq!(g.fold_truck_profit_logs().unwrap(), 0);
}
