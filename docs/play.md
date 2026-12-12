# `ots play`

How the drivable build works, one section per part. Add a section when you add a part.
`ots play --help` lists the flags and keys.

## Sound

Written 2026-12-05. Code: `crates/wts-audio/src/session.rs`, `truck_sound.rs`, `truck_synth.rs`,
`measure.rs`. The hook in `crates/wts-app/src/play.rs` is four marked places ("sound hook").

### What you hear

| Sound | Source today | Follows |
|---|---|---|
| Engine | synthesized: firing-frequency overtones for 6 cylinders (3 firings per turn) | rpm sets the pitch; load fades from a soft loop to a bright one; a lumpy idle layer fades out by 1,100 rev/min |
| Turbo whine | synthesized | estimated boost (load times rpm), with a spool-up lag |
| Exhaust brake | synthesized | `engine_brake` in the state; the simulation does not have one yet, so it stays silent in play |
| Tires | synthesized band noise | speed, surface kind (only asphalt is sent yet) |
| Wind | synthesized low noise | speed squared |
| Gear change | real `gear_air_1..3` from `sound/truck/effects.bank`, else a synthesized clunk | the gear number changing |
| Air release | real `air_brake_1..7` from the same bank, else a synthesized hiss | the brake pedal coming up after 25% or more |
| Parking brake | real `handbrake_1` from the truck's own bank, else synthesized | the parking brake changing |
| Turn signal | real `blinker_on` and `blinker_off` from `sound/truck/interior_blinkers.bank`, else synthesized ticks | `[` and `]` |
| Horn | the first `*horn*` sample of the bank `sound/truck/default/horn_default.soundref` names, else two synthesized notes | H, while held |

- Real samples are read from the player's own install at run time, on a loader thread, and
  picked by sample name only. Nothing from the game is in the repo. The start-up line
  `sound: real samples: ...; synthesized instead: ...` says which were found.
- In the cab (camera key C) every loop is swapped for a low-passed, quieter copy over 0.12 s;
  the blinker gets louder and outside sounds quieter.
- Flags: `--mute`, `--volume X` (0 to 2), `--sound-wav FILE`. Keys: F11 mute, H horn, `[` and `]`
  turn signals. The four keys are read from the keyboard state inside `wts-audio` while the
  window is in front; they move to `wts-input` actions when it has them.
- The sound goes quiet (40 ms fade) while the window is not in front, and comes back with it.
  A scripted run does not pause.

### Why it does not stutter

- The audio thread is the sound card's own callback thread. It reads a wait-free command
  queue and mixes; it never waits for the game.
- The game thread sends each frame's pitch and level for 13 looping voices. When a frame takes
  a second (a dragged window, a sector load), the loops keep playing at their last values.
- No sound card, or a busy one: one line at start-up, and the game runs silent.
- One update of the truck's sound makes zero heap calls (test `truck_sound` in `wts-audio`).

### Checks without ears

```
ots play --script --hidden --mute --sound-wav out/play/sound.wav
```

- `--sound-wav` feeds the same states to a second, offline mixer and renders each frame's
  play time into memory (up to 130 s). At the end the file is written, read back and measured:
  peak, RMS, clipped samples, gaps (5 ms or more of silence while the engine turned), and the
  strongest low frequency against the firing frequency (rpm / 60 x 3) at five times.
  It prints `SOUND PASS` or `SOUND FAIL`. The file ignores mute, volume and focus.
- The same run prints `sound thread:` lines for the real device: callbacks, mean and worst
  callback time, the longest wait between callbacks, and two underrun counts. WASAPI does not
  report underruns, so they are counted as callbacks that took longer than their buffer plays
  (`overran`) and callbacks that started later than twice the previous buffer plus 5 ms (`late`).
- `--mute` keeps the device open and the audio thread mixing, so the timing is the same as
  with sound on.

### Measured 2026-12-05

`ots play --script --hidden --mute --sound-wav FILE`, Kenworth W900 at Barstow, 60 s, other
sessions using the PC at the same time. It printed `PLAY PASS` and `SOUND PASS`.

| | |
|---|---|
| WAV | 59.58 s at 48,000 Hz, stereo, 16-bit |
| Peak | 0.361 (-8.9 dBFS) |
| RMS | 0.098 (-20.2 dBFS) |
| Clipped samples | 0 |
| Gaps | 0 |
| Largest step between two samples | 0.233 |
| One-shots played | 22, all from real samples (0 synthesized) |
| Real samples found | air release 7, gear change 3, parking brake, turn signal, horn (24 ms on the loader thread) |
| Loops synthesized in | 39 ms at start-up |

| Time (s) | rev/min | moved in the window | firing Hz | heard Hz | error |
|---|---|---|---|---|---|
| 6.0 | 1,208 | 135 | 60.38 | 59.75 | 0.63 |
| 17.9 | 1,323 | 2 | 66.14 | 66.25 | 0.11 |
| 29.8 | 1,461 | 1 | 73.05 | 73.00 | 0.05 |
| 41.7 | 1,330 | 0 | 66.50 | 66.50 | 0.00 |
| 53.6 | 650 | 0 | 32.51 | 32.50 | 0.01 |

The audio thread during the same run (WASAPI shared mode, 48,000 Hz, 480 frames per callback):

| | |
|---|---|
| Callbacks | 6,722 (67.2 s, start-up included) |
| Callback time | mean 47.4 µs, worst 2,394.6 µs (a buffer plays for 10,000 µs) |
| Longest wait between callbacks | 21.96 ms |
| Underruns | 0 overran, 0 late, 0 device errors |
| Game frames | mean 10.50 ms, worst 675.74 ms |

- The worst game frame took 675.74 ms and no callback came late, which is the check that the
  audio thread does not depend on the frame loop.
- The WAV is 0.42 s shorter than the run: a frame counts for at most 0.25 s of sound.
- The synthesized test (`cargo test --release -p wts-audio --test truck_sound`): 0 heap calls
  in 4,800 updates; pitch error 0.00 Hz at all five times; peak 0.401, RMS 0.111.


### What is not done

- The synthesized engine is a stand-in. Nobody has judged it by ear against the game.
- Engine brake, retarder, surface kinds other than asphalt, rain and the air tank's pressure
  have a place in `TruckSoundState` and nothing in `ots play` sets them yet.
- The cab's low-pass is baked into copies of the loops, so its corner moves with the pitch.
  The mixer needs a filter per voice or per bus to do it properly.
- Sounds are not placed in 3D: everything plays centered.
- The real horn sample is looped whole; if it was not made to loop, the seam will click.

A second run after merging main the same day also printed `PLAY PASS` and `SOUND PASS`:
60.01 s, peak 0.345, RMS 0.095, 0 clipped, 0 gaps, pitch errors 0.68 (engine speed moving),
0.08, 0.05, 0.01 and 0.01 Hz; 6,720 callbacks, mean 45.0 µs, worst 575.0 µs, 0 underruns.

## Dashboard and overlay (2026-12-05)

`ots play` draws a 2D dashboard over the picture. The speed, gear and rpm used to be in the
window title only (the title still shows them).

### What is on screen

| Where | What | Key |
|---|---|---|
| Bottom right | Range and gear (`R`, `N`, `D7`; grey while a shift is in progress). Speed in mph, km/h when the game folder is ETS2. An rpm bar with a mark every 500 rpm; the part past the engine's `rpm_limit` from the truck data is red. `P BRAKE` lamp (red when set). `FUEL n/a` as a placeholder: nothing simulates fuel yet. | always on |
| Top centre | The notice line: one line for 3.5 s (1.5 s when more are waiting), fading out over the last 0.4 s. It moves under the frame-time readout when the two would touch. | posted by code |
| Top left | Frame time and frames per second (mean of the last quarter second), the worst frame of that quarter second, the scene's GPU time, the overlay's GPU time. | F3 |
| Bottom left | The keys. One line when it fits beside the dashboard, two lines when it does not. On at start. | F1 |

Cruise control and the retarder are not shown: `wts_drive::TruckState` does not report either.
When it does, they belong on the lamp row next to `P BRAKE`.

Everything is sized from the window's height (the unit is 1/900 of it), so the layout is the same
at 1600x900 and 2560x1440. All text sits on dark panels (92% opaque), so it does not depend on
what is behind it.

`--no-hud` or `OTS_HUD=0` turns the overlay off (clean pictures). `OTS_HUD=all` starts with the
frame-time readout on, keeps a test notice up and lights the parking brake lamp, for pictures.
`OTS_HUD=map:EAST,SOUTH,SCALE` opens the world map moved from the truck (`docs/ui.md`).

### Posting a notice

```rust
crate::hud::notice("wheel connected");
crate::hud::notice_fmt(format_args!("teleported to {city}"));
```

Any thread. The queue holds 8 lines of at most 96 bytes in a static array; nothing is allocated.
A full queue drops its oldest line. `crates/wts-app/src/hud.rs`.

### The overlay pass

`crates/wts-render/src/overlay.rs`, shaders `overlay.vert` and `overlay.frag`. The module's doc
comment is the API description. In short:

```rust
let mut overlay = Overlay::new(&mut renderer, &system_font()?, &[17.0, 24.0, 52.0])?; // text sizes, px
// each frame
overlay.begin(window_width, window_height);          // window pixels, y down
overlay.rect(x, y, w, h, [8, 10, 14, 235]);          // sRGB bytes, straight alpha
overlay.text(0, x, y, [240, 242, 245, 255], "D7");   // face 0 = the first size
overlay.image(atlas, x, y, w, h, [u0, v0, u1, v1], [255; 4]); // from add_atlas()
presenter.present_with(&renderer, Some(&mut overlay))?;
// for a picture
overlay.draw_on_frame(&mut renderer)?;               // then renderer.read_rgba()
```

- It draws in the present pass, onto the swapchain image after the frame has been copied to it.
  The overlay is therefore at the window's resolution even though `ots play` renders the scene at
  1920x1080 and scales it to the window. There is no extra submit and no extra wait.
- Pictures (`F12`, `--script`, with or without `--hidden`) read the renderer's frame, not the
  window. `draw_on_frame` draws the same quads onto the frame first. The text in a picture is
  pixel-exact only when the window is 1920x1080; at other window sizes it is scaled.
- A frame's quads go into a fixed array and one fixed vertex buffer: 4 atlases, 2,048 quads per
  atlas. Nothing is allocated per frame. Extra quads are dropped and counted.
- One draw call per atlas that has quads. Solid quads sample a white block in the font atlas, so
  the whole dashboard (about 150 quads, 230 with every readout on) is one draw call.
- Text: printable ASCII at up to 4 pixel sizes, rasterized with `fontdue` (MIT) into one 8-bit
  atlas at start-up, and again when the window changes height. Glyphs are placed on whole pixels
  and drawn one texel per pixel.
- The font is a system font read at run time: Bahnschrift, then Segoe UI, Consolas, Arial. No font
  file is in the repository, so there is no font license to carry in a public repo, and the
  program is Windows-only today. On a machine with none of them the dashboard is skipped with a
  message and the game runs without it. `Overlay::new` takes any TrueType bytes, so an embedded
  OFL font is a small change if another platform needs one.

The hook in `play.rs` is five lines marked `HUD hook`.

### Cost, under load

Measured 12-05 on the RTX 4090 with other sessions using the GPU the whole time, so every
whole-frame number is "under load". Scripted run: `ots play --spot barstow --script --hidden`,
60 s, window 1600x900, runs back to back in this order.

| Run | Overlay | Frame mean ms | Median ms | 99th pct ms | Scene GPU mean ms | Present mean ms | Result |
|---|---|---|---|---|---|---|---|
| 1 | on | 83.31 | 99.83 | 180.74 | 76.40 | 0.325 | PLAY PASS |
| 2 | off | 19.77 | 10.23 | 143.85 | 15.24 | 0.312 | PLAY PASS |
| 3 | on | 26.18 | 13.25 | 153.37 | 21.62 | 0.805 | PLAY PASS |
| 4 | off | 77.95 | 76.63 | 119.22 | 70.44 | 0.286 | PLAY PASS |

The whole-frame numbers cannot show the overlay: the same setting swings from 20 to 83 ms with
the other load, and each setting has one fast and one slow run. The overlay's own timers can:

| What | Value |
|---|---|
| Overlay GPU time (timestamps around its pass), mean of a run | 0.007 to 0.065 ms across seven runs; 0.022 and 0.024 ms in runs 1 and 3 |
| Overlay CPU time to build a frame's quads, mean of a run | 10 to 22 microseconds |
| Draw calls | 1 |
| Quads | 150 (default), 231 (every readout on) |

The GPU figure includes waiting for other programs' work when the GPU switches between them
(one frame showed 4.14 ms), so the low end is closer to the pass itself. A quiet-PC on/off pair
is still owed.

### Picture review (window 1920x1080, every readout on)

Checked on a chase and an interior picture from the scripted run. Defects, most serious first:

1. Interior, bottom right (x 1435 to 1890, y 878 to 1050): the dashboard panel covers the truck's
   own gauge cluster and GPS screen. The truck's gauges do not work yet, so the panel is the only
   readout, but it hides part of the cab.
2. Interior, bottom (x 30 to 1385, y 1018 to 1050): the key help crosses the lower rim of the
   steering wheel and the bottom of the truck's dashboard. F1 hides it.
3. Top centre: while a notice fades out (its last 0.4 s) its text is hard to read over bright
   cloud.
4. Dashboard, rpm line: the rpm number is right-aligned in a four-digit field, so a three-digit
   value starts about 10 px right of the bar's left edge.
5. Dashboard, lamp row: the unlit `P BRAKE` label is low contrast on purpose; it is readable but
   faint.
6. Dashboard, top right: `mph` sits about 2 px below the baseline of the speed digits.
7. Pictures at other window sizes (checked 1600x900 and 2560x1440): the layout is the same, but
   the overlay text in the picture is scaled from the window's size and is softer than on screen.

Chase view: nothing overlaps the truck (truck x 835 to 1125, y 425 to 875; the nearest panel is
the help line at y 1018). Readout and notice over bright sky and cloud read clearly on their
panels. Text at 1:1 is sharp.

Not seen in a picture: the lit parking-brake lamp, `R` and `N`, the red part of the rpm bar
filling, and km/h. The scripted run never produces them at the two picture times.

After main was merged (sound in `ots play`), one more run with the overlay on and the GPU at 100%
from other sessions: PLAY PASS, frame mean 72.67 ms, 99th percentile 136.54 ms, scene GPU mean
61.27 ms, overlay GPU mean 0.012 ms, overlay CPU 12.7 microseconds. Present mean was 6.14 ms in
that run against 0.3 ms in the four above; present waits for the frame before it on the GPU, with
or without the overlay, so this needs an on/off pair on a quiet PC before it is blamed on either.

## Where it starts, and long drives

Written 2026-12-05. Code: `crates/wts-app/src/start.rs` (city list, picker, settings file, start-up
timer) and `crates/wts-app/src/play.rs` (start flow, F2, the long-drive script).

### Commands

| Command | What it does |
| --- | --- |
| `ots play` | Asks for a city in the terminal, then opens the window there. |
| `ots play --city NAME` | Starts in that city. Case does not matter. A unique start of the name is enough (`las_v`). |
| `ots play --at x,y,z` | Starts on the lane nearest to that map position. |
| `ots play --spot barstow` | Starts at the fixed Barstow test spot. |
| `ots play --game DIR --map europe --city berlin --truck daf.xf_euro6` | The same on ETS2. The default truck is an ATS truck, so name an ETS2 one. |
| `ots play --city barstow --script --route-follow` | Drives itself along lanes for five minutes and prints PLAY PASS or PLAY FAIL. |

`--city` with a name that matches nothing, or more than one city, stops with the list of names.
The names are the game's own city tokens, so some are cut short (`burlingto_ia`).

### The picker

With no `--city`, `--at` or `--spot`, and not in `--script`, the terminal prints the city list in
columns and waits. Type part of a name and press Enter. One match starts there. Several matches
print those names and ask again. Enter on an empty line starts in the city used last time, or
Barstow the first time. The filter runs when Enter is pressed, not on each key.

The last city is kept in `settings.txt` in the `OpenTruckSim` folder of the user's local app data
folder, one `last_city.<map>` line per map. `OTS_SETTINGS=FILE` moves it; the tests use that.
Nothing is written to the repo or to the game's Documents profile.

### Keys

| Key | What it does |
| --- | --- |
| F2 | Moves the truck to the next city in the list. The title bar shows the city name. |
| R | Puts the truck back on the nearest lane, facing along it. |

After F2 the truck waits above the new spot until the sectors around it are drawn and the ground
is solid, then it is set down. The terminal prints how long that took.

### How the start lane is picked

1. The city list comes from the map's City items. A city has several; the one with the largest
   area is used, because the small ones are often signs out of town. The list is cached beside
   the lane-graph cache. The first read of the ATS map took 15 s, later reads 0.7 s.
2. Road lanes on main roads are searched in rings of 150 m around the city's position. A lane must
   be 40 m or longer, and the spot is 15 m or more from its ends.
3. A lane with a bridge, a roof or terrain above it is skipped (a ray upward from the spot).
4. The truck is set at the highest ground under its length, so on a slope it does not start with
   one end in the road.

### The long drive

`--route-follow` (only with `--script`) plans a route of 12 km or more to another city without a
ferry, then follows it with lane changes. It tries up to 10 cities and takes the route whose point
after the planned distance is farthest from the start. `--to CITY` picks the target, `--cruise MPH`
the speed (65), `--seconds S` the length (300). Speed in bends is limited to 1.8 m/s² sideways,
and braking for a bend to 1.6 m/s².

The run fails when any of these is true: a frame was drawn with a needed sector missing; a frame
waited for ground; a sector failed to load; the truck was more than 5 m off its lane; it drove
less than half of cruise speed times the run length; it rolled over; private memory at the end was
more than 1.25 times its value after the first minute.

`--teleport-every S` is for tests: it does what F2 does every S seconds of a scripted run.

### Measured 2026-12-05

All numbers are under load: other sessions were building and using the GPU on the same PC.

Launch to first drivable frame (process start to the first frame with every sector around the
truck drawn and the ground solid):

| City | Total | World around the start | Renderer | Program load | Lane graph | Archives | Definitions | Truck model |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| las_vegas | 2.09 s | 0.78 s | 0.47 s | 0.25 s | 0.16 s | 0.13 s | 0.10 s | 0.09 s |
| seattle | 2.62 s | 1.37 s | | | | | | |
| chicago | 4.80 s | 3.35 s | 0.63 s | | | | | |

Loading the sectors around the start is the largest part and it grows with the city. Under heavier
load the same three starts took 3.45 s, 4.54 s and 9.26 to 13.4 s. Creating the renderer varied
from 0.47 to 3.5 s, and program load once took 5.74 s. A start through the picker (las_vegas) took
2.0 s after Enter. `ots play` prints these parts on every start (`start-up parts:`).

Five-minute drive, `ots play --city barstow --script --route-follow --hidden --mute`:

| What | Value |
| --- | --- |
| Result | PLAY PASS, route to fresno, 20.5 km over 391 lanes |
| Frames with a needed sector not drawn | 0 of 54,866 |
| Frames that waited for ground | 0 |
| Sector loads | 18, 0 failed |
| Driven | 6,722 m, 5,927 m from the start, top speed 64.0 mph, upright at the end |
| Worst distance from lane center | 4.76 m (during lane changes) |
| Frame time | mean 5.46 ms, median 2.13, 99th percentile 45.49, 99.9th 73.48, worst 238.63 ms |
| Worst frame, where | GPU 238.1 ms (GPU shared with other sessions) |
| Streaming on the main thread | mean 0.002 ms, worst 1.348 ms |
| Truck part of the frame | mean 0.007 ms, worst 0.201 ms |
| Physics step | mean 30 µs, worst 587 µs |
| Private memory | 16,998 MiB at the start, 17,672 after one minute, 19,997 at the end, highest 20,070 |
| GPU memory | 9,352 to 9,751 MiB |

Private memory rose by 2.3 GiB between 150 and 240 s, when sectors not loaded before arrived, and
was flat the rest of the time. The run before the last merge of main gave the same shape (17,141
to 19,298 MiB) with 72,369 frames, mean 4.13 ms.


F2 path, `--teleport-every 15` for 75 s: PLAY PASS, 4 moves. From the key to drawn and solid:
baton_rouge 8.52 s, beaumont 7.96 s, bellingham 8.53 s, bend 4.95 s. 55 sector loads, 0 failed.

ETS2: `--city berl` starts in Berlin in 3.94 s and `--city calais` in 2.34 s.

### What is not done

- ETS2 is not drivable yet. The truck starts on a lane, then falls through the world within 10 to
  15 s at Berlin, at Calais and at the spot in `docs/ets2.md`. The ground under the lanes ahead is
  missing. The DAF is drawn as boxes, and 1,597 materials at Berlin are not in the store.
- F2 was tested through `--teleport-every`, which runs the same code. The key itself was not
  pressed in a visible window.
- No run reached the edge of the map, so driving off the last sector is untested. Lane ends inside
  the map were not tested on purpose either.
- The picker filters on Enter, not on each key.
- Private memory is 16 to 19 GiB with about 14 sectors loaded. It rises when sectors not seen
  before arrive and does not fall when they leave.
- The gearbox hunts between 1st and 2nd on an 11% grade at full throttle (2 to 5 mph). That is in
  `wts-drive`.
- Picture defects seen at the starts and on the drive: bright green strips along road edges and
  sky-blue specks along the shoulder (Barstow to Fresno); a terrain sheet over one Chicago road,
  holes in Chicago terrain and blocky trees; bushes on the road and a stretched barrier texture in
  Las Vegas.

## Play check (`just play-check <scenario>`, 2026-12-11)
`just play-check career-two` builds `ots` and `crates/wts-playcheck`, then runs `play-check` under the GPU queue. It makes a disposable profile under `run/playcheck-<scenario>/profiles` (brand set, no save), starts `ots play --first-job --career bakersfield --career-auto --script ...` with `--career-deliver-after 8,3`, and reads the `playcheck:` lines `ots` prints at each checkpoint: `taken N`, `delivered N booked|driven payout P xp X`, `results N`, `continued N`. After each Continue and its autosave it copies the profile, reads `save/autosave/game.sii` with wts-save and asserts: balance is $1,500 plus every payout once, XP is the sum, the delivery log has one row per delivery and each row carries its own payout and XP, no job is left. Then it starts `ots play --profile <copy> --econ` (as Continue Career does), compares the balance and XP the app read with the save, and re-reads the save.
- The shortcut is `--career-deliver-after S1,S2,...` (career_hook.rs): the k-th taken job is booked as delivered S seconds of play after its take, once; a negative value leaves that job to the yard driver. Every delivery is labelled `BOOKED` or `driven` in the check output; a booked delivery is never reported as driven. `--career-deliver-at S` is the older single shortcut. Unit tests: `career_deliver_after_fires_once_per_taken_job` (ots) and `double_pay_at_pickup_fails`, `payout_on_the_wrong_row_fails` (wts-playcheck: the two failures the pre-6c5c8798 build had).
- Every delivery now opens the results screen (first-job.md 4, desktop-jobs-complete.md 2): the first goes on to Company Branding, later ones, on Continue, to the desktop over the world.
- A reloaded career: the menu's Continue Career now passes `--career HQ --rules --career-profile DIR` for a save with an HQ (ui/front_end.rs); `career_hook::take` then reads the save's flags and locked screens and, with no job in it, opens Company Branding (profile without a logo, firstjob-complete E R31) or the career desktop once the world is up. `just play-check career-reload-continue`: delivery 1 booked, save, quit; `ots menu --shot --do click:1002` on a copy of that profile prints the arguments Continue Career builds (`drive-args`), run B starts `ots play` with them, takes job 2 through the desktop, delivers it, Continues and saves; every save is parsed and reloaded through the app (numbers compared, deliveries logged read back from the save). Labels must match the scenario (booked,booked / driven,booked), payouts and XP must be positive, and each log row must name the delivered job's cargo and destination. `playcheck:` lines print only with `--playcheck`.
- Results screen: Time taken counts from the job's own take minute (E R7), not the career start; the job prompt ("Drive to ...") is not drawn under career screens. Driven distance 1,093 yd for a booked delivery is the stock clamp (E R4, R6), not a stale value.
