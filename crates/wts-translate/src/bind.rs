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

/// One possible value of a register when it is known exactly (see [`Sym::Alt`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum One {
    Addr(usize, i64),
    Val(usize, i64),
    Const(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sym {
    Addr(usize, i64),
    Val(usize, i64),
    Elem(usize),
    /// A small integer (an immediate), kept so that `pointer + constant` stays a field address.
    Const(i64),
    /// The stack pointer of the analysed function at entry plus `k`.
    Stk(i64),
    /// One of two values (two paths that join, for example a field chosen by a flag).
    Alt(One, One),
    Unk,
}

impl Sym {
    fn one(self) -> Option<One> {
        match self {
            Sym::Addr(n, k) => Some(One::Addr(n, k)),
            Sym::Val(n, o) => Some(One::Val(n, o)),
            Sym::Const(k) => Some(One::Const(k)),
            _ => None,
        }
    }
    fn of(o: One) -> Sym {
        match o {
            One::Addr(n, k) => Sym::Addr(n, k),
            One::Val(n, k) => Sym::Val(n, k),
            One::Const(k) => Sym::Const(k),
        }
    }
    /// The values this symbol may hold (one, or the two of an `Alt`).
    fn alts(self) -> Vec<Sym> {
        match self {
            Sym::Alt(a, b) => vec![Sym::of(a), Sym::of(b)],
            s => vec![s],
        }
    }
    /// Join of per-alternative results: equal ones collapse, two exact ones become an `Alt`.
    fn join(v: &[Sym]) -> Sym {
        match v {
            [a] => *a,
            [a, b] if a == b => *a,
            [a, b] => match (a.one(), b.one()) {
                (Some(x), Some(y)) => Sym::Alt(x, y),
                _ => Sym::Unk,
            },
            _ => Sym::Unk,
        }
    }
}

/// Register symbols plus the 8-byte stack slots holding a known value (by offset from the entry stack pointer).
#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    r: [Sym; 16],
    stk: BTreeMap<i64, Sym>,
}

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
    /// A vtable slot naming the manifest callback or function a virtual call through it runs.
    Fn(String),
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
    /// Mutable globals the manifest names: (address, manifest-wide slot); slot `i` at offset `8 i` of `globals`.
    globals: &'a [(u64, u32)],
    /// The `globals` object, when the code reads any.
    groot: Option<usize>,
    g: Graph,
    depth: u32,
    /// Direct call targets that are callbacks returning a pointer to an object: target -> callback index.
    returns: HashMap<u64, usize>,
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
        self.globals.iter().find(|x| x.0 == va).map(|x| (g, x.1 as i64 * 8))
    }

    fn base(&self, ins: &Instruction, s: &State) -> Option<Sym> {
        let b = match ins.memory_base() {
            Register::RIP | Register::None => return None,
            b => gpr(b).map(|r| s.r[r]),
        };
        // `[i + p]` with scale 1 where only the index register holds a pointer: the pointer is the base.
        let pointer = |x: Sym| x.alts().iter().any(|a| matches!(a, Sym::Val(..) | Sym::Addr(..) | Sym::Elem(_)));
        if ins.memory_index_scale() == 1 && b.is_some_and(|x| !pointer(x)) {
            if let Some(i) = gpr(ins.memory_index()).map(|r| s.r[r]).filter(|&x| pointer(x)) {
                return Some(i);
            }
        }
        b
    }

    /// Stack offset of a memory operand based on the stack pointer (no index).
    fn stack_at(&self, ins: &Instruction, s: &State) -> Option<i64> {
        match self.base(ins, s) {
            Some(Sym::Stk(k)) if ins.memory_index() == Register::None => Some(k + ins.memory_displacement64() as i64),
            _ => None,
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
        let Some(base) = self.base(ins, s) else { return Ok(()) };
        let size = ins.memory_size().size() as u32;
        let disp = ins.memory_displacement64() as i64;
        let indexed = ins.memory_index() != Register::None;
        for b in base.alts() {
            if let Sym::Elem(c) = b {
                self.g.elem[c] = true;
                if indexed {
                    self.g.scales[c].insert(ins.memory_index_scale());
                }
                continue;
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
        }
        Ok(())
    }

    /// Forget stack slots a store of `size` bytes at `at` overlaps.
    fn clobber(s: &mut State, at: i64, size: i64) {
        s.stk.retain(|&k, _| k + 8 <= at || k >= at + size);
    }

    fn transfer(&mut self, ins: &Instruction, s: &mut State, rec: bool) -> Result<(), String> {
        let disp = ins.memory_displacement64() as i64;
        let no_index = ins.memory_index() == Register::None;
        let dst = (ins.op_count() > 0 && ins.op0_kind() == OpKind::Register).then(|| gpr(ins.op0_register())).flatten();
        // A store to the stack: remember an 8-byte register value, forget what it overwrites.
        if ins.op_count() > 0 && ins.op0_kind() == OpKind::Memory && !matches!(ins.mnemonic(), Mnemonic::Cmp | Mnemonic::Test) {
            if let Some(at) = self.stack_at(ins, s) {
                Self::clobber(s, at, ins.memory_size().size() as i64);
                if ins.code() == Code::Mov_rm64_r64 {
                    if let Some(r) = gpr(ins.op1_register()) {
                        if s.r[r] != Sym::Unk {
                            s.stk.insert(at, s.r[r]);
                        }
                    }
                }
                return Ok(());
            }
        }
        match ins.code() {
            Code::Mov_r64_rm64 | Code::Mov_rm64_r64 if ins.op1_kind() == OpKind::Register && dst.is_some() => {
                s.r[dst.unwrap()] = gpr(ins.op1_register()).map(|r| s.r[r]).unwrap_or(Sym::Unk);
            }
            Code::Mov_r64_rm64 => {
                if let Some((g, off)) = self.global_slot(ins) {
                    s.r[dst.unwrap()] = Sym::Val(g, off);
                    return Ok(());
                }
                if let Some(at) = self.stack_at(ins, s) {
                    s.r[dst.unwrap()] = s.stk.get(&at).copied().unwrap_or(Sym::Unk);
                    return Ok(());
                }
                let v = match self.base(ins, s) {
                    Some(b) if no_index => {
                        let mut out = Vec::new();
                        for a in b.alts() {
                            out.push(match self.ptr_of(a) {
                                Some((n, k)) => Sym::Val(n, k + disp),
                                None => Sym::Unk,
                            });
                        }
                        Sym::join(&out)
                    }
                    _ => Sym::Unk,
                };
                s.r[dst.unwrap()] = v;
            }
            Code::Mov_r32_imm32 | Code::Mov_r64_imm64 | Code::Mov_rm64_imm32 if dst.is_some() => {
                let v = ins.immediate(1) as i64;
                s.r[dst.unwrap()] = if v.unsigned_abs() < 0x1_0000 { Sym::Const(v) } else { Sym::Unk };
            }
            Code::Lea_r64_m => {
                let v = match self.base(ins, s) {
                    Some(Sym::Stk(k)) if no_index => Sym::Stk(k + disp),
                    Some(b) => {
                        let mut out = Vec::new();
                        for a in b.alts() {
                            out.push(match a {
                                Sym::Elem(c) => Sym::Elem(c),
                                a @ Sym::Val(..) if !no_index => match self.ptr_of(a) {
                                    Some((c, _)) => Sym::Elem(c),
                                    None => Sym::Unk,
                                },
                                a if no_index => match self.ptr_of(a) {
                                    Some((n, k)) => Sym::Addr(n, k + disp),
                                    None => Sym::Unk,
                                },
                                _ => Sym::Unk,
                            });
                        }
                        Sym::join(&out)
                    }
                    None => Sym::Unk,
                };
                s.r[dst.unwrap()] = v;
            }
            Code::Add_rm64_imm8 | Code::Add_rm64_imm32 | Code::Sub_rm64_imm8 | Code::Sub_rm64_imm32 if dst.is_some() => {
                let d = dst.unwrap();
                let imm = ins.immediate(1) as i64;
                let imm = if ins.mnemonic() == Mnemonic::Sub { imm.wrapping_neg() } else { imm };
                let mut out = Vec::new();
                for a in s.r[d].alts() {
                    out.push(match a {
                        Sym::Elem(c) => Sym::Elem(c),
                        Sym::Stk(k) => Sym::Stk(k + imm),
                        Sym::Const(k) => Sym::Const(k + imm),
                        v => match self.ptr_of(v) {
                            Some((n, k)) => Sym::Addr(n, k + imm),
                            None => Sym::Unk,
                        },
                    });
                }
                s.r[d] = Sym::join(&out);
            }
            // pointer + constant (either order), for each alternative of each side
            Code::Add_r64_rm64 if ins.op1_kind() == OpKind::Register && dst.is_some() => {
                let d = dst.unwrap();
                let src = gpr(ins.op1_register()).map(|r| s.r[r]).unwrap_or(Sym::Unk);
                let mut out = Vec::new();
                for a in s.r[d].alts() {
                    for b in src.alts() {
                        out.push(match (a, b) {
                            (Sym::Const(k), p) | (p, Sym::Const(k)) => match self.ptr_of(p) {
                                Some((n, o)) => Sym::Addr(n, o + k),
                                None => Sym::Unk,
                            },
                            _ => Sym::Unk,
                        });
                    }
                }
                s.r[d] = Sym::join(&out);
            }
            Code::Call_rel32_64 => {
                let t = ins.near_branch_target();
                if let Some(callee) = self.prog.get(&t) {
                    if self.depth > 8 {
                        return Err("direct calls nest deeper than 8".into());
                    }
                    self.depth += 1;
                    let mut start = s.clone();
                    start.r[4] = match s.r[4] {
                        Sym::Stk(k) => Sym::Stk(k - 8),
                        _ => Sym::Unk,
                    };
                    let after = analyze(self, callee, start, rec)?;
                    self.depth -= 1;
                    for r in VOLATILE {
                        s.r[r] = after.as_ref().map(|a| a.r[r]).unwrap_or(Sym::Unk);
                    }
                } else {
                    for r in VOLATILE {
                        s.r[r] = Sym::Unk;
                    }
                    if let Some(&i) = self.returns.get(&t) {
                        s.r[0] = Sym::Addr(self.g.node(None, CALLBACK_ROOT + i as i64), 0);
                    }
                }
            }
            Code::Call_rm64 => {
                for r in VOLATILE {
                    s.r[r] = Sym::Unk;
                }
            }
            Code::Push_r64 => {
                s.r[4] = match s.r[4] {
                    Sym::Stk(k) => {
                        Self::clobber(s, k - 8, 8);
                        Sym::Stk(k - 8)
                    }
                    _ => Sym::Unk,
                };
            }
            Code::Pop_r64 => {
                let v = match s.r[4] {
                    Sym::Stk(k) => s.stk.get(&k).copied().unwrap_or(Sym::Unk),
                    _ => Sym::Unk,
                };
                s.r[4] = match s.r[4] {
                    Sym::Stk(k) => Sym::Stk(k + 8),
                    _ => Sym::Unk,
                };
                if let Some(d) = dst {
                    s.r[d] = v;
                }
            }
            // Zeroing a register (a null pointer joined with an object by a cmov below).
            Code::Xor_r32_rm32 | Code::Xor_r64_rm64 if ins.op1_kind() == OpKind::Register && dst.is_some() && gpr(ins.op1_register()) == dst => {
                s.r[dst.unwrap()] = Sym::Const(0);
            }
            // A conditional move: either value.
            _ if format!("{:?}", ins.mnemonic()).starts_with("Cmov") && ins.op1_kind() == OpKind::Register && dst.is_some() => {
                let src = gpr(ins.op1_register()).map(|r| s.r[r]).unwrap_or(Sym::Unk);
                s.r[dst.unwrap()] = merge1(&self.g, s.r[dst.unwrap()], src);
            }
            Code::Cdq | Code::Cqo => s.r[2] = Sym::Unk,
            Code::Cdqe => s.r[0] = Sym::Unk,
            _ => {
                let reads_only = matches!(
                    ins.mnemonic(),
                    Mnemonic::Cmp | Mnemonic::Test | Mnemonic::Comiss | Mnemonic::Ucomiss | Mnemonic::Push | Mnemonic::Nop
                );
                if let Some(d) = dst {
                    if !reads_only {
                        s.r[d] = Sym::Unk;
                    }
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

fn merge1(g: &Graph, a: Sym, b: Sym) -> Sym {
    if a == b {
        return a;
    }
    let mut v: Vec<Sym> = a.alts();
    for x in b.alts() {
        if !v.contains(&x) {
            v.push(x);
        }
    }
    // A pointer walking an array: the loaded pointer joined with itself advanced (or an element of it).
    if let [x, y] = v[..] {
        let walk = |p: Sym, q: Sym| match (p, q) {
            (Sym::Val(n, o), Sym::Addr(c, k)) if k != 0 => g.index.get(&(Some(n), o)) == Some(&c),
            (Sym::Val(n, o) | Sym::Addr(n, o), Sym::Elem(c)) => g.index.get(&(Some(n), o)) == Some(&c) || matches!(p, Sym::Addr(m, _) if m == c),
            _ => false,
        };
        if walk(x, y) || walk(y, x) {
            let c = match (x, y) {
                (Sym::Elem(c), _) | (_, Sym::Elem(c)) | (Sym::Addr(c, _), _) | (_, Sym::Addr(c, _)) => c,
                _ => unreachable!(),
            };
            return Sym::Elem(c);
        }
    }
    Sym::join(&v)
}

fn merge(g: &Graph, a: &State, b: &State) -> State {
    let r = std::array::from_fn(|i| merge1(g, a.r[i], b.r[i]));
    let mut stk = BTreeMap::new();
    for (k, v) in &a.stk {
        if let Some(w) = b.stk.get(k) {
            let m = merge1(g, *v, *w);
            if m != Sym::Unk {
                stk.insert(*k, m);
            }
        }
    }
    State { r, stk }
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
        let mut s = at[bi].clone().unwrap();
        for ins in &b.insns {
            cx.transfer(ins, &mut s, false)?;
        }
        for t in successors(b.end) {
            let ti = idx[&t];
            let merged = match &at[ti] {
                None => s.clone(),
                Some(old) => merge(&cx.g, old, &s),
            };
            if at[ti].as_ref() != Some(&merged) {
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
        let Some(mut s) = at[bi].clone() else { continue };
        for ins in &b.insns {
            if rec {
                cx.record(ins, &s)?;
            }
            cx.transfer(ins, &mut s, rec)?;
        }
        if b.end == End::Ret {
            ret = Some(match ret {
                None => s,
                Some(r) => merge(&cx.g, &r, &s),
            });
        }
    }
    Ok(ret)
}

/// Discover the objects `entry`'s code reads through its pointer arguments and bind them to the manifest's nodes.
/// `prog` holds every translated function by entry address, for calls between them.
/// `globals`: the mutable globals the manifest names (address, manifest-wide slot), in the order of their first
/// read (they form the object `globals`, one 8-byte slot each).
pub fn discover(
    prog: &HashMap<u64, Lifted>,
    l: &Lifted,
    entry: &FnEntry,
    globals: &[(u64, u32)],
    calls: &HashMap<u64, crate::emit::Target>,
    m: &crate::manifest::Manifest,
) -> Result<Found, String> {
    let returns: HashMap<u64, usize> = calls
        .iter()
        .filter_map(|(t, k)| match k {
            crate::emit::Target::Callback(i) if m.callbacks[*i].ret_ptr.is_some() => Some((*t, *i)),
            _ => None,
        })
        .collect();
    let mut cx = Ctx { prog, globals, groot: None, g: Graph::default(), depth: 0, returns };
    if !globals.is_empty() {
        cx.groot = Some(cx.g.node(None, GLOBALS_ROOT));
    }
    let mut start = State { r: [Sym::Unk; 16], stk: BTreeMap::new() };
    start.r[4] = Sym::Stk(0);
    for a in &entry.args {
        if let ArgKind::Ptr(_) = a.kind {
            if a.reg >= crate::rt::STACK_ARG0 {
                // Argument slot 4 + k: 0x28 above the return address (return address, 32-byte home area), 8 bytes each.
                start.stk.insert(0x28 + 8 * (a.reg - crate::rt::STACK_ARG0) as i64, Sym::Addr(cx.g.node(None, a.reg as i64), 0));
                continue;
            }
            if a.reg >= 16 {
                return Err(format!("{}: pointer argument in an XMM register", entry.name));
            }
            start.r[a.reg] = Sym::Addr(cx.g.node(None, a.reg as i64), 0);
        }
    }
    // Registers that are not arguments still get a root, so the code reading through them is reported.
    for r in [1usize, 2, 8, 9] {
        if !entry.args.iter().any(|a| a.reg == r) {
            start.r[r] = Sym::Addr(cx.g.node(None, r as i64), 0);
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
    bind(&cx.g, entry, cx.groot, m)
}

/// Graph keys of objects a callback returns: this plus the callback index (no register has these numbers).
const CALLBACK_ROOT: i64 = 1000;

/// Graph key of the `globals` object (no register has this number).
const GLOBALS_ROOT: i64 = 100;

fn bind(g: &Graph, entry: &FnEntry, groot: Option<usize>, m: &crate::manifest::Manifest) -> Result<Found, String> {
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
    for (i, c) in m.callbacks.iter().enumerate() {
        if let (Some(node), Some(&n)) = (&c.ret_ptr, g.index.get(&(None, CALLBACK_ROOT + i as i64))) {
            queue.insert(0, (n, node.clone()));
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
        // The furthest byte any read reaches (a scalar also read wider, as the low part of a wider load).
        let widest = g.fields[n].iter().map(|(o, z)| o + *z.iter().last().unwrap() as i64).max().unwrap_or(0);
        for (&off, sizes) in &g.fields[n] {
            let child = g.index.get(&(Some(n), off)).copied();
            let count_of = g.index.get(&(Some(n), off - 8)).copied().filter(|&c| g.is_array(c));
            if sizes.len() != 1 && (child.is_some_and(|c| g.is_array(c) || !g.fields[c].is_empty()) || count_of.is_some()) {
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
                    if elem_size(ty) != Some(*z) {
                        return Err(format!("{name}: {mname}.{} is {z} bytes in the code", mf.role));
                    }
                    (*z, FoundKind::Scalar)
                }
                (Seen::Scalar(8), FieldKind::Fn(t)) => (8, FoundKind::Fn(t.clone())),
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
        let top = node.fields.iter().map(|f| f.off as i64 + f.size as i64).chain([end, widest]).max().unwrap_or(0);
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
