//! save-job-take.md 12.3 against stock: a Cargo Market take made in ATS 1.62 with the own Dry Van
//! (dealer-bought, Trailer Manager "Use") at `ai_car_whs` in Steamboat Springs.
//! `OTS_CARGO_TAKE` = a folder with `pre.sii` (quicksave in the yard) and `post.sii` (right after
//! Take Job: batteries to Flagstaff). The offer values come from post's job; the test checks that
//! our take writes what stock wrote around them.

use std::path::Path;

use wts_save::game::{read_units, unit_tree, CargoTake, GameSave};
use wts_save::profile::load_game_file;

fn units(g: &GameSave, id: &str) -> Vec<wts_save::game::TextUnit> {
    unit_tree(&read_units(&wts_save::text::to_text(&g.doc)).unwrap(), id).unwrap()
}

// save-format-complete 8.1, S18: the cargo-market take variant (stock-save gated).
#[test]
fn cargo_market_take_matches_stock() {
    let Ok(dir) = std::env::var("OTS_CARGO_TAKE") else { return };
    let dir = Path::new(&dir);
    let post = load_game_file(&dir.join("post.sii")).unwrap();
    let mut g = load_game_file(&dir.join("pre.sii")).unwrap();

    let pp = post.first("player").unwrap();
    let sj = post.id(pp, "current_job").unwrap().unwrap();
    let jb = post.block_of(&sj).unwrap();
    let int = |f: &'static str| post.int(jb, f).unwrap();
    let txt = |f: &'static str| post.text(jb, f).unwrap();
    let place = |f: &'static str| post.place(jb, f).unwrap();
    let company = txt("source_company");
    let cb = post.block_of(&wts_save::text::parse_id(&company).unwrap()).unwrap();
    let pre_cb = g.block_of(&wts_save::text::parse_id(&company).unwrap()).unwrap();
    let seeds = |s: &GameSave, b: usize| -> Vec<u64> {
        match s.get(b, "cargo_offer_seeds").unwrap() {
            wts_save::bsii::Value::U32Arr(v) => v.iter().map(|&x| u64::from(x)).collect(),
            wts_save::bsii::Value::I32Arr(v) => v.iter().map(|&x| x as u64).collect(),
            wts_save::bsii::Value::U64Arr(v) => v.clone(),
            wts_save::bsii::Value::I64Arr(v) => v.iter().map(|&x| x as u64).collect(),
            v => panic!("cargo_offer_seeds {v:?}"),
        }
    };
    // The taken offer: the index whose seed is the job's cargo_model_index.
    let model = int("cargo_model_index") as u64;
    let pre_seeds = seeds(&g, pre_cb);
    let seed_index = pre_seeds.iter().position(|&s| s == model).expect("taken seed in pre");
    let post_seeds = seeds(&post, cb);
    let lrf = match post.get(jb, "last_reported_fuel").unwrap() {
        wts_save::bsii::Value::F32(b) => f32::from_bits(*b),
        v => panic!("{v:?}"),
    };
    let t = CargoTake {
        company: company.clone(),
        seed_index,
        new_seed: post_seeds[seed_index] as u32,
        now: int("start_time") as u32,
        cargo: txt("cargo"),
        target: txt("target_company"),
        units_count: int("units_count") as u32,
        fill_ratio: 1.0,
        planned_distance_km: int("planned_distance_km") as u32,
        urgency: int("urgency") as u8,
        ferry_time: int("ferry_time") as u32,
        ferry_price: int("ferry_price") as u32,
        time_lower_limit: int("time_lower_limit") as u32,
        time_upper_limit: int("time_upper_limit") as u32,
        cargo_model_index: model as u32,
        is_articulated: txt("is_articulated") == "true",
        last_reported_fuel: lrf,
        source_placement: place("source_placement"),
        targets: [Some(place("target_placement")), None, Some(place("target_placement_hard"))],
        // Measured: stock set the yard's reserved_trailer_slot nil -> 0 at this take.
        reserved_slot: Some(0),
    };
    let id = g.take_cargo_market(&t).unwrap();

    let ours = units(&g, &id.to_string());
    let stock = units(&post, &sj.to_string());
    let mut bad = vec![];
    for (k, _, _) in &stock[0].fields {
        let (o, v) = (ours[0].get(k), stock[0].get(k));
        if o != v {
            bad.push(format!("job {k}: ours {o:?} stock {v:?}"));
        }
    }
    let (a, b) = (units(&g, &company), units(&post, &company));
    for (k, _, _) in &b[0].fields {
        if a[0].get(k) != b[0].get(k) {
            bad.push(format!("company {k}: ours {:?} stock {:?}", a[0].get(k), b[0].get(k)));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
