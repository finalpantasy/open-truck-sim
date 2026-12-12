# `just vs-stock <area>`: ours against stock in one table

One command per area that runs ours, reads stock's numbers from a reference file and prints one row per metric with PASS or FAIL.
Workers paste the table into the done note instead of building their own check. It does not replace `just parity` (rule citations
per spec) or `just parity-score` (pictures) or `just replay` (truck drive). Crate: `crates/wts-vs-stock`.

- `traffic`: headless `wts-traffic run` with `OTS_TRAFFIC_LC_TRACE` at each spot of the file, 300 s. Per spot: lane changes per km, keep right,
  join, route and other (overtake and the rest) per km, stuck, smallest bumper gap.
- `sound`: release `ots play` at SOUND-LANE (hidden, muted, scripted keys, `--sound-wav`), RMS dBFS of four windows (cab coast, cab
  throttle, chase coast, chase throttle) against stock's, with the dB difference.
- Stock numbers: `$OTS_STOCK_REFS/vs-stock/<area>.tsv` (default `A:/dev/wts-re/stock-refs`), columns `id spot metric stock lo hi unit
  source date`. `lo..hi` is the accepted range for ours and states the tolerance (the file header says how it was chosen: stock varies
  0.07 to 0.45 lane changes per km by session, so changes per km is judged against the range, not one number). Empty lo and hi is an
  info row. A clone without the file prints `stock refs not found, skipped`.
- Output: at most 30 lines; logs, the capture and `summary.txt` in `run/vs-stock/<area>-<time>/`. Exit 1 when any row fails, 2 when it could not run.
- Heavy runs go through `spira-tool heavy` (BelowNormal, queued). Override binaries with `OTS_VS_TRAFFIC_EXE` and `OTS_VS_OTS_EXE`.
- Adding an area: a `<area>.tsv`, a module with `run(refs, exe, dir) -> rows`, one match arm in `main.rs`. Render and rules are not built yet.
