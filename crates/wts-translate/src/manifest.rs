//! The fingerprint manifest: which stock functions to translate, how to recognise them, and what their
//! arguments and fields mean. It holds lengths, hashes, role names and element sizes only (see `fingerprint.rs`
//! for the scheme); field offsets are found from the code on the player's machine (`bind.rs`).
//!
//! ```text
//! fn <name> [leaf] [callee] len=<bytes> hash=<32 hex>
//!     leaf: the function has no exception-table entry (a leaf without unwind data); candidates are the
//!           aligned starts after padding between table entries.
//!     callee: found only as the target of a listed function's direct call (several identical copies may exist).
//!   arg <reg> ptr <node>                   a pointer argument to the object <node>
//!   arg <reg> <type> <role>                a value argument (rcx rdx r8 r9, xmm0..xmm3, or stack4..stack15: the
//!                                          fifth to sixteenth argument slot, 8 bytes each, above the return address)
//!   ret <rax|xmm0> <type>                  the result register
//!   node <node>                            the following lines are the fields <node>'s code touches,
//!   field <role> <type>                      in offset order (the order is checked, the offsets are found)
//!   ptr <role> <node>                        a pointer to another object
//!   array <role> <elem> <stride> [counted]   a pointer to elements; `counted`: the element count follows it
//!   vfn <role> <target>                      a vtable slot: a virtual call through it runs the manifest callback or
//!                                            function <target>; any other slot value stops (`Trap::Unmodelled`)
//!   global <role> <type>                   a mutable global the code reads (writable section), in the order of
//!                                          first read; an input like a field (node `globals` of the layout)
//!   global <role> ptr <node>               a mutable global holding a pointer to the object <node>
//! extern <name> len=<bytes> hash=<32 hex>  a stock routine called but not translated (`Trap::Unmodelled`)
//! hle <routine> len=<bytes> hash=<32 hex>  a library routine run natively (see `rt::hle`)
//! callback <name> len=<bytes> hash=<32 hex> [ret <rax|xmm0> <type>]
//!                                          a stock routine whose result the caller supplies: the call returns
//!                                          the value set for role <name> (an input of the call, like a field);
//!                                          without `ret` the call has no effect
//! callback <name> virtual ...              the same for a routine reached only through a vtable slot (`vfn`): no
//!                                          fingerprint
//!   ... ret rax ptr <node>                 returns a pointer to the calling function's object <node> when role
//!                                          <name> is nonzero, else null
//!   ... ret rax class                      returns a class descriptor: role <name> holds the 1-based index of a
//!                                          manifest `class` role (0: null)
//!   ... out <reg> <elem>                   writes <elem> (for example f32x3) where <reg> points; the values are
//!                                          roles <name>0, <name>1, ...
//!   ... key rcx                            the result depends on the `const` address passed in rcx: one value per
//!                                          `const` role (that role holds it); any other address stops
//!   ... index rdx                          the result depends on the element index in rdx: role <name> holds one
//!                                          value per index below `INDEXED`; a larger index stops
//!   class <role>                           (in a fn) a class descriptor the code takes the address of and compares;
//!                                          with `const`, in the order of the code's first `lea`. A walk up the
//!                                          descriptor's parent links reads a table built from the executable
//!   const <role>                           (in a fn) another fixed address the code takes and passes on (a key)
//!   data <role> <bytes>                    (in a fn) read-only data the code takes the address of and reads: that many
//!                                          bytes of the executable from the address are mapped for the call (reads
//!                                          past them stop; 0: nothing is mapped, for state in a writable section, so
//!                                          any read stops)
//! ```
//! A callee may read globals; every function that calls it lists them too (a global's slot is shared by the
//! whole manifest, see `lib.rs`).
//! Types: `u8 u16 u32 i32 u64 f32`; elements and fields also `<type>x<N>` (N values side by side, a field at most 16 bytes).

use crate::fingerprint::Fingerprint;

/// Manifest for American Truck Simulator (the build the entries were read from; a build that recompiles a
/// listed function reports it missing).
pub const ATS: &str = include_str!("../manifest/ats.txt");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Scalar(String),
    Ptr(String),
    Array { elem: String, stride: u32, counted: bool },
    /// A function pointer (a vtable slot) to the manifest callback or function named here: a virtual call through it
    /// runs that target.
    Fn(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub role: String,
    pub kind: FieldKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgKind {
    Ptr(String),
    Value(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arg {
    /// Register number: 0-15 general (`rcx` = 1), 16 + n for `xmm<n>`.
    pub reg: usize,
    pub role: String,
    pub kind: ArgKind,
}

#[derive(Clone, Debug, Default)]
pub struct FnEntry {
    pub name: String,
    pub fp: Option<Fingerprint>,
    pub leaf: bool,
    pub callee: bool,
    pub args: Vec<Arg>,
    /// (register number as in [`Arg::reg`], type)
    pub ret: Option<(usize, String)>,
    pub nodes: Vec<Node>,
    /// Mutable globals the code reads, in the order of their first read (role, type); every one is an input. A pointer
    /// global has the type `ptr <node>`.
    pub globals: Vec<(String, String)>,
    /// Fixed addresses the code takes (`lea`), in the order of first use: (role, is a class descriptor).
    pub refs: Vec<(String, bool)>,
    /// The `data` roles among `refs` and the bytes each maps.
    pub data: Vec<(String, u32)>,
}

impl FnEntry {
    pub fn node(&self, name: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.name == name)
    }

    /// The layout node `globals` the manifest's `global` lines describe (one 8-byte slot each, in their order).
    pub fn globals_node(&self) -> Option<Node> {
        (!self.globals.is_empty()).then(|| Node {
            name: GLOBALS.to_string(),
            fields: self.globals.iter().map(|(role, ty)| Field { role: role.clone(), kind: global_kind(ty) }).collect(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct HleEntry {
    pub routine: String,
    pub fp: Fingerprint,
}

/// A stock routine whose result the caller of the translated function supplies (by role `name`).
#[derive(Clone, Debug, Default)]
pub struct CallbackEntry {
    pub name: String,
    /// `None`: reached only through a vtable slot.
    pub fp: Option<Fingerprint>,
    /// (register number as in [`Arg::reg`], type); `None`: the call has no effect.
    pub ret: Option<(usize, String)>,
    /// Returns a pointer to this node of the calling function (or null).
    pub ret_ptr: Option<String>,
    /// Returns a class descriptor chosen by index among the manifest's `class` roles.
    pub class: bool,
    /// Writes a value of this element type where the register (number) points.
    pub out: Option<(usize, String)>,
    /// The result is chosen by the `const` address in this register.
    pub key: Option<usize>,
    /// The result is chosen by the element index in rdx: role <name> holds [`INDEXED`] values of the result type.
    pub index: bool,
}

impl Manifest {
    /// Every `class` role in order of first appearance (a class callback's value is a 1-based index into it).
    pub fn classes(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for (r, c) in self.functions.iter().flat_map(|f| &f.refs) {
            if *c && !v.contains(r) {
                v.push(r.clone());
            }
        }
        v
    }

    /// Every `const` role in order of first appearance (each holds the keyed callback's value for that address).
    pub fn consts(&self) -> Vec<String> {
        let data: Vec<&String> = self.functions.iter().flat_map(|f| &f.data).map(|d| &d.0).collect();
        let mut v: Vec<String> = Vec::new();
        for (r, c) in self.functions.iter().flat_map(|f| &f.refs) {
            if !*c && !v.contains(r) && !data.contains(&r) {
                v.push(r.clone());
            }
        }
        v
    }

    /// Slots of the node `callbacks`: (role, offset, size) for every callback result and `const` value, and the
    /// offset of each callback's first slot (manifest order; out values take one slot of up to 16 bytes).
    pub fn callback_slots(&self) -> (Vec<(String, u32, u32)>, Vec<u32>) {
        let mut slots = Vec::new();
        let mut first = Vec::new();
        let mut off = 0u32;
        for c in &self.callbacks {
            first.push(off);
            if let (true, Some((_, ty))) = (c.index, &c.ret) {
                let z = type_size(ty).unwrap();
                slots.push((c.name.clone(), off, z * INDEXED));
                off += (z * INDEXED).next_multiple_of(8) - 8;
            } else if let Some((_, ty)) = &c.ret {
                slots.push((c.name.clone(), off, type_size(ty).unwrap()));
            } else if c.ret_ptr.is_some() || c.class {
                slots.push((c.name.clone(), off, 8));
            } else if let Some((_, elem)) = &c.out {
                let (t, n) = elem.split_once('x').map(|(t, n)| (t, n.parse::<u32>().unwrap())).unwrap_or((elem.as_str(), 1));
                let z = type_size(t).unwrap();
                for k in 0..n {
                    slots.push((format!("{}{k}", c.name), off + k * z, z));
                }
                off += 8;
            }
            off += 8;
        }
        if let Some(k) = self.callbacks.iter().find(|c| c.key.is_some()) {
            let z = type_size(&k.ret.as_ref().unwrap().1).unwrap();
            for r in self.consts() {
                slots.push((r, off, z));
                off += 8;
            }
        }
        (slots, first)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Manifest {
    pub functions: Vec<FnEntry>,
    pub externs: Vec<(String, Fingerprint)>,
    pub hle: Vec<HleEntry>,
    pub callbacks: Vec<CallbackEntry>,
}

/// Native routines `rt::hle` provides, with their call shape.
/// Values an `index rdx` callback holds (element indices 0 to this minus 1; a larger index stops).
pub const INDEXED: u32 = 16;

pub const HLE_ROUTINES: &[&str] = &["atanf", "expf", "sinf", "modff", "tanf", "powf"];

/// Name of the layout node that holds a function's mutable globals (reserved for manifest nodes).
pub const GLOBALS: &str = "globals";
/// Name of the layout node that holds the results of the callbacks a function reaches (reserved).
pub const CALLBACKS: &str = "callbacks";

/// Field kind of a `global` line's type (`ptr <node>` or a value type).
pub fn global_kind(ty: &str) -> FieldKind {
    match ty.strip_prefix("ptr ") {
        Some(node) => FieldKind::Ptr(node.to_string()),
        None => FieldKind::Scalar(ty.to_string()),
    }
}

pub fn type_size(ty: &str) -> Option<u32> {
    match ty {
        "u8" => Some(1),
        "u16" => Some(2),
        "u32" | "i32" | "f32" => Some(4),
        "u64" => Some(8),
        _ => None,
    }
}

/// Element size of `<type>` or `<type>x<N>`.
pub fn elem_size(elem: &str) -> Option<u32> {
    match elem.split_once('x') {
        Some((t, n)) => Some(type_size(t)? * n.parse::<u32>().ok().filter(|&n| (1..=16).contains(&n))?),
        None => type_size(elem),
    }
}

/// Register number of `rcx`, `xmm1`, ... (see [`Arg::reg`]).
pub fn reg_number(r: &str) -> Option<usize> {
    const G: [&str; 16] = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
    if let Some(i) = G.iter().position(|g| *g == r) {
        return Some(i);
    }
    if let Some(n) = r.strip_prefix("stack").and_then(|n| n.parse::<usize>().ok()).filter(|n| (4..16).contains(n)) {
        return Some(STACK_ARG0 + n - 4);
    }
    r.strip_prefix("xmm").and_then(|n| n.parse::<usize>().ok()).filter(|&n| n < 16).map(|n| 16 + n)
}

/// [`Arg::reg`] of the first stack argument slot (`stack4`, the fifth argument; `stack5` to `stack15` follow).
pub use crate::rt::STACK_ARG0;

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

fn last(fs: &mut [FnEntry], line: usize) -> Result<&mut FnEntry, String> {
    fs.last_mut().ok_or_else(|| format!("manifest line {line}: entry before fn"))
}

fn ident(s: &str, line: usize) -> Result<String, String> {
    let ok = s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok { Ok(s.to_string()) } else { Err(format!("manifest line {line}: `{s}` is not a lower-case name")) }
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
                m.functions.push(FnEntry {
                    name: ident(w[1], n)?,
                    fp,
                    leaf: w.contains(&"leaf"),
                    callee: w.contains(&"callee"),
                    ..Default::default()
                });
            }
            "extern" if w.len() >= 4 => m.externs.push((ident(w[1], n)?, fp(&w[2..], n)?)),
            "callback" if w.len() >= 3 => {
                let (fp, mut r) = match w[2] {
                    "virtual" => (None, &w[3..]),
                    _ if w.len() >= 4 => (Some(fp(&w[2..4], n)?), &w[4..]),
                    _ => return Err(format!("manifest line {n}: cannot read `{line}`")),
                };
                let mut c = CallbackEntry { name: ident(w[1], n)?, fp, ..Default::default() };
                while !r.is_empty() {
                    r = match r {
                        ["ret", "rax", "ptr", node, more @ ..] => {
                            c.ret_ptr = Some(ident(node, n)?);
                            more
                        }
                        ["ret", "rax", "class", more @ ..] => {
                            c.class = true;
                            more
                        }
                        ["ret", reg, ty, more @ ..] => {
                            let reg = reg_number(reg).filter(|&r| r == 0 || r == 16).ok_or_else(|| format!("manifest line {n}: ret is rax or xmm0"))?;
                            type_size(ty).ok_or_else(|| format!("manifest line {n}: unknown type {ty}"))?;
                            c.ret = Some((reg, ty.to_string()));
                            more
                        }
                        ["out", reg, elem, more @ ..] => {
                            let reg = reg_number(reg).filter(|&r| r < 16).ok_or_else(|| format!("manifest line {n}: out needs a general register"))?;
                            elem_size(elem).filter(|&z| z <= 16 && z % 4 == 0).ok_or_else(|| format!("manifest line {n}: out element {elem}"))?;
                            c.out = Some((reg, elem.to_string()));
                            more
                        }
                        ["key", "rcx", more @ ..] => {
                            c.key = Some(1);
                            more
                        }
                        ["index", "rdx", more @ ..] => {
                            c.index = true;
                            more
                        }
                        _ => return Err(format!("manifest line {n}: cannot read `{line}`")),
                    };
                }
                let kinds = usize::from(c.ret.is_some()) + usize::from(c.ret_ptr.is_some()) + usize::from(c.class) + usize::from(c.out.is_some());
                if kinds > 1 || ((c.key.is_some() || c.index) && c.ret.is_none()) || (c.key.is_some() && c.index) {
                    return Err(format!("manifest line {n}: a callback has one result (a key needs ret)"));
                }
                m.callbacks.push(c);
            }
            "data" if w.len() == 3 => {
                let f = last(&mut m.functions, n)?;
                let role = ident(w[1], n)?;
                let size: u32 = w[2].parse().ok().filter(|z| (0..=4096).contains(z)).ok_or_else(|| format!("manifest line {n}: data size 0..4096"))?;
                f.refs.push((role.clone(), false));
                f.data.push((role, size));
            }
            "class" | "const" if w.len() == 2 => {
                let f = last(&mut m.functions, n)?;
                f.refs.push((ident(w[1], n)?, w[0] == "class"));
            }
            "hle" if w.len() >= 4 => {
                if !HLE_ROUTINES.contains(&w[1]) {
                    return Err(format!("manifest line {n}: no native routine {}", w[1]));
                }
                m.hle.push(HleEntry { routine: w[1].to_string(), fp: fp(&w[2..], n)? });
            }
            "arg" if w.len() == 4 => {

                let f = last(&mut m.functions, n)?;
                let reg = reg_number(w[1]).ok_or_else(|| format!("manifest line {n}: unknown register {}", w[1]))?;
                let (role, kind) = if w[2] == "ptr" {
                    (ident(w[3], n)?, ArgKind::Ptr(ident(w[3], n)?))
                } else {
                    type_size(w[2]).ok_or_else(|| format!("manifest line {n}: unknown type {}", w[2]))?;
                    (ident(w[3], n)?, ArgKind::Value(w[2].to_string()))
                };
                f.args.push(Arg { reg, role, kind });
            }
            "ret" if w.len() == 3 => {
                let f = last(&mut m.functions, n)?;
                let reg = reg_number(w[1]).filter(|&r| r == 0 || r == 16).ok_or_else(|| format!("manifest line {n}: ret is rax or xmm0"))?;
                type_size(w[2]).ok_or_else(|| format!("manifest line {n}: unknown type {}", w[2]))?;
                f.ret = Some((reg, w[2].to_string()));
            }
            "global" if w.len() == 4 && w[2] == "ptr" => {
                let f = last(&mut m.functions, n)?;
                f.globals.push((ident(w[1], n)?, format!("ptr {}", ident(w[3], n)?)));
            }
            "global" if w.len() == 3 => {
                let f = last(&mut m.functions, n)?;
                type_size(w[2]).ok_or_else(|| format!("manifest line {n}: unknown type {}", w[2]))?;
                f.globals.push((ident(w[1], n)?, w[2].to_string()));
            }
            "node" if w.len() == 2 && (w[1] == GLOBALS || w[1] == CALLBACKS) => {
                return Err(format!("manifest line {n}: node name {} is reserved", w[1]));
            }
            "node" if w.len() == 2 => {
                let f = last(&mut m.functions, n)?;
                f.nodes.push(Node { name: ident(w[1], n)?, fields: Vec::new() });
            }
            "field" | "ptr" | "array" | "vfn" => {
                let f = last(&mut m.functions, n)?;
                let node = f.nodes.last_mut().ok_or_else(|| format!("manifest line {n}: field before node"))?;
                let kind = match (w[0], w.len()) {
                    ("field", 3) => {
                        elem_size(w[2]).filter(|&z| z <= 16).ok_or_else(|| format!("manifest line {n}: unknown type {}", w[2]))?;
                        FieldKind::Scalar(w[2].to_string())
                    }
                    ("ptr", 3) => FieldKind::Ptr(ident(w[2], n)?),
                    ("vfn", 3) => FieldKind::Fn(ident(w[2], n)?),
                    ("array", 4) | ("array", 5) => {
                        elem_size(w[2]).ok_or_else(|| format!("manifest line {n}: unknown element {}", w[2]))?;
                        let stride = w[3].parse().map_err(|_| format!("manifest line {n}: bad stride"))?;
                        let counted = match w.get(4) {
                            None => false,
                            Some(&"counted") => true,
                            Some(x) => return Err(format!("manifest line {n}: unknown word {x}")),
                        };
                        FieldKind::Array { elem: w[2].to_string(), stride, counted }
                    }
                    _ => return Err(format!("manifest line {n}: cannot read `{line}`")),
                };
                node.fields.push(Field { role: ident(w[1], n)?, kind });
            }
            _ => return Err(format!("manifest line {n}: cannot read `{line}`")),
        }
    }
    let returned: Vec<String> = m.callbacks.iter().filter_map(|c| c.ret_ptr.clone()).collect();
    for f in &m.functions {
        check(f, &returned)?;
    }
    if m.callbacks.iter().filter(|c| c.key.is_some()).count() > 1 {
        return Err("only one keyed callback is supported (the `const` roles hold its values)".into());
    }
    let mut kinds: std::collections::BTreeMap<&str, bool> = std::collections::BTreeMap::new();
    for (role, class) in m.functions.iter().flat_map(|f| &f.refs) {
        if *kinds.entry(role).or_insert(*class) != *class {
            return Err(format!("{role} is a class in one function and a const in another"));
        }
    }
    let mut names = std::collections::BTreeSet::new();
    for c in &m.callbacks {
        if !names.insert(c.name.clone()) || m.functions.iter().any(|f| f.name == c.name) {
            return Err(format!("callback {} named twice", c.name));
        }
    }
    for f in &m.functions {
        for fl in f.nodes.iter().flat_map(|n| &n.fields) {
            if let FieldKind::Fn(t) = &fl.kind {
                if !m.callbacks.iter().any(|c| &c.name == t) && !m.functions.iter().any(|g| &g.name == t) {
                    return Err(format!("{}: vfn {} names no callback or function {t}", f.name, fl.role));
                }
            }
        }
    }
    Ok(m)
}

/// Roles unique within a function, every node reached from an argument, every referenced node described.
fn check(f: &FnEntry, returned: &[String]) -> Result<(), String> {
    let mut roles = std::collections::BTreeSet::new();
    // Objects a callback returns are reached from that call.
    let mut reached: Vec<String> = f.nodes.iter().filter(|n| returned.contains(&n.name)).map(|n| n.name.clone()).collect();
    for a in &f.args {
        if let ArgKind::Ptr(node) = &a.kind {
            reached.push(node.clone());
        } else if !roles.insert(a.role.clone()) {
            return Err(format!("{}: role {} used twice", f.name, a.role));
        }
    }
    for node in &f.nodes {
        for fl in &node.fields {
            if !roles.insert(fl.role.clone()) {
                return Err(format!("{}: role {} used twice", f.name, fl.role));
            }
            match &fl.kind {
                FieldKind::Ptr(child) => reached.push(child.clone()),
                FieldKind::Array { elem, stride, .. } if elem_size(elem).unwrap() > *stride => {
                    return Err(format!("{}: array {} elements are larger than the stride", f.name, fl.role));
                }
                _ => {}
            }
        }
    }
    for (role, ty) in &f.globals {
        if !roles.insert(role.clone()) {
            return Err(format!("{}: role {role} used twice", f.name));
        }
        if let FieldKind::Ptr(child) = global_kind(ty) {
            reached.push(child);
        }
    }
    for node in &f.nodes {
        if !reached.contains(&node.name) {
            return Err(format!("{}: node {} is not reached from an argument", f.name, node.name));
        }
    }
    for r in &reached {
        if f.node(r).is_none() {
            return Err(format!("{}: node {r} has no description", f.name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_manifest_parses() {
        let m = parse(ATS).unwrap();
        assert!(!m.functions.is_empty());
        assert!(m.functions.iter().all(|f| f.fp.is_some()));
    }

    #[test]
    fn nodes_args_and_checks() {
        let m = parse(
            "fn f len=4 hash=000102030405060708090a0b0c0d0e0f\n  arg rcx ptr obj\n  arg xmm1 f32 x\n  ret xmm0 f32\n  node obj\n    field k f32\n    ptr more other\n    array v f32x2 8 counted\n  node other\n    field n u32\n",
        )
        .unwrap();
        let f = &m.functions[0];
        assert_eq!(f.args[1], Arg { reg: 17, role: "x".into(), kind: ArgKind::Value("f32".into()) });
        assert_eq!(f.ret, Some((16, "f32".into())));
        assert_eq!(f.node("obj").unwrap().fields[2].kind, FieldKind::Array { elem: "f32x2".into(), stride: 8, counted: true });
        assert!(parse("fn f len=4 hash=000102030405060708090a0b0c0d0e0f\n  arg rcx ptr obj\n").is_err(), "undescribed node");
        assert!(parse("fn f len=4 hash=000102030405060708090a0b0c0d0e0f\n  arg rcx ptr o\n  node o\n    field a f32\n    field a u32\n").is_err());
        assert!(parse("fn f len=4 hash=000102030405060708090a0b0c0d0e0f\n  arg rcx ptr o\n  node o\n    array a f32x4 8\n").is_err());
    }

    #[test]
    fn data_roles_and_vector_fields() {
        let h = "fn f len=4 hash=000102030405060708090a0b0c0d0e0f\n  arg rcx ptr o\n  const k\n  data top 4\n  data table 0\n  node o\n    field q f32x4\n";
        let m = parse(h).unwrap();
        assert_eq!(m.functions[0].data, vec![("top".to_string(), 4), ("table".to_string(), 0)]);
        assert_eq!(m.functions[0].refs.len(), 3, "data roles keep the code order of the fixed addresses");
        assert_eq!(m.consts(), vec!["k".to_string()], "data roles hold no keyed value");
        assert!(parse(&h.replace("data top 4", "data top 5000")).is_err());
        assert!(parse(&h.replace("f32x4", "f32x5")).is_err(), "a field is at most 16 bytes");
    }
}
