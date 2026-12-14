//! Rust emission: one function per lifted stock function, over the `rt` runtime.
//!
//! Shape: registers are local arrays (`g` general, `x` XMM) that the compiler keeps in machine registers; each
//! basic block is one arm of a `match` inside a `loop`; flags are plain local booleans written by the
//! instruction that sets them and read by the following branch (unused writes are removed by the compiler).
//! Constants the code loads RIP-relative from read-only data are read from the player's executable at
//! translation time and emitted as literals; a load from a writable section (mutable global state) reads the
//! layout node `globals` when the manifest names that global (an input of the call), and is refused otherwise.
//! Calls go to native routines (`rt::hle`), to other translated functions (sharing the stack frame), or, for a
//! routine the manifest lists as `extern`, stop with `Trap::Unmodelled`.
//!
//! Each stock function `f` becomes `f(mem, regs)` (a fresh stack, called from Rust) and `f_in(frame, regs)` (the
//! body, entered with the return address already pushed, used by translated callers).

use std::collections::HashMap;
use std::fmt::Write as _;

use iced_x86::{Code, ConditionCode, FlowControl, Instruction, Mnemonic, OpKind, Register};

use crate::bind::{Found, FoundKind};
use crate::lift::{End, Lifted};
use crate::manifest::{ArgKind, FnEntry};
use crate::pe::Pe;

/// What a direct call reaches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Hle(String),
    Fn(String),
    Extern,
    /// A manifest callback (index): its result comes from the node `callbacks`.
    Callback(usize),
}

fn g(r: Register) -> Result<usize, String> {
    let f = r.full_register();
    if matches!(r, Register::AH | Register::BH | Register::CH | Register::DH) {
        return Err(format!("{r:?}: high byte registers are not supported"));
    }
    if f >= Register::RAX && f <= Register::R15 {
        Ok(f as usize - Register::RAX as usize)
    } else {
        Err(format!("{r:?} is not a general register"))
    }
}

fn x(r: Register) -> Result<usize, String> {
    if r >= Register::XMM0 && r <= Register::XMM15 {
        Ok(r as usize - Register::XMM0 as usize)
    } else {
        Err(format!("{r:?} is not XMM0-15"))
    }
}

fn mask(bits: u32) -> String {
    if bits == 64 { "u64::MAX".into() } else { format!("{:#x}u64", (1u64 << bits) - 1) }
}

/// Per-function inputs beyond the layout: the fixed addresses the code takes (`class` and `const` roles), the loads
/// that walk a class descriptor's parent link, and the manifest's `const` roles by address.
pub struct Extra<'a> {
    pub refs: &'a [u64],
    pub walks: &'a [u64],
    pub consts: &'a [(u64, String)],
    /// Read-only data the function maps for its call (address, bytes of the executable).
    pub data: &'a [(u64, &'a [u8])],
}

struct Ctx<'a> {
    pe: &'a Pe<'a>,
    m: &'a crate::manifest::Manifest,
    calls: &'a HashMap<u64, Target>,
    /// Mutable globals the manifest models: address -> where the call holds the value.
    globals: &'a HashMap<u64, u64>,
    found: &'a Found,
    ex: &'a Extra<'a>,
}

impl Ctx<'_> {
    /// Address expression of the memory operand (not RIP-relative).
    fn ea(&self, ins: &Instruction) -> Result<String, String> {
        if ins.memory_base() == Register::RIP {
            return Err("RIP-relative address used as a pointer".into());
        }
        if ins.segment_prefix() != Register::None || ins.memory_segment() == Register::GS || ins.memory_segment() == Register::FS {
            return Err("segment-relative memory (thread-local state) is not modelled".into());
        }
        let mut e = match ins.memory_base() {
            Register::None => "0u64".to_string(),
            b => format!("g[{}]", g(b)?),
        };
        if ins.memory_index() != Register::None {
            write!(e, ".wrapping_add(g[{}].wrapping_mul({}))", g(ins.memory_index())?, ins.memory_index_scale()).unwrap();
        }
        let d = ins.memory_displacement64();
        if d != 0 {
            write!(e, ".wrapping_add({d:#x})").unwrap();
        }
        Ok(e)
    }

    /// Value of a memory read of `bits` (8, 16, 32, 64, or 128 with `aligned`), as that width's unsigned type,
    /// or a literal for read-only data.
    fn load(&self, ins: &Instruction, bits: u32, aligned: bool) -> Result<String, String> {
        if ins.memory_base() == Register::RIP {
            let va = ins.ip_rel_memory_address();
            if let Some(&at) = self.globals.get(&va) {
                return match bits {
                    8 | 16 | 32 | 64 => Ok(format!("f.rd{bits}({at:#x})?")),
                    _ => Err("16-byte read of a mutable global".into()),
                };
            }
            if bits == 128 && aligned && va % 16 != 0 {
                return Err("misaligned 16-byte constant".into());
            }
            let b = self.pe.const_bytes(va, bits as usize / 8)?;
            let mut v = [0u8; 16];
            v[..b.len()].copy_from_slice(b);
            let n = u128::from_le_bytes(v);
            return Ok(match bits {
                8 => format!("{:#04x}u8", n as u8),
                16 => format!("{:#06x}u16", n as u16),
                32 => format!("{:#010x}u32", n as u32),
                64 => format!("{:#018x}u64", n as u64),
                _ => format!("{n:#034x}u128"),
            });
        }
        let ea = self.ea(ins)?;
        Ok(match (bits, aligned) {
            (8, _) => format!("f.rd8({ea})?"),
            (16, _) => format!("f.rd16({ea})?"),
            (32, _) => format!("f.rd32({ea})?"),
            (64, _) => format!("f.rd64({ea})?"),
            (_, true) => format!("f.rd128a({ea})?"),
            _ => format!("f.rd128({ea})?"),
        })
    }

    /// Integer operand `op` read at `bits`, as a `u64` expression (zero-extended).
    fn rd(&self, ins: &Instruction, op: u32, bits: u32) -> Result<String, String> {
        Ok(match ins.op_kind(op) {
            OpKind::Register => {
                let r = ins.op_register(op);
                let i = g(r)?;
                if bits == 64 { format!("g[{i}]") } else { format!("(g[{i}] & {})", mask(bits)) }
            }
            OpKind::Memory => format!("({} as u64)", self.load(ins, bits, false)?),
            OpKind::Immediate8
            | OpKind::Immediate16
            | OpKind::Immediate32
            | OpKind::Immediate64
            | OpKind::Immediate8to16
            | OpKind::Immediate8to32
            | OpKind::Immediate8to64
            | OpKind::Immediate32to64 => {
                let v = ins.immediate(op) & if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
                format!("{v:#x}u64")
            }
            k => return Err(format!("operand kind {k:?}")),
        })
    }

    /// Write `v` (a `u64` expression) to integer operand `op` at `bits`: 32-bit register writes clear the upper
    /// half, 8- and 16-bit writes keep the rest of the register.
    fn wr(&self, ins: &Instruction, op: u32, bits: u32, v: &str) -> Result<String, String> {
        Ok(match ins.op_kind(op) {
            OpKind::Register => {
                let i = g(ins.op_register(op))?;
                match bits {
                    64 => format!("g[{i}] = {v};"),
                    32 => format!("g[{i}] = ({v}) & 0xffff_ffff;"),
                    _ => format!("g[{i}] = (g[{i}] & !{m}) | (({v}) & {m});", m = mask(bits)),
                }
            }
            OpKind::Memory => {
                let ea = self.ea(ins)?;
                format!("f.wr{bits}({ea}, ({v}) as u{bits})?;")
            }
            k => return Err(format!("operand kind {k:?}")),
        })
    }

    /// XMM source as 128 bits (register, or memory with the alignment rule of `aligned`).
    fn srcx(&self, ins: &Instruction, op: u32, aligned: bool) -> Result<String, String> {
        match ins.op_kind(op) {
            OpKind::Register => Ok(format!("x[{}]", x(ins.op_register(op))?)),
            OpKind::Memory => self.load(ins, 128, aligned),
            k => Err(format!("operand kind {k:?}")),
        }
    }

    /// XMM source, low float lane.
    fn srcf(&self, ins: &Instruction, op: u32) -> Result<String, String> {
        match ins.op_kind(op) {
            OpKind::Register => Ok(format!("lo_f32(x[{}])", x(ins.op_register(op))?)),
            OpKind::Memory => Ok(format!("f32::from_bits({})", self.load(ins, 32, false)?)),
            k => Err(format!("operand kind {k:?}")),
        }
    }
}

/// Operand width in bits of integer operand `op`.
fn width(ins: &Instruction, op: u32) -> u32 {
    match ins.op_kind(op) {
        OpKind::Register => ins.op_register(op).size() as u32 * 8,
        OpKind::Memory => ins.memory_size().size() as u32 * 8,
        _ => 64,
    }
}

fn result_flags(bits: u32) -> String {
    format!("zf = r == 0; sf = (r >> {}) & 1 != 0; pf = parity(r);", bits - 1)
}

/// Flags of `a + b`, `a - b`, or a logic result, at width `bits`; `a`, `b`, `r` are `u64` in scope.
fn arith_flags(m: Mnemonic, bits: u32) -> String {
    let t = bits - 1;
    let base = result_flags(bits);
    match m {
        Mnemonic::Add => format!("cf = r < a; of = ((a ^ r) & (b ^ r)) >> {t} & 1 != 0; {base}"),
        Mnemonic::Sub | Mnemonic::Cmp => format!("cf = a < b; of = ((a ^ b) & (a ^ r)) >> {t} & 1 != 0; {base}"),
        _ => format!("cf = false; of = false; {base}"),
    }
}

pub fn cond(cc: ConditionCode) -> Result<&'static str, String> {
    Ok(match cc {
        ConditionCode::b => "cf",
        ConditionCode::ae => "!cf",
        ConditionCode::e => "zf",
        ConditionCode::ne => "!zf",
        ConditionCode::be => "cf || zf",
        ConditionCode::a => "!cf && !zf",
        ConditionCode::s => "sf",
        ConditionCode::ns => "!sf",
        ConditionCode::p => "pf",
        ConditionCode::np => "!pf",
        ConditionCode::l => "sf != of",
        ConditionCode::ge => "sf == of",
        ConditionCode::le => "zf || sf != of",
        ConditionCode::g => "!zf && sf == of",
        ConditionCode::o => "of",
        ConditionCode::no => "!of",
        c => return Err(format!("condition {c:?}")),
    })
}

/// Rust for one instruction (branches are emitted from the block's end).
fn insn(c: &Ctx, ins: &Instruction, out: &mut String) -> Result<(), String> {
    use Mnemonic as M;
    if matches!(ins.flow_control(), FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch) {
        return Ok(());
    }
    let mem0 = ins.op_count() > 0 && ins.op0_kind() == OpKind::Memory;
    let m = ins.mnemonic();
    let s = match m {
        M::Nop => return Ok(()),
        // ---- integer ----
        // A walk up a class descriptor's parent link: the table read from the executable.
        M::Mov if c.ex.walks.contains(&ins.ip()) => {
            let r = g(ins.op0_register())?;
            format!("g[{r}] = class_parent(g[{r}])?;")
        }
        M::Mov => {
            let w = width(ins, 0);
            c.wr(ins, 0, w, &c.rd(ins, 1, w)?)?
        }
        // A fixed address the manifest names (`class` or `const`): its value, compared or passed on.
        M::Lea if ins.memory_base() == Register::RIP => {
            let va = ins.ip_rel_memory_address();
            if !c.ex.refs.contains(&va) {
                return Err("RIP-relative address the manifest does not name (class/const/data)".into());
            }
            c.wr(ins, 0, width(ins, 0), &format!("{va:#x}u64"))?
        }
        M::Movzx => c.wr(ins, 0, width(ins, 0), &c.rd(ins, 1, width(ins, 1))?)?,
        M::Movsx | M::Movsxd => {
            let (wd, ws) = (width(ins, 0), width(ins, 1));
            c.wr(ins, 0, wd, &format!("({} as u{ws} as i{ws} as i64 as u64)", c.rd(ins, 1, ws)?))?
        }
        M::Lea => {
            let w = width(ins, 0);
            c.wr(ins, 0, w, &c.ea(ins)?)?
        }
        M::Add | M::Sub | M::And | M::Or | M::Xor | M::Cmp | M::Test => {
            let w = width(ins, 0);
            let op = match m {
                M::Add => "a.wrapping_add(b)",
                M::Sub | M::Cmp => "a.wrapping_sub(b)",
                M::And | M::Test => "a & b",
                M::Or => "a | b",
                _ => "a ^ b",
            };
            let store = if matches!(m, M::Cmp | M::Test) { String::new() } else { c.wr(ins, 0, w, "r")? };
            format!(
                "{{ let a: u64 = {}; let b: u64 = {}; let r = ({op}) & {}; {store} {} }}",
                c.rd(ins, 0, w)?,
                c.rd(ins, 1, w)?,
                mask(w),
                arith_flags(m, w)
            )
        }
        M::Inc | M::Dec => {
            let w = width(ins, 0);
            let (op, ov) = if m == M::Inc { ("wrapping_add", "r") } else { ("wrapping_sub", "a") };
            format!(
                "{{ let a: u64 = {}; let r = a.{op}(1) & {}; {} of = {ov} == {:#x}u64; {} }}",
                c.rd(ins, 0, w)?,
                mask(w),
                c.wr(ins, 0, w, "r")?,
                1u64 << (w - 1),
                result_flags(w)
            )
        }
        M::Neg => {
            let w = width(ins, 0);
            format!(
                "{{ let a: u64 = {}; let r = 0u64.wrapping_sub(a) & {}; {} cf = a != 0; of = a == {:#x}u64; {} }}",
                c.rd(ins, 0, w)?,
                mask(w),
                c.wr(ins, 0, w, "r")?,
                1u64 << (w - 1),
                result_flags(w)
            )
        }
        M::Shl | M::Shr | M::Sar => {
            let w = width(ins, 0);
            let n = match ins.op_kind(1) {
                OpKind::Register => format!("(g[1] & {})", if w == 64 { 63 } else { 31 }),
                _ => format!("{}u64", ins.immediate(1) & if w == 64 { 63 } else { 31 }),
            };
            let t = w - 1;
            let (r, cf, of) = match m {
                M::Shl => ("(a << n) & MASK", format!("(a >> ({w} - n)) & 1 != 0"), format!("((r >> {t}) & 1 != 0) != cf")),
                M::Shr => ("a >> n", "(a >> (n - 1)) & 1 != 0".to_string(), format!("(a >> {t}) & 1 != 0")),
                _ => ("(((a << (64 - W)) as i64 >> (64 - W)) >> n) as u64 & MASK", "(((a << (64 - W)) as i64 >> (64 - W)) >> (n - 1)) & 1 != 0".to_string(), "false".to_string()),
            };
            let r = r.replace("MASK", &mask(w)).replace('W', &w.to_string());
            let cf = cf.replace('W', &w.to_string());
            format!(
                "{{ let a: u64 = {}; let n: u64 = {n}; if n != 0 {{ let r = {r}; cf = {cf}; if n == 1 {{ of = {of}; }} {} {} }} }}",
                c.rd(ins, 0, w)?,
                result_flags(w),
                c.wr(ins, 0, w, "r")?,
            )
        }
        M::Cdq => "g[2] = if g[0] & 0x8000_0000 != 0 { 0xffff_ffff } else { 0 };".into(),
        M::Cqo => "g[2] = if (g[0] as i64) < 0 { u64::MAX } else { 0 };".into(),
        M::Cdqe => "g[0] = g[0] as u32 as i32 as i64 as u64;".into(),
        _ if ins.condition_code() != ConditionCode::None && format!("{m:?}").starts_with("Cmov") => {
            let w = width(ins, 0);
            let keep = if w == 32 { c.wr(ins, 0, 32, &c.rd(ins, 0, 32)?)? } else { String::new() };
            format!("if {} {{ {} }} else {{ {keep} }}", cond(ins.condition_code())?, c.wr(ins, 0, w, &c.rd(ins, 1, w)?)?)
        }
        _ if ins.condition_code() != ConditionCode::None && format!("{m:?}").starts_with("Set") => {
            c.wr(ins, 0, 8, &format!("(({}) as u64)", cond(ins.condition_code())?))?
        }
        M::Push => format!("{{ let v = {}; g[4] = g[4].wrapping_sub(8); f.wr64(g[4], v)?; }}", c.rd(ins, 0, 64)?),
        M::Pop => format!("{{ let v = f.rd64(g[4])?; g[4] = g[4].wrapping_add(8); g[{}] = v; }}", g(ins.op0_register())?),
        // ---- SSE ----
        M::Movaps | M::Movups => {
            let aligned = m == M::Movaps;
            if mem0 {
                format!("f.wr128{}({}, x[{}])?;", if aligned { "a" } else { "" }, c.ea(ins)?, x(ins.op1_register())?)
            } else {
                format!("x[{}] = {};", x(ins.op0_register())?, c.srcx(ins, 1, aligned)?)
            }
        }
        M::Movss if mem0 => format!("f.wr32({}, x[{}] as u32)?;", c.ea(ins)?, x(ins.op1_register())?),
        M::Movss if ins.op1_kind() == OpKind::Memory => format!("x[{}] = {} as u128;", x(ins.op0_register())?, c.load(ins, 32, false)?),
        M::Movss => {
            let (d, s) = (x(ins.op0_register())?, x(ins.op1_register())?);
            format!("x[{d}] = set_lo_f32(x[{d}], lo_f32(x[{s}]));")
        }
        M::Movsd if mem0 => format!("f.wr64({}, x[{}] as u64)?;", c.ea(ins)?, x(ins.op1_register())?),
        M::Movsd if ins.op1_kind() == OpKind::Memory => format!("x[{}] = {} as u128;", x(ins.op0_register())?, c.load(ins, 64, false)?),
        M::Movsd => {
            let (d, s) = (x(ins.op0_register())?, x(ins.op1_register())?);
            format!("x[{d}] = (x[{d}] & !(u64::MAX as u128)) | (x[{s}] & u64::MAX as u128);")
        }
        M::Andps | M::Orps | M::Xorps | M::Andnps => {
            let d = x(ins.op0_register())?;
            let s = c.srcx(ins, 1, true)?;
            match m {
                M::Andps => format!("x[{d}] &= {s};"),
                M::Orps => format!("x[{d}] |= {s};"),
                M::Xorps => format!("x[{d}] ^= {s};"),
                _ => format!("x[{d}] = !x[{d}] & {s};"),
            }
        }
        M::Comiss | M::Ucomiss => {
            format!("{{ (zf, pf, cf) = comiss(lo_f32(x[{}]), {}); of = false; sf = false; }}", x(ins.op0_register())?, c.srcf(ins, 1)?)
        }
        M::Addss | M::Subss | M::Mulss | M::Divss | M::Minss | M::Maxss | M::Sqrtss => {
            let d = x(ins.op0_register())?;
            let s = c.srcf(ins, 1)?;
            let v = match m {
                M::Addss => format!("lo_f32(x[{d}]) + {s}"),
                M::Subss => format!("lo_f32(x[{d}]) - {s}"),
                M::Mulss => format!("lo_f32(x[{d}]) * {s}"),
                M::Divss => format!("lo_f32(x[{d}]) / {s}"),
                M::Minss => format!("minss(lo_f32(x[{d}]), {s})"),
                M::Maxss => format!("maxss(lo_f32(x[{d}]), {s})"),
                _ => format!("{s}.sqrt()"),
            };
            format!("x[{d}] = set_lo_f32(x[{d}], {v});")
        }
        // ---- packed single and scalar double (translate-t6) ----
        M::Addps | M::Subps | M::Mulps => {
            let d = x(ins.op0_register())?;
            let op = match m {
                M::Addps => "ps_add",
                M::Subps => "ps_sub",
                _ => "ps_mul",
            };
            format!("x[{d}] = {op}(x[{d}], {});", c.srcx(ins, 1, true)?)
        }
        M::Shufps => format!("x[{d}] = shufps(x[{d}], {}, {:#x});", c.srcx(ins, 1, true)?, ins.immediate(2), d = x(ins.op0_register())?),
        M::Unpcklps => format!("x[{d}] = unpcklps(x[{d}], {});", c.srcx(ins, 1, true)?, d = x(ins.op0_register())?),
        M::Movhlps => format!("x[{d}] = (x[{d}] & !(u64::MAX as u128)) | (x[{}] >> 64);", x(ins.op1_register())?, d = x(ins.op0_register())?),
        M::Cvtdq2ps => format!("x[{}] = cvtdq2ps({});", x(ins.op0_register())?, c.srcx(ins, 1, true)?),
        M::Cvtpd2ps => format!("x[{}] = cvtpd2ps({});", x(ins.op0_register())?, c.srcx(ins, 1, true)?),
        M::Cvtsi2sd => {
            let d = x(ins.op0_register())?;
            let w = width(ins, 1);
            format!("x[{d}] = set_lo_f64(x[{d}], ({} as u{w} as i{w}) as f64);", c.rd(ins, 1, w)?)
        }
        M::Mulsd => {
            let d = x(ins.op0_register())?;
            let s = match ins.op_kind(1) {
                OpKind::Register => format!("lo_f64(x[{}])", x(ins.op1_register())?),
                _ => format!("f64::from_bits({})", c.load(ins, 64, false)?),
            };
            format!("x[{d}] = set_lo_f64(x[{d}], lo_f64(x[{d}]) * {s});")
        }
        M::Movd if ins.op0_kind() == OpKind::Register && ins.op0_register().is_xmm() => {
            format!("x[{}] = {} as u32 as u128;", x(ins.op0_register())?, c.rd(ins, 1, 32)?)
        }
        M::Cvtsi2ss => {
            let d = x(ins.op0_register())?;
            let w = width(ins, 1);
            format!("x[{d}] = set_lo_f32(x[{d}], ({} as u{w} as i{w}) as f32);", c.rd(ins, 1, w)?)
        }
        M::Cvttss2si => {
            let w = width(ins, 0);
            c.wr(ins, 0, w, &format!("cvtt_f32_i{w}({})", c.srcf(ins, 1)?))?
        }
        // ---- calls and returns ----
        M::Call if ins.code() == Code::Call_rel32_64 => match c.calls.get(&ins.near_branch_target()) {
            Some(Target::Hle(r)) if r == "modff" => "{ let (fr, i) = hle::modff(lo_f32(x[0])); f.wr32(g[2], i.to_bits())?; x[0] = fr.to_bits() as u128; }".to_string(),
            Some(Target::Hle(r)) if r == "powf" => "x[0] = set_lo_f32(x[0], hle::powf(lo_f32(x[0]), lo_f32(x[1])));".to_string(),
            Some(Target::Hle(r)) => format!("x[0] = set_lo_f32(x[0], hle::{r}(lo_f32(x[0])));"),
            Some(Target::Callback(i)) => callback_call(c, *i)?,
            Some(Target::Fn(name)) => fn_call(name),
            Some(Target::Extern) => "return Err(Trap::Unmodelled);".into(),
            None => return Err("call to a routine the manifest does not list".into()),
        },
        // A virtual call: the slot value is the token a `vfn` field placed (runs that callback or function); any other
        // value stops.
        M::Call if ins.code() == Code::Call_rm64 => {
            let mut arms = String::new();
            for i in 0..c.m.callbacks.len() {
                write!(arms, "{:#x} => {{ {} }} ", crate::rt::callback_token(i), callback_call(c, i).unwrap_or_else(|_| "return Err(Trap::Unmodelled);".into())).unwrap();
            }
            for (i, g) in c.m.functions.iter().enumerate() {
                write!(arms, "{:#x} => {} ", crate::rt::fn_token(i), fn_call(&g.name)).unwrap();
            }
            format!("match {} {{ {arms}_ => return Err(Trap::Unmodelled) }}", c.load(ins, 64, false)?)
        }
        M::Ret if ins.code() == Code::Retnq => "{ let v = f.rd64(g[4])?; g[4] = g[4].wrapping_add(8); if v != ra { return Err(Trap::BadReturn); } \
                  regs.gpr = g; regs.xmm = x; return Ok(()); }"
            .to_string(),
        _ => return Err(format!("no emitter for {:?}", ins.code())),
    };
    writeln!(out, "                {s}").unwrap();
    Ok(())
}

fn rust_reg(reg: usize) -> String {
    format!("{reg}")
}

/// Emit one translated function and its discovered layout.
pub fn function(
    pe: &Pe,
    entry: &FnEntry,
    l: &Lifted,
    calls: &HashMap<u64, Target>,
    found: &Found,
    globals: &HashMap<u64, u64>,
    m: &crate::manifest::Manifest,
    ex: &Extra,
) -> Result<String, String> {
    let c = Ctx { pe, m, calls, globals, found, ex };
    let name = &entry.name;
    let mut o = String::new();
    let up = name.to_uppercase();
    writeln!(o, "/// Layout of `{name}`'s arguments and the objects they point to (found from the lifted code).").unwrap();
    writeln!(o, "pub const {up}_LAYOUT: Layout = Layout {{ nodes: &[").unwrap();
    for n in &found.nodes {
        writeln!(o, "    Node {{ name: {:?}, size: {}, fields: &[", n.name, n.size).unwrap();
        for fl in &n.fields {
            let kind = match &fl.kind {
                FoundKind::Scalar => "Kind::Scalar".to_string(),
                FoundKind::Ptr(i) => format!("Kind::Ptr({i})"),
                FoundKind::Array { stride, count } => format!("Kind::Array {{ stride: {stride}, count: {count:?} }}"),
                FoundKind::Fn(t) => format!("Kind::Fn({:#x})", fn_target_token(m, t)?),
            };
            writeln!(o, "        Field {{ role: {:?}, off: {}, size: {}, kind: {kind} }},", fl.role, fl.off, fl.size).unwrap();
        }
        writeln!(o, "    ] }},").unwrap();
    }
    writeln!(o, "], args: &[").unwrap();
    for a in &entry.args {
        let node = match &a.kind {
            ArgKind::Ptr(n) => format!("Some({})", found.node_index(n)),
            ArgKind::Value(_) => "None".into(),
        };
        writeln!(o, "    Arg {{ role: {:?}, reg: {}, node: {node} }},", a.role, rust_reg(a.reg)).unwrap();
    }
    write!(o, "], data: &[").unwrap();
    for (va, b) in ex.data {
        write!(o, "({va:#x}, &{b:?}), ").unwrap();
    }
    writeln!(o, "] }};\n").unwrap();
    writeln!(o, "/// Translated `{name}`: Windows x64 call on a fresh stack with `regs` as the argument and result registers.").unwrap();
    writeln!(o, "pub fn {name}<M: Mem + ?Sized>(mem: &mut M, regs: &mut Regs) -> Result<(), Trap> {{").unwrap();
    writeln!(o, "    let mut f = Frame::new(mem);\n    regs.gpr[4] = ENTRY_RSP;\n    f.wr64(ENTRY_RSP, RET_SENTINEL)?;").unwrap();
    for k in 0..crate::rt::STACK_ARGS {
        if entry.args.iter().any(|a| a.reg == crate::rt::STACK_ARG0 + k) {
            writeln!(o, "    f.wr64(ENTRY_RSP + {:#x}, regs.stack[{k}])?;", 0x28 + 8 * k).unwrap();
        }
    }
    writeln!(o, "    {name}_in(&mut f, regs)\n}}\n").unwrap();
    writeln!(o, "/// Body of `{name}`, entered with its return address pushed (calls between translated functions).").unwrap();
    writeln!(o, "pub fn {name}_in<M: Mem + ?Sized>(f: &mut Frame<'_, M>, regs: &mut Regs) -> Result<(), Trap> {{").unwrap();
    writeln!(o, "    let ra = f.rd64(regs.gpr[4])?;").unwrap();
    writeln!(o, "    let mut g = regs.gpr;\n    let mut x = regs.xmm;").unwrap();
    writeln!(o, "    let (mut cf, mut zf, mut sf, mut of, mut pf) = (false, false, false, false, false);").unwrap();
    writeln!(o, "    let mut blk: u32 = {};\n    loop {{\n        match blk {{", l.index_of(l.entry)).unwrap();
    for (i, blk) in l.blocks.iter().enumerate() {
        writeln!(o, "            {i} => {{").unwrap();
        match blk.end {
            End::Trap => writeln!(o, "                return Err(Trap::Assert);").unwrap(),
            _ => {
                for ins in &blk.insns {
                    insn(&c, ins, &mut o).map_err(|e| format!("{name} at +{:#x}: {e}", ins.ip() - l.entry))?;
                }
                match blk.end {
                    End::Fall(t) | End::Jmp(t) => writeln!(o, "                blk = {};", l.index_of(t)).unwrap(),
                    End::Cond { cc, taken, fall } => writeln!(
                        o,
                        "                blk = if {} {{ {} }} else {{ {} }};",
                        cond(cc)?,
                        l.index_of(taken),
                        l.index_of(fall)
                    )
                    .unwrap(),
                    End::Ret => writeln!(o, "                unreachable!();").unwrap(),
                    End::Trap => unreachable!(),
                }
            }
        }
        writeln!(o, "            }}").unwrap();
    }
    writeln!(o, "            _ => unreachable!(),\n        }}\n    }}\n}}\n").unwrap();
    Ok(o)
}

/// A call to manifest callback `i`: its result from the node `callbacks` (nothing without a result).
fn callback_call(c: &Ctx, i: usize) -> Result<String, String> {
    let m = c.m;
    let cb = &m.callbacks[i];
    let (slots, first) = m.callback_slots();
    let at = crate::rt::CALLBACKS_ADDR + first[i] as u64;
    // Keyed by the `const` address in rcx: that role's slot; any other address stops.
    if cb.key.is_some() {
        let (reg, ty) = cb.ret.as_ref().unwrap();
        let z = crate::manifest::type_size(ty).unwrap() * 8;
        let mut arms = String::new();
        for (va, role) in c.ex.consts {
            let off = slots.iter().find(|s| &s.0 == role).map(|s| s.1).ok_or("const slot")?;
            let slot = crate::rt::CALLBACKS_ADDR + off as u64;
            let set = if *reg == 0 { format!("g[0] = f.rd{z}({slot:#x})? as u64;") } else { format!("x[0] = f.rd{z}({slot:#x})? as u128;") };
            write!(arms, "{va:#x} => {{ {set} }} ").unwrap();
        }
        return Ok(format!("match g[1] {{ {arms}_ => return Err(Trap::Unmodelled) }}"));
    }
    if let Some(node) = &cb.ret_ptr {
        let n = c.found.nodes.iter().position(|x| &x.name == node).ok_or_else(|| format!("callback {} returns {node}, not an object of this function", cb.name))?;
        let addr = crate::rt::NODE_BASE + n as u64 * crate::rt::NODE_STEP;
        return Ok(format!("g[0] = if f.rd64({at:#x})? != 0 {{ {addr:#x} }} else {{ 0 }};"));
    }
    if cb.class {
        return Ok(format!("g[0] = class_addr(f.rd64({at:#x})?)?;"));
    }
    if cb.index {
        let (reg, ty) = cb.ret.as_ref().unwrap();
        let z = crate::manifest::type_size(ty).unwrap();
        let set = if *reg == 0 { format!("g[0] = f.rd{}(a)? as u64;", z * 8) } else { format!("x[0] = f.rd{}(a)? as u128;", z * 8) };
        return Ok(format!("{{ if g[2] >= {} {{ return Err(Trap::Unmodelled); }} let a = {at:#x}u64 + g[2] * {z}; {set} }}", crate::manifest::INDEXED));
    }
    if let Some((reg, elem)) = &cb.out {
        let n = crate::manifest::elem_size(elem).unwrap() / 4;
        let mut s = String::from("{ ");
        for k in 0..n as u64 {
            write!(s, "let v = f.rd32({:#x})?; f.wr32(g[{reg}].wrapping_add({}), v)?; ", at + 4 * k, 4 * k).unwrap();
        }
        s.push('}');
        return Ok(s);
    }
    Ok(match cb.ret.as_ref().map(|r| (r.0, crate::manifest::type_size(&r.1).unwrap())) {
        None => String::new(),
        Some((0, z)) => format!("g[0] = f.rd{}({at:#x})? as u64;", z * 8),
        Some((_, z)) => format!("x[0] = f.rd{}({at:#x})? as u128;", z * 8),
    })
}

/// A call into translated function `name` (its return address pushed on the shared stack).
fn fn_call(name: &str) -> String {
    format!(
        "{{ g[4] = g[4].wrapping_sub(8); f.wr64(g[4], CALL_RETURN)?; let mut r = Regs {{ gpr: g, xmm: x, stack: [0; STACK_ARGS] }}; {name}_in(f, &mut r)?; g = r.gpr; x = r.xmm; }}"
    )
}

/// The token a `vfn` field naming `target` holds (see `rt::callback_token`, `rt::fn_token`).
fn fn_target_token(m: &crate::manifest::Manifest, target: &str) -> Result<u64, String> {
    if let Some(i) = m.callbacks.iter().position(|c| c.name == target) {
        return Ok(crate::rt::callback_token(i));
    }
    m.functions.iter().position(|f| f.name == target).map(crate::rt::fn_token).ok_or_else(|| format!("vfn target {target} is not in the manifest"))
}
