//! Measured 12-12 (stock 1.62.2.2s, run/saves-b3-notes): a save holding a unit nobody owns is refused with "multiple unit
//! trees". A quick job delivered with the company trailer still coupled drops the trailer from the player's record and from
//! no company, so the trailer unit must leave the save with the truck.
use wts_save::bsii::{Block, Value};
use wts_save::first::{game, CareerStart, FirstJob};
use wts_save::game::Placement;

fn career(coupled_job: bool) -> wts_save::game::GameSave {
    let at = Placement { pos: [10.0, 0.0, 20.0], rot: [1.0, 0.0, 0.0, 0.0] };
    let job = FirstJob { cargo: "big_tyres".into(), source: ("bit_rd_wrk".into(), "bakersfield".into()), target: ("ai_car_whs".into(), "bakersfield".into()), cargo_kg: 1000.0, planned_km: 1, target_at: [5.0, 0.0, 5.0] };
    let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: Some(("lodeking.renow_drop".into(), at, true)), job: coupled_job.then_some(job), face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
    game(&start).unwrap()
}

/// Kinds of units that no other unit points at (the economy root excepted).
fn orphans(g: &wts_save::game::GameSave) -> Vec<String> {
    let units: Vec<&wts_save::bsii::Unit> = g.doc.blocks.iter().filter_map(|b| if let Block::Unit(u) = b { Some(u) } else { None }).collect();
    let mut out = Vec::new();
    for u in &units {
        let named = units.iter().any(|o| o.values.iter().any(|v| match v {
            Value::Id(x) => *x == u.id,
            Value::IdArr(a) => a.contains(&u.id),
            _ => false,
        }));
        if !named {
            out.push(format!("{:?}", u.id));
        }
    }
    out
}

#[test]
fn delivered_with_the_trailer_coupled_leaves_no_unowned_unit() {
    let mut g = career(true);
    let before = orphans(&g);
    assert_eq!(before.len(), 1, "only the economy root is unowned in a new career: {before:?}");
    assert!(g.finish_delivered_job(true).unwrap());
    let after = orphans(&g);
    assert_eq!(after.len(), 1, "a delivered quick job with the trailer coupled left unowned units: {after:?}");
}

#[test]
fn delivered_with_the_trailer_left_behind_keeps_it_with_the_target_company() {
    let mut g = career(true);
    assert!(g.finish_delivered_job(false).unwrap());
    assert_eq!(orphans(&g).len(), 1, "{:?}", orphans(&g));
}
