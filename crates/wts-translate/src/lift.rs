//! x86-64 lifter: decodes one function, splits it into basic blocks, and refuses any instruction outside
//! [`SUPPORTED`]. The coverage table it returns is the proof that every executed instruction is handled.
//!
//! Blocks that end in `int3` are the function's assertion paths (an index check that reports and stops the
//! program). They are kept as blocks but not lifted: the emitted code returns `Trap::Assert` there.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{Code, ConditionCode, Decoder, DecoderOptions, FlowControl, Instruction};

use crate::pe::Pe;

/// Every instruction form the lifter and the emitter implement. Adding a function that needs another form
/// means adding it here, in `emit.rs`, and (if it moves pointers) in `bind.rs`.
pub const SUPPORTED: &[Code] = &[
    Code::Mov_r64_rm64,
    Code::Mov_rm64_r64,
    Code::Mov_r32_rm32,
    Code::Mov_rm32_r32,
    Code::Push_r64,
    Code::Pop_r64,
    Code::Sub_rm64_imm32,
    Code::Xor_r32_rm32,
    Code::Cmp_rm32_r32,
    Code::Cmp_r32_rm32,
    Code::Cmp_r64_rm64,
    Code::Inc_rm32,
    Code::Dec_rm32,
    Code::Test_rm32_imm32,
    Code::Lea_r64_m,
    Code::Jb_rel32_64,
    Code::Jae_rel32_64,
    Code::Je_rel32_64,
    Code::Jbe_rel32_64,
    Code::Jbe_rel8_64,
    Code::Jmp_rel8_64,
    Code::Movaps_xmm_xmmm128,
    Code::Movaps_xmmm128_xmm,
    Code::Movss_xmm_xmmm32,
    Code::Movss_xmmm32_xmm,
    Code::Andps_xmm_xmmm128,
    Code::Xorps_xmm_xmmm128,
    Code::Comiss_xmm_xmmm32,
    Code::Mulss_xmm_xmmm32,
    Code::Divss_xmm_xmmm32,
    Code::Call_rel32_64,
    Code::Retnq,
    Code::Nop_rm16,
    Code::Nop_rm32,
    // Second set (translate-t2): every form here has a hand-encoded test in `selftest.rs`.
    Code::Add_r64_rm64,
    Code::Add_rm64_imm8,
    Code::Add_rm64_imm32,
    Code::Sub_rm64_imm8,
    Code::Sub_r32_rm32,
    Code::And_rm32_imm8,
    Code::And_rm8_imm8,
    Code::Or_r64_rm64,
    Code::Or_rm32_r32,
    Code::Xor_r8_rm8,
    Code::Cmp_rm32_imm8,
    Code::Cmp_rm64_r64,
    Code::Cmp_rm8_r8,
    Code::Test_rm32_r32,
    Code::Test_rm8_r8,
    Code::Test_rm8_imm8,
    Code::Inc_rm64,
    Code::Lea_r32_m,
    Code::Mov_r32_imm32,
    Code::Mov_r64_imm64,
    Code::Mov_r8_imm8,
    Code::Mov_rm32_imm32,
    Code::Movzx_r32_rm8,
    Code::Movsxd_r64_rm32,
    Code::Shl_rm32_CL,
    Code::Shr_rm32_1,
    Code::Shr_rm64_1,
    Code::Cdq,
    Code::Cmovbe_r64_rm64,
    Code::Ja_rel8_64,
    Code::Jae_rel8_64,
    Code::Jb_rel8_64,
    Code::Je_rel8_64,
    Code::Jne_rel8_64,
    Code::Jle_rel8_64,
    Code::Js_rel8_64,
    Code::Jmp_rel32_64,
    Code::Addss_xmm_xmmm32,
    Code::Subss_xmm_xmmm32,
    Code::Minss_xmm_xmmm32,
    Code::Maxss_xmm_xmmm32,
    Code::Sqrtss_xmm_xmmm32,
    Code::Ucomiss_xmm_xmmm32,
    Code::Cvtsi2ss_xmm_rm64,
    Code::Cvttss2si_r64_xmmm32,
    // Third set (translate-t5).
    Code::Cmp_rm8_imm8,
    Code::Mov_rm8_imm8,
    Code::Jne_rel32_64,
    Code::Cmovae_r64_rm64,
    Code::Call_rm64,
    // Fourth set (translate-t6: anti-slip step, weather grip).
    Code::Cmova_r64_rm64,
    Code::Cmovb_r64_rm64,
    Code::Cmovne_r64_rm64,
    Code::Cmp_rm64_imm8,
    Code::Mov_rm8_r8,
    Code::Movsd_xmm_xmmm64,
    Code::Movsd_xmmm64_xmm,
    Code::Neg_rm64,
    Code::Seta_rm8,
    Code::Setb_rm8,
    Code::Sete_rm8,
    Code::Test_rm64_r64,
    Code::Shr_rm32_imm8,
    // Packed single and scalar double, word and more integer forms (translate-t6: road wetness, tire wear means).
    Code::Addps_xmm_xmmm128,
    Code::Subps_xmm_xmmm128,
    Code::Mulps_xmm_xmmm128,
    Code::Shufps_xmm_xmmm128_imm8,
    Code::Unpcklps_xmm_xmmm128,
    Code::Movhlps_xmm_xmm,
    Code::Cvtdq2ps_xmm_xmmm128,
    Code::Cvtpd2ps_xmm_xmmm128,
    Code::Cvtsi2sd_xmm_rm64,
    Code::Mulsd_xmm_xmmm64,
    Code::Movd_xmm_rm32,
    Code::Movups_xmm_xmmm128,
    Code::And_rm64_imm8,
    Code::Shr_rm64_imm8,
    Code::Shl_rm64_imm8,
    Code::Sub_r64_rm64,
    Code::Sub_rm64_r64,
    Code::Add_rm64_r64,
    Code::Mov_rm64_imm32,
    Code::Nopd,
    Code::Movzx_r32_rm16,
    Code::And_r16_rm16,
    Code::Cmp_r16_rm16,
    Code::Setne_rm8,
    Code::Jg_rel8_64,
    Code::Jge_rel32_64,
    Code::Jns_rel32_64,
];

/// Conditions the emitter evaluates from the flags.
pub const CONDITIONS: &[ConditionCode] = &[
    ConditionCode::b,
    ConditionCode::ae,
    ConditionCode::e,
    ConditionCode::ne,
    ConditionCode::be,
    ConditionCode::a,
    ConditionCode::s,
    ConditionCode::le,
    ConditionCode::g,
    ConditionCode::ge,
    ConditionCode::ns,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Fall(u64),
    Jmp(u64),
    Cond { cc: ConditionCode, taken: u64, fall: u64 },
    Ret,
    Trap,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub start: u64,
    pub insns: Vec<Instruction>,
    pub end: End,
}

#[derive(Debug)]
pub struct Lifted {
    pub entry: u64,
    /// Reachable blocks in address order.
    pub blocks: Vec<Block>,
    /// Instruction form -> count over the reachable, lifted blocks.
    pub coverage: BTreeMap<String, usize>,
    /// Reachable `int3` blocks and their instruction count (not lifted).
    pub trap_blocks: usize,
    pub trap_insns: usize,
    /// Direct call targets in lifted blocks.
    pub calls: BTreeSet<u64>,
}

impl Lifted {
    pub fn index_of(&self, start: u64) -> usize {
        self.blocks.iter().position(|b| b.start == start).expect("block start")
    }
}

/// Every reachable, non-assertion instruction form of a function and its count, with whether the lifter
/// supports it (for authoring manifest entries: `wts-translate forms`).
pub fn forms(pe: &Pe, rva: u32, len: u32) -> Result<BTreeMap<String, (usize, bool)>, String> {
    let blocks = blocks(pe, rva, len)?;
    let mut out = BTreeMap::new();
    for b in blocks.values().filter(|b| b.end != End::Trap) {
        for ins in &b.insns {
            let e = out.entry(format!("{:?}", ins.code())).or_insert((0, SUPPORTED.contains(&ins.code())));
            e.0 += 1;
        }
        if let End::Cond { cc, .. } = b.end {
            if !CONDITIONS.contains(&cc) {
                out.insert(format!("condition {cc:?}"), (1, false));
            }
        }
    }
    Ok(out)
}

fn blocks(pe: &Pe, rva: u32, len: u32) -> Result<BTreeMap<u64, Block>, String> {
    let code = pe.slice(rva, len as usize).ok_or("function outside the file")?;
    let begin = pe.image_base + rva as u64;
    let end = begin + len as u64;
    let mut dec = Decoder::with_ip(64, code, begin, DecoderOptions::NONE);
    let mut all = Vec::new();
    while dec.can_decode() {
        all.push(dec.decode());
    }
    let at: HashMap<u64, usize> = all.iter().enumerate().map(|(i, x)| (x.ip(), i)).collect();
    let inside = |t: u64| t >= begin && t < end;

    let mut leaders = BTreeSet::from([begin]);
    for ins in &all {
        match ins.flow_control() {
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                let t = ins.near_branch_target();
                if !inside(t) || !at.contains_key(&t) {
                    return Err(format!("branch at +{:#x} leaves the function (tail jumps are not supported)", ins.ip() - begin));
                }
                leaders.insert(t);
                leaders.insert(ins.next_ip());
            }
            FlowControl::Return | FlowControl::Interrupt => {
                leaders.insert(ins.next_ip());
            }
            _ => {}
        }
    }

    // Walk reachable blocks from the entry.
    let mut blocks: BTreeMap<u64, Block> = BTreeMap::new();
    let mut work = vec![begin];
    while let Some(start) = work.pop() {
        if blocks.contains_key(&start) {
            continue;
        }
        let mut i = *at.get(&start).ok_or_else(|| format!("block +{:#x} is not an instruction start", start - begin))?;
        let mut insns = Vec::new();
        let end_kind = loop {
            let ins = all.get(i).ok_or("code runs off the end of the function")?;
            if ins.code() == Code::INVALID {
                return Err(format!("undecodable byte at +{:#x}", ins.ip() - begin));
            }
            insns.push(*ins);
            let next = ins.next_ip();
            match ins.flow_control() {
                FlowControl::ConditionalBranch => {
                    break End::Cond { cc: ins.condition_code(), taken: ins.near_branch_target(), fall: next };
                }
                FlowControl::UnconditionalBranch => break End::Jmp(ins.near_branch_target()),
                FlowControl::Return => break End::Ret,
                FlowControl::Interrupt if ins.code() == Code::Int3 => break End::Trap,
                _ => {}
            }
            if leaders.contains(&next) {
                if !inside(next) {
                    return Err("code falls off the end of the function".into());
                }
                break End::Fall(next);
            }
            i += 1;
        };
        match end_kind {
            End::Fall(t) | End::Jmp(t) => work.push(t),
            End::Cond { taken, fall, .. } => {
                work.push(taken);
                work.push(fall);
            }
            End::Ret | End::Trap => {}
        }
        blocks.insert(start, Block { start, insns, end: end_kind });
    }
    Ok(blocks)
}

pub fn lift(pe: &Pe, rva: u32, len: u32) -> Result<Lifted, String> {
    let begin = pe.image_base + rva as u64;
    let blocks = blocks(pe, rva, len)?;

    let mut coverage = BTreeMap::new();
    let mut unsupported = BTreeMap::new();
    let (mut trap_blocks, mut trap_insns) = (0, 0);
    let mut calls = BTreeSet::new();
    for b in blocks.values() {
        if b.end == End::Trap {
            trap_blocks += 1;
            trap_insns += b.insns.len();
            continue;
        }
        if let End::Cond { cc, .. } = b.end {
            if !CONDITIONS.contains(&cc) {
                return Err(format!("condition {cc:?} is not implemented"));
            }
        }
        for ins in &b.insns {
            let name = format!("{:?}", ins.code());
            if SUPPORTED.contains(&ins.code()) {
                *coverage.entry(name).or_insert(0) += 1;
            } else {
                *unsupported.entry(name).or_insert(0) += 1;
            }
            if ins.code() == Code::Call_rel32_64 {
                calls.insert(ins.near_branch_target());
            }
        }
    }
    if !unsupported.is_empty() {
        return Err(format!("instructions outside the lifter's set: {unsupported:?}"));
    }
    Ok(Lifted { entry: begin, blocks: blocks.into_values().collect(), coverage, trap_blocks, trap_insns, calls })
}
