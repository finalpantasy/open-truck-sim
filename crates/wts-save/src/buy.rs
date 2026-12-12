//! Buying the first truck at a dealer (save-dealer.(!self.has(player, "assigned_vehicles_mode") || self.ordinal_is(player, "assigned_vehicles_mode", "truck"))d 1, 2, 4, 6, "For the implementer" 1-5), checked
//! against a stock purchase (profile 5257: Volvo VNL 2018 bought at Grand Junction, HQ Steamboat Springs).

use std::collections::HashMap;

use super::take::TextUnit;
use super::{GameSave, Placement, Poses};
use crate::bsii::{Block, Id, Struct, Value};
use crate::game::Error;

/// Screens a first truck unlocks (save-dealer.md 6; `job-offers.md` 5a rules 2 and 8).
const FIRST_TRUCK_UNLOCKS: [&str; 4] = ["jobs.company", "jobs.online", "screen.truckman", "screen.recruit_map"];

/// One first-truck purchase.
#[derive(Clone, Debug)]
pub struct Purchase {
    /// The truck as built from the offer file: the `vehicle` first, then its accessories in the
    /// offer's order, wear and plate already set (section 4). `purchase_time` is set here.
    pub truck: Vec<TextUnit>,
    /// Sum of the accessories' prices (section 1 step 2).
    pub price: i64,
    /// The HQ garage, `garage.<city>`.
    pub garage: String,
    /// The HQ city, `city.<city>`.
    pub city: String,
    /// The HQ garage's spawn point: the truck's stored pose.
    pub spawn: Placement,
    /// `vehicle.<brand>.<model>` for `game_progress.owned_trucks`.
    pub owned: String,
}

/// One trailer purchase (save-dealer.md 8).
#[derive(Clone, Debug)]
pub struct TrailerPurchase {
    /// The `trailer` first, then its accessories in the offer's order, plate set. Its
    /// `trailer_definition` names `def`.
    pub trailer: Vec<TextUnit>,
    /// The `trailer_def` copy: the def file's fields, `trailer: ""`, `source_name` = the def's name.
    pub def: TextUnit,
    /// Sum of the accessories' prices.
    pub price: i64,
    /// The chosen garage, `garage.<city>`.
    pub garage: String,
}

/// The dealer message of a first-truck purchase (first-job.md 10.1, truck-dealer-complete 4.3): the locale key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstTruckMessage {
    /// `td_msg_first_bought`: the truck is the player's vehicle now.
    FirstBought,
    /// `td_msg_first_and_busy`: a job is running in the assigned vehicle; the new truck waits in the HQ garage.
    FirstAndBusy,
}

impl FirstTruckMessage {
    pub fn key(self) -> &'static str {
        match self {
            Self::FirstBought => "td_msg_first_bought",
            Self::FirstAndBusy => "td_msg_first_and_busy",
        }
    }
}

impl GameSave {
    /// Truck mode with a job record: the purchase step puts the truck in the HQ garage and leaves the job's vehicle assigned.
    pub fn busy_on_job(&self) -> bool {
        let Ok(player) = self.first("player") else { return false };
        self.id(player, "current_job").ok().flatten().is_some() && self.text(player, "assigned_vehicles_mode").map_or(true, |m| m == "truck")
    }

    /// [`Self::buy_first_truck`] and the message the dealer shows.
    pub fn buy_first_truck_msg(&mut self, p: &Purchase) -> Result<(Id, FirstTruckMessage), Error> {
        let busy = self.busy_on_job();
        let id = self.buy_first_truck(p)?;
        Ok((id, if busy { FirstTruckMessage::FirstAndBusy } else { FirstTruckMessage::FirstBought }))
    }

    /// Gives a career with no truck its first one (section 2). Returns the truck's id. On a job the truck goes to the HQ
    /// garage and becomes `my_vehicles[0]`; the assigned vehicle stays the job's (first-job.md 10.1).
    pub fn buy_first_truck(&mut self, p: &Purchase) -> Result<Id, Error> {
        let busy = self.busy_on_job();
        let player = self.first("player")?;
        if !self.ids(player, "trucks")?.is_empty() {
            return Err(Error::Take("the player already owns a truck (later trucks: section 3, not done)".into()));
        }
        let garage = crate::text::parse_id(&p.garage).ok_or_else(|| Error::Take(format!("bad garage id {}", p.garage)))?;
        let gb = self.block_of(&garage)?;
        let slots = self.ids(gb, "vehicles")?;
        let slot = self.get(gb, "vehicles").ok().and_then(|v| match v {
            Value::IdArr(a) => a.iter().position(Id::is_null),
            _ => None,
        });
        let Some(slot) = slot else {
            return Err(Error::Take(format!("{} has no free truck slot ({} slots)", p.garage, slots.len())));
        };
        let Some(root) = p.truck.first().filter(|u| u.kind == "vehicle") else {
            return Err(Error::Take("the truck's first unit is not a vehicle".into()));
        };
        let now = self.game_time()?;

        // Units: the truck, then one profit log (steps 1, 4, 5).
        let mut next = self.by_id.keys().filter_map(|i| if let Id::Nameless(n) = i { Some(*n) } else { None }).max().unwrap_or(0) + 0x10;
        let mut fresh = || {
            let id = Id::Nameless(next);
            next += 0x10;
            id
        };
        let names: HashMap<String, Id> = p.truck.iter().map(|u| (u.name.clone(), fresh())).collect();
        let truck_id = names[&root.name].clone();
        let log_id = fresh();
        let mut truck = p.truck.clone();
        truck[0].set("purchase_time", now.to_string());
        let mut log = TextUnit { kind: "profit_log".into(), name: log_id.to_string(), fields: vec![] };
        log.set("stats_data", "0");
        log.set("acc_distance_free", "0");
        log.set("acc_distance_on_job", "0");
        log.set("history_age", "nil");
        let mut new_structs: Vec<Struct> = vec![];
        let mut units = vec![];
        for u in &truck {
            units.push(self.make_unit(u, &names, names[&u.name].clone(), &mut new_structs)?);
        }
        units.push(self.make_unit(&log, &HashMap::new(), log_id.clone(), &mut new_structs)?);
        let at = self.first("driver_player").unwrap_or(self.doc.blocks.len());
        let first_unit = self.doc.blocks.iter().position(|b| matches!(b, Block::Unit(_))).unwrap_or(self.doc.blocks.len());
        for (i, u) in units.into_iter().enumerate() {
            self.doc.blocks.insert(at + i, Block::Unit(u));
        }
        for (i, s) in new_structs.into_iter().enumerate() {
            self.doc.blocks.insert(first_unit + i, Block::Struct(s));
        }
        self.reindex();

        // Step 3: pay. The dealer only offers Purchase when the price fits the balance.
        let money = self.money()?;
        if money < p.price {
            return Err(Error::Take(format!("price {} is over the balance {money}", p.price)));
        }
        self.set_money(money - p.price)?;

        // Steps 4-5: the player's lists.
        let player = self.first("player")?;
        self.push_id(player, "trucks", truck_id.clone())?;
        self.push_id(player, "truck_profit_logs", log_id)?;

        // Step 6 and section 2: the HQ garage's first free slot.
        let gb = self.block_of(&garage)?;
        let mut slots = self.ids(gb, "vehicles")?;
        slots[slot] = truck_id.clone();
        self.set(gb, "vehicles", Value::IdArr(slots))?;

        // Step 8 and section 2: own and assigned records, both in truck mode, at the HQ spawn point.
        let city = crate::text::parse_id(&p.city).ok_or_else(|| Error::Take(format!("bad city id {}", p.city)))?;
        let place = Value::Place(self.encode_place(p.spawn.pos, p.spawn.rot));
        self.set_ordinal(player, "my_vehicles_mode", "truck")?;
        if let Some(mine) = self.ids(player, "my_vehicles")?.first().cloned() {
            let b = self.block_of(&mine)?;
            self.set(b, "vehicle", Value::Id(truck_id.clone()))?;
            self.set(b, "stored_vehicle_placement", place.clone())?;
            self.set_if(b, "stored_vehicle_city", Value::Id(city))?;
        }
        let player = self.first("player")?;
        // On a job the assigned vehicle stays the job's (first-job.md 10.1).
        if !busy {
            self.set_ordinal(player, "assigned_vehicles_mode", "truck")?;
        }
        match self.poses()?.filter(|_| !busy) {
            Some(Poses::Stored(b)) => {
                self.set(b, "vehicle", Value::Id(truck_id.clone()))?;
                self.set(b, "stored_vehicle_placement", place)?;
            }
            Some(Poses::Player(b)) => {
                self.set(b, "assigned_truck", Value::Id(truck_id.clone()))?;
                self.set(b, "truck_placement", place)?;
            }
            None => {}
        }

        // Section 6: progress and the screens a first truck unlocks.
        if let Ok(gp) = self.first("game_progress")
            && self.has(gp, "owned_trucks") {
                let mut list = match self.get(gp, "owned_trucks")? {
                    Value::StrArr(a) => a.clone(),
                    _ => vec![],
                };
                if !list.contains(&p.owned) {
                    list.push(p.owned.clone());
                }
                self.set(gp, "owned_trucks", Value::StrArr(list))?;
            }
        for s in FIRST_TRUCK_UNLOCKS {
            self.unlock_screen(s)?;
        }
        Ok(truck_id)
    }

    /// Buys a trailer into `garage` (save-dealer.md 8, measured 2026-12-08: Dry Van 28 into the HQ
    /// garage of profile 5257). Returns the trailer's id. The trailer is not set on the own truck.
    pub fn buy_trailer(&mut self, p: &TrailerPurchase) -> Result<Id, Error> {
        let player = self.first("player")?;
        let Some(root) = p.trailer.first().filter(|u| u.kind == "trailer") else {
            return Err(Error::Take("the trailer's first unit is not a trailer".into()));
        };
        if p.def.kind != "trailer_def" {
            return Err(Error::Take("the trailer definition is not a trailer_def unit".into()));
        }
        let garage = crate::text::parse_id(&p.garage).ok_or_else(|| Error::Take(format!("bad garage id {}", p.garage)))?;
        let gb = self.block_of(&garage)?;
        if !self.has(gb, "trailers") {
            return Err(Error::Take(format!("{} has no trailers list", p.garage)));
        }
        let money = self.money()?;
        if money < p.price {
            return Err(Error::Take(format!("price {} is over the balance {money}", p.price)));
        }

        // trailer_defs are shared by name: link one the player already has with the same source.
        let source = p.def.get("source_name").and_then(|v| v.first()).map(|s| s.trim().trim_matches('"').to_string());
        let mut known: HashMap<String, Id> = HashMap::new();
        let mut new_def = true;
        for d in self.ids(player, "trailer_defs")? {
            let b = self.block_of(&d)?;
            if source.is_some() && self.text(b, "source_name").ok() == source {
                known.insert(p.def.name.clone(), d);
                new_def = false;
                break;
            }
        }

        let mut units = p.trailer.clone();
        let log_name = "trailer_utilization_log.new".to_string();
        let mut log = TextUnit { kind: "trailer_utilization_log".into(), name: log_name.clone(), fields: vec![] };
        log.set_arr("entries", vec![]);
        log.set("total_driven_distance_km", "0");
        log.set("total_transported_cargoes", "0");
        log.set("total_transported_weight", "0");
        units.push(log);
        if new_def {
            units.push(p.def.clone());
        }
        // Stock writes them after the player's own records, before the owned trucks.
        let at = match self.ids(player, "trucks")?.first() {
            Some(t) => self.block_of(t)?,
            None => self.first("driver_player").unwrap_or(self.doc.blocks.len()),
        };
        let names = self.insert_units(&units, known, at)?;
        let trailer_id = names[&root.name].clone();

        self.set_money(money - p.price)?;
        let player = self.first("player")?;
        self.push_id(player, "trailers", trailer_id.clone())?;
        self.push_id(player, "trailer_utilization_logs", names[&log_name].clone())?;
        if new_def {
            self.push_id(player, "trailer_defs", names[&p.def.name].clone())?;
        }
        let gb = self.block_of(&garage)?;
        self.push_id(gb, "trailers", trailer_id.clone())?;
        self.unlock_screen("screen.trailerman")?;
        Ok(trailer_id)
    }

    /// Adds `units` (text units naming each other by `name`) as new blocks starting at block `at`, with
    /// fresh nameless ids; `known` maps names to units already in the save. Returns every name's id.
    pub(super) fn insert_units(&mut self, units: &[TextUnit], mut known: HashMap<String, Id>, at: usize) -> Result<HashMap<String, Id>, Error> {
        let mut next = self.by_id.keys().filter_map(|i| if let Id::Nameless(n) = i { Some(*n) } else { None }).max().unwrap_or(0) + 0x10;
        for u in units {
            known.insert(u.name.clone(), Id::Nameless(next));
            next += 0x10;
        }
        let mut new_structs: Vec<Struct> = vec![];
        let mut made = vec![];
        for u in units {
            made.push(self.make_unit(u, &known, known[&u.name].clone(), &mut new_structs)?);
        }
        let first_unit = self.doc.blocks.iter().position(|b| matches!(b, Block::Unit(_))).unwrap_or(self.doc.blocks.len());
        for (i, u) in made.into_iter().enumerate() {
            self.doc.blocks.insert(at + i, Block::Unit(u));
        }
        for (i, s) in new_structs.into_iter().enumerate() {
            self.doc.blocks.insert(first_unit + i, Block::Struct(s));
        }
        self.reindex();
        Ok(known)
    }

    fn money(&self) -> Result<i64, Error> {
        let bank = self.bank()?;
        self.int(bank, "money_account")
    }

    /// Appends to an id array (a text save spells an empty one `0`).
    fn push_id(&mut self, block: usize, field: &'static str, id: Id) -> Result<(), Error> {
        let mut list = self.ids(block, field)?;
        list.push(id);
        self.set(block, field, Value::IdArr(list))
    }
}
