//! Binary SII (`BSII`, versions 1-3). Layout from SII_Decrypt's "Binary SII - Format.txt" and
//! "Binary SII - Types.txt" (format notes only; this reader is written from those notes).
//!
//! The model keeps every block in file order and every value with its exact bits, so
//! [`Document::to_bytes`] gives back the input byte for byte.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a BSII file")]
    Magic,
    #[error("BSII version {0} not supported")]
    Version(u32),
    #[error("unexpected end of data at byte {0}")]
    Eof(usize),
    #[error("data block for unknown structure {0} at byte {1}")]
    NoStruct(u32, usize),
    #[error("unknown value type 0x{0:02x} in structure {1} at byte {2}")]
    Type(u32, String, usize),
    #[error("string is not UTF-8 at byte {0}")]
    Utf8(usize),
}

/// A unit name: dotted tokens, nameless (raw u64), or empty (`null`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Id {
    Named(Vec<u64>),
    Nameless(u64),
}

impl Id {
    pub fn is_null(&self) -> bool {
        matches!(self, Id::Named(p) if p.is_empty())
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Id::Named(p) if p.is_empty() => f.write_str("null"),
            Id::Named(p) => {
                for (i, t) in p.iter().enumerate() {
                    if i > 0 {
                        f.write_str(".")?;
                    }
                    f.write_str(&token_to_string(*t))?;
                }
                Ok(())
            }
            Id::Nameless(v) => f.write_str(&nameless_text(*v)),
        }
    }
}

/// `_nameless.` then the hex digits in groups of four from the right, leading zeros dropped.
pub fn nameless_text(v: u64) -> String {
    let hex = format!("{v:x}");
    let mut groups = Vec::new();
    let mut end = hex.len();
    while end > 0 {
        let start = end.saturating_sub(4);
        groups.push(&hex[start..end]);
        end = start;
    }
    groups.reverse();
    format!("_nameless.{}", groups.join("."))
}

const CHARSET: &[u8; 38] = b"\00123456789abcdefghijklmnopqrstuvwxyz_";

/// Base-38 token: the first character is the least significant digit.
pub fn token_to_string(mut v: u64) -> String {
    v &= !(1 << 63);
    let mut s = String::new();
    while v != 0 {
        s.push(CHARSET[(v % 38) as usize] as char);
        v /= 38;
    }
    s
}

pub fn token_from_str(s: &str) -> Option<u64> {
    if s.len() > 12 {
        return None;
    }
    let mut v: u64 = 0;
    for c in s.bytes().rev() {
        let i = CHARSET.iter().position(|&x| x == c && c != 0)? as u64;
        v = v * 38 + i;
    }
    Some(v)
}

/// One field of a structure definition.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub ty: u32,
    pub name: String,
    /// For type 0x37: (ordinal, text) table.
    pub ordinals: Vec<(u32, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Struct {
    pub id: u32,
    pub name: String,
    pub fields: Vec<Field>,
}

/// A field value with its exact bits.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    StrArr(Vec<String>),
    Token(u64),
    TokenArr(Vec<u64>),
    F32(u32),
    F32Arr(Vec<u32>),
    V2([u32; 2]),
    V3([u32; 3]),
    V3Arr(Vec<[u32; 3]>),
    V3i([i32; 3]),
    V3iArr(Vec<[i32; 3]>),
    V4([u32; 4]),
    V4Arr(Vec<[u32; 4]>),
    /// Placement: 7 floats in v1, 8 in v2+ (component 3 is the bias word).
    Place(Vec<u32>),
    PlaceArr(Vec<Vec<u32>>),
    I32(i32),
    I32Arr(Vec<i32>),
    U32(u32),
    U32Arr(Vec<u32>),
    U16(u16),
    U16Arr(Vec<u16>),
    I64(i64),
    I64Arr(Vec<i64>),
    U64(u64),
    U64Arr(Vec<u64>),
    Bool(u8),
    BoolArr(Vec<u8>),
    Ordinal(u32),
    Id(Id),
    IdArr(Vec<Id>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub struct_id: u32,
    pub id: Id,
    pub values: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Struct(Struct),
    Unit(Unit),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub version: u32,
    pub blocks: Vec<Block>,
    /// Bytes after the end marker, kept as is.
    pub trailer: Vec<u8>,
}

struct R<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let s = self.b.get(self.at..self.at + n).ok_or(Error::Eof(self.at))?;
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn str(&mut self) -> Result<String, Error> {
        let n = self.u32()? as usize;
        let at = self.at;
        let s = self.take(n)?;
        String::from_utf8(s.to_vec()).map_err(|_| Error::Utf8(at))
    }
    fn id(&mut self) -> Result<Id, Error> {
        let n = self.u8()?;
        if n == 0xff {
            return Ok(Id::Nameless(self.u64()?));
        }
        (0..n).map(|_| self.u64()).collect::<Result<_, _>>().map(Id::Named)
    }
    fn arr<T>(&mut self, mut f: impl FnMut(&mut Self) -> Result<T, Error>) -> Result<Vec<T>, Error> {
        let n = self.u32()? as usize;
        let mut v = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            v.push(f(self)?);
        }
        Ok(v)
    }
    fn fl<const N: usize>(&mut self) -> Result<[u32; N], Error> {
        let mut a = [0u32; N];
        for x in &mut a {
            *x = self.u32()?;
        }
        Ok(a)
    }
    fn place(&mut self, version: u32) -> Result<Vec<u32>, Error> {
        let n = if version == 1 { 7 } else { 8 };
        (0..n).map(|_| self.u32()).collect()
    }
}

fn read_value(r: &mut R, ty: u32, version: u32) -> Result<Option<Value>, Error> {
    use Value::*;
    Ok(Some(match ty {
        0x01 => Str(r.str()?),
        0x02 => StrArr(r.arr(|r| r.str())?),
        0x03 => Token(r.u64()?),
        0x04 => TokenArr(r.arr(|r| r.u64())?),
        0x05 => F32(r.u32()?),
        0x06 => F32Arr(r.arr(|r| r.u32())?),
        0x07 => V2(r.fl()?),
        0x09 => V3(r.fl()?),
        0x0a => V3Arr(r.arr(|r| r.fl())?),
        0x11 => V3i(r.fl::<3>()?.map(|x| x as i32)),
        0x12 => V3iArr(r.arr(|r| Ok(r.fl::<3>()?.map(|x| x as i32)))?),
        0x17 => V4(r.fl()?),
        0x18 => V4Arr(r.arr(|r| r.fl())?),
        0x19 => Place(r.place(version)?),
        0x1a => PlaceArr(r.arr(|r| r.place(version))?),
        0x25 => I32(r.u32()? as i32),
        0x26 => I32Arr(r.arr(|r| Ok(r.u32()? as i32))?),
        0x27 | 0x2f => U32(r.u32()?),
        0x28 => U32Arr(r.arr(|r| r.u32())?),
        0x2b => U16(r.u16()?),
        0x2c => U16Arr(r.arr(|r| r.u16())?),
        0x31 => I64(r.u64()? as i64),
        0x32 => I64Arr(r.arr(|r| Ok(r.u64()? as i64))?),
        0x33 => U64(r.u64()?),
        0x34 => U64Arr(r.arr(|r| r.u64())?),
        0x35 => Bool(r.u8()?),
        0x36 => BoolArr(r.arr(|r| r.u8())?),
        0x37 => Ordinal(r.u32()?),
        0x39 | 0x3b | 0x3d => Id(r.id()?),
        0x3a | 0x3c | 0x3e => IdArr(r.arr(|r| r.id())?),
        _ => return Ok(None),
    }))
}

impl Document {
    /// save-format-complete L4: unit loader; units in any order, every block kept.
    pub fn parse(b: &[u8]) -> Result<Self, Error> {
        if !b.starts_with(b"BSII") {
            return Err(Error::Magic);
        }
        let mut r = R { b, at: 4 };
        let version = r.u32()?;
        if !(1..=3).contains(&version) {
            return Err(Error::Version(version));
        }
        let mut blocks = Vec::new();
        // Structure id -> index into `blocks`. A map, not a table indexed by id: the id is a u32
        // from the file, and a table sized by a hostile id would need tens of gigabytes.
        let mut defs: HashMap<u32, usize> = HashMap::new();
        loop {
            let at = r.at;
            let kind = r.u32()?;
            if kind == 0 {
                if r.u8()? == 0 {
                    break;
                }
                let id = r.u32()?;
                let name = r.str()?;
                let mut fields = Vec::new();
                loop {
                    let ty = r.u32()?;
                    if ty == 0 {
                        break;
                    }
                    let fname = r.str()?;
                    let ordinals = if ty == 0x37 {
                        r.arr(|r| Ok((r.u32()?, r.str()?)))?
                    } else {
                        Vec::new()
                    };
                    fields.push(Field { ty, name: fname, ordinals });
                }
                defs.insert(id, blocks.len());
                blocks.push(Block::Struct(Struct { id, name, fields }));
            } else {
                let di = defs.get(&kind).copied().ok_or(Error::NoStruct(kind, at))?;
                let Block::Struct(def) = &blocks[di] else { unreachable!() };
                let uid = r.id()?;
                let mut values = Vec::with_capacity(def.fields.len());
                for f in &def.fields {
                    let vat = r.at;
                    match read_value(&mut r, f.ty, version)? {
                        Some(v) => values.push(v),
                        None => return Err(Error::Type(f.ty, format!("{}.{}", def.name, f.name), vat)),
                    }
                }
                blocks.push(Block::Unit(Unit { struct_id: kind, id: uid, values }));
            }
        }
        Ok(Document { version, blocks, trailer: b[r.at..].to_vec() })
    }

    pub fn structs(&self) -> impl Iterator<Item = &Struct> {
        self.blocks.iter().filter_map(|b| if let Block::Struct(s) = b { Some(s) } else { None })
    }

    pub fn units(&self) -> impl Iterator<Item = &Unit> {
        self.blocks.iter().filter_map(|b| if let Block::Unit(u) = b { Some(u) } else { None })
    }

    /// Structure definitions by id (a later definition of an id wins, as in [`Document::parse`]).
    pub fn def_table(&self) -> HashMap<u32, &Struct> {
        self.structs().map(|s| (s.id, s)).collect()
    }

    /// save-format-complete 4, S10, D1: the whole unit tree round-trips byte for byte (BSII encoding of game.sii).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Vec::with_capacity(1 << 20);
        w.extend_from_slice(b"BSII");
        put32(&mut w, self.version);
        for b in &self.blocks {
            match b {
                Block::Struct(s) => {
                    put32(&mut w, 0);
                    w.push(1);
                    put32(&mut w, s.id);
                    put_str(&mut w, &s.name);
                    for f in &s.fields {
                        put32(&mut w, f.ty);
                        put_str(&mut w, &f.name);
                        if f.ty == 0x37 {
                            put32(&mut w, f.ordinals.len() as u32);
                            for (o, t) in &f.ordinals {
                                put32(&mut w, *o);
                                put_str(&mut w, t);
                            }
                        }
                    }
                    put32(&mut w, 0);
                }
                Block::Unit(u) => {
                    put32(&mut w, u.struct_id);
                    put_id(&mut w, &u.id);
                    for v in &u.values {
                        put_value(&mut w, v);
                    }
                }
            }
        }
        put32(&mut w, 0);
        w.push(0);
        w.extend_from_slice(&self.trailer);
        w
    }
}

fn put32(w: &mut Vec<u8>, v: u32) {
    w.extend_from_slice(&v.to_le_bytes());
}
fn put64(w: &mut Vec<u8>, v: u64) {
    w.extend_from_slice(&v.to_le_bytes());
}
fn put_str(w: &mut Vec<u8>, s: &str) {
    put32(w, s.len() as u32);
    w.extend_from_slice(s.as_bytes());
}
fn put_id(w: &mut Vec<u8>, id: &Id) {
    match id {
        Id::Nameless(v) => {
            w.push(0xff);
            put64(w, *v);
        }
        Id::Named(p) => {
            w.push(p.len() as u8);
            for t in p {
                put64(w, *t);
            }
        }
    }
}
fn put_arr<T>(w: &mut Vec<u8>, a: &[T], mut f: impl FnMut(&mut Vec<u8>, &T)) {
    put32(w, a.len() as u32);
    for x in a {
        f(w, x);
    }
}
fn put_fl(w: &mut Vec<u8>, a: &[u32]) {
    for x in a {
        put32(w, *x);
    }
}

fn put_value(w: &mut Vec<u8>, v: &Value) {
    use Value::*;
    match v {
        Str(s) => put_str(w, s),
        StrArr(a) => put_arr(w, a, |w, s| put_str(w, s)),
        Token(t) | U64(t) => put64(w, *t),
        TokenArr(a) | U64Arr(a) => put_arr(w, a, |w, t| put64(w, *t)),
        F32(x) | U32(x) | Ordinal(x) => put32(w, *x),
        F32Arr(a) | U32Arr(a) => put_arr(w, a, |w, x| put32(w, *x)),
        V2(a) => put_fl(w, a),
        V3(a) => put_fl(w, a),
        V3Arr(a) => put_arr(w, a, |w, x| put_fl(w, x)),
        V3i(a) => put_fl(w, &a.map(|x| x as u32)),
        V3iArr(a) => put_arr(w, a, |w, x| put_fl(w, &x.map(|x| x as u32))),
        V4(a) => put_fl(w, a),
        V4Arr(a) => put_arr(w, a, |w, x| put_fl(w, x)),
        Place(a) => put_fl(w, a),
        PlaceArr(a) => put_arr(w, a, |w, x| put_fl(w, x)),
        I32(x) => put32(w, *x as u32),
        I32Arr(a) => put_arr(w, a, |w, x| put32(w, *x as u32)),
        U16(x) => w.extend_from_slice(&x.to_le_bytes()),
        U16Arr(a) => put_arr(w, a, |w, x| w.extend_from_slice(&x.to_le_bytes())),
        I64(x) => put64(w, *x as u64),
        I64Arr(a) => put_arr(w, a, |w, x| put64(w, *x as u64)),
        Bool(x) => w.push(*x),
        BoolArr(a) => put_arr(w, a, |w, x| w.push(*x)),
        Id(id) => put_id(w, id),
        IdArr(a) => put_arr(w, a, put_id),
    }
}

/// Decodes a v2+ placement into world position (f64) and rotation quaternion (w, x, y, z).
/// Bias rule from SII_Decrypt's type notes: the integer part of component 3 carries two
/// 12-bit offsets (minus 2048, times 512 m) added to x and z.
pub fn placement(p: &[u32]) -> ([f64; 3], [f32; 4]) {
    let f = |i: usize| f32::from_bits(p[i]);
    if p.len() == 7 {
        return ([f(0) as f64, f(1) as f64, f(2) as f64], [f(3), f(4), f(5), f(6)]);
    }
    let bias = f(3) as i32;
    let bx = (((bias & 0xfff) - 2048) << 9) as f64;
    let bz = ((((bias >> 12) & 0xfff) - 2048) << 9) as f64;
    ([f(0) as f64 + bx, f(1) as f64, f(2) as f64 + bz], [f(4), f(5), f(6), f(7)])
}

/// Inverse of [`placement`]: picks the bias so the stored floats stay small.
pub fn encode_placement(pos: [f64; 3], rot: [f32; 4]) -> Vec<u32> {
    let cell = |v: f64| ((v / 512.0).floor() as i32).clamp(-2048, 2047);
    let (cx, cz) = (cell(pos[0]), cell(pos[2]));
    let bias = ((cx + 2048) & 0xfff) | (((cz + 2048) & 0xfff) << 12);
    let x = (pos[0] - (cx as f64) * 512.0) as f32;
    let z = (pos[2] - (cz as f64) * 512.0) as f32;
    vec![
        x.to_bits(),
        (pos[1] as f32).to_bits(),
        z.to_bits(),
        (bias as f32).to_bits(),
        rot[0].to_bits(),
        rot[1].to_bits(),
        rot[2].to_bits(),
        rot[3].to_bits(),
    ]
}
