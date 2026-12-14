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
/// Return address a translated caller pushes before entering a translated callee (`ret` must pop it back).
pub const CALL_RETURN: u64 = 0x0000_7ffe_ffff_ffe0;
/// Stack argument slots a call can set (`stack4` to `stack15`).
pub const STACK_ARGS: usize = 12;
/// [`manifest::Arg::reg`] of the first stack argument slot (`stack4`); slot `4 + k` is `STACK_ARG0 + k`.
pub const STACK_ARG0: usize = 32;
/// `rsp` at entry: 16-byte aligned minus the pushed return address, with the caller's 32-byte home area above it.
pub const ENTRY_RSP: u64 = STACK_BASE + STACK_SIZE as u64 - 0xa8;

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
    /// The function reached a call to a stock routine the manifest lists as not translated (`extern`): that path
    /// is not modelled, so the call stops there.
    Unmodelled,
    /// The call's fixed memory (`ArenaMem`, `Call` arrays) had no room for the objects and arrays it was given.
    Full,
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
    /// Argument slots 4 to 15 (`stack4` to `stack15`), written above the return address at entry.
    pub stack: [u64; STACK_ARGS],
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
    pub fn rd8(&mut self, a: u64) -> Result<u8, Trap> {
        self.rd::<1>(a).map(|b| b[0])
    }
    pub fn rd16(&mut self, a: u64) -> Result<u16, Trap> {
        self.rd::<2>(a).map(u16::from_le_bytes)
    }
    pub fn rd64(&mut self, a: u64) -> Result<u64, Trap> {
        self.rd::<8>(a).map(u64::from_le_bytes)
    }
    /// 16-byte access without an alignment rule (`movups`).
    pub fn rd128(&mut self, a: u64) -> Result<u128, Trap> {
        self.rd::<16>(a).map(u128::from_le_bytes)
    }
    pub fn wr8(&mut self, a: u64, v: u8) -> Result<(), Trap> {
        self.wr(a, &[v])
    }
    pub fn wr16(&mut self, a: u64, v: u16) -> Result<(), Trap> {
        self.wr(a, &v.to_le_bytes())
    }
    pub fn wr128(&mut self, a: u64, v: u128) -> Result<(), Trap> {
        self.wr(a, &v.to_le_bytes())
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
    /// Single-precision sine.
    pub fn sinf(x: f32) -> f32 {
        x.sin()
    }
    /// Single-precision tangent.
    pub fn tanf(x: f32) -> f32 {
        x.tan()
    }
    /// Single-precision power `x^y` (arguments in xmm0 and xmm1): computed in double precision, rounded once.
    pub fn powf(x: f32, y: f32) -> f32 {
        (x as f64).powf(y as f64) as f32
    }
    /// Single-precision `modff`: `(fraction, integer part)`, both with the sign of `x` (a whole or infinite
    /// `x` has a signed zero fraction; NaN gives NaN twice).
    pub fn modff(x: f32) -> (f32, f32) {
        let i = x.trunc();
        let fr = if x.is_infinite() || x == i { 0.0f32.copysign(x) } else { x - i };
        (fr, i)
    }
}

/// Lane `i` of four packed `f32`.
#[inline]
pub fn lane(x: u128, i: u32) -> f32 {
    f32::from_bits((x >> (32 * i)) as u32)
}

#[inline]
fn lanes(f: impl Fn(u32) -> f32) -> u128 {
    (0..4).fold(0u128, |acc, i| acc | (f(i).to_bits() as u128) << (32 * i))
}

/// `addps`, `subps`, `mulps`: lane by lane.
#[inline]
pub fn ps_add(a: u128, b: u128) -> u128 {
    lanes(|i| lane(a, i) + lane(b, i))
}
#[inline]
pub fn ps_sub(a: u128, b: u128) -> u128 {
    lanes(|i| lane(a, i) - lane(b, i))
}
#[inline]
pub fn ps_mul(a: u128, b: u128) -> u128 {
    lanes(|i| lane(a, i) * lane(b, i))
}

/// `shufps d, s, imm`: lanes 0 and 1 from `d`, 2 and 3 from `s`, each chosen by two bits of `imm`.
#[inline]
pub fn shufps(d: u128, s: u128, imm: u64) -> u128 {
    lanes(|i| lane(if i < 2 { d } else { s }, ((imm >> (2 * i)) & 3) as u32))
}

/// `unpcklps d, s`: `[d0, s0, d1, s1]`.
#[inline]
pub fn unpcklps(d: u128, s: u128) -> u128 {
    lanes(|i| lane(if i % 2 == 0 { d } else { s }, i / 2))
}

/// `cvtdq2ps`: four `i32` to `f32` (round to nearest).
#[inline]
pub fn cvtdq2ps(s: u128) -> u128 {
    lanes(|i| ((s >> (32 * i)) as u32 as i32) as f32)
}

/// `cvtpd2ps`: two `f64` to `f32` in the low lanes (round to nearest), the high lanes zero.
#[inline]
pub fn cvtpd2ps(s: u128) -> u128 {
    let a = f64::from_bits(s as u64) as f32;
    let b = f64::from_bits((s >> 64) as u64) as f32;
    a.to_bits() as u128 | (b.to_bits() as u128) << 32
}

/// Low `f64` of an XMM value.
#[inline]
pub fn lo_f64(x: u128) -> f64 {
    f64::from_bits(x as u64)
}

/// Replace the low `f64`, keeping the upper half.
#[inline]
pub fn set_lo_f64(x: u128, v: f64) -> u128 {
    (x & !(u64::MAX as u128)) | v.to_bits() as u128
}

/// `minss a, b`: `a` when `a < b`, else `b` (so `b` when either is NaN or both are zero, as the instruction does).
#[inline]
pub fn minss(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

/// `maxss a, b`: `a` when `a > b`, else `b`.
#[inline]
pub fn maxss(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

/// `cvttss2si` to 64 bits: truncation; NaN and out-of-range give the integer-indefinite value `i64::MIN`.
#[inline]
pub fn cvtt_f32_i64(x: f32) -> u64 {
    const TWO_63: f32 = 9_223_372_036_854_775_808.0;
    if x.is_nan() || x >= TWO_63 || x < -TWO_63 { i64::MIN as u64 } else { x as i64 as u64 }
}

/// `cvttss2si` to 32 bits: truncation; NaN and out-of-range give `i32::MIN` (zero-extended into the register).
#[inline]
pub fn cvtt_f32_i32(x: f32) -> u64 {
    if x.is_nan() || x >= 2_147_483_648.0 || x < -2_147_483_648.0 { i32::MIN as u32 as u64 } else { x as i32 as u32 as u64 }
}

/// Kind of one field of an object a translated function reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A plain value.
    Scalar,
    /// A pointer to another object (index into [`Layout::nodes`]).
    Ptr(usize),
    /// A pointer to elements `stride` bytes apart; `count` is the offset of the element count when it has one.
    Array { stride: u32, count: Option<u32> },
    /// A vtable slot holding the token of a manifest callback or function ([`callback_token`], [`fn_token`]).
    Fn(u64),
}

/// One field: role from the manifest, offset and size found from the lifted code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub role: &'static str,
    pub off: u32,
    pub size: u32,
    pub kind: Kind,
}

/// One object.
#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub name: &'static str,
    pub size: u32,
    pub fields: &'static [Field],
}

/// One argument register (`reg` 0-15 general, 16 + n for `xmm<n>`); `node` for a pointer argument.
#[derive(Clone, Copy, Debug)]
pub struct Arg {
    pub role: &'static str,
    pub reg: usize,
    pub node: Option<usize>,
}

/// Where a translated function reads its arguments and the objects they point to, found from the lifted code and
/// named by the manifest's roles. Generated code carries the numbers; callers address everything by role.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub nodes: &'static [Node],
    pub args: &'static [Arg],
    /// Read-only data of the executable the code reads (address, bytes), mapped at its address for each call.
    pub data: &'static [(u64, &'static [u8])],
}

impl Layout {
    /// Node index and field of `role`.
    pub fn field(&self, role: &str) -> Option<(usize, &'static Field)> {
        self.nodes.iter().enumerate().find_map(|(i, n)| n.fields.iter().find(|f| f.role == role).map(|f| (i, f)))
    }
}

/// Base of object `i` in a [`Call`]'s memory and of array `i`.
pub const NODE_BASE: u64 = 0x0100_0000;
pub const NODE_STEP: u64 = 0x0010_0000;
/// Fixed address of the node `globals` (one 8-byte slot per mutable global of the whole manifest, so translated
/// callees read them at the same place whoever calls them).
pub const GLOBALS_ADDR: u64 = 0x00e0_0000;
/// Fixed address of the node `callbacks` (one 8-byte slot per manifest callback, holding the result its call
/// returns).
pub const CALLBACKS_ADDR: u64 = 0x00d0_0000;

/// Values a [`Call`] stores in vtable slots (`vfn` fields): a virtual call reading one runs that callback or translated
/// function (any other value stops with `Trap::Unmodelled`). Placed where no mapped object or code lies.
pub const FN_TOKEN_BASE: u64 = 0x0000_7ffd_0000_0000;

/// Token of manifest callback `i`.
pub const fn callback_token(i: usize) -> u64 {
    FN_TOKEN_BASE + i as u64
}

/// Token of manifest function `i`.
pub const fn fn_token(i: usize) -> u64 {
    FN_TOKEN_BASE + 0x1000 + i as u64
}

/// Address of node `i` of a layout: the fixed address of `globals` and `callbacks`, else by index.
pub fn node_addr(n: &Node, i: usize) -> u64 {
    match n.name {
        "globals" => GLOBALS_ADDR,
        "callbacks" => CALLBACKS_ADDR,
        _ => NODE_BASE + i as u64 * NODE_STEP,
    }
}
const ARRAY_BASE: u64 = 0x1000_0000;
const ARRAY_STEP: u64 = 0x0100_0000;


/// The byte ranges of node `n` a [`Call`] maps (offset, length; 16-byte aligned): its fields (and array counts),
/// with gaps of up to 32 bytes merged, so a large object of which the code reads a few fields stays small. A node
/// without fields maps its first 16 bytes.
pub fn node_regions(n: &Node, mut f: impl FnMut(u32, u32)) {
    let mut cur: Option<(u32, u32)> = None;
    let mut add = |a: u32, b: u32, f: &mut dyn FnMut(u32, u32)| match cur {
        Some((s, e)) if a <= e + 32 => cur = Some((s, e.max(b))),
        Some((s, e)) => {
            f(s & !15, (e + 15 & !15) - (s & !15));
            cur = Some((a, b));
        }
        None => cur = Some((a, b)),
    };
    for fl in n.fields {
        add(fl.off, fl.off + fl.size, &mut f);
        if let Kind::Array { count: Some(c), .. } = fl.kind {
            add(c, c + 8, &mut f);
        }
    }
    match cur {
        Some((s, e)) => f(s & !15, (e + 15 & !15) - (s & !15)),
        None => f(0, 16),
    }
}

/// Bytes of the arena node `n` takes (see [`node_regions`]).
pub fn node_bytes(n: &Node) -> usize {
    let mut t = 0;
    node_regions(n, |_, len| t += len as usize);
    t
}
/// Bytes and regions of an [`ArenaMem`]: enough for every layout of the shipped manifest (checked by a test in
/// `wts-translated`).
pub const ARENA_BYTES: usize = 0x3000;
pub const ARENA_REGIONS: usize = 64;

/// [`Mem`] without heap allocation (a [`Call`]'s memory, so translated functions can run inside an
/// allocation-free simulation tick): mapped regions packed into one fixed buffer. Only mapped bytes are ever
/// initialized (zeroed by [`ArenaMem::map`]), so creating one costs nothing per unused byte.
pub struct ArenaMem {
    buf: [std::mem::MaybeUninit<u8>; ARENA_BYTES],
    /// (base address, offset in `buf`, length)
    regions: [(u64, u32, u32); ARENA_REGIONS],
    n: usize,
    used: usize,
}

impl Default for ArenaMem {
    fn default() -> Self {
        ArenaMem { buf: [std::mem::MaybeUninit::uninit(); ARENA_BYTES], regions: [(0, 0, 0); ARENA_REGIONS], n: 0, used: 0 }
    }
}

impl ArenaMem {
    /// Map `size` zero bytes at `base`; `Trap::Full` when the arena has no room.
    pub fn map(&mut self, base: u64, size: usize) -> Result<(), Trap> {
        let at = self.used.next_multiple_of(16);
        if self.n >= ARENA_REGIONS || at + size > ARENA_BYTES {
            return Err(Trap::Full);
        }
        self.buf[at..at + size].fill(std::mem::MaybeUninit::new(0));
        self.regions[self.n] = (base, at as u32, size as u32);
        self.n += 1;
        self.used = at + size;
        Ok(())
    }

    /// Bytes of the arena in use.
    pub fn used(&self) -> usize {
        self.used
    }

    fn find(&mut self, addr: u64, len: usize) -> Result<&mut [u8], Trap> {
        for &(base, off, size) in &self.regions[..self.n] {
            if addr >= base && addr - base + len as u64 <= size as u64 {
                let o = off as usize + (addr - base) as usize;
                let s = &mut self.buf[o..o + len];
                // SAFETY: every byte of a mapped region was initialized by `map`, and `MaybeUninit<u8>` has the
                // layout of `u8`.
                return Ok(unsafe { &mut *(s as *mut [std::mem::MaybeUninit<u8>] as *mut [u8]) });
            }
        }
        Err(Trap::Fault { addr, len })
    }

    pub fn put(&mut self, addr: u64, data: &[u8]) -> Result<(), Trap> {
        self.find(addr, data.len())?.copy_from_slice(data);
        Ok(())
    }

    /// The mapped bytes at `addr`.
    pub fn bytes(&mut self, addr: u64, len: usize) -> Result<&mut [u8], Trap> {
        self.find(addr, len)
    }
}

impl Mem for ArenaMem {
    fn read(&mut self, addr: u64, out: &mut [u8]) -> Result<(), Trap> {
        out.copy_from_slice(self.find(addr, out.len())?);
        Ok(())
    }
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), Trap> {
        self.find(addr, data.len())?.copy_from_slice(data);
        Ok(())
    }
}

/// Arrays one [`Call`] can place.
pub const CALL_ARRAYS: usize = 16;

/// One call of a translated function, built by role: maps every object of the layout, links the pointers,
/// places arrays and values, runs, and reads results back. Allocation-free; when its fixed memory has no room
/// the building steps record it and [`Call::run`] returns `Trap::Full` without running.
pub struct Call {
    layout: Layout,
    pub mem: ArenaMem,
    pub regs: Regs,
    arrays: [(&'static str, u64, usize); CALL_ARRAYS],
    n_arrays: usize,
    full: bool,
}

impl Call {
    pub fn new(layout: Layout) -> Call {
        let mut c = Call { layout, mem: ArenaMem::default(), regs: Regs::default(), arrays: [("", 0, 0); CALL_ARRAYS], n_arrays: 0, full: false };
        for (i, n) in layout.nodes.iter().enumerate() {
            node_regions(n, |at, len| c.full |= c.mem.map(node_addr(n, i) + at as u64, len as usize).is_err());
        }
        if c.full {
            return c;
        }
        for (i, n) in layout.nodes.iter().enumerate() {
            for f in n.fields {
                if let Kind::Ptr(k) = f.kind {
                    let at = node_addr(n, i) + f.off as u64;
                    c.full |= c.mem.put(at, &node_addr(&layout.nodes[k], k).to_le_bytes()).is_err();
                }
                if let Kind::Fn(t) = f.kind {
                    c.full |= c.mem.put(node_addr(n, i) + f.off as u64, &t.to_le_bytes()).is_err();
                }
            }
        }
        for a in layout.args {
            if let Some(n) = a.node {
                let at = node_addr(&layout.nodes[n], n);
                match a.reg.checked_sub(crate::rt::STACK_ARG0) {
                    Some(k) => c.regs.stack[k] = at,
                    None => c.regs.gpr[a.reg] = at,
                }
            }
        }
        for &(at, b) in layout.data {
            c.full |= c.mem.map(at, b.len()).is_err() || c.mem.put(at, b).is_err();
        }
        c
    }

    /// Set a value argument or a scalar field (low `size` bytes of `bits`).
    pub fn set(&mut self, role: &str, bits: u64) {
        if let Some(a) = self.layout.args.iter().find(|a| a.role == role && a.node.is_none()) {
            if a.reg >= crate::rt::STACK_ARG0 {
                self.regs.stack[a.reg - crate::rt::STACK_ARG0] = bits;
            } else if a.reg >= 16 {
                self.regs.xmm[a.reg - 16] = bits as u128;
            } else {
                self.regs.gpr[a.reg] = bits;
            }
            return;
        }
        let (i, f) = self.layout.field(role).unwrap_or_else(|| panic!("no role {role}"));
        assert_eq!(f.kind, Kind::Scalar, "{role} is not a value");
        self.full |= self.mem.put(node_addr(&self.layout.nodes[i], i) + f.off as u64, &bits.to_le_bytes()[..f.size as usize]).is_err();
    }

    /// Set a field wider than 8 bytes (low `size` bytes of `bits`).
    pub fn set_wide(&mut self, role: &str, bits: u128) {
        let (i, f) = self.layout.field(role).unwrap_or_else(|| panic!("no role {role}"));
        assert_eq!(f.kind, Kind::Scalar, "{role} is not a value");
        self.full |= self.mem.put(node_addr(&self.layout.nodes[i], i) + f.off as u64, &bits.to_le_bytes()[..f.size as usize]).is_err();
    }

    /// A field's value after the call, up to 16 bytes.
    pub fn get_wide(&mut self, role: &str) -> u128 {
        let (i, f) = self.layout.field(role).unwrap_or_else(|| panic!("no role {role}"));
        let mut b = [0u8; 16];
        let _ = Mem::read(&mut self.mem, node_addr(&self.layout.nodes[i], i) + f.off as u64, &mut b[..f.size as usize]);
        u128::from_le_bytes(b)
    }

    /// Set an `f32` value argument or field.
    pub fn set_f32(&mut self, role: &str, v: f32) {
        self.set(role, v.to_bits() as u64);
    }

    /// Set the `f32` values of an indexed callback (element `k` at `4 k` of its field; extra values are ignored).
    pub fn set_f32s(&mut self, role: &str, v: &[f32]) {
        let (i, f) = self.layout.field(role).unwrap_or_else(|| panic!("no role {role}"));
        let at = node_addr(&self.layout.nodes[i], i) + f.off as u64;
        for (k, x) in v.iter().take(f.size as usize / 4).enumerate() {
            self.full |= self.mem.put(at + 4 * k as u64, &x.to_le_bytes()).is_err();
        }
    }

    /// Map an array of `n` elements (zero bytes), store its pointer and count, and return its bytes to fill
    /// (element `i` at `i * stride`). `Trap::Full` (also recorded for [`Call::run`]) when there is no room.
    pub fn array_mut(&mut self, role: &'static str, n: usize) -> Result<&mut [u8], Trap> {
        let (i, f) = self.layout.field(role).unwrap_or_else(|| panic!("no role {role}"));
        let Kind::Array { stride, count } = f.kind else { panic!("{role} is not an array") };
        let len = n * stride as usize;
        let base = ARRAY_BASE + self.n_arrays as u64 * ARRAY_STEP;
        if self.full || self.n_arrays >= CALL_ARRAYS || self.mem.map(base, len.max(1)).is_err() {
            self.full = true;
            return Err(Trap::Full);
        }
        let at = node_addr(&self.layout.nodes[i], i);
        self.mem.put(at + f.off as u64, &base.to_le_bytes())?;
        if let Some(c) = count {
            self.mem.put(at + c as u64, &(n as u64).to_le_bytes())?;
        }
        self.arrays[self.n_arrays] = (role, base, len);
        self.n_arrays += 1;
        self.mem.bytes(base, len)
    }

    /// Place an array's element bytes (whole elements of the stride) and store its pointer and count.
    pub fn set_array(&mut self, role: &'static str, bytes: &[u8]) {
        let (_, f) = self.layout.field(role).unwrap_or_else(|| panic!("no role {role}"));
        let Kind::Array { stride, .. } = f.kind else { panic!("{role} is not an array") };
        assert_eq!(bytes.len() % stride as usize, 0, "{role}: not whole elements");
        if let Ok(b) = self.array_mut(role, bytes.len() / stride as usize) {
            b.copy_from_slice(bytes);
        }
    }

    /// Run `f` (a generated function) on the built call; `Trap::Full` without running when building ran out of room.
    pub fn run(&mut self, f: impl FnOnce(&mut ArenaMem, &mut Regs) -> Result<(), Trap>) -> Result<(), Trap> {
        if self.full {
            return Err(Trap::Full);
        }
        f(&mut self.mem, &mut self.regs)
    }

    /// A scalar field's value after the call.
    pub fn get(&mut self, role: &str) -> u64 {
        let (i, f) = self.layout.field(role).unwrap_or_else(|| panic!("no role {role}"));
        let mut b = [0u8; 8];
        let _ = Mem::read(&mut self.mem, node_addr(&self.layout.nodes[i], i) + f.off as u64, &mut b[..f.size as usize]);
        u64::from_le_bytes(b)
    }

    /// An array's element bytes after the call, without copying (empty when the array was not placed).
    pub fn array_bytes(&mut self, role: &str) -> &[u8] {
        match self.arrays[..self.n_arrays].iter().find(|a| a.0 == role) {
            Some(&(_, base, n)) => self.mem.bytes(base, n).map(|b| &*b).unwrap_or(&[]),
            None => &[],
        }
    }

    /// An array's element bytes after the call.
    pub fn array(&mut self, role: &str) -> Vec<u8> {
        self.array_bytes(role).to_vec()
    }
}

/// Little-endian `f32` at byte `at` of an array's bytes.
pub fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// Store a little-endian `f32` at byte `at`.
pub fn put_f32(b: &mut [u8], at: usize, v: f32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// Element and value types the typed wrappers pass: plain numbers and fixed rows of them.
pub trait Elem: Sized + Copy {
    const SIZE: usize;
    fn put(&self, out: &mut Vec<u8>);
    fn take(b: &[u8]) -> Self;
    fn to_bits(&self) -> u64 {
        let mut v = Vec::with_capacity(8);
        self.put(&mut v);
        v.resize(8, 0);
        u64::from_le_bytes(v[..8].try_into().unwrap())
    }
    fn from_bits(b: u64) -> Self {
        Self::take(&b.to_le_bytes()[..Self::SIZE.min(8)])
    }
}

macro_rules! elem_num {
    ($($t:ty),*) => {$(
        impl Elem for $t {
            const SIZE: usize = std::mem::size_of::<$t>();
            fn put(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
            fn take(b: &[u8]) -> Self {
                <$t>::from_le_bytes(b[..Self::SIZE].try_into().unwrap())
            }
        }
    )*};
}
elem_num!(u8, u16, u32, i32, u64, f32);

impl<T: Elem, const N: usize> Elem for [T; N] {
    const SIZE: usize = T::SIZE * N;
    fn put(&self, out: &mut Vec<u8>) {
        for v in self {
            v.put(out);
        }
    }
    fn take(b: &[u8]) -> Self {
        std::array::from_fn(|i| T::take(&b[i * T::SIZE..]))
    }
}

/// Element bytes of `v` with each element padded to `stride`.
pub fn elems_to_bytes<T: Elem>(v: &[T], stride: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * stride);
    for e in v {
        let at = out.len();
        e.put(&mut out);
        out.resize(at + stride, 0);
    }
    out
}

/// Elements back from bytes written with [`elems_to_bytes`].
pub fn bytes_to_elems<T: Elem>(b: &[u8], stride: usize) -> Vec<T> {
    b.chunks_exact(stride).map(T::take).collect()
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
    fn full_call_memory_is_a_trap_not_a_panic() {
        static MANY: [Node; ARENA_REGIONS + 1] = [Node { name: "n", size: 16, fields: &[] }; ARENA_REGIONS + 1];
        let mut c = Call::new(Layout { nodes: &MANY, args: &[], data: &[] });
        assert_eq!(c.run(|_, _| Ok(())), Err(Trap::Full));
        static ARR: [Field; 1] = [Field { role: "a", off: 0, size: 8, kind: Kind::Array { stride: 4, count: Some(8) } }];
        static ONE: [Node; 1] = [Node { name: "n", size: 16, fields: &ARR }];
        let mut c = Call::new(Layout { nodes: &ONE, args: &[], data: &[] });
        assert!(c.array_mut("a", 4).is_ok());
        assert_eq!(c.array_mut("a", ARENA_BYTES).err(), Some(Trap::Full));
        assert_eq!(c.run(|_, _| Ok(())), Err(Trap::Full));
    }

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
