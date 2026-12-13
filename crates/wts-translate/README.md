# wts-translate

Translates listed functions of the player's own game executable into Rust, at build time on the player's
machine. The repo holds the translator, the runtime (`src/rt.rs`) and a manifest (`manifest/ats.txt`) of
lengths, hashes and role names: no game code, bytes, addresses or patterns. `crates/wts-translated` runs it from
its build script when `ROADWRIGHT_GAME_DIR` points at an install, and builds empty (with `STATUS` saying why)
otherwise.

Pipeline, one function at a time:
1. PE reader (`src/pe.rs`): sections, exception table (chained entries merged into whole functions), base
   relocations, read-only constants. Only the code section, `.pdata`, `.reloc` and read-only data are read; any
   DRM stub section is never touched.
2. Fingerprint (`src/fingerprint.rs`): XXH3-128 over the function's bytes with RIP-relative displacements, outward
   branch and call offsets and relocated bytes zeroed, plus the length. Exactly one exception-table function must
   match. Library routines a function calls are matched at the call target.
3. Lifter (`src/lift.rs`): basic blocks; every executed instruction form must be in `SUPPORTED`, so the report's
   coverage table is the proof of coverage. `int3` blocks (assertion paths) become `Trap::Assert`.
4. Layout discovery (`src/bind.rs`): tracks pointers from the first argument to find its scalar and array fields,
   checks them against the manifest's roles, and emits the offsets only into generated code.
5. Emission (`src/emit.rs`): one Rust function per stock function; registers as locals, blocks as `match` arms,
   flags as booleans, read-only constants as literals, calls to `rt::hle` native routines.

Adding a function: write its manifest entry (`wts-translate fingerprint <exe> <rva>` prints `len` and `hash`
from private notes), name its argument roles, extend `SUPPORTED` and the emitter for any new instruction form,
and add a wrapper and an oracle test in `wts-translated`.

CLI: `cargo run --release -p wts-translate --features translator -- translate <exe>` prints the report and the
generated Rust (keep it out of the repo).
