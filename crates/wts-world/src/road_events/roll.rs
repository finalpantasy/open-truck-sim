//! When a new event is rolled, records, expiry and persistence (spec section 2 and R53 to R55).

use super::data::{Master, RoadEventDef};
use super::filter::{candidates_for_item, filter, uniform, Mode, Placement, RoadItem};
use super::{seed_from, Mt19937, Rng32};

/// Minimum squared distance from the camera to the item's first node for a new roll: 550 m (R8).
pub const CAMERA_MIN_DIST_SQ: f64 = 302_500.0;

/// Options slider value to the `g_road_events` density scale (options-complete 12.2: x 0.03; the
/// earlier 0.03125 was a misread).
pub fn slider_to_scale(slider: f32) -> f32 {
    slider * 0.03
}

/// An active event (R14).
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub item: u64,
    /// Both nodes of the item, fixed point with 256 units per meter (R11).
    pub nodes: [[i32; 3]; 2],
    pub placement: Placement,
    pub def: usize,
    /// Game minutes left (R54).
    pub remaining: f32,
    pub set: u32,
    pub seed: u32,
    pub serial: u32,
    pub flags: u32,
}

/// The road item a roll runs for.
pub struct ItemRef<'a> {
    pub id: u64,
    pub nodes: [[i32; 3]; 2],
    pub road: &'a dyn RoadItem,
}

/// World state the gates read (R7, R8, R12).
#[derive(Clone, Copy, Debug)]
pub struct RollContext {
    /// The global "road events disabled" flag.
    pub disabled: bool,
    /// Game state value; 6 ends the roll (meaning open: roadevt-I).
    pub game_state: u32,
    /// The options slider value; `g_road_events` = slider x 0.03 ([`slider_to_scale`]).
    pub slider: f32,
    /// The special session mode (map-editor scene, roadevt-I): nothing new is rolled, scale 1.0.
    pub special_session: bool,
    /// Squared distance from the player camera to the item's first node; `None` = no camera.
    pub camera_dist_sq: Option<f64>,
    /// World minutes mod 1440.
    pub minute: u32,
}

/// Which gate ended a roll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Disabled,
    GameState,
    DensityZero,
    SpecialSession,
    NoCamera,
    CameraTooClose,
    Chance,
    Cap,
    Spacing,
    NoCandidates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollOutcome {
    Ended(Gate),
    /// New record at this index.
    Created(usize),
    /// Record found and its placement still verified: regenerate it from its seed.
    Restored(usize),
    /// Record found and failed the verify: deleted (kept, with a log line, in the special mode).
    Dropped,
}

/// The journey events manager's road event part.
pub struct Manager<R: Rng32> {
    pub master: Master,
    pub defs: Vec<RoadEventDef>,
    pub records: Vec<Record>,
    pub serial: u32,
    rng: R,
}

impl<R: Rng32> Manager<R> {
    /// Definitions must have had their fix-up; those outside the master's set range are removed.
    pub fn new(master: Master, mut defs: Vec<RoadEventDef>, rng: R) -> Manager<R> {
        defs.retain(|d| d.set_in_range(&master));
        Manager { master, defs, records: Vec::new(), serial: 0, rng }
    }

    /// R5: the roll for every set of an item (in the special session mode the single "all sets" call
    /// is this restore-only pass: every set with a record is verified, none is rolled) that just entered the traffic simulation, then the
    /// caller runs the detour hook. In the special session mode one restore pass covers all sets.
    pub fn item_entered(&mut self, item: &ItemRef, ctx: &RollContext) -> Vec<RollOutcome> {
        (0..self.master.set_count() as u32).map(|set| self.roll(item, set, ctx)).collect()
    }

    /// R6 to R14 for one (item, set).
    pub fn roll(&mut self, item: &ItemRef, set: u32, ctx: &RollContext) -> RollOutcome {
        // R6: restore first; no new roll for this (item, set) either way.
        if let Some(idx) = self.records.iter().position(|r| r.item == item.id && r.set == set) {
            let rec = self.records[idx].clone();
            let mut seeded = Mt19937::new(rec.seed);
            let mut v = Vec::new();
            let ok = filter(&self.defs[rec.def], item.road, Mode::Verify(rec.placement), &mut seeded, &mut v, &mut |_| {});
            if ok {
                return RollOutcome::Restored(idx);
            }
            if !ctx.special_session {
                self.records.remove(idx);
            }
            return RollOutcome::Dropped;
        }
        // R7
        if ctx.disabled {
            return RollOutcome::Ended(Gate::Disabled);
        }
        if ctx.game_state == 6 {
            return RollOutcome::Ended(Gate::GameState);
        }
        if ctx.special_session {
            return RollOutcome::Ended(Gate::SpecialSession);
        }
        let s = slider_to_scale(ctx.slider);
        if s <= 0.0 {
            return RollOutcome::Ended(Gate::DensityZero);
        }
        let set_i = set as usize;
        // R8
        match ctx.camera_dist_sq {
            None => return RollOutcome::Ended(Gate::NoCamera),
            Some(d) if d < CAMERA_MIN_DIST_SQ => return RollOutcome::Ended(Gate::CameraTooClose),
            _ => {}
        }
        // R9
        let r = uniform(self.rng.next_u32());
        if s * self.master.probability[set_i] < r {
            return RollOutcome::Ended(Gate::Chance);
        }
        // R10
        if self.records.iter().filter(|x| x.set == set).count() >= self.master.max_count[set_i] as usize {
            return RollOutcome::Ended(Gate::Cap);
        }
        // R11
        let dmin = (self.master.min_distance[set_i] / s) as f64;
        for rec in self.records.iter().filter(|x| x.set == set) {
            for a in &item.nodes {
                for b in &rec.nodes {
                    if dist_sq_fixed(a, b) < dmin * dmin {
                        return RollOutcome::Ended(Gate::Spacing);
                    }
                }
            }
        }
        // R12
        let cands = candidates_for_item(&self.defs, set, ctx.minute, item.road, &mut self.rng);
        if cands.list.is_empty() {
            return RollOutcome::Ended(Gate::NoCandidates);
        }
        // R13
        let r2 = uniform(self.rng.next_u32()) * cands.total;
        let Some(c) = cands.pick(r2).cloned() else {
            return RollOutcome::Ended(Gate::NoCandidates);
        };
        // R14
        let seed = seed_from(self.rng.next_u32());
        let rec = Record {
            item: item.id,
            nodes: item.nodes,
            placement: c.placement,
            def: c.def,
            remaining: self.defs[c.def].min_duration,
            set,
            seed,
            serial: self.serial,
            flags: 0,
        };
        self.serial += 1;
        self.records.push(rec);
        RollOutcome::Created(self.records.len() - 1)
    }

    /// R54: the world clock advanced `d` game minutes (not called in the special session mode).
    /// A record whose time ran out is deleted unless its item is currently generated; one that
    /// stays at 0 on a live item goes at the next tick after the item left (roadevt-C).
    pub fn tick(&mut self, d: f32, item_live: &dyn Fn(u64) -> bool) {
        for r in &mut self.records {
            if r.remaining > d {
                r.remaining -= d;
            } else {
                r.remaining = 0.0;
            }
        }
        self.records.retain(|r| r.remaining > 0.0 || item_live(r.item));
    }

    /// R55: deletes the record (its generated pieces and traffic objects go with it).
    pub fn remove(&mut self, idx: usize) -> Record {
        self.records.remove(idx)
    }

    /// R53: the persistent form of the records.
    pub fn save(&self) -> Vec<Saved> {
        self.records
            .iter()
            .map(|r| Saved { item: r.item, def: self.defs[r.def].name.clone(), placement: r.placement, remaining: r.remaining, seed: r.seed, set: r.set })
            .collect()
    }

    /// R53: restores saved records; a stale save (item or definition not found) is dropped and
    /// counted ("Unable to find road event item/data"). Each restored record is then verified
    /// through R6 at the next roll of its item.
    pub fn load(&mut self, saves: &[Saved], find_item: &dyn Fn(u64) -> Option<[[i32; 3]; 2]>) -> usize {
        let mut dropped = 0;
        for s in saves {
            let (Some(nodes), Some(def)) = (find_item(s.item), self.defs.iter().position(|d| d.name == s.def)) else {
                dropped += 1;
                continue;
            };
            self.records.push(Record {
                item: s.item,
                nodes,
                placement: s.placement,
                def,
                remaining: s.remaining,
                set: s.set,
                seed: s.seed,
                serial: self.serial,
                flags: 0,
            });
            self.serial += 1;
        }
        dropped
    }
}

/// What a save keeps of a record (R53).
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub item: u64,
    pub def: String,
    pub placement: Placement,
    pub remaining: f32,
    pub seed: u32,
    pub set: u32,
}

fn dist_sq_fixed(a: &[i32; 3], b: &[i32; 3]) -> f64 {
    (0..3)
        .map(|i| {
            let d = (a[i] as f64 - b[i] as f64) / 256.0;
            d * d
        })
        .sum()
}
