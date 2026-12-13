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
                if !mem || ins.memory_base() != iced_x86::Register::RIP {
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

    /// The callbacks (manifest index) `l` and the translated functions it calls reach, in manifest order.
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
        for &i in reach {
            if let Some((_, ty)) = &m.callbacks[i].ret {
                let size = manifest::type_size(ty).unwrap();
                fields.push(bind::FoundField { role: m.callbacks[i].name.clone(), off: i as u32 * 8, size, kind: bind::FoundKind::Scalar });
            }
        }
        if !fields.is_empty() {
            let top = fields.iter().map(|f| f.off + 8).max().unwrap();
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
                    if matches(c.fp)? {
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

        let mut code = String::from("use wts_translate::rt::*;\n\n");
        for f in &m.functions {
            let va = at[&f.name];
            let l = &lifted[&va];
            let seen = &reads[&f.name];
            let gs: Vec<(u64, u32)> = seen.iter().map(|g| (g.0, slots[&g.0])).collect();
            let mut found = if raw { bind::Found { nodes: Vec::new() } } else { bind::discover(&lifted, l, f, &gs)? };
            let globals = bind_globals(f, seen, &slots, &mut found, raw);
            let mut reach = Vec::new();
            callbacks_of(l, &lifted, &calls, &at, &mut reach, 0);
            bind_callbacks(m, &reach, &mut found);
            code += &emit::function(&pe, f, l, &calls, &found, &globals, m)?;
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
