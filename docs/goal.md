# Open Truck Sim: the goal

Set by the owner on 2026-12-04. Start with routing and the project definition. Read the relevant sections below for the assigned work.

## Model routing for OTS

The coordinator reviews and integrates changes. Assign independent, bounded
work in separate checkouts. Work inline when that shortens the path to a verified fix.

- **Sol High** (`gpt-6.2-sol`, high) is the default for substantial engineering,
  debugging and technical investigations.
- **Luna Max** (`gpt-6-luna`, max) handles bounded implementation, tests and
  repetitive work with clear acceptance criteria.
- **Astra** (`gpt-6.3-astra`, low) is reserved for exceptionally difficult
  problems. Never select it automatically. Ask the owner for explicit approval per request under the global model policy.

## What it is

A new truck-driving engine written in Rust that plays the content from the player's own
American Truck Simulator and Euro Truck Simulator 2 installs: maps, trucks, trailers, models,
textures, sound. It is a reimplementation, the way OpenMW is for Morrowind. The repo holds no SCS code. SCS's files are the input. Where a stock rule must match
exactly, the public translator (`wts-translate`, owner decision 2026-12-13) rebuilds that function
from the player's own executable at build time; everything else is ours.

The bar: peak performance and better graphics than any driving game, on every CPU core and
fully GPU-driven.

## How the compatibility experiment fits (2026-12-11)

The goal remains an independent, modern Rust/Vulkan engine. The priorities for
improvement are traffic behavior, rendering, dynamic skies and weather, and
performance. Preserve the player's existing content and saves where possible.

A separate local experiment runs a translated copy of the player's executable
to test which systems OTS can replace independently. The translator is in this repository; its generated
output is built from the player's copy and never committed. Reaching the cab establishes
compatibility. To demonstrate an engine replacement, identify a subsystem,
run our implementation in its place, and verify both the intended change and
the behavior of surrounding systems. Keep the original path available for comparison.

## Why build an independent engine

- Static recompilation alone preserves the original engine's design. It gives us
  no guarantee of better performance or easier changes.
- A decomp gives readable SCS code and SCS's design. It goes stale with every SCS update, and
  it can never be shared.
- A new engine is fast by design. It survives SCS updates because only the file parsers
  depend on SCS, and it can be published, because players bring their own game.

Decompiling is how we learn what stock does (owner 12-11: one agent may read and implement), under the no-SCS-code rule in
`AGENTS.md`.

## Owner's list (all of it is in scope)

- **Performance:**
  - multithreaded everywhere and fully GPU-driven;
  - faster loading;
  - more draw distance for less cost;
  - more graphics options.
- **Updates:** a new SCS release only means re-converting its changed files. The engine keeps
  working.
- **World:**
  - ATS, ETS2 and community map mods merged into one world;
  - variable map scale;
  - a connected globe, plus room for fictional areas;
  - far endgame (owner 2026-12-05): the whole US at real scale from open data, stored locally
    when the player has the space and streamed otherwise; an engine that can then carry other
    sims on the same world, such as a flight sim;
  - no precision errors far from the map center.
- **Graphics:**
  - modern lighting, ambient lighting and occlusion;
  - global illumination (owner 2026-12-05);
  - street lights, headlights, lamp lights and lit store signs as real lights;
  - volumetric lighting (light shafts, fog lit by lamps and headlights);
  - dynamic procedural sky, stars, volumetric clouds and weather;
  - reflections and water;
  - better trees and scenery;
  - a photo mode.
- **Driving:**
  - new truck physics, suspension and tire model;
  - better AI traffic and pathing.
- **Sound:** an improved sound engine with occlusion.
- **Tooling:**
  - AI control, an MCP server and a CLI;
  - tracing and profiling built in;
  - in-game editing;
  - full modding support.
- **Telemetry and data API (owner 2026-12-05):** exact, lossless telemetry and game data, read
  straight from the simulation state at its fixed tick with tick numbers and timestamps, never
  from smoothed display values. One data bus feeds the MCP server, the CLI, a local socket API
  and mods.
- **Multiplayer (owner 2026-12-05):** players share one world. The simulation is deterministic
  and split from rendering (fixed tick, state snapshots, no wall clock or thread-order
  dependence in sim code), so networking can be added without rewriting systems.
- **Modding hooks (owner 2026-12-05):** mods can change the game however modders want. Every
  system exposes its data and events through the same bus and can be replaced or extended;
  mods are not limited to swapping assets and definition files.
- **Later:** a fishing mode.

## Performance rules (the design, not an afterthought)

1. **GPU-driven rendering.** The GPU culls objects itself (frustum and occlusion).
   - Geometry is split into meshlets and drawn with mesh shaders, with a compute fallback.
   - Textures and buffers are bindless, and each pass is a few indirect draws.
   - Async compute is used for anything that can overlap.
2. **Vulkan directly** through `ash`, with no abstraction layer in the hot path. That gives
   mesh shaders, ray tracing, async compute and timeline semaphores.
3. **Every core busy.** A work-stealing job system runs streaming, physics, AI traffic,
   audio, animation and draw preparation. The main thread only schedules.
4. **Cooked assets.** On first run, SCS's models, textures and sectors are converted into our
   own GPU-ready format and cached:
   - meshlets and automatic levels of detail;
   - flat stand-ins for distant objects;
   - BC7 textures.

   Only changed files are re-converted after an SCS update. Loading is memory-mapped async
   I/O with GPU decompression.
5. **Data-oriented layout.** Game state lives in tight arrays (ECS). Frames allocate nothing
   on the heap, and each frame gets an arena.
6. **64-bit world positions.** Rendering is camera-relative in 32-bit, so precision is the
   same anywhere on a globe.
7. **Measured, always.** Tracy is built in from day one. A scripted benchmark route runs
   headless on every change and logs frame times per system. A slowdown fails the check.

## Milestones

Each milestone gives something that runs, and each has a check that does not depend on our
own opinion.

| # | Milestone | Done means | Checked by |
|---|---|---|---|
| M0 | One stock-map spot renders | Archives, sectors, models, materials and textures load. Roads, prefabs, terrain and vegetation are built the way SCS builds them. Vulkan base, job system, asset cooker and Tracy are in place | Side-by-side with an in-game ATS screenshot of the same spot and camera, taken through Roadwright's rw-runner |
| M1 | Stream the whole map | Free camera over all of ATS, with sector streaming and 64-bit positions | A scripted fly-through of the gate route (`bench/route-ats-gate.json`: the densest sectors around Barstow and the roads between them, about 49 km of map flown at 4x truck speed in under 10 minutes; owner 2026-12-05, replaces the 500 mi route): frame-time log with no frame over 33 ms, and faster than ATS at the same spots and settings |
| M2 | Drive one truck | Stock truck and its .sii data, chase and cab cameras, wheel input, our physics | The same route driven in real ATS (rw-bridge telemetry) and in ours: speed, braking and turning traces compared |
| M3 | Living world | Day and night, sky, weather, lights, AI traffic on the nav graph, sound | Side-by-sides and benchmark route; traffic runs an hour with no stuck or crashed cars |
| M4 | The game | Jobs, trailers, economy, saves, UI | A full delivery played end to end |
| M5 | Past SCS | Merged ATS, ETS2 and community maps, variable scale, globe, editor, photo mode | Drive from ATS to ETS2 through one world; benchmark holds |

Benchmarks for M1 (owner 2026-12-05): the Barstow gate route is the pass or fail check. A set of the
densest stock city centers (`bench/cities/`), one short run each, is measured in the engine and in
the real game at the same spots. A collage mode that loads those city sectors side by side for a
heavier-than-stock load is engine-only (no ATS comparison) and lands with the streaming work.

Loading, streaming and view distance (owner 2026-12-05):
- Loading: cold start to a drivable spot, and a teleport to any city, are both measured against
  the real game at the same spots (`docs/bench.md`) and must be faster. After the first cook,
  loading reads only the cooked cache.
- Streaming: no visible pop-in and no frame over 33 ms while sectors load, at any speed up to
  the fly-through speed. Checked by the gate route and the city set.
- View distance: one setting that runs from "potato" (shorter than the real game's minimum, for
  very weak PCs) to "ultra" (farther than its maximum). Each step changes the load radius,
  object and shadow distances and far stand-ins together. There is no weak test PC (owner 2026-12-05), so the potato target is relative: at our lowest
  step we are faster than the real game at its own minimum settings, at the same spots on the
  dev PC. Checked by running the gate route at the lowest and highest step (both hold 33 ms)
  and comparing the lowest step with the real game's minimum-settings numbers in `docs/bench.md`.

Where the 2026-12-05 additions land:
- Telemetry and data API: the data bus and first read-only channels (camera, frame stats,
  streaming state) at M1 with the MCP basics; truck telemetry at M2, checked against rw-bridge
  traces from the real game; the full surface at M3.
- Modding hooks: the bus is the hook surface from M1 on, so each new system registers its data
  and events as it is written. Script or plugin loading at M4. Check: a sample mod replaces one
  system (for example the sky) without touching engine code.
- Multiplayer: determinism and the sim/render split are rules from M2 (replay hash check). A
  two-player session is M4. Check: two instances drive the same road and stay in sync for
  10 minutes.

## Reuse from Roadwright (`A:\dev\roadwright`)

The format and tooling crates come first:
- `rw-hashfs` (archives) and `rw-scsmap` (sectors);
- `rw-catalog` and `rw-atlas` (piece data);
- `rw-sim` (truck model base);
- `rw-bridge` (telemetry from the real game);
- `rw-runner` (muted, isolated test launches of the real game).

`rw-render` is wgpu-based and offline. Treat it as a reference, not the base.

## Going public (not yet)

The repo is private until there is a real screenshot of the engine running. Before it goes
public:
- read SCS's EULA and modding terms;
- check the name against SCS's trademarks;
- license is GPLv3 with a mod exception (decided 2026-12-05);
- set up donations (GitHub Sponsors or similar);
- follow `~/.claude/policies/public-releases.md`.

Named Open Truck Sim on 2026-12-05 (owner's pick). Earlier names: "World Truck Sim" (too close to SCS's registered WORLD OF TRUCKS mark) and, for a few hours on 2026-12-05, "Haulwright". License: GNU GPL version 3 with a mod-API exception (owner 2026-12-05: forks must stay open so their work can be merged back; no noncommercial rule). Repo name `open-truck-sim`. Crates, the `wts` binary and this folder keep their old names. Legal notes are kept out of the repo, in the `notes` folder of `A:/dev/wts-re`.

## One test map for both engines (owner 2026-12-06)

Performance and parity are tested on one small map that loads in the real game and in `ots`,
so one load covers every case and the same drive can be repeated quickly.

- Built by our own Rust tool from the player's install at test time, by copying pieces of the
  stock maps: dense city blocks, open desert, forest, a truck stop, an interchange, steep grades,
  ground changes, signs, traffic lights, a company yard. Nothing from it is committed (clean room).
- One fixed loop road joins the pieces, with AI traffic, so a scripted drive passes all of them.
- The real game loads it as a local mod through `rw-runner`; `ots` loads it with `--map`.
- It becomes the standard route for frame-time pairs, the stock comparison and hitch checks.
  City and census spots stay as the check that the test map is not hiding a case.

## Operations by task

All paths are relative to the repo root unless absolute. Stay within the assigned work and authorization. Read the section that applies.

## Research tools

- RE tools: REA (`A:/dev/toolchains/bin/rea.cmd` or the `rea` MCP); direct Ghidra through its Java
  API only (`A:/dev/wts-re/ghidra/dec.ps1`; Ghidra 12.1.4 and a JDK in `A:/dev/lr-xrc/ghidra/`;
  `analyzeHeadless` on a saved project with `-process -noanalysis -readOnly`; hidden desktop), never a
  Python bridge. Bulk passes are Rust (`iced-x86`, `object`). A new game build: re-run, diff function lists.

## Build and run

- Build: `spira-tool heavy -n <name> -t 580 --cpu -- cargo ...` with `CARGO_TARGET_DIR=A:/dev/wts-targets/<name>`.
- Before queueing a test run, `just fmt-check` (seconds) catches syntax errors.
- GPU and `ots` runs: `spira-tool heavy --gpu -n <name>-run -t 580 -- <ots command> --hidden --mute`,
  10 minutes max, at most four queued per worker, each run answering as much as it can (`--shots`,
  `--thread-report` and the check together). Compile and unit tests first. Never `--exclusive-gpu`:
  timing runs belong to the coordinator; name the two builds and the command in your report.
- Stills (a truck stand and a camera, no driving): drop a request in `run/shot-requests/` (format: crates/wts-shots)
  and run `just shots-batch`; one GPU run takes every pending request of a build.
- Run queue jobs in the foreground (tool timeout 600000 ms) and read the result in the same turn:
  nothing wakes you if you end a turn while one is queued.
- Real game: only through Roadwright's `rw-runner` (muted, own home under `run/`, never the owner's
  Documents profiles); to drive it use `run/ots-control/bin/rw-run.exe game ...` or the `rw-game` MCP
  with ROADWRIGHT_REPO=A:/dev/roadwright and RW_GAME_HOME under `run/` (usage: Roadwright's
  rw-runner README on branch `ots-control`). Stock-game runs start from their run home, never
  through spira, and use the kit `ots-stock` (crates/wts-stock: import, up, teleport, save, export).
  First write a spot sheet (coordinates and heading per check, from map data); 2-4 checks per session (owner 12-12).
- Heavy runs at BelowNormal, 10 minutes max (the land gate build step has 20, owner 12-10); kill only your own PIDs. Do not overwrite the shared
  cook caches under `A:/dev/cache`. Clean up test output, target dirs and worktrees when done.
- Find files by name with `ds search <words> --agent` (dirscape index, every drive, under 0.1 s); never `find /`.
- Read pictures as previews no wider than 1280 px (`ffmpeg -i in.png -vf scale=1280:-1 out.jpg`).

## Workers and the coordinator
- `crates/wts-app/src/play.rs` and `truck_model.rs` are shared: a feature goes in its own file, with a
  hook of a few lines behind a flag. Two workers never edit the same file in one round; the brief
  names your files. `crates/wts-render/src/lib.rs` and the shaders have one owner per round.
- When authorized to land your own branch: merge main, then `just land-self "<one line: what this adds>"` from your
  worktree, plus `--spec <file>` (or a `Spec:` commit line) or `--no-spec "<why>"`; `just land-gate` runs the
  same gate without landing. Land small and often. The gate
  builds in a shared warm checkout and decides from the changed paths whether the window drive check
  runs; GATE KILLED or OUT OF MEMORY means rerun, not a code fault. If it prints MAIN WATCH FAILED,
  message the coordinator at once.
  A conflict outside your files goes to the coordinator.
- A job stopped delivering and you do not know which commit did it: `just bisect-job GOOD BAD JOB SEED [SECONDS]`
  (throwaway worktree, no window, about 10 min a step) prints the first bad commit and the job's end stage.
- Done or blocked: (1) write `A:/dev/world-truck-sim/run/done/<branch-name>.md` (slashes become
  dashes); first line `DONE` or `BLOCKED`, the main or commit hash, one sentence; then the report:
  what works, what does not (defects by position first), what was not checked, picture paths.
  (2) Send the session that started you one direct message with that first line. Only on an assigned continuing queue, take the top
  unclaimed line of `run/lanes/backlog.md` (put your branch on it) and start it from main; do not
  wait for a "landed" message or the coordinator. No progress messages. Never sleep-poll. Use the foreground for queue jobs and the background for other long jobs.
- Coordinator: run `just inbox` at the start of every turn; land or answer anything waiting over
  20 minutes first; delete a done note once its branch is landed; read what landed and revert a
  landing that makes a slice step worse; name every worker's files in the brief (Gemini's too);
  give each subagent implementer a worktree made with `git worktree add -b <branch> <path> main` (never the Agent
  tool's `isolation: worktree`, which branches from origin/main);
  when explicitly authorized, publish via the coordinator every two or three landed batches.
