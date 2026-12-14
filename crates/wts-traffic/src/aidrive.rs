//! Stock AI driving, the settled rules of traffic-complete 21 and 22 (speed integration, collision time, following a leader,
//! junction arbitration) as pure functions. Source of every rule: `A:/dev/wts-re/specs/traffic-complete.md`; ids are cited per
//! function (traffic-complete 21, 22). Open items stay open: the meaning of the time query inside 22.5 step 4 is an input
//! here (`Part::time_q`, the table fixed it per row), as are the 1 s reach query (`Part::reach_q`) and `a_eng`.

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Mover state: speed and the stored acceleration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoverState {
    pub v: f32,
    pub a: f32,
}

/// One speed update. `a_eng` is the engine acceleration function (22.2), `h = 2 (x y - w z)` of the vehicle orientation.
/// traffic-complete 21.2 [code, oracle 2160 of 2160]. `slope_coef` is vehicle_mass_slope_coef (1 [data]).
/// Replaces the older mover text (traffic-complete 21.7).
pub fn mover_step(st: MoverState, dt: f32, acc: f32, ts: f32, decel_limit: f32, a_eng: impl Fn(f32) -> f32, h: f32, slope_coef: f32) -> MoverState {
    let mut a_prev = st.a;
    let v = st.v;
    // Step 1: opposite sign, or either exactly 0.
    if a_prev * acc <= 0.0 {
        a_prev = 0.0;
    }
    if acc >= 0.0 {
        let g_along = -9.81 * slope_coef * h;
        let mut a_lim = (a_eng(v) + g_along - 0.1).min(a_eng(10.0));
        if v < 5.0 && a_lim < 1.0 {
            a_lim = a_lim.max(1.0 - v / 5.0);
        }
        let a = (a_prev + 4.0 * dt).min(a_lim);
        let v_new = v + a * dt;
        if v_new > ts - 0.001 {
            MoverState { v: ts, a: 0.0 }
        } else {
            MoverState { v: v_new, a }
        }
    } else {
        let a = acc.max(-decel_limit).max(a_prev - 9.0 * dt);
        let v_new = v + a.min(-0.001) * dt;
        if v_new <= ts + 0.001 {
            MoverState { v: ts, a: 0.0 }
        } else {
            MoverState { v: v_new, a }
        }
    }
}

/// Collision time in seconds, -1 for none. traffic-complete 21.3 [code, oracle 1008 of 1008].
/// Runs the stock function translated from the player's executable when built with one (`translated`), else this rule.
pub fn collision_time(a_o: f32, v: f32, a_l: f32, v_l: f32, gap: f32) -> f32 {
    crate::translated::collision_time(a_o, v, a_l, v_l, gap)
}

/// Our rule for [`collision_time`] (the fallback and the reference). The closing case divides as `(-1 / dv) x gap`: two roundings, one ulp from `gap / -dv` on some rows (measured on the oracle rows of `aidrive-ttc`, and 1008 of 1008 bit exact with it).
pub fn collision_time_clean(a_o: f32, v: f32, a_l: f32, v_l: f32, gap: f32) -> f32 {
    if gap <= 0.0 {
        return 0.0;
    }
    let da = a_l - a_o;
    let dv = v_l - v;
    if da >= 0.0 {
        if dv >= 0.0 { -1.0 } else { (-1.0 / dv) * gap }
    } else {
        let d = dv * dv - 2.0 * da * gap;
        if d < 0.0 { -1.0 } else { (-dv - d.sqrt()) / da }
    }
}

/// The closest-hit store of one vehicle update: no leader and the largest float at the start (traffic-complete 22.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Closest {
    pub has: bool,
    pub t: f32,
}

impl Closest {
    pub fn new() -> Closest {
        Closest { has: false, t: f32::MAX }
    }
}

impl Default for Closest {
    fn default() -> Self {
        Closest::new()
    }
}

/// One leader and the own vehicle, for [`follow_leader`].
#[derive(Clone, Copy, Debug)]
pub struct FollowIn {
    pub v: f32,
    pub a_o: f32,
    /// Safety factor `s` of the own vehicle.
    pub s: f32,
    /// Margin of 20.3.
    pub e: f32,
    /// Distance to the leader and the leader's length (g = d - len - lerp(0.4, 1.3, s)).
    pub d: f32,
    pub len_lead: f32,
    pub v_lead: f32,
    pub a_lead: f32,
    /// The leader's side value (0 = in lane).
    pub side: i32,
    /// Own mode nibble (4 bits of the own state word).
    pub nibble: u32,
    /// Own state bit 35 (set: no time-gap step).
    pub bit35: bool,
    pub ts: f32,
    pub acc: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowOut {
    pub ts: f32,
    pub acc: f32,
    /// `Req(vt, distance)` of 20.2 to issue, if any.
    pub request: Option<(f32, f32)>,
    pub held_up: bool,
    pub lowered: bool,
    pub tight: bool,
    pub closest: Closest,
}

/// Following one leader. traffic-complete 21.4 with the correction of 22.1 (raw gap for the time gap, the held-up test and the
/// closest-hit store; `gap_e` for the request). The stopped-obstacle step for a leader under 5 km/h (21.4 last item) is not here.
/// Also traffic-complete 21.7 (corrections to the older follow text).
pub fn follow_leader(i: &FollowIn, closest: Closest) -> FollowOut {
    let g = i.d - i.len_lead - lerp(0.4, 1.3, i.s);
    let gap_e = g - i.e;
    let mut o = FollowOut { ts: i.ts, acc: i.acc, request: None, held_up: false, lowered: false, tight: false, closest };
    let side_or_mode = i.nibble == 1 || i.side == 0;
    if gap_e <= 0.0 {
        o.request = Some((if g >= 0.0 { i.v_lead * 0.9 } else { 0.0 }, 0.0));
        o.held_up = side_or_mode;
        o.tight = g <= 0.6 * i.e;
        return o;
    }
    let t_g = collision_time(i.a_o, i.v, i.a_lead, i.v_lead, g);
    o.held_up = ((0.0..=3.5).contains(&t_g) || g < 20.0) && side_or_mode;
    if !i.bit35 {
        let dg = (lerp(0.6, 2.0, i.s) * i.v_lead).max(i.e);
        let target = if g <= 0.8 * dg {
            Some(0.9 * i.v_lead)
        } else if g < 1.3 * dg {
            Some(i.v_lead)
        } else {
            None
        };
        if let Some(tg) = target {
            if tg < o.ts {
                o.ts = tg;
                o.acc = if i.v <= tg { o.acc.min(tg - i.v) } else { o.acc.min(-1.0) };
                o.lowered = true;
            }
        }
    }
    let better = t_g >= 0.0 && t_g < closest.t;
    if better || !closest.has {
        o.closest = Closest { has: true, t: if t_g >= 0.0 { t_g } else { f32::MAX } };
    }
    if !better && gap_e > 6.0 {
        return o;
    }
    let t = collision_time(i.a_o, i.v, i.a_lead, i.v_lead, gap_e);
    if t >= 0.0 {
        let x = (0.5 * t * t * i.a_lead + t * i.v_lead).max(0.0);
        let k = if i.a_lead <= 0.0 { 1.0 } else { 0.6 };
        let vt = (i.v_lead + t * i.a_lead * k).max(0.0);
        o.request = Some((vt, x + gap_e));
    }
    o
}

/// Class rank, classes 0..6. traffic-complete 22.3 [data in the program].
pub const RANK: [i32; 7] = [10, 9, 11, 12, 15, 7, 6];

/// One participant crossing a shared slot. traffic-complete 22.3.
#[derive(Clone, Copy, Debug, Default)]
pub struct Part {
    /// Priority word: class bits 16 to 19, level bits 0 to 15, bit 31 no priority.
    pub word: u32,
    /// Entry coordinate E, base coordinate R, wait offset W.
    pub e: f32,
    pub r: f32,
    pub w: f32,
    /// Time to cover E - R, and to cover the far end of the slot plus the vehicle's length.
    pub t_in: f32,
    pub t_out: f32,
    /// 1 AI vehicle, 2 the player's object.
    pub kind: u8,
    pub speed: f32,
    /// Length of the whole combination (22.10 item 2) and the slot span (slot field minus base).
    pub len: f32,
    pub slot_span: f32,
    /// Hold term (22.9): seconds nearly stopped.
    pub hold: f32,
    /// Results of the time query on this participant (22.5 step 4) and of the 1 s reach query (step 5).
    pub time_q: f32,
    pub reach_q: f32,
}

impl Part {
    pub fn class(&self) -> usize {
        ((self.word >> 16) & 15) as usize
    }
    pub fn level(&self) -> u32 {
        self.word & 0xffff
    }
    pub fn no_priority(&self) -> bool {
        self.word & 0x8000_0000 != 0
    }
    /// Distance to the slot, rel = E - R - W (22.3).
    pub fn rel(&self) -> f32 {
        self.e - self.r - self.w
    }
}

fn rank(p: &Part) -> i32 {
    RANK.get(p.class()).copied().unwrap_or(0)
}

/// cmp by rank of class, then level (22.4 step 2, 22.5 step 1): > 0 when `a` outranks `b`.
fn cmp(a: &Part, b: &Part) -> i32 {
    let d = rank(a) - rank(b);
    if d != 0 { d.signum() } else { (a.level() as i64 - b.level() as i64).signum() as i32 }
}

/// Outcome of one pair. "A goes" means B waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    AGoes,
    BGoes,
    NobodyWaits,
}

/// Modes 4 and 5. traffic-complete 22.4 [code, oracle 86016 of 86016].
pub fn arbitrate_45(a: &Part, b: &Part) -> Verdict {
    if a.no_priority() || b.no_priority() {
        return Verdict::NobodyWaits;
    }
    if a.class() == 6 || b.class() == 6 {
        let c = cmp(a, b);
        if c > 0 {
            return Verdict::AGoes;
        }
        if c < 0 {
            return Verdict::BGoes;
        }
    }
    let adj = if a.kind == 2 { -b.len } else if b.kind == 2 { a.len } else { 0.0 };
    let b_nearer = adj + b.e < a.e;
    let (f, s) = if b_nearer { (b, a) } else { (a, b) };
    let bias = if s.kind == 2 { 1.5 } else if f.kind == 2 { -0.5 } else { 0.5 };
    let flip = bias + f.t_in < s.t_in;
    // First-listed F goes unless flipped? Spec: B first-listed (nearer) -> A goes; A first-listed -> B goes; flip reverses.
    let a_goes = (b_nearer) != flip;
    if a_goes { Verdict::AGoes } else { Verdict::BGoes }
}

/// Modes 1 and 3 (and 0). `mode3` selects the mode 3, 4, 5 form of the order test. traffic-complete 22.5 [code, oracle 294912 of
/// 294912] with the hold term of 22.9 in step 5. Reading note: step 4's second bullet falls through to the third when it fails.
pub fn arbitrate_13(a: &Part, b: &Part, mode3: bool) -> Verdict {
    let c = cmp(a, b);
    let (h, l, h_is_a) = if c > 0 { (a, b, true) } else { (b, a, false) };
    let who = |h_goes: bool| if h_goes == h_is_a { Verdict::AGoes } else { Verdict::BGoes };
    let mut h_goes = false;
    let mut l_goes = false;
    // Step 2.
    let c5 = |p: &Part| p.class() == 5 || p.class() == 6;
    if h.class() == 6 || l.class() == 6 || (c5(h) && c5(l)) {
        let c2 = cmp(h, l);
        if c2 > 0 {
            h_goes = true;
        } else if c2 < 0 {
            l_goes = true;
        }
    }
    if !h_goes && !l_goes {
        // Step 3: continue only when E_L >= 5 or t_in(H) <= t_out(L) + 2.
        if !(l.e >= 5.0 || h.t_in <= l.t_out + 2.0) {
            return Verdict::NobodyWaits;
        }
        let spd = h.speed;
        let rel_h = h.rel();
        let rel_l = l.rel();
        let dec = if spd == 0.0 || h.no_priority() {
            rel_h <= 5.0
        } else if rel_h > 0.0 && l.time_q < rel_h / spd {
            true
        } else if mode3 {
            (l.e - (h.e + h.len)) < 5.0 || l.time_q < (h.slot_span + h.e) / spd + 0.5 || l.r < (h.len + h.e) - spd * l.t_in
        } else {
            l.t_in < (h.slot_span + h.e + h.len) / spd
        };
        if dec {
            if rel_l <= 0.0 {
                l_goes = true;
            } else if rel_h <= 0.0 {
                h_goes = true;
            } else {
                let s_h = h.reach_q < rel_h;
                let s_l = l.reach_q < rel_l;
                if s_h != s_l {
                    if s_l { h_goes = true } else { l_goes = true }
                } else if !s_h {
                    if rel_h <= rel_l { h_goes = true } else { l_goes = true }
                } else if h.no_priority() {
                    if l.t_in <= h.t_in || h.hold > 0.0 { l_goes = true } else { h_goes = true }
                } else if l.no_priority() {
                    h_goes = true;
                } else if h.t_in <= l.t_out || rel_h < h.speed * (l.t_in + 2.0) {
                    h_goes = true;
                } else {
                    l_goes = true;
                }
            }
        }
    }
    match (h_goes, l_goes) {
        (true, false) => who(true),
        (false, true) => who(false),
        _ => Verdict::NobodyWaits,
    }
}

/// Hold term update each tick. traffic-complete 22.9 [code, measured]: threshold 0.2 m/s.
pub fn hold_step(hold: f32, dt: f32, speed: Option<f32>) -> f32 {
    match speed {
        Some(v) if v < 0.2 => hold + dt,
        _ => 0.0,
    }
}

/// Whole-combination length from the extents chain. traffic-complete 22.10 item 2: F(v) = -front(v) without a unit ahead, else
/// F(ahead) + hitch(ahead); Rr(v) = rear(v) without a trailer, else Rr(trailer) + hitch(v); len = F + Rr. `chain` is the units
/// from the first to the last as (front extent (negative), rear extent, hitch).
pub fn combination_len(chain: &[(f32, f32, f32)]) -> f32 {
    let Some(&(front, _, _)) = chain.first() else { return 0.0 };
    // Front distance of the vehicle at index `me`: walk ahead to the first unit.
    let f_of = |me: usize| -> f32 {
        let mut f = -front;
        for u in &chain[..me] {
            f += u.2;
        }
        f
    };
    let me = 0;
    let mut rr = chain.last().map(|u| u.1).unwrap_or(0.0);
    for u in &chain[me..chain.len() - 1] {
        rr += u.2;
    }
    f_of(me) + rr
}

/// Conflict mode from the record. traffic-complete 22.10 item 1 [code, read]. `classes` is the priority class of each entry's
/// curve in order. `mode5_test` is the result of the mode 5 conditions (the geometry test is described, not formula-checked).
/// Mode 2 objects are skipped by the pair arbitration (traffic-complete 22.7).
pub fn conflict_mode(flag_bits: u32, classes: &[u32], mode5_test: impl Fn() -> bool) -> u32 {
    if flag_bits & (1 << 16) != 0 {
        return 2;
    }
    if flag_bits & (1 << 17) != 0 {
        let first = classes.first().copied();
        if classes.iter().all(|c| Some(*c) == first) {
            return 4;
        }
        return if classes.len() == 2 && mode5_test() { 5 } else { 3 };
    }
    if flag_bits & (1 << 18) != 0 { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(class: u32, kind: u8) -> Part {
        Part { word: class << 16, e: 5.0, t_in: 1.0, kind, ..Default::default() }
    }

    #[test]
    fn mover_anchor_row_of_21_2() {
        // traffic-complete 21.2: v 10, a_prev 0, acc 2, ts 30, a_eng 4 (a_eng(10) 3), level: a 0.4, v 10.04.
        let a_eng = |v: f32| if v == 10.0 { 3.0 } else { 4.0 };
        let o = mover_step(MoverState { v: 10.0, a: 0.0 }, 0.1, 2.0, 30.0, 9.0, a_eng, 0.0, 1.0);
        assert!((o.a - 0.4).abs() < 1e-6 && (o.v - 10.04).abs() < 1e-5, "{o:?}");
        // Snap to the target.
        let o = mover_step(MoverState { v: 10.0, a: 0.0 }, 0.1, 2.0, 10.02, 9.0, a_eng, 0.0, 1.0);
        assert_eq!(o, MoverState { v: 10.02, a: 0.0 });
        // Braking: a = max(acc, -limit, a_prev - 9 dt); a_prev 0 -> -0.9 for acc -5.
        let o = mover_step(MoverState { v: 25.0, a: 0.0 }, 0.1, -5.0, 3.0, 9.0, a_eng, 0.0, 1.0);
        assert!((o.a + 0.9).abs() < 1e-6 && (o.v - 24.91).abs() < 1e-4, "{o:?}");
        // Opposite sign resets the stored acceleration.
        let o = mover_step(MoverState { v: 25.0, a: -8.0 }, 0.1, 3.0, 30.0, 9.0, a_eng, 0.0, 1.0);
        assert!((o.a - 0.4).abs() < 1e-6);
    }

    #[test]
    fn solver_of_21_3() {
        // traffic-complete 21.3.
        assert_eq!(collision_time(0.0, 5.0, 0.0, 0.0, 0.0), 0.0);
        assert_eq!(collision_time(0.0, 5.0, 0.0, 10.0, 6.0), -1.0);
        assert!((collision_time(0.0, 5.0, 0.0, 0.5, 5.0) - 1.1111).abs() < 1e-4);
        // da < 0: the earlier root, (-dv - sqrt(dv^2 - 2 da g)) / da: v 30, leader at rest braking -2, gap 6 -> 0.2 s.
        assert!((collision_time(0.0, 30.0, -2.0, 0.0, 6.0) - 0.2).abs() < 0.01);
    }

    #[test]
    fn follow_anchor_of_21_4_and_22_1() {
        // traffic-complete 22.1 (no leader: the largest float at the start); traffic-complete 21.7 (follow text corrections).
        // traffic-complete 21.4 example: v 5, v_l 0.5, d 6, s 0 -> gap_e 5.0, t 1.1111, request vt 0.5 over x + gap_e.
        let i = FollowIn { v: 5.0, a_o: 0.0, s: 0.0, e: 0.0, d: 6.0, len_lead: 0.6, v_lead: 0.5, a_lead: 0.0, side: -1, nibble: 0, bit35: false, ts: 30.0, acc: 5.0 };
        let o = follow_leader(&i, Closest::new());
        let (vt, dist) = o.request.unwrap();
        assert!((vt - 0.5).abs() < 1e-5 && (dist - (1.1111 * 0.5 + 5.0)).abs() < 1e-3, "{o:?}");
        assert!(!o.held_up, "side -1: not held up");
        assert!(o.closest.has && (o.closest.t - 1.1111).abs() < 1e-3);
        // Side value 0 sets the held-up bit.
        assert!(follow_leader(&FollowIn { side: 0, ..i }, Closest::new()).held_up);
        // gap_e <= 0: Req(0.9 v_lead, 0), tight at g <= 0.6 e.
        let o = follow_leader(&FollowIn { d: 1.5, e: 1.0, ..i }, Closest::new());
        assert_eq!(o.request, Some((0.45, 0.0)));
        assert!(o.tight);
        // 22.1: a farther leader (gap_e > 6) that is not the closest hit makes no request.
        let o = follow_leader(&FollowIn { d: 100.0, v_lead: 20.0, v: 5.0, ..i }, Closest { has: true, t: 1.0 });
        assert_eq!(o.request, None);
    }

    #[test]
    fn arbitration_45_worked_examples_of_22_4() {
        // traffic-complete 22.3, 22.4: both class 0, equal E 5, t_in 1, kinds 1: B goes, A waits.
        assert_eq!(arbitrate_45(&p(0, 1), &p(0, 1)), Verdict::BGoes);
        // With kind(A) = 2 same inputs: bias -0.5, flip, A goes.
        assert_eq!(arbitrate_45(&p(0, 2), &p(0, 1)), Verdict::AGoes);
        // Bit 31 on either side: nobody waits.
        let mut a = p(0, 1);
        a.word |= 0x8000_0000;
        assert_eq!(arbitrate_45(&a, &p(0, 1)), Verdict::NobodyWaits);
        // Class 6 yields to every other class.
        assert_eq!(arbitrate_45(&p(6, 1), &p(0, 1)), Verdict::BGoes);
        assert_eq!(arbitrate_45(&p(0, 1), &p(6, 1)), Verdict::AGoes);
    }

    #[test]
    fn arbitration_13_rules_of_22_5() {
        // traffic-complete 22.3, 22.5: step 3, E_L >= 5 fails and H arrives more than 2 s after L clears: nobody waits.
        let mut h = p(3, 1);
        let mut l = p(0, 1);
        h.speed = 5.0;
        h.t_in = 9.0;
        l.e = 3.0;
        l.t_out = 2.0;
        assert_eq!(arbitrate_13(&h, &l, false), Verdict::NobodyWaits);
        // Rank: class 3 (11) over class 0 (10); both far from the slot (relH 8, relL 8) with reach 1 and 6 -> sH false, sL false
        // gives H goes iff relH <= relL.
        let mut h = p(3, 1);
        let mut l = p(0, 1);
        h.e = 8.0;
        l.e = 8.0;
        h.speed = 5.0;
        h.time_q = 0.5;
        l.time_q = 0.5;
        h.reach_q = 1.0;
        l.reach_q = 1.0;
        h.t_in = 1.0;
        l.t_in = 1.0;
        assert_eq!(arbitrate_13(&h, &l, false), Verdict::AGoes);
        assert_eq!(arbitrate_13(&l, &h, false), Verdict::BGoes);
        // Step 5, both true, H without priority: L goes when t_in(L) <= t_in(H) or hold(H) > 0 (22.9).
        let mut h = p(0, 1);
        h.word = 0x8000_0000 | (5 << 16);
        let mut l = p(0, 1);
        l.word = 0;
        // H must be the higher: give H the larger rank by class 4 (15).
        h.word = 0x8000_0000 | (4 << 16);
        h.e = 4.0;
        l.e = 8.0;
        h.speed = 5.0;
        h.reach_q = 1.0;
        l.reach_q = 1.0;
        h.t_in = 1.0;
        l.t_in = 5.0;
        h.hold = 0.0;
        assert_eq!(arbitrate_13(&h, &l, false), Verdict::AGoes, "H goes: L arrives later");
        h.hold = 0.05;
        assert_eq!(arbitrate_13(&h, &l, false), Verdict::BGoes, "L goes: H has been stopped");
    }

    #[test]
    fn hold_term_of_22_9() {
        // traffic-complete 22.9: hold grows while below 0.2 m/s, else 0; no vehicle: 0.
        assert!((hold_step(0.1, 0.1, Some(0.1)) - 0.2).abs() < 1e-6);
        assert_eq!(hold_step(0.4, 0.1, Some(0.2)), 0.0);
        assert_eq!(hold_step(0.4, 0.1, None), 0.0);
    }

    #[test]
    fn mode_and_extents_of_22_10() {
        // traffic-complete 22.7: mode 2 is its own value, skipped by the pair arbitration.
        // traffic-complete 22.10 item 1.
        assert_eq!(conflict_mode(1 << 16, &[0], || true), 2);
        assert_eq!(conflict_mode(1 << 17, &[1, 1, 1], || false), 4);
        assert_eq!(conflict_mode(1 << 17, &[1, 2], || true), 5);
        assert_eq!(conflict_mode(1 << 17, &[1, 2], || false), 3);
        assert_eq!(conflict_mode(1 << 17, &[1, 2, 1], || true), 3);
        assert_eq!(conflict_mode(1 << 18, &[], || false), 1);
        assert_eq!(conflict_mode(0, &[], || false), 0);
        // Item 2: a car -0.99 and 3.86 alone is 4.85 long; a tractor (-1.29) with a trailer (rear 6.0, hitch 5.0) is 1.29 + 5.0 + 6.0.
        assert!((combination_len(&[(-0.99, 3.86, 0.0)]) - 4.85).abs() < 1e-5);
        assert!((combination_len(&[(-1.29, 7.19, 5.0), (-0.5, 6.0, 0.0)]) - 12.29).abs() < 1e-4);
    }
}
