# Reverse engineering rules (owner, 2026-12-08)

Every agent and every brief follows these. The coordinator quotes this file in each new brief.
Why: traffic took four rounds because it was specified one question at a time. The implementer coded
half-rules, and each gap only showed up when we measured (pool cap, area rules replacing lane rules,
one spawn per expiry, then 42 live vehicles against stock's 34.6).

## 1. No code before a complete spec
- A system (traffic, HUD, jobs and economy, career start, saves, GPS, chase camera, rules, sound,
  truck physics, render passes, world content) is implemented only from a spec whose header says
  `Status: COMPLETE`.
- Exception (owner 2026-12-09): after its full read, the settled rules (tagged code/data/measured) of an
  INCOMPLETE spec may be built; open rules stay stubs citing their RUN id until the check comes back. Land with
  `--no-spec "partial: <spec> <rule ids>"`. A brief names the spec file, its status and the rule ids to build.
- Do not write question-by-question specs. A new question extends the system's spec and its coverage table.

## 2. What complete means
One reader covers the whole runtime path of the system, and the spec holds:
- **Header**: system, game build, status, coverage (read/total functions), open checks, acceptance numbers.
- **Coverage table**: every function on the path from its entry points (per frame, events, load), each branch,
  and the state read or written. Each row is marked read or not read. Nothing on the path is skipped.
- **Rules**: order of operations, formulas, every constant with its unit, and data-file fields with their defaults.
- **Edge cases**: limits, failure paths, what happens at zero, empty, missing or late.
- **Source tag on every number**: `[code]` (decompiled), `[data]` (def/*.sii and other game files) or
  `[measured]` (memory, telemetry, debug console, Frida, I/O trace).
- **Worked examples**: at least one real stock case per formula, with inputs and the output measured in the
  running game. The formula must reproduce it before handoff.
- **Open items**: never a guess in prose. Each is a named runtime check (what to read, where, and how). The spec
  stays INCOMPLETE until there are none, or the owner accepts the gap in writing.
- An unread value leaves the feature off (inert or an explicit skip); never a stand-in or plausible number. `just lint` refuses new guess markers (owner, 2026-12-13).

## 3. Three sources, cross-checked
- Static: REA, or Ghidra through `A:/dev/wts-re/ghidra/dec.ps1`. Bulk passes are Rust.
- Data: the game's def and sii files, read from the player's install.
- Runtime, without rendering where possible: memwatch (`A:/dev/wts-re/memwatch`), debug console variables (for
  example `g_gps_debug_graph 1`), the telemetry SDK, Frida and I/O traces. A game window is used only when the
  picture itself is what is being measured: 640x360, 30 fps or lower, muted, one at a time, quit when done.
- Where code and measurement disagree, the measurement wins, and the code reading is redone until they agree.

## 4. No SCS code (the repo is public)
- Decompiled code, pseudo-code, addresses and byte patterns stay under `A:/dev/wts-re`. Specs carry behavior only.
- Owner 12-11: the reader and the implementer may be the same agent. Read the decompile, write the rule into the
  spec, then write our own Rust from the rule. Never copy, translate or port a decompiled function line by line.

## 5. Implementing a COMPLETE spec
- Implement the whole spec in one go, not rule by rule.
- One test per rule and per branch, named after its spec section. The worked examples are tests too.
- Checked by code: `just land-self` lands only with a `Status: COMPLETE` spec (or `--no-spec "<why>"`), and `just spec-lint` flags headers, guesses, untagged numbers and addresses.
- Acceptance compares measured numbers against stock at the same spot or save, within the spec's tolerance.
  Pictures only find defects.
- A mismatch is never tuned away. It is a spec gap: read the missing rule now (same agent), or log a reader question and work on
  something else.

## 6. Upkeep
- A new game build means re-diffing the function lists and marking each affected spec INCOMPLETE again.
- Lessons go to `docs/process.md`. A rule that code can check becomes a check in `crates/wts-lint`.
