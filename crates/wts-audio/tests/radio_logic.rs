//! Radio rules, radio.md sections 2 to 6. Fixtures are generated here; no game files, no network.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wts_audio::radio::sources::*;
use wts_audio::radio::*;

#[test]
fn s2_1_mode_values() {
    assert_eq!(RadioMode::from_cvar(1), Some(RadioMode::Music));
    assert_eq!(RadioMode::from_cvar(2), Some(RadioMode::Stream));
    assert_eq!(RadioMode::from_cvar(3), Some(RadioMode::GameRadio));
    for bad in [0, 4, -1] {
        assert_eq!(RadioMode::from_cvar(bad), None);
    }
    assert_eq!(DEFAULT_MODE, 3);
    assert_eq!(DEFAULT_STREAM_EXTS, ".ogg;.mp3");
}

#[test]
fn s2_2_joystick_cycle_order() {
    use RadioMode::*;
    assert_eq!(joystick_cycle(Stream, true, false), GameRadio);
    assert_eq!(joystick_cycle(GameRadio, true, false), Music);
    assert_eq!(joystick_cycle(Music, true, false), Stream);
    assert_eq!(joystick_cycle(Stream, false, false), Music);
    assert_eq!(joystick_cycle(Music, false, false), GameRadio);
    assert_eq!(joystick_cycle(GameRadio, false, false), Stream);
    assert_eq!(joystick_cycle(Music, true, true), Music);
}

#[test]
fn s2_3_screen_state() {
    use RadioMode::*;
    assert!(screen_state(Music, 1, 5).shuffle_enabled);
    assert!(!screen_state(Music, 0, 5).shuffle_enabled);
    assert!(!screen_state(Stream, 9, 0).shuffle_enabled);
    assert!(!screen_state(Music, 3, 3).favorites_cycle_enabled);
    assert!(screen_state(Stream, 0, 1).favorites_cycle_enabled);
    assert!(screen_state(GameRadio, 0, 1).favorites_cycle_enabled);
    assert!(!screen_state(GameRadio, 0, 0).favorites_cycle_enabled);
}

#[test]
fn s4_1_stream_safe_forces_mode_3() {
    use RadioMode::*;
    for m in [Music, Stream, GameRadio] {
        assert_eq!(effective_mode(m, true), GameRadio);
        assert_eq!(effective_mode(m, false), m);
    }
    assert!(!mode_button_enabled(Music, true));
    assert!(!mode_button_enabled(Stream, true));
    assert!(mode_button_enabled(GameRadio, true));
    assert!(mode_button_enabled(Music, false));
    assert_eq!(press_mode_button(Stream, true), None);
    assert_eq!(press_mode_button(Stream, false), Some(Stream));
}

#[test]
fn s6_1_saved_state_bits() {
    use RadioMode::*;
    let s = SavedState::default();
    assert_eq!((BIT_STREAM_FAVORITES_ONLY, BIT_GAME_FAVORITES_ONLY, BIT_MUSIC_SHUFFLE), (1, 2, 4));
    let s = s.cycle_favorites_button(Stream);
    assert_eq!(s.0, 1);
    assert!(s.favorites_only(Stream) && !s.favorites_only(GameRadio));
    let s = s.cycle_favorites_button(GameRadio).toggle_shuffle();
    assert_eq!(s.to_text(), "7");
    assert!(s.shuffle());
    let s = s.cycle_favorites_button(Stream);
    assert_eq!(s.0, 6);
    assert_eq!(s.cycle_favorites_button(Music), s);
    assert_eq!(SavedState::from_text(" 5 "), SavedState(5));
    assert_eq!(SavedState::from_text("x"), SavedState(0));
    assert_eq!(s.with(4, false).0, 2);
    assert_eq!(favorites_label(true), "Cycling only favorites");
    assert_eq!(favorites_label(false), "Cycling all");
}

#[test]
fn s5_3_volume_rate_and_clamp() {
    let v = volume_step(0.5, 1, 1.0);
    assert!((v - 0.83).abs() < 1e-6);
    assert_eq!(volume_step(0.9, 1, 1.0), 1.0);
    assert_eq!(volume_step(0.1, -1, 1.0), 0.0);
    // 0 to 1 takes 1/0.33 s = 3.03 s
    let mut v = 0.0;
    let mut frames = 0;
    while v < 1.0 {
        v = volume_step(v, 1, 1.0 / 60.0);
        frames += 1;
    }
    let secs = frames as f32 / 60.0;
    assert!((secs - 3.03).abs() < 0.05, "{secs}");
    assert_eq!(volume_text(0.5), "0.5");
}

#[test]
fn s5_5_toggle_next_prev_clear_mute() {
    assert_eq!(clear_mute(1), 0);
    assert_eq!(clear_mute(0), 0);
    assert_eq!(toggle_action(false), ToggleAction::Start);
    assert_eq!(toggle_action(true), ToggleAction::Pause);
    assert!(needs_list_load(RadioMode::Music, 0));
    assert!(needs_list_load(RadioMode::Stream, 0));
    assert!(!needs_list_load(RadioMode::GameRadio, 0));
    assert!(!needs_list_load(RadioMode::Stream, 2));
    assert_eq!(KEY_ORDER[0], RadioKey::OpenScreen);
    assert_eq!(KEY_ORDER[4], RadioKey::Volume);
    assert_eq!(DEFAULT_KEYS[0], ("radio", "R"));
    assert_eq!(DEFAULT_KEYS[1], ("radionext", "PageDown"));
    assert_eq!(DEFAULT_KEYS[2], ("radioprev", "PageUp"));
}

fn it(f: bool, s: bool) -> Item {
    Item { favorite: f, stream_safe: s }
}

#[test]
fn s5_7_step_stations() {
    let items = [it(false, true), it(true, false), it(false, true), it(true, true)];
    assert_eq!(step_station(&items, Some(3), true, false, false), Some(0));
    assert_eq!(step_station(&items, Some(0), false, false, false), Some(3));
    assert_eq!(step_station(&items, Some(0), true, true, false), Some(1));
    assert_eq!(step_station(&items, Some(1), true, true, false), Some(3));
    assert_eq!(step_station(&items, Some(1), false, true, false), Some(3));
    assert_eq!(step_station(&items, Some(0), true, false, true), Some(2));
    assert_eq!(step_station(&items, Some(0), true, true, true), Some(3));
    assert_eq!(step_station(&items, None, true, true, false), Some(1));
    assert_eq!(step_station(&items, None, true, false, false), Some(0));
    assert_eq!(step_station(&[it(false, true)], Some(0), true, true, false), None);
    assert_eq!(step_station(&[], None, true, false, false), None);
}

#[test]
fn s3_3_first_index_and_music_step() {
    assert_eq!(first_index(Some(2), 5), Some(2));
    assert_eq!(first_index(Some(5), 5), Some(0));
    assert_eq!(first_index(None, 5), Some(0));
    assert_eq!(first_index(None, 0), None);
    assert_eq!(step_music(2, 3, true), Some(0));
    assert_eq!(step_music(0, 3, false), Some(2));
    assert_eq!(step_music(0, 0, true), None);
}

#[test]
fn s3_3_shuffle_is_permutation() {
    let o = shuffle_order(50, 7);
    let mut s = o.clone();
    s.sort();
    assert_eq!(s, (0..50).collect::<Vec<_>>());
    assert_ne!(o, (0..50).collect::<Vec<_>>());
    assert_ne!(shuffle_order(50, 8), o);
    assert_eq!(music_order(4, false, 1), vec![0, 1, 2, 3]);
    assert_eq!(music_order(0, true, 1), Vec::<usize>::new());
}

#[test]
fn s3_4_live_streams_parse() {
    let t = "live_stream_def : .live_streams {\n\
# stream_data[]: \"URL of mp3 live stream|Radio name|Genre|Language|Bitrate\"\n\
 stream_data[]: \"http://a.example/x.mp3|Alpha|Rock|English|128\"\n\
 stream_data[]: \"mms://b.example/y|Bad|Pop|EN|64\"\n\
 stream_data[]: \"http://c.example/z|Gamma|Jazz\"\n\
 stream_data[]: \"|NoUrl|x|y|1\"\n\
}\n";
    let v = parse_live_streams(t);
    assert_eq!(v.len(), 2);
    assert_eq!(
        v[0],
        LiveStream { url: "http://a.example/x.mp3".into(), name: "Alpha".into(), genre: "Rock".into(), language: "English".into(), bitrate: 128 }
    );
    assert_eq!(v[1].name, "Gamma");
    assert_eq!(v[1].bitrate, 0);
    assert!(parse_live_streams("live_stream_def : .live_streams {\n}\n").is_empty());
}

#[test]
fn s3_6_game_radio_units() {
    let st = "SiiNunit\n{\noffline_radio_station : station_a {\n genre: \"Rock\"\n language: \"en\"\n stream_safe: true\n recently_played_history_size_fraction: 0.5\n min_num_tracks_between_same_artist: 3\n music_crossfade_duration_ms: 2000\n miniplayer_img: \"/m/a.dds\"\n miniplayer_title_pml: \"<b>A</b>\"\n}\noffline_radio_station : station_b {\n genre: \"Pop\"\n stream_safe: false\n}\n}\n";
    let s = parse_stations(st);
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].id, "station_a");
    assert!(s[0].stream_safe && !s[1].stream_safe);
    assert_eq!((s[0].history_fraction, s[0].min_tracks_between_same_artist, s[0].crossfade_ms), (0.5, 3, 2000));
    assert_eq!(s[0].miniplayer_title_pml, "<b>A</b>");
    assert!(find_station(&s, "station_b").is_some());
    assert!(find_station(&s, "nope").is_none());

    let tr = "SiiNunit\n{\noffline_radio_track : t1 {\n artist: \"X\"\n cover_img: \"/c.dds\"\n ufs_path: \"/offline_radio/a/1.ogg\"\n}\noffline_radio_track : t2 {\n artist: \"Y\"\n}\n}\n";
    let t = parse_tracks(tr);
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].artist, "X");
    assert_eq!(t[0].ufs_path, "/offline_radio/a/1.ogg");
    assert!(parse_tracks("SiiNunit\n{\n}\n").is_empty());
}

/// In-memory tree for the music scan.
#[derive(Default)]
struct MemFs {
    dirs: BTreeMap<PathBuf, Vec<Entry>>,
    files: BTreeMap<PathBuf, Vec<u8>>,
}
impl MemFs {
    fn dir(&mut self, p: &str) {
        self.dirs.entry(PathBuf::from(p)).or_default();
        if let Some(par) = Path::new(p).parent() {
            if par != Path::new("") {
                if !self.dirs.contains_key(par) {
                    self.dir(&par.to_string_lossy().into_owned());
                }
                let name = Path::new(p).file_name().unwrap().to_string_lossy().into_owned();
                let v = self.dirs.get_mut(par).unwrap();
                if !v.iter().any(|e| e.name == name) {
                    v.push(Entry { name, is_dir: true });
                }
            }
        }
    }
    fn file(&mut self, p: &str, data: Vec<u8>) {
        let pp = Path::new(p);
        let par = pp.parent().unwrap().to_string_lossy().into_owned();
        self.dir(&par);
        let name = pp.file_name().unwrap().to_string_lossy().into_owned();
        self.dirs.get_mut(pp.parent().unwrap()).unwrap().push(Entry { name, is_dir: false });
        self.files.insert(pp.to_path_buf(), data);
    }
}
impl Fs for MemFs {
    fn list(&self, d: &Path) -> Vec<Entry> {
        let mut v = self.dirs.get(d).cloned().unwrap_or_default();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
    fn is_dir(&self, p: &Path) -> bool {
        self.dirs.contains_key(p)
    }
    fn read(&self, p: &Path) -> Option<Vec<u8>> {
        self.files.get(p).cloned()
    }
}

/// Minimal shortcut: header, no ID list, LinkInfo with LocalBasePath.
fn make_lnk(target: &str) -> Vec<u8> {
    let mut b = vec![0u8; 0x4C];
    b[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
    b[0x14..0x18].copy_from_slice(&2u32.to_le_bytes());
    let base_off = 28u32;
    let size = base_off as usize + target.len() + 1 + 1;
    let mut info = vec![0u8; size];
    info[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    info[4..8].copy_from_slice(&28u32.to_le_bytes());
    info[8..12].copy_from_slice(&1u32.to_le_bytes());
    info[16..20].copy_from_slice(&base_off.to_le_bytes());
    info[base_off as usize..base_off as usize + target.len()].copy_from_slice(target.as_bytes());
    b.extend(info);
    b
}

#[test]
fn s3_2_lnk_target() {
    assert_eq!(parse_lnk_target(&make_lnk("D:/songs/a.mp3")).as_deref(), Some("D:/songs/a.mp3"));
    assert_eq!(parse_lnk_target(b"junk"), None);
}

#[test]
fn s3_2_music_scan_exts_lnk_recursion() {
    let mut fs = MemFs::default();
    fs.dir("h/music");
    fs.file("h/music/a.OGG", vec![]);
    fs.file("h/music/b.mp3", vec![]);
    fs.file("h/music/c.wav", vec![]);
    fs.file("h/music/sub/d.mp3", vec![]);
    fs.file("h/music/link_file.lnk", make_lnk("ext/e.mp3"));
    fs.file("h/music/link_dir.lnk", make_lnk("ext/folder"));
    fs.file("h/music/link_bad.lnk", make_lnk("ext/x.txt"));
    fs.file("h/music/broken.lnk", b"nope".to_vec());
    fs.file("ext/folder/f.ogg", vec![]);
    fs.file("ext/folder/g.txt", vec![]);
    let exts = parse_exts(DEFAULT_STREAM_EXTS);
    assert_eq!(exts, vec![".ogg", ".mp3"]);
    let mut got: Vec<String> = scan_music(&fs, Path::new("h/music"), &exts)
        .iter()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();
    got.sort();
    assert_eq!(got, ["ext/e.mp3", "ext/folder/f.ogg", "h/music/a.OGG", "h/music/b.mp3", "h/music/sub/d.mp3"]);
}

#[test]
fn s3_2_link_loop_ends() {
    let mut fs = MemFs::default();
    fs.dir("m");
    fs.file("m/loop.lnk", make_lnk("m"));
    assert!(scan_music(&fs, Path::new("m"), &parse_exts(".ogg")).is_empty());
}

#[test]
fn s3_1_paths() {
    let h = Path::new("home");
    assert_eq!(music_dir(h), Path::new("home").join("music"));
    assert_eq!(live_streams_path(h), Path::new("home").join("live_streams.sii"));
    assert_eq!(offline_radio_saved_path(h), Path::new("home").join("offline_radio.sii"));
}

#[test]
fn open_rules_are_stubs() {
    // O1..O4, O7: current behavior kept (spec section 10).
    assert!(!open::pauses_in_menu(RadioMode::Music));
    assert_eq!(open::favorites_storage_path(), None);
    assert!(open::parse_online_reply("x").is_empty());
    assert_eq!(open::pick_track(0), None);
    assert_eq!(open::crossfade_gain(0.5, 2000), 1.0);
    assert_eq!(open::hidden_control_in_mode3(), None);
}

#[test]
fn s5_7_music_wrap_shuffle_off() {
    let mut c = MusicCursor::load(3, false, 1);
    assert_eq!(c.current(), MusicStep::Play(0));
    assert_eq!(c.step(false, false, 1), MusicStep::Play(2)); // before first -> last
    assert_eq!(c.step(true, false, 1), MusicStep::Play(0)); // past last -> first
    assert_eq!(c.step(true, false, 1), MusicStep::Play(1));
    assert_eq!(c.track_ended(false, 1), MusicStep::Play(2));
    assert_eq!(c.track_ended(false, 1), MusicStep::Play(0));
}

#[test]
fn s5_7_music_empty_folder_stops() {
    let mut c = MusicCursor::load(0, false, 1);
    assert_eq!(c.current(), MusicStep::Stop);
    assert_eq!(c.step(true, false, 1), MusicStep::Stop);
    assert_eq!(c.track_ended(true, 1), MusicStep::Stop);
    assert_eq!(c.step(false, true, 1), MusicStep::Stop);
}

#[test]
fn s5_7_streams_wrap_both_ends() {
    let items = [it(true, true), it(false, true), it(true, false)];
    assert_eq!(step_station(&items, Some(2), true, false, false), Some(0));
    assert_eq!(step_station(&items, Some(0), false, false, false), Some(2));
    // track end of a station is not a step; favorites-only wraps over non-favorites
    assert_eq!(step_station(&items, Some(2), true, true, false), Some(0));
    assert_eq!(step_station(&items, Some(0), false, true, true), Some(0));
}

fn shuffled(n: usize, pos: usize, walk_start: i32) -> MusicCursor {
    let mut c = MusicCursor::load(n, true, 5);
    c.pos = pos;
    c.walk_start = walk_start;
    c
}

#[test]
fn s5_7_shuffle_walk_start_after_load_is_zero() {
    let c = MusicCursor::load(6, true, 5);
    assert_eq!((c.pos, c.walk_start), (0, 0));
}

#[test]
fn s5_7_shuffle_prev_at_zero_wraps_without_rebuild() {
    let mut c = shuffled(6, 0, 2);
    let before = c.order.clone();
    assert_eq!(c.step(false, true, 77), MusicStep::Play(before[5]));
    assert_eq!((c.pos, c.walk_start, &c.order), (5, 2, &before));
}

#[test]
fn s5_7_shuffle_prev_at_zero_rebuilds_when_walk_start_is_last() {
    let mut c = shuffled(6, 0, 5);
    let before = c.order.clone();
    let r = c.step(false, true, 77);
    assert_eq!((c.pos, c.walk_start), (0, 0));
    assert_ne!(c.order, before);
    assert_eq!(r, MusicStep::Play(c.order[0]));
}

#[test]
fn s5_7_shuffle_next_wraps_and_rebuilds_only_at_walk_start_zero() {
    let mut c = shuffled(6, 5, 3);
    let before = c.order.clone();
    assert_eq!(c.step(true, true, 77), MusicStep::Play(before[0]));
    assert_eq!((c.pos, c.walk_start, &c.order), (0, 3, &before)); // wrapped, no rebuild
    let mut c = shuffled(6, 5, 0);
    c.step(true, true, 77);
    assert_eq!((c.pos, c.walk_start), (0, 0));
    assert_ne!(c.order, before); // rebuilt
}

#[test]
fn s5_7_shuffle_toggle_sets_walk_start() {
    let mut c = MusicCursor::load(6, false, 1);
    c.shuffle_on(6, Some(3), 9);
    assert_eq!(c.order[c.walk_start as usize], 3);
    assert_eq!(c.pos as i32, c.walk_start);
    // playing track not in the order: walk_start -1, never rebuilds
    let mut c = MusicCursor::load(6, false, 1);
    c.shuffle_on(6, Some(40), 9);
    assert_eq!(c.walk_start, -1);
    let order = c.order.clone();
    for _ in 0..20 {
        c.step(true, true, 123);
    }
    assert_eq!(c.order, order);
    for _ in 0..20 {
        c.step(false, true, 123);
    }
    assert_eq!(c.order, order);
}
