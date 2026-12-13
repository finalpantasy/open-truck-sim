//! Function fingerprints: how the translator finds a function in the player's executable without this repo
//! holding any of its bytes, addresses or patterns.
//!
//! Scheme (version 1):
//! 1. Extent: the function's `[begin, end)` from the exception table (`.pdata`), so candidates are whole
//!    functions, never byte windows. Callees without their own lookup are reached through a matched caller's
//!    direct `call` and hashed over the manifest's length.
//! 2. Normalisation: decode every instruction and zero the bytes that change when code or data move but the
//!    function's behaviour does not:
//!    - RIP-relative displacements (data and constants live elsewhere in the image);
//!    - relative branch and call offsets whose target lies outside the function (callees move; branches
//!      inside the function are kept, so control flow is part of the hash);
//!    - any byte covered by a base relocation (absolute addresses patched at load).
//!      Opcodes, ModRM/SIB, registers, stack offsets, struct field displacements and immediates stay.
//! 3. Hash: XXH3-128 of the normalised bytes, written as 32 hex digits, plus the byte length.
//!
//! A match needs the same length and hash, and exactly one candidate. A new game build that recompiles the
//! function changes the hash; the translator then reports the function as missing and stops.

use crate::pe::Pe;
use iced_x86::{Decoder, DecoderOptions, Instruction};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub len: u32,
    pub hash: u128,
}

impl Fingerprint {
    pub fn hex(&self) -> String {
        format!("{:032x}", self.hash)
    }
}

/// Normalised bytes of `len` bytes of code at `rva` (see the module comment).
pub fn normalize(pe: &Pe, rva: u32, len: u32, relocs: &[u32]) -> Result<Vec<u8>, String> {
    let code = pe.slice(rva, len as usize).ok_or("function outside the file's raw data")?;
    let begin = pe.image_base + rva as u64;
    let end = begin + len as u64;
    let mut out = code.to_vec();
    let mut dec = Decoder::with_ip(64, code, begin, DecoderOptions::NONE);
    let mut ins = Instruction::default();
    while dec.can_decode() {
        dec.decode_out(&mut ins);
        let at = (ins.ip() - begin) as usize;
        let co = dec.get_constant_offsets(&ins);
        if ins.is_ip_rel_memory_operand() && co.has_displacement() {
            let o = at + co.displacement_offset();
            out[o..o + co.displacement_size()].fill(0);
        }
        let branch = ins.is_jcc_short_or_near() || ins.is_jmp_short_or_near() || ins.is_call_near();
        if branch && co.has_immediate() {
            let t = ins.near_branch_target();
            if t < begin || t >= end {
                let o = at + co.immediate_offset();
                out[o..o + co.immediate_size()].fill(0);
            }
        }
    }
    // Relocated absolute addresses: 8 bytes from each entry; an entry may start before the function.
    let lo = relocs.partition_point(|&r| r + 8 <= rva);
    for &r in &relocs[lo..] {
        if r >= rva + len {
            break;
        }
        for b in r.max(rva)..(r + 8).min(rva + len) {
            out[(b - rva) as usize] = 0;
        }
    }
    Ok(out)
}

pub fn fingerprint(pe: &Pe, rva: u32, len: u32, relocs: &[u32]) -> Result<Fingerprint, String> {
    let n = normalize(pe, rva, len, relocs)?;
    Ok(Fingerprint { len, hash: xxhash_rust::xxh3::xxh3_128(&n) })
}

/// Every exception-table function whose fingerprint equals `want`.
pub fn find(pe: &Pe, want: Fingerprint, relocs: &[u32]) -> Result<Vec<u32>, String> {
    let mut hits = Vec::new();
    for (b, e) in pe.functions()? {
        if e - b == want.len && fingerprint(pe, b, want.len, relocs)? == want {
            hits.push(b);
        }
    }
    Ok(hits)
}

/// Every leaf candidate (see [`Pe::leaf_starts`]) whose first `want.len` bytes, within its gap, match `want`.
pub fn find_leaf(pe: &Pe, want: Fingerprint, relocs: &[u32]) -> Result<Vec<u32>, String> {
    let mut hits = Vec::new();
    for (a, gap_end) in pe.leaf_starts()? {
        if a + want.len <= gap_end && fingerprint(pe, a, want.len, relocs)? == want {
            hits.push(a);
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny synthetic PE: one `.text` section holding generic encodings written for this test.
    fn image(code: &[u8], base: u64) -> Vec<u8> {
        let mut b = vec![0u8; 0x400];
        b[0..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        b[0x40..0x44].copy_from_slice(b"PE\0\0");
        let coff = 0x44;
        b[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
        b[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
        let opt = coff + 20;
        b[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        b[opt + 24..opt + 32].copy_from_slice(&base.to_le_bytes());
        b[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        let s = opt + 240;
        b[s..s + 5].copy_from_slice(b".text");
        b[s + 8..s + 12].copy_from_slice(&0x100u32.to_le_bytes());
        b[s + 12..s + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        b[s + 16..s + 20].copy_from_slice(&0x100u32.to_le_bytes());
        b[s + 20..s + 24].copy_from_slice(&0x300u32.to_le_bytes());
        b[s + 36..s + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        b[0x300..0x300 + code.len()].copy_from_slice(code);
        b
    }

    // movss xmm0,[rip+d]; call rel32 (outside); jmp rel8 (inside, to the ret); ret
    fn code(disp: i32, call: i32) -> Vec<u8> {
        let mut c = vec![0xf3, 0x0f, 0x10, 0x05];
        c.extend(disp.to_le_bytes());
        c.push(0xe8);
        c.extend(call.to_le_bytes());
        c.extend([0xeb, 0x00, 0xc3]);
        c
    }

    #[test]
    fn hash_ignores_moved_data_and_callees_but_not_code() {
        let a = image(&code(0x1234, 0x5000), 0x1_0000_0000);
        let b = image(&code(0x7777, -0x9000), 0x2_0000_0000);
        let (pa, pb) = (Pe::parse(&a).unwrap(), Pe::parse(&b).unwrap());
        let fa = fingerprint(&pa, 0x1000, 16, &[]).unwrap();
        assert_eq!(fa, fingerprint(&pb, 0x1000, 16, &[]).unwrap());
        let n = normalize(&pa, 0x1000, 16, &[]).unwrap();
        assert_eq!(&n[4..8], &[0; 4], "RIP displacement masked");
        assert_eq!(&n[9..13], &[0; 4], "outside call masked");
        assert_eq!(&n[13..15], &[0xeb, 0x00], "inside branch kept");
        let mut changed = code(0x1234, 0x5000);
        changed[2] = 0x11; // a store instead of a load
        let c = image(&changed, 0x1_0000_0000);
        assert_ne!(fa, fingerprint(&Pe::parse(&c).unwrap(), 0x1000, 16, &[]).unwrap());
    }

    #[test]
    fn relocated_bytes_are_masked() {
        let a = image(&code(1, 2), 0x1_0000_0000);
        let pa = Pe::parse(&a).unwrap();
        let n = normalize(&pa, 0x1000, 16, &[0x0ffc]).unwrap();
        assert_eq!(&n[0..4], &[0; 4]);
        assert_eq!(n[4..], normalize(&pa, 0x1000, 16, &[]).unwrap()[4..]);
    }
}
