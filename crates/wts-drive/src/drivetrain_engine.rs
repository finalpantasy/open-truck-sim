//! Engine load-time rules and engine braking (truck-drivetrain 3.1, 3.2, 3.8).
//! Parity: truck-physics-complete 3.1, 3.2, 3.4, 3.5, 3.6, 3.8.
//!
//! The load-time corrections are pure functions of the raw data-file numbers so
//! the data reader can call them. Open: the electric engine-brake helper `X`
//! (the caller passes it), and the use of the unnamed engine value.

/// Engine kind from the data file's `type`: anything but electric or petrol is diesel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Diesel,
    Petrol,
    Electric,
}

/// Raw type ids as the oracle tables carry them (hashes of the type names).
pub fn kind_from_id(id: u64) -> Kind {
    match id {
        1546892239623 => Kind::Electric,
        1796882428 => Kind::Petrol,
        _ => Kind::Diesel,
    }
}

/// The torque table: one sample every 100 rev/min from 0, linear between
/// points, ends held, fractions clamped to 0..1, two points at one rpm: the
/// first in file order wins, no points: 1.0. `samples` is the table length.
pub fn fill_curve(points: &[(f32, f32)], samples: usize) -> Vec<f32> {
    let mut pts: Vec<(f32, f32)> = points.iter().map(|p| (p.0, p.1.clamp(0.0, 1.0))).collect();
    pts.sort_by(|a, b| a.0.total_cmp(&b.0)); // stable: file order kept among equals
    pts.dedup_by(|later, first| later.0 == first.0);
    (0..samples)
        .map(|i| {
            let rpm = i as f32 * 100.0;
            match pts.as_slice() {
                [] => 1.0,
                [only] => only.1,
                p if rpm <= p[0].0 => p[0].1,
                p if rpm >= p[p.len() - 1].0 => p[p.len() - 1].1,
                p => {
                    let k = p.partition_point(|q| q.0 <= rpm) - 1;
                    let (a, b) = (p[k], p[k + 1]);
                    a.1 + (b.1 - a.1) * (rpm - a.0) / (b.0 - a.0)
                }
            }
        })
        .collect()
}

/// Table scale from the drivetrain loss: `max(0, T - L) / T`, nothing unless both are above 0.
pub fn loss_scale(t_max: f32, loss: f32) -> f32 {
    if t_max > 0.0 && loss > 0.0 { (t_max - loss).max(0.0) / t_max } else { 1.0 }
}

/// The secondary torque map is active for `0 < g <= secondary_torque_gear_ratio` (inclusive).
/// `g` is the signed ratio of the current gear: never in reverse or neutral.
pub fn secondary_active(g: f32, secondary_gear_ratio: f32) -> bool {
    g > 0.0 && g <= secondary_gear_ratio
}

/// Raw engine numbers; `None` is a field the file does not carry.
#[derive(Debug, Clone, Copy)]
pub struct RawEngine {
    pub kind: Kind,
    pub torque: f32,
    pub secondary_torque: f32,
    pub volume: f32,
    pub resistance_torque: f32,
    pub rpm_idle: f32,
    pub rpm_limit: f32,
    pub hysteresis: f32,
    pub rpm_limit_neutral: f32,
    pub hysteresis_neutral: f32,
    pub low_gear_down: f32,
    pub power_up: f32,
    pub cold_start_rpm: f32,
    pub flywheel_inertia: f32,
    pub drivetrain_loss: f32,
    /// The engine value with no data-file name; below 0 it takes its default.
    pub unnamed: f32,
    pub engine_brake_positions: u32,
    /// Number of `auxiliary_brakes` entries (0 when none).
    pub auxiliary_brakes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Engine {
    pub kind: Kind,
    pub torque: f32,
    pub resistance_torque: f32,
    pub rpm_idle: f32,
    pub rpm_limit_neutral: f32,
    pub hysteresis: f32,
    pub hysteresis_neutral: f32,
    pub low_gear_down: f32,
    pub power_up: f32,
    pub engine_brake_positions: u32,
    pub volume: f32,
    pub unnamed: f32,
    pub cold_start_rpm: f32,
    pub flywheel_inertia: f32,
    pub drivetrain_loss: f32,
}

/// Load-time corrections (3.2 and the 2026-12-10 additions).
pub fn validate(r: &RawEngine) -> Engine {
    let torque = if r.torque <= 0.0 { 2000.0 } else { r.torque };
    let volume = match r.kind {
        Kind::Electric if r.volume <= 0.0 => 1.0,
        Kind::Electric => r.volume,
        Kind::Petrol if r.volume <= 0.8 => 2.0,
        _ if r.volume <= 0.8 => 12.0,
        _ => r.volume,
    };
    let resistance_torque = if r.resistance_torque < 0.0 { 20.0 * volume } else { r.resistance_torque };
    let flywheel_inertia = if r.flywheel_inertia < 0.0 { 4.071505 * (volume / 12.0).max(0.2) } else { r.flywheel_inertia };
    let rpm_idle = r.rpm_idle.clamp(0.0, 1200.0);
    let band = |v: f32| v.clamp(rpm_idle, r.rpm_limit.max(rpm_idle));
    let mut loss = r.drivetrain_loss;
    if loss < 0.0 || loss >= torque || (r.secondary_torque > 0.0 && loss >= r.secondary_torque) {
        loss = 0.0;
    }
    Engine {
        kind: r.kind,
        torque,
        resistance_torque,
        rpm_idle,
        rpm_limit_neutral: band(r.rpm_limit_neutral),
        hysteresis: r.hysteresis.max(0.0),
        hysteresis_neutral: r.hysteresis_neutral.max(0.0),
        low_gear_down: band(r.low_gear_down),
        power_up: band(r.power_up),
        engine_brake_positions: if r.auxiliary_brakes > 0 && r.auxiliary_brakes != r.engine_brake_positions { r.auxiliary_brakes } else { r.engine_brake_positions },
        volume,
        unnamed: if r.unnamed < 0.0 { if r.kind == Kind::Petrol { 2500.0 } else { 1150.0 } } else { r.unnamed },
        cold_start_rpm: r.cold_start_rpm.max(rpm_idle),
        flywheel_inertia,
        drivetrain_loss: loss,
    }
}

/// Engine brake torque (3.8). `level` is the brake level fraction 0..1, `p` the
/// clutch pedal, `idle_eff` the effective idle (idle plus cold addition).
/// Diesel and petrol: fade from idle to idle + 600 rev/min, zero while `p > 0`.
/// Electric engines brake too: `clamp(rpm / 100, 0, 1) * X * engine_brake * level`.
pub fn engine_brake(kind: Kind, rpm: f32, p: f32, level: f32, idle_eff: f32, t_max: f32, engine_brake: f32, electric_x: f32) -> f32 {
    match kind {
        // truck-drivetrain 3.8: "zero while `p > 0`" holds for every engine kind; brake-torque 9.3 only replaces the "zero for electric engines" clause.
        _ if p > 0.0 => 0.0,
        Kind::Electric => (rpm / 100.0).clamp(0.0, 1.0) * electric_x * engine_brake * level,
        _ => ((rpm - idle_eff) / 600.0).clamp(0.0, 1.0) * t_max * engine_brake * level,
    }
}


const RPM: f32 = 9.549296;

/// Effective idle speed in rev/min (3.4): `idle + c * (cold_start - idle)`, `c = clamp((90 - t_eng) * 0.014, 0, 1)`,
/// only when `cold_start > idle`. `t_eng` is the engine (oil) temperature in degrees C (N6.3).
/// Parity: truck-physics-complete 3.4 `[code]`.
pub fn idle_eff(idle: f32, cold_start: f32, t_eng: f32) -> f32 {
    if cold_start > idle {
        idle + ((90.0 - t_eng) * 0.014).clamp(0.0, 1.0) * (cold_start - idle)
    } else {
        idle
    }
}

/// Torque fraction at `rpm` from the 100 rev/min table: linear between the two samples around it, the last sample
/// held beyond the table (3.1 run-time lookup).
pub fn table_fraction(table: &[f32], rpm: f32) -> f32 {
    let at = rpm.max(0.0) / 100.0;
    let i = (at as usize).min(table.len() - 1);
    let j = (i + 1).min(table.len() - 1);
    table[i] + (table[j] - table[i]) * (at - i as f32).min(1.0)
}

/// Engine torque from throttle and lookup speed (3.6, wear N6.4 included). `w` is the lookup speed (rad/s),
/// `resistance` the data-file `resistance_torque`, `ktv` `thrust_characteristic_viscosity_factor`, `wear` the
/// summed engine damage `d` (clamped 0..1 here). A stalled engine below 2 m/s gives no torque in its turning
/// direction (`stalled`, `speed_ms`).
/// Parity: truck-physics-complete 3.6 `[code]`, N6.4 `[code]`.
pub fn engine_torque(
    table: &[f32],
    t_max: f32,
    resistance: f32,
    ktv: f32,
    u_eff: f32,
    w: f32,
    wear: f32,
    stalled: bool,
    speed_ms: f32,
) -> f32 {
    let rpm = (w * RPM).max(0.0);
    let t_full = t_max * table_fraction(table, rpm);
    let t_f = -(0.0015 * w.max(0.0) + 0.66) * resistance * ktv;
    let t_low = if t_full < t_f {
        t_f
    } else {
        (176.0 * t_max / (rpm + 0.1) + t_f).clamp(t_f, t_full)
    };
    let mut t = if u_eff <= 0.1 {
        t_f + (t_low - t_f) * 10.0 * u_eff
    } else {
        let x = (u_eff - 0.1) / 0.9;
        let s = 0.5 * (x + (std::f32::consts::FRAC_PI_2 * x).sin());
        t_low + s * (t_full - t_low)
    };
    if w < 0.0 {
        t += -0.01 * w * t_max;
    }
    t *= 1.0 - 0.4 * wear.clamp(0.0, 1.0);
    if stalled && speed_ms < 2.0 {
        t = if w > 0.0 {
            t.min(0.0)
        } else if w < 0.0 {
            t.max(0.0)
        } else {
            t
        };
    }
    t
}

/// A root of `f` on `[lo, hi]` by Ridders' method, tolerance `tol`, at most `max_iter` iterations. No sign change
/// over the interval returns `lo` (the setup search then gives 0.0001; truck-drivetrain Round 3).
fn ridders(f: impl Fn(f32) -> f32, mut lo: f32, mut hi: f32, tol: f32, max_iter: u32) -> f32 {
    let (mut fl, mut fh) = (f(lo), f(hi));
    if fl == 0.0 {
        return lo;
    }
    if fh == 0.0 {
        return hi;
    }
    if (fl > 0.0) == (fh > 0.0) {
        return lo;
    }
    let mut ans = f32::NAN;
    for _ in 0..max_iter {
        let mid = 0.5 * (lo + hi);
        let fm = f(mid);
        let s = (fm * fm - fl * fh).sqrt();
        if s == 0.0 {
            return if ans.is_nan() { mid } else { ans };
        }
        let new = mid + (mid - lo) * (if fl >= fh { 1.0 } else { -1.0 }) * fm / s;
        if (new - ans).abs() <= tol {
            return ans;
        }
        ans = new;
        let fnew = f(ans);
        if fnew == 0.0 {
            return ans;
        }
        if (fm > 0.0) != (fnew > 0.0) {
            lo = mid;
            fl = fm;
            hi = ans;
            fh = fnew;
        } else if (fl > 0.0) != (fnew > 0.0) {
            hi = ans;
            fh = fnew;
        } else {
            lo = ans;
            fl = fnew;
        }
        if (hi - lo).abs() <= tol {
            return ans;
        }
    }
    if ans.is_nan() { 0.5 * (lo + hi) } else { ans }
}

/// Neutral holding throttle `k_N` (3.5 step 1): the throttle in `[0.0001, 0.8]` where the 3.6 torque is zero at the
/// effective idle speed `idle_eff_rpm`. Tolerance 0.01, Ridders, 62 iterations.
/// Parity: truck-physics-complete 3.5 `[code]` (table `drivetrain-idleroot`).
pub fn holding_throttle_neutral(
    table: &[f32],
    t_max: f32,
    resistance: f32,
    ktv: f32,
    idle_eff_rpm: f32,
) -> f32 {
    let w = idle_eff_rpm / RPM;
    ridders(
        |u| engine_torque(table, t_max, resistance, ktv, u, w, 0.0, false, 0.0),
        0.0001,
        0.8,
        0.01,
        62,
    )
}

/// In-gear driveline load estimate `L` for `k_G` (truck-drivetrain Round 3, `[code]`):
/// `L = ((w / (D * g1)) * c_w * N_w + b * m * 9.81 * f_r) / D + c_w * w / g1`, `c_w = 0.1 * wheel_viscosity_factor`,
/// `g1 = min(forward[0], -reverse[0])`. `b` (truck-wide rolling factor, 5.5 in 5.5) and `m` come from helpers the
/// spec did not read: they are inputs.
/// Parity: truck-physics-complete 3.5 `[code]`.
pub fn in_gear_load(
    w_idle: f32,
    d: f32,
    g1: f32,
    wheel_viscosity_factor: f32,
    n_wheels: f32,
    b: f32,
    mass: f32,
    f_r: f32,
) -> f32 {
    let c_w = 0.1 * wheel_viscosity_factor;
    ((w_idle / (d * g1)) * c_w * n_wheels + b * mass * 9.81 * f_r) / d + c_w * w_idle / g1
}

/// In-gear holding throttle `k_G` (3.5 step 1): the throttle where the 3.6 torque at idle equals `load / g1`.
/// Parity: truck-physics-complete 3.5 `[code]` (table `drivetrain-idleroot-gear`).
pub fn holding_throttle_gear(
    table: &[f32],
    t_max: f32,
    resistance: f32,
    ktv: f32,
    idle_eff_rpm: f32,
    load: f32,
    g1: f32,
) -> f32 {
    let w = idle_eff_rpm / RPM;
    ridders(
        |u| engine_torque(table, t_max, resistance, ktv, u, w, 0.0, false, 0.0) - load / g1,
        0.0001,
        0.8,
        0.01,
        62,
    )
}

/// Idle governor throttle (3.5 step 1): `clamp(((idle_eff - rpm) * 0.1 + 1) * k, 0, min(10 k, 0.5))`.
/// `k` is `k_N` in neutral, `k_G` in gear, 0 for an electric engine.
/// Parity: truck-physics-complete 3.5 `[code]`.
pub fn idle_governor(idle_eff_rpm: f32, rpm: f32, k: f32) -> f32 {
    let v = ((idle_eff_rpm - rpm) * 0.1 + 1.0) * k;
    if v < 0.0 {
        0.0
    } else {
        v.min((10.0 * k).min(0.5))
    }
}

/// The rev limit and its hysteresis for this sub-step (3.5 step 3): `rpm_limit_neutral` in neutral below 2 m/s,
/// otherwise `rpm_limit`; hysteresis `rpm_limit_neutral_hysteresis` in neutral (any speed), else `rpm_limit_hysteresis`.
/// Parity: truck-physics-complete 3.5 `[code]`.
pub fn rev_limit(
    gear: i32,
    speed_ms: f32,
    limit: f32,
    limit_neutral: f32,
    hyst: f32,
    hyst_neutral: f32,
) -> (f32, f32) {
    let lim = if gear == 0 && speed_ms.abs() < 2.0 {
        limit_neutral
    } else {
        limit
    };
    (lim, if gear == 0 { hyst_neutral } else { hyst })
}

/// Engine numbers the effective throttle reads.
#[derive(Debug, Clone, Copy)]
pub struct ThrottleEngine {
    pub electric: bool,
    pub turbo: bool,
    pub volume: f32,
    pub rpm_limit: f32,
    pub rpm_limit_neutral: f32,
    pub hysteresis: f32,
    pub hysteresis_neutral: f32,
    pub no_adblue_power_limit: f32,
}

/// Per sub-step inputs of the effective throttle (3.5).
#[derive(Debug, Clone, Copy)]
pub struct ThrottleIn {
    pub gear: i32,
    pub speed_ms: f32,
    /// Driver pedal throttle.
    pub pedal: f32,
    /// Engine speed, rev/min.
    pub rpm: f32,
    pub idle_eff: f32,
    /// `k_N` / `k_G`.
    pub k_neutral: f32,
    pub k_gear: f32,
    /// Rev-limiter cut flag from the last sub-step.
    pub cut: bool,
    /// Effective throttle of the last sub-step.
    pub prev: f32,
    pub clutch_pedal: f32,
    /// AdBlue left (N7.2, `phys_n7::adblue_left`); 0 or less caps the throttle (step 4).
    pub adblue_left: f32,
    pub running: bool,
    pub h: f32,
}

/// Effective throttle (3.5, steps 1 to 6 in order). Returns `(u_eff, cut_after)`.
/// Parity: truck-physics-complete 3.5 `[code]`. What an empty AdBlue tank does to torque beyond this cap is
/// `[RUN TP-04]` (not built).
pub fn effective_throttle(e: &ThrottleEngine, i: &ThrottleIn) -> (f32, bool) {
    let k = if e.electric {
        0.0
    } else if i.gear == 0 {
        i.k_neutral
    } else {
        i.k_gear
    };
    let u_idle = idle_governor(i.idle_eff, i.rpm, k);
    let mut u = if i.running {
        i.pedal.max(u_idle)
    } else {
        i.pedal
    };
    let (limit, hyst) = rev_limit(
        i.gear,
        i.speed_ms,
        e.rpm_limit,
        e.rpm_limit_neutral,
        e.hysteresis,
        e.hysteresis_neutral,
    );
    let mut cut = i.cut;
    if hyst <= 0.0 {
        u = u.min(((limit + 50.0 - i.rpm) * 0.01).clamp(0.0, 1.0));
    } else {
        if i.rpm > limit {
            cut = true;
        } else if i.rpm < limit - hyst {
            cut = false;
        }
        if cut || i.cut {
            u = 0.0;
        }
    }
    u = crate::phys_n7::adblue_cap(u, i.adblue_left, e.no_adblue_power_limit);
    let mut u_eff = u;
    if e.turbo && u > i.prev && u > u_idle && i.clutch_pedal <= 0.0 {
        let rate = 2.0 * (i.rpm / e.rpm_limit).max(0.2) * (12.0 / e.volume).clamp(1.0, 5.0);
        u_eff = (i.prev + rate * i.h).min(u);
    }
    if e.electric && i.gear == 0 {
        u_eff = 0.0;
    }
    (u_eff, cut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivetrain_tsv::{Table, near};

    // truck-physics-complete 3.1, 3.2, 3.8
    #[test]
    fn s3_1_curve_fill_oracle_rows() {
        let t = Table::parse(include_str!("../tests/data/drivetrain-curvefill.tsv"));
        assert_eq!(t.rows.len(), 7);
        for r in &t.rows {
            let n = r[1] as usize;
            let pts: Vec<(f32, f32)> = (0..n).map(|k| (r[2 + 2 * k], r[3 + 2 * k])).collect();
            let table = fill_curve(&pts, 31);
            for (i, v) in table.iter().enumerate() {
                assert!(near(*v, r[16 + i], 1e-5), "row {} sample {i}: {v} vs {}", r[0], r[16 + i]);
            }
        }
    }

    #[test]
    fn s3_1_loss_scale_oracle_rows() {
        let t = Table::parse(include_str!("../tests/data/drivetrain-lossscale.tsv"));
        for r in &t.rows {
            let s = loss_scale(r[0], r[1]);
            // The factor multiplies a table entry: 1.0 and 0.5 columns.
            assert!(near(s * 1.0, r[2], 1e-6) && near(s * 0.5, r[3], 1e-6), "{r:?} -> {s}");
        }
    }

    #[test]
    fn s3_1_secondary_map_test() {
        // The oracle's gear numbers map to W900 ratios; any descending set that crosses its two
        // limits (3.74 between gears 7 and 8, 1.0 between gears 15 and 16) reproduces its rows.
        let ratios = [14.0, 12.0, 10.0, 8.0, 6.5, 5.0, 4.2, 3.5, 3.0, 2.6, 2.2, 1.9, 1.6, 1.4, 1.1, 0.95, 0.8, 0.7];
        let t = Table::parse(include_str!("../tests/data/drivetrain-sectorque.tsv"));
        assert_eq!(t.rows.len(), 27);
        for r in &t.rows {
            let g = match r[0] as i32 {
                0 => 0.0,
                n if n < 0 => -1.0,
                n => ratios[n as usize - 1],
            };
            assert_eq!(secondary_active(g, r[1]), r[2] != 0.0, "{r:?}");
        }
        assert!(secondary_active(3.74, 3.74) && !secondary_active(3.75, 3.74));
    }

    #[test]
    fn s3_2_load_time_corrections_oracle_rows() {
        let t = Table::parse(include_str!("../tests/data/drivetrain-engvalidate.tsv"));
        assert_eq!(t.rows.len(), 30);
        for (row, r) in t.rows.iter().enumerate() {
            let raw = RawEngine {
                kind: kind_from_id(t.id(row, 0)),
                torque: r[1],
                secondary_torque: r[2],
                volume: r[3],
                resistance_torque: r[4],
                rpm_idle: r[6],
                rpm_limit: r[7],
                hysteresis: r[8],
                rpm_limit_neutral: r[9],
                hysteresis_neutral: r[10],
                low_gear_down: r[11],
                power_up: r[12],
                cold_start_rpm: r[13],
                flywheel_inertia: r[14],
                drivetrain_loss: r[15],
                unnamed: r[16],
                engine_brake_positions: r[17] as u32,
                auxiliary_brakes: r[18] as u32,
            };
            let e = validate(&raw);
            let want = [(e.torque, 19), (e.resistance_torque, 22), (e.rpm_idle, 23), (e.rpm_limit_neutral, 24), (e.hysteresis, 25), (e.hysteresis_neutral, 26), (e.low_gear_down, 27), (e.power_up, 28), (e.engine_brake_positions as f32, 29), (e.volume, 30), (e.unnamed, 31), (e.cold_start_rpm, 32), (e.flywheel_inertia, 33), (e.drivetrain_loss, 34)];
            for (got, col) in want {
                assert!(near(got, r[col], 1e-5), "{r:?}: column {col} {} vs {got}", t.head[col]);
            }
            assert_eq!(e.kind, kind_from_id(t.id(row, 20)));
        }
    }

    #[test]
    fn s3_8_engine_brake_oracle_rows() {
        let t = Table::parse(include_str!("../tests/data/drivetrain-enginebrake.tsv"));
        assert_eq!(t.rows.len(), 324);
        // rpm p level boost type tq eb idle elec_t T_eb; the electric helper X is the table's input.
        for (row, r) in t.rows.iter().enumerate() {
            let rpm = r[0];
            let got = engine_brake(kind_from_id(t.id(row, 4)), rpm, r[1], r[2], r[7] + r[3], r[5], r[6], r[8]);
            assert!(near(got, r[9], 2e-3), "{r:?} gave {got}");
        }
    }

    #[test]
    fn s3_8_electric_engines_do_brake() {
        assert_eq!(engine_brake(Kind::Electric, 50.0, 0.0, 1.0, 650.0, 2508.0, 2.0, 1000.0), 0.5 * 1000.0 * 2.0);
        assert_eq!(engine_brake(Kind::Diesel, 1250.0, 0.2, 1.0, 650.0, 2508.0, 2.0, 0.0), 0.0);
    }
}
