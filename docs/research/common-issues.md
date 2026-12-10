# Common player complaints about stock truck sims, mapped to OTS

Date: 2026-12-10. Lane: swarm 12-10 issues. Method: web search over public Steam discussions, the SCS
forum, ProMods forum and press, read as search-result summaries (threads were not all opened in full).
These are anecdotal player reports, not a ranking by count. Target was 30; 24 distinct complaints are
listed because the rest were not supported by a source. Nothing here is a measurement on our data
(see `README.md` rule: a hypothesis until a row says "measured").

Crate names are the `wts-*` crates under `crates/`. "Fix idea" is a direction, not a spec; any rule
must still come from `A:/dev/wts-re/specs`.

| # | Complaint | Source | OTS crate | Fix idea |
|---|---|---|---|---|
| 1 | Frame-rate drops in cities after an update, or every 30-60 s | [SCS forum 1.59 FPS](https://forum.scssoft.com/viewtopic.php?p=2140718) | wts-render, wts-stream, wts-bench | Frame-time gate on the city routes; budget per system, no heap alloc in frame |
| 2 | Micro-stutter that lasts weeks, hard to diagnose | [Steam thread](https://steamcommunity.com/app/227300/discussions/0/3046104336677729994) | wts-trace, wts-bench | Tracy zones plus a per-frame spike log (frame over 2x median) shipped in release |
| 3 | Stutter stayed after async loading was added; frame pacing only partly better | [SCS forum 1.55 beta](https://forum.scssoft.com/viewtopic.php?p=2044541) | wts-stream, wts-world | Streaming work off the main thread with a per-frame upload cap; report 1% lows |
| 4 | Performance regressions between versions | [Reddit mirror, 1.50](https://reddit.rtrace.io/r/trucksim/comments/1cy0tyk/reduced_performance_in_150) | wts-baseline, wts-bench | Benchmark route in the landing gate (already in AGENTS.md); fail on slower |
| 5 | Game leans on one main thread (traffic AI plus map streaming) | [performance guide](https://checkfps.io/en/optimize-fps/euro-truck-simulator-2) | wts-traffic, wts-stream | Traffic and streaming on worker threads; thread report in CI |
| 6 | Pop-in and LOD switching; draw distance fixed in the engine | [Steam ATS thread](https://steamcommunity.com/app/270880/discussions/0/1698293255132040727) | wts-render, wts-world | Longer view distance without changing the stock picture at stock settings (view.rs work) |
| 7 | Random crash to desktop within minutes of starting | [Steam thread](https://steamcommunity.com/app/227300/discussions/0/2515771867792438780) | wts-app, wts-trace | Panic hook writing a readable report with last-N log lines; scripted soak runs |
| 8 | Crash at one map spot tied to traffic errors ("Unable to create a suitable AI trailer") | [SCS forum](https://forum.scssoft.com/viewtopic.php?p=2140362) | wts-traffic, wts-traffic-real | Spawn failure becomes skip-and-log, never a panic; test with missing trailer defs |
| 9 | Internet radio stream metadata crashes the audio engine | [Steam thread](https://steamcommunity.com/app/227300/discussions/0/2515771867792438780) | wts-audio | Stream decode isolated on its own thread; bad metadata drops the station, not the game |
| 10 | Interior and engine sounds go silent from time to time | [SCS forum](https://forum.scssoft.com/viewtopic.php?p=2140151) | wts-audio | Voice-limit and handle-leak test over a long run; stock voice limit is already in main |
| 11 | AI brake-checks after changing lanes in front of the player | [SCS forum](https://forum.scssoft.com/viewtopic.php?p=2140760) | wts-traffic-real | Lane-change score and timers (flag off today); add a "gap behind" check, A/B against stock |
| 12 | AI merges into the player, or a car whose lane ends hits the player | [Steam thread](https://steamcommunity.com/app/227300/discussions/0/3818536889301249158) | wts-traffic-real | Merge yield rule with the player as a first-class vehicle in the lane model |
| 13 | AI exits roundabout inner lane without checking the outer lane | [gamepressure](https://gamepressure.com/newsroom/ets2-bug-keeps-irritating-the-players-devs-remain-idle/zd45b2) | wts-traffic-real | Conflict check on roundabout exits in the junction rules |
| 14 | AI cars circle ramps; AI picks random lane changes at slip roads | [SCS forum](https://forum.scssoft.com/viewtopic.php?p=2116982) | wts-traffic-real, wts-nav | Route-aware lane choice: pick the lane for the next turn, add a loop detector |
| 15 | AI disappears or fails to navigate when a node is not in the UI map | [SCS forum](https://forum.scssoft.com/viewtopic.php?p=492707) | wts-traffic, wts-world | Validate traffic nodes at load; list orphan nodes in the mod conflict report |
| 16 | Unfair fines: hit by an AI car and still fined; red-light rule unclear | [Steam ATS thread](https://steamcommunity.com/app/270880/discussions/0/3805030452329056301) | wts-rules, wts-economy | Show the rule on screen (fault, stop-line overlap) so the player sees why; stock rule from specs |
| 17 | AI runs red lights at a ramp | [SCS forum via press summary](https://gamepressure.com/newsroom/ets2-bug-keeps-irritating-the-players-devs-remain-idle/zd45b2) | wts-traffic-real | Signal-obey test per junction type |
| 18 | GPS picks a narrow short road over a faster highway; reroutes late | [Steam thread](https://steamcommunity.com/app/227300/discussions/0/864958088379696088) | wts-nav, wts-freight | Stock cost model first (parity); then a "prefer highways" option as an extra |
| 19 | GPS routes through a fuel station or yard | [SCS forum, GPS KNOWN](https://forum.scssoft.com/viewtopic.php?p=772545) | wts-nav | Mask private lanes from routing except at the job yard (lane 15 yard-route rule) |
| 20 | Mods break after each game update; map mods need a matching definition file | [ProMods forum](https://promods.net/viewtopic.php?p=314724) | wts-app (`ots mods`), wts-formats | Version stamp per mod pack, check on load, clear message naming the mod and the field |
| 21 | Load order and conflicts cause crashes at load | [ProMods forum](https://promods.net/viewtopic.php?p=288196) | wts-app (`ots mods`) | Conflict report before load (exists on main); add per-file winner listing |
| 22 | Removing a mod leaves its data in the save; save then fails ("Failed to load unit tree") | [SCS forum](https://forum.scssoft.com/viewtopic.php?p=2146202) | wts-save | Save keeps unknown parts as inert records, loads with a warning, never aborts |
| 23 | Save corruption, "problem loading the save"; cloud-synced folders | [Steam thread](https://steamcommunity.com/app/227300/discussions/0/4630357487253553693) | wts-save | Write to temp then rename, keep N rolling backups (save-safety batch exists); checksum on load |
| 24 | Long "content change" rebuild with many mods (up to 30 min), looks frozen | [ProMods forum](https://promods.net/viewtopic.php?p=348106) | wts-cook, wts-stream, wts-app | Progress bar with item counts, resumable cache, parallel cook (parallel load is in main) |
| 25 | Steering wheel: center dead zone, stiff wheel, force feedback odd since an update | [Steam ATS thread](https://steamcommunity.com/app/270880/discussions/0/1752358461546685224) | wts-input, wts-drive | Per-device curve and deadzone page; FFB gain slider default non-zero; log device caps |
| 26 | Trailer stuck at a stop, only decouple and recouple frees it | [Steam thread](https://steamcommunity.com/app/227300/discussions/0/4416424435093571055) | wts-drive | Rest-state test: trailer on level ground must roll after brake release |

## Notes

- Items 1-6 are the best fit for our stated goal (run better than stock): they are measurable with the
  existing bench and trace crates and do not need a new rule.
- Items 11-15 and 17 need stock behavior first (parity), then an optional improvement behind a flag.
  No rule here may be tuned by eye.
- Items 20-24 are the strongest differentiator: a mod and save system that fails soft is cheap to build
  and the complaints are the loudest in the sources.
- Limits: sources are search summaries, several from older game versions (2013-2024); one claim
  (AI "fuzzy logic" mistakes are intended) is an unverified forum post. No Reddit thread was opened directly.
