# Landing gate timing and regression subsets

2026-12-07, `kimi/ots-gate-speed`. All builds use the shared CPU queue and `A:/dev/wts-targets/kimi-gate-landing`. Queue contention is included in wall times; `GATE STEP` lines in `just land-self` make later runs directly comparable.

## Gate steps

The changed first step is `cargo test --release --workspace --all-targets --no-run`, not a metadata-only `cargo check`: it compiles the exact release test artifacts that `sim_jobs_env` subsequently runs. This is a stronger compile gate and avoids a separate release rebuild of the app test. Lint, `bvcheck`, both named delivery checks, identity scans, main merge and desktop build remain.

| Run | Compile all release test targets | Lint | bvcheck | Job simulation | Desktop build | Total before main watch |
|---|---:|---:|---:|---:|---:|---:|
| Cold target | 404 s | 3 s | 3 s | 103 s | pending | pending |
| Warm target | pending | pending | pending | pending | pending | pending |

A pre-change fresh-worktree end-to-end number was not captured before editing. For scale, the earlier cold app-only development `cargo check -p wts-app` took 108.29 s and its warm repeat 10.52 s. These are not presented as old full-gate totals.

sccache was already enabled by the user-level Cargo configuration; existing statistics showed 78.28% Rust cache hits. No setting was added for it. Nextest is used for the parser tests. The ignored two-job simulation remains one ordinary harness invocation so its output and delivery assertions stay unchanged.

## Named subsets

Jobs already accept `job:seed` pairs through `OTS_SIM_JOBS`, and `just bisect-job GOOD BAD JOB SEED [SECONDS]` runs exactly one named job at every bisection step. For example: `just bisect-job f305504 bdb6c0b 45 34 900`.

The census accepts `--only id,id` with or without `--cameras`; unknown or empty names now fail instead of silently returning a successful empty report. A quick regression subset is:

```bash
ots parity --cameras slice-cameras.json --ours-only --only barstow,forest,grade,long_view --out A:/dev/wts-parity/census
```

The fixed subset covers a junction, vegetation, a grade and a long view. From the primary rows in `docs/parity-scores.md`:

| Main commit | Four-spot mean dE | Full census mean dE | Full change |
|---|---:|---:|---:|
| `7992cf9` | 15.05 | 17.00 | baseline |
| `f305504` | 15.05 | 16.51 | -0.49 |

The subset is flat, agreeing with the full census's small (-0.49 dE) movement within displayed rounding and below any useful regression threshold. This validates that pair, not a claim that four spots replace the full census.

## Parser coverage

`cargo nextest list -p wts-formats` showed no locator or collision unit tests before this branch. Generated in-memory fixtures now cover `.pmg` locator ownership, position/rotation/scale and hookup strings, and `.pmc` box shapes, convex piece geometry, truncation and unknown records. `cargo nextest run --release -p wts-formats`: 15 passed, 0 skipped.

## Warm gate slots, one queue job, batch landing (2026-12-08, fast-gate)

Measured landings took 35 to 76 minutes. With the queue empty the old gate needs about 2 minutes of work
(table below), so nearly all of that time was waiting: four FIFO queue jobs per landing (build, two job
simulations, desktop build), 580 s kills and up to three retries of cold per-branch builds while eight builds
shared the CPU, and a GPU drive check every 30 minutes whatever the change.

`tools/gate/land-self.sh` (called by `just land-self`, `just land-gate` for a dry run, `just land-batch`):
- Builds run in one of three fixed gate checkouts, `A:/dev/wts-gate/slotN` (detached worktrees), each with its
  own target dir `A:/dev/wts-targets/gate-slotN`. The commit is checked out there; git rewrites only the files
  that differ (new mtime), so cargo rebuilds exactly those crates. No cold per-branch builds. sccache cannot do
  this across worktrees: it hashes the working directory, so workspace crates never hit from another path.
- One queue job: the scoped `--all-targets --no-run` build, the land `ots.exe` (copied to the desktop build
  after a landing), then both job simulations side by side, each with its own sector cache.
- Lint and bvcheck run first (a lint failure costs 4 s, not a build).
- No retries. A job killed at the cap prints GATE KILLED, a rustc out of memory GATE OUT OF MEMORY, a failure
  GATE FAILED, each with the last 20 lines; exit 3 for the first two (run it again), 1 for a real failure.
- The main watch (window drive check) runs only when the paths landed since the last watched commit touch
  drawing, streaming or the frame loop (`DRAW_PATHS` in the script), at most every 30 minutes, at 960x540 vsync.
- Scope bug fixed: jq on Windows ends lines with CR, so every crate's last-listed path dependency was never
  matched and its dependents were left out of the scope (a wts-freight change skipped wts-drive and wts-audio;
  a wts-nav change skipped wts-baseline).

Same machine, empty queue, `spira-tool heavy` 4 cargo jobs per build. Old = the 2026-12-08 recipe up to the
lock plus its desktop build; new = `land-self.sh --dry-run` (its build includes the desktop exe).

| Case | Old gate | New gate | Same verdict? |
|---|---|---|---|
| wts-economy doc line, cold folder or slot | PASS 135 s (4 queue jobs) | PASS 151 s (1 queue job) | yes |
| wts-freight comment, warm slot | not run | PASS 63 s | |
| bad: rename `wts_nav::cache::load`, wts-baseline caller missed | **PASS** 108 s (missed: scope bug) | FAIL 129 s, `wts-baseline` E0425 | new catches it |
| bad: unloading tolerance 0.05 m (both jobs end Arrived) | FAIL 49 s | FAIL 108 s (slot rebuilt after the wide wts-nav case) | yes |
| bad: a Python file under tools/ | FAIL 95 s (after the build) | FAIL 4 s (lint first) | yes |

`just land-batch` dry run on three branches (freight comment, the tolerance break, the economy line): the set
failed, the bisect over branches named the tolerance branch after two more gates, the other two passed
together; 444 s for four gate runs.

Not measured: the gate under the loaded queue of 20 lanes. The saving there is three fewer FIFO waits per
landing, no cold builds or retries, and no GPU run for non-drawing changes; the GATE QUEUE line
(`waited N s, build N s, simulations N s`) records it for each landing from now on.

### Where the long "desktop-build" steps went (2026-12-08)

The old recipe printed no mark between the job simulation and the desktop build, so its `desktop-build` line
held the wait for run/land.lock, the recheck build under the lock and the merge as well. The save lane's 5548 s
(main 9c1a73df): its under-lock "merge main" commit is 14:55:15 and the landing 14:57:29, so about 90 of the
92 minutes were the land-lock wait (a lock left by the 12:49 reboot until 14:37, then the waiters ahead).
This branch's own landing through the old gate (main 199d2fcd): check 91 s, lint 3 s, bvcheck 12 s, job
simulation 43 s, then `desktop-build` 984 s, again mostly the lock wait behind other landings; 1133 s before
the main watch. The new gate prints land-lock-wait, recheck, merge and desktop-copy separately, and a lock
whose holder died or predates the boot is taken over (tools/gate/lib.sh, tests in tools/gate/test.sh).

## Catch-up without a rebuild, one lint build (2026-12-11, gate-speed3)

Before, from 70 land logs of 2026-12-11 (`GATE STEP` lines): 174 build steps, median 128 s, p90 336 s, max 857 s
(a 730 s kill hit some). Main moved while a branch was checked in 82 rounds; each round merged main and rebuilt, so
the catch-up loop (3 rounds, then 2 locked rechecks) cost up to 5 builds; one land spent about 2,000 s. Only a main
change outside the build (docs, run/, tools/gate) skipped the rebuild.

Changes in `tools/gate/land-self.sh` and `lib.sh`:
- `catch_up` takes the files the branch changed before the merge and the files main changed since the merge base.
  `crates_disjoint` (tested in `tools/gate/test.sh`) says no rebuild is needed when every changed path belongs to a
  crate, no Cargo.toml or Cargo.lock moved, no crate changed on both sides, and neither side's crates are in the
  other side's dependency closure (path and dev dependencies from `cargo metadata --no-deps`, cached per main hash in
  `run/gate-meta/`). wts-app depends on nearly everything, so touching it, or touching anything it uses, rebuilds.
  A skipped catch-up runs lint only and sets `built=0` (the slot's exe predates main's code, so no desktop copy or
  main watch; the next full landing covers them). A real break between two independent crate sets cannot exist: each
  side was already built and tested against the other's base. Anything else (shared crate, dependency edge, new
  crate, shaders or other unowned path, any Cargo.toml) rebuilds as before.
- Gate tests: nothing to cut. The full class compiles test targets (`--all-targets --no-run`) for the touched crates,
  their dependents and wts-app and runs only the two job simulations; the crate and tests classes run `cargo test`
  for the touched crates alone (`tcrates`, not the dependents). Full suites already run only at publish.
- lint-bvcheck: 70 logs show 66 runs at 1 to 16 s and three at 148, 240 and 299 s (items2b, parity-sky2,
  sound-wire2), all in the first step after the slot checkout. wts-lint has no dependencies and builds in about
  1 s, so the time is waiting, not compiling: three separate `cargo run -q` calls each took cargo's locks and `-q`
  hid any "Blocking waiting for file lock" line. The cause of the wait itself was not captured (logs hold no
  detail). Now one `cargo build -q -p wts-lint --bins` runs the three tools' build once and the tools run directly
  (about 3.5 s per call with cargo before, 1.6 s for the three after on an idle PC); a run over 10 s prints
  `GATE LINT SLOW` with the split between the cargo build and the tools, so the next occurrence names the part.

After (real landings): see the table below, filled from `run/gate-log.jsonl` and the land log.

## Quick land gate and hourly batch-check (2026-12-11, owner direction, gate-speed3)

Owner 12-11: "make the build step smaller, batch it together once an hour; minimal test; faster gate."

`just land-self` now: lint and bvcheck, then one queue job running `cargo check --all-targets` (dev profile, no
release build, no ots.exe) of the touched crates, their dependents and wts-app, then only the tests the branch adds
(`added_tests`: names of added `#[test]` fns per touched crate; all tests of that crate when no name is found), the
identity scan and the merge. No job simulations, no desktop copy, no main watch (`built=0`). A compile break still
fails here. Catch-up after main moves: lint only when main's change is outside the build or independent of the
branch's crates (`crates_disjoint`), else `cargo check` only (scope from both sides' files).

`just batch-check` (`land-self.sh --batch-check`, run once an hour by the coordinator): release build of main, full
tests of the crates changed since `run/batch-check.ok` (and dependents), both job simulations, the window drive
check only when `DRAW_PATHS` changed, desktop build refresh, then stamps the hash. On a real failure it bisects the
first-parent landings since the last good hash (one release gate run per step), reverts the first bad one on main
(`git revert -m 1`, under the land lock, main must be clean) and appends a line to `run/done/BATCH-FAILED.md`.
Not run end to end yet (it needs a full release build and job simulations); `bash -n` and the helper tests only.

Measured on real landings, 2026-12-11 (queue loaded by about 20 lanes; `waited` is queue time, not work):

| Landing | Old gate (70 logs) | Quick gate |
|---|---|---|
| docs and tools/gate only (gate-speed3) | build step median 128 s when it had code | 58 s total, 51 s of it `tools/gate/test.sh` |
| wts-lint comment, warm slot | build median 128 s, p90 336 s, then simulations ~300 to 500 s | check 96 s, tests 10 s, waited 324 s in queue; 442 s total |
| wts-economy comment (22 dependents in scope) | same | check 28 s, tests 27 s, waited 360 s; 709 s total incl. 2 catch-ups |
| catch-up after main moved (both probes) | a rebuild each round, up to 5 per land | lint only, 4 s and 8 s |
| first `cargo check` in a cold slot (dev profile) | | 491 s once per slot |

The two probes were landed together so that each saw main move: probe x finished its catch-up in 4 s with "main
changed only crates the branch's crates neither use nor are used by: no rebuild", probe y in 8 s on two rounds.
The remaining time in these landings is queue wait behind other lanes' builds, not gate work. Lint's cargo build was
39 s in the cold slot and 3 s warm. `tools/gate/test.sh` takes about 50 s (its lock-wait cases sleep), paid only by
landings that touch `tools/gate/`.
