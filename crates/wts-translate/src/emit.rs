//! Rust emission: one function per lifted stock function, over the `rt` runtime.
//!
//! Shape: registers are local arrays (`g` general, `x` XMM) that the compiler keeps in machine registers; each
//! basic block is one arm of a `match` inside a `loop`; flags are plain local booleans written by the
//! instruction that sets them and read by the following branch (unused writes are removed by the compiler).
//! Constants the code loads RIP-relative from read-only data are read from the player's executable at
//! translation time and emitted as literals. Calls go to native routines (`rt::hle`) matched by fingerprint.

use std::collections::HashMap;
use std::fmt::Write as _;

use iced_x86::{Code, ConditionCode, Instruction, OpKind, Register};

use crate::bind::Found;
use crate::lift::{End, Lifted};
use crate::pe::Pe;

fn g(r: Register) -> Result<usize, String> {
    let f = r.full_register();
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

struct Ctx<'a> {
    pe: &'a Pe<'a>,
    hle: &'a HashMap<u64, String>,
}

impl Ctx<'_> {
    /// Address expression of the memory operand (not RIP-relative).
    fn ea(&self, ins: &Instruction) -> Result<String, String> {
        if ins.memory_base() == Register::RIP {
            return Err("RIP-relative address used as a pointer".into());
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

    /// Value expression of a memory read of `bits` (32, 64 or aligned 128), or a literal for read-only data.
    fn load(&self, ins: &Instruction, bits: u32) -> Result<String, String> {
        if ins.memory_base() == Register::RIP {
            let va = ins.ip_rel_memory_address();
            if bits == 128 && va % 16 != 0 {
                return Err("misaligned 16-byte constant".into());
            }
            let b = self.pe.const_bytes(va, bits as usize / 8)?;
            let mut v = [0u8; 16];
            v[..b.len()].copy_from_slice(b);
            let n = u128::from_le_bytes(v);
            return Ok(match bits {
                32 => format!("{:#010x}u32", n as u32),
                64 => format!("{:#018x}u64", n as u64),
                _ => format!("{n:#034x}u128"),
            });
        }
        let ea = self.ea(ins)?;
        Ok(match bits {
            32 => format!("f.rd32({ea})?"),
            64 => format!("f.rd64({ea})?"),
            _ => format!("f.rd128a({ea})?"),
        })
    }

    /// Source operand `op` as a 32-bit integer expression.
    fn src32(&self, ins: &Instruction, op: u32) -> Result<String, String> {
        match ins.op_kind(op) {
            OpKind::Register => Ok(format!("(g[{}] as u32)", g(ins.op_register(op))?)),
            OpKind::Memory => self.load(ins, 32),
            k => Err(format!("operand kind {k:?}")),
        }
    }
    fn src64(&self, ins: &Instruction, op: u32) -> Result<String, String> {
        match ins.op_kind(op) {
            OpKind::Register => Ok(format!("g[{}]", g(ins.op_register(op))?)),
            OpKind::Memory => self.load(ins, 64),
            k => Err(format!("operand kind {k:?}")),
        }
    }
    /// XMM source as 128 bits (register or aligned memory).
    fn srcx(&self, ins: &Instruction, op: u32) -> Result<String, String> {
        match ins.op_kind(op) {
            OpKind::Register => Ok(format!("x[{}]", x(ins.op_register(op))?)),
            OpKind::Memory => self.load(ins, 128),
            k => Err(format!("operand kind {k:?}")),
        }
    }
    /// XMM source, low float lane.
    fn srcf(&self, ins: &Instruction, op: u32) -> Result<String, String> {
        match ins.op_kind(op) {
            OpKind::Register => Ok(format!("lo_f32(x[{}])", x(ins.op_register(op))?)),
            OpKind::Memory => Ok(format!("f32::from_bits({})", self.load(ins, 32)?)),
            k => Err(format!("operand kind {k:?}")),
        }
    }
}

/// Flags of `a - b` at width `bits` (`cmp`, `sub`); `a`, `b`, `r` are in scope with that width.
fn sub_flags(bits: u32) -> String {
    let t = bits - 1;
    format!(
        "cf = a < b; zf = r == 0; sf = (r >> {t}) & 1 != 0; of = ((a ^ b) & (a ^ r)) >> {t} & 1 != 0; pf = parity(r as u64);"
    )
}

fn logic_flags(bits: u32) -> String {
    format!("cf = false; of = false; zf = r == 0; sf = (r >> {}) & 1 != 0; pf = parity(r as u64);", bits - 1)
}

fn cond(cc: ConditionCode) -> Result<&'static str, String> {
    Ok(match cc {
        ConditionCode::b => "cf",
        ConditionCode::ae => "!cf",
        ConditionCode::e => "zf",
        ConditionCode::be => "cf || zf",
        c => return Err(format!("condition {c:?}")),
    })
}

fn insn(c: &Ctx, ins: &Instruction, out: &mut String) -> Result<(), String> {
    use Code::*;
    let mem0 = ins.op_count() > 0 && ins.op0_kind() == OpKind::Memory;
    let s = match ins.code() {
        Mov_r64_rm64 => format!("g[{}] = {};", g(ins.op0_register())?, c.src64(ins, 1)?),
        Mov_rm64_r64 if mem0 => format!("f.wr64({}, g[{}])?;", c.ea(ins)?, g(ins.op1_register())?),
        Mov_rm64_r64 => format!("g[{}] = g[{}];", g(ins.op0_register())?, g(ins.op1_register())?),
        Mov_r32_rm32 => format!("g[{}] = {} as u64;", g(ins.op0_register())?, c.src32(ins, 1)?),
        Mov_rm32_r32 if mem0 => format!("f.wr32({}, g[{}] as u32)?;", c.ea(ins)?, g(ins.op1_register())?),
        Mov_rm32_r32 => format!("g[{}] = g[{}] as u32 as u64;", g(ins.op0_register())?, g(ins.op1_register())?),
        Push_r64 => format!("{{ let v = g[{}]; g[4] = g[4].wrapping_sub(8); f.wr64(g[4], v)?; }}", g(ins.op0_register())?),
        Pop_r64 => format!("{{ let v = f.rd64(g[4])?; g[4] = g[4].wrapping_add(8); g[{}] = v; }}", g(ins.op0_register())?),
        Sub_rm64_imm32 if !mem0 => {
            let d = g(ins.op0_register())?;
            format!("{{ let a = g[{d}]; let b = {:#x}u64; let r = a.wrapping_sub(b); g[{d}] = r; {} }}", ins.immediate(1), sub_flags(64))
        }
        Xor_r32_rm32 => {
            let d = g(ins.op0_register())?;
            format!("{{ let r = (g[{d}] as u32) ^ {}; g[{d}] = r as u64; {} }}", c.src32(ins, 1)?, logic_flags(32))
        }
        Cmp_rm32_r32 => format!("{{ let a = {}; let b = {}; let r = a.wrapping_sub(b); {} }}", c.src32(ins, 0)?, c.src32(ins, 1)?, sub_flags(32)),
        Cmp_r32_rm32 => format!("{{ let a = {}; let b = {}; let r = a.wrapping_sub(b); {} }}", c.src32(ins, 0)?, c.src32(ins, 1)?, sub_flags(32)),
        Cmp_r64_rm64 => format!("{{ let a = {}; let b = {}; let r = a.wrapping_sub(b); {} }}", c.src64(ins, 0)?, c.src64(ins, 1)?, sub_flags(64)),
        Inc_rm32 if !mem0 => {
            let d = g(ins.op0_register())?;
            format!("{{ let r = (g[{d}] as u32).wrapping_add(1); g[{d}] = r as u64; of = r == 0x8000_0000; zf = r == 0; sf = r >> 31 != 0; pf = parity(r as u64); }}")
        }
        Lea_r64_m => format!("g[{}] = {};", g(ins.op0_register())?, c.ea(ins)?),
        Movaps_xmm_xmmm128 => format!("x[{}] = {};", x(ins.op0_register())?, c.srcx(ins, 1)?),
        Movaps_xmmm128_xmm if mem0 => format!("f.wr128a({}, x[{}])?;", c.ea(ins)?, x(ins.op1_register())?),
        Movaps_xmmm128_xmm => format!("x[{}] = x[{}];", x(ins.op0_register())?, x(ins.op1_register())?),
        Movss_xmm_xmmm32 if ins.op1_kind() == OpKind::Memory => {
            format!("x[{}] = {} as u128;", x(ins.op0_register())?, c.load(ins, 32)?)
        }
        Movss_xmm_xmmm32 => {
            let (d, s) = (x(ins.op0_register())?, x(ins.op1_register())?);
            format!("x[{d}] = set_lo_f32(x[{d}], lo_f32(x[{s}]));")
        }
        Movss_xmmm32_xmm if mem0 => format!("f.wr32({}, x[{}] as u32)?;", c.ea(ins)?, x(ins.op1_register())?),
        Movss_xmmm32_xmm => {
            let (d, s) = (x(ins.op0_register())?, x(ins.op1_register())?);
            format!("x[{d}] = set_lo_f32(x[{d}], lo_f32(x[{s}]));")
        }
        Andps_xmm_xmmm128 => format!("x[{0}] &= {1};", x(ins.op0_register())?, c.srcx(ins, 1)?),
        Xorps_xmm_xmmm128 => format!("x[{0}] ^= {1};", x(ins.op0_register())?, c.srcx(ins, 1)?),
        Comiss_xmm_xmmm32 => format!(
            "{{ (zf, pf, cf) = comiss(lo_f32(x[{}]), {}); of = false; sf = false; }}",
            x(ins.op0_register())?,
            c.srcf(ins, 1)?
        ),
        Mulss_xmm_xmmm32 => {
            let d = x(ins.op0_register())?;
            format!("x[{d}] = set_lo_f32(x[{d}], lo_f32(x[{d}]) * {});", c.srcf(ins, 1)?)
        }
        Divss_xmm_xmmm32 => {
            let d = x(ins.op0_register())?;
            format!("x[{d}] = set_lo_f32(x[{d}], lo_f32(x[{d}]) / {});", c.srcf(ins, 1)?)
        }
        Call_rel32_64 => {
            let r = c.hle.get(&ins.near_branch_target()).ok_or("call to a routine the manifest does not list")?;
            format!("x[0] = set_lo_f32(x[0], hle::{r}(lo_f32(x[0])));")
        }
        Retnq => "{ let ra = f.rd64(g[4])?; g[4] = g[4].wrapping_add(8); if ra != RET_SENTINEL { return Err(Trap::BadReturn); } \
                  regs.gpr = g; regs.xmm = x; return Ok(()); }"
            .to_string(),
        Nop_rm16 | Nop_rm32 => return Ok(()),
        // Branches are emitted from the block's end.
        Jb_rel32_64 | Jae_rel32_64 | Je_rel32_64 | Jbe_rel32_64 | Jbe_rel8_64 | Jmp_rel8_64 => return Ok(()),
        other => return Err(format!("no emitter for {other:?}")),
    };
    writeln!(out, "                {s}").unwrap();
    Ok(())
}

/// Emit one translated function and its discovered layout.
pub fn function(pe: &Pe, name: &str, l: &Lifted, hle: &HashMap<u64, String>, found: &Found) -> Result<String, String> {
    let c = Ctx { pe, hle };
    let mut o = String::new();
    let up = name.to_uppercase();
    writeln!(o, "/// Field layout of `{name}`'s first argument (found from the lifted code).").unwrap();
    writeln!(o, "pub const {up}_LAYOUT: Layout = Layout {{ object_size: {}, scalars: &[", found.object_size).unwrap();
    for (role, off, size) in &found.scalars {
        writeln!(o, "    ScalarField {{ role: {role:?}, off: {off}, size: {size} }},").unwrap();
    }
    writeln!(o, "], arrays: &[").unwrap();
    for (role, p, n, stride) in &found.arrays {
        writeln!(o, "    ArrayField {{ role: {role:?}, ptr: {p}, len: {n}, stride: {stride} }},").unwrap();
    }
    writeln!(o, "] }};\n").unwrap();
    writeln!(o, "/// Translated `{name}`: Windows x64 call with `regs` as the argument and result registers.").unwrap();
    writeln!(o, "pub fn {name}<M: Mem + ?Sized>(mem: &mut M, regs: &mut Regs) -> Result<(), Trap> {{").unwrap();
    writeln!(o, "    let mut f = Frame::new(mem);").unwrap();
    writeln!(o, "    let mut g = regs.gpr;\n    let mut x = regs.xmm;").unwrap();
    writeln!(o, "    g[4] = ENTRY_RSP;\n    f.wr64(g[4], RET_SENTINEL)?;").unwrap();
    writeln!(o, "    let (mut cf, mut zf, mut sf, mut of, mut pf) = (false, false, false, false, false);").unwrap();
    writeln!(o, "    let mut blk: u32 = {};\n    loop {{\n        match blk {{", l.index_of(l.entry)).unwrap();
    for (i, blk) in l.blocks.iter().enumerate() {
        writeln!(o, "            {i} => {{").unwrap();
        match blk.end {
            End::Trap => writeln!(o, "                return Err(Trap::Assert);").unwrap(),
            _ => {
                for ins in &blk.insns {
                    insn(&c, ins, &mut o)?;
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
