//! A game-written SII text save (`SiiNunit`, `g_save_format 2`, save-format.md 2.1 and 2.5) read
//! into a [`Document`], so [`crate::game::GameSave`] edits text saves the way it edits `BSII`.
//!
//! Text carries no types, so each value's type comes from its spelling (text.rs states how the game
//! spells each type): `"..."` string, `true`/`false` bool, `&hex` float, `(x, y, z) (w; x, y, z)`
//! placement, `(w; x, y, z)` quaternion, `(a, b, c)` vector, a number an integer, `null`, a dotted
//! name or `_nameless.*` an id, any other word a token. Two spellings are ambiguous: the game writes
//! integral floats as integers, and an empty array as `key: 0`, like a scalar. [`HINTS`] gives the
//! type of the fields our editor touches; [`crate::game::GameSave`] also accepts the other reading.
//!
//! Placements are kept absolute (7 floats, `version` 1): text holds absolute f32 coordinates, so a
//! text save written back prints the same numbers it read. [`crate::text::to_text`] writes the
//! document back; for an unedited file the output equals the input (checked by the tests).

use std::collections::HashMap;

use crate::bsii::{self, Block, Document, Field, Struct, Unit, Value};
use crate::profile::unquote;
use crate::text::{parse_float, parse_id};

/// The type a field has when its text alone cannot tell (save-format.md 9, save-delivery.md 2 and 8):
/// floats the game prints as integers, arrays that may be empty, the bank's 64-bit integer.
const HINTS: &[(&str, Hint)] = &[
    ("odometer_float_part", Hint::Float),
    ("integrity_odometer_float_part", Hint::Float),
    ("job_distance", Hint::Float),
    ("cargo_mass", Hint::Float),
    ("fuel_relative", Hint::Float),
    ("money_account", Hint::I64),
    ("entries", Hint::Ids),
    ("accessories", Hint::Ids),
    ("delivered_pos", Hint::Places),
    ("stored_trailer_placements", Hint::Places),
    ("visited_cities", Hint::Tokens),
    ("params", Hint::Strs),
    // Stock types it as a token; a text save writes the empty one as `""`, which reads as a string.
    ("license_plate_type", Hint::Token),
    ("total_distances_by_mode", Hint::U32s),
    ("total_game_times_by_mode", Hint::U32s),
    ("total_real_times_by_mode", Hint::U32s),
];

#[derive(Clone, Copy, PartialEq)]
enum Hint {
    Float,
    I64,
    Ids,
    Places,
    Tokens,
    Token,
    Strs,
    U32s,
}

fn hint(field: &str) -> Option<Hint> {
    HINTS.iter().find(|h| h.0 == field).map(|h| h.1)
}

#[derive(Debug)]
pub struct TextError(pub usize, pub String);

impl std::fmt::Display for TextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.0 + 1, self.1)
    }
}

/// True when `bytes` is an SII text file (after the `ScsC` wrapper is removed).
pub fn is_text(bytes: &[u8]) -> bool {
    let b = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    b.trim_ascii_start().starts_with(b"SiiNunit")
}

/// Reads a text save. Each unit kind gets one structure, its fields in the order of the first unit
/// of that kind; a later unit of the kind with other fields gets a structure of its own.
pub fn to_document(text: &str) -> Result<Document, TextError> {
    let mut blocks = Vec::new();
    let mut structs: HashMap<(String, Vec<String>), u32> = HashMap::new();
    let mut lines = text.lines().enumerate().peekable();
    let mut unit: Option<(usize, String, bsii::Id, Vec<(String, Value)>)> = None;
    while let Some((i, l)) = lines.next() {
        let t = l.trim();
        if t.is_empty() || t == "SiiNunit" || (unit.is_none() && (t == "{" || t == "}")) {
            continue;
        }
        let Some((_, kind, _, fields)) = unit.as_mut() else {
            let h = t.strip_suffix('{').map(str::trim).ok_or_else(|| TextError(i, format!("expected a unit header, got {t}")))?;
            let (k, id) = h.split_once(" : ").ok_or_else(|| TextError(i, "unit header without ' : '".into()))?;
            let id = parse_id(id.trim()).ok_or_else(|| TextError(i, format!("bad unit id {id}")))?;
            unit = Some((i, k.trim().to_string(), id, Vec::new()));
            continue;
        };
        if t == "}" {
            let names: Vec<String> = fields.iter().map(|f| f.0.clone()).collect();
            let next = structs.len() as u32 + 1;
            let sid = *structs.entry((kind.clone(), names.clone())).or_insert(next);
            let values: Vec<Value> = std::mem::take(fields).into_iter().map(|f| f.1).collect();
            if sid == next {
                let tys: Vec<u32> = values.iter().map(type_code).collect();
                let fields = names.into_iter().zip(&tys).map(|(name, &ty)| Field { ty, name, ordinals: vec![] }).collect();
                blocks.push(Block::Struct(Struct { id: sid, name: kind.clone(), fields }));
            }
            let (_, _, id, _) = unit.take().expect("in a unit");
            blocks.push(Block::Unit(Unit { struct_id: sid, id, values }));
            continue;
        }
        let (key, raw) = t.split_once(':').ok_or_else(|| TextError(i, format!("expected key: value, got {t}")))?;
        let (key, raw) = (key.trim(), raw.trim());
        // `key: N` then `key[0]: ..` .. `key[N-1]: ..`.
        let prefix = format!("{key}[");
        let mut items = Vec::new();
        while let Some((_, n)) = lines.peek() {
            let Some(rest) = n.trim().strip_prefix(prefix.as_str()) else { break };
            let (_, v) = rest.split_once("]:").ok_or_else(|| TextError(i, format!("bad array item {}", n.trim())))?;
            items.push(v.trim().to_string());
            lines.next();
        }
        let h = hint(key);
        let v = if !items.is_empty() {
            let count: usize = raw.parse().map_err(|_| TextError(i, format!("array {key} without a count")))?;
            if count != items.len() {
                return Err(TextError(i, format!("array {key}: count {count}, {} items", items.len())));
            }
            array(&items, h)
        } else if raw == "0" && matches!(h, Some(Hint::Ids | Hint::Places | Hint::Tokens | Hint::Strs | Hint::U32s)) {
            array(&[], h)
        } else {
            scalar(raw, h)
        };
        fields.push((key.to_string(), v));
    }
    if let Some((i, ..)) = unit {
        return Err(TextError(i, "unit not closed".into()));
    }
    Ok(Document { version: 1, blocks, trailer: vec![] })
}

fn floats(s: &str) -> Option<Vec<f32>> {
    s.split(',').map(|x| parse_float(x.trim())).collect()
}

fn plain_int(s: &str) -> bool {
    let s = s.trim();
    let d = s.strip_prefix('-').unwrap_or(s);
    !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())
}

fn scalar(s: &str, h: Option<Hint>) -> Value {
    let bits = |v: f32| v.to_bits();
    if h == Some(Hint::Token)
        && let Some(t) = bsii::token_from_str(&unquote(s)) {
            return Value::Token(t);
        }
    if s.starts_with('"') {
        return Value::Str(unquote(s));
    }
    match s {
        "true" => return Value::Bool(1),
        "false" => return Value::Bool(0),
        _ => {}
    }
    if let Some(inner) = s.strip_prefix('(') {
        if let Some((pos, rot)) = s.split_once(") (") {
            let p = floats(pos.trim_start_matches('('));
            let r = rot.strip_suffix(')').and_then(|r| r.split_once(';')).and_then(|(w, xyz)| Some((parse_float(w)?, floats(xyz)?)));
            if let (Some(p), Some((w, xyz))) = (p, r)
                && p.len() == 3 && xyz.len() == 3 {
                    return Value::Place(vec![bits(p[0]), bits(p[1]), bits(p[2]), bits(w), bits(xyz[0]), bits(xyz[1]), bits(xyz[2])]);
                }
        }
        let inner = inner.strip_suffix(')').unwrap_or(inner);
        if let Some((w, xyz)) = inner.split_once(';')
            && let (Some(w), Some(v)) = (parse_float(w), floats(xyz))
                && v.len() == 3 {
                    return Value::V4([bits(w), bits(v[0]), bits(v[1]), bits(v[2])]);
                }
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 && parts.iter().all(|p| plain_int(p))
            && let (Ok(a), Ok(b), Ok(c)) = (parts[0].parse(), parts[1].parse(), parts[2].parse()) {
                return Value::V3i([a, b, c]);
            }
        if let Some(v) = floats(inner) {
            match v.len() {
                2 => return Value::V2([bits(v[0]), bits(v[1])]),
                3 => return Value::V3([bits(v[0]), bits(v[1]), bits(v[2])]),
                _ => {}
            }
        }
        return Value::Str(s.to_string());
    }
    if s.starts_with('&')
        && let Some(f) = parse_float(s) {
            return Value::F32(bits(f));
        }
    if plain_int(s) {
        if h == Some(Hint::Float)
            && let Some(f) = parse_float(s) {
                return Value::F32(bits(f));
            }
        if let Ok(v) = s.parse::<i64>() {
            return match v {
                _ if h == Some(Hint::I64) => Value::I64(v),
                0..=0xffff_ffff => Value::U32(v as u32),
                -0x8000_0000..=-1 => Value::I32(v as i32),
                _ => Value::I64(v),
            };
        }
        if let Ok(v) = s.parse::<u64>() {
            return Value::U64(v);
        }
    }
    if (s.starts_with('-') || s.starts_with(|c: char| c.is_ascii_digit())) && s.parse::<f32>().is_ok() {
        return Value::F32(bits(s.parse::<f32>().unwrap_or_default()));
    }
    if (s == "null" || s.starts_with("_nameless.") || s.contains('.'))
        && let Some(id) = parse_id(s) {
            return Value::Id(id);
        }
    match bsii::token_from_str(s) {
        Some(t) => Value::Token(t),
        None => Value::Str(s.to_string()),
    }
}

/// One array value from its items (all one spelling, or ints mixed with floats).
fn array(raw: &[String], h: Option<Hint>) -> Value {
    use Value::*;
    // A string array keeps each item as written (unquoted): its items may look like numbers or ids.
    let strs = || StrArr(raw.iter().map(|s| if s.starts_with('"') { unquote(s) } else { s.clone() }).collect());
    let items: Vec<Value> = raw.iter().map(|s| scalar(s, h)).collect();
    let all = |f: fn(&Value) -> bool| items.iter().all(f);
    if items.is_empty() {
        return match h {
            Some(Hint::Ids) => IdArr(vec![]),
            Some(Hint::Places) => PlaceArr(vec![]),
            Some(Hint::Tokens) => TokenArr(vec![]),
            Some(Hint::Strs) => StrArr(vec![]),
            _ => U32Arr(vec![]),
        };
    }
    fn int(v: &Value) -> Option<i128> {
        match v {
        U32(x) => Some(i128::from(*x)),
        I32(x) => Some(i128::from(*x)),
        I64(x) => Some(i128::from(*x)),
        U64(x) => Some(i128::from(*x)),
        _ => None,
        }
    }
    if h == Some(Hint::Strs) || all(|v| matches!(v, Str(_))) {
        return strs();
    }
    if all(|v| matches!(v, Bool(_))) {
        return BoolArr(items.into_iter().map(|v| if let Bool(b) = v { b } else { 0 }).collect());
    }
    if all(|v| matches!(v, Id(_) | Token(_))) && items.iter().any(|v| matches!(v, Id(_))) {
        return IdArr(items.into_iter().map(|v| match v { Id(i) => i, Token(t) => bsii::Id::Named(vec![t]), _ => unreachable!() }).collect());
    }
    if all(|v| matches!(v, Token(_)) || matches!(v, Str(s) if s.is_empty())) {
        return TokenArr(items.into_iter().map(|v| if let Token(t) = v { t } else { 0 }).collect());
    }
    if all(|v| matches!(v, F32(_)) || int(v).is_some()) {
        if h == Some(Hint::Float) || items.iter().any(|v| matches!(v, F32(_))) {
            return F32Arr(items.iter().map(|v| match v { F32(b) => *b, v => (int(v).unwrap_or(0) as f32).to_bits() }).collect());
        }
        let n: Vec<i128> = items.iter().filter_map(int).collect();
        let (lo, hi) = (n.iter().copied().min().unwrap_or(0), n.iter().copied().max().unwrap_or(0));
        return if lo >= 0 && hi <= 0xffff_ffff {
            U32Arr(n.iter().map(|&x| x as u32).collect())
        } else if lo >= -0x8000_0000 && hi <= 0x7fff_ffff {
            I32Arr(n.iter().map(|&x| x as i32).collect())
        } else if lo >= 0 && hi > i128::from(i64::MAX) {
            U64Arr(n.iter().map(|&x| x as u64).collect())
        } else {
            I64Arr(n.iter().map(|&x| x as i64).collect())
        };
    }
    if all(|v| matches!(v, V3i(_))) {
        return V3iArr(items.into_iter().map(|v| if let V3i(a) = v { a } else { [0; 3] }).collect());
    }
    if all(|v| matches!(v, V3(_) | V3i(_))) {
        return V3Arr(items.into_iter().map(|v| match v { V3(a) => a, V3i(a) => a.map(|x| (x as f32).to_bits()), _ => [0; 3] }).collect());
    }
    if all(|v| matches!(v, V4(_))) {
        return V4Arr(items.into_iter().map(|v| if let V4(a) = v { a } else { [0; 4] }).collect());
    }
    if all(|v| matches!(v, Place(_))) {
        return PlaceArr(items.into_iter().map(|v| if let Place(p) = v { p } else { vec![] }).collect());
    }
    // Mixed spellings (strings that read as words, ids or numbers): a string array.
    strs()
}

/// The `BSII` type code of a value (bsii.rs `read_value`), so the structure matches its values.
fn type_code(v: &Value) -> u32 {
    use Value::*;
    match v {
        Str(_) => 0x01,
        StrArr(_) => 0x02,
        Token(_) => 0x03,
        TokenArr(_) => 0x04,
        F32(_) => 0x05,
        F32Arr(_) => 0x06,
        V2(_) => 0x07,
        V3(_) => 0x09,
        V3Arr(_) => 0x0a,
        V3i(_) => 0x11,
        V3iArr(_) => 0x12,
        V4(_) => 0x17,
        V4Arr(_) => 0x18,
        Place(_) => 0x19,
        PlaceArr(_) => 0x1a,
        I32(_) => 0x25,
        I32Arr(_) => 0x26,
        U32(_) => 0x27,
        U32Arr(_) => 0x28,
        U16(_) => 0x2b,
        U16Arr(_) => 0x2c,
        I64(_) => 0x31,
        I64Arr(_) => 0x32,
        U64(_) => 0x33,
        U64Arr(_) => 0x34,
        Bool(_) => 0x35,
        BoolArr(_) => 0x36,
        Ordinal(_) => 0x37,
        Id(_) => 0x39,
        IdArr(_) => 0x3a,
    }
}

/// One raw SII value as text spells it (no field hint): what `take.rs` converts to a field's type.
pub(crate) fn scalar_value(s: &str) -> Value {
    scalar(s, None)
}

/// A value typed from its text the way [`to_document`] types it: `items` of an array (`arr`) or the
/// single value. For a new unit in a text save whose first unit of that kind fixed another type
/// (an empty array reads as `0`, a u32).
pub(crate) fn text_value(field: &str, items: &[String], arr: bool) -> Value {
    let h = hint(field);
    if arr {
        array(items, h)
    } else {
        scalar(items.first().map_or("", String::as_str), h)
    }
}
