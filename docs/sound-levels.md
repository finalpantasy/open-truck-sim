# Sound level comparison and calibration (`gemini/sound`)

## Reference basis and muted-launch block

Under `AGENTS.md`, real-game launches run exclusively through `rw-runner`, which forces muted audio (`s_master_volume=0`, `s_init_master_mute=1`, and Windows per-process mute), and no unmuted stock ATS WAV recordings at steady 30 mph or 60 mph exist in the workspace or install.

To measure without violating the muted-launch rule, `crates/wts-audio/examples/level_compare.rs` renders steady 5.0 s clips (first 2.0 s skipped) from:
- **Reference (`EventTruck` + `master.bank` + `game_data.sii`)**: the player's own authored ATS FMOD Studio banks (`sound/truck/kenworth_w900.bank`, `sound/tires/tires.bank`, `sound/truck/noise.bank`, `sound/master/master.bank` + `master.bank.strings.bank`) driven through `wts-audio`'s clean-room `fev` / `fev_play` player (`crates/wts-audio/src/truck_events.rs`).
- **Procedural default (`SynthTruck`)**: `crates/wts-audio/src/truck_synth.rs` using `SynthLayer` isolation (`Engine`, `Tire`, `Wind`, and full mix).

`level_compare` also accepts `--stock-30 <wav>` and `--stock-60 <wav>` to print identical RMS, peak, and 4-band numbers once unmuted stock WAVs are recorded outside the muted sandbox.

### Mixer bus chain and cab attenuation read from game data

From `sound/master/master.bank` (`Bank::bus_chain_db`) and `def/game_data.sii`:

| Source | Own dB / value | Chain dB | Notes |
|---|---:|---:|---|
| `bus:/` | `+0.0 dB` | `+0.0 dB` | Master root |
| `bus:/outside` | `+0.0 dB` | `+0.0 dB` | Exterior group |
| `bus:/outside/exterior` | `+0.0 dB` | `+0.0 dB` | Exterior truck group |
| `bus:/outside/exterior/truck_engine` | `+0.0 dB` | `+0.0 dB` | Engine & exhaust event bus |
| `bus:/outside/exterior/truck_exhaust` | `+0.0 dB` | `+0.0 dB` | Exhaust event bus |
| `bus:/outside/exterior/truck_turbo` | `+0.0 dB` | `+0.0 dB` | Turbo event bus |
| `bus:/outside/exterior/truck_noise` | `+0.0 dB` | `+0.0 dB` | Tires & `aero_noise` bus |
| `bus:/cabin` | `+0.0 dB` | `+0.0 dB` | Cabin group |
| `bus:/cabin/interior` | `+0.0 dB` | `+0.0 dB` | Interior cabin group |
| `interior_sound_volume` | `0.25` | `-12.04 dB` | `def/game_data.sii` linear cab gain |
| `interior_sound_pitch` | `0.80` | — | `def/game_data.sii` cab pitch multiplier |

## Steady 30 mph and 60 mph comparison

Steady test states (`level_compare.rs`): `30 mph` = `1150 rpm`, `load 0.35`, `turbo 0.25`, gear 9, asphalt; `60 mph` = `1400 rpm`, `load 0.45`, `turbo 0.45`, gear 12, asphalt. Four crossover bands: `<120 / 120–500 / 500–2000 / >2000 Hz` (dBFS).

### Before calibration (`truck_synth.rs` original gains)

Root gaps vs authored FMOD banks (`Gap = Synth - Bank`):
- **Engine exterior**: `-8.9 dB` (30 mph) and `-10.2 dB` (60 mph) too quiet; `cab_level = 0.85` barely attenuated cab (`-1.4 dB` vs stock `-12.0 dB`), cancelling out to `+1.5 / -0.7 dB` in cab by accident.
- **Wind exterior & slope**: `(mph / 70.0).powi(2)` dropped `-12.0 dB` from 60 -> 30 mph vs `aero_noise`'s `-5.5 dB`, leaving 30 mph exterior wind `-11.2 dB` quieter (`-48.6` vs `-37.5 dBFS`) and 30 mph cab wind `-7.1 dB` quieter (`-56.6` vs `-49.5 dBFS`).
- **Tire slope**: linear `mph / 65.0` gave `+6.0 dB` from 30 -> 60 mph vs `tires.bank` `asphalt` `+2.9 dB`.

| Speed | Mode | Layer | Bank RMS | Synth RMS | Gap (S-B) | Bank Peak | Synth Peak | Bands Synth (<120/120-500/500-2k/>2k) | Bands Bank |
|---|---|---|---|---|---|---|---|---|---|
| 30mph | ext | engine | -11.7 | -20.6 | -8.9 dB | -0.3 | -16.3 | -21.7/-29.7/-39.9/-48.0 | -13.9/-19.9/-24.7/-25.4 |
| 30mph | ext | tire | -35.9 | -37.6 | -1.7 dB | -24.1 | -26.2 | -50.3/-46.0/-43.8/-44.0 | -44.0/-42.0/-42.7/-48.4 |
| 30mph | ext | wind | -37.5 | -48.6 | -11.2 dB | -24.9 | -35.8 | -56.4/-54.9/-56.0/-59.9 | -43.5/-42.4/-47.1/-54.4 |
| 30mph | ext | mix | -11.7 | -20.5 | -8.8 dB | -0.3 | -14.2 | -21.6/-29.6/-38.6/-44.1 | -13.8/-19.9/-24.6/-25.4 |
| 30mph | cab | engine | -23.5 | -22.0 | +1.5 dB | -12.4 | -17.9 | -23.1/-31.2/-41.8/-50.8 | -25.5/-32.0/-36.9/-37.7 |
| 30mph | cab | tire | -48.0 | -49.8 | -1.9 dB | -36.1 | -37.9 | -56.5/-55.0/-58.6/-65.1 | -55.8/-54.0/-54.9/-60.9 |
| 30mph | cab | wind | -49.5 | -56.6 | -7.1 dB | -37.0 | -44.1 | -62.7/-62.0/-65.2/-71.8 | -55.2/-54.4/-59.4/-66.9 |
| 30mph | cab | mix | -23.5 | -22.0 | +1.5 dB | -12.4 | -17.3 | -23.1/-31.1/-41.4/-49.7 | -25.5/-31.9/-36.8/-37.6 |
| 60mph | ext | engine | -9.1 | -19.4 | -10.2 dB | -0.2 | -14.7 | -20.9/-27.4/-37.0/-44.7 | -11.5/-17.2/-21.9/-21.7 |
| 60mph | ext | tire | -33.0 | -31.6 | +1.4 dB | -21.0 | -20.2 | -46.2/-41.1/-38.0/-36.9 | -42.1/-40.0/-39.3/-43.0 |
| 60mph | ext | wind | -32.0 | -36.6 | -4.6 dB | -18.1 | -23.8 | -45.7/-43.2/-43.4/-46.4 | -40.9/-37.3/-39.5/-45.5 |
| 60mph | ext | mix | -9.2 | -19.1 | -9.9 dB | -0.2 | -10.8 | -20.9/-27.1/-34.9/-39.7 | -11.6/-17.2/-21.8/-21.7 |
| 60mph | cab | engine | -20.1 | -20.8 | -0.7 dB | -9.6 | -16.4 | -22.3/-28.9/-38.9/-47.8 | -22.4/-28.4/-33.0/-32.9 |
| 60mph | cab | tire | -45.2 | -43.8 | +1.4 dB | -33.1 | -31.9 | -52.2/-49.1/-51.3/-56.9 | -53.8/-51.9/-51.5/-55.5 |
| 60mph | cab | wind | -44.4 | -44.5 | -0.1 dB | -31.9 | -32.1 | -51.9/-50.1/-52.3/-58.0 | -52.9/-49.6/-52.1/-58.3 |
| 60mph | cab | mix | -20.1 | -20.8 | -0.7 dB | -9.8 | -15.0 | -22.3/-28.8/-38.3/-45.6 | -22.4/-28.3/-32.9/-32.8 |

### After calibration (`crates/wts-audio/src/truck_synth.rs`)

Changes applied in `SynthTruck::update`:
- Engine `LOW`/`HIGH`/`ROUGH` gains scaled by `2.85x` (`1.57`, `2.14`, `0.85`) with cab factor `0.28` (Jake cab factor `0.30`).
- `TIRE` scaled as `0.235 * (mph / 60.0).clamp(0.0, 2.0).sqrt() * tire_level`, cab factor `0.60`.
- `WIND` scaled as `0.312 * (mph / 60.0).clamp(0.0, 2.0).powf(0.90)`, cab factor `0.30`.

All 16 comparisons now sit within `-1.2 .. +1.0 dB` of the bank playback with `-4.0 dBFS` worst peak (no clipping):

| Speed | Mode | Layer | Bank RMS | Synth RMS | Gap (S-B) | Bank Peak | Synth Peak | Bands Synth (<120/120-500/500-2k/>2k) | Bands Bank |
|---|---|---|---|---|---|---|---|---|---|
| 30mph | ext | engine | -11.7 | -11.5 | +0.2 dB | -0.3 | -7.2 | -12.6/-20.6/-30.9/-39.0 | -13.9/-19.9/-24.7/-25.4 |
| 30mph | ext | tire | -35.9 | -36.0 | -0.1 dB | -24.1 | -24.6 | -48.7/-44.4/-42.2/-42.5 | -44.0/-42.0/-42.7/-48.4 |
| 30mph | ext | wind | -37.5 | -37.4 | +0.0 dB | -24.9 | -24.6 | -45.4/-43.6/-44.6/-48.2 | -43.5/-42.4/-47.1/-54.4 |
| 30mph | ext | mix | -11.7 | -11.4 | +0.2 dB | -0.3 | -6.0 | -12.5/-20.6/-30.4/-37.0 | -13.8/-19.9/-24.6/-25.4 |
| 30mph | cab | engine | -23.5 | -22.5 | +1.0 dB | -12.4 | -18.5 | -23.6/-31.7/-42.3/-51.4 | -25.5/-32.0/-36.9/-37.7 |
| 30mph | cab | tire | -48.0 | -48.3 | -0.3 dB | -36.1 | -36.3 | -54.9/-53.4/-57.0/-63.5 | -55.8/-54.0/-54.9/-60.9 |
| 30mph | cab | wind | -49.5 | -49.8 | -0.3 dB | -37.0 | -37.3 | -56.1/-55.2/-58.2/-64.6 | -55.2/-54.4/-59.4/-66.9 |
| 30mph | cab | mix | -23.5 | -22.5 | +1.0 dB | -12.4 | -17.5 | -23.6/-31.7/-42.0/-50.9 | -25.5/-31.9/-36.8/-37.6 |
| 60mph | ext | engine | -9.1 | -10.3 | -1.1 dB | -0.2 | -5.6 | -11.8/-18.3/-27.9/-35.6 | -11.5/-17.2/-21.9/-21.7 |
| 60mph | ext | tire | -33.0 | -33.0 | +0.0 dB | -21.0 | -21.6 | -47.6/-42.5/-39.4/-38.3 | -42.1/-40.0/-39.3/-43.0 |
| 60mph | ext | wind | -32.0 | -32.0 | +0.0 dB | -18.1 | -19.1 | -41.0/-38.5/-38.8/-41.7 | -40.9/-37.3/-39.5/-45.5 |
| 60mph | ext | mix | -9.2 | -10.2 | -1.0 dB | -0.2 | -4.0 | -11.8/-18.2/-27.3/-33.0 | -11.6/-17.2/-21.8/-21.7 |
| 60mph | cab | engine | -20.1 | -21.4 | -1.2 dB | -9.6 | -16.9 | -22.9/-29.4/-39.4/-48.3 | -22.4/-28.4/-33.0/-32.9 |
| 60mph | cab | tire | -45.2 | -45.2 | -0.1 dB | -33.1 | -33.3 | -53.6/-50.6/-52.7/-58.3 | -53.8/-51.9/-51.5/-55.5 |
| 60mph | cab | wind | -44.4 | -44.4 | +0.1 dB | -31.9 | -31.9 | -51.7/-49.9/-52.1/-57.8 | -52.9/-49.6/-52.1/-58.3 |
| 60mph | cab | mix | -20.1 | -21.3 | -1.2 dB | -9.8 | -15.6 | -22.9/-29.3/-39.0/-47.3 | -22.4/-28.3/-32.9/-32.8 |

## Live `ots play` verification (`--sound synth` and `--sound events`)

- `ots play --sound synth` (default, 60 s scripted Barstow drive via `just drive-check --sound-wav`):
  - `60.02 s` at 48 kHz: peak `0.847` (`-1.4 dBFS`), RMS `0.260` (`-11.7 dBFS`), clipped samples `0`, largest step `0.199`, gaps `0`, 23 real one-shots played (`0` synthesized), engine-note windows 5/5 `ok` (error `0.01..0.38 Hz`), `SOUND PASS` and `PLAY PASS` (`frame time mean 2.02 ms`, `median 1.94`, `0` missing content).
- `ots play --sound events` (60 s scripted Barstow drive via `SwitchTruck` swapping cleanly after `171 ms` background load):
  - `59.75 s` at 48 kHz: peak `0.980` (`-0.2 dBFS`), RMS `0.216` (`-13.3 dBFS`), clipped samples `0`, gaps `0`, `0` underruns, `PLAY PASS`, but `SOUND FAIL` on 2 of 5 engine-note windows (`17.9 s` at `1320 rpm`: firing `66.01 Hz` vs heard `63.25 Hz`, `OFF`; `41.8 s` at `1329 rpm`: firing `66.45 Hz` vs heard `60.75 Hz`, `OFF`), matching the open auto-pitch issue noted in `docs/audio-bank-format.md`.

## Remaining gaps

1. No live unmuted ATS WAV recording (`rw-runner` forces mute).
2. `SynthTruck` engine spectrum drops faster above 500 Hz than the W900 bank (`-30.9 / -39.0 dB` vs `-24.7 / -25.4 dB` at 30 mph ext).
3. `EventTruck` stays opt-in (`--sound events`) until FMOD auto-pitch is settled and passes all 5 pitch windows.
4. Wet-road tire gain (`wetness`), skid speed, wind gusts (`aero_wnd`), and listening on speakers remain unverified.

## 2026-12-12: stock capture of the scripted drive (lane sound-e2), cab and chase

Stock: ATS 1.62 run through Roadwright's `rw-runner` with audio capture (`RW_CAPTURE_AUDIO`, process loopback to a silent output),
home `run/sound-e2-stock`, the owner's autosave copied in (a Volvo VNR in a Nevada oil field with a Frac Tank trailer, default
volumes: master 0.75, every category 0.5), controls by name (`engine`, `geardrive`, `parkingbrake`, `aforward`, `engbraketog`,
`retarderup`, `abackward`, `cam2`) with the press log in `run/sound-e2-stock/drive.log` and 1 Hz telemetry in `tele.log`.
Ours: `ots play --city barstow --preview-truck --seconds 90 --hidden --mute --vsync --sound-wav`, keys on the same timeline
(`OTS_KEYS` in `run/sound-e2/`). Windows measured with `ear_check win` (RMS dBFS, mono), event times relative to the engine
press (stock) and to the key times (ours); the stock WAV drops silent gaps, so its alignment uses the camera switch (a
digital-silence gap at the press) and is good to about 1 s; windows keep 1.5 s margins.

| Event window (rel s) | View | Stock RMS | Ours before | Ours after | After minus stock |
|---|---|---:|---:|---:|---:|
| idle (5-7.5) | cab | -41.5 | -32.4 | -41.0 | +0.5 |
| full throttle (14-25) | cab | -29.0 | -17.8 | -26.5 | +2.5 |
| coast (28-30) | cab | -28.4 | -31.6 | -40.1 | not comparable (a) |
| engine brake (32-35.5) | cab | -28.4 | -12.1 | -20.5 | +7.9 (b) |
| retarder 1-3 (41-43.4) | cab | -28.3 | -32.2 | -40.4 | not comparable (a) |
| service stop (45.5-49.5) | cab | -26.3 | -32.8 | -41.3 | not comparable (a) |
| full throttle (58-65) | chase | -34.9 | -18.7 | -26.6 | +8.3 (c) |
| engine brake (70-73.5) | chase | -24.5 | -17.3 | -24.9 | -0.4 |
| retarder (77.2-79.8) | chase | -21.8 | -31.1 | -39.8 | not comparable (a) |
| service stop (82-85) | chase | -23.8 | -31.3 | -39.8 | not comparable (a) |

"Ours before" = the same build without the master x category fader. Notes:
(a) The two trucks are in different states: the stock truck was still rolling in gear (it reached 25 mph, `tele.log`) while ours
had coasted down to idle, so the engine level is not the same quantity. Only idle and full throttle compare like for like.
(b) Stock's engine-brake toggle left the cab level at the coast level (-28.4 both), ours rises 13 dB with the brake on. The
Volvo's engine-brake enable flag may be off, so the stock press may have done nothing in the cab; the chase window at the same
press is -24.5 against -34.9 on throttle, so stock does react there. Not settled.
(c) Chase full throttle: ours is 8 dB louder at the camera. Which part (the roll-off from the camera, the exterior send, the
exterior reverb) is not isolated; see the reader question below.
Octave bands (62 / 250 / 1000 / 4000 Hz) at cab full throttle: stock -33.4 / -38.4 / -46.8 / -46.6; ours after -27.6 / -41.0 /
-47.7 / -57.4. So the level gap closes but the 4 kHz band is 10.8 dB low in ours (the earlier "1-4 kHz low" finding): the cab
EQ settings are read from the truck's data and applied, but the mixed capture cannot say whether that gap is the EQ's shape
(FMOD's 3-band and multiband filters against our RBJ sections), the tire and wind layers, or window noise.

## 2026-12-12 (lane sound-e4): like-for-like capture, hold engine brake, cone EQ

Stock: ATS 1.62 through `rw-runner` with audio capture, home `run/stock-kit/sound-e4`, the owner's autosave copy (profile "P362 Lab":
a Peterbilt 362 with the Frac Tank trailer coupled, default volumes), teleported with `ots-stock teleport` to a straight stretch of
road at (-94330.1, 18.0, 12086.8), heading -1.0929 rad (730 m straight lane, checked with `ots-stock road`), saved, then driven by
control name: `engine`, `geardrive`, hold `aforward` 14.3 s, hold `motorbrake` 5.1 s (RQ-SND-EB1: the HOLD control, in gear, rolling),
`cam2` (chase), hold `aforward` 8.2 s, hold `motorbrake` 5.2 s. The truck rolled straight to 26 mph (`run/sound-e4/tele.log`, no
collision). Capture and press log: `run/sound-e4/stock.wav`, `drive.log`. The capture runs in real time (128 s); windows are
relative to the engine press at wav 66.4 s (the press log, minus 1.2 s of clock offset seen against the first level jump) and keep
1.3 to 1.5 s margins. Ours: the same road spot and heading (`--at`, lane 0.0 m), `--trailer` (the install's dry van), view 1 then 2,
keys on the same timeline (`run/sound-e4/ours.sh`); one binary, `OTS_CONE_EQ=0` for before and 1 for after.

NOT like for like (stated first): ours cannot load the stock truck. `ots play --profile ... --save-slot 3` stops at
`def/vehicle/truck/peterbilt.362/data.sii: no accessory_truck_data unit` (`truck_model.rs`, not this lane's file), so ours drove the
default Kenworth W900 with the stock dry van, not the Peterbilt 362 with the Frac Tank. Truck sound bank, engine curves and trailer
length all differ, so every gap below includes a truck difference that was not separated.

| Event window (s after press) | View | Stock | Ours before cone EQ | Ours after cone EQ | After minus stock |
|---|---|---:|---:|---:|---:|
| throttle (12-21.5) | cab | -22.5 | -21.8 | -21.3 | +1.2 |
| coast (24.3-26) | cab | -29.9 | -30.0 | -30.3 | -0.4 |
| engine brake HOLD (28.7-31.8) | cab | -18.9 | -21.0 | -21.3 | -2.4 |
| throttle (41-45.5) | chase | -24.4 | -27.8 | -29.5 | -5.1 |
| coast (48.3-49.4) | chase | -26.5 | -36.5 | -40.1 | -13.6 |
| engine brake HOLD (51.4-54.5) | chase | -20.8 | -27.2 | -27.8 | -7.0 |

Octave bands (62 / 250 / 1000 / 4000 Hz, dBFS):

| Window | Stock | Ours before | Ours after |
|---|---|---|---|
| cab throttle | -24.7 / -35.6 / -37.0 / -49.7 | -22.6 / -33.3 / -45.7 / -50.1 | -21.9 / -34.4 / -50.4 / -58.6 |
| cab engine brake | -24.0 / -30.2 / -32.4 / -49.0 | -28.4 / -23.6 / -44.5 / -56.6 | -28.3 / -24.0 / -47.8 / -61.8 |
| chase throttle | -26.9 / -37.5 / -38.2 / -51.4 | -29.0 / -40.1 / -43.0 / -44.0 | -30.3 / -42.2 / -50.4 / -56.2 |
| chase engine brake | -25.8 / -32.3 / -33.7 / -51.2 | -35.4 / -30.4 / -42.1 / -49.7 | -36.1 / -30.5 / -45.3 / -56.6 |

Ours during the windows (`ours-after.params.csv`): throttle rpm 1279 load 0.57 (cab) and 1276 / 0.47 (chase); held brake: `brake`
1.00 in both brake windows, rpm 1151 and 1199, load 0.05. Stock reported no rpm.

What the table says:
- Chase gap (cameras-complete 3.2, the +8 dB of the e2/e3 tables): refuted as a defect of the roll-off and consistent with camera
  distance. With a trailer coupled in ours the chase throttle window is -27.8 dB (before cone EQ) against stock -24.4: ours is now
  3.4 dB QUIET, not 8 dB loud (the earlier ours runs had no trailer, camera 7 m back). The cab-to-chase step is 2.1 dB in stock and
  6.0 dB in ours before the cone EQ, so a distance difference remains (dry van 53 ft against the Frac Tank), but its sign changed.
  Not separated from the truck difference.
- Hold engine brake (RQ-SND-EB1): stock rises 11.0 dB over coast in the cab (-29.9 to -18.9) and 5.7 dB in the chase; ours rises 9.0 dB
  in the cab (-30.0 to -21.0). With the brake held, `brake` = 1.0 reproduces the size of the step within 2 dB. The earlier "ours 13 dB
  over stock" was the toggle against the hold control (`engbraketog` selects position 1; N6.2).
- Cone EQ (RQ-SND-CONE1, `[data]` curves, `[inferred]` angle): applied. Effect in ours: cab throttle high band 4 kHz -8.5 dB and 1 kHz
  -4.7 dB; chase -12.2 dB at 4 kHz and -7.4 dB at 1 kHz; overall level 0.5 dB (cab) and 1.7 dB (chase). Against stock the cab 4 kHz
  band was -49.7 against ours -50.1 BEFORE the cone EQ and -58.6 after, so the EQ does not improve the match in the cab. The curves
  are the Kenworth W900's; the stock truck's bank (Peterbilt 362) was not dumped, so the comparison cannot confirm or refute them.
- Chase coast is 10 to 14 dB quiet in ours (stock -26.5, ours -36.5 / -40.1): cause not isolated (stock may carry more tire and wind noise at 25 mph, or its coast keeps a higher engine level; the capture mixes them). One-shot levels (effects, interior) were not measured in this lane.

## 2026-12-12 (lane sound-e6): per-wheel tire emitters, trailer tires on their own bus, tapered roll-off

Ours: W900 with the install's dry van, `run/sound-e6/ours.sh` (cab roll, coast 6 s, throttle 5 s, brake, cam2, chase roll, coast 6 s,
throttle 5 s; `OTS_CONE_EQ=0`), before = the build of 11:48 (sound-e5 landed, no per-wheel tires), after = this lane. Stock: W900,
`stock-refs` S-W900-LANE (windows 3 s earlier than `drive.log`). Our truck accelerates harder (44 mph at the end against stock 26),
so the chase windows are at a higher speed than stock: indicative only. Windows via `run/sound-e6/win.sh` (overall dBFS; octaves 500 / 1k / 2k Hz).

| Window | Stock W900 | Ours before | Ours after |
|---|---|---|---|
| cab coast | -24.5 (-37.5 / -47.3 / -55.4) | -32.7 (-45.0 / -54.1 / -61.2) | -31.4 (-40.3 / -53.2 / -61.0) |
| cab throttle | -15.1 (-32.5 / -42.1 / -48.7) | -23.2 (-38.9 / -46.1 / -51.7) | -22.9 (-37.0 / -46.1 / -51.5) |
| chase coast | -24.6 (-38.4 / -43.0 / -47.5) | -36.0 (-43.3 / -46.6 / -52.5) | -31.2 (-40.2 / -43.7 / -48.0) |
| chase throttle | -14.7 (-32.2 / -37.5 / -40.5) | -28.6 (-39.7 / -42.4 / -45.2) | -23.0 (-35.3 / -37.6 / -39.3) |

Old Peterbilt 362 stock (above): chase coast -26.5, 500 Hz -35, 1 kHz -32; ours after (W900) -31.2, -40.2, -43.7. Aero is silent outside the cab
(4..8.4 m, type 3). Not tuned. Open: E6-3 second aero emitter (+1.57 m side) not placed; tractor wheel y is the wheel center against the eye.
