//! The recording, the timeline both trucks are put on, and the per-channel comparison. Pure code, unit tested.

use serde_json::{Value, json};

/// Per-channel tolerance for the first-divergence report, in the unit of [`CHANNELS`] (same order). PROVISIONAL:
/// no stock-vs-stock recording pair (same truck, same inputs, two runs) exists in run/replay yet, so these are not
/// measured noise. Replace each value with the largest difference between two stock runs once such a pair is
/// recorded, and drop this note. `brake_air` is never compared (our sim has no value).
pub const TOLERANCE: [f64; 9] = [
    0.5,           // speed, m/s
    150.0,         // rpm
    0.5,           // gear: any different gear is a divergence
    0.05,          // fuel_used, l
    1.0,           // pos_x, m
    1.0,           // pos_y, m
    1.0,           // pos_z, m
    1.0,           // heading, deg
    f64::INFINITY, // brake_air, psi
];

/// One stock simulation tick. Stock ticks about 30 times a second; `t` is seconds since the first tick.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub t: f64,
    /// What the script sent: steering (+ is right), throttle, brake.
    pub input: [f64; 3],
    pub speed: f64,
    pub rpm: f64,
    pub gear: f64,
    /// Litres in the tank.
    pub fuel: f64,
    pub pos: [f64; 3],
    /// Turns, 0 north, 0.25 west (stock's convention).
    pub heading: f64,
    /// Brake air pressure, psi (stock's unit).
    pub air: f64,
}

/// One frame of our sim on the same clock; `None` is a channel our sim does not model.
#[derive(Clone, Debug, Default)]
pub struct Ours {
    pub t: f64,
    pub speed: f64,
    pub rpm: f64,
    pub gear: f64,
    /// Litres burnt since the start (`--rules`), `None` without it.
    pub fuel_used: Option<f64>,
    pub pos: [f64; 3],
    /// Degrees as the drive port prints them: atan2(east x, south z) of the forward axis.
    pub heading_deg: f64,
    /// Throttle, brake and steer the simulation used (diagnostic, not compared).
    pub pedals: [f64; 3],
    pub flags: u32,
}

pub fn sample_to_json(s: &Sample) -> Value {
    json!({"t": s.t, "in": s.input, "speed": s.speed, "rpm": s.rpm, "gear": s.gear, "fuel": s.fuel,
           "x": s.pos[0], "y": s.pos[1], "z": s.pos[2], "heading": s.heading, "air": s.air})
}

pub fn sample_from_json(v: &Value) -> Option<Sample> {
    let f = |k: &str| v.get(k).and_then(Value::as_f64);
    let i = v.get("in")?.as_array()?;
    Some(Sample {
        t: f("t")?,
        input: [i.first()?.as_f64()?, i.get(1)?.as_f64()?, i.get(2)?.as_f64()?],
        speed: f("speed")?,
        rpm: f("rpm")?,
        gear: f("gear")?,
        fuel: f("fuel")?,
        pos: [f("x")?, f("y")?, f("z")?],
        heading: f("heading")?,
        air: f("air")?,
    })
}

/// A stock turns heading from the drive port's degrees (0 north, counter-clockwise positive; port: north is 180).
pub fn turns_of_port_deg(deg: f64) -> f64 {
    ((deg + 180.0) / 360.0).rem_euclid(1.0)
}

/// Shortest signed difference of two turns values, in turns.
pub fn turns_delta(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(1.0);
    if d > 0.5 { d - 1.0 } else { d }
}

/// The last sample at or before `t` (inputs are held values), the first one before the start.
pub fn input_at(rec: &[Sample], t: f64) -> [f64; 3] {
    let i = rec.partition_point(|s| s.t <= t);
    rec[i.saturating_sub(1)].input
}

/// Stock channel values at `t`, interpolated between ticks (gear takes the earlier tick, heading goes the short way).
pub fn stock_at(rec: &[Sample], t: f64) -> Sample {
    let i = rec.partition_point(|s| s.t <= t);
    if i == 0 {
        return rec[0].clone();
    }
    if i == rec.len() {
        return rec[i - 1].clone();
    }
    let (a, b) = (&rec[i - 1], &rec[i]);
    let k = ((t - a.t) / (b.t - a.t).max(1e-9)).clamp(0.0, 1.0);
    let l = |x: f64, y: f64| x + (y - x) * k;
    Sample {
        t,
        input: a.input,
        speed: l(a.speed, b.speed),
        rpm: l(a.rpm, b.rpm),
        gear: a.gear,
        fuel: l(a.fuel, b.fuel),
        pos: [l(a.pos[0], b.pos[0]), l(a.pos[1], b.pos[1]), l(a.pos[2], b.pos[2])],
        heading: (a.heading + turns_delta(b.heading, a.heading) * k).rem_euclid(1.0),
        air: l(a.air, b.air),
    }
}

/// The compared channels and the unit of their values. `scale` turns a difference into "how many of a typical
/// swing of this channel": the span the stock channel covers in the drive, never below `floor`.
pub const CHANNELS: [(&str, &str, f64); 9] = [
    ("speed", "m/s", 1.0),
    ("rpm", "rpm", 100.0),
    ("gear", "gear", 1.0),
    ("fuel_used", "l", 0.05),
    ("pos_x", "m", 1.0),
    ("pos_y", "m", 1.0),
    ("pos_z", "m", 1.0),
    ("heading", "deg", 1.0),
    ("brake_air", "psi", 1.0),
];

#[derive(Clone, Debug)]
pub struct Row {
    pub channel: &'static str,
    pub unit: &'static str,
    /// Time of the largest difference.
    pub t: f64,
    pub stock: f64,
    pub ours: f64,
    pub max_abs: f64,
    pub mean_abs: f64,
    /// Largest difference over the stock channel's span in this drive; the ranking key.
    pub score: f64,
    /// First time the difference passes a tenth of the span.
    pub first_over: Option<f64>,
    /// False when our sim has no value for the channel (`ours` is a placeholder 0).
    pub modelled: bool,
}

/// Per channel values of stock and ours at one frame, in the units of [`CHANNELS`].
pub fn channel_values(s: &Sample, fuel0: f64, o: &Ours) -> [(f64, Option<f64>); 9] {
    let ours_fuel = o.fuel_used;
    [
        (s.speed, Some(o.speed)),
        (s.rpm, Some(o.rpm)),
        (s.gear, Some(o.gear)),
        (fuel0 - s.fuel, ours_fuel),
        (s.pos[0], Some(o.pos[0])),
        (s.pos[1], Some(o.pos[1])),
        (s.pos[2], Some(o.pos[2])),
        (s.heading * 360.0, Some(turns_of_port_deg(o.heading_deg) * 360.0)),
        (s.air, None),
    ]
}

/// Compares every frame of ours with the stock recording. Returns one row per channel (unsorted) and the stock span of each.
pub fn compare(rec: &[Sample], ours: &[Ours]) -> Vec<Row> {
    let fuel0 = rec[0].fuel;
    let frames: Vec<([(f64, Option<f64>); 9], f64)> = ours.iter().map(|o| (channel_values(&stock_at(rec, o.t), fuel0, o), o.t)).collect();
    let mut rows = vec![];
    for (c, (name, unit, floor)) in CHANNELS.iter().enumerate() {
        let vals = rec.iter().map(|s| channel_values(s, fuel0, &Ours { heading_deg: 0.0, ..Ours::default() })[c].0);
        let (lo, hi) = vals.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
        // A heading span wraps; use the largest of the span and a quarter turn so a straight drive is not magnified.
        let span = (hi - lo).max(*floor).max(if *name == "heading" { 90.0_f64 } else { 0.0_f64 });
        let mut row = Row { channel: name, unit, t: 0.0, stock: 0.0, ours: 0.0, max_abs: 0.0, mean_abs: 0.0, score: 0.0, first_over: None, modelled: true };
        let mut n = 0.0_f64;
        for (v, t) in &frames {
            let (st, our) = v[c];
            let Some(our) = our else {
                row.modelled = false;
                row.stock = st;
                continue;
            };
            let d = if *name == "heading" { turns_delta(st / 360.0, our / 360.0) * 360.0 } else { st - our }.abs();
            if d > row.max_abs {
                (row.max_abs, row.t, row.stock, row.ours) = (d, *t, st, our);
            }
            if row.first_over.is_none() && d > 0.1 * span {
                row.first_over = Some(*t);
            }
            row.mean_abs += d;
            n += 1.0;
        }
        if row.modelled {
            row.mean_abs /= n.max(1.0);
            row.score = row.max_abs / span;
        } else {
            // Not modelled: it differs completely. Put it on top of the list with the largest stock value as "stock".
            row.score = f64::MAX;
            row.t = frames.first().map_or(0.0, |f| f.1);
        }
        rows.push(row);
    }
    rows
}

/// The first moment ours leaves [`TOLERANCE`] on any modelled channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Divergence {
    pub channel: &'static str,
    pub unit: &'static str,
    pub t: f64,
    /// Index of the stock tick at or before `t`.
    pub tick: usize,
    pub stock: f64,
    pub ours: f64,
    pub tolerance: f64,
}

/// Walks our frames in time order and returns the first (frame, channel) outside tolerance; ties go to the channel order.
pub fn first_divergence(rec: &[Sample], ours: &[Ours]) -> Option<Divergence> {
    let fuel0 = rec.first()?.fuel;
    for o in ours {
        let v = channel_values(&stock_at(rec, o.t), fuel0, o);
        for (c, (name, unit, _)) in CHANNELS.iter().enumerate() {
            let (st, Some(our)) = v[c] else { continue };
            let d = if *name == "heading" { turns_delta(st / 360.0, our / 360.0) * 360.0 } else { st - our }.abs();
            if d > TOLERANCE[c] {
                let tick = rec.partition_point(|s| s.t <= o.t).saturating_sub(1);
                return Some(Divergence { channel: name, unit, t: o.t, tick, stock: st, ours: our, tolerance: TOLERANCE[c] });
            }
        }
    }
    None
}

pub fn divergence_line(d: &Option<Divergence>) -> String {
    match d {
        Some(d) => format!("first divergence: {} at {:.2} s (stock tick {}): stock {:.3} {u}, ours {:.3} {u}, tolerance {} {u}", d.channel, d.t, d.tick, d.stock, d.ours, d.tolerance, u = d.unit),
        None => "first divergence: none, every modelled channel stays inside tolerance".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: f64, speed: f64, heading: f64) -> Sample {
        Sample { t, input: [0.0, 1.0, 0.0], speed, rpm: 800.0, gear: 1.0, fuel: 500.0 - t, pos: [t, 0.0, 0.0], heading, air: 114.0 }
    }

    #[test]
    fn heading_conventions() {
        assert!((turns_of_port_deg(180.0) - 0.0).abs() < 1e-9, "north");
        assert!((turns_of_port_deg(-90.0) - 0.25).abs() < 1e-9, "west");
        assert!((turns_delta(0.01, 0.99) - 0.02).abs() < 1e-9);
    }

    #[test]
    fn interpolates_and_wraps() {
        let rec = [s(0.0, 0.0, 0.99), s(1.0, 10.0, 0.01)];
        let m = stock_at(&rec, 0.5);
        assert!((m.speed - 5.0).abs() < 1e-9);
        assert!(turns_delta(m.heading, 0.0).abs() < 1e-9, "midpoint across north is north: {}", m.heading);
        assert_eq!(input_at(&rec, 5.0), [0.0, 1.0, 0.0]);
    }

    #[test]
    fn ranks_the_unmodelled_channel_and_the_biggest_gap() {
        let rec: Vec<Sample> = (0..10).map(|i| s(f64::from(i), f64::from(i), 0.0)).collect();
        let ours: Vec<Ours> = (0..10).map(|i| Ours { t: f64::from(i), speed: f64::from(i) + 2.0, rpm: 800.0, gear: 1.0, fuel_used: Some(f64::from(i)), pos: [f64::from(i), 0.0, 0.0], heading_deg: 180.0, pedals: [0.0; 3], flags: 0 }).collect();
        let rows = compare(&rec, &ours);
        let speed = rows.iter().find(|r| r.channel == "speed").unwrap();
        assert!((speed.max_abs - 2.0).abs() < 1e-9 && speed.modelled);
        assert!(!rows.iter().find(|r| r.channel == "brake_air").unwrap().modelled);
        let fuel = rows.iter().find(|r| r.channel == "fuel_used").unwrap();
        assert!(fuel.max_abs < 1e-9, "same burn: {}", fuel.max_abs);
    }

    #[test]
    fn first_divergence_is_earliest_frame_and_skips_unmodelled() {
        let rec: Vec<Sample> = (0..10).map(|i| s(f64::from(i), 5.0, 0.0)).collect();
        let mk = |i: i32, speed: f64| Ours { t: f64::from(i), speed, rpm: 800.0, gear: 1.0, fuel_used: None, pos: [f64::from(i), 0.0, 0.0], heading_deg: 180.0, pedals: [0.0; 3], flags: 0 };
        let ok: Vec<Ours> = (0..10).map(|i| mk(i, 5.2)).collect();
        assert_eq!(first_divergence(&rec, &ok), None, "inside tolerance; fuel not modelled is skipped");
        let bad: Vec<Ours> = (0..10).map(|i| mk(i, if i < 4 { 5.2 } else { 7.0 })).collect();
        let d = first_divergence(&rec, &bad).unwrap();
        assert_eq!((d.channel, d.tick), ("speed", 4));
        assert!((d.t - 4.0).abs() < 1e-9 && (d.ours - 7.0).abs() < 1e-9);
    }
}
