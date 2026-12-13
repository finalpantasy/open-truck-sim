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

    /// The mutable globals `l` reads (RIP-relative operands in a writable section) in the order of their first read,
    /// with the read size; checked against the manifest's `global` lines.
    fn global_reads(pe: &Pe, f: &manifest::FnEntry, l: &lift::Lifted) -> Result<Vec<(u64, u32)>, String> {
        use iced_x86::OpKind;
        let mut seen: Vec<(u64, u32)> = Vec::new();
        for blk in l.blocks.iter().filter(|b| !matches!(b.end, lift::End::Trap)) {
            for ins in &blk.insns {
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

    /// Where a [`crate::rt::Call`] holds each global `seen` lists (address -> slot address): slot `i` of the layout node
    /// `globals`, which discovery bound (or, for `raw` self-test images, which is added here with value slots only).
    /// Stores and address-taking stay refused by the emitter.
    fn bind_globals(f: &manifest::FnEntry, seen: &[(u64, u32)], found: &mut bind::Found, raw: bool) -> HashMap<u64, u64> {
        let mut out = HashMap::new();
        if seen.is_empty() {
            return out;
        }
        if !raw {
            let gi = found.node_index(manifest::GLOBALS) as u64;
            for (i, (va, _)) in seen.iter().enumerate() {
                out.insert(*va, crate::rt::NODE_BASE + gi * crate::rt::NODE_STEP + i as u64 * 8);
            }
            return out;
        }
        let gi = found.nodes.len() as u64;
        let mut fields = Vec::new();
        for (i, ((va, size), (role, _))) in seen.iter().zip(&f.globals).enumerate() {
            let off = i as u32 * 8;
            fields.push(bind::FoundField { role: role.clone(), off, size: *size, kind: bind::FoundKind::Scalar });
            out.insert(*va, crate::rt::NODE_BASE + gi * crate::rt::NODE_STEP + off as u64);
        }
        found.nodes.push(bind::FoundNode { name: manifest::GLOBALS.into(), size: seen.len() as u32 * 8, fields });
        out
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

        let mut code = String::from("use wts_translate::rt::*;\n\n");
        for f in &m.functions {
            let va = at[&f.name];
            let l = &lifted[&va];
            let seen = global_reads(&pe, f, l)?;
            let vas: Vec<u64> = seen.iter().map(|g| g.0).collect();
            let mut found = if raw { bind::Found { nodes: Vec::new() } } else { bind::discover(&lifted, l, f, &vas)? };
            let globals = bind_globals(f, &seen, &mut found, raw);
            code += &emit::function(&pe, f, l, &calls, &found, &globals)?;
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
            for t in &l.calls {
                match &calls[t] {
                    Target::Hle(r) => natives.push(r.clone()),
                    Target::Fn(n) => direct.push(n.clone()),
                    Target::Extern => externs += 1,
                }
            }
            for v in [&mut natives, &mut direct] {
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
            writeln!(report, "  coverage (instruction form: count):").unwrap();
            for (k, v) in &l.coverage {
                writeln!(report, "    {k}: {v}").unwrap();
            }
        }
        Ok(Output { code, report })
    }
}
