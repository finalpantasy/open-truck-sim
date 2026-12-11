//! Offence reporting, timers, attempts, police list and trigger hookups as pure functions, after rules-complete.md
//! section 2 (rules FINE-xx). Ids: 0 crash, 1 mandatory break, 2 wrong way, 3 speeding camera, 4 no lights,
//! 5 red light, 6 speeding police, 7 skipped weighing, 8 illegal trailer, 9 skipped inspection, 10 illegal border,
//! 11 hard shoulder, 12 damaged vehicle, 13 illegal trailer at a weigh station.

/// rules-complete.md FINE-36 and FINE-33: the manager arrays have 14 entries and the compiled police_data values.
pub const OFFENCES: usize = 14;
pub const PROBABILITY: [f32; OFFENCES] = [0.7, 0.3, 0.4, 1.0, 0.3, 0.7, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0];
pub const POLICE_PROBABILITY: [f32; OFFENCES] = [1.0, 0.3, 0.7, 1.0, 0.8, 1.0, 0.9, 1.0, 0.3, 1.0, 1.0, 1.0, 1.0, 1.0];
pub const AMOUNT: [f32; OFFENCES] = [900.0, 500.0, 250.0, 200.0, 250.0, 700.0, 200.0, 700.0, 1500.0, 3000.0, 0.0, 0.0, 500.0, 1500.0];
pub const CHECK_DELAY: [f32; 9] = [0.0, 60.0, 15.0, 0.0, 70.0, 0.0, 60.0, 0.0, 600.0];
pub const POLICE_CHECK_DELAY: [f32; 9] = [0.0, 30.0, 5.0, 0.0, 7.0, 0.0, 3.0, 0.0, 300.0];
/// Seconds of cooldown after every fine (`police_nearby_offence_timer`), and the alert of a police car.
pub const COOLDOWN_S: f32 = 25.0;
pub const POLICE_ALERT_S: f32 = 5.0;
/// `timer_decrease_rate` 10 stored as its reciprocal (FINE-35).
pub const TIMER_DECREASE_RATE: f32 = 10.0;

/// rules-complete.md FINE-01: how an id is handled once reported: ids 0, 3, 5, 7, 9, 10, 11, 12, 13 run the attempt at once
/// (hold ignored); ids 1, 2, 4, 6, 8 become active with the hold time set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    Attempt,
    Active,
}

pub fn report_kind(id: usize) -> Report {
    match id {
        1 | 2 | 4 | 6 | 8 => Report::Active,
        _ => Report::Attempt,
    }
}

/// rules-complete.md FINE-01: a report does nothing with the fines option off, in a multiplayer pause, or for ids 2 and 5
/// during a special transport job.
pub fn report_accepted(fines_option: bool, mp_pause: bool, special_job: bool, id: usize) -> bool {
    fines_option && !mp_pause && !(special_job && (id == 2 || id == 5))
}

/// rules-complete.md FINE-08: when the attempt fines id 0 the crash count goes up; id 5 the red-light count.
pub fn statistic_slot(id: usize) -> Option<&'static str> {
    match id {
        0 => Some("crash"),
        5 => Some("red_light"),
        _ => None,
    }
}

/// rules-complete.md FINE-09 and FINE-10: the report stores overspeed (ids 3 and 6) or the long-trailer flag (id 8) first.
pub fn stores_overspeed(id: usize) -> bool {
    id == 3 || id == 6
}

pub fn stores_long_trailer(id: usize) -> bool {
    id == 8
}

/// rules-complete.md FINE-02: the draw: with police near fined when `u < police probability` or `u < probability`, else
/// when `u < probability`.
pub fn fined(u: f32, id: usize, police_near: bool) -> bool {
    if police_near { u < POLICE_PROBABILITY[id] || u < PROBABILITY[id] } else { u < PROBABILITY[id] }
}

/// rules-complete.md FINE-02: a fine's HUD overspeed suffix `(+N unit)`: `N = overspeed * 3.6 * unit factor`, rounded.
pub fn overspeed_label(overspeed_mps: f32, unit_factor: f32) -> i32 {
    (overspeed_mps * 3.6 * unit_factor).round() as i32
}

/// One offence's timer state for FINE-03.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timer {
    pub t: f32,
    pub hold: f32,
    pub active: bool,
}

/// rules-complete.md FINE-03 and FINE-04: one frame of the timer of offence `i` (one of 1, 2, 4, 6, 8). `police_listed` is the bare
/// list test, `cooldown` the cooldown `c`. Returns true when an attempt must run (the caller then zeroes `t` and `hold`).
pub fn timer_frame(timer: &mut Timer, i: usize, dt: f32, police_listed: bool, cooldown: f32) -> bool {
    let idx = match i {
        1 => 1,
        2 => 2,
        4 => 4,
        6 => 6,
        8 => 8,
        _ => return false,
    };
    if !timer.active {
        if timer.t > 0.0 {
            timer.t -= dt / TIMER_DECREASE_RATE;
        }
        return false;
    }
    timer.t += dt;
    let attempt = timer.t >= CHECK_DELAY[idx] || (police_listed && cooldown <= 0.0 && timer.t >= POLICE_CHECK_DELAY[idx]);
    if attempt {
        timer.t = 0.0;
        timer.hold = 0.0;
    }
    if timer.hold <= 0.0 {
        timer.active = false;
    } else {
        timer.hold -= dt;
    }
    attempt
}

/// rules-complete.md FINE-03: after the loop `c > 0` gives `c -= dt`.
pub fn cooldown_frame(c: f32, dt: f32) -> f32 {
    if c > 0.0 { c - dt } else { c }
}

/// rules-complete.md FINE-03: before an attempt for 3 or 6, with `L > 0`, overspeed is `|v| - L`.
pub fn attempt_overspeed(id: usize, limit: f32, speed: f32) -> Option<f32> {
    if (id == 3 || id == 6) && limit > 0.0 { Some(speed.abs() - limit) } else { None }
}

/// The fine amount (tolls-enforcement-complete.md O4).
/// tolls-enforcement-complete.md O4a (RUN RD-FINE-F32), single precision end to end: `k = f32(L) x 0.08 + 0.2`, capped at 1.0;
/// `a = (amount x k) x p`, `p = 2` with police near; ids 3 and 6 with `o >= 2.777778` multiply by `min(1.877^(o/2.777778), 12.5)`;
/// `fine = ceil(a / d) x d`, `d = 20`, stored unsigned 32-bit.
pub fn fine_amount(id: usize, level: u32, police_near: bool, overspeed: f32) -> i64 {
    let mut k = level as f32 * 0.08 + 0.2;
    if k >= 1.0 {
        k = 1.0;
    }
    let p = if police_near { 2.0 } else { 1.0 };
    let mut a = (AMOUNT[id] * k) * p;
    if (id == 3 || id == 6) && overspeed >= 2.777778 {
        let mut m = f64::from(1.877f32).powf(f64::from(overspeed / 2.777778)) as f32;
        if m >= 12.5 {
            m = 12.5;
        }
        a *= m;
    }
    let q = a / 20.0;
    let mut whole = q.trunc();
    if q > whole {
        whole += 1.0;
    }
    ((whole * 20.0) as u32) as i64
}

/// rules-complete.md FINE-05 and FINE-07: police near for an attempt. With the none-region item (or the list only), near when
/// the list is non-empty; else some listed car whose region id equals the item's region and accepts the position.
pub fn police_near(item_region: Option<i32>, none_region: i32, cars: &[(i32, bool)]) -> bool {
    match item_region {
        Some(r) if r == none_region => !cars.is_empty(),
        r => cars.iter().any(|&(region, accepts)| region == r.unwrap_or(0) && accepts),
    }
}

/// rules-complete.md FINE-06: the map item at the player: searched within 60 m, then 250 m.
pub const ITEM_SEARCH_M: [f32; 2] = [60.0, 250.0];

/// rules-complete.md FINE-11: a paid fine: job fines total, bank down by the amount, bus penalty for ids 0, 2 to 6 on bus jobs.
pub fn bus_penalty(id: usize, bus_job: bool) -> bool {
    bus_job && (id == 0 || (2..=6).contains(&id))
}

/// rules-complete.md FINE-12: the bank goes below 0 for the first time: the negative-balance handling starts.
pub fn first_overdraft(before: i64, after: i64) -> bool {
    before >= 0 && after < 0
}

/// rules-complete.md FINE-13: the offence log: per-offence count and sum plus the entry.
#[derive(Clone, Debug, Default)]
pub struct OffenceLog {
    pub entries: Vec<(u64, usize, i64)>,
    pub count: [u32; OFFENCES],
    pub sum: [i64; OFFENCES],
}

impl OffenceLog {
    pub fn add(&mut self, game_time: u64, id: usize, amount: i64) {
        self.entries.push((game_time, id, amount));
        self.count[id] += 1;
        self.sum[id] += amount;
    }
}

/// rules-complete.md FINE-14: the finance transaction record has codes for ids 0 to 12; 13 is unsupported (no record).
pub fn transaction_coded(id: usize) -> bool {
    id <= 12
}

/// rules-complete.md FINE-16: the speeding report threshold `T = max(1.1 L, L + 2.2352)`: fires when `0 < T <= v`, `L > 0`.
pub fn speeding_fires(limit: f32, v: f32, on_lane: bool) -> Option<f32> {
    if !on_lane || limit <= 0.0 {
        return None;
    }
    let t = (1.1 * limit).max(limit + 2.2352);
    if t > 0.0 && t <= v { Some(v - limit) } else { None }
}

/// rules-complete.md FINE-16: wrong way fires on the against-direction flag at `v >= 20 km/h` unless exempt.
pub fn wrong_way_fires(against: bool, v: f32, exempt: bool) -> bool {
    against && v >= 5.555556 && !exempt
}

/// rules-complete.md FINE-16: no lights fires at `v >= 15 km/h` in a lights area with low beam and flash clear, and the
/// automatic-headlights option off or the parking-light bit clear.
pub fn no_lights_fires(v: f32, in_area: bool, low_or_flash: bool, auto_option: bool, parking_bit: bool) -> bool {
    v >= 4.166667 && in_area && !low_or_flash && (!auto_option || !parking_bit)
}

/// rules-complete.md FINE-16: the illegal trailer report when a trailer is coupled and the legality result is non-zero.
pub fn illegal_trailer(coupled: bool, legality: u8) -> Option<bool> {
    if coupled && legality != 0 { Some(legality == 2) } else { None }
}

/// rules-complete.md FINE-17 and FINE-18: red-light list update for a red light: a listed light gets its distance set to `d` (any
/// speed); an unlisted light is added when `v > 0` and `d > 0`. Returns the stored distance.
pub fn red_light_update(stored: Option<f32>, d: f32, v: f32) -> Option<f32> {
    match stored {
        Some(_) => Some(d),
        None if v > 0.0 && d > 0.0 => Some(d),
        None => None,
    }
}

/// rules-complete.md FINE-16: prune and fire: an entry fires (report 5) when `stored d < 1.0 - Lz`.
pub fn red_light_fires(stored: f32, lz: f32) -> bool {
    stored < 1.0 - lz
}

/// rules-complete.md FINE-19: crash contact. Static world (kind 7) ignored; an already listed actor only resets to 9 s. Else the
/// report fires when the truck speed is at least 1 m/s, the other speed above 1 m/s, and the truck's component toward the contact is
/// not smaller than the other's.
pub const CRASH_LIST_S: f32 = 9.0;

pub fn crash_reports(actor_kind: u8, listed: bool, truck_speed: f32, other_speed: f32, truck_component: f32, other_component: f32) -> bool {
    if actor_kind == 7 || listed || truck_speed < 1.0 || other_speed <= 1.0 {
        return false;
    }
    truck_component >= other_component
}

/// rules-complete.md FINE-20 and FINE-21: the truck limit L stored: values `<= 0` or at the float maximum become 0 except
/// `-1`; a special transport job turns 0 into the cap and `L > 0` into `min(L, cap)`.
pub fn store_limit(l: f32, special_cap: Option<f32>) -> f32 {
    let l = if l == -1.0 { -1.0 } else if l <= 0.0 || l >= f32::MAX { 0.0 } else { l };
    match special_cap {
        Some(cap) if l == 0.0 => cap,
        Some(cap) if l > 0.0 => l.min(cap),
        _ => l,
    }
}

/// rules-complete.md FINE-23: the `offence` action: id from the first number (ignored unless 0..13), hold from the second else 0.
/// FINE-24: the console cheat `police.report_offence <id> [timeout]` is the same report.
pub fn offence_action(id: i32, hold: Option<f32>) -> Option<(usize, f32)> {
    if (0..=13).contains(&id) { Some((id as usize, hold.unwrap_or(0.0))) } else { None }
}

/// rules-complete.md FINE-23: `weigh_req` with `r = rand / 32767` and `p = 0.6`: weigh required when the vehicle qualifies and `r < p`.
pub fn weigh_required(qualifies: bool, r: f32) -> bool {
    qualifies && r < 0.6
}

/// rules-complete.md FINE-25: the mandatory-break report (id 1, hold 0): mode not car, overdue, and the country flag true.
/// tolls-enforcement-complete.md FINE25 and O13 mandatory break (1) report.
pub fn break_offence(car_mode: bool, overdue: bool, country_flag: Option<bool>) -> bool {
    !car_mode && overdue && country_flag == Some(true)
}

/// rules-complete.md FINE-26 (RUN RQ-1211-RT2): the camera tolerance is the class default 0.1; no stock `speed_camera` unit sets one.
pub const CAMERA_TOLERANCE: f32 = 0.1;

/// rules-complete.md FINE-26: the hookup camera threshold `(1 + tolerance) * lane limit`; a missing limit never fires.
pub fn camera_threshold(tolerance: f32, lane_limit: Option<f32>) -> Option<f32> {
    lane_limit.map(|l| (1.0 + tolerance) * l)
}

/// rules-complete.md FINE-27: the camera fires when `threshold <= |v| <= max speed` and the heading agrees (flipped by the
/// reverse flag); the overspeed is `| |v| - L |`, 0 when `L <= 0`.
pub fn camera_fires(threshold: f32, max_speed: f32, v: f32, heading_agrees: bool, reverse_flag: bool) -> bool {
    let a = v.abs();
    threshold <= a && a <= max_speed && (heading_agrees != reverse_flag)
}

pub fn camera_overspeed(v: f32, truck_limit: f32) -> f32 {
    if truck_limit <= 0.0 { 0.0 } else { (v.abs() - truck_limit).abs() }
}

/// rules-complete.md FINE-28: a police car joins the list when the player is in its trigger, the height difference is below
/// `vertical_distance_limit`, the relative speed below `relative_speed_limit` (when above 0) and the cone test passes (when the cone
/// value is above -1).
pub fn police_joins(in_trigger: bool, dz: f32, vertical_limit: f32, rel_speed: f32, rel_limit: f32, cone: f32, forward_dot: f32) -> bool {
    in_trigger && dz < vertical_limit && (rel_limit <= 0.0 || rel_speed < rel_limit) && (cone <= -1.0 || forward_dot >= cone)
}

/// rules-complete.md FINE-29: the car leaves the list when the test fails.
pub fn police_leaves(listed: bool, still_passes: bool) -> bool {
    listed && !still_passes
}

/// rules-complete.md FINE-28: alert time counts down by dt; at 0 the light flag clears.
/// tolls-enforcement-complete.md O6 police alert: light flag on while the alert time runs.
pub fn alert_frame(alert: f32, dt: f32) -> (f32, bool) {
    if alert > 0.0 { let a = (alert - dt).max(0.0); (a, a > 0.0) } else { (0.0, false) }
}

/// rules-complete.md FINE-35: post-load fix-ups: the stored decrease rate is the reciprocal; a count of zero keeps no divisor.
pub fn reciprocal_rate(rate: f32) -> f32 {
    if rate > 0.0 { 1.0 / rate } else { 0.0 }
}

/// rules-complete.md FINE-41: the trigger hookup circle. Enter when `d2 < r^2` (strict); once inside, leave when `d2 > (r + 2)^2`.
pub fn hookup_circle(inside: bool, d2: f32, r: f32) -> bool {
    if inside { !(d2 > (r + 2.0) * (r + 2.0)) } else { d2 < r * r }
}

/// rules-complete.md FINE-41: a rectangle's coarse test: `d2 > (a/2)^2 + (b/2)^2` is outside, `d2 < min(a/2, b/2)^2` is inside,
/// else the finer test is needed.
pub fn hookup_rect_coarse(d2: f32, a: f32, b: f32) -> Option<bool> {
    let (ha, hb) = (a / 2.0, b / 2.0);
    if d2 > ha * ha + hb * hb { Some(false) } else if d2 < ha.min(hb).powi(2) { Some(true) } else { None }
}

/// rules-complete.md FINE-41: fire once per entry: the condition runs each frame; the first pass sets the fired flag.
pub fn fires_once(inside: bool, fired: bool, condition_passes: bool) -> (bool, bool) {
    if inside && !fired && condition_passes { (true, true) } else { (fired && inside, false) }
}

/// A handler's answer for FINE-42.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    Done,
    Pending,
    Failed,
}

/// rules-complete.md FINE-42: which action kinds run given the marks F (a condition failed) and E (an action failed): E on runs
/// only kind 3; else kind 2 only when F is on, every other kind only when F is off.
pub fn action_runs(kind: u8, f: bool, e: bool) -> bool {
    if e { kind == 3 } else if kind == 2 { f } else { !f }
}

/// rules-complete.md FINE-42: the `state` condition: no numbers passes when the count is above 0; with `a [b]` passes when
/// `a <= round(count) <= max(a, b)`.
pub fn state_condition(count: f32, range: Option<(i32, Option<i32>)>) -> bool {
    match range {
        None => count > 0.0,
        Some((a, b)) => {
            let r = (count + 0.5).floor() as i32;
            a <= r && r <= a.max(b.unwrap_or(a))
        }
    }
}

/// rules-complete.md FINE-42: `state add|remove NAME [n]` on a named-state list.
pub fn state_update(states: &mut Vec<(String, u32)>, add: bool, name: &str, n: Option<u32>) {
    let pos = states.iter().position(|(s, _)| s == name);
    if add {
        let n = n.unwrap_or(1);
        match pos {
            Some(p) => states[p].1 = states[p].1.saturating_add(n),
            None => states.push((name.to_string(), n)),
        }
    } else if let Some(p) = pos {
        let n = n.unwrap_or(u32::MAX);
        if states[p].1 > n { states[p].1 -= n } else { states.remove(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fine_01_to_10_reporting() {
        // rules-complete.md FINE-01, FINE-08, FINE-09, FINE-10.
        assert_eq!(report_kind(3), Report::Attempt);
        assert_eq!(report_kind(6), Report::Active);
        assert!(!report_accepted(false, false, false, 3));
        assert!(!report_accepted(true, true, false, 3));
        assert!(!report_accepted(true, false, true, 5) && report_accepted(true, false, true, 3));
        assert_eq!(statistic_slot(0), Some("crash"));
        assert_eq!(statistic_slot(5), Some("red_light"));
        assert_eq!(statistic_slot(3), None);
        assert!(stores_overspeed(6) && stores_long_trailer(8) && !stores_long_trailer(6));
        assert_eq!(overspeed_label(5.0, 0.621371), 11);
    }

    #[test]
    fn fine_02_05_07_attempt() {
        // rules-complete.md FINE-02, FINE-05, FINE-07: draw against the two probability tables.
        assert!(fined(0.69, 0, false) && !fined(0.71, 0, false));
        assert!(fined(0.9, 0, true) && !fined(1.0, 0, true));
        assert!(!fined(0.0, 6, false), "id 6 never fines without police");
        assert!(fined(0.5, 6, true));
        assert!(police_near(Some(0), 0, &[(5, false)]), "none-region item: list non-empty");
        assert!(!police_near(Some(0), 0, &[]));
        assert!(police_near(Some(3), 0, &[(3, true)]) && !police_near(Some(3), 0, &[(3, false), (4, true)]));
        assert_eq!(ITEM_SEARCH_M, [60.0, 250.0]);
    }

    #[test]
    fn fine_03_04_timers() {
        // tolls-enforcement-complete.md A4 inactive timer drains 0.1 per second (5.0 to 4.0 over 10 s)
        // rules-complete.md FINE-03, FINE-04: id 6 active, check delay 60 s.
        let mut t = Timer { t: 0.0, hold: 100.0, active: true };
        assert!(!timer_frame(&mut t, 6, 59.0, false, 0.0));
        assert!(timer_frame(&mut t, 6, 1.0, false, 0.0));
        assert_eq!((t.t, t.hold), (0.0, 0.0));
        // police branch: listed, cooldown clear, 3 s.
        let mut t = Timer { t: 0.0, hold: 100.0, active: true };
        assert!(timer_frame(&mut t, 6, 3.0, true, 0.0));
        let mut t = Timer { t: 0.0, hold: 100.0, active: true };
        assert!(!timer_frame(&mut t, 6, 3.0, true, 5.0), "cooldown blocks the police branch");
        // inactive drains ten times slower.
        let mut t = Timer { t: 5.0, hold: 0.0, active: false };
        timer_frame(&mut t, 6, 10.0, false, 0.0);
        assert!((t.t - 4.0).abs() < 1e-6);
        assert_eq!(cooldown_frame(25.0, 1.0), 24.0);
        assert_eq!(attempt_overspeed(6, 20.0, 25.0), Some(5.0));
        assert_eq!(attempt_overspeed(1, 20.0, 25.0), None);
        assert_eq!(attempt_overspeed(6, 0.0, 25.0), None);
        assert_eq!((CHECK_DELAY.len(), COOLDOWN_S, POLICE_ALERT_S), (9, 25.0, 5.0));
    }

    #[test]
    fn fine_02_amount() {
        // rules-complete.md FINE-02: level 0, no police: 250 * 0.2 = 50, rounded up to 60.
        assert_eq!(fine_amount(2, 0, false, 0.0), 60);
        assert_eq!(fine_amount(0, 20, true, 0.0), 1800, "k capped at 1, doubled by police");
        assert_eq!(fine_amount(3, 0, false, 5.555556), (((200.0f32 * 0.2 * 1.877f32.powf(2.0)) / 20.0).ceil() * 20.0) as i64);
        assert_eq!(fine_amount(3, 0, false, 100.0) % 20, 0);
    }

    #[test]
    fn fine_11_to_14_paid() {
        // rules-complete.md FINE-11, FINE-12, FINE-13, FINE-14.
        assert!(bus_penalty(3, true) && !bus_penalty(3, false) && !bus_penalty(7, true) && bus_penalty(0, true));
        assert!(first_overdraft(10, -5) && !first_overdraft(-1, -5));
        let mut log = OffenceLog::default();
        log.add(7, 3, 200);
        log.add(9, 3, 100);
        assert_eq!((log.count[3], log.sum[3], log.entries.len()), (2, 300, 2));
        assert!(transaction_coded(12) && !transaction_coded(13));
    }

    #[test]
    fn fine_15_to_22_sources() {
        // rules-complete.md FINE-15, FINE-16, FINE-17, FINE-18, FINE-19, FINE-20, FINE-21.
        assert_eq!(speeding_fires(20.0, 22.2, true), None, "T = max(22, 22.2352)");
        assert!((speeding_fires(20.0, 22.3, true).unwrap() - 2.3).abs() < 1e-5);
        assert_eq!(speeding_fires(0.0, 99.0, true), None);
        assert_eq!(speeding_fires(-1.0, 99.0, true), None);
        assert_eq!(speeding_fires(30.0, 40.0, false), None);
        assert!(wrong_way_fires(true, 6.0, false) && !wrong_way_fires(true, 5.0, false) && !wrong_way_fires(true, 6.0, true));
        assert!(no_lights_fires(5.0, true, false, false, true) && !no_lights_fires(5.0, true, false, true, true));
        assert_eq!(illegal_trailer(true, 2), Some(true));
        assert_eq!(illegal_trailer(true, 0), None);
        assert_eq!(red_light_update(None, 5.0, 1.0), Some(5.0));
        assert_eq!(red_light_update(None, 5.0, 0.0), None);
        assert_eq!(red_light_update(Some(9.0), 4.0, 0.0), Some(4.0));
        assert!(red_light_fires(-8.0, 8.0) && !red_light_fires(0.0, 8.0));
        assert!(crash_reports(1, false, 5.0, 3.0, 2.0, 1.0));
        assert!(!crash_reports(7, false, 5.0, 3.0, 2.0, 1.0) && !crash_reports(1, true, 5.0, 3.0, 2.0, 1.0));
        assert!(!crash_reports(1, false, 0.5, 3.0, 2.0, 1.0) && !crash_reports(1, false, 5.0, 1.0, 2.0, 1.0));
        assert!(!crash_reports(1, false, 5.0, 3.0, 0.5, 1.0));
        assert_eq!(CRASH_LIST_S, 9.0);
        assert_eq!(store_limit(f32::MAX, None), 0.0);
        assert_eq!(store_limit(-1.0, None), -1.0);
        assert_eq!(store_limit(0.0, Some(24.0)), 24.0);
        assert_eq!(store_limit(30.0, Some(24.0)), 24.0);
    }

    #[test]
    fn fine_23_to_27_actions() {
        // tolls-enforcement-complete.md FINE25, O13 mandatory break report
        // rules-complete.md FINE-23, FINE-24, FINE-25, FINE-26, FINE-27.
        assert_eq!(offence_action(3, Some(5.0)), Some((3, 5.0)));
        assert_eq!(offence_action(14, None), None);
        assert_eq!(offence_action(9, None), Some((9, 0.0)));
        assert!(weigh_required(true, 0.59) && !weigh_required(true, 0.6) && !weigh_required(false, 0.0));
        assert!(break_offence(false, true, Some(true)) && !break_offence(true, true, Some(true)) && !break_offence(false, true, None));
        assert_eq!(camera_threshold(0.1, Some(20.0)), Some(22.0));
        assert_eq!(camera_threshold(0.1, None), None);
        assert!(camera_fires(22.0, 60.0, 30.0, true, false) && !camera_fires(22.0, 60.0, 21.0, true, false));
        assert!(!camera_fires(22.0, 60.0, 30.0, true, true), "reverse flag flips the direction");
        assert_eq!(camera_overspeed(30.0, 20.0), 10.0);
        assert_eq!(camera_overspeed(30.0, 0.0), 0.0);
    }

    #[test]
    fn fine_28_29_35_police() {
        // tolls-enforcement-complete.md B4 no border checkpoint source: offence 10 has a 0 fine
        // tolls-enforcement-complete.md O6 police alert countdown
        // rules-complete.md FINE-33 compiled police_data values and FINE-36 14-entry arrays (constants asserted below)
        // rules-complete.md FINE-28, FINE-29, FINE-35.
        assert!(police_joins(true, 1.0, 5.0, 2.0, 10.0, -1.0, 0.0));
        assert!(!police_joins(true, 6.0, 5.0, 2.0, 10.0, -1.0, 0.0));
        assert!(!police_joins(true, 1.0, 5.0, 12.0, 10.0, -1.0, 0.0));
        assert!(!police_joins(true, 1.0, 5.0, 2.0, 10.0, 0.5, 0.1));
        assert!(police_leaves(true, false) && !police_leaves(false, false));
        assert_eq!(alert_frame(5.0, 1.0), (4.0, true));
        assert_eq!(alert_frame(0.5, 1.0), (0.0, false));
        assert!((reciprocal_rate(10.0) - 0.1).abs() < 1e-7);
        assert_eq!((OFFENCES, PROBABILITY[3], AMOUNT[9], TIMER_DECREASE_RATE), (14, 1.0, 3000.0, 10.0));
        assert_eq!(AMOUNT[10], 0.0, "border offence 10 has a 0 fine");
    }

    #[test]
    fn fine_41_42_hookups_and_actions() {
        // rules-complete.md FINE-41, FINE-42.
        assert!(hookup_circle(false, 8.9, 3.0) && !hookup_circle(false, 9.0, 3.0));
        assert!(hookup_circle(true, 24.9, 3.0) && !hookup_circle(true, 25.1, 3.0));
        assert_eq!(hookup_rect_coarse(100.0, 4.0, 6.0), Some(false));
        assert_eq!(hookup_rect_coarse(1.0, 4.0, 6.0), Some(true));
        assert_eq!(hookup_rect_coarse(6.0, 4.0, 6.0), None);
        assert_eq!(fires_once(true, false, true), (true, true));
        assert_eq!(fires_once(true, true, true), (true, false));
        assert_eq!(fires_once(false, true, true), (false, false));
        assert!(action_runs(3, false, true) && !action_runs(1, false, true));
        assert!(action_runs(2, true, false) && !action_runs(2, false, false) && action_runs(1, false, false));
        assert!(state_condition(1.0, None) && !state_condition(0.0, None));
        assert!(state_condition(2.4, Some((2, Some(3)))) && !state_condition(4.0, Some((2, Some(3)))));
        let mut s = Vec::new();
        state_update(&mut s, true, "agri_check", None);
        state_update(&mut s, true, "agri_check", Some(2));
        assert_eq!(s[0].1, 3);
        state_update(&mut s, false, "agri_check", Some(1));
        assert_eq!(s[0].1, 2);
        state_update(&mut s, false, "agri_check", None);
        assert!(s.is_empty());
        assert_eq!(Done::Done, Done::Done);
    }
}
