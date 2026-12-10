//! Lamp wiring rules (specs/lamp-wiring.md, settled parts): the per-frame light word, the
//! blink timer, the lamp fade and the truck-to-trailer copy. Pure functions; `truck_lights.rs`
//! owns the live state. Open rules (spec Open 1 to 5) keep current behavior and are marked.

#![allow(dead_code)]

pub const POSITIONAL: u64 = 0x1;
pub const LOW_BEAM: u64 = 0x2;
pub const HIGH_BEAM: u64 = 0x4;
pub const BRAKE: u64 = 0x20;
pub const LEFT: u64 = 0x40;
pub const RIGHT: u64 = 0x80;
pub const REVERSE: u64 = 0x100;
pub const AUX_INPUT: u64 = 0x200;
pub const AUX_OUT_A: u64 = 0x400;
pub const AUX_OUT_B: u64 = 0x800;
pub const DAYTIME: u64 = 0x1000;
pub const POWERED: u64 = 0x4000;
pub const BEACON: u64 = 0x8000;

/// Cleared each frame before the rebuild (spec section 3).
const CLEARED: u64 = POSITIONAL | LOW_BEAM | HIGH_BEAM | AUX_OUT_A | AUX_OUT_B | DAYTIME | POWERED | BEACON;
/// Kept bits that are recomputed from inputs each frame.
const RECOMPUTED: u64 = BRAKE | LEFT | RIGHT | REVERSE | AUX_INPUT;

/// Stock `blinker_delay`; on = off (section 5), period twice this. The Mack Anthem pair (`blinker_duration`
/// 0.30, delay 0.35) is open 1: not handled.
pub const BLINKER_DELAY: f32 = 0.4;
/// Lamp fade speed, intensity per second (section 2).
pub const FADE_RATE: f32 = 12.0;
/// The trailer receives the light word only in this cab link state (section 6).
pub const LINK_COUPLED: u8 = 5;

/// Switch inputs: low byte S1 and high byte S2 of the 16-bit input state.
pub mod sw {
    pub const LEFT: u16 = 0x04;
    pub const RIGHT: u16 = 0x08;
    pub const HAZARD: u16 = 0x10;
    pub const AUX: u16 = 0x20;
    pub const PARKING: u16 = 0x40;
    pub const HIGH_INPUT: u16 = 0x80;
    pub const LOW_SWITCH: u16 = 0x100;
    pub const HIGH_FLASH: u16 = 0x800;
    pub const BEACON: u16 = 0x8000;
}

/// Everything the rebuild reads besides the previous word.
#[derive(Clone, Copy, Debug, Default)]
pub struct Inputs {
    /// 16-bit switch state (see [`sw`]).
    pub switches: u16,
    /// 32-bit aux word beside the switches (low-beam path: bit 3 -> 0x400, bit 4 -> 0x800; high-beam paths: raw OR). Open 4: producers.
    pub aux: u32,
    /// Cabin electrics on.
    pub power: bool,
    /// Blink phase is on (see [`Blink`]).
    pub blink_on: bool,
    /// The stored blink phase flag the high-beam input gate reads (the aux oracle table varies it apart
    /// from the timer; live play sets it equal to `blink_on`).
    pub phase: bool,
    /// The blink-timer option is off (then the high-beam input path ignores the phase).
    pub blink_timer_off: bool,
    /// The cabin's `drl_with_headlights` (0 when absent).
    pub drl: f32,
    /// Brake lit: service, second or third brake source, or retarder light option (section 3).
    pub brake: bool,
    /// Reverse engaged.
    pub reverse: bool,
}

/// Rebuilds the light word from the previous one.
pub fn rebuild(prev: u64, i: &Inputs) -> u64 {
    let mut w = prev & !(CLEARED | RECOMPUTED);
    let s1 = i.switches & 0xff;
    let s2 = i.switches >> 8;
    let on = i.power;
    if on {
        w |= POWERED;
    }
    if s1 & 0x40 != 0 {
        w |= POSITIONAL;
    }
    if s2 & 0x80 != 0 {
        w |= BEACON;
    }
    if on && s2 & 0x01 != 0 {
        w |= LOW_BEAM;
        if s1 & 0x80 != 0 && (i.blink_timer_off || i.phase) {
            // The whole raw aux word is ORed in with the high beam bit (section 3, 12-10).
            w |= u64::from(i.aux) | HIGH_BEAM;
        } else {
            if i.aux & 0x8 != 0 {
                w |= AUX_OUT_A;
            }
            if i.aux & 0x10 != 0 {
                w |= AUX_OUT_B;
            }
        }
    }
    if s2 & 0x08 != 0 {
        // High-beam flash: raw aux (with power) ORed with the high beam bit.
        w |= (if on { u64::from(i.aux) } else { 0 }) | HIGH_BEAM;
    }
    if on && (s2 & 0x01 == 0 || i.drl > 0.0) {
        w |= DAYTIME;
    }
    if s1 & 0x20 != 0 {
        w |= AUX_INPUT;
    }
    if i.blink_on {
        if on && s1 & 0x04 != 0 {
            w |= LEFT;
        }
        if on && s1 & 0x08 != 0 {
            w |= RIGHT;
        }
        if s1 & 0x10 != 0 {
            w |= LEFT | RIGHT;
        }
    }
    if on && i.brake {
        w |= BRAKE;
    }
    if on && i.reverse {
        w |= REVERSE;
    }
    w
}

/// Brake lamp rule (lamp-wiring 3): power and (service brake level, controller own brake input or third
/// brake level above 0, or, with the retarder-light cvar nonzero, the controller retarder flag set or the
/// retarder level above 0).
pub fn brake_lit(power: bool, service: f32, own_input: f32, third: f32, retarder_cvar: bool, retarder_flag: bool, retarder_level: f32) -> bool {
    power && (service > 0.0 || own_input > 0.0 || third > 0.0 || (retarder_cvar && (retarder_flag || retarder_level > 0.0)))
}

/// Reverse lamp rule (lamp-wiring 3): power and the reverse query answers engaged.
pub fn reverse_lit(power: bool, reverse: bool) -> bool {
    power && reverse
}

/// Daytime-running colour scale: `drl` while the low beam is in the word, else 1.
pub fn daytime_scale(word: u64, drl: f32) -> f32 {
    if word & LOW_BEAM != 0 { drl } else { 1.0 }
}

/// The blink timer (section 5): on while `t < on_time`, period `on_time + off_time`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Blink {
    pub t: f32,
}

impl Blink {
    /// Adds `dt`, wraps past the period; returns whether the phase is on (checked after the add).
    pub fn step(&mut self, dt: f32, on_time: f32, off_time: f32) -> bool {
        self.t += dt;
        if self.t > on_time + off_time {
            self.t -= on_time + off_time;
        }
        self.t < on_time
    }
}

/// Phase on for a timer value already advanced.
pub fn blink_is_on(t: f32, on_time: f32) -> bool {
    t < on_time
}

/// One fade step of a lamp intensity toward 1 (flag set) or 0 (section 2).
pub fn fade(cur: f32, flag_set: bool, dt: f32) -> f32 {
    let target = if flag_set { 1.0 } else { 0.0 };
    let step = FADE_RATE * dt;
    if (target - cur).abs() > step {
        cur + step * (target - cur).signum()
    } else {
        target
    }
}

/// Light word the trailer gets: the truck's word when coupled, else 0 (section 6).
pub fn trailer_word(truck_word: u64, link_state: u8) -> u64 {
    if link_state == LINK_COUPLED { truck_word } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREV: u64 = 0xffff_ffff_0000_0000;

    fn rows(text: &str) -> impl Iterator<Item = Vec<&str>> {
        text.lines().skip(1).map(|l| l.split('\t').collect())
    }

    /// Blink phase after one step from the row's t and dt (columns 3 and 4).
    fn step(r: &[&str]) -> bool {
        Blink { t: r[3].parse().unwrap() }.step(r[4].parse().unwrap(), BLINKER_DELAY, BLINKER_DELAY)
    }

    fn word(s: &str) -> u64 {
        u64::from_str_radix(s.trim().trim_start_matches("0x"), 16).unwrap()
    }

    /// 20480 rows: S1 x S2 x power x aux x drl, blink phase from the timer, all cvar reads 0.
    #[test]
    fn s3_acc_switch_rows_match_oracle() {
        let text = include_str!("../tests/data/ocv-acc-switch.tsv");
        let mut n = 0;
        for r in rows(text) {
            let mut b = Blink { t: r[2].parse().unwrap() };
            let phase = b.step(r[3].parse().unwrap(), r[4].parse().unwrap(), r[5].parse().unwrap());
            let i = Inputs { switches: r[0].parse().unwrap(), aux: r[6].parse().unwrap(), power: r[1] == "1", blink_on: phase, phase, blink_timer_off: true, drl: r[7].parse().unwrap(), ..Default::default() };
            assert_eq!(rebuild(0, &i), word(r[8]), "row {r:?}");
            assert!((b.t - r[9].parse::<f32>().unwrap()).abs() < 1e-6, "t_out row {r:?}");
            n += 1;
        }
        assert_eq!(n, 20480);
    }

    /// Aux table: cv = blink-timer option on (1) or off (0), ph = phase.
    #[test]
    fn s3_aux_rows_match_oracle() {
        let text = include_str!("../tests/data/ocv-coup-lamp-aux.tsv");
        let mut n = 0;
        for r in rows(text) {
            let i = Inputs { switches: r[0].parse().unwrap(), aux: r[1].parse().unwrap(), power: r[2] == "1", blink_on: step(&r), phase: r[6] == "1", blink_timer_off: r[5] == "0", ..Default::default() };
            assert_eq!(rebuild(PREV, &i), word(r[13]), "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 392);
    }
    /// Brake and reverse rows (lamp-wiring 3 [code], column map: vb truck service brake, cb controller own
    /// brake input, vb2 third truck brake level, vb3 truck retarder level, cflag controller retarder input
    /// flag, cv retarder-light cvar, rev reverse answer).
    #[test]
    fn s3_brake_reverse_rows_match_oracle() {
        let text = include_str!("../tests/data/ocv-coup-lamp-brake.tsv");
        let mut n = 0;
        for r in rows(text) {
            let f = |k: usize| r[k].parse::<f32>().unwrap();
            let brake = brake_lit(r[2] == "1", f(7), f(10), f(8), r[5] != "0", r[11] != "0", f(9));
            let reverse = reverse_lit(r[2] == "1", r[12] == "1");
            let i = Inputs { switches: r[0].parse().unwrap(), aux: r[1].parse().unwrap(), power: r[2] == "1", blink_on: step(&r), phase: r[6] == "1", blink_timer_off: true, brake, reverse, ..Default::default() };
            assert_eq!(rebuild(PREV, &i), word(r[13]), "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 256);
    }

    /// The 224 parked rows (aux 0).
    #[test]
    fn s3_word_rows_match_oracle() {
        let text = include_str!("../tests/data/lamps-word-parked.tsv");
        let mut n = 0;
        for r in rows(text) {
            let i = Inputs { switches: r[0].parse().unwrap(), aux: r[1].parse().unwrap(), power: r[2] == "1", blink_on: step(&r), phase: true, blink_timer_off: true, ..Default::default() };
            assert_eq!(rebuild(PREV, &i), word(r[6]), "row {r:?}");
            n += 1;
        }
        assert_eq!(n, 224);
    }

    #[test]
    fn s3_no_power_only_parking_hazard_aux_flash_beacon() {
        let on = |s: u16| rebuild(0, &Inputs { switches: s, blink_on: true, ..Default::default() });
        assert_eq!(on(sw::PARKING), POSITIONAL);
        assert_eq!(on(sw::HAZARD), LEFT | RIGHT);
        assert_eq!(on(sw::AUX), AUX_INPUT);
        assert_eq!(on(sw::HIGH_FLASH), HIGH_BEAM);
        assert_eq!(on(sw::BEACON), BEACON);
        assert_eq!(on(sw::LOW_SWITCH), 0);
        assert_eq!(on(sw::LEFT), 0);
        assert_eq!(on(sw::HIGH_INPUT), 0);
    }

    #[test]
    fn s3_low_beam_and_high_input() {
        let p = Inputs { power: true, blink_on: true, phase: true, ..Default::default() };
        assert_eq!(rebuild(0, &Inputs { switches: 0x180, ..p }), POWERED | LOW_BEAM | HIGH_BEAM);
        assert_eq!(rebuild(0, &Inputs { switches: 0x80, ..p }), POWERED | DAYTIME);
    }

    #[test]
    fn s3_drl_off_with_low_beam_unless_drl_with_headlights() {
        let p = Inputs { power: true, switches: sw::LOW_SWITCH, ..Default::default() };
        assert_eq!(rebuild(0, &p) & DAYTIME, 0);
        assert_eq!(rebuild(0, &Inputs { drl: 0.5, ..p }) & DAYTIME, DAYTIME);
        assert_eq!(daytime_scale(LOW_BEAM, 0.5), 0.5);
        assert_eq!(daytime_scale(0, 0.5), 1.0);
    }

    #[test]
    fn s3_brake_and_reverse_need_power() {
        let i = Inputs { brake: true, reverse: true, ..Default::default() };
        assert_eq!(rebuild(BRAKE | REVERSE, &i), 0);
        assert_eq!(rebuild(0, &Inputs { power: true, ..i }), POWERED | DAYTIME | BRAKE | REVERSE);
        assert_eq!(rebuild(BRAKE, &Inputs { power: true, ..Default::default() }), POWERED | DAYTIME);
    }

    #[test]
    fn s3_aux_outputs_low_beam_path_and_raw_or() {
        let base = Inputs { power: true, switches: sw::LOW_SWITCH, aux: 0x18, blink_on: false, ..Default::default() };
        // aux bit 3 and 4 map to 0x400 and 0x800 on the low-beam path
        assert_eq!(rebuild(0, &base), POWERED | LOW_BEAM | AUX_OUT_A | AUX_OUT_B);
        // high-beam input, timer option on, phase off: still the shifted path, no high beam
        let hi = Inputs { switches: sw::LOW_SWITCH | sw::HIGH_INPUT, ..base };
        assert_eq!(rebuild(0, &hi), POWERED | LOW_BEAM | AUX_OUT_A | AUX_OUT_B);
        // phase on, or the timer option off: raw aux ORed with the high beam bit
        assert_eq!(rebuild(0, &Inputs { phase: true, aux: 1, ..hi }), POWERED | LOW_BEAM | HIGH_BEAM | 1);
        assert_eq!(rebuild(0, &Inputs { blink_timer_off: true, aux: 0x400, ..hi }), POWERED | LOW_BEAM | HIGH_BEAM | 0x400);
        // flash: raw aux only with power
        let fl = Inputs { switches: sw::HIGH_FLASH, aux: 1, ..Default::default() };
        assert_eq!(rebuild(0, &fl), HIGH_BEAM);
        assert_eq!(rebuild(0, &Inputs { power: true, ..fl }), POWERED | DAYTIME | HIGH_BEAM | 1);
    }

    #[test]
    fn s5_blink_on_equals_off_equals_blinker_delay() {
        let mut b = Blink::default();
        let mut on = 0;
        let mut total = 0;
        let dt = 0.01;
        for _ in 0..1600 {
            total += 1;
            if b.step(dt, BLINKER_DELAY, BLINKER_DELAY) {
                on += 1;
            }
        }
        // two periods of 0.8 s: half the frames on
        assert!((on as f32 / total as f32 - 0.5).abs() < 0.01, "{on}/{total}");
        assert!(blink_is_on(0.3, BLINKER_DELAY) && !blink_is_on(0.5, BLINKER_DELAY));
        let mut b = Blink { t: 0.5 - 0.0166 };
        assert!(b.step(0.0166, BLINKER_DELAY, BLINKER_DELAY) == false);
        let mut b = Blink { t: 0.8 };
        assert!(b.step(0.0166, BLINKER_DELAY, BLINKER_DELAY) && (b.t - 0.0166).abs() < 1e-5);
    }

    #[test]
    fn s2_fade_rows_match_oracle() {
        let text = include_str!("../tests/data/lamps-smooth.tsv");
        let mut n = 0;
        for r in rows(text) {
            let flags: u32 = r[0].parse().unwrap();
            let dt: f32 = r[1].parse().unwrap();
            let cur: f32 = r[2].parse().unwrap();
            let mask: u32 = r[3].parse().unwrap();
            let want: f32 = r[4].parse().unwrap();
            let got = fade(cur, flags & mask != 0, dt);
            assert!((got - want).abs() < 1e-3, "row {r:?} got {got}");
            n += 1;
        }
        assert_eq!(n, 24);
    }

    #[test]
    fn s6_trailer_gets_word_only_when_coupled() {
        let w = POWERED | LOW_BEAM | LEFT;
        for s in 0..5 {
            assert_eq!(trailer_word(w, s), 0);
        }
        assert_eq!(trailer_word(w, 5), w);
    }
}
