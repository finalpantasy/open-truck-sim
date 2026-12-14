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
   branch and call offsets and relocated bytes zeroed, plus the length. Exactly one function must match: an
   exception-table function, or for a `leaf` entry (no unwind data) an aligned start after padding. Library
   routines (`hle`: atanf, expf, sinf, tanf, modff, powf), untranslated stock routines (`extern`), routines whose result the
   caller supplies (`callback`) and other listed functions (`callee`) are matched at
   the call target.
3. Lifter (`src/lift.rs`): basic blocks; every executed instruction form must be in `SUPPORTED`, so the report's
   coverage table is the proof of coverage. `int3` blocks (assertion paths) become `Trap::Assert`.
4. Layout discovery (`src/bind.rs`): follows the pointer arguments (and through direct calls) to find each
   object's scalar, pointer and array fields (array strides and element counts), checks them against the
   manifest's nodes and roles in offset order, and emits the offsets only into generated code.
   `WTS_TRANSLATE_EXPLAIN=1` prints the discovered object graph to stderr while writing an entry.
5. Emission (`src/emit.rs`): one Rust function per stock function (`f(mem, regs)` on a fresh stack and
   `f_in(frame, regs)` for translated callers); registers as locals, blocks as `match` arms, flags as booleans,
   read-only constants as literals. Calls go to `rt::hle` native routines, to other translated functions, or stop
   with `Trap::Unmodelled` (`extern`). A load from a writable section is refused unless the manifest names it with
   `global`: it then reads the layout node `globals`, an input of the call; stores to globals stay refused. A
   `global <role> ptr <node>` holds a pointer the binder follows like a pointer field (the call links it to <node>).
   A callee may read globals too: every global has one slot for the whole manifest, at a fixed address. A
   `callback` is a stock routine whose result the caller supplies by role (node `callbacks`, fixed address); a
   virtual call reads its vtable slot and runs the callback or translated function whose token a `vfn` field put
   there, and stops with `Trap::Unmodelled` on any other value. A pointer passed on the stack and a field chosen
   between two offsets by a flag are followed by discovery (stack slots and two-valued pointers). A call maps only
   the field ranges of each object. A pointer that walks an array (loaded, then advanced in a loop) is an element of
   it; a `cmov` between a zeroed register and a pointer is either value. A callback may return a pointer to one of
   the caller's objects (`ret rax ptr <node>`), a class descriptor (`ret rax class`, the parent links a check walks
   are read from the executable) or values written through a pointer (`out`). Read-only data the code takes the
   address of (`data <role> <bytes>`) is mapped for the call from the executable; `data <role> 0` names an address in
   a writable section and maps nothing, so a read there stops.
6. Typed wrappers (`src/typed.rs`): one struct per manifest function with a field per value argument, scalar,
   array and global, named by role, and `call()`, generated from the manifest alone (they exist, returning
   `None`, without a game).
   The `Call` they build has fixed memory (`rt::ArenaMem`, no heap), so `wts-translated::live` can run translated
   functions inside the allocation-guarded simulation tick; `wts-drive/src/translated.rs` holds one switch point per
   function (translated with a game, our clean rule without).

Entry arguments beyond the fourth sit on the caller's stack: `arg stack4 <type> <role>` (up to `stack15`) is a value argument, `arg stack4 ptr <node>` a pointer the binder follows (`Regs::stack`, written above the return address at entry).

Instruction self-test (`src/selftest.rs`): hand-encoded cases (our own encodings from the instruction-set
manuals) in a synthetic image, one or more per form in `SUPPORTED` (checked by a unit test).
`wts-translated/tests/selftest.rs` runs them against worked values on every build.

Adding a function: `wts-translate forms <exe> <rva> [len]` lists its instruction forms (`!` = unsupported) and
`wts-translate fingerprint <exe> <rva> [len]` prints `len` and `hash` (addresses come from private notes). Write
the manifest entry, name its roles with the help of `WTS_TRANSLATE_EXPLAIN`, add any new form to `SUPPORTED`,
the emitter and a self-test case, then an oracle test in `wts-translated/tests`.

CLI: `cargo run --release -p wts-translate --features translator -- translate <exe> [--manifest <file>]` prints
the report and the generated Rust (keep it out of the repo).
