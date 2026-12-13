//! Runtime the emitted Rust runs on: a register file, a memory interface, a private stack and traps.
//!
//! This module is all a game crate needs at run time; the decoder, fingerprinting and emission live behind
//! the `translator` feature and only run at build time on the player's machine.

/// Indices into [`Regs::gpr`] (x86-64 register numbers).
pub const RAX: usize = 0;
pub const RCX: usize = 1;
pub const RDX: usize = 2;
pub const RBX: usize = 3;
pub const RSP: usize = 4;
pub const RBP: usize = 5;
pub const RSI: usize = 6;
pub const RDI: usize = 7;

/// Private stack of one translated call: placed far from any image or heap the tests map.
pub const STACK_BASE: u64 = 0x0000_7ffe_0000_0000;
pub const STACK_SIZE: usize = 0x2000;
/// Return address pushed before entry; `ret` must pop exactly this value.
pub const RET_SENTINEL: u64 = 0x0000_7ffe_ffff_fff0;
/// `rsp` at entry: 16-byte aligned minus the pushed return address, with the caller's 32-byte home area above it.
pub const ENTRY_RSP: u64 = STACK_BASE + STACK_SIZE as u64 - 0x48;

/// Why a translated call stopped early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trap {
    /// The function reached its own assertion path (an `int3` block, for example an array index check).
    Assert,
    /// A read or write outside every mapped region.
    Fault { addr: u64, len: usize },
    /// A 16-byte aligned access (`movaps`, packed operands) on an unaligned address.
    Misaligned { addr: u64 },
    /// `ret` popped something other than the entry return address.
    BadReturn,
}

/// The memory a translated function reads and writes (everything except its own stack).
pub trait Mem {
    fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), Trap>;
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), Trap>;
}

/// Argument and result registers of one call (Windows x64 convention: `rcx rdx r8 r9`, `xmm0..xmm3`, result in
/// `rax`/`xmm0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Regs {
    pub gpr: [u64; 16],
    pub xmm: [u128; 16],
}

/// The callee's view of memory: its private stack plus the caller's [`Mem`].
pub struct Frame<'a, M: Mem + ?Sized> {
    mem: &'a mut M,
    stack: [u8; STACK_SIZE],
}

impl<'a, M: Mem + ?Sized> Frame<'a, M> {
    pub fn new(mem: &'a mut M) -> Self {
        Frame { mem, stack: [0; STACK_SIZE] }
    }

    fn stack_slot(addr: u64, len: usize) -> Option<usize> {
        let off = addr.checked_sub(STACK_BASE)? as usize;
        (off.checked_add(len)? <= STACK_SIZE).then_some(off)
    }

    #[inline]
    fn rd<const N: usize>(&mut self, addr: u64) -> Result<[u8; N], Trap> {
        let mut b = [0u8; N];
        match Self::stack_slot(addr, N) {
            Some(o) => b.copy_from_slice(&self.stack[o..o + N]),
            None => self.mem.read(addr, &mut b)?,
        }
        Ok(b)
    }

    #[inline]
    fn wr(&mut self, addr: u64, b: &[u8]) -> Result<(), Trap> {
        match Self::stack_slot(addr, b.len()) {
            Some(o) => {
                self.stack[o..o + b.len()].copy_from_slice(b);
                Ok(())
            }
            None => self.mem.write(addr, b),
        }
    }

    pub fn rd32(&mut self, a: u64) -> Result<u32, Trap> {
        self.rd::<4>(a).map(u32::from_le_bytes)
    }
    pub fn rd64(&mut self, a: u64) -> Result<u64, Trap> {
        self.rd::<8>(a).map(u64::from_le_bytes)
    }
    /// 16-byte access that must be aligned (`movaps` and packed memory operands).
    pub fn rd128a(&mut self, a: u64) -> Result<u128, Trap> {
        if a % 16 != 0 {
            return Err(Trap::Misaligned { addr: a });
        }
        self.rd::<16>(a).map(u128::from_le_bytes)
    }
    pub fn wr32(&mut self, a: u64, v: u32) -> Result<(), Trap> {
        self.wr(a, &v.to_le_bytes())
    }
    pub fn wr64(&mut self, a: u64, v: u64) -> Result<(), Trap> {
        self.wr(a, &v.to_le_bytes())
    }
    pub fn wr128a(&mut self, a: u64, v: u128) -> Result<(), Trap> {
        if a % 16 != 0 {
            return Err(Trap::Misaligned { addr: a });
        }
        self.wr(a, &v.to_le_bytes())
    }
}

/// Low 32-bit float lane of an XMM value.
#[inline]
pub fn lo_f32(x: u128) -> f32 {
    f32::from_bits(x as u32)
}

/// Replace the low float lane, keep lanes 1 to 3 (scalar SSE results).
#[inline]
pub fn set_lo_f32(x: u128, v: f32) -> u128 {
    (x & !0xffff_ffffu128) | v.to_bits() as u128
}

/// x86 parity flag: set when the low byte of the result has an even number of one bits.
#[inline]
pub fn parity(r: u64) -> bool {
    (r as u8).count_ones() % 2 == 0
}

/// `comiss a, b` flags as `(zf, pf, cf)`: unordered sets all three; otherwise equal sets ZF and less sets CF.
#[inline]
pub fn comiss(a: f32, b: f32) -> (bool, bool, bool) {
    if a.is_nan() || b.is_nan() {
        (true, true, true)
    } else {
        (a == b, false, a < b)
    }
}

/// Library routines a translated function calls, run natively instead of translated (high-level emulation).
/// Each is matched by its own fingerprint and checked against the stock routine (see the crate README).
pub mod hle {
    /// Single-precision arctangent.
    pub fn atanf(x: f32) -> f32 {
        x.atan()
    }
    /// Single-precision exponential.
    pub fn expf(x: f32) -> f32 {
        x.exp()
    }
}

/// One array field of an input object: a pointer and, 8 bytes after it, its element count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArrayField {
    pub role: &'static str,
    pub ptr: u32,
    pub len: u32,
    pub stride: u32,
}

/// One plain value field of an input object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScalarField {
    pub role: &'static str,
    pub off: u32,
    pub size: u32,
}

/// Where a translated function reads its first argument's fields, found from the lifted code and named by the
/// manifest's roles. Generated code carries the numbers; callers address fields by role only.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub object_size: u32,
    pub scalars: &'static [ScalarField],
    pub arrays: &'static [ArrayField],
}

impl Layout {
    pub fn array(&self, role: &str) -> &ArrayField {
        self.arrays.iter().find(|a| a.role == role).unwrap_or_else(|| panic!("no array role {role}"))
    }
    pub fn scalar(&self, role: &str) -> &ScalarField {
        self.scalars.iter().find(|s| s.role == role).unwrap_or_else(|| panic!("no scalar role {role}"))
    }
}

/// Simple [`Mem`]: a list of mapped byte regions.
#[derive(Default)]
pub struct VecMem {
    regions: Vec<(u64, Vec<u8>)>,
}

impl VecMem {
    /// Map `size` zero bytes at `base`.
    pub fn map(&mut self, base: u64, size: usize) {
        self.regions.push((base, vec![0; size]));
    }

    fn find(&mut self, addr: u64, len: usize) -> Result<&mut [u8], Trap> {
        for (base, bytes) in &mut self.regions {
            if addr >= *base && addr - *base + len as u64 <= bytes.len() as u64 {
                let o = (addr - *base) as usize;
                return Ok(&mut bytes[o..o + len]);
            }
        }
        Err(Trap::Fault { addr, len })
    }

    pub fn put(&mut self, addr: u64, data: &[u8]) {
        self.find(addr, data.len()).expect("put outside a mapped region").copy_from_slice(data);
    }

    pub fn get<const N: usize>(&mut self, addr: u64) -> [u8; N] {
        self.find(addr, N).expect("get outside a mapped region").try_into().unwrap()
    }
}

impl Mem for VecMem {
    fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), Trap> {
        out.copy_from_slice(self.find(addr, out.len())?);
        Ok(())
    }
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), Trap> {
        self.find(addr, data.len())?.copy_from_slice(data);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comiss_flags_follow_the_sse_rule() {
        assert_eq!(comiss(1.0, 2.0), (false, false, true));
        assert_eq!(comiss(2.0, 2.0), (true, false, false));
        assert_eq!(comiss(3.0, 2.0), (false, false, false));
        assert_eq!(comiss(f32::NAN, 2.0), (true, true, true));
    }

    #[test]
    fn frame_routes_stack_and_checks_alignment() {
        let mut m = VecMem::default();
        m.map(0x1000, 0x100);
        let mut f = Frame::new(&mut m);
        f.wr64(ENTRY_RSP, RET_SENTINEL).unwrap();
        assert_eq!(f.rd64(ENTRY_RSP).unwrap(), RET_SENTINEL);
        assert_eq!(ENTRY_RSP % 16, 8);
        f.wr32(0x1010, 7).unwrap();
        assert_eq!(f.rd32(0x1010).unwrap(), 7);
        assert_eq!(f.rd128a(0x1004), Err(Trap::Misaligned { addr: 0x1004 }));
        assert_eq!(f.rd32(0x9000), Err(Trap::Fault { addr: 0x9000, len: 4 }));
    }
}
