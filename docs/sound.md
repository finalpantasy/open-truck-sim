# Sound on the Barstow job: stock against ours

Worker `sound-parity`, 2026-12-06. The owner's slice (`docs/slice.md`) is a Barstow job driven by hand. This page lists
what a driver hears in stock on that job, where the game stores it, and whether `ots play` plays it.

Background: `docs/audio.md` (formats, events, the mixer), `docs/audio-bank-format.md` (event data),
`docs/sound-levels.md` (the level calibration against rendered bank events).

## Step 1: what plays (read from the code on 2026-12-06, not listened to)

"Stock source" is the event the game's own files name (`.soundref` files and bank event lists, `docs/audio.md`
section 2). "Ours" is the default `ots play` (`--sound synth`: synthesized loops, real one-shot samples from the
player's banks). `--sound events` plays the engine, exhaust, turbo, tire and wind events from the bank data and is
opt-in until its pitch check passes.

| Sound | Stock source | Ours today | State |
|---|---|---|---|
| Engine start | the truck bank sample `start` (event `engine/engine`, `engine/play` 0 to 1) | real sample when the crank begins (E); the loudest point, where the engine catches, is at 1.0 to 1.1 s of its 4.2 s (`play_sound --envelope 100`); added 12-06, not heard | plays |
| Engine stop | the truck bank sample `stop` | real sample when the engine switches off; added 12-06, not heard | plays |
| Engine idle and load | `engine/engine` and `engine/exhaust`, by `engine/rpm` and `engine/load` | synthesized loops by rpm and load; pitch checked against rpm in every scripted sound run | plays, not the truck's samples |
| Turbo | `engine/turbo` by `turbo` | synthesized, boost estimated from load and rpm (the physics has no turbo) | plays, estimated |
| Engine brake | `engine/engine` by `engine/brake` | the `brake` parameter is now (1 - throttle) x engine-brake level (inferred, 2026-12-07) in `--sound events`; the synth has its own jake layer | plays (events) |
| Retarder | `retarder` by `retarder` | nothing | missing |
| Gear change | `air_gear` (`effects.bank`, samples `gear_air_1..3`) | real samples, on every change of the gear number | plays |
| Air brake release | `air_brake_2` by `air_pressure` bands (spec section 5; which of `air_brake`, `_2`, `_3` stock plays is unknown, ours plays `_2`) | real samples by pressure band when the brake pedal is let go, louder after a harder press; air pressure is not simulated, so the 0.65 to 0.995 group plays (placeholder) | plays |
| Air dryer purge | `air_cutoff` by `air_pressure` | nothing: air pressure is not simulated (`air_pressure` stays 1) | missing |
| Parking brake | the truck bank's interior stick sample (`handbrake_1` on the W900) | real sample on set and release | plays |
| Tires by speed | `tires.bank`: `asphalt`, `rumble`, `gravel`, `grass` by `<event>/speed`, `skid_speed`, `wetness` | synthesized noise by speed; the surface is never set, so always asphalt; no skid, no wet road | plays, one surface |
| Wind by speed | `noise_aero` by `aero_speed`, `aero_wnd` | synthesized by speed | plays |
| Rain on the cab | `noise_rain` by `rain_int` | nothing, though rain is drawn | missing |
| Indicator tick | `interior_blinkers.bank`: `blinker_on`, `blinker_off` | real samples, on `[` and `]`. No lamps, no stalk, no self-cancel; the keys are read only by the sound | plays, sound only |
| Indicator stalk | the truck bank's `stick_blinker` and `stick_blinker_off` (samples `blinker_stick_3`, `_2`) | real samples when the stalk moves into left or right and when it returns to center (added 12-07, not heard) | plays |
| Wipers | `interior_wipers.bank`: `interior/wipers_up`, `interior/wipers_down` (samples `wiper_up`, `wiper_down`), stalk click `interior/stick_wipers` | both strokes as real samples, the out stroke when the sweep leaves its park and the back stroke at the outer edge (added 12-07, not heard; a scripted run with P, E, E went from 22 to 60 real one-shots); the stalk click and the `rain_int` level are not done | plays |
| Horn | `horn_default.soundref` | real sample while H is held (couple and uncouple moved to T) | plays |
| Air horn | `air_horn_default.bank`, event `horn_air/default`, samples `ahorn_w900_start`, `_loop`, `_stop` | N (stock `airhorn=keyboard.n`): the start, the looped note while held, the stop tail; added 12-07, not heard; N held 2 s in a scripted run: 12 to 14 real one-shots (start and stop tail) | plays |
| Reverse beeper | `effects/reverse` (`effects.bank`, sample `reverse`, looped) | real sample, looped while reverse is selected | plays (added 12-06) |
| Trailer couple | `effects/hook_attach` (sample `clunk`), `effects/trailer_cables` (sample `trailer_cables_connecting`) | both real samples when the trailer couples | plays (added 12-06) |
| Trailer uncouple | `effects/hook_detach` (sample `clunk_off`) | real sample when the trailer uncouples | plays (added 12-06) |
| Lift axle | `lift_axle` | nothing; no lift axle | not on this job |
| Cab against outside view | the `cabin_out`, `wnd_left`, `wnd_right`, `cabin_rot` parameters and the `cabin` and `outside` buses | one-shots and event loops follow the bus table and the window return curves (`truck_buses.rs`); the synth loops keep their baked cab copies; the game has no windows, so the parameters stay at closed | plays, coarse |
| Lights, wiper and other switches | interior stick samples (`interior_sticks.bank`) | hazard, wiper, retarder lever, light switch, high beam and flash-to-pass clicks (12-07, not heard; the last three inferred; flash-to-pass has no key in `ots play`) | plays |
| Other traffic | traffic banks, placed in 3D | nothing | missing |
| World ambience | `sound/world/ambients/` banks | nothing | missing |
| Job and interface sounds | the `ui` bus | nothing | missing |

Counted: 27 rows; 13 play in some form, 13 are missing, 1 does not occur on this job. The stock sources for traffic and interface sounds were not looked up in the files yet.

What the game thread gives the sound each frame (`play.rs`, sound hook 4): rpm, throttle, load, speed, gear, shifting,
brake, parking brake, cab or outside. It does not give: engine on or off, engine brake, turbo, air pressure, surface,
indicators, horn, wipers, rain, reverse, coupling. Indicators and horn come from keys the sound session reads itself.

## Step 2: stock recording and comparison (worker sound3, 2026-12-07)

How it was recorded: Roadwright's `rw-capture` branch (process loopback to a silent virtual output, speakers stay at 0)
merged with `ots-control` in a private branch (`sound3-capture`, `A:/dev/roadwright`, not landed), a fresh home under
`run/`, ATS 1.62 at the owner's autosave (a Western Star 49X with a flatbed of tires in a Nevada yard, NOT the W900 that
`ots` plays), whole-run capture (`RW_CAPTURE_AUDIO`), controls by name through `rw-run game press/hold`, press times in
unix ms, capture start in `<wav>.start`. Ours: `ots play --job 9 --hidden --mute --vsync --sound-wav` with `OTS_KEYS` on the
same timeline. Compared with `wav_events` (levels, onset, dominant Hz, four bands), `wav_timeline`, `bank_levels`
(`crates/wts-audio/examples/`).

What the captures gave and did not give:

- Engine idle in the cab (cam 1), stock and ours agree on loudness and disagree on spectrum (table below).
- Engine off and starter: stock plays a 3 s run-down and a 4.5 s start in the cab; ours matches the length (see table).
- Horn, air horn, wipers, indicators, parking brake, couple: NOT captured. With the engine running they are hidden under
  the idle (rms rise 0 to 0.3 dB in the windows), and with the engine off the SDK `horn` and `airhorn` presses and the
  window keys `h` and `n` gave only a 100 ms click (peak -2.4 dBFS), not a horn. In one run the capture stopped
  delivering frames after the `n` key (nothing recorded for the last 65 s). So those rows are bank-data levels only.
- Clock: the capture runs about 1.5 s ahead of the press log (the engine stop edge, assumed instant). Stock onsets are
  good to about 0.3 s after that shift; the table gives onsets from the engine edges only.

| Sound | Stock (capture, cab) | Ours before | Ours now | Bank data (event render) |
|---|---|---|---|---|
| Engine idle, cab: rms dBFS | -25.4 | -25.6 | -25.6 synth (unchanged); `--sound events` -24.3 | n/a |
| Engine idle, cab: peak dBFS | -13.3 | -22.3 | unchanged | |
| Engine idle, cab: dominant Hz | 122 (64 also present) | 64 | unchanged | |
| Engine idle, cab: bands <120 / 120-500 / 500-2k / >2k Hz, dB | -30 / -32 / -36 / -36 | -26 / -39 / -50 / -60 | `--sound events` after sound4: -27 / -33 / -37 / -38 (synth: -22 / -29 / -39 / -48 in the same window) | `--sound events`: -36 / -45 / -49 / -52 |
| Engine stop: level falls to silence | about 3 s (-29 to -97 dB) | about 3.5 s | same | |
| Engine start, cab: rms over the first 4 s, peak | -39 dB, -27 dB | -- | start sample peak -22.1 dBFS now (computed: bank -10.1 outside, x0.25) | -10.1 dBFS outside |
| Horn, outside / cab peak dBFS | not captured | -17.0 cab, outside about -11 | -5.3 / -17.3 | -5.3 |
| Air horn, outside / cab peak | not captured | -14.7 cab | -0.7 / -12.8 | -0.2 |
| Turn signal tick, cab peak | not captured | -15.1 | -11.9 | -12.0 |
| Parking brake, cab peak | not captured | -12.1 | -9.0 | -9.0 |
| Trailer couple, cab peak | not captured | -22.2 | -19.1 | -6.9 outside, -18.9 cab |
| Horn onset | not captured | 10 ms | 10 ms | event starts at 0 ms |

"Ours before" is the 12-06 build (every one-shot normalized to 0.5 peak times a guessed factor).

### Levels from the bank data (what changed)

Each one-shot is now normalized to the peak the game's own event renders to (`bank_levels`: the event's volume and sample
choice, our mixer), and outside-bus sounds are 0.25 in the cab (`interior_sound_volume`, which the idle-in-cab match above
supports: stock -25.4 against ours -25.6 with that factor). Cabin-bus events (`interior/...`: wipers, turn signal,
parking brake) stay at 1.0 in the cab. Constants and their sources: `peak` in `truck_synth.rs`. Checked: scripted run,
ours reads within 0.5 dB of the bank render for horn, air horn, tick, parking brake and couple (`wav_events`).

Assumptions the data does not settle: which bus each event is on (outside versus cabin, guessed from the path:
`interior/` is cabin), and the distance roll-off (events carry min..max distances, e.g. hook_attach 4..100 m; ours plays
them at the source level with no distance). The wipers, tick and parking brake outside-the-cab factors (0.08, 0.05,
0.3) are still ours.

### RE questions (need a stock rule that the data does not give)

1. What gates the stock horn and air horn (engine on, air pressure, ignition)? The SDK `horn` press played no horn with the engine off.
2. Which bus does each event route to (`IBSB` input bus GUIDs are read but not mapped to bus names), and how does the game apply `cabin_out` to outside events in the cab?
3. 3D: where are the sources (hook, horn, exhaust, wipers) relative to the listener, and which roll-off curve applies between min and max distance?
4. `air_gear` and `air_gear_2` render silent in our reader: which parameter or timeline rule plays them (gear change type, range shift)?
5. Air brake: how does stock choose between `air_brake`, `_2`, `_3` and set the level (pedal travel, air pressure)?
6. Reverse beeper: the `reverse` event renders 0.4 s audible and -20 dBFS; what is the cadence and level the game sets (it loops the sample)?
7. Engine layers: stock idle in the cab has 20 to 24 dB more content above 500 Hz than our synth, and `--sound events` is 9 dB quiet overall. Which layers (exhaust, turbo, interior rattle, ambience) fill that, and with which parameters at idle?
8. Stalk clicks (`stick_blinker`, `stick_wipers`) and the lights switch: which actions trigger them?

Runner notes (Roadwright, not landed): process-loopback capture delivers no frames while the game is silent, so a long
silence shortens the file; use the press log and the engine edges to line it up.

## Added on 2026-12-06

Reverse beeper, trailer couple (clunk and cables) and uncouple, from `effects.bank` by sample name
(`truck_synth.rs`, `RealSamples`). The game thread now also gives the sound whether a trailer is coupled.

Checked: `ots play --job 9 --script --hidden --mute --vsync --sound-wav FILE` at Barstow ended Delivered, PLAY PASS
and SOUND PASS; the log lists all four new samples as found, 60 one-shots from real samples, none synthesized.

Not checked: the run backs in and uncouples after the 130 s the WAV keeps, so the beeper and the uncouple clunk are
not in the recording, and the one-shot count does not say which sounds played. Nobody listened. The levels are
ours (peak 0.5 like the other one-shots, 0.35 to 0.45 of that inside the cab), not read from the events' volumes
and distances. The job started with the trailer already coupled, so the couple sound did not occur in this run.

## Added on 2026-12-07 (worker sound4): the stock rules from `sound-rules.md`

Source: the behavior spec `sound-rules.md` (marks `[data]`, `[code]`, `[inferred]`). Code: `truck_buses.rs` (new), `truck_events.rs`,
`truck_synth.rs`, `truck_sound.rs`, and in `ots` the hook file `sound_extra.rs`.

What each piece does and how sure it is:

- Engine (`--sound events`, the stock banks): `rpm` from the simulation; `load` is the spec's smoothing of the normalized engine torque
  (running `s = 0.8 s + 0.2 x`, shutting down `s = 0.07 x + 0.93 s`, then the A mapping) `[code]`, run at 60 Hz per frame (the
  spec has no dt; the rate is our choice). `x` is the clutch torque scaled between the engine's friction torque (0) and its peak
  torque (1) and `A` is the friction share: this normalization is `[inferred]`. `brake = (1 - throttle) x engine-brake level`
  and `thr_change` = throttle change per second are `[inferred]`; this truck's engine and exhaust events have no `thr_change`
  input, so it does nothing here. The engine event also reads `turbo`, now set (it was not). The idle layers and the turbo curve
  are the bank's own; the spec's numbers are what the reader already evaluates.
  Idle in the cab, four bands against the stock row: see the Step 2 table (events -27 / -33 / -37 / -38 dB against stock -30 / -32 /
  -36 / -36; the synth was -26 / -39 / -50 / -60). Full-throttle driving in `events` is about 3 dB quieter than before
  (`wav_events`, 12 s to 15 s of the Barstow script: -8.6 to -11.6 dBFS), because `load` now follows the delivered torque and not the
  pedal; no stock recording of driving exists to say which is right.
- Buses: `event_bus` is the spec's event-to-bus table. Interior events (stalks, wipers, blinker, parking brake) play on the cabin
  bus: full in the cab view, silent in an exterior view `[code]` (they had a faint outside level of ours before). Outside events
  (horn, air horn, effects, engine start and stop, loops) reach the cab through `window_gain(cabin_out, wnd_left, wnd_right)`,
  built from the return curves `[data]` (window_out -6 dB at `cabin_out` 0 to +4 dB at 1; left and right -7 dB to -42 dB); the
  straight line in dB between the end points and the weighting of the side returns by `wnd_left` and `wnd_right` are `[inferred]`.
  The cab level stays `interior_sound_volume` 0.25 times that gain, and 1.0 with the windows shut: the spec did not find where
  stock applies `interior_sound_volume`, so this is the old level, unchanged. The game has no windows, so `ots` keeps the globals
  at closed. `cabin_rot` is carried and nothing reads it (the spec gives no use).
- Distances: the `[data]` minimum and maximum per event are in `truck_buses::DISTANCE`. The roll-off shape (inverse, `[inferred]`
  from FMOD's default) and the source offsets are placeholders, and `play.rs` passes a distance of 0, so nothing is attenuated
  today (the same as before).
- Air brake: the samples now come from `air_brake_2`'s four pressure groups (volumes -3, -3, -3 and -8 dB `[data]`), with
  `air_brake_3` split at 0.5 loaded as well. Which event stock plays is unknown: ours plays `_2` (`AIR_VARIANT`, placeholder). Air
  pressure is not simulated (the state holds 1), so the full-tank group (one sample, `air_brake_37`) never plays and the
  0.65 to 0.995 group stands in (placeholder).
- Stalk clicks `[code]`: blinker stalk into left or right (`stick_blinker`) and back to center (`stick_blinker_off`), hazard switch
  (`stick_hazard_warning`), wiper stalk position change (`stick_wipers`), retarder lever change (`stick_retarder`). `[inferred]`:
  light switch step (`stick_lights`), high beam toggle (`stick_high_beam`), flash-to-pass (`stick_light_horn`, no key in `ots play`,
  so it never fires). Levels are the sample's own level times the event volume.

Left alone because the spec is silent (not guessed): the horn gate (the horn plays with the engine off here), where stock applies
`interior_sound_volume` and `interior_sound_pitch`, roll-off and source offsets, which air brake event plays, the `air_gear` rule,
the reverse beeper level, the cranking rpm wobble (needs a gearbox value the spec does not name), the `temperature` input, the
`Event Cone Angle` input (exhaust -7 dB at 0 degrees), `retarder` and `trans_rpm` for the retarder sound, the stock `engine_off` states
(ours plays the start and stop samples as one-shots on the engine bus, not through the engine event's `play`), the parking brake
release sound (the bank has a longer `handbrake_2`; ours reuses `handbrake_1`), `start_bad`, and every sound the spec's
parameter list names but the game does not drive yet (`rain_int`, `aero_wnd`, `window_stop`, `obj_distance`, `axle_speed`).

Checked: `ots play --job 9 --script --seconds 40 --hidden --mute --vsync --sound events` (and `synth`) before and after, WAV
measured with `wav_events` (same window of each run, 20 s to 22.5 s, the engine idling): rms -24.6 to -24.3 dBFS, bands as in the
table. A run with `OTS_KEYS` pressing the blinker, hazard, wiper, light, high beam and retarder keys played 44 real one-shots
(17 without them). Not checked: nobody listened; the clicks' levels are not compared with a stock recording; the `--sound events`
pitch check prints SOUND FAIL for the events mode after this change (the mode is documented as opt-in until it passes; the before-run result was not captured).

## 2026-12-07 (worker ots-sound-fix): stock events by default, the truck's own slots

Audit: `run/done/ots-sound-audit.md` (each difference from stock, by event and parameter). What changed:

- `ots play` plays the truck's FMOD events by default (`--sound events`); `--sound synth` keeps the old synthesized loops.
  The `--sound-wav` pitch rows test the synth's rule (loudest partial at the firing rate) and run for the synth only.
- Engine, exhaust and turbo `play` is 1 while starting and running (spec 7 `[code]`). The events play their own start
  and run-down; the bus no longer follows `play`, and no one-shot copies of `start` and `stop` play beside them. Each
  start (`play` rising from 0) starts the instances from the top: before, the engine event ended at its stop command
  after the first engine stop and the truck stayed silent for the rest of the run (`tests/engine_event.rs`).
- No pitch change in the cab (the 0.95 factor was ours; where stock applies `interior_sound_pitch` is unknown).
- `truck_slots.rs`: the truck's `sound.sui` lists name each sound's bank event. The W900 now plays its own horn
  (`horn_02`) and air horn (`air_horn_04`) as events (start, loop while held, tail), `effects/air_brake` (not `_2`),
  set and release parking brake events, blinker and stalk clicks from its own soundrefs, and no air-gear hiss on a
  shift (its transmission lists none).
- `--sound-wav FILE` also writes `FILE.params.csv`: per frame the state's torque x and A and the engine event's rpm,
  load, brake, turbo, play and cab mix.

Checked: `ots play --job 9 --script --seconds 45 --hidden --mute --vsync --sound-wav` with `OTS_KEYS` engine off at
20 s and on at 25 s, horn, air horn, parking brake: SOUND PASS, 0 clipped, 0 gaps; the WAV shows the run-down (-17 to
-45 dBFS over 2 s), silence, the start, idle at -28 dBFS in the cab; horn in the cab about -20 dBFS, air horn outside
-0.2 dBFS peak (the bank render's level). PLAY FAIL in that run is the job not delivered (the script stops the engine).
Not checked: nobody listened; no stock capture of driving. Pre-existing, both modes: the audio callback's worst time
is 326 to 352 ms with 100+ late callbacks on the loaded machine (dropouts).

### Cab view through the window returns (worker ots-sound-fix, 2026-12-07, `sound-rules` 1.2 to 3.3 and 7)
- The mixer has a cab path: voices with `VoiceParams::cab` (every outside-bus sound of the truck) are summed and the
  sum runs through three parallel filters (central `window_out`, left and right window returns), each a cascade of
  RBJ biquads, then into the output. Outside the cab the path is `[PASS, OFF, OFF]`, so nothing changes there.
- `cab_eq` reads the truck's `interior/sound_effects_units.sui` (unit names through `sound_effects.sui`): the central
  sound's multiband EQ (which, per the file's header, bypasses the 3-band EQ when set up), the side windows' EQ, and
  the cabin reverb's dry level (W900: -2 dB closed, 0 dB open). Closed and opened sets blend by window opening.
- Levels: in the cab `cabin_out` is 0 while looking forward and rises on the measured head-turn ramp toward the
  driver's window (w = -1.478 rad, t = 0.349 rad, times (1 + window opening) x 0.5). `window_out` is -6 dB at 0 and +4
  dB at 1; each side return -7 dB at 0 and -42 dB at 1. No `interior_sound_volume` (0.25) or `interior_sound_pitch`
  (0.8): stock applies neither to the player's truck.
- Each return receives the outside sum at 0 dB: the three pre-fader sends on `outside` have no level property and
  no automation (`sound-rules` 2.1), so closing a window does not switch a send off. Not played: the side returns' `cabin_rot` pans, the reverbs' wet part, the 3-band EQ's 24 dB/oct crossover shape
  (built as two shelves), FMOD's own filter curves (ours are RBJ), the 0.5 (-6 dB) default of every category bus.
- Engine: the engine event's `turbo` is no longer driven (stays 0, 1.2). The turbo event's `turbo` follows the spec's
  fit, target 0.075 x sqrt(rpm / 600) + 0.586 x max(0, (load - 0.05) / 0.95), time constant 0.7 s rising, 0.6 s falling
  (1.3): 0.075 at idle, 0.667 held at load 1 and 700 rpm.
- Park brake set also starts `effects/air_brake` at `air_pressure` 1 (3.3).
- `interior/noise` (cab rolling noise, 3.3) is wired to start and stop with rolling, but our reader does not decode the
  event's multi instrument (a weight-100 entry it cannot read, its three samples at weight 0), so it is not loaded.

Checked: wts-audio tests (cab EQ from the W900 numbers: 20 Hz -12.5..-15 dB, 1500 Hz -19..-21 dB, side 30 Hz
-12..-14 dB; the measured head-turn points; mixer cab path on DC; turbo steady values). `ots play --job 9 --script
--seconds 45 --sound-wav` with the same keys as drive3: SOUND PASS, 0 clipped. Against drive3 (old 0.25 factor):
outside idle unchanged (-16.4 dBFS RMS); cab idle -28.4 -> -20.6 dBFS RMS, +8.7 dB below 200 Hz, +4.4 dB around
700 Hz, -1 dB around 2.5 kHz, -5.5 dB above 6 kHz; horn in the cab +10 dB. Most of the low-end rise is the two side
returns adding to the central one (sends confirmed at 0 dB).
Not checked: nobody listened; no stock cab capture to compare against.

## 2026-12-08: audio callback stalls were the thread's priority, not our work

The 326-352 ms worst callbacks (100+ late) were the system holding the audio thread, not the mix: the callback now
also counts the thread's own CPU cycles, and every callback over 20 ms used 0.6-1.6 ms of CPU in 20-520 ms of wall
time. The thread ran at priority 0 (normal) at its first callback, so cpal's time-critical boost does not reach the
callback thread, and on a loaded machine (100 % CPU, 77 threads queued) it waited behind everything else. Fix: the
first callback joins the Multimedia Class Scheduler as "Pro Audio" (`AvSetMmThreadCharacteristicsW`), the class
Windows keeps running when every core is busy. `OTS_AUDIO_MMCSS=0` turns it off to compare. The report adds p99 and
p99.9 of callback time and of the wait between callbacks, the worst callback's CPU time, and the first 16 callbacks
over 20 ms; `audio callback` is a Tracy zone around the whole callback (`audio mix` was already one).

Checked: release `ots play --job 9 --script --seconds 45 --hidden --mute --vsync`, both runs at once under the same
load. Joined: callback mean 81 us, p99 128 us, p99.9 152 us, worst 146 us; wait between callbacks p99 11.6 ms, longest
11.3 ms; 0 overran, 0 late. Not joined: mean 289 us, p99 4.1 ms, p99.9 19.5 ms, worst 109 ms (0.34 ms of it CPU),
longest wait 475 ms; 11 overran, 92 late. Logs `run/sound/cb3-on.log`, `cb3-off.log`.

## 2026-12-08: distance roll-off from each event's emitter (`sound-rules` 6)

`play.rs` used to pass 0 m. Now the camera's place against the cab eye point (truck axes) is the listener
(`sound_extra::listener`, a one-line hook after the camera), and each event rolls off from its own emitter
(`truck_buses::source_offset`, the 6.2 measured offsets: engine, exhaust and turbo 1.46 m ahead, 1.43 below, 0.56
inward; horn, air horn, air brake, aero noise and window motor at their points; tires 13.0 m behind, 1.89 below) with
the event's own min/max distance from its bank (6.1), the table row when the bank gives none. Events the spec did not
place sit at the eye point. The curve stays FMOD's inverse (6.1 `[inferred]`). In the cab the engine group is at 2.1 m
(inside its 7.5 m minimum, full level); the tires are at 13.1 m against 4 m, so 0.30 (-10.3 dB) quieter than before.
Checked: unit test from the 6.1/6.2 numbers; release drive like drive4 (`run/sound/drive5.*`): SOUND PASS, 0 clipped.

## 2026-12-08: multi instrument playlists pick by play percentage (`sound-rules` 4)

A playlist entry's f32 is its play percentage (137 of the 138 stock multis sum to 100; even splits are stored
resolved), so 0 means never picked. `fev_play` used to pick among the loaded waves with equal chance and dropped
entries that are not waves. Now every entry keeps its percentage; a silence entry or a sample that did not load plays
nothing when picked. `interior/noise` therefore resolves to its silence entry (100 %) every time: stock's cab noise
from that event is silent, which ours already was (the event is not loaded), so nothing audible changes for it. The
change does affect the stock multis with uneven percentages (21 in mode 1, 9 in mode 2). Shuffle's no-repeat order is
not applied (which mode is shuffle is not decoded).
Checked: unit test from the spec's cases (100/0/0/0, 50/50, 80/0/20, the 94 % playlist); drive like drive5
(`run/sound/drive6.*`): SOUND PASS, -21.5 dBFS RMS as before, 0 clipped.

## Map sounds (sound-complete.md section 10, MS-1 to MS-11)
`wts_audio::map_sound` holds the rules and `MapPlayer`; `crates/wts-app/src/sound_extra.rs` loads the units
(`def/world/sound_item_*.sii`, MS-2 and MS-5) and the `.snd` items of the nine sectors around the camera (MS-1, MS-3,
MS-4), and `play.rs` calls it twice (map sound hooks 1 and 2). Ambient areas, point sounds (3D at the item) and the
one-shot layer play; reverb numbers are tracked, not applied (no reverb DSP in the mixer). Open and stubbed: the city
and no-precipitation tests (MS-RUN-2), the one-shot position (MS-RUN-3, plays from the listener) and the item loading
range (MS-RUN-1, nine sectors).

## 2026-12-11: recovered ear check, load source, scripted drive through the app (lane sound-e)

- Recovered from `claude/ots-sound-fix-2c2130`: the `ear_check` example (`wts-audio`), the load-from-engine-torque code
  (`sound_extra::sim_tick`, `torque_scale`) and the 12-08 ear-check table above. Not recovered: the added
  `default_city` ambience in `truck_events.rs`. Main's map sound players (MS-9) already play the default country
  ambient on the session, so a second always-on layer would double it. Main's ambient is the map-area version; which
  areas pick which of the two ambient events is still open (`MS-RUN-2`).
- `sim_tick` needs one line in `sim_thread.rs` after `rules_hook::sim_tick(truck);` (outside this lane):
  `crate::sound_extra::sim_tick(truck);`. Until it is there `state` uses the clutch torque as before.
- Scripted drive, `ots play --city barstow --seconds 50 --hidden --mute --vsync --sound-wav X` with `OTS_KEYS`
  `2:KeyW:20,26:KeyB:4,32:Semicolon,33:Semicolon,34:Semicolon,40:KeyS:5` (top speed 60 mph, cab view, release):
  full throttle 10-14 s -12.0 dBFS (1.2 kHz-1.4k rpm, load 0.98-1.0, turbo 0.71-0.73); coast 22-25 s load 0.00-0.09,
  turbo 0.14-0.25; engine brake (key held 26-30 s, brake 1.0) -12.8 dBFS, 250 Hz band -15.4 against -24.3 under
  throttle and 62 Hz -20.6 against -12.7; retarder levels 1-3 (32-34 s): four more slot events start (three lever
  clicks and the retarder loop), RMS -23.3 against -21.1 dBFS in the same drive without the retarder (the truck
  slows, so the engine is quieter; the loop's own level cannot be separated in the mix); service brake 40-45 s, standing
  idle 650 rpm -24.7 dBFS. No stock capture of these events exists: engine brake, retarder and service-brake levels
  are `[unmeasured]` in `sound-rules` (10, S2), so none of them is "verified against stock".
- Load source before and after (job 9 yard, same keys, standing idle in gear 16-40 s): the clutch-based source read
  0.19, the engine-torque source reads 0.30; at full throttle 12-14 s 0.55 against 0.89. Stock's value for these
  states was not measured; only the shift-gap rule (load about 0 at an upshift, 1.3) supports the new source.

## 2026-12-12: stock capture, load source read, mixer fader (lane sound-e2)

- Stock capture done (cab and chase, `docs/sound-levels.md` 12-12): rw-runner with `RW_CAPTURE_AUDIO` built from the
  `sound3-capture` branch (`A:/dev/rw-targets/sound-e2`); steps that worked: `launch --menu`, `sdk reload` at the menu, click OK on
  the SDK dialog, `sdk reload` again until telemetry starts, Continue Career, Drive (0.233, 0.92), then `press`/`hold` by control name.
  Gotchas: the SDK dialog blocks clicks if it is left open; telemetry stays off if `sdk reload` runs before the menu is up; the
  game's 9.5 minute cap leaves about 4 minutes after loading.
- Load source (sound-rules 1.3, now `[code]`): the stock `load` feed's x is the powertrain's effective throttle and A is the
  neutral holding throttle `k_N`, not a torque (the old friction scale was `[inferred]` and is only the fallback now).
  Ours reads idle `load` 0.0500 and coast 0.0000, exactly the stock `[measured]` values (`run/sound-e2/ours-after.params.csv`).
  `wts-drive` gained two accessors; the hook is `sound_extra::sim_tick` (sound hook 6, landed with `claude/sound-hook`).
- Mixer fader (audio-mixer MX-1, registration defaults master 0.75 x category 0.5 = -8.5 dB) was missing from the bank-event
  mix: ours was 9 to 11 dB louder than stock in the cab. Now on the engine, exhaust, turbo and noise buses
  (`mixer_bus::registration_fader`); cab idle -41.0 against stock -41.5, full throttle -26.5 against -29.0. One-shot slots
  (effects, interior) do not carry the factor yet.
- Still open: chase full throttle 8 dB loud, engine brake in the cab (ours +13 dB, stock none), 4 kHz band 11 dB low in the cab,
  the window blend law and FMOD EQ shape (reader questions RQ-SND-EQ1 and RQ-SND-EQ2 in sound-rules), the fader reading the
  player's own `s_*_volume` values instead of the defaults.

## 2026-12-12: lane sound-e3 (cone angle read, faders from the player's settings, engine-brake level)

- `mixer_rules` test: ran (25 passed, `cargo test -p wts-audio --test mixer_rules --release`), plus two new tests (registration fader, faders from config).
- Faders (MX-1) now come from the player's own `s_master_volume` / `s_*_volume` / `s_*_mute` lines (`mixer_bus::Faders::from_config`; the profile
  given by `--profile`, `config.cfg` then `config_local.cfg`, a missing line keeps the registration default). They multiply the engine, exhaust,
  turbo and noise buses (event path) and the one-shot slots (effects, interior, the horns, loops) on the FMOD-event path; the synth path keeps
  its calibrated levels. Not measured against stock for one-shots (the default profile gives -8.5 dB on them now).
- The sound reads the drive model's effective engine-brake level (`truck-physics-complete` N3 `[code]`: counts only in gear and without
  accelerator input) instead of the raw key.
- Read (bank data, `[data]`): the engine, exhaust and turbo events carry the built-in parameter "Event Cone Angle" (0..180 degrees, the angle
  between the event's forward vector and the direction to the listener) that automates the event's three-band EQ: engine mid band 0 dB to -5 dB
  at 40.9..180 degrees and high band 0 to -9 dB at 60..180, exhaust mid and high 0 to -15 dB, low band 0 on both. Ours applies none of it (the
  reader marks the three-band EQ "decoded as a kind, not applied"). Behind the truck (chase) it is -5/-9 and -15/-15 dB; in the cab (about 133
  degrees from the 6.2 offsets) about -3/-5.5 and -9/-9 dB. It cannot explain the chase gap in the 62 Hz band (low band 0 dB).
- Chase gap (+8 dB, `sound-levels.md` 12-12) is geometry: the stock run had the Frac Tank trailer coupled, so the chase camera sat
  about 23 m back (`cameras-complete` 3.2: trailer term; 7.06 m back, 4.28 up without a trailer), and ours ran `--preview-truck` with no
  trailer (camera 7 m back). With the inverse rule min/d at the engine's 7.5 m minimum: about -2 dB at ours, about -10 dB at stock: 8 dB apart,
  the gap seen. Not a defect of the rule; to confirm, run ours with the same trailer.
