<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/ots_logo_dark.png">
    <img src="docs/brand/ots_logo_light.png" alt="Open Truck Sim logo: an amber map pin with a road inside it, next to the name OPEN TRUCK SIM" width="560">
  </picture>
</p>

# Open Truck Sim: open-source engine for American Truck Simulator (ATS) and Euro Truck Simulator 2 (ETS2)

Open Truck Sim is a free, open-source truck simulator engine written in Rust. It plays the maps, trucks, models and textures from your own American Truck Simulator (ATS) and Euro Truck Simulator 2 (ETS2) installs on a new GPU-driven, multithreaded Vulkan renderer, the way OpenMW plays Morrowind.

> Not affiliated with, endorsed by or sponsored by SCS Software. Bring your own legal copy of ATS or ETS2. This repository contains no game files. The engine reads them from your install.

![A Kenworth W900 seen from behind at a signal junction in Barstow, California, drawn by Open Truck Sim with the stock route advisor and mini-map](docs/media/play-day-chase.jpg)

*`ots play --spot barstow`: the game's own Kenworth W900 on the stock ATS map, with the route advisor read from the game's files. Known defects in this picture: the cab is plain white where stock has paint, the speed dial's numbers are on the wrong scale, the signal lamps are dark, and the help strip is a placeholder.*

| From the seat | Traffic at a red light |
|---|---|
| ![View through the windshield of the Kenworth W900 cab in Open Truck Sim, with dashboard, steering wheel and mini-map](docs/media/play-day-interior.jpg) | ![Three traffic cars waiting at a red light at a Barstow junction in Open Truck Sim](docs/media/play-traffic-red.jpg) |
| Known defects: this picture predates the working mirrors; the gauges do not move, the dash screens show placeholder text, and a flat blue patch covers ground at the left. | Known defects: flat blue patches at the left corner and over the far parking lot, bright yellow ground at the right, white houses with no roof texture, and one car stopped at an angle. |

Every screenshot and map on this page is unedited output of the engine. Each caption lists what is wrong in it.

## News

- [2026-12-14](docs/news/2026-12-14.md): a translator rebuilds selected game functions from your own copy at build time, matching the game bit for bit (truck physics, traffic, climate). Also new: wet roads, air temperature in brake fade and engine heat, GPS shields and route arrows, and AI wheel steering.
- [2026-12-11](docs/news/2026-12-11.md): the stock Linux build of ATS now runs its own startup on Windows through our recompiler, [recomp-forge](https://github.com/finalpantasy/recomp-forge), which is now public. No window yet. Also landed: traffic right of way, hill start, the vegetation fade and mirror poses.
- [2026-12-10](docs/news/2026-12-10.md): the function oracle reached 2,652,108 rows with 0 failures; economy tables landed as tests; 25 oracle-checked branches are in the landing queue; a plan for an optional AI traffic upgrade.

## Both games, one world

![Road maps of American Truck Simulator and Euro Truck Simulator 2 side by side, amber highways on a dark ground, with the line "ETS2 and ATS together in one world, on a new engine"](docs/media/worldmap-both-games.jpg)

*`ots worldmap --design close`: every road of both stock maps, read from the installs and drawn by the engine's own map tool. One engine loads both games; driving from one map to the other is not built yet. Known defects in this picture: the two maps are set side by side, not placed by geography; city names cover the route line at Houston, Le Havre, Berlin and Phoenix; one Cyrillic name is in a different font; a faint vertical seam shows between the maps; the right half of the band is empty.*

### A truck from one game in the other game's world

| An ETS2 Scania S in Las Vegas | An ATS Kenworth W900 in Berlin |
|---|---|
| ![A blue Scania S truck from Euro Truck Simulator 2 standing beside the Welcome to Fabulous Las Vegas sign on the American Truck Simulator map, drawn by Open Truck Sim](docs/media/crossover-scania-las-vegas.jpg) | ![A red Kenworth W900 truck from American Truck Simulator standing in front of the Brandenburg Gate on the Euro Truck Simulator 2 map, drawn by Open Truck Sim](docs/media/crossover-w900-brandenburg-gate.jpg) |
| Known defects: the paint is blotchy, the windshield is opaque with no cab behind it, the truck has no license plate and it faces against the lane. | Known defects: the bumper, tanks and steps are white where stock has chrome, the buildings behind are pale with flat windows, the plaza at the left has a plain sand texture, and the truck stands across the lane arrows. |

Both are single frames from `ots play` with the truck read from one install and the world from the other ([how it works](docs/teaser.md)). The trucks are parked for the picture. Driving an ETS2 truck is not finished.

The logo, icon, colors and typeface are in [docs/brand](docs/brand/README.md).

## Progress

![Progress chart: milestone M0 has 6 of 6 items working, M1 4 of 5 with 1 partly, M2 4 of 6 with 2 partly, M3 has 6 items partly working, M4 5 of 7 partly, M5 1 of 6 partly](docs/media/progress.svg)

You can drive the stock truck around the stock ATS map today. A new career starts the way it does in the stock game: profile, home city, truck choice, the first quick job with its intro, the delivery results and the company name and logo. The desktop opens on Escape, and its Quick Job screen lists offers you can take. Saves use the stock format: stock saves load in Open Truck Sim, and saves written by Open Truck Sim load in the real game (checked for quick job and Freight Market takes and for trailer purchases). Job pay, XP, deadlines and the bank follow rules read from the stock game; pay and fuel prices match 238 values taken from it. It is not a full game yet: mods, two-player sessions and most of the desktop's other screens are still to come. All 20 scripted test jobs deliver.

| | Item | State |
|---|---|---|
| **M0** | Archives, map sectors, models, materials and textures load from the install | Works |
| | Roads, prefabs, terrain and vegetation built from map data | Works |
| | Vulkan renderer with GPU culling and indirect draws | Works |
| | Job system | Works |
| | Asset cooker and cooked cache | Works |
| | Tracy profiling and headless screenshots | Works |
| **M1** | Free camera over the map (`ots fly`) | Works |
| | Sector streaming while moving | Works |
| | 64-bit world positions, camera-relative drawing | Works |
| | Start in any ATS city (`ots play --city <name>`) | Works |
| | Timed against the real game on the gate route | Partly: our side is measured, the matched run in the game is still owed |
| **M2** | The game's own truck model, outside and cab | Works |
| | Truck data read from the game's definitions (engine, gearbox, chassis) | Works |
| | Chase and cab cameras | Works |
| | Collisions with the world | Works |
| | Wheels, pedals, shifters and force feedback | Partly: tested with a simulated wheel only |
| | Truck behavior matched to the stock game | Partly: 269 of 336 measured rows are within 2.5% of stock |
| **M3** | Day and night clock, headlights | Partly: night is too dark and street lamps cast no light |
| | Sky and clouds | Partly |
| | Lit lamps on vehicles, signals and signs | Partly |
| | Traffic cars and working traffic lights | Partly: parked cars and people from map data, signals on the measured stock clock; no long run yet |
| | Sound from the game's own sound banks | Partly: plays, not yet compared with stock by ear |
| | Weather | Partly: rain with wipers and droplets on the glass; the sky stays sunny and the wet road is blotchy |
| **M4** | Trailers: drawn, coupled, towed | Partly: no comparison with stock yet |
| | Route advisor, mini-map and world map | Partly: mini-map zoom levels follow the stock rules and the stock rear-view mirror inset is in; the speed dial scale and several HUD cards differ from stock |
| | Jobs and cargo | Partly: the stock first-job career flow, the desktop's Quick Job screen and its offers; all 20 scripted test jobs deliver |
| | Economy | Partly: job pay, XP and levels, deadlines, bank and loans; pay and fuel prices match 238 stock values |
| | Saves | Partly: reads and writes stock profiles and saves; saves written here load in the real game |
| | Mod loading | Not started |
| | Two-player sessions | Not started |
| **M5** | ETS2 content | Partly: 13 of 14 scripted drives pass; Berlin lane-follow fails on a map-data case |
| | ATS and ETS2 in one world | Not started |
| | Community maps | Not started |
| | Variable map scale | Not started |
| | Editor | Not started |
| | Photo mode | Not started |

A milestone counts as done only when its outside check passes, for example a side-by-side with the real game at the same spot, or the same route driven in both. The checks are in [docs/goal.md](docs/goal.md), and every measurement taken so far is in the [research ledger](docs/research/README.md).

### What we are working on

The first finish line is one cargo job at Barstow, picked on screen and driven by hand with few faults. The checklist is in [docs/slice.md](docs/slice.md).

Every known picture fault is listed with its cause and the file to change:

- [docs/slice-defects.md](docs/slice-defects.md): 50 stock-against-ours picture pairs along two Barstow job routes, 14 causes.
- [docs/parity-defects.md](docs/parity-defects.md): 14 ATS spots, 17 causes.
- [docs/parity-defects-ets2.md](docs/parity-defects-ets2.md): 13 ETS2 spots, 19 causes.

Performance work waits until the pictures and the truck match the stock game at those spots.

### Numbers so far

| Measurement | Result | Notes |
|---|---|---|
| Scripted 60 s drive at Barstow, day | 506 fps mean, 99th percentile frame 5.25 ms | 1920x1080, development PC, other work running on the same GPU |
| Same drive at night with trailer and headlights | 295 fps mean, 99th percentile frame 5.69 ms | Same conditions |
| Truck behavior rows within 2.5% of stock | 269 of 336 | Speed, braking and turning traces recorded in the real game |
| Picture difference from the game, 12 ATS spots | mean color difference (dE) 16.2 | Lower is closer. A perfect match is 0 |
| Picture difference from the game, 54 Barstow job-route spots | mean dE 8.5 | Chase camera, sky and time pinned to match the stock stills |
| Automated tests | 1,127 | Counted 2026-12-09 |
| Oracle rows with 0 failures | 2,652,108 (959 runs) | Counted 2026-12-10 from run logs; 36 runs stopped on setup errors and are not counted |

These come from one PC. The one frame-time comparison with the stock game so far is in [docs/optimizations.md](docs/optimizations.md): stock was faster at that spot, and a run at matched settings is owed.

### How stock behavior is checked

Stock rules are read from the game once, written down as plain behavior specs, and then checked by running the original function in an emulator on a table of inputs. Our Rust code must give the same answer on every row. As of 2026-12-10, 2,652,108 rows across 959 runs finished with 0 failures, covering 35 areas from engine torque and tires to jobs, HUD, GPS and terrain. The economy tables (XP, loans, delivery window: 1,508 rows) are already tests on `main`. The oracle and the specs stay outside this repository, so the clean-room rule holds; the tests in this repository carry only the resulting tables. Details are in the [news entry](docs/news/2026-12-10.md).

### What made it faster, and what did not

[docs/optimizations.md](docs/optimizations.md) ranks the performance techniques measured on real game content so far, with the dead ends and the one frame-time comparison against stock ATS (stock was faster at that spot).
It is written for SCS engineers, modders and other engine writers. The ideas and measurements are free for anyone to use, and the performance crates may be used in open or closed software (see [COPYRIGHT.md](COPYRIGHT.md)).

### Where the code is

![Bar chart of lines of Rust per crate: wts-app 50,610, wts-world 18,821, wts-render 12,175, wts-drive 11,416, wts-audio 9,666, wts-nav 8,156, wts-save 7,855, wts-traffic-real 7,459 and 26 smaller crates 61,258 together](docs/media/code-by-crate.svg)

About 187,400 lines of Rust in 34 crates, plus about 2,500 lines of GLSL.

## What is Open Truck Sim?

- **A new engine for ATS and ETS2 content.** It reads the game's archives (HashFS `.scs`), map sectors, models, materials, textures, sound banks and definitions straight from your install.
- **Built to use every core.** The stock engine does most of its work on one CPU core. Here streaming, cooking, the simulation and audio run as jobs, and moving the rest of the frame onto the job system is active work.
- **GPU-driven.** Vulkan through `ash`, GPU culling and indirect draws.
- **Made for big maps.** 64-bit world positions with camera-relative rendering, sector streaming, and a cooked asset cache that re-converts only what changed after a game update.
- **Open to mods.** One data bus is the planned source for exact telemetry, a local API, an MCP server and mods that can replace whole systems.
- **A reimplementation, with a recompiler beside it.** This repository holds no SCS code, and only the file parsers depend on the game. A separate tool, [recomp-forge](https://github.com/finalpantasy/recomp-forge), translates your own copy of the game's Linux program into code that runs on Windows. The translated code stays on your machine. The plan is to plug this engine's renderer, loaders and tools into the recompiled game one part at a time.

## Roadmap

| Milestone | Goal |
|---|---|
| M0 | One stock-map spot renders, checked side by side with the game |
| M1 | Stream the whole ATS map with a free camera, faster than the game |
| M2 | Drive one truck with our own physics, matched to the stock game |
| M3 | Living world: day and night, sky, weather, lights, traffic, sound |
| M4 | The full game loop: jobs, trailers, economy, saves, UI, mod loading, two-player sessions |
| M5 | ATS, ETS2 and community maps merged into one world, variable map scale, editor, photo mode |

Traffic comes in two steps. First the stock AI model is finished (lane changes, right of way, revive) and checked against the game. Then an optional upgrade, `traffic_model = stock | real`, targets the most common player complaints: merges, brake checks, right of way, gridlock and fines for crashes the AI caused. Stock stays the default, and whether it ships as presets (stock, realistic, busy) is open. The draft plan is in the [news entry](docs/news/2026-12-10.md).

The order of work is parity first: the same picture at the same spot and the same truck behavior as the stock game. New looks come after that.

## Build and run

Requirements:
- Windows 11 and a recent stable Rust toolchain (edition 2024).
- The Vulkan SDK, for `glslc`. Set `VULKAN_SDK`, or set `GLSLC` to the path of `glslc`.
- A GPU with Vulkan 1.3 support.
- Your own copy of American Truck Simulator.

```
cargo build --release -p wts-app
target/release/ots probe --game "C:/path/to/American Truck Simulator" cities
target/release/ots play --game "C:/path/to/American Truck Simulator" --spot barstow
target/release/ots play --game "C:/path/to/American Truck Simulator" --city las_vegas --trailer --traffic
```

Set `WTS_GAME` to the game folder to leave out `--game`. The first run cooks the game's assets into a cache under `%LOCALAPPDATA%\OpenTruckSim\cache` (set `OTS_CACHE_ROOT` to use another folder), which takes a while. Later runs read the cache.

Keys in `ots play`:

| Key | Action |
|---|---|
| W / S, A / D | Throttle and brake, steer |
| 1, 2, 9 | Cab camera, camera behind the truck, next camera. The mouse looks around in the cab |
| Left Shift / Left Ctrl | Range up, down |
| Space | Parking brake |
| P | Wipers |
| T | Couple or uncouple the trailer |
| J | Job list (Barstow): arrows choose, Enter takes the job |
| L | Light switch: parking, low beam, off |
| K, [ ], F, H | High beam, turn signals, hazards, horn |
| C, 0, - | Cruise control, set speed up, down |
| E | Engine off, start |
| B, ; and ' | Engine brake (held), retarder up, down |
| 3 to 8 | Top, roof, window, bumper, wheel and roadside cameras |
| . / , and / | Clock forward and back 30 minutes, run or stop the clock |
| M, F5 | World map, map zoom |
| F1 | Key list |
| F7, F9 | Back on the road, next city |
| F3, F8 | Frame time, collision view |
| F10, F11 | Save a picture, sound on or off |

The keys follow the stock game's defaults; `docs/controls.md` has the full table and the gamepad layout.

Run `ots` with no arguments to see all commands.

## Questions

**Is this a mod for ATS or ETS2?**
No. It is a separate program that reads the game's files. It does not change your install or your saves.

**Do I need to own American Truck Simulator or Euro Truck Simulator 2?**
Yes. The engine ships no maps, trucks or other game content. It reads them from the copy you bought.

**Can I play it now?**
You can drive around the ATS map with traffic and a trailer, start a career the stock way, and take cargo jobs from the desktop's Quick Job screen or from the Barstow list (press J). Careers are saved in the stock format in Open Truck Sim's own folder (`%LOCALAPPDATA%\OpenTruckSim`); your game's profiles are never touched. Only some yards accept a delivery so far, and the pictures above list faults you will see.

**Will my ATS and ETS2 map mods work?**
That is the goal for M5: stock maps and community map mods loaded into one world. It does not work yet.

**Is there multiplayer, telemetry or an API?**
They are planned and designed in from the start. See the owner's list in [docs/goal.md](docs/goal.md).

**Does it use code from the games?**
The repository contains no game code. File formats come from public sources such as the SCS modding wiki. An optional translator (`wts-translate`) rebuilds selected functions from **your own copy** of the game when you build, finds them by fingerprint, and checks them bit for bit against the game. The generated code is never committed. Without a game folder at build time, the engine uses its own implementations.

**Why are the crates called `wts-*` when the program is `ots`?**
The project was first called World Truck Sim. The crate names stayed.

## Contributing

The repository holds no game code: no decompiled or translated functions, no pseudo-code from decompilers, and no addresses or byte patterns from the game executables. The translator is public, its fingerprint list holds only hashes, lengths and role names, and its output is built from the player's copy and never committed. Read [AGENTS.md](AGENTS.md) and [CONTRIBUTING.md](CONTRIBUTING.md) before you send a change. Every tool in the repo is Rust.

## License

[GNU GPL version 3](LICENSE), with an extra permission for mods in [COPYRIGHT.md](COPYRIGHT.md). You may use, change and share it. If you release a changed version, you release its source under the same license, so improvements can be merged back here. Mods that only use the mod API can carry any license.

## Support

If you want to see this engine reach M5, you can support its development.

[![Support on Ko-fi](https://img.shields.io/badge/Ko--fi-Support%20Open%20Truck%20Sim-FF5E5B?logo=ko-fi&logoColor=white)](https://ko-fi.com/finalpantasy)
[![Follow on X](https://img.shields.io/badge/X-Follow-000000?logo=x&logoColor=white)](https://x.com/final_pantasy)

American Truck Simulator, Euro Truck Simulator 2 and all game content are trademarks and property of SCS Software.
