//! Layout discovery: which fields of its first argument a lifted function reads, found by tracking pointers
//! through the lifted code, then named with the manifest's roles. This keeps field offsets out of the repo: they
//! are found on the player's machine and only appear in generated code.
//!
//! Tracked values: `Arg(k)` = first argument + k; `Ptr(p)` = the 64-bit value loaded from first argument + p.
//! An access `[Arg(k) + d]` is a field at k + d; `[Ptr(p) + i * s + d]` is an element of the array whose
//! pointer is at p. An array is accepted only with its element count at p + 8 (compared against the index), the
//! shape of a bounds-checked dynamic array.

use std::collections::{BTreeMap, HashMap};

use iced_x86::{Code, Instruction, OpKind, Register};

use crate::lift::{End, Lifted};
use crate::manifest::{type_size, FnEntry};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sym {
    Arg(i64),
    Ptr(i64),
    Unk,
}

type State = [Sym; 16];

fn gpr(r: Register) -> Option<usize> {
    let f = r.full_register();
    (f >= Register::RAX && f <= Register::R15).then(|| f as usize - Register::RAX as usize)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub object_size: u32,
    /// (role, offset, size)
    pub scalars: Vec<(String, u32, u32)>,
    /// (role, pointer offset, count offset, stride)
    pub arrays: Vec<(String, u32, u32, u32)>,
}

#[derive(Default)]
struct Seen {
    /// field offset -> (first ip, sizes)
    fields: BTreeMap<i64, (u64, Vec<u32>)>,
    /// pointer field -> (first ip, scales, max element end)
    elems: BTreeMap<i64, (u64, Vec<u32>, i64)>,
}

fn transfer(ins: &Instruction, s: &mut State) {
    let mem_base = |s: &State| gpr(ins.memory_base()).map(|b| s[b]).unwrap_or(Sym::Unk);
    let disp = ins.memory_displacement64() as i64;
    let no_index = ins.memory_index() == Register::None;
    match ins.code() {
        Code::Mov_r64_rm64 => {
            let d = gpr(ins.op0_register()).unwrap();
            s[d] = if ins.op1_kind() == OpKind::Register {
                gpr(ins.op1_register()).map(|r| s[r]).unwrap_or(Sym::Unk)
            } else {
                match mem_base(s) {
                    Sym::Arg(k) if no_index => Sym::Ptr(k + disp),
                    _ => Sym::Unk,
                }
            };
        }
        Code::Lea_r64_m => {
            let d = gpr(ins.op0_register()).unwrap();
            s[d] = match mem_base(s) {
                Sym::Arg(k) if no_index => Sym::Arg(k + disp),
                _ => Sym::Unk,
            };
        }
        Code::Call_rel32_64 => {
            for r in [0, 1, 2, 8, 9, 10, 11] {
                s[r] = Sym::Unk;
            }
        }
        Code::Push_r64 | Code::Pop_r64 | Code::Sub_rm64_imm32 => {
            s[4] = Sym::Unk;
            if ins.code() == Code::Pop_r64 {
                s[gpr(ins.op0_register()).unwrap()] = Sym::Unk;
            }
        }
        _ => {
            // Any other write to a general register loses track of it.
            if ins.op_count() > 0 && ins.op0_kind() == OpKind::Register {
                if let Some(d) = gpr(ins.op0_register()) {
                    if !matches!(ins.code(), Code::Cmp_r32_rm32 | Code::Cmp_r64_rm64 | Code::Cmp_rm32_r32) {
                        s[d] = Sym::Unk;
                    }
                }
            }
        }
    }
}

fn record(ins: &Instruction, s: &State, seen: &mut Seen) -> Result<(), String> {
    if matches!(ins.code(), Code::Nop_rm16 | Code::Nop_rm32 | Code::Lea_r64_m) {
        return Ok(());
    }
    let has_mem = (0..ins.op_count()).any(|i| ins.op_kind(i) == OpKind::Memory);
    if !has_mem || ins.memory_base() == Register::RIP {
        return Ok(());
    }
    let size = ins.memory_size().size() as u32;
    let disp = ins.memory_displacement64() as i64;
    let base = gpr(ins.memory_base()).map(|b| s[b]).unwrap_or(Sym::Unk);
    let indexed = ins.memory_index() != Register::None;
    match (base, indexed) {
        (Sym::Arg(k), false) => {
            let e = seen.fields.entry(k + disp).or_insert((ins.ip(), Vec::new()));
            e.1.push(size);
        }
        (Sym::Ptr(p), true) => {
            let e = seen.elems.entry(p).or_insert((ins.ip(), Vec::new(), 0));
            e.1.push(ins.memory_index_scale());
            e.2 = e.2.max(disp + size as i64);
        }
        (Sym::Arg(_), true) | (Sym::Ptr(_), false) => {
            return Err(format!("memory access shape not handled by layout discovery: {:?}", ins.code()));
        }
        (Sym::Unk, _) => {} // the function's own stack
    }
    Ok(())
}

fn successors(e: End) -> Vec<u64> {
    match e {
        End::Fall(t) | End::Jmp(t) => vec![t],
        End::Cond { taken, fall, .. } => vec![taken, fall],
        End::Ret | End::Trap => vec![],
    }
}

pub fn discover(l: &Lifted, entry: &FnEntry) -> Result<Found, String> {
    let idx: HashMap<u64, usize> = l.blocks.iter().enumerate().map(|(i, b)| (b.start, i)).collect();
    let mut start = [Sym::Unk; 16];
    start[1] = Sym::Arg(0); // rcx
    let mut ins_state: Vec<Option<State>> = vec![None; l.blocks.len()];
    ins_state[idx[&l.entry]] = Some(start);
    let mut work = vec![idx[&l.entry]];
    while let Some(bi) = work.pop() {
        let b = &l.blocks[bi];
        if b.end == End::Trap {
            continue;
        }
        let mut s = ins_state[bi].unwrap();
        for ins in &b.insns {
            transfer(ins, &mut s);
        }
        for t in successors(b.end) {
            let ti = idx[&t];
            let merged = match ins_state[ti] {
                None => s,
                Some(old) => std::array::from_fn(|r| if old[r] == s[r] { old[r] } else { Sym::Unk }),
            };
            if ins_state[ti] != Some(merged) {
                ins_state[ti] = Some(merged);
                work.push(ti);
            }
        }
    }
    let mut seen = Seen::default();
    for (bi, b) in l.blocks.iter().enumerate() {
        if b.end == End::Trap {
            continue;
        }
        let mut s = ins_state[bi].ok_or("unreached block")?;
        for ins in &b.insns {
            record(ins, &s, &mut seen)?;
            transfer(ins, &mut s);
        }
    }

    // Arrays, in order of first element access.
    let mut arrays: Vec<(u64, i64, u32)> = Vec::new();
    for (&p, (ip, scales, max_end)) in &seen.elems {
        let stride = scales[0];
        if scales.iter().any(|&x| x != stride) || *max_end > stride as i64 {
            return Err(format!("array at field {p}: mixed element strides"));
        }
        if !seen.fields.get(&(p + 8)).is_some_and(|f| f.1.iter().all(|&z| z == 8)) {
            return Err(format!("array at field {p}: no element count beside the pointer"));
        }
        arrays.push((*ip, p, stride));
    }
    arrays.sort();
    let mut scalars: Vec<(u64, i64, u32)> = Vec::new();
    for (&off, (ip, sizes)) in &seen.fields {
        if seen.elems.contains_key(&off) || seen.elems.contains_key(&(off - 8)) {
            continue;
        }
        if sizes.iter().any(|&z| z != sizes[0]) {
            return Err(format!("scalar at field {off}: mixed access sizes"));
        }
        scalars.push((*ip, off, sizes[0]));
    }
    scalars.sort();

    if arrays.len() != entry.arrays.len() || scalars.len() != entry.scalars.len() {
        return Err(format!(
            "{}: code uses {} arrays and {} scalars, manifest names {} and {}",
            entry.name,
            arrays.len(),
            scalars.len(),
            entry.arrays.len(),
            entry.scalars.len()
        ));
    }
    let mut found = Found { object_size: 0, scalars: Vec::new(), arrays: Vec::new() };
    let mut top = 0i64;
    for ((_, off, size), role) in scalars.iter().zip(&entry.scalars) {
        if type_size(&role.ty) != Some(*size) {
            return Err(format!("{}: scalar {} is {size} bytes in the code", entry.name, role.role));
        }
        found.scalars.push((role.role.clone(), *off as u32, *size));
        top = top.max(off + *size as i64);
    }
    for ((_, p, stride), role) in arrays.iter().zip(&entry.arrays) {
        if role.stride != *stride {
            return Err(format!("{}: array {} has stride {stride} in the code", entry.name, role.role));
        }
        found.arrays.push((role.role.clone(), *p as u32, (*p + 8) as u32, *stride));
        top = top.max(p + 16);
    }
    found.object_size = ((top + 15) / 16 * 16) as u32;
    Ok(found)
}
