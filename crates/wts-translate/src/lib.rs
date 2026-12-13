//! Stock-function translator: finds functions in the player's own game executable by fingerprint and emits
//! Rust for them at build time on the player's machine. This repo holds the translator, the runtime and a
//! manifest of lengths, hashes and role names; no game code, addresses or byte patterns. See `README.md`.
//!
//! The runtime ([`rt`]) is always built. The translator itself (PE reader, fingerprints, lifter, emitter)
//! needs the `translator` feature, which build scripts and the command-line tool enable.

pub mod rt;

#[cfg(feature = "translator")]
pub mod bind;
#[cfg(feature = "translator")]
pub mod emit;
#[cfg(feature = "translator")]
pub mod fingerprint;
#[cfg(feature = "translator")]
pub mod lift;
#[cfg(feature = "translator")]
pub mod manifest;
#[cfg(feature = "translator")]
pub mod pe;

#[cfg(feature = "translator")]
pub use translate_impl::*;
#[cfg(feature = "translator")]
pub mod selftest;
#[cfg(feature = "translator")]
pub mod typed;

#[cfg(feature = "translator")]
mod translate_impl {
    use std::collections::{BTreeMap, HashMap};
    use std::fmt::Write as _;

    use crate::emit::Target;
    use crate::{bind, emit, fingerprint, lift, manifest, pe::Pe};

    /// Generated Rust plus a plain-text report (fingerprint matches, coverage table, native routines, calls).
    pub struct Output {
        pub code: String,
        pub report: String,
    }

    /// Path of the Windows executable inside a game folder.
    pub const EXE_IN_GAME_DIR: &str = "bin/win_x64/amtrucks.exe";

    /// Translate every function the manifest lists. Fails, naming the function, when a fingerprint has no
    /// match or more than one, when the code uses an instruction the lifter lacks, when a callee is unknown, or
    /// when the code's fields do not match the manifest's roles.
    pub fn translate(exe: &[u8], manifest_text: &str) -> Result<Output, String> {
        let m = manifest::parse(manifest_text)?;
        translate_manifest(exe, &m, false)
    }

    /// The mutable globals `l` reads (RIP-relative operands in a writable section), and those of the translated
    /// functions it calls, in the order of their first read with the read size.
    fn global_reads_of(
        pe: &Pe,
        l: &lift::Lifted,
        lifted: &HashMap<u64, lift::Lifted>,
        calls: &HashMap<u64, Target>,
        at: &BTreeMap<String, u64>,
        seen: &mut Vec<(u64, u32)>,
        depth: u32,
    ) -> Result<(), String> {
        use iced_x86::{Code, OpKind};
        if depth > 8 {
            return Err("direct calls nest deeper than 8".into());
        }
        for blk in l.blocks.iter().filter(|b| !matches!(b.end, lift::End::Trap)) {
            for ins in &blk.insns {
                if ins.code() == Code::Call_rel32_64 {
                    if let Some(Target::Fn(n)) = calls.get(&ins.near_branch_target()) {
                        global_reads_of(pe, &lifted[&at[n]], lifted, calls, at, seen, depth + 1)?;
                    }
                    continue;
                }
                let mem = (0..ins.op_count()).any(|i| ins.op_kind(i) == OpKind::Memory);
                // `lea` takes an address (a `class` or `const` role), it reads nothing.
                if !mem || ins.memory_base() != iced_x86::Register::RIP || ins.mnemonic() == iced_x86::Mnemonic::Lea {
                    continue;
                }
                let va = ins.ip_rel_memory_address();
                let rva = va.checked_sub(pe.image_base).ok_or("address below the image")? as u32;
                if pe.section_of(rva).is_some_and(|s| s.writable()) && !seen.iter().any(|s| s.0 == va) {
                    seen.push((va, ins.memory_size().size() as u32));
                }
            }
        }
        Ok(())
    }

    /// [`global_reads_of`] checked against the manifest's `global` lines of `f`.
    fn global_reads(
        pe: &Pe,
        f: &manifest::FnEntry,
        l: &lift::Lifted,
        lifted: &HashMap<u64, lift::Lifted>,
        calls: &HashMap<u64, Target>,
        at: &BTreeMap<String, u64>,
    ) -> Result<Vec<(u64, u32)>, String> {
        let mut seen = Vec::new();
        global_reads_of(pe, l, lifted, calls, at, &mut seen, 0).map_err(|e| format!("{}: {e}", f.name))?;
        if seen.len() != f.globals.len() {
            return Err(format!("{}: the code reads {} mutable globals (writable section), the manifest names {}", f.name, seen.len(), f.globals.len()));
        }
        for ((_, size), (role, ty)) in seen.iter().zip(&f.globals) {
            let want = if ty.starts_with("ptr ") { Some(8) } else { manifest::type_size(ty) };
            if want != Some(*size) {
                return Err(format!("{}: global {role} is read as {size} bytes, the manifest says {ty}", f.name));
            }
        }
        Ok(seen)
    }

    /// The callbacks (manifest index) `l` and the translated functions it calls reach, in manifest order: direct
    /// calls, and the targets of the `vfn` slots of `f`'s objects (`m`, `f` given at the top level).
    fn callbacks_of(l: &lift::Lifted, lifted: &HashMap<u64, lift::Lifted>, calls: &HashMap<u64, Target>, at: &BTreeMap<String, u64>, out: &mut Vec<usize>, depth: u32) {
        if depth > 8 {
            return;
        }
        for t in &l.calls {
            match calls.get(t) {
                Some(Target::Callback(i)) if !out.contains(i) => out.push(*i),
                Some(Target::Fn(n)) => callbacks_of(&lifted[&at[n]], lifted, calls, at, out, depth + 1),
                _ => {}
            }
        }
        out.sort();
    }

    fn vfn_callbacks(m: &manifest::Manifest, f: &manifest::FnEntry, out: &mut Vec<usize>) {
        for fl in f.nodes.iter().flat_map(|n| &n.fields) {
            if let manifest::FieldKind::Fn(t) = &fl.kind {
                if let Some(i) = m.callbacks.iter().position(|c| &c.name == t) {
                    if !out.contains(&i) {
                        out.push(i);
                    }
                }
            }
        }
        out.sort();
    }

    /// Fixed addresses `l` takes with a RIP-relative `lea` (not in assertion blocks), unique, in code order.
    fn lea_refs(l: &lift::Lifted) -> Vec<u64> {
        let mut v = Vec::new();
        for ins in l.blocks.iter().filter(|b| b.end != lift::End::Trap).flat_map(|b| &b.insns) {
            if ins.mnemonic() == iced_x86::Mnemonic::Lea && ins.memory_base() == iced_x86::Register::RIP && !v.contains(&ins.ip_rel_memory_address()) {
                v.push(ins.ip_rel_memory_address());
            }
        }
        v
    }

    /// Loads that walk a class descriptor's parent link: `mov r,[r+d]` in a block that loops back while `r` is not
    /// null (instruction address, displacement).
    fn class_walks(l: &lift::Lifted) -> Vec<(u64, i64)> {
        use iced_x86::{Code, Register};
        let mut v = Vec::new();
        for b in &l.blocks {
            let lift::End::Cond { cc: iced_x86::ConditionCode::ne, taken, .. } = b.end else { continue };
            if taken > b.start {
                continue;
            }
            for ins in &b.insns {
                if ins.code() == Code::Mov_r64_rm64
                    && ins.memory_index() == Register::None
                    && ins.memory_base() != Register::RIP
                    && ins.memory_base() == ins.op0_register()
                {
                    v.push((ins.ip(), ins.memory_displacement64() as i64));
                }
            }
        }
        v
    }

    /// Where a [`crate::rt::Call`] holds each global `seen` lists (address -> slot address in the node `globals` at
    /// its fixed address; `slots` gives each global's manifest-wide slot). For `raw` self-test images the node is
    /// added here with value slots only. Stores and address-taking stay refused by the emitter.
    fn bind_globals(f: &manifest::FnEntry, seen: &[(u64, u32)], slots: &HashMap<u64, u32>, found: &mut bind::Found, raw: bool) -> HashMap<u64, u64> {
        let mut out = HashMap::new();
        if seen.is_empty() {
            return out;
        }
        for (va, _) in seen {
            out.insert(*va, crate::rt::GLOBALS_ADDR + slots[va] as u64 * 8);
        }
        if raw {
            let mut fields = Vec::new();
            for ((va, size), (role, _)) in seen.iter().zip(&f.globals) {
                fields.push(bind::FoundField { role: role.clone(), off: slots[va] * 8, size: *size, kind: bind::FoundKind::Scalar });
            }
            let top = fields.iter().map(|f| f.off + 8).max().unwrap_or(16);
            found.nodes.push(bind::FoundNode { name: manifest::GLOBALS.into(), size: top.next_multiple_of(16), fields });
        }
        out
    }

    /// Add the node `callbacks` (one slot per callback with a result, at `8 * manifest index`) to `found`.
    fn bind_callbacks(m: &manifest::Manifest, reach: &[usize], found: &mut bind::Found) {
        let mut fields = Vec::new();
        let (slots, first) = m.callback_slots();
        let consts = m.consts();
        for &i in reach {
            let c = &m.callbacks[i];
            for (role, off, size) in &slots {
                let own = *off >= first[i] && first.get(i + 1).is_none_or(|n| off < n) && !consts.contains(role);
                let keyed = c.key.is_some() && consts.contains(role);
                if own || keyed {
                    fields.push(bind::FoundField { role: role.clone(), off: *off, size: *size, kind: bind::FoundKind::Scalar });
                }
            }
        }
        fields.sort_by_key(|f| f.off);
        if !fields.is_empty() {
            let top = fields.iter().map(|f| f.off + f.size.max(8)).max().unwrap();
            found.nodes.push(bind::FoundNode { name: manifest::CALLBACKS.into(), size: top.next_multiple_of(16), fields });
        }
    }

    /// [`translate`] over a parsed manifest; `raw` skips layout discovery (self-test images, whose functions
    /// work on registers and a test-mapped memory directly).
    pub fn translate_manifest(exe: &[u8], m: &manifest::Manifest, raw: bool) -> Result<Output, String> {
        let pe = Pe::parse(exe)?;
        let relocs = pe.relocations()?;
        let by_name: HashMap<&str, &manifest::FnEntry> = m.functions.iter().map(|f| (f.name.as_str(), f)).collect();
        let fp_of = |f: &manifest::FnEntry| f.fp.ok_or_else(|| format!("{}: no fingerprint in the manifest", f.name));

        // Top-level functions by fingerprint.
        let mut at: BTreeMap<String, u64> = BTreeMap::new();
        let mut queue: Vec<(String, u64)> = Vec::new();
        for f in m.functions.iter().filter(|f| !f.callee) {
            let fp = fp_of(f)?;
            let hits = if f.leaf { fingerprint::find_leaf(&pe, fp, &relocs)? } else { fingerprint::find(&pe, fp, &relocs)? };
            if hits.len() != 1 {
                return Err(format!("{}: {} functions match its fingerprint (need exactly 1)", f.name, hits.len()));
            }
            queue.push((f.name.clone(), pe.image_base + hits[0] as u64));
        }

        // Lift, then classify every call target: native routine, extern, or another translated function.
        let mut lifted: HashMap<u64, lift::Lifted> = HashMap::new();
        let mut calls: HashMap<u64, Target> = HashMap::new();
        let mut report = String::new();
        while let Some((name, va)) = queue.pop() {
            if let Some(&old) = at.get(&name) {
                if old != va {
                    return Err(format!("{name}: called at two different addresses (identical copies are not merged)"));
                }
                continue;
            }
            let f = by_name[name.as_str()];
            let fp = fp_of(f)?;
            let rva = (va - pe.image_base) as u32;
            if fingerprint::fingerprint(&pe, rva, fp.len, &relocs)? != fp {
                return Err(format!("{name}: the call target does not match its fingerprint"));
            }
            let l = lift::lift(&pe, rva, fp.len).map_err(|e| format!("{name}: {e}"))?;
            for &t in &l.calls {
                if calls.contains_key(&t) {
                    continue;
                }
                let trva = (t - pe.image_base) as u32;
                let matches = |fp: fingerprint::Fingerprint| -> Result<bool, String> {
                    Ok(pe.slice(trva, fp.len as usize).is_some() && fingerprint::fingerprint(&pe, trva, fp.len, &relocs)? == fp)
                };
                let mut found: Vec<Target> = Vec::new();
                for h in &m.hle {
                    if matches(h.fp)? {
                        found.push(Target::Hle(h.routine.clone()));
                    }
                }
                for (_, fp) in &m.externs {
                    if matches(*fp)? {
                        found.push(Target::Extern);
                    }
                }
                for (i, c) in m.callbacks.iter().enumerate() {
                    if c.fp.map(matches).transpose()?.unwrap_or(false) {
                        found.push(Target::Callback(i));
                    }
                }
                for g in &m.functions {
                    if matches(fp_of(g)?)? {
                        found.push(Target::Fn(g.name.clone()));
                    }
                }
                match found.as_slice() {
                    [one] => {
                        if let Target::Fn(callee) = one {
                            queue.push((callee.clone(), t));
                        }
                        calls.insert(t, one.clone());
                    }
                    [] => return Err(format!("{name}: calls a routine the manifest does not list")),
                    _ => return Err(format!("{name}: a callee matches several manifest entries")),
                }
            }
            at.insert(name, va);
            lifted.insert(va, l);
        }
        for f in &m.functions {
            if !at.contains_key(&f.name) {
                return Err(format!("{}: listed as a callee but no translated function calls it", f.name));
            }
        }

        // Manifest-wide slots of the mutable globals (so a translated callee reads a global at one place whoever
        // calls it): in manifest order, each function's globals in the order of first read.
        let mut slots: HashMap<u64, u32> = HashMap::new();
        let mut reads: HashMap<String, Vec<(u64, u32)>> = HashMap::new();
        for f in &m.functions {
            let seen = global_reads(&pe, f, &lifted[&at[&f.name]], &lifted, &calls, &at)?;
            let mut last = None;
            for (va, _) in &seen {
                let n = slots.len() as u32;
                let s = *slots.entry(*va).or_insert(n);
                if last.is_some_and(|l| s < l) {
                    return Err(format!("{}: reads its globals in another order than an earlier function", f.name));
                }
                last = Some(s);
            }
            reads.insert(f.name.clone(), seen);
        }

        // Fixed addresses the code takes (`class` and `const` roles, one address per role across the manifest), the
        // class parent links read from the executable, and the loads that walk them.
        let mut role_addr: BTreeMap<String, u64> = BTreeMap::new();
        let mut refs: HashMap<String, Vec<u64>> = HashMap::new();
        let mut walks: HashMap<String, Vec<u64>> = HashMap::new();
        let mut link: Option<i64> = None;
        let mut data: HashMap<String, Vec<(u64, &[u8])>> = HashMap::new();
        for f in &m.functions {
            let l = &lifted[&at[&f.name]];
            let seen = lea_refs(l);
            if seen.len() != f.refs.len() {
                return Err(format!("{}: the code takes {} fixed addresses, the manifest names {} (class/const)", f.name, seen.len(), f.refs.len()));
            }
            for (va, (role, class)) in seen.iter().zip(&f.refs) {
                if let Some((_, z)) = f.data.iter().find(|d| &d.0 == role && d.1 > 0) {
                    let b = pe.const_bytes(*va, *z as usize).map_err(|e| format!("{}: data {role}: {e}", f.name))?;
                    data.entry(f.name.clone()).or_default().push((*va, b));
                }
                if role_addr.insert(role.clone(), *va).is_some_and(|old| old != *va) {
                    return Err(format!("{}: {role} is another address than in an earlier function", f.name));
                }
                if *class {
                    pe.const_bytes(*va, 8).map_err(|e| format!("{}: class {role}: {e}", f.name))?;
                }
            }
            if f.refs.iter().any(|r| r.1) {
                let w = class_walks(l);
                for &(_, d) in &w {
                    if link.is_some_and(|k| k != d) {
                        return Err(format!("{}: class parent links at two offsets", f.name));
                    }
                    link = Some(d);
                }
                walks.insert(f.name.clone(), w.iter().map(|x| x.0).collect());
            }
            refs.insert(f.name.clone(), seen);
        }
        let mut code = String::from("use wts_translate::rt::*;\n\n");
        let classes = m.classes();
        let mut parents: BTreeMap<u64, u64> = BTreeMap::new();
        if let Some(d) = link {
            for r in &classes {
                let mut p = role_addr[r];
                for _ in 0..64 {
                    if p == 0 || parents.contains_key(&p) {
                        break;
                    }
                    let b = pe.const_bytes(p.wrapping_add(d as u64), 8).map_err(|e| format!("class {r}: parent link: {e}"))?;
                    let q = u64::from_le_bytes(b.try_into().unwrap());
                    parents.insert(p, q);
                    p = q;
                }
            }
        }
        code += "/// Parent link of a class descriptor (read from the executable at translation time).\n#[allow(dead_code)]\nfn class_parent(a: u64) -> Result<u64, Trap> {\n    match a {\n";
        for (a, p) in &parents {
            writeln!(code, "        {a:#x} => Ok({p:#x}),").unwrap();
        }
        code += "        _ => Err(Trap::Unmodelled),\n    }\n}\n\n/// Class descriptor of a class callback's value (1-based manifest `class` index, 0 null).\n#[allow(dead_code)]\nfn class_addr(i: u64) -> Result<u64, Trap> {\n    match i {\n        0 => Ok(0),\n";
        for (i, r) in classes.iter().enumerate() {
            if let Some(a) = role_addr.get(r) {
                writeln!(code, "        {} => Ok({a:#x}),", i + 1).unwrap();
            }
        }
        code += "        _ => Err(Trap::Unmodelled),\n    }\n}\n\n";
        for (i, r) in classes.iter().enumerate() {
            writeln!(code, "/// Value of a class callback that returns `{r}`.\npub const CLASS_{}: u64 = {};\n", r.to_uppercase(), i + 1).unwrap();
        }
        let consts: Vec<(u64, String)> = m.consts().into_iter().filter_map(|r| role_addr.get(&r).map(|a| (*a, r))).collect();
        for f in &m.functions {
            let va = at[&f.name];
            let l = &lifted[&va];
            let seen = &reads[&f.name];
            let gs: Vec<(u64, u32)> = seen.iter().map(|g| (g.0, slots[&g.0])).collect();
            let mut found = if raw { bind::Found { nodes: Vec::new() } } else { bind::discover(&lifted, l, f, &gs, &calls, m)? };
            let globals = bind_globals(f, seen, &slots, &mut found, raw);
            let mut reach = Vec::new();
            callbacks_of(l, &lifted, &calls, &at, &mut reach, 0);
            vfn_callbacks(m, f, &mut reach);
            bind_callbacks(m, &reach, &mut found);
            let ex = emit::Extra { refs: &refs[&f.name], walks: walks.get(&f.name).map(|v| v.as_slice()).unwrap_or(&[]), consts: &consts, data: data.get(&f.name).map(|v| v.as_slice()).unwrap_or(&[]) };
            code += &emit::function(&pe, f, l, &calls, &found, &globals, m, &ex)?;
            let fp = fp_of(f)?;
            let lifted_n: usize = l.coverage.values().sum();
            writeln!(
                report,
                "{}: fingerprint {} ({} bytes){} matched 1 function",
                f.name,
                fp.hex(),
                fp.len,
                if f.leaf { " leaf" } else if f.callee { " at its call" } else { "" }
            )
            .unwrap();
            writeln!(
                report,
                "  {} blocks, {} instructions lifted, {} assertion blocks ({} instructions) emitted as Trap::Assert",
                l.blocks.len(),
                lifted_n,
                l.trap_blocks,
                l.trap_insns
            )
            .unwrap();
            let mut natives: Vec<String> = Vec::new();
            let mut direct: Vec<String> = Vec::new();
            let mut externs = 0;
            let mut callbacks: Vec<String> = Vec::new();
            for t in &l.calls {
                match &calls[t] {
                    Target::Hle(r) => natives.push(r.clone()),
                    Target::Fn(n) => direct.push(n.clone()),
                    Target::Extern => externs += 1,
                    Target::Callback(i) => callbacks.push(m.callbacks[*i].name.clone()),
                }
            }
            for v in [&mut natives, &mut direct, &mut callbacks] {
                v.sort();
                v.dedup();
            }
            writeln!(report, "  native routines: {}", natives.join(", ")).unwrap();
            if !direct.is_empty() {
                writeln!(report, "  calls translated: {}", direct.join(", ")).unwrap();
            }
            if externs > 0 {
                writeln!(report, "  calls not translated (Trap::Unmodelled): {externs}").unwrap();
            }
            if !callbacks.is_empty() {
                writeln!(report, "  callbacks (result from the caller): {}", callbacks.join(", ")).unwrap();
            }
            let vcalls: usize = l.blocks.iter().filter(|b| b.end != lift::End::Trap).flat_map(|b| &b.insns).filter(|i| i.code() == iced_x86::Code::Call_rm64).count();
            if vcalls > 0 {
                writeln!(report, "  virtual calls (resolved by vtable role, else Trap::Unmodelled): {vcalls}").unwrap();
            }
            writeln!(report, "  coverage (instruction form: count):").unwrap();
            for (k, v) in &l.coverage {
                writeln!(report, "    {k}: {v}").unwrap();
            }
        }
        Ok(Output { code, report })
    }
}
