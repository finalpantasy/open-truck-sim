//! Taking a job into a save (spec save-job-take.md), against the player's own stock saves:
//! `OTS_TEST_PROFILE` (a 1.62 career whose `autosave_job` was written right before the first job
//! and whose `autosave_drive` right after it, like the p2 test profile) and `OTS_TEST_TRUCK_DEF`
//! (the matching `/def/vehicle/truck_desktop/<truck>.sii` from the install).

use wts_save::bsii::{Block, Document, Id, Value};
use wts_save::game::{read_units, GameSave, Placement, Take, TextUnit};
use wts_save::profile::Profile;

fn units_of(g: &GameSave, root: &Id) -> Vec<TextUnit> {
    // The root and the accessories it lists, as text units.
    let text = wts_save::text::to_text(&g.doc);
    let all = read_units(&text).unwrap();
    let r = all.iter().find(|u| u.name == root.to_string()).unwrap().clone();
    let acc: Vec<String> = r.get("accessories").map(|a| a.to_vec()).unwrap_or_default();
    let mut out = vec![r];
    out.extend(acc.iter().map(|a| all.iter().find(|u| &u.name == a).unwrap().clone()));
    out
}

fn kind_count(g: &GameSave, kind: &str) -> usize {
    g.all(kind).len()
}

#[test]
fn reads_def_units_with_append_arrays_and_comments() {
    let t = "SiiNunit\n{\n// a comment\nvehicle : .truck {\n\taccessories[]: .data\n\taccessories[]: .paint\n}\n/* block\n comment */\nvehicle_accessory : .data {\n\tdata_path: \"/def/a//b.sii\" // note\n}\nvehicle_paint_job_accessory : .paint {\n base_color: (1, 0.5, 0)\n slot: 2\n slot[0]: x\n slot[1]: y\n}\n}\n";
    let u = read_units(t).unwrap();
    assert_eq!(u.len(), 3);
    assert_eq!(u[0].get("accessories").unwrap(), &[".data".to_string(), ".paint".to_string()]);
    assert_eq!(u[1].get("data_path").unwrap(), &["\"/def/a//b.sii\"".to_string()]);
    assert_eq!(u[2].get("slot").unwrap(), &["x".to_string(), "y".to_string()]);
}

// save-format-complete 8, 8.1, S17, S19: take creates the job units and copies the fields (stock-save gated).
#[test]
fn take_matches_the_stock_take() {
    let (Ok(dir), Ok(def)) = (std::env::var("OTS_TEST_PROFILE"), std::env::var("OTS_TEST_TRUCK_DEF")) else { return };
    let p = Profile::open(std::path::Path::new(&dir)).unwrap();
    let (Ok(mut g), Ok(after)) = (p.load_game("autosave_job"), p.load_game("autosave_drive")) else { return };
    let player = after.first("player").unwrap();
    let Value::Id(job) = after.get(player, "current_job").unwrap().clone() else { panic!() };
    let jb = after.block_of(&job).unwrap();
    let idv = |g: &GameSave, b, f| if let Value::Id(i) = g.get(b, f).unwrap() { i.clone() } else { panic!("{f}") };
    let int = |g: &GameSave, b, f| match g.get(b, f).unwrap() {
        Value::U32(x) => *x as i64,
        Value::U16(x) => *x as i64,
        v => panic!("{f} {v:?}"),
    };
    let src = idv(&after, jb, "source_company");
    let target = idv(&after, jb, "target_company").to_string();

    // The slot the stock take used: the source company's offer to the same target and cargo.
    let cb = g.block_of(&src).unwrap();
    let Value::IdArr(offers) = g.get(cb, "job_offer").unwrap().clone() else { panic!() };
    let slot = offers
        .iter()
        .position(|o| {
            let ob = g.block_of(o).unwrap();
            matches!(g.get(ob, "target").unwrap(), Value::Str(s) if format!("company.volatile.{s}") == target) && g.get(ob, "cargo").unwrap() == after.get(jb, "cargo").unwrap()
        })
        .expect("the taken offer");

    let mut truck = read_units(&std::fs::read_to_string(&def).unwrap()).unwrap();
    truck[0].set("fuel_relative", "1");
    truck[0].set("license_plate", "\"RP70006|california\"");
    truck[0].set("license_plate_type", "truck");
    let trailer = units_of(&after, &idv(&after, jb, "company_trailer"));
    let pv = |g: &GameSave| {
        let p = g.first("player").unwrap();
        g.block_of(&idv(g, p, "assigned_vehicles")).unwrap()
    };
    let place = |v: &Value| if let Value::Place(p) = v { let (pos, rot) = wts_save::bsii::placement(p); Placement { pos, rot } } else { panic!() };
    let a = pv(&after);
    let Value::PlaceArr(tps) = after.get(a, "stored_trailer_placements").unwrap().clone() else { panic!() };
    let t = Take {
        company: src.to_string(),
        slot,
        now: int(&after, jb, "start_time") as u32,
        time_lower_limit: int(&after, jb, "time_lower_limit") as u32,
        time_upper_limit: int(&after, jb, "time_upper_limit") as u32,
        cargo_model_index: int(&after, jb, "cargo_model_index") as u32,
        is_articulated: false,
        truck: Some(truck),
        trailer,
        last_reported_fuel: 831.77,
        targets: [Some(place(after.get(jb, "target_placement").unwrap())), Some(place(after.get(jb, "target_placement_medium").unwrap())), None],
        truck_pose: Some(place(after.get(a, "stored_vehicle_placement").unwrap())),
        trailer_pose: place(&Value::Place(tps[0].clone())),
        trailer_attached: true,
    };
    let (vehicles, accs) = (kind_count(&g, "vehicle"), kind_count(&g, "vehicle_addon_accessory"));
    let id = g.take_job(&t).unwrap();
    // OTS_TAKE_OUT=<dir>: a copy of the profile whose `quicksave` is this take, for the real game.
    if let Ok(w) = std::env::var("OTS_TAKE_OUT") {
        let w = std::path::PathBuf::from(w);
        let _ = std::fs::remove_dir_all(&w);
        copy_dir(std::path::Path::new(&dir), &w);
        let p = Profile::open(&w).unwrap();
        p.write_game("quicksave", "autosave_job", &g, "ots take", 1796700000).unwrap();
    }

    // Round trip through BSII, then compare with the stock take.
    let g = GameSave::new(Document::parse(&g.doc.to_bytes()).unwrap());
    let p = g.first("player").unwrap();
    assert_eq!(idv(&g, p, "current_job"), id);
    let nb = g.block_of(&id).unwrap();
    for f in ["cargo", "source_company", "target_company", "time_lower_limit", "time_upper_limit", "start_time", "planned_distance_km", "units_count", "fill_ratio", "urgency", "is_trailer_loaded", "autoload_used", "online_job_id", "selected_target", "cargo_model_index", "target_placement", "target_placement_medium"] {
        assert_eq!(g.get(nb, f).unwrap(), after.get(jb, f).unwrap(), "player_job.{f}");
    }
    assert_eq!(kind_count(&g, "vehicle"), vehicles + 1);
    // The def's 14 addons (the f_light_chs one included); the stock truck has the same 37 parts.
    assert_eq!(kind_count(&g, "vehicle_addon_accessory"), accs + 14);
    let rec = pv(&g);
    assert_eq!(idv(&g, rec, "vehicle"), idv(&g, nb, "company_truck"));
    assert_eq!(idv(&g, rec, "trailer"), idv(&g, nb, "company_trailer"));
    let Value::IdArr(acc) = g.get(g.block_of(&idv(&g, nb, "company_truck")).unwrap(), "accessories").unwrap().clone() else { panic!() };
    assert_eq!(acc.len(), 37);
    // Every accessory is defined (no dangling ids) and the job sits before driver_player.
    for x in &acc {
        g.block_of(x).unwrap();
    }
    assert!(g.doc.blocks.iter().position(|b| matches!(b, Block::Unit(u) if u.id == id)) < Some(g.first("driver_player").unwrap()));
    // The slot is cleared in place.
    let ob = g.block_of(&offers[slot]).unwrap();
    assert_eq!(g.get(ob, "target").unwrap(), &Value::Str(String::new()));
    assert_eq!(after.get(after.first("player").unwrap(), "assigned_vehicles_mode").unwrap(), g.get(p, "assigned_vehicles_mode").unwrap());
}

fn copy_dir(a: &std::path::Path, b: &std::path::Path) {
    std::fs::create_dir_all(b).unwrap();
    for e in std::fs::read_dir(a).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() { copy_dir(&e.path(), &b.join(e.file_name())) } else { std::fs::copy(e.path(), b.join(e.file_name())).unwrap(); }
    }
}

#[test]
fn array_counts_without_items_read_as_empty() {
    let u = read_units("SiiNunit\n{\nvehicle_addon_accessory : .m {\n slot_name: 0\n slot_hookup: 0\n data_path: \"/a.sii\"\n}\n}\n").unwrap();
    assert_eq!(u[0].get("slot_name").unwrap(), &["0".to_string()]);
}

#[test]
fn trailer_from_its_variant_matches_the_stock_take() {
    // OTS_TEST_TRAILER_DEF: the install's `/def/vehicle/trailer/bottom_dump.sui`, the variant of p2's first job.
    let (Ok(dir), Ok(def)) = (std::env::var("OTS_TEST_PROFILE"), std::env::var("OTS_TEST_TRAILER_DEF")) else { return };
    let Ok(after) = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("autosave_drive") else { return };
    let player = after.first("player").unwrap();
    let Value::Id(job) = after.get(player, "current_job").unwrap().clone() else { panic!() };
    let jb = after.block_of(&job).unwrap();
    let Value::Id(tr) = after.get(jb, "company_trailer").unwrap().clone() else { panic!() };
    let stock = units_of(&after, &tr);
    let units = read_units(&std::fs::read_to_string(&def).unwrap()).unwrap();
    let root = units.iter().find(|u| u.kind == "trailer").unwrap().name.clone();
    let plate = stock[0].get("license_plate").unwrap()[0].trim_matches('"').to_string();
    let ours = wts_save::game::job_trailer(wts_save::game::unit_tree(&units, &root).unwrap(), 16100.0, &plate).unwrap();
    assert_eq!(ours.len(), stock.len());
    for k in ["trailer_definition", "wheels_wear", "license_plate"] {
        assert_eq!(ours[0].get(k).map(|v| v.len()), stock[0].get(k).map(|v| v.len()), "{k}");
    }
    assert_eq!(ours[0].get("trailer_definition"), stock[0].get("trailer_definition"));
    for (o, s) in ours.iter().zip(&stock).skip(1) {
        assert_eq!(o.kind, s.kind);
        assert_eq!(o.get("data_path"), s.get("data_path"), "{}", o.name);
        if o.kind == "vehicle_wheel_accessory" {
            assert_eq!(o.get("offset"), s.get("offset"), "{}", o.name);
        }
    }
}
