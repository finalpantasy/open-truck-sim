//! Pure HUD text rules checked against the oracle tables of `wts-re/specs/hud-complete.md` ("Oracle tables" and
//! "Corrections 2026-12-10 night"). Rules: hud-complete.md 4.1, hud-complete.md 4.2, hud-complete.md 4.3,
//! hud-complete.md 4.4, hud-complete.md 4.5, hud-complete.md 4.9, hud-complete.md 5.4, hud-complete.md 6.1. Every rule here was produced by the stock function
//! and tabulated in `hud_oracle/*.tsv` (inputs and outputs only; text columns decoded, runtime tokens kept as `@@x@@`).

use std::fmt::Write;

use crate::hud_stock::{blend, speed_colour_kmh, RED, WHITE};

/// 4.9 / O-D2: the digit-group separator for numbers of 1,000 or more.
pub fn write_grouped<W: Write>(out: &mut W, n: u64) {
    if n >= 1000 {
        write_grouped(out, n / 1000);
        let _ = write!(out, ",{:03}", n % 1000);
    } else {
        let _ = write!(out, "{n}");
    }
}

/// 4.9 + O-D1 / O-D2: the map block's distance. Metres are truncated to a whole number first. Metric: above 999 km =
/// trunc(n x 0.001 x F) else "n m"; imperial: above 1609 miles = trunc(n x 0.001 x F) else trunc(n x 1.0936133) yards.
/// `factor` is 1 for metric and the mph factor otherwise. Numbers of 1,000 or more are grouped.
pub fn write_distance<W: Write>(out: &mut W, metres: f64, miles: bool) {
    let n = metres.max(0.0) as u64;
    let f = crate::hud_stock::unit_factor(!miles);
    let (v, unit) = if miles {
        if n > 1609 { ((n as f32 * 0.001 * f) as u64, "mi") } else { ((n as f32 * 1.093_613_3) as u64, "yd") }
    } else if n > 999 {
        ((n as f32 * 0.001 * f) as u64, "km")
    } else {
        (n, "m")
    };
    write_grouped(out, v);
    let _ = write!(out, " {unit}");
}

/// 5.4 + O-T1: the job's time-left line and whether it is red. `now` and `deadline` are game minutes, or real seconds
/// when `real_time`; real-time minutes are trunc(difference / 60) on the seconds difference. Late (now > deadline)
/// writes "+" and is red, even for "+0 min".
pub fn write_time_left<W: Write>(out: &mut W, now: i64, deadline: i64, real_time: bool) -> bool {
    let late = now > deadline;
    let diff = (deadline - now).abs();
    let minutes = if real_time { diff / 60 } else { diff } as u64;
    if late {
        let _ = out.write_char('+');
    }
    crate::hud_stock::write_minutes(out, minutes);
    late
}

/// 4.3 tachometer (event 4): the speed text and the ramp. `v` km/h, `n` the limit N, `sign` the sign flag, `warning`
/// `g_hud_speed_warning`. Speed = trunc(F x v + 0.5). `None` colour = ramp inactive ("clr_white" token); otherwise the
/// hex blend, even at t = 0.
pub fn tacho_speed(v: f32, n: u32, sign: bool, warning: i32, f: f32) -> (u32, Option<[u8; 4]>) {
    let speed = (f * v + 0.5) as u32;
    let colour = (sign && warning >= 0).then(|| speed_colour_kmh(v, Some(n), warning, f));
    (speed, colour)
}

/// Result of one frame of the map block's speed row and limit sign (4.1 to 4.3).
#[derive(Debug, PartialEq)]
pub struct MapBlock {
    pub speed: u32,
    pub cache: i32,
    /// The sign number written this frame (only when the cache changed to a positive N; no rewrite otherwise).
    pub sign: Option<u32>,
    /// `None`: ramp inactive (sign hidden or warning off).
    pub colour: Option<[u8; 4]>,
}

/// 4.1 / 4.2 / 4.3: `v` the truck speed in m/s, `l` the lane limit in m/s (-1 flagged, 0 none), `cache` the last N.
/// The colour uses this frame's N from L, not the cache.
pub fn map_block(v: f32, l: f32, cache: i32, warning: i32, f: f32) -> MapBlock {
    let speed = crate::hud_stock::display_speed(v, f);
    let n = (l * 3.6 * f + 0.5).floor() as i32;
    let changed = l >= 0.0 && n != cache;
    let cache = if changed { n } else { cache };
    let sign = (changed && cache > 0).then_some(cache as u32);
    let colour = (cache > 0 && warning >= 0).then(|| speed_colour_kmh(v.abs() * 3.6, (n > 0).then_some(n as u32), warning, f));
    MapBlock { speed, cache, sign, colour }
}

/// O-F1 (6.1): a money amount as the adviser writes it: grouped digits below 1,000,000; from there one decimal in
/// millions ("1.2M"), f32 rounding per hud-complete 6.1, B and T units. `plus` writes "+" before a positive amount (the change display).
pub fn write_money<W: Write>(out: &mut W, v: i64, plus: bool) {
    if v < 0 {
        let _ = out.write_char('-');
    } else if plus && v > 0 {
        let _ = out.write_char('+');
    }
    let a = v.unsigned_abs();
    // hud-complete.md 6.1 (reader pass 2026-12-10, oracle ocv-hud-finance-bt): unit from |v| before rounding, then
    // q = f32(|v|) / f32(divisor), f = q + 0.05 (f32), integer part trunc(f), digit trunc(10 x (f - n)) (f32).
    let (div, unit) = match a {
        0..=999_999 => return write_grouped(out, a),
        1_000_000..=999_999_999 => (1e6_f32, 'M'),
        1_000_000_000..=999_999_999_999 => (1e9_f32, 'B'),
        _ => (1e12_f32, 'T'),
    };
    let f = a as f32 / div + 0.05_f32;
    let n = f.trunc();
    let digit = (10.0_f32 * (f - n)).trunc() as u64;
    write_grouped(out, n as u64);
    let _ = write!(out, ".{digit}{unit}");
}

/// The ABGR hex the stock ramp writes ("ff4c4cfc"), lower case.
pub fn colour_hex(c: [u8; 4]) -> String {
    format!("{:02x}{:02x}{:02x}{:02x}", c[3], c[2], c[1], c[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud_stock::{fatigue, local_minutes, round_minutes, write_break, write_clock, write_minutes};

    fn rows(tsv: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
        tsv.lines().skip(1).map(|l| l.split('\t').collect())
    }
    fn unq(s: &str) -> &str {
        s.trim_matches('"')
    }
    fn norm(s: &str) -> String {
        s.replace(" @@minutes_short@@", " min").replace(" @@hours_short@@", " h").replace("@@dg@@", ",").replace(" @@unit_m@@", " m").replace(" @@unit_y@@", " yd")
    }
    fn text(f: impl FnOnce(&mut String)) -> String {
        let mut s = String::new();
        f(&mut s);
        s
    }
    fn f32s(s: &str) -> f32 {
        s.parse().unwrap()
    }

    #[test]
    fn wm_time_hud_complete_4_9() {
        // hud-complete.md 4.9
        let mut n = 0;
        for r in rows(include_str!("hud_oracle/wm-time.tsv")) {
            let want = norm(unq(r[1]).trim_start_matches("L|"));
            // 4.9: minutes = trunc(s / 60 + 0.5) in f32, then "H h M min" from 60 minutes.
            let m = (f32s(r[0]) * (1.0 / 60.0) + 0.5) as u64;
            assert_eq!(text(|s| write_minutes(s, m)), want, "sec {}", r[0]);
            n += 1;
        }
        assert_eq!(n, 20);
    }

    #[test]
    fn break_hud_complete_4_5() {
        // hud-complete.md 4.5
        let mut n = 0;
        for r in rows(include_str!("hud_oracle/break.tsv")) {
            let (x, y) = (f32s(r[0]), r[1].parse::<i64>().unwrap());
            let (fill, _) = fatigue(x);
            assert!((f32s(r[2]) + 100.0 * fill - f32s(r[3])).abs() < 1e-3, "fill x {x}");
            let mut t = String::new();
            let red_text = write_break(&mut t, y);
            let (want_text, want_clr) = unq(r[5]).split_once('|').unwrap();
            assert_eq!(t, norm(want_text), "y {y}");
            assert_eq!(red_text, want_clr == "@@clr_red@@", "y {y}");
            assert_eq!(fatigue(x).1, unq(r[4]) == "@@clr_red@@", "icon x {x}");
            n += 1;
        }
        assert_eq!(n, 133);
    }

    #[test]
    fn tacho_speed_hud_complete_4_3() {
        // hud-complete.md 4.3 and hud-complete.md 4.1
        let mut n = 0;
        for r in rows(include_str!("hud_oracle/tacho-speed.tsv")) {
            let (v, nn, sh, warn, f) = (f32s(r[0]), r[1].parse().unwrap(), r[2] == "1", r[3].parse().unwrap(), f32s(r[4]));
            let (speed, col) = tacho_speed(v, nn, sh, warn, f);
            let got = format!("{speed}|U|{}", col.map_or("@@clr_white@@".to_string(), |c| colour_hex(blend_id(c))));
            assert_eq!(got, unq(r[5]), "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 87);
    }
    fn blend_id(c: [u8; 4]) -> [u8; 4] {
        c
    }

    #[test]
    fn map_speed_hud_complete_4_1_to_4_3() {
        // hud-complete.md 4.1, hud-complete.md 4.2, hud-complete.md 4.3
        let mut n = 0;
        for r in rows(include_str!("hud_oracle/map-speed.tsv")) {
            let (v, l, cache, warn, f) = (f32s(r[0]), f32s(r[1]), r[2].parse().unwrap(), r[3].parse().unwrap(), f32s(r[4]));
            let b = map_block(v, l, cache, warn, f);
            assert_eq!(b.cache.to_string(), r[5], "cache {r:?}");
            assert_eq!(b.sign.map_or(String::new(), |s| s.to_string()), unq(r[7]), "sign {r:?}");
            let got = format!("{}|U|{}", b.speed, b.colour.map_or("@@clr_white@@".to_string(), colour_hex));
            assert_eq!(got, unq(r[6]), "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 150);
    }

    #[test]
    fn time_left_hud_complete_5_4() {
        // hud-complete.md 5.4
        let mut n = 0;
        for r in rows(include_str!("hud_oracle/timeleft.tsv")) {
            let (now, dl, real) = (r[0].parse().unwrap(), r[1].parse().unwrap(), r[2] == "1");
            let mut t = String::new();
            let red = write_time_left(&mut t, now, dl, real);
            let w = unq(r[3]);
            let want_red = w.starts_with("<color value=R>");
            let want = norm(w.split_once('>').unwrap().1);
            assert_eq!((t.as_str(), red), (want.as_str(), want_red), "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 32);
        // O-T1: the difference, not each side divided first (now ...059 s, deadline ...090 s).
        assert_eq!(text(|s| { write_time_left(s, 1_765_000_059, 1_765_000_090, true); }), "0 min");
        assert_eq!(round_minutes(31.0), 1); // the strip rounds half up; the job line does not
    }

    #[test]
    fn distance_hud_complete_4_9_with_o_d1_o_d2() {
        // hud-complete.md 4.9
        let mut n = 0;
        for r in rows(include_str!("hud_oracle/wm-dist.tsv")) {
            let (m, miles) = (r[0].parse::<f64>().unwrap(), r[1] == "1");
            let want = norm(unq(r[3]).trim_start_matches("L|"));
            let got = text(|s| write_distance(s, m, miles));
            // The table's km and mi unit words are not decoded: compare the number (and the m / yd units).
            let number = got.rsplit_once(' ').unwrap().0;
            if want.ends_with(' ') {
                assert_eq!(number, want.trim_end(), "m {m} miles {miles}");
            } else {
                assert_eq!(got, want, "m {m} miles {miles}");
            }
            n += 1;
        }
        assert_eq!(n, 42);
        assert_eq!(text(|s| write_distance(s, 1609.5, true)), "1,759 yd"); // O-D1
        assert_eq!(text(|s| write_distance(s, 255.0, true)), "278 yd"); // O-D2
        assert_eq!(text(|s| write_distance(s, 1_000_000.0, false)), "1,000 km");
    }

    #[test]
    fn clock_hud_complete_4_4() {
        // hud-complete.md 4.4
        const NAMES: [(&str, &str); 7] = [("monday", "Mon"), ("tuesday", "Tue"), ("wednesday", "Wed"), ("thursday", "Thu"), ("friday", "Fri"), ("saturday", "Sat"), ("sunday", "Sun")];
        let mut n = 0;
        for r in rows(include_str!("hud_oracle/clock.tsv")) {
            let (t, off, zon, c): (u64, i32, u8, u8) = (r[0].parse().unwrap(), r[1].parse().unwrap(), r[2].parse().unwrap(), r[3].parse().unwrap());
            let w = unq(r[4]).strip_prefix('A').unwrap();
            let (day, rest) = w.split_once('B').unwrap();
            let day = day.trim_matches('@');
            let abbr = NAMES.iter().find(|(k, _)| *k == day).unwrap().1;
            let rest = rest.replace("@@am@@", "am").replace("@@pm@@", "pm");
            let want = format!("{abbr} {rest}");
            let local = local_minutes(t, off / 60, zon);
            let got = text(|s| write_clock(s, local, c >= 1, Some("Z"), c));
            assert_eq!(got, want, "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 90);
    }

    #[test]
    fn money_short_form_o_f1() {
        // hud-complete.md 11 (money format: sign, digits with commas, M abbreviation from 1e6), 6
        let t = |v, p| text(|s| write_money(s, v, p));
        assert_eq!(t(500, true), "+500");
        assert_eq!(t(-350, true), "-350");
        assert_eq!(t(0, true), "0");
        assert_eq!(t(999_999, true), "+999,999");
        assert_eq!(t(1_000_000, true), "+1.0M");
        assert_eq!(t(1_234_567, true), "+1.2M");
        assert_eq!(t(-2_500_000, true), "-2.5M");
        assert_eq!(t(999_999_999, false), "1,000.0M");
        assert_eq!(t(-10_296, false), "-10,296");
        assert_eq!(t(-1_234_567, false), "-1.2M");
        // hud-complete.md 6.1 reader pass 2026-12-10 (ocv-hud-finance-bt): f32 rounding, B and T units
        assert_eq!(t(1_049_999, false), "1.0M");
        assert_eq!(t(1_050_000, false), "1.0M");
        assert_eq!(t(1_099_999, false), "1.1M");
        assert_eq!(t(999_949_999, false), "1,000.0M");
        assert_eq!(t(1_000_000_000, false), "1.0B");
        assert_eq!(t(1_050_000_000, false), "1.0B");
        assert_eq!(t(999_999_999_999, false), "1,000.0B");
        assert_eq!(t(1_000_000_000_000, false), "1.0T");
        assert_eq!(t(1_500_000_000_000, false), "1.5T");
        assert_eq!(t(1_000_000_000_000_000, false), "1,000.0T");
        assert_eq!(t(1_000_000_000_000_000_000, false), "1,000,000.0T");
        assert_eq!(t(-1_000_000_000, false), "-1.0B");
        assert_eq!(t(-1_000_000_000_000, false), "-1.0T");
        let _ = (WHITE, RED, blend([0; 4], [0; 4], 0.0));
    }
}
