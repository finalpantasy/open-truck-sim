# Load trace: process start to the first drivable frame

Measured 2026-12-05 on branch `claude/m1-load-trace-8484bb`, release build, `wts fly` at the
Barstow spot (`bench/route-load-barstow.json`, view step 2), cooked cache and sector cache
already built. Three runs per case. Every number below comes from these runs.

**Result (all timings under load: other workers' CPU and GPU jobs were running).** Warm: 4,258 ms (4,152 to 4,542). Cold: 4,749 ms (4,683 to 4,813). The disk is
not the problem: a cold OS cache adds 491 ms (12 %). 74 % of the wall time is one stage,
sector prepare, and inside it one job that bends curve models for a sector 5,383 m from the
camera. The 8 sectors within 4,000 m are drawable at 2,355 ms warm, 2,721 ms cold.

## How it was measured

- `WTS_LOAD_TRACE=<file>` turns on `wts_trace::load`: marks, scopes with thread CPU time,
  mapped-range touches, read queue events, and a sampler thread (ReadFile counts and bytes,
  hard page faults every 80 ms). The file is written at frame 30.
- `wts-loadtrace report` turns trace files into the tables here. `wts-loadtrace purge` and
  `probe` make and check the cold case.
- Wall time is from the process creation time. CPU time is thread cycle time over a
  calibrated TSC rate, so it counts all worker threads.
- Runs went through `spira-tool heavy --gpu` at BelowNormal priority on a machine that other
  workers were using (CPU and GPU). Expect lower numbers on an idle machine.
- The renderer draws offscreen. There is no swapchain and no present, so "first frame
  presented" is the first `render()` that returns. `wts fly` renders nothing until every
  sector within the load radius (5,500 m, 14 sectors here) is drawable. That frame is the
  "drivable" frame in the totals. The 4,000 m figure (object distance, 8 sectors) is given
  beside it.

Not covered: a cold driver shader cache (it cannot be cleared without admin rights), a
windowed swapchain, an idle machine, any other start spot.

## Timeline

Median of 3 runs under load, lowest to highest in brackets. CPU ms is summed over threads. MiB and count
are bytes and items the stage handled.

| stage | warm wall ms | warm CPU ms | cold wall ms | cold CPU ms | MiB | count |
|---|---:|---:|---:|---:|---:|---:|
| 1 process start to `main` | 236 (235 to 236) | 0 | 236 (228 to 237) | 0 | | |
| 2 game archives: open, map, entry tables | 122 (122 to 123) | 263 | 154 (152 to 156) | 308 | | 77 archives |
| 3 world defs parsed from the game archives | 98 (90 to 105) | 194 | 111 (110 to 126) | 214 | 1.0 | 637 files |
| 4 cooked index and sector builder open (catalog and index) | 9 (9 to 10) | 20 | 10 (10 to 16) | 22 | | |
| 5 jobs, I/O threads, streamer, loader | 2 | 6 | 2 | 5 | | |
| 6 renderer create | 483 (458 to 484) | 469 | 499 (454 to 517) | 434 | 1.2 | 17,482 ReadFile calls (driver) |
| &nbsp;&nbsp;Vulkan loader and instance | 172 (159 to 174) | 166 | 174 (156 to 189) | 168 | | |
| &nbsp;&nbsp;device (pick 3 ms, create 80 ms; no swapchain) | 83 | 65 | 90 | 67 | | |
| &nbsp;&nbsp;shader modules | 0.1 | 0.1 | 0.1 | 0.1 | 0.05 | 8 |
| &nbsp;&nbsp;pipelines, all 8 | 2.4 (2.0 to 2.5) | 2.2 | 2.4 (2.2 to 3.0) | 2.1 | | 8 |
| &nbsp;&nbsp;render targets, samplers, small buffers | 12 | 2 | 13 | 2 | | |
| &nbsp;&nbsp;reserve scene arrays (8,300 MiB of GPU memory) | 210 (209 to 211) | 32 | 215 (204 to 221) | 33 | | |
| 7 first sector set requested to every start sector drawable | 3,296 (3,224 to 3,571) | 13,307 | 3,760 (3,678 to 3,773) | 14,239 | 450 | 14 sectors |
| &nbsp;&nbsp;reads: sector cache files | 96 (87 to 105) | 0 | 129 (118 to 147) | 0 | 450 | 14 reads |
| &nbsp;&nbsp;sector decode | 271 | 558 | 243 | 545 | 450 | 14 |
| &nbsp;&nbsp;models: page-in of mapped pack ranges | 83 | 91 | 346 | 208 | 136 | 3,337 |
| &nbsp;&nbsp;models: decompress (zstd) | 346 | 604 | 344 | 608 | 136 in, 451 out | 3,337 |
| &nbsp;&nbsp;textures: page-in of mapped pack ranges | 457 | 546 | 1,277 | 979 | 1,271 | 1,869 |
| &nbsp;&nbsp;textures: decompress (zstd) | 1,222 | 2,217 | 1,361 | 2,368 | 1,271 in, 1,890 out | 1,869 |
| &nbsp;&nbsp;mesh decode, baked meshes (copy) | 236 | 189 | 214 | 185 | 239 | 15,093 |
| &nbsp;&nbsp;mesh decode, curve models (bend from recipes) | 2,913 (2,841 to 3,113) | 7,101 | 3,087 (3,067 to 3,147) | 7,214 | 12.3 | 4,479 |
| &nbsp;&nbsp;material info (`.mat` read from the game archives) | 319 | 265 | 346 | 290 | 1.5 | 5,674 reads of 4,735 files |
| &nbsp;&nbsp;upload: copy to staging (main thread) | 333 (329 to 373) | 330 | 361 (359 to 365) | 358 | 3,908 | 495 |
| &nbsp;&nbsp;upload: GPU submit and wait (main thread) | 127 | 20 | 130 | 21 | | 495 |
| &nbsp;&nbsp;&nbsp;&nbsp;of which textures | | | | | 354 | |
| &nbsp;&nbsp;upload: all main-thread upload work (the two rows above plus add chunk and place chunks; median of the per-run totals) | 527 | | | | | |
| &nbsp;&nbsp;main thread waiting for jobs | 2,806 | | 3,235 | | | |
| 8 first frame | 12 (11 to 13) | 6 | 4 (4 to 4) | 8 | | |
| **Total, process start to first frame with all 14 sectors** | **4,258 (4,152 to 4,542)** | **14,274** | **4,749 (4,683 to 4,813)** | **15,227** | | |

Rows inside stage 7 run on several worker threads at once. Their wall figures are summed
scope times, so they add up to more than the stage. The pipeline times are 0.0 to 0.4 ms
each: one compute (cull, 0.2 ms) and seven graphics pipelines. The driver's own shader cache
was warm in every run.

Milestones from process start, under load:

| milestone | warm ms | cold ms |
|---|---:|---:|
| first sector set requested | 949 | 1,010 |
| first chunk prepared | 1,249 (1,232 to 1,267) | 1,427 (1,376 to 1,508) |
| camera's own sector drawable | 2,116 (2,085 to 2,140) | 2,462 (2,386 to 2,484) |
| all 8 sectors within 4,000 m drawable | 2,355 (2,303 to 2,388) | 2,721 (2,637 to 2,777) |
| last chunk prepared | 4,116 (4,013 to 4,367) | 4,599 (4,546 to 4,675) |
| all 14 start sectors drawable | 4,246 (4,141 to 4,529) | 4,745 (4,679 to 4,810) |

Spread: warm total 390 ms across three runs (9 % of the median; one run was slower in the
bend stage), cold 130 ms (3 %). Two more warm runs outside the set gave 4,669 ms (before the
set, machine busier) and 4,460 ms (after it).

What the table shows:

- **Process start to `main` costs 236 ms with zero CPU in our process and 12 hard faults.**
  It is the same warm and cold, although the cold case purges `wts.exe`. The time is spent
  by the OS before our code runs. The trace cannot see inside it.
- **Curve models take 7.1 s of CPU, half of all CPU in the load.** 4,479 recipes (12.3 MiB)
  become 63.9 million vertices. Baked meshes hold 6.4 million vertices and cost 0.19 s.
- **Texture work decodes 1,890 MiB to show 354 MiB.** Every texture is decompressed with all
  its mips. 354 MiB of mips are on the GPU at the first frame.
- **Reserving the scene arrays takes 210 ms** for 8,300 MiB, of which 3,553 MiB is in use at
  the first frame. It took 1,585 ms in one earlier run with less free VRAM.
- 78 textures and 5 models were decoded twice by jobs racing for the same asset.
- `material info` made 5,674 `.mat` reads (4,735 distinct files) from the game archives while loading. Fixed since: see "Materials from the cooked cache" below. The goal
  says a load reads only the cooked cache.

## Dependency slice

Bytes read from disk or paged in for the start set, against the bytes the sectors within
4,000 m used. An asset shared by a near and a far sector counts as needed.

| source | read MiB | ranges | needed within 4,000 m, MiB | ranges |
|---|---:|---:|---:|---:|
| sector cache files (whole-file reads) | 450.3 | 14 | 243.4 | 8 |
| texture ranges in the cooked packs (mapped) | 1,166.5 | 1,791 | 845.0 | 1,247 |
| model ranges in the cooked packs (mapped) | 135.8 | 3,332 | 73.8 | 2,088 |
| `.mat` files in the game archives (mapped; distinct files, read 5,674 times) | 1.2 | 4,735 | 0.7 | 2,781 |
| **total** | **1,753.8** | | **1,162.9** | |

**Wasted share: 33.7 % of bytes (33.4 to 33.7 warm, 33.6 cold).** That is 591 MiB read for
the 6 sectors between 4,000 m and the 5,500 m load radius.

Read before the first sector was requested, on top of the table: 1.0 MiB of defs in 637
files from the game archives, and 1.2 MiB in 17,482 ReadFile calls made by the Vulkan loader
and driver.

A second waste the byte count hides: of the 1,832 MiB that the textures on the GPU decode to, 354 MiB
of mips are on the GPU at the first frame. 81 % of the decoded texture bytes are not shown
yet. The packs store each texture as one compressed blob, so the load pages in and
decompresses all of it.

## Critical path

Today's order, warm medians: before `main` 237 ms, then world setup 229 ms, then renderer
create 483 ms, then sector jobs 3,166 ms (request to last chunk prepared), then 130 ms until
the last chunk is uploaded, then the first frame 12 ms. Sum 4,257 ms, measured 4,258 ms.

What runs in sequence and does not have to:

1. **Renderer create (483 ms) waits for world setup and blocks the sector request.** It
   needs nothing from the archives or the index. Run beside world setup and the sector jobs,
   it leaves the path completely: uploads cannot start before the first chunk is prepared
   (310 ms after the request), and by then world setup plus 310 ms (539 ms) is longer than
   the renderer's 483 ms.
2. **Uploads (527 ms of main-thread work: add chunk, place chunks, copy to staging, GPU submit and wait) already overlap the jobs.** The main thread waits
   2,806 ms with nothing to do.
3. **The sector jobs are bound by one job.** Sector (-26,4), 5,383 m away, has an 84.6 MiB
   cache file and its prepare job runs 2,911 ms (2,813 to 3,134), 2,855 ms of it CPU on one
   thread, about 2,490 ms of that bending curve models. The other 13 sectors are all
   drawable by 2,773 ms in the first cold run. That one job then runs alone for 1.9 s.

**If only the critical path remained: 3,774 ms warm (3,694 to 4,058), 4,294 ms cold (4,184
to 4,296).** Each figure is the median of the per-run values (a run's total minus its own renderer time), so it is not the difference of the two medians (cold: 4,749 - 499 = 4,250). The chain is: before `main` 237, world setup 229, sector jobs 3,166, last
upload 130, first frame 12. The saving against today is the renderer's 483 ms.

The path stays that long because of the one bend job. Without the sectors beyond 4,000 m the
same measurements give 2,355 ms warm (all 8 near sectors drawable while the other 6 still
share the workers), and 1,872 ms with the renderer moved off the path.

## How the cold case was made

No reboot and no admin rights. Before each cold run, `wts-loadtrace purge` opens every file
the load can touch with `FILE_FLAG_NO_BUFFERING` and closes it: the cooked cache (index and
3 packs), this trace's own sector cache, the game folder (77 archives) and `wts.exe`. That
is 125 files, 38.7 GiB. Windows drops a file's standby pages when it is opened unbuffered
and no other handle or mapping holds it.

Checked each time with `wts-loadtrace probe`: 64 buffered 4 KB reads at random offsets in six
of the files, straight after the purge. Medians were 65 to 153 µs per read, which is a device
read. The same probe on a cached file gives 3.1 µs. The cold runs then took 18,901 hard page
faults (17,883 to 19,385) against 360 warm.

What this could not guarantee:

- A file another process has open or mapped keeps its pages. Other workers ran `wts` on the
  same cooked cache during the day. The probes say the six sampled files were cold, and the
  hard-fault count says most of the rest was, but not that every page was.
- System DLLs, the Vulkan loader and the GPU driver stayed cached. Stage 6 is warm in both
  cases.
- The driver's shader cache stayed warm. Pipeline creation on a cold driver cache was not
  measured.
- The purge empties the standby list for these files only. It does not flush the drive's
  own cache or the file system metadata.

Cold costs 491 ms more than warm: 32 ms in archive open, 13 ms in defs, 33 ms in the sector
reads, and the rest in page-ins of pack ranges (summed over threads: textures 457 to
1,277 ms, models 83 to 346 ms).

## Read rate and queue depth

The load makes no small unbuffered reads, so the two rates in question (281,000 and 7,000 to
13,000 unbuffered 4 KB reads per second) do not occur in it. What it does:

| | warm | cold |
|---|---:|---:|
| backend reads (buffered, one whole file per sector) | 14 | 14 |
| bytes | 450.3 MiB | 450.3 MiB |
| first submit to last completion | 124 ms (114 to 131) | 144 ms (140 to 178) |
| reads per second | 113 | 97 |
| MiB per second | 3,619 (3,434 to 3,960) | 3,122 (2,530 to 3,227) |
| highest queue depth | 8 | 8 |
| read latency, median and max | 22 ms, 43 ms | 30 ms, 57 ms |
| mapped pack ranges touched | 5,206 (1,407 MiB) | 5,221 (1,404 MiB) |
| page-in time, summed over threads | 649 ms | 3,018 ms |
| 4 KB pages per second of page-in time | 566,000 | 120,000 |
| wall time with a page-in running | 515 ms | 1,452 ms |
| hard faults in the streaming stage | 289 | 18,664 |

Cold page-ins bring 1,404 MiB in through 18,664 hard faults, about 77 KiB per fault, at
967 MiB per second of wall time. Most of the cooked data reaches the load through page
faults on mapped packs, with no queue the backend controls.

To see which regime the drive was in, `read_bench` ran on A: before and after the load runs
(2 GiB file, 1 s per row, unbuffered 4 KB reads):

| path | queue depth | before, reads/s | after, reads/s |
|---|---:|---:|---:|
| blocking `std::fs` | 1 | 1,433 | 1,255 |
| threads + ReadFile | 32 | 2,587 | 14,083 |
| completion port | 1 | 4,725 | 12,382 |
| completion port | 8 | 25,468 | 89,175 |
| completion port | 32 | 154,873 | 353,027 |
| I/O ring | 32 | 78,639 | 74,669 |

**The fast regime was seen both times** on the completion port at depth 32. It was never
near 7,000 to 13,000 there. That range matched other rows: the completion port at depth 1,
and the thread backend at depth 32.

What differed between my two runs: other load on the machine. Before, the queue showed three other heavy
jobs running and the row used 185 % CPU at 206 µs per read. After, it used 390 % CPU at
91 µs per read and went 2.3 times faster. The rate followed the CPU the I/O threads got, not
the drive. This trace cannot say what the two slow earlier runs were. Check their queue
depth and backend first, then the CPU share they had.

## What each "first frame" idea could save at most

Ceilings from the timeline above, all from timings under load. None of these was built.

| idea (ledger) | most it could save, warm | cold | where the number comes from |
|---|---:|---:|---|
| Dependency slice: load only what the first frames need | 1,903 ms | 2,028 ms | total minus the time the 8 sectors within 4,000 m were drawable (4,258 - 2,355; 4,749 - 2,721) |
| Boot snapshot per save point | 2,470 ms (2,403 with all four upload rows, 527) | 2,764 ms | total minus a floor of: before `main` 236, one read of the 3,908 MiB the load uploads at the measured read rate (1,080 ms warm, 1,254 cold), upload 460 (491 cold), first frame |
| Root index with first-use and dependency data | 229 ms | 282 ms | everything between `main` and the first sector request except the renderer (archives, defs, index, loader) |
| Pipeline binaries | 2.4 ms | 2.4 ms | all 8 pipelines, driver cache warm |

Notes on each:

- **Dependency slice.** The ledger says stop if under 0.5 s can move. 1.9 s can. Most of it
  is the one far sector's bend job. The texture side adds a CPU ceiling that the wall figure
  does not show: 3.25 s of CPU goes to paging in, decompressing and copying 1,890 MiB of
  texture data, and 81 % of those bytes are mips not on the GPU at the first frame.
- **Boot snapshot.** The floor assumes the snapshot holds GPU-ready bytes and that Vulkan
  instance, device and array reserve (465 ms) overlap the read. The floor is 1,788 ms warm.
  The ledger's 0.25 to 0.5 s claim cannot hold on this build: before `main` plus instance
  and device is 491 ms with no data loaded. A snapshot of only the near sectors would be
  smaller, but the trace does not split uploaded bytes by sector.
- **Root index.** Before the first sector request the load reads 1.0 MiB in 637 files from
  the game archives and opens the 16.6 MB index. That costs 229 ms on the path (282 cold).
  The 5,674 `.mat` reads during prepare cost another 265 ms of CPU across workers, off the
  critical path except inside the longest job.
- **Pipeline binaries.** Nothing to gain while the driver cache is warm. Cold driver cache
  not measured. The other 481 ms of renderer create (loader and instance 172, device 83,
  array reserve 210) is not something a pipeline binary touches.

Larger than any of the four: moving renderer create beside world setup (483 ms, no new data
format), and the curve-model bend (7.1 s CPU, 2.9 s on the critical path in one job).


## Materials from the cooked cache, grouped pack reads (2026-12-05)

Branch `claude/blissful-carson-1bb1f6`. The loader no longer opens `.mat` files. A sector's
materials, models and textures are each fetched as one batch through `Store::read_many`,
which uses `store::read_plan` (blobs closer than 64 KiB in a pack share one buffered read,
4 MiB at most). The cache format did not change (version 3001): the material blobs were
already in `pack-small.wtsp`.

Same start, same cooked cache and sector cache, warm. **All timings under load**: other
workers' builds, renders and games ran the whole time, and loads took between 4.1 and 24 s
depending on the minute. Runs were taken in before/after pairs and a run was kept only when
its renderer was created by 1.2 s after process start (the figure on a quiet minute is 1.0);
that rule looks at nothing the change touches. Before: the last three such runs of the old
binary. After: the three such runs of the final binary.

| | before | after |
|---|---:|---:|
| process start to first frame, all 14 sectors, ms (median, lowest to highest) | 4,767 (4,070 to 5,026) | 4,486 (4,364 to 5,019) |
| all 8 sectors within 4,000 m drawable, ms | 2,688 (2,287 to 3,989) | 2,498 (2,384 to 3,054) |
| CPU ms, all threads | 15,387 | 14,082 |
| game archive files read while the sectors load | 5,674 (4,735 distinct files, 1.5 MiB) | **0** |
| sector cache reads | 14 | 14 |
| grouped pack reads | 0 | 5,698 (1,310 MiB, gaps included) |
| &nbsp;&nbsp;materials | | 1,122 reads for 5,700 blobs, 94 MiB |
| &nbsp;&nbsp;models | | 2,767 reads for 3,332 blobs, 157 MiB |
| &nbsp;&nbsp;textures | | 1,807 reads for 1,854 blobs, 1,060 MiB |
| read requests the load makes itself (sector files + archive files + pack reads) | 5,688 | 5,712 |
| pack blobs paged in through a mapping | 5,209 (1,232 MiB) | 0 |
| hard page faults while the sectors load | 289 | 0 (0 to 114) |
| material info, CPU ms | 290 | 79 |
| models: page-in, then grouped read, CPU ms | 90 | 92 |
| textures: page-in, then grouped read, CPU ms | 493 | 315 |
| textures decoded (1,854 on the GPU) | 1,871 | 1,854 |
| models decoded (3,332 distinct) | 3,338 | 3,332 |
| longest prepare job, ms | 3,115 (2,750 to 3,281) | 3,065 (2,934 to 3,339) |
| main thread: upload work, four rows, ms | 558 (515 to 2,257) | 711 (572 to 786) |
| &nbsp;&nbsp;add chunk | 6 | 7 |
| &nbsp;&nbsp;place chunks in the scene arrays | 29 | 29 |
| &nbsp;&nbsp;copy to staging | 365 | 457 |
| &nbsp;&nbsp;GPU submit and wait | 158 | 218 |

What the numbers say:

- **Zero material reads from the game archives.** The trace counts every archive file read
  between the first sector request and the first frame (`wts-loadtrace report`, row "game
  archive files read while the sectors load"): 5,674 before, 0 after, in all three runs.
  `ots fly` and `ots play` also print "materials not in the store"; it is 0 here.
- **The wall time did not measurably change.** The medians differ by 281 ms, the ranges
  overlap and the machine's own swing is larger. The path is still the one bend job.
- **CPU fell by 1.3 s (8 %)**, of which material info is 0.21 s and texture read plus zstd
  about 0.57 s. Part of that is the 17 textures and 6 models no longer decoded twice: jobs
  now claim an asset before loading it and other jobs wait for it.
- **The request count did not fall.** Materials group well (5 blobs per read). Models and
  textures do not: their blobs are mostly further apart than 64 KiB, so grouping saves 565
  model reads and 47 texture reads. What changed for them is the kind of request: explicit
  buffered reads the loader issues in pack order, in place of page faults on a mapping.
  Warm, a buffered read costs about what the page-ins did per MiB. A cold run was not made
  for this change.
- Material reads cover 94 MiB for under 2 MiB of blobs, because each sector's batch reads
  its own 64 KiB gaps and the batches overlap. All 59,122 cooked materials sit in 6 grouped
  reads of the small pack (`material_roundtrip` test), so reading that pack's material range
  once at start would replace the 1,122 reads. Not done here.
- The main-thread upload rows are higher after in this set. Nothing in the change runs on
  the main thread and the uploaded bytes are the same (3,979 against 3,991 MiB); the copy
  and the GPU wait are the rows most exposed to the other jobs on the machine.

Picture check. `ots shot --at -95859.92,28.33,12559.27 --look 66.5,19.9` and the streamed
loader's own shot (`ots fly --route bench/route-load-barstow.json --max-seconds 1.2 --shots
<dir>`, picture `B_stream.png`), old binary against new, compared with `ots diff`:

| pair | pixels that differ | by more than 8 | largest difference |
|---|---:|---:|---:|
| `ots shot`: new against new (noise floor) | 137 | 28 | 13 |
| `ots shot`: old against new | 703 | 81 | 17 |
| streamed: old against old (noise floor) | 529 | 61 | 24 |
| streamed: new against new (noise floor) | 723 | 181 | 30 |
| streamed: old against new | 724 | 182 | 154, one pixel |

The pictures are not bit-equal, and they are not bit-equal between two runs of the same
binary either: the cull pass compacts draws in an order that varies, and far coplanar
surfaces flicker with it. The one large difference, pixel 1099,213 (sand against asphalt at
the far junction), was followed over five streamed runs of each binary: dark in 4 of 5 old
runs and 2 of 5 new ones, light in the others. It flips in both. No difference was found
that only the new loader makes.

A second check that does not depend on the camera: `cargo test -p wts-cook --test
material_roundtrip` reads all 59,122 cooked ATS materials through `read_many` and compares
effect, texture slots and attribute bits with a fresh parse of each `.mat`. All equal.

One trap: the first `ots shot` after a cook-key change fills its own texture cache, and that
run drew the road white (21 textures failed). The second run was right. Take comparison
shots from a warm shot cache.

### After merging main (shading parity, 2026-12-05)

Main's shading parity added the effect kind, the leaves mask, `add_ambient`, specular and
shininess to a streamed material. They all come from the parsed `.mat`, so the cooked blob
already carries them: `material_info_of` builds the same record from the blob, and the
leaves masks join the base textures in one grouped batch. Checked again on the merge
(`fe868fc`), main at `5ee0513` as "before", under load, one run each unless said:

- Game archive file reads while the sectors load: 5,639 on main, 0 after (two runs with the
  sector cache warm; 5,851 grouped pack reads). A third run made 7,864 archive reads because
  the shared sector cache had been rewritten by another session and all 14 sectors were
  built again: the sector builder reads the archives, the material path still made none.
- `ots shot` at the pose above, main against the merge: 0 pixels differ. Main against main
  on the same minute: 213 pixels.
- Streamed shot, main against the merge: 196 pixels (largest 30) and 20 pixels (largest 24)
  in two pairs; main against main 21 pixels. One run of the merge taken on a busy minute
  (renderer ready at 2.8 s, 491 MiB of mips on the GPU against 944) differed in 8.9 % of
  pixels: the texture mips had not streamed in by the 1.2 s the shot is taken at.
- `material_roundtrip`: 59,122 of 59,122 equal. `ots play --spot barstow --script --hidden`:
  PLAY PASS, materials not in the store 0.

### Sums in this document that did not agree

- **Upload 527 ms against rows of 333 + 127 = 460.** 527 is the median of each run's total
  over four main-thread scopes that do not overlap: add chunk, place chunks in the scene
  arrays, copy to staging, GPU submit and wait. The timeline listed only the last two, and
  medians of rows do not add up to the median of the totals. `wts-loadtrace report` now
  prints the total and all four rows together (table above: 6 + 29 + 365 + 158 in the
  reruns). The boot snapshot floor used 460; with 527 the warm floor is 1,855 ms and the
  ceiling 2,403 ms, not 2,470.
- **5,674 `.mat` reads against 4,735 ranges.** Both are right and count different things:
  5,674 material names were resolved, each with a file read. Tinted names
  (`file.mat#rrggbb`) share a file, and two jobs sometimes resolved the same name at once,
  so the distinct files were 4,735 (1.2 MiB of the 1.5 MiB). The report now prints both.
- **Cold critical path 4,294 ms against 4,749 - 499 = 4,250.** 4,294 is the median of each
  cold run's own total minus its own renderer time. The total's median and the renderer's
  median come from different runs, so their difference is another number. The report now
  prints the per-run saving as its own row, and the per-run figure is the one to use.

## Run it again

```
set WTS_LOAD_TRACE=out/loadtrace/w1.tsv
wts fly --route bench/route-load-barstow.json --no-shots --max-seconds 1.2 --sector-cache <dir>
wts-loadtrace purge <cook cache> <sector cache> <game folder> <wts.exe>
wts-loadtrace probe <file> 64
wts-loadtrace report warm w1.tsv w2.tsv w3.tsv -- cold c1.tsv c2.tsv c3.tsv
ots diff before.png after.png diff.png
cargo test --release -p wts-cook --test material_roundtrip -- --nocapture
```

## CPU-only load benchmark: `ots load-bench` (2026-12-10)

`ots load-bench --spot barstow [--radius M] [--runs N] [--cook DIR] [--sector-cache DIR]` (crates/wts-app/src/load_bench.rs)
does the CPU side of a warm start with no window, no GPU and no renderer: opens the game archives, world defs, the cooked
store and the sector builder; reads and decodes the sector packages within the radius (default 5,500 m, 14 sectors at the
Barstow spot) from the sector cache (read only; a missing file is an error, nothing is built or written); then reads and
decodes what the chunks would send up: baked models, generated meshes (curve recipes bent on the CPU), material blobs and
their textures (every mip level copied, as the chunk does). It stops where the staging copy begins. Phases run one after
another on the game's job pool (31 workers here), so each has its own wall time; in the game they overlap. The checksum is
a sum over assets of a hash of the bytes produced, independent of job order; every run must match or the command fails.
Its own cost (thread time spent hashing) is printed; at about 1.8 s of thread time over 31 workers it adds roughly 60 ms to
the wall times below.

First measurement, release (LTO off, 16 codegen units, incremental, the queue's profile), 4 runs, machine shared with other
jobs (median, min to max):

| phase | ms | what |
|---|---:|---|
| game archives | 183 (127 to 214) | |
| world defs | 138 (118 to 161) | |
| store + builder open | 15 | |
| sector files read | 96 (80 to 128) | 14 files, 777 MiB |
| sector packages decoded | 133 (119 to 151) | |
| models read+decode | 132 (125 to 160) | 4,193 models, 956 MiB |
| generated meshes (bend) | 347 (284 to 413) | 25,573 meshes, 5,564 recipes |
| materials read+parse | 40 (34 to 59) | 11,663 blobs |
| textures read+decode | 663 (637 to 700) | 3,819 textures, 3,170 MiB of mips |
| **total** | **1,776 (1,601 to 1,809)** | checksum 2b1bd57141da2f25 in all 4 runs |

Reading: textures are 37 % of the CPU start, the bend 20 %, the archive and def reads together 18 %. The 3.1 GiB of
texture mips is zstd plus unshuffle plus the per-level copy into `CookedTexture`; the unshuffle already has fixed-size
copy loops. Not measured: overlap between phases (the game's wall time is shorter than the sum), a cold disk cache, other
spots. No engine speedup landed with this tool: the textures and bend fixes that fit are in wts-app/fly.rs (the per-level
copy, where a mapped view could be handed on) and the bend in wts-world, both outside this task's files.
