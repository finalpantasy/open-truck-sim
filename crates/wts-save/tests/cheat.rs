//! The test cheats on a stock save: every edit reads back, and a binary save stays parseable.
//! `OTS_TRAILER_ASSIGN` = a folder with `assigned.sii` (text) ; `OTS_TRAILER_BUY` has `post-bin.sii`.

use std::path::Path;

use wts_save::bsii::Document;
use wts_save::game::{facing, GameSave, SKILLS};
use wts_save::profile::load_game_file;

fn check(mut g: GameSave) -> GameSave {
    let money = g.summary().unwrap().money;
    g.cheat_add_money(1_000).unwrap();
    g.cheat_xp(123_456).unwrap();
    g.cheat_skills().unwrap();
    g.cheat_unlock_screens().unwrap();
    g.cheat_loans(1_000_000).unwrap();
    g.cheat_repair().unwrap();
    g.cheat_fuel().unwrap();
    let to = facing([-46890.0, 104.0, -11656.0], [0.0, 1.0]);
    g.cheat_teleport(to).unwrap();
    let s = g.summary().unwrap();
    assert_eq!(s.money, money + 1_000);
    assert_eq!(s.xp, 123_456);
    let truck = s.truck.unwrap();
    assert!((truck.pos[0] - to.pos[0]).abs() < 0.01 && (truck.pos[2] - to.pos[2]).abs() < 0.01);
    let econ = g.first("economy").unwrap();
    for k in SKILLS {
        assert_eq!(g.int(econ, k).unwrap(), if k == "adr" { 63 } else { 6 }, "{k}");
    }
    assert_eq!(g.int(g.bank().unwrap(), "loan_limit").unwrap(), 1_000_000);
    assert_eq!(g.cheat_unlock_screens().unwrap(), 0, "nothing left locked");
    g
}

#[test]
fn cheats_read_back_on_text_and_binary_saves() {
    if let Ok(dir) = std::env::var("OTS_TRAILER_ASSIGN") {
        let g = check(load_game_file(&Path::new(&dir).join("assigned.sii")).unwrap());
        // With the own trailer attached, it travels with the truck.
        assert!(g.summary().unwrap().trailer.is_some_and(|t| (t.pos[0] + 46890.0).abs() < 30.0));
        // Attach on the save from before Use: the truck stays, the trailer sits 5.03 m behind it.
        let mut pre = load_game_file(&Path::new(&dir).join("resave.sii")).unwrap();
        let before = pre.summary().unwrap().truck.unwrap();
        pre.cheat_attach_trailer().unwrap();
        let s = pre.summary().unwrap();
        let (t, r) = (s.truck.unwrap(), s.trailer.unwrap());
        let d = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt();
        assert!(d(t.pos, before.pos) < 1e-3, "truck moved: {t:?} {before:?}");
        assert!((d(t.pos, r.pos) - 5.0308).abs() < 1e-3, "hitch {}", d(t.pos, r.pos));
    }
    if let Ok(dir) = std::env::var("OTS_TRAILER_BUY") {
        let g = check(load_game_file(&Path::new(&dir).join("post-bin.sii")).unwrap());
        assert!(!g.is_text());
        let again = GameSave::new(Document::parse(&g.doc.to_bytes()).unwrap());
        assert_eq!(again.summary().unwrap().xp, 123_456);
    }
}
