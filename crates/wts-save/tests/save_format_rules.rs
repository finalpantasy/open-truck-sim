//! Rules of `save-format-complete.md` checked on saves our own code writes (no stock files).

use wts_save::first;
use wts_save::from_text;
use wts_save::game::{GameSave, Placement};
use wts_save::profile::Profile;

const PROFILE: &str = "SiiNunit\r\n{\r\nuser_profile : _nameless.1 {\r\n brand: kenworth\r\n map_path: \"/map/usa.mbd\"\r\n company_name: \"Co\"\r\n cached_experience: 0\r\n cached_distance: 0\r\n customization: 900\r\n save_time: 1\r\n profile_name: \"T\"\r\n user_data[4]: \"0.000000\"\r\n user_data[13]: \"keep\"\r\n user_data[20]: 7\r\n save_time_extra: 1\r\n}\r\n\r\n}\r\n";

fn career() -> GameSave {
    let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
    let start = first::CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
    GameSave::from_text(from_text::to_document(&first::game_text(&start)).unwrap())
}

fn setup(name: &str) -> (std::path::PathBuf, Profile) {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("save/1")).unwrap();
    std::fs::write(dir.join("profile.sii"), PROFILE).unwrap();
    std::fs::write(dir.join("save/1/info.sii"), first::info_text()).unwrap();
    let p = Profile::open(&dir).unwrap();
    (dir, p)
}

// save-format-complete 2, 3, 9, S11, S12, P1: a written slot mirrors the game in info.sii and profile.sii,
// `save_time` equals `file_time`, version is 105, slots the game does not write stay as they were.
#[test]
fn a_written_slot_mirrors_the_game_in_info_and_profile() {
    let (dir, p) = setup("wts-save-format-mirror");
    let g = career();
    p.write_game("autosave", "1", &g, "", 1_796_764_842).unwrap();
    let info = std::fs::read_to_string(dir.join("save/autosave/info.sii")).unwrap();
    let prof = std::fs::read_to_string(dir.join("profile.sii")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(info.contains("version: 105"), "{info}");
    assert!(info.contains("file_time: 1796764842") && prof.contains("save_time: 1796764842"));
    assert!(info.contains("info_money_account: 1500"), "{info}");
    assert!(prof.contains("customization: 900"), "customization keeps the larger value: {prof}");
    assert!(prof.contains("user_data[13]: \"keep\"") && prof.contains("user_data[4]: \"0.000000\"") && prof.contains("user_data[20]: 7"), "{prof}");
    assert!(!prof.contains("user_data[9]:"), "a key the profile lacks is not added: {prof}");
}

// save-format-complete 6, S9, S14, S15: one save leaves game.sii and info.sii, no .atomic file, and the next
// write over the same slot replaces both.
#[test]
fn one_save_leaves_two_files_and_no_temp() {
    let (dir, p) = setup("wts-save-format-files");
    let g = career();
    p.write_game("autosave_drive", "1", &g, "", 5).unwrap();
    p.write_game("autosave_drive", "1", &g, "", 6).unwrap();
    let mut names: Vec<String> = std::fs::read_dir(dir.join("save/autosave_drive")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let info = std::fs::read_to_string(dir.join("save/autosave_drive/info.sii")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(names, ["game.sii", "info.sii"]);
    assert!(info.contains("file_time: 6"));
}

// save-format-complete D1, S10, 4: a text save is written back as text, a BSII save as BSII, and both load again.
#[test]
fn game_sii_keeps_its_encoding_and_loads_again() {
    let (dir, p) = setup("wts-save-format-enc");
    let g = career();
    p.write_game("autosave", "1", &g, "", 5).unwrap();
    let bytes = std::fs::read(dir.join("save/autosave/game.sii")).unwrap();
    assert!(from_text::is_text(&bytes));
    let back = p.load_game("autosave").unwrap();
    assert_eq!(back.summary().unwrap().money, 1500);
    let bin = GameSave::new(back.doc.clone());
    p.write_game("autosave_job", "1", &bin, "", 6).unwrap();
    let head = std::fs::read(dir.join("save/autosave_job/game.sii")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(&head[..4], b"BSII");
}

// save-format-complete 1, L1: a folder with no info.sii is not listed; a listed slot carries its folder name.
#[test]
fn a_slot_without_info_is_not_listed() {
    let (dir, p) = setup("wts-save-format-list");
    std::fs::create_dir_all(dir.join("save/2")).unwrap();
    std::fs::write(dir.join("save/2/game.sii"), b"x").unwrap();
    let slots: Vec<String> = p.saves().into_iter().map(|s| s.slot).collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(slots, ["1"]);
}
