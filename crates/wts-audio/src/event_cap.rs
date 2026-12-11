//! Per-event instance caps (`sound-complete.md` section 11.4, VL-8 to VL-10): which events carry a max-instances cap in the
//! stock banks and which instance stops when one more starts. Pure policy; the caller owns the instances.

use std::collections::HashMap;

/// Which instance stops when an event is at its cap and one more starts. sound-complete VL-7: the game sets no Studio stealing
/// mode itself, so this comes only from the bank caps (VL-8 to VL-10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StealMode {
    /// The first started instance.
    Oldest,
    /// The lowest volume (ties: the oldest).
    Quietest,
    /// The greatest distance to the listener, volume does not count (ties: the oldest).
    Furthest,
}

/// One event's cap and mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventLimit {
    pub max: u32,
    pub mode: StealMode,
}

use StealMode::{Furthest, Oldest, Quietest};

/// The capped stock events by path (after `event:/`), cap and measured mode. Every other event is unlimited.
/// Caps are the bank values of the named events (sound-complete VL-8); the mode is the measured one of VL-9's lists.
const LIMITS: &[(&str, u32, StealMode)] = &[
    ("money", 1, Oldest),
    ("artificial/machines/wagon_fact_container_loop", 2, Oldest),
    ("artificial/machines/swing_bridge_loop_1", 1, Oldest),
    ("artificial/machines/factory_door_complete", 1, Oldest),
    ("bus/bus_1", 3, Quietest),
    ("car/car_sport_1", 5, Quietest),
    ("car/car_sport_2", 5, Quietest),
    ("car/car_atv_1", 4, Quietest),
    ("trailer/trailer", 6, Quietest),
    ("truck/truck_us_1", 5, Quietest),
    ("truck/truck_us_2", 5, Quietest),
    ("truck/truck_us_3", 5, Quietest),
    ("truck/truck_us_4", 5, Quietest),
    ("truck/truck_eu_1", 5, Quietest),
    ("truck/truck_eu_2", 5, Quietest),
    ("truck/truck_eu_3", 5, Quietest),
    ("truck/truck_eu_4", 5, Quietest),
    ("truck/truck_trailer", 6, Quietest),
    ("car/car_v8_1", 6, Furthest),
    ("car/car_v8_2", 6, Furthest),
    ("car/car_normal_1", 5, Furthest),
    ("car/car_normal_2", 5, Furthest),
    ("car/car_normal_3", 5, Furthest),
    ("car/car_electric_1", 5, Furthest),
    ("car/car_default_1", 5, Furthest),
    ("car/car_default_2", 5, Furthest),
    ("car/car_default_3", 5, Furthest),
    ("car/car_default_4", 5, Furthest),
    ("car/car_diesel_1", 4, Furthest),
    ("car/car_diesel_2", 4, Furthest),
    ("trains/train_car_cargo", 10, Furthest),
    ("trains/train_car_pas", 10, Furthest),
    ("sound/pumpjack_1", 5, Furthest),
    ("sound/pumpjack_2", 5, Furthest),
    ("sound/pumpjack_3", 5, Furthest),
    ("trailer_noises/brake_squeal", 3, Oldest),
    ("noise/brake_squeal", 3, Oldest),
    ("noise/aero_noise", 4, Oldest),
    ("noise/rain_noise", 1, Oldest),
    ("noise/rain_noise_2", 1, Oldest),
    ("noise/rain_noise_car", 1, Oldest),
    ("weather/rain", 1, Oldest),
    ("weather/thunder", 5, Oldest),
    ("interior/wipers_up", 1, Oldest),
    ("interior/wipers_down", 1, Oldest),
    ("interior/wipers_car_oldtimer_up", 1, Oldest),
    ("interior/wipers_car_oldtimer_down", 1, Oldest),
    ("interior/wipers_car_modern_up", 1, Oldest),
    ("interior/wipers_car_modern_down", 1, Oldest),
    ("horn_air/default", 3, Oldest),
    ("horn_air/air_horn_01", 3, Oldest),
    ("horn_air/air_horn_02", 3, Oldest),
    ("horn_air/air_horn_03", 3, Oldest),
    ("horn_air/air_horn_04", 3, Oldest),
    ("horn_air/air_horn_05", 3, Oldest),
    ("horn_air/air_horn_06", 3, Oldest),
    ("horn_air/air_horn_07", 3, Oldest),
    ("horn_air/air_horn_08", 3, Oldest),
    ("horn_air/air_horn_09", 3, Oldest),
    ("horn_air/air_horn_10", 3, Oldest),
    ("horn_air/air_horn_11", 3, Oldest),
    ("horn_air/air_horn_12", 3, Oldest),
    ("horn_air/air_horn_halloween_2025", 3, Oldest),
];

/// sound-complete VL-8, VL-9: the cap and stealing mode of an event path (`event:/...` or the bare path); `None` is unlimited.
pub fn event_limit(path: &str) -> Option<EventLimit> {
    let p = path.strip_prefix("event:/").unwrap_or(path);
    LIMITS.iter().find(|(n, _, _)| *n == p).map(|&(_, max, mode)| EventLimit { max, mode })
}

/// A running instance as the policy sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub id: u64,
    /// Instance volume, linear.
    pub volume: f32,
    /// Distance to the listener, meters.
    pub distance: f32,
}

/// What a start does at a cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapOutcome {
    /// Room left (or no cap): the new instance plays.
    Start,
    /// The cap is full: this running instance stops, the new one plays.
    StopOne(u64),
    /// The cap is full and the new instance is itself the one that stops.
    Refuse,
}

/// sound-complete VL-9: decides one start against `running` (oldest first). Exactly one instance stops once the cap is
/// reached; ties go to the oldest, so a new instance is refused only when it is strictly the quietest or furthest.
pub fn resolve(limit: EventLimit, running: &[Instance], new: Instance) -> CapOutcome {
    if (running.len() as u32) < limit.max {
        return CapOutcome::Start;
    }
    let all = || running.iter().chain(std::iter::once(&new));
    let victim = match limit.mode {
        Oldest => return running.first().map_or(CapOutcome::Start, |o| CapOutcome::StopOne(o.id)),
        Quietest => all().fold(None::<&Instance>, |b, i| match b {
            Some(b) if b.volume <= i.volume => Some(b),
            _ => Some(i),
        }),
        Furthest => all().fold(None::<&Instance>, |b, i| match b {
            Some(b) if b.distance >= i.distance => Some(b),
            _ => Some(i),
        }),
    };
    match victim {
        Some(v) if v.id == new.id => CapOutcome::Refuse,
        Some(v) => CapOutcome::StopOne(v.id),
        None => CapOutcome::Start,
    }
}

/// sound-complete VL-10: the cap counts each event on its own. Tracks running instances per event path.
#[derive(Default)]
pub struct EventCaps {
    running: HashMap<String, Vec<Instance>>,
}

impl EventCaps {
    /// Registers a start of `path` and returns the outcome; a stopped instance is removed here, the new one added unless refused.
    pub fn start(&mut self, path: &str, new: Instance) -> CapOutcome {
        let Some(limit) = event_limit(path) else { return CapOutcome::Start };
        let list = self.running.entry(path.to_owned()).or_default();
        let out = resolve(limit, list, new);
        match out {
            CapOutcome::Start => list.push(new),
            CapOutcome::StopOne(id) => {
                list.retain(|i| i.id != id);
                list.push(new);
            }
            CapOutcome::Refuse => {}
        }
        out
    }

    /// An instance ended on its own.
    pub fn finished(&mut self, path: &str, id: u64) {
        if let Some(l) = self.running.get_mut(path) {
            l.retain(|i| i.id != id);
        }
    }

    /// Running instances of one event.
    pub fn count(&self, path: &str) -> usize {
        self.running.get(path).map_or(0, Vec::len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst(id: u64, volume: f32, distance: f32) -> Instance {
        Instance { id, volume, distance }
    }

    // sound-complete VL-8, VL-9: the measured table (48 capped events x five set-ups), one-based index of the stopped instance;
    // cap + 1 is the new instance refused.
    #[test]
    fn vl8_vl9_every_measured_event() {
        let p = format!("{}/tests/data/event-cap-steal.tsv", env!("CARGO_MANIFEST_DIR"));
        let t = std::fs::read_to_string(p).unwrap();
        let mut n = 0;
        for l in t.lines().skip(1) {
            let c: Vec<&str> = l.split('\t').collect();
            let lim = event_limit(c[0]).unwrap_or_else(|| panic!("{} not capped", c[0]));
            assert_eq!(lim.max, c[1].parse::<u32>().unwrap(), "{} cap", c[0]);
            // brake_squeal rows list all four instances (nothing stopped): that event steals only with `brake_int` 1 (VL-9), not driven here.
            if c[2].len() > 1 {
                continue;
            }
            let want: Vec<usize> = c[2..7].iter().map(|v| v.parse().unwrap()).collect();
            let k = lim.max as usize + 1;
            let mk = |quiet: Option<usize>, far: Option<usize>| -> Vec<Instance> {
                (1..=k)
                    .map(|i| inst(i as u64, if quiet == Some(i) { 0.05 } else { 1.0 }, if far == Some(i) { 60.0 } else { 1.0 }))
                    .collect()
            };
            let setups = [mk(None, None), mk(Some(2), None), mk(None, Some(2)), mk(None, Some(k)), mk(Some(k), None)];
            for (s, w) in setups.iter().zip(&want) {
                let got = match resolve(lim, &s[..k - 1], s[k - 1]) {
                    CapOutcome::StopOne(id) => id as usize,
                    CapOutcome::Refuse => k,
                    CapOutcome::Start => panic!("{} started past its cap", c[0]),
                };
                assert_eq!(got, *w, "{} {:?}", c[0], lim.mode);
            }
            n += 1;
        }
        assert_eq!(n, 48);
    }

    // sound-complete VL-8: unlimited events have no cap.
    #[test]
    fn vl8_unlimited_events() {
        assert_eq!(event_limit("event:/truck/engine"), None);
        assert_eq!(event_limit("event:/horn_air/air_horn_03"), Some(EventLimit { max: 3, mode: Oldest }));
    }

    // sound-complete VL-10: 6 starts of one cap-5 event, then 6 of another, leave 5 + 5 playing.
    #[test]
    fn vl10_cap_is_per_event() {
        let mut c = EventCaps::default();
        for i in 0..6 {
            c.start("event:/car/car_default_2", inst(i, 1.0, 1.0));
        }
        for i in 10..16 {
            c.start("event:/car/car_default_1", inst(i, 1.0, 1.0));
        }
        assert_eq!((c.count("event:/car/car_default_2"), c.count("event:/car/car_default_1")), (5, 5));
    }
}
