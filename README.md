# Open Truck Sim: American Truck Simulator (ATS) and Euro Truck Simulator 2 (ETS2) in one game

Open Truck Sim started over on 2026-12-18. The goal is one game with both maps: drive onto a ferry in the US, drive off in Europe, and keep your truck and your career.

> Not affiliated with, endorsed by or sponsored by SCS Software. You need your own legal copies of ATS and ETS2 on Steam, and Steam still checks what you own. This repository contains no game code and no game files.

| American Truck Simulator, recompiled | Euro Truck Simulator 2, recompiled |
|---|---|
| ![Cab view at 41 mph on a California highway in the recompiled American Truck Simulator](docs/media/ats-recompiled-highway.jpg) | ![Cab view at 75 km/h on a motorway near Berlin in the recompiled Euro Truck Simulator 2](docs/media/ets2-recompiled-motorway.jpg) |

*Test runs on the development PC, with each game drawing its own graphics.*

## How it works

The planned tool runs on your own PC. It recompiles your copy of ATS into a new program (static recompilation), using [SwARc](https://github.com/JTM-rootstorm/SwARc) and clang. It then converts the map, trucks and cargo from your copy of ETS2 to fit into the same world. Parts of the game can then be replaced one at a time with faster or better code.

## Where it stands

| Part | State |
|---|---|
| ATS recompiled, driving on the highway | Works in test runs |
| ETS2 recompiled, driving on the motorway | Works in test runs |
| Both maps in one game | Being built. No merged map has loaded yet |
| Ferries between the US and Europe | Planned |
| A tool you can download | Not available yet |

There is nothing to download or run yet, and the recompiler code isn't in this repository.

## The earlier engine

Until 2026-12-14 this project was a new engine written in Rust and Vulkan. That code is no longer being worked on. It is kept at the tag [`rust-engine-2026-12-14`](https://github.com/finalpantasy/open-truck-sim/tree/rust-engine-2026-12-14).

## License

[GNU GPL version 3](LICENSE).
