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
mod translate_impl {
    use std::collections::HashMap;
    use std::fmt::Write as _;

    use crate::{bind, emit, fingerprint, lift, manifest, pe::Pe};

    /// Generated Rust plus a plain-text report (fingerprint matches, coverage table, native routines).
    pub struct Output {
        pub code: String,
        pub report: String,
    }

    /// Path of the Windows executable inside a game folder.
    pub const EXE_IN_GAME_DIR: &str = "bin/win_x64/amtrucks.exe";

    /// Translate every function the manifest lists. Fails, naming the function, when a fingerprint has no
    /// match or more than one, when the code uses an instruction the lifter lacks, or when a callee is unknown.
    pub fn translate(exe: &[u8], manifest_text: &str) -> Result<Output, String> {
        let pe = Pe::parse(exe)?;
        let relocs = pe.relocations()?;
        let m = manifest::parse(manifest_text)?;
        let mut code = String::from("use wts_translate::rt::*;\n\n");
        let mut report = String::new();
        for f in &m.functions {
            let fp = f.fp.ok_or_else(|| format!("{}: no fingerprint in the manifest", f.name))?;
            let hits = fingerprint::find(&pe, fp, &relocs)?;
            if hits.len() != 1 {
                return Err(format!("{}: {} functions match its fingerprint (need exactly 1)", f.name, hits.len()));
            }
            let rva = hits[0];
            let l = lift::lift(&pe, rva, fp.len)?;
            let mut hle = HashMap::new();
            for &t in &l.calls {
                let trva = (t - pe.image_base) as u32;
                let mut names = Vec::new();
                for h in &m.hle {
                    if pe.slice(trva, h.fp.len as usize).is_some()
                        && fingerprint::fingerprint(&pe, trva, h.fp.len, &relocs)? == h.fp
                    {
                        names.push(h.routine.clone());
                    }
                }
                match names.as_slice() {
                    [one] => {
                        hle.insert(t, one.clone());
                    }
                    [] => return Err(format!("{}: calls a routine the manifest does not list", f.name)),
                    _ => return Err(format!("{}: a callee matches several native routines", f.name)),
                }
            }
            let found = bind::discover(&l, f)?;
            code += &emit::function(&pe, &f.name, &l, &hle, &found)?;
            let lifted: usize = l.coverage.values().sum();
            writeln!(report, "{}: fingerprint {} ({} bytes) matched 1 function", f.name, fp.hex(), fp.len).unwrap();
            writeln!(
                report,
                "  {} blocks, {} instructions lifted, {} assertion blocks ({} instructions) emitted as Trap::Assert",
                l.blocks.len(),
                lifted,
                l.trap_blocks,
                l.trap_insns
            )
            .unwrap();
            let mut natives: Vec<_> = hle.values().cloned().collect();
            natives.sort();
            natives.dedup();
            writeln!(report, "  native routines: {}", natives.join(", ")).unwrap();
            writeln!(report, "  coverage (instruction form: count):").unwrap();
            for (k, v) in &l.coverage {
                writeln!(report, "    {k}: {v}").unwrap();
            }
        }
        Ok(Output { code, report })
    }
}
