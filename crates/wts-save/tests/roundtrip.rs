//! Fixtures are built by this code; no game files.
use wts_save::bsii::{self, Block, Document, Field, Id, Struct, Unit, Value};
use wts_save::game::{GameSave, Placement};
use wts_save::profile::{folder_name, unquote, Profile};
use wts_save::text::{self, TextDoc};

fn f(ty: u32, name: &str) -> Field {
    Field { ty, name: name.into(), ordinals: vec![] }
}
fn tok(s: &str) -> u64 {
    bsii::token_from_str(s).unwrap()
}
fn named(s: &str) -> Id {
    text::parse_id(s).unwrap()
}
fn fl(v: f32) -> u32 {
    v.to_bits()
}

/// A tiny career: economy -> bank, player -> player_vehicles -> vehicle, player_job, trailer.
fn sample() -> Document {
    let place = |x: f64, z: f64| Value::Place(bsii::encode_placement([x, 1.5, z], [1.0, 0.0, 0.0, 0.0]));
    let s = |id: u32, name: &str, fields: Vec<Field>| Block::Struct(Struct { id, name: name.into(), fields });
    let u = |sid: u32, id: Id, values: Vec<Value>| Block::Unit(Unit { struct_id: sid, id, values });
    let mut ord = f(0x37, "mode");
    ord.ordinals = vec![(0, "none".into()), (1, "truck".into())];
    let pv = Id::Nameless(0x0189_83a3_84c8);
    let veh = Id::Nameless(0x0189_9038_bdd8);
    let acc = Id::Nameless(0x0189_9038_0001);
    let job = Id::Nameless(0x018e_f3e6_7f68);
    let trl = Id::Nameless(0x0189_8472_e048);
    Document {
        version: 3,
        blocks: vec![
            s(1, "economy", vec![f(0x39, "bank"), f(0x27, "game_time"), f(0x27, "experience_points"), f(0x09, "v3"), f(0x11, "v3i"), f(0x17, "q"), f(0x06, "floats"), f(0x36, "flags"), f(0x2b, "u16"), f(0x31, "i64"), f(0x33, "u64"), f(0x04, "toks"), f(0x02, "strs")]),
            s(2, "bank", vec![f(0x31, "money_account")]),
            s(3, "player", vec![f(0x3b, "assigned_vehicles"), f(0x3b, "current_job"), f(0x03, "hq_city"), ord]),
            s(4, "player_vehicles", vec![f(0x3b, "vehicle"), f(0x19, "stored_vehicle_placement"), f(0x3b, "trailer"), f(0x1a, "stored_trailer_placements"), f(0x35, "stored_trailer_attached")]),
            s(5, "vehicle", vec![f(0x3c, "accessories")]),
            s(6, "vehicle_accessory", vec![f(0x01, "data_path")]),
            s(7, "player_job", vec![f(0x3b, "company_trailer"), f(0x19, "target_placement"), f(0x03, "cargo"), f(0x3d, "source_company"), f(0x3d, "target_company"), f(0x27, "planned_distance_km")]),
            s(8, "trailer", vec![f(0x03, "trailer_definition"), f(0x05, "cargo_mass")]),
            s(9, "garage", vec![f(0x3a, "vehicles"), f(0x3a, "drivers"), f(0x27, "status")]),
            u(1, named("_nameless.18e.f2b1.f018"), vec![
                Value::Id(named("_nameless.18e.f04f.2068")), Value::U32(628), Value::U32(5),
                Value::V3([fl(1.0), fl(-2.5), fl(0.0)]), Value::V3i([2147483647, -3, 0]), Value::V4([fl(1.0), 0, 0, 0]),
                Value::F32Arr(vec![fl(0.1), fl(3.0)]), Value::BoolArr(vec![1, 0]), Value::U16(7), Value::I64(-9), Value::U64(u64::MAX),
                Value::TokenArr(vec![tok("abc_1")]), Value::StrArr(vec!["a \"q\" \u{ae}".into()]),
            ]),
            u(2, named("_nameless.18e.f04f.2068"), vec![Value::I64(1500)]),
            u(3, Id::Nameless(1), vec![Value::Id(pv.clone()), Value::Id(job.clone()), Value::Token(tok("bakersfield")), Value::Ordinal(1)]),
            u(4, pv, vec![Value::Id(veh.clone()), place(-105121.99, 7421.58), Value::Id(trl.clone()), Value::PlaceArr(vec![bsii::encode_placement([-105130.67, 1.5, 7420.0], [1.0, 0.0, 0.0, 0.0])]), Value::Bool(1)]),
            u(5, veh, vec![Value::IdArr(vec![acc.clone()])]),
            u(6, acc, vec![Value::Str("/def/vehicle/truck/volvo.vnl/data.sii".into())]),
            u(7, job, vec![Value::Id(trl.clone()), place(-105423.5, 5916.9), Value::Token(tok("stones")), Value::Id(named("company.volatile.aml_rail_str.bakersfield")), Value::Id(named("company.volatile.re_train.bakersfield")), Value::U32(41)]),
            u(8, trl, vec![Value::Token(tok("bottomdumper")), Value::F32(fl(16100.0))]),
            u(9, named("garage.bakersfield"), vec![Value::IdArr(vec![Id::Named(vec![]), Id::Nameless(5)]), Value::IdArr(vec![]), Value::U32(2)]),
            u(9, named("garage.reno"), vec![Value::IdArr(vec![]), Value::IdArr(vec![]), Value::U32(0)]),
        ],
        trailer: vec![],
    }
}

// save-format-complete 4, S10, L4, D1: the BSII tree round-trips byte for byte.

// save-format-complete 7.2: everything in the file as saved comes back after a load (lossless round trip).
#[test]
fn bsii_round_trip_is_exact() {
    let d = sample();
    let b = d.to_bytes();
    let back = Document::parse(&b).unwrap();
    assert_eq!(back, d);
    assert_eq!(back.to_bytes(), b);
}

#[test]
fn tokens_and_nameless_text() {
    for s in ["a", "bakersfield", "re_train", "z9_", "aaaaaaaaaaaa"] {
        assert_eq!(bsii::token_to_string(tok(s)), s);
    }
    assert_eq!(bsii::nameless_text(0x0807_0605_0403_0201), "_nameless.807.0605.0403.0201");
    assert_eq!(bsii::nameless_text(0x0189_83a3_84c8), "_nameless.189.83a3.84c8");
    assert_eq!(text::parse_id("_nameless.189.83a3.84c8"), Some(Id::Nameless(0x0189_83a3_84c8)));
}

#[test]
fn placement_bias_round_trip() {
    for (x, z) in [(-105121.99, 7421.58), (0.0, 0.0), (511.9, -512.0), (1_000_000.0, -999_999.0)] {
        let p = bsii::encode_placement([x, 2.0, z], [0.6, 0.0, -0.8, 0.0]);
        let (pos, rot) = bsii::placement(&p);
        assert!((pos[0] - x).abs() < 1e-3 && (pos[2] - z).abs() < 1e-3, "{x},{z} -> {pos:?}");
        assert_eq!(rot, [0.6, 0.0, -0.8, 0.0]);
    }
}

#[test]
fn text_matches_game_style() {
    let t = text::to_text(&sample());
    assert!(t.starts_with("SiiNunit\r\n{\r\neconomy : _nameless.18e.f2b1.f018 {\r\n bank: _nameless.18e.f04f.2068\r\n"));
    for line in [
        " v3: (1, &c0200000, 0)\r\n",
        " v3i: (2147483647, -3, 0)\r\n",
        " q: (1; 0, 0, 0)\r\n",
        " floats: 2\r\n floats[0]: &3dcccccd\r\n floats[1]: 3\r\n",
        " flags[1]: false\r\n",
        " u64: 18446744073709551615\r\n",
        " strs[0]: \"a \\\"q\\\" \\xc2\\xae\"\r\n",
        " mode: truck\r\n",
        " hq_city: bakersfield\r\n",
        " vehicles[0]: null\r\n",
        " drivers: 0\r\n",
    ] {
        assert!(t.contains(line), "missing {line:?}");
    }
    assert!(t.ends_with("}\r\n\r\n}\r\n"));
    assert_eq!(unquote("\"a \\\"q\\\" \\xc2\\xae\""), "a \"q\" \u{ae}");
}

#[test]
fn summary_and_edits() {
    let mut g = GameSave::new(sample());
    let s = g.summary().unwrap();
    assert_eq!(s.money, 1500);
    assert_eq!(s.game_time_min, 628);
    assert_eq!(s.truck_def.as_deref(), Some("/def/vehicle/truck/volvo.vnl/data.sii"));
    assert!(s.trailer_attached);
    let job = s.job.unwrap();
    assert_eq!((job.cargo.as_str(), job.planned_km, job.cargo_mass_kg), ("stones", 41, 16100.0));
    assert_eq!(job.target_company, "company.volatile.re_train.bakersfield");
    assert_eq!(s.garages_owned.len(), 1);
    assert_eq!((s.garages_owned[0].city.as_str(), s.garages_owned[0].vehicles), ("bakersfield", 1));

    let t0 = s.truck.unwrap();
    let tr0 = s.trailer.unwrap();
    g.set_money(123_456).unwrap();
    g.move_truck(Placement { pos: [t0.pos[0] + 10.0, t0.pos[1], t0.pos[2] - 4.0], rot: t0.rot }).unwrap();
    let back = GameSave::new(Document::parse(&g.doc.to_bytes()).unwrap()).summary().unwrap();
    assert_eq!(back.money, 123_456);
    let (t1, tr1) = (back.truck.unwrap(), back.trailer.unwrap());
    assert!((t1.pos[0] - t0.pos[0] - 10.0).abs() < 1e-2 && (t1.pos[2] - t0.pos[2] + 4.0).abs() < 1e-2);
    assert!((tr1.pos[0] - tr0.pos[0] - 10.0).abs() < 1e-2 && (tr1.pos[2] - tr0.pos[2] + 4.0).abs() < 1e-2);
    // Untouched units stay byte-identical.
    assert_eq!(g.doc.blocks[13..], sample().blocks[13..]);
}

// save-format-complete 4, P1: an edit changes only its line; every other byte is written back unchanged.

#[test]
fn text_doc_edit_keeps_other_bytes() {
    let src = "SiiNunit\r\n{\r\nsave_container : _nameless.1.2 {\r\n name: \"x\"\r\n time: 5\r\n}\r\n\r\n}\r\n";
    let mut d = TextDoc::parse(src);
    assert_eq!(d.to_string(), src);
    assert!(d.set(0, "time", "628"));
    assert_eq!(d.to_string(), src.replace("time: 5", "time: 628"));
}

// save-format-complete 1, 3, S9, S11, L1, D1: hex profile folder, slot list, info name and times, BSII game.sii.

#[test]
fn profile_folder_write_and_list() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wts-save-profile");
    let _ = std::fs::remove_dir_all(&dir);
    let p = dir.join(folder_name("Test Driver"));
    assert!(p.ends_with("5465737420447269766572"));
    std::fs::create_dir_all(p.join("save/1")).unwrap();
    std::fs::write(p.join("profile.sii"), "SiiNunit\r\n{\r\nuser_profile : _nameless.1 {\r\n brand: volvo_vnl\r\n map_path: \"/map/usa.mbd\"\r\n company_name: \"Co\"\r\n cached_experience: 10\r\n cached_distance: 20\r\n profile_name: \"Test Driver\"\r\n}\r\n\r\n}\r\n").unwrap();
    std::fs::write(p.join("save/1/info.sii"), "SiiNunit\r\n{\r\nsave_container : _nameless.1 {\r\n name: \"old\"\r\n time: 1\r\n file_time: 100\r\n}\r\n\r\n}\r\n").unwrap();
    let prof = &Profile::list(&dir)[0];
    assert_eq!((prof.name.as_str(), prof.map.as_str(), prof.experience), ("Test Driver", "usa", 10));
    prof.write_game("quicksave", "1", &GameSave::new(sample()), "Quick save", 200).unwrap();
    let saves = prof.saves();
    assert_eq!(saves[0].slot, "quicksave");
    assert_eq!((saves[0].name.as_str(), saves[0].game_time, saves[0].file_time), ("Quick save", 628, 200));
    assert_eq!(prof.load_game("quicksave").unwrap().doc, sample());
}

// save-format-complete S2: ten-slot rotation by folder.

#[test]
fn rotating_autosave_takes_unused_then_oldest() {
    let p = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wts-save-rotating");
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("profile.sii"), "SiiNunit\r\n{\r\nuser_profile : _nameless.1 {\r\n profile_name: \"R\"\r\n}\r\n\r\n}\r\n").unwrap();
    let prof = Profile::open(&p).unwrap();
    let info = |slot: &str, t: u64| {
        std::fs::create_dir_all(p.join("save").join(slot)).unwrap();
        std::fs::write(p.join("save").join(slot).join("info.sii"), format!("SiiNunit\r\n{{\r\nsave_container : _nameless.1 {{\r\n name: \"\"\r\n file_time: {t}\r\n}}\r\n\r\n}}\r\n")).unwrap();
    };
    assert_eq!(prof.next_rotating_slot("autosave_drive"), "autosave_drive");
    info("autosave_drive", 500);
    info("autosave_drive_1", 400);
    assert_eq!(prof.next_rotating_slot("autosave_drive"), "autosave_drive_2");
    for i in 2..10 {
        info(&format!("autosave_drive_{i}"), 1000 + i);
    }
    assert_eq!(prof.next_rotating_slot("autosave_drive"), "autosave_drive_1");
    // `autosave_job` is its own set.
    assert_eq!(prof.next_rotating_slot("autosave_job"), "autosave_job");
}

/// Free roam with an odometer at .6: 12.5 km carry 13 whole km; 150 + 13 free-roam km cross 161
/// once (80 XP, back to 0, then 2 more); the integrity odometer truncates (save-delivery.md 8).
// save-format-complete 8, S13: per-km counters, odometer carry and free-roam pay.
#[test]
fn driven_km_carry_on_the_odometer_and_pay_free_roam_once() {
    use wts_save::game::{Driven, DrivenResult};
    let s = |id: u32, name: &str, fields: Vec<Field>| Block::Struct(Struct { id, name: name.into(), fields });
    let u = |sid: u32, id: Id, values: Vec<Value>| Block::Unit(Unit { struct_id: sid, id, values });
    let (pv, veh) = (Id::Nameless(0x10), Id::Nameless(0x11));
    let doc = Document {
        version: 3,
        blocks: vec![
            s(1, "economy", vec![f(0x27, "game_time"), f(0x27, "experience_points"), f(0x28, "total_distances_by_mode"), f(0x28, "total_game_times_by_mode")]),
            s(2, "player", vec![f(0x3b, "assigned_vehicles"), f(0x3b, "current_job"), f(0x27, "free_roam_distance")]),
            s(3, "player_vehicles", vec![f(0x3b, "vehicle"), f(0x19, "stored_vehicle_placement"), f(0x3b, "trailer")]),
            s(4, "vehicle", vec![f(0x27, "odometer"), f(0x05, "odometer_float_part"), f(0x27, "integrity_odometer"), f(0x05, "integrity_odometer_float_part")]),
            s(5, "trailer", vec![f(0x27, "odometer"), f(0x05, "odometer_float_part")]),
            u(1, Id::Nameless(1), vec![Value::U32(700), Value::U32(5), Value::U32Arr(vec![42]), Value::U32Arr(vec![93, 0, 0])]),
            u(2, Id::Nameless(2), vec![Value::Id(pv.clone()), Value::Id(Id::Named(vec![])), Value::U32(150)]),
            u(3, pv, vec![Value::Id(veh.clone()), Value::Place(bsii::encode_placement([0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0])), Value::Id(Id::Nameless(0x12))]),
            u(5, Id::Nameless(0x12), vec![Value::U32(41), Value::F32(fl(0.5))]),
            u(4, veh, vec![Value::U32(42), Value::F32(fl(0.6)), Value::U32(42), Value::F32(fl(0.6))]),
        ],
        trailer: vec![],
    };
    let mut g = GameSave::new(doc);
    let d = Driven { distance_km: 12.5, game_min: 30, real_min: 2, exp_free_roam: Driven::EXP_FREE_ROAM, free_roam_limit: Driven::FREE_ROAM_LIMIT, trailer_km: 2.0 };
    assert_eq!(g.add_driven(d).unwrap(), DrivenResult { km: 13, free_roam_xp: 80 });
    let econ = g.first("economy").unwrap();
    let player = g.first("player").unwrap();
    let veh = g.first("vehicle").unwrap();
    assert_eq!(g.get(econ, "experience_points").unwrap(), &Value::U32(85));
    assert_eq!(g.get(econ, "total_distances_by_mode").unwrap(), &Value::U32Arr(vec![55, 0, 0]));
    assert_eq!(g.get(econ, "total_game_times_by_mode").unwrap(), &Value::U32Arr(vec![123, 0, 0]));
    assert_eq!(g.get(player, "free_roam_distance").unwrap(), &Value::U32(2));
    assert_eq!(g.get(veh, "odometer").unwrap(), &Value::U32(55));
    assert_eq!(g.get(veh, "integrity_odometer").unwrap(), &Value::U32(55));
    let Value::F32(b) = g.get(veh, "odometer_float_part").unwrap() else { panic!() };
    assert!((f32::from_bits(*b) - 0.1).abs() < 1e-4);
    let trl = g.first("trailer").unwrap();
    assert_eq!(g.get(trl, "odometer").unwrap(), &Value::U32(43)); // 41 + 0.5 + 2 km: 2 whole km carried, 0.5 left
}

// save-format-complete 7.2, 8, 8.2, 8.3, S20, S21: results build, Continue and job teardown; no assigned vehicle after a delivered quick job.
#[test]
fn delivered_quick_job_hands_the_trailer_over_and_clears_the_job() {
    let s = |id: u32, name: &str, fields: Vec<Field>| Block::Struct(Struct { id, name: name.into(), fields });
    let u = |sid: u32, id: Id, values: Vec<Value>| Block::Unit(Unit { struct_id: sid, id, values });
    let mut mode = f(0x37, "assigned_vehicles_mode");
    mode.ordinals = vec![(0, "none".into()), (1, "truck".into())];
    let (pv, veh, acc, job, trl) = (Id::Nameless(0x10), Id::Nameless(0x11), Id::Nameless(0x12), Id::Nameless(0x13), Id::Nameless(0x14));
    let target = named("company.volatile.re_train.bakersfield");
    let one = |x: f64| bsii::encode_placement([x, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]);
    let doc = Document {
        version: 3,
        blocks: vec![
            s(1, "economy", vec![f(0x04, "visited_cities"), f(0x27, "visited_cities_count"), f(0x27, "stored_camera_mode"), f(0x27, "stored_dashboard_map_mode")]),
            s(2, "player", vec![f(0x3b, "assigned_vehicles"), f(0x3b, "current_job"), f(0x27, "flags"), mode]),
            s(3, "player_vehicles", vec![f(0x3b, "vehicle"), f(0x19, "stored_vehicle_placement"), f(0x3b, "trailer"), f(0x1a, "stored_trailer_placements"), f(0x35, "stored_trailer_attached")]),
            s(4, "vehicle", vec![f(0x3c, "accessories")]),
            s(5, "vehicle_accessory", vec![f(0x01, "data_path")]),
            s(6, "player_job", vec![f(0x3b, "company_truck"), f(0x3b, "company_trailer"), f(0x3d, "target_company")]),
            s(7, "trailer", vec![f(0x03, "trailer_definition")]),
            s(8, "company", vec![f(0x3b, "delivered_trailer"), f(0x1a, "delivered_pos")]),
            u(1, Id::Nameless(1), vec![Value::TokenArr(vec![tok("sacramento")]), Value::U32(1), Value::U32(14), Value::U32(0)]),
            u(2, Id::Nameless(2), vec![Value::Id(pv.clone()), Value::Id(job.clone()), Value::U32(1 << 23), Value::Ordinal(1)]),
            u(3, pv, vec![Value::Id(veh.clone()), Value::Place(one(5.0)), Value::Id(trl.clone()), Value::PlaceArr(vec![one(6.0)]), Value::Bool(1)]),
            u(4, veh.clone(), vec![Value::IdArr(vec![acc.clone()])]),
            u(5, acc, vec![Value::Str("/def/vehicle/truck/volvo.vnl/data.sii".into())]),
            u(6, job, vec![Value::Id(veh), Value::Id(trl.clone()), Value::Id(target.clone())]),
            u(7, trl.clone(), vec![Value::Token(tok("bottomdumper"))]),
            u(8, target, vec![Value::Id(Id::Named(vec![])), Value::PlaceArr(vec![one(7.0)])]),
        ],
        trailer: vec![],
    };
    let mut g = GameSave::new(doc);
    assert!(g.finish_delivered_job(false).unwrap());
    let (econ, player, pv, co) = (g.first("economy").unwrap(), g.first("player").unwrap(), g.first("player_vehicles").unwrap(), g.first("company").unwrap());
    let null = Value::Id(Id::Named(vec![]));
    assert_eq!(g.get(player, "current_job").unwrap(), &null);
    assert_eq!(g.get(player, "flags").unwrap(), &Value::U32(8));
    assert_eq!(g.get(player, "assigned_vehicles_mode").unwrap(), &Value::Ordinal(0));
    assert_eq!(g.get(pv, "vehicle").unwrap(), &null);
    assert_eq!(g.get(pv, "trailer").unwrap(), &null);
    assert_eq!(g.get(pv, "stored_trailer_placements").unwrap(), &Value::PlaceArr(vec![]));
    assert_eq!(g.get(pv, "stored_trailer_attached").unwrap(), &Value::Bool(0));
    assert_eq!(g.get(co, "delivered_trailer").unwrap(), &Value::Id(trl));
    // The dropped trailer's pose (save-delivery.md 12.1: 1 entry in the save right after a delivery).
    assert_eq!(g.get(co, "delivered_pos").unwrap(), &Value::PlaceArr(vec![one(6.0)]));
    assert_eq!(g.get(econ, "visited_cities").unwrap(), &Value::TokenArr(vec![tok("sacramento"), tok("bakersfield")]));
    assert_eq!(g.get(econ, "visited_cities_count").unwrap(), &Value::U32(2));
    assert_eq!(g.get(econ, "stored_camera_mode").unwrap(), &Value::U32(2));
    assert_eq!(g.get(econ, "stored_dashboard_map_mode").unwrap(), &Value::U32(1));
    // The job, the company truck and its accessory are gone; the trailer stays in the save.
    assert!(g.first("player_job").is_err());
    assert!(g.first("vehicle").is_err() && g.first("vehicle_accessory").is_err());
    assert!(g.first("trailer").is_ok());
    // Written and read back, the document still parses.
    assert_eq!(Document::parse(&g.doc.to_bytes()).unwrap().to_bytes(), g.doc.to_bytes());
    assert!(!g.finish_delivered_job(false).unwrap());
}

#[test]
fn delivery_log_entries_append_and_define_their_structure() {
    use wts_save::game::LogEntry;
    let s = |id: u32, name: &str, fields: Vec<Field>| Block::Struct(Struct { id, name: name.into(), fields });
    let u = |sid: u32, id: Id, values: Vec<Value>| Block::Unit(Unit { struct_id: sid, id, values });
    let doc = Document {
        version: 3,
        blocks: vec![
            s(1, "economy", vec![f(0x27, "game_time")]),
            s(2, "delivery_log", vec![f(0x27, "version"), f(0x3a, "entries"), f(0x27, "cached_jobs_count")]),
            u(1, Id::Nameless(0x20), vec![Value::U32(900)]),
            u(2, Id::Nameless(0x30), vec![Value::U32(1), Value::IdArr(vec![]), Value::U32(0)]),
        ],
        trailer: vec![],
    };
    let mut g = GameSave::new(doc);
    let quick = LogEntry(vec!["1".to_string(); 24]);
    assert!(g.add_delivery_log_entry(quick.0.clone(), true).unwrap());
    assert!(g.add_delivery_log_entry(LogEntry::free_roam(900, 80, 161).0, false).unwrap());
    let back = GameSave::new(Document::parse(&g.doc.to_bytes()).unwrap());
    let log = back.first("delivery_log").unwrap();
    let Value::IdArr(e) = back.get(log, "entries").unwrap() else { panic!() };
    assert_eq!(e.len(), 2);
    assert_eq!(back.get(log, "cached_jobs_count").unwrap(), &Value::U32(1));
    let entries = back.all("delivery_log_entry");
    assert_eq!(entries.len(), 2);
    assert_eq!(back.get(entries[0], "params").unwrap(), &Value::StrArr(quick.0));
    let Value::StrArr(p) = back.get(entries[1], "params").unwrap() else { panic!() };
    assert_eq!((p[0].as_str(), p[4].as_str(), p[6].as_str(), p[18].as_str(), p[22].as_str()), ("900", "80", "161", "freerm", "-1.000"));
    assert_eq!(back.doc.structs().filter(|s| s.name == "delivery_log_entry").count(), 1);
}

/// An own-truck job delivered with the loaded trailer still coupled (save-delivery.md 10.1): the
/// trailer chain empties (mass, damage, cargo accessory unit deleted) and stays the player's.
#[test]
fn delivered_job_with_the_trailer_coupled_empties_the_trailer() {
    let s = |id: u32, name: &str, fields: Vec<Field>| Block::Struct(Struct { id, name: name.into(), fields });
    let u = |sid: u32, id: Id, values: Vec<Value>| Block::Unit(Unit { struct_id: sid, id, values });
    let (pv, job, trl, slave, chassis, cargo, cargo2) =
        (Id::Nameless(0x10), Id::Nameless(0x13), Id::Nameless(0x14), Id::Nameless(0x15), Id::Nameless(0x16), Id::Nameless(0x17), Id::Nameless(0x18));
    let null = || Value::Id(Id::Named(vec![]));
    let doc = Document {
        version: 3,
        blocks: vec![
            s(1, "economy", vec![f(0x27, "stored_camera_mode")]),
            s(2, "player", vec![f(0x3b, "assigned_vehicles"), f(0x3b, "current_job")]),
            s(3, "player_vehicles", vec![f(0x3b, "vehicle"), f(0x3b, "trailer"), f(0x35, "stored_trailer_attached")]),
            s(4, "player_job", vec![f(0x3b, "company_trailer"), f(0x35, "is_trailer_loaded")]),
            s(5, "trailer", vec![f(0x05, "cargo_mass"), f(0x05, "cargo_damage"), f(0x3c, "accessories"), f(0x3b, "slave_trailer")]),
            s(6, "vehicle_accessory", vec![f(0x01, "data_path")]),
            s(7, "vehicle_cargo_accessory", vec![f(0x01, "data_path")]),
            u(1, Id::Nameless(1), vec![Value::U32(1)]),
            u(2, Id::Nameless(2), vec![Value::Id(pv.clone()), Value::Id(job.clone())]),
            u(3, pv, vec![null(), Value::Id(trl.clone()), Value::Bool(1)]),
            u(4, job, vec![null(), Value::Bool(1)]),
            u(5, trl.clone(), vec![Value::F32(fl(16100.0)), Value::F32(fl(0.02)), Value::IdArr(vec![chassis.clone(), cargo.clone()]), Value::Id(slave.clone())]),
            u(6, chassis.clone(), vec![Value::Str("/def/vehicle/trailer/x/chassis.sii".into())]),
            u(7, cargo.clone(), vec![Value::Str("/def/cargo/x.sii".into())]),
            u(5, slave.clone(), vec![Value::F32(fl(9000.0)), Value::F32(0), Value::IdArr(vec![cargo2.clone()]), null()]),
            u(7, cargo2.clone(), vec![Value::Str("/def/cargo/x.sii".into())]),
        ],
        trailer: vec![],
    };
    let mut g = GameSave::new(doc);
    assert!(g.finish_delivered_job(true).unwrap());
    let pv = g.first("player_vehicles").unwrap();
    assert_eq!(g.get(pv, "trailer").unwrap(), &Value::Id(trl.clone()));
    assert_eq!(g.get(pv, "stored_trailer_attached").unwrap(), &Value::Bool(1));
    for (t, acc) in [(&trl, vec![chassis.clone()]), (&slave, vec![])] {
        let b = g.block_of(t).unwrap();
        assert_eq!(g.get(b, "cargo_mass").unwrap(), &Value::F32(0));
        assert_eq!(g.get(b, "cargo_damage").unwrap(), &Value::F32(0));
        assert_eq!(g.get(b, "accessories").unwrap(), &Value::IdArr(acc));
    }
    assert!(g.block_of(&cargo).is_err() && g.block_of(&cargo2).is_err(), "cargo accessory units still in the file");
    assert!(g.block_of(&chassis).is_ok());
    assert!(g.first("player_job").is_err());
}

// save-format-complete 8, S22: cancel clears the job and pays the fine.
#[test]
fn cancelled_job_pays_the_fine_and_clears_the_job_without_a_handover() {
    let s = |id: u32, name: &str, fields: Vec<Field>| Block::Struct(Struct { id, name: name.into(), fields });
    let u = |sid: u32, id: Id, values: Vec<Value>| Block::Unit(Unit { struct_id: sid, id, values });
    let (pv, job, trl) = (Id::Nameless(0x10), Id::Nameless(0x13), Id::Nameless(0x14));
    let target = named("company.volatile.re_train.bakersfield");
    let one = |x: f64| bsii::encode_placement([x, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]);
    let doc = |flags: u32| Document {
        version: 3,
        blocks: vec![
            s(1, "economy", vec![f(0x04, "visited_cities"), f(0x27, "visited_cities_count"), f(0x27, "cancelled_job_count"), f(0x27, "game_time")]),
            s(2, "player", vec![f(0x3b, "assigned_vehicles"), f(0x3b, "current_job"), f(0x27, "flags")]),
            s(3, "player_vehicles", vec![f(0x3b, "trailer"), f(0x1a, "stored_trailer_placements"), f(0x35, "stored_trailer_attached")]),
            s(4, "bank", vec![f(0x31, "money_account"), f(0x35, "overdraft"), f(0x27, "overdraft_timer")]),
            s(6, "player_job", vec![f(0x3b, "company_trailer"), f(0x3d, "target_company"), f(0x05, "job_distance")]),
            s(7, "trailer", vec![f(0x03, "trailer_definition")]),
            s(8, "company", vec![f(0x3b, "delivered_trailer"), f(0x1a, "delivered_pos")]),
            u(1, Id::Nameless(1), vec![Value::TokenArr(vec![tok("sacramento")]), Value::U32(1), Value::U32(0), Value::U32(3000)]),
            u(2, Id::Nameless(2), vec![Value::Id(pv.clone()), Value::Id(job.clone()), Value::U32(flags)]),
            u(3, pv.clone(), vec![Value::Id(trl.clone()), Value::PlaceArr(vec![one(6.0)]), Value::Bool(1)]),
            u(4, Id::Nameless(4), vec![Value::I64(5000), Value::Bool(0), Value::U32(77)]),
            u(6, job.clone(), vec![Value::Id(trl.clone()), Value::Id(target.clone()), Value::F32(212.7f32.to_bits())]),
            u(7, trl.clone(), vec![Value::Token(tok("bottomdumper"))]),
            u(8, target.clone(), vec![Value::Id(Id::Named(vec![])), Value::PlaceArr(vec![one(7.0)])]),
        ],
        trailer: vec![],
    };
    // The first job (flags bit 3 clear) cannot be cancelled: nothing changes.
    let mut first = GameSave::new(doc(0));
    let before = first.doc.to_bytes();
    assert!(!first.cancel_job(12000, false).unwrap());
    assert_eq!(first.doc.to_bytes(), before);

    let mut g = GameSave::new(doc(8));
    assert!(g.cancel_job(12000, false).unwrap());
    let (econ, player, pv, co, bank) = (g.first("economy").unwrap(), g.first("player").unwrap(), g.first("player_vehicles").unwrap(), g.first("company").unwrap(), g.first("bank").unwrap());
    let null = Value::Id(Id::Named(vec![]));
    assert_eq!(g.get(bank, "money_account").unwrap(), &Value::I64(-7000));
    assert_eq!(g.get(bank, "overdraft").unwrap(), &Value::Bool(1));
    assert_eq!(g.get(bank, "overdraft_timer").unwrap(), &Value::U32(0));
    assert_eq!(g.get(econ, "cancelled_job_count").unwrap(), &Value::U32(1));
    assert_eq!(g.get(player, "current_job").unwrap(), &null);
    assert_eq!(g.get(player, "flags").unwrap(), &Value::U32(8));
    assert_eq!(g.get(pv, "trailer").unwrap(), &null);
    assert_eq!(g.get(pv, "stored_trailer_attached").unwrap(), &Value::Bool(0));
    // No handover, no visited city: the target company and the city list are untouched.
    assert_eq!(g.get(co, "delivered_trailer").unwrap(), &null);
    assert_eq!(g.get(co, "delivered_pos").unwrap(), &Value::PlaceArr(vec![one(7.0)]));
    assert_eq!(g.get(econ, "visited_cities_count").unwrap(), &Value::U32(1));
    assert!(g.first("player_job").is_err());
    // The job trailer nothing points at leaves the save: an unowned unit makes stock refuse the file ("multiple unit trees", measured 12-12).
    assert!(g.first("trailer").is_err());
    assert_eq!(Document::parse(&g.doc.to_bytes()).unwrap().to_bytes(), g.doc.to_bytes());
    // A second fine while already below 0 keeps the overdraft state as it is.
    assert!(!g.cancel_job(12000, false).unwrap());
}

#[test]
fn truck_profit_logs_fold_entries_older_than_eight_days() {
    let s = |id: u32, name: &str, fields: Vec<Field>| Block::Struct(Struct { id, name: name.into(), fields });
    let u = |sid: u32, id: Id, values: Vec<Value>| Block::Unit(Unit { struct_id: sid, id, values });
    let (log, e) = (Id::Nameless(0x20), |i: u64| Id::Nameless(0x30 + i));
    let doc = |minutes: u32| Document {
        version: 3,
        blocks: vec![
            s(1, "economy", vec![f(0x27, "game_time")]),
            s(2, "player", vec![f(0x3c, "truck_profit_logs")]),
            s(3, "profit_log", vec![f(0x3c, "stats_data"), f(0x27, "acc_distance_free"), f(0x27, "acc_distance_on_job"), f(0x27, "history_age")]),
            s(4, "profit_log_entry", vec![f(0x31, "revenue"), f(0x27, "distance"), f(0x35, "distance_on_job"), f(0x27, "timestamp_day")]),
            u(1, Id::Nameless(1), vec![Value::U32(minutes)]),
            u(2, Id::Nameless(2), vec![Value::IdArr(vec![log.clone()])]),
            u(3, log.clone(), vec![Value::IdArr((0..4).map(e).collect()), Value::U32(5), Value::U32(100), Value::U32(u32::MAX)]),
            u(4, e(0), vec![Value::I64(900), Value::U32(300), Value::Bool(1), Value::U32(0)]),
            u(4, e(1), vec![Value::I64(0), Value::U32(170), Value::Bool(0), Value::U32(1)]),
            u(4, e(2), vec![Value::I64(500), Value::U32(200), Value::Bool(1), Value::U32(2)]),
            u(4, e(3), vec![Value::I64(700), Value::U32(250), Value::Bool(1), Value::U32(3)]),
        ],
        trailer: vec![],
    };
    // Before day 8 nothing moves.
    let mut early = GameSave::new(doc(11519));
    assert_eq!(early.fold_truck_profit_logs().unwrap(), 0);
    // Day 9 (13000 min): entries of days 0 and 1 (<= 9 - 8) fold, days 2 and 3 stay in order.
    let mut g = GameSave::new(doc(13000));
    assert_eq!(g.fold_truck_profit_logs().unwrap(), 2);
    let l = g.first("profit_log").unwrap();
    assert_eq!(g.get(l, "stats_data").unwrap(), &Value::IdArr(vec![e(2), e(3)]));
    assert_eq!(g.get(l, "acc_distance_on_job").unwrap(), &Value::U32(400));
    assert_eq!(g.get(l, "acc_distance_free").unwrap(), &Value::U32(175));
    assert_eq!(g.all("profit_log_entry").len(), 2);
    assert_eq!(Document::parse(&g.doc.to_bytes()).unwrap().to_bytes(), g.doc.to_bytes());
    // A second load folds nothing more.
    assert_eq!(g.fold_truck_profit_logs().unwrap(), 0);
}

#[test]
fn paid_refuel_of_an_owned_truck() {
    let s = |id: u32, name: &str, fields: Vec<Field>| Block::Struct(Struct { id, name: name.into(), fields });
    let u = |sid: u32, id: Id, values: Vec<Value>| Block::Unit(Unit { struct_id: sid, id, values });
    let mut mode = f(0x37, "assigned_vehicles_mode");
    mode.ordinals = vec![(0, "none".into()), (1, "truck".into())];
    let (pv, veh, log) = (Id::Nameless(0x10), Id::Nameless(0x11), Id::Nameless(0x20));
    let doc = |owned: bool| Document {
        version: 3,
        blocks: vec![
            s(1, "economy", vec![f(0x27, "game_time"), f(0x27, "total_fuel_litres"), f(0x27, "total_fuel_price")]),
            s(2, "player", vec![f(0x3b, "assigned_vehicles"), f(0x3b, "current_job"), f(0x03, "hq_city"), f(0x3c, "trucks"), mode.clone()]),
            s(3, "player_vehicles", vec![f(0x3b, "vehicle")]),
            s(4, "vehicle", vec![f(0x05, "fuel_relative")]),
            s(5, "bank", vec![f(0x31, "money_account"), f(0x35, "overdraft")]),
            s(6, "garage", vec![f(0x3b, "profit_log")]),
            s(7, "profit_log", vec![f(0x3c, "stats_data"), f(0x27, "history_age")]),
            u(1, Id::Nameless(1), vec![Value::U32(3000), Value::U32(10), Value::U32(40)]),
            u(2, Id::Nameless(2), vec![Value::Id(pv.clone()), Value::Id(Id::Named(vec![])), Value::Token(tok("reno")), Value::IdArr(if owned { vec![veh.clone()] } else { vec![] }), Value::Ordinal(1)]),
            u(3, pv.clone(), vec![Value::Id(veh.clone())]),
            u(4, veh.clone(), vec![Value::F32(0.5f32.to_bits())]),
            u(5, Id::Nameless(5), vec![Value::I64(100), Value::Bool(0)]),
            u(6, named("garage.reno"), vec![Value::Id(log.clone())]),
            u(7, log.clone(), vec![Value::IdArr(vec![]), Value::U32(14)]),
        ],
        trailer: vec![],
    };
    // A truck the player does not own: the employer pays, nothing changes.
    let mut quick = GameSave::new(doc(false));
    let before = quick.doc.to_bytes();
    assert_eq!(quick.pay_refuel(120.4, 500.5).unwrap(), 0);
    assert_eq!(quick.doc.to_bytes(), before);

    let mut g = GameSave::new(doc(true));
    assert_eq!(g.pay_refuel(120.4, 500.5).unwrap(), 501);
    let (econ, bank, l) = (g.first("economy").unwrap(), g.first("bank").unwrap(), g.first("profit_log").unwrap());
    assert_eq!(g.get(bank, "money_account").unwrap(), &Value::I64(-401));
    assert_eq!(g.get(bank, "overdraft").unwrap(), &Value::Bool(1));
    assert_eq!(g.get(econ, "total_fuel_litres").unwrap(), &Value::U32(130));
    assert_eq!(g.get(econ, "total_fuel_price").unwrap(), &Value::U32(541));
    let e = g.block_of(&g.ids(l, "stats_data").unwrap()[0]).unwrap();
    assert_eq!((g.int(e, "fuel").unwrap(), g.int(e, "revenue").unwrap(), g.int(e, "distance").unwrap(), g.int(e, "timestamp_day").unwrap()), (501, 0, 0, 2));
    assert_eq!(Document::parse(&g.doc.to_bytes()).unwrap().to_bytes(), g.doc.to_bytes());
}
