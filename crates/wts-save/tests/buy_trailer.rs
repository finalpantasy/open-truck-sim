//! save-dealer.md 8: a trailer purchase, applied to the pre-purchase save and compared with stock's
//! save after buying the same trailer. `OTS_TRAILER_BUY` = a folder with `pre.sii` (text; profile
//! 5257 with its own truck, level 5, 400,000) and `post.sii` (quicksave right after buying the Dry
//! Van 28 offer for 41,380 into the Steamboat Springs HQ garage).

use std::path::Path;

use wts_save::bsii::Value;
use wts_save::game::{read_units, unit_tree, GameSave, TrailerPurchase};
use wts_save::profile::load_game_file;

/// The trailer as stock wrote it, its definition, and the trailer's id in `post`.
fn stock_trailer(post: &GameSave) -> (Vec<wts_save::game::TextUnit>, wts_save::game::TextUnit, String) {
    let pp = post.first("player").unwrap();
    let id = post.ids(pp, "trailers").unwrap()[0].to_string();
    let units = read_units(&wts_save::text::to_text(&post.doc)).unwrap();
    let trailer = unit_tree(&units, &id).unwrap();
    let def_name = trailer[0].get("trailer_definition").unwrap()[0].clone();
    let def = units.iter().find(|u| u.name == def_name).unwrap().clone();
    (trailer, def, id)
}

#[test]
fn dry_van_purchase_matches_stock() {
    for post in ["post.sii", "post-bin.sii"] {
        check(post);
    }
}

/// `post-bin.sii` is the same purchase redone with binary saves on (stock's field types).
fn check(post_name: &str) {
    let Ok(dir) = std::env::var("OTS_TRAILER_BUY") else { return };
    let dir = Path::new(&dir);
    let Ok(post) = load_game_file(&dir.join(post_name)) else { return };
    let mut g = load_game_file(&dir.join("pre.sii")).unwrap();
    let (trailer, def, stock_id) = stock_trailer(&post);
    assert_eq!(trailer.len(), 15, "trailer + 14 accessories");

    let id = g.buy_trailer(&TrailerPurchase { trailer, def, price: 41_380, garage: "garage.steamboat_sp".into() }).unwrap();

    let money = |s: &GameSave| s.int(s.bank().unwrap(), "money_account").unwrap();
    assert_eq!(money(&g), 358_620);
    assert_eq!(money(&g), money(&post));
    let (p, pp) = (g.first("player").unwrap(), post.first("player").unwrap());
    assert_eq!(g.ids(p, "trailers").unwrap(), vec![id.clone()]);
    for f in ["trailer_utilization_logs", "trailer_defs"] {
        assert_eq!(g.ids(p, f).unwrap().len(), post.ids(pp, f).unwrap().len(), "player.{f}");
    }
    let gar = |s: &GameSave| s.block_of(&wts_save::text::parse_id("garage.steamboat_sp").unwrap()).unwrap();
    assert_eq!(g.ids(gar(&g), "trailers").unwrap(), vec![id.clone()]);
    // Measured: the own truck does not get the trailer.
    let mine = g.block_of(&g.ids(p, "my_vehicles").unwrap()[0]).unwrap();
    assert_eq!(g.id(mine, "trailer").unwrap(), None);

    // The new units, field by field, and stock's order: after the player's records, before the truck.
    let kinds = |s: &GameSave, from: &str| {
        let units = read_units(&wts_save::text::to_text(&s.doc)).unwrap();
        let i = units.iter().position(|u| u.name == from).unwrap();
        units[i..i + 17].iter().map(|u| (u.kind.clone(), u.fields.iter().filter(|f| f.0 != "accessories" && f.0 != "trailer_definition").cloned().collect::<Vec<_>>())).collect::<Vec<_>>()
    };
    assert_eq!(kinds(&g, &id.to_string()), kinds(&post, &stock_id));

    // Screens: the purchase unlocks the Trailer Manager. Stock's save also lost the level-5 screens
    // the desktop unlocked on the way (not part of the purchase).
    let screens = |s: &GameSave| match s.get(s.first("economy").unwrap(), "screen_access_list").unwrap() {
        Value::StrArr(a) => a.clone(),
        v => panic!("{v:?}"),
    };
    let (ours, stock) = (screens(&g), screens(&post));
    assert!(!ours.contains(&"screen.trailerman".to_string()));
    let level5 = ["screen.quick.travel", "screen.scrshot_cam", "trailer.eshop", "trailer.upgrades", "truck.diag", "truck.upgrades"];
    let rest: Vec<&String> = ours.iter().filter(|s| !level5.contains(&s.as_str())).collect();
    assert_eq!(rest, stock.iter().collect::<Vec<_>>());

    // A second purchase of the same trailer links the same trailer_def.
    let (trailer, def, _) = stock_trailer(&post);
    g.set_money(100_000).unwrap();
    g.buy_trailer(&TrailerPurchase { trailer, def, price: 41_380, garage: "garage.steamboat_sp".into() }).unwrap();
    let p = g.first("player").unwrap();
    assert_eq!((g.ids(p, "trailers").unwrap().len(), g.ids(p, "trailer_defs").unwrap().len(), g.ids(p, "trailer_utilization_logs").unwrap().len()), (2, 1, 2));

    // Round trip.
    let back = GameSave::new(wts_save::from_text::to_document(&wts_save::text::to_text(&g.doc)).unwrap());
    let bp = back.first("player").unwrap();
    assert_eq!(back.ids(bp, "trailers").unwrap().len(), 2);
}

/// save-dealer.md 8b: after Trailer Manager "Use" the driven trailer is the owned one, and its def is
/// read through the player's copy (`source_name`), not the copy's nameless id.
/// `OTS_TRAILER_ASSIGN` = a folder with `assigned.sii` (stock quicksave after "Use").
#[test]
fn used_own_trailer_reads_its_def_name() {
    let Ok(dir) = std::env::var("OTS_TRAILER_ASSIGN") else { return };
    for f in ["assigned.sii", "resave.sii"] {
        let g = load_game_file(&Path::new(&dir).join(f)).unwrap();
        let s = g.summary().unwrap();
        if f == "resave.sii" {
            assert!(s.trailer_def.is_none() && !s.trailer_attached, "no trailer before Use");
            continue;
        }
        assert_eq!(s.trailer_def.as_deref(), Some("trailer_def.scs.box.single_28.dryvan"));
        assert!(s.trailer_attached && s.trailer.is_some());
        let parts = g.driven_trailer_parts().unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0][0].get("trailer_definition").unwrap()[0], "trailer_def.scs.box.single_28.dryvan");
        assert_eq!(parts[0].len(), 15, "head + 14 accessories");
    }
}

/// Writes OTS_BUY_OUT/<profile>/save/72 from OTS_TEST_OWNPROF (a stock profile that owns a truck,
/// HQ Los Angeles, slot 7): the OTS_TRAILER_BUY Dry Van 28 bought into the LA garage, for a stock
/// Trailer Manager "Use" with another chassis (save-dealer.md 8b, the approach gap).
#[test]
#[ignore]
fn dry_van_into_the_own_profile() {
    let (Ok(src), Ok(buy), Ok(out)) = (std::env::var("OTS_TEST_OWNPROF"), std::env::var("OTS_TRAILER_BUY"), std::env::var("OTS_BUY_OUT")) else { return };
    let post = load_game_file(&Path::new(&buy).join("post.sii")).unwrap();
    let (trailer, def, _) = stock_trailer(&post);
    let src = Path::new(&src);
    let mut g = wts_save::profile::Profile::open(src).unwrap().load_game("7").unwrap();
    // OTS_BUY_COUNT buys that many copies into the one garage (save-dealer.md 8: no capacity check).
    let n: usize = std::env::var("OTS_BUY_COUNT").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    for _ in 0..n {
        g.buy_trailer(&TrailerPurchase { trailer: trailer.clone(), def: def.clone(), price: 41_380, garage: "garage.los_angeles".into() }).unwrap();
    }
    let w = Path::new(&out).join(src.file_name().unwrap());
    let _ = std::fs::remove_dir_all(&w);
    copy_dir(src, &w);
    wts_save::profile::Profile::open(&w).unwrap().write_game("72", "7", &g, "ots trailer buy", 1796700000).unwrap();
}

fn copy_dir(a: &Path, b: &Path) {
    std::fs::create_dir_all(b).unwrap();
    for e in std::fs::read_dir(a).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &b.join(e.file_name()))
        } else {
            std::fs::copy(e.path(), b.join(e.file_name())).unwrap();
        }
    }
}
