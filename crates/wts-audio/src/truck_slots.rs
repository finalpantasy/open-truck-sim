//! The truck's own sound slots, played as the bank events they name.
//!
//! Each truck lists its sounds in `def/vehicle/truck/<truck>/<part>/sound.sui` as `sounds[]: "slot|/path.soundref"`
//! (spec `sound-rules.md`: "Slot names come from each truck's `sounds[]` lists"), and each `.soundref` names one
//! event as `source="/sound/truck/x.bank#event/path"`. The W900, for example, lists `horn` as `horn_02.bank`,
//! `air_brake` as `effects.bank#effects/air_brake` and no `air_gear` at all (sound audit F1 to F5): a sound the truck
//! does not list does not play.
//!
//! Loading ([`load_slots`]) reads and decodes on the loader thread and keeps prototypes; a [`SlotEvents`] is a set of
//! clones the game thread drives without allocating.

use std::sync::Arc;

use crate::fev::Bank;
use crate::fev_play::EventInstance;
use crate::fsb5::{Fsb5, bank_fsb5};
use crate::mixer::{Handle, Sound, VoiceParams};
use crate::truck_buses::{Bus, event_bus};

/// The parts of a truck definition that carry a `sound.sui` list.
pub const SOUND_PARTS: [&str; 5] = ["engine", "transmission", "cabin", "chassis", "interior"];

/// The `slot|path` pairs of one `sound.sui` text, in file order.
pub fn parse_sound_list(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.split("//").next().unwrap_or("").trim();
        let Some(rest) = l.strip_prefix("sounds[]:") else { continue };
        let Some(v) = rest.trim().strip_prefix('"').and_then(|v| v.split('"').next()) else { continue };
        if let Some((slot, path)) = v.split_once('|') {
            out.push((slot.trim().to_string(), path.trim().to_string()));
        }
    }
    out
}

/// The bank (archive path, no leading slash) and the event path (no `event:/`) a `.soundref` text names.
pub fn parse_soundref(text: &str) -> Option<(String, String)> {
    let rest = text.split("source=\"").nth(1)?;
    let source = rest.split('"').next()?;
    let (bank, event) = source.split_once('#')?;
    Some((bank.trim_start_matches('/').to_string(), event.to_string()))
}

/// One slot of the truck, resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct SlotRef {
    pub slot: String,
    pub bank: String,
    pub event: String,
}

/// Every slot the truck lists, resolved through its `.soundref` (`truck` as the game spells it, `kenworth.w900`).
/// A slot whose soundref is missing or unreadable is left out.
pub fn resolve(read: &dyn Fn(&str) -> Option<Vec<u8>>, truck: &str) -> Vec<SlotRef> {
    let mut out = Vec::new();
    for part in SOUND_PARTS {
        let Some(sui) = read(&format!("def/vehicle/truck/{truck}/{part}/sound.sui")) else { continue };
        for (slot, path) in parse_sound_list(&String::from_utf8_lossy(&sui)) {
            let Some(r) = read(path.trim_start_matches('/')) else { continue };
            if let Some((bank, event)) = parse_soundref(&String::from_utf8_lossy(&r)) {
                out.push(SlotRef { slot, bank, event });
            }
        }
    }
    out
}

/// A loaded slot: its event laid out with decoded samples, ready to clone.
#[derive(Clone)]
pub struct SlotProto {
    pub slot: String,
    pub event: String,
    pub bus: Bus,
    pub instance: EventInstance,
}

/// Lays out the events of the slots named in `wanted` (each bank read and parsed once, only the samples those
/// events use decoded). Slow: call it on a loader thread.
pub fn load_slots(read: &dyn Fn(&str) -> Option<Vec<u8>>, refs: &[SlotRef], wanted: &[&str]) -> Vec<SlotProto> {
    let mut out = Vec::new();
    let mut banks: Vec<&str> = refs.iter().filter(|r| wanted.contains(&r.slot.as_str())).map(|r| r.bank.as_str()).collect();
    banks.sort_unstable();
    banks.dedup();
    for bank_path in banks {
        let Some(bytes) = read(bank_path) else { continue };
        let Some(guids) = read(&format!("{bank_path}.guids")) else { continue };
        let Ok(mut bank) = Bank::parse(&bytes) else { continue };
        bank.apply_guids(&String::from_utf8_lossy(&guids));
        let image = bank_fsb5(&bytes).ok().and_then(|v| v.into_iter().next());
        let fsb = image.as_ref().and_then(|r| Fsb5::parse(&bytes[r.clone()]).ok());
        let mut cache: Vec<Option<Option<Arc<Sound>>>> = vec![None; fsb.as_ref().map_or(0, |f| f.samples.len())];
        for r in refs.iter().filter(|r| r.bank == bank_path && wanted.contains(&r.slot.as_str())) {
            let Some(ev) = bank.event_by_path(&format!("event:/{}", r.event)).cloned() else { continue };
            let mut loader = |i: u32| -> Option<Arc<Sound>> {
                let (image, fsb) = (image.as_ref()?, fsb.as_ref()?);
                let slot = cache.get_mut(i as usize)?;
                if slot.is_none() {
                    *slot = Some(crate::decode::fsb5_sample(&bytes[image.clone()], fsb, i as usize).ok().map(Arc::new));
                }
                slot.as_ref().and_then(|s| s.clone())
            };
            if let Ok(instance) = EventInstance::new(&bank, &ev, &mut loader) {
                out.push(SlotProto { slot: r.slot.clone(), event: r.event.clone(), bus: event_bus(&r.event).unwrap_or(Bus::Effects), instance });
            }
        }
    }
    out
}

struct Item {
    slot: String,
    event: String,
    bus: Bus,
    inst: EventInstance,
    running: bool,
    held: bool,
}

/// The slot events of one truck, driven by name. `update` allocates nothing.
pub struct SlotEvents {
    items: Vec<Item>,
    /// How many events were started, for the end-of-run log.
    pub fired: u32,
}

impl SlotEvents {
    pub fn new(protos: &[SlotProto]) -> SlotEvents {
        SlotEvents { items: protos.iter().map(|p| Item { slot: p.slot.clone(), event: p.event.clone(), bus: p.bus, inst: p.instance.clone(), running: false, held: false }).collect(), fired: 0 }
    }

    /// The truck lists this slot and its event loaded.
    pub fn has(&self, slot: &str) -> bool {
        self.items.iter().any(|i| i.slot == slot)
    }

    /// The first loaded slot whose name starts with `prefix` (`air_gear` finds `air_gear_2` too).
    pub fn find_prefix(&self, prefix: &str) -> Option<&str> {
        self.items.iter().find(|i| i.slot.starts_with(prefix)).map(|i| i.slot.as_str())
    }

    /// Starts the slot's event from the top with `play` 1 (a one-shot: a click, a release, a clunk). False when the
    /// truck has no such slot.
    pub fn fire(&mut self, slot: &str) -> bool {
        let Some(i) = self.items.iter_mut().find(|i| i.slot == slot) else { return false };
        i.inst.restart();
        i.inst.set_parameter("play", 1.0);
        i.running = true;
        self.fired += 1;
        true
    }

    /// Sets a parameter of the slot's event (`air_pressure`, ...). False when there is no such slot or parameter.
    pub fn set(&mut self, slot: &str, parameter: &str, value: f32) -> bool {
        self.items.iter_mut().find(|i| i.slot == slot).is_some_and(|i| i.inst.set_parameter(parameter, value))
    }

    /// A held sound (horn, air horn): pressed starts the event with `play` 1; released sets `play` 0, and the event
    /// plays its own tail (its loop region holds only while `play` is up). False when there is no such slot.
    pub fn hold(&mut self, slot: &str, down: bool) -> bool {
        let Some(i) = self.items.iter_mut().find(|i| i.slot == slot) else { return false };
        if down && !i.held {
            i.inst.restart();
            i.running = true;
            self.fired += 1;
        }
        i.held = down;
        i.inst.set_parameter("play", if down { 1.0 } else { 0.0 });
        true
    }

    /// A loop the game starts and stops (`interior/noise`: started when the truck starts rolling, stopped when it
    /// stops, `sound-rules` 3.3 `[measured]`): starts the event when `on` rises, stops its voices when it falls.
    pub fn run(&mut self, audio: &mut Handle, slot: &str, on: bool) -> bool {
        let Some(i) = self.items.iter_mut().find(|i| i.slot == slot) else { return false };
        if on && !i.held {
            i.inst.restart();
            i.inst.set_parameter("play", 1.0);
            i.running = true;
            self.fired += 1;
        } else if !on && i.held {
            i.inst.stop(audio, 0.05);
            i.running = false;
        }
        i.held = on;
        true
    }

    /// Advances every running event and sends its voices, each at `gain(bus, event)` times its own level.
    pub fn update(&mut self, audio: &mut Handle, dt: f32, gain: &dyn Fn(Bus, &str) -> f32) {
        for i in &mut self.items {
            if !i.running {
                continue;
            }
            i.inst.advance(dt);
            let g = gain(i.bus, &i.event);
            let cab = i.bus != Bus::Interior;
            i.inst.apply(audio, &|v, pitch| VoiceParams { gain: v * g, pitch, cab, ..VoiceParams::default() });
            // Ended: its stop command ran, or nothing sounds any more after the start (one-shots played out).
            if i.inst.finished() || (!i.held && i.inst.cursor() > 0.0 && i.inst.sounding().next().is_none()) {
                i.running = false;
            }
        }
    }

    pub fn stop(&mut self, audio: &mut Handle) {
        for i in &mut self.items {
            i.inst.stop(audio, 0.05);
            i.running = false;
        }
    }
}

/// The slots the one-shot player drives by name.
pub const ONE_SHOT_SLOTS: &[&str] = &[
    "horn",
    "air_horn",
    "air_brake",
    "air_gear",
    "air_gear_2",
    "air_gear_3",
    "stick_park_brake",
    "stick_park_brake_off",
    "stick_blinker",
    "stick_blinker_off",
    "stick_hazard_warning",
    "stick_wipers",
    "stick_retarder",
    "retarder",
    "stick_lights",
    "stick_high_beam",
    "stick_light_horn",
    "blinker_on",
    "blinker_off",
    "hook_attach",
    "hook_detach",
    "trailer_cables",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_sound_list_and_the_soundref() {
        let sui = "# comment\n\tsounds:2\n\tsounds[]: \"horn|/sound/truck/horn/horn_02.soundref\"\n\tsounds[]: \"air_brake|/sound/truck/default/effects_air_brake.soundref\" // x\n";
        assert_eq!(
            parse_sound_list(sui),
            vec![("horn".into(), "/sound/truck/horn/horn_02.soundref".into()), ("air_brake".into(), "/sound/truck/default/effects_air_brake.soundref".into())]
        );
        assert_eq!(parse_soundref("\u{feff}source=\"/sound/truck/horn_02.bank#horn/horn_02\"\n"), Some(("sound/truck/horn_02.bank".into(), "horn/horn_02".into())));
        assert_eq!(parse_soundref("nothing"), None);
    }

    #[test]
    fn resolves_only_what_the_truck_lists() {
        let read = |p: &str| -> Option<Vec<u8>> {
            Some(
                match p {
                    "def/vehicle/truck/t.x/cabin/sound.sui" => "sounds[]: \"horn|/h.soundref\"",
                    "def/vehicle/truck/t.x/transmission/sound.sui" => "sounds[]: \"gear_grind|/g.soundref\"",
                    "h.soundref" => "source=\"/sound/truck/horn_02.bank#horn/horn_02\"",
                    "g.soundref" => "source=\"/sound/truck/effects.bank#effects/gear_grind\"",
                    _ => return None,
                }
                .as_bytes()
                .to_vec(),
            )
        };
        let refs = resolve(&read, "t.x");
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0], SlotRef { slot: "gear_grind".into(), bank: "sound/truck/effects.bank".into(), event: "effects/gear_grind".into() });
        assert!(!refs.iter().any(|r| r.slot.starts_with("air_gear")), "no air gear slot, no air gear sound");
        assert_eq!(event_bus(&refs[1].event), Some(Bus::Effects));
    }
}
