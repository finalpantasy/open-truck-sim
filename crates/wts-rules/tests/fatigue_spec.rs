//! One test per rules-complete.md fatigue and time rule (FAT-xx); the parity scanner credits at most two ids per test.
//! Every number is stated in section 4 of the spec (rules 3 to 20).

use wts_rules::fatigue_rules::*;

fn limits() -> Limits {
    // stock M 840 and S 600 (spec section 4, "stock def files"); the options are on
    Limits { m: 840, s: 600, fatigue_option: true, break_applies: true, car_mode: false }
}

#[test]
fn fat_06_parking_prompt() {
    // rules-complete.md FAT-06: Z above 1380 shows "park not allowed now" (spec rule 10); 1380 itself is allowed.
    assert_eq!(parking_prompt(1381, false), ParkingPrompt::NotAllowed);
    assert_ne!(parking_prompt(1380, false), ParkingPrompt::NotAllowed);
}

#[test]
fn fat_13_fade_screen_kind6() {
    // rules-complete.md FAT-13: kind 6 leaves F, Z, D, R unchanged (rules 5 and 20).
    let mut c = Counters { f: 500, z: 30, d: 300, r: 7 };
    fade_screen_kind6(&mut c, &limits(), 90);
    assert_eq!(c, Counters { f: 500, z: 30, d: 300, r: 7 });
}

#[test]
fn fat_14_fade_screen_kind6_frame() {
    // rules-complete.md FAT-14: the kind 6 pass of the frame leaves the counters unchanged for any minutes (rule 20).
    let mut c = Counters { f: 1, z: 2, d: 3, r: 4 };
    fade_screen_kind6(&mut c, &limits(), 0);
    fade_screen_kind6(&mut c, &limits(), 1440);
    assert_eq!(c, Counters { f: 1, z: 2, d: 3, r: 4 });
}

#[test]
fn fat_15_special_job_rest() {
    // rules-complete.md FAT-15: F = 0, D = 0, then S minutes of kind 1 (R + S < S is false, so D = 0 and R = 0; rule 3).
    let mut c = Counters { f: 500, z: 30, d: 300, r: 7 };
    special_rest(&mut c, &limits());
    assert_eq!(c, Counters { f: 0, z: 30, d: 0, r: 0 });
}

#[test]
fn fat_17_portal_prompt() {
    // rules-complete.md FAT-17: engine running shows stop_engine, otherwise portal_transport; an override text wins.
    assert_eq!(portal_prompt(true, None), "stop_engine");
    assert_eq!(portal_prompt(false, None), "portal_transport");
    assert_eq!(portal_prompt(true, Some("custom")), "custom");
}

#[test]
fn fat_18_oversize_start() {
    // rules-complete.md FAT-18: 240 minutes of kind 5 (counters unchanged), then F = 0 and D = 0.
    let mut c = Counters { f: 500, z: 30, d: 300, r: 7 };
    let (_, minutes) = oversize_start(&mut c, &limits(), true);
    assert_eq!(minutes, 240);
    assert_eq!(c, Counters { f: 0, z: 30, d: 0, r: 7 });
}

#[test]
fn fat_19_set_time_pass() {
    // rules-complete.md FAT-19: g_set_time passes kind 3: F += m, and with the break option on D += m and R = 0 (rule 6).
    let mut c = Counters { f: 100, z: 0, d: 50, r: 9 };
    set_time_pass(&mut c, &limits(), 30);
    assert_eq!(c, Counters { f: 130, z: 0, d: 80, r: 0 });
}

#[test]
fn fat_39_replay_time_set() {
    // rules-complete.md FAT-39: the replay time set is the same kind 3 pass (rule 12).
    let mut c = Counters { f: 10, z: 0, d: 0, r: 0 };
    set_time_pass(&mut c, &limits(), 5);
    assert_eq!(c, Counters { f: 15, z: 0, d: 5, r: 0 });
}

#[test]
fn fat_25_adviser_break_readout() {
    // rules-complete.md FAT-25: max(0, M - D) as hours and minutes (rule 13).
    assert_eq!(adviser_break_readout(840, 100), (12, 20));
    assert_eq!(adviser_break_readout(840, 900), (0, 0));
}

#[test]
fn fat_27_rest_stop_getter() {
    // rules-complete.md FAT-27: rest.stop = M - F.
    assert_eq!(rest_stop(840, 100), 740);
    assert_eq!(rest_stop(840, 900), -60);
}

#[test]
fn fat_28_mandatory_break_getter() {
    // rules-complete.md FAT-28: mandatory.break = M - D, signed.
    assert_eq!(mandatory_break(840, 100), 740);
    assert_eq!(mandatory_break(840, 900), -60);
}

#[test]
fn fat_31_break_applies() {
    // rules-complete.md FAT-31: g_mandatory_break != 0, false in bus mode with a bus job and never in car mode (rule 7).
    assert_eq!(options(1, 1, false, false).1, true);
    assert_eq!(options(1, 0, false, false).1, false);
    assert_eq!(options(1, 1, true, false).1, false);
    assert_eq!(options(1, 1, false, true).1, false);
}

#[test]
fn fat_32_player_mode() {
    // rules-complete.md FAT-32: the token table is truck 0, bus 1, car 2, none 3; the getter returns 0 for none (rule 7).
    assert_eq!([player_mode(0), player_mode(1), player_mode(2), player_mode(3)], [0, 1, 2, 0]);
}

#[test]
fn fat_40_economy_data_defaults() {
    // rules-complete.md FAT-40: the compiled defaults are M = 660 and S = 540.
    assert_eq!((COMPILED_M, COMPILED_S), (660, 540));
}

#[test]
fn fat_42_initial_timers() {
    // rules-complete.md FAT-42: tired timer 0, dozing timer 60.0, break message timer 0 (rule 9).
    assert_eq!(INITIAL_TIMERS, (0.0, 60.0, 0.0));
}

#[test]
fn fat_48_time_skip_input() {
    // rules-complete.md FAT-48: a key step changes the minutes by 60, capped at the maximum, floor 60 (rules 11 and 21).
    assert_eq!(time_skip_step(600, true, 720), 660);
    assert_eq!(time_skip_step(720, true, 720), 720);
    assert_eq!(time_skip_step(120, false, 720), 60);
    assert_eq!(time_skip_step(60, false, 720), 60);
}

#[test]
fn fat_49_time_skip_bar_value() {
    // rules-complete.md FAT-49: bar t = a + b with a = clamp(1 - F/M, 0, 1), b = clamp(minutes/S, 0, 1 - a) (rule 11).
    let t = |f, minutes| time_skip_text(f, 840, minutes, 600).0;
    assert!((t(840, 60) - 0.1).abs() < 1e-6);
    assert!((t(420, 120) - 0.7).abs() < 1e-6);
    assert!((t(420, 600) - 1.0).abs() < 1e-6, "b is capped at 1 - a");
    assert!((t(0, 60) - 1.0).abs() < 1e-6);
}

#[test]
fn fat_50_time_skip_texts() {
    // rules-complete.md FAT-50: t < 0.3 time_skip_rest_tired, 0.3 <= t < 0.99 time_skip_rest_ok, t >= 0.99 time_skip_rest_full.
    let text = |f, minutes| time_skip_text(f, 840, minutes, 600).1;
    assert_eq!(text(840, 174), "time_skip_rest_tired");
    assert_eq!(text(840, 186), "time_skip_rest_ok");
    assert_eq!(text(420, 120), "time_skip_rest_ok");
    assert_eq!(text(420, 300), "time_skip_rest_full");
}

#[test]
fn fat_54_dozing_overlay() {
    // rules-complete.md FAT-54: the overlay is /ui/dozing.sii and the posted message is @@dozing@@ (rule 9).
    assert_eq!((DOZING_UI, DOZING_MESSAGE), ("/ui/dozing.sii", "@@dozing@@"));
}

#[test]
fn fat_55_effects_refresh() {
    // rules-complete.md FAT-55: only when minutes < 2, the engine is not electric, a player vehicle exists and the mode is not 3.
    assert!(effects_refresh(1, false, true, 0));
    assert!(!effects_refresh(2, false, true, 0));
    assert!(!effects_refresh(1, true, true, 0));
    assert!(!effects_refresh(1, false, false, 0));
    assert!(!effects_refresh(1, false, true, 3));
}

#[test]
fn fat_23_mp_connected_test() {
    // rules-complete.md FAT-23 (RUN RQ-1211-RT4): session exists, type byte 8 or 9, sub-object exists with state byte 5.
    assert!(mp_connected_test(Some((8, Some(5)))) && mp_connected_test(Some((9, Some(5)))));
    assert!(!mp_connected_test(None) && !mp_connected_test(Some((7, Some(5)))));
    assert!(!mp_connected_test(Some((8, None))) && !mp_connected_test(Some((8, Some(4)))));
}

#[test]
fn fat_24_hud_class_mask() {
    // rules-complete.md FAT-24 (RUN RQ-1211-RT4): truck bit 0, bus bit 1, car bit 2; empty list bit 0; no recognised token not
    // registered; player mask 1 << kind (0 to 2), 7 for kind 3; parameter 0 off, else on only if the HUD accepts it.
    assert_eq!(hud_action_mask(&["truck", "bus"]), Some(0b011));
    assert_eq!(hud_action_mask(&["car"]), Some(0b100));
    assert_eq!(hud_action_mask(&[]), Some(1));
    assert_eq!(hud_action_mask(&["boat"]), None);
    assert_eq!((hud_player_mask(0), hud_player_mask(1), hud_player_mask(2), hud_player_mask(3)), (1, 2, 4, 7));
    assert_eq!(hud_activate(0, 0b100, 2, false), Some(false));
    assert_eq!(hud_activate(3, 0b100, 2, true), Some(true));
    assert_eq!(hud_activate(3, 0b100, 2, false), None);
    assert_eq!(hud_activate(3, 0b100, 0, true), None);
    assert_eq!(hud_activate(3, 0b001, 3, true), Some(true));
}
