//! The fingerprint manifest: which stock functions to translate, how to recognise them, and what their
//! input fields mean. It holds lengths, hashes and role names only (see `fingerprint.rs` for the scheme).
//!
//! ```text
//! fn <name> len=<bytes> hash=<32 hex>      a function to translate
//!   scalar <role> <u32|i32|f32|u64>          fields of the first argument, in the order the code first
//!   array <role> <elem> <stride>             touches them (checked against the lifted code)
//! hle <routine> len=<bytes> hash=<32 hex>  a library routine run natively (see `rt::hle`)
//! ```

use crate::fingerprint::Fingerprint;

/// Manifest for American Truck Simulator (the build the pilot was read from; a build that recompiles a
/// listed function reports it missing).
pub const ATS: &str = include_str!("../manifest/ats.txt");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scalar {
    pub role: String,
    pub ty: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Array {
    pub role: String,
    pub elem: String,
    pub stride: u32,
}

#[derive(Clone, Debug, Default)]
pub struct FnEntry {
    pub name: String,
    pub fp: Option<Fingerprint>,
    pub scalars: Vec<Scalar>,
    pub arrays: Vec<Array>,
}

#[derive(Clone, Debug)]
pub struct HleEntry {
    pub routine: String,
    pub fp: Fingerprint,
}

#[derive(Clone, Debug, Default)]
pub struct Manifest {
    pub functions: Vec<FnEntry>,
    pub hle: Vec<HleEntry>,
}

pub const HLE_ROUTINES: &[&str] = &["atanf", "expf"];

pub fn type_size(ty: &str) -> Option<u32> {
    match ty {
        "u32" | "i32" | "f32" => Some(4),
        "u64" => Some(8),
        _ => None,
    }
}

fn fp(words: &[&str], line: usize) -> Result<Fingerprint, String> {
    let mut len = None;
    let mut hash = None;
    for w in words {
        if let Some(v) = w.strip_prefix("len=") {
            len = v.parse::<u32>().ok();
        } else if let Some(v) = w.strip_prefix("hash=") {
            hash = (v.len() == 32).then(|| u128::from_str_radix(v, 16).ok()).flatten();
        }
    }
    match (len, hash) {
        (Some(len), Some(hash)) => Ok(Fingerprint { len, hash }),
        _ => Err(format!("manifest line {line}: needs len=<bytes> hash=<32 hex>")),
    }
}

pub fn parse(text: &str) -> Result<Manifest, String> {
    let mut m = Manifest::default();
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        match w[0] {
            "fn" if w.len() >= 2 => {
                let fp = if w.len() > 2 { Some(fp(&w[2..], n)?) } else { None };
                m.functions.push(FnEntry { name: w[1].to_string(), fp, ..Default::default() });
            }
            "hle" if w.len() >= 4 => {
                if !HLE_ROUTINES.contains(&w[1]) {
                    return Err(format!("manifest line {n}: no native routine {}", w[1]));
                }
                m.hle.push(HleEntry { routine: w[1].to_string(), fp: fp(&w[2..], n)? });
            }
            "scalar" if w.len() == 3 => {
                type_size(w[2]).ok_or_else(|| format!("manifest line {n}: unknown type {}", w[2]))?;
                let f = m.functions.last_mut().ok_or_else(|| format!("manifest line {n}: field before fn"))?;
                f.scalars.push(Scalar { role: w[1].into(), ty: w[2].into() });
            }
            "array" if w.len() == 4 => {
                let stride = w[3].parse().map_err(|_| format!("manifest line {n}: bad stride"))?;
                let f = m.functions.last_mut().ok_or_else(|| format!("manifest line {n}: field before fn"))?;
                f.arrays.push(Array { role: w[1].into(), elem: w[2].into(), stride });
            }
            _ => return Err(format!("manifest line {n}: cannot read `{line}`")),
        }
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    #[test]
    fn shipped_manifest_parses() {
        let m = super::parse(super::ATS).unwrap();
        assert!(!m.functions.is_empty());
        assert!(m.functions.iter().all(|f| f.fp.is_some()));
    }
}
