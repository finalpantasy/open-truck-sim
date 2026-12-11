//! Hostile or unusual save data: no panics, no huge allocations, no silent corruption.
//! Fixtures are built by this code; no game files.
use wts_save::bsii::{self, Block, Document, Field, Id, Struct, Unit, Value};
use wts_save::game::{GameSave, Placement};
use wts_save::profile::{folder_name, unquote, Profile};
use wts_save::text;

fn f(ty: u32, name: &str) -> Field {
    Field { ty, name: name.into(), ordinals: vec![] }
}
fn s(id: u32, name: &str, fields: Vec<Field>) -> Block {
    Block::Struct(Struct { id, name: name.into(), fields })
}
fn u(sid: u32, id: Id, values: Vec<Value>) -> Block {
    Block::Unit(Unit { struct_id: sid, id, values })
}

#[test]
fn unquote_survives_raw_utf8_after_an_escape() {
    // `\x1` followed by a two-byte character: the hex window ends inside the character.
    assert_eq!(unquote("\"\\x1\u{e9}\""), "x1\u{e9}");
    assert_eq!(unquote("\"\\x\u{e9}\""), "x\u{e9}");
}

#[test]
fn a_huge_structure_id_parses_without_a_huge_table() {
    let d = Document {
        version: 2,
        blocks: vec![s(u32::MAX, "economy", vec![f(0x27, "game_time")]), u(u32::MAX, Id::Nameless(1), vec![Value::U32(5)])],
        trailer: vec![],
    };
    let b = d.to_bytes();
    let back = Document::parse(&b).unwrap();
    assert_eq!(back, d);
    assert!(text::to_text(&back).contains(" game_time: 5\r\n"));
}

// save-format-complete L3: ScsC decode and its size check.

#[test]
fn scsc_with_a_hostile_size_field_is_an_error() {
    let mut header = [0u8; 56];
    header[..4].copy_from_slice(b"ScsC");
    let mut b = wts_save::container::encode_scsc(b"SiiNunit\r\n{\r\n}\r\n", &header, 6);
    b[52..56].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(wts_save::decode(&b).is_err());
    // A payload far bigger than the header says stops early with an error.
    let big = vec![b'S'; 8 << 20];
    let mut b = wts_save::container::encode_scsc(&big, &header, 6);
    b[52..56].copy_from_slice(&16u32.to_le_bytes());
    assert!(matches!(wts_save::decode(&b), Err(wts_save::Error::Size { .. })));
}

#[test]
fn ids_with_more_than_254_parts_are_refused() {
    let long = vec!["a"; 255].join(".");
    assert_eq!(text::parse_id(&long), None, "255 parts would be written as the nameless marker");
    assert!(text::parse_id(&vec!["a"; 254].join(".")).is_some());
}

fn money_doc(ty: u32, v: Value) -> GameSave {
    GameSave::new(Document { version: 2, blocks: vec![s(1, "bank", vec![f(ty, "money_account")]), u(1, Id::Nameless(1), vec![v])], trailer: vec![] })
}

#[test]
fn money_out_of_the_fields_range_is_refused() {
    let mut g = money_doc(0x25, Value::I32(0));
    assert!(g.set_money(3_000_000_000).is_err(), "would wrap to a negative balance");
    assert!(g.set_money(-5).is_ok());
    let mut g = money_doc(0x27, Value::U32(0));
    assert!(g.set_money(-5).is_err(), "would wrap to 4 billion");
}

/// A v1 document stores placements as 7 floats; an edit must keep that.
#[test]
fn v1_placements_stay_seven_words() {
    let p7 = |x: f32, z: f32| vec![x.to_bits(), 1.5f32.to_bits(), z.to_bits(), 1f32.to_bits(), 0, 0, 0];
    let pv = Id::Nameless(2);
    let d = Document {
        version: 1,
        blocks: vec![
            s(1, "player", vec![f(0x3b, "assigned_vehicles")]),
            s(2, "player_vehicles", vec![f(0x19, "stored_vehicle_placement"), f(0x1a, "stored_trailer_placements"), f(0x35, "stored_trailer_attached")]),
            u(1, Id::Nameless(1), vec![Value::Id(pv.clone())]),
            u(2, pv, vec![Value::Place(p7(100.0, 200.0)), Value::PlaceArr(vec![p7(90.0, 200.0)]), Value::Bool(1)]),
        ],
        trailer: vec![],
    };
    let mut g = GameSave::new(d);
    g.move_truck(Placement { pos: [110.0, 1.5, 205.0], rot: [1.0, 0.0, 0.0, 0.0] }).unwrap();
    g.set_trailer(Placement { pos: [95.0, 1.5, 205.0], rot: [1.0, 0.0, 0.0, 0.0] }, true).unwrap();
    let back = Document::parse(&g.doc.to_bytes()).unwrap();
    let Block::Unit(pvu) = &back.blocks[3] else { panic!() };
    let Value::Place(p) = &pvu.values[0] else { panic!() };
    assert_eq!(p.len(), 7);
    let (pos, _) = bsii::placement(p);
    assert!((pos[0] - 110.0).abs() < 1e-3 && (pos[2] - 205.0).abs() < 1e-3, "{pos:?}");
    let Value::PlaceArr(a) = &pvu.values[1] else { panic!() };
    assert_eq!(a[0].len(), 7);
    assert!((bsii::placement(&a[0]).0[0] - 95.0).abs() < 1e-3);
}

/// `info.sii` gets the save's clock even when the full summary cannot be read.
// save-format-complete 3, S11: info.sii time comes from game_time.
#[test]
fn info_time_comes_from_the_economy_unit() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wts-save-hostile-info");
    let _ = std::fs::remove_dir_all(&dir);
    let p = dir.join(folder_name("T"));
    std::fs::create_dir_all(p.join("save/1")).unwrap();
    std::fs::write(p.join("profile.sii"), "SiiNunit\r\n{\r\nuser_profile : _nameless.1 {\r\n profile_name: \"T\"\r\n}\r\n\r\n}\r\n").unwrap();
    std::fs::write(p.join("save/1/info.sii"), "SiiNunit\r\n{\r\nsave_container : _nameless.1 {\r\n name: \"old\"\r\n time: 1\r\n file_time: 100\r\n}\r\n\r\n}\r\n").unwrap();
    // Only an economy unit: no player, so the summary fails.
    let g = GameSave::new(Document { version: 2, blocks: vec![s(1, "economy", vec![f(0x27, "game_time")]), u(1, Id::Nameless(1), vec![Value::U32(777)])], trailer: vec![] });
    let prof = Profile::open(&p).unwrap();
    prof.write_game("quicksave", "1", &g, "Q", 200).unwrap();
    assert_eq!(prof.saves()[0].game_time, 777);
    let _ = std::fs::remove_dir_all(&dir);
}
