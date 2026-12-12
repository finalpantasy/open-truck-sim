# Open Truck Sim

Open Truck Sim (formerly World Truck Sim) builds `ots` from `wts-*` crates. Start with only lines 1-26 of `docs/goal.md` (routing and project definition). Find other sections by heading. Follow its model routing within the owner's approval rules. Read the matching section before decisions on compatibility, scope, performance, milestones, reuse, test maps or publication. Work to the assigned check. Existing results stand until inputs change.

## Evidence and source rights

- Before RE or implementation read `docs/reverse-engineering.md`. Measure stock behavior from code, data or live observation. One agent may investigate and implement. Record rules and their code/data/measured origin in `A:/dev/wts-re/specs`. Unread values require measurement or a stub and reader question. Never tune to pass a test or match an image.
- Public repo. No SCS code, translated or decompiled functions, pseudocode, addresses, byte patterns or internal executable symbols. Keep decompiles and notes in `A:/dev/wts-re`. Write original Rust from behavior. Never port line by line. Cite public format sources (SCS wiki, open parsers, SCS Blender Tools). Write our own GLSL and never paste their Python.
- Generate fixtures, read them from the player's install at test time or use oracle input/output rows containing behavior only. For RE methods read `docs/goal.md#research-tools`.

## Quality

- Match stock visuals, truck behavior and content. Improve frame rate, load time and distance without changing the picture at stock settings. Wait for side-by-side and telemetry parity before new effects.
- Before performance/rendering work read `docs/research/README.md` and update the relevant row the day you test. No main-thread blocking or in-frame heap allocation. Use Tracy zones everywhere. Report release frame times. Route regressions fail unless the owner accepts the trade.
- List every visible defect by position first, comparing the same spot in stock. Check surfaces, seams, floating or buried objects, flicker, pop-in, aliasing and lighting. Call a render good only with zero defects. Pictures find and verify defects. Implement measured spec rules. Never guess factors, UVs or flips. Missing spec? Stop that fix and ask the coordinator.

## Execution

- Release Rust for repo code. Use the fastest suitable one-off tool. Python is allowed for faster scratch work only, never waiting on stdin. Ghidra scripts use Java. Find paths with `ds search <words> --agent`. Never scan from `/`.
- Before builds, tests, shots or driving, read `docs/goal.md#build-and-run`. Use the queue for builds and `ots`, hidden and muted. Real games only through Roadwright's runner with a separate home under `run/`. Never use the owner's profiles. No exclusive GPU. Previews at most 1280 px.
- Heavy jobs use BelowNormal, 10 minutes max except the approved 20-minute land build. Kill only your own PIDs. Preserve shared cook caches under `A:/dev/cache`. Clean up your test outputs, target directories and worktrees.
- Workers and coordinators read `docs/goal.md#workers-and-the-coordinator` before starting. Respect file ownership and use the prescribed branch, spec, gate and reporting steps. Only ongoing queue assignments take another item. A bounded request ends at its check.
- Only commit or land when authorized. Small steps. No worker pushes. Only the coordinator may publish with `just publish` when the owner requests it. Never `git push origin main`. No Slack.
- `just lint` checks source rights, Rust-only repo tools, parser citations, paths, build config, links and the root budget. Use `just land-gate` for the scoped land checks without landing. For authorized landing read the worker section first.

## Process

Record wasted work and the fix in one dated line in `docs/process.md`. The same day, turn a shared lesson into a check in `crates/wts-lint` or a test where possible, otherwise one line here. Speed up repeated or over-30-second tools and report both timings. Save useful facts absent from code in the owner's `projects/world-truck-sim/` memory.
