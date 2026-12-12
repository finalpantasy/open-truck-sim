use wts_audio::mixer_bus::*;

fn mixed() -> BusMixer {
    let mut m = BusMixer::default();
    m.apply(&MixerCvars::default(), true);
    m
}
fn run(m: &mut BusMixer, secs: f32) {
    for _ in 0..(secs * 100.0) as u32 {
        m.tick(0.01);
    }
}

#[test]
fn mx_t_19_records() {
    assert_eq!(RECORDS.len(), 19);
    let mut bus: Vec<u32> = RECORDS.iter().map(|r| r.bus).collect();
    bus.sort();
    bus.dedup();
    assert_eq!(bus.len(), 19);
    assert_eq!(RECORDS[0].bus, 0);
    assert_eq!(RECORDS[17].bus, BUS_UI_MUSIC);
    assert_eq!(RECORDS[18].bus, BUS_INTRO);
    assert_eq!(RECORDS[11].bus, BUS_RADIO);
    assert_eq!(RECORDS[9].bus, 8);
    assert_eq!(RECORDS[10].bus, 5);
    assert_eq!(RECORDS[15].bus, 19);
}

// sound-complete 2: bus volumes multiply (category x master).
#[test]
fn mx_1_linear_gain_product() {
    assert!((fader_gain(0.5, 0.8, 0.25) - 0.1).abs() < 1e-7);
    let mut m = mixed();
    let mut c = MixerCvars::default();
    c.volume[0] = 0.5;
    c.volume[1] = 0.25;
    m.apply(&c, false);
    assert!((m.gain(10, 0.8) - 0.1).abs() < 1e-7);
}

#[test]
fn mx_2_floor() {
    assert_eq!(floor_volume(0.0), 0.001);
    assert_eq!(floor_volume(-1.0), 0.001);
    assert_eq!(floor_volume(0.001), 0.001);
    assert_eq!(floor_volume(0.7), 0.7);
    assert_eq!(fader_gain(0.0, 1.0, 0.0), 0.001 * 0.001);
    let mut b = BusState::default();
    b.set_volume(0.0);
    assert_eq!(b.fader(), 0.001);
}

#[test]
fn mx_3_mute_keeps_volume() {
    let mut b = BusState::default();
    b.set_volume(0.6);
    b.mute_bit(BIT_USER, true, FADE_USER);
    for _ in 0..60 {
        b.tick(0.01);
    }
    assert!(b.bus_muted());
    assert_eq!(b.output(), 0.0);
    assert_eq!(b.stored(), 0.6);
    b.mute_bit(BIT_USER, false, FADE_USER);
    assert!(!b.bus_muted());
    for _ in 0..60 {
        b.tick(0.01);
    }
    assert_eq!(b.fader(), 0.6);
}

#[test]
fn mx_4_fade_law() {
    let mut b = BusState::default();
    b.mute_bit(BIT_USER, true, FADE_USER);
    b.tick(0.25);
    assert!((b.fader() - 0.5).abs() < 1e-6, "{}", b.fader());
    assert!(!b.bus_muted());
    b.tick(0.3);
    assert_eq!(b.fader(), 0.0);
    assert!(b.bus_muted());
    // instant under 0.02
    let mut b = BusState::default();
    b.mute_bit(BIT_USER, true, 0.01);
    assert!(b.bus_muted() && b.fader() == 0.0 && !b.fading());
    b.mute_bit(BIT_USER, false, 0.01);
    assert!(!b.bus_muted() && b.fader() == 1.0);
    // unmute skip under 0.05
    let mut b = BusState::default();
    b.set_volume(0.03);
    b.mute_bit(BIT_USER, true, 0.0);
    b.mute_bit(BIT_USER, false, FADE_USER);
    assert!(!b.fading());
    assert_eq!(b.fader(), 0.03);
    // fade up is gradual for a larger volume
    let mut b = BusState::default();
    b.set_volume(0.8);
    b.mute_bit(BIT_USER, true, 0.0);
    b.mute_bit(BIT_USER, false, FADE_USER);
    b.tick(0.25);
    assert!((b.fader() - 0.4).abs() < 1e-6);
}

// sound-complete SC-15
#[test]
fn mx_4_fade_times() {
    assert_eq!((FADE_USER, FADE_SCENE, FADE_FOCUS), (0.5, 1.0, 1.5));
    let mut m = mixed();
    m.set_focus(false, 1);
    m.tick(1.4);
    assert!(!m.buses[0].bus_muted());
    m.tick(0.2);
    assert!(m.buses[0].bus_muted());
}

// sound-complete 2, SC-10: mute masks for cab and window buses.
#[test]
fn mx_5_mask_bits() {
    assert_eq!((BIT_USER, BIT_SCENE, BIT_WINDOW, BIT_FOCUS), (0x1, 0x10, 0x20, 0x100));
    let mut b = BusState::default();
    b.mute_bit(BIT_USER, true, 0.0);
    b.mute_bit(BIT_SCENE, true, 1.0);
    assert!(!b.fading(), "second bit changes only the mask");
    assert_eq!(b.mask(), 0x11);
    b.mute_bit(BIT_USER, false, 1.0);
    assert!(b.bus_muted() && !b.fading());
    b.mute_bit(BIT_SCENE, false, 1.0);
    assert!(!b.bus_muted() && b.fading());
}

#[test]
fn mx_6_volume_stored_while_muted_or_fading() {
    let mut b = BusState::default();
    b.mute_bit(BIT_USER, true, 0.0);
    b.set_volume(0.4);
    assert_eq!(b.fader(), 0.0);
    assert_eq!(b.stored(), 0.4);
    b.mute_bit(BIT_USER, false, 0.0);
    assert_eq!(b.fader(), 0.4);
    let mut b = BusState::default();
    b.mute_bit(BIT_USER, true, 1.0);
    b.tick(0.5);
    let f = b.fader();
    b.set_volume(0.9);
    assert_eq!(b.fader(), f);
    // idle: written at once
    let mut b = BusState::default();
    b.set_volume(0.2);
    assert_eq!(b.fader(), 0.2);
}

#[test]
fn mx_7_dirty_pass_and_forced() {
    let mut m = BusMixer::default();
    let mut c = MixerCvars::default();
    c.volume[3] = 0.3;
    c.mute[4] = true;
    m.apply(&c, true);
    assert_eq!(m.buses[3].fader(), 0.3);
    assert!(m.buses[4].bus_muted(), "forced pass mutes with fade 0");
    c.mute[5] = true;
    m.apply(&c, false);
    assert!(m.buses[5].fading() && !m.buses[5].bus_muted(), "later mute fades 0.5 s");
    assert!(is_default(0.503, 0.5, false) && !is_default(0.51, 0.5, false) && !is_default(0.5, 0.5, true));
}

#[test]
fn mx_8_focus_mute() {
    let mut m = mixed();
    m.set_focus(false, 0);
    assert_eq!(m.buses[0].mask(), 0, "play in background: nothing");
    m.set_focus(false, 1);
    assert_eq!(m.buses[0].mask(), BIT_FOCUS);
    run(&mut m, 1.6);
    assert_eq!(m.gain(10, 1.0), 0.0);
    m.set_focus(true, 1);
    run(&mut m, 1.6);
    assert_eq!(m.buses[0].mask(), 0);
    assert_eq!(m.buses[0].fader(), 1.0);
}

#[test]
fn mx_9_scene_lists() {
    assert_eq!(SCENE_WORLD_BUSES.len(), 11);
    assert_eq!(SCENE_MENU_BUSES, [21]);
    let mut m = mixed();
    m.set_scene(1);
    m.set_scene(2);
    run(&mut m, 1.1);
    for b in SCENE_WORLD_BUSES {
        assert_eq!(m.bus(b).unwrap().mask(), BIT_SCENE, "bus {b}");
        assert!(m.bus(b).unwrap().bus_muted());
    }
    assert_eq!(m.bus(21).unwrap().mask(), 0);
    for b in [20u32, 22, 23, 24, 25, 26, 0] {
        assert_eq!(m.bus(b).unwrap().mask(), 0, "bus {b} untouched");
    }
    m.set_scene(1);
    run(&mut m, 1.1);
    for b in SCENE_WORLD_BUSES {
        assert_eq!(m.bus(b).unwrap().mask(), 0);
    }
    assert_eq!(m.bus(21).unwrap().mask(), BIT_SCENE);
}

#[test]
fn mx_10_no_pause_ducking() {
    // The mixer API has no pause entry: a tick with no bit changes leaves every bus untouched.
    let mut m = mixed();
    m.tick(5.0);
    assert!(m.buses.iter().all(|b| b.mask() == 0 && b.fader() == 1.0));
}

#[test]
fn mx_12_driver_choice() {
    let g = |c: char| c.to_string().repeat(38);
    let d = |c: char, n: &str, i: u32| Driver { guid: g(c), name: n.into(), index: i };
    let drivers = vec![d('a', "Speakers", 0), d('b', "Headset", 1), d('c', "HDMI", 2)];
    assert_eq!(choose_driver("", &drivers), 0);
    assert_eq!(choose_driver("short", &drivers), 0);
    assert_eq!(choose_driver(&format!("{}|2|HDMI", g('c')), &drivers), 2);
    // guid wins even when index and name moved
    assert_eq!(choose_driver(&format!("{}|0|Other", g('b')), &drivers), 1);
    // no guid match: name + index = 11 > 2
    assert_eq!(choose_driver(&format!("{}|2|HDMI", g('z')), &drivers), 2);
    // only index matches: score 1, not above 2 -> default 0
    assert_eq!(choose_driver(&format!("{}|1|Nope", g('z')), &drivers), 0);
    // tie keeps the first
    let tie = vec![d('a', "X", 5), d('a', "X", 6)];
    assert_eq!(choose_driver(&format!("{}|9|X", g('a')), &tie), 5);
}

#[test]
fn mx_13_reverb_bypass() {
    let mut m = BusMixer::default();
    let mut c = MixerCvars::default();
    m.apply(&c, true);
    assert_eq!(m.reverb, ReverbBypass { cabin: false, world: false });
    c.reverb_cabin = 0;
    m.apply(&c, false);
    assert_eq!(m.reverb, ReverbBypass { cabin: true, world: false });
    assert_eq!(m.reverb_writes, 1);
    m.apply(&c, false);
    assert_eq!(m.reverb_writes, 0, "written only on change");
    c.reverb_world = 0;
    m.apply(&c, false);
    assert!(m.reverb.world);
}

#[test]
fn mx_15_aero_gate() {
    assert!(!aero_runs(2.99, 1, 1, true));
    assert!(aero_runs(3.0, 1, 0, false));
    assert!(!aero_runs(10.0, 0, 1, false));
    assert!(aero_runs(10.0, 0, 1, true));
    assert!(!aero_runs(10.0, 0, 0, true));
    for w in [0, 1] {
        for interior in [false, true] {
            for no_cab in [false, true] {
                let want = if w == 0 || !interior { 0.0 } else if no_cab { 2.0 } else { 0.7 };
                assert_eq!(aero_wnd(w, interior, no_cab, 0.7), want, "w={w} interior={interior} no_cab={no_cab}");
            }
        }
    }
    assert_eq!(aero_wnd(0, true, true, 0.7), 0.0);
}

#[test]
fn mx_16_row_306() {
    assert_eq!(row_306(0, 0), (false, false));
    assert_eq!(row_306(0, 1), (true, true));
    assert_eq!(row_306(1, 0), (true, false));
}

#[test]
fn radio_screen_buttons() {
    assert!((radio_volume_step(0.5, 0.1, true, false) - 0.545).abs() < 1e-6);
    assert_eq!(radio_volume_step(0.99, 1.0, true, false), 1.0);
    assert_eq!(radio_volume_step(0.1, 1.0, false, true), 0.0);
}

#[test]
fn mx_t_full_cvar_to_bus_table() {
    // (volume cvar, mute cvar, bus, path) for all 19 records, gap6-mix [code].
    let want: [(&str, &str, u32, &str); 19] = [
        ("s_master_volume", "s_master_mute", 0, "bus:/"),
        ("s_truck_engine_volume", "s_truck_engine_mute", 10, "outside/exterior/truck_engine"),
        ("s_truck_exhaust_volume", "s_truck_exhaust_mute", 11, "outside/exterior/truck_exhaust"),
        ("s_truck_turbo_volume", "s_truck_turbo_mute", 12, "outside/exterior/truck_turbo"),
        ("s_truck_effects_volume", "s_truck_effects_mute", 13, "outside/exterior/truck_effects"),
        ("s_truck_noise_volume", "s_truck_noise_mute", 14, "outside/exterior/truck_noise"),
        ("s_trailer_volume", "s_trailer_mute", 15, "outside/exterior/trailer"),
        ("s_traffic_volume", "s_traffic_mute", 16, "outside/exterior/traffic"),
        ("s_world_volume", "s_world_mute", 17, "outside/exterior/world"),
        ("s_ambient_volume", "s_ambient_mute", 8, "outside/unprocessed/ambient"),
        ("s_interior_volume", "s_interior_mute", 5, "cabin/interior"),
        ("s_radio_volume", "s_radio_mute", 26, "bus:/radio"),
        ("s_navigation_volume", "s_navigation_mute", 22, "game/navigation"),
        ("s_voiceover_volume", "s_voiceover_mute", 23, "game/voiceover/speaker"),
        ("s_cbeffects_volume", "s_cbeffects_mute", 24, "game/voiceover/effects"),
        ("s_music_volume", "s_music_mute", 19, "game/music"),
        ("s_ui_volume", "s_ui_mute", 20, "game/ui"),
        ("s_ui_music_volume", "s_ui_music_mute", 21, "game/ui_music"),
        ("s_intro_music_volume", "s_intro_music_mute", 25, "game/intro"),
    ];
    for (i, w) in want.iter().enumerate() {
        let r = RECORDS[i];
        assert_eq!((r.volume_cvar, r.mute_cvar, r.bus, r.path), *w, "record {i}");
        assert_eq!(BUS_PATHS[r.bus as usize].trim_start_matches("bus:/"), r.path.trim_start_matches("bus:/"), "path map {i}");
        assert_eq!(record_of_bus(r.bus), Some(i));
    }
    assert_eq!(BUS_PATHS.len(), 27);
    assert_eq!(BUS_PATHS[18], "game");
    assert_eq!(BUS_PATHS[23], "game/voiceover/speaker");
}

#[test]
fn mx_11_master_zero_only_two_screens() {
    assert!(!master_zero_wanted(ZeroScreen::Other), "loading screens never zero");
    assert!(master_zero_wanted(ZeroScreen::DemoPlayback { media_running: true }));
    assert!(!master_zero_wanted(ZeroScreen::DemoPlayback { media_running: false }));
    let ok = |mode, flag, check, wf| ZeroScreen::DrivingAcademy { child_running: true, mode, scenario_flag: flag, world_check: check, world_flags: wf };
    for mode in 0..10u8 {
        assert_eq!(master_zero_wanted(ok(mode, true, false, 0)), matches!(mode, 3 | 4 | 5 | 7), "mode {mode}");
    }
    assert!(!master_zero_wanted(ok(3, false, false, 0)));
    assert!(!master_zero_wanted(ok(3, true, true, 0)));
    assert!(!master_zero_wanted(ok(3, true, false, 0x1)));
    assert!(master_zero_wanted(ok(3, true, false, 0x400)), "only bits under 0x3ff count");
    assert!(!master_zero_wanted(ZeroScreen::DrivingAcademy { child_running: false, mode: 3, scenario_flag: true, world_check: false, world_flags: 0 }));
}

#[test]
fn mx_11_zero_saved_once_restored_not_persisted() {
    let mut z = MasterZero::default();
    assert_eq!(z.update(false, 0.6), None);
    assert_eq!(z.update(true, 0.6), Some(0.0));
    assert!(z.zeroed());
    assert_eq!(z.update(true, 0.0), None, "once only, the saved value is not overwritten by the zero");
    assert_eq!(z.persistable(0.0), 0.6);
    assert_eq!(z.update(false, 0.0), Some(0.6));
    assert!(!z.zeroed());
    assert_eq!(z.persistable(0.3), 0.3);
}

#[test]
fn mx_17_s_init_copied_on_store_and_applied_at_startup() {
    let d = SInit::default();
    assert_eq!((d.master_volume, d.ui_music_volume, d.intro_music_volume), (0.75, 0.5, 0.5));
    let mut c = MixerCvars::default();
    c.volume[0] = 0.2;
    c.mute[0] = true;
    c.volume[17] = 0.3;
    c.volume[18] = 0.4;
    c.mute[18] = true;
    let mut s = SInit::default();
    s.store_from_live(&c, 0.9); // a zeroed screen persists the saved 0.9, not the live 0
    assert_eq!((s.master_volume, s.master_mute, s.ui_music_volume, s.intro_music_volume, s.intro_music_mute), (0.9, true, 0.3, 0.4, true));
    let lines = s.config_lines();
    assert!(lines[0].contains("s_init_master_volume") && lines[5].contains("s_init_intro_music_mute"));
    let mut next = MixerCvars::default();
    s.apply_startup(&mut next);
    assert_eq!((next.volume[0], next.mute[0], next.volume[17], next.volume[18], next.mute[18]), (0.9, true, 0.3, 0.4, true));
    let mut m = BusMixer::default();
    s.apply_buses(&mut m);
    assert!((m.bus(BUS_UI_MUSIC).unwrap().stored() - 0.3).abs() < 1e-7);
    assert!((m.bus(0).unwrap().stored() - 0.9).abs() < 1e-7);
}

#[test]
fn mx_10_no_pause_counter_in_mixer() {
    for src in [include_str!("../src/mixer_bus.rs"), include_str!("../src/mixer.rs")] {
        assert!(!src.to_lowercase().contains("pause_counter"));
    }
}

#[test]
fn mx_15_no_cab_is_not_of_placement_flag() {
    assert!(no_cab_from_placement(false));
    assert!(!no_cab_from_placement(true));
    assert_eq!(aero_wnd(1, true, no_cab_from_placement(true), 0.7), 0.7);
    assert_eq!(aero_wnd(1, true, no_cab_from_placement(false), 0.7), 2.0);
}

/// MX-1 at the registration defaults: master 0.75 x category 0.5 (the factor the truck category buses carry).
#[test]
fn registration_fader_is_master_times_category() {
    assert!((registration_fader() - 0.375).abs() < 1e-7);
}

/// The faders read the player's own `s_*_volume` lines (later lines win), keep the registration defaults for missing ones and
/// honour the mute flags.
#[test]
fn faders_follow_the_profile_config() {
    use wts_audio::mixer_bus::Faders;
    assert_eq!(Faders::from_config(""), Faders::default());
    let f = Faders::from_config("uset s_master_volume \"1\"\nuset s_truck_engine_volume \"0.8\"\nuset s_truck_effects_mute \"1\"\n");
    assert!((f.engine - 0.8).abs() < 1e-6);
    assert!((f.exhaust - 0.5).abs() < 1e-6);
    assert_eq!(f.effects, 0.0);
    assert_eq!(Faders::from_config("uset s_master_mute \"1\"\n").engine, 0.0);
}
