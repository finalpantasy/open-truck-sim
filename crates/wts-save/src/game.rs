//! Typed view of a `game.sii` over the lossless [`bsii::Document`]. Units we use are read into
//! structs; every other unit stays raw in the document, so writing back loses nothing.
//!
//! Field meanings (unit kind / field name) are read from game-written saves and checked
//! against leonlarsson/truck-save-editor's schema notes:
//! - money: `bank.money_account`
//! - truck pose: `player.assigned_vehicles` -> `player_vehicles.stored_vehicle_placement`, or
//!   `player.truck_placement` in saves without `assigned_vehicles`
//! - trailer pose: `player_vehicles.stored_trailer_placements[0]`, `stored_trailer_attached`
//! - job: `player.current_job` -> `player_job` (cargo, source/target company, planned km)
//! - clock: `economy.game_time` (minutes since the start of the career)
//! - garages: `garage` units, `status` (0 = not owned)
//! - truck model: `vehicle.accessories` -> `vehicle_accessory.data_path` under `/def/vehicle/truck/`

use std::collections::HashMap;

use crate::bsii::{self, Block, Document, Id, Value};

#[path = "take.rs"]
mod take;
pub use take::{cargo_load_minutes, parked_at, read_units, rear_point, CargoTake, RuntimeOffer, Take, TextUnit};
#[path = "take_parts.rs"]
mod take_parts;
pub use take_parts::{chain_members, draw_trailer_pair, ferry_table, ferry_time_price, fill_chain, flatten_chain, job_trailer, quick_fill_ratio, quick_units, seed as take_seed, unit_tree, unload_spot, FerryEntry, MemberJob, TruckWear};
#[path = "select.rs"]
mod select;
pub use select::JobPick;
#[path = "buy.rs"]
mod buy;
pub use buy::{Purchase, TrailerPurchase};
#[path = "gps_lists.rs"]
mod gps_lists;
pub use gps_lists::{GpsLists, GpsPoint, NONE_POS};
#[path = "cheat.rs"]
mod cheat;
pub use cheat::{facing, SKILLS};
#[path = "use_trailer.rs"]
mod use_trailer;
pub use use_trailer::{use_poses, UseTrailer, HITCH_6X2_CH28_M, USE_APPROACH_M, USE_UNLOCKS};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no `{0}` unit in the save")]
    NoUnit(&'static str),
    #[error("unit `{0}` has no field `{1}`")]
    NoField(String, &'static str),
    #[error("`{0}.{1}` has an unexpected type")]
    Type(String, &'static str),
    #[error("unit {0} referenced but not found")]
    Dangling(Id),
    #[error("`{0}.{1}` cannot hold {2}")]
    Range(String, &'static str, i64),
    #[error("take job: {0}")]
    Take(String),
}

/// The unit holding the driven truck's and trailer's poses (see `GameSave::poses`).
#[derive(Clone, Copy, Debug)]
enum Poses {
    /// A `player_vehicles` unit (`stored_vehicle_placement`, `stored_trailer_placements`).
    Stored(usize),
    /// The `player` unit (`truck_placement`, `trailer_placement`).
    Player(usize),
}

impl Poses {
    /// (block, truck pose field, trailer pose field)
    fn fields(self) -> (usize, &'static str, &'static str) {
        match self {
            Poses::Stored(b) => (b, "stored_vehicle_placement", "stored_trailer_placements"),
            Poses::Player(b) => (b, "truck_placement", "trailer_placement"),
        }
    }
}

/// A position and rotation (w, x, y, z) as the save stores them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub pos: [f64; 3],
    pub rot: [f32; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobInfo {
    pub cargo: String,
    pub source_company: String,
    pub target_company: String,
    pub planned_km: u32,
    /// The last game minute the delivery is on time; 0 when the save has none.
    pub time_upper_limit: u32,
    pub cargo_mass_kg: f32,
    pub target: Placement,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Garage {
    pub city: String,
    pub status: u32,
    pub vehicles: usize,
    pub drivers: usize,
}

/// What a save writes into `profile.sii` (spec `save-format.md` 9.2).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileMirror {
    pub experience: u64,
    /// Sum of `total_distances_by_mode[]`, km.
    pub distance: u64,
    pub game_time: u32,
    /// `economy.relations[]`, the profile's `cached_stats[]`.
    pub relations: Vec<u8>,
    /// `delivery_log.cached_jobs_count`.
    pub deliveries: u32,
    /// Entries of `player.trucks[]`.
    pub trucks: u32,
    /// Owned garages that are not large, and owned large garages.
    pub garages_small: u32,
    pub garages_large: u32,
    /// Sums of `total_game_times_by_mode[]` and `total_real_times_by_mode[]`.
    pub game_minutes: u64,
    pub real_minutes: u64,
    /// The own truck's model token (`volvo.vnl`), empty without one.
    pub truck_model: String,
    /// `<model>:<count>` of the owned trucks, joined by `,`.
    pub models_owned: String,
    /// Entries of `player.trailers[]`.
    pub trailers: u32,
}

/// `volvo.vnl` from `/def/vehicle/truck/volvo.vnl/data.sii`.
fn model_of(path: &str) -> String {
    path.trim_start_matches("/def/vehicle/truck/").trim_end_matches("/data.sii").to_string()
}

/// The parts of a save `ots` starts from.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub money: i64,
    pub xp: u32,
    pub game_time_min: u32,
    pub truck: Option<Placement>,
    pub truck_def: Option<String>,
    pub trailer: Option<Placement>,
    pub trailer_attached: bool,
    pub trailer_def: Option<String>,
    pub job: Option<JobInfo>,
    pub hq_city: String,
    pub garages_owned: Vec<Garage>,
}

/// Driving since a save was written, for [`GameSave::add_driven`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Driven {
    /// Game km the truck drove.
    pub distance_km: f64,
    /// Game minutes passed.
    pub game_min: u32,
    /// Real minutes played.
    pub real_min: u32,
    /// XP per free-roam km (`exp_free_roam`, `def/economy_data.sii`).
    pub exp_free_roam: f32,
    /// Free-roam km that trigger a report (`free_roam_report_limit`, `def/economy_data.sii`).
    pub free_roam_limit: u32,
    /// Game km the player's trailer moved (coupled); its own odometer (save-delivery.md 8.1).
    pub trailer_km: f64,
}

impl Driven {
    /// The stock values of `def/economy_data.sii` (economy.md 2: 0.4969 XP per km, 161 km).
    pub const EXP_FREE_ROAM: f32 = 0.4969;
    pub const FREE_ROAM_LIMIT: u32 = 161;
}

/// What [`GameSave::add_driven`] changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrivenResult {
    /// Whole km the truck's odometer counted (the km the career counters got).
    pub km: u32,
    /// XP paid by free-roam reports.
    pub free_roam_xp: u64,
}

/// What the economy decided for a delivery, for [`GameSave::job_log_entry`] (save-delivery.md 2).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DeliveryResult {
    /// XP of the delivery (#4).
    pub xp: i64,
    /// Pay after late and damage deductions (#5).
    pub pay: i64,
    /// Pay before those deductions (#13).
    pub pay_before: i64,
    /// Cargo damage, 0..1 (#7).
    pub cargo_damage: f32,
    /// Parking choice at the delivery point (#11): 3 hard, 2 medium, 1 easy or skipped.
    pub parking: u32,
    /// The rig was put straight onto the delivery spot (#10).
    pub teleported: bool,
}

/// The 24 `params` of a `delivery_log_entry` (save-delivery.md 2), as the save's strings.
#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry(pub Vec<String>);

impl LogEntry {
    /// A free-roam report (save-delivery.md 2, "other writers"): game time, XP, km, #11 1, #22 -1.0,
    /// the rest 0 or "".
    pub fn free_roam(game_min: u32, xp: u64, km: u32) -> Self {
        let mut p: Vec<String> = (0..24).map(|i| if [1, 2, 3, 16, 19, 20].contains(&i) { String::new() } else { "0".into() }).collect();
        p[0] = game_min.to_string();
        p[4] = xp.to_string();
        p[6] = km.to_string();
        p[7] = "0.000".into();
        p[11] = "1".into();
        p[18] = "freerm".into();
        p[22] = "-1.000".into();
        LogEntry(p)
    }
}

/// A `profit_log_entry` (save-delivery.md 3, 11.1): wage and maintenance 0 and the five names "";
/// `timestamp_day` is the game day when it is added.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfitEntry {
    pub revenue: i64,
    /// A paid refuel's price (11.2); 0 for every other report.
    pub fuel: i64,
    pub distance: u32,
    pub on_job: bool,
    pub cargo_count: u32,
}

impl ProfitEntry {
    /// The delivery's entry from its `delivery_log` params: revenue #5 (pay), distance #6 (whole km),
    /// cargo count #23 (units).
    pub fn delivery(e: &LogEntry) -> Option<Self> {
        let n = |i: usize| e.0.get(i)?.parse::<f64>().ok();
        Some(ProfitEntry { revenue: n(5)? as i64, fuel: 0, distance: n(6)?.max(0.0) as u32, on_job: true, cargo_count: n(23)?.max(0.0) as u32 })
    }
}

/// `v` in the integer type of `like_this`; `None` for a non-integer field or a value it cannot hold.
fn like(like_this: &Value, v: i64) -> Option<Value> {
    Some(match like_this {
        Value::U32(_) => Value::U32(u32::try_from(v).ok()?),
        Value::I32(_) => Value::I32(i32::try_from(v).ok()?),
        Value::U64(_) => Value::U64(u64::try_from(v).ok()?),
        Value::I64(_) => Value::I64(v),
        Value::U16(_) => Value::U16(u16::try_from(v).ok()?),
        _ => return None,
    })
}

/// A game save: the lossless document plus an index from unit id to block.
pub struct GameSave {
    pub doc: Document,
    by_id: HashMap<Id, usize>,
    /// Structure name -> structure id.
    /// A text save can define a kind more than once (units of one kind with different field lists).
    struct_ids: HashMap<String, Vec<u32>>,
    /// Read from a text save (from_text.rs): values carry the type their spelling gave, so a
    /// set may change a value's type (an integral float printed as an integer).
    text: bool,
}

impl GameSave {
    pub fn new(doc: Document) -> Self {
        let mut by_id = HashMap::new();
        let mut struct_ids = HashMap::new();
        for (i, b) in doc.blocks.iter().enumerate() {
            match b {
                Block::Unit(u) => {
                    by_id.insert(u.id.clone(), i);
                }
                Block::Struct(s) => {
                    struct_ids.entry(s.name.clone()).or_insert_with(Vec::new).push(s.id);
                }
            }
        }
        GameSave { doc, by_id, struct_ids, text: false }
    }

    /// A save read from SII text; written back as text.
    pub fn from_text(doc: Document) -> Self {
        GameSave { text: true, ..GameSave::new(doc) }
    }

    pub fn is_text(&self) -> bool {
        self.text
    }

    fn field_index(&self, struct_id: u32, name: &str) -> Option<usize> {
        let s = self.doc.structs().find(|s| s.id == struct_id)?;
        s.fields.iter().position(|f| f.name == name)
    }

    fn kind_name(&self, struct_id: u32) -> String {
        self.doc.structs().find(|s| s.id == struct_id).map(|s| s.name.clone()).unwrap_or_default()
    }

    /// Block index of the first unit of this kind.
    pub fn first(&self, kind: &'static str) -> Result<usize, Error> {
        let sids = self.struct_ids.get(kind).ok_or(Error::NoUnit(kind))?;
        self.doc
            .blocks
            .iter()
            .position(|b| matches!(b, Block::Unit(u) if sids.contains(&u.struct_id)))
            .ok_or(Error::NoUnit(kind))
    }

    /// Block indices of every unit of this kind.
    pub fn all(&self, kind: &str) -> Vec<usize> {
        let Some(sids) = self.struct_ids.get(kind) else { return vec![] };
        (0..self.doc.blocks.len())
            .filter(|&i| matches!(&self.doc.blocks[i], Block::Unit(u) if sids.contains(&u.struct_id)))
            .collect()
    }

    pub fn block_of(&self, id: &Id) -> Result<usize, Error> {
        self.by_id.get(id).copied().ok_or_else(|| Error::Dangling(id.clone()))
    }

    pub fn get(&self, block: usize, field: &'static str) -> Result<&Value, Error> {
        let Block::Unit(u) = &self.doc.blocks[block] else { unreachable!("unit index") };
        let i = self
            .field_index(u.struct_id, field)
            .ok_or_else(|| Error::NoField(self.kind_name(u.struct_id), field))?;
        Ok(&u.values[i])
    }

    pub fn set(&mut self, block: usize, field: &'static str, v: Value) -> Result<(), Error> {
        let sid = match &self.doc.blocks[block] {
            Block::Unit(u) => u.struct_id,
            _ => unreachable!("unit index"),
        };
        let i = self.field_index(sid, field).ok_or_else(|| Error::NoField(self.kind_name(sid), field))?;
        let Block::Unit(u) = &mut self.doc.blocks[block] else { unreachable!() };
        if !self.text && std::mem::discriminant(&u.values[i]) != std::mem::discriminant(&v) {
            return Err(Error::Type(self.kind_name(sid), field));
        }
        u.values[i] = v;
        Ok(())
    }

    pub fn id(&self, block: usize, field: &'static str) -> Result<Option<Id>, Error> {
        match self.get(block, field)? {
            Value::Id(id) if id.is_null() => Ok(None),
            Value::Id(id) => Ok(Some(id.clone())),
            _ => Err(Error::Type(String::new(), field)),
        }
    }

    pub fn ids(&self, block: usize, field: &'static str) -> Result<Vec<Id>, Error> {
        match self.get(block, field)? {
            Value::IdArr(a) => Ok(a.clone()),
            // Text spells an empty array `key: 0`.
            Value::U32(0) if self.text => Ok(vec![]),
            _ => Err(Error::Type(String::new(), field)),
        }
    }

    pub fn int(&self, block: usize, field: &'static str) -> Result<i64, Error> {
        Ok(match self.get(block, field)? {
            Value::I32(x) => *x as i64,
            Value::U32(x) => *x as i64,
            Value::I64(x) => *x,
            Value::U64(x) => *x as i64,
            Value::U16(x) => *x as i64,
            _ => return Err(Error::Type(String::new(), field)),
        })
    }

    /// The def name of trailer unit `t` (`trailer_def.scs.box...`). A company trailer names the def;
    /// an owned trailer points at the player's copy (a nameless `trailer_def` unit), whose
    /// `source_name` is the def name (save-dealer.md 8a). `None` when unset or null.
    pub fn trailer_def_name(&self, t: usize) -> Result<Option<String>, Error> {
        if !self.has(t, "trailer_definition") {
            return Ok(None);
        }
        Ok(match self.get(t, "trailer_definition")? {
            Value::Id(Id::Nameless(n)) => {
                let b = self.block_of(&Id::Nameless(*n))?;
                Some(self.text(b, "source_name")?).filter(|s| !s.is_empty())
            }
            _ => Some(self.text(t, "trailer_definition")?).filter(|s| !s.is_empty() && s != "null"),
        })
    }

    pub fn text(&self, block: usize, field: &'static str) -> Result<String, Error> {
        Ok(match self.get(block, field)? {
            Value::Str(s) => s.clone(),
            Value::Token(t) => bsii::token_to_string(*t),
            Value::Id(id) => id.to_string(),
            // A text save reads a bare string by its spelling: `123`, `true`.
            Value::U32(x) if self.text => x.to_string(),
            Value::I32(x) if self.text => x.to_string(),
            Value::I64(x) if self.text => x.to_string(),
            Value::U64(x) if self.text => x.to_string(),
            Value::Bool(b) if self.text => (if *b != 0 { "true" } else { "false" }).to_string(),
            _ => return Err(Error::Type(String::new(), field)),
        })
    }

    pub fn place(&self, block: usize, field: &'static str) -> Result<Placement, Error> {
        match self.get(block, field)? {
            Value::Place(p) => {
                let (pos, rot) = bsii::placement(p);
                Ok(Placement { pos, rot })
            }
            _ => Err(Error::Type(String::new(), field)),
        }
    }

    fn has(&self, block: usize, field: &str) -> bool {
        let Block::Unit(u) = &self.doc.blocks[block] else { return false };
        self.field_index(u.struct_id, field).is_some()
    }

    /// Where the driven truck's and trailer's poses live. Saves with `player.assigned_vehicles`
    /// keep them in a `player_vehicles` unit; saves without it keep them on `player` itself
    /// (`truck_placement`, `trailer_placement`, `assigned_truck`, `assigned_trailer`,
    /// `assigned_trailer_connected`; seen in a game-written ATS profile, 2026-12-08).
    fn poses(&self) -> Result<Option<Poses>, Error> {
        let player = self.first("player")?;
        if !self.has(player, "assigned_vehicles") && self.has(player, "truck_placement") {
            return Ok(Some(Poses::Player(player)));
        }
        match self.id(player, "assigned_vehicles")? {
            Some(id) => Ok(Some(Poses::Stored(self.block_of(&id)?))),
            None => Ok(None),
        }
    }

    pub fn bank(&self) -> Result<usize, Error> {
        self.first("bank")
    }

    /// Adds a company referenced by a generated offer to a text career's company list. New
    /// careers populate this list as jobs are materialized, using the fields in `first::game_text`.
    pub fn ensure_runtime_company(&mut self, name: &str) -> Result<(), Error> {
        let (company, _) = name.strip_prefix("company.volatile.").and_then(|name| name.split_once('.')).ok_or_else(|| Error::Take(format!("invalid company name {name}")))?;
        let id = crate::text::parse_id(name).ok_or_else(|| Error::Take(format!("invalid company id {name}")))?;
        if self.by_id.contains_key(&id) {
            return Ok(());
        }
        if !self.text {
            return Err(Error::Take(format!("company {name} is missing from the binary save")));
        }
        let mut companies = self.ids(self.first("economy")?, "companies")?;
        let text = format!("SiiNunit\n{{\ncompany : {name} {{\n permanent_data: company.permanent.{company}\n delivered_trailer: null\n delivered_pos: 0\n job_offer: 0\n discovered: true\n}}\n}}");
        let doc = crate::from_text::to_document(&text).map_err(|e| Error::Take(e.to_string()))?;
        let mut schema = doc.structs().next().ok_or_else(|| Error::Take("no company schema".into()))?.clone();
        let mut unit = doc.units().next().ok_or_else(|| Error::Take("no company unit".into()))?.clone();
        let compatible = self.doc.structs().find(|s| s.name == schema.name && s.fields == schema.fields).map(|s| s.id);
        let sid = match compatible {
            Some(sid) => sid,
            None => {
                schema.id = self.doc.structs().map(|s| s.id).max().unwrap_or(0) + 1;
                let sid = schema.id;
                let at = self.doc.blocks.iter().position(|b| matches!(b, Block::Unit(_))).unwrap_or(self.doc.blocks.len());
                self.doc.blocks.insert(at, Block::Struct(schema));
                sid
            }
        };
        unit.struct_id = sid;
        self.doc.blocks.push(Block::Unit(unit));
        self.reindex();
        if !companies.contains(&id) {
            companies.push(id);
        }
        let economy = self.first("economy")?;
        self.set(economy, "companies", Value::IdArr(companies))
    }

    pub fn summary(&self) -> Result<Summary, Error> {
        let econ = self.first("economy")?;
        let player = self.first("player")?;
        let bank = self.bank()?;
        let (mut truck, mut trailer, mut attached, mut truck_def, mut trailer_def) = (None, None, false, None, None);
        let poses = self.poses()?;
        if let Some(Poses::Player(p)) = poses {
            truck = Some(self.place(p, "truck_placement")?);
            if let Some(v) = self.id(p, "assigned_truck")? {
                truck_def = self.truck_def(self.block_of(&v)?)?;
            }
            if let Some(t) = self.id(p, "assigned_trailer")? {
                trailer = Some(self.place(p, "trailer_placement")?);
                attached = matches!(self.get(p, "assigned_trailer_connected")?, Value::Bool(b) if *b != 0);
                trailer_def = self.trailer_def_name(self.block_of(&t)?)?;
            }
        }
        if let Some(Poses::Stored(pv)) = poses {
            truck = Some(self.place(pv, "stored_vehicle_placement")?);
            if let Value::PlaceArr(a) = self.get(pv, "stored_trailer_placements")? {
                trailer = a.first().map(|p| {
                    let (pos, rot) = bsii::placement(p);
                    Placement { pos, rot }
                });
            }
            attached = matches!(self.get(pv, "stored_trailer_attached")?, Value::Bool(b) if *b != 0);
            if let Some(v) = self.id(pv, "vehicle")? {
                truck_def = self.truck_def(self.block_of(&v)?)?;
            }
            if let Some(t) = self.id(pv, "trailer")? {
                trailer_def = self.trailer_def_name(self.block_of(&t)?)?;
            }
        }
        let job = match self.id(player, "current_job")? {
            Some(j) => {
                let j = self.block_of(&j)?;
                // The whole chain's load: each member carries its mass_ratio share (save-job-take.md 7.2).
                let mut mass = 0.0;
                let mut next = self.id(j, "company_trailer")?.map(|t| self.block_of(&t)).transpose()?;
                for _ in 0..16 {
                    let Some(t) = next else { break };
                    if let Value::F32(b) = self.get(t, "cargo_mass")? {
                        mass += f32::from_bits(*b);
                    }
                    next = match self.has(t, "slave_trailer").then(|| self.id(t, "slave_trailer")) {
                        Some(r) => r?.map(|id| self.block_of(&id)).transpose()?,
                        None => None,
                    };
                }
                Some(JobInfo {
                    cargo: self.text(j, "cargo")?,
                    source_company: self.text(j, "source_company")?,
                    target_company: self.text(j, "target_company")?,
                    planned_km: self.int(j, "planned_distance_km")? as u32,
                    time_upper_limit: self.int(j, "time_upper_limit").unwrap_or(0).max(0) as u32,
                    cargo_mass_kg: mass,
                    target: self.place(j, "target_placement")?,
                })
            }
            None => None,
        };
        let mut garages_owned = Vec::new();
        for g in self.all("garage") {
            let status = self.int(g, "status")? as u32;
            if status != 0 {
                let Block::Unit(u) = &self.doc.blocks[g] else { unreachable!() };
                let city = u.id.to_string().trim_start_matches("garage.").to_string();
                let n = |f| self.ids(g, f).map(|v| v.iter().filter(|x| !x.is_null()).count());
                garages_owned.push(Garage { city, status, vehicles: n("vehicles")?, drivers: n("drivers")? });
            }
        }
        Ok(Summary {
            money: self.int(bank, "money_account")?,
            xp: self.int(econ, "experience_points")? as u32,
            game_time_min: self.int(econ, "game_time")? as u32,
            truck,
            truck_def,
            trailer,
            trailer_attached: attached,
            trailer_def,
            job,
            hq_city: self.text(player, "hq_city")?,
            garages_owned,
        })
    }

    /// `/def/vehicle/truck/<brand.model>/data.sii` from the vehicle's accessories.
    fn truck_def(&self, vehicle: usize) -> Result<Option<String>, Error> {
        for a in self.ids(vehicle, "accessories")? {
            let Ok(b) = self.block_of(&a) else { continue };
            if let Ok(p) = self.text(b, "data_path")
                && p.starts_with("/def/vehicle/truck/") && p.ends_with("/data.sii") {
                    return Ok(Some(p));
                }
        }
        Ok(None)
    }

    pub fn set_money(&mut self, money: i64) -> Result<(), Error> {
        let bank = self.bank()?;
        // A value the field cannot hold is refused, not wrapped (a wrap turns a big balance
        // negative or a debt into billions).
        let range = || Error::Range("bank".into(), "money_account", money);
        let v = match self.get(bank, "money_account")? {
            Value::I64(_) => Value::I64(money),
            Value::I32(_) => Value::I32(i32::try_from(money).map_err(|_| range())?),
            Value::U32(_) => Value::U32(u32::try_from(money).map_err(|_| range())?),
            _ => return Err(Error::Type("bank".into(), "money_account")),
        };
        self.set(bank, "money_account", v)
    }

    /// Takes `amount` from the bank, even below 0 (economy.md 8.1): crossing from 0 or more to below
    /// 0 sets `bank.overdraft` and restarts `overdraft_timer`. The debt mail is not written (mail
    /// units are not specced).
    pub fn withdraw(&mut self, amount: i64) -> Result<(), Error> {
        let bank = self.bank()?;
        let before = self.int(bank, "money_account")?;
        let after = before - amount;
        self.set_money(after)?;
        if before >= 0 && after < 0 && self.has(bank, "overdraft") {
            self.set(bank, "overdraft", Value::Bool(1))?;
            if self.has(bank, "overdraft_timer") {
                let z = like(self.get(bank, "overdraft_timer")?, 0).unwrap_or(Value::F32(0));
                self.set(bank, "overdraft_timer", z)?;
            }
        }
        Ok(())
    }

    /// A refuel the player pays for (save-delivery.md 11.2): only when the driven truck is one of
    /// `player.trucks[]` (with a quick-job truck the employer pays and nothing changes). Then price =
    /// `pump_total` rounded half up, the bank pays it, `economy.total_fuel_litres` grows by `litres`
    /// rounded the same way and `total_fuel_price` by the price, and in truck mode one profit entry
    /// with `fuel` = price goes to the player's logs. Returns the price paid (0 when the employer
    /// pays).
    pub fn pay_refuel(&mut self, litres: f64, pump_total: f64) -> Result<i64, Error> {
        let Some(t) = self.driven_truck()? else { return Ok(0) };
        let player = self.first("player")?;
        let tid = match &self.doc.blocks[t] {
            Block::Unit(u) => u.id.clone(),
            _ => return Ok(0),
        };
        if !(self.has(player, "trucks") && self.ids(player, "trucks")?.contains(&tid)) {
            return Ok(0);
        }
        let half_up = |x: f64| (x + 0.5).floor().max(0.0) as i64;
        let (price, l) = (half_up(pump_total), half_up(litres));
        self.withdraw(price)?;
        let econ = self.first("economy")?;
        for (f, add) in [("total_fuel_litres", l), ("total_fuel_price", price)] {
            if self.has(econ, f) {
                let nv = like(self.get(econ, f)?, self.int(econ, f)? + add).ok_or(Error::Type("economy".into(), f))?;
                self.set(econ, f, nv)?;
            }
        }
        let player = self.first("player")?;
        let truck_mode = !self.has(player, "assigned_vehicles_mode") || self.ordinal_is(player, "assigned_vehicles_mode", "truck");
        if truck_mode {
            self.add_profit_entry(ProfitEntry { revenue: 0, fuel: price, distance: 0, on_job: false, cargo_count: 0 })?;
        }
        Ok(price)
    }

    /// Moves the assigned truck; a stored trailer moves by the same offset and turn.
    pub fn move_truck(&mut self, to: Placement) -> Result<(), Error> {
        let poses = self.poses()?.ok_or(Error::NoUnit("player_vehicles"))?;
        let (b, truck_f, trailer_f) = poses.fields();
        let from = self.place(b, truck_f)?;
        self.set(b, truck_f, Value::Place(self.encode_place(to.pos, to.rot)))?;
        let turn = qmul(to.rot, qconj(from.rot));
        let carry = |p: &Vec<u32>| {
            let (pos, rot) = bsii::placement(p);
            let rel = [pos[0] - from.pos[0], pos[1] - from.pos[1], pos[2] - from.pos[2]];
            let r = qrot(turn, rel);
            let np = [to.pos[0] + r[0], to.pos[1] + r[1], to.pos[2] + r[2]];
            self.encode_place(np, qmul(turn, rot))
        };
        let moved = match self.get(b, trailer_f)? {
            Value::PlaceArr(a) => Value::PlaceArr(a.iter().map(carry).collect()),
            Value::Place(p) => Value::Place(carry(p)),
            _ => return Ok(()),
        };
        // A chain in the player layout keeps its dollies and rear trailers in a second array.
        let slaves = match (matches!(poses, Poses::Player(_)) && self.has(b, "slave_trailer_placements")).then(|| self.get(b, "slave_trailer_placements")).transpose()? {
            Some(Value::PlaceArr(a)) if !a.is_empty() => Some(Value::PlaceArr(a.iter().map(carry).collect())),
            _ => None,
        };
        self.set(b, trailer_f, moved)?;
        if let Some(s) = slaves {
            self.set(b, "slave_trailer_placements", s)?;
        }
        Ok(())
    }

    /// Sets the stored pose of the first trailer (for an uncoupled trailer that stayed put
    /// while the truck moved, or a trailer whose pose the simulation knows exactly).
    pub fn set_trailer(&mut self, to: Placement, attached: bool) -> Result<(), Error> {
        let pv = match self.poses()?.ok_or(Error::NoUnit("player_vehicles"))? {
            Poses::Player(p) => {
                if self.id(p, "assigned_trailer")?.is_some() {
                    let from = self.place(p, "trailer_placement")?;
                    self.set(p, "trailer_placement", Value::Place(self.encode_place(to.pos, to.rot)))?;
                    // The rest of a chain keeps its layout behind the head trailer.
                    if self.has(p, "slave_trailer_placements")
                        && let Value::PlaceArr(a) = self.get(p, "slave_trailer_placements")?.clone() {
                            let turn = qmul(to.rot, qconj(from.rot));
                            let moved: Vec<_> = a
                                .iter()
                                .map(|s| {
                                    let (pos, rot) = bsii::placement(s);
                                    let r = qrot(turn, [pos[0] - from.pos[0], pos[1] - from.pos[1], pos[2] - from.pos[2]]);
                                    self.encode_place([to.pos[0] + r[0], to.pos[1] + r[1], to.pos[2] + r[2]], qmul(turn, rot))
                                })
                                .collect();
                            self.set(p, "slave_trailer_placements", Value::PlaceArr(moved))?;
                        }
                    self.set(p, "assigned_trailer_connected", Value::Bool(attached as u8))?;
                }
                return Ok(());
            }
            Poses::Stored(pv) => pv,
        };
        if let Value::PlaceArr(mut a) = self.get(pv, "stored_trailer_placements")?.clone()
            && let Some(first) = a.first_mut() {
                *first = self.encode_place(to.pos, to.rot);
                self.set(pv, "stored_trailer_placements", Value::PlaceArr(a))?;
                self.set(pv, "stored_trailer_attached", Value::Bool(attached as u8))?;
            }
        Ok(())
    }

    /// `economy.stored_camera_mode` (save-delivery.md 10.2), when the save has it.
    pub fn camera_mode(&self) -> Option<i64> {
        let econ = self.first("economy").ok()?;
        if !self.has(econ, "stored_camera_mode") {
            return None;
        }
        self.int(econ, "stored_camera_mode").ok()
    }

    /// The driven truck's tank: `fuel_relative` = `relative` (0..1), and while a job runs the job's
    /// fuel sample (save-delivery.md 11.2): `now` = `tank_litres` x `relative`; when below
    /// `last_reported_fuel`, `fuel_consumed` grows by the difference; `last_reported_fuel` = `now`
    /// either way, so a refuel raises it without touching `fuel_consumed`. Returns false when the
    /// save has no driven truck with a `fuel_relative` field.
    pub fn set_fuel(&mut self, relative: f32, tank_litres: f32) -> Result<bool, Error> {
        let Some(t) = self.driven_truck()? else { return Ok(false) };
        if !self.has(t, "fuel_relative") {
            return Ok(false);
        }
        let relative = relative.clamp(0.0, 1.0);
        self.set(t, "fuel_relative", Value::F32(relative.to_bits()))?;
        let player = self.first("player")?;
        let Some(job) = self.id(player, "current_job")? else { return Ok(true) };
        let job = self.block_of(&job)?;
        let flt = |s: &Self, f: &'static str| match s.get(job, f) {
            Ok(Value::F32(b)) => Some(f32::from_bits(*b)),
            Ok(Value::U32(x)) if s.text => Some(*x as f32),
            Ok(Value::I32(x)) if s.text => Some(*x as f32),
            _ => None,
        };
        let (Some(last), Some(used)) = (flt(self, "last_reported_fuel"), flt(self, "fuel_consumed")) else { return Ok(true) };
        let now = tank_litres * relative;
        if now < last {
            self.set(job, "fuel_consumed", Value::F32((used + (last - now)).to_bits()))?;
        }
        self.set(job, "last_reported_fuel", Value::F32(now.to_bits()))?;
        Ok(true)
    }

    /// Sets `bits` in `player.flags`, keeping the others (firstjob-complete C 2.4: bit 2 at the intro end, 3 at the
    /// first results Continue, 5 at the garage intro end, 6 at the after-intro event). Left as is without the field.
    pub fn or_player_flags(&mut self, bits: u32) -> Result<(), Error> {
        let player = self.first("player")?;
        if !self.has(player, "flags") {
            return Ok(());
        }
        let f = self.int(player, "flags")? | i64::from(bits);
        let nv = like(self.get(player, "flags")?, f).ok_or(Error::Type("player".into(), "flags"))?;
        self.set(player, "flags", nv)
    }

    /// The `player.flags` value; `None` without the field.
    pub fn player_flags(&self) -> Option<i64> {
        let player = self.first("player").ok()?;
        self.has(player, "flags").then(|| self.int(player, "flags").ok()).flatten()
    }

    /// D R4, D-07: the sum of every `count_per_dock` entry of every unit that has the field (the
    /// `generic`, `undamaged` and `clean` transport counters of `game_progress`). 0 on a new career.
    pub fn transports_total(&self) -> u64 {
        let mut sum = 0u64;
        for b in &self.doc.blocks {
            let Block::Unit(u) = b else { continue };
            let Some(i) = self.field_index(u.struct_id, "count_per_dock") else { continue };
            sum += match &u.values[i] {
                Value::U32Arr(a) => a.iter().map(|&x| u64::from(x)).sum(),
                Value::I32Arr(a) => a.iter().map(|&x| x.max(0) as u64).sum(),
                Value::U16Arr(a) => a.iter().map(|&x| u64::from(x)).sum(),
                Value::U32(x) => u64::from(*x),
                _ => 0,
            };
        }
        sum
    }

    /// D R4: `player.flags` bit 3 (first job done) is clear. A save with no flags field counts as clear.
    pub fn first_job_open(&self) -> bool {
        self.player_flags().is_none_or(|f| f & 8 == 0)
    }

    /// Sets `economy.stored_camera_mode`, the live camera when the save is written (save-delivery.md
    /// 10.2: 2 interior, 1 chase). Left as is when the save has no such field.
    pub fn set_camera_mode(&mut self, mode: u32) -> Result<(), Error> {
        let econ = self.first("economy")?;
        if !self.has(econ, "stored_camera_mode") {
            return Ok(());
        }
        let nv = like(self.get(econ, "stored_camera_mode")?, i64::from(mode)).ok_or(Error::Type("economy".into(), "stored_camera_mode"))?;
        self.set(econ, "stored_camera_mode", nv)
    }

    /// Sets `economy.game_time` (minutes since the career start).
    pub fn set_game_time(&mut self, minutes: u32) -> Result<(), Error> {
        let econ = self.first("economy")?;
        self.set(econ, "game_time", Value::U32(minutes))
    }

    /// What a save writes into `profile.sii` (spec `save-format.md` 9.2). Needs the units a career has from
    /// its first load; a missing one is an error, not a default.
    pub fn profile_mirror(&self) -> Result<ProfileMirror, Error> {
        let econ = self.first("economy")?;
        let player = self.first("player")?;
        let sum = |f: &'static str| -> Result<i64, Error> { Ok(self.ints(econ, f)?.iter().sum()) };
        let mut mirror = ProfileMirror {
            experience: self.int(econ, "experience_points")?.max(0) as u64,
            distance: sum("total_distances_by_mode")?.max(0) as u64,
            game_time: self.int(econ, "game_time")?.max(0) as u32,
            relations: self.ints(econ, "relations")?.iter().map(|&v| v.clamp(0, 255) as u8).collect(),
            deliveries: self.int(self.first("delivery_log")?, "cached_jobs_count")?.max(0) as u32,
            trucks: self.ids(player, "trucks")?.iter().filter(|i| !i.is_null()).count() as u32,
            garages_small: 0,
            garages_large: 0,
            game_minutes: sum("total_game_times_by_mode")?.max(0) as u64,
            real_minutes: sum("total_real_times_by_mode")?.max(0) as u64,
            truck_model: String::new(),
            models_owned: String::new(),
            trailers: self.ids(player, "trailers")?.iter().filter(|i| !i.is_null()).count() as u32,
        };
        for g in self.all("garage") {
            let status = self.int(g, "status")?;
            if status & 2 == 0 {
                continue;
            }
            // Owned: large only when flag 1 is set and flag 4 (tiny) is not.
            if status & 1 != 0 && status & 4 == 0 {
                mirror.garages_large += 1;
            } else {
                mirror.garages_small += 1;
            }
        }
        // The own truck of the truck mode: `my_vehicles[0].vehicle`.
        if let Some(first) = self.ids(player, "my_vehicles")?.first().filter(|i| !i.is_null()) {
            let pv = self.block_of(first)?;
            if let Some(v) = self.id(pv, "vehicle")?
                && let Some(path) = self.truck_def(self.block_of(&v)?)? {
                    mirror.truck_model = model_of(&path);
                }
        }
        let mut owned: Vec<(String, u32)> = Vec::new();
        for t in self.ids(player, "trucks")?.iter().filter(|i| !i.is_null()) {
            let Ok(b) = self.block_of(t) else { continue };
            let vehicle = self.id(b, "vehicle").ok().flatten();
            let Some(path) = vehicle.and_then(|v| self.block_of(&v).ok()).and_then(|v| self.truck_def(v).ok().flatten()) else { continue };
            let model = model_of(&path);
            match owned.iter_mut().find(|(m, _)| *m == model) {
                Some((_, n)) => *n += 1,
                None => owned.push((model, 1)),
            }
        }
        mirror.models_owned = owned.iter().map(|(m, n)| format!("{m}:{n}")).collect::<Vec<_>>().join(",");
        Ok(mirror)
    }

    /// The integers of an array field (any width).
    fn ints(&self, block: usize, field: &'static str) -> Result<Vec<i64>, Error> {
        Ok(match self.get(block, field)? {
            Value::I32Arr(a) => a.iter().map(|&x| x as i64).collect(),
            Value::U32Arr(a) => a.iter().map(|&x| x as i64).collect(),
            Value::U16Arr(a) => a.iter().map(|&x| x as i64).collect(),
            Value::I64Arr(a) => a.clone(),
            Value::U64Arr(a) => a.iter().map(|&x| x as i64).collect(),
            Value::BoolArr(a) => a.iter().map(|&x| x as i64).collect(),
            _ => return Err(Error::Type(String::new(), field)),
        })
    }

    /// `economy.game_time` alone, for when the full [`GameSave::summary`] is not needed.
    /// The economy values info.sii mirrors (save-format.md 1.5): `visited_cities_count` and the
    /// counts of `unlocked_dealers` and `unlocked_recruitments`, each when the save has it.
    pub fn info_counts(&self) -> Result<[Option<i64>; 3], Error> {
        let econ = self.first("economy")?;
        let len = |f: &'static str| -> Option<i64> {
            if !self.has(econ, f) {
                return None;
            }
            Some(match self.get(econ, f).ok()? {
                Value::TokenArr(a) => a.len(),
                Value::IdArr(a) => a.len(),
                Value::StrArr(a) => a.len(),
                Value::U32Arr(a) => a.len(),
                Value::U32(0) => 0, // text spells an empty array `key: 0`
                _ => return None,
            } as i64)
        };
        let visited = if self.has(econ, "visited_cities_count") { self.int(econ, "visited_cities_count").ok() } else { None };
        Ok([visited, len("unlocked_dealers"), len("unlocked_recruitments")])
    }

    pub fn game_time(&self) -> Result<u32, Error> {
        let econ = self.first("economy")?;
        Ok(self.int(econ, "game_time")? as u32)
    }

    /// Adds driving done since this save was written (save-format.md 9.2): whole km to
    /// `economy.total_distances_by_mode[0]` (truck mode) unless the job is an online one, and to
    /// the current job's `job_distance`; game and real minutes to `total_game_times_by_mode[0]` and
    /// `total_real_times_by_mode[0]`. A field the save does not have is left out. Free-roam km
    /// (`player.free_roam_distance`, paid as XP at 161 km) are not added: that rule is not read yet.
    pub fn add_driven(&mut self, d: Driven) -> Result<DrivenResult, Error> {
        let econ = self.first("economy")?;
        let player = self.first("player")?;
        // The truck's odometers first: each km its odometer counts is one km for the career
        // (save-delivery.md 8.1). A save without a truck odometer counts whole km of the distance.
        let km = match self.driven_truck()? {
            Some(t) => self.add_odometer(t, d.distance_km.max(0.0))?,
            None => d.distance_km.max(0.0) as u32,
        };
        if let Some(t) = self.driven_trailer()?.filter(|&t| self.has(t, "odometer") && self.has(t, "odometer_float_part")) {
            self.add_odometer(t, d.trailer_km.max(0.0))?;
        }
        let job = match self.has(player, "current_job") {
            true => self.id(player, "current_job")?.map(|j| self.block_of(&j)).transpose()?,
            false => None,
        };
        let online = job.is_some_and(|j| self.has(j, "online_job_id") && self.int(j, "online_job_id").is_ok_and(|v| v != -1));
        if !online && self.has(econ, "total_distances_by_mode") {
            self.add_to_mode(econ, "total_distances_by_mode", km)?;
        } else if !online && self.has(econ, "total_distance") {
            // Older saves keep one legacy counter; the game moves it into
            // `total_distances_by_mode[0]` when it loads them (save-format.md 9.2).
            let v = self.int(econ, "total_distance")? + i64::from(km);
            let nv = like(self.get(econ, "total_distance")?, v).ok_or(Error::Type("economy".into(), "total_distance"))?;
            self.set(econ, "total_distance", nv)?;
        }
        self.add_to_mode(econ, "total_game_times_by_mode", d.game_min)?;
        self.add_to_mode(econ, "total_real_times_by_mode", d.real_min)?;
        let mut out = DrivenResult { km, free_roam_xp: 0 };
        if let Some(j) = job.filter(|&j| self.has(j, "job_distance")) {
            // A float in game-written saves (42.0 after 42 km); integer types are taken too.
            let nv = match self.get(j, "job_distance")? {
                Value::F32(b) => Some(Value::F32((f32::from_bits(*b) + km as f32).to_bits())),
                other => like(other, self.int(j, "job_distance")? + i64::from(km)),
            };
            self.set(j, "job_distance", nv.ok_or(Error::Type("player_job".into(), "job_distance"))?)?;
        } else if job.is_none() && !self.other_job(player)? && self.has(player, "free_roam_distance") {
            out.free_roam_xp = self.add_free_roam(econ, player, km, &d)?;
        }
        Ok(out)
    }

    /// The unit of the truck the player drives: `player_vehicles.vehicle`, or `player.assigned_truck`
    /// in saves that keep the pose on `player`.
    /// The `license_plate` of the player's trailer (`"<text>|<country>"`), if the player has one
    /// with a plate. Job trailer plates must differ from it (save-job-take.md 13.3).
    pub fn driven_trailer_plate(&self) -> Result<Option<String>, Error> {
        Ok(match self.driven_trailer()? {
            Some(t) if self.has(t, "license_plate") => Some(self.text(t, "license_plate")?).filter(|p| !p.is_empty()),
            _ => None,
        })
    }

    /// The trailer unit in the player's record, if any.
    fn driven_trailer(&self) -> Result<Option<usize>, Error> {
        let (b, f) = match self.poses()? {
            Some(Poses::Stored(pv)) => (pv, "trailer"),
            Some(Poses::Player(p)) => (p, "assigned_trailer"),
            None => return Ok(None),
        };
        if !self.has(b, f) {
            return Ok(None);
        }
        self.id(b, f)?.map(|v| self.block_of(&v)).transpose()
    }

    /// The truck the player drives: its `fuel_relative` and the `data_path` of each accessory (the
    /// caller reads the tank size from the tank part's def). `None` with no driven truck.
    pub fn driven_truck_fuel(&self) -> Result<Option<(f32, Vec<String>)>, Error> {
        let Some(t) = self.driven_truck()? else { return Ok(None) };
        let rel = match self.get(t, "fuel_relative") {
            Ok(Value::F32(b)) => f32::from_bits(*b),
            _ => return Ok(None),
        };
        let mut paths = vec![];
        for a in self.ids(t, "accessories").unwrap_or_default() {
            if let Ok(b) = self.block_of(&a)
                && let Ok(p) = self.text(b, "data_path") {
                    paths.push(p);
                }
        }
        Ok(Some((rel, paths)))
    }

    fn driven_truck(&self) -> Result<Option<usize>, Error> {
        let (b, f) = match self.poses()? {
            Some(Poses::Stored(pv)) => (pv, "vehicle"),
            Some(Poses::Player(p)) => (p, "assigned_truck"),
            None => return Ok(None),
        };
        if !self.has(b, f) {
            return Ok(None);
        }
        self.id(b, f)?.map(|v| self.block_of(&v)).transpose()
    }

    /// Adds `km` to a vehicle's odometers (save-delivery.md 8.1): `integrity_odometer` carries by
    /// truncation; `odometer` carries 1 km each time its fraction is strictly above 1.0. Returns the
    /// whole km `odometer` counted.
    fn add_odometer(&mut self, v: usize, km: f64) -> Result<u32, Error> {
        let flt = |s: &Self, f: &'static str| match s.get(v, f) {
            Ok(Value::F32(b)) => Ok(f64::from(f32::from_bits(*b))),
            Ok(Value::U32(x)) if s.text => Ok(f64::from(*x)),
            Ok(Value::I32(x)) if s.text => Ok(f64::from(*x)),
            Ok(_) => Err(Error::Type("vehicle".into(), f)),
            Err(e) => Err(e),
        };
        let add_int = |s: &mut Self, f: &'static str, n: i64| -> Result<(), Error> {
            let nv = like(s.get(v, f)?, s.int(v, f)? + n).ok_or(Error::Type("vehicle".into(), f))?;
            s.set(v, f, nv)
        };
        if !(self.has(v, "odometer") && self.has(v, "odometer_float_part")) {
            return Ok(km as u32);
        }
        if self.has(v, "integrity_odometer") && self.has(v, "integrity_odometer_float_part") {
            let f = flt(self, "integrity_odometer_float_part")? + km;
            add_int(self, "integrity_odometer", f.trunc() as i64)?;
            self.set(v, "integrity_odometer_float_part", Value::F32((f.fract() as f32).to_bits()))?;
        }
        let mut f = flt(self, "odometer_float_part")? + km;
        let carried = if f > 1.0 { f.ceil() - 1.0 } else { 0.0 };
        f -= carried;
        add_int(self, "odometer", carried as i64)?;
        self.set(v, "odometer_float_part", Value::F32((f as f32).to_bits()))?;
        Ok(carried as u32)
    }

    /// Whether the player has a bus or car job (`current_bus_job`, `current_car_job`).
    fn other_job(&self, player: usize) -> Result<bool, Error> {
        for f in ["current_bus_job", "current_car_job"] {
            if self.has(player, f) && self.id(player, f)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Free-roam km, one at a time (save-delivery.md 8.2): at `free_roam_limit` the report pays
    /// `trunc(distance * exp_free_roam)` XP (32-bit float) and the counter goes back to 0. Returns the
    /// XP paid. Not written: the report's profit-log and `freerm` delivery-log entries.
    fn add_free_roam(&mut self, econ: usize, player: usize, km: u32, d: &Driven) -> Result<u64, Error> {
        let mut dist = self.int(player, "free_roam_distance")?.max(0);
        let mut xp = 0u64;
        let mut reports = vec![];
        for _ in 0..km {
            dist += 1;
            if d.free_roam_limit > 0 && dist >= i64::from(d.free_roam_limit) {
                let each = ((dist as f32) * d.exp_free_roam) as u64;
                xp += each;
                reports.push((dist, each));
                dist = 0;
            }
        }
        let nv = like(self.get(player, "free_roam_distance")?, dist).ok_or(Error::Type("player".into(), "free_roam_distance"))?;
        self.set(player, "free_roam_distance", nv)?;
        if xp > 0 && self.has(econ, "experience_points") {
            let v = self.int(econ, "experience_points")?.saturating_add(xp as i64);
            let nv = like(self.get(econ, "experience_points")?, v).ok_or(Error::Type("economy".into(), "experience_points"))?;
            self.set(econ, "experience_points", nv)?;
        }
        // Each report is a `freerm` delivery log entry that does not count as a job (save-delivery.md 2).
        let now = self.game_time().unwrap_or(0);
        for (km, each) in reports {
            self.add_delivery_log_entry(LogEntry::free_roam(now, each, km as u32).0, false)?;
        }
        Ok(xp)
    }

    /// Adds `n` to entry 0 (truck mode) of a `*_by_mode` array, grown to 3 entries as the game
    /// does on load.
    fn add_to_mode(&mut self, unit: usize, field: &'static str, n: u32) -> Result<(), Error> {
        if !self.has(unit, field) {
            return Ok(());
        }
        let bad = || Error::Type("economy".into(), field);
        let v = match self.get(unit, field)?.clone() {
            Value::U32Arr(mut a) => {
                a.resize(a.len().max(3), 0);
                a[0] = a[0].saturating_add(n);
                Value::U32Arr(a)
            }
            Value::I32Arr(mut a) => {
                a.resize(a.len().max(3), 0);
                a[0] = a[0].saturating_add(n as i32);
                Value::I32Arr(a)
            }
            Value::U64Arr(mut a) => {
                a.resize(a.len().max(3), 0);
                a[0] = a[0].saturating_add(u64::from(n));
                Value::U64Arr(a)
            }
            Value::I64Arr(mut a) => {
                a.resize(a.len().max(3), 0);
                a[0] = a[0].saturating_add(i64::from(n));
                Value::I64Arr(a)
            }
            _ => return Err(bad()),
        };
        self.set(unit, field, v)
    }

    /// Tears down a delivered truck job (save-delivery.md 1.3, save-format.md 8.3 step 3 and 9.4):
    /// - trailer left uncoupled: it becomes the target company's `delivered_trailer` (with
    ///   `delivered_pos` empty, as every measured save has it), the target city joins
    ///   `economy.visited_cities`, and the player's record drops it;
    /// - quick job (`company_truck`): `assigned_vehicles_mode` none, the record loses truck and
    ///   trailer, the company truck unit and its accessories leave the save, and the stored cab and
    ///   camera state is reset;
    /// - `player.flags` bit 3 (first delivery done) set, bit 23 cleared; `current_job` null and the
    ///   `player_job` unit removed.
    ///
    /// - `jobs.quick` leaves `economy.screen_access_list` (the locked screens), as every results
    ///   screen Continue does (first-job.md 4.3, job-offers-answers.md 10.11 step 3).
    ///
    /// Not done here: pay, XP, the delivery log entry and its count, profit logs, cargo stats (they
    /// need the economy's numbers), and taking the cargo off a trailer that stays coupled.
    /// Returns false when the save has no current job.
    pub fn finish_delivered_job(&mut self, trailer_coupled: bool) -> Result<bool, Error> {
        if self.id(self.first("player")?, "current_job")?.is_none() {
            return Ok(false);
        }
        self.unlock_screen("jobs.quick")?;
        if trailer_coupled {
            self.empty_coupled_cargo()?;
        }
        let player = self.first("player")?;
        let Some(job_id) = self.id(player, "current_job")? else { return Ok(false) };
        let job = self.block_of(&job_id)?;
        let opt_id = |s: &Self, f: &'static str| if s.has(job, f) { s.id(job, f) } else { Ok(None) };
        let trailer = opt_id(self, "company_trailer")?;
        let target = opt_id(self, "target_company")?;
        // A special-transport job keeps its own branch (save-delivery.md 1.3 step 1): no handover.
        let special = self.has(job, "special") && self.text(job, "special").map(|t| !t.is_empty() && t != "null").unwrap_or(false);

        if !trailer_coupled && !special {
            // Where the dropped chain stands, lead first (save-delivery.md 1.3 step 1, 12.1): the save
            // written right after the delivery holds these as the target's `delivered_pos`.
            let dropped: Vec<Value> = match self.poses()? {
                Some(Poses::Stored(pv)) if self.has(pv, "stored_trailer_placements") => match self.get(pv, "stored_trailer_placements")? {
                    Value::PlaceArr(a) => vec![Value::PlaceArr(a.clone())],
                    _ => vec![],
                },
                Some(Poses::Player(p)) if self.has(p, "trailer_placement") => {
                    let mut a = match self.get(p, "trailer_placement")? {
                        Value::Place(x) => vec![x.clone()],
                        _ => vec![],
                    };
                    if self.has(p, "slave_trailer_placements")
                        && let Value::PlaceArr(s) = self.get(p, "slave_trailer_placements")? {
                            a.extend(s.iter().cloned());
                        }
                    vec![Value::PlaceArr(a)]
                }
                _ => vec![],
            };
            if let (Some(t), Some(c)) = (&trailer, target.as_ref().and_then(|c| self.block_of(c).ok())) {
                self.set_if(c, "delivered_trailer", Value::Id(t.clone()))?;
                if self.has(c, "delivered_pos") {
                    match dropped.into_iter().next() {
                        Some(v) => self.set(c, "delivered_pos", v)?,
                        _ => self.clear_array(c, "delivered_pos")?,
                    }
                }
            }
            if let Some(city) = target.as_ref().and_then(|c| c.to_string().rsplit('.').next().map(str::to_string)) {
                self.add_visited_city(&city)?;
            }
        }
        let player = self.first("player")?;
        if self.has(player, "flags") {
            let f = (self.int(player, "flags")? | 8) & !(1 << 23);
            let nv = like(self.get(player, "flags")?, f).ok_or(Error::Type("player".into(), "flags"))?;
            self.set(player, "flags", nv)?;
        }
        self.clear_job(trailer_coupled)?;
        Ok(true)
    }

    /// Cancels the current truck job (save-delivery.md 7, economy.md 11.1): the bank pays `fine`
    /// (stock `abandoned_job_fine` 12000, or a special transport's own cost), even below 0, which
    /// sets `bank.overdraft` and restarts `overdraft_timer` when the balance crosses 0; one profit
    /// entry of -`fine` over the whole-km `job_distance`; the job cleared as at a delivery (1.3 step
    /// 3) but the trailer is not handed to the target company; `economy.cancelled_job_count` + 1.
    ///
    /// Not done here: the debt mail (`mail.bank_debt0`; mail units are not specced) and the source
    /// company's offer release, which writes no save field (12.4). No delivery log entry, XP or
    /// visited city, as stock. Returns false without a current job, and for the first job
    /// (`player.flags` bit 3 clear), which stock refuses (`no_cancel_first_job`).
    pub fn cancel_job(&mut self, fine: i64, trailer_coupled: bool) -> Result<bool, Error> {
        let player = self.first("player")?;
        let Some(job_id) = self.id(player, "current_job")? else { return Ok(false) };
        if self.has(player, "flags") && self.int(player, "flags")? & 8 == 0 {
            return Ok(false);
        }
        let job = self.block_of(&job_id)?;
        let km = if self.has(job, "job_distance") {
            match self.get(job, "job_distance")? {
                Value::F32(b) => f32::from_bits(*b).max(0.0) as u32,
                _ => self.int(job, "job_distance")?.max(0) as u32,
            }
        } else {
            0
        };
        self.withdraw(fine)?;
        self.add_profit_entry(ProfitEntry { revenue: -fine, fuel: 0, distance: km, on_job: true, cargo_count: 0 })?;
        if trailer_coupled {
            self.empty_coupled_cargo()?;
        }
        self.clear_job(trailer_coupled)?;
        let econ = self.first("economy")?;
        if self.has(econ, "cancelled_job_count") {
            let n = self.int(econ, "cancelled_job_count")? + 1;
            let nv = like(self.get(econ, "cancelled_job_count")?, n).ok_or(Error::Type("economy".into(), "cancelled_job_count"))?;
            self.set(econ, "cancelled_job_count", nv)?;
        }
        Ok(true)
    }

    /// Clears the current job (save-delivery.md 1.3 step 3, save-format.md 8.3 step 3 and 9.4): the
    /// player's record drops the trailer unless it stays coupled, and on a quick job also the
    /// company truck, which leaves the save with its accessories (`assigned_vehicles_mode` none, the
    /// stored cab and camera state reset); `current_job` null and the `player_job` unit removed.
    fn clear_job(&mut self, trailer_coupled: bool) -> Result<(), Error> {
        let player = self.first("player")?;
        let Some(job_id) = self.id(player, "current_job")? else { return Ok(()) };
        let job = self.block_of(&job_id)?;
        let truck = if self.has(job, "company_truck") { self.id(job, "company_truck")? } else { None };
        let null = || Value::Id(Id::Named(vec![]));
        let poses = self.poses()?;
        // The record drops the trailer when it stays behind, and both vehicles on a quick job.
        if !trailer_coupled || truck.is_some() {
            match poses {
                Some(Poses::Stored(pv)) => {
                    self.set_if(pv, "trailer", null())?;
                    if self.has(pv, "stored_trailer_placements") {
                        self.clear_array(pv, "stored_trailer_placements")?;
                    }
                    self.set_if(pv, "stored_trailer_attached", Value::Bool(0))?;
                }
                Some(Poses::Player(p)) => {
                    self.set_if(p, "assigned_trailer", null())?;
                    self.set_if(p, "assigned_trailer_connected", Value::Bool(0))?;
                }
                None => {}
            }
        }
        if let Some(tr) = &truck {
            match poses {
                Some(Poses::Stored(pv)) => self.set_if(pv, "vehicle", null())?,
                Some(Poses::Player(p)) => self.set_if(p, "assigned_truck", null())?,
                None => {}
            }
            self.set_ordinal(player, "assigned_vehicles_mode", "none")?;
            let econ = self.first("economy")?;
            for (f, v) in [("stored_camera_mode", 2), ("stored_actor_state", 0), ("stored_high_beam_style", 0), ("stored_actor_wiper_mode", 0), ("stored_actor_retarder", 0), ("stored_display_mode_on_dashboard", 0), ("stored_display_mode_on_gps", 0), ("stored_dashboard_map_mode", 1)] {
                if self.has(econ, f)
                    && let Some(nv) = like(self.get(econ, f)?, v) {
                        self.set(econ, f, nv)?;
                    }
            }
            if self.has(econ, "stored_actor_windows_state") {
                let zero = match self.get(econ, "stored_actor_windows_state")? {
                    Value::V2(_) => Some(Value::V2([0, 0])),
                    Value::V3i(_) => Some(Value::V3i([0, 0, 0])),
                    _ => None,
                };
                if let Some(z) = zero {
                    self.set(econ, "stored_actor_windows_state", z)?;
                }
            }
            let mut gone = vec![tr.clone()];
            if let Ok(b) = self.block_of(tr)
                && self.has(b, "accessories") {
                    gone.extend(self.ids(b, "accessories")?);
                }
            self.remove_units(&gone);
        }
        // A job trailer nothing points at any more (quick job or cancel with the trailer still coupled, so the record
        // dropped it and no company took it over) leaves the save with its slave trailers and accessories: a unit
        // without an owner makes stock refuse the file ("multiple unit trees", measured 12-12 on the play-check career-two save).
        let job = self.block_of(&job_id)?;
        if let Some(lead) = self.id(job, "company_trailer").ok().flatten() {
            let mut chain = vec![lead.clone()];
            let mut at = lead;
            for _ in 0..16 {
                let Ok(b) = self.block_of(&at) else { break };
                let next = if self.has(b, "slave_trailer") { self.id(b, "slave_trailer")? } else { None };
                match next {
                    Some(n) if !chain.contains(&n) => {
                        chain.push(n.clone());
                        at = n;
                    }
                    _ => break,
                }
            }
            if !self.points_at(&chain[0], &job_id) {
                let mut gone = chain.clone();
                for t in &chain {
                    if let Ok(b) = self.block_of(t)
                        && self.has(b, "accessories") {
                            gone.extend(self.ids(b, "accessories")?);
                        }
                }
                self.remove_units(&gone);
            }
        }
        let player = self.first("player")?;
        self.set(player, "current_job", null())?;
        self.remove_units(&[job_id]);
        Ok(())
    }

    /// The job ends with its trailer still coupled (save-delivery.md 10.1): when the job says the
    /// trailer is loaded, every trailer of the coupled chain gets `cargo_mass` and `cargo_damage` 0
    /// and loses its `vehicle_cargo_accessory` units (deleted; the array closes up). The player's
    /// record keeps the trailer. Accessories pointing at cargo accessory data by `data_path` need the
    /// game's defs to recognise and are left.
    fn empty_coupled_cargo(&mut self) -> Result<(), Error> {
        let player = self.first("player")?;
        let Some(job) = self.id(player, "current_job")? else { return Ok(()) };
        let job = self.block_of(&job)?;
        if !(self.has(job, "is_trailer_loaded") && matches!(self.get(job, "is_trailer_loaded")?, Value::Bool(1))) {
            return Ok(());
        }
        self.strip_chain_cargo(true)
    }

    /// Removes the visible cargo (`vehicle_cargo_accessory`) from every member of the driven trailer
    /// chain; with `zero_mass` also sets `cargo_mass` and `cargo_damage` to 0.
    pub(crate) fn strip_chain_cargo(&mut self, zero_mass: bool) -> Result<(), Error> {
        let mut gone = Vec::new();
        let mut next = self.driven_trailer()?;
        let mut seen = 0;
        while let Some(t) = next {
            seen += 1;
            if seen > 16 {
                break; // a looped slave_trailer chain
            }
            for f in ["cargo_mass", "cargo_damage"] {
                if zero_mass && self.has(t, f) {
                    let zero = like(self.get(t, f)?, 0).unwrap_or(Value::F32(0));
                    self.set(t, f, zero)?;
                }
            }
            if self.has(t, "accessories") {
                let acc = self.ids(t, "accessories")?;
                let sids = self.struct_ids.get("vehicle_cargo_accessory").cloned().unwrap_or_default();
                let cargo: Vec<Id> = acc.iter().filter(|a| self.block_of(a).ok().is_some_and(|b| matches!(&self.doc.blocks[b], Block::Unit(u) if sids.contains(&u.struct_id)))).cloned().collect();
                if !cargo.is_empty() {
                    let keep: Vec<Id> = acc.into_iter().filter(|a| !cargo.contains(a)).collect();
                    self.set(t, "accessories", Value::IdArr(keep))?;
                    gone.extend(cargo);
                }
            }
            next = match self.has(t, "slave_trailer").then(|| self.id(t, "slave_trailer")) {
                Some(r) => r?.map(|id| self.block_of(&id)).transpose()?,
                None => None,
            };
        }
        self.remove_units(&gone);
        Ok(())
    }

    /// The `delivery_log_entry` params of the current job delivered now (save-delivery.md 2 and
    /// 10.4), or None without a job. Call after the clock and the driven km are in the save and
    /// before [`GameSave::finish_delivered_job`]. Pay and XP come from the economy (`r`).
    pub fn job_log_entry(&self, r: &DeliveryResult) -> Result<Option<LogEntry>, Error> {
        let player = self.first("player")?;
        let Some(job) = self.id(player, "current_job")? else { return Ok(None) };
        let job = self.block_of(&job)?;
        let econ = self.first("economy")?;
        let num = |b: usize, f: &'static str| -> Result<f64, Error> {
            if !self.has(b, f) {
                return Ok(0.0);
            }
            Ok(match self.get(b, f)? {
                Value::F32(x) => f64::from(f32::from_bits(*x)),
                _ => self.int(b, f)? as f64,
            })
        };
        let int = |b: usize, f: &'static str| -> Result<i64, Error> { if self.has(b, f) { self.int(b, f) } else { Ok(0) } };
        let txt = |f: &'static str| -> String { self.text(job, f).ok().filter(|t| t != "null").unwrap_or_default() };
        let link = |f: &'static str| -> Result<Option<usize>, Error> {
            if !self.has(job, f) {
                return Ok(None);
            }
            Ok(self.id(job, f)?.and_then(|id| self.block_of(&id).ok()))
        };
        let now = int(econ, "game_time")?;
        let company_truck = link("company_truck")?;
        let trailer = match link("company_trailer")? {
            Some(t) => Some(t),
            None => self.driven_trailer()?,
        };
        let truck = match company_truck {
            Some(t) => Some(t),
            None => match self.poses()? {
                Some(Poses::Stored(pv)) if self.has(pv, "vehicle") => self.id(pv, "vehicle")?.and_then(|id| self.block_of(&id).ok()),
                Some(Poses::Player(p)) if self.has(p, "assigned_truck") => self.id(p, "assigned_truck")?.and_then(|id| self.block_of(&id).ok()),
                _ => None,
            },
        };
        // `/def/vehicle/truck/<brand>.<model>/data.sii` -> `vehicle.<brand>.<model>`.
        let truck_id = match truck {
            Some(t) if self.has(t, "accessories") => self
                .truck_def(t)?
                .and_then(|p| p.strip_prefix("/def/vehicle/truck/").and_then(|p| p.strip_suffix("/data.sii")).map(|m| format!("vehicle.{m}")))
                .unwrap_or_default(),
            _ => String::new(),
        };
        let online = self.has(job, "online_job_id") && !matches!(self.get(job, "online_job_id")?, Value::U64(u64::MAX) | Value::I64(-1) | Value::I32(-1));
        let special = txt("special");
        let quick = company_truck.is_some() && !online;
        let kind = if !special.is_empty() {
            "spec_oversize"
        } else if online {
            "on_compn"
        } else if quick {
            "quick"
        } else {
            "compn"
        };
        let sp = !special.is_empty();
        let z = |s: String| if sp { "0".to_string() } else { s };
        let p = vec![
            now.to_string(),
            z(txt("source_company")),
            z(txt("target_company")),
            txt("cargo"),
            r.xp.to_string(),
            r.pay.to_string(),
            (num(job, "job_distance")?.max(0.0) as u64).to_string(),
            format!("{:.3}", r.cargo_damage),
            (int(job, "time_upper_limit")? - now).to_string(),
            z(int(job, "urgency")?.to_string()),
            u8::from(r.teleported).to_string(),
            if sp { "1".into() } else { r.parking.to_string() },
            z(u8::from(quick).to_string()),
            z(r.pay_before.to_string()),
            int(job, "total_fines")?.to_string(),
            int(job, "start_time")?.to_string(),
            truck_id,
            int(job, "planned_distance_km")?.to_string(),
            kind.to_string(),
            special,
            String::new(),
            u8::from(self.has(job, "is_articulated") && matches!(self.get(job, "is_articulated")?, Value::Bool(1))).to_string(),
            format!("{:.3}", trailer.map(|t| num(t, "cargo_mass")).transpose()?.unwrap_or(0.0)),
            int(job, "units_count")?.to_string(),
        ];
        Ok(Some(LogEntry(p)))
    }

    /// Appends a `delivery_log_entry` with `params` to `delivery_log.entries` (save-delivery.md 2);
    /// `counts` (a real delivery: quick, compn, on_compn, spec_oversize) also adds 1 to
    /// `cached_jobs_count`. The entry unit goes right after the log's last entry (or the log), and
    /// the `delivery_log_entry` structure is defined first when the save has none. False when the
    /// save has no delivery log.
    pub fn add_delivery_log_entry(&mut self, params: Vec<String>, counts: bool) -> Result<bool, Error> {
        let Ok(log) = self.first("delivery_log") else { return Ok(false) };
        if !self.has(log, "entries") {
            return Ok(false);
        }
        let mut entries = self.ids(log, "entries")?;
        let at = entries.last().and_then(|e| self.block_of(e).ok()).unwrap_or(log) + 1;
        let sid = match self.struct_ids.get("delivery_log_entry").and_then(|v| v.first()) {
            Some(&s) => s,
            None => {
                let s = self.doc.structs().map(|s| s.id).max().unwrap_or(0) + 1;
                let def = bsii::Struct { id: s, name: "delivery_log_entry".into(), fields: vec![bsii::Field { ty: 0x02, name: "params".into(), ordinals: vec![] }] };
                // Before the first unit, with the other definitions.
                let first_unit = self.doc.blocks.iter().position(|b| matches!(b, Block::Unit(_))).unwrap_or(self.doc.blocks.len());
                self.doc.blocks.insert(first_unit, Block::Struct(def));
                s
            }
        };
        if self.field_index(sid, "params").is_none() {
            return Err(Error::NoField("delivery_log_entry".into(), "params"));
        }
        let fresh = self.by_id.keys().filter_map(|i| if let Id::Nameless(n) = i { Some(*n) } else { None }).max().unwrap_or(0) + 0x10;
        let id = Id::Nameless(fresh);
        let at = if self.struct_ids.contains_key("delivery_log_entry") { at } else { at + 1 };
        self.doc.blocks.insert(at, Block::Unit(bsii::Unit { struct_id: sid, id: id.clone(), values: vec![Value::StrArr(params)] }));
        self.reindex();
        entries.push(id);
        let log = self.first("delivery_log")?;
        self.set(log, "entries", Value::IdArr(entries))?;
        if counts && self.has(log, "cached_jobs_count") {
            let n = self.int(log, "cached_jobs_count")? + 1;
            let nv = like(self.get(log, "cached_jobs_count")?, n).ok_or(Error::Type("delivery_log".into(), "cached_jobs_count"))?;
            self.set(log, "cached_jobs_count", nv)?;
        }
        Ok(true)
    }

    /// Appends a `profit_log_entry` to the player's logs (save-delivery.md 3 and 11.1): the HQ
    /// garage (`garage.<player.hq_city>`), that garage's `driver_player`, and the driven truck's own
    /// log when the truck is in `player.trucks[]`. Driver and garage logs then drop their oldest
    /// entries older than `history_age` days. Returns how many logs got the entry; 0 when the save
    /// has no HQ garage.
    pub fn add_profit_entry(&mut self, e: ProfitEntry) -> Result<usize, Error> {
        let player = self.first("player")?;
        if !self.has(player, "hq_city") {
            return Ok(0);
        }
        let hq = self.text(player, "hq_city")?;
        let Some(garage) = self.by_id.keys().find(|i| i.to_string() == format!("garage.{hq}")).cloned() else { return Ok(0) };
        let garage = self.block_of(&garage)?;
        let mut logs: Vec<(Id, bool)> = vec![];
        if let Some(l) = self.has(garage, "profit_log").then(|| self.id(garage, "profit_log")).transpose()?.flatten() {
            logs.push((l, true));
        }
        if self.has(garage, "drivers") {
            for d in self.ids(garage, "drivers")? {
                let Ok(b) = self.block_of(&d) else { continue };
                let Block::Unit(u) = &self.doc.blocks[b] else { continue };
                if self.kind_name(u.struct_id) == "driver_player" {
                    if let Some(l) = self.has(b, "profit_log").then(|| self.id(b, "profit_log")).transpose()?.flatten() {
                        logs.push((l, true));
                    }
                    break;
                }
            }
        }
        if let (Some(t), true, true) = (self.driven_truck()?, self.has(player, "trucks"), self.has(player, "truck_profit_logs")) {
            let Block::Unit(u) = &self.doc.blocks[t] else { unreachable!() };
            let tid = u.id.clone();
            if let Some(i) = self.ids(player, "trucks")?.iter().position(|x| *x == tid)
                && let Some(l) = self.ids(player, "truck_profit_logs")?.get(i) {
                    logs.push((l.clone(), false));
                }
        }
        let today = self.game_time()? / 1440;
        let mut n = 0;
        for (log, prunes) in logs {
            let Ok(b) = self.block_of(&log) else { continue };
            if !self.has(b, "stats_data") {
                continue;
            }
            self.push_profit_entry(b, &e, today)?;
            if prunes {
                self.prune_profit_log(&log, today)?;
            }
            n += 1;
        }
        Ok(n)
    }

    /// One `profit_log_entry` unit at the end of `log`'s `stats_data`, placed after the log's last
    /// entry; the structure is defined first when the save has none.
    fn push_profit_entry(&mut self, log: usize, e: &ProfitEntry, today: u32) -> Result<(), Error> {
        let mut entries = self.ids(log, "stats_data")?;
        let at = entries.last().and_then(|x| self.block_of(x).ok()).unwrap_or(log) + 1;
        let log_id = match &self.doc.blocks[log] {
            Block::Unit(u) => u.id.clone(),
            _ => unreachable!(),
        };
        let (sid, at) = match self.struct_ids.get("profit_log_entry").and_then(|v| v.first()) {
            Some(&s) => (s, at),
            None => {
                let s = self.doc.structs().map(|s| s.id).max().unwrap_or(0) + 1;
                let f = |ty: u32, name: &str| bsii::Field { ty, name: name.into(), ordinals: vec![] };
                let def = bsii::Struct {
                    id: s,
                    name: "profit_log_entry".into(),
                    fields: vec![
                        f(0x31, "revenue"),
                        f(0x31, "wage"),
                        f(0x31, "maintenance"),
                        f(0x31, "fuel"),
                        f(0x27, "distance"),
                        f(0x35, "distance_on_job"),
                        f(0x27, "cargo_count"),
                        f(0x03, "cargo"),
                        f(0x03, "source_city"),
                        f(0x03, "source_company"),
                        f(0x03, "destination_city"),
                        f(0x03, "destination_company"),
                        f(0x27, "timestamp_day"),
                    ],
                };
                let first_unit = self.doc.blocks.iter().position(|b| matches!(b, Block::Unit(_))).unwrap_or(self.doc.blocks.len());
                self.doc.blocks.insert(first_unit, Block::Struct(def));
                (s, if first_unit < at { at + 1 } else { at })
            }
        };
        let names: Vec<String> = self.doc.structs().find(|s| s.id == sid).map(|s| s.fields.iter().map(|f| f.name.clone()).collect()).unwrap_or_default();
        let values = names
            .iter()
            .map(|n| match n.as_str() {
                "revenue" => Value::I64(e.revenue),
                "fuel" => Value::I64(e.fuel),
                "wage" | "maintenance" => Value::I64(0),
                "distance" => Value::U32(e.distance),
                "distance_on_job" => Value::Bool(u8::from(e.on_job)),
                "cargo_count" => Value::U32(e.cargo_count),
                "timestamp_day" => Value::U32(today),
                _ => Value::Token(0),
            })
            .collect();
        let fresh = self.by_id.keys().filter_map(|i| if let Id::Nameless(n) = i { Some(*n) } else { None }).max().unwrap_or(0) + 0x10;
        let id = Id::Nameless(fresh);
        self.doc.blocks.insert(at, Block::Unit(bsii::Unit { struct_id: sid, id: id.clone(), values }));
        self.reindex();
        entries.push(id);
        let log = self.block_of(&log_id)?;
        self.set(log, "stats_data", Value::IdArr(entries))
    }

    /// What stock does to the owned trucks' profit logs once per game load (save-delivery.md 11.1):
    /// from day 8 (`game_time >= 11520`), every entry of each `player.truck_profit_logs[i]` with
    /// `timestamp_day <= today - 8` leaves the log, its `distance` added to `acc_distance_on_job`
    /// (entry on a job) or `acc_distance_free`; its money is dropped. Later entries keep their order.
    /// Driver and garage logs are not touched. Returns how many entries were folded.
    pub fn fold_truck_profit_logs(&mut self) -> Result<usize, Error> {
        let now = self.game_time()?;
        if now < 11520 {
            return Ok(0);
        }
        let cut = i64::from(now / 1440) - 8;
        let player = self.first("player")?;
        if !self.has(player, "truck_profit_logs") {
            return Ok(0);
        }
        let mut folded = 0;
        for log_id in self.ids(player, "truck_profit_logs")? {
            let Ok(log) = self.block_of(&log_id) else { continue };
            if !self.has(log, "stats_data") {
                continue;
            }
            let entries = self.ids(log, "stats_data")?;
            let (mut on_job, mut free, mut keep, mut gone) = (0i64, 0i64, vec![], vec![]);
            for x in entries {
                let Ok(b) = self.block_of(&x) else { keep.push(x); continue };
                if self.has(b, "timestamp_day") && self.int(b, "timestamp_day")? <= cut {
                    let d = if self.has(b, "distance") { self.int(b, "distance")? } else { 0 };
                    let job = self.has(b, "distance_on_job") && matches!(self.get(b, "distance_on_job")?, Value::Bool(1));
                    if job { on_job += d } else { free += d }
                    gone.push(b);
                } else {
                    keep.push(x);
                }
            }
            if gone.is_empty() {
                continue;
            }
            for (f, add) in [("acc_distance_on_job", on_job), ("acc_distance_free", free)] {
                if add != 0 && self.has(log, f) {
                    let nv = like(self.get(log, f)?, self.int(log, f)? + add).ok_or(Error::Type("profit_log".into(), f))?;
                    self.set(log, f, nv)?;
                }
            }
            self.set(log, "stats_data", Value::IdArr(keep))?;
            folded += gone.len();
            gone.sort_unstable();
            for b in gone.into_iter().rev() {
                self.doc.blocks.remove(b);
            }
            self.reindex();
        }
        Ok(folded)
    }

    /// Drops the leading entries with `timestamp_day <= today - history_age` (save-delivery.md 11.1 c).
    fn prune_profit_log(&mut self, log_id: &Id, today: u32) -> Result<(), Error> {
        let log = self.block_of(log_id)?;
        if !self.has(log, "history_age") {
            return Ok(());
        }
        let h = self.int(log, "history_age")?;
        if h > i64::from(today) {
            return Ok(());
        }
        let cut = i64::from(today) - h;
        let entries = self.ids(log, "stats_data")?;
        let mut drop = 0;
        for x in &entries {
            let Ok(b) = self.block_of(x) else { break };
            if !self.has(b, "timestamp_day") || self.int(b, "timestamp_day")? > cut {
                break;
            }
            drop += 1;
        }
        if drop == 0 {
            return Ok(());
        }
        let mut gone: Vec<usize> = entries[..drop].iter().filter_map(|x| self.block_of(x).ok()).collect();
        self.set(log, "stats_data", Value::IdArr(entries[drop..].to_vec()))?;
        gone.sort_unstable();
        for b in gone.into_iter().rev() {
            self.doc.blocks.remove(b);
        }
        self.reindex();
        Ok(())
    }

    /// Rebuilds the id and structure indices after blocks were added or removed.
    pub(super) fn reindex(&mut self) {
        let text = self.text;
        let doc = std::mem::replace(&mut self.doc, Document { version: 0, blocks: vec![], trailer: vec![] });
        *self = GameSave::new(doc);
        self.text = text;
    }

    /// Empties an array field, keeping its type.
    pub(super) fn clear_array(&mut self, block: usize, field: &'static str) -> Result<(), Error> {
        let empty = match self.get(block, field)? {
            Value::PlaceArr(_) => Value::PlaceArr(vec![]),
            Value::V3Arr(_) => Value::V3Arr(vec![]),
            Value::V4Arr(_) => Value::V4Arr(vec![]),
            Value::IdArr(_) => Value::IdArr(vec![]),
            Value::F32Arr(_) => Value::F32Arr(vec![]),
            Value::U32(0) if self.text => return Ok(()),
            _ => return Err(Error::Type(String::new(), field)),
        };
        self.set(block, field, empty)
    }

    /// Sets a field when the unit has it.
    fn set_if(&mut self, block: usize, field: &'static str, v: Value) -> Result<(), Error> {
        if self.has(block, field) { self.set(block, field, v) } else { Ok(()) }
    }

    /// Sets an ordinal field by its text (`none`, `truck`); left as is when the save has no such field
    /// or no such text.
    /// Removes `screen` from `economy.screen_access_list`, the list of LOCKED screens (economy.md 7,
    /// first-job.md 1.2). Returns whether it was there.
    /// Sets `value` under `key` in the economy's `registry` unit (firstjob-complete.md LR16: the position `i` with `keys[i] == key`
    /// selects `data[index[i]]`). A key the registry lacks is appended to all four arrays (data, valid, keys, index) with
    /// `valid` true and its `index` the new `data` slot. Ok(false) when the save has no registry unit (nothing written).
    pub fn set_registry(&mut self, key: i32, value: i32) -> Result<bool, Error> {
        let Ok(reg) = self.first("registry") else { return Ok(false) };
        let ints = |v: &Value| -> Option<Vec<i64>> {
            Some(match v {
                Value::I32Arr(a) => a.iter().map(|&x| i64::from(x)).collect(),
                Value::U32Arr(a) => a.iter().map(|&x| i64::from(x)).collect(),
                Value::I64Arr(a) => a.clone(),
                // A text save writes an empty array as `field: 0`, which reads as a scalar.
                Value::I32(0) | Value::U32(0) | Value::I64(0) => vec![],
                _ => return None,
            })
        };
        let like = |old: &Value, v: Vec<i64>| match old {
            Value::U32Arr(_) => Value::U32Arr(v.iter().map(|&x| x as u32).collect()),
            Value::I64Arr(_) => Value::I64Arr(v),
            _ => Value::I32Arr(v.iter().map(|&x| x as i32).collect()),
        };
        let mut data = ints(self.get(reg, "data")?).ok_or(Error::Type("registry".into(), "data"))?;
        let mut keys = ints(self.get(reg, "keys")?).ok_or(Error::Type("registry".into(), "keys"))?;
        let mut index = ints(self.get(reg, "index")?).ok_or(Error::Type("registry".into(), "index"))?;
        let mut valid = match self.get(reg, "valid")? {
            Value::BoolArr(a) => a.clone(),
            Value::I32(0) | Value::U32(0) => vec![],
            _ => return Err(Error::Type("registry".into(), "valid")),
        };
        match keys.iter().position(|&k| k == i64::from(key)) {
            Some(i) => {
                let slot = usize::try_from(index.get(i).copied().unwrap_or(-1)).ok().filter(|&s| s < data.len()).ok_or(Error::Type("registry".into(), "index"))?;
                data[slot] = i64::from(value);
            }
            None => {
                index.push(data.len() as i64);
                data.push(i64::from(value));
                valid.push(1);
                keys.push(i64::from(key));
            }
        }
        let (od, ok, oi) = (self.get(reg, "data")?.clone(), self.get(reg, "keys")?.clone(), self.get(reg, "index")?.clone());
        self.set(reg, "data", like(&od, data))?;
        self.set(reg, "valid", Value::BoolArr(valid))?;
        self.set(reg, "keys", like(&ok, keys))?;
        self.set(reg, "index", like(&oi, index))?;
        Ok(true)
    }

    /// The route kind the save handler writes at every save (LR17, LR18): registry key 2 = 1 while the player holds a job (the
    /// job route), 0 with none. Ok(false) without a registry or a player unit.
    pub fn set_route_kind(&mut self) -> Result<bool, Error> {
        let Ok(player) = self.first("player") else { return Ok(false) };
        let job = self.has(player, "current_job") && self.id(player, "current_job")?.is_some();
        self.set_registry(2, i32::from(job))
    }

    pub fn unlock_screen(&mut self, screen: &str) -> Result<bool, Error> {
        let econ = self.first("economy")?;
        if !self.has(econ, "screen_access_list") {
            return Ok(false);
        }
        let Value::StrArr(list) = self.get(econ, "screen_access_list")? else { return Ok(false) };
        if !list.iter().any(|s| s == screen) {
            return Ok(false);
        }
        let keep: Vec<String> = list.iter().filter(|s| *s != screen).cloned().collect();
        self.set(econ, "screen_access_list", Value::StrArr(keep))?;
        Ok(true)
    }

    /// Whether an ordinal field holds the word `text` (by the structure's ordinal table; a text save
    /// holds the word itself).
    fn ordinal_is(&self, block: usize, field: &'static str, text: &str) -> bool {
        let Block::Unit(u) = &self.doc.blocks[block] else { return false };
        match self.get(block, field) {
            Ok(Value::Ordinal(o)) => self.doc.structs().find(|s| s.id == u.struct_id).and_then(|s| s.fields.iter().find(|f| f.name == field)).and_then(|f| f.ordinals.iter().find(|x| x.0 == *o)).is_some_and(|x| x.1 == text),
            Ok(_) => self.text(block, field).is_ok_and(|t| t == text),
            Err(_) => false,
        }
    }

    fn set_ordinal(&mut self, block: usize, field: &'static str, text: &str) -> Result<(), Error> {
        if !self.has(block, field) {
            return Ok(());
        }
        let Block::Unit(u) = &self.doc.blocks[block] else { unreachable!() };
        let sid = u.struct_id;
        let ord = self.doc.structs().find(|s| s.id == sid).and_then(|s| s.fields.iter().find(|f| f.name == field)).and_then(|f| f.ordinals.iter().find(|o| o.1 == text)).map(|o| o.0);
        match ord {
            Some(o) => self.set(block, field, Value::Ordinal(o)),
            // Text has no ordinal tables: the value is the word itself.
            None if self.text => match bsii::token_from_str(text) {
                Some(t) => self.set(block, field, Value::Token(t)),
                None => Ok(()),
            },
            None => Ok(()),
        }
    }

    /// Adds a city token to `economy.visited_cities` (and `visited_cities_count`) when missing.
    fn add_visited_city(&mut self, city: &str) -> Result<(), Error> {
        let econ = self.first("economy")?;
        if !self.has(econ, "visited_cities") {
            return Ok(());
        }
        let (v, n) = match (self.get(econ, "visited_cities")?.clone(), bsii::token_from_str(city)) {
            (Value::TokenArr(a), Some(t)) if a.contains(&t) => return Ok(()),
            (Value::TokenArr(mut a), Some(t)) => {
                a.push(t);
                let n = a.len();
                (Value::TokenArr(a), n)
            }
            // A text save whose cities did not all read as tokens.
            (Value::StrArr(a), _) if a.iter().any(|c| c == city) => return Ok(()),
            (Value::StrArr(mut a), _) => {
                a.push(city.to_string());
                let n = a.len();
                (Value::StrArr(a), n)
            }
            _ => return Ok(()),
        };
        let n = n as i64;
        self.set(econ, "visited_cities", v)?;
        if self.has(econ, "visited_cities_count")
            && let Some(nv) = like(self.get(econ, "visited_cities_count")?, n) {
                self.set(econ, "visited_cities_count", nv)?;
            }
        Ok(())
    }

    /// Removes units by id and rebuilds the id index. Ids not in the save are ignored.
    /// Whether any unit other than `except` holds `id` in an id field or id array.
    fn points_at(&self, id: &Id, except: &Id) -> bool {
        self.doc.blocks.iter().any(|b| match b {
            Block::Unit(u) if &u.id != except => u.values.iter().any(|v| match v {
                Value::Id(x) => x == id,
                Value::IdArr(a) => a.contains(id),
                _ => false,
            }),
            _ => false,
        })
    }

    fn remove_units(&mut self, ids: &[Id]) {
        self.doc.blocks.retain(|b| !matches!(b, Block::Unit(u) if ids.contains(&u.id)));
        self.by_id = self.doc.blocks.iter().enumerate().filter_map(|(i, b)| if let Block::Unit(u) = b { Some((u.id.clone(), i)) } else { None }).collect();
    }

    /// A placement in this document's layout: 7 absolute floats in BSII v1, 8 with the bias
    /// word in v2 and later (see [`bsii::placement`]).
    fn encode_place(&self, pos: [f64; 3], rot: [f32; 4]) -> Vec<u32> {
        if self.doc.version == 1 {
            let p = pos.map(|v| (v as f32).to_bits());
            vec![p[0], p[1], p[2], rot[0].to_bits(), rot[1].to_bits(), rot[2].to_bits(), rot[3].to_bits()]
        } else {
            bsii::encode_placement(pos, rot)
        }
    }
}

fn qconj(q: [f32; 4]) -> [f32; 4] {
    [q[0], -q[1], -q[2], -q[3]]
}

fn qmul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

fn qrot(q: [f32; 4], v: [f64; 3]) -> [f64; 3] {
    let p = [0.0, v[0] as f32, v[1] as f32, v[2] as f32];
    let r = qmul(qmul(q, p), qconj(q));
    [r[1] as f64, r[2] as f64, r[3] as f64]
}

/// Yaw (radians, about +Y) as a (w, x, y, z) quaternion.
pub fn yaw_quat(yaw: f32) -> [f32; 4] {
    let (s, c) = (yaw * 0.5).sin_cos();
    [c, 0.0, s, 0.0]
}
