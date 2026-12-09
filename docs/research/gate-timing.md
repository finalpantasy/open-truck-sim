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
