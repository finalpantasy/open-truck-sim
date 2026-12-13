//! Layout discovery: which fields of its pointer arguments a lifted function reads and writes, found by tracking
//! pointers through the lifted code (and through direct calls into other translated functions), then named
//! with the manifest's roles. Field offsets are found on the player's machine and only appear in generated
//! code; the manifest lists each object's fields in offset order, which is checked here.
//!
//! Tracked register values:
//! - `Addr(n, k)`: the address of object `n` plus `k` (a pointer argument is object `Addr(root, 0)`);
//! - `Val(n, o)`: the 64-bit value loaded from object `n` at `o`; used as an address it is the object or the
//!   array that field points to;
//! - `Elem(n)`: a pointer to some element of array `n`.
//!
//! An access `[Addr(n, k) + d]` is a field of `n` at `k + d`; an indexed access through a loaded pointer, or any
//! access through `Elem`, makes that pointer an array. A 64-bit field right after an array's pointer is its
//! element count (the bounds-checked dynamic array shape). Stack accesses are not fields.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{Code, Instruction, Mnemonic, OpKind, Register};

use crate::lift::{End, Lifted};
use crate::manifest::{elem_size, type_size, ArgKind, FieldKind, FnEntry, GLOBALS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sym {
    Addr(usize, i64),
    Val(usize, i64),
    Elem(usize),
    Unk,
}

type State = [Sym; 16];

fn gpr(r: Register) -> Option<usize> {
    let f = r.full_register();
    (f >= Register::RAX && f <= Register::R15).then(|| f as usize - Register::RAX as usize)
}

/// Field kinds of a found object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoundKind {
    Scalar,
    /// Pointer to another object (index into [`Found::nodes`]).
    Ptr(usize),
    /// Pointer to elements; `count` is the offset of the element count when the code reads it.
    Array { stride: u32, count: Option<u32> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundField {
    pub role: String,
    pub off: u32,
    pub size: u32,
    pub kind: FoundKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundNode {
    pub name: String,
    pub size: u32,
    pub fields: Vec<FoundField>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub nodes: Vec<FoundNode>,
}

impl Found {
    pub fn node_index(&self, name: &str) -> usize {
        self.nodes.iter().position(|n| n.name == name).expect("found node")
    }
}

/// Objects seen in the code: key = (parent, offset of the pointer in it), or (None, register) for an argument.
#[derive(Default)]
struct Graph {
    keys: Vec<(Option<usize>, i64)>,
    index: HashMap<(Option<usize>, i64), usize>,
    /// Per object: offset -> access sizes.
    fields: Vec<BTreeMap<i64, BTreeSet<u32>>>,
    /// Per object: scales of indexed accesses (array when non-empty or `elem`).
    scales: Vec<BTreeSet<u32>>,
    elem: Vec<bool>,
}

impl Graph {
    fn node(&mut self, parent: Option<usize>, off: i64) -> usize {
        if let Some(&i) = self.index.get(&(parent, off)) {
            return i;
        }
        let i = self.keys.len();
        self.keys.push((parent, off));
        self.index.insert((parent, off), i);
        self.fields.push(BTreeMap::new());
        self.scales.push(BTreeSet::new());
        self.elem.push(false);
        i
    }
    fn is_array(&self, n: usize) -> bool {
        !self.scales[n].is_empty() || self.elem[n]
    }
}

struct Ctx<'a> {
    /// Translated functions by entry address (for direct calls).
    prog: &'a HashMap<u64, Lifted>,
    /// Mutable globals the manifest names, in slot order (slot `i` at offset `8 i` of the object `globals`).
    globals: &'a [u64],
    /// The `globals` object, when the code reads any.
    groot: Option<usize>,
    g: Graph,
    depth: u32,
}

const VOLATILE: [usize; 7] = [0, 1, 2, 8, 9, 10, 11];

impl Ctx<'_> {
    /// Object and offset a pointer-valued symbol addresses.
    fn ptr_of(&mut self, s: Sym) -> Option<(usize, i64)> {
        match s {
            Sym::Addr(n, k) => Some((n, k)),
            Sym::Val(n, o) => Some((self.g.node(Some(n), o), 0)),
            _ => None,
        }
    }

    /// Offset in the `globals` object of a RIP-relative read of a named mutable global.
    fn global_slot(&self, ins: &Instruction) -> Option<(usize, i64)> {
        if ins.memory_base() != Register::RIP {
            return None;
        }
        let va = ins.ip_rel_memory_address();
        let g = self.groot?;
        self.globals.iter().position(|&x| x == va).map(|i| (g, i as i64 * 8))
    }

    fn base(&self, ins: &Instruction, s: &State) -> Option<Sym> {
        match ins.memory_base() {
            Register::RIP | Register::None => None,
            b => gpr(b).map(|r| if r == 4 { Sym::Unk } else { s[r] }),
        }
    }

    fn record(&mut self, ins: &Instruction, s: &State) -> Result<(), String> {
        if matches!(ins.mnemonic(), Mnemonic::Nop | Mnemonic::Lea) {
            return Ok(());
        }
        if !(0..ins.op_count()).any(|i| ins.op_kind(i) == OpKind::Memory) {
            return Ok(());
        }
        if let Some((g, off)) = self.global_slot(ins) {
            self.g.fields[g].entry(off).or_default().insert(ins.memory_size().size() as u32);
            return Ok(());
        }
        let Some(b) = self.base(ins, s) else { return Ok(()) };
        let size = ins.memory_size().size() as u32;
        let disp = ins.memory_displacement64() as i64;
        let indexed = ins.memory_index() != Register::None;
        if let Sym::Elem(c) = b {
            self.g.elem[c] = true;
            if indexed {
                self.g.scales[c].insert(ins.memory_index_scale());
            }
            return Ok(());
        }
        match (self.ptr_of(b), indexed) {
            (Some((n, k)), false) => {
                self.g.fields[n].entry(k + disp).or_default().insert(size);
            }
            (Some((n, 0)), true) if matches!(b, Sym::Val(..)) => {
                self.g.scales[n].insert(ins.memory_index_scale());
            }
            (Some(_), true) => return Err(format!("indexed access inside an object ({:?})", ins.code())),
            (None, _) => {}
        }
        Ok(())
    }

    fn transfer(&mut self, ins: &Instruction, s: &mut State, rec: bool) -> Result<(), String> {
        let disp = ins.memory_displacement64() as i64;
        let no_index = ins.memory_index() == Register::None;
        let dst = (ins.op_count() > 0 && ins.op0_kind() == OpKind::Register).then(|| gpr(ins.op0_register())).flatten();
        match ins.code() {
            Code::Mov_r64_rm64 | Code::Mov_rm64_r64 if ins.op1_kind() == OpKind::Register && dst.is_some() => {
                s[dst.unwrap()] = gpr(ins.op1_register()).map(|r| s[r]).unwrap_or(Sym::Unk);
            }
            Code::Mov_r64_rm64 => {
                if let Some((g, off)) = self.global_slot(ins) {
                    s[dst.unwrap()] = Sym::Val(g, off);
                    return Ok(());
                }
                let b = self.base(ins, s);
                s[dst.unwrap()] = match b.and_then(|b| self.ptr_of(b)) {
                    Some((n, k)) if no_index => Sym::Val(n, k + disp),
                    _ => Sym::Unk,
                };
            }
            Code::Lea_r64_m => {
                let b = self.base(ins, s);
                s[dst.unwrap()] = match b {
                    Some(Sym::Elem(c)) => Sym::Elem(c),
                    Some(b @ Sym::Val(..)) if !no_index => match self.ptr_of(b) {
                        Some((c, _)) => Sym::Elem(c),
                        None => Sym::Unk,
                    },
                    Some(b) if no_index => match self.ptr_of(b) {
                        Some((n, k)) => Sym::Addr(n, k + disp),
                        None => Sym::Unk,
                    },
                    _ => Sym::Unk,
                };
            }
            Code::Add_rm64_imm8 | Code::Add_rm64_imm32 | Code::Sub_rm64_imm8 | Code::Sub_rm64_imm32 if dst.is_some() => {
                let d = dst.unwrap();
                let imm = ins.immediate(1) as i64;
                let imm = if ins.mnemonic() == Mnemonic::Sub { imm.wrapping_neg() } else { imm };
                s[d] = match s[d] {
                    Sym::Elem(c) => Sym::Elem(c),
                    v if d != 4 => match self.ptr_of(v) {
                        Some((n, k)) => Sym::Addr(n, k + imm),
                        None => Sym::Unk,
                    },
                    _ => Sym::Unk,
                };
            }
            Code::Call_rel32_64 => {
                let t = ins.near_branch_target();
                if let Some(callee) = self.prog.get(&t) {
                    if self.depth > 8 {
                        return Err("direct calls nest deeper than 8".into());
                    }
                    self.depth += 1;
                    let mut start = *s;
                    start[4] = Sym::Unk;
                    let after = analyze(self, callee, start, rec)?;
                    self.depth -= 1;
                    for r in VOLATILE {
                        s[r] = after.map(|a| a[r]).unwrap_or(Sym::Unk);
                    }
                } else {
                    for r in VOLATILE {
                        s[r] = Sym::Unk;
                    }
                }
            }
            Code::Cdq | Code::Cqo => s[2] = Sym::Unk,
            Code::Cdqe => s[0] = Sym::Unk,
            _ => {
                let reads_only = matches!(
                    ins.mnemonic(),
                    Mnemonic::Cmp | Mnemonic::Test | Mnemonic::Comiss | Mnemonic::Ucomiss | Mnemonic::Push | Mnemonic::Nop
                );
                if let Some(d) = dst {
                    if !reads_only {
                        s[d] = Sym::Unk;
                    }
                }
                if matches!(ins.mnemonic(), Mnemonic::Push | Mnemonic::Pop) {
                    s[4] = Sym::Unk;
                }
            }
        }
        Ok(())
    }
}

fn successors(e: End) -> Vec<u64> {
    match e {
        End::Fall(t) | End::Jmp(t) => vec![t],
        End::Cond { taken, fall, .. } => vec![taken, fall],
        End::Ret | End::Trap => vec![],
    }
}

fn merge(a: &State, b: &State) -> State {
    std::array::from_fn(|r| if a[r] == b[r] { a[r] } else { Sym::Unk })
}

/// Fixed point of register states over `l`'s blocks from `start`; with `rec`, then records every access. Returns
/// the merged state at the function's returns (None when it never returns).
fn analyze(cx: &mut Ctx, l: &Lifted, start: State, rec: bool) -> Result<Option<State>, String> {
    let idx: HashMap<u64, usize> = l.blocks.iter().enumerate().map(|(i, b)| (b.start, i)).collect();
    let mut at: Vec<Option<State>> = vec![None; l.blocks.len()];
    at[idx[&l.entry]] = Some(start);
    let mut work = vec![idx[&l.entry]];
    while let Some(bi) = work.pop() {
        let b = &l.blocks[bi];
        if b.end == End::Trap {
            continue;
        }
        let mut s = at[bi].unwrap();
        for ins in &b.insns {
            cx.transfer(ins, &mut s, false)?;
        }
        for t in successors(b.end) {
            let ti = idx[&t];
            let merged = match &at[ti] {
                None => s,
                Some(old) => merge(old, &s),
            };
            if at[ti] != Some(merged) {
                at[ti] = Some(merged);
                work.push(ti);
            }
        }
    }
    let mut ret: Option<State> = None;
    for (bi, b) in l.blocks.iter().enumerate() {
        if b.end == End::Trap {
            continue;
        }
        let Some(mut s) = at[bi] else { continue };
        for ins in &b.insns {
            if rec {
                cx.record(ins, &s)?;
            }
            cx.transfer(ins, &mut s, rec)?;
        }
        if b.end == End::Ret {
            ret = Some(match ret {
                None => s,
                Some(r) => merge(&r, &s),
            });
        }
    }
    Ok(ret)
}

/// Discover the objects `entry`'s code reads through its pointer arguments and bind them to the manifest's nodes.
/// `prog` holds every translated function by entry address, for calls between them.
/// `globals`: the mutable globals the manifest names, in the order of their first read (they form the object
/// `globals`, one 8-byte slot each).
pub fn discover(prog: &HashMap<u64, Lifted>, l: &Lifted, entry: &FnEntry, globals: &[u64]) -> Result<Found, String> {
    let mut cx = Ctx { prog, globals, groot: None, g: Graph::default(), depth: 0 };
    if !globals.is_empty() {
        cx.groot = Some(cx.g.node(None, GLOBALS_ROOT));
    }
    let mut start = [Sym::Unk; 16];
    for a in &entry.args {
        if let ArgKind::Ptr(_) = a.kind {
            if a.reg >= 16 {
                return Err(format!("{}: pointer argument in an XMM register", entry.name));
            }
            start[a.reg] = Sym::Addr(cx.g.node(None, a.reg as i64), 0);
        }
    }
    // Registers that are not arguments still get a root, so the code reading through them is reported.
    for r in [1usize, 2, 8, 9] {
        if !entry.args.iter().any(|a| a.reg == r) {
            start[r] = Sym::Addr(cx.g.node(None, r as i64), 0);
        }
    }
    analyze(&mut cx, l, start, true).map_err(|e| format!("{}: {e}", entry.name))?;
    if std::env::var_os("WTS_TRANSLATE_EXPLAIN").is_some() {
        // Authoring aid on the player's machine (stderr only, never written to the output).
        let g = &cx.g;
        eprintln!("{}: objects the code reads", entry.name);
        for n in 0..g.keys.len() {
            let arr = if g.is_array(n) { format!(" array scales {:?}", g.scales[n]) } else { String::new() };
            eprintln!("  #{n} from {:?}{arr}", g.keys[n]);
            for (o, z) in &g.fields[n] {
                eprintln!("    {o:#x}: {z:?}");
            }
        }
    }
    bind(&cx.g, entry, cx.groot)
}

/// Graph key of the `globals` object (no register has this number).
const GLOBALS_ROOT: i64 = 100;

fn bind(g: &Graph, entry: &FnEntry, groot: Option<usize>) -> Result<Found, String> {
    let gnode = entry.globals_node();
    let node_of = |name: &str| if name == GLOBALS { gnode.as_ref() } else { entry.node(name) };
    let name = &entry.name;
    let mut found = Found { nodes: Vec::new() };
    let mut bound: HashMap<usize, usize> = HashMap::new();
    let mut queue: Vec<(usize, String)> = Vec::new();
    for a in &entry.args {
        if let ArgKind::Ptr(node) = &a.kind {
            queue.push((g.index[&(None, a.reg as i64)], node.clone()));
        }
    }
    if let Some(g) = groot {
        queue.insert(0, (g, GLOBALS.to_string()));
    }
    let mut arrays = BTreeSet::new();
    while let Some((n, mname)) = queue.pop() {
        if bound.contains_key(&n) {
            continue;
        }
        let m = node_of(&mname).ok_or_else(|| format!("{name}: no node {mname}"))?;
        if g.is_array(n) {
            return Err(format!("{name}: {mname} is indexed like an array in the code"));
        }
        // The code's view of this object, in offset order: (offset, size, child).
        enum Seen {
            Scalar(u32),
            Child(usize),
            Count,
        }
        let mut seen: Vec<(i64, Seen)> = Vec::new();
        for (&off, sizes) in &g.fields[n] {
            let child = g.index.get(&(Some(n), off)).copied();
            let count_of = g.index.get(&(Some(n), off - 8)).copied().filter(|&c| g.is_array(c));
            if sizes.len() != 1 {
                return Err(format!("{name}: {mname} field read with mixed sizes"));
            }
            let size = *sizes.iter().next().unwrap();
            match (child, count_of) {
                (Some(c), _) if size == 8 && (g.is_array(c) || !g.fields[c].is_empty()) => seen.push((off, Seen::Child(c))),
                (_, Some(_)) if size == 8 => seen.push((off, Seen::Count)),
                _ => seen.push((off, Seen::Scalar(size))),
            }
        }
        // Pointers used only as addresses (never loaded as a plain field here) are children too.
        for (&(p, off), &c) in &g.index {
            if p == Some(n) && !g.fields[n].contains_key(&off) && (g.is_array(c) || !g.fields[c].is_empty()) {
                return Err(format!("{name}: {mname} pointer used without being loaded"));
            }
        }
        let listed: Vec<&(i64, Seen)> = seen.iter().filter(|(_, s)| !matches!(s, Seen::Count)).collect();
        if listed.len() != m.fields.len() {
            return Err(format!("{name}: the code touches {} fields of {mname}, the manifest names {}", listed.len(), m.fields.len()));
        }
        let mut node = FoundNode { name: mname.clone(), size: 0, fields: Vec::new() };
        let mut end = 0i64;
        for ((off, s), mf) in listed.into_iter().zip(&m.fields) {
            if *off < end {
                return Err(format!("{name}: {mname}.{} overlaps the field before it", mf.role));
            }
            let (size, kind) = match (s, &mf.kind) {
                (Seen::Scalar(z), FieldKind::Scalar(ty)) => {
                    if type_size(ty) != Some(*z) {
                        return Err(format!("{name}: {mname}.{} is {z} bytes in the code", mf.role));
                    }
                    (*z, FoundKind::Scalar)
                }
                (Seen::Child(c), FieldKind::Ptr(child)) => {
                    if g.is_array(*c) {
                        return Err(format!("{name}: {mname}.{} is an array in the code", mf.role));
                    }
                    queue.push((*c, child.clone()));
                    (8, FoundKind::Ptr(usize::MAX))
                }
                (Seen::Child(c), FieldKind::Array { elem, stride, counted }) => {
                    if !g.is_array(*c) {
                        return Err(format!("{name}: {mname}.{} is not indexed in the code", mf.role));
                    }
                    if let Some(sc) = g.scales[*c].iter().find(|&&sc| stride % sc != 0) {
                        return Err(format!("{name}: {mname}.{} is indexed with scale {sc}, not a divisor of its stride", mf.role));
                    }
                    if elem_size(elem).unwrap() > *stride {
                        return Err(format!("{name}: {mname}.{} elements exceed the stride", mf.role));
                    }
                    let count = seen.iter().any(|(o, s)| *o == off + 8 && matches!(s, Seen::Count));
                    if count != *counted {
                        return Err(format!("{name}: {mname}.{}: count read in the code: {count}, manifest: {counted}", mf.role));
                    }
                    arrays.insert(*c);
                    (8, FoundKind::Array { stride: *stride, count: count.then_some((off + 8) as u32) })
                }
                _ => return Err(format!("{name}: {mname}.{} has another kind in the code", mf.role)),
            };
            end = off + size as i64;
            node.fields.push(FoundField { role: mf.role.clone(), off: *off as u32, size, kind });
            if let FoundKind::Array { count: Some(_), .. } = node.fields.last().unwrap().kind {
                end = end.max(off + 16);
            }
        }
        let top = node.fields.iter().map(|f| f.off as i64 + f.size as i64).chain([end]).max().unwrap_or(0);
        if top < 0 || seen.first().is_some_and(|(o, _)| *o < 0) {
            return Err(format!("{name}: {mname} is read below its start"));
        }
        node.size = ((top + 15) / 16 * 16) as u32;
        bound.insert(n, found.nodes.len());
        found.nodes.push(node);
    }
    // Resolve pointer fields to node indices.
    let names: Vec<String> = found.nodes.iter().map(|n| n.name.clone()).collect();
    for (ni, node) in found.nodes.iter_mut().enumerate() {
        let m = node_of(&names[ni]).unwrap();
        for (f, mf) in node.fields.iter_mut().zip(&m.fields) {
            if let (FoundKind::Ptr(i), FieldKind::Ptr(child)) = (&mut f.kind, &mf.kind) {
                *i = names.iter().position(|x| x == child).ok_or_else(|| format!("{name}: node {child} not bound"))?;
            }
        }
    }
    // Every object the code reads through must be bound.
    for n in 0..g.keys.len() {
        let used = !g.fields[n].is_empty() || g.is_array(n);
        if used && !bound.contains_key(&n) && !arrays.contains(&n) {
            let what = match g.keys[n] {
                (None, GLOBALS_ROOT) => "the mutable globals".to_string(),
                (None, r) => format!("argument register {r}"),
                (Some(_), _) => "an object the manifest does not describe".to_string(),
            };
            return Err(format!("{name}: the code reads through {what}"));
        }
    }
    let listed = entry.nodes.len() + usize::from(groot.is_some());
    if found.nodes.len() != listed {
        return Err(format!("{name}: {} of {listed} manifest nodes found in the code", found.nodes.len()));
    }
    Ok(found)
}
