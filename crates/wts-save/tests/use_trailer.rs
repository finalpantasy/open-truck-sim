//! save-dealer.md 8b/8c against stock: Trailer Manager "Use" in ATS 1.62 put the dealer-bought Dry Van
//! on the own truck at the HQ. `OTS_TRAILER_ASSIGN` = a folder with `resave.sii` (before) and
//! `assigned.sii` (after). The slot placement comes from stock's garage record (it is map data).

use std::path::Path;

use wts_save::game::{GameSave, UseTrailer, HITCH_6X2_CH28_M};
use wts_save::profile::load_game_file;

fn place_dist(a: &wts_save::game::Placement, b: &wts_save::game::Placement) -> f64 {
    (0..3).map(|i| (a.pos[i] - b.pos[i]).powi(2)).sum::<f64>().sqrt()
}

fn first_place(g: &GameSave, b: usize, f: &'static str) -> wts_save::game::Placement {
    match g.get(b, f).unwrap() {
        wts_save::bsii::Value::PlaceArr(a) => {
            let (pos, rot) = wts_save::bsii::placement(&a[0]);
            wts_save::game::Placement { pos, rot }
        }
        v => panic!("{f}: {v:?}"),
    }
}

#[test]
fn use_trailer_matches_stock() {
    let Ok(dir) = std::env::var("OTS_TRAILER_ASSIGN") else { return };
    let dir = Path::new(&dir);
    let post = load_game_file(&dir.join("assigned.sii")).unwrap();
    let mut g = load_game_file(&dir.join("resave.sii")).unwrap();

    let pp = post.first("player").unwrap();
    let live_id = post.id(pp, "assigned_vehicles").unwrap().unwrap();
    let live = post.block_of(&live_id).unwrap();
    let trailer = post.id(live, "trailer").unwrap().unwrap();
    let truck = post.id(live, "vehicle").unwrap().unwrap();
    let garage_id = match post.get(pp, "my_vehicles").unwrap() {
        wts_save::bsii::Value::IdArr(ids) => ids
            .iter()
            .find(|i| post.id(post.block_of(i).unwrap(), "vehicle").unwrap().as_ref() == Some(&truck))
            .unwrap()
            .clone(),
        v => panic!("{v:?}"),
    };
    let garage = post.block_of(&garage_id).unwrap();
    let slot = first_place(&post, garage, "stored_trailer_placements");

    g.use_trailer(&trailer.to_string(), &UseTrailer { slot, hitch_m: HITCH_6X2_CH28_M }).unwrap();

    let mut bad = vec![];
    let gp = g.first("player").unwrap();
    let g_live = g.block_of(&g.id(gp, "assigned_vehicles").unwrap().unwrap()).unwrap();
    let g_garage = g.block_of(&garage_id).unwrap();
    for (name, ours, stock) in [("garage", g_garage, garage), ("live", g_live, live)] {
        for f in ["trailer", "stored_trailer_attached"] {
            if g.get(ours, f).unwrap() != post.get(stock, f).unwrap() {
                bad.push(format!("{name} {f}: ours {:?} stock {:?}", g.get(ours, f).unwrap(), post.get(stock, f).unwrap()));
            }
        }
    }
    // The garage record holds the slot bit for bit.
    if g.get(g_garage, "stored_trailer_placements").unwrap() != post.get(garage, "stored_trailer_placements").unwrap() {
        bad.push("garage stored_trailer_placements differ".into());
    }
    // The live poses: the formula against what physics settled to (8c: 3 mm on the hitch, 6 mm in y).
    let d_truck = place_dist(&g.place(g_live, "stored_vehicle_placement").unwrap(), &post.place(live, "stored_vehicle_placement").unwrap());
    let d_trailer = place_dist(&first_place(&g, g_live, "stored_trailer_placements"), &first_place(&post, live, "stored_trailer_placements"));
    if d_truck > 0.03 || d_trailer > 0.03 {
        bad.push(format!("live poses off: truck {d_truck:.4} m, trailer {d_trailer:.4} m"));
    }
    if g.int(gp, "flags").unwrap() != post.int(pp, "flags").unwrap() {
        bad.push(format!("flags: ours {} stock {}", g.int(gp, "flags").unwrap(), post.int(pp, "flags").unwrap()));
    }
    let (ge, pe) = (g.first("economy").unwrap(), post.first("economy").unwrap());
    if g.get(ge, "screen_access_list").unwrap() != post.get(pe, "screen_access_list").unwrap() {
        bad.push(format!("lock list: ours {:?} stock {:?}", g.get(ge, "screen_access_list").unwrap(), post.get(pe, "screen_access_list").unwrap()));
    }
    let (gt, pt) = (g.block_of(&trailer).unwrap(), post.block_of(&trailer).unwrap());
    for f in ["wheels_wear", "wheels_wear_unfixable"] {
        if g.get(gt, f).unwrap() != post.get(pt, f).unwrap() {
            bad.push(format!("trailer {f}: ours {:?} stock {:?}", g.get(gt, f).unwrap(), post.get(pt, f).unwrap()));
        }
    }
    eprintln!("live truck {d_truck:.4} m, live trailer {d_trailer:.4} m from stock");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
