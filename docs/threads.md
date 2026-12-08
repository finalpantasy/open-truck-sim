# Threads: who uses the cores

Measured 2026-12-05 on the 32-logical-core development PC, release build, hidden window, sound
muted, GPU queue in exclusive mode unless a row says otherwise. Two scripted 60 s drives:
`ots play --spot barstow --script` and `ots play --city los_angeles --script`.

## What the measurement says

1. A steady frame is GPU-bound and needs 0.2 to 0.3 ms of main-thread CPU. The main thread is
   7 to 14% busy at normal settings. No thread is over 14% busy during either drive.
2. The steady frame starts no frame-critical jobs. Culling and draw lists are made on the GPU, the
   truck runs on its own `play sim` thread, sound on its own thread. There was no large main-thread
   item to move.
3. The cores matter while loading. Start-up used 3.6 cores of 32, and one worker spent 2.97 s
   decoding one sector's road meshes in a single job. Obstacle shapes for a dense city sector were
   built on one thread in 4.4 to 8.3 s.

So the work went to three places: the frame order (so the main thread's work overlaps the GPU),
the job system's own costs, and loading.

## How to measure

```
ots play --spot barstow --script --hidden --mute --thread-report
```

`--thread-report` prints two tables: one for start-up (program start to the first frame) and one
for the drive. Each has process CPU and cores busy, the main thread's share of the process's CPU
time, one row per thread (busy %, share, kernel share, CPU ms per frame, top zones by own CPU
time), and the main thread by zone (own CPU, wall, calls per frame, worst call). Thread times come
from the system's per-thread cycle counters, so threads the engine did not start (driver, audio)
are in the table too. The code is `crates/wts-trace/src/threads.rs`; every `zone!` and `span!`
feeds it, and each job is one scope.

Other flags added for this work:

| Flag | What it does |
|---|---|
| `--fixed-step` | Every frame is 1/60 s of game time and the frame waits for the truck thread, so two runs make the same steps. Prints a hash of the truck state at the end. |
| `--no-overlap` | The old frame order (wait for the GPU, then HUD and present). For A/B timing. |
| `--view 0 --size 320x180` | Lowest GPU cost: shortest view distance, small picture. The closest setting to CPU-bound. |
| `--workers N` | Size of the job pool (same as `--jobs N`). 0 or absent: logical cores minus one. For the scaling curve. |

## Before

Old code, exclusive GPU.

| Drive | Setting | Mean ms | p99 ms | Worst ms | Main CPU ms per frame | Main busy | Main share of process CPU | Cores busy | GPU ms |
|---|---|---|---|---|---|---|---|---|---|
| Barstow | default | 1.76 | 2.71 | 11.86 | 0.215 | 12.2% | 65.3% | 0.19 | 1.49 |
| Barstow | 320x180 | 1.88 | 2.75 | 19.53 | 0.222 | 11.8% | 61.4% | 0.19 | 1.51 |
| Los Angeles | default | 3.54 | 4.75 | 38.80 | 0.307 | 8.6% | 35.5% | 0.24 | 3.18 |
| Los Angeles | 320x180 | 3.47 | 4.58 | 36.05 | 0.237 | 6.8% | 51.3% | 0.13 | 3.19 |

A smaller picture did not lower GPU time: the cost is geometry. The lowest view distance does
(table below).

In Los Angeles the `obstacles` thread was as busy as the main thread (8.6%): it built one
sector's shapes on one thread for 4.4 s.

## Changes, each with its number

### 1. HUD and present overlap the GPU

The frame was: record, submit, wait for the GPU, build the HUD, present. Now: record, submit, HUD
and present, then wait. `Renderer::render` is split into `render_submit` and `render_finish`; the
hook in `play.rs` is three lines. The HUD shows the GPU time of the frame before.

Same binary, `--no-overlap` against the default, in one round each:

| Round | Drive | Old order mean / p99 ms | Overlap mean / p99 ms | Change in mean |
|---|---|---|---|---|
| 1 | Barstow, default | 1.79 / 2.86 and 1.75 / 2.76 | 1.62 / 2.59 | -8% |
| 1 | Los Angeles, default | 3.47 / 4.60 | 3.39 / 4.50 | -2% |
| 2 | Barstow, `--view 0 --size 320x180` | 0.83 / 1.49 | 0.71 / 1.36 | -14% |
| 2 | Los Angeles, `--view 0 --size 320x180` | 1.24 / 3.41 | 0.98 / 1.76 | -21% |
| 3 (PC busy with other jobs) | Barstow, default | 2.50 / 11.39 | 2.40 / 8.30 | -4% |
| 3 (PC busy with other jobs) | Los Angeles, default | 6.20 / 10.88 | 4.16 / 5.65 | -33% (noisy round) |

Kept. The gain is the main thread's own 0.1 to 0.2 ms, which is all there was to overlap.

Rounds differ from each other more than the two orders do. In rounds 2 and 3 `present` itself
blocked for most of the frame (1.98 ms wall in Barstow against 0.08 ms in round 1) while other
chats' jobs were running on the PC. Compare inside one round only.

### 2. The job system

Checked with `cargo run --release -p wts-jobs --example frame_bench` (a burst of work each frame,
then asleep until the next, which is what a frame thread does).

| Item | Finding | Fix | Number |
|---|---|---|---|
| Worker count | 31 workers on 32 logical cores, the main thread is the 32nd | None needed | |
| Idle cost | Every idle worker woke every 20 ms to look for work | Idle workers sleep until woken; a 500 ms check remains as a safety net | Idle pool 7.03% of a core to 0.00% |
| `par_for` from the frame thread | The caller waited for a worker to wake before any chunk ran | The caller takes chunks itself; helpers are capped at chunks minus one | Median loop at an 8 ms frame period: 0.368 / 0.470 / 0.680 ms to 0.273 / 0.344 / 0.532 ms (chunk 1 / 8 / 32) |
| Job class from a non-worker thread | `Jobs::spawn` from the frame thread or a loader thread ran as frame-critical. Ground collision builds (up to 1 s each) were queued that way. | `Jobs::spawn_in(class, ..)`; ground builds are now in the streaming class | |
| Stealing | Works: a hot loop reaches about 14x on 31 workers for 10 us items | None | |
| Lock contention | Queues are mutex rings. With no frame-critical jobs in a steady frame there is nothing to contend over yet. | Left alone; retest when per-frame jobs exist | |
| False sharing | Per-worker counters sit in separate allocations; nothing showed in the bench | None | |

### 3. Obstacle shapes on the workers

`wts_world::collide::build_on` makes each mesh's shapes in a streaming-class `par_for`, then
places them in the package's order, so the bytes are the same as on one thread.
`cargo run --release -p wts-world --example collide_par -- X,Z ...` builds both ways and compares
bytes, and compares against the cache file written by the old code.

| Sector | One thread ms | 31 workers ms | Same bytes | Same as old cache file |
|---|---|---|---|---|
| -26,4 (Los Angeles) | 8258 | 770 | yes | yes |
| -17,1 | 421 | 79 | yes | yes |
| -16,1 | 896 | 154 | yes | yes |
| -30,-3 | 959 | 140 | yes | yes |

### 4. Start-up: road meshes and ground collision on the workers

- `fly.rs` `prepare` decodes a sector's generated meshes (roads, fences, bent models) in a
  streaming-class `par_for` and consumes them in order. It was one job per sector.
- `SectorCollision::build_on` makes each mesh's triangles on the workers and joins them in order.
  `cargo run --release -p wts-drive --example ground_par -- X,Z ...` compares vertices and
  triangles of both builds.

| Sector | Ground, one thread ms | Ground, workers ms | Same mesh |
|---|---|---|---|
| -26,4 | 4396 | 2451 | yes |
| -17,1 | 440 | 356 | yes |
| -16,1 | 1018 | 762 | yes |
| -30,-3 | 1046 | 670 | yes |

The ground gain is small (1.2 to 1.8x) because the triangle tree is still built on one thread
after the parts are joined. That tree is now the largest single item at start-up.

Start-up, program start to everything around the start drawn and solid:

| Drive | Before | After change 3 | After change 4 |
|---|---|---|---|
| Barstow | 4.76 s | 3.91 s | 2.48 s |
| Los Angeles | 5.85 s | 5.30 s | 4.60 s |

Cores busy during Barstow start-up went from 3.6 to 8.4. The busiest worker went from 63.7% (one
2.97 s decode) to 45.4%.

### 5. Loading from the first second (2026-12-06)

Measured first, on the build before this change (Barstow, exclusive GPU): start-up 4.4 to 4.8 s,
6.8 to 7.5 cores busy, and three things in the way.

- One sector's ground was one triangle tree built by one job: 2.1 s in Barstow, 4.9 s in Los
  Angeles. Nothing else at start-up was that long.
- The workers had nothing to do until the renderer and the window existed (about 1.5 s in).
- Once the chunks were prepared, the main thread copied them to the GPU through an 8 MiB staging
  buffer, one submit and one wait per 8 MiB. With every chunk ready at once the start loop went
  round three times, each round blocked about 2 s in `flush_uploads`.

What changed:

- **Ground in tiles.** `SectorCollision` is a grid of 250 m tiles, each its own triangle tree,
  built in a streaming-class `par_for` ("ground tile"). A ray visits the tiles its box crosses.
  One sector, one thread against the workers:

  | Sector | One tree, as before ms | Tiles, one thread ms | Tiles, 31 workers ms | Triangles | Tiles |
  |---|---|---|---|---|---|
  | -26,4 | 6610 | 6740 | 1301 | 5,992,996 | 349 |
  | -25,4 | 1271 | 1244 | 293 | 1,473,413 | 258 |
  | -26,5 | 1008 | 1059 | 241 | 1,080,353 | 298 |

- **Generated meshes decoded once.** `SectorPackage::shared_mesh` keeps a weak reference per
  mesh; drawing and ground share the decode while both are at work (it was decoded once for each).
- **Head start** (`crates/wts-app/src/head_start.rs`, `--no-head-start` turns it off). The
  renderer is made on its own thread beside the reading of the game's files. As soon as the start
  position is known the loader is asked for every sector in the load radius
  (`WorldLoader::prefetch`); each package's chunk is prepared, and the ground under the truck
  built, the moment the package arrives. The streamer later claims them; nothing is loaded twice.
- **Asset reads in pieces.** `Assets::load` splits a sector's missing models, textures and
  materials into pieces of 4 MiB or 64 blobs and reads and decodes each piece in a `par_for`
  ("asset reads"). It was one read call for all of them, then the decode.
- **Loading flushes through a 256 MiB staging buffer** (`FLUSH_STAGING` in `wts-render`), made at
  the first loading flush and freed when the next frame is drawn. Frames still copy through the
  8 MiB buffer with the per-frame byte budget, so a frame's cost does not change.

Start-up, program start to everything around the start drawn and solid. Exclusive GPU, two runs
each, old and new alternating, other workers' builds running on the CPU:

| Drive | Before | After | Cores busy before | Cores busy after | Process CPU before / after |
|---|---|---|---|---|---|
| Barstow (14 sectors) | 4.38, 4.82 s | 3.83, 4.08 s | 7.5, 6.8 | 9.3, 8.5 | 33.7 / 36.1 s |
| Los Angeles (12 sectors) | 7.11 (sectors not cached), 6.91 s | 4.61, 3.99 s | 7.3 | 10.9, 12.7 | 51.3 / 51.6 s |

Longest single jobs at start-up (wall time of the worst call, which for the two jobs that hand
work out includes waiting for their pieces; own CPU of all calls in brackets):

| Job | Barstow before | Barstow after | Los Angeles before | Los Angeles after |
|---|---|---|---|---|
| `collision_build` (one sector's ground) | 2.07 to 2.14 s (2.4 to 4.0 s CPU) | 1.74 to 1.80 s (1.0 to 1.4 s CPU) | 4.92 s (7.0 s CPU) | 2.29 to 2.80 s (2.3 to 2.9 s CPU) |
| `prepare chunk` | 1.80 to 1.83 s | 1.48 to 1.65 s | 2.25 s | 1.93 to 2.21 s |
| `sector cached` (read one cached sector) | 0.40 to 0.41 s | 0.74 to 0.83 s | 0.33 s | 0.63 to 0.74 s |
| Longest piece that is not a hand-out job | 0.21 s (`decode generated mesh`) | 0.28 s (`asset reads`, `bent expand`) | 0.45 s (`ground meshes`) | 0.57 to 0.80 s (`asset reads`) |

What the numbers say, and what did not work:

- Los Angeles gained 2.3 to 3.1 s (its ground was the 4.9 s job). Barstow gained 0.5 to 0.7 s.
- The gain is smaller than the removed waits because work moved, it did not vanish. The window
  phase went from 0.21 to 0.57-0.74 s and the truck model from 0.11 to 0.53-0.79 s: both run on
  the main thread while 31 workers load, and the truck model's flush now also uploads world
  chunks. Every worker zone shows about twice as much wall time as CPU time (`bent expand`
  11.9 s CPU, 24.8 s wall): the workers are being preempted or are waiting for memory, on a PC
  where other builds were running.
- What is left of `collision_build`'s own time is the join of the per-mesh triangle lists and the
  counting sort into tiles, on one thread. `sector cached` got slower per call (0.4 to 0.8 s)
  because 14 of them now run at once in place of 8.
- The tiles are not bit-identical to the one tree for every ray; see Checks.

Start-up against workers (`--workers N`, Barstow, new build), exclusive GPU, one run a row except
31. The exclusive queue waited 8 to 25 minutes a run behind other workers' jobs, so the row for 4
was dropped from it and is the best of three shared-queue runs (an upper bound):

| Workers | Start-up s | World around the start s | Cores busy | Queue |
|---|---|---|---|---|
| 1 | 10.51 | 7.52 | 1.1 | exclusive, 1 run |
| 2 | 6.41 | 5.03 | 2.1 | exclusive, 1 run |
| 4 | 6.30 | 3.90 | 2.0 to 3.0 | shared, best of 3 (6.30, 7.09, 9.38) |
| 8 | 3.33 | 1.91 | 6.2 | exclusive, 1 run |
| 16 | 3.06 | 1.48 | 9.3 | exclusive, 1 run |
| 31 | 3.83 to 4.36 | 1.38 to 1.84 | 7.6 to 9.3 | exclusive, 3 runs |

16 workers were faster than 31 in this round (3.06 against 3.83 to 4.36 s). One run is not
proof, but it fits the wall-against-CPU gap above: past the physical cores the workers get in
each other's way and in the main thread's. Owed: this table on a quiet PC, three runs a row.

Streaming while driving (`--script --route-follow --seconds 100` from Barstow, exclusive GPU):

| Build | Run | Start-up s | Mean ms | p99 ms | p99.9 ms | Worst frame ms | Truck step worst ms | Sector loads after the start |
|---|---|---|---|---|---|---|---|---|
| Before | 1 | 3.19 | 2.12 | 3.77 | 4.62 | 22.93 | 5.9 | 1 |
| Before | 2 | 3.80 | 2.10 | 4.75 | 15.02 | 43.48 | 8.7 | 1 |
| After | 1 | 6.11 | 2.00 | 4.02 | 9.27 | 36.26 | 44.5 | 1 |
| After | 2 | 1.93 | 1.98 | 3.78 | 4.22 | 47.02 | 0.55 | 1 |

No change that these runs can show: the worst frame is 23 to 43 ms before and 36 to 47 ms after,
and the drive (1.4 km at up to 64 mph) loads only one sector after the start, so it is a weak
test of streaming. A route that crosses many sectors fast is owed. Frames never waited for ground
or for a needed sector in any run.

These four runs came late in the session, when the PC was quieter, and show how much the load
matters: the old build started in 3.19 and 3.80 s here against 4.38 and 4.82 s in the table
above, the new one in 1.93 s (and 2.08 s in a shared-queue repeat, 2.64 s with `--no-head-start`).

Defect, seen once: in "After, run 1" the window phase took 4.66 s (0.4 to 0.7 s in every other
new run) with the main thread blocked, not busy (0.8 s of CPU in 5.5 s outside any zone), and the
truck thread later lost 40 of 6000 steps in one 44 ms stall. Three repeats of the same command
started in 3.08, 2.08 and 1.93 s. The cause was not found; it may be the PC and it may be the
head start.
## After

New code, default frame order. Round 1 is the quiet round; round 2 ran while other jobs used the PC.

| Drive | Setting | Round | Mean ms | p99 ms | Worst ms | Main CPU ms per frame | Main busy | Main share of process CPU | Cores busy | GPU ms |
|---|---|---|---|---|---|---|---|---|---|---|
| Barstow | default | 1 | 1.62 | 2.59 | 13.40 | 0.185 | 11.4% | 75.9% | 0.15 | 1.48 |
| Los Angeles | default | 1 | 3.39 | 4.50 | 37.55 | 0.291 | 8.6% | 56.2% | 0.15 | 3.19 |
| Barstow | default | 2 | 2.10 | 3.31 | 8.70 | 0.285 | 13.6% | 78.1% | 0.17 | 1.55 |
| Los Angeles | default | 2 | 3.88 | 5.33 | 25.46 | 0.313 | 8.0% | 58.6% | 0.14 | 3.32 |
| Barstow | `--view 0 --size 320x180` | 2 | 0.71 | 1.36 | 20.55 | 0.287 | 40.3% | 88.6% | 0.45 | 0.41 |
| Los Angeles | `--view 0 --size 320x180` | 2 | 0.98 | 1.76 | 15.50 | 0.270 | 27.6% | 86.6% | 0.32 | 0.65 |

The main thread's share of process CPU went up, not down: the process now uses less CPU in total
(idle workers no longer wake, the `obstacles` thread no longer grinds), and the main thread's
0.2 to 0.3 ms is what is left. Share is the wrong target while a frame costs 0.3 ms of CPU. The
number to watch is main CPU ms per frame.

Even at the lowest GPU cost the frame is not CPU-bound: 0.29 ms of main CPU in a 0.71 ms frame.
The engine has no CPU-bound setting on this PC.

## Still on the main thread, by cost

Los Angeles, default settings, own CPU per frame (Barstow in brackets):

| Rank | Item | CPU ms per frame | Worst call ms | Note |
|---|---|---|---|---|
| 1 | `present` | 0.123 (0.081) | 3.2 | Driver and window system. Two thirds of it is kernel time. Cannot move to a worker without a render thread. |
| 2 | Record commands | 0.051 (0.031) | 1.0 | One indirect-draw pass list. Too small to split. |
| 3 | Submit | 0.031 (0.020) | 1.2 | Driver. |
| 4 | Texture streaming | 0.019 (0.007) | 1.6 | Runs once in 16 frames. The worst call is the item to watch for hitches. |
| 5 | HUD build | 0.017 (0.012) | 0.5 | Overlaps the GPU now. |
| 6 | Sim exchange, events, input | 0.013 (0.009) | 1.1 | |
| 7 | Waiting for the GPU | 0.005 CPU, 3.1 wall | 33 | Blocked, not busy. The worst frames (25 to 38 ms in Los Angeles) are here: the GPU, not the CPU. |

Everything else is under 0.003 ms.

## What would use more cores next

1. Done in change 5 (tiles). Left of it: the join of the triangle lists and the sort into tiles
   run on one thread (1.0 to 2.9 s of CPU a start); cooking the tiles into the sector cache would
   remove the build.
2. Done for drawing and ground in change 5. The obstacles thread still decodes its own.
2a. The truck model and the window phase (day and night data, swapchain, dashboard) run on the
   main thread while the workers load, and got slower for it (0.1 to 0.5-0.8 s and 0.2 to
   0.6-0.7 s). Start the truck model's cook on a thread when the truck data is known.
2b. `bent expand` is the largest item at start-up (9 to 12 s of CPU, 4476 calls) and is redone
   every start; it could be kept in the sector cache.
2c. 16 workers started faster than 31 in the one round measured. Retest on a quiet PC; if it
   holds, cap loading at the physical cores.
3. The `obstacles` thread polls with 2 ms sleeps and loads one sector at a time. Make it a job
   chain.
4. A render thread (frames in flight) would take `present`, record and submit off the main
   thread: about 0.2 ms per frame. Worth it only when the frame becomes CPU-bound, for example
   with traffic and AI.
5. The worst frames come from the GPU (33 ms waits in Los Angeles). That is upload and streaming
   work on the GPU side, not thread work.

## Target design and the road to it (owner 2026-12-05)

Target: frame time keeps falling as cores are added, from 4 to 32 threads, and the truck's
state after a drive is the same whatever the thread count.

### Where today's code stands on that target

`--workers N` (also `--jobs N`) sets the job pool's size; 0 or absent means logical cores minus
one. The curve below is the yardstick for every later step.

Frame time against workers, 60 s drive, exclusive GPU, default settings. One round per drive;
the Los Angeles rounds at 8 workers and up ran while another job used the GPU, so read that
column for its shape only.

| Workers | Barstow mean / p99 ms | Los Angeles mean / p99 ms | Main CPU ms per frame (Barstow) |
|---|---|---|---|
| 1 | 3.03 / 9.36 | 4.72 / 8.15 | 0.558 |
| 2 | 2.53 / 3.71 | 4.56 / 6.28 | 0.463 |
| 4 | 2.82 / 10.16 | 4.41 / 8.47 | 0.486 |
| 8 | 2.58 / 4.18 | 6.32 / 8.57 | 0.363 |
| 16 | 2.59 / 3.85 | 6.51 / 16.63 | 0.435 |
| 31 | 2.54 / 3.82 | 6.29 / 8.46 | 0.390 |

Lowest GPU cost (`--view 0 --size 320x180`), Barstow, with and without `--traffic`:

| Workers | No traffic, mean / p99 ms | Traffic, mean / p99 ms |
|---|---|---|
| 1 | 1.44 / 2.44 | 1.43 / 2.56 |
| 4 | 1.41 / 2.31 | 1.47 / 2.48 (repeat 1.69 / 3.78) |
| 31 | 1.46 / 2.54 | 2.38 / 4.53 (repeats 1.58 / 2.74 and 1.62 / 3.41) |

Flat again, and run-to-run spread (1.58 to 2.38 ms for one setting) is larger than any
difference between worker counts. At this setting `present` blocks for 1.3 ms of the frame
while the GPU needs 0.46 ms: the window system paces the frame, not the CPU.


The mean does not fall with cores, as the measurement predicted: the frame waits for the GPU
and starts no jobs. Only p99 and the worst frame gain from 1 to 2 workers, because streaming no
longer competes with itself for one worker. Main-thread CPU per frame is about 0.4 ms here
against 0.19 ms in the tables above: these runs include the merge of main (detail ring, map
lights, cab animation), which added main-thread work in between.

Start-up against workers is where the cores show. Barstow, own sector cache, quiet PC:

| Workers | Start-up s | World around the start s | Process CPU s | Cores busy |
|---|---|---|---|---|
| 1 | 12.61 | 11.23 | 13.2 | 1.04 |
| 2 | 6.65 | 5.53 | 12.9 | 1.91 |
| 4 | 4.20 | 3.12 | 12.8 | 2.99 |
| 8 | 3.03 | 1.95 | 14.6 | 4.71 |
| 16 | 2.82 | 1.78 | 17.5 | 6.03 |
| 31 | 2.89 | 1.71 | 25.0 | 8.44 |

Loading scales well to 4 workers (3.6x), reaches 5.8x at 8 and is flat after. Two things hold
it there. The ground triangle tree of one sector is one job of 1.2 s, and the start needs it.
And the streamer loads at most 8 sectors at a time (`max_in_flight`). From 8 to 31 workers the
process burns 10 s more CPU for 0.24 s less wall time: that is spinning and waiting, not work.

Two traps met while measuring this. The first curve showed 41 s of start-up at 1 worker with
the worker only 36% busy; a wake-up test (`cargo run --release -p wts-jobs --example
wake_bench`, worst latency 1.2 ms over 18,000 jobs at 1, 2, 4 and 31 workers) cleared the pool,
and the cause was the PC: other chats' CPU jobs, and other branches rewriting the shared sector
cache with their own format so each run rebuilt its sectors. Curves must use
`--sector-cache <own folder>` and a quiet PC. The thread report now also prints the workers'
zones with CPU and wall time, so a zone that waits shows as wall far above CPU.


### The design, part by part

Each part: what top engines do, what fits this code, what exists today.

**1. The frame as a job graph with declared data access.**
- Top engines: Bungie's Destiny engine and Unity's job system make every job declare what it reads
  and writes; the scheduler orders writers and runs readers side by side, and a checker rejects an
  undeclared access. Naughty Dog runs the whole frame as jobs on fibers. None of them takes a lock
  inside the frame.
- Fits here: a small `FrameGraph` in `wts-jobs`. A node is a name, a closure and two lists of
  resource ids (reads, writes). Built once at start-up, sorted into waves, each wave is one
  `par_run`. A debug build checks declared access with a per-resource borrow flag.
- Today: none. The frame is a straight line in `play.rs` with `threads::section` marks. Those
  marks are the node list to start from.

**2. Simulation, render preparation and GPU submission as stages on snapshots.**
- Top engines: Naughty Dog and Destiny run game logic for frame N while render preparation works
  on N-1 and the GPU on N-2. Each stage reads an immutable snapshot of the stage before.
- Fits here: three stages. Sim (truck, trailer, traffic, later AI) writes a `SimSnapshot`. Prepare
  reads it and writes a `RenderPacket` (camera, mover matrices, HUD quads, streaming requests).
  Submit owns Vulkan and reads the packet. The cost is one frame of latency per stage unless the
  camera is re-read late (late latching), which a driving game needs for steering feel.
- Today: half there. The truck is on its own `play-sim` thread and the frame reads its state
  under a mutex (`sim.state.lock()`), which is a lock in the frame. Render preparation and
  submission are one stage on the main thread.

**3. Parallel culling and draw-list building.**
- Top engines: Frostbite and Unreal cull on many threads into per-thread lists and merge them;
  newer renderers (Unreal's Nanite, the id Tech 7 and Assassin's Creed GPU pipelines) cull on the
  GPU.
- Fits here: static world culling is already on the GPU and should stay there. CPU work that will
  grow is per-object: mover matrices (traffic, trailers), animated parts, shadow and mirror views.
  Each view becomes one prepare job; movers are filled with `par_for` into a preallocated slice.
- Today: static culling on the GPU, 0.002 ms of CPU. Movers are filled on the main thread.

**4. Multithreaded Vulkan command recording.**
- Top engines: one command pool per thread per frame in flight, secondary command buffers or
  several primary buffers per pass, submitted in a fixed order.
- Fits here: one pool per worker per frame in flight in `wts-render`; one job per pass (shadow
  cascades, mirrors, main, HUD), each into its own buffer, submitted in pass order.
- Today: one pool, one thread, 0.03 to 0.05 ms per frame. Splitting it now gains nothing. It
  pays when shadow cascades and mirrors add passes.

**5. Per-thread frame arenas.**
- Top engines: a bump allocator per worker, reset at frame end, tagged by frame so a two-frame
  lifetime is possible (Naughty Dog's tagged heaps).
- Fits here: `wts_jobs::FrameArena`, one per worker plus one for the main thread, handed to a job
  through its context, reset at the frame mark. Two generations, so a prepare job's output lives
  until submit has read it.
- Today: none in `wts-jobs`. The renderer has its own GPU arenas (`chunks.rs`). Frame code avoids
  allocation with reused buffers.

**6. Streaming, cooking, physics, traffic, audio and animation as jobs with priorities and deadlines.**
- Top engines: priority classes plus a per-frame budget, so background work yields before the
  frame needs the cores; long jobs are cut into slices.
- Fits here: the three classes exist. Add a deadline to streaming jobs (the frame at which the
  sector is needed, from speed and distance), so the nearest sector is built first. Cut long jobs
  (ground tree, obstacle shapes) into slices under about 2 ms. Move the remaining private threads
  (`obstacles`, `sector dispatch`, `sound-load`, `collide lines`) onto the pool.
- Today: classes yes, deadlines no. Five private threads beside the pool. Traffic steps in a job.
  Audio mixing stays on the device's own thread, as every engine keeps it.

**7. Core layout: performance and efficiency cores, SMT, cache, pinning, count.**
- Top engines: read the topology at start; frame-critical workers go on performance cores, one
  per physical core; background work goes to efficiency cores and SMT siblings; Windows power
  throttling is switched off for frame workers. Hard pinning is used sparingly because it fights
  the OS scheduler on a busy PC.
- Fits here: `wts_jobs::topology` reads `GetLogicalProcessorInformationEx` (core efficiency
  class, SMT pairs, cache sharing). Frame-critical workers: one per performance physical core,
  minus one for the main thread. Streaming and background may also run on the rest. Use CPU sets
  (a soft preference) before hard affinity.
- Today: workers = logical cores minus one, all equal; `pin_workers` exists and is off.

**8. NUMA-safe and false-sharing-safe data.**
- Top engines: per-worker data padded to the cache line (128 bytes on current x86 because of the
  adjacent-line prefetcher); memory first touched by the thread that uses it; workers never write
  to neighboring elements of a shared array in the hot path.
- Fits here: keep `Padded` on every per-worker structure; `par_for` chunks sized so two workers
  do not share a line of output; per-worker arenas (part 5) are first-touched by their worker,
  which is the NUMA rule too. Desktop gaming PCs are one NUMA node, so no more than that.
- Today: queues and counters are padded. Not measured beyond `frame_bench`.

**9. The same result whatever the thread count.**
- Top engines: fixed simulation step, jobs write only their own output slot, results merged in
  index order, no shared random generator, no dependence on which worker ran what.
- Fits here: this is already the rule in the obstacle and ground builds (parts made in parallel,
  joined in package order). Make it the rule for every graph node, and check it: the
  `--fixed-step` state hash must be equal at `--workers 1` and at all workers.
- Today: holds for what exists. The Barstow `--fixed-step` hash is `46e4c9254d89a97d` at 1, 4 and 31 workers, with and without `--traffic` (six runs).

### The road, in order

Every step is measured the same way: the scaling curve (mean and p99 frame time, start-up time,
with `--workers 1, 2, 4, 8, 16` and all), one round, exclusive GPU, plus the `--fixed-step` hash
at 1 worker and at all.

| Step | What | Expected gain | What it breaks for other workers' code | State |
|---|---|---|---|---|
| 0 | `--workers N`, scaling curve, `--thread-report`, `--fixed-step` hash | The yardstick | Nothing | Done in this task |
| 1 | Present and HUD overlap the GPU; idle workers asleep; caller takes chunks; job classes from non-worker threads | Measured above | Nothing | Done in this task |
| 2 | Loading on the workers: obstacle shapes, generated meshes, ground parts | Measured above | Nothing | Done in this task |
| 3 | Ground triangle tree built in parallel or cached; generated meshes decoded once and shared by drawing, ground and obstacles | Start-up and sector arrival: about 1 s per sector at the start, less CPU per streamed sector | `SectorCollision` and `collide` take a shared decoded mesh; small signature change | Follow-up |
| 4 | Private threads onto the pool (`obstacles`, `sector dispatch`, `sound-load`); deadlines on streaming jobs | No polling; nearest sector first; the curve at 4 workers stops losing to oversubscription | `contact.rs` obstacle hand-off changes shape | Follow-up |
| 5 | Sim snapshot without a lock: the sim publishes an immutable snapshot (swap of an `Arc` or a triple buffer); the frame never waits for the sim | Removes the only lock in the frame; small today, needed before step 7 | Anything reading `sim.state` directly (HUD, sound state, traffic) reads the snapshot | Follow-up |
| 6 | `FrameArena` per worker and `FrameGraph` with declared access; the `play.rs` sections become nodes | None alone. It is what lets many chats add frame work without adding main-thread time | `play.rs` loop body moves into nodes: every hook in it (traffic, HUD, sound, day and night) is touched once. Land in one coordinated merge | Follow-up, one worker, coordinator-led |
| 7 | Render thread: prepare writes a `RenderPacket`, a submit thread owns Vulkan, records, submits and presents | About 0.2 ms per frame off the main thread today (up to 25% of a 0.7 ms frame at the lowest GPU cost); more as passes are added | `Renderer` is no longer called from game code; calls like `renderer.movers_set` become packet writes | Follow-up after step 6 |
| 8 | Per-pass command recording jobs with a pool per worker; one prepare job per view | Scales with pass count: nothing today, the main lever once shadow cascades and mirrors exist | Pass code must not touch shared renderer state while recording | When mirrors or shadows land |
| 9 | Topology-aware worker layout and CPU sets; frame workers on performance cores | Lower p99 on hybrid CPUs; little on this PC (all cores equal) | Nothing | Needs a hybrid-CPU test PC |
| 10 | Traffic, AI, animation and trailer physics as graph nodes with `par_for` over vehicles | This is where frame time starts to fall with cores: per-vehicle work is the first large per-frame CPU cost | Traffic step API takes a snapshot and a slice | With traffic growth |

The honest order of gains: steps 3 and 4 help now (loading). Steps 5 to 7 are structure and gain
little until the frame has CPU work to spread. Steps 8 and 10 are where the 4-to-32 curve bends,
and they depend on content (mirrors, shadows, traffic) that is arriving on other branches.

## Checks

- Same simulation run to run: three `--fixed-step` Barstow runs before change 4 (two with overlap,
  one `--no-overlap`) and three after it all print state hash `39f891fd4e2c795f` over 3601 steps. After the merge of main the hash is `46e4c9254d89a97d` (main changed the truck), equal at 1, 4 and 31 workers.
- Same obstacle bytes and same ground mesh: `collide_par` and `ground_par` above.
- Pictures: with `--fixed-step` the three scripted shots are taken at the same truck pose in every run. The late shot (`chase-brake.png`, world fully loaded) matches between the build before change 4 and the build after it: 9 of 2,073,600 pixels differ by more than 2 levels, 1 by more than 8 (`ots diff`); two runs of one build differ by the same 1 pixel. Overlap against `--no-overlap`: 9 pixels over 2, 1 over 8. The two early shots (`chase.png`, `interior.png`) differ on road and building textures by 3 to 57% of pixels, and two runs of the same build differ from each other just as much (57%): textures are still streaming in at that point and how far they have got depends on wall time. Truck, sky and geometry edges match in those shots. No baseline picture from before change 1 exists at a fixed pose (the flag came with this work); the free-running baseline shots were taken at different poses and cannot be compared pixel by pixel.
- `just drive-check`: PLAY PASS.
- Change 5 (2026-12-06):
  - Ground tiles on one thread and on 31 workers: same vertices and triangles in every tile
    (`ground_par`, sectors -26,4, -25,4, -26,5 and two more). Obstacles: `collide_par` same bytes.
  - Tiles against the one tree they replace are **not** bit-identical. `ground_par` casts 7 to
    9.5 million rays a sector (down every 3 m, slanted, up from below) at both: 0 rays hit in one
    and miss in the other, 0 differ by more than 1 mm, 0.05 to 2% have other bits (largest
    difference 0.03 mm), and 2 to 11 rays a sector hit a crease and return the other face's
    normal. Where two layers of ground lie in one plane, which one a tree reports is float
    rounding; the one tree's choice was no more right.
  - So the `--fixed-step` hash changed: `46e4c9254d89a97d` on the build before, `216092815fb648bb`
    after, equal at `--workers 1` and at 31 workers (3601 steps, moved 166 m in both builds).
  - Pictures, late fixed-step shot (`chase-brake.png`): 1 worker against 31 workers, 13 of
    2,073,600 pixels differ by more than 2 levels, 0 by more than 8. Before against after, 25%
    differ by more than 2 and 5.8% by more than 8; side by side they show the same scene, and the
    difference picture is thin lines on edges (trees, guardrail, lane lines), which is what a
    truck pose a fraction of a pixel away gives. Not proven beyond that look.
  - Parallel asset reads have no byte check of their own; the 1-against-31-workers picture is
    their check.
  - `just drive-check`: PLAY PASS after the merge of main.

Not checked: other PCs and core counts (8 or fewer cores would show different job-system
numbers); ETS2 maps; Tracy captures (the zones exist, the tables here come from the recorder).

## Cost report (A/B that holds under load)

`ots play ... --cost-report [PATH]` prints one TSV (also written to PATH): per system, calls per
frame, mean / p50 / p99 own thread CPU time per call (QueryThreadCycleTime, children taken out,
percentiles from 3%-wide buckets), CPU per frame, and share of the main thread's CPU per frame.
Zones are the same `zone!`/`span!`/job zones as `--thread-report`; scope `main` is the frame
thread, `other` sums the worker threads by zone name. Off: one relaxed atomic load per zone, as
before. On: two cycle reads and a bucket increment per zone, buffers made at start, none in a
frame. Code: `crates/wts-trace/src/cost.rs` (hook `crates/wts-app/src/cost_hook.rs`). Not wired into
the headless sim.

Compare: `ots cost-diff A.tsv B.tsv [--pct 10] [--floor-pp 0.3]` compares **share**, flags main
systems that moved over `--pct` percent and `--floor-pp` points of the frame, and prints the
noise of the pair (median and largest share move of systems over 2% of the frame).

Noise, five runs of one build (Barstow route-follow, `--seconds 90 --vsync --size 960x540`,
other jobs sharing the machine): wall frame time 7.3 to 9.8 ms (35% spread); main-thread CPU per
frame 986 to 1283 us (30%), and all zones moved together (a slow run costs every zone 25% more).
The share of the frame does not: `render: record commands` 34.7 to 35.7%, `present` 18.7 to
21.0%; over every pair the median share move of systems over 2% of the frame was 4 to 8%, the
largest 12 to 19% (texture streaming, which follows the world). So compare shares, take
differences under about 10% as noise, and repeat a pair when it matters. A change that slows
every system equally shows only in the `(main thread)` row, which is machine speed too: check it
with two runs of each build.
