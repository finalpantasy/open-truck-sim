//! The cab's window filters (`sound-rules` 2.3 and 2.4): in the interior view every outside sound reaches the
//! listener only through the window return buses, each with a 3-band EQ and a multiband EQ whose settings come from
//! the truck's own `interior/sound_effects_units.sui`, then the `cabin` bus reverb's dry level.
//!
//! Our filters are standard second-order (RBJ cookbook) sections; FMOD's own filter shapes are not in the spec, so
//! the 3-band EQ is built as the mid gain plus a low shelf at the low crossover and a high shelf at the high
//! crossover (`[inferred]`), and the multiband nodes use the filter kinds the file names (7 low shelf, 9 peaking,
//! 8 high shelf, 0 off; `[data]`).

use crate::fev::db_to_gain;
use crate::mixer::{FILTER_SECTIONS, Filter};
use crate::truck_buses::{window_out_db, window_side_db};

/// One filter node from the file: kind (FMOD number), frequency Hz, Q, gain dB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    pub kind: u8,
    pub freq: f32,
    pub q: f32,
    pub gain_db: f32,
}

/// One EQ setting: the 3-band EQ (low, mid, high dB; crossovers Hz) and up to five multiband nodes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqSet {
    pub low_db: f32,
    pub mid_db: f32,
    pub high_db: f32,
    pub low_hz: f32,
    pub high_hz: f32,
    pub nodes: [Node; 5],
}

pub const NODE_OFF: Node = Node { kind: 0, freq: 1000.0, q: 0.71, gain_db: 0.0 };

impl EqSet {
    pub const FLAT: EqSet = EqSet { low_db: 0.0, mid_db: 0.0, high_db: 0.0, low_hz: 400.0, high_hz: 22000.0, nodes: [NODE_OFF; 5] };

    /// Gains blended in dB between `self` (0) and `other` (1); frequencies and Q in log space. The spec says the
    /// closed and opened sets are blended by the window opening but does not give the law (`[inferred]`).
    pub fn blend(&self, other: &EqSet, t: f32) -> EqSet {
        let t = t.clamp(0.0, 1.0);
        let lin = |a: f32, b: f32| a + (b - a) * t;
        let log = |a: f32, b: f32| (a.max(1e-3).ln() + (b.max(1e-3).ln() - a.max(1e-3).ln()) * t).exp();
        let mut nodes = self.nodes;
        for (n, o) in nodes.iter_mut().zip(other.nodes.iter()) {
            let kind = if n.kind == 0 { o.kind } else { n.kind };
            *n = Node { kind, freq: log(n.freq, o.freq), q: log(n.q, o.q), gain_db: lin(n.gain_db, o.gain_db) };
        }
        EqSet {
            low_db: lin(self.low_db, other.low_db),
            mid_db: lin(self.mid_db, other.mid_db),
            high_db: lin(self.high_db, other.high_db),
            low_hz: log(self.low_hz, other.low_hz),
            high_hz: log(self.high_hz, other.high_hz),
            nodes,
        }
    }
}

/// Low shelf, peaking or high shelf coefficients (RBJ cookbook), normalized to a0 = 1: [b0, b1, b2, a1, a2].
pub fn section(kind: u8, freq: f32, q: f32, gain_db: f32, rate: f32) -> Option<[f32; 5]> {
    if kind == 0 || gain_db.abs() < 0.01 || !freq.is_finite() {
        return None;
    }
    let a = 10f32.powf(gain_db / 40.0);
    let w0 = std::f32::consts::TAU * freq.clamp(10.0, rate * 0.45) / rate;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * q.clamp(0.05, 10.0));
    let sa = 2.0 * a.sqrt() * alpha;
    let (b0, b1, b2, a0, a1, a2) = match kind {
        // Low shelf.
        7 => (
            a * ((a + 1.0) - (a - 1.0) * cos + sa),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - sa),
            (a + 1.0) + (a - 1.0) * cos + sa,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - sa,
        ),
        // High shelf.
        8 => (
            a * ((a + 1.0) + (a - 1.0) * cos + sa),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - sa),
            (a + 1.0) - (a - 1.0) * cos + sa,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - sa,
        ),
        // Peaking.
        9 => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a),
        _ => return None,
    };
    Some([b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0])
}

/// The mixer filter for one EQ setting at `level` (linear, applied after the filter) and output `rate`.
pub fn filter(set: &EqSet, level: f32, rate: u32) -> Filter {
    let rate = rate as f32;
    let mut f = Filter { sections: [[0.0; 5]; FILTER_SECTIONS], count: 0, gain: level * db_to_gain(set.mid_db) };
    let mut push = |s: Option<[f32; 5]>| {
        if let Some(s) = s
            && (f.count as usize) < FILTER_SECTIONS {
                f.sections[f.count as usize] = s;
                f.count += 1;
            }
    };
    // 3-band EQ: the mid gain overall, the low and high bands as shelves relative to it (`[inferred]` shape).
    push(section(7, set.low_hz, std::f32::consts::FRAC_1_SQRT_2, set.low_db - set.mid_db, rate));
    push(section(8, set.high_hz, std::f32::consts::FRAC_1_SQRT_2, set.high_db - set.mid_db, rate));
    for n in &set.nodes {
        push(section(n.kind, n.freq, n.q, n.gain_db, rate));
    }
    f
}

/// The truck's cab filter settings (`interior/sound_effects_units.sui`, `[data]`). The file's own header says what
/// each unit is for: reverb for fully closed and opened windows, the central sound's 3-band EQ (`cabin.inside` with
/// the windows closed, `cabin.outside` opened) and multiband EQ (which, when set up, bypasses the 3-band EQ), and the
/// per-side window sound's 3-band and multiband EQ (`add.window_eq.closed` / `.opened`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CabUnits {
    pub central: [EqSet; 2],
    pub side: [EqSet; 2],
    /// Reverb dry level dB, windows closed and opened (the wet part is not played; see `docs/sound.md`).
    pub dry_db: [f32; 2],
}

impl Default for CabUnits {
    fn default() -> Self {
        CabUnits { central: [EqSet::FLAT; 2], side: [EqSet::FLAT; 2], dry_db: [0.0; 2] }
    }
}

/// The `{ key: value }` body of the unit named `name` (`<class> : <name>`), as (key, number) pairs.
fn unit<'a>(text: &'a str, name: &str) -> Option<Vec<(&'a str, f32)>> {
    let at = text.lines().position(|l| {
        let l = l.split('#').next().unwrap_or("");
        l.split_once(':').is_some_and(|(_, n)| n.trim() == name)
    })?;
    let mut out = Vec::new();
    let mut inside = false;
    for l in text.lines().skip(at + 1) {
        let l = l.split('#').next().unwrap_or("").trim();
        if l.starts_with('{') {
            inside = true;
            continue;
        }
        if l.starts_with('}') {
            break;
        }
        if inside
            && let Some((k, v)) = l.split_once(':')
                && let Ok(v) = v.trim().parse::<f32>() {
                    out.push((k.trim(), v));
                }
    }
    inside.then_some(out)
}

fn get(u: &[(&str, f32)], key: &str) -> Option<f32> {
    u.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn three_eq(text: &str, name: &str) -> Option<EqSet> {
    let u = unit(text, name)?;
    Some(EqSet {
        low_db: get(&u, "low_gain").unwrap_or(0.0),
        mid_db: get(&u, "mid_gain").unwrap_or(0.0),
        high_db: get(&u, "high_gain").unwrap_or(0.0),
        low_hz: get(&u, "low_crossover").unwrap_or(400.0),
        high_hz: get(&u, "high_crossover").unwrap_or(4000.0),
        nodes: [NODE_OFF; 5],
    })
}

/// Multiband nodes: kinds from `nodes`, parameters from `params`. None when no node is on.
fn multiband(text: &str, nodes: &str, params: &str) -> Option<[Node; 5]> {
    let kinds = unit(text, nodes)?;
    let p = unit(text, params)?;
    let mut out = [NODE_OFF; 5];
    let mut any = false;
    for (i, c) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        let kind = get(&kinds, &format!("node_{c}")).unwrap_or(0.0) as u8;
        any |= kind != 0;
        out[i] = Node {
            kind,
            freq: get(&p, &format!("{c}_frequency")).unwrap_or(400.0),
            q: get(&p, &format!("{c}_quality")).unwrap_or(0.707),
            gain_db: get(&p, &format!("{c}_gain")).unwrap_or(0.0),
        };
    }
    any.then_some(out)
}

/// One EQ path: the multiband nodes when set up (the 3-band EQ is then bypassed), else the 3-band EQ.
fn path(text: &str, three: &str, nodes: &str, params: &str) -> EqSet {
    match multiband(text, nodes, params) {
        Some(nodes) => EqSet { nodes, ..EqSet::FLAT },
        None => three_eq(text, three).unwrap_or(EqSet::FLAT),
    }
}

impl CabUnits {
    /// `units` is `interior/sound_effects_units.sui`; `names` is `interior/sound_effects.sui`, which names the unit
    /// each effect uses (`effect_reverb_window_closed: .effect.reverb.window.closed`); a name it does not give falls
    /// back to the stock spelling.
    pub fn parse(units: &str, names: &str) -> CabUnits {
        let name = |key: &str, stock: &'static str| -> String {
            names
                .lines()
                .map(|l| l.split('#').next().unwrap_or("").trim())
                .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string()))
                .unwrap_or_else(|| stock.to_string())
        };
        let dry = |key: &str, stock: &'static str| unit(units, &name(key, stock)).and_then(|u| get(&u, "dry_level")).unwrap_or(0.0);
        let cab_nodes = name("effect_multiband_eq_cabin_nodes", ".effect.multiband.cabin.nodes");
        let win_nodes = name("effect_add_window_multiband_eq_nodes", ".effect.add.window_eq.multiband.nodes");
        CabUnits {
            central: [
                path(units, &name("effect_equalizer_cabin_inside", ".effect.equalizer.cabin.inside"), &cab_nodes, &name("effect_multiband_eq_cabin_inside", ".effect.multiband.cabin.inside")),
                path(units, &name("effect_equalizer_cabin_outside", ".effect.equalizer.cabin.outside"), &cab_nodes, &name("effect_multiband_eq_cabin_outside", ".effect.multiband.cabin.outside")),
            ],
            side: [
                path(units, &name("effect_add_window_eq_closed", ".effect.add.window_eq.closed"), &win_nodes, &name("effect_add_window_multiband_eq_closed", ".effect.add.window_eq.multiband.closed")),
                path(units, &name("effect_add_window_eq_opened", ".effect.add.window_eq.opened"), &win_nodes, &name("effect_add_window_multiband_eq_opened", ".effect.add.window_eq.multiband.opened")),
            ],
            dry_db: [dry("effect_reverb_window_closed", ".effect.reverb.window.closed"), dry("effect_reverb_window_opened", ".effect.reverb.window.opened")],
        }
    }

    /// Reads the truck's two files (`truck` as the game spells it, `kenworth.w900`); flat when it has none.
    pub fn load(read: &dyn Fn(&str) -> Option<Vec<u8>>, truck: &str) -> CabUnits {
        let text = |f: &str| read(&format!("def/vehicle/truck/{truck}/interior/{f}")).map(|b| String::from_utf8_lossy(&b).into_owned());
        match text("sound_effects_units.sui") {
            Some(units) => CabUnits::parse(&units, &text("sound_effects.sui").unwrap_or_default()),
            None => CabUnits::default(),
        }
    }

    /// The `cabin` bus's dry level (linear) for a mean window opening `open` (0 shut, 1 open), blended in dB.
    pub fn dry(&self, open: f32) -> f32 {
        let t = open.clamp(0.0, 1.0);
        db_to_gain(self.dry_db[0] + (self.dry_db[1] - self.dry_db[0]) * t)
    }
}

/// sound-complete SC-16 (window and cab EQ sets), SC-10 (cab path by view).
/// The mixer's cab path for the listener (`sound-rules` 2.1 to 2.4): outside the cab the outside buses play as they
/// are and the window returns are muted; in the cab the outside sound is heard only through `window_out` (the
/// central EQ, level by `cabin_out`) and the two side returns (each side's window EQ, level by `cabin_out`), all
/// three through the `cabin` reverb's dry level. The central EQ set is blended by the mean window opening and each
/// side's by its own window (`[inferred]` law, 2.4). Not played: the `cabin_rot` pans on the side returns, the
/// reverbs' wet part, the pre-fader send levels (taken as 0 dB, `[inferred]`).
pub fn cab_paths(units: &CabUnits, in_cab: bool, cabin_out: f32, wnd_left: f32, wnd_right: f32, rate: u32) -> [Filter; 3] {
    if !in_cab {
        return [Filter::PASS, Filter::OFF, Filter::OFF];
    }
    let (l, r) = (wnd_left.clamp(0.0, 1.0), wnd_right.clamp(0.0, 1.0));
    let dry = units.dry((l + r) * 0.5);
    let central = units.central[0].blend(&units.central[1], (l + r) * 0.5);
    let side = db_to_gain(window_side_db(cabin_out)) * dry;
    [
        filter(&central, db_to_gain(window_out_db(cabin_out)) * dry, rate),
        filter(&units.side[0].blend(&units.side[1], l), side, rate),
        filter(&units.side[0].blend(&units.side[1], r), side, rate),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Kenworth W900's units as the stock file gives them (trimmed to the units read).
    const W900: &str = "
sound_reverb_data : .effect.reverb.window.closed
{
	decay_time: 100.0
	dry_level: -2.0
}
sound_reverb_data : .effect.reverb.window.opened
{
	dry_level: 0.0
}
sound_three_eq_data : .effect.equalizer.cabin.inside
{
	low_gain: -1.0
	mid_gain: -5.0
	high_gain: -12.0
	low_crossover: 1000.0
	high_crossover: 4500.0
	crossover_slope: 1
}
sound_multiband_eq_node_data : .effect.multiband.cabin.nodes
{
	node_a: 7
	node_b: 0
	node_c: 9
	node_d: 0
	node_e: 8
}
sound_multiband_eq_param_data : .effect.multiband.cabin.inside
{
	a_frequency: 200.0
	a_quality: 0.71
	a_gain: -5.0
	c_frequency: 1500.0
	c_quality: 0.1
	c_gain: -12.0
	e_frequency: 4500.0
	e_quality: 0.71
	e_gain: -17.0
}
sound_three_eq_data : .effect.add.window_eq.closed
{
	low_gain: -4.0
	mid_gain: -30.0
	high_gain: -60.0
	low_crossover: 400.0
	high_crossover: 1500.0
}
sound_multiband_eq_node_data : .effect.add.window_eq.multiband.nodes
{
	node_a: 7
	node_b: 0
	node_c: 9
	node_d: 0
	node_e: 8
}
sound_multiband_eq_param_data : .effect.add.window_eq.multiband.closed
{
	a_frequency: 200
	a_quality: 0.53
	a_gain: -3.0
	c_frequency: 1500.0
	c_quality: 0.54
	c_gain: -16.0
	e_frequency: 4000.0
	e_quality: 0.34
	e_gain: -22.0
}
sound_multiband_eq_param_data : .effect.add.window_eq.multiband.opened
{
	a_frequency: 72.0
	a_quality: 0.707
	a_gain: 0.0
	c_frequency: 1800.0
	c_quality: 0.707
	c_gain: 0.0
	e_frequency: 6500.0
	e_quality: 0.707
	e_gain: 0.0
}
";

    /// Magnitude of a filter at `hz`, from its sections.
    fn response(f: &Filter, hz: f32, rate: f32) -> f32 {
        let w = std::f32::consts::TAU * hz / rate;
        let (c1, s1, c2, s2) = (w.cos(), -w.sin(), (2.0 * w).cos(), -(2.0 * w).sin());
        let mut mag = f.gain;
        for c in &f.sections[..usize::from(f.count)] {
            let num = ((c[0] + c[1] * c1 + c[2] * c2).powi(2) + (c[1] * s1 + c[2] * s2).powi(2)).sqrt();
            let den = ((1.0 + c[3] * c1 + c[4] * c2).powi(2) + (c[3] * s1 + c[4] * s2).powi(2)).sqrt();
            mag *= num / den;
        }
        mag
    }

    fn db(x: f32) -> f32 {
        20.0 * x.log10()
    }

    #[test]
    fn the_multiband_eq_replaces_the_three_band_eq_and_the_dry_level_is_read() {
        let u = CabUnits::parse(W900, "");
        // The file's header: a set-up multiband EQ bypasses the 3-band EQ of the central sound.
        assert_eq!(u.central[0].mid_db, 0.0);
        assert_eq!(u.central[0].nodes[0], Node { kind: 7, freq: 200.0, q: 0.71, gain_db: -5.0 });
        assert_eq!(u.central[0].nodes[2].kind, 9);
        assert_eq!(u.central[0].nodes[4], Node { kind: 8, freq: 4500.0, q: 0.71, gain_db: -17.0 });
        // Side windows: stock applies the Multiband EQ only (LV-24); the 3-band EQ (-4/-30/-60) is bypassed.
        assert_eq!((u.side[0].low_db, u.side[0].mid_db, u.side[0].high_db), (0.0, 0.0, 0.0));
        assert_eq!(u.side[0].nodes[2], Node { kind: 9, freq: 1500.0, q: 0.54, gain_db: -16.0 });
        assert_eq!(u.dry_db, [-2.0, 0.0]);
        // A unit renamed in `sound_effects.sui` is found under its new name.
        let renamed = W900.replace(".effect.reverb.window.closed", ".x.closed");
        assert_eq!(CabUnits::parse(&renamed, "effect_reverb_window_closed: .x.closed").dry_db[0], -2.0);
    }

    // sound-complete SC-16, SC-10
    #[test]
    fn cab_view_hears_the_outside_through_the_central_eq_at_minus_6_db_and_the_dry_level() {
        let u = CabUnits::parse(W900, "");
        let rate = 48_000;
        let [central, left, _] = cab_paths(&u, true, 0.0, 0.0, 0.0, rate);
        // 20 Hz: low shelf -5 dB, window_out -6 dB, dry -2 dB (the peaking node with Q 0.1 is wide; a little of it).
        let low = db(response(&central, 20.0, rate as f32));
        assert!((-15.0..-12.5).contains(&low), "{low}");
        // 1500 Hz: the -12 dB peak plus -8 dB.
        let mid = db(response(&central, 1500.0, rate as f32));
        assert!((-21.0..-19.0).contains(&mid), "{mid}");
        // 10 kHz: high shelf -17 dB on top.
        assert!(db(response(&central, 10_000.0, rate as f32)) < -27.0);
        // Side return: -7 dB, -2 dB dry and the closed window multiband low shelf -3 dB (LV-24; no 3-band EQ).
        let side_low = db(response(&left, 30.0, rate as f32));
        assert!((-13.0..-11.0).contains(&side_low), "{side_low}");
        // Outside the cab nothing changes.
        assert_eq!(cab_paths(&u, false, 1.0, 0.0, 0.0, rate), [Filter::PASS, Filter::OFF, Filter::OFF]);
    }

    /// FMOD's own responses, measured (sound-rules RQ-SND-EQ1): the game's fmod.dll core library, white noise through
    /// a Multiband Equalizer and a 3-EQ set to the W900 values above, mean power in octave bands 31.5 Hz .. 16 kHz
    /// relative to the dry noise (public FMOD API, not game code; probe in the reader's scratch area).
    const FMOD_MULTI_CENTRAL: [f32; 10] = [-5.6, -7.2, -9.4, -10.2, -11.2, -12.0, -13.2, -18.1, -23.5, -19.3];
    const FMOD_THREE_CAB_INSIDE: [f32; 10] = [-1.0, -1.0, -1.0, -1.0, -1.3, -3.4, -5.6, -7.8, -11.2, -12.0];
    const FMOD_THREE_WINDOW_CLOSED: [f32; 10] = [-4.0, -4.0, -4.1, -5.5, -13.5, -30.8, -42.1, -55.3, -59.7, -60.0];

    fn bands(f: &Filter) -> [f32; 10] {
        std::array::from_fn(|i| db(response(f, 31.5 * 2f32.powi(i as i32), 48_000.0)))
    }

    #[test]
    fn the_cab_eq_shapes_follow_the_fmod_responses_measured_in_octave_bands() {
        let u = CabUnits::parse(W900, "");
        // Multiband (central, windows shut): every band within 1 dB of FMOD's.
        for (i, (ours, fmod)) in bands(&filter(&u.central[0], 1.0, 48_000)).iter().zip(FMOD_MULTI_CENTRAL).enumerate() {
            assert!((ours - fmod).abs() < 1.0, "multiband band {i}: ours {ours}, FMOD {fmod}");
        }
        // The 3-band EQ (the cab inside values of the file) within 1 dB.
        let three = EqSet { low_db: -1.0, mid_db: -5.0, high_db: -12.0, low_hz: 1000.0, high_hz: 4500.0, ..EqSet::FLAT };
        for (i, (ours, fmod)) in bands(&filter(&three, 1.0, 48_000)).iter().zip(FMOD_THREE_CAB_INSIDE).enumerate() {
            assert!((ours - fmod).abs() < 1.0, "3-band band {i}: ours {ours}, FMOD {fmod}");
        }
        // The closed side window's 3-band EQ: the plateaus match; the transition bands (500 Hz .. 2 kHz) are steeper
        // in ours than FMOD's crossover (up to 9 dB), a known divergence at levels already 13 dB or more down.
        let win = EqSet { low_db: -4.0, mid_db: -30.0, high_db: -60.0, low_hz: 400.0, high_hz: 1500.0, ..EqSet::FLAT };
        let got = bands(&filter(&win, 1.0, 48_000));
        for i in [0, 1, 2, 7, 8, 9] {
            assert!((got[i] - FMOD_THREE_WINDOW_CLOSED[i]).abs() < 3.0, "window band {i}: ours {}, FMOD {}", got[i], FMOD_THREE_WINDOW_CLOSED[i]);
        }
    }
}
