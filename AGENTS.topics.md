## quality

- Match stock visuals, truck behavior and content. Improve frame rate, load time and distance without changing the picture at stock settings. Wait for side-by-side and telemetry parity before new effects.
- Before performance/rendering work read `docs/research/README.md` and update the relevant row the day you test. No main-thread blocking or in-frame heap allocation. Use Tracy zones everywhere. Report release frame times. Route regressions fail unless the owner accepts the trade.
- List every visible defect by position first, comparing the same spot in stock. Check surfaces, seams, floating or buried objects, flicker, pop-in, aliasing and lighting. Call a render good only with zero defects. Pictures find and verify defects. Implement measured spec rules. Never guess factors, UVs or flips. Missing spec? Stop that fix and ask the coordinator.
