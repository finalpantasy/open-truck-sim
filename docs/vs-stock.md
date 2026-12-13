# `just vs-stock <area>`: ours against stock in one table

One command per area that runs ours, reads stock's numbers from a reference file and prints one row per metric with PASS or FAIL.
Workers paste the table into the done note instead of building their own check. It does not replace `just parity` (rule citations
per spec) or `just parity-score` (pictures) or `just replay` (truck drive). Crate: `crates/wts-vs-stock`.

- `traffic`: headless `wts-traffic run --heading 0` (player not snapped onto a lane) with `OTS_TRAFFIC_LC_TRACE` at each spot of the file, 8 seeds (`--seed`) x 300 s run in parallel and pooled (events and km add; window km row is per 300 s run; detail shows event counts and km), so rates rest on >= 100 km per spot. Per spot: lane changes per km, keep right,
  join, route and other (overtake and the rest) per km, stuck, smallest bumper gap.
- `sound`: release `ots play` at SOUND-LANE (hidden, muted, scripted keys, `--sound-wav`), RMS dBFS of four windows (cab coast, cab
  throttle, chase coast, chase throttle) against stock's, with the dB difference.
  The sound lane is bobtail (no `--trailer`), like stock's capture (telemetry `trailer []`, `trailer_connected false`); the chase roll is stock's own 6.5 s hold.
  The key script follows stock's `w900-lane-meter/drive.log` on the 10-speed box: chase roll 5.5 to 11.9 m/s, coast to 10.4 m/s at the press, press in gear 7, 7 to 8 near 12 m/s. `chase_coast` is noisy, -31.2 to -34 dB against a -33.8 floor (about 1 run in 3 fails by a hair); causes SND-GAP-3b (sound-side coast level) and RQ-DRV-COAST (stock coasts about 0.30 m/s2, ours about 0.22).
- `render`: three release `ots play --still-list` runs (13:00, 20:00, 23:00; Barstow stand, peterbilt.389, clear, sky entry 1 pinned, `--settle 15`, 1280x720, hidden, muted) side by side through the queue, each taking `cam=seat` and `cam=chase` (the stock rest chase pose). The 7 fixed boxes of `run/lanes/render-boxes.md` (the roof box skips the fatigue toast of the stock stills: x 420-510 and 770-860, both sides) (ported to `render.rs`, Rec.709 luma of 8-bit sRGB, box mean) give 21 rows `<clock> <cam>_<box>`, the detail column has our RGB mean. Tolerance is +-20% of stock, at least +-5 luma. Info-only rows (no range): seat headliner (old seat pose), seat window_left (the left side window, follows outside light; was mislabeled pillar), seat sky and chase corner at 13:00 and 20:00 (stock sky entry not identified; stock shows trees at the chase corner). Repeatability: `OTS_VS_RENDER_REPEAT=3` shoots each clock three times (separate launches); a box whose max-min spread is over 2% of its mean (and over 0.3 luma) is printed as info only. Measured 12-12 on one build: all 21 boxes spread 0.0 to 0.2% across 3 launches, so none was demoted (the 25.0 to 33.0 headliner spread of older done notes did not show up here; root cause is RENDER-RUN-SPREAD). The wall time is mostly the GPU queue (3 launches took 902 s on a busy machine). Pictures stay in the run directory.
- Stock numbers: `$OTS_STOCK_REFS/vs-stock/<area>.tsv` (default `A:/dev/wts-re/stock-refs`), columns `id spot metric stock lo hi unit
  source date`. `lo..hi` is the accepted range for ours and states the tolerance (the file header says how it was chosen: stock varies
  0.07 to 0.45 lane changes per km by session, so changes per km is judged against the range, not one number). Empty lo and hi is an
  info row. A clone without the file prints `stock refs not found, skipped`.
- Output: at most 30 lines; logs, the capture and `summary.txt` in `run/vs-stock/<area>-<time>/`. Exit 1 when any row fails, 2 when it could not run.
- Cold target dirs: `just lane-new <lane>` seeds `release` from `A:/dev/wts-targets/vs-stock` so the first `just vs-stock` build in a lane is a rebuild of the workspace crates, not of every dependency.
- Heavy runs go through `spira-tool heavy` (BelowNormal, queued). Override binaries with `OTS_VS_TRAFFIC_EXE` and `OTS_VS_OTS_EXE`.
- Adding an area: a `<area>.tsv`, a module with `run(refs, exe, dir) -> rows`, one match arm in `main.rs`, the area in the `just vs-stock` case. Rules is not built yet.
