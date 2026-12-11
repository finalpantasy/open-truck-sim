//! Taking a job into a save (spec `save-job-take.md`): the `player_job`, the company truck and the
//! job trailer as new units, the player's record pointed at them, the offer slot cleared.
//!
//! The truck and trailer come in as SII text units: a stock truck def (`/def/vehicle/truck_company/`,
//! `/def/vehicle/truck_desktop/`; the same unit kinds as the save, `vehicle` plus its accessories,
//! with `key[]:` arrays and `.local` names) or units written by the caller. Each unit becomes a save
//! unit of its kind: the save's own structure when it has one, else the field list below (the
//! kinds a take adds, as stock 1.62 saves define them), else the text's own fields.

use std::collections::HashMap;

use super::{GameSave, Placement, Poses};
use crate::bsii::{self, Block, Field, Id, Struct, Unit, Value};
use crate::game::Error;

/// One unit of SII text: kind, name, and each key's raw values (one for a scalar, the items for
/// an array).
#[derive(Debug, Clone, PartialEq)]
pub struct TextUnit {
    pub kind: String,
    pub name: String,
    pub fields: Vec<(String, Vec<String>, bool)>,
}

impl TextUnit {
    /// Sets (or adds) a scalar key, raw SII spelling.
    pub fn set(&mut self, key: &str, raw: impl Into<String>) {
        let raw = raw.into();
        match self.fields.iter_mut().find(|f| f.0 == key) {
            Some(f) => *f = (key.into(), vec![raw], false),
            None => self.fields.push((key.into(), vec![raw], false)),
        }
    }

    /// Sets (or adds) an array key.
    pub fn set_arr(&mut self, key: &str, items: Vec<String>) {
        match self.fields.iter_mut().find(|f| f.0 == key) {
            Some(f) => *f = (key.into(), items, true),
            None => self.fields.push((key.into(), items, true)),
        }
    }

    pub fn get(&self, key: &str) -> Option<&[String]> {
        self.fields.iter().find(|f| f.0 == key).map(|f| f.1.as_slice())
    }
}

/// Reads SII text units: `kind : name { key: value  key[]: item  key[3]: item  key: N }`, with `//`,
/// `#` and `/* */` comments. `@include` is refused (the caller resolves includes).
pub fn read_units(text: &str) -> Result<Vec<TextUnit>, String> {
    let mut out: Vec<TextUnit> = vec![];
    let mut cur: Option<TextUnit> = None;
    // A header whose `{` is on the next line.
    let mut pending: Option<TextUnit> = None;
    let mut in_comment = false;
    for (n, line) in text.lines().enumerate() {
        let mut l = line.trim();
        if in_comment {
            match l.find("*/") {
                Some(i) => {
                    in_comment = false;
                    l = l[i + 2..].trim();
                }
                None => continue,
            }
        }
        if let Some(i) = l.find("/*") {
            in_comment = !l[i..].contains("*/");
            l = l[..i].trim();
        }
        if l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        // A `//` after a value (outside quotes).
        if let Some(i) = comment_at(l) {
            l = l[..i].trim();
        }
        if l.is_empty() || l == "SiiNunit" {
            continue;
        }
        if l.starts_with('@') {
            return Err(format!("line {}: includes are not read here: {l}", n + 1));
        }
        match cur.as_mut() {
            None => {
                if l == "{" {
                    cur = pending.take();
                    continue;
                }
                if l == "}" {
                    continue;
                }
                if pending.is_some() {
                    return Err(format!("line {}: expected {{ after a unit header", n + 1));
                }
                let (h, open) = match l.strip_suffix('{') {
                    Some(h) => (h.trim(), true),
                    None => (l, false),
                };
                let (k, name) = h.split_once(':').ok_or_else(|| format!("line {}: header without ':': {l}", n + 1))?;
                let u = TextUnit { kind: k.trim().into(), name: name.trim().into(), fields: vec![] };
                if open { cur = Some(u) } else { pending = Some(u) }
            }
            Some(u) => {
                if l == "}" {
                    out.push(cur.take().expect("in a unit"));
                    continue;
                }
                let (key, raw) = l.split_once(':').ok_or_else(|| format!("line {}: expected key: value: {l}", n + 1))?;
                let (key, raw) = (key.trim(), raw.trim().to_string());
                if let Some((base, idx)) = key.strip_suffix(']').and_then(|k| k.split_once('[')) {
                    let f = match u.fields.iter().position(|f| f.0 == base) {
                        Some(i) => &mut u.fields[i],
                        None => {
                            u.fields.push((base.into(), vec![], true));
                            u.fields.last_mut().expect("just pushed")
                        }
                    };
                    if !f.2 {
                        // `key: N` came first: the count, not an item.
                        f.1.clear();
                        f.2 = true;
                    }
                    match idx.parse::<usize>() {
                        Ok(i) if i < f.1.len() => f.1[i] = raw,
                        _ => f.1.push(raw),
                    }
                } else {
                    u.set(key, raw);
                }
            }
        }
    }
    if cur.is_some() {
        return Err("unit not closed".into());
    }
    Ok(out)
}

fn comment_at(l: &str) -> Option<usize> {
    let mut quoted = false;
    let b = l.as_bytes();
    for i in 0..b.len() {
        match b[i] {
            b'"' => quoted = !quoted,
            b'/' if !quoted && b.get(i + 1) == Some(&b'/') => return Some(i),
            b'#' if !quoted => return Some(i),
            _ => {}
        }
    }
    None
}

/// Field lists of the kinds a take adds, as stock 1.62 saves define them (BSII type codes; spec
/// save-job-take.md 2-4, measured on the p1/p2 test profiles). Used when the save has no such kind.
fn schema(kind: &str) -> Option<Vec<Field>> {
    let f = |ty: u32, name: &str| Field { ty, name: name.into(), ordinals: vec![] };
    let o = |name: &str, table: &[(u32, &str)]| Field { ty: 0x37, name: name.into(), ordinals: table.iter().map(|(i, s)| (*i, s.to_string())).collect() };
    // vehicle and trailer share their tail.
    let tail = || {
        vec![
            f(0x3a, "accessories"),
            f(0x27, "odometer"),
            f(0x05, "odometer_float_part"),
            f(0x27, "integrity_odometer"),
            f(0x05, "integrity_odometer_float_part"),
            f(0x27, "trip_fuel_l"),
            f(0x05, "trip_fuel"),
            f(0x27, "trip_recuperation_kwh"),
            f(0x05, "trip_recuperation"),
            f(0x27, "trip_distance_km"),
            f(0x05, "trip_distance"),
            f(0x27, "trip_time_min"),
            f(0x05, "trip_time"),
            f(0x01, "license_plate"),
            f(0x03, "license_plate_type"),
            f(0x05, "chassis_wear"),
            f(0x05, "chassis_wear_unfixable"),
            f(0x06, "wheels_wear"),
            f(0x06, "wheels_wear_unfixable"),
            f(0x05, "sliding_axle_offset"),
        ]
    };
    Some(match kind {
        "player_job" => vec![
            f(0x39, "company_truck"),
            f(0x39, "company_trailer"),
            f(0x19, "target_placement"),
            f(0x19, "target_placement_medium"),
            f(0x19, "target_placement_hard"),
            f(0x19, "target_placement_rigid"),
            f(0x19, "source_placement"),
            f(0x27, "selected_target"),
            f(0x27, "time_lower_limit"),
            f(0x27, "time_upper_limit"),
            f(0x05, "job_distance"),
            f(0x05, "fuel_consumed"),
            f(0x05, "last_reported_fuel"),
            f(0x31, "total_fines"),
            f(0x35, "is_trailer_loaded"),
            f(0x33, "online_job_id"),
            f(0x3d, "online_job_trailer_model"),
            f(0x35, "autoload_used"),
            f(0x3d, "cargo"),
            f(0x3d, "source_company"),
            f(0x3d, "target_company"),
            f(0x27, "cargo_model_index"),
            f(0x35, "is_articulated"),
            f(0x35, "is_cargo_market_job"),
            f(0x27, "start_time"),
            f(0x2b, "planned_distance_km"),
            f(0x2b, "ferry_time"),
            f(0x2b, "ferry_price"),
            f(0x2b, "urgency"),
            f(0x39, "special"),
            f(0x39, "car"),
            f(0x27, "units_count"),
            f(0x05, "fill_ratio"),
        ],
        "trailer" => {
            let mut v = vec![
                f(0x3d, "trailer_definition"),
                f(0x35, "oversize"),
                f(0x05, "cargo_mass"),
                f(0x05, "cargo_damage"),
                f(0x05, "virtual_rear_wheels_offset"),
                f(0x39, "slave_trailer"),
                f(0x35, "is_private"),
                f(0x05, "trailer_body_wear"),
                f(0x05, "trailer_body_wear_unfixable"),
            ];
            v.extend(tail());
            v
        }
        "vehicle" => {
            let mut v = vec![
                f(0x05, "engine_wear"),
                f(0x05, "transmission_wear"),
                f(0x05, "cabin_wear"),
                f(0x05, "engine_wear_unfixable"),
                f(0x05, "transmission_wear_unfixable"),
                f(0x05, "cabin_wear_unfixable"),
                f(0x05, "fuel_relative"),
                f(0x05, "rheostat_factor"),
                f(0x18, "user_mirror_rot"),
                f(0x09, "user_head_offset"),
                f(0x05, "user_fov"),
                f(0x05, "user_wheel_up_down"),
                f(0x05, "user_wheel_front_back"),
                f(0x05, "user_mouse_left_right_default"),
                f(0x05, "user_mouse_up_down_default"),
                f(0x27, "purchase_time"),
                f(0x05, "passenger_mass"),
                f(0x05, "requested_passenger_mass"),
            ];
            v.extend(tail());
            v
        }
        "vehicle_accessory" => vec![f(0x01, "data_path"), f(0x2f, "refund")],
        // An owned trailer's records (stock 1.62 binary quicksave after a trailer purchase, 2026-12-08).
        "trailer_def" => vec![
            f(0x01, "trailer"),
            f(0x05, "gross_trailer_weight_limit"),
            f(0x05, "chassis_mass"),
            f(0x05, "body_mass"),
            f(0x27, "axles"),
            f(0x05, "volume"),
            f(0x03, "body_type"),
            f(0x03, "chain_type"),
            f(0x04, "country_validity"),
            f(0x06, "mass_ratio"),
            f(0x05, "length"),
            f(0x01, "source_name"),
        ],
        "gps_waypoint_storage" => vec![f(0x11, "nav_node_position"), f(0x37, "direction")],
        "trailer_utilization_log" => vec![f(0x3a, "entries"), f(0x27, "total_driven_distance_km"), f(0x27, "total_transported_cargoes"), f(0x05, "total_transported_weight")],
        "vehicle_drv_plate_accessory" => vec![f(0x01, "text"), f(0x04, "slot_name"), f(0x02, "slot_hookup"), f(0x09, "paint_color"), f(0x01, "data_path"), f(0x2f, "refund")],
        "vehicle_addon_accessory" => vec![f(0x04, "slot_name"), f(0x02, "slot_hookup"), f(0x09, "paint_color"), f(0x01, "data_path"), f(0x2f, "refund")],
        "vehicle_wheel_accessory" => vec![f(0x2b, "offset"), f(0x09, "paint_color"), f(0x01, "data_path"), f(0x2f, "refund")],
        "vehicle_paint_job_accessory" => vec![
            f(0x09, "mask_r_color"),
            f(0x09, "mask_g_color"),
            f(0x09, "mask_b_color"),
            f(0x09, "flake_color"),
            f(0x09, "flip_color"),
            f(0x09, "base_color"),
            f(0x01, "data_path"),
            f(0x2f, "refund"),
        ],
        "vehicle_cargo_accessory" => vec![
            f(0x3d, "cargo_data"),
            f(0x33, "model_seed"),
            o(
                "loading_method",
                &[(0, "area"), (1, "area_cont_20ft"), (2, "area_cont_40ft"), (3, "area_cont_45ft"), (4, "area_cont_53ft"), (5, "area_cylinder"), (6, "area_logger"), (7, "auxiliary_only"), (8, "bulk"), (9, "custom"), (10, "none")],
            ),
            o("lashing_method", &[(0, "direct"), (2, "none"), (1, "top_over")]),
            o("lashing_gear_type", &[(0, "chain"), (2, "none"), (1, "strap")]),
            f(0x09, "lashing_hook_angle_constraints"),
            f(0x05, "units_to_visualize"),
            f(0x27, "models_count"),
            f(0x09, "model_dimensions"),
            f(0x01, "data_path"),
            f(0x2f, "refund"),
        ],
        _ => return None,
    })
}

/// The value of a field of type `ty` when a unit does not give one.
fn default_value(ty: u32, ordinals: &[(u32, String)], place: &dyn Fn([f64; 3], [f32; 4]) -> Vec<u32>) -> Value {
    use Value::*;
    match ty {
        0x01 => Str(String::new()),
        0x02 => StrArr(vec![]),
        0x03 => Token(0),
        0x04 => TokenArr(vec![]),
        0x05 => F32(0),
        0x06 => F32Arr(vec![]),
        0x07 => V2([0; 2]),
        0x09 => V3([0; 3]),
        0x0a => V3Arr(vec![]),
        0x11 => V3i([0; 3]),
        0x12 => V3iArr(vec![]),
        0x17 => V4([0; 4]),
        0x18 => V4Arr(vec![]),
        0x19 => Place(place([0.0; 3], [1.0, 0.0, 0.0, 0.0])),
        0x1a => PlaceArr(vec![]),
        0x25 => I32(0),
        0x26 => I32Arr(vec![]),
        0x27 | 0x2f => U32(0),
        0x28 => U32Arr(vec![]),
        0x2b => U16(0),
        0x2c => U16Arr(vec![]),
        0x31 => I64(0),
        0x32 => I64Arr(vec![]),
        0x33 => U64(0),
        0x34 => U64Arr(vec![]),
        0x35 => Bool(0),
        0x36 => BoolArr(vec![]),
        0x37 => Ordinal(ordinals.first().map_or(0, |o| o.0)),
        0x3a | 0x3c | 0x3e => IdArr(vec![]),
        _ => Id(bsii::Id::Named(vec![])),
    }
}

/// One raw SII item as a value of type `ty` (scalar types only).
fn scalar_as(raw: &str, ty: u32, ordinals: &[(u32, String)], place: &dyn Fn([f64; 3], [f32; 4]) -> Vec<u32>) -> Option<Value> {
    use Value::*;
    let unq = |s: &str| s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s).to_string();
    let v = crate::from_text::scalar_value(raw);
    let int = |v: &Value| -> Option<i64> {
        match v {
            U32(x) => Some(i64::from(*x)),
            I32(x) => Some(i64::from(*x)),
            I64(x) => Some(*x),
            U64(x) => i64::try_from(*x).ok(),
            _ => None,
        }
    };
    let flt = |v: &Value| -> Option<f32> {
        match v {
            F32(b) => Some(f32::from_bits(*b)),
            _ => int(v).map(|i| i as f32),
        }
    };
    Some(match ty {
        0x01 | 0x02 => Str(unq(raw)),
        0x03 | 0x04 => Token(bsii::token_from_str(&unq(raw))?),
        0x05 | 0x06 => F32(flt(&v)?.to_bits()),
        0x09 | 0x0a => match v {
            V3(a) => V3(a),
            V3i(a) => V3(a.map(|x| (x as f32).to_bits())),
            _ => return None,
        },
        0x17 | 0x18 => match v {
            V4(a) => V4(a),
            _ => return None,
        },
        0x19 | 0x1a => match v {
            Place(p) if p.len() == 7 => {
                let f = |i: usize| f32::from_bits(p[i]);
                Place(place([f(0) as f64, f(1) as f64, f(2) as f64], [f(3), f(4), f(5), f(6)]))
            }
            _ => return None,
        },
        0x25 | 0x26 => I32(i32::try_from(int(&v)?).ok()?),
        0x27 | 0x2f | 0x28 => U32(u32::try_from(int(&v)?).ok()?),
        0x2b | 0x2c => U16(u16::try_from(int(&v)?).ok()?),
        0x31 | 0x32 => I64(int(&v)?),
        0x33 | 0x34 => match v {
            U64(x) => U64(x),
            I64(x) => U64(x as u64),
            I32(x) => U64(i64::from(x) as u64),
            _ => U64(u64::try_from(int(&v)?).ok()?),
        },
        0x35 | 0x36 => match v {
            Bool(b) => Bool(b),
            _ => Bool(u8::from(int(&v)? != 0)),
        },
        0x37 => Ordinal(ordinals.iter().find(|o| o.1 == unq(raw)).map(|o| o.0).or_else(|| raw.parse().ok())?),
        0x39..=0x3e => match v {
            Id(i) => Id(i),
            Token(t) => Id(bsii::Id::Named(vec![t])),
            Str(s) if s.is_empty() => Id(bsii::Id::Named(vec![])),
            _ => return None,
        },
        _ => return None,
    })
}

/// A whole field value from its raw items.
fn value_as(items: &[String], is_arr: bool, ty: u32, ordinals: &[(u32, String)], place: &dyn Fn([f64; 3], [f32; 4]) -> Vec<u32>) -> Option<Value> {
    use Value::*;
    let each = |t| items.iter().map(|r| scalar_as(r, t, ordinals, place)).collect::<Option<Vec<_>>>();
    let arr_ty = matches!(ty, 0x02 | 0x04 | 0x06 | 0x0a | 0x12 | 0x18 | 0x1a | 0x26 | 0x28 | 0x2c | 0x32 | 0x34 | 0x36 | 0x3a | 0x3c | 0x3e);
    if !arr_ty {
        // A scalar field given as one array item still reads.
        let raw = if is_arr { items.first()? } else { items.first()? };
        return scalar_as(raw, ty, ordinals, place);
    }
    if !is_arr {
        // `key: N` with no items: the count of an empty array.
        return Some(default_value(ty, ordinals, place));
    }
    let vs = each(ty)?;
    macro_rules! arr {
        ($variant:ident, $inner:ident) => {
            $variant(vs.into_iter().map(|v| if let $inner(x) = v { Some(x) } else { None }).collect::<Option<Vec<_>>>()?)
        };
    }
    Some(match ty {
        0x02 => arr!(StrArr, Str),
        0x04 => arr!(TokenArr, Token),
        0x06 => arr!(F32Arr, F32),
        0x0a => arr!(V3Arr, V3),
        0x18 => arr!(V4Arr, V4),
        0x1a => arr!(PlaceArr, Place),
        0x26 => arr!(I32Arr, I32),
        0x28 => arr!(U32Arr, U32),
        0x2c => arr!(U16Arr, U16),
        0x32 => arr!(I64Arr, I64),
        0x34 => arr!(U64Arr, U64),
        0x36 => arr!(BoolArr, Bool),
        _ => arr!(IdArr, Id),
    })
}

/// What a take needs beyond the offer: computed by the caller from the specs it owns (time
/// window `job-offers.md` 3.6, truck randomization `save-job-take.md` 4, poses and parking spots
/// from the map).
#[derive(Debug, Clone)]
pub struct Take {
    /// The company holding the offer, e.g. `company.volatile.aml_rail_str.bakersfield`.
    pub company: String,
    /// Index in the company's `job_offer[]`.
    pub slot: usize,
    /// Game minute of the take.
    pub now: u32,
    pub time_lower_limit: u32,
    pub time_upper_limit: u32,
    pub cargo_model_index: u32,
    pub is_articulated: bool,
    /// The company truck (quick job, first job): its units, the `vehicle` first. `None` for a
    /// freight-market take with the player's own truck.
    pub truck: Option<Vec<TextUnit>>,
    /// The job trailer and its accessories, the `trailer` first.
    pub trailer: Vec<TextUnit>,
    /// Litres in the truck the player drives after the take.
    pub last_reported_fuel: f32,
    /// Unload spots easy, medium, hard (`None`: the empty form).
    pub targets: [Option<Placement>; 3],
    pub truck_pose: Option<Placement>,
    pub trailer_pose: Placement,
    pub trailer_attached: bool,
}

/// The values of an offer that is not in the save (save-job-take.md 2: what the take copies).
#[derive(Debug, Clone)]
pub struct RuntimeOffer {
    /// `cargo.<name>`.
    pub cargo: String,
    /// `<company>.<city>` of the target (the offer's `target`).
    pub target: String,
    pub shortest_distance_km: u32,
    pub ferry_time: u32,
    pub ferry_price: u32,
    pub urgency: u8,
    pub units_count: u32,
    pub fill_ratio: f32,
}

struct OfferVals {
    cargo: String,
    target: String,
    km: String,
    extras: Vec<(&'static str, String)>,
}

impl OfferVals {
    fn runtime(o: &RuntimeOffer, _text: bool) -> Self {
        Self {
            cargo: o.cargo.clone(),
            target: o.target.clone(),
            km: o.shortest_distance_km.to_string(),
            extras: vec![("ferry_time", o.ferry_time.to_string()), ("ferry_price", o.ferry_price.to_string()), ("urgency", o.urgency.to_string()), ("units_count", o.units_count.to_string()), ("fill_ratio", o.fill_ratio.to_string())],
        }
    }
}

/// What a Cargo Market take needs (save-job-take.md 12.3). Cargo offers live only at runtime, so
/// the caller passes the offer's values; the time limits already hold the load time L (12.4).
#[derive(Debug, Clone)]
pub struct CargoTake {
    /// `company.volatile.<company>.<city>`, the source.
    pub company: String,
    /// The taken offer's index in the company's cargo offer list = its seed index.
    pub seed_index: usize,
    /// The replacement seed: now + 180 + floor(1620 r / 2^32) (`job-offers.md` 4.1).
    pub new_seed: u32,
    pub now: u32,
    /// `cargo.<name>`.
    pub cargo: String,
    /// `company.volatile.<company>.<city>`, the target.
    pub target: String,
    pub units_count: u32,
    pub fill_ratio: f32,
    pub planned_distance_km: u32,
    pub urgency: u8,
    pub ferry_time: u32,
    pub ferry_price: u32,
    pub time_lower_limit: u32,
    pub time_upper_limit: u32,
    /// The taken seed (11.2).
    pub cargo_model_index: u32,
    /// The own trailer has a `slave_trailer`.
    pub is_articulated: bool,
    pub last_reported_fuel: f32,
    /// The loading spot picked at the source (12.3 step 2).
    pub source_placement: Placement,
    pub targets: [Option<Placement>; 3],
    /// 12.3 step 2: the offer-slot spot index when the loading spot is one of the company's
    /// offer-slot spots; written to the company's `reserved_trailer_slot` (measured 0 at
    /// `ai_car_whs.steamboat_sp`, was nil). None leaves the field as it is.
    pub reserved_slot: Option<u32>,
}

/// 12.4: the Cargo Market load time in minutes, trunc(units x `unit_load_time` s x (1/60)) in f32,
/// added to both time limits.
pub fn cargo_load_minutes(units: u32, unit_load_time_s: f32) -> u32 {
    (units as f32 * unit_load_time_s * (1.0f32 / 60.0)) as u32
}

impl GameSave {
    /// Takes offer `t.slot` of `t.company` (save-job-take.md): adds the `player_job`, the company
    /// truck and the job trailer as units right before the first `driver_player`, points
    /// `player.current_job` and the assigned record at them, resets the driving clocks on a
    /// company-truck take, and clears the slot in place (5.1). Returns the job's id.
    pub fn take_job(&mut self, t: &Take) -> Result<Id, Error> {
        self.take_inner(t, None)
    }

    /// The same take for an offer the save has no `job_offer_data` record of (a market generated at
    /// run time: a new career's save has `job_offer: 0`). The `player_job`, truck and trailer are
    /// built from the offer's values as in 2 to 4; there is no slot to clear (5.1).
    pub fn take_job_offer(&mut self, t: &Take, o: &RuntimeOffer) -> Result<Id, Error> {
        self.take_inner(t, Some(o))
    }

    fn take_inner(&mut self, t: &Take, runtime: Option<&RuntimeOffer>) -> Result<Id, Error> {
        let player = self.first("player")?;
        if self.id(player, "current_job")?.is_some() {
            return Err(Error::Take("the player already has a job".into()));
        }
        let (offer, vals): (Option<Id>, OfferVals) = match runtime {
            Some(o) => (None, OfferVals::runtime(o, self.text)),
            None => {
                let company = crate::text::parse_id(&t.company).ok_or_else(|| Error::Take(format!("bad company id {}", t.company)))?;
                let cb = self.block_of(&company)?;
                let offer = self.ids(cb, "job_offer")?.get(t.slot).cloned().ok_or_else(|| Error::Take(format!("{} has no offer slot {}", t.company, t.slot)))?;
                let ob = self.block_of(&offer)?;
                let target = self.text(ob, "target")?;
                if target.is_empty() {
                    return Err(Error::Take(format!("offer slot {} of {} is empty", t.slot, t.company)));
                }
                let raw = |s: &Self, f: &'static str| -> Result<String, Error> {
                    Ok(match s.get(ob, f)? {
                        Value::Id(i) => i.to_string(),
                        Value::Token(x) => bsii::token_to_string(*x),
                        Value::F32(b) => f32::from_bits(*b).to_string(),
                        _ => s.int(ob, f)?.to_string(),
                    })
                };
                let mut extras = vec![];
                for f in ["ferry_time", "ferry_price", "urgency", "units_count", "fill_ratio"] {
                    if self.has(ob, f) {
                        extras.push((f, raw(self, f)?));
                    }
                }
                (Some(offer), OfferVals { cargo: raw(self, "cargo")?, target, km: raw(self, "shortest_distance_km")?, extras })
            }
        };
        let target = vals.target.clone();

        // Ids for every new unit, fresh and unique.
        let mut next = self.by_id.keys().filter_map(|i| if let Id::Nameless(n) = i { Some(*n) } else { None }).max().unwrap_or(0) + 0x10;
        let mut fresh = || {
            let id = Id::Nameless(next);
            next += 0x10;
            id
        };
        let job_id = fresh();
        let mut names: Vec<HashMap<String, Id>> = vec![];
        let mut groups: Vec<&[TextUnit]> = vec![];
        if let Some(truck) = &t.truck {
            groups.push(truck);
        }
        groups.push(&t.trailer);
        for g in &groups {
            names.push(g.iter().map(|u| (u.name.clone(), fresh())).collect());
        }
        let root = |i: usize| groups[i].first().map(|u| names[i][&u.name].clone()).ok_or_else(|| Error::Take("no units".into()));
        let truck_id = if t.truck.is_some() { Some(root(0)?) } else { None };
        let trailer_id = root(groups.len() - 1)?;

        let empty_spot = "(0, 1e20, 0) (1; 0, 0, 0)".to_string();
        let spot = |p: &Option<Placement>| {
            p.map_or(empty_spot.clone(), |p| format!("({}, {}, {}) ({}; {}, {}, {})", p.pos[0], p.pos[1], p.pos[2], p.rot[0], p.rot[1], p.rot[2], p.rot[3]))
        };
        let mut job = TextUnit { kind: "player_job".into(), name: job_id.to_string(), fields: vec![] };
        job.set("company_truck", truck_id.as_ref().map_or("null".into(), |i| i.to_string()));
        job.set("company_trailer", trailer_id.to_string());
        job.set("target_placement", spot(&t.targets[0]));
        job.set("target_placement_medium", spot(&t.targets[1]));
        job.set("target_placement_hard", spot(&t.targets[2]));
        job.set("target_placement_rigid", empty_spot.clone());
        job.set("source_placement", "(0, 0, 0) (1; 0, 0, 0)".to_string()); // firstjob-complete.md LR10: a stock take at a company writes no pick-up spot
        job.set("selected_target", if self.text { "nil".to_string() } else { u32::MAX.to_string() });
        job.set("time_lower_limit", t.time_lower_limit.to_string());
        job.set("time_upper_limit", t.time_upper_limit.to_string());
        job.set("last_reported_fuel", t.last_reported_fuel.to_string());
        job.set("is_trailer_loaded", "true");
        job.set("online_job_id", if self.text { "nil".to_string() } else { u64::MAX.to_string() });
        job.set("autoload_used", "true");
        job.set("cargo", vals.cargo.clone());
        job.set("source_company", t.company.clone());
        job.set("target_company", format!("company.volatile.{target}"));
        job.set("cargo_model_index", t.cargo_model_index.to_string());
        job.set("is_articulated", t.is_articulated.to_string());
        job.set("is_cargo_market_job", "false");
        job.set("start_time", t.now.to_string());
        job.set("planned_distance_km", vals.km.clone());
        for (f, v) in &vals.extras {
            job.set(f, v.clone());
        }

        // Units: the job, then the truck's, then the trailer's.
        let mut new_structs: Vec<Struct> = vec![];
        let mut units = vec![self.make_unit(&job, &HashMap::new(), job_id.clone(), &mut new_structs)?];
        for (g, map) in groups.iter().zip(&names) {
            for u in g.iter() {
                units.push(self.make_unit(u, map, map[&u.name].clone(), &mut new_structs)?);
            }
        }
        let at = self.first("driver_player").unwrap_or(self.doc.blocks.len());
        let first_unit = self.doc.blocks.iter().position(|b| matches!(b, Block::Unit(_))).unwrap_or(self.doc.blocks.len());
        let n_structs = new_structs.len();
        for (i, u) in units.into_iter().enumerate() {
            self.doc.blocks.insert(at + i, Block::Unit(u));
        }
        for (i, s) in new_structs.into_iter().enumerate() {
            self.doc.blocks.insert(first_unit + i, Block::Struct(s));
        }
        let _ = n_structs;
        self.reindex();

        // Unload spots straight from the poses (text would round them to f32).
        let jb = self.block_of(&job_id)?;
        for (f, p) in ["target_placement", "target_placement_medium", "target_placement_hard"].into_iter().zip(&t.targets) {
            // A job struct from an older first-job save may lack the field: skip it.
            if let (Some(p), true) = (p, self.has(jb, f)) {
                self.set(jb, f, Value::Place(self.encode_place(p.pos, p.rot)))?;
            }
        }

        // The player and the record.
        let player = self.first("player")?;
        self.set(player, "current_job", Value::Id(job_id.clone()))?;
        let poses = self.poses()?.ok_or(Error::NoUnit("player_vehicles"))?;
        let (rec, truck_f, trailer_f, attached_f) = match poses {
            Poses::Stored(pv) => (pv, "vehicle", "trailer", "stored_trailer_attached"),
            Poses::Player(p) => (p, "assigned_truck", "assigned_trailer", "assigned_trailer_connected"),
        };
        if let Some(tid) = &truck_id {
            self.set_ordinal(player, "assigned_vehicles_mode", "truck")?;
            self.set(rec, truck_f, Value::Id(tid.clone()))?;
            if let Some(p) = t.truck_pose {
                let (b, f, _) = poses.fields();
                self.set(b, f, Value::Place(self.encode_place(p.pos, p.rot)))?;
            }
            for f in ["driving_time", "time_since_mandatory_break"] {
                if self.has(player, f) {
                    let v = super::like(self.get(player, f)?, 0).unwrap_or(Value::U32(0));
                    self.set(player, f, v)?;
                }
            }
        }
        self.set(rec, trailer_f, Value::Id(trailer_id))?;
        let tp = Value::Place(self.encode_place(t.trailer_pose.pos, t.trailer_pose.rot));
        let (_, _, tf) = poses.fields();
        match self.get(rec, tf)? {
            Value::Place(_) => self.set(rec, tf, tp)?,
            _ => {
                let Value::Place(p) = tp else { unreachable!() };
                self.set(rec, tf, Value::PlaceArr(vec![p]))?
            }
        }
        if self.has(rec, attached_f) {
            self.set(rec, attached_f, Value::Bool(u8::from(t.trailer_attached)))?;
        }

        // The slot, cleared in place; company_truck and trailer_definition stay (5.1). A runtime offer has no slot.
        if let Some(offer) = offer.as_ref() {
        let ob = self.block_of(offer)?;
        let clear: [(&'static str, &str); 11] = [
            ("target", "\"\""),
            ("expiration_time", "4294967295"),
            ("urgency", "4294967295"),
            ("shortest_distance_km", "0"),
            ("ferry_time", "0"),
            ("ferry_price", "0"),
            ("cargo", "null"),
            ("trailer_variant", "null"),
            ("trailer_place", ""),
            ("units_count", "0"),
            ("fill_ratio", "1"),
        ];
        for (f, r) in clear {
            if !self.has(ob, f) {
                continue;
            }
            let cur = self.get(ob, f)?.clone();
            let v = match (&cur, f) {
                (Value::PlaceArr(_), _) => Value::PlaceArr(vec![]),
                (Value::Str(_), _) => Value::Str(String::new()),
                (Value::Id(_), _) => Value::Id(Id::Named(vec![])),
                (Value::Token(_), _) => Value::Token(0),
                (Value::F32(_), _) => Value::F32(1f32.to_bits()),
                (_, "trailer_place") if self.text => Value::U32(0),
                _ => {
                    let n: i64 = r.parse().unwrap_or(0);
                    match super::like(&cur, n) {
                        Some(v) => v,
                        // urgency in a u16 field: all bits set.
                        None => super::like(&cur, i64::from(u16::MAX)).unwrap_or(cur.clone()),
                    }
                }
            };
            self.set(ob, f, v)?;
        }
        }
        // A job made for a company drops the trailer it holds as delivered (save-delivery.md 12.1 3a).
        let tc = format!("company.volatile.{target}");
        if let Some(c) = self.by_id.keys().find(|i| i.to_string() == tc).cloned().and_then(|i| self.block_of(&i).ok()) {
            if self.has(c, "delivered_trailer") {
                self.set(c, "delivered_trailer", Value::Id(Id::Named(vec![])))?;
            }
            if self.has(c, "delivered_pos") {
                self.clear_array(c, "delivered_pos")?;
            }
        }
        Ok(job_id)
    }

    /// A Cargo Market take (save-job-take.md 12.3): only the `player_job` (no company truck or
    /// trailer, not loaded), `player.current_job`, the company's `cargo_offer_seeds[seed_index]`
    /// replaced, and the visible cargo removed from the own trailer chain. The record, the own
    /// trailer's mass and the driving clocks stay. Returns the job's id.
    pub fn take_cargo_market(&mut self, t: &CargoTake) -> Result<Id, Error> {
        let player = self.first("player")?;
        if self.id(player, "current_job")?.is_some() {
            return Err(Error::Take("the player already has a job".into()));
        }
        if self.driven_trailer()?.is_none() {
            return Err(Error::Take("a Cargo Market job needs the player's own trailer".into()));
        }
        let company = crate::text::parse_id(&t.company).ok_or_else(|| Error::Take(format!("bad company id {}", t.company)))?;
        let cb = self.block_of(&company)?;
        let mut seeds: Vec<u64> = match self.get(cb, "cargo_offer_seeds")? {
            Value::U32Arr(v) => v.iter().map(|&x| u64::from(x)).collect(),
            Value::I32Arr(v) => v.iter().map(|&x| x as u64).collect(),
            Value::U64Arr(v) => v.clone(),
            Value::I64Arr(v) => v.iter().map(|&x| x as u64).collect(),
            v => return Err(Error::Take(format!("cargo_offer_seeds is {v:?}"))),
        };
        if t.seed_index >= seeds.len() {
            return Err(Error::Take(format!("{} has no cargo offer seed {}", t.company, t.seed_index)));
        }

        let next = self.by_id.keys().filter_map(|i| if let Id::Nameless(n) = i { Some(*n) } else { None }).max().unwrap_or(0) + 0x10;
        let job_id = Id::Nameless(next);
        let empty_spot = "(0, 1e20, 0) (1; 0, 0, 0)".to_string();
        let spot = |p: &Option<Placement>| {
            p.map_or(empty_spot.clone(), |p| format!("({}, {}, {}) ({}; {}, {}, {})", p.pos[0], p.pos[1], p.pos[2], p.rot[0], p.rot[1], p.rot[2], p.rot[3]))
        };
        let mut job = TextUnit { kind: "player_job".into(), name: job_id.to_string(), fields: vec![] };
        job.set("company_truck", "null");
        job.set("company_trailer", "null");
        job.set("target_placement", spot(&t.targets[0]));
        job.set("target_placement_medium", spot(&t.targets[1]));
        job.set("target_placement_hard", spot(&t.targets[2]));
        job.set("target_placement_rigid", empty_spot.clone());
        job.set("source_placement", spot(&Some(t.source_placement)));
        job.set("selected_target", if self.text { "nil".to_string() } else { u32::MAX.to_string() });
        job.set("time_lower_limit", t.time_lower_limit.to_string());
        job.set("time_upper_limit", t.time_upper_limit.to_string());
        job.set("last_reported_fuel", t.last_reported_fuel.to_string());
        job.set("is_trailer_loaded", "false");
        job.set("online_job_id", if self.text { "nil".to_string() } else { u64::MAX.to_string() });
        job.set("autoload_used", "false");
        job.set("cargo", t.cargo.clone());
        job.set("source_company", t.company.clone());
        job.set("target_company", t.target.clone());
        job.set("cargo_model_index", t.cargo_model_index.to_string());
        job.set("is_articulated", t.is_articulated.to_string());
        job.set("is_cargo_market_job", "true");
        job.set("start_time", t.now.to_string());
        job.set("planned_distance_km", t.planned_distance_km.to_string());
        job.set("ferry_time", t.ferry_time.to_string());
        job.set("ferry_price", t.ferry_price.to_string());
        job.set("urgency", t.urgency.to_string());
        job.set("units_count", t.units_count.to_string());
        job.set("fill_ratio", t.fill_ratio.to_string());

        let mut new_structs: Vec<Struct> = vec![];
        let unit = self.make_unit(&job, &HashMap::new(), job_id.clone(), &mut new_structs)?;
        let at = self.first("driver_player").unwrap_or(self.doc.blocks.len());
        let first_unit = self.doc.blocks.iter().position(|b| matches!(b, Block::Unit(_))).unwrap_or(self.doc.blocks.len());
        self.doc.blocks.insert(at, Block::Unit(unit));
        for (i, s) in new_structs.into_iter().enumerate() {
            self.doc.blocks.insert(first_unit + i, Block::Struct(s));
        }
        self.reindex();

        // Spots straight from the poses (text would round them to f32).
        let jb = self.block_of(&job_id)?;
        let places = [("source_placement", Some(t.source_placement)), ("target_placement", t.targets[0]), ("target_placement_medium", t.targets[1]), ("target_placement_hard", t.targets[2])];
        for (f, p) in places {
            if let Some(p) = p {
                self.set(jb, f, Value::Place(self.encode_place(p.pos, p.rot)))?;
            }
        }
        let player = self.first("player")?;
        self.set(player, "current_job", Value::Id(job_id.clone()))?;

        // 12.3 step 12: the seed is replaced at the taken index.
        seeds[t.seed_index] = u64::from(t.new_seed);
        let cb = self.block_of(&company)?;
        let v = match self.get(cb, "cargo_offer_seeds")? {
            Value::U32Arr(_) => Value::U32Arr(seeds.iter().map(|&x| x as u32).collect()),
            Value::I32Arr(_) => Value::I32Arr(seeds.iter().map(|&x| x as i32).collect()),
            Value::U64Arr(_) => Value::U64Arr(seeds),
            _ => Value::I64Arr(seeds.iter().map(|&x| x as i64).collect()),
        };
        self.set(cb, "cargo_offer_seeds", v)?;
        if let Some(s) = t.reserved_slot {
            let v = match self.get(cb, "reserved_trailer_slot")? {
                Value::U32(_) => Value::U32(s),
                Value::I32(_) => Value::I32(s as i32),
                Value::U64(_) => Value::U64(u64::from(s)),
                _ if self.text => crate::from_text::text_value("reserved_trailer_slot", &[s.to_string()], false),
                _ => Value::U32(s),
            };
            self.set(cb, "reserved_trailer_slot", v)?;
        }
        // Step 13: no visible cargo on the own trailer until the pickup (12.5).
        self.strip_chain_cargo(false)?;
        Ok(job_id)
    }

    /// The driven trailer chain, head first: each member as a `trailer` unit holding its
    /// `trailer_definition`, then one unit per accessory with only its kind and `data_path` (what the
    /// load-model pick of 7.3 reads).
    pub fn driven_trailer_parts(&self) -> Result<Vec<Vec<TextUnit>>, Error> {
        let kinds: HashMap<u32, String> = self.doc.structs().map(|s| (s.id, s.name.clone())).collect();
        let mut out = vec![];
        let mut next = self.driven_trailer()?;
        while let Some(t) = next {
            if out.len() >= 16 {
                break; // a looped slave_trailer chain
            }
            let mut head = TextUnit { kind: "trailer".into(), name: format!(".own{}", out.len()), fields: vec![] };
            let def = self.trailer_def_name(t)?.unwrap_or_else(|| "null".into());
            head.set("trailer_definition", def);
            let mut m = vec![head];
            for a in if self.has(t, "accessories") { self.ids(t, "accessories")? } else { vec![] } {
                let Ok(b) = self.block_of(&a) else { continue };
                let Block::Unit(u) = &self.doc.blocks[b] else { continue };
                let mut part = TextUnit { kind: kinds.get(&u.struct_id).cloned().unwrap_or_default(), name: a.to_string(), fields: vec![] };
                if let Ok(p) = self.text(b, "data_path") {
                    part.set("data_path", format!("\"{p}\""));
                }
                m.push(part);
            }
            out.push(m);
            next = match self.has(t, "slave_trailer").then(|| self.id(t, "slave_trailer")) {
                Some(r) => r?.map(|id| self.block_of(&id)).transpose()?,
                None => None,
            };
        }
        Ok(out)
    }

    /// Loading at the pickup finished (save-job-take.md 12.5): the job is loaded, and each member i
    /// of the driven chain gets `cargo_damage` 0, `cargo_mass` = `loads[i].0` and, when given, the
    /// load model `loads[i].1` (a `vehicle_cargo_accessory`) added to its accessories.
    pub fn load_own_trailer(&mut self, loads: &[(f32, Option<TextUnit>)]) -> Result<(), Error> {
        let player = self.first("player")?;
        let job = self.id(player, "current_job")?.ok_or_else(|| Error::Take("no job to load".into()))?;
        let jb = self.block_of(&job)?;
        self.set(jb, "is_trailer_loaded", Value::Bool(1))?;
        // Members first (block indices move once units go in).
        let mut members: Vec<Id> = vec![];
        let mut next = self.driven_trailer()?;
        while let Some(t) = next {
            if members.len() >= 16 {
                break;
            }
            let Block::Unit(u) = &self.doc.blocks[t] else { break };
            members.push(u.id.clone());
            next = match self.has(t, "slave_trailer").then(|| self.id(t, "slave_trailer")) {
                Some(r) => r?.map(|id| self.block_of(&id)).transpose()?,
                None => None,
            };
        }
        if members.len() != loads.len() {
            return Err(Error::Take(format!("{} chain members, {} loads", members.len(), loads.len())));
        }
        let mut next_id = self.by_id.keys().filter_map(|i| if let Id::Nameless(n) = i { Some(*n) } else { None }).max().unwrap_or(0) + 0x10;
        for (m, (mass, model)) in members.iter().zip(loads) {
            let b = self.block_of(m)?;
            if self.has(b, "cargo_mass") {
                self.set(b, "cargo_mass", Value::F32(mass.to_bits()))?;
            }
            if self.has(b, "cargo_damage") {
                let zero = super::like(self.get(b, "cargo_damage")?, 0).unwrap_or(Value::F32(0));
                self.set(b, "cargo_damage", zero)?;
            }
            let Some(model) = model else { continue };
            let id = Id::Nameless(next_id);
            next_id += 0x10;
            let mut new_structs: Vec<Struct> = vec![];
            let unit = self.make_unit(model, &HashMap::new(), id.clone(), &mut new_structs)?;
            let at = self.first("driver_player").unwrap_or(self.doc.blocks.len());
            let first_unit = self.doc.blocks.iter().position(|b| matches!(b, Block::Unit(_))).unwrap_or(self.doc.blocks.len());
            self.doc.blocks.insert(at, Block::Unit(unit));
            for (i, s) in new_structs.into_iter().enumerate() {
                self.doc.blocks.insert(first_unit + i, Block::Struct(s));
            }
            self.reindex();
            let b = self.block_of(m)?;
            let mut acc = if self.has(b, "accessories") { self.ids(b, "accessories")? } else { vec![] };
            acc.push(id);
            self.set(b, "accessories", Value::IdArr(acc))?;
        }
        Ok(())
    }

    /// Loading at the pickup finished (save-job-take.md 14.2): game time moves on by `load_minutes`
    /// (L of 12.4 for a key or autopark load, 0 for dynamic loading) with the player's driving and break
    /// timers left alone, then the 12.5 finish ([`Self::load_own_trailer`]). `autopark` marks the job
    /// `autoload_used`. Dynamic loading's player flag (14.3) is cleared. The caller writes the second
    /// `autosave_job` after this, so it carries the time after the skip.
    pub fn finish_pickup(&mut self, loads: &[(f32, Option<TextUnit>)], load_minutes: u32, autopark: bool) -> Result<(), Error> {
        let player = self.first("player")?;
        let job = self.id(player, "current_job")?.ok_or_else(|| Error::Take("no job to load".into()))?;
        if autopark {
            let jb = self.block_of(&job)?;
            if self.has(jb, "autoload_used") {
                self.set(jb, "autoload_used", Value::Bool(1))?;
            }
        }
        self.set_dynamic_loading(false)?;
        if load_minutes > 0 {
            let now = self.game_time()?;
            self.set_game_time(now + load_minutes)?;
        }
        self.load_own_trailer(loads)
    }

    /// Player `flags` bit 0x800000: set while dynamic loading runs (save-job-take.md 14.3).
    pub fn set_dynamic_loading(&mut self, on: bool) -> Result<(), Error> {
        let player = self.first("player")?;
        if !self.has(player, "flags") {
            return Ok(());
        }
        let old = self.int(player, "flags")?;
        let f = if on { old | 0x80_0000 } else { old & !0x80_0000 };
        if f != old {
            let nv = super::like(self.get(player, "flags")?, f).ok_or(Error::Type("player".into(), "flags"))?;
            self.set(player, "flags", nv)?;
        }
        Ok(())
    }

    /// A save unit of `u`'s kind with id `id`; names in `map` (the group's `.local` names) become
    /// the new ids.
    pub(super) fn make_unit(&self, u: &TextUnit, map: &HashMap<String, Id>, id: Id, new_structs: &mut Vec<Struct>) -> Result<Unit, Error> {
        let place = |p: [f64; 3], r: [f32; 4]| self.encode_place(p, r);
        let (sid, fields) = match self.struct_ids.get(&u.kind).and_then(|v| v.first()) {
            Some(&s) => (s, self.doc.structs().find(|x| x.id == s).map(|x| x.fields.clone()).unwrap_or_default()),
            None => match new_structs.iter().find(|s| s.name == u.kind) {
                Some(s) => (s.id, s.fields.clone()),
                None => {
                    let fields = schema(&u.kind).ok_or_else(|| Error::Take(format!("no field list for unit kind {}", u.kind)))?;
                    let id = self.doc.structs().map(|s| s.id).chain(new_structs.iter().map(|s| s.id)).max().unwrap_or(0) + 1;
                    new_structs.push(Struct { id, name: u.kind.clone(), fields: fields.clone() });
                    (id, fields)
                }
            },
        };
        let local = |r: &String| map.get(r).map_or_else(|| r.clone(), |i| i.to_string());
        let values = fields
            .iter()
            .map(|f| {
                let Some((_, items, arr)) = u.fields.iter().find(|x| x.0 == f.name) else {
                    // Stock writes white for a part colour the def leaves out (all 29 parts of the
                    // p2 first-job truck, 2026-12-08).
                    if f.name == "paint_color" && f.ty == 0x09 {
                        return Ok(Value::V3([1f32.to_bits(); 3]));
                    }
                    // A paint job the def leaves them out of: flake (0, 1, 0), flip (1, 0, 0) (570 of
                    // 571 paint parts in p1, p2 and qj1, 2026-12-08; the one other came from its def).
                    if u.kind == "vehicle_paint_job_accessory" && (f.name == "flake_color" || f.name == "flip_color") {
                        let flake = f.name == "flake_color";
                        match f.ty {
                            // A text save types integer-looking vectors as V3i.
                            0x11 => return Ok(Value::V3i(if flake { [0, 1, 0] } else { [1, 0, 0] })),
                            0x09 => {
                                let (one, zero) = (1f32.to_bits(), 0f32.to_bits());
                                return Ok(Value::V3(if flake { [zero, one, zero] } else { [one, zero, zero] }));
                            }
                            _ => {}
                        }
                    }
                    return Ok(default_value(f.ty, &f.ordinals, &place));
                };
                let items: Vec<String> = items.iter().map(local).collect();
                // A text save types a field from the kind's first unit: `nil` there makes an
                // integer field a token (job_info.urgency of an empty offer). Each unit's values
                // are typed on their own when read, so type a new unit's text the same way.
                if self.text && matches!(f.ty, 0x03 | 0x04) {
                    let v = crate::from_text::text_value(&f.name, &items, *arr);
                    if !matches!(v, Value::Token(_) | Value::TokenArr(_)) {
                        return Ok(v);
                    }
                }
                value_as(&items, *arr, f.ty, &f.ordinals, &place)
                    .or_else(|| self.text.then(|| crate::from_text::text_value(&f.name, &items, *arr)))
                    .ok_or_else(|| Error::Take(format!("{} {}: {:?} does not read as type {:#x}", u.kind, f.name, items, f.ty)))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Unit { struct_id: sid, id, values })
    }
}

/// The parked test of save-job-take.md 14.1 step 2: the last trailer's test point within 1.2 m of
/// the loading spot across the ground (x, z), and its forward axis (local -z) within 10 degrees of
/// the spot's. `point` is the trailer origin moved along its local z by the trailer's length offset
/// (which trailer field gives it is open, 14.6); rotations are the save's (w, x, y, z).
pub fn parked_at(point: [f64; 3], rot: [f32; 4], spot: &Placement) -> bool {
    let (dx, dz) = (point[0] - spot.pos[0], point[2] - spot.pos[2]);
    dx * dx + dz * dz < 1.44 && dot(forward(rot), forward(spot.rot)) >= 0.984_807_7
}

/// The local -z axis of a (w, x, y, z) rotation.
fn forward([w, x, y, z]: [f32; 4]) -> [f32; 3] {
    [-(2.0 * (x * z + w * y)), -(2.0 * (y * z - w * x)), -(1.0 - 2.0 * (x * x + y * y))]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The parked test's point (save-job-take.md 14.1 step 2): the trailer origin moved `z_rear` along
/// its local +z (backwards), so the trailer's rear is what must sit on the loading spot.
pub fn rear_point(pos: [f64; 3], rot: [f32; 4], z_rear: f32) -> [f64; 3] {
    let f = forward(rot);
    [pos[0] - f64::from(f[0] * z_rear), pos[1] - f64::from(f[1] * z_rear), pos[2] - f64::from(f[2] * z_rear)]
}

#[cfg(test)]
mod pickup_tests {
    use super::*;

    /// 14.1 step 2: 1.2 m across the ground (height ignored), 10 degrees of heading, reversed fails.
    #[test]
    fn parked_test_follows_the_tolerances() {
        let spot = Placement { pos: [100.0, 5.0, 200.0], rot: [1.0, 0.0, 0.0, 0.0] };
        let id = [1.0, 0.0, 0.0, 0.0];
        assert!(parked_at([101.1, 9.0, 200.0], id, &spot));
        assert!(!parked_at([101.0, 5.0, 200.7], id, &spot));
        let yaw = |deg: f32| {
            let h = deg.to_radians() / 2.0;
            [h.cos(), 0.0, h.sin(), 0.0]
        };
        assert!(parked_at([100.0, 5.0, 200.0], yaw(9.5), &spot));
        assert!(!parked_at([100.0, 5.0, 200.0], yaw(10.5), &spot));
        assert!(!parked_at([100.0, 5.0, 200.0], yaw(180.0), &spot));
    }
}
