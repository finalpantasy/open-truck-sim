//! Game-radio picker, timeline, pause (radio.md 3.8, 7.5, 9.1). Deterministic RNG; no game files.
use wts_audio::radio::game_radio::*;

fn seq(v: Vec<u32>) -> impl FnMut() -> u32 {
    let mut i = 0;
    move || {
        let r = v[i.min(v.len() - 1)];
        i += 1;
        r
    }
}
/// Random value whose candidate index for n tracks is `idx`.
fn r_for(n: usize, idx: usize) -> u32 {
    (((idx as u64) << 32) / n as u64 + 1) as u32
}

#[test]
fn s3_8_1_fraction_clamp() {
    assert_eq!(clamp_history_fraction(0, 0.5), 0.0);
    assert_eq!(clamp_history_fraction(10, -0.3), 0.0);
    assert_eq!(clamp_history_fraction(10, 2.0), 0.9);
    assert_eq!(clamp_history_fraction(10, 0.4), 0.4);
}

#[test]
fn s3_8_2_history_len_truncates_and_never_reaches_n() {
    assert_eq!(history_len(10, 0.55), 5);
    assert_eq!(history_len(10, 5.0), 9);
    assert_eq!(history_len(3, 0.0), 0);
    let mut r = HistoryRing::new(3);
    r.push(1);
    r.resize_if_needed(3);
    assert!(r.contains(1));
    r.resize_if_needed(4);
    assert!(!r.contains(1) && r.len() == 4);
}

#[test]
fn s3_8_2_ring_wraps_and_h0_writes_nothing() {
    let mut r = HistoryRing::new(2);
    for i in [1, 2, 3] {
        r.push(i);
    }
    assert!(!r.contains(1) && r.contains(2) && r.contains(3));
    assert_eq!(r.recent(5).collect::<Vec<_>>(), vec![3, 2]);
    let mut z = HistoryRing::new(0);
    z.push(4);
    assert!(z.is_empty() && !z.contains(4));
}

#[test]
fn s3_8_3_candidate_is_floor_n_r_over_2_32() {
    assert_eq!(candidate_index(10, 0), 0);
    assert_eq!(candidate_index(10, u32::MAX), 9);
    assert_eq!(candidate_index(4, 1 << 30), 1);
}

#[test]
fn s3_8_3_ring_hit_rejected() {
    let artists = ["a", "b", "c", "d"];
    let mut ring = HistoryRing::new(2);
    ring.push(0);
    let mut rng = seq(vec![r_for(4, 0), r_for(4, 2)]);
    assert_eq!(pick_track(&artists, 0, &mut ring, &mut rng), Some(2));
    assert!(ring.contains(2));
}

#[test]
fn s3_8_3_artist_in_last_m_rejected_but_older_allowed() {
    let artists = ["x", "y", "x", "z"];
    let mut ring = HistoryRing::new(3);
    ring.push(0); // artist x, oldest
    ring.push(1); // artist y, newest
    // M = 1: only the newest (y) counts, so track 2 (x) passes.
    let mut rng = seq(vec![r_for(4, 2)]);
    assert_eq!(pick_track(&artists, 1, &mut ring.clone(), &mut rng), Some(2));
    // M = 2: x is within the last 2, so track 2 is rejected and 3 taken.
    let mut rng = seq(vec![r_for(4, 2), r_for(4, 3)]);
    assert_eq!(pick_track(&artists, 2, &mut ring, &mut rng), Some(3));
}

#[test]
fn s3_8_3_empty_artist_never_artist_rejected() {
    let artists = ["", "", "q"];
    let mut ring = HistoryRing::new(2);
    ring.push(0);
    // Track 1 has empty artist equal to track 0's; only the ring-index rule applies.
    let mut rng = seq(vec![r_for(3, 1)]);
    assert_eq!(pick_track(&artists, 2, &mut ring, &mut rng), Some(1));
}

#[test]
fn s3_8_3_fiftieth_draw_kept_regardless() {
    let artists = ["a", "b"];
    let mut ring = HistoryRing::new(1);
    ring.push(0);
    let mut calls = 0;
    let mut rng = || {
        calls += 1;
        r_for(2, 0)
    };
    assert_eq!(pick_track(&artists, 0, &mut ring, &mut rng), Some(0));
    assert_eq!(calls, 50);
}

#[test]
fn s3_8_3_stops_at_first_good_draw_and_empty_station() {
    let artists = ["a", "b", "c"];
    let mut ring = HistoryRing::new(0);
    let mut calls = 0;
    let mut rng = || {
        calls += 1;
        r_for(3, 1)
    };
    assert_eq!(pick_track(&artists, 2, &mut ring, &mut rng), Some(1));
    assert_eq!(pick_track(&[], 2, &mut ring, &mut rng), None);
    assert_eq!(calls, 1);
}

fn seg(start: i64, len: i64, x: i64) -> Segment {
    Segment { track: 0, start_us: start, end_us: start + len, fade_in_us: x, fade_out_us: x }
}

#[test]
fn s3_8_4_queue_when_next_start_within_2_5_s() {
    let s = seg(0, 100_000_000, 3_000_000); // next-start 97 s
    assert_eq!(s.next_start_us(), 97_000_000);
    assert!(!should_queue(Some(&s), 94_499_999));
    assert!(should_queue(Some(&s), 94_500_000));
    assert!(should_queue(None, 0));
}

#[test]
fn s3_8_4_at_most_four_segments_oldest_dropped() {
    let mut l = Vec::new();
    for i in 0..6 {
        push_segment(&mut l, Segment { track: i, ..seg(0, 10, 1) });
    }
    assert_eq!(l.iter().map(|s| s.track).collect::<Vec<_>>(), vec![2, 3, 4, 5]);
}

#[test]
fn s3_8_5_continuation_starts_at_previous_next_start() {
    let prev = seg(0, 100_000_000, 3_000_000);
    let mut rng = || panic!("no draw on continuation");
    let s = plan_segment(Some(&prev), 50_000_000, 1, 200_000, 3000, &mut rng).unwrap();
    assert_eq!(s.start_us, 97_000_000);
    assert_eq!(s.end_us, 97_000_000 + 200_000_000);
    assert_eq!((s.fade_in_us, s.fade_out_us), (3_000_000, 3_000_000));
}

#[test]
fn s3_8_5_fresh_join_offset_range_and_zero_length_dropped() {
    // L = 200000 ms, X = 3000: A = 196500, A' = 191500. r = 0 -> offset 0.
    let mut rng = seq(vec![0]);
    let s = plan_segment(None, 10_000_000, 0, 200_000, 3000, &mut rng).unwrap();
    assert_eq!(s.start_us, (10_000 - 3000) * 1000);
    // max r -> offset 191499
    let mut rng = seq(vec![u32::MAX]);
    let s = plan_segment(None, 10_000_000, 0, 200_000, 3000, &mut rng).unwrap();
    assert_eq!(s.start_us, (10_000 - 3000 - 191_499) * 1000);
    // A < 5001 is used whole: L = 4000, X = 0 -> A = 6500 (>5000), A' = 1500.
    let mut rng = seq(vec![u32::MAX]);
    let s = plan_segment(None, 0, 0, 4000, 0, &mut rng).unwrap();
    assert_eq!(s.start_us, -1499 * 1000);
    // A <= 0 -> no draw, offset 0.
    let mut rng = || panic!("no draw");
    let s = plan_segment(None, 0, 0, 1000, 2000, &mut rng).unwrap();
    assert_eq!(s.start_us, -2_000_000);
    // L = 0 drops the segment.
    let mut rng = seq(vec![0]);
    assert_eq!(plan_segment(None, 0, 0, 0, 1000, &mut rng), None);
}

#[test]
fn s3_8_5_finished_previous_is_a_fresh_join() {
    let prev = seg(0, 10_000_000, 1_000_000); // next-start 9 s
    let mut rng = seq(vec![0]);
    // now = 400 s; prev next-start + L = 9 s + 200 s < now: fresh join.
    let s = plan_segment(Some(&prev), 400_000_000, 1, 200_000, 1000, &mut rng).unwrap();
    assert_eq!(s.start_us, (400_000 - 1000) * 1000);
}

#[test]
fn s3_8_6_stream_lifecycle() {
    let s = seg(10_000_000, 100_000_000, 2_000_000);
    assert!(!should_create_stream(&s, 7_499_999));
    assert!(should_create_stream(&s, 7_500_000));
    assert!(!should_create_stream(&s, 110_000_000));
    assert!(!should_start_stream(&s, 9_999_999) && should_start_stream(&s, 10_000_000));
    assert_eq!(start_seek_ms(&s, 12_500_000), 2500);
    assert!(!should_release(&s, 110_999_999) && should_release(&s, 111_000_000));
}

#[test]
fn s3_8_6_linear_fades() {
    let s = seg(0, 100_000_000, 4_000_000);
    assert_eq!(segment_gain(&s, 0), 0.0);
    assert_eq!(segment_gain(&s, 1_000_000), 0.25);
    assert_eq!(segment_gain(&s, 4_000_000), 1.0);
    assert_eq!(segment_gain(&s, 96_000_000), 1.0);
    assert_eq!(segment_gain(&s, 99_000_000), 0.25);
    assert_eq!(segment_gain(&s, 100_000_001), 0.0);
}

#[test]
fn s3_8_6_overlap_is_exactly_x_and_fades_sum_to_one() {
    let a = seg(0, 100_000_000, 4_000_000);
    let mut rng = || panic!();
    let b = plan_segment(Some(&a), 50_000_000, 1, 80_000, 4000, &mut rng).unwrap();
    assert_eq!(a.end_us - b.start_us, 4_000_000);
    let t = 98_000_000;
    assert_eq!(segment_gain(&a, t) + segment_gain(&b, t), 1.0);
}

#[test]
fn s7_5_player_gain_ramp_clamps() {
    assert_eq!(ramp_player_gain(0.5, 0.0, 1_000_000), 0.5);
    assert_eq!(ramp_player_gain(0.5, 1.0, 250_000), 0.75);
    assert_eq!(ramp_player_gain(0.9, 1.0, 1_000_000), 1.0);
    assert_eq!(ramp_player_gain(0.2, -1.0, 1_000_000), 0.0);
    assert_eq!(ramp_player_gain(1.0, -0.5, 1_000_000), 0.5);
}

#[test]
fn s9_1_pause_needs_inactive_window_and_suspend_sound() {
    assert!(radio_paused(false, 1));
    assert!(!radio_paused(true, 1));
    assert!(!radio_paused(false, 0));
    assert!(!radio_paused(true, 0));
}

#[test]
fn s9_1_clock_stops_only_while_paused() {
    assert_eq!(advance_clock(100, 16, false), 116);
    assert_eq!(advance_clock(100, 16, true), 100);
}

#[test]
fn s7_1_config_scope() {
    assert_eq!(config_file_for("s_radio_volume"), Some("config_local.cfg"));
    assert_eq!(config_file_for("s_radio_mute"), Some("config_local.cfg"));
    assert_eq!(config_file_for("g_radio_mode"), Some("config.cfg"));
    assert_eq!(config_file_for("g_radio_saved_state"), Some("config.cfg"));
    assert_eq!(config_file_for("s_master_volume"), None);
    assert_eq!(PROFILE_KEYS.len(), 2);
}
