//! Text saves (`g_save_format 2`): read into the binary model and written back as text.
use wts_save::bsii::Document;
use wts_save::container;
use wts_save::from_text;
use wts_save::game::{Driven, GameSave, LogEntry};
use wts_save::text;

/// The same edits the drive and delivery autosaves make (save.rs `write_stock`).
fn edit(g: &mut GameSave) {
    g.set_money(123_456).unwrap();
    g.add_driven(Driven { distance_km: 57.3, game_min: 95, real_min: 6, exp_free_roam: 0.5, free_roam_limit: 40, trailer_km: 12.5 }).unwrap();
    g.finish_delivered_job(false).unwrap();
    g.add_delivery_log_entry(LogEntry::free_roam(5000, 20, 40).0, false).unwrap();
}

fn decoded(path: &std::path::Path) -> Vec<u8> {
    container::decode(&std::fs::read(path).unwrap()).unwrap().bytes
}

#[test]
fn a_game_written_text_save_reads_back_to_the_same_text() {
    let src = "SiiNunit\n{\neconomy : _nameless.1a2.b3c4 {\n bank: bank.0\n game_time: 628\n v: (1, -2.5, &3f800000)\n q: (1; 0, 0, 0)\n p: (-105121.99, 1.5, 7421.58) (1; 0, 0, 0)\n flags: 2\n flags[0]: true\n flags[1]: false\n cities: 0\n accessories: 0\n name: \"a \\\"q\\\"\"\n city: bakersfield\n}\n\nbank : bank.0 {\n money_account: 1500\n}\n\n}\n";
    let doc = from_text::to_document(src).unwrap();
    let out = text::to_text(&doc);
    let again = text::to_text(&from_text::to_document(&out).unwrap());
    assert_eq!(out, again);
    for want in ["game_time: 628", "money_account: 1500", "city: bakersfield", "flags[1]: false", "accessories: 0"] {
        assert!(out.contains(want), "{want} missing from\n{out}");
    }
}

/// Binary saves from a stock profile (`OTS_TEST_PROFILE=<profile folder>`): the same edits through
/// the binary model and through its text form must print the same text.
#[test]
fn binary_and_text_paths_make_the_same_edits() {
    let Ok(dir) = std::env::var("OTS_TEST_PROFILE") else { return };
    let mut n = 0;
    for e in std::fs::read_dir(std::path::Path::new(&dir).join("save")).unwrap() {
        let p = e.unwrap().path().join("game.sii");
        if !p.exists() {
            continue;
        }
        let bytes = decoded(&p);
        if !bytes.starts_with(b"BSII") {
            continue;
        }
        let mut bin = GameSave::new(Document::parse(&bytes).unwrap());
        let t = text::to_text(&bin.doc);
        let mut txt = GameSave::from_text(from_text::to_document(&t).unwrap());
        let u = text::to_text(&txt.doc);
        if let Some(i) = t.lines().zip(u.lines()).position(|(x, y)| x != y) {
            panic!("{}: unedited line {i}: binary {:?} text {:?}", p.display(), t.lines().nth(i), u.lines().nth(i));
        }
        assert_eq!(u, t);
        edit(&mut bin);
        edit(&mut txt);
        let (a, b) = (text::to_text(&bin.doc), text::to_text(&txt.doc));
        if a != b {
            let line = a.lines().zip(b.lines()).position(|(x, y)| x != y).unwrap_or(0);
            panic!("{}: line {line}: binary {:?} text {:?}", p.display(), a.lines().nth(line), b.lines().nth(line));
        }
        n += 1;
    }
    assert!(n > 0, "no binary saves in {dir}");
}

/// A text save the game wrote (`OTS_TEST_TEXT_SAVE=<game.sii>`): reads, prints the same lines,
/// and takes the edits.
#[test]
fn game_text_save_reads_prints_and_edits() {
    let Ok(path) = std::env::var("OTS_TEST_TEXT_SAVE") else { return };
    let bytes = decoded(std::path::Path::new(&path));
    assert!(from_text::is_text(&bytes));
    let src = String::from_utf8_lossy(&bytes);
    let mut g = GameSave::from_text(from_text::to_document(&src).unwrap());
    let out = text::to_text(&g.doc);
    let norm = |s: &str| s.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect::<Vec<_>>();
    let (a, b) = (norm(&src), norm(&out));
    if let Some(i) = a.iter().zip(&b).position(|(x, y)| x != y) {
        panic!("line {i}: game {:?} ours {:?}", a[i], b[i]);
    }
    assert_eq!(a.len(), b.len());
    let before = g.summary().unwrap();
    edit(&mut g);
    let after = GameSave::from_text(from_text::to_document(&text::to_text(&g.doc)).unwrap()).summary().unwrap();
    assert_eq!(after.money, 123_456);
    assert!(after.game_time_min >= before.game_time_min);
}

/// save-format-complete.md 6.5: `game.sii` is written first and `info.sii` last, so a slot whose write stops
/// partway (here the profile refresh fails: profile.sii is gone) has the new game but no `info.sii`.
// save-format-complete 6, S9, S14: write order, game.sii first and info.sii last.
#[test]
fn write_game_puts_game_first_and_info_last() {
    let dir = std::env::temp_dir().join(format!("wts-save-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("save/1")).unwrap();
    std::fs::write(dir.join("profile.sii"), "SiiNunit\r\n{\r\nuser_profile : _nameless.1 {\r\n brand: kenworth\r\n map_path: \"/map/usa.mbd\"\r\n company_name: \"Co\"\r\n cached_experience: 0\r\n cached_distance: 0\r\n profile_name: \"T\"\r\n}\r\n\r\n}\r\n").unwrap();
    std::fs::write(dir.join("save/1/info.sii"), wts_save::first::info_text()).unwrap();
    let at = wts_save::game::Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
    let start = wts_save::first::CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
    let game = GameSave::from_text(from_text::to_document(&wts_save::first::game_text(&start)).unwrap());
    let prof = wts_save::profile::Profile::open(&dir).expect("profile opens");
    // Remove the profile after opening so the refresh in the middle of the write fails.
    std::fs::remove_file(dir.join("profile.sii")).unwrap();
    let r = prof.write_game("2", "1", &game, "x", 5);
    let wrote_game = dir.join("save/2/game.sii").is_file();
    let wrote_info = dir.join("save/2/info.sii").is_file();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(r.is_err(), "the profile refresh must fail in this setup");
    assert!(wrote_game && !wrote_info, "game.sii first, info.sii last (6.5)");
}
