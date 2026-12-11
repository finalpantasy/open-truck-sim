//! SII text (`SiiNunit`). Emission rules match game-written text saves (`g_save_format 2`):
//! CRLF lines, `kind : id {`, one-space-indented `key: value`, arrays as `key: N` plus
//! `key[i]: v`, whole floats as C `%g` (R3) and the rest as `&` + IEEE-754 hex, placements as
//! `(x, y, z) (w; x, y, z)` with absolute f32 coordinates.
//!
//! [`TextDoc`] keeps every line of a text file so edits touch only the lines they change.

use std::fmt::Write;

use crate::bsii::{self, Document, Id, Value};

/// Float as the game writes it in text: whole values strictly within ±8000001 as C `%g`
/// (6 significant digits), everything else as `&` + IEEE-754 hex (save-format R3).
pub fn float_text(bits: u32) -> String {
    let v = f32::from_bits(bits);
    if v == v.floor() && v > -8000001.0 && v < 8000001.0 {
        c_g6(v as f64)
    } else {
        format!("&{bits:08x}")
    }
}

/// C `printf("%g")` of a whole-valued `f64` with |v| < 2^63 (6 significant digits,
/// ties round up (half away from zero, as the game's writer does, ocv-save-flt), exponent of at least two digits).
fn c_g6(v: f64) -> String {
    let neg = v.is_sign_negative();
    let n = v.abs() as u64;
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    let digits = n.to_string();
    if digits.len() <= 6 {
        out.push_str(&digits);
        return out;
    }
    let mut exp = digits.len() - 1;
    let (head, rest) = digits.split_at(6);
    let mut m: u32 = head.parse().unwrap();
    let r = rest.as_bytes();
    if r[0] >= b'5' {
        m += 1;
        if m == 1_000_000 {
            m = 100_000;
            exp += 1;
        }
    }
    let ms = m.to_string();
    let ms = ms.trim_end_matches('0');
    out.push_str(&ms[..1]);
    if ms.len() > 1 {
        out.push('.');
        out.push_str(&ms[1..]);
    }
    let _ = write!(out, "e+{exp:02}");
    out
}

pub fn quote_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\r' => o.push_str("\\r"),
            '\n' => o.push_str("\\n"),
            c if (' '..='~').contains(&c) => o.push(c),
            c if c.is_ascii() => {
                let _ = write!(o, "\\x{:02x}", c as u8);
            }
            // Game-written text escapes every non-ASCII UTF-8 byte as \xNN.
            c => {
                let mut b = [0u8; 4];
                for x in c.encode_utf8(&mut b).bytes() {
                    let _ = write!(o, "\\x{x:02x}");
                }
            }
        }
    }
    o.push('"');
    o
}

/// A string value in text: bare when it is a non-empty run of ASCII letters, digits and `_` that
/// cannot read back as a token or a number, else quoted. Game saves quote such strings in some fields
/// and not in others (`job_offer_data.company_truck: "volvo_vnr_e"`; save-delivery.md 2 params both
/// ways) and the game reads both; a text reader infers a field's type from its first value, so a bare
/// token-like string would read back as a token.
pub fn str_text(s: &str) -> String {
    let plain = !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let ambiguous = bsii::token_from_str(s).is_some() || s.bytes().next().is_some_and(|b| b.is_ascii_digit());
    if plain && !ambiguous { s.to_string() } else { quote_str(s) }
}

fn token_text(t: u64) -> String {
    let s = bsii::token_to_string(t);
    if s.is_empty() { "\"\"".into() } else { s }
}

fn tuple(parts: &[u32]) -> String {
    let p: Vec<String> = parts.iter().map(|b| float_text(*b)).collect();
    format!("({})", p.join(", "))
}

fn quat_text(a: &[u32]) -> String {
    format!("({}; {}, {}, {})", float_text(a[0]), float_text(a[1]), float_text(a[2]), float_text(a[3]))
}

fn place_text(p: &[u32]) -> String {
    let (pos, q) = bsii::placement(p);
    let f = |v: f32| float_text(v.to_bits());
    format!(
        "({}, {}, {}) ({}; {}, {}, {})",
        f(pos[0] as f32),
        f(pos[1] as f32),
        f(pos[2] as f32),
        f(q[0]),
        f(q[1]),
        f(q[2]),
        f(q[3])
    )
}

fn scalar(v: &Value, ordinals: &[(u32, String)]) -> Vec<String> {
    use Value::*;
    let one = |s: String| vec![s];
    match v {
        Str(s) => one(str_text(s)),
        Token(t) => one(token_text(*t)),
        F32(b) => one(float_text(*b)),
        V2(a) => one(tuple(a)),
        V3(a) => one(tuple(a)),
        V3i(a) => one(format!("({}, {}, {})", a[0], a[1], a[2])),
        V4(a) => one(quat_text(a)),
        Place(p) => one(place_text(p)),
        I32(x) => one(x.to_string()),
        U32(x) => one(x.to_string()),
        U16(x) => one(x.to_string()),
        I64(x) => one(x.to_string()),
        U64(x) => one(x.to_string()),
        Bool(x) => one(if *x != 0 { "true" } else { "false" }.into()),
        Ordinal(o) => one(
            ordinals.iter().find(|(k, _)| k == o).map(|(_, s)| s.clone()).unwrap_or_else(|| o.to_string()),
        ),
        Id(id) => one(id.to_string()),
        StrArr(a) => a.iter().map(|s| str_text(s)).collect(),
        TokenArr(a) => a.iter().map(|t| token_text(*t)).collect(),
        F32Arr(a) => a.iter().map(|b| float_text(*b)).collect(),
        V3Arr(a) => a.iter().map(|x| tuple(x)).collect(),
        V3iArr(a) => a.iter().map(|x| format!("({}, {}, {})", x[0], x[1], x[2])).collect(),
        V4Arr(a) => a.iter().map(|x| quat_text(x)).collect(),
        PlaceArr(a) => a.iter().map(|p| place_text(p)).collect(),
        I32Arr(a) => a.iter().map(|x| x.to_string()).collect(),
        U32Arr(a) => a.iter().map(|x| x.to_string()).collect(),
        U16Arr(a) => a.iter().map(|x| x.to_string()).collect(),
        I64Arr(a) => a.iter().map(|x| x.to_string()).collect(),
        U64Arr(a) => a.iter().map(|x| x.to_string()).collect(),
        BoolArr(a) => a.iter().map(|x| if *x != 0 { "true" } else { "false" }.into()).collect(),
        IdArr(a) => a.iter().map(|x| x.to_string()).collect(),
    }
}

fn is_array(v: &Value) -> bool {
    use Value::*;
    matches!(
        v,
        StrArr(_) | TokenArr(_) | F32Arr(_) | V3Arr(_) | V3iArr(_) | V4Arr(_) | PlaceArr(_) | I32Arr(_)
            | U32Arr(_) | U16Arr(_) | I64Arr(_) | U64Arr(_) | BoolArr(_) | IdArr(_)
    )
}

/// The whole binary document as game-style text.
/// save-format-complete S10, D1: game.sii text encoding (g_save_format 2).
pub fn to_text(doc: &Document) -> String {
    let defs = doc.def_table();
    let mut o = String::with_capacity(doc.units().count() * 256);
    o.push_str("SiiNunit\r\n{\r\n");
    for u in doc.units() {
        let def = defs.get(&u.struct_id).expect("parsed documents have every structure");
        let _ = write!(o, "{} : {} {{\r\n", def.name, u.id);
        for (f, v) in def.fields.iter().zip(&u.values) {
            let parts = scalar(v, &f.ordinals);
            if is_array(v) {
                let _ = write!(o, " {}: {}\r\n", f.name, parts.len());
                for (i, p) in parts.iter().enumerate() {
                    let _ = write!(o, " {}[{i}]: {p}\r\n", f.name);
                }
            } else {
                let _ = write!(o, " {}: {}\r\n", f.name, parts[0]);
            }
        }
        o.push_str("}\r\n\r\n");
    }
    o.push_str("}\r\n");
    o
}

/// A text SII file kept line by line.
#[derive(Debug, Clone)]
pub struct TextDoc {
    /// Every line including its terminator, so `concat()` is the input.
    pub lines: Vec<String>,
    pub units: Vec<TextUnit>,
}

#[derive(Debug, Clone)]
pub struct TextUnit {
    pub kind: String,
    pub id: String,
    /// Header line index.
    pub line: usize,
    /// (line index, key, value text) for each attribute.
    pub attrs: Vec<(usize, String, String)>,
}

impl TextDoc {
    pub fn parse(text: &str) -> Self {
        let mut lines: Vec<String> = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let end = rest.find('\n').map(|i| i + 1).unwrap_or(rest.len());
            lines.push(rest[..end].to_string());
            rest = &rest[end..];
        }
        let mut units = Vec::new();
        let mut cur: Option<TextUnit> = None;
        for (i, l) in lines.iter().enumerate() {
            let t = l.trim();
            if let Some(u) = cur.as_mut() {
                if t == "}" {
                    units.push(cur.take().unwrap());
                } else if let Some((k, v)) = t.split_once(':') {
                    u.attrs.push((i, k.trim().to_string(), v.trim().to_string()));
                }
            } else if let Some(h) = t.strip_suffix('{')
                && let Some((k, id)) = h.split_once(" : ") {
                    cur = Some(TextUnit { kind: k.trim().into(), id: id.trim().into(), line: i, attrs: vec![] });
                }
        }
        TextDoc { lines, units }
    }

    pub fn to_string(&self) -> String {
        self.lines.concat()
    }

    pub fn unit(&self, kind: &str) -> Option<&TextUnit> {
        self.units.iter().find(|u| u.kind == kind)
    }

    pub fn unit_by_id(&self, id: &str) -> Option<&TextUnit> {
        self.units.iter().find(|u| u.id == id)
    }

    /// Replaces the value of `key` in the unit at `unit` (index into `units`). Keeps indentation
    /// and line ending.
    pub fn set(&mut self, unit: usize, key: &str, value: &str) -> bool {
        let Some(a) = self.units[unit].attrs.iter_mut().find(|a| a.1 == key) else { return false };
        let line = &mut self.lines[a.0];
        let indent: String = line.chars().take_while(|c| c.is_whitespace() && *c != '\n').collect();
        let eol = if line.ends_with("\r\n") { "\r\n" } else if line.ends_with('\n') { "\n" } else { "" };
        *line = format!("{indent}{key}: {value}{eol}");
        a.2 = value.to_string();
        true
    }
}

impl TextUnit {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.1 == key).map(|a| a.2.as_str())
    }
    /// Items of an array attribute, in order.
    pub fn array(&self, key: &str) -> Vec<&str> {
        let p = format!("{key}[");
        self.attrs.iter().filter(|a| a.1.starts_with(&p)).map(|a| a.2.as_str()).collect()
    }
}

/// Parses a text float the way the game reads it (save-format 13.4): `&hex` (C `strtoul`
/// base 16, clamped to 32 bits), `$hex` (same, bytes swapped), otherwise `strtod` rounded
/// to f32 with one optional trailing `f`. An empty string reads as 0.
pub fn parse_float(s: &str) -> Option<f32> {
    let s = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    if s.is_empty() {
        return Some(0.0);
    }
    let hex_bits = |h: &str| -> Option<u32> {
        let (neg, h) = match h.as_bytes().first() {
            Some(b'-') => (true, &h[1..]),
            Some(b'+') => (false, &h[1..]),
            _ => (false, h),
        };
        let h = h.strip_prefix("0x").or_else(|| h.strip_prefix("0X")).unwrap_or(h);
        if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let mut v: u64 = 0;
        for c in h.bytes() {
            v = (v * 16 + (c as char).to_digit(16).unwrap() as u64).min(u32::MAX as u64);
        }
        let v = v as u32;
        Some(if neg { v.wrapping_neg() } else { v })
    };
    if let Some(h) = s.strip_prefix('&') {
        return hex_bits(h).map(f32::from_bits);
    }
    if let Some(h) = s.strip_prefix('$') {
        return hex_bits(h).map(|b| f32::from_bits(b.swap_bytes()));
    }
    let strtod = |t: &str| -> Option<f32> {
        let (neg, u) = match t.as_bytes().first() {
            Some(b'-') => (true, &t[1..]),
            Some(b'+') => (false, &t[1..]),
            _ => (false, t),
        };
        if let Some(h) = u.strip_prefix("0x").or_else(|| u.strip_prefix("0X")) {
            if !h.is_empty() && h.bytes().all(|c| c.is_ascii_hexdigit()) {
                let v = u64::from_str_radix(h, 16).ok()? as f64;
                return Some(if neg { -v } else { v } as f32);
            }
        }
        t.parse::<f64>().ok().map(|d| d as f32)
    };
    strtod(s).or_else(|| s.strip_suffix('f').and_then(|t| if t.is_empty() { Some(0.0) } else { strtod(t) }))
}

/// Text of an [`Id`] back to the binary form.
pub fn parse_id(s: &str) -> Option<Id> {
    if s == "null" {
        return Some(Id::Named(vec![]));
    }
    if let Some(h) = s.strip_prefix("_nameless.") {
        return u64::from_str_radix(&h.replace('.', ""), 16).ok().map(Id::Nameless);
    }
    // BSII stores the part count in one byte and 0xff marks a nameless id, so 254 parts at most.
    let parts = s.split('.').map(bsii::token_from_str).collect::<Option<Vec<_>>>()?;
    (parts.len() < 0xff).then_some(Id::Named(parts))
}
