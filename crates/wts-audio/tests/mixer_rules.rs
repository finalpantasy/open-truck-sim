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
